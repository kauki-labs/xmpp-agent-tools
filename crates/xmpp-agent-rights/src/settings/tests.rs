use super::*;
use crate::service::TokenVerifier;

const MINIMAL: &str = r#"
listen = "127.0.0.1:8443"
certificate = "/etc/rights/cert.pem"
private_key = "/etc/rights/key.pem"
tokens = "/etc/rights/tokens"
domain = "chat.example.org"
control_room = "org_control@rooms.chat.example.org"
"#;

fn without(key: &str) -> String {
    MINIMAL
        .lines()
        .filter(|line| !line.starts_with(key))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn parse_should_read_every_key_and_fill_the_defaults() {
    let settings = Settings::parse(MINIMAL).expect("settings");
    assert_eq!(settings.listen, "127.0.0.1:8443".parse().unwrap());
    assert_eq!(settings.certificate, PathBuf::from("/etc/rights/cert.pem"));
    assert_eq!(settings.private_key, PathBuf::from("/etc/rights/key.pem"));
    assert_eq!(settings.tokens, PathBuf::from("/etc/rights/tokens"));
    assert_eq!(settings.domain, "chat.example.org");
    assert_eq!(settings.control_room, "org_control@rooms.chat.example.org");
    assert_eq!(settings.xmpp_host, "chat.example.org");
    assert_eq!(settings.xmpp_port, 5223);
    assert_eq!(settings.admin_user, "provisioner");
    assert_eq!(settings.max_connections, 256);
}

#[test]
fn parse_should_take_the_optional_keys_when_they_are_set() {
    let text = format!(
        "{MINIMAL}\nxmpp_host = \"xmpp.example.org\"\nxmpp_port = 5224\nadmin_user = \"rights\"\nmax_connections = 8\n"
    );
    let settings = Settings::parse(&text).expect("settings");
    assert_eq!(settings.xmpp_host, "xmpp.example.org");
    assert_eq!(settings.xmpp_port, 5224);
    assert_eq!(settings.admin_user, "rights");
    assert_eq!(settings.max_connections, 8);
}

#[test]
fn parse_should_name_the_key_when_a_required_one_is_missing() {
    for key in [
        "listen",
        "certificate",
        "private_key",
        "tokens",
        "domain",
        "control_room",
    ] {
        let error = Settings::parse(&without(key)).expect_err(key);
        assert!(error.0.contains(key), "{key}: {error}");
    }
}

#[test]
fn parse_should_refuse_a_key_it_does_not_know() {
    let error = Settings::parse(&format!("{MINIMAL}\nlisten_addr = \"x\"\n")).expect_err("unknown");
    assert!(error.0.contains("listen_addr"), "{error}");
}

#[test]
fn parse_should_refuse_an_address_that_is_not_a_socket_address() {
    let text = MINIMAL.replace("127.0.0.1:8443", "localhost");
    assert!(Settings::parse(&text).is_err());
}

#[test]
fn parse_should_refuse_zero_connections() {
    let text = format!("{MINIMAL}\nmax_connections = 0\n");
    assert!(Settings::parse(&text).is_err());
}

const TOKEN_A: &str = "tok-aaaaaaaaaaaaaaaa";
const TOKEN_B: &str = "tok-bbbbbbbbbbbbbbbb";

#[tokio::test]
async fn parse_tokens_should_bind_each_token_to_its_jid() {
    let text = format!(
        "# the callers\n\n{TOKEN_A} ops@chat.example.org\n{TOKEN_B}   Boss@chat.example.org  \n"
    );
    let verifier = parse_tokens(&text).expect("tokens");
    assert_eq!(
        verifier.verify(TOKEN_A).await.as_deref(),
        Some("ops@chat.example.org")
    );
    assert_eq!(
        verifier.verify(TOKEN_B).await.as_deref(),
        Some("boss@chat.example.org")
    );
    assert_eq!(verifier.verify("tok-cccccccccccccccc").await, None);
}

#[test]
fn parse_tokens_should_refuse_a_bad_file_and_never_show_a_token() {
    let cases = [
        ("", "no tokens"),
        ("# only a comment\n", "no tokens"),
        ("short ops@chat.example.org\n", "too short"),
        (&format!("{TOKEN_A}\n"), "needs a token and a jid"),
        (
            &format!("{TOKEN_A} ops@chat.example.org extra\n"),
            "needs a token and a jid",
        ),
        (&format!("{TOKEN_A} ops\n"), "not a bare jid"),
        (
            &format!("{TOKEN_A} ops@chat.example.org/phone\n"),
            "not a bare jid",
        ),
        (
            &format!("{TOKEN_A} ops@chat.example.org\n{TOKEN_A} boss@chat.example.org\n"),
            "twice",
        ),
    ];
    for (text, why) in cases {
        let error = parse_tokens(text).expect_err(text);
        assert!(error.0.contains(why), "{text:?}: {error}");
        assert!(!error.0.contains(TOKEN_A), "{error}");
    }
}

#[tokio::test]
async fn parse_tokens_should_accept_a_token_of_exactly_16_characters_and_refuse_15() {
    let sixteen = "0123456789abcdef";
    let verifier =
        parse_tokens(&format!("{sixteen} ops@chat.example.org\n")).expect("16 is enough");
    assert!(verifier.verify(sixteen).await.is_some());
    assert!(parse_tokens("0123456789abcde ops@chat.example.org\n").is_err());
}
