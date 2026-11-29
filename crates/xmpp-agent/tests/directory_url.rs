//! Fetching a directory document over HTTPS, against a real TLS server on the loopback interface.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::ServerConfig;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_rustls::TlsAcceptor;
use xmpp_agent::directory_url::{FetchError, FetchOptions, fetch, is_url};
use xmpp_agent_directory::LoadError;

const DOC: &str = r#"{"version":1,"guide":"docs/guide.md","entries":[{"kind":"room","jid":"ops@rooms.example.org","about":"operations"}]}"#;

#[derive(Clone)]
enum Behavior {
    Ok(String),
    Status(u16),
    Redirect,
    /// A `Content-Length` far over the limit, and more than the limit sent at once.
    BigLength,
    /// No `Content-Length`, more than the limit, then the connection closes.
    Stream,
    /// The request is read and never answered.
    Stall,
    /// Headers promise a body that never comes.
    StallAfterHeaders,
}

struct Server {
    port: u16,
    cert_pem: String,
    requests: Arc<AtomicUsize>,
    _runtime: tokio::runtime::Runtime,
}

fn pair() -> (String, CertifiedKey<rcgen::KeyPair>) {
    let key = generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    (key.cert.pem(), key)
}

fn acceptor(key: &CertifiedKey<rcgen::KeyPair>) -> TlsAcceptor {
    let cert = CertificateDer::from(key.cert.der().to_vec());
    let private = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.signing_key.serialize_der()));
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert], private)
            .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

fn start(behavior: Behavior) -> Server {
    let (cert_pem, key) = pair();
    let acceptor = acceptor(&key);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    runtime.spawn(async move {
        loop {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            let (acceptor, behavior, counter) =
                (acceptor.clone(), behavior.clone(), counter.clone());
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else {
                    return;
                };
                let mut seen = Vec::new();
                let mut chunk = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    match tls.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => seen.extend_from_slice(&chunk[..n]),
                    }
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = respond(&mut tls, &behavior).await;
            });
        }
    });
    Server {
        port,
        cert_pem,
        requests,
        _runtime: runtime,
    }
}

