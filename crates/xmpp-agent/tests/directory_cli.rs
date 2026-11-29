//! `xmpp-agent mcp --directory FILE`: the document is loaded before anything is served, and a bad one stops the start.

use std::path::PathBuf;
use std::process::Command;

use xmpp_agent::directory_tools::from_document;

fn write(name: &str, content: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("xmpp-agent-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

const GOOD: &str = r#"{"version":1,"guide":"docs/guide.md","entries":[{"kind":"room","jid":"ops@rooms.example.org","about":"operations"}]}"#;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_xmpp-agent"))
        .args(args)
        .env_clear()
        .output()
        .expect("the binary runs")
}

#[test]
fn from_document_should_build_a_server_from_a_valid_file() {
    let path = write("good.json", GOOD);
    assert!(from_document(&path).is_ok());
}

#[test]
fn from_document_should_refuse_a_bad_file_and_say_why_without_the_content() {
    let path = write(
        "bad.json",
        r#"{"version":2,"entries":[{"secret":"tok-abc123"}]}"#,
    );
    let error = from_document(&path).expect_err("refused");
    assert!(error.contains("version"), "{error}");
    assert!(!error.contains("tok-abc123"), "{error}");
}

#[test]
fn from_document_should_name_the_path_and_the_io_kind_of_a_missing_file() {
    let path = write("exists.json", GOOD).with_file_name("missing.json");
    let error = from_document(&path).expect_err("refused");
    assert!(error.contains("missing.json"), "{error}");
    assert!(error.contains("NotFound"), "{error}");
}

#[test]
fn mcp_should_exit_2_with_the_reason_when_the_document_is_bad() {
    let path = write("bad2.json", r#"{"version":7}"#);
    let out = run(&["mcp", "--directory", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty(), "stdout carries the protocol only");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(stderr.contains("version"), "{stderr}");
}

#[test]
fn mcp_should_exit_2_when_no_document_is_given() {
    let out = run(&["mcp"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--directory"));
}

#[test]
fn mcp_should_exit_2_for_a_url_that_is_not_https_and_say_so() {
    let out = run(&[
        "mcp",
        "--directory",
        "http://localhost:1/d.json?token=tok-secret",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("https"), "{stderr}");
    assert!(!stderr.contains("tok-secret"), "{stderr}");
}

#[test]
fn mcp_should_exit_2_for_an_https_server_that_cannot_be_reached() {
    let out = run(&[
        "mcp",
        "--directory",
        "https://localhost:1/d.json?token=tok-secret",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("error: "), "{stderr}");
    assert!(!stderr.contains("tok-secret"), "{stderr}");
}
