//! `gauge-kotlin-helper preview <file>`: what the preview task starts in
//! Zed's terminal. `gauge docs spectacle` makes an HTML page of the
//! specification or concept with Gauge's Spectacle plugin, in a folder of the
//! user's cache, and the page is opened with the system's command for opening
//! a file, which opens an HTML file in the default browser. When Gauge
//! lists no Spectacle among its plugins, the user is told to install it with
//! the extension's task.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use crate::run::{project_holding, word};
use crate::{library, version};

/// The Gauge plugin that makes the page.
const SPECTACLE: &str = "spectacle";

/// What the user is told when Gauge lists no Spectacle: the extension's task
/// "Gauge: install spectacle" installs it.
const MISSING: &str = "The page was not made: Gauge's Spectacle plugin is not installed. To \
                       install it, run the task \"Gauge: install spectacle\", then preview again.";

/// Where Spectacle writes its pages, in `html/` below it.
const OUT_DIR: &str = "spectacle_out_dir";

/// The system's command that opens a file with its default application.
const OPEN: &str = if cfg!(target_os = "macos") {
    "open"
} else {
    "xdg-open"
};

/// Makes the page of `file` and opens it. Returns only when it was not
/// opened.
pub fn preview(file: &str) -> ExitCode {
    let file = match std::path::absolute(file) {
        Ok(file) => file,
        Err(error) => {
            eprintln!("Gauge was not started: the working directory cannot be read ({error}).");
            return ExitCode::FAILURE;
        }
    };
    let Some(project) = project_holding(&file) else {
        return ExitCode::FAILURE;
    };
    // Gauge is given the file from the project's folder: Spectacle places
    // the page by the file's path from that folder, which it takes from
    // the working directory with every link resolved, and given the file's
    // whole path through a link (such as macOS's /tmp) it makes no page.
    let relative = file
        .strip_prefix(project)
        .expect("the project is a folder above the file");
    let Some(out) = library::cache_folder() else {
        eprintln!("Gauge was not started: HOME is not set, so the page has no folder.");
        return ExitCode::FAILURE;
    };
    let out = out.join("previews").join(library::project_key(project));
    let page = page(&out, relative);
    // A page left from an earlier preview is not this one.
    if let Err(error) = fs::remove_file(&page)
        && error.kind() != ErrorKind::NotFound
    {
        eprintln!(
            "Gauge was not started: the earlier page {} cannot be removed ({error}).",
            page.display()
        );
        return ExitCode::FAILURE;
    }
    match spectacle_installed(project) {
        Ok(Some(false)) => {
            eprintln!("{MISSING}");
            return ExitCode::FAILURE;
        }
        // Listed, or Gauge printed no list: `gauge docs` says what is wrong.
        Ok(_) => {}
        Err(error) => {
            eprintln!("Gauge was not started: `gauge` could not be run ({error}).");
            return ExitCode::from(127);
        }
    }
    println!(
        "> gauge docs spectacle {}",
        word(&relative.to_string_lossy())
    );
    let status = match Command::new("gauge")
        .args(["docs", SPECTACLE])
        .arg(relative)
        .current_dir(project)
        .env(OUT_DIR, &out)
        .stdin(Stdio::null())
        .status()
    {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Gauge was not started: `gauge` could not be run ({error}).");
            return ExitCode::from(127);
        }
    };
    if !status.success() {
        return status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .map_or(ExitCode::FAILURE, ExitCode::from);
    }
    if !page.is_file() {
        eprintln!(
            "The page was not opened: Spectacle made no page for {} ({} is missing).",
            relative.display(),
            page.display()
        );
        return ExitCode::FAILURE;
    }
    println!("> {OPEN} {}", word(&page.to_string_lossy()));
    let error = Command::new(OPEN).arg(&page).exec();
    eprintln!("The page was not opened: `{OPEN}` could not be run ({error}).");
    ExitCode::from(127)
}

/// Whether Gauge, asked in `project` as `gauge docs` is, lists Spectacle
/// among its plugins; `None` when it printed no list.
fn spectacle_installed(project: &Path) -> io::Result<Option<bool>> {
    let output = Command::new("gauge")
        .args(["--version", "--machine-readable"])
        .current_dir(project)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    Ok(version::lists_plugin(&output.stdout, SPECTACLE).filter(|_| output.status.success()))
}

/// Where Spectacle writes the page of the file at `relative` from the
/// project's folder when it writes to `out`.
fn page(out: &Path, relative: &Path) -> PathBuf {
    out.join("html").join(relative).with_extension("html")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_keeps_the_file_s_folders_and_its_name_up_to_the_last_dot() {
        assert_eq!(
            page(
                Path::new("/out"),
                Path::new("specs/sub dir/my file.v2.spec")
            ),
            Path::new("/out/html/specs/sub dir/my file.v2.html")
        );
        assert_eq!(
            page(Path::new("/out"), Path::new("specs/concepts/vowels.cpt")),
            Path::new("/out/html/specs/concepts/vowels.html")
        );
        assert_eq!(
            page(Path::new("/out"), Path::new("example.spec")),
            Path::new("/out/html/example.html")
        );
    }
}
