//! Which files of a workspace import which, read from parses alone: no file has
//! to type-check to take part.

// Only the tests ask the graph anything so far.
#![cfg_attr(not(test), allow(dead_code))]

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::analysis::Analyses;
use crate::server::resolved;

/// The `from "..."` imports of a set of files, read backwards: for each file,
/// the files that import it.
#[derive(Debug, Default)]
pub(crate) struct ImportGraph {
    importers: HashMap<PathBuf, Vec<PathBuf>>,
    /// The files whose current text does not parse, so what they import is
    /// unknown.
    unparsed: Vec<PathBuf>,
}

impl ImportGraph {
    /// The graph of `files`, each a resolved path, with `read` giving a file's
    /// current text. A file `read` has nothing for is left out. `analyses` keeps
    /// each parse, so a later graph parses only the files whose text changed.
    pub fn new(
        files: &[PathBuf],
        analyses: &mut Analyses,
        read: &dyn Fn(&Path) -> Option<String>,
    ) -> ImportGraph {
        let mut graph = ImportGraph::default();
        for path in files {
            let Some(text) = read(path) else {
                continue;
            };
            // `Analyses` answers for a broken text with the last one that
            // parsed, whose imports may not be this one's.
            let Some((file, _)) = analyses
                .file(path, &text)
                .filter(|(_, parsed)| *parsed == text)
            else {
                graph.unparsed.push(path.clone());
                continue;
            };
            let directory = path.parent().unwrap_or(Path::new(""));
            let imported: HashSet<PathBuf> = file
                .imports
                .iter()
                .filter_map(|import| import.from.as_ref())
                .map(|from| resolved(&directory.join(from)))
                .collect();
            for target in imported {
                graph
                    .importers
                    .entry(target)
                    .or_default()
                    .push(path.clone());
            }
        }
        graph
    }

    /// The files that could name something `file` (a resolved path) declares:
    /// `file` itself and every file that imports it, directly or through others.
    /// A file that does not parse could import anything, so each one is among
    /// them, as are the files that import it.
    pub fn dependents(&self, file: &Path) -> HashSet<PathBuf> {
        let mut found = HashSet::new();
        let mut pending: Vec<&Path> = vec![file];
        pending.extend(self.unparsed.iter().map(PathBuf::as_path));
        while let Some(next) = pending.pop() {
            if found.insert(next.to_path_buf()) {
                let importers = self.importers.get(next).into_iter().flatten();
                pending.extend(importers.map(PathBuf::as_path));
            }
        }
        found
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

    /// Even one that used to parse, and imported nothing then.
    #[test]
    fn a_file_that_does_not_parse_depends_on_everything() {
        let mut analyses = Analyses::default();
        graph(&[("broken.aipl", "fn a() {}\n")], &mut analyses);
        let broken = ("broken.aipl", "fn (");
        let user = ("user.aipl", "import { a } from \"./broken.aipl\";\n");
        let graph = graph(&[BASE, APART, broken, user], &mut analyses);
        assert_eq!(
            dependents(&graph, "base.aipl"),
            ["base.aipl", "broken.aipl", "user.aipl"]
        );
    }
}
