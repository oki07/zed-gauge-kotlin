//! The `debug` command as Zed starts it for a debug task: it speaks the
//! Debug Adapter Protocol with Zed, starts Gauge as a run does with a port
//! in GAUGE_DEBUG_OPTS, and passes the session through to a JVM debug
//! adapter that attaches to Gauge's runner there. Gauge, the build tool and
//! the adapter here are scripts that say how they were called.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// A `gauge` that says how it was called, prints what Gauge's Java runner
/// prints when its JVM waits for a debugger, and ends with code 3 once the
/// test has created `release` beside it.
const GAUGE: &str = "#!/bin/sh\n\
     here=\"$(dirname \"$0\")\"\n\
     echo $$ > \"$here/gauge-pid\"\n\
     echo \"gauge $* | in $PWD | classpath ${gauge_custom_classpath-none} | port \
     ${GAUGE_DEBUG_OPTS-none} | X ${X-none}\" > \"$here/gauge-call\"\n\
     echo 'Runner Ready for Debugging'\n\
     echo \"Listening for transport dt_socket at address: $GAUGE_DEBUG_OPTS\"\n\
     echo 'a line on standard error' >&2\n\
     i=0\n\
     while [ ! -e \"$here/release\" ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done\n\
     echo 'Specifications: 1 executed'\n\
     exit 3\n";

/// A JVM debug adapter in the manner of the Kotlin debug adapter: it never
/// answers `configurationDone`, and it reports `exited` and `terminated`
/// when the JVM it attached to ends, here right after attaching. It logs
/// every message it gets to `adapter.log` beside it.
const ADAPTER: &str = r#"#!/usr/bin/perl
use strict;
binmode STDIN; binmode STDOUT; $| = 1;
my $dir = $0; $dir =~ s{/[^/]*$}{};
open my $log, '>>', "$dir/adapter.log" or die;
select((select($log), $| = 1)[0]);
sub out { my $body = shift; print STDOUT "Content-Length: " . length($body) . "\r\n\r\n" . $body; }
while (1) {
    my $length;
    while (my $line = <STDIN>) {
        $line =~ s/\r?\n$//;
        last if $line eq '';
        $length = $1 if $line =~ /^Content-Length: (\d+)/i;
    }
    last unless defined $length;
    read(STDIN, my $body, $length) == $length or last;
    print $log "$body\n";
    my ($seq) = $body =~ /"seq":(\d+)/;
    my ($command) = $body =~ /"command":"(\w+)"/;
    if ($command eq 'initialize') {
        out(qq({"seq":1,"type":"response","request_seq":$seq,"command":"initialize","success":true,"body":{"supportsConfigurationDoneRequest":true}}));
        out(qq({"seq":2,"type":"event","event":"initialized"}));
    } elsif ($command eq 'attach') {
        out(qq({"seq":3,"type":"response","request_seq":$seq,"command":"attach","success":true}));
        out(qq({"seq":4,"type":"event","event":"exited","body":{"exitCode":0}}));
        out(qq({"seq":5,"type":"event","event":"terminated"}));
    } elsif ($command ne 'configurationDone') {
        out(qq({"seq":6,"type":"response","request_seq":$seq,"command":"$command","success":true}));
    }
}
"#;

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A folder with `bin/gauge`, `bin/mvn` printing `mvn` and the adapter, and
/// a Maven Gauge project in `project/`.
fn setup(mvn: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    script(&bin.join("gauge"), GAUGE);
    script(&bin.join("mvn"), mvn);
    script(&bin.join("adapter"), ADAPTER);
    let project = dir.path().join("project");
    fs::create_dir_all(project.join("specs")).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    fs::write(project.join("pom.xml"), "").unwrap();
    (dir, project.canonicalize().unwrap())
}

/// The helper serving one session, as Zed starts it, and what it sends.
struct Session {
    child: Child,
    input: ChildStdin,
    messages: Receiver<Value>,
    seq: u64,
}

