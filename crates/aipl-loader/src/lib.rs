//! Resolve `import { foo, bar } from "./util.aipl";` declarations and
//! flatten a transitively-imported source tree into a single [`Program`].
//!
//! Each file is parsed once (cycles are safe — the visited-set is keyed on
//! canonical path). Top-level items in non-root files are renamed to
//! `__m{N}__{name}` so multiple files can define the same symbol without
//! colliding. Each file then gets a *view*: a map from the names it can
//! use (its own items + names it explicitly imported) to those mangled
//! global names. Item bodies are then rewritten so every `Call`,
//! `Construct`, and `Type::Named` reference resolves through the view.
//!
//! The root file's items keep their original names — codegen still expects
//! to find an unmangled `main`.

mod kwargs;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use aipl_syntax::ast::Callee;
use aipl_syntax::ast::{Expr, ExprKind, ImportName, Item, Program, Type};
use aipl_syntax::{Diagnostics, Error, Span};

/// The extension an AIPL source file carries, without the dot.
pub const SOURCE_EXTENSION: &str = "aipl";

/// Whether `path` names an AIPL source file, which is to say ends in `.aipl`.
/// Fails with the error to report when it does not, naming the path. Case matters:
/// `.AIPL` is not `.aipl`. Suitable for refusing a file before it is read.
pub fn require_source_extension(path: &Path) -> Result<(), Error> {
    if path.extension().is_some_and(|ext| ext == SOURCE_EXTENSION) {
        return Ok(());
    }
    Err(Error::msg(format!(
        "{}: not an AIPL source file, whose name must end in `.{SOURCE_EXTENSION}`",
        path.display()
    )))
}

/// Parse `root`, recursively resolve every `import`, and return a single
/// merged [`Program`] ready for codegen.
///
/// The project root — what a `trace(..)` names its file relative to — is the
/// current working directory. That is right for every command that compiles
/// where it was invoked; `aipl check` runs its tests from a scratch directory
/// and so passes its own, through [`load_program_rooted`].
pub fn load_program(root: &Path) -> Result<Program, Diagnostics> {
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    load_program_rooted(root, &here)
}

/// [`load_program`] with the project root given rather than taken from the
/// working directory.
///
/// `project_root` decides one thing: how a `trace(expr)` names the file it sits
/// in (`subdir/file.aipl:5 v + 2 = 7`). A caller that changes directory between
/// being invoked and compiling — `aipl check`, which stages each file's
/// `--- file: ---` companions into a scratch directory and runs the tests
/// there — must pass the directory the *user* named paths relative to, or every
/// trace would be labelled against the scratch directory instead.
///
/// A file with `--- section ---` blocks is refused, the root included: it is a case of its own,
/// run against its sections by `aipl check`, which loads it with [`load_program_checked`].
pub fn load_program_rooted(root: &Path, project_root: &Path) -> Result<Program, Diagnostics> {
    let root_canon = canonicalize(root)?;
    refuse_sectioned_root(&root_canon)?;
    load_program_checked(root, project_root)
}

/// [`load_program_rooted`] for the file `aipl check` was pointed at, which is the one file that may
/// have `--- section ---` blocks: they are what it is checked against. Every file it imports is
/// still refused if it has any.
pub fn load_program_checked(root: &Path, project_root: &Path) -> Result<Program, Diagnostics> {
    require_source_extension(root)?;
    let root_canon = canonicalize(root)?;
    // The project root is canonicalized so it shares a spelling with the file paths it is
    // stripped from — those are canonical, and on macOS a working directory under `/var` or
    // `/tmp` is a symlink into `/private`, which would otherwise never match.
    load_queue(
        vec![Pending::root(&root_canon)],
        &root_canon,
        project_root.canonicalize().ok().as_deref(),
        ImportedTests::Dropped,
    )
}

/// [`load_program`] with the root file's source supplied in memory rather than
/// read from disk, while its imports still resolve from disk relative to
/// `root`'s directory.
///
/// This is what an editor needs: the buffer being typed into has not been
/// saved, so the file on disk is the wrong source for it, but every file it
/// imports is on disk and current. Only the root is overlaid — an unsaved
/// *imported* file still loads as it was last written, which is the honest
/// limitation of a one-file overlay rather than a surprise, since the error
/// lands with its own file's name on it either way.
///
/// `root` must exist on disk: it is canonicalized, so that the same file
/// reached again through an import of its own is recognized as already loaded
/// rather than read a second time from under the overlay.
pub fn load_program_overlay(
    root: &Path,
    project_root: Option<&Path>,
    source: &str,
) -> Result<Program, Diagnostics> {
    require_source_extension(root)?;
    let root_canon = canonicalize(root)?;
    load_queue(
        vec![Pending::Text {
            path: root_canon.clone(),
            source: source.to_string(),
        }],
        &root_canon,
        project_root.and_then(|p| p.canonicalize().ok()).as_deref(),
        ImportedTests::Dropped,
    )
}

