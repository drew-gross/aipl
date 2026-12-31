//! `cargo handoff` — the one-command pre-handoff gate for this repo.
//!
//! It runs the finish-a-task sequence in dependency order, paying for the
//! *expensive* regeneration steps (perf/section refill, dogfood-IR regen — each
//! a full-corpus run) only when a test run proves they're needed, and stopping
//! with a pointed message on any failure a refill can't fix. One command instead
//! of hand-driving six, so it's the whole sequence in a fraction of the tokens.
//!
//! # Order & why
//!
//! 0. Startup. Clears nextest listing processes orphaned by an interrupted run,
//!    removes a staged IR artifact left by one, and reports the
//!    process chain the gate runs under — warning when it does not start from an
//!    application, since the suite links and runs two binaries per case and
//!    macOS assesses each new one serially unless the chain starts from a
//!    terminal exempted under Developer Tools (see [`machine::ancestry`]).
//! 1. `cargo fmt` (Rust), then a build, then the `format_corpus` helper (every
//!    checked-in `.aipl`), then a compile check. Formatting is cheap and
//!    *span-shifting*, so doing it ahead of the test runs means a
//!    formatting-only fix never costs a second full-corpus run.
//!
//!    The build is its own step for attribution: every step here is a `cargo`
//!    invocation, so whichever runs first silently absorbs any pending rebuild —
//!    which is how the formatting step came to report ~850s for ~38s of formatting. It
//!    goes after `cargo fmt` (which can invalidate what it built) and before
//!    `format_corpus` (which, since the dogfooded `.aipl` sources became
//!    run-time reads, no longer can).
//! 1b. If any dogfooded `.aipl` (under `aipl-codegen/src` or `aipl-mono/src`, whose
//!    builtin sources are embedded in the artifact) is newer than the checked-in `dogfood.o`,
//!    regenerate and promote the artifact *before* anything runs against it.
//!    A stale artifact does not fail tidily — the compiler runs on it, so the
//!    fresh Rust half and the stale AIPL half disagree and misbehave wherever
//!    they touch, which reads as an unrelated case failing its `.test`. That is
//!    the one category a refill cannot fix, so the gate stops — before the
//!    regeneration that would have fixed it. Doing it here costs no extra suite
//!    run: the discovery run below becomes the corpus validation that step 5
//!    would otherwise have run separately.
//!    `cargo handoff --regen-ir` is the sequence up to here and no further: format, build, and the
//!    artifact brought current, for a bootstrap round that needs the next edit to see it.
//! 2. Discovery run: the suite's non-case tests under nextest, and the corpus as
//!    `aipl check` (a thread per core), each file held to its sections and its
//!    baseline row ([`corpus_run`]). Three outcomes:
//!    - green → done.
//!    - only fillable staleness (a section mismatch, a drifted per-case
//!      `#[test]` list, a stale docs site, a stale per-project compiler, or IR
//!      staleness) → remediate
//!      (steps 3-5), then
//!      re-confirm. Refreshing a section is always recoverable
//!      (`git reset --hard HEAD`), so even behavioral sections (stdout / exit
//!      code / errors / check) are refilled and the git diff is the review
//!      surface, flagged at the end.
//!    - any failure that did not ask for a regeneration (a compile/link error, a
//!      crash, a leak, a failed in-language `.test`, a Rust assertion — anything
//!      that printed no `handoff-fill:` marker) → STOP. Nothing is fillable
//!      unless the failing test says so: see [`discovery`] and
//!      `handoff::protocol`. A refill would just burn a full corpus run without
//!      fixing it.
//! 3. `fill_case_tests` regenerates the checked-in per-case `#[test]` list when a
//!    case file was added or removed. First, so a new case can reach step 4.
//! 4. `fill_expected`, scoped with `AIPL_CASE` to the mismatched cases (all of
//!    them, in one run — see the step), refreshes just those cases' sections
//!    from actual output rather than the whole corpus.
//! 4b. `fill_docs` regenerates the checked-in `docs/` site. Before the IR steps,
//!    because step 5's staged-IR corpus run executes the whole suite — a site
//!    still stale there fails that run, and handoff would read the failure as
//!    "the candidate IR is wrong".
//! 4c. `fill_tmlanguage` regenerates the checked-in TextMate grammar from the
//!    lexer rules. Beside step 4b for the same reason: it is stale-able by a
//!    lexer change, and the staged-IR corpus run would read the stale file as a
//!    bad candidate.
//! 5. Staged dogfood-IR regen: fill → validate → corpus run against the staged
//!    artifact → auto-promote when that run is green. That corpus run skips two
//!    tests — see [`STAGED_IR_SKIP`]: the per-project compiler checks cannot be
//!    true yet, because the step that repairs them is 5c, which has to come
//!    after the promote. It is the same hazard step 4b avoids by moving, and
//!    this one cannot move. Then (step "5b") a
//!    rebuild, if step 3 regenerated the per-case `#[test]` list — the one thing
//!    the remediation steps rewrite that is compiled in rather than read at run
//!    time. Its own labelled step purely so the timing report attributes that
//!    compile to the thing that caused it instead of to the final run.
//! 5c. `fill_project_compilers` re-copies the compiler each project under
//!    `projects/` carries (DESIGN_PRINCIPLES.md §7). Last of the remediation
//!    steps, because it has to copy the *final* compiler and the promote above
//!    rewrites `dogfood.o`, which is linked into it. The check is against a
//!    fingerprint of the compiler's whole source tree, so any compiler change at
//!    all makes every project stale — the most routinely fillable staleness
//!    there is, and one that would stop nearly every run if it were treated as a
//!    failure.
//! 6. Final run confirms green against the live (promoted) artifacts —
//!    *scoped*, when the remediation was confined to section refills, to those
//!    refilled cases plus every test that is not a per-case test. A case this
//!    skips passed in the discovery run and has read-for-read identical inputs
//!    since, so re-running it re-establishes nothing, and per-case tests are the
//!    bulk of the suite (864 of 1240, each ~0.9s of process and setup overhead
//!    for ~0.6s of work). Measured at 173s against 388s unscoped.
//!    A regenerated artifact or `#[test]` list is an input to cases that did
//!    *not* re-run, so either falls back to the full suite — see
//!    [`final_run_scope_from`], which states the whole argument.
//! 7. `refresh_baseline`, scoped to the cases whose row in
//!    `tests/performance_baseline.md` is missing or no longer matches their run
//!    (see [`settle_baseline`]). Last, because the numbers it records depend on
//!    everything above settling — a regenerated artifact moves the rows of the
//!    cases that monitor cost and compile it. A move is listed in the closing report and left in the git diff
//!    to review; it does not fail the gate.
//!
//! # Test runner
//!
//! `cargo nextest`, which runs each test in its own process (so one crashing
//! case can't take the binary down with it). Every step that actually *runs*
//! tests asks for the machine-readable event stream ([`Cmd::json`]), so
//! [`discovery`] reads structured records — each failure carrying its own
//! output — rather than grepping a presentation format. The `--no-run` builds
//! stay plain: nothing runs, so there are no events, and cargo's compile errors
//! are the point.
//!
//! One nextest difference this has to account for: it *defaults to fail-fast*,
//! the opposite of `cargo test`, so every whole-suite run below passes
//! `--no-fail-fast`. (It also skips doctests, of which the repo has none left —
//! the documented examples are ordinary tests in `tests/ffi.rs`.) `--color
//! never` keeps the human half of the output readable.
//!
//! # Exit status
//!
//! 0 = handoff green; 1 = stopped (the message says at which step and why).

mod discovery;
mod machine;
mod runner;

