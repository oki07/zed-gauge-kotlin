//! The `lsp` command as Zed runs it, with a stand-in `gauge` on PATH that
//! sends back whatever it receives.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// A `gauge` that echoes its input and records its arguments.
fn echo_gauge(bin: &Path) {
    fs::create_dir_all(bin).unwrap();
    let gauge = bin.join("gauge");
    fs::write(&gauge, "#!/bin/sh\necho \"$@\" > args\nexec cat\n").unwrap();
    fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
}

fn frame(body: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

fn read_frame(output: &mut impl BufRead) -> String {
    let mut length = 0;
    loop {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    output.read_exact(&mut body).unwrap();
    String::from_utf8(body).unwrap()
}

/// Starts the helper in a Gauge project in `dir` whose `gauge` echoes what
/// it receives, and gives the project's folder and the helper.
fn helper_with_echo_gauge(dir: &Path) -> (PathBuf, Child) {
    let project = dir.join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    echo_gauge(&dir.join("bin"));
    let helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.join("bin").display()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    (project, helper)
}

#[test]
fn passes_messages_through_to_gauge_daemon_and_logs_them() {
    let dir = tempfile::tempdir().unwrap();
    let (project, mut helper) = helper_with_echo_gauge(dir.path());
    let request =
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":"file:///x ✓"}}"#;
    let mut input = helper.stdin.take().unwrap();
    input.write_all(&frame(request)).unwrap();
    input.flush().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    assert_eq!(read_frame(&mut output), request);

    drop(input);
    assert!(helper.wait().unwrap().success());

    assert_eq!(
        fs::read_to_string(project.join("args")).unwrap().trim(),
        "daemon --lsp"
    );
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(log.contains(&format!("zed -> gauge {request}")), "{log}");
    assert!(log.contains(&format!("gauge -> zed {request}")), "{log}");
}

#[test]
fn a_diagnostic_gauge_ends_on_line_minus_one_reaches_the_editor_ending_on_its_start_line() {
    let dir = tempfile::tempdir().unwrap();
    let (project, mut helper) = helper_with_echo_gauge(dir.path());
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
    input.write_all(&frame(initialize)).unwrap();
    assert_eq!(read_frame(&mut output), initialize);

    // As Gauge 1.6.38 publishes a table cell `<cell>` that no column names.
    let published = r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///x/specs/a.spec","diagnostics":[{"range":{"start":{"line":29,"character":0},"end":{"line":-1,"character":10000}},"severity":2,"message":"Dynamic param \u003ccell\u003e could not be resolved, Treating it as static param"}]}}"#;
    input.write_all(&frame(published)).unwrap();
    input.flush().unwrap();
    let passed: serde_json::Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
    assert_eq!(
        passed["params"]["diagnostics"][0]["range"],
        serde_json::json!({"start": {"line": 29, "character": 0}, "end": {"line": 29, "character": 10000}})
    );
    assert_eq!(passed["params"]["uri"], "file:///x/specs/a.spec");

    drop(input);
    assert!(helper.wait().unwrap().success());
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(
        log.contains(&format!("gauge -> helper {published}")),
        "{log}"
    );
    assert!(
        log.contains(
            "helper -> zed {\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\""
        ),
        "{log}"
    );
}

/// Starts the helper in `project` with `args` after `lsp` and the given
/// PATH, sends Zed's initialize, leaves once the helper has written its
/// first message, and gives what it wrote, its standard error and whether
/// it succeeded, once it has exited.
fn initialize_and_wait(project: &Path, args: &[&str], path: &str) -> (Vec<String>, String, bool) {
    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .args(args)
        .current_dir(project)
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    input
        .write_all(&frame(
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"capabilities":{}}}"#,
        ))
        .unwrap();
    input.flush().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut messages = vec![read_frame(&mut output)];
    // Zed leaves, which ends a daemon that started.
    drop(input);
    let mut rest = Vec::new();
    output.read_to_end(&mut rest).unwrap();
    let done = helper.wait_with_output().unwrap();
    let mut rest = &rest[..];
    while !rest.is_empty() {
        messages.push(read_frame(&mut rest));
    }
    (
        messages,
        String::from_utf8_lossy(&done.stderr).into_owned(),
        done.status.success(),
    )
}

fn error_message(text: &str) -> String {
    serde_json::json!({"jsonrpc": "2.0", "method": "window/showMessage",
                       "params": {"type": 1, "message": text}})
    .to_string()
}

#[test]
fn shows_the_editor_that_gauge_is_not_on_path() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let (messages, stderr, success) = initialize_and_wait(dir.path(), &[], "/usr/bin:/bin");
    let text = "Could not find executable `gauge` in `PATH`. Please make sure Gauge is \
                installed. If Gauge is installed then set the Gauge executable path in Zed's \
                settings as `lsp.gauge.settings.gauge_path`.";
    assert_eq!(messages, [error_message(text)]);
    assert!(!success);
    assert!(stderr.contains(text), "{stderr}");
    let log = fs::read_to_string(dir.path().join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(log.contains(text), "{log}");
}

#[test]
fn runs_the_gauge_the_settings_name_instead_of_the_one_on_path() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let elsewhere = dir.path().join("elsewhere");
    echo_gauge(&elsewhere);
    // The gauge on PATH would record its arguments in `args` too.
    echo_gauge(&dir.path().join("bin"));
    fs::write(
        dir.path().join("bin/gauge"),
        "#!/bin/sh\necho on-path > args\nexec cat\n",
    )
    .unwrap();

    let gauge = elsewhere.join("gauge");
    let path = format!("{}:/usr/bin:/bin", dir.path().join("bin").display());
    let (messages, _, _) =
        initialize_and_wait(&project, &["--gauge", gauge.to_str().unwrap()], &path);
    // The stand-in echoes initialize back.
    assert!(
        messages[0].contains(r#""method":"initialize""#),
        "{messages:?}"
    );
    assert_eq!(
        fs::read_to_string(project.join("args")).unwrap().trim(),
        "daemon --lsp"
    );
}

#[test]
fn shows_the_editor_the_gauge_the_settings_name_when_it_cannot_run() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    // A gauge on PATH that works is not used in its place.
    echo_gauge(&dir.path().join("bin"));
    let path = format!("{}:/usr/bin:/bin", dir.path().join("bin").display());
    let (messages, stderr, success) =
        initialize_and_wait(dir.path(), &["--gauge", "/no/such/gauge"], &path);
    let text = "Unable to start Gauge. Cannot run program `/no/such/gauge` set as \
                `lsp.gauge.settings.gauge_path` in Zed's settings: No such file or directory \
                (os error 2).";
    assert_eq!(messages, [error_message(text)]);
    assert!(!success);
    assert!(stderr.contains(text), "{stderr}");
    assert!(!dir.path().join("args").exists());
}

#[test]
fn exits_without_starting_the_daemon_when_the_editor_leaves_before_it_asked_anything() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    echo_gauge(&dir.path().join("bin"));
    let done = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.path().join("bin").display()),
        )
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!done.status.success());
    assert!(done.stdout.is_empty());
    // At most the version was asked for.
    let args = fs::read_to_string(project.join("args")).unwrap_or_default();
    assert!(!args.contains("daemon"), "{args}");
}

