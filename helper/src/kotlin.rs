//! The step implementations of a project's Kotlin sources: the functions
//! annotated with Gauge's `@Step`, and the texts the annotations give.
//!
//! Sources are read with tree-sitter's Kotlin grammar. A step text is read
//! when it is written as a string literal or a raw string, as several texts
//! (aliases, as arguments or as `value = [...]`), as texts joined with `+`,
//! or with a `const val` of the project's Kotlin sources (top level, in an
//! object or a companion object, in any file), alone, joined with `+` or in
//! a string template. Any other text is not guessed at: the annotation gets
//! a warning that says why it cannot be read.
//!
//! A function whose parameters are not as many as the parameters of one of
//! its texts gets an error on its parameter list for that text, as Gauge's
//! Java runner fails the step when it runs it.
//!
//! Where a text written with string literals alone is, and where each of
//! the function's parameters is, are kept for a rename ([`crate::refactor`]).
//!
//! The annotation is recognised by its full name, `com.thoughtworks.gauge.Step`,
//! or by a simple name that an import gives it, also through an alias and
//! inside `@[...]`. The function may be in any class or object or at top
//! level.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use tree_sitter::{Node, Parser, Point};

/// The annotation, by its full name.
const STEP: [&str; 4] = ["com", "thoughtworks", "gauge", "Step"];

/// Folders that hold what a build made, not sources, skipped outside a
/// `src` folder. Hidden folders are skipped everywhere.
const BUILD_OUTPUTS: [&str; 4] = ["build", "target", "out", "node_modules"];

/// A position as the language server protocol counts it: line from 0, and
/// character in UTF-16 code units from the start of the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: usize,
    pub character: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

/// A function that implements a step, under one of its texts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The text as the annotation gives it, parameters in `<...>`.
    pub text: String,
    /// The text with each parameter as `{}`, as Gauge asks for a step.
    pub value: String,
    pub file: PathBuf,
    /// The function, from its first annotation to its end.
    pub function: Range,
    /// The function from its first annotation to the end of its name: where
    /// a place in the function is the function itself, not one of its
    /// parameters, its type or its body.
    pub head: Range,
    /// Every text of the annotation that could be read.
    pub aliases: Vec<String>,
    /// The annotation gives several texts.
    pub has_alias: bool,
    /// Where the text is written, when it is written with string literals
    /// alone, which a rename can replace.
    pub literal: Option<Literal>,
    /// The function's parameters, when they are known.
    pub parameters: Option<ParameterList>,
}

/// A step text written with string literals alone: one, or several joined
/// with `+`, without a template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Literal {
    pub range: Range,
    /// It is one raw string, `"""..."""`.
    pub raw: bool,
}

/// A step function's list of parameters, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParameterList {
    /// Between its parentheses.
    pub inside: Range,
    /// Each parameter, from its modifiers to its default value.
    pub items: Vec<Parameter>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub range: Range,
    pub name: String,
}

/// What is marked in a source: an annotation whose text cannot be read, or
/// a step function whose parameters are not as many as one of its texts
/// has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub range: Range,
    pub message: String,
    pub severity: Severity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// What the project's Kotlin sources implement.
#[derive(Debug, Default)]
pub struct Steps {
    pub entries: Vec<Entry>,
    /// By file, in the order of the file; a file with no problem is not
    /// listed.
    pub problems: BTreeMap<PathBuf, Vec<Problem>>,
}

impl Steps {
    pub fn named(&self, value: &str) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(move |entry| entry.value == value)
    }
}

/// The project's Kotlin sources: as on disk, or as the editor has them while
/// they are open.
pub struct Index {
    root: PathBuf,
    /// The project's folder with no link in its path, to know a source the
    /// editor names through a link, or not through one.
    resolved_root: Option<PathBuf>,
    files: BTreeMap<PathBuf, Facts>,
    /// The sources read from the editor's text, those it has open, with
    /// that text.
    edited: BTreeMap<PathBuf, String>,
    steps: Option<Steps>,
}

impl Index {
    /// Reads every Kotlin source under `root`.
    pub fn scan(root: &Path) -> Index {
        let mut index = Index {
            root: root.to_path_buf(),
            resolved_root: fs::canonicalize(root).ok(),
            files: BTreeMap::new(),
            edited: BTreeMap::new(),
            steps: None,
        };
        let mut sources = Vec::new();
        find_sources(root, false, &mut sources);
        for path in sources {
            index.load(&path);
        }
        index
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `path`, when it is one of the project's Kotlin sources, under the
    /// project's folder as the index names it. A source is a `.kt` file
    /// under the project's folder, not in a hidden folder nor, outside a
    /// `src` folder, in a folder a build writes.
    fn own(&self, path: &Path) -> Option<PathBuf> {
        let relative = match path.strip_prefix(&self.root) {
            Ok(relative) => relative.to_path_buf(),
            Err(_) => {
                let folder = fs::canonicalize(path.parent()?).ok()?;
                let relative = folder.strip_prefix(self.resolved_root.as_ref()?).ok()?;
                relative.join(path.file_name()?)
            }
        };
        if relative
            .extension()
            .is_none_or(|extension| extension != "kt")
        {
            return None;
        }
        let mut in_src = false;
        for folder in relative.parent().into_iter().flat_map(Path::components) {
            let name = folder.as_os_str().to_string_lossy();
            if skipped(&name, in_src) {
                return None;
            }
            in_src |= name == "src";
        }
        Some(self.root.join(relative))
    }

    /// Reads `text`, the editor's text of the source at `path`: it stands,
    /// rather than the file on disk, until the editor closes the source or
    /// the file is deleted.
    pub fn read(&mut self, path: &Path, text: &str) {
        if let Some(path) = self.own(path) {
            self.files.insert(path.clone(), Facts::of(text));
            self.edited.insert(path, text.to_string());
            self.steps = None;
        }
    }

    /// The editor closed the source at `path`: the file on disk is read.
    pub fn close(&mut self, path: &Path) {
        if let Some(own) = self.own(path) {
            self.edited.remove(&own);
        }
        self.load(path);
    }

    /// The file at `path` was made or changed on disk: it is read, unless
    /// the editor has its text.
    pub fn changed_on_disk(&mut self, path: &Path) {
        if self
            .own(path)
            .is_some_and(|own| !self.edited.contains_key(&own))
        {
            self.load(path);
        }
    }

    /// Reads the source at `path` from disk; forgets it when there is none.
    fn load(&mut self, path: &Path) {
        match fs::read_to_string(path) {
            Ok(text) => {
                if let Some(path) = self.own(path) {
                    self.files.insert(path, Facts::of(&text));
                    self.steps = None;
                }
            }
            Err(_) => self.remove(path),
        }
    }

    /// The file at `path` was deleted: its steps are gone, also when the
    /// editor has it open, until the editor gives its text again.
    pub fn remove(&mut self, path: &Path) {
        if let Some(path) = self.own(path) {
            self.edited.remove(&path);
            if self.files.remove(&path).is_some() {
                self.steps = None;
            }
        }
    }

    /// Whether the source at `path` is read, as `path` names it.
    pub fn has(&self, path: &Path) -> bool {
        self.own(path)
            .is_some_and(|path| self.files.contains_key(&path))
    }

    /// The steps implemented in the source at `path`.
    pub fn steps_in(&mut self, path: &Path) -> Vec<Entry> {
        let Some(path) = self.own(path) else {
            return Vec::new();
        };
        let steps = self.steps();
        steps
            .entries
            .iter()
            .filter(|entry| entry.file == path)
            .cloned()
            .collect()
    }

    /// The values of the step function at `at` in the source at `path`, one
    /// for each of its texts: of the function whose annotations or name
    /// hold `at`, the end of the name included.
    pub fn values_at(&mut self, path: &Path, at: Position) -> Vec<String> {
        self.steps_in(path)
            .into_iter()
            .filter(|entry| entry.head.start <= at && at <= entry.head.end)
            .map(|entry| entry.value)
            .collect()
    }

    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.keys().map(PathBuf::as_path)
    }

