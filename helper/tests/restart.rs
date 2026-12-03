//! The `lsp` command when the daemon stops: with a stand-in `gauge` on PATH
//! that speaks just enough of the protocol, starts a stand-in runner in its
//! process group, and notes what each of its starts received.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// How long a check waits for what the helper does at once: long enough
/// for a machine loaded with other work, and well under the minute that
/// the stand-in's processes take, so that one nobody stopped is still there
/// when the check gives up.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long the helper gives Gauge to tell its version (`lsp.rs`).
const VERSION_TIME_LIMIT: Duration = Duration::from_secs(5);

/// What the helper logs when it stops a daemon that did not exit after the
/// editor left.
const STOPPED_AFTER_GRACE: &str =
    "the daemon did not exit within a second after the editor left; stopping it";

/// `gauge daemon --lsp`, standing in. Start n writes n to `starts`, the
/// pid of its runner (a sleep) to `runner.<n>` and every message it gets
/// to `received.<n>`. It answers initialize, shutdown and test/ping, lists
/// no concept files, stops
/// its runner and exits on exit or at the end of its input, and exits on
/// test/die without answering, leaving its runner. With a file `stops-at-once` it exits before reading
/// anything, and with `second-stops-at-once` it does so on its second start
/// only; with `lingers`, it stays a minute after its input ends; with
/// `slow-restart`, a start after the first takes a minute before it reads,
/// as Gauge does while its runner starts. Asked for its version, it gives the one in
/// a file `version`, else 1.6.38; with `version-hangs`, it first waits a
/// minute for a child, writing its own pid to `version-pid` and the child's
/// to `version-child`.
/// When it stops at once or on test/die, it first prints the file `says` on
/// its output and `says-on-stderr` on its standard error, and exits with the
/// code in `exit-code`, else 1; with `fails-at-end`, it does the same at the
/// end of its input. On test/fatal it logs an error to the editor and exits
/// with 1, as Gauge does on an error it cannot go on from, and so it does on
/// a document opened or changed with the text PANIC, as Gauge's parser does
/// on some text; on test/log-error it logs one and goes on. With
/// `stops-at-once-again`, every start after the first exits before reading.
const FAKE_GAUGE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then
  if [ -e version-hangs ]; then
    echo $$ > version-pid
    sleep 60 </dev/null >/dev/null 2>&1 &
    echo $! > version-child
    wait
  fi
  printf '{"version":"%s","commitHash":"","plugins":[]}' "$(cat version 2>/dev/null || echo 1.6.38)"
  exit 0
fi
n=$(( $(cat starts 2>/dev/null || echo 0) + 1 ))
echo "$n" > starts
code=$(cat exit-code 2>/dev/null || echo 1)
say() {
  [ -e says ] && cat says
  [ -e says-on-stderr ] && cat says-on-stderr >&2
  return 0
}
[ -e stops-at-once ] && { say; exit "$code"; }
[ -e second-stops-at-once ] && [ "$n" -eq 2 ] && exit 1
[ -e stops-at-once-again ] && [ "$n" -ge 2 ] && exit 1
# Like Gauge's runner, it has none of the daemon's input and output.
sleep 60 </dev/null >/dev/null 2>&1 &
echo $! > "runner.$n"
[ -e slow-restart ] && [ "$n" -ge 2 ] && sleep 60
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
      printf '%s\n' "$body" >> "received.$n"
      id=$(printf '%s' "$body" | sed -n -E 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
      case "$body" in
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{}}}" ;;
        *'"method":"shutdown"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":null}" ;;
        *'"method":"gauge/getImplFiles"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[]}" ;;
        *'"method":"test/ping"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":\"pong from start $n\"}" ;;
        *'"method":"exit"'*) kill "$(cat "runner.$n")"; exit 0 ;;
        *'"method":"test/die"'*) say; exit "$code" ;;
        *'"method":"textDocument/did'*PANIC*|*'"method":"test/fatal"'*)
          answer '{"jsonrpc":"2.0","method":"window/logMessage","params":{"type":1,"message":"An error occurred. Refer lsp.log for more details."}}'
          exit 1 ;;
        *'"method":"test/log-error"'*)
          answer '{"jsonrpc":"2.0","method":"window/logMessage","params":{"type":1,"message":"Unable to publish diagnostics"}}' ;;
      esac ;;
  esac