#[test]
fn a_gauge_that_only_prints_a_line_and_exits_with_an_error_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    // Asked for its version too, it prints the line and exits with 1.
    fs::write(bin.join("gauge"), "#!/bin/sh\necho boom\nexit 1\n").unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let (messages, _, success) = initialize_and_wait(dir.path(), &[], &path);
    assert!(!success);
    assert_eq!(messages.len(), 1, "{messages:?}");
    let shown: serde_json::Value = serde_json::from_str(&messages[0]).unwrap();
    assert_eq!(shown["method"], "window/showMessage");
    assert_eq!(shown["params"]["type"], 1);
    let text = shown["params"]["message"].as_str().unwrap();
    assert!(
        text.contains("\nGauge process exited with code 1\n```\nboom\n```\n"),
        "{text}"
    );
    assert!(!text.contains("Gauge version"), "{text}");
}

#[test]
fn the_daemon_gets_the_plugins_and_configuration_of_the_gauge_home_in_gauge_home() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let home = dir.path().join("second-home");
    for folder in ["config", "plugins/xml-report/0.5.3", "plugins/java/1.0.1"] {
        fs::create_dir_all(home.join(folder)).unwrap();
    }
    let bin = dir.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    // Asked for its version it prints nothing; as the daemon it records the
    // Gauge home it was given, then echoes its input.
    fs::write(
        bin.join("gauge"),
        "#!/bin/sh\n[ \"$1\" = daemon ] || exit 0\n\
         ls \"$GAUGE_HOME/plugins\" > plugins\n\
         readlink \"$GAUGE_HOME/config\" > config\n\
         readlink \"$GAUGE_HOME/plugins/xml-report\" > xml-report\n\
         cat \"$GAUGE_HOME\"/plugins/java/*/java.json > java.json\n\
         exec cat\n",
    )
    .unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("GAUGE_HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
    let mut input = helper.stdin.take().unwrap();
    input.write_all(&frame(request)).unwrap();
    input.flush().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    assert_eq!(read_frame(&mut output), request);
    drop(input);
    assert!(helper.wait().unwrap().success());

    let read = |name: &str| fs::read_to_string(project.join(name)).unwrap();
    assert_eq!(read("plugins"), "java\nxml-report\n");
    assert_eq!(read("config").trim(), home.join("config").to_str().unwrap());
    assert_eq!(
        read("xml-report").trim(),
        home.join("plugins/xml-report").to_str().unwrap()
    );
    // The home's own Java runner is replaced by the helper.
    let java: serde_json::Value = serde_json::from_str(&read("java.json")).unwrap();
    assert_eq!(java["run"]["darwin"], serde_json::json!([HELPER, "runner"]));
    let log = read("logs/gauge-kotlin-helper.log");
    assert!(
        log.contains(&format!(
            "links the configuration and plugins of {} ",
            home.display()
        )),
        "{log}"
    );
}

/// A `gauge` that, as Gauge does, makes its home's configuration when it is
/// missing, answers `--version`, and as the daemon records where the plugin
/// `xml-report` of its Gauge home links to, then echoes its input.
fn gauge_that_makes_its_home(gauge: &Path) {
    fs::create_dir_all(gauge.parent().unwrap()).unwrap();
    fs::write(
        gauge,
        "#!/bin/sh\nmkdir -p \"$GAUGE_HOME/config\"\n\
         [ \"$1\" = daemon ] || { echo '{\"version\":\"1.6.38\"}'; exit 0; }\n\
         readlink \"$GAUGE_HOME/plugins/xml-report\" > xml-report\n\
         exec cat\n",
    )
    .unwrap();
    fs::set_permissions(gauge, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Starts the helper in `project` with `args` after `lsp` and `env`, sends
/// Zed's initialize, reads `count` messages, leaves, and gives the messages
/// once the helper has exited.
fn initialize_with(
    project: &Path,
    args: &[&str],
    env: &[(&str, &Path)],
    count: usize,
) -> Vec<String> {
    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .args(args)
        .current_dir(project)
        .env("PATH", "/usr/bin:/bin")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    input
        .write_all(&frame(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        ))
        .unwrap();
    input.flush().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let messages = (0..count).map(|_| read_frame(&mut output)).collect();
    drop(input);
    assert!(helper.wait().unwrap().success());
    messages
}

#[test]
fn a_gauge_home_the_settings_name_that_does_not_exist_is_shown_and_not_made() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let user = dir.path().join("user");
    let shell = dir.path().join("shell-home");
    fs::create_dir_all(shell.join("plugins/xml-report/0.5.3")).unwrap();
    let gauge = dir.path().join("bin/gauge");
    gauge_that_makes_its_home(&gauge);
    let missing = dir.path().join("missing-home");

    let messages = initialize_with(
        &project,
        &["--gauge", gauge.to_str().unwrap()],
        &[
            ("HOME", &user),
            ("GAUGE_HOME", &missing),
            ("GAUGE_KOTLIN_SHELL_GAUGE_HOME", &shell),
        ],
        2,
    );
    let text = format!(
        "Cannot use the Gauge home `{}` set as `lsp.gauge.settings.gauge_home` in Zed's \
         settings: No such file or directory (os error 2). Gauge uses `{}` instead.",
        missing.display(),
        shell.display()
    );
    assert!(messages.contains(&error_message(&text)), "{messages:?}");
    // The daemon runs all the same, from the shell's Gauge home.
    assert!(
        messages
            .iter()
            .any(|message| message.contains(r#""method":"initialize""#)),
        "{messages:?}"
    );
    assert_eq!(
        fs::read_to_string(project.join("xml-report"))
            .unwrap()
            .trim(),
        shell.join("plugins/xml-report").to_str().unwrap()
    );
    assert!(!missing.exists());
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(log.contains(&text), "{log}");
}

#[test]
fn a_leading_tilde_in_the_settings_is_the_users_home() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let user = dir.path().join("user");
    fs::create_dir_all(user.join("gauge-home/plugins/xml-report/0.5.3")).unwrap();
    gauge_that_makes_its_home(&user.join("tools/gauge"));

    let messages = initialize_with(
        &project,
        &["--gauge", "~/tools/gauge"],
        &[
            ("HOME", &user),
            ("GAUGE_HOME", Path::new("~/gauge-home")),
            ("GAUGE_KOTLIN_SHELL_GAUGE_HOME", Path::new("")),
        ],
        1,
    );
    assert!(
        messages[0].contains(r#""method":"initialize""#),
        "{messages:?}"
    );
    assert_eq!(
        fs::read_to_string(project.join("xml-report"))
            .unwrap()
            .trim(),
        user.join("gauge-home/plugins/xml-report").to_str().unwrap()
    );
    assert!(!project.join("~").exists());
}

/// `gauge daemon --lsp`, standing in, as Gauge counts columns: it answers
/// initialize, and a completion with the range from the third byte of the
/// line to the column it was asked at, as Gauge does at the end of a step
/// line, and a listing of the concept files with none, and writes each
/// message it gets to `received`.
const COUNTING_GAUGE: &str = r#"#!/bin/sh
[ "$1" = --version ] && exit 0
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
        *'"method":"gauge/getImplFiles"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[]}" ;;
        *'"method":"textDocument/completion"'*)
          at=$(printf '%s' "$body" | sed -n -E 's/.*"character":([0-9]+).*/\1/p')
          answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"isIncomplete\":false,\"items\":[{\"label\":\"step\",\"textEdit\":{\"range\":{\"start\":{\"line\":4,\"character\":2},\"end\":{\"line\":4,\"character\":$at}},\"newText\":\"step\"}}]}}" ;;
      esac ;;
  esac
done
"#;

#[test]
fn a_completion_on_a_line_outside_ascii_is_counted_as_each_side_counts() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), COUNTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut answer = |id: u64| loop {
        let message: serde_json::Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if message["id"] == id && message.get("method").is_none() {
            return message;
        }
    };
    let uri = format!("file://{}/specs/a.spec", project.display());
    let completion = |id: u64, character: u64| {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/completion",
                           "params": {"textDocument": {"uri": uri},
                                      "position": {"line": 4, "character": character}}})
    };
    let range = |end: u64| serde_json::json!({"start": {"line": 4, "character": 2}, "end": {"line": 4, "character": end}});

    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                            "params": {"capabilities": {}}}),
    );
    answer(0);
    send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    // `* `, two Japanese characters and an emoji: 6 code units, 12 bytes.
    let text = "# A\n\n## B\n\n* \u{4ed5}\u{69d8}\u{1f4da}\n";
    send(
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "gauge specification", "version": 0, "text": text}}}),
    );

    send(completion(1, 6));
    assert_eq!(
        answer(1)["result"]["items"][0]["textEdit"]["range"],
        range(6)
    );
    // After the first Japanese character, and inside the emoji, which is
    // taken at its start.
    send(completion(2, 3));
    assert_eq!(
        answer(2)["result"]["items"][0]["textEdit"]["range"],
        range(3)
    );
    send(completion(3, 5));
    assert_eq!(
        answer(3)["result"]["items"][0]["textEdit"]["range"],
        range(4)
    );

    let received = fs::read_to_string(project.join("received")).unwrap();
    let asked: Vec<serde_json::Value> = received
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|message| message["method"] == "textDocument/completion")
        .map(|message| message["params"]["position"]["character"].clone())
        .collect();
    assert_eq!(asked, [12, 5, 8]);
    drop(input);
    assert!(helper.wait().unwrap().success());
}

