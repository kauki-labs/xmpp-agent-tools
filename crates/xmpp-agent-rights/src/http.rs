//! HTTP over TLS: the glue between hyper and [`Service`].

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::{Body, Bytes};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::service::Service;

/// Limits that keep a slow or large caller from holding the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Most bytes of request body the service reads.
    pub max_body_bytes: usize,
    /// Longest wait for the TLS handshake and for the request head.
    pub head_timeout: Duration,
    /// Longest time one request may take from its head to its response.
    pub request_timeout: Duration,
}

impl Limits {
    /// 64 KiB of body, 10 s for the head, 30 s for a request.
    pub fn standard() -> Self {
        Self {
            max_body_bytes: 64 * 1024,
            head_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
        }
    }
}

/// Why the TLS certificate or key could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TlsError {
    /// The certificate chain is missing or not PEM.
    Certificate,
    /// The private key is missing or not PEM.
    Key,
    /// The key does not match the certificate, or is not usable.
    Mismatch,
}

impl std::fmt::Display for TlsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Certificate => "the certificate chain is missing or not PEM",
            Self::Key => "the private key is missing or not PEM",
            Self::Mismatch => "the private key is not usable with the certificate",
        })
    }
}

impl std::error::Error for TlsError {}

/// Build a TLS acceptor from a PEM certificate chain and a PEM private key.
pub fn tls_acceptor(_cert_pem: &[u8], _key_pem: &[u8]) -> Result<TlsAcceptor, TlsError> {
    Err(TlsError::Certificate)
}

/// Answer one HTTP request through the service.
pub async fn respond<B>(
    _service: &Service,
    _limits: &Limits,
    _request: hyper::Request<B>,
) -> hyper::Response<Full<Bytes>>
where
    B: Body + Unpin,
{
    hyper::Response::new(Full::new(Bytes::new()))
}

/// Accept TLS connections on `listener` and serve them until the listener fails.
pub async fn serve(
    _listener: TcpListener,
    _acceptor: TlsAcceptor,
    _service: Arc<Service>,
    _limits: Limits,
) -> io::Result<()> {
    Ok(())
}

/// The address a listener is bound to.
pub fn local_addr(listener: &TcpListener) -> io::Result<SocketAddr> {
    listener.local_addr()
}

#[cfg(test)]
mod tests;
