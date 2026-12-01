//! The Gauge daemon, `gauge daemon --lsp`, run in a process group of its
//! own: the runner it starts (and whatever that starts) joins the group, so
//! the helper can stop all of them at once, also when the daemon itself is
//! already gone.
//!
//! What the daemon prints besides the protocol is kept, so that the user can
//! be shown it when the daemon exits with an error.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Where the editor's settings name the Gauge executable, as the user is
/// told to set it.
pub const SETTING: &str = "lsp.gauge.settings.gauge_path";

/// Where Gauge's editors ask the user to report a Gauge that exited with an
/// error.
const ISSUES: &str = "https://github.com/getgauge/gauge/issues";

/// How many of the lines the daemon printed are kept: the last ones, which
/// hold what it stopped with.
const PRINTED_LINES: usize = 100;

pub struct Daemon {
    child: Child,
    printed: Arc<Printed>,
}

impl Daemon {
    /// Starts the daemon in the current directory, with the helper's
    /// environment and `gauge_home` as its Gauge home (none: no GAUGE_HOME):
    /// `gauge` as the editor's settings name it, else `gauge` on PATH. Gives
    /// its input and output.
    pub fn start(
        gauge: Option<&Path>,
        gauge_home: Option<&Path>,
    ) -> io::Result<(Daemon, ChildStdin, ChildStdout)> {
        let mut command = Command::new(gauge.unwrap_or(Path::new("gauge")));
        match gauge_home {
            Some(gauge_home) => command.env("GAUGE_HOME", gauge_home),
            None => command.env_remove("GAUGE_HOME"),
        };
        let mut child = command
            .args(["daemon", "--lsp"])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().expect("the daemon's input is piped");
        let output = child.stdout.take().expect("the daemon's output is piped");
        let errors = child.stderr.take().expect("the daemon's errors are piped");
        let printed = Arc::new(Printed::default());
        thread::spawn({
            let printed = Arc::clone(&printed);
            move || pass_on_errors(errors, &printed)
        });
        Ok((Daemon { child, printed }, input, output))
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// What the daemon has printed besides the protocol.
    pub fn printed(&self) -> Arc<Printed> {
        Arc::clone(&self.printed)
    }

    /// Kills every process of the daemon's group that is still running, the
    /// daemon included.
    pub fn kill_group(&self) {
        // The group's id is the daemon's process id (`process_group(0)`).
        let group = libc::pid_t::try_from(self.child.id()).expect("a process id fits pid_t");
        // SAFETY: kill(2) takes plain integers and touches no memory. It
        // fails, harmlessly, when the group has no process left.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

/// Passes the daemon's standard error on to the helper's, which the editor
/// keeps in its log of the language server, and keeps it as printed.
fn pass_on_errors(errors: ChildStderr, printed: &Printed) {
    let mut errors = BufReader::new(errors);
    let mut line = Vec::new();
    loop {
        line.clear();
        match errors.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let _ = io::stderr().write_all(&line);
                printed.add(&String::from_utf8_lossy(&line));
            }
        }
    }
    printed.errors_ended.store(true, Ordering::Release);
}

/// What a daemon has printed besides the protocol: its standard error, and
/// any text on its standard output that is not a message. The last
/// [`PRINTED_LINES`] lines are kept.
#[derive(Default)]
pub struct Printed {
    lines: Mutex<VecDeque<String>>,
    errors_ended: AtomicBool,
}

impl Printed {
    pub fn add(&self, text: &str) {
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        // As Gauge's editors do, notices of deprecation are left out.
        for line in text
            .lines()
            .filter(|line| !line.starts_with("[DEPRECATED]"))
        {
            if lines.len() == PRINTED_LINES {
                lines.pop_front();
            }
            lines.push_back(line.to_string());
        }
    }

