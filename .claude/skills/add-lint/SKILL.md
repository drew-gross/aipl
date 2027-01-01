---
name: add-lint
description: Add or port a lint in AIPL (crates/aipl-codegen/src/lint/) — the lint file, its registration in lint.aipl, DOGFOOD_SOURCE_FILES, the fixtures, and the rules for sharing helpers and naming a builtin in advice. Use when asked to write, add or port a lint, including a "don't reimplement foo()" lint for a new builtin.
---

# Adding a lint

Lints are AIPL: one file per lint in `crates/aipl-codegen/src/lint/<name>.aipl`,
registered in `lint/lint.aipl`, listed in `DOGFOOD_SOURCE_FILES`
(`crates/aipl-codegen/src/lib.rs`), run on the program after hoisting (every body is a
function, the `.test` and `.benchmark` blocks included) and before desugaring (so
the source forms are still there), returning hits. Most lints are a function of one
`Function` or of one kind of node, registered in `all_lints()` in `lint.aipl` under the name of its
file as a `Lint { name, run }`, where `run` says what it reads: `OfFunction` (once per function), or
`OfCall`, `OfMatch`, `OfAssign`, ... (each node of that kind in the body; `OfMatchNode`/`OfSetLitNode`
when the lint needs the node itself, `OfMatchIn` when it needs the function too; `OfTailMatches` for
each `match` and `if let` whose value is the function's — where a `?` would leave with the same answer —
so the lint is a function of one such node, `(Expr) -> LintHit?`). `run_lints` runs them.
A lint that finds at most one hit is wrapped `|call| [..lint(call)]` in the registry. Every lint
returns `LintHit`s, and a hit that names no builtin is `lint_message(message)` (or
`lint_message(message, span=..)`), which is a `LintHit` with nothing named; a hit with no span of its
own points at the node the lint was run over, or at the function's name, so `lint()` fills them all in at the end. A lint of the whole program
(`unused_imports`) takes the `Program` and is called from `lint()` directly. Read a neighbour first: `match_value_or.aipl` (a lint over shared matching
helpers), `let_else_as_case.aipl` (a lint that names a builtin). The
one-line hit span and `#[allow]` squelching are in the "Authoring a lint" section of
CLAUDE.md and in the add-builtin skill's step 4.

## 1. Check for existing utilities before writing any

DRY is critical here. Before writing a helper, search for it:

- `lint/lint_hit.aipl` — `lint_message`, `LintHit`, `functions`,
  `unfilled_hits`, and the `lint_function_*` drivers for a lint written as a function of `Function`. A
  lint is tested with `lint_hit.aipl`'s `lint_with_messages`, `lint_with_unfilled` and
  `lint_with_filled_messages`, which take the lint's run (`OfCall(my_lint)`) and so load no registry.
- `lint/field_uses.aipl`, `lint/slice_bounds.aipl` (reading a bound), `lint/option_match.aipl`,
  `lint/constant_default.aipl`, `lint/accumulation.aipl` (the seeded-empty-then-filled-by-a-loop
  shape and its pipeline advice). Template interpolations are `Interpolation` nodes (`interp_lints` in `lint.aipl`).
- The builtins and `crates/aipl-codegen/src/*.aipl` (expr walkers, `source`
  quoting, spans). `body.descendants_of_kind::<Index>()` is every `Index` under `body` as an
  `Expr<Index>` (its `kind` typed as that case alone, its span and source beside it).

If it exists in a library, use it. **If the thing you need already exists as a
private helper inside another lint's file, move it into a library file (or a
new shared one) and have both lints import it** — do not copy it, and do not
leave it private to one lint. When you extract, make it `pub`, keep its `.test`
blocks with it, and add any new file to `DOGFOOD_SOURCE_FILES`.

## 2. Naming a builtin in advice: use `LintHit`

