//! Input rules, the same as the provisioner's `ROOM_RE` and `AGENT_RE` with `fullmatch`.

/// A room name that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomName(String);

impl RoomName {
    /// Accept `[a-z0-9_]{1,32}` that does not start with `org_`.
    pub fn parse(_input: &str) -> Option<Self> {
        None
    }

    /// The validated name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The bare JID of an agent account on the service's domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentJid(String);

impl AgentJid {
    /// Accept `<local>@<domain>` where `domain` is the given one and `local` is `bot-[a-z0-9]{1,32}` or `sbx-[a-z0-9]{1,40}-[0-9]{1,12}`.
    pub fn parse(_input: &str, _domain: &str) -> Option<Self> {
        None
    }

    /// The validated JID.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The affiliations a caller may set. Never admin or owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assignable {
    /// A room member.
    Member,
    /// No affiliation: removes the member.
    None,
}

impl Assignable {
    /// Accept `member` or `none`.
    pub fn parse(_input: &str) -> Option<Self> {
        None
    }
}
