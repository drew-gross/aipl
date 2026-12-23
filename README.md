# AIPL

A statically typed, value-semantics language with typed effects and a Cranelift backend.
The compiler is written in Rust and dogfoods the language: its own parser,
lexer, formatter and a growing share of its builtins are AIPL programs under
`crates/`, compiled into the compiler and called through the FFI.

The language guide is under `guide/`, and the generated documentation
site under `docs/` (open `docs/index.html`) shows it above the reference to
every `# ..` doc comment in the compiler's own AIPL sources. The
`tests/cases/**/*.aipl` corpus is the other place to look: each case is a real
program alongside the output it produces.

## Getting started

```
cargo build
./target/debug/aipl run   [-- args...]       # build `main` from ./main.aipl into a temporary native binary and run it
./target/debug/aipl run --jit [-- args...]   # compile and execute it in-process instead
./target/debug/aipl build file.aipl -o app   # link a native executable
./target/debug/aipl check [path...] [--fix]  # run every fn's tests; --fix formats and refreshes stale sections
./target/debug/aipl report file.aipl         # allocations, instructions, binary size and per-function counts for one run
./target/debug/aipl docs  [path...] -o dir   # write the HTML documentation site
./target/debug/aipl lsp                      # serve the Language Server Protocol (editors spawn this)
```

## Editor support

`editors/vscode/` is a VS Code extension: highlighting from the generated
TextMate grammar, and everything else — go to definition (across files),
find references, hover with the declaration's `# ..` docs, the outline, format-on-save, and
diagnostics — from `aipl lsp`, the language server built into the compiler
(`crates/aipl-lsp`). The editor spawns the `aipl` the project carries, so what
it reports is what `aipl check` reports. Any LSP-speaking editor can use the
same server.

## Where the string rules live

The string rules are declared once in
`crates/aipl-codegen/src/lex_aipl.aipl` (escape sets, delimiters, dedent),
decoding in `builtin_unescape.aipl`, dedent in `process_raw_string.aipl`. The VS Code
grammar under `editors/` is generated from the same rule table.
