//! The Kotlin function suggested for a step that has no implementation, and
//! where it is written when the user asks for it.
//!
//! The runner gives the suggestion to the daemon when it validates a step
//! ([`suggestion`]). The daemon hands it to the editor with the step's
//! diagnostic, and back to the runner with the request to write it (Gauge's
//! `gauge/putStubImpl`, the runner's `ImplementStub`), which places it:
//!
//! - in a source that implements steps, right after its last step function,
//!   at that function's indentation ([`add`]); in one that implements none,
//!   at the end of its first class or object, else at its end;
//! - in a new source, in a class of its own ([`new_source`]).
//!
//! Where it goes, the function is given a name no function there has
//! (`theWordHasVowels`, else `theWordHasVowels1`, ...), and its annotation
//! the name the source gives Gauge's `@Step`.

use std::collections::BTreeSet;

use tree_sitter::{Node, Parser, Tree};

use crate::kotlin::{Position, Range};

/// The function suggested for the step `step` (its parameters as `{}`),
/// whose text is `parameterized` (its parameters as `<...>`) and which has
/// `parameters` parameters: an empty body that fails when it runs, as
/// Gauge's Java runner suggests a Java method, also for an empty step,
/// whose function [`for_empty_step`] tells apart.
pub fn suggestion(step: &str, parameterized: &str, parameters: usize) -> String {
    let text: String = parameterized
        .chars()
        .flat_map(|c| match c {
            '"' | '\\' | '$' => vec!['\\', c],
            c => vec![c],
        })
        .collect();
    let parameters: Vec<String> = (0..parameters).map(|i| format!("arg{i}: Any")).collect();
    format!(
        "\n\t@Step(\"{text}\")\n\tfun {}({}) {{\n\t\tthrow UnsupportedOperationException(\"Provide custom implementation\")\n\t}}",
        function_name(step),
        parameters.join(", ")
    )
}

/// Whether `stub`, a function [`suggestion`] wrote, is for an empty step,
/// which cannot be implemented: its `@Step` text is empty.
pub fn for_empty_step(stub: &str) -> bool {
    let tree = parse(stub);
    let text = named_children(tree.root_node())
        .find(|n| n.kind() == "function_declaration")
        .and_then(|function| child_of_kind(function, "modifiers"))
        .into_iter()
        .flat_map(named_children)
        .filter(|n| n.kind() == "annotation")
        .flat_map(named_children)
        .filter_map(|used| child_of_kind(used, "value_arguments"))
        .filter_map(|arguments| child_of_kind(arguments, "value_argument"))
        .find_map(|argument| child_of_kind(argument, "string_literal"));
    text.is_some_and(|text| stub[text.byte_range()].trim_matches('"').trim().is_empty())
}

/// A function name made of a step's words: `{}` and anything that cannot be
/// part of a Kotlin name left out, the first word lowercase, the others
/// capitalised, as Gauge's Java runner names a method. A word in letters
/// outside ASCII is kept only when the Kotlin grammar the helper reads
/// sources with takes it in a name, so that the function is found as a
/// step once it is written; else only the words in ASCII letters and
/// digits are. `implementation` when the step has no such word, as for a
/// step in Japanese.
pub fn function_name(step: &str) -> String {
    let name = camel_case(step, |c| c.is_alphanumeric() || c == '_');
    let name = if is_name(&name) {
        name
    } else {
        camel_case(step, |c| c.is_ascii_alphanumeric() || c == '_')
    };
    match name.chars().next() {
        None => "implementation".to_string(),
        Some(first) if first.is_numeric() => format!("step{name}"),
        Some(_) => name,
    }
}

fn camel_case(step: &str, in_word: impl Fn(char) -> bool) -> String {
    let words = step
        .split(|c: char| !in_word(c))
        .filter(|word| !word.is_empty());
    let mut name = String::new();
    for (i, word) in words.enumerate() {
        let mut chars = word.chars();
        let Some(first) = chars.next() else { continue };
        if i == 0 {
            name.extend(first.to_lowercase());
        } else {
            name.extend(first.to_uppercase());
        }
        name.extend(chars.flat_map(char::to_lowercase));
    }
    name
}

