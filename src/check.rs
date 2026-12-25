//! What checking one file found, and how that is written down.
//!
//! `aipl check` produces a [`CheckResult`] per file — plain data: the formatting verdict, the tests'
//! rows, the compile failure if there was one, the traces, the section findings and what `--fix`
//! wrote — and the command prints it. Producing and printing are separate so that something other
//! than the terminal (a section that pins part of this output) can read the same result, and so each
//! piece has one renderer, tested apart from the command.
//!
//! Nothing here runs a file. A file's tests are handed over by the runtime as a [`TestRun`] (rows,
//! counts, failure text) and a batch's totals are the sum of its files' runs, so no count lives
//! anywhere but in a result.

use crate::codegen::{TestRecord, TestRun};
use crate::sections::Finding;

/// Which parts of `check` a run performs. With none selected on the command line, all of them.
///
/// Running a part needs the file to compile, so `tests` and `benchmarks` report compile failures
/// too; the selectors differ in what runs, not in what is reported about a file that cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parts {
    /// The file against the canonical format (and, with `--fix`, rewriting it).
    pub format: bool,
    /// Loading and compiling, so every diagnostic a file earns: syntax and type errors, lints, the
    /// `.benchmark` refusals and the `trace(..)` refusal. Nothing runs.
    pub compile: bool,
    /// Also running the `.test` blocks (and holding that run to freeing what it allocates).
    pub tests: bool,
    /// Also running the `.benchmark` blocks.
    pub benchmarks: bool,
}

impl Parts {
    pub const ALL: Parts = Parts {
        format: true,
        compile: true,
        tests: true,
        benchmarks: true,
    };

    /// The selectors named in `args`, with the arguments that are not selectors; `None` when no
    /// selector is named, which means every part.
    pub fn take_from(args: Vec<String>) -> (Vec<String>, Option<Parts>) {
        let none = Parts {
            format: false,
            compile: false,
            tests: false,
            benchmarks: false,
        };
        let mut parts = none;
        let mut rest = Vec::new();
        for arg in args {
            match arg.as_str() {
                "--format" => parts.format = true,
                "--compile" => parts.compile = true,
                "--tests" => parts.tests = true,
                "--benchmarks" => parts.benchmarks = true,
                _ => rest.push(arg),
            }
        }
        (rest, (parts != none).then_some(parts))
    }

    /// These parts, less the ones in `pinned`. The compile part is never left out: it is what a
    /// pinned part's own run reports a broken file by.
    pub fn without(self, pinned: Parts) -> Parts {
        Parts {
            format: self.format && !pinned.format,
            compile: self.compile,
            tests: self.tests && !pinned.tests,
            benchmarks: self.benchmarks && !pinned.benchmarks,
        }
    }

    /// Whether any part loads the file.
    pub fn loads(&self) -> bool {
        self.compile || self.tests || self.benchmarks
    }
}

/// How many [`Phase`]s there are.
const PHASES: usize = 10;

/// What a worker's time on a file is spent in. Everything a worker does that is none of these is
/// `other` (reading the file, staging its directory, assembling the report).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Reading the file's program in and checking it, up to compiling it.
    Loading,
    /// Lowering the program and compiling it in the JIT, ready to run its tests.
    JitCompile,
    /// Running the `.test` blocks in the JIT.
    Testing,
    /// Checking the file's format, and rewriting it under `--fix`.
    Formatting,
    /// Building and running the `.benchmark` blocks in the instrumented build.
    Benchmarks,
    /// Compiling and linking the instrumented builds that hold the tests and `main` to freeing what
    /// they allocate.
    LeakGateBuild,
    /// Running those builds.
    LeakGateRun,
    /// The sections that record what the file's run does: what `main` prints and returns, a pinned
    /// `report`, and the baseline row.
    BehaviorSections,
    /// The `check <flags>` sections, each of which runs a child `aipl check`.
    CheckSections,
    /// Writing repaired sections back under `--fix`.
    Fixing,
}

impl Phase {
    const ALL: [Phase; PHASES] = [
        Phase::Loading,
        Phase::JitCompile,
        Phase::Testing,
        Phase::Formatting,
        Phase::Benchmarks,
        Phase::LeakGateBuild,
        Phase::LeakGateRun,
        Phase::BehaviorSections,
        Phase::CheckSections,
        Phase::Fixing,
    ];

