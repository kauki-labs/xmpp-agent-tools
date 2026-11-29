//! The rules of the service, through `Service::handle` with fakes.

use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::fakes::{FakeAffiliations, FakeAudit, FakeBackend, FakeVerifier};

const CONTROL: &str = "org_control@rooms.example.org";
const DOMAIN: &str = "chat.example.org";
const ADMIN: &str = "ops@chat.example.org";
const OWNER: &str = "boss@chat.example.org";
const MEMBER: &str = "mem@chat.example.org";
const SECRET: &str = "s3cr3t-token-value";

struct Rig {
    service: Service,
    provisioner: Arc<FakeBackend>,
    audit: Arc<FakeAudit>,
}

fn rig_with(affiliations: FakeAffiliations, provisioner: FakeBackend) -> Rig {
    let verifier = FakeVerifier::default()
        .with(SECRET, ADMIN)
        .with("owner-token", OWNER)
        .with("member-token", MEMBER)
        .with("stranger-token", "who@chat.example.org");
    let provisioner = Arc::new(provisioner);
    let audit = Arc::new(FakeAudit::default());
    let service = Service::new(
        ServiceConfig {
            control_room: CONTROL.to_owned(),
            domain: DOMAIN.to_owned(),
        },
        Arc::new(verifier),
        Arc::new(affiliations),
        provisioner.clone(),
        audit.clone(),
    )
    .unwrap();
    Rig {
        service,
        provisioner,
        audit,
    }
}

fn affiliations() -> FakeAffiliations {
    FakeAffiliations::default()
        .with(CONTROL, ADMIN, RoomAffiliation::Admin)
        .with(CONTROL, OWNER, RoomAffiliation::Owner)
        .with(CONTROL, MEMBER, RoomAffiliation::Member)
}

fn rig() -> Rig {
    rig_with(affiliations(), FakeBackend::new("rooms.example.org"))
}

fn post(path: &str, token: Option<&str>, body: Value) -> Request {
    Request {
        method: "POST".to_owned(),
        path: path.to_owned(),
        authorization: token.map(|t| format!("Bearer {t}")),
        body: body.to_string(),
    }
}

fn create(token: &str, name: &str) -> Request {
    post("/v1/rooms", Some(token), json!({"name": name}))
}

fn assign(token: &str, room: &str, jid: &str, affiliation: &str) -> Request {
    post(
        &format!("/v1/rooms/{room}/members"),
        Some(token),
        json!({"jid": jid, "affiliation": affiliation}),
    )
}

