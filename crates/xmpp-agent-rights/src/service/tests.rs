//! The rules of the service, through `Service::handle` with fakes.

use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::fakes::{FakeAffiliations, FakeAudit, FakeProvisioner, FakeVerifier};

const CONTROL: &str = "control@rooms.example.org";
const DOMAIN: &str = "chat.example.org";
const ADMIN: &str = "ops@chat.example.org";
const OWNER: &str = "boss@chat.example.org";
const MEMBER: &str = "mem@chat.example.org";
const SECRET: &str = "s3cr3t-token-value";

struct Rig {
    service: Service,
    provisioner: Arc<FakeProvisioner>,
    audit: Arc<FakeAudit>,
}

fn rig_with(affiliations: FakeAffiliations, provisioner: FakeProvisioner) -> Rig {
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
    );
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
    rig_with(affiliations(), FakeProvisioner::new("rooms.example.org"))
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

#[test]
fn service_should_create_a_room_when_the_caller_is_an_admin_or_an_owner() {
    for token in [SECRET, "owner-token"] {
        let rig = rig();
        let response = rig.service.handle(&create(token, "plans_2026"));
        assert_eq!(response.status, 200, "{token}");
        let body: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(
            body,
            json!({"room": "plans_2026@rooms.example.org", "created": true})
        );
        assert_eq!(rig.provisioner.calls(), ["create plans_2026"]);
    }
}

#[test]
fn service_should_answer_401_when_the_token_is_missing_malformed_or_unknown() {
    let cases = [
        None,
        Some("Basic abc".to_owned()),
        Some("Bearer".to_owned()),
        Some("Bearer ".to_owned()),
        Some("bearer s3cr3t-token-value".to_owned()),
        Some("Bearer s3cr3t-token-value extra".to_owned()),
        Some("Bearer nope".to_owned()),
    ];
    for authorization in cases {
        let rig = rig();
        let mut request = create(SECRET, "plans");
        request.authorization = authorization.clone();
        let response = rig.service.handle(&request);
        assert_eq!(response.status, 401, "{authorization:?}");
        assert!(rig.provisioner.calls().is_empty(), "{authorization:?}");
        assert_eq!(rig.audit.entries()[0].caller, None, "{authorization:?}");
    }
}

#[test]
fn service_should_answer_403_when_the_caller_is_not_an_admin_or_an_owner_of_the_control_room() {
    for token in ["member-token", "stranger-token"] {
        let rig = rig();
        let response = rig.service.handle(&create(token, "plans"));
        assert_eq!(response.status, 403, "{token}");
        assert!(rig.provisioner.calls().is_empty(), "{token}");
    }
}

#[test]
fn service_should_refuse_an_outcast_when_the_caller_is_banned_from_the_control_room() {
    let table = affiliations().with(CONTROL, ADMIN, RoomAffiliation::Outcast);
    let rig = rig_with(table, FakeProvisioner::new("rooms.example.org"));
    assert_eq!(rig.service.handle(&create(SECRET, "plans")).status, 403);
}

#[test]
fn service_should_answer_503_when_prosody_cannot_say_what_the_caller_is() {
    let rig = rig_with(
        affiliations().failing(),
        FakeProvisioner::new("rooms.example.org"),
    );
    let response = rig.service.handle(&create(SECRET, "plans"));
    assert_eq!(response.status, 503);
    assert!(rig.provisioner.calls().is_empty());
}

#[test]
fn service_should_ask_about_the_control_room_when_it_checks_the_caller() {
    // The caller is an admin of another room only.
    let table =
        FakeAffiliations::default().with("other@rooms.example.org", ADMIN, RoomAffiliation::Admin);
    let rig = rig_with(table, FakeProvisioner::new("rooms.example.org"));
    assert_eq!(rig.service.handle(&create(SECRET, "plans")).status, 403);
}

