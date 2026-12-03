//! The `lsp` command started in a folder that holds no manifest.json, as Zed
//! starts it when the opened folder is not a Gauge project: with a stand-in
//! `gauge` on PATH, Gauge projects below it or made in it later.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// `gauge daemon --lsp`, standing in. In the folder it is started in it
/// adds a line to `starts`, writes the pid of its runner (a sleep) to
/// `runner` and every message it gets to `received`. It answers initialize with a definition and a
/// workspace symbol provider, follows `initialized` with a request to
/// register a file watcher, lists no concept files, and answers definition
/// and workspace/symbol requests with the name of its folder. It stops its runner and exits on
/// exit or at the end of its input. With a file `stops-at-once` in its
/// folder it exits with 1 before reading anything, after printing the file
/// `says-on-stderr` on its standard error. Asked for its version, it gives
/// the one in a file `version` in its folder, else 1.6.38.
const FAKE_GAUGE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then
  printf '{"version":"%s","commitHash":"","plugins":[]}' "$(cat version 2>/dev/null || echo 1.6.38)"
  exit 0
fi
echo started >> starts
[ -e stops-at-once ] && { cat says-on-stderr >&2 2>/dev/null; exit 1; }
sleep 60 </dev/null >/dev/null 2>&1 &
echo $! > runner
answer() {
  printf 'Content-Length: %s\r\n\r\n%s' "$(printf '%s' "$1" | wc -c | tr -d ' ')" "$1"
}
length=0
while IFS= read -r line; do
  line=$(printf '%s' "$line" | tr -d '\r')
  case "$line" in
    Content-Length:*) length=${line#Content-Length: } ;;
    "")
      body=$(dd bs=1 count="$length" 2>/dev/null)
      printf '%s\n' "$body" >> received
      id=$(printf '%s' "$body" | sed -n -E 's/^\{"id":("[^"]*"|[0-9]+).*/\1/p')
      case "$body" in
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{\"textDocumentSync\":1,\"definitionProvider\":true,\"workspaceSymbolProvider\":true}}}" ;;
        *'"method":"initialized"'*) answer '{"jsonrpc":"2.0","id":0,"method":"client/registerCapability","params":{"registrations":[{"id":"gauge-fileWatcher","method":"workspace/didChangeWatchedFiles","registerOptions":{"watchers":[]}}]}}' ;;
        *'"method":"shutdown"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":null}" ;;
        *'"method":"gauge/getImplFiles"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[]}" ;;
        *'"method":"exit"'*) kill "$(cat runner)"; exit 0 ;;
        *'"method":"textDocument/definition"'*|*'"method":"workspace/symbol"'*)
          answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":\"answered in $(basename "$PWD")\"}" ;;
      esac ;;
  esac
done
kill "$(cat runner)"
exit 0
"#;

/// The folder Zed opens, which holds no manifest.json, with the stand-in
/// `gauge` on the PATH given to the helper.
struct Opened {
    _dir: tempfile::TempDir,
    root: PathBuf,
    bin: PathBuf,
}

impl Opened {
    fn new() -> Opened {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("opened");
        let bin = dir.path().join("bin");
        fs::create_dir_all(root.join("specs")).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let gauge = bin.join("gauge");
        fs::write(&gauge, FAKE_GAUGE).unwrap();
        fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
        Opened {
            _dir: dir,
            root,
            bin,
        }
    }

