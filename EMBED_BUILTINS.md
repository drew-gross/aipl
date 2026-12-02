# Embedding the builtins

## Context

The AIPL-implemented builtins (`crates/aipl-mono/src/builtin_*.aipl`) used to be read from disk when a
program that reached them was compiled, from a directory fixed when the compiler was built. A
compiler built on one machine and run on another could not find them, and they were outside every
project, which `DESIGN_PRINCIPLES.md` §7 rules out. The compiler has to carry them.

All 95 are now embedded in `builtin_table.aipl` (`embed NAME_SOURCE: str from "...";`, one per file,
carried on the entry as `source`), and `load_files` loads a `Builtin` from the table and reads no
file for it. The host that builds the artifact supplies the files to embed (`DOGFOOD_EMBEDDED_FILES`).

## Committed decisions

- **A builtin keeps its real path** (`SOURCE_DIR`, `aipl-mono/src/`): it is the name the loader's
  file table, diagnostics and the language server go by, and where the one builtin that imports
  compiler sources by path finds them. Nothing is read from it for a builtin's own text.
- **An unembedded builtin is a compiler bug**, reported as one, not a reason to read a file.
- **The language server opens a copy.** A builtin's text has no file to open, so go-to-definition
  writes it to the documentation directory, read-only, as it does for a native builtin.

## Open questions

- **`builtin_parse_json.aipl` imports the compiler's own sources by path** (`grammar.aipl`,
  `lexer.aipl`, `cst.aipl`, `parse.aipl`, `unescape.aipl`, and what they import). They are read from
  the tree the compiler was built in, so `parse` in `json` still needs it. Embedding them, or
  restructuring that builtin so it does not import them, settles it.
- **The edit-rebuild cost.** Editing a builtin now changes the artifact, which `fill_staged_ir`
  picks up through `checked_in_ir_is_current` and not by file time, since the builtin files are not in
  `DOGFOOD_SOURCE_FILES`.

## Stages

### 2. The remaining reads

- [ ] `builtin_parse_json.aipl` no longer reads the compiler's sources from the build tree
- [ ] `SOURCE_DIR` is a name only, and the compiler runs with `aipl-mono/` absent

## Done when

The compiler reads no builtin source, and nothing a builtin imports, from outside the project it was
run in, and `cargo handoff` is green with this doc deleted.
