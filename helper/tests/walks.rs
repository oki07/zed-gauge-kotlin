//! The requests that have Gauge walk the project for its concept files: a
//! listing of them (`gauge/getImplFiles` with `concept`) and a rename.
//! Gauge 1.6 notes the folders such a walk skips in a map it does not lock,
//! and handles each request on a goroutine of its own, as it validates the
//! project on one after each document's notice, so two walks at once can
//! stop it ("concurrent map writes"). The daemon here is played by the
//! check itself, through two named pipes that a stand-in `gauge` connects
//! the helper to: it holds its answer to each such request for a while and
//! notes any other that arrives meanwhile, and it validates as Gauge does
//! after each notice of a document, walking the project and publishing
//! diagnostics at the end.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// How long a check waits for what the helper does at once.
const PATIENCE: Duration = Duration::from_secs(20);

/// How long the daemon holds its answer to a request that walks.
const HOLD: Duration = Duration::from_millis(300);

/// How long one of the daemon's validations takes.
const RUN: Duration = Duration::from_millis(150);

/// `gauge`, standing in: tells a supported version, and as the daemon
/// passes what it gets to the pipe `daemon.in` and says what comes on the
/// pipe `daemon.out`, both in the project's folder, where the helper runs
/// it.
const GAUGE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then
  printf '{"version":"1.6.38","commitHash":"","plugins":[]}'
  exit 0
fi
cat daemon.out &
exec cat > daemon.in
"#;

/// Gauge's answer to a code action on a step with no implementation.
const STUB: &str = "\n\t@Step(\"Remember\")\n\tfun remember() {\n\t\tthrow UnsupportedOperationException(\"Provide custom implementation\")\n\t}";

