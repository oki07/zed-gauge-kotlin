//! Renaming a step with Zed's inline rename. Gauge's daemon renames: it
//! finds the step on the line the rename starts on, rewrites every use in
//! the specifications and concepts, and asks its runner for the edits to
//! the step's implementation ([`crate::refactor`]). The helper adds three
//! things around it.
//!
//! - The range Zed offers for editing. Gauge's language server answers no
//!   `textDocument/prepareRename`, and without it Zed offers the word at
//!   the caret and sends that word as the step's new text. The helper
//!   answers it with the step's text on its line, as written, without the
//!   `*`; elsewhere, a concept's heading included, with none, so Zed does
//!   not start a rename.
//! - A rename refused while a specification or a concept the editor has
//!   open differs from its file. Gauge finds the step in the editor's text
//!   but reads every file it rewrites from disk, so its edits would place
//!   text computed from the saved file into the changed one. It is refused
//!   when Zed prepares it, before Zed opens a field for the new text, which
//!   would be lost; and again when the rename comes, for a file changed
//!   meanwhile.
//! - Where each of Gauge's edits to a specification or a concept ends. Gauge
//!   replaces a step from the start of its line to the length of the step
//!   as Gauge itself would write it, counted in bytes: short of the line's
//!   end when the step is indented or has more than one space after its
//!   `*`, which would leave the end of the old text behind, and one line
//!   too far for a step with a table right below it, whose table Gauge
//!   writes after an empty line. The helper ends each such edit at the end
//!   of the step as it is written, its table included, as the extension's
//!   grammar (tree-sitter-gauge) reads it, and never on a later line than
//!   Gauge's: what the grammar keeps with a step besides its table, such as
//!   tags below it, is not Gauge's to replace.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tree_sitter::{Node, Parser, Tree};

use crate::columns;
use crate::router::path_of;

/// The error code of a refused rename: the protocol's "the request failed".
const REQUEST_FAILED: i64 = -32803;

/// Declares in the daemon's answer to `initialize` that the helper prepares
/// a rename, when the daemon renames. False when the message is no such
/// answer.
pub fn declare(answer: &mut Value) -> bool {
    match answer.pointer_mut("/result/capabilities") {
        Some(Value::Object(capabilities)) => {
            if capabilities.get("renameProvider") == Some(&json!(true)) {
                capabilities.insert(
                    "renameProvider".to_string(),
                    json!({"prepareProvider": true}),
                );
            }
            true
        }
        _ => false,
    }
}

/// The helper's answers to the editor's `textDocument/prepareRename` in a
/// specification or a concept, whose text `text_of` gives: the range of
/// the step's text on the line asked about, or none. None as well while
/// the files `unsaved` gives are not saved, after the message that shows
/// the editor why: Zed shows an error answer only as its own "Prepare
/// rename via gauge failed", and opens no field for none. `None` when the
/// message is no such request.
pub fn prepare(
    message: &Value,
    text_of: impl FnOnce(&str) -> Option<String>,
    unsaved: impl FnOnce() -> Vec<String>,
) -> Option<Vec<Value>> {
    if message.get("method")? != "textDocument/prepareRename" {
        return None;
    }
    let id = message.get("id")?;
    let params = &message["params"];
    let uri = params["textDocument"]["uri"].as_str()?;
    language(uri)?;
    let line = params["position"]["line"].as_u64()?;
    let range = text_of(uri).and_then(|text| step_text(uri, &text, line));
    let answer = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
    let Some((start, end)) = range else {
        return Some(vec![answer(Value::Null)]);
    };
    let unsaved = unsaved();
    if !unsaved.is_empty() {
        return Some(vec![shown(&save_first(&unsaved)), answer(Value::Null)]);
    }
    Some(vec![answer(json!({
        "start": {"line": line, "character": start},
        "end": {"line": line, "character": end},
    }))])
}

/// The specifications and concepts among the editor's open `documents`
/// (URI and text) whose text is not their file's, as paths under `root`.
pub fn unsaved<'a>(
    documents: impl Iterator<Item = (&'a str, &'a str)>,
    root: &Path,
) -> Vec<String> {
    // A file's `\r\n` may reach the helper as `\n`: they count as one.
    let lines = |text: &str| text.replace("\r\n", "\n");
    documents
        .filter(|(uri, _)| language(uri).is_some())
        .filter_map(|(uri, text)| {
            let path = path_of(uri)?;
            let saved = fs::read_to_string(&path).ok();
            (saved.map(|saved| lines(&saved)) != Some(lines(text)))
                .then(|| under(&path, root).display().to_string())
        })
        .collect()
}

