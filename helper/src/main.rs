//! The native helper of the Gauge for Kotlin Zed extension.
//!
//! `gauge-kotlin-helper lsp` is the language server Zed starts for Gauge
//! files. In a Gauge project's folder it runs `gauge daemon --lsp` there,
//! passes the language server protocol through in both directions, and
//! starts the daemon again when it stops while the editor still uses it. In
//! any other folder it waits for documents of Gauge projects below it, and
//! runs one more helper in each such project's folder.

mod daemon;
mod log;
mod lsp;
mod router;
mod session;
mod version;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: gauge-kotlin-helper lsp [--gauge <path>]

  lsp    in a Gauge project (a directory with manifest.json): run
         `gauge daemon --lsp` there and pass the language server protocol
         through between it and the editor, starting the daemon again when
         it stops on its own; in any other directory: do the same for each
         Gauge project below it that the editor opens a document of

  --gauge <path>
         the Gauge executable, used as it is; without it, `gauge` on PATH";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["lsp", rest @ ..] if matches!(rest, [] | ["--gauge", _]) => {
            let gauge = rest.get(1).map(PathBuf::from);
            if Path::new(router::MANIFEST).is_file() {
                lsp::run(gauge)
            } else {
                router::run(gauge)
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
