//! `gauge-kotlin-helper run <arguments>`: what a run task starts in Zed's
//! terminal. Gauge's Java runner does not compile Kotlin, so the project's
//! build tool compiles the test sources first and gives their classpath,
//! which Gauge's Java runner takes from `gauge_custom_classpath`; then
//! `gauge run <arguments>` runs with them unchanged, in the folder of the
//! project's manifest.json. A debug task prepares Gauge the same way
//! ([`gauge`]) and says what happens in the debugger's console instead.

use std::borrow::Cow;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use crate::classpath::{self, Attempt};
use crate::router;

/// Where Gauge's Java runner takes the classpath from.
const CLASSPATH: &str = "gauge_custom_classpath";

/// Where a run says what it does, and what its build tool prints.
pub trait Report: Sync {
    /// A line of what happens.
    fn out(&self, line: &str);
    /// A line of what went wrong.
    fn err(&self, line: &str);
    /// Whether the build tool's standard error is passed on as it is, to a
    /// terminal; otherwise it is read and said line by line with
    /// [`Report::err`].
    fn terminal(&self) -> bool;
}

/// The terminal of a run task.
struct Terminal;

impl Report for Terminal {
    fn out(&self, line: &str) {
        println!("{line}");
    }

    fn err(&self, line: &str) {
        eprintln!("{line}");
    }

    fn terminal(&self) -> bool {
        true
    }
}

/// Runs `gauge run <args>` in the Gauge project that holds the working
/// directory, after its build tool, if it has one, has compiled it. Returns
/// only when Gauge was not started.
pub fn run(args: &[String]) -> ExitCode {
    let here = match std::env::current_dir() {
        Ok(here) => here,
        Err(error) => {
            eprintln!("Gauge was not started: the working directory cannot be read ({error}).");
            return ExitCode::FAILURE;
        }
    };
    // A task's environment is the process's own, which the build tool and
    // Gauge inherit.
    let mut gauge = match gauge(args, &[], &here, &Terminal) {
        Ok((gauge, _)) => gauge,
        Err(code) => return code,
    };
    let error = gauge.exec();
    eprintln!("Gauge was not started: `gauge` could not be run ({error}).");
    ExitCode::from(127)
}

/// `gauge run <args>` in the Gauge project that holds `here`, with the
/// classpath its build tool gives after compiling it, and that project's
/// folder; the command is said as the user would type it. The build tool
/// and Gauge get the variables `env` on top of the process's environment.
/// When `here` is in no project or the build fails, says why and gives the
/// code the run ends with.
pub fn gauge(
    args: &[String],
    env: &[(String, String)],
    here: &Path,
    report: &dyn Report,
) -> Result<(Command, PathBuf), ExitCode> {
    let Some(project) = project_of(here) else {
        report.err(&not_in_a_project(here));
        return Err(ExitCode::FAILURE);
    };
    let mut gauge = Command::new("gauge");
    gauge
        .arg("run")
        .args(args)
        .envs(env.iter().cloned())
        .current_dir(project);
    if let Some(tool) = classpath::tool(project) {
        let entries = compile(&classpath::build(tool, project), env, project, report)?;
        let entries: Vec<Cow<str>> = entries.iter().map(|e| e.to_string_lossy()).collect();
        gauge.env(CLASSPATH, entries.join(":"));
    }
    let command: Vec<Cow<str>> = ["gauge", "run"]
        .into_iter()
        .chain(args.iter().map(String::as_str))
        .map(word)
        .collect();
    report.out(&format!("> {}", command.join(" ")));
    Ok((gauge, project.to_path_buf()))
}

/// The folder of the Gauge project that holds `path`, or `None` when no
/// folder from it up is one, after saying so.
pub fn project_holding(path: &Path) -> Option<&Path> {
    let project = project_of(path);
    if project.is_none() {
        eprintln!("{}", not_in_a_project(path));
    }
    project
}

/// The folder of the Gauge project that holds `path`.
fn project_of(path: &Path) -> Option<&Path> {
    path.ancestors().find(|folder| router::is_project(folder))
}

/// What the user is told when `path` is in no Gauge project.
fn not_in_a_project(path: &Path) -> String {
    format!(
        "Gauge was not started: {} is in no Gauge project (no folder from it up holds a \
         manifest.json that names the project's language).",
        path.display()
    )
}

/// Runs `build` in `project`, with the variables `env` on top of the
/// process's environment and what it prints passed on but its classpath,
/// and gives the classpath's entries. When it fails or prints no classpath,
/// says so and gives the code the run ends with.
///
/// The build tool stays in the process group of the run, so that stopping
/// the task (or the debug session) stops it too.
fn compile(
    build: &Attempt,
    env: &[(String, String)],
    project: &Path,
    report: &dyn Report,
) -> Result<Vec<PathBuf>, ExitCode> {
    let command = build.command();
    let stopped = |why: String| {
        report.err(&format!("Gauge was not started: `{command}` {why}."));
    };
    report.out(&format!("> {command}"));
    let mut child = match Command::new(&build.program)
        .args(build.args)
        .envs(env.iter().cloned())
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if report.terminal() {
            Stdio::inherit()
        } else {
            Stdio::piped()
        })
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            stopped(format!("could not be run ({error})"));
            return Err(ExitCode::FAILURE);
        }
    };
    // Maven prints its errors and the classpath on standard output, Gradle
    // its errors on standard error, which goes to the terminal as it is.
    let mut classpath = String::new();
    std::thread::scope(|scope| {
        if let Some(stderr) = child.stderr.take() {
            scope.spawn(|| each_line(stderr, |line| report.err(line)));
        }
        if let Some(stdout) = child.stdout.take() {
            each_line(stdout, |line| {
                if classpath::entries(line).is_empty() {
                    report.out(classpath::tidy(line));
                } else {
                    classpath.push_str(line);
                    classpath.push('\n');
                }
            });
        }
    });
    let status = match child.wait() {
        Ok(status) => status,
        Err(error) => {
            stopped(format!("could not be waited for ({error})"));
            return Err(ExitCode::FAILURE);
        }
    };
    if !status.success() {
        return Err(match status.code() {
            Some(code) => {
                stopped(format!("exited with code {code}"));
                u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from)
            }
            None => {
                stopped(format!("was stopped ({status})"));
                ExitCode::FAILURE
            }
        });
    }
    let entries = classpath::entries(&classpath);
    if entries.is_empty() {
        stopped("printed no classpath".into());
        return Err(ExitCode::FAILURE);
    }
    Ok(entries)
}

/// Calls `each` with every line `input` gives, without its line ending,
/// until it ends.
pub fn each_line(input: impl std::io::Read, mut each: impl FnMut(&str)) {
    for line in BufReader::new(input).split(b'\n') {
        let Ok(line) = line else { break };
        let line = String::from_utf8_lossy(&line);
        each(line.trim_end_matches('\r'));
    }
}

/// `word` as a shell reads it back: quoted when it holds anything but
/// letters, digits and the punctuation of paths and options.
pub fn word(word: &str) -> Cow<'_, str> {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', r"'\''")).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_is_quoted_only_when_a_shell_would_read_it_otherwise() {
        assert_eq!(word("/p/specs/example.spec:12"), "/p/specs/example.spec:12");
        assert_eq!(word("--tags=smoke"), "--tags=smoke");
        assert_eq!(word("/p/my specs/a.spec"), "'/p/my specs/a.spec'");
        assert_eq!(word("it's"), r"'it'\''s'");
        assert_eq!(word(""), "''");
    }
}
