//! The service over real TLS: a client that verifies the certificate talks to `serve`.

use std::sync::Arc;
use std::time::Duration;

use rcgen::{CertifiedKey, generate_simple_self_signed};
use xmpp_agent_rights::{
    FakeAffiliations, FakeAudit, FakeBackend, Limits, RoomAffiliation, Service, ServiceConfig,
    StaticTokenVerifier, TlsError, serve, tls_acceptor,
};

const CONTROL: &str = "org_control@rooms.example.org";
const ADMIN: &str = "ops@chat.example.org";
const TOKEN: &str = "s3cr3t-token-value";

struct Server {
    port: u16,
    cert_pem: String,
    backend: Arc<FakeBackend>,
}

fn pair() -> (String, String) {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    (cert.pem(), signing_key.serialize_pem())
}

async fn start() -> Server {
    let (cert_pem, key_pem) = pair();
    let backend = Arc::new(FakeBackend::new("rooms.example.org"));
    let service = Service::new(
        ServiceConfig {
            control_room: CONTROL.to_owned(),
            domain: "chat.example.org".to_owned(),
        },
        Arc::new(StaticTokenVerifier::default().with(TOKEN, ADMIN)),
        Arc::new(FakeAffiliations::default().with(CONTROL, ADMIN, RoomAffiliation::Admin)),
        backend.clone(),
        Arc::new(FakeAudit::default()),
    )
    .unwrap();
    let acceptor = tls_acceptor(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let limits = Limits {
        max_body_bytes: 1000,
        ..Limits::standard()
    };
    tokio::spawn(serve(listener, acceptor, Arc::new(service), limits));
    Server {
        port,
        cert_pem,
        backend,
    }
}

fn client(trusting: Option<&str>) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10));
    if let Some(pem) = trusting {
        builder =
            builder.add_root_certificate(reqwest::Certificate::from_pem(pem.as_bytes()).unwrap());
    }
    builder.build().unwrap()
}

#[tokio::test]
async fn serve_should_answer_over_tls_when_the_client_trusts_the_certificate() {
    let server = start().await;
    let response = client(Some(&server.cert_pem))
        .post(format!("https://localhost:{}/v1/rooms", server.port))
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(r#"{"name":"plans"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let body: serde_json::Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(body["room"], "plans@rooms.example.org");
    assert_eq!(server.backend.calls(), ["create plans"]);
}

#[tokio::test]
async fn serve_should_answer_401_with_www_authenticate_when_the_token_is_wrong() {
    let server = start().await;
    let response = client(Some(&server.cert_pem))
        .post(format!("https://localhost:{}/v1/rooms", server.port))
        .header("authorization", "Bearer wrong-token-value")
        .body(r#"{"name":"plans"}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 401);
    assert_eq!(response.headers()["www-authenticate"], "Bearer");
    assert!(server.backend.calls().is_empty());
}

#[tokio::test]
async fn serve_should_answer_413_when_the_body_is_larger_than_the_limit() {
    let server = start().await;
    let response = client(Some(&server.cert_pem))
        .post(format!("https://localhost:{}/v1/rooms", server.port))
        .header("authorization", format!("Bearer {TOKEN}"))
        .body("x".repeat(5000))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 413);
}

#[tokio::test]
async fn serve_should_refuse_a_client_that_does_not_trust_the_certificate() {
    let server = start().await;
    let result = client(None)
        .post(format!("https://localhost:{}/v1/rooms", server.port))
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(r#"{"name":"plans"}"#)
        .send()
        .await;
    assert!(result.is_err());
    assert!(server.backend.calls().is_empty());
}

#[tokio::test]
async fn serve_should_not_answer_plain_http_when_it_listens_for_tls() {
    let server = start().await;
    let result = client(None)
        .post(format!("http://127.0.0.1:{}/v1/rooms", server.port))
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(r#"{"name":"plans"}"#)
        .send()
        .await;
    assert!(result.is_err());
    assert!(server.backend.calls().is_empty());
}

#[test]
fn tls_acceptor_should_refuse_input_that_is_not_a_certificate_and_key() {
    let (cert, key) = pair();
    let (other_cert, other_key) = pair();
    let cases = [
        (b"" as &[u8], key.as_bytes(), TlsError::Certificate),
        (b"not pem", key.as_bytes(), TlsError::Certificate),
        (cert.as_bytes(), b"", TlsError::Key),
        (cert.as_bytes(), b"not pem", TlsError::Key),
        (cert.as_bytes(), cert.as_bytes(), TlsError::Key),
        (cert.as_bytes(), other_key.as_bytes(), TlsError::Mismatch),
        (other_cert.as_bytes(), key.as_bytes(), TlsError::Mismatch),
    ];
    for (cert, key, expected) in cases {
        assert_eq!(tls_acceptor(cert, key).err(), Some(expected));
    }
    assert!(tls_acceptor(cert.as_bytes(), key.as_bytes()).is_ok());
}

#[tokio::test]
async fn serve_should_close_a_connection_at_once_when_the_limit_is_reached() {
    use tokio::io::AsyncReadExt;
    let (cert_pem, key_pem) = pair();
    let service = Service::new(
        ServiceConfig {
            control_room: CONTROL.to_owned(),
            domain: "chat.example.org".to_owned(),
        },
        Arc::new(StaticTokenVerifier::default().with(TOKEN, ADMIN)),
        Arc::new(FakeAffiliations::default().with(CONTROL, ADMIN, RoomAffiliation::Admin)),
        Arc::new(FakeBackend::new("rooms.example.org")),
        Arc::new(FakeAudit::default()),
    )
    .unwrap();
    let acceptor = tls_acceptor(cert_pem.as_bytes(), key_pem.as_bytes()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let limits = Limits {
        max_connections: 1,
        ..Limits::standard()
    };
    tokio::spawn(serve(listener, acceptor, Arc::new(service), limits));

    // the first connection holds the only place: it never starts the handshake
    let first = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut second = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut byte = [0u8; 1];
    let read = tokio::time::timeout(Duration::from_secs(2), second.read(&mut byte)).await;
    assert!(
        matches!(read, Ok(Ok(0)) | Ok(Err(_))),
        "the second connection was not closed: {read:?}"
    );

    // a place that is freed is used again
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let response = client(Some(&cert_pem))
        .post(format!("https://localhost:{port}/v1/rooms"))
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(r#"{"name":"plans"}"#)
        .send()
        .await
        .expect("a request after the place is free");
    assert_eq!(response.status(), 200);
}
