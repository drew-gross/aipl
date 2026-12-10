//! Resolve `import { foo, bar } from "./util.aipl";` declarations and
//! flatten a transitively-imported source tree into a single [`Program`].
//!
//! Each file is parsed once (cycles are safe — the visited-set is keyed on
//! the file's path from the project root). Top-level items in non-root files are renamed to
//! `__m{id}__{name}` (the id made from the file's path) so multiple files can define the same symbol without
//! colliding. Each file then gets a *view*: a map from the names it can
//! use (its own items + names it explicitly imported) to those mangled
//! global names. Item bodies are then rewritten so every `Call`,
//! `Construct`, and `Type::Named` reference resolves through the view.
//!
//! The root file's items keep their original names — codegen still expects
//! to find an unmangled `main`.

mod kwargs;

use std::fs;
use std::path::{Path, PathBuf};

use aipl_syntax::ast::{Item, Program};
use aipl_syntax::{Diagnostics, Error};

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
    refuse_sectioned_root(&absolute(root))?;
    load_program_checked(root, project_root)
}

/// [`load_program_rooted`] for the file `aipl check` was pointed at, which is the one file that may
/// have `--- section ---` blocks: they are what it is checked against. Every file it imports is
/// still refused if it has any.
pub fn load_program_checked(root: &Path, project_root: &Path) -> Result<Program, Diagnostics> {
    require_source_extension(root)?;
    let project_root = absolute(project_root);
    let named = named_under(root, &project_root)?;
    load_queue(vec![Pending::root(&named)], &named, Some(&project_root))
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
/// `root` is named from `project_root` like every file, so that the same file
/// reached again through an import of its own is recognized as already loaded
/// rather than read a second time from under the overlay.
pub fn load_program_overlay(
    root: &Path,
    project_root: &Path,
    source: &str,
) -> Result<Program, Diagnostics> {
    require_source_extension(root)?;
    let project_root = absolute(project_root);
    let named = named_under(root, &project_root)?;
    load_queue(
        vec![Pending::text(named.clone(), source.to_string())],
        &named,
        Some(&project_root),
    )
}

/// Like [`load_program`] but with the root file's source supplied in memory
/// (used by the embedding FFI). Any `from "..."` path imports resolve relative
/// to the current directory; `from builtins` works as usual.
pub fn load_program_str(source: &str) -> Result<Program, Diagnostics> {
    // A synthetic root in the current dir, the project root: it need not exist on disk, but
    // gives relative path imports a base directory and a stable map key.
    let root = PathBuf::from("./__aipl_ffi_root__.aipl");
    let here = absolute(Path::new("."));
    load_queue(
        vec![Pending::text(root.clone(), source.to_string())],
        &root,
        Some(&here),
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
/// as an import does, so one that climbs above that root is refused.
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
        // Supplied sources are named from a root of the host's choosing, so none is the file of a
        // builtin, whatever it is called.
        queue.push(Pending::Text {
            path,
            source: source.to_string(),
            use_compiler_internals: false,
        });
    }
    // The files take their indices in the order the sources were given.
    queue.extend(data.iter().map(|(name, text)| Pending::Data {
        path: PathBuf::from(name),
        source: text.to_string(),
    }));
    load_queue(queue, Path::new(root_name), None)
}

/// A file the loader is asked to load: one to read from the disk, or one whose text it was given.
/// The files they import are found by the load itself.
pub enum Pending {
    /// A file read from the disk when its turn comes. `use_compiler_internals` is whether it is the
    /// source of a builtin, which it is loaded as: see [`Pending::root`].
    Read {
        path: PathBuf,
        use_compiler_internals: bool,
    },
    /// A file whose text is in hand already — an editor's buffer, or the source the FFI supplies —
    /// so nothing is read for it. `use_compiler_internals` is as for [`Pending::Read`].
    Text {
        path: PathBuf,
        source: String,
        use_compiler_internals: bool,
    },
    /// Text a host supplies for a file that is not loaded as a program but may be embedded by one
    /// that is (`embed NAME: str from "./path";`), the host's files having no place on a disk it can
    /// point at. Named like a supplied source, relative to the supplied sources' root.
    Data { path: PathBuf, source: String },
}

impl Pending {
    /// A file to read, which may use what only the builtins' own sources may when it is one.
    fn root(path: &Path) -> Pending {
        Pending::Read {
            path: path.to_path_buf(),
            use_compiler_internals: is_builtin_source(path),
        }
    }

    /// A file whose text is given, with the same word on what it may use.
    fn text(path: PathBuf, source: String) -> Pending {
        let use_compiler_internals = is_builtin_source(&path);
        Pending::Text {
            path,
            source,
            use_compiler_internals,
        }
    }
}

/// Whether `path` is the source of an AIPL-implemented builtin: a file the table names, in the
/// directory the builtins' sources are kept in. A root that is one is the builtin it implements, and
/// so may use the compiler's internals; no other file may.
fn is_builtin_source(path: &Path) -> bool {
    aipl_syntax::builtin::Builtin::implemented_at(path).is_some()
        && path
            .parent()
            .is_some_and(|directory| directory.ends_with("aipl-mono/src"))
}

/// A program loaded: the items of its files put together into one list with the top-level
/// constants substituted away, and the source map of its files (`load_program.aipl`).
pub struct LoadedProgram {
    /// The items of every file, in the order of the files' paths.
    pub items: Vec<Item>,
    /// The files in the order they were loaded, with the places in each that a diagnostic or a
    /// language server needs to find again.
    pub sources: Vec<aipl_syntax::ast::FileSource>,
    /// Where in `sources` the file whose names are kept as written is.
    pub root_index: u32,
}

/// What loads a program: the dogfooded `load_program`, run through the embedding FFI (see
/// [`set_load_program_hook`]). Given the roots, the file whose names are kept, the project root, the
/// directory the AIPL-implemented builtins' sources are in; no native fallback.
type LoadProgramHook =
    fn(&[Pending], &Path, Option<&Path>, &Path) -> Result<LoadedProgram, Diagnostics>;

static LOAD_PROGRAM_HOOK: std::sync::OnceLock<LoadProgramHook> = std::sync::OnceLock::new();

/// Install the hook that loads a program. Idempotent: the first install wins.
pub fn set_load_program_hook(hook: LoadProgramHook) {
    let _ = LOAD_PROGRAM_HOOK.set(hook);
}

/// The program that `queue` starts: its items as one list and its source map. The work is the
/// dogfooded `load_program` (`load_program.aipl`): this is the one place the loader's AIPL meets a
/// disk, and it only hands over the roots, which of them keeps its names, the project root, and
/// where the builtins' sources are.
fn load_files(
    root: &Path,
    project_root: Option<&Path>,
    queue: Vec<Pending>,
) -> Result<LoadedProgram, Diagnostics> {
    let hook = LOAD_PROGRAM_HOOK.get().expect(
        "load_program hook not installed before loading a program \
         (call install_parser_hooks first)",
    );
    // The builtins' files are named like any file, from the project root, whether or not there is
    // such a directory there.
    let builtin_dir = aipl_syntax::builtin::Builtin::source_dir(Path::new("."));
    match hook(&queue, root, project_root, &builtin_dir) {
        Ok(program) => Ok(LoadedProgram {
            sources: program
                .sources
                .into_iter()
                .map(|source| on_disk(source, project_root))
                .collect(),
            ..program
        }),
        Err(diagnostics) => Err(Diagnostics::new(
            diagnostics.errors,
            diagnostics
                .files
                .into_iter()
                .map(|source| on_disk(source, project_root))
                .collect(),
        )),
    }
}

/// `source`, a file named from the project root, with the place it is on the disk as its `path`:
/// what a tool that opens it, or compares it with an editor's, needs. A source with no file, or
/// one loaded with no disk to be on, is as it was.
fn on_disk(
    mut source: aipl_syntax::ast::FileSource,
    project_root: Option<&Path>,
) -> aipl_syntax::ast::FileSource {
    if let (Some(root), false) = (project_root, source.path.is_empty()) {
        source.path = absolute_under(root, &source.path)
            .to_string_lossy()
            .into_owned();
    }
    source
}

/// `named`, a path from `root` (`./sub/f.aipl`), as a path on the disk.
fn absolute_under(root: &Path, named: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for component in Path::new(named).components() {
        match component {
            std::path::Component::Normal(part) => path.push(part),
            std::path::Component::ParentDir => {
                path.pop();
            }
            _ => {}
        }
    }
    path
}

/// `path` as an absolute path: made absolute against the working directory when it is relative,
/// with `.` and `..` folded out. Lexical, so a symlink is a directory like any other.
fn absolute(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        PathBuf::new()
    } else {
        std::env::current_dir().unwrap_or_default()
    };
    let mut out = base;
    for component in path.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                out.push(component.as_os_str())
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(part) => out.push(part),
        }
    }
    out
}

