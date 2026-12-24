//! The chat side as a trait, so the loop is tested without a server.

use std::collections::HashSet;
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

/// Target classifier shared by [`HybridChat`] so routing rules stay pure and unit-testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomSet {
    rooms: HashSet<String>,
}

impl RoomSet {
    /// Build a case-insensitive set of joined bare room JIDs.
    pub fn new(rooms: &[String]) -> Self {
        Self {
            rooms: rooms.iter().map(|room| room.to_lowercase()).collect(),
        }
    }

    /// Return `true` when `target` matches one of the joined rooms.
    pub fn contains(&self, target: &str) -> bool {
        self.rooms.contains(&target.to_lowercase())
    }
}

/// The chat side when serving both direct messages and rooms: messages to a joined room go as
/// groupchat (with chat states suppressed), and all other targets go as one-to-one chat messages.
#[derive(Clone)]
pub struct HybridChat {
    client: XmppClient,
    rooms: RoomSet,
}

impl HybridChat {
    /// Route messages to `rooms` as groupchat and every other target as a direct message.
    pub fn new(client: XmppClient, rooms: &[String]) -> Self {
        Self {
            client,
            rooms: RoomSet::new(rooms),
        }
    }

    /// Return `true` when `to` is routed as a MUC room rather than a direct message.
    pub fn is_room(&self, to: &str) -> bool {
        self.rooms.contains(to)
    }
}

impl Chat for HybridChat {
    async fn send(&self, to: &str, body: &str) -> Result<(), ChatError> {
        if self.is_room(to) {
            self.client
                .send_groupchat(to, body)
                .await
                .map(|_| ())
                .map_err(|e| ChatError(e.to_string()))
        } else {
            self.client
                .send_chat(to, body)
                .await
                .map(|_| ())
                .map_err(|e| ChatError(e.to_string()))
        }
    }

    async fn state(&self, to: &str, state: &str) -> Result<(), ChatError> {
        if self.is_room(to) {
            return Ok(());
        }
        self.client
            .chat_state(to, state)
            .await
            .map_err(|e| ChatError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::RoomSet;

    #[test]
    fn room_set_should_match_joined_rooms_case_insensitively_and_reject_direct_jids() {
        let set = RoomSet::new(&[
            "Plans@Rooms.Chat.Example.Org".to_owned(),
            "lab@rooms.chat.example.org".to_owned(),
        ]);
        assert!(set.contains("plans@rooms.chat.example.org"));
        assert!(set.contains("LAB@ROOMS.CHAT.EXAMPLE.ORG"));
        assert!(!set.contains("alice@chat.example.org"));
        assert!(!set.contains("other@rooms.chat.example.org"));
    }
}
