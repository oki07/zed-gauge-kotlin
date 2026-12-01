//! Paths as the user writes them in Zed's settings
//! (`lsp.gauge.settings.gauge_path` and `gauge_home`), which the extension
//! passes on as they are written.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// `written` with a leading `~` read as the user's home, `home` (HOME), as
/// a shell reads it: `~` alone, or `~/` and the rest. Any other path is kept
/// as it is, so a relative one is taken from the helper's folder, the Gauge
/// project's.
pub fn path(written: &OsStr, home: Option<&OsStr>) -> PathBuf {
    match (home.filter(|home| !home.is_empty()), written.as_bytes()) {
        (Some(home), b"~") => PathBuf::from(home),
        (Some(home), [b'~', b'/', rest @ ..]) => Path::new(home).join(OsStr::from_bytes(rest)),
        _ => PathBuf::from(written),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leading_tilde_is_the_users_home_and_nothing_else_is_changed() {
        let read = |written: &str| path(OsStr::new(written), Some(OsStr::new("/Users/demo")));
        assert_eq!(read("~"), Path::new("/Users/demo"));
        assert_eq!(read("~/gauge/home"), Path::new("/Users/demo/gauge/home"));
        assert_eq!(read("/opt/gauge"), Path::new("/opt/gauge"));
        assert_eq!(read("tools/gauge"), Path::new("tools/gauge"));
        assert_eq!(read("~other/gauge"), Path::new("~other/gauge"));
        assert_eq!(read("tools/~/gauge"), Path::new("tools/~/gauge"));
        assert_eq!(path(OsStr::new("~/gauge"), None), Path::new("~/gauge"));
        assert_eq!(
            path(OsStr::new("~/gauge"), Some(OsStr::new(""))),
            Path::new("~/gauge")
        );
    }
}