/// [`load_program_overlay`], keeping the test code of every imported file that is
/// not a builtin's, as the root's is kept. What a tool resolves in such a program
/// covers all that is written in those files. It is not a program to run the
/// tests of: they are every file's.
pub fn load_program_with_all_tests(root: &Path, source: &str) -> Result<Program, Diagnostics> {
    require_source_extension(root)?;
    let root_canon = canonicalize(root)?;
    load_queue(
        vec![Pending::Text {
            path: root_canon.clone(),
            source: source.to_string(),
        }],
        &root_canon,
        None,
        ImportedTests::Kept,
    )
}

/// What becomes of the test code of a file loaded for a program that is not its
/// own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImportedTests {
    Dropped,
    /// Except a builtin file's.
    Kept,
}

/// Like [`load_program`] but with the root file's source supplied in memory
/// (used by the embedding FFI). Any `from "..."` path imports resolve relative
/// to the current directory; `from builtins` works as usual.
pub fn load_program_str(source: &str) -> Result<Program, Diagnostics> {
    // A synthetic root under the current dir: it need not exist on disk, but
    // gives relative path imports a base directory and a stable map key.
    let root = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("__aipl_ffi_root__.aipl");
    load_queue(
        vec![Pending::Text {
            path: root.clone(),
            source: source.to_string(),
        }],
        &root,
        None,
        ImportedTests::Dropped,
    )
}

/// Like [`load_program`] but over a set of in-memory virtual files, supplied as
/// `(name, source)` pairs (typically each `include_str!`'d into the host
/// binary, so nothing is read from disk at runtime). The **first** pair is the
/// root/entry — its functions keep their original names, ready to be called.
/// `from builtins` works as usual.
///
/// Every name must be written as a relative path — `"./util.aipl"`, not
/// `"util.aipl"` — and a `from "..."` path import resolves *by exact match*
/// against those names, so an import must spell its target the same way. Nothing
/// is normalized: requiring the one spelling keeps a name meaning exactly one
/// file, and keeps these names identical to the `from "./..."` clauses the same
/// sources use when they're loaded from disk instead.
pub fn load_program_sources(sources: &[(&str, &str)]) -> Result<Program, Diagnostics> {
    load_program_sources_embedding(sources, &[])
}

/// [`load_program_sources`] with files the sources may `embed`, supplied as `(name, text)` pairs
/// named, like the sources, relative to the root of the supplied sources: `embed` resolves a path
/// as an import does, so one that climbs above that root is folded to it.
pub fn load_program_sources_embedding(
    sources: &[(&str, &str)],
    data: &[(&str, &str)],
) -> Result<Program, Diagnostics> {
    let Some((root_name, _)) = sources.first() else {
        return Err(Error::msg("load_program_sources: no sources provided").into());
    };
    // A caller-supplied name, so a wrong one is a caller error to report, not an invariant to
    // assert: `load_program_sources` returns a `Result` precisely so a host learns what to fix.
    let mut queue = Vec::new();
    for (name, source) in sources {
        let path = PathBuf::from(name);
        if !path.starts_with("./") {
            return Err(Error::msg(format!(
                concat!(
                    "source name {:?} must be a relative path starting with \"./\" ",
                    "(e.g. \"./{}\"); imports resolve against these names by exact match"
                ),
                path,
                file_label(&path)
            ))
            .into());
        }
        if queue
            .iter()
            .any(|pending| matches!(pending, Pending::Text { path: seen, .. } if *seen == path))
        {
            return Err(Error::msg(format!(
                "duplicate source {:?} in compile_sources",
                file_label(&path)
            ))
            .into());
        }
        queue.push(Pending::Text {
            path,
            source: source.to_string(),
        });
    }
    // The files take their indices in the order the sources were given.
    queue.extend(data.iter().map(|(name, text)| Pending::Data {
        path: PathBuf::from(name),
        source: text.to_string(),
    }));
    load_queue(queue, Path::new(root_name), None, ImportedTests::Dropped)
}

/// What a file declares under one name (`Declaration` in `load_files.aipl`).
#[derive(Clone)]
pub struct Declaration {
    pub name: aipl_syntax::SpanStr,
    pub public: bool,
    pub function: bool,
    /// A variant's case names, and none for anything else.
    pub cases: Vec<aipl_syntax::SpanStr>,
}

/// A variant, by its global name, with the names of its cases.
pub struct VariantCases {
    pub global: String,
    pub cases: Vec<String>,
}

