//! The `lsp` command and the steps of the project's libraries: with a
//! stand-in `gauge` that keeps what it receives, and a stand-in `mvn` that
//! prints the classpath named in the project's file `classpath`.

#[path = "support/jars.rs"]
mod jars;

#[allow(dead_code, clippy::all, clippy::pedantic)]
mod gauge_messages {
    tonic::include_proto!("gauge.messages");
}

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use gauge_messages::runner_client::RunnerClient;
use gauge_messages::{
    KillProcessRequest, ProtoStepValue, RefactorRequest, StepNameRequest, StepNamesRequest,
    StepPositionsRequest, StepValidateRequest,
};
use serde_json::{Value, json};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// `gauge`, standing in: it tells its version, answers initialize and
/// shutdown, lists no concept files (once the file `hold-listing` is gone),
/// renames nothing (once the file `hold-rename` is gone), validates on each
/// notice of a document at once, publishing the diagnostics of a
/// specification, answers a definition with the file `definition`, keeps
/// every
/// message it gets in `received`, and exits at the end of its input.
const GAUGE: &str = r#"#!/bin/sh
if [ "$1" = --version ]; then
  printf '{"version":"1.6.38","commitHash":"","plugins":[]}'
  exit 0
fi
answer() {
  printf 'Content-Length: %s\r\n\r\n%s' "$(printf '%s' "$1" | wc -c | tr -d ' ')" "$1"
}
length=0
while IFS= read -r line; do
  line=$(printf '%s' "$line" | tr -d '\r')
  case "$line" in
    Content-Length:*) length=${line#Content-Length: } ;;
    "")
      body=$(dd bs=1 count="$length" 2>/dev/null)
      printf '%s\n' "$body" >> received
      id=$(printf '%s' "$body" | sed -n -E 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
      case "$body" in
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{}}}" ;;
        *'"method":"shutdown"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":null}" ;;
        *'"method":"gauge/getImplFiles"'*)
          while [ -e hold-listing ]; do sleep 0.1; done
          answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[]}" ;;
        *'"method":"textDocument/rename"'*)
          while [ -e hold-rename ]; do sleep 0.1; done
          answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"changes\":{}}}" ;;
        *'"method":"initialized"'*|*'"method":"textDocument/did'*|*'"method":"workspace/didChangeWatchedFiles"'*)
          answer '{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///x/a.spec","diagnostics":[]}}' ;;
        *'"method":"textDocument/definition"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$(cat definition)}" ;;
      esac ;;
  esac
done
"#;

/// `mvn`, standing in: it notes each run in `mvn-runs`; with a file
/// `broken` it fails as Maven does on a build file it cannot read, else it
/// prints a warning and the file `classpath`.
const MVN: &str = r#"#!/bin/sh
echo "$*" >> mvn-runs
if [ -e broken ]; then
  echo "[ERROR] [ERROR] Some problems were encountered while processing the POMs:"
  echo "[FATAL] Non-parseable POM $PWD/pom.xml: expected > to finish end tag"
  echo "[ERROR] "
  exit 1
fi
echo "SLF4J: Defaulting to no-operation (NOP) logger implementation"
cat classpath
"#;

struct Project {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl Project {
    /// A Maven project whose classpath is `classpath`, the path of each
    /// entry under the test's folder.
    fn new(classpath: &[&str]) -> Project {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project");
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
        fs::write(path.join("pom.xml"), "<project/>\n").unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        for (name, script) in [("gauge", GAUGE), ("mvn", MVN)] {
            fs::write(bin.join(name), script).unwrap();
            fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let project = Project { dir, path };
        project.set_classpath(classpath);
        project
    }

    fn set_classpath(&self, classpath: &[&str]) {
        let entries: Vec<String> = classpath
            .iter()
            .map(|entry| self.dir.path().join(entry).display().to_string())
            .collect();
        fs::write(self.path.join("classpath"), entries.join(":") + "\n").unwrap();
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn cache(&self) -> PathBuf {
        self.dir.path().join("cache")
    }

    /// The file the helper keeps the project's library steps in.
    fn kept(&self) -> Option<PathBuf> {
        fs::read_dir(self.cache().join("gauge-kotlin-helper/classpaths"))
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })
    }

