# Builtin tags and the total enum dict

## Context

`Callee` (`builtin_table.aipl`) is one flat variant: a case per importable builtin, plus the
reserved names (`Some`, `Ok`, `Err`, `Assert`), the compiler's own rewrites (`Trace`, `Template*`,
`Random*`, `WithOrSelf`) and the non-builtin calls (`User(..)`, `Local(..)`, `Unresolved`).

`BUILTIN_TABLE` is a `BuiltinEntry[]` whose rows carry their own key (`arm: Print`). Every lookup
by callee is a `find_if` over ~230 rows (`table_entry`, `source_file`, `embedded_source`,
`lint_table()` users, `expr_text.aipl`), and returns `BuiltinEntry?` because most of `Callee`'s
cases have no row. Nothing proves a row's `arm` is unique, present for every builtin, or the
one its position suggests; `STEP_AND_COMPOUND_OPERATORS` is a second list for the operator flavors
Rust has no arm for, joined by `lint_table()`.

The aim: given a builtin's tag, find its entry in constant time and without a failure case; still
iterate every entry (`BUILTINS.values()$library`); and make an entry that disagrees with the
language unrepresentable (no per-arm fields that are all the same, no row for a missing tag).

## Committed decisions

- **`BuiltinTag`** is a payload-free variant, one case per table row (the step and compound
  operator flavors included). **`Callee`** becomes `Builtin(BuiltinTag) | Some | Ok | Err | Assert
  | Trace | TemplateConcat | TemplateInterp | RandomSeed | RandomSeedFromClock | WithOrSelf |
  User(name, is_method) | Local(name) | Unresolved`. A call to a builtin is `Call(.., Builtin(Map))`;
  a function value is `Ident(_, Builtin(IsSome))`.
- **`#@{K: V}`** is the total enum dict: exactly one `V` per case of a payload-free variant `K`,
  stored as a `V[]` indexed by the case's ordinal. It is a sigil of its own beside `#{}`, `#>{}`
  and `#<{}`; `@` reads as "at each key". `K` must be a variant whose cases all carry nothing
  (`BuiltinTag` qualifies).
  - **The literal** is `#@{Print: .., Put: .., ..}`, and its keys must be exactly the cases of `K`:
    a missing case is a compile error, as in a `match`, and so is a repeated one.
  - **Lookup is indexing**: `d[tag]` is `V`, not `V?`, because the type proves totality.
  - **Iteration** is `for (let tag, entry : d)`, plus `d.values()` and `d.entries()`, in the
    order the cases are declared.
- **`BuiltinEntry` loses `arm`**: the key is the tag. The step and compound flavors are ordinary
  entries whose `implementation` is set; the rows Rust reads are those without one, so Rust still
  has no arm for them, and `lint_table()` and `STEP_AND_COMPOUND_OPERATORS` go away.
- **Reverse lookups** (by library and import name, by source file) are `#{str: BuiltinTag}`
  dicts built once as constants from `BUILTINS.entries()`.
- **The Rust `Callee` stays flat.** `ffi_ast.rs` translates at the boundary
  (`Callee::from_case_name`), so Rust code does not move.

## Implementation shape (stage 1)

`#@{K: V}` is syntax over a builtin generic struct, as `T[,]` is over `Grid<T>`, not a new core `Type`:

- The type lowers to `__builtin_EnumDict<K, V>`, a prelude struct (`aipl-syntax`) holding
  `keys: K[]` and `values: V[]` in the order of `K`'s cases. `EnumDict` is importable from
  `builtins` for the builtin files that construct one.
- The literal `#@{A: x, B: y}` lowers to `enum_dict([A, B], |key| match (key) { A => x, B => y })`
  (`enum_dict_literal`, `brace_entry.aipl`). The keys are passed as written and sorted by ordinal;
  the `match` makes them exactly the variant's cases, each once, with `match`'s own diagnostics.
