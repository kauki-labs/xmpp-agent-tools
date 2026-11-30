//! A bad proxy setting is refused before any connection is made (no server is needed: a connection attempt would take the
//! 30 s login timeout, so a test that passes quickly proves none was tried).
use std::time::{Duration, Instant};

use xmpp_agent_xmpp::{Config, Error, XmppClient};

fn cfg(server: Option<(String, u16)>) -> Config {
    Config {
        jid: "alice@localhost".into(),
        password: "pw-alice".into(),
        server,
    }
}

async fn refused(cfg: Config, proxy: &str) -> Error {
    let started = Instant::now();
    let err = XmppClient::connect_via(cfg, proxy)
        .await
        .err()
        .expect("must be refused");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
    err
}

#[tokio::test]
async fn connect_via_should_refuse_a_bad_proxy() {
    for bad in [
        "",
        "127.0.0.1",
        "https://127.0.0.1:3128",
        "user:pw-alice@127.0.0.1:3128",
        "127.0.0.1:0",
    ] {
        let err = refused(cfg(Some(("chat.example.org".into(), 5223))), bad).await;
        assert!(matches!(err, Error::InvalidArgument(_)), "{bad:?}: {err:?}");
        assert!(!err.to_string().contains("pw-alice"), "{err}");
    }
}

#[tokio::test]
async fn connect_via_should_refuse_a_proxy_without_an_explicit_server() {
    let err = refused(cfg(None), "127.0.0.1:3128").await;
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}

#[tokio::test]
async fn connect_via_should_refuse_a_server_name_that_could_inject_a_header() {
    let err = refused(
        cfg(Some(("chat.example.org\r\nX: y".into(), 5223))),
        "127.0.0.1:3128",
    )
    .await;
    assert!(matches!(err, Error::InvalidArgument(_)), "{err:?}");
}