    /// The texts of the library steps kept.
    fn kept_texts(&self) -> Vec<String> {
        let Some(kept) = self.kept() else {
            return Vec::new();
        };
        let kept: Value = serde_json::from_slice(&fs::read(kept).unwrap()).unwrap();
        let mut texts: Vec<String> = kept["entries"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|entry| entry["methods"].as_array().unwrap().clone())
            .flat_map(|method| method["texts"].as_array().unwrap().clone())
            .map(|text| text.as_str().unwrap().to_string())
            .collect();
        texts.sort();
        texts
    }

    fn mvn_runs(&self) -> usize {
        fs::read_to_string(self.path.join("mvn-runs")).map_or(0, |runs| runs.lines().count())
    }

    fn received(&self) -> String {
        fs::read_to_string(self.path.join("received")).unwrap_or_default()
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path.join("logs/gauge-kotlin-helper.log")).unwrap_or_default()
    }

    /// How many times the daemon was told that the library steps changed.
    fn told_changed(&self) -> usize {
        self.received()
            .lines()
            .filter(|line| line.contains("workspace/didChangeWatchedFiles"))
            .count()
    }
}

struct Helper {
    child: Child,
    input: ChildStdin,
    messages: Receiver<Value>,
}

impl Helper {
    /// Starts the helper in the project, as Zed does, and initializes it.
    fn start(project: &Project) -> Helper {
        let mut child = Command::new(HELPER)
            .arg("lsp")
            .current_dir(&project.path)
            .env("PWD", &project.path)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", project.at("bin").display()),
            )
            .env("HOME", project.dir.path())
            .env("XDG_CACHE_HOME", project.cache())
            .env_remove("GAUGE_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            while let Some(message) = read(&mut output) {
                if sender.send(message).is_err() {
                    return;
                }
            }
        });
        let mut helper = Helper {
            child,
            input,
            messages,
        };
        helper.send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}));
        helper.wait_for(|message| message["id"] == 1);
        helper.send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
        helper
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.input.flush().unwrap();
    }

    /// The first message from the helper for which `wanted` holds, within
    /// ten seconds.
    fn wait_for(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .messages
                .recv_timeout(left)
                .expect("the helper said nothing such in time");
            if wanted(&message) {
                return message;
            }
        }
    }

    fn leave(mut self) {
        drop(self.input);
        self.child.wait().unwrap();
    }
}

