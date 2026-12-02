//! `gauge-kotlin-helper run <arguments>`: what a run task starts in Zed's
//! terminal. Gauge's Java runner does not compile Kotlin, so the project's
//! build tool compiles the test sources first and gives their classpath,
//! which Gauge's Java runner takes from `gauge_custom_classpath`; then
//! `gauge run <arguments>` runs with them unchanged, in the folder of the
//! project's manifest.json.

use std::borrow::Cow;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use crate::classpath::{self, Attempt};
use crate::router;

/// Where Gauge's Java runner takes the classpath from.
const CLASSPATH: &str = "gauge_custom_classpath";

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
    let Some(project) = project_holding(&here) else {
        return ExitCode::FAILURE;
    };
    let mut gauge = Command::new("gauge");
    gauge.arg("run").args(args).current_dir(project);
    if let Some(tool) = classpath::tool(project) {
        match compile(&classpath::build(tool, project), project) {
            Ok(entries) => {
                let entries: Vec<Cow<str>> = entries.iter().map(|e| e.to_string_lossy()).collect();
                gauge.env(CLASSPATH, entries.join(":"));
            }
            Err(code) => return code,
        }
    }
    let command: Vec<Cow<str>> = ["gauge", "run"]
        .into_iter()
        .chain(args.iter().map(String::as_str))
        .map(word)
        .collect();
    println!("> {}", command.join(" "));
    let error = gauge.exec();
    eprintln!("Gauge was not started: `gauge` could not be run ({error}).");
    ExitCode::from(127)
}

/// The folder of the Gauge project that holds `path`, or `None` when no
/// folder from it up is one, after saying so.
pub fn project_holding(path: &Path) -> Option<&Path> {
    let project = path.ancestors().find(|folder| router::is_project(folder));
    if project.is_none() {
        eprintln!(
            "Gauge was not started: {} is in no Gauge project (no folder from it up holds a \
             manifest.json that names the project's language).",
            path.display()
        );
    }
    project
}

/// Runs `build` in `project`, with what it prints passed on but its
/// classpath, and gives the classpath's entries. When it fails or prints no
/// classpath, says so and gives the code the run ends with.
///
/// The build tool stays in the terminal's process group, so that stopping
/// the task stops it too.
fn compile(build: &Attempt, project: &Path) -> Result<Vec<PathBuf>, ExitCode> {
    let command = build.command();
    let stopped = |why: String| {
        eprintln!("Gauge was not started: `{command}` {why}.");
    };
    println!("> {command}");
    let mut child = match Command::new(&build.program)
        .args(build.args)
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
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
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).split(b'\n') {
            let Ok(line) = line else { break };
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches('\r');
            if classpath::entries(line).is_empty() {
                println!("{}", classpath::tidy(line));
            } else {
                classpath.push_str(line);
                classpath.push('\n');
            }
        }
    }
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
