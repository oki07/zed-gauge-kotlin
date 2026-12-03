//! `lsp`: stands between Zed and `gauge daemon --lsp`.
//!
//! Every message is passed on unchanged, byte for byte, and written to the
//! log with its direction: whole up to [`LOGGED_BYTES`], cut there when it
//! is longer. An answer of the daemon's is logged with the time the request
//! waited for it. The exceptions are a completion on a line with
//! characters outside ASCII, whose columns the editor and Gauge count in
//! different units ([`columns`]): the daemon gets the request, and the
//! editor the answer, in its own count; a completion answer that Zed is to
//! be given as it is to show it: a step's list narrowed, an error as an
//! empty list, an item with an empty label left out ([`completion`]); a
//! diagnostic the daemon ends on line -1, which the editor would refuse
//! with every other diagnostic of its file ([`ranges`]); the code lenses
//! that run or debug a specification, which Zed cannot carry out, left
//! out ([`lenses`]); an answer to a rename, whose edits to specifications
//! and concepts end where the step ends as written ([`rename`]); an answer
//! to a code action request with the caret in a parameter, which gets the
//! helper's own action ([`convert`]), and one on a step that has no
//! implementation, whose Gauge command is replaced by the helper's quick
//! fixes ([`implement`]); a diagnostic that holds the function Gauge
//! suggests for such a step, which the editor keeps in its `data` instead
//! of its `code`, and a code action request, which gives the daemon that
//! function back in `code` and only the diagnostics on the line where its
//! range starts; and the daemon's answer to `initialize`, which
//! also declares the folding ranges, the references and the preparation of
//! a rename that the helper gives itself ([`folding`], [`references`],
//! [`rename`]), and the command of its quick fixes. The log shows each as
//! received and as passed on. Requests for folding ranges and to prepare a
//! rename, and the editor's requests about a Kotlin document, are answered
//! by the helper and do not reach the daemon, nor does a rename while a
//! specification or a concept is not saved, which the helper refuses when
//! the editor prepares it, and again when it comes. A
//! request for references, also in a Kotlin document, is answered
//! by the helper from what it asks the daemon itself, under ids of its own
//! whose answers the editor does not get; so is the command of the quick
//! fixes, which also asks the editor to open a file and to edit it.
//!
//! The project's concept files, which the quick fixes and the actions that
//! extract a concept offer, are asked for once, before the editor's
//! `initialized` reaches the daemon, and are otherwise taken from the
//! daemon's diagnostics ([`Session::concept_files`]): two requests that
//! have Gauge list them at once can stop it.
//!
//! A rename walks the project for its concept files too, as each of the
//! daemon's validations does, and Gauge validates on its own after each
//! notice of a document. So a rename waits until the daemon has finished
//! validating ([`Session::validating`]), and a notice, the editor's or the
//! helper's own, waits while a rename is in flight; each held message holds
//! the editor's next ones behind it.
//!
//! When the daemon stops without the editor having asked it to, the helper
//! answers the requests it left unanswered with an error, starts it again
//! and brings it to where the editor left the one before (see [`Session`]),
//! so that Gauge's features come back without the editor doing anything.
//!
//! When the daemon cannot be started, the helper shows the editor why, as
//! an error message, and exits. When Gauge is older than the oldest this
//! extension supports, it shows the editor that too, and runs it all the
//! same; and when the Gauge home the editor's settings name is not a folder,
//! it shows that, and runs Gauge with the user's own Gauge home. When the daemon exits with an error, unasked, after it printed
//! something, the helper shows the editor what it printed, and where to
//! report it, before it starts it again.
//!
//! Meanwhile it reads the steps of the project's libraries from its
//! classpath ([`library`]), tells the daemon when they changed, as an
//! editor tells it of a changed file, so that it validates the
//! specifications again, and shows the editor why when the build tool gives
//! no classpath. A definition the daemon places inside a library's JAR is
//! answered with what Zed can open.

use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, ExitCode, ExitStatus};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::api::Api;
use crate::columns;
use crate::completion;
use crate::concept;
use crate::convert;
use crate::daemon::{self, Daemon, Versions};
use crate::extract;
use crate::folding;
use crate::gauge_home::{self, GaugeHome};
use crate::implement;
use crate::kotlin_files::{self, KotlinFiles};
use crate::lenses;
use crate::library::{self, Told};
use crate::log::Log;
use crate::ranges;
use crate::references;
use crate::rename;
use crate::router::{path_of, uri_of};
use crate::session::{REPLAY_INITIALIZE_ID, SERVER_CANCELLED, Session};
use crate::version;

/// How long the daemon is given to exit by itself after the editor has
/// closed the connection, before it and what it started are stopped.
const DAEMON_EXIT_GRACE: Duration = Duration::from_secs(1);

/// The daemon is started again at most this many times within
/// [`RESTART_WINDOW`] on the helper's own account, with no document changed
/// by the editor since the one before had them: one that stops more often
/// has something that makes it stop every time, and starting it again would
/// only repeat that. Starts that follow a change of the editor's are paced
/// by the user and not counted.
const RESTART_LIMIT: usize = 5;
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// A daemon started again that stops within this time after it started, on
/// documents the editor has not changed since it was given them, stopped on
/// them, as Gauge's parser does on some text: it is started again only when
/// the editor changes a document. A daemon that answered initialize and ran
/// this long has come back, and a report after it is shown even when it
/// reads as the last one did.
const SETTLED: Duration = Duration::from_secs(10);

/// How often the editor's requests are answered while no daemon runs and
/// the helper waits for a change of a document.
const WAIT_POLL: Duration = Duration::from_millis(50);

/// How long Gauge is given to tell its version before it is stopped and the
/// daemon started without it. Gauge tells it at once.
const VERSION_TIME_LIMIT: Duration = Duration::from_secs(5);

/// How long the rest of what a daemon printed is waited for after it exited.
const PRINTED_GRACE: Duration = Duration::from_secs(1);

/// How much of a message the log keeps: its id, its method and the document
/// it is about, but not the whole text of the document that Zed sends on
/// every change.
const LOGGED_BYTES: usize = 500;

/// How long the editor is given to answer one of the helper's requests: to
/// open a file, or to edit one.
const EDITOR_ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// How long after its last notice, or the end of its last validation, the
/// daemon is taken to have finished validating when its diagnostics have
/// not said so ([`Session::validating`]): a validation that ends with no
/// diagnostics to publish, or one more than Gauge was taken to owe. One
/// takes some tens of milliseconds on the projects tried.
const VALIDATION_LIMIT: Duration = Duration::from_secs(5);

/// What the two directions share.
struct Shared {
    /// The running daemon's input. Held while a message of the editor's is
    /// noted and written to it, and for the whole of a restart, so that each
    /// message goes either to the daemon that stopped, and is part of the
    /// replay, or to the new one after the replay.
    to_daemon: Mutex<Option<ChildStdin>>,
    /// Held only briefly, never while a pipe is read or written.
    state: Mutex<State>,
    /// Told, with `state`, when what a rename or a notice waits for may have
    /// come: diagnostics of the daemon's, an answer to a rename, a daemon
    /// stopped ([`hold_for_walks`]).
    settled: Condvar,
    /// The project's folder, where the daemon runs.
    project: PathBuf,
    /// The Gauge executable the editor's settings name; `None`: `gauge` on
    /// PATH.
    gauge: Option<PathBuf>,
}

