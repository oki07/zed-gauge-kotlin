//! The project's classpath, as its build tool gives it to Gauge: Gauge's
//! Maven plugin (`gauge:classpath`) or its Gradle plugin (`classpath`), run
//! in the project's folder, through the project's wrapper when it has one.
//! A run compiles the test sources in the same call ([`build`]).
//!
//! Maven is asked without building first, which works for a project of one
//! module, also while a specification has an error that a `gauge:validate`
//! bound to the build would fail on. When modules depend on each other,
//! Maven finds a sibling module only after compiling it in the same run,
//! so the second attempt compiles first.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

/// How many lines of a failed build's output the user is shown.
const SHOWN_LINES: usize = 12;

/// How the lines start that Maven adds to every failure, on how to see more
/// of it: they do not say why it failed.
const MAVEN_ADVICE: [&str; 6] = [
    "To see the full stack trace",
    "Re-run Maven using",
    "For more information about the errors",
    "[Help ",
    "After correcting the problems",
    "mvn <args>",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Maven,
    Gradle,
}

/// The build tool of the project in `project`, by its build file.
pub fn tool(project: &Path) -> Option<Tool> {
    let has = |name: &str| project.join(name).is_file();
    if has("pom.xml") {
        Some(Tool::Maven)
    } else if [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ]
    .into_iter()
    .any(has)
    {
        Some(Tool::Gradle)
    } else {
        None
    }
}

/// The files of the project in which a build of `tool` is described, from
/// the project's folder.
pub fn build_files(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Maven => &["pom.xml"],
        Tool::Gradle => &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
            "gradle.properties",
            "gradle/libs.versions.toml",
        ],
    }
}

/// The files of a module in which a build of `tool` is described, from the
/// module's folder.
pub fn module_build_files(tool: Tool) -> &'static [&'static str] {
    match tool {
        Tool::Maven => &["pom.xml"],
        Tool::Gradle => &["build.gradle", "build.gradle.kts"],
    }
}

/// One way of asking the build tool.
pub struct Attempt {
    pub program: PathBuf,
    pub args: &'static [&'static str],
}

