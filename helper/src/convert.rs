//! Code actions that turn a parameter of a step into one of the other
//! kind, as the Gauge plugin for IntelliJ does: a quoted (static)
//! parameter into one in angle brackets (dynamic).
//!
//! Zed asks for code actions where the caret is, and Gauge's language server
//! offers none of these, so the helper adds them to Gauge's answer. Where a
//! parameter is, and whether it is closed, is what the extension's own
//! grammar (tree-sitter-gauge) says of the text the editor last sent. Only
//! the parameter's two delimiters are replaced: its text stays as it was
//! written, escapes included, and so does the caret. IntelliJ selects the
//! text afterwards, which a code action cannot do.

use serde_json::{Value, json};
use tree_sitter::{Node, Parser, Point};

use crate::columns;

/// A parameter of one kind turned into the other kind.
struct Conversion {
    title: &'static str,
    /// The grammar's node for a parameter of the kind it turns.
    node: &'static str,
    /// That parameter's closing delimiter. One that lacks it is not turned.
    closing: &'static str,
    /// The opening and closing delimiters of the other kind.
    into: (&'static str, &'static str),
}

const CONVERSIONS: &[Conversion] = &[Conversion {
    title: "Convert to Dynamic Parameter",
    node: "static_parameter",
    closing: "\"",
    into: ("<", ">"),
}];

/// The kind of these code actions. Zed leaves an action out when the
/// request asks for other kinds, as before a save.
const KIND: &str = "refactor.rewrite";

/// The helper's code actions for the editor's `textDocument/codeAction`
/// request `request` on a document whose text is `text`: one for each
/// parameter that holds the request's whole range, its delimiters
/// included, in a specification (`.spec`) or a concept file (`.cpt`).
pub fn actions(request: &Value, text: &str) -> Vec<Value> {
    let params = &request["params"];
    let Some(uri) = params["textDocument"]["uri"].as_str() else {
        return Vec::new();
    };
    let language = if uri.ends_with(".spec") {
        tree_sitter_gauge::LANGUAGE
    } else if uri.ends_with(".cpt") {
        tree_sitter_gauge::CONCEPT_LANGUAGE
    } else {
        return Vec::new();
    };
    let (Some(start), Some(end)) = (
        point(&params["range"]["start"], text),
        point(&params["range"]["end"], text),
    ) else {
        return Vec::new();
    };
    let mut parser = Parser::new();
    if parser.set_language(&language.into()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(text, None) else {
        return Vec::new();
    };
    CONVERSIONS
        .iter()
        .filter_map(|conversion| {
            let parameter = holding(tree.root_node(), start, end, conversion.node)?;
            let opening = parameter.child(0)?;
            let closing = parameter.child(parameter.child_count().checked_sub(1)?)?;
            if parameter.child_count() < 2 || closing.kind() != conversion.closing {
                return None;
            }
            let edit = |delimiter: Node, new_text: &str| {
                json!({"range": {"start": position(delimiter.start_position(), text),
                                 "end": position(delimiter.end_position(), text)},
                       "newText": new_text})
            };
            let (open, close) = conversion.into;
            Some(json!({
                "title": conversion.title,
                "kind": KIND,
                "edit": {"changes": {uri: [edit(opening, open), edit(closing, close)]}},
            }))
        })
        .collect()
}

/// Adds the helper's `actions` to the daemon's answer to a code action
/// request: after the ones the daemon gives, or in place of its error.
/// False when there are none to add, and the answer is left as it is.
pub fn answer(answer: &mut Value, actions: &[Value]) -> bool {
    let Some(message) = answer.as_object_mut().filter(|_| !actions.is_empty()) else {
        return false;
    };
    let mut result = match message.remove("result") {
        Some(Value::Array(given)) => given,
        _ => Vec::new(),
    };
    result.extend_from_slice(actions);
    message.remove("error");
    message.insert("result".to_string(), Value::Array(result));
    true
}

/// The innermost node of `kind` from `node` down that holds the range from
/// `start` to `end`, its ends included: the caret right before a
/// parameter's opening delimiter or right after its closing one is in it.
fn holding<'t>(node: Node<'t>, start: Point, end: Point, kind: &str) -> Option<Node<'t>> {
    if node.kind() == kind {
        return Some(node);
    }
    let mut cursor = node.walk();
    // At most two children hold it: one that ends where the next starts.
    let children: Vec<Node> = node
        .children(&mut cursor)
        .filter(|child| child.start_position() <= start && end <= child.end_position())
        .collect();
    children
        .into_iter()
        .find_map(|child| holding(child, start, end, kind))
}

/// The editor's `position` in `text` as the grammar counts it: its column
/// in bytes of its line. `None` for a line the text does not have.
fn point(position: &Value, text: &str) -> Option<Point> {
    let row = position["line"].as_u64()?;
    let line = columns::line_of(text, row)?;
    let column = columns::to_bytes(line, position["character"].as_u64()?);
    Some(Point::new(
        usize::try_from(row).ok()?,
        usize::try_from(column).ok()?,
    ))
}