struct State {
    session: Session,
    daemon: Daemon,
    /// While no daemon runs until the editor changes a document: where the
    /// change is told, with where to say that the daemon's input is held for
    /// the next daemon.
    waiting: Option<Sender<Sender<()>>>,
    /// The notice that the library steps changed, held until the editor's
    /// `initialized` has reached the daemon ([`library_changed`]).
    library_notice: Option<Value>,
    /// A rename of the editor's waits for the daemon to finish validating
    /// ([`hold_for_walks`]).
    rename_waiting: bool,
}

impl State {
    /// Whether a rename of the editor's waits or is in flight: a notice
    /// that has the daemon validate, and so walk the project, waits.
    fn renaming(&self) -> bool {
        self.rename_waiting || self.session.renaming()
    }
}

/// What the helper waits for while it starts, and then the editor's
/// messages, which are read from the start, so that the helper sees the
/// editor leave whatever it waits for.
enum Event {
    /// One of the editor's messages, or `None` when the editor left.
    Editor(Option<Message>),
    Version(Result<String, String>),
}

/// Runs the daemon with `gauge`, the executable the editor's settings name,
/// or `gauge` on PATH when they name none.
pub fn run(gauge: Option<PathBuf>) -> ExitCode {
    let gauge = gauge.as_deref();
    let project = match working_directory() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("gauge-kotlin-helper: cannot read the current directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let log = Log::open(&project);
    log.line(&format!(
        "helper {} started in {}",
        env!("CARGO_PKG_VERSION"),
        project.display()
    ));
    // When the settings name a Gauge home that is not a folder, the user is
    // told so once the editor has asked something, and not again when the
    // daemon is started again.
    let (users, unusable_home) = gauge_home::users();
    if let Some(message) = &unusable_home {
        log.line(message);
        eprintln!("gauge-kotlin-helper: {message}");
    }
    let made = match &users {
        Ok(users) => GaugeHome::make(users),
        Err(error) => Err(io::Error::new(error.kind(), error.to_string())),
    };
    // Kept until the helper exits, for every daemon it starts.
    let gauge_home = match made {
        Ok(home) => {
            log.line(&format!(
                "the daemon's Gauge home, which links the configuration and plugins of {} \
                 and names this helper as the Java runner: {}",
                home.users().display(),
                home.path().display()
            ));
            Some(home)
        }
        Err(error) => {
            let message = format!(
                "cannot make the daemon's Gauge home: {error}; Gauge's Java runner is used, \
                 which finds no Kotlin step"
            );
            log.line(&message);
            eprintln!("gauge-kotlin-helper: {message}");
            None
        }
    };
    let users = users.ok();
    let gauge_home = gauge_home
        .as_ref()
        .map(GaugeHome::path)
        .or(users.as_deref());
    let kotlin = KotlinFiles::start(project.clone(), log.clone());

    let (events, from_editor_and_gauge) = mpsc::channel();
    let asked = format!(
        "{} --version --machine-readable",
        gauge.unwrap_or(Path::new("gauge")).display()
    );
    let query = version::Query::start(gauge, users.as_deref(), {
        let events = events.clone();
        move |answer| {
            let _ = events.send(Event::Version(answer));
        }
    });
    thread::spawn({
        let log = log.clone();
        move || read_editor(&events, &log)
    });
    // Nothing is sent to the editor before its first message, initialize:
    // an editor shows a server's messages only from then on.
    let Some((first, early, version)) = first_and_version(&from_editor_and_gauge, &query) else {
        query.stop();
        log.line("the editor closed the connection before the daemon was started");
        return ExitCode::FAILURE;
    };
    let (version, unsupported) = check_version(&asked, version, &log);
    let versions = Versions {
        editor: editor_of(&first.body),
        gauge: version,
    };
    let mut to_editor = ToEditor::new(io::stdout());
    let (daemon, to_daemon, from_daemon) = match start(gauge, gauge_home, &log) {
        Ok(started) => started,
        Err(message) => {
            log.line(&format!("zed -> helper {}", logged(&first.body)));
            for message in unusable_home.iter().chain([&message]) {
                show(&mut to_editor, message, &log);
            }
            return ExitCode::FAILURE;
        }
    };
    let shared = Arc::new(Shared {
        to_daemon: Mutex::new(Some(to_daemon)),
        state: Mutex::new(State {
            session: Session::default(),
            daemon,
            waiting: None,
            library_notice: None,
            rename_waiting: false,
        }),
        settled: Condvar::new(),
        project: project.clone(),
        gauge: gauge.map(Path::to_path_buf),
    });
    for message in std::iter::once(&first).chain(&early) {
        from_editor_one(&shared, &kotlin, &mut to_editor, message, &log);
    }
    // Shown once: not again when the daemon is started again.
    for message in unusable_home.iter().chain(&unsupported) {
        show(&mut to_editor, message, &log);
    }
    // Kept until the helper exits, which stops a build tool it still asks.
    let _library = library::Watcher::start(project.clone(), log.clone(), {
        let shared = Arc::clone(&shared);
        let to_editor = to_editor.clone();
        let log = log.clone();
        move |told| match told {
            Told::Changed(file) => library_changed(&shared, &file, &log),
            Told::Failed(message) => show_as(&mut to_editor.clone(), WARNING, &message, &log),
        }
    });
    thread::spawn({
        let shared = Arc::clone(&shared);
        let to_editor = to_editor.clone();
        let log = log.clone();
        move || from_editor(shared, kotlin, to_editor, from_editor_and_gauge, log)
    });

    let mut from_daemon = BufReader::new(from_daemon);
    // When the daemon was started again on the helper's own account, within
    // the last RESTART_WINDOW.
    let mut restarts = VecDeque::new();
    // The running daemon: whether it is the first, when it started, and how
    // many document changes the editor had made when it was given the
    // documents; `None` when it stopped before it was given them.
    let mut first = true;
    let mut started = Instant::now();
    let mut given = Some(0);
    // The last report shown, not shown again until a daemon has come back.
    let mut last_report: Option<String> = None;
    loop {
        if let Err(error) = from_daemon_to_editor(&mut from_daemon, &mut to_editor, &shared, &log) {
            log.line(&format!(
                "passing on the daemon's messages stopped: {error}"
            ));
        }
        let (mut status, mut printed) = stopped(&shared, &log);
        // Held until a daemon started again is up: the editor's messages
        // wait for it.
        let mut to_daemon = lock(&shared.to_daemon);
        loop {
            let (leaving, ready) = {
                let state = lock(&shared.state);
                (state.session.closing, state.session.ready)
            };
            // Nothing is shown when the editor is leaving, which stops the
            // daemon.
            if leaving {
                return exit_code(status);
            }
            if ready && started.elapsed() >= SETTLED {
                last_report = None;
            }
            let report = daemon::exit_report(status, &printed, &versions);
            if let Some(report) = &report
                && last_report.as_ref() != Some(report)
            {
                log.line(&format!(
                    "the daemon exited with an error; the editor is shown {}",
                    Value::String(report.clone())
                ));
                show(&mut to_editor, report, &log);
                last_report = Some(report.clone());
            }
            let mut state = lock(&shared.state);
            if state.session.closing {
                return exit_code(status);
            }
            // A first daemon that stops before it answered initialize cannot
            // start in this project. One started again that does so was
            // stopped while it started, and is started again below.
            if first && !state.session.ready {
                drop(state);
                if report.is_none() {
                    let told = daemon::stopped_before_it_started(gauge, status, &project);
                    log.line(&told);
                    show(&mut to_editor, &told, &log);
                }
                log.line(
                    "the daemon stopped before it answered initialize; it is not started again",
                );
                return ExitCode::FAILURE;
            }
            let changed = given.is_some_and(|given| state.session.document_changes != given);
            if !first && given.is_some() && !changed && started.elapsed() < SETTLED {
                log.line(
                    "the daemon started again stopped on the documents it was given, which the \
                     editor has not changed since; it is started again when the editor changes one",
                );
                let (waiting, changes) = mpsc::channel();
                state.waiting = Some(waiting);
                drop(state);
                // The editor's messages are noted meanwhile, for the next
                // daemon.
                *to_daemon = None;
                drop(to_daemon);
                let Some(held) = wait_for_change(&shared, &changes, &mut to_editor, &log) else {
                    return exit_code(status);
                };
                to_daemon = held;
                state = lock(&shared.state);
                if state.session.closing {
                    return exit_code(status);
                }
                log.line("the editor changed a document; starting the daemon again");
            } else if changed {
                log.line("the editor did not ask the daemon to stop; starting it again");
                log.line(
                    "the editor changed a document since the daemon was given them, so this \
                     start is not counted",
                );
            } else {
                restarts.retain(|at: &Instant| at.elapsed() < RESTART_WINDOW);
                if restarts.len() >= RESTART_LIMIT {
                    log.line(&format!(
                        "the daemon was started again {RESTART_LIMIT} times within {} s; \
                         it is not started again",
                        RESTART_WINDOW.as_secs()
                    ));
                    return ExitCode::FAILURE;
                }
                restarts.push_back(Instant::now());
                log.line("the editor did not ask the daemon to stop; starting it again");
            }
            first = false;
            let answers = state.session.daemon_stopped();
            shared.settled.notify_all();
            let (daemon, mut input, output) = match start(gauge, gauge_home, &log) {
                Ok(started) => started,
                Err(message) => {
                    show(&mut to_editor, &message, &log);
                    return ExitCode::FAILURE;
                }
            };
            state.daemon = daemon;
            started = Instant::now();
            let replay = state.session.replay();
            let changes = state.session.document_changes;
            drop(state);
            for answer in &answers {
                if let Err(error) = send(&mut to_editor, answer, "helper -> zed", &log) {
                    log.line(&format!("writing to the editor failed: {error}"));
                }
            }
            from_daemon = BufReader::new(output);
            let up = match replay {
                Some(replay) => bring_up(
                    replay,
                    &mut input,
                    &mut from_daemon,
                    &mut to_editor,
                    &shared,
                    &log,
                )
                .unwrap_or_else(|error| {
                    log.line(&format!("bringing the daemon up stopped: {error}"));
                    false
                }),
                None => true,
            };
            if up {
                given = Some(changes);
                *to_daemon = Some(input);
                break;
            }
            given = None;
            drop(input);
            (status, printed) = stopped(&shared, &log);
        }
    }
}

/// The current directory as the editor names it: `PWD`, which the editor's
/// environment sets, when it is this directory through links, as Gauge
/// takes it; else the directory with its links resolved. The editor names
/// the project's documents in the same way.
fn working_directory() -> io::Result<PathBuf> {
    let resolved = std::env::current_dir()?;
    let named = std::env::var_os("PWD")
        .map(PathBuf::from)
        .filter(|named| named.is_absolute())
        .filter(|named| std::fs::canonicalize(named).ok() == std::fs::canonicalize(&resolved).ok());
    Ok(named.unwrap_or(resolved))
}

/// Waits, with no daemon running, until the editor changes a document, as
/// told on `changes`. Meanwhile its requests are answered as those a daemon
/// left when it stopped. Gives the daemon's input, held, so that the
/// editor's messages after the change wait for the next daemon; `None` when
/// the editor left first.
fn wait_for_change<'a>(
    shared: &'a Shared,
    changes: &Receiver<Sender<()>>,
    to_editor: &mut impl Write,
    log: &Log,
) -> Option<MutexGuard<'a, Option<ChildStdin>>> {
    loop {
        match changes.recv_timeout(WAIT_POLL) {
            Ok(held) => {
                let to_daemon = lock(&shared.to_daemon);
                let _ = held.send(());
                return Some(to_daemon);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return None,
        }
        let (answers, closing) = {
            let mut state = lock(&shared.state);
            (state.session.daemon_stopped(), state.session.closing)
        };
        shared.settled.notify_all();
        for answer in &answers {
            if let Err(error) = send(to_editor, answer, "helper -> zed", log) {
                log.line(&format!("writing to the editor failed: {error}"));
            }
        }
        if closing {
            lock(&shared.state).waiting = None;
            return None;
        }
    }
}

