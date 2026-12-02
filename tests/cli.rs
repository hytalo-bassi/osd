//! Process-level CLI tests that do not need a compositor.

use std::process::Command;

fn osd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_osd"))
}

#[test]
fn help_prints_usage_and_exits_successfully() {
    let output = osd().arg("--help").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Usage:"));
    assert!(stdout.contains("keyboard-layout"));
    assert!(stdout.contains("--config"));
}

#[test]
fn version_prints_package_version() {
    let output = osd().arg("--version").output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.trim(), format!("osd {}", env!("CARGO_PKG_VERSION")));
}

#[test]
fn missing_layout_argument_is_a_usage_error() {
    let output = osd().args(["keyboard-layout", "BR"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("requires an acronym and a full layout name"));
}

#[test]
fn unknown_option_is_a_usage_error() {
    let output = osd().arg("--nope").output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("unknown option `--nope`"));
}

#[test]
fn control_characters_are_rejected() {
    let output = osd()
        .args(["keyboard-layout", "B\nR", "Brasil"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}