    /// Makes `folder` (relative to the opened one) a Gauge project.
    fn project(&self, folder: &str) -> PathBuf {
        let folder = self.root.join(folder);
        fs::create_dir_all(folder.join("specs")).unwrap();
        fs::write(folder.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
        folder
    }

    fn uri(&self, path: &str) -> String {
        format!("file://{}", self.root.join(path).display())
    }

    /// The files and folders in the opened folder itself.
    fn entries(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn received(folder: &Path) -> Vec<Value> {
    fs::read_to_string(folder.join("received"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn log(folder: &Path) -> String {
    fs::read_to_string(folder.join("logs/gauge-kotlin-helper.log")).unwrap_or_default()
}

/// Zed's side of a running helper.
struct Editor {
    helper: Child,
    input: Option<ChildStdin>,
    messages: Receiver<Value>,
    /// Messages received and passed over.
    unread: Vec<Value>,
}

impl Editor {
    fn start(opened: &Opened) -> Editor {
        Editor::start_with(opened, &[], &[])
    }

    /// Starts the helper with `args` after `lsp` and `env` added to its
    /// environment.
    fn start_with(opened: &Opened, args: &[&str], env: &[(&str, &Path)]) -> Editor {
        let mut helper = Command::new(HELPER)
            .arg("lsp")
            .args(args)
            .current_dir(&opened.root)
            .env("PATH", format!("{}:/usr/bin:/bin", opened.bin.display()))
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = helper.stdin.take();
        let mut output = BufReader::new(helper.stdout.take().unwrap());
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            while let Some(message) = read_frame(&mut output) {
                if sender.send(message).is_err() {
                    return;
                }
            }
        });
        Editor {
            helper,
            input,
            messages,
            unread: Vec::new(),
        }
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        let input = self.input.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        input.flush().unwrap();
    }

    /// The first message from the helper that `wanted` accepts, of those
    /// not taken yet, waiting at most ten seconds for it.
    fn wait_for(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        if let Some(index) = self.unread.iter().position(&wanted) {
            return self.unread.remove(index);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .messages
                .recv_timeout(left)
                .expect("no such message from the helper within ten seconds");
            if wanted(&message) {
                return message;
            }
            self.unread.push(message);
        }
    }

    fn answer(&mut self, id: u64) -> Value {
        self.wait_for(|message| message["id"] == id && message.get("method").is_none())
    }

    fn registration(&mut self, method: &str) -> Value {
        self.wait_for(|message| {
            message["method"] == "client/registerCapability"
                && message["params"]["registrations"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|registration| registration["method"] == method)
        })
    }

    /// Initializes as Zed does, in the opened folder.
    fn initialize(&mut self, opened: &Opened) {
        self.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                         "params": {"rootUri": format!("file://{}", opened.root.display()),
                                    "capabilities": {}}}));
        let answer = self.answer(0);
        // References too: Zed takes no registration for them later.
        assert_eq!(
            answer["result"]["capabilities"],
            json!({"textDocumentSync": 1, "referencesProvider": true,
                   "executeCommandProvider":
                       {"commands": ["gauge-kotlin.createStepImplementation",
                                     "gauge-kotlin.createConcept",
                                     "gauge-kotlin.extractConcept"]}})
        );
        self.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        let watcher = self.registration("workspace/didChangeWatchedFiles");
        assert_eq!(
            watcher["params"]["registrations"][0]["registerOptions"],
            json!({"watchers": [{"globPattern": "**/manifest.json"}]})
        );
        self.send(json!({"jsonrpc": "2.0", "id": watcher["id"], "result": null}));
    }

    fn open(&mut self, uri: &str, text: &str) {
        self.send(
            json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
            "textDocument": {"uri": uri, "languageId": "gauge", "version": 0, "text": text}}}),
        );
    }

    fn definition(&mut self, id: u64, uri: &str) {
        self.send(
            json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/definition",
                         "params": {"textDocument": {"uri": uri},
                                    "position": {"line": 0, "character": 0}}}),
        );
    }

    fn leave(&mut self) -> ExitStatus {
        self.send(json!({"jsonrpc": "2.0", "id": 99, "method": "shutdown"}));
        assert_eq!(self.answer(99)["result"], Value::Null);
        self.send(json!({"jsonrpc": "2.0", "method": "exit"}));
        self.input = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.helper.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "the helper did not exit");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        self.input = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.helper.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.helper.kill();
    }
}

fn read_frame(output: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if output.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    output.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice(&body).unwrap())
}

