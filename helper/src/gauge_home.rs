//! The Gauge home the daemon is started with.
//!
//! Gauge's daemon asks the language runner of the project's language (the
//! plugin `java` for a project of Kotlin steps) where steps are implemented,
//! and starts that runner as its plugin file, `plugins/<language>/<version>/
//! <language>.json` under the Gauge home (`GAUGE_HOME`, else `~/.gauge`),
//! says. The Java runner reads Java sources only. So the helper starts the
//! daemon with a Gauge home of its own: the user's configuration and plugins,
//! linked, and in place of the plugin `java` a plugin file that starts this
//! program's `runner`. Only the daemon sees it: `gauge run` keeps the user's
//! Gauge home and runs specifications with Gauge's Java runner.
//!
//! The user's Gauge home is the one Zed's settings name, when they name one
//! (`lsp.gauge.settings.gauge_home`). The extension then puts it in
//! GAUGE_HOME and the shell's own in [`SHELL_GAUGE_HOME`], since Gauge makes
//! a home that does not exist: a home the settings name that is not a
//! folder is not given to Gauge, and the shell's is used instead.

use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::settings;

/// The setting that names the user's Gauge home.
const SETTING: &str = "lsp.gauge.settings.gauge_home";

/// Where the extension keeps the shell's GAUGE_HOME, empty when the shell has
/// none, when it puts the Gauge home Zed's settings name in GAUGE_HOME.
const SHELL_GAUGE_HOME: &str = "GAUGE_KOTLIN_SHELL_GAUGE_HOME";

/// The language of the projects whose runner is replaced.
const LANGUAGE: &str = "java";

/// The start of a Gauge home's folder name, followed by the helper's
/// process id, a dash and a number.
const PREFIX: &str = "gauge-kotlin-helper-";

/// A Gauge home made for one helper, removed when it is dropped.
pub struct GaugeHome {
    path: PathBuf,
    /// The user's Gauge home it links.
    users: PathBuf,
}

