//! What a *tool* needs to know about AIPL source, as opposed to what a compiler
//! needs: where each name is declared, what it is, what it says about itself,
//! and where else it is mentioned.
//!
//! A docs site generator, an editor extension with go-to-definition, and a
//! language server all want the same two things, and none of them wants to
//! parse AIPL to get them. So they are gathered once here:
//!
//! - [`Symbol`] — every top-level declaration: its kind, its rendered
//!   signature, its `# ..` documentation, whether it is `pub`, and the span of
//!   the *name* (what an editor jumps to).
//! - [`Import`] — every imported name, its local spelling when aliased, and
//!   where it came from. This is what makes go-to-definition cross files.
//!
//! What is *not* here is the third thing an editor needs: which name a cursor
//! offset is sitting on. That is a question about tokens rather than about
//! declarations, and the token stream already answers it — `aipl_lsp` asks
//! `aipl_parser::token_scopes` for the identifier at the offset, then asks
//! this crate about the name. Keeping it out means nothing here has to lex.
//!
//! and one thing that is about no symbol at all: [`FileIndex::module_doc`], the
//! `# ..` block at the top of the file, which documents the file itself.
//!
//! # Where the positions come from
//!
//! The AST is the source of names, kinds, signatures and docs. It is *not* the
//! source of positions: no item in `aipl_syntax::ast` carries a span — only
//! `ImportName` does — because the compiler never needed one. Rather than widen
//! the AST, positions are read from the token stream, which has them exactly.
//!
//! That works because a declaration's shape is unmistakable *in tokens*: an item
//! is introduced by the keyword `fn`, `struct` or `variant`, and the identifier
//! after it is the declared name. A keyword token is a keyword — the lexer has
//! already decided, so the `fn` inside a string or a comment is not one — and
//! none of the three can appear anywhere but at the head of an item. Introducers
//! and AST items are then both in source order, so they zip: the *n*th
//! introducer belongs to the *n*th non-import item. Nothing is matched by name,
//! so two declarations sharing a name (an error the compiler reports separately)
//! cannot cross-wire the index.
//!
//! # What is not here yet
//!
//! Struct fields and function parameters are not symbols — only top-level items
//! and variant cases are. Fields are the obvious next layer and want the same
//! treatment (a name token at a known position inside the declaration); they are
//! left out rather than guessed at. Nothing here resolves types, so "go to the
//! definition of this type" works only because a type is written as a name that
//! is also a declaration.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aipl_syntax::ast::{Item, Program, Type};
use aipl_syntax::{type_name, Error, Span};

/// What a declaration is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SymbolKind {
    Function,
    Struct,
    Variant,
    /// One case of a `variant` — `Circle` in `variant Shape = Circle(i64)`.
    /// Its own kind rather than a field of [`SymbolKind::Variant`] because a
    /// case is what source *mentions*: a constructor call and a match pattern
    /// both name the case, not the variant.
    Case,
    /// A top-level `let NAME = <literal>;`.
    Constant,
}

/// One top-level declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub kind: SymbolKind,
    /// The declaration rendered on one line — `fn add(a: i64, b: i64) -> i64`,
    /// `variant Shape`, `Circle(i64)`. What a hover shows above the docs, and
    /// what a docs page uses as a heading.
    pub detail: String,
    /// The declaration's documentation: its `# ..` lines, joined with newlines,
    /// the `# ..` lines above the declaration. `None` when it is
    /// undocumented.
    pub doc: Option<String>,
    /// Declared `pub`, and so importable by another file. Always false for a
    /// case, whose visibility is its variant's.
    pub is_pub: bool,
    /// The span of the declared *name* — where "go to definition" lands, and
    /// what an editor highlights when renaming.
    pub name_span: Span,
    /// For a [`SymbolKind::Case`], the variant it belongs to.
    pub parent: Option<String>,
    /// For a [`SymbolKind::Case`] whose payload documents any of its slots, a
    /// [`SymbolKind::Function`] that documents any of its parameters, or a
    /// [`SymbolKind::Struct`] that documents any of its fields: every slot, parameter or
    /// field, in order, as it is spelled in `detail`, with its own `# ..`
    /// lines. Empty for every other kind — and for one that documents none, so a docs
    /// page lists them only where there is something to say.
    pub slots: Vec<Slot>,
}

/// One payload slot of a documented case, parameter of a documented function, or field of a
/// documented struct — see
/// [`Symbol::slots`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    /// The slot as `detail` spells it: `min: u64 = ..`, or a bare type.
    pub detail: String,
    /// The slot's `# ..` lines, joined with newlines. `None` for a slot without
    /// any — its neighbours' docs are why the list exists.
    pub doc: Option<String>,
}

/// One name brought into a file by an `import`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    /// The name as the *defining* file spells it — what to look up over there.
    pub name: String,
    /// The name as *this* file spells it: the alias when there is one
    /// (`equal as ==` binds `==`), otherwise the same as `name`.
    pub local: String,
    /// The file it came from, or `None` for a builtin library.
    pub from: Option<String>,
    /// The builtin library it came from (`builtins`, `json`), or `None` for a file.
    pub library: Option<String>,
    pub span: Span,
    /// Where the import's source is written: the quoted path, or the library's name.
    pub source_span: Span,
}

