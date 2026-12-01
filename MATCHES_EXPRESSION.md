# The `matches` expression

## Context

A `match` whose arms are all `true`/`false` literals is the commonest way to ask "is this one of
these cases?": `match (x) { A(..) | B(..) => true, _ => false }`. The only shorter spelling today
is `x.is_case::<A>()`, which asks about exactly one case, takes a type argument, and is a builtin
(`builtin_is_case.aipl`, `Callee::IsCase`, special handling in `aipl-loader/src/kwargs.rs`).
`match_bool_is_case` and `case_of_equal_is_case` steer authors to it.

## Committed decisions

- **Syntax:** `matches (scrutinee) { pattern | pattern | .. }`, mirroring `match (x) { .. }`. It is
  an expression of type `bool`, true when any alternative matches. `!matches (x) { .. }` is its
  negation; there is no separate spelling.
- **No bindings.** An alternative names no binder (`Ctor(..)`, `_`, literals, nullary cases); a
  binder is a compile error saying to write `..` or `_`. Alternatives therefore need no agreeing
  names.
- **A surface node, not a parse-time lowering.** `ExprKind` gets a `Matches(scrutinee, patterns)`
  case, added at the END of the variant, and `desugar.aipl` lowers it to
  `match (x) { p1 | p2 => true, _ => false }` (each alternative its own arm, as `|` already is).
  Lowering at parse time would make a written `matches` indistinguishable from a written `match`
  to the lints, and the new lint would flag every use of it.
- **`is_case` goes.** After the corpus is converted, `is_case` is removed as a builtin: its table
  entry, `Callee::IsCase`, `builtin_is_case.aipl`, its arms in `kwargs.rs` and `pin.rs`, the
  `BUILTIN_SIGNATURES` note, the `match_bool_is_case` lint, and mentions in the skills.
  `as_case` and `collect_arms` stay.
- **`matches` is a reserved word**, not a contextual one. The variable and struct field named
  `matches` in `projects/mtg_metagame/winrate_svg.aipl` are renamed `games` first.
- **`case_of_equal_is_case` is retargeted** to advise `matches (x) { Circle(..) }`, not deleted.
- **A new lint** advises `matches` for a `match` whose arms are all `true`/`false` literals and
  whose last arm is `_`: `A | B => true, _ => false` advises `matches`, `A | B => false, _ => true`
  advises `!matches`. A `match` with no `_` arm is left alone, since the rewrite would change
  meaning when the variant gains a case.

## Context found while building it

- `matches` is for the cases of a variant, and for ints, chars, strs and arrays. An optional or a
  result is refused (the `_ => false` it lowers to is not allowed for a type that is not a
  variant), so those keep `is_some` and `is_some_and`. The diagnostic does not say so yet.
- An array pattern ending in `..` is not accepted inside `matches`; the lint leaves it alone.
- `is_case` is also used with a `Case<V>` *parameter*, not only a written case: `x.is_case(arm)`
  in `builtin_as_case.aipl`, `builtin_collect_arms.aipl`, `expr.aipl`, `parse.aipl` and four
  `tests/cases/variants/` fixtures. A runtime `Case` value is not a pattern, so `matches` cannot
  take its place.

## Stages

### 3. Remove `is_case`

- [ ] every `x.is_case::<T>()` in `crates/`, `projects/`, `tests/cases/`, `examples/` written as
      `matches (x) { T(..) }` (127 lines in `.aipl`; the failure list is the authority)
- [ ] `match_bool_is_case.aipl` deleted (file, registration, `DOGFOOD_SOURCE_FILES`)
- [ ] `case_of_equal_is_case` retargeted to advise `matches`
- [ ] the builtin removed everywhere named in the decisions; the `tests/cases/variants/*` fixtures
      that use it rewritten
- [ ] `write-aipl` and `add-lint` skills updated; the `CLAUDE_TODO.txt` items that name `is_case`
      reworded

Watch: removing a builtin the compiler's own sources import is a bootstrap round: convert every
caller, hand off, then delete the builtin.

## Done when

`matches` parses, formats and lowers; the lint is registered; no `is_case` remains in the repo;
and `cargo handoff` is green with the plan doc deleted.
