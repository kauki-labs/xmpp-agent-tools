//! In-memory stand-ins for the traits, for tests here and in the crates that call the service.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::service::{
    Affiliations, AuditEntry, AuditLog, BackendError, BackendErrorKind, BoxFuture, Created,
    RoomAffiliation, RoomBackend, TokenVerifier,
};
use crate::validate::{AgentJid, Assignable, RoomName};

/// A verifier with a fixed table of token to JID.
#[derive(Debug, Default)]
pub struct FakeVerifier {
    tokens: HashMap<String, String>,
}

impl FakeVerifier {
    /// Bind `token` to `jid`.
    pub fn with(mut self, token: &str, jid: &str) -> Self {
        self.tokens.insert(token.to_owned(), jid.to_owned());
        self
    }
}

impl TokenVerifier for FakeVerifier {
    fn verify<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move { self.tokens.get(token).cloned() })
    }
}

/// An affiliation table, or a failing one.
#[derive(Debug)]
pub struct FakeAffiliations {
    table: HashMap<(String, String), RoomAffiliation>,
    failing: bool,
    kind: BackendErrorKind,
}

impl Default for FakeAffiliations {
    fn default() -> Self {
        Self {
            table: HashMap::new(),
            failing: false,
            kind: BackendErrorKind::Other,
        }
    }
}

impl FakeAffiliations {
    /// Set what `jid` is in `room`.
    pub fn with(mut self, room: &str, jid: &str, affiliation: RoomAffiliation) -> Self {
        self.table
            .insert((room.to_owned(), jid.to_owned()), affiliation);
        self
    }

    /// Make every question fail.
    pub fn failing(self) -> Self {
        self.failing_with(BackendErrorKind::Other)
    }

    /// Make every call fail with the given kind.
    pub fn failing_with(mut self, kind: BackendErrorKind) -> Self {
        self.failing = true;
        self.kind = kind;
        self
    }
}

impl Affiliations for FakeAffiliations {
    fn affiliation<'a>(
        &'a self,
        room: &'a str,
        jid: &'a str,
    ) -> BoxFuture<'a, Result<RoomAffiliation, BackendError>> {
        Box::pin(async move {
            match self.failing {
                true => Err(BackendError::new(self.kind)),
                false => Ok(self
                    .table
                    .get(&(room.to_owned(), jid.to_owned()))
                    .copied()
                    .unwrap_or(RoomAffiliation::None)),
            }
        })
    }
}

/// A provisioner that records what it was asked and can be made to fail.
#[derive(Debug)]
pub struct FakeBackend {
    calls: Mutex<Vec<String>>,
    failing: bool,
    kind: BackendErrorKind,
    muc_host: String,
}

impl FakeBackend {
    /// A provisioner that creates rooms on `muc_host`.
    pub fn new(muc_host: &str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            failing: false,
            kind: BackendErrorKind::Other,
            muc_host: muc_host.to_owned(),
        }
    }

    /// Make every call fail.
    pub fn failing(self) -> Self {
        self.failing_with(BackendErrorKind::Other)
    }

    /// Make every call fail with the given kind.
    pub fn failing_with(mut self, kind: BackendErrorKind) -> Self {
        self.failing = true;
        self.kind = kind;
        self
    }

    /// What was asked, in order: `create <name>` and `assign <room> <jid> <affiliation>`.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl RoomBackend for FakeBackend {
    fn create_room<'a>(
        &'a self,
        name: &'a RoomName,
    ) -> BoxFuture<'a, Result<Created, BackendError>> {
        Box::pin(async move {
            self.calls
                .lock()
                .unwrap()
                .push(format!("create {}", name.as_str()));
            match self.failing {
                true => Err(BackendError::new(self.kind)),
                false => Ok(Created {
                    room: format!("{}@{}", name.as_str(), self.muc_host),
                    created: true,
                }),
            }
        })
    }

    fn set_affiliation<'a>(
        &'a self,
        room: &'a RoomName,
        jid: &'a AgentJid,
        affiliation: Assignable,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push(format!(
                "assign {} {} {affiliation:?}",
                room.as_str(),
                jid.as_str()
            ));
            match self.failing {
                true => Err(BackendError::new(self.kind)),
                false => Ok(()),
            }
        })
    }
}

/// An audit log that keeps its entries.
#[derive(Debug, Default)]
pub struct FakeAudit {
    entries: Mutex<Vec<AuditEntry>>,
}

impl FakeAudit {
    /// The entries so far.
    pub fn entries(&self) -> Vec<AuditEntry> {
        self.entries.lock().unwrap().clone()
    }
}

impl AuditLog for FakeAudit {
    fn record(&self, entry: &AuditEntry) {
        self.entries.lock().unwrap().push(entry.clone());
    }
}
