//! `gauge-kotlin-helper debug --adapter <command>`: the debug adapter Zed
//! starts for a Gauge debug task.
//!
//! Gauge's Java runner waits for a debugger when GAUGE_DEBUG_OPTS names a
//! port: it starts its JVM suspended, listening there. The debugger is the
//! JVM debug adapter `<command>` (the Kotlin debug adapter), which can attach
//! to that JVM but cannot start Gauge. So the helper stands between Zed and
//! that adapter and passes the Debug Adapter Protocol through, except:
//!
//! - Zed's `launch`, with the arguments, folder and environment of a run
//!   task, compiles the project and starts `gauge run` as the run task does
//!   ([`run::gauge`]), with a free port in GAUGE_DEBUG_OPTS. When the
//!   runner's JVM says it listens, the adapter is asked to `attach` to it in
//!   the launch's place, and its answer is the launch's.
//! - What the build tool and Gauge print goes to Zed's debug console.
//! - `configurationDone` is answered at once. The adapter never answers it,
//!   and Zed shows no stop until it is answered.
//! - The adapter's `exited` and `terminated` are held back: Gauge goes on
//!   after its runner's JVM ends (the report, the summary), and the session
//!   ends when Gauge does, with Gauge's exit code.
//! - `disconnect` (Zed's stop) is answered by the helper, which then ends
//!   its process group: the build tool, Gauge, its runner, the adapter and
//!   itself. The adapter alone would leave the run going without a debugger.
//! - When the adapter ends, the requests it left unanswered fail, with the
//!   last line it printed, and the session ends.

use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;

use serde_json::{Value, json};

use crate::lsp::{read_message, write_message};
use crate::run::{self, Report};

/// What the JVM prints when it listens for a debugger, before the port.
const LISTENING: &str = "Listening for transport dt_socket at address:";

/// Where the runner's JVM listens: `GAUGE_DEBUG_OPTS` names only the port,
/// and the JVM then listens on the loopback address.
const HOST: &str = "127.0.0.1";

/// How long the adapter tries to connect to the listening JVM, in
/// milliseconds.
const ATTACH_TIMEOUT: u64 = 10_000;

/// The debug session: the two ends the helper writes to, and what it keeps
/// of the requests between them.
struct Session {
    zed: Mutex<io::Stdout>,
    adapter: Mutex<ChildStdin>,
    /// The requests passed to the adapter that it has not answered, with
    /// their commands.
    pending: Mutex<HashMap<u64, String>>,
    /// The `configurationDone` requests the helper answered itself.
    answered: Mutex<HashSet<u64>>,
    /// The launch that is not answered yet, which the adapter's answer to
    /// the attach in its place answers.
    launch: Mutex<Option<u64>>,
    /// The last line the adapter printed on its standard error.
    adapter_said: Mutex<Option<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Session {
    fn to_zed(&self, message: &Value) {
        write_body(&mut *lock(&self.zed), message.to_string().as_bytes());
    }

    fn to_adapter(&self, message: &Value) {
        if message["type"] == "request"
            && let (Some(seq), Some(command)) =
                (message["seq"].as_u64(), message["command"].as_str())
        {
            lock(&self.pending).insert(seq, command.to_string());
        }
        write_body(&mut *lock(&self.adapter), message.to_string().as_bytes());
    }

    /// A line in Zed's debug console.
    fn say(&self, category: &str, line: &str) {
        self.to_zed(&json!({
            "seq": 0,
            "type": "event",
            "event": "output",
            "body": {"category": category, "output": format!("{line}\n")},
        }));
    }

    fn answer(&self, request: u64, command: &str, error: Option<&str>) {
        let mut response = json!({
            "seq": 0,
            "type": "response",
            "request_seq": request,
            "command": command,
            "success": error.is_none(),
        });
        if let Some(error) = error {
            response["message"] = error.into();
        }
        self.to_zed(&response);
    }

    /// Answers the launch, if it is not answered yet, with `error`.
    fn fail_launch(&self, error: &str) {
        if let Some(launch) = lock(&self.launch).take() {
            self.answer(launch, "launch", Some(error));
        }
    }

    fn event(&self, event: &str, body: Option<Value>) {
        let mut message = json!({"seq": 0, "type": "event", "event": event});
        if let Some(body) = body {
            message["body"] = body;
        }
        self.to_zed(&message);
    }
}

/// Writes one message; a write that fails means Zed or the adapter has
/// gone, which the reading side sees too.
fn write_body(output: &mut impl Write, body: &[u8]) {
    let header = format!("Content-Length: {}\r\n\r\n", body.len());
    let _ = write_message(output, header.as_bytes(), body);
}

/// Zed's debug console as the place a run says what it does.
struct Console {
    session: Arc<Session>,
    last_error: Mutex<Option<String>>,
}

impl Console {
    fn new(session: &Arc<Session>) -> Console {
        Console {
            session: Arc::clone(session),
            last_error: Mutex::new(None),
        }
    }
}

impl Report for Console {
    fn out(&self, line: &str) {
        self.session.say("stdout", line);
    }

