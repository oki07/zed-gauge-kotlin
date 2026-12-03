//! "Extract concept": a code action on steps selected in a specification
//! that moves them into a new concept, one for each concept file of the
//! project and one for a new file, and what is done when the editor runs
//! one.
//!
//! Gauge's language server cannot extract a concept; its older API
//! ([`crate::api`]) can, and Gauge's plugin for IntelliJ used it. The helper
//! asks it as that plugin did: each step as written, with its table, the
//! file and its first and last line, the concept file and the concept's
//! name, and other uses of the same steps left alone. Gauge writes both
//! files itself, on disk: the concept at the end of the concept file (a new
//! one is made), and one step that uses it in place of the selected lines.
//! Zed reloads them, as it does any file changed on disk that it holds
//! without unsaved changes.
//!
//! IntelliJ asks for the concept's name in a dialog. Zed has none, so the
//! concept is named `New concept`, followed by each dynamic parameter
//! (`<word>`) the steps use, which the concept's steps then still have;
//! `New concept 2` and so on when Gauge already has a concept by that name.
//! The caret is then put on the new step, where `editor: rename` (F2)
//! renames the concept and every use of it ([`crate::rename`]).
//!
//! What can be extracted is read with the extension's grammar
//! (tree-sitter-gauge): the action is offered for a selection whose lines,
//! but blank ones, are each a step's own line or a row of its table, and
//! when it runs it takes the steps from the lines as they are then. A step
//! with a multi-line parameter (`"""`) is not offered: Gauge's request has
//! no place for one. Gauge reads the specification and the concept file
//! from disk, so the action is refused while Zed holds either with unsaved
//! changes. Gauge (1.6.38) cannot extract from a concept file, which it
//! reads as a specification that has no scenario, so nothing is offered
//! there.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tree_sitter::{Node, Parser};

use crate::api::Ask;
use crate::columns;
use crate::concept;
use crate::convert;
use crate::gauge_messages::api_message::ApiMessageType;
use crate::gauge_messages::{
    ApiMessage, ExtractConceptRequest, GetAllConceptsRequest, Step, TextInfo,
};
use crate::implement::{self, Editor};
use crate::references::Daemon;
use crate::rename;
use crate::router::path_of;

/// The command of the helper's code actions.
pub const COMMAND: &str = "gauge-kotlin.extractConcept";

const TITLE: &str = "Extract concept";

/// The kind of these code actions. Zed leaves an action out when the
/// request asks for other kinds, as before a save.
const KIND: &str = "refactor.extract";

/// The name the new concept is given, to be renamed.
const NAME: &str = "New concept";

/// How long Zed may take to reload the specification Gauge changed before
/// the caret is put on the new step anyway.
const RELOAD_LIMIT: Duration = Duration::from_secs(5);

const RELOAD_POLL: Duration = Duration::from_millis(50);

/// The editor's documents, as the helper last heard of them.
pub trait Open {
    /// The text of the open document `uri`.
    fn text(&self, uri: &str) -> Option<String>;
    /// The text of the open document for the file `path`.
    fn file(&self, path: &Path) -> Option<String>;
}

/// The steps of a selection, as Gauge is to get them.
#[derive(Debug, PartialEq)]
struct Selection {
    /// The line of the first step, from 0.
    first: usize,
    /// The last line of the last step, its table included.
    last: usize,
    steps: Vec<Extracted>,
    /// The dynamic parameters the steps use, each once, in order.
    parameters: Vec<String>,
}

#[derive(Debug, PartialEq)]
struct Extracted {
    /// The step's text after its `*`.
    name: String,
    /// The rows of its table, as written; empty when it has none.
    table: String,
}

/// A step of the grammar's tree.
struct Found {
    /// The line of its `*`.
    line: usize,
    /// The first and last line of its table.
    table: Option<(usize, usize)>,
    /// Its last line that is not blank.
    last: usize,
    /// Whether it has a multi-line parameter.
    docstring: bool,
    name: String,
    parameters: Vec<String>,
}

impl Found {
    /// Whether `line` is the step's own line or a row of its table.
    fn owns(&self, line: usize) -> bool {
        line == self.line
            || self
                .table
                .is_some_and(|(first, last)| (first..=last).contains(&line))
    }
}

