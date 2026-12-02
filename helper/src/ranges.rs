//! Diagnostics with a range Zed can take.
//!
//! Gauge builds a diagnostic's range from the line a problem starts on and
//! the line it ends on, less one each. A parse warning that never sets its
//! end, such as `Dynamic param <cell> could not be resolved, Treating it as
//! static param`, ends on line -1. Zed reads a line as an unsigned number
//! and refuses the whole `textDocument/publishDiagnostics` message, so every
//! diagnostic of that file is lost: no underline, and no mark on the file
//! in the project panel. Such a range is made to end on the line it starts
//! on, the shape Gauge gives every diagnostic of one line.

use serde_json::Value;

/// Makes each diagnostic of a `textDocument/publishDiagnostics` message
/// whose end line is negative end on its start line. True when it changed
/// one; any other message is left as it is.
pub fn repair(message: &mut Value) -> bool {
    if message.get("method").and_then(Value::as_str) != Some("textDocument/publishDiagnostics") {
        return false;
    }
    let Some(diagnostics) = message
        .pointer_mut("/params/diagnostics")
        .and_then(Value::as_array_mut)
    else {
        return false;
    };
    let mut changed = false;
    for diagnostic in diagnostics {
        let Some(start) = diagnostic.pointer("/range/start/line").cloned() else {
            continue;
        };
        if let Some(end) = diagnostic.pointer_mut("/range/end/line")
            && end.as_i64().is_some_and(|line| line < 0)
        {
            *end = start;
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn published(diagnostics: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
            "params": {"uri": "file:///p/specs/all-tokens.spec", "diagnostics": diagnostics}})
    }

    #[test]
    fn a_range_that_ends_on_line_minus_one_ends_on_its_start_line() {
        // As Gauge 1.6.38 published it for a table cell `<cell>` that no
        // column of the table names, beside an undefined step.
        let mut message = published(json!([
            {"range": {"start": {"line": 29, "character": 0}, "end": {"line": -1, "character": 10000}},
             "severity": 2,
             "message": "Dynamic param <cell> could not be resolved, Treating it as static param"},
            {"range": {"start": {"line": 8, "character": 0}, "end": {"line": 8, "character": 10000}},
             "severity": 1, "message": "Step implementation not found"}
        ]));
        assert!(repair(&mut message));
        assert_eq!(
            message,
            published(json!([
                {"range": {"start": {"line": 29, "character": 0}, "end": {"line": 29, "character": 10000}},
                 "severity": 2,
                 "message": "Dynamic param <cell> could not be resolved, Treating it as static param"},
                {"range": {"start": {"line": 8, "character": 0}, "end": {"line": 8, "character": 10000}},
                 "severity": 1, "message": "Step implementation not found"}
            ]))
        );
    }

    #[test]
    fn valid_ranges_are_left_as_they_are() {
        let diagnostics = json!([
            {"range": {"start": {"line": 3, "character": 0}, "end": {"line": 5, "character": 7}},
             "severity": 1, "message": "Scenario should have atleast one step"}
        ]);
        let mut message = published(diagnostics.clone());
        assert!(!repair(&mut message));
        assert_eq!(message, published(diagnostics));
        let mut empty = published(json!([]));
        assert!(!repair(&mut empty));
    }

    #[test]
    fn other_messages_are_left_as_they_are() {
        let line_minus_one = json!({"range": {"start": {"line": 0, "character": 0},
            "end": {"line": -1, "character": 0}}});
        for message in [
            json!({"jsonrpc": "2.0", "id": 4, "result": {"diagnostics": [line_minus_one.clone()]}}),
            json!({"jsonrpc": "2.0", "method": "window/logMessage", "params": {"type": 3, "message": "x"}}),
            json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {}}),
        ] {
            let mut passed = message.clone();
            assert!(!repair(&mut passed));
            assert_eq!(passed, message);
        }
    }
}