fn read(output: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if output.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    output.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// Waits up to ten seconds for `done`.
fn eventually(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

/// A step library's JAR at `path`, with a class of steps for each of
/// `texts`, one method each.
fn library(path: &Path, texts: &[&str]) {
    let methods: Vec<(String, Vec<&str>)> = texts
        .iter()
        .enumerate()
        .map(|(i, text)| (format!("step{i}"), vec![*text]))
        .collect();
    let methods: Vec<(&str, &[&str], u16)> = methods
        .iter()
        .enumerate()
        .map(|(i, (name, texts))| (name.as_str(), texts.as_slice(), 10 + i as u16))
        .collect();
    let class = jars::class("com/example/LibSteps", "LibSteps.kt", &methods);
    jars::jar(path, &[("com/example/LibSteps.class", &class)]);
}

const LIB: &str = "repo/com/example/lib/1.0/lib-1.0.jar";

#[test]
fn library_steps_are_read_away_from_the_first_answers_and_kept_for_the_next_start() {
    let project = Project::new(&["project/target/test-classes", "project/target/classes", LIB]);
    library(&project.at(LIB), &["Greet <name>", "Count <n> things"]);
    // The project's own classes are not read: the runner reads their
    // sources.
    fs::create_dir_all(project.path.join("target/classes")).unwrap();
    fs::write(
        project.path.join("target/classes/Own.class"),
        jars::class("Own", "Own.kt", &[("own", &["Own step"], 3)]),
    )
    .unwrap();

    let helper = Helper::start(&project);
    eventually("the daemon is told that the library steps changed", || {
        project.told_changed() == 1
    });
    assert_eq!(project.kept_texts(), ["Count <n> things", "Greet <name>"]);
    let kept = project.kept().unwrap();
    assert!(
        project.received().contains(&format!(
            r#""changes":[{{"type":2,"uri":"file://{}"}}]"#,
            kept.display()
        )),
        "{}",
        project.received()
    );
    let log = project.log();
    assert!(
        log.contains("classpath: `mvn -q gauge:classpath` gave 3 entries in "),
        "{log}"
    );
    assert!(
        log.contains("library steps: 2 texts in 1 of 1 JARs and class folders; 1 read in "),
        "{log}"
    );
    helper.leave();

    // Started again with nothing changed: the build tool is not asked.
    let helper = Helper::start(&project);
    eventually("the kept classpath is taken", || {
        project
            .log()
            .contains("nothing it was read from has changed, so the build tool is not asked again")
    });
    thread::sleep(Duration::from_millis(500));
    helper.leave();
    assert_eq!(project.mvn_runs(), 1);
    assert_eq!(project.told_changed(), 1);
}

#[test]
fn a_change_of_the_library_steps_waits_while_the_concept_files_are_listed_at_the_start() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>"]);
    let helper = Helper::start(&project);
    eventually("the library steps are read", || project.told_changed() == 1);
    helper.leave();

    // The library built again as the helper starts, while Gauge has not yet
    // answered the listing of the concept files that the helper asks for
    // before it passes on `initialized`: Gauge validates on the notice, and
    // walks the project as the listing does.
    fs::write(project.path.join("received"), "").unwrap();
    fs::write(project.path.join("hold-listing"), "").unwrap();
    let helper = Helper::start(&project);
    library(
        &project.at(LIB),
        &["Greet <name>", "A step the library gained"],
    );
    eventually("the library steps are read again", || {
        project.log().contains("library steps: read again ")
    });
    thread::sleep(Duration::from_millis(500));
    fs::remove_file(project.path.join("hold-listing")).unwrap();
    eventually("the daemon is told that the library steps changed", || {
        project.told_changed() == 1
    });
    helper.leave();
    let methods: Vec<String> = project
        .received()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["method"].to_string())
        .collect();
    let at = |method: &str| {
        methods
            .iter()
            .position(|seen| seen == &format!("\"{method}\""))
    };
    assert!(
        at("gauge/getImplFiles") < at("initialized")
            && at("initialized") < at("workspace/didChangeWatchedFiles"),
        "{methods:?}"
    );
}

#[test]
fn a_change_of_the_library_steps_waits_while_a_rename_is_in_flight() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>"]);
    let helper = Helper::start(&project);
    eventually("the library steps are read", || project.told_changed() == 1);
    helper.leave();
    let sent = || {
        project
            .log()
            .matches(
                r#"helper -> gauge {"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles""#,
            )
            .count()
    };
    assert_eq!(sent(), 1);

    // The library built again while Gauge renames, walking the project as
    // the validation the notice would start does.
    fs::write(project.path.join("hold-rename"), "").unwrap();
    let mut helper = Helper::start(&project);
    helper.send(
        json!({"jsonrpc": "2.0", "id": 5, "method": "textDocument/rename", "params": {
        "textDocument": {"uri": "file:///x/a.spec"},
        "position": {"line": 2, "character": 4}, "newName": "Greet"}}),
    );
    eventually("Gauge has the rename", || {
        project.received().contains("textDocument/rename")
    });
    library(
        &project.at(LIB),
        &["Greet <name>", "A step the library gained"],
    );
    eventually("the library steps are read again", || {
        project.log().contains("library steps: read again ")
    });
    thread::sleep(Duration::from_millis(500));
    assert_eq!(sent(), 1, "{}", project.log());

    fs::remove_file(project.path.join("hold-rename")).unwrap();
    helper.wait_for(|message| message["id"] == 5);
    eventually("the daemon is told that the library steps changed", || {
        project.told_changed() == 2
    });
    helper.leave();
    assert!(
        project.log().contains("a notice of the helper's was held "),
        "{}",
        project.log()
    );
}

