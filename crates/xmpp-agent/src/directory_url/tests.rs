use ureq::Error as E;

use super::*;

fn io(kind: std::io::ErrorKind) -> E {
    E::Io(std::io::Error::new(kind, "text that must not travel"))
}

#[test]
fn classify_should_map_each_client_failure_to_one_of_ours() {
    let cases: Vec<(E, FetchError)> = vec![
        (E::Timeout(ureq::Timeout::Global), FetchError::Timeout),
        (E::BodyStalled, FetchError::Timeout),
        (E::BodyExceedsLimit(5), FetchError::TooLarge),
        (E::Tls("x"), FetchError::Tls),
        (E::RequireHttpsOnly("x".to_owned()), FetchError::Tls),
        (E::TlsRequired, FetchError::Tls),
        (E::TooManyRedirects, FetchError::Redirect),
        (E::RedirectFailed, FetchError::Redirect),
        (E::StatusCode(404), FetchError::Status(404)),
        (E::HostNotFound, FetchError::Connect),
        (E::ConnectionFailed, FetchError::Connect),
        (io(std::io::ErrorKind::TimedOut), FetchError::Timeout),
        (
            io(std::io::ErrorKind::ConnectionRefused),
            FetchError::Connect,
        ),
        (io(std::io::ErrorKind::UnexpectedEof), FetchError::Connect),
        (E::BadUri("x".to_owned()), FetchError::Other),
    ];
    for (error, expected) in cases {
        assert_eq!(classify(&error), expected, "{error:?}");
    }
}

#[test]
fn classify_should_call_a_wrapped_rustls_error_a_tls_failure() {
    let wrapped = E::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        rustls::Error::General("x".to_owned()),
    ));
    assert_eq!(classify(&wrapped), FetchError::Tls);
    let other = E::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "plain",
    ));
    assert_eq!(classify(&other), FetchError::Connect);
}

#[test]
fn the_default_options_should_allow_ten_seconds_and_the_public_roots() {
    let options = FetchOptions::default();
    assert_eq!(options.timeout, Duration::from_secs(10));
    assert_eq!(DEFAULT_TIMEOUT, Duration::from_secs(10));
    assert!(options.trust_only_pem.is_none());
}

#[test]
fn a_trust_root_with_no_certificate_should_be_refused_before_any_connection() {
    let options = FetchOptions {
        trust_only_pem: Some(b"not a certificate".to_vec()),
        ..FetchOptions::default()
    };
    assert_eq!(
        fetch("https://localhost:1/d.json", &options),
        Err(FetchError::Tls)
    );
}
