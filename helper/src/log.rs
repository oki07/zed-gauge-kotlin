//! The helper's log: one line per event and per message, in the project's
//! `logs` directory next to Gauge's own logs.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub const FILE_NAME: &str = "gauge-kotlin-helper.log";

/// Where the log of a helper started in `project` is written.
pub fn path(project: &Path) -> PathBuf {
    project.join("logs").join(FILE_NAME)
}

/// An append-only log shared by the helper's threads. Every line starts with
/// the time in UTC and the helper's process id, so the lines of two helpers
/// writing to the same file can be told apart.
#[derive(Clone)]
pub struct Log {
    file: Option<Arc<Mutex<File>>>,
    pid: u32,
}

impl Log {
    /// Opens the log of a helper started in `project`. When it cannot be
    /// opened the helper still runs, and says so on standard error.
    pub fn open(project: &Path) -> Log {
        let path = path(project);
        let file = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| OpenOptions::new().create(true).append(true).open(&path));
        let file = match file {
            Ok(file) => Some(Arc::new(Mutex::new(file))),
            Err(error) => {
                eprintln!(
                    "gauge-kotlin-helper: cannot write the log {}: {error}",
                    path.display()
                );
                None
            }
        };
        Log {
            file,
            pid: std::process::id(),
        }
    }

    pub fn line(&self, text: &str) {
        let Some(file) = &self.file else { return };
        let line = format!(
            "{} {} {}\n",
            humantime::format_rfc3339_millis(SystemTime::now()),
            self.pid,
            text
        );
        if let Ok(mut file) = file.lock() {
            let _ = file.write_all(line.as_bytes());
        }
    }
}