    /// The text of the source at `path`, as the index names it: the
    /// editor's while it has the source open, else the file's.
    pub fn text(&self, path: &Path) -> Option<String> {
        let path = self.own(path)?;
        match self.edited.get(&path) {
            Some(text) => Some(text.clone()),
            None => fs::read_to_string(&path).ok(),
        }
    }

    /// The sources with at least one step function, a function annotated
    /// with `@Step`, also one whose text cannot be read, as the index names
    /// them.
    pub fn step_files(&self) -> BTreeSet<PathBuf> {
        self.files
            .iter()
            .filter(|(_, facts)| !facts.annotations.is_empty())
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// The step functions of the source at `path`, each from its first
    /// annotation to its end.
    pub fn step_functions(&self, path: &Path) -> Vec<Range> {
        self.own(path)
            .and_then(|path| self.files.get(&path))
            .map(|facts| facts.annotations.iter().map(|a| a.function).collect())
            .unwrap_or_default()
    }

    /// The package of the source at `path`, its names in order; empty for
    /// the default package.
    pub fn package(&self, path: &Path) -> Vec<String> {
        self.own(path)
            .and_then(|path| self.files.get(&path))
            .map(|facts| facts.package.clone())
            .unwrap_or_default()
    }

    /// The name the source at `path` gives Gauge's `@Step` annotation: the
    /// one an import gives it, else its full name.
    pub fn step_annotation(&self, path: &Path) -> String {
        let facts = self.own(path).and_then(|path| self.files.get(&path));
        let imports = facts.map_or(&[][..], |facts| &facts.imports[..]);
        if let Some(name) = imports
            .iter()
            .find(|import| !import.all && import.path == STEP)
            .and_then(|import| import.name.clone())
        {
            return name;
        }
        let taken = imports
            .iter()
            .any(|import| !import.all && import.name.as_deref() == Some("Step"));
        let all = imports
            .iter()
            .any(|import| import.all && import.path == STEP[..3]);
        if all && !taken {
            "Step".to_string()
        } else {
            STEP.join(".")
        }
    }

    /// Whether one of the sources is the file `file_name` of the package
    /// `package` (names joined with dots): a class compiled from it is the
    /// project's own.
    pub fn has_source(&self, package: &str, file_name: &str) -> bool {
        self.files.iter().any(|(path, facts)| {
            path.file_name().is_some_and(|name| name == file_name)
                && facts.package.join(".") == package
        })
    }

    pub fn steps(&mut self) -> &Steps {
        self.steps.get_or_insert_with(|| resolve(&self.files))
    }
}

/// The steps of one Kotlin source read alone, such as a library's source
/// from its sources JAR: its texts are read as in a project, apart from
/// constants of other files.
pub fn steps_of(path: &Path, text: &str) -> Vec<Entry> {
    let files = BTreeMap::from([(path.to_path_buf(), Facts::of(text))]);
    resolve(&files).entries
}

fn skipped(folder: &str, in_src: bool) -> bool {
    folder.starts_with('.') || (!in_src && BUILD_OUTPUTS.contains(&folder))
}

fn find_sources(folder: &Path, in_src: bool, sources: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if kind.is_dir() && !skipped(&name, in_src) {
            find_sources(&path, in_src || name == "src", sources);
        } else if kind.is_file() && name.ends_with(".kt") {
            sources.push(path);
        }
    }
}

/// The text of a step with each parameter, `<...>`, as `{}`: the form in
/// which Gauge names a step.
pub fn step_value(text: &str) -> String {
    parameterize(text).0
}

/// The step value of `text` ([`step_value`]), and how many parameters it
/// has: the `{}` that stand for a `<...>`, not a `{}` written in the text.
fn parameterize(text: &str) -> (String, usize) {
    let mut value = String::with_capacity(text.len());
    let mut parameters = 0;
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        value.push_str(&rest[..open]);
        let after = &rest[open..];
        match after.find(['>', '\n', '\r']) {
            Some(close) if after.as_bytes()[close] == b'>' => {
                value.push_str("{}");
                parameters += 1;
                rest = &after[close + 1..];
            }
            _ => {
                value.push('<');
                rest = &after[1..];
            }
        }
    }
    value.push_str(rest);
    (value, parameters)
}

/// What one source says about steps, before names are looked up in the
/// others.
#[derive(Debug, Default)]
struct Facts {
    package: Vec<String>,
    imports: Vec<Import>,
    constants: Vec<Constant>,
    annotations: Vec<Annotation>,
}

#[derive(Debug)]
struct Import {
    path: Vec<String>,
    /// The name it gives: the alias, else the last part of the path.
    name: Option<String>,
    /// `import path.*`
    all: bool,
}

#[derive(Debug)]
struct Constant {
    /// Every full name it can be reached by (a companion object's member
    /// also through the companion's own name).
    names: Vec<Vec<String>>,
    /// The classes and objects it is written in, for the names its value
    /// uses.
    scope: Vec<String>,
    value: Expr,
}

#[derive(Debug)]
struct Annotation {
    scope: Vec<String>,
    /// One per text; several for aliases. Each with where it is written
    /// when it is written with literals alone.
    texts: Vec<(Expr, Option<Literal>)>,
    has_alias: bool,
    range: Range,
    function: Range,
    head: Range,
    /// The function's parameters, when they are known.
    parameters: Option<Parameters>,
}

/// A step function's parameters, as many as Gauge's Java runner passes it,
/// and where their list is written, its parentheses included.
#[derive(Debug, Clone)]
struct Parameters {
    count: usize,
    list: Range,
    written: ParameterList,
}

#[derive(Debug, Clone)]
enum Expr {
    Text(String),
    /// A name, possibly qualified: `NAME`, `Texts.NAME`.
    Name(Vec<String>),
    Join(Vec<Expr>),
    /// Why it is not read.
    Unread(String),
}

impl Expr {
    /// Whether it is text alone, with no name in it.
    fn literal_only(&self) -> bool {
        match self {
            Expr::Text(_) => true,
            Expr::Join(parts) => parts.iter().all(Expr::literal_only),
            Expr::Name(_) | Expr::Unread(_) => false,
        }
    }
}

impl Facts {
    fn of(text: &str) -> Facts {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_kotlin_sg::LANGUAGE.into())
            .expect("the Kotlin grammar fits the tree-sitter library");
        let Some(tree) = parser.parse(text, None) else {
            return Facts::default();
        };
        let mut reader = Reader {
            text,
            lines: line_starts(text),
            facts: Facts::default(),
        };
        reader.visit(tree.root_node(), &mut Vec::new(), None);
        reader.facts
    }
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

struct Reader<'a> {
    text: &'a str,
    lines: Vec<usize>,
    facts: Facts,
}

