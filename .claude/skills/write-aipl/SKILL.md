---
name: write-aipl
description: Terse AIPL syntax and builtin cheat sheet. Use before writing or editing any .aipl code (compiler sources, lints, tests/cases, examples).
---

# Writing AIPL

Verify with `aipl check <file>` (runs `.test` blocks; `--fix` formats); `aipl check --from-git-diff` checks every `.aipl` file the tree has changed (staged, unstaged or untracked), so use it after an edit that spans files. Examples: `tests/cases/**`.
Builtin sources: `crates/aipl-mono/src/builtin_*.aipl`; native signatures: `BUILTIN_SIGNATURES` in `crates/aipl-syntax/src/lib.rs`; reference: `docs/index.html`.

This sheet is enough for ordinary code. When a feature below is not, Read just that chapter of the language guide (`guide/`, with worked examples); do not load them all:
- `01-programs-and-files`: imports, `pub`, items, `#` docs, running a project. `02-values-and-types`: types, collections, `let`/`mut`/`set`, `mut self` methods.
- `03-expressions`: calls, `$` projection, ranges/slices, lambdas, `if`/`match`, value vs statement. `04-math`: wrapping/saturating operators, edge cases, floats.
- `05-control-flow`: loops, `let .. else`, `?`. `06-functions`: effects, methods, keyword/default args, generics. `07-structs-and-variants`: spread, cases, recursion.
- `08-pattern-matching`: every pattern form, `Ctor(..)`, `|`, arrays. `09-optionals-and-results`: `?`, `value_or`, `map_err`. `10-strings`: literal forms, escapes.
- `11-tests`: `.test`, `assert`, `trace`. `12-effects`: effect list, `shim`. `13-benchmarks`: `.benchmark`, `measure`, `aipl report`.

## Files
```
# Module docs: detached `#` block at the very top (blank line under it).
import { wrapping_add as +, equal as == } from builtins;   // operators: always `name as op`
import { map, len } from lists;                            // what takes an array: a library of its own
import { helper, Struct } from "./other.aipl";
import { parse, Json } from json;                          // a builtin *library*: a bare word, where a path is quoted
import { tabulate } from tabulate;
# Doc comment: `#` lines directly above the item (or a struct field, variant case, payload slot or parameter). `//` is a plain comment.
pub fn f<T: any>(self: T[], n: i64 = 0, sep: str* = []) !prints -> T? { .. }.test({ assert(..); })
pub struct P { x: i64, y: i64 = 0 }            // only `pub` items are importable, types too
pub variant Shape = Circle(r: i64) | Square(i64) | Empty   // `pub` exports every case
```
- A parameter takes `# ..` doc lines of its own, above it inside the parentheses (one per line once any has them): `fn f(\n    # What it is.\n    n: i64,\n)`; `aipl doc` prints them as `f.n`, the docs site and hover list them.
- Unused imports are errors. `.test`/`.benchmark` blocks follow the body; helper `fn`s inside a block come first.
- Bounds: `any`, `ord`, `variant`. `<E: effects>` is an effect parameter: write `f: () !E -> T` and `!E` on the function, and each call's effects are what the function given for `E` performs (`value_or_eval`). First param named `self` makes `x.f(y)` ≡ `f(x, y)`. Predicates: `fn is_x(self: T) -> bool`.
- Param/let destructuring: `fn f(P { x, y as b })`, `let (a, b) = t;`, `let Circle(r) = s else { return none; };`.
- `fn main() { .. }` void; effects (`!prints`, `!read_files`, ..) must be declared by callers too.
- A function with no parameters and no effects that returns a value (`fn table() -> T[] { .. }`) is computed once and each call copies the cached result, like a constant's use, so it is the wrong way to build a fresh buffer to mutate or to measure; give a builder a parameter (`fn many(count: i64)`). A body that is a literal is inlined instead. Test helpers and `main` are never cached.

## Types
`i64 u64 u8 .. bool char str`, floats (`import { IEEE754Float64 as Float } from builtins;`, or `as F32`/`as F64` when a file uses both; never mixed with ints), `T[]`, `T?`, `T!E`, `T[,]` grid, `#{T}` set (`#>{T}` `#<{T}` ordered), `#{K: V}` dict, `#@{K: V}` total enum dict (K a variant; every case has a value, so `d[case]` is a `V` not `V?`; `d.keys` / `d.values` in declaration order),
`(A, B)` tuple, `(A) -> B` function (`(A) !prints -> B` when calling it performs effects, which the caller must declare; a function with fewer effects fits where more are allowed), `Case<V>`. `()` unit.

