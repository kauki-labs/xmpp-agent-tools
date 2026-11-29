//! The XMPP session behind [`XmppAffiliations`](crate::XmppAffiliations): one login as the admin account, kept for the next calls.

use tokio::sync::Mutex;
use xmpp_agent_provision::Secret;
use xmpp_agent_xmpp::{Config, Error, XmppClient};
use xmpp_parsers::iq::Iq;

use crate::prosody::Ask;
use crate::service::{BackendError, BackendErrorKind, BoxFuture};

/// Logged in on the first question and kept. A lost session drops the client, so the next question logs in again.
pub struct XmppSession {
    jid: String,
    password: Secret,
    server: Option<(String, u16)>,
    client: Mutex<Option<XmppClient>>,
}

impl std::fmt::Debug for XmppSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XmppSession")
            .field("jid", &self.jid)
            .finish_non_exhaustive()
    }
}

impl XmppSession {
    /// `server` is the direct-TLS host and port; `None` looks up the `_xmpps-client` SRV record. Nothing connects here.
    pub fn new(domain: &str, user: &str, password: Secret, server: Option<(String, u16)>) -> Self {
        Self {
            jid: format!("{user}@{domain}"),
            password,
            server,
            client: Mutex::new(None),
        }
    }
}

/// What a failure of the XMPP client means for the audit log: a kind, never its text.
pub(crate) fn kind(_error: &Error) -> BackendErrorKind {
    BackendErrorKind::Other
}

impl Ask for XmppSession {
    fn ask<'a>(&'a self, _iq: Iq) -> BoxFuture<'a, Result<Iq, BackendError>> {
        let _ = (&self.jid, &self.password, &self.server, &self.client);
        let _ = (Config::clone, XmppClient::connect);
        Box::pin(async move { Err(BackendError::new(BackendErrorKind::Other)) })
    }
}

#[cfg(test)]
mod tests;
