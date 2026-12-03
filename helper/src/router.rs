//! `lsp` in a folder that is not a Gauge project itself: it holds no
//! manifest.json, or one that is not Gauge's ([`is_project`]).
//!
//! Zed starts one language server per opened folder, in that folder, and
//! tells it nothing of the folders below. A Gauge project may still sit
//! below it, or be made in it later. The helper then answers Zed's
//! `initialize` itself, with no features, and writes nothing until it finds
//! a Gauge project: the nearest folder, from an open document's own up to
//! the opened one, that is one. For each Gauge project it
//! finds it starts one more `gauge-kotlin-helper lsp` in the project's
//! folder, which runs the daemon there, logs there and starts it again as
//! in a folder that is a project. When that daemon has answered
//! `initialize`, the helper gives Zed its features for the documents under
//! the project's folder (`client/registerCapability`), and from then on
//! passes each of Zed's messages to the project it is about. References are
//! the exception: Zed takes no registration for them after it started the
//! server, so the helper declares them in its answer to `initialize`, and
//! so the command of its quick fix that creates a step implementation
//! ([`implement`]), which goes to the project whose document Zed last
//! spoke of.
//!
//! A project is looked for when a document opens and when Zed reports that a
//! manifest.json was made or changed, so a project made while Zed is open is
//! found without restarting Zed. Gauge reads manifest.json when its daemon
//! starts, so a project whose manifest.json changes has its helper, and so
//! its daemon, started again, unless it names no language any more. One
//! made in Zed is empty at first, and is a project once it names one.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, BufReader, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use serde_json::{Value, json};

use crate::implement;
use crate::log::Log;
use crate::lsp::{logged, read_message, write_message};
use crate::session::SERVER_CANCELLED;

pub const MANIFEST: &str = "manifest.json";

/// Ids of the requests the helper makes itself. Zed's ids are numbers, and
/// a project daemon's ids are renamed with [`ID_PREFIX`] before Zed sees
/// them, so these meet neither.
const ID_PREFIX: &str = "gauge-kotlin-helper:";
const INITIALIZE_ID: &str = "gauge-kotlin-helper:initialize";
const SHUTDOWN_ID: &str = "gauge-kotlin-helper:shutdown";
const REGISTER_ID: &str = "gauge-kotlin-helper:register";
const MANIFEST_WATCHER_ID: &str = "gauge-kotlin-helper:manifest.json";

/// The daemon's features that are given to Zed for the documents of its
/// project, with the folding ranges its helper adds to them: each
/// capability with the request Zed then sends.
const FEATURES: &[(&str, &str)] = &[
    ("completionProvider", "textDocument/completion"),
    ("definitionProvider", "textDocument/definition"),
    ("documentSymbolProvider", "textDocument/documentSymbol"),
    ("codeActionProvider", "textDocument/codeAction"),
    ("codeLensProvider", "textDocument/codeLens"),
    ("documentFormattingProvider", "textDocument/formatting"),
    ("renameProvider", "textDocument/rename"),
    ("foldingRangeProvider", "textDocument/foldingRange"),
];

/// How Zed is to send documents: whole, as the daemon asks for them. The
/// helper says so before any daemon runs, so that it has every open
/// document's text to give a daemon that starts later.
const TEXT_DOCUMENT_SYNC_FULL: i64 = 1;

/// A project helper's input, until it is let go.
type Input = Arc<Mutex<Option<ChildStdin>>>;

struct Router {
    /// The Gauge executable the editor's settings name, given to each
    /// project's helper.
    gauge: Option<PathBuf>,
    /// Held only briefly, never while a pipe is written; a helper's input,
    /// when both are held, is taken first.
    state: Mutex<State>,
    to_editor: Mutex<io::Stdout>,
}

