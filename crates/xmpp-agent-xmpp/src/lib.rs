//! The XMPP layer of the agent client on `tokio-xmpp`.
//!
//! [`stanza`] is pure: it builds outgoing stanzas and turns incoming ones into [`Event`]s, with no I/O, so it is tested without a
//! network. [`XmppClient`] drives one connection in a background task and is cheap to clone. Reconnection is automatic: the
//! stream retries with a growing delay, [`Event::Reconnected`] follows each new session, and the rooms are joined again.

mod client;
mod login;
mod proxy;
pub mod stanza;

use std::fmt;

pub use client::{Config, XmppClient};
pub use proxy::{check_target, parse_proxy};

/// Something that arrived from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A one-to-one message. `from` is the full JID; `replaces` is the id of the message this one corrects (XEP-0308).
    ///
    /// Anyone can name any id in `replaces`: before applying a correction, check that it comes from the sender of the
    /// original message (XEP-0308, business rules).
    Chat {
        from: String,
        id: Option<String>,
        body: String,
        replaces: Option<String>,
    },
    /// A message from a room joined with [`XmppClient::join_room`]. `room` is the room's bare JID as the server sends it
    /// (casefolded). `real_jid` is known only when the room shows real JIDs and the sender's presence was seen. A
    /// `replaces` must be checked against the sender of the original, as for [`Event::Chat`].
    Groupchat {
        room: String,
        nick: String,
        real_jid: Option<String>,
        id: Option<String>,
        body: String,
        replaces: Option<String>,
        from_self: bool,
    },
    /// A reaction (XEP-0444) to the message `target_id`; `from` is the full JID, or `room/nick` in a room.
    Reaction {
        from: String,
        target_id: String,
        emojis: Vec<String>,
    },
    /// A chat state notification (XEP-0085): `active`, `composing`, `paused`, `inactive` or `gone`.
    ChatState { from: String, state: String },
    /// A contact or room occupant went on or offline. `real_jid` is the occupant's bare real JID, known only for an occupant of a
    /// room we joined whose room shows real JIDs (from its presence, or from the last one on leaving).
    Presence {
        from: String,
        available: bool,
        real_jid: Option<String>,
    },
    /// The connection dropped and the client is trying again.
    Reconnecting,
    /// The connection is back after a drop. `resumed` is true when the server kept the session (XEP-0198): nothing was
    /// lost and the rooms are still joined. Otherwise this is a new session and the rooms were joined again.
    Reconnected { resumed: bool },
    /// The session ended for good.
    Disconnected(String),
}

/// One message from the archive (XEP-0313).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archived {
    /// The archive id, which is what `before` of [`XmppClient::history`] takes to page backwards.
    pub id: String,
    pub from: String,
    pub body: String,
    /// When the message was sent, RFC 3339.
    pub stamp: String,
}

/// What can go wrong. Every request fails closed: a missing answer is [`Error::Timeout`], never a guess.
#[derive(Debug)]
pub enum Error {
    /// The caller passed a JID, state or value that cannot be sent.
    InvalidArgument(String),
    /// No answer in time; the string names the step.
    Timeout(&'static str),
    /// The client is gone or the session ended.
    Disconnected,
    /// The server refused the login: a wrong password or an unknown account.
    Auth(String),
    /// The server answered with an error.
    Server(String),
    /// The HTTP side of an upload failed.
    Http(String),
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidArgument(m) => write!(f, "invalid argument: {m}"),
            Error::Timeout(step) => write!(f, "timed out: {step}"),
            Error::Disconnected => write!(f, "disconnected"),
            Error::Auth(m) => write!(f, "login refused: {m}"),
            Error::Server(m) => write!(f, "server error: {m}"),
            Error::Http(m) => write!(f, "http error: {m}"),
            Error::Io(e) => write!(f, "io error: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