/// `path` under `root`, also when one of them is named through a link, as
/// a temporary folder is on macOS; else `path` itself.
pub fn under(path: &Path, root: &Path) -> PathBuf {
    if let Ok(relative) = path.strip_prefix(root) {
        return relative.to_path_buf();
    }
    let real = |path: &Path| fs::canonicalize(path).ok();
    path.parent()
        .and_then(real)
        .zip(path.file_name())
        .zip(real(root))
        .and_then(|((folder, name), root)| {
            Some(folder.join(name).strip_prefix(root).ok()?.to_path_buf())
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// The answer to the editor's rename request `request` while the files
/// `unsaved` are not saved, and the message that shows the editor why.
pub fn refused(request: &Value, unsaved: &[String]) -> (Value, Value) {
    let message = save_first(unsaved);
    (
        json!({"jsonrpc": "2.0", "id": request["id"],
               "error": {"code": REQUEST_FAILED, "message": message}}),
        shown(&message),
    )
}

/// Why a rename is refused while the files `unsaved` are not saved.
fn save_first(unsaved: &[String]) -> String {
    let files = match unsaved {
        [one] => one.clone(),
        [first @ .., last] if unsaved.len() <= 3 => format!("{} and {last}", first.join(", ")),
        _ => format!("{} and {} more", unsaved[..2].join(", "), unsaved.len() - 2),
    };
    format!(
        "Save {files} first: Gauge renames a step in the specifications and concepts as they \
         are saved."
    )
}

/// The message that shows the editor `message` as an error.
fn shown(message: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "window/showMessage",
           "params": {"type": 1, "message": message}})
}

/// Ends each of the daemon's edits to a specification or a concept in its
/// answer to a rename at the end of the step it replaces, as written in the
/// file's text that `text_of` gives. False when the answer has no such
/// edit, and it is left as it is.
pub fn answer(answer: &mut Value, text_of: impl Fn(&str) -> Option<String>) -> bool {
    let Some(Value::Object(changes)) = answer.pointer_mut("/result/changes") else {
        return false;
    };
    let mut changed = false;
    for (uri, edits) in changes.iter_mut() {
        let (Some(_), Value::Array(edits)) = (language(uri), edits) else {
            continue;
        };
        let Some(text) = text_of(uri) else {
            continue;
        };
        let Some(tree) = parse(uri, &text) else {
            continue;
        };
        for edit in edits {
            let range = &mut edit["range"];
            let (Some(line), Some(0), Some(gauge_last)) = (
                range["start"]["line"].as_u64(),
                range["start"]["character"].as_u64(),
                range["end"]["line"].as_u64(),
            ) else {
                continue;
            };
            if let Some((last, end)) = step_end(&tree, &text, line, gauge_last) {
                range["end"] = json!({"line": last, "character": end});
                changed = true;
            }
        }
    }
    changed
}

/// The grammar of the document `uri`: a concept's when its name ends in
/// `.cpt`, a specification's when it ends in `.spec`, as Gauge tells them
/// apart.
fn language(uri: &str) -> Option<tree_sitter::Language> {
    if uri.ends_with(".cpt") {
        Some(tree_sitter_gauge::CONCEPT_LANGUAGE.into())
    } else if uri.ends_with(".spec") {
        Some(tree_sitter_gauge::LANGUAGE.into())
    } else {
        None
    }
}

fn parse(uri: &str, text: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&language(uri)?).ok()?;
    parser.parse(text, None)
}

/// The step whose `*` is on `line`.
fn step_on(node: Node, line: usize) -> Option<Node> {
    if node.kind() == "step" {
        let marker = node
            .child(0)
            .filter(|marker| marker.kind() == "step_marker")?;
        return (marker.start_position().row == line).then_some(node);
    }
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).collect();
    children
        .into_iter()
        .filter(|child| child.start_position().row <= line && line <= child.end_position().row)
        .find_map(|child| step_on(child, line))
}

/// Where the text of the step on `line` is on it, from its first character
/// after the `*` to its last, in UTF-16 code units; `None` when no step is
/// there, or it has no text.
fn step_text(uri: &str, text: &str, line: u64) -> Option<(u64, u64)> {
    let tree = parse(uri, text)?;
    let row = usize::try_from(line).ok()?;
    let step = step_on(tree.root_node(), row)?;
    let marker_end = step.child(0)?.end_position().column;
    let written = columns::line_of(text, line)?;
    let rest = written.get(marker_end..)?;
    let start = marker_end + (rest.len() - rest.trim_start().len());
    let end = marker_end + rest.trim_end().len();
    (start < end).then(|| {
        (
            columns::to_units(written, start as u64),
            columns::to_units(written, end as u64),
        )
    })
}

