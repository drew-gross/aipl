# Sharing the lowering of the compiler closure across a check batch

## Context

`aipl check` on one of the ~200 compiler-source files under `crates/` costs 35-45s of CPU and
2-3 GB, and those files are ~90% of the corpus's cost. Every one of them imports the same
~670-function closure of the compiler's own sources, and every one lowers it again.

Measured on `lint/insert_loop_to_dict.aipl` (a sampling profile, then three files in one process with
`--jobs 1`):

- **Machine code is already shared.** The process-wide cache (`object_cache.rs`) hits for nearly every
  function of the second file on (3,770 hits against 1,465 misses over three files), so Cranelift is
  close to free on a warm batch. With a cold cache it is the largest part (the JIT build and the
  instrumented object build each compile the program, and instrumented IR differs from the JIT's,
  so those two never share).
- **A warm file's time is ~60% lowering and ~30% loading.** Lowering (`lowered` in
  `aipl-codegen/src/lib.rs`: `frontend`/`pin_behind`, the pre-mono passes, `monomorphize`, the
  post-mono passes, `move_last_uses_post_mono`) is ~11s for the 674-function driver program: the
  pre-mono optimizer ~4.4s, the post-mono optimizer ~2.9s, `frontend` ~1.4s, last-use marking ~1.5s.
  Loading (`load_program`: parsing and baking each source) is ~5.9s, of which `parse_and_bake` ~3.4s.
- **One program is lowered once per file, not more.** `lowered` keeps the last two lowered programs,
  and a `check` lowers three: the synthesized test driver (the big one), the original program (~1s) and
  a repeat that hits. Nothing is repeated within a file.

What differs between two files of the batch is the file itself and the test driver that calls its
tests. The closure they import is the same functions with the same bodies, so what the lowering
concludes about them is the same wherever no client of the closure changes the answer. Today every
answer is recomputed because each pass is whole-program and takes the program as its input.

## What the programs of two files share

Five compiler-source files were checked (`--tests`) with each pass timed and every function's body
hashed before and after the pass managers, then compared with the load-order module prefix
(`__m25__`) normalised away. A lint file's program is the whole compiler front end, because its
tests call `lint_with_messages`; the files differ in which part they reach.

- **Lowering is ~10.5s of a lint file**: `frontend` 1.6s, pre-mono passes 4.2s (`inline_single_use`
  alone 1.7s), `monomorphize` 0.2s, post-mono passes 3.2s (`sink_bindings`, `inline_small`,
  `eliminate_known_constructors` ~0.6-0.7s each), `move_last_uses_post_mono` 1.3s. The other files
  cost 8-15s.
- **Two lint files differ in under 1% of their functions** (740 of 748 optimized pre-mono functions
  identical, 665 of 674 post-mono, 98% by size). Against a lint file, `rewrite` shares 73%, `load_files`
  51% and `walker` 60% of the optimized pre-mono bytes; against the union of the other four files each
  of the five finds 76-99% of its optimizer inputs already seen (by size).
- **The optimizer is a function of its input, nearly.** Among functions whose input is identical in two
  programs, the output is identical for all but ~1% (0 of 728 for two lint files; 5-6 of ~690 pre-mono
  and 15-24 of ~620 post-mono against the other files). A function that survives in one program and not
  the other is `remove_unreachable`, which is whole-program by design.
- **Names do not depend on load order.** A function outside the root file is named `__m<id>__name`,
  `id` being a 40-bit hash of its file's path below the project root (a builtin's, of its file's name),
  and `FileSource::id` finds the file. Two programs that load a file give everything in it the same
  names, so a function's name and body can be compared across programs: two lint files' unnormalised
  optimizer inputs and outputs are 99-100% identical.

## What decides whether a result can be shared

A lowered function can be reused by another program only when nothing outside its own dependencies can
have changed the result:

- `pin_behind` pins each function independently.
- `inline_single_use_pinned` and its post-mono twin choose by use count across the program, but
  `is_single_use_candidate` excludes `pub` functions and a private function is callable only from its
  own file, so the choice for a function of the closure depends on the closure.
- `inline_small` copies a callee into each caller: a caller's result depends on its callees' bodies.
- Monomorphization is where a client enters: a generic function is instantiated with the client's type
  arguments and a higher-order one specialized for the client's lambda. An instance with no
  client-chosen argument is the same in every program.
- The effectful set and `entry_set` are inputs to several passes.

## Committed decisions

- Sharing is of **results**, keyed by the **exact inputs the result depends on**, and computing when the
  key is absent. A hit and a miss must produce the same program: tested by running both and comparing.
  A wrong key makes handoff go green on a broken compiler, so the key may miss but may not conflate.
- The mechanism is a **per-function memo**, not a library snapshot: the optimizer is a function of its
  input to ~1%, the passes already work on a set of functions (`Pass::scoped`), and a snapshot would
  change what every client inlines.
- A function is keyed by its content and the content of what its result depends on (callees it may
  inline, the effectful set, the pass list).
- Baseline rows may move for cases that import the closure; the rows are reviewed in the diff.

## Open questions

- **Which passes can be memoized per function, and on what digest?** The ~1% that differ on identical
  input says some pass reads something beyond the function (callee bodies, use counts); stage 2 finds
  each.
- **Where the store lives.** Process-wide like `object_cache` (lost between runs) or on disk (needs a
  compiler fingerprint that can be trusted).
- **How `remove_unreachable` and the use counts compose with the memo.** They stay whole-program and
  run on the memoized results.

## Stages

Take them in order; each ends at a green `cargo handoff`.

### 2. The key

- [ ] For each optimizer pass, say in its doc comment what it reads besides the function it rewrites
      and expose it as one digest; find the cause of each output that differs on identical input.
- [ ] A test per pass that two programs agreeing on a function and its digest give the same result.

### 3. The store

- [ ] A thread-safe store of optimized functions keyed by (pass list, function content, digest),
      bounded like `object_cache`, with `AIPL_CACHE_STATS` reporting its hits and a switch to turn it
      off.
- [ ] A test that a program lowered with the store warm and with it cold are equal.

### 4. Use it

- [ ] The pass manager takes a function's result from the store and runs a pass only on what is not
      in it; the same three-file `--jobs 1` run is the measurement, the goal being a warm file's
      ~10.5s of lowering falling to a small fraction.

## Watch

- Instances created by a client (generic, higher-order, lifted lambdas) can have the same name in two
  programs with different bodies; a key that is the name alone conflates them.
- `effectful_fns` and the entry set are program-wide; a function's result may depend on them.
- Anything that changes what a pass does (a new pass, a flag) must change the digest, or the store
  serves stale results within one process only when the run mixes them, so the digest includes the
  compiler's own pass list.

## Done when

A batch `aipl check` of the files under `crates/aipl-codegen/src/lint/` is measurably faster than
today's per-file cost (35s for a warm file; the goal is the lowering's ~11s no longer paid per file),
every baseline row that moves is explained by the closure's functions being inlined from their optimized
bodies, and a test shows a cold and a warm store lower a program to equal results.
