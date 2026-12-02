//! Code lenses that Zed can carry out.
//!
//! Gauge gives a specification's headings lenses that run or debug it:
//! "Run Spec", "Debug Spec", "Run in parallel", "Run Scenario" and "Debug
//! Scenario". Their commands are for the editor to carry out, and Zed
//! carries out no command of an extension's language server that the
//! server does not declare, so choosing one does nothing. The run buttons
//! in the gutter run the specification and its scenarios instead, so these
//! lenses are left out of Gauge's answer. Any other lens, such as the count
//! of a step's references, is passed on as Gauge gave it.

use serde_json::Value;

/// The commands of the lenses that run or debug a specification or a
/// scenario.
const RUN_AND_DEBUG: &[&str] = &["gauge.execute", "gauge.debug", "gauge.execute.inParallel"];

/// Leaves out of an answer to `textDocument/codeLens` each lens that runs or
/// debugs. True when it left one out; any other answer, such as an error, is
/// left as it is.
pub fn answer(answer: &mut Value) -> bool {
    let Some(lenses) = answer.get_mut("result").and_then(Value::as_array_mut) else {
        return false;
    };
    let before = lenses.len();
    lenses.retain(|lens| {
        let command = lens.pointer("/command/command").and_then(Value::as_str);
        !command.is_some_and(|command| RUN_AND_DEBUG.contains(&command))
    });
    lenses.len() != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lens(line: u64, title: &str, command: &str, argument: Value) -> Value {
        json!({"range": {"start": {"line": line, "character": 0},
                         "end": {"line": line, "character": title.len()}},
               "command": {"title": title, "command": command, "arguments": [argument]}})
    }

    fn answered(lenses: Vec<Value>) -> Value {
        json!({"jsonrpc": "2.0", "id": 7, "result": lenses})
    }

    #[test]
    fn the_lenses_that_run_or_debug_a_specification_are_left_out() {
        // As Gauge 1.6 answers for a specification with a data table and one
        // scenario, its runner able to debug.
        let mut message = answered(vec![
            lens(4, "Run Scenario", "gauge.execute", json!("specs/a.spec:5")),
            lens(4, "Debug Scenario", "gauge.debug", json!("specs/a.spec:5")),
            lens(0, "Run Spec", "gauge.execute", json!("specs/a.spec")),
            lens(0, "Debug Spec", "gauge.debug", json!("specs/a.spec")),
            lens(
                0,
                "Run in parallel",
                "gauge.execute.inParallel",
                json!("specs/a.spec"),
            ),
        ]);
        assert!(answer(&mut message));
        assert_eq!(message, answered(vec![]));
    }

    #[test]
    fn a_reference_lens_is_passed_on_as_gauge_gave_it() {
        let references = lens(
            2,
            "3 reference(s)",
            "gauge.showReferences",
            json!("file:///p/specs/concepts/a.cpt"),
        );
        let mut message = answered(vec![
            lens(0, "Run Spec", "gauge.execute", json!("specs/a.spec")),
            references.clone(),
        ]);
        assert!(answer(&mut message));
        assert_eq!(message, answered(vec![references.clone()]));

        let mut only_references = answered(vec![references.clone()]);
        assert!(!answer(&mut only_references));
        assert_eq!(only_references, answered(vec![references]));
    }

    #[test]
    fn an_answer_with_no_list_is_left_as_it_is() {
        // As Gauge answers for a specification it cannot parse.
        for message in [
            json!({"jsonrpc": "2.0", "id": 7,
                   "error": {"code": 0, "message": "failed to parse specs/a.spec"}}),
            json!({"jsonrpc": "2.0", "id": 7, "result": null}),
        ] {
            let mut passed = message.clone();
            assert!(!answer(&mut passed));
            assert_eq!(passed, message);
        }
    }
}
