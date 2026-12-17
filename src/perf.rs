//! Measuring a program: the deterministic counts behind `aipl report` and the
//! cases harness's baseline table.
//!
//! One implementation serves both, so what the command prints and what the
//! corpus records cannot drift apart. A measurement is two builds of the same
//! program: the production object, whose *size* is reported (the code the
//! program actually ships), and an instrumented one, linked against the
//! instrumented runtime and run once, whose executed-instruction and
//! allocation tallies are reported. The production object is the caller's to
//! build, because the caller usually has a use for it too (the harness runs
//! it to check behavior).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::ast::{Item, Program};
use crate::binary;
use crate::codegen::ObjectCompilation;
use crate::{DebugOptions, Diagnostics, Error};

/// What a `functions:` entry's `bytes:` line reads when the function has no code
/// in the measured object — see [`FnStat::bytes`]. Not a number, so it can never
/// be mistaken for a measured zero.
pub const EXTERNAL_BYTES: &str = "(external)";

/// The program whose binary is built and measured: the program's own when it has
/// a `main`; otherwise the synthesized `.test` driver, with its `__test_main`
/// renamed to `main` so it is the AOT entry. So a library (no `main`, only
/// `.test` blocks) is measured as the same test run `aipl check` verifies, not as
/// an absent `main`.
pub fn measured_program(program: &Program) -> Program {
    let has_main = program
        .items
        .iter()
        .any(|it| matches!(it, Item::Fn(f) if f.name == "main"));
    if has_main {
        program.clone()
    } else {
        test_driver_as_main(program)
    }
}

/// `program`'s synthesized `.test` driver as a program that can be built and run: its
/// `__test_main` becomes the entry, and a `main` of the user's own steps aside for it.
/// It is the run `aipl check` makes of the tests, in an instrumented build.
pub fn test_driver_as_main(program: &Program) -> Program {
    let mut tp = crate::codegen::build_test_program(program);
    tp.items
        .retain(|it| !matches!(it, Item::Fn(f) if f.name == "main"));
    for it in &mut tp.items {
        if let Item::Fn(f) = it {
            if f.name == "__test_main" {
                f.name.text = "main".to_string();
            }
        }
    }
    tp
}

/// A program's `.benchmark` driver (see
/// [`crate::codegen::build_benchmark_program`]) as a program that can be built
/// and run: its `__test_main` becomes the entry, and any `main` of the user's own
/// steps aside for it.
pub fn driver_as_main(driver: &Program) -> Program {
    let mut program = driver.clone();
    program
        .items
        .retain(|it| !matches!(it, Item::Fn(f) if f.name == "main"));
    for it in &mut program.items {
        if let Item::Fn(f) = it {
            if f.name == "__test_main" {
                f.name.text = "main".to_string();
            }
        }
    }
    program
}

/// What running a file's `.benchmark` blocks produced.
pub struct TestRun {
    /// Blocks run, and how many of them failed.
    pub total: i64,
    pub failed: i64,
    /// `(allocations, deallocations)` when the run freed fewer blocks than it
    /// allocated — a leak — and `None` when every allocation was paired with a free.
    /// The same gate every other instrumented run has: a block that leaks has
    /// nothing to say that is true.
    pub leaked: Option<(u64, u64)>,
    /// The failure report, exactly as the in-process runner prints one (`test
    /// <name> ... FAIL`, then a line per failed assertion). Empty when all passed.
    pub report: String,
}