impl Reader<'_> {
    fn source(&self, node: Node) -> &str {
        &self.text[node.byte_range()]
    }

    fn position(&self, point: Point) -> Position {
        let start = self
            .lines
            .get(point.row)
            .copied()
            .unwrap_or(self.text.len());
        let end = (start + point.column).min(self.text.len());
        let line = self.text.get(start..end).unwrap_or("");
        Position {
            line: point.row,
            character: line.encode_utf16().count(),
        }
    }

    fn range(&self, node: Node) -> Range {
        Range {
            start: self.position(node.start_position()),
            end: self.position(node.end_position()),
        }
    }

    /// `node`'s range, cut at the end of the line it starts on: a string
    /// still being typed can run an annotation on to the end of the file.
    fn first_line_range(&self, node: Node) -> Range {
        let mut range = self.range(node);
        if range.end.line > range.start.line {
            let start = self.lines[range.start.line];
            let line = self.text[start..].lines().next().unwrap_or("");
            range.end = Position {
                line: range.start.line,
                character: line.encode_utf16().count(),
            };
        }
        range
    }

    /// `node`'s source as a message quotes it: its first line only.
    fn quote(&self, node: Node) -> String {
        let source = self.source(node);
        match source.lines().next() {
            Some(first) if first.len() < source.len() => format!("{}…", first.trim_end()),
            _ => source.to_string(),
        }
    }

    /// Walks the tree, keeping the classes and objects it is in, and the
    /// name of the companion object it is in, if any.
    fn visit(&mut self, node: Node, scope: &mut Vec<String>, companion: Option<&str>) {
        match node.kind() {
            "package_header" => {
                if let Some(name) = named_children(node).find(|n| n.kind() == "identifier") {
                    self.facts.package = self.dotted(name);
                }
            }
            "import_header" => self.import(node),
            "class_declaration" | "object_declaration" => {
                let name = named_children(node).find(|n| n.kind() == "type_identifier");
                let Some(name) = name.map(|name| self.source(name).to_string()) else {
                    return;
                };
                scope.push(name);
                for child in named_children(node) {
                    self.visit(child, scope, None);
                }
                scope.pop();
            }
            "companion_object" => {
                let name = named_children(node)
                    .find(|n| n.kind() == "type_identifier")
                    .map_or("Companion", |name| self.source(name))
                    .to_string();
                for child in named_children(node) {
                    self.visit(child, scope, Some(&name));
                }
            }
            "property_declaration" => self.constant(node, scope, companion),
            "function_declaration" => {
                self.annotations(node, scope);
                for child in named_children(node) {
                    self.visit(child, scope, companion);
                }
            }
            _ => {
                for child in named_children(node) {
                    self.visit(child, scope, companion);
                }
            }
        }
    }

    /// The parts of a dotted name, such as a package's.
    fn dotted(&self, node: Node) -> Vec<String> {
        named_children(node)
            .map(|part| self.source(part).to_string())
            .collect()
    }

    fn import(&mut self, node: Node) {
        let Some(path) = named_children(node).find(|n| n.kind() == "identifier") else {
            return;
        };
        let path = self.dotted(path);
        let all = named_children(node).any(|n| n.kind() == "wildcard_import");
        let alias = named_children(node)
            .find(|n| n.kind() == "import_alias")
            .and_then(|alias| named_children(alias).find(|n| n.kind() == "type_identifier"))
            .map(|alias| self.source(alias).to_string());
        let name = if all {
            None
        } else {
            alias.or_else(|| path.last().cloned())
        };
        self.facts.imports.push(Import { path, name, all });
    }

    fn constant(&mut self, node: Node, scope: &[String], companion: Option<&str>) {
        let is_const = named_children(node)
            .filter(|n| n.kind() == "modifiers")
            .flat_map(named_children)
            .any(|modifier| self.source(modifier) == "const");
        let name = named_children(node)
            .find(|n| n.kind() == "variable_declaration")
            .and_then(|declaration| named_children(declaration).next())
            .map(|name| self.source(name).to_string());
        let (true, Some(name)) = (is_const, name) else {
            return;
        };
        let value = children(node)
            .skip_while(|child| child.kind() != "=")
            .find(Node::is_named)
            .map_or_else(|| Expr::Unread("it has no value".into()), |v| self.expr(v));
        let mut full = self.facts.package.clone();
        full.extend(scope.iter().cloned());
        let mut names = vec![[full.clone(), vec![name.clone()]].concat()];
        if let Some(companion) = companion {
            full.push(companion.to_string());
            full.push(name);
            names.push(full);
        }
        self.facts.constants.push(Constant {
            names,
            scope: scope.to_vec(),
            value,
        });
    }

    /// The `@Step` annotations of a function.
    fn annotations(&mut self, function: Node, scope: &[String]) {
        let mut annotations: Vec<Node> = named_children(function)
            .filter(|n| n.kind() == "modifiers")
            .flat_map(named_children)
            .filter(|n| n.kind() == "annotation")
            .collect();
        let own = annotations.len();
        for child in named_children(function).filter(|n| n.kind() != "modifiers") {
            misplaced_annotations(child, &mut annotations);
        }
        // A misplaced annotation is another function's: its parameters are
        // not known.
        let parameters = self.parameters(function);
        for (at, annotation) in annotations.into_iter().enumerate() {
            let uses: Vec<Node> = named_children(annotation)
                .filter(|n| matches!(n.kind(), "constructor_invocation" | "user_type"))
                .collect();
            for used in &uses {
                let kind = if used.kind() == "user_type" {
                    *used
                } else {
                    match named_children(*used).find(|n| n.kind() == "user_type") {
                        Some(kind) => kind,
                        None => continue,
                    }
                };
                if !self.is_step(kind) {
                    continue;
                }
                let arguments = named_children(*used).find(|n| n.kind() == "value_arguments");
                let (texts, has_alias) = match arguments {
                    Some(arguments) => self.texts(arguments),
                    None => (
                        vec![(Expr::Unread("the annotation gives no text".into()), None)],
                        false,
                    ),
                };
                let range = if uses.len() == 1 { annotation } else { *used };
                let whole = self.range(function);
                let name = named_children(function).find(|n| n.kind() == "simple_identifier");
                self.facts.annotations.push(Annotation {
                    scope: scope.to_vec(),
                    texts,
                    has_alias,
                    range: self.first_line_range(range),
                    function: whole,
                    head: Range {
                        start: whole.start,
                        end: name.map_or(whole.end, |name| self.range(name).end),
                    },
                    parameters: parameters.clone().filter(|_| at < own),
                });
            }
        }
    }

    /// The parameters of `function`; `None` when it has no list of them
    /// yet, when the list does not parse, or when the function has a
    /// receiver, which the runner gets as one more parameter.
    fn parameters(&self, function: Node) -> Option<Parameters> {
        if function.child_by_field_name("receiver").is_some() {
            return None;
        }
        let list = named_children(function).find(|n| n.kind() == "function_value_parameters")?;
        if list.has_error() {
            return None;
        }
        // Each parameter is what lies between the list's parentheses and
        // commas: its modifiers, itself and its default value.
        let mut items = Vec::new();
        let mut inside = (list.start_position(), list.end_position());
        let mut part: Vec<Node> = Vec::new();
        for child in children(list) {
            match child.kind() {
                "(" => inside.0 = child.end_position(),
                "," | ")" => {
                    if child.kind() == ")" {
                        inside.1 = child.start_position();
                    }
                    let parameter = part.iter().find(|n| n.kind() == "parameter");
                    if let (Some(first), Some(last), Some(parameter)) =
                        (part.first(), part.last(), parameter)
                    {
                        let name = named_children(*parameter)
                            .find(|n| n.kind() == "simple_identifier")
                            .map_or("", |name| self.source(name));
                        items.push(Parameter {
                            range: Range {
                                start: self.position(first.start_position()),
                                end: self.position(last.end_position()),
                            },
                            name: name.to_string(),
                        });
                    }
                    part.clear();
                }
                _ if child.is_extra() => {}
                _ => part.push(child),
            }
        }
        Some(Parameters {
            count: items.len(),
            list: self.range(list),
            written: ParameterList {
                inside: Range {
                    start: self.position(inside.0),
                    end: self.position(inside.1),
                },
                items,
            },
        })
    }

    fn is_step(&self, kind: Node) -> bool {
        let name: Vec<&str> = named_children(kind)
            .filter(|n| n.kind() == "type_identifier")
            .map(|n| self.source(n))
            .collect();
        match name.as_slice() {
            [simple] => self.facts.imports.iter().any(|import| {
                if import.all {
                    *simple == "Step" && import.path == STEP[..3]
                } else {
                    import.path == STEP && import.name.as_deref() == Some(*simple)
                }
            }),
            full => full == STEP,
        }
    }

    /// The texts an annotation's arguments give, and whether they are
    /// aliases.
    fn texts(&self, arguments: Node) -> (Vec<(Expr, Option<Literal>)>, bool) {
        let mut texts = Vec::new();
        for argument in named_children(arguments).filter(|n| n.kind() == "value_argument") {
            let parts: Vec<Node> = named_children(argument).collect();
            let value = match parts.as_slice() {
                [value] => *value,
                [name, value] if self.source(*name) == "value" => *value,
                _ => {
                    texts.push((
                        Expr::Unread(format!("the argument {} is not read", self.quote(argument))),
                        None,
                    ));
                    continue;
                }
            };
            if value.kind() == "collection_literal" {
                texts.extend(named_children(value).map(|text| self.text(text)));
            } else {
                texts.push(self.text(value));
            }
        }
        if texts.is_empty() {
            texts.push((Expr::Unread("the annotation gives no text".into()), None));
        }
        let has_alias = texts.len() > 1;
        (texts, has_alias)
    }

    /// A step text, and where it is written when it is written with string
    /// literals alone.
    fn text(&self, node: Node) -> (Expr, Option<Literal>) {
        let expr = self.expr(node);
        let literal = expr.literal_only().then(|| Literal {
            range: self.range(node),
            raw: node.kind() == "string_literal" && self.source(node).starts_with("\"\"\""),
        });
        (expr, literal)
    }

    fn expr(&self, node: Node) -> Expr {
        match node.kind() {
            "string_literal" => self.string(node),
            "additive_expression" => {
                let operator = children(node).find(|child| !child.is_named());
                let operands: Vec<Node> = named_children(node).collect();
                match (operator.map(|o| self.source(o)), operands.as_slice()) {
                    (Some("+"), [left, right]) => {
                        Expr::Join(vec![self.expr(*left), self.expr(*right)])
                    }
                    _ => self.unread(node),
                }
            }
            "parenthesized_expression" => match named_children(node).next() {
                Some(inner) => self.expr(inner),
                None => self.unread(node),
            },
            "simple_identifier" | "navigation_expression" => match self.name(node) {
                Some(name) => Expr::Name(name),
                None => self.unread(node),
            },
            _ => self.unread(node),
        }
    }

    fn unread(&self, node: Node) -> Expr {
        Expr::Unread(format!("{} is not a text it reads", self.quote(node)))
    }

    /// A name such as `NAME` or `Texts.NAME`.
    fn name(&self, node: Node) -> Option<Vec<String>> {
        match node.kind() {
            "simple_identifier" => Some(vec![self.source(node).to_string()]),
            "navigation_expression" => {
                let mut parts = named_children(node);
                let mut name = self.name(parts.next()?)?;
                let suffix = parts.next().filter(|n| n.kind() == "navigation_suffix")?;
                let dot = children(suffix).find(|child| !child.is_named())?;
                let member = named_children(suffix).find(|n| n.kind() == "simple_identifier")?;
                if self.source(dot) != "." || parts.next().is_some() {
                    return None;
                }
                name.push(self.source(member).to_string());
                Some(name)
            }
            _ => None,
        }
    }

    fn string(&self, node: Node) -> Expr {
        let raw = self.source(node).starts_with("\"\"\"");
        let mut parts = Vec::new();
        for child in named_children(node) {
            match child.kind() {
                "string_content" if raw => parts.push(Expr::Text(self.source(child).to_string())),
                // Kotlin ends a string in quotes on its line; the grammar
                // lets one that is not closed yet run on to the next quote.
                "string_content" if self.source(child).contains('\n') => {
                    return Expr::Unread("its string is not closed on its line".into());
                }
                "string_content" => match unescape(self.source(child)) {
                    Some(text) => parts.push(Expr::Text(text)),
                    None => {
                        return Expr::Unread(format!(
                            "{} has an escape it does not know",
                            self.quote(node)
                        ));
                    }
                },
                "interpolated_identifier" => {
                    parts.push(Expr::Name(vec![self.source(child).to_string()]))
                }
                "interpolated_expression" => match named_children(child).next() {
                    Some(inner) => parts.push(self.expr(inner)),
                    None => return self.unread(node),
                },
                // `$`, `${` and `}` around a template's name or expression.
                "interpolation_identifier_start"
                | "interpolation_expression_start"
                | "interpolation_expression_end" => {}
                _ => return self.unread(node),
            }
        }
        Expr::Join(parts)
    }
}