/// What the editor's code action request `request` on a document whose
/// text is `text` offers to extract: the document and the range, which
/// the action's command is given; `None` when it offers nothing.
pub fn offer(request: &Value, text: &str) -> Option<Value> {
    let params = &request["params"];
    let uri = params["textDocument"]["uri"].as_str()?;
    let range = &params["range"];
    selection(uri, text, range)?;
    Some(json!({"uri": uri, "range": range}))
}

/// Adds the helper's actions for `offer` to the daemon's answer to a code
/// action request: one for each of the concept files `files` (paths, as
/// `gauge/getImplFiles` gives them), named as [`implement::listed`] names
/// them, then one for a new file.
pub fn answer(answer: &mut Value, offer: &Value, files: &[String], project: &Path) {
    let action = |title: String, file: &str| {
        let mut argument = offer.clone();
        argument["conceptFile"] = json!(file);
        json!({"title": title, "kind": KIND,
               "command": {"title": title, "command": COMMAND, "arguments": [argument]}})
    };
    let mut actions: Vec<Value> = implement::listed(files, project)
        .iter()
        .map(|(file, shown)| action(format!("{TITLE} into {shown}"), file))
        .collect();
    actions.push(action(format!("{TITLE} into a new file"), ""));
    convert::answer(answer, &actions);
}

/// Runs the helper's command with the editor's `arguments`: answers the
/// editor, has Gauge, started with `start`, extract the steps of the
/// selection into a concept, and puts the caret on the step that took their
/// place. `daemon` names a new concept file; `project` is the project's
/// folder.
pub fn run<A: Ask>(
    daemon: &mut impl Daemon,
    editor: &mut impl Editor,
    open: &impl Open,
    project: &Path,
    arguments: &Value,
    start: impl FnOnce() -> Result<A, String>,
) {
    editor.answer(Value::Null);
    let argument = &arguments[0];
    match extract(daemon, open, project, argument, start) {
        Ok((uri, path, line)) => {
            reloaded(open, &uri, &path);
            let caret = json!({"line": line, "character": 2});
            editor.ask(
                "window/showDocument",
                json!({"uri": uri, "takeFocus": true,
                       "selection": {"start": caret, "end": caret}}),
            );
        }
        Err(reason) => editor.show_error(&reason),
    }
}

/// Has Gauge extract the selection that `argument` names. Gives the
/// specification's URI and path, and the line of the new step.
fn extract<A: Ask>(
    daemon: &mut impl Daemon,
    open: &impl Open,
    project: &Path,
    argument: &Value,
    start: impl FnOnce() -> Result<A, String>,
) -> Result<(String, PathBuf, usize), String> {
    let failed = |reason: &str| format!("The concept was not extracted: {reason}");
    let (Some(uri), Some(file)) = (argument["uri"].as_str(), argument["conceptFile"].as_str())
    else {
        return Err(failed("the request names no file"));
    };
    let path = path_of(uri).ok_or_else(|| failed("the specification is not a file"))?;
    let text = open
        .text(uri)
        .ok_or_else(|| failed("the specification is not open"))?;
    let selection = selection(uri, &text, &argument["range"])
        .ok_or_else(|| failed("the selection no longer holds only steps"))?;
    let mut unsaved = Vec::new();
    if !concept::saved(&path, &text) {
        unsaved.push(rename::under(&path, project).display().to_string());
    }
    if !file.is_empty()
        && let Some(text) = open.file(Path::new(file))
        && !concept::saved(Path::new(file), &text)
    {
        unsaved.push(
            rename::under(Path::new(file), project)
                .display()
                .to_string(),
        );
    }
    if !unsaved.is_empty() {
        return Err(format!(
            "Save {} first: Gauge extracts a concept from the files as they are saved.",
            unsaved.join(" and ")
        ));
    }
    let target = if file.is_empty() {
        new_file(daemon, path.parent().unwrap_or(project)).map_err(|reason| failed(&reason))?
    } else {
        PathBuf::from(file)
    };
    let mut gauge = start().map_err(|reason| failed(&reason))?;
    ask_gauge(&mut gauge, &selection, &path, &target).map_err(|reason| failed(&reason))?;
    Ok((uri.to_string(), path, selection.first))
}