impl Attempt {
    /// As the user would type it.
    pub fn command(&self) -> String {
        let program = self.program.file_name().map_or_else(
            || self.program.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        );
        let program = if self.program.is_absolute() {
            format!("./{program}")
        } else {
            program
        };
        std::iter::once(program)
            .chain(self.args.iter().map(|arg| (*arg).to_string()))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The program that runs `tool` for the project in `project`: the project's
/// wrapper when it has one, else the tool on PATH.
fn program(tool: Tool, project: &Path) -> PathBuf {
    let (wrapper, installed) = match tool {
        Tool::Maven => ("mvnw", "mvn"),
        Tool::Gradle => ("gradlew", "gradle"),
    };
    let wrapper = project.join(wrapper);
    if wrapper.is_file() {
        wrapper
    } else {
        PathBuf::from(installed)
    }
}

/// The ways `tool` is asked for the classpath of the project in `project`,
/// in order, until one gives it.
pub fn attempts(tool: Tool, project: &Path) -> Vec<Attempt> {
    let program = program(tool, project);
    match tool {
        Tool::Maven => vec![
            Attempt {
                program: program.clone(),
                args: &["-q", "gauge:classpath"],
            },
            Attempt {
                program,
                args: &["-q", "compile", "gauge:classpath"],
            },
        ],
        // The plugin's `classpath` runs the build, tests included, which
        // Gradle fails when the project has no JUnit tests.
        Tool::Gradle => vec![Attempt {
            program,
            args: &["-q", "classpath", "-x", "test"],
        }],
    }
}

/// How `tool` compiles the test sources of the project in `project` and
/// then prints their classpath, in one call: what a run does before Gauge
/// starts.
///
/// Gauge validates the specifications it runs itself, and skips a scenario
/// it cannot run. A Maven build can validate them too, with the Gauge
/// plugin's `gauge:validate` bound to it, which fails on an error in any
/// specification of the project, also one the run leaves out. Maven cannot
/// leave out a goal the project binds, and the goal has no switch to skip
/// it, so it is given `pom.xml`, which holds no specification, as the
/// specifications to validate, and validates none.
pub fn build(tool: Tool, project: &Path) -> Attempt {
    Attempt {
        program: program(tool, project),
        args: match tool {
            Tool::Maven => &[
                "-q",
                "test-compile",
                "gauge:classpath",
                "-DspecsDir=pom.xml",
            ],
            Tool::Gradle => &["-q", "testClasses", "classpath", "-x", "test"],
        },
    }
}

/// Why no classpath was read: what was run and what it said.
#[derive(Debug, PartialEq, Eq)]
pub struct Failure {
    pub command: String,
    pub reason: String,
    /// What it printed, as far as the user is shown it.
    pub output: Vec<String>,
}

impl Failure {
    /// What the user is told, in Markdown.
    pub fn message(&self, project: &Path) -> String {
        let mut message = format!(
            "The classpath could not be read, so the steps of the project's libraries are \
             not known: `{}` {} in {}.",
            self.command,
            self.reason,
            project.display()
        );
        if !self.output.is_empty() {
            message.push_str(&format!("\n```\n{}\n```", self.output.join("\n")));
        }
        message.push_str("\nIt is read again when a build file changes.");
        message
    }
}

/// The process group of the build tool while it runs, so that it can be
/// stopped with whatever it started.
pub type Running = Arc<Mutex<Option<libc::pid_t>>>;

/// Asks `tool` for the classpath of the project in `project`: every entry,
/// in order, without repeats, and the command that gave it.
pub fn read(
    tool: Tool,
    project: &Path,
    running: &Running,
) -> Result<(String, Vec<PathBuf>), Failure> {
    let mut failure = None;
    for attempt in attempts(tool, project) {
        match run(&attempt, project, running) {
            Ok(classpath) => return Ok((attempt.command(), classpath)),
            Err(failed) => failure = Some(failed),
        }
    }
    Err(failure.expect("every tool is asked at least once"))
}

fn run(attempt: &Attempt, project: &Path, running: &Running) -> Result<Vec<PathBuf>, Failure> {
    let command = attempt.command();
    let failed = |reason: String, output: Vec<String>| Failure {
        command: command.clone(),
        reason,
        output,
    };
    let child = Command::new(&attempt.program)
        .args(attempt.args)
        .current_dir(project)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failed(format!("could not be run ({error})"), Vec::new()))?;
    let group = libc::pid_t::try_from(child.id()).ok();
    *running.lock().unwrap_or_else(PoisonError::into_inner) = group;
    let output = child.wait_with_output();
    *running.lock().unwrap_or_else(PoisonError::into_inner) = None;
    let output =
        output.map_err(|error| failed(format!("could not be read ({error})"), Vec::new()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let printed = || {
        let stderr = String::from_utf8_lossy(&output.stderr);
        shown(&format!("{stdout}\n{stderr}"))
    };
    if !output.status.success() {
        let reason = match output.status.code() {
            Some(code) => format!("exited with code {code}"),
            None => format!("was stopped ({})", output.status),
        };
        return Err(failed(reason, printed()));
    }
    let classpath = entries(&stdout);
    if classpath.is_empty() {
        return Err(failed("printed no classpath".into(), printed()));
    }
    Ok(classpath)
}

/// The entries of the classpaths in what the build tool printed: a line is
/// a classpath when each of its parts is an absolute path. Other lines, such
/// as warnings, are passed over; a build of several modules prints one line
/// per module.
pub fn entries(printed: &str) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for line in printed.lines() {
        let line = line.trim();
        let parts: Vec<&str> = line.split(':').collect();
        if line.is_empty() || !parts.iter().all(|part| part.starts_with('/')) {
            continue;
        }
        for part in parts {
            let entry = PathBuf::from(part);
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
    }
    entries
}

/// A line the build tool printed, as the user is shown it. Maven prints some
/// errors with its `[ERROR] ` in front twice, as in
/// `[ERROR] [ERROR] Some problems were encountered while processing the POMs:`;
/// they are shown with it once.
pub fn tidy(line: &str) -> &str {
    const ERROR: &str = "[ERROR] ";
    let mut line = line;
    while let Some(rest) = line.strip_prefix(ERROR)
        && rest.starts_with(ERROR)
    {
        line = rest;
    }
    line
}

/// The lines of a failed build's output the user is shown: the first ones
/// that say something.
fn shown(printed: &str) -> Vec<String> {
    let advice = |line: &str| {
        let line = line.trim_start_matches("[ERROR]").trim();
        MAVEN_ADVICE.iter().any(|start| line.starts_with(start))
    };
    let mut lines: Vec<String> = printed
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && line.trim() != "[ERROR]")
        .filter(|line| entries(line).is_empty() && !advice(line))
        .map(|line| tidy(line).to_string())
        .collect();
    if lines.len() > SHOWN_LINES {
        lines.truncate(SHOWN_LINES);
        lines.push("...".into());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_classpath_lines_are_read_and_other_lines_passed_over() {
        let printed = "Installed version of gauge-java (1.0.1) does not match\n\
                       SLF4J: Failed to load class \"org.slf4j.impl.StaticLoggerBinder\".\n\
                       No errors found.\n\
                       /p/target/test-classes:/p/target/classes\n\
                       /p/a/target/classes:/m2/lib.jar:/p/target/classes\n";
        assert_eq!(
            entries(printed),
            [
                "/p/target/test-classes",
                "/p/target/classes",
                "/p/a/target/classes",
                "/m2/lib.jar"
            ]
            .map(PathBuf::from)
        );
        assert!(entries("[ERROR] Failed: /p/pom.xml").is_empty());
    }

    #[test]
    fn maven_is_asked_without_building_first_then_compiling_and_through_its_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let commands = |dir: &Path| -> Vec<String> {
            attempts(Tool::Maven, dir)
                .iter()
                .map(Attempt::command)
                .collect()
        };
        assert_eq!(
            commands(dir.path()),
            ["mvn -q gauge:classpath", "mvn -q compile gauge:classpath"]
        );
        std::fs::write(dir.path().join("mvnw"), "").unwrap();
        assert_eq!(commands(dir.path())[0], "./mvnw -q gauge:classpath");
        assert_eq!(
            attempts(Tool::Gradle, dir.path())[0].command(),
            "gradle -q classpath -x test"
        );
    }

    #[test]
    fn a_run_compiles_the_test_sources_and_reads_the_classpath_in_one_call_through_the_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let command = |tool| build(tool, dir.path()).command();
        assert_eq!(
            command(Tool::Maven),
            "mvn -q test-compile gauge:classpath -DspecsDir=pom.xml"
        );
        assert_eq!(
            command(Tool::Gradle),
            "gradle -q testClasses classpath -x test"
        );
        std::fs::write(dir.path().join("mvnw"), "").unwrap();
        std::fs::write(dir.path().join("gradlew"), "").unwrap();
        assert_eq!(
            build(Tool::Maven, dir.path()).program,
            dir.path().join("mvnw")
        );
        assert_eq!(
            command(Tool::Maven),
            "./mvnw -q test-compile gauge:classpath -DspecsDir=pom.xml"
        );
        assert_eq!(
            command(Tool::Gradle),
            "./gradlew -q testClasses classpath -x test"
        );
    }

    #[test]
    fn an_error_maven_prints_with_its_prefix_twice_is_shown_with_it_once() {
        // What `mvn -q gauge:classpath` prints for a pom.xml it cannot parse.
        let printed = "[ERROR] [ERROR] Some problems were encountered while processing the POMs:\n\
                       [FATAL] Non-parseable POM /p/pom.xml: expected > to finsh end tag\n \
                       @ \n\
                       [ERROR] The build could not read 1 project -> [Help 1]\n";
        assert_eq!(
            shown(printed),
            [
                "[ERROR] Some problems were encountered while processing the POMs:",
                "[FATAL] Non-parseable POM /p/pom.xml: expected > to finsh end tag",
                " @",
                "[ERROR] The build could not read 1 project -> [Help 1]",
            ]
        );
        assert_eq!(tidy("[ERROR] [ERROR] [ERROR] x"), "[ERROR] x");
        assert_eq!(tidy("[ERROR] x [ERROR] y"), "[ERROR] x [ERROR] y");
        assert_eq!(tidy("[ERROR] [ERROR]"), "[ERROR] [ERROR]");
    }

    #[test]
    fn the_build_tool_is_known_by_its_build_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(tool(dir.path()), None);
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        assert_eq!(tool(dir.path()), Some(Tool::Gradle));
        std::fs::write(dir.path().join("pom.xml"), "").unwrap();
        assert_eq!(tool(dir.path()), Some(Tool::Maven));
    }

    #[test]
    fn a_failure_is_told_with_the_command_and_the_first_lines_it_printed() {
        let mut printed = String::from(
            "[ERROR] first\n[ERROR] \n\n/a/b.jar\n[ERROR] Re-run Maven using the -X switch to \
             enable full debug logging.\n[ERROR] [Help 1] http://cwiki.apache.org/x\n",
        );
        for i in 0..20 {
            printed.push_str(&format!("[ERROR] line {i}\n"));
        }
        let failure = Failure {
            command: "mvn -q gauge:classpath".into(),
            reason: "exited with code 1".into(),
            output: shown(&printed),
        };
        assert_eq!(failure.output.len(), SHOWN_LINES + 1);
        assert_eq!(failure.output[0], "[ERROR] first");
        assert_eq!(failure.output[1], "[ERROR] line 0");
        let message = failure.message(Path::new("/p"));
        assert!(
            message.starts_with(
                "The classpath could not be read, so the steps of the project's libraries are \
                 not known: `mvn -q gauge:classpath` exited with code 1 in /p.\n```\n[ERROR] first\n"
            ),
            "{message}"
        );
        assert!(message.ends_with("...\n```\nIt is read again when a build file changes."));
    }
}