/// `file`, named from `project_root` (`./sub/f.aipl`), or the error to report when it is not in
/// the project.
fn named_under(file: &Path, project_root: &Path) -> Result<PathBuf, Error> {
    let file = absolute(file);
    root_relative(&file, project_root)
        .map(PathBuf::from)
        .ok_or_else(|| {
            Error::msg(format!(
                "{} is outside the project root {}, and a build reads nothing outside it",
                file.display(),
                project_root.display()
            ))
        })
}

/// Load the program `queue` starts and flatten it into one [`Program`], `root` being the file whose
/// items keep their names.
///
/// `load_program` gives each file its *view*: every name it can use, mapped to the global one it
/// stands for. It rewrites every item through its file's view into the one merged program and
/// expands what only the loader may (constants, named refinements). Keyword arguments are expanded
/// here.
fn load_queue(
    queue: Vec<Pending>,
    root: &Path,
    project_root: Option<&Path>,
) -> Result<Program, Diagnostics> {
    let LoadedProgram {
        items,
        sources,
        root_index,
    } = load_files(root, project_root, queue)?;
    // Resolve keyword arguments (and fill omitted keyword parameters from
    // their defaults) now that every reference is a final global name —
    // after this, calls are fully positional and no `ExprKind::KwArg`
    // survives into the merged program.
    let program = Program {
        items,
        sources,
        // A merged program is several files; no one file's `# ..` header
        // documents it, so it carries none.
        doc: None,
    };
    kwargs::expand_keyword_args(&program, root_index)
        .map_err(|error| Diagnostics::new(vec![error], program.sources.clone()))
}

