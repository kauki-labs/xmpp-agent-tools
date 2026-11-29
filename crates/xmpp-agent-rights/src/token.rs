//! Token comparison that does not leak, and a verifier over a fixed table.

use crate::service::{BoxFuture, TokenVerifier};

/// Whether two byte strings are equal, in time that depends only on the longer length.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for index in 0..a.len().max(b.len()) {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        diff |= usize::from(left ^ right);
    }
    std::hint::black_box(diff) == 0
}

/// A verifier over a fixed table of token to JID. The table comes from the identity component or from a file.
#[derive(Debug, Default)]
pub struct StaticTokenVerifier {
    entries: Vec<(String, String)>,
}

impl StaticTokenVerifier {
    /// Bind `token` to the bare JID `jid`.
    pub fn with(mut self, token: &str, jid: &str) -> Self {
        self.entries.push((token.to_owned(), jid.to_owned()));
        self
    }
}

impl TokenVerifier for StaticTokenVerifier {
    fn verify<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            // Every entry is compared, so the time does not say which one matched or how far a guess got.
            let mut found: Option<&str> = None;
            for (known, jid) in &self.entries {
                let same = constant_time_eq(known.as_bytes(), token.as_bytes());
                if same & found.is_none() {
                    found = Some(jid);
                }
            }
            found.filter(|_| !token.is_empty()).map(str::to_owned)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_should_tell_equal_from_different_when_the_bytes_differ_anywhere() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"xbc"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(!constant_time_eq(b"ab", b"abc"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(!constant_time_eq(b"a", b""));
        assert!(!constant_time_eq(b"abc", b"abc\0"));
        assert!(!constant_time_eq(&[0xff], &[0x00]));
        assert!(!constant_time_eq(&[0x80], &[0x00]));
    }

    #[tokio::test]
    async fn static_token_verifier_should_find_the_jid_when_the_token_is_in_the_table() {
        let verifier = StaticTokenVerifier::default()
            .with("first-token", "a@chat.example.org")
            .with("second-token", "b@chat.example.org")
            .with("third-token", "c@chat.example.org");
        assert_eq!(
            verifier.verify("first-token").await.as_deref(),
            Some("a@chat.example.org")
        );
        assert_eq!(
            verifier.verify("third-token").await.as_deref(),
            Some("c@chat.example.org")
        );
    }

    #[tokio::test]
    async fn static_token_verifier_should_refuse_a_token_that_is_not_exactly_one_of_the_table() {
        let verifier = StaticTokenVerifier::default().with("first-token", "a@chat.example.org");
        for token in ["", "first", "first-token ", "first-tokens", "First-token"] {
            assert_eq!(verifier.verify(token).await, None, "{token:?}");
        }
        let empty = StaticTokenVerifier::default();
        assert_eq!(empty.verify("first-token").await, None);
    }

    #[tokio::test]
    async fn static_token_verifier_should_not_accept_an_empty_token_when_the_table_holds_one() {
        let verifier = StaticTokenVerifier::default().with("", "a@chat.example.org");
        assert_eq!(verifier.verify("").await, None);
    }
}
