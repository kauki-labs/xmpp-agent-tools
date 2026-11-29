//! A bare JID, checked and casefolded.

/// Longest JID, in bytes.
const MAX_BYTES: usize = 255;

/// A bare JID `local@domain`, lowercase ASCII.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Jid(String);

/// Why a string is not a bare JID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JidError;

impl Jid {
    /// Accept `local@domain` of at most 255 bytes and casefold it. Refuse anything else: a resource, a port, a second `@`,
    /// whitespace or control characters, markup characters, non-ASCII letters, an empty or malformed domain label.
    pub fn parse(input: &str) -> Result<Self, JidError> {
        let text = input.to_ascii_lowercase();
        let (local, domain) = text.split_once('@').ok_or(JidError)?;
        let valid = text.len() <= MAX_BYTES
            && !local.is_empty()
            && local.bytes().all(is_local_byte)
            && !domain.is_empty()
            && domain.split('.').all(is_label);
        match valid {
            true => Ok(Self(text)),
            false => Err(JidError),
        }
    }

    /// The JID text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A printable ASCII byte that is not a JID or markup delimiter.
fn is_local_byte(b: u8) -> bool {
    b.is_ascii_graphic() && !matches!(b, b'@' | b'/' | b':' | b'<' | b'>' | b'&' | b'"' | b'\'')
}

/// A domain label: letters, digits and inner hyphens.
fn is_label(label: &str) -> bool {
    !label.is_empty()
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests;
