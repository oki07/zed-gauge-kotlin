//! Which Gauge the helper runs, read once when it starts from
//! `gauge --version --machine-readable`, and whether this extension
//! supports it.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

/// The oldest Gauge this extension supports: the first with a language
/// server, `gauge daemon --lsp`.
const OLDEST_SUPPORTED: Version = (0, 9, 0);

/// Major, minor and patch.
type Version = (u64, u64, u64);

/// Asks `gauge`, as the editor's settings name it, else `gauge` on PATH, for
/// its version. Gives the version as Gauge prints it, or why none was read.
pub fn query(gauge: Option<&Path>) -> Result<String, String> {
    let output = Command::new(gauge.unwrap_or(Path::new("gauge")))
        .args(["--version", "--machine-readable"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|error| format!("it cannot be run: {error}"))?;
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
    fn a_version_that_cannot_be_read_is_not_told() {
        for version in ["", "0.8", "0.8.x", "+0.8.0", "v0.8.0", "0..8"] {
            assert_eq!(unsupported(version), None, "{version}");
        }
    }
}