done
[ -e lingers ] && sleep 60
[ -e fails-at-end ] && { say; kill "$(cat "runner.$n")"; exit "$code"; }
# As Gauge does when its input ends.
kill "$(cat "runner.$n")"
exit 0
"#;

/// A Gauge project's directory with the stand-in `gauge` on the PATH given
/// to the helper.
struct Project {
    _dir: tempfile::TempDir,
    path: PathBuf,
    bin: PathBuf,
}

impl Project {
    fn new() -> Project {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project");
        let bin = dir.path().join("bin");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
        fs::create_dir_all(&bin).unwrap();
        let gauge = bin.join("gauge");
        fs::write(&gauge, FAKE_GAUGE).unwrap();
        fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
        Project {
            _dir: dir,
            path,
            bin,
        }
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.path.join(name)).unwrap_or_default()
    }

    fn starts(&self) -> String {
        self.file("starts").trim().to_string()
    }

    fn received(&self, start: u32) -> Vec<Value> {
        self.file(&format!("received.{start}"))
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn runner(&self, start: u32) -> String {
        self.file(&format!("runner.{start}")).trim().to_string()
    }

    fn log(&self) -> String {
        self.file("logs/gauge-kotlin-helper.log")
    }
}

/// The editor's side of a running helper.
struct Editor {
    helper: Child,
    input: Option<ChildStdin>,
    messages: Receiver<Value>,
}

impl Editor {
    fn start(project: &Project) -> Editor {
        let mut helper = Command::new(HELPER)
            .arg("lsp")
            .current_dir(&project.path)
            .env("PATH", format!("{}:/usr/bin:/bin", project.bin.display()))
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
        }
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        let input = self.input.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        input.flush().unwrap();
    }

    /// The next message from the helper.
    fn receive(&self) -> Value {
        self.messages
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| panic!("no message from the helper within {PATIENCE:?}"))
    }

    /// The answer with this id, passing over the messages before it.
    fn answer(&self, id: Value) -> Value {
        loop {
            let message = self.receive();
            if message["id"] == id && message.get("method").is_none() {
                return message;
            }
        }
    }

    fn initialize(&mut self) {
        self.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                         "params": {"rootUri": "file:///project"}}));
        assert!(self.answer(json!(0))["result"]["capabilities"].is_object());
        self.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    }

    fn close(&mut self) {
        self.input = None;
    }

    fn exit_status(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.helper.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "the helper did not exit within {PATIENCE:?}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Editor {
    /// Leaves as Zed does when it quits, so that the helper stops what it
    /// started; kills it if it is still running after five seconds.
    fn drop(&mut self) {
        self.close();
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

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Whether a process with this id still runs two seconds from now.
fn running(pid: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if !alive(pid) {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Whether a process with this id has gone, or goes within [`PATIENCE`]
/// (an exited one goes at once: whatever the helper leaves behind is
/// adopted and reaped by launchd).
fn gone(pid: &str) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while alive(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn did_open(uri: &str, version: u32, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument":
        {"uri": uri, "languageId": "gauge", "version": version, "text": text}}})
}

#[test]
fn a_daemon_that_stops_is_started_again_where_the_editor_left_it() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(did_open("file:///project/a.spec", 0, "# A"));
    editor.send(did_open("file:///project/b.spec", 0, "# B"));
    editor.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": "file:///project/a.spec", "version": 3},
        "contentChanges": [{"text": "# A ✓ changed"}]}}),
    );
    editor.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {
        "textDocument": {"uri": "file:///project/b.spec"}}}),
    );

    // The daemon stops while it owes an answer.
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/die"}));
    let answer = editor.answer(json!(1));
    assert_eq!(answer["error"]["code"], json!(-32802), "{answer}");

    // The next request is answered by the daemon started again, which got
    // the editor's initialize under the helper's id (and its answer went to
    // no one), initialized, and the open document as it is now.
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/ping"}));
    assert_eq!(
        editor.answer(json!(2))["result"],
        json!("pong from start 2")
    );
    assert_eq!(project.starts(), "2");
    let received: Vec<_> = project
        .received(2)
        .into_iter()
        .map(|m| (m["method"].clone(), m["id"].clone(), m["params"].clone()))
        .collect();
    assert_eq!(
        received,
        [
            (
                json!("initialize"),
                json!("gauge-kotlin-helper:initialize"),
                json!({"rootUri": "file:///project"})
            ),
            (json!("initialized"), Value::Null, json!({})),
            (
                json!("textDocument/didOpen"),
                Value::Null,
                json!({"textDocument": {"uri": "file:///project/a.spec", "languageId": "gauge",
                       "version": 3, "text": "# A ✓ changed"}})
            ),
            (json!("test/ping"), json!(2), Value::Null),
        ]
    );
    // The runner the first daemon left is gone; the second one's runs.
    assert!(gone(&project.runner(1)));
    assert!(running(&project.runner(2)));

    // Asked to stop, the daemon is not started again.
    editor.send(json!({"jsonrpc": "2.0", "id": 3, "method": "shutdown"}));
    assert_eq!(editor.answer(json!(3))["result"], Value::Null);
    editor.send(json!({"jsonrpc": "2.0", "method": "exit"}));
    assert!(editor.exit_status().success());
    assert_eq!(project.starts(), "2");
    assert!(gone(&project.runner(2)));

    let log = project.log();
    assert!(log.contains("starting it again"), "{log}");
    assert!(
        log.contains(
            r#"gauge -> helper {"jsonrpc":"2.0","id":"gauge-kotlin-helper:initialize","result""#
        ),
        "{log}"
    );
    assert!(
        log.contains(
            r#"gauge -> zed {"jsonrpc":"2.0","id":2,"result":"pong from start 2"} (answered in "#
        ),
        "{log}"
    );
}