/// The last line of the step whose `*` is on `line`, its table included,
/// but not later than `at_most`, and that line's length in UTF-16 code
/// units.
fn step_end(tree: &Tree, text: &str, line: u64, at_most: u64) -> Option<(u64, u64)> {
    let step = step_on(tree.root_node(), usize::try_from(line).ok()?)?;
    let mut cursor = step.walk();
    let table = step
        .named_children(&mut cursor)
        .find(|child| child.kind() == "table");
    let last_row = match table {
        Some(table) => {
            let end = table.end_position();
            if end.column == 0 && end.row > table.start_position().row {
                end.row - 1
            } else {
                end.row
            }
        }
        None => step.start_position().row,
    }
    .min(usize::try_from(at_most).ok()?);
    let last = (usize::try_from(line).ok()?..=last_row)
        .rev()
        .find(|row| columns::line_of(text, *row as u64).is_some_and(|l| !l.trim().is_empty()))?
        as u64;
    let written = columns::line_of(text, last)?;
    Some((last, columns::to_units(written, written.len() as u64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "# Shop\n\n## Buy\n\n* Buy \"milk\" now\n   *   Pack the books 📚 into <box>  \n* Count these\n   |a|b|\n   |-|-|\n   |1|2|\n* Pay\n* Count those\n\n   |a|\n   |-|\n   |1|\n* Leave\nTags: late\n";

    fn prepared(uri: &str, text: &str, line: u64) -> Value {
        let request = json!({"jsonrpc": "2.0", "id": 7, "method": "textDocument/prepareRename",
                             "params": {"textDocument": {"uri": uri},
                                        "position": {"line": line, "character": 0}}});
        let answers = prepare(&request, |_| Some(text.to_string()), Vec::new).expect("an answer");
        let [answer] = answers.as_slice() else {
            panic!("{answers:?}");
        };
        assert_eq!(answer["id"], 7);
        answer["result"].clone()
    }

    fn range(line: u64, start: u64, end: u64) -> Value {
        json!({"start": {"line": line, "character": start}, "end": {"line": line, "character": end}})
    }

    #[test]
    fn the_whole_step_text_is_offered_as_written_without_its_marker() {
        let uri = "file:///p/specs/a.spec";
        assert_eq!(prepared(uri, SPEC, 4), range(4, 2, 16));
        // Indented, more spaces after `*` and at the end, an emoji: two
        // code units.
        assert_eq!(prepared(uri, SPEC, 5), range(5, 7, 35));
        assert_eq!(prepared(uri, SPEC, 6), range(6, 2, 13));
    }

    #[test]
    fn no_rename_is_offered_off_a_step() {
        let uri = "file:///p/specs/a.spec";
        for line in [0, 1, 2, 7, 9, 40] {
            assert_eq!(prepared(uri, SPEC, line), Value::Null, "line {line}");
        }
        assert_eq!(prepared(uri, "# A\n\n## B\n* \n", 3), Value::Null);
        let concept = "# Count <word>\n\n* Vowels of <word>\n";
        let cpt = "file:///p/specs/c.cpt";
        assert_eq!(prepared(cpt, concept, 0), Value::Null);
        assert_eq!(prepared(cpt, concept, 2), range(2, 2, 18));
    }

    #[test]
    fn only_specifications_and_concepts_are_prepared_here() {
        let request = json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/prepareRename",
                             "params": {"textDocument": {"uri": "file:///p/A.kt"},
                                        "position": {"line": 0, "character": 0}}});
        assert_eq!(prepare(&request, |_| Some("* a".into()), Vec::new), None);
        let other = json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/rename",
                           "params": {"textDocument": {"uri": "file:///p/a.spec"}}});
        assert_eq!(prepare(&other, |_| Some("* a".into()), Vec::new), None);
    }

    #[test]
    fn no_rename_is_prepared_while_a_file_is_not_saved() {
        let request = |line: u64| {
            json!({"jsonrpc": "2.0", "id": 9, "method": "textDocument/prepareRename",
                   "params": {"textDocument": {"uri": "file:///p/specs/a.spec"},
                              "position": {"line": line, "character": 3}}})
        };
        let unsaved = || vec!["specs/b.spec".to_string()];
        let message = "Save specs/b.spec first: Gauge renames a step in the specifications and \
                       concepts as they are saved.";
        assert_eq!(
            prepare(&request(4), |_| Some(SPEC.to_string()), unsaved),
            Some(vec![
                json!({"jsonrpc": "2.0", "method": "window/showMessage",
                       "params": {"type": 1, "message": message}}),
                json!({"jsonrpc": "2.0", "id": 9, "result": null}),
            ])
        );
        // Off a step nothing would be renamed: nothing is said.
        let off = prepare(
            &request(2),
            |_| Some(SPEC.to_string()),
            || panic!("the files were looked at"),
        );
        assert_eq!(
            off,
            Some(vec![json!({"jsonrpc": "2.0", "id": 9, "result": null})])
        );
    }

    #[test]
    fn preparation_is_declared_where_gauge_renames() {
        let mut answer = json!({"id": 1, "result": {"capabilities": {"renameProvider": true}}});
        assert!(declare(&mut answer));
        assert_eq!(
            answer["result"]["capabilities"]["renameProvider"],
            json!({"prepareProvider": true})
        );
        let mut none = json!({"id": 1, "result": {"capabilities": {}}});
        assert!(declare(&mut none));
        assert_eq!(none["result"]["capabilities"], json!({}));
        assert!(!declare(&mut json!({"id": 1, "result": null})));
    }

    #[test]
    fn an_open_specification_or_concept_unlike_its_file_is_unsaved() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("specs")).unwrap();
        fs::write(root.join("specs/same.spec"), "* a\r\n* b\r\n").unwrap();
        fs::write(root.join("specs/changed.spec"), "* a\n").unwrap();
        fs::write(root.join("specs/c.cpt"), "# C\n* a\n").unwrap();
        fs::write(root.join("Steps.kt"), "").unwrap();
        let uri = |name: &str| format!("file://{}", root.join(name).display());
        let open = [
            (uri("specs/same.spec"), "* a\n* b\n"),
            (uri("specs/changed.spec"), "* a\n* b\n"),
            (uri("specs/c.cpt"), "# C\n* a\n"),
            (uri("specs/new.spec"), "* a\n"),
            (uri("Steps.kt"), "changed"),
        ];
        let documents = open.iter().map(|(uri, text)| (uri.as_str(), *text));
        assert_eq!(
            unsaved(documents, root),
            ["specs/changed.spec", "specs/new.spec"]
        );
    }

    #[test]
    fn a_refused_rename_names_the_files_to_save() {
        let request = json!({"jsonrpc": "2.0", "id": 4, "method": "textDocument/rename"});
        let files = |n: usize| {
            (1..=n)
                .map(|i| format!("specs/{i}.spec"))
                .collect::<Vec<_>>()
        };
        let (answer, shown) = refused(&request, &files(1));
        let message = "Save specs/1.spec first: Gauge renames a step in the specifications and \
                       concepts as they are saved.";
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 4, "error": {"code": -32803, "message": message}})
        );
        assert_eq!(
            shown,
            json!({"jsonrpc": "2.0", "method": "window/showMessage",
                   "params": {"type": 1, "message": message}})
        );
        let said = |n| refused(&request, &files(n)).1["params"]["message"].clone();
        assert!(
            said(3)
                .as_str()
                .unwrap()
                .starts_with("Save specs/1.spec, specs/2.spec and specs/3.spec first")
        );
        assert!(
            said(5)
                .as_str()
                .unwrap()
                .starts_with("Save specs/1.spec, specs/2.spec and 3 more first")
        );
    }

    #[test]
    fn gauge_s_edits_end_where_the_step_ends_as_written() {
        let spec = "file:///p/specs/a.spec";
        let kotlin = "file:///p/Steps.kt";
        let edit = |line: u64, end_line: u64, end: u64| {
            json!({"range": {"start": {"line": line, "character": 0},
                             "end": {"line": end_line, "character": end}},
                   "newText": "* new"})
        };
        let mut answer = json!({"id": 3, "result": {"changes": {
            // Gauge ends the indented step short of its line's end, the
            // table one line too far, and counts the emoji in bytes.
            // Its edit of a table after an empty line, as Gauge writes it,
            // ends right; the tags below a step are not the step's.
            spec: [edit(4, 4, 14), edit(5, 5, 33), edit(6, 10, 7), edit(11, 15, 6),
                   edit(16, 16, 7)],
            kotlin: [edit(4, 4, 14)],
        }}});
        assert!(super::answer(&mut answer, |uri| (uri == spec).then(|| SPEC.to_string())));
        assert_eq!(
            answer["result"]["changes"][spec],
            json!([
                edit(4, 4, 16),
                edit(5, 5, 37),
                edit(6, 9, 8),
                edit(11, 15, 6),
                edit(16, 16, 7)
            ])
        );
        assert_eq!(answer["result"]["changes"][kotlin], json!([edit(4, 4, 14)]));
        let mut error = json!({"id": 3, "error": {"code": 0, "message": "no"}});
        assert!(!super::answer(&mut error, |_| Some(SPEC.to_string())));
    }
}
