//! The `runner` command as Gauge's daemon runs it: started with the
//! project's folder in GAUGE_PROJECT_ROOT, it says its port and answers
//! over gRPC.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[allow(dead_code, clippy::all, clippy::pedantic)]
mod gauge_messages {
    tonic::include_proto!("gauge.messages");
}

use gauge_messages::cache_file_request::FileStatus;
use gauge_messages::runner_client::RunnerClient;
use gauge_messages::step_validate_response::ErrorType;
use gauge_messages::{
    CacheFileRequest, Empty, KillProcessRequest, ParameterPosition, ProtoStepValue,
    RefactorRequest, RefactorResponse, StepNameRequest, StepNamesRequest, StepPositionsRequest,
    StepValidateRequest, StubImplementationCodeRequest,
};
use tonic::transport::Channel;

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

const STEPS: &str = "package example\n\nimport com.thoughtworks.gauge.Step\n\n\
                     const val GREETING = \"Greet\"\n\nclass Steps {\n    \
                     @Step(\"$GREETING <name>\", \"Hello <name>\")\n    fun greet(name: String) {\n    }\n\n    \
                     @Step(\"Twice\")\n    fun once() {\n    }\n\n    @Step(\"Twice\")\n    fun again() {\n    }\n}\n";

fn project(dir: &Path) -> PathBuf {
    let project = dir.join("project");
    fs::create_dir_all(project.join("src/test/kotlin/example")).unwrap();
    fs::write(project.join("src/test/kotlin/example/Steps.kt"), STEPS).unwrap();
    project
}

/// Starts `command`, which runs the runner, and reads the port it says.
fn start(command: &mut Command, project: &Path) -> (Child, u16) {
    let mut child = command
        .env("GAUGE_PROJECT_ROOT", project)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let port = line
        .trim()
        .strip_prefix("Listening on port:")
        .unwrap_or_else(|| panic!("not a port: {line:?}"))
        .parse()
        .unwrap();
    (child, port)
}

async fn connect(port: u16) -> RunnerClient<Channel> {
    RunnerClient::connect(format!("http://127.0.0.1:{port}"))
        .await
        .unwrap()
}

fn validate(text: &str) -> StepValidateRequest {
    StepValidateRequest {
        step_text: text.into(),
        number_of_parameters: 0,
        step_value: Some(ProtoStepValue {
            step_value: text.into(),
            parameterized_step_value: text.into(),
            parameters: Vec::new(),
        }),
    }
}