/// `gauge daemon --lsp`, standing in, as Gauge answers a completion in a
/// step: it answers initialize, a completion on line 5 with Gauge's error
/// for a step it cannot read, and any other completion with the list in the
/// project's `listed.json`, its `ID` and `AT` (the column asked at) filled
/// in. It answers the lenses and the code actions of a line from files too.
const LISTING_GAUGE: &str = r#"#!/bin/sh
[ "$1" = --version ] && exit 0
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
      id=$(printf '%s' "$body" | sed -n -E 's/.*"id":("[^"]*"|[0-9]+).*/\1/p')
      at=$(printf '%s' "$body" | sed -n -E 's/.*"character":([0-9]+).*/\1/p')
      case "$body" in
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{}}}" ;;
        *'"method":"textDocument/completion"'*'"line":5'*)
          answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"error\":{\"code\":0,\"message\":\"Unable to parse text entered\"}}" ;;
        *'"method":"textDocument/completion"'*)
          answer "$(sed -e "s/ID/$id/" -e "s/AT/$at/g" listed.json)" ;;
        *'"method":"textDocument/codeLens"'*) answer "$(sed -e "s/ID/$id/" lenses.json)" ;;
        *'"method":"textDocument/codeAction"'*)
          line=$(printf '%s' "$body" | sed -n -E 's/.*"line":([0-9]+).*/\1/p')
          answer "$(sed -e "s/ID/$id/" "actions-$line.json")" ;;
        *'"method":"gauge/getImplFiles"'*)
          answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$(cat impl-files.json 2>/dev/null || echo '[]')}" ;;
      esac ;;
  esac
done
"#;

#[test]
fn a_step_completion_is_narrowed_to_the_whole_typed_step_and_an_error_to_an_empty_list() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let item = |kind: &str, label: &str, snippet: &str| {
        serde_json::json!({"label": label, "detail": kind, "kind": 3, "filterText": label,
                           "insertTextFormat": 2, "textEdit": {"newText": snippet,
                           "range": {"start": {"line": 4, "character": 2},
                                     "end": {"line": 4, "character": "AT"}}}})
    };
    let listed = serde_json::json!({"jsonrpc": "2.0", "id": "ID", "result": {
    "isIncomplete": false, "items": [
        item("Concept", "Count the vowels of <word> as <count>",
             "Count the vowels of \"${1:word}\" as \"${0:count}\""),
        item("Step", "Vowels in English language are <aeiou>.",
             "Vowels in English language are \"${0:aeiou}\"."),
        item("Step", "The word <word> has <count> vowels.",
             "The word \"${1:word}\" has \"${0:count}\" vowels."),
    ]}});
    let listed = listed
        .to_string()
        .replace("\"ID\"", "ID")
        .replace("\"AT\"", "AT");
    fs::write(project.join("listed.json"), listed).unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), LISTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut answer = |id: u64| loop {
        let message: serde_json::Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if message["id"] == id && message.get("method").is_none() {
            return message;
        }
    };
    let uri = format!("file://{}/specs/a.spec", project.display());
    let completion = |id: u64, line: u64, character: u64| {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/completion",
                           "params": {"textDocument": {"uri": uri},
                                      "position": {"line": line, "character": character}}})
    };
    let labels = |answer: &serde_json::Value| -> Vec<String> {
        answer["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap().to_string())
            .collect()
    };

    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                            "params": {"capabilities": {}}}),
    );
    answer(0);
    send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    let text = "# A\n\n## B\n\n* vowels in\n* a {b}\n";
    send(
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "gauge specification", "version": 0, "text": text}}}),
    );

    send(completion(1, 4, 11));
    let narrowed = answer(1);
    assert_eq!(
        labels(&narrowed),
        ["Vowels in English language are <aeiou>."]
    );
    assert_eq!(narrowed["result"]["isIncomplete"], true);
    // With the caret after `vowels`, the steps that hold it and, further
    // on, what follows the caret: ` in`.
    send(completion(2, 4, 8));
    let around = answer(2);
    assert_eq!(
        labels(&around),
        ["Vowels in English language are <aeiou>."],
        "{around}"
    );

    let typed = "* The word \"gauge\" h";
    send(
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": uri, "version": 1},
        "contentChanges": [{"text": format!("# A\n\n## B\n\n{typed}\n* a {{b}}\n")}]}}),
    );
    send(completion(3, 4, 20));
    let kept = answer(3);
    assert_eq!(labels(&kept), ["The word <word> has <count> vowels."]);
    assert_eq!(
        kept["result"]["items"][0]["textEdit"]["newText"],
        "The word \"gauge\" has \"${0:count}\" vowels."
    );

    send(completion(4, 5, 7));
    assert_eq!(
        answer(4),
        serde_json::json!({"jsonrpc": "2.0", "id": 4,
                           "result": {"isIncomplete": true, "items": []}})
    );
    drop(input);
    assert!(helper.wait().unwrap().success());
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(
        log.contains("gauge -> helper {\"jsonrpc\":\"2.0\",\"id\":4,\"error\""),
        "{log}"
    );
}

