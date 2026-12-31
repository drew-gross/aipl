//! The language server: the requests it answers, and the CLI that serves them.
//!
//! Most of these drive [`aipl::lsp::Server`] in process — it does no I/O of
//! its own, so a test hands it a JSON message and reads the answer, with no
//! subprocess and no protocol framing in the way. One test at the bottom does
//! spawn `aipl lsp` and hold a real conversation with it, because the framing
//! and the CLI wiring are exactly what the in-process tests cannot see.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use aipl::lsp::{Reaction, Server};
use serde_json::{json, Value};

/// A directory of `.aipl` files to answer requests against, removed when the
/// test ends.
///
/// Tagged as well as pid-stamped: under `cargo test` several of these live in
/// one process at once, so the pid alone would have them share a directory.
struct Workspace {
    dir: PathBuf,
}

impl Workspace {
    fn new(tag: &str, files: &[(&str, &str)]) -> Workspace {
        let dir = std::env::temp_dir().join(format!("aipl-lsp-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create workspace");
        for (name, text) in files {
            if let Some(parent) = dir.join(name).parent() {
                fs::create_dir_all(parent).expect("create directory");
            }
            fs::write(dir.join(name), text).expect("write source");
        }
        Workspace { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The URI an editor would send for one of these files. Built the way the
    /// server builds one, so a comparison between the two is meaningful: the
    /// directory is resolved, which on macOS turns `/var/...` into
    /// `/private/var/...`.
    fn uri(&self, name: &str) -> String {
        let path = fs::canonicalize(self.path(name)).expect("resolve source path");
        format!("file://{}", path.display())
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A server with `name` open, holding exactly what is on disk.
fn opened(workspace: &Workspace, name: &str) -> Server {
    aipl::install_parser_hooks();
    let mut server = Server::new();
    let text = fs::read_to_string(workspace.path(name)).expect("read source");
    open(&mut server, &workspace.uri(name), &text);
    server
}

fn open(server: &mut Server, uri: &str, text: &str) {
    notify(
        server,
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": uri, "languageId": "aipl", "version": 1, "text": text } }),
    );
}

/// Send a request and return its `result`.
fn request(server: &mut Server, method: &str, params: Value) -> Value {
    let reaction = server.handle(&json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
    }));
    let message = reaction
        .message
        .unwrap_or_else(|| panic!("{method} left the request unanswered"));
    assert_eq!(message["id"], json!(1), "answered the request it was asked");
    assert!(
        message.get("error").is_none(),
        "{method} failed: {}",
        message["error"]
    );
    message["result"].clone()
}

/// Send a request that is expected to fail, and return the reason it gave.
fn request_error(server: &mut Server, method: &str, params: Value) -> String {
    let reaction = server.handle(&json!({
        "jsonrpc": "2.0", "id": 1, "method": method, "params": params,
    }));
    let message = reaction
        .message
        .unwrap_or_else(|| panic!("{method} left the request unanswered"));
    message["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("{method} did not fail: {message}"))
        .to_string()
}

/// Run the check the diagnostics worker would, which is what gives a document
/// names the server can answer about.
fn analysed(server: &mut Server, workspace: &Workspace, name: &str) {
    server
        .diagnostics(&workspace.uri(name))
        .expect("a document to check");
}

fn notify(server: &mut Server, method: &str, params: Value) -> Reaction {
    server.handle(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
}

/// The LSP position of the start of `snippet`, which must occur exactly once in
/// `text` — so a test says where it is pointing by quoting the code rather than
/// by counting lines.
fn cursor_on(text: &str, snippet: &str) -> Value {
    let found = text
        .find(snippet)
        .unwrap_or_else(|| panic!("no {snippet:?}"));
    assert!(
        text[found + 1..].find(snippet).is_none(),
        "{snippet:?} is not unique in the source"
    );
    let line = text[..found].matches('\n').count();
    let line_start = text[..found].rfind('\n').map(|at| at + 1).unwrap_or(0);
    json!({ "line": line, "character": text[line_start..found].chars().count() })
}

/// The definition request, as a `(uri, start-line, start-character)` triple.
fn definition_at(server: &mut Server, uri: &str, position: Value) -> Value {
    request(
        server,
        "textDocument/definition",
        json!({ "textDocument": { "uri": uri }, "position": position }),
    )
}

/// Two files: a root that imports a helper, and the helper.
const ROOT: &str = "import { add } from \"./util.aipl\";\n\
                    \n\
                    fn main() {\n\
                    \u{20}   mut total = add(2, 3);\n\
                    \u{20}   set total = add(total, 1);\n\
                    }\n";

const UTIL: &str = "# Helpers for the root file.\n\
                    \n\
                    import { wrapping_add as + } from builtins;\n\
                    \n\
                    # Adds two integers.\n\
                    pub fn add(a: i64, b: i64) -> i64 {\n\
                    \u{20}   a + b\n\
                    }\n";

/// The lexer scope the server turns a cursor position into a name with. It is
/// read from the lexer rather than re-derived, so a rename there must be
/// noticed here — this is what notices it.
#[test]
fn an_identifier_still_lexes_as_variable_other() {
    aipl::install_parser_hooks();
    let source = "fn add(a: i64) -> i64 { a }";
    let tokens = aipl::token_scopes(source).expect("lex");
    let add = tokens
        .iter()
        .find(|token| source[token.span.clone()] == *"add")
        .expect("the declared name is a token");
    assert_eq!(
        add.scope, "variable.other.aipl",
        "aipl-lsp's IDENTIFIER_SCOPE names this scope; update it with the lexer"
    );
}

/// The references request, as `(uri, line, character)` triples in the order
/// the server gave them.
fn references_at(
    server: &mut Server,
    uri: &str,
    position: Value,
    include_declaration: bool,
) -> Vec<(String, u64, u64)> {
    let found = request(
        server,
        "textDocument/references",
        json!({
            "textDocument": { "uri": uri },
            "position": position,
            "context": { "includeDeclaration": include_declaration },
        }),
    );
    found
        .as_array()
        .unwrap_or_else(|| panic!("no list of references: {found}"))
        .iter()
        .map(|location| {
            (
                location["uri"].as_str().expect("uri").to_string(),
                location["range"]["start"]["line"].as_u64().expect("line"),
                location["range"]["start"]["character"]
                    .as_u64()
                    .expect("character"),
            )
        })
        .collect()
}

fn triple(uri: &str, at: Value) -> (String, u64, u64) {
    (
        uri.to_string(),
        at["line"].as_u64().expect("line"),
        at["character"].as_u64().expect("character"),
    )
}

/// Two structs that share a field name, and a function that shares it too.
const SHARED_NAME: &str = "import { wrapping_add as + } from builtins;\n\
                           \n\
                           struct Pair { name: i64, other: i64 }\n\
                           \n\
                           struct Tag { name: i64 }\n\
                           \n\
                           fn name(self: Pair) -> i64 { self.other }\n\
                           \n\
                           fn read(pair: Pair, tag: Tag) -> i64 { pair.name + tag.name }\n\
                           \n\
                           fn call() -> i64 { read(Pair { name: 1, other: 2 }, Tag { name: 3 }) }\n\
                           \n\
                           fn built(n: i64) -> Pair { name: n, other: n }\n\
                           \n\
                           fn both(pair: Pair) -> i64 { name(pair) + pair.name() }\n\
                           \n\
                           fn mapped(pairs: Pair[]) -> i64[] { pairs$name }\n";

/// The position `past` characters after the start of `snippet`.
fn past_start(text: &str, snippet: &str, past: u64) -> Value {
    let mut at = cursor_on(text, snippet);
    at["character"] = json!(at["character"].as_u64().expect("character") + past);
    at
}

/// `SHARED_NAME` open and checked.
fn shared_name(tag: &str) -> (Workspace, Server) {
    let workspace = Workspace::new(tag, &[("main.aipl", SHARED_NAME)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    (workspace, server)
}

/// Where the declaration `definition` jumps to starts, as `(line, character)`.
fn jumps_to(server: &mut Server, workspace: &Workspace, at: &str, past: u64) -> Value {
    let uri = workspace.uri("main.aipl");
    let location = definition_at(server, &uri, past_start(SHARED_NAME, at, past));
    assert_eq!(location["uri"], json!(uri));
    location["range"]["start"].clone()
}

/// The name after `.` or `$` is a field of the type read from, so it goes to
/// that type's field — never to `fn name`, and never to another struct's field
/// of the same name.
#[test]
fn a_field_goes_to_the_field_of_the_type_it_is_read_from() {
    let (workspace, mut server) = shared_name("a_field_goes_to_the_fiel");
    let pair_name = cursor_on(SHARED_NAME, "name: i64, other");
    let tag_name = cursor_on(SHARED_NAME, "name: i64 }\n\nfn name");
    assert_eq!(
        jumps_to(&mut server, &workspace, "name + tag", 0),
        pair_name
    );
    assert_eq!(
        jumps_to(&mut server, &workspace, "name }\n\nfn call", 0),
        tag_name
    );
    // `pairs$name` maps the field over the array.
    assert_eq!(jumps_to(&mut server, &workspace, "$name", 1), pair_name);
}

#[test]
fn a_call_goes_to_the_function_not_to_a_field_of_the_same_name() {
    let (workspace, mut server) = shared_name("a_call_goes_to_the_funct");
    let function = cursor_on(SHARED_NAME, "name(self");
    assert_eq!(
        jumps_to(&mut server, &workspace, "name(pair) +", 0),
        function
    );
    assert_eq!(jumps_to(&mut server, &workspace, "name() }", 0), function);
}

#[test]
fn a_field_in_a_struct_literal_goes_to_the_field_of_that_struct() {
    let (workspace, mut server) = shared_name("a_field_in_a_struct_lite");
    assert_eq!(
        jumps_to(&mut server, &workspace, "name: 1,", 0),
        cursor_on(SHARED_NAME, "name: i64, other")
    );
    assert_eq!(
        jumps_to(&mut server, &workspace, "name: 3 }", 0),
        cursor_on(SHARED_NAME, "name: i64 }\n\nfn name")
    );
    assert_eq!(
        jumps_to(&mut server, &workspace, "name: n,", 0),
        cursor_on(SHARED_NAME, "name: i64, other"),
        "in the body shorthand too"
    );
}

/// Every place `Pair`'s field is used — read, mapped, and written in a
/// literal — and not `Tag`'s field or the function that share its spelling.
#[test]
fn the_references_of_a_field_are_that_fields_uses() {
    let (workspace, mut server) = shared_name("the_references_of_a_fiel");
    let uri = workspace.uri("main.aipl");
    let at = |snippet: &str| triple(&uri, cursor_on(SHARED_NAME, snippet));
    let uses = vec![
        at("name + tag"),
        at("name: 1,"),
        at("name: n,"),
        triple(&uri, past_start(SHARED_NAME, "$name", 1)),
    ];
    let declaration = at("name: i64, other");

    // Asked from a use, and asked from the declaration, it is the same list.
    for from in ["name + tag", "name: i64, other"] {
        let mut everything = vec![declaration.clone()];
        everything.extend(uses.clone());
        assert_eq!(
            references_at(&mut server, &uri, cursor_on(SHARED_NAME, from), true),
            everything,
            "from {from:?}"
        );
        assert_eq!(
            references_at(&mut server, &uri, cursor_on(SHARED_NAME, from), false),
            uses,
            "includeDeclaration: false leaves out the declaration only"
        );
    }
}

/// A variant whose cases have named slots, read off a value known to be one case and passed by
/// keyword at a construction.
const CASE_FIELD: &str =
    "variant Shape = Circle(radius: i64, label: str = \"c\") | Square(side: i64)\n\
                          \n\
                          fn grow(self: Circle) -> i64 { self.radius }\n\
                          \n\
                          fn make() -> Shape { Circle(3, label = \"x\") }\n";

/// A named slot of a case is a place to go to and to find: its declaration, the reads of it
/// off a value of that case, and the keyword arguments that supply it.
#[test]
fn the_references_of_a_case_slot_are_its_reads_and_keyword_arguments() {
    let workspace = Workspace::new("case_slot_references", &[("main.aipl", CASE_FIELD)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let at = |snippet: &str| triple(&uri, cursor_on(CASE_FIELD, snippet));

    // The read of `radius`, from the use and from the declaration.
    for from in ["radius }", "radius: i64"] {
        assert_eq!(
            references_at(&mut server, &uri, cursor_on(CASE_FIELD, from), true),
            vec![at("radius: i64"), at("radius }")],
            "from {from:?}"
        );
    }
    // The keyword argument of `label`, which no read mentions.
    for from in ["label: str", "label = "] {
        assert_eq!(
            references_at(&mut server, &uri, cursor_on(CASE_FIELD, from), true),
            vec![at("label: str"), at("label = ")],
            "from {from:?}"
        );
    }
}

/// A use in a file nobody has opened is still a use: the references are the
/// project's, found by checking each workspace file that mentions the name. A
/// file that does not compile has nothing resolved to list and is left out, and
/// a file that does not mention the name is never checked.
#[test]
fn the_references_include_files_that_are_not_open() {
    const LIBRARY: &str = "pub fn helper(n: i64) -> i64 { n }\n";
    const USER: &str = "import { helper } from \"./library.aipl\";\n\
                        \n\
                        fn twice(n: i64) -> i64 { helper(helper(n)) }\n";
    let workspace = Workspace::new(
        "references_unopened",
        &[
            ("library.aipl", LIBRARY),
            ("user.aipl", USER),
            ("broken.aipl", "fn bad() -> i64 { helper(missing) }\n"),
            ("unrelated.aipl", "fn other() -> i64 { 1 }\n"),
        ],
    );
    let mut server = opened(&workspace, "library.aipl");
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    analysed(&mut server, &workspace, "library.aipl");

    let user = workspace.uri("user.aipl");
    let from = cursor_on(LIBRARY, "helper");
    let expected = vec![
        triple(&workspace.uri("library.aipl"), from.clone()),
        triple(&user, cursor_on(USER, "helper }")),
        triple(&user, cursor_on(USER, "helper(helper")),
        triple(&user, past_start(USER, "helper(helper", 7)),
    ];
    // Twice: the second answer comes from what the first kept.
    for _ in 0..2 {
        assert_eq!(
            references_at(
                &mut server,
                &workspace.uri("library.aipl"),
                from.clone(),
                true
            ),
            expected
        );
    }
}

/// A local, a positional parameter included, is only written in its own file, so
/// a file that does not compile and spells the same word is no obstacle to
/// listing its uses. A keyword parameter is named by calls, so that file is.
#[test]
fn the_references_of_a_local_look_no_further_than_its_file() {
    let main = "import { wrapping_add as + } from builtins;\n\
                \n\
                fn sum(first: i64, step: i64 = 1) -> i64 {\n\
                \u{20}   let total = first + step;\n\
                \u{20}   total + total\n\
                }\n";
    let broken = "import { sum } from \"./main.aipl\";\n\
                  fn bad(first: i64) -> i64 { let total = step; first + missing }\n";
    let workspace = Workspace::new(
        "local-references",
        &[("main.aipl", main), ("broken.aipl", broken)],
    );
    let mut server = opened(&workspace, "main.aipl");
    open(&mut server, &workspace.uri("broken.aipl"), broken);
    analysed(&mut server, &workspace, "main.aipl");
    analysed(&mut server, &workspace, "broken.aipl");
    let uri = workspace.uri("main.aipl");
    let at = |snippet: &str, past| triple(&uri, past_start(main, snippet, past));

    assert_eq!(
        references_at(&mut server, &uri, cursor_on(main, "total = first"), true),
        vec![
            at("total = first", 0),
            at("total + total", 0),
            at("total + total", 8)
        ]
    );
    assert_eq!(
        references_at(&mut server, &uri, cursor_on(main, "first: i64"), false),
        vec![at("first + step", 0)]
    );
    let error = request_error(
        &mut server,
        "textDocument/references",
        json!({
            "textDocument": { "uri": uri },
            "position": cursor_on(main, "step: i64"),
            "context": { "includeDeclaration": true },
        }),
    );
    assert!(
        error.starts_with("cannot list every use of `step`"),
        "{error}"
    );
}

/// A function or constant that is not `pub` can only be named in its own file.
/// A `pub` one can be imported, so a file that spells it and does not compile
/// is in the way.
#[test]
fn the_references_of_a_private_declaration_look_no_further_than_its_file() {
    let main = "let LIMIT = 3;\n\
                \n\
                pub let SHARED = 4;\n\
                \n\
                fn helper() -> i64 { LIMIT }\n\
                \n\
                pub fn entry() -> i64 { helper() }\n";
    let broken = "import { SHARED, entry } from \"./main.aipl\";\n\
                  fn bad() -> i64 { helper(LIMIT, SHARED, entry) + missing }\n";
    let workspace = Workspace::new(
        "private-references",
        &[("main.aipl", main), ("broken.aipl", broken)],
    );
    let mut server = opened(&workspace, "main.aipl");
    open(&mut server, &workspace.uri("broken.aipl"), broken);
    analysed(&mut server, &workspace, "main.aipl");
    analysed(&mut server, &workspace, "broken.aipl");
    let uri = workspace.uri("main.aipl");
    let at = |snippet: &str, past| triple(&uri, past_start(main, snippet, past));

    assert_eq!(
        references_at(&mut server, &uri, cursor_on(main, "LIMIT = 3"), true),
        vec![at("LIMIT = 3", 0), at("LIMIT }", 0)]
    );
    assert_eq!(
        references_at(&mut server, &uri, cursor_on(main, "helper() -> i64"), true),
        vec![at("helper() -> i64", 0), at("helper() }", 0)]
    );
    for (declaration, name) in [("SHARED = 4", "SHARED"), ("entry() -> i64", "entry")] {
        let error = request_error(
            &mut server,
            "textDocument/references",
            json!({
                "textDocument": { "uri": uri },
                "position": cursor_on(main, declaration),
                "context": { "includeDeclaration": true },
            }),
        );
        assert!(
            error.starts_with(&format!("cannot list every use of `{name}`")),
            "{error}"
        );
    }
}

/// Only a file that imports the declaring one, directly or through others, can
/// name what it declares. A field is read off a value got through a file in
/// between; a file that only spells the same word is not looked at, so it is no
/// obstacle even when it does not compile.
#[test]
fn the_references_look_only_at_files_that_import_the_declaration() {
    let base = "pub fn make() -> Pair { first: 1 }\n\
                \n\
                pub struct Pair { first: i64 }\n";
    let middle = "import { Pair, make } from \"./base.aipl\";\n\
                  \n\
                  pub fn made() -> Pair { make() }\n";
    let top = "import { made } from \"./middle.aipl\";\n\
               \n\
               fn main() { let pair = made(); pair; pair.first; }\n";
    let apart = "fn bad() -> i64 { first + missing }\n";
    let workspace = Workspace::new(
        "import-graph-references",
        &[
            ("base.aipl", base),
            ("middle.aipl", middle),
            ("top.aipl", top),
            ("apart.aipl", apart),
        ],
    );
    let mut server = opened(&workspace, "base.aipl");
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    open(&mut server, &workspace.uri("apart.aipl"), apart);
    analysed(&mut server, &workspace, "apart.aipl");
    let uri = workspace.uri("base.aipl");
    let found = references_at(&mut server, &uri, cursor_on(base, "first: i64"), false);
    assert!(
        found.contains(&triple(
            &workspace.uri("top.aipl"),
            past_start(top, "pair.first", 5)
        )),
        "{found:?}"
    );
}

/// A check of an importer covers the files it imports, `.test` blocks and all,
/// and a failed check is made again once a file it read has changed.
#[test]
fn the_references_cover_what_an_importer_reads_and_retry_a_mended_file() {
    let library = "import { equal as == } from builtins;\n\
                   \n\
                   pub fn helper() -> i64 { 1 }.test({ assert(helper() == 1); })\n";
    let inner = "import { helper } from \"./a_library.aipl\";\n\
                 \n\
                 pub fn inner() -> i64 { helper() }.test({ helper(); })\n";
    let outer = "import { inner } from \"./b_inner.aipl\";\n\
                 \n\
                 fn outer() -> i64 { inner() }\n";
    let user = "import { helper } from \"./a_library.aipl\";\n\
                import { gone } from \"./gone.aipl\";\n\
                \n\
                fn user() -> i64 { helper() }\n";
    let workspace = Workspace::new(
        "importers-first-references",
        &[
            ("a_library.aipl", library),
            ("b_inner.aipl", inner),
            ("c_outer.aipl", outer),
            ("d_user.aipl", user),
        ],
    );
    let mut server = opened(&workspace, "a_library.aipl");
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    let uri = workspace.uri("a_library.aipl");
    let from = cursor_on(library, "helper() -> i64");
    let at = |file: &str, text: &str, snippet: &str, past| {
        triple(&workspace.uri(file), past_start(text, snippet, past))
    };
    let found = references_at(&mut server, &uri, from.clone(), false);
    for expected in [
        at("a_library.aipl", library, "helper() ==", 0),
        at("b_inner.aipl", inner, "helper() }.test", 0),
        at("b_inner.aipl", inner, "helper(); })", 0),
    ] {
        assert!(found.contains(&expected), "{expected:?} in {found:?}");
    }

    // `d_user.aipl` imports a file that is not there, so its check failed.
    let user_use = at("d_user.aipl", user, "helper() }", 0);
    assert!(!found.contains(&user_use), "{found:?}");
    let mended = "import { helper } from \"./a_library.aipl\";\n\
                  \n\
                  fn user() -> i64 { helper() }\n";
    fs::write(workspace.path("d_user.aipl"), mended).expect("write");
    let found = references_at(&mut server, &uri, from, false);
    let user_use = at("d_user.aipl", mended, "helper() }", 0);
    assert!(found.contains(&user_use), "{found:?}");
}

/// A client that can report file changes is asked to, and what it reports is
/// loaded afresh: until then a file once loaded is taken to be as it was.
#[test]
fn a_change_the_client_reports_replaces_what_was_loaded() {
    let library = "pub fn helper() -> i64 { 1 }\n";
    let user = "import { helper } from \"./a_library.aipl\";\n\
                \n\
                fn user() -> i64 { helper() }\n";
    let workspace = Workspace::new(
        "watched-files",
        &[("a_library.aipl", library), ("b_user.aipl", user)],
    );
    aipl::install_parser_hooks();
    let mut server = Server::new();
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({
            "rootUri": format!("file://{}", root.display()),
            "capabilities": { "workspace": {
                "didChangeWatchedFiles": { "dynamicRegistration": true },
            } },
        }),
    );
    let registration = notify(&mut server, "initialized", json!({}))
        .message
        .expect("a request to watch the files");
    assert_eq!(registration["method"], json!("client/registerCapability"));
    // The client's answer needs none of its own.
    let answered = server.handle(&json!({
        "jsonrpc": "2.0", "id": registration["id"], "result": null,
    }));
    assert!(answered.message.is_none(), "{:?}", answered.message);

    // The importer stays closed, so its checks are made with what was kept.
    let uri = workspace.uri("a_library.aipl");
    open(&mut server, &uri, library);
    let user_use = triple(
        &workspace.uri("b_user.aipl"),
        past_start(user, "helper() }", 0),
    );
    let found = references_at(&mut server, &uri, cursor_on(library, "helper()"), false);
    assert!(found.contains(&user_use), "{found:?}");

    // The declaration moves down a line. A use in the importer is found only if
    // its check sees the declaration where it now is.
    let moved = "\npub fn helper() -> i64 { 1 }\n";
    fs::write(workspace.path("a_library.aipl"), moved).expect("write");
    change(&mut server, &uri, 2, moved);
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({ "changes": [{ "uri": uri, "type": 2 }] }),
    );
    let found = references_at(&mut server, &uri, cursor_on(moved, "helper()"), false);
    assert!(found.contains(&user_use), "{found:?}");
}

/// A program that imports a builtin loads its source, but does not cover the
/// workspace's own copy of it: that is checked for itself.
#[test]
fn the_references_look_into_a_builtins_own_source_that_a_check_loaded() {
    let height = include_str!("../../crates/aipl-mono/src/builtin_height.aipl");
    let main = "import { height, wrapping_add as + } from builtins;\n\
                import { len } from lists;\n\
                \n\
                fn count(grid: i64[,]) -> u64 { grid.height() + [1].len() }\n";
    let workspace = Workspace::new(
        "builtin-source-references",
        &[("a_main.aipl", main), ("builtin_height.aipl", height)],
    );
    let mut server = opened(&workspace, "a_main.aipl");
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    let uri = workspace.uri("a_main.aipl");
    let found = references_at(&mut server, &uri, past_start(main, ".len()", 1), false);
    let own = workspace.uri("builtin_height.aipl");
    assert!(found.iter().any(|(file, ..)| *file == own), "{found:?}");
}

/// An importer's check holds what the `.test` and `.benchmark` blocks of the
/// files it imports name: here `c_top.aipl`'s is the one check made of
/// `b_middle.aipl`.
#[test]
fn the_references_include_the_test_blocks_of_an_imported_file() {
    let base = "pub fn target() -> i64 { 1 }\n";
    let middle = "import { target } from \"./a_base.aipl\";\n\
                  \n\
                  pub fn middle() -> i64 { 2 }.test({ target(); }).benchmark({ target(); })\n";
    let top = "import { target } from \"./a_base.aipl\";\n\
               import { middle } from \"./b_middle.aipl\";\n\
               \n\
               fn top() -> i64 { middle(); target() }\n";
    let workspace = Workspace::new(
        "imported-test-references",
        &[
            ("a_base.aipl", base),
            ("b_middle.aipl", middle),
            ("c_top.aipl", top),
        ],
    );
    let mut server = opened(&workspace, "a_base.aipl");
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    let uri = workspace.uri("a_base.aipl");
    let found = references_at(&mut server, &uri, cursor_on(base, "target"), false);
    for block in [".test({ target()", ".benchmark({ target()"] {
        let used = triple(
            &workspace.uri("b_middle.aipl"),
            past_start(
                middle,
                block,
                block.find("target").expect("in the block") as u64,
            ),
        );
        assert!(found.contains(&used), "{block}: {found:?}");
    }
}

/// A builtin is named by the files that import it, and no others.
#[test]
fn the_references_of_a_builtin_look_at_the_files_that_import_it() {
    let main = "import { len } from lists;\n\
                \n\
                fn count(values: i64[]) -> u64 { values.len() }\n";
    let user = "import { len } from lists;\n\
                \n\
                fn size(text: str) -> u64 { text.len() }\n";
    let apart = "fn bad() -> i64 { len + missing }\n";
    let workspace = Workspace::new(
        "builtin-references",
        &[
            ("main.aipl", main),
            ("user.aipl", user),
            ("apart.aipl", apart),
        ],
    );
    let mut server = opened(&workspace, "main.aipl");
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    open(&mut server, &workspace.uri("apart.aipl"), apart);
    analysed(&mut server, &workspace, "apart.aipl");
    let uri = workspace.uri("main.aipl");
    let found = references_at(&mut server, &uri, past_start(main, ".len()", 1), false);
    for (file, text, at) in [("main.aipl", main, ".len()"), ("user.aipl", user, ".len()")] {
        let used = triple(&workspace.uri(file), past_start(text, at, 1));
        assert!(found.contains(&used), "{file}: {found:?}");
    }
}

#[test]
fn the_references_of_a_function_are_its_calls() {
    let (workspace, mut server) = shared_name("the_references_of_a_func");
    let uri = workspace.uri("main.aipl");
    let at = |snippet: &str| triple(&uri, cursor_on(SHARED_NAME, snippet));
    assert_eq!(
        references_at(&mut server, &uri, cursor_on(SHARED_NAME, "name(self"), true),
        vec![at("name(self"), at("name(pair) +"), at("name() }")]
    );
}

/// Until the compiler has finished with the current text there is nothing it
/// can say, and the request fails with that reason: an empty answer would read
/// as "nothing refers to this".
/// A `.test` block is checked as a function of its own, and its names are
/// resolved like any other's.
#[test]
fn a_field_read_in_a_test_block_goes_to_the_field() {
    let source = "import { equal as == } from builtins;\n\
                  \n\
                  struct Pair { name: i64 }\n\
                  \n\
                  fn name(self: Pair) -> i64 { self.name } #[allow]\n\
                  \n\
                  fn make() -> Pair { name: 1 }.test({\n\
                  \u{20}   let pairs = [make()];\n\
                  \u{20}   assert(pairs$name == [1]);\n\
                  })\n";
    let workspace = Workspace::new("test-block", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let mut at = cursor_on(source, "$name ==");
    at["character"] = json!(at["character"].as_u64().expect("character") + 1);
    let location = definition_at(&mut server, &uri, at);
    assert_eq!(location["range"]["start"], cursor_on(source, "name: i64 }"));
}

/// A local name goes to the binding that introduced it, whichever kind it is,
/// and a shadowing one goes to the shadow.
#[test]
fn a_local_goes_to_its_binding() {
    let source = "import { wrapping_add as + } from builtins;\nimport { map } from lists;\n\
                  \n\
                  fn sum(first: i64, xs: i64[]) -> i64[] {\n\
                  \u{20}   mut total = first;\n\
                  \u{20}   for (let x : xs) {\n\
                  \u{20}       set total = x;\n\
                  \u{20}   }\n\
                  \u{20}   let doubled = total + total;\n\
                  \u{20}   let shadow = doubled;\n\
                  \u{20}   let shadow = shadow + 1;\n\
                  \u{20}   xs.map(|y| y + shadow + first)\n\
                  }\n";
    let workspace = Workspace::new("locals", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let goes = |server: &mut Server, from: &str, to: &str| {
        let location = definition_at(server, &uri, cursor_on(source, from));
        assert_eq!(
            location["range"]["start"],
            cursor_on(source, to),
            "from {from:?}"
        );
    };
    goes(&mut server, "first;", "first: i64");
    goes(&mut server, "total = first", "total = first;\n\u{20}   for");
    goes(&mut server, "x;", "x : xs");
    goes(&mut server, "xs) {", "xs: i64[]");
    goes(
        &mut server,
        "total + total;\n\u{20}   let shadow = d",
        "total = first;\n\u{20}   for",
    );
    goes(&mut server, "shadow + 1", "shadow = doubled");
    goes(&mut server, "y + shadow", "y| y + shadow");
}

/// A name in an import list goes to the declaration it imports.
#[test]
fn an_import_goes_to_what_it_imports() {
    let workspace = Workspace::new(
        "import-definition",
        &[("main.aipl", ROOT), ("util.aipl", UTIL)],
    );
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let location = definition_at(
        &mut server,
        &workspace.uri("main.aipl"),
        cursor_on(ROOT, "add }"),
    );
    assert_eq!(location["uri"], json!(workspace.uri("util.aipl")));
    assert_eq!(location["range"]["start"], cursor_on(UTIL, "add(a: i64"));
}

/// The quoted path of an import goes to the start of the file it names, whether
/// or not the importing file type-checks.
#[test]
fn an_import_path_goes_to_the_file() {
    let main = "import { add } from \"./util.aipl\";\n\
                import { gone } from \"./missing.aipl\";\n\
                fn main() { add(true, 1); }\n";
    let workspace = Workspace::new(
        "import-path-definition",
        &[("main.aipl", main), ("util.aipl", UTIL)],
    );
    let mut server = opened(&workspace, "main.aipl");
    let start = json!({ "line": 0, "character": 0 });
    for (from, past) in [("\"./util", 0), ("util.aipl", 2), ("\"./util.aipl\"", 13)] {
        let location = definition_at(
            &mut server,
            &workspace.uri("main.aipl"),
            past_start(main, from, past),
        );
        assert_eq!(
            location,
            json!({
                "uri": workspace.uri("util.aipl"),
                "range": { "start": start, "end": start },
            })
        );
    }
    let error = request_error(
        &mut server,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": workspace.uri("main.aipl") },
            "position": cursor_on(main, "missing"),
        }),
    );
    assert!(error.starts_with("there is no file at "), "{error}");
}

/// A request for a document the compiler has not checked at its current text
/// checks it then, rather than failing until the background check arrives.
#[test]
fn a_request_before_the_check_has_finished_checks_the_document_itself() {
    let workspace = Workspace::new("not-yet", &[("main.aipl", SHARED_NAME)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let at = cursor_on(SHARED_NAME, "name + tag");
    let declaration = cursor_on(SHARED_NAME, "name: i64, other");
    assert_eq!(
        definition_at(&mut server, &uri, at.clone())["range"]["start"],
        declaration
    );

    // An edit makes the last check out of date; the answer is for the new text.
    let edited = format!("\n{SHARED_NAME}");
    change(&mut server, &uri, 2, &edited);
    let moved = definition_at(&mut server, &uri, cursor_on(&edited, "name + tag"));
    assert_eq!(
        moved["range"]["start"],
        cursor_on(&edited, "name: i64, other")
    );
}

/// A check a request ran is published rather than run again — once, and only
/// for the text it was run on.
#[test]
fn a_check_a_request_ran_is_published_instead_of_run_again() {
    let workspace = Workspace::new("checked", &[("main.aipl", SHARED_NAME)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(
        server.take_checked(&uri),
        None,
        "nothing has been asked yet"
    );

    definition_at(&mut server, &uri, cursor_on(SHARED_NAME, "name + tag"));
    let message = server
        .take_checked(&uri)
        .expect("the check the request ran");
    assert_eq!(message["method"], json!("textDocument/publishDiagnostics"));
    assert_eq!(message["params"]["diagnostics"], json!([]));
    assert_eq!(server.take_checked(&uri), None, "published once");

    // Each edit makes the next request check again, and what that check found
    // is dropped by a save or a further edit before the worker gets to it.
    for (version, stale_by) in [(2, "didSave"), (3, "didChange")] {
        let edited = format!("{SHARED_NAME}{}", "\n".repeat(version));
        change(&mut server, &uri, version as i64, &edited);
        definition_at(&mut server, &uri, cursor_on(&edited, "name + tag"));
        if stale_by == "didSave" {
            notify(
                &mut server,
                "textDocument/didSave",
                json!({ "textDocument": { "uri": uri } }),
            );
        } else {
            change(&mut server, &uri, 4, &format!("{edited}\n"));
        }
        assert_eq!(server.take_checked(&uri), None, "{stale_by} makes it stale");
    }
}

#[test]
fn a_document_that_does_not_compile_says_so() {
    let broken = format!("{SHARED_NAME}\nfn bad() -> i64 {{ missing }}\n");
    let workspace = Workspace::new("broken", &[("main.aipl", &broken)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let reason = request_error(
        &mut server,
        "textDocument/definition",
        json!({
            "textDocument": { "uri": workspace.uri("main.aipl") },
            "position": cursor_on(&broken, "name + tag"),
        }),
    );
    assert!(reason.contains("does not compile"), "{reason}");
}

/// A type name goes to the struct or variant it names, wherever an annotation
/// is written.
#[test]
fn a_type_name_goes_to_its_declaration() {
    let source = "struct Pair { name: i64 }\n\
                  \n\
                  variant Shape = Circle(i64) | Square(i64)\n\
                  \n\
                  fn make(pair: Pair, shapes: Shape[]) -> Pair? { none }\n\
                  \n\
                  fn local() -> Shape? {\n\
                  \u{20}   let held: Pair? = none; #[allow]\n\
                  \u{20}   none\n\
                  }\n";
    let workspace = Workspace::new("type-names", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let goes = |server: &mut Server, from: &str, to: &str| {
        let location = definition_at(server, &uri, cursor_on(source, from));
        assert_eq!(
            location["range"]["start"],
            cursor_on(source, to),
            "from {from:?}"
        );
    };
    goes(&mut server, "Pair, shapes", "Pair {");
    goes(&mut server, "Shape[]", "Shape =");
    goes(&mut server, "Pair? {", "Pair {");
    goes(&mut server, "Shape? {", "Shape =");
    goes(&mut server, "Pair? =", "Pair {");
}

/// A struct named in a destructuring pattern goes to its declaration, whether the
/// pattern is a parameter, nested inside a case's payload, or a `let`.
#[test]
fn a_struct_in_a_pattern_goes_to_its_declaration() {
    let source = "struct Function { body: i64 }\n\
                  \n\
                  variant Item = Fn(Function) | Other(i64)\n\
                  \n\
                  fn body_of(self: Fn(Function { body })) -> i64 { body }\n\
                  \n\
                  fn direct(Function { body }) -> i64 { body }\n\
                  \n\
                  fn make() -> Function { body: 1 }\n\
                  \n\
                  fn read() -> i64 {\n\
                  \u{20}   let Function { body } = make();\n\
                  \u{20}   body\n\
                  }\n";
    let workspace = Workspace::new("pattern-structs", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    for from in [
        "Function { body })) ->",
        "Function { body }) ->",
        "Function { body } = make",
    ] {
        let location = definition_at(&mut server, &uri, cursor_on(source, from));
        assert_eq!(
            location["range"]["start"],
            cursor_on(source, "Function { body: i64 }"),
            "from {from:?}"
        );
    }
}

/// A name the compiler resolves nothing for is an error, not an empty result:
/// the cursor is on something, and the server cannot say what. A primitive type
/// is one: it is declared nowhere.
#[test]
fn a_name_the_compiler_did_not_resolve_is_an_error_but_whitespace_is_not() {
    let source = "variant Shape = Circle(i64) | Square(i64)\n\
                  \n\
                  fn size(shape: Shape) -> i64 {\n\
                  \u{20}   match (shape) {\n\
                  \u{20}       Circle(r) => r,\n\
                  \u{20}       Square(s) => s,\n\
                  \u{20}   }\n\
                  }\n";
    let workspace = Workspace::new("unresolved-name", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let params = |position: Value| json!({ "textDocument": { "uri": uri }, "position": position });
    let reason = request_error(
        &mut server,
        "textDocument/definition",
        params(cursor_on(source, "i64 {")),
    );
    assert!(reason.contains("does not cover `i64`"), "{reason}");
    assert_eq!(
        request(
            &mut server,
            "textDocument/definition",
            params(json!({ "line": 1, "character": 0 }))
        ),
        Value::Null,
        "a blank line is not a name"
    );
}

#[test]
fn hover_shows_the_signature_then_the_docs() {
    let workspace = Workspace::new("hover", &[("main.aipl", ROOT), ("util.aipl", UTIL)]);
    let mut server = opened(&workspace, "main.aipl");

    let hover = request(
        &mut server,
        "textDocument/hover",
        json!({
            "textDocument": { "uri": workspace.uri("main.aipl") },
            "position": cursor_on(ROOT, "add(2, 3)"),
        }),
    );
    assert_eq!(hover["contents"]["kind"], json!("markdown"));
    assert_eq!(
        hover["contents"]["value"],
        json!("```aipl\npub fn add(a: i64, b: i64) -> i64\n```\n\nfrom `util.aipl`\n\nAdds two integers."),
    );
    // The range is the name under the cursor, so the editor underlines `add`
    // rather than the whole line.
    assert_eq!(hover["range"]["start"], cursor_on(ROOT, "add(2, 3)"));
}

/// A parameter's own `# ..` lines follow the function's docs in a hover, one line each.
#[test]
fn hover_lists_the_documented_parameters() {
    let source = "# Scales.\nfn scaled(\n    n: i64,\n    # How many\n    # times over.\n    by: i64,\n) -> i64 { n }\n\nfn main() { scaled(1, 2); }\n";
    let workspace = Workspace::new("hover_params", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    let hover = request(
        &mut server,
        "textDocument/hover",
        json!({
            "textDocument": { "uri": workspace.uri("main.aipl") },
            "position": cursor_on(source, "scaled(1, 2)"),
        }),
    );
    assert_eq!(
        hover["contents"]["value"],
        json!("```aipl\nfn scaled(n: i64, by: i64) -> i64\n```\n\nScales.\n\n- `by: i64` — How many times over."),
    );
}

/// A file using one builtin written in AIPL, one the compiler expands, and an
/// operator imported under its alias.
const USES_BUILTINS: &str = "import { equal as == } from builtins;\n\
                             import { first, len } from lists;\n\
                             \n\
                             fn main() {\n\
                             \u{20}   let xs = [1, 2];\n\
                             \u{20}   let head = xs.first();\n\
                             \u{20}   let count = xs.len();\n\
                             }\n";

fn hover_at(server: &mut Server, uri: &str, position: Value) -> Value {
    request(
        server,
        "textDocument/hover",
        json!({ "textDocument": { "uri": uri }, "position": position }),
    )
}

#[test]
fn hover_documents_every_kind_of_builtin() {
    let workspace = Workspace::new("builtin-hover", &[("main.aipl", USES_BUILTINS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");

    let hover = hover_at(&mut server, &uri, cursor_on(USES_BUILTINS, "first()"));
    assert_eq!(
        hover["contents"]["value"],
        json!(
            "```aipl\npub fn first<T: any>(self: T[]) -> T?\n```\n\nbuiltin\n\n\
             The first element, or `none` if the array is empty."
        ),
        "an AIPL-implemented builtin shows its own file's signature and docs"
    );

    let hover = hover_at(&mut server, &uri, cursor_on(USES_BUILTINS, "len()"));
    assert_eq!(
        hover["contents"]["value"],
        json!(
            "```aipl\nfn len<T: any>(self: T[]) -> u64\n```\n\nbuiltin\n\n\
             Element/byte count. Unsigned: a length is never negative, so `u64` keeps\n\
             `len`-derived arithmetic (`a.len() - b.len()`, capacity math) in the\n\
             saturating-at-zero unsigned world rather than silently going negative.\n\
             Index/slice bounds accept either signedness, so `xs[xs.len() - 1]` still\n\
             works without a conversion."
        ),
        "one the compiler expands shows its declaration in the signature list"
    );

    // An operator has no declaration to read, so what it shows is described by
    // the builtin table. `equal` in `equal as ==` is not a name the file binds, but it is what the
    // author is pointing at.
    let hover = hover_at(&mut server, &uri, cursor_on(USES_BUILTINS, "equal as"));
    assert_eq!(
        hover["contents"]["value"],
        json!(
            "```aipl\nfn equal<T: any>(a: T, b: T) -> bool\n```\n\nbuiltin\n\n\
             Whether the two values are equal. Import it as the operator: `equal as ==`."
        ),
    );
}

fn change(server: &mut Server, uri: &str, version: i64, text: &str) {
    notify(
        server,
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": uri, "version": version },
            "contentChanges": [{ "text": text }],
        }),
    );
}

fn symbol_names(server: &mut Server, uri: &str) -> Vec<String> {
    request(
        server,
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": uri } }),
    )
    .as_array()
    .expect("an outline")
    .iter()
    .map(|node| node["name"].as_str().expect("a name").to_string())
    .collect()
}

/// Where each test block is written, as the ranges an editor sets apart: from the `.` of
/// `.test(` through the closing `)`, so the function before it on the same line is outside.
#[test]
fn the_test_blocks_are_ranges_of_each_attribute() {
    let source =
        "fn f() -> i64 { 1 }.test({\n    assert(f() == 1);\n})\n\ntest({ assert(true); })\n";
    let workspace = Workspace::new("test-blocks", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let blocks = request(
        &mut server,
        "aipl/testBlocks",
        json!({ "textDocument": { "uri": uri } }),
    );
    let range = |start: (u64, u64), end: (u64, u64)| {
        json!({
            "start": { "line": start.0, "character": start.1 },
            "end": { "line": end.0, "character": end.1 },
        })
    };
    assert_eq!(
        blocks,
        json!([range((0, 19), (2, 2)), range((4, 0), (4, 23))]),
        "`.test(` through `)`, starting after the function, and the top-level block"
    );

    // While a keystroke breaks the parse the blocks stay where they were.
    change(&mut server, &uri, 2, &format!("{source}fn broken("));
    assert_eq!(
        request(
            &mut server,
            "aipl/testBlocks",
            json!({ "textDocument": { "uri": uri } })
        ),
        blocks
    );
}

/// While a buffer is being typed in it does not parse, and the outline would
/// otherwise empty and refill with every keystroke. It keeps showing the last
/// text that did parse.
#[test]
fn the_outline_survives_an_edit_that_does_not_parse() {
    let source = "fn first() {}\nfn second() {}\n";
    let workspace = Workspace::new("outline-broken", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(symbol_names(&mut server, &uri), ["first", "second"]);

    change(
        &mut server,
        &uri,
        2,
        "fn first() {}\nfn second() {}\nfn third(",
    );
    assert_eq!(
        symbol_names(&mut server, &uri),
        ["first", "second"],
        "the last good outline, not an empty one"
    );

    change(
        &mut server,
        &uri,
        3,
        "fn first() {}\nfn second() {}\nfn third() {}\n",
    );
    assert_eq!(
        symbol_names(&mut server, &uri),
        ["first", "second", "third"],
        "and a text that parses again replaces it"
    );
}

#[test]
fn the_outline_nests_cases_under_their_variant() {
    let source = "variant Shape = Circle(i64) | Point | Rect(i64, i64)\n\
                  \n\
                  struct Canvas { width: i64 }\n\
                  \n\
                  fn main() {}\n";
    let workspace = Workspace::new("outline", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");

    let outline = request(
        &mut server,
        "textDocument/documentSymbol",
        json!({ "textDocument": { "uri": workspace.uri("main.aipl") } }),
    );
    let top: Vec<(&str, i64, usize)> = outline
        .as_array()
        .expect("an outline")
        .iter()
        .map(|node| {
            (
                node["name"].as_str().expect("name"),
                node["kind"].as_i64().expect("kind"),
                node["children"].as_array().expect("children").len(),
            )
        })
        .collect();
    assert_eq!(
        top,
        vec![("Shape", 10, 3), ("Canvas", 23, 0), ("main", 12, 0)],
        "variant (Enum), struct, fn — and the three cases are the variant's children"
    );

    let cases = &outline[0]["children"];
    assert_eq!(cases[0]["name"], json!("Circle"));
    assert_eq!(cases[0]["kind"], json!(22), "EnumMember");
    assert_eq!(cases[0]["detail"], json!("Circle(i64)"));
    assert_eq!(cases[1]["detail"], json!("Point"), "a case with no payload");

    // A client may drop a child its parent does not contain, so the variant's
    // range has to have grown to cover the last case.
    let last_case_end = &cases[2]["range"]["end"];
    assert_eq!(&outline[0]["range"]["end"], last_case_end);
}

#[test]
fn formatting_replaces_the_whole_document() {
    // Imports out of order and a misindented body: the formatter fixes both.
    let source = "import { print } from builtins;\n\
                  import { wrapping_add as + } from builtins;\n\
                  fn main() !prints {\n\
                  print(`{1 + 2}`);\n\
                  }\n";
    let workspace = Workspace::new("format", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");

    let edits = request(
        &mut server,
        "textDocument/formatting",
        json!({
            "textDocument": { "uri": workspace.uri("main.aipl") },
            "options": { "tabSize": 2, "insertSpaces": true },
        }),
    );
    let edits = edits.as_array().expect("edits");
    assert_eq!(edits.len(), 1, "one edit, covering everything");
    assert_eq!(
        edits[0]["range"]["start"],
        json!({"line": 0, "character": 0})
    );
    let formatted = edits[0]["newText"].as_str().expect("new text");
    assert_eq!(
        formatted,
        &aipl::codegen::format_source(source, aipl::codegen::FORMAT_WIDTH).expect("format"),
        "the server formats with the formatter, not with the client's tabSize",
    );

    // Re-opened with that text, there is nothing left to do.
    open(&mut server, &workspace.uri("main.aipl"), formatted);
    let edits = request(
        &mut server,
        "textDocument/formatting",
        json!({ "textDocument": { "uri": workspace.uri("main.aipl") }, "options": {} }),
    );
    assert_eq!(edits, json!([]), "canonical source gets no edit at all");
}

/// Mid-edit source does not parse, and losing the buffer to a format-on-save
/// at that moment is the one unrecoverable thing a formatter can do.
#[test]
fn formatting_declines_unparsable_source() {
    let workspace = Workspace::new("format-broken", &[("main.aipl", "fn main() {")]);
    let mut server = opened(&workspace, "main.aipl");
    let edits = request(
        &mut server,
        "textDocument/formatting",
        json!({ "textDocument": { "uri": workspace.uri("main.aipl") }, "options": {} }),
    );
    assert_eq!(edits, Value::Null);
}

#[test]
fn diagnostics_report_a_type_error_where_it_is() {
    let source = "import { print } from builtins;\n\
                  \n\
                  fn main() !prints {\n\
                  \u{20}   print(nope);\n\
                  }\n";
    let workspace = Workspace::new("diagnostics", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");

    let published = server.diagnostics(&uri).expect("diagnostics");
    assert_eq!(
        published["method"],
        json!("textDocument/publishDiagnostics")
    );
    assert_eq!(published["params"]["uri"], json!(uri));
    assert_eq!(
        published["params"]["version"],
        json!(1),
        "echoed back so a client can drop a stale batch"
    );
    let found = published["params"]["diagnostics"]
        .as_array()
        .expect("a list");
    assert_eq!(found.len(), 1, "one error: {found:?}");
    assert_eq!(found[0]["severity"], json!(1), "error");
    assert_eq!(found[0]["source"], json!("aipl"));
    assert_eq!(
        found[0]["range"]["start"],
        cursor_on(source, "nope"),
        "pointing at the undefined name"
    );
}

/// The whole reason the loader grew an overlay: the editor's buffer is the
/// source of truth for the file being typed into, and the copy on disk is
/// whatever it was when it was last saved.
#[test]
fn diagnostics_check_the_buffer_not_the_file_on_disk() {
    let good = "fn main() {}\n";
    let workspace = Workspace::new("overlay", &[("main.aipl", good)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");

    let clean = server.diagnostics(&uri).expect("diagnostics");
    assert_eq!(clean["params"]["diagnostics"], json!([]), "disk is fine");

    notify(
        &mut server,
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": uri, "version": 2 },
            "contentChanges": [{ "text": "fn main() -> i64 { \"not an int\" }\n" }],
        }),
    );
    assert_eq!(
        fs::read_to_string(workspace.path("main.aipl")).expect("read"),
        good,
        "nothing was written — the edit is unsaved, which is the point"
    );
    let published = server.diagnostics(&uri).expect("diagnostics");
    assert_eq!(published["params"]["version"], json!(2));
    assert!(
        !published["params"]["diagnostics"]
            .as_array()
            .expect("a list")
            .is_empty(),
        "the unsaved text is what got checked"
    );
}

/// An error raised against an imported file indexes *that* file's source, so
/// its span would land on an unrelated line here. It is reported at the top of
/// the document with the other file named instead.
#[test]
fn diagnostics_name_the_imported_file_an_error_came_from() {
    let broken_util = "pub fn add(a: i64, b: i64) -> i64 {\n    nope\n}\n";
    let workspace = Workspace::new(
        "imported-error",
        &[("main.aipl", ROOT), ("util.aipl", broken_util)],
    );
    let mut server = opened(&workspace, "main.aipl");

    let published = server
        .diagnostics(&workspace.uri("main.aipl"))
        .expect("diagnostics");
    let found = published["params"]["diagnostics"]
        .as_array()
        .expect("a list");
    assert!(!found.is_empty(), "the import does not compile");
    let message = found[0]["message"].as_str().expect("message");
    assert_eq!(
        message, "./util.aipl: unknown identifier \"nope\"",
        "names the file it came from, by its path from the project root"
    );
    assert_eq!(
        found[0]["range"],
        json!({ "start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0} }),
        "at the top of this file, since the span belongs to another one"
    );
}

/// Checking a document must not hold the server, because the frontend over a
/// few thousand lines takes seconds and go-to-definition has to keep
/// answering meanwhile. A snapshot is what makes that possible, and this is
/// the test that stops a `&Server` parameter from creeping back in: it would
/// no longer compile.
#[test]
fn a_snapshot_is_checked_without_the_server() {
    let workspace = Workspace::new("snapshot", &[("main.aipl", "fn main() {}\n")]);
    let server = opened(&workspace, "main.aipl");
    let snapshot = server
        .snapshot(&workspace.uri("main.aipl"))
        .expect("a snapshot");
    drop(server);

    let published = aipl::lsp::server::diagnostics(&snapshot);
    assert_eq!(published["params"]["diagnostics"], json!([]));
    assert_eq!(
        published["params"]["uri"],
        json!(workspace.uri("main.aipl"))
    );
}

#[test]
fn closing_a_document_withdraws_its_diagnostics() {
    let workspace = Workspace::new("close", &[("main.aipl", "fn main() {}\n")]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");

    let reaction = notify(
        &mut server,
        "textDocument/didClose",
        json!({ "textDocument": { "uri": uri } }),
    );
    let message = reaction.message.expect("a notification");
    assert_eq!(message["method"], json!("textDocument/publishDiagnostics"));
    assert_eq!(message["params"]["diagnostics"], json!([]));
    assert!(
        server.diagnostics(&uri).is_none(),
        "the document is gone, so there is nothing to recheck"
    );
}

/// A client that asked a question waits for an answer. Dropping a request it
/// does not implement would read as a hang rather than as a decline.
#[test]
fn an_unsupported_request_is_declined_rather_than_dropped() {
    aipl::install_parser_hooks();
    let mut server = Server::new();
    let reaction = server.handle(&json!({
        "jsonrpc": "2.0", "id": 7, "method": "textDocument/inlayHint", "params": {},
    }));
    let message = reaction.message.expect("an answer");
    assert_eq!(message["id"], json!(7));
    assert_eq!(message["error"]["code"], json!(-32601), "method not found");

    // A *notification* it does not implement is ignored, as the protocol asks.
    let reaction = notify(&mut server, "$/setTrace", json!({ "value": "off" }));
    assert!(reaction.message.is_none());
}

#[test]
fn an_edit_asks_for_a_recheck_and_a_request_does_not() {
    let workspace = Workspace::new("recheck", &[("main.aipl", "fn main() {}\n")]);
    let uri = workspace.uri("main.aipl");
    aipl::install_parser_hooks();
    let mut server = Server::new();

    let reaction = notify(
        &mut server,
        "textDocument/didOpen",
        json!({ "textDocument": { "uri": uri, "languageId": "aipl", "version": 1, "text": "fn main() {}\n" } }),
    );
    assert_eq!(reaction.recheck.as_deref(), Some(uri.as_str()), "on open");

    let reaction = notify(
        &mut server,
        "textDocument/didSave",
        json!({ "textDocument": { "uri": uri } }),
    );
    assert_eq!(reaction.recheck.as_deref(), Some(uri.as_str()), "on save");

    let reaction = server.handle(&json!({
        "jsonrpc": "2.0", "id": 1, "method": "textDocument/documentSymbol",
        "params": { "textDocument": { "uri": uri } },
    }));
    assert_eq!(
        reaction.recheck, None,
        "reading the document changes nothing"
    );
}

/// End to end, through the CLI: the framing, the subcommand, and the hook
/// installation that an in-process test gets for free.
#[test]
fn the_cli_serves_the_protocol_over_a_pipe() {
    let workspace = Workspace::new("cli", &[("main.aipl", ROOT), ("util.aipl", UTIL)]);
    let uri = workspace.uri("main.aipl");

    let conversation = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
            "textDocument": {"uri": uri, "languageId": "aipl", "version": 1, "text": ROOT},
        }}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/hover", "params": {
            "textDocument": {"uri": uri}, "position": cursor_on(ROOT, "add(2, 3)"),
        }}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "shutdown", "params": null}),
        json!({"jsonrpc": "2.0", "method": "exit", "params": null}),
    ];

    let mut child = Command::new(env!("CARGO_BIN_EXE_aipl"))
        .arg("lsp")
        // Spawned exactly as the VS Code client spawns it:
        // `vscode-languageclient` appends `--stdio` for `TransportKind.stdio`.
        .arg("--stdio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn `aipl lsp`");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for message in &conversation {
            let body = serde_json::to_vec(message).expect("serialize");
            write!(stdin, "Content-Length: {}\r\n\r\n", body.len()).expect("write header");
            stdin.write_all(&body).expect("write body");
        }
    }
    // Closing stdin is the other way a client says it is done, and it keeps
    // this test from deadlocking if `exit` is ever not handled.
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("wait");
    assert!(
        output.status.success(),
        "`aipl lsp` exited {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );

    let replies = unframe(&output.stdout);
    let capabilities = &replies.get("1").expect("an initialize result")["capabilities"];
    for provider in [
        "definitionProvider",
        "hoverProvider",
        "documentSymbolProvider",
        "documentFormattingProvider",
    ] {
        assert_eq!(capabilities[provider], json!(true), "{provider} announced");
    }
    assert!(
        replies.get("2").expect("a hover result")["contents"]["value"]
            .as_str()
            .is_some_and(|hover| hover.contains("from `util.aipl`")),
        "and it answered across the import"
    );
}

/// A client that shows work-done progress is told what the indexing is doing, from its
/// beginning to its end.
#[test]
fn the_server_reports_the_progress_of_indexing() {
    let workspace = Workspace::new("progress", &[("util.aipl", UTIL), ("main.aipl", ROOT)]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_aipl"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn `aipl lsp`");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = std::io::BufReader::new(child.stdout.take().expect("stdout"));
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "rootUri": workspace.uri(""),
            "capabilities": {"window": {"workDoneProgress": true}},
        }}),
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    ] {
        aipl::lsp::jsonrpc::write_message(&mut stdin, &message).expect("write");
    }
    let mut kinds = Vec::new();
    while kinds.last().map(String::as_str) != Some("end") {
        let message = aipl::lsp::jsonrpc::read_message(&mut stdout)
            .expect("read")
            .expect("a message before the indexing ends");
        if message["method"] == "$/progress" {
            let kind = message["params"]["value"]["kind"].as_str().expect("a kind");
            // Every report is of one kind to this test, however many there are.
            if kinds.last().map(String::as_str) != Some(kind) {
                kinds.push(kind.to_string());
            }
        }
    }
    assert_eq!(kinds, ["begin", "report", "end"]);
    drop(stdin);
    assert!(child.wait().expect("wait").success());
}

/// `--stdio` is a client announcing the transport, and is accepted. Anything
/// else is a person running this by hand expecting output, and is told so
/// rather than left waiting on a pipe that will never carry a message.
#[test]
fn the_cli_refuses_an_argument_that_is_not_a_transport() {
    let output = Command::new(env!("CARGO_BIN_EXE_aipl"))
        .args(["lsp", "--socket=1234"])
        .stdin(Stdio::null())
        .output()
        .expect("spawn `aipl lsp`");
    assert!(!output.status.success(), "a transport it cannot speak");
    let complaint = String::from_utf8_lossy(&output.stderr);
    assert!(
        complaint.contains("--socket=1234") && complaint.contains("`--stdio`"),
        "names the argument and what is accepted: {complaint}"
    );
}

/// Split a framed reply stream into `id -> result`, dropping the
/// notifications (which carry no id).
fn unframe(stream: &[u8]) -> BTreeMap<String, Value> {
    let mut replies = BTreeMap::new();
    let mut rest = stream;
    while !rest.is_empty() {
        let split = find(rest, b"\r\n\r\n").expect("a header block");
        let headers = std::str::from_utf8(&rest[..split]).expect("ascii headers");
        let length: usize = headers
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length:"))
            .expect("a Content-Length")
            .trim()
            .parse()
            .expect("a length");
        let body = &rest[split + 4..split + 4 + length];
        let message: Value = serde_json::from_slice(body).expect("a JSON body");
        if let Some(id) = message.get("id") {
            replies.insert(
                id.to_string().trim_matches('"').to_string(),
                message["result"].clone(),
            );
        }
        rest = &rest[split + 4 + length..];
    }
    replies
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The names a pattern writes go where the compiler sends them: the case it
/// names to the case's declaration, a binder to its uses, and a struct pattern's
/// field to the field it reads.
#[test]
fn the_names_in_a_pattern_go_where_the_compiler_sends_them() {
    let source = "import { wrapping_add as + } from builtins;\nimport { map } from lists;\n\
                  \n\
                  struct Point { east: i64, north: i64 }\n\
                  \n\
                  variant Shape = Circle(i64) | Square(Point) | Blob\n\
                  \n\
                  fn area(shape: Shape) -> i64 {\n\
                  \u{20}   match (shape) {\n\
                  \u{20}       Circle(radius) => radius + 1,\n\
                  \u{20}       Square(Point { east, north }) => east + north,\n\
                  \u{20}       Blob => 0,\n\
                  \u{20}   }\n\
                  }\n\
                  \n\
                  fn make() -> Shape { Circle(3) }\n\
                  \n\
                  fn total(Point { east, north }) -> i64 { east + north }\n\
                  \n\
                  fn pair(slots: (i64, i64)) -> i64 {\n\
                  \u{20}   let (left, right) = slots;\n\
                  \u{20}   left + right\n\
                  }\n\
                  \n\
                  fn lambda(points: Point[]) -> i64[] {\n\
                  \u{20}   points.map(|Point { east, north }| east + north)\n\
                  }\n";
    let workspace = Workspace::new("pattern-names", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let goes = |server: &mut Server, from: &str, to: &str| {
        let location = definition_at(server, &uri, cursor_on(source, from));
        assert_eq!(
            location["range"]["start"],
            cursor_on(source, to),
            "from {from:?}"
        );
    };
    // A case goes to its declaration from a pattern and from a constructor call.
    goes(&mut server, "Circle(radius)", "Circle(i64)");
    goes(&mut server, "Circle(3)", "Circle(i64)");
    goes(&mut server, "Square(Point { east", "Square(Point)");
    goes(&mut server, "Blob =>", "Blob\n");
    // A binder a pattern writes is what its uses go to.
    goes(&mut server, "radius + 1", "radius) =>");
    // A struct pattern's field goes to the field; its uses go to the binder.
    goes(&mut server, "east, north }) =>", "east: i64");
    goes(&mut server, "east + north,", "east, north }) =>");
    // A destructured parameter, a tuple `let` and a lambda parameter are the same.
    goes(&mut server, "east + north }", "east, north }) -> i64");
    goes(&mut server, "left + right", "left, right) = slots");
    goes(&mut server, "east + north)", "east, north }| east");
}

/// A keyword argument's name goes to the parameter it was passed for, though the
/// loader has made the call positional by the time anything is checked.
#[test]
fn a_keyword_argument_goes_to_its_parameter() {
    let source = "import { wrapping_add as + } from builtins;\n\
                  \n\
                  fn shifted(start: i64, shift: i64 = 1) -> i64 { start + shift }\n\
                  \n\
                  fn caller() -> i64 { shifted(2, shift=3) }\n";
    let workspace = Workspace::new("keyword-arguments", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let location = definition_at(&mut server, &uri, cursor_on(source, "shift=3"));
    assert_eq!(location["range"]["start"], cursor_on(source, "shift: i64"));
}

/// A type parameter goes to the list that declares it, from every place its item
/// writes it.
#[test]
fn a_type_parameter_goes_to_its_declaration() {
    let source = "struct Holder<Item> { held: Item }\n\
                  \n\
                  fn unwrap<Value>(holder: Holder<Value>) -> Value { holder.held }\n";
    let workspace = Workspace::new("type-parameters", &[("main.aipl", source)]);
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let goes = |server: &mut Server, from: &str, to: &str| {
        let location = definition_at(server, &uri, cursor_on(source, from));
        assert_eq!(
            location["range"]["start"],
            cursor_on(source, to),
            "from {from:?}"
        );
    };
    goes(&mut server, "Item }", "Item>");
    goes(&mut server, "Value>)", "Value>(");
    goes(&mut server, "Value {", "Value>(");
}

/// A function named where a function value is expected — an argument to a call or
/// to a method — goes to the function, whether it is declared in the file, takes its
/// parameter apart, or is imported.
#[test]
fn a_function_passed_as_a_value_goes_to_its_declaration() {
    let main = "import { map } from lists;\n\
                import { double } from \"./util.aipl\";\n\
                struct P { x: i64 }\n\
                fn inc(n: i64) -> i64 { n }\n\
                fn first(P { x }) -> i64 { x }\n\
                fn run(f: (i64) -> i64, v: i64) -> i64 { f(v) }\n\
                fn on(self: P, f: (P) -> i64) -> i64 { f(self) }\n\
                fn main() {\n\
                \u{20}   [1].map(inc);\n\
                \u{20}   run(inc, 1);\n\
                \u{20}   P { x: 1 }.on(first);\n\
                \u{20}   [1].map(double);\n\
                }\n";
    let util = "pub fn double(n: i64) -> i64 { n }\n";
    let workspace = Workspace::new(
        "function-as-value",
        &[("main.aipl", main), ("util.aipl", util)],
    );
    let mut server = opened(&workspace, "main.aipl");
    analysed(&mut server, &workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let goes = |server: &mut Server, from: &str, to: &str| {
        let location = definition_at(server, &uri, cursor_on(main, from));
        assert_eq!(location["uri"], json!(uri), "from {from:?}");
        assert_eq!(
            location["range"]["start"],
            cursor_on(main, to),
            "from {from:?}"
        );
    };
    goes(
        &mut server,
        "inc);\n\u{20}   run",
        "inc(n: i64) -> i64 { n }\nfn first",
    );
    goes(&mut server, "inc, 1", "inc(n: i64) -> i64 { n }\nfn first");
    goes(&mut server, "first);", "first(P { x })");
    let location = definition_at(&mut server, &uri, cursor_on(main, "double);"));
    assert_eq!(location["uri"], json!(workspace.uri("util.aipl")));
    assert_eq!(
        location["range"]["start"],
        cursor_on(util, "double(n: i64)")
    );
}

/// A case written in every position the language has for naming one.
const CASE_SHAPES: &str = "import { collect_arms } from lists;\n\
                           \n\
                           struct Fun { name: i64 }\n\
                           \n\
                           variant Super = Written(Fun) | Lowered(Fun)\n\
                           \n\
                           variant Plain = Super without Lowered\n\
                           \n\
                           fn bare(s: Super without Lowered) -> i64 { 1 }\n\
                           \n\
                           fn make(f: Fun) -> Super { Lowered(f) }\n\
                           \n\
                           fn arm(s: Super) -> i64 { match (s) { Lowered(Fun { name }) => name, Written(Fun { name as other }) => other } }\n\
                           \n\
                           fn collected(items: Super[]) -> i64[] { items.collect_arms::<Lowered>()$declared() }\n\
                           \n\
                           fn declared(self: Lowered(Fun { name })) -> i64 { name }\n";

/// A case goes to its declaration from a constructor call, a pattern, a
/// parameter pattern, the case passed to `collect_arms`, and the `without`
/// clauses of a refinement declaration and of a type.
#[test]
fn a_case_goes_to_its_declaration_wherever_it_is_named() {
    let workspace = Workspace::new("case_shapes", &[("main.aipl", CASE_SHAPES)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let declaration = cursor_on(CASE_SHAPES, "Lowered(Fun)");
    for snippet in [
        "Lowered\n\nfn bare",
        "Lowered) -> i64 { 1 }",
        "Lowered(f) }",
        "Lowered(Fun { name }) =>",
        "Lowered>()$declared",
        "Lowered(Fun { name })) ->",
    ] {
        let found = definition_at(&mut server, &uri, cursor_on(CASE_SHAPES, snippet));
        assert_eq!(found["range"]["start"], declaration, "from {snippet:?}");
    }
}

const SHORTHAND: &str = "struct Expr { kind: i64, span: i64 }\n\
                         \n\
                         struct Core { kind: i64, span: i64 }\n\
                         \n\
                         fn with_kind(Expr { span }, kind: i64) -> i64 { Core { kind, span }.span }\n";

/// A name written once that is both a field and a local — `Core { kind, span }` — goes to both
/// declarations, and its references are those of both.
#[test]
fn a_shorthand_field_goes_to_the_field_and_the_local() {
    let workspace = Workspace::new("shorthand", &[("main.aipl", SHORTHAND)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let at = cursor_on(SHORTHAND, "kind, span }");
    let found = definition_at(&mut server, &uri, at.clone());
    let starts: Vec<Value> = found
        .as_array()
        .unwrap_or_else(|| panic!("two locations, got {found}"))
        .iter()
        .map(|location| location["range"]["start"].clone())
        .collect();
    assert_eq!(
        starts,
        vec![
            cursor_on(SHORTHAND, "kind: i64, span: i64 }\n\nfn"),
            cursor_on(SHORTHAND, "kind: i64) ->"),
        ]
    );
    let references = references_at(&mut server, &uri, at, true);
    assert_eq!(
        references,
        vec![
            triple(&uri, cursor_on(SHORTHAND, "kind: i64, span: i64 }\n\nfn")),
            triple(&uri, cursor_on(SHORTHAND, "kind: i64) ->")),
            triple(&uri, cursor_on(SHORTHAND, "kind, span }")),
        ]
    );
}

/// Where `definition_at` sends the cursor on `snippet` of `text`, as the start of each location.
fn definition_starts(server: &mut Server, uri: &str, text: &str, snippet: &str) -> Vec<Value> {
    match definition_at(server, uri, cursor_on(text, snippet)) {
        Value::Array(locations) => locations
            .iter()
            .map(|location| location["range"]["start"].clone())
            .collect(),
        location => vec![location["range"]["start"].clone()],
    }
}

const SHAPES_LIBRARY: &str = "pub variant Shape = Circle(r: i64) | Square(side: i64)\n\
                              \n\
                              pub variant Round = Shape without Square\n";

const SHAPES_MAIN: &str = "import { Circle, Round, Shape } from \"./library.aipl\";\n\
                           \n\
                           fn build() -> Shape { Circle(1) }\n\
                           \n\
                           fn pick(s: Round) -> i64 { 1 }\n";

/// A case and a named refinement go to their declarations from an import list, and the
/// refinement from an annotation too.
#[test]
fn a_case_and_a_refinement_go_to_their_declarations_from_an_import() {
    let workspace = Workspace::new(
        "imported_cases",
        &[("library.aipl", SHAPES_LIBRARY), ("main.aipl", SHAPES_MAIN)],
    );
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let library = workspace.uri("library.aipl");
    let found = |server: &mut Server, snippet: &str| {
        let location = definition_at(server, &uri, cursor_on(SHAPES_MAIN, snippet));
        assert_eq!(location["uri"], json!(library), "from {snippet:?}");
        location["range"]["start"].clone()
    };
    assert_eq!(
        found(&mut server, "Circle, Round"),
        cursor_on(SHAPES_LIBRARY, "Circle(r")
    );
    assert_eq!(
        found(&mut server, "Round, Shape"),
        cursor_on(SHAPES_LIBRARY, "Round =")
    );
    assert_eq!(
        found(&mut server, "Round) -> i64"),
        cursor_on(SHAPES_LIBRARY, "Round =")
    );
}

const LITERALS: &str = "import { Span } from builtins;\n\
                        \n\
                        struct Fun { name: i64, line: i64 }\n\
                        \n\
                        fn renamed(f: Fun) -> i64 { Fun { ..f, name: 2 }.line }\n\
                        \n\
                        fn width(s: Span) -> (Span, u64) { (s, s.end) }\n";

/// A struct literal with a spread names its struct, and a builtin type goes to a file of its
/// declaration and documentation, the way a builtin function does — whether the type is imported,
/// annotated, or has a field read off it.
#[test]
fn a_spread_literal_names_its_struct_and_a_builtin_type_goes_to_a_file_documenting_it() {
    let workspace = Workspace::new("literals", &[("main.aipl", LITERALS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(
        definition_starts(&mut server, &uri, LITERALS, "Fun { ..f"),
        vec![cursor_on(LITERALS, "Fun { name")]
    );
    assert_eq!(
        definition_starts(&mut server, &uri, LITERALS, "name: 2"),
        vec![cursor_on(LITERALS, "name: i64")]
    );
    // The type, and then the field, each landing on its own name in the same file.
    for (snippet, line, character) in [("Span }", 1, 7), ("Span) ->", 1, 7), ("end)", 1, 26)] {
        let found = definition_at(&mut server, &uri, cursor_on(LITERALS, snippet));
        let documented = found["uri"].as_str().expect("a uri");
        assert!(
            documented.ends_with("/aipl-builtin-docs/types/Span.aipl"),
            "from {snippet:?}: {documented}"
        );
        assert_eq!(
            found["range"]["start"],
            json!({ "line": line, "character": character }),
            "from {snippet:?}"
        );
        let text = fs::read_to_string(documented.trim_start_matches("file://"))
            .expect("the documentation file exists");
        assert_eq!(
            text,
            "# A half-open byte range `[start, end)`, e.g. a source-text location.\n\
             struct Span { start: u64, end: u64 }\n"
        );
    }
}

const DEFAULTS: &str = "variant Style = Tight | Inline | Loose\n\
                        \n\
                        struct Plain { style: Style = Inline }\n\
                        \n\
                        struct Boxed<T: any> { value: T, style: Style = Loose }\n";

/// A name in a struct field's default goes to its declaration, whether or not the struct is
/// generic: the default of a field typed without the struct's type parameters is checked where
/// it is written.
#[test]
fn a_name_in_a_field_default_goes_to_its_declaration() {
    let workspace = Workspace::new("defaults", &[("main.aipl", DEFAULTS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    for (from, to) in [("Inline }", "Inline |"), ("Loose }", "Loose\n")] {
        assert_eq!(
            definition_starts(&mut server, &uri, DEFAULTS, from),
            vec![cursor_on(DEFAULTS, to)],
            "from {from:?}"
        );
    }
}

const CONSTANTS: &str = "let GREETING = \"hello\";\n\
                         \n\
                         let PAIR: i64[] = [1, 2];\n\
                         \n\
                         fn greet() -> str { GREETING }\n\
                         \n\
                         fn pair() -> i64[] { PAIR }\n";

/// A constant goes to its declaration whether it is a literal, which is spliced into its uses,
/// or computed, which becomes a function.
#[test]
fn a_constant_goes_to_its_declaration() {
    let workspace = Workspace::new("constants", &[("main.aipl", CONSTANTS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(
        definition_starts(&mut server, &uri, CONSTANTS, "GREETING }"),
        vec![cursor_on(CONSTANTS, "GREETING =")]
    );
    assert_eq!(
        definition_starts(&mut server, &uri, CONSTANTS, "PAIR }"),
        vec![cursor_on(CONSTANTS, "PAIR: i64")]
    );
}

const TEST_HELPER: &str = "import { equal as ==, wrapping_mul as * } from builtins;\n\
                           \n\
                           fn four() -> i64 { 4 }.test({\n\
                           \x20   fn doubled(n: i64) -> i64 { n * 2 }\n\
                           \x20   assert(doubled(four()) == 8);\n\
                           })\n";

/// A function declared inside a `.test` block is a declaration like any other: a call to it from
/// the block goes to it, and so does a call from another helper.
#[test]
fn a_helper_declared_in_a_test_block_goes_to_its_declaration() {
    let workspace = Workspace::new("test_helper", &[("main.aipl", TEST_HELPER)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(
        definition_starts(&mut server, &uri, TEST_HELPER, "doubled(four"),
        vec![cursor_on(TEST_HELPER, "doubled(n")]
    );
    assert_eq!(
        definition_starts(&mut server, &uri, TEST_HELPER, "four()) =="),
        vec![cursor_on(TEST_HELPER, "four() ->")]
    );
}

const ALTERNATIVES: &str = "variant Named = Name(text: str) | Alias(text: str, source: str)\n\
                            \n\
                            fn text_of(n: Named) -> str { match (n) { Name(text) | Alias(text, _) => text } }\n\
                            \n\
                            struct Fun { name: i64 }\n\
                            \n\
                            fn name_of(Fun { name }) -> i64 { name }\n";

/// A use in an arm shared by alternatives goes to the binder of each, and a field read out into
/// a binder goes to the field from the binder and to the binder from a use.
#[test]
fn a_binder_shared_by_alternatives_goes_to_each_and_a_destructured_field_to_its_field() {
    let workspace = Workspace::new("alternatives", &[("main.aipl", ALTERNATIVES)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(
        definition_starts(&mut server, &uri, ALTERNATIVES, "text }"),
        vec![
            cursor_on(ALTERNATIVES, "text) | Alias"),
            cursor_on(ALTERNATIVES, "text, _) =>"),
        ]
    );
    assert_eq!(
        definition_starts(&mut server, &uri, ALTERNATIVES, "name }) ->"),
        vec![cursor_on(ALTERNATIVES, "name: i64")],
        "the binder is the field it reads"
    );
    assert_eq!(
        definition_starts(&mut server, &uri, ALTERNATIVES, "name }\n"),
        vec![cursor_on(ALTERNATIVES, "name }) ->")],
        "a use is the binder"
    );
}

const ASSIGNMENTS: &str =
    "import { wrapping_add as +, wrapping_increment as ++ } from builtins;\nimport { push } from lists;\n\
                           \n\
                           struct Counter { total: i64 }\n\
                           \n\
                           fn run(items: i64[]) -> i64 {\n\
                           \u{20}   mut count = 0;\n\
                           \u{20}   mut counter = Counter { total: 0 };\n\
                           \u{20}   mut seen: i64[] = [];\n\
                           \u{20}   for (let item : items) {\n\
                           \u{20}       set count = item;\n\
                           \u{20}       set counter.total = item;\n\
                           \u{20}       set seen.push(item);\n\
                           \u{20}       set count++;\n\
                           \u{20}   }\n\
                           \u{20}   count + counter.total\n\
                           }\n";

/// The name a `set` writes to goes to the binding it assigns, and the field of a field path to
/// the field, whether the statement is an assignment, a mutating method call or `++`.
#[test]
fn what_a_set_assigns_goes_to_its_binding_and_field() {
    let workspace = Workspace::new("assignments", &[("main.aipl", ASSIGNMENTS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    for (from, to) in [
        ("count = item;", "count = 0;"),
        ("counter.total = item", "counter = Counter"),
        ("total = item;", "total: i64 }"),
        ("seen.push(item)", "seen: i64[]"),
        ("count++", "count = 0;"),
    ] {
        assert_eq!(
            definition_starts(&mut server, &uri, ASSIGNMENTS, from),
            vec![cursor_on(ASSIGNMENTS, to)],
            "from {from:?}"
        );
    }
}

const NATIVE_BUILTIN: &str = "import { len } from lists;\n\
                              \n\
                              fn width(s: str) -> u64 { s.len() }\n";

/// A builtin the compiler expands itself has no source, so go-to-definition opens a file of
/// its signature and documentation instead, and its uses are listed like any declaration's.
#[test]
fn a_builtin_with_no_source_goes_to_a_file_documenting_it() {
    let workspace = Workspace::new("native_builtin", &[("main.aipl", NATIVE_BUILTIN)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    for snippet in ["len }", "len()"] {
        let found = definition_at(&mut server, &uri, cursor_on(NATIVE_BUILTIN, snippet));
        let documented = found["uri"].as_str().expect("a uri");
        assert!(
            documented.ends_with("/aipl-builtin-docs/len.aipl"),
            "from {snippet:?}: {documented}"
        );
        let text = fs::read_to_string(documented.trim_start_matches("file://"))
            .expect("the documentation file exists");
        // The builtin's own documentation comes first, with no note of ours above it.
        assert!(text.starts_with("# Element/byte count."), "{text}");
        // The declaration follows its documentation, and the name in it is where the editor lands.
        let declaration = text
            .lines()
            .position(|line| line.starts_with("fn len<T: any>(self: T[]) -> u64 {"))
            .expect("a declaration");
        assert_eq!(
            found["range"]["start"],
            json!({ "line": declaration, "character": 3 }),
            "from {snippet:?}"
        );
        assert!(
            text.ends_with("{\n    // Implemented by the compiler.\n}\n"),
            "{text}"
        );
        // Opened in the editor, it is documentation and not a program: no diagnostics.
        open(&mut server, documented, &text);
        let snapshot = server.snapshot(documented).expect("a snapshot");
        let published = aipl::lsp::server::diagnostics(&snapshot);
        assert_eq!(published["params"]["diagnostics"], json!([]), "{published}");
    }
    let uses = references_at(&mut server, &uri, cursor_on(NATIVE_BUILTIN, "len()"), false);
    assert_eq!(
        uses,
        vec![
            triple(&uri, cursor_on(NATIVE_BUILTIN, "len }")),
            triple(&uri, cursor_on(NATIVE_BUILTIN, "len()")),
        ]
    );
}

/// The method a `set xs.method(..)` calls is the function it names: a builtin with no source
/// goes to the file documenting it.
#[test]
fn the_method_a_set_calls_goes_to_the_function_it_names() {
    let workspace = Workspace::new("set_method", &[("main.aipl", ASSIGNMENTS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let found = definition_at(&mut server, &uri, cursor_on(ASSIGNMENTS, "push(item)"));
    let documented = found["uri"].as_str().expect("a uri");
    assert!(
        documented.ends_with("/aipl-builtin-docs/push.aipl"),
        "{documented}"
    );
}

const MAPPED: &str = "import { wrapping_add as + } from builtins;\n\
                      \n\
                      struct Item { id: i64 }\n\
                      \n\
                      fn bumped(self: Item) -> Item { id: self.id + 1 }\n\
                      \n\
                      fn each(items: Item[]) -> i64[] { items$bumped()$id }\n";

/// A name after `$` is a use of the function or field it maps, as it is after `.`.
#[test]
fn a_mapped_call_and_a_mapped_field_go_to_their_declarations() {
    let workspace = Workspace::new("mapped", &[("main.aipl", MAPPED)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    assert_eq!(
        definition_starts(&mut server, &uri, MAPPED, "bumped()$id"),
        vec![cursor_on(MAPPED, "bumped(self")],
    );
    assert_eq!(
        definition_starts(&mut server, &uri, MAPPED, "id }\n"),
        vec![cursor_on(MAPPED, "id: i64 }")],
    );
}

/// A builtin's source opened on its own is the program, though the function it declares is named
/// `__builtin_<name>` there: what that function uses goes to its declaration like anywhere else.
#[test]
fn a_builtins_own_file_goes_to_what_its_function_uses() {
    aipl::install_parser_hooks();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/crates/aipl-mono/src/builtin_tabulate.aipl"
    );
    let text = fs::read_to_string(path).expect("read the builtin");
    let uri = format!("file://{path}");
    let mut server = Server::new();
    open(&mut server, &uri, &text);
    // `tabulate` maps `fitted` over the rows; `rule` is a plain call.
    for (snippet, declaration) in [
        ("fitted(columns.len()", "fitted<T: any>(\n"),
        ("rule(widths, \"=\"),", "rule(\n    # How wide"),
    ] {
        let found = definition_at(&mut server, &uri, cursor_on(&text, snippet));
        assert_eq!(found["uri"], json!(uri), "from {snippet:?}");
        assert_eq!(
            found["range"]["start"],
            cursor_on(&text, declaration),
            "from {snippet:?}"
        );
    }
}

/// The index checks what no request has asked about yet, importers first, so
/// that a request finds it done; after a save it checks again what read the saved
/// file, and nothing else. An unsaved buffer does not set it going again.
#[test]
fn the_index_checks_the_workspace_ahead_of_the_references() {
    let library = "pub fn helper() -> i64 { 1 }\n";
    let user = "import { helper } from \"./a_library.aipl\";\n\
                \n\
                fn user() -> i64 { helper() }\n";
    let apart = "fn apart() -> i64 { 2 }\n";
    let workspace = Workspace::new(
        "index",
        &[
            ("a_library.aipl", library),
            ("b_user.aipl", user),
            ("c_apart.aipl", apart),
        ],
    );
    let root = fs::canonicalize(&workspace.dir).expect("resolve workspace");
    aipl::install_parser_hooks();
    let mut server = Server::new();
    request(
        &mut server,
        "initialize",
        json!({ "rootUri": format!("file://{}", root.display()) }),
    );
    assert!(notify(&mut server, "initialized", json!({})).index);
    // `b_user.aipl`'s check covers the library it imports.
    assert_eq!(server.index(), 2);

    let uri = workspace.uri("a_library.aipl");
    open(&mut server, &uri, library);
    let found = references_at(&mut server, &uri, cursor_on(library, "helper"), false);
    let in_user = |at| triple(&workspace.uri("b_user.aipl"), at);
    assert_eq!(
        found,
        vec![
            in_user(cursor_on(user, "helper }")),
            in_user(past_start(user, "helper() }", 0)),
        ]
    );

    let save = json!({ "textDocument": { "uri": uri } });
    assert!(notify(&mut server, "textDocument/didSave", save.clone()).index);
    assert_eq!(
        server.index(),
        0,
        "nothing changed, and the library is open"
    );

    fs::write(
        workspace.path("a_library.aipl"),
        format!("{library}// More.\n"),
    )
    .expect("save the library");
    change(&mut server, &uri, 2, &format!("{library}// More.\n"));
    notify(&mut server, "textDocument/didSave", save);
    assert_eq!(server.index(), 1, "only the file that reads the library");

    change(&mut server, &uri, 3, &format!("{library}// Unsaved.\n"));
    assert_eq!(server.index(), 0);
}

const READS: &str = "import { read_file_to_string } from builtins;\n\
                     \n\
                     fn text(path: str) !read_files -> str!Error { read_file_to_string(path) }\n\
                     \n\
                     ";

/// A builtin declared with an effect goes to the file documenting it, as one without does.
#[test]
fn a_builtin_with_an_effect_goes_to_the_file_documenting_it() {
    let workspace = Workspace::new("effect_builtin", &[("main.aipl", READS)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let found = definition_at(
        &mut server,
        &uri,
        cursor_on(READS, "read_file_to_string(path)"),
    );
    let documented = found["uri"].as_str().expect("a uri");
    assert!(
        documented.ends_with("/aipl-builtin-docs/read_file_to_string.aipl"),
        "{found}"
    );
}

/// A constant's initializer is checked as a function of its own, and what it names is a use in the
/// file that wrote it: not in the file that happens to have text at the same offset.
#[test]
fn a_name_in_an_imported_constant_is_not_a_use_in_the_importing_file() {
    let main = "import { LIMIT, Limit } from \"./lib.aipl\";\nimport { read_file_to_string } from builtins;\n\n\
                pub fn text(path: str) !read_files -> str!Error { read_file_to_string(path) }\n\n\
                pub fn limit() -> Limit { LIMIT }\n";
    let at = main.find("read_file_to_string(path)").expect("the call");
    let header = "pub variant Limit = A | B\n";
    let padding = " ".repeat(at.saturating_sub(header.len() + "pub let LIMIT: Limit = ".len()));
    let lib = format!("{header}{padding}pub let LIMIT: Limit = A;\n");
    let workspace = Workspace::new("const_site", &[("main.aipl", main), ("lib.aipl", &lib)]);
    let mut server = opened(&workspace, "main.aipl");
    let uri = workspace.uri("main.aipl");
    let found = definition_at(
        &mut server,
        &uri,
        cursor_on(main, "read_file_to_string(path)"),
    );
    assert!(
        found
            .to_string()
            .contains("/aipl-builtin-docs/read_file_to_string.aipl"),
        "{found}"
    );
}
