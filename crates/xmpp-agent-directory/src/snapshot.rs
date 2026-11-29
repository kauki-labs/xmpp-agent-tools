//! The live snapshot: what live discovery found, handed from the process that is logged in to the process that answers the tools.
//!
//! A small versioned JSON file with a timestamp. The writer replaces it atomically with an owner-only file; the reader refuses a file
//! that others can read or write, a file that is too big or too old, and a file with one bad entry: nothing is partly loaded.

use std::fmt;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::Path;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::jid::Jid;
use crate::model::{Live, LiveContact, LiveMember, LiveRoom};

/// The one schema version this crate reads and writes.
pub const SNAPSHOT_VERSION: u64 = 1;
/// Largest snapshot, in bytes.
pub const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;
/// A snapshot older than this many seconds is not used: the writer is gone or stuck.
pub const MAX_AGE_SECS: u64 = 120;

/// Why a snapshot was not used. Nothing of it is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// There is no file.
    Missing,
    /// The file could not be read, is not a regular file, or others can read or write it; the string says which.
    Unreadable(String),
    /// Bigger than [`MAX_SNAPSHOT_BYTES`].
    TooLarge,
    /// Not UTF-8, not JSON, or not the shape of schema version 1.
    Malformed,
    /// `version` is not [`SNAPSHOT_VERSION`].
    Version,
    /// Older than [`MAX_AGE_SECS`], or from the future.
    Stale,
    /// A bad JID or an over-long nickname; the number is the 0-based index of the room or roster entry.
    Entry(usize),
}

impl fmt::Display for SnapshotError {
    /// The text names the problem and its place, never a value from the file.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => write!(f, "no snapshot file"),
            Self::Unreadable(why) => write!(f, "the snapshot file cannot be used: {why}"),
            Self::TooLarge => write!(f, "the snapshot is larger than {MAX_SNAPSHOT_BYTES} bytes"),
            Self::Malformed => write!(
                f,
                "the snapshot does not fit schema version {SNAPSHOT_VERSION}"
            ),
            Self::Version => write!(
                f,
                "the snapshot version is missing or not {SNAPSHOT_VERSION}"
            ),
            Self::Stale => write!(
                f,
                "the snapshot is older than {MAX_AGE_SECS} seconds or from the future"
            ),
            Self::Entry(index) => write!(f, "snapshot entry {index} has a bad jid or nickname"),
        }
    }
}

impl std::error::Error for SnapshotError {}

/// How far into the future a timestamp may be before the snapshot is called stale: clocks of two processes agree to the second.
const MAX_SKEW_SECS: u64 = 60;
/// Longest nickname, in characters.
const MAX_NICK_CHARS: usize = 256;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(dead_code, reason = "checked on the generic value first")]
    version: u64,
    at: u64,
    rooms: Vec<RawRoom>,
    roster: Vec<RawContact>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRoom {
    jid: String,
    members: Vec<RawMember>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMember {
    nick: String,
    real_jid: Option<String>,
    online: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawContact {
    jid: String,
    online: bool,
}

/// The snapshot as text, stamped `at` (seconds since 1970).
pub fn encode(live: &Live, at: u64) -> String {
    let rooms: Vec<Value> = live
        .rooms
        .iter()
        .map(|room| {
            let members: Vec<Value> = room
                .members
                .iter()
                .map(|member| match &member.real_jid {
                    Some(real) => json!({"nick": member.nick, "real_jid": real.as_str(), "online": member.online}),
                    None => json!({"nick": member.nick, "online": member.online}),
                })
                .collect();
            json!({"jid": room.jid.as_str(), "members": members})
        })
        .collect();
    let roster: Vec<Value> = live
        .roster
        .iter()
        .map(|c| json!({"jid": c.jid.as_str(), "online": c.online}))
        .collect();
    json!({"version": SNAPSHOT_VERSION, "at": at, "rooms": rooms, "roster": roster}).to_string()
}

/// Read a snapshot from bytes at time `now`. Refuses what is too big, too old or from the future, of another version, or malformed.
pub fn decode(bytes: &[u8], now: u64) -> Result<Live, SnapshotError> {
    if bytes.len() > MAX_SNAPSHOT_BYTES {
        return Err(SnapshotError::TooLarge);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|_| SnapshotError::Malformed)?;
    let Value::Object(fields) = &value else {
        return Err(SnapshotError::Malformed);
    };
    if fields.get("version").and_then(Value::as_u64) != Some(SNAPSHOT_VERSION) {
        return Err(SnapshotError::Version);
    }
    let raw: Raw = serde_json::from_value(value).map_err(|_| SnapshotError::Malformed)?;
    if raw.at.saturating_add(MAX_AGE_SECS) < now || raw.at > now.saturating_add(MAX_SKEW_SECS) {
        return Err(SnapshotError::Stale);
    }
    let mut rooms = Vec::with_capacity(raw.rooms.len());
    for (index, room) in raw.rooms.into_iter().enumerate() {
        let bad = SnapshotError::Entry(index);
        let jid = Jid::parse(&room.jid).map_err(|_| bad.clone())?;
        let mut members = Vec::with_capacity(room.members.len());
        for member in room.members {
            if member.nick.chars().count() > MAX_NICK_CHARS {
                return Err(bad);
            }
            let real_jid = match member.real_jid {
                Some(real) => Some(Jid::parse(&real).map_err(|_| bad.clone())?),
                None => None,
            };
            members.push(LiveMember {
                nick: member.nick,
                real_jid,
                online: member.online,
            });
        }
        rooms.push(LiveRoom { jid, members });
    }
    let mut roster = Vec::with_capacity(raw.roster.len());
    for (index, contact) in raw.roster.into_iter().enumerate() {
        roster.push(LiveContact {
            jid: Jid::parse(&contact.jid).map_err(|_| SnapshotError::Entry(index))?,
            online: contact.online,
        });
    }
    Ok(Live { rooms, roster })
}

/// Replace the file at `path` with the snapshot: written to a new owner-only file next to it, then renamed over it.
pub fn write_snapshot(path: &Path, live: &Live, at: u64) -> std::io::Result<()> {
    let text = encode(live, at);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = path.with_file_name(name);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let _ = std::fs::remove_file(&temporary);
    let written = options
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())
                .and_then(|()| file.sync_all())
        })
        .and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

/// Read the snapshot at `path`. Only a regular file that only its owner can read and write is opened; a symbolic link is refused.
pub fn read_snapshot(path: &Path, now: u64) -> Result<Live, SnapshotError> {
    let unreadable = |why: &str| SnapshotError::Unreadable(why.to_owned());
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(SnapshotError::Missing),
        Err(e) => return Err(SnapshotError::Unreadable(format!("{:?}", e.kind()))),
    };
    let metadata = file
        .metadata()
        .map_err(|e| SnapshotError::Unreadable(format!("{:?}", e.kind())))?;
    if !metadata.is_file() {
        return Err(unreadable("NotAFile"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(unreadable("readable or writable by group or other"));
        }
    }
    let mut bytes = Vec::new();
    file.take(MAX_SNAPSHOT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| SnapshotError::Unreadable(format!("{:?}", e.kind())))?;
    decode(&bytes, now)
}

#[cfg(test)]
mod tests;
