//! Find All References on a step: every use of the step in the project's
//! specifications and concepts, whatever its parameters' values, as Gauge
//! finds them.
//!
//! Gauge's language server declares no references. It answers its own
//! request `gauge/stepReferences` with the uses of a step value, such as
//! `Fly to {} today`, and gives a step's value in three places, which the
//! helper asks for in turn:
//!
//! - the definition of a step that has no implementation is an error that
//!   ends with the value;
//! - the definition of any other step is a place, and the lenses of that
//!   place's file give the value of each step implemented or defined there,
//!   on the line where the place starts: a Kotlin function, a library's
//!   method or a concept's heading. A function with several texts has one
//!   lens for each, and the uses of all of them are given;
//! - a line that is not a step has no definition, and no uses.
//!
//! Gauge gives the lenses of a concept file only while an editor has the
//! file open, and places a concept by the file as it was last saved. So the
//! helper opens a copy of the saved file, under a name of its own so that no
//! document of the editor's is touched, and closes it again. Gauge takes
//! each message on its own, so a request for the copy's lenses can come
//! before the copy is open: it is asked again until they are there.

use std::fs;

use serde_json::{Value, json};

use crate::router::path_of;

/// The end of the error Gauge answers a definition with when the step has
/// no implementation, before the step's value.
const NOT_FOUND: &str = "Step implementation not found for step : ";

/// The command of the lens that gives a step's value.
const SHOW_REFERENCES: &str = "gauge.showReferences";

/// What is added to a concept file's URI to name its copy.
const COPY: &str = ".gauge-kotlin-helper.cpt";

/// How many times the lenses of a concept file's copy are asked for. Gauge
/// has had the copy by the second time whenever this was tried.
const LENS_TRIES: usize = 20;

/// The daemon, as the helper asks it.
pub trait Daemon {
    /// Sends a request and gives the daemon's answer, its result or its
    /// error; `None` when the daemon stopped first.
    fn ask(&mut self, method: &str, params: Value) -> Option<Value>;
    /// Sends a notification.
    fn tell(&mut self, method: &str, params: Value);
}

/// Declares in the daemon's answer to `initialize` that the helper answers
/// references. False when the message is no such answer.
pub fn declare(answer: &mut Value) -> bool {
    match answer.pointer_mut("/result/capabilities") {
        Some(Value::Object(capabilities)) => {
            capabilities.insert("referencesProvider".to_string(), json!(true));
            true
        }
        _ => false,
    }
}

/// The result of the editor's `textDocument/references` with `params`: the
/// places of the uses of the step there, an empty list on a line that is not
/// a step. `None` when the daemon stopped first.
pub fn uses(daemon: &mut impl Daemon, params: &Value) -> Option<Value> {
    let definition = daemon.ask(
        "textDocument/definition",
        json!({"textDocument": params["textDocument"], "position": params["position"]}),
    )?;
    let mut found = Vec::new();
    for value in values(daemon, &definition)? {
        let answer = daemon.ask("gauge/stepReferences", json!([value]))?;
        if let Some(places) = answer["result"].as_array() {
            found.extend(places.iter().cloned());
        }
    }
    Some(Value::Array(found))
}

/// The values of the step whose definition the daemon answered with
/// `definition`.
fn values(daemon: &mut impl Daemon, definition: &Value) -> Option<Vec<String>> {
    if let Some(error) = definition["error"]["message"].as_str() {
        return Some(
            error
                .strip_prefix(NOT_FOUND)
                .map(str::to_string)
                .into_iter()
                .collect(),
        );
    }
    let place = &definition["result"];
    let (Some(uri), Some(line)) = (
        place["uri"].as_str(),
        place["range"]["start"]["line"].as_u64(),
    ) else {
        return Some(Vec::new());
    };
    if !uri.ends_with(".cpt") {
        let lenses = daemon.ask(
            "textDocument/codeLens",
            json!({"textDocument": {"uri": uri}}),
        )?;
        return Some(on_line(&lenses, line));
    }
    let Some(text) = path_of(uri).and_then(|path| fs::read_to_string(path).ok()) else {
        return Some(Vec::new());
    };
    let copy = format!("{uri}{COPY}");
    daemon.tell(
        "textDocument/didOpen",
        json!({"textDocument": {"uri": copy, "languageId": "gauge", "version": 0, "text": text}}),
    );
    let mut values = Vec::new();
    for _ in 0..LENS_TRIES {
        let lenses = daemon.ask(
            "textDocument/codeLens",
            json!({"textDocument": {"uri": copy}}),
        )?;
        values = on_line(&lenses, line);
        if !values.is_empty() {
            break;
        }
    }
    daemon.tell(
        "textDocument/didClose",
        json!({"textDocument": {"uri": copy}}),
    );
    Some(values)
}

