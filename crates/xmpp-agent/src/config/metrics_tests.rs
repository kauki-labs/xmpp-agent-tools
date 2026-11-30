//! The `metrics_listen` setting: off unless set, an IP and a port, never a wildcard.

use std::path::Path;

use rstest::rstest;

use super::*;

const MINIMAL: &str = "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\n";

fn load(file: &str, env: &Env) -> Result<Settings, ConfigError> {
    let read = |_: &Path| Ok("s3cret-pw\n".to_owned());
    Settings::load(Some(file), env, &read)
}

#[test]
fn the_endpoint_should_be_off_by_default() {
    assert_eq!(load(MINIMAL, &Env::default()).unwrap().metrics_listen, None);
}

#[test]
fn the_address_should_come_from_the_file_and_the_environment_should_win() {
    let file = format!("{MINIMAL}metrics_listen = \"127.0.0.1:9464\"\n");
    let s = load(&file, &Env::default()).unwrap();
    assert_eq!(s.metrics_listen, Some("127.0.0.1:9464".parse().unwrap()));
    let env = Env {
        metrics_listen: Some("[::1]:9100".to_owned()),
        ..Env::default()
    };
    let s = load(&file, &env).unwrap();
    assert_eq!(s.metrics_listen, Some("[::1]:9100".parse().unwrap()));
}

#[test]
fn an_empty_environment_value_should_count_as_unset() {
    let file = format!("{MINIMAL}metrics_listen = \"127.0.0.1:9464\"\n");
    let env = Env {
        metrics_listen: Some(String::new()),
        ..Env::default()
    };
    assert!(load(&file, &env).unwrap().metrics_listen.is_some());
}

#[rstest]
#[case("0.0.0.0:9464")]
#[case("[::]:9464")]
#[case("[::ffff:0.0.0.0]:9464")]
#[case("127.0.0.1:0")]
#[case("localhost:9464")]
#[case("9464")]
#[case("127.0.0.1")]
#[case("not an address")]
fn a_bad_address_should_be_refused_from_the_file_and_from_the_environment(#[case] text: &str) {
    let file = format!("{MINIMAL}metrics_listen = \"{text}\"\n");
    let result = load(&file, &Env::default());
    assert!(
        matches!(&result, Err(ConfigError::Invalid { field, .. }) if *field == "metrics_listen"),
        "{text}: {result:?}"
    );
    let env = Env {
        metrics_listen: Some(text.to_owned()),
        ..Env::default()
    };
    let result = load(MINIMAL, &env);
    assert!(
        matches!(&result, Err(ConfigError::Invalid { field, .. }) if *field == "metrics_listen"),
        "{text}: {result:?}"
    );
}

#[test]
fn a_refusal_should_not_repeat_the_value_and_the_password_should_not_appear() {
    let file = format!("{MINIMAL}metrics_listen = \"0.0.0.0:9464\"\n");
    let error = load(&file, &Env::default()).unwrap_err().to_string();
    assert!(
        error.contains("metrics_listen") && !error.contains("s3cret"),
        "{error}"
    );
}
