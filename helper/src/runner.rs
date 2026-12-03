//! `runner`: what Gauge's daemon starts as the language runner of a Java
//! project (see [`crate::gauge_home`]). It answers the daemon's questions
//! about step implementations from the project's Kotlin sources, as Gauge's
//! Java runner answers them from Java sources, over gRPC: which steps are
//! implemented, where, and with which texts, and it keeps the sources the
//! editor has open as the editor has them.
//!
//! The steps of the project's libraries are those the `lsp` helper read
//! from the classpath ([`crate::library`]), taken again whenever it reads
//! them again. A library step's place is inside its JAR, which the `lsp`
//! helper turns into what Zed can open; asked for the steps in that place,
//! the runner gives them; such a step is not renamed.
//!
//! It runs no step: specifications are run by `gauge run` with Gauge's own
//! Java runner. It exits when the daemon asks it to, or when the daemon is
//! gone.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status};

use crate::gauge_messages::cache_file_request::FileStatus;
use crate::gauge_messages::runner_server::{Runner, RunnerServer};
use crate::gauge_messages::step_positions_response::StepPosition;
use crate::gauge_messages::step_validate_response::ErrorType;
use crate::gauge_messages::{
    CacheFileRequest, Empty, FileDiff, ImplementationFileGlobPatternResponse,
    ImplementationFileListResponse, KillProcessRequest, RefactorRequest, RefactorResponse, Span,
    StepNameRequest, StepNameResponse, StepNamesRequest, StepNamesResponse, StepPositionsRequest,
    StepPositionsResponse, StepValidateRequest, StepValidateResponse,
    StubImplementationCodeRequest, TextDiff,
};
use crate::kotlin::{self, Index, Range};
use crate::library;
use crate::log::Log;
use crate::stub;

/// How often the runner looks whether the daemon that started it is gone.
const PARENT_POLL: Duration = Duration::from_millis(500);

/// How long the runner gives its last answers once it is to stop.
const STOP_GRACE: Duration = Duration::from_millis(500);

/// The largest message taken, as large as Gauge allows its own.
const MAX_MESSAGE_BYTES: usize = 1 << 30;

pub fn run() -> ExitCode {
    // Gauge gives its runner the project's folder; the runner itself runs
    // in the plugin's.
    let Some(root) = std::env::var_os("GAUGE_PROJECT_ROOT").map(PathBuf::from) else {
        eprintln!(
            "gauge-kotlin-helper runner: GAUGE_PROJECT_ROOT is not set; Gauge's daemon sets it"
        );
        return ExitCode::from(2);
    };
    let log = Log::open(&root);
    let started = Instant::now();
    let mut index = Index::scan(&root);
    let entries = index.steps().entries.len();
    log.line(&format!(
        "runner: read {} Kotlin files with {entries} step texts in {} ms",
        index.files().count(),
        started.elapsed().as_millis()
    ));
    let parent = std::os::unix::process::parent_id();
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            log.line(&format!("runner: cannot start: {error}"));
            return ExitCode::FAILURE;
        }
    };
    let library = library::Steps::of(&root);
    let served = runtime.block_on(serve(index, library, log.clone(), parent));
    match served {
        Ok(()) => {
            log.line("runner: stopped");
            ExitCode::SUCCESS
        }
        Err(error) => {
            log.line(&format!("runner: stopped: {error}"));
            ExitCode::FAILURE
        }
    }
}

async fn serve(
    index: Index,
    library: library::Steps,
    log: Log,
    parent: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = listener.local_addr()?.port();
    let (stop, stopped) = watch::channel(false);
    let service = Service {
        index: Mutex::new(index),
        library: Mutex::new(library),
        log,
        stop: stop.clone(),
    };
    tokio::spawn(watch_parent(parent, stop));
    // What Gauge waits for before it connects.
    let mut out = std::io::stdout().lock();
    writeln!(out, "Listening on port:{port}")?;
    out.flush()?;
    drop(out);
    let mut shutdown = stopped.clone();
    let server = tonic::transport::Server::builder()
        .add_service(
            RunnerServer::new(service)
                .max_decoding_message_size(MAX_MESSAGE_BYTES)
                .max_encoding_message_size(MAX_MESSAGE_BYTES),
        )
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), async move {
            let _ = shutdown.wait_for(|stop| *stop).await;
        });
    // The daemon may keep its connection open after it asked the runner to
    // stop, which a graceful stop would wait for: the runner gives its last
    // answer a moment, and goes.
    let mut stopped = stopped;
    tokio::select! {
        served = server => served?,
        _ = async {
            let _ = stopped.wait_for(|stop| *stop).await;
            tokio::time::sleep(STOP_GRACE).await;
        } => {}
    }
    Ok(())
}