#[derive(Default)]
struct State {
    /// The folder Zed opened, as Zed names it in the documents' URIs.
    root: PathBuf,
    initialize: Option<Value>,
    initialized: bool,
    configuration: Option<Value>,
    /// Every open document, by URI, with its latest text.
    documents: BTreeMap<String, Value>,
    projects: Vec<Project>,
    /// Zed's requests a project has not answered yet: the project, by the
    /// request's id.
    pending: HashMap<String, usize>,
    /// A project daemon's requests to Zed: the project and the request's
    /// own id, by the id Zed was given.
    from_projects: HashMap<String, (usize, Value)>,
    next_id: u64,
    /// The project of the document Zed last spoke of, which answers the
    /// requests that are about no document, such as workspace/symbol.
    active: Option<usize>,
    /// The project last asked for completions, which resolves them.
    completing: Option<usize>,
    workspace_symbol_given: bool,
    closing: bool,
}

struct Project {
    folder: PathBuf,
    log: Log,
    helper: Option<Helper>,
    /// Its helper exited by itself. It is started again only when Zed
    /// reports a manifest.json made or changed.
    ended: bool,
    /// Its helper was let go because its manifest.json changed, and is
    /// started again when it has exited.
    restarting: bool,
    /// Zed has been given its features.
    registered: bool,
}

/// A project's own `gauge-kotlin-helper lsp`.
struct Helper {
    input: Input,
    /// Its daemon has answered `initialize` and has the open documents.
    /// Until then Zed's requests for it wait in `waiting`.
    ready: bool,
    waiting: Vec<Value>,
    reader: Option<JoinHandle<()>>,
}

pub fn run(gauge: Option<PathBuf>) -> ExitCode {
    let router = Arc::new(Router {
        gauge,
        state: Mutex::new(State {
            root: std::env::current_dir().unwrap_or_default(),
            ..State::default()
        }),
        to_editor: Mutex::new(io::stdout()),
    });
    let mut input = io::stdin().lock();
    while let Ok(Some(message)) = read_message(&mut input) {
        let Ok(message) = serde_json::from_slice::<Value>(&message.body) else {
            continue;
        };
        if !router.from_editor(message) {
            break;
        }
    }
    router.leave();
    ExitCode::SUCCESS
}

