//! In-memory stand-ins for the traits, for tests here and in the crates that call the service.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::service::{
    Affiliations, AuditEntry, AuditLog, BackendError, Created, Provisioner, RoomAffiliation,
    TokenVerifier,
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
    fn verify(&self, token: &str) -> Option<String> {
        self.tokens.get(token).cloned()
    }
}

/// An affiliation table, or a failing one.
#[derive(Debug, Default)]
pub struct FakeAffiliations {
    table: HashMap<(String, String), RoomAffiliation>,
    failing: bool,
}

impl FakeAffiliations {
    /// Set what `jid` is in `room`.
    pub fn with(mut self, room: &str, jid: &str, affiliation: RoomAffiliation) -> Self {
        self.table
            .insert((room.to_owned(), jid.to_owned()), affiliation);
        self
    }

    /// Make every question fail.
    pub fn failing(mut self) -> Self {
        self.failing = true;
        self
    }
}

impl Affiliations for FakeAffiliations {
    fn affiliation(&self, room: &str, jid: &str) -> Result<RoomAffiliation, BackendError> {
        match self.failing {
            true => Err(BackendError),
            false => Ok(self
                .table
                .get(&(room.to_owned(), jid.to_owned()))
                .copied()
                .unwrap_or(RoomAffiliation::None)),
        }
    }
}

/// A provisioner that records what it was asked and can be made to fail.
#[derive(Debug)]
pub struct FakeProvisioner {
    calls: Mutex<Vec<String>>,
    failing: bool,
    muc_host: String,
}

impl FakeProvisioner {
    /// A provisioner that creates rooms on `muc_host`.
    pub fn new(muc_host: &str) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            failing: false,
            muc_host: muc_host.to_owned(),
        }
    }

    /// Make every call fail.
    pub fn failing(mut self) -> Self {
        self.failing = true;
        self
    }

    /// What was asked, in order: `create <name>` and `assign <room> <jid> <affiliation>`.
    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Provisioner for FakeProvisioner {
    fn create_room(&self, name: &RoomName) -> Result<Created, BackendError> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("create {}", name.as_str()));
        match self.failing {
            true => Err(BackendError),
            false => Ok(Created {
                room: format!("{}@{}", name.as_str(), self.muc_host),
                created: true,
            }),
        }
    }

    fn set_affiliation(
        &self,
        room: &RoomName,
        jid: &AgentJid,
        affiliation: Assignable,
    ) -> Result<(), BackendError> {
        self.calls.lock().unwrap().push(format!(
            "assign {} {} {affiliation:?}",
            room.as_str(),
            jid.as_str()
        ));
        match self.failing {
            true => Err(BackendError),
            false => Ok(()),
        }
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