fn error_text(response: &Response) -> String {
    let body: Value = serde_json::from_str(&response.body).unwrap();
    body["error"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn service_should_create_a_room_when_the_caller_is_an_admin_or_an_owner() {
    for token in [SECRET, "owner-token"] {
        let rig = rig();
        let response = rig.service.handle(&create(token, "plans_2026")).await;
        assert_eq!(response.status, 200, "{token}");
        let body: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(
            body,
            json!({"room": "plans_2026@rooms.example.org", "created": true})
        );
        assert_eq!(rig.provisioner.calls(), ["create plans_2026"]);
    }
}

#[tokio::test]
async fn service_should_answer_401_when_the_token_is_missing_malformed_or_unknown() {
    let cases = [
        None,
        Some("Basic abc".to_owned()),
        Some("Bearer".to_owned()),
        Some("Bearer ".to_owned()),
        Some("Token s3cr3t-token-value".to_owned()),
        Some("Bearer s3cr3t-token-value extra".to_owned()),
        Some("Bearer nope".to_owned()),
    ];
    for authorization in cases {
        let rig = rig();
        let mut request = create(SECRET, "plans");
        request.authorization = authorization.clone();
        let response = rig.service.handle(&request).await;
        assert_eq!(response.status, 401, "{authorization:?}");
        assert!(rig.provisioner.calls().is_empty(), "{authorization:?}");
        assert_eq!(rig.audit.entries()[0].caller, None, "{authorization:?}");
    }
}

#[tokio::test]
async fn service_should_answer_403_when_the_caller_is_not_an_admin_or_an_owner_of_the_control_room()
{
    for token in ["member-token", "stranger-token"] {
        let rig = rig();
        let response = rig.service.handle(&create(token, "plans")).await;
        assert_eq!(response.status, 403, "{token}");
        assert!(rig.provisioner.calls().is_empty(), "{token}");
    }
}

#[tokio::test]
async fn service_should_refuse_an_outcast_when_the_caller_is_banned_from_the_control_room() {
    let table = affiliations().with(CONTROL, ADMIN, RoomAffiliation::Outcast);
    let rig = rig_with(table, FakeBackend::new("rooms.example.org"));
    assert_eq!(
        rig.service.handle(&create(SECRET, "plans")).await.status,
        403
    );
}

#[tokio::test]
async fn service_should_answer_503_when_prosody_cannot_say_what_the_caller_is() {
    let rig = rig_with(
        affiliations().failing(),
        FakeBackend::new("rooms.example.org"),
    );
    let response = rig.service.handle(&create(SECRET, "plans")).await;
    assert_eq!(response.status, 503);
    assert!(rig.provisioner.calls().is_empty());
}

#[tokio::test]
async fn service_should_ask_about_the_control_room_when_it_checks_the_caller() {
    // The caller is an admin of another room only.
    let table =
        FakeAffiliations::default().with("other@rooms.example.org", ADMIN, RoomAffiliation::Admin);
    let rig = rig_with(table, FakeBackend::new("rooms.example.org"));
    assert_eq!(
        rig.service.handle(&create(SECRET, "plans")).await.status,
        403
    );
}

#[tokio::test]
async fn service_should_answer_400_when_the_room_name_is_not_well_formed() {
    let long = "a".repeat(33);
    let cases = [
        "", &long, "Plans", "a-b", "a b", "org_ops", "plans\n", "\nplans", "pläns", "a/b", "_",
        "_x",
    ];
    for name in cases {
        let rig = rig();
        let response = rig.service.handle(&create(SECRET, name)).await;
        assert_eq!(response.status, 400, "{name:?}");
        assert!(rig.provisioner.calls().is_empty(), "{name:?}");
    }
}

#[tokio::test]
async fn service_should_accept_the_longest_and_the_shortest_room_name() {
    for name in [
        "a".repeat(32),
        "0".to_owned(),
        "a_".to_owned(),
        "9_".to_owned(),
    ] {
        let rig = rig();
        assert_eq!(
            rig.service.handle(&create(SECRET, &name)).await.status,
            200,
            "{name}"
        );
    }
}

#[tokio::test]
async fn service_should_answer_400_when_the_body_is_not_the_expected_json() {
    let bodies = ["", "nope", "[]", "{}", r#"{"name":5}"#, r#"{"name":null}"#];
    for body in bodies {
        let rig = rig();
        let mut request = create(SECRET, "plans");
        request.body = body.to_owned();
        assert_eq!(rig.service.handle(&request).await.status, 400, "{body:?}");
        assert!(rig.provisioner.calls().is_empty(), "{body:?}");
    }
}

#[tokio::test]
async fn service_should_assign_an_agent_account_when_the_caller_is_an_admin() {
    for jid in [
        "bot-planner@chat.example.org",
        "sbx-7f3a-12@chat.example.org",
    ] {
        let rig = rig();
        let response = rig
            .service
            .handle(&assign(SECRET, "plans", jid, "member"))
            .await;
        assert_eq!(response.status, 200, "{jid}");
        assert_eq!(response.body, "{}");
        assert_eq!(
            rig.provisioner.calls(),
            [format!("assign plans {jid} Member")]
        );
    }
}

#[tokio::test]
async fn service_should_remove_a_member_when_the_affiliation_is_none() {
    let rig = rig();
    let response = rig
        .service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "none"))
        .await;
    assert_eq!(response.status, 200);
    assert_eq!(
        rig.provisioner.calls(),
        ["assign plans bot-a@chat.example.org None"]
    );
}

#[tokio::test]
async fn service_should_refuse_a_jid_that_is_not_an_agent_account() {
    let long_bot = format!("bot-{}@chat.example.org", "a".repeat(33));
    let long_sbx = format!("sbx-{}-1@chat.example.org", "a".repeat(41));
    let cases = [
        "alice@chat.example.org",
        "bot-@chat.example.org",
        "bot-A@chat.example.org",
        "bot-a_b@chat.example.org",
        "sbx-a@chat.example.org",
        "sbx-a-@chat.example.org",
        "sbx-a-1234567890123@chat.example.org",
        "bot-a@other.example.org",
        "bot-a@chat.example.org/res",
        "bot-a@chat.example.org\n",
        "bot-a\n@chat.example.org",
        "\nbot-a@chat.example.org",
        "bot-a@@chat.example.org",
        "bot-a",
        "",
        &long_bot,
        &long_sbx,
    ];
    for jid in cases {
        let rig = rig();
        let response = rig
            .service
            .handle(&assign(SECRET, "plans", jid, "member"))
            .await;
        assert_eq!(response.status, 400, "{jid:?}");
        assert!(rig.provisioner.calls().is_empty(), "{jid:?}");
    }
}

#[tokio::test]
async fn service_should_accept_the_longest_agent_account_names() {
    let bot = format!("bot-{}@chat.example.org", "a".repeat(32));
    let sbx = format!("sbx-{}-123456789012@chat.example.org", "a".repeat(40));
    for jid in [bot, sbx] {
        let rig = rig();
        assert_eq!(
            rig.service
                .handle(&assign(SECRET, "plans", &jid, "member"))
                .await
                .status,
            200,
            "{jid}"
        );
    }
}

#[tokio::test]
async fn service_should_refuse_an_affiliation_that_is_not_member_or_none() {
    for affiliation in ["admin", "owner", "outcast", "Member", "member\n", ""] {
        let rig = rig();
        let response = rig
            .service
            .handle(&assign(
                SECRET,
                "plans",
                "bot-a@chat.example.org",
                affiliation,
            ))
            .await;
        assert_eq!(response.status, 400, "{affiliation:?}");
        assert!(rig.provisioner.calls().is_empty(), "{affiliation:?}");
    }
}

#[tokio::test]
async fn service_should_refuse_a_room_in_the_path_when_it_is_not_well_formed() {
    for room in ["org_ops", "Plans", "plans%0a", "a\n"] {
        let rig = rig();
        let response = rig
            .service
            .handle(&assign(SECRET, room, "bot-a@chat.example.org", "member"))
            .await;
        assert_eq!(response.status, 400, "{room:?}");
        assert!(rig.provisioner.calls().is_empty(), "{room:?}");
    }
}

#[tokio::test]
async fn service_should_answer_403_before_it_validates_when_the_caller_is_not_allowed() {
    let rig = rig();
    let response = rig
        .service
        .handle(&assign("member-token", "Bad Room", "alice@x", "owner"))
        .await;
    assert_eq!(response.status, 403);
}

#[tokio::test]
async fn service_should_answer_502_with_a_fixed_text_when_the_provisioner_fails() {
    let rig = rig_with(
        affiliations(),
        FakeBackend::new("rooms.example.org").failing(),
    );
    let created = rig.service.handle(&create(SECRET, "plans")).await;
    let assigned = rig
        .service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "member"))
        .await;
    assert_eq!((created.status, assigned.status), (502, 502));
    assert_eq!(error_text(&created), "the room operation failed");
    assert_eq!(error_text(&assigned), "the room operation failed");
}