fn frame(message: &Value) -> Vec<u8> {
    let body = message.to_string();
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

fn read_frame(input: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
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
    input.read_exact(&mut body).ok()?;
    Some(serde_json::from_slice(&body).unwrap())
}

/// Whether the daemon walks the project for its concept files on `message`.
fn walks(message: &Value) -> bool {
    message.get("id").is_some()
        && (message["method"] == "textDocument/rename"
            || (message["method"] == "gauge/getImplFiles" && message["params"]["concept"] == true))
}

/// What the daemon here saw.
#[derive(Default)]
struct Seen {
    /// Each request that walks, as it arrived, with the ids of the others
    /// that were in flight then.
    walks: Vec<(Value, Vec<Value>)>,
    /// The method of every message, in order.
    methods: Vec<String>,
    /// How many validations ended.
    validations: usize,
}

impl Seen {
    fn overlaps(&self) -> Vec<String> {
        self.walks
            .iter()
            .filter(|(_, during)| !during.is_empty())
            .map(|(message, during)| {
                format!("{} arrived while {during:?} walked", message["method"])
            })
            .collect()
    }

    fn count(&self, method: &str) -> usize {
        self.walks
            .iter()
            .filter(|(message, _)| message["method"] == method)
            .count()
    }

    fn position(&self, method: &str) -> Option<usize> {
        self.methods.iter().position(|seen| seen == method)
    }
}

/// Plays the daemon until the helper closes its input: answers at once,
/// except for a request that walks, whose answer it holds for [`HOLD`].
/// It lists `listed` as the project's concept files. After each notice of a
/// document it validates as Gauge does, one validation at a time with one
/// more waiting, for [`RUN`] (or for good, when `run` is `None`), and at the
/// end publishes an empty list of diagnostics for each of `validated`. With
/// `pause`, its second validation publishes the first of them, then waits
/// for that many more notices before it publishes the rest: notices that
/// come while Gauge publishes, which still holds its validation's lock. A
/// request that walks while a validation runs, and a notice while a request
/// that walks is held, are noted.
fn play_daemon(
    project: &Path,
    listed: Vec<String>,
    validated: Vec<String>,
    run: Option<Duration>,
    pause: Option<usize>,
) -> thread::JoinHandle<Seen> {
    let input = project.join("daemon.in");
    let output = project.join("daemon.out");
    let steps = project.join("src/Steps.kt").display().to_string();
    thread::spawn(move || {
        let (messages, received) = mpsc::channel();
        thread::spawn(move || {
            let mut input = BufReader::new(File::open(input).unwrap());
            while let Some(message) = read_frame(&mut input) {
                if messages.send(message).is_err() {
                    return;
                }
            }
        });
        let mut output = OpenOptions::new().write(true).open(output).unwrap();
        let mut seen = Seen::default();
        // Answers held, with when each is due.
        let mut held: Vec<(Instant, Value)> = Vec::new();
        // When the validation running ends, and whether one waits.
        let mut running: Option<Instant> = None;
        let mut waiting = false;
        // While the paused validation publishes: the notices it still
        // waits for.
        let mut paused: Option<usize> = None;
        let far = || Instant::now() + PATIENCE * 100;
        loop {
            let wait = held
                .iter()
                .map(|(due, _)| *due)
                .chain(running)
                .map(|due| due.saturating_duration_since(Instant::now()))
                .min()
                .unwrap_or(PATIENCE);
            match received.recv_timeout(wait) {
                Ok(message) => {
                    seen.methods
                        .push(message["method"].as_str().unwrap_or("").to_string());
                    let id = message.get("id").cloned().unwrap_or(Value::Null);
                    let answer =
                        |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
                    if walks(&message) {
                        let mut during: Vec<Value> = held
                            .iter()
                            .map(|(_, answer)| answer["id"].clone())
                            .collect();
                        if running.is_some() {
                            during.push(json!("a validation"));
                        }
                        seen.walks.push((message.clone(), during));
                        let result = if message["method"] == "gauge/getImplFiles" {
                            json!(listed)
                        } else {
                            json!({"changes": {}})
                        };
                        held.push((Instant::now() + HOLD, answer(result)));
                        continue;
                    }
                    if validated_after(&message) {
                        let during: Vec<Value> = held
                            .iter()
                            .map(|(_, answer)| answer["id"].clone())
                            .collect();
                        if !during.is_empty() {
                            seen.walks.push((message.clone(), during));
                        }
                        if running.is_none() {
                            running = Some(run.map_or_else(far, |run| Instant::now() + run));
                        } else {
                            waiting = true;
                        }
                        if let Some(left) = paused.as_mut() {
                            *left = left.saturating_sub(1);
                        }
                    }
                    let result = match message["method"].as_str() {
                        Some("initialize") => json!({"capabilities": {"codeActionProvider": true,
                                                                       "renameProvider": true}}),
                        Some("gauge/getImplFiles") => json!([steps]),
                        Some("textDocument/codeAction") => json!([
                            {"title": "Create step implementation", "command": "gauge.generate.step",
                             "arguments": [STUB]},
                            {"title": "Create concept", "command": "gauge.generate.concept",
                             "arguments": [{"conceptName": "# Remember\n* ", "conceptFile": "",
                                            "dir": ""}]},
                        ]),
                        _ => Value::Null,
                    };
                    if message.get("id").is_some() && message.get("method").is_some() {
                        output.write_all(&frame(&answer(result))).unwrap();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return seen,
            }
            let now = Instant::now();
            let (due, later) = held.into_iter().partition(|(due, _)| *due <= now);
            held = later;
            for (_, answer) in due {
                output.write_all(&frame(&answer)).unwrap();
            }
            let mut publish = |files: &[String]| {
                for file in files {
                    let notice = json!({"jsonrpc": "2.0",
                        "method": "textDocument/publishDiagnostics",
                        "params": {"uri": format!("file://{file}"), "diagnostics": []}});
                    output.write_all(&frame(&notice)).unwrap();
                }
            };
            let ended = if paused == Some(0) {
                paused = None;
                publish(&validated[1..]);
                true
            } else if paused.is_none() && running.is_some_and(|end| end <= now) {
                if seen.validations == 1
                    && let Some(notices) = pause
                {
                    publish(&validated[..1]);
                    paused = Some(notices);
                    running = Some(far());
                    false
                } else {
                    publish(&validated);
                    true
                }
            } else {
                false
            };
            if ended {
                seen.validations += 1;
                running =
                    std::mem::take(&mut waiting).then(|| run.map_or_else(far, |run| now + run));
            }
        }
    })
}

/// Whether Gauge validates the project after `message`.
fn validated_after(message: &Value) -> bool {
    message.get("id").is_none()
        && [
            "initialized",
            "textDocument/didOpen",
            "textDocument/didChange",
            "textDocument/didClose",
            "workspace/didChangeWatchedFiles",
        ]
        .contains(&message["method"].as_str().unwrap_or(""))
}

/// A Gauge project whose `gauge` is the stand-in, with its pipes.
fn project(dir: &Path) -> (PathBuf, PathBuf) {
    let project = dir.join("project");
    let bin = dir.join("bin");
    fs::create_dir_all(project.join("specs")).unwrap();
    fs::create_dir_all(&bin).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    for pipe in ["daemon.in", "daemon.out"] {
        assert!(
            Command::new("mkfifo")
                .arg(project.join(pipe))
                .status()
                .unwrap()
                .success()
        );
    }
    let gauge = bin.join("gauge");
    fs::write(&gauge, GAUGE).unwrap();
    fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
    (project, bin)
}

/// The editor's side of the helper.
struct Editor {
    helper: Child,
    input: Option<ChildStdin>,
    messages: Receiver<Value>,
    /// Answers that came before they were looked for, by id.
    answered: HashMap<i64, Value>,
}

impl Editor {
    fn start(project: &Path, bin: &Path) -> Editor {
        let mut helper = Command::new(HELPER)
            .arg("lsp")
            .current_dir(project)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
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
            answered: HashMap::new(),
        }
    }

    /// Sends `messages` in one write, as Zed sends requests a millisecond
    /// apart.
    fn send(&mut self, messages: &[Value]) {
        let bytes: Vec<u8> = messages.iter().flat_map(frame).collect();
        let input = self.input.as_mut().unwrap();
        input.write_all(&bytes).unwrap();
        input.flush().unwrap();
    }

    /// The next message, keeping it when it answers a request.
    fn next(&mut self, deadline: Instant, waiting_for: &str) -> Value {
        let wait = deadline.saturating_duration_since(Instant::now());
        let message = self
            .messages
            .recv_timeout(wait)
            .unwrap_or_else(|_| panic!("no {waiting_for} within {PATIENCE:?}"));
        if message.get("method").is_none()
            && let Some(id) = message["id"].as_i64()
        {
            self.answered.insert(id, message.clone());
        }
        message
    }

    /// The answers with these ids, keeping the others that come first.
    fn answers(&mut self, ids: &[i64]) -> Vec<Value> {
        let deadline = Instant::now() + PATIENCE;
        while !ids.iter().all(|id| self.answered.contains_key(id)) {
            self.next(deadline, &format!("answer to all of {ids:?}"));
        }
        ids.iter()
            .map(|id| self.answered.remove(id).unwrap())
            .collect()
    }

    /// Waits for the daemon's diagnostics of `file`.
    fn published(&mut self, file: &str) {
        let deadline = Instant::now() + PATIENCE;
        let uri = format!("file://{file}");
        while self.next(deadline, &format!("diagnostics of {file}"))["params"]["uri"] != uri {}
    }

    fn leave(mut self) {
        self.input = None;
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.helper.try_wait() {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.helper.kill();
        panic!("the helper did not exit within {PATIENCE:?} after the editor left");
    }
}

fn code_action(id: i64, character: u32) -> Value {
    let at = json!({"line": 3, "character": character});
    json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/codeAction", "params": {
        "textDocument": {"uri": "file:///project/specs/a.spec"},
        "range": {"start": at, "end": at},
        "context": {"diagnostics": [{"range": {"start": {"line": 3, "character": 0},
                                               "end": {"line": 3, "character": 10}},
                                     "severity": 1, "code": STUB,
                                     "message": "Step implementation not found"}]}}})
}

