//! `lsp`: stands between Zed and `gauge daemon --lsp`.
//!
//! Every message is passed on unchanged, byte for byte, and written to the
//! log with its direction: whole up to [`LOGGED_BYTES`], cut there when it
//! is longer.

use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::log::Log;

/// How long the daemon is given to exit by itself after the editor has
/// closed the connection, before it is stopped.
const DAEMON_EXIT_GRACE: Duration = Duration::from_secs(1);

/// How much of a message the log keeps: its id, its method and the document
/// it is about, but not the whole text of the document that Zed sends on
/// every change.
const LOGGED_BYTES: usize = 500;

pub fn run() -> ExitCode {
    let project = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("gauge-kotlin-helper: cannot read the current directory: {error}");
            return ExitCode::FAILURE;
        }
    };
    let log = Log::open(&project);
    log.line(&format!(
        "helper {} started in {}",
        env!("CARGO_PKG_VERSION"),
        project.display()
    ));

    let mut daemon = match Command::new("gauge")
        .args(["daemon", "--lsp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(daemon) => daemon,
        Err(error) => {
            let message = if error.kind() == io::ErrorKind::NotFound {
                "gauge was not found on PATH".to_string()
            } else {
                format!("gauge could not be started: {error}")
            };
            log.line(&message);
            eprintln!("gauge-kotlin-helper: {message}");
            return ExitCode::FAILURE;
        }
    };
    log.line(&format!("started gauge daemon --lsp, pid {}", daemon.id()));

    let to_daemon = daemon.stdin.take().expect("the daemon's input is piped");
    let from_daemon = daemon.stdout.take().expect("the daemon's output is piped");
    let daemon = Arc::new(Mutex::new(daemon));

    let editor_side = {
        let log = log.clone();
        let daemon = Arc::clone(&daemon);
        move || {
            let mut to_daemon = to_daemon;
            let result = forward(
                &mut io::stdin().lock(),
                &mut to_daemon,
                &log,
                "zed -> gauge",
            );
            match result {
                Ok(()) => log.line("the editor closed the connection"),
                Err(error) => log.line(&format!("reading from the editor stopped: {error}")),
            }
            drop(to_daemon);
            stop_after_grace(&daemon, &log);
        }
    };
    thread::spawn(editor_side);

    let result = forward(
        &mut BufReader::new(from_daemon),
        &mut io::stdout().lock(),
        &log,
        "gauge -> zed",
    );
    if let Err(error) = result {
        log.line(&format!("reading from the daemon stopped: {error}"));
    }
    let status = wait(&daemon);
    log.line(&format!("the daemon exited: {status}"));
    match status.code() {
        Some(0) => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// Gives the daemon a moment to exit after its input was closed, then stops it.
fn stop_after_grace(daemon: &Mutex<Child>, log: &Log) {
    let deadline = Instant::now() + DAEMON_EXIT_GRACE;
    while Instant::now() < deadline {
        if let Ok(Some(_)) = daemon.lock().expect("daemon lock").try_wait() {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    log.line("the daemon did not exit after its input was closed; stopping it");
    let _ = daemon.lock().expect("daemon lock").kill();
}

/// Waits for the daemon without holding the lock, so that the other side can
/// still stop it.
fn wait(daemon: &Mutex<Child>) -> std::process::ExitStatus {
    loop {
        match daemon.lock().expect("daemon lock").try_wait() {
            Ok(Some(status)) => return status,
            Ok(None) => {}
            Err(error) => panic!("cannot wait for the daemon: {error}"),
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// Copies messages from `input` to `output` until `input` ends, logging each
/// one with `direction`.
pub fn forward(
    input: &mut impl BufRead,
    output: &mut impl Write,
    log: &Log,
    direction: &str,
) -> io::Result<()> {
    while let Some(message) = read_message(input)? {
        log.line(&format!("{direction} {}", logged(&message.body)));
        output.write_all(&message.header)?;
        output.write_all(&message.body)?;
        output.flush()?;
    }
    Ok(())
}

/// A message's content as the log shows it: whole up to [`LOGGED_BYTES`],
/// else cut there, on a character boundary, and followed by its length.
fn logged(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    if text.len() <= LOGGED_BYTES {
        return text.into_owned();
    }
    let head = &text[..text.floor_char_boundary(LOGGED_BYTES)];
    format!("{head} ... ({} bytes)", body.len())
}

/// One message of the base protocol: its header block as received, blank
/// line included, and its content.
#[derive(Debug, PartialEq)]
pub struct Message {
    pub header: Vec<u8>,
    pub body: Vec<u8>,
}

/// Reads one message. `None` when the input ends between messages.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut header = Vec::new();
    let mut length = None;
    loop {
        let start = header.len();
        if input.read_until(b'\n', &mut header)? == 0 {
            if header.is_empty() {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the input ended inside a message header",
            ));
        }
        let line = &header[start..];
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            break;
        }
        if let Some(value) = header_value(line, "content-length") {
            length = Some(value.trim().parse::<usize>().map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("bad Content-Length: {value}"),
                )
            })?);
        }
    }
    let length = length.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "a message header without Content-Length",
        )
    })?;
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    Ok(Some(Message { header, body }))
}

