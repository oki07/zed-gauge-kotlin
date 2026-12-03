//! "Create step implementation": the quick fixes on a step that has no
//! implementation, one for each Kotlin source that implements steps and one
//! for a new source, and what is done when the editor runs one.
//!
//! Gauge's daemon answers a code action request on such a step with the
//! command `gauge.generate.step`, holding the Kotlin function the runner
//! suggests ([`crate::stub`]). An editor is to carry it out: ask the daemon
//! which files can take the function (`gauge/getImplFiles`), let the user
//! pick one, and ask the daemon for the edit that writes it there
//! (`gauge/putStubImpl`, answered by the runner). Zed has no list to pick
//! from but its code action menu, so the helper puts one action per file
//! into the daemon's answer instead of the command, each with a command of
//! its own ([`COMMAND`]). That is the only command the helper declares, so
//! Zed leaves Gauge's own commands, such as "Create concept", out of its
//! menu.
//!
//! When Zed runs the command, the helper asks the daemon for the edit and
//! answers Zed before it applies it: an edit made while Zed waits for the
//! answer is shown in a view of the edited lines, titled with the action,
//! instead of in the file. It then opens the file, gives it the edit, and
//! puts the caret on the new function's name. A new source, which no
//! editor has open, is written to disk and then opened.
//!
//! Gauge keeps the suggested function in the step's diagnostic, as its
//! `code`, which Zed shows in brackets after the message. When the editor
//! keeps a diagnostic's `data` for its code action requests, the helper
//! moves the function there, and back into `code` on its way to the daemon.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::references::Daemon;
use crate::router::path_of;
use crate::stub;

/// The command of the helper's quick fixes.
pub const COMMAND: &str = "gauge-kotlin.createStepImplementation";

/// The daemon's command, with the suggested function as its argument.
const GAUGE_COMMAND: &str = "gauge.generate.step";

const TITLE: &str = "Create step implementation";

/// How many sources the quick fixes name at most; a project with more
/// adds a function to the others by hand, or puts it in a new source.
const LISTED: usize = 10;

/// The key of the suggested function in a diagnostic's `data`.
const DATA_KEY: &str = "stub";

/// The editor, asked by the helper itself.
pub trait Editor {
    /// Answers the editor's request to run the command.
    fn answer(&mut self, result: Value);
    /// The editor's answer to a request; `None` when none came.
    fn ask(&mut self, method: &str, params: Value) -> Option<Value>;
    /// Shows the editor `message` as an error.
    fn show_error(&mut self, message: &str);
}

/// Declares the helper's command in the daemon's answer to `initialize`.
pub fn declare(answer: &mut Value) -> bool {
    match answer.pointer_mut("/result/capabilities") {
        Some(Value::Object(capabilities)) => {
            capabilities.insert(
                "executeCommandProvider".to_string(),
                json!({"commands": [COMMAND]}),
            );
            true
        }
        _ => false,
    }
}