impl Router {
    /// Handles one message of Zed's. False when Zed asked the helper to exit.
    fn from_editor(self: &Arc<Self>, message: Value) -> bool {
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            self.answer_from_editor(message);
            return true;
        };
        match method {
            "initialize" => {
                let answer = json!({"jsonrpc": "2.0", "id": message["id"], "result": {
                    "capabilities": {
                        "textDocumentSync": TEXT_DOCUMENT_SYNC_FULL,
                        "referencesProvider": true,
                        "executeCommandProvider": {"commands": [implement::COMMAND]},
                    },
                }});
                let mut state = lock(&self.state);
                if let Some(root) = message["params"]["rootUri"].as_str().and_then(path_of) {
                    state.root = root;
                }
                state.initialize = Some(message);
                drop(state);
                self.to_editor(&answer);
            }
            "initialized" => {
                lock(&self.state).initialized = true;
                self.to_editor(&json!({
                    "jsonrpc": "2.0",
                    "id": REGISTER_ID,
                    "method": "client/registerCapability",
                    "params": {"registrations": [{
                        "id": MANIFEST_WATCHER_ID,
                        "method": "workspace/didChangeWatchedFiles",
                        "registerOptions": {"watchers": [{"globPattern": "**/manifest.json"}]},
                    }]},
                }));
            }
            "shutdown" => {
                let inputs = {
                    let mut state = lock(&self.state);
                    state.closing = true;
                    state.inputs(false)
                };
                let shutdown = json!({"jsonrpc": "2.0", "id": SHUTDOWN_ID, "method": "shutdown"});
                for input in inputs {
                    to_helper(&input, &shutdown);
                }
                self.to_editor(&json!({"jsonrpc": "2.0", "id": message["id"], "result": null}));
            }
            "exit" => {
                let inputs = lock(&self.state).inputs(false);
                for input in inputs {
                    to_helper(&input, &message);
                }
                return false;
            }
            "workspace/didChangeConfiguration" => {
                let inputs = {
                    let mut state = lock(&self.state);
                    state.configuration = Some(message.clone());
                    state.inputs(true)
                };
                for input in inputs {
                    to_helper(&input, &message);
                }
            }
            "workspace/didChangeWatchedFiles" => self.files_changed(&message),
            "$/cancelRequest" => {
                let project = lock(&self.state)
                    .pending
                    .get(&message["params"]["id"].to_string())
                    .copied();
                if let Some(project) = project {
                    self.to_project(project, message);
                }
            }
            _ => {
                let project = self.project_for(method, &message);
                match project {
                    Some(project) => self.to_project(project, message),
                    None => self.cancel(&message),
                }
            }
        }
        true
    }

    /// The project a message of Zed's is for, keeping the open documents up
    /// to date and starting the helper of a project a document opens in.
    fn project_for(self: &Arc<Self>, method: &str, message: &Value) -> Option<usize> {
        let mut state = lock(&self.state);
        let document = &message["params"]["textDocument"];
        let Some(uri) = document["uri"].as_str() else {
            // Before any document of a project was spoken of (its project
            // was made later), the first project that runs.
            let running = state.projects.iter().position(|p| p.helper.is_some());
            return match method {
                "completionItem/resolve" => state.completing,
                _ => state.active.or(running),
            };
        };
        let project = state.project_of_uri(uri);
        match method {
            "textDocument/didOpen" => {
                state.documents.insert(uri.to_string(), document.clone());
                if let Some(project) = project {
                    self.start(&mut state, project, false);
                }
            }
            "textDocument/didChange" => {
                let text = message["params"]["contentChanges"]
                    .as_array()
                    .and_then(|changes| changes.last())
                    .map(|change| change["text"].clone());
                if let (Some(open), Some(text)) = (state.documents.get_mut(uri), text) {
                    open["version"] = document["version"].clone();
                    open["text"] = text;
                }
            }
            "textDocument/didClose" => {
                state.documents.remove(uri);
            }
            "textDocument/completion" => state.completing = project,
            _ => {}
        }
        if project.is_some() {
            state.active = project;
        }
        project
    }

    /// Passes on one of Zed's messages to a project's helper once its daemon
    /// is up. A request waits until then; a notification about a document
    /// is not needed then, as the daemon is given the open documents as they
    /// are when it is up.
    fn to_project(&self, project: usize, message: Value) {
        let is_request = message.get("id").is_some();
        let input = {
            let mut state = lock(&self.state);
            let State {
                projects, pending, ..
            } = &mut *state;
            match projects[project].helper.as_mut() {
                Some(helper) if helper.ready => {
                    if is_request {
                        pending.insert(message["id"].to_string(), project);
                    }
                    Some(Arc::clone(&helper.input))
                }
                Some(helper) => {
                    if is_request {
                        helper.waiting.push(message);
                    }
                    return;
                }
                None => None,
            }
        };
        match input {
            Some(input) => to_helper(&input, &message),
            None => self.cancel(&message),
        }
    }

    /// Answers a request that no daemon can answer with "the server
    /// cancelled the request", which Zed drops quietly.
    fn cancel(&self, message: &Value) {
        if let Some(id) = message.get("id") {
            self.to_editor(&cancelled(id));
        }
    }

    /// An answer of Zed's: to a request of a project's daemon, which gets it
    /// under the id it gave, or to one of the helper's own, which needs
    /// nothing done.
    fn answer_from_editor(&self, mut message: Value) {
        let input = {
            let mut state = lock(&self.state);
            let Some((project, own_id)) = message["id"]
                .as_str()
                .and_then(|id| state.from_projects.remove(id))
            else {
                return;
            };
            message["id"] = own_id;
            match state.projects[project].helper.as_ref() {
                Some(helper) => Arc::clone(&helper.input),
                None => return,
            }
        };
        to_helper(&input, &message);
    }

    /// Zed reports files changed. A manifest.json made or changed may make
    /// open documents part of a Gauge project, or change the project its
    /// daemon was started for; each project is told of the other changes
    /// under its folder, as its daemon watches them.
    fn files_changed(self: &Arc<Self>, message: &Value) {
        let changes: Vec<(PathBuf, &Value)> = message["params"]["changes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|change| Some((path_of(change["uri"].as_str()?)?, change)))
            .collect();
        let is_manifest = |path: &Path| path.file_name() == Some(MANIFEST.as_ref());
        // 1 is created, 2 changed, 3 deleted.
        let manifests: Vec<&Path> = changes
            .iter()
            .filter(|(path, change)| is_manifest(path) && change["type"] != 3)
            .filter_map(|(path, _)| path.parent())
            .collect();
        let mut sends = Vec::new();
        let mut let_go = Vec::new();
        {
            let mut state = lock(&self.state);
            for project in &mut state.projects {
                if let Some(helper) = project.helper.as_ref()
                    && manifests.contains(&project.folder.as_path())
                    && !project.restarting
                {
                    project.restarting = true;
                    project
                        .log
                        .line("manifest.json changed; starting the helper again");
                    let_go.push(Arc::clone(&helper.input));
                }
            }
            if !manifests.is_empty() {
                let uris: Vec<String> = state.documents.keys().cloned().collect();
                for uri in uris {
                    if let Some(project) = state.project_of_uri(&uri) {
                        self.start(&mut state, project, true);
                    }
                }
            }
            for project in &state.projects {
                let Some(helper) = project.helper.as_ref().filter(|helper| helper.ready) else {
                    continue;
                };
                let own: Vec<Value> = changes
                    .iter()
                    .filter(|(path, _)| !is_manifest(path) && path.starts_with(&project.folder))
                    .map(|(_, change)| (*change).clone())
                    .collect();
                if !own.is_empty() {
                    let mut message = message.clone();
                    message["params"]["changes"] = Value::Array(own);
                    sends.push((Arc::clone(&helper.input), message));
                }
            }
        }
        for (input, message) in sends {
            to_helper(&input, &message);
        }
        for input in let_go {
            lock(&input).take();
        }
    }

    /// Starts the helper of a project unless it runs. One whose helper
    /// exited by itself is started again only when `again` is set.
    fn start(self: &Arc<Self>, state: &mut State, project: usize, again: bool) {
        let Some(mut initialize) = state.initialize.clone() else {
            return;
        };
        let root = state.root.clone();
        let closing = state.closing;
        let entry = &mut state.projects[project];
        // A project whose manifest.json changed may be one no more.
        if closing
            || entry.helper.is_some()
            || (entry.ended && !again)
            || !is_project(&entry.folder)
        {
            return;
        }
        entry.ended = false;
        let folder = entry.folder.clone();
        let gauge = self.gauge.as_deref().into_iter();
        let spawned = std::env::current_exe().and_then(|helper| {
            Command::new(helper)
                .arg("lsp")
                .args(gauge.flat_map(|gauge| ["--gauge".as_ref(), gauge.as_os_str()]))
                .current_dir(&folder)
                // The folder as Zed names it, which the helper takes as its
                // project's (see `lsp`).
                .env("PWD", &folder)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
        });
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                entry.log.line(&format!(
                    "the helper of this project could not be started: {error}"
                ));
                entry.ended = true;
                return;
            }
        };
        entry.log.line(&format!(
            "started the helper of the Gauge project in this folder, pid {}, \
             for the folder Zed opened, {}",
            child.id(),
            root.display()
        ));
        let mut input = child.stdin.take().expect("the helper's input is piped");
        let output = child.stdout.take().expect("the helper's output is piped");
        let uri = uri_of(&folder);
        initialize["id"] = json!(INITIALIZE_ID);
        initialize["params"]["rootUri"] = json!(uri);
        initialize["params"]["rootPath"] = json!(folder.to_string_lossy());
        initialize["params"]["workspaceFolders"] = json!([{
            "uri": uri,
            "name": folder.file_name().unwrap_or_default().to_string_lossy(),
        }]);
        // The helper has only just started and reads its input at once.
        let _ = write_value(&mut input, &initialize);
        let reader = thread::spawn({
            let router = Arc::clone(self);
            move || router.pass_on_from_helper(project, output, child)
        });
        entry.helper = Some(Helper {
            input: Arc::new(Mutex::new(Some(input))),
            ready: false,
            waiting: Vec::new(),
            reader: Some(reader),
        });
    }

    /// Passes on a project helper's messages to Zed until it exits.
    fn pass_on_from_helper(
        self: &Arc<Self>,
        project: usize,
        output: ChildStdout,
        mut child: Child,
    ) {
        let mut output = BufReader::new(output);
        while let Ok(Some(message)) = read_message(&mut output) {
            let Ok(mut message) = serde_json::from_slice::<Value>(&message.body) else {
                continue;
            };
            let is_request = message.get("method").is_some();
            match message.get("id").cloned() {
                Some(id) if !is_request && id == INITIALIZE_ID => {
                    self.project_up(project, &message);
                }
                Some(id) if !is_request && id == SHUTDOWN_ID => {}
                Some(id) if !is_request => {
                    lock(&self.state).pending.remove(&id.to_string());
                    self.to_editor(&message);
                }
                Some(id) => {
                    let given = {
                        let mut state = lock(&self.state);
                        state.next_id += 1;
                        let given = format!("{ID_PREFIX}{project}:{}", state.next_id);
                        state.from_projects.insert(given.clone(), (project, id));
                        given
                    };
                    message["id"] = json!(given);
                    // Zed knows registrations by their ids, which two daemons
                    // give alike. ("unregisterations" is the protocol's spelling.)
                    for list in ["registrations", "unregisterations"] {
                        let entries = message["params"][list].as_array_mut();
                        for registration in entries.into_iter().flatten() {
                            if let Some(own) = registration["id"].as_str() {
                                registration["id"] = json!(format!("{ID_PREFIX}{project}:{own}"));
                            }
                        }
                    }
                    self.to_editor(&message);
                }
                None => self.to_editor(&message),
            }
        }
        let status = child.wait();
        let (log, unanswered) = {
            let mut state = lock(&self.state);
            let closing = state.closing;
            let State {
                projects, pending, ..
            } = &mut *state;
            let entry = &mut projects[project];
            let mut unanswered: Vec<Value> = entry
                .helper
                .take()
                .map(|helper| helper.waiting)
                .unwrap_or_default()
                .into_iter()
                .map(|request| request["id"].clone())
                .collect();
            pending.retain(|id, of| {
                if *of == project {
                    unanswered.push(serde_json::from_str(id).unwrap_or(Value::Null));
                }
                *of != project
            });
            entry.ended = !closing;
            let restart = std::mem::take(&mut entry.restarting) && !closing;
            let log = entry.log.clone();
            if restart {
                self.start(&mut state, project, true);
            }
            (log, unanswered)
        };
        match status {
            Ok(status) => log.line(&format!("the helper of this project exited: {status}")),
            Err(error) => log.line(&format!("the helper of this project was lost: {error}")),
        }
        for id in unanswered {
            self.to_editor(&cancelled(&id));
        }
    }

    /// A project's daemon answered `initialize`: Zed is given its features
    /// for the documents of the project, and the daemon the documents.
    fn project_up(&self, project: usize, answer: &Value) {
        let Some(input) = lock(&self.state).projects[project]
            .helper
            .as_ref()
            .map(|helper| Arc::clone(&helper.input))
        else {
            return;
        };
        // Held until the daemon has the documents, so that Zed's messages
        // that come meanwhile reach it after them.
        let mut to_daemon = lock(&input);
        let mut state = lock(&self.state);
        let Some(capabilities) = answer["result"].get("capabilities") else {
            state.projects[project].log.line(&format!(
                "the daemon did not start: {}",
                logged(answer.to_string().as_bytes())
            ));
            return;
        };
        let mut to_editor = None;
        if !state.projects[project].registered {
            let entry = &state.projects[project];
            let (request, left_out) = register_request(
                project,
                &entry.folder,
                capabilities,
                !state.workspace_symbol_given,
            );
            if !left_out.is_empty() {
                entry.log.line(&format!(
                    "Zed cannot be given these capabilities after it started: {}",
                    left_out.join(", ")
                ));
            }
            entry.log.line(&format!(
                "helper -> zed {}",
                logged(request.to_string().as_bytes())
            ));
            to_editor = Some(request);
            state.projects[project].registered = true;
            state.workspace_symbol_given = true;
        }
        let mut to_daemon_messages = Vec::new();
        if state.initialized {
            to_daemon_messages
                .push(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        }
        to_daemon_messages.extend(state.configuration.clone());
        let uris: Vec<String> = state.documents.keys().cloned().collect();
        for uri in uris {
            if state.project_of_uri(&uri) == Some(project) {
                to_daemon_messages.push(json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/didOpen",
                    "params": {"textDocument": state.documents[&uri]},
                }));
            }
        }
        let State {
            projects, pending, ..
        } = &mut *state;
        if let Some(helper) = projects[project].helper.as_mut() {
            for request in helper.waiting.drain(..) {
                pending.insert(request["id"].to_string(), project);
                to_daemon_messages.push(request);
            }
            helper.ready = true;
        }
        drop(state);
        if let Some(request) = to_editor {
            self.to_editor(&request);
        }
        if let Some(to_daemon) = to_daemon.as_mut() {
            for message in to_daemon_messages {
                let _ = write_value(to_daemon, &message);
            }
        }
    }

    /// Lets every project's helper go after Zed has left, and waits for
    /// them: each stops its daemon within its grace.
    fn leave(&self) {
        let (inputs, readers) = {
            let mut state = lock(&self.state);
            state.closing = true;
            let inputs = state.inputs(false);
            let readers: Vec<JoinHandle<()>> = state
                .projects
                .iter_mut()
                .filter_map(|project| project.helper.as_mut()?.reader.take())
                .collect();
            (inputs, readers)
        };
        // A helper whose input ends knows that the editor left.
        for input in inputs {
            lock(&input).take();
        }
        for reader in readers {
            let _ = reader.join();
        }
    }

    fn to_editor(&self, message: &Value) {
        let _ = write_value(&mut *lock(&self.to_editor), message);
    }
}

