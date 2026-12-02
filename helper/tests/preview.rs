//! The `preview` command as the preview task starts it: Gauge makes the
//! file's page with Spectacle into the helper's cache folder, and the page is
//! opened; when Gauge lists no Spectacle, the user is told to install it.
//! Gauge and the opening command here are scripts that say how they were
//! called.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// What `gauge --version --machine-readable` prints when Spectacle is
/// installed, as Gauge 1.6.38 prints it, and when no plugin is.
const LISTS_SPECTACLE: &str = r#"{
    "version": "1.6.38",
    "commitHash": "",
    "plugins": [
        {
            "name": "html-report",
            "version": "4.4.6"
        },
        {
            "name": "spectacle",
            "version": "0.2.4"
        }
    ]
}"#;
const LISTS_NONE: &str = r#"{
    "version": "1.6.38",
    "commitHash": "",
    "plugins": []
}"#;

/// What Spectacle does for `gauge docs spectacle <file>`: it writes the page
/// where Spectacle writes it, from the path it is given from the project's
/// folder; and the script says how it was called.
const DOCS: &str = "echo \"gauge $* | in $PWD\" > \"$(dirname \"$0\")/gauge-args\"\n\
                    page=\"$spectacle_out_dir/html/${3%.*}.html\"\n\
                    mkdir -p \"$(dirname \"$page\")\"\n\
                    echo \"<h1>page of $3</h1>\" > \"$page\"\n\
                    echo 'Succesfully converted specs to html'\n";

/// A `gauge` that prints `version` for `--version --machine-readable` and
/// runs `docs` for anything else.
fn gauge(version: &str, docs: &str) -> String {
    format!(
        "#!/bin/sh\n\
         if [ \"$*\" = '--version --machine-readable' ]; then\n\
         cat <<'EOF'\n{version}\nEOF\n\
         exit 0\n\
         fi\n\
         {docs}"
    )
}

/// A Gauge with Spectacle.
fn with_spectacle() -> String {
    gauge(LISTS_SPECTACLE, DOCS)
}

/// What opens a file, on macOS and elsewhere: it keeps what it was given.
const OPEN: &str = "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/opened\"\n";

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A folder with `bin/gauge`, `bin/open`, `bin/xdg-open`, a cache folder,
/// and a Gauge project in `project/` with a specification and a concept.
fn setup(gauge: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    script(&bin.join("gauge"), gauge);
    script(&bin.join("open"), OPEN);
    script(&bin.join("xdg-open"), OPEN);
    let project = dir.path().join("project");
    fs::create_dir_all(project.join("specs/sub dir/concepts")).unwrap();
    fs::write(project.join("manifest.json"), r#"{"Language": "java"}"#).unwrap();
    fs::write(project.join("specs/sub dir/a b.spec"), "# A B\n").unwrap();
    fs::write(project.join("specs/sub dir/concepts/c.cpt"), "# C\n").unwrap();
    (dir, project)
}

/// Runs `gauge-kotlin-helper preview <file>` in `folder`, with `bin` alone
/// in front of the system's own folders on PATH and the cache in `cache`.
fn preview(dir: &Path, folder: &Path, file: &Path) -> Output {
    Command::new(HELPER)
        .arg("preview")
        .arg(file)
        .current_dir(folder)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.join("bin").display()),
        )
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .output()
        .unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn opener() -> &'static str {
    if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

/// The page the preview of `relative` opens, below the project's folder of
/// previews in the cache.
fn page_of(dir: &Path, relative: &str) -> PathBuf {
    let previews = dir.join("cache/gauge-kotlin-helper/previews");
    let projects: Vec<PathBuf> = fs::read_dir(&previews)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(projects.len(), 1, "{projects:?}");
    let name = projects[0].file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("project-"), "{name}");
    projects[0].join("html").join(relative)
}

#[test]
fn gauge_makes_the_page_of_a_specification_from_the_project_s_folder_and_it_is_opened() {
    let (dir, project) = setup(&with_spectacle());
    // The task's file, given in full from another folder of the project.
    let file = project.join("specs/sub dir/a b.spec");
    let output = preview(dir.path(), &project.join("specs"), &file);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    assert_eq!(
        fs::read_to_string(dir.path().join("bin/gauge-args")).unwrap(),
        format!(
            "gauge docs spectacle specs/sub dir/a b.spec | in {}\n",
            project.canonicalize().unwrap().display()
        )
    );
    let page = page_of(dir.path(), "specs/sub dir/a b.html");
    assert_eq!(
        fs::read_to_string(&page).unwrap(),
        "<h1>page of specs/sub dir/a b.spec</h1>\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("bin/opened")).unwrap(),
        format!("{}\n", page.display())
    );
    assert_eq!(
        text(&output.stdout),
        format!(
            "> gauge docs spectacle 'specs/sub dir/a b.spec'\n\
             Succesfully converted specs to html\n\
             > {} '{}'\n",
            opener(),
            page.display()
        )
    );
}