#[test]
fn service_should_answer_400_when_the_room_name_is_not_well_formed() {
    let long = "a".repeat(33);
    let cases = [
        "", &long, "Plans", "a-b", "a b", "org_ops", "plans\n", "\nplans", "pläns", "a/b",
    ];
    for name in cases {
        let rig = rig();
        let response = rig.service.handle(&create(SECRET, name));
        assert_eq!(response.status, 400, "{name:?}");
        assert!(rig.provisioner.calls().is_empty(), "{name:?}");
    }
}

#[test]
fn service_should_accept_the_longest_and_the_shortest_room_name() {
    for name in ["a".repeat(32), "0".to_owned(), "_".to_owned()] {
        let rig = rig();
        assert_eq!(
            rig.service.handle(&create(SECRET, &name)).status,
            200,
            "{name}"
        );
    }
}

#[test]
fn service_should_answer_400_when_the_body_is_not_the_expected_json() {
    let bodies = ["", "nope", "[]", "{}", r#"{"name":5}"#, r#"{"name":null}"#];
    for body in bodies {
        let rig = rig();
        let mut request = create(SECRET, "plans");
        request.body = body.to_owned();
        assert_eq!(rig.service.handle(&request).status, 400, "{body:?}");
        assert!(rig.provisioner.calls().is_empty(), "{body:?}");
    }
}

#[test]
fn service_should_assign_an_agent_account_when_the_caller_is_an_admin() {
    for jid in [
        "bot-planner@chat.example.org",
        "sbx-7f3a-12@chat.example.org",
    ] {
        let rig = rig();
        let response = rig.service.handle(&assign(SECRET, "plans", jid, "member"));
        assert_eq!(response.status, 200, "{jid}");
        assert_eq!(response.body, "{}");
        assert_eq!(
            rig.provisioner.calls(),
            [format!("assign plans {jid} Member")]
        );
    }
}

#[test]
fn service_should_remove_a_member_when_the_affiliation_is_none() {
    let rig = rig();
    let response = rig
        .service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "none"));
    assert_eq!(response.status, 200);
    assert_eq!(
        rig.provisioner.calls(),
        ["assign plans bot-a@chat.example.org None"]
    );
}

#[test]
fn service_should_refuse_a_jid_that_is_not_an_agent_account() {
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
        let response = rig.service.handle(&assign(SECRET, "plans", jid, "member"));
        assert_eq!(response.status, 400, "{jid:?}");
        assert!(rig.provisioner.calls().is_empty(), "{jid:?}");
    }
}

#[test]
fn service_should_accept_the_longest_agent_account_names() {
    let bot = format!("bot-{}@chat.example.org", "a".repeat(32));
    let sbx = format!("sbx-{}-123456789012@chat.example.org", "a".repeat(40));
    for jid in [bot, sbx] {
        let rig = rig();
        assert_eq!(
            rig.service
                .handle(&assign(SECRET, "plans", &jid, "member"))
                .status,
            200,
            "{jid}"
        );
    }
}

#[test]
fn service_should_refuse_an_affiliation_that_is_not_member_or_none() {
    for affiliation in ["admin", "owner", "outcast", "Member", "member\n", ""] {
        let rig = rig();
        let response = rig.service.handle(&assign(
            SECRET,
            "plans",
            "bot-a@chat.example.org",
            affiliation,
        ));
        assert_eq!(response.status, 400, "{affiliation:?}");
        assert!(rig.provisioner.calls().is_empty(), "{affiliation:?}");
    }
}

#[test]
fn service_should_refuse_a_room_in_the_path_when_it_is_not_well_formed() {
    for room in ["org_ops", "Plans", "plans%0a", "a\n"] {
        let rig = rig();
        let response =
            rig.service
                .handle(&assign(SECRET, room, "bot-a@chat.example.org", "member"));
        assert_eq!(response.status, 400, "{room:?}");
        assert!(rig.provisioner.calls().is_empty(), "{room:?}");
    }
}

#[test]
fn service_should_answer_403_before_it_validates_when_the_caller_is_not_allowed() {
    let rig = rig();
    let response = rig
        .service
        .handle(&assign("member-token", "Bad Room", "alice@x", "owner"));
    assert_eq!(response.status, 403);
}

