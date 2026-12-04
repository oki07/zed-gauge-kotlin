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
//! standing for any parameter. With the caret in the middle of a step, an
//! item is kept only if its step also holds what follows the caret, further
//! on: as an item replaces the whole step, taking it then keeps all that is
//! on the line, words and values. It marks the list incomplete, so that
//! Zed asks again at the next keystroke instead of filtering the old list.
//! Each item it keeps:
//!
//! - inserts the values already typed, before the caret and after it, in
//!   place of their parameters, so that only the parameters still to fill
//!   are placeholders;
//! - has as the default of each placeholder still to fill the value Gauge
//!   shows the parameter by, as snippet text: Gauge puts in a value such
//!   as `${order}` as it is, a snippet Zed cannot read, and Zed would then
//!   put in the snippet's text, `"${0:${order}}"`, as it is;
//! - is filtered by Zed by the step's text with the typed part as it was
//!   typed, so that Zed's own filter by the word before the caret, which
//!   minds capitals once that word has one, keeps what the helper kept;
//! - has no documentation where Gauge's only repeats its label, the step's
//!   text: Zed shows a documentation of one line at the right of the item's
//!   row, after the label and the detail (`Step` or `Concept`), so each row
//!   would show its step twice.
//!
//! A step typed in full, one that an item would leave as it is, gets an
//! empty list, even when a longer step holds it: Enter at the end of it
//! starts the next step instead of taking the longer one.
//!
//! Inside the quotes of a value or the angle brackets of a name, Gauge's
//! item replaces the text from the opening quote or bracket to the next
//! closing one after the caret, or to the end of the line when none
//! follows. Where none follows, or the one that follows closes another
//! value or name further on, the value or name the caret is in is not
//! closed, as when a quote or a `<` is typed in front of a word, and what
//! follows the caret is not part of it: the helper ends the item's edit at
//! the caret.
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
//! A tag's item replaces the text from the colon or the comma before the
//! caret to the next comma after it, or to the end of the line. The helper
//! ends the edit at the caret instead unless what it would replace after
//! the caret is the end of the item's text, as Zed's default
//! `lsp_insert_mode`, `replace_suffix`, does with an edit that offers both:
//! a tag taken in front of another is put there, and the other stays.
//!
//! A list of tags is marked incomplete too, so that Zed asks again at each
//! keystroke, and a tag typed in full gets an empty list, as a step does:
//! once the text an item's edit replaces, up to the caret, is the text it
//! would put there, spaces at either end aside, Enter at the end of `Tags:
//! smoke` starts the next line instead of taking `smoke` again.
//!
//! In a list of values, the helper keeps only the values that contain the
//! text from the opening quote to the caret, in one piece and whatever the
//! case of its letters, as the Gauge plugin for IntelliJ matches them.
//! Zed's own filter keeps any value that holds the typed characters in
//! order, however far apart: in a file with a value `9780141439563`,
//! changing `"12"` to `"13"` would open a list of it, selected, and Enter
//! would put it in place of `13`. The list is marked incomplete as well, and a value
//! typed in full gets an empty list: once the text from the opening quote
//! to the caret is one of the values, with nothing of the value after the
//! caret but its closing quote. While a list is open, Zed's Tab takes the
//! selected item, also in a placeholder of a step taken from the list,
//! where taking the value typed would only put the caret after the closing
//! quote; with no list, Tab moves to the next placeholder. A value that
//! only begins a longer one keeps the list. A list of names is marked
//! incomplete only where it is narrowed, as below, and a name typed in
//! full keeps it.
//!
//! Zed filters a list by the word before the caret. Inside a value or a
//! name, the extension's language configs make every printable ASCII
//! character part of that word, but a character outside ASCII that is not
//! a letter or a digit, such as an arrow, still ends it; on a tags line it
//! ends at any character but a letter, a digit, `_` and `:`. Where the
//! typed name or tag holds one, the helper drops the items that do not
//! hold all of it, its characters in order and whatever their case, as
//! Zed's filter matches, and marks the list incomplete: an item that held
//! only the last word would replace the rest.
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
/// as it is: a list that is not of steps, values or tags, such as one of a
/// parameter's names, with no item whose label is empty.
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
    let all = |detail: &str| !items.is_empty() && items.iter().all(|item| item["detail"] == detail);
    if all("Tag") {
        filtered_from_the_word(items, asked);
        for item in items.iter_mut() {
            if !replaces_the_end_of(item, asked) {
                end_at_the_caret(item, asked);
            }
        }
        narrowed(items, asked, |c| {
            c.is_alphanumeric() || c == '_' || c == ':'
        });
        if items.iter().any(|item| puts_back_its_tag(item, asked)) {
            items.clear();
        }
        list["isIncomplete"] = true.into();
        return true;
    }
    let closer = if all("static") {
        '"'
    } else if all("dynamic") {
        '>'
    } else {
        ' '
    };
    if closer != ' ' {
        let mut changed = blank;
        for item in items.iter_mut() {
            if !closed_by(item, asked, closer) {
                changed |= end_at_the_caret(item, asked);
            }
        }
        if closer == '"' {
            contain_the_typed_value(items, asked);
            if items.iter().any(|item| puts_back_its_value(item, asked)) {
                items.clear();
            }
            list["isIncomplete"] = true.into();
            return true;
        }
        if narrowed(items, asked, |c| {
            c.is_alphanumeric() || c == '_' || c == ' ' || c.is_ascii_graphic()
        }) {
            list["isIncomplete"] = true.into();
            changed = true;
        }
        return changed;
    }
    if !steps {
        return blank;
    }
    let typed = typed_step(&asked.line.text, asked.caret);
    let typed_parts = parts(&typed, Part::typed);
    let rest = rest_of_step(&asked.line.text, asked.caret, typed.is_empty());
    let rest_parts = parts(rest, Part::typed);
    let mut typed_in_full = false;
    items.retain_mut(
        |item| match fit(item, &typed, &typed_parts, &rest_parts, &asked.line.text) {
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
    for item in items.iter_mut() {
        if item.get("documentation") == item.get("label")
            && let Some(item) = item.as_object_mut()
        {
            item.remove("documentation");
        }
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

/// What follows the column `caret` (in UTF-16 code units) on the step
/// `line`, without the blanks at its end, which Gauge does not read; and
/// without those at its start when nothing of the step is typed before the
/// caret (`nothing_before`), as when the caret is right after the `*`.
fn rest_of_step(line: &str, caret: u64, nothing_before: bool) -> &str {
    let rest = after_the_caret(line, caret).trim_end();
    if nothing_before {
        rest.trim_start()
    } else {
        rest
    }
}

/// What follows the column `caret` (in UTF-16 code units) on `line`.
fn after_the_caret(line: &str, caret: u64) -> &str {
    slice(line, caret, line.encode_utf16().count() as u64)
}

/// The columns of the line asked about that the edit of `item` replaces,
/// from its start to its end, in UTF-16 code units; `None` when the edit is
/// not on that line.
fn edit_columns(item: &Value, asked: &Asked) -> Option<(u64, u64)> {
    let range = &item["textEdit"]["range"];
    let on_the_line =
        range["start"]["line"] == asked.line.number && range["end"]["line"] == asked.line.number;
    on_the_line
        .then(|| range["start"]["character"].as_u64())
        .flatten()
        .zip(range["end"]["character"].as_u64())
}

/// Ends the edit of `item` at the caret when it ends after it. Whether it
/// did.
fn end_at_the_caret(item: &mut Value, asked: &Asked) -> bool {
    let after = edit_columns(item, asked).is_some_and(|(_, end)| end > asked.caret);
    if after {
        item["textEdit"]["range"]["end"]["character"] = asked.caret.into();
    }
    after
}

/// Whether the edit of the value or name `item` ends at the caret, or after
/// it at the character `closer` that closes the value or name the caret is
/// in: a `>` with no `<` of another name before it, or a quote followed by
/// an even number of quotes, those of the values after it, as Gauge pairs
/// them (a quote after a `\` is part of a value).
fn closed_by(item: &Value, asked: &Asked, closer: char) -> bool {
    let line = &asked.line.text;
    edit_columns(item, asked).is_none_or(|(_, end)| {
        let taken = slice(line, asked.caret, end);
        end <= asked.caret
            || taken.ends_with(closer)
                && match closer {
                    '>' => !taken.contains('<'),
                    _ => quotes(after_the_caret(line, asked.caret)) % 2 == 1,
                }
    })
}

/// How many quotes `text` holds that are not after a `\`.
fn quotes(text: &str) -> usize {
    let mut count = 0;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '"' => count += 1,
            _ => {}
        }
    }
    count
}

/// Whether the edit of the tag `item` ends at the caret, or takes in after
/// it only text that ends the item's new text, whatever the case of its
/// letters: the rest of the tag the caret is in, or Gauge's comma.
fn replaces_the_end_of(item: &Value, asked: &Asked) -> bool {
    let new = item["textEdit"]["newText"].as_str().unwrap_or_default();
    edit_columns(item, asked).is_none_or(|(_, end)| {
        end <= asked.caret
            || new
                .to_lowercase()
                .ends_with(&slice(&asked.line.text, asked.caret, end).to_lowercase())
    })
}

/// Drops from `items`, a list whose edits start where the typed name or tag
/// does, the items whose label does not hold it, when Zed's word
/// does not take in all of it: when it holds a character that `in_word`
/// says is not part of that word. Whether it did.
fn narrowed(items: &mut Vec<Value>, asked: &Asked, in_word: fn(char) -> bool) -> bool {
    let Some((start, _)) = items.first().and_then(|item| edit_columns(item, asked)) else {
        return false;
    };
    let typed = slice(&asked.line.text, start, asked.caret).trim_start();
    if typed.chars().all(in_word) {
        return false;
    }
    items.retain(|item| {
        item["label"]
            .as_str()
            .is_some_and(|label| holds_in_order(label, typed))
    });
    true
}

/// Keeps of `items`, a list of values whose edits start where the typed
/// value does, the values that contain it, whatever the case of their
/// letters.
fn contain_the_typed_value(items: &mut Vec<Value>, asked: &Asked) {
    let Some((start, _)) = items.first().and_then(|item| edit_columns(item, asked)) else {
        return;
    };
    let typed = slice(&asked.line.text, start, asked.caret).to_lowercase();
    items.retain(|item| {
        item["label"]
            .as_str()
            .is_some_and(|label| label.to_lowercase().contains(&typed))
    });
}

/// Whether `text` holds the characters of `typed` in their order, not
/// necessarily side by side, whatever the case of its letters: as Zed's
/// filter matches.
fn holds_in_order(text: &str, typed: &str) -> bool {
    let mut chars = text.chars();
    typed.chars().all(|t| chars.any(|c| same(c, t)))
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
/// replaces, up to the caret and no further: whether that text is its new
/// text, spaces at either end aside, as Gauge reads a tags line.
fn puts_back_its_tag(item: &Value, asked: &Asked) -> bool {
    let replaced = edit_columns(item, asked)
        .filter(|&(_, end)| end == asked.caret)
        .map(|(start, end)| slice(&asked.line.text, start, end));
    item["textEdit"]["newText"]
        .as_str()
        .zip(replaced)
        .is_some_and(|(new, replaced)| new.trim() == replaced.trim())
}

/// Whether the value item `item` would put back the value the caret is at
/// the end of: whether the text its edit replaces up to the caret is its
/// value, and what it replaces after the caret no more than the closing
/// quote.
fn puts_back_its_value(item: &Value, asked: &Asked) -> bool {
    let line = &asked.line.text;
    edit_columns(item, asked)
        .filter(|&(start, _)| start <= asked.caret)
        .is_some_and(|(start, end)| {
            item["label"].as_str() == Some(slice(line, start, asked.caret))
                && matches!(slice(line, asked.caret, end), "" | "\"")
        })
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

/// Where the typed step `typed` is first in the step `listed`, from its
/// part `from` on: the range of its parts there, and for each of the
/// listed step's parameters the value typed for it, if any.
fn find<'a>(
    typed: &[Part<'a>],
    listed: &[Part<'_>],
    from: usize,
) -> Option<(usize, usize, Vec<Option<&'a str>>)> {
    let parameters = listed
        .iter()
        .filter(|part| matches!(part, Part::Parameter(_)))
        .count();
    'start: for start in from..=listed.len().checked_sub(typed.len())? {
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
/// and what follows the caret on `line` (`rest`, in parts); with the item
/// made as it is to be kept when it completes it.
fn fit(
    item: &mut Value,
    typed: &str,
    typed_parts: &[Part<'_>],
    rest: &[Part<'_>],
    line: &str,
) -> Fit {
    let Some(label) = item["label"].as_str().map(str::to_string) else {
        return Fit::Elsewhere;
    };
    let listed = parts(&label, Part::listed);
    let Some((start, end, mut values)) = find(typed_parts, &listed, 0) else {
        return Fit::Elsewhere;
    };
    if !rest.is_empty() {
        let Some((_, _, after)) = find(rest, &listed, end) else {
            return Fit::Elsewhere;
        };
        for (value, after) in values.iter_mut().zip(after) {
            *value = value.or(after);
        }
    }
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
    let defaults: Vec<&str> = listed
        .iter()
        .filter_map(|part| match part {
            Part::Parameter(text) => Some(&text[1..text.len() - 1]),
            Part::Char(..) => None,
        })
        .collect();
    if let Some(inserted) = edit["newText"]
        .as_str()
        .and_then(|snippet| with_values(snippet, &defaults, &values))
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
/// quotes. A placeholder still to fill keeps its default, as snippet text.
///
/// Gauge makes the label and the snippet of a step from the same text and
/// the same values (`getParameterizeStepValue` and `addPlaceHolders` in its
/// source): each parameter is `<value>` in the label and `"${n:value}"` in
/// the snippet, the value as one of the step's uses gives it, in neither
/// escaped. `defaults` holds those values, in the label's order, and each
/// is put back escaped: a `$`, a `}` or a `\` in it, as in `${order}`,
/// would make the snippet one that Zed cannot read, and Zed would put in
/// its text as it is. `None` when the snippet does not have for each
/// parameter, in turn, a quoted placeholder with its value, as Gauge
/// writes them.
fn with_values(snippet: &str, defaults: &[&str], values: &[Option<&str>]) -> Option<String> {
    let mut inserted = String::new();
    let mut rest = snippet;
    for (default, value) in defaults.iter().zip(values) {
        let at = rest.find("\"${")?;
        let number = &rest[at + 3..];
        let digits = number.find(|c: char| !c.is_ascii_digit())?;
        let after = number[digits..]
            .strip_prefix(':')
            .and_then(|text| text.strip_prefix(default))
            .and_then(|text| text.strip_prefix("}\""))
            .filter(|_| digits > 0)?;
        inserted.push_str(&rest[..at]);
        match value {
            Some(value) if value.starts_with('"') => {
                inserted.push('"');
                inserted.push_str(&escaped(&value[1..value.len() - 1]));
                inserted.push('"');
            }
            Some(name) => inserted.push_str(&escaped(name)),
            None => {
                inserted.push_str(&rest[at..at + 3 + digits + 1]);
                inserted.push_str(&escaped(default));
                inserted.push_str("}\"");
            }
        }
        rest = after;
    }
    if defaults.len() != values.len() || rest.contains("\"${") {
        return None;
    }
    inserted.push_str(rest);
    Some(inserted)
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

    /// `text` with the caret where its `|` is, and the `|` taken out.
    fn at(text: &str) -> Asked {
        let caret = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        Asked {
            caret: text[..caret].encode_utf16().count() as u64,
            ..line(&text)
        }
    }

    /// The steps the helper lists on the step `text` with the caret at its
    /// `|`, each replacing the step to the end of the line, as Gauge's do.
    fn answered_at(text: &str) -> Value {
        let asked = at(text);
        let mut answer = listed(asked.line.text.encode_utf16().count() as u64);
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

    /// Gauge's list ending at column `end`, marked incomplete and without
    /// the documentation that repeats each label.
    fn as_shown(end: u64) -> Value {
        let mut expected = listed(end);
        expected["result"]["isIncomplete"] = true.into();
        for item in expected["result"]["items"].as_array_mut().unwrap() {
            item.as_object_mut().unwrap().remove("documentation");
        }
        expected
    }

    #[test]
    fn an_empty_step_lists_every_item_as_gauge_gave_it_but_incomplete_and_undocumented() {
        assert_eq!(answered("* "), as_shown(2));
        assert_eq!(answered("*"), as_shown(1));
    }

    #[test]
    fn an_item_keeps_a_documentation_that_says_more_than_its_label() {
        let asked = line("* vowels in");
        let mut answer = listed(asked.caret);
        answer["result"]["items"][1]["documentation"] = "Lists the vowels.".into();
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(
            answer["result"]["items"][0]["documentation"],
            "Lists the vowels."
        );
        assert_eq!(answer["result"]["items"][0]["detail"], "Step");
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
    fn a_value_given_as_a_parameter_s_default_is_put_in_as_snippet_text() {
        // Gauge shows a step by the values of one of its uses, here
        // `"${order}"`, and puts them in its snippet as they are: Zed would
        // read `${order}` as a placeholder of its own, fail to read the
        // snippet, and put in its text as it is.
        let items = |end: u64| {
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": [
                item("Step", "The warehouse ships the order <${order}>",
                     "The warehouse ships the order \"${0:${order}}\"", end),
                item("Step", "The shop records the order <${order}> as <cancelled>",
                     "The shop records the order \"${1:${order}}\" as \"${0:cancelled}\"", end),
                item("Step", "Note <a\\b {c}>", "Note \"${0:a\\b {c}}\"", end),
            ]}})
        };
        let given = |text: &str| {
            let asked = line(text);
            let mut answer = items(asked.caret);
            assert!(super::answer(&mut answer, &asked), "{text}");
            answer
        };
        let snippet = |answer: &Value, label: &str| {
            the(answer, label)["textEdit"]["newText"]
                .as_str()
                .unwrap()
                .to_string()
        };
        for (text, label, inserted, put_in) in [
            (
                "* ",
                "The warehouse ships the order <${order}>",
                "The warehouse ships the order \"${0:\\${order\\}}\"",
                "The warehouse ships the order \"${order}\"",
            ),
            (
                "* the order",
                "The shop records the order <${order}> as <cancelled>",
                "The shop records the order \"${1:\\${order\\}}\" as \"${0:cancelled}\"",
                "The shop records the order \"${order}\" as \"cancelled\"",
            ),
            (
                "* as \"returned\"",
                "The shop records the order <${order}> as <cancelled>",
                "The shop records the order \"${1:\\${order\\}}\" as \"returned\"",
                "The shop records the order \"${order}\" as \"returned\"",
            ),
            (
                "* note",
                "Note <a\\b {c}>",
                "Note \"${0:a\\\\b {c\\}}\"",
                "Note \"a\\b {c}\"",
            ),
        ] {
            let answer = given(text);
            assert_eq!(snippet(&answer, label), inserted, "{text}");
            assert_eq!(plain(&snippet(&answer, label)), put_in, "{text}");
        }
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
        // With the caret in the middle of the step, the whole line counts.
        let answer = answered_at("* The wo|rd \"gauge\" has \"5\" vowels.");
        assert_eq!(labels(&answer), Vec::<&str>::new());
    }

    #[test]
    fn in_the_middle_of_a_step_the_list_holds_the_steps_that_also_hold_what_follows() {
        // Taking the step keeps the words and the values after the caret.
        let answer = answered_at("* The wo| \"gauge\" has \"3\" vowels.");
        assert_eq!(labels(&answer), ["The word <word> has <count> vowels."]);
        let item = the(&answer, "The word <word> has <count> vowels.");
        assert_eq!(
            item["textEdit"]["newText"],
            "The word \"gauge\" has \"3\" vowels."
        );
        // Values before the caret and after it.
        let answer = answered_at("* The word \"gauge\" ha| \"3\"");
        let item = the(&answer, "The word <word> has <count> vowels.");
        assert_eq!(
            item["textEdit"]["newText"],
            "The word \"gauge\" has \"3\" vowels."
        );
        // What follows the caret is held further on, whatever its case,
        // after blanks at the line's end are left out.
        let answer = answered_at("* the| VOWELS.  ");
        assert_eq!(labels(&answer), ["The word <word> has <count> vowels."]);
        // Nothing typed before the caret: what follows it alone.
        let answer = answered_at("* |vowels of");
        assert_eq!(labels(&answer), ["Count the vowels of <word> as <count>"]);
        // A step that does not hold what follows the caret is not listed,
        // so that taking one never drops it.
        for text in [
            "* A step at top| level, and more",
            "* The wo|rd \"gauge\" has \"3\" vowels, and more",
            "* Vowels| \"aeiou\" in English",
            "* Pay| sooner",
        ] {
            assert_eq!(labels(&answered_at(text)), Vec::<&str>::new(), "{text}");
        }
    }

    #[test]
    fn what_follows_the_caret_is_read_to_the_end_of_the_line() {
        assert_eq!(rest_of_step("* a b  ", 3, false), " b");
        assert_eq!(rest_of_step("*  a b", 1, true), "a b");
        assert_eq!(rest_of_step("* a", 3, false), "");
        // Columns count UTF-16 code units: the emoji is two.
        assert_eq!(rest_of_step("* \u{1f4da} box", 4, false), " box");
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
        let asked = line("* The name <fi");
        for answer in [
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false, "items": [
                {"label": "first name", "detail": "dynamic", "kind": 6}]}}),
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
    fn an_empty_value_is_dropped_and_the_others_are_kept() {
        let asked = at("* The word \"|\"");
        let mut answer = json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": false,
                                "items": [value("gauge"), value(""), value("snap")]}});
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(
            answer,
            json!({"jsonrpc": "2.0", "id": 7, "result": {"isIncomplete": true,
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
        let asked = at("* The word <|>");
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
            // A tag typed in full before a comma: Gauge's edit takes in the
            // comma after the caret and puts one back, so it does not end
            // at the caret, and the list stays, as anywhere in an existing
            // tags line. Enter puts the caret after the comma.
            tags_at("Tags: smoke, slow", 11, 5, 12, ","),
        ] {
            let text = asked.line.text.clone();
            let expected = incomplete(answer.clone(), "");
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, expected, "{text}");
        }
    }

    /// Where the edit of each item of `answer` starts and ends, by label.
    fn edits(answer: &Value) -> Vec<(&str, u64, u64)> {
        answer["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                let range = &item["textEdit"]["range"];
                (
                    item["label"].as_str().unwrap(),
                    range["start"]["character"].as_u64().unwrap(),
                    range["end"]["character"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn a_tag_taken_in_front_of_another_is_put_at_the_caret() {
        for (text, caret, start, end, suffix, edited) in [
            // In front of the last tag: Gauge's edit runs to the end of
            // the line. Only the tag that is already there keeps it.
            (
                "Tags: smoke, vowels",
                13,
                12,
                19,
                "",
                [("smoke", 12, 13), ("vowels", 12, 19), ("slow", 12, 13)],
            ),
            (
                "Tags: smoke, vowels",
                12,
                12,
                19,
                "",
                [("smoke", 12, 12), ("vowels", 12, 19), ("slow", 12, 12)],
            ),
            // In front of a tag with a comma after it: Gauge's edit takes
            // in the comma, and its item puts one back.
            (
                "Tags: smoke, vowels",
                5,
                5,
                12,
                ",",
                [("smoke", 5, 12), ("vowels", 5, 5), ("slow", 5, 5)],
            ),
            // In the middle of a tag, the rest of it.
            (
                "Tags: smo|ke, slow",
                9,
                5,
                12,
                ",",
                [("smoke", 5, 12), ("vowels", 5, 9), ("slow", 5, 9)],
            ),
            (
                "Tags: SMO|KE",
                9,
                5,
                11,
                "",
                [("smoke", 5, 11), ("vowels", 5, 9), ("slow", 5, 9)],
            ),
            // Typed up to a comma: only Gauge's comma follows.
            (
                "Tags: smoke, sl, vowels",
                15,
                12,
                16,
                ",",
                [("smoke", 12, 16), ("vowels", 12, 16), ("slow", 12, 16)],
            ),
            // Columns count UTF-16 code units: the emoji is two.
            (
                "Tags: \u{1f4da}, vowels",
                10,
                9,
                16,
                "",
                [("smoke", 9, 10), ("vowels", 9, 16), ("slow", 9, 10)],
            ),
        ] {
            let text = text.replacen('|', "", 1);
            let (mut answer, asked) = tags_at(&text, caret, start, end, suffix);
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(edits(&answer), edited, "{text}");
            assert_eq!(answer["result"]["isIncomplete"], true, "{text}");
        }
    }

    #[test]
    fn a_tag_with_a_character_that_ends_zeds_word_narrows_the_list() {
        let (mut answer, asked) = tags("Tags: smoke-t", 5);
        let mut more = answer["result"]["items"][0].clone();
        more["label"] = "smoke-test".into();
        answer["result"]["items"].as_array_mut().unwrap().push(more);
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(labels(&answer), ["smoke-test"]);
        assert_eq!(answer["result"]["isIncomplete"], true);
    }

    /// The values or names Gauge lists, with the labels `labels`, on the
    /// step `text` with the caret at its `|`, inside the value or name the
    /// caret is in, as Gauge finds them: each replaces the text from the
    /// last quote or `<` before the caret, whichever is later, to the end
    /// of the next closing quote or `>` after the caret, or to the end of
    /// the line, with its label and that closing character.
    fn parameters_at(text: &str, labels: &[&str]) -> (Value, Asked) {
        let asked = at(text);
        let line = asked.line.text.as_str();
        let units = |text: &str| text.encode_utf16().count() as u64;
        let before = slice(line, 0, asked.caret);
        let (open, closer, detail) = match (before.rfind('"'), before.rfind('<')) {
            (Some(quote), bracket) if bracket.is_none_or(|bracket| quote > bracket) => {
                (quote, '"', "static")
            }
            (_, Some(bracket)) => (bracket, '>', "dynamic"),
            _ => panic!("no value or name at the caret of {text}"),
        };
        let after = &line[before.len()..];
        let start = units(&before[..open]) + 1;
        let end = after
            .find(closer)
            .map_or(units(line), |at| asked.caret + units(&after[..at]) + 1);
        let item = |label: &str| {
            json!({"label": label, "kind": 6, "detail": detail,
                   "filterText": format!("{label}{closer}"), "insertTextFormat": 1,
                   "textEdit": {"range": {"start": {"line": 4, "character": start},
                                          "end": {"line": 4, "character": end}},
                                "newText": format!("{label}{closer}")}})
        };
        let items: Vec<Value> = labels.iter().map(|label| item(label)).collect();
        let answer = json!({"jsonrpc": "2.0", "id": 7,
                            "result": {"isIncomplete": false, "items": items}});
        (answer, asked)
    }

    /// `answer`, a list of values or names, as the helper gives it when it
    /// changes nothing in its items: a list of values marked incomplete.
    fn as_given(mut answer: Value) -> Value {
        if answer["result"]["items"][0]["detail"] == "static" {
            answer["result"]["isIncomplete"] = true.into();
        }
        answer
    }

    #[test]
    fn a_closed_value_or_name_is_replaced_whole() {
        for (text, labels) in [
            (
                "* The word \"|gauge\" has \"3\" vowels.",
                ["gauge", "snap"].as_slice(),
            ),
            (
                "* The word \"ga|uge\" has \"3\" vowels.",
                &["gauge", "gaze"],
            ),
            (
                "* Go to \"/baskets/$|{basket}\" now",
                &["/baskets/${basket}"],
            ),
            (
                "* The name <|first name> has \"3\" letters",
                &["first name", "snap"],
            ),
            ("* The name <fir|st name>", &["first name", "snap"]),
            // Gauge's edit starts after the last quote before the caret,
            // here the one after a `\`.
            ("* Say \"a \\\" b|\" and \"c\"", &[" bc"]),
        ] {
            let (mut answer, asked) = parameters_at(text, labels);
            let expected = as_given(answer.clone());
            let changed = expected != answer;
            assert_eq!(super::answer(&mut answer, &asked), changed, "{text}");
            assert_eq!(answer, expected, "{text}");
        }
    }

    #[test]
    fn an_unclosed_value_or_name_is_replaced_up_to_the_caret() {
        for (text, start, caret, labels) in [
            (
                "* The word \"gauge\" has \"3\" <|letters.",
                28,
                28,
                ["letters", "box"].as_slice(),
            ),
            (
                "* The word \"gauge\" has \"3\" <le|tters.",
                28,
                30,
                &["letters", "box"],
            ),
            ("* Write \"|on the label", 9, 9, &["gauge", "snap"]),
            ("* Write \"ha|ndle on the label", 9, 11, &["handle", "Hat"]),
            // Followed by another value or name: its closing quote or `>`
            // is not this one's.
            (
                "* The word \"|gauge has \"3\" vowels.",
                12,
                12,
                &["gauge", "snap"],
            ),
            (
                "* The word \"ga|uge has \"3\" and \"4\" vowels.",
                12,
                14,
                &["gauge"],
            ),
            (
                "* The name <|first has <letters> letters",
                12,
                12,
                &["first", "box"],
            ),
            // Columns count UTF-16 code units: the emoji is two.
            ("* \u{1f4da} <b|ox", 6, 7, &["box", "snap"]),
        ] {
            let (mut answer, asked) = parameters_at(text, labels);
            let mut expected = as_given(answer.clone());
            for item in expected["result"]["items"].as_array_mut().unwrap() {
                item["textEdit"]["range"]["end"]["character"] = caret.into();
            }
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, expected, "{text}");
            assert_eq!(edits(&answer)[0].1, start, "{text}");
        }
    }

    #[test]
    fn a_list_of_values_holds_the_values_that_contain_the_typed_one_whatever_the_case() {
        let isbn = "9780141439563";
        for (text, kept) in [
            // Not a value that only holds the typed characters in order.
            ("* The stock is \"13|\"", [].as_slice()),
            ("* The stock is \"9763|\"", &[]),
            ("* The stock is \"97|\"", &[isbn]),
            ("* The stock is \"956|\"", &[isbn]),
            (
                "* The stock is \"|\"",
                &["12", isbn, "/baskets", "/baskets/${basket}"],
            ),
            ("* The stock is \"1|\"", &["12", isbn]),
            ("* Go to \"/baskets/$|\"", &["/baskets/${basket}"]),
            ("* Go to \"{BAS|\"", &["/baskets/${basket}"]),
            ("* Go to \"/BAS|\"", &["/baskets", "/baskets/${basket}"]),
            // Only the part before the caret is matched: a value taken
            // replaces the rest too.
            ("* Go to \"/b|ooks\"", &["/baskets", "/baskets/${basket}"]),
        ] {
            let (mut answer, asked) =
                parameters_at(text, &["12", isbn, "/baskets", "/baskets/${basket}"]);
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(labels(&answer), kept, "{text}");
            assert_eq!(answer["result"]["isIncomplete"], true, "{text}");
        }
        // Also with a character that ends Zed's word there, such as an
        // arrow, an emoji, an ideographic space or an ideographic full stop.
        for (text, kept) in [
            (
                "* Write \"left \u{2192} u|\" on the label",
                ["left \u{2192} up", "LEFT \u{2192} UNDER"].as_slice(),
            ),
            (
                "* Write \"\u{2192} up|\"",
                &["this way \u{2192} up", "left \u{2192} up"],
            ),
            ("* Write \"\u{1f4da} b|\"", &["\u{1f4da} box"]),
            ("* Write \"\u{1f4da}b|\"", &[]),
            ("* Write \"a\u{3000}|\"", &["a\u{3000}b"]),
            ("* Write \"\u{3002}x|", &[]),
        ] {
            let (mut answer, asked) = parameters_at(
                text,
                &[
                    "this way \u{2192} up",
                    "left \u{2192} up",
                    "LEFT \u{2192} UNDER",
                    "up",
                    "\u{1f4da} box",
                    "a\u{3000}b",
                ],
            );
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(labels(&answer), kept, "{text}");
            assert_eq!(answer["result"]["isIncomplete"], true, "{text}");
        }
    }

    #[test]
    fn a_name_with_a_character_that_ends_zeds_word_narrows_the_list() {
        // Every printable ASCII character is part of Zed's word inside a
        // name: Gauge's list is left to Zed's filter.
        let (mut answer, asked) =
            parameters_at("* The name <e-mail (wo|rk)>", &["/baskets", "e-mail"]);
        let expected = answer.clone();
        assert!(!super::answer(&mut answer, &asked));
        assert_eq!(answer, expected);
        // An em dash ends it: the names that do not hold the whole typed
        // name, its characters in order and whatever their case, are
        // dropped.
        let (mut answer, asked) = parameters_at(
            "* The name <first\u{2014}n|>",
            &[
                "first\u{2014}name",
                "name",
                "FIRST\u{2014}NUMBER",
                "first name",
            ],
        );
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(
            labels(&answer),
            ["first\u{2014}name", "FIRST\u{2014}NUMBER"]
        );
        assert_eq!(answer["result"]["isIncomplete"], true);
    }

    #[test]
    fn a_value_typed_in_full_gets_an_empty_list() {
        let empty = json!({"jsonrpc": "2.0", "id": 7,
                           "result": {"isIncomplete": true, "items": []}});
        for text in [
            // Typed over a placeholder of a concept taken from the list:
            // Tab is then to move to the next placeholder.
            "* Fill the basket with \"2|\" apples and \"pears\" pears",
            "* The word \"gauge|\" has \"3\" vowels.",
            "* The word \"gauge|\"",
            "* Write \"handle with care|",
            "* Write \"this way \u{2192} up|\" on the label",
        ] {
            let (mut answer, asked) = parameters_at(
                text,
                &[
                    "3",
                    "2",
                    "gauge",
                    "handle with care",
                    "this way \u{2192} up",
                ],
            );
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, empty, "{text}");
        }
    }

    #[test]
    fn a_value_still_being_typed_keeps_the_list_and_is_asked_again() {
        for (text, kept) in [
            (
                "* The word \"gaug|\" has \"3\" vowels.",
                ["gauge"].as_slice(),
            ),
            // A value that only begins a longer one.
            ("* Fill the basket with \"2|\" apples", ["20"].as_slice()),
            // Not the same capitals.
            ("* The word \"Gauge|\"", ["gauge"].as_slice()),
            // With more of the value after the caret: taking `ga` would
            // replace all of it.
            ("* The word \"ga|uge\"", ["ga", "gauge"].as_slice()),
        ] {
            let (mut answer, asked) = parameters_at(text, kept);
            let mut expected = answer.clone();
            expected["result"]["isIncomplete"] = true.into();
            assert!(super::answer(&mut answer, &asked), "{text}");
            assert_eq!(answer, expected, "{text}");
        }
    }

    #[test]
    fn the_characters_of_a_typed_name_or_tag_are_held_in_order_whatever_their_case() {
        assert!(holds_in_order("/baskets/${basket}", "/b$"));
        assert!(holds_in_order("LEFT \u{2192} UNDER", "left \u{2192} u"));
        assert!(!holds_in_order("/baskets", "/baskets/$"));
        assert!(!holds_in_order("ab", "ba"));
        assert!(holds_in_order("anything", ""));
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
        answer["result"]["items"]
            .as_array_mut()
            .unwrap()
            .push(item("Step", "", "", 2));
        assert!(super::answer(&mut answer, &asked));
        assert_eq!(answer, as_shown(2));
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
        let say = |snippet, defaults: &[&str], values: &[Option<&str>]| {
            with_values(snippet, defaults, values)
        };
        assert_eq!(
            say("Say \"${1:a}\"", &["a", "b"], &[Some("\"x\""), None]),
            None
        );
        assert_eq!(say("Say it", &["x"], &[Some("\"x\"")]), None);
        assert_eq!(say("Say \"${0:a}\"", &["b"], &[None]), None);
        assert_eq!(say("Say \"${a}\"", &["a"], &[None]), None);
        assert_eq!(say("Say \"${0:a}\" \"${0:b}\"", &["a"], &[None]), None);
        assert_eq!(say("Say it", &[], &[]), Some("Say it".to_string()));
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