/// A file, loaded.
pub struct LoadedFile {
    /// The file's path, as the loader keys it.
    pub path: PathBuf,
    pub index: u32,
    /// This file's text, kept so `flatten` can hand the merged program a source
    /// map (`Program::sources`). A post-load pass raising a diagnostic against
    /// an item from this file needs the source its spans index; by then only the
    /// mangled name says which file that is.
    pub source: String,
    /// Functions + structs from this file (imports stripped out).
    pub items: Vec<Item>,
    /// The file's `import { ... } from ...;` declarations, each with where it comes from resolved.
    pub imports: Vec<ResolvedImport>,
    /// The AIPL-implemented builtins the file may call without importing them: the ones its syntax
    /// is written as, such as `v[row, column]`'s `grid_get`.
    pub syntax_builtins: Vec<Callee>,
    /// Every token written inside a type annotation, from the parser.
    pub type_uses: Vec<Span>,
    /// Whether the file was loaded as the AIPL-implemented builtin it implements — the one place
    /// [`aipl_syntax::is_internal_builtin`] may be imported, and where a `pub fn` is named by its
    /// builtin's canonical name.
    pub builtin: bool,
    pub declarations: Vec<Declaration>,
    /// [`LoadedFile::items`] with every name resolved through [`LoadedFile::view`], by the
    /// dogfooded loader.
    pub rewritten: Vec<Item>,
    /// The names the file defines.
    /// Every name the file can use, its own and the imported ones, with the global name each
    /// stands for.
    pub view: HashMap<String, String>,
    /// Each imported name where it is written, with what it stands for.
    pub import_sites: Vec<aipl_syntax::ast::ImportSite>,
    /// The variants among them.
    pub variants: Vec<VariantCases>,
}

/// One `import { ... } from ...;` of a file. `span` is where the source is named, for a diagnostic
/// about the import as a whole.
#[derive(Clone)]
pub enum ResolvedImport {
    /// `from "./other.aipl"`: another file, `from` resolved to a canonical path and `written` the
    /// path as the importer wrote it.
    FromFile {
        names: Vec<ImportName>,
        from: PathBuf,
        written: String,
        span: Span,
    },
    /// `from builtins` or from another builtin library, `library` its name: the builtin names the
    /// file brings into scope (each possibly aliased).
    FromLibrary {
        names: Vec<ImportName>,
        library: String,
        span: Span,
    },
}

/// A file the loader is asked to load: one to read from the disk, or one whose text it was given.
/// The files they import are found by the load itself.
pub enum Pending {
    /// A file read from the disk when its turn comes.
    Read { path: PathBuf },
    /// A file whose text is in hand already — an editor's buffer, or the source the FFI supplies —
    /// so nothing is read for it.
    Text { path: PathBuf, source: String },
    /// Text a host supplies for a file that is not loaded as a program but may be embedded by one
    /// that is (`embed NAME: str from "./path";`), the host's files having no place on a disk it can
    /// point at. Named like a supplied source, relative to the supplied sources' root.
    Data { path: PathBuf, source: String },
}

impl Pending {
    fn root(path: &Path) -> Pending {
        Pending::Read {
            path: path.to_path_buf(),
        }
    }
}

/// What loads the files of a program: the dogfooded `load_files`, run through the embedding FFI
/// (see [`set_load_files_hook`]). Given the roots, the project root and the directory the
/// AIPL-implemented builtins' sources are in; no native fallback.
type LoadFilesHook =
    fn(&[Pending], &Path, Option<&Path>, &Path) -> Result<Vec<LoadedFile>, Diagnostics>;

static LOAD_FILES_HOOK: std::sync::OnceLock<LoadFilesHook> = std::sync::OnceLock::new();

/// Install the hook that loads files. Idempotent: the first install wins.
pub fn set_load_files_hook(hook: LoadFilesHook) {
    let _ = LOAD_FILES_HOOK.set(hook);
}

/// What names a file in a diagnostic: the dogfooded `root_label`.
type RootLabelHook = fn(&str, Option<&str>) -> String;

static ROOT_LABEL_HOOK: std::sync::OnceLock<RootLabelHook> = std::sync::OnceLock::new();

/// Install the hook that names files. Idempotent: the first install wins.
pub fn set_root_label_hook(hook: RootLabelHook) {
    let _ = ROOT_LABEL_HOOK.set(hook);
}

/// The directory the builtins' files are named under: the project root, or the working directory
/// when there is none. Canonicalized when it exists, as the paths of the files that import by path
/// are, so one file has one name; the builtins' own directory need not exist.
fn builtin_root(project_root: Option<&Path>) -> PathBuf {
    let root = project_root
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    root.canonicalize().unwrap_or(root)
}

/// Every file of the program that `queue` starts, by path: the files in it, the files they import,
/// and the AIPL-implemented builtins all of those reach. The work is the dogfooded `load_files`
/// (`load_files.aipl`): this is the one place the loader's AIPL meets a disk, and it only hands
/// over the roots, which of them keeps its names, the project root and where the builtins' sources
/// are.
fn load_files(
    root: &Path,
    project_root: Option<&Path>,
    queue: Vec<Pending>,
) -> Result<BTreeMap<PathBuf, LoadedFile>, Diagnostics> {
    let hook = LOAD_FILES_HOOK.get().expect(
        "load_files hook not installed before loading a program \
         (call install_parser_hooks first)",
    );
    let builtin_dir = aipl_syntax::builtin::Builtin::source_dir(&builtin_root(project_root));
    let files = hook(&queue, root, project_root, &builtin_dir)?;
    Ok(files
        .into_iter()
        .map(|file| (file.path.clone(), file))
        .collect())
}

