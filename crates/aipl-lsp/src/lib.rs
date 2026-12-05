//! The AIPL language server: go-to-definition, find references, hover, the document outline,
//! formatting, and diagnostics, over the Language Server Protocol.
//!
//! It exists so that an editor asks the *compiler* where a name is defined
//! rather than guessing from a regular expression. Everything it answers is
//! something the compiler already computes — [`aipl_index`] for the symbols
//! and imports, [`aipl_codegen::format_source`] for the canonical layout, the loader and
//! [`aipl_codegen::frontend`] for the diagnostics — so there is one answer to
//! each question and the editor's agrees with `aipl check` by construction.
//!
//! # Shape
//!
//! | module | what it is |
//! |---|---|
//! | [`jsonrpc`] | the base protocol: `Content-Length`-framed JSON |
//! | [`text`] | byte offsets ↔ line/character, paths ↔ `file://` URIs |
//! | `analysis` | what has been worked out about each file, kept between requests |
//! | `builtin_docs` | the file a builtin with no source is documented in, for go-to-definition to land on |
//! | `import_graph` | which files of the workspace import which, from parses alone |
//! | `progress` | the messages saying what the background work is doing |
//! | `workspace` | which `.aipl` files a workspace holds |
//! | [`server`] | the requests, and the open documents they are answered against |
//! | [`serve_stdio`] | the loop that wires those to a pipe, and the diagnostics worker |
//!
//! [`Server`] does no I/O of its own: `handle` takes a JSON value and returns
//! what to send. That is what makes the protocol testable without a
//! subprocess, and it is why the threading lives out here instead.
//!
//! # Why diagnostics get a thread
//!
//! Answering "where is this defined" costs one lex and one parse of one file —
//! about half a second for `grammar_aipl.aipl` (5,600 lines), a few
//! milliseconds for a typical one — so it happens on the reading thread while
//! the editor waits, and only once per distinct text: `analysis` remembers what
//! it worked out, so hover, definition and the outline of text that has not
//! changed since the last answer cost nothing.
//!
//! Type-checking costs the compiler's whole frontend over the import tree,
//! which on a file the size of `walker.aipl` (5200 lines) was measured at
//! **11 seconds**. That is too much to pay per keystroke and far too much to
//! make the editor wait for, so a change only *notes* that a document is
//! stale and a worker picks it up once the typing stops — see [`DEBOUNCE`].
//!
//! The worker never holds the server while it checks: it copies the document
//! out ([`Server::snapshot`]) and releases the lock, so those 11 seconds cost
//! the diagnostics and nothing else. Hover and go-to-definition keep answering
//! throughout. This is the one piece of the design that is about the
//! compiler's speed rather than the protocol, and it is why
//! [`server::diagnostics`] takes a snapshot instead of a `&Server`.
//!
//! While you are actually typing the file usually does not parse, and a parse
//! error comes back from the loader immediately — so the slow path is the one
//! that runs when the program is already well-formed.

mod analysis;
mod builtin_docs;
mod import_graph;
pub mod jsonrpc;
mod navigation;
mod progress;
pub mod server;
pub mod text;
mod workspace;

use std::collections::BTreeSet;
use std::io::{self, Stdout};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use progress::Progress;

pub use server::{Reaction, Server};

/// How long the typing has to stop before diagnostics are recomputed.
///
/// Long enough that a burst of keystrokes costs one frontend run rather than
/// one per character; short enough that it still feels like a response to what
/// you just typed.
pub const DEBOUNCE: Duration = Duration::from_millis(300);

/// How long the indexing stands aside after a step that held the server, so a
/// request waiting for it gets in.
const INDEX_PAUSE: Duration = Duration::from_millis(1);

/// Stack for the diagnostics worker, matching what the CLI gives its own
/// worker: codegen and the checker recurse per AST node, deep enough to
/// overflow a default thread stack on a moderately sized program.
pub(crate) const WORKER_STACK: usize = 256 * 1024 * 1024;