/// Waits for the daemon to exit, logs how it did, and stops its runner if
/// that outlived it. Gives how it exited and what it printed besides the
/// protocol, with the error it logged last if that was the last thing it
/// sent.
fn stopped(shared: &Shared, log: &Log) -> (ExitStatus, String) {
    let status = wait(shared);
    log.line(&format!("the daemon exited: {status}"));
    let (printed, last_logged_error) = {
        let mut state = lock(&shared.state);
        state.daemon.kill_group();
        (
            state.daemon.printed(),
            state.session.last_logged_error.take(),
        )
    };
    let mut printed = printed.text(PRINTED_GRACE);
    if let Some(error) = last_logged_error {
        printed = format!("{printed}\n{error}");
    }
    (status, printed)
}

/// Starts the daemon, saying in the log what happened. When it cannot be
/// started, gives what the user is to be told.
fn start(
    gauge: Option<&Path>,
    gauge_home: Option<&Path>,
    log: &Log,
) -> Result<(Daemon, ChildStdin, ChildStdout), String> {
    match Daemon::start(gauge, gauge_home) {
        Ok((daemon, input, output)) => {
            log.line(&format!("started gauge daemon --lsp, pid {}", daemon.id()));
            Ok((daemon, input, output))
        }
        Err(error) => {
            let message = daemon::cannot_start(gauge, &error);
            log.line(&message);
            eprintln!("gauge-kotlin-helper: {message}");
            Err(message)
        }
    }
}

/// Reads the editor's messages for as long as it sends them, then says that
/// it left.
fn read_editor(events: &Sender<Event>, log: &Log) {
    let mut input = io::stdin().lock();
    loop {
        match read_message(&mut input) {
            Ok(Some(message)) => {
                if events.send(Event::Editor(Some(message))).is_err() {
                    return;
                }
            }
            Ok(None) => {
                log.line("the editor closed the connection");
                break;
            }
            Err(error) => {
                log.line(&format!("reading from the editor stopped: {error}"));
                break;
            }
        }
    }
    let _ = events.send(Event::Editor(None));
}