/// Whether the helper's Kotlin grammar reads `name`, after a letter, as one
/// name. It takes fewer letters than Kotlin does (not those of Japanese,
/// for one), and none that Kotlin does not.
fn is_name(name: &str) -> bool {
    let source = format!("fun a{name}() {{}}");
    let tree = parse(&source);
    let root = tree.root_node();
    !root.has_error()
        && named_children(root)
            .find(|node| node.kind() == "function_declaration")
            .and_then(|function| child_of_kind(function, "simple_identifier"))
            .is_some_and(|identifier| {
                identifier.utf8_text(source.as_bytes()).ok() == Some(&source[4..5 + name.len()])
            })
}

/// Kotlin's hard keywords, which cannot name a function.
const KEYWORDS: &[&str] = &[
    "as",
    "break",
    "class",
    "continue",
    "do",
    "else",
    "false",
    "for",
    "fun",
    "if",
    "in",
    "interface",
    "is",
    "null",
    "object",
    "package",
    "return",
    "super",
    "this",
    "throw",
    "true",
    "try",
    "typealias",
    "typeof",
    "val",
    "var",
    "when",
    "while",
];

/// Text to insert into a source.
#[derive(Debug, PartialEq, Eq)]
pub struct Insertion {
    pub at: Position,
    pub text: String,
}

/// Where the functions `stubs` go in the source `text`, which implements
/// the steps whose functions are at `steps`, and gives Gauge's `@Step` the
/// name `annotation`.
pub fn add(
    text: &str,
    steps: &[Range],
    annotation: &str,
    stubs: &[String],
) -> Result<Insertion, String> {
    let tree = parse(text);
    let root = tree.root_node();
    let unit = indentation_unit(text);
    let last_step = steps
        .iter()
        .max_by_key(|range| range.end)
        .and_then(|range| byte_offset(text, range.start))
        .and_then(|start| function_at(root, start));
    if let Some(function) = last_step {
        let container = function.parent().unwrap_or(root);
        let indent = line_indentation(text, function.start_byte());
        let code = render_all(stubs, annotation, &names_in(container, text), indent, &unit)?;
        return Ok(Insertion {
            at: position(text, function.end_byte()),
            text: format!("\n\n{code}"),
        });
    }
    let body = named_children(root)
        .filter(|node| matches!(node.kind(), "class_declaration" | "object_declaration"))
        .find_map(|class| child_of_kind(class, "class_body"));
    if let Some(body) = body
        && let Some(closing) = body.child(body.child_count().saturating_sub(1))
        && closing.kind() == "}"
    {
        let class_indent = line_indentation(text, body.parent().unwrap_or(body).start_byte());
        let indent = format!("{class_indent}{unit}");
        let code = render_all(stubs, annotation, &names_in(body, text), &indent, &unit)?;
        let line_start = text[..closing.start_byte()]
            .rfind('\n')
            .map_or(0, |at| at + 1);
        let gap = if body.named_child_count() > 0 {
            "\n"
        } else {
            ""
        };
        return Ok(
            if text[line_start..closing.start_byte()].trim().is_empty() {
                Insertion {
                    at: position(text, line_start),
                    text: format!("{gap}{code}\n"),
                }
            } else {
                Insertion {
                    at: position(text, closing.start_byte()),
                    text: format!("\n{gap}{code}\n{class_indent}"),
                }
            },
        );
    }
    let code = render_all(stubs, annotation, &names_in(root, text), "", &unit)?;
    let end = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let gap = if text.trim().is_empty() { "" } else { "\n" };
    Ok(Insertion {
        at: position(text, text.len()),
        text: format!("{end}{gap}{code}\n"),
    })
}

/// A new source of a class named `class` in the package `package` (empty
/// for the default package), with the functions `stubs`.
pub fn new_source(class: &str, package: &[String], stubs: &[String]) -> Result<String, String> {
    let unit = "    ";
    let code = render_all(stubs, "Step", &BTreeSet::new(), unit, unit)?;
    let package = if package.is_empty() {
        String::new()
    } else {
        format!("package {}\n\n", package.join("."))
    };
    Ok(format!(
        "{package}import com.thoughtworks.gauge.Step\n\nclass {class} {{\n{code}\n}}\n"
    ))
}

