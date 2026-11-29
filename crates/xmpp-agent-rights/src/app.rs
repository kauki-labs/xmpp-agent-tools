//! Wiring: turn the settings, the secret files and the admin password into a service ready to listen.

use std::io;
use std::net::SocketAddr;
use std::path::Path;

use tokio_rustls::TlsAcceptor;
use xmpp_agent_provision::Secret;

use crate::{Limits, Service, Settings};

/// Everything `serve` needs.
pub struct Prepared {
    /// The service.
    pub service: Service,
    /// The TLS side.
    pub acceptor: TlsAcceptor,
    /// The limits.
    pub limits: Limits,
    /// Where to listen.
    pub listen: SocketAddr,
}

/// Build the service. `read_secret` reads a file only its owner may read (the token file and the private key); `read_public` reads the
/// certificate. A failure names the setting, never the content of a file.
pub fn prepare(
    _settings: &Settings,
    _password: &Secret,
    _read_secret: impl Fn(&Path) -> io::Result<String>,
    _read_public: impl Fn(&Path) -> io::Result<Vec<u8>>,
) -> Result<Prepared, String> {
    Err("not implemented".to_owned())
}

#[cfg(test)]
mod tests;