#[tokio::test]
async fn service_should_answer_404_or_405_when_the_route_does_not_exist() {
    let rig = rig();
    let mut wrong_method = create(SECRET, "plans");
    wrong_method.method = "GET".to_owned();
    assert_eq!(rig.service.handle(&wrong_method).await.status, 405);
    let mut wrong_path = create(SECRET, "plans");
    wrong_path.path = "/v1/other".to_owned();
    assert_eq!(rig.service.handle(&wrong_path).await.status, 404);
    let mut deeper = assign(SECRET, "plans", "bot-a@chat.example.org", "member");
    deeper.path = "/v1/rooms/plans/members/extra".to_owned();
    assert_eq!(rig.service.handle(&deeper).await.status, 404);
    assert!(rig.provisioner.calls().is_empty());
}

type Row = (
    Option<String>,
    &'static str,
    Option<String>,
    Option<u16>,
    Option<&'static str>,
);

fn rows(audit: &FakeAudit) -> Vec<Row> {
    audit
        .entries()
        .into_iter()
        .map(|e| (e.caller, e.operation, e.target, e.status, e.detail))
        .collect()
}

fn row(
    caller: Option<&str>,
    operation: &'static str,
    target: Option<&str>,
    status: Option<u16>,
    detail: Option<&'static str>,
) -> Row {
    (
        caller.map(str::to_owned),
        operation,
        target.map(str::to_owned),
        status,
        detail,
    )
}

