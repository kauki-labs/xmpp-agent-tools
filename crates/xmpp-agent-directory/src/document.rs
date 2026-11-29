//! The directory document: a small versioned JSON file supplied at start. See `docs/directory-document.md`.

use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::jid::Jid;
use crate::model::{DocEntry, Kind};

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
    /// The text names the problem and its place, never a value from the document.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => write!(f, "the document is larger than {MAX_BYTES} bytes"),
            Self::Unreadable(kind) => write!(f, "cannot read the document: {kind}"),
            Self::Malformed { line, column } => write!(
                f,
                "the document does not fit schema version {VERSION} at line {line}, column {column}"
            ),
            Self::Version => write!(f, "the document version is missing or not {VERSION}"),
            Self::TooManyEntries => write!(f, "the document has more than {MAX_ENTRIES} entries"),
            Self::Entry(index) => write!(f, "entry {index} has a bad kind, jid or about"),
            Self::Duplicate(index) => write!(f, "entry {index} repeats an earlier kind and jid"),
            Self::Guide => write!(
                f,
                "the guide is empty, longer than {MAX_GUIDE_CHARS} characters or has a control character"
            ),
        }
    }
}

impl std::error::Error for LoadError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[allow(
        dead_code,
        reason = "checked on the generic value first, kept so the field is allowed"
    )]
    version: u64,
    guide: Option<String>,
    #[serde(default)]
    entries: Vec<RawEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    kind: String,
    jid: String,
    about: Option<String>,
}

/// Read and check a document from bytes. The size limit comes first, then the version, then the shape, then each entry. Either
/// the whole document is returned or an error is.
pub fn load(bytes: &[u8]) -> Result<Document, LoadError> {
    if bytes.len() > MAX_BYTES {
        return Err(LoadError::TooLarge);
    }
    let value: Value = serde_json::from_slice(bytes).map_err(malformed)?;
    match &value {
        Value::Object(fields) => {
            if fields.get("version").and_then(Value::as_u64) != Some(VERSION) {
                return Err(LoadError::Version);
            }
        }
        _ => return Err(LoadError::Malformed { line: 1, column: 1 }),
    }
    let raw: Raw = serde_json::from_slice(bytes).map_err(malformed)?;
    if let Some(guide) = &raw.guide
        && !is_text(guide, MAX_GUIDE_CHARS)
    {
        return Err(LoadError::Guide);
    }
    if raw.entries.len() > MAX_ENTRIES {
        return Err(LoadError::TooManyEntries);
    }
    let mut seen: HashSet<(Kind, Jid)> = HashSet::new();
    let mut entries = Vec::with_capacity(raw.entries.len());
    for (index, item) in raw.entries.into_iter().enumerate() {
        let entry = entry(item).ok_or(LoadError::Entry(index))?;
        if !seen.insert((entry.kind, entry.jid.clone())) {
            return Err(LoadError::Duplicate(index));
        }
        entries.push(entry);
    }
    Ok(Document {
        entries,
        guide: raw.guide,
    })
}

fn malformed(error: serde_json::Error) -> LoadError {
    LoadError::Malformed {
        line: error.line(),
        column: error.column(),
    }
}

fn entry(item: RawEntry) -> Option<DocEntry> {
    let kind = match item.kind.as_str() {
        "room" => Kind::Room,
        "account" => Kind::Contact,
        _ => return None,
    };
    if let Some(about) = &item.about
        && !is_text(about, MAX_ABOUT_CHARS)
    {
        return None;
    }
    Some(DocEntry {
        kind,
        jid: Jid::parse(&item.jid).ok()?,
        about: item.about,
    })
}

/// One line of 1 to `max` characters with no control character.
fn is_text(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.chars().count()) && !text.chars().any(char::is_control)
}

/// Read and check a document from a file. A file over [`MAX_BYTES`] is refused without reading it whole, and only a regular file
/// is opened for reading.
pub fn load_path(path: &Path) -> Result<Document, LoadError> {
    let unreadable = |e: std::io::Error| LoadError::Unreadable(format!("{:?}", e.kind()));
    let file = File::open(path).map_err(unreadable)?;
    if !file.metadata().map_err(unreadable)?.is_file() {
        return Err(LoadError::Unreadable("NotAFile".to_owned()));
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    load(&bytes)
}

#[cfg(test)]
mod tests;