fn rename(id: i64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/rename", "params": {
        "textDocument": {"uri": "file:///project/specs/a.spec"},
        "position": {"line": 2, "character": 4}, "newName": "Recall"}})
}

fn reported(file: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles", "params": {
        "changes": [{"uri": format!("file://{file}"), "type": 2}]}})
}

/// The concept files a code action answer offers to create the concept in.
fn offered(answer: &Value) -> Vec<String> {
    answer["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|action| action["command"]["arguments"][0]["conceptFile"].as_str())
        .filter(|file| !file.is_empty())
        .map(str::to_string)
        .collect()
}

#[test]
fn no_two_walks_and_the_concept_files_listed_once_then_taken_from_gauge_s_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let (project, bin) = project(dir.path());
    let a = project.join("specs/a.cpt").display().to_string();
    let b = project.join("specs/b.cpt").display().to_string();
    fs::write(&a, "# A\n").unwrap();
    let daemon = play_daemon(
        &project,
        vec![a.clone()],
        vec![a.clone(), b.clone()],
        Some(RUN),
        None,
    );
    let mut editor = Editor::start(&project, &bin);
    // What each code action offered to create the concept in, by its id.
    let mut offers = Vec::new();

    editor.send(&[json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}})]);
    editor.answers(&[0]);
    // A rename and two code actions, as Zed sends two a millisecond apart
    // as the caret moves, come with `initialized`.
    editor.send(&[
        json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        rename(1),
        code_action(2, 0),
        code_action(3, 10),
    ]);
    for answer in editor.answers(&[1, 2, 3]).iter().skip(1) {
        offers.push((answer["id"].clone(), offered(answer)));
    }

    // A concept file made: Gauge validates, and so publishes diagnostics
    // for it. The code actions and the rename that follow at once ask no
    // listing.
    fs::write(&b, "# B\n").unwrap();
    editor.send(&[reported(&b)]);
    editor.published(&b);
    editor.send(&[code_action(4, 0), code_action(5, 10), rename(6)]);
    for answer in editor.answers(&[4, 5, 6]).iter().take(2) {
        offers.push((answer["id"].clone(), offered(answer)));
    }

    // A concept file deleted is offered no more.
    fs::remove_file(&b).unwrap();
    editor.send(&[code_action(7, 0)]);
    let answer = &editor.answers(&[7])[0];
    offers.push((answer["id"].clone(), offered(answer)));

    editor.leave();
    let seen = daemon.join().unwrap();
    assert_eq!(seen.overlaps(), Vec::<String>::new());
    assert_eq!(seen.count("gauge/getImplFiles"), 1);
    assert!(
        seen.position("gauge/getImplFiles") < seen.position("initialized"),
        "{:?}",
        seen.methods
    );
    assert_eq!(seen.count("textDocument/rename"), 2);
    let both = vec![a.clone(), b.clone()];
    assert_eq!(
        offers,
        [
            (json!(2), vec![a.clone()]),
            (json!(3), vec![a.clone()]),
            (json!(4), both.clone()),
            (json!(5), both),
            (json!(7), vec![a]),
        ]
    );
}