#[tokio::test]
async fn service_should_log_every_call_when_it_is_allowed_or_refused() {
    let rig = rig();
    rig.service.handle(&create(SECRET, "plans")).await;
    rig.service.handle(&create("member-token", "plans")).await;
    rig.service.handle(&create(SECRET, "Bad")).await;
    rig.service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "member"))
        .await;
    let mut unknown = create(SECRET, "plans");
    unknown.path = "/nowhere".to_owned();
    rig.service.handle(&unknown).await;
    let target = "plans bot-a@chat.example.org member";
    assert_eq!(
        rows(&rig.audit),
        [
            row(Some(ADMIN), "room_create", Some("plans"), None, None),
            row(Some(ADMIN), "room_create", Some("plans"), Some(200), None),
            row(Some(MEMBER), "room_create", None, Some(403), None),
            row(
                Some(ADMIN),
                "room_create",
                None,
                Some(400),
                Some("room_name")
            ),
            row(Some(ADMIN), "room_assign", Some(target), None, None),
            row(Some(ADMIN), "room_assign", Some(target), Some(200), None),
            row(None, "unknown", None, Some(404), None),
        ]
    );
}

#[tokio::test]
async fn service_should_log_the_rule_that_failed_when_the_input_is_invalid() {
    let rig = rig();
    rig.service
        .handle(&assign(SECRET, "plans", "alice@chat.example.org", "member"))
        .await;
    rig.service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "admin"))
        .await;
    rig.service
        .handle(&assign(SECRET, "Bad", "bot-a@chat.example.org", "member"))
        .await;
    let details: Vec<_> = rows(&rig.audit).into_iter().map(|r| (r.3, r.4)).collect();
    assert_eq!(
        details,
        [
            (Some(400), Some("jid")),
            (Some(400), Some("affiliation")),
            (Some(400), Some("room_name")),
        ]
    );
}

#[tokio::test]
async fn service_should_keep_raw_input_out_of_the_audit_log_when_it_is_invalid() {
    let rig = rig();
    rig.service
        .handle(&create(SECRET, "x\nINFO forged entry"))
        .await;
    rig.service
        .handle(&assign(
            SECRET,
            "plans",
            "bot-a\nINFO forged@chat.example.org",
            "member",
        ))
        .await;
    let text = format!("{:?}", rig.audit.entries());
    assert!(!text.contains("forged"), "{text}");
}

#[tokio::test]
async fn service_should_write_the_attempt_before_the_backend_call_when_it_changes_state() {
    let rig = rig_with(
        affiliations(),
        FakeBackend::new("rooms.example.org").failing_with(BackendErrorKind::Timeout),
    );
    rig.service.handle(&create(SECRET, "plans")).await;
    assert_eq!(
        rows(&rig.audit),
        [
            row(Some(ADMIN), "room_create", Some("plans"), None, None),
            row(
                Some(ADMIN),
                "room_create",
                Some("plans"),
                Some(502),
                Some("timeout")
            ),
        ]
    );
}

