//! Where a character is on a line, as the editor counts it and as Gauge
//! does.
//!
//! The language server protocol counts a position's `character` in UTF-16
//! code units, and Zed offers no other count. Gauge's language server
//! counts it in bytes of UTF-8, as Go indexes a string. On a line with a
//! character outside ASCII the two differ: `* ` followed by two Japanese
//! characters is 4 code units long and 8 bytes.
//!
//! A completion is where that shows: Gauge reads the text before the
//! editor's column, and answers with the range of the line its step
//! replaces, which ends at the line's length in bytes. Zed drops a
//! completion whose range ends past the line, so on such a line it would
//! list nothing. The helper gives Gauge the column of a completion request
//! in bytes, and gives the editor the ranges of the answer in UTF-16 code
//! units, both on the request's line as it was when the editor asked.
//!
//! Gauge's other columns are left as they are: it starts a diagnostic or
//! the place of a definition at the start of a line and ends it at the
//! line's length, and as a length in bytes is never less than one in UTF-16
//! code units, Zed, which ends such a range at the end of the line, ends it
//! at the same place. The positions of step functions in Kotlin files come
//! from the helper's own runner, which counts in UTF-16 code units.

use serde_json::Value;

/// The line a request's position is on, kept to give the answer's columns
/// in the editor's count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    pub number: u64,
    pub text: String,
}

/// Line `number` of `text`, as Gauge splits a document into lines: at each
/// `\n`, with `\r\n` taken as one.
fn line_of(text: &str, number: u64) -> Option<&str> {
    let line = text.split('\n').nth(usize::try_from(number).ok()?)?;
    Some(line.strip_suffix('\r').unwrap_or(line))
}

fn units_of(c: char) -> u64 {
    // A character outside the basic plane is a surrogate pair.
    if u32::from(c) > 0xFFFF { 2 } else { 1 }
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The column `units` UTF-16 code units into `line`, in bytes. A column
/// inside a character is taken at the character's start; a column past the
/// end of the line stays as far past it.
pub fn to_bytes(line: &str, units: u64) -> u64 {
    let mut counted = 0;
    for (at, c) in line.char_indices() {
        if counted + units_of(c) > units {
            return count(at);
        }
        counted += units_of(c);
    }
    count(line.len()) + (units - counted)
}

/// The column `bytes` into `line`, in UTF-16 code units. A column inside a
/// character is taken at the character's start; a column past the end of
/// the line stays as far past it.
pub fn to_units(line: &str, bytes: u64) -> u64 {
    let Ok(at) = usize::try_from(bytes) else {
        return bytes;
    };
    if at > line.len() {
        return to_units(line, count(line.len())) + (bytes - count(line.len()));
    }
    line[..line.floor_char_boundary(at)]
        .chars()
        .map(units_of)
        .sum()
}

/// The editor's completion request `request` as Gauge is to get it: with
/// its column in bytes of the line it is on, which `text_of` gives the
/// document's text for. With that line, for [`completion_answer`]. `None`
/// when Gauge counts the column as the editor does, on a line of ASCII
/// only, or when the document is not known.
pub fn completion_request<'a>(
    request: &Value,
    text_of: impl FnOnce(&str) -> Option<&'a str>,
) -> Option<(Value, Line)> {
    let params = &request["params"];
    let position = &params["position"];
    let number = position["line"].as_u64()?;
    let character = position["character"].as_u64()?;
    let text = line_of(text_of(params["textDocument"]["uri"].as_str()?)?, number)?;
    if text.is_ascii() {
        return None;
    }
    let mut request = request.clone();
    request["params"]["position"]["character"] = to_bytes(text, character).into();
    Some((
        request,
        Line {
            number,
            text: text.to_string(),
        },
    ))
}

/// Gives the editor Gauge's answer `answer` to a completion request on
/// `line` with its columns in UTF-16 code units: those of each item's
/// edits on that line, which is the only line Gauge's completions edit.
pub fn completion_answer(answer: &mut Value, line: &Line) {
    let items = match answer.get_mut("result") {
        Some(Value::Array(items)) => items,
        Some(Value::Object(list)) => match list.get_mut("items") {
            Some(Value::Array(items)) => items,
            _ => return,
        },
        _ => return,
    };
    for item in items {
        if let Some(edit) = item.get_mut("textEdit") {
            for range in ["range", "insert", "replace"] {
                edit_range(edit.get_mut(range), line);
            }
        }
        if let Some(Value::Array(edits)) = item.get_mut("additionalTextEdits") {
            for edit in edits {
                edit_range(edit.get_mut("range"), line);
            }
        }
    }
}