/// Stops the runner when the process that started it is gone: a daemon
/// that was killed cannot ask it to.
async fn watch_parent(parent: u32, stop: watch::Sender<bool>) {
    loop {
        tokio::time::sleep(PARENT_POLL).await;
        if std::os::unix::process::parent_id() != parent {
            let _ = stop.send(true);
            return;
        }
    }
}

struct Service {
    index: Mutex<Index>,
    library: Mutex<library::Steps>,
    log: Log,
    stop: watch::Sender<bool>,
}

impl Service {
    fn index(&self) -> MutexGuard<'_, Index> {
        self.index.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The steps of the project's libraries, as the `lsp` helper last read
    /// them, apart from those compiled from the project's own Kotlin
    /// sources, such as a module's beside the project's: the sources are
    /// read instead.
    fn library(&self) -> Vec<library::Step> {
        let mut library = self.library.lock().unwrap_or_else(PoisonError::into_inner);
        let (steps, read) = library.current();
        let steps = steps.to_vec();
        if read && let Some(file) = library.file() {
            self.log.line(&format!(
                "runner: read {} step texts of the project's libraries from {}",
                steps.len(),
                file.display()
            ));
        }
        drop(library);
        let index = self.index();
        steps
            .into_iter()
            .filter(|step| {
                let package = step
                    .class
                    .rsplit_once('.')
                    .map_or("", |(package, _)| package);
                !step
                    .source_file
                    .as_deref()
                    .is_some_and(|file| index.has_source(package, file))
            })
            .collect()
    }

    fn answered(&self, what: &str, started: Instant) {
        self.log.line(&format!(
            "runner: {what} (answered in {} ms)",
            started.elapsed().as_millis()
        ));
    }
}

#[tonic::async_trait]
impl Runner for Service {
    async fn validate_step(
        &self,
        request: Request<StepValidateRequest>,
    ) -> Result<Response<StepValidateResponse>, Status> {
        let started = Instant::now();
        let request = request.into_inner();
        let library = self.library();
        let found = self.index().steps().named(&request.step_text).count()
            + library
                .iter()
                .filter(|step| step.value == request.step_text)
                .count();
        let response = match found {
            0 => {
                let parameterized = request
                    .step_value
                    .as_ref()
                    .map_or(request.step_text.as_str(), |value| {
                        value.parameterized_step_value.as_str()
                    });
                let parameters = request
                    .step_value
                    .as_ref()
                    .map_or(0, |value| value.parameters.len());
                StepValidateResponse {
                    is_valid: false,
                    error_message: "Step implementation not found".into(),
                    error_type: ErrorType::StepImplementationNotFound.into(),
                    suggestion: stub::suggestion(&request.step_text, parameterized, parameters),
                }
            }
            1 => StepValidateResponse {
                is_valid: true,
                ..Default::default()
            },
            _ => StepValidateResponse {
                is_valid: false,
                error_message: "Duplicate step implementation found".into(),
                error_type: ErrorType::DuplicateStepImplementation.into(),
                suggestion: String::new(),
            },
        };
        self.answered(
            &format!(
                "ValidateStep {:?}: {found} implementations",
                request.step_text
            ),
            started,
        );
        Ok(Response::new(response))
    }

    async fn get_step_names(
        &self,
        _: Request<StepNamesRequest>,
    ) -> Result<Response<StepNamesResponse>, Status> {
        let started = Instant::now();
        let library = self.library();
        let mut steps: Vec<String> = self
            .index()
            .steps()
            .entries
            .iter()
            .map(|entry| entry.text.clone())
            .collect();
        steps.extend(library.into_iter().map(|step| step.text));
        self.answered(&format!("GetStepNames: {} texts", steps.len()), started);
        Ok(Response::new(StepNamesResponse { steps }))
    }

    async fn get_step_name(
        &self,
        request: Request<StepNameRequest>,
    ) -> Result<Response<StepNameResponse>, Status> {
        let started = Instant::now();
        let value = request.into_inner().step_value;
        let library = self.library();
        let mut index = self.index();
        let response = match index.steps().named(&value).next() {
            None => library.iter().find(|step| step.value == value).map_or_else(
                StepNameResponse::default,
                |step| StepNameResponse {
                    is_step_present: true,
                    has_alias: step.aliases.len() > 1,
                    step_name: if step.aliases.len() > 1 {
                        step.aliases.clone()
                    } else {
                        vec![step.text.clone()]
                    },
                    // Inside its JAR: the `lsp` helper opens it.
                    file_name: step.location.clone(),
                    span: Some(span(step.range)),
                    is_external: false,
                },
            ),
            Some(entry) => StepNameResponse {
                is_step_present: true,
                step_name: if entry.has_alias {
                    entry.aliases.clone()
                } else {
                    vec![entry.text.clone()]
                },
                has_alias: entry.has_alias,
                file_name: entry.file.to_string_lossy().into_owned(),
                span: Some(span(entry.function)),
                is_external: false,
            },
        };
        drop(index);
        let place = if response.is_step_present {
            format!(
                "{}:{}",
                response.file_name,
                response.span.map_or(0, |s| s.start)
            )
        } else {
            "not found".into()
        };
        self.answered(&format!("GetStepName {value:?}: {place}"), started);
        Ok(Response::new(response))
    }