/// The functions `stubs`, one after the other with a blank line between,
/// each named so that no function of `taken` nor one before it has its
/// name.
fn render_all(
    stubs: &[String],
    annotation: &str,
    taken: &BTreeSet<String>,
    indent: &str,
    unit: &str,
) -> Result<String, String> {
    let mut taken = taken.clone();
    let mut functions = Vec::new();
    for stub in stubs {
        let function = render(stub, annotation, &mut taken, indent, unit)
            .ok_or_else(|| format!("this is not a step function: {stub:?}"))?;
        functions.push(function);
    }
    if functions.is_empty() {
        return Err("no step function was given".to_string());
    }
    Ok(functions.join("\n\n"))
}

/// The function `stub`, as [`suggestion`] writes one, with its annotation
/// named `annotation`, a name not in `taken` (which then has it), and its
/// lines indented by `indent` and, inside it, by `unit` for each level.
fn render(
    stub: &str,
    annotation: &str,
    taken: &mut BTreeSet<String>,
    indent: &str,
    unit: &str,
) -> Option<String> {
    let tree = parse(stub);
    let function = named_children(tree.root_node()).find(|n| n.kind() == "function_declaration")?;
    let name = child_of_kind(function, "simple_identifier")?;
    let kind = child_of_kind(function, "modifiers")
        .into_iter()
        .flat_map(named_children)
        .filter(|n| n.kind() == "annotation")
        .flat_map(named_children)
        .find_map(|used| match used.kind() {
            "user_type" => Some(used),
            "constructor_invocation" => child_of_kind(used, "user_type"),
            _ => None,
        })?;
    let free = free_name(&stub[name.byte_range()], taken);
    taken.insert(free.clone());
    let code = format!(
        "{}{annotation}{}{free}{}",
        &stub[..kind.start_byte()],
        &stub[kind.end_byte()..name.start_byte()],
        &stub[name.end_byte()..]
    );
    let lines: Vec<String> = code
        .trim_matches('\n')
        .lines()
        .map(|line| {
            let rest = line.trim_start_matches('\t');
            let levels = (line.len() - rest.len()).saturating_sub(1);
            if rest.trim().is_empty() {
                String::new()
            } else {
                format!("{indent}{}{rest}", unit.repeat(levels))
            }
        })
        .collect();
    Some(lines.join("\n"))
}

/// `base`, or `base` followed by the first number from 1 that makes it a
/// name that is not in `taken` and not a keyword.
fn free_name(base: &str, taken: &BTreeSet<String>) -> String {
    let free = |name: &String| !taken.contains(name) && !KEYWORDS.contains(&name.as_str());
    std::iter::once(base.to_string())
        .chain((1..).map(|n| format!("{base}{n}")))
        .find(free)
        .unwrap_or_default()
}

/// The names of the functions declared right in `container`: a class's
/// body, or a source's top level.
fn names_in(container: Node, text: &str) -> BTreeSet<String> {
    named_children(container)
        .filter(|node| node.kind() == "function_declaration")
        .filter_map(|function| child_of_kind(function, "simple_identifier"))
        .map(|name| text[name.byte_range()].to_string())
        .collect()
}

/// The function declared at the byte `at`, where its first annotation or
/// its `fun` starts.
fn function_at(root: Node, at: usize) -> Option<Node> {
    let mut node = root.descendant_for_byte_range(at, at)?;
    loop {
        if node.kind() == "function_declaration" {
            return Some(node);
        }
        node = node.parent()?;
    }
}

/// What one level of indentation is in `text`: that of its first indented
/// line, a tab or spaces; four spaces when no line is indented.
fn indentation_unit(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| &line[..line.len() - line.trim_start().len()])
        .find(|indent| !indent.is_empty())
        .map_or_else(
            || "    ".to_string(),
            |indent| {
                if indent.starts_with('\t') {
                    "\t".to_string()
                } else {
                    indent.chars().take_while(|c| *c == ' ').collect()
                }
            },
        )
}

/// The blanks at the start of the line the byte `at` is on.
fn line_indentation(text: &str, at: usize) -> &str {
    let start = text[..at].rfind('\n').map_or(0, |found| found + 1);
    let line = &text[start..];
    let end = line
        .find(|c: char| c != ' ' && c != '\t')
        .unwrap_or(line.len());
    &line[..end]
}

