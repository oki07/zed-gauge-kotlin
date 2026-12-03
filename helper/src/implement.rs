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
//! its own ([`COMMAND`]). The helper declares only its own commands (this
//! one, [`concept::COMMAND`] and [`extract::COMMAND`]), so Zed leaves
//! Gauge's out of its menu.
//!
//! When Zed runs the command, the helper asks the daemon for the edit and
//! answers Zed before it applies it: an edit made while Zed waits for the
//! answer is shown in a view of the edited lines, titled with the action,
//! instead of in the file. It then opens the file, gives it the edit, and
//! puts the caret on the new function's name. A new source, which no
//! editor has open, is written to disk and then opened.
//!
//! Gauge keeps the suggested function in the step's diagnostic, as its
//! `code`, which its code action reads back; Zed shows it in brackets after
//! the message.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::concept;
use crate::extract;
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

/// The editor, asked by the helper itself.
pub trait Editor {
    /// Answers the editor's request to run the command.
    fn answer(&mut self, result: Value);
    /// The editor's answer to a request; `None` when none came.
    fn ask(&mut self, method: &str, params: Value) -> Option<Value>;
    /// Shows the editor `message` as an error.
    fn show_error(&mut self, message: &str);
}

/// The commands of the helper's quick fixes and of its action that extracts
/// a concept, which it declares.
pub const COMMANDS: [&str; 3] = [COMMAND, concept::COMMAND, extract::COMMAND];

/// Declares the helper's commands in the daemon's answer to `initialize`.
pub fn declare(answer: &mut Value) -> bool {
    match answer.pointer_mut("/result/capabilities") {
        Some(Value::Object(capabilities)) => {
            capabilities.insert(
                "executeCommandProvider".to_string(),
                json!({"commands": COMMANDS}),
            );
            true
        }
        _ => false,
    }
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
    let files = listed(files, project);
    let mut actions = Vec::new();
    for stub in &stubs {
        for (file, shown) in &files {
            let title = format!("{TITLE} in {shown}");
            actions.push(quick_fix(
                &title,
                COMMAND,
                json!({"file": file, "code": stub}),
            ));
        }
        let title = format!("{TITLE} in a new file");
        actions.push(quick_fix(
            &title,
            COMMAND,
            json!({"file": "", "code": stub}),
        ));
    }
    result.splice(0..0, actions);
    true
}

/// The files `files` (paths) a quick fix is offered for, with the name it
/// gives each: the first [`LISTED`] by name, each named by its file name, or
/// by its path from `project` when two of them share a name.
pub fn listed(files: &[String], project: &Path) -> Vec<(String, String)> {
    let mut files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    files.sort_by_key(|file| {
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        (name.to_lowercase(), file.clone())
    });
    files.truncate(LISTED);
    let name = |file: &Path| file.file_name().unwrap_or_default().to_owned();
    files
        .iter()
        .map(|file| {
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
            (file.to_string_lossy().into_owned(), shown)
        })
        .collect()
}

/// A quick fix titled `title` that runs `command` with `argument`.
pub fn quick_fix(title: &str, command: &str, argument: Value) -> Value {
    json!({
        "title": title,
        "kind": "quickfix",
        "command": {"title": title, "command": command, "arguments": [argument]},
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
    if let Err(reason) = result_of(asked).and_then(|edit| show(editor, &edit)) {
        editor.show_error(&format!(
            "The step implementation was not created: {reason}"
        ));
    }
}

/// The result of the daemon's answer `asked`, or why it gave none.
pub fn result_of(asked: Option<Value>) -> Result<Value, String> {
    match asked {
        None => Err("Gauge stopped before it answered".to_string()),
        Some(answer) if answer.get("error").is_some() => Err(answer["error"]["message"]
            .as_str()
            .unwrap_or("Gauge failed")
            .to_string()),
        Some(answer) => Ok(answer["result"].clone()),
    }
}

/// Makes `edit`, the daemon's edit of one source, and shows that source
/// with the caret on the name of the function it adds.
fn show(editor: &mut impl Editor, edit: &Value) -> Result<(), String> {
    let (uri, text_edit) = one_edit(edit)?;
    let new_text = text_edit["newText"].as_str().unwrap_or_default();
    let start = &text_edit["range"]["start"];
    let name = stub::function_name_in(new_text).ok_or("Gauge gave no function")?;
    let line = start["line"].as_u64().unwrap_or(0) + name.line as u64;
    let character = if name.line == 0 {
        start["character"].as_u64().unwrap_or(0) + name.character as u64
    } else {
        name.character as u64
    };
    apply(
        editor,
        &uri,
        &text_edit,
        TITLE,
        json!({"line": line, "character": character}),
    )
}

/// The file and the text edit of `edit`, a workspace edit of the daemon's
/// that changes one place in one file.
pub fn one_edit(edit: &Value) -> Result<(String, Value), String> {
    let changes = edit["changes"].as_object().ok_or("Gauge gave no edit")?;
    let [(uri, edits)] = changes.iter().collect::<Vec<_>>()[..] else {
        return Err(format!("Gauge gave an edit of {} files", changes.len()));
    };
    let [text_edit] = edits.as_array().map(Vec::as_slice).unwrap_or_default() else {
        return Err("Gauge gave an edit in more than one place".to_string());
    };
    Ok((uri.clone(), text_edit.clone()))
}

/// Makes `text_edit`, labelled `label`, in the file `uri`, and shows the
/// file with the caret at `caret`. A file that is not on disk yet is
/// written there with the edit's text, then opened.
pub fn apply(
    editor: &mut impl Editor,
    uri: &str,
    text_edit: &Value,
    label: &str,
    caret: Value,
) -> Result<(), String> {
    let path = path_of(uri).ok_or_else(|| format!("Gauge named no file: {uri}"))?;
    if path.exists() {
        // Opened and made the editor's current file first: an edit of a
        // file that is not is shown in a view of the edited lines.
        editor.ask(
            "window/showDocument",
            json!({"uri": uri, "takeFocus": true}),
        );
        let applied = editor.ask(
            "workspace/applyEdit",
            json!({"label": label, "edit": {"changes": {uri: [text_edit]}}}),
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
        write_new(&path, text_edit["newText"].as_str().unwrap_or_default())?;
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