/// Everything one file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIndex {
    pub path: PathBuf,
    /// The file's own documentation: the `# ..` block at the top of it that a
    /// blank line detaches from whatever follows, and so documents no
    /// declaration. `None` when the file opens with anything else.
    ///
    /// It is a file-level answer rather than a symbol because it is about no
    /// symbol — which is also why a docs page shows it above the declarations
    /// rather than among them.
    pub module_doc: Option<String>,
    pub symbols: Vec<Symbol>,
    pub imports: Vec<Import>,
    /// Where each `.test`, `.benchmark` and top-level `test({ .. })` or `benchmark({ .. })` block
    /// is written, in source order: from the `.` of `.test(` (the `test` of a top-level block)
    /// through the `)` that closes it, and nothing outside that. A helper declared inside a block
    /// is inside its range.
    pub test_blocks: Vec<Span>,
}

impl FileIndex {
    /// Index `src` as the contents of `path`.
    ///
    /// Trailing `--- section ---` blocks are stripped first, so a test-case file
    /// indexes as the AIPL it contains. Fails only when the source does not
    /// parse; nothing here needs the file to compile, link or run, so a file
    /// with type errors still indexes — which is most of what an editor is
    /// looking at.
    ///
    /// **The caller must have installed the parser hooks**
    /// (`aipl::install_parser_hooks`, idempotent) before the first call: the
    /// parser reaches its dogfooded AIPL helpers through them and has no native
    /// fallback. Installing a process-global is the host's decision, so this
    /// library does not make it.
    pub fn parse(path: impl Into<PathBuf>, src: &str) -> Result<FileIndex, Error> {
        let path = path.into();
        let stripped = aipl_parser::strip_test_sections(src);
        let program = aipl_parser::parse(stripped)?;
        Ok(FileIndex {
            path,
            module_doc: program.doc.clone(),
            symbols: symbols(&program, stripped),
            imports: imports(&program),
            test_blocks: test_blocks(&program),
        })
    }

    /// The declaration named `name`, if this file has one.
    pub fn define(&self, name: &str) -> Option<&Symbol> {
        self.symbols.iter().find(|s| s.name == name)
    }

    /// The import that binds `name` in this file, if any.
    pub fn import_of(&self, name: &str) -> Option<&Import> {
        self.imports.iter().find(|i| i.local == name)
    }

    /// Every symbol, in source order — the document outline an editor shows.
    /// Cases follow their variant, which is the order they are declared in.
    pub fn outline(&self) -> &[Symbol] {
        &self.symbols
    }
}

/// A set of indexed files, so a lookup can cross file boundaries.
#[derive(Debug, Clone, Default)]
pub struct Index {
    files: BTreeMap<PathBuf, FileIndex>,
}

impl Index {
    pub fn new() -> Index {
        Index::default()
    }

    /// Index `src` under `path`, replacing any previous index for it — an
    /// editor re-indexes the file it is editing on every keystroke it can
    /// afford to.
    pub fn add(&mut self, path: impl Into<PathBuf>, src: &str) -> Result<(), Error> {
        let file = FileIndex::parse(path, src)?;
        self.files.insert(file.path.clone(), file);
        Ok(())
    }

    /// Put an already-indexed file under its own path, replacing any previous
    /// index for it. [`Index::add`] without the parse, for a caller that keeps
    /// the [`FileIndex`]es it has built and so does not pay for one twice.
    pub fn insert(&mut self, file: FileIndex) {
        self.files.insert(file.path.clone(), file);
    }

    pub fn file(&self, path: impl AsRef<Path>) -> Option<&FileIndex> {
        self.files.get(path.as_ref())
    }

    pub fn files(&self) -> impl Iterator<Item = &FileIndex> {
        self.files.values()
    }

    /// The declaration of `name` as `file` sees it, and the file that declares
    /// it — go-to-definition, given a name.
    ///
    /// Resolution order is the one the loader uses: a name declared in this file
    /// wins, and otherwise an `import` says which file to look in. A name
    /// imported `from builtins`, or from a file this index has not been given,
    /// resolves to nothing — the caller is told "no definition", which is the
    /// honest answer rather than a guess. (A builtin is [`builtin`]'s to answer.)
    ///
    /// Takes a *name* rather than a cursor offset. Turning an offset into a name
    /// wants every identifier occurrence in the file, which is a token-stream
    /// question and no longer asked here; an editor that needs it can lex.
    pub fn definition_of<'a>(
        &'a self,
        file: &'a FileIndex,
        name: &str,
    ) -> Option<(&'a Path, &'a Symbol)> {
        if let Some(sym) = file.define(name) {
            return Some((file.path.as_path(), sym));
        }
        let import = file.import_of(name)?;
        let from = import.from.as_ref()?;
        // An import path is relative to the importing file's directory, exactly
        // as the loader resolves it.
        let dir = file.path.parent().unwrap_or_else(|| Path::new(""));
        let target = self.file(dir.join(from))?;
        let sym = target.define(&import.name)?;
        Some((target.path.as_path(), sym))
    }
}

/// A builtin as a tool shows it: the declaration, and where it is written when
/// it is written in AIPL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Builtin {
    /// The file the builtin is implemented in, with that file's source (which a
    /// caller needs to turn `symbol.name_span` into a position). `None` for a
    /// builtin the compiler expands itself — it has a signature and docs but
    /// nowhere to go.
    pub file: Option<(PathBuf, String)>,
    pub symbol: Symbol,
}

