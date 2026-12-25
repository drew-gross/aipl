use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aipl::binary;
use aipl::check::{self, BatchTotals, CheckResult, Checked, Formatting, Parts};
use aipl::codegen::{Compilation, ObjectCompilation, TestRun};
use aipl::loader;
use aipl::{sections, DebugOptions, Diagnostics, SpecFields};

/// Render the errors a compile reported — every independent finding a pass
/// collected, not just the first — each with a source caret in the file it
/// points into, falling back to the plain messages if `file` can't be read.
fn render_err(file: &str, errors: Diagnostics) -> String {
    render_err_at(Path::new(file), &named(Path::new(file)), errors)
}

/// How output names `file`: relative to the project root, with a leading `./`
/// (`loader::root_label`). The root is the directory the command runs in.
fn named(file: &Path) -> String {
    let root = env::current_dir()
        .ok()
        .and_then(|dir| std::fs::canonicalize(dir).ok());
    let file = match (file.is_absolute(), std::fs::canonicalize(file)) {
        (true, Ok(canonical)) => canonical,
        _ => file.to_path_buf(),
    };
    loader::root_label(&file, root.as_deref())
}

/// [`render_err`] for a file whose source lives at `path` but should be *named*
/// `label` in the output — the two differ once `check` resolves inputs to
/// absolute paths (so they load from any working directory) while still
/// reporting them as the user wrote them.
fn render_err_at(path: &Path, label: &str, errors: Diagnostics) -> String {
    match std::fs::read_to_string(path) {
        Ok(src) => errors.render(Some((label, aipl::strip_test_sections(&src)))),
        Err(_) => errors.display(),
    }
}

fn main() -> ExitCode {
    // Run every subcommand on a large-stack worker thread: debug codegen recurses
    // per AST node, deep enough to overflow the default ~1 MB main-thread stack
    // on Windows for moderately-sized programs (more so with narrow-int
    // conversions, whose expression trees are deeper).
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(cli)
        .expect("spawn worker thread")
        .join()
        .expect("worker thread panicked")
}

fn cli() -> ExitCode {
    // The raw-string de-denter calls the dogfooded AIPL `dedent` via the FFI;
    // install that hook before any source is parsed.
    aipl::install_parser_hooks();

    let args: Vec<String> = env::args().collect();
    let prog = args.first().cloned().unwrap_or_else(|| "aipl".into());

    let result = match args.get(1).map(String::as_str) {
        // `run` behaves like running the binary: it owns its exit code, which is
        // `main`'s return value.
        Some("run") => return exit_code_of(run_cmd(&args[2..])),
        Some("ir") => ir_cmd(&args[2..]),
        Some("doc") => doc_cmd(&args[2..]),
        Some("docs") => docs_cmd(&args[2..]),
        Some("build") => build_cmd(&args[2..]),
        // `check` owns its exit code (0 = all tests passed, 1 = a failure) and
        // prints its own report, so it returns an `ExitCode` directly.
        Some("check") => return check_cmd(&args[2..]),
        // `report` owns its exit code too: 1 for a program that leaks.
        Some("report") => return report_cmd(&args[2..]),
        Some("lsp") => lsp_cmd(&args[2..]),
        Some("--help") | Some("-h") | Some("help") | None => {
            println!("{}", usage(&prog));
            return ExitCode::SUCCESS;
        }
        Some(other) => Err(format!("unknown command {other:?}\n\n{}", usage(&prog))),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(rendered) => {
            eprintln!("{rendered}");
            ExitCode::FAILURE
        }
    }
}

fn usage(prog: &str) -> String {
    format!(
        "usage:
  {prog} run   [--jit [--flamegraph <out.svg> [--inverted]]] [-- args...]
                                            build `main` from ./main.aipl into a temporary native binary and
                                            run it, exiting with its result (`--jit` runs it in-process instead)
  {prog} ir    <file.aipl>                  print cranelift IR for a source file
  {prog} doc   <file.aipl>                  print the file's and each declaration's `# ..` docs
  {prog} docs  [path...] [-o <dir>]         write an HTML documentation site
  {prog} build <file.aipl> [-o <output>]    link a native binary executable
  {prog} check [path...] [--format] [--compile] [--tests] [--benchmarks] [--fix] [--ignore-sections] [--baseline <table.md>] [--jobs n] [--batch] [--no-progress] [--from-git-diff]
                                            run the tests, and check formatting and each file's sections
  {prog} report <file.aipl> [--machine] [-- args...]  count what a run of the file costs
  {prog} lsp                                serve the Language Server Protocol on stdin/stdout

`docs` is `doc`'s whole-project counterpart: where `doc` prints one file's
documentation to stdout, `docs` walks a tree and writes a static HTML site —
no server and no JavaScript, so it opens straight off the filesystem. With no
path it documents the working directory, into `./docs` unless `-o` says
otherwise.

`check` with no path checks every `.aipl` file under the working directory (one
process, with a thread for each core drawing files from one queue, and the report in file
order); pass a file to check just that one, or a
directory to check the tree under it. It also reports any file that isn't in
canonical format, runs a function's `.benchmark({{ .. }})` block too (in an
instrumented build, which needs the linker `build` does), and validates the
`--- section ---` blocks a file may end with: `check <flags>` (what `check` prints for
those parts, byte for byte; `check --compile` is a file that must fail to compile with exactly
those diagnostics, named relative to where `check` was started, and a bare `check` is all
of it), `stdout`, `stderr`, `exit code`, `cli` and `expect file: p` (one run of
its `main`, made only when one of them is present), and `report` (what `aipl
report` prints for it). `--- file: p ---` sections are staged beside the file so
its imports and fixtures resolve. `--ignore-sections` checks the tests alone. `check` says on
stderr when each file, each phase of it and each test starts and finishes, for finding what a run
that has stopped was doing; `--no-progress` leaves that out.

`--fix` also drops the imports nothing in a file references (the `unused_imports` lint's hits,
except one a `#[allow]` keeps), and an import left with no name.

`--from-git-diff` checks the `.aipl` files that differ from `HEAD`, staged or not, and the ones
git does not track yet (but not those it ignores), under the working directory, in place of
checking the whole tree; paths given beside it are checked too. A deleted file is left out. With no
such file `check` says so and succeeds.

`--format`, `--compile`, `--tests` and `--benchmarks` choose the parts of that to run; none
means all of them. `--format` checks the canonical format only. `--compile` loads and
compiles each file and reports what it earns (syntax and type errors, lints, the `trace`
refusal) without running anything. `--tests` and `--benchmarks` also run the `.test` and
`.benchmark` blocks; a file that cannot compile has its errors reported either way. Naming
a part leaves the file's recorded sections and `--baseline` out, since they describe
runs of `main` and of the whole file. The exit status is non-zero exactly when a chosen
part reports a failure.
A run ends with one line on stderr saying what it took (`check: 1179 files in 306.2s (12
threads; worker time: loading 4.1s, jit compile 2600.4s, testing 610.3s, formatting 41ms, ...,
other 1.0s)`), which stdout, being recorded and parsed, leaves out. The worker time is summed
over the workers, so it exceeds the run's own time when several work at once. It is split into
loading (reading and checking a file's program), jit compile (lowering it and generating its code
for the JIT), testing (running its `.test` blocks), formatting, benchmarks, the leak gate's build
(compiling and linking the instrumented program) and run, behavior sections (what `main` does, a
pinned `report`, the baseline row) and check sections (the `check` sections), fixing, and `other`
for what none of those account for. A phase no file entered is left out of the line. A time under
a second is in milliseconds, and one under a millisecond in microseconds. A file with no sections
to validate says `no sections to check` in the progress.
`--batch` reports one file as a batch does, with its file named in its failures and the totals line a
caller can read, instead of the single-file report.
`--jobs n` sets how many files are checked at once: one per core by default. The files are
taken costliest first (by the code bytes of the file's row in the `--baseline` table, if it has
one, else by size), and reported in the order they were given.
`--baseline <table.md>` also holds each file's run to its row in that table (the five
counts `report` prints, exactly; the row is named by the file's path from where `check`
was started, without `.aipl`), and a file with no row fails. Only a file written to monitor
cost has a row, one with a `.benchmark` block or a `report` section; any other is run only for
the leak gate. It reports every failure rather than stopping at the first, and exits 0 only if all
of them were formatted, compiled, passed, and matched.

`--fix` repairs what a rewrite can: it formats each file in place, then rewrites
each recorded section that no longer says what the file does (printing `formatted
<file>` and `fixed <file>: <sections>`). Formatting goes first because it moves
line numbers that `check --compile` and `report` record. It does not hide a real problem:
a failing test, a leak, a `trace`, a file that does not compile, a section for a
file that was never written, or sections that contradict each other are still
failures. A section a file does not have is added only for output the file's own
run produced, since an absent `stdout` already means `prints nothing`.
With a part named, `--fix` has only formatting to rewrite, so it applies to `--format`.