/// Waits for the editor's first message and Gauge's version, which is waited
/// for only until [`VERSION_TIME_LIMIT`] has passed since the helper asked.
/// Gives the first message, any the editor sent after it meanwhile, and the
/// version or why there is none; `None` when the editor left first.
fn first_and_version(
    events: &Receiver<Event>,
    query: &version::Query,
) -> Option<(Message, Vec<Message>, Result<String, String>)> {
    let deadline = Instant::now() + VERSION_TIME_LIMIT;
    let mut first = None;
    let mut early = Vec::new();
    let mut version = None;
    while first.is_none() || version.is_none() {
        let event = if version.is_some() {
            events.recv().ok()?
        } else {
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => {
                    query.stop();
                    version = Some(Err(format!(
                        "it did not answer within {} s and was stopped",
                        VERSION_TIME_LIMIT.as_secs()
                    )));
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        };
        match event {
            Event::Editor(Some(message)) if first.is_none() => first = Some(message),
            Event::Editor(Some(message)) => early.push(message),
            Event::Editor(None) => return None,
            Event::Version(answer) => version = Some(answer),
        }
    }
    Some((first?, early, version?))
}

/// Says in the log what was read of Gauge's version, when `asked`. Gives
/// it, and when the extension does not support it, what the user is to be
/// told.
fn check_version(
    asked: &str,
    version: Result<String, String>,
    log: &Log,
) -> (Option<String>, Option<String>) {
    let version = match version {
        Ok(version) => version,
        Err(reason) => {
            log.line(&format!("{asked} gave no version: {reason}"));
            return (None, None);
        }
    };
    log.line(&format!("{asked}: Gauge {version}"));
    let message = version::unsupported(&version);
    if let Some(message) = &message {
        log.line(message);
        eprintln!("gauge-kotlin-helper: {message}");
    }
    (Some(version), message)
}

/// The editor's name and version, from its `initialize`.
fn editor_of(initialize: &[u8]) -> Option<String> {
    let initialize = serde_json::from_slice::<Value>(initialize).ok()?;
    let client = &initialize["params"]["clientInfo"];
    let name = client["name"].as_str()?;
    Some(match client["version"].as_str() {
        Some(version) => format!("{name} {version}"),
        None => name.to_string(),
    })
}

/// The protocol's types of a message shown.
const ERROR: u8 = 1;
const WARNING: u8 = 2;

/// Shows the editor `message` as an error.
fn show(to_editor: &mut impl Write, message: &str, log: &Log) {
    show_as(to_editor, ERROR, message, log);
}

fn show_as(to_editor: &mut impl Write, kind: u8, message: &str, log: &Log) {
    let shown = json!({"jsonrpc": "2.0", "method": "window/showMessage",
                       "params": {"type": kind, "message": message}});
    if let Err(error) = send(to_editor, &shown, "helper -> zed", log) {
        log.line(&format!("writing to the editor failed: {error}"));
    }
}

/// Tells a running daemon that the library steps in `file` changed, as an
/// editor tells it of a changed file: Gauge then gives the runner the file
/// and validates the specifications again. A daemon that is starting reads
/// them when its runner starts. Until the editor's `initialized` has
/// reached the daemon the notice is held and sent after it: Gauge walks the
/// project for its concept files as it validates, and before then the
/// helper may be asking it to list them ([`list_concept_files`]). It also
/// waits while a rename waits or is in flight ([`send_notice`]).
fn library_changed(shared: &Shared, file: &Path, log: &Log) {
    let changed = json!({"jsonrpc": "2.0", "method": "workspace/didChangeWatchedFiles",
                         "params": {"changes": [{"uri": uri_of(file), "type": 2}]}});
    {
        let mut state = lock(&shared.state);
        if !state.session.ready {
            return;
        }
        if !state.session.initialized() {
            state.library_notice = Some(changed);
            return;
        }
    }
    send_notice(shared, &changed, log);
}

/// Sends the daemon `notice`, one of the helper's own, once no rename of
/// the editor's waits or is in flight: Gauge validates after a notice of a
/// document, walking the project as the rename does.
fn send_notice(shared: &Shared, notice: &Value, log: &Log) {
    let started = Instant::now();
    let mut waited = false;
    loop {
        let mut state = lock(&shared.state);
        while state.renaming() {
            waited = true;
            state = shared
                .settled
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        drop(state);
        let mut to_daemon = lock(&shared.to_daemon);
        let mut state = lock(&shared.state);
        if state.renaming() {
            continue;
        }
        let Some(daemon) = to_daemon.as_mut() else {
            return;
        };
        state.session.notice_sent(notice);
        drop(state);
        if waited {
            log.line(&format!(
                "a notice of the helper's was held {} ms, until Gauge answered a rename",
                started.elapsed().as_millis()
            ));
        }
        if let Err(error) = send(daemon, notice, "helper -> gauge", log) {
            log.line(&format!("writing to the daemon failed: {error}"));
        }
        return;
    }
}

/// Passes the editor's messages to the daemon until the editor closes the
/// connection, then lets the daemon go.
fn from_editor(
    shared: Arc<Shared>,
    kotlin: Arc<KotlinFiles>,
    mut to_editor: ToEditor,
    events: Receiver<Event>,
    log: Log,
) {
    loop {
        match events.recv() {
            Ok(Event::Editor(Some(message))) => {
                from_editor_one(&shared, &kotlin, &mut to_editor, &message, &log);
            }
            Ok(Event::Editor(None)) | Err(_) => break,
            // A version that came after its time limit.
            Ok(Event::Version(_)) => {}
        }
    }
    lock(&shared.state).session.closing = true;
    // The grace starts now, also when a restart is under way and holds the
    // daemon's input until the new daemon is up.
    let grace = thread::spawn({
        let shared = Arc::clone(&shared);
        move || stop_after_grace(&shared, &log)
    });
    // Closing the daemon's input asks it to exit.
    *lock(&shared.to_daemon) = None;
    let _ = grace.join();
}

/// Handles one of the editor's messages: answers a request about a Kotlin
/// document, and one for folding ranges or references, itself, and passes
/// anything else to the daemon. Notes what the message changes in the
/// project's Kotlin files.
fn from_editor_one(
    shared: &Arc<Shared>,
    kotlin: &Arc<KotlinFiles>,
    to_editor: &mut ToEditor,
    message: &Message,
    log: &Log,
) {
    let Ok(value) = serde_json::from_slice::<Value>(&message.body) else {
        pass_to_daemon(shared, message, Walks::Not, log);
        return;
    };
    if lock(&shared.state).session.editor_answered(&value) {
        log.line(&format!("zed -> helper {}", logged(&message.body)));
        return;
    }
    let text_of = |uri: &str| lock(&shared.state).session.text(uri).map(str::to_string);
    let answers = kotlin_files::answer(&value)
        .or_else(|| folding::answer(&value, text_of))
        .map(|answer| vec![answer])
        .or_else(|| rename::prepare(&value, text_of, || unsaved(shared)));
    match answers {
        Some(answers) => {
            log.line(&format!("zed -> helper {}", logged(&message.body)));
            for answer in answers {
                if let Err(error) = send(to_editor, &answer, "helper -> zed", log) {
                    log.line(&format!("writing to the editor failed: {error}"));
                }
            }
        }
        None if value["method"] == "textDocument/references" && value.get("id").is_some() => {
            log.line(&format!("zed -> helper {}", logged(&message.body)));
            find_uses(shared, kotlin, to_editor, value.clone(), log);
        }
        None if value["method"] == "textDocument/rename"
            && value.get("id").is_some()
            && let unsaved = unsaved(shared)
            && !unsaved.is_empty() =>
        {
            log.line(&format!("zed -> helper {}", logged(&message.body)));
            let (answer, shown) = rename::refused(&value, &unsaved);
            for message in [shown, answer] {
                if let Err(error) = send(to_editor, &message, "helper -> zed", log) {
                    log.line(&format!("writing to the editor failed: {error}"));
                }
            }
        }
        None if value["method"] == "workspace/executeCommand"
            && value.get("id").is_some()
            && implement::COMMANDS.contains(&value["params"]["command"].as_str().unwrap_or("")) =>
        {
            log.line(&format!("zed -> helper {}", logged(&message.body)));
            run_command(shared, to_editor, value.clone(), log);
        }
        None if value["method"] == "textDocument/rename" && value.get("id").is_some() => {
            pass_to_daemon(shared, message, Walks::Rename, log);
        }
        None => {
            list_concept_files(shared, &value, log);
            let walks = if Session::validated_after(&value) {
                Walks::Notice
            } else {
                Walks::Not
            };
            pass_to_daemon(shared, message, walks, log);
        }
    }
    kotlin.note(&value, to_editor);
}

/// The specifications and concepts the editor has open whose text is not
/// their file's ([`rename`]).
fn unsaved(shared: &Shared) -> Vec<String> {
    let state = lock(&shared.state);
    rename::unsaved(state.session.documents(), &shared.project)
}

/// Answers the editor's request for references, away from its other
/// messages, with what the helper asks the daemon ([`references`]); in a
/// Kotlin document, for the texts of the step function there.
fn find_uses(
    shared: &Arc<Shared>,
    kotlin: &Arc<KotlinFiles>,
    to_editor: &ToEditor,
    request: Value,
    log: &Log,
) {
    let kotlin = Arc::clone(kotlin);
    let shared = Arc::clone(shared);
    let mut to_editor = to_editor.clone();
    let log = log.clone();
    thread::spawn(move || {
        let mut daemon = Asking {
            shared: &shared,
            log: &log,
        };
        let id = &request["id"];
        let uses = match kotlin.values_at(&request["params"]) {
            Some(values) => references::uses_of(&mut daemon, &values),
            None => references::uses(&mut daemon, &request["params"]),
        };
        let answer = match uses {
            Some(uses) => json!({"jsonrpc": "2.0", "id": id, "result": uses}),
            None => json!({"jsonrpc": "2.0", "id": id, "error": {
                "code": SERVER_CANCELLED,
                "message": "Gauge stopped before it answered this request",
            }}),
        };
        if let Err(error) = send(&mut to_editor, &answer, "helper -> zed", &log) {
            log.line(&format!("writing to the editor failed: {error}"));
        }
    });
}

/// Runs the command of one of the helper's quick fixes, which create a
/// step implementation ([`implement`]) or a concept ([`concept`]), or of
/// its action that extracts a concept ([`extract`]), away from the editor's
/// other messages, whose answers it waits for.
fn run_command(shared: &Arc<Shared>, to_editor: &ToEditor, request: Value, log: &Log) {
    let shared = Arc::clone(shared);
    let to_editor = to_editor.clone();
    let log = log.clone();
    thread::spawn(move || {
        let mut daemon = Asking {
            shared: &shared,
            log: &log,
        };
        let mut editor = EditorAsking {
            shared: &shared,
            to_editor,
            log: &log,
            request: request["id"].clone(),
        };
        let arguments = &request["params"]["arguments"];
        if request["params"]["command"] == concept::COMMAND {
            let open = |path: &Path| {
                let state = lock(&shared.state);
                let (uri, text) = state.session.open_file(path)?;
                Some((uri.to_string(), text.to_string()))
            };
            concept::create(&mut daemon, &mut editor, arguments, open);
        } else if request["params"]["command"] == extract::COMMAND {
            let documents = Documents { shared: &shared };
            let start = || Api::start(shared.gauge.as_deref(), &shared.project, &log);
            extract::run(
                &mut daemon,
                &mut editor,
                &documents,
                &shared.project,
                arguments,
                start,
            );
        } else {
            implement::create(&mut daemon, &mut editor, arguments);
        }
    });
}

/// Asks the daemon for the project's concept files when `message`, one of
/// the editor's, is `initialized`, before the daemon gets it: from then on
/// it walks the project on its own as it validates it, and a listing asked
/// now walks alone ([`Session::concept_files`]). Not before the daemon has
/// answered `initialize`.
fn list_concept_files(shared: &Shared, message: &Value, log: &Log) {
    if message["method"] != "initialized" || !lock(&shared.state).session.ready {
        return;
    }
    let files = implementation_files(&mut Asking { shared, log }, true);
    lock(&shared.state).session.keep_concept_files(files);
}

/// The files a step implementation, or else a concept, can be added to, as
/// the daemon gives them; none when it gives none.
fn implementation_files(daemon: &mut impl references::Daemon, concept: bool) -> Vec<String> {
    daemon
        .ask("gauge/getImplFiles", json!({"concept": concept}))
        .and_then(|answer| answer["result"].as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|file| file.as_str().map(str::to_string))
        .collect()
}

/// The editor, asked by the helper itself while it runs the editor's
/// request `request`.
struct EditorAsking<'a> {
    shared: &'a Shared,
    to_editor: ToEditor,
    log: &'a Log,
    request: Value,
}

impl implement::Editor for EditorAsking<'_> {
    fn answer(&mut self, result: Value) {
        let answer = json!({"jsonrpc": "2.0", "id": self.request, "result": result});
        if let Err(error) = send(&mut self.to_editor, &answer, "helper -> zed", self.log) {
            self.log
                .line(&format!("writing to the editor failed: {error}"));
        }
    }

    fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
        let (answer, answered) = mpsc::channel();
        let id = lock(&self.shared.state).session.ask_editor(answer);
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        send(&mut self.to_editor, &request, "helper -> zed", self.log).ok()?;
        let answer = answered.recv_timeout(EDITOR_ANSWER_LIMIT).ok();
        if answer.is_none() {
            self.log.line(&format!(
                "the editor did not answer {id} within {} s",
                EDITOR_ANSWER_LIMIT.as_secs()
            ));
        }
        answer
    }

    fn show_error(&mut self, message: &str) {
        show(&mut self.to_editor, message, self.log);
    }
}