## Expressions
```
let x = 1;  mut y = 0;  set y = y + 1;  set y++;  set xs.push(x);   // `mut` binding required to set
[1, 2]  [..a, x] (a spread takes an array, or an optional as zero or one elements)  #@{A: 1, B: 2} (an enum dict: one entry per case, none missing or repeated)  0..n  xs[1..3]  xs[i] (→ T?)  #{1, 2}  #{k: v}  (a, b)  P { x: 1 }  P { ..p, x: 2 }
some(x) none ok(x) err(e)   f()?  (postfix: propagate none/err)   f()!  (postfix: a result's error as an optional, `error_of`: `parse(s)! == some("msg")` in a test; `parse(s)!? == "msg"` asserts a result is an error, and `let e = parse(s)!?;` binds it, so never `match (r) { ok(..) => assert(false), err(e) => .. }`)   f(sep=", ")   |x| x + 1
`text {expr} \{literal braces\}`   """raw multi-line, dedented"""   'c'   "s"
if (c) { a } else { b }      if (let some(v) = o) { .. }
match (x) { some(v) => v, Circle(..) | Square(..) => 0, _ => 1 }      // `Ctor(..)` ignores payload; arms may be `A | B`
matches (x) { Circle(..) | Square(..) | Dot }   // bool: is `x` any of these; binds nothing (`..`/`_`), `!matches (x) { .. }` negates; not for optionals/results (`is_some`, `is_err_and`)
for (let x : xs) { .. }   for (let i, x : xs) { .. }   while (c) { .. }   return v;
xs$f()  ≡ xs.map(|e| e.f())      xs$field  ≡ xs.map(|e| e.field)
```
- `xs$f(arg)` is `xs.map(|e| e.f(arg))`: `arg` is evaluated once per element, so bind a costly one with `let` first.
- Blocks: statements end in `;`, optional trailing expression is the value. A construct used as a value
  (`let v = match ..`) may not assign to outer bindings; as a statement (`match ..;`) it may.
- `.join(sep=", ", final_sep=" and ", only_sep=" and ")` writes English lists; `leading_sep=true` / `trailing_sep=true` write `sep` before the first part and after the last (`cells.join(sep="|", leading_sep=true, trailing_sep=true)` is `"|a|b|"`). `T?[]` flattens with
  `.collect_some()` (`xs$f().collect_some()`); a function that finds at most one thing returns `T?`, never `T[]`.
