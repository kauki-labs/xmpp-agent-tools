//! The directory of rooms and accounts an agent can reach.
//!
//! [`merge`] is pure: it takes what live XMPP discovery found ([`Live`]) and the entries of a directory document ([`DocEntry`]) and
//! returns a [`Directory`]. Live data wins for presence and for whether a room is joined; the document fills in what the agent has not
//! seen, because Prosody rooms are hidden. An entry has no field for a credential or a token, and an account appears under a real JID
//! only when the live source saw that JID.

mod document;
mod jid;
mod merge;
mod model;
mod render;
mod snapshot;

pub use document::{
    Document, LoadError, MAX_ABOUT_CHARS, MAX_BYTES, MAX_ENTRIES, MAX_GUIDE_CHARS, VERSION, load,
    load_path,
};
pub use jid::{Jid, JidError};
pub use merge::merge;
pub use model::{
    Directory, DocEntry, Entry, Kind, Live, LiveContact, LiveMember, LiveRoom, Presence, Source,
};
pub use render::{guide, parse_kind, render_list, render_whois};
pub use snapshot::{
    MAX_AGE_SECS, MAX_SNAPSHOT_BYTES, SNAPSHOT_VERSION, SnapshotError, decode, encode,
    read_snapshot, write_snapshot,
};
