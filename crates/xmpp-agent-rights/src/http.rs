//! HTTP over TLS: the glue between hyper and [`Service`].

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::StatusCode;
use hyper::body::{Body, Bytes, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::{TokioIo, TokioTimer};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;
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
    /// Most connections served at once; a further one is closed at once.
    pub max_connections: usize,
}

impl Limits {
    /// 64 KiB of body, 10 s for the head, 30 s for a request, 256 connections.
    pub fn standard() -> Self {
        Self {
            max_body_bytes: 64 * 1024,
            head_timeout: Duration::from_secs(10),
            request_timeout: Duration::from_secs(30),
            max_connections: 256,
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
pub fn tls_acceptor(cert_pem: &[u8], key_pem: &[u8]) -> Result<TlsAcceptor, TlsError> {
    let certificates: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
        .collect::<Result<_, _>>()
        .map_err(|_| TlsError::Certificate)?;
    if certificates.is_empty() {
        return Err(TlsError::Certificate);
    }
    let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|_| TlsError::Key)?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| TlsError::Mismatch)?
        .with_no_client_auth()
        .with_single_cert(certificates, key)
        .map_err(|_| TlsError::Mismatch)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// Answer one HTTP request through the service. A body over the limit is `413` before anything else, so a caller with no token
/// costs one header read.
pub async fn respond<B>(
    service: &Service,
    limits: &Limits,
    request: hyper::Request<B>,
) -> hyper::Response<Full<Bytes>>
where
    B: Body + Unpin,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (parts, body) = request.into_parts();
    let limit = limits.max_body_bytes;
    if body.size_hint().lower() > limit as u64 {
        return reply(
            413,
            r#"{"error":"request body too large"}"#.to_owned(),
            false,
        );
    }
    let bytes = match Limited::new(body, limit).collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(error) => {
            return match error.downcast_ref::<LengthLimitError>() {
                Some(_) => reply(
                    413,
                    r#"{"error":"request body too large"}"#.to_owned(),
                    false,
                ),
                None => reply(
                    400,
                    r#"{"error":"the request body could not be read"}"#.to_owned(),
                    false,
                ),
            };
        }
    };
    let mut authorizations = parts.headers.get_all(header::AUTHORIZATION).iter();
    let authorization = match (authorizations.next(), authorizations.next()) {
        (Some(value), None) => value.to_str().ok().map(str::to_owned),
        _ => None,
    };
    let core = crate::service::Request {
        method: parts.method.as_str().to_owned(),
        path: parts.uri.path().to_owned(),
        authorization,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    };
    let response = service.handle(&core).await;
    reply(response.status, response.body, response.www_authenticate)
}

fn reply(status: u16, body: String, www_authenticate: bool) -> hyper::Response<Full<Bytes>> {
    let mut response = hyper::Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if www_authenticate {
        headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    }
    response
}

/// Accept TLS connections on `listener` and serve them until the listener fails.
pub async fn serve(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    service: Arc<Service>,
    limits: Limits,
) -> io::Result<()> {
    let places = Arc::new(Semaphore::new(limits.max_connections));
    loop {
        let (stream, _) = listener.accept().await?;
        // A full house closes the new connection at once, before any TLS work.
        let Ok(place) = Arc::clone(&places).try_acquire_owned() else {
            continue;
        };
        let (acceptor, service) = (acceptor.clone(), Arc::clone(&service));
        tokio::spawn(async move {
            connection(stream, acceptor, service, limits).await;
            drop(place);
        });
    }
}

async fn connection(
    stream: TcpStream,
    acceptor: TlsAcceptor,
    service: Arc<Service>,
    limits: Limits,
) {
    let Ok(Ok(tls)) = timeout(limits.head_timeout, acceptor.accept(stream)).await else {
        return;
    };
    let handler = service_fn(move |request: hyper::Request<Incoming>| {
        let service = Arc::clone(&service);
        async move {
            let answered =
                timeout(limits.request_timeout, respond(&service, &limits, request)).await;
            Ok::<_, Infallible>(answered.unwrap_or_else(|_| {
                reply(
                    503,
                    r#"{"error":"the request took too long"}"#.to_owned(),
                    false,
                )
            }))
        }
    });
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.head_timeout)
        .serve_connection(TokioIo::new(tls), handler)
        .await;
}

/// The address a listener is bound to.
pub fn local_addr(listener: &TcpListener) -> io::Result<SocketAddr> {
    listener.local_addr()
}

#[cfg(test)]
mod tests;
