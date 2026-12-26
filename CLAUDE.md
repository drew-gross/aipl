# Working in this repo

## TODO.txt
- NEVER touch TODO.txt. It is for the user only.
- If you ever accidentally touch it and the user reprimands you, do not touch it again to fix it, not even to revert it.

## CLAUDE_TODO.txt
- Yours to write: ideas, bugs and suggestions you find on the way, in TODO.txt's style (super concise, basic categories). Add an item rather than fixing something off-task.
- Drew may move items to TODO.txt or delete them once done; don't re-add a deleted one.

## Git
- Do not perform any git operations except when explicitly asked. Write code; the user will review and commit it.
- You may investigate git history for learning and debugging, but perform no writes.
- If the user grants explicit permission for a git operation, interpret it in the narrowest possible terms and for the shortest period that allows the task to complete. Interpret what counts as "one task" as narrowly as possible too.

## Committing
Don't ask whether to commit, and don't offer to — I always handle commits
myself. Finish a task at the green-and-formatted state (see "When to hand off"
below for which check that means) and stop there; leave the working tree
uncommitted.

## When to hand off: relevant tests per change, full handoff only when warranted
The full `cargo handoff` has become slow, so it is **not** the end of every task. A task ends at
the checks that fit its risk:

1. **Every change: run a hand-picked set of tests expected to be relevant to it.** Choose them
   by what the change touches — the case(s) for the feature or bug, the suite module that
   exercises the code, neighbouring cases in the same `tests/cases/<dir>/`, the `.test` blocks of
   the `.aipl` files you edited (`cargo run -q -- check <file>`; `cargo run -q -- check --from-git-diff` runs every `.aipl` file the tree changes, untracked ones included, and is the pre-flight before a full handoff on a change that spans files). Say in the report which tests
   you ran and why those. Format what you touched (`cargo fmt`, `aipl check --fix <file>`).
   A new or deleted case still needs its `#[test]` entry: run
   `cargo test --test cases -- --ignored fill_case_tests`.
2. **Handoff-lite, on top of that, for anything past a trivial edit.** Handoff-lite is a small
   fixed set of the most critical tests — a quick answer to "did this break something basic?".
   It is meant to grow: when a test proves particularly likely to reveal accidental breakage
   (it caught a regression the targeted run missed), add it to the lite set so that risk
   shrinks over time. Say so when you notice one. (Handoff-lite does not exist as a command yet;
   until it does, the relevant-tests run in (1) stands in for it, and building it is the first
   thing to do when asked or when a change plainly needs it.)
3. **Full `cargo handoff` only for**
   - a high-risk change (codegen, mono/optimizer passes, the runtime, refcounting, the parser or
     formatter, anything shared by most programs);
   - a change likely to need edits in unexpected places (a language or syntax change, a renamed
     hook, a changed signature many callers share);
   - or after several smaller changes have accumulated, run once for the lot.
   Everything in the Handoff section below applies when it is run.

   What is risky is what a change can alter, not which file it is in. A small change that keeps
   behavior (extracting a helper, folding a loop, renaming a local) does not need a full handoff
   even in the parser, the formatter, codegen or the runtime: the edited file's own `.test` blocks
   (`aipl check --fix <file>`) and `aipl check --from-git-diff` are its end, and it joins the
   "since the last full handoff" list. A change that alters what the parser accepts, what the
   formatter prints, or what code is generated is not that, whatever its size.
4. **When the compiler change must be used by the compiler itself** (a new builtin, an entry the
   Rust side calls, changed IR generation the dogfooded sources depend on), use the fast
   `cargo handoff --regen-ir` rather than a full handoff to get the live artifact.
5. **A breakage found later** (a full handoff, or anything else, goes red on something earlier
   work caused) is handled by bisection: revert commits until the breakage disappears, run
   handoff on that state and fix the issues, then reapply the reverted commits. Don't pay for a
   full handoff after each small change to prevent this.

A deferred full handoff is a deferred cost, not a skipped one: say plainly in the report that
none was run, and which changes are still unvalidated by it.

**After each task, end the report with a brief note of everything done since the last full
handoff** — one line per task or change, oldest first, so Drew can see what has accumulated and
decide when the next full handoff is due. Work it out from the conversation and the uncommitted
tree (a commit does not reset it; only a green full `cargo handoff` does). The note restarts at
"nothing since the last handoff" after one passes.

## Handoff (`cargo handoff`)
`cargo handoff` **is** the pre-handoff validation — when "When to hand off" above calls for
a full handoff, run it once, at the end, as the whole gate. It runs the finish sequence in
dependency order and pays for the expensive regeneration steps only when a test
run proves they're needed: `cargo fmt` + format the corpus, a discovery
run, then (only if that surfaced fillable staleness) scoped
`fill_expected` refills of exactly the mismatched cases and the staged
dogfood-IR regen/validate/promote flow, then a final run. That final run is
**scoped** when the only remediation was section refills — it re-runs the
refilled cases plus every test that is not a per-case test, since a case it
skips passed during discovery and has read-for-read identical inputs since
(measured: 173s against 388s). Regenerating the IR or the `#[test]` list
changes an input to cases that did not re-run, so either falls back to the
full suite. It exits 0 on green (printing what it refilled/regenerated and flagging behavioral-output
and performance-baseline changes to review in the git diff), or stops with a
pointed message naming the step and why on any failure a refill can't fix.

**Every step is bounded by a wall-clock ceiling** — `HANDOFF_STEP_TIMEOUT`
seconds, default 1800, `0` disables. A wedged `nextest` produces no output and
makes no progress, so without a ceiling the gate simply hangs and gets
abandoned. On expiry it reports free RAM, swap usage and the busiest child
process, then kills the step's whole descendant tree, because the cause is nearly
always the machine rather than the tests: memory pressure (check swap — thrashing
pins processes at 0% CPU in `_dyld_start`), or a first-exec code-signing scan on a
freshly-linked test binary, which can idle ~2 minutes and looks exactly like a
hang. Raise the ceiling on a genuinely slow box; don't switch to hand-driving.
It also clears orphaned `nextest --list --format terse` children at
startup — an interrupted run leaves them blocked on a dead pipe, and they
accumulate across retries and slow each attempt for reasons that look unrelated.

The gate runs the suite with **`cargo nextest`** (each test in its own
process; requires `cargo install cargo-nextest`). One consequence it handles for
you: nextest defaults to fail-fast, so every whole-suite run there passes
`--no-fail-fast`. (Nextest also skips doctests; the repo has none left — the
documented examples are ordinary tests in `tests/ffi.rs`, so they run with the
rest of the suite.) Your own inner-loop runs can use either
runner — the cadence commands below are written for `cargo test`, and
`cargo nextest run -E 'test(<name>)'` is the nextest equivalent.

Every whole-suite step also passes **`--workspace --all-targets`**. `--workspace`
is the one that matters: without it cargo builds only the default package, whose
test targets are the three integration binaries, so every `#[cfg(test)]` module
under `crates/*/src/` went unrun — 57 tests, and nothing noticed when some of
them stopped *compiling*, because a test target that is never built cannot fail.
So a bare `cargo nextest run` is **not** the same set the gate runs; scope an
inner-loop run with `-E` rather than by dropping the flags.

**A change confined to one project skips it.** When the whole change is inside a single
`projects/<name>/` directory (the TODO texts may change too), finish with `./aipl check` run in
that directory instead of `cargo handoff`. Verify the condition with
`scripts/project_only_change.sh`, never by eye: it reads git (staged, unstaged and untracked) and
exits 0 printing the project name when every changed path is under that one project, apart from
`TODO.txt` and `CLAUDE_TODO.txt`; exit 1 names what is outside (or the second project) and means
hand off as usual; exit 2 means only TODO texts changed. A compiler change is never project-only,
since the project's `aipl` binary is built from it.

**Where it lives.** `cargo handoff` is a cargo alias (`.cargo/config.toml`) for
`cargo run -p handoff`; the gate is the `handoff` crate. Its ordering rationale
lives in the module docs of `handoff/src/main.rs`, the output parsing that
decides which remediation steps run is in `handoff/src/discovery.rs` (with unit
tests — those parsers are a contract with nextest's JSON schema and the
harness's message format, so change one and its test tells you what else has to
move), and the step runner, watchdog and machine diagnostics are in
`handoff/src/runner.rs` and `handoff/src/machine.rs`.

**Nothing is fillable unless the failing test says so.** Handoff regenerates only
what a failure asks for, and a failure asks by printing a `handoff-fill:` line
(`handoff::protocol::Fill` — the one definition both the gate and the tests use).
The tests that can go stale print one: a case's section mismatch, a moved or
missing baseline row, the per-case `#[test]` list, the dogfood artifact, the docs
site, a project's compiler, and the report-parity tests against a pinned
`--- report ---`. Every other failure — a compile error, a leak, a crash, a Rust
assertion — prints none, so the gate stops on it and names it. **A new test whose
failure a regeneration fixes must print the `Fill` that fixes it**; without one
the gate stops on it rather than guessing, which is the right failure when it was
forgotten. (The gate used to recognise what it *could not* fix by message pattern
and treat the rest as staleness, so a new kind of failure was fixable by default.)