/// The byte where `at` is in `text`; `None` past the end of its line.
fn byte_offset(text: &str, at: Position) -> Option<usize> {
    let start = if at.line == 0 {
        0
    } else {
        text.match_indices('\n').nth(at.line - 1)?.0 + 1
    };
    let mut units = 0;
    for (offset, c) in text[start..].char_indices() {
        if units >= at.character || c == '\n' {
            return (units == at.character).then_some(start + offset);
        }
        units += c.len_utf16();
    }
    (units == at.character).then_some(text.len())
}

/// Where the byte `at` of `text` is, as the language server protocol
/// counts: line, and UTF-16 code units from the start of the line.
pub fn position(text: &str, at: usize) -> Position {
    let before = &text[..at];
    let start = before.rfind('\n').map_or(0, |found| found + 1);
    Position {
        line: before.matches('\n').count(),
        character: before[start..].encode_utf16().count(),
    }
}

/// Where the name of the first function in `code` is, from the start of
/// `code`.
pub fn function_name_in(code: &str) -> Option<Position> {
    let tree = parse(code);
    let mut cursor = tree.walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if node.kind() == "function_declaration" {
            let name = child_of_kind(node, "simple_identifier")?;
            return Some(position(code, name.start_byte()));
        }
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    None
}

fn parse(text: &str) -> Tree {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_kotlin_sg::LANGUAGE.into())
        .expect("the Kotlin grammar fits the tree-sitter library");
    parser
        .parse(text, None)
        .expect("a parser with a language and no time limit always parses")
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    named_children(node).find(|child| child.kind() == kind)
}

