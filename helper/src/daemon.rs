//! The Gauge daemon, `gauge daemon --lsp`, run in a process group of its
//! own: the runner it starts (and whatever that starts) joins the group, so
//! the helper can stop all of them at once, also when the daemon itself is
//! already gone.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};

pub struct Daemon {
    child: Child,
}

impl Daemon {
    /// Starts the daemon in the current directory, with the helper's
    /// environment. Gives its input and output.
    pub fn start() -> io::Result<(Daemon, ChildStdin, ChildStdout)> {
        let mut child = Command::new("gauge")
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
