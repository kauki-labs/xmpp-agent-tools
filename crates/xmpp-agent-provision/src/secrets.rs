//! Passwords: a source that tests can replace, and a type that does not print itself.

use std::fmt;

use serde::{Serialize, Serializer};

/// A password. `Debug` and `Display` hide it; only [`Secret::expose`] and serialization show it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// Where new passwords come from.
pub trait Secrets: Send + Sync {
    fn password(&self) -> Secret;
}

/// 32 random bytes from the operating system, as 43 URL-safe characters.
///
/// Panics when the system generator fails: a predictable password is worse than a stopped run.
pub struct OsSecrets;

impl Secrets for OsSecrets {
    fn password(&self) -> Secret {
        let mut bytes = [0u8; 32];
        // A failing system generator must stop the run: a predictable password is worse than no account.
        getrandom::fill(&mut bytes).expect("the system random generator");
        Secret::new(base64url(&bytes))
    }
}

/// Base64 with the URL-safe alphabet and no padding.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_should_match_the_rfc_4648_vectors_without_padding() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(b"foob"), "Zm9vYg");
        assert_eq!(base64url(&[0xfb, 0xff, 0xfe]), "-__-");
    }

    #[test]
    fn os_secrets_should_give_43_url_safe_characters_and_never_repeat() {
        let one = OsSecrets.password();
        assert_eq!(one.expose().len(), 43);
        assert!(
            one.expose()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );
        assert_ne!(one, OsSecrets.password());
    }

    #[test]
    fn a_secret_should_hide_itself_in_debug_output() {
        assert_eq!(format!("{:?}", Secret::new("hunter2-value")), "Secret(***)");
    }
}
