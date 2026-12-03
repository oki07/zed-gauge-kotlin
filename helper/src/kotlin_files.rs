//! The project's Kotlin files, as the helper serves them to the editor.
//!
//! The editor sends the helper the Kotlin documents it opens and changes,
//! and the helper passes them on to the daemon, which gives them to the
//! runner: so a step implemented in unsaved Kotlin text is known. The
//! editor also asks about Kotlin documents what it asks about Gauge's
//! (completion, code actions, formatting, ...): Gauge answers those as if
//! they were specifications, so the helper answers them itself, with
//! nothing. The exception is references: the uses of a step function's
//! texts, which the helper finds with Gauge ([`crate::references`]), from
//! the texts it reads here.
//!
//! What Gauge does not say is which `@Step` texts cannot be read, nor
//! which step functions have not as many parameters as one of their texts:
//! the helper reads the project's Kotlin sources as the runner does, and
//! publishes a warning on each such annotation and an error on each such
//! function, also in files that are not open.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use serde_json::{Value, json};

use crate::kotlin::{Index, Position, Problem, Severity};
use crate::log::Log;
use crate::lsp::{ToEditor, send};
use crate::router::{path_of, uri_of};

/// Whether a document is a Kotlin source or script, by its name.
fn is_kotlin(uri: &str) -> bool {
    uri.ends_with(".kt") || uri.ends_with(".kts")
}

/// The helper's answer to one of the editor's requests about a Kotlin
/// document: none, as Gauge's language server has none to give. `None` for
/// any other message, and for a request for references.
pub fn answer(message: &Value) -> Option<Value> {
    if message.get("method")? == "textDocument/references" {
        return None;
    }
    let id = message.get("id")?;
    let uri = message["params"]["textDocument"]["uri"].as_str()?;
    is_kotlin(uri).then(|| json!({"jsonrpc": "2.0", "id": id, "result": null}))
}

pub struct KotlinFiles {
    state: Mutex<State>,
    /// Told when the sources are read.
    read: Condvar,
    log: Log,
}

#[derive(Default)]
struct State {
    /// The project's sources, once they are read.
    index: Option<Index>,
    /// The editor's changes made before then.
    waiting: Vec<Change>,
    /// Where problems go, once the editor is initialized.
    editor: Option<ToEditor>,
    /// The problems the editor was last given, by file.
    published: BTreeMap<PathBuf, Vec<Problem>>,
}

enum Change {
    Read(PathBuf, String),
    Close(PathBuf),
    ChangedOnDisk(PathBuf),
    Remove(PathBuf),
}

impl KotlinFiles {
    /// Reads the Kotlin sources of the project in `project`, away from the
    /// helper's other work.
    pub fn start(project: PathBuf, log: Log) -> Arc<KotlinFiles> {
        let files = Arc::new(KotlinFiles {
            state: Mutex::new(State::default()),
            read: Condvar::new(),
            log,
        });
        thread::spawn({
            let files = Arc::clone(&files);
            move || {
                let started = Instant::now();
                let mut index = Index::scan(&project);
                let count = index.files().count();
                let marked = index.steps().problems.len();
                files.log.line(&format!(
                    "read {count} Kotlin files in {} ms; {marked} have a step text that cannot be \
                     read or a step function whose parameters do not match a text",
                    started.elapsed().as_millis()
                ));
                let mut state = files.lock();
                for change in std::mem::take(&mut state.waiting) {
                    change.apply(&mut index);
                }
                state.index = Some(index);
                files.read.notify_all();
                files.publish(&mut state);
            }
        });
        files
    }