/// Load the program `queue` starts and flatten it into one [`Program`], `root` being the file whose
/// items keep their names.
///
/// `load_files` gives each file its *view*: every name it can use, mapped to the global one it
/// stands for. This rewrites every item through its file's view into the one merged program, then
/// expands what only the loader may (constants, named refinements, keyword arguments).
fn load_queue(
    queue: Vec<Pending>,
    root: &Path,
    project_root: Option<&Path>,
    imported_tests: ImportedTests,
) -> Result<Program, Diagnostics> {
    let files = load_files(root, project_root, queue)?;

    // A failure of the whole load, with the files as a diagnostic names them; and one of the file
    // `path`, tagged with it so a renderer looks its spans up there.
    let fail = |error: Error| Diagnostics::new(vec![error], file_table(project_root, &files, None));
    let failure = |path: &Path, error: Error| {
        fail(match files.get(path) {
            Some(file) => error.in_file(file.index),
            None => error,
        })
    };

    // A variant's global name → its case names, for resolving `V.A` paths.
    let ctor_cases: HashMap<String, Vec<String>> = files
        .values()
        .flat_map(|file| &file.variants)
        .map(|variant| (variant.global.clone(), variant.cases.clone()))
        .collect();

    // Each file's items, resolved through its view by `load_files`, collected into one Program.
    let mut merged = Vec::new();
    for (path, file) in &files {
        let keeps_tests = *path == root || (imported_tests == ImportedTests::Kept && !file.builtin);
        for item in &file.rewritten {
            if !keeps_tests && is_test_code(item) {
                continue;
            }
            let mut item = item.clone();
            separate_item_roots(&mut item);
            merged.push(item);
        }
    }
    // Every reference is a final global name by now, so a constant's uses
    // are exactly the `Ident`s naming it — a local can never collide,
    // because a local keeps the name the author wrote and a constant has
    // been mangled. Substituting here rather than in any later pass is what
    // keeps constants out of the checker, mono and codegen entirely.
    let (merged, constant_uses) = substitute_constants(merged);
    // A named refinement is its target wherever it is written, so it is
    // expanded away here, for the same reason: nothing past the loader
    // should have to know a type can have a second name. Its diagnostics
    // name the declaration, which is attributed to the file that holds it.
    let mut expanded = Program {
        items: merged,
        sources: Vec::new(),
        doc: None,
    };
    let declared = aipl_syntax::expand_refinements(&mut expanded).and_then(|declared| {
        declared
            .iter()
            .try_for_each(|d| {
                check_refinement_target(d, &ctor_cases).map_err(|e| (d.name.text.clone(), e))
            })
            .map(|()| declared)
    });
    if let Err((name, err)) = declared {
        let path = files
            .iter()
            .find(|(path, file)| {
                let is_root = *path == root;
                file.items.iter().any(|item| {
                    matches!(item, Item::Refinement(r)
                        if mangle(is_root, file.index, &r.name.text) == name)
                })
            })
            .map(|(path, _)| path.clone());
        return Err(match path {
            Some(path) => failure(&path, err),
            None => fail(err),
        });
    }
    let merged = expanded.items;
    // Resolve keyword arguments (and fill omitted keyword parameters from
    // their defaults) now that every reference is a final global name —
    // after this, calls are fully positional and no `ExprKind::KwArg`
    // survives into the merged program.
    // The source map, positional by loader file index, so a downstream pass
    // can resolve a mangled `__m<N>__name` back to the file it came from.
    // Sized to the highest index actually assigned; a gap (there are none
    // today) reads as an empty entry, which attributes nothing rather than
    // attributing wrongly.
    let mut sources = vec![aipl_syntax::ast::FileSource::default(); files.len()];
    let root_file_index = files.get(root).map_or(0, |file| file.index);
    for (path, file) in &files {
        if let Some(slot) = sources.get_mut(file.index as usize) {
            *slot = aipl_syntax::ast::FileSource {
                label: diagnostic_label(path, project_root),
                source: file.source.clone(),
                path: path.to_string_lossy().into_owned(),
                imports: file.import_sites.clone(),
                type_uses: type_sites(file, &file.view),
                type_var_uses: type_var_sites(file),
                exclusion_uses: exclusion_sites(file, &file.view),
                constants: file
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        Item::Const(c) => Some(aipl_syntax::ast::ImportSite {
                            span: c.name.span.clone(),
                            target: mangle(path == root, file.index, &c.name.text),
                        }),
                        _ => None,
                    })
                    .collect(),
                private_constants: file
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        Item::Const(c) if !c.is_pub => Some(c.name.span.clone()),
                        _ => None,
                    })
                    .collect(),
                constant_uses: constant_uses
                    .iter()
                    .filter(|(item, _)| {
                        aipl_syntax::mangled_file_index(item).unwrap_or(root_file_index)
                            == file.index
                    })
                    .map(|(_, site)| site.clone())
                    .collect(),
                refinements: file
                    .items
                    .iter()
                    .filter_map(|item| match item {
                        Item::Refinement(r) => Some(aipl_syntax::ast::ImportSite {
                            span: r.name.span.clone(),
                            target: mangle(path == root, file.index, &r.name.text),
                        }),
                        _ => None,
                    })
                    .collect(),
                keyword_uses: Vec::new(),
            };
        }
    }
    let root_index = files.get(root).map_or(0, |file| file.index);
    let mut program = kwargs::expand_keyword_args(
        &Program {
            items: merged,
            sources,
            // A merged program is several files; no one file's `# ..` header
            // documents it, so it carries none.
            doc: None,
        },
        root_index,
    )
    .map_err(fail)?;
    aipl_syntax::fill_type_defaults(&mut program);
    Ok(program)
}