/// Whether the process whose id is in `file` runs, given two seconds to
/// stop.
fn runs(file: &Path) -> bool {
    let pid = fs::read_to_string(file).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        let alive = Command::new("kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        if !alive {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
    true
}

fn cancelled(answer: &Value) -> bool {
    answer["error"]["code"] == -32802
}

#[test]
fn a_folder_that_is_no_gauge_project_gets_no_daemon_and_nothing_written() {
    let opened = Opened::new();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("specs/a.spec");
    editor.open(&spec, "# A");
    editor.definition(2, &spec);
    assert!(cancelled(&editor.answer(2)));
    assert!(editor.leave().success());
    assert_eq!(opened.entries(), ["specs"]);
}

#[test]
fn a_folder_with_a_manifest_that_is_not_gauge_s_gets_no_daemon_and_nothing_written() {
    let opened = Opened::new();
    fs::write(
        opened.root.join("manifest.json"),
        r#"{"name": "Bookshop", "start_url": "/", "display": "standalone"}"#,
    )
    .unwrap();
    fs::create_dir_all(opened.root.join("src/main/kotlin/web")).unwrap();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let kotlin = opened.uri("src/main/kotlin/web/Main.kt");
    editor.open(&kotlin, "package web\n\nfun main() {}\n");
    editor.open(&opened.uri("specs/a.spec"), "# A");
    editor.definition(2, &kotlin);
    assert!(cancelled(&editor.answer(2)));
    assert!(editor.leave().success());
    assert_eq!(opened.entries(), ["manifest.json", "specs", "src"]);
}

#[test]
fn each_project_below_the_opened_folder_gets_its_own_daemon_in_its_folder() {
    let opened = Opened::new();
    let kotlin = opened.project("kotlin");
    let java = opened.project("java");
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);

    // A request made while the daemon starts waits for it.
    let a = opened.uri("kotlin/specs/a.spec");
    editor.open(&a, "# A");
    editor.definition(5, &a);
    let given = editor.registration("textDocument/definition");
    let registrations = &given["params"]["registrations"];
    let selector = json!([{"pattern": {"baseUri": format!("file://{}", kotlin.display()),
                                       "pattern": "**/*"}}]);
    assert_eq!(
        registrations[0]["registerOptions"]["documentSelector"],
        selector
    );
    // The folding ranges its helper gives.
    assert_eq!(registrations[1]["method"], "textDocument/foldingRange");
    assert_eq!(
        registrations[1]["registerOptions"]["documentSelector"],
        selector
    );
    assert_eq!(registrations[2]["method"], "workspace/symbol");
    assert_eq!(editor.answer(5)["result"], "answered in kotlin");

    let b = opened.uri("java/specs/b.spec");
    editor.open(&b, "# B");
    let given = editor.registration("textDocument/definition");
    let registrations = given["params"]["registrations"].as_array().unwrap();
    assert_eq!(registrations.len(), 2, "workspace/symbol is given once");
    editor.definition(6, &b);
    assert_eq!(editor.answer(6)["result"], "answered in java");
    editor.definition(7, &a);
    assert_eq!(editor.answer(7)["result"], "answered in kotlin");
    // Asked about no document: the project of the document last spoken of.
    editor.send(
        json!({"jsonrpc": "2.0", "id": 8, "method": "workspace/symbol",
                       "params": {"query": ""}}),
    );
    assert_eq!(editor.answer(8)["result"], "answered in kotlin");
    // References, declared to Zed when it started the helper: answered in
    // the project of the document, by its helper, which asks its daemon
    // for the step's definition (here no place, so no uses).
    editor.send(
        json!({"jsonrpc": "2.0", "id": 9, "method": "textDocument/references",
                       "params": {"textDocument": {"uri": b},
                                  "position": {"line": 0, "character": 0},
                                  "context": {"includeDeclaration": true}}}),
    );
    assert_eq!(editor.answer(9)["result"], json!([]));
    assert!(received(&java).iter().any(|message| {
        message["method"] == "textDocument/definition"
            && message["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("gauge-kotlin-helper:"))
    }));

    // The two daemons' own requests reach Zed under ids and registration
    // ids of their own, and the answers reach the daemon that asked.
    let watcher = |message: &Value| {
        message["method"] == "client/registerCapability"
            && message["params"]["registrations"][0]["registerOptions"] == json!({"watchers": []})
    };
    let first = editor.wait_for(watcher);
    let second = editor.wait_for(watcher);
    assert_ne!(first["id"], second["id"]);
    let mut ids = [
        first["params"]["registrations"][0]["id"].clone(),
        second["params"]["registrations"][0]["id"].clone(),
    ];
    ids.sort_by_key(Value::to_string);
    assert_eq!(
        ids,
        [
            json!("gauge-kotlin-helper:0:gauge-fileWatcher"),
            json!("gauge-kotlin-helper:1:gauge-fileWatcher")
        ]
    );
    editor.send(json!({"jsonrpc": "2.0", "id": first["id"], "result": null}));
    editor.send(json!({"jsonrpc": "2.0", "id": second["id"], "result": null}));

    // A change on disk reaches only the project it is in.
    editor.send(
        json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
                       "params": {"changes": [{"uri": opened.uri("java/specs/c.spec"),
                                               "type": 1}]}}),
    );
    editor.definition(9, &b);
    editor.answer(9);
    assert!(editor.leave().success());

    for (folder, own, other) in [(&kotlin, &a, &b), (&java, &b, &a)] {
        let received = received(folder);
        let initialize = &received[0];
        assert_eq!(initialize["method"], "initialize");
        assert_eq!(
            initialize["params"]["rootUri"],
            format!("file://{}", folder.display())
        );
        let opened_uris: Vec<&Value> = received
            .iter()
            .filter(|message| message["method"] == "textDocument/didOpen")
            .map(|message| &message["params"]["textDocument"]["uri"])
            .collect();
        assert_eq!(opened_uris, [own]);
        assert!(!opened_uris.contains(&&json!(other)));
        assert!(
            received
                .iter()
                .any(|message| message["id"] == 0 && message["result"].is_null()),
            "{received:?}"
        );
        assert!(!runs(&folder.join("runner")), "a runner was left running");
        let log = log(folder);
        assert!(
            log.contains("started the helper of the Gauge project in this folder"),
            "{log}"
        );
        assert!(log.contains("started gauge daemon --lsp"), "{log}");
    }
    let changes = received(&java)
        .into_iter()
        .filter(|message| message["method"] == "workspace/didChangeWatchedFiles")
        .count();
    assert_eq!(changes, 1);
    assert!(
        received(&kotlin)
            .iter()
            .all(|message| message["method"] != "workspace/didChangeWatchedFiles")
    );
    assert_eq!(opened.entries(), ["java", "kotlin", "specs"]);
}