#[test]
fn a_build_tool_that_fails_is_shown_and_asked_again_when_a_build_file_changes() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>"]);
    fs::write(project.path.join("broken"), "").unwrap();

    let mut helper = Helper::start(&project);
    let shown = helper.wait_for(|message| message["method"] == "window/showMessage");
    assert_eq!(shown["params"]["type"], 2);
    let message = shown["params"]["message"].as_str().unwrap();
    assert!(
        message.starts_with(&format!(
            "The classpath could not be read, so the steps of the project's libraries are not \
             known: `mvn -q compile gauge:classpath` exited with code 1 in {}.\n```\n\
             [ERROR] Some problems were encountered while processing the POMs:\n\
             [FATAL] Non-parseable POM ",
            project.path.display()
        )),
        "{message}"
    );
    assert!(message.ends_with("```\nIt is read again when a build file changes."));
    // Both ways of asking Maven were tried, once, and nothing is kept.
    thread::sleep(Duration::from_secs(3));
    assert_eq!(project.mvn_runs(), 2);
    assert_eq!(project.kept(), None);

    fs::remove_file(project.path.join("broken")).unwrap();
    fs::write(project.path.join("pom.xml"), "<project></project>\n").unwrap();
    eventually("the library steps are read", || project.told_changed() == 1);
    assert_eq!(project.kept_texts(), ["Greet <name>"]);
    assert!(project.log().contains("classpath: asked again: "));

    // Broken again: what was read is kept.
    fs::write(project.path.join("broken"), "").unwrap();
    fs::write(project.path.join("pom.xml"), "<project>\n").unwrap();
    helper.wait_for(|message| message["method"] == "window/showMessage");
    assert_eq!(project.kept_texts(), ["Greet <name>"]);
    helper.leave();
}

#[test]
fn a_jar_built_again_is_read_again_and_one_that_cannot_be_read_is_named() {
    let unreadable = "repo/com/example/bad/1.0/bad-1.0.jar";
    let project = Project::new(&[LIB, unreadable]);
    library(&project.at(LIB), &["Greet <name>"]);
    fs::create_dir_all(project.at(unreadable).parent().unwrap()).unwrap();
    fs::write(project.at(unreadable), "not a JAR").unwrap();

    let helper = Helper::start(&project);
    eventually("the library steps are read", || project.told_changed() == 1);
    assert_eq!(project.kept_texts(), ["Greet <name>"]);
    assert!(
        project.log().contains(&format!(
            "library steps: cannot read {}: ",
            project.at(unreadable).display()
        )),
        "{}",
        project.log()
    );

    library(
        &project.at(LIB),
        &["Greet <name>", "A step the library gained"],
    );
    eventually("the library steps are read again", || {
        project.told_changed() == 2
    });
    assert_eq!(
        project.kept_texts(),
        ["A step the library gained", "Greet <name>"]
    );
    helper.leave();
    // The JAR was read again; the build tool was not asked again.
    assert_eq!(project.mvn_runs(), 1);
}

#[test]
fn a_new_build_beside_a_jar_asks_the_build_tool_again() {
    let first = "repo/com/example/lib/1.0-SNAPSHOT/lib-1.0-20261201.120000-1.jar";
    let second = "repo/com/example/lib/1.0-SNAPSHOT/lib-1.0-20261201.130000-2.jar";
    let project = Project::new(&[first]);
    library(&project.at(first), &["Greet <name>"]);

    let helper = Helper::start(&project);
    eventually("the library steps are read", || project.told_changed() == 1);

    // A new build published beside it, which the build tool now names.
    library(
        &project.at(second),
        &["Greet <name>", "A step the library gained"],
    );
    project.set_classpath(&[second]);
    eventually("the library steps are read again", || {
        project.told_changed() == 2
    });
    assert_eq!(
        project.kept_texts(),
        ["A step the library gained", "Greet <name>"]
    );
    assert_eq!(project.mvn_runs(), 2);
    helper.leave();
}