fn edit_range(range: Option<&mut Value>, line: &Line) {
    let Some(range) = range else { return };
    for end in ["start", "end"] {
        let Some(position) = range.get_mut(end) else {
            continue;
        };
        if position["line"].as_u64() != Some(line.number) {
            continue;
        }
        if let Some(bytes) = position["character"].as_u64() {
            position["character"] = to_units(&line.text, bytes).into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `* `, two Japanese characters, then the emoji U+1F4DA, then `x`:
    /// columns 0, 2, 3, 4, 6 in code units are 0, 2, 5, 8, 12 in bytes.
    const LINE: &str = "* \u{4ed5}\u{69d8}\u{1f4da}x";

    #[test]
    fn a_column_in_code_units_is_given_in_bytes() {
        let bytes: Vec<u64> = (0..=7).map(|units| to_bytes(LINE, units)).collect();
        // Code unit 5 is inside the emoji: its start.
        assert_eq!(bytes, [0, 1, 2, 5, 8, 8, 12, 13]);
    }

    #[test]
    fn a_column_in_bytes_is_given_in_code_units() {
        let units: Vec<u64> = (0..=13).map(|bytes| to_units(LINE, bytes)).collect();
        // A byte inside a character counts from the character's start.
        assert_eq!(units, [0, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4, 4, 6, 7]);
    }

    #[test]
    fn a_column_past_the_end_of_the_line_stays_as_far_past_it() {
        assert_eq!(to_bytes(LINE, 10), 16);
        assert_eq!(to_units(LINE, 16), 10);
        assert_eq!(to_units(LINE, 10_000), 7 + 10_000 - 13);
    }

    #[test]
    fn lines_are_split_as_gauge_splits_them() {
        let text = "# A\r\n\n* \u{4ed5}\r\n* b";
        assert_eq!(line_of(text, 0), Some("# A"));
        assert_eq!(line_of(text, 2), Some("* \u{4ed5}"));
        assert_eq!(line_of(text, 3), Some("* b"));
        assert_eq!(line_of(text, 4), None);
    }

    fn request(line: u64, character: u64) -> Value {
        json!({"jsonrpc": "2.0", "id": 7, "method": "textDocument/completion", "params": {
            "textDocument": {"uri": "file:///p/specs/a.spec"},
            "position": {"line": line, "character": character}}})
    }

    #[test]
    fn a_completion_request_on_a_line_outside_ascii_is_counted_in_bytes() {
        let text = format!("# A\n\n{LINE}\n");
        let (sent, line) = completion_request(&request(2, 4), |uri| {
            (uri == "file:///p/specs/a.spec").then_some(text.as_str())
        })
        .unwrap();
        assert_eq!(sent, {
            let mut expected = request(2, 4);
            expected["params"]["position"]["character"] = json!(8);
            expected
        });
        assert_eq!(
            line,
            Line {
                number: 2,
                text: LINE.to_string()
            }
        );
    }

    #[test]
    fn a_completion_request_on_ascii_or_on_an_unknown_document_is_left_alone() {
        assert_eq!(completion_request(&request(0, 2), |_| Some("* a\n")), None);
        assert_eq!(completion_request(&request(0, 2), |_| None), None);
        assert_eq!(completion_request(&request(5, 2), |_| Some(LINE)), None);
    }

    #[test]
    fn the_edits_of_a_completion_answer_are_given_in_code_units() {
        let line = Line {
            number: 2,
            text: LINE.to_string(),
        };
        let edit = |start: u64, end: u64| json!({"start": {"line": 2, "character": start}, "end": {"line": 2, "character": end}});
        let mut answer = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": [
            {"label": "a", "textEdit": {"range": edit(2, 13), "newText": "a"}},
            {"label": "b", "textEdit": {"insert": edit(2, 8), "replace": edit(2, 13), "newText": "b"},
             "additionalTextEdits": [{"range": edit(12, 13), "newText": ""},
                                     {"range": {"start": {"line": 0, "character": 12},
                                                "end": {"line": 0, "character": 13}}, "newText": ""}]},
            {"label": "c"}]}});
        completion_answer(&mut answer, &line);
        let items = &answer["result"]["items"];
        assert_eq!(items[0]["textEdit"]["range"], edit(2, 7));
        assert_eq!(items[1]["textEdit"]["insert"], edit(2, 4));
        assert_eq!(items[1]["textEdit"]["replace"], edit(2, 7));
        assert_eq!(items[1]["additionalTextEdits"][0]["range"], edit(6, 7));
        // An edit on another line is not on the line the columns are known for.
        assert_eq!(
            items[1]["additionalTextEdits"][1]["range"]["end"]["character"],
            13
        );
        assert_eq!(items[2], json!({"label": "c"}));

        let mut bare = json!({"jsonrpc": "2.0", "id": 7, "result": [
            {"label": "a", "textEdit": {"range": edit(2, 13), "newText": "a"}}]});
        completion_answer(&mut bare, &line);
        assert_eq!(bare["result"][0]["textEdit"]["range"], edit(2, 7));
    }

    #[test]
    fn an_error_or_an_empty_answer_is_left_as_it_is() {
        let line = Line {
            number: 2,
            text: LINE.to_string(),
        };
        for answer in [
            json!({"jsonrpc": "2.0", "id": 7, "error": {"code": -32603,
                   "message": "Unable to parse text entered"}}),
            json!({"jsonrpc": "2.0", "id": 7, "result": null}),
        ] {
            let mut given = answer.clone();
            completion_answer(&mut given, &line);
            assert_eq!(given, answer);
        }
    }
}
