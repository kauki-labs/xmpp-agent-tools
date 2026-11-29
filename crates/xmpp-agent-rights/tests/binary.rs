//! The binary: its exit codes, its refusals, and a start that answers over TLS.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use rcgen::{CertifiedKey, generate_simple_self_signed};

const BIN: &str = env!("CARGO_BIN_EXE_xmpp-agent-rights");
const TOKEN: &str = "tok-binary-0123456789";
const PASSWORD: &str = "admin-pw-binary-9876";

struct Setup {
    dir: PathBuf,
    cert_pem: String,
    port: u16,
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn write(path: &Path, text: &str, mode: u32) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn setup(name: &str) -> Setup {
    let dir = std::env::temp_dir().join(format!("xat-rights-bin-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let port = free_port();
    write(&dir.join("cert.pem"), &cert.pem(), 0o644);
    write(&dir.join("key.pem"), &signing_key.serialize_pem(), 0o600);
    write(
        &dir.join("tokens"),
        &format!("{TOKEN} ops@chat.example.org\n"),
        0o600,
    );
    write(&dir.join("password"), PASSWORD, 0o600);
    write(
        &dir.join("settings.toml"),
        &format!(
            "listen = \"127.0.0.1:{port}\"\ncertificate = \"{d}/cert.pem\"\nprivate_key = \"{d}/key.pem\"\ntokens = \"{d}/tokens\"\ndomain = \"chat.example.org\"\ncontrol_room = \"org_control@rooms.chat.example.org\"\n",
            d = dir.display()
        ),
        0o644,
    );
    Setup {
        dir,
        cert_pem: cert.pem(),
        port,
    }
}

fn command(setup: &Setup) -> Command {
    let mut command = Command::new(BIN);
    command
        .arg("--config")
        .arg(setup.dir.join("settings.toml"))
        .env_remove("XMPP_ADMIN_PASSWORD")
        .env("XMPP_ADMIN_PASSWORD_FILE", setup.dir.join("password"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn run_to_end(mut command: Command) -> (i32, String) {
    let output = command.output().expect("run");
    (
        output.status.code().expect("an exit code"),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_binary_should_exit_2_when_no_config_is_given() {
    let (code, _) = run_to_end(Command::new(BIN));
    assert_eq!(code, 2);
}

#[test]
fn the_binary_should_exit_1_and_name_the_key_when_the_settings_are_bad() {
    let setup = setup("bad-settings");
    write(
        &setup.dir.join("settings.toml"),
        "listen = \"127.0.0.1:1\"\n",
        0o644,
    );
    let (code, stderr) = run_to_end(command(&setup));
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("certificate"), "{stderr}");
}

#[test]
fn the_binary_should_refuse_a_token_file_that_group_or_other_can_read() {
    let setup = setup("open-tokens");
    fs::set_permissions(setup.dir.join("tokens"), fs::Permissions::from_mode(0o644)).unwrap();
    let (code, stderr) = run_to_end(command(&setup));
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("tokens"), "{stderr}");
    assert!(!stderr.contains(TOKEN), "{stderr}");
}

#[test]
fn the_binary_should_name_the_variables_when_there_is_no_admin_password() {
    let setup = setup("no-password");
    let mut command = command(&setup);
    command.env_remove("XMPP_ADMIN_PASSWORD_FILE");
    let (code, stderr) = run_to_end(command);
    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("XMPP_ADMIN_PASSWORD"), "{stderr}");
}

#[test]
fn the_binary_should_listen_and_answer_401_over_tls_and_never_print_a_secret() {
    let setup = setup("serve");
    let mut child = command(&setup).spawn().expect("start");
    let mut lines = BufReader::new(child.stderr.take().unwrap());
    let running = Running(child);
    let mut first = String::new();
    lines.read_line(&mut first).unwrap();
    assert!(first.contains("listening on"), "{first}");

    let runtime = tokio::runtime::Runtime::new().unwrap();
    let response = runtime.block_on(async {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .add_root_certificate(
                reqwest::Certificate::from_pem(setup.cert_pem.as_bytes()).unwrap(),
            )
            .build()
            .unwrap()
            .post(format!("https://localhost:{}/v1/rooms", setup.port))
            .header("authorization", "Bearer tok-wrong-0123456789")
            .body(r#"{"name":"lab"}"#)
            .send()
            .await
            .expect("an answer")
    });
    assert_eq!(response.status(), 401);
    drop(running);
    let mut rest = String::new();
    for line in lines.lines().map_while(Result::ok) {
        rest.push_str(&line);
        rest.push('\n');
    }
    assert!(
        rest.contains("status=401"),
        "the audit line is missing: {rest}"
    );
    assert!(
        !rest.contains(TOKEN) && !rest.contains(PASSWORD) && !rest.contains("wrong-0123"),
        "{rest}"
    );
}
