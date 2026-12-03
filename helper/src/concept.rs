//! "Create concept": the quick fixes on a step that has no implementation
//! that start a concept for it, one for each concept file of the project
//! and one for a new file, and what is done when the editor runs one.
//!
//! Gauge's daemon answers a code action request on such a step with the
//! command `gauge.generate.concept` next to `gauge.generate.step`. Its
//! argument holds the concept's heading made from the step: the step's
//! text with each parameter as `<arg0>`, `<arg1>` and so on, then a step
//! with no text yet. An editor is to carry it out: ask the daemon for the
//! concept files (`gauge/getImplFiles` with `concept`), let the user pick
//! one, and ask the daemon for the edit that adds the heading there
//! (`gauge/generateConcept`, which also takes the folder for a new file).
//! As for a step implementation ([`implement`]), the helper puts one action
//! per file into the daemon's answer instead of the command, each with a
//! command of its own ([`COMMAND`]). Run, it shows the file with the caret
//! on the new concept's step, ready for its text.
//!
//! Gauge reads the concept file as it is on disk, and has an editor save
//! its files first only when the editor says it can (`workspace/saveFiles`,
//! which Zed does not). Its edit replaces the file's text, so a concept file
//! that Zed holds with unsaved changes would lose them. There the helper
//! adds Gauge's heading after the text as Zed has it, as Gauge adds it after
//! the text of the file: after a blank line.

use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use crate::implement::{self, Editor};
use crate::references::Daemon;

/// The command of the helper's quick fixes.
pub const COMMAND: &str = "gauge-kotlin.createConcept";

/// The daemon's command, with the concept's heading as its argument.
const GAUGE_COMMAND: &str = "gauge.generate.concept";

const TITLE: &str = "Create concept";

/// The daemon's answer to a code action request with its
/// `gauge.generate.concept` commands replaced by the helper's quick fixes,
/// where the first of them was: one for each of the concept files `files`
/// (paths, as `gauge/getImplFiles` gives them), then one for a new file in
/// `folder`, the folder of the file the step is in. Named as
/// [`implement::listed`] names them. False when the answer has no such
/// command.
pub fn answer(answer: &mut Value, files: &[String], project: &Path, folder: &Path) -> bool {
    let Some(result) = answer.get_mut("result").and_then(Value::as_array_mut) else {
        return false;
    };
    let Some(at) = result
        .iter()
        .position(|entry| gauge_command(entry).is_some())
    else {
        return false;
    };
    let mut headings: Vec<String> = Vec::new();
    for heading in result.iter().filter_map(gauge_command).filter_map(heading) {
        if !headings.contains(&heading) {
            headings.push(heading);
        }
    }
    result.retain(|entry| gauge_command(entry).is_none());
    let files = implement::listed(files, project);
    let folder = folder.to_string_lossy();
    let mut actions = Vec::new();
    for heading in &headings {
        for (file, shown) in &files {
            let title = format!("{TITLE} in {shown}");
            let argument = json!({"conceptName": heading, "conceptFile": file, "dir": folder});
            actions.push(implement::quick_fix(&title, COMMAND, argument));
        }
        let title = format!("{TITLE} in a new file");
        let argument = json!({"conceptName": heading, "conceptFile": "", "dir": folder});
        actions.push(implement::quick_fix(&title, COMMAND, argument));
    }
    result.splice(at..at, actions);
    true
}

/// The daemon's `gauge.generate.concept` command in a code action answer's
/// entry, a command or an action holding one.
fn gauge_command(entry: &Value) -> Option<&Value> {
    let command = entry
        .get("command")
        .filter(|c| c.is_object())
        .unwrap_or(entry);
    (command["command"] == GAUGE_COMMAND).then_some(command)
}

/// The heading Gauge's command adds; none when its first line names no
/// step, as for a step with no text.
fn heading(command: &Value) -> Option<String> {
    let heading = command["arguments"][0]["conceptName"].as_str()?;
    let named = heading
        .lines()
        .next()
        .is_some_and(|line| !line.trim_start_matches('#').trim().is_empty());
    named.then(|| heading.to_string())
}

