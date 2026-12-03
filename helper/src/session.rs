//! What the editor has told the daemon, kept so that a daemon started again
//! after the last one stopped can be brought to where the editor left it:
//! the editor's `initialize` and `initialized`, and every open document with
//! its latest text. Also the editor's requests that the daemon has not
//! answered yet, since when they wait, and for a completion, where it was
//! asked: the line, whose columns Gauge counts in another way (see
//! [`columns`]), and the step typed on it (see [`completion`]); for a code
//! action, the helper's own actions where it was asked (see [`convert`]),
//! and whether the steps selected can be extracted into a concept (see
//! [`extract`]), found in the text of that moment. And the requests the
//! helper sends the daemon itself, whose answers go to the helper and not
//! to the editor, nor do the daemon's notices about them. And the project's
//! concept files, as the daemon has found them ([`Session::concept_files`]),
//! and whether the daemon is still validating the project after a notice
//! ([`Session::validating`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::columns;
use crate::completion::{self, Asked};
use crate::convert;
use crate::extract;
use crate::implement;
use crate::router::path_of;

/// The id of the `initialize` request the helper sends to a daemon it has
/// started again. The editor's ids are its own; a string with the helper's
/// name does not meet them.
pub const REPLAY_INITIALIZE_ID: &str = "gauge-kotlin-helper:initialize";

/// The start of the ids of the other requests the helper sends a daemon.
const ASKED_ID: &str = "gauge-kotlin-helper:asked:";

/// The editor's request that renames a step. Gauge reads every concept file
/// of the project for it, walking the project as a validation does.
const RENAME: &str = "textDocument/rename";

/// The notices after each of which Gauge validates the project
/// (`publishDiagnostics`).
const VALIDATED_AFTER: [&str; 5] = [
    "initialized",
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/didClose",
    "workspace/didChangeWatchedFiles",
];

/// How Gauge logs a validation that ended without publishing anything.
const UNPUBLISHED: &str = "Unable to publish diagnostics, error";

/// The start of the ids of the requests the helper sends the editor.
const EDITOR_ASKED_ID: &str = "gauge-kotlin-helper:editor:";

/// The error a request gets when the daemon stopped before answering it: the
/// protocol's "the server cancelled the request", which Zed drops quietly.
pub const SERVER_CANCELLED: i64 = -32802;

#[derive(Default)]
pub struct Session {
    initialize: Option<Value>,
    initialized: bool,
    documents: BTreeMap<String, Document>,
    pending: HashMap<String, Request>,
    /// The helper's own requests the running daemon has not answered yet:
    /// where each answer goes, by the request's id.
    asked: HashMap<String, Sender<Value>>,
    next_asked: u64,
    /// The error of each of the helper's own requests that the daemon
    /// logged, by the request's id, until it is answered: the daemon may
    /// show the error too, and the editor is not to see it.
    failed: HashMap<String, String>,
    /// The helper's own requests the editor has not answered yet: where
    /// each answer goes, by the request's id.
    editor_asked: HashMap<String, Sender<Value>>,
    next_editor_asked: u64,
    /// The concept files the daemon has listed or validated
    /// ([`Session::concept_files`]).
    concept_files: BTreeSet<PathBuf>,
    /// The validations the running daemon owes ([`Session::validating`]).
    validations: u8,
    /// When the daemon was last sent a notice it validates after, or last
    /// ended a validation.
    validated_at: Option<Instant>,
    /// The documents whose diagnostics the daemon has published since its
    /// last validation began publishing.
    published: HashSet<String>,
    /// Files reported deleted, whose diagnostics Gauge clears at once,
    /// outside any validation, when they are a specification or a concept.
    deleted: HashSet<String>,
    /// The editor asked the daemon to shut down or to exit.
    pub closing: bool,
    /// The running daemon has answered `initialize`.
    pub ready: bool,
    /// The error the running daemon logged to the editor, when that was the
    /// last message it sent: Gauge logs so the error it exits on.
    pub last_logged_error: Option<String>,
    /// How many times the editor has opened, changed, saved or closed a
    /// document.
    pub document_changes: u64,
}

struct Document {
    language_id: Value,
    version: Value,
    text: Value,
}

/// A request of the editor's that the daemon has not answered yet.
pub struct Request {
    id: Value,
    pub method: String,
    sent: Instant,
    /// For a completion, where the editor asked for it.
    pub completion: Option<Asked>,
    /// For a code action, the helper's own, to add to the daemon's answer.
    pub actions: Vec<Value>,
    /// For a code action on steps that can be extracted into a concept,
    /// what the actions that do it are given ([`extract::offer`]).
    pub extract: Option<Value>,
    /// The document the request is about, when it names one.
    pub document: Option<String>,
}

