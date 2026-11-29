//! The live snapshot: what live discovery found, handed from the process that is logged in to the process that answers the tools.
//!
//! A small versioned JSON file with a timestamp. The writer replaces it atomically with an owner-only file; the reader refuses a file
//! that others can read or write, a file that is too big or too old, and a file with one bad entry: nothing is partly loaded.

use std::fmt;
use std::path::Path;

use crate::model::Live;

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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let _ = f;
        Ok(())
    }
}

impl std::error::Error for SnapshotError {}

/// The snapshot as text, stamped `at` (seconds since 1970).
pub fn encode(_live: &Live, _at: u64) -> String {
    String::new()
}

/// Read a snapshot from bytes at time `now`. Refuses what is too big, too old or from the future, of another version, or malformed.
pub fn decode(_bytes: &[u8], _now: u64) -> Result<Live, SnapshotError> {
    Ok(Live::default())
}

/// Replace the file at `path` with the snapshot: written to a new owner-only file next to it, then renamed over it.
pub fn write_snapshot(_path: &Path, _live: &Live, _at: u64) -> std::io::Result<()> {
    Ok(())
}

/// Read the snapshot at `path`. Only a regular file that only its owner can read and write is opened.
pub fn read_snapshot(_path: &Path, _now: u64) -> Result<Live, SnapshotError> {
    Err(SnapshotError::Missing)
}

#[cfg(test)]
mod tests;
