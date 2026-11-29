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

/// A valid org groups file, so that a command that needs one reaches its own validation.
fn org_file() -> String {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "xat-cli-org-{}-{}.json",
        std::process::id(),
        COUNT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::write(&path, r#"{"c-suite": ["ann"], "observer": []}"#).unwrap();
    path.to_string_lossy().into_owned()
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
    let org = org_file();
    let base = [
        "--domain",
        "chat.example.org",
        "--port",
        "1",
        "--org-groups",
        &org,
    ];
    for (args, code, message) in [
        (&["room-create", "Bad Name"][..], 2, "room"),
        (&["room-create", "org_x"], 2, "org_"),
        (
            &["room-assign", "plans", "cs-ann@chat.example.org"],
            2,
            "bot-<name>",
        ),
        (
            &["delete", "--jid", "cs-ann@chat.example.org"],
            1,
            "bot-<name>",
        ),
        (
            &["create", "--id", "A!", "--group", "plans"],
            1,
            "sandbox id",
        ),
        (&["create", "--id", "a1", "--ttl", "-5"], 1, "ttl"),
        (&["add-bot", "--user", "a"], 1, "at least one group"),
    ] {
        let started = std::time::Instant::now();
        let out = run(&env, &[&base[..], args].concat());
        // port 1 has no server: a connection attempt would take the 30 s login timeout
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "{args:?} connected"
        );
        assert_eq!(
            out.status.code(),
            Some(code),
            "{args:?}: {}",
            text(&out.stderr)
        );
        let err = text(&out.stderr);
        assert!(err.contains(message), "{args:?}: {err}");
        assert!(!err.contains("pw-secret-xyz"));
        assert!(!text(&out.stdout).contains("pw-secret-xyz"));
    }
}

#[test]
fn a_command_that_needs_the_org_file_should_exit_2_when_no_path_is_given() {
    let env = [("XMPP_ADMIN_PASSWORD", "pw-secret-xyz")];
    for args in [
        &["create", "--id", "a1"][..],
        &["add-bot", "--user", "a", "--group", "plans"],
        &["reconcile", "--group", "plans"],
    ] {
        let out = run(
            &env,
            &[&["--domain", "chat.example.org"][..], args].concat(),
        );
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
        let err = text(&out.stderr);
        assert!(
            err.contains("XMPP_ORG_GROUPS_FILE") && err.contains("--org-groups"),
            "{err}"
        );
    }
}

#[test]
fn the_org_file_should_not_be_looked_for_next_to_the_executable() {
    // a file named org-groups.json beside the binary must not be picked up
    let dir = std::env::temp_dir().join(format!("xat-cli-exe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("xmpp-agent-provision");
    std::fs::copy(BIN, &exe).unwrap();
    std::fs::write(
        dir.join("org-groups.json"),
        r#"{"c-suite": [], "observer": []}"#,
    )
    .unwrap();
    let out = Command::new(&exe)
        .env_clear()
        .env("XMPP_ADMIN_PASSWORD", "pw-secret-xyz")
        .args([
            "--domain",
            "chat.example.org",
            "reconcile",
            "--group",
            "plans",
        ])
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
}

#[test]
fn a_missing_domain_should_name_the_variable() {
    let out = run(&[], &["reconcile", "--group", "plans"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("XMPP_DOMAIN"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn the_help_should_document_the_three_variables() {
    let out = run(&[], &["--help"]);
    assert_eq!(out.status.code(), Some(0));
    let help = text(&out.stdout);
    for name in [
        "XMPP_DOMAIN",
        "XMPP_ORG_GROUPS_FILE",
        "XMPP_ADMIN_PASSWORD",
        "XMPP_ADMIN_PASSWORD_FILE",
    ] {
        assert!(help.contains(name), "{name} is not in the help:\n{help}");
    }
}

#[cfg(unix)]
#[test]
fn a_password_file_that_others_can_read_should_exit_1_before_any_connection() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::temp_dir().join(format!("xat-cli-pw-{}", std::process::id()));
    std::fs::write(&path, "pw-in-file\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let started = std::time::Instant::now();
    let out = run(
        &[("XMPP_ADMIN_PASSWORD_FILE", path.to_str().unwrap())],
        &[
            "--domain",
            "chat.example.org",
            "--port",
            "1",
            "room-create",
            "plans",
        ],
    );
    let _ = std::fs::remove_file(&path);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "it connected"
    );
    assert_eq!(out.status.code(), Some(1));
    let err = text(&out.stderr);
    assert!(err.contains("group or other"), "{err}");
    assert!(!err.contains("pw-in-file"));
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
