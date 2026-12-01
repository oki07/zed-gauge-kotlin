//! The `lsp` command as Zed runs it, with a stand-in `gauge` on PATH that
//! sends back whatever it receives.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

/// A `gauge` that echoes its input and records its arguments.
fn echo_gauge(bin: &Path) {
    fs::create_dir_all(bin).unwrap();
    let gauge = bin.join("gauge");
    fs::write(&gauge, "#!/bin/sh\necho \"$@\" > args\nexec cat\n").unwrap();
    fs::set_permissions(&gauge, fs::Permissions::from_mode(0o755)).unwrap();
}

fn frame(body: &str) -> Vec<u8> {
    format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes()
}

fn read_frame(output: &mut impl BufRead) -> String {
    let mut length = 0;
    loop {
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    output.read_exact(&mut body).unwrap();
    String::from_utf8(body).unwrap()
}

#[test]
fn passes_messages_through_to_gauge_daemon_and_logs_them() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir(&project).unwrap();
    fs::write(project.join("manifest.json"), "{}").unwrap();
    echo_gauge(&dir.path().join("bin"));

    let mut helper = Command::new(HELPER)
        .arg("lsp")
        .current_dir(&project)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", dir.path().join("bin").display()),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request =
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"rootUri":"file:///x ✓"}}"#;
    let mut input = helper.stdin.take().unwrap();
    input.write_all(&frame(request)).unwrap();
    input.flush().unwrap();
    let mut output = BufReader::new(helper.stdout.take().unwrap());
    assert_eq!(read_frame(&mut output), request);

    drop(input);
    assert!(helper.wait().unwrap().success());

    assert_eq!(
        fs::read_to_string(project.join("args")).unwrap().trim(),
        "daemon --lsp"
    );
    let log = fs::read_to_string(project.join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(log.contains(&format!("zed -> gauge {request}")), "{log}");
    assert!(log.contains(&format!("gauge -> zed {request}")), "{log}");
}

#[test]
fn says_so_when_gauge_is_not_on_path() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("manifest.json"), "{}").unwrap();
    let done = Command::new(HELPER)
        .arg("lsp")
        .current_dir(dir.path())
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!done.status.success());
    assert!(String::from_utf8_lossy(&done.stderr).contains("gauge was not found on PATH"));
    let log = fs::read_to_string(dir.path().join("logs/gauge-kotlin-helper.log")).unwrap();
    assert!(log.contains("gauge was not found on PATH"), "{log}");
}
