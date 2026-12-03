//! Which files of a workspace import what, read from parses alone: no file has
//! to type-check to take part.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aipl_syntax::builtin::Builtin;

use crate::analysis::Analyses;
use crate::navigation::{Navigation, Site};
use crate::server::resolved;

/// What one file's `import`s name.
#[derive(Debug, Default)]
pub(crate) struct FileImports {
    /// The files of its `from "..."` imports, resolved.
    files: HashSet<PathBuf>,
    /// The builtins it imports, by canonical name less the `__builtin_` prefix.
    builtins: HashSet<String>,
}

impl FileImports {
    /// The imports of `text` as the contents of `path`, or `None` if it does not
    /// parse. `analyses` keeps the parse.
    pub fn of(path: &Path, text: &str, analyses: &mut Analyses) -> Option<FileImports> {
        // `Analyses` answers for a broken text with the last one that parsed,
        // whose imports may not be this one's.
        let (file, _) = analyses
            .file(path, text)
            .filter(|(_, parsed)| *parsed == text)?;
        let directory = path.parent().unwrap_or(Path::new(""));
        let mut imports = FileImports::default();
        for import in &file.imports {
            if let Some(from) = &import.from {
                imports.files.insert(resolved(&directory.join(from)));
            } else if let Some(library) = &import.library {
                let builtin = Builtin::named_in(library, &import.name);
                imports
                    .builtins
                    .extend(builtin.map(|b| b.callee.import_name().to_string()));
            }
        }
        Some(imports)
    }
}

/// Which files could name any of some declarations.
#[derive(Debug, Default)]
pub(crate) struct Reach {
    /// Nothing is known about where they can be named, so any file could.
    everything: bool,
    /// The files that could, and that a file importing one of could.
    files: HashSet<PathBuf>,
    /// The builtins among the declarations: a file importing one could.
    builtins: HashSet<String>,
}

impl Reach {
    /// Whether the file at `path` (resolved), importing `imports`, could.
    pub fn admits(&self, path: &Path, imports: &FileImports) -> bool {
        self.everything
            || self.files.contains(path)
            || !self.files.is_disjoint(&imports.files)
            || !self.builtins.is_disjoint(&imports.builtins)
    }
}

/// The imports of a set of files and of everything they import, readable
/// backwards: for each file, the files that import it.
#[derive(Debug, Default)]
pub(crate) struct ImportGraph {
    files: HashMap<PathBuf, FileImports>,
    importers: HashMap<PathBuf, Vec<PathBuf>>,
}

impl ImportGraph {
    /// The graph of `files`, each a resolved path, with `read` giving a file's
    /// text. A file `read` has nothing for, or whose text does not parse, is
    /// left out. `analyses` keeps each parse, so a later graph parses only the
    /// files whose text changed.
    pub fn new(
        files: &[PathBuf],
        analyses: &mut Analyses,
        read: &dyn Fn(&Path) -> Option<String>,
    ) -> ImportGraph {
        let mut graph = ImportGraph::default();
        let mut seen: HashSet<PathBuf> = files.iter().cloned().collect();
        let mut pending: Vec<PathBuf> = files.to_vec();
        while let Some(path) = pending.pop() {
            let Some(imports) = read(&path).and_then(|t| FileImports::of(&path, &t, analyses))
            else {
                continue;
            };
            for target in &imports.files {
                graph
                    .importers
                    .entry(target.clone())
                    .or_default()
                    .push(path.clone());
                if seen.insert(target.clone()) {
                    pending.push(target.clone());
                }
            }
            graph.files.insert(path, imports);
        }
        graph
    }

    /// What the file at `path` imports, if it is in the graph.
    pub fn imports(&self, path: &Path) -> Option<&FileImports> {
        self.files.get(path)
    }

    /// `file` (a resolved path) and every file that imports it, directly or
    /// through others.
    pub fn dependents(&self, file: &Path) -> HashSet<PathBuf> {
        let mut found = HashSet::new();
        let mut pending: Vec<&Path> = vec![file];
        while let Some(next) = pending.pop() {
            if found.insert(next.to_path_buf()) {
                let importers = self.importers.get(next).into_iter().flatten();
                pending.extend(importers.map(PathBuf::as_path));
            }
        }
        found
    }