`report` builds the file's `main` (or, for a file with only `.test` blocks, the run
of those tests) in the instrumented build and runs it once: heap allocations,
bytes asked for, the most heap live at once, CLIF instructions executed, the
object's size split into code/data/metadata, and every function's call count and
code size, runtime builtins included. The counts are exact and repeatable. It
needs the linker `build` does. Arguments after `--` go to the program (default:
the file's `--- cli ---` section); `--machine` prints the same counts as `key:
value` lines for a tool to read. A program that frees fewer blocks than it
allocated leaks, which `report` says and exits 1 for.

`lsp` is for an editor to spawn, not for a person to run: it speaks the
Language Server Protocol over stdin/stdout and answers go-to-definition, hover,
the document outline, formatting, and diagnostics. An editor should spawn the
`aipl` sitting in the project (see DESIGN_PRINCIPLES.md §7) so that what it
reports is what `aipl check` reports.

A source file's name must end in `.aipl`, and so must any file it imports; a
command refuses any other before reading it.

`run` always runs `main` from `main.aipl` in the working directory; arguments
after `--` go to it. It builds the program the way `build` does, into a temporary
executable, and runs that: what it does is what the built binary does. `--jit`
compiles and executes it in-process instead, which skips the link and the temporary
file; there a `main` that doesn't take `str[]` gets the arguments parsed as i64
(arity 0, 1, or 2 is supported). `--flamegraph <out.svg>` needs `--jit` and samples where `main`
spends its CPU time (at 997 Hz, by walking the stack) and writes it as an
interactive flame graph: one box per function, stacked caller below callee, each
as wide as its share of the samples. Click a box to zoom to it; Search highlights
the functions matching a regular expression. Green is the program's own code,
yellow the AIPL runtime, red the system libraries under it. `--inverted` draws the
leaves at the bottom and their callers above, so a function's width is the time
spent in it however many places call it. Only on arm64 macOS.
`build` requires `clang` on PATH (used as linker driver).

pass `--debug` to any command to trace each compiler pass (loader,
monomorphization, codegen) to stderr — the last line before a hang points at
where the compiler got stuck."
    )
}

/// Pull a `--debug` flag out of `args` (it may appear anywhere), returning the
/// remaining positional args and the resulting [`DebugOptions`].
fn take_debug_flag(args: &[String]) -> (Vec<String>, DebugOptions) {
    let mut rest = Vec::with_capacity(args.len());
    let mut enabled = false;
    for a in args {
        if a == "--debug" {
            enabled = true;
        } else {
            rest.push(a.clone());
        }
    }
    (rest, DebugOptions::new(enabled))
}

/// The program `aipl run` runs, looked up in the working directory.
const RUN_FILE: &str = "main.aipl";

fn run_cmd(args: &[String]) -> Result<ExitCode, String> {
    let (args, dbg) = take_debug_flag(args);
    // `run`'s own options come first; everything after `--` is for `main`.
    let mut flamegraph = None;
    let mut inverted = false;
    let mut jit = false;
    let mut rest = &args[..];
    let trailing = loop {
        match rest {
            [] => break &[][..],
            [sep, after @ ..] if sep == "--" => break after,
            [flag, path, after @ ..] if flag == "--flamegraph" => {
                flamegraph = Some(PathBuf::from(path));
                rest = after;
            }
            [flag, after @ ..] if flag == "--inverted" => {
                inverted = true;
                rest = after;
            }
            [flag, after @ ..] if flag == "--jit" => {
                jit = true;
                rest = after;
            }
            [other, ..] => {
                return Err(format!(
                    "unexpected argument {other:?}; `run` always runs `main` in {RUN_FILE}, \
                     so pass its arguments after `--`"
                ));
            }
        }
    };
    let (file, fn_name) = (RUN_FILE, "main");

    let program = loader::load_program(Path::new(file)).map_err(|e| render_err(file, e))?;
    if inverted && flamegraph.is_none() {
        return Err("`--inverted` draws a flame graph; add `--flamegraph <out.svg>`".to_string());
    }
    if flamegraph.is_some() && !jit {
        return Err(
            "`--flamegraph` samples the JIT's code; add `--jit` to profile in-process".to_string(),
        );
    }
    if !jit {
        return run_built(&program, trailing, dbg).map_err(|e| match e {
            RunError::Compile(e) => render_err(file, e),
            RunError::Other(message) => message,
        });
    }
    let comp = match flamegraph {
        Some(_) => Compilation::new_profiled(&program, dbg, &[fn_name]),
        None => Compilation::new(&program, dbg, &[fn_name]),
    }
    .map_err(|e| render_err(file, program.diagnose(e)))?;

    // A `str[]`-taking function (e.g. `fn main(args: str[])`) receives the
    // trailing tokens as CLI arguments; otherwise they're parsed as i64.
    let call = || -> Result<i64, String> {
        if comp.takes_cli_args(fn_name) {
            return comp.run_cli(fn_name, trailing).map_err(|e| e.to_string());
        }
        let fn_args: Vec<i64> = trailing
            .iter()
            .map(|s| s.parse::<i64>().map_err(|e| format!("bad arg {s:?}: {e}")))
            .collect::<Result<_, _>>()?;
        match fn_args.as_slice() {
            [] => comp.run_0(fn_name),
            [a] => comp.run_1(fn_name, *a),
            [a, b] => comp.run_2(fn_name, *a, *b),
            _ => {
                return Err(format!(
                    "too many args ({}); only 0-2 supported for now",
                    fn_args.len()
                ));
            }
        }
        .map_err(|e| e.to_string())
    };
    let result = match &flamegraph {
        None => call()?,
        Some(path) => {
            let started = std::time::Instant::now();
            let (result, profile) = aipl::profile::sample(&comp.code_symbols(), call)?;
            let wall = started.elapsed();
            let result = result?;
            // Samples are of CPU time, so a run that waits (on a process, a
            // file, a lock) shows far fewer samples than its wall time implies.
            let subtitle = format!(
                "{RUN_FILE}: {} samples of CPU time at {} Hz, over {:.2}s of wall time",
                profile.samples(),
                profile.hz,
                wall.as_secs_f64()
            );
            let svg = aipl::flamegraph::svg(&profile, "Flame Graph", &subtitle, inverted);
            std::fs::write(path, svg)
                .map_err(|e| format!("could not write {}: {e}", path.display()))?;
            result
        }
    };
    // Like a native binary, the process exits with `main`'s return value, which
    // the OS truncates to its low 8 bits.
    Ok(ExitCode::from((result & 0xff) as u8))
}

/// Why [`run_built`] could not run the program: the compiler refused it (a diagnostic to render
/// against the source), or something around the compile failed (linking, the temporary directory,
/// starting the binary).
enum RunError {
    Compile(Diagnostics),
    Other(String),
}

/// `aipl run`'s default: build `program` into a temporary native binary exactly as `build` does,
/// run it with `arguments`, and exit as it did, so a program behaves the same under `run` as the
/// executable `build` writes. A `trace` is allowed, as under the JIT: watching a program run is
/// what it is for.
fn run_built(
    program: &aipl::ast::Program,
    arguments: &[String],
    dbg: DebugOptions,
) -> Result<ExitCode, RunError> {
    let other = |what: &str, e: &dyn std::fmt::Display| RunError::Other(format!("{what}: {e}"));
    let comp = ObjectCompilation::new(program, "main", dbg, false)
        .map_err(|errors| RunError::Compile(program.diagnose(errors)))?;
    let object = comp
        .emit()
        .map_err(|e| other("could not emit the program", &e))?;
    let directory = std::env::temp_dir().join(format!("aipl-run-{}", std::process::id()));
    std::fs::create_dir_all(&directory)
        .map_err(|e| other("could not make a temporary directory", &e))?;
    let executable = directory.join(binary::default_exe_name("main"));
    let outcome = binary::link(&object, &executable)
        .map_err(|e| other("could not link the program", &e))
        .and_then(|()| {
            std::process::Command::new(&executable)
                .args(arguments)
                .status()
                .map_err(|e| other("could not run the program", &e))
        });
    let _ = std::fs::remove_dir_all(&directory);
    let status = outcome?;
    // A program ended by a signal has no exit code; the shell's convention is 128 plus the signal.
    let code = status.code().unwrap_or_else(|| {
        use std::os::unix::process::ExitStatusExt;
        128 + status.signal().unwrap_or(0)
    });
    Ok(ExitCode::from((code & 0xff) as u8))
}

/// Report a failed command on stderr and exit 1, or pass on the exit code a
/// successful one chose.
fn exit_code_of(result: Result<ExitCode, String>) -> ExitCode {
    result.unwrap_or_else(|rendered| {
        eprintln!("{rendered}");
        ExitCode::FAILURE
    })
}

/// Collect every `*.aipl` file under `dir`, recursively, into `out`.
///
/// Skips hidden entries (`.git`, editor state) and `target/` build output —
/// neither holds project sources, and descending into them is pure cost. A
/// directory that can't be read is reported and skipped rather than aborting the
/// walk, so one unreadable corner doesn't cost you the whole check.
/// The `.aipl` files under the working directory that differ from `HEAD`, staged or not, and the
/// ones git does not track yet (those it ignores are not), as paths relative to it. A deleted file
/// is left out, since there is nothing to check.
fn changed_aipl_files() -> Result<Vec<PathBuf>, String> {
    let listed = |args: &[&str]| -> Result<Vec<PathBuf>, String> {
        let output = std::process::Command::new("git")
            .args(args)
            .output()
            .map_err(|e| format!("--from-git-diff runs `git`, which did not start: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "--from-git-diff: `git {}` failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(String::from_utf8_lossy(path).into_owned()))
            .filter(|path| path.extension() == Some(OsStr::new(loader::SOURCE_EXTENSION)))
            .collect())
    };
    let mut files = listed(&[
        "diff",
        "HEAD",
        "--name-only",
        "-z",
        "--relative",
        "--diff-filter=d",
    ])?;
    files.extend(listed(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
    ])?);
    Ok(files)
}

fn collect_aipl(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("warning: cannot read {}: {e}", dir.display());
            return;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') || name == "target" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_aipl(&path, out);
        } else if path.extension() == Some(OsStr::new(loader::SOURCE_EXTENSION)) {
            out.push(path);
        }
    }
}

/// Where one file is loaded from: the `entry` source, and the `root` its
/// `trace(..)` labels and imported-file names are relative to.
///
/// Normally that is the file itself and the directory `check` was started in. A
/// file carrying `--- file:` companions is a self-contained case instead: its
/// imports are the companions, which exist only beside a staged copy of its
/// source, so it is loaded from there and rooted at the scratch directory.
struct Staged {
    entry: PathBuf,
    root: PathBuf,
    /// The directory the file's programs run in: a scratch directory holding its companions.
    run_dir: PathBuf,
}

/// This thread's programs run in a directory for as long as it lives.
struct WorkingDir;

impl WorkingDir {
    fn enter(dir: &Path) -> WorkingDir {
        aipl::codegen::set_working_dir(Some(dir.to_path_buf()));
        WorkingDir
    }
}

impl Drop for WorkingDir {
    fn drop(&mut self) {
        aipl::codegen::set_working_dir(None);
    }
}

/// Load, compile, and run one file's `__test_main` driver, then validate its
/// recorded sections. `Err` is a rendered load/compile failure.
///
/// `staged.entry` is absolute (so loading and its relative imports resolve no
/// matter what the working directory is); `label` is the path as the user typed
/// or as discovery found it, and is what diagnostics show. See [`in_staged_dir`]
/// for why the tests run from a different directory than this was started in.
///
/// `section_label` is `Some` when the file's sections are validated, and is the
/// path a `check --compile` section names in its diagnostics; `None` checks the tests
/// alone (`--ignore-sections`).
///
/// A file with a `check --compile` section is *expected* not to compile, so it is
/// compiled for its diagnostics and nothing else runs. Any other file runs its
/// tests, and also its `main` when it has a section that observes a run (see
/// [`sections::runs_main`]).
///
/// The `trace` report is returned rather than printed: a trace is only a failure
/// once the tests have had their chance to hit it and print, so the caller
/// reports it after this returns.
///
/// What the tests did (rows, counts, failure text, `.benchmark` blocks and leak
/// checks included) is added to `run`, which is the file's own: a batch's
/// aggregate is the sum of its files' runs.
fn check_file(
    staged: &Staged,
    label: &str,
    spec: &SpecFields,
    section_label: Option<&str>,
    baseline: Option<&sections::Baseline>,
    parts: Parts,
    run: &mut TestRun,
    dbg: DebugOptions,
) -> Result<Checked, String> {
    let render = |e| render_err_at(&staged.entry, label, e);
    // Loading and checking the program, up to compiling it.
    let loading = check::Timer::start(check::Phase::Loading);
    if let (Some(section_label), Some(_)) = (section_label, &spec.errors) {
        // Loaded from the text the section was recorded against (`spec.source`),
        // not whatever the loader would cut from the file, so an end-of-file
        // diagnostic sits where it did when the section was written.
        let compiled = loader::load_program_overlay(&staged.entry, &staged.root, &spec.source)
            .and_then(|program| {
                drop(loading);
                let _jit_compiling = check::Timer::start(check::Phase::JitCompile);
                Compilation::new(&program, dbg, &aipl::codegen::all_functions(&program))
                    .map(|_| ())
                    .map_err(|errors| program.diagnose(errors))
            });
        let mut found = sections::conflicts(spec);
        found.extend(sections::errors(spec, compiled, section_label));
        return Ok(Checked {
            exit_code: 0,
            traces: None,
            sections: found,
            fixed: Vec::new(),
            fix_error: None,
            ran_tests: false,
        });
    }
    let program = loader::load_program_checked(&staged.entry, &staged.root).map_err(render)?;
    // A `.benchmark` block can be wrong in a way its types and effects do not
    // say; that is reported up front, like a type error, and nothing runs.
    let faults = aipl::benchmark_diagnostics(&program);
    if !faults.is_empty() {
        return Err(render(program.diagnose(faults)));
    }
    let traces = aipl::trace_diagnostics(&program, "check");
    // The tests as the one program every later build of them is also made from — the object the
    // leak gate and the baseline measure — so the lowering that dominates compile time is done
    // once for all of them (`aipl_codegen::lowered`). Its entry is `main`, taking the CLI args.
    let test_program =
        aipl::codegen::binary_entry_program(&aipl::perf::test_driver_as_main(&program))
            .map_err(|e| e.to_string())?;
    drop(loading);
    // The rest compiles the program: lowering it and generating its code in the JIT.
    let jit_compiling = check::Timer::start(check::Phase::JitCompile);
    // A library's baseline measurement is a run of the very same test driver the leak gate would
    // build, link and run, held to the same leak rule (`sections::baseline`), so with a baseline
    // to compare the gate does not make that run twice.
    let has_main = program
        .items
        .iter()
        .any(|item| matches!(item, aipl::ast::Item::Fn(f) if f.name == "main"));
    let measured_by_baseline = baseline.is_some() && section_label.is_some() && !has_main;
    let gates_tests = parts.tests && !measured_by_baseline && has_test_blocks(&program);
    // The instrumented build of the tests is made while the JIT compiles and runs them: both start
    // from the one lowering, done here first, and the rest is code generation, which the two do
    // apart.
    let tests_build = if gates_tests {
        let prelowered = aipl::codegen::prelowered(&test_program, dbg)
            .map_err(|errors| render(test_program.diagnose(errors)))?;
        Some(TestsBuild::start(
            aipl::perf::test_driver_as_main(&program),
            prelowered,
            staged_stem(staged),
            spec,
            label,
            dbg,
        ))
    } else {
        None
    };
    // That program has no `main` of the file's own (the driver takes its place), so its body would
    // go unchecked, and some of what is refused about a body is found only once it is compiled:
    // compile the program the tests were always built from as well, and keep only what it says.
    if program
        .items
        .iter()
        .any(|item| matches!(item, aipl::ast::Item::Fn(f) if f.name == "main"))
    {
        Compilation::new(&aipl::codegen::build_test_program(&program), dbg, &[])
            .map_err(|errors| render(program.diagnose(errors)))?;
    }
    // `__test_main` runs each test and returns the exit code (0 ok, 1 failures),
    // printing failures itself. (Runs on `main`'s large-stack worker thread,
    // which gives codegen room for deep `.test` driver/expression trees.)
    let mut exit_code = 0;
    // Compiled whichever part runs: a file that does not compile has nothing to run, and the
    // diagnostics are the same however the run was asked for.
    let comp = Compilation::new(&test_program, dbg, &[])
        .map_err(|errors| render(test_program.diagnose(errors)))?;
    drop(jit_compiling);
    if parts.tests {
        let _testing = check::Timer::start(check::Phase::Testing);
        exit_code = comp.run_cli("main", &[]).map_err(|e| e.to_string())?;
        run.absorb(aipl::codegen::take_test_run());
    }

    // The `.benchmark` blocks, run apart from the tests above: they need an
    // instrumented build, which the JIT is not. Their failures print as the tests'
    // do and their tallies join the same aggregate, so a failing block fails the
    // file exactly as a failing test does — and, like one, stops nothing else.
    let benchmarking = (parts.benchmarks && aipl::codegen::has_benchmark_blocks(&program))
        .then(|| check::Timer::start(check::Phase::Benchmarks));
    let benchmarks = if parts.benchmarks {
        aipl::codegen::build_benchmark_program(&program)
    } else {
        None
    };
    if let Some(driver) = benchmarks {
        let stem = staged
            .entry
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("a.out");
        let batch_label = aipl::codegen::test_file().unwrap_or_default();
        match aipl::perf::run_benchmark_tests(&driver, stem, &batch_label, &staged.run_dir, dbg) {
            Ok(bench) => {
                run.add_failure_report(&bench.report);
                let mut failed = bench.failed;
                let mut total = bench.total;
                // A leak fails the file as a test of its own would, named like one:
                // every instrumented run is held to freeing what it allocates.
                if let Some((allocated, freed)) = bench.leaked {
                    let at = if batch_label.is_empty() {
                        String::new()
                    } else {
                        format!("{batch_label}::")
                    };
                    run.add_failure_report(&format!(
                        "test {at}benchmark blocks ... FAIL\n  leak: {} of {allocated} allocations were never freed ({freed} deallocations)\n",
                        allocated.abs_diff(freed)
                    ));
                    total += 1;
                    failed += 1;
                }
                run.add_external(total, failed);
                if failed > 0 {
                    exit_code = 1;
                }
            }
            Err(aipl::perf::MeasureError::Compile(errors)) => return Err(render(errors)),
            Err(aipl::perf::MeasureError::Link(e)) => return Err(e.to_string()),
            Err(aipl::perf::MeasureError::Run(msg)) => return Err(msg),
        }
    }
    drop(benchmarking);

    // The leak gate: an instrumented run must free every block it allocates. It covers the
    // tests (the synthesized driver, run once) and, when `check` is running `main` anyway
    // because the file records what it does, `main`. A plain program's `main` is never run:
    // it may be a server, or read its input from a terminal.
    let stem = staged
        .entry
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("a.out");
    let leaks = leak_gate(
        &program,
        spec,
        stem,
        tests_build,
        section_label.is_some(),
        label,
        dbg,
    )?;
    if !leaks.is_empty() {
        let batch_label = aipl::codegen::test_file().unwrap_or_default();
        let at = if batch_label.is_empty() {
            String::new()
        } else {
            format!("{batch_label}::")
        };
        for (what, leak) in &leaks {
            run.add_failure_report(&format!(
                "test {at}{what} ... FAIL\n  leak: {} of {} allocations were never freed ({} deallocations)\n",
                leak.allocations.abs_diff(leak.deallocations),
                leak.allocations,
                leak.deallocations,
            ));
        }
        run.add_external(leaks.len() as i64, leaks.len() as i64);
        exit_code = 1;
    }

    let _sectioning = (section_label.is_some() && sections::has_behavior(spec, baseline.is_some()))
        .then(|| check::Timer::start(check::Phase::BehaviorSections));
    let mut found = Vec::new();
    if section_label.is_some() && sections::runs_main(spec) {
        let stem = staged
            .entry
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("a.out");
        // A run that could not be produced is a finding about the file like a
        // mismatch is, not a reason to forget that its tests already ran.
        found = sections::behavior(&program, spec, stem, label, dbg)
            .unwrap_or_else(|msg| vec![sections::Finding::unfixable(msg)]);
    }
    // A pinned `aipl report`: built both ways and run once, like the command.
    if section_label.is_some() && spec.report.is_some() {
        let stem = staged
            .entry
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("a.out");
        found.extend(
            sections::report(&program, spec, stem, label, dbg)
                .unwrap_or_else(|msg| vec![sections::Finding::unfixable(msg)]),
        );
    }
    // The run's row in the baseline table, when `check` was given one: validated with the other
    // sections, so it is held to what the file is for the same way and is skipped with them.
    if let (Some(table), Some(section_label)) = (baseline, section_label) {
        let case = section_label.trim_start_matches("./");
        found.extend(
            sections::baseline(
                table,
                case.trim_end_matches(".aipl"),
                case,
                &program,
                spec,
                stem,
                label,
                dbg,
            )
            .unwrap_or_else(|msg| vec![sections::Finding::unfixable(msg)]),
        );
    }
    Ok(Checked {
        exit_code,
        traces: (!traces.is_empty()).then(|| render(program.diagnose(traces))),
        sections: found,
        fixed: Vec::new(),
        fix_error: None,
        ran_tests: parts.tests,
    })
}

/// Run the instrumented builds the leak gate needs and return what leaked, named the way a failure
/// reports it (`memory leak in tests`, `memory leak in main`).
///
/// - The tests, when the file has any: the synthesized driver, once.
/// - `main`, when `check` is validating sections and the file records what its run does
///   (`sections::runs_main`), and no `report` section is there to measure it: that section's own
///   measurement already holds the run to the same gate.
///
/// Each runs in a scratch directory holding the file's companions, with `cli` as its arguments.
fn leak_gate(
    program: &aipl::ast::Program,
    spec: &SpecFields,
    stem: &str,
    tests_build: Option<TestsBuild>,
    sections_on: bool,
    label: &str,
    dbg: DebugOptions,
) -> Result<Vec<(&'static str, aipl::perf::Leak)>, String> {
    let main_runs = sections_on && sections::runs_main(spec) && spec.report.is_none();
    let mut leaks = Vec::new();
    // The tests were built while they ran in the JIT.
    if let Some(build) = tests_build {
        let (dir, exe) = build.finish()?;
        let result = {
            let _running = check::Timer::start(check::Phase::LeakGateRun);
            aipl::perf::leak_check(&exe, &spec.cli, &dir).map_err(|e| e.render(&spec.source, label))
        };
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(leak) = result? {
            leaks.push(("memory leak in tests", leak));
        }
    }
    let mut runs: Vec<(&'static str, aipl::ast::Program)> = Vec::new();
    if main_runs {
        runs.push(("memory leak in main", aipl::perf::measured_program(program)));
    }
    for (what, driver) in runs {
        let dir = binary::scratch_dir("check-leaks").map_err(|e| e.to_string())?;
        let result = aipl::stage_companions(&dir, &spec.extra_files)
            .map_err(|e| format!("stage companions in {}: {e}", dir.display()))
            .and_then(|()| {
                let building = check::Timer::start(check::Phase::LeakGateBuild);
                let exe = aipl::perf::build_instrumented(&driver, stem, &dir, dbg)
                    .map_err(|e| e.render(&spec.source, label))?;
                drop(building);
                let _running = check::Timer::start(check::Phase::LeakGateRun);
                aipl::perf::leak_check(&exe, &spec.cli, &dir)
                    .map_err(|e| e.render(&spec.source, label))
            });
        let _ = std::fs::remove_dir_all(&dir);
        if let Some(leak) = result? {
            leaks.push((what, leak));
        }
    }
    Ok(leaks)
}

/// Whether `program` has a `.test` block to run.
fn has_test_blocks(program: &aipl::ast::Program) -> bool {
    program.items.iter().any(|item| {
        matches!(item, aipl::ast::Item::Fn(f) if matches!(f.visibility, aipl::ast::Visibility::Test { .. }))
    })
}

/// The name a file's executables are built under.
fn staged_stem(staged: &Staged) -> String {
    staged
        .entry
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("a.out")
        .to_string()
}

/// The instrumented build of a file's tests, made on a thread of its own while the JIT compiles and
/// runs them: the directory it runs in, and the executable in it.
struct TestsBuild {
    handle: Option<std::thread::JoinHandle<Result<(PathBuf, PathBuf), String>>>,
}

impl TestsBuild {
    /// Start building `driver` on a new thread, from `prelowered`, with the file's companions
    /// staged in the directory it will run in.
    fn start(
        driver: aipl::ast::Program,
        prelowered: aipl::codegen::Prelowered,
        stem: String,
        spec: &SpecFields,
        label: &str,
        dbg: DebugOptions,
    ) -> TestsBuild {
        let companions = spec.extra_files.clone();
        let source = spec.source.clone();
        let label = label.to_string();
        let handle = std::thread::Builder::new()
            // As `main`'s worker has: debug codegen recurses per AST node.
            .stack_size(256 * 1024 * 1024)
            .spawn(move || {
                check::work_on_as_helper(&label);
                let dir = binary::scratch_dir("check-leaks").map_err(|e| e.to_string())?;
                let built = aipl::stage_companions(&dir, &companions)
                    .map_err(|e| format!("stage companions in {}: {e}", dir.display()))
                    .and_then(|()| {
                        aipl::codegen::adopt_lowered(prelowered);
                        let _building = check::Timer::start(check::Phase::LeakGateBuild);
                        aipl::perf::build_instrumented(&driver, &stem, &dir, dbg)
                            .map_err(|e| e.render(&source, &label))
                    });
                match built {
                    Ok(exe) => Ok((dir, exe)),
                    Err(message) => {
                        let _ = std::fs::remove_dir_all(&dir);
                        Err(message)
                    }
                }
            })
            .expect("spawn a build thread");
        TestsBuild {
            handle: Some(handle),
        }
    }

    /// Wait for the build, and take the directory and executable it made.
    fn finish(mut self) -> Result<(PathBuf, PathBuf), String> {
        let handle = self.handle.take().expect("a build not yet finished");
        let _waiting = check::Waiting::start();
        handle
            .join()
            .unwrap_or_else(|_| Err("the leak gate's build thread panicked".to_string()))
    }
}

impl Drop for TestsBuild {
    /// A file that stops before its leak gate (a test run that failed to start) leaves the build
    /// to finish, and then its directory is removed.
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _waiting = check::Waiting::start();
            if let Ok(Ok((dir, _))) = handle.join() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

/// A file's trailing sections, parsed. An unreadable file is an error naming it.
///
/// A malformed section (an unknown name, a non-integer `exit code`, a companion
/// path that cannot be staged) is the file's error to report. Skipping it would
/// drop an expectation, and the file would pass for the wrong reason.
///
/// `label` is the path as the user gave it (or discovery found it), which is what
/// the error names.
fn read_spec(file: &Path, label: &str) -> Result<SpecFields, String> {
    spec_of(
        &std::fs::read_to_string(file).map_err(|e| format!("{label}: {e}"))?,
        label,
    )
}

/// [`read_spec`] for a source already read.
fn spec_of(src: &str, label: &str) -> Result<SpecFields, String> {
    aipl::parse_spec(src).map_err(|e| format!("{label}: {e}"))
}

/// The path a `check --compile` section names `file` by: relative to the directory
/// `check` was started in, `./`-prefixed — the same spelling however `check` was
/// pointed at it (`a.aipl`, `./a.aipl`, an absolute path, or found by walking a
/// directory), which is what lets a recorded diagnostic be compared at all.
fn section_label(file: &Path, project_root: &Path) -> String {
    let root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    match file.strip_prefix(&root) {
        Ok(rel) => format!("./{}", rel.to_string_lossy().replace('\\', "/")),
        Err(_) => file.display().to_string(),
    }
}

/// Run `f` with the process working directory pointed at a fresh scratch
/// directory holding `file`'s `--- file:` companions.
///
/// A `.test` block is ordinary code: it can write files, and it resolves
/// relative paths against the working directory. Run in place, `aipl check`
/// would scatter whatever its tests write across the tree it was invoked from —
/// so tests get a scratch directory instead, staged with the sibling files a
/// case expects to find (fixtures its tests read, modules they import).
///
/// A file without companions is still loaded from where it is, so its imports
/// resolve against the real tree rather than an empty scratch copy. One *with*
/// companions is loaded from a copy of its source staged beside them, since that
/// is the only place its imports exist (see [`Staged`]).
fn in_staged_dir<T>(
    file: &Path,
    spec: &SpecFields,
    project_root: &Path,
    f: impl FnOnce(&Staged) -> T,
) -> Result<T, String> {
    // Named for the file, so a directory left behind says whose it is.
    let canonical_root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    let name = file
        .strip_prefix(&canonical_root)
        .unwrap_or(file)
        .with_extension("")
        .to_string_lossy()
        .into_owned();
    let dir = binary::scratch_dir_for("check", &name).map_err(|e| e.to_string())?;
    // The staged entry, and the directory the run happens in: the scratch directory, or
    // for a file with companions the directory they were staged beside it.
    let staged = (|| {
        if spec.extra_files.is_empty() {
            return Ok((
                Staged {
                    entry: file.to_path_buf(),
                    root: project_root.to_path_buf(),
                    run_dir: dir.clone(),
                },
                dir.clone(),
            ));
        }
        // Beside its companions, at the place it has under the root: a label is the
        // file's path from the root, so the copy must sit where the file does.
        let root = project_root
            .canonicalize()
            .unwrap_or_else(|_| project_root.to_path_buf());
        let beside = file
            .parent()
            .and_then(|parent| parent.strip_prefix(&root).ok())
            .unwrap_or(Path::new(""));
        let entry_dir = dir.join(beside);
        std::fs::create_dir_all(&entry_dir)
            .map_err(|e| format!("stage {}: {e}", entry_dir.display()))?;
        aipl::stage_companions(&entry_dir, &spec.extra_files)
            .map_err(|e| format!("stage companions in {}: {e}", entry_dir.display()))?;
        let entry = entry_dir.join(file.file_name().unwrap_or(OsStr::new("a.aipl")));
        std::fs::write(&entry, &spec.source)
            .map_err(|e| format!("stage {}: {e}", entry.display()))?;
        Ok((
            Staged {
                entry,
                root: dir.clone(),
                run_dir: entry_dir.clone(),
            },
            entry_dir,
        ))
    })();
    let (staged, _) = match staged {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    // The working directory is this thread's own (see `aipl::codegen::set_working_dir`), so
    // nothing else running is moved, and it is put back however `f` ends.
    let out = {
        let _in_dir = WorkingDir::enter(&staged.run_dir);
        f(&staged)
    };
    let _ = std::fs::remove_dir_all(&dir);
    Ok(out)
}

/// Check one resolved file: parse its sections, stage it, and run
/// [`check_file`]. `sections` says whether its recorded sections are validated.
fn check_resolved(
    path: &Path,
    label: &str,
    project_root: &Path,
    sections: bool,
    spec: &SpecFields,
    baseline: Option<&sections::Baseline>,
    parts: Parts,
    run: &mut TestRun,
    dbg: DebugOptions,
) -> Result<Checked, String> {
    let section_label = sections.then(|| section_label(path, project_root));
    let mut checked = in_staged_dir(path, spec, project_root, |staged| {
        check_file(
            staged,
            label,
            spec,
            section_label.as_deref(),
            baseline,
            parts,
            run,
            dbg,
        )
    })??;
    // The `check` sections for parts this run left out. A file that holds a `check --compile` section is a
    // file that does not compile, which `conflicts` already says about any of them.
    let pinned = sections::pinned_parts(spec);
    if sections && (pinned.tests || pinned.benchmarks) {
        // The refusal comes after the run it belongs to, so a section for that run records it.
        checked.traces = None;
    }
    if let (Some(section_label), None) = (&section_label, &spec.errors) {
        if sections::has_projections(spec) {
            let _sectioning = check::Timer::start(check::Phase::CheckSections);
            checked
                .sections
                .extend(sections::projections(spec, |flags| {
                    run_check_for(project_root, section_label, flags)
                }));
        } else if !sections::has_behavior(spec, baseline.is_some()) {
            check::say_no_sections();
        }
    }
    Ok(checked)
}

/// Run `aipl check --ignore-sections <flags> <file>` from the project root, and give back what it
/// printed: the output a `check <flags>` section records.
///
/// A child process, because the run's own output (a `trace` value, say) goes straight to the
/// process's stdout, which is part of what the section records.
fn run_check_for(project_root: &Path, section_label: &str, flags: &str) -> Result<String, String> {
    let exe = env::current_exe().map_err(|e| format!("cannot find the `aipl` binary: {e}"))?;
    let output = std::process::Command::new(exe)
        .current_dir(project_root)
        .arg("check")
        .arg("--ignore-sections")
        .arg("--no-progress")
        .args(flags.split(' ').filter(|flag| !flag.is_empty()))
        .arg(section_label)
        .output()
        .map_err(|e| format!("`aipl check {flags}` could not start: {e}"))?;
    Ok(aipl::codegen::normalize_output(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

/// `--fix` for the sections: write each finding that has a fix back into `path`,
/// through the same dogfooded function `fill_expected` refreshes the corpus with.
/// `checked.sections` is left holding the findings that remain — the ones no
/// rewrite repairs — and `checked.fixed` names what was written.
///
/// A finding's fix is the section saying what the file now does, so applying it
/// makes the finding true; what is left (a failing test, a leak, an expected file
/// never written, sections that contradict each other) is a real problem that a
/// rewritten section would only hide.
fn apply_fixes(path: &Path, checked: &mut Checked) {
    let (fixable, mut rest): (Vec<_>, Vec<_>) = std::mem::take(&mut checked.sections)
        .into_iter()
        .partition(|f| f.fix.is_some());
    if !fixable.is_empty() {
        let fills: Vec<(String, String)> = fixable.iter().filter_map(|f| f.fix.clone()).collect();
        match aipl::codegen::fill_or_add_sections_file(&path.to_string_lossy(), &fills) {
            Ok(()) => {
                for (section, _) in &fills {
                    if !checked.fixed.contains(section) {
                        checked.fixed.push(section.clone());
                    }
                }
            }
            Err(e) => {
                checked.fix_error = Some(e.to_string());
                rest.extend(fixable);
            }
        }
    }
    checked.sections = rest;
}

/// Check `file`, whose text is `src`, against the canonical format, rewriting it first when `fix`
/// is set. Alongside the verdict comes the text now in the file, when it was rewritten.
///
/// Done before anything else is checked, because formatting moves line numbers and
/// a `check --compile` or `report` section records them: fixing those first would record
/// positions the next format changes. Unformatted source is a `check` failure, but
/// not a fatal one: it is reported and the file's tests still run, so one
/// invocation surfaces every problem — the same reason a file that fails to
/// compile doesn't stop the run.
///
/// A source that does not parse is left alone and is no complaint. Loading
/// it reports the syntax error, which is the diagnostic that actually helps;
/// "needs formatting" stacked on top of it is noise. A source that parses and that the
/// formatter still refuses is the formatter's bug, and is reported as a failure: the file
/// cannot be brought to canonical format, and saying nothing would pass it.
fn check_format(file: &Path, src: &str, fix: bool) -> (Formatting, Option<String>) {
    let answer = aipl::codegen::format_source(src, aipl::codegen::FORMAT_WIDTH)
        .map_err(|refusal| refusal.message);
    match check::format_verdict(src, answer, || aipl::parse(src).is_ok()) {
        check::FormatVerdict::Clean => (Formatting::Clean, None),
        check::FormatVerdict::Refused(why) => (Formatting::RewriteFailed(why), None),
        check::FormatVerdict::Rewrite(_) if !fix => (Formatting::Needs, None),
        check::FormatVerdict::Rewrite(formatted) => match std::fs::write(file, &formatted) {
            Ok(()) => (Formatting::Rewritten, Some(formatted)),
            Err(e) => (Formatting::RewriteFailed(e.to_string()), None),
        },
    }
}

/// Check one file end to end: its format, then (loading, compiling, running its
/// tests and validating its sections), then `--fix`'s repairs. Nothing is printed: it is all in
/// the returned [`CheckResult`], for the caller to render in the order its mode wants. Several
/// files are checked at once, each on its own thread.
fn check_path(
    path: &Path,
    label: &str,
    project_root: &Path,
    sections: bool,
    fix: bool,
    baseline: Option<&sections::Baseline>,
    parts: Parts,
    dbg: DebugOptions,
) -> CheckResult {
    let _progress = check::FileProgress::enter(label);
    // The parts the file's own `check` sections pin are run for the sections (see
    // `check_resolved`), not here: a section that records a failing run must not fail the file.
    // Read once: the sections and the format are both read from this text, and a rewrite
    // replaces it with what it wrote.
    let mut src = match std::fs::read_to_string(path) {
        Ok(src) => src,
        Err(e) => {
            return CheckResult {
                label: label.to_string(),
                formatting: Formatting::Clean,
                imports_dropped: false,
                imports_moved: false,
                run: TestRun::default(),
                outcome: Err(format!("error: could not read {label}: {e}")),
            };
        }
    };
    // `--fix` drops the imports nothing references first: it changes the lines the formatting and
    // the sections below are read from.
    let mut imports_dropped = false;
    let mut imports_moved = false;
    if fix {
        let moved = aipl::codegen::with_imports_moved(&src);
        imports_moved = moved != src;
        let fixed = aipl::codegen::without_unused_imports(&moved);
        imports_dropped = fixed != moved;
        if fixed != src {
            if let Err(e) = std::fs::write(path, &fixed) {
                return CheckResult {
                    label: label.to_string(),
                    formatting: Formatting::Clean,
                    imports_dropped: false,
                    imports_moved: false,
                    run: TestRun::default(),
                    outcome: Err(format!("error: could not write {label}: {e}")),
                };
            }
            src = fixed;
        }
    }
    let mut spec = parts.loads().then(|| spec_of(&src, label));
    let pinned = match &spec {
        Some(Ok(spec)) if sections => sections::pinned_parts(spec),
        _ => Parts {
            format: false,
            compile: false,
            tests: false,
            benchmarks: false,
        },
    };
    // A rewrite still formats a file whose section records the formatting: the section is then
    // refreshed against the formatted text.
    let format = parts.format && (fix || !pinned.format);
    let parts = parts.without(pinned);
    // Reported before the tests run, and either way: the point is to end the
    // invocation knowing about every problem, not just the first kind.
    let formatting = if format {
        let _formatting = check::Timer::start(check::Phase::Formatting);
        let (formatting, rewritten) = check_format(path, &src, fix);
        if let Some(rewritten) = rewritten {
            src = rewritten;
        }
        formatting
    } else {
        Formatting::Clean
    };
    // Formatting moved the lines a recorded diagnostic names, so what follows reads the new text.
    if formatting == Formatting::Rewritten && spec.is_some() {
        spec = Some(spec_of(&src, label));
    }
    let mut run = TestRun::default();
    let outcome = if let Some(spec) = spec {
        spec.and_then(|spec| {
            check_resolved(
                path,
                label,
                project_root,
                sections,
                &spec,
                baseline,
                parts,
                &mut run,
                dbg,
            )
        })
    } else {
        Ok(Checked {
            exit_code: 0,
            traces: None,
            sections: Vec::new(),
            fixed: Vec::new(),
            fix_error: None,
            ran_tests: false,
        })
    };
    // Anything a run that failed part-way left behind belongs to this file, not the next.
    run.absorb(aipl::codegen::take_test_run());
    let outcome = outcome.map(|mut checked| {
        if fix {
            let _fixing = checked
                .sections
                .iter()
                .any(|found| found.fix.is_some())
                .then(|| check::Timer::start(check::Phase::Fixing));
            apply_fixes(path, &mut checked);
        }
        checked
    });
    CheckResult {
        label: label.to_string(),
        formatting,
        imports_dropped,
        imports_moved,
        run,
        outcome,
    }
}

/// `check [path...]` — JIT-run every function's `.test({ .. })` block, run its
/// `.benchmark({ .. })` block in an instrumented build, and report.
///
/// With no path, checks every `.aipl` file under the working directory: `aipl
/// check` on its own is meant to be a project's whole handoff step. A path may
/// be a file (check just that one, for targeted development) or a directory
/// (check the tree under it), and several may be given.
///
/// Checking many files in one process is the point: each file still becomes its
/// own program — a file's tests are its own, since the loader drops imported
/// functions' `.test` bodies — but the ~0.2s dogfood-engine link is a lazy
/// per-thread `thread_local!`, so a batch pays it once per worker thread instead of once per
/// file. The workers draw files from one queue (`--jobs`, every core by default), and the results
/// are reported in the order the files were given, so the output does not depend on which worker
/// was quicker.
///
/// Each file is also checked against the canonical format, since a project running
/// `aipl check` as its handoff gate wants one command to say whether the tree is
/// ready — not two. `--fix` is the same question answered by repairing: it formats
/// the file, then refreshes the sections that no longer match (see [`apply_fixes`]),
/// and leaves the failures a rewrite cannot repair — so it is also how a tree is
/// made ready.
///
/// A file's trailing `--- section ---` blocks are expectations about it, and are
/// validated too (see [`sections`]): `check --compile` for a file that must not compile,
/// `stdout`/`stderr`/`exit code`/`cli`/`expect file:` for what its `main` does.
/// `--ignore-sections` checks the tests alone, for a caller that validates the
/// sections itself.
///
/// A file that fails to compile, or fails formatting, is reported and does *not*
/// stop the run; you get every problem in the codebase from one invocation
/// rather than the first one. Exit code 0 only if every file was formatted,
/// compiled, had every test pass, and matched its sections.
fn check_cmd(args: &[String]) -> ExitCode {
    let started = std::time::Instant::now();
    let (args, dbg) = take_debug_flag(args);
    let (args, selected) = Parts::take_from(args);
    // A selector names the parts to run, and a file's recorded sections are not among them: they
    // are validated when nothing is selected, like the baseline.
    let parts = selected.unwrap_or(Parts::ALL);
    let validate_sections = selected.is_none() && !args.iter().any(|a| a == "--ignore-sections");
    let fix = args.iter().any(|a| a == "--fix");
    let batch = args.iter().any(|a| a == "--batch");
    let from_git_diff = args.iter().any(|a| a == "--from-git-diff");
    if !args.iter().any(|a| a == "--no-progress") {
        check::enable_progress();
    }
    let (args, baseline_path) = match take_value_flag(args, "--baseline") {
        Ok(taken) => taken,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    let (args, jobs) = match take_value_flag(args, "--jobs").and_then(|(rest, text)| {
        text.map(|text| match text.parse::<usize>() {
            Ok(n) if n > 0 => Ok(n),
            _ => Err(format!("--jobs needs a positive number, not {text:?}")),
        })
        .transpose()
        .map(|jobs| (rest, jobs))
    }) {
        Ok(taken) => taken,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    let baseline = match baseline_path.map(|path| read_baseline_table(&path)) {
        Some(Ok(table)) => Some(table),
        Some(Err(msg)) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
        None => None,
    };
    let args: Vec<String> = args
        .into_iter()
        .filter(|a| {
            !matches!(
                a.as_str(),
                "--ignore-sections" | "--fix" | "--batch" | "--no-progress" | "--from-git-diff"
            )
        })
        .collect();

    // One explicit file keeps the single-file report: bare `test <name>` headers
    // and the runtime's own summary line. Anything else — no argument, a
    // directory, or several paths — is a batch, which prefixes failures with
    // their file and prints one aggregate; so is one file under `--batch`, for a caller
    // that reads the aggregate whatever it asked about.
    let single = args.len() == 1 && Path::new(&args[0]).is_file() && !batch;

    let mut files = Vec::new();
    if args.is_empty() && !from_git_diff {
        collect_aipl(Path::new("."), &mut files);
    }
    for arg in &args {
        let path = Path::new(arg);
        if path.is_dir() {
            collect_aipl(path, &mut files);
        } else if path.exists() {
            if let Err(e) = loader::require_source_extension(path) {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            files.push(path.to_path_buf());
        } else {
            eprintln!("no such file or directory: {arg}");
            return ExitCode::FAILURE;
        }
    }
    if from_git_diff {
        match changed_aipl_files() {
            Ok(changed) => files.extend(changed),
            Err(msg) => {
                eprintln!("{msg}");
                return ExitCode::FAILURE;
            }
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() && from_git_diff {
        // Asked for what changed, and nothing did: that is an answer, not a tree with no sources.
        eprintln!("no changed .aipl files");
        return ExitCode::SUCCESS;
    }
    if files.is_empty() {
        // Checking nothing and reporting success would quietly disarm a handoff
        // that runs a bare `aipl check`, so an empty tree is a failure.
        let where_ = if args.is_empty() {
            ".".to_string()
        } else {
            args.join(", ")
        };
        eprintln!("no .aipl files found under {where_}");
        return ExitCode::FAILURE;
    }

    // Captured before anything stages a scratch directory: this is the root the
    // discovered labels are relative to, and so what a `trace(..)` names its
    // file against (see `check_file`).
    let project_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    // Canonical, so it shares a spelling with the canonical paths it is stripped from.
    let project_root_canonical =
        std::fs::canonicalize(&project_root).unwrap_or_else(|_| project_root.clone());
    let project_root = project_root_canonical.clone();

    // Resolve up front: the tests below run from a scratch directory, so a
    // relative path would no longer find its file. Diagnostics keep naming the
    // path as discovery found it — except an absolute one under the project root, which
    // is named relative to it: output that names a place on this machine is output nobody
    // else can reproduce.
    let resolved: Vec<(PathBuf, String)> = files
        .iter()
        .map(|f| {
            let abs = std::fs::canonicalize(f).unwrap_or_else(|_| f.clone());
            let label = loader::root_label(
                if f.is_absolute() { &abs } else { f },
                Some(&project_root_canonical),
            );
            (abs, label)
        })
        .collect();

    // The files are checked by a pool of workers drawing from one queue, and reported in the order
    // they were given, as each result is ready, whichever worker finished it. A file's own
    // tests run on one thread: the runtime keeps what they did per thread.
    let jobs = jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, usize::from))
        .clamp(1, resolved.len());
    // The queue is costliest first, so the file that takes longest is not left for last.
    let costs = match &baseline {
        Some(table) => compile_costs(&files, table),
        None => file_sizes(&files),
    };
    let queue = check::costliest_first(&costs);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let finished: std::sync::Mutex<Vec<Option<CheckResult>>> =
        std::sync::Mutex::new((0..resolved.len()).map(|_| None).collect());
    let ready = std::sync::Condvar::new();
    // What the workers spent on files, summed over the workers, for the timing line.
    let busy_nanos = std::sync::atomic::AtomicU64::new(0);

    let mut totals = BatchTotals::default();
    let mut passed = true;
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            std::thread::Builder::new()
                // As `main`'s worker has: debug codegen recurses per AST node.
                .stack_size(256 * 1024 * 1024)
                .spawn_scoped(scope, || {
                    // The summary is printed here, once both kinds of test have run, rather than
                    // by the JIT runner when its own tests finish.
                    aipl::codegen::set_quiet_summary(true);
                    loop {
                        let turn = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(&at) = queue.get(turn) else {
                            break;
                        };
                        let (path, label) = &resolved[at];
                        // A single file keeps its own report, which names no file: its failures
                        // are bare.
                        if !single {
                            aipl::codegen::set_test_file(Some(label));
                        }
                        // A panic is this file's failure, not a result that never comes: the
                        // report is waiting on it, and would wait for ever.
                        let busy_from = std::time::Instant::now();
                        let checked =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                check_path(
                                    path,
                                    label,
                                    &project_root,
                                    validate_sections,
                                    fix,
                                    baseline.as_ref(),
                                    parts,
                                    dbg,
                                )
                            }));
                        let result = checked.unwrap_or_else(|panic| {
                            // Whatever the tests had recorded before it died is not the next
                            // file's.
                            aipl::codegen::take_test_run();
                            let why = panic
                                .downcast_ref::<&str>()
                                .map(|s| s.to_string())
                                .or_else(|| panic.downcast_ref::<String>().cloned())
                                .unwrap_or_else(|| "no message".to_string());
                            CheckResult {
                                label: label.clone(),
                                formatting: Formatting::Clean,
                                imports_dropped: false,
                                imports_moved: false,
                                run: TestRun::default(),
                                outcome: Err(format!("error: checking {label} panicked: {why}")),
                            }
                        });
                        busy_nanos.fetch_add(
                            u64::try_from(busy_from.elapsed().as_nanos()).unwrap_or(u64::MAX),
                            std::sync::atomic::Ordering::Relaxed,
                        );
                        finished.lock().unwrap_or_else(|e| e.into_inner())[at] = Some(result);
                        ready.notify_all();
                    }
                })
                .expect("spawn a checking thread");
        }
        for at in 0..resolved.len() {
            let result = {
                let mut done = finished.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(result) = done[at].take() {
                        break result;
                    }
                    done = ready.wait(done).unwrap_or_else(|e| e.into_inner());
                }
            };
            totals.add(&result);
            passed = result.passed();
            print!("{}", result.render_report());
            if single && result.outcome.is_ok() {
                print!("{}", check::render_failures(&result.run.failure_report));
                if let Some(summary) = result.render_summary() {
                    println!("{summary}");
                }
            }
        }
    });

    if !single {
        print!("{}", totals.render());
        passed = totals.passed_all();
    }
    eprint!(
        "{}",
        check::render_runtime(
            resolved.len(),
            started.elapsed(),
            jobs,
            check::take_spent(std::time::Duration::from_nanos(
                busy_nanos.load(std::sync::atomic::Ordering::Relaxed)
            )),
        )
    );
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `report <file.aipl> [--machine] [-- args...]` — run the file once in the
/// instrumented build and print what it cost.
///
/// What it runs is what the cases harness measures for the baseline table: the
/// file's `main`, or for a library with only `.test` blocks the synthesized test
/// driver (so the report is of the same run `aipl check` makes, minus
/// `.benchmark` blocks). It is built and run the way `check` stages a file —
/// `--- file: ---` companions beside it, in a scratch directory the program runs
/// in — so a program that reads fixtures or writes files neither fails nor
/// litters.
///
/// Exit 0, or 1 when the file does not compile, cannot be run, or leaks.
fn report_cmd(args: &[String]) -> ExitCode {
    let (args, dbg) = take_debug_flag(args);
    let mut machine = false;
    let mut file: Option<&str> = None;
    let mut program_args: Option<Vec<String>> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--" => {
                program_args = Some(args[i + 1..].to_vec());
                break;
            }
            "--machine" => machine = true,
            other if file.is_none() => file = Some(other),
            other => {
                eprintln!("unexpected arg {other:?}");
                return ExitCode::FAILURE;
            }
        }
        i += 1;
    }
    let Some(file) = file else {
        eprintln!("missing source file");
        return ExitCode::FAILURE;
    };
    // Named as the user wrote it, before the path is made absolute below.
    if let Err(e) = loader::require_source_extension(Path::new(file)) {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let Ok(path) = std::fs::canonicalize(file) else {
        eprintln!("no such file: {file}");
        return ExitCode::FAILURE;
    };
    let result = report_resolved(&path, file, program_args, dbg);
    let stats = match result {
        Ok(stats) => stats,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    if machine {
        println!("{}", stats.render_machine());
    } else {
        print!("{}", stats.render_report());
    }
    match stats.leaked() {
        Some(n) => {
            eprintln!(
                "leak: {n} of {} allocations were never freed ({} deallocations)",
                stats.allocations, stats.deallocations
            );
            ExitCode::FAILURE
        }
        None => ExitCode::SUCCESS,
    }
}

/// [`report_cmd`] up to the printing: stage the file, build it, run it.
fn report_resolved(
    path: &Path,
    label: &str,
    program_args: Option<Vec<String>>,
    dbg: DebugOptions,
) -> Result<aipl::perf::PerfStats, String> {
    let spec = read_spec(path, label)?;
    // The project is the directory `report` is run from, as it is for `check` and `run`
    // (DESIGN_PRINCIPLES.md §7): that root is what an `assert` or `trace` names its file
    // relative to, and the name is baked into the binary's data, so run from elsewhere the
    // same file has a different `binary size`. The cases harness roots a case at the
    // repository, which is where a pinned `--- report ---` is made.
    let project_root = env::current_dir()
        .and_then(|dir| dir.canonicalize())
        .map_err(|e| format!("current dir: {e}"))?;
    // Explicit arguments win; otherwise the file's own `--- cli ---`.
    let cli = program_args.unwrap_or_else(|| spec.cli.clone());
    in_staged_dir(path, &spec, &project_root, |staged| {
        report_file(staged, label, &cli, dbg)
    })?
}

fn report_file(
    staged: &Staged,
    label: &str,
    cli: &[String],
    dbg: DebugOptions,
) -> Result<aipl::perf::PerfStats, String> {
    let render = |e| render_err_at(&staged.entry, label, e);
    // A report is what a file's `--- report ---` section is checked against.
    let program = loader::load_program_checked(&staged.entry, &staged.root).map_err(render)?;
    let stem = staged
        .entry
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("a.out");
    // The staged scratch directory the program runs in (see `in_staged_dir`).
    aipl::perf::measure_program(&program, stem, cli, &staged.run_dir, dbg).map_err(|e| match e {
        aipl::perf::MeasureError::Compile(errors) => render(errors),
        aipl::perf::MeasureError::Link(e) => e.to_string(),
        aipl::perf::MeasureError::Run(msg) => msg,
    })
}

/// Serve the Language Server Protocol on stdin/stdout.
///
/// Everything a server needs to know it is told by the client in `initialize`,
/// so the only argument accepted is `--stdio`, and it is accepted because
/// clients send it rather than because it decides anything: it is how a client
/// announces which transport it is using, and `vscode-languageclient` appends
/// it unprompted for `TransportKind.stdio`. Stdio is the only transport here,
/// so the flag is a no-op — and refusing it means refusing to start for a
/// client that did nothing wrong.
///
/// Anything else is reported. A stray argument is almost always a person
/// running this by hand expecting output.
fn lsp_cmd(args: &[String]) -> Result<(), String> {
    if let Some(arg) = args.iter().find(|arg| *arg != "--stdio") {
        return Err(format!(
            "`lsp` takes no arguments other than `--stdio` (got {arg:?}); it is spawned by an \
             editor and speaks the Language Server Protocol on stdin/stdout"
        ));
    }
    // An editor that goes away closes the pipe, which `serve_stdio` reports as
    // a broken pipe rather than as an error worth printing.
    match aipl::lsp::serve_stdio() {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(format!("language server: {e}")),
    }
}

fn ir_cmd(args: &[String]) -> Result<(), String> {
    let (args, dbg) = take_debug_flag(args);
    let file = args.first().ok_or("missing source file")?;
    let program = loader::load_program(Path::new(file)).map_err(|e| render_err(file, e))?;
    let comp = Compilation::new_with_ir(&program, dbg, &aipl::codegen::all_functions(&program))
        .map_err(|e| render_err(file, program.diagnose(e)))?;
    print!("{}", comp.ir());
    Ok(())
}

/// `doc <file>` — print the file's own `# ..` documentation, then the block
/// above each declaration. Undocumented declarations are skipped. Parses just
/// this file (it doesn't resolve imports, compile, or run it), so docs come out
/// under the names written here — not the loader's cross-file-mangled forms —
/// and are available even for code that wouldn't otherwise build.
fn doc_cmd(args: &[String]) -> Result<(), String> {
    let (args, _dbg) = take_debug_flag(args);
    let file = args.first().ok_or("missing source file")?;
    loader::require_source_extension(Path::new(file)).map_err(|e| e.to_string())?;
    let src = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    // Strip any trailing `--- .. ---` harness sections (some `.aipl` files carry
    // a `--- stdout ---` block) so the source parses on its own.
    let stripped = aipl::strip_test_sections(&src);
    let label = named(Path::new(file));
    let program = aipl::parse(stripped).map_err(|e| e.render(stripped, &label))?;
    // The file's own documentation leads, under the file's name — it is about
    // no declaration, so it has no other name to print under.
    if let Some(doc) = &program.doc {
        print_doc(&label, doc);
    }
    for item in &program.items {
        // Every kind of declaration a `# ..` block can sit above; an `import`
        // declares nothing, so it is the one item with no documentation slot.
        let (name, doc) = match item {
            aipl::ast::Item::Fn(f) => (&f.name, &f.doc),
            aipl::ast::Item::Struct(s) => (&s.name, &s.doc),
            aipl::ast::Item::Variant(v) => (&v.name, &v.doc),
            aipl::ast::Item::Refinement(r) => (&r.name, &r.doc),
            aipl::ast::Item::Const(c) => (&c.name, &c.doc),
            aipl::ast::Item::Import(_) => continue,
        };
        if let Some(doc) = doc {
            print_doc(name, doc);
        }
        // A parameter's docs are printed as `fn.parameter`, as a case's are under its variant.
        if let aipl::ast::Item::Fn(f) = item {
            for param in &f.sig.params {
                if let Some(doc) = &param.doc {
                    print_doc(&format!("{}.{}", f.name, param.name), doc);
                }
            }
        }
        // A struct's fields are printed as `Struct.field`, as a function's parameters are.
        if let aipl::ast::Item::Struct(s) = item {
            for field in &s.fields {
                if let Some(doc) = &field.doc {
                    print_doc(&format!("{}.{}", s.name, field.name), doc);
                }
            }
        }
        // A variant's cases carry docs of their own, printed as `Variant.Case`
        // so a case reads as the alternative of its type that it is.
        if let aipl::ast::Item::Variant(v) = item {
            for case in &v.cases {
                if let Some(doc) = &case.doc {
                    print_doc(&format!("{}.{}", v.name, case.name), doc);
                }
            }
        }
    }
    Ok(())
}

/// One documented name: the name on its own line, its doc lines indented
/// beneath it, and a blank line after.
fn print_doc(name: &str, doc: &str) {
    println!("{name}");
    for line in doc.lines() {
        println!("    {line}");
    }
    println!();
}

/// `docs [path...] [-o <dir>] [--name <title>]` — write an HTML documentation
/// site for a project's AIPL source.
///
/// The whole-project counterpart of [`doc_cmd`]: that one prints one file's
/// documentation to stdout, this one indexes every `.aipl` under each
/// `path` and writes a browsable static site. Several paths document one site,
/// which is how a project keeps its library and its examples together
/// (`aipl docs crates examples`).
///
/// Paths in the site are shown relative to the working directory, whatever the
/// arguments were, so a page reads `crates/aipl-mono/src/builtin_grammar.aipl`.
///
/// Files that do not parse are reported and skipped rather than failing the
/// run — a project usually has a few deliberate error fixtures, and documenting
/// the rest of it is still worth doing.
///
/// A `guide/` directory in the working directory is the project's guide: its
/// `.md` files, in file-name order, are the chapters the index lists above the
/// files (see `aipl_docs::Chapter`).
fn docs_cmd(args: &[String]) -> Result<(), String> {
    let (args, _dbg) = take_debug_flag(args);
    let mut paths: Vec<&str> = Vec::new();
    let mut out: Option<PathBuf> = None;
    let mut name: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                let dir = args.get(i + 1).ok_or("-o needs a directory")?;
                out = Some(PathBuf::from(dir));
                i += 2;
            }
            "--name" => {
                name = Some(args.get(i + 1).ok_or("--name needs a title")?.clone());
                i += 2;
            }
            flag if flag.starts_with('-') => {
                return Err(format!("unexpected argument {flag:?}"));
            }
            path => {
                paths.push(path);
                i += 1;
            }
        }
    }
    if paths.is_empty() {
        paths.push(".");
    }
    let out = out.unwrap_or_else(|| PathBuf::from("docs"));

    aipl::install_parser_hooks();
    // A file argument documents just that file; a directory is walked (the same
    // walk `check` uses, so the two agree on what counts as project source).
    let mut files = Vec::new();
    for path in &paths {
        let path = Path::new(path);
        if path.is_file() {
            loader::require_source_extension(path).map_err(|e| e.to_string())?;
            files.push(path.to_path_buf());
        } else {
            collect_aipl(path, &mut files);
        }
    }
    files.sort();
    files.dedup();
    if files.is_empty() {
        return Err(format!("no .aipl files under {}", paths.join(", ")));
    }

    let mut index = aipl::index::Index::new();
    let mut skipped = 0usize;
    for path in &files {
        let src = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        // A file that does not parse says nothing about the rest of the tree.
        if index.add(path.clone(), &src).is_err() {
            skipped += 1;
        }
    }

    // Paths are displayed relative to the working directory rather than to any
    // one argument, so `aipl docs crates examples` shows both trees under the
    // names they are known by.
    let here = Path::new(".");
    let project = name.unwrap_or_else(|| {
        std::env::current_dir()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "AIPL".to_string())
    });
    let guide = read_guide(Path::new("guide"))?;
    aipl::docs::write_site(&index, &guide, here, &project, &out, &|src, width| {
        aipl::codegen::format_source(src, width).ok()
    })
    .map_err(|e| e.to_string())?;

    let documented = files.len() - skipped;
    println!(
        "wrote {} to {}",
        plural(documented, "page"),
        out.join("index.html").display()
    );
    if skipped > 0 {
        println!("skipped {} that did not parse", plural(skipped, "file"));
    }
    Ok(())
}