    fn name(self) -> &'static str {
        match self {
            Phase::Loading => "loading",
            Phase::JitCompile => "jit compile",
            Phase::Testing => "testing",
            Phase::Formatting => "formatting",
            Phase::Benchmarks => "benchmarks",
            Phase::LeakGateBuild => "leak gate build",
            Phase::LeakGateRun => "leak gate run",
            Phase::BehaviorSections => "behavior sections",
            Phase::CheckSections => "check sections",
            Phase::Fixing => "fixing",
        }
    }
}

impl Phase {
    /// Whether the run's summary leaves this phase out when no worker ever entered it: a section
    /// phase starts only for a file that has such a section, so a run without any has nothing to
    /// say about it.
    fn is_left_out_when_idle(self) -> bool {
        matches!(self, Phase::BehaviorSections | Phase::CheckSections)
    }
}

/// What the workers of a run spent their time on, added up across every worker: a sum of work, not
/// a span of the clock, so with several workers it exceeds the run's own time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Spent {
    /// In the order of [`Phase::ALL`].
    phases: [std::time::Duration; PHASES],
    /// The workers' busy time that no phase accounts for. A phase a helper thread runs beside its
    /// worker is shown in its phase but is not taken from the worker's time: the worker was doing
    /// something else, or waiting for the helper, which is counted.
    other: std::time::Duration,
}

/// Time the workers have spent in each phase, in nanoseconds. One `check` run per process, so a
/// process-wide tally is the whole run's; [`take_spent`] reads it and starts again.
static TALLIES: [std::sync::atomic::AtomicU64; PHASES] =
    [const { std::sync::atomic::AtomicU64::new(0) }; PHASES];

/// The time the workers themselves spent in a phase, or waiting for a helper thread's: what the
/// workers' busy time is held against to find what no phase accounts for.
static WORKER_NANOS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