impl State {
    /// The project a document belongs to, added when it is new.
    fn project_of_uri(&mut self, uri: &str) -> Option<usize> {
        let folder = project_of(&self.root, &path_of(uri)?)?;
        if let Some(index) = self.projects.iter().position(|p| p.folder == folder) {
            return Some(index);
        }
        self.projects.push(Project {
            log: Log::open(&folder),
            folder,
            helper: None,
            ended: false,
            restarting: false,
            registered: false,
        });
        Some(self.projects.len() - 1)
    }

    /// The inputs of the projects' helpers, of those whose daemon is up when
    /// `ready` is set.
    fn inputs(&self, ready: bool) -> Vec<Input> {
        self.projects
            .iter()
            .filter_map(|project| project.helper.as_ref())
            .filter(|helper| helper.ready || !ready)
            .map(|helper| Arc::clone(&helper.input))
            .collect()
    }
}

/// The request that gives Zed a project daemon's features for the documents
/// under the project's folder, and the capabilities it does not give.
fn register_request(
    project: usize,
    folder: &Path,
    capabilities: &Value,
    with_workspace_symbol: bool,
) -> (Value, Vec<String>) {
    let selector = json!([{"pattern": {"baseUri": uri_of(folder), "pattern": "**/*"}}]);
    let mut registrations = Vec::new();
    for (capability, method) in FEATURES {
        let mut options = match &capabilities[capability] {
            Value::Bool(true) => json!({}),
            Value::Object(options) => Value::Object(options.clone()),
            _ => continue,
        };
        options["documentSelector"] = selector.clone();
        registrations.push(json!({
            "id": format!("{ID_PREFIX}{project}:{method}"),
            "method": method,
            "registerOptions": options,
        }));
    }
    // Asked about no document, so given once for all projects.
    if with_workspace_symbol && capabilities["workspaceSymbolProvider"] == true {
        registrations.push(json!({
            "id": format!("{ID_PREFIX}workspace/symbol"),
            "method": "workspace/symbol",
            "registerOptions": {},
        }));
    }
    let left_out = capabilities
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, value)| match name.as_str() {
            _ if matches!(value, Value::Null | Value::Bool(false)) => false,
            "workspaceSymbolProvider" | "referencesProvider" | "executeCommandProvider" => false,
            "textDocumentSync" => **value != TEXT_DOCUMENT_SYNC_FULL,
            name => !FEATURES.iter().any(|(given, _)| *given == name),
        })
        .map(|(name, _)| name.clone())
        .collect();
    let request = json!({
        "jsonrpc": "2.0",
        "id": format!("{REGISTER_ID}:{project}"),
        "method": "client/registerCapability",
        "params": {"registrations": registrations},
    });
    (request, left_out)
}