impl Request {
    pub fn waited(&self) -> Duration {
        self.sent.elapsed()
    }
}

impl Session {
    /// Whether the editor's `initialized` has been noted on its way to the
    /// daemon.
    pub fn initialized(&self) -> bool {
        self.initialized
    }

    /// Whether the editor keeps a diagnostic's `data` for its code action
    /// requests, as it said when it initialized.
    pub fn editor_keeps_data(&self) -> bool {
        self.initialize.as_ref().is_some_and(implement::keeps_data)
    }

    /// The latest text of a document the editor has open.
    pub fn text(&self, uri: &str) -> Option<&str> {
        self.documents.get(uri)?.text.as_str()
    }

    /// Every document the editor has open, its URI and its latest text.
    pub fn documents(&self) -> impl Iterator<Item = (&str, &str)> {
        self.documents
            .iter()
            .filter_map(|(uri, document)| Some((uri.as_str(), document.text.as_str()?)))
    }

    /// The URI and the latest text of the document the editor has open for
    /// the file `path`.
    pub fn open_file(&self, path: &Path) -> Option<(&str, &str)> {
        let same = |uri: &str| {
            path_of(uri).is_some_and(|open| {
                open == path
                    || matches!((open.canonicalize(), path.canonicalize()),
                                (Ok(open), Ok(path)) if open == path)
            })
        };
        self.documents
            .iter()
            .find(|(uri, _)| same(uri))
            .and_then(|(uri, document)| Some((uri.as_str(), document.text.as_str()?)))
    }

    /// Takes note of a message from the editor on its way to the daemon.
    /// Gives the message as the daemon is to get it when that is not as the
    /// editor sent it: a completion with its column counted as Gauge counts
    /// it, a code action with the diagnostics Gauge is to read
    /// ([`implement::code_action_for_daemon`]).
    pub fn note_from_editor(&mut self, body: &[u8]) -> Option<Value> {
        let message = serde_json::from_slice::<Value>(body).ok()?;
        let method = message.get("method").and_then(Value::as_str)?;
        let mut for_daemon = None;
        if let Some(id) = message.get("id") {
            let mut asked = None;
            if method == "textDocument/completion"
                && let Some(at) =
                    completion::asked(&message, |uri| self.documents.get(uri)?.text.as_str())
            {
                for_daemon = columns::completion_request(&message, &at.line);
                asked = Some(at);
            }
            let action_text = match message["params"]["textDocument"]["uri"].as_str() {
                Some(uri) if method == "textDocument/codeAction" => self.text(uri),
                _ => None,
            };
            let actions = action_text
                .map(|text| convert::actions(&message, text))
                .unwrap_or_default();
            let extract = action_text.and_then(|text| extract::offer(&message, text));
            if let Some(asked) = implement::code_action_for_daemon(&message) {
                for_daemon = Some(asked);
            }
            self.pending.insert(
                id.to_string(),
                Request {
                    id: id.clone(),
                    method: method.to_string(),
                    sent: Instant::now(),
                    completion: asked,
                    actions,
                    extract,
                    document: message["params"]["textDocument"]["uri"]
                        .as_str()
                        .map(str::to_string),
                },
            );
        }
        if matches!(
            method,
            "textDocument/didOpen"
                | "textDocument/didChange"
                | "textDocument/didSave"
                | "textDocument/didClose"
        ) {
            self.document_changes += 1;
        }
        let params = &message["params"];
        let document = &params["textDocument"];
        let uri = document["uri"].as_str();
        match method {
            "initialize" => self.initialize = Some(message.clone()),
            "initialized" => self.initialized = true,
            "shutdown" | "exit" => self.closing = true,
            "textDocument/didOpen" => {
                if let Some(uri) = uri {
                    self.documents.insert(
                        uri.to_string(),
                        Document {
                            language_id: document["languageId"].clone(),
                            version: document["version"].clone(),
                            text: document["text"].clone(),
                        },
                    );
                }
            }
            "textDocument/didChange" => {
                // The daemon asks for whole documents (its textDocumentSync
                // is 1, full), so the last change holds the whole text.
                let text = params["contentChanges"]
                    .as_array()
                    .and_then(|changes| changes.last())
                    .map(|change| &change["text"]);
                if let (Some(open), Some(text)) =
                    (uri.and_then(|uri| self.documents.get_mut(uri)), text)
                {
                    open.version = document["version"].clone();
                    open.text = text.clone();
                }
            }
            "textDocument/didClose" => {
                if let Some(uri) = uri {
                    self.documents.remove(uri);
                }
            }
            _ => {}
        }
        self.notice_sent(&message);
        for_daemon
    }

