# Loop fusion: one generic pass in place of the per-pair fusions

## Context

A pipeline such as `xs.filter(p).map(f).find_if(q)` is today made cheap by a set of fusions that
each know one *pair* (or shape) of builtins. The optimizer's pre-monomorphization passes, in order
(`crates/aipl-codegen/src/lib.rs`, the `Pass::` list near line 3600): `inline_inspected`,
`inline_small`, `inline_single_use_bindings`, `fuse_operations`
(`aipl-mono/src/fuse_pinned.rs`, ~1260 lines: `compose`, `predicate`, `predicate_end`,
`predicate_emptiness`, `slice`, `chain`, `comparison`, `loops`, `index`), `counting_variants`,
`fold_lengths`, `appending_variants`, `fold_extends`, `fold_constants`, `sink_bindings`,
`fuse_try_with`. `lower_reductions` runs after them and turns `minimum`/`maximum` into `reduce`.

Each fusion is a hand-written rule: `map_map`, `map_reduce`, `map_find_if`, `filter_map`,
`map_to_dict`, `extend_map`/`extend_filter`/`extend_filter_map`, `split_len`, `index_map`,
`loop_map`, `loop_reverse`, `loop_split`, `loop_tuple_windows`, the `count_*` family, and so on
(`tests/cases/optimizations/`). A new builtin that should compose with the others needs a rule per
partner, and a user function that is "a loop over an array" (a `fn` that filters, maps or searches)
composes with nothing, because the rules match builtin callees, not loops.

Yet most of these builtins are already a loop in the source: `builtin_find_if.aipl`, `any`, `all`,
`count_if`, `collect_some`, `fold`, `find_map`, ... are AIPL functions whose body is a `for` over
`self`. (`map` and `filter` themselves are native callees with their own codegen, which the pass treats as known
loop shapes; see the decisions.) The idea: inline every function whose only real work is one loop over an
array, then merge the loops that feed one another into a single `for`. The result should subsume
most of the pair rules, and extend to user-written functions and to builtins that never got a rule.

## The idea

1. **Loop shape.** A function is *a loop over its array parameter* when its body is, apart from
   bindings that set it up (an accumulator seed) and a result expression: one `for (let x : xs)`
   whose body only reads `x` and the function's other parameters, optionally pushes to an
   accumulator, optionally exits early (`return`, `break`), and whose value is the accumulator (or
   a constant such as `none`, or `false`). Examples: `filter`, `map`, `find_if`, `any`, `count_if`,
   `collect_some`, `fold`, and a user's `fn evens(xs: i64[]) -> i64[]`.
2. **Inline them** at call sites (the existing inliner already handles early exits through
   `without_early_exits`; this only widens *which* functions it takes: today a size bound, single
   use, or inspection-only).
3. **Merge producer into consumer.** Where an inlined loop's result array is the iterable of
   another loop, and nothing else reads that array, replace the pair with one loop: the producer's
   `push(v)` becomes the consumer's body run with `x = v`; the producer's `continue`/`skip` (a
   filter's untaken branch) becomes the consumer's skip; an early exit of the consumer exits the
   merged loop. The intermediate array, its allocation and its releases are gone.
4. **Delete the pair rules** one at a time, each when the generic pass makes its case's
   `--- report ---`/`.benchmark` hold with it gone.

## Committed decisions

- **A pass over the pinned tree, beside `fuse_operations`**, not a rewrite of codegen. It consumes
  and produces ordinary `for` loops, so every later pass and both runtimes see nothing new.
- **Merge only when the intermediate array is single-use**: bound once, read once, as the iterable
  of the consumer. Anything else keeps the array. This is the same condition `fuse_operations`
  uses (`blocked`/`effectful` sets from `sink::undeferrable_fns_pinned`), reused rather than
  reinvented.
- **Effects and evaluation order.** A merge interleaves the producer's per-element work with the
  consumer's, where before all of the producer ran first. It is therefore allowed only when both
  bodies are effect-free (`effectful_fns`), exactly as the existing fusions refuse
  (`tests/cases/optimizations/*_effects.aipl`). No operation traps (DESIGN_PRINCIPLES.md,
  "Aborting is escaping"), so skipping a producer element's work is unobservable *if that work
  terminates*. A consumer that exits early is therefore merged only with a producer body that
  provably terminates: no `while`, no recursion (direct or through a call). Anything else keeps
  the two loops. (Out of memory is the documented hole in totality and is ignored here.)
- **Same result, not just same value:** element order, early-exit element, and the number of times
  a closure runs must match what the unfused program does for any *observable* outcome.
  `measure`'d instruction counts are expected to drop, never rise: each stage's benchmark pins it.
- **`map` and `filter` stay native.** The pass treats the two callees as known loop shapes it
  expands on demand (a `for` pushing `f(x)`, or pushing `x` when `p(x)` holds). In stage 2 the shape table
  holds `map` and `filter` beside the inlined functions. Giving them AIPL
  bodies is a separate project, not part of this plan.
- **A stage that decides on the whole array is not a streaming stage.** A loop-shaped function
  whose early exit depends on how many elements it saw or on all of them (`require_len_gt`,
  `ensure_nonempty`, a length check before the loop) cannot have a later stage's laziness pushed
  through it: `xs.map(foo).require_len_gt(5)?.map(bar).first()` must not become
  `xs[0]$foo()$bar()`, which answers where the original returns `none` for `xs.len() <= 5`. The
  first version does not try to merge across such a stage: a merge is refused when an
  intermediate stage's exit is not a function of the current element alone. Solving it (keeping the
  count, or deferring the consumer's result until the stage's check passes) is left for later.
