//! The Gauge daemon, `gauge daemon --lsp`, run in a process group of its
//! own: the runner it starts (and whatever that starts) joins the group, so
//! the helper can stop all of them at once, also when the daemon itself is
//! already gone.

use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};

/// Where the editor's settings name the Gauge executable, as the user is
/// told to set it.
pub const SETTING: &str = "lsp.gauge.settings.gauge_path";

pub struct Daemon {
    child: Child,
}

impl Daemon {
    /// Starts the daemon in the current directory, with the helper's
    /// environment: `gauge` as the editor's settings name it, as it is, else
    /// `gauge` on PATH. Gives its input and output.
    pub fn start(gauge: Option<&Path>) -> io::Result<(Daemon, ChildStdin, ChildStdout)> {
        let mut child = Command::new(gauge.unwrap_or(Path::new("gauge")))
            .args(["daemon", "--lsp"])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = child.stdin.take().expect("the daemon's input is piped");
        let output = child.stdout.take().expect("the daemon's output is piped");
        Ok((Daemon { child }, input, output))
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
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
}
