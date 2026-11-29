use std::collections::HashMap;

use rcgen::{CertifiedKey, generate_simple_self_signed};

use super::*;

const TOKENS: &str = "tok-aaaaaaaaaaaaaaaa ops@chat.example.org\n";

struct Files {
    secret: HashMap<&'static str, String>,
    public: HashMap<&'static str, Vec<u8>>,
}

fn files() -> Files {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    Files {
        secret: HashMap::from([
            ("/etc/rights/key.pem", signing_key.serialize_pem()),
            ("/etc/rights/tokens", TOKENS.to_owned()),
        ]),
        public: HashMap::from([("/etc/rights/cert.pem", cert.pem().into_bytes())]),
    }
}

fn settings() -> Settings {
    Settings::parse(
        r#"
listen = "127.0.0.1:8443"
certificate = "/etc/rights/cert.pem"
private_key = "/etc/rights/key.pem"
tokens = "/etc/rights/tokens"
domain = "chat.example.org"
control_room = "org_control@rooms.chat.example.org"
max_connections = 7
"#,
    )
    .unwrap()
}

fn run(settings: &Settings, files: &Files) -> Result<Prepared, String> {
    prepare(
        settings,
        &Secret::new("admin-pw-0123"),
        |path| {
            files
                .secret
                .get(path.to_str().unwrap())
                .cloned()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        },
        |path| {
            files
                .public
                .get(path.to_str().unwrap())
                .cloned()
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        },
    )
}

#[test]
fn prepare_should_carry_the_listen_address_and_the_connection_limit() {
    let prepared = run(&settings(), &files()).expect("prepared");
    assert_eq!(prepared.listen, "127.0.0.1:8443".parse().unwrap());
    assert_eq!(prepared.limits.max_connections, 7);
    assert_eq!(
        prepared.limits.max_body_bytes,
        Limits::standard().max_body_bytes
    );
}

#[test]
fn prepare_should_name_the_setting_when_a_file_cannot_be_read() {
    for (key, path) in [
        ("certificate", "/etc/rights/cert.pem"),
        ("private_key", "/etc/rights/key.pem"),
        ("tokens", "/etc/rights/tokens"),
    ] {
        let mut files = files();
        files.secret.remove(path);
        files.public.remove(path);
        let error = run(&settings(), &files).err().expect(key);
        assert!(error.contains(key), "{key}: {error}");
    }
}

#[test]
fn prepare_should_name_the_setting_when_the_pem_is_not_usable() {
    let mut files = files();
    files
        .public
        .insert("/etc/rights/cert.pem", b"not pem".to_vec());
    let error = run(&settings(), &files).err().expect("bad certificate");
    assert!(error.contains("certificate"), "{error}");
    let mut files = self::files();
    files
        .secret
        .insert("/etc/rights/key.pem", "not pem".to_owned());
    let error = run(&settings(), &files).err().expect("bad key");
    assert!(error.contains("private_key"), "{error}");
}

#[test]
fn prepare_should_refuse_a_bad_token_file_without_showing_a_token() {
    let mut files = files();
    files.secret.insert(
        "/etc/rights/tokens",
        "tok-aaaaaaaaaaaaaaaa not-a-jid\n".to_owned(),
    );
    let error = run(&settings(), &files).err().expect("bad tokens");
    assert!(error.contains("token file"), "{error}");
    assert!(!error.contains("tok-aaaaaaaaaaaaaaaa"), "{error}");
}

#[test]
fn prepare_should_refuse_a_control_room_that_is_not_an_org_room() {
    let mut settings = settings();
    settings.control_room = "lab@rooms.chat.example.org".to_owned();
    let error = run(&settings, &files()).err().expect("bad control room");
    assert!(error.contains("control_room"), "{error}");
}

#[test]
fn prepare_should_refuse_a_domain_that_is_not_a_host_name() {
    let mut settings = settings();
    settings.domain = "Chat Example".to_owned();
    let error = run(&settings, &files()).err().expect("bad domain");
    assert!(error.contains("domain"), "{error}");
}

#[test]
fn prepare_should_not_show_the_password_when_it_fails() {
    let mut files = files();
    files.public.clear();
    let error = run(&settings(), &files).err().expect("fails");
    assert!(!error.contains("admin-pw-0123"), "{error}");
}
