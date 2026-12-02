//! Completion as Zed is to show it, above all in a step.
//!
//! In a step, Gauge answers a completion with every step and concept of the
//! project, each as a snippet that replaces the whole step typed so far, and
//! with the list marked complete. Zed then filters that list by the word
//! before the caret alone, without asking again: after `* vowels in` it
//! keeps every step with an "in" in it. And as each item replaces the whole
//! step, Enter at the end of a new step that no step holds would put one of
//! those steps in its place.
//!
//! So the helper narrows the list to the steps and concepts that hold the
//! whole typed step, as the Gauge plugin for IntelliJ matches: the text
//! after the `*`, up to the caret, anywhere in a step's text and whatever
//! the case of its letters, with a value typed in quotes (or a `<name>`)
//! standing for any parameter. It marks the list incomplete, so that Zed
//! asks again at the next keystroke instead of filtering the old list. Each
//! item it keeps:
//!
//! - inserts the values already typed in place of their parameters, so
//!   that only the parameters still to fill are placeholders;
//! - is filtered by Zed by the step's text with the typed part as it was
//!   typed, so that Zed's own filter by the word before the caret, which
//!   minds capitals once that word has one, keeps what the helper kept.
//!
//! A step typed in full, one that an item would leave as it is, gets an
//! empty list, even when a longer step holds it: Enter at the end of it
//! starts the next step instead of taking the longer one.
//!
//! An error answer becomes an empty list. Gauge answers one when it cannot
//! read the typed step ("Unable to parse text entered", for a `{` in it);
//! Zed takes an error as no answer and offers the words of the document
//! instead, and Enter would accept one.
//!
//! In any list, an item with an empty label is dropped. Inside the quotes
//! of a parameter Gauge lists the values the file's steps use, and a step
//! saved with `""` gives one; inside its angle brackets, the names, and a
//! step saved with `<>` gives one. Zed shows it as a blank row at the top
//! of the list, selected, so that Enter takes it. The Gauge plugin for
//! IntelliJ skips empty values too.
//!
//! On a tags line, Gauge lists the project's tags, each to be put after the
//! colon or the comma before the caret. Zed filters a list by the word
//! before the caret, and the extension's language configs make the colon
//! part of a word (snippet names start with one), so right after `Tags:`
//! that word is `Tags:` and no tag would be shown. In a list of tags, each
//! item is filtered by its tag with the part of that word that comes before
//! the item's edit in front of it, `Tags:smoke`, as an editor that filters
//! by the edit's range would show every tag there.
//!
//! A list of tags is marked incomplete too, so that Zed asks again at each
//! keystroke, and a tag typed in full gets an empty list, as a step does:
//! once the text an item's edit replaces is the text it would put there,
//! spaces at either end aside, Enter at the end of `Tags: smoke` starts the
//! next line instead of taking `smoke` again.
//!
//! The typed step is read as far as matching needs: a value in quotes, with
//! `\` keeping a quote in it, or a name in angle brackets. What the step
//! means is still Gauge's: only its own items are kept, and an item it does
//! not list is never made.

use serde_json::{Value, json};

use crate::columns::{self, Line};

/// Where the editor asked for a completion: the line, as the editor had it
/// then, and the caret's column on it in UTF-16 code units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub line: Line,
    pub caret: u64,
}

/// Where the editor's completion request `request` asks, with the line
/// from the document's text, which `text_of` gives for a document's URI.
/// `None` when the document is not known.
pub fn asked<'a>(request: &Value, text_of: impl FnOnce(&str) -> Option<&'a str>) -> Option<Asked> {
    let params = &request["params"];
    let number = params["position"]["line"].as_u64()?;
    let caret = params["position"]["character"].as_u64()?;
    let text = columns::line_of(text_of(params["textDocument"]["uri"].as_str()?)?, number)?;
    Some(Asked {
        line: Line {
            number,
            text: text.to_string(),
        },
        caret,
    })
}