    /// Whether `message`, on its way to the daemon, is a notice after which
    /// Gauge validates the project.
    pub fn validated_after(message: &Value) -> bool {
        message.get("id").is_none()
            && message["method"]
                .as_str()
                .is_some_and(|method| VALIDATED_AFTER.contains(&method))
    }

    /// Takes note of a message sent to the daemon, the editor's or the
    /// helper's own: after a notice Gauge validates the project. It does
    /// so one validation at a time, and has at most one more wait, which
    /// takes in the notices that come meanwhile; so it owes at most two.
    pub fn notice_sent(&mut self, message: &Value) {
        if !Session::validated_after(message) {
            return;
        }
        self.validations = (self.validations + 1).min(2);
        self.validated_at = Some(Instant::now());
        if message["method"] == "workspace/didChangeWatchedFiles" {
            for change in message["params"]["changes"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if change["type"] == 3
                    && let Some(uri) = change["uri"].as_str()
                {
                    self.deleted.insert(uri.to_string());
                }
            }
        }
    }

    /// Since when the daemon may still be validating the project, walking
    /// it for its concept files as a rename does, on a goroutine of its own
    /// ([`crate::lsp`]); `None` when it owes no validation. A validation
    /// publishes the diagnostics of every specification and concept file
    /// at its end, each once, and validations never overlap: so a document
    /// published again begins the next validation's diagnostics, and when
    /// the last one owed begins, the daemon walks no more. One that fails
    /// publishes nothing and logs why. The single publish Gauge answers a
    /// deleted file with is no validation's.
    pub fn validating(&self) -> Option<Instant> {
        (self.validations > 0).then_some(self.validated_at?)
    }

    /// Takes note of a validation's end, as the daemon's diagnostics or log
    /// tell it.
    fn validated(&mut self) {
        self.validations = self.validations.saturating_sub(1);
        self.validated_at = Some(Instant::now());
    }

    /// Takes the daemon to owe no validation, when it has said nothing of
    /// one for longer than any takes ([`crate::lsp`]). The count can stay
    /// above Gauge's: two notices that come while a validation publishes,
    /// after its first diagnostics, are counted as two validations owed,
    /// where Gauge runs one for both.
    pub fn owe_no_validation(&mut self) {
        self.validations = 0;
    }

    /// Whether a rename of the editor's is in flight.
    pub fn renaming(&self) -> bool {
        self.pending
            .values()
            .any(|request| request.method == RENAME)
    }

    /// Takes note of a message from the daemon on its way to the editor, and
    /// gives the editor's request it answers, if it answers one.
    pub fn note_from_daemon(&mut self, body: &[u8]) -> Option<Request> {
        self.last_logged_error = None;
        let message = serde_json::from_slice::<Value>(body).ok()?;
        if let Some(method) = message.get("method") {
            if method == "window/logMessage" && message["params"]["type"] == 1 {
                self.last_logged_error = message["params"]["message"].as_str().map(str::to_string);
                if message["params"]["message"]
                    .as_str()
                    .is_some_and(|text| text.starts_with(UNPUBLISHED))
                {
                    self.validated();
                }
            }
            if method == "textDocument/publishDiagnostics"
                && let Some(uri) = message["params"]["uri"].as_str()
                && !self.deleted.remove(uri)
            {
                if self.published.is_empty() || self.published.contains(uri) {
                    self.published.clear();
                    self.validated();
                }
                self.published.insert(uri.to_string());
            }
            if method == "textDocument/publishDiagnostics"
                && let Some(uri) = message["params"]["uri"].as_str()
                && uri.to_ascii_lowercase().ends_with(".cpt")
                && let Some(file) = path_of(uri)
            {
                self.concept_files.insert(file);
            }
            return None;
        }
        let request = self.pending.remove(&message.get("id")?.to_string())?;
        if request.method == "initialize" && message.get("result").is_some() {
            self.ready = true;
        }
        Some(request)
    }

    /// The project's concept files, as the daemon found them: those it
    /// listed when it was asked ([`Session::keep_concept_files`]) and those
    /// it has published diagnostics for since, which it does for each
    /// concept file whenever it validates the project, empty or not (Gauge
    /// 1.0 to 1.6, `validateConcepts`), without being asked. Only those that
    /// are still files: a validation that read the folders before a file
    /// was deleted may publish it after. So the helper asks the daemon to
    /// list them once only: Gauge walks the project for a listing with a
    /// map it does not lock (`util.FindConceptFilesIn`), on a goroutine of
    /// its own, as it does for each validation, and two walks at once can
    /// stop it ("concurrent map writes").
    pub fn concept_files(&self) -> Vec<String> {
        self.concept_files
            .iter()
            .filter(|file| file.is_file())
            .map(|file| file.to_string_lossy().into_owned())
            .collect()
    }

