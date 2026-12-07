//! `--version`, which says which helper is installed.

use std::process::Command;

const HELPER: &str = env!("CARGO_BIN_EXE_gauge-kotlin-helper");

#[test]
fn version_prints_the_name_and_version() {
    let output = Command::new(HELPER).arg("--version").output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("gauge-kotlin-helper {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
}