/// The grammar's `point` in `text` as the editor counts it: its column in
/// UTF-16 code units of its line.
fn position(point: Point, text: &str) -> Value {
    let line = columns::line_of(text, point.row as u64).unwrap_or_default();
    json!({"line": point.row, "character": columns::to_units(line, point.column as u64)})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(uri: &str, (line, character): (u64, u64), end: (u64, u64)) -> Value {
        json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/codeAction",
               "params": {"textDocument": {"uri": uri},
                          "range": {"start": {"line": line, "character": character},
                                    "end": {"line": end.0, "character": end.1}},
                          "context": {"diagnostics": []}}})
    }

    /// The text of the document `uri` after the first action offered with
    /// the caret at line `line`, column `character` (UTF-16 code units), or
    /// `None` when nothing is offered.
    fn applied(uri: &str, text: &str, line: u64, character: u64) -> Option<String> {
        selected(uri, text, (line, character), (line, character))
    }

    fn selected(uri: &str, text: &str, start: (u64, u64), end: (u64, u64)) -> Option<String> {
        let actions = actions(&request(uri, start, end), text);
        let action = actions.first()?;
        assert_eq!(actions.len(), 1);
        assert_eq!(action["title"], "Convert to Dynamic Parameter");
        assert_eq!(action["kind"], "refactor.rewrite");
        assert!(action.get("command").is_none());
        let mut lines: Vec<String> = text.split('\n').map(str::to_string).collect();
        let mut edits = action["edit"]["changes"][uri].as_array().unwrap().clone();
        // The later edit first, so the earlier one's columns still hold.
        edits.reverse();
        for edit in edits {
            let range = &edit["range"];
            let row = range["start"]["line"].as_u64().unwrap();
            assert_eq!(range["end"]["line"].as_u64().unwrap(), row);
            let line = &mut lines[row as usize];
            let from = columns::to_bytes(line, range["start"]["character"].as_u64().unwrap());
            let to = columns::to_bytes(line, range["end"]["character"].as_u64().unwrap());
            line.replace_range(
                from as usize..to as usize,
                edit["newText"].as_str().unwrap(),
            );
        }
        Some(lines.join("\n"))
    }

    const SPEC: &str = "file:///p/specs/a.spec";
    const CONCEPT: &str = "file:///p/specs/concepts/a.cpt";

    #[test]
    fn a_quoted_parameter_becomes_one_in_angle_brackets() {
        let text = "# A\n## B\n* Say \"gauge\" to \"world\"\n";
        assert_eq!(
            applied(SPEC, text, 2, 9).as_deref(),
            Some("# A\n## B\n* Say <gauge> to \"world\"\n")
        );
        assert_eq!(
            applied(SPEC, text, 2, 20).as_deref(),
            Some("# A\n## B\n* Say \"gauge\" to <world>\n")
        );
    }

    #[test]
    fn only_the_two_quotes_are_replaced() {
        let text = "# A\n## B\n* Say \"gauge\"\n";
        let actions = actions(&request(SPEC, (2, 9), (2, 9)), text);
        assert_eq!(
            actions[0]["edit"],
            json!({"changes": {SPEC: [
                {"range": {"start": {"line": 2, "character": 6},
                           "end": {"line": 2, "character": 7}}, "newText": "<"},
                {"range": {"start": {"line": 2, "character": 12},
                           "end": {"line": 2, "character": 13}}, "newText": ">"}]}})
        );
    }

    #[test]
    fn the_caret_on_either_quote_is_in_the_parameter_and_next_to_them_is_not() {
        // `* Say "gauge" now`: the quotes are at columns 6 and 12.
        let text = "# A\n## B\n* Say \"gauge\" now\n";
        let after = "# A\n## B\n* Say <gauge> now\n";
        for column in [6, 7, 12, 13] {
            assert_eq!(
                applied(SPEC, text, 2, column).as_deref(),
                Some(after),
                "{column}"
            );
        }
        for column in [0, 2, 5, 14, 17] {
            assert_eq!(applied(SPEC, text, 2, column), None, "{column}");
        }
    }

    #[test]
    fn a_selection_is_offered_it_only_when_the_parameter_holds_all_of_it() {
        let text = "# A\n## B\n* Say \"gauge\" now\n";
        let after = Some("# A\n## B\n* Say <gauge> now\n");
        assert_eq!(selected(SPEC, text, (2, 6), (2, 13)).as_deref(), after);
        assert_eq!(selected(SPEC, text, (2, 7), (2, 12)).as_deref(), after);
        assert_eq!(selected(SPEC, text, (2, 5), (2, 9)), None);
        assert_eq!(selected(SPEC, text, (2, 9), (2, 14)), None);
        assert_eq!(selected(SPEC, text, (1, 0), (2, 9)), None);
    }

    #[test]
    fn nothing_is_offered_away_from_a_quoted_parameter() {
        let text = "\
# Spec with \"quotes\"
A comment with \"quotes\"
## B
* Say <name> and \"\"\"
|\"cell\"|b|
|------|-|
|\"x\"   |y|
* Unclosed \"gauge
";
        for line in 0..8 {
            for character in 0..24 {
                let found = applied(SPEC, text, line, character);
                // The empty parameter `""` of line 3 is one.
                if line == 3 && (17..=19).contains(&character) {
                    assert!(found.is_some(), "{line}:{character}");
                } else {
                    assert_eq!(found, None, "{line}:{character}");
                }
            }
        }
    }

    #[test]
    fn the_text_between_the_quotes_stays_as_written() {
        let text = "# A\n## B\n* Say \"a \\\"b\\\" <c>\"\n* Say \"\"\n";
        assert_eq!(
            applied(SPEC, text, 2, 8).as_deref(),
            Some("# A\n## B\n* Say <a \\\"b\\\" <c>>\n* Say \"\"\n")
        );
        assert_eq!(
            applied(SPEC, text, 3, 7).as_deref(),
            Some("# A\n## B\n* Say \"a \\\"b\\\" <c>\"\n* Say <>\n")
        );
    }

    #[test]
    fn columns_are_counted_as_the_editor_counts_them() {
        // An emoji is two UTF-16 code units and four bytes; a Japanese
        // character one code unit and three bytes.
        let text =
            "# \u{1f600}\r\n## B\r\n* \u{1f600} \u{4ed5} \"\u{4ed5}\u{1f600}\" \u{2192} \"x\"\r\n";
        assert_eq!(
            applied(SPEC, text, 2, 8).as_deref(),
            Some(
                "# \u{1f600}\r\n## B\r\n* \u{1f600} \u{4ed5} <\u{4ed5}\u{1f600}> \u{2192} \"x\"\r\n"
            )
        );
        assert_eq!(
            applied(SPEC, text, 2, 15).as_deref(),
            Some(
                "# \u{1f600}\r\n## B\r\n* \u{1f600} \u{4ed5} \"\u{4ed5}\u{1f600}\" \u{2192} <x>\r\n"
            )
        );
        assert_eq!(applied(SPEC, text, 2, 13), None);
    }

    #[test]
    fn a_step_of_a_concept_is_offered_it_and_so_is_its_heading() {
        // Gauge reads a concept's heading as a step, and says of a quoted
        // parameter there "Concept heading can have only Dynamic Parameters".
        let text = "# Greet \"name\" with <who>\n* Say \"gauge\" to <who>\n";
        assert_eq!(
            applied(CONCEPT, text, 1, 8).as_deref(),
            Some("# Greet \"name\" with <who>\n* Say <gauge> to <who>\n")
        );
        assert_eq!(
            applied(CONCEPT, text, 0, 10).as_deref(),
            Some("# Greet <name> with <who>\n* Say \"gauge\" to <who>\n")
        );
        assert_eq!(applied(CONCEPT, text, 0, 4), None);
    }

    #[test]
    fn nothing_is_offered_in_another_file_or_past_the_text() {
        let text = "/**\n * Say \"gauge\"\n */\n";
        assert_eq!(applied("file:///p/src/A.kt", text, 1, 9), None);
        assert_eq!(applied(SPEC, "# A\n* Say \"gauge\"\n", 5, 0), None);
    }

    #[test]
    fn the_actions_go_after_the_daemon_s_or_in_place_of_its_error() {
        let action = json!({"title": "Convert to Dynamic Parameter"});
        let command = json!({"title": "Create step implementation",
                             "command": "gauge.generate.step", "arguments": ["stub"]});
        let mut given = json!({"jsonrpc": "2.0", "id": 3, "result": [command]});
        assert!(answer(&mut given, std::slice::from_ref(&action)));
        assert_eq!(
            given,
            json!({"jsonrpc": "2.0", "id": 3, "result": [command, action]})
        );

        let mut none = json!({"jsonrpc": "2.0", "id": 3, "result": null});
        assert!(answer(&mut none, std::slice::from_ref(&action)));
        assert_eq!(none, json!({"jsonrpc": "2.0", "id": 3, "result": [action]}));

        let mut failed = json!({"jsonrpc": "2.0", "id": 3,
                                "error": {"code": 0, "message": "parsing failed"}});
        assert!(answer(&mut failed, std::slice::from_ref(&action)));
        assert_eq!(
            failed,
            json!({"jsonrpc": "2.0", "id": 3, "result": [action]})
        );

        let mut untouched = json!({"jsonrpc": "2.0", "id": 3, "result": null});
        assert!(!answer(&mut untouched, &[]));
        assert_eq!(
            untouched,
            json!({"jsonrpc": "2.0", "id": 3, "result": null})
        );
    }
}