- **Inlining criteria are as broad as the implementation stays simple.** Start from the narrow
  shape in step 1 and widen wherever it costs little (a `str` receiver, a dict or set iterable, an
  index loop, setup bindings of any pure shape); a widening that radically raises the
  implementation's complexity is deferred, with a note in `CLAUDE_TODO.txt`.
- **Retire pair rules by evidence.** A pair rule is deleted when its own case still passes with it
  gone; the case stays (it states the property, the mechanism changes). No rule is deleted in the
  round that adds the capability it relies on.

## Open questions

- **Code size and compile time.** Inlining more functions grows bodies, and the optimizer is
  already ~25% of a compile (see the CLAUDE_TODO profile lines). Measure with `refresh_perfmon`
  before and after stage 2 and add a size cap if the build-time row moves noticeably.
- **Early exits in a producer or an intermediate stage** generally (not only length checks) need
  the same care; the first version merges only stages whose exit depends on the current element.
- **Multiple consumers/producers.** `zip`, `cartesian_product`, `tuple_windows` and `split` produce
  or consume more than one stream; the first version merges only single-producer chains. These keep
  their own rules until a later stage.
- **Reductions that carry an accumulator** (`fold`, `reduce`, `count_if`, `maximum`) are consumers
  whose state is a variable rather than an array. Merging a producer into one needs the producer's
  `push(v)` to become the accumulator update; confirm this composes with `lower_reductions`
  (which currently must run *after* fusion).

## Stages

Each ends at a green `cargo handoff`. 1 → 2a → 2 → 3 in order; 4 and 5 are taken as conditions allow
(5 needs the benchmarks from 1 to judge each deletion). Re-run `cargo handoff --regen-ir` only if
a stage changes what the dogfooded artifact emits.

### 1. Baselines

- [ ] A `.benchmark` block (or `--- report ---`) per target pipeline, written against what the
  existing fusions already achieve, in `tests/cases/optimizations/loop_fusion_*.aipl`: filter→map,
  map→find_if, filter→count_if, collect_some→any, a user `fn` loop feeding a builtin, a builtin
  feeding a user `fn` loop, a three-stage chain. Each states allocations and instructions as
  comparisons against the hand-written single loop, so they hold as code around them changes.
- [ ] A case for the whole-array check above: `xs.map(foo).require_len_gt(5)?.map(bar).first()`
  (or the nearest spelling in the language) over inputs of length 0, 5 and 6, asserting the result
  is `none` for the short ones and `some(bar(foo(xs[0])))` for the long one. It passes today and
  must keep passing at every stage; it is the guard against a merge that streams past the check.
- [ ] Cases for the refusals: an effectful body, a producer read twice, an early-exiting consumer
  over a producer body with a `while` or recursion.
- Watch: a stage ends green, so a benchmark claim is added only when it holds. Stage 1 asserts the
  claims the existing fusions already satisfy and tests the behavior of every pipeline; the claims
  for pipelines no pair rule covers (user fn loops, `collect_some`, three stages) are added in
  stage 3 as each starts to hold.

### 2a. A labelled block and break in the pinned tree