#[test]
fn service_should_answer_502_with_a_fixed_text_when_the_provisioner_fails() {
    let rig = rig_with(
        affiliations(),
        FakeProvisioner::new("rooms.example.org").failing(),
    );
    let created = rig.service.handle(&create(SECRET, "plans"));
    let assigned = rig
        .service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "member"));
    assert_eq!((created.status, assigned.status), (502, 502));
    assert_eq!(error_text(&created), "the room operation failed");
    assert_eq!(error_text(&assigned), "the room operation failed");
}

#[test]
fn service_should_answer_404_or_405_when_the_route_does_not_exist() {
    let rig = rig();
    let mut wrong_method = create(SECRET, "plans");
    wrong_method.method = "GET".to_owned();
    assert_eq!(rig.service.handle(&wrong_method).status, 405);
    let mut wrong_path = create(SECRET, "plans");
    wrong_path.path = "/v1/other".to_owned();
    assert_eq!(rig.service.handle(&wrong_path).status, 404);
    let mut deeper = assign(SECRET, "plans", "bot-a@chat.example.org", "member");
    deeper.path = "/v1/rooms/plans/members/extra".to_owned();
    assert_eq!(rig.service.handle(&deeper).status, 404);
    assert!(rig.provisioner.calls().is_empty());
}

#[test]
fn service_should_log_every_call_when_it_is_allowed_or_refused() {
    let rig = rig();
    rig.service.handle(&create(SECRET, "plans"));
    rig.service.handle(&create("member-token", "plans"));
    rig.service.handle(&create(SECRET, "Bad"));
    rig.service
        .handle(&assign(SECRET, "plans", "bot-a@chat.example.org", "member"));
    let mut unknown = create(SECRET, "plans");
    unknown.path = "/nowhere".to_owned();
    rig.service.handle(&unknown);
    let entries: Vec<(Option<String>, &str, u16)> = rig
        .audit
        .entries()
        .into_iter()
        .map(|e| (e.caller, e.operation, e.status))
        .collect();
    assert_eq!(
        entries,
        [
            (Some(ADMIN.to_owned()), "room_create", 200),
            (Some(MEMBER.to_owned()), "room_create", 403),
            (Some(ADMIN.to_owned()), "room_create", 400),
            (Some(ADMIN.to_owned()), "room_assign", 200),
            (None, "unknown", 404),
        ]
    );
}

#[test]
fn service_should_keep_the_token_and_backend_text_out_of_logs_and_responses() {
    let rig = rig_with(
        affiliations(),
        FakeProvisioner::new("rooms.example.org").failing(),
    );
    let mut seen = Vec::new();
    for request in [
        create(SECRET, "plans"),
        create(SECRET, "Bad"),
        assign(SECRET, "plans", "bot-a@chat.example.org", "member"),
        post("/v1/rooms", Some("wrong-token-value"), json!({"name": "x"})),
    ] {
        seen.push(rig.service.handle(&request).body);
    }
    seen.push(format!("{:?}", rig.audit.entries()));
    for text in seen {
        assert!(!text.contains(SECRET), "{text}");
        assert!(!text.contains("wrong-token-value"), "{text}");
    }
}

#[test]
fn service_should_refuse_an_empty_or_spaced_token_when_the_verifier_would_accept_it() {
    for token in ["", "two words", "tab\there"] {
        let verifier = FakeVerifier::default().with(token, ADMIN);
        let provisioner = Arc::new(FakeProvisioner::new("rooms.example.org"));
        let service = Service::new(
            ServiceConfig {
                control_room: CONTROL.to_owned(),
                domain: DOMAIN.to_owned(),
            },
            Arc::new(verifier),
            Arc::new(affiliations()),
            provisioner.clone(),
            Arc::new(FakeAudit::default()),
        );
        let response = service.handle(&create(token, "plans"));
        assert_eq!(response.status, 401, "{token:?}");
        assert!(provisioner.calls().is_empty(), "{token:?}");
    }
}

#[test]
fn backend_error_should_say_that_a_backend_failed_when_it_is_printed() {
    assert_eq!(BackendError.to_string(), "a backend failed");
}