/// Runs the helper's command with the editor's `arguments`: answers the
/// editor, adds the concept's heading to the file chosen, or to a new file,
/// and shows the file with the caret on the concept's step. `open` gives
/// the URI and the text of a file the editor has open, by its path.
pub fn create(
    daemon: &mut impl Daemon,
    editor: &mut impl Editor,
    arguments: &Value,
    open: impl Fn(&Path) -> Option<(String, String)>,
) {
    let argument = &arguments[0];
    let Some(heading) = argument["conceptName"].as_str() else {
        editor.answer(Value::Null);
        editor.show_error("The concept was not created: the request names no concept");
        return;
    };
    let file = argument["conceptFile"].as_str().unwrap_or("");
    let unsaved = match Path::new(file) {
        _ if file.is_empty() => None,
        path => open(path).filter(|(_, text)| !saved(path, text)),
    };
    let edit = match unsaved {
        Some((uri, text)) => {
            editor.answer(Value::Null);
            Ok((uri, after(&text, heading)))
        }
        None => {
            let asked = daemon.ask("gauge/generateConcept", argument.clone());
            // Answered before the edit is made, as for a step implementation.
            editor.answer(Value::Null);
            implement::result_of(asked).and_then(|edit| implement::one_edit(&edit))
        }
    };
    let made = edit.and_then(|(uri, text_edit)| {
        let caret = end_of(&text_edit);
        implement::apply(editor, &uri, &text_edit, TITLE, caret)
    });
    if let Err(reason) = made {
        editor.show_error(&format!("The concept was not created: {reason}"));
    }
}

/// Whether `text`, a file's text as the editor has it, is the file's text
/// on disk. Line ends do not count: a CRLF file's text reaches the helper
/// with `\r\n` from Zed, and may reach it with `\n`.
pub fn saved(path: &Path, text: &str) -> bool {
    let lines = |text: &str| text.replace("\r\n", "\n");
    fs::read_to_string(path).is_ok_and(|saved| lines(&saved) == lines(text))
}

/// The edit that adds `heading` after `text`, a file's text, as Gauge adds
/// it: after a blank line, with the blank lines at the end of the text
/// replaced, or as the whole text when the file holds no other.
fn after(text: &str, heading: &str) -> Value {
    let kept = text.trim_end();
    let new_text = if kept.is_empty() {
        heading.to_string()
    } else {
        format!("\n\n{heading}")
    };
    json!({"range": {"start": position(text, kept.len()), "end": position(text, text.len())},
           "newText": new_text})
}

/// The position of the byte `at` of `text`, in lines and UTF-16 units.
fn position(text: &str, at: usize) -> Value {
    let before = &text[..at];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map_or(0, |newline| newline + 1);
    json!({"line": line, "character": before[start..].encode_utf16().count()})
}

