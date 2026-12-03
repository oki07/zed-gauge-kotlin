//! The `lsp` command and the project's Kotlin files, with a stand-in
//! `gauge` on PATH that keeps what it receives and sends it back.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{Value, json};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// A Gauge project with one Kotlin source, and a `gauge` that echoes its
/// input, keeps it in `received`, and keeps the Gauge home's plugin file of
/// the Java runner in `plugin.json`.
fn project(dir: &Path, kotlin: &str) -> std::path::PathBuf {
    let project = dir.join("project");
    fs::create_dir_all(project.join("src/test/kotlin")).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    fs::write(project.join("src/test/kotlin/Steps.kt"), kotlin).unwrap();
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let gauge = bin.join("gauge");
    fs::write(
        &gauge,
        "#!/bin/sh\n[ \"$1\" = daemon ] || exit 1\n\
         cat \"$GAUGE_HOME\"/plugins/java/*/java.json > plugin.json\nexec tee received\n",
    )
    .unwrap();
    fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
    project
}

struct Helper {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Helper {
    fn start(dir: &Path, project: &Path) -> Helper {
        let mut child = Command::new(HELPER)
            .arg("lsp")
            .current_dir(project)
            // As Zed gives it, the project's folder as Zed names it.
            .env("PWD", project)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", dir.join("bin").display()),
            )
            .env("HOME", dir)
            .env_remove("GAUGE_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Helper {
            child,
            input,
            output,
        }
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.input.flush().unwrap();
    }

    fn read(&mut self) -> Value {
        let mut length = 0;
        loop {
            let mut line = String::new();
            self.output.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        self.output.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// Reads until a message for which `wanted` holds.
    fn read_until(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let message = self.read();
            if wanted(&message) {
                return message;
            }
        }
    }

    fn leave(mut self) {
        drop(self.input);
        let mut rest = Vec::new();
        let _ = self.output.read_to_end(&mut rest);
        self.child.wait().unwrap();
    }
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

fn diagnostics_of(message: &Value, file: &Path) -> Option<Vec<Value>> {
    (message["method"] == "textDocument/publishDiagnostics"
        && message["params"]["uri"] == uri(file))
    .then(|| message["params"]["diagnostics"].as_array().unwrap().clone())
}

#[test]
fn requests_about_kotlin_documents_are_answered_by_the_helper_and_not_by_gauge() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path(), "class Steps\n");
    let mut helper = Helper::start(dir.path(), &project);
    helper.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    helper.read_until(|m| m["id"] == 1);
    let kotlin = uri(&project.join("src/test/kotlin/Steps.kt"));
    let spec = uri(&project.join("specs/a.spec"));
    for (id, method) in [
        (2, "textDocument/completion"),
        (3, "textDocument/formatting"),
    ] {
        helper.send(json!({"jsonrpc": "2.0", "id": id, "method": method,
                           "params": {"textDocument": {"uri": kotlin}, "position": {"line": 0, "character": 0}}}));
        let answer = helper.read();
        assert_eq!(answer, json!({"jsonrpc": "2.0", "id": id, "result": null}));
    }
    helper.send(json!({"jsonrpc": "2.0", "id": 4, "method": "textDocument/completion",
                       "params": {"textDocument": {"uri": spec}, "position": {"line": 0, "character": 0}}}));
    assert_eq!(helper.read()["params"]["textDocument"]["uri"], spec);
    helper.leave();

    let received = fs::read_to_string(project.join("received")).unwrap();
    assert!(!received.contains("Steps.kt"), "{received}");
    assert!(received.contains("a.spec"), "{received}");
}

#[test]
fn the_daemon_s_gauge_home_names_the_helper_as_the_java_runner() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path(), "class Steps\n");
    let mut helper = Helper::start(dir.path(), &project);
    helper.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    helper.read_until(|m| m["id"] == 1);
    helper.leave();

    let plugin: Value =
        serde_json::from_str(&fs::read_to_string(project.join("plugin.json")).unwrap()).unwrap();
    assert_eq!(plugin["id"], "java");
    let run = &plugin["run"]["darwin"];
    assert_eq!(run[1], "runner");
    assert!(Path::new(run[0].as_str().unwrap()).ends_with("gauge-kotlin-helper"));
}

