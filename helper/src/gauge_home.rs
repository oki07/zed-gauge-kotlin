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

use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt, symlink};
use std::path::{Path, PathBuf};

use serde_json::json;

/// The language of the projects whose runner is replaced.
const LANGUAGE: &str = "java";

/// A Gauge home made for one helper, removed when it is dropped.
pub struct GaugeHome {
    path: PathBuf,
}

impl GaugeHome {
    /// Makes the Gauge home in the system's folder for temporary files,
    /// readable by the user alone, from the user's own Gauge home.
    pub fn make() -> io::Result<GaugeHome> {
        let users = users_gauge_home()?;
        let helper = std::env::current_exe()?;
        let base = std::env::temp_dir();
        let mut attempt = 0;
        let path = loop {
            let path = base.join(format!(
                "gauge-kotlin-helper-{}-{attempt}",
                std::process::id()
            ));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => break path,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {
                    attempt += 1;
                }
                Err(error) => return Err(error),
            }
        };
        let home = GaugeHome { path };
        home.fill(&users, &helper)?;
        Ok(home)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn fill(&self, users: &Path, helper: &Path) -> io::Result<()> {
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

/// The user's Gauge home, where Gauge itself looks for it.
fn users_gauge_home() -> io::Result<PathBuf> {
    users_gauge_home_from(std::env::var_os("GAUGE_HOME"), std::env::var_os("HOME"))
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
    fn the_home_links_the_users_and_names_the_helper_as_the_java_runner() {
        let users = tempfile::tempdir().unwrap();
        for folder in ["config", "plugins/java/1.0.1", "plugins/html-report/4.4.6"] {
            fs::create_dir_all(users.path().join(folder)).unwrap();
        }
        let home = GaugeHome {
            path: tempfile::tempdir().unwrap().keep(),
        };
        home.fill(users.path(), Path::new("/bin/helper")).unwrap();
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
