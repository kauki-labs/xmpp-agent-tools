//! Reaching the server through an HTTP CONNECT proxy, for a host with no network of its own (a sandy microVM reaches the
//! world only through a relay on `127.0.0.1` that speaks CONNECT).
//!
//! The proxy is a transport only: the TLS handshake and the certificate check run end to end with the server, against the
//! JID's domain, so the proxy sees ciphertext. Nothing here reads the environment: the proxy is named explicitly, and a bad
//! name is refused, never ignored.

use std::borrow::Cow;
use std::io;
use std::time::Duration;

use sasl::common::ChannelBinding;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufStream};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_xmpp::Error as XmppError;
use tokio_xmpp::connect::ServerConnector;
use tokio_xmpp::connect::tls_common::{TlsStream, establish_tls_connection};
use tokio_xmpp::jid::Jid;
use tokio_xmpp::xmlstream::{PendingFeaturesRecv, StreamHeader, Timeouts, initiate_stream};

/// The proxy answered the CONNECT with something other than success. Retrying will not help, so the login loop ends on it.
#[derive(Debug)]
pub(crate) struct ProxyRefused(pub u16);

impl std::fmt::Display for ProxyRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the proxy refused the CONNECT (status {})", self.0)
    }
}

impl std::error::Error for ProxyRefused {}

/// The longest answer head read from a proxy. A head that goes on is refused, not buffered.
const MAX_HEAD: usize = 8192;
/// The longest the TCP connect to the proxy and its CONNECT answer may take together.
const STEP_TIMEOUT: Duration = Duration::from_secs(15);

/// `HOST:PORT` or `http://HOST:PORT` (an IPv6 address in brackets) to host and port. Anything else is refused: another
/// scheme, a user name or password, a path, a port outside 1..=65535, spaces. The message never repeats the value, which
/// may hold a password.
pub fn parse_proxy(raw: &str) -> Result<(String, u16), String> {
    let bad = |why: &str| format!("a proxy is HOST:PORT or http://HOST:PORT: {why}");
    let rest = match raw.strip_prefix("http://") {
        Some(rest) => rest,
        None if raw.contains("://") => return Err(bad("only http:// is supported")),
        None => raw,
    };
    if rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad("no spaces or control characters"));
    }
    if rest.contains(['@', '/', '?', '#']) {
        return Err(bad("no user name, password or path"));
    }
    let (host, port) = match rest.strip_prefix('[') {
        Some(v6) => v6
            .split_once("]:")
            .ok_or_else(|| bad("an IPv6 address needs [..]:PORT"))?,
        None => rest
            .rsplit_once(':')
            .filter(|(host, _)| !host.contains(':'))
            .ok_or_else(|| bad("a host and a port"))?,
    };
    if host.is_empty() {
        return Err(bad("the host is empty"));
    }
    match port.parse::<u16>() {
        Ok(port) if port != 0 => Ok((host.to_owned(), port)),
        _ => Err(bad("the port must be 1 to 65535")),
    }
}

/// A server name safe to put in a request line and a `Host` header: no space, control character or delimiter that could
/// start another header or change the target.
pub(crate) fn check_target(host: &str) -> Result<(), String> {
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/@?#[]".contains(c))
    {
        return Err(
            "the server name is empty or holds a space, control character or delimiter".into(),
        );
    }
    Ok(())
}

/// The refusal inside an `io::Error` made by [`tunnel`], if that is what it holds.
pub(crate) fn refusal(e: &io::Error) -> Option<&ProxyRefused> {
    e.get_ref()
        .and_then(|inner| inner.downcast_ref::<ProxyRefused>())
}

/// Send `CONNECT host:port` over `io` and read the answer up to its blank line. After a 200 the stream carries the tunnel and
/// not one byte past the blank line was read. Any other status is a [`ProxyRefused`]; an answer that is not an HTTP/1.x
/// status line, is cut short or is longer than [`MAX_HEAD`] is an error that is not.
pub(crate) async fn tunnel<S: AsyncRead + AsyncWrite + Unpin>(
    io: &mut S,
    host: &str,
    port: u16,
) -> io::Result<()> {
    check_target(host).map_err(|why| io::Error::new(io::ErrorKind::InvalidInput, why))?;
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    io.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
        .await?;
    io.flush().await?;
    // one byte at a time: a read of more could swallow the first bytes of the tunnel
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() >= MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the proxy answer is longer than 8 KiB",
            ));
        }
        if io.read(&mut byte).await? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the proxy closed the connection before it answered",
            ));
        }
        head.push(byte[0]);
    }
    match status(&head) {
        Some(200) => Ok(()),
        Some(other) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            ProxyRefused(other),
        )),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the proxy did not answer with an HTTP/1.x status line",
        )),
    }
}

/// The status of an `HTTP/1.0 NNN ..` or `HTTP/1.1 NNN ..` line.
fn status(head: &[u8]) -> Option<u16> {
    let line = head.split(|b| *b == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?.trim_end_matches('\r');
    let rest = line
        .strip_prefix("HTTP/1.1 ")
        .or_else(|| line.strip_prefix("HTTP/1.0 "))?;
    let (code, tail) = rest.split_at_checked(3)?;
    if !code.bytes().all(|b| b.is_ascii_digit()) || !(tail.is_empty() || tail.starts_with(' ')) {
        return None;
    }
    code.parse().ok()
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
        let open = async {
            let mut tcp = TcpStream::connect((self.proxy.0.as_str(), self.proxy.1)).await?;
            tunnel(&mut tcp, &self.target.0, self.target.1).await?;
            Ok::<_, io::Error>(tcp)
        };
        let tcp = timeout(STEP_TIMEOUT, open).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "the proxy did not open the tunnel in time",
            )
        })??;
        // the handshake and the certificate check run end to end with the server, against the JID's domain
        let (tls, channel_binding) = establish_tls_connection(tcp, jid.domain().as_str()).await?;
        Ok((
            initiate_stream(
                BufStream::new(tls),
                ns,
                StreamHeader {
                    to: Some(Cow::Borrowed(jid.domain().as_str())),
                    // as the direct connector: some servers need `from` to offer SASL2
                    from: Some(Cow::Borrowed(jid.to_bare().as_str())),
                    id: None,
                },
                timeouts,
            )
            .await?,
            channel_binding,
        ))
    }
}

#[cfg(test)]
mod tests;