**Don't hand-drive the sequence, and don't validate before it.** The gate is
the validation *and* the order. Running its steps yourself — `cargo fmt`,
`fill_case_tests`, `fill_expected`, the staged dogfood-IR flow — doesn't just
pay for the corpus twice; it reorders steps that depend on each other, and the
breakage that follows looks exactly like a real bug, so you then debug your own
sequencing.

**The one sanctioned shortcut: `cargo handoff --regen-ir`.** A bootstrap round —
the next edit needs the live dogfood artifact to know something, such as a new
builtin or an entry the Rust side calls — does not need a corpus run first. This
mode runs the gate's own start (format, build, and step 1b: regenerate, validate
and promote the artifact, then rebuild against it) and stops with `IR READY`,
about two minutes against twelve. It is not a handoff: nothing has run against the
promoted artifact, so a bad one shows only as odd failures later. Finish the task
with a full `cargo handoff`, which validates it; if it does not, `git checkout`
of `dogfood.o` and `dogfood.manifest` is the undo. Use it instead of hand-driving
`fill_staged_ir`, never beside it.

**Never pipe a long-running command through a filter.** Run it bare:

    cargo handoff

Not `cargo handoff | tail -20`, not `2>&1 | tail`, not `| grep`, not `| head`.
The same goes for any whole-suite `cargo nextest run` or `cargo test`. A pipe
buffers the entire run, so the step-by-step output — `==> format the corpus`,
`==> nextest (discovery)`, the elapsed times — appears only when the process
exits, ten to twenty minutes later. Until then the shells view shows nothing and
the run is indistinguishable from a hang. Watching a slow gate make progress is
the whole reason it prints its steps.

Filtering only ever serves the *agent's* convenience in reading the tool result;
it costs the human the one thing they need while a long run is in flight. If you
want a filtered view, run it bare and read or grep the recorded output file
afterwards — the harness saves it, and nothing is lost by waiting.

This is a repeat offence, not a hypothetical: in one session nearly every
`cargo handoff` went out as `cargo handoff 2>&1 | tail -N`, including the run
immediately after being corrected for it. Treat "am I about to pipe a
long-running command?" as a checkpoint before every invocation.

**If you find yourself wanting non-targeted validation before the handoff run,
that is a bug report about the gate — say so instead of working around it.**
Propose the improvement (and offer to implement it); don't build a parallel
procedure. This is not hypothetical: a wedged `nextest` once sent an agent off to
hand-roll the whole sequence, and it then kept using the hand-rolled version for
hours after the machine recovered — re-implementing the staged-IR flow three
times, at triple the cost, to reach conclusions one gate run would have given.
A blocker in the gate is worth fixing once; routing around it is worth nothing
and hides the blocker from the next person.

The dependencies that bite:

- **Formatting moves line numbers, so it must come first.** A rendered
  diagnostic embeds its own `--> path:line:col` and caret row, so every
  `--- check --compile ---`/`--- check --tests ---` section is line-sensitive: reformat after
  refilling one and what you just validated is already stale. (Data symbols are
  *not* in this set — a string literal's symbol is a content hash, so it keeps
  its name when unrelated source above it moves, and `binary size` and the
  checked-in `.clif` no longer churn for an edit that touches no literal. See
  `Literals` in `aipl-codegen/src/lib.rs`.)
- **A new or deleted case file needs its `#[test]` list regenerated before a
  suite run means anything** — until then the case simply never runs.
- **Section refills come after the discovery run**, which is what establishes
  which sections are genuinely stale rather than refreshing on suspicion.

The gate does all of this in dependency order and pays for the expensive
regeneration only when a test run proved it necessary. The only thing worth
running ahead of it is a **targeted** test for the code you just touched
(`cargo test -- name_substring`, `cargo test --test <file>`, or a scoped
`cargo test --test cases -- cases_generics`) as a fast inner-loop check — that's
a dev-loop signal, not the handoff gate. When the change is ready, run
`cargo handoff` and let it format, verify, and regenerate in one pass.

**Refills scale — you don't need to hand-drive them.** `AIPL_CASE` takes a
comma-separated list, and handoff passes every stale case in a *single*
`fill_expected` run, so a change that invalidates hundreds of
`--- report ---` sections at once (a codegen change, a new baseline runtime
call) costs one invocation rather than hundreds. This used to be the one
sanctioned deviation from the gate: the refill loop spawned one `nextest` per
mismatched case, and since each invocation pays a fresh-binary startup that
dwarfs the refill itself, the advice was to run a whole-corpus refill by hand
first. That is no longer worth doing.

A large refill needs no diff-check from you either: Drew reviews the whole
change after handoff comes back green, so reading the corpus to confirm every
changed line is a metric is work done twice.

## Shell
Use the **Bash** tool for everything terminal-side: `cargo build`,
`cargo test`, `cargo fmt`, `git`, env-var-prefixed runs
(`AIPL_CASE='x' cargo test ... --ignored fill_expected`), file operations.

## Test cadence
Avoid running the full test suite during development — it is the slowest part
of the dev loop. Prefer:
- A single suite: `cargo test --test compiler -- mono::` (suites are `mod`s of
  a merged target — see "Test targets are merged" below, so the suite name is a
  module prefix, not a `--test` argument)
- A single test by name: `cargo test -- name_substring`
- A filtered case run: `cargo test --test cases -- cases_generics`
  (every case is its own `#[test]`, named after its display path with the
  separators flattened — `cases/generics/ord_bound` is `cases_generics_ord_bound`
  — so libtest's own name filter scopes a run, and it reports how many it ran
  and how many it filtered out)

Targeted runs can miss regressions in unrelated areas, which is why handoff-lite and an
occasional full `cargo handoff` exist — "When to hand off" above says which a task ends with.
The full handoff does the full `cargo test` (and formatting/regeneration) for you.

Let the tests do the verifying. Prefer running `cargo test` (targeted, then
full) over reading generated artifacts, diffs, or output by hand to convince
yourself a change is correct — the suite already asserts on all of it, so a
manual pass mostly burns tokens re-checking what a green run guarantees. Only
drop into manual inspection when a test actually fails and you need to
understand *why*, or for the rare thing no test covers.

## Formatting
Every task ends formatted (`cargo fmt` for Rust, `aipl check --fix` for `.aipl`). A full
`cargo handoff` formats first, then tests, so a run leaves the tree both green and formatted.
A task that ends without one (see "When to hand off") formats the files it touched itself.

## AIPL source formatting (`aipl check --fix`)
Every checked-in `.aipl` file must be in canonical format — the `all_aipl_files_stay_formatted`
test in `tests/fmt.rs` enforces it over `tests/cases/`, `crates/`, `examples/`,
and `tests/ffi_fixtures/`. So a **new or edited `.aipl` file must be formatted**:
run `aipl check --fix <file>` (in place; plain `aipl check` reports without writing), or reformat
the whole corpus at once with the author helper
`cargo test --test compiler -- --ignored fmt::format_corpus`.

`aipl check` reports it too, so a project using `check` as its whole handoff gate
gets one command for "is this tree ready". An unformatted file is a `check`
failure but not a fatal one — it is named in the report, its tests still run, and the
batch summary ends with `N files need formatting`.

**`aipl check --fix` is the other half: it repairs what a rewrite can.** There is
no separate formatting subcommand. `--fix` formats each
file in place, *then* rewrites every recorded `stdout`/`stderr`/`exit code`/
`expect file:`/`report`/`check <flags>` section that no longer says what the file does,
printing `formatted <file>` and `fixed <file>: <sections>`. Formatting goes first
because it moves the line numbers a `check --compile` or `report` body records. It never
turns a real problem into a passing file: a failing test, a leak, a `trace`, a file
that does not compile, an expected file the run never wrote, or sections that
contradict each other are still failures (and a report of a leaking run is not
recorded). It is the user-facing version of `fill_expected`, which is this same run over
the corpus's cases, scoped by `AIPL_CASE`.

**A `--- check <flags> ---` section records what `check` prints for those parts** — byte
for byte, with the file's other sections ignored. The flags are the command line's own
(`--benchmarks --compile --format --tests`), each at most once, in alphabetical order, single-spaced;
a header spelled any other way is an error that says what to write, and so is a second
section for the same part. A bare `--- check ---` records all of it. `check --compile` is a
file that must not compile (its body is the rendered diagnostics); `check --tests` is the
test rows and failures. There is no section for the exit status: it follows from the body.
The old `errors`, `check exit code` and `formatted` names are refused by the parser, naming
what replaced them. Each pinned part is run for the section (a child `aipl check`) rather
than by the file's own run, so a section may record a failing run.