#[test]
fn a_project_s_helper_gives_the_folding_ranges_of_the_latest_text_itself() {
    let opened = Opened::new();
    let project = opened.project("tests");
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let folding = |id: u64, uri: &str| {
        json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/foldingRange",
               "params": {"textDocument": {"uri": uri}}})
    };
    let spec = opened.uri("tests/specs/a.spec");
    editor.open(&spec, "# A\n* a\n\n## B\n* b\n");
    editor.registration("textDocument/foldingRange");
    editor.send(folding(3, &spec));
    assert_eq!(
        editor.answer(3)["result"],
        json!([{"startLine": 0, "endLine": 1}, {"startLine": 3, "endLine": 4}])
    );

    // A scenario typed and not saved.
    editor.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": spec, "version": 1},
        "contentChanges": [{"text": "# A\n* a\n\n## B\n* b\n\n## C\n* c\n"}]}}),
    );
    editor.send(folding(4, &spec));
    assert_eq!(
        editor.answer(4)["result"],
        json!([{"startLine": 0, "endLine": 1}, {"startLine": 3, "endLine": 4},
               {"startLine": 6, "endLine": 7}])
    );

    let concept = opened.uri("tests/specs/c.cpt");
    editor.open(&concept, "# C\n* c\n");
    editor.send(folding(5, &concept));
    assert_eq!(
        editor.answer(5)["result"],
        json!([{"startLine": 0, "endLine": 1}])
    );
    assert!(editor.leave().success());
    assert!(
        received(&project)
            .iter()
            .all(|message| message["method"] != "textDocument/foldingRange"),
        "the daemon is not asked"
    );
}