/// Whether `item` is test code: a `.test` block, a helper declared in one, or the function a
/// `.benchmark` block stands as.
fn is_test_code(item: &Item) -> bool {
    matches!(item, Item::Fn(f) if f.visibility.is_test_code())
}

/// The rules a `variant W = V without C` declaration is held to, on its target
/// once expanded: what it refines must be a variant, and each case it leaves out
/// one that variant has. The checker holds a *written* `V without C` to the same
/// rules, but it only sees the types that are used, and a declaration nothing
/// mentions would otherwise go unchecked.
fn check_refinement_target(
    decl: &aipl_syntax::ExpandedRefinement,
    ctor_cases: &HashMap<String, Vec<String>>,
) -> Result<(), Error> {
    let mut base = &decl.target;
    let mut excluded = Vec::new();
    while let Type::Without(inner, x) = base {
        excluded.push(x);
        base = inner;
    }
    let cases = match base {
        Type::Named(v) | Type::Generic(v, _) => ctor_cases.get(v),
        _ => None,
    };
    // `C throughout` reaches into what a struct holds, so a struct may be its base; the
    // checker's validation of the expanded type says whether anything in it can hold a `C`.
    if cases.is_none()
        && !excluded.is_empty()
        && excluded
            .iter()
            .all(|x| matches!(x, aipl_syntax::ast::Exclusion::Throughout(_)))
    {
        return Ok(());
    }
    let Some(cases) = cases else {
        return Err(Error::at(
            format!(
                "{:?} refines {}, which is not a variant",
                decl.name.text,
                aipl_syntax::type_name(base)
            ),
            decl.name.span.clone(),
        ));
    };
    for x in excluded {
        match x {
            aipl_syntax::ast::Exclusion::NamedCase(case) if !cases.contains(case) => {
                return Err(Error::at(
                    format!(
                        "{:?} leaves out {case:?}, but {} has no such case",
                        decl.name.text,
                        aipl_syntax::type_name(base)
                    ),
                    decl.name.span.clone(),
                ));
            }
            aipl_syntax::ast::Exclusion::NamedCase(_)
            | aipl_syntax::ast::Exclusion::Throughout(_) => {}
            aipl_syntax::ast::Exclusion::EmptyArray => {
                return Err(Error::at(
                    format!(
                        "{:?} refines {}, a variant, and `without []` excludes the empty array",
                        decl.name.text,
                        aipl_syntax::type_name(base)
                    ),
                    decl.name.span.clone(),
                ));
            }
        }
    }
    Ok(())
}

/// Whether `callee` is the `to_set` builtin. The name has been rewritten to its
/// canonical by now, which a user function cannot hold — so this is the check
/// that a `to_set` in a constant is *the* one and not a same-named local.
fn is_to_set(callee: &Callee) -> bool {
    match callee {
        Callee::ToSet => true,
        Callee::User(n) => Callee::from_canonical(n) == Some(Callee::ToSet),
        _ => false,
    }
}

/// Whether `e` is a literal a constant may stand for. The `constant_needs_type` lint
/// (`constant_needs_type.aipl`) holds the same rule, to say which constants need a type.
fn is_const_literal(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Num(_)
        | ExprKind::Float(_)
        | ExprKind::Bool(_)
        | ExprKind::Str(_)
        | ExprKind::Char(_)
        | ExprKind::Unit => true,
        // `-1` is a literal with a sign on it.
        ExprKind::Neg(inner) => matches!(inner.kind, ExprKind::Num(_) | ExprKind::Float(_)),
        // `"…".to_set()` — a character class. Written as a call, but it names a
        // value rather than computing one: the receiver is a literal, there is
        // no second operand to order against it, and codegen folds it to the
        // four words of the `#{char}` bitfield, so each substituted use is four
        // immediate stores. That is what a literal has to mean here — something
        // that can be spliced with no evaluation order to argue about.
        //
        // Only a *literal* receiver qualifies. `xs.to_set()` over a binding is
        // a computation like any other, and is computed once on first use.
        ExprKind::Call(callee, args, _) if is_to_set(callee) => {
            matches!(args.as_slice(), [arg] if matches!(arg.kind, ExprKind::Str(_)))
        }
        _ => false,
    }
}