fn header_value<'a>(line: &'a [u8], name: &str) -> Option<&'a str> {
    let line = std::str::from_utf8(line).ok()?;
    let (key, value) = line.split_once(':')?;
    key.trim().eq_ignore_ascii_case(name).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn frame(body: &str) -> Vec<u8> {
        format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
    }

    /// A reader that hands out one byte per read, as a pipe may.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.split_first() {
                Some((&byte, rest)) if !buf.is_empty() => {
                    buf[0] = byte;
                    self.0 = rest;
                    Ok(1)
                }
                _ => Ok(0),
            }
        }
    }

    #[test]
    fn reads_consecutive_messages() {
        let mut input = frame(r#"{"id":1}"#);
        input.extend(frame(r#"{"id":2}"#));
        let mut input = &input[..];
        assert_eq!(
            read_message(&mut input).unwrap().unwrap().body,
            br#"{"id":1}"#
        );
        assert_eq!(
            read_message(&mut input).unwrap().unwrap().body,
            br#"{"id":2}"#
        );
        assert_eq!(read_message(&mut input).unwrap(), None);
    }

    #[test]
    fn reads_a_message_that_arrives_one_byte_at_a_time() {
        let input = frame(r#"{"method":"initialized"}"#);
        let mut reader = BufReader::with_capacity(1, Trickle(&input));
        let message = read_message(&mut reader).unwrap().unwrap();
        assert_eq!(message.body, br#"{"method":"initialized"}"#);
    }

    #[test]
    fn counts_content_length_in_bytes() {
        let body = r#"{"text":"* Vowels in "aeiou" ✓ 🚀"}"#;
        let mut input = frame(body);
        input.extend(frame("{}"));
        let mut input = &input[..];
        assert_eq!(
            read_message(&mut input).unwrap().unwrap().body,
            body.as_bytes()
        );
        assert_eq!(read_message(&mut input).unwrap().unwrap().body, b"{}");
    }

    #[test]
    fn keeps_other_headers_and_their_spelling() {
        let raw = b"content-length: 2\r\nContent-Type: application/vscode-jsonrpc; charset=utf-8\r\n\r\n{}";
        let message = read_message(&mut &raw[..]).unwrap().unwrap();
        assert_eq!([message.header, message.body].concat(), raw);
    }

    #[test]
    fn an_input_that_ends_inside_a_message_is_an_error() {
        assert!(read_message(&mut &b"Content-Length: 10\r\n"[..]).is_err());
        assert!(read_message(&mut &b"Content-Length: 10\r\n\r\n{}"[..]).is_err());
    }

    #[test]
    fn a_header_without_content_length_is_an_error() {
        let error = read_message(&mut &b"Content-Type: x\r\n\r\n{}"[..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn forward_passes_messages_through_unchanged() {
        let mut input = frame(r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#);
        input.extend(b"Content-Length: 2\r\nContent-Type: x\r\n\r\n{}");
        input.extend(frame(&format!(r#"{{"text":"{}"}}"#, "x".repeat(5000))));
        let mut output = Vec::new();
        let log = Log::open(tempfile::tempdir().unwrap().path());
        forward(&mut &input[..], &mut output, &log, "test").unwrap();
        assert_eq!(output, input);
    }

    #[test]
    fn the_log_keeps_a_short_message_whole() {
        let body = format!(r#"{{"id":1,"result":"{}"}}"#, "x".repeat(LOGGED_BYTES - 20));
        assert_eq!(body.len(), LOGGED_BYTES);
        assert_eq!(logged(body.as_bytes()), body);
    }

    #[test]
    fn the_log_cuts_a_long_message_and_gives_its_length() {
        let body = format!(
            r#"{{"jsonrpc":"2.0","method":"textDocument/didChange","params":{{"text":"{}"}}}}"#,
            "x".repeat(2000)
        );
        let line = logged(body.as_bytes());
        assert_eq!(
            line,
            format!("{} ... ({} bytes)", &body[..LOGGED_BYTES], body.len())
        );
    }

    #[test]
    fn the_log_cuts_a_message_between_characters() {
        // "✓" takes three bytes, the second and third past the cut.
        let body = format!("{}✓{}", "x".repeat(LOGGED_BYTES - 1), "y".repeat(10));
        let line = logged(body.as_bytes());
        assert_eq!(
            line,
            format!(
                "{} ... ({} bytes)",
                "x".repeat(LOGGED_BYTES - 1),
                body.len()
            )
        );
    }
}
