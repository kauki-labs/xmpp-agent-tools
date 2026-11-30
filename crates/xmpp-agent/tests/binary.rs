//! The real binary: `--version`, `--check-config` and the exit codes.

use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_xmpp-agent");

fn run(args: &[&str], env: &[(&str, &str)]) -> Output {
    Command::new(BIN)
        .args(args)
        .env_clear()
        .envs(env.iter().copied())
        .output()
        .expect("spawn")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn write_config(name: &str, body: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("xat-agent-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("agent.toml");
    std::fs::write(&path, body).expect("write");
    path
}

const GOOD: &str = "jid = \"agent@chat.example.org\"\nallowed = [\"alice@chat.example.org\"]\n";

#[test]
fn version_should_print_the_name_and_exit_zero() {
    let out = run(&["--version"], &[]);
    assert!(out.status.success());
    assert!(
        text(&out.stdout).starts_with("xmpp-agent "),
        "{}",
        text(&out.stdout)
    );
}

#[test]
fn check_config_should_exit_zero_when_the_config_is_usable() {
    let path = write_config("good", GOOD);
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw-from-env-7c1e")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(
        !text(&out.stdout).contains("pw-from-env-7c1e")
            && !text(&out.stderr).contains("pw-from-env-7c1e")
    );
}

#[test]
fn check_config_should_exit_two_and_name_the_setting_when_one_is_missing() {
    let path = write_config("nopw", GOOD);
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("password"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn check_config_should_read_the_password_from_the_file_named_in_the_config() {
    let pw = write_config("pwfile", "pw-in-file-9b2d\n");
    let body = format!("{GOOD}password_file = \"{}\"\n", pw.to_str().expect("utf8"));
    let path = write_config("withfile", &body);
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

#[test]
fn check_config_should_exit_two_when_the_config_file_does_not_exist() {
    let out = run(
        &["--config", "/nonexistent/agent.toml", "--check-config"],
        &[("XAT_PASSWORD", "pw")],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("/nonexistent/agent.toml"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn check_config_should_exit_two_when_the_config_is_broken_and_not_echo_a_password_key() {
    let path = write_config("broken", &format!("{GOOD}password = \"hunter2-value\"\n"));
    // A full valid environment, so the key in the file is the only thing wrong.
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw")],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("not valid TOML for these keys (line 3)"),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !text(&out.stderr).contains("hunter2-value"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn the_binary_should_take_everything_from_the_environment_when_there_is_no_file() {
    let env = [
        ("XAT_JID", "agent@chat.example.org"),
        ("XAT_PASSWORD", "pw"),
        ("XAT_ALLOWED", "alice@chat.example.org"),
    ];
    assert_eq!(run(&["--check-config"], &env).status.code(), Some(0));
}

#[test]
fn the_binary_should_refuse_a_password_flag() {
    // A full valid environment, so the flag is the only thing wrong.
    let env = [
        ("XAT_JID", "agent@chat.example.org"),
        ("XAT_PASSWORD", "pw"),
        ("XAT_ALLOWED", "alice@chat.example.org"),
    ];
    let out = run(&["--password", "x", "--check-config"], &env);
    assert_eq!(out.status.code(), Some(2), "clap's own usage error");
    assert!(
        text(&out.stderr).contains("--password"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn check_config_should_exit_two_when_the_working_directory_does_not_exist() {
    let path = write_config("nocwd", &format!("{GOOD}cwd = \"/nonexistent/work\"\n"));
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw")],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains("cwd"), "{}", text(&out.stderr));
}

#[test]
fn check_config_should_accept_the_launch_keys() {
    let body = format!(
        "{GOOD}mode = \"plan\"\ncontrol_room = \"org_ops@rooms.chat.example.org\"\ncapabilities = [\"directory\"]\n[directory]\ndocument = \"/etc/xat/directory.json\"\n"
    );
    let path = write_config("launch-good", &body);
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw-launch-1")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

#[test]
fn check_config_should_exit_two_for_a_bad_launch_value_from_the_file_or_the_environment() {
    for (name, extra, env) in [
        (
            "mode-file",
            "mode = \"bypassPermissions\"\n",
            ("XAT_PASSWORD", "pw-launch-2"),
        ),
        (
            "room-file",
            "control_room = \"ops@rooms.chat.example.org\"\n",
            ("XAT_PASSWORD", "pw-launch-2"),
        ),
        (
            "cap-file",
            "capabilities = [\"shell\"]\n",
            ("XAT_PASSWORD", "pw-launch-2"),
        ),
        (
            "table-file",
            "[directory]\ndocument = \"/d.json\"\nurl = \"https://example.org\"\n",
            ("XAT_PASSWORD", "pw-launch-2"),
        ),
        ("mode-env", "", ("XAT_MODE", "auto")),
    ] {
        let path = write_config(name, &format!("{GOOD}{extra}"));
        let mut vars = vec![("XAT_PASSWORD", "pw-launch-2")];
        if env.0 == "XAT_MODE" {
            vars.push(env);
        }
        let out = run(
            &["--config", path.to_str().expect("utf8"), "--check-config"],
            &vars,
        );
        assert_eq!(out.status.code(), Some(2), "{name}: {}", text(&out.stderr));
        assert!(!text(&out.stderr).contains("pw-launch-2"), "{name}");
    }
}

fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    listener.local_addr().expect("address").port()
}

#[test]
fn check_config_should_refuse_a_wildcard_metrics_address_and_accept_a_loopback_one() {
    let env = [("XAT_PASSWORD", "pw")];
    for (address, code) in [
        ("0.0.0.0:9464", 2),
        ("[::ffff:0.0.0.0]:9464", 2),
        ("127.0.0.1:0", 2),
        ("127.0.0.1:9464", 0),
    ] {
        let path = write_config(
            "metrics-addr",
            &format!("{GOOD}metrics_listen = \"{address}\"\n"),
        );
        let out = run(
            &["--config", path.to_str().expect("utf8"), "--check-config"],
            &env,
        );
        assert_eq!(
            out.status.code(),
            Some(code),
            "{address}: {}",
            text(&out.stderr)
        );
        if code == 2 {
            assert!(
                text(&out.stderr).contains("metrics_listen"),
                "{}",
                text(&out.stderr)
            );
        }
    }
}

#[test]
fn a_run_should_fail_closed_when_the_metrics_address_is_taken() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = taken.local_addr().expect("address").port();
    let path = write_config(
        "metrics-taken",
        &format!("{GOOD}metrics_listen = \"127.0.0.1:{port}\"\n"),
    );
    let out = run(
        &["--config", path.to_str().expect("utf8")],
        &[("XAT_PASSWORD", "pw")],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("cannot listen for metrics"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_running_binary_should_serve_the_counters_on_the_configured_address_and_nowhere_else() {
    use std::io::{Read, Write};
    // A server that accepts and never speaks keeps the client connecting, so the process stays up while the endpoint is scraped.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let server_port = silent.local_addr().expect("address").port();
    let metrics_port = free_port();
    let path = write_config(
        "metrics-serve",
        &format!(
            "{GOOD}server_host = \"127.0.0.1\"\nserver_port = {server_port}\nmetrics_listen = \"127.0.0.1:{metrics_port}\"\n"
        ),
    );
    let mut child = Command::new(BIN)
        .args(["--config", path.to_str().expect("utf8")])
        .env_clear()
        .env("XAT_PASSWORD", "pw-for-the-scrape-test")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn");
    let address = format!("127.0.0.1:{metrics_port}");
    let started = std::time::Instant::now();
    let reply = loop {
        match std::net::TcpStream::connect(&address) {
            Ok(mut stream) => {
                stream
                    .write_all(b"GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n")
                    .expect("write");
                let mut out = String::new();
                stream.read_to_string(&mut out).expect("read");
                break out;
            }
            Err(_) if started.elapsed() < std::time::Duration::from_secs(20) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => {
                let _ = child.kill();
                panic!("the endpoint never came up: {error}");
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
    assert!(
        reply.contains("xmppagent_turns_started_total 0\n"),
        "{reply}"
    );
    assert!(reply.contains("xmppagent_busy_sessions 0\n"), "{reply}");
    assert!(
        !reply.contains("pw-for-the-scrape-test") && !reply.contains("alice"),
        "{reply}"
    );
}

#[test]
fn a_running_room_mode_binary_should_label_its_series_with_the_configured_rooms_only() {
    use std::io::{Read, Write};
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let server_port = silent.local_addr().expect("address").port();
    let metrics_port = free_port();
    let path = write_config(
        "metrics-rooms",
        &format!(
            "{GOOD}chat = \"rooms\"\njoin_rooms = [\"plans@rooms.chat.example.org\"]\nserver_host = \"127.0.0.1\"\nserver_port = {server_port}\nmetrics_listen = \"127.0.0.1:{metrics_port}\"\n"
        ),
    );
    let mut child = Command::new(BIN)
        .args(["--config", path.to_str().expect("utf8")])
        .env_clear()
        .env("XAT_PASSWORD", "pw-for-the-scrape-test")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn");
    let address = format!("127.0.0.1:{metrics_port}");
    let started = std::time::Instant::now();
    let reply = loop {
        match std::net::TcpStream::connect(&address) {
            Ok(mut stream) => {
                stream
                    .write_all(b"GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n")
                    .expect("write");
                let mut out = String::new();
                stream.read_to_string(&mut out).expect("read");
                break out;
            }
            Err(_) if started.elapsed() < std::time::Duration::from_secs(20) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(error) => {
                let _ = child.kill();
                panic!("the endpoint never came up: {error}");
            }
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        reply.contains("xmppagent_busy_sessions{room=\"plans@rooms.chat.example.org\"} 0\n"),
        "{reply}"
    );
}

// signed messages: the key files are read at the start, and a bad one stops it

fn key_vector(name: &str) -> String {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../xmpp-agent-signing/tests/vectors")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn key_file(dir: &str, vector: &str, mode: u32) -> String {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("xat-agent-keys-{}-{dir}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join("alice.asc");
    std::fs::write(&path, key_vector(vector)).expect("write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).expect("chmod");
    path.to_str().expect("utf8").to_owned()
}

fn signing_config(name: &str, key_path: &str) -> std::path::PathBuf {
    write_config(
        name,
        &format!("{GOOD}\n[signing.keys]\n\"alice@chat.example.org\" = \"{key_path}\"\n"),
    )
}

#[test]
fn check_config_should_accept_a_signing_key_in_an_owner_only_file() {
    let key = key_file("ok", "alice.pub.asc", 0o600);
    let path = signing_config("sign-ok", &key);
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw-from-env-7c1e")],
    );
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

#[test]
fn check_config_should_exit_two_and_name_the_jid_when_a_key_file_cannot_be_used() {
    let open = key_file("open", "alice.pub.asc", 0o644);
    let revoked = key_file("revoked", "dave.pub.asc", 0o600);
    let garbage = key_file("garbage", "alice.approval.asc", 0o600);
    for (name, key) in [
        ("sign-open", open),
        ("sign-revoked", revoked),
        ("sign-garbage", garbage),
        ("sign-missing", "/nonexistent/alice.asc".to_owned()),
    ] {
        let path = signing_config(name, &key);
        let out = run(
            &["--config", path.to_str().expect("utf8"), "--check-config"],
            &[("XAT_PASSWORD", "pw-from-env-7c1e")],
        );
        let err = text(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{name}: {err}");
        assert!(err.contains("alice@chat.example.org"), "{name}: {err}");
        assert!(!err.contains("BEGIN PGP"), "{name}: {err}");
    }
}

#[test]
fn check_config_should_refuse_a_bad_proxy_and_never_repeat_it() {
    let env = [("XAT_PASSWORD", "pw")];
    for (value, code) in [
        ("user:s3cret@127.0.0.1:3128", 2),
        ("https://127.0.0.1:3128", 2),
        ("127.0.0.1", 2),
        ("127.0.0.1:3128", 0),
    ] {
        let path = write_config(
            "proxy-value",
            &format!("{GOOD}server_host = \"chat.example.org\"\nxmpp_proxy = \"{value}\"\n"),
        );
        let out = run(
            &["--config", path.to_str().expect("utf8"), "--check-config"],
            &env,
        );
        assert_eq!(
            out.status.code(),
            Some(code),
            "{value}: {}",
            text(&out.stderr)
        );
        assert!(
            !text(&out.stderr).contains("s3cret"),
            "{}",
            text(&out.stderr)
        );
        assert!(!text(&out.stdout).contains("s3cret"));
        if code == 2 {
            assert!(
                text(&out.stderr).contains("xmpp_proxy"),
                "{}",
                text(&out.stderr)
            );
        }
    }
}

#[test]
fn check_config_should_refuse_a_proxy_without_a_server_host() {
    let path = write_config(
        "proxy-no-server",
        &format!("{GOOD}xmpp_proxy = \"127.0.0.1:3128\"\n"),
    );
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw")],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("xmpp_proxy"),
        "{}",
        text(&out.stderr)
    );
}

/// The proxy answers 403 to the one CONNECT it gets and hands back the request head.
fn refusing_proxy() -> (u16, std::thread::JoinHandle<String>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if stream.read(&mut byte).expect("read") == 0 {
                break;
            }
            head.push(byte[0]);
        }
        let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n");
        String::from_utf8_lossy(&head).into_owned()
    });
    (port, handle)
}

#[test]
fn a_run_should_connect_through_the_proxy_and_stop_when_it_refuses() {
    let (port, proxy) = refusing_proxy();
    let path = write_config(
        "proxy-run",
        &format!(
            "{GOOD}server_host = \"chat.example.org\"\nserver_port = 5223\nxmpp_proxy = \"127.0.0.1:{port}\"\n"
        ),
    );
    let out = run(
        &["--config", path.to_str().expect("utf8")],
        &[("XAT_PASSWORD", "pw-proxy-run-5d2a")],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("403"), "{}", text(&out.stderr));
    assert_eq!(
        proxy.join().expect("proxy"),
        "CONNECT chat.example.org:5223 HTTP/1.1\r\nHost: chat.example.org:5223\r\n\r\n"
    );
    let shown = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(!shown.contains("pw-proxy-run-5d2a"), "{shown}");
    assert!(
        !shown.contains(&format!("127.0.0.1:{port}")),
        "the proxy address is not logged: {shown}"
    );
}

#[test]
fn check_config_should_refuse_a_server_host_a_proxy_cannot_carry_and_an_empty_proxy_variable() {
    let path = write_config(
        "proxy-bad-host",
        &format!("{GOOD}server_host = \"chat example.org\"\nxmpp_proxy = \"127.0.0.1:3128\"\n"),
    );
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw")],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("server_host"),
        "{}",
        text(&out.stderr)
    );
    let path = write_config(
        "proxy-empty-env",
        &format!("{GOOD}server_host = \"chat.example.org\"\n"),
    );
    let out = run(
        &["--config", path.to_str().expect("utf8"), "--check-config"],
        &[("XAT_PASSWORD", "pw"), ("XAT_XMPP_PROXY", "")],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("xmpp_proxy"),
        "{}",
        text(&out.stderr)
    );
}

/// One proxy that is not there and one that answers with something that is not HTTP: the run ends (the login gives up after its
/// connect timeout) and neither the proxy address nor the password is printed anywhere.
#[test]
fn a_run_should_end_without_printing_the_proxy_when_it_is_down_or_answers_garbage() {
    use std::io::{Read, Write};
    let closed = free_port();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let garbage = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            let mut sink = [0u8; 256];
            let _ = stream.read(&mut sink);
            let _ = stream.write_all(b"SSH-2.0-OpenSSH_9.9\r\n\r\n");
        }
    });
    let runs: Vec<_> = [closed, garbage]
        .into_iter()
        .map(|port| {
            std::thread::spawn(move || {
                let path = write_config(
                    &format!("proxy-down-{port}"),
                    &format!("{GOOD}server_host = \"chat.example.org\"\nserver_port = 5223\nxmpp_proxy = \"127.0.0.1:{port}\"\n"),
                );
                let out = run(
                    &["--config", path.to_str().expect("utf8")],
                    &[("XAT_PASSWORD", "pw-proxy-down-8e41")],
                );
                (port, out)
            })
        })
        .collect();
    for run in runs {
        let (port, out) = run.join().expect("run");
        assert_eq!(out.status.code(), Some(1), "{port}: {}", text(&out.stderr));
        let shown = format!("{}{}", text(&out.stdout), text(&out.stderr));
        assert!(
            !shown.contains(&port.to_string()),
            "{port}: the proxy address is printed: {shown}"
        );
        assert!(!shown.contains("pw-proxy-down-8e41"), "{port}: {shown}");
    }
}
