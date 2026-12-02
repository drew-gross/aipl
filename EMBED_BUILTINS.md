# Embedding the builtins

## Context

The AIPL-implemented builtins (`crates/aipl-mono/src/builtin_*.aipl`) are read from disk when a
program that reaches them is compiled, from a directory fixed when the compiler was built
(`SOURCE_DIR` in `aipl-syntax/src/builtin.rs`). A compiler built on one machine and run on another
cannot find them, and they are outside every project, which `DESIGN_PRINCIPLES.md` §7 rules out.
The compiler has to carry them.

## Committed decisions

- **`embed` is the language feature the compiler uses to carry them.** `embed NAME: str from
  "./path";` is a top-level constant whose value is the text of a file. It reads like a top-level
  `let`: ALL_CAPS, optionally `pub`, importable, substituted by the loader so nothing past it sees
  one. Only `str` is taken, and only at the top level.
- **The path is resolved like an import's:** relative to the file that writes it, with `..` folded
  out, and refused outside the project root (a builtin source is exempt for now, as for imports).
  A source a host supplied has no file to read, so it cannot embed.
- **It is read by `load_files`**, the one place that touches a disk. The parser gives the constant an
  empty `str` and the path it names (`ConstDecl.embedded`); `load_files` fills in the text.

## Open questions

- **How the compiler embeds its own builtin sources.** The compiler is not loaded by `load_files`
  from a project; its builtins would be embedded when it is built. Whether that is Rust's
  `include_str!` over the same files, or an AIPL file that `embed`s each one and is compiled into the
  artifact, settles what `Builtin::source_path` returns.
- **What a builtin's path is once it is embedded.** Diagnostics, `trace` and `assert` name files by
  path, and an embedded source has no place on the user's disk.
- **The edit-rebuild cost.** `SOURCE_DIR`'s comment says `include_str!` rebuilds everything
  downstream on each edit to a builtin; a debug build may keep reading from the tree.

## Stages

### 2. The builtins

Decided by the open questions above.

## Done when

The compiler reads no builtin source from outside the project it was run in, and `cargo handoff` is
green with this doc deleted.
