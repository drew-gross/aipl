# Loop fusion: one generic pass in place of the per-pair fusions

## Context

A pipeline such as `xs.filter(p).map(f).find_if(q)` is today made cheap by a set of fusions that
each know one *pair* (or shape) of builtins. The optimizer's pre-monomorphization passes, in order
(`crates/aipl-codegen/src/lib.rs`, the `Pass::` list near line 3600): `inline_inspected`,
`inline_small`, `inline_single_use_bindings`, `fuse_operations`
(`aipl-mono/src/fuse_pinned.rs`, ~1260 lines: `predicate`, `predicate_end`,
`slice`, `chain`, `loops`, `index`), `counting_variants`,
`fold_lengths`, `appending_variants`, `fold_extends`, `fold_constants`, `sink_bindings`,
`fuse_try_with`. `lower_reductions` runs after them and turns `minimum`/`maximum` into `reduce`.

Each fusion is a hand-written rule: `map_map`,
`map_to_dict`, `extend_map`/`extend_filter`/`extend_filter_map`, `split_len`, `index_map`,
`loop_map`, `loop_reverse`, `loop_split`, `loop_tuple_windows`, and so on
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

### 1. Baselines (the remainder is per-stage)

`tests/cases/optimizations/loop_fusion_pipelines.aipl` tests the behavior of every target pipeline
(including a user `fn` loop at either end, `collect_some`, a three-stage chain, and the
whole-array check over lengths 0, 5 and 6) and benchmarks filter→map, map→find_if and
filter→count_if against their hand loops. `loop_fusion_refusals.aipl` holds the effectful
producer, the `while` producer under an early-exiting consumer, an array that is both walked
and measured, and one built once and walked by two loops (its benchmark states one allocation).

- [ ] Benchmark claims for the pipelines no pair rule fuses (user fn loops, `collect_some`→any,
  the three-stage chain), each added in the stage whose pass makes it hold. A stage ends green, so
  none is written before it holds.

### 2a. Done: a labelled block and break in the pinned tree

