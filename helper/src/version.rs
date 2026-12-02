//! Which Gauge the helper runs, read once when it starts from
//! `gauge --version --machine-readable`, and whether this extension
//! supports it; and whether Gauge lists a plugin in that same answer.

use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::thread;

use serde_json::Value;

/// The oldest Gauge this extension supports: the first with a language
/// server, `gauge daemon --lsp`.
const OLDEST_SUPPORTED: Version = (0, 9, 0);

/// Major, minor and patch.
type Version = (u64, u64, u64);

/// `gauge --version --machine-readable` while it runs, in a process group
/// of its own, so that it can be stopped with whatever it started.
pub struct Query {
    group: Option<libc::pid_t>,
}

impl Query {
    /// Asks `gauge`, as the editor's settings name it, else `gauge` on
    /// PATH, with `gauge_home` as its Gauge home (none: no GAUGE_HOME), for
    /// its version, and gives `answer`, from another thread, the version as
    /// Gauge prints it, or why none was read.
    pub fn start(
        gauge: Option<&Path>,
        gauge_home: Option<&Path>,
        answer: impl FnOnce(Result<String, String>) + Send + 'static,
    ) -> Query {
        let mut command = Command::new(gauge.unwrap_or(Path::new("gauge")));
        match gauge_home {
            Some(gauge_home) => command.env("GAUGE_HOME", gauge_home),
            None => command.env_remove("GAUGE_HOME"),
        };
        let spawned = command
            .args(["--version", "--machine-readable"])
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(child) => {
                let group = libc::pid_t::try_from(child.id()).expect("a process id fits pid_t");
                thread::spawn(move || answer(read(child.wait_with_output())));
                Query { group: Some(group) }
            }
            Err(error) => {
                answer(Err(format!("it cannot be run: {error}")));
                Query { group: None }
            }
        }
    }

    /// Stops it and whatever it started, if they still run.
    pub fn stop(&self) {
        if let Some(group) = self.group {
            // SAFETY: kill(2) takes plain integers and touches no memory.
            // It fails, harmlessly, when the group has no process left.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

/// The version in what `gauge --version --machine-readable` printed.
fn read(output: io::Result<Output>) -> Result<String, String> {
    let output = output.map_err(|error| format!("it could not be read: {error}"))?;
    if !output.status.success() {
        return Err(format!("it exited with {}", output.status));
    }
    let printed = serde_json::from_slice::<Value>(&output.stdout)
        .map_err(|error| format!("what it printed is not JSON: {error}"))?;
    printed["version"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "what it printed names no version".to_string())
}

/// Whether what `gauge --version --machine-readable` printed, `printed`,
/// lists `plugin` among Gauge's installed plugins; `None` when it names no
/// list of plugins.
pub fn lists_plugin(printed: &[u8], plugin: &str) -> Option<bool> {
    let printed = serde_json::from_slice::<Value>(printed).ok()?;
    let plugins = printed["plugins"].as_array()?;
    Some(plugins.iter().any(|listed| listed["name"] == plugin))
}

/// What the user is told when `version` is older than the oldest Gauge this
/// extension supports; `None` when it is not, or cannot be read.
pub fn unsupported(version: &str) -> Option<String> {
    let (major, minor, patch) = OLDEST_SUPPORTED;
    (parse(version)? < OLDEST_SUPPORTED).then(|| {
        format!(
            "Unsupported Gauge version '{version}'. This version of the Gauge for Kotlin \
             extension only works with Gauge version >= {major}.{minor}.{patch}."
        )
    })
}

/// A version as Gauge prints it: three numbers, and after a nightly build's
/// the build's name, such as `1.6.38.nightly-2026-01-01`.
fn parse(version: &str) -> Option<Version> {
    let mut parts = version.split('.');
    let mut number = || {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    Some((number()?, number()?, number()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gauge_older_than_the_oldest_supported_is_told_as_gauge_s_editors_tell_it() {
        assert_eq!(
            unsupported("0.8.5").as_deref(),
            Some(
                "Unsupported Gauge version '0.8.5'. This version of the Gauge for Kotlin \
                 extension only works with Gauge version >= 0.9.0."
            )
        );
    }

    #[test]
    fn the_oldest_supported_and_later_ones_are_supported() {
        for version in ["0.9.0", "0.9.10", "1.0.0", "1.6.38"] {
            assert_eq!(unsupported(version), None, "{version}");
        }
    }

    #[test]
    fn versions_are_compared_number_by_number() {
        // As text, "0.10.0" comes before "0.9.0", and "0.8.10" after it.
        assert_eq!(unsupported("0.10.0"), None);
        assert!(unsupported("0.8.10").is_some());
    }

    #[test]
    fn a_nightly_build_is_compared_by_its_three_numbers() {
        assert_eq!(unsupported("1.6.38.nightly-2026-01-01"), None);
        assert!(unsupported("0.8.0.nightly-2017-01-01").is_some());
    }

    #[test]
    fn a_plugin_is_listed_only_by_its_name_in_gauge_s_list_of_plugins() {
        let printed = br#"{
            "version": "1.6.38",
            "commitHash": "",
            "plugins": [
                {"name": "html-report", "version": "4.4.6"},
                {"name": "spectacle", "version": "0.2.4"}
            ]
        }"#;
        assert_eq!(lists_plugin(printed, "spectacle"), Some(true));
        assert_eq!(lists_plugin(printed, "html-report"), Some(true));
        assert_eq!(lists_plugin(printed, "screenshot"), Some(false));
        assert_eq!(lists_plugin(printed, "4.4.6"), Some(false));
        let none = br#"{"version": "1.6.38", "commitHash": "", "plugins": []}"#;
        assert_eq!(lists_plugin(none, "spectacle"), Some(false));
    }

    #[test]
    fn no_plugin_is_listed_or_missing_when_gauge_printed_no_list() {
        for printed in [
            &b"Gauge version: 1.6.38\nPlugins\n-------\nspectacle (0.2.4)\n"[..],
            br#"{"version": "1.6.38"}"#,
            br#"{"version": "1.6.38", "plugins": null}"#,
            b"",
        ] {
            assert_eq!(
                lists_plugin(printed, "spectacle"),
                None,
                "{}",
                String::from_utf8_lossy(printed)
            );
        }
    }

    #[test]
    fn a_version_that_cannot_be_read_is_not_told() {
        for version in ["", "0.8", "0.8.x", "+0.8.0", "v0.8.0", "0..8"] {
            assert_eq!(unsupported(version), None, "{version}");
        }
    }
}
