//! The Kotlin side of renaming a step: the edits to the function that
//! implements it, which Gauge's daemon asks its runner for (`Refactor`)
//! and gives the editor with its own edits to the specifications and
//! concepts.
//!
//! As Gauge's Java runner does for a Java method: the annotation's text is
//! replaced by the new one, and the function's parameters are put in the
//! order the new text gives them, by the positions Gauge worked out from
//! the old text and the new; a parameter the new text adds gets a name made
//! from it, `argName: Any` (Java's `Object argName`), and one it drops is
//! removed. The parameters that stay are kept as they are written, and the
//! list is not touched when they stay in their order. A text written with
//! string literals is written again as one literal, a raw string as a raw
//! string where the new text allows it; a text that uses a constant or a
//! template is not renamed, since what else uses the constant cannot be
//! seen from here.

use std::path::Path;

use crate::kotlin::{Entry, Position, Range};

/// One edit to the Kotlin source.
#[derive(Debug, PartialEq, Eq)]
pub struct Edit {
    pub range: Range,
    pub text: String,
}

/// What the new text is, as Gauge gives it.
pub struct Rename<'a> {
    /// The new text with its parameters as `<name>`.
    pub text: &'a str,
    /// The name of each of the new text's parameters, in order.
    pub names: &'a [String],
    /// For each of the new text's parameters, in any order: its position
    /// in the old text, or -1 for a new one, and its position in the new.
    pub positions: &'a [(i32, i32)],
    /// How many parameters the old text has.
    pub old_count: usize,
}

/// The edits that rename the step `entry` implements, in `source`, the
/// text of its file; else why it is not renamed. `place` names the
/// function in a message.
pub fn edits(
    entry: &Entry,
    source: &str,
    rename: &Rename,
    place: &Path,
) -> Result<Vec<Edit>, String> {
    let at = format!("{}:{}", place.display(), entry.function.start.line + 1);
    let literal = entry.literal.ok_or_else(|| {
        format!("the step's text at {at} is not written as a string alone, so it is not renamed")
    })?;
    let list = entry.parameters.as_ref().ok_or_else(|| {
        format!(
            "the parameters of the step's function at {at} cannot be read, so it is not renamed"
        )
    })?;
    if list.items.len() != rename.old_count {
        return Err(format!(
            "the step's function at {at} has {} parameters and its text {}; make them agree first",
            list.items.len(),
            rename.old_count
        ));
    }
    let mut edits = vec![Edit {
        range: literal.range,
        text: string(rename.text, literal.raw),
    }];
    // The old position of each new parameter.
    let mut from = vec![-1; rename.positions.len()];
    for &(old, new) in rename.positions {
        let slot = usize::try_from(new)
            .ok()
            .and_then(|new| from.get_mut(new))
            .ok_or("Gauge gave a parameter position the new text does not have")?;
        *slot = old;
    }
    if from
        .iter()
        .any(|&old| old >= i32::try_from(list.items.len()).unwrap_or(i32::MAX))
    {
        return Err("Gauge gave a parameter position the old text does not have".into());
    }
    // Gauge matches a value of the new text to the first old one with its
    // text, so of two equal values the second is lost in every use.
    if from
        .iter()
        .enumerate()
        .any(|(new, &old)| old >= 0 && from[..new].contains(&old))
    {
        return Err(
            "two of the step's values are the same, so Gauge cannot tell which parameter \
             goes where; make them different and rename again"
                .into(),
        );
    }
    let kept = |old: i32| usize::try_from(old).ok().map(|old| &list.items[old]);
    let unchanged = from.len() == list.items.len()
        && from
            .iter()
            .enumerate()
            .all(|(new, &old)| usize::try_from(old) == Ok(new));
    if unchanged {
        return Ok(edits);
    }
    let text_of = |range: Range| -> Result<&str, String> {
        let (start, end) = (offset(source, range.start), offset(source, range.end));
        match (start, end) {
            (Some(start), Some(end)) if start <= end => Ok(&source[start..end]),
            _ => Err(format!(
                "the step's function at {at} is not where it was read; try again"
            )),
        }
    };
    let mut names: Vec<String> = from
        .iter()
        .map(|&old| kept(old).map_or_else(String::new, |p| p.name.clone()))
        .collect();
    let mut parameters = Vec::with_capacity(from.len());
    for (new, &old) in from.iter().enumerate() {
        match kept(old) {
            Some(parameter) => parameters.push(text_of(parameter.range)?.to_string()),
            None => {
                let mut name = new_name(rename.names.get(new).map_or("", String::as_str), new);
                if names.contains(&name) {
                    name = format!("{name}{new}");
                }
                names[new] = name.clone();
                parameters.push(format!("{name}: Any"));
            }
        }
    }
    let items = &list.items;
    if items.len() == parameters.len() {
        // As many as before: each in the place of the one before, so that
        // the list keeps its lines.
        for (item, parameter) in items.iter().zip(parameters) {
            if text_of(item.range)? != parameter {
                edits.push(Edit {
                    range: item.range,
                    text: parameter,
                });
            }
        }
    } else if let (Some(first), Some(last)) = (items.first(), items.last()) {
        let edit = if parameters.is_empty() {
            // A comma after the last one goes too.
            Edit {
                range: Range {
                    start: first.range.start,
                    end: list.inside.end,
                },
                text: String::new(),
            }
        } else {
            let separator = match items.get(1) {
                Some(second) => text_of(Range {
                    start: first.range.end,
                    end: second.range.start,
                })?,
                None => ", ",
            };
            Edit {
                range: Range {
                    start: first.range.start,
                    end: last.range.end,
                },
                text: parameters.join(separator),
            }
        };
        edits.push(edit);
    } else {
        edits.push(Edit {
            range: Range {
                start: list.inside.start,
                end: list.inside.start,
            },
            text: parameters.join(", "),
        });
    }
    Ok(edits)
}