/// The editor's documents, as the session last heard of them.
struct Documents<'a> {
    shared: &'a Shared,
}

impl extract::Open for Documents<'_> {
    fn text(&self, uri: &str) -> Option<String> {
        lock(&self.shared.state)
            .session
            .text(uri)
            .map(str::to_string)
    }

    fn file(&self, path: &Path) -> Option<String> {
        let state = lock(&self.shared.state);
        state
            .session
            .open_file(path)
            .map(|(_, text)| text.to_string())
    }
}

/// The running daemon, asked by the helper itself.
struct Asking<'a> {
    shared: &'a Shared,
    log: &'a Log,
}

impl references::Daemon for Asking<'_> {
    fn ask(&mut self, method: &str, params: Value) -> Option<Value> {
        let (answer, answered) = mpsc::channel();
        {
            // Held while the request is noted and sent, as the editor's
            // are, so that it is either let go with the daemon that stopped
            // or sent to the next one.
            let mut to_daemon = lock(&self.shared.to_daemon);
            let daemon = to_daemon.as_mut()?;
            let id = lock(&self.shared.state).session.ask(answer);
            let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            send(daemon, &request, "helper -> gauge", self.log).ok()?;
        }
        answered.recv().ok()
    }

    fn tell(&mut self, method: &str, params: Value) {
        let notice = json!({"jsonrpc": "2.0", "method": method, "params": params});
        send_notice(self.shared, &notice, self.log);
    }
}

/// What one of the editor's messages is to the walks of the project that
/// the daemon makes for its concept files ([`hold_for_walks`]).
#[derive(Clone, Copy, PartialEq)]
enum Walks {
    /// A rename, which walks the project.
    Rename,
    /// A notice of a document, after which the daemon validates, walking
    /// the project.
    Notice,
    /// Neither.
    Not,
}