/// Whether `folder` is a Gauge project as Gauge itself decides it: its
/// manifest.json reads as Gauge's manifest and names the project's
/// language (`isGaugeProject` in Gauge's `projectInit`). Gauge's daemon,
/// started where it does not, shows an error and runs without a language
/// runner. So a folder with a manifest.json of another kind, such as a web
/// app's, is not a Gauge project.
pub fn is_project(folder: &Path) -> bool {
    let Ok(bytes) = std::fs::read(folder.join(MANIFEST)) else {
        return false;
    };
    // As Gauge reads it: past a byte order mark, as JSON values one after
    // another, each read over the last into Gauge's manifest, whose fields
    // are named in any case and must be of their type; other fields are
    // left alone.
    let text = String::from_utf8_lossy(&bytes);
    let mut language = String::new();
    for value in
        serde_json::Deserializer::from_str(text.trim_start_matches('\u{feff}')).into_iter::<Value>()
    {
        let fields = match value {
            Ok(Value::Object(fields)) => fields,
            Ok(Value::Null) => continue,
            _ => return false,
        };
        for (name, value) in fields {
            let is_string = |value: &Value| matches!(value, Value::String(_) | Value::Null);
            let fits = match name.to_ascii_lowercase().as_str() {
                "language" | "environmentdir" => is_string(&value),
                "plugins" => match &value {
                    Value::Array(plugins) => plugins.iter().all(is_string),
                    other => other.is_null(),
                },
                _ => true,
            };
            if !fits {
                return false;
            }
            if let Value::String(text) = value
                && name.eq_ignore_ascii_case("language")
            {
                language = text;
            }
        }
    }
    !language.is_empty()
}