    fn err(&self, line: &str) {
        self.session.say("stderr", line);
        *lock(&self.last_error) = Some(line.to_string());
    }

    fn terminal(&self) -> bool {
        false
    }
}

/// Serves one debug session on standard input and output, with the JVM
/// debug adapter `adapter`.
pub fn debug(adapter: &str) -> ExitCode {
    // Zed starts a debug adapter in a session of its own and stops it by
    // killing that session's process group. The helper leads a group in any
    // case, so that it can end everything it started with it.
    // SAFETY: setpgid(2) takes plain integers and touches no memory. It
    // fails, harmlessly, for a session leader, which leads its group already.
    unsafe { libc::setpgid(0, 0) };
    let mut child = match Command::new(adapter)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("The debug adapter {adapter} could not be started ({error}).");
            return ExitCode::FAILURE;
        }
    };
    let session = Arc::new(Session {
        zed: Mutex::new(io::stdout()),
        adapter: Mutex::new(child.stdin.take().expect("the adapter's input is piped")),
        pending: Mutex::default(),
        answered: Mutex::default(),
        launch: Mutex::default(),
        adapter_said: Mutex::default(),
    });
    let errors = child.stderr.take().expect("the adapter's errors are piped");
    let said = thread::spawn({
        let session = Arc::clone(&session);
        move || {
            run::each_line(errors, |line| {
                session.say("stderr", line);
                *lock(&session.adapter_said) = Some(line.to_string());
            });
        }
    });
    let output = child.stdout.take().expect("the adapter's output is piped");
    thread::spawn({
        let session = Arc::clone(&session);
        move || from_adapter(&session, output, said)
    });
    let mut input = BufReader::new(io::stdin().lock());
    while let Ok(Some(message)) = read_message(&mut input) {
        let Ok(message) = serde_json::from_slice::<Value>(&message.body) else {
            continue;
        };
        let request = (message["type"] == "request")
            .then(|| message["seq"].as_u64())
            .flatten();
        match (request, message["command"].as_str()) {
            (Some(seq), Some("launch")) => {
                *lock(&session.launch) = Some(seq);
                let session = Arc::clone(&session);
                thread::spawn(move || launch(&session, seq, &message["arguments"]));
            }
            (Some(seq), Some("configurationDone")) => {
                lock(&session.answered).insert(seq);
                session.to_adapter(&message);
                session.answer(seq, "configurationDone", None);
            }
            (Some(seq), Some(command @ ("disconnect" | "terminate"))) => {
                session.answer(seq, command, None);
                break;
            }
            _ => session.to_adapter(&message),
        }
    }
    end_group();
    ExitCode::SUCCESS
}

/// Passes what the adapter sends on to Zed, but what the helper answers or
/// reports itself; when the adapter ends, fails what it left unanswered and
/// ends the session.
fn from_adapter(session: &Session, output: ChildStdout, said: thread::JoinHandle<()>) {
    let mut input = BufReader::new(output);
    while let Ok(Some(message)) = read_message(&mut input) {
        let Ok(mut message) = serde_json::from_slice::<Value>(&message.body) else {
            continue;
        };
        match message["type"].as_str() {
            Some("event") if matches!(message["event"].as_str(), Some("exited" | "terminated")) => {
                continue;
            }
            Some("response") => {
                let request = message["request_seq"].as_u64();
                if let Some(request) = request {
                    lock(&session.pending).remove(&request);
                    if lock(&session.answered).contains(&request) {
                        continue;
                    }
                }
                let mut launch = lock(&session.launch);
                if request.is_some() && request == *launch {
                    message["command"] = "launch".into();
                    *launch = None;
                }
            }
            _ => {}
        }
        session.to_zed(&message);
    }
    // What it printed last before it ended.
    let _ = said.join();
    let said = lock(&session.adapter_said).clone();
    let error = format!(
        "The debug adapter stopped{}",
        said.map_or_else(|| ".".to_string(), |said| format!(": {said}"))
    );
    let mut pending: HashMap<u64, String> = lock(&session.pending).drain().collect();
    // The attach in the launch's place is answered as the launch.
    if let Some(launch) = *lock(&session.launch) {
        pending.remove(&launch);
    }
    for (request, command) in pending {
        session.answer(request, &command, Some(&error));
    }
    session.fail_launch(&error);
    session.event("terminated", None);
}