    async fn get_step_positions(
        &self,
        request: Request<StepPositionsRequest>,
    ) -> Result<Response<StepPositionsResponse>, Status> {
        let started = Instant::now();
        let path = request.into_inner().file_path;
        let file = PathBuf::from(&path);
        let mut step_positions: Vec<StepPosition> = self
            .index()
            .steps_in(&file)
            .iter()
            .map(|entry| StepPosition {
                step_value: entry.value.clone(),
                span: Some(span(entry.function)),
            })
            .collect();
        // A library's file, as its steps' places name it: so the lenses of
        // the place a library step's definition gives tell the step's texts.
        step_positions.extend(
            self.library()
                .into_iter()
                .filter(|step| step.location == path)
                .map(|step| StepPosition {
                    step_value: step.value,
                    span: Some(span(step.range)),
                }),
        );
        self.answered(
            &format!(
                "GetStepPositions {}: {}",
                file.display(),
                step_positions.len()
            ),
            started,
        );
        Ok(Response::new(StepPositionsResponse {
            step_positions,
            error: String::new(),
        }))
    }

    async fn get_implementation_files(
        &self,
        _: Request<Empty>,
    ) -> Result<Response<ImplementationFileListResponse>, Status> {
        let started = Instant::now();
        // The sources a step implementation can be added to: those that
        // implement steps, not every Kotlin source of the project.
        let implementation_file_paths: Vec<String> = self
            .index()
            .step_files()
            .iter()
            .map(|file| file.to_string_lossy().into_owned())
            .collect();
        self.answered(
            &format!(
                "GetImplementationFiles: {}",
                implementation_file_paths.len()
            ),
            started,
        );
        Ok(Response::new(ImplementationFileListResponse {
            implementation_file_paths,
        }))
    }

    async fn get_glob_patterns(
        &self,
        _: Request<Empty>,
    ) -> Result<Response<ImplementationFileGlobPatternResponse>, Status> {
        let started = Instant::now();
        let pattern = self.index().root().join("**").join("*.kt");
        let glob_patterns = vec![pattern.to_string_lossy().into_owned()];
        self.answered(&format!("GetGlobPatterns: {glob_patterns:?}"), started);
        Ok(Response::new(ImplementationFileGlobPatternResponse {
            glob_patterns,
        }))
    }

    async fn cache_file(
        &self,
        request: Request<CacheFileRequest>,
    ) -> Result<Response<Empty>, Status> {
        let started = Instant::now();
        let request = request.into_inner();
        let path = Path::new(&request.file_path);
        let status = FileStatus::try_from(request.status).unwrap_or(FileStatus::Changed);
        let mut index = self.index();
        // The editor's text while a file is open, the file on disk once it
        // is closed, as Gauge's Java runner does. The daemon reports a file
        // changed on disk as CREATED, as it reports one made. Gauge's Java
        // runner reads a CREATED file only when it has none of it, and so
        // keeps the old steps of a file changed in place, as another editor
        // or a tool writing into the file changes it. This runner departs
        // from it on purpose: it reads the file again, unless the editor has
        // it open.
        match status {
            FileStatus::Opened | FileStatus::Changed => index.read(path, &request.content),
            FileStatus::Closed => index.close(path),
            FileStatus::Created => index.changed_on_disk(path),
            FileStatus::Deleted => index.remove(path),
        }
        let taken = index.has(path);
        drop(index);
        let library = self.library.lock().unwrap_or_else(PoisonError::into_inner);
        let what = if taken {
            ""
        } else if library.file() == Some(path) {
            " (the steps of the project's libraries)"
        } else {
            " (not a Kotlin source of the project)"
        };
        drop(library);
        self.answered(
            &format!(
                "CacheFile {} {}{what}",
                status.as_str_name(),
                path.display()
            ),
            started,
        );
        Ok(Response::new(Empty {}))
    }

    async fn implement_stub(
        &self,
        request: Request<StubImplementationCodeRequest>,
    ) -> Result<Response<FileDiff>, Status> {
        let started = Instant::now();
        let request = request.into_inner();
        let mut index = self.index();
        let path = Path::new(&request.implementation_file_path);
        let written = if !request.implementation_file_path.is_empty() && index.has(path) {
            add_to_source(&mut index, path, &request.codes)
        } else {
            add_to_new_source(&mut index, &request.codes)
        };
        drop(index);
        match written {
            Ok(diff) => {
                self.answered(&format!("ImplementStub: in {}", diff.file_path), started);
                Ok(Response::new(diff))
            }
            Err(error) => {
                self.log
                    .line(&format!("runner: ImplementStub: refused: {error}"));
                Err(Status::failed_precondition(error))
            }
        }
    }