A "don't reimplement `foo()`" lint tells the author to call a function. The
lint cannot know how the linted file spells it (alias, or not imported at all),
and it must not try: it says **which** builtin by its `BuiltinTag` (`Len`, `IsCase`, from
`builtin_table.aipl`), never how it is written. Return
`LintHit[]` — `unfilled(IsCase, before, after, span)`; a message that names
several builtins is a `Named { text, builtin: Tag }` per builtin — and
let the caller hydrate it with `filled` / `unfilled_hits`. `spelling.aipl` then
writes each builtin the way the file can take it (the name it already imports it
under; else the preferred spelling — the operator for an operator builtin — with
the import added to the message), and when the name is bound to something else it imports the builtin under a
free one (`builtin_any`); an operator whose flavor does not match is not advised at all.
Advice that names the builtin a function *is* (`any` inside `fn any`) is dropped, since it
would have the function call itself.
A lint finds a call by its callee (`Call(_, args, _, Builtin(Map))`), never by the name the file
wrote; a function value is tagged the same way (`Ident(_, Builtin(IsSome))`), and an `Ident` is compared
with `kind.is_ident(name)`, not `== Ident(name)`, since its tag differs. A callee is `Builtin(tag)` for an
importable builtin and one of the reserved cases (`Some`, `Ok`, `Assert`, ...) otherwise; `callee.builtin_tag()`
is the tag as an optional, and `BUILTINS[tag]` is the builtin's entry (`import_name`, `library`, ...). Every flavor of an operator
is a builtin with a tag of its own, the compound and step forms included (`WrappingAdd`,
`WrappingAddAssign`, `WrappingIncrement`; see `step_by_one`), so advice names the flavor of the call
it read. Register the lint in `lint.aipl` in its unfilled form.

This covers **every builtin the message names, not only the one being
introduced**: advice such as `write "x.value_or(d)"` or `"x.is_some_and(|v| ..)"`
spells a builtin in a string, and so does one that names two (`.map(..).value_or(..)`).
`match_value_or`, `match_is_some_and` and `match_map_value_or` hard-coded their
names this way and had to be fixed. Before finishing, read every message string
you wrote and ask whether it contains a builtin's name; if it does, that name is a
segment the caller fills in.

## 3. No single-call-site functions without a good reason

Do not split a body into a helper that has exactly one caller; inline it. A
function earns its existence by being called from more than one place (or being
a deliberate, tested, `pub` library entry). The one accepted reason is a missing
language feature that forces the split (for example, a construct the checked-in
parser cannot express in one body). When you do that:

- put a comment at the helper naming the missing feature, and
- **report it to the user in your task summary**, so it can be undone when the
  feature lands.

## 4. Tests belong in the lint, not in fixtures

**A lint's tests are `.test` assertions in its own file.** Each assertion runs the lint's driver
(`lint_with_messages(src, OfCall(my_lint))`, `lint_with_unfilled`, `lint_with_filled_messages`, ...) on one small source
string, running only that lint, and checks the messages, so the flagged shape, the near-miss and the message text sit beside the
code that produces them and run in-process with the file's other tests. A lint over one kind of expression (a function of one node, run by a helper in `lint.aipl`) is tested with `lint_str(src)` from `lint.aipl`, which runs every lint and returns the messages, so its snippets must be ones no other lint objects to. The three kinds:

- **Flagged:** `assert(driver("fn f(..) {..}", lint_fn)? == [message(..)])`, what the lint says of the shape.
  The driver is `lint_with_unfilled(src, OfCall(my_lint))`, which resolves every builtin as if imported and
  returns the hits as the lint made them; `lint_with_messages` writes each builtin as its own name
  with no import named. A lint's tests are about the shape it
  finds, never about the file's imports (aliasing and the import hint are the framework's, tested in
  `lint_hit.aipl` and `spelling.aipl`), so a test needs no `import` line. See `len_gt_zero.aipl`.
- **Not flagged:** `assert(driver("fn f(..) {..}", lint_fn)? == [])` for every near-miss, each with a comment
  saying *why* it must be left alone. These are most of a lint's tests; write the near-misses first.
- **`#[allow]` and the rewrite agree:** helper functions declared in the test block, the longhand carrying
  `#[allow]`, and an assert that both spellings give the same answer. Keep this only when the advice could be
  wrong about meaning; a struct or variant it needs cannot be declared in a test block, so such a case stays a
  fixture.

A source string with `"""` raw blocks holds quotes and backslashes without escapes. The lint function never
sees `#[allow]` (the squelch is applied by the driver in `lint.aipl`), so a snippet that carries the marker
does not belong in these assertions.

**Do not add the per-lint fixtures** (`err_<lint>`, `<lint>_allow`, `<lint>_not_flagged` under
`tests/cases/lints/`). What stays under `tests/cases/lints/` covers the *infrastructure* only: that a hit is
rendered as a diagnostic with the import hint filled in, that `#[allow]` squelches a line and survives
`aipl check --fix`, and that a lint's hit points at one line. `allow_squelch.aipl` and the
`return_loop_find_if` triple are those; add one only for a behavior the drivers in `lint_hit.aipl` do not
exercise.

## 5. Finish

Each lint file needs `.test` blocks (compiler AIPL must be well-tested; section 4 says what they
hold), a registration, and a `DOGFOOD_SOURCE_FILES` entry. No per-lint fixtures. Run `aipl check --from-git-diff` over what the change touched as the pre-flight, then `cargo handoff` once.
