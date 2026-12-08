# Less repeated work in lowering the compiler closure

## Context

`aipl check` on one of the ~200 compiler-source files under `crates/` costs ~24s of CPU on a quiet
machine and 2-3 GB, and those files are ~90% of the corpus's cost. Every one of them imports the same
~670-function closure of the compiler's own sources (a lint file's tests call the whole front end), so
every one lowers it again.

Measured with three lint files in one process (`--jobs 1`), on a machine with nothing else running:

- **Machine code is already shared.** The process-wide cache (`object_cache.rs`) hits for nearly every
  function of the second file on, so Cranelift is close to free once warm.
- **Lowering is ~6.5s of a warm file's ~24s** (`lowered` in `aipl-codegen/src/lib.rs`: once per file
  for the test driver, plus ~0.8s for the original program). Loading (`load_program`: parsing and
  baking each source) is ~4s. Timings taken while anything else was running were up to twice these,
  which made lowering look like 60% of a file.
- **Two lint files differ in under 1% of their functions** after lowering (names and bodies identical
  for 740 of 748 pre-mono and 665 of 674 post-mono functions); `rewrite`, `load_files` and `walker`
  share 51-73% of their bytes with a lint file, and each of the five files finds 76-99% of its
  optimizer inputs already seen in the other four. So nearly all of the work is done again.
- **Names do not depend on load order.** A function outside the root file is named `__m<id>__name`,
  `id` being a 40-bit hash of its file's path below the project root (a builtin's, of its file's
  name), and `FileSource::id` finds the file. Two programs that load a file give everything in it
  the same names, so a function's name and body can be compared across programs.
- **The optimizer is nearly a function of its input**: among functions whose input is identical in two
  programs, the output is identical for all but ~1% (0 of 728 for two lint files).

## What a memo of the body-local passes did

The pass manager's contract says the body-local passes (folding, fusion, sinking, binding
substitution, known-constructor elimination) read nothing outside the body they rewrite. A
process-wide memo of them, keyed by 128 bits of the body's hash (spans included), the parameter names,
the effect sets as far as the body consults them, and the pass, hit 83% of the time (39,000 hits to
8,000 misses over three files) and saved ~0.5s of the 6.5s of lowering: three files took 72.2s with
it and 73.4s without. It was removed.

The profile says why. What lowering spends its time on is not the passes' logic but **copying and
freeing whole programs**: every pass helper (`map_bodies`, `map_pinned_bodies`, and the passes with
loops of their own) clones every function of the program to hand back a new one; the manager then
compares old and new bodies function by function to find what moved (`rewritten_functions`, ~0.26s);
`count_uses` walks every body again; and the old program is freed tree by tree (the drop of `TExpr`
is the largest single entry). `move_last_uses_post_mono` alone is ~1.3s of clone-heavy re-marking,
and `inline_single_use` recounts uses and binders on each of its five runs.

## Committed decisions

- Sharing is of results, keyed by exactly what a result depends on, and a hit and a miss must give
  equal programs, tested by running both. A key that leaves something out makes handoff green on a
  broken compiler, so it may miss but may not conflate.
- Cheap structural work first: stop copying and freeing what a pass did not change, and measure again
  before building any cache on top.

## Open questions

- Whether sharing bodies (`Arc`) is enough, or the passes' own recomputation (use counts, binder
  collection, `references_name`) has to be incremental as well.
- Whether, once copying is cheap, a memo of the body-local passes (key: body, parameter names, the
  effect sets it consults, the pass) is worth its memory.

## Stages

### 3. Recomputation inside the passes

Function bodies are shared (`Arc`), a pass helper keeps the original body when a rewrite changed
nothing, and the manager finds what moved by pointer first; that and making last-use marking edit in
place instead of cloning each subtree took lowering from ~6.5s to ~5.1s per warm file. What is left
in lowering (profile, inclusive): `TExpr` tree walks and drops, `count_uses`, `sink`,
`known_constructor_elimination`, `references_name`, the variant passes' rebuilds, `pin_behind`.

- [ ] `inline_single_use` (and its post-mono twin) keep use counts and binders across runs instead of
      recounting.
- [ ] A rewrite reports whether it changed anything, so `edit_shared` stops cloning and comparing
      every covered body.
- [ ] Measure again.

### 4. A shared result store

Only if stages 2 and 3 leave lowering a meaningful share of a warm file: memoize what is still
recomputed, with a key per pass that names what the pass reads.

- [ ] A key per pass and a test that a cold and a warm lowering of the same program are equal.

## Watch

- A shared body is edited only through `Arc::make_mut` or `edit_shared`.
- Anything a pass reads besides its own body (the effect sets, callee bodies for the inliners, struct
  declarations for last-use marking) is part of its key if it is memoized.

## Done when

Lowering is a small share of a warm file (it is ~5s of ~24s now, so even free it is a fifth): when
stages 3 and 4 leave it there, look at what else a warm file spends (loading ~4s, the original
program's own lowering ~0.8s, running tests) under a new plan, and delete this one.
