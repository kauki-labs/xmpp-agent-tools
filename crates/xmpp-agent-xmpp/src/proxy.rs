//! Reaching the server through an HTTP CONNECT proxy, for a host with no network of its own (a sandy microVM reaches the
//! world only through a relay on `127.0.0.1` that speaks CONNECT).
//!
//! The proxy is a transport only: the TLS handshake and the certificate check run end to end with the server, against the
//! JID's domain, so the proxy sees ciphertext. Nothing here reads the environment: the proxy is named explicitly, and a bad
//! name is refused, never ignored.

use std::io;

use sasl::common::ChannelBinding;
use tokio::io::{AsyncRead, AsyncWrite, BufStream};
use tokio::net::TcpStream;
use tokio_xmpp::Error as XmppError;
use tokio_xmpp::connect::ServerConnector;
use tokio_xmpp::connect::tls_common::TlsStream;
use tokio_xmpp::jid::Jid;
use tokio_xmpp::xmlstream::{PendingFeaturesRecv, Timeouts};

/// The proxy answered the CONNECT with something other than success. Retrying will not help, so the login loop ends on it.
#[derive(Debug)]
pub(crate) struct ProxyRefused(pub u16);

impl std::fmt::Display for ProxyRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the proxy refused the CONNECT (status {})", self.0)
    }
}

impl std::error::Error for ProxyRefused {}

/// `HOST:PORT` or `http://HOST:PORT` (an IPv6 address in brackets) to host and port. Anything else is refused: another
/// scheme, a user name or password, a path, a port outside 1..=65535, spaces.
pub fn parse_proxy(raw: &str) -> Result<(String, u16), String> {
    let _ = raw;
    Err("not implemented".into())
}

/// Send `CONNECT host:port` over `io` and read the answer up to its blank line. After success the stream carries the tunnel.
pub(crate) async fn tunnel<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut S,
    host: &str,
    port: u16,
) -> io::Result<()> {
    let _ = (io, host, port);
    Ok(())
}

/// Direct TLS to `target`, through the CONNECT proxy at `proxy`.
#[derive(Debug, Clone)]
pub(crate) struct ProxyServerConnector {
    pub proxy: (String, u16),
    pub target: (String, u16),
}

impl ServerConnector for ProxyServerConnector {
    type Stream = BufStream<TlsStream<TcpStream>>;

    async fn connect(
        &self,
        jid: &Jid,
        ns: &'static str,
        timeouts: Timeouts,
    ) -> Result<(PendingFeaturesRecv<Self::Stream>, ChannelBinding), XmppError> {
        let _ = (jid, ns, timeouts);
        Err(XmppError::Io(io::Error::other("not implemented")))
    }
}

#[cfg(test)]
mod tests;