#[test]
fn a_parameter_s_values_reach_the_editor_without_an_empty_one() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    // As Gauge lists the values of a file inside the quotes that start at
    // column 21 of `* Remember the word ""`, one of them from a step saved
    // with `""`.
    let value = |label: &str| {
        serde_json::json!({"label": label, "kind": 6, "detail": "static",
                           "filterText": format!("{label}\""), "insertTextFormat": 1,
                           "textEdit": {"newText": format!("{label}\""),
                           "range": {"start": {"line": 4, "character": 21},
                                     "end": {"line": 4, "character": 22}}}})
    };
    let listed = |labels: &[&str]| {
        serde_json::json!({"jsonrpc": "2.0", "id": "ID", "result": {"isIncomplete": false,
                           "items": labels.iter().map(|label| value(label)).collect::<Vec<_>>()}})
    };
    let listed_by_gauge = listed(&["gauge", "", "snap"])
        .to_string()
        .replace("\"ID\"", "ID");
    fs::write(project.join("listed.json"), listed_by_gauge).unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), LISTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut answer = |id: u64| loop {
        let message: serde_json::Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if message["id"] == id && message.get("method").is_none() {
            return message;
        }
    };
    let uri = format!("file://{}/specs/a.spec", project.display());

    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                            "params": {"capabilities": {}}}),
    );
    answer(0);
    send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    let text = "# A\n\n## B\n\n* Remember the word \"\"\n";
    send(
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "gauge specification", "version": 0, "text": text}}}),
    );
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/completion",
                            "params": {"textDocument": {"uri": uri},
                                       "position": {"line": 4, "character": 21}}}),
    );
    // Marked incomplete, so that Zed asks again as the value is typed.
    let mut expected = listed(&["gauge", "snap"]);
    expected["id"] = 1.into();
    expected["result"]["isIncomplete"] = true.into();
    assert_eq!(answer(1), expected);
    drop(input);
    assert!(helper.wait().unwrap().success());
}

#[test]
fn a_specification_s_run_and_debug_lenses_do_not_reach_the_editor() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    // As Gauge 1.6 answers for a specification with a data table and one
    // scenario, its runner able to debug.
    let lens = |line: u64, title: &str, command: &str, argument: &str| {
        serde_json::json!({"range": {"start": {"line": line, "character": 0},
                                     "end": {"line": line, "character": title.len()}},
                           "command": {"title": title, "command": command,
                                       "arguments": [argument]}})
    };
    let lenses = serde_json::json!({"jsonrpc": "2.0", "id": "ID", "result": [
        lens(4, "Run Scenario", "gauge.execute", "specs/a.spec:5"),
        lens(4, "Debug Scenario", "gauge.debug", "specs/a.spec:5"),
        lens(0, "Run Spec", "gauge.execute", "specs/a.spec"),
        lens(0, "Debug Spec", "gauge.debug", "specs/a.spec"),
        lens(0, "Run in parallel", "gauge.execute.inParallel", "specs/a.spec"),
    ]});
    fs::write(
        project.join("lenses.json"),
        lenses.to_string().replace("\"ID\"", "ID"),
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), LISTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut answer = |id: u64| loop {
        let message: serde_json::Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if message["id"] == id && message.get("method").is_none() {
            return message;
        }
    };
    let uri = format!("file://{}/specs/a.spec", project.display());

    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                            "params": {"capabilities": {}}}),
    );
    answer(0);
    send(serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/codeLens",
                            "params": {"textDocument": {"uri": uri}}}),
    );
    assert_eq!(
        answer(1),
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": []})
    );
    drop(input);
    assert!(helper.wait().unwrap().success());
}

#[test]
fn folding_ranges_are_declared_and_given_by_the_helper_from_the_open_text() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), COUNTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut answer = |id: u64| loop {
        let message: serde_json::Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if message["id"] == id && message.get("method").is_none() {
            return message;
        }
    };
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                            "params": {"capabilities": {}}}),
    );
    assert_eq!(
        answer(1)["result"]["capabilities"],
        serde_json::json!({"foldingRangeProvider": true, "referencesProvider": true,
                           "executeCommandProvider":
                               {"commands": ["gauge-kotlin.createStepImplementation",
                                             "gauge-kotlin.createConcept",
                                             "gauge-kotlin.extractConcept"]}})
    );
    let uri = format!("file://{}/specs/a.spec", project.display());
    send(
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "gauge", "version": 0,
                         "text": "# A\n\nA comment\n\n## B\n* b\n\n___\n* c\n"}}}),
    );
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/foldingRange",
                            "params": {"textDocument": {"uri": uri}}}),
    );
    assert_eq!(
        answer(2)["result"],
        serde_json::json!([{"startLine": 0, "endLine": 2}, {"startLine": 4, "endLine": 5},
                           {"startLine": 7, "endLine": 8}])
    );
    drop(input);
    assert!(helper.wait().unwrap().success());
    let received = fs::read_to_string(project.join("received")).unwrap();
    assert!(received.contains("textDocument/didOpen"), "{received}");
    assert!(!received.contains("foldingRange"), "{received}");
}

/// A `gauge` that answers as Gauge's daemon does on the way to a step's
/// references: definitions by the line asked about, lenses by the file, and
/// the uses of a step value, each from a file the test writes. The first
/// request for the lenses of a concept file's copy is answered with
/// nothing, as Gauge does when it gets it before the copy is open. A
/// definition that is an error is first logged with its request's id and
/// shown, as Gauge does. Asked for the uses of `Crash {}`, it exits. It
/// lists no concept files.
const REFERENCES_GAUGE: &str = r#"#!/bin/sh
[ "$1" = --version ] && exit 0
answer() {
  printf 'Content-Length: %s\r\n\r\n%s' "$(printf '%s' "$1" | wc -c | tr -d ' ')" "$1"
}
from() {
  answer "$(sed -e "s/\"ID\"/$id/" "$1")"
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
      asked=$(printf '%s' "$body" | sed -n -E 's/.*"line":([0-9]+).*/\1/p')
      case "$body" in
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{\"definitionProvider\":true}}}" ;;
        *'"method":"gauge/getImplFiles"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[]}" ;;
        *'"method":"textDocument/definition"'*)
          error=$(sed -n -E 's/.*"message":"([^"]*)".*/\1/p' "definition-$asked.json")
          if [ -n "$error" ]; then
            answer "{\"jsonrpc\":\"2.0\",\"method\":\"window/logMessage\",\"params\":{\"type\":4,\"message\":\"request #\\\"$(printf '%s' "$id" | tr -d '"')\\\": textDocument/definition: $error\"}}"
            answer "{\"jsonrpc\":\"2.0\",\"method\":\"window/showMessage\",\"params\":{\"type\":1,\"message\":\"$error\"}}"
          fi
          from "definition-$asked.json" ;;
        *'"method":"textDocument/codeLens"'*'.gauge-kotlin-helper.cpt'*)
          if [ -e copy-asked ]; then from lenses-copy.json; else touch copy-asked; answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":null}"; fi ;;
        *'"method":"textDocument/codeLens"'*) from lenses-kotlin.json ;;
        *'"method":"gauge/stepReferences"'*'Crash'*) exit 1 ;;
        *'"method":"gauge/stepReferences"'*)
          word=$(printf '%s' "$body" | sed -n -E 's/.*"params":\["([A-Za-z]+).*/\1/p')
          from "uses-$word.json" ;;
      esac ;;
  esac
done
"#;

