//! The `xmpp_proxy` setting: off unless set, `HOST:PORT` or `http://HOST:PORT`, no credentials, and only with an explicit server.
use std::path::Path;

use rstest::rstest;

use super::*;

const MINIMAL: &str = "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\n";
const WITH_SERVER: &str = "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\nserver_host = \"chat.example.org\"\nserver_port = 5223\n";

fn load(file: &str, env: &Env) -> Result<Settings, ConfigError> {
    let read = |_: &Path| Ok("s3cret-pw\n".to_owned());
    Settings::load(Some(file), env, &read)
}

fn invalid(result: &Result<Settings, ConfigError>) -> Option<&'static str> {
    match result {
        Err(ConfigError::Invalid { field, .. }) => Some(field),
        _ => None,
    }
}

#[test]
fn the_proxy_should_be_off_by_default() {
    assert_eq!(load(MINIMAL, &Env::default()).unwrap().xmpp_proxy, None);
}

#[test]
fn the_proxy_should_come_from_the_file_and_the_environment_should_win() {
    let file = format!("{WITH_SERVER}xmpp_proxy = \"127.0.0.1:3128\"\n");
    let s = load(&file, &Env::default()).unwrap();
    assert_eq!(s.xmpp_proxy.as_deref(), Some("127.0.0.1:3128"));
    let env = Env {
        xmpp_proxy: Some("http://127.0.0.1:8080".to_owned()),
        ..Env::default()
    };
    let s = load(&file, &env).unwrap();
    assert_eq!(s.xmpp_proxy.as_deref(), Some("http://127.0.0.1:8080"));
}

#[test]
fn the_proxy_should_work_from_the_environment_alone() {
    let env = Env {
        xmpp_proxy: Some("127.0.0.1:3128".to_owned()),
        ..Env::default()
    };
    assert!(load(WITH_SERVER, &env).unwrap().xmpp_proxy.is_some());
}

#[rstest]
#[case::https("https://127.0.0.1:3128")]
#[case::socks("socks5://127.0.0.1:1080")]
#[case::user_info("user:s3cret@127.0.0.1:3128")]
#[case::user_info_with_scheme("http://user:s3cret@127.0.0.1:3128")]
#[case::no_port("127.0.0.1")]
#[case::port_zero("127.0.0.1:0")]
#[case::path("127.0.0.1:3128/x")]
#[case::empty("")]
fn a_bad_proxy_in_the_file_should_be_refused_without_repeating_the_value(#[case] value: &str) {
    let file = format!("{WITH_SERVER}xmpp_proxy = \"{value}\"\n");
    let result = load(&file, &Env::default());
    assert_eq!(invalid(&result), Some("xmpp_proxy"), "{value}: {result:?}");
    let shown = format!("{result:?}");
    assert!(!shown.contains("s3cret"), "{shown}");
}

#[test]
fn a_bad_proxy_in_the_environment_should_be_refused() {
    let env = Env {
        xmpp_proxy: Some("user:s3cret@127.0.0.1:3128".to_owned()),
        ..Env::default()
    };
    let result = load(WITH_SERVER, &env);
    assert_eq!(invalid(&result), Some("xmpp_proxy"), "{result:?}");
    assert!(!format!("{result:?}").contains("s3cret"));
}

#[test]
fn a_proxy_without_a_server_host_should_be_refused() {
    // no SRV lookup runs through a proxy: the server must be named
    let file = format!("{MINIMAL}xmpp_proxy = \"127.0.0.1:3128\"\n");
    let result = load(&file, &Env::default());
    assert_eq!(invalid(&result), Some("xmpp_proxy"), "{result:?}");
}

#[test]
fn an_empty_proxy_in_the_environment_should_be_refused_not_read_as_unset() {
    // a sandbox whose only route is the proxy must not fall back to a direct connection
    let env = Env {
        xmpp_proxy: Some(String::new()),
        ..Env::default()
    };
    let result = load(WITH_SERVER, &env);
    assert_eq!(invalid(&result), Some("xmpp_proxy"), "{result:?}");
    let file = format!("{WITH_SERVER}xmpp_proxy = \"127.0.0.1:3128\"\n");
    let result = load(&file, &env);
    assert_eq!(
        invalid(&result),
        Some("xmpp_proxy"),
        "an empty value does not fall back to the file: {result:?}"
    );
}

#[rstest]
#[case::space("chat example.org")]
#[case::slash("chat.example.org/x")]
#[case::at("a@chat.example.org")]
#[case::question_mark("chat.example.org?x")]
#[case::hash("chat.example.org#x")]
#[case::bracket("[chat.example.org]")]
fn a_server_host_that_cannot_go_in_a_connect_line_should_be_refused_with_a_proxy(
    #[case] host: &str,
) {
    let base = format!(
        "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\nserver_host = \"{host}\"\n"
    );
    // without a proxy the value is as before: it fails at connect, not at load
    assert!(load(&base, &Env::default()).is_ok(), "{host}");
    let file = format!("{base}xmpp_proxy = \"127.0.0.1:3128\"\n");
    let result = load(&file, &Env::default());
    assert_eq!(invalid(&result), Some("server_host"), "{host}: {result:?}");
}
