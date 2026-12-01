//! The native helper of the Gauge for Kotlin Zed extension.
//!
//! `gauge-kotlin-helper lsp` is the language server Zed starts for Gauge
//! files: it runs `gauge daemon --lsp` in the project directory, passes the
//! language server protocol through in both directions, and starts the
//! daemon again when it stops while the editor still uses it.

mod daemon;
mod log;
mod lsp;
mod session;

use std::process::ExitCode;

const USAGE: &str = "usage: gauge-kotlin-helper lsp

  lsp    run `gauge daemon --lsp` in the current directory and pass the
         language server protocol through between it and the editor,
         starting the daemon again when it stops on its own";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["lsp"] => lsp::run(),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