#[test]
fn a_daemon_started_again_that_stops_before_it_answered_is_started_again() {
    let project = Project::new();
    fs::write(project.path.join("second-stops-at-once"), "").unwrap();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/die"}));
    assert_eq!(editor.answer(json!(1))["error"]["code"], json!(-32802));
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/ping"}));
    assert_eq!(
        editor.answer(json!(2))["result"],
        json!("pong from start 3")
    );
    assert_eq!(project.starts(), "3");
}

#[test]
fn a_first_daemon_that_stops_before_it_answered_initialize_is_not_started_again() {
    let project = Project::new();
    fs::write(project.path.join("stops-at-once"), "").unwrap();
    let mut editor = Editor::start(&project);
    editor.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
    assert!(!editor.exit_status().success());
    assert_eq!(project.starts(), "1");
    assert!(
        project.log().contains("it is not started again"),
        "{}",
        project.log()
    );
}

#[test]
fn a_daemon_that_keeps_stopping_as_it_is_started_again_is_given_up() {
    let project = Project::new();
    fs::write(project.path.join("stops-at-once-again"), "").unwrap();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/die"}));
    assert!(!editor.exit_status().success());
    // The first, and the five started again within the limit.
    assert_eq!(project.starts(), "6");
    assert!(
        project.log().contains("it is not started again"),
        "{}",
        project.log()
    );
}

#[test]
fn a_daemon_that_stays_after_the_editor_left_is_stopped_with_its_runner() {
    let project = Project::new();
    fs::write(project.path.join("lingers"), "").unwrap();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.close();
    editor.exit_status();
    assert!(
        project.log().contains(STOPPED_AFTER_GRACE),
        "{}",
        project.log()
    );
    assert!(gone(&project.runner(1)));
    assert_eq!(project.starts(), "1");
}

#[test]
fn a_daemon_that_exits_when_the_editor_left_is_not_started_again() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.close();
    assert!(editor.exit_status().success());
    assert!(gone(&project.runner(1)));
    assert_eq!(project.starts(), "1");
}