/// The name of a parameter the new text adds, made as Gauge's Java runner
/// makes it: `arg` and the parameter's words, each capitalised, with what
/// cannot be in a name left out; `arg` and its position when that leaves
/// nothing more.
fn new_name(parameter: &str, position: usize) -> String {
    let mut name = String::from("arg");
    for word in parameter.split(' ').filter(|word| !word.is_empty()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.extend(first.to_uppercase());
            name.extend(chars.flat_map(char::to_lowercase));
        }
    }
    let name: String = name
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name == "arg" {
        format!("arg{position}")
    } else {
        name
    }
}

/// `text` as a Kotlin string literal: a raw string when `raw` and the text
/// can be one, else a string in quotes with what must be escaped escaped.
fn string(text: &str, raw: bool) -> String {
    if raw && !text.contains("\"\"\"") && !text.contains('$') && !text.ends_with('"') {
        return format!("\"\"\"{text}\"\"\"");
    }
    let mut literal = String::with_capacity(text.len() + 2);
    literal.push('"');
    for c in text.chars() {
        match c {
            '\\' => literal.push_str("\\\\"),
            '"' => literal.push_str("\\\""),
            '$' => literal.push_str("\\$"),
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            c => literal.push(c),
        }
    }
    literal.push('"');
    literal
}