use std::path::{Path, PathBuf};

use runner::{Cmd, Runner, BOLD, DIM, GREEN, OFF};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        // Asks only what the start of the gate asks of the machine, before it does anything.
        ["--probe-environment"] => probe_environment(),
        // The start of the gate, up to the live artifact being current, and nothing after it.
        ["--regen-ir"] => handoff(Mode::RegenerateIr),
        _ => {
            // Refused rather than ignored: the gate is a several-minute run that
            // formats and rewrites files, and `cargo handoff --help` silently
            // *starting* one is a nasty way to find out what it takes.
            eprintln!(
                "handoff: unexpected argument (got {})\n\n{USAGE}",
                args.join(" ")
            );
            std::process::exit(2);
        }
    }
    handoff(Mode::Full);
}

const USAGE: &str = "\
usage: cargo handoff [--probe-environment | --regen-ir]

Runs the pre-handoff gate: format, test, regenerate what a run proved stale, and
confirm green. `HANDOFF_STEP_TIMEOUT` and `HANDOFF_VERBOSE` tune it (see the module
docs). On macOS it refuses to run from a process tree that does not start from an
application, because every binary a case links would then be assessed one at a time,
which roughly doubles its time. There is no way past the refusal: the tree is what
to fix.

`--probe-environment` makes that check and nothing else: it prints what the gate
would print, exits 2 when the gate would refuse, and exits 0 otherwise.

`--regen-ir` runs the gate as far as step 1b — format, build, and bring the live dogfood
artifact up to date with the dogfooded sources — and stops. It is not a handoff: nothing
has been run against the new artifact, so what it leaves is a candidate promoted unproven.
It is for the round of a bootstrap in which the next edit needs the artifact to know
something (a new builtin, an entry the Rust side calls), and a full run would spend its
corpus discovery on a tree about to change again. If the artifact turns out bad, `git
checkout` of `dogfood.o` and `dogfood.manifest` is the undo; the next `cargo handoff` is
what validates it.";

/// How much of the gate a run is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Every step.
    Full,
    /// Up to and including step 1b.
    RegenerateIr,
}

/// Target selection for every whole-suite step.
///
/// **`--workspace` is the one that matters.** Without it cargo builds only the
/// default package (`aipl`), whose test targets are the three integration
/// binaries — so every `#[cfg(test)]` module under `crates/*/src/` went unrun.
/// That is 57 tests, including the ones covering the 24-byte `str` layout, and
/// nothing noticed when they stopped *compiling*: a test target that is never
/// built cannot fail. It was found by running them by hand, which is the kind of
/// gap a gate exists to prevent.
///
/// `--all-targets` selects no additional tests today (both counts are the same),
/// and is passed to say what is meant: run everything, not just the test
/// targets, so a future bin or example carrying tests is covered by default
/// rather than by remembering to widen this.
const ALL_TESTS: [&str; 2] = ["--workspace", "--all-targets"];

/// The two tests the staged-IR corpus run must not run, both about the
/// compilers the projects under `projects/` carry.
///
/// `projects::checked_in_compilers_are_current` asserts each project's
/// checked-in `aipl` was built from the compiler sources as they stand. That
/// is a property of this *repository* (DESIGN_PRINCIPLES.md §7) and says
/// nothing about the candidate IR — and this gate is what repairs it, at
/// `fill_project_compilers`, which runs *after* this step. It has to: the
/// compiler it copies has to be the one built from the promoted artifact.
///
/// `projects::projects_pass_their_own_check` runs each project's own
/// checked-in compiler, so it is the same property seen from the other side: it
/// executes a binary with its own embedded artifact, never the candidate. It
/// fails when that binary cannot compile a source it reads at run time and has
/// since changed — an AIPL-implemented builtin using a feature the pinned
/// compiler lacks — and prints the same `handoff-fill: compilers`.
///
/// So a change that touches compiler sources *and* regenerates the IR used to
/// fail here, on the gate's own un-run remediation, and be reported as
/// "candidate IR is wrong — diff .staged vs live" — which sent you diffing an
/// artifact that was fine. Both still run in the discovery run and in the final
/// run, where they mean what they say.
///
/// This is the reasoning that already suppresses `no_staged_ir_pending` under
/// `AIPL_DOGFOOD_IR`: a test that cannot be true yet, skipped for the one step
/// whose job is something else. Matched as a substring so moving a test
/// between modules cannot silently un-skip it.
const STAGED_IR_SKIP: &str =
    "not test(checked_in_compilers_are_current) and not test(projects_pass_their_own_check)";

/// Every test that is not a per-case test: everything outside the `cases` binary, plus the few
/// in it that are not named for a case (`every_case_has_a_test`, the leak-gate test, the
/// harness's own unit tests). The per-case tests are what the
/// `aipl check` run over the corpus ([`corpus_run`]) does instead, so this is the rest of the suite.
///
/// Phrased as an exclusion of the `cases` binary, so a newly added non-case test, or one this gate
/// has never heard of, is run by default — the direction a gate has to fail in.
const NON_CASE_TESTS: &str = "not binary(=cases) or not test(/^(cases|examples|crates)_/)";

/// The suite's non-case tests, minus whatever `extra` (a filterset) excludes.
fn nextest_non_case(extra: Option<&str>) -> Cmd {
    let expr = match extra {
        Some(extra) => format!("({NON_CASE_TESTS}) and ({extra})"),
        None => NON_CASE_TESTS.to_string(),
    };
    Cmd::new("cargo")
        .args(["nextest", "run", "--color", "never", "--no-fail-fast"])
        .args(ALL_TESTS)
        .args(["-E", &expr])
        .json()
}

/// What the corpus is, as paths `aipl check` walks: every file under `tests/cases` and `crates`,
/// and the `.aipl` files directly in `examples` — its subdirectories hold libraries the examples
/// import, which are not cases and have no row in the baseline table.
fn corpus_paths() -> Vec<String> {
    let mut paths = vec!["tests/cases".to_string(), "crates".to_string()];
    let mut examples: Vec<String> = std::fs::read_dir("examples")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "aipl"))
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    examples.sort();
    paths.extend(examples);
    paths
}

/// The paths to re-check after refills, or `None` when the whole corpus has to be.
///
/// Narrowing is sound exactly when every input a *skipped* file read is byte-identical to what it
/// read during the discovery run that passed it. A regenerated artifact (`need_ir`) is an input to
/// every file. What is not a hazard: a refill rewrites only a file's own trailing sections, which
/// the parser strips from every file it reads, imports included, and a regenerated `#[test]` list,
/// docs site or project compiler is read by nothing `aipl check` runs.
fn final_scope(plan: &discovery::Plan) -> Option<Vec<String>> {
    if plan.need_ir {
        return None;
    }
    Some(
        plan.fail_cases
            .iter()
            .map(|case| {
                // A case that was added is named without its extension (the name its
                // `#[test]` is spelled from); `check` takes a file.
                let file = if case.ends_with(".aipl") {
                    case.clone()
                } else {
                    format!("{case}.aipl")
                };
                match file.strip_prefix("cases/") {
                    Some(rest) => format!("tests/cases/{rest}"),
                    None => file,
                }
            })
            .collect(),
    )
}

/// `aipl check` over `paths`: one process, a thread for each core drawing files from a queue,
/// every file held to its sections and its row in the baseline table. Its stderr is folded into
/// the output the gate reads, as the diagnostics it prints there are part of what it says.
fn check_corpus(paths: &[String]) -> Cmd {
    let aipl = format!(
        "{}/debug/aipl",
        std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".to_string())
    );
    Cmd::new("sh")
        .args([
            "-c",
            r#"aipl=$1; shift
exec "$aipl" check --batch --baseline tests/performance_baseline.md "$@" 2>&1"#,
            "sh",
            &aipl,
        ])
        .args(paths)
        .data_stdout()
}

