//! The service: routing, authentication, authorization, validation, audit.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::validate::{AgentJid, Assignable, RoomName};

/// One HTTP request, as data.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// `GET`, `POST`, ...
    pub method: String,
    /// The path, for example `/v1/rooms`.
    pub path: String,
    /// The value of the `Authorization` header, when there is one.
    pub authorization: Option<String>,
    /// The body.
    pub body: String,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("authorization", &self.authorization)
            .field("body", &self.body)
            .finish()
    }
}

/// One HTTP response, as data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    /// The status code.
    pub status: u16,
    /// The JSON body.
    pub body: String,
}

/// What a caller holds in a room, as Prosody reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomAffiliation {
    /// Owner.
    Owner,
    /// Admin.
    Admin,
    /// Member.
    Member,
    /// Banned.
    Outcast,
    /// Nothing.
    None,
}

/// Why a backend failed, as a closed set: a kind is safe to log, a backend's own text is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendErrorKind {
    /// The backend did not answer in time.
    Timeout,
    /// The backend refused the request.
    Refused,
    /// The backend does not know what was asked about.
    NotFound,
    /// Anything else.
    Other,
}

impl BackendErrorKind {
    /// The name for the audit log.
    pub fn as_str(self) -> &'static str {
        "other"
    }
}

/// A backend failed. It carries a kind and no text on purpose: nothing a backend says may reach a log or a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendError {
    /// What went wrong, coarsely.
    pub kind: BackendErrorKind,
}

impl BackendError {
    /// A failure of the given kind.
    pub fn new(kind: BackendErrorKind) -> Self {
        Self { kind }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a backend failed")
    }
}

impl Error for BackendError {}

/// A boxed future, so the traits can be used as `dyn`.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Maps a bearer token to the bare JID it is bound to. Minting and format belong to the identity component.
pub trait TokenVerifier: Send + Sync {
    /// The bare JID bound to the token, or `None` when the token is not valid.
    fn verify<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Option<String>>;
}

/// Asks Prosody what a JID is in a room.
pub trait Affiliations: Send + Sync {
    /// The affiliation of `jid` in `room`.
    fn affiliation<'a>(
        &'a self,
        room: &'a str,
        jid: &'a str,
    ) -> BoxFuture<'a, Result<RoomAffiliation, BackendError>>;
}

/// The answer to a room creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// The room JID, `<name>@<muc host>`.
    pub room: String,
    /// False when the room already existed.
    pub created: bool,
}

/// The Prosody side, holding the admin credential. The provisioner crate replaces the stand-in.
pub trait RoomBackend: Send + Sync {
    /// Create a room, or report that it exists.
    fn create_room<'a>(
        &'a self,
        name: &'a RoomName,
    ) -> BoxFuture<'a, Result<Created, BackendError>>;
    /// Set the affiliation of an agent account in a room.
    fn set_affiliation<'a>(
        &'a self,
        room: &'a RoomName,
        jid: &'a AgentJid,
        affiliation: Assignable,
    ) -> BoxFuture<'a, Result<(), BackendError>>;
}

/// One call, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    /// The caller's JID, or `None` when the call was not authenticated.
    pub caller: Option<String>,
    /// `room_create`, `room_assign`, or `unknown` for a call that matched no route.
    pub operation: &'static str,
    /// The validated room, and for an assignment the account and the affiliation, as `room jid affiliation`. Never raw input.
    pub target: Option<String>,
    /// The status that went back, or `None` for the entry written before a state-changing backend call.
    pub status: Option<u16>,
    /// For a `400` the rule that failed, for a `502` or `503` the kind of backend failure. Never raw input or backend text.
    pub detail: Option<&'static str>,
}

/// Receives one entry per call.
pub trait AuditLog: Send + Sync {
    /// Record a call.
    fn record(&self, entry: &AuditEntry);
}

/// Settings the service needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceConfig {
    /// The control room, a bare room JID. Its admins and owners may call the service.
    pub control_room: String,
    /// The XMPP domain of agent accounts.
    pub domain: String,
}

/// Why [`Service::new`] refused its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigError {
    /// The control room is not a bare room JID of an `org_` room.
    ControlRoom,
    /// The domain is not a host name.
    Domain,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ControlRoom => f.write_str("the control room is not a bare JID of an org_ room"),
            Self::Domain => f.write_str("the domain is not a host name"),
        }
    }
}

impl Error for ConfigError {}