/// Replace every use of a top-level constant with what it stands for, and drop
/// the declarations.
///
/// A literal is spliced into each use. Anything else becomes a nullary function
/// (`constant_initializer_name`) and each use a call to it: codegen answers
/// that call from a cache, so the value is built once and every later use
/// shares it.
///
/// Also returns where each use was written, as `(the global name of the item holding it, the
/// use)`: once replaced, nothing else says there was a constant there.
fn substitute_constants(
    items: Vec<Item>,
) -> (Vec<Item>, Vec<(String, aipl_syntax::ast::ImportSite)>) {
    let mut values: HashMap<String, Expr> = HashMap::new();
    let mut initializers: Vec<Item> = Vec::new();
    for item in &items {
        let Item::Const(c) = item else { continue };
        if is_const_literal(&c.value) {
            values.insert(c.name.text.clone(), c.value.clone());
            continue;
        }
        let name = aipl_syntax::constant_initializer_name(&c.name);
        values.insert(
            c.name.text.clone(),
            Expr::new(
                ExprKind::Call(Callee::User(name.clone()), Vec::new(), false),
                c.value.span.clone(),
            ),
        );
        initializers.push(Item::Fn(aipl_syntax::ast::Function {
            name: c.name.renamed(name),
            visibility: aipl_syntax::ast::Visibility::Private,
            sig: aipl_syntax::ast::Signature {
                type_vars: Vec::new(),
                case_params: Vec::new(),
                arm_params: Vec::new(),
                params: Vec::new(),
                effects: Vec::new(),
                return_ty: c.ty.clone(),
            },
            body: c.value.clone(),
            doc: c.doc.clone(),
        }));
    }
    let mut items: Vec<Item> = items
        .into_iter()
        .filter(|i| !matches!(i, Item::Const(_)))
        .chain(initializers)
        .collect();
    let mut uses = Vec::new();
    if values.is_empty() {
        return (items, uses);
    }
    for item in &mut items {
        let holder = match item {
            Item::Fn(f) => f.name.text.clone(),
            Item::Struct(s) => s.name.text.clone(),
            Item::Variant(v) => v.name.text.clone(),
            _ => String::new(),
        };
        let mut found = Vec::new();
        for e in item_exprs_mut(item) {
            splice_constants(e, &values, &mut found);
        }
        uses.extend(found.into_iter().map(|site| (holder.clone(), site)));
    }
    (items, uses)
}

/// Every expression an item holds, mutably: a function's body, its test body
/// and its keyword-parameter defaults, and the field / payload defaults of a
/// struct or variant. A default is spliced into call sites, so a constant used
/// in one has to be substituted here like any other use.
fn item_exprs_mut(item: &mut Item) -> Vec<&mut Expr> {
    let mut out = Vec::new();
    match item {
        Item::Fn(f) => {
            out.extend(f.sig.params.iter_mut().filter_map(|p| p.default.as_mut()));
            out.push(&mut f.body);
        }
        Item::Struct(s) => out.extend(s.fields.iter_mut().filter_map(|f| f.default.as_mut())),
        Item::Variant(v) => out.extend(
            v.cases
                .iter_mut()
                .flat_map(|c| c.payload.iter_mut())
                .filter_map(|slot| slot.default.as_mut()),
        ),
        // Dropped just above, or expanded away; an import declares no
        // expression.
        Item::Const(_) | Item::Refinement(_) | Item::Import(_) => {}
    }
    out
}

/// `e` with each `Ident` naming a constant replaced by that constant's literal.
/// The literal keeps the *use site's* span, so a diagnostic about the value
/// points at where it was written rather than at the declaration.
fn splice_constants(
    e: &mut Expr,
    values: &HashMap<String, Expr>,
    uses: &mut Vec<aipl_syntax::ast::ImportSite>,
) {
    if let ExprKind::Ident(name) = &e.kind {
        if let Some(lit) = values.get(name.as_str()) {
            uses.push(aipl_syntax::ast::ImportSite {
                span: e
                    .name_span
                    .as_deref()
                    .cloned()
                    .unwrap_or_else(|| e.span.clone()),
                target: name.clone(),
            });
            e.kind = lit.kind.clone();
            return;
        }
    }
    for kid in e.children_mut() {
        splice_constants(kid, values, uses);
    }
}

fn mangle(is_root: bool, file_index: u32, name: &str) -> String {
    if is_root {
        name.to_string()
    } else {
        format!("__m{file_index}__{name}")
    }
}

/// The inverse of [`mangle`]'s non-root case: strips a `__m<digits>__` prefix
/// from a compiled item's name, recovering the plain name it was declared with
/// in its own file — the identity function for a root item (already unmangled)
/// or any other string that doesn't match the pattern. Lets a caller holding a
/// flattened [`Program`]'s item names (functions and structs are named exactly
/// like this — see the module doc) look an item up by the name its source
/// used, regardless of which file — root or not — declared it.
pub fn unmangled_name(name: &str) -> &str {
    let Some(rest) = name.strip_prefix("__m") else {
        return name;
    };
    match rest.find("__") {
        Some(i) if i > 0 && rest.as_bytes()[..i].iter().all(u8::is_ascii_digit) => &rest[i + 2..],
        _ => name,
    }
}