/// Gives Gauge's answer `answer` to the completion asked at `asked` as Zed
/// is to show it (see the module's documentation). False when it is left
/// as it is: a list that is not of steps, such as one of a parameter's
/// values, with no item whose label is empty.
pub fn answer(answer: &mut Value, asked: &Asked) -> bool {
    if answer.get("error").is_some() {
        if let Some(message) = answer.as_object_mut() {
            message.remove("error");
            message.insert("result".into(), json!({"isIncomplete": true, "items": []}));
        }
        return true;
    }
    let Some(list) = answer.get_mut("result").filter(|result| result.is_object()) else {
        return false;
    };
    let Some(Value::Array(items)) = list.get_mut("items") else {
        return false;
    };
    let listed = items.len();
    items.retain(|item| item["label"] != "");
    let blank = items.len() != listed;
    let steps = !items.is_empty()
        && items
            .iter()
            .all(|item| matches!(item["detail"].as_str(), Some("Step" | "Concept")));
    let tags = !items.is_empty() && items.iter().all(|item| item["detail"] == "Tag");
    if tags {
        filtered_from_the_word(items, asked);
        if items
            .iter()
            .any(|item| puts_back_its_tag(item, &asked.line))
        {
            items.clear();
        }
        list["isIncomplete"] = true.into();
        return true;
    }
    if !steps {
        return blank;
    }
    let typed = typed_step(&asked.line.text, asked.caret);
    let typed_parts = parts(&typed, Part::typed);
    let mut typed_in_full = false;
    items.retain_mut(
        |item| match fit(item, &typed, &typed_parts, &asked.line.text) {
            Fit::Completes => true,
            Fit::TypedInFull => {
                typed_in_full = true;
                false
            }
            Fit::Elsewhere => false,
        },
    );
    if typed_in_full {
        items.clear();
    }
    list["isIncomplete"] = true.into();
    true
}

/// The step typed on `line` before the column `caret` (in UTF-16 code
/// units): what follows the `*` and the spaces after it.
fn typed_step(line: &str, caret: u64) -> String {
    let before = slice(line, 0, caret);
    let after_star = before.trim_start().strip_prefix('*').unwrap_or_default();
    after_star.trim_start().to_string()
}