    /// Which files could name any of `declarations`, as `navigation` knows them.
    /// A name that can only be written in its own file adds none.
    pub fn reach(&self, declarations: &[Site], navigation: &Navigation) -> Reach {
        let mut reach = Reach::default();
        for declaration in declarations {
            if navigation.is_file_local(declaration) {
            } else if let Some(builtin) = navigation.builtin_named(declaration) {
                reach.builtins.insert(builtin.to_string());
            } else if crate::builtin_docs::is_documentation(&declaration.file) {
                // A type or case of a builtin's source: no import names its file.
                reach.everything = true;
            } else {
                reach.files.extend(self.dependents(&declaration.file));
            }
        }
        reach
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The graph of `files`, given as `(name, text)` in one directory.
    fn graph(files: &[(&str, &str)], analyses: &mut Analyses) -> ImportGraph {
        aipl_codegen::install_parser_hooks();
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|(name, _)| Path::new("/w").join(name))
            .collect();
        ImportGraph::new(&paths, analyses, &|path| {
            files
                .iter()
                .find(|(name, _)| path == Path::new("/w").join(name))
                .map(|(_, text)| text.to_string())
        })
    }

    /// The names of the files that depend on `name`, in order.
    fn dependents(graph: &ImportGraph, name: &str) -> Vec<String> {
        let mut names: Vec<String> = graph
            .dependents(&Path::new("/w").join(name))
            .iter()
            .map(|path| {
                path.strip_prefix("/w")
                    .expect("in /w")
                    .display()
                    .to_string()
            })
            .collect();
        names.sort();
        names
    }

    const BASE: (&str, &str) = ("base.aipl", "pub fn base() {}\n");
    const MIDDLE: (&str, &str) = ("middle.aipl", "import { base } from \"./base.aipl\";\n");
    const TOP: (&str, &str) = ("top.aipl", "import { x } from \"./middle.aipl\";\n");
    const APART: (&str, &str) = ("apart.aipl", "import { print } from builtins;\n");

    #[test]
    fn importers_are_followed_through_others() {
        let graph = graph(&[BASE, MIDDLE, TOP, APART], &mut Analyses::default());
        assert_eq!(
            dependents(&graph, "base.aipl"),
            ["base.aipl", "middle.aipl", "top.aipl"]
        );
        assert_eq!(dependents(&graph, "top.aipl"), ["top.aipl"]);
    }

    #[test]
    fn a_cycle_ends() {
        let one = ("one.aipl", "import { b } from \"./two.aipl\";\n");
        let two = ("two.aipl", "import { a } from \"./one.aipl\";\n");
        let graph = graph(&[one, two], &mut Analyses::default());
        assert_eq!(dependents(&graph, "one.aipl"), ["one.aipl", "two.aipl"]);
    }

    /// Even one that used to parse: its old imports are not this text's.
    #[test]
    fn a_file_that_does_not_parse_is_left_out() {
        let mut analyses = Analyses::default();
        graph(&[MIDDLE], &mut analyses);
        let broken = ("middle.aipl", "import { base } from \"./base.aipl\";\nfn (");
        let graph = graph(&[BASE, broken, TOP], &mut analyses);
        assert_eq!(dependents(&graph, "base.aipl"), ["base.aipl"]);
    }

    /// A file the list does not name is read when one of them imports it.
    #[test]
    fn imports_are_followed_out_of_the_files_given() {
        aipl_codegen::install_parser_hooks();
        let graph = ImportGraph::new(
            &[PathBuf::from("/w/top.aipl")],
            &mut Analyses::default(),
            &|path| {
                [BASE, MIDDLE, TOP]
                    .iter()
                    .find(|(name, _)| path == Path::new("/w").join(name))
                    .map(|(_, text)| text.to_string())
            },
        );
        assert_eq!(
            dependents(&graph, "base.aipl"),
            ["base.aipl", "middle.aipl", "top.aipl"]
        );
    }
}