/// The Gauge project a document belongs to: the nearest folder, from the
/// document's own up to `root`, that is a Gauge project ([`is_project`]).
fn project_of(root: &Path, document: &Path) -> Option<PathBuf> {
    let mut folder = document.parent()?;
    while folder.starts_with(root) {
        if is_project(folder) {
            return Some(folder.to_path_buf());
        }
        folder = folder.parent()?;
    }
    None
}

/// The path of a `file:` URI.
pub fn path_of(uri: &str) -> Option<PathBuf> {
    let mut rest = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(rest.len());
    while let Some((&byte, after)) = rest.split_first() {
        let escaped = (byte == b'%')
            .then(|| after.get(..2))
            .flatten()
            .and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok());
        match escaped {
            Some(escaped) => {
                bytes.push(escaped);
                rest = &after[2..];
            }
            None => {
                bytes.push(byte);
                rest = after;
            }
        }
    }
    Some(PathBuf::from(OsString::from_vec(bytes)))
}

/// The `file:` URI of a path.
pub fn uri_of(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

fn cancelled(id: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": SERVER_CANCELLED, "message": "no Gauge daemon runs for this document"},
    })
}

fn to_helper(input: &Mutex<Option<ChildStdin>>, message: &Value) {
    // A helper that has exited takes nothing more; what it leaves
    // unanswered is answered when its exit is seen.
    if let Some(input) = lock(input).as_mut() {
        let _ = write_value(input, message);
    }
}