#[test]
fn the_editor_leaving_while_the_daemon_is_started_again_stops_it_within_the_grace() {
    let project = Project::new();
    fs::write(project.path.join("slow-restart"), "").unwrap();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/die"}));
    assert_eq!(editor.answer(json!(1))["error"]["code"], json!(-32802));
    while project.runner(2).is_empty() {
        thread::sleep(Duration::from_millis(20));
    }
    editor.close();
    editor.exit_status();
    assert!(
        project.log().contains(STOPPED_AFTER_GRACE),
        "{}",
        project.log()
    );
    assert!(gone(&project.runner(2)));
    assert_eq!(project.starts(), "2");
}

#[test]
fn a_gauge_gone_when_the_daemon_stops_is_shown_to_the_editor() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    fs::remove_file(project.bin.join("gauge")).unwrap();
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/die"}));
    let shown = loop {
        let message = editor.receive();
        if message["method"] == "window/showMessage" {
            break message;
        }
    };
    assert_eq!(shown["params"]["type"], 1);
    let text = shown["params"]["message"].as_str().unwrap();
    assert!(
        text.starts_with("Could not find executable `gauge` in `PATH`."),
        "{text}"
    );
    assert!(!editor.exit_status().success());
    assert_eq!(project.starts(), "1");
}

const OLD_GAUGE_TEXT: &str = "Unsupported Gauge version '0.8.5'. This version of the Gauge \
                              for Kotlin extension only works with Gauge version >= 0.9.0.";

fn is_shown(message: &Value) -> bool {
    message["method"] == "window/showMessage"
}

/// The messages from the helper up to and with the answer with this id.
fn until_answer(editor: &Editor, id: Value) -> Vec<Value> {
    let mut messages = Vec::new();
    loop {
        let message = editor.receive();
        let done = message["id"] == id && message.get("method").is_none();
        messages.push(message);
        if done {
            return messages;
        }
    }
}

#[test]
fn a_supported_gauge_is_not_shown_to_the_editor() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
    // The daemon's answer is the first thing the editor gets.
    assert_eq!(editor.receive()["id"], 0);
    assert!(
        project
            .log()
            .contains("gauge --version --machine-readable: Gauge 1.6.38"),
        "{}",
        project.log()
    );
}

#[test]
fn an_old_gauge_is_shown_to_the_editor_once_and_runs_all_the_same() {
    let project = Project::new();
    fs::write(project.path.join("version"), "0.8.5").unwrap();
    let mut editor = Editor::start(&project);
    editor.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
    let mut messages = until_answer(&editor, json!(0));
    let shown: Vec<_> = messages.iter().filter(|m| is_shown(m)).collect();
    assert_eq!(
        shown,
        [&json!({"jsonrpc": "2.0", "method": "window/showMessage",
                 "params": {"type": 1, "message": OLD_GAUGE_TEXT}})]
    );
    editor.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/ping"}));
    messages.extend(until_answer(&editor, json!(1)));
    assert_eq!(messages.last().unwrap()["result"], "pong from start 1");

    // Not shown again when the daemon is started again.
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/die"}));
    messages.extend(until_answer(&editor, json!(2)));
    editor.send(json!({"jsonrpc": "2.0", "id": 3, "method": "test/ping"}));
    messages.extend(until_answer(&editor, json!(3)));
    assert_eq!(messages.last().unwrap()["result"], "pong from start 2");
    editor.send(json!({"jsonrpc": "2.0", "id": 4, "method": "shutdown"}));
    messages.extend(until_answer(&editor, json!(4)));
    editor.send(json!({"jsonrpc": "2.0", "method": "exit"}));
    assert!(editor.exit_status().success());
    messages.extend(editor.messages.try_iter());
    assert_eq!(messages.iter().filter(|m| is_shown(m)).count(), 1);

    let log = project.log();
    assert!(
        log.contains("gauge --version --machine-readable: Gauge 0.8.5"),
        "{log}"
    );
    assert!(log.contains(OLD_GAUGE_TEXT), "{log}");
}