/// The concept file Gauge would make for a new concept in `folder`:
/// `concept1.cpt`, or the first of `concept2.cpt` and so on that is free,
/// as its language server names one.
fn new_file(daemon: &mut impl Daemon, folder: &Path) -> Result<PathBuf, String> {
    let asked = daemon.ask(
        "gauge/generateConcept",
        json!({"conceptName": format!("# {NAME}\n* "), "conceptFile": "",
               "dir": folder.to_string_lossy()}),
    );
    let (uri, _) = implement::result_of(asked).and_then(|edit| implement::one_edit(&edit))?;
    path_of(&uri).ok_or_else(|| format!("Gauge named no file: {uri}"))
}

/// Asks Gauge for the concepts it has, then to extract `selection` of the
/// specification `source` into a concept named after the first of them
/// that is free, in the concept file `target`.
fn ask_gauge(
    gauge: &mut impl Ask,
    selection: &Selection,
    source: &Path,
    target: &Path,
) -> Result<(), String> {
    let concepts = gauge.ask(ApiMessage {
        message_type: ApiMessageType::GetAllConceptsRequest.into(),
        all_concepts_request: Some(GetAllConceptsRequest {}),
        ..ApiMessage::default()
    })?;
    let taken: Vec<String> = concepts
        .all_concepts_response
        .ok_or_else(|| error_of(concepts.error.as_ref()))?
        .concepts
        .iter()
        .filter_map(|concept| concept.step_value.as_ref())
        .map(|value| value.step_value.trim().to_string())
        .collect();
    let line = |number: usize| i32::try_from(number + 1).unwrap_or(i32::MAX);
    let request = ExtractConceptRequest {
        concept_name: Some(Step {
            name: free_name(&selection.parameters, &taken),
            ..Step::default()
        }),
        steps: selection
            .steps
            .iter()
            .map(|step| Step {
                name: step.name.clone(),
                table: step.table.clone(),
                param_table_name: String::new(),
            })
            .collect(),
        change_across_project: false,
        concept_file_name: target.to_string_lossy().into_owned(),
        selected_text_info: Some(TextInfo {
            file_name: source.to_string_lossy().into_owned(),
            starting_line_no: line(selection.first),
            end_line_no: line(selection.last),
        }),
    };
    let answer = gauge.ask(ApiMessage {
        message_type: ApiMessageType::ExtractConceptRequest.into(),
        extract_concept_request: Some(request),
        ..ApiMessage::default()
    })?;
    match answer.extract_concept_response {
        Some(response) if response.is_success => Ok(()),
        Some(response) if !response.error.is_empty() => Err(response.error),
        _ => Err(error_of(answer.error.as_ref())),
    }
}

/// Why Gauge gave no answer of the kind asked for.
fn error_of(error: Option<&crate::gauge_messages::ErrorResponse>) -> String {
    error
        .map(|error| error.error.clone())
        .filter(|error| !error.is_empty())
        .unwrap_or_else(|| "Gauge gave no answer".to_string())
}

/// The concept's name: [`NAME`], or `NAME 2` and so on, whichever Gauge has
/// no concept of yet (`taken`, their texts with each parameter as `{}`),
/// followed by `parameters`.
fn free_name(parameters: &[String], taken: &[String]) -> String {
    let named = |number: usize| match number {
        1 => NAME.to_string(),
        _ => format!("{NAME} {number}"),
    };
    let number = (1..)
        .find(|number| {
            let value = format!("{}{}", named(*number), " {}".repeat(parameters.len()));
            !taken.contains(&value)
        })
        .unwrap_or(1);
    parameters.iter().fold(named(number), |name, parameter| {
        format!("{name} <{parameter}>")
    })
}

/// Waits until the editor's text of `uri` is the text of its file `path`:
/// Zed has reloaded it after Gauge changed it.
fn reloaded(open: &impl Open, uri: &str, path: &Path) {
    let started = Instant::now();
    while started.elapsed() < RELOAD_LIMIT {
        if let Some(text) = open.text(uri)
            && concept::saved(path, &text)
        {
            return;
        }
        thread::sleep(RELOAD_POLL);
    }
}

