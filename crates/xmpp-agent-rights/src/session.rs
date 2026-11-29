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
pub(crate) fn kind(error: &Error) -> BackendErrorKind {
    match error {
        Error::Timeout(_) => BackendErrorKind::Timeout,
        Error::Server(text) if text == "ItemNotFound" => BackendErrorKind::NotFound,
        Error::Server(_) | Error::Auth(_) => BackendErrorKind::Refused,
        Error::InvalidArgument(_) | Error::Disconnected | Error::Http(_) | Error::Io(_) => {
            BackendErrorKind::Other
        }
    }
}

impl XmppSession {
    /// The logged-in client, connecting first when there is none. One login at a time: concurrent callers wait for it.
    async fn client(&self) -> Result<XmppClient, Error> {
        let mut slot = self.client.lock().await;
        if let Some(client) = slot.as_ref() {
            return Ok(client.clone());
        }
        let (client, mut events) = XmppClient::connect(Config {
            jid: self.jid.clone(),
            password: self.password.expose().to_owned(),
            server: self.server.clone(),
        })
        .await?;
        // The connection stalls when its event channel is full; the lookup has no use for the events.
        tokio::spawn(async move { while events.recv().await.is_some() {} });
        *slot = Some(client.clone());
        Ok(client)
    }
}

impl Ask for XmppSession {
    fn ask<'a>(&'a self, iq: Iq) -> BoxFuture<'a, Result<Iq, BackendError>> {
        Box::pin(async move {
            let client = self
                .client()
                .await
                .map_err(|e| BackendError::new(kind(&e)))?;
            match client.iq(iq).await {
                Ok(answer) => Ok(answer),
                Err(e) => {
                    if matches!(e, Error::Disconnected) {
                        *self.client.lock().await = None;
                    }
                    Err(BackendError::new(kind(&e)))
                }
            }
        })
    }
}

#[cfg(test)]
mod tests;