/// Whether the editor that sent `initialize` keeps a diagnostic's `data`
/// for its code action requests.
pub fn keeps_data(initialize: &Value) -> bool {
    initialize
        .pointer("/params/capabilities/textDocument/publishDiagnostics/dataSupport")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Moves the suggested function of each diagnostic of the daemon's
/// `textDocument/publishDiagnostics` notice from its `code` into its
/// `data`. False when the notice has none.
pub fn hide_stubs(notice: &mut Value) -> bool {
    if notice["method"] != "textDocument/publishDiagnostics" {
        return false;
    }
    let Some(diagnostics) = notice
        .pointer_mut("/params/diagnostics")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut moved = false;
    for diagnostic in diagnostics {
        let Some(object) = diagnostic.as_object_mut() else {
            continue;
        };
        if !object
            .get("code")
            .and_then(Value::as_str)
            .is_some_and(|code| !code.is_empty())
        {
            continue;
        }
        if let Some(code) = object.remove("code") {
            object.insert("data".to_string(), json!({DATA_KEY: code}));
            moved = true;
        }
    }
    moved
}

/// Puts the suggested function of each diagnostic the editor's
/// `textDocument/codeAction` request gives back into its `code`, as the
/// daemon reads it. False when the request has none.
pub fn restore_stubs(request: &mut Value) -> bool {
    if request["method"] != "textDocument/codeAction" {
        return false;
    }
    let Some(diagnostics) = request
        .pointer_mut("/params/context/diagnostics")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut restored = false;
    for diagnostic in diagnostics {
        let Some(code) = diagnostic["data"][DATA_KEY].as_str().map(str::to_string) else {
            continue;
        };
        if let Some(object) = diagnostic.as_object_mut() {
            object.insert("code".to_string(), Value::String(code));
            restored = true;
        }
    }
    restored
}

/// The suggested functions in the daemon's answer to a code action
/// request, each once; none for an empty step, which gets no quick fix
/// (Zed shows no Gauge command, as the helper declares none).
pub fn stubs(answer: &Value) -> Vec<String> {
    let mut stubs: Vec<String> = Vec::new();
    for entry in answer["result"].as_array().into_iter().flatten() {
        if let Some(stub) = gauge_stub(entry)
            && !stub::for_empty_step(&stub)
            && !stubs.contains(&stub)
        {
            stubs.push(stub);
        }
    }
    stubs
}

fn gauge_stub(entry: &Value) -> Option<String> {
    let command = entry
        .get("command")
        .filter(|c| c.is_object())
        .unwrap_or(entry);
    if command["command"] != GAUGE_COMMAND {
        return None;
    }
    command["arguments"][0]
        .as_str()
        .filter(|stub| !stub.is_empty())
        .map(str::to_string)
}

/// The daemon's answer to a code action request with each of its
/// `gauge.generate.step` commands replaced by the helper's quick fixes: one
/// for each of the sources `files` (paths, as `gauge/getImplFiles` gives
/// them; the first [`LISTED`] by name), then one for a new source. Each is
/// named by the source's file name, or by its path from `project` when two
/// listed sources share a name. False when the answer has no such command.
pub fn answer(answer: &mut Value, files: &[String], project: &Path) -> bool {
    let stubs = stubs(answer);
    let Some(result) = answer.get_mut("result").and_then(Value::as_array_mut) else {
        return false;
    };
    if stubs.is_empty() {
        return false;
    }
    result.retain(|entry| gauge_stub(entry).is_none());
    let mut files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    files.sort_by_key(|file| {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        (name.to_lowercase(), file.clone())
    });
    files.truncate(LISTED);
    let name = |file: &Path| file.file_name().unwrap_or_default().to_owned();
    let mut actions = Vec::new();
    for stub in &stubs {
        for file in &files {
            let shared = files
                .iter()
                .filter(|other| name(other) == name(file))
                .count()
                > 1;
            let shown = if shared {
                file.strip_prefix(project)
                    .unwrap_or(file)
                    .display()
                    .to_string()
            } else {
                name(file).to_string_lossy().into_owned()
            };
            let path = file.to_string_lossy();
            actions.push(action(&format!("{TITLE} in {shown}"), &path, stub));
        }
        actions.push(action(&format!("{TITLE} in a new file"), "", stub));
    }
    result.splice(0..0, actions);
    true
}

fn action(title: &str, file: &str, stub: &str) -> Value {
    json!({
        "title": title,
        "kind": "quickfix",
        "command": {"title": title, "command": COMMAND,
                    "arguments": [{"file": file, "code": stub}]},
    })
}

/// Runs the helper's command with the editor's `arguments`: asks the
/// daemon for the edit that writes the function, answers the editor, then
/// shows the source with the function in it and the caret on its name.
pub fn create(daemon: &mut impl Daemon, editor: &mut impl Editor, arguments: &Value) {
    let argument = &arguments[0];
    let file = argument["file"].as_str().unwrap_or("");
    let Some(code) = argument["code"].as_str() else {
        editor.answer(Value::Null);
        editor.show_error("The step implementation was not created: the request names no function");
        return;
    };
    let asked = daemon.ask(
        "gauge/putStubImpl",
        json!({"implementationFilePath": file, "codes": [code]}),
    );
    // Answered before the edit is made: see the module's documentation.
    editor.answer(Value::Null);
    let edit = match asked {
        None => {
            editor.show_error(
                "The step implementation was not created: Gauge stopped before it answered",
            );
            return;
        }
        Some(answer) if answer.get("error").is_some() => {
            let reason = answer["error"]["message"]
                .as_str()
                .unwrap_or("Gauge failed");
            editor.show_error(&format!(
                "The step implementation was not created: {reason}"
            ));
            return;
        }
        Some(answer) => answer["result"].clone(),
    };
    if let Err(reason) = show(editor, &edit) {
        editor.show_error(&format!(
            "The step implementation was not created: {reason}"
        ));
    }
}

/// Makes `edit`, the daemon's edit of one source, and shows that source
/// with the caret on the name of the function it adds.
fn show(editor: &mut impl Editor, edit: &Value) -> Result<(), String> {
    let changes = edit["changes"].as_object().ok_or("Gauge gave no edit")?;
    let [(uri, edits)] = changes.iter().collect::<Vec<_>>()[..] else {
        return Err(format!("Gauge gave an edit of {} files", changes.len()));
    };
    let [text_edit] = edits.as_array().map(Vec::as_slice).unwrap_or_default() else {
        return Err("Gauge gave an edit in more than one place".to_string());
    };
    let path = path_of(uri).ok_or_else(|| format!("Gauge named no file: {uri}"))?;
    let new_text = text_edit["newText"].as_str().unwrap_or_default();
    let start = &text_edit["range"]["start"];
    let name = stub::function_name_in(new_text).ok_or("Gauge gave no function")?;
    let line = start["line"].as_u64().unwrap_or(0) + name.line as u64;
    let character = if name.line == 0 {
        start["character"].as_u64().unwrap_or(0) + name.character as u64
    } else {
        name.character as u64
    };
    let caret = json!({"line": line, "character": character});
    if path.exists() {
        // Opened and made the editor's current file first: an edit of a
        // file that is not is shown in a view of the edited lines.
        editor.ask(
            "window/showDocument",
            json!({"uri": uri, "takeFocus": true}),
        );
        let applied = editor.ask(
            "workspace/applyEdit",
            json!({"label": TITLE, "edit": {"changes": {uri.as_str(): [text_edit]}}}),
        );
        if applied
            .as_ref()
            .and_then(|a| a["result"]["applied"].as_bool())
            != Some(true)
        {
            let reason = applied
                .as_ref()
                .and_then(|a| a["result"]["failureReason"].as_str())
                .unwrap_or("the editor did not make the edit");
            return Err(reason.to_string());
        }
    } else {
        write_new(&path, new_text)?;
    }
    editor.ask(
        "window/showDocument",
        json!({"uri": uri, "takeFocus": true, "selection": {"start": caret, "end": caret}}),
    );
    Ok(())
}

/// Writes the new source at `path`, with its folders; never over a file.
fn write_new(path: &Path, text: &str) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)
            .map_err(|error| format!("{} cannot be made: {error}", folder.display()))?;
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()))
        .map_err(|error| format!("{} cannot be written: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauge_answer(stub: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": 4, "result": [
            {"title": "Create step implementation", "command": GAUGE_COMMAND, "arguments": [stub]},
            {"title": "Create concept", "command": "gauge.generate.concept",
             "arguments": [{"conceptName": "# A\n* "}]},
        ]})
    }

    #[test]
    fn each_source_and_a_new_one_get_a_quick_fix_in_place_of_gauge_s_command() {
        let mut given = gauge_answer("STUB");
        let files = [
            "/p/src/test/kotlin/b/WordSteps.kt".to_string(),
            "/p/src/test/kotlin/a/steps.kt".to_string(),
            "/p/src/test/kotlin/StepImplementation.kt".to_string(),
        ];
        assert!(answer(&mut given, &files, Path::new("/p")));
        let titles: Vec<&str> = given["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["title"].as_str().unwrap())
            .collect();
        assert_eq!(
            titles,
            [
                "Create step implementation in StepImplementation.kt",
                "Create step implementation in steps.kt",
                "Create step implementation in WordSteps.kt",
                "Create step implementation in a new file",
                "Create concept",
            ]
        );
        assert_eq!(
            given["result"][1],
            json!({"title": "Create step implementation in steps.kt", "kind": "quickfix",
                   "command": {"title": "Create step implementation in steps.kt",
                               "command": COMMAND,
                               "arguments": [{"file": "/p/src/test/kotlin/a/steps.kt",
                                              "code": "STUB"}]}})
        );
        assert_eq!(given["result"][3]["command"]["arguments"][0]["file"], "");
    }

    #[test]
    fn an_empty_step_gets_no_quick_fix() {
        let empty = "\n\t@Step(\"\")\n\tfun implementation() {\n\t}";
        let mut given = gauge_answer(empty);
        assert!(stubs(&given).is_empty());
        assert!(!answer(
            &mut given,
            &["/p/S.kt".to_string()],
            Path::new("/p")
        ));
        assert_eq!(given, gauge_answer(empty));
    }

    #[test]
    fn sources_of_one_name_are_told_apart_by_their_paths() {
        let mut given = gauge_answer("STUB");
        let files = ["/p/a/Steps.kt".to_string(), "/p/b/Steps.kt".to_string()];
        answer(&mut given, &files, Path::new("/p"));
        assert_eq!(
            given["result"][0]["title"],
            "Create step implementation in a/Steps.kt"
        );
        assert_eq!(
            given["result"][1]["title"],
            "Create step implementation in b/Steps.kt"
        );
    }

    #[test]
    fn at_most_ten_sources_are_named() {
        let mut given = gauge_answer("STUB");
        let files: Vec<String> = (0..15).map(|n| format!("/p/S{n:02}.kt")).collect();
        answer(&mut given, &files, Path::new("/p"));
        assert_eq!(given["result"].as_array().unwrap().len(), 10 + 1 + 1);
        assert_eq!(
            given["result"][9]["title"],
            "Create step implementation in S09.kt"
        );
        assert_eq!(
            given["result"][10]["title"],
            "Create step implementation in a new file"
        );
    }

    #[test]
    fn an_answer_without_gauge_s_command_or_with_an_empty_function_is_left_alone() {
        let mut none = json!({"jsonrpc": "2.0", "id": 4, "result": null});
        assert!(!answer(&mut none, &[], Path::new("/p")));
        let mut empty = gauge_answer("");
        assert!(!answer(&mut empty, &[], Path::new("/p")));
        assert_eq!(empty, gauge_answer(""));
    }

    #[test]
    fn the_function_goes_from_code_to_data_and_back() {
        let mut notice = json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
        "params": {"uri": "file:///p/a.spec", "diagnostics": [
            {"message": "Step implementation not found", "code": "STUB", "severity": 1},
            {"message": "Duplicate step implementation found", "code": "", "severity": 1},
        ]}});
        assert!(hide_stubs(&mut notice));
        assert_eq!(
            notice["params"]["diagnostics"],
            json!([
                {"message": "Step implementation not found", "data": {"stub": "STUB"}, "severity": 1},
                {"message": "Duplicate step implementation found", "code": "", "severity": 1},
            ])
        );
        let mut request = json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/codeAction",
            "params": {"context": {"diagnostics": [notice["params"]["diagnostics"][0].clone()]}}});
        assert!(restore_stubs(&mut request));
        assert_eq!(
            request["params"]["context"]["diagnostics"][0]["code"],
            "STUB"
        );
        assert!(!hide_stubs(
            &mut json!({"method": "textDocument/publishDiagnostics",
            "params": {"diagnostics": [{"message": "x"}]}})
        ));
    }

    #[test]
    fn the_editor_keeps_data_only_when_it_says_so() {
        let said = json!({"params": {"capabilities": {"textDocument": {
            "publishDiagnostics": {"dataSupport": true}}}}});
        assert!(keeps_data(&said));
        assert!(!keeps_data(&json!({"params": {"capabilities": {}}})));
    }

    #[derive(Default)]
    struct Recorded {
        asked: Vec<(String, Value)>,
        answered: Vec<Value>,
        shown: Vec<String>,
        given: Option<Value>,
    }

    impl Daemon for Recorded {
        fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
            self.asked.push((method.to_string(), params));
            self.given.clone()
        }
        fn tell(&mut self, _: &str, _: Value) {}
    }

    impl Editor for Recorded {
        fn answer(&mut self, result: Value) {
            self.answered.push(result);
        }
        fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
            self.asked.push((method.to_string(), params));
            Some(json!({"result": {"applied": true, "success": true}}))
        }
        fn show_error(&mut self, message: &str) {
            self.shown.push(message.to_string());
        }
    }

    #[test]
    fn an_existing_source_is_opened_then_edited_then_shown_at_the_function() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Steps.kt");
        fs::write(&file, "class Steps {\n}\n").unwrap();
        let uri = format!("file://{}", file.display());
        let text_edit = json!({"range": {"start": {"line": 1, "character": 0},
                                         "end": {"line": 1, "character": 0}},
                               "newText": "    @Step(\"Go\")\n    fun go() {\n    }\n"});
        let mut daemon = Recorded {
            given: Some(json!({"result": {"changes": {uri.clone(): [text_edit.clone()]}}})),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        let arguments = json!([{"file": file.to_string_lossy(), "code": "STUB"}]);
        create(&mut daemon, &mut editor, &arguments);
        assert_eq!(
            daemon.asked,
            [(
                "gauge/putStubImpl".to_string(),
                json!({"implementationFilePath": file.to_string_lossy(), "codes": ["STUB"]})
            )]
        );
        assert_eq!(editor.answered, [Value::Null]);
        let caret = json!({"line": 2, "character": 8});
        assert_eq!(
            editor.asked,
            [
                (
                    "window/showDocument".to_string(),
                    json!({"uri": uri, "takeFocus": true})
                ),
                (
                    "workspace/applyEdit".to_string(),
                    json!({"label": TITLE, "edit": {"changes": {uri.clone(): [text_edit]}}})
                ),
                (
                    "window/showDocument".to_string(),
                    json!({"uri": uri, "takeFocus": true,
                           "selection": {"start": caret, "end": caret}})
                ),
            ]
        );
        assert!(editor.shown.is_empty());
        // The file is the editor's to change, not the helper's.
        assert_eq!(fs::read_to_string(&file).unwrap(), "class Steps {\n}\n");
    }

    #[test]
    fn a_new_source_is_written_then_shown_at_the_function() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("src/test/kotlin/StepImplementation.kt");
        let uri = format!("file://{}", file.display());
        let text = "import com.thoughtworks.gauge.Step\n\nclass StepImplementation {\n    @Step(\"Go\")\n    fun go() {\n    }\n}\n";
        let mut daemon = Recorded {
            given: Some(json!({"result": {"changes": {uri.clone(): [
                {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
                 "newText": text}]}}})),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        create(
            &mut daemon,
            &mut editor,
            &json!([{"file": "", "code": "STUB"}]),
        );
        assert_eq!(daemon.asked[0].1["implementationFilePath"], "");
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        let caret = json!({"line": 4, "character": 8});
        assert_eq!(
            editor.asked,
            [(
                "window/showDocument".to_string(),
                json!({"uri": uri, "takeFocus": true, "selection": {"start": caret, "end": caret}})
            )]
        );
    }

    #[test]
    fn a_failure_is_shown_after_the_editor_is_answered() {
        let mut daemon = Recorded {
            given: Some(json!({"error": {"code": 0, "message": "Steps.kt cannot be read"}})),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        create(
            &mut daemon,
            &mut editor,
            &json!([{"file": "/p/Steps.kt", "code": "STUB"}]),
        );
        assert_eq!(editor.answered, [Value::Null]);
        assert!(editor.asked.is_empty());
        assert_eq!(
            editor.shown,
            ["The step implementation was not created: Steps.kt cannot be read"]
        );
        let mut gone = Recorded::default();
        let mut editor = Recorded::default();
        create(
            &mut gone,
            &mut editor,
            &json!([{"file": "/p/Steps.kt", "code": "STUB"}]),
        );
        assert_eq!(editor.shown.len(), 1);
    }
}
