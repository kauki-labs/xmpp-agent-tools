//! A bare JID, checked and casefolded.

/// A bare JID `local@domain`, lowercase.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Jid(String);

/// Why a string is not a bare JID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JidError;

impl Jid {
    /// Accept `local@domain`. Refuse anything else.
    pub fn parse(_input: &str) -> Result<Self, JidError> {
        Err(JidError)
    }

    /// The JID text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests;