- `return` inside a lambda leaves the lambda.
- `continue;` ends the iteration of the innermost loop (`for`, `while`, `while (let ..)`): write the guard first and the rest of the body flat. It is rewritten so the rest moves into the arm that falls through, so it must end an arm of an `if`/`match` statement in the body, with at most one arm falling through when code follows; not in a closure. A `let .. else { continue; };` is such a guard. One that cannot be moved fails as `call to undefined fn "continue"`.
- A `let .. else` can take a result's error apart: `let ok(x) = r else (err(e)) { return err(wrap(e)); };` (only `ok(..)` with `else (err(..))`). A void fn has no bare `return`.
- An array pattern may stand inside a ctor or tuple pattern (`let TupleLit([left, right]) = e else { .. };`, `Pair([a, b]) => ..`), but without a trailing `..`; `[a, ..rest]` binds the rest (`rest` is an array, or a `str` for a `str`), at the top of a `match` arm or a `let .. else` only, with names, `_` and literals before it; `return` not allowed inside a match arm expression; a bare `none` can't be a tuple slot.
- Struct patterns rename with `as` (`P { x as px }`, `Pushes { elements, rest as end }`), not `x: px`. A struct pattern names only the fields it reads (`let P { x } = p;` ignores the rest); `field as _` is refused. No `is_none`: write `!o.is_some()`.
- The case of `is_case`/`is_not_case`/`as_case`/`collect_arms` is a type argument: `x.is_case::<Circle>()`, `x.as_case::<Circle>()` (`Circle?`), `xs.collect_arms::<Circle>()` (`Circle[]`); the constructor as an argument is refused. A case is a type, so `c: Circle` takes one, and its payload slots are fields: a named one by its name (`c.r`, `let Circle { r } = c;`), an unnamed one by position (`c.0`, `xs.collect_arms::<Circle>()$0`).
- `fn f<V: variant, A: arm of V>(..)` (or `A: arm of Shape`, a declared variant) is generic over one case of `V`; write it as a type argument (`xs.f::<Circle>()`, or `::<Shape, Circle>`) when no argument says which.
- `fn f<T: any, C: collection of T>(self: C)` takes an array or a set of any order whose elements are `T`; the call settles each from the other. In the body `C` is opaque so far (not iterable, and no `#{T}` converts to it).
- In a function generic over `A: arm of V`, `match (v) { A(found) => .., rest => .. }` tests for that case: `found` is the case itself and `rest` (or `v` itself, with a `_`) is the value less it. Two arms only; `A(..)` ignores the case.
- `fn f<X: cases without Match>(self: V without X) -> V without X without A` is a stage generic over what was already taken away: `X` is whatever the argument lacks, and the bound says `X` may not hold `Match`, so the case the body builds is not one of `X`'s (a call refuses an argument refined to lack it). Do the `refine` inside such a function: `X` is inferred from a parameter, not from a return type, and cannot be written as a type argument.
- A type argument can refine a generic struct's parameter: `self: Expr<Assign>` holds an `Expr` whose `kind` is known to be an `Assign` (what `body.descendants_of_kind::<Assign>()` returns), and a parameter is destructured in place with the arguments before the fields, `fn f(Expr<Assign> { kind })`; then `let Assign(target, value, _) = kind;` needs no `else`.
- A parameter `xs: T*` takes an array, one `T`, a `T?`, or a set that promises an order (`#<{..}`, `#>{..}`), and the body sees a `T[]`: `xs$f()` is a list, whatever the set was. `#{..}` is refused.
- A parameter `f: (A) -> T*` takes a function returning `T[]`, `T?` or one `T` (a lambda or a function's name; the body sees `(A) -> T[]`). A variant payload slot may too (`OfCall((Call) -> LintHit*)`, named or bare). Only a parameter's or payload slot's function type may end in `*`; the lint drivers in `lint_hit.aipl` use it, so a lint may return `LintHit?` or `LintHit[]`. A lambda mixing the shapes (`return []` and a single value) is a type error.
- `xs.map(f)` over a named function is flagged: write `xs$f()`. A method call needs the fn's first param named `self`.
- `map` (and `$`) over a `str` maps its chars, so "every char is X" is `s$is_x().all()` and "some char" `s$is_x().any()`; `any`/`all` take only a `bool[]`. `filter`/`filter_map` do not take a string yet.
- **A test hangs from the function it covers** (`fn f() {..}.test({ .. })`). A test with no function to cover (a language
  feature, not a function) is a top-level `test({ .. })`: rare, reported as `test block N` (its order among the file's), no `#` docs above it.
  Never use a `main` or a dummy function as a place to put tests.
- **A `.test` / `.benchmark` body declares no effect**: it cannot print, read or write files, read stdin or the clock, or run a program unless it wraps that in a `shim` inside the body. Write the stand-in inline, binding every operation of the effect (`read_files`: `read_file_to_string`; `write_files`: `write_string_to_file`; `list_files`: `list_files`; `clock`: `now_nanos` + `monotonic_now`; `prints`: `print` + `put`). A closure records calls with `set log.push(..)` on an outer `mut`, it cannot `return` or use `?`, and the shim is then a statement (`shim .. { .. };`). To exercise the real API, keep a `main` and pin it with `stdout` / `file:` / `expect file:` sections (`tests/cases/files/write_file.aipl`, `tests/cases/builtins/monotonic_now.aipl`).
- Debug with `trace(expr)` (remove before handoff). `assert` works in tests only.

## Operators (import `builtin as op`)
`+ - * ++ --`: `wrapping_add` / `saturating_add`, `wrapping_sub`.. (binary `-`; unary `-x` is `wrapping_negate` / `saturating_negate` / `float_negate as -`, one or the other per file; `-128` is a literal and needs neither), `wrapping_mul`, `wrapping_increment`..;
`/` `saturating_divide`, `%` `saturating_remainder`; `== !=` `equal not_equal`; `< > <= >=` `less_than greater_than
less_than_or_equal greater_than_or_equal`; `&& ||` `logical_and logical_or`; `!` `logical_not`. Strings and arrays are joined with templates, spread literals (`[..a, ..b]`), `push` and `extend`; there is no concat operator.

## Builtins (import by name from `builtins`)
- **`from lists`, not `builtins`**: everything that takes an array, whatever else it takes (`len`, `map`, `contains`, `join` work on `str` too): all any cartesian_product collect_arms collect_ok collect_some contains count count_if count_while distinct drop_first drop_last drop_last_n drop_n duplicates ends_with ensure_nonempty extend filter filter_map find_if find_index find_map first fold gather_duplicates has_duplicates index intersperse is_empty is_nonempty join last len map map_join map_to_dict nonempty_first nonempty_last only opt_fold partition_arms push range reduce reject_arms remove_index repeat reverse reverse_find_map sort sort_by split_at starts_with starts_with_at to_dict try_map try_set tuple_windows with zip zip_exact. `aipl check --fix` moves an import written from the wrong library.
- **text/chars**: print put to_str split lines words trim pad quoted trim_while starts_with ends_with contains is_digit to_digit is_space is_whitespace is_all_whitespace to_uppercase (char to its capital; `UPPERCASE_LETTERS` / `LOWERCASE_LETTERS` are `#{char}` constants imported beside it) int_parse int_parse_unsigned inline_str heap_str rope_str
- **arrays**: distinct (first-appearance order; `==`, so not floats) has_duplicates duplicates gather_duplicates len is_empty is_nonempty first last only push (a `char` onto a `mut str` too) extend reserve reverse sort sort_by drop_first drop_last drop_n drop_last_n split_at remove_index zip (`xs.zip(ys, with=|x, y| { .. })` combines each pair; without `with` it makes the pair; stops at the shorter) zip_exact (the same, `none` when the lengths differ) intersperse repeat range tuple_windows cartesian_product
- `filter` and `collect_arms` also take a set, a dict (by value, keys kept) or an optional, and return the same kind.
- `collect_some` turns `T?[]` into `T[]`; `collect_ok` keeps the `ok` values of a `(T!E)[]` or a `#{K: T!E}` (keys kept).
- **query/fold**: map map_with_key (`xs.map_with_key(|index, x| ..)`; on a dict `d.map_with_key(|key, value| ..)`, an array in dict order) filter filter_map map_join reduce fold (`xs.fold(init, |acc, x| { .. }, direction=Right)`; `direction` defaults to `Left`) opt_fold find_if find_index find_map any all count count_if count_while join collect_some collect_ok try_map split_map
- **optional/result**: value_or value_or_err error_of is_some is_some_and is_true is_none_or is_ok is_err_and map_ok map_err
- **dicts**: to_dict index values get contains_key insert_key remove_key map_to_dict (`set d.insert_key(k, v);` adds or replaces; a result is a fine dict value, array element, optional core or struct field, written in parentheses as an element: `#{str: T!E}`, `(T!E)[]`, `(T!E)?`; iterating a dict gives its entries in insertion order, which nothing promises)
- **sets** (`import { .. } from sets;`, not `builtins`): to_set to_array union union_all has difference intersection is_subset_of set_map (`to_set` and `difference` build the set their context or a written type argument names: `xs.to_set::<#<{i64}>()`, `a.difference::<#>{i64}>(b)`; `difference` takes an array or a set, and `a.difference::<i64[]>(b)` is an array in `a`'s order; `a.union(xs)` takes an array or a set of any order, so no `to_set` on the argument)
- **variants**: is_case is_not_case as_case case_of case_name same_case collect_arms reject_arms (the items that are not the case, typed `V without Case`) partition_arms (`let (matched, rest) = xs.partition_arms::<Circle>();` → `(Circle[], (Shape without Circle)[])`)
- **grids**: grid_of grid_from grid_get grid_try_set width height is_in_bounds_of
- **io/terminal**: read_file_to_string write_string_to_file list_files read_line read_byte read_key get_homedir (`!get_homedir`, `str?` from `HOME`) execute_program clear_terminal move_to
- **`from network`**: `http_get` (`url.http_get(timeout_seconds=30)` → `HttpResponse!Error`, effect `!http_get`; `HttpResponse { status: u16, headers: HttpHeader[], body: str }`, `HttpHeader { name, value }`; import the types from `network` too). Any response is `ok`, a 404 included; `err(message)` is no response (DNS, connect, TLS, timeout, a body that is not text). Redirects are followed, only `http`/`https`. `aipl run` builds a native binary (`--jit` for in-process); shim with `shim http_get { http_get = |url, timeout_seconds| .. }`. Example: `projects/curl`.
- **`from json`**: parse (`Json!str`; `Json` cases Null Bool Number String Array Object(Member[]), `Member { key, value }`; numbers stay text); readers `field` (`Json?` of a key) `elements` (`Json[]?`) `text` (`str?` of a string) `unsigned` (`u64?` of a number)
- **floats**: render (`x.render(digits=1)`: `to_str` with keyword options; digits after the point, halves to even), to_float (int to float, typed by its position, default F64) float_add float_sub float_mul float_div float_equal float_not_equal float_less_than float_greater_than float_less_than_or_equal float_greater_than_or_equal (import `name as op`; a file has one `==`, so use `equal(a, b)` for non-floats beside `float_equal as ==`; a file has one `-`, so unary `-x` needs `float_negate as -` and then subtraction is `float_sub(a, b)`, or the reverse; floats are not `ord`, not set/dict keys, and a struct holding one has no `==`)
- **`from tabulate`**: tabulate, `Column { header, side = Right }` (`rows.tabulate(columns)` → the table as one `str`, a line per row; `side=Left` right-aligns, `Left`/`Right` come from `pad`'s exports)
- **checked arithmetic** (the overflow answer is `none`; `T: int`): checked_add checked_sub checked_mul checked_divide checked_remainder (a zero divisor, or `MIN / -1`, is `none`) checked_negate checked_increment checked_decrement
- **misc**: min max hash now_nanos measure Measurement Span
- **floats**: `x.render(digits=2)` (fixed decimals) or `x.render(significant=2)` (significant digits: 12345 -> 12000, 1.2345 -> 1.2, 0.0012345 -> 0.0012), both half-to-even on the exact value