`TExprKind::Block(label, body)` and `Break(label, value)` exist, are compiled by codegen (a break
releases the scopes opened inside its block and jumps to the block's merge), and are what the
inliners (`inline_pinned.rs`, `inline_typed.rs`, `is_inline_shape_typed`) wrap a body in when its
`return`s cannot be rewritten into an expression (`early_exit::inlinable_typed`). A body that uses
`?` is still not inlined. Stage 2 and 3 can rely on:

- an inlined search (`find_if`, `any`, a user's loop with `return`) is a `Block` holding a `for`
  whose exit is a `Break`; a merge pass sees that shape and must treat the `Break` as the loop's
  early exit;
- labels are renamed with the other binders whenever a body is copied, so one function never holds
  two blocks of a name;
- the passes that special-case `return` treat `Break` as control flow (sink, known-constructor
  elimination); the counting/appending-variant passes and the ownership passes see a block as an
  ordinary expression.

### 2. Done: loops in a pipeline are inlined

`loop_shape` (generic over the tree, `LoopParam` describes a parameter) and
`inline_loop_shaped_post_mono` (after `inline_small_post_mono`, first round only) fold a call to a
loop-shaped function into its caller, whatever its size, when the array it walks is another
loop-shaped call's result. Stage 3 can rely on:

- a pipeline's loops sit in one function body, the producer's `let`/`for` ahead of the consumer's,
  joined by the intermediate array they were passed through (a `Let` of the consumer's inlined
  parameter);
- an early exit is a `Block`/`Break` (stage 2a), so a consumer that searches leaves its own block;
- `tests/cases/optimizations/inline_loop_shaped.aipl` pins the function list for a user-function
  pipeline, and `loop_fusion_pipelines.aipl` shows `any` and `collect_some` folded.

What it does not cover, for stage 3 to take into account:

- `map`/`filter`/`filter_map` over a *fresh* array expand into in-place intrinsics (`ArrWritable`,
  `MapSet`, `MapResult`, `FilterDrop`/`Keep`/`Truncate`), which every inliner refuses, so such a
  stage stays a call. The push-based expansion (receiver not fresh) is an ordinary loop and is
  inlined. Merging through an in-place stage means giving those intrinsics a meaning the merge can
  drop (the producer's element never lands in a buffer), or choosing the push form when the
  receiver feeds a loop.
- Pair rules in `fuse_operations` run before monomorphization and have already taken what they
  match.

### 3. Merge producer loop into consumer loop

`merge_loops_post_mono` (after `inline_loop_shaped_post_mono`) rewrites `let p = <producer>;
<consumer walking p>` into one loop when the producer builds `p` by pushes in one `for` and `p` is
only walked once; it requires both loops free of effects (the sink pass's `blocked` set), the
producer free of exits, and, when the consumer exits early, a producer that surely returns (no
`while`, no call of an instance that might not). `inline_loop_shaped.aipl` pins a user-function
pipeline merged to no calls and no array; `loop_fusion_refusals.aipl` pins the refusals.

- [ ] Pipelines whose stage is expanded in place: a `map`/`filter` of an *owned* receiver
  (the `$own0` instances, and `measure`'s input) uses `ArrWritable`/`MapSet`/`Filter*` and is not
  a push loop, so it neither inlines nor merges. `three stages` (`filter→map→find_if`) and `user
  loop→map` do not reach the loop's allocation count in `loop_fusion_pipelines.aipl` for this
  reason, and `doubled_total`/`odds_total` allocate once under `measure` where the same pipeline
  in a plain function allocates nothing. Either lower the in-place forms to the push loop when a
  loop consumes them, or give the intrinsics a meaning a merge can drop. Add the benchmark claims
  once they hold.
- [ ] A producer that pushes at more than one site, or a consumer with an index (`for (i, x)`),
  is refused; widen when a case needs it.
- [ ] Unit-level cases for the refusals the pass makes silently (a consumer state read by the
  producer, a name the producer binds that the consumer reads), beside `loop_fusion_refusals.aipl`.
- Watch: the pass runs every round of the post-mono pipeline; the `perfmon` build-time row.

### 4. Done: reductions merge

A producer merges into a consumer whose result is an accumulator (`reduce`, `fold`, `count_if`,
`maximum`) exactly as into any consumer: the merge is generic over the consumer's state and result.
`fold` is a `match` on its direction over two helper loops (`fold_left`, `fold_right`), so a caller
that fixes the direction is left with a loop once the `match` is folded; the loop inlining runs in
every round for that reason, sees through a `let` that binds a loop's result to the name the next
loop walks, and the merge sees through a `let` that renames the walked array.
`loop_fusion_reductions.aipl` pins zero allocations for each. `lower_reductions` runs after the pair
rules, which still take `map` into `reduce` before it; stage 5 removes that rule.

### 5. Retire the pair rules

- [ ] The element-level pairs of the chain table (`to_str>len`, `split>len`, ...) are applied after
  merging by `fuse_chains_post_mono`; a row retires with its pair rule once nothing needs it before
  mono. Deleting a rule must leave every `tests/performance_baseline.md` row no worse (the
  `map_map` rule is gone on that criterion).
- [ ] `index` (`xs.map(f)[i]` as `xs[i].map(f)`) is not a loop merge: nothing walks the mapped array,
  a single element is read from it. It stays, with `slice`, as a rewrite that relies on `map`
  keeping positions. Retiring it takes a generic "index of a one-push-per-element producer" rule
  (the element's own step applied at `source[i]`, a `Span` index slicing the source); deleting it
  without one moves `index_map_fusion` (+7.5% instructions) and breaks its zero-allocation claims.
- [ ] `predicate`, `predicate_end` (now `last` only), `join_is_*`: deleting each regresses its case
  (`predicate_fusion` +1.5% for `predicate`, +5.3% for `last`; the `join_emptiness_fusion`
  allocation claims). `last` of a producer reads from the far end (`last(xs).map(f)`, a reverse
  `find_if`), which a forward merged walk cannot match; `join_is_*` need a generic merge for a
  reduction whose exit depends on the whole result (`any`/`all` over `join`).
- [ ] Callees that existed only for a fused form (`map_find_if`, `map_reduce`, `filter_map_reduce`, `count_is_*`, `count_if_is_*`, `extend_map` (blocked on `in_place_spread` in `spreads.aipl`, which still emits it), ...)
  and their builtin sources and codegen go with their last user; each deletion is its own task.
- [ ] `fuse_pinned.rs` shrinks to the rules that are not loop merges (`comparison`, `slice`,
  `predicate_*`), or is deleted if nothing is left.

## Done when

`xs.filter(p).map(f).find_if(q)`, the same pipeline written with user functions that each loop
over an array, and a three-stage chain each compile to one loop with no intermediate array (their
benchmarks state it), and `fuse_pinned.rs` no longer holds a rule for any pair of loop-shaped
builtins. `cargo handoff` is green with the optimization cases' claims unchanged.