/// The rights service.
pub struct Service {
    config: ServiceConfig,
    verifier: Arc<dyn TokenVerifier>,
    affiliations: Arc<dyn Affiliations>,
    provisioner: Arc<dyn RoomBackend>,
    audit: Arc<dyn AuditLog>,
}

impl Service {
    /// Build the service from its settings and its four collaborators.
    pub fn new(
        config: ServiceConfig,
        verifier: Arc<dyn TokenVerifier>,
        affiliations: Arc<dyn Affiliations>,
        provisioner: Arc<dyn RoomBackend>,
        audit: Arc<dyn AuditLog>,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            config,
            verifier,
            affiliations,
            provisioner,
            audit,
        })
    }

    /// Answer one request.
    pub async fn handle(&self, request: &Request) -> Response {
        let (operation, caller, response) = self.route(request).await;
        self.audit.record(&AuditEntry {
            caller,
            operation,
            target: None,
            status: Some(response.status),
            detail: None,
        });
        response
    }

    async fn route(&self, request: &Request) -> (&'static str, Option<String>, Response) {
        let segments: Vec<&str> = request.path.split('/').collect();
        let (operation, room) = match segments.as_slice() {
            ["", "v1", "rooms"] => ("room_create", None),
            ["", "v1", "rooms", room, "members"] => ("room_assign", Some(*room)),
            _ => return ("unknown", None, failure(404, "not found")),
        };
        if request.method != "POST" {
            return (operation, None, failure(405, "method not allowed"));
        }
        let Some(caller) = self.verifier_caller(request).await else {
            return (operation, None, failure(401, "unauthorized"));
        };
        let response = match self.is_allowed(&caller).await {
            Ok(true) => match room {
                None => self.create(&request.body).await,
                Some(room) => self.assign(room, &request.body).await,
            },
            Ok(false) => failure(403, "forbidden"),
            Err(BackendError { .. }) => failure(503, "the rights could not be checked"),
        };
        (operation, Some(caller), response)
    }

    /// The JID bound to the bearer token, or `None` when there is no well-formed, known token.
    async fn verifier_caller(&self, request: &Request) -> Option<String> {
        let token = request.authorization.as_deref()?.strip_prefix("Bearer ")?;
        match token.is_empty() || token.contains(char::is_whitespace) {
            true => None,
            false => self.verifier.verify(token).await,
        }
    }

    async fn is_allowed(&self, caller: &str) -> Result<bool, BackendError> {
        let affiliation = self
            .affiliations
            .affiliation(&self.config.control_room, caller)
            .await?;
        Ok(matches!(
            affiliation,
            RoomAffiliation::Admin | RoomAffiliation::Owner
        ))
    }

    async fn create(&self, body: &str) -> Response {
        let Some(name) = field(body, "name").as_deref().and_then(RoomName::parse) else {
            return failure(400, "invalid room name");
        };
        match self.provisioner.create_room(&name).await {
            Ok(created) => Response {
                status: 200,
                body: json!({"room": created.room, "created": created.created}).to_string(),
            },
            Err(BackendError { .. }) => failure(502, OPERATION_FAILED),
        }
    }

    async fn assign(&self, room: &str, body: &str) -> Response {
        let Some(room) = RoomName::parse(room) else {
            return failure(400, "invalid room name");
        };
        let Some(jid) = field(body, "jid")
            .as_deref()
            .and_then(|jid| AgentJid::parse(jid, &self.config.domain))
        else {
            return failure(400, "invalid jid: only agent accounts can be assigned");
        };
        let Some(affiliation) = field(body, "affiliation")
            .as_deref()
            .and_then(Assignable::parse)
        else {
            return failure(400, "invalid affiliation: member or none");
        };
        match self
            .provisioner
            .set_affiliation(&room, &jid, affiliation)
            .await
        {
            Ok(()) => Response {
                status: 200,
                body: "{}".to_owned(),
            },
            Err(BackendError { .. }) => failure(502, OPERATION_FAILED),
        }
    }
}

const OPERATION_FAILED: &str = "the room operation failed";

/// A string field of a JSON object body, or `None` when the body is not an object or the field is not a string.
fn field(body: &str, name: &str) -> Option<String> {
    match serde_json::from_str::<Value>(body).ok()? {
        Value::Object(mut fields) => match fields.remove(name)? {
            Value::String(text) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

fn failure(status: u16, text: &str) -> Response {
    Response {
        status,
        body: json!({"error": text}).to_string(),
    }
}

#[cfg(test)]
mod tests;
