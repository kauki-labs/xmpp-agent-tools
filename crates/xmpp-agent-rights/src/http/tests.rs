//! The HTTP layer, through `respond` with in-memory bodies.

use std::sync::Arc;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use serde_json::{Value, json};

use super::*;
use crate::fakes::{FakeAffiliations, FakeAudit, FakeBackend};
use crate::service::{RoomAffiliation, ServiceConfig};
use crate::token::StaticTokenVerifier;

const CONTROL: &str = "org_control@rooms.example.org";
const ADMIN: &str = "ops@chat.example.org";
const TOKEN: &str = "s3cr3t-token-value";

struct Rig {
    service: Service,
    backend: Arc<FakeBackend>,
    audit: Arc<FakeAudit>,
}

fn rig() -> Rig {
    let backend = Arc::new(FakeBackend::new("rooms.example.org"));
    let audit = Arc::new(FakeAudit::default());
    let service = Service::new(
        ServiceConfig {
            control_room: CONTROL.to_owned(),
            domain: "chat.example.org".to_owned(),
        },
        Arc::new(StaticTokenVerifier::default().with(TOKEN, ADMIN)),
        Arc::new(FakeAffiliations::default().with(CONTROL, ADMIN, RoomAffiliation::Admin)),
        backend.clone(),
        audit.clone(),
    )
    .unwrap();
    Rig {
        service,
        backend,
        audit,
    }
}

fn limits() -> Limits {
    Limits {
        max_body_bytes: 100,
        ..Limits::standard()
    }
}

fn request(
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: &[u8],
) -> hyper::Request<Full<Bytes>> {
    let mut builder = hyper::Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
    builder
        .body(Full::new(Bytes::copy_from_slice(body)))
        .unwrap()
}

fn create(token: Option<&str>) -> hyper::Request<Full<Bytes>> {
    request("POST", "/v1/rooms", token, br#"{"name":"plans"}"#)
}

async fn text(response: hyper::Response<Full<Bytes>>) -> (u16, hyper::HeaderMap, String) {
    let (parts, body) = response.into_parts();
    let bytes = body.collect().await.unwrap().to_bytes();
    (
        parts.status.as_u16(),
        parts.headers,
        String::from_utf8(bytes.to_vec()).unwrap(),
    )
}

#[tokio::test]
async fn respond_should_pass_the_request_to_the_service_when_it_is_well_formed() {
    let rig = rig();
    let (status, headers, body) =
        text(respond(&rig.service, &limits(), create(Some(TOKEN))).await).await;
    assert_eq!(status, 200);
    assert_eq!(headers["content-type"], "application/json");
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        body,
        json!({"room": "plans@rooms.example.org", "created": true})
    );
    assert_eq!(rig.backend.calls(), ["create plans"]);
}

#[tokio::test]
async fn respond_should_send_www_authenticate_when_the_answer_is_401() {
    let rig = rig();
    let (status, headers, _) = text(respond(&rig.service, &limits(), create(None)).await).await;
    assert_eq!(status, 401);
    assert_eq!(headers["www-authenticate"], "Bearer");
    let (status, headers, _) =
        text(respond(&rig.service, &limits(), create(Some(TOKEN))).await).await;
    assert_eq!(status, 200);
    assert!(headers.get("www-authenticate").is_none());
}

#[tokio::test]
async fn respond_should_answer_413_when_the_body_is_larger_than_the_limit() {
    let rig = rig();
    let big = vec![b' '; 101];
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request("POST", "/v1/rooms", Some(TOKEN), &big),
        )
        .await,
    )
    .await;
    assert_eq!(status, 413);
    assert!(rig.backend.calls().is_empty());
}

#[tokio::test]
async fn respond_should_read_a_body_of_exactly_the_limit_when_it_is_valid() {
    let rig = rig();
    let mut body = br#"{"name":"plans"}"#.to_vec();
    body.resize(100, b' ');
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request("POST", "/v1/rooms", Some(TOKEN), &body),
        )
        .await,
    )
    .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn respond_should_answer_413_before_it_checks_the_token_when_the_body_is_too_large() {
    // A caller with no token learns nothing and costs nothing: the body is never read.
    let rig = rig();
    let big = vec![b'x'; 5000];
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request("POST", "/v1/rooms", None, &big),
        )
        .await,
    )
    .await;
    assert_eq!(status, 413);
    assert!(rig.audit.entries().is_empty());
}

#[tokio::test]
async fn respond_should_refuse_a_body_that_is_not_utf8_when_it_cannot_be_a_name() {
    let rig = rig();
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request(
                "POST",
                "/v1/rooms",
                Some(TOKEN),
                b"{\"name\":\"pl\xffans\"}",
            ),
        )
        .await,
    )
    .await;
    assert_eq!(status, 400);
    assert!(rig.backend.calls().is_empty());
}

#[tokio::test]
async fn respond_should_ignore_the_query_string_when_it_routes() {
    let rig = rig();
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request("POST", "/v1/rooms?x=1", Some(TOKEN), br#"{"name":"plans"}"#),
        )
        .await,
    )
    .await;
    assert_eq!(status, 200);
}

#[tokio::test]
async fn respond_should_answer_401_when_the_request_has_two_authorization_headers() {
    let rig = rig();
    let mut two = create(Some(TOKEN));
    two.headers_mut()
        .append("authorization", format!("Bearer {TOKEN}").parse().unwrap());
    let (status, _, _) = text(respond(&rig.service, &limits(), two).await).await;
    assert_eq!(status, 401);
    let mut odd = create(None);
    odd.headers_mut().insert(
        "authorization",
        hyper::header::HeaderValue::from_bytes(b"Bearer \xff\xfe").unwrap(),
    );
    let (status, _, _) = text(respond(&rig.service, &limits(), odd).await).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn respond_should_hand_the_method_and_the_path_to_the_service() {
    let rig = rig();
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request("GET", "/v1/rooms", Some(TOKEN), b""),
        )
        .await,
    )
    .await;
    assert_eq!(status, 405);
    let (status, _, _) = text(
        respond(
            &rig.service,
            &limits(),
            request("POST", "/elsewhere", Some(TOKEN), b""),
        )
        .await,
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn respond_should_not_echo_the_token_when_it_answers() {
    let rig = rig();
    let mut texts = Vec::new();
    for req in [
        create(Some(TOKEN)),
        create(Some("wrong-token-value")),
        create(None),
    ] {
        let (_, headers, body) = text(respond(&rig.service, &limits(), req).await).await;
        texts.push(format!("{headers:?}{body}"));
    }
    for t in texts {
        assert!(
            !t.contains(TOKEN) && !t.contains("wrong-token-value"),
            "{t}"
        );
    }
}

#[test]
fn limits_should_hold_the_documented_values_when_they_are_the_standard() {
    let limits = Limits::standard();
    assert_eq!(limits.max_body_bytes, 65536);
    assert_eq!(limits.head_timeout.as_secs(), 10);
    assert_eq!(limits.request_timeout.as_secs(), 30);
}

#[test]
fn tls_error_should_say_which_input_is_wrong_when_it_is_printed() {
    assert_eq!(
        TlsError::Certificate.to_string(),
        "the certificate chain is missing or not PEM"
    );
    assert_eq!(
        TlsError::Key.to_string(),
        "the private key is missing or not PEM"
    );
    assert_eq!(
        TlsError::Mismatch.to_string(),
        "the private key is not usable with the certificate"
    );
}
