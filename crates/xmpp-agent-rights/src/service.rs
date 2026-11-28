//! The service: routing, authentication, authorization, validation, audit.

use std::error::Error;
use std::fmt;
use std::sync::Arc;

use crate::validate::{AgentJid, Assignable, RoomName};

/// One HTTP request, as data.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// A backend failed. It carries no text on purpose: nothing a backend says may reach a log or a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendError;

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a backend failed")
    }
}

impl Error for BackendError {}

/// Maps a bearer token to the bare JID it is bound to. Minting and format belong to the identity component.
pub trait TokenVerifier: Send + Sync {
    /// The bare JID bound to the token, or `None` when the token is not valid.
    fn verify(&self, token: &str) -> Option<String>;
}

/// Asks Prosody what a JID is in a room.
pub trait Affiliations: Send + Sync {
    /// The affiliation of `jid` in `room`.
    fn affiliation(&self, room: &str, jid: &str) -> Result<RoomAffiliation, BackendError>;
}

/// The answer to a room creation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    /// The room JID, `<name>@<muc host>`.
    pub room: String,
    /// False when the room already existed.
    pub created: bool,
}

/// The Prosody side, holding the admin credential. The provisioner crate replaces the stand-ins.
pub trait Provisioner: Send + Sync {
    /// Create a room, or report that it exists.
    fn create_room(&self, name: &RoomName) -> Result<Created, BackendError>;
    /// Set the affiliation of an agent account in a room.
    fn set_affiliation(
        &self,
        room: &RoomName,
        jid: &AgentJid,
        affiliation: Assignable,
    ) -> Result<(), BackendError>;
}

/// One call, for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    /// The caller's JID, or `None` when the call was not authenticated.
    pub caller: Option<String>,
    /// `room_create`, `room_assign`, or `unknown` for a call that matched no route.
    pub operation: &'static str,
    /// The status that went back.
    pub status: u16,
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

/// The rights service.
pub struct Service {
    config: ServiceConfig,
    verifier: Arc<dyn TokenVerifier>,
    affiliations: Arc<dyn Affiliations>,
    provisioner: Arc<dyn Provisioner>,
    audit: Arc<dyn AuditLog>,
}

impl Service {
    /// Build the service from its settings and its four collaborators.
    pub fn new(
        config: ServiceConfig,
        verifier: Arc<dyn TokenVerifier>,
        affiliations: Arc<dyn Affiliations>,
        provisioner: Arc<dyn Provisioner>,
        audit: Arc<dyn AuditLog>,
    ) -> Self {
        Self {
            config,
            verifier,
            affiliations,
            provisioner,
            audit,
        }
    }

    /// Answer one request.
    pub fn handle(&self, _request: &Request) -> Response {
        let _ = (
            &self.config,
            &self.verifier,
            &self.affiliations,
            &self.provisioner,
            &self.audit,
        );
        Response {
            status: 500,
            body: String::new(),
        }
    }
}

#[cfg(test)]
mod tests;