#[test]
fn references_are_the_uses_of_the_step_s_value_that_the_daemon_gives() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir_all(project.join("specs")).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let concept_text = "# Start\n\n* Go\n\n# Count <a> as <b>\n\n* Go\n";
    fs::write(project.join("specs/c.cpt"), concept_text).unwrap();
    fs::create_dir_all(project.join("src/test/kotlin")).unwrap();
    fs::write(
        project.join("src/test/kotlin/Steps.kt"),
        "package example\n\nimport com.thoughtworks.gauge.Step\n\nclass Steps {\n    \
         @Step(\"Remember the word <word>\", \"Note the word <word>\")\n    \
         fun rememberTheWord(word: String) {\n        println(word)\n    }\n}\n",
    )
    .unwrap();
    let uri = |path: &str| format!("file://{}/{path}", project.display());
    let spec = uri("specs/a.spec");
    let kotlin = uri("src/test/kotlin/Steps.kt");
    let concept = uri("specs/c.cpt");
    let place = |uri: &str, line: u64| {
        json!({"uri": uri, "range": {"start": {"line": line, "character": 0},
                                     "end": {"line": line, "character": 20}}})
    };
    let lens = |uri: &str, line: u64, value: &str| {
        json!({"range": {"start": {"line": line, "character": 0},
                         "end": {"line": line, "character": 14}},
               "command": {"title": "1 reference(s)", "command": "gauge.showReferences",
                           "arguments": [uri, {"line": line, "character": 0}, value]}})
    };
    let write = |name: &str, mut answer: Value| {
        answer["jsonrpc"] = json!("2.0");
        answer["id"] = json!("ID");
        fs::write(project.join(name), answer.to_string()).unwrap();
    };
    write(
        "definition-4.json",
        json!({"error": {"code": 0,
                         "message": "Step implementation not found for step : Fly to {} today"}}),
    );
    write(
        "definition-7.json",
        json!({"result": {"uri": kotlin, "range": {"start": {"line": 8, "character": 4},
                                                   "end": {"line": 11, "character": 5}}}}),
    );
    write("definition-18.json", json!({"result": place(&concept, 4)}));
    write(
        "definition-20.json",
        json!({"error": {"code": 0,
                         "message": "Step implementation not found for step : Crash {}"}}),
    );
    write("definition-0.json", json!({"result": null}));
    write(
        "lenses-kotlin.json",
        json!({"result": [lens(&kotlin, 3, "Another step"),
                          lens(&kotlin, 8, "Remember the word {}"),
                          lens(&kotlin, 8, "Note the word {}")]}),
    );
    write(
        "lenses-copy.json",
        // Gauge names the copy in its lenses; the helper reads only their
        // lines and values.
        json!({"result": [lens(&concept, 0, "Start"), lens(&concept, 4, "Count {} as {}")]}),
    );
    write(
        "uses-Fly.json",
        json!({"result": [place(&spec, 4), place(&spec, 5)]}),
    );
    write("uses-Remember.json", json!({"result": [place(&spec, 7)]}));
    write("uses-Note.json", json!({"result": [place(&spec, 8)]}));
    write(
        "uses-Count.json",
        json!({"result": [place(&spec, 18), place(&concept, 9)]}),
    );
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), REFERENCES_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut seen = Vec::new();
    let mut answer = |id: u64| loop {
        let message: Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        seen.push(message.clone());
        if message["id"] == id && message.get("method").is_none() {
            return message;
        }
    };
    send(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"capabilities": {}}}));
    assert_eq!(
        answer(1)["result"]["capabilities"]["referencesProvider"],
        true
    );
    send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    let references = |id: u64, line: u64| {
        json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/references",
               "params": {"textDocument": {"uri": spec},
                          "position": {"line": line, "character": 3},
                          "context": {"includeDeclaration": true}}})
    };

    // A step with no implementation, by the value in its definition's error.
    send(references(2, 4));
    assert_eq!(
        answer(2)["result"],
        json!([place(&spec, 4), place(&spec, 5)])
    );
    // A Kotlin step, by the lenses where its function starts: both texts.
    send(references(3, 7));
    assert_eq!(
        answer(3)["result"],
        json!([place(&spec, 7), place(&spec, 8)])
    );
    // A concept, by the lens on its heading in a copy of its saved file.
    send(references(4, 18));
    assert_eq!(
        answer(4)["result"],
        json!([place(&spec, 18), place(&concept, 9)])
    );
    // A line that is not a step.
    send(references(5, 0));
    assert_eq!(answer(5)["result"], json!([]));
    // In the Kotlin file, on the name of a function with two texts: the
    // uses of both. On a line of its body: none.
    let in_kotlin = |id: u64, line: u64, character: u64| {
        json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/references",
               "params": {"textDocument": {"uri": kotlin},
                          "position": {"line": line, "character": character},
                          "context": {"includeDeclaration": true}}})
    };
    send(in_kotlin(6, 6, 10));
    assert_eq!(
        answer(6)["result"],
        json!([place(&spec, 7), place(&spec, 8)])
    );
    send(in_kotlin(7, 7, 10));
    assert_eq!(answer(7)["result"], json!([]));
    // The daemon stops on the way: the request is answered all the same.
    send(references(8, 20));
    assert_eq!(answer(8)["error"]["code"], -32802);

    // None of the helper's own requests' answers reached Zed, nor what the
    // daemon logged and showed about their errors.
    for message in &seen {
        assert!(
            message.get("method").is_some() || message["id"].is_u64(),
            "{message}"
        );
        assert!(
            message["method"] != "window/showMessage" && message["method"] != "window/logMessage",
            "{message}"
        );
    }
    drop(input);
    helper.wait().unwrap();
    let received: Vec<Value> = fs::read_to_string(project.join("received"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        !received
            .iter()
            .any(|m| m["method"] == "textDocument/references"),
        "Gauge declares no references"
    );
    // The Kotlin file's texts are the helper's own reading: Gauge was asked
    // only for their uses.
    assert!(
        !received
            .iter()
            .any(|m| m["method"] == "textDocument/definition"
                && m["params"]["textDocument"]["uri"] == kotlin),
    );
    let asked: Vec<&Value> = received
        .iter()
        .filter(|m| m["method"] == "gauge/stepReferences")
        .map(|m| &m["params"][0])
        .collect();
    assert_eq!(
        asked,
        [
            "Fly to {} today",
            "Remember the word {}",
            "Note the word {}",
            "Count {} as {}",
            "Remember the word {}",
            "Note the word {}",
            "Crash {}"
        ]
    );
    let copy_opened = received
        .iter()
        .find(|m| m["method"] == "textDocument/didOpen")
        .unwrap();
    let copy = &copy_opened["params"]["textDocument"]["uri"];
    assert!(copy.as_str().unwrap().starts_with(&format!("{concept}.")));
    assert_eq!(
        copy_opened["params"]["textDocument"],
        json!({"uri": copy, "languageId": "gauge", "version": 0, "text": concept_text})
    );
    assert!(
        received
            .iter()
            .any(|m| m["method"] == "textDocument/didClose"
                && m["params"]["textDocument"]["uri"] == *copy)
    );
}