#[test]
fn a_step_text_that_cannot_be_read_is_warned_about_until_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let unreadable = "import com.thoughtworks.gauge.Step\n\nclass Steps {\n    \
                      @Step(JavaTexts.FROM_JAVA)\n    fun a() {}\n}\n";
    let project = project(dir.path(), unreadable);
    let file = project.join("src/test/kotlin/Steps.kt");
    let mut helper = Helper::start(dir.path(), &project);
    helper.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    helper.read_until(|m| m["id"] == 1);
    helper.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));

    // Published for the file, which is not open.
    let message = helper.read_until(|m| diagnostics_of(m, &file).is_some());
    let warnings = diagnostics_of(&message, &file).unwrap();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0]["severity"], 2);
    assert_eq!(
        warnings[0]["range"],
        json!({"start": {"line": 3, "character": 4}, "end": {"line": 3, "character": 30}})
    );
    assert_eq!(
        warnings[0]["message"],
        "This step text cannot be read: JavaTexts.FROM_JAVA is not a const val of this \
         project's Kotlin files. Steps that use it will be shown as undefined."
    );

    // Opened and changed, unsaved, to a text that can be read.
    helper.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {
        "uri": uri(&file), "languageId": "kotlin", "version": 1, "text": unreadable}}}),
    );
    let readable = unreadable.replace("JavaTexts.FROM_JAVA", "\"A text\"");
    helper.send(json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": uri(&file), "version": 2}, "contentChanges": [{"text": readable}]}}));
    let message = helper.read_until(|m| diagnostics_of(m, &file).is_some());
    assert_eq!(
        diagnostics_of(&message, &file).unwrap(),
        Vec::<Value>::new()
    );

    // Closed: the file on disk is read again.
    helper.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {
        "textDocument": {"uri": uri(&file)}}}),
    );
    let message = helper.read_until(|m| diagnostics_of(m, &file).is_some());
    assert_eq!(diagnostics_of(&message, &file).unwrap().len(), 1);
    helper.leave();

    // The documents were passed on to Gauge, for its runner.
    let received = fs::read_to_string(project.join("received")).unwrap();
    assert!(received.contains("\"version\":2"), "{received}");
}

#[test]
fn a_step_function_whose_parameters_do_not_match_a_text_is_an_error_until_it_does() {
    let dir = tempfile::tempdir().unwrap();
    let mismatching = "import com.thoughtworks.gauge.Step\n\nclass Steps {\n    \
                       @Step(JavaTexts.FROM_JAVA)\n    fun a() {}\n\n    \
                       @Step(\"Remember the word <word>\", \"Note the word\")\n    \
                       fun remember(word: String) {}\n\n    \
                       @Step(\"The word <word> has <count> vowels.\")\n    \
                       fun vowels(word: String) {}\n}\n";
    let project = project(dir.path(), mismatching);
    let file = project.join("src/test/kotlin/Steps.kt");
    let mut helper = Helper::start(dir.path(), &project);
    helper.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
    helper.read_until(|m| m["id"] == 1);
    helper.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));

    // Published for the file, which is not open, with the warning, in the
    // order of the file.
    let message = helper.read_until(|m| diagnostics_of(m, &file).is_some());
    let diagnostics = diagnostics_of(&message, &file).unwrap();
    assert_eq!(
        diagnostics,
        [
            json!({"range": {"start": {"line": 3, "character": 4}, "end": {"line": 3, "character": 30}},
                   "severity": 2, "source": "Gauge",
                   "message": "This step text cannot be read: JavaTexts.FROM_JAVA is not a const val \
                               of this project's Kotlin files. Steps that use it will be shown as \
                               undefined."}),
            json!({"range": {"start": {"line": 7, "character": 16}, "end": {"line": 7, "character": 30}},
                   "severity": 1, "source": "Gauge",
                   "message": "Parameter count mismatch (found 1 expected 0) with step annotation: \
                               'Note the word'"}),
            json!({"range": {"start": {"line": 10, "character": 14}, "end": {"line": 10, "character": 28}},
                   "severity": 1, "source": "Gauge",
                   "message": "Parameter count mismatch (found 1 expected 2) with step annotation: \
                               'The word <word> has <count> vowels.'"}),
        ]
    );

    // Opened and changed, unsaved: the function fixed.
    helper.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {
        "uri": uri(&file), "languageId": "kotlin", "version": 1, "text": mismatching}}}),
    );
    let fixed = mismatching.replace(
        "fun vowels(word: String)",
        "fun vowels(word: String, count: Int)",
    );
    helper.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": uri(&file), "version": 2}, "contentChanges": [{"text": fixed}]}}),
    );
    let message = helper.read_until(|m| diagnostics_of(m, &file).is_some());
    let messages: Vec<Value> = diagnostics_of(&message, &file)
        .unwrap()
        .iter()
        .map(|diagnostic| diagnostic["message"].clone())
        .collect();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        !messages
            .iter()
            .any(|m| m.as_str().unwrap().contains("vowels")),
        "{messages:?}"
    );

    // The alias fixed too, and saved; closed: the file on disk is read.
    let saved = fixed.replace("\"Note the word\"", "\"Note the word <word>\"");
    fs::write(&file, &saved).unwrap();
    helper.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {
        "textDocument": {"uri": uri(&file)}}}),
    );
    let message = helper.read_until(|m| diagnostics_of(m, &file).is_some());
    let diagnostics = diagnostics_of(&message, &file).unwrap();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0]["severity"], 2);
    helper.leave();
}