#[tokio::test]
async fn service_should_log_the_kind_of_a_failure_when_prosody_cannot_say_what_the_caller_is() {
    let rig = rig_with(
        affiliations().failing_with(BackendErrorKind::Refused),
        FakeBackend::new("rooms.example.org"),
    );
    rig.service.handle(&create(SECRET, "plans")).await;
    assert_eq!(
        rows(&rig.audit),
        [row(
            Some(ADMIN),
            "room_create",
            None,
            Some(503),
            Some("refused")
        )]
    );
}

#[test]
fn backend_error_kind_should_have_a_name_for_each_kind_when_it_is_logged() {
    let names: Vec<_> = [
        BackendErrorKind::Timeout,
        BackendErrorKind::Refused,
        BackendErrorKind::NotFound,
        BackendErrorKind::Other,
    ]
    .map(BackendErrorKind::as_str)
    .to_vec();
    assert_eq!(names, ["timeout", "refused", "not_found", "other"]);
}

#[test]
fn request_should_not_show_the_token_when_it_is_printed_with_debug() {
    let request = create(SECRET, "plans");
    let text = format!("{request:?}");
    assert!(!text.contains(SECRET), "{text}");
    assert!(text.contains("/v1/rooms"), "{text}");
}

#[tokio::test]
async fn service_should_accept_the_bearer_scheme_in_any_case() {
    for scheme in ["Bearer", "bearer", "BEARER", "bEaReR"] {
        let rig = rig();
        let mut request = create(SECRET, "plans");
        request.authorization = Some(format!("{scheme} {SECRET}"));
        assert_eq!(rig.service.handle(&request).await.status, 200, "{scheme}");
    }
}

fn service_with(control_room: &str, domain: &str) -> Result<Service, ConfigError> {
    Service::new(
        ServiceConfig {
            control_room: control_room.to_owned(),
            domain: domain.to_owned(),
        },
        Arc::new(FakeVerifier::default()),
        Arc::new(FakeAffiliations::default()),
        Arc::new(FakeBackend::new("rooms.example.org")),
        Arc::new(FakeAudit::default()),
    )
}

#[test]
fn service_should_refuse_its_settings_when_the_control_room_is_not_a_bare_org_room() {
    let cases = [
        "",
        "org_control",
        "@rooms.example.org",
        "org_control@",
        "control@rooms.example.org",
        "org_control@rooms.example.org/nick",
        "org_control@rooms@example.org",
        "org_control @rooms.example.org",
        "org_control@rooms.example.org\n",
        "ORG_control@rooms.example.org",
    ];
    for room in cases {
        assert_eq!(
            service_with(room, DOMAIN).err(),
            Some(ConfigError::ControlRoom),
            "{room:?}"
        );
    }
}

#[test]
fn service_should_refuse_its_settings_when_the_domain_is_not_a_host_name() {
    for domain in [
        "",
        ".",
        "a..b",
        "-a.example",
        "a-.example",
        "a b",
        "a/b",
        "a@b",
        "chat.example.org\n",
        "Chat.Example",
    ] {
        assert_eq!(
            service_with(CONTROL, domain).err(),
            Some(ConfigError::Domain),
            "{domain:?}"
        );
    }
}

#[test]
fn service_should_accept_its_settings_when_they_are_well_formed() {
    for (room, domain) in [
        (CONTROL, DOMAIN),
        ("org_a@r.example", "localhost"),
        ("org_a1_b@r1.example", "x-y.example.org"),
    ] {
        assert!(service_with(room, domain).is_ok(), "{room} {domain}");
    }
}

#[tokio::test]
async fn service_should_keep_the_token_and_backend_text_out_of_logs_and_responses() {
    let rig = rig_with(
        affiliations(),
        FakeBackend::new("rooms.example.org").failing(),
    );
    let mut seen = Vec::new();
    for request in [
        create(SECRET, "plans"),
        create(SECRET, "Bad"),
        assign(SECRET, "plans", "bot-a@chat.example.org", "member"),
        post("/v1/rooms", Some("wrong-token-value"), json!({"name": "x"})),
    ] {
        seen.push(rig.service.handle(&request).await.body);
    }
    seen.push(format!("{:?}", rig.audit.entries()));
    for text in seen {
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("wrong-token-value"), "{text}");
    }
}