/// One run of the corpus and of every other test, returning whether both were clean and what
/// they said as one [`discovery::Run`].
///
/// The non-case tests are one nextest run; the corpus is one `aipl check`, which
/// validates every section and the baseline row of every file with the one implementation users
/// have. `exclude` is a nextest filterset for the first (the staged-IR run skips two tests) and
/// `dogfood_ir` points both at a candidate artifact. With no `paths` only the first half runs.
fn corpus_run(
    r: &mut Runner,
    label: &str,
    paths: &[String],
    exclude: Option<&str>,
    dogfood_ir: Option<&str>,
) -> (bool, discovery::Run) {
    let mut tests = nextest_non_case(exclude);
    if let Some(ir) = dogfood_ir {
        tests = tests.env("AIPL_DOGFOOD_IR", ir);
    }
    let tests_ok = r.step(&format!("nextest ({label} — non-case tests)"), tests);
    let tests_out = std::mem::take(&mut r.out);
    let mut run = discovery::Run::parse(&tests_out);
    let mut log = tests_out.merged;
    if !paths.is_empty() {
        let mut check = check_corpus(paths);
        if let Some(ir) = dogfood_ir {
            check = check.env("AIPL_DOGFOOD_IR", ir);
        }
        r.step(
            &format!("aipl check ({label} — {} path(s))", paths.len()),
            check,
        );
        run = run.with_check(&r.out.stdout);
        log.push_str(&r.out.merged);
    }
    r.out.merged = log;
    let ok = tests_ok && run.failures().is_empty();
    (ok, run)
}

/// Build every test target without running anything.
///
/// The only nextest step that is *not* [`Cmd::json`]: nothing runs, so there are
/// no test events, and what this step reports on — cargo's compile errors — is
/// build output rather than test results.
fn nextest_build() -> Cmd {
    Cmd::new("cargo")
        .args(["nextest", "run", "--no-run", "--color", "never"])
        .args(ALL_TESTS)
}

/// Whether any dogfooded `.aipl` is newer than the artifact compiled from it.
///
/// The sources are every `.aipl` under `crates/aipl-codegen/src/` and `crates/aipl-mono/src/`, in
/// their subdirectories too (the lints are in `lint/`). The second directory holds the builtin
/// sources, which `builtin_table.aipl` embeds into the artifact, so an edit there is an edit to
/// what the artifact was compiled from. Both are a superset of `DOGFOOD_SOURCE_FILES` and of the
/// embedded files, deliberately, so that adding a file to either cannot leave this check silently
/// blind to it. A file there that the artifact does not hold costs at most one needless
/// regeneration, on the run that edits it and not after: generation is deterministic, so an
/// artifact rebuilt from sources that did not really change comes out byte-identical and the
/// promote leaves nothing in the diff — it costs the seconds, not the churn.
///
/// Unreadable metadata answers "not behind": a missing artifact is a different
/// problem, reported by the run itself, and a missing source is the loud panic
/// `read_dogfood_sources` already raises.
fn ir_is_behind_sources(repo: &Path) -> bool {
    let codegen = repo.join("crates/aipl-codegen/src");
    // The checked-in artifact is the compiled object; the `.clif` it was
    // generated from is a working-tree intermediate that need not exist.
    let Some(artifact) = std::fs::metadata(codegen.join("dogfood.o"))
        .and_then(|m| m.modified())
        .ok()
    else {
        return false;
    };
    any_aipl_newer_than(&codegen, artifact)
        || any_aipl_newer_than(&repo.join("crates/aipl-mono/src"), artifact)
}

/// Whether a `.aipl` file under `dir`, at any depth, was modified after `time`.
fn any_aipl_newer_than(dir: &Path, time: std::time::SystemTime) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|e| {
        let path = e.path();
        if path.is_dir() {
            return any_aipl_newer_than(&path, time);
        }
        path.extension().is_some_and(|x| x == "aipl")
            && e.metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t > time)
    })
}

/// One `#[ignore]`d author helper, by exact name. nextest selects ignored tests
/// with `--run-ignored only` rather than libtest's `-- --ignored <name>`.
///
/// Passes [`ALL_TESTS`] even though the filter names one test in one binary:
/// the package set decides *feature unification*, so without `--workspace`
/// cargo resolves the root crate's dependencies with a different feature set,
/// keeps a second, parallel set of artifacts for it, and recompiles and relinks
/// its five test binaries on every switch between the two shapes. On macOS each
/// freshly linked binary then waits on Gatekeeper's first-exec scan (~100s
/// apiece, serialized), so a 1s refill cost the gate seven minutes — measured
/// at 7m38s against 1.4s with the flags.
fn helper(name: &str) -> Cmd {
    Cmd::new("cargo")
        .args([
            "nextest",
            "run",
            "--color",
            "never",
            "--run-ignored",
            "only",
            "-E",
            &format!("test(={name})"),
        ])
        .args(ALL_TESTS)
        .json()
}

/// A helper step's summary, or a stop explaining why there wasn't one.
///
/// Every author helper diverges on purpose, so its message is in a failed test's
/// record — see [`discovery`].
fn helper_output(r: &mut Runner, label: &str) -> String {
    match discovery::Run::parse(&r.out).helper_output() {
        Ok(out) => out,
        Err(why) => {
            r.save_out();
            r.fail(label, &why);
        }
    }
}