/// The text of a part of a Kotlin string between quotes, its escapes
/// replaced; `None` for an escape Kotlin does not have.
fn unescape(source: &str) -> Option<String> {
    let mut text = String::with_capacity(source.len());
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        text.push(match chars.next()? {
            't' => '\t',
            'b' => '\u{8}',
            'n' => '\n',
            'r' => '\r',
            c @ ('\'' | '"' | '\\' | '$') => c,
            'u' => {
                let code: String = chars.by_ref().take(4).collect();
                if code.len() != 4 {
                    return None;
                }
                char::from_u32(u32::from_str_radix(&code, 16).ok()?)?
            }
            _ => return None,
        });
    }
    Some(text)
}

fn children(node: Node) -> impl Iterator<Item = Node> {
    (0..node.child_count()).filter_map(move |i| node.child(i))
}

fn named_children(node: Node) -> impl Iterator<Item = Node> {
    (0..node.named_child_count()).filter_map(move |i| node.named_child(i))
}

/// The annotations in `node` that are not a function's: on a type or an
/// expression, outside the functions declared inside it. Gauge's `@Step`
/// can annotate only a function, so the grammar puts one there only when a
/// function above it is still being typed and has taken in the next
/// function: after `fun` or `fun name` as its receiver type, after
/// `fun name():` as its return type, after `fun name() =` as its body.
/// Read with the function that took it in, the next function's step stays
/// known while the one above it is typed.
fn misplaced_annotations<'a>(node: Node<'a>, annotations: &mut Vec<Node<'a>>) {
    match node.kind() {
        "function_declaration" => {}
        "annotation" => annotations.push(node),
        _ => {
            for child in named_children(node) {
                misplaced_annotations(child, annotations);
            }
        }
    }
}

/// Looks up the names the annotations use, in every source.
fn resolve(files: &BTreeMap<PathBuf, Facts>) -> Steps {
    let mut constants: HashMap<String, Vec<(&Facts, &Constant)>> = HashMap::new();
    for facts in files.values() {
        for constant in &facts.constants {
            for name in &constant.names {
                constants
                    .entry(name.join("."))
                    .or_default()
                    .push((facts, constant));
            }
        }
    }
    let resolver = Resolver { constants };
    let mut steps = Steps::default();
    for (file, facts) in files {
        for annotation in &facts.annotations {
            let mut aliases = Vec::new();
            let mut literals = Vec::new();
            let mut unread = None;
            for (text, literal) in &annotation.texts {
                match resolver.text(facts, &annotation.scope, text, &mut Vec::new()) {
                    Ok(text) => {
                        aliases.push(text);
                        literals.push(*literal);
                    }
                    Err(why) => {
                        unread.get_or_insert(why);
                    }
                }
            }
            let problems = steps.problems.entry(file.clone()).or_default();
            if let Some(why) = unread {
                problems.push(Problem {
                    range: annotation.range,
                    message: format!(
                        "This step text cannot be read: {why}. Steps that use it will be shown as \
                         undefined."
                    ),
                    severity: Severity::Warning,
                });
            }
            for (text, literal) in aliases.iter().zip(literals) {
                let (value, expected) = parameterize(text);
                if let Some(parameters) = &annotation.parameters
                    && parameters.count != expected
                {
                    // As Gauge's IntelliJ plugin words it: found is the
                    // function's, expected the text's.
                    problems.push(Problem {
                        range: parameters.list,
                        message: format!(
                            "Parameter count mismatch (found {} expected {expected}) with step \
                             annotation: '{text}'",
                            parameters.count
                        ),
                        severity: Severity::Error,
                    });
                }
                steps.entries.push(Entry {
                    text: text.clone(),
                    value,
                    file: file.clone(),
                    function: annotation.function,
                    head: annotation.head,
                    aliases: aliases.clone(),
                    has_alias: annotation.has_alias,
                    literal,
                    parameters: annotation
                        .parameters
                        .as_ref()
                        .map(|parameters| parameters.written.clone()),
                });
            }
        }
    }
    steps.problems.retain(|_, problems| {
        // Aliases of one list stay in their order.
        problems.sort_by_key(|problem| problem.range.start);
        !problems.is_empty()
    });
    steps
}