    /// The values of the step function at the position `params` names, one
    /// for each of its texts ([`Index::values_at`]), once the sources are
    /// read. `None` when the document is not a Kotlin one.
    pub fn values_at(&self, params: &Value) -> Option<Vec<String>> {
        let uri = params["textDocument"]["uri"].as_str()?;
        if !is_kotlin(uri) {
            return None;
        }
        let count = |key: &str| {
            params["position"][key]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
        };
        let values = || {
            let path = path_of(uri)?;
            let at = Position {
                line: count("line")?,
                character: count("character")?,
            };
            let mut state = self.lock();
            while state.index.is_none() {
                state = self
                    .read
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            Some(state.index.as_mut()?.values_at(&path, at))
        };
        Some(values().unwrap_or_default())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes one of the editor's messages: that it is initialized, and the
    /// Kotlin documents it opens, changes and closes, and Kotlin files made
    /// or deleted.
    pub fn note(&self, message: &Value, to_editor: &ToEditor) {
        let params = &message["params"];
        let document = |uri: &Value| uri.as_str().filter(|uri| is_kotlin(uri)).and_then(path_of);
        let changes = match message["method"].as_str() {
            Some("initialized") => {
                let mut state = self.lock();
                state.editor = Some(to_editor.clone());
                self.publish(&mut state);
                return;
            }
            Some("textDocument/didOpen") => {
                let text = params["textDocument"]["text"].as_str();
                document(&params["textDocument"]["uri"])
                    .zip(text)
                    .map(|(path, text)| Change::Read(path, text.to_string()))
                    .into_iter()
                    .collect()
            }
            Some("textDocument/didChange") => {
                let text = params["contentChanges"]
                    .as_array()
                    .and_then(|changes| changes.last())
                    .and_then(|change| change["text"].as_str());
                document(&params["textDocument"]["uri"])
                    .zip(text)
                    .map(|(path, text)| Change::Read(path, text.to_string()))
                    .into_iter()
                    .collect()
            }
            Some("textDocument/didClose") => document(&params["textDocument"]["uri"])
                .map(Change::Close)
                .into_iter()
                .collect(),
            Some("workspace/didChangeWatchedFiles") => params["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|change| {
                    let path = document(&change["uri"])?;
                    // 3 is deleted.
                    Some(if change["type"] == 3 {
                        Change::Remove(path)
                    } else {
                        Change::ChangedOnDisk(path)
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        if changes.is_empty() {
            return;
        }
        let mut state = self.lock();
        match state.index.as_mut() {
            Some(index) => {
                for change in changes {
                    change.apply(index);
                }
                self.publish(&mut state);
            }
            None => state.waiting.extend(changes),
        }
    }

    /// Gives the editor the problems of every file whose problems changed.
    fn publish(&self, state: &mut State) {
        let State {
            index: Some(index),
            editor: Some(editor),
            published,
            ..
        } = state
        else {
            return;
        };
        let problems = &index.steps().problems;
        let files: Vec<PathBuf> = published.keys().chain(problems.keys()).cloned().collect();
        for file in files {
            let now = problems.get(&file).cloned().unwrap_or_default();
            if published
                .get(&file)
                .map_or(now.is_empty(), |before| *before == now)
            {
                continue;
            }
            let diagnostics: Vec<Value> = now.iter().map(diagnostic).collect();
            let message = json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
                                 "params": {"uri": uri_of(&file), "diagnostics": diagnostics}});
            if let Err(error) = send(editor, &message, "helper -> zed", &self.log) {
                self.log
                    .line(&format!("writing to the editor failed: {error}"));
            }
            if now.is_empty() {
                published.remove(&file);
            } else {
                published.insert(file, now);
            }
        }
    }
}

impl Change {
    fn apply(self, index: &mut Index) {
        match self {
            Change::Read(path, text) => index.read(&path, &text),
            Change::Close(path) => index.close(&path),
            Change::ChangedOnDisk(path) => index.changed_on_disk(&path),
            Change::Remove(path) => index.remove(&path),
        }
    }
}

fn diagnostic(problem: &Problem) -> Value {
    let position = |at: Position| json!({"line": at.line, "character": at.character});
    let severity = match problem.severity {
        // The step fails when it is run.
        Severity::Error => 1,
        // The file compiles, and the step is reported where it is used.
        Severity::Warning => 2,
    };
    json!({
        "range": {"start": position(problem.range.start), "end": position(problem.range.end)},
        "severity": severity,
        "source": "Gauge",
        "message": problem.message,
    })
}