#[test]
fn an_old_gauge_whose_daemon_stops_at_once_is_shown_to_the_editor() {
    let project = Project::new();
    fs::write(project.path.join("version"), "0.8.5").unwrap();
    fs::write(project.path.join("stops-at-once"), "").unwrap();
    let mut editor = Editor::start(&project);
    editor.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
    assert!(!editor.exit_status().success());
    let messages: Vec<_> = editor.messages.iter().collect();
    assert_eq!(
        messages,
        [
            json!({"jsonrpc": "2.0", "method": "window/showMessage",
                   "params": {"type": 1, "message": OLD_GAUGE_TEXT}}),
            stopped_before_it_started(&project, 1),
        ]
    );
}

/// What the helper shows when its first daemon, run as `gauge` on PATH,
/// stopped with `code` before it answered initialize and printed nothing.
fn stopped_before_it_started(project: &Project, code: i32) -> Value {
    let folder = project.path.canonicalize().unwrap();
    let text = format!(
        "Gauge stopped before it started: `gauge daemon --lsp` exited with code {code} in `{}`. \
         Its log, `logs/lsp.log` in that folder, may say why.",
        folder.display()
    );
    json!({"jsonrpc": "2.0", "method": "window/showMessage",
           "params": {"type": 1, "message": text}})
}

/// The report of a daemon that exited with `code` after printing `printed`,
/// as the helper shows it to an editor that gave no name.
fn exit_report(code: i32, printed: &str) -> Value {
    let text = format!(
        "Exception occurred in Gauge executable. Please report an issue to \
         https://github.com/getgauge/gauge/issues with following details:\n\
         \n\
         Gauge process exited with code {code}\n\
         ```\n\
         {printed}\n\
         ```\n\
         * Plugin version: Gauge for Kotlin {}\n\
         * Gauge version: 1.6.38",
        env!("CARGO_PKG_VERSION")
    );
    json!({"jsonrpc": "2.0", "method": "window/showMessage",
           "params": {"type": 1, "message": text}})
}

/// Sends initialize to a helper whose first daemon stops at once, and gives
/// every message the helper wrote before it exited, which it must.
fn first_daemon_stops(project: &Project) -> Vec<Value> {
    fs::write(project.path.join("stops-at-once"), "").unwrap();
    let mut editor = Editor::start(project);
    editor.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
    assert!(!editor.exit_status().success());
    editor.close();
    editor.messages.iter().collect()
}

#[test]
fn a_first_daemon_that_exits_with_an_error_after_printing_a_line_is_reported() {
    let project = Project::new();
    fs::write(project.path.join("says-on-stderr"), "boom: no runner\n").unwrap();
    assert_eq!(
        first_daemon_stops(&project),
        [exit_report(1, "boom: no runner")]
    );
    assert_eq!(project.starts(), "1");
    let log = project.log();
    assert!(
        log.contains(r#"the daemon exited with an error; the editor is shown "Exception occurred"#),
        "{log}"
    );
}

#[test]
fn text_printed_on_the_daemon_s_output_is_reported_too() {
    let project = Project::new();
    fs::write(project.path.join("says"), "on the output\nand more\n").unwrap();
    fs::write(project.path.join("says-on-stderr"), "on stderr\n").unwrap();
    fs::write(project.path.join("exit-code"), "3").unwrap();
    let shown = first_daemon_stops(&project);
    assert_eq!(shown.len(), 1, "{shown:?}");
    let text = shown[0]["params"]["message"].as_str().unwrap();
    for line in [
        "on the output",
        "and more",
        "on stderr",
        "exited with code 3",
    ] {
        assert!(text.contains(line), "{text}");
    }
}

#[test]
fn a_first_daemon_that_exits_with_an_error_and_prints_nothing_is_told_to_have_stopped() {
    let project = Project::new();
    assert_eq!(
        first_daemon_stops(&project),
        [stopped_before_it_started(&project, 1)]
    );
}

#[test]
fn a_first_daemon_that_exits_without_an_error_is_told_to_have_stopped() {
    let project = Project::new();
    fs::write(project.path.join("says-on-stderr"), "bye\n").unwrap();
    fs::write(project.path.join("exit-code"), "0").unwrap();
    assert_eq!(
        first_daemon_stops(&project),
        [stopped_before_it_started(&project, 0)]
    );
}

#[test]
fn a_daemon_that_exits_with_an_error_while_in_use_is_reported_and_started_again() {
    let project = Project::new();
    fs::write(project.path.join("says-on-stderr"), "panic: lost\n").unwrap();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/die"}));
    let messages = until_answer(&editor, json!(1));
    let shown: Vec<_> = messages.iter().filter(|m| is_shown(m)).collect();
    assert_eq!(shown, [&exit_report(1, "panic: lost")]);
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/ping"}));
    assert_eq!(editor.answer(json!(2))["result"], "pong from start 2");
}

/// Waits until the helper's log says that it waits for a change of a
/// document before it starts the daemon again.
fn waits_for_a_change(project: &Project) {
    let deadline = Instant::now() + PATIENCE;
    while !project
        .log()
        .contains("it is started again when the editor changes one")
    {
        assert!(Instant::now() < deadline, "{}", project.log());
        thread::sleep(Duration::from_millis(20));
    }
}

fn changed(version: u32, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": "file:///project/a.cpt", "version": version},
        "contentChanges": [{"text": text}]}})
}