The formatter (`format_source.aipl`, reached from Rust as `aipl::codegen::format_source`) is canonical
(gofmt-style — it decides line breaks; width defaults to 100) and works off the
lexer token stream, so it preserves comments/literals verbatim and leaves
trailing `--- section ---` blocks byte-for-byte. Reformatting moves line numbers,
which invalidates any section holding a rendered diagnostic: refill
`--- check --compile ---`/`--- check --tests ---` sections with `fill_expected` afterward. It does
not move a case's baseline row on its own (see the handoff note above on
content-hashed literal symbols), and the checked-in `dogfood.clif` is renumbered
and stays stable, so neither normally needs regenerating — the
`checked_in_ir_is_current` test will tell you if the IR does.

## Performance monitoring
Performance is tracked in two places: what a case *states* about cost, and the
baseline table, which pins what every case costs.

- **What a case states.** A case says what it asserts about cost in one of three
  ways, by what it is *for*:

  | the case is… | it carries |
  |---|---|
  | a test of behavior | nothing — no report, no `.benchmark` block |
  | a small test that an optimization removes **instructions or allocations** | a `.benchmark` block stating it |
  | a small test that an optimization removes **calls** (or reallocations) | a `--- report ---` section |

  Both optimization kinds at once get both. Everything about the *size* of a
  behavior test's cost is already covered without a section: the leak gate runs
  for every case (below) and the baseline table has a row for it, so a section on
  a case nothing depends on is only churn, refilled on every codegen change. There
  is no per-case `--- performance ---` section any more — a file that still has
  one is refused ("the `performance` section is gone"), pointing here.

  **To look at what a program costs, run `aipl report <file.aipl>`** — it prints
  the counts (allocations, bytes, the peak of live heap bytes, instructions), the
  binary size split, and a per-function table of calls and code bytes as readable
  columns; `--machine` prints them as `key: value` lines, and `-- args` passes
  program arguments (default: the file's `--- cli ---`). It runs through
  `aipl::perf::measure`, the one implementation the harness uses, so its numbers
  are the baseline row's and a `--- report ---` section's byte for byte
  (`tests/suites/report.rs` checks that on a spread of cases), and it roots the
  file at the directory it is run in, as `check` does and the harness does for the
  repository: an `assert`'s file label is baked into the binary's data, so run from
  another directory the same file has a different `binary size`. It needs the linker `aipl build`
  does, and exits 1 for a program that leaks.

  **The leak gate does not depend on any section.** Every instrumented run is held
  to freeing every block it allocates — the harness measures *every* running case
  (examples, which pin nothing, included), `aipl report` exits 1, and `aipl check`
  fails a file whose `.benchmark` blocks or `--- report ---` leak (it makes no
  instrumented run of a file with neither, so a plain file's leak is the harness's
  to find). Nothing in the language can leak on purpose, so the instrumented
  runtime has a test switch, `AIPL_INJECT_LEAK=1`, that stops it counting frees;
  the tests that show each gate still fires use it
  (`the_leak_gate_runs_for_a_case_with_no_sections` in `tests/cases.rs`, and the
  leak tests in `tests/suites/report.rs` and `check.rs`). A gate that quietly stops
  running looks exactly like a clean codebase, which is why they are tested.

  **To pin a function list, use a `--- report ---` section**: its body is exactly
  what `aipl report` prints for the case (aligned counts, the peak, the function
  table), and `aipl check` validates it by running the same report, so it is both
  readable documentation of what the program costs and refilled by handoff when
  codegen moves — which a number written into a Rust test is not. It is for the
  properties only the function list shows (an instance not minted, a call inlined
  away, a reallocation saved); reach for a `.benchmark` block first when
  `measure` can state the property, since a pinned report churns with every
  codegen change that moves a size. Examples: `tests/cases/report/`, and the
  fusion cases in `tests/cases/optimizations/`.
- **Two tables, split by whether anything asserts on them.**
  - **The baseline, `tests/performance_baseline.md`** — one row for **every case
    written to monitor cost**: one with a `.benchmark` block (or a top-level
    `benchmark({ .. })`) of its own, or a `--- report ---` section. Any other case
    has no row, however much it runs: it is measured for the leak gate and nothing
    more, so a plain behavior test costs the table nothing and a codegen change
    moves only the monitors. (An imported file's blocks are its file's, not the
    importer's.) Its columns are allocations, bytes allocated, peak
    live bytes, instructions and code bytes: deterministic, and a monitor's run must
    reproduce its row **exactly** (there are no thresholds, and none are planned: a
    codegen change costs one changed file). A case whose numbers moved fails with
    `performance baseline moved`, naming each metric (old → new, %) and the scoped
    command that accepts the change; a monitor with no row fails with `performance
    baseline missing`. A row whose case stops being a monitor is dropped by the next
    refresh. The rule is `perf::pins_baseline`, shared by the harness and `aipl check
    --baseline`. Unlike a section, this is not stale text, so `fill_expected`
    leaves it alone — but `cargo handoff` settles both kinds itself, with one
    `refresh_baseline` scoped to exactly those cases, run last (the numbers depend on
    everything before it settling). **There is no manual step.** A move is not made
    unremarkable by that: handoff lists every moved case and metric in its closing
    report and the rewritten rows are in the diff of `tests/performance_baseline.md`,
    which is where to review it — a change that was meant to be free is the
    regression this table exists to catch.
  - **The trends, `tests/performance_trends.md`** — wall-clock (measured in-process,
    so process spawn/teardown is excluded), build time and peak RSS, one row per
    case. These drift run-to-run, so nothing asserts on them, and **nothing but
    `refresh_perfmon` writes the file**: handoff never touches it, so it holds the
    numbers as of the last time Drew chose to look, which is what makes a refresh
    before and after a change show that change's effect. Do not refresh it as part
    of a task unless asked.

Refresh the baseline with:
`cargo test --test cases -- --ignored refresh_baseline`
It builds each monitor with the instrumented build only (the cases in parallel, one per core:
the counts do not depend on what runs beside them), rewrites
`tests/performance_baseline.md`, and prints the overall (summed-across-cases) change
plus every case whose counts moved and added/removed cases, then fails intentionally
so the summary is visible. Refresh the trends with:
`cargo test --test cases -- --ignored refresh_perfmon`
It runs serially, builds each case's production binary (timing the build), runs it
`PERFMON_RUNS` times keeping the least-perturbed sample, rewrites
`tests/performance_trends.md`, and prints the overall change, the per-test timing
outliers, and added/removed tests, then fails intentionally the same way.
**`AIPL_CASE` scopes both** the way it scopes `fill_expected` (a path substring, or a
comma-separated list): only the matching rows are rewritten and the rest carried
over; a run of any scope drops rows whose case no longer exists. Review the printed
summary, then commit the regenerated file. The runtime self-times only when
`AIPL_PERFMON_STATS` points at a file, so normal runs and `aipl build` binaries are
unaffected.

The author-helper "refresh" modes are `#[ignore]`d tests, not env vars: a
normal `cargo test` skips them; opt in by name with `-- --ignored <name>`. The
relevant failure messages (a stale section, a moved or missing baseline row)
print the exact command to run.

`fill_expected` always overwrites every section with current values — no need
to set bodies to `?` first.

## The standard perf check
A **standard perf check** is how a task reports on cost: it **reports** every performance
regression the change caused and **fixes none of them**. A regression is not a reason to revert the
change, to rework it, or to stop: finish the task as asked, and put the numbers in the report so
Drew can schedule the follow-up. (This is the opposite of the rule that baseline moves in plain
feature work need no tracing: that is for rows that move incidentally, and this is for a change
whose cost is the question.)

Do one **when asked**, and **on your own** when a change plausibly makes programs slower or bigger:
a new or changed builtin that existing code is converted to use, an optimizer or codegen change,
anything on a hot path of the compiler or the runtime, or a rewrite of something that was
hand-fused into a form the optimizer must now fuse. A check is two parts:

- **The shape the change touches, before and after.** Measure what the change replaces and what
  replaces it with `aipl report` (allocations, bytes, peak, instructions, code bytes), or a small
  `.benchmark` block when the claim should stay pinned. When the change adds a spelling beside an
  old one, a scratch file holding both measures them side by side; otherwise take the numbers
  before editing, so they compare like with like.
- **What moved in the corpus.** After the handoff, read `tests/performance_baseline.md`'s diff:
  the rows that moved, in which direction, and the overall change. A row that got worse is a
  regression to list; a row that got better is worth a mention.

Report it as a short table (what, before, after, change) followed by one line saying what the
numbers mean. Say "no regression" when there is none, and say so plainly when a metric was not
measured. Do not trace why a number moved unless asked.

## `.benchmark` blocks and `measure`
A function can carry a `.benchmark({ .. })` block beside its `.test`, in either
order. It is not the baseline table above: that records a case's whole-program counts
and is refreshed; this is code that states a property and is held to it. What exists:

- **`measure(label, input, f) -> Measurement`** (`import { measure, Measurement }
  from builtins;`) runs `f(input)` once inside a counting window and returns
  `allocations`, `bytes_allocated`, `peak_live_bytes` (counted from what was live
  when the window opened) and `instructions`. Build the input *outside* the call —
  it is not measured; the result is released inside it — it is.
- **It is `check`'s to run, and runs instrumented.** Blocks run apart from the
  `.test` blocks, in an AOT build linked against the instrumented runtime, so a
  file with one needs the linker `aipl build` does. Failures print as
  `test f.benchmark ... FAIL` and count in the same summary.
- **Where it can be written.** Only in a `.benchmark` block: `measure` carries
  the internal `!measure` effect, which the benchmark functions declare and
  nothing else does (not even `.test`). The same functions declare *no other*
  effect, so a block, or a closure it measures, that prints or reads a file is a
  compile error ("effects are not supported in a `.benchmark` block yet").
  Effects in a block are a future project. A repeated *literal* label in one block
  is an error.
- **It is left out of production.** `aipl run` / `build` ignore it, and the IR and
  binary are byte-identical with and without it. (A `.benchmark` is parsed into
  a function plus a private `__benchmark$<f>` standing in for its block, and
  everything downstream treats that as test code: what a hoisted function is
  — a test body, a benchmark body, a helper, a stand-in — is its `Visibility`,
  not its name.)

- **A benchmark with no function to hang from** is a top-level `benchmark({ .. })`, the way a
  test with none is a top-level `test({ .. })` (DESIGN_PRINCIPLES.md §6). Rare by design: a
  benchmark on a function says what it measures. It is reported as `benchmark block N`, N
  counting the file's such blocks from 1.

**Writing claims — exact when the code measured is small.** The counts are exact
and repeatable. For a small closure the number *is* the claim (`allocations == 1`
says what `0 < allocations` only hints at, and a loose bound lets a regression
through); few commits touch small code, so an exact claim about it seldom needs
updating, and when it moves it is in the commit that changed the code. For code
many commits touch, an exact count would churn with each of them: state a
comparison between two measurements (`a.instructions == b.instructions`), which
survives the churn, or a bound. A comparison is also the right claim when the
property is about a comparison — "stops early, so it costs the same at ten
elements as at ten thousand" — whatever the size. Every measurement carries a
fixed overhead of 5 instructions, so a change to `measure` itself shifts every
exact instruction count by a constant.

**Finding the numbers.** `trace(m)` declares no effect, so it prints a whole
measurement from inside a block (`check` then refuses the file, as it does any
`trace` — remove it before handoff). Instructions are counted per basic block, on
entry, which is why `begin` and `end` get blocks of their own in codegen; a
window inside one block would count nothing.

Fixtures: claims that pass, and one that fails and is pinned by `--- check --benchmarks --tests ---`,
live in `tests/cases/benchmark/`. The compile-time refusals are tests in `tests/suites/check.rs`.
Two `lint` interactions to know: two measurements compared by field are fine (the
destructure lint stays quiet when a field is read off more than one value), but a
single one read only by field wants destructuring — struct patterns have no `..`,
so for one claim read the field off the call, `measure(..).allocations == 0`.

## Test targets are merged (`tests/compiler.rs`, `tests/dogfood.rs`)

There are **three** integration-test targets, not one per suite. Every extra
target is a full static link of the ~77-crate compiler closure — measured at
~6s each, and that link, not compiling the test source, is what dominates build
time (`tests/shims.rs`, 73 lines, cost exactly as much as `tests/cases.rs`,
1914 lines). The suites live in `tests/suites/*.rs` and are pulled in as `mod`s:

| target | suites |
|---|---|
| `cases` | the `tests/cases/**/*.aipl` corpus (own target — 560 tests, filtered constantly) |
| `compiler` | check, codegen, doc_cmd, fmt, highlighting, mono, parser, shims |
| `dogfood` | dogfood_ir, ffi, lexer_dogfood |

Two consequences:

- **Test names are module-qualified.** `format_corpus` is `fmt::format_corpus`;
  `fill_staged_ir` is `dogfood_ir::fill_staged_ir`. Names in `cases` are
  unchanged. Filter one suite with `cargo test --test compiler -- fmt::`.
- **`tests/suites/*.rs` are not auto-discovered** (cargo only discovers
  `tests/*.rs` and `tests/*/main.rs`), so **adding a suite means adding a `mod`
  line** to the relevant target — otherwise it silently never runs, exactly like
  a case with no `#[test]`.

They are `mod`s rather than `include!`s deliberately: splicing into one crate
root collides on duplicate `use` statements (11 of them across these files —
`PathBuf`, `Program`, `HashMap`, …), and each is a hard E0252 that any future
import could reintroduce. `mod` keeps each suite's imports isolated.

Paths inside a moved suite are now one level deeper — anchor fixtures at
`env!("CARGO_MANIFEST_DIR")` rather than writing source-relative
`include_str!("ffi_fixtures/…")`.

## Prefer the cases framework for tests
Default to the `tests/cases/**/*.aipl` framework over Rust unit tests in
`tests/*.rs`. A case file is just real AIPL source plus the expected
`--- stdout ---` / `--- exit code ---` / `--- check --compile ---`, so it doubles as
documentation: a reviewer sees exactly what a user would write and exactly
what they'd get back. Rust unit tests that embed source as escaped string
literals (e.g. `"fn f() { \"\"\"...\"\"\" }"`) and assert on internal AST
shapes are hard to read and hide the user-facing behavior — avoid them for
language features. To check an exact string value from a case, `print` it
(wrap in markers like `"[" + s + "]"` to make whitespace/empty visible) or
compare with `==` and return a distinguishing exit code. Reserve `tests/*.rs`
for things the cases framework genuinely can't express (e.g. asserting on a
parser/loader API directly).

**Adding or deleting a case file needs one extra step — which handoff takes for
you.** Every case gets its own `#[test]`, and `#[test]` is compile-time while
cases are discovered at run time — so the list lives in the checked-in
`tests/support/case_tests.rs`. `cargo handoff` regenerates it when the tree
and the list disagree, so adding or deleting a case is not a reason to run
anything by hand. The command exists for when you want it directly:
`cargo test --test cases -- --ignored fill_case_tests`. You don't have to
remember either way: the `every_case_has_a_test` test fails when the list and the
tree disagree (in either direction) and prints that command. It's a hard failure
precisely because a case with no `#[test]` would otherwise never run.

Note that every `.aipl` under `crates/` is *also* discovered as a case, so
adding a dogfooded source adds a case too — it needs the same `#[test]` entry
any case does, which handoff fills, and a row in the baseline table, which
handoff adds (see "Performance monitoring").

## Documentation attaches by adjacency; a detached block at the top is the file's
A `# ..` block directly above a declaration documents it. **A blank line under a
block detaches it**, and a detached block documents no declaration — so at the
top of a file it documents the *file*:

```
# What this file is for.          ← module docs: `Program::doc`,
                                    `FileIndex::module_doc`
import { print } from builtins;

# Adds two integers.              ← `add`'s docs: no blank line under them
pub fn add(a: i64, b: i64) -> i64 { a + b }
```

One newline is the whole difference, which is why both the parser
(`split_doc_lines` in `grammar_aipl.aipl`) and the formatter (`module_doc` in
`walker.aipl`) read *whitespace only* when they look for it — a `//` comment
written in the gap neither detaches a block nor hides a blank line that does.

- **The top of a file is the only place a block may stand apart.** Anywhere else
  there is nothing for it to document, and it is a compile error rather than a
  block silently ignored.
- **It is the one position an `import` makes impossible to document**, which is
  what lets it sit above the imports, where a reader looks first. A block
  *adjacent* to an `import` is still an error, and the message names the blank
  line as the fix.
- **`aipl check --fix` keeps module docs at the very top**, above the hoisted imports,
  and keeps the blank line under them — the separation is the syntax.
- `aipl doc` prints the block under the file's name; `aipl docs` renders it above
  the declarations, and its first paragraph is the file's one-line summary on the
  index page.

**Every `.aipl` file under `crates/` and `examples/` that had a file-level `//`
header now carries it as module docs instead** — including the builtin sources,
whose header sat under the imports because that was the only place it could go.
A new file describing itself does the same; a `//` comment is for a note about
the code next to it. Adding one moves line numbers, so refill any
`--- check --compile ---`/`--- check --tests ---` sections after.

The docs renderer is not a Markdown one, but it knows the four habits this prose
has: paragraphs, `` `code spans` `` (a run of backticks, so a span can hold one),
`- ` lists, and `**bold**`/`*emphasis*`. Headings, links and tables render as the
characters they are written with.

## Literals over variables
Write the literal where it is used. `let nothing = [];` is the worst case: the literal is shorter
than the name, and the name says nothing the literal did not. `[].f()`, `f(none)` and `Record {}`
at the use read better than a variable standing for them, and a typed empty (`let nothing: i64[] =
[]`) is rarely needed: the context types it.

A variable is right in three cases only:
- its name tells the reader something useful (`let landfall = Identifier { .. }`, `let offset = 100`);
- it substantially improves the formatting, e.g. a value used several times that would otherwise be
  restated at length;
- the test needs the variable to exercise something a literal cannot (a compiler feature that treats a
  bound value differently from the same literal). This case **always** carries a comment saying what
  is being tested and why the variable is necessary.

Unused variables are a lint (`unused_binding`), and `_` is not exempt from it: `#[allow]` is the one
way to squelch a lint, so there is no second spelling. A value kept only for its effect is a statement
(`checked(3)?;`, not `let _ = checked(3)?;`). A binding that has to exist for the test to mean anything
gets a real use rather than `#[allow]` when the test runs code, since a dead-store elimination pass
could drop a binding nothing reads, and then the compiler path the test is for never runs; the
`#[allow]` is for a binding whose only job is to be checked (an `err_*` fixture's `let n: u8 = "hi";`).

## Say why at the use, what at the definition
A comment about **what a function is being used for** goes at the site that uses
it; a comment about **what a function does** goes at its definition. They age
differently: a use is one caller's reason, and it changes (or goes) with that
caller, while the definition has to be true for every caller there will be.

So the reason a guard exists belongs beside the guard — `// Not recursive: the
definition is dropped once its call is inlined, so …` next to
`!f.is_directly_recursive()` — and the definition of `is_directly_recursive`
says what it tests, what it does not (direct recursion only), and how it
decides (by name). At most the definition adds a brief "suitable as a guard
before copying the body somewhere else"; it does not argue the case for any one
caller, and it does not list its callers. A reader at the definition learns what
they may rely on; a reader at the call learns why it is there.

If you find a definition explaining one particular caller's reasoning, move that
to the caller (every caller that has the reason, each in its own words), and
leave the definition describing the function.

## Comments say what the code is, not what it was
A comment describes the code as it stands. It does not narrate the code it
replaced: "this used to refuse X", "no longer needed since …", "any more", "as
before", "has always had this guard", "has since been lifted". A reader of the
file sees only the present; a sentence about the past gives them something to
reconcile with code that no longer has it, and it goes stale the moment the
history it describes stops being the interesting part. Git has the history.

State the present fact instead — "a body with an early exit qualifies when it can
be rewritten into an expression", not "an early exit does not disqualify a body
any more". If nothing is left once the history is gone, the comment had nothing
to say and goes too.

The one thing history may do is explain a present constraint that would
otherwise look arbitrary, and then it is the constraint that is stated, with the
past as its reason ("`mut` is refused here because …"), not the change.

Apply it to the comments you touch, not as a sweep: when an edit puts you in a
comment that narrates the past, rewrite it then.

## Operators must be imported — always as `name as op`
Operators are not ambient, and **none of them has a bare form**. Every operator is
imported by aliasing its named builtin:
`import { equal as ==, less_than as < } from builtins;`. A bare
`import { ==, < }` is a compile error, exactly as `import { + }` is.

Where an operator has more than one semantics the alias is what records the
choice (`wrapping_add as +` vs `saturating_add as +`). Where it has only one, the
alias buys uniformity: an import list shows every operator a file uses in one
shape, so a reader never has to know which operators happen to be ambiguous.

The *named builtin* may also be imported **bare** and called as an ordinary
function — `import { equal }` then `equal(a, b)`, or `a.equal(b)`. That is a
separate thing from importing the operator: the bare name makes the function
available, the alias makes the operator spelling available, and a file may have
either or both. Only the operator has no bare form.

**An operator use is an ordinary call.** The parser builds `a + b` as a call
whose callee is the spelling — `+` — so the loader gates that name against the
file's imports and then maps it through the same view every other call goes
through, landing on the canonical `__builtin_*` impl (or on one of your own
functions, for `import { my_add as + }`). There is no operator node: `ExprKind`
has no `Binop`, and nothing downstream of import resolution can tell an operator
was written. `equal(a, b)` and `a == b` are one program because they are
literally the same call.

That is why every operator has a real `__builtin_*` canonical, including the
single-semantics ones. They used to resolve to the operator spelling itself — a
*marker* rather than a callable name — which forced the loader to lower a bare
`equal(a, b)` back into the primitive node the operator produced, and forced
every pass to carry two shapes for one question. That cost a silent bug:
`aliases_or_unsafe` counted an operand as a read but a call argument as an escape.

Unary `-` is a call like the rest: `-x` is a call on the spelling `-` with one argument, and
the unary builtins (`wrapping_negate`, `saturating_negate`, `float_negate`) are separate from
the binary ones. A file has one `-` name, so it imports either `wrapping_sub as -` or
`wrapping_negate as -`, and writes the other by its builtin's own name (`x.wrapping_negate()`,
`0 - x`). A minus written against a digit is not the operator: the lexer reads `-128` as one
integer token. `BinOp` survives too, but only as an
opcode — the parser's precedence table, and `binop_for_builtin`, which names the
operation behind a canonical. It is deliberately not total: the arithmetic impls
are excluded, because `__builtin_wrapping_add` and `__builtin_saturating_add`
would both answer `Add` and the flavor would be lost.

| operator | import as | operator | import as |
|---|---|---|---|
| `+` | `wrapping_add` / `saturating_add` | `==` | `equal` |
| `-` | `wrapping_sub` / `saturating_sub` (binary), `wrapping_negate` / `saturating_negate` (unary) | `!=` | `not_equal` |
| `*` | `wrapping_mul` | `<` | `less_than` |
| `++` | `wrapping_increment` / `saturating_increment` | `>` | `greater_than` |
| `--` | `wrapping_decrement` / `saturating_decrement` | `<=` | `less_than_or_equal` |
| `/` | `saturating_divide` | `>=` | `greater_than_or_equal` |
| `%` | `saturating_remainder` | `&&` | `logical_and` |
| `!` | `logical_not` | `\|\|` | `logical_or` |

The builtin table (`builtin_table.aipl`, `crates/aipl-codegen/src/`) is where
the compiler declares these: a builtin that provides an operator carries
`operator: some("==")`, and `implementation` when it runs another builtin's
(`wrapping_increment` runs `wrapping_add`'s). Extend it rather than adding a
per-operator special case. The Rust side reads the rows (`operator_builtin`,
`operator_named_forms` in `aipl-syntax`) and the AIPL side asks the table
(`operator_named_forms.aipl`, `is_operator_name`), so a new operator or flavor
is one `BuiltinTag` case and its entry in `BUILTINS` (a `#@{BuiltinTag: BuiltinEntry}`, so a tag with no entry is a compile
error), listed after the flavors a diagnostic should suggest first.

A bare operator import (`import { + }`) is refused by the **parser**, not the
loader: `import_name` in `grammar_aipl.aipl` matches the operator and then
`Refuse`s it, and the message is generated from the AIPL table, so a new
operator or flavor keeps its own diagnostic correct: one named form yields
"import it aliased: `equal as ==`", several yields "pick a semantics, e.g.
`wrapping_add as +` or `saturating_add as +`". Nothing downstream of the parse
ever sees a bare operator in an import list.

The loader gates operator *usage* per file against its imports (unimported →
compile error). So every new `.aipl` (test case, example, embedded compiler
source, and each `--- file:` companion) that uses operators needs the matching
import — and since the import shifts line numbers, refill any
`--- check --compile ---`/`--- check --tests ---` sections. A case's baseline row does *not* need
one: string-literal symbols are content-hashed, so a line shift on its own leaves
`code bytes` alone.

When rewriting imports across the corpus, anchor the match to line start
(`^import {`): `walker.aipl`'s formatter tests hold `"import { == } from
builtins;"` inside *string literals*, and rewriting those corrupts fixtures —
both the input and its expected output.

## Match patterns: name only what you read, and never repeat an arm body
Two rules, and between them no arm should ever have to spell out a payload it
ignores or duplicate another arm's body:

- **`Ctor(..)` matches a case and ignores what it carries.** No binder names, no
  arity to keep in step with the variant. It is deliberately *not* the same as
  the nullary `Ctor`, which asserts the case has no payload and stays an error
  when it does — the two spellings are what tell a reader whether a case carries
  anything, without going to look. `..` on a payload-free case is refused for the
  same reason. Prefer it to `Ctor(_, _)`; reach for `_` per slot only when some
  slots *are* read (`Ctor(x, _)`).
- **Alternatives may bind.** `A | B => body` requires only that every alternative
  binds the same names in the same order, so two cases whose payloads line up
  share one arm: `Between(o, c) | Nested(o, c) => ..`. Mixing is fine —
  `Point | Circle(..)` binds nothing either way. What is refused is alternatives
  that disagree (`some(v) | none`), which would leave `v` unbound in one branch.

So a `match` with two identical arm bodies is a `match` with one arm missing a
`|`. The exception is width: a 16-way alternation runs past 100 columns and the
formatter then breaks it one-per-line — back to the arms it replaced — so
`is_operator_name.aipl` and `walker.aipl`'s `fmt_kind` group *by meaning* across
a few lines on purpose.

Grouping is source-level only: each alternative becomes its own `MatchArm` in the
parser, and `Ctor(..)` expands to one `_` binder per slot in monomorphization
(the first pass that knows the case's arity). Every pass downstream —
exhaustiveness, codegen, the lints — only ever sees one pattern per arm with its
binders named.

## A construct is either a statement or an expression, never both
`match`, `if`, `if let` and `shim` all hold brace-delimited blocks (statements,
then an optional trailing expression that is the block's value), and all four
obey one rule: **an expression may not also mutate.** Which kind a construct is
comes from where it sits — its value used, or discarded — and each kind carries
the complementary obligation, so nothing satisfies both:

| kind | obligation |
|---|---|
| statement (value discarded — i.e. ends in `;`) | may assign freely |
| expression (value used) | no block may assign to a binding declared **outside** the construct |

So one run for effect is written with the semicolon that discards its value:
`match (x) { .. };`, `if (c) { .. };`, `shim clock { .. } { .. };`. The point is
that `let v = match (..) {..}` tells you the whole effect: it computed `v`.
Anything that also mutates is spelled as a statement, where a reader expects
effects. There is no bare block expression — `let x = { set y = a; b }` is a
*parse* error — so these four forms are the whole surface the rule has to cover.

`match` carries a second obligation on top, because its arms also announce which
kind it is: arms that produce nothing make it a statement, which must then sit
where its value is discarded, and arms that produce a value make it an
expression, whose value must then be used. `if` and `shim` read their kind from
their position alone.

"Outside" is the operative word: a block may declare and drive its own `mut`
freely (that's how a block computes its value), and an `if let` branch may assign
to the pattern's own binders — they are declared *by* the branch. Only a `set`
reaching a binding declared outside the construct is rejected, and it is rejected
wherever in the block it sits: a *statement* `match`/`if` nested inside an
expression block is a fine *kind* (it isn't required to produce a value), but a
`set` inside it still can't reach past the enclosing expression.

The rule lives in `no_outer_assign` (`crates/aipl-mono/src/typing.rs`), reached
from each of the four forms once its position is known to be `Pos::Value`; add a
new block-holding form to `ValueForm` beside it rather than letting it default to
unrestricted.

## Struct spread — `T { ..base, field: value }`
Every field not given explicitly comes from `base`. Prefer it to restating
fields, and especially to the functional-update longhand:

```
fn advance(self: W, end: u64) -> W {     fn advance(self: W, end: u64) -> W {
    mut w = self;                   →        W { ..self, pos: self.pos + 1, last_end: end }
    set w.pos++;                         }
    set w.last_end = end;
    w
}
```

Rules worth knowing before reaching for it:

- **The spread comes first, and there may be only one.** A trailing spread reads
  as "and the rest from base"; a leading one as "start from base, then override".
  Only the unambiguous order is accepted.
- **It earns its keep on wide structs.** Copying one field of two (`WDoc { ..v,
  doc: X }`) saves nothing and *loses* information — the explicit `w: v.w` says
  which field came from where. Use it where it replaces several reads.
- **A full copy is not a spread.** `T { ..x }` where every field comes from `x`
  is just `x`.
- **The operand is evaluated once**, so a call is safe as a base — the expansion
  mentions it per field, so the loader binds it to a synthetic `let` first.
- **The operand must be the same struct.** `FmtError { ..e }` where `e` is a
  `LexError` is rejected even though the fields line up: the shapes agreeing is a
  coincidence, not a contract, and a spread crossing between them would silently
  change meaning the moment either struct gained or renamed a field. Converting
  between two struct types stays spelled out field by field.
  (Enforced by the type annotation on the binding the desugaring introduces —
  which is why a *generic* target can't be pinned: `Box` names a template, not a
  type. Its field types are still checked against the instance, so a mismatched
  instance is caught; a different struct sharing the field names is not.)
- It works in the fn-body shorthand too — `fn f(w: W) -> W { ..w, pos: 1 }` —
  where the function's own braces are the literal's. Don't add a second pair
  (`{ { ..w } }` is a block holding a struct literal, and the type name is then
  needed).

## Authoring a lint: the hit's span must be one line that survives `aipl check --fix`
**One lint, one file.** Each lint is AIPL: `crates/aipl-codegen/src/lint/<name>.aipl`,
named after the lint function it holds (plus that lint's own private helpers), so
a fuzzy file search on the name in a diagnostic lands on its implementation.
`lint.aipl` runs them all with the parse, and `lint/squelch.aipl` applies the
`#[allow]` squelching to what they return. Adding a lint is a new file, a line in
`lint.aipl`, and an entry in `DOGFOOD_SOURCE_FILES` — the add-lint skill is the recipe.

`#[allow]` is line-scoped — it squelches hits whose span *starts* on the marker's
line. So a lint whose span covers a multi-line construct can never be squelched:
the only line able to carry the marker is the construct's first, and `aipl check --fix`
relocates a marker written there (e.g. inside a `match (..) {` header) onto its
own line, where it squelches nothing.

Point the hit at a single-line sub-expression that identifies the shape — for
`match_is_some_and`, the `none => false` arm rather than the whole `match`. Then
verify by squelching it somewhere real and re-running `aipl check --fix`.

This matters more than it sounds: an AIPL-implemented builtin
(`crates/aipl-mono/src/builtin_*.aipl`) is loaded as a file of every program that
reaches it, so an unsquelchable lint that fires on one is a compile error in all
of those programs. One such lint took out 66 cases at once.

## Two literal gotchas when building strings

- **A text scalar renders bare at the top level, quoted when nested.**
  `to_str(v)` is exactly what `` `{v}` `` interpolates: a `char` renders `x` and
  a `str` renders its text, with no quotes. Only a char or str *nested* in a
  rendered array, struct or optional keeps its literal form (`['a', 'b']`,
  `some("s")`), where the quotes tell it apart from the structure around it.
  Note `s[i]` is a `char?`, not a `char`, so it renders `some('x')`. Indexing
  a `str`'s bytes for text still wants the one-byte **slice** `s[i..i + 1]`.
- **A `"""` block is raw *and* dedented.** No escape processing, and the common
  leading indent is stripped — so on a single-line block a leading space is
  removed while a trailing one is kept (`""" x """` is `"x "`). It is the right
  form for text that *contains* backslashes or quotes (JSON, regexes, expected
  compiler output); it is the wrong form when the exact leading whitespace
  matters, where an ordinary escaped literal is predictable.

## Debugging a program: `trace(expr)`, and removing it before handoff
`trace(expr)` prints `./path/to/file.aipl:12 expr = value` and evaluates to `expr`,
so it wraps a subexpression without restructuring anything around it
(`trace(w) * trace(h)`). It needs no import and declares no effect — it is the
only call that prints without one — which is what makes it reachable the moment
you want it.

**`aipl check` and `aipl build` both fail on any file that still calls it, or
that imports one that does.** `check` reports it after the tests run, so a trace a
test hit has printed before the diagnostic appears; `build` reports it before
writing the executable, and after the compile, so a program broken for a real
reason hears about that instead. `aipl run` allows it — watching a program run is
what `trace` is for.

So a trace is fine in the dev loop and is never a thing to leave behind:
`cargo handoff` will not go green while one remains, and that is the gate working,
not a problem to route around.

Two consequences worth knowing:

- **The name is reserved**, exactly as `assert` is. A function, constant or
  imported name spelled either is a compile error, because the call is rewritten
  before any name could shadow it — see the next section.
- **A trace may be optimized away.** Carrying no effect means code sinking can
  drop one into a branch that isn't taken. That is accepted by design — if a
  trace doesn't print, move it rather than treating it as a compiler bug.

## `assert` and `trace` are one mechanism (`bake.aipl`)
Both are **reserved one-argument calls**: a name the language keeps for itself,
rewritten in place into an intrinsic carrying the argument's source location as a
baked string. They are one pass, `crates/aipl-codegen/src/bake.aipl`, run after the
lints (which read what the author wrote) and after desugaring, by the parser entry
`parse_and_bake(src, label)`. The one asymmetry is deliberate and is each feature's
point: `trace` is honoured in every body, `assert` only in test code. A file that
binds either name to a function, constant or import is refused by the
`reserved_names_not_bound` lint, and a call with other than one argument by
`reserved_call_arity`; neither can be kept with an `#[allow]`
(`squelchable: false`).

**The loader passes the file's name** because a location names a file, and the
source text alone does not say which one: the loader is the first place that holds
a source and its path together (`location_label` in `aipl-loader`'s `bake.rs`).
Locations read `./sub/lib.aipl:13 answer() == 42`. The line and text come from
**one** dogfooded formatter, `source_loc` (`crates/aipl-codegen/src/source_loc.aipl`).
The refusal half of `trace` is `aipl_syntax::trace_diagnostics`, which takes the
command doing the refusing so `check` and `build` each name themselves.

**Renaming or re-arity-ing a hook like this one costs a bootstrap round.**
Regenerating the artifact parses the compiler's own sources, so an entry the Rust
side calls has to exist in the *live* artifact before anything switches to it
(`fill_staged_ir` fails with `no callable fn "<name>"` otherwise): add the entry,
hand off, then change the caller.

## Every effect is shimmable
A `shim <effect> { op = f, .. } { body }` stands in for every operation of an
effect, so a program that prints, reads files, reads stdin, runs a program or
reads the clock can be run against stand-ins. **A new effect is not finished until
it can be shimmed**: list its operations in `SHIMMABLE_EFFECTS`
(`crates/aipl-syntax/src/lib.rs`), bump `SHIM_SLOT_COUNT` and both runtimes'
`SHIM_SLOTS` arrays (JIT in `aipl-codegen`, AOT in `aipl_runtime.rs`), and add it
to `tests/cases/effects/shim_effects.aipl`. `shims::every_effect_is_shimmable`
fails otherwise. Only the compiler's own `INTERNAL_EFFECTS` (`measure`) are exempt.

An effect may also have **no default implementation** (`SHIM_ONLY_EFFECTS`; today
`random`). `main` cannot declare it and test bodies don't get it, so the only way
to discharge it is a shim, and the real operation is an abort that the checker
keeps unreachable. Where the shim needs state a function cannot hold (a
generator), it is a *provider* — `shim random seeded_with_int(n) { .. }` — which
the parser lowers (`provider_shim_expr` in `grammar_aipl.aipl`) to an ordinary
shim of a runtime entry point plus a seeding call as the body's first step; the
state is saved and restored with the shim's slot (the `Shim` arm in codegen).

A binding can be a closure — `shim prints { print = |text| { set seen.push(text); } } { .. }` —
which reads what it captures and may `set` captured `mut` variables: the shim writes them back
when it ends, so a stand-in can record its calls or step through a script (see
`tests/cases/effects/shim_closures.aipl`). It is lowered in `aipl-mono/src/shim_closures.rs`:
each captured variable lives in a cell (a constant-style runtime slot) for the shim's extent, and
the closure becomes an ordinary function reading and writing its cells. Because the closure holds
a variable it sets until the shim ends, the shim's body may not use it, and such a shim is a
statement. A cell belongs to its shim site, so a function whose closure shim is re-entered while
active (recursion through the shim's own body) shares the cells between the activations.

Nothing else is per-effect: `compile_call_expr` routes any call to a listed
operation through its slot, whatever the signature, so a new operation needs no
codegen of its own. Two things a shim author must know. A shim stays installed
while it runs, so a shim for `print` that calls `print` reaches itself; and a
shim function counts as address-taken (`inspect_only_params`), so its heap
parameters follow the retained protocol like any function value's.

## Predicate methods (`is_*` functions)
Boolean predicates should be written as methods on their receiver, not
free functions — `c.is_digit()` reads more naturally than `is_digit(c)`.
Spell them as `fn is_name(self: T) -> bool`. When calling, use the method
syntax: `my_var.is_digit()` (or the equivalent function form `is_digit(my_var)`,
but prefer the method). This applies to all predicate functions, not just
compiler internals.

## AIPL functions used in the compiler must be well-tested
The compiler dogfoods AIPL via the FFI: some `.aipl` files under `crates/*/src/`
are JIT-compiled and called during compilation (e.g.
`crates/aipl-codegen/src/add.aipl`). Every such function must be well-tested —
attach `.test({ assert(...) })` blocks covering its real behavior (including the
shapes the compiler actually calls it with). Two tests enforce it, and the split
matters because one of them used to do both and cost two minutes:

- **That the blocks exist** is `compiler_aipl_files_are_tested` (`tests/ffi.rs`),
  which discovers every `.aipl` under `crates/` and requires each to carry a
  `.test` block. Nothing else checks that, and it is pure file reads.
- **That they pass** is the per-case run. Every `.aipl` under `crates/` is
  already discovered as a case, and a case whose source holds `.test` spawns
  `aipl check` on that file and requires success — so a failing compiler-FFI
  function fails its own named case (`cases_aipl_codegen_src_<file>`) in under a
  second, rather than somewhere inside a whole-directory batch.

So don't re-add an `aipl check crates` to the suite: it re-ran all of them
serially for an answer the cases had already given. By hand it is still the
quickest way to check the whole directory at once — `cargo run -q -- check
crates`, or one file with `cargo run -q -- check <file.aipl>`.

## No native fallbacks for dogfooded functions
A dogfooded AIPL function is the **single source of truth** — never write a
native (Rust) reimplementation of its logic as a fallback for when the engine
isn't available. If the dogfooded engine can't be reached (e.g. its hook isn't
installed, or the checked-in IR fails to load), **fail loudly** (panic) rather
than silently substituting a Rust version. The parser reaches the dogfooded
`process_raw_string` / `parse_test_section_header` through installable hooks with
no fallback, so any in-process parse must `install_parser_hooks()` first — tests
that parse directly do this (e.g. via a `parse` wrapper or in `setup_cases`).
Keeping one implementation avoids the two drifting apart and keeps the AIPL
genuinely exercised. The parser itself is the largest of these: `parse` in
`aipl-parser` is a hook onto the dogfooded `aipl_parse_file`
(`grammar_aipl.aipl`), and the crate holds no grammar of its own.

## Multiple runtime representations: classify + `match`, don't `is_*`
A single source type can have several runtime representations chosen by context
(the first is `str`: inline / heap / view / concat — see the "Representation
dispatch" sections in `crates/aipl-codegen/src/lib.rs` and the linker runtime,
kept byte-for-byte identical). When a runtime helper branches on *which*
representation a value is, classify it once into the representation `enum` (e.g.
`str_repr(v) -> StrRepr`) and **`match`** on it — do **not** chain ad-hoc
`is_inline()`/`is_view()`/`is_concat()` boolean checks. The `match` is
exhaustive, so adding a representation makes the compiler flag every dispatch
site that doesn't yet handle it, instead of silently falling through to a
heap/`else` arm. Spell variants out (group with `|`, e.g. `Null | Heap`) rather
than using a bare `_`, so a new representation still forces a decision at each
site. Reserve a plain `is_*`/`matches!` boolean only where a `match` genuinely
doesn't fit and the advantage is clear. This pattern is meant to generalize to
future multi-representation types, not just `str`.

**A test that wants a particular representation asks for it by name.** `heap_str`,
`rope_str` and `inline_str` each return their content in one representation, and
they are the only correct way to pin one — an operation chosen for another reason is
*not* a way to obtain a rope: constant folding once joined two literals and voided
twenty-eight cases that relied on exactly that, all of them still green, since only
the representation changed.
`tests/cases/strings/named_representations.aipl` is the worked example, and
DESIGN_PRINCIPLES.md's "Just say what you want" is why the family exists.

## Where `main` may appear
A test does not need a `main`: behavior is pinned by `.test` blocks (asserts), and a
function that only printed out of convenience returns its value instead. Printing that
*is* the behavior is captured inline with a `shim prints` in a top-level `test({ .. })`.
`fn main` belongs only to (a) real programs (`projects/`, `examples/`), (b) tests of the
real implementation of an effect (stdin, terminal, process, real clock, real files), and
(c) the entry-point mechanics (`exit code`, `cli`, `stderr`, `file:`, `expect file:`), and
cases that pin a whole program's `report`. A void `main` (`fn main() { .. }`), not
`-> i64 { ..; 0 }`, unless the return value is the point. A case with no `main` links
no production executable, which is most of why the suite is fast.

## Fanout updates from test failures
When a language change forces fixture/example edits across many files, don't
grep-and-patch them up-front. Make the language change first, then let the
final-pass `cargo test` enumerate the failing fixtures — the failure list is
authoritative (catches files the grep would miss and skips ones it would
falsely match). Update fixtures from that list, then re-run.

The same goes for *estimating* a change's blast radius: the best way to learn
how many tests a change impacts is to make the change and run the suite, not to
scan every test ahead of time. A grep over fixtures consistently over- or
under-counts (e.g. a token may appear in `--- stdout ---` or source, not the
assertion that actually breaks), so don't bother — just implement, run, and read
the failure list.

## Staged IR workflow for dogfood IR changes

Any change that affects how the compiler generates Cranelift IR (new builtins,
type layout changes, codegen restructuring, etc.) also invalidates the checked-in
dogfood artifact.

**What is checked in is the compiled object.** `crates/aipl-codegen/src/dogfood.o`
(~7 MB) is the artifact, beside `dogfood.manifest` — the `;`-comment header the
runtime marshals against, carrying a `; source-fingerprint` line naming the IR it
was built from. The IR itself is a working-tree intermediate: it is generated,
staged and validated, then compiled and discarded, so 40 MB of generated text no
longer lands in every revision. `checked_in_ir_is_current` regenerates the IR in
memory and compares fingerprints; a `.clif` in `crates/aipl-codegen/src/` is
gitignored. Use the staged IR workflow instead of calling `fill_dogfood_ir`
directly — it lets you validate candidate IR before it becomes the live IR the
compiler runs on.

> **`cargo handoff` already runs this entire flow**, in its correct place
> in the sequence: *after* the corpus is formatted (the sources settled) and *after* a
> discovery run has shown the IR is actually stale. Adding a dogfooded `.aipl`
> or changing codegen is **not** a reason to run the steps below by hand — just
> hand off. Reach for them only to localize a failure handoff already reported,
> or to inspect a candidate artifact on purpose. Driving them yourself ahead of
> a handoff is how you stage IR from unformatted source and then validate an
> artifact that is stale before you finish.

**The one case handoff genuinely cannot bootstrap: a change to the language's
own syntax.** Both of the compiler's syntax descriptions are dogfooded AIPL
compiled into the checked-in `dogfood.clif` — the **parser**
(`grammar_aipl.aipl`, the grammar as data, run by `builtin_parse.aipl`) and the
**formatter** (`walker.aipl`, a hand-written token walker, driven by
`format_source.aipl`) — and the compiler that regenerates the artifact is
running the *checked-in* one. So a source written in a syntax form the
checked-in parser does not know cannot be parsed to regenerate anything, and a
source the checked-in formatter does not know is what `aipl check --fix` (handoff's
step 1, before any regeneration) chokes on or, worse, silently rewrites into
something that means something else — a struct spread `T { ..base, x: 1 }`
became `T { .., base, x: 1 }` before the walker knew the form. Adding a syntax
form means teaching both.

**The procedure, in the only order that works:**

1. Add the form to `grammar_aipl.aipl` — the rule *and* its lowering — and
   teach `walker.aipl` to lay it out, writing both files in syntax the
   checked-in parser already knows. Their own `.test` blocks can use the new
   form: they run in-engine, not through the artifact.
2. Hand off. The staged flow regenerates `dogfood.clif` with the new parser and
   walker in it, and the corpus (which does not use the form yet) validates
   it. Confirm the new form round-trips through `aipl check --fix` before trusting a
   formatted corpus.
3. Only now write the form anywhere else — including in those two files.

Skip step 2 and the symptom is a parse error, from the checked-in parser, on
`grammar_aipl.aipl` itself, or the `aipl check --fix` failure or silent rewrite above.
If you find the formatter already stranded — the corpus is written in a form
only the staged artifact knows — the escape is: `fill_staged_ir`; format the
corpus with the staged formatter
(`AIPL_DOGFOOD_IR=<abs>/dogfood.clif.staged cargo test --test compiler --
--ignored fmt::format_corpus`); `fill_staged_ir` **again**, since formatting
rewrote the sources the artifact is generated from; validate + promote as
below; then hand off normally for the refills. The same escape applies when
the formatter's *FFI surface* changes — a renamed or new entry the checked-in
artifact doesn't export — since `aipl check --fix` then has nothing to call until the
artifact is regenerated.

**The escape above assumes `fill_staged_ir` can still parse the compiler's own
sources. When it can't, swap the offending literals out first.** Tightening what
the *lexer* accepts strands you harder: regenerating the artifact means parsing
`crates/**/*.aipl` with the checked-in one, so any source written in a form the
new rule rejects — but the old artifact produced — stops the regeneration that
would fix it. `fill_staged_ir` fails with a parse error in a compiler source
rather than in your test.

The way out is to make those sources parse under the *old* artifact for one
round trip:

1. Rewrite each offending literal into an equivalent the old artifact accepts (a
   raw ```` ```..\"..``` ```` becomes a cooked `` `..\\"..` ``: same value,
   escapes the old rule allows). Keep the list — you are putting them back.
2. `fill_staged_ir` → `validate_staged_ir` → `promote_staged_ir`. The live
   artifact now has the new rule.
3. Restore the originals, then regenerate again — the sources changed, so the
   artifact must too.
4. Hand off.

**Do not run `aipl check --fix` while the swaps are in place.** `requote` respells a
literal into whichever delimiter needs fewer escapes, so it turns the cooked form
straight back into the raw one the old lexer refuses — and the formatter then
reports unlexable output, which reads like a formatter bug rather than the
bootstrap it is. Formatting waits until step 3.

This is not a licence to hand-drive generally: it announces itself as a hard
failure in the parser or in `aipl check --fix`, and it's the only ordering the gate
can't express.

The steps, for those cases:

1. **Generate staged IR** — compiles each `.aipl` source with the new frontend
   and writes `dogfood.clif.staged` next to the live `dogfood.clif`:
   `cargo test --test dogfood -- --ignored dogfood_ir::fill_staged_ir`

2. **Entry-level pre-check (fast)** — loads `dogfood.clif.staged` and calls its
   entry functions with known inputs; confirms the IR links and each entry
   computes correctly. This does *not* run the compiler on the staged IR — it's
   just the quick gate before the corpus run:
   `cargo test --test dogfood -- --ignored dogfood_ir::validate_staged_ir`

3. **Validate by running the corpus against the staged IR, not by reading the
   diff** — the real check is running the whole suite with the compiler itself
   linking the staged file, via the `AIPL_DOGFOOD_IR` env var (which points the
   engine at an alternate `.clif` instead of the baked-in one), so every parse
   in the corpus — including the compiler parsing its own source — exercises
   the candidate. The first process to need the file compiles it once, the way
   promotion does, into a shared library beside it
   (`dogfood.clif.staged.<size>-<mtime>.dylib`); every other process loads that
   (0.16s and ~20 MB, against 3.9s and ~750 MB for a JIT of the text in each):
   `AIPL_DOGFOOD_IR=<abs>/dogfood.clif.staged cargo test`
   The path **must be absolute** — the cases harness spawns the compiler as a
   subprocess whose CWD isn't the repo root, so a relative path won't resolve
   there. (The `fill_staged_ir` / `validate_staged_ir` messages print the exact
   command with the absolute path filled in.) Under this env var
   `no_staged_ir_pending` is suppressed and `checked_in_ir_is_current` compares
   source against the staged file, so a good candidate is a clean green run.
   Manual review of the `.staged` vs live diff is only worthwhile when this run
   *fails* — then diff to localize, paying attention to the **parser-hook
   engines** (`process_raw_string`, `parse_test_section_header`,
   `strip_test_sections`, `find_trailing_whitespace`, `lex_aipl`), which are
   active during every parse of the compiler's own source.

4. **Promote staged → live** — validates again, copies `*.clif.staged` →
   `*.clif`, deletes the staged files, then fails intentionally so you review
   the final diff before committing:
   `cargo test --test dogfood -- --ignored dogfood_ir::promote_staged_ir`

5. **Run full suite**: `cargo test`

**Invariant**: a plain `cargo test` always fails while any `*.clif.staged` file
exists (the `no_staged_ir_pending` test in `tests/dogfood_ir.rs`) — so the
transition is never silently left half-done. The only exception is the step-3
validation run, where `AIPL_DOGFOOD_IR` is set and that check is deliberately
suppressed. To abort a staged workflow, delete the `*.clif.staged` files from
`crates/aipl-codegen/src/` (the `*.clif.staged.*` files beside them are the
library built from one and its lock; they are gitignored, and the next
`fill_staged_ir` removes whatever it finds).

`fill_dogfood_ir` (writes directly to live) is still available for obviously-safe
regenerations (e.g. a source comment changed the artifact with no logic change),
but prefer the staged workflow for any change that touches IR generation logic.

## Authoring error-case fixtures
Never hand-write the expected error block in a `tests/cases/` error fixture.
The expected text must match the compiler's `Error::render` byte-for-byte —
caret columns, and even a trailing space on an empty source line — so
transcribing it by hand is error-prone. Instead write a `--- check --compile ---`
section (any body is fine) and run the `fill_expected` helper, scoped to the
fixture with `AIPL_CASE`:
`AIPL_CASE='structs/err_foo' cargo test --test cases -- --ignored fill_expected`.
The harness writes the actual rendered error back into the fixture (and fails
that run intentionally); review it, then re-run normally to confirm it passes.
This also avoids a rendering mismatch: the harness renders against
`spec.source` (trailing newlines stripped), which differs from `aipl run
<file>` for EOF-positioned errors.