struct Resolver<'a> {
    constants: HashMap<String, Vec<(&'a Facts, &'a Constant)>>,
}

impl<'a> Resolver<'a> {
    /// The text `expr` gives, written in `facts` inside `scope`; else why it
    /// cannot be read. `visiting` holds the constants being read, to find
    /// one that is defined through itself.
    fn text(
        &self,
        facts: &'a Facts,
        scope: &[String],
        expr: &Expr,
        visiting: &mut Vec<String>,
    ) -> Result<String, String> {
        match expr {
            Expr::Text(text) => Ok(text.clone()),
            Expr::Join(parts) => parts
                .iter()
                .map(|part| self.text(facts, scope, part, visiting))
                .collect(),
            Expr::Unread(why) => Err(why.clone()),
            Expr::Name(name) => {
                let written = name.join(".");
                let (full, found) = self.find(facts, scope, name).ok_or_else(|| {
                    format!("{written} is not a const val of this project's Kotlin files")
                })?;
                let [(home, constant)] = found[..] else {
                    return Err(format!("{written} is declared more than once"));
                };
                if visiting.contains(&full) {
                    return Err(format!("{written} is defined through itself"));
                }
                visiting.push(full);
                let text = self.text(home, &constant.scope, &constant.value, visiting);
                visiting.pop();
                text
            }
        }
    }