const LOGGED: &str = "An error occurred. Refer lsp.log for more details.";

#[test]
fn a_daemon_that_stops_again_on_the_same_documents_waits_for_a_change_and_is_reported_once() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(did_open("file:///project/a.cpt", 1, "# C"));
    editor.send(changed(2, "# C\n* second < PANIC"));
    waits_for_a_change(&project);
    // The first daemon and the one started again at once, which stopped on
    // the same text.
    assert_eq!(project.starts(), "2");
    // Meanwhile requests are answered, and no daemon is started.
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/ping"}));
    let mut messages = until_answer(&editor, json!(1));
    assert_eq!(messages.last().unwrap()["error"]["code"], json!(-32802));
    thread::sleep(Duration::from_millis(500));
    assert_eq!(project.starts(), "2");
    // A change starts the daemon with it.
    editor.send(changed(3, "# C\n* second <done>"));
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/ping"}));
    messages.extend(until_answer(&editor, json!(2)));
    assert_eq!(messages.last().unwrap()["result"], "pong from start 3");
    assert_eq!(
        messages.iter().filter(|m| is_shown(m)).collect::<Vec<_>>(),
        [&exit_report(1, LOGGED)]
    );
}

#[test]
fn typing_through_a_daemon_that_stops_on_the_text_brings_it_back_once_the_text_is_fixed() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(did_open("file:///project/a.cpt", 1, "# C"));
    let mut text = "# C\n* second < PANIC".to_string();
    for version in 2..14 {
        text.push('x');
        editor.send(changed(version, &text));
        thread::sleep(Duration::from_millis(40));
    }
    editor.send(changed(14, "# C\n* second <x>"));
    // More starts than the limit counts, none of them on the helper's own
    // account alone.
    thread::sleep(Duration::from_millis(500));
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/ping"}));
    let messages = until_answer(&editor, json!(1));
    let answer = &messages.last().unwrap()["result"];
    assert_eq!(
        answer,
        &json!(format!("pong from start {}", project.starts()))
    );
    assert_eq!(
        messages.iter().filter(|m| is_shown(m)).count(),
        1,
        "{messages:?}"
    );
    assert!(
        !project.log().contains("it is not started again"),
        "{}",
        project.log()
    );
}

#[test]
fn a_daemon_that_ran_a_while_is_reported_again_when_it_stops_alike() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(did_open("file:///project/a.cpt", 1, "# C"));
    editor.send(changed(2, "PANIC"));
    waits_for_a_change(&project);
    editor.send(changed(3, "fine"));
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/ping"}));
    let mut messages = until_answer(&editor, json!(1));
    assert_eq!(messages.last().unwrap()["result"], "pong from start 3");
    // The daemon has come back.
    thread::sleep(Duration::from_secs(10));
    editor.send(changed(4, "PANIC again"));
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/ping"}));
    messages.extend(until_answer(&editor, json!(2)));
    assert_eq!(
        messages.iter().filter(|m| is_shown(m)).count(),
        2,
        "{messages:?}"
    );
}