#[tokio::test]
async fn service_should_refuse_an_empty_or_spaced_token_when_the_verifier_would_accept_it() {
    for token in ["", "two words", "tab\there"] {
        let verifier = FakeVerifier::default().with(token, ADMIN);
        let provisioner = Arc::new(FakeBackend::new("rooms.example.org"));
        let service = Service::new(
            ServiceConfig {
                control_room: CONTROL.to_owned(),
                domain: DOMAIN.to_owned(),
            },
            Arc::new(verifier),
            Arc::new(affiliations()),
            provisioner.clone(),
            Arc::new(FakeAudit::default()),
        )
        .unwrap();
        let response = service.handle(&create(token, "plans")).await;
        assert_eq!(response.status, 401, "{token:?}");
        assert!(provisioner.calls().is_empty(), "{token:?}");
    }
}

#[tokio::test]
async fn backend_error_should_say_that_a_backend_failed_when_it_is_printed() {
    assert_eq!(
        BackendError::new(BackendErrorKind::Other).to_string(),
        "a backend failed"
    );
}

#[test]
fn config_error_should_say_which_setting_is_wrong_when_it_is_printed() {
    assert_eq!(
        ConfigError::ControlRoom.to_string(),
        "the control room is not a bare JID of an org_ room"
    );
    assert_eq!(
        ConfigError::Domain.to_string(),
        "the domain is not a host name"
    );
}

#[tokio::test]
async fn service_should_answer_401_first_when_a_path_under_v1_has_no_valid_token() {
    let cases = [
        ("GET", "/v1/rooms"),
        ("POST", "/v1/nope"),
        ("POST", "/v1/rooms/plans/members/extra"),
        ("DELETE", "/v1/"),
        ("POST", "/v1/rooms/"),
    ];
    for (method, path) in cases {
        let rig = rig();
        let request = Request {
            method: method.to_owned(),
            path: path.to_owned(),
            authorization: None,
            body: String::new(),
        };
        let response = rig.service.handle(&request).await;
        assert_eq!(response.status, 401, "{method} {path}");
        assert!(response.www_authenticate, "{method} {path}");
    }
}

#[tokio::test]
async fn service_should_answer_404_when_the_path_is_outside_v1() {
    for path in ["/", "/health", "/v2/rooms", "/v1", "/v1x/rooms", "/rooms"] {
        let rig = rig();
        let mut request = create(SECRET, "plans");
        request.path = path.to_owned();
        let response = rig.service.handle(&request).await;
        assert_eq!(response.status, 404, "{path}");
        assert!(!response.www_authenticate, "{path}");
    }
}

#[tokio::test]
async fn service_should_answer_403_before_404_when_a_stranger_asks_for_a_route_that_does_not_exist()
{
    let rig = rig();
    let mut request = create("member-token", "plans");
    request.path = "/v1/nope".to_owned();
    assert_eq!(rig.service.handle(&request).await.status, 403);
    let mut request = create("member-token", "plans");
    request.method = "GET".to_owned();
    assert_eq!(rig.service.handle(&request).await.status, 403);
}

#[tokio::test]
async fn service_should_mark_only_a_401_with_www_authenticate() {
    let rig = rig();
    let unauthorized = rig.service.handle(&create("nope", "plans")).await;
    let forbidden = rig.service.handle(&create("member-token", "plans")).await;
    let invalid = rig.service.handle(&create(SECRET, "Bad")).await;
    let allowed = rig.service.handle(&create(SECRET, "plans")).await;
    let marks = [&unauthorized, &forbidden, &invalid, &allowed].map(|r| r.www_authenticate);
    assert_eq!(marks, [true, false, false, false]);
}