    /// The lines printed, once the daemon's standard error has ended, which
    /// it does when the daemon and its group have exited, or when `within`
    /// has passed, if something outside the group still holds it.
    pub fn text(&self, within: Duration) -> String {
        let deadline = Instant::now() + within;
        while !self.errors_ended.load(Ordering::Acquire) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        Vec::from_iter(lines.iter().map(String::as_str)).join("\n")
    }
}

/// What the user is told when the daemon cannot be started: the Gauge
/// executable it was started with, and how to set it.
pub fn cannot_start(gauge: Option<&Path>, error: &io::Error) -> String {
    match gauge {
        Some(gauge) => format!(
            "Unable to start Gauge. Cannot run program `{}` set as `{SETTING}` in Zed's \
             settings: {error}.",
            gauge.display()
        ),
        None if error.kind() == io::ErrorKind::NotFound => format!(
            "Could not find executable `gauge` in `PATH`. Please make sure Gauge is installed. \
             If Gauge is installed then set the Gauge executable path in Zed's settings as \
             `{SETTING}`."
        ),
        None => format!("Unable to start Gauge. Cannot run program `gauge` in `PATH`: {error}."),
    }
}

/// What the user is told when the first daemon stopped before it answered
/// `initialize` and printed nothing that could be reported: Gauge, in
/// `gauge daemon --lsp` mode, writes the errors it stops on to its log.
pub fn stopped_before_it_started(
    gauge: Option<&Path>,
    status: ExitStatus,
    folder: &Path,
) -> String {
    format!(
        "Gauge stopped before it started: `{} daemon --lsp` {} in `{}`. Its log, \
         `logs/lsp.log` in that folder, may say why.",
        gauge.unwrap_or(Path::new("gauge")).display(),
        exit_of(status),
        folder.display()
    )
}

/// How a process ended, as the user is told.
fn exit_of(status: ExitStatus) -> String {
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exited with code {code}"),
        (None, Some(signal)) => format!("was stopped by signal {signal}"),
        (None, None) => format!("exited: {status}"),
    }
}

/// The editor and the Gauge a report names, as far as they are known.
pub struct Versions {
    /// The editor's name and version, as it gave them in `initialize`.
    pub editor: Option<String>,
    pub gauge: Option<String>,
}

