//! Verification of clear-signed chat messages from a human.
//!
//! The human signs a text of the form `to: <room>` followed by the message with `gpg --clearsign`. The agent verifies it against the one
//! public key that the configuration binds to the sender's JID, and checks the room and the signature creation time. Every function is
//! pure: the time is an argument, and the only I/O is loading a key file.

use std::collections::HashMap;
use std::path::Path;

/// A public key bound to one JID.
#[derive(Debug, Clone)]
pub struct SigningKey {}

/// Why a key file was not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyError {
    /// The file cannot be read, is not owner-only, is a link, or is not one armored public key.
    Unreadable(String),
    /// The key carries a revocation.
    Revoked,
}

/// Why a message was refused. It never carries the message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not one clear-signed block, text outside the block, or no `to:` line.
    Malformed,
    /// The signature does not match the text, or was not made by the key.
    BadSignature,
    /// The key, or the subkey that signed, is expired.
    KeyExpired,
    /// The key or the signing subkey is revoked.
    KeyRevoked,
    /// The hash of the signature is weaker than SHA-256.
    WeakHash,
    /// The signature has no creation time.
    NoCreationTime,
    /// The sender has no key in the configuration.
    NoKey,
    /// The signed `to:` is not the room the message came in.
    WrongRoom,
    /// The signature is older than the limit given.
    TooOld,
    /// The signature is later than now plus the skew.
    TooNew,
}

/// A verified message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    /// The signed `to:` value.
    pub to: String,
    /// The text after the `to:` line.
    pub body: String,
    /// The signature creation time, in seconds since the epoch.
    pub created: i64,
}

impl SigningKey {
    /// Parse one armored public key. A revoked key is an error, so a bad file stops the start of the agent.
    pub fn parse(_armored: &str) -> Result<Self, KeyError> {
        Err(KeyError::Unreadable("not implemented".to_owned()))
    }

    /// The fingerprint in upper-case hex.
    pub fn fingerprint(&self) -> String {
        String::new()
    }
}

/// `true` when the text asks to be treated as signed: it holds the start of a clear-signed block anywhere.
pub fn looks_signed(_text: &str) -> bool {
    false
}

/// Verify a clear-signed text against a key at `now` (seconds since the epoch).
pub fn verify(_text: &str, _key: &SigningKey, _now: i64) -> Result<Signed, Refusal> {
    Err(Refusal::Malformed)
}

/// Check a verified message against the room it came in and the time limits: the signature must be made at or after `not_before`
/// and not later than `now + skew`.
pub fn check_fresh(
    _signed: &Signed,
    _room: &str,
    _not_before: i64,
    _now: i64,
    _skew: i64,
) -> Result<(), Refusal> {
    Err(Refusal::Malformed)
}

/// The keys of the configuration, one per JID.
#[derive(Debug, Default)]
pub struct Keys {
    keys: HashMap<String, SigningKey>,
}

impl Keys {
    /// Load one key file per JID. Any bad file is an error: nothing is skipped.
    pub fn load(_files: &HashMap<String, std::path::PathBuf>) -> Result<Self, (String, KeyError)> {
        Ok(Self::default())
    }

    /// Whether a key is bound to this JID.
    pub fn has(&self, _jid: &str) -> bool {
        false
    }

    /// Verify a text from `jid` with the key bound to it, and with no other.
    pub fn verify(&self, _jid: &str, _text: &str, _now: i64) -> Result<Signed, Refusal> {
        Err(Refusal::Malformed)
    }
}

/// The line the agent puts before a verified message.
pub fn marker(_jid: &str) -> String {
    String::new()
}

/// Make text that looks like the marker harmless, so only the agent can add one.
pub fn neutralise(text: &str) -> String {
    text.to_owned()
}

#[allow(dead_code)]
fn _unused(_: &Path) {}
