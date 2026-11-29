//! The rights service core. It holds the rule for who may manage rooms and nothing else: a request comes in as plain data, three
//! traits answer the questions that need the outside world, and a response goes out as plain data. No I/O lives here, so the HTTP
//! layer, the identity component and the provisioner plug in later without a change to the rules.
//!
//! The contract is `docs/rights-service-api.md`. Rules, in the order they apply:
//! 1. A path outside `/v1/` is `404`.
//! 2. No bearer token, a malformed one, or one the [`TokenVerifier`] does not know is `401`.
//! 3. The caller must be `admin` or `owner` in the control room, asked of [`Affiliations`]. Anything else, and any failure to ask, is
//!    `403` or `503`: the service fails closed. A stranger learns nothing about validation, so this comes before it.
//! 4. Input is validated: `400` for a bad name, JID, affiliation or body. `room_assign` accepts only agent accounts.
//! 5. The [`Provisioner`] acts. A failure is `502` with a fixed text.
//!
//! Every call, allowed or refused, reaches the [`AuditLog`] with the caller JID when there is one. Neither a token nor a backend error
//! text reaches a log or a response.

pub mod app;
mod audit;
mod fakes;
mod http;
mod prosody;
mod provision;
mod service;
mod session;
mod settings;
mod token;
mod validate;

pub use audit::{StderrAudit, audit_line};
pub use fakes::{FakeAffiliations, FakeAudit, FakeBackend, FakeVerifier};
pub use http::{Limits, TlsError, local_addr, respond, serve, tls_acceptor};
pub use prosody::{Ask, XmppAffiliations};
pub use provision::ProvisionerBackend;
pub use service::{
    Affiliations, AuditEntry, AuditLog, BackendError, BackendErrorKind, BoxFuture, ConfigError,
    Created, Request, Response, RoomAffiliation, RoomBackend, Service, ServiceConfig,
    TokenVerifier,
};
pub use session::XmppSession;
pub use settings::{Settings, SettingsError, parse_tokens};
pub use token::{StaticTokenVerifier, constant_time_eq};
pub use validate::{AgentJid, Assignable, RoomName};
