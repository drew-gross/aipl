//! How a baked `assert` or `trace` names its file.
//!
//! The rewrites themselves — `assert(cond)` into `__assert(cond, "sub/lib.aipl:13 cond")` and
//! `trace(expr)` into the block that prints and yields it — are `bake.aipl`, run by the parser
//! entry `parse_and_bake`. What stays on this side is the name the file goes by in that string,
//! since a source text alone does not say which file it is: the loader is the first place that
//! holds both it and the path.

use std::path::Path;

use crate::file_label;

/// What a baked location names a file: [`crate::root_label`], `./` and forward slashes
/// included, so the string reads the same on every platform and is the name a diagnostic
/// about the file uses.
///
/// A file outside the project root — or one loaded with no project root known, which is
/// every in-memory entry point — falls back to its bare name, the same thing [`file_label`]
/// shows a diagnostic about it. An absolute path would be both noisy and particular to one
/// machine.
pub(crate) fn location_label(path: &Path, project_root: Option<&Path>) -> String {
    if path.is_absolute() && !project_root.is_some_and(|root| path.starts_with(root)) {
        return file_label(path);
    }
    crate::root_label(path, project_root)
}

/// `rel`'s components joined with forward slashes.
pub(crate) fn slash_joined(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}