/// The chapters of the guide in `dir`: every `.md` file in it, in file-name
/// order, which is what the numbers in `01-programs.md` are for. A project with
/// no such directory has no guide, which is not an error.
fn read_guide(dir: &Path) -> Result<Vec<aipl::docs::Chapter>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let name = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(aipl::docs::Chapter { name, text })
        })
        .collect()
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("{n} {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn build_cmd(args: &[String]) -> Result<(), String> {
    let mut file: Option<&str> = None;
    let mut output: Option<PathBuf> = None;
    let mut dbg = DebugOptions::OFF;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--output" => {
                let v = args.get(i + 1).ok_or("`-o` requires a path")?;
                output = Some(PathBuf::from(v));
                i += 2;
            }
            "--debug" => {
                dbg = DebugOptions::new(true);
                i += 1;
            }
            other => {
                if file.is_some() {
                    return Err(format!("unexpected arg {other:?}"));
                }
                file = Some(other);
                i += 1;
            }
        }
    }
    let file = file.ok_or("missing source file")?;
    let src_path = Path::new(file);
    let stem = src_path
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or("a.out");
    let output = output.unwrap_or_else(|| PathBuf::from(binary::default_exe_name(stem)));

    let program = loader::load_program(src_path).map_err(|e| render_err(file, e))?;
    let comp = ObjectCompilation::new(&program, stem, dbg, false)
        .map_err(|e| render_err(file, program.diagnose(e)))?;
    // After the compile, so a genuine error is what a broken program hears about,
    // and before anything is written, so a refused build leaves no executable
    // behind. `trace` is for watching a program run (`aipl run`), and a binary
    // that outlives that is exactly what it must not reach — which is what lets it
    // print without declaring an effect. See `trace_diagnostics`.
    let traces = aipl::trace_diagnostics(&program, "build");
    if !traces.is_empty() {
        return Err(render_err(file, program.diagnose(traces)));
    }
    let obj_bytes = comp.emit().map_err(|e| e.to_string())?;
    binary::link(&obj_bytes, &output).map_err(|e| e.to_string())?;
    println!("wrote {}", output.display());
    Ok(())
}

