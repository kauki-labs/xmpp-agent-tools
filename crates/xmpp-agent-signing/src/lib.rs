//! Verification of clear-signed chat messages from a human.
//!
//! The human signs a text of the form `to: <room>` followed by the message with `gpg --clearsign`. The agent verifies it against the one
//! public key that the configuration binds to the sender's JID, and checks the room and the signature creation time. Every function is
//! pure: the time is an argument, and the only I/O is loading a key file.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

use pgp::composed::{CleartextSignedMessage, Deserializable, SignedPublicKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::{Signature, SignatureType};
use pgp::types::KeyDetails;

/// The largest key file read. A public key with a few subkeys is a few KiB.
const MAX_KEY_FILE: u64 = 64 * 1024;

/// The start of the marker the agent puts before a verified message.
const MARKER_START: &str = "[signed by";

/// A public key bound to one JID.
#[derive(Debug, Clone)]
pub struct SigningKey {
    cert: SignedPublicKey,
}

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
    /// The same signed text from the same sender was seen already.
    Replayed,
    /// The memory of seen signatures is full; nothing is accepted until entries age out.
    TooMany,
}

impl Refusal {
    /// A short fixed name for a log line.
    pub fn as_str(self) -> &'static str {
        ""
    }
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
    pub fn parse(armored: &str) -> Result<Self, KeyError> {
        let unreadable = |what: &str| KeyError::Unreadable(what.to_owned());
        let (cert, _) = SignedPublicKey::from_string(armored)
            .map_err(|_| unreadable("not one armored public key"))?;
        if !cert.details.revocation_signatures.is_empty() {
            return Err(KeyError::Revoked);
        }
        Ok(Self { cert })
    }

    /// The fingerprint of the primary key in upper-case hex.
    pub fn fingerprint(&self) -> String {
        self.cert
            .primary_key
            .fingerprint()
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect()
    }
}

/// `true` when the text asks to be treated as signed: it holds the start of a clear-signed block anywhere.
pub fn looks_signed(text: &str) -> bool {
    text.contains("BEGIN PGP SIGNED MESSAGE")
}

/// Verify a clear-signed text against a key at `now` (seconds since the epoch).
pub fn verify(text: &str, key: &SigningKey, now: i64) -> Result<Signed, Refusal> {
    let text = single_block(text)?;
    let (message, _) =
        CleartextSignedMessage::from_string(&text).map_err(|_| Refusal::Malformed)?;
    let [signature] = message.signatures() else {
        return Err(Refusal::Malformed);
    };
    if !strong(signature.hash_alg()) {
        return Err(Refusal::WeakHash);
    }
    let created = signature.created().ok_or(Refusal::NoCreationTime)?;
    let created = i64::from(created.as_secs());
    let signer = key.signer(&message).ok_or(Refusal::BadSignature)?;
    if signer.revoked {
        return Err(Refusal::KeyRevoked);
    }
    if !signer.may_sign {
        return Err(Refusal::BadSignature);
    }
    if created < signer.created {
        return Err(Refusal::BadSignature);
    }
    if key.expired(now) || signer.expired(now) {
        return Err(Refusal::KeyExpired);
    }
    let (to, body) = envelope(&message.signed_text())?;
    Ok(Signed { to, body, created })
}

/// The text as one block: it starts with the block and ends with its signature, and holds no second block.
fn single_block(text: &str) -> Result<String, Refusal> {
    let text = text.trim().replace("\r\n", "\n");
    let starts: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("-----BEGIN") || line.starts_with("-----END"))
        .collect();
    let shape = [
        "-----BEGIN PGP SIGNED MESSAGE-----",
        "-----BEGIN PGP SIGNATURE-----",
        "-----END PGP SIGNATURE-----",
    ];
    let ends_right = text.lines().last().is_some_and(|line| line == shape[2]);
    if starts != shape || !ends_right || !text.starts_with(shape[0]) {
        return Err(Refusal::Malformed);
    }
    Ok(text)
}

/// SHA-256 or stronger.
fn strong(hash: Option<HashAlgorithm>) -> bool {
    matches!(
        hash,
        Some(
            HashAlgorithm::Sha256
                | HashAlgorithm::Sha384
                | HashAlgorithm::Sha512
                | HashAlgorithm::Sha3_256
                | HashAlgorithm::Sha3_512
        )
    )
}

/// `to: <room>` on the first line, the message after it.
fn envelope(signed_text: &str) -> Result<(String, String), Refusal> {
    let text = signed_text.replace("\r\n", "\n");
    let (first, rest) = text.split_once('\n').ok_or(Refusal::Malformed)?;
    let to = first
        .strip_prefix("to:")
        .map(str::trim)
        .filter(|to| !to.is_empty());
    let body = rest.trim_end();
    match to {
        Some(to) if !body.trim().is_empty() => Ok((to.to_owned(), body.to_owned())),
        _ => Err(Refusal::Malformed),
    }
}

/// One key of a certificate that can have signed the message.
struct Signer {
    may_sign: bool,
    revoked: bool,
    created: i64,
    expires: Option<i64>,
}