/// [`separate_alternatives`] for each root expression of `item`: a function's body, the default of
/// a parameter, of a field or of a case's slot, and a constant's value.
fn separate_item_roots(item: &mut Item) {
    fn separate(e: &mut Expr) {
        let mut names = aipl_syntax::Names::of_expr(e);
        separate_alternatives(e, &mut names);
    }
    match item {
        Item::Fn(f) => {
            f.sig
                .params
                .iter_mut()
                .filter_map(|p| p.default.as_mut())
                .for_each(separate);
            separate(&mut f.body);
        }
        Item::Struct(s) => s
            .fields
            .iter_mut()
            .filter_map(|field| field.default.as_mut())
            .for_each(separate),
        Item::Variant(v) => v
            .cases
            .iter_mut()
            .flat_map(|case| &mut case.payload)
            .filter_map(|slot| slot.default.as_mut())
            .for_each(separate),
        Item::Const(c) => separate(&mut c.value),
        Item::Refinement(_) | Item::Import(_) => {}
    }
}

/// Give each arm of every `match` in `e` that holds the same body as an earlier arm binders of
/// its own, innermost matches first.
fn separate_alternatives(e: &mut Expr, names: &mut aipl_syntax::Names) {
    for child in e.children_mut() {
        separate_alternatives(child, names);
    }
    if let ExprKind::Match(_, arms) = &mut e.kind {
        for i in 1..arms.len() {
            if arms[..i].iter().any(|a| a.body == arms[i].body) {
                arms[i].body = aipl_syntax::distinct_binders(&arms[i].body, names);
            }
        }
    }
}

/// The names written in `file`'s type annotations that mean a declaration, as
/// the file's `view` resolves them. A name a declaration of the file takes as a
/// type parameter is left out: which of the two a use means depends on the
/// function it sits in, and a wrong answer is worse than none.
/// The names written in `file`'s type annotations that are declared type
/// parameters. Which item's parameter each one means is for the reader to say
/// from where it sits.
fn type_var_sites(file: &LoadedFile) -> Vec<Span> {
    let mut type_vars: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for item in &file.items {
        match item {
            Item::Fn(f) => type_vars.extend(f.sig.type_vars.iter().map(|t| t.name.as_str())),
            Item::Struct(s) => type_vars.extend(s.type_vars.iter().map(|t| t.name.as_str())),
            Item::Variant(v) => type_vars.extend(v.type_vars.iter().map(|t| t.name.as_str())),
            _ => {}
        }
    }
    file.type_uses
        .iter()
        .filter(|span| {
            file.source
                .get((*span).clone())
                .is_some_and(|n| type_vars.contains(n))
        })
        .cloned()
        .collect()
}

/// The cases written after a `without` in `file`'s types, each with the variant
/// the name before the `without` means. `without` is a keyword, so a type token
/// spelled that way is always the clause, and what follows it is its exclusion:
/// one token, or the names inside a parenthesized list.
fn exclusion_sites(
    file: &LoadedFile,
    view: &HashMap<String, String>,
) -> Vec<aipl_syntax::ast::ImportSite> {
    let text = |span: &Span| file.source.get(span.clone());
    let spans = &file.type_uses;
    let mut sites = Vec::new();
    for (at, span) in spans.iter().enumerate() {
        if at == 0 || text(span) != Some("without") {
            continue;
        }
        let Some(target) = text(&spans[at - 1]).and_then(|name| view.get(name)) else {
            continue;
        };
        let Some(first) = spans.get(at + 1) else {
            continue;
        };
        let written: Vec<&Span> = if text(first) == Some("(") {
            spans[at + 2..]
                .iter()
                .take_while(|s| text(s) != Some(")"))
                .filter(|s| text(s).is_some_and(|t| t.starts_with(|c: char| c.is_alphabetic())))
                .collect()
        } else {
            vec![first]
        };
        sites.extend(written.into_iter().map(|s| aipl_syntax::ast::ImportSite {
            span: s.clone(),
            target: target.clone(),
        }));
    }
    sites
}

fn type_sites(
    file: &LoadedFile,
    view: &HashMap<String, String>,
) -> Vec<aipl_syntax::ast::ImportSite> {
    let mut type_vars: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for item in &file.items {
        match item {
            Item::Fn(f) => type_vars.extend(f.sig.type_vars.iter().map(|t| t.name.as_str())),
            Item::Struct(s) => type_vars.extend(s.type_vars.iter().map(|t| t.name.as_str())),
            Item::Variant(v) => type_vars.extend(v.type_vars.iter().map(|t| t.name.as_str())),
            _ => {}
        }
    }
    file.type_uses
        .iter()
        .filter_map(|span| {
            let name = file.source.get(span.clone())?;
            if !name.starts_with(|c: char| c.is_alphabetic() || c == '_')
                || type_vars.contains(name)
            {
                return None;
            }
            Some(aipl_syntax::ast::ImportSite {
                span: span.clone(),
                target: view.get(name)?.clone(),
            })
        })
        .collect()
}