/// What the user is told when the daemon exited with an error after it
/// printed something, as Gauge's editors tell it: where to report it, and
/// what to report, in Markdown, which the editor shows formatted and copies
/// as it is. `None` when it exited without an error or printed nothing.
pub fn exit_report(status: ExitStatus, printed: &str, versions: &Versions) -> Option<String> {
    let printed = printed.trim_start_matches(['\r', '\n']).trim_end();
    if status.success() || printed.trim().is_empty() {
        return None;
    }
    let exit = exit_of(status);
    // A fence longer than any run of backticks in what is fenced.
    let longest = printed.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let mut report = format!(
        "Exception occurred in Gauge executable. Please report an issue to {ISSUES} with \
         following details:\n\nGauge process {exit}\n{fence}\n{printed}\n{fence}\n"
    );
    if let Some(editor) = &versions.editor {
        report.push_str(&format!("* IDE version: {editor}\n"));
    }
    report.push_str(&format!(
        "* Plugin version: Gauge for Kotlin {}\n",
        env!("CARGO_PKG_VERSION")
    ));
    if let Some(gauge) = &versions.gauge {
        report.push_str(&format!("* Gauge version: {gauge}\n"));
    }
    Some(report.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_gauge_on_path_is_told_as_gauge_s_editors_tell_it() {
        let error = io::Error::from(io::ErrorKind::NotFound);
        assert_eq!(
            cannot_start(None, &error),
            "Could not find executable `gauge` in `PATH`. Please make sure Gauge is installed. \
             If Gauge is installed then set the Gauge executable path in Zed's settings as \
             `lsp.gauge.settings.gauge_path`."
        );
    }

    #[test]
    fn a_set_gauge_that_cannot_run_is_named_with_the_reason() {
        let error = io::Error::from_raw_os_error(libc::ENOENT);
        assert_eq!(
            cannot_start(Some(Path::new("/no/such/gauge")), &error),
            "Unable to start Gauge. Cannot run program `/no/such/gauge` set as \
             `lsp.gauge.settings.gauge_path` in Zed's settings: No such file or directory \
             (os error 2)."
        );
    }

    fn exited(code: i32) -> ExitStatus {
        ExitStatus::from_raw(code << 8)
    }

    fn known() -> Versions {
        Versions {
            editor: Some("Zed 1.30.2+stable".to_string()),
            gauge: Some("1.6.38".to_string()),
        }
    }

    #[test]
    fn an_exit_with_an_error_is_reported_with_what_was_printed_as_gauge_s_editors_report_it() {
        let report = exit_report(exited(1), "panic: boom\n\tat main.go:1\n", &known());
        assert_eq!(
            report.as_deref(),
            Some(&*format!(
                "Exception occurred in Gauge executable. Please report an issue to \
                 https://github.com/getgauge/gauge/issues with following details:\n\
                 \n\
                 Gauge process exited with code 1\n\
                 ```\n\
                 panic: boom\n\
                 \tat main.go:1\n\
                 ```\n\
                 * IDE version: Zed 1.30.2+stable\n\
                 * Plugin version: Gauge for Kotlin {}\n\
                 * Gauge version: 1.6.38",
                env!("CARGO_PKG_VERSION")
            ))
        );
    }

    #[test]
    fn an_exit_without_an_error_or_without_output_is_not_reported() {
        assert_eq!(exit_report(exited(0), "printed", &known()), None);
        assert_eq!(exit_report(exited(1), "", &known()), None);
        assert_eq!(exit_report(exited(1), " \n\n  \n", &known()), None);
    }

    #[test]
    fn a_daemon_stopped_by_a_signal_is_reported_with_the_signal() {
        let report = exit_report(ExitStatus::from_raw(libc::SIGABRT), "abort", &known()).unwrap();
        assert!(
            report.contains("\nGauge process was stopped by signal 6\n"),
            "{report}"
        );
    }

    #[test]
    fn what_was_printed_stays_as_it_is_whatever_backticks_it_holds() {
        let printed = "a ``` b ```` c";
        let report = exit_report(exited(2), printed, &known()).unwrap();
        assert!(
            report.contains("\n`````\na ``` b ```` c\n`````\n"),
            "{report}"
        );
    }

    #[test]
    fn versions_that_are_not_known_are_left_out() {
        let unknown = Versions {
            editor: None,
            gauge: None,
        };
        let report = exit_report(exited(1), "boom", &unknown).unwrap();
        assert!(
            report.ends_with(&format!(
                "```\nboom\n```\n* Plugin version: Gauge for Kotlin {}",
                env!("CARGO_PKG_VERSION")
            )),
            "{report}"
        );
    }

    #[test]
    fn a_daemon_that_stopped_before_it_started_is_told_with_its_folder_and_log() {
        assert_eq!(
            stopped_before_it_started(
                Some(Path::new("/usr/bin/true")),
                exited(0),
                Path::new("/work/project")
            ),
            "Gauge stopped before it started: `/usr/bin/true daemon --lsp` exited with code 0 \
             in `/work/project`. Its log, `logs/lsp.log` in that folder, may say why."
        );
        assert!(
            stopped_before_it_started(None, exited(1), Path::new("/p")).starts_with(
                "Gauge stopped before it started: `gauge daemon --lsp` exited with code 1"
            )
        );
    }

    #[test]
    fn notices_of_deprecation_are_left_out_and_the_last_lines_kept() {
        let printed = Printed::default();
        printed.add("[DEPRECATED] old flag\nfirst\n");
        for n in 0..PRINTED_LINES {
            printed.add(&format!("line {n}\n"));
        }
        printed.errors_ended.store(true, Ordering::Release);
        let text = printed.text(Duration::ZERO);
        assert!(!text.contains("DEPRECATED"), "{text}");
        assert!(!text.contains("first"), "{text}");
        assert!(text.starts_with("line 0\n"), "{text}");
        assert!(
            text.ends_with(&format!("line {}", PRINTED_LINES - 1)),
            "{text}"
        );
    }
}