/// The steps that the selection `range` of the specification `uri`, whose
/// text is `text`, holds: `None` unless it is not empty, holds a step, and
/// every line from its first step to its last, and every line selected,
/// is blank, a step's own line or a row of that step's table.
fn selection(uri: &str, text: &str, range: &Value) -> Option<Selection> {
    if !uri.ends_with(".spec") || range["start"] == range["end"] {
        return None;
    }
    let row = |position: &Value| usize::try_from(position["line"].as_u64()?).ok();
    let start = row(&range["start"])?;
    let end = row(&range["end"])?;
    // A selection of whole lines ends at the start of the next.
    let end = if range["end"]["character"] == 0 && end > start {
        end - 1
    } else {
        end
    };
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_gauge::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(text, None)?;
    let mut found = Vec::new();
    steps(tree.root_node(), text, &mut found);
    found.retain(|step| step.line <= end && start <= step.last);
    let (first, last) = (found.first()?.line, found.last()?.last);
    let blank =
        |line: usize| columns::line_of(text, line as u64).is_none_or(|l| l.trim().is_empty());
    let held = (start.min(first)..=end.max(last))
        .all(|line| blank(line) || found.iter().any(|step| step.owns(line)));
    if !held
        || found
            .iter()
            .any(|step| step.docstring || step.name.is_empty())
    {
        return None;
    }
    let mut parameters: Vec<String> = Vec::new();
    for parameter in found.iter().flat_map(|step| &step.parameters) {
        if !parameters.contains(parameter) {
            parameters.push(parameter.clone());
        }
    }
    let steps = found
        .into_iter()
        .map(|step| Extracted {
            name: step.name,
            table: step.table.map_or_else(String::new, |(first, last)| {
                (first..=last)
                    .filter_map(|line| columns::line_of(text, line as u64))
                    .map(|line| format!("{line}\n"))
                    .collect()
            }),
        })
        .collect();
    Some(Selection {
        first,
        last,
        steps,
        parameters,
    })
}