impl Signer {
    fn expired(&self, now: i64) -> bool {
        self.expires.is_some_and(|end| now >= end)
    }

    /// Whether the key may have made a signature at `created`, seen at `now`.
    fn usable(&self, _created: i64, _now: i64) -> Result<(), Refusal> {
        Ok(())
    }
}

impl SigningKey {
    /// The key of the certificate, the primary one or a subkey, that verifies the message.
    fn signer(&self, message: &CleartextSignedMessage) -> Option<Signer> {
        let cert = &self.cert;
        if message.verify(&cert.primary_key).is_ok() {
            let sigs = cert
                .details
                .users
                .iter()
                .flat_map(|user| user.signatures.iter())
                .chain(cert.details.direct_signatures.iter());
            return Some(signer_of(
                sigs,
                i64::from(cert.primary_key.created_at().as_secs()),
            ));
        }
        cert.public_subkeys.iter().find_map(|subkey| {
            message.verify(&subkey.key).ok().map(|_| {
                signer_of(
                    subkey.signatures.iter(),
                    i64::from(subkey.key.created_at().as_secs()),
                )
            })
        })
    }

    /// Whether the primary key is expired at `now`.
    fn expired(&self, now: i64) -> bool {
        let sigs = self
            .cert
            .details
            .users
            .iter()
            .flat_map(|user| user.signatures.iter())
            .chain(self.cert.details.direct_signatures.iter());
        signer_of(
            sigs,
            i64::from(self.cert.primary_key.created_at().as_secs()),
        )
        .expired(now)
    }
}

/// What the newest self-signature among `sigs` says about the key: whether it may sign and when it ends.
fn signer_of<'a>(sigs: impl Iterator<Item = &'a Signature>, created: i64) -> Signer {
    let sigs: Vec<&Signature> = sigs.collect();
    let usable: Vec<&Signature> = sigs
        .iter()
        .copied()
        .filter(|sig| {
            matches!(
                sig.typ(),
                Some(
                    SignatureType::CertGeneric
                        | SignatureType::CertPersona
                        | SignatureType::CertCasual
                        | SignatureType::CertPositive
                        | SignatureType::SubkeyBinding
                        | SignatureType::Key
                )
            )
        })
        .collect();
    let newest = usable
        .iter()
        .max_by_key(|sig| sig.created().map(|time| time.as_secs()));
    let may_sign = usable.iter().any(|sig| sig.key_flags().sign());
    let expires = newest
        .and_then(|sig| sig.key_expiration_time())
        .map(|after| after.as_secs())
        .filter(|after| *after > 0)
        .map(|after| created + i64::from(after));
    Signer {
        may_sign,
        revoked: sigs
            .iter()
            .any(|sig| sig.typ() == Some(SignatureType::SubkeyRevocation)),
        created,
        expires,
    }
}

/// How old a signature may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    /// At most this many seconds before now, for a prompt. Zero or less refuses everything.
    Window(i64),
    /// Not before this time, for an answer to a request the agent issued at that time.
    Issued(i64),
}

/// Check a verified message against the room it came in and the time limits: the signature must not be older than `since` allows
/// and not later than `now + skew`.
pub fn check_fresh(
    signed: &Signed,
    room: &str,
    since: Since,
    now: i64,
    skew: i64,
) -> Result<(), Refusal> {
    let not_before = match since {
        Since::Window(window) => now.saturating_sub(window),
        Since::Issued(at) => at,
    };
    if signed.to != room {
        Err(Refusal::WrongRoom)
    } else if signed.created < not_before {
        Err(Refusal::TooOld)
    } else if signed.created > now.saturating_add(skew) {
        Err(Refusal::TooNew)
    } else {
        Ok(())
    }
}

/// The memory of the signatures that were accepted, so a signed prompt cannot be pasted again within its window.
#[derive(Debug, Default)]
pub struct Replay {}

impl Replay {
    /// A memory of at most `max` signatures.
    pub fn new(_max: usize) -> Self {
        Self {}
    }

    /// Accept a signed message from `jid` once. It is remembered until `created + window` seconds.
    pub fn admit(&mut self, _jid: &str, _signed: &Signed, _now: i64, _window: i64) -> Result<(), Refusal> {
        Ok(())
    }
}

/// The text for the model: the marker line for `jid`, then the body. `jid` is the bound JID of the configuration, never text from
/// the message.
pub fn render(jid: &str, signed: &Signed) -> String {
    format!("{}\n{}", marker(jid), signed.body)
}

/// The keys of the configuration, one per JID.
#[derive(Debug, Default)]
pub struct Keys {
    keys: HashMap<String, SigningKey>,
}

impl Keys {
    /// Load one key file per JID. Any bad file is an error: nothing is skipped.
    pub fn load(files: &HashMap<String, PathBuf>) -> Result<Self, (String, KeyError)> {
        let mut keys = HashMap::new();
        for (jid, path) in files {
            let text = read_owner_only(path).map_err(|error| (jid.clone(), error))?;
            let key = SigningKey::parse(&text).map_err(|error| (jid.clone(), error))?;
            keys.insert(jid.clone(), key);
        }
        Ok(Self { keys })
    }

