# `Some`, `None`, `Ok`, `Err` as the spellings of optional and result cases

## Context

An optional `T?` is built with the call `some(x)` and the keyword `none`; a result `T!E` with the
calls `ok(x)` and `err(e)`. Patterns spell the same cases in lowercase (`some(v) =>`, `none =>`),
and `resolve_callees.aipl` maps the three calls to `SomeConstructor`, `OkConstructor` and
`ErrConstructor` (`reserved_callee`). The lexer reads `none` as a keyword token (`NoneKeyword`), the
parser makes it `NoneLiteral`, and Rust mono passes match the internal lowercase case names
(`"some"`, `"none"`, `"ok"`, `"err"`) in `known_constructor_elimination.rs`, `fuse_try_with.rs`,
`merge_loops.rs`, `fuse_pinned.rs` and `match_check.rs`.

The project makes the four names read as the cases of a variant, written `Some(x)`, `None`,
`Ok(x)`, `Err(e)`, the way every other variant's cases are. The runtime layout of an optional stays
special (it is not a real variant, and nothing here recovers it).

## Committed decisions

- **Surface only.** Spelling, patterns, `is_case::<Some>()` and exhaustiveness treat the four names
  as cases of `T?` and `T!E`. Typing and the runtime representation stay special-cased in the
  checker, and the internal lowercase case names (`"some"`, `"none"`, `"ok"`, `"err"`) stay what
  Rust matches. The spellings are normalized to them early, on the AIPL side.
- **The four names are reserved**, like `assert` and `trace`: declaring a case called `Some`,
  `None`, `Ok` or `Err` is a compile error that cannot be squelched. The compiler's own cases that
  collided have been renamed (`ExprKind.NoneLiteral`, `Callee.SomeConstructor`/`OkConstructor`/
  `ErrConstructor`, the lexer's `NoneKeyword`), and so have the two test variants (`Just`).
- **Rendering follows the spelling**: a value of type `T?` or `T!E` prints as `Some(1)`, `None`,
  `Ok(1)`, `Err("e")`, in both runtimes, done once at the end so the `--- stdout ---` fixtures are
  refilled a single time.
- **The lowercase forms go away** once the corpus has moved: `some(x)`, `none`, `ok(x)`, `err(e)`
  become errors that name the uppercase spelling. `is_some`, `is_some_and` and the other lowercase
  builtins keep their names.
- **Bootstrap order** (CLAUDE.md, "Staged IR workflow"): the parser and the formatter must learn a
  spelling before any file is written in it, so each stage that adds a spelling is handed off before
  the corpus uses it.
- **Pilot before fanout.** The corpus holds about 2,650 `some(`, 2,900 `none`, 1,430 `ok(` and 840
  `err(` (about 500 files). Migrate three files first and read the diff, then the rest with a
  token-aware rewrite that leaves string literals, comments, `--- sections ---` and the lowercase
  builtins alone.

## Open questions

- Whether a bare `None` (and `Some`/`Ok`/`Err` as a function value) is usable where a value of the
  case is expected without a call, for example `xs.map(Some)`; `Some` as a function value is what
  `some` is today (`Ident` with a `SomeConstructor` tag), so the answer is probably yes and free.
- Whether `is_case::<Some>()`, `as_case::<Ok>()` and `collect_arms::<Err>()` (stage 6) want the
  optional and the result to become real arms of a variant in the checker, or a narrower rule that
  reads the type argument as the case of the receiver's optional or result. Settle it by reading how
  `is_case` resolves its type argument today.

## Stages

Each stage ends at a green `cargo handoff`. Stage 2 must be handed off before stage 3 begins, and 4
after 3.

### 1. Free the names — done

### 2. Reserved-name refusal

Declaring a case with one of the four names is an error, so no later stage has to ask which meaning
a name has.

- [ ] A refusal modelled on `reserved_names_not_bound`: each case of each `variant` declaration
  named `Some`, `None`, `Ok` or `Err` is a hit with `squelchable: false`, its span the case's name,
  its message saying the name is the optional's or the result's case.
- [ ] `.test` assertions in the lint's own file: each of the four refused, a near-miss
  (`Someone`, `none`) left alone, the span on the case name, and `squelchable == [false]`.
- [ ] Registered in `lint.aipl` and listed in `DOGFOOD_SOURCE_FILES`.
- [ ] A case under `tests/cases/` pinning the rendered diagnostic (`--- check --compile ---`).

Watch: `reserved_names_not_bound` is the model; reuse its shape and keep the message wording in the
same style. Nothing in the corpus declares these names now (checked).

### 3. Accept the uppercase spellings

- [ ] Expressions: `Some(x)`, `Ok(x)`, `Err(e)` resolve to the existing constructor callees
  (`reserved_callee`), and `None` parses to `NoneLiteral`; the lowercase spellings keep working.
- [ ] Patterns: `Some(v)`, `None`, `Ok(v)`, `Err(e)` (and `Some(..)`) normalize to the internal
  `Ctor("some" | "none" | "ok" | "err", ..)` before the checker sees them; nested slots follow
  (`is_binder_name` already treats a capitalised name as a case).
- [ ] Both spellings formatted by `walker.aipl` unchanged.
- [ ] Targeted cases: each spelling in an expression, a `match`, an `if let`, a `let .. else`, a
  nested pattern, a function value, and a mismatch (a `Some` pattern on a result) with a good error.

Watch: `constructor_name` in `rewrite.aipl` leaves `some/ok/err/none` as written and resolves any
other name to a variant-qualified global, which is where an uppercase name would otherwise be looked
up and not found. Hand off before stage 4: the parser and formatter are in this stage.

### 4. Migrate the corpus

- [ ] Pilot on three files (one compiler source, one case, one project); read the diff.
- [ ] Token-aware rewrite of every `.aipl` under `crates/`, `tests/cases/`, `examples/` and
  `projects/`: `some(` to `Some(`, `none` to `None`, `ok(` to `Ok(`, `err(` to `Err(`, and the
  lowercase names in patterns; never inside a string, a comment, a `--- section ---`, a field or
  parameter name, or a longer identifier.
- [ ] Error text and documentation that quote the old spellings (the checker's messages, the docs
  site, the `write-aipl` skill, CLAUDE.md) updated.

Watch: the fanout is where most of the diff is; refill `--- check --compile ---` and
`--- check --tests ---` sections afterwards, since line numbers and identifiers move.

### 5. Remove the lowercase forms

- [ ] `none` stops being a keyword token; `some(`, `ok(` and `err(` as constructors are errors that
  say which spelling to use; the lexer, `grammar_aipl.aipl` and `walker.aipl` drop them.
- [ ] A lint or error for the old spelling while it lingers in user code.

### 6. Rendering

- [ ] Both runtimes print an optional as `Some(1)` / `None` and a result as `Ok(1)` / `Err(e)`,
  nested values as today.
- [ ] `--- stdout ---` fixtures and any rendering test refilled by handoff.

Watch: the JIT (`aipl-codegen`) and the linker runtime must agree byte for byte; do the rendering
last so the fixtures are refilled once.

### 7. Case queries on optionals and results

- [ ] `is_case::<Some>()`, `as_case::<Ok>()`, `collect_arms::<Err>()` and friends accept the four
  names on an optional or a result (see the second open question).

## Done when

The corpus and the compiler's own sources write `Some`, `None`, `Ok` and `Err` and nothing else;
the lowercase spellings are errors; declaring a case by one of the four names is an error; both
runtimes print the uppercase forms; and the full `cargo handoff` is green.