#[test]
fn the_error_a_daemon_logged_last_before_it_exited_is_reported() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/fatal"}));
    let messages = until_answer(&editor, json!(1));
    let shown: Vec<_> = messages.iter().filter(|m| is_shown(m)).collect();
    assert_eq!(
        shown,
        [&exit_report(
            1,
            "An error occurred. Refer lsp.log for more details."
        )]
    );
}

#[test]
fn an_error_a_daemon_logged_before_other_messages_is_not_reported() {
    let project = Project::new();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.send(json!({"jsonrpc": "2.0", "method": "test/log-error"}));
    editor.send(json!({"jsonrpc": "2.0", "id": 1, "method": "test/ping"}));
    assert_eq!(editor.answer(json!(1))["result"], "pong from start 1");
    editor.send(json!({"jsonrpc": "2.0", "id": 2, "method": "test/die"}));
    let messages = until_answer(&editor, json!(2));
    assert_eq!(messages.iter().filter(|m| is_shown(m)).count(), 0);
}

#[test]
fn a_daemon_that_exits_with_an_error_when_the_editor_left_is_not_reported() {
    let project = Project::new();
    fs::write(project.path.join("fails-at-end"), "").unwrap();
    fs::write(project.path.join("says-on-stderr"), "interrupted\n").unwrap();
    let mut editor = Editor::start(&project);
    editor.initialize();
    editor.close();
    assert!(!editor.exit_status().success());
    let messages: Vec<_> = editor.messages.iter().collect();
    assert_eq!(messages.iter().filter(|m| is_shown(m)).count(), 0);
    assert_eq!(project.starts(), "1");
}

/// Waits until the stand-in, asked for its version, has started its child
/// and written both pids.
fn version_hangs(project: &Project) -> (String, String) {
    let deadline = Instant::now() + PATIENCE;
    while project.file("version-child").trim().is_empty() {
        assert!(
            Instant::now() < deadline,
            "gauge was not asked for its version"
        );
        thread::sleep(Duration::from_millis(20));
    }
    (
        project.file("version-pid").trim().to_string(),
        project.file("version-child").trim().to_string(),
    )
}

#[test]
fn the_editor_leaving_while_gauge_does_not_tell_its_version_ends_the_helper_and_the_question() {
    for asked in [false, true] {
        let project = Project::new();
        fs::write(project.path.join("version-hangs"), "").unwrap();
        // The helper's time limit for the version starts after this.
        let started = Instant::now();
        let mut editor = Editor::start(&project);
        if asked {
            editor.send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}}));
        }
        let (gauge, child) = version_hangs(&project);
        editor.close();
        assert!(!editor.exit_status().success());
        // It ended before the version's time limit could.
        assert!(
            started.elapsed() < VERSION_TIME_LIMIT,
            "{:?}",
            started.elapsed()
        );
        assert!(gone(&gauge));
        assert!(gone(&child));
        assert_eq!(project.starts(), "", "no daemon was started");
    }
}

#[test]
fn a_gauge_that_does_not_tell_its_version_in_time_is_stopped_and_the_daemon_started() {
    let project = Project::new();
    fs::write(project.path.join("version-hangs"), "").unwrap();
    let mut editor = Editor::start(&project);
    let asked = Instant::now();
    editor.initialize();
    assert!(
        asked.elapsed() >= VERSION_TIME_LIMIT,
        "{:?}",
        asked.elapsed()
    );
    let (gauge, child) = version_hangs(&project);
    assert!(gone(&gauge));
    assert!(gone(&child));
    assert_eq!(project.starts(), "1");
    let log = project.log();
    assert!(
        log.contains(
            "gauge --version --machine-readable gave no version: it did not answer within 5 s \
             and was stopped"
        ),
        "{log}"
    );
}
