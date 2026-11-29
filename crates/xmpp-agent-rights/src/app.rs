//! Wiring: turn the settings, the secret files and the admin password into a service ready to listen.

use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use tokio_rustls::TlsAcceptor;
use xmpp_agent_provision::{OsSecrets, Provisioner, Secret, Site, XmppAdmin};

use crate::{
    Limits, ProvisionerBackend, Service, ServiceConfig, Settings, StderrAudit, XmppAffiliations,
    XmppSession, parse_tokens, tls_acceptor,
};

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
    settings: &Settings,
    password: &Secret,
    read_secret: impl Fn(&Path) -> io::Result<String>,
    read_public: impl Fn(&Path) -> io::Result<Vec<u8>>,
) -> Result<Prepared, String> {
    let unreadable =
        |key: &str, e: io::Error| format!("cannot read the file of {key} ({})", e.kind());
    let certificate =
        read_public(&settings.certificate).map_err(|e| unreadable("certificate", e))?;
    let key = read_secret(&settings.private_key).map_err(|e| unreadable("private_key", e))?;
    let acceptor = tls_acceptor(&certificate, key.as_bytes()).map_err(|e| {
        let which = match e {
            crate::TlsError::Certificate => "certificate is not a PEM certificate chain",
            crate::TlsError::Key => "private_key is not a PEM private key",
            crate::TlsError::Mismatch => "certificate and private_key do not belong together",
        };
        format!("{which}")
    })?;
    let tokens = read_secret(&settings.tokens).map_err(|e| unreadable("tokens", e))?;
    let verifier = parse_tokens(&tokens).map_err(|e| e.to_string())?;

    let site = |what: &str| {
        Site::new(&settings.domain).map_err(|_| format!("domain is not a plain host name ({what})"))
    };
    let admin = || {
        XmppAdmin::new(
            &settings.domain,
            &settings.admin_user,
            Secret::new(password.expose()),
            Some((settings.xmpp_host.clone(), settings.xmpp_port)),
        )
    };
    let backend = ProvisionerBackend::new(Provisioner::new(admin(), OsSecrets, site("backend")?));
    let session = XmppSession::new(
        &settings.domain,
        &settings.admin_user,
        Secret::new(password.expose()),
        Some((settings.xmpp_host.clone(), settings.xmpp_port)),
    );
    let service = Service::new(
        ServiceConfig {
            control_room: settings.control_room.clone(),
            domain: settings.domain.clone(),
        },
        Arc::new(verifier),
        Arc::new(XmppAffiliations::new(session)),
        Arc::new(backend),
        Arc::new(StderrAudit),
    )
    .map_err(|e| match e {
        crate::ConfigError::ControlRoom => {
            "control_room is not a bare org_ room JID (for example org_control@rooms.example.org)"
                .to_owned()
        }
        crate::ConfigError::Domain => "domain is not a plain host name".to_owned(),
    })?;
    Ok(Prepared {
        service,
        acceptor,
        limits: Limits {
            max_connections: settings.max_connections,
            ..Limits::standard()
        },
        listen: settings.listen,
    })
}

#[cfg(test)]
mod tests;