impl Session {
    fn start(dir: &Path, adapter: &Path) -> Session {
        let mut child = Command::new(HELPER)
            .args(["debug", "--adapter"])
            .arg(adapter)
            .current_dir(dir)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", dir.join("bin").display()),
            )
            .env_remove("gauge_custom_classpath")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = child.stdout.take().unwrap();
        let (sender, messages) = mpsc::channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let mut length = None;
                loop {
                    let mut line = String::new();
                    if output.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length: ") {
                        length = value.parse::<usize>().ok();
                    }
                }
                let mut body = vec![0; length.unwrap()];
                output.read_exact(&mut body).unwrap();
                if sender.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    return;
                }
            }
        });
        Session {
            child,
            input,
            messages,
            seq: 0,
        }
    }

    fn request(&mut self, command: &str, arguments: Value) -> u64 {
        self.seq += 1;
        let body = json!({
            "seq": self.seq,
            "type": "request",
            "command": command,
            "arguments": arguments,
        })
        .to_string();
        write!(self.input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.input.flush().unwrap();
        self.seq
    }

    /// The messages the helper sends up to and with the first that `last`
    /// takes.
    fn until(&self, last: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let message = self
                .messages
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("no more messages after {seen:#?}"));
            let done = last(&message);
            seen.push(message);
            if done {
                return seen;
            }
        }
    }
}

fn response_to(request: u64) -> impl Fn(&Value) -> bool {
    move |message| message["type"] == "response" && message["request_seq"] == request
}

fn event(name: &str) -> impl Fn(&Value) -> bool + '_ {
    move |message| message["type"] == "event" && message["event"] == name
}

/// The text of the output events, with their categories.
fn console(messages: &[Value]) -> Vec<String> {
    messages
        .iter()
        .filter(|message| event("output")(message))
        .map(|message| {
            format!(
                "{}: {}",
                message["body"]["category"].as_str().unwrap(),
                message["body"]["output"].as_str().unwrap().trim_end()
            )
        })
        .collect()
}

#[test]
fn a_launch_runs_gauge_with_a_debug_port_and_the_adapter_attaches_to_it() {
    let (dir, project) =
        setup("#!/bin/sh\necho \"No errors found. X ${X-none}\"\necho '/p/target/test-classes'\n");
    let mut session = Session::start(dir.path(), &dir.path().join("bin/adapter"));
    let initialize = session.request("initialize", json!({"adapterID": "Gauge"}));
    session.until(response_to(initialize));
    let launch = session.request(
        "launch",
        json!({
            "request": "launch",
            "args": ["specs/a.spec:4"],
            "cwd": project.join("specs"),
            "env": {"X": "y"},
        }),
    );
    let breakpoints = session.request(
        "setBreakpoints",
        json!({"source": {"path": "/p/src/test/kotlin/A.kt"}, "breakpoints": [{"line": 3}]}),
    );
    let done = session.request("configurationDone", json!({}));
    let mut seen = session.until(response_to(launch));
    fs::write(dir.path().join("bin/release"), "").unwrap();
    seen.extend(session.until(event("terminated")));

    // Zed's requests are answered, the launch by the adapter's answer to
    // the attach and configurationDone by the helper.
    let answer = |request: u64| {
        seen.iter()
            .find(|message| response_to(request)(message))
            .unwrap_or_else(|| panic!("no answer to {request} in {seen:#?}"))
            .clone()
    };
    assert_eq!(answer(launch)["command"], "launch");
    assert_eq!(answer(launch)["success"], true);
    assert_eq!(answer(breakpoints)["success"], true);
    assert_eq!(answer(done)["command"], "configurationDone");
    assert_eq!(answer(done)["success"], true);

    // Gauge ran as the run task would, with a port for the debugger, and the
    // adapter attached to that port below the project.
    let call = fs::read_to_string(dir.path().join("bin/gauge-call")).unwrap();
    let port: u16 = call
        .split("| port ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("{call}"));
    assert_eq!(
        call,
        format!(
            "gauge run specs/a.spec:4 | in {} | classpath /p/target/test-classes | port {port} | X y\n",
            project.display()
        )
    );
    let log = fs::read_to_string(dir.path().join("bin/adapter.log")).unwrap();
    let attach: Value = log
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|message| message["command"] == "attach")
        .unwrap_or_else(|| panic!("{log}"));
    assert_eq!(attach["seq"], launch);
    assert_eq!(
        attach["arguments"],
        json!({"projectRoot": project, "hostName": "127.0.0.1", "port": port, "timeout": 10000})
    );
    assert!(!log.contains("\"command\":\"launch\""), "{log}");

    // What the build tool and Gauge printed is in the console, each of
    // standard output and error in its order, and the session ends when
    // Gauge does, with its code, not when the adapter says the JVM ended.
    let console = console(&seen);
    let printed = |category: &str| -> Vec<String> {
        console
            .iter()
            .filter(|line| line.starts_with(category))
            .cloned()
            .collect()
    };
    assert_eq!(
        printed("stdout"),
        [
            "stdout: > mvn -q test-compile gauge:classpath -DspecsDir=pom.xml".to_string(),
            "stdout: No errors found. X y".to_string(),
            "stdout: > gauge run specs/a.spec:4".to_string(),
            "stdout: Runner Ready for Debugging".to_string(),
            format!("stdout: Listening for transport dt_socket at address: {port}"),
            "stdout: Specifications: 1 executed".to_string(),
        ]
    );
    assert_eq!(printed("stderr"), ["stderr: a line on standard error"]);
    let ends: Vec<&Value> = seen
        .iter()
        .filter(|message| event("exited")(message) || event("terminated")(message))
        .collect();
    assert_eq!(ends.len(), 2, "{seen:#?}");
    assert_eq!(ends[0]["body"]["exitCode"], 3);

    // Zed's stop is answered, and the helper ends.
    let disconnect = session.request("disconnect", json!({"terminateDebuggee": true}));
    session.until(response_to(disconnect));
    session.child.wait().unwrap();
}