#[test]
fn a_code_action_in_a_parameter_is_added_to_what_the_daemon_answers() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    // As Gauge 1.6 answers: nothing for a step it knows, its two commands
    // for an undefined one, and an error when it cannot parse the file.
    let heading = "# Make <arg0>\n* ";
    let given = [
        json!(null),
        json!([
            {"title": "Create step implementation", "command": "gauge.generate.step",
             "arguments": ["stub"]},
            {"title": "Create concept", "command": "gauge.generate.concept",
             "arguments": [{"conceptName": heading}]}
        ]),
    ];
    for (line, result) in [(2, &given[0]), (3, &given[1]), (5, &given[0])] {
        let answered = format!(r#"{{"jsonrpc":"2.0","id":ID,"result":{result}}}"#);
        fs::write(project.join(format!("actions-{line}.json")), answered).unwrap();
    }
    fs::write(
        project.join("actions-4.json"),
        r#"{"jsonrpc":"2.0","id":ID,"error":{"code":0,"message":"parsing failed"}}"#,
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), LISTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    // The answer to the request `id`, as the helper wrote it.
    let mut answer = |id: u64| loop {
        let body = read_frame(&mut output);
        let message: Value = serde_json::from_str(&body).unwrap();
        if message["id"] == id && message.get("method").is_none() {
            return body;
        }
    };
    let uri = format!("file://{}/specs/a.spec", project.display());
    let asked = |id: u64, line: u64, character: u64| {
        let at = json!({"line": line, "character": character});
        json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/codeAction",
               "params": {"textDocument": {"uri": uri}, "range": {"start": at, "end": at},
                          "context": {"diagnostics": []}}})
    };
    let turn = |title: &str, (open, close): (&str, &str), line: u64, from: u64, to: u64| {
        let at = |character: u64| json!({"line": line, "character": character});
        json!({"title": title, "kind": "refactor.rewrite",
               "edit": {"changes": {uri.clone(): [
                   {"range": {"start": at(from), "end": at(from + 1)}, "newText": open},
                   {"range": {"start": at(to), "end": at(to + 1)}, "newText": close}]}}})
    };
    let convert = |line: u64, from: u64, to: u64| {
        turn("Convert to Dynamic Parameter", ("<", ">"), line, from, to)
    };

    send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize",
                "params": {"capabilities": {}}}));
    answer(0);
    send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": uri, "languageId": "gauge", "version": 0,
                         "text": "# A\n## B\n* Say \"gauge\"\n* Make \"x\"\n* Fail \"y\"\n* Greet <who>\n"}}}),
    );

    send(asked(1, 2, 8));
    assert_eq!(
        serde_json::from_str::<Value>(&answer(1)).unwrap(),
        json!({"jsonrpc": "2.0", "id": 1, "result": [convert(2, 6, 12)]})
    );
    send(asked(2, 3, 8));
    // Gauge's commands are replaced by the quick fixes for a new file (the
    // project implements no step and has no concept file), the concept's in
    // the folder of the specification.
    let new_file = "Create step implementation in a new file";
    let new_concept = "Create concept in a new file";
    let both = vec![
        json!({"title": new_file, "kind": "quickfix",
               "command": {"title": new_file, "command": "gauge-kotlin.createStepImplementation",
                           "arguments": [{"file": "", "code": "stub"}]}}),
        json!({"title": new_concept, "kind": "quickfix",
               "command": {"title": new_concept, "command": "gauge-kotlin.createConcept",
                           "arguments": [{"conceptName": heading, "conceptFile": "",
                                          "dir": project.join("specs")}]}}),
        convert(3, 7, 9),
    ];
    assert_eq!(
        serde_json::from_str::<Value>(&answer(2)).unwrap(),
        json!({"jsonrpc": "2.0", "id": 2, "result": both})
    );
    send(asked(3, 4, 8));
    assert_eq!(
        serde_json::from_str::<Value>(&answer(3)).unwrap(),
        json!({"jsonrpc": "2.0", "id": 3, "result": [convert(4, 7, 9)]})
    );
    send(asked(5, 5, 10));
    assert_eq!(
        serde_json::from_str::<Value>(&answer(5)).unwrap(),
        json!({"jsonrpc": "2.0", "id": 5,
               "result": [turn("Convert to Static Parameter", ("\"", "\""), 5, 8, 12)]})
    );
    // Outside a parameter the daemon's answer reaches the editor as it was
    // written.
    send(asked(4, 2, 3));
    assert_eq!(answer(4), r#"{"jsonrpc":"2.0","id":4,"result":null}"#);
    // Two steps selected can be extracted into a concept, here into a new
    // concept file only (the project has none); not with a heading.
    let selected = |id: u64, start: (u64, u64), end: (u64, u64)| {
        let range = json!({"start": {"line": start.0, "character": start.1},
                           "end": {"line": end.0, "character": end.1}});
        let request = json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/codeAction",
                             "params": {"textDocument": {"uri": uri}, "range": range,
                                        "context": {"diagnostics": []}}});
        (request, range)
    };
    let (request, range) = selected(6, (4, 0), (5, 13));
    send(request);
    let extract = "Extract concept into a new file";
    assert_eq!(
        serde_json::from_str::<Value>(&answer(6)).unwrap(),
        json!({"jsonrpc": "2.0", "id": 6, "result": [
            {"title": extract, "kind": "refactor.extract",
             "command": {"title": extract, "command": "gauge-kotlin.extractConcept",
                         "arguments": [{"uri": uri, "range": range, "conceptFile": ""}]}}]})
    );
    // The stand-in answers for the range's first line.
    fs::write(
        project.join("actions-1.json"),
        r#"{"jsonrpc":"2.0","id":ID,"result":null}"#,
    )
    .unwrap();
    send(selected(7, (1, 0), (2, 5)).0);
    assert_eq!(answer(7), r#"{"jsonrpc":"2.0","id":7,"result":null}"#);
    drop(input);
    assert!(helper.wait().unwrap().success());
}

/// A `gauge` that reports one undefined step, with the function suggested
/// for it as the diagnostic's code, answers a code action request with
/// Gauge's command, and the requests that carry the command out with what
/// the files beside it hold.
const IMPLEMENTING_GAUGE: &str = r##"#!/bin/sh
[ "$1" = --version ] && exit 0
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
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{\"codeActionProvider\":true}}}" ;;
        *'"method":"textDocument/didOpen"'*) answer "$(cat diagnostics.json)" ;;
        *'"method":"textDocument/codeAction"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[{\"title\":\"Create step implementation\",\"command\":\"gauge.generate.step\",\"arguments\":[\"STUB\"]},{\"title\":\"Create concept\",\"command\":\"gauge.generate.concept\",\"arguments\":[{\"conceptName\":\"# Go\\n* \"}]}]}" ;;
        *'"method":"gauge/getImplFiles"'*'"concept":true'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$(cat concept-files.json 2>/dev/null || echo '[]')}" ;;
        *'"method":"gauge/getImplFiles"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":$(cat impl-files.json)}" ;;
        *'"method":"gauge/putStubImpl"'*) answer "$(sed -e "s/\"ID\"/$id/" edit.json)" ;;
        *'"method":"gauge/generateConcept"'*) answer "$(sed -e "s/\"ID\"/$id/" concept-edit.json)" ;;
      esac ;;
  esac
done
"##;