/// First `limit` lines of `out` matching `pred`, prefixed with their line
/// numbers — the `grep -n .. | head -N` the failure messages quote.
fn excerpt(out: &str, limit: usize, pred: impl Fn(&str) -> bool) -> String {
    out.lines()
        .enumerate()
        .filter(|(_, l)| pred(l))
        .take(limit)
        .map(|(i, l)| format!("{}:{l}", i + 1))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Last `n` lines of `out` — the fallback excerpt when there's no better signal
/// than "here is how it ended".
fn tail(out: &str, n: usize) -> String {
    let lines: Vec<&str> = out.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Remove the staged IR file and every sibling built from it (`<staged>.*`: the
/// compiled library and its lock). Returns how many files went.
fn clear_staged(staged: &std::path::Path) -> usize {
    let dir = staged.parent().expect("the staged file has a directory");
    let name = staged
        .file_name()
        .expect("the staged file has a name")
        .to_string_lossy()
        .into_owned();
    let mut removed = 0;
    for entry in std::fs::read_dir(dir)
        .expect("the staged file's directory is readable")
        .flatten()
    {
        let file = entry.file_name().to_string_lossy().into_owned();
        if (file == name || file.starts_with(&format!("{name}.")))
            && std::fs::remove_file(entry.path()).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// Every case links and runs two binaries, and macOS assesses a new binary one at a time unless
/// the chain starts from an application exempted under Developer Tools (the terminal you added).
/// A chain that does not makes the gate several times slower without making it wrong; the gate is
/// the biggest part of a task's time, so it refuses rather than quietly doubling it, and nothing
/// overrides that.
fn refuse_slow_launches(warning: &str) -> ! {
    eprintln!("{BOLD}handoff: refusing to run: slow launches{OFF}\n  {warning}");
    std::process::exit(2);
}

/// `--probe-environment`: the gate's startup check on its own.
fn probe_environment() -> ! {
    match machine::check_launch() {
        machine::Launch::Exempt(chain) => println!("ok: running under {chain}"),
        machine::Launch::Unchecked(why) => println!("ok: launch not checked: {why}"),
        machine::Launch::Slow(warning) => refuse_slow_launches(&warning),
    }
    std::process::exit(0);
}

fn handoff(mode: Mode) -> ! {
    let repo = repo_root();
    std::env::set_current_dir(&repo).expect("repo root is a directory");

    // The dogfood-IR corpus run spawns the compiler as a subprocess whose CWD
    // isn't the repo root, so this path must be absolute. A pending staged
    // artifact means an interrupted workflow.
    let staged = repo.join("crates/aipl-codegen/src/dogfood.clif.staged");

    let mut r = Runner::new();

    // --- 0. Startup sweeps -----------------------------------------------

    let orphans = machine::orphaned_listers();
    if !orphans.is_empty() {
        machine::signal(&orphans, "-KILL");
        eprintln!(
            "{DIM}(cleared {} orphaned nextest listing process(es) from an interrupted run){OFF}",
            orphans.len()
        );
    }

    // The process chain this gate runs under: see `machine::check_launch`.
    match machine::check_launch() {
        machine::Launch::Exempt(chain) => eprintln!("{DIM}(running under {chain}){OFF}"),
        machine::Launch::Unchecked(why) => eprintln!("{DIM}(launch not checked: {why}){OFF}"),
        machine::Launch::Slow(warning) => refuse_slow_launches(&warning),
    }

    // A leftover staged artifact means a previous IR workflow was interrupted, and
    // a plain suite run fails on `no_staged_ir_pending` while it exists. It is a
    // candidate built from sources that may since have changed, and this gate
    // regenerates one from the current sources whenever the IR is stale, so
    // nothing in it is worth keeping: remove it, and the library built from it.
    if staged.exists() {
        let removed = clear_staged(&staged);
        eprintln!(
            "{DIM}(removed a staged IR artifact left by an interrupted workflow: {removed} file(s)){OFF}"
        );
    }

    // Set when step 1b promotes a fresh artifact, so the closing report can say
    // so and step 5 knows there is nothing left to regenerate.
    let mut regenerated_ir = false;

    // --- 1. Format + build (cheap, up front, span-shifting) ---------------

    if !r.step("cargo fmt (Rust)", Cmd::new("cargo").args(["fmt"])) {
        r.save_out();
        let detail = r.out.merged.clone();
        r.fail("cargo fmt", &detail);
    }

    // Build everything up front, as its own step, purely so the timing report
    // attributes the compile to the compile. Every step below is a `cargo`
    // invocation that would otherwise absorb whatever rebuild is pending — and
    // it was always the *first* one that paid, which made the formatting step read as
    // ~850s when the formatting itself is ~38s. Right after `cargo fmt`, so a
    // reformat of a `.rs` file can't invalidate what this just built.
    //
    // A Rust compile error now also surfaces here, first and on its own, instead
    // of inside the formatting step.
    if !r.step("nextest --no-run (build)", nextest_build()) {
        r.save_out();
        let detail = excerpt(&r.out.merged, 30, |l| l.starts_with("error"));
        r.fail("build", &detail);
    }

    // `format_corpus` rewrites any mis-formatted `.aipl` in place, then fails on
    // purpose to show its summary — so its non-zero exit is expected; a genuine
    // formatter error prints "format failed:".
    //
    // Formatting stays ahead of the *test* runs because it is span-shifting:
    // doing it up front means a formatting-only fix never costs a second
    // full-corpus run.
    //
    // It no longer has to run ahead of the build to avoid invalidating it. The
    // `crates/aipl-codegen/src/*.aipl` this reformats used to be `include_str!`d,
    // so rewriting one after a build cost a ~730s rebuild; they are read at run
    // time now. What remains embedded is `crates/aipl-mono/src/*.aipl` (the
    // AIPL-defined builtins), so reformatting one of *those* does still
    // invalidate aipl-mono — which the compile check below absorbs and reports
    // as its own step.
    r.step(
        "format the corpus (format_corpus)",
        helper("fmt::format_corpus"),
    );
    let fmt_out = helper_output(&mut r, "format the corpus");
    if fmt_out.contains("format failed:") {
        r.save_out();
        let detail = excerpt(&fmt_out, usize::MAX, |l| l.contains("format failed:"));
        r.fail("format the corpus", &detail);
    }
    if let Some(n) = reformatted_count(&fmt_out) {
        if n > 0 {
            eprintln!("{DIM}    (reformatted {n} .aipl file(s)){OFF}");
        }
    }

    // Re-compile after the formatters, so the discovery run starts from a fully
    // built tree whatever they just rewrote — a reformatted
    // `crates/aipl-mono/src/*.aipl` (still `include_str!`d) invalidates
    // aipl-mono, and that rebuild belongs to this step rather than to the run
    // below. A no-op second or two when they changed nothing, the common case.
    if !r.step("nextest --no-run (compile check)", nextest_build()) {
        r.save_out();
        let detail = excerpt(&r.out.merged, 30, |l| l.starts_with("error"));
        r.fail("compile", &detail);
    }

    // --- 1b. Bring the dogfood IR up to date, before anything reads it ------

    // Why here and not step 5, where the *reported* IR staleness is remediated:
    // the compiler runs on the checked-in `.clif`, so an edited dogfooded
    // `.aipl` leaves the freshly-built Rust and the artifact it drives out of
    // step with each other. What that produces is not a tidy
    // `checked_in_ir_is_current` failure — it is arbitrary misbehaviour in
    // whatever the desynchronized half touches, which has twice now surfaced as
    // an unrelated case failing its in-language `.test` and stopped the gate
    // before the regeneration that would have fixed it. A failing `.test` is
    // exactly the category a refill cannot fix, so the classifier is right to
    // stop; the answer is not to reclassify it but to make it not happen.
    //
    // Cheap in runs, because it *moves* work rather than adding it: a stale
    // artifact was going to be regenerated at step 5 anyway, and promoting it
    // here means the discovery run below is itself the corpus run that validates
    // the candidate. So this trades step 5's separate staged-corpus run for the
    // discovery run that was happening regardless — three full suite runs become
    // two.
    //
    // The trade is that a *bad* candidate is promoted before it is proven, where
    // step 5 would have proven it first. Discovery still catches one — it is the
    // whole corpus against the new artifact — and the failure names the
    // artifact, since `git checkout` on the two `.clif` files is the undo.
    //
    // mtime, not content: a `git checkout` that rewrites a source without
    // changing it costs one needless regeneration, and the alternative (hashing
    // every dogfooded source on every run) costs something on every run instead.
    if ir_is_behind_sources(&repo) {
        r.step(
            "fill_staged_ir (sources newer than the IR)",
            helper("dogfood_ir::fill_staged_ir"),
        );
        let out = helper_output(&mut r, "fill_staged_ir");
        if !wrote_staged(&out) {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("fill_staged_ir", &detail);
        }
        if !r.step(
            "validate_staged_ir (entry-level pre-check)",
            helper("dogfood_ir::validate_staged_ir"),
        ) {
            r.save_out();
            let detail = tail(&r.out.merged, 40);
            r.fail("validate_staged_ir", &detail);
        }
        r.step("promote_staged_ir", helper("dogfood_ir::promote_staged_ir"));
        let out = helper_output(&mut r, "promote_staged_ir");
        if !out.contains("promoted") {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("promote_staged_ir", &detail);
        }
        // The promoted artifact is what the run below loads, and the tree has to
        // be rebuilt against it before anything reads it — unless the candidate
        // came out identical and promotion left the live file alone (see
        // `promote_staged_ir`): the tree is already built against those bytes,
        // and the rebuild it would trigger is the most expensive step there is.
        if promoted_unchanged(&out) {
            eprintln!(
                "{DIM}(the regenerated IR is identical to the checked-in artifact; nothing to rebuild){OFF}"
            );
        } else {
            regenerated_ir = true;
            if !r.step(
                "nextest --no-run (rebuild after IR promote)",
                nextest_build(),
            ) {
                r.save_out();
                let detail = excerpt(&r.out.merged, 30, |l| l.starts_with("error"));
                r.fail("compile", &detail);
            }
        }
    }

    if mode == Mode::RegenerateIr {
        let note = if regenerated_ir {
            "the live dogfood artifact is regenerated and promoted, and the tree rebuilt against it"
        } else {
            "the live dogfood artifact is already current; nothing was regenerated"
        };
        eprintln!(
            "\n{GREEN}{BOLD}IR READY{OFF} {note}\n{DIM}(not a handoff: nothing ran against it; \
             `cargo handoff` validates it){OFF}"
        );
        r.timing_report();
        std::process::exit(0);
    }

    // --- 2. Discovery run --------------------------------------------------

    // `--no-fail-fast` so this executes *every* test and reports all remediable
    // staleness in one pass. Stopping at the first failure would be actively
    // wrong here: a change that makes both the per-case `--- report ---`
    // sections and the dogfood artifact stale would cancel inside `cases`, `need_ir`
    // would stay false, the staged-IR regen (step 5) would be skipped, and the
    // final run would then fail on `checked_in_ir_is_current` with the IR never
    // regenerated. Running everything surfaces both together.
    //
    // Seeing everything is necessary but not sufficient: each failure has to be
    // *classified* right too. Two tests catch a stale artifact —
    // `checked_in_ir_is_current` and, from the other end,
    // `dogfood_lex_hook_matches_fresh_compile_on_corpus` — and a lexer change
    // fails both. While only the first was known to `discovery`, the second
    // counted as a hard failure and stopped a run that had already set
    // `need_ir`, one step short of the regeneration that would have fixed it.
    let (discovery_ok, run) = corpus_run(&mut r, "discovery", &corpus_paths(), None, None);
    if discovery_ok {
        // Step 1b may already have regenerated; saying "no regeneration needed"
        // then would contradict a step the reader just watched run.
        let note = if regenerated_ir {
            "(green; the IR was regenerated first)"
        } else {
            "(green with no regeneration needed)"
        };
        eprintln!("\n{GREEN}{BOLD}HANDOFF OK{OFF} {note}");
        r.timing_report();
        std::process::exit(0);
    }
    r.save_out(); // keep the discovery output for any failure message below

    // The run failed, so it ran tests, so the JSON stream must have carried
    // events. None means the machine-readable interface moved — which would
    // otherwise read as "nothing failed" and send the gate on to remediate
    // staleness it never saw.
    if !run.saw_events() {
        r.fail(
            "nextest (no JSON events)",
            "The run failed but emitted no parseable events on stdout. nextest's libtest-json
output is still experimental, so this most likely means the interface changed:
check `cargo nextest run --help` for --message-format / --message-format-version
and update MESSAGE_FORMAT_VERSION in handoff/src/runner.rs.",
        );
    }

    // Nothing is fillable unless the failing test said so (see `discovery`): a
    // failure that asked for no regeneration stops the gate here, before any
    // regeneration it could not have helped.
    let stuck = run.fillable().stuck;
    if !stuck.is_empty() {
        r.fail("nextest (failure no refill can fix)", &stuck.join("\n"));
    }

    let plan = run.plan();
    // Baseline moves are neither fillable nor a reason to stop: they are
    // collected here and reported at the end, so the rest of the run still
    // happens and a second problem is not hidden behind the first.
    let mut baseline = run.baseline();
    if plan.is_empty() {
        // Nothing but baseline moves failed: there is nothing to remediate and
        // nothing a final run would find out, so this is the end of the road.
        if !run.only_baseline() {
            let detail = tail(&run.failure_output(), 40);
            r.fail("nextest (unrecognized failure)", &detail);
        }
        settle_baseline(&mut r, &baseline);
        conclude(&mut r, &baseline, &plan, regenerated_ir, None);
    }

    // --- 3. Regenerate the per-case `#[test]` list -------------------------

    // Before the refills: a case added without its `#[test]` never ran in
    // discovery, so regenerating first gives the fill step (and the final run) a
    // chance to see it.
    if plan.need_case_tests {
        r.step(
            "fill_case_tests (per-case #[test] list)",
            helper("fill_case_tests"),
        );
        let out = helper_output(&mut r, "fill_case_tests");
        if !wrote_case_tests(&out) {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("fill_case_tests", &detail);
        }
    }

    // --- 4. Refill changed sections ----------------------------------------

    if plan.need_fill {
        // A scoped `AIPL_CASE` fill runs (and refreshes) only the matched case,
        // so we refill exactly the cases that mismatched instead of the whole
        // corpus. If we somehow couldn't pin down any case path (unexpected
        // message format), fall back to a whole-corpus fill so a mismatch is
        // never left unrefreshed.
        if plan.fail_cases.is_empty() {
            r.step(
                "fill_expected (section refill — full corpus, no case path found)",
                helper("fill_expected"),
            );
            let out = helper_output(&mut r, "fill_expected");
            if !out.contains("refresh complete") {
                r.save_out();
                let detail = tail(&out, 40);
                r.fail("fill_expected", &detail);
            }
        } else {
            // Every stale case in *one* invocation. `AIPL_CASE` takes a
            // comma-separated list (a case path never contains a comma), and
            // the harness asserts that each entry matched something, so a
            // batch cannot quietly skip one.
            //
            // One run rather than one per case because the cost here is not the
            // refill — that is a second or two once warm — but `nextest`
            // starting up against a freshly linked test binary, measured at
            // ~40s. Paying that per case is what made a handful of stale
            // sections cost minutes, and what the "one sanctioned deviation" in
            // CLAUDE.md existed to route around.
            //
            // A scoped run diverges with the "filter active" panic, not the
            // whole-corpus "section refresh complete" message — but the refill
            // still happens during the run. Success is that scoped summary line
            // reporting cases were seen (`matched > 0`, else the harness
            // asserts before printing) with `0 failed` (no unfillable failure
            // slipped in).
            // Built from `helper` rather than spelled out, so it cannot drift
            // from the other helper steps — writing the arguments longhand here
            // is exactly how this one ended up without `Cmd::json` and with
            // nothing to read.
            let joined = plan.fail_cases.join(",");
            let label = match plan.fail_cases.as_slice() {
                [one] => format!("fill_expected (section refill — {one})"),
                many => format!("fill_expected (section refill — {} cases)", many.len()),
            };
            r.step(&label, helper("fill_expected").env("AIPL_CASE", &joined));
            let out = helper_output(&mut r, &label);
            if !scoped_fill_succeeded(&out) {
                r.save_out();
                let detail = tail(&out, 40);
                r.fail(&label, &detail);
            }
        }
    }

    // --- 4b. Regenerate the checked-in documentation site ------------------

    // Before the IR steps, not after: the staged-IR corpus run below executes
    // the *whole* suite, so a docs site still stale at that point fails it —
    // and handoff reads a failure there as "the candidate IR is wrong", which
    // sends you diffing `.staged` against live for something that has nothing
    // to do with the IR. The site is a function of the source, which formatting
    // and the refills have already settled by here.
    //
    // It is a plain regeneration with nothing to validate: a wrong site means
    // the generator is wrong, and the final run's `checked_in_docs_are_current`
    // is what says so.
    if plan.need_docs {
        r.step(
            "fill_docs (checked-in docs site)",
            helper("docs_site::fill_docs"),
        );
        let out = helper_output(&mut r, "fill_docs");
        if !out.contains("review the diff") {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("fill_docs", &detail);
        }
    }

    // --- 4c. Regenerate the checked-in TextMate grammar --------------------

    // Beside the docs site, and before the IR steps, for the same reason: the
    // staged-IR corpus run executes the whole suite, so a grammar still stale
    // there would be reported as a bad candidate artifact. It is generated from
    // the lexer rules by running their source, so it does not depend on the
    // artifact.
    if plan.need_tmlanguage {
        r.step(
            "fill_tmlanguage (checked-in TextMate grammar)",
            helper("highlighting::fill_tmlanguage"),
        );
        let out = helper_output(&mut r, "fill_tmlanguage");
        if !out.contains("review the diff") {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("fill_tmlanguage", &detail);
        }
    }

    // --- 5. Regenerate + validate + promote dogfood IR ---------------------

    // Skipped when step 1b already promoted: the artifact is current, and the
    // discovery run that just passed over it was the corpus validation.
    if plan.need_ir && !regenerated_ir {
        r.step("fill_staged_ir", helper("dogfood_ir::fill_staged_ir"));
        let out = helper_output(&mut r, "fill_staged_ir");
        if !wrote_staged(&out) {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("fill_staged_ir", &detail);
        }

        if !r.step(
            "validate_staged_ir (entry-level pre-check)",
            helper("dogfood_ir::validate_staged_ir"),
        ) {
            r.save_out();
            let detail = tail(&r.out.merged, 40);
            r.fail("validate_staged_ir", &detail);
        }

        let (ok, staged_run) = corpus_run(
            &mut r,
            "staged-IR corpus run (AIPL_DOGFOOD_IR)",
            &corpus_paths(),
            Some(STAGED_IR_SKIP),
            Some(&staged.to_string_lossy()),
        );
        // A baseline that moved is not evidence against the candidate: moving
        // is what a codegen change *does*, and the table is judged by the final
        // run, against the IR that was actually promoted.
        if !ok && !staged_run.only_baseline() {
            r.save_out();
            let detail = run_excerpt(&staged_run);
            r.fail(
                "staged-IR corpus run (candidate IR is wrong — diff .staged vs live)",
                &detail,
            );
        }

        r.step("promote_staged_ir", helper("dogfood_ir::promote_staged_ir"));
        let out = helper_output(&mut r, "promote_staged_ir");
        if !out.contains("promoted") {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("promote_staged_ir", &detail);
        }
    }

    // --- 5b. Rebuild what the regeneration invalidated ---------------------

    // `fill_case_tests` regenerates tests/support/case_tests.rs, which
    // tests/cases.rs pulls in with `include!` — so it's a source change, and the
    // final run below can't start until the `cases` binary is rebuilt. Its own
    // labelled step so the timing report attributes that compile to the
    // regeneration that caused it instead of making the final run look
    // mysteriously slow.
    //
    // Nothing else in steps 3-5 invalidates the build. `fill_expected` rewrites
    // case `.aipl` files, read at run time. `promote_staged_ir` rewrites
    // dogfood.o, which `build.rs` archives and links — so promoting *does*
    // invalidate the link, and step 1b rebuilds when it wrote a changed object.
    // (The artifact used to be `include_str!`d IR, which cost ~730s here.) Nor does
    // the staged-IR corpus run above: the `.staged` file is read through
    // AIPL_DOGFOOD_IR.
    if plan.need_case_tests
        && !r.step(
            "nextest --no-run (rebuild after regeneration)",
            nextest_build(),
        )
    {
        r.save_out();
        let detail = excerpt(&r.out.merged, 30, |l| l.starts_with("error"));
        r.fail("rebuild after regeneration", &detail);
    }

    // --- 5c. Re-copy each project's checked-in compiler --------------------

    // Every project under `projects/` carries the compiler that builds it
    // (DESIGN_PRINCIPLES.md §7), checked against a fingerprint of the compiler's
    // source tree — so any change to the compiler, Rust half or dogfooded AIPL,
    // makes every project stale at once. That makes it the most routinely-stale
    // checked-in artifact here, and re-copying is unconditionally safe: nothing
    // in the build or the suite reads a project's `aipl` except the two tests
    // that own it.
    //
    // *Last* of the remediation steps, because the copy has to be of the final
    // compiler and step 5 can rewrite `dogfood.o`, which is linked into it — a
    // copy taken before the promote would be stale again immediately after. Going
    // through the cargo helper rather than copying the file directly is what makes
    // that safe without a rebuild step of its own: the helper's target depends on
    // the `aipl` bin, so cargo rebuilds it against the promoted artifact before
    // the copy happens.
    //
    // Also runs when step 1b or step 5 promoted IR without this gate having
    // tripped: the discovery run then passed against an artifact that the promote
    // has since replaced, so the projects are stale even though no test said so.
    if plan.need_compilers || regenerated_ir || plan.need_ir {
        r.step(
            "fill_project_compilers (per-project compiler)",
            helper("projects::fill_project_compilers"),
        );
        let out = helper_output(&mut r, "fill_project_compilers");
        if !out.contains("review the diff") {
            r.save_out();
            let detail = tail(&out, 40);
            r.fail("fill_project_compilers", &detail);
        }
    }

    // --- 6. Final confirmation against the live artifacts ------------------

    // Scoped to what the remediation above could possibly have changed, when it
    // can be (see `final_scope`): the non-case tests all run, and `aipl check` only
    // on the files that were refilled, since every other file passed in the
    // discovery run and has read-for-read identical inputs since.
    let scope = final_scope(&plan);
    let (label, paths) = match &scope {
        Some(paths) => (
            format!("final — scoped to {} refilled case(s)", paths.len()),
            paths.clone(),
        ),
        None => ("final".to_string(), corpus_paths()),
    };
    let (final_ok, last) = corpus_run(&mut r, &label, &paths, None, None);
    if !final_ok {
        r.save_out();
        if !last.only_baseline() {
            let detail = run_excerpt(&last);
            r.fail("final run (regeneration didn't settle)", &detail);
        }
        // A full run is authoritative: the artifact changed under the
        // discovery run's numbers. A scoped one only re-ran some cases, so the
        // others stand as discovery reported them.
        if scope.is_none() {
            baseline = last.baseline();
        } else {
            baseline.merge(last.baseline());
        }
    } else if scope.is_none() {
        baseline = discovery::Baseline::default();
    }
    settle_baseline(&mut r, &baseline);

    // --- Report ------------------------------------------------------------

    conclude(&mut r, &baseline, &plan, regenerated_ir, scope.as_deref());
}

/// Bring `tests/performance_baseline.md` in line with the run: a row for every
/// case that monitors cost and has none, and a fresh one for every case whose numbers moved.
///
/// One `refresh_baseline` for both, scoped to exactly those cases. A moved row is
/// not stale *text* but a number — the change may be the regression the table
/// exists to catch — so this does not make it unremarkable: [`conclude`] still
/// lists every move, and the rewritten rows are in the git diff for review, the
/// same surface a refilled behavioral section is reviewed on. What it removes is
/// the manual step between "handoff found the numbers moved" and "handoff is
/// done", which was always the same command with the same arguments.
///
/// The run that measured the case is not repeated, so this trusts the refresh to
/// measure what the harness will — which is what it is for.
fn settle_baseline(r: &mut Runner, baseline: &discovery::Baseline) {
    let cases: std::collections::BTreeSet<&String> = baseline
        .missing
        .iter()
        .chain(baseline.moved.keys())
        .collect();
    if cases.is_empty() {
        return;
    }
    let joined = cases.into_iter().cloned().collect::<Vec<_>>().join(",");
    let label = format!(
        "refresh_baseline ({} moved, {} new baseline row(s))",
        baseline.moved.len(),
        baseline.missing.len()
    );
    r.step(&label, helper("refresh_baseline").env("AIPL_CASE", &joined));
    let out = helper_output(r, &label);
    if !out.contains("baseline refresh complete") {
        r.save_out();
        let detail = tail(&out, 40);
        r.fail(&label, &detail);
    }
}

/// The closing report, and the exit. Green once the run is: a moved baseline row
/// has already been refreshed by [`settle_baseline`], and is listed here as
/// something to review in the diff, like a refilled behavioral section.
fn conclude(
    r: &mut Runner,
    baseline: &discovery::Baseline,
    plan: &discovery::Plan,
    regenerated_ir: bool,
    scope: Option<&[String]>,
) -> ! {
    let moved = &baseline.moved;
    eprintln!("\n{GREEN}{BOLD}HANDOFF OK{OFF}");
    if plan.need_fill {
        if plan.changed_sections.is_empty() {
            // Only *missing* sections (a brand-new case) — nothing mismatched.
            eprintln!("  filled in missing section(s) for a new case");
        } else {
            eprintln!("  refilled sections: {}", plan.changed_sections.join(", "));
        }
    }
    if plan.need_ir || regenerated_ir {
        eprintln!("  regenerated + promoted dogfood IR");
    }
    if plan.need_case_tests {
        eprintln!("  regenerated the per-case #[test] list");
    }
    if plan.need_docs {
        eprintln!("  regenerated the checked-in docs site");
    }
    if plan.need_tmlanguage {
        eprintln!("  regenerated the checked-in TextMate grammar");
    }
    if plan.need_compilers || regenerated_ir || plan.need_ir {
        eprintln!("  re-copied each project's checked-in compiler");
    }
    if !baseline.missing.is_empty() {
        eprintln!(
            "  added baseline row(s) for {} new case(s)",
            baseline.missing.len()
        );
    }
    if !moved.is_empty() {
        eprintln!(
            "  refreshed {} moved baseline row(s) in tests/performance_baseline.md",
            moved.len()
        );
    }
    if let Some(keep) = scope {
        eprintln!(
            "{DIM}  (final run scoped to {} refilled case(s) + every non-case test){OFF}",
            keep.len()
        );
    }
    if plan.behavioral_changed {
        eprintln!(
            "{BOLD}  ! behavioral output changed — review the git diff before committing{OFF}"
        );
        eprintln!(
            "{DIM}    (git reset --hard HEAD undoes the refill if it recorded a regression){OFF}"
        );
    }
    if !moved.is_empty() {
        print_moved(moved);
    }
    r.timing_report();
    std::process::exit(0);
}

/// The most cases whose moves are spelled out; the rest are counted.
const MOVED_SHOWN: usize = 40;

/// List the cases whose baseline moved and what moved in each — the review
/// surface for rows [`settle_baseline`] has already rewritten. Past
/// [`MOVED_SHOWN`] the rest are counted: a change that moves that many is a
/// whole-codegen change, and the diff is the place to read it.
fn print_moved(moved: &std::collections::BTreeMap<String, Vec<String>>) {
    eprintln!(
        "{BOLD}  ! performance baseline moved — review tests/performance_baseline.md in the git diff{OFF}"
    );
    eprintln!(
        "{DIM}    (a change that was meant to be free is the regression this table exists to catch){OFF}"
    );
    for (case, detail) in moved.iter().take(MOVED_SHOWN) {
        eprintln!("  {case}");
        for line in detail {
            eprintln!("    {line}");
        }
    }
    if moved.len() > MOVED_SHOWN {
        eprintln!("  … and {} more", moved.len() - MOVED_SHOWN);
    }
}

/// The failing tests of a corpus run, each with the first line it printed.
fn run_excerpt(run: &discovery::Run) -> String {
    let lines: Vec<String> = run
        .failures()
        .iter()
        .take(20)
        .map(|f| match f.output.lines().find(|l| !l.trim().is_empty()) {
            Some(first) => format!("{}: {}", f.name, first.trim()),
            None => f.name.clone(),
        })
        .collect();
    if lines.is_empty() {
        // A failed run with no failed *test* — a build error, or nextest itself
        // giving up; the saved log has the whole of it.
        return "(no failed test was reported; see the saved log)".to_string();
    }
    lines.join("\n")
}

/// `reformatted <n> file(s)` from the formatter's summary.
fn reformatted_count(out: &str) -> Option<u32> {
    let rest = out.split("reformatted ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// `wrote <n> `#[test]`` — `fill_case_tests` confirming it rewrote the list.
fn wrote_case_tests(out: &str) -> bool {
    out.lines().any(|l| {
        l.split("wrote ").nth(1).is_some_and(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            !digits.is_empty() && rest[digits.len()..].starts_with(" `#[test]`")
        })
    })
}

/// `wrote <path>.staged` — `fill_staged_ir` confirming it produced candidates.
fn wrote_staged(out: &str) -> bool {
    out.lines().any(|l| {
        l.split("wrote ")
            .nth(1)
            .is_some_and(|p| p.contains(".staged"))
    })
}

/// Whether `promote_staged_ir` reported the candidate identical to the live
/// artifact, and so left the file — and its build-input mtime — untouched.
fn promoted_unchanged(out: &str) -> bool {
    out.lines()
        .any(|l| l.starts_with("promoted ") && l.contains("(unchanged"))
}

/// The scoped-fill summary line: `[filter "<case>"]: <n> passed, 0 failed,`.
fn scoped_fill_succeeded(out: &str) -> bool {
    out.lines().any(|l| {
        let Some(rest) = l.split("[filter \"").nth(1) else {
            return false;
        };
        let Some(rest) = rest.split("\"]: ").nth(1) else {
            return false;
        };
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        !digits.is_empty() && rest[digits.len()..].starts_with(" passed, 0 failed,")
    })
}

/// The repo root: the nearest ancestor of the working directory holding a
/// workspace `Cargo.toml`.
///
/// Walked at run time rather than taken from `CARGO_MANIFEST_DIR`, which is
/// baked in at *compile* time — a checkout that moved without invalidating the
/// build would otherwise send the gate at the directory it was built in and
/// reformat someone else's tree. The compile-time path stays as the fallback,
/// for an invocation from outside any workspace.
fn repo_root() -> PathBuf {
    let is_workspace_root = |dir: &Path| {
        std::fs::read_to_string(dir.join("Cargo.toml"))
            .is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with("[workspace]")))
    };
    std::env::current_dir()
        .ok()
        .and_then(|cwd| {
            cwd.ancestors()
                .find(|d| is_workspace_root(d))
                .map(Path::to_path_buf)
        })
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("handoff/ has a parent")
                .to_path_buf()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Plan` with only the fields the scope decision reads set.
    fn plan_with(fail_cases: &[&str]) -> discovery::Plan {
        discovery::Plan {
            need_fill: true,
            fail_cases: fail_cases.iter().map(|c| (*c).to_string()).collect(),
            ..Default::default()
        }
    }

    /// A repo with the compiled artifact (in `crates/aipl-codegen/src/`) and one dogfooded source
    /// at `relative` under `crates/`, the source modified `offset` seconds after the artifact
    /// (before it, when negative).
    fn repo_with_source(name: &str, relative: &str, offset: i64) -> std::path::PathBuf {
        let repo = std::env::temp_dir().join(format!("handoff-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        let src = repo.join("crates/aipl-codegen/src");
        let source = repo.join("crates").join(relative);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("dogfood.o"), b"object").unwrap();
        std::fs::write(&source, b"fn f() {}").unwrap();
        let artifact = std::fs::metadata(src.join("dogfood.o"))
            .unwrap()
            .modified()
            .unwrap();
        let at = if offset >= 0 {
            artifact + std::time::Duration::from_secs(offset as u64)
        } else {
            artifact - std::time::Duration::from_secs(offset.unsigned_abs())
        };
        std::fs::File::options()
            .write(true)
            .open(&source)
            .unwrap()
            .set_modified(at)
            .unwrap();
        repo
    }

    #[test]
    fn a_source_in_a_subdirectory_newer_than_the_artifact_makes_the_ir_stale() {
        // The lints are under `lint/`, and an edit to one is an edit to the compiler.
        let behind = repo_with_source("behind-sub", "aipl-codegen/src/lint/assert.aipl", 10);
        assert!(ir_is_behind_sources(&behind));
        let top = repo_with_source("behind-top", "aipl-codegen/src/walker.aipl", 10);
        assert!(ir_is_behind_sources(&top));
        let _ = std::fs::remove_dir_all(&behind);
        let _ = std::fs::remove_dir_all(&top);
    }

    #[test]
    fn a_builtin_source_newer_than_the_artifact_makes_the_ir_stale() {
        // The builtin sources are embedded in the artifact by `builtin_table.aipl`.
        let repo = repo_with_source("behind-builtin", "aipl-mono/src/builtin_grammar.aipl", 10);
        assert!(ir_is_behind_sources(&repo));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn sources_older_than_the_artifact_leave_it_current() {
        let repo = repo_with_source("current", "aipl-codegen/src/lint/assert.aipl", -10);
        assert!(!ir_is_behind_sources(&repo));
        let builtin = repo_with_source("current-builtin", "aipl-mono/src/builtin_zip.aipl", -10);
        assert!(!ir_is_behind_sources(&builtin));
        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&builtin);
    }

    #[test]
    fn scopes_the_final_check_to_the_refilled_files_by_their_paths() {
        let plan = plan_with(&["cases/arrays/nonempty.aipl", "examples/hello.aipl"]);
        assert_eq!(
            final_scope(&plan),
            Some(vec![
                "tests/cases/arrays/nonempty.aipl".to_string(),
                "examples/hello.aipl".to_string()
            ])
        );
    }

    #[test]
    fn a_case_added_in_this_run_is_scoped_by_its_file_though_it_is_named_without_one() {
        let plan = plan_with(&["cases/floats/arithmetic", "crates/aipl-codegen/src/add"]);
        assert_eq!(
            final_scope(&plan),
            Some(vec![
                "tests/cases/floats/arithmetic.aipl".to_string(),
                "crates/aipl-codegen/src/add.aipl".to_string()
            ])
        );
    }

    #[test]
    fn a_regenerated_artifact_is_an_input_to_every_file_so_nothing_is_skipped() {
        let mut ir = plan_with(&["cases/arrays/nonempty.aipl"]);
        ir.need_ir = true;
        assert_eq!(final_scope(&ir), None);
    }

    #[test]
    fn the_non_case_filter_runs_every_test_outside_the_cases_binary() {
        // The leading arm is what makes an unrecognized test run rather than be
        // skipped; what it leaves out of the `cases` binary is exactly the tests
        // named for a case's display path.
        assert_eq!(
            NON_CASE_TESTS,
            "not binary(=cases) or not test(/^(cases|examples|crates)_/)"
        );
    }

    /// The staged-IR run skips exactly the two project-compiler tests, and
    /// skips them by the names the suite actually uses. A typo here would be
    /// invisible: the run would pass the filter to nextest, match nothing, and
    /// go back to failing on the stale project compiler — the bug this constant
    /// exists to fix.
    #[test]
    fn the_staged_ir_filter_skips_only_the_project_compiler_checks() {
        assert_eq!(
            STAGED_IR_SKIP,
            "not test(checked_in_compilers_are_current) \
             and not test(projects_pass_their_own_check)"
        );
        // The names it has to match, spelled out so a rename of a test breaks
        // this rather than the gate.
        for skipped in [
            "projects::checked_in_compilers_are_current",
            "projects::projects_pass_their_own_check",
        ] {
            assert!(
                skipped.contains("checked_in_compilers_are_current")
                    || skipped.contains("projects_pass_their_own_check")
            );
        }
        // The near neighbours it must *not* match: `checked_in_ir_is_current` is
        // about the artifact, and the staged run is exactly where it matters.
        for kept in [
            "dogfood_ir::checked_in_ir_is_current",
            "dogfood_ir::no_staged_ir_pending",
        ] {
            assert!(
                !kept.contains("checked_in_compilers_are_current")
                    && !kept.contains("projects_pass_their_own_check")
            );
        }
    }

    #[test]
    fn reads_the_formatter_summary() {
        assert_eq!(reformatted_count("reformatted 3 files"), Some(3));
        assert_eq!(reformatted_count("reformatted 0 files"), Some(0));
        assert_eq!(reformatted_count("nothing to do"), None);
    }

    #[test]
    fn recognizes_the_helper_confirmations() {
        assert!(wrote_case_tests("wrote 597 `#[test]` entries"));
        assert!(!wrote_case_tests("wrote 597 lines"));
        assert!(wrote_staged(
            "wrote crates/aipl-codegen/src/dogfood.clif.staged"
        ));
        assert!(!wrote_staged("wrote crates/aipl-codegen/src/dogfood.clif"));
        // The path has to follow "wrote " — a line merely mentioning a staged
        // artifact is not `fill_staged_ir` reporting it produced one.
        assert!(!wrote_staged("removed dogfood.clif.staged, wrote nothing"));
        assert!(promoted_unchanged(
            "promoted a/dogfood.clif.staged → a/dogfood.clif (unchanged: identical to the live artifact)"
        ));
        assert!(!promoted_unchanged(
            "promoted a/dogfood.clif.staged → a/dogfood.clif"
        ));
    }

    #[test]
    fn scoped_fill_needs_zero_failures() {
        assert!(scoped_fill_succeeded(
            r#"=== test cases [filter "cases/x/y"]: 1 passed, 0 failed, 1 refreshed ==="#
        ));
        assert!(!scoped_fill_succeeded(
            r#"=== test cases [filter "cases/x/y"]: 0 passed, 1 failed, 0 refreshed ==="#
        ));
        assert!(!scoped_fill_succeeded("1 passed, 0 failed,"));
    }

    #[test]
    fn excerpts_carry_line_numbers() {
        let out = "fine\nerror: boom\nfine\nerror: again";
        assert_eq!(
            excerpt(out, 30, |l| l.starts_with("error")),
            "2:error: boom\n4:error: again"
        );
        assert_eq!(excerpt(out, 1, |l| l.starts_with("error")), "2:error: boom");
    }

    #[test]
    fn tail_is_bounded_by_the_input() {
        assert_eq!(tail("a\nb\nc", 2), "b\nc");
        assert_eq!(tail("a", 40), "a");
    }

    #[test]
    fn clearing_the_staged_ir_takes_its_library_and_lock_and_nothing_else() {
        let dir = std::env::temp_dir().join(format!("handoff-staged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "dogfood.clif.staged",
            "dogfood.clif.staged.3-100.dylib",
            "dogfood.clif.staged.lock",
            "dogfood.manifest",
            "dogfood.o",
        ] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        assert_eq!(super::clear_staged(&dir.join("dogfood.clif.staged")), 3);
        let mut left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, ["dogfood.manifest", "dogfood.o"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