#[test]
fn a_failed_build_fails_the_launch_with_why_and_gauge_is_not_started() {
    let (dir, project) = setup(
        "#!/bin/sh\n\
         echo '[ERROR] COMPILATION ERROR :'\n\
         echo 'e: file:///p/src/test/kotlin/A.kt:3:1 Unresolved reference' >&2\n\
         exit 1\n",
    );
    let mut session = Session::start(dir.path(), &dir.path().join("bin/adapter"));
    let initialize = session.request("initialize", json!({}));
    session.until(response_to(initialize));
    let launch = session.request("launch", json!({"args": [], "cwd": project}));
    let seen = session.until(event("terminated"));
    let answer = seen
        .iter()
        .find(|message| response_to(launch)(message))
        .unwrap_or_else(|| panic!("{seen:#?}"));
    assert_eq!(answer["success"], false);
    assert_eq!(
        answer["message"],
        "Gauge was not started: `mvn -q test-compile gauge:classpath -DspecsDir=pom.xml` exited \
         with code 1."
    );
    let console = console(&seen);
    assert!(
        console.contains(&"stdout: [ERROR] COMPILATION ERROR :".to_string())
            && console.contains(
                &"stderr: e: file:///p/src/test/kotlin/A.kt:3:1 Unresolved reference".to_string()
            ),
        "{console:#?}"
    );
    assert!(!dir.path().join("bin/gauge-call").exists());
    let disconnect = session.request("disconnect", json!({}));
    session.until(response_to(disconnect));
    session.child.wait().unwrap();
}

#[test]
fn an_adapter_that_cannot_start_fails_what_it_left_unanswered_with_what_it_said() {
    let (dir, _project) = setup("#!/bin/sh\nexit 1\n");
    let adapter = dir.path().join("bin/no-java");
    script(
        &adapter,
        "#!/bin/sh\n\
         echo 'ERROR: JAVA_HOME is not set and no java command could be found in your PATH.' >&2\n\
         sleep 0.5\n\
         exit 1\n",
    );
    let mut session = Session::start(dir.path(), &adapter);
    let initialize = session.request("initialize", json!({}));
    let seen = session.until(event("terminated"));
    let answer = seen
        .iter()
        .find(|message| response_to(initialize)(message))
        .unwrap_or_else(|| panic!("{seen:#?}"));
    assert_eq!(answer["success"], false);
    assert_eq!(
        answer["message"],
        "The debug adapter stopped: ERROR: JAVA_HOME is not set and no java command could be \
         found in your PATH."
    );
    drop(session.input);
    session.child.wait().unwrap();
}

#[test]
fn a_stop_while_gauge_runs_ends_gauge_too() {
    let (dir, project) = setup("#!/bin/sh\necho '/p/target/test-classes'\n");
    let mut session = Session::start(dir.path(), &dir.path().join("bin/adapter"));
    let initialize = session.request("initialize", json!({}));
    session.until(response_to(initialize));
    let launch = session.request("launch", json!({"args": [], "cwd": project}));
    session.request("configurationDone", json!({}));
    session.until(response_to(launch));
    let gauge = fs::read_to_string(dir.path().join("bin/gauge-pid")).unwrap();
    let alive = || {
        Command::new("kill")
            .args(["-0", gauge.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(), "Gauge has not started");
    let disconnect = session.request("disconnect", json!({"terminateDebuggee": true}));
    session.until(response_to(disconnect));
    session.child.wait().unwrap();
    // Gauge, waiting for `release` that never comes, is gone at once.
    assert!(!alive(), "Gauge is still running");
    assert!(!dir.path().join("bin/release").exists());
}
