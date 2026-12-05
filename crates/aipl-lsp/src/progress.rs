//! Work-done progress: what an editor shows in its status bar while the server works in the
//! background. These build the messages; the transport sends them.

use serde_json::{json, Value};

/// One kind of background work, shown as one item from the first [`Progress::report`] of a
/// stretch of it to its [`Progress::end`].
pub(crate) struct Progress {
    /// Names this kind of work. Each stretch of it gets a token of its own.
    name: &'static str,
    title: &'static str,
    /// Whether the client shows progress at all. Nothing is sent to one that does not.
    supported: bool,
    started: u64,
    active: bool,
}

impl Progress {
    pub(crate) fn new(name: &'static str, title: &'static str, supported: bool) -> Progress {
        Progress {
            name,
            title,
            supported,
            started: 0,
            active: false,
        }
    }

    fn token(&self) -> String {
        format!("aipl/{}/{}", self.name, self.started)
    }

    fn notification(&self, value: Value) -> Value {
        json!({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": { "token": self.token(), "value": value },
        })
    }

    /// Say what is being done now, and how far along it is when that is known. Starts the item
    /// if it is not showing.
    pub(crate) fn report(&mut self, message: &str, percentage: Option<u64>) -> Vec<Value> {
        if !self.supported {
            return Vec::new();
        }
        let mut messages = Vec::new();
        if !self.active {
            self.active = true;
            self.started += 1;
            // The client has to be told of a token before it is used. Its answer needs
            // nothing done.
            messages.push(json!({
                "jsonrpc": "2.0",
                "id": self.token(),
                "method": "window/workDoneProgress/create",
                "params": { "token": self.token() },
            }));
            // A client shows a percentage only for an item that began with one.
            messages.push(self.notification(json!({
                "kind": "begin",
                "title": self.title,
                "percentage": 0,
            })));
        }
        let mut value = json!({ "kind": "report", "message": message });
        if let Some(percentage) = percentage {
            value["percentage"] = json!(percentage);
        }
        messages.push(self.notification(value));
        messages
    }

    /// Take the item down, if it is showing.
    pub(crate) fn end(&mut self) -> Vec<Value> {
        if !std::mem::take(&mut self.active) {
            return Vec::new();
        }
        vec![self.notification(json!({ "kind": "end" }))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stretch_of_work_begins_once_reports_and_ends() {
        let mut progress = Progress::new("index", "Indexing", true);
        let first = progress.report("a.aipl", Some(50));
        assert_eq!(
            first,
            vec![
                json!({"jsonrpc": "2.0", "id": "aipl/index/1", "method": "window/workDoneProgress/create", "params": {"token": "aipl/index/1"}}),
                json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "aipl/index/1", "value": {"kind": "begin", "title": "Indexing", "percentage": 0}}}),
                json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "aipl/index/1", "value": {"kind": "report", "message": "a.aipl", "percentage": 50}}}),
            ]
        );
        assert_eq!(progress.report("b.aipl", None).len(), 1);
        assert_eq!(
            progress.end(),
            vec![
                json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": "aipl/index/1", "value": {"kind": "end"}}})
            ]
        );
        assert_eq!(progress.end(), Vec::<Value>::new());
        assert_eq!(progress.report("c.aipl", None)[0]["id"], "aipl/index/2");
    }

    #[test]
    fn a_client_without_progress_is_sent_nothing() {
        let mut progress = Progress::new("index", "Indexing", false);
        assert_eq!(progress.report("a.aipl", None), Vec::<Value>::new());
        assert_eq!(progress.end(), Vec::<Value>::new());
    }
}