/// Run a `.benchmark` driver: build it instrumented, link it against the
/// instrumented runtime, and run it once in `run_dir` (the caller has staged the file's companions
/// there).
///
/// The blocks run apart from the file's `.test` blocks because their counts exist
/// only in the instrumented build, which the in-process JIT is not. The program
/// reports its own failures — `file_label` is the batch label it qualifies each
/// header with, empty for a single file — and its tallies come back through a file
/// it is told to write, so the caller can fold them into its aggregate.
pub fn run_benchmark_tests(
    driver: &Program,
    stem: &str,
    file_label: &str,
    run_dir: &Path,
    dbg: DebugOptions,
) -> Result<TestRun, MeasureError> {
    let main = driver_as_main(driver);
    let object = ObjectCompilation::new(&main, stem, dbg, true)
        .and_then(|c| c.emit().map_err(Vec::from))
        .map_err(|errors| MeasureError::Compile(main.diagnose(errors)))?;
    let dir = binary::scratch_dir("check-perf").map_err(MeasureError::Link)?;
    let result = (|| {
        let exe = dir.join(binary::default_exe_name(&format!("{stem}_benchmark")));
        binary::link_instrumented(&object, &exe).map_err(MeasureError::Link)?;
        let tally_path = dir.join("tally.txt");
        let stats_path = dir.join("alloc_stats.txt");
        let output = Command::new(&exe)
            .current_dir(run_dir)
            .env("AIPL_TEST_REPORT", file_label)
            .env("AIPL_TEST_TALLY", &tally_path)
            .env("AIPL_ALLOC_STATS", &stats_path)
            .output()
            .map_err(|e| MeasureError::Run(format!("`.benchmark` run failed to start: {e}")))?;
        let tally = fs::read_to_string(&tally_path).map_err(|e| {
            MeasureError::Run(format!(
                "`.benchmark` run exited with {:?} before reporting its results: {e}",
                output.status.code()
            ))
        })?;
        let mut counts = tally.split_whitespace().map(|n| n.parse::<i64>());
        let (Some(Ok(total)), Some(Ok(failed))) = (counts.next(), counts.next()) else {
            return Err(MeasureError::Run(format!(
                "`.benchmark` run reported an unreadable tally: {tally:?}"
            )));
        };
        // The allocation tallies the runtime writes at exit. A run that reported a
        // tally reached its exit, so they are there; if somehow not, there is no
        // evidence of a leak and none is claimed.
        let leaked = fs::read_to_string(&stats_path).ok().and_then(|stats| {
            let count = |key: &str| {
                stats
                    .lines()
                    .find_map(|l| l.strip_prefix(key))
                    .and_then(|v| v.trim().parse::<u64>().ok())
            };
            let (allocated, freed) = (count("allocations:")?, count("deallocations:")?);
            (allocated != freed).then_some((allocated, freed))
        });
        Ok(TestRun {
            total,
            failed,
            leaked,
            report: String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n"),
        })
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

/// Why a measurement could not be produced. The variants keep a compile or link
/// diagnostic as the diagnostic it is, so the caller renders it against the
/// source it holds; [`MeasureError::render`] does that.
pub enum MeasureError {
    /// The instrumented object failed to compile or emit.
    Compile(Diagnostics),
    /// The instrumented object failed to link.
    Link(Error),
    /// The instrumented program could not be run, or reported something
    /// unusable. Already a complete message.
    Run(String),
}

impl MeasureError {
    /// The failure as text, with diagnostics rendered against `source` and named
    /// `path`.
    pub fn render(&self, source: &str, path: &str) -> String {
        match self {
            MeasureError::Compile(e) => format!(
                "instrumented compile failed:\n{}",
                e.render(Some((path, source)))
            ),
            MeasureError::Link(e) => {
                format!("instrumented link failed:\n{}", e.render(source, path))
            }
            MeasureError::Run(msg) => msg.clone(),
        }
    }
}

/// Measure a loaded `program` from scratch: the run [`measured_program`] picks,
/// built both ways (the production object for its size, the instrumented one for
/// its counts) and run once in `dir` with `cli` as its arguments.
///
/// This is what `aipl report` prints and what a `--- report ---` section pins, so
/// they cannot disagree about what was built. The cases harness builds the
/// production object itself — it runs it for behavior too — and calls [`measure`].
pub fn measure_program(
    program: &Program,
    stem: &str,
    cli: &[String],
    dir: &Path,
    dbg: DebugOptions,
) -> Result<PerfStats, MeasureError> {
    let measured = measured_program(program);
    let object = ObjectCompilation::new(&measured, stem, dbg, false)
        .map_err(|errors| MeasureError::Compile(measured.diagnose(errors)))?;
    // Read before `emit` consumes the compilation: what each symbol is called in
    // AIPL, for the per-function code sizes.
    let symbol_names = object.code_symbol_names();
    let production = object
        .emit()
        .map_err(|e| MeasureError::Compile(measured.diagnose(Vec::from(e))))?;
    measure(&measured, stem, &production, &symbol_names, cli, dir, dbg)
}

/// Measure `program` (already passed through [`measured_program`]).
///
/// `production` is its non-instrumented object and `symbol_names` that object's
/// [`code_symbol_names`](ObjectCompilation::code_symbol_names): together they give
/// the `binary size` split and each function's code size. The instrumented build
/// is staged and run in `dir` with `cli` as its arguments, so a program's
/// relative reads find whatever the caller staged there.
pub fn measure(
    program: &Program,
    stem: &str,
    production: &[u8],
    symbol_names: &HashMap<String, String>,
    cli: &[String],
    dir: &Path,
    dbg: DebugOptions,
) -> Result<PerfStats, MeasureError> {
    let (prod_sizes, fn_sizes) = BinSizes::of(production, symbol_names);
    let contents = run_instrumented(program, stem, cli, dir, dbg)?;
    // The runtime reports the execution counters and per-function call counts;
    // append the (measured here) binary size split so the combined text parses
    // into a full `PerfStats`, then fold the per-function byte sizes into the
    // `functions:` block the counts opened.
    let contents = format!("{contents}\n{}", prod_sizes.render());
    let mut stats = PerfStats::parse(&contents).ok_or_else(|| {
        MeasureError::Run(format!("malformed perf stats from runtime:\n{contents}"))
    })?;
    stats.merge_fn_sizes(symbol_names, fn_sizes);
    Ok(stats)
}

/// Build `program` against the instrumented runtime, link it, run it once in `dir` with `cli`
/// as its arguments, and return the statistics text the runtime wrote at exit.
///
/// A program may exit nonzero by design, so the status alone is not a failure; a run that never
/// reported is, and its status is the best clue why.
fn run_instrumented(
    program: &Program,
    stem: &str,
    cli: &[String],
    dir: &Path,
    dbg: DebugOptions,
) -> Result<String, MeasureError> {
    let exe = build_instrumented(program, stem, dir, dbg)?;
    run_built(&exe, cli, dir)
}

/// Compile `program` against the instrumented runtime and link it into `dir`, returning the
/// executable. [`run_built`] runs it.
pub fn build_instrumented(
    program: &Program,
    stem: &str,
    dir: &Path,
    dbg: DebugOptions,
) -> Result<PathBuf, MeasureError> {
    let instrumented = ObjectCompilation::new(program, stem, dbg, true)
        .and_then(|c| c.emit().map_err(Vec::from))
        .map_err(|errors| MeasureError::Compile(program.diagnose(errors)))?;

    let exe = dir.join(binary::default_exe_name(&format!("{stem}_instr")));
    binary::link_instrumented(&instrumented, &exe).map_err(MeasureError::Link)?;
    Ok(exe)
}

/// Run an executable [`build_instrumented`] made once in `dir` with `cli` as its arguments, and
/// return the statistics text the runtime wrote at exit.
fn run_built(exe: &Path, cli: &[String], dir: &Path) -> Result<String, MeasureError> {
    let stats_path = dir.join("alloc_stats.txt");
    let _ = fs::remove_file(&stats_path);
    let output = Command::new(exe)
        .args(cli)
        .current_dir(dir)
        .env("AIPL_ALLOC_STATS", &stats_path)
        .output()
        .map_err(|e| MeasureError::Run(format!("instrumented spawn failed: {e}")))?;

    let contents = fs::read_to_string(&stats_path).map_err(|e| {
        MeasureError::Run(format!(
            "could not read alloc stats at {} (the program exited with {:?} before \
             reporting): {e}",
            stats_path.display(),
            output.status.code()
        ))
    })?;
    // The runtime's call table is fixed-size; an overflow would quietly under-
    // count, so it says so instead and that is a failure, not a metric.
    if contents.contains("uncounted calls:") {
        return Err(MeasureError::Run(format!(
            "the runtime's per-function call table overflowed, so the counts are\n\
             incomplete. Raise `fn_calls::CAP` in crates/aipl-linker/runtime/aipl_runtime.rs.\n\
             {contents}"
        )));
    }
    Ok(contents)
}

/// What an instrumented run allocated and what it freed, when those differ.
pub struct Leak {
    pub allocations: u64,
    pub deallocations: u64,
}

/// Run `exe`, an instrumented build of a program that has a `main` ([`measured_program`] or
/// [`test_driver_as_main`] makes one; [`build_instrumented`] builds it), once in `dir` with `cli`
/// as its arguments, and report whether it freed every block it allocated.
///
/// This is the leak gate and nothing else: the production object, the binary-size split and the
/// per-function table that [`measure`] also produces are not built.
pub fn leak_check(exe: &Path, cli: &[String], dir: &Path) -> Result<Option<Leak>, MeasureError> {
    let contents = run_built(exe, cli, dir)?;
    let count = |key: &str| {
        contents
            .lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .and_then(|v| v.trim().parse::<u64>().ok())
    };
    let (Some(allocations), Some(deallocations)) = (count("allocations:"), count("deallocations:"))
    else {
        return Err(MeasureError::Run(format!(
            "malformed alloc stats from runtime:\n{contents}"
        )));
    };
    Ok((allocations != deallocations).then_some(Leak {
        allocations,
        deallocations,
    }))
}

/// Measured performance statistics for a case run. All are deterministic for a fixed toolchain
/// (codegen emits from ordered work-lists, not HashMap iteration), though `binary_size` is
/// target-specific (machine code + object format), unlike the others.
#[derive(Clone, PartialEq, Eq)]
pub struct PerfStats {
    pub allocations: u64,
    pub deallocations: u64,
    pub reallocations: u64,
    pub bytes_allocated: u64,
    /// The most heap live at once over the run, in bytes the program asked for.
    ///
    /// `0` when the stats being parsed did not carry it.
    pub peak_live_bytes: u64,
    /// The CLIF instructions executed.
    pub instructions: u64,
    /// The byte length of the compiler-emitted (non-instrumented) object — the machine code
    /// produced for the program, excluding the separately-linked runtime.
    pub binary_size: BinSizes,
    /// Every function the program ran or emitted code for, sorted by name — the
    /// `functions:` block. Compiled AIPL functions and runtime builtins share
    /// one list because the two questions a reader has (how often did this run,
    /// how big is it) are the same questions either way; which side of the
    /// runtime boundary a function sits on shows up as a `bytes: (external)`,
    /// since only this object's code is measured.
    pub functions: Vec<FnStat>,
}

/// One `functions:` entry.
///
/// The two counts are worth reading together, and neither alone tells the story. Call counts are
/// what the `instructions executed` metric cannot see: a call into the runtime is one CLIF
/// instruction however much work it does, so a builtin's count is the only sign of work crossing
/// that boundary. Byte sizes are what monomorphization did: every emitted function appears, so a
/// change in what gets specialized shows up here as an added or removed entry.
#[derive(Clone, PartialEq, Eq)]
pub struct FnStat {
    pub name: String,
    /// Times entered. `0` for a function that was emitted but never ran.
    pub calls: u64,
    /// Bytes of code in the object, or `None` — rendered `(external)` — for a
    /// function with no code *here*: a runtime builtin, resolved at link time
    /// from the separately-compiled runtime staticlib. Distinguished from a
    /// number so the two zeros can't be confused: `calls: 0` is a real count (an
    /// emitted specialization nothing reached), while a builtin's size is not
    /// zero but unmeasured, and deliberately so — the runtime is identical for
    /// every program, so folding it in would add the same large constant to
    /// every case. The numbers that *are* present sum to `code:` exactly.
    pub bytes: Option<u64>,
}

impl PerfStats {
    /// Every count as `key: value` lines, which [`PerfStats::parse`] reads back
    /// whole. What a tool that wants the numbers asks for (`aipl report
    /// --machine`); [`render_report`](PerfStats::render_report) is for a person.
    pub fn render_machine(&self) -> String {
        let mut out = format!(
            "allocations: {}\ndeallocations: {}\nreallocations: {}\nbytes allocated: {}\n\
             peak live bytes: {}\ninstructions executed: {}\n{}",
            self.allocations,
            self.deallocations,
            self.reallocations,
            self.bytes_allocated,
            self.peak_live_bytes,
            self.instructions,
            self.binary_size.render(),
        );
        out.push_str("\nfunctions:");
        for f in &self.functions {
            let bytes = match f.bytes {
                Some(n) => n.to_string(),
                None => EXTERNAL_BYTES.to_string(),
            };
            out.push_str(&format!(
                "\n  {}:\n    calls: {}\n    bytes: {bytes}",
                f.name, f.calls
            ));
        }
        out
    }

    /// The stats for a person: the counts aligned, the binary size split on one
    /// line, and the functions as a table. `aipl report`'s output.
    pub fn render_report(&self) -> String {
        let mut out = String::new();
        let mut row = |label: &str, value: String| out.push_str(&format!("{label:<17} {value}\n"));
        row("allocations", self.allocations.to_string());
        row("deallocations", self.deallocations.to_string());
        row("reallocations", self.reallocations.to_string());
        row("bytes allocated", self.bytes_allocated.to_string());
        row("peak live bytes", self.peak_live_bytes.to_string());
        row("instructions", self.instructions.to_string());
        row(
            "binary size",
            format!(
                "{} bytes (code {}, data {}, metadata {})",
                self.binary_size.total,
                self.binary_size.code,
                self.binary_size.data,
                self.binary_size.metadata
            ),
        );
        if self.functions.is_empty() {
            return out;
        }
        let name_width = self
            .functions
            .iter()
            .map(|f| f.name.len())
            .max()
            .unwrap_or(0);
        let name_width = name_width.max("function".len());
        out.push_str(&format!(
            "\n{:<name_width$}  {:>9}  {:>10}\n",
            "function", "calls", "code bytes"
        ));
        for f in &self.functions {
            let bytes = match f.bytes {
                Some(n) => n.to_string(),
                None => "external".to_string(),
            };
            out.push_str(&format!(
                "{:<name_width$}  {:>9}  {:>10}\n",
                f.name, f.calls, bytes
            ));
        }
        out
    }

    /// How many allocations were never freed, or `None` when every one was. A
    /// program that leaks is wrong, and a count that includes it is not one to
    /// trust, so `aipl report` says so and exits non-zero.
    pub fn leaked(&self) -> Option<u64> {
        let n = self.allocations.abs_diff(self.deallocations);
        (n > 0).then_some(n)
    }

    /// Fold the object's per-function byte sizes into the call counts read back
    /// from the run, producing the single sorted `functions:` list.
    ///
    /// The two arrive under different names: the runtime reports the *symbol*
    /// it was handed, while `fn_sizes` has already been mapped to AIPL-level
    /// names — so the counts are mapped through the same table first (see
    /// [`crate::codegen::ObjectCompilation::code_symbol_names`]). A builtin is in neither table
    /// and keeps its own name.
    ///
    /// Neither side is a superset, and that is exactly what identifies an
    /// external: a function that never ran contributes only bytes, while an
    /// entry `fn_sizes` never matches has no code in this object at all and
    /// keeps its `None`.
    pub fn merge_fn_sizes(
        &mut self,
        names: &HashMap<String, String>,
        fn_sizes: Vec<(String, u64)>,
    ) {
        let mut by_name: HashMap<String, FnStat> = HashMap::new();
        for f in self.functions.drain(..) {
            let name = names.get(&f.name).cloned().unwrap_or(f.name);
            by_name.insert(name.clone(), FnStat { name, ..f });
        }
        for (name, bytes) in fn_sizes {
            by_name
                .entry(name.clone())
                .or_insert(FnStat {
                    name,
                    calls: 0,
                    bytes: None,
                })
                .bytes = Some(bytes);
        }
        self.functions = by_name.into_values().collect();
        self.functions.sort_by(|a, b| a.name.cmp(&b.name));
    }
}

/// The object's `binary size` and where it goes. The split is deterministic for a fixed toolchain
/// (like `total` itself) and is often dominated by `metadata`: AIPL's long mangled symbol names and
/// per-function relocations cost more than the machine code for small programs.
#[derive(Clone, PartialEq, Eq)]
pub struct BinSizes {
    pub total: u64,
    /// The executable `__text`.
    pub code: u64,
    /// The read-only literal sections (string literals, …).
    pub data: u64,
    /// Everything else in the object file — headers, the symbol + string tables, relocations, and
    /// padding (i.e. `total - code - data`).
    pub metadata: u64,
}

impl BinSizes {
    /// Split an object's bytes into code/data/metadata (see the struct docs),
    /// returning that alongside `code`'s per-function parts — which the caller
    /// folds into the `functions:` block rather than reporting under `code:`,
    /// since a function's size only makes sense next to how often it ran.
    /// `names` maps object symbols back to the AIPL names they were compiled
    /// from (see [`crate::codegen::ObjectCompilation::code_symbol_names`]); a symbol that isn't
    /// in it — codegen's synthesized helpers — keeps its own name.
    pub fn of(obj_bytes: &[u8], names: &HashMap<String, String>) -> (BinSizes, Vec<(String, u64)>) {
        use object::{Object, ObjectSection, ObjectSymbol, SectionIndex, SectionKind, SymbolKind};
        let total = obj_bytes.len() as u64;
        let (mut code, mut data) = (0u64, 0u64);
        let mut code_fns: Vec<(String, u64)> = Vec::new();
        if let Ok(obj) = object::File::parse(obj_bytes) {
            // Mach-O prefixes every symbol with `_`; the name in `names` (and
            // the one worth reading) is the unprefixed one.
            let prefix = match obj.format() {
                object::BinaryFormat::MachO => "_",
                _ => "",
            };
            let mut text: Vec<(SectionIndex, u64, u64)> = Vec::new();
            for sec in obj.sections() {
                // On-disk byte span (BSS-style sections have none → 0), so
                // `code + data` never exceeds the file and `metadata` is the rest.
                let bytes = sec.file_range().map_or(0, |(_, len)| len);
                match sec.kind() {
                    SectionKind::Text => {
                        code += bytes;
                        text.push((sec.index(), sec.address(), bytes));
                    }
                    SectionKind::Data | SectionKind::ReadOnlyData | SectionKind::ReadOnlyString => {
                        data += bytes
                    }
                    _ => {}
                }
            }
            // Where each function starts. The object records no symbol *sizes*
            // (Mach-O has nowhere to put them), so a function's size is the
            // distance to the next one — and the last runs to the end of its
            // section. Padding between functions therefore lands on the one it
            // follows, and the parts sum to `code` exactly.
            let mut starts: HashMap<SectionIndex, Vec<(u64, String)>> = HashMap::new();
            for sym in obj.symbols() {
                let Some(ix) = sym.section_index() else {
                    continue;
                };
                // Only function starts: a text section can also carry section
                // symbols and embedded data, whose bytes belong to the function
                // they sit in rather than to a line of their own.
                if sym.kind() != SymbolKind::Text || !text.iter().any(|(t, _, _)| *t == ix) {
                    continue;
                }
                let raw = sym.name().unwrap_or("<unnamed>");
                let unprefixed = raw.strip_prefix(prefix).unwrap_or(raw);
                let name = names.get(unprefixed).map_or(unprefixed, String::as_str);
                starts
                    .entry(ix)
                    .or_default()
                    .push((sym.address(), name.to_string()));
            }
            for (ix, addr, size) in text {
                let mut syms = starts.remove(&ix).unwrap_or_default();
                syms.sort();
                for (i, (at, name)) in syms.iter().enumerate() {
                    // The first symbol absorbs any section-leading padding, so
                    // no bytes go unattributed.
                    let start = if i == 0 { addr } else { *at };
                    let end = syms.get(i + 1).map_or(addr + size, |(next, _)| *next);
                    code_fns.push((name.clone(), end.saturating_sub(start)));
                }
            }
        }
        code_fns.sort();
        (
            BinSizes {
                total,
                code,
                data,
                metadata: total.saturating_sub(code + data),
            },
            code_fns,
        )
    }

    /// The `binary size:` line plus its indented `code`/`data`/`metadata` split.
    pub fn render(&self) -> String {
        format!(
            "binary size: {}\n  code: {}\n  data: {}\n  metadata: {}",
            self.total, self.code, self.data, self.metadata
        )
    }
}

impl PerfStats {
    /// Parse the `allocations:` / `deallocations:` / `reallocations:` / `bytes
    /// allocated:` / `instructions executed:` / `binary size:` lines (order-
    /// independent, surrounding whitespace ignored) plus the `functions:` block
    /// (which is positional — see below). All six scalars are required; a missing
    /// line yields `None`.
    pub fn parse(s: &str) -> Option<PerfStats> {
        let mut allocations = None;
        let mut deallocations = None;
        let mut reallocations = None;
        let mut bytes_allocated = None;
        let mut peak_live_bytes = None;
        let mut instructions = None;
        let mut binary_size = None;
        let mut code = None;
        let mut data = None;
        let mut metadata = None;
        // The `functions:` block: a `  <name>:` heading per function, then its
        // `    calls:`/`    bytes:` lines. Read by *indent*, not by name — a
        // function may legitimately be called `calls`, `bytes`, or `metadata`, so
        // matching on the text would mistake a heading for a field (or for the
        // sibling line the block sits next to). A missing field defaults to 0,
        // which is what lets the runtime write calls-only entries the harness then
        // fills sizes into.
        let mut functions: Vec<FnStat> = Vec::new();
        let mut in_functions = false;
        for raw in s.lines() {
            let line = raw.trim();
            if line == "functions:" {
                in_functions = true;
                continue;
            }
            if in_functions {
                // A field of the entry above it (deeper indent), …
                if raw.starts_with("    ") {
                    if let (Some(f), Some((key, v))) = (functions.last_mut(), line.split_once(": "))
                    {
                        let v = v.trim();
                        match (key.trim(), v.parse::<u64>()) {
                            ("calls", Ok(n)) => {
                                f.calls = n;
                                continue;
                            }
                            ("bytes", Ok(n)) => {
                                f.bytes = Some(n);
                                continue;
                            }
                            // A builtin's size isn't 0, it's unmeasured — see
                            // [`FnStat::bytes`].
                            ("bytes", Err(_)) if v == EXTERNAL_BYTES => {
                                f.bytes = None;
                                continue;
                            }
                            _ => {}
                        }
                    }
                // … or a new entry's heading (`  <name>:`, no value).
                } else if raw.starts_with("  ") && line.ends_with(':') {
                    functions.push(FnStat {
                        name: line[..line.len() - 1].to_string(),
                        calls: 0,
                        bytes: None,
                    });
                    continue;
                }
                in_functions = false;
            }
            if let Some(v) = line.strip_prefix("bytes allocated:") {
                bytes_allocated = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("peak live bytes:") {
                peak_live_bytes = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("instructions executed:") {
                instructions = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("binary size:") {
                binary_size = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("code:") {
                code = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("data:") {
                data = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("metadata:") {
                metadata = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("allocations:") {
                allocations = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("deallocations:") {
                deallocations = v.trim().parse().ok();
            } else if let Some(v) = line.strip_prefix("reallocations:") {
                reallocations = v.trim().parse().ok();
            }
        }
        Some(PerfStats {
            allocations: allocations?,
            deallocations: deallocations?,
            reallocations: reallocations?,
            bytes_allocated: bytes_allocated?,
            peak_live_bytes: peak_live_bytes.unwrap_or(0),
            instructions: instructions?,
            binary_size: BinSizes {
                total: binary_size?,
                code: code?,
                data: data?,
                metadata: metadata?,
            },
            functions,
        })
    }
}

/// The deterministic columns of the baseline table (`tests/performance_baseline.md`), in
/// the order they appear after the row's name: one list, so reading the table, comparing a
/// run against it and naming a column in a failure cannot disagree about which are asserted.
pub const BASELINE_METRICS: [&str; 5] = [
    "allocations",
    "bytes allocated",
    "peak live bytes",
    "instructions",
    "code bytes",
];

/// A run's values for [`BASELINE_METRICS`], in that order.
pub fn baseline_values(stats: &PerfStats) -> [u64; 5] {
    [
        stats.allocations,
        stats.bytes_allocated,
        stats.peak_live_bytes,
        stats.instructions,
        stats.binary_size.code,
    ]
}

/// Whether a file is one the baseline table holds a row for: one written as a monitor of what a
/// program costs, which is a file with a `.benchmark` block of its own (an imported file's blocks
/// are its file's) or a pinned `--- report ---`. `source` is the file's text, whose sections the
/// parse ignores; a file that does not parse has no run to hold a row to.
///
/// Every other file is still measured, for the leak gate, but its counts are not asserted.
pub fn pins_baseline(source: &str, has_report: bool) -> bool {
    has_report
        // A block needs the word, which saves the parse of every file that has none.
        || source.contains("benchmark")
            && crate::parse(source).is_ok_and(|program| {
            program.items.iter().any(|item| {
                matches!(item, Item::Fn(f) if matches!(
                    f.visibility,
                    crate::ast::Visibility::BenchmarkBody { .. }
                ))
            })
        })
}

/// The asserted columns of every row of a baseline table, by row name. A row whose
/// columns do not read as numbers is not a row (the heading and rule are such lines).
/// `None` if the table cannot be read at all.
pub fn read_baseline(path: &Path) -> Option<HashMap<String, [u64; 5]>> {
    let contents = fs::read_to_string(path).ok()?;
    let mut rows = HashMap::new();
    for line in contents.lines().map(str::trim) {
        let cols: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if !line.starts_with('|') || cols.len() < 6 {
            continue;
        }
        let mut values = [0u64; 5];
        let numeric = cols[1..6]
            .iter()
            .zip(&mut values)
            .all(|(col, value)| col.parse().map(|v| *value = v).is_ok());
        if numeric {
            rows.insert(cols[0].to_string(), values);
        }
    }
    Some(rows)
}

/// What moved between a table row and a run, one line per column: `allocations: 3 -> 4
/// (+33.3%)`. Empty when the run reproduces the row exactly, which is what is asserted.
pub fn baseline_moves(row: [u64; 5], stats: &PerfStats) -> Vec<String> {
    BASELINE_METRICS
        .iter()
        .zip(row)
        .zip(baseline_values(stats))
        .filter(|((_, was), now)| was != now)
        .map(|((name, was), now)| {
            let pct = if was > 0 {
                format!(" ({:+.1}%)", (now as f64 - was as f64) / was as f64 * 100.0)
            } else {
                String::new()
            };
            format!("{name}: {was} -> {now}{pct}")
        })
        .collect()
}