/// Where the text of `text_edit` ends once it is made.
fn end_of(text_edit: &Value) -> Value {
    let start = &text_edit["range"]["start"];
    let new_text = text_edit["newText"].as_str().unwrap_or_default();
    let end = position(new_text, new_text.len());
    let line = start["line"].as_u64().unwrap_or(0) + end["line"].as_u64().unwrap_or(0);
    let mut character = end["character"].as_u64().unwrap_or(0);
    if end["line"] == 0 {
        character += start["character"].as_u64().unwrap_or(0);
    }
    json!({"line": line, "character": character})
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADING: &str = "# Pay <arg0> coins to <arg1> now\n* ";

    fn gauge_answer(heading: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": 4, "result": [
            {"title": "Create step implementation in Steps.kt", "kind": "quickfix",
             "command": {"title": "Create step implementation in Steps.kt",
                         "command": implement::COMMAND, "arguments": [{"file": "/p/Steps.kt", "code": "STUB"}]}},
            {"title": "Create concept", "command": GAUGE_COMMAND,
             "arguments": [{"conceptName": heading}]},
        ]})
    }

    fn titles(answer: &Value) -> Vec<&str> {
        answer["result"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["title"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn each_concept_file_and_a_new_one_get_a_quick_fix_in_place_of_gauge_s_command() {
        let mut given = gauge_answer(HEADING);
        let files = [
            "/p/specs/concepts/vowels.cpt".to_string(),
            "/p/specs/a.cpt".to_string(),
        ];
        assert!(answer(
            &mut given,
            &files,
            Path::new("/p"),
            Path::new("/p/specs")
        ));
        assert_eq!(
            titles(&given),
            [
                "Create step implementation in Steps.kt",
                "Create concept in a.cpt",
                "Create concept in vowels.cpt",
                "Create concept in a new file",
            ]
        );
        assert_eq!(
            given["result"][2],
            json!({"title": "Create concept in vowels.cpt", "kind": "quickfix",
                   "command": {"title": "Create concept in vowels.cpt", "command": COMMAND,
                               "arguments": [{"conceptName": HEADING,
                                              "conceptFile": "/p/specs/concepts/vowels.cpt",
                                              "dir": "/p/specs"}]}})
        );
        assert_eq!(
            given["result"][3]["command"]["arguments"][0],
            json!({"conceptName": HEADING, "conceptFile": "", "dir": "/p/specs"})
        );
    }

    #[test]
    fn a_project_without_concept_files_gets_the_new_file_only() {
        let mut given = gauge_answer(HEADING);
        assert!(answer(
            &mut given,
            &[],
            Path::new("/p"),
            Path::new("/p/specs")
        ));
        assert_eq!(
            titles(&given),
            [
                "Create step implementation in Steps.kt",
                "Create concept in a new file"
            ]
        );
    }

    #[test]
    fn a_heading_that_names_no_step_gets_no_quick_fix() {
        let mut given = gauge_answer("# \n* ");
        assert!(answer(
            &mut given,
            &["/p/a.cpt".to_string()],
            Path::new("/p"),
            Path::new("/p")
        ));
        assert_eq!(titles(&given), ["Create step implementation in Steps.kt"]);
    }

    #[test]
    fn an_answer_without_gauge_s_command_is_left_alone() {
        let mut none = json!({"jsonrpc": "2.0", "id": 4, "result": null});
        assert!(!answer(&mut none, &[], Path::new("/p"), Path::new("/p")));
        let mut other =
            json!({"jsonrpc": "2.0", "id": 4, "result": [{"title": "T", "command": "c"}]});
        let before = other.clone();
        assert!(!answer(&mut other, &[], Path::new("/p"), Path::new("/p")));
        assert_eq!(other, before);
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
            Some(json!({"result": {"applied": true}}))
        }
        fn show_error(&mut self, message: &str) {
            self.shown.push(message.to_string());
        }
    }

    const SAVED: &str = "# Count <word>\n\n* Vowels in <word>\n";

    fn concept_file() -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vowels.cpt");
        fs::write(&file, SAVED).unwrap();
        let uri = format!("file://{}", file.display());
        (dir, file, uri)
    }

    fn argument(file: &Path) -> Value {
        json!([{"conceptName": HEADING, "conceptFile": file.to_string_lossy(), "dir": "/p/specs"}])
    }

    #[test]
    fn a_saved_file_gets_gauge_s_edit_and_is_shown_at_the_concept_s_step() {
        let (_dir, file, uri) = concept_file();
        let text_edit = json!({"range": {"start": {"line": 0, "character": 0},
                                         "end": {"line": 4, "character": 0}},
                               "newText": format!("{}\n\n{HEADING}", SAVED.trim())});
        let mut daemon = Recorded {
            given: Some(json!({"result": {"changes": {uri.clone(): [text_edit.clone()]}}})),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        // Open in the editor as saved.
        let open = |_: &Path| Some((uri.clone(), SAVED.to_string()));
        create(&mut daemon, &mut editor, &argument(&file), open);
        assert_eq!(
            daemon.asked,
            [(
                "gauge/generateConcept".to_string(),
                argument(&file)[0].clone()
            )]
        );
        assert_eq!(editor.answered, [Value::Null]);
        let caret = json!({"line": 5, "character": 2});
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
        assert_eq!(fs::read_to_string(&file).unwrap(), SAVED);
    }

    #[test]
    fn a_file_with_unsaved_changes_gets_the_heading_after_its_text_as_the_editor_has_it() {
        let (_dir, file, uri) = concept_file();
        let mut daemon = Recorded::default();
        let mut editor = Recorded::default();
        let unsaved = "# Count <word>\n\n* Vowels in <word>\n* Count → <word>\n\n\n";
        let open = |path: &Path| (path == file).then(|| (uri.clone(), unsaved.to_string()));
        create(&mut daemon, &mut editor, &argument(&file), open);
        // Gauge, which reads the file as saved, is not asked.
        assert!(daemon.asked.is_empty());
        assert_eq!(editor.answered, [Value::Null]);
        let text_edit = json!({"range": {"start": {"line": 3, "character": 16},
                                         "end": {"line": 6, "character": 0}},
                               "newText": format!("\n\n{HEADING}")});
        assert_eq!(
            editor.asked[1],
            (
                "workspace/applyEdit".to_string(),
                json!({"label": TITLE, "edit": {"changes": {uri.clone(): [text_edit]}}})
            )
        );
        let caret = json!({"line": 6, "character": 2});
        assert_eq!(
            editor.asked[2].1["selection"],
            json!({"start": caret, "end": caret})
        );
        assert!(editor.shown.is_empty());
        assert_eq!(fs::read_to_string(&file).unwrap(), SAVED);
    }

    #[test]
    fn a_file_with_crlf_line_ends_is_saved_whichever_line_ends_the_editor_sends() {
        let dir = tempfile::tempdir().unwrap();
        let crlf = dir.path().join("crlf.spec");
        let lf = dir.path().join("lf.spec");
        fs::write(&crlf, "# S\r\n## A\r\n* a\r\n").unwrap();
        fs::write(&lf, "# S\n## A\n* a\n").unwrap();
        // Zed sends a CRLF file's text with its `\r\n`.
        assert!(saved(&crlf, "# S\r\n## A\r\n* a\r\n"));
        assert!(saved(&crlf, "# S\n## A\n* a\n"));
        assert!(saved(&lf, "# S\r\n## A\r\n* a\r\n"));
        assert!(!saved(&crlf, "# S\r\n## A\r\n* a\r\n* b\r\n"));
        assert!(!saved(&dir.path().join("none.spec"), "# S\r\n"));
    }

    #[test]
    fn an_empty_file_with_unsaved_changes_gets_the_heading_as_its_text() {
        assert_eq!(
            after("\n \n", HEADING),
            json!({"range": {"start": {"line": 0, "character": 0},
                             "end": {"line": 2, "character": 0}},
                   "newText": HEADING})
        );
    }

    #[test]
    fn a_new_file_is_written_where_gauge_says_then_shown_at_the_concept_s_step() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("concept1.cpt");
        let uri = format!("file://{}", file.display());
        let mut daemon = Recorded {
            given: Some(json!({"result": {"changes": {uri.clone(): [
                {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
                 "newText": HEADING}]}}})),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        let new = json!([{"conceptName": HEADING, "conceptFile": "", "dir": dir.path().to_string_lossy()}]);
        create(&mut daemon, &mut editor, &new, |_: &Path| None);
        assert_eq!(daemon.asked[0].1, new[0]);
        assert_eq!(fs::read_to_string(&file).unwrap(), HEADING);
        let caret = json!({"line": 1, "character": 2});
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
            given: Some(json!({"error": {"code": 0, "message": "Failed to parse request"}})),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        create(
            &mut daemon,
            &mut editor,
            &argument(Path::new("/p/a.cpt")),
            |_: &Path| None,
        );
        assert_eq!(editor.answered, [Value::Null]);
        assert!(editor.asked.is_empty());
        assert_eq!(
            editor.shown,
            ["The concept was not created: Failed to parse request"]
        );
    }

    #[test]
    fn a_position_counts_utf16_units() {
        assert_eq!(position("a\n→😀b", 9), json!({"line": 1, "character": 3}));
    }
}
