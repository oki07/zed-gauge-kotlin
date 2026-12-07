//! The native helper of the Gauge for Kotlin Zed extension.
//!
//! `gauge-kotlin-helper lsp` is the language server Zed starts for Gauge
//! files. In a Gauge project's folder it runs `gauge daemon --lsp` there,
//! passes the language server protocol through in both directions, and
//! starts the daemon again when it stops while the editor still uses it. In
//! any other folder it waits for documents of Gauge projects below it, and
//! runs one more helper in each such project's folder.
//!
//! `gauge-kotlin-helper runner` is what that daemon starts as the language
//! runner of the project: it answers the daemon's questions about step
//! implementations from the project's Kotlin sources.
//!
//! `gauge-kotlin-helper run` is what the extension's run tasks start: it
//! compiles the project with its build tool and runs `gauge run` with the
//! classpath that gives.
//!
//! `gauge-kotlin-helper debug` is the debug adapter of the extension's
//! debug tasks: it starts `gauge run` as `run` does, with Gauge's Java
//! runner waiting for a debugger, and passes the Debug Adapter Protocol
//! through to a JVM debug adapter that attaches to the runner.
//!
//! `gauge-kotlin-helper preview` is what the extension's preview task
//! starts: it makes an HTML page of a specification or concept with
//! `gauge docs spectacle` and opens it in the default browser.

mod api;
mod classfile;
mod classpath;
mod columns;
mod completion;
mod concept;
mod convert;
mod daemon;
mod debug;
mod extract;
mod folding;
mod gauge_home;
mod implement;
mod kotlin;
mod kotlin_files;
mod lenses;
mod library;
mod log;
mod lsp;
mod preview;
mod ranges;
mod refactor;
mod references;
mod rename;
mod router;
mod run;
mod runner;
mod session;
mod settings;
mod stub;
mod version;

/// Class files and JARs written for tests.
#[cfg(test)]
#[path = "../tests/support/jars.rs"]
mod jars;

/// Gauge's protocol between its daemon and a language runner, generated
/// from `proto/` by the build script. The runner serves one of its
/// services; the rest is left unused.
#[allow(dead_code, clippy::all, clippy::pedantic)]
mod gauge_messages {
    tonic::include_proto!("gauge.messages");
}

use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: gauge-kotlin-helper lsp [--gauge <path>]
       gauge-kotlin-helper runner
       gauge-kotlin-helper run [<argument>...]
       gauge-kotlin-helper debug --adapter <command>
       gauge-kotlin-helper preview <file>
       gauge-kotlin-helper --version

  lsp    in a Gauge project (a directory whose manifest.json names the
         project's language, as Gauge requires): run
         `gauge daemon --lsp` there and pass the language server protocol
         through between it and the editor, starting the daemon again when
         it stops on its own; in any other directory: do the same for each
         Gauge project below it that the editor opens a document of

  --gauge <path>
         the Gauge executable, with a leading ~ read as the user's home;
         without it, `gauge` on PATH

  GAUGE_HOME
         the user's Gauge home, else ~/.gauge. When
         GAUGE_KOTLIN_SHELL_GAUGE_HOME is set too, GAUGE_HOME is the one the
         editor's settings name and that one the shell's (empty for none):
         a leading ~ in GAUGE_HOME is read as the user's home, and when it
         is not a folder, the editor is told and the shell's is used

  runner started by `gauge daemon --lsp` as the runner of the Gauge project
         in GAUGE_PROJECT_ROOT: answers the daemon's questions about step
         implementations from the project's Kotlin sources

  run    in the Gauge project that holds the working directory: compile its
         test sources with its build tool (Maven or Gradle, through the
         project's wrapper when it has one) and take their classpath from
         it, then run `gauge run <argument>...` in the project's folder
         with that classpath in gauge_custom_classpath; Gauge is the
         `gauge` on PATH. When the build fails, Gauge is not started

  debug  the debug adapter of a debug task, on standard input and output:
         passes the Debug Adapter Protocol through between the editor and
         the JVM debug adapter <command> (the Kotlin debug adapter). The
         editor's launch, with the arguments, folder (cwd) and environment
         (env) of a run, compiles the project as run does and runs
         `gauge run <argument>...` with a free port in GAUGE_DEBUG_OPTS,
         on which Gauge's Java runner waits for the debugger; when it
         listens, the adapter attaches to it there. What the build tool and
         Gauge print goes to the editor's debug console, and the session
         ends when Gauge does. Stopping the session ends Gauge, its runner
         and the adapter

  preview
         make an HTML page of the specification or concept <file> with
         `gauge docs spectacle` (Gauge's Spectacle plugin), in the Gauge
         project that holds the file, into the helper's folder in the
         user's cache, and open the page with `open` (`xdg-open` other than
         on macOS); when `gauge --version --machine-readable` lists no
         spectacle plugin, say so and that the task \"Gauge: install
         spectacle\" installs it

  --version
         print the helper's name and version";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["lsp", rest @ ..] if matches!(rest, [] | ["--gauge", _]) => {
            let home = std::env::var_os("HOME");
            let gauge = rest
                .get(1)
                .map(|gauge| settings::path(gauge.as_ref(), home.as_deref()));
            if router::is_project(Path::new(".")) {
                lsp::run(gauge)
            } else {
                router::run(gauge)
            }
        }
        ["runner"] => runner::run(),
        ["run", ..] => run::run(&args[1..]),
        ["debug", "--adapter", adapter] => debug::debug(adapter),
        ["preview", file] => preview::preview(file),
        ["--version"] => {
            println!("gauge-kotlin-helper {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
