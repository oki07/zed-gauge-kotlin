//! Folding ranges, which Zed asks a language server for when its
//! `document_folding_ranges` setting is on: Zed has no query that folds by
//! a grammar, and folds by indentation otherwise, which finds nothing in a
//! specification. Gauge's language server gives none, so the helper
//! answers `textDocument/foldingRange` itself, from the text the editor
//! last sent, with the elements the extension's own grammar
//! (tree-sitter-gauge) groups the lines into:
//!
//! - in a specification, the specification's own part up to its first
//!   scenario or teardown, each scenario, and the teardown;
//! - in a concept file, each concept.
//!
//! A range runs from the end of the element's heading (its underline, for
//! an underlined heading) to the end of its last line that is not blank,
//! so the heading stays in sight and the blank lines between elements are
//! not folded away. An element with nothing but blank lines after its
//! heading has none. A range gives lines only: Zed then starts it at the
//! end of its first line and ends it at the end of its last one, which
//! needs no count of columns.

use serde_json::{Value, json};
use tree_sitter::{Node, Parser, Point};

/// The helper's answer to the editor's `textDocument/foldingRange`, with
/// `text_of` giving the latest text of an open document; `None` for any
/// other message. A document the editor has not opened has no ranges.
pub fn answer(message: &Value, text_of: impl FnOnce(&str) -> Option<String>) -> Option<Value> {
    if message.get("method")? != "textDocument/foldingRange" {
        return None;
    }
    let id = message.get("id")?;
    let uri = message["params"]["textDocument"]["uri"].as_str()?;
    let result = match text_of(uri) {
        Some(text) => ranges(uri, &text)
            .into_iter()
            .map(|(start, end)| json!({"startLine": start, "endLine": end}))
            .collect(),
        None => Value::Null,
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Declares in the daemon's answer to `initialize` that the helper gives
/// folding ranges. False when the message is no such answer.
pub fn declare(answer: &mut Value) -> bool {
    match answer.pointer_mut("/result/capabilities") {
        Some(Value::Object(capabilities)) => {
            capabilities.insert("foldingRangeProvider".to_string(), json!(true));
            true
        }
        _ => false,
    }
}

/// The first and last line of each range in the document `uri` with
/// `text`: a concept file when its name ends in `.cpt`, as Gauge tells
/// them apart, else a specification.
pub fn ranges(uri: &str, text: &str) -> Vec<(usize, usize)> {
    let concept = uri.ends_with(".cpt");
    let language = if concept {
        tree_sitter_gauge::CONCEPT_LANGUAGE
    } else {
        tree_sitter_gauge::LANGUAGE
    };
    let mut parser = Parser::new();
    if parser.set_language(&language.into()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let mut found = Vec::new();
    let mut add = |element: Node, end: Point| {
        if let Some(range) = range(element, end, &lines) {
            found.push(range);
        }
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    for element in root.named_children(&mut cursor) {
        match element.kind() {
            "specification" => {
                let mut cursor = element.walk();
                let parts: Vec<Node> = element
                    .named_children(&mut cursor)
                    .filter(|part| matches!(part.kind(), "scenario" | "teardown"))
                    .collect();
                let own_end = parts
                    .first()
                    .map_or(element.end_position(), Node::start_position);
                add(element, own_end);
                for part in parts {
                    add(part, part.end_position());
                }
            }
            // A teardown before the specification heading is Gauge's too.
            "teardown" | "concept" => add(element, element.end_position()),
            _ => {}
        }
    }
    found
}

/// The range of `element`, whose first child is its heading, when it ends
/// at `end`: from the last line of its heading to its last line that is
/// not blank, if that is a later one.
fn range(element: Node, end: Point, lines: &[&str]) -> Option<(usize, usize)> {
    let heading = element.child(0)?;
    let start = last_line(heading.start_position(), heading.end_position());
    let mut last = last_line(element.start_position(), end);
    while last > start && lines.get(last).is_none_or(|line| line.trim().is_empty()) {
        last -= 1;
    }
    (last > start).then_some((start, last))
}

/// The last line text from `start` to `end` is on: the line before `end`
/// when `end` is the start of a line, as after a line break.
fn last_line(start: Point, end: Point) -> usize {
    if end.column == 0 && end.row > start.row {
        end.row - 1
    } else {
        end.row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(text: &str) -> Vec<(usize, usize)> {
        ranges("file:///p/specs/a.spec", text)
    }

    #[test]
    fn the_specification_each_scenario_and_the_teardown_fold_below_their_headings() {
        let text = "\
# Cancelling an order

A reader can cancel an order.

* The shop opens

## An order is cancelled

* Cancel the order

* The order is \"cancelled\"

## A second scenario
* Cancel the order
|a|b|
|-|-|
|1|2|

___
* Note \"done\"
";
        assert_eq!(spec(text), [(0, 4), (6, 10), (12, 16), (18, 19)]);
    }

    #[test]
    fn an_element_with_nothing_after_its_heading_has_no_range() {
        assert_eq!(spec("# A\n\n## B\n\n\n## C\n* c\n___\n"), [(5, 6)]);
        assert_eq!(spec("# A"), []);
        assert_eq!(spec("# A\n"), []);
        // A comment is something.
        assert_eq!(spec("# A\nA comment\n## B\n* b"), [(0, 1), (2, 3)]);
    }

    #[test]
    fn an_underlined_heading_stays_in_sight_with_its_underline() {
        let text = "\
A specification
===============

* A step

A scenario
----------
* A step
";
        assert_eq!(spec(text), [(1, 3), (6, 7)]);
    }

    #[test]
    fn a_specification_with_a_parse_error_still_folds() {
        // Gauge: a scenario without steps, an unclosed parameter, and a
        // table row whose cells do not match its header.
        let text = "\
# A
## Empty

## Broken
* A step with \"an unclosed parameter
* A step with a table
|a|b|
|1|
";
        assert_eq!(spec(text), [(3, 7)]);
    }

    #[test]
    fn lines_before_the_specification_heading_do_not_fold_but_a_teardown_there_does() {
        assert_eq!(
            spec("A comment\n* a step\n## Ignored\n* b\n# A\n* c\n"),
            [(4, 5)]
        );
        assert_eq!(spec("___\n* a\n# A\n"), [(0, 1)]);
    }

    #[test]
    fn each_concept_folds_below_its_heading() {
        let text = "\
# A concept with <a>
* Step <a>
* Step two

Another concept
===============
* Step

# A heading with no step after it
";
        assert_eq!(ranges("file:///p/specs/c.cpt", text), [(0, 2), (5, 6)]);
    }

    #[test]
    fn lines_are_counted_as_the_editor_counts_them_whatever_their_characters() {
        let text = "# Spec \u{1f600}\r\n\r\n## \u{4ed5}\u{69d8}\r\n* \u{1f600} step\r\n\r\n";
        assert_eq!(spec(text), [(2, 3)]);
    }

    #[test]
    fn answers_the_editor_with_lines_only_and_nothing_for_a_document_it_did_not_open() {
        let request = json!({"jsonrpc": "2.0", "id": 4, "method": "textDocument/foldingRange",
                             "params": {"textDocument": {"uri": "file:///p/specs/a.spec"}}});
        assert_eq!(
            answer(&request, |_| Some("# A\n* a\n## B\n* b\n".to_string())),
            Some(json!({"jsonrpc": "2.0", "id": 4, "result": [
                {"startLine": 0, "endLine": 1}, {"startLine": 2, "endLine": 3}]}))
        );
        assert_eq!(
            answer(&request, |_| None),
            Some(json!({"jsonrpc": "2.0", "id": 4, "result": null}))
        );
        let other = json!({"jsonrpc": "2.0", "id": 5, "method": "textDocument/definition",
                           "params": {"textDocument": {"uri": "file:///p/specs/a.spec"}}});
        assert_eq!(answer(&other, |_| None), None);
    }

    #[test]
    fn declares_folding_ranges_in_the_answer_to_initialize_only() {
        let mut answer = json!({"jsonrpc": "2.0", "id": 0,
                                "result": {"capabilities": {"definitionProvider": true}}});
        assert!(declare(&mut answer));
        assert_eq!(
            answer["result"]["capabilities"],
            json!({"definitionProvider": true, "foldingRangeProvider": true})
        );
        let mut request = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                                 "params": {"capabilities": {}}});
        assert!(!declare(&mut request));
        let mut error = json!({"jsonrpc": "2.0", "id": 0, "error": {"code": 1}});
        assert!(!declare(&mut error));
    }
}
