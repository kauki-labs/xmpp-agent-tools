//! The service: routing, authentication, authorization, validation, audit.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::validate::{AgentJid, Assignable, RoomName, is_host};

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
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "<redacted>"),
            )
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
    /// Whether the response carries `WWW-Authenticate: Bearer`, as every `401` must.
    pub www_authenticate: bool,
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
        match self {
            Self::Timeout => "timeout",
            Self::Refused => "refused",
            Self::NotFound => "not_found",
            Self::Other => "other",
        }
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
        let control_room_ok = match config.control_room.split_once('@') {
            Some((local, host)) => {
                local.starts_with("org_")
                    && local.len() <= 32
                    && local
                        .bytes()
                        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
                    && is_host(host)
            }
            None => false,
        };
        match (control_room_ok, is_host(&config.domain)) {
            (false, _) => return Err(ConfigError::ControlRoom),
            (true, false) => return Err(ConfigError::Domain),
            (true, true) => {}
        }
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
        let (operation, caller, done) = self.route(request).await;
        self.audit.record(&AuditEntry {
            caller,
            operation,
            target: done.target,
            status: Some(done.response.status),
            detail: done.detail,
        });
        done.response
    }

    async fn route(&self, request: &Request) -> (&'static str, Option<String>, Done) {
        if !request.path.starts_with("/v1/") {
            return ("unknown", None, Done::refused(404, "not found"));
        }
        // Under /v1/ the token comes first for every path, so no route can be probed without one.
        let segments: Vec<&str> = request.path.split('/').collect();
        let route = match segments.as_slice() {
            ["", "v1", "rooms"] => Some(("room_create", None)),
            ["", "v1", "rooms", room, "members"] => Some(("room_assign", Some(*room))),
            _ => None,
        };
        let operation = route.map_or("unknown", |(operation, _)| operation);
        let Some(caller) = self.verifier_caller(request).await else {
            return (operation, None, Done::unauthorized());
        };
        let done = match self.is_allowed(&caller).await {
            Ok(true) => match route {
                None => Done::refused(404, "not found"),
                Some(_) if request.method != "POST" => Done::refused(405, "method not allowed"),
                Some((operation, None)) => self.create(operation, &caller, &request.body).await,
                Some((operation, Some(room))) => {
                    self.assign(operation, &caller, room, &request.body).await
                }
            },
            Ok(false) => Done::refused(403, "forbidden"),
            Err(error) => Done {
                detail: Some(error.kind.as_str()),
                ..Done::refused(503, "the rights could not be checked")
            },
        };
        (operation, Some(caller), done)
    }

    /// The JID bound to the bearer token, or `None` when there is no well-formed, known token.
    async fn verifier_caller(&self, request: &Request) -> Option<String> {
        let (scheme, token) = request.authorization.as_deref()?.split_once(' ')?;
        match scheme.eq_ignore_ascii_case("bearer")
            && !token.is_empty()
            && !token.contains(char::is_whitespace)
        {
            true => self.verifier.verify(token).await,
            false => None,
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

    /// Write the entry that says a state-changing call is about to happen, so a crash after it leaves a trace.
    fn attempt(&self, operation: &'static str, caller: &str, target: &str) {
        self.audit.record(&AuditEntry {
            caller: Some(caller.to_owned()),
            operation,
            target: Some(target.to_owned()),
            status: None,
            detail: None,
        });
    }

    async fn create(&self, operation: &'static str, caller: &str, body: &str) -> Done {
        let Some(name) = field(body, "name").as_deref().and_then(RoomName::parse) else {
            return Done::invalid("room_name", "invalid room name");
        };
        let target = name.as_str().to_owned();
        self.attempt(operation, caller, &target);
        match self.provisioner.create_room(&name).await {
            Ok(created) => Done {
                target: Some(target),
                ..Done::ok(json!({"room": created.room, "created": created.created}).to_string())
            },
            Err(error) => Done::backend_failed(target, error),
        }
    }

    async fn assign(&self, operation: &'static str, caller: &str, room: &str, body: &str) -> Done {
        let Some(room) = RoomName::parse(room) else {
            return Done::invalid("room_name", "invalid room name");
        };
        let Some(jid) = field(body, "jid")
            .as_deref()
            .and_then(|jid| AgentJid::parse(jid, &self.config.domain))
        else {
            return Done::invalid("jid", "invalid jid: only agent accounts can be assigned");
        };
        let Some(affiliation) = field(body, "affiliation")
            .as_deref()
            .and_then(Assignable::parse)
        else {
            return Done::invalid("affiliation", "invalid affiliation: member or none");
        };
        let target = format!(
            "{} {} {}",
            room.as_str(),
            jid.as_str(),
            affiliation.as_str()
        );
        self.attempt(operation, caller, &target);
        match self
            .provisioner
            .set_affiliation(&room, &jid, affiliation)
            .await
        {
            Ok(()) => Done {
                target: Some(target),
                ..Done::ok("{}".to_owned())
            },
            Err(error) => Done::backend_failed(target, error),
        }
    }
}

/// The result of one call: the response and what the audit log learns about it.
struct Done {
    response: Response,
    target: Option<String>,
    detail: Option<&'static str>,
}

impl Done {
    fn ok(body: String) -> Self {
        Self {
            response: Response {
                status: 200,
                body,
                www_authenticate: false,
            },
            target: None,
            detail: None,
        }
    }

    fn refused(status: u16, text: &str) -> Self {
        Self {
            response: failure(status, text),
            target: None,
            detail: None,
        }
    }

    fn unauthorized() -> Self {
        let mut done = Self::refused(401, "unauthorized");
        done.response.www_authenticate = true;
        done
    }

    fn invalid(rule: &'static str, text: &str) -> Self {
        Self {
            detail: Some(rule),
            ..Self::refused(400, text)
        }
    }

    fn backend_failed(target: String, error: BackendError) -> Self {
        Self {
            target: Some(target),
            detail: Some(error.kind.as_str()),
            ..Self::refused(502, OPERATION_FAILED)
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
        www_authenticate: false,
    }
}

#[cfg(test)]
mod tests;