/// Puts in front of the filter text of each item of `items` whose edit
/// starts on the line asked about, after the start of the word Zed filters
/// by there and not after the caret, the part of that word before the edit.
fn filtered_from_the_word(items: &mut [Value], asked: &Asked) {
    let line = &asked.line.text;
    let (word, caret) = word_before(line, asked.caret);
    for item in items {
        let start = &item["textEdit"]["range"]["start"];
        let Some(edit) = start["character"]
            .as_u64()
            .filter(|&edit| start["line"] == asked.line.number && word < edit && edit <= caret)
        else {
            continue;
        };
        let filter = item
            .get("filterText")
            .or_else(|| item.get("label"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        item["filterText"] = format!("{}{filter}", slice(line, word, edit)).into();
    }
}

/// Whether the tag item `item` would put back the tag that its edit
/// replaces on `line`: whether that text is its new text, spaces at either
/// end aside, as Gauge reads a tags line.
fn puts_back_its_tag(item: &Value, line: &Line) -> bool {
    let edit = &item["textEdit"];
    let range = &edit["range"];
    let replaced = (range["start"]["line"] == line.number && range["end"]["line"] == line.number)
        .then(|| range["start"]["character"].as_u64())
        .flatten()
        .zip(range["end"]["character"].as_u64())
        .map(|(start, end)| slice(&line.text, start, end));
    edit["newText"]
        .as_str()
        .zip(replaced)
        .is_some_and(|(new, replaced)| new.trim() == replaced.trim())
}

/// Where the word that Zed filters a completion list by starts, for the
/// caret at the column `caret` of `line`, and where the caret is, as far as
/// the line goes; both in UTF-16 code units. The word is the run of
/// letters, digits, `_` and `:` before the caret: Zed counts the first
/// three, and the extension's language configs add the colon
/// (`completion_query_characters`).
fn word_before(line: &str, caret: u64) -> (u64, u64) {
    let before = slice(line, 0, caret);
    let ahead_of_word =
        before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == ':');
    let units = |text: &str| text.encode_utf16().count() as u64;
    (units(ahead_of_word), units(before))
}

/// `line` from the column `start` to the column `end`, in UTF-16 code
/// units, as far as the line goes.
fn slice(line: &str, start: u64, end: u64) -> &str {
    let at = |units| {
        usize::try_from(columns::to_bytes(line, units)).map_or(line.len(), |at| at.min(line.len()))
    };
    let (start, end) = (at(start), at(end));
    line.get(start..end.max(start)).unwrap_or_default()
}

/// A piece of a step's text: one character, or a parameter (in a step
/// Gauge lists, `<name>`) or a value (in a typed step, `"value"` or
/// `<name>`), with the text it was read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part<'a> {
    Char(char, &'a str),
    Parameter(&'a str),
}

impl<'a> Part<'a> {
    fn text(self) -> &'a str {
        match self {
            Part::Char(_, text) | Part::Parameter(text) => text,
        }
    }

    /// The parameter or value of a typed step that starts `text`, if any:
    /// a value in quotes, where `\` keeps the character after it, or a name
    /// in angle brackets. One that is not closed is read as characters.
    fn typed(text: &'a str) -> Option<&'a str> {
        let close = match text.chars().next()? {
            '"' => '"',
            '<' => '>',
            _ => return None,
        };
        let mut chars = text.char_indices().skip(1);
        while let Some((at, c)) = chars.next() {
            if c == '\\' && close == '"' {
                chars.next();
            } else if c == close {
                return Some(&text[..at + c.len_utf8()]);
            }
        }
        None
    }

    /// The parameter of a listed step that starts `text`, if any: a name in
    /// angle brackets.
    fn listed(text: &'a str) -> Option<&'a str> {
        if !text.starts_with('<') {
            return None;
        }
        text.find('>').map(|end| &text[..=end])
    }
}

/// `text` in parts, its parameters as `parameter` finds them.
fn parts<'a>(text: &'a str, parameter: fn(&'a str) -> Option<&'a str>) -> Vec<Part<'a>> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let part = match parameter(rest) {
            Some(whole) => Part::Parameter(whole),
            None => Part::Char(c, &rest[..c.len_utf8()]),
        };
        rest = &rest[part.text().len()..];
        parts.push(part);
    }
    parts
}

