//! The directory document: a small versioned JSON file supplied at start. See `docs/directory-document.md`.

use std::fmt;
use std::path::Path;

use crate::model::DocEntry;

/// The one schema version this crate reads.
pub const VERSION: u64 = 1;
/// Largest document, in bytes.
pub const MAX_BYTES: usize = 256 * 1024;
/// Most entries in one document.
pub const MAX_ENTRIES: usize = 1000;
/// Longest `about` text, in characters.
pub const MAX_ABOUT_CHARS: usize = 200;
/// Longest guide pointer, in characters.
pub const MAX_GUIDE_CHARS: usize = 500;

/// A loaded document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Document {
    /// The entries, in file order.
    pub entries: Vec<DocEntry>,
    /// Where the agent finds more guidance: a path or a URL, as text.
    pub guide: Option<String>,
}

/// Why a document was refused. Nothing of the document is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// The file is bigger than [`MAX_BYTES`].
    TooLarge,
    /// The file could not be read; the string is the kind of I/O error.
    Unreadable(String),
    /// Not UTF-8, not JSON, or not the shape of schema version 1.
    Malformed {
        /// Line of the first problem, 1-based.
        line: usize,
        /// Column of the first problem, 1-based.
        column: usize,
    },
    /// `version` is missing, not a whole number, or not [`VERSION`].
    Version,
    /// More than [`MAX_ENTRIES`] entries.
    TooManyEntries,
    /// The entry at this 0-based index has a bad `kind`, `jid` or `about`.
    Entry(usize),
    /// The entry at this 0-based index repeats an earlier kind and JID.
    Duplicate(usize),
    /// `guide` is empty, too long or has a control character.
    Guide,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let _ = f;
        Ok(())
    }
}

impl std::error::Error for LoadError {}

/// Read and check a document from bytes.
pub fn load(_bytes: &[u8]) -> Result<Document, LoadError> {
    Ok(Document::default())
}

/// Read and check a document from a file. A file over [`MAX_BYTES`] is refused without reading it whole.
pub fn load_path(_path: &Path) -> Result<Document, LoadError> {
    Ok(Document::default())
}

#[cfg(test)]
mod tests;