fn exits_within(child: &mut Child, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[tokio::test]
async fn answers_the_daemon_s_questions_from_the_kotlin_sources() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path());
    let file = project.join("src/test/kotlin/example/Steps.kt");
    let (mut child, port) = start(Command::new(HELPER).arg("runner"), &project);
    let mut runner = connect(port).await;

    let found = runner
        .validate_step(validate("Greet {}"))
        .await
        .unwrap()
        .into_inner();
    assert!(found.is_valid);
    let missing = runner
        .validate_step(validate("Nobody"))
        .await
        .unwrap()
        .into_inner();
    assert!(!missing.is_valid);
    assert_eq!(
        missing.error_type,
        i32::from(ErrorType::StepImplementationNotFound)
    );
    assert!(
        missing.suggestion.contains("fun nobody()"),
        "{}",
        missing.suggestion
    );
    let twice = runner
        .validate_step(validate("Twice"))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        twice.error_type,
        i32::from(ErrorType::DuplicateStepImplementation)
    );

    let mut names = runner
        .get_step_names(StepNamesRequest {})
        .await
        .unwrap()
        .into_inner()
        .steps;
    names.sort();
    assert_eq!(names, ["Greet <name>", "Hello <name>", "Twice", "Twice"]);

    let name = runner
        .get_step_name(StepNameRequest {
            step_value: "Hello {}".into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert!(name.is_step_present && name.has_alias);
    assert_eq!(name.step_name, ["Greet <name>", "Hello <name>"]);
    assert_eq!(Path::new(&name.file_name), file);
    let span = name.span.unwrap();
    assert_eq!(
        (span.start, span.start_char, span.end, span.end_char),
        (8, 4, 10, 5)
    );

    let positions = runner
        .get_step_positions(StepPositionsRequest {
            file_path: file.to_string_lossy().into(),
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(positions.step_positions.len(), 4);

    let files = runner
        .get_implementation_files(Empty {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(files.implementation_file_paths, [file.to_string_lossy()]);
    let patterns = runner
        .get_glob_patterns(Empty {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        patterns.glob_patterns,
        [project.join("**/*.kt").to_string_lossy()]
    );

    // The editor's unsaved text, then the file on disk again once closed.
    let unsaved = STEPS.replace(
        "@Step(\"Twice\")\n    fun again",
        "@Step(\"Unsaved\")\n    fun again",
    );
    runner
        .cache_file(CacheFileRequest {
            content: unsaved,
            file_path: file.to_string_lossy().into(),
            is_closed: false,
            status: FileStatus::Changed.into(),
        })
        .await
        .unwrap();
    assert!(
        runner
            .validate_step(validate("Unsaved"))
            .await
            .unwrap()
            .into_inner()
            .is_valid
    );
    assert!(
        runner
            .validate_step(validate("Twice"))
            .await
            .unwrap()
            .into_inner()
            .is_valid
    );
    runner
        .cache_file(CacheFileRequest {
            content: String::new(),
            file_path: file.to_string_lossy().into(),
            is_closed: false,
            status: FileStatus::Closed.into(),
        })
        .await
        .unwrap();
    assert!(
        !runner
            .validate_step(validate("Unsaved"))
            .await
            .unwrap()
            .into_inner()
            .is_valid
    );

    runner.kill(KillProcessRequest {}).await.unwrap();
    assert!(exits_within(&mut child, Duration::from_secs(5)));
}

/// The daemon asks the runner to write the function it suggested for a
/// step into a source the user chose, or into a new one: the runner gives
/// the edit, computed from the source as the editor has it, and writes
/// nothing itself.
#[tokio::test]
async fn writes_a_suggested_function_into_a_source_or_a_new_one() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path());
    let file = project.join("src/test/kotlin/example/Steps.kt");
    // A source with no step is not offered.
    fs::write(
        project.join("src/test/kotlin/example/Texts.kt"),
        "package example\n\nobject Texts\n",
    )
    .unwrap();
    // A source whose step text cannot be read is offered.
    let unread = project.join("src/test/kotlin/example/Unread.kt");
    let unread_text = "package example\n\nimport com.thoughtworks.gauge.Step\n\nclass Unread {\n    \
                       @Step(JavaTexts.FROM_JAVA)\n    fun fromJava() {\n    }\n}\n";
    fs::write(&unread, unread_text).unwrap();
    let (mut child, port) = start(Command::new(HELPER).arg("runner"), &project);
    let mut runner = connect(port).await;

    let files = runner
        .get_implementation_files(Empty {})
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        files.implementation_file_paths,
        [file.to_string_lossy(), unread.to_string_lossy()]
    );
    // A function goes after its step function there too.
    let diff = runner
        .implement_stub(StubImplementationCodeRequest {
            implementation_file_path: unread.to_string_lossy().into(),
            codes: vec!["\n\t@Step(\"Go\")\n\tfun go() {\n\t}".into()],
        })
        .await
        .unwrap()
        .into_inner();
    let span = diff.text_diffs[0].span.unwrap();
    assert_eq!((span.start, span.start_char), (7, 5));

    let mut asked = validate("Pay {} now");
    asked.step_value.as_mut().unwrap().parameterized_step_value = "Pay <amount> now".into();
    asked.step_value.as_mut().unwrap().parameters = vec!["amount".into()];
    let suggested = runner
        .validate_step(asked)
        .await
        .unwrap()
        .into_inner()
        .suggestion;
    // An empty step gets a function too, as from Gauge's Java runner; the
    // helper offers no quick fix for it.
    assert!(
        runner
            .validate_step(validate(""))
            .await
            .unwrap()
            .into_inner()
            .suggestion
            .contains("@Step(\"\")")
    );

    // The editor's unsaved text: a blank line more above the last function.
    let unsaved = STEPS.replace(
        "    @Step(\"Twice\")\n    fun again",
        "\n    @Step(\"Twice\")\n    fun again",
    );
    runner
        .cache_file(cached(&file, FileStatus::Opened, &unsaved))
        .await
        .unwrap();
    let diff = runner
        .implement_stub(StubImplementationCodeRequest {
            implementation_file_path: file.to_string_lossy().into(),
            codes: vec![suggested.clone()],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(Path::new(&diff.file_path), file);
    let [text_diff] = &diff.text_diffs[..] else {
        panic!("{diff:?}")
    };
    let span = text_diff.span.unwrap();
    // After the last function, `again`, which ends on line 18 (from 0) of
    // the unsaved text, and on line 17 of the file.
    assert_eq!(
        (span.start, span.start_char, span.end, span.end_char),
        (18, 5, 18, 5)
    );
    assert_eq!(
        text_diff.content,
        "\n\n    @Step(\"Pay <amount> now\")\n    fun payNow(arg0: Any) {\n        \
         throw UnsupportedOperationException(\"Provide custom implementation\")\n    }"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), STEPS);

    // A new source beside the step functions, in their package.
    let diff = runner
        .implement_stub(StubImplementationCodeRequest {
            implementation_file_path: String::new(),
            codes: vec![suggested],
        })
        .await
        .unwrap()
        .into_inner();
    let new = project.join("src/test/kotlin/example/StepImplementation.kt");
    assert_eq!(Path::new(&diff.file_path), new);
    assert!(
        diff.text_diffs[0]
            .content
            .starts_with("package example\n\nimport com.thoughtworks.gauge.Step\n\nclass StepImplementation {\n    @Step(\"Pay <amount> now\")\n"),
        "{}",
        diff.text_diffs[0].content
    );
    assert!(!new.exists());
    // Taken names are skipped.
    fs::write(&new, "class StepImplementation\n").unwrap();
    let diff = runner
        .implement_stub(StubImplementationCodeRequest {
            implementation_file_path: String::new(),
            codes: vec!["\n\t@Step(\"Go\")\n\tfun go() {\n\t}".into()],
        })
        .await
        .unwrap()
        .into_inner();
    assert_eq!(
        Path::new(&diff.file_path),
        project.join("src/test/kotlin/example/StepImplementation1.kt")
    );
    // Something that is not a function is refused.
    assert!(
        runner
            .implement_stub(StubImplementationCodeRequest {
                implementation_file_path: file.to_string_lossy().into(),
                codes: vec!["val x = 1".into()],
            })
            .await
            .is_err()
    );

    runner.kill(KillProcessRequest {}).await.unwrap();
    assert!(exits_within(&mut child, Duration::from_secs(5)));
}

/// What the daemon tells the runner of `file`.
fn cached(file: &Path, status: FileStatus, content: &str) -> CacheFileRequest {
    CacheFileRequest {
        content: content.into(),
        file_path: file.to_string_lossy().into(),
        is_closed: false,
        status: status.into(),
    }
}

const WORDS: &str = "package example\n\nimport com.thoughtworks.gauge.Step\n\n\
                     class Words {\n    @Step(\"The word <word> has <count> vowels.\")\n    \
                     fun vowels(word: String, count: Int) {\n    }\n\n    \
                     @Step(\"Write <text>\")\n    fun write(text: String) {\n    }\n}\n";

/// A step's value as Gauge gives it: `text` with its parameters as `{}`,
/// `text` itself, and the parameters' names.
fn value_of(text: &str) -> ProtoStepValue {
    let mut value = String::new();
    let mut parameters = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('<') {
        let (name, after) = after.split_once('>').unwrap();
        value.push_str(before);
        value.push_str("{}");
        parameters.push(name.to_string());
        rest = after;
    }
    value.push_str(rest);
    ProtoStepValue {
        step_value: value,
        parameterized_step_value: text.into(),
        parameters,
    }
}

async fn rename(
    runner: &mut RunnerClient<Channel>,
    old: &str,
    new: &str,
    positions: &[(i32, i32)],
) -> RefactorResponse {
    runner
        .refactor(RefactorRequest {
            old_step_value: Some(value_of(old)),
            new_step_value: Some(value_of(new)),
            param_positions: positions
                .iter()
                .map(|&(old_position, new_position)| ParameterPosition {
                    old_position,
                    new_position,
                })
                .collect(),
            save_changes: false,
        })
        .await
        .unwrap()
        .into_inner()
}

#[tokio::test]
async fn renames_a_step_in_the_kotlin_function_that_implements_it() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path());
    let words = project.join("src/test/kotlin/example/Words.kt");
    fs::write(&words, WORDS).unwrap();
    let (mut child, port) = start(Command::new(HELPER).arg("runner"), &project);
    let mut runner = connect(port).await;

    let renamed = rename(
        &mut runner,
        "The word <word> has <count> vowels.",
        "<count> vowels are in the word <word>.",
        &[(1, 0), (0, 1)],
    )
    .await;
    assert!(renamed.success, "{}", renamed.error);
    assert_eq!(renamed.files_changed, [words.to_string_lossy()]);
    let changes = &renamed.file_changes[0];
    assert_eq!(changes.file_name, words.to_string_lossy());
    // Lines from 1, as Gauge's runners give them; characters in UTF-16 code
    // units, which Gauge passes on to the editor.
    let diffs: Vec<_> = changes
        .diffs
        .iter()
        .map(|diff| {
            let span = diff.span.unwrap();
            (
                span.start,
                span.start_char,
                span.end,
                span.end_char,
                diff.content.as_str(),
            )
        })
        .collect();
    assert_eq!(
        diffs,
        [
            (6, 10, 6, 47, "\"<count> vowels are in the word <word>.\""),
            (7, 15, 7, 27, "count: Int"),
            (7, 29, 7, 39, "word: String"),
        ]
    );
    // Nothing is written: the editor applies the edits.
    assert_eq!(fs::read_to_string(&words).unwrap(), WORDS);

    let refused = |response: &RefactorResponse| {
        assert!(!response.success);
        assert!(response.file_changes.is_empty());
        response.error.clone()
    };
    let taken = rename(
        &mut runner,
        "The word <word> has <count> vowels.",
        "Write <text>",
        &[(0, 0)],
    )
    .await;
    assert_eq!(
        refused(&taken),
        "\"Write <text>\" is already implemented at src/test/kotlin/example/Words.kt:10, so the \
         step is not renamed to it"
    );
    let twice = rename(&mut runner, "Twice", "Once", &[]).await;
    assert_eq!(
        refused(&twice),
        "the step is implemented more than once (src/test/kotlin/example/Steps.kt:12, \
         src/test/kotlin/example/Steps.kt:16), so it is not renamed"
    );
    let aliases = rename(&mut runner, "Hello <name>", "Hi <name>", &[(0, 0)]).await;
    assert_eq!(
        refused(&aliases),
        "the step's function at src/test/kotlin/example/Steps.kt:8 has several texts, and a \
         step with aliases is not renamed"
    );
    let missing = rename(&mut runner, "Nobody", "Somebody", &[]).await;
    assert_eq!(
        refused(&missing),
        "no Kotlin function of the project implements this step"
    );
    let _ = runner.kill(KillProcessRequest {}).await;
    child.wait().unwrap();
}

/// Whether the runner knows the step `text`.
async fn knows(runner: &mut RunnerClient<Channel>, text: &str) -> bool {
    runner
        .validate_step(validate(text))
        .await
        .unwrap()
        .into_inner()
        .is_valid
}

/// The daemon reports a Kotlin file changed on disk, by a pull, a branch
/// switch or another editor, as CREATED, as it reports one made.
#[tokio::test]
async fn a_file_changed_on_disk_is_read_again_unless_the_editor_has_it_open() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path());
    let file = project.join("src/test/kotlin/example/Steps.kt");
    let source = |texts: &[&str]| {
        let functions: String = texts
            .iter()
            .enumerate()
            .map(|(n, text)| format!("    @Step(\"{text}\")\n    fun step{n}() {{\n    }}\n"))
            .collect();
        format!(
            "package example\n\nimport com.thoughtworks.gauge.Step\n\nclass Steps {{\n{functions}}}\n"
        )
    };
    fs::write(&file, source(&["Before"])).unwrap();
    let (mut child, port) = start(Command::new(HELPER).arg("runner"), &project);
    let mut runner = connect(port).await;
    assert!(knows(&mut runner, "Before").await);

    // A step added on disk.
    fs::write(&file, source(&["Before", "Added"])).unwrap();
    runner
        .cache_file(cached(&file, FileStatus::Created, ""))
        .await
        .unwrap();
    assert!(knows(&mut runner, "Added").await);
    // A step deleted on disk.
    fs::write(&file, source(&["Added"])).unwrap();
    runner
        .cache_file(cached(&file, FileStatus::Created, ""))
        .await
        .unwrap();
    assert!(!knows(&mut runner, "Before").await);
    assert!(knows(&mut runner, "Added").await);

    // The editor's unsaved text stands while the file changes on disk.
    runner
        .cache_file(cached(&file, FileStatus::Opened, &source(&["Unsaved"])))
        .await
        .unwrap();
    fs::write(&file, source(&["Changed while open"])).unwrap();
    runner
        .cache_file(cached(&file, FileStatus::Created, ""))
        .await
        .unwrap();
    assert!(knows(&mut runner, "Unsaved").await);
    assert!(!knows(&mut runner, "Changed while open").await);
    // Closed, the file on disk is read, and is read again when it changes.
    runner
        .cache_file(cached(&file, FileStatus::Closed, ""))
        .await
        .unwrap();
    assert!(knows(&mut runner, "Changed while open").await);
    fs::write(&file, source(&["Changed after closing"])).unwrap();
    runner
        .cache_file(cached(&file, FileStatus::Created, ""))
        .await
        .unwrap();
    assert!(knows(&mut runner, "Changed after closing").await);

    // Deleted and made again while open, as by a branch switch: the file
    // made is read.
    runner
        .cache_file(cached(&file, FileStatus::Opened, &source(&["Unsaved"])))
        .await
        .unwrap();
    fs::remove_file(&file).unwrap();
    runner
        .cache_file(cached(&file, FileStatus::Deleted, ""))
        .await
        .unwrap();
    assert!(!knows(&mut runner, "Unsaved").await);
    fs::write(&file, source(&["Made again"])).unwrap();
    runner
        .cache_file(cached(&file, FileStatus::Created, ""))
        .await
        .unwrap();
    assert!(knows(&mut runner, "Made again").await);

    runner.kill(KillProcessRequest {}).await.unwrap();
    assert!(exits_within(&mut child, Duration::from_secs(5)));
}

#[test]
fn exits_when_the_process_that_started_it_is_gone() {
    let dir = tempfile::tempdir().unwrap();
    let project = project(dir.path());
    // A shell that waits for the runner, standing in for the daemon.
    let (mut shell, _) = start(
        Command::new("/bin/sh").args(["-c", "\"$0\" runner; :", HELPER]),
        &project,
    );
    let children = Command::new("pgrep")
        .args(["-P", &shell.id().to_string()])
        .output()
        .unwrap();
    let runner = String::from_utf8(children.stdout)
        .unwrap()
        .trim()
        .to_string();
    assert!(!runner.is_empty());
    shell.kill().unwrap();
    shell.wait().unwrap();
    let running = || {
        Command::new("kill")
            .args(["-0", &runner])
            .status()
            .unwrap()
            .success()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!running(), "the runner {runner} still runs");
}
