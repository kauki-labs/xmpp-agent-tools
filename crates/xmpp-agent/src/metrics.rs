//! Counters of a running agent, in the Prometheus text format, and the endpoint that serves them.
//!
//! Every label value comes from a closed set in this file or from the settings: a room JID the operator configured, a reason, a stop
//! reason mapped to one of six names. Nothing a person typed, no message body, no JID of a sender and no secret is ever a label. A
//! counter has no entry for a value that is not in its set, so there is nothing to grow without bound.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use xmpp_agent_approvals::{Behavior, Reason as ApprovalReason};
use xmpp_agent_xmpp::Event;

use crate::rooms::Delivery;

/// Why a message did not become a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dropped {
    /// A room message that does not name the agent and is not a command.
    NotAddressed,
    /// The sender is not allowed to talk to the agent, or the room hides the sender's real JID.
    SenderNotAllowed,
    /// The room is over its messages per minute.
    RateLimit,
    /// An agent account is over the cap of consecutive turns.
    TurnCap,
    /// The room's inbox was full when the event came in.
    InboxFull,
}

impl Dropped {
    const ALL: [Dropped; 5] = [
        Dropped::NotAddressed,
        Dropped::SenderNotAllowed,
        Dropped::RateLimit,
        Dropped::TurnCap,
        Dropped::InboxFull,
    ];

    fn label(self) -> &'static str {
        match self {
            Dropped::NotAddressed => "not_addressed",
            Dropped::SenderNotAllowed => "sender_not_allowed",
            Dropped::RateLimit => "rate_limit",
            Dropped::TurnCap => "turn_cap",
            Dropped::InboxFull => "inbox_full",
        }
    }
}

/// The stop reasons that get their own series; the agent chooses the text of a stop reason, so anything else is `other`.
const STOP_REASONS: [&str; 6] = [
    "end_turn",
    "max_tokens",
    "max_turn_requests",
    "refusal",
    "cancelled",
    "other",
];

/// The index in [`STOP_REASONS`] of an agent's stop reason.
fn stop_bucket(reason: &str) -> usize {
    STOP_REASONS
        .iter()
        .position(|known| *known == reason)
        .unwrap_or(STOP_REASONS.len() - 1)
}

/// The counters of one room, or of the one conversation of a direct-message agent (`room` is `None`).
#[derive(Debug, Default)]
struct Slot {
    room: Option<String>,
    started: AtomicU64,
    ended: [AtomicU64; STOP_REASONS.len()],
    asked: AtomicU64,
    approved: AtomicU64,
    denied: AtomicU64,
    timed_out: AtomicU64,
    dropped: [AtomicU64; Dropped::ALL.len()],
    acp_exits: AtomicU64,
    busy: AtomicU64,
}

#[derive(Debug, Default)]
struct Inner {
    slots: Vec<Slot>,
    reconnects: AtomicU64,
}

/// All the counters of one agent process. Cheap to clone; every clone is the same set.
#[derive(Debug, Clone)]
pub struct Metrics {
    inner: Arc<Inner>,
}

/// A handle on the counters of one room. A handle from [`Metrics::scope`] for a room that is not configured counts nothing, and so
/// does [`Scope::none`].
#[derive(Debug, Clone, Default)]
pub struct Scope {
    metrics: Option<(Arc<Inner>, usize)>,
}

impl Metrics {
    /// The counters for `rooms`, the room JIDs of the settings. With no rooms, the one series set of a direct-message agent.
    pub fn new(rooms: &[String]) -> Self {
        let slots = if rooms.is_empty() {
            vec![Slot::default()]
        } else {
            rooms
                .iter()
                .map(|room| Slot {
                    room: Some(room.to_lowercase()),
                    ..Slot::default()
                })
                .collect()
        };
        Self {
            inner: Arc::new(Inner {
                slots,
                reconnects: AtomicU64::new(0),
            }),
        }
    }

    /// The handle for `room`; `None` is the direct-message agent. A room that was not configured gets a handle that counts nothing.
    pub fn scope(&self, room: Option<&str>) -> Scope {
        let wanted = room.map(str::to_lowercase);
        let found = self.inner.slots.iter().position(|s| s.room == wanted);
        Scope {
            metrics: found.map(|index| (self.inner.clone(), index)),
        }
    }

    /// Count a change of the connection once for the process: a completed reconnect.
    pub fn event(&self, event: &Event) {
        let _ = event;
    }

    /// The text of the endpoint, Prometheus format 0.0.4.
    pub fn render(&self) -> String {
        String::new()
    }
}

impl Scope {
    /// A handle that counts nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// A prompt reached the agent.
    pub fn turn_started(&self) {}

    /// A turn ended with the agent's `stop_reason`, which is mapped to a closed set.
    pub fn turn_ended(&self, stop_reason: &str) {
        let _ = stop_reason;
    }

    /// A human was asked to decide a request.
    pub fn approval_asked(&self) {}

    /// A request got its decision.
    pub fn approval_decided(&self, behavior: Behavior, reason: ApprovalReason) {
        let _ = (behavior, reason);
    }

    /// A message was dropped for `why`.
    pub fn dropped(&self, why: Dropped) {
        let _ = why;
    }

    /// What became of an event handed to the room's inbox: a full inbox is a drop.
    pub fn delivery(&self, delivery: Delivery) {
        let _ = delivery;
    }

    /// The agent process of this room ended.
    pub fn acp_exit(&self) {}

    /// Whether a turn is open in this room now.
    pub fn set_busy(&self, busy: bool) {
        let _ = busy;
    }

    /// Count a completed reconnect, for a loop that serves direct messages.
    pub fn event(&self, event: &Event) {
        let _ = event;
    }
}

/// Serve [`Metrics::render`] on `listener` until the task is dropped: `GET /metrics` answers, anything else is refused.
pub async fn serve(listener: tokio::net::TcpListener, metrics: Metrics) {
    let _ = (listener, metrics);
}

/// The address of the endpoint from the settings, or why it cannot be used: an IP and a port, no wildcard, no port 0.
pub fn parse_listen(text: &str) -> Result<SocketAddr, String> {
    text.parse().map_err(|_| String::new())
}

#[cfg(test)]
mod tests;
