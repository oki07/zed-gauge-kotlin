//! The helper's log: one line per event and per message, in the project's
//! `logs` directory next to Gauge's own logs.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub const FILE_NAME: &str = "gauge-kotlin-helper.log";

/// Where the log is moved when it is full, replacing the one moved before.
const OLD_FILE_NAME: &str = "gauge-kotlin-helper.log.old";

/// The size the log does not grow beyond: the size at which Gauge rolls its
/// own logs in the same directory.
const MAX_BYTES: u64 = 10 * 1024 * 1024;

/// Where the log of a helper started in `project` is written.
pub fn path(project: &Path) -> PathBuf {
    project.join("logs").join(FILE_NAME)
}

/// A log shared by the helper's threads. Every line starts with the time in
/// UTC and the helper's process id, so the lines of two helpers writing to
/// the same file can be told apart. A line that would take the file beyond
/// its limit first moves it to [`OLD_FILE_NAME`], so the two files together
/// stay within twice the limit.
#[derive(Clone)]
pub struct Log {
    /// The log's path, locked while a line is written to it.
    file: Option<Arc<Mutex<PathBuf>>>,
    max_bytes: u64,
    pid: u32,
}

impl Log {
    /// Opens the log of a helper started in `project`. When it cannot be
    /// opened the helper still runs, and says so on standard error.
    pub fn open(project: &Path) -> Log {
        Log::with_limit(project, MAX_BYTES)
    }

    fn with_limit(project: &Path, max_bytes: u64) -> Log {
        let path = path(project);
        let opened = path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|()| append(&path));
        let file = match opened {
            Ok(_) => Some(Arc::new(Mutex::new(path))),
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
            max_bytes,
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
        let Ok(path) = file.lock() else { return };
        // The file is opened for every line, so that each line goes to the
        // file now at the path, also after another helper has moved it.
        if fs::metadata(&*path)
            .is_ok_and(|file| file.len() > 0 && file.len() + line.len() as u64 > self.max_bytes)
        {
            let _ = fs::rename(&*path, path.with_file_name(OLD_FILE_NAME));
        }
        if let Ok(mut file) = append(&path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}

fn append(path: &Path) -> std::io::Result<fs::File> {
    OpenOptions::new().create(true).append(true).open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(project: &Path, name: &str) -> String {
        fs::read_to_string(project.join("logs").join(name)).unwrap_or_default()
    }

    #[test]
    fn moves_a_full_log_aside_and_goes_on_in_a_new_one() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let log = Log::with_limit(project, 400);
        for n in 0..100 {
            log.line(&format!("line {n:03}"));
        }
        let new = read(project, FILE_NAME);
        let old = read(project, OLD_FILE_NAME);
        assert!(new.len() <= 400, "{}", new.len());
        assert!(old.len() <= 400, "{}", old.len());
        assert!(new.ends_with(" line 099\n"), "{new}");
        let last_old = old.lines().last().unwrap();
        let first_new = new.lines().next().unwrap();
        let number = |line: &str| line.rsplit(' ').next().unwrap().parse::<u32>().unwrap();
        assert_eq!(number(last_old) + 1, number(first_new));
    }

    #[test]
    fn two_helpers_both_write_to_the_new_log_after_one_moved_it() {
        let project = tempfile::tempdir().unwrap();
        let project = project.path();
        let first = Log::with_limit(project, 300);
        let second = Log::with_limit(project, 300);
        second.line("second started");
        while !project.join("logs").join(OLD_FILE_NAME).exists() {
            first.line("first");
        }
        second.line("second again");
        let new = read(project, FILE_NAME);
        assert!(new.ends_with(" second again\n"), "{new}");
        assert!(read(project, OLD_FILE_NAME).contains(" second started\n"));
    }
}