/// What a diagnostic that points into `path` calls the file: [`root_label`].
fn diagnostic_label(path: &Path, project_root: Option<&Path>) -> String {
    root_label(path, project_root)
}

/// How anything the toolchain prints names a file: relative to the project root, with a
/// leading `./` (`./sub/file.aipl`), the way a person at the root would type it and can
/// click it. DESIGN_PRINCIPLES.md §7. The rule is the dogfooded `root_label`
/// (`file_labels.aipl`), which says the rest.
pub fn root_label(path: &Path, project_root: Option<&Path>) -> String {
    let hook = ROOT_LABEL_HOOK.get().expect(
        "root_label hook not installed before naming a file \
         (call install_parser_hooks first)",
    );
    hook(
        &path.to_string_lossy(),
        project_root.map(|root| root.to_string_lossy()).as_deref(),
    )
}

/// Just the file's name, for the places a message mentions a file in passing
/// (`"x" is not exported by lib.aipl`) rather than pointing a caret into it.
pub(crate) fn file_label(path: &Path) -> String {
    path.file_name()
        .expect("File should have file name")
        .to_str()
        .expect("Filename was invalid unicode")
        .to_string()
}

/// The name of the first `--- section ---` that `src` has, if it has one. A file with sections is
/// a case of its own, checked against them with its own companions: anything that loads it other
/// than `aipl check` would run its code and silently drop the sections, its `.test` blocks and its
/// `file:` companions.
fn first_section_name(src: &str) -> Option<String> {
    // A marker starts at column 0, so most files need no section scan.
    if !(src.starts_with("---") || src.contains("\n---")) {
        return None;
    }
    let (_, sections) = aipl_parser::split_test_sections(src);
    sections
        .lines()
        .next()
        .and_then(aipl_parser::parse_test_section_header)
        .map(|name| name.to_string())
}

/// Refuse to load the root file `root` when it has `--- section ---` blocks: only `aipl check`
/// takes a file with sections.
fn refuse_sectioned_root(root: &Path) -> Result<(), Error> {
    // A read error is reported by the load that follows.
    let Ok(src) = fs::read_to_string(root) else {
        return Ok(());
    };
    match first_section_name(&src) {
        None => Ok(()),
        Some(name) => Err(Error::msg(format!(
            "{}: this file has a `--- {name} ---` section, which makes it a case of its own, and \
             only `aipl check` takes a file with sections",
            file_label(root)
        ))),
    }
}

fn canonicalize(path: &Path) -> Result<PathBuf, Error> {
    path.canonicalize()
        .map_err(|e| Error::msg(format!("resolve {}: {e}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::unmangled_name;

    #[test]
    fn strips_a_mangled_prefix() {
        assert_eq!(unmangled_name("__m3__assert_loc"), "assert_loc");
        assert_eq!(unmangled_name("__m0__x"), "x");
        assert_eq!(unmangled_name("__m12__count_while"), "count_while");
    }

    #[test]
    fn leaves_an_unmangled_name_alone() {
        assert_eq!(unmangled_name("assert_loc"), "assert_loc");
        assert_eq!(unmangled_name(""), "");
    }

    #[test]
    fn leaves_lookalikes_alone() {
        // No digit run between "__m" and the next "__".
        assert_eq!(unmangled_name("__m__x"), "__m__x");
        // No second "__" at all.
        assert_eq!(unmangled_name("__mfoo"), "__mfoo");
        // A non-digit inside what should be the index.
        assert_eq!(unmangled_name("__m3a__x"), "__m3a__x");
    }
}

/// The files of a load as a diagnostic names them: by index, with the label and text each
/// has. `failing` is the file that was being loaded when the load failed, which has its index
/// but is not among `files`.
fn file_table(
    project_root: Option<&Path>,
    files: &BTreeMap<PathBuf, LoadedFile>,
    failing: Option<(&Path, &str, u32)>,
) -> Vec<aipl_syntax::ast::FileSource> {
    let described = files
        .iter()
        .map(|(path, file)| (path.as_path(), file.source.as_str(), file.index))
        .chain(failing);
    let mut table =
        vec![aipl_syntax::ast::FileSource::default(); files.len() + usize::from(failing.is_some())];
    for (path, source, index) in described {
        table[index as usize] = aipl_syntax::ast::FileSource {
            label: label(project_root, path),
            source: source.to_string(),
            path: path.to_string_lossy().into_owned(),
            ..Default::default()
        };
    }
    table
}

/// What a diagnostic about `path` calls it: the root-relative path, as the
/// caret block's ` --> ` line does.
fn label(project_root: Option<&Path>, path: &Path) -> String {
    diagnostic_label(path, project_root)
}