#[test]
fn the_page_of_a_concept_is_made_and_opened_the_same_way() {
    let (dir, project) = setup(&with_spectacle());
    let output = preview(
        dir.path(),
        &project,
        Path::new("specs/sub dir/concepts/c.cpt"),
    );
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let page = page_of(dir.path(), "specs/sub dir/concepts/c.html");
    assert_eq!(
        fs::read_to_string(&page).unwrap(),
        "<h1>page of specs/sub dir/concepts/c.cpt</h1>\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("bin/opened")).unwrap(),
        format!("{}\n", page.display())
    );
}

#[test]
fn when_gauge_fails_nothing_is_opened_and_the_task_ends_with_its_code() {
    let (dir, project) = setup(&gauge(
        LISTS_SPECTACLE,
        "echo 'Spectacle could not read the file.'\nexit 3\n",
    ));
    let output = preview(
        dir.path(),
        &project,
        &project.join("specs/sub dir/a b.spec"),
    );
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(
        text(&output.stdout),
        "> gauge docs spectacle 'specs/sub dir/a b.spec'\n\
         Spectacle could not read the file.\n"
    );
    assert!(!dir.path().join("bin/opened").exists());
}

#[test]
fn when_gauge_lists_no_spectacle_the_task_ends_by_telling_to_install_it_with_a_task() {
    let (dir, project) = setup(&gauge(LISTS_NONE, DOCS));
    let output = preview(
        dir.path(),
        &project,
        &project.join("specs/sub dir/a b.spec"),
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(text(&output.stdout), "");
    assert_eq!(
        text(&output.stderr),
        "The page was not made: Gauge's Spectacle plugin is not installed. To install it, run \
         the task \"Gauge: install spectacle\", then preview again.\n"
    );
    assert!(!dir.path().join("bin/gauge-args").exists());
    assert!(!dir.path().join("bin/opened").exists());
}

#[test]
fn when_gauge_prints_no_list_of_plugins_gauge_docs_runs_and_says_what_is_wrong() {
    let (dir, project) = setup(&gauge(
        "Gauge version: 1.6.38",
        "echo 'Plugin spectacle is not installed. To install, run `gauge install spectacle`.'\n\
         exit 1\n",
    ));
    let output = preview(
        dir.path(),
        &project,
        &project.join("specs/sub dir/a b.spec"),
    );
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stdout),
        "> gauge docs spectacle 'specs/sub dir/a b.spec'\n\
         Plugin spectacle is not installed. To install, run `gauge install spectacle`.\n"
    );
    assert!(!dir.path().join("bin/opened").exists());
}

#[test]
fn when_there_is_no_gauge_the_task_says_so() {
    let (dir, project) = setup(&with_spectacle());
    fs::remove_file(dir.path().join("bin/gauge")).unwrap();
    let output = preview(
        dir.path(),
        &project,
        &project.join("specs/sub dir/a b.spec"),
    );
    assert_eq!(output.status.code(), Some(127));
    assert_eq!(text(&output.stdout), "");
    assert!(
        text(&output.stderr).starts_with("Gauge was not started: `gauge` could not be run ("),
        "{}",
        text(&output.stderr)
    );
    assert!(!dir.path().join("bin/opened").exists());
}

#[test]
fn a_page_left_from_an_earlier_preview_is_not_opened_when_gauge_makes_none() {
    let (dir, project) = setup(&with_spectacle());
    let file = project.join("specs/sub dir/a b.spec");
    let first = preview(dir.path(), &project, &file);
    assert_eq!(first.status.code(), Some(0), "{}", text(&first.stderr));
    let page = page_of(dir.path(), "specs/sub dir/a b.html");
    fs::remove_file(dir.path().join("bin/opened")).unwrap();
    script(&dir.path().join("bin/gauge"), &gauge(LISTS_SPECTACLE, ""));
    let output = preview(dir.path(), &project, &file);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        text(&output.stderr),
        format!(
            "The page was not opened: Spectacle made no page for specs/sub dir/a b.spec ({} is \
             missing).\n",
            page.display()
        )
    );
    assert!(!page.exists());
    assert!(!dir.path().join("bin/opened").exists());
}

#[test]
fn a_file_in_no_gauge_project_is_not_given_to_gauge() {
    let (dir, project) = setup(&with_spectacle());
    fs::remove_file(project.join("manifest.json")).unwrap();
    let file = project.join("specs/sub dir/a b.spec");
    let output = preview(dir.path(), &project, &file);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        text(&output.stderr).starts_with(&format!(
            "Gauge was not started: {} is in no Gauge project",
            file.display()
        )),
        "{}",
        text(&output.stderr)
    );
    assert!(!dir.path().join("bin/gauge-args").exists());
    assert!(!dir.path().join("bin/opened").exists());
}