fn change(version: u64) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": "file:///project/specs/a.spec", "version": version},
        "contentChanges": [{"text": "# A\n"}]}})
}

/// The helper on a project whose daemon validates for `run` after each
/// notice, published to the editor as the validation of `specs/a.spec`,
/// initialized, and the first validation over.
fn initialized(dir: &Path, run: Option<Duration>) -> (PathBuf, Editor, thread::JoinHandle<Seen>) {
    let (project, bin) = project(dir);
    let spec = project.join("specs/a.spec").display().to_string();
    let daemon = play_daemon(&project, Vec::new(), vec![spec.clone()], run, None);
    let mut editor = Editor::start(&project, &bin);
    editor.send(&[json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}})]);
    editor.answers(&[0]);
    editor.send(&[json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})]);
    if run.is_some() {
        editor.published(&spec);
    }
    (project, editor, daemon)
}

#[test]
fn a_rename_waits_for_gauge_s_validations_and_a_notice_waits_for_a_rename() {
    let dir = tempfile::tempdir().unwrap();
    let (project, mut editor, daemon) = initialized(dir.path(), Some(RUN));
    let spec = project.join("specs/a.spec").display().to_string();

    // A notice and a rename at once: the rename goes when the validation
    // the notice started has ended.
    editor.send(&[change(1), rename(1)]);
    editor.answers(&[1]);

    // A validation running and one waiting when the rename comes.
    editor.send(&[change(2)]);
    thread::sleep(RUN / 3);
    editor.send(&[change(3), reported("/project/src/Steps.kt"), rename(2)]);
    editor.answers(&[2]);

    // A rename in flight: the notices that come meanwhile wait for its
    // answer, and what comes after them waits too.
    editor.send(&[
        rename(3),
        change(4),
        reported("/project/specs/b.cpt"),
        code_action(4, 0),
    ]);
    editor.answers(&[3, 4]);
    editor.published(&spec);

    editor.leave();
    let seen = daemon.join().unwrap();
    assert_eq!(seen.overlaps(), Vec::<String>::new());
    assert_eq!(seen.count("textDocument/rename"), 3);
    // After initialized, then one for each of the first two notices, two
    // for the three that came while one ran, and one for those after the
    // last rename.
    assert_eq!(seen.validations, 5);
}