#[test]
fn a_manifest_made_while_zed_is_open_starts_the_daemon_with_the_latest_text() {
    let opened = Opened::new();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("specs/a.spec");
    editor.open(&spec, "# A");
    editor.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": spec, "version": 1},
        "contentChanges": [{"text": "# A changed"}]}}),
    );
    editor.definition(3, &spec);
    assert!(cancelled(&editor.answer(3)));
    assert_eq!(opened.entries(), ["specs"]);

    // Made empty, it names no language yet.
    fs::write(opened.root.join("manifest.json"), "").unwrap();
    editor.send(
        json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
                       "params": {"changes": [{"uri": opened.uri("manifest.json"),
                                               "type": 1}]}}),
    );
    editor.definition(6, &spec);
    assert!(cancelled(&editor.answer(6)));
    assert_eq!(opened.entries(), ["manifest.json", "specs"]);

    fs::write(opened.root.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    editor.send(
        json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
                       "params": {"changes": [{"uri": opened.uri("manifest.json"),
                                               "type": 2}]}}),
    );
    editor.registration("textDocument/definition");
    // No document has been spoken of since the project was made.
    editor.send(
        json!({"jsonrpc": "2.0", "id": 5, "method": "workspace/symbol",
                       "params": {"query": ""}}),
    );
    assert_eq!(editor.answer(5)["result"], "answered in opened");
    editor.definition(4, &spec);
    assert_eq!(editor.answer(4)["result"], "answered in opened");
    assert!(editor.leave().success());

    let received = received(&opened.root);
    let open = received
        .iter()
        .find(|message| message["method"] == "textDocument/didOpen")
        .unwrap();
    assert_eq!(open["params"]["textDocument"]["text"], "# A changed");
    assert_eq!(open["params"]["textDocument"]["version"], 1);
    assert!(
        received
            .iter()
            .all(|message| message["method"] != "workspace/didChangeWatchedFiles"),
        "the daemon does not watch manifest.json"
    );
}

#[test]
fn a_project_whose_daemon_cannot_start_has_its_requests_answered() {
    let opened = Opened::new();
    let project = opened.project("broken");
    fs::write(project.join("stops-at-once"), "").unwrap();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("broken/specs/a.spec");
    editor.open(&spec, "# A");
    editor.definition(3, &spec);
    assert!(cancelled(&editor.answer(3)));
    // It is not started again for every document.
    editor.open(&opened.uri("broken/specs/b.spec"), "# B");
    editor.definition(4, &spec);
    assert!(cancelled(&editor.answer(4)));
    assert!(editor.leave().success());
    assert!(log(&project).contains("the daemon stopped before it answered initialize"));
    assert_eq!(
        log(&project)
            .matches("started the helper of the Gauge project in this folder")
            .count(),
        1
    );
}

#[test]
fn a_cancelled_request_reaches_the_project_it_was_sent_to() {
    let opened = Opened::new();
    let java = opened.project("java");
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let b = opened.uri("java/specs/b.spec");
    editor.open(&b, "# B");
    editor.registration("textDocument/definition");
    // The stand-in leaves hover unanswered.
    editor.send(
        json!({"jsonrpc": "2.0", "id": 6, "method": "textDocument/hover",
                       "params": {"textDocument": {"uri": b},
                                  "position": {"line": 0, "character": 0}}}),
    );
    editor.send(json!({"jsonrpc": "2.0", "method": "$/cancelRequest", "params": {"id": 6}}));
    editor.definition(7, &b);
    editor.answer(7);
    assert!(editor.leave().success());
    assert!(
        received(&java)
            .iter()
            .any(|message| message["method"] == "$/cancelRequest" && message["params"]["id"] == 6)
    );
}

#[test]
fn a_project_whose_manifest_changes_has_its_daemon_started_again() {
    let opened = Opened::new();
    let project = opened.project("project");
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("project/specs/a.spec");
    editor.open(&spec, "# A");
    editor.registration("textDocument/definition");
    editor.definition(3, &spec);
    assert_eq!(editor.answer(3)["result"], "answered in project");

    editor.send(
        json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
                       "params": {"changes": [{"uri": opened.uri("project/manifest.json"),
                                               "type": 2}]}}),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while fs::read_to_string(project.join("starts"))
        .unwrap()
        .lines()
        .count()
        < 2
    {
        assert!(
            Instant::now() < deadline,
            "the daemon was not started again"
        );
        thread::sleep(Duration::from_millis(50));
    }
    editor.definition(4, &spec);
    assert_eq!(editor.answer(4)["result"], "answered in project");
    assert!(
        editor
            .unread
            .iter()
            .all(|message| message["params"]["registrations"][0]["method"]
                != "textDocument/definition"),
        "Zed is given the features once"
    );

    // Changed to name no language, it is no Gauge project until it does
    // again.
    let changed = json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
                         "params": {"changes": [{"uri": opened.uri("project/manifest.json"),
                                                 "type": 2}]}});
    fs::write(project.join("manifest.json"), "{}").unwrap();
    editor.send(changed.clone());
    let deadline = Instant::now() + Duration::from_secs(10);
    while log(&project)
        .matches("the helper of this project exited")
        .count()
        < 2
    {
        assert!(Instant::now() < deadline, "the daemon was not stopped");
        thread::sleep(Duration::from_millis(50));
    }
    editor.definition(5, &spec);
    assert!(cancelled(&editor.answer(5)));
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    editor.send(changed);
    editor.definition(6, &spec);
    assert_eq!(editor.answer(6)["result"], "answered in project");

    assert!(editor.leave().success());
    let opens = received(&project)
        .into_iter()
        .filter(|message| message["method"] == "textDocument/didOpen")
        .count();
    assert_eq!(opens, 3, "each daemon is given the open document");
    assert!(log(&project).contains("manifest.json changed; starting the helper again"));
}