/// The same letter, whatever its case.
fn same(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Where the typed step `typed` is in the step `listed`: the range of its
/// parts there, and for each of its parameters the value typed for it, if
/// any.
fn find<'a>(
    typed: &[Part<'a>],
    listed: &[Part<'_>],
) -> Option<(usize, usize, Vec<Option<&'a str>>)> {
    let parameters = listed
        .iter()
        .filter(|part| matches!(part, Part::Parameter(_)))
        .count();
    'start: for start in 0..=listed.len().checked_sub(typed.len())? {
        let mut values = vec![None; parameters];
        let mut parameter = listed[..start]
            .iter()
            .filter(|part| matches!(part, Part::Parameter(_)))
            .count();
        for (typed, listed) in typed.iter().zip(&listed[start..]) {
            match (typed, listed) {
                (Part::Char(a, _), Part::Char(b, _)) if same(*a, *b) => {}
                (Part::Parameter(value), Part::Parameter(_)) => {
                    values[parameter] = Some(*value);
                    parameter += 1;
                }
                _ => continue 'start,
            }
        }
        return Some((start, start + typed.len(), values));
    }
    None
}

/// How a step Gauge lists fits the typed step.
enum Fit {
    /// It holds the typed step, and taking it changes the line.
    Completes,
    /// Taking it would leave the line as it is.
    TypedInFull,
    /// It does not hold the typed step.
    Elsewhere,
}

/// How the step item `item` fits the typed step `typed` (in `typed_parts`)
/// on `line`; with the item made as it is to be kept when it completes it.
fn fit(item: &mut Value, typed: &str, typed_parts: &[Part<'_>], line: &str) -> Fit {
    let Some(label) = item["label"].as_str().map(str::to_string) else {
        return Fit::Elsewhere;
    };
    let listed = parts(&label, Part::listed);
    let Some((start, end, values)) = find(typed_parts, &listed) else {
        return Fit::Elsewhere;
    };
    let text_of = |parts: &[Part<'_>]| parts.iter().map(|part| part.text()).collect::<String>();
    item["filterText"] = format!(
        "{}{typed}{}",
        text_of(&listed[..start]),
        text_of(&listed[end..])
    )
    .into();
    let Some(edit) = item.get_mut("textEdit") else {
        return Fit::Completes;
    };
    if let Some(inserted) = edit["newText"]
        .as_str()
        .and_then(|snippet| with_values(snippet, &values))
    {
        edit["newText"] = inserted.into();
    }
    let replaced = edit["range"]["start"]["character"]
        .as_u64()
        .zip(edit["range"]["end"]["character"].as_u64())
        .map(|(start, end)| slice(line, start, end));
    let unchanged = edit["newText"]
        .as_str()
        .is_some_and(|snippet| Some(plain(snippet).as_str()) == replaced);
    if unchanged {
        Fit::TypedInFull
    } else {
        Fit::Completes
    }
}

/// Gauge's snippet `snippet` for a step with the parameters' values in
/// `values` put in place of their placeholders: a value in quotes between
/// the placeholder's quotes, a `<name>` instead of the placeholder and its
/// quotes. `None` when the snippet does not have one quoted placeholder for
/// each parameter, as Gauge writes them.
fn with_values(snippet: &str, values: &[Option<&str>]) -> Option<String> {
    let mut inserted = String::new();
    let mut rest = snippet;
    let mut count = 0;
    while let Some(at) = rest.find("\"${") {
        let placeholder = &rest[at..];
        let end = placeholder.find("}\"")? + 2;
        let value = values.get(count)?;
        inserted.push_str(&rest[..at]);
        match value {
            Some(value) if value.starts_with('"') => {
                inserted.push('"');
                inserted.push_str(&escaped(&value[1..value.len() - 1]));
                inserted.push('"');
            }
            Some(name) => inserted.push_str(&escaped(name)),
            None => inserted.push_str(&placeholder[..end]),
        }
        rest = &placeholder[end..];
        count += 1;
    }
    inserted.push_str(rest);
    (count == values.len()).then_some(inserted)
}

/// `text` as snippet text: with a `\` before each character a snippet
/// reads otherwise.
fn escaped(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '$' | '}') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// The text the snippet `snippet` inserts: each placeholder as its default
/// text, a tab stop as nothing, an escaped character as itself.
fn plain(snippet: &str) -> String {
    let mut text = String::with_capacity(snippet.len());
    let mut open = 0;
    let mut chars = snippet.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => text.extend(chars.next()),
            '$' if chars.peek() == Some(&'{') => {
                chars.next();
                while chars.next_if(char::is_ascii_digit).is_some() {}
                // `${1:text}`, or `${1}`, a tab stop: either ends at a `}`.
                chars.next_if_eq(&':');
                open += 1;
            }
            '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                while chars.next_if(char::is_ascii_digit).is_some() {}
            }
            '}' if open > 0 => open -= 1,
            c => text.push(c),
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Asked {
        Asked {
            line: Line {
                number: 4,
                text: text.to_string(),
            },
            caret: text.encode_utf16().count() as u64,
        }
    }

    /// An item as Gauge lists a step or a concept, replacing the line from
    /// column 2 to `end`.
    fn item(kind: &str, label: &str, snippet: &str, end: u64) -> Value {
        json!({"label": label, "detail": kind, "kind": 3, "documentation": label,
               "filterText": label, "insertTextFormat": 2,
               "textEdit": {"newText": snippet, "range": {
                   "start": {"line": 4, "character": 2}, "end": {"line": 4, "character": end}}}})
    }

    fn listed(end: u64) -> Value {
        json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": [
            item("Concept", "Count the vowels of <word> as <count>",
                 "Count the vowels of \"${1:word}\" as \"${0:count}\"", end),
            item("Step", "Vowels in English language are <aeiou>.",
                 "Vowels in English language are \"${0:aeiou}\".", end),
            item("Step", "The word <word> has <count> vowels.",
                 "The word \"${1:word}\" has \"${0:count}\" vowels.", end),
            item("Step", "A step at top level", "A step at top level", end),
            item("Step", "Pay now \u{2014} or later", "Pay now \u{2014} or later", end),
            item("Step", "Pay now", "Pay now", end),
        ]}})
    }

    fn answered(text: &str) -> Value {
        let asked = line(text);
        let mut answer = listed(asked.caret);
        assert!(super::answer(&mut answer, &asked));
        answer
    }

    fn labels(answer: &Value) -> Vec<&str> {
        answer["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect()
    }

    fn the<'a>(answer: &'a Value, label: &str) -> &'a Value {
        answer["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == label)
            .unwrap()
    }

    #[test]
    fn the_list_holds_the_steps_that_hold_the_whole_typed_step_anywhere_whatever_the_case() {
        let answer = answered("* vowels in");
        assert_eq!(labels(&answer), ["Vowels in English language are <aeiou>."]);
        assert_eq!(answer["result"]["isIncomplete"], true);
        assert_eq!(
            labels(&answered("* vowels")),
            [
                "Count the vowels of <word> as <count>",
                "Vowels in English language are <aeiou>.",
                "The word <word> has <count> vowels.",
            ]
        );
        assert_eq!(labels(&answered("* TOP le")), ["A step at top level"]);
        assert_eq!(
            labels(&answered("* or later")),
            ["Pay now \u{2014} or later"]
        );
    }

    #[test]
    fn an_empty_step_lists_every_item_as_gauge_gave_it_but_incomplete() {
        let mut expected = listed(2);
        expected["result"]["isIncomplete"] = true.into();
        assert_eq!(answered("* "), expected);
        let mut expected = listed(1);
        expected["result"]["isIncomplete"] = true.into();
        assert_eq!(answered("*"), expected);
    }

    #[test]
    fn a_new_step_that_no_step_holds_gets_an_empty_list() {
        for text in ["* Pay with the card ending \"4242\"", "* List the vowels"] {
            let answer = answered(text);
            assert_eq!(
                answer["result"],
                json!({"isIncomplete": true, "items": []}),
                "{text}"
            );
        }
    }

    #[test]
    fn a_typed_value_stands_for_any_parameter_and_is_inserted_in_its_place() {
        let answer = answered("* The word \"gauge\" h");
        assert_eq!(labels(&answer), ["The word <word> has <count> vowels."]);
        let item = the(&answer, "The word <word> has <count> vowels.");
        assert_eq!(
            item["textEdit"]["newText"],
            "The word \"gauge\" has \"${0:count}\" vowels."
        );
        assert_eq!(item["filterText"], "The word \"gauge\" has <count> vowels.");

        // Typed from the middle of a step, the value is the parameter it
        // stands at.
        let answer = answered("* has \"3\" vow");
        let item = the(&answer, "The word <word> has <count> vowels.");
        assert_eq!(
            item["textEdit"]["newText"],
            "The word \"${1:word}\" has \"3\" vowels."
        );

        // A `<name>`, as in a concept, stays a name.
        let answer = answered("* Count the vowels of <word> as");
        let item = the(&answer, "Count the vowels of <word> as <count>");
        assert_eq!(
            item["textEdit"]["newText"],
            "Count the vowels of <word> as \"${0:count}\""
        );
    }

    #[test]
    fn a_typed_value_is_inserted_as_snippet_text() {
        let answer = answered("* the word \"$5 a\\\"b}\" ha");
        let item = the(&answer, "The word <word> has <count> vowels.");
        assert_eq!(
            item["textEdit"]["newText"],
            "The word \"\\$5 a\\\\\"b\\}\" has \"${0:count}\" vowels."
        );
        assert_eq!(
            plain(item["textEdit"]["newText"].as_str().unwrap()),
            "The word \"$5 a\\\"b}\" has \"count\" vowels."
        );
    }

    #[test]
    fn the_filter_text_holds_the_typed_step_as_it_was_typed() {
        // Zed filters by the last word, minding capitals once it has one.
        let answer = answered("* the Word \"gauge\" Ha");
        let item = the(&answer, "The word <word> has <count> vowels.");
        assert_eq!(item["filterText"], "the Word \"gauge\" Has <count> vowels.");
        let answer = answered("* level");
        assert_eq!(
            the(&answer, "A step at top level")["filterText"],
            "A step at top level"
        );
    }

    #[test]
    fn a_step_typed_in_full_gets_an_empty_list() {
        let answer = answered("* A step at top level");
        assert_eq!(labels(&answer), Vec::<&str>::new());
        // Even when a longer step holds it.
        assert_eq!(
            labels(&answered("* Pay no")),
            ["Pay now \u{2014} or later", "Pay now"]
        );
        assert_eq!(labels(&answered("* Pay now")), Vec::<&str>::new());
        let answer = answered("* The word \"gauge\" has \"5\" vowels.");
        assert_eq!(labels(&answer), Vec::<&str>::new());
        // A different case is a change.
        let answer = answered("* a step at top level");
        assert_eq!(labels(&answer), ["A step at top level"]);
        // So is a step that goes on after the caret.
        let asked = Asked {
            line: Line {
                number: 4,
                text: "* A step at top level, and more".to_string(),
            },
            caret: 21,
        };
        let mut answer = listed(31);
        super::answer(&mut answer, &asked);
        assert_eq!(labels(&answer), ["A step at top level"]);
    }

    #[test]
    fn an_unclosed_value_is_read_as_characters() {
        assert_eq!(
            parts("a \"b", Part::typed),
            [
                Part::Char('a', "a"),
                Part::Char(' ', " "),
                Part::Char('"', "\""),
                Part::Char('b', "b")
            ]
        );
        assert_eq!(
            parts("\"a\\\"b\" <c>", Part::typed),
            [
                Part::Parameter("\"a\\\"b\""),
                Part::Char(' ', " "),
                Part::Parameter("<c>")
            ]
        );
    }

    #[test]
    fn a_list_that_is_not_of_steps_is_left_as_it_is() {
        let asked = line("* The word \"ga");
        for answer in [
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": [
                {"label": "gauge", "detail": "static", "kind": 6}]}}),
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": []}}),
            json!({"jsonrpc": "2.0", "id": 7, "result": null}),
        ] {
            let mut given = answer.clone();
            assert!(!super::answer(&mut given, &asked));
            assert_eq!(given, answer);
        }
    }

    /// A value as Gauge lists it inside the quotes of a parameter that
    /// starts at column 12.
    fn value(label: &str) -> Value {
        json!({"label": label, "kind": 6, "detail": "static", "filterText": format!("{label}\""),
               "textEdit": {"range": {"start": {"line": 4, "character": 12},
                                      "end": {"line": 4, "character": 13}},
                            "newText": format!("{label}\"")},
               "insertTextFormat": 1})
    }

    #[test]
    fn an_empty_value_is_dropped_and_the_others_are_left_as_they_are() {
        let asked = line("* The word \"");
        let mut answer = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                                "items": [value("gauge"), value(""), value("snap")]}});
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                   "items": [value("gauge"), value("snap")]}})
        );

        let mut answer = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                                "items": [value("")]}});
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": []}})
        );
    }

    /// A name as Gauge lists it inside the angle brackets of a parameter
    /// that starts at column 12.
    fn name(label: &str) -> Value {
        json!({"label": label, "kind": 6, "detail": "dynamic", "filterText": format!("{label}>"),
               "textEdit": {"range": {"start": {"line": 4, "character": 12},
                                      "end": {"line": 4, "character": 13}},
                            "newText": format!("{label}>")},
               "insertTextFormat": 1})
    }

    #[test]
    fn names_are_left_as_they_are_but_an_empty_one() {
        let asked = line("* The word <");
        let names = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                           "items": [name("first name"), name("count")]}});
        let mut answer = names.clone();
        assert!(!super::answer(&mut answer, &asked));
        assert_eq!(answer, names);

        let mut answer = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                                "items": [name("first name"), name(""), name("count")]}});
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(answer, names);
    }

    /// The tags Gauge lists on the tags line `text` with the caret at the
    /// column `caret`: each replaces the line from the column `start`,
    /// after the last colon or comma before the caret, to the column `end`
    /// with a space and the tag, and is filtered by the tag; in both, the
    /// tag is followed by `suffix`, the comma Gauge adds when its edit ends
    /// at a comma after the caret.
    fn tags_at(text: &str, caret: u64, start: u64, end: u64, suffix: &str) -> (Value, Asked) {
        let tag = |label: &str| {
            json!({"label": label, "kind": 6, "detail": "Tag", "sortText": format!("a{label}"),
                   "filterText": format!("{label}{suffix}"), "insertTextFormat": 1,
                   "textEdit": {"range": {"start": {"line": 4, "character": start},
                                          "end": {"line": 4, "character": end}},
                                "newText": format!(" {label}{suffix}")}})
        };
        let answer = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                            "items": [tag("smoke"), tag("vowels"), tag("slow")]}});
        (
            answer,
            Asked {
                caret,
                ..line(text)
            },
        )
    }

    /// The tags Gauge lists on the tags line `text` with the caret at its
    /// end, each replacing the line from the column `start` to the caret.
    fn tags(text: &str, start: u64) -> (Value, Asked) {
        let caret = line(text).caret;
        tags_at(text, caret, start, caret, "")
    }

    /// `answer` as the helper is to give it: marked incomplete, and each
    /// item filtered with `word` in front of its filter text.
    fn incomplete(mut answer: Value, word: &str) -> Value {
        answer["result"]["isIncomplete"] = true.into();
        for item in answer["result"]["items"].as_array_mut().unwrap() {
            let filter = item["filterText"].as_str().unwrap().to_string();
            item["filterText"] = format!("{word}{filter}").into();
        }
        answer
    }

    #[test]
    fn right_after_the_colon_tags_are_filtered_with_the_word_before_it() {
        for (text, start, word) in [
            ("Tags:", 5, "Tags:"),
            ("tags:", 5, "tags:"),
            ("  Tags:", 7, "Tags:"),
            ("Tags:s", 5, "Tags:"),
        ] {
            let (mut answer, asked) = tags(text, start);
            let expected = incomplete(answer.clone(), word);
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, expected, "{text}");
        }
        // With Gauge's comma: the caret right after the colon of
        // `Tags:, slow`.
        let (mut answer, asked) = tags_at("Tags:, slow", 5, 5, 6, ",");
        let expected = incomplete(answer.clone(), "Tags:");
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(answer, expected);
    }

    #[test]
    fn tags_after_a_space_or_a_comma_keep_their_filter_text() {
        for (text, start) in [
            ("Tags: ", 5),
            ("Tags: s", 5),
            ("Tags:smoke,", 11),
            ("tags: smoke,", 12),
            ("Tags: smoke, ", 12),
            ("Tags: smoke, vo", 12),
            ("Tags: smoke,vo", 12),
            ("Tags: caf\u{e9} \u{1f4da},", 14),
        ] {
            let (mut answer, asked) = tags(text, start);
            let expected = incomplete(answer.clone(), "");
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, expected, "{text}");
        }
    }

    #[test]
    fn a_tag_typed_in_full_gets_an_empty_list() {
        let empty = json!({"jsonrpc": "2.0", "id": 7,
                           "result": {"isIncomplete": true, "items": []}});
        for (mut answer, asked) in [
            tags("Tags: smoke", 5),
            tags("tags: slow", 5),
            tags("Tags:smoke", 5),
            tags("Tags: smoke, slow", 12),
            tags("Tags: smoke,slow", 12),
            tags("  Tags:  vowels  ", 7),
            // The caret after `smoke` in `Tags: smoke, slow`: Gauge's edit
            // takes in the comma after it and puts one back.
            tags_at("Tags: smoke, slow", 11, 5, 12, ","),
        ] {
            let text = asked.line.text.clone();
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, empty, "{text}");
        }
    }

    #[test]
    fn a_tag_still_being_typed_keeps_the_list() {
        for (mut answer, asked) in [
            tags("Tags: smok", 5),
            tags("Tags: smoke, sl", 12),
            tags_at("Tags: smo, slow", 9, 5, 10, ","),
        ] {
            let text = asked.line.text.clone();
            let expected = incomplete(answer.clone(), "");
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, expected, "{text}");
        }
    }

    #[test]
    fn an_empty_tag_is_dropped() {
        let (mut answer, asked) = tags("Tags: ", 5);
        let expected = incomplete(answer.clone(), "");
        let mut empty = answer["result"]["items"][0].clone();
        empty["label"] = "".into();
        answer["result"]["items"]
            .as_array_mut()
            .unwrap()
            .push(empty);
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(answer, expected);
    }

    #[test]
    fn the_word_zed_filters_by_is_letters_digits_underscores_and_colons() {
        assert_eq!(word_before("Tags:", 5), (0, 5));
        assert_eq!(word_before("Tags: smoke_2", 13), (6, 13));
        assert_eq!(word_before("Tags: smoke,", 12), (12, 12));
        assert_eq!(word_before("Tags: smoke,", 3), (0, 3));
        // A caret past the end of the line is taken at its end.
        assert_eq!(word_before("Tags:", 9), (0, 5));
        // Columns count UTF-16 code units: the emoji is two, and so is the
        // mathematical letter, which is a letter to Zed.
        assert_eq!(word_before("\u{1f4da} \u{1d400}b:", 6), (3, 6));
        assert_eq!(word_before("\u{1f4da}caf\u{e9}", 6), (2, 6));
    }

    #[test]
    fn a_step_with_an_empty_label_is_dropped() {
        let asked = line("* ");
        let mut answer = listed(2);
        let mut expected = answer.clone();
        expected["result"]["isIncomplete"] = true.into();
        answer["result"]["items"]
            .as_array_mut()
            .unwrap()
            .push(item("Step", "", "", 2));
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(answer, expected);
    }

    #[test]
    fn an_error_becomes_an_empty_list() {
        let mut answer = json!({"jsonrpc": "2.0", "id": 7, "error": {"code": 0,
                                "message": "Unable to parse text entered"}});
        assert!(super::answer(&mut answer, &line("* a {b}")));
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": true, "items": []}})
        );
    }

    #[test]
    fn a_snippet_without_a_placeholder_for_each_parameter_is_left_as_it_is() {
        assert_eq!(with_values("Say \"${1:a}\"", &[Some("\"x\""), None]), None);
        assert_eq!(with_values("Say it", &[Some("\"x\"")]), None);
        assert_eq!(with_values("Say it", &[]), Some("Say it".to_string()));
    }

    #[test]
    fn where_the_editor_asked_is_read_from_the_document() {
        let request = json!({"jsonrpc": "2.0", "id": 7, "method": "textDocument/completion",
            "params": {"textDocument": {"uri": "file:///p/a.spec"},
                       "position": {"line": 1, "character": 3}}});
        assert_eq!(
            asked(&request, |uri| (uri == "file:///p/a.spec")
                .then_some("# A\r\n* b\r\n")),
            Some(Asked {
                line: Line {
                    number: 1,
                    text: "* b".to_string()
                },
                caret: 3
            })
        );
        assert_eq!(asked(&request, |_| None), None);
    }

    #[test]
    fn the_typed_step_is_what_follows_the_star_up_to_the_caret() {
        assert_eq!(typed_step("* vowels in", 11), "vowels in");
        assert_eq!(typed_step("  *   vowels in", 9), "vow");
        assert_eq!(typed_step("*vowels", 7), "vowels");
        assert_eq!(typed_step("* ", 2), "");
        assert_eq!(typed_step("* ", 1), "");
        // Columns count UTF-16 code units: the emoji is two.
        assert_eq!(typed_step("* \u{1f4da} box", 5), "\u{1f4da} ");
    }
}