#[test]
fn a_quick_fix_writes_the_suggested_function_and_shows_it_at_its_name() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let steps = project.join("src/test/kotlin/Steps.kt");
    fs::create_dir_all(steps.parent().unwrap()).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    fs::write(&steps, "class Steps {\n}\n").unwrap();
    let spec = format!("file://{}/specs/a.spec", project.display());
    let kotlin = format!("file://{}", steps.display());
    let undefined = json!({"range": {"start": {"line": 2, "character": 0},
                                     "end": {"line": 2, "character": 7}},
                           "severity": 1, "message": "Step implementation not found"});
    let mut reported = undefined.clone();
    reported["code"] = json!("STUB");
    fs::write(
        project.join("diagnostics.json"),
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
               "params": {"uri": spec, "diagnostics": [reported]}})
        .to_string(),
    )
    .unwrap();
    fs::write(project.join("impl-files.json"), json!([steps]).to_string()).unwrap();
    let text_edit = json!({"range": {"start": {"line": 1, "character": 0},
                                     "end": {"line": 1, "character": 0}},
                           "newText": "    @Step(\"Go\")\n    fun go() {\n    }\n"});
    fs::write(
        project.join("edit.json"),
        json!({"jsonrpc": "2.0", "id": "ID", "result": {"changes": {kotlin.clone(): [text_edit]}}})
            .to_string(),
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), IMPLEMENTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    // The helper's next message that `wanted` takes.
    let mut next = |wanted: &dyn Fn(&Value) -> bool| loop {
        let message: Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if wanted(&message) {
            return message;
        }
    };

    send(
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"capabilities": {
        "textDocument": {"publishDiagnostics": {"dataSupport": true}}}}}),
    );
    let initialized = next(&|m| m["id"] == 0);
    assert_eq!(
        initialized["result"]["capabilities"]["executeCommandProvider"],
        json!({"commands": ["gauge-kotlin.createStepImplementation", "gauge-kotlin.createConcept",
                            "gauge-kotlin.extractConcept"]})
    );
    send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": spec, "languageId": "gauge", "version": 0,
                         "text": "# A\n## B\n* Go\n"}}}),
    );
    // The suggested function is not shown after the message.
    let published = next(&|m| m["method"] == "textDocument/publishDiagnostics");
    let mut kept = undefined.clone();
    kept["data"] = json!({"stub": "STUB"});
    assert_eq!(published["params"]["diagnostics"], json!([kept]));

    let at = json!({"line": 2, "character": 3});
    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/codeAction", "params": {
        "textDocument": {"uri": spec}, "range": {"start": at, "end": at},
        "context": {"diagnostics": [kept]}}}),
    );
    let actions = next(&|m| m["id"] == 1);
    let titles: Vec<&str> = actions["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| action["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Create step implementation in Steps.kt",
            "Create step implementation in a new file",
            "Create concept in a new file"
        ]
    );
    // The daemon read the function from the code, as it put it there.
    let received = fs::read_to_string(project.join("received")).unwrap();
    let asked = received
        .lines()
        .find(|line| line.contains("textDocument/codeAction"))
        .unwrap();
    assert!(asked.contains(r#""code":"STUB""#), "{asked}");
    send(
        json!({"jsonrpc": "2.0", "id": 2, "method": "workspace/executeCommand",
                "params": actions["result"][0]["command"].clone()}),
    );
    // The command is answered first; then the file is opened, edited and
    // shown with the caret on the function's name.
    let first =
        next(&|m| m["id"] == 2 || m.get("method").is_some_and(|m| m != "window/logMessage"));
    assert_eq!(first, json!({"jsonrpc": "2.0", "id": 2, "result": null}));
    let opened = next(&|m| m.get("method").is_some());
    assert_eq!(opened["method"], "window/showDocument");
    assert_eq!(opened["params"], json!({"uri": kotlin, "takeFocus": true}));
    send(json!({"jsonrpc": "2.0", "id": opened["id"], "result": {"success": true}}));
    let edited = next(&|m| m.get("method").is_some());
    assert_eq!(edited["method"], "workspace/applyEdit");
    assert_eq!(
        edited["params"]["edit"]["changes"][&kotlin][0]["newText"],
        "    @Step(\"Go\")\n    fun go() {\n    }\n"
    );
    send(json!({"jsonrpc": "2.0", "id": edited["id"], "result": {"applied": true}}));
    let shown = next(&|m| m.get("method").is_some());
    let caret = json!({"line": 2, "character": 8});
    assert_eq!(
        shown["params"],
        json!({"uri": kotlin, "takeFocus": true, "selection": {"start": caret, "end": caret}})
    );
    send(json!({"jsonrpc": "2.0", "id": shown["id"], "result": {"success": true}}));
    // The editor's answers are the helper's: the daemon gets none of them.
    let received = fs::read_to_string(project.join("received")).unwrap();
    assert!(
        !received.contains("gauge-kotlin-helper:editor:"),
        "{received}"
    );
    assert!(
        received.contains(r#""method":"gauge/putStubImpl""#),
        "{received}"
    );
    drop(input);
    assert!(helper.wait().unwrap().success());
}

#[test]
fn a_quick_fix_adds_a_concept_heading_to_a_concept_file_as_the_editor_has_it() {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let steps = project.join("src/test/kotlin/Steps.kt");
    let concepts = project.join("specs/concepts/c.cpt");
    fs::create_dir_all(steps.parent().unwrap()).unwrap();
    fs::create_dir_all(concepts.parent().unwrap()).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    fs::write(&steps, "class Steps {\n}\n").unwrap();
    let saved = "# Old\n* Say \"x\"\n";
    fs::write(&concepts, saved).unwrap();
    let spec = format!("file://{}/specs/a.spec", project.display());
    let concept = format!("file://{}", concepts.display());
    let mut reported = json!({"range": {"start": {"line": 2, "character": 0},
                                        "end": {"line": 2, "character": 4}},
                              "severity": 1, "message": "Step implementation not found"});
    reported["code"] = json!("STUB");
    fs::write(
        project.join("diagnostics.json"),
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics",
               "params": {"uri": spec, "diagnostics": [reported]}})
        .to_string(),
    )
    .unwrap();
    fs::write(project.join("impl-files.json"), json!([steps]).to_string()).unwrap();
    fs::write(
        project.join("concept-files.json"),
        json!([concepts]).to_string(),
    )
    .unwrap();
    // What Gauge gives for the file as saved: its whole text, then the
    // heading after a blank line.
    let gauge_edit = json!({"range": {"start": {"line": 0, "character": 0},
                                      "end": {"line": 2, "character": 0}},
                            "newText": "# Old\n* Say \"x\"\n\n# Go\n* "});
    fs::write(
        project.join("concept-edit.json"),
        json!({"jsonrpc": "2.0", "id": "ID", "result": {"changes": {concept.clone(): [gauge_edit]}}})
            .to_string(),
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), IMPLEMENTING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    let mut next = |wanted: &dyn Fn(&Value) -> bool| loop {
        let message: Value = serde_json::from_str(&read_frame(&mut output)).unwrap();
        if wanted(&message) {
            return message;
        }
    };

    send(
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"capabilities": {}}}),
    );
    next(&|m| m["id"] == 0);
    send(json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": spec, "languageId": "gauge", "version": 0,
                         "text": "# A\n## B\n* Go\n"}}}),
    );
    next(&|m| m["method"] == "textDocument/publishDiagnostics");
    send(
        json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": concept, "languageId": "gauge", "version": 0, "text": saved}}}),
    );

    let at = json!({"line": 2, "character": 3});
    send(
        json!({"jsonrpc": "2.0", "id": 1, "method": "textDocument/codeAction", "params": {
        "textDocument": {"uri": spec}, "range": {"start": at, "end": at},
        "context": {"diagnostics": [reported]}}}),
    );
    let actions = next(&|m| m["id"] == 1);
    let titles: Vec<&str> = actions["result"]
        .as_array()
        .unwrap()
        .iter()
        .map(|action| action["title"].as_str().unwrap())
        .collect();
    assert_eq!(
        titles,
        [
            "Create step implementation in Steps.kt",
            "Create step implementation in a new file",
            "Create concept in c.cpt",
            "Create concept in a new file"
        ]
    );
    let in_file = actions["result"][2]["command"].clone();
    assert_eq!(
        in_file["arguments"],
        json!([{"conceptName": "# Go\n* ", "conceptFile": concepts,
                "dir": project.join("specs")}])
    );

    // Sends `before`, then runs the quick fix as the editor does, and gives
    // the edit the helper asks the editor to make and where it puts the
    // caret.
    let mut run = |before: Option<Value>, id: u64| {
        if let Some(before) = before {
            send(before);
        }
        send(
            json!({"jsonrpc": "2.0", "id": id, "method": "workspace/executeCommand",
                    "params": in_file.clone()}),
        );
        let first =
            next(&|m| m["id"] == id || m.get("method").is_some_and(|m| m != "window/logMessage"));
        assert_eq!(first, json!({"jsonrpc": "2.0", "id": id, "result": null}));
        let opened = next(&|m| m.get("method").is_some());
        assert_eq!(opened["params"], json!({"uri": concept, "takeFocus": true}));
        send(json!({"jsonrpc": "2.0", "id": opened["id"], "result": {"success": true}}));
        let edited = next(&|m| m.get("method").is_some());
        assert_eq!(edited["method"], "workspace/applyEdit");
        send(json!({"jsonrpc": "2.0", "id": edited["id"], "result": {"applied": true}}));
        let shown = next(&|m| m.get("method").is_some());
        send(json!({"jsonrpc": "2.0", "id": shown["id"], "result": {"success": true}}));
        (
            edited["params"]["edit"]["changes"][&concept][0].clone(),
            shown["params"]["selection"]["start"].clone(),
        )
    };

    // Open as saved: Gauge's edit, the caret after the new step's "* ".
    let (edit, caret) = run(None, 2);
    assert_eq!(edit["newText"], "# Old\n* Say \"x\"\n\n# Go\n* ");
    assert_eq!(caret, json!({"line": 4, "character": 2}));
    let asked = |received: &str| {
        received
            .matches(r#""method":"gauge/generateConcept""#)
            .count()
    };
    let received = fs::read_to_string(project.join("received")).unwrap();
    assert_eq!(asked(&received), 1, "{received}");

    // With unsaved changes: the heading after the text as the editor has
    // it, which Gauge, reading the file as saved, would have dropped.
    let unsaved = "# Old\n* Say \"x\"\n\n# Go\n* Say \"y\"\n";
    let changed = Some(
        json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
        "textDocument": {"uri": concept, "version": 1},
        "contentChanges": [{"text": unsaved}]}}),
    );
    let (edit, caret) = run(changed, 3);
    assert_eq!(
        edit,
        json!({"range": {"start": {"line": 4, "character": 9}, "end": {"line": 5, "character": 0}},
               "newText": "\n\n# Go\n* "})
    );
    assert_eq!(caret, json!({"line": 7, "character": 2}));
    let received = fs::read_to_string(project.join("received")).unwrap();
    assert_eq!(asked(&received), 1, "{received}");
    assert_eq!(fs::read_to_string(&concepts).unwrap(), saved);
    drop(input);
    assert!(helper.wait().unwrap().success());
}

