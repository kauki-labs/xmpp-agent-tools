//! The room tools against the real rights service, over loopback HTTP, with fakes behind it.

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use xmpp_agent_rights::{
    FakeAffiliations, FakeAudit, FakeBackend, FakeVerifier, Limits, RoomAffiliation, Service,
    ServiceConfig, respond,
};
use xmpp_agent_rooms::client::HttpTransport;
use xmpp_agent_rooms::config::{Capabilities, Config, Env};
use xmpp_agent_rooms::errors::{RoomsError, ServiceError};
use xmpp_agent_rooms::tools::{Action, Rooms};

const TOKEN: &str = "tok-e2e-5b8d21f4a7";
const ADMIN: &str = "admin@chat.example.org";
const CONTROL_ROOM: &str = "org_control@muc.example.org";

/// The service on a loopback port, with its fakes kept for the assertions.
struct Stack {
    url: String,
    backend: Arc<FakeBackend>,
    audit: Arc<FakeAudit>,
    _runtime: tokio::runtime::Runtime,
}

impl Stack {
    fn start(backend: FakeBackend, affiliations: FakeAffiliations) -> Self {
        let backend = Arc::new(backend);
        let audit = Arc::new(FakeAudit::default());
        let service = Arc::new(
            Service::new(
                ServiceConfig {
                    control_room: CONTROL_ROOM.to_owned(),
                    domain: "chat.example.org".to_owned(),
                },
                Arc::new(FakeVerifier::default().with(TOKEN, ADMIN)),
                Arc::new(affiliations),
                backend.clone(),
                audit.clone(),
            )
            .expect("settings"),
        );
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("address"));
        runtime.spawn(async move {
            let limits = Arc::new(Limits::standard());
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let (service, limits) = (service.clone(), limits.clone());
                tokio::spawn(async move {
                    let handler = service_fn(move |request| {
                        let (service, limits) = (service.clone(), limits.clone());
                        async move { Ok::<_, Infallible>(respond(&service, &limits, request).await) }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), handler)
                        .await;
                });
            }
        });
        Self {
            url,
            backend,
            audit,
            _runtime: runtime,
        }
    }

    fn admin() -> Self {
        Self::start(
            FakeBackend::new("muc.example.org"),
            FakeAffiliations::default().with(CONTROL_ROOM, ADMIN, RoomAffiliation::Admin),
        )
    }

    fn rooms(&self, token: &str, capabilities: &str) -> Rooms<HttpTransport> {
        let env = Env {
            rights_url: Some(self.url.clone()),
            token: Some(token.to_owned()),
            capabilities: None,
        };
        let mut config = Config::load(&env, None).expect("config");
        config.timeout = Duration::from_secs(5);
        Rooms::new(
            HttpTransport::new(config),
            Capabilities::parse(capabilities),
        )
    }
}

fn create(name: &str) -> Action {
    Action::Create {
        name: name.to_owned(),
    }
}

fn assign(room: &str, jid: &str) -> Action {
    Action::Assign {
        room: room.to_owned(),
        jid: jid.to_owned(),
    }
}

fn unassign(room: &str, jid: &str) -> Action {
    Action::Unassign {
        room: room.to_owned(),
        jid: jid.to_owned(),
    }
}

#[test]
fn create_should_reach_the_backend_when_the_caller_is_an_admin() {
    let stack = Stack::admin();
    let line = stack
        .rooms(TOKEN, "rooms")
        .run(&create("lab"))
        .expect("created");
    assert_eq!(line, "created lab@muc.example.org");
    assert_eq!(stack.backend.calls(), ["create lab"]);
    let entries = stack.audit.entries();
    let last = entries.last().expect("an audit entry");
    assert_eq!(last.caller.as_deref(), Some(ADMIN));
    assert_eq!(last.status, Some(200));
}

#[test]
fn assign_and_unassign_should_reach_the_backend_when_the_account_is_an_agent() {
    let stack = Stack::admin();
    let rooms = stack.rooms(TOKEN, "rooms");
    let jid = "bot-a1@chat.example.org";
    assert_eq!(
        rooms.run(&assign("lab", jid)).expect("assigned"),
        format!("assigned {jid} in lab")
    );
    assert_eq!(
        rooms.run(&unassign("lab", jid)).expect("unassigned"),
        format!("unassigned {jid} in lab")
    );
    assert_eq!(
        stack.backend.calls(),
        [
            format!("assign lab {jid} Member"),
            format!("assign lab {jid} None")
        ]
    );
}

#[test]
fn actions_should_be_refused_and_touch_nothing_when_the_token_is_wrong() {
    let stack = Stack::admin();
    let rooms = stack.rooms("tok-forged-0000000000", "rooms");
    for action in [
        create("lab"),
        assign("lab", "bot-a1@chat.example.org"),
        unassign("lab", "bot-a1@chat.example.org"),
    ] {
        assert_eq!(
            rooms.run(&action),
            Err(RoomsError::Service(ServiceError::Unauthorized))
        );
    }
    assert!(stack.backend.calls().is_empty());
    assert!(
        stack
            .audit
            .entries()
            .iter()
            .all(|entry| entry.status == Some(401))
    );
}

#[test]
fn actions_should_be_forbidden_and_touch_nothing_when_the_caller_is_not_a_higher_entity() {
    let stack = Stack::start(
        FakeBackend::new("muc.example.org"),
        FakeAffiliations::default().with(CONTROL_ROOM, ADMIN, RoomAffiliation::Member),
    );
    assert_eq!(
        stack.rooms(TOKEN, "rooms").run(&create("lab")),
        Err(RoomsError::Service(ServiceError::Forbidden))
    );
    assert!(stack.backend.calls().is_empty());
}

#[test]
fn actions_should_not_call_the_service_when_the_rooms_capability_is_missing() {
    let stack = Stack::admin();
    let rooms = stack.rooms(TOKEN, "directory");
    assert_eq!(rooms.run(&create("lab")), Err(RoomsError::Disabled));
    assert!(stack.audit.entries().is_empty());
    assert!(stack.backend.calls().is_empty());
}

#[test]
fn assign_should_show_the_service_refusal_when_the_account_is_not_an_agent() {
    let stack = Stack::admin();
    let result = stack
        .rooms(TOKEN, "rooms")
        .run(&assign("lab", "alice@chat.example.org"));
    assert!(
        matches!(result, Err(RoomsError::Service(ServiceError::Invalid(_)))),
        "{result:?}"
    );
    assert!(stack.backend.calls().is_empty());
}

#[test]
fn create_should_fail_with_a_server_error_when_the_backend_fails() {
    let stack = Stack::start(
        FakeBackend::new("muc.example.org").failing(),
        FakeAffiliations::default().with(CONTROL_ROOM, ADMIN, RoomAffiliation::Owner),
    );
    let result = stack.rooms(TOKEN, "rooms").run(&create("lab"));
    assert!(
        matches!(result, Err(RoomsError::Service(ServiceError::Server(502)))),
        "{result:?}"
    );
}

#[test]
fn the_audit_log_should_not_hold_the_token() {
    let stack = Stack::admin();
    let _ = stack.rooms(TOKEN, "rooms").run(&create("lab"));
    let _ = stack
        .rooms("tok-forged-0000000000", "rooms")
        .run(&create("lab"));
    let text = format!("{:?}", stack.audit.entries());
    assert!(
        !text.contains(TOKEN) && !text.contains("tok-forged"),
        "{text}"
    );
}