/// The builtin `library` spells `name` (`len`, not `__builtin_len`; `parse` in `json`).
///
/// One implemented in AIPL is read from its own source file, so the signature
/// and docs are the ones in the file and the definition is a place in it. Any
/// other comes from its declaration in [`aipl_syntax::BUILTIN_SIGNATURES`], or failing
/// that the description in [`aipl_syntax::builtin`], with no place. `None` when
/// `name` is no builtin, or when the source of an AIPL-implemented one cannot be
/// read or parsed — nothing is guessed in its place.
///
/// **The caller must have installed the parser hooks**, as for
/// [`FileIndex::parse`].
pub fn builtin(library: &str, name: &str) -> Option<Builtin> {
    builtin_definition(aipl_syntax::builtin::Builtin::named_in(library, name)?)
}

/// As [`builtin`], for a builtin named by its canonical name less the `__builtin_` prefix
/// (`parse_json` for the `json` library's `parse`), which is how a resolved call or import names it.
pub fn builtin_canonical(name: &str) -> Option<Builtin> {
    builtin_definition(
        aipl_syntax::builtin::Builtin::all()
            .iter()
            .find(|b| b.callee.import_name() == name)?,
    )
}

fn builtin_definition(found: &'static aipl_syntax::builtin::Builtin) -> Option<Builtin> {
    let name = found.name();
    match found.definition {
        aipl_syntax::builtin::Definition::Aipl { .. } => {
            // The table carries the file's text; the path is the name the compiler gives the file.
            let path = found.source_path(Path::new(""))?;
            let source = found.source?.to_string();
            let symbol = parsed_builtin_source(&path, &source)?.define(name)?.clone();
            Some(Builtin {
                file: Some((path, source)),
                symbol,
            })
        }
        aipl_syntax::builtin::Definition::Declared => {
            let declaration = format!("__builtin_{}", found.callee.import_name());
            let mut symbol = declarations()?.define(&declaration)?.clone();
            // The declaration is spelled under the reserved canonical name,
            // which no program can write; show the name an import list does.
            symbol.detail = symbol.detail.replacen(&declaration, name, 1);
            symbol.name = name.to_string();
            Some(Builtin { file: None, symbol })
        }
        aipl_syntax::builtin::Definition::Described { signature, doc } => Some(Builtin {
            file: None,
            symbol: Symbol {
                name: name.to_string(),
                kind: SymbolKind::Function,
                detail: signature.to_string(),
                doc: Some(doc.to_string()),
                is_pub: true,
                name_span: 0..0,
                parent: None,
                slots: Vec::new(),
            },
        }),
    }
}

/// The index of a builtin's source file, parsed once per distinct text.
///
/// Several builtins share a file and a program names the same builtin at every
/// call, so a language server asks for the same file's index hundreds of times
/// while it reads one program. The text is compared rather than trusted, so an
/// edit to the file is seen on the next request.
fn parsed_builtin_source(path: &Path, source: &str) -> Option<std::sync::Arc<FileIndex>> {
    type Parsed = Option<std::sync::Arc<FileIndex>>;
    static PARSED: std::sync::Mutex<BTreeMap<PathBuf, (String, Parsed)>> =
        std::sync::Mutex::new(BTreeMap::new());
    let mut cache = PARSED.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((seen, parsed)) = cache.get(path) {
        if seen == source {
            return parsed.clone();
        }
    }
    let parsed = FileIndex::parse(path, source).ok().map(std::sync::Arc::new);
    cache.insert(path.to_path_buf(), (source.to_string(), parsed.clone()));
    parsed
}

/// [`aipl_syntax::BUILTIN_SIGNATURES`] indexed, once: the declarations the
/// checker types the compiler's own builtins by. `None` if it does not parse,
/// which the checker, parsing the same text, would have stopped on first.
fn declarations() -> Option<&'static FileIndex> {
    static INDEX: std::sync::OnceLock<Option<FileIndex>> = std::sync::OnceLock::new();
    INDEX
        .get_or_init(|| {
            FileIndex::parse("<builtin signatures>", aipl_syntax::BUILTIN_SIGNATURES).ok()
        })
        .as_ref()
}

/// Where each test block of `program` is written, as the parser recorded it on the function the
/// block becomes.
fn test_blocks(program: &Program) -> Vec<Span> {
    let mut blocks: Vec<Span> = program
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => f.attribute.clone(),
            _ => None,
        })
        .collect();
    blocks.sort_by_key(|block| block.start);
    blocks
}