    async fn refactor(
        &self,
        request: Request<RefactorRequest>,
    ) -> Result<Response<RefactorResponse>, Status> {
        let value = request
            .into_inner()
            .old_step_value
            .map(|value| value.step_value)
            .unwrap_or_default();
        if let Some(step) = self.library().iter().find(|step| step.value == value) {
            let error = format!(
                "this step is implemented in a library, {} (class {}), and a library's \
                 steps are not renamed",
                step.container.display(),
                step.class
            );
            self.log
                .line(&format!("runner: Refactor {value:?}: refused: {error}"));
            return Ok(Response::new(RefactorResponse {
                success: false,
                error,
                ..Default::default()
            }));
        }
        self.log.line("runner: Refactor: not done here");
        Err(Status::unimplemented(
            "Gauge for Kotlin does not rename steps in Kotlin files yet, so the step is not renamed",
        ))
    }

    async fn kill(&self, _: Request<KillProcessRequest>) -> Result<Response<Empty>, Status> {
        self.log.line("runner: Kill");
        let _ = self.stop.send(true);
        Ok(Response::new(Empty {}))
    }
}

/// The functions `codes` added to the project's Kotlin source at `path`,
/// to its text as the editor has it while it is open.
fn add_to_source(index: &mut Index, path: &Path, codes: &[String]) -> Result<FileDiff, String> {
    let text = index
        .text(path)
        .ok_or_else(|| format!("{} cannot be read", path.display()))?;
    let steps: Vec<Range> = index
        .steps_in(path)
        .iter()
        .map(|entry| entry.function)
        .collect();
    let insertion = stub::add(&text, &steps, &index.step_annotation(path), codes)?;
    Ok(FileDiff {
        file_path: path.to_string_lossy().into_owned(),
        text_diffs: vec![TextDiff {
            span: Some(at(insertion.at)),
            content: insertion.text,
        }],
    })
}

/// The functions `codes` in a new Kotlin source, in a class of its own
/// named as the file: `StepImplementation.kt`, else `StepImplementation1.kt`
/// and so on, in the folder that holds the most step functions, in its
/// package; `src/test/kotlin` when the project implements no step.
fn add_to_new_source(index: &mut Index, codes: &[String]) -> Result<FileDiff, String> {
    let mut functions: BTreeMap<PathBuf, (usize, PathBuf)> = BTreeMap::new();
    for entry in &index.steps().entries {
        if let Some(folder) = entry.file.parent() {
            functions
                .entry(folder.to_path_buf())
                .or_insert((0, entry.file.clone()))
                .0 += 1;
        }
    }
    let most = functions.values().map(|(count, _)| *count).max();
    let (folder, package) = match functions
        .iter()
        .find(|(_, (count, _))| Some(*count) == most)
    {
        Some((folder, (_, file))) => (folder.clone(), index.package(file)),
        None => (index.root().join("src/test/kotlin"), Vec::new()),
    };
    let (class, file) = std::iter::once(String::new())
        .chain((1..).map(|n| n.to_string()))
        .map(|n| format!("StepImplementation{n}"))
        .map(|class| {
            let file = folder.join(format!("{class}.kt"));
            (class, file)
        })
        .find(|(_, file)| !file.exists() && !index.has(file))
        .ok_or("no free file name")?;
    Ok(FileDiff {
        file_path: file.to_string_lossy().into_owned(),
        text_diffs: vec![TextDiff {
            span: Some(at(kotlin::Position {
                line: 0,
                character: 0,
            })),
            content: stub::new_source(&class, &package, codes)?,
        }],
    })
}

/// Where a text diff goes, as the daemon passes it to the editor: lines
/// from 0, characters in UTF-16 code units.
fn at(position: kotlin::Position) -> Span {
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    Span {
        start: count(position.line),
        end: count(position.line),
        start_char: count(position.character),
        end_char: count(position.character),
    }
}

/// Where a function is, as Gauge's runners give it: lines from 1.
fn span(range: Range) -> Span {
    let count = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    Span {
        start: count(range.start.line + 1),
        end: count(range.end.line + 1),
        start_char: count(range.start.character),
        end_char: count(range.end.character),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_count_lines_from_one() {
        let at = |line, character| crate::kotlin::Position { line, character };
        let span = span(Range {
            start: at(4, 4),
            end: at(6, 5),
        });
        assert_eq!(
            (span.start, span.start_char, span.end, span.end_char),
            (5, 4, 7, 5)
        );
    }
}