/// Serve the protocol on stdin/stdout until the client exits or closes the
/// pipe. This is what `aipl lsp` runs.
///
/// Installs the parser hooks first: the parser reaches its dogfooded AIPL
/// through them and has no native fallback, and a server is a host — it owns
/// the process it is given.
pub fn serve_stdio() -> io::Result<()> {
    aipl_codegen::install_parser_hooks();

    let server = Arc::new(Mutex::new(Server::new()));
    let output = Arc::new(Mutex::new(io::stdout()));
    let (stale, pending) = mpsc::channel();

    let worker = std::thread::Builder::new()
        .name("aipl-lsp diagnostics".to_string())
        .stack_size(WORKER_STACK)
        .spawn({
            let server = Arc::clone(&server);
            let output = Arc::clone(&output);
            move || work(pending, &server, &output)
        })?;

    let input = io::stdin();
    let mut input = input.lock();
    while let Some(message) = jsonrpc::read_message(&mut input)? {
        let reaction = handle(&server, &message);
        if let Some(reply) = reaction.message {
            send(&output, &reply)?;
        }
        // The worker only ends when `stale` is dropped, so a send can fail only
        // if it panicked — in which case diagnostics are over but navigation
        // still works, and dropping the request is right.
        if let Some(uri) = reaction.recheck {
            let _ = stale.send(Some(uri));
        }
        if reaction.index {
            let _ = stale.send(None);
        }
        if reaction.exit {
            break;
        }
    }

    // Closing the channel is what tells the worker to finish.
    drop(stale);
    let _ = worker.join();
    Ok(())
}

/// Handle one message, surviving a panic in the compiler.
///
/// A language server that dies on a malformed program takes every feature with
/// it until the editor is restarted, and the program is malformed for most of
/// the time anyone is typing. So a panicking pass costs its own request and
/// nothing else: the client is told the request failed, and the next one is
/// answered normally.
///
/// The panic message still reaches stderr, where the editor's log keeps it.
fn handle(server: &Mutex<Server>, message: &Value) -> Reaction {
    let caught = std::panic::catch_unwind(AssertUnwindSafe(|| lock(server).handle(message)));
    match caught {
        Ok(reaction) => reaction,
        // A request is waiting for an answer and must get one. A notification
        // is not, so there is nothing to say.
        Err(_) => match message.get("id") {
            Some(id) => Reaction {
                message: Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": {
                        "code": server::INTERNAL_ERROR,
                        "message": "the compiler panicked handling this request; see the server log",
                    },
                })),
                ..Reaction::default()
            },
            None => Reaction::default(),
        },
    }
}

/// The background work: diagnostics for whatever has gone stale, once the edits
/// stop arriving, and the index when there is nothing else to do.
///
/// A message is the URI of a stale document, or `None` for indexing to do. The
/// index is taken a step at a time, so diagnostics wait for one check of it at
/// most.
fn work(pending: Receiver<Option<String>>, server: &Mutex<Server>, output: &Mutex<Stdout>) {
    let mut indexing = false;
    // Made at the first message to the worker, by which time the client has said whether it
    // shows progress.
    let mut shown: Option<Shown> = None;
    loop {
        let first = if indexing {
            match pending.try_recv() {
                Ok(message) => message,
                Err(TryRecvError::Empty) => {
                    // `indexing` is only set by a message, which made `shown`.
                    let Some(shown) = &mut shown else { return };
                    match index_step(server, output, &mut shown.index) {
                        Ok(more) => indexing = more,
                        Err(_) => return,
                    }
                    continue;
                }
                Err(TryRecvError::Disconnected) => return,
            }
        } else {
            match pending.recv() {
                Ok(message) => message,
                Err(_) => return,
            }
        };
        let shown = shown.get_or_insert_with(|| {
            let supported = lock(server).shows_progress();
            Shown {
                index: Progress::new("index", "Indexing", supported),
                check: Progress::new("check", "Checking", supported),
            }
        });
        let Some(first) = first else {
            indexing = true;
            continue;
        };
        // Each batch is collected into a set, so a document edited twenty times
        // while the worker was busy is checked once.
        let mut stale = BTreeSet::new();
        stale.insert(first);
        // Keep collecting until nothing has arrived for `DEBOUNCE`. A
        // disconnect ends the wait too, and the batch in hand is still worth
        // publishing — the next receive then ends the loop.
        while let Ok(next) = pending.recv_timeout(DEBOUNCE) {
            match next {
                Some(uri) => {
                    stale.insert(uri);
                }
                None => indexing = true,
            }
        }
        if publish_diagnostics(stale, server, output, &mut shown.check).is_err() {
            // The client is gone. Nothing left to publish to.
            return;
        }
    }
}