    /// Keeps the concept files the daemon listed, as paths.
    pub fn keep_concept_files(&mut self, files: Vec<String>) {
        self.concept_files
            .extend(files.into_iter().map(PathBuf::from));
    }

    /// The id of a request the helper sends the editor itself, whose answer
    /// is to be sent to `answer`.
    pub fn ask_editor(&mut self, answer: Sender<Value>) -> String {
        self.next_editor_asked += 1;
        let id = format!("{EDITOR_ASKED_ID}{}", self.next_editor_asked);
        self.editor_asked.insert(id.clone(), answer);
        id
    }

    /// Takes the editor's answer to one of the helper's own requests, and
    /// sends it where it is to go. False for any other message.
    pub fn editor_answered(&mut self, message: &Value) -> bool {
        if message.get("method").is_some() {
            return false;
        }
        let Some(id) = message.get("id").and_then(Value::as_str) else {
            return false;
        };
        if !id.starts_with(EDITOR_ASKED_ID) {
            return false;
        }
        if let Some(answer) = self.editor_asked.remove(id) {
            let _ = answer.send(message.clone());
        }
        true
    }

    /// The id of a request the helper sends the daemon itself, whose answer
    /// is to be sent to `answer`.
    pub fn ask(&mut self, answer: Sender<Value>) -> String {
        self.next_asked += 1;
        let id = format!("{ASKED_ID}{}", self.next_asked);
        self.asked.insert(id.clone(), answer);
        id
    }

    /// Takes a message of the daemon's that is about one of the helper's own
    /// requests: its answer, which is sent where it is to go, or a notice
    /// of its error. Gauge logs a request's error with the request's id,
    /// then, for a definition, shows the error without one, and then
    /// answers. False for any other message.
    pub fn for_helper(&mut self, body: &[u8]) -> bool {
        let Ok(message) = serde_json::from_slice::<Value>(body) else {
            return false;
        };
        let text = message["params"]["message"].as_str();
        match (message.get("method").and_then(Value::as_str), text) {
            (Some("window/logMessage"), Some(text)) => {
                // `request #"<id>": <method>: <error>`
                let Some(rest) = text.strip_prefix("request #\"") else {
                    return false;
                };
                let Some((id, rest)) = rest.split_once("\": ") else {
                    return false;
                };
                if !id.starts_with(ASKED_ID) {
                    return false;
                }
                if let Some((_, error)) = rest.split_once(": ") {
                    self.failed.insert(id.to_string(), error.to_string());
                }
                true
            }
            (Some("window/showMessage"), Some(text)) => {
                let shown = self
                    .failed
                    .iter()
                    .find(|(_, error)| *error == text)
                    .map(|(id, _)| id.clone());
                shown.is_some_and(|id| self.failed.remove(&id).is_some())
            }
            (Some(_), _) => false,
            (None, _) => {
                let Some(id) = message.get("id").and_then(Value::as_str) else {
                    return false;
                };
                if !id.starts_with(ASKED_ID) {
                    return false;
                }
                self.failed.remove(id);
                // One whose asker is gone, as when the daemon it asked
                // stopped, is dropped all the same.
                if let Some(answer) = self.asked.remove(id) {
                    let _ = answer.send(message);
                }
                true
            }
        }
    }