fn write_value(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string().into_bytes();
    let header = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    write_message(output, &header, &body)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uri_and_its_path_go_both_ways() {
        let path = Path::new("/Users/me/my project/specs/a#b%c ✓.spec");
        let uri = uri_of(path);
        assert_eq!(
            uri,
            "file:///Users/me/my%20project/specs/a%23b%25c%20%E2%9C%93.spec"
        );
        assert_eq!(path_of(&uri).unwrap(), path);
        assert_eq!(path_of("http://x/y"), None);
    }

    #[test]
    fn a_document_belongs_to_the_nearest_project_up_to_the_opened_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("opened");
        let project = root.join("tests/gauge");
        std::fs::create_dir_all(project.join("specs/deep")).unwrap();
        std::fs::write(project.join(MANIFEST), r#"{"Language": "java"}"#).unwrap();
        let spec = project.join("specs/deep/a.spec");
        assert_eq!(project_of(&root, &spec), Some(project.clone()));
        assert_eq!(project_of(&root, &root.join("b.spec")), None);
        assert_eq!(project_of(&root, &root.join("tests/c.spec")), None);
        // Not above the opened folder.
        assert_eq!(project_of(&project.join("specs"), &spec), None);
        // Past a manifest.json that is not Gauge's.
        let web = project.join("web/src");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(project.join("web/manifest.json"), r#"{"name": "App"}"#).unwrap();
        assert_eq!(project_of(&root, &web.join("Main.kt")), Some(project));
    }

    #[test]
    fn a_folder_is_a_gauge_project_when_its_manifest_names_a_language_as_gauge_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let is = |manifest: &str| {
            std::fs::write(dir.path().join(MANIFEST), manifest).unwrap();
            is_project(dir.path())
        };
        assert!(!is_project(dir.path()), "no manifest.json");
        assert!(is(r#"{"Language": "java", "Plugins": ["html-report"]}"#));
        assert!(is(r#"{"language": "java", "EnvironmentDir": null}"#));
        assert!(is("\u{feff}{\"LANGUAGE\": \"java\", \"Other\": [1, {}]}"));
        assert!(is(r#"{"Plugins": []} {"Language": "java"} null"#));
        // A web app's manifest, and those Gauge's daemon starts without a
        // runner, showing an error.
        assert!(!is(
            r#"{"name": "Bookshop", "start_url": "/", "display": "standalone"}"#
        ));
        assert!(!is(""));
        assert!(!is("{}"));
        assert!(!is(r#"{"Language": ""}"#));
        assert!(!is(r#"{"Language": "java", "Plugins": "html-report"}"#));
        assert!(!is(r#"{"Language": "java"} ["more"]"#));
        assert!(!is(r#"{"Language": "java"} {"#));
        assert!(!is(r#"[{"Language": "java"}]"#));
        assert!(!is(r#"{"Language": 1}"#));
        std::fs::remove_file(dir.path().join(MANIFEST)).unwrap();
        std::fs::create_dir(dir.path().join(MANIFEST)).unwrap();
        assert!(!is_project(dir.path()), "a folder named manifest.json");
    }

    #[test]
    fn a_daemon_s_features_are_given_for_its_project_s_documents() {
        let capabilities = json!({
            "textDocumentSync": 1,
            "completionProvider": {"resolveProvider": true, "triggerCharacters": ["*"]},
            "definitionProvider": true,
            "workspaceSymbolProvider": true,
            "hoverProvider": false,
            "referencesProvider": true,
            "signatureHelpProvider": {},
        });
        let (request, left_out) =
            register_request(2, Path::new("/opened/project"), &capabilities, true);
        let registrations = request["params"]["registrations"].as_array().unwrap();
        let selector =
            json!([{"pattern": {"baseUri": "file:///opened/project", "pattern": "**/*"}}]);
        assert_eq!(
            registrations[0],
            json!({"id": "gauge-kotlin-helper:2:textDocument/completion",
                   "method": "textDocument/completion",
                   "registerOptions": {"resolveProvider": true, "triggerCharacters": ["*"],
                                       "documentSelector": selector}})
        );
        assert_eq!(registrations[1]["method"], "textDocument/definition");
        assert_eq!(
            registrations[1]["registerOptions"],
            json!({"documentSelector": selector})
        );
        assert_eq!(registrations[2]["method"], "workspace/symbol");
        assert_eq!(registrations.len(), 3);
        // References are declared to Zed when it starts the helper.
        assert_eq!(left_out, ["signatureHelpProvider"]);

        let (request, _) = register_request(3, Path::new("/opened/other"), &capabilities, false);
        assert_eq!(
            request["params"]["registrations"].as_array().unwrap().len(),
            2
        );
    }
}