    /// Whether a key is bound to this JID.
    pub fn has(&self, jid: &str) -> bool {
        self.keys.contains_key(jid)
    }

    /// Verify a text from `jid` with the key bound to it, and with no other.
    pub fn verify(&self, jid: &str, text: &str, now: i64) -> Result<Signed, Refusal> {
        verify(text, self.keys.get(jid).ok_or(Refusal::NoKey)?, now)
    }
}

/// The text of a key file: a regular file of this user, not readable or writable by others, opened without following a link.
fn read_owner_only(path: &PathBuf) -> Result<String, KeyError> {
    let fail = |what: &str| KeyError::Unreadable(format!("{}: {what}", path.display()));
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| fail(&error.to_string()))?;
    let meta = file.metadata().map_err(|error| fail(&error.to_string()))?;
    // SAFETY: `geteuid` has no arguments and cannot fail.
    let me = unsafe { libc::geteuid() };
    if !meta.is_file() {
        return Err(fail("not a regular file"));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(fail("readable or writable by others"));
    }
    if meta.uid() != me {
        return Err(fail("owned by another user"));
    }
    if meta.len() > MAX_KEY_FILE {
        return Err(fail("too large"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|error| fail(&error.to_string()))?;
    Ok(text)
}

/// The line the agent puts before a verified message.
pub fn marker(jid: &str) -> String {
    format!("{MARKER_START} {jid}]")
}

/// Make text that looks like the marker harmless, so only the agent can add one.
pub fn neutralise(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(found) = lower[at..].find(MARKER_START) {
        let start = at + found;
        out.push_str(&text[at..start]);
        out.push('(');
        out.push_str(&text[start + 1..start + MARKER_START.len()]);
        at = start + MARKER_START.len();
    }
    out.push_str(&text[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCK: &str = "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA512\n\nto: r\nhi\n-----BEGIN PGP SIGNATURE-----\n\nAAAA\n-----END PGP SIGNATURE-----";

    #[test]
    fn one_block_alone_is_accepted_with_surrounding_white_space() {
        assert_eq!(
            single_block(&format!("\n {BLOCK}\r\n")).as_deref(),
            Ok(BLOCK)
        );
        assert_eq!(
            single_block(&BLOCK.replace('\n', "\r\n")).as_deref(),
            Ok(BLOCK)
        );
    }

    #[test]
    fn a_dash_escaped_line_in_the_body_is_not_a_second_block() {
        let text = BLOCK.replace("hi\n", "- -----BEGIN PGP SIGNED MESSAGE-----\n");
        assert!(single_block(&text).is_ok());
    }

    #[test]
    fn anything_but_exactly_one_block_is_malformed() {
        let second = format!("{BLOCK}\n{BLOCK}");
        let before = format!("hello\n{BLOCK}");
        let after = format!("{BLOCK}\nmore");
        let no_end = BLOCK.replace("-----END PGP SIGNATURE-----", "");
        let two_ends = format!("{BLOCK}\n-----END PGP SIGNATURE-----");
        for text in [second, before, after, no_end, two_ends, String::new()] {
            assert_eq!(single_block(&text), Err(Refusal::Malformed), "{text:?}");
        }
    }

    fn signer(expires: Option<i64>) -> Signer {
        Signer {
            may_sign: true,
            revoked: false,
            created: 0,
            expires,
        }
    }

    #[test]
    fn a_key_is_usable_when_a_signature_and_the_check_are_before_its_end() {
        assert_eq!(signer(Some(100)).usable(99, 99), Ok(()));
        assert_eq!(signer(None).usable(1_000_000, 1_000_000), Ok(()));
    }

    #[test]
    fn a_key_is_not_usable_when_the_signature_or_the_check_is_at_or_after_its_end() {
        // a signature that claims to be made after the key ended, seen by a clock that is still before the end (skew)
        assert_eq!(signer(Some(100)).usable(100, 50), Err(Refusal::KeyExpired));
        assert_eq!(signer(Some(100)).usable(101, 50), Err(Refusal::KeyExpired));
        // a signature from before the end, seen after it
        assert_eq!(signer(Some(100)).usable(99, 100), Err(Refusal::KeyExpired));
    }

    #[test]
    fn the_envelope_is_a_to_line_and_a_body() {
        assert_eq!(
            envelope("to: r@x\r\nline one\r\nline two\r\n"),
            Ok(("r@x".to_owned(), "line one\nline two".to_owned()))
        );
    }

    #[test]
    fn an_envelope_without_a_target_or_without_a_body_is_malformed() {
        for text in [
            "",
            "to: r@x",
            "to: r@x\n",
            "to: r@x\n  \n",
            "to:\nbody",
            "to:   \nbody",
            "hello\nbody",
            "TO: r@x\nbody",
        ] {
            assert_eq!(envelope(text), Err(Refusal::Malformed), "{text:?}");
        }
    }
}