fn named_children(node: Node) -> impl Iterator<Item = Node> {
    (0..node.named_child_count()).filter_map(move |i| node.named_child(i))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub(step: &str, parameterized: &str, parameters: usize) -> String {
        suggestion(step, parameterized, parameters)
    }

    /// `text` with `insertion` made.
    fn inserted(text: &str, insertion: &Insertion) -> String {
        let at = byte_offset(text, insertion.at).expect("the insertion is in the text");
        format!("{}{}{}", &text[..at], insertion.text, &text[at..])
    }

    /// The ranges of the functions of `text` annotated with `@Step`, as the
    /// index gives them.
    fn steps(text: &str) -> Vec<Range> {
        crate::kotlin::steps_of(std::path::Path::new("/p/S.kt"), text)
            .into_iter()
            .map(|entry| entry.function)
            .collect()
    }

    const CLASS: &str = "package example\n\nimport com.thoughtworks.gauge.Step\n\nclass StepImplementation {\n    private var vowels: String = \"\"\n\n    @Step(\"Vowels in English language are <vowelString>.\")\n    fun setLanguageVowels(vowelString: String) {\n        vowels = vowelString\n    }\n}\n";

    #[test]
    fn a_missing_step_is_suggested_as_a_kotlin_function() {
        assert_eq!(
            stub(
                "The word {} has {} vowels.",
                "The word <gauge> has <3> vowels.",
                2
            ),
            "\n\t@Step(\"The word <gauge> has <3> vowels.\")\n\tfun theWordHasVowels(arg0: Any, arg1: Any) {\n\t\t\
             throw UnsupportedOperationException(\"Provide custom implementation\")\n\t}"
        );
    }

    #[test]
    fn the_suggested_text_is_a_valid_kotlin_string() {
        let suggested = stub("Pay {} \"now\"", "Pay <$5> \"now\" \\ ok", 1);
        assert!(
            suggested.contains(r#"@Step("Pay <\$5> \"now\" \\ ok")"#),
            "{suggested}"
        );
    }

    #[test]
    fn a_function_for_an_empty_step_is_told_apart() {
        assert!(for_empty_step(&stub("", "", 0)));
        assert!(!for_empty_step(&stub("Go", "Go", 0)));
        assert!(!for_empty_step(&stub("Pay {}", "Pay <x>", 1)));
        assert!(!for_empty_step("val x = 1"));
    }

    #[test]
    fn the_suggested_name_is_a_kotlin_name() {
        assert_eq!(
            function_name("Vowels in English language are {}."),
            "vowelsInEnglishLanguageAre"
        );
        assert_eq!(function_name("3 apples"), "step3Apples");
        assert_eq!(function_name("{} {}"), "implementation");
        assert_eq!(function_name("→ — 📚 {}"), "implementation");
        assert_eq!(
            function_name("Go from the shelf → to the basket"),
            "goFromTheShelfToTheBasket"
        );
        // Letters outside ASCII are kept where the grammar takes them.
        assert_eq!(function_name("Caf\u{e9} opens"), "caf\u{e9}Opens");
        // Japanese, which it does not take: "shiyou <atai> shinario".
        assert_eq!(
            function_name("\u{4ed5}\u{69d8}{}\u{30b7}\u{30ca}\u{30ea}\u{30aa}"),
            "implementation"
        );
        assert_eq!(function_name("Log in as \u{4ed5}\u{69d8}"), "logInAs");
        // A number sign Kotlin takes in no name (U+2460, circled one) and a
        // letter number (U+3007, ideographic zero): ASCII words only.
        assert_eq!(function_name("Step \u{2460} done"), "stepDone");
        assert_eq!(function_name("\u{3007}\u{4ed5}"), "implementation");
    }

    #[test]
    fn a_name_is_what_kotlin_reads_as_one() {
        assert!(is_name("theWord"));
        assert!(is_name("caf\u{e9}"));
        assert!(!is_name("\u{4ed5}\u{69d8}"));
        assert!(!is_name("a-b"));
        assert!(!is_name("\u{2460}"));
        // A combining mark (the voiced sound mark of a decomposed kana).
        assert!(!is_name("\u{30b7}\u{3099}"));
    }

    #[test]
    fn a_function_goes_after_the_last_step_function_at_its_indentation() {
        let code = stub(
            "The word {} has {} vowels.",
            "The word <gauge> has <3> vowels.",
            2,
        );
        let insertion = add(CLASS, &steps(CLASS), "Step", &[code]).unwrap();
        assert_eq!(
            inserted(CLASS, &insertion),
            "package example\n\nimport com.thoughtworks.gauge.Step\n\nclass StepImplementation {\n    private var vowels: String = \"\"\n\n    @Step(\"Vowels in English language are <vowelString>.\")\n    fun setLanguageVowels(vowelString: String) {\n        vowels = vowelString\n    }\n\n    @Step(\"The word <gauge> has <3> vowels.\")\n    fun theWordHasVowels(arg0: Any, arg1: Any) {\n        throw UnsupportedOperationException(\"Provide custom implementation\")\n    }\n}\n"
        );
        assert_eq!(
            insertion.at,
            Position {
                line: 10,
                character: 5
            }
        );
    }

    #[test]
    fn a_name_a_function_there_has_is_followed_by_a_number() {
        let text = CLASS.replace(
            "private var vowels",
            "fun theWordHasVowels() {}\n    private var vowels",
        );
        let code = stub(
            "The word {} has {} vowels.",
            "The word <gauge> has <3> vowels.",
            2,
        );
        let insertion = add(&text, &steps(&text), "Step", &[code.clone(), code]).unwrap();
        assert!(
            insertion.text.contains("fun theWordHasVowels1(arg0: Any"),
            "{}",
            insertion.text
        );
        assert!(
            insertion.text.contains("fun theWordHasVowels2(arg0: Any"),
            "{}",
            insertion.text
        );
        let keyword = add(CLASS, &steps(CLASS), "Step", &[stub("Return", "Return", 0)]).unwrap();
        assert!(keyword.text.contains("fun return1()"), "{}", keyword.text);
    }

    #[test]
    fn the_annotation_is_named_as_the_source_names_it() {
        let insertion = add(
            CLASS,
            &steps(CLASS),
            "com.thoughtworks.gauge.Step",
            &[stub("Go", "Go", 0)],
        )
        .unwrap();
        assert!(
            insertion
                .text
                .contains("    @com.thoughtworks.gauge.Step(\"Go\")\n    fun go() {"),
            "{}",
            insertion.text
        );
    }

    #[test]
    fn top_level_step_functions_get_one_at_top_level() {
        let text = "package example\n\nimport com.thoughtworks.gauge.Step\n\n@Step(\"A step at top level\")\nfun atTopLevel() {\n}\n\nclass AfterTheTopLevelSteps\n";
        let insertion = add(text, &steps(text), "Step", &[stub("Go", "Go", 0)]).unwrap();
        assert_eq!(
            inserted(text, &insertion),
            "package example\n\nimport com.thoughtworks.gauge.Step\n\n@Step(\"A step at top level\")\nfun atTopLevel() {\n}\n\n@Step(\"Go\")\nfun go() {\n    throw UnsupportedOperationException(\"Provide custom implementation\")\n}\n\nclass AfterTheTopLevelSteps\n"
        );
    }

    #[test]
    fn tabs_indent_where_the_source_indents_with_tabs() {
        let text = CLASS.replace("    ", "\t");
        let insertion = add(&text, &steps(&text), "Step", &[stub("Go", "Go", 0)]).unwrap();
        assert_eq!(
            insertion.text,
            "\n\n\t@Step(\"Go\")\n\tfun go() {\n\t\tthrow UnsupportedOperationException(\"Provide custom implementation\")\n\t}"
        );
    }

    #[test]
    fn a_source_without_step_functions_gets_one_at_the_end_of_its_class() {
        let text = "package example\n\nclass Steps {\n    val x = 1\n}\n";
        let insertion = add(text, &[], "Step", &[stub("Go", "Go", 0)]).unwrap();
        assert_eq!(
            inserted(text, &insertion),
            "package example\n\nclass Steps {\n    val x = 1\n\n    @Step(\"Go\")\n    fun go() {\n        throw UnsupportedOperationException(\"Provide custom implementation\")\n    }\n}\n"
        );
        let one_line = "class Steps {}\n";
        let insertion = add(one_line, &[], "Step", &[stub("Go", "Go", 0)]).unwrap();
        assert_eq!(
            inserted(one_line, &insertion),
            "class Steps {\n    @Step(\"Go\")\n    fun go() {\n        throw UnsupportedOperationException(\"Provide custom implementation\")\n    }\n}\n"
        );
        let no_class = "package example";
        let insertion = add(no_class, &[], "Step", &[stub("Go", "Go", 0)]).unwrap();
        assert_eq!(
            inserted(no_class, &insertion),
            "package example\n\n@Step(\"Go\")\nfun go() {\n    throw UnsupportedOperationException(\"Provide custom implementation\")\n}\n"
        );
    }

    #[test]
    fn positions_count_utf16_units() {
        let text = "// 📚 x\nclass Steps {}\n";
        let at = text.find('x').unwrap();
        assert_eq!(
            position(text, at),
            Position {
                line: 0,
                character: 6
            }
        );
        assert_eq!(
            byte_offset(
                text,
                Position {
                    line: 0,
                    character: 6
                }
            ),
            Some(at)
        );
        assert_eq!(
            byte_offset(
                text,
                Position {
                    line: 1,
                    character: 99
                }
            ),
            None
        );
    }

    #[test]
    fn something_that_is_not_a_function_is_refused() {
        assert!(add(CLASS, &steps(CLASS), "Step", &["val x = 1".to_string()]).is_err());
        assert!(add(CLASS, &steps(CLASS), "Step", &[]).is_err());
    }

    #[test]
    fn a_new_source_holds_a_class_with_the_function() {
        let code = stub(
            "The word {} has {} vowels.",
            "The word <gauge> has <3> vowels.",
            2,
        );
        assert_eq!(
            new_source("StepImplementation1", &["example".to_string()], &[code]).unwrap(),
            "package example\n\nimport com.thoughtworks.gauge.Step\n\nclass StepImplementation1 {\n    @Step(\"The word <gauge> has <3> vowels.\")\n    fun theWordHasVowels(arg0: Any, arg1: Any) {\n        throw UnsupportedOperationException(\"Provide custom implementation\")\n    }\n}\n"
        );
        assert!(
            new_source("S", &[], &[stub("Go", "Go", 0)])
                .unwrap()
                .starts_with("import com.thoughtworks.gauge.Step\n\nclass S {\n")
        );
    }

    #[test]
    fn the_name_of_an_added_function_is_found() {
        let code = "\n\n    @Step(\"Go\")\n    fun go() {\n    }";
        assert_eq!(
            function_name_in(code),
            Some(Position {
                line: 3,
                character: 8
            })
        );
    }
}