#[test]
fn a_project_with_no_gauge_on_path_is_shown_to_zed() {
    let opened = Opened::new();
    fs::remove_file(opened.bin.join("gauge")).unwrap();
    let project = opened.project("kotlin");
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    let shown = editor.wait_for(|message| message["method"] == "window/showMessage");
    assert_eq!(shown["params"]["type"], 1);
    let text = shown["params"]["message"].as_str().unwrap();
    assert!(
        text.starts_with("Could not find executable `gauge` in `PATH`."),
        "{text}"
    );
    editor.definition(2, &spec);
    assert!(cancelled(&editor.answer(2)));
    assert!(editor.leave().success());
    assert!(log(&project).contains("Could not find executable `gauge`"));
}

#[test]
fn each_project_runs_the_gauge_the_settings_name() {
    let opened = Opened::new();
    let gauge = opened.bin.join("gauge-elsewhere");
    fs::rename(opened.bin.join("gauge"), &gauge).unwrap();
    let project = opened.project("kotlin");
    let mut editor = Editor::start_with(&opened, &["--gauge", gauge.to_str().unwrap()], &[]);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    editor.definition(2, &spec);
    assert_eq!(editor.answer(2)["result"], "answered in kotlin");
    assert!(editor.leave().success());
    assert_eq!(
        fs::read_to_string(project.join("starts")).unwrap(),
        "started\n"
    );
}