/// A `gauge` that renames as Gauge's daemon answers a rename: with the
/// edits in `rename.json` in the project's folder, its `ID` replaced by the
/// request's id. It lists no concept files, and validates on each notice of
/// a document at once, publishing the document's diagnostics.
const RENAMING_GAUGE: &str = r#"#!/bin/sh
[ "$1" = --version ] && exit 0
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
        *'"method":"initialize"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":{\"capabilities\":{\"renameProvider\":true}}}" ;;
        *'"method":"gauge/getImplFiles"'*) answer "{\"jsonrpc\":\"2.0\",\"id\":$id,\"result\":[]}" ;;
        *'"method":"textDocument/rename"'*) answer "$(sed -e "s/\"ID\"/$id/" rename.json)" ;;
        *'"method":"textDocument/did'*)
          uri=$(printf '%s' "$body" | sed -n -E 's/.*"uri":"([^"]*)".*/\1/p')
          answer "{\"jsonrpc\":\"2.0\",\"method\":\"textDocument/publishDiagnostics\",\"params\":{\"uri\":\"$uri\",\"diagnostics\":[]}}" ;;
      esac ;;
  esac
done
"#;

#[test]
fn a_step_is_renamed_from_its_whole_text_and_only_while_every_specification_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir_all(project.join("specs")).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    let saved = "# A\n\n## B\n\n  * Pack the books 📚 into <box>\n* Pay\n";
    fs::write(project.join("specs/a.spec"), saved).unwrap();
    let spec = format!("file://{}/specs/a.spec", project.display());
    // As Gauge answers: the indented step ends short of its line, and its
    // length counts the emoji in bytes.
    fs::write(
        project.join("rename.json"),
        serde_json::json!({"jsonrpc": "2.0", "id": "ID", "result": {"changes": {&spec: [
            {"range": {"start": {"line": 4, "character": 0}, "end": {"line": 4, "character": 34}},
             "newText": "* Pack the books 📚 into the <box>"}]}}})
        .to_string(),
    )
    .unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    fs::write(bin.join("gauge"), RENAMING_GAUGE).unwrap();
    fs::set_permissions(bin.join("gauge"), fs::Permissions::from_mode(0o755)).unwrap();

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = helper.stdin.take().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    let mut send = |message: serde_json::Value| {
        input.write_all(&frame(&message.to_string())).unwrap();
        input.flush().unwrap();
    };
    // The answer to the request `id`, and the messages shown before it.
    let mut answer = |id: u64| {
        let mut shown = Vec::new();
        loop {
            let message: serde_json::Value =
                serde_json::from_str(&read_frame(&mut output)).unwrap();
            if message["method"] == "window/showMessage" {
                shown.push(message["params"]["message"].clone());
            }
            if message["id"] == id && message.get("method").is_none() {
                return (message, shown);
            }
        }
    };
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                            "params": {"capabilities": {}}}),
    );
    assert_eq!(
        answer(1).0["result"]["capabilities"]["renameProvider"],
        serde_json::json!({"prepareProvider": true})
    );
    let edited = |text: &str, version: u64| {
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {
            "textDocument": {"uri": spec, "version": version},
            "contentChanges": [{"text": text}]}})
    };
    send(
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {
        "textDocument": {"uri": spec, "languageId": "gauge", "version": 0, "text": saved}}}),
    );
    send(
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "textDocument/prepareRename",
                            "params": {"textDocument": {"uri": spec},
                                       "position": {"line": 4, "character": 9}}}),
    );
    assert_eq!(
        answer(2).0["result"],
        serde_json::json!({"start": {"line": 4, "character": 4},
                           "end": {"line": 4, "character": 32}})
    );
    let rename = |id: u64| {
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "textDocument/rename",
                            "params": {"textDocument": {"uri": spec},
                                       "position": {"line": 4, "character": 4},
                                       "newName": "Pack the books 📚 into the <box>"}})
    };
    send(edited(&format!("{saved}* Wait\n"), 1));
    send(rename(3));
    let message = "Save specs/a.spec first: Gauge renames a step in the specifications and \
                   concepts as they are saved.";
    let (refused, shown) = answer(3);
    assert_eq!(
        refused["error"],
        serde_json::json!({"code": -32803, "message": message})
    );
    assert_eq!(shown, [message]);
    send(edited(saved, 2));
    send(rename(4));
    assert_eq!(
        answer(4).0["result"]["changes"][&spec],
        serde_json::json!([
            {"range": {"start": {"line": 4, "character": 0}, "end": {"line": 4, "character": 32}},
             "newText": "* Pack the books 📚 into the <box>"}])
    );
    drop(input);
    assert!(helper.wait().unwrap().success());
    let received = fs::read_to_string(project.join("received")).unwrap();
    assert!(!received.contains("prepareRename"), "{received}");
    assert_eq!(
        received.matches("textDocument/rename").count(),
        1,
        "{received}"
    );
}