    /// The constants a name written in `facts` inside `scope` refers to, by
    /// Kotlin's order: the enclosing classes and objects, then the file's
    /// imports, its package, its imports of whole packages, and last the
    /// name taken as a full name. Gives the full name found.
    fn find(
        &self,
        facts: &Facts,
        scope: &[String],
        name: &[String],
    ) -> Option<(String, &[(&'a Facts, &'a Constant)])> {
        let (first, rest) = name.split_first()?;
        let mut candidates: Vec<Vec<String>> = Vec::new();
        for depth in (1..=scope.len()).rev() {
            candidates.push([&facts.package[..], &scope[..depth], name].concat());
        }
        for import in &facts.imports {
            if !import.all && import.name.as_ref() == Some(first) {
                candidates.push([&import.path[..], rest].concat());
            }
        }
        candidates.push([&facts.package[..], name].concat());
        for import in facts.imports.iter().filter(|import| import.all) {
            candidates.push([&import.path[..], name].concat());
        }
        candidates.push(name.to_vec());
        candidates.into_iter().find_map(|candidate| {
            let full = candidate.join(".");
            let found = self.constants.get(&full)?;
            Some((full, found.as_slice()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(files: &[(&str, &str)]) -> (tempfile::TempDir, Index) {
        let root = tempfile::tempdir().expect("a temporary folder");
        for (path, text) in files {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let index = Index::scan(root.path());
        (root, index)
    }

    fn texts(index: &mut Index) -> Vec<String> {
        let mut texts: Vec<String> = index
            .steps()
            .entries
            .iter()
            .map(|e| e.text.clone())
            .collect();
        texts.sort();
        texts
    }

    fn messages(index: &mut Index) -> Vec<String> {
        index
            .steps()
            .problems
            .values()
            .flatten()
            .map(|warning| warning.message.clone())
            .collect()
    }

    const HEAD: &str = "package example\n\nimport com.thoughtworks.gauge.Step\n\n";

    fn one(body: &str) -> (tempfile::TempDir, Index) {
        index(&[("src/test/kotlin/example/Steps.kt", &format!("{HEAD}{body}"))])
    }

    #[test]
    fn a_step_text_in_a_string_or_a_raw_string() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"A plain <text>\")\n    fun a(text: String) {}\n\n    \
             @Step(\"\"\"A raw \\n string\"\"\")\n    fun b() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["A plain <text>", "A raw \\n string"]);
        assert!(messages(&mut index).is_empty());
    }

    #[test]
    fn escapes_in_a_string_are_read_as_kotlin_reads_them() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"Say \\\"hi\\\" for \\$5 \\u00e9\")\n    fun a() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["Say \"hi\" for $5 \u{e9}"]);
    }

    #[test]
    fn literals_joined_with_plus() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"Joined \" + (\"from \" + \"three\"))\n    fun a() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["Joined from three"]);
    }

    #[test]
    fn aliases_as_arguments_and_in_value() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"First\", \"Second\")\n    fun a() {}\n\n    \
             @Step(value = [\"Third\", \"Fourth\"])\n    fun b() {}\n\n    \
             @Step(value = \"Fifth\")\n    fun c() {}\n}\n",
        );
        assert_eq!(
            texts(&mut index),
            ["Fifth", "First", "Fourth", "Second", "Third"]
        );
        let steps = index.steps();
        let first = steps.named("First").next().unwrap();
        assert!(first.has_alias);
        assert_eq!(first.aliases, ["First", "Second"]);
        assert!(!steps.named("Fifth").next().unwrap().has_alias);
    }

    #[test]
    fn constants_at_top_level_in_an_object_and_in_a_companion() {
        let (_root, mut index) = one("const val TOP = \"From the top\"\n\
             object Texts {\n    const val IN_OBJECT = \"From an object\"\n}\n\
             class Steps {\n    companion object {\n        const val IN_COMPANION = \"From a companion\"\n    }\n\n    \
             @Step(TOP)\n    fun a() {}\n\n    @Step(Texts.IN_OBJECT)\n    fun b() {}\n\n    \
             @Step(IN_COMPANION)\n    fun c() {}\n\n    @Step(Steps.Companion.IN_COMPANION + \" again\")\n    fun d() {}\n}\n");
        assert_eq!(
            texts(&mut index),
            [
                "From a companion",
                "From a companion again",
                "From an object",
                "From the top"
            ]
        );
        assert!(messages(&mut index).is_empty());
    }

    #[test]
    fn a_constant_of_another_file_and_package_through_its_import() {
        let (_root, mut index) = index(&[
            (
                "src/test/kotlin/example/texts/Texts.kt",
                "package example.texts\n\nobject OtherTexts {\n    const val ELSEWHERE = \"From another file\"\n}\n\nconst val GREETING = \"Greet\"\n",
            ),
            (
                "src/test/kotlin/example/Steps.kt",
                &format!(
                    "{HEAD}import example.texts.OtherTexts\nimport example.texts.*\n\nclass Steps {{\n    \
                     @Step(OtherTexts.ELSEWHERE)\n    fun a() {{}}\n\n    \
                     @Step(GREETING + \" <name> joined\")\n    fun b(name: String) {{}}\n\n    \
                     @Step(\"$GREETING <name> in a template, ${{OtherTexts.ELSEWHERE}}\")\n    fun c(name: String) {{}}\n\n    \
                     @Step(example.texts.GREETING + \" by its full name\")\n    fun d() {{}}\n}}\n"
                ),
            ),
        ]);
        assert_eq!(
            texts(&mut index),
            [
                "From another file",
                "Greet <name> in a template, From another file",
                "Greet <name> joined",
                "Greet by its full name"
            ]
        );
        assert!(messages(&mut index).is_empty());
    }

    #[test]
    fn a_constant_made_of_other_constants() {
        let (_root, mut index) = one(
            "const val A = \"Made \" + B\nconst val B = \"of ${C}\"\nconst val C = \"parts\"\n\
             class Steps {\n    @Step(A)\n    fun a() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["Made of parts"]);
    }

    #[test]
    fn the_annotation_by_full_name_import_alias_star_import_and_in_brackets() {
        let (_root, mut index) = index(&[
            (
                "src/test/kotlin/a/A.kt",
                "package a\n\nimport com.thoughtworks.gauge.Step as GaugeStep\n\nclass A {\n    \
                 @com.thoughtworks.gauge.Step(\"Full name\")\n    fun a() {}\n\n    \
                 @GaugeStep(\"Import alias\")\n    fun b() {}\n}\n",
            ),
            (
                "src/test/kotlin/b/B.kt",
                "package b\n\nimport com.thoughtworks.gauge.*\n\nclass B {\n    \
                 @[Deprecated(\"x\") Step(\"In brackets\")]\n    fun a() {}\n\n    @Step(\"Star import\")\n    fun b() {}\n}\n",
            ),
        ]);
        assert_eq!(
            texts(&mut index),
            ["Full name", "Import alias", "In brackets", "Star import"]
        );
    }

    #[test]
    fn a_step_annotation_of_another_library_is_not_gauge_s() {
        let (_root, mut index) = index(&[(
            "src/test/kotlin/a/A.kt",
            "package a\n\nimport io.cucumber.java.en.Step\n\nclass A {\n    @Step(\"Not Gauge\")\n    fun a() {}\n}\n",
        )]);
        assert!(texts(&mut index).is_empty());
        assert!(messages(&mut index).is_empty());
    }

    #[test]
    fn functions_in_an_object_and_at_top_level() {
        let (_root, mut index) = one(
            "object InObject {\n    @Step(\"In an object\")\n    fun a() {}\n}\n\n\
             @Step(\"At top level\")\nfun atTopLevel() {\n}\n",
        );
        assert_eq!(texts(&mut index), ["At top level", "In an object"]);
        let steps = index.steps();
        let top = steps.named("At top level").next().unwrap();
        // HEAD is four lines; the function starts at its annotation.
        assert_eq!(
            top.function.start,
            Position {
                line: 9,
                character: 0
            }
        );
        assert_eq!(
            top.function.end,
            Position {
                line: 11,
                character: 1
            }
        );
    }

    #[test]
    fn the_values_at_a_place_are_those_of_the_function_whose_annotations_or_name_hold_it() {
        let (root, mut index) = one("class Steps {\n    \
             @Step(\"Remember the word <word>\", \"Note the word <word>\")\n    \
             fun rememberTheWord(word: String) {\n        words += word\n    }\n\n    \
             @Suppress(\"unused\")\n    @Step(\"Write <text>\")\n    fun write(text: String) {}\n}\n");
        let file = root.path().join("src/test/kotlin/example/Steps.kt");
        let mut at = |line, character| index.values_at(&file, Position { line, character });
        let both = ["Remember the word {}", "Note the word {}"];
        // The annotation, the start and the end of the name.
        assert_eq!(at(5, 4), both);
        assert_eq!(at(6, 8), both);
        assert_eq!(at(6, 23), both);
        // A parameter, the body, and between the functions.
        assert!(at(6, 24).is_empty());
        assert!(at(7, 8).is_empty());
        assert!(at(9, 0).is_empty());
        // Another annotation above the step's, and `fun`, count too.
        assert_eq!(at(10, 4), ["Write {}"]);
        assert_eq!(at(12, 4), ["Write {}"]);
        assert_eq!(at(12, 10), ["Write {}"]);
        // A file with no step.
        let other = root.path().join("src/test/kotlin/example/Other.kt");
        let place = Position {
            line: 5,
            character: 4,
        };
        assert!(index.values_at(&other, place).is_empty());
    }

    #[test]
    fn top_level_functions_with_code_after_them() {
        let steps = "@Step(\"A literal\")\nfun a() {}\n\n\
             @Step(\"\"\"A raw string\"\"\")\nfun b() {}\n\n\
             @Step(\"First\", \"Second\")\nfun c() {}\n\n\
             @Step(value = [\"Third\", \"Fourth\"])\nfun d() {}\n\n\
             @Step(\"Joined with \" + TEXT)\nfun e() {}\n\n\
             @Step(TEXT)\nfun f() {}\n\n\
             @Step(\"$TEXT in a template\")\nfun g() {}\n\n\
             @com.thoughtworks.gauge.Step(\"Full name\")\nfun h() {}\n\n\
             @GaugeStep(\"Import alias\")\nfun i() {}\n\n\
             @[Step(\"In brackets\")]\nfun j() {}\n\n\
             @Suppress(\"unused\")\n@Step(\"After another annotation\")\ninternal fun k() {}\n\n";
        let read = [
            "A literal",
            "A raw string",
            "After another annotation",
            "Constant",
            "Constant in a template",
            "First",
            "Fourth",
            "Full name",
            "Import alias",
            "In brackets",
            "Joined with Constant",
            "Second",
            "Third",
        ];
        for after in [
            "",
            "@Step(\"Last\")\nfun last() {}\n",
            "fun plain() {}\n",
            "class After\n",
            "const val AFTER = \"After\"\n",
            "// the end\n",
        ] {
            let (_root, mut index) = index(&[(
                "src/test/kotlin/a/A.kt",
                &format!(
                    "package a\n\nimport com.thoughtworks.gauge.Step\n\
                     import com.thoughtworks.gauge.Step as GaugeStep\n\n\
                     const val TEXT = \"Constant\"\n\n{steps}{after}"
                ),
            )]);
            let mut expected = read.to_vec();
            if after.contains("Last") {
                expected.push("Last");
                expected.sort();
            }
            assert_eq!(
                texts(&mut index),
                expected,
                "with {after:?} after the steps"
            );
            assert!(
                messages(&mut index).is_empty(),
                "with {after:?} after the steps"
            );
            let first = index.steps().named("A literal").next().unwrap().function;
            assert_eq!(
                (first.start, first.end),
                (
                    Position {
                        line: 7,
                        character: 0
                    },
                    Position {
                        line: 8,
                        character: 10
                    }
                ),
                "with {after:?} after the steps"
            );
        }
    }

    #[test]
    fn top_level_annotations_on_their_function_s_line_or_apart_from_it() {
        let (_root, mut index) = one("@Step(\"One line\") fun oneLine() {}\n\n\
             @Step(\"Comment between\")\n// a comment\nfun commented() {}\n\n\
             @Step(\"Blank line between\")\n\nfun spaced() {}\n\nclass After\n");
        assert_eq!(
            texts(&mut index),
            ["Blank line between", "Comment between", "One line"]
        );
    }

    #[test]
    fn a_template_expression_may_span_lines() {
        let (_root, mut index) = one(
            "const val TEXT = \"text\"\n\nclass Steps {\n    @Step(\"A ${\n        TEXT\n    } over lines\")\n    \
             fun a() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["A text over lines"]);
        assert!(messages(&mut index).is_empty());
    }

    #[test]
    fn a_missing_closing_brace_keeps_the_later_functions() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"Before\")\n    fun a() {\n        println()\n\n    \
             @Step(\"After\")\n    fun b() {}\n\n    @Step(\"Last\")\n    fun c() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["After", "Before", "Last"]);
    }

    #[test]
    fn auto_closed_brackets_keep_the_other_functions() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"Before\")\n    fun a() {}\n\n    @Step()\n    fun b() {}\n\n    \
             @Step(\"\")\n    fun c() {}\n\n    @Step(\"After\")\n    fun d() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["", "After", "Before"]);
        assert_eq!(
            messages(&mut index),
            [
                "This step text cannot be read: the annotation gives no text. Steps that use it \
                 will be shown as undefined."
            ]
        );
    }

    fn warnings(index: &mut Index) -> Vec<(Range, String)> {
        index
            .steps()
            .problems
            .values()
            .flatten()
            .map(|warning| (warning.range, warning.message.clone()))
            .collect()
    }

    /// The first line of the annotation `    @Step("` on line 5.
    const HALF_TYPED: Range = Range {
        start: Position {
            line: 5,
            character: 4,
        },
        end: Position {
            line: 5,
            character: 11,
        },
    };

    #[test]
    fn a_string_not_closed_on_its_line_is_not_read_and_marked_on_that_line() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"\n    fun a() {}\n\n    @Step(\"After\")\n    fun b() {}\n}\n",
        );
        assert!(texts(&mut index).is_empty());
        assert_eq!(
            warnings(&mut index),
            [(
                HALF_TYPED,
                "This step text cannot be read: its string is not closed on its line. Steps \
                 that use it will be shown as undefined."
                    .to_string()
            )]
        );
    }

    #[test]
    fn a_half_typed_text_is_quoted_and_marked_on_its_first_line_only() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"\n    fun a() {}\n\n    @Step(\"\"\"Raw\"\"\")\n    fun b() {}\n\n    \
             @Step(\"Joined \" + \"text\")\n    fun c() {}\n}\n",
        );
        assert_eq!(
            warnings(&mut index),
            [(
                HALF_TYPED,
                "This step text cannot be read: \"… is not a text it reads. Steps that use it \
                 will be shown as undefined."
                    .to_string()
            )]
        );
    }

    #[test]
    fn a_text_that_cannot_be_read_gets_a_warning_on_its_annotation() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(JavaTexts.FROM_JAVA)\n    fun a() {}\n\n    \
             @Step(\"Number \" + 1)\n    fun b() {}\n\n    @Step(\"Kept\", text())\n    fun c() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["Kept"]);
        let warnings: Vec<(usize, String)> = index
            .steps()
            .problems
            .values()
            .flatten()
            .map(|warning| (warning.range.start.line, warning.message.clone()))
            .collect();
        assert_eq!(
            warnings,
            [
                (
                    5,
                    "This step text cannot be read: JavaTexts.FROM_JAVA is not a const val of \
                     this project's Kotlin files. Steps that use it will be shown as undefined."
                        .to_string()
                ),
                (
                    8,
                    "This step text cannot be read: 1 is not a text it reads. Steps that use it \
                     will be shown as undefined."
                        .to_string()
                ),
                (
                    11,
                    "This step text cannot be read: text() is not a text it reads. Steps that \
                     use it will be shown as undefined."
                        .to_string()
                ),
            ]
        );
        let range = index.steps().problems.values().next().unwrap()[0].range;
        assert_eq!(
            range.start,
            Position {
                line: 5,
                character: 4
            }
        );
        assert_eq!(
            range.end,
            Position {
                line: 5,
                character: 30
            }
        );
    }

    #[test]
    fn a_constant_defined_through_itself_is_not_read() {
        let (_root, mut index) = one(
            "const val A = B\nconst val B = A\nclass Steps {\n    @Step(A)\n    fun a() {}\n}\n",
        );
        assert!(texts(&mut index).is_empty());
        assert_eq!(
            messages(&mut index),
            [
                "This step text cannot be read: A is defined through itself. Steps that use it \
              will be shown as undefined."
            ]
        );
    }

    #[test]
    fn a_text_in_another_unicode_form_is_another_text() {
        // The katakana "ji" composed in Kotlin, decomposed (with the
        // combining voiced sound mark) in a spec. They look alike, but Gauge
        // does not take one for the other, so neither does the index.
        let (_root, mut index) = one("class Steps {\n    @Step(\"\u{30b8}\")\n    fun a() {}\n}\n");
        assert_eq!(index.steps().named("\u{30b8}").count(), 1);
        assert_eq!(index.steps().named("\u{30b7}\u{3099}").count(), 0);
    }

    #[test]
    fn positions_count_utf16_code_units() {
        let (_root, mut index) =
            one("class Steps {\n    /* \u{1f600} */ @Step(\"Emoji before\")\n    fun a() {}\n}\n");
        let entry = index.steps().entries[0].clone();
        // The emoji is two UTF-16 code units and four bytes.
        assert_eq!(
            entry.function.start,
            Position {
                line: 5,
                character: 13
            }
        );
    }

    #[test]
    fn the_step_value_names_parameters_with_braces() {
        assert_eq!(
            step_value("The word <word> has <count> vowels."),
            "The word {} has {} vowels."
        );
        assert_eq!(step_value("No <closing"), "No <closing");
        assert_eq!(step_value("A <b\nc> d"), "A <b\nc> d");
        assert_eq!(step_value("<a><b>"), "{}{}");
    }

    #[test]
    fn sources_are_kotlin_files_outside_hidden_folders_and_build_outputs() {
        let step = |text: &str| format!("{HEAD}class S {{ @Step(\"{text}\") fun a() {{}} }}\n");
        let (root, mut index) = index(&[
            ("src/test/kotlin/A.kt", &step("Test source")),
            ("src/main/kotlin/B.kt", &step("Main source")),
            (
                "module/src/test/kotlin/out/C.kt",
                &step("A package named out"),
            ),
            ("build/generated/D.kt", &step("Generated")),
            ("target/E.kt", &step("Built")),
            (".idea/F.kt", &step("Hidden")),
            ("src/test/kotlin/G.kts", &step("Script")),
        ]);
        assert_eq!(
            texts(&mut index),
            ["A package named out", "Main source", "Test source"]
        );
        let mut taken = |path: &Path| {
            index.read(path, "");
            index.has(path)
        };
        assert!(taken(&root.path().join("src/X.kt")));
        assert!(!taken(&root.path().join("build/X.kt")));
        assert!(!taken(&root.path().join("X.kts")));
        assert!(!taken(Path::new("/elsewhere/X.kt")));
    }

    #[test]
    fn the_editor_s_text_replaces_the_file_s_until_the_editor_closes_it() {
        let (root, mut index) = one("class Steps {\n    @Step(\"On disk\")\n    fun a() {}\n}\n");
        let path = root.path().join("src/test/kotlin/example/Steps.kt");
        let source = |text: &str| {
            format!("{HEAD}class Steps {{\n    @Step(\"{text}\")\n    fun a() {{}}\n}}\n")
        };
        index.changed_on_disk(&path);
        assert_eq!(texts(&mut index), ["On disk"]);
        fs::write(&path, source("Changed on disk")).unwrap();
        index.changed_on_disk(&path);
        assert_eq!(texts(&mut index), ["Changed on disk"]);
        index.read(&path, &source("Unsaved"));
        assert_eq!(texts(&mut index), ["Unsaved"]);
        fs::write(&path, source("Changed while open")).unwrap();
        index.changed_on_disk(&path);
        assert_eq!(texts(&mut index), ["Unsaved"]);
        index.close(&path);
        assert_eq!(texts(&mut index), ["Changed while open"]);
        index.read(&path, &source("Unsaved"));
        fs::remove_file(&path).unwrap();
        index.remove(&path);
        assert!(texts(&mut index).is_empty());
        assert!(!index.has(&path));
        // Made again, as by a branch switch, while the editor has it open.
        fs::write(&path, source("Made again")).unwrap();
        index.changed_on_disk(&path);
        assert_eq!(texts(&mut index), ["Made again"]);
        index.close(&path);
        fs::remove_file(&path).unwrap();
        index.changed_on_disk(&path);
        assert!(!index.has(&path));
    }

    #[test]
    fn a_source_named_through_a_link_to_the_project_is_the_same_source() {
        let (root, mut index) = one("class Steps {\n    @Step(\"On disk\")\n    fun a() {}\n}\n");
        let elsewhere = tempfile::tempdir().unwrap();
        let link = elsewhere.path().join("project");
        std::os::unix::fs::symlink(root.path(), &link).unwrap();
        let through_link = link.join("src/test/kotlin/example/Steps.kt");
        index.read(
            &through_link,
            &format!("{HEAD}class Steps {{\n    @Step(\"Unsaved\")\n    fun a() {{}}\n}}\n"),
        );
        assert_eq!(texts(&mut index), ["Unsaved"]);
        assert!(index.has(&through_link));
        assert_eq!(index.steps_in(&through_link).len(), 1);
        assert_eq!(
            index.steps().entries[0].file,
            root.path().join("src/test/kotlin/example/Steps.kt")
        );
    }

    #[test]
    fn a_half_typed_statement_keeps_the_functions_around_it() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"Kept\")\n    fun a() {\n        val x =\n    }\n\n    \
             @Step(\"Also kept\")\n    fun c() {}\n}\n",
        );
        assert_eq!(texts(&mut index), ["Also kept", "Kept"]);
    }

    #[test]
    fn a_function_being_typed_keeps_the_step_of_the_function_below_it() {
        // What Zed's buffer holds, brackets closed as typed, while a step
        // function is typed above another one. Where the function below is
        // taken into the one typed, its parameters are not known and not
        // compared.
        for (typed, marked) in [
            ("@Step(\"Typed\") fun", false),
            ("@Step(\"Typed\")\n    fun", false),
            ("@Step(\"Typed\") fun typed", false),
            ("@Step(\"Typed\") fun typed():", false),
            ("@Step(\"Typed\") fun typed(): U", false),
            ("@Step(\"Typed\") fun typed() =", false),
            ("@Step(\"Typed\") fun typed(word: S)", true),
        ] {
            for body in [
                format!(
                    "class Steps {{\n    {typed}\n\n    @Step(\"Below <count>\")\n    fun below(count: Int) {{\n        \
                     check(count > 0)\n    }}\n}}\n"
                ),
                format!(
                    "{typed}\n\n@Step(\"Below <count>\")\nfun below(count: Int) {{\n    check(count > 0)\n}}\n"
                ),
            ] {
                let (_root, mut index) = one(&body);
                assert_eq!(texts(&mut index), ["Below <count>", "Typed"], "in {body:?}");
                let expected: &[&str] = if marked {
                    &["Parameter count mismatch (found 1 expected 0) with step annotation: 'Typed'"]
                } else {
                    &[]
                };
                assert_eq!(messages(&mut index), expected, "in {body:?}");
            }
        }
    }

    /// A position as (line, character).
    type At = (usize, usize);

    /// The errors of the index: where they start and end, and their
    /// messages.
    fn errors(index: &mut Index) -> Vec<(At, At, String)> {
        index
            .steps()
            .problems
            .values()
            .flatten()
            .filter(|problem| problem.severity == Severity::Error)
            .map(|problem| {
                let Range { start, end } = problem.range;
                (
                    (start.line, start.character),
                    (end.line, end.character),
                    problem.message.clone(),
                )
            })
            .collect()
    }

    #[test]
    fn a_function_with_more_or_fewer_parameters_than_its_text_is_marked_on_its_parameter_list() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"The word <word> has <count> vowels.\")\n    fun fewer(word: String) {}\n\n    \
             @Step(\"The word <word> has <count> letters.\")\n    fun more(word: String, count: Int, extra: Int) {}\n\n    \
             @Step(\"The word <word> has <count> consonants.\")\n    fun same(word: String, count: Int) {}\n}\n",
        );
        assert_eq!(
            errors(&mut index),
            [
                (
                    (6, 13),
                    (6, 27),
                    "Parameter count mismatch (found 1 expected 2) with step annotation: 'The word \
                     <word> has <count> vowels.'"
                        .to_string()
                ),
                (
                    (9, 12),
                    (9, 50),
                    "Parameter count mismatch (found 3 expected 2) with step annotation: 'The word \
                     <word> has <count> letters.'"
                        .to_string()
                ),
            ]
        );
        // The steps stay known.
        assert_eq!(texts(&mut index).len(), 3);
    }

    #[test]
    fn a_function_with_aliases_is_marked_once_for_each_text_it_does_not_match() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"Remember the word <word>\", \"Note the word\")\n    \
             fun one(word: String) {}\n\n    @Step(value = [\"Spell <word>\", \"Spell <word> twice\", \
             \"Say <word> <times> times\"])\n    fun two() {}\n}\n",
        );
        assert_eq!(
            errors(&mut index),
            [
                (
                    (6, 11),
                    (6, 25),
                    "Parameter count mismatch (found 1 expected 0) with step annotation: 'Note the \
                     word'"
                        .to_string()
                ),
                (
                    (9, 11),
                    (9, 13),
                    "Parameter count mismatch (found 0 expected 1) with step annotation: 'Spell \
                     <word>'"
                        .to_string()
                ),
                (
                    (9, 11),
                    (9, 13),
                    "Parameter count mismatch (found 0 expected 1) with step annotation: 'Spell \
                     <word> twice'"
                        .to_string()
                ),
                (
                    (9, 11),
                    (9, 13),
                    "Parameter count mismatch (found 0 expected 2) with step annotation: 'Say \
                     <word> <times> times'"
                        .to_string()
                ),
            ]
        );
    }

    #[test]
    fn parameters_are_counted_as_the_runner_passes_them() {
        let (_root, mut index) = index(&[
            (
                "src/test/kotlin/example/Texts.kt",
                "package example\n\nconst val COUNTED = \"Counted <a> and <b>\"\n",
            ),
            (
                "src/test/kotlin/example/Steps.kt",
                &format!(
                    "{HEAD}class Steps {{\n    \
                     @Step(\"Defaults <a> <b>\")\n    fun defaults(a: String = \"x\", b: Int = 1) {{}}\n\n    \
                     @Step(\"Many <words>\")\n    fun many(vararg words: String) {{}}\n\n    \
                     @Step(\"Trailing <a> <b>\")\n    fun trailing(\n        a: String,\n        b: Int,\n    ) {{}}\n\n    \
                     @Step(\"Annotated <a>\")\n    fun annotated(@Suppress(\"UNUSED\") a: String) {{}}\n\n    \
                     @Step(\"A lambda <a>\")\n    fun lambda(a: (String, Int) -> Unit) {{}}\n\n    \
                     @Step(\"No parameter\")\n    fun none() {{}}\n\n    \
                     @Step(\"A table <table>\")\n    fun table(table: Table) {{}}\n\n    \
                     @Step(COUNTED)\n    fun counted(a: String, b: String) {{}}\n\n    \
                     @Step(\"Braces {{}} are text, <a> is not\")\n    fun braces(a: String) {{}}\n\n    \
                     @Step(\"A <lone bracket and <a>\")\n    fun lone(a: String) {{}}\n}}\n"
                ),
            ),
        ]);
        assert_eq!(texts(&mut index).len(), 10);
        assert_eq!(errors(&mut index), []);
    }

    #[test]
    fn parameters_that_are_not_known_are_not_compared() {
        let (_root, mut index) = one(
            "class Steps {\n    @Step(\"A receiver <a>\")\n    fun String.receiver() {}\n\n    \
             @Step(\"Being typed <a> <b>\")\n    fun typed(a: String, b) {}\n\n    \
             @Step(JavaTexts.FROM_JAVA, \"Read <a>\")\n    fun unread(a: String) {}\n}\n",
        );
        assert_eq!(texts(&mut index).len(), 3);
        assert_eq!(errors(&mut index), []);
        assert_eq!(
            messages(&mut index),
            [
                "This step text cannot be read: JavaTexts.FROM_JAVA is not a const val of this \
              project's Kotlin files. Steps that use it will be shown as undefined."
            ]
        );
    }

    #[test]
    fn a_fixed_function_is_no_longer_marked() {
        let (root, mut index) = one(
            "class Steps {\n    @Step(\"The word <word> has <count> vowels.\")\n    fun a(word: String) {}\n}\n",
        );
        assert_eq!(errors(&mut index).len(), 1);
        let path = root.path().join("src/test/kotlin/example/Steps.kt");
        index.read(
            &path,
            &format!(
                "{HEAD}class Steps {{\n    @Step(\"The word <word> has <count> vowels.\")\n    \
                 fun a(word: String, count: Int) {{}}\n}}\n"
            ),
        );
        assert_eq!(errors(&mut index), []);
        assert!(index.steps().problems.is_empty());
    }
}