/// Takes the daemon's input for one of the editor's messages once what it
/// `walks` lets it go: a rename once the daemon has finished validating the
/// project, or [`VALIDATION_LIMIT`] after the daemon last did something
/// towards it, which then is taken to owe none
/// ([`Session::owe_no_validation`]); a notice once no rename is in flight.
/// Waits with the input
/// free, which a restart takes before it lets the waits go, and makes sure
/// again with it held.
fn hold_for_walks<'a>(
    shared: &'a Shared,
    walks: Walks,
    log: &Log,
) -> MutexGuard<'a, Option<ChildStdin>> {
    let started = Instant::now();
    // What the message waited for, when it did.
    let mut waited = None;
    if walks == Walks::Rename {
        lock(&shared.state).rename_waiting = true;
    }
    loop {
        let mut state = lock(&shared.state);
        match walks {
            Walks::Rename => {
                while let Some(left) = validation_left(&state.session) {
                    waited = Some("until Gauge finished validating the project");
                    state = shared
                        .settled
                        .wait_timeout(state, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
            Walks::Notice => {
                while state.session.renaming() {
                    waited = Some("until Gauge answered the rename");
                    state = shared
                        .settled
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
            Walks::Not => {}
        }
        drop(state);
        let to_daemon = lock(&shared.to_daemon);
        let mut state = lock(&shared.state);
        let wait = match walks {
            Walks::Rename => validation_left(&state.session).is_some(),
            Walks::Notice => state.session.renaming(),
            Walks::Not => false,
        };
        if wait {
            continue;
        }
        if let Some(until) = waited {
            let what = if walks == Walks::Rename {
                "the editor's rename"
            } else {
                "the editor's notice"
            };
            let until = if walks == Walks::Rename && state.session.validating().is_some() {
                format!(
                    "until Gauge had not said it finished validating the project for {} s",
                    VALIDATION_LIMIT.as_secs()
                )
            } else {
                until.to_string()
            };
            log.line(&format!(
                "held {what} {} ms, {until}",
                started.elapsed().as_millis()
            ));
        }
        if walks == Walks::Rename && state.session.validating().is_some() {
            // Let go by the time limit: what the count still holds is not
            // owed, or the next rename would wait for it too.
            state.session.owe_no_validation();
        }
        return to_daemon;
    }
}

/// How much longer a rename waits for the daemon to finish validating the
/// project ([`VALIDATION_LIMIT`]); `None` when it waits no more.
fn validation_left(session: &Session) -> Option<Duration> {
    let since = session.validating()?;
    VALIDATION_LIMIT
        .checked_sub(since.elapsed())
        .filter(|left| !left.is_zero())
}

/// Passes one of the editor's messages to the daemon, and notes what it
/// changes for a daemon started again. One that `walks` waits as
/// [`hold_for_walks`] says.
fn pass_to_daemon(shared: &Shared, message: &Message, walks: Walks, log: &Log) {
    log.line(&format!("zed -> gauge {}", logged(&message.body)));
    let mut to_daemon = hold_for_walks(shared, walks, log);
    let (for_daemon, held, library_notice) = {
        let mut state = lock(&shared.state);
        let changes = state.session.document_changes;
        let for_daemon = state.session.note_from_editor(&message.body);
        if walks == Walks::Rename {
            state.rename_waiting = false;
        }
        let library_notice = if state.session.initialized() {
            state.library_notice.take()
        } else {
            None
        };
        if let Some(notice) = &library_notice {
            state.session.notice_sent(notice);
        }
        let held = if state.session.document_changes == changes {
            None
        } else {
            // A change the helper waits for: the editor's next messages wait
            // for the daemon it starts now, as during any start.
            state.waiting.take().map(|waiting| {
                let (held, holding) = mpsc::channel();
                let _ = waiting.send(held);
                holding
            })
        };
        (for_daemon, held, library_notice)
    };
    if let Some(daemon) = to_daemon.as_mut() {
        // A daemon that has stopped takes nothing more; what this message
        // changed is replayed to the next one.
        let _ = match for_daemon {
            Some(message) => send(daemon, &message, "helper -> gauge", log),
            None => write_message(daemon, &message.header, &message.body),
        };
        if let Some(notice) = library_notice {
            let _ = send(daemon, &notice, "helper -> gauge", log);
        }
    }
    drop(to_daemon);
    if let Some(holding) = held {
        let _ = holding.recv();
    }
}

/// Gives the daemon a moment to exit after the editor closed the
/// connection, then stops it and every process it started.
fn stop_after_grace(shared: &Shared, log: &Log) {
    let deadline = Instant::now() + DAEMON_EXIT_GRACE;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = lock(&shared.state).daemon.try_wait() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    log.line("the daemon did not exit within a second after the editor left; stopping it");
    lock(&shared.state).daemon.kill_group();
}

/// Waits for the daemon without holding the lock, so that the other side can
/// still stop it.
fn wait(shared: &Shared) -> ExitStatus {
    loop {
        match lock(&shared.state).daemon.try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) => {}
            Err(error) => panic!("cannot wait for the daemon: {error}"),
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn exit_code(status: ExitStatus) -> ExitCode {
    match status.code() {
        Some(0) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Passes the daemon's messages to the editor until the daemon's output ends.
fn from_daemon_to_editor(
    input: &mut impl BufRead,
    output: &mut ToEditor,
    shared: &Arc<Shared>,
    log: &Log,
) -> io::Result<()> {
    while let Some(message) = read_from_daemon(input, shared)? {
        pass_on(&message, output, shared, log)?;
    }
    Ok(())
}

/// Reads one of the daemon's messages. Text that is not a message ends
/// them: a program that fails before it speaks the protocol prints such text
/// and exits. It is kept as printed, with the rest of the daemon's output.
fn read_from_daemon(input: &mut impl BufRead, shared: &Shared) -> io::Result<Option<Message>> {
    let error = match read_message(input) {
        Err(error) => error,
        read => return read,
    };
    if let Some(text) = not_a_message(&error) {
        let mut text = text.to_vec();
        let _ = input.read_to_end(&mut text);
        let printed = lock(&shared.state).daemon.printed();
        printed.add(&String::from_utf8_lossy(&text));
    }
    Err(error)
}

/// Passes one message of the daemon's to the editor.
fn pass_on(
    message: &Message,
    output: &mut ToEditor,
    shared: &Arc<Shared>,
    log: &Log,
) -> io::Result<()> {
    if lock(&shared.state).session.for_helper(&message.body) {
        log.line(&format!("gauge -> helper {}", logged(&message.body)));
        return Ok(());
    }
    let answered = lock(&shared.state).session.note_from_daemon(&message.body);
    // It may end a validation, or answer a rename.
    shared.settled.notify_all();
    if let Some(request) = &answered
        && let Some(asked) = &request.completion
        && let Ok(mut answer) = serde_json::from_slice::<Value>(&message.body)
    {
        let in_bytes = !asked.line.text.is_ascii();
        if in_bytes {
            columns::completion_answer(&mut answer, &asked.line);
        }
        if completion::answer(&mut answer, asked) || in_bytes {
            log.line(&format!(
                "gauge -> helper {} (answered in {} ms)",
                logged(&message.body),
                request.waited().as_millis()
            ));
            return send(output, &answer, "helper -> zed", log);
        }
    }
    if let Some(request) = &answered
        && request.method == "initialize"
        && let Ok(mut answer) = serde_json::from_slice::<Value>(&message.body)
        && folding::declare(&mut answer)
        && references::declare(&mut answer)
        && implement::declare(&mut answer)
        && rename::declare(&mut answer)
    {
        log.line(&format!(
            "gauge -> helper {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        ));
        return send(output, &answer, "helper -> zed", log);
    }
    if let Some(request) = &answered
        && request.method == "textDocument/rename"
        && let Ok(mut answer) = serde_json::from_slice::<Value>(&message.body)
        && rename::answer(&mut answer, |uri| {
            let open = lock(&shared.state).session.text(uri).map(str::to_string);
            open.or_else(|| std::fs::read_to_string(path_of(uri)?).ok())
        })
    {
        log.line(&format!(
            "gauge -> helper {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        ));
        return send(output, &answer, "helper -> zed", log);
    }
    if let Some(request) = &answered
        && request.method == "textDocument/codeLens"
        && let Ok(mut answer) = serde_json::from_slice::<Value>(&message.body)
        && lenses::answer(&mut answer)
    {
        log.line(&format!(
            "gauge -> helper {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        ));
        return send(output, &answer, "helper -> zed", log);
    }
    if let Some(request) = &answered
        && request.method == "textDocument/codeAction"
        && let Ok(answer) = serde_json::from_slice::<Value>(&message.body)
        && (!implement::stubs(&answer).is_empty() || request.extract.is_some())
    {
        log.line(&format!(
            "gauge -> helper {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        ));
        let folder = request
            .document
            .as_deref()
            .and_then(path_of)
            .and_then(|file| file.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| shared.project.clone());
        let own = (request.actions.clone(), request.extract.clone());
        complete_code_actions(shared, output, answer, own, folder, log);
        return Ok(());
    }
    if let Some(request) = &answered
        && !request.actions.is_empty()
        && let Ok(mut answer) = serde_json::from_slice::<Value>(&message.body)
        && convert::answer(&mut answer, &request.actions)
    {
        log.line(&format!(
            "gauge -> helper {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        ));
        return send(output, &answer, "helper -> zed", log);
    }
    if let Some(request) = &answered
        && request.method == "textDocument/definition"
        && let Ok(answer) = serde_json::from_slice::<Value>(&message.body)
        && let Some((answer, told)) = library::open(&answer)
    {
        log.line(&format!(
            "gauge -> helper {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        ));
        if let Some(told) = told {
            send(output, &told, "helper -> zed", log)?;
        }
        return send(output, &answer, "helper -> zed", log);
    }
    if answered.is_none()
        && let Ok(mut notice) = serde_json::from_slice::<Value>(&message.body)
    {
        let repaired = ranges::repair(&mut notice);
        let keeps_data = lock(&shared.state).session.editor_keeps_data();
        let hidden = keeps_data && implement::hide_stubs(&mut notice);
        if repaired || hidden {
            log.line(&format!("gauge -> helper {}", logged(&message.body)));
            return send(output, &notice, "helper -> zed", log);
        }
    }
    match answered {
        Some(request) => log.line(&format!(
            "gauge -> zed {} (answered in {} ms)",
            logged(&message.body),
            request.waited().as_millis()
        )),
        None => log.line(&format!("gauge -> zed {}", logged(&message.body))),
    }
    write_message(output, &message.header, &message.body)
}

/// Gives the editor the daemon's `answer` to a code action request, once
/// the daemon has said which files can take what the helper offers: on a
/// step that has no implementation, the helper's quick fixes for it (which
/// sources and which concept files can take one); on steps that can be
/// extracted, the helper's actions that extract them (which concept
/// files, as the daemon has found them). Then the helper's own `actions`,
/// and its `offer` to extract ([`extract::offer`]). A new concept file for
/// a step goes in `folder`, the folder of the file the step is in.
fn complete_code_actions(
    shared: &Arc<Shared>,
    to_editor: &ToEditor,
    mut answer: Value,
    (actions, offer): (Vec<Value>, Option<Value>),
    folder: PathBuf,
    log: &Log,
) {
    let shared = Arc::clone(shared);
    let mut to_editor = to_editor.clone();
    let log = log.clone();
    thread::spawn(move || {
        let mut daemon = Asking {
            shared: &shared,
            log: &log,
        };
        let stubs = !implement::stubs(&answer).is_empty();
        if stubs {
            let files = implementation_files(&mut daemon, false);
            implement::answer(&mut answer, &files, &shared.project);
        }
        let concept_files = lock(&shared.state).session.concept_files();
        if stubs {
            concept::answer(&mut answer, &concept_files, &shared.project, &folder);
        }
        convert::answer(&mut answer, &actions);
        if let Some(offer) = &offer {
            extract::answer(&mut answer, offer, &concept_files, &shared.project);
        }
        if let Err(error) = send(&mut to_editor, &answer, "helper -> zed", &log) {
            log.line(&format!("writing to the editor failed: {error}"));
        }
    });
}

/// Brings a daemon started again to where the editor left the one before:
/// sends it the editor's `initialize`, keeps its answer from the editor
/// while passing on whatever else it says, then sends the rest of the
/// replay. False when the daemon's output ended before it answered.
fn bring_up(
    (initialize, rest): (Value, Vec<Value>),
    to_daemon: &mut impl Write,
    from_daemon: &mut impl BufRead,
    to_editor: &mut ToEditor,
    shared: &Arc<Shared>,
    log: &Log,
) -> io::Result<bool> {
    send(to_daemon, &initialize, "helper -> gauge", log)?;
    loop {
        let Some(message) = read_from_daemon(from_daemon, shared)? else {
            return Ok(false);
        };
        let answer = serde_json::from_slice::<Value>(&message.body).ok();
        if let Some(answer) =
            answer.filter(|a| a["id"] == REPLAY_INITIALIZE_ID && a.get("method").is_none())
        {
            log.line(&format!("gauge -> helper {}", logged(&message.body)));
            lock(&shared.state).session.ready = answer.get("result").is_some();
            break;
        }
        pass_on(&message, to_editor, shared, log)?;
    }
    for message in &rest {
        lock(&shared.state).session.notice_sent(message);
        send(to_daemon, message, "helper -> gauge", log)?;
    }
    Ok(true)
}

/// The editor's input, shared by the helper's threads. Each message is
/// written whole: what a thread writes is held until it flushes, and then
/// written at once.
pub struct ToEditor {
    output: Arc<Mutex<Box<dyn Write + Send>>>,
    held: Vec<u8>,
}

impl ToEditor {
    pub fn new(output: impl Write + Send + 'static) -> ToEditor {
        ToEditor {
            output: Arc::new(Mutex::new(Box::new(output))),
            held: Vec::new(),
        }
    }
}

impl Clone for ToEditor {
    fn clone(&self) -> ToEditor {
        ToEditor {
            output: Arc::clone(&self.output),
            held: Vec::new(),
        }
    }
}

impl Write for ToEditor {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.held.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut output = lock(&self.output);
        let written = output.write_all(&self.held);
        self.held.clear();
        written?;
        output.flush()
    }
}

/// Writes a message the helper made itself, and logs it under `direction`.
pub fn send(
    output: &mut impl Write,
    message: &Value,
    direction: &str,
    log: &Log,
) -> io::Result<()> {
    let body = message.to_string().into_bytes();
    log.line(&format!("{direction} {}", logged(&body)));
    let header = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    write_message(output, &header, &body)
}

pub fn write_message(output: &mut impl Write, header: &[u8], body: &[u8]) -> io::Result<()> {
    output.write_all(header)?;
    output.write_all(body)?;
    output.flush()
}

/// A message's content as the log shows it: whole up to [`LOGGED_BYTES`],
/// else cut there, on a character boundary, and followed by its length.
pub fn logged(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    if text.len() <= LOGGED_BYTES {
        return text.into_owned();
    }
    let head = &text[..text.floor_char_boundary(LOGGED_BYTES)];
    format!("{head} ... ({} bytes)", body.len())
}

/// One message of the base protocol: its header block as received, blank
/// line included, and its content.
#[derive(Debug, PartialEq)]
pub struct Message {
    pub header: Vec<u8>,
    pub body: Vec<u8>,
}

/// Reads one message. `None` when the input ends between messages. Text
/// that cannot begin a message is an error that holds it (see
/// [`not_a_message`]).
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut header = Vec::new();
    let mut length = None;
    loop {
        let start = header.len();
        if input.read_until(b'\n', &mut header)? == 0 {
            if header.is_empty() {
                return Ok(None);
            }
            let reason = "the input ended inside a message header";
            return Err(NotAMessage::error(
                io::ErrorKind::UnexpectedEof,
                reason,
                header,
            ));
        }
        let line = &header[start..];
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if let Some(value) = header_value(line, "content-length") {
            let Ok(value) = value.trim().parse::<usize>() else {
                let reason = "a bad Content-Length";
                return Err(NotAMessage::error(
                    io::ErrorKind::InvalidData,
                    reason,
                    header,
                ));
            };
            length = Some(value);
        }
    }
    let Some(length) = length else {
        let reason = "a message header without Content-Length";
        return Err(NotAMessage::error(
            io::ErrorKind::InvalidData,
            reason,
            header,
        ));
    };
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(Message { header, body }))
}

/// Text read where a message was to begin, which cannot begin one.
#[derive(Debug)]
struct NotAMessage {
    reason: &'static str,
    text: Vec<u8>,
}

impl NotAMessage {
    fn error(kind: io::ErrorKind, reason: &'static str, text: Vec<u8>) -> io::Error {
        io::Error::new(kind, NotAMessage { reason, text })
    }
}

impl fmt::Display for NotAMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}

impl Error for NotAMessage {}

/// The text that `error`, from [`read_message`], found in place of a message.
pub fn not_a_message(error: &io::Error) -> Option<&[u8]> {
    let text = &error.get_ref()?.downcast_ref::<NotAMessage>()?.text;
    Some(text)
}

fn header_value<'a>(line: &'a [u8], name: &str) -> Option<&'a str> {
    let line = std::str::from_utf8(line).ok()?;
    let (key, value) = line.split_once(':')?;
    key.trim().eq_ignore_ascii_case(name).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn frame(body: &str) -> Vec<u8> {
        format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    /// A reader that hands out one byte per read, as a pipe may.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.split_first() {
                Some((&byte, rest)) if !buf.is_empty() => {
                    buf[0] = byte;
                    self.0 = rest;
                    Ok(1)
                }
                _ => Ok(0),
            }
        }
    }

    #[test]
    fn reads_consecutive_messages() {
        let mut input = frame(r#"{"id":1}"#);
        input.extend(frame(r#"{"id":2}"#));
        let mut input = &input[..];
        assert_eq!(
            read_message(&mut input).unwrap().unwrap().body,
            br#"{"id":1}"#
        );
        assert_eq!(
            read_message(&mut input).unwrap().unwrap().body,
            br#"{"id":2}"#
        );
        assert_eq!(read_message(&mut input).unwrap(), None);
    }

    #[test]
    fn reads_a_message_that_arrives_one_byte_at_a_time() {
        let input = frame(r#"{"method":"initialized"}"#);
        let mut reader = BufReader::with_capacity(1, Trickle(&input));
        let message = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(message.body, br#"{"method":"initialized"}"#);
    }

    #[test]
    fn counts_content_length_in_bytes() {
        let body = r#"{"text":"* Vowels in "aeiou" ✓ 🚀"}"#;
        let mut input = frame(body);
        input.extend(frame("{}"));
        let mut input = &input[..];
        assert_eq!(
            read_message(&mut input).unwrap().unwrap().body,
            body.as_bytes()
        );
        assert_eq!(read_message(&mut input).unwrap().unwrap().body, b"{}");
    }

    #[test]
    fn keeps_other_headers_and_their_spelling() {
        let raw = b"content-length: 2\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}";
        let message = read_message(&mut &raw[..]).unwrap().unwrap();
        assert_eq!([message.header, message.body].concat(), raw);
    }

    #[test]
    fn an_input_that_ends_inside_a_message_is_an_error() {
        assert!(read_message(&mut &b"Content-Length: 10\r\n"[..]).is_err());
        assert!(read_message(&mut &b"Content-Length: 10\r\n\r\n{}"[..]).is_err());
    }

    #[test]
    fn text_that_is_not_a_message_is_kept_in_the_error() {
        let error = read_message(&mut &b"boom\nError: no manifest"[..]).unwrap_err();
        assert_eq!(
            not_a_message(&error),
            Some(&b"boom\nError: no manifest"[..])
        );
        let error = read_message(&mut &b"Error: x\n\nmore"[..]).unwrap_err();
        assert_eq!(not_a_message(&error), Some(&b"Error: x\n\n"[..]));
        let error = read_message(&mut &b"Content-Length: 10\r\n\r\n{}"[..]).unwrap_err();
        assert_eq!(not_a_message(&error), None);
    }

    #[test]
    fn the_editor_is_named_with_its_version_as_it_gives_them() {
        let initialize = br#"{"id":0,"method":"initialize","params":{"clientInfo":{"name":"Zed","version":"1.30.2+stable"}}}"#;
        assert_eq!(editor_of(initialize).as_deref(), Some("Zed 1.30.2+stable"));
        assert_eq!(
            editor_of(br#"{"id":0,"method":"initialize","params":{}}"#),
            None
        );
    }

    #[test]
    fn a_header_without_content_length_is_an_error() {
        let error = read_message(&mut &b"Content-Type: x\r\n\r\n{}"[..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn messages_are_written_as_they_were_read() {
        let mut input = frame(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#);
        input.extend(b"Content-Length: 2\r\nContent-Type: x\r\n\r\n{}");
        input.extend(frame(&format!(r#"{{"text":"{}"}}"#, "x".repeat(5000))));
        let mut output = Vec::new();
        let mut reader = &input[..];
        while let Some(message) = read_message(&mut reader).unwrap() {
            write_message(&mut output, &message.header, &message.body).unwrap();
        }
        assert_eq!(output, input);
    }

    #[test]
    fn the_log_keeps_a_short_message_whole() {
        let body = format!(r#"{{"id":1,"result":"{}"}}"#, "x".repeat(LOGGED_BYTES - 20));
        assert_eq!(body.len(), LOGGED_BYTES);
        assert_eq!(logged(body.as_bytes()), body);
    }

    #[test]
    fn the_log_cuts_a_long_message_and_gives_its_length() {
        let body = format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"text":"{}"}}}}"#,
            "x".repeat(2000)
        );
        let line = logged(body.as_bytes());
        assert_eq!(
            line,
            format!("{} ... ({} bytes)", &body[..LOGGED_BYTES], body.len())
        );
    }

    #[test]
    fn the_log_cuts_a_message_between_characters() {
        // "✓" takes three bytes, the second and third past the cut.
        let body = format!("{}✓{}", "x".repeat(LOGGED_BYTES - 1), "y".repeat(10));
        let line = logged(body.as_bytes());
        assert_eq!(
            line,
            format!(
                "{} ... ({} bytes)",
                "x".repeat(LOGGED_BYTES - 1),
                body.len()
            )
        );
    }
}