/// Strips a `__m<digits>__` prefix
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

/// How anything the toolchain prints names a file: relative to the project root, with a
/// leading `./` (`./sub/file.aipl`), the way a person at the root would type it and can
/// click it. DESIGN_PRINCIPLES.md §7. A relative `path` is taken to be relative to the root
/// already and gets the `./` if it lacks one; an absolute one under the root has the root
/// taken off; one outside the root keeps its full spelling, since nothing shorter identifies it.
pub fn root_label(path: &Path, project_root: Option<&Path>) -> String {
    let relative = if path.is_absolute() {
        project_root.and_then(|root| root_relative(path, root))
    } else {
        Some(normalized(path))
    };
    relative.unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// `path`, a file under `root`, named from `root` (`./sub/file.aipl`), or `None` when it is not
/// under it. Lexical: nothing is asked of a disk, so a symlink is a directory like any other.
pub fn root_relative(path: &Path, root: &Path) -> Option<String> {
    path.strip_prefix(root).ok().map(normalized)
}

/// `relative`, a path below some root, as it is written under it: components joined by `/`,
/// `.` ones dropped, and a leading `./`.
fn normalized(relative: &Path) -> String {
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            std::path::Component::ParentDir => Some("..".to_string()),
            _ => None,
        })
        .collect();
    match parts.first().map(String::as_str) {
        None => ".".to_string(),
        Some("..") => parts.join("/"),
        Some(_) => format!("./{}", parts.join("/")),
    }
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