#[test]
fn each_project_s_daemon_gets_the_plugins_of_the_gauge_home_in_gauge_home() {
    let opened = Opened::new();
    let home = opened.root.parent().unwrap().join("second-home");
    for folder in ["plugins/xml-report/0.5.3", "plugins/java/1.0.1"] {
        fs::create_dir_all(home.join(folder)).unwrap();
    }
    // The stand-in, started as the daemon, first records the plugins of the
    // Gauge home it was given.
    let gauge = opened.bin.join("gauge");
    fs::rename(&gauge, opened.bin.join("fake-gauge")).unwrap();
    fs::write(
        &gauge,
        format!(
            "#!/bin/sh\n[ \"$1\" = daemon ] && ls \"$GAUGE_HOME/plugins\" > plugins\n\
             exec {} \"$@\"\n",
            opened.bin.join("fake-gauge").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
    let project = opened.project("kotlin");
    let mut editor = Editor::start_with(&opened, &[], &[("GAUGE_HOME", &home)]);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    editor.definition(2, &spec);
    assert_eq!(editor.answer(2)["result"], "answered in kotlin");
    assert!(editor.leave().success());
    assert_eq!(
        fs::read_to_string(project.join("plugins")).unwrap(),
        "java\nxml-report\n"
    );
    assert!(
        log(&project).contains(&format!(
            "links the configuration and plugins of {} ",
            home.display()
        )),
        "{}",
        log(&project)
    );
}

#[test]
fn a_gauge_home_the_settings_name_that_does_not_exist_is_shown_to_zed_and_not_made() {
    let opened = Opened::new();
    let missing = opened.root.parent().unwrap().join("missing-home");
    let shell = opened.root.parent().unwrap().join("shell-home");
    fs::create_dir_all(shell.join("plugins/xml-report/0.5.3")).unwrap();
    // The stand-in first makes its home's configuration, as Gauge does when
    // it is missing.
    let gauge = opened.bin.join("gauge");
    fs::rename(&gauge, opened.bin.join("fake-gauge")).unwrap();
    fs::write(
        &gauge,
        format!(
            "#!/bin/sh\nmkdir -p \"$GAUGE_HOME/config\"\nexec {} \"$@\"\n",
            opened.bin.join("fake-gauge").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
    opened.project("kotlin");
    let mut editor = Editor::start_with(
        &opened,
        &[],
        &[
            ("GAUGE_HOME", &missing),
            ("GAUGE_KOTLIN_SHELL_GAUGE_HOME", &shell),
        ],
    );
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    let shown = editor.wait_for(is_shown);
    assert_eq!(shown["params"]["type"], 1);
    let text = shown["params"]["message"].as_str().unwrap();
    assert!(
        text.starts_with(&format!(
            "Cannot use the Gauge home `{}` set as `lsp.gauge.settings.gauge_home`",
            missing.display()
        )),
        "{text}"
    );
    editor.definition(2, &spec);
    assert_eq!(editor.answer(2)["result"], "answered in kotlin");
    assert!(editor.leave().success());
    assert!(!missing.exists());
}

const OLD_GAUGE_TEXT: &str = "Unsupported Gauge version '0.8.5'. This version of the Gauge \
                              for Kotlin extension only works with Gauge version >= 0.9.0.";

fn is_shown(message: &Value) -> bool {
    message["method"] == "window/showMessage"
}

#[test]
fn an_old_gauge_of_a_project_is_shown_to_zed_once_and_runs_all_the_same() {
    let opened = Opened::new();
    let project = opened.project("kotlin");
    fs::write(project.join("version"), "0.8.5").unwrap();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    let shown = editor.wait_for(is_shown);
    assert_eq!(
        shown,
        json!({"jsonrpc": "2.0", "method": "window/showMessage",
               "params": {"type": 1, "message": OLD_GAUGE_TEXT}})
    );
    editor.definition(2, &spec);
    assert_eq!(editor.answer(2)["result"], "answered in kotlin");
    editor.open(&opened.uri("kotlin/specs/b.spec"), "# B");
    editor.definition(3, &spec);
    assert_eq!(editor.answer(3)["result"], "answered in kotlin");
    assert!(editor.leave().success());
    let rest: Vec<Value> = editor.messages.try_iter().collect();
    assert!(!editor.unread.iter().chain(&rest).any(is_shown));
    assert!(log(&project).contains(OLD_GAUGE_TEXT));
}

#[test]
fn an_old_gauge_of_a_project_whose_daemon_stops_at_once_is_shown_to_zed() {
    let opened = Opened::new();
    let project = opened.project("kotlin");
    fs::write(project.join("version"), "0.8.5").unwrap();
    fs::write(project.join("stops-at-once"), "").unwrap();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    let shown = editor.wait_for(is_shown);
    assert_eq!(shown["params"]["message"], OLD_GAUGE_TEXT);
    editor.definition(2, &spec);
    assert!(cancelled(&editor.answer(2)));
    assert!(editor.leave().success());
}

#[test]
fn a_project_whose_daemon_exits_with_an_error_after_printing_a_line_is_shown_to_zed() {
    let opened = Opened::new();
    let project = opened.project("kotlin");
    fs::write(project.join("stops-at-once"), "").unwrap();
    fs::write(project.join("says-on-stderr"), "boom in kotlin\n").unwrap();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    let shown = editor.wait_for(is_shown);
    assert_eq!(shown["params"]["type"], 1);
    let text = shown["params"]["message"].as_str().unwrap();
    assert!(
        text.contains("\nGauge process exited with code 1\n```\nboom in kotlin\n```\n"),
        "{text}"
    );
    editor.definition(2, &spec);
    assert!(cancelled(&editor.answer(2)));
    assert!(editor.leave().success());
}

#[test]
fn a_project_whose_daemon_stops_at_once_printing_nothing_is_shown_to_zed() {
    let opened = Opened::new();
    let project = opened.project("kotlin");
    fs::write(project.join("stops-at-once"), "").unwrap();
    let mut editor = Editor::start(&opened);
    editor.initialize(&opened);
    let spec = opened.uri("kotlin/specs/a.spec");
    editor.open(&spec, "# A");
    let shown = editor.wait_for(is_shown);
    assert_eq!(shown["params"]["type"], 1);
    let text = shown["params"]["message"].as_str().unwrap();
    assert_eq!(
        text,
        format!(
            "Gauge stopped before it started: `gauge daemon --lsp` exited with code 1 in `{}`. \
             Its log, `logs/lsp.log` in that folder, may say why.",
            // As Zed names it, links and all.
            project.display()
        )
    );
    assert!(editor.leave().success());
}
