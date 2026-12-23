# Keyword-argument expansion in AIPL

## Context

`load_queue` (`crates/aipl-loader/src/lib.rs`) is the last Rust step of loading: the dogfooded
`load_program` (`load_program.aipl`) returns the merged `items`, and `kwargs::expand_keyword_args`
(`crates/aipl-loader/src/kwargs.rs`, ~1850 lines) then rewrites every call so that keyword
arguments and omitted keyword parameters are plain positional arguments, and also reports a
malformed struct spread (`refuse_struct_spread`: two spreads, one not first, an undeclared struct),
rewrites a case written as a type argument
(`x.as_case::<C>()`), and records where each keyword argument was written (`FileSource.keyword_uses`,
read by the language server). Nothing downstream sees a `KwArg` or a spread.

The pass works on `ast::Expr`; `ast.aipl`/`expr.aipl` already hold the same tree in AIPL
(`map_subexprs`, `mapped`, `descendants`, `subexprs`), and `load_files`/`load_program` already
produce the items it reads. The port moves the pass to the end of `load_program`, deletes
`kwargs.rs`, and makes `load_queue` a conversion of what AIPL returns.

What it reads, by function in `kwargs.rs`:

- **Registration** (`expand_keyword_args`' head, `FnKwInfo`, `case_params`, `ctor_name`,
  `builtin_kw_infos`): per function and per variant case, the positional names, the keyword
  parameters with their defaults, which are `k?: T`, and the annotation for a call-site binding.
  Declaration errors (positional after keyword, `k?` default not `none`, a default reading a later
  parameter). Builtins' infos come from parsing `BUILTIN_SIGNATURES`.
- **Calls** (`expand_call_args`, `fill_defaults`, `expanded_defaults`, `mentionable`,
  `case_written_as_type`): memoized expanded defaults with cycle detection, hoisting of arguments a
  default reads, `some(..)` wrapping for `k?`.
- **Walk** (`expand_expr`, `expand_all`): the recursion with the set of locals.

## Committed decisions

- The pass runs inside `load_program`, after constants are substituted, on AIPL `Item`s; Rust
  receives items with no `KwArg` and no spread, exactly as now.
- State the Rust `Expander` mutates (memoized defaults, the `expanding` stack, counters, the name
  supply, `keyword_uses`) is a struct threaded through the walk and returned beside the result;
  nothing is global.
- Registration lives in `keyword_info.aipl`: `KeywordInfo` (positional names, keyword parameters,
  every parameter with its call-site annotation), `keyword_info(params)`, `keyword_infos(items)`
  (functions by name, a case's constructor as `Case@Variant`) and `builtin_keyword_infos(signatures)`.
  The builtins' text is `BUILTIN_SIGNATURES`, which only Rust holds, so `load_program` takes it as an
  argument.
- `Names` gets an AIPL implementation beside the pass (the Rust one stays while typed passes use it).
- `keyword_uses` travel back to Rust as a `LoadedProgram` field the FFI conversion files under each
  `FileSource`.
- Error text and spans stay byte-for-byte; the existing cases pin them.

## Stages

Each ends at a green `cargo handoff`. 3 → 4 in order; 2 and 5 last. The spreads themselves are
already AIPL (`spreads.aipl`, run by `load_program` over the merged items); parameter declaration
checks are already `params_of` (`params.aipl`).

### 2. Spread diagnostics

- [ ] `refuse_struct_spread` moves into `spreads.aipl` as diagnostics attributed to the file that
  holds the literal (the pass has no per-file attribution yet; `Diagnostic.file` needs it).
- [ ] The Rust `refuse_struct_spread` and `is_spread` are deleted.

### 3. Calls and defaults

- [ ] `expanded_defaults`, `expand_call_args`, `fill_defaults`, the type-argument case.

### 4. Walk and wiring

- [ ] `expand_expr` over every `ExprKind`; the driver over the items; defaults stored back into
  signatures and variant payloads.
- [ ] `load_program` takes `BUILTIN_SIGNATURES` and calls the pass; `LoadedProgram` carries
  `keyword_uses`; `ffi_ast.rs` files them.
- [ ] `kwargs.rs` is deleted, `load_queue` only converts.
- Watch: a bootstrap round (`cargo handoff --regen-ir`) once the AIPL pass exists but before Rust
  stops calling its own.

### 5. Leftovers

- [ ] `Names::of_expr` / `rename_params` still used by Rust passes: note in `CLAUDE_TODO.txt` or port.
- [ ] Comments that mention `kwargs.rs` are updated (grep).

## Done when

`crates/aipl-loader/src/kwargs.rs` does not exist, `load_queue` converts what `load_program`
returns, and `cargo handoff` is green with no changed `--- check --compile ---` text.
