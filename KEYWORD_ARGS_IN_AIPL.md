# Keyword-argument expansion in AIPL

## Context

`load_queue` (`crates/aipl-loader/src/lib.rs`) is the last Rust step of loading: the dogfooded
`load_program` (`load_program.aipl`) returns the merged `items`, and `kwargs::expand_keyword_args`
(`crates/aipl-loader/src/kwargs.rs`, ~1850 lines) then rewrites every call so that keyword
arguments and omitted keyword parameters are plain positional arguments, and also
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
- The names the pass invents (`__kw$N_a`, `__kwarg$N`) come from a `Supply` the walk threads, one
  counter for the whole program; `$` is not a name a file can write, so none can be a user's.
  (The Rust `Names` stays for the typed passes.)
- A call's pieces take everything they read (the callee's info, its defaults already expanded) so
  the memo and the cycle check live in the walk, which is what expands a default.
- `keyword_uses` travel back to Rust as a `LoadedProgram` field the FFI conversion files under each
  `FileSource`.
- Error text and spans stay byte-for-byte; the existing cases pin them.

## Stages

Each ends at a green `cargo handoff`. 4 then 5. The spreads themselves are
already AIPL (`spreads.aipl`, run by `load_program` over the merged items); parameter declaration
checks are already `params_of` (`params.aipl`).

### 4. Walk and wiring

- [ ] `expand_expr` over every `ExprKind`, calling `expand_call_args` (`keyword_calls.aipl`) at each
  call with the callee's `KeywordInfo` and its expanded defaults, wrapping the call in the returned
  `wrappings` (outermost first), threading the `Supply`, and collecting the `KeywordUse`s; a case
  written as a type argument goes through `case_constructor`; a bare reference to a function with
  keyword parameters, a `KwArg` outside a call and a keyword argument to a function-typed local are
  refused here.
- [ ] `expanded_defaults`: a function's keyword defaults expanded, memoized, with the cycle error
  (`cycle in keyword-parameter defaults: a -> b -> a`); the parameters declared before a default are
  its locals.
- [ ] The driver over the items; defaults stored back into signatures and variant payloads.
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
