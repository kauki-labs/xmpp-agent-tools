//! The data the merge takes and gives.

use crate::jid::Jid;

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A room, by its bare JID.
    Room,
    /// An account, by a bare JID the agent can see.
    Contact,
    /// A room occupant whose real JID is hidden, by `room@host/nick`.
    Occupant,
}

/// Whether an account is online.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// Seen online.
    Online,
    /// Seen offline.
    Offline,
    /// Not seen: only the document lists it.
    Unknown,
}

/// Where an entry came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Live discovery only.
    Live,
    /// The document only.
    Document,
    /// Both.
    Both,
}

/// One row of the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What it is.
    pub kind: Kind,
    /// The JID, `room@host/nick` for an occupant.
    pub jid: String,
    /// A line of text from the document.
    pub about: Option<String>,
    /// Presence of an account. [`Presence::Unknown`] for a room.
    pub presence: Presence,
    /// For a room, whether the agent has joined it.
    pub joined: bool,
    /// The rooms where live discovery saw this account.
    pub rooms: Vec<Jid>,
    /// Where it came from.
    pub source: Source,
}

/// One entry of a directory document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocEntry {
    /// A room or an account.
    pub kind: Kind,
    /// Its bare JID.
    pub jid: Jid,
    /// A line of text.
    pub about: Option<String>,
}

/// A contact on the roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveContact {
    /// The contact's bare JID.
    pub jid: Jid,
    /// Whether it is online.
    pub online: bool,
}

/// A member of a joined room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveMember {
    /// The nickname in the room.
    pub nick: String,
    /// The real bare JID, when the room shows it.
    pub real_jid: Option<Jid>,
    /// Whether the member is present.
    pub online: bool,
}

/// A room the agent has joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRoom {
    /// The room's bare JID.
    pub jid: Jid,
    /// Who is in it.
    pub members: Vec<LiveMember>,
}

/// What live discovery found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Live {
    /// Joined rooms.
    pub rooms: Vec<LiveRoom>,
    /// The roster.
    pub roster: Vec<LiveContact>,
}

/// The merged directory, ordered by kind and then JID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Directory {
    entries: Vec<Entry>,
}

impl Directory {
    pub(crate) fn new(entries: Vec<Entry>) -> Self {
        Self { entries }
    }

    /// Every entry, or only those of one kind.
    pub fn list(&self, kind: Option<Kind>) -> Vec<&Entry> {
        self.entries
            .iter()
            .filter(|entry| kind.is_none_or(|k| entry.kind == k))
            .collect()
    }

    /// The entries whose JID equals `jid`. Case is ignored except in the nickname of an occupant, which is case-sensitive.
    pub fn whois(&self, jid: &str) -> Vec<&Entry> {
        let wanted = match jid.split_once('/') {
            Some((bare, nick)) => format!("{}/{nick}", bare.to_ascii_lowercase()),
            None => jid.to_ascii_lowercase(),
        };
        self.entries
            .iter()
            .filter(|entry| entry.jid == wanted)
            .collect()
    }
}