#[test]
fn a_definition_inside_a_jar_opens_its_source_or_says_where_the_step_is() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>"]);
    let sources = project.at("repo/com/example/lib/1.0/lib-1.0-sources.jar");
    let source = "package com.example\n\nclass LibSteps\n";
    jars::jar(&sources, &[("com/example/LibSteps.kt", source.as_bytes())]);
    let mut helper = Helper::start(&project);
    let spec = format!("file://{}/specs/a.spec", project.path.display());
    let mut definition = |id: u64, place: String| {
        let range =
            json!({"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 5}});
        fs::write(
            project.path.join("definition"),
            json!({"uri": place, "range": range}).to_string(),
        )
        .unwrap();
        helper.send(
            json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/definition",
                           "params": {"textDocument": {"uri": spec},
                                      "position": {"line": 4, "character": 3}}}),
        );
        let mut told = None;
        let answer = helper
            .wait_for(|message| message["id"] == id || message["method"] == "window/showMessage");
        let answer = if answer["method"] == "window/showMessage" {
            told = Some(answer);
            helper.wait_for(|message| message["id"] == id)
        } else {
            answer
        };
        (answer["result"].clone(), told)
    };

    let (result, told) = definition(
        2,
        format!("file://{}!/com/example/LibSteps.kt", sources.display()),
    );
    assert_eq!(told, None);
    let opened = result["uri"]
        .as_str()
        .unwrap()
        .strip_prefix("file://")
        .unwrap();
    assert!(
        opened.starts_with(
            &project
                .cache()
                .join("gauge-kotlin-helper/sources")
                .display()
                .to_string()
        ),
        "{opened}"
    );
    assert_eq!(fs::read_to_string(opened).unwrap(), source);
    assert_eq!(result["range"]["start"]["line"], 2);

    let (result, told) = definition(
        3,
        format!(
            "file://{}!/com/example/LibSteps.class",
            project.at(LIB).display()
        ),
    );
    assert_eq!(result, Value::Null);
    let told = told.unwrap();
    assert_eq!(told["params"]["type"], 3);
    assert_eq!(
        told["params"]["message"],
        format!(
            "No source to open: this step is implemented in the class com.example.LibSteps of \
             {}, whose source is not in a sources JAR beside it.",
            project.at(LIB).display()
        )
    );

    // A place in the project is passed on as the daemon gives it.
    let own = format!("file://{}/src/test/kotlin/Steps.kt", project.path.display());
    let (result, told) = definition(4, own.clone());
    assert_eq!((result["uri"].as_str(), told), (Some(own.as_str()), None));
    helper.leave();
}

fn step_value(value: &str) -> ProtoStepValue {
    ProtoStepValue {
        step_value: value.into(),
        parameterized_step_value: value.into(),
        parameters: Vec::new(),
    }
}