    /// The messages that bring a daemon started again to where the editor
    /// left the one before: the editor's `initialize` under the helper's own
    /// id, whose answer the editor does not get, and, once that is answered,
    /// `initialized` and one `didOpen` per open document. `None` when the
    /// editor has not initialized a daemon.
    pub fn replay(&self) -> Option<(Value, Vec<Value>)> {
        let mut initialize = self.initialize.clone()?;
        initialize["id"] = json!(REPLAY_INITIALIZE_ID);
        let mut rest = Vec::new();
        if self.initialized {
            rest.push(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        }
        for (uri, document) in &self.documents {
            rest.push(json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {"textDocument": {
                    "uri": uri,
                    "languageId": document.language_id,
                    "version": document.version,
                    "text": document.text,
                }},
            }));
        }
        Some((initialize, rest))
    }

    /// Forgets the daemon that stopped, and gives an error answer for each
    /// request of the editor's it left unanswered, oldest first. The
    /// helper's own requests are let go: their askers see that no answer
    /// will come.
    pub fn daemon_stopped(&mut self) -> Vec<Value> {
        self.ready = false;
        self.asked.clear();
        self.failed.clear();
        self.validations = 0;
        self.validated_at = None;
        self.published.clear();
        self.deleted.clear();
        let mut unanswered: Vec<Request> = self.pending.drain().map(|(_, r)| r).collect();
        unanswered.sort_by_key(|request| request.sent);
        unanswered
            .into_iter()
            .map(|request| {
                json!({
                    "jsonrpc": "2.0",
                    "id": request.id,
                    "error": {
                        "code": SERVER_CANCELLED,
                        "message": "Gauge stopped before it answered this request",
                    },
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::columns::Line;

    fn send(session: &mut Session, message: Value) {
        session.note_from_editor(message.to_string().as_bytes());
    }

    fn answer(session: &mut Session, message: Value) -> Option<Request> {
        session.note_from_daemon(message.to_string().as_bytes())
    }

    fn opened(session: &mut Session, uri: &str, text: &str) {
        send(
            session,
            json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument":
                {"uri": uri, "languageId": "gauge", "version": 0, "text": text}}}),
        );
    }

    fn initialized(session: &mut Session) {
        send(
            session,
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"rootUri": "file:///p"}}),
        );
        answer(
            session,
            json!({"jsonrpc": "2.0", "id": 0, "result": {"capabilities": {}}}),
        );
        send(
            session,
            json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        );
    }

    #[test]
    fn replays_initialize_under_its_own_id_then_initialized_and_open_documents() {
        let mut session = Session::default();
        initialized(&mut session);
        opened(&mut session, "file:///p/b.spec", "# B");
        opened(&mut session, "file:///p/a.spec", "# A");
        let (initialize, rest) = session.replay().unwrap();
        assert_eq!(
            initialize,
            json!({"jsonrpc": "2.0", "id": REPLAY_INITIALIZE_ID, "method": "initialize",
                   "params": {"rootUri": "file:///p"}})
        );
        let methods: Vec<_> = rest
            .iter()
            .map(|m| {
                (
                    m["method"].clone(),
                    m["params"]["textDocument"]["uri"].clone(),
                )
            })
            .collect();
        assert_eq!(
            methods,
            [
                (json!("initialized"), Value::Null),
                (json!("textDocument/didOpen"), json!("file:///p/a.spec")),
                (json!("textDocument/didOpen"), json!("file:///p/b.spec")),
            ]
        );
    }

    #[test]
    fn a_document_is_replayed_with_its_latest_text_and_version_and_not_after_it_closed() {
        let mut session = Session::default();
        initialized(&mut session);
        opened(&mut session, "file:///p/a.spec", "# A");
        opened(&mut session, "file:///p/b.spec", "# B");
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
                "textDocument": {"uri": "file:///p/a.spec", "version": 7},
                "contentChanges": [{"text": "# A ✓\n* step"}]}}),
        );
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {
                "textDocument": {"uri": "file:///p/b.spec"}}}),
        );
        let (_, rest) = session.replay().unwrap();
        assert_eq!(rest.len(), 2);
        assert_eq!(
            rest[1]["params"]["textDocument"],
            json!({"uri": "file:///p/a.spec", "languageId": "gauge", "version": 7,
                   "text": "# A ✓\n* step"})
        );
    }

    #[test]
    fn nothing_is_replayed_before_the_editor_initialized() {
        assert!(Session::default().replay().is_none());
    }

    #[test]
    fn ready_once_the_daemon_answered_initialize_with_a_result() {
        let mut session = Session::default();
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}),
        );
        assert!(!session.ready);
        answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 0, "error": {"code": 1, "message": "no"}}),
        );
        assert!(!session.ready);

        let mut session = Session::default();
        initialized(&mut session);
        assert!(session.ready);
    }

    #[test]
    fn an_answer_gives_the_request_it_answers_once() {
        let mut session = Session::default();
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 4, "method": "textDocument/definition", "params": {}}),
        );
        let request = answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 4, "result": null}),
        );
        assert_eq!(request.unwrap().method, "textDocument/definition");
        assert!(
            answer(
                &mut session,
                json!({"jsonrpc": "2.0", "id": 4, "result": null})
            )
            .is_none()
        );
        // A request of the daemon's is not an answer.
        assert!(
            answer(
                &mut session,
                json!({"jsonrpc": "2.0", "id": 4, "method": "client/registerCapability"})
            )
            .is_none()
        );
    }

    #[test]
    fn requests_left_unanswered_get_errors_oldest_first_and_only_once() {
        let mut session = Session::default();
        initialized(&mut session);
        for (id, method) in [
            (json!(5), "textDocument/definition"),
            (json!("x"), "textDocument/completion"),
            (json!(6), "textDocument/codeAction"),
        ] {
            send(
                &mut session,
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": {}}),
            );
        }
        answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 6, "result": []}),
        );
        // An answer from the editor to a request of the daemon's is no request.
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 1, "result": null}),
        );

        let errors = session.daemon_stopped();
        let ids: Vec<_> = errors.iter().map(|e| e["id"].clone()).collect();
        assert_eq!(ids, [json!(5), json!("x")]);
        assert_eq!(errors[0]["error"]["code"], json!(SERVER_CANCELLED));
        assert!(!session.ready);
        assert!(session.daemon_stopped().is_empty());
    }

    #[test]
    fn shutdown_and_exit_mean_the_editor_is_closing() {
        for message in [
            json!({"jsonrpc": "2.0", "id": 9, "method": "shutdown"}),
            json!({"jsonrpc": "2.0", "method": "exit"}),
        ] {
            let mut session = Session::default();
            initialized(&mut session);
            assert!(!session.closing);
            send(&mut session, message);
            assert!(session.closing);
        }
    }

    #[test]
    fn a_completion_on_a_line_outside_ascii_goes_to_the_daemon_in_bytes() {
        let mut session = Session::default();
        initialized(&mut session);
        let line = "* \u{4ed5}\u{69d8}";
        opened(
            &mut session,
            "file:///p/a.spec",
            &format!("# A\n\n{line}\n* b\n"),
        );
        let completion = |id: u64, line: u64, character: u64| {
            json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/completion", "params": {
                "textDocument": {"uri": "file:///p/a.spec"},
                "position": {"line": line, "character": character}}})
        };

        let sent = session.note_from_editor(completion(5, 2, 4).to_string().as_bytes());
        assert_eq!(sent, Some(completion(5, 2, 8)));
        let request = answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 5, "result": {"items": []}}),
        )
        .unwrap();
        assert_eq!(
            request.completion,
            Some(Asked {
                line: Line {
                    number: 2,
                    text: line.to_string()
                },
                caret: 4
            })
        );

        // On a line of ASCII it goes as the editor sent it.
        let sent = session.note_from_editor(completion(6, 3, 3).to_string().as_bytes());
        assert_eq!(sent, None);
        let request = answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 6, "result": {"items": []}}),
        )
        .unwrap();
        assert_eq!(
            request.completion,
            Some(Asked {
                line: Line {
                    number: 3,
                    text: "* b".to_string()
                },
                caret: 3
            })
        );

        // In a document the editor has not opened, where it asked is not
        // known.
        let mut unknown = completion(7, 0, 1);
        unknown["params"]["textDocument"]["uri"] = json!("file:///p/b.spec");
        assert_eq!(
            session.note_from_editor(unknown.to_string().as_bytes()),
            None
        );
        let request = answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"items": []}}),
        )
        .unwrap();
        assert_eq!(request.completion, None);
    }

    #[test]
    fn opening_changing_saving_and_closing_documents_are_counted() {
        let mut session = Session::default();
        initialized(&mut session);
        assert_eq!(session.document_changes, 0);
        opened(&mut session, "file:///p/a.spec", "# A");
        for method in ["didChange", "didSave", "didClose"] {
            send(
                &mut session,
                json!({"jsonrpc": "2.0", "method": format!("textDocument/{method}"),
                       "params": {"textDocument": {"uri": "file:///p/a.spec", "version": 1},
                                  "contentChanges": [{"text": "# B"}]}}),
            );
        }
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 5, "method": "textDocument/codeLens",
                                  "params": {"textDocument": {"uri": "file:///p/a.spec"}}}),
        );
        assert_eq!(session.document_changes, 4);
    }

    #[test]
    fn a_message_that_is_not_json_is_passed_over() {
        let mut session = Session::default();
        session.note_from_editor(b"{not json");
        assert!(session.note_from_daemon(b"{not json").is_none());
        assert!(session.replay().is_none());
    }

    #[test]
    fn an_error_the_daemon_logged_is_kept_while_it_is_the_last_thing_it_sent() {
        let mut session = Session::default();
        let logged = |kind: i64, text: &str| {
            json!({"jsonrpc": "2.0", "method": "window/logMessage",
                   "params": {"type": kind, "message": text}})
        };
        answer(&mut session, logged(1, "An error occurred."));
        assert_eq!(
            session.last_logged_error.as_deref(),
            Some("An error occurred.")
        );
        answer(
            &mut session,
            json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                                    "params": {"uri": "file:///p/a.spec", "diagnostics": []}}),
        );
        assert_eq!(session.last_logged_error, None);
        answer(&mut session, logged(1, "An error occurred."));
        answer(&mut session, logged(3, "Connection closed"));
        assert_eq!(session.last_logged_error, None);
    }

    #[test]
    fn an_answer_to_the_helper_s_own_request_goes_to_the_helper_and_not_the_editor() {
        let mut session = Session::default();
        let (sender, answers) = std::sync::mpsc::channel();
        let id = session.ask(sender);
        let (other, _) = std::sync::mpsc::channel();
        assert_ne!(session.ask(other), id);
        let answer = json!({"jsonrpc": "2.0", "id": id, "result": [1]});
        assert!(session.for_helper(answer.to_string().as_bytes()));
        assert_eq!(answers.try_recv(), Ok(answer.clone()));
        // Asked once, answered once; a second answer is not the editor's
        // either.
        assert!(session.for_helper(answer.to_string().as_bytes()));
        for message in [
            json!({"jsonrpc": "2.0", "id": 3, "result": null}),
            json!({"jsonrpc": "2.0", "id": "3", "result": null}),
            json!({"jsonrpc": "2.0", "id": id, "method": "workspace/configuration"}),
            json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {}}),
        ] {
            assert!(!session.for_helper(message.to_string().as_bytes()));
        }
    }

    #[test]
    fn the_error_the_daemon_shows_for_the_helper_s_own_request_is_not_the_editor_s() {
        let mut session = Session::default();
        let (sender, answers) = std::sync::mpsc::channel();
        let id = session.ask(sender);
        let error = "Step implementation not found for step : Fly to {} today";
        let logged = json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {
            "type": 4,
            "message": format!("request #\"{id}\": textDocument/definition: {error}")}});
        let shown = json!({"jsonrpc": "2.0", "method": "window/showMessage",
                           "params": {"type": 1, "message": error}});
        // As Gauge sends them, with another notice between.
        assert!(session.for_helper(logged.to_string().as_bytes()));
        let other = json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                           "params": {"uri": "file:///p/a.spec", "diagnostics": []}});
        assert!(!session.for_helper(other.to_string().as_bytes()));
        assert!(session.for_helper(shown.to_string().as_bytes()));
        let answer = json!({"jsonrpc": "2.0", "id": id, "error": {"code": 0, "message": error}});
        assert!(session.for_helper(answer.to_string().as_bytes()));
        assert_eq!(answers.try_recv(), Ok(answer));
        // The same error shown for the editor's own request reaches it.
        assert!(!session.for_helper(shown.to_string().as_bytes()));
        let editors = json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {
            "type": 4, "message": format!("request #3: textDocument/definition: {error}")}});
        assert!(!session.for_helper(editors.to_string().as_bytes()));
    }

    #[test]
    fn an_error_logged_for_the_helper_s_request_and_not_shown_is_forgotten_with_its_answer() {
        let mut session = Session::default();
        let (sender, _answers) = std::sync::mpsc::channel();
        let id = session.ask(sender);
        let logged = json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {
            "type": 4, "message": format!("request #\"{id}\": textDocument/codeLens: boom")}});
        assert!(session.for_helper(logged.to_string().as_bytes()));
        let answer = json!({"jsonrpc": "2.0", "id": id, "error": {"code": 0, "message": "boom"}});
        assert!(session.for_helper(answer.to_string().as_bytes()));
        let shown = json!({"jsonrpc": "2.0", "method": "window/showMessage",
                           "params": {"type": 1, "message": "boom"}});
        assert!(!session.for_helper(shown.to_string().as_bytes()));
    }

    #[test]
    fn the_helper_s_own_requests_are_let_go_when_the_daemon_stops() {
        let mut session = Session::default();
        let (sender, answers) = std::sync::mpsc::channel();
        let id = session.ask(sender);
        assert!(session.daemon_stopped().is_empty());
        assert_eq!(
            answers.recv(),
            Err(std::sync::mpsc::RecvError),
            "no answer will come"
        );
        let late = json!({"jsonrpc": "2.0", "id": id, "result": null});
        assert!(session.for_helper(late.to_string().as_bytes()));
    }

    #[test]
    fn the_concept_files_are_those_listed_and_those_the_daemon_validated_that_are_files() {
        let dir = tempfile::tempdir().unwrap();
        let listed = dir.path().join("a b \u{e9}\u{2192}.cpt");
        let published = dir.path().join("c.cpt");
        let deleted = dir.path().join("d.cpt");
        for file in [&listed, &published] {
            fs::write(file, "# A\n").unwrap();
        }
        let mut session = Session::default();
        session.keep_concept_files(vec![listed.display().to_string()]);
        let publish = |session: &mut Session, uri: String| {
            let notice = json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                                "params": {"uri": uri, "diagnostics": []}});
            assert!(
                session
                    .note_from_daemon(notice.to_string().as_bytes())
                    .is_none()
            );
        };
        // As Gauge names them: percent-encoded, outside ASCII too.
        let uri = |file: &Path| {
            let mut uri = "file://".to_string();
            for byte in file.display().to_string().bytes() {
                match byte {
                    b'/' | b'.' | b'-' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => {
                        uri.push(byte as char)
                    }
                    _ => uri.push_str(&format!("%{byte:02X}")),
                }
            }
            uri
        };
        for file in [&listed, &published, &deleted] {
            publish(&mut session, uri(file));
        }
        publish(&mut session, uri(&dir.path().join("a.spec")));

        assert_eq!(
            session.concept_files(),
            [
                listed.display().to_string(),
                published.display().to_string()
            ]
        );
        // Kept when the daemon is started again, which finds the same files.
        session.daemon_stopped();
        fs::remove_file(&published).unwrap();
        assert_eq!(session.concept_files(), [listed.display().to_string()]);
    }

    #[test]
    fn the_daemon_validates_after_each_notice_and_owes_at_most_two_validations() {
        let mut session = Session::default();
        let notice = |method: &str| json!({"jsonrpc": "2.0", "method": method, "params": {}});
        let publish = |session: &mut Session, uri: &str| {
            let notice = json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                                "params": {"uri": uri, "diagnostics": []}});
            session.note_from_daemon(notice.to_string().as_bytes());
        };
        assert_eq!(session.validating(), None);
        // A request, a save and a notice the daemon does not validate after.
        for message in [
            json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/didChange"}),
            notice("textDocument/didSave"),
            notice("$/cancelRequest"),
        ] {
            session.notice_sent(&message);
        }
        assert_eq!(session.validating(), None);

        // One validation runs, one waits; more notices join the one waiting.
        session.notice_sent(&notice("initialized"));
        session.notice_sent(&notice("textDocument/didChange"));
        session.notice_sent(&notice("workspace/didChangeWatchedFiles"));
        assert!(session.validating().is_some());
        // The first's diagnostics begin, each document once: one is owed.
        publish(&mut session, "file:///p/a.spec");
        publish(&mut session, "file:///p/b.cpt");
        assert!(session.validating().is_some());
        // A document published again begins the second's: none is owed.
        publish(&mut session, "file:///p/b.cpt");
        assert_eq!(session.validating(), None);
        publish(&mut session, "file:///p/a.spec");
        assert_eq!(session.validating(), None);

        // A deleted specification's diagnostics, cleared at once, are no
        // validation's; the validation after its notice is.
        session.notice_sent(
            &json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
            "params": {"changes": [{"uri": "file:///p/a.spec", "type": 3}]}}),
        );
        publish(&mut session, "file:///p/a.spec");
        assert!(session.validating().is_some());
        publish(&mut session, "file:///p/b.cpt");
        assert_eq!(session.validating(), None);

        // A validation that fails publishes nothing and says so.
        session.notice_sent(&notice("textDocument/didOpen"));
        let failed = json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {"type": 1,
            "message": "Unable to publish diagnostics, error : unable to read file"}});
        session.note_from_daemon(failed.to_string().as_bytes());
        assert_eq!(session.validating(), None);

        // The editor's notices count as they are noted on their way.
        session.note_from_editor(notice("textDocument/didClose").to_string().as_bytes());
        assert!(session.validating().is_some());
        // A daemon that stops owes nothing, and its successor's first
        // diagnostics end a validation.
        session.daemon_stopped();
        assert_eq!(session.validating(), None);
        session.notice_sent(&notice("initialized"));
        publish(&mut session, "file:///p/a.spec");
        assert_eq!(session.validating(), None);
    }

    #[test]
    fn a_rename_of_the_editor_s_is_in_flight_until_it_is_answered() {
        let mut session = Session::default();
        initialized(&mut session);
        assert!(!session.renaming());
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 7, "method": "textDocument/rename", "params": {}}),
        );
        assert!(session.renaming());
        answer(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"changes": {}}}),
        );
        assert!(!session.renaming());
        send(
            &mut session,
            json!({"jsonrpc": "2.0", "id": 8, "method": "textDocument/rename", "params": {}}),
        );
        session.daemon_stopped();
        assert!(!session.renaming());
    }
}
