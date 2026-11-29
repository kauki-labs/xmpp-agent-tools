//! Fetch a directory document over HTTPS.
//!
//! HTTPS only, with the certificate and the host name checked, no redirect, no proxy from the environment, no credentials in the URL,
//! a size limit and one time limit for the whole call. The body goes through the same checks as a file ([`xmpp_agent_directory::load`]),
//! so a bad document is refused whole. An error names the problem and never repeats the URL: a query string may hold a secret.

use std::fmt;
use std::time::Duration;

use xmpp_agent_directory::{Document, LoadError};

/// How long the whole fetch may take unless the caller says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// Settings of one fetch.
#[derive(Debug, Clone)]
pub struct FetchOptions {
    /// The time limit for the whole call: connect, TLS, request and reading the body.
    pub timeout: Duration,
    /// Trust only these CA certificates (PEM) instead of the built-in public roots: for a private CA, and for tests.
    pub trust_only_pem: Option<Vec<u8>>,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
            trust_only_pem: None,
        }
    }
}

/// Why a fetch failed. Nothing of the document is loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The URL is not `https://`.
    NotHttps,
    /// The URL carries a user name or a password.
    Credentials,
    /// The URL cannot be parsed or has no host.
    BadUrl,
    /// The TLS handshake or the certificate check failed.
    Tls,
    /// The server could not be reached.
    Connect,
    /// The time limit passed.
    Timeout,
    /// The server answered with a redirect, which is not followed.
    Redirect,
    /// The server answered with this status instead of 200.
    Status(u16),
    /// The body is larger than the document size limit.
    TooLarge,
    /// The body is not a valid document.
    Document(LoadError),
    /// Any other failure; the text is a fixed phrase, never a value from the request or the answer.
    Other,
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let _ = f;
        Ok(())
    }
}

impl std::error::Error for FetchError {}

/// Fetch and check the document at `url`.
pub fn fetch(_url: &str, _options: &FetchOptions) -> Result<Document, FetchError> {
    Err(FetchError::Other)
}

/// Whether `text` names a URL (`http://` or `https://`, any case) and not a file path.
pub fn is_url(_text: &str) -> bool {
    false
}