- `d[k]` is rewritten in the checker (`ExprKind::Index`, `pin.rs`) to a call of `enum_dict_at`,
  typed `V`. The element is read as a one-element slice taken `nonempty`, so no `V?` is unwrapped.
- `case_ordinal` is the one intrinsic (`Callee::CaseOrdinal`, codegen reads the tag).
- The loader brings `enum_dict` and `enum_dict_at` into a file that names the type or writes the
  literal (`syntax_builtins`, `builtin_files.aipl`).
- Messages that print the type say `__builtin_EnumDict`; write the sigil in them only if a test pins one.

## Decisions left to the moment

- The FFI boundary (`ffi_ast.rs`) is translated however fits when stage 2 reaches it.
- The literal's totality check reuses `match` exhaustiveness where it can.
- Compile time of the 230-entry literal does not gate the change. Measure it at stage 3 and
  report it: if it is substantially worse, Drew prioritizes optimizations.

## Stages

Each ends at a green `cargo handoff`. 2 depends on 1; 3 depends on 2.

### 1. `#@{K: V}` on a small enum

Goal: the type, its literal, indexing and iteration exist and are exercised, with nothing using them
in the compiler yet. The type, the literal and `d[k]` work (`tests/cases/enum_dict/`); what is left:

- [ ] The tmlanguage highlights the sigil (the checked-in grammar is generated from the lexer's rules; handoff says if it is stale)
- [ ] `K` must be a variant whose cases all carry nothing: the prelude struct's bound is `any` (a `variant` bound on a struct's parameter reads as an unknown type), so `#@{i64: str}` as a type is accepted until a literal or index meets it
- [ ] `for (let key, value : d)` and an `entries()` method; today iteration is over the `keys` and `values` fields, in declaration order
- [ ] `d[k]` on a dict held in a generic function, and an enum dict as a struct field, are exercised by cases

Watch: editing an embedded builtin file regenerates the artifact only if a dogfooded source is newer;
touch `builtin_table.aipl` to force it. `is_builtin_type` in `load_files.aipl` mirrors
`IMPORTABLE_BUILTIN_TYPES`.

### 2. Split `Callee` and `BuiltinTag`

Goal: `Callee` is `Builtin(BuiltinTag) | ..`, with the table still a row list.

- [ ] `BuiltinTag` with a case per row of `BUILTIN_TABLE` and `STEP_AND_COMPOUND_OPERATORS`
- [ ] `Callee` rewritten; the boundary translation in `ffi_ast.rs`
- [ ] Every lint and pass that matches a builtin callee updated (`Call(_, args, _, Map)` becomes
      `Call(_, args, _, Builtin(Map))`); let the failing-test list enumerate the sites
- [ ] `lint/spelling.aipl`'s `Need` holds a tag

Watch: `is_method_callable` and the other matches over `Callee`; the `Spelled`/`Named` advice
carries tags.

### 3. The table as a `#@{K: V}`

Goal: `BUILTINS: #@{BuiltinTag: BuiltinEntry}`, with no `find_if` by tag left.

- [ ] `BUILTINS` as one literal keyed by tag; `arm` dropped from `BuiltinEntry`
- [ ] `table_entry` returns `BuiltinEntry` for a tag; a `Callee` lookup matches `Builtin(tag)`
- [ ] The reverse-lookup dicts; `builtin_imported`, `canonical_name`, `callee_implemented_in`
      read them
- [ ] `lint_table`, `STEP_AND_COMPOUND_OPERATORS` and `operator_entries` rebuilt from `BUILTINS`
- [ ] `builtin_table()` (the Rust-facing function) rebuilds its rows from `entries()`

Watch: the Rust-facing rows must keep the table's order; `distinct` over tags is now a type fact.

## Done when

No `find_if` over the builtin table by tag remains, `table_entry` on a tag returns `BuiltinEntry`
without `?`, `BuiltinEntry` has no key field, and `checked_in_ir_is_current` and `cargo handoff` are green.