/// Where `at` is in `text`, in bytes: lines from 0, characters in UTF-16
/// code units.
fn offset(text: &str, at: Position) -> Option<usize> {
    let start = if at.line == 0 {
        0
    } else {
        text.match_indices('\n').nth(at.line - 1)?.0 + 1
    };
    let line = &text[start..];
    let mut units = 0;
    for (index, c) in line.char_indices() {
        if units == at.character {
            return Some(start + index);
        }
        if c == '\n' {
            return None;
        }
        units += c.len_utf16();
    }
    (units == at.character).then_some(text.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kotlin::steps_of;

    const HEAD: &str = "package example\n\nimport com.thoughtworks.gauge.Step\n\n";

    /// The source `body` after the renaming of its step `old` to `new`, with
    /// `positions` as Gauge gives them: (old, new).
    fn renamed(
        body: &str,
        old: &str,
        new: &str,
        positions: &[(i32, i32)],
    ) -> Result<String, String> {
        let source = format!("{HEAD}{body}");
        let entries = steps_of(Path::new("Steps.kt"), &source);
        let entry = entries
            .iter()
            .find(|entry| entry.text == old)
            .unwrap_or_else(|| panic!("no step {old:?} in {entries:?}"));
        let names: Vec<String> = new
            .split('<')
            .skip(1)
            .filter_map(|part| part.split_once('>').map(|(name, _)| name.to_string()))
            .collect();
        let old_count = old.matches('<').count();
        let rename = Rename {
            text: new,
            names: &names,
            positions,
            old_count,
        };
        let edits = edits(entry, &source, &rename, Path::new("Steps.kt"))?;
        let mut result = source.clone();
        for edit in edits.iter().rev() {
            let start = offset(&source, edit.range.start).unwrap();
            let end = offset(&source, edit.range.end).unwrap();
            result.replace_range(start..end, &edit.text);
        }
        Ok(result[HEAD.len()..].to_string())
    }

    #[test]
    fn swapped_parameters_swap_the_function_s_parameters_too() {
        let body = "class Steps {\n    @Step(\"The word <word> has <count> vowels.\")\n    \
                    fun vowels(word: String, count: Int) {\n    }\n}\n";
        assert_eq!(
            renamed(
                body,
                "The word <word> has <count> vowels.",
                "<count> vowels are in the word <word>.",
                &[(1, 0), (0, 1)]
            ),
            Ok(
                "class Steps {\n    @Step(\"<count> vowels are in the word <word>.\")\n    \
                fun vowels(count: Int, word: String) {\n    }\n}\n"
                    .to_string()
            )
        );
    }

    #[test]
    fn parameters_in_their_order_are_not_touched() {
        let body = "class Steps {\n    @Step(\"Greet <name>\")\n    fun greet(@Suppress(\"x\") name : String) {}\n}\n";
        assert_eq!(
            renamed(body, "Greet <name>", "Welcome <name>", &[(0, 0)]),
            Ok("class Steps {\n    @Step(\"Welcome <name>\")\n    fun greet(@Suppress(\"x\") name : String) {}\n}\n".to_string())
        );
    }

    #[test]
    fn a_parameter_the_new_text_adds_is_named_after_it_and_one_it_drops_goes() {
        let body = "class Steps {\n    @Step(\"Fly <from> <to>\")\n    fun fly(from: String, to: String) {}\n}\n";
        assert_eq!(
            renamed(
                body,
                "Fly <from> <to>",
                "Fly <from> <to> on <blue sky> and <>",
                &[(0, 0), (1, 1), (-1, 2), (-1, 3)]
            ),
            Ok(
                "class Steps {\n    @Step(\"Fly <from> <to> on <blue sky> and <>\")\n    \
                fun fly(from: String, to: String, argBlueSky: Any, arg3: Any) {}\n}\n"
                    .to_string()
            )
        );
        assert_eq!(
            renamed(body, "Fly <from> <to>", "Fly to <to>", &[(1, 0)]),
            Ok(
                "class Steps {\n    @Step(\"Fly to <to>\")\n    fun fly(to: String) {}\n}\n"
                    .to_string()
            )
        );
        let trailing = "class Steps {\n    @Step(\"Fly <from>\")\n    fun fly(\n        from: String,\n    ) {}\n}\n";
        assert_eq!(
            renamed(trailing, "Fly <from>", "Fly", &[]),
            Ok("class Steps {\n    @Step(\"Fly\")\n    fun fly(\n        ) {}\n}\n".to_string())
        );
        let none = "class Steps {\n    @Step(\"Fly\")\n    fun fly() {}\n}\n";
        assert_eq!(
            renamed(none, "Fly", "Fly to <place>", &[(-1, 0)]),
            Ok(
                "class Steps {\n    @Step(\"Fly to <place>\")\n    fun fly(argPlace: Any) {}\n}\n"
                    .to_string()
            )
        );
    }

    #[test]
    fn a_new_parameter_s_name_is_not_one_the_function_has() {
        let body =
            "class Steps {\n    @Step(\"Fly <place>\")\n    fun fly(argPlace: String) {}\n}\n";
        assert_eq!(
            renamed(
                body,
                "Fly <place>",
                "Fly <place> to <place>",
                &[(0, 0), (-1, 1)]
            ),
            Ok("class Steps {\n    @Step(\"Fly <place> to <place>\")\n    \
                fun fly(argPlace: String, argPlace1: Any) {}\n}\n"
                .to_string())
        );
    }

    #[test]
    fn a_list_on_several_lines_keeps_its_lines() {
        let body = "class Steps {\n    @Step(\"<a> then <b>\")\n    fun both(\n        a: String,\n        b: Int,\n    ) {}\n}\n";
        assert_eq!(
            renamed(body, "<a> then <b>", "<b> then <a>", &[(1, 0), (0, 1)]),
            Ok("class Steps {\n    @Step(\"<b> then <a>\")\n    fun both(\n        b: Int,\n        a: String,\n    ) {}\n}\n".to_string())
        );
        assert_eq!(
            renamed(body, "<a> then <b>", "<a> then <b> then <c>", &[(0, 0), (1, 1), (-1, 2)]),
            Ok("class Steps {\n    @Step(\"<a> then <b> then <c>\")\n    fun both(\n        a: String,\n        b: Int,\n        argC: Any,\n    ) {}\n}\n".to_string())
        );
    }

    #[test]
    fn characters_outside_ascii_are_counted_as_the_editor_counts_them() {
        let body =
            "class Steps {\n    @Step(\"Label → — 📚 <label>\") fun label(label: String) {}\n}\n";
        assert_eq!(
            renamed(body, "Label → — 📚 <label>", "Tag → 📚 <label> — now", &[(0, 0)]),
            Ok("class Steps {\n    @Step(\"Tag → 📚 <label> — now\") fun label(label: String) {}\n}\n".to_string())
        );
    }

    #[test]
    fn the_new_text_is_written_as_kotlin_reads_it() {
        let body = "class Steps {\n    @Step(\"\"\"Pay <amount>\"\"\")\n    fun pay(amount: String) {}\n}\n";
        assert_eq!(
            renamed(body, "Pay <amount>", "Pay <amount> \"now\"", &[(0, 0)]),
            Ok("class Steps {\n    @Step(\"Pay <amount> \\\"now\\\"\")\n    fun pay(amount: String) {}\n}\n".to_string())
        );
        assert_eq!(
            renamed(body, "Pay <amount>", "Pay <amount> later", &[(0, 0)]),
            Ok("class Steps {\n    @Step(\"\"\"Pay <amount> later\"\"\")\n    fun pay(amount: String) {}\n}\n".to_string())
        );
        let joined = "class Steps {\n    @Step(\"Pay \" +\n        \"<amount>\")\n    fun pay(amount: String) {}\n}\n";
        assert_eq!(
            renamed(joined, "Pay <amount>", "Pay $<amount> \\ now", &[(0, 0)]),
            Ok("class Steps {\n    @Step(\"Pay \\$<amount> \\\\ now\")\n    fun pay(amount: String) {}\n}\n".to_string())
        );
        let aliases = "class Steps {\n    @Step(value = [\"Pay <amount>\"])\n    fun pay(amount: String) {}\n}\n";
        assert_eq!(
            renamed(aliases, "Pay <amount>", "Spend <amount>", &[(0, 0)]),
            Ok("class Steps {\n    @Step(value = [\"Spend <amount>\"])\n    fun pay(amount: String) {}\n}\n".to_string())
        );
    }

    #[test]
    fn a_text_with_a_constant_or_a_template_is_not_renamed() {
        let constant = "const val PAY = \"Pay <amount>\"\n\nclass Steps {\n    @Step(PAY)\n    fun pay(amount: String) {}\n}\n";
        assert_eq!(
            renamed(constant, "Pay <amount>", "Spend <amount>", &[(0, 0)]),
            Err("the step's text at Steps.kt:8 is not written as a string alone, so it is not renamed".to_string())
        );
        let template = "const val PAY = \"Pay\"\n\nclass Steps {\n    @Step(\"$PAY <amount>\")\n    fun pay(amount: String) {}\n}\n";
        assert!(renamed(template, "Pay <amount>", "Spend <amount>", &[(0, 0)]).is_err());
    }

    #[test]
    fn two_new_parameters_from_one_old_one_are_not_renamed() {
        let body = "class Steps {\n    @Step(\"Pay <a> to <b>\")\n    fun pay(a: String, b: String) {}\n}\n";
        assert!(
            renamed(
                body,
                "Pay <a> to <b>",
                "Pay <a> to <a> now",
                &[(0, 0), (0, 1)]
            )
            .unwrap_err()
            .starts_with("two of the step's values are the same")
        );
    }

    #[test]
    fn a_function_whose_parameters_do_not_match_its_text_is_not_renamed() {
        let body = "class Steps {\n    @Step(\"Pay <amount>\")\n    fun pay() {}\n}\n";
        assert_eq!(
            renamed(body, "Pay <amount>", "Spend <amount>", &[(0, 0)]),
            Err("the step's function at Steps.kt:6 has 0 parameters and its text 1; make them agree first".to_string())
        );
    }

    #[test]
    fn a_position_in_a_line_is_found_in_utf16_code_units() {
        let text = "a📚b\nc";
        let at = |line, character| offset(text, Position { line, character });
        assert_eq!(at(0, 3), Some("a📚".len()));
        assert_eq!(at(0, 4), Some("a📚b".len()));
        assert_eq!(at(1, 1), Some(text.len()));
        assert_eq!(at(0, 9), None);
        assert_eq!(at(2, 0), None);
    }
}