An internal construct, not surface syntax: `Block(label, body)` is an expression whose value is
`body`'s, or the value carried by a `Break(label, value)` inside it. It is what an early exit
from an inlined body needs. Today `early_exit.rs` rewrites a `return` only in tail and guard
positions and has no case for `for`, so a body like `find_if`'s (`return` inside the loop) cannot
be inlined; with this, an inlined body is wrapped in a `Block` and each of its `return`s becomes a
`Break` to it, which makes `without_early_exits` unnecessary for the bodies that take it.

- [ ] `TExprKind::Block` / `TExprKind::Break` in `aipl-syntax/src/typed.rs`, and every pass that
  matches the kind (`Return` is matched in ~17 files, the list to follow): children, retype,
  inference, the ownership and last-use passes (a `Break` is an exit like `Return`, for what is
  live between it and its block), sink, known-constructor elimination, fold, the counting and
  appending variants.
- [ ] Codegen (`aipl-codegen/src/lib.rs`, next to `TExprKind::Return`): a `Block` makes a merge
  block taking the value; a `Break` evaluates its value, releases the scopes *down to the block's
  mark* (`return` releases all of them), jumps to the merge block, and leaves a dead block behind.
  Both runtimes need nothing: it is control flow.
- [ ] Inlining wraps an early-exiting body in a `Block` instead of calling `without_early_exits`.
- Watch: the refcount protocol for a value carried out by a `Break` (move or retain as `return`
  does), and a `Break` out of a `for` that owns its iterable. Leak cases for each exit path
  (the instrumented leak gate runs for every case).
- A first round can add the construct and codegen with nothing producing it (a test builds it);
  then switch the inliner.

### 2. Recognize and inline loop-shaped functions

- [x] `loop_shape` (`aipl-mono/src/loop_shape.rs`): reads the setup, element, body, result and
  early-exit flag off a pinned body, or refuses it; unit-tested for each accepted and refused shape.
- [ ] `inline_loop_shaped`: a pass beside `inline_small` that inlines calls to such functions
  (builtins written in AIPL included), reusing `build_inlined` and `without_early_exits`.
- [ ] Registered in the pass list; `perfmon` build-time row checked.
- Watch: the "stale body" and "owned recursion" hazards `inline_small_stale_body.aipl` and
  `inlined_wrapper_owned_recursion.aipl` pin; an inlined body must see the parameters as
  *declared* types (see `build_inlined`).

### 3. Merge producer loop into consumer loop

- [ ] `merge_loops`: the single-use, effect-free, order-preserving merge of step 3, over the shapes
  stage 2 inlines, producing one `for`.
- [ ] Early exit from the merged loop handled (consumer `return`/`break`), the filter-skip
  (`continue`-style) of the producer handled.
- [ ] Stage 1's cases hold.
- Watch: `fuse_operations` runs before it and may already have rewritten the pair; the new pass
  runs on what is left, so its cases only prove it where no pair rule applies. The check that it
  *replaces* a rule is stage 5.

### 4. Reductions and accumulators

- [ ] Merge a producer into a consumer whose result is an accumulator (`fold`, `reduce`,
  `count_if`, `maximum`), after settling the `lower_reductions` ordering (open question).
- [ ] Benchmarks for `map→reduce`, `filter→count_if`, `map→maximum` hold as comparisons against the
  hand loop.

### 5. Retire the pair rules

- [ ] For each of `map_map`, `map_reduce`, `map_find_if`, `filter_map`, `map_to_dict`,
  `extend_*`, `loop_map`, `index_map`, the `count_*` fusions: delete the rule, run its case; keep
  it deleted only if the case's claims hold unchanged.
- [ ] Callees that existed only for a fused form (`map_find_if`, `map_reduce`, `extend_map`, ...)
  and their builtin sources and codegen go with their last user; each deletion is its own task.
- [ ] `fuse_pinned.rs` shrinks to the rules that are not loop merges (`comparison`, `slice`,
  `predicate_*`), or is deleted if nothing is left.

## Done when

`xs.filter(p).map(f).find_if(q)`, the same pipeline written with user functions that each loop
over an array, and a three-stage chain each compile to one loop with no intermediate array (their
benchmarks state it), and `fuse_pinned.rs` no longer holds a rule for any pair of loop-shaped
builtins. `cargo handoff` is green with the optimization cases' claims unchanged.
