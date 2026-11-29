//! The binary without a server: usage errors, exit codes, and that bad input or a missing password costs no connection.

use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_xmpp-agent-provision");

/// Run with a clean environment (no inherited password or domain). Nothing listens on port 1: a connection would not end quickly.
fn run(env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.env_clear().args(args);
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.output().expect("run the binary")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_usage_error_should_exit_2() {
    for args in [
        &["reconcile"][..],
        &["--domain", "chat.example.org"],
        &["--domain", "chat.example.org", "nope"],
        &["--domain", "chat.example.org", "room-create"],
    ] {
        let out = run(&[], args);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
    }
}

#[test]
fn the_domain_should_come_from_the_environment() {
    let out = run(
        &[("XMPP_DOMAIN", "chat.example.org")],
        &["room-create", "Bad Name"],
    );
    // a bad room name is refused before the password is looked at
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
}

#[test]
fn a_missing_password_should_exit_1_and_name_the_variables() {
    let out = run(
        &[],
        &["--domain", "chat.example.org", "room-create", "plans"],
    );
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(err.contains("XMPP_ADMIN_PASSWORD"), "{err}");
    assert!(out.stdout.is_empty());
}

#[test]
fn bad_input_should_fail_before_any_connection_and_never_print_the_password() {
    let env = [("XMPP_ADMIN_PASSWORD", "pw-secret-xyz")];
    let base = ["--domain", "chat.example.org", "--port", "1"];
    for (args, code) in [
        (&["room-create", "Bad Name"][..], 2),
        (&["room-create", "org_x"], 2),
        (&["room-assign", "plans", "cs-ann@chat.example.org"], 2),
        (&["delete", "--jid", "cs-ann@chat.example.org"], 1),
        (&["create", "--id", "A!", "--group", "plans"], 1),
        (&["create", "--id", "a1", "--ttl", "-5"], 1),
        (&["add-bot", "--user", "a"], 1),
    ] {
        let out = run(&env, &[&base[..], args].concat());
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert!(!text(&out.stderr).contains("pw-secret-xyz"));
        assert!(!text(&out.stdout).contains("pw-secret-xyz"));
    }
}

#[test]
fn a_missing_org_file_should_exit_1_for_the_commands_that_need_it() {
    let env = [("XMPP_ADMIN_PASSWORD", "pw-secret-xyz")];
    let out = run(
        &env,
        &[
            "--domain",
            "chat.example.org",
            "--org-groups",
            "/nonexistent/org.json",
            "reconcile",
            "--group",
            "plans",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("org groups file"),
        "{}",
        text(&out.stderr)
    );
}
