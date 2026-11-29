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
    /// The text names the problem, never the URL (a query string may hold a secret) and never a value from the answer.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotHttps => write!(f, "the directory URL must start with https://"),
            Self::Credentials => write!(
                f,
                "the directory URL must not carry a user name or password"
            ),
            Self::BadUrl => write!(f, "the directory URL cannot be used: it has no host"),
            Self::Tls => write!(f, "the server certificate or the TLS handshake was refused"),
            Self::Connect => write!(f, "the directory server could not be reached"),
            Self::Timeout => write!(f, "the directory fetch took longer than its time limit"),
            Self::Redirect => write!(
                f,
                "the server answered with a redirect, which is not followed"
            ),
            Self::Status(code) => write!(f, "the server answered with status {code}, not 200"),
            Self::TooLarge => write!(
                f,
                "the directory document is larger than {} bytes",
                xmpp_agent_directory::MAX_BYTES
            ),
            Self::Document(error) => write!(f, "{error}"),
            Self::Other => write!(f, "the directory fetch failed"),
        }
    }
}

impl std::error::Error for FetchError {}

/// The scheme and the rest of a URL, when the text has the form `scheme://...`.
fn split_scheme(text: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = text.split_once("://")?;
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    valid.then_some((scheme, rest))
}

/// Whether `text` names a URL (`scheme://...`, any scheme and case) and not a file path. A URL that is not `https://` is then refused
/// by [`fetch`], never read as a path.
pub fn is_url(text: &str) -> bool {
    split_scheme(text).is_some()
}

/// Fetch and check the document at `url`.
pub fn fetch(url: &str, options: &FetchOptions) -> Result<Document, FetchError> {
    let Some((scheme, rest)) = split_scheme(url) else {
        return Err(FetchError::NotHttps);
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(FetchError::NotHttps);
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(FetchError::Credentials);
    }
    let host = match authority.strip_prefix('[') {
        Some(ipv6) => ipv6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    if host.is_empty() {
        return Err(FetchError::BadUrl);
    }
    let agent = agent(options)?;
    let response = agent
        .get(url)
        .header("Accept", "application/json")
        .call()
        .map_err(|e| classify(&e))?;
    let status = response.status().as_u16();
    match status {
        200 => {}
        300..=399 => return Err(FetchError::Redirect),
        other => return Err(FetchError::Status(other)),
    }
    let bytes = response
        .into_body()
        .with_config()
        .limit(xmpp_agent_directory::MAX_BYTES as u64)
        .read_to_vec()
        .map_err(|e| classify(&e))?;
    xmpp_agent_directory::load(&bytes).map_err(FetchError::Document)
}

/// The client: every limit the policy names, and no proxy, no redirect and no cookie.
fn agent(options: &FetchOptions) -> Result<ureq::Agent, FetchError> {
    let mut tls = ureq::tls::TlsConfig::builder();
    if let Some(pem) = &options.trust_only_pem {
        let certs = ureq::tls::parse_pem(pem)
            .filter_map(|item| match item {
                Ok(ureq::tls::PemItem::Certificate(cert)) => Some(cert),
                _ => None,
            })
            .collect::<Vec<_>>();
        if certs.is_empty() {
            return Err(FetchError::Tls);
        }
        tls = tls.root_certs(ureq::tls::RootCerts::new_with_certs(&certs));
    }
    Ok(ureq::Agent::config_builder()
        .timeout_global(Some(options.timeout))
        .https_only(true)
        // A redirect could lead to another host, or to http: the document is where the URL says or nowhere.
        .max_redirects(0)
        .max_redirects_will_error(false)
        // A proxy from the environment would see the URL.
        .proxy(None)
        .http_status_as_error(false)
        .tls_config(tls.build())
        .build()
        .into())
}

/// A failure of the HTTP client as one of ours, keeping nothing of its text.
fn classify(error: &ureq::Error) -> FetchError {
    use ureq::Error as E;
    match error {
        E::Timeout(_) | E::BodyStalled => FetchError::Timeout,
        E::BodyExceedsLimit(_) => FetchError::TooLarge,
        E::Rustls(_) | E::Tls(_) | E::Pem(_) | E::RequireHttpsOnly(_) | E::TlsRequired => {
            FetchError::Tls
        }
        E::TooManyRedirects | E::RedirectFailed => FetchError::Redirect,
        E::StatusCode(code) => FetchError::Status(*code),
        E::HostNotFound | E::ConnectionFailed => FetchError::Connect,
        // a failed certificate check comes out of the TLS layer as an I/O error that wraps the rustls error
        E::Io(io)
            if io
                .get_ref()
                .is_some_and(|inner| inner.downcast_ref::<rustls::Error>().is_some()) =>
        {
            FetchError::Tls
        }
        E::Io(io) if io.kind() == std::io::ErrorKind::TimedOut => FetchError::Timeout,
        E::Io(_) => FetchError::Connect,
        _ => FetchError::Other,
    }
}

#[cfg(test)]
mod tests;