/// What the worker has the editor showing.
struct Shown {
    index: Progress,
    check: Progress,
}

/// Take one step of the index, and whether there are more. A check runs without
/// the server. A panic costs the step.
fn index_step(
    server: &Mutex<Server>,
    output: &Mutex<Stdout>,
    progress: &mut Progress,
) -> io::Result<bool> {
    let (step, status) = {
        let mut server = lock(server);
        let step = std::panic::catch_unwind(AssertUnwindSafe(|| server.index_step()));
        (step, server.index_progress())
    };
    let more = !matches!(step, Ok(server::IndexStep::Done) | Err(_));
    let messages = match status {
        Some((mut message, percentage)) if more => {
            if let Ok(server::IndexStep::Check(job)) = &step {
                message = format!("{message} {}", file_name(job.path()));
            }
            progress.report(&message, percentage)
        }
        _ => progress.end(),
    };
    // Ahead of the check, which is what the message is about.
    send_all(output, &messages)?;
    match step {
        Ok(server::IndexStep::Done) | Err(_) => {}
        Ok(server::IndexStep::Again) => std::thread::sleep(INDEX_PAUSE),
        Ok(server::IndexStep::Check(job)) => {
            let indexed = job.run();
            lock(server).record_index(indexed);
        }
    }
    Ok(more)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

fn publish_diagnostics(
    stale: BTreeSet<String>,
    server: &Mutex<Server>,
    output: &Mutex<Stdout>,
    progress: &mut Progress,
) -> io::Result<()> {
    for uri in stale {
        // Copy the document out, then let go of the server: the check
        // below is the whole frontend, and a request arriving mid-check
        // must not wait for it.
        let (checked, snapshot) = {
            let mut server = lock(server);
            (server.take_checked(&uri), server.snapshot(&uri))
        };
        if let Some(message) = checked {
            send(output, &message)?;
            continue;
        }
        let Some(snapshot) = snapshot else {
            continue;
        };
        let name = text::uri_to_path(&uri).map_or_else(String::new, |path| file_name(&path));
        send_all(output, &progress.report(&name, None))?;
        // A panic in the frontend costs this document's diagnostics, not
        // the worker: the next edit gets another try.
        let Ok(analysis) =
            std::panic::catch_unwind(AssertUnwindSafe(|| server::analyse(&snapshot)))
        else {
            send_all(output, &progress.end())?;
            continue;
        };
        let message = lock(server).record(analysis);
        send(output, &message)?;
        send_all(output, &progress.end())?;
    }
    Ok(())
}

/// Take a lock, ignoring poisoning.
///
/// A panic while the lock was held leaves it poisoned, and a server that then
/// refused every subsequent request would turn one bad keystroke into a dead
/// session. What the lock guards is the open documents — text the editor will
/// resend on the next change — so there is no torn invariant to protect.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn send_all(output: &Mutex<Stdout>, messages: &[Value]) -> io::Result<()> {
    messages
        .iter()
        .try_for_each(|message| send(output, message))
}

fn send(output: &Mutex<Stdout>, message: &Value) -> io::Result<()> {
    let mut output = lock(output);
    jsonrpc::write_message(&mut *output, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worker publishes one batch per pause, not one per notification.
    #[test]
    fn coalesces_a_burst_of_edits() {
        let (stale, pending) = mpsc::channel();
        for _ in 0..5 {
            stale.send("file:///x.aipl".to_string()).expect("send");
        }
        drop(stale);
        let mut batches = 0;
        while let Ok(first) = pending.recv() {
            let mut set = BTreeSet::new();
            set.insert(first);
            while let Ok(next) = pending.recv_timeout(DEBOUNCE) {
                set.insert(next);
            }
            assert_eq!(set.len(), 1, "five edits to one document are one check");
            batches += 1;
        }
        assert_eq!(batches, 1);
    }
}