#[test]
fn a_rename_goes_when_gauge_has_said_nothing_of_its_validation_for_a_while() {
    let dir = tempfile::tempdir().unwrap();
    // A daemon whose validations never end.
    let (project, mut editor, daemon) = initialized(dir.path(), None);
    editor.send(&[change(1), rename(1)]);
    let sent = Instant::now();
    editor.answers(&[1]);
    let waited = sent.elapsed();
    editor.leave();
    drop(daemon);
    assert!(waited >= Duration::from_millis(4500), "{waited:?}");
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(
        log.contains(" ms, until Gauge had not said it finished validating the project for 5 s"),
        "{log}"
    );
}

#[test]
fn a_rename_let_go_by_the_time_limit_leaves_no_validation_owed() {
    let dir = tempfile::tempdir().unwrap();
    let (project, bin) = project(dir.path());
    let a = project.join("specs/a.spec").display().to_string();
    let b = project.join("specs/b.cpt").display().to_string();
    let daemon = play_daemon(
        &project,
        Vec::new(),
        vec![a.clone(), b.clone()],
        Some(RUN),
        Some(2),
    );
    let mut editor = Editor::start(&project, &bin);
    editor.send(&[json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {}})]);
    editor.answers(&[0]);
    editor.send(&[json!({"jsonrpc": "2.0", "method": "initialized", "params": {}})]);
    editor.published(&b);

    // Two notices while a validation publishes: Gauge runs one more
    // validation for both, where the helper counts two.
    editor.send(&[change(1)]);
    editor.published(&a);
    editor.send(&[change(2), change(3)]);
    editor.published(&b);
    editor.published(&a);
    editor.published(&b);
    // So a rename waits until Gauge has said nothing for the time limit.
    editor.send(&[rename(1)]);
    editor.answers(&[1]);

    // A notice and its validation, then a rename: it goes at once.
    editor.send(&[change(4)]);
    editor.published(&a);
    editor.published(&b);
    editor.send(&[rename(2)]);
    let sent = Instant::now();
    editor.answers(&[2]);
    let waited = sent.elapsed();

    editor.leave();
    let seen = daemon.join().unwrap();
    assert_eq!(seen.overlaps(), Vec::<String>::new());
    assert_eq!(seen.validations, 4);
    // Held for the time limit, it would wait some 5 s.
    assert!(waited < Duration::from_millis(2500), "{waited:?}");
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    let held: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("held the editor's rename"))
        .collect();
    assert_eq!(held.len(), 1, "{held:?}");
    assert!(
        held[0].ends_with("until Gauge had not said it finished validating the project for 5 s"),
        "{held:?}"
    );
}
