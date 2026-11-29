//! The chat side as a trait, so the loop is tested without a server.

use std::fmt;
use std::future::Future;

use xmpp_agent_xmpp::XmppClient;

/// A send that failed. The text holds no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatError(pub String);

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ChatError {}

/// What the loop needs from the chat connection.
pub trait Chat: Send + Sync + 'static {
    /// Send a one-to-one message to a bare JID.
    fn send(&self, to: &str, body: &str) -> impl Future<Output = Result<(), ChatError>> + Send;

    /// Send a chat state (`composing`, `active`, ...) to a bare JID.
    fn state(&self, to: &str, state: &str) -> impl Future<Output = Result<(), ChatError>> + Send;
}

impl Chat for XmppClient {
    async fn send(&self, to: &str, body: &str) -> Result<(), ChatError> {
        self.send_chat(to, body)
            .await
            .map(|_| ())
            .map_err(|e| ChatError(e.to_string()))
    }

    async fn state(&self, to: &str, state: &str) -> Result<(), ChatError> {
        self.chat_state(to, state)
            .await
            .map_err(|e| ChatError(e.to_string()))
    }
}

/// The chat side of one room: every message goes to the room as a groupchat message, whatever `to` names, and a chat state is not
/// sent. The loop of a room names the room as `to`.
#[derive(Clone)]
pub struct RoomChat {
    client: XmppClient,
}

impl RoomChat {
    /// Send through this connection.
    pub fn new(client: XmppClient) -> Self {
        Self { client }
    }
}

impl Chat for RoomChat {
    async fn send(&self, to: &str, body: &str) -> Result<(), ChatError> {
        self.client
            .send_groupchat(to, body)
            .await
            .map(|_| ())
            .map_err(|e| ChatError(e.to_string()))
    }

    async fn state(&self, _to: &str, _state: &str) -> Result<(), ChatError> {
        Ok(())
    }
}