/// The step values the lenses in `answer` give on `line`.
fn on_line(answer: &Value, line: u64) -> Vec<String> {
    answer["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|lens| lens["range"]["start"]["line"].as_u64() == Some(line))
        .filter(|lens| lens["command"]["command"] == SHOW_REFERENCES)
        .filter_map(|lens| lens["command"]["arguments"][2].as_str())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::uri_of;

    /// A daemon that answers from a list of (method, params, answer), in
    /// any order, each as often as it is asked, and notes every message.
    struct Scripted {
        answers: Vec<(&'static str, Value, Value)>,
        heard: Vec<(String, Value)>,
        /// Lens requests for a concept file's copy answered with nothing
        /// before the copy's lenses.
        missed: usize,
    }

    impl Scripted {
        fn new(answers: Vec<(&'static str, Value, Value)>) -> Scripted {
            Scripted {
                answers,
                heard: Vec::new(),
                missed: 0,
            }
        }

        fn methods(&self) -> Vec<&str> {
            self.heard
                .iter()
                .map(|(method, _)| method.as_str())
                .collect()
        }
    }

    impl Daemon for Scripted {
        fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
            self.heard.push((method.to_string(), params.clone()));
            if method == "textDocument/codeLens"
                && params["textDocument"]["uri"]
                    .as_str()
                    .unwrap()
                    .ends_with(COPY)
                && self.missed > 0
            {
                self.missed -= 1;
                return Some(json!({"result": null}));
            }
            self.answers
                .iter()
                .find(|(asked, with, _)| *asked == method && *with == params)
                .map(|(_, _, answer)| answer.clone())
        }

        fn tell(&mut self, method: &str, params: Value) {
            self.heard.push((method.to_string(), params));
        }
    }

    fn at(uri: &str, line: u64) -> Value {
        json!({"textDocument": {"uri": uri}, "position": {"line": line, "character": 3}})
    }

    fn place(uri: &str, line: u64, end: u64) -> Value {
        json!({"uri": uri, "range": {"start": {"line": line, "character": 0},
                                     "end": {"line": line, "character": end}}})
    }

    fn lens(uri: &str, line: u64, value: &str) -> Value {
        json!({"range": {"start": {"line": line, "character": 0},
                         "end": {"line": line, "character": 14}},
               "command": {"title": "1 reference(s)", "command": SHOW_REFERENCES,
                           "arguments": [uri, {"line": line, "character": 0}, value]}})
    }

    fn definition(uri: &str, line: u64, answer: Value) -> (&'static str, Value, Value) {
        ("textDocument/definition", at(uri, line), answer)
    }

    fn lenses(uri: &str, lenses: Vec<Value>) -> (&'static str, Value, Value) {
        (
            "textDocument/codeLens",
            json!({"textDocument": {"uri": uri}}),
            json!({"result": lenses}),
        )
    }

    fn uses_of(value: &str, places: Vec<Value>) -> (&'static str, Value, Value) {
        (
            "gauge/stepReferences",
            json!([value]),
            json!({"result": places}),
        )
    }

    const SPEC: &str = "file:///p/specs/a.spec";
    const KOTLIN: &str = "file:///p/src/test/kotlin/Steps.kt";

    #[test]
    fn a_step_without_implementation_is_found_by_the_value_in_its_definition_s_error() {
        let both = vec![place(SPEC, 4, 22), place(SPEC, 5, 21)];
        let mut daemon = Scripted::new(vec![
            definition(
                SPEC,
                4,
                json!({"error": {"code": 0,
                "message": "Step implementation not found for step : Fly to {} today"}}),
            ),
            uses_of("Fly to {} today", both.clone()),
        ]);
        assert_eq!(uses(&mut daemon, &at(SPEC, 4)), Some(Value::Array(both)));
    }

    #[test]
    fn an_implemented_step_is_found_by_the_values_of_the_lenses_where_its_function_starts() {
        let mut daemon = Scripted::new(vec![
            definition(
                SPEC,
                7,
                json!({"result": {"uri": KOTLIN,
                "range": {"start": {"line": 8, "character": 4},
                          "end": {"line": 11, "character": 5}}}}),
            ),
            lenses(
                KOTLIN,
                vec![
                    lens(KOTLIN, 3, "Another step"),
                    lens(KOTLIN, 8, "Remember the word {}"),
                    lens(KOTLIN, 8, "Note the word {}"),
                ],
            ),
            uses_of("Remember the word {}", vec![place(SPEC, 7, 27)]),
            uses_of("Note the word {}", vec![place(SPEC, 8, 22)]),
        ]);
        assert_eq!(
            uses(&mut daemon, &at(SPEC, 7)),
            Some(json!([place(SPEC, 7, 27), place(SPEC, 8, 22)]))
        );
    }

    #[test]
    fn a_concept_is_found_by_the_lens_on_its_heading_in_a_copy_of_its_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c d.cpt");
        let text = "# Start\n\n* Go\n\n# Count <a> as <b>\n\n* Go\n";
        fs::write(&file, text).unwrap();
        let concept = uri_of(&file);
        let copy = format!("{concept}{COPY}");
        let found = vec![place(SPEC, 18, 37), place(&concept, 9, 36)];
        let mut daemon = Scripted::new(vec![
            definition(SPEC, 18, json!({"result": place(&concept, 4, 18)})),
            lenses(
                &copy,
                vec![lens(&copy, 0, "Start"), lens(&copy, 4, "Count {} as {}")],
            ),
            uses_of("Count {} as {}", found.clone()),
        ]);
        daemon.missed = 2;
        assert_eq!(uses(&mut daemon, &at(SPEC, 18)), Some(Value::Array(found)));
        assert_eq!(
            daemon.methods(),
            [
                "textDocument/definition",
                "textDocument/didOpen",
                "textDocument/codeLens",
                "textDocument/codeLens",
                "textDocument/codeLens",
                "textDocument/didClose",
                "gauge/stepReferences",
            ]
        );
        assert_eq!(
            daemon.heard[1].1,
            json!({"textDocument": {"uri": copy, "languageId": "gauge", "version": 0,
                                    "text": text}})
        );
        assert_eq!(daemon.heard[5].1, json!({"textDocument": {"uri": copy}}));
    }

    #[test]
    fn a_concept_whose_copy_gives_no_lens_is_closed_again_with_no_uses() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("c.cpt");
        fs::write(&file, "# Start\n\n* Go\n").unwrap();
        let concept = uri_of(&file);
        let mut daemon = Scripted::new(vec![definition(
            SPEC,
            2,
            json!({"result": place(&concept, 0, 7)}),
        )]);
        daemon.missed = LENS_TRIES;
        assert_eq!(uses(&mut daemon, &at(SPEC, 2)), Some(json!([])));
        assert_eq!(daemon.methods().last(), Some(&"textDocument/didClose"));
        assert!(!daemon.methods().contains(&"gauge/stepReferences"));
    }

    #[test]
    fn a_line_that_is_not_a_step_has_no_uses() {
        let mut daemon = Scripted::new(vec![definition(SPEC, 0, json!({"result": null}))]);
        assert_eq!(uses(&mut daemon, &at(SPEC, 0)), Some(json!([])));
        assert_eq!(daemon.methods(), ["textDocument/definition"]);

        let mut daemon = Scripted::new(vec![definition(
            SPEC,
            0,
            json!({"error": {"code": 0, "message": "something else"}}),
        )]);
        assert_eq!(uses(&mut daemon, &at(SPEC, 0)), Some(json!([])));
    }

    #[test]
    fn nothing_is_given_when_the_daemon_stops_on_the_way() {
        let mut daemon = Scripted::new(vec![definition(
            SPEC,
            4,
            json!({"error": {"code": 0,
                "message": "Step implementation not found for step : Fly to {} today"}}),
        )]);
        assert_eq!(uses(&mut daemon, &at(SPEC, 4)), None);
    }

    #[test]
    fn references_are_declared_in_the_answer_to_initialize() {
        let mut answer = json!({"jsonrpc": "2.0", "id": 0,
                                "result": {"capabilities": {"definitionProvider": true}}});
        assert!(declare(&mut answer));
        assert_eq!(
            answer["result"]["capabilities"],
            json!({"definitionProvider": true, "referencesProvider": true})
        );
        assert!(!declare(
            &mut json!({"jsonrpc": "2.0", "id": 0, "error": {}})
        ));
    }
}