impl GaugeHome {
    /// Makes the Gauge home in the system's folder for temporary files,
    /// readable by the user alone, from the user's own Gauge home, `users`.
    pub fn make(users: &Path) -> io::Result<GaugeHome> {
        let users = users.to_path_buf();
        let helper = std::env::current_exe()?;
        let base = std::env::temp_dir();
        remove_left_behind(&base);
        let mut attempt = 0;
        let path = loop {
            let path = base.join(format!("{PREFIX}{}-{attempt}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        };
        let home = GaugeHome { path, users };
        home.fill(&helper)?;
        Ok(home)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The user's Gauge home whose configuration and plugins it links.
    pub fn users(&self) -> &Path {
        &self.users
    }

    fn fill(&self, helper: &Path) -> io::Result<()> {
        let users = &self.users;
        let plugins = self.path.join("plugins");
        fs::create_dir(&plugins)?;
        let config = users.join("config");
        if config.exists() {
            symlink(config, self.path.join("config"))?;
        }
        if let Ok(installed) = fs::read_dir(users.join("plugins")) {
            for plugin in installed.flatten() {
                if plugin.file_name() != LANGUAGE {
                    symlink(plugin.path(), plugins.join(plugin.file_name()))?;
                }
            }
        }
        let version = env!("CARGO_PKG_VERSION");
        let folder = plugins.join(LANGUAGE).join(version);
        fs::create_dir_all(&folder)?;
        let run = json!([helper, "runner"]);
        let plugin = json!({
            "id": LANGUAGE,
            "version": version,
            "description": "Step implementations in Kotlin sources, read by gauge-kotlin-helper",
            "run": {"darwin": run, "linux": run, "windows": run},
            // The language Gauge registers the runner's files for.
            "lspLangId": "kotlin",
            "gRPCSupport": true,
            "gaugeVersionSupport": {"minimum": "0.9.0", "maximum": ""},
        });
        fs::write(folder.join(format!("{LANGUAGE}.json")), plugin.to_string())
    }
}

impl Drop for GaugeHome {
    fn drop(&mut self) {
        // The links are removed, not what they point to.
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Removes the Gauge homes in `base` of helpers that no longer run, as one
/// that was killed leaves its own: the folders named as [`GaugeHome::make`]
/// names them whose process id is no process's.
fn remove_left_behind(base: &Path) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(helper_of) else {
            continue;
        };
        // SAFETY: kill(2) with signal 0 only asks whether the process
        // exists, and touches no memory.
        let gone = unsafe { libc::kill(pid, 0) } == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// The process id in the name of a Gauge home's folder.
fn helper_of(name: &str) -> Option<libc::pid_t> {
    let (pid, attempt) = name.strip_prefix(PREFIX)?.split_once('-')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(attempt) {
        return None;
    }
    pid.parse().ok().filter(|pid| *pid > 0)
}

/// The user's Gauge home, where Gauge itself looks for it: GAUGE_HOME, else
/// `~/.gauge`. When GAUGE_HOME comes from Zed's settings, a leading `~` in it
/// is the user's home, and when it is not a folder, the shell's GAUGE_HOME is
/// taken in its place and the user is to be told so: gives that too.
pub fn users() -> (io::Result<PathBuf>, Option<String>) {
    users_from(
        std::env::var_os("GAUGE_HOME"),
        std::env::var_os(SHELL_GAUGE_HOME),
        std::env::var_os("HOME"),
    )
}

fn users_from(
    gauge_home: Option<OsString>,
    shell: Option<OsString>,
    home: Option<OsString>,
) -> (io::Result<PathBuf>, Option<String>) {
    let (shell, set) = match (shell, gauge_home.filter(|path| !path.is_empty())) {
        (Some(shell), Some(set)) => (shell, set),
        (_, gauge_home) => return (users_gauge_home_from(gauge_home, home), None),
    };
    let set = std::path::absolute(settings::path(&set, home.as_deref()))
        .unwrap_or_else(|_| PathBuf::from(&set));
    let unusable = match fs::metadata(&set) {
        Ok(found) if found.is_dir() => return (Ok(set), None),
        Ok(_) => io::Error::from_raw_os_error(libc::ENOTDIR),
        Err(error) => error,
    };
    let users = users_gauge_home_from(Some(shell), home);
    let instead = match &users {
        Ok(users) => format!(" Gauge uses `{}` instead.", users.display()),
        Err(_) => String::new(),
    };
    let message = format!(
        "Cannot use the Gauge home `{}` set as `{SETTING}` in Zed's settings: {unusable}.{instead}",
        set.display()
    );
    (users, Some(message))
}

fn users_gauge_home_from(
    gauge_home: Option<OsString>,
    home: Option<OsString>,
) -> io::Result<PathBuf> {
    match (gauge_home.filter(|path| !path.is_empty()), home) {
        (Some(path), _) => std::path::absolute(path),
        (None, Some(home)) => Ok(Path::new(&home).join(".gauge")),
        (None, None) => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "neither GAUGE_HOME nor HOME is set",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_gauge_home_is_gauge_home_else_dot_gauge_in_home() {
        let some = |path: &str| Some(OsString::from(path));
        assert_eq!(
            users_gauge_home_from(some("/custom"), some("/Users/demo")).unwrap(),
            Path::new("/custom")
        );
        assert_eq!(
            users_gauge_home_from(some(""), some("/Users/demo")).unwrap(),
            Path::new("/Users/demo/.gauge")
        );
        assert!(users_gauge_home_from(None, None).is_err());
    }

    #[test]
    fn the_gauge_home_the_settings_name_is_used_when_it_is_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let named = dir.path().join("named");
        fs::create_dir(&named).unwrap();
        let some = |path: &Path| Some(path.as_os_str().to_os_string());
        let (users, message) = users_from(some(&named), some(Path::new("")), some(dir.path()));
        assert_eq!(users.unwrap(), named);
        assert_eq!(message, None);
        // A leading `~` is the user's home.
        let (users, message) = users_from(
            Some("~/named".into()),
            some(Path::new("/shell")),
            some(dir.path()),
        );
        assert_eq!(users.unwrap(), named);
        assert_eq!(message, None);
        let (users, _) = users_from(Some("~".into()), some(Path::new("")), some(&named));
        assert_eq!(users.unwrap(), named);
    }

    #[test]
    fn a_gauge_home_the_settings_name_that_is_not_a_folder_gives_way_to_the_shells() {
        let dir = tempfile::tempdir().unwrap();
        let some = |path: &Path| Some(path.as_os_str().to_os_string());
        let missing = dir.path().join("missing");
        let (users, message) = users_from(
            some(&missing),
            some(Path::new("")),
            some(Path::new("/Users/demo")),
        );
        assert_eq!(users.unwrap(), Path::new("/Users/demo/.gauge"));
        assert_eq!(
            message.unwrap(),
            format!(
                "Cannot use the Gauge home `{}` set as `lsp.gauge.settings.gauge_home` in \
                 Zed's settings: No such file or directory (os error 2). Gauge uses \
                 `/Users/demo/.gauge` instead.",
                missing.display()
            )
        );
        assert!(!missing.exists());
        let file = dir.path().join("a-file");
        fs::write(&file, "").unwrap();
        let (users, message) = users_from(
            Some("~/a-file".into()),
            some(Path::new("/shell/home")),
            some(dir.path()),
        );
        assert_eq!(users.unwrap(), Path::new("/shell/home"));
        assert!(
            message.as_ref().unwrap().contains(&format!(
                "`{}` set as `lsp.gauge.settings.gauge_home` in Zed's settings: Not a directory",
                file.display()
            )),
            "{message:?}"
        );
    }

    #[test]
    fn the_homes_of_helpers_that_no_longer_run_are_removed_and_nothing_else() {
        let base = tempfile::tempdir().unwrap();
        let mut ended = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let ended_pid = ended.id();
        ended.wait().unwrap();
        let running_pid = std::process::id();
        let names = [
            format!("{PREFIX}{ended_pid}-0"),
            format!("{PREFIX}{ended_pid}-1"),
            format!("{PREFIX}{running_pid}-0"),
            format!("{PREFIX}{ended_pid}-x"),
            format!("other-{ended_pid}-0"),
        ];
        for name in &names {
            fs::create_dir(base.path().join(name)).unwrap();
            symlink(base.path(), base.path().join(name).join("config")).unwrap();
        }
        fs::write(base.path().join(format!("{PREFIX}{ended_pid}-2")), "a file").unwrap();
        remove_left_behind(base.path());
        let mut left: Vec<String> = fs::read_dir(base.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().into_string().unwrap())
            .collect();
        left.sort();
        let mut kept = vec![
            format!("{PREFIX}{ended_pid}-2"),
            format!("{PREFIX}{ended_pid}-x"),
            format!("{PREFIX}{running_pid}-0"),
            format!("other-{ended_pid}-0"),
        ];
        kept.sort();
        assert_eq!(left, kept);
    }

    #[test]
    fn the_home_links_the_users_and_names_the_helper_as_the_java_runner() {
        let users = tempfile::tempdir().unwrap();
        for folder in ["config", "plugins/java/1.0.1", "plugins/html-report/4.4.6"] {
            fs::create_dir_all(users.path().join(folder)).unwrap();
        }
        let home = GaugeHome {
            path: tempfile::tempdir().unwrap().keep(),
            users: users.path().to_path_buf(),
        };
        home.fill(Path::new("/bin/helper")).unwrap();
        let path = home.path().to_path_buf();
        assert_eq!(
            fs::read_link(path.join("config")).unwrap(),
            users.path().join("config")
        );
        assert_eq!(
            fs::read_link(path.join("plugins/html-report")).unwrap(),
            users.path().join("plugins/html-report")
        );
        let versions: Vec<_> = fs::read_dir(path.join("plugins/java"))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(versions.len(), 1);
        let plugin: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(versions[0].path().join("java.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(plugin["run"]["darwin"], json!(["/bin/helper", "runner"]));
        assert_eq!(plugin["gRPCSupport"], true);
        drop(home);
        assert!(!path.exists());
        assert!(users.path().join("plugins/java/1.0.1").exists());
    }
}