thread_local! {
    /// Whether this thread runs beside a worker of its own (the leak gate's build), so its time is
    /// in its phase's tally but not in the worker's.
    static HELPER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Adds the time from its creation to its drop to a phase's tally, so a phase that leaves its
/// scope early (a diagnostic returned with `?`) is still counted.
pub struct Timer {
    phase: Phase,
    started: std::time::Instant,
}

impl Timer {
    pub fn start(phase: Phase) -> Timer {
        say(&format!("{} ...", phase.name()));
        Timer {
            phase,
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        let nanos = u64::try_from(elapsed.as_nanos()).unwrap_or(u64::MAX);
        TALLIES[self.phase as usize].fetch_add(nanos, std::sync::atomic::Ordering::Relaxed);
        if !HELPER.with(std::cell::Cell::get) {
            WORKER_NANOS.fetch_add(nanos, std::sync::atomic::Ordering::Relaxed);
        }
        say(&format!(
            "{} done ({})",
            self.phase.name(),
            render_duration(elapsed)
        ));
    }
}

/// A worker's wait for a helper thread's work, which is the worker's time but no phase of its own:
/// the helper's time is in its phase.
pub struct Waiting {
    started: std::time::Instant,
}

impl Waiting {
    pub fn start() -> Waiting {
        Waiting {
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let nanos = u64::try_from(self.started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        WORKER_NANOS.fetch_add(nanos, std::sync::atomic::Ordering::Relaxed);
    }
}

/// When progress was switched on (a `check` does, unless given `--no-progress`), which is also
/// what says it is on.
static PROGRESS_CLOCK: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

thread_local! {
    /// The file this worker is checking, which names the lines it says.
    static FILE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Switch progress on: from here every file, every phase of a file and every test says on stderr
/// when it starts and when it finishes, each line stamped with the seconds since this call, so a
/// run that stops making progress names the last thing it began.
pub fn enable_progress() {
    PROGRESS_CLOCK.get_or_init(std::time::Instant::now);
    crate::codegen::set_test_progress(|file, message| match file {
        Some(file) => progress_line(file, message),
        None => say(message),
    });
}

/// Name the file a helper thread works on, so the progress lines it says carry the file's label as
/// its worker's do.
pub fn work_on(label: &str) {
    FILE.with(|file| *file.borrow_mut() = label.to_string());
}

/// [`work_on`], for a thread that runs beside its worker: the time it spends in a phase is counted
/// in that phase and not against the worker's.
pub fn work_on_as_helper(label: &str) {
    work_on(label);
    HELPER.with(|helper| helper.set(true));
}

/// One progress line, whole: workers write at the same time, and a line is one `eprintln!`.
fn progress_line(file: &str, message: &str) {
    if let Some(clock) = PROGRESS_CLOCK.get() {
        eprintln!(
            "[progress {:>8.1}s] {file}: {message}",
            clock.elapsed().as_secs_f64()
        );
    }
}

/// Said once for a file whose sections were looked for and none was there to check.
pub fn say_no_sections() {
    say("no sections to check");
}

/// A progress line about the file this worker is checking.
fn say(message: &str) {
    if PROGRESS_CLOCK.get().is_some() {
        FILE.with(|file| progress_line(&file.borrow(), message));
    }
}

/// A worker's time on one file, said at its start and at its end (however the check leaves).
pub struct FileProgress {
    started: std::time::Instant,
}

impl FileProgress {
    pub fn enter(label: &str) -> FileProgress {
        work_on(label);
        say("start");
        FileProgress {
            started: std::time::Instant::now(),
        }
    }
}

impl Drop for FileProgress {
    fn drop(&mut self) {
        say(&format!(
            "done ({})",
            render_duration(self.started.elapsed())
        ));
    }
}

/// What the run spent, given the total time its workers were busy: each phase as timed, and
/// whatever is left of that total as `other`.
pub fn take_spent(busy: std::time::Duration) -> Spent {
    let mut spent = Spent::default();
    for phase in Phase::ALL {
        spent.phases[phase as usize] = std::time::Duration::from_nanos(
            TALLIES[phase as usize].swap(0, std::sync::atomic::Ordering::Relaxed),
        );
    }
    let worked =
        std::time::Duration::from_nanos(WORKER_NANOS.swap(0, std::sync::atomic::Ordering::Relaxed));
    spent.other = busy.saturating_sub(worked);
    spent
}

/// A duration to read at a glance: seconds from one second up, milliseconds from one millisecond
/// up, microseconds below it, so a short time is never shown as zero.
fn render_duration(duration: std::time::Duration) -> String {
    if duration >= std::time::Duration::from_secs(1) {
        format!("{:.1}s", duration.as_secs_f64())
    } else if duration >= std::time::Duration::from_millis(1) {
        format!("{:.0}ms", duration.as_secs_f64() * 1000.0)
    } else {
        format!("{}\u{b5}s", duration.as_micros())
    }
}

/// The line `check` ends with on stderr, saying what the run took: `check: 1179 files in 306.2s
/// (12 threads; worker time: loading 4.1s, jit compile 2600.4s, testing 610.3s, formatting 41ms, ..., other 12ms)`.
/// Stderr, not stdout: the time differs on every run, and what `check` prints on stdout is
/// recorded byte for byte by the `check` sections and read by the gate.
pub fn render_runtime(
    files: usize,
    elapsed: std::time::Duration,
    threads: usize,
    spent: Spent,
) -> String {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let worker_time: Vec<String> = Phase::ALL
        .iter()
        .map(|&phase| (phase, spent.phases[phase as usize]))
        .filter(|(phase, duration)| !(phase.is_left_out_when_idle() && duration.is_zero()))
        .map(|(phase, duration)| (phase.name(), duration))
        .chain([("other", spent.other)])
        .map(|(name, duration)| format!("{name} {}", render_duration(duration)))
        .collect();
    format!(
        "check: {} in {:.1}s ({}; worker time: {})\n",
        plural(files, "file", "files"),
        elapsed.as_secs_f64(),
        plural(threads, "thread", "threads"),
        worker_time.join(", "),
    )
}

/// The order to take files from the queue in, given what each costs: the costliest first, so the
/// one that takes longest is not left for last, when everything else is done and only one worker
/// has anything to do. Ties keep the order the files were given in, so the order is the same on
/// every run.
pub fn costliest_first(costs: &[u64]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..costs.len()).collect();
    order.sort_by(|&a, &b| costs[b].cmp(&costs[a]).then(a.cmp(&b)));
    order
}

/// Whether a file is in canonical format, and what `--fix` did about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Formatting {
    /// Already canonical, or a source the formatter cannot parse (loading it reports the syntax
    /// error, which is the diagnostic that helps).
    Clean,
    /// Not canonical, and not asked to rewrite it.
    Needs,
    /// `--fix` rewrote it.
    Rewritten,
    /// `--fix` could not write the rewrite; the message says why.
    RewriteFailed(String),
}

/// What the formatter's answer for a source means to `check`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatVerdict {
    /// Nothing to say: the source is canonical, or it does not parse (loading it reports the
    /// syntax error, which is the diagnostic that helps; "needs formatting" stacked on it is noise).
    Clean,
    /// The source parses and the formatter refused it, so it can never be brought to canonical
    /// format. Reporting nothing would pass the file, so this is a failure.
    Refused(String),
    /// The canonical spelling of a source that is not in it.
    Rewrite(String),
}

/// What `check` makes of `formatted`, the formatter's answer for `src`, with `parses` saying
/// whether `src` is a program (asked only when the formatter refused).
pub fn format_verdict(
    src: &str,
    formatted: Result<String, String>,
    parses: impl FnOnce() -> bool,
) -> FormatVerdict {
    match formatted {
        Ok(canonical) if canonical == src => FormatVerdict::Clean,
        Ok(canonical) => FormatVerdict::Rewrite(canonical),
        Err(refusal) if parses() => FormatVerdict::Refused(refusal),
        Err(_) => FormatVerdict::Clean,
    }
}

impl Formatting {
    /// Whether the file is still not in canonical format after this step.
    pub fn is_unformatted(&self) -> bool {
        matches!(self, Formatting::Needs | Formatting::RewriteFailed(_))
    }

    /// The line this step reports for `label`, if any.
    pub fn line(&self, label: &str) -> Option<String> {
        match self {
            Formatting::Clean => None,
            Formatting::Needs => Some(format!(
                "{label}: needs formatting (run `aipl check --fix {label}`)"
            )),
            Formatting::Rewritten => Some(format!("formatted {label}")),
            Formatting::RewriteFailed(why) => Some(format!("{label}: could not rewrite: {why}")),
        }
    }
}

/// How checking a file that loaded and compiled came out.
pub struct Checked {
    /// The tests' driver exit code: 0 when every test passed.
    pub exit_code: i64,
    /// The rendered `trace(..)` diagnostics, when the program still holds any.
    pub traces: Option<String>,
    /// How the file's recorded sections disagree with what it does, after `--fix` has repaired what
    /// it can. Empty when they all match, or when sections were not validated.
    pub sections: Vec<Finding>,
    /// The sections `--fix` rewrote, in the order first written.
    pub fixed: Vec<String>,
    /// Why `--fix` could not write its rewrite, when it could not.
    pub fix_error: Option<String>,
    /// Whether the test driver ran at all: an `errors` file never compiles, so it has no tests and no
    /// summary to print.
    pub ran_tests: bool,
}

/// Everything checking one file found.
pub struct CheckResult {
    /// The file's path as the user typed it or as discovery found it.
    pub label: String,
    pub formatting: Formatting,
    /// Whether `--fix` dropped imports nothing in the file references.
    pub imports_dropped: bool,
    /// Whether `--fix` moved imported names to the library that holds them.
    pub imports_moved: bool,
    /// What the file's tests did, `.benchmark` blocks and leak checks included; all zero when it
    /// has none or never compiled.
    pub run: TestRun,
    /// `Err` is a rendered load/compile failure.
    pub outcome: Result<Checked, String>,
}

impl CheckResult {
    /// Whether the file compiled and every test passed.
    pub fn tests_passed(&self) -> bool {
        self.outcome
            .as_ref()
            .is_ok_and(|c| c.exit_code == 0 && self.run.failed == 0)
    }

    pub fn failed_to_compile(&self) -> bool {
        self.outcome.is_err()
    }

    pub fn has_traces(&self) -> bool {
        self.outcome.as_ref().is_ok_and(|c| c.traces.is_some())
    }

    pub fn has_section_findings(&self) -> bool {
        self.outcome.as_ref().is_ok_and(|c| !c.sections.is_empty())
    }

    /// Whether the file passed everything: formatted, compiled, tests green, no trace, sections
    /// matching.
    pub fn passed(&self) -> bool {
        !self.formatting.is_unformatted()
            && self.tests_passed()
            && !self.has_traces()
            && !self.has_section_findings()
    }

    /// The tests as rows under the file's name; see [`render_test_rows`].
    pub fn render_rows(&self) -> String {
        render_test_rows(&self.label, &self.run.records)
    }

    /// The line saying which sections `--fix` wrote, or why it could not.
    pub fn render_fixed(&self) -> Option<String> {
        let checked = self.outcome.as_ref().ok()?;
        if let Some(why) = &checked.fix_error {
            return Some(format!(
                "{}: could not write the fixed sections: {why}",
                self.label
            ));
        }
        (!checked.fixed.is_empty())
            .then(|| format!("fixed {}: {}", self.label, checked.fixed.join(", ")))
    }

    /// Everything the file reports after its formatting line, in the one order every mode
    /// uses: the tests' rows, then either the compile failure or (what `--fix` wrote, the
    /// `trace(..)` refusal, the section findings). All of it is for stdout; stderr is for
    /// usage and I/O errors. Every line ends in a newline.
    ///
    /// The formatting line is separate: [`CheckResult::render_report`] puts it ahead of this. The
    /// failing tests' text and the pass/fail counts follow the last file, as an aggregate.
    pub fn render(&self) -> String {
        let mut out = self.render_rows();
        match &self.outcome {
            Err(msg) => out.push_str(&format!("{msg}\n")),
            Ok(checked) => {
                if let Some(line) = self.render_fixed() {
                    out.push_str(&format!("{line}\n"));
                }
                if let Some(report) = &checked.traces {
                    out.push_str(&format!("{report}\n"));
                }
                out.push_str(&self.render_findings());
            }
        }
        out
    }

    /// The whole of what the file reports, in the order every mode prints it: the formatting
    /// line, then [`CheckResult::render`].
    pub fn render_report(&self) -> String {
        let mut out = String::new();
        if self.imports_moved {
            out.push_str(&format!("moved imports in {}\n", self.label));
        }
        if self.imports_dropped {
            out.push_str(&format!("dropped unused imports from {}\n", self.label));
        }
        out.push_str(
            &self
                .formatting
                .line(&self.label)
                .map_or_else(String::new, |l| l + "\n"),
        );
        out.push_str(&self.render());
        out
    }

    /// The `N tests: P passed, F failed` line of a single-file report, when tests ran.
    pub fn render_summary(&self) -> Option<String> {
        let ran = self.outcome.as_ref().is_ok_and(|c| c.ran_tests);
        ran.then(|| {
            let run = &self.run;
            format!(
                "{} tests: {} passed, {} failed",
                run.total, run.passed, run.failed
            )
        })
    }

    /// The lines for each way the file's sections disagree with what it does, naming the file.
    pub fn render_findings(&self) -> String {
        match &self.outcome {
            Ok(checked) => render_findings(&self.label, &checked.sections),
            Err(_) => String::new(),
        }
    }
}

/// The totals of a batch: its files' runs added up, and how many files failed in each way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatchTotals {
    pub files: usize,
    pub total: i64,
    pub passed: i64,
    pub failed: i64,
    /// Files that did not compile.
    pub broken: usize,
    /// Files not in canonical format.
    pub unformatted: usize,
    /// Files that still call `trace(..)`.
    pub traced: usize,
    /// Files whose sections disagree with what they do.
    pub mismatched: usize,
    /// What the failing tests said, in file order.
    pub failure_report: String,
}

impl BatchTotals {
    /// Count one more checked file in.
    pub fn add(&mut self, result: &CheckResult) {
        self.files += 1;
        self.total += result.run.total;
        self.passed += result.run.passed;
        self.failed += result.run.failed;
        self.failure_report.push_str(&result.run.failure_report);
        self.broken += usize::from(result.failed_to_compile());
        self.unformatted += usize::from(result.formatting.is_unformatted());
        self.traced += usize::from(result.has_traces());
        self.mismatched += usize::from(result.has_section_findings());
    }

    /// Whether every file passed everything.
    pub fn passed_all(&self) -> bool {
        self.failed == 0
            && self.broken == 0
            && self.unformatted == 0
            && self.traced == 0
            && self.mismatched == 0
    }

    /// The aggregate report: the failing tests' text under its heading (when there is any), then
    /// the `N files, T tests` line, then one line for each way a file can fail that the test counts
    /// give no hint of (a file that never compiled contributes no counts; an unformatted file's
    /// tests may all have passed). Every line ends in a newline.
    pub fn render(&self) -> String {
        let mut out = render_failures(&self.failure_report);
        let files_word = if self.files == 1 { "file" } else { "files" };
        out.push_str(&format!(
            "{} {files_word}, {} tests: {} passed, {} failed\n",
            self.files, self.total, self.passed, self.failed
        ));
        let plural =
            |n: usize, one: &'static str, many: &'static str| if n == 1 { one } else { many };
        if self.broken > 0 {
            out.push_str(&format!(
                "{} {} failed to compile\n",
                self.broken,
                plural(self.broken, "file", "files")
            ));
        }
        if self.unformatted > 0 {
            out.push_str(&format!(
                "{} {} formatting\n",
                self.unformatted,
                plural(self.unformatted, "file needs", "files need")
            ));
        }
        if self.traced > 0 {
            out.push_str(&format!(
                "{} {} trace()\n",
                self.traced,
                plural(self.traced, "file still calls", "files still call")
            ));
        }
        if self.mismatched > 0 {
            out.push_str(&format!(
                "{} {} mismatched sections\n",
                self.mismatched,
                plural(self.mismatched, "file has", "files have")
            ));
        }
        out
    }
}

/// What the failing tests said, under one heading after every line about the tests that passed.
/// Nothing when none failed.
pub fn render_failures(report: &str) -> String {
    if report.is_empty() {
        String::new()
    } else {
        format!("test failures:\n{report}")
    }
}

/// "3 assertions passed", "1 assertion passed".
fn assertions_passed(n: u64) -> String {
    format!("{n} assertion{} passed", if n == 1 { "" } else { "s" })
}

/// What a test (or the standalone tests together) came to: the assertions that held, and — only
/// when there are some — the ones that did not. A test that failed with no assertion failing, by a
/// `?` that propagated an error, says so.
fn tally(passed: u64, failed: u64, test_failed: bool) -> String {
    let mut out = assertions_passed(passed);
    if failed > 0 {
        out.push_str(&format!(", {failed} failed"));
    } else if test_failed {
        out.push_str(", test failed");
    }
    out
}

/// A file's tests as rows under its name: each tested function with its assertion tally, and one
/// row for the top-level `test({ .. })` blocks together. A file with no tests has no rows and no
/// heading. Every line ends in a newline.
pub fn render_test_rows(label: &str, records: &[TestRecord]) -> String {
    if records.is_empty() {
        return String::new();
    }
    let mut out = format!("{label}:\n");
    for record in records.iter().filter(|r| !r.is_standalone()) {
        out.push_str(&format!(
            "    {}: {}\n",
            record.name,
            tally(
                record.assertions_passed,
                record.assertions_failed,
                record.failed
            )
        ));
    }
    let standalone: Vec<_> = records.iter().filter(|r| r.is_standalone()).collect();
    if !standalone.is_empty() {
        out.push_str(&format!(
            "    standalone tests: {}\n",
            tally(
                standalone.iter().map(|r| r.assertions_passed).sum(),
                standalone.iter().map(|r| r.assertions_failed).sum(),
                standalone.iter().any(|r| r.failed),
            )
        ));
    }
    out
}

/// Each way a file's sections disagree with what it does, naming the file. A finding a rewrite
/// repairs is followed by the line `cargo handoff` reads, naming the file by its path from the
/// project root. Every line ends in a newline.
pub fn render_findings(label: &str, found: &[Finding]) -> String {
    let mut out = String::new();
    for f in found {
        out.push_str(&format!("{label}: {}\n", f.message));
        if let Some((section, _)) = &f.fix {
            out.push_str(&format!(
                "{}\n",
                handoff::protocol::Fill::Section {
                    case: label.trim_start_matches("./").to_string(),
                    section: section.clone(),
                }
                .marker()
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_runtime_is_one_line_naming_the_files_the_time_and_the_threads() {
        use std::time::Duration;
        let mut spent = Spent::default();
        spent.phases[Phase::Loading as usize] = Duration::from_millis(4_100);
        spent.phases[Phase::JitCompile as usize] = Duration::from_millis(2_600_400);
        spent.phases[Phase::Testing as usize] = Duration::from_millis(610_300);
        spent.phases[Phase::Formatting as usize] = Duration::from_millis(41);
        spent.other = Duration::from_millis(1_000);
        assert_eq!(
            render_runtime(1179, Duration::from_millis(306_240), 12, spent),
            "check: 1179 files in 306.2s (12 threads; worker time: loading 4.1s, jit compile 2600.4s, testing 610.3s, formatting 41ms, benchmarks 0\u{b5}s, leak gate build 0\u{b5}s, leak gate run 0\u{b5}s, fixing 0\u{b5}s, other 1.0s)\n"
        );
        assert_eq!(
            render_runtime(1, Duration::from_millis(40), 1, Spent::default()),
            "check: 1 file in 0.0s (1 thread; worker time: loading 0\u{b5}s, jit compile 0\u{b5}s, testing 0\u{b5}s, formatting 0\u{b5}s, benchmarks 0\u{b5}s, leak gate build 0\u{b5}s, leak gate run 0\u{b5}s, fixing 0\u{b5}s, other 0\u{b5}s)\n"
        );
    }

    #[test]
    fn what_no_phase_accounts_for_is_other() {
        use std::time::Duration;
        {
            let _loading = Timer::start(Phase::Loading);
            std::thread::sleep(Duration::from_millis(5));
        }
        {
            let _testing = Timer::start(Phase::Testing);
            std::thread::sleep(Duration::from_millis(5));
        }
        let spent = take_spent(Duration::from_secs(10));
        assert!(spent.phases[Phase::Loading as usize] >= Duration::from_millis(5));
        assert!(spent.phases[Phase::Testing as usize] >= Duration::from_millis(5));
        assert_eq!(
            spent.phases.iter().sum::<Duration>() + spent.other,
            Duration::from_secs(10)
        );
        // Read once: the tally starts again.
        assert_eq!(take_spent(Duration::ZERO), Spent::default());
    }

    #[test]
    fn a_duration_is_in_seconds_milliseconds_or_microseconds_by_size() {
        use std::time::Duration;
        assert_eq!(render_duration(Duration::from_millis(1_049)), "1.0s");
        assert_eq!(render_duration(Duration::from_millis(999)), "999ms");
        assert_eq!(render_duration(Duration::from_micros(400)), "400\u{b5}s");
        assert_eq!(render_duration(Duration::from_micros(1_000)), "1ms");
        assert_eq!(render_duration(Duration::ZERO), "0\u{b5}s");
        assert_eq!(render_duration(Duration::from_micros(41_400)), "41ms");
    }

    #[test]
    fn the_costliest_file_is_taken_first_and_ties_keep_their_order() {
        assert_eq!(costliest_first(&[5, 90, 5, 40, 90]), [1, 4, 3, 0, 2]);
        assert_eq!(costliest_first(&[]), Vec::<usize>::new());
        assert_eq!(costliest_first(&[7, 7, 7]), [0, 1, 2]);
    }

    fn record(name: &str, passed: u64, failed: u64, test_failed: bool) -> TestRecord {
        TestRecord {
            file: None,
            name: name.to_string(),
            assertions_passed: passed,
            assertions_failed: failed,
            failed: test_failed,
        }
    }

    #[test]
    fn rows_list_each_function_and_total_the_standalone_blocks() {
        let rows = render_test_rows(
            "./a.aipl",
            &[
                record("add", 3, 0, false),
                record("sub", 1, 1, true),
                record("block 1", 2, 0, false),
                record("block 2", 1, 0, false),
            ],
        );
        assert_eq!(
            rows,
            "./a.aipl:\n    add: 3 assertions passed\n    sub: 1 assertion passed, 1 failed\n    standalone tests: 3 assertions passed\n"
        );
    }

    #[test]
    fn a_test_that_failed_without_a_failing_assertion_says_so() {
        let rows = render_test_rows("./a.aipl", &[record("f", 1, 0, true)]);
        assert_eq!(rows, "./a.aipl:\n    f: 1 assertion passed, test failed\n");
    }

    #[test]
    fn a_file_with_no_tests_has_no_rows() {
        assert_eq!(render_test_rows("./a.aipl", &[]), "");
    }

    #[test]
    fn a_finding_with_a_fix_is_followed_by_the_line_handoff_reads() {
        let found = [
            Finding::unfixable("the tests leaked"),
            Finding {
                message: "stdout is stale".to_string(),
                fix: Some(("stdout".to_string(), "hi\n".to_string())),
            },
        ];
        assert_eq!(
            render_findings("./sub/a.aipl", &found),
            "./sub/a.aipl: the tests leaked\n./sub/a.aipl: stdout is stale\nhandoff-fill: section\tsub/a.aipl\tstdout\n"
        );
    }

    fn result(label: &str, total: i64, failed: i64) -> CheckResult {
        CheckResult {
            label: label.to_string(),
            formatting: Formatting::Clean,
            imports_dropped: false,
            imports_moved: false,
            run: TestRun {
                total,
                passed: total - failed,
                failed,
                ..TestRun::default()
            },
            outcome: Ok(Checked {
                exit_code: i64::from(failed > 0),
                traces: None,
                sections: Vec::new(),
                fixed: Vec::new(),
                fix_error: None,
                ran_tests: true,
            }),
        }
    }

    #[test]
    fn a_batch_adds_its_files_up() {
        let mut totals = BatchTotals::default();
        totals.add(&result("./a.aipl", 2, 0));
        let mut b = result("./b.aipl", 3, 1);
        b.run.failure_report = "test ./b.aipl::f ... FAIL\n".to_string();
        totals.add(&b);
        assert!(!totals.passed_all());
        assert_eq!(
            totals.render(),
            "test failures:\ntest ./b.aipl::f ... FAIL\n2 files, 5 tests: 4 passed, 1 failed\n"
        );
    }

    #[test]
    fn a_batch_names_each_way_a_file_can_fail_that_the_counts_hide() {
        let mut totals = BatchTotals::default();
        let mut broken = result("./a.aipl", 0, 0);
        broken.outcome = Err("error: no".to_string());
        totals.add(&broken);
        let mut unformatted = result("./b.aipl", 1, 0);
        unformatted.formatting = Formatting::Needs;
        totals.add(&unformatted);
        assert_eq!(
            totals.render(),
            "2 files, 1 tests: 1 passed, 0 failed\n1 file failed to compile\n1 file needs formatting\n"
        );
    }

    #[test]
    fn a_clean_single_file_batch_is_one_line() {
        let mut totals = BatchTotals::default();
        totals.add(&result("./a.aipl", 4, 0));
        assert!(totals.passed_all());
        assert_eq!(totals.render(), "1 file, 4 tests: 4 passed, 0 failed\n");
    }

    #[test]
    fn selectors_are_taken_out_of_the_arguments_and_none_means_every_part() {
        let args = |list: &[&str]| list.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(
            Parts::take_from(args(&["a.aipl", "--fix"])),
            (args(&["a.aipl", "--fix"]), None)
        );
        let (rest, parts) = Parts::take_from(args(&["--tests", "a.aipl", "--format"]));
        assert_eq!(rest, args(&["a.aipl"]));
        assert_eq!(
            parts,
            Some(Parts {
                format: true,
                compile: false,
                tests: true,
                benchmarks: false
            })
        );
    }

    /// A formatter that refuses a source that parses is reported, not passed: `check` once treated
    /// every refusal as "nothing to format", so a file the formatter could not handle went through
    /// as clean.
    #[test]
    fn a_source_the_formatter_refuses_but_the_parser_accepts_is_a_failure() {
        let refusal = || Err("formatter would not preserve the token stream".to_string());
        assert_eq!(
            format_verdict("fn f() { }", refusal(), || true),
            FormatVerdict::Refused("formatter would not preserve the token stream".to_string())
        );
        // A source that does not parse is the parser's to report.
        assert_eq!(
            format_verdict("fn (", refusal(), || false),
            FormatVerdict::Clean
        );
        // The parse is only asked about when the formatter refused.
        assert_eq!(
            format_verdict("fn f(){}", Ok("fn f() {}\n".to_string()), || unreachable!()),
            FormatVerdict::Rewrite("fn f() {}\n".to_string())
        );
        assert_eq!(
            format_verdict(
                "fn f() {}\n",
                Ok("fn f() {}\n".to_string()),
                || unreachable!()
            ),
            FormatVerdict::Clean
        );
    }

    #[test]
    fn formatting_lines_name_the_file() {
        assert_eq!(Formatting::Clean.line("a.aipl"), None);
        assert_eq!(
            Formatting::Needs.line("a.aipl"),
            Some("a.aipl: needs formatting (run `aipl check --fix a.aipl`)".to_string())
        );
        assert_eq!(
            Formatting::Rewritten.line("a.aipl"),
            Some("formatted a.aipl".to_string())
        );
        assert!(Formatting::Needs.is_unformatted());
        assert!(!Formatting::Rewritten.is_unformatted());
    }

    #[test]
    fn a_file_reports_rows_then_what_fix_wrote_then_traces_then_findings() {
        let mut checked = result("./a.aipl", 1, 0);
        checked.run.records = vec![record("f", 1, 0, false)];
        let Ok(c) = &mut checked.outcome else {
            unreachable!()
        };
        c.fixed = vec!["stdout".to_string()];
        c.traces = Some("error: trace".to_string());
        c.sections = vec![Finding::unfixable("exit code is stale")];
        assert_eq!(
            checked.render(),
            "./a.aipl:\n    f: 1 assertion passed\nfixed ./a.aipl: stdout\nerror: trace\n./a.aipl: exit code is stale\n"
        );
    }

    #[test]
    fn a_compile_failure_follows_the_rows_of_the_tests_that_ran_first() {
        let mut broken = result("./a.aipl", 1, 0);
        broken.run.records = vec![record("f", 1, 0, false)];
        broken.outcome = Err("error: bad".to_string());
        assert_eq!(
            broken.render(),
            "./a.aipl:\n    f: 1 assertion passed\nerror: bad\n"
        );
    }
}