/// Remove `--flag <value>` from `args`, returning the value. An error when the flag has no value.
fn take_value_flag(args: Vec<String>, flag: &str) -> Result<(Vec<String>, Option<String>), String> {
    let mut rest = Vec::new();
    let mut value = None;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        if arg == flag {
            value = Some(args.next().ok_or_else(|| format!("{flag} needs a value"))?);
        } else {
            rest.push(arg);
        }
    }
    Ok((rest, value))
}

/// How big each of `files` is, in bytes: what checking it costs when nothing better is known.
fn file_sizes(files: &[PathBuf]) -> Vec<u64> {
    files
        .iter()
        .map(|file| std::fs::metadata(file).map_or(0, |meta| meta.len()))
        .collect()
}

/// What checking each of `files` costs, as a number to order the queue by: the code bytes of its
/// row in the baseline table. What a check spends is compiling the program, twice (to run its
/// tests and to measure it), and that follows the size of the code, not how long the program then
/// runs: across the twelve slices of a corpus run the sum of code bytes predicted a slice's CPU
/// time at r = 0.99, and the sum of instructions at r = 0.26. A file with no row (a library a case
/// imports) costs what its source size says at the median bytes of code per byte of source.
fn compile_costs(files: &[PathBuf], table: &sections::Baseline) -> Vec<u64> {
    let sizes = file_sizes(files);
    let rows: Vec<Option<u64>> = files
        .iter()
        .map(|file| {
            let name = file.to_string_lossy();
            let key = name.trim_start_matches("./").trim_end_matches(".aipl");
            table.rows.get(key).map(|row| row[4])
        })
        .collect();
    let mut ratios: Vec<f64> = rows
        .iter()
        .zip(&sizes)
        .filter_map(|(row, size)| {
            row.filter(|_| *size > 0)
                .map(|code| code as f64 / *size as f64)
        })
        .collect();
    ratios.sort_by(f64::total_cmp);
    let ratio = ratios.get(ratios.len() / 2).copied().unwrap_or(1.0);
    rows.iter()
        .zip(&sizes)
        .map(|(row, size)| row.unwrap_or((*size as f64 * ratio) as u64))
        .collect()
}

/// The baseline table `--baseline` names, read once for the whole run.
fn read_baseline_table(path: &str) -> Result<sections::Baseline, String> {
    let rows = aipl::perf::read_baseline(Path::new(path))
        .ok_or_else(|| format!("cannot read the baseline table {path}"))?;
    Ok(sections::Baseline {
        path: path.to_string(),
        rows,
    })
}