#[tokio::test]
async fn the_runner_answers_with_the_library_steps_the_lsp_helper_read() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>", "Count <n> things"]);
    let helper = Helper::start(&project);
    eventually("the library steps are read", || project.told_changed() == 1);
    helper.leave();

    // As Gauge's daemon starts it, with the environment it was given.
    let mut runner = Command::new(HELPER)
        .arg("runner")
        .env("GAUGE_PROJECT_ROOT", &project.path)
        .env("HOME", project.dir.path())
        .env("XDG_CACHE_HOME", project.cache())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(runner.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port: u16 = line
        .trim()
        .strip_prefix("Listening on port:")
        .unwrap()
        .parse()
        .unwrap();
    let mut client = RunnerClient::connect(format!("http://127.0.0.1:{port}"))
        .await
        .unwrap();

    let valid = client
        .validate_step(StepValidateRequest {
            step_text: "Greet {}".into(),
            number_of_parameters: 1,
            step_value: Some(step_value("Greet <name>")),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(valid.is_valid);
    let names = client
        .get_step_names(StepNamesRequest {})
        .await
        .unwrap()
        .into_inner()
        .steps;
    assert_eq!(names, ["Greet <name>", "Count <n> things"]);
    let place = client
        .get_step_name(StepNameRequest {
            step_value: "Count {} things".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(place.is_step_present);
    assert!(!place.is_external);
    assert_eq!(place.step_name, ["Count <n> things"]);
    assert_eq!(
        place.file_name,
        format!("{}!/com/example/LibSteps.class", project.at(LIB).display())
    );
    assert_eq!(place.span.unwrap().start, 11);
    // The steps in that place, as Gauge asks for the lenses of a file.
    let positions = client
        .get_step_positions(StepPositionsRequest {
            file_path: place.file_name.clone(),
        })
        .await
        .unwrap()
        .into_inner()
        .step_positions;
    let positions: Vec<_> = positions
        .iter()
        .map(|position| (position.step_value.as_str(), position.span.unwrap().start))
        .collect();
    assert_eq!(positions, [("Greet {}", 10), ("Count {} things", 11)]);
    let refused = client
        .refactor(RefactorRequest {
            old_step_value: Some(ProtoStepValue {
                step_value: "Greet {}".into(),
                parameterized_step_value: "Greet <name>".into(),
                parameters: vec!["name".into()],
            }),
            new_step_value: Some(step_value("Welcome <name>")),
            param_positions: Vec::new(),
            save_changes: true,
        })
        .await
        .unwrap()
        .into_inner();
    assert!(!refused.success);
    assert_eq!(
        refused.error,
        format!(
            "this step is implemented in a library, {} (class com.example.LibSteps), and a \
             library's steps are not renamed",
            project.at(LIB).display()
        )
    );
    let _ = client.kill(KillProcessRequest {}).await;
    runner.wait().unwrap();
    assert!(
        project
            .log()
            .contains("runner: read 2 step texts of the project's libraries from "),
        "{}",
        project.log()
    );
}

#[tokio::test]
async fn a_library_built_from_the_project_s_own_sources_is_not_counted_twice() {
    // A module beside the project's, installed as a JAR: its Kotlin sources
    // are the project's too.
    let installed = "m2/com/example/shared/1.0/shared-1.0.jar";
    let project = Project::new(&[installed, LIB]);
    let class = jars::class(
        "warehouse/shared/StockKt",
        "Stock.kt",
        &[("stock", &["Stock <n>"], 4)],
    );
    jars::jar(
        &project.at(installed),
        &[("warehouse/shared/StockKt.class", &class)],
    );
    library(&project.at(LIB), &["Greet <name>"]);
    let sources = project.path.join("shared/src/main/kotlin");
    fs::create_dir_all(&sources).unwrap();
    fs::write(
        sources.join("Stock.kt"),
        "package warehouse.shared\n\nimport com.thoughtworks.gauge.Step\n\n\
         @Step(\"Stock <n>\")\nfun stock(n: Int) {\n}\n",
    )
    .unwrap();
    let helper = Helper::start(&project);
    eventually("the library steps are read", || project.told_changed() == 1);
    helper.leave();

    let mut runner = Command::new(HELPER)
        .arg("runner")
        .env("GAUGE_PROJECT_ROOT", &project.path)
        .env("HOME", project.dir.path())
        .env("XDG_CACHE_HOME", project.cache())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(runner.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line.trim().strip_prefix("Listening on port:").unwrap();
    let mut client = RunnerClient::connect(format!("http://127.0.0.1:{port}"))
        .await
        .unwrap();
    for (value, text) in [("Stock {}", "Stock <n>"), ("Greet {}", "Greet <name>")] {
        let answer = client
            .validate_step(StepValidateRequest {
                step_text: value.into(),
                number_of_parameters: 1,
                step_value: Some(step_value(text)),
            })
            .await
            .unwrap()
            .into_inner();
        assert!(answer.is_valid, "{value}: {}", answer.error_message);
    }
    let place = client
        .get_step_name(StepNameRequest {
            step_value: "Stock {}".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        Path::new(&place.file_name),
        fs::canonicalize(&sources)
            .unwrap()
            .join("Stock.kt")
            .strip_prefix(fs::canonicalize(&project.path).unwrap())
            .map(|relative| project.path.join(relative))
            .unwrap()
    );
    let _ = client.kill(KillProcessRequest {}).await;
    runner.wait().unwrap();
}

#[test]
fn what_cannot_be_kept_is_not_asked_for_again() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>"]);
    // A file where the cache folder would be.
    fs::write(project.cache(), "").unwrap();
    let helper = Helper::start(&project);
    eventually("the library steps are read", || {
        project
            .log()
            .contains("library steps: cannot keep them in ")
    });
    thread::sleep(Duration::from_secs(5));
    helper.leave();
    assert_eq!(project.mvn_runs(), 1);
}

#[test]
fn a_build_tool_still_asked_is_stopped_when_zed_leaves() {
    let project = Project::new(&[LIB]);
    library(&project.at(LIB), &["Greet <name>"]);
    // A `mvn` that takes long, and says which process it is.
    let mvn = project.at("bin/mvn");
    fs::write(&mvn, "#!/bin/sh\necho $$ > mvn-pid\nexec sleep 60\n").unwrap();
    let helper = Helper::start(&project);
    eventually("the build tool is asked", || {
        project.path.join("mvn-pid").exists()
    });
    let pid: i32 = fs::read_to_string(project.path.join("mvn-pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    helper.leave();
    // SAFETY: kill(2) with signal 0 only asks whether the process exists.
    eventually("the build tool is stopped", || unsafe {
        libc::kill(pid, 0) == -1
    });
}