/// The steps from `node` down, in order, into `found`.
fn steps(node: Node, text: &str, found: &mut Vec<Found>) {
    if node.kind() == "step" {
        if let Some(step) = step(node, text) {
            found.push(step);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        steps(child, text, found);
    }
}

/// The grammar's step `node`, read.
fn step(node: Node, text: &str) -> Option<Found> {
    let marker = node.child(0).filter(|m| m.kind() == "step_marker")?;
    let line = marker.start_position().row;
    let written = columns::line_of(text, line as u64)?;
    let name = written
        .get(marker.end_position().column..)?
        .trim()
        .to_string();
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).collect();
    let table = children
        .iter()
        .find(|child| child.kind() == "table")
        .map(|table| {
            let end = table.end_position();
            let last = if end.column == 0 && end.row > table.start_position().row {
                end.row - 1
            } else {
                end.row
            };
            (table.start_position().row, last)
        });
    let last = (line..=table.map_or(line, |(_, last)| last))
        .rev()
        .find(|row| columns::line_of(text, *row as u64).is_some_and(|l| !l.trim().is_empty()))
        .unwrap_or(line);
    let parameters = children
        .iter()
        .filter(|child| child.kind() == "dynamic_parameter" && child.start_position().row == line)
        // Closed: its text between `<` and `>`, its own nodes.
        .filter(|parameter| {
            parameter.child_count() >= 2
                && parameter
                    .child(parameter.child_count() - 1)
                    .is_some_and(|closing| closing.kind() == ">")
        })
        .filter_map(|parameter| {
            text.get(parameter.start_byte() + 1..parameter.end_byte() - 1)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        // A special parameter takes a file's text or a table from a file,
        // and is no parameter of the concept.
        .filter(|name| !name.starts_with("file:") && !name.starts_with("table:"))
        .collect();
    Some(Found {
        line,
        table,
        last,
        docstring: children.iter().any(|child| child.kind() == "docstring"),
        name,
        parameters,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gauge_messages::{
        ConceptInfo, ExtractConceptResponse, GetAllConceptsResponse, ProtoStepValue,
    };
    use std::cell::RefCell;
    use std::fs;

    const SPEC: &str = "\
# Vowels

## Words

* Vowels in English language are \"aeiou\".

* The word <word> has <count> vowels.
A comment
* These words have these vowel counts
   |word  |count|
   |------|-----|
   |gauge |3    |

* Read <file:notes.txt> and <word>
* Say
\"\"\"
text
\"\"\"
";

    const URI: &str = "file:///p/specs/vowels.spec";

    fn range(start: (u64, u64), end: (u64, u64)) -> Value {
        json!({"start": {"line": start.0, "character": start.1},
               "end": {"line": end.0, "character": end.1}})
    }

    fn of(start: (u64, u64), end: (u64, u64)) -> Option<Selection> {
        selection(URI, SPEC, &range(start, end))
    }

    fn names(selection: &Selection) -> Vec<&str> {
        selection.steps.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn two_steps_and_the_blank_line_between_them_are_extracted() {
        let selection = of((4, 0), (6, 36)).unwrap();
        assert_eq!((selection.first, selection.last), (4, 6));
        assert_eq!(
            names(&selection),
            [
                "Vowels in English language are \"aeiou\".",
                "The word <word> has <count> vowels."
            ]
        );
        assert_eq!(selection.parameters, ["word", "count"]);
        assert!(selection.steps.iter().all(|step| step.table.is_empty()));
    }

    #[test]
    fn a_selection_of_whole_lines_ends_before_the_line_it_ends_at() {
        let selection = of((4, 0), (7, 0)).unwrap();
        assert_eq!((selection.first, selection.last), (4, 6));
        // Blank lines around the steps may be selected.
        assert_eq!(of((3, 0), (6, 5)).unwrap().first, 4);
    }

    #[test]
    fn a_part_of_a_step_is_the_whole_step() {
        let selection = of((4, 5), (4, 9)).unwrap();
        assert_eq!((selection.first, selection.last), (4, 4));
    }

    #[test]
    fn nothing_but_steps_is_extracted() {
        // The comment under the second step.
        assert_eq!(of((6, 0), (8, 3)), None);
        // The scenario's heading.
        assert_eq!(of((2, 0), (4, 3)), None);
        // An empty selection, the caret on a step.
        assert_eq!(of((4, 3), (4, 3)), None);
        // Blank lines only.
        assert_eq!(of((3, 0), (3, 0)), None);
        assert_eq!(
            selection("file:///p/c.cpt", SPEC, &range((4, 0), (6, 3))),
            None
        );
    }

    #[test]
    fn a_step_takes_its_table_along() {
        let selection = of((8, 0), (8, 10)).unwrap();
        assert_eq!((selection.first, selection.last), (8, 11));
        assert_eq!(
            selection.steps,
            [Extracted {
                name: "These words have these vowel counts".to_string(),
                table: "   |word  |count|\n   |------|-----|\n   |gauge |3    |\n".to_string(),
            }]
        );
        // From a row of the table, the step is selected too.
        assert_eq!(of((10, 3), (13, 4)).unwrap().first, 8);
    }

    #[test]
    fn a_special_parameter_is_not_the_concept_s() {
        let selection = of((13, 0), (13, 3)).unwrap();
        assert_eq!(selection.parameters, ["word"]);
    }

    #[test]
    fn a_step_with_a_multi_line_parameter_is_not_extracted() {
        assert_eq!(of((14, 0), (14, 3)), None);
    }

    #[test]
    fn the_offer_names_the_document_and_the_range() {
        let request = json!({"id": 3, "method": "textDocument/codeAction", "params": {
            "textDocument": {"uri": URI}, "range": range((4, 0), (7, 0)),
            "context": {"diagnostics": []}}});
        assert_eq!(
            offer(&request, SPEC),
            Some(json!({"uri": URI, "range": range((4, 0), (7, 0))}))
        );
    }

    #[test]
    fn each_concept_file_and_a_new_one_get_an_action() {
        let offer = json!({"uri": URI, "range": range((4, 0), (7, 0))});
        let mut given = json!({"jsonrpc": "2.0", "id": 3, "result": null});
        let files = ["/p/specs/concepts/vowels.cpt".to_string()];
        answer(&mut given, &offer, &files, Path::new("/p"));
        let argument =
            |file: &str| json!([{"uri": URI, "range": range((4, 0), (7, 0)), "conceptFile": file}]);
        assert_eq!(
            given["result"],
            json!([
                {"title": "Extract concept into vowels.cpt", "kind": KIND,
                 "command": {"title": "Extract concept into vowels.cpt", "command": COMMAND,
                             "arguments": argument("/p/specs/concepts/vowels.cpt")}},
                {"title": "Extract concept into a new file", "kind": KIND,
                 "command": {"title": "Extract concept into a new file", "command": COMMAND,
                             "arguments": argument("")}},
            ])
        );
    }

    #[test]
    fn the_name_is_the_first_gauge_has_no_concept_of() {
        assert_eq!(free_name(&[], &[]), "New concept");
        let taken = [
            "New concept {} {}".to_string(),
            "New concept 2 {} {}".to_string(),
        ];
        let parameters = ["word".to_string(), "count".to_string()];
        assert_eq!(
            free_name(&parameters, &taken),
            "New concept 3 <word> <count>"
        );
        assert_eq!(free_name(&[], &taken), "New concept");
    }

    /// Gauge, which writes as told and records what it was asked.
    struct Gauge<'a> {
        asked: &'a RefCell<Vec<ApiMessage>>,
        taken: Vec<&'static str>,
        writes: Vec<(PathBuf, String)>,
        error: &'static str,
    }

    impl Ask for Gauge<'_> {
        fn ask(&mut self, request: ApiMessage) -> Result<ApiMessage, String> {
            self.asked.borrow_mut().push(request.clone());
            if request.all_concepts_request.is_some() {
                let concepts = self
                    .taken
                    .iter()
                    .map(|value| ConceptInfo {
                        step_value: Some(ProtoStepValue {
                            step_value: value.to_string(),
                            ..ProtoStepValue::default()
                        }),
                        ..ConceptInfo::default()
                    })
                    .collect();
                return Ok(ApiMessage {
                    all_concepts_response: Some(GetAllConceptsResponse { concepts }),
                    ..ApiMessage::default()
                });
            }
            for (path, text) in &self.writes {
                fs::write(path, text).unwrap();
            }
            Ok(ApiMessage {
                extract_concept_response: Some(ExtractConceptResponse {
                    is_success: self.error.is_empty(),
                    error: self.error.to_string(),
                    files_changed: Vec::new(),
                }),
                ..ApiMessage::default()
            })
        }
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
            Some(json!({"result": true}))
        }
        fn show_error(&mut self, message: &str) {
            self.shown.push(message.to_string());
        }
    }

    /// The editor's documents: as on disk, or `text` for `changed`.
    struct Documents {
        changed: Option<(PathBuf, &'static str)>,
    }

    impl Open for Documents {
        fn text(&self, uri: &str) -> Option<String> {
            self.file(&path_of(uri)?)
        }
        fn file(&self, path: &Path) -> Option<String> {
            match &self.changed {
                Some((changed, text)) if changed == path => Some(text.to_string()),
                _ => fs::read_to_string(path).ok(),
            }
        }
    }

    struct Project {
        _dir: tempfile::TempDir,
        root: PathBuf,
        spec: PathBuf,
        concepts: PathBuf,
        uri: String,
    }

    fn project() -> Project {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::create_dir_all(root.join("specs/concepts")).unwrap();
        let spec = root.join("specs/vowels.spec");
        fs::write(&spec, SPEC).unwrap();
        let concepts = root.join("specs/concepts/vowels.cpt");
        fs::write(&concepts, "# Old\n* Say\n").unwrap();
        let uri = format!("file://{}", spec.display());
        Project {
            _dir: dir,
            root,
            spec,
            concepts,
            uri,
        }
    }

    fn arguments(project: &Project, file: &Path) -> Value {
        json!([{"uri": project.uri, "range": range((4, 0), (7, 0)),
                "conceptFile": file.to_string_lossy()}])
    }

    const EXTRACTED: &str = "# Vowels\n\n## Words\n\n* New concept <word> <count>\nA comment\n";

    #[test]
    fn gauge_extracts_the_steps_and_the_caret_goes_to_the_new_step() {
        let project = project();
        let asked = RefCell::new(Vec::new());
        let gauge = Gauge {
            asked: &asked,
            taken: vec!["Count {}"],
            writes: vec![(project.spec.clone(), EXTRACTED.to_string())],
            error: "",
        };
        let (mut daemon, mut editor) = (Recorded::default(), Recorded::default());
        let documents = Documents { changed: None };
        let arguments = arguments(&project, &project.concepts);
        run(
            &mut daemon,
            &mut editor,
            &documents,
            &project.root,
            &arguments,
            || Ok(gauge),
        );
        assert_eq!(editor.answered, [Value::Null]);
        assert!(editor.shown.is_empty(), "{:?}", editor.shown);
        assert!(daemon.asked.is_empty());
        let asked = asked.borrow();
        assert_eq!(
            asked[0].message_type(),
            ApiMessageType::GetAllConceptsRequest
        );
        assert_eq!(
            asked[1].extract_concept_request,
            Some(ExtractConceptRequest {
                concept_name: Some(Step {
                    name: "New concept <word> <count>".to_string(),
                    ..Step::default()
                }),
                steps: vec![
                    Step {
                        name: "Vowels in English language are \"aeiou\".".to_string(),
                        ..Step::default()
                    },
                    Step {
                        name: "The word <word> has <count> vowels.".to_string(),
                        ..Step::default()
                    },
                ],
                change_across_project: false,
                concept_file_name: project.concepts.to_string_lossy().into_owned(),
                selected_text_info: Some(TextInfo {
                    file_name: project.spec.to_string_lossy().into_owned(),
                    starting_line_no: 5,
                    end_line_no: 7,
                }),
            })
        );
        let caret = json!({"line": 4, "character": 2});
        assert_eq!(
            editor.asked,
            [(
                "window/showDocument".to_string(),
                json!({"uri": project.uri, "takeFocus": true,
                       "selection": {"start": caret, "end": caret}})
            )]
        );
    }

    #[test]
    fn a_new_file_is_named_as_gauge_names_one() {
        let project = project();
        let asked = RefCell::new(Vec::new());
        let gauge = Gauge {
            asked: &asked,
            taken: Vec::new(),
            writes: Vec::new(),
            error: "",
        };
        let new = project.root.join("specs/concept1.cpt");
        let mut daemon = Recorded {
            given: Some(
                json!({"result": {"changes": {format!("file://{}", new.display()): [
                {"range": {"start": {"line": 0, "character": 0},
                           "end": {"line": 0, "character": 0}},
                 "newText": "# New concept\n* "}]}}}),
            ),
            ..Recorded::default()
        };
        let mut editor = Recorded::default();
        let documents = Documents { changed: None };
        let arguments = arguments(&project, Path::new(""));
        run(
            &mut daemon,
            &mut editor,
            &documents,
            &project.root,
            &arguments,
            || Ok(gauge),
        );
        assert_eq!(
            daemon.asked,
            [(
                "gauge/generateConcept".to_string(),
                json!({"conceptName": "# New concept\n* ", "conceptFile": "",
                       "dir": project.root.join("specs").to_string_lossy()})
            )]
        );
        let request = asked.borrow()[1].extract_concept_request.clone().unwrap();
        assert_eq!(request.concept_file_name, new.to_string_lossy());
        assert!(editor.shown.is_empty(), "{:?}", editor.shown);
    }

    #[test]
    fn an_unsaved_specification_or_concept_file_is_refused_before_gauge_starts() {
        let project = project();
        for changed in [
            (
                project.spec.clone(),
                "# Vowels\n\n## Words\n\n* Vowels\n* Changed\n",
            ),
            (project.concepts.clone(), "# Old\n* Say\n* Changed\n"),
        ] {
            let (mut daemon, mut editor) = (Recorded::default(), Recorded::default());
            let documents = Documents {
                changed: Some(changed.clone()),
            };
            let started = RefCell::new(false);
            let arguments = arguments(&project, &project.concepts);
            run(
                &mut daemon,
                &mut editor,
                &documents,
                &project.root,
                &arguments,
                || {
                    *started.borrow_mut() = true;
                    Err::<Gauge, _>("not to be started".to_string())
                },
            );
            assert!(!*started.borrow());
            assert_eq!(editor.answered, [Value::Null]);
            let file = changed.0.strip_prefix(&project.root).unwrap().display();
            assert_eq!(
                editor.shown,
                [format!(
                    "Save {file} first: Gauge extracts a concept from the files as they are saved."
                )]
            );
        }
    }

    #[test]
    fn gauge_s_error_is_shown() {
        let project = project();
        let asked = RefCell::new(Vec::new());
        let gauge = Gauge {
            asked: &asked,
            taken: Vec::new(),
            writes: Vec::new(),
            error: "Spec Parse failure",
        };
        let (mut daemon, mut editor) = (Recorded::default(), Recorded::default());
        let documents = Documents { changed: None };
        let arguments = arguments(&project, &project.concepts);
        run(
            &mut daemon,
            &mut editor,
            &documents,
            &project.root,
            &arguments,
            || Ok(gauge),
        );
        assert_eq!(
            editor.shown,
            ["The concept was not extracted: Spec Parse failure"]
        );
        assert!(editor.asked.is_empty());
    }
}