/// Compiles the project and starts Gauge as the run task with `arguments`
/// would, with a free port in GAUGE_DEBUG_OPTS, and has the adapter attach
/// to the runner's JVM when it listens. Ends the session when Gauge ends.
fn launch(session: &Arc<Session>, seq: u64, arguments: &Value) {
    let console = Console::new(session);
    let fail = |error: Option<String>| {
        session.fail_launch(error.as_deref().unwrap_or("Gauge was not started."));
        session.event("terminated", None);
    };
    let args: Vec<String> = arguments["args"]
        .as_array()
        .map(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let here = match arguments["cwd"].as_str() {
        Some(cwd) => PathBuf::from(cwd),
        None => match std::env::current_dir() {
            Ok(here) => here,
            Err(error) => {
                return fail(Some(format!(
                    "Gauge was not started: the working directory cannot be read ({error})."
                )));
            }
        },
    };
    // The task's environment, which a run task's terminal has: for the
    // build tool too.
    let env: Vec<(String, String)> = arguments["env"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_string())))
        .collect();
    let (mut gauge, project) = match run::gauge(&args, &env, &here, &console) {
        Ok(prepared) => prepared,
        Err(_) => return fail(lock(&console.last_error).take()),
    };
    let port = match TcpListener::bind((HOST, 0)).and_then(|socket| socket.local_addr()) {
        Ok(address) => address.port(),
        Err(error) => {
            return fail(Some(format!(
                "Gauge was not started: no port is free for the debugger ({error})."
            )));
        }
    };
    let mut child = match gauge
        .env("GAUGE_DEBUG_OPTS", port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            let error = format!("Gauge was not started: `gauge` could not be run ({error}).");
            console.err(&error);
            return fail(Some(error));
        }
    };
    let (ready, listening) = mpsc::channel();
    let stdout = child.stdout.take().expect("Gauge's output is piped");
    let stderr = child.stderr.take().expect("Gauge's errors are piped");
    thread::spawn({
        let session = Arc::clone(session);
        move || {
            let console = Console::new(&session);
            thread::scope(|scope| {
                scope.spawn(|| run::each_line(stderr, |line| console.err(line)));
                run::each_line(stdout, |line| {
                    console.out(line);
                    if line.contains(LISTENING) {
                        let _ = ready.send(true);
                    }
                });
            });
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = ready.send(false);
            session.event("exited", Some(json!({"exitCode": code.unwrap_or(1)})));
            session.event("terminated", None);
        }
    });
    if listening.recv() == Ok(true) {
        session.to_adapter(&json!({
            "seq": seq,
            "type": "request",
            "command": "attach",
            "arguments": attach(&project, port),
        }));
    } else {
        session.fail_launch("Gauge ended before its Java runner waited for the debugger.");
    }
}

/// What the Kotlin debug adapter needs to attach to the runner's JVM on
/// `port`: the project's folder, below which it finds the sources.
fn attach(project: &Path, port: u16) -> Value {
    json!({
        "projectRoot": project,
        "hostName": HOST,
        "port": port,
        "timeout": ATTACH_TIMEOUT,
    })
}

/// Ends the helper's process group, the helper included: the build tool,
/// Gauge and its runner, and the adapter.
fn end_group() {
    // SAFETY: these take and give plain integers and touch no memory.
    unsafe {
        let me = libc::getpid();
        if libc::getpgrp() == me {
            libc::killpg(me, libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_adapter_attaches_on_the_loopback_address_below_the_project() {
        assert_eq!(
            attach(Path::new("/p"), 5005),
            json!({"projectRoot": "/p", "hostName": "127.0.0.1", "port": 5005, "timeout": 10000})
        );
    }
}