/// Every declaration in `program`, in source order.
///
/// Each name's span comes straight off the AST: a declaration carries its name
/// as a [`SpanStr`](aipl_syntax::SpanStr), so there is nothing to recover. This
/// used to walk the token stream alongside the items, zipping the two by
/// position — which cost this crate a second lex of every file and could
/// desynchronize, in which case a symbol was dropped rather than given a wrong
/// position. Neither hazard exists now.
fn symbols(program: &Program, src: &str) -> Vec<Symbol> {
    let mut out = Vec::new();
    for item in &program.items {
        match item {
            Item::Fn(f) => {
                // The functions a `.test` block, its helpers and a `.benchmark` block become
                // have names the source never spells, and are private to their test, so
                // they are not indexed. Neither is the function carrying a top-level
                // `benchmark({ .. })`, which no source names.
                if f.visibility.is_test_code()
                    || matches!(f.visibility, aipl_syntax::ast::Visibility::BlockCarrier)
                {
                    continue;
                }
                let name_span = f.name.span.clone();
                // The parameters are listed one by one only when one has docs of its own,
                // as a case's slots are.
                let slots = if f.sig.params.iter().any(|p| p.doc.is_some()) {
                    f.sig
                        .params
                        .iter()
                        .map(|p| Slot {
                            detail: slot_detail(
                                Some(&p.name),
                                &p.ty,
                                p.implicit_some,
                                p.default.as_ref(),
                                src,
                            ),
                            doc: p.doc.clone(),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                out.push(Symbol {
                    name: f.name.text.clone(),
                    kind: SymbolKind::Function,
                    detail: fn_detail(f, src),
                    doc: f.doc.clone(),
                    is_pub: f.visibility.is_pub(),
                    name_span,
                    parent: None,
                    slots,
                });
            }
            Item::Struct(s) => {
                // The fields are listed one by one only when one has docs of its own, as a
                // function's parameters are.
                let slots = if s.fields.iter().any(|f| f.doc.is_some()) {
                    s.fields
                        .iter()
                        .map(|f| Slot {
                            detail: slot_detail(
                                Some(&f.name.text),
                                &f.ty,
                                false,
                                f.default.as_ref(),
                                src,
                            ),
                            doc: f.doc.clone(),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                out.push(Symbol {
                    name: s.name.text.clone(),
                    kind: SymbolKind::Struct,
                    detail: format!("struct {}{}", s.name, type_vars(&s.type_vars)),
                    doc: s.doc.clone(),
                    is_pub: s.is_pub,
                    name_span: s.name.span.clone(),
                    parent: None,
                    slots,
                });
            }
            Item::Variant(v) => {
                out.push(Symbol {
                    name: v.name.text.clone(),
                    kind: SymbolKind::Variant,
                    detail: format!("variant {}{}", v.name, type_vars(&v.type_vars)),
                    doc: v.doc.clone(),
                    is_pub: v.is_pub,
                    name_span: v.name.span.clone(),
                    parent: None,
                    slots: Vec::new(),
                });
                for case in &v.cases {
                    // A named slot shows its name, and a keyword slot its
                    // default — `Many(Rule<K>, min: u64 = 0)` says far more
                    // about how the case is constructed than three bare types
                    // do.
                    let payload = case
                        .payload
                        .iter()
                        .map(|p| {
                            slot_detail(
                                p.name.as_deref(),
                                &p.ty,
                                p.implicit_some,
                                p.default.as_ref(),
                                src,
                            )
                        })
                        .collect::<Vec<_>>();
                    let detail = if payload.is_empty() {
                        case.name.text.clone()
                    } else {
                        format!("{}({})", case.name, payload.join(", "))
                    };
                    // The slots are listed one by one only when some slot has
                    // docs of its own — otherwise `detail` already says it all.
                    let slots = if case.payload.iter().any(|p| p.doc.is_some()) {
                        payload
                            .iter()
                            .zip(&case.payload)
                            .map(|(detail, p)| Slot {
                                detail: detail.clone(),
                                doc: p.doc.clone(),
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    out.push(Symbol {
                        name: case.name.text.clone(),
                        kind: SymbolKind::Case,
                        detail,
                        doc: case.doc.clone(),
                        is_pub: v.is_pub,
                        name_span: case.name.span.clone(),
                        parent: Some(v.name.text.clone()),
                        slots,
                    });
                }
            }
            // A refinement is listed as the variant it is declared as, with the
            // type it stands for in place of a list of cases.
            Item::Refinement(r) => {
                out.push(Symbol {
                    name: r.name.text.clone(),
                    kind: SymbolKind::Variant,
                    detail: format!(
                        "variant {}{} = {}",
                        r.name,
                        type_vars(&r.type_vars),
                        aipl_syntax::type_name(&r.target)
                    ),
                    doc: r.doc.clone(),
                    is_pub: r.is_pub,
                    name_span: r.name.span.clone(),
                    parent: None,
                    slots: Vec::new(),
                });
            }
            Item::Const(c) => {
                out.push(Symbol {
                    name: c.name.text.clone(),
                    kind: SymbolKind::Constant,
                    detail: const_detail(c, src),
                    doc: c.doc.clone(),
                    is_pub: c.is_pub,
                    name_span: c.name.span.clone(),
                    parent: None,
                    slots: Vec::new(),
                });
            }
            Item::Import(_) => {}
        }
    }
    out
}

fn type_vars(vars: &[aipl_syntax::ast::TypeParam]) -> String {
    if vars.is_empty() {
        return String::new();
    }
    let inner = vars
        .iter()
        .map(|v| match &v.default {
            Some(default) => format!("{}: {} = {}", v.name, v.bound.name(), type_name(default)),
            None => format!("{}: {}", v.name, v.bound.name()),
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("<{inner}>")
}

fn ty(t: &Option<Type>) -> String {
    match t {
        Some(t) => format!(" -> {}", type_name(t)),
        None => String::new(),
    }
}

/// A parameter or payload slot as its declaration spells it: `name: T`, a
/// keyword one `name: T = default`, an omittable one `name?: T = none` — whose
/// declared type is the `T?` the body sees, while the caller supplies a `T` —
/// and a bare `T` for an unnamed slot.
///
/// The default is the expression's own source text, exactly as written. The
/// AST holds it as an expression with no renderer of its own, and the author's
/// spelling is the one a reader wants anyway.
fn slot_detail(
    name: Option<&str>,
    ty: &Type,
    implicit_some: bool,
    default: Option<&aipl_syntax::ast::Expr>,
    src: &str,
) -> String {
    let Some(name) = name else {
        return type_name(ty);
    };
    let shown_ty = match (implicit_some, ty) {
        (true, Type::Optional(inner)) => type_name(inner),
        _ => type_name(ty),
    };
    let mark = if implicit_some { "?" } else { "" };
    match default {
        Some(e) => format!(
            "{name}{mark}: {shown_ty} = {}",
            &src[e.span.start..e.span.end]
        ),
        None => format!("{name}{mark}: {shown_ty}"),
    }
}

fn fn_detail(f: &aipl_syntax::ast::Function, src: &str) -> String {
    let params = f
        .sig
        .params
        .iter()
        .map(|p| {
            slot_detail(
                Some(&p.name),
                &p.ty,
                p.implicit_some,
                p.default.as_ref(),
                src,
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let effects = f
        .sig
        .effects
        .iter()
        .map(|e| format!(" !{e}"))
        .collect::<String>();
    format!(
        "{}fn {}{}({}){}{}",
        if f.visibility.is_pub() { "pub " } else { "" },
        f.name,
        type_vars(&f.sig.type_vars),
        params,
        effects,
        ty(&f.sig.return_ty)
    )
}

/// `pub let NAME: T = <literal>` — the declaration as written, with the value
/// read back out of the source so it reads exactly as the author spelled it.
fn const_detail(c: &aipl_syntax::ast::ConstDecl, src: &str) -> String {
    let annotation =
        c.ty.as_ref()
            .map(|t| format!(": {}", type_name(t)))
            .unwrap_or_default();
    format!(
        "{}let {}{} = {}",
        if c.is_pub { "pub " } else { "" },
        c.name,
        annotation,
        &src[c.value.span.start..c.value.span.end]
    )
}

fn imports(program: &Program) -> Vec<Import> {
    let mut out = Vec::new();
    for item in &program.items {
        let Item::Import(decl) = item else { continue };
        let (from, library) = match &decl.source {
            aipl_syntax::ast::ImportSource::Path(path) => (Some(path.clone()), None),
            aipl_syntax::ast::ImportSource::Builtins => {
                (None, Some(aipl_syntax::builtin::MAIN_LIBRARY.to_string()))
            }
            aipl_syntax::ast::ImportSource::Library(name) => (None, Some(name.clone())),
        };
        for n in &decl.names {
            out.push(Import {
                name: n.name.clone(),
                local: n.alias.clone().unwrap_or_else(|| n.name.clone()),
                from: from.clone(),
                library: library.clone(),
                span: n.span.clone(),
                source_span: decl.source_span.clone(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRC: &str = r#"import { wrapping_add as +, print } from builtins;
import { Cst, show as render } from "./cst.aipl";

struct Point { x: i64, y: i64 }

variant Shape<T: any> = Circle(i64) | Rect(i64, i64) | Empty

# Adds two integers.
pub fn add(a: i64, b: i64) -> i64 { a + b }

fn helper(n: i64) !prints -> i64 {
    print("hi");
    add(n, 1)
}
"#;

    /// The tests are this library's host, so they install the parser hooks the
    /// way a real one would. Idempotent, so every test can just call it.
    ///
    /// Every test goes through this or [`hosted_index`] rather than calling
    /// `Index::new` itself — one that forgot passed under `cargo test`, where
    /// the whole suite shares a process and some *other* test had already
    /// installed the hooks, and failed only under `cargo nextest`, which gives
    /// each test its own. Routing construction through here is what stops that
    /// being a thing to remember.
    fn hosted() {
        aipl_codegen::install_parser_hooks();
    }

    fn index() -> FileIndex {
        hosted();
        FileIndex::parse("src/demo.aipl", SRC).expect("indexes")
    }

    /// The offset of the `n`th *whole-word* occurrence of `needle`.
    ///
    /// Whole-word matters: a plain substring search finds `add` inside
    /// `wrapping_add` and `print` inside `!prints`, and would have this helper
    /// disagree with the index about which occurrence is which.
    fn nth(needle: &str, n: usize) -> usize {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        SRC.match_indices(needle)
            .filter(|(i, _)| {
                !SRC[..*i].chars().next_back().is_some_and(word)
                    && !SRC[i + needle.len()..].chars().next().is_some_and(word)
            })
            .nth(n)
            .expect("occurrence")
            .0
    }

    /// A test block is the attribute from its `.` through the `)` that closes it, in whatever form
    /// it is written, and the code before it on the same line is not part of it.
    #[test]
    fn a_test_block_runs_from_its_attribute_to_its_closing_paren() {
        hosted();
        let src = "fn f() -> i64 { 1 }.test({\n    assert(f() == 1);\n})\n\nfn g() -> i64 { 2 }.benchmark({\n    measure(\"g\", 0, |n| g());\n})\n\ntest({ assert(true); })\n";
        let written = FileIndex::parse("t.aipl", src).expect("indexes");
        let blocks: Vec<&str> = written
            .test_blocks
            .iter()
            .map(|b| &src[b.clone()])
            .collect();
        assert_eq!(
            blocks,
            vec![
                ".test({\n    assert(f() == 1);\n})",
                ".benchmark({\n    measure(\"g\", 0, |n| g());\n})",
                "test({ assert(true); })",
            ]
        );
        assert!(
            index().test_blocks.is_empty(),
            "a file with no test has no block"
        );
    }

    /// A file's own `# ..` block — the one a blank line detaches from what
    /// follows — is a file-level answer, not a symbol.
    #[test]
    fn keeps_the_files_own_documentation() {
        hosted();
        let src = "# What this file is for.\n\n# Adds.\npub fn add() -> i64 { 1 }\n";
        let idx = FileIndex::parse("src/m.aipl", src).expect("indexes");
        assert_eq!(idx.module_doc.as_deref(), Some("What this file is for."));
        // The block below the blank line still documents the declaration, and
        // the file's own block is no symbol of its own.
        assert_eq!(
            idx.define("add").expect("add").doc.as_deref(),
            Some("Adds.")
        );
        assert_eq!(idx.outline().len(), 1);
    }

    /// A block that runs straight into the first declaration documents it, and
    /// the file has none of its own — the test that the two are told apart by
    /// the blank line rather than by position.
    #[test]
    fn a_block_above_the_first_declaration_is_not_the_files() {
        hosted();
        let src = "# Adds.\npub fn add() -> i64 { 1 }\n";
        let idx = FileIndex::parse("src/m.aipl", src).expect("indexes");
        assert_eq!(idx.module_doc, None);
        assert_eq!(
            idx.define("add").expect("add").doc.as_deref(),
            Some("Adds.")
        );
        // `SRC` opens with an import and so has none either.
        assert_eq!(index().module_doc, None);
    }

    #[test]
    fn finds_every_declaration_in_source_order() {
        let names: Vec<_> = index()
            .outline()
            .iter()
            .map(|s| (s.kind, s.name.clone()))
            .collect();
        assert_eq!(
            names,
            vec![
                (SymbolKind::Struct, "Point".into()),
                (SymbolKind::Variant, "Shape".into()),
                (SymbolKind::Case, "Circle".into()),
                (SymbolKind::Case, "Rect".into()),
                (SymbolKind::Case, "Empty".into()),
                (SymbolKind::Function, "add".into()),
                (SymbolKind::Function, "helper".into()),
            ]
        );
    }

    /// The whole point of the token walk: a name's span is the name, not the
    /// declaration and not the keyword.
    #[test]
    fn a_name_span_covers_exactly_the_name() {
        let idx = index();
        for sym in idx.outline() {
            let text = &SRC[sym.name_span.start..sym.name_span.end];
            assert_eq!(text, sym.name, "span of {:?} covers {text:?}", sym.name);
        }
        // ... and it is the *declaring* occurrence, not a later mention. `add`
        // is declared on line 7 and called on line 11.
        let add = idx.define("add").expect("add");
        assert_eq!(add.name_span.start, nth("add", 0));
        assert!(add.name_span.start < nth("add", 1));
    }

    #[test]
    fn renders_a_signature_and_keeps_the_doc() {
        let idx = index();
        let add = idx.define("add").expect("add");
        assert_eq!(add.detail, "pub fn add(a: i64, b: i64) -> i64");
        assert_eq!(add.doc.as_deref(), Some("Adds two integers."));
        assert!(add.is_pub);

        // A private function, with an effect and no doc.
        let helper = idx.define("helper").expect("helper");
        assert_eq!(helper.detail, "fn helper(n: i64) !prints -> i64");
        assert_eq!(helper.doc, None);
        assert!(!helper.is_pub);

        // Keyword parameters show their defaults as written, and an omittable
        // one keeps its `?` on the name rather than becoming a `T?`.
        hosted();
        let kw = "fn clamp(x: u64, lo: u64 = 0, hi?: u64 = none, name: str = \"x\") -> u64 { x }\n";
        let idx2 = FileIndex::parse("src/k.aipl", kw).expect("indexes");
        assert_eq!(
            idx2.define("clamp").expect("clamp").detail,
            "fn clamp(x: u64, lo: u64 = 0, hi?: u64 = none, name: str = \"x\") -> u64"
        );

        // Generic parameters and their bounds show in the heading.
        assert_eq!(
            idx.define("Shape").expect("Shape").detail,
            "variant Shape<T: any>"
        );
        assert_eq!(idx.define("Point").expect("Point").detail, "struct Point");
    }

    /// A function that documents a parameter carries every parameter as a slot, as a case does;
    /// one that documents none carries none.
    #[test]
    fn a_function_carries_its_documented_parameters() {
        hosted();
        let src = "# Scales.\nfn scaled(\n    n: i64,\n    # Times over.\n    by: i64 = 2,\n) -> i64 { n }\n\nfn plain(a: i64) -> i64 { a }\n";
        let idx = FileIndex::parse("src/s.aipl", src).expect("indexes");
        let scaled = idx.define("scaled").expect("scaled");
        assert_eq!(
            scaled.slots,
            vec![
                Slot {
                    detail: "n: i64".to_string(),
                    doc: None
                },
                Slot {
                    detail: "by: i64 = 2".to_string(),
                    doc: Some("Times over.".to_string())
                },
            ]
        );
        assert!(idx.define("plain").expect("plain").slots.is_empty());
    }

    #[test]
    fn a_case_carries_its_payload_and_its_variant() {
        let idx = index();
        hosted();
        let circle = idx.define("Circle").expect("Circle");
        assert_eq!(circle.detail, "Circle(i64)");
        assert_eq!(circle.parent.as_deref(), Some("Shape"));
        assert_eq!(idx.define("Rect").expect("Rect").detail, "Rect(i64, i64)");
        // A named slot shows its name; a keyword slot shows its default as
        // written, which is how the case is actually constructed; an
        // omittable one keeps the `?` on the name, with the type the caller
        // supplies rather than the optional the body sees.
        let named =
            "variant R = Many(inner: i64, min: u64 = 0, max?: u64 = none, sep: str = \"a, b\") | Plain(str)\n";
        let idx2 = FileIndex::parse("src/n.aipl", named).expect("indexes");
        assert_eq!(
            idx2.define("Many").expect("Many").detail,
            "Many(inner: i64, min: u64 = 0, max?: u64 = none, sep: str = \"a, b\")"
        );
        assert_eq!(idx2.define("Plain").expect("Plain").detail, "Plain(str)");
        // A nullary case is just its name — and the one after a payload case,
        // which is where a naive `|` scan would drift.
        assert_eq!(idx.define("Empty").expect("Empty").detail, "Empty");
    }

    /// A struct's fields are listed, each with its own docs, once any field has
    /// them; a struct with undocumented fields lists none.
    #[test]
    fn a_struct_lists_its_fields_when_one_is_documented() {
        hosted();
        let src = "struct Point {\n    # Across.\n    x: i64,\n    y: i64 = 0,\n}\nstruct Plain { x: i64 }\n";
        let idx = FileIndex::parse("src/s.aipl", src).expect("indexes");
        assert_eq!(
            idx.define("Point").expect("Point").slots,
            vec![
                Slot {
                    detail: "x: i64".to_string(),
                    doc: Some("Across.".to_string()),
                },
                Slot {
                    detail: "y: i64 = 0".to_string(),
                    doc: None,
                },
            ]
        );
        assert!(idx.define("Plain").expect("Plain").slots.is_empty());
    }

    /// A case's slots are listed, each with its own docs, once any slot has
    /// them; a case with undocumented slots lists none, `detail` sufficing.
    #[test]
    fn a_case_lists_its_slots_when_one_is_documented() {
        hosted();
        let src = "variant R =\n    | Many(\n        # The rule.\n        i64,\n        min: u64 = 0\n    )\n    | Plain(str)\n";
        let idx = FileIndex::parse("src/n.aipl", src).expect("indexes");
        let many = idx.define("Many").expect("Many");
        assert_eq!(many.detail, "Many(i64, min: u64 = 0)");
        assert_eq!(
            many.slots,
            vec![
                Slot {
                    detail: "i64".into(),
                    doc: Some("The rule.".into())
                },
                Slot {
                    detail: "min: u64 = 0".into(),
                    doc: None
                },
            ]
        );
        assert!(idx.define("Plain").expect("Plain").slots.is_empty());
    }

    #[test]
    fn records_imports_with_their_local_spelling() {
        let idx = index();
        // An operator alias binds the operator spelling, not the builtin's name.
        let plus = idx.import_of("+").expect("+");
        assert_eq!(plus.name, "wrapping_add");
        assert_eq!(plus.from, None); // from builtins
                                     // An unaliased import binds its own name.
        assert_eq!(idx.import_of("print").expect("print").name, "print");
        // A path import remembers the file.
        let cst = idx.import_of("Cst").expect("Cst");
        assert_eq!(cst.from.as_deref(), Some("./cst.aipl"));
        // ... and an alias over one binds the local spelling.
        let render = idx.import_of("render").expect("render");
        assert_eq!(render.name, "show");
        assert_eq!(render.from.as_deref(), Some("./cst.aipl"));
    }

    #[test]
    fn indexes_source_that_would_not_compile() {
        hosted();
        let src = "fn f(n: NoSuchType) -> AlsoMissing { g() }\n";
        let idx = FileIndex::parse("src/broken.aipl", src).expect("indexes anyway");
        assert_eq!(
            idx.define("f").expect("f").detail,
            "fn f(n: NoSuchType) -> AlsoMissing"
        );
    }

    /// A trailing `--- section ---` block is harness data, not source.
    #[test]
    fn ignores_trailing_harness_sections() {
        hosted();
        let src = "fn f() -> i64 { 1 }\n--- stdout ---\nfn not_a_declaration() {}\n";
        let idx = FileIndex::parse("src/cased.aipl", src).expect("indexes");
        assert_eq!(idx.outline().len(), 1);
        assert_eq!(idx.outline()[0].name, "f");
    }

    /// Source that does not parse is an error, not a partial index — a caller
    /// that gets `Ok` can trust every span in it.
    #[test]
    fn an_aipl_implemented_builtin_is_read_from_its_own_file() {
        hosted();
        let first = builtin("builtins", "first").expect("`first` is a builtin");
        let (path, source) = first.file.expect("`first` is written in AIPL");
        assert!(path.ends_with("builtin_first.aipl"), "{path:?}");
        assert_eq!(first.symbol.detail, "pub fn first<T: any>(self: T[]) -> T?");
        assert_eq!(
            first.symbol.doc.as_deref(),
            Some("The first element, or `none` if the array is empty.")
        );
        assert_eq!(&source[first.symbol.name_span.clone()], "first");
    }

    #[test]
    fn every_builtin_has_a_signature_and_documentation_under_its_import_name() {
        hosted();
        for each in aipl_syntax::builtin::Builtin::all() {
            let name = each.name();
            let Some(found) = builtin(each.library, name) else {
                // An internal builtin that is a whole module (`cst_module`) defines no function of
                // its import name.
                assert!(
                    !each.is_public() && each.is_aipl_implemented(),
                    "`{name}` has no definition"
                );
                continue;
            };
            assert_eq!(found.file.is_some(), each.is_aipl_implemented(), "`{name}`");
            assert_eq!(found.symbol.name, name);
            assert!(
                found.symbol.detail.contains(&format!("fn {name}")),
                "`{name}`: {}",
                found.symbol.detail
            );
            assert!(
                found.symbol.doc.is_some_and(|d| !d.trim().is_empty()),
                "`{name}` is undocumented"
            );
        }
    }

    #[test]
    fn a_builtin_the_compiler_expands_has_a_signature_and_no_place() {
        hosted();
        let len = builtin("builtins", "len").expect("`len` is a builtin");
        assert_eq!(len.file, None);
        assert_eq!(len.symbol.detail, "fn len<T: any>(self: T[]) -> u64");
        assert!(len.symbol.doc.is_some());
    }

    #[test]
    fn a_name_that_is_no_builtin_is_none() {
        hosted();
        assert_eq!(builtin("builtins", "no_such_builtin"), None);
        // The canonical spelling is not what an import list writes.
        assert_eq!(builtin("builtins", "__builtin_len"), None);
    }

    #[test]
    fn refuses_source_that_does_not_parse() {
        hosted();
        assert!(FileIndex::parse("src/bad.aipl", "fn f( {").is_err());
    }
}

/// The index over the repository's own AIPL, which is the only corpus big
/// enough to disagree with a hand-written fixture.
///
/// Its own module because it reads files from disk, where the tests above are
/// self-contained strings.
#[cfg(test)]
mod corpus {
    use super::*;

    fn aipl_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                aipl_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "aipl") {
                out.push(p);
            }
        }
    }

    /// Every `.aipl` in the repository indexes, and every name span it reports
    /// really covers that name in the file.
    ///
    /// This is the assertion that would catch the token walk drifting out of
    /// step with the AST: a desynchronized cursor hands back some *other*
    /// identifier's span, which reads back as the wrong text.
    #[test]
    fn indexes_the_whole_repository_with_correct_spans() {
        aipl_codegen::install_parser_hooks();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let mut files = Vec::new();
        for sub in ["crates", "examples", "tests/cases"] {
            aipl_files(&root.join(sub), &mut files);
        }
        files.sort();
        assert!(files.len() > 400, "corpus went missing? {}", files.len());

        let mut indexed = 0usize;
        let mut symbols = 0usize;
        for path in &files {
            let src = std::fs::read_to_string(path).expect("read");
            // Error fixtures are deliberately unparseable; they say nothing
            // about whether the index is right.
            let Ok(idx) = FileIndex::parse(path.clone(), &src) else {
                continue;
            };
            indexed += 1;
            symbols += idx.symbols.len();
            let stripped = aipl_parser::strip_test_sections(&src);
            for sym in &idx.symbols {
                let text = stripped
                    .get(sym.name_span.start..sym.name_span.end)
                    .unwrap_or("<out of range>");
                assert_eq!(
                    text,
                    sym.name,
                    "{}: {:?} name span covers {text:?}",
                    path.display(),
                    sym.name
                );
            }
        }
        assert!(indexed > 400, "only indexed {indexed} files");
        assert!(symbols > 2000, "only found {symbols} symbols");
    }

    /// Go-to-definition across the parser library's real files: `builtin_parse.aipl`
    /// imports `Literal` from `builtin_grammar.aipl`, and the index finds the variant
    /// case it names.
    #[test]
    fn resolves_a_real_cross_file_import() {
        aipl_codegen::install_parser_hooks();
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates dir")
            .join("aipl-mono")
            .join("src");
        let mut index = Index::new();
        for name in [
            "builtin_parse.aipl",
            "builtin_grammar.aipl",
            "builtin_cst.aipl",
        ] {
            let path = src_dir.join(name);
            let src = std::fs::read_to_string(&path).expect("read");
            index.add(path, &src).expect("indexes");
        }

        let parse = index
            .file(src_dir.join("builtin_parse.aipl"))
            .expect("builtin_parse.aipl");
        let (path, sym) = index
            .definition_of(parse, "Literal")
            .expect("Literal resolves");
        assert_eq!(path, src_dir.join("builtin_grammar.aipl"));
        assert_eq!(sym.kind, SymbolKind::Case);
        assert_eq!(sym.parent.as_deref(), Some("Rule"));
        assert_eq!(sym.detail, "Literal(str)");

        // A function, with the doc a hover would show.
        let (path, link) = index.definition_of(parse, "link").expect("link resolves");
        assert_eq!(path, src_dir.join("builtin_grammar.aipl"));
        assert_eq!(link.kind, SymbolKind::Function);
        assert!(link.is_pub);
        let doc = link.doc.as_deref().expect("link is documented");
        assert!(doc.contains("every rule reference resolved"), "{doc}");
    }
}