async fn respond<S: AsyncWriteExt + Unpin>(
    tls: &mut S,
    behavior: &Behavior,
) -> std::io::Result<()> {
    match behavior {
        Behavior::Ok(body) => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            tls.write_all(head.as_bytes()).await?;
            tls.write_all(body.as_bytes()).await?;
        }
        Behavior::Status(code) => {
            let head =
                format!("HTTP/1.1 {code} Status\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            tls.write_all(head.as_bytes()).await?;
        }
        Behavior::Redirect => {
            tls.write_all(b"HTTP/1.1 302 Found\r\nLocation: https://localhost:1/elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        }
        Behavior::BigLength => {
            tls.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 10000000\r\nConnection: close\r\n\r\n",
            )
            .await?;
            tls.write_all(&vec![b' '; 400_000]).await?;
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        Behavior::Stream => {
            tls.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .await?;
            tls.write_all(&vec![b' '; 400_000]).await?;
        }
        Behavior::Stall => tokio::time::sleep(Duration::from_secs(30)).await,
        Behavior::StallAfterHeaders => {
            tls.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\n")
                .await?;
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }
    tls.flush().await
}

fn trusting(server: &Server) -> FetchOptions {
    FetchOptions {
        timeout: Duration::from_secs(5),
        trust_only_pem: Some(server.cert_pem.clone().into_bytes()),
    }
}

fn url(server: &Server) -> String {
    format!("https://localhost:{}/directory.json", server.port)
}

#[test]
fn fetch_should_load_a_valid_document_over_a_verified_connection() {
    let server = start(Behavior::Ok(DOC.to_owned()));
    let document = fetch(&url(&server), &trusting(&server)).expect("loads");
    assert_eq!(document.entries.len(), 1);
    assert_eq!(document.guide.as_deref(), Some("docs/guide.md"));
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn fetch_should_refuse_a_certificate_the_client_does_not_trust() {
    let server = start(Behavior::Ok(DOC.to_owned()));
    let (other_pem, _) = pair();
    let options = FetchOptions {
        timeout: Duration::from_secs(5),
        trust_only_pem: Some(other_pem.into_bytes()),
    };
    assert_eq!(fetch(&url(&server), &options), Err(FetchError::Tls));
    assert_eq!(
        server.requests.load(Ordering::SeqCst),
        0,
        "no request went over the failed handshake"
    );
}

#[test]
fn fetch_should_refuse_a_certificate_for_another_host_name() {
    let server = start(Behavior::Ok(DOC.to_owned()));
    let by_address = format!("https://127.0.0.1:{}/directory.json", server.port);
    assert_eq!(fetch(&by_address, &trusting(&server)), Err(FetchError::Tls));
    assert_eq!(server.requests.load(Ordering::SeqCst), 0);
}

#[test]
fn fetch_should_not_follow_a_redirect() {
    let server = start(Behavior::Redirect);
    assert_eq!(
        fetch(&url(&server), &trusting(&server)),
        Err(FetchError::Redirect)
    );
    assert_eq!(server.requests.load(Ordering::SeqCst), 1);
}

#[test]
fn fetch_should_refuse_any_status_but_200_and_name_it() {
    for code in [201, 204, 301, 401, 403, 404, 500, 503] {
        let server = start(Behavior::Status(code));
        let result = fetch(&url(&server), &trusting(&server));
        let expected = if (300..400).contains(&code) {
            FetchError::Redirect
        } else {
            FetchError::Status(code)
        };
        assert_eq!(result, Err(expected), "{code}");
    }
}

#[test]
fn fetch_should_refuse_a_body_over_the_limit_whether_or_not_the_length_is_announced() {
    for behavior in [Behavior::BigLength, Behavior::Stream] {
        let server = start(behavior);
        let started = Instant::now();
        assert_eq!(
            fetch(&url(&server), &trusting(&server)),
            Err(FetchError::TooLarge)
        );
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
    }
}

#[test]
fn fetch_should_stop_at_the_time_limit_when_the_server_never_answers() {
    for behavior in [Behavior::Stall, Behavior::StallAfterHeaders] {
        let server = start(behavior);
        let options = FetchOptions {
            timeout: Duration::from_millis(400),
            ..trusting(&server)
        };
        let started = Instant::now();
        assert_eq!(fetch(&url(&server), &options), Err(FetchError::Timeout));
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
    }
}

#[test]
fn fetch_should_refuse_a_body_that_is_not_a_valid_document_and_say_which_check_failed() {
    let server = start(Behavior::Ok(r#"{"version":2,"entries":[]}"#.to_owned()));
    assert_eq!(
        fetch(&url(&server), &trusting(&server)),
        Err(FetchError::Document(LoadError::Version))
    );
    let server = start(Behavior::Ok("not json".to_owned()));
    assert!(matches!(
        fetch(&url(&server), &trusting(&server)),
        Err(FetchError::Document(LoadError::Malformed { .. }))
    ));
}

#[test]
fn fetch_should_refuse_a_url_that_is_not_https_before_any_connection() {
    for text in [
        "http://localhost:1/d.json",
        "HTTP://localhost:1/d.json",
        "ftp://localhost:1/d.json",
        "file:///etc/hosts",
        "//localhost/d.json",
        "localhost/d.json",
        "",
    ] {
        let started = Instant::now();
        let error = fetch(text, &FetchOptions::default()).unwrap_err();
        assert!(
            matches!(error, FetchError::NotHttps | FetchError::BadUrl),
            "{text}: {error:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(1), "{text}");
    }
    assert_eq!(
        fetch("http://localhost:1/d.json", &FetchOptions::default()),
        Err(FetchError::NotHttps)
    );
}

#[test]
fn fetch_should_refuse_credentials_in_the_url_and_never_print_the_url() {
    for text in [
        "https://usr-xyz:pw-secret@localhost:1/d.json?token=tok-secret",
        "https://usr-xyz@localhost:1/d.json?token=tok-secret",
    ] {
        let error = fetch(text, &FetchOptions::default()).unwrap_err();
        assert_eq!(error, FetchError::Credentials, "{text}");
        let shown = error.to_string();
        for secret in ["pw-secret", "tok-secret", "localhost", "usr-xyz"] {
            assert!(!shown.contains(secret), "{shown}");
        }
    }
}

#[test]
fn fetch_should_refuse_a_url_without_a_host() {
    for text in ["https://", "https:///d.json", "https://:443/d.json"] {
        assert_eq!(
            fetch(text, &FetchOptions::default()),
            Err(FetchError::BadUrl),
            "{text}"
        );
    }
}

#[test]
fn a_connection_failure_should_not_repeat_the_query_string() {
    let error = fetch(
        "https://localhost:1/d.json?token=tok-secret",
        &FetchOptions::default(),
    )
    .unwrap_err();
    assert!(
        matches!(error, FetchError::Connect | FetchError::Timeout),
        "{error:?}"
    );
    assert!(!error.to_string().contains("tok-secret"), "{error}");
}

#[test]
fn errors_should_name_the_problem() {
    for (error, word) in [
        (FetchError::NotHttps, "https"),
        (FetchError::Credentials, "user name or password"),
        (FetchError::BadUrl, "URL"),
        (FetchError::Tls, "certificate"),
        (FetchError::Connect, "reach"),
        (FetchError::Timeout, "time"),
        (FetchError::Redirect, "redirect"),
        (FetchError::Status(404), "404"),
        (FetchError::TooLarge, "larger"),
        (FetchError::Document(LoadError::Version), "version"),
        (FetchError::Other, "failed"),
    ] {
        assert!(
            error
                .to_string()
                .to_lowercase()
                .contains(&word.to_lowercase()),
            "{error}"
        );
    }
}

#[test]
fn is_url_should_tell_a_url_from_a_path() {
    for text in [
        "https://x",
        "HTTPS://x",
        "http://x",
        "ftp://x",
        "file:///x",
        "a+b.c-d://x",
    ] {
        assert!(is_url(text), "{text}");
    }
    for text in [
        "dir.json",
        "/etc/dir.json",
        "./https://x",
        "C:\\dir.json",
        "x/https://y",
        "https:/x",
        "https//x",
        "://x",
        "",
    ] {
        assert!(!is_url(text), "{text}");
    }
}

// ---- the server built from a URL ----

use xmpp_agent::directory_tools::from_source;

#[test]
fn from_source_should_build_the_server_from_a_url_and_from_a_path() {
    let server = start(Behavior::Ok(DOC.to_owned()));
    assert!(from_source(&url(&server), None, &trusting(&server)).is_ok());
    let dir = std::env::temp_dir().join(format!("xat-src-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("directory.json");
    std::fs::write(&path, DOC).unwrap();
    assert!(from_source(path.to_str().unwrap(), None, &FetchOptions::default()).is_ok());
}

#[test]
fn from_source_should_refuse_a_url_that_is_not_https_instead_of_reading_it_as_a_path() {
    let error = from_source(
        "http://localhost:1/d.json?token=tok-secret",
        None,
        &FetchOptions::default(),
    )
    .unwrap_err();
    assert!(error.contains("https"), "{error}");
    assert!(
        !error.contains("tok-secret") && !error.contains("localhost"),
        "{error}"
    );
}

#[test]
fn from_source_should_name_a_failed_fetch_without_the_url() {
    let server = start(Behavior::Status(404));
    let error = from_source(&url(&server), None, &trusting(&server)).unwrap_err();
    assert!(error.contains("404"), "{error}");
    assert!(
        !error.contains("directory.json") && !error.contains("localhost"),
        "{error}"
    );
    let bad = start(Behavior::Ok(r#"{"version":3}"#.to_owned()));
    let error = from_source(&url(&bad), None, &trusting(&bad)).unwrap_err();
    assert!(error.contains("version"), "{error}");
}
