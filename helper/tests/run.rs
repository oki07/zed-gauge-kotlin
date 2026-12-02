//! The `run` command as a run task starts it: from a folder of a Gauge
//! project, it builds the project with the build tool and then runs
//! `gauge run` with the classpath the build tool printed. The build tools
//! and Gauge here are scripts that say how they were called.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// A `gauge` that prints how it was called and ends with code 3.
const GAUGE: &str = "#!/bin/sh\n\
                     echo \"gauge $* | in $PWD | classpath ${gauge_custom_classpath-none}\"\n\
                     touch \"$(dirname \"$0\")/gauge-ran\"\n\
                     exit 3\n";

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A folder with `bin/gauge` and a Gauge project in `project/`, with the
/// given build file and a folder of specifications.
fn setup(build_file: Option<&str>) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    script(&bin.join("gauge"), GAUGE);
    let project = dir.path().join("project");
    fs::create_dir_all(project.join("specs/area")).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    if let Some(build_file) = build_file {
        fs::write(project.join(build_file), "").unwrap();
    }
    (dir, project)
}

/// Runs `gauge-kotlin-helper run <args>` in `folder`, with `bin` alone in
/// front of the system's own folders on PATH.
fn run(dir: &Path, folder: &Path, args: &[&str]) -> Output {
    Command::new(HELPER)
        .arg("run")
        .args(args)
        .current_dir(folder)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.join("bin").display()),
        )
        .env_remove("gauge_custom_classpath")
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn maven_compiles_and_gauge_runs_in_the_project_with_its_classpath_and_the_arguments_unchanged() {
    let (dir, project) = setup(Some("pom.xml"));
    // What a build that validates the specifications prints before the
    // classpath, and one classpath line per module.
    script(
        &dir.path().join("bin/mvn"),
        "#!/bin/sh\n\
         echo \"mvn $*\" > \"$(dirname \"$0\")/mvn-args\"\n\
         echo 'SLF4J: Failed to load class \"org.slf4j.impl.StaticLoggerBinder\".'\n\
         echo 'No errors found.'\n\
         echo '/p/target/test-classes:/p/target/classes'\n\
         echo '/p/a/target/classes:/m2/lib.jar:/p/target/classes'\n",
    );
    let output = run(
        dir.path(),
        &project.join("specs/area"),
        &["/p/specs/a b.spec:12", "--tags", "x"],
    );
    let stdout = text(&output.stdout);
    assert_eq!(
        fs::read_to_string(dir.path().join("bin/mvn-args")).unwrap(),
        "mvn -q test-compile gauge:classpath\n"
    );
    assert_eq!(
        stdout,
        format!(
            "> mvn -q test-compile gauge:classpath\n\
             SLF4J: Failed to load class \"org.slf4j.impl.StaticLoggerBinder\".\n\
             No errors found.\n\
             > gauge run '/p/specs/a b.spec:12' --tags x\n\
             gauge run /p/specs/a b.spec:12 --tags x | in {} | classpath \
             /p/target/test-classes:/p/target/classes:/p/a/target/classes:/m2/lib.jar\n",
            project.canonicalize().unwrap().display()
        ),
        "{}",
        text(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn the_project_s_wrapper_builds_it_instead_of_the_tool_on_path() {
    let (dir, project) = setup(Some("build.gradle.kts"));
    script(
        &dir.path().join("bin/gradle"),
        "#!/bin/sh\necho '/on/path/classes'\n",
    );
    script(
        &project.join("gradlew"),
        "#!/bin/sh\necho \"gradlew $*\" > gradlew-args\necho '/wrapper/classes'\n",
    );
    let output = run(dir.path(), &project, &[]);
    let stdout = text(&output.stdout);
    assert_eq!(
        fs::read_to_string(project.join("gradlew-args")).unwrap(),
        "gradlew -q testClasses classpath -x test\n"
    );
    assert!(
        stdout.starts_with("> ./gradlew -q testClasses classpath -x test\n> gauge run\n"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("| classpath /wrapper/classes\n"),
        "{stdout}"
    );
}

#[test]
fn a_failed_build_is_shown_and_gauge_is_not_started() {
    let (dir, project) = setup(Some("pom.xml"));
    // What Maven prints, with its prefix twice, for a pom.xml it cannot
    // parse.
    script(
        &dir.path().join("bin/mvn"),
        "#!/bin/sh\n\
         echo '[ERROR] [ERROR] Some problems were encountered while processing the POMs:'\n\
         echo '[ERROR] The build could not read 1 project -> [Help 1]'\n\
         exit 1\n",
    );
    let output = run(dir.path(), &project.join("specs"), &["specs"]);
    assert_eq!(
        text(&output.stdout),
        "> mvn -q test-compile gauge:classpath\n\
         [ERROR] Some problems were encountered while processing the POMs:\n\
         [ERROR] The build could not read 1 project -> [Help 1]\n"
    );
    assert_eq!(
        text(&output.stderr),
        "Gauge was not started: `mvn -q test-compile gauge:classpath` exited with code 1.\n"
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!dir.path().join("bin/gauge-ran").exists());
}

#[test]
fn a_build_that_prints_no_classpath_does_not_start_gauge() {
    let (dir, project) = setup(Some("pom.xml"));
    script(
        &dir.path().join("bin/mvn"),
        "#!/bin/sh\necho 'No errors found.'\n",
    );
    let output = run(dir.path(), &project, &[]);
    assert_eq!(
        text(&output.stderr),
        "Gauge was not started: `mvn -q test-compile gauge:classpath` printed no classpath.\n"
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(!dir.path().join("bin/gauge-ran").exists());
}

#[test]
fn a_project_without_a_build_tool_runs_gauge_alone() {
    let (dir, project) = setup(None);
    let output = run(dir.path(), &project.join("specs/area"), &["specs"]);
    assert_eq!(
        text(&output.stdout),
        format!(
            "> gauge run specs\ngauge run specs | in {} | classpath none\n",
            project.canonicalize().unwrap().display()
        )
    );
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn outside_a_gauge_project_nothing_runs() {
    let (dir, project) = setup(Some("pom.xml"));
    fs::write(project.join("manifest.json"), r#"{"name": "a web app"}"#).unwrap();
    let output = run(dir.path(), &project.join("specs"), &[]);
    let stderr = text(&output.stderr);
    assert!(
        stderr.starts_with("Gauge was not started: ") && stderr.contains(" is in no Gauge project"),
        "{stderr}"
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stdout).is_empty());
}
