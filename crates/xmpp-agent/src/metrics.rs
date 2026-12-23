//! Counters of a running agent, in the Prometheus text format, and the endpoint that serves them.
//!
//! Every label value comes from a closed set in this file or from the settings: a room JID the operator configured, a reason, a stop
//! reason mapped to one of six names. Nothing a person typed, no message body, no JID of a sender and no secret is ever a label. A
//! counter has no entry for a value that is not in its set, so there is nothing to grow without bound.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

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

/// Comms MCP tool name (closed set for `xmppagent_comms_calls_total`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommsTool {
    AskAdvisor,
    Escalate,
    Discuss,
}

impl CommsTool {
    pub const ALL: [CommsTool; 3] = [
        CommsTool::AskAdvisor,
        CommsTool::Escalate,
        CommsTool::Discuss,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CommsTool::AskAdvisor => "ask_advisor",
            CommsTool::Escalate => "escalate",
            CommsTool::Discuss => "discuss",
        }
    }

    fn index(self) -> usize {
        match self {
            CommsTool::AskAdvisor => 0,
            CommsTool::Escalate => 1,
            CommsTool::Discuss => 2,
        }
    }
}

/// Comms MCP call outcome (closed set for `xmppagent_comms_calls_total`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommsOutcome {
    Ok,
    Refused,
    Timeout,
    RateLimited,
}

impl CommsOutcome {
    pub const ALL: [CommsOutcome; 4] = [
        CommsOutcome::Ok,
        CommsOutcome::Refused,
        CommsOutcome::Timeout,
        CommsOutcome::RateLimited,
    ];

    pub fn label(self) -> &'static str {
        match self {
            CommsOutcome::Ok => "ok",
            CommsOutcome::Refused => "refused",
            CommsOutcome::Timeout => "timeout",
            CommsOutcome::RateLimited => "rate_limited",
        }
    }

    fn index(self) -> usize {
        match self {
            CommsOutcome::Ok => 0,
            CommsOutcome::Refused => 1,
            CommsOutcome::Timeout => 2,
            CommsOutcome::RateLimited => 3,
        }
    }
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
    comms: [[AtomicU64; CommsOutcome::ALL.len()]; CommsTool::ALL.len()],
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

    /// The counters for hybrid (`both`) mode: one unlabeled direct-message series set plus one labeled series set per room.
    pub fn new_both(rooms: &[String]) -> Self {
        let mut slots = Vec::with_capacity(rooms.len() + 1);
        slots.push(Slot::default());
        for room in rooms {
            slots.push(Slot {
                room: Some(room.to_lowercase()),
                ..Slot::default()
            });
        }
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
        count_reconnect(&self.inner, event);
    }

    /// The text of the endpoint, Prometheus format 0.0.4. Every series is there from the start, at zero, so a rate has a first sample.
    pub fn render(&self) -> String {
        let slots = &self.inner.slots;
        let mut out = String::new();
        let mut family =
            |name: &str, kind: &str, help: &str, lines: &mut dyn FnMut(&mut String)| {
                out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
                lines(&mut out);
            };
        let simple = |name: &'static str, read: fn(&Slot) -> &AtomicU64| {
            move |out: &mut String| {
                for slot in slots {
                    line(out, name, slot, None, read(slot));
                }
            }
        };
        family(
            "xmppagent_turns_started_total",
            "counter",
            "Prompts that reached the agent.",
            &mut simple("xmppagent_turns_started_total", |s| &s.started),
        );
        family(
            "xmppagent_turns_ended_total",
            "counter",
            "Turns that ended, by the stop reason of the agent (unknown ones are other).",
            &mut |out| {
                for slot in slots {
                    for (index, reason) in STOP_REASONS.iter().enumerate() {
                        let label = ("stop_reason", *reason);
                        line(
                            out,
                            "xmppagent_turns_ended_total",
                            slot,
                            Some(label),
                            &slot.ended[index],
                        );
                    }
                }
            },
        );
        family(
            "xmppagent_approvals_asked_total",
            "counter",
            "Approvals asked of a human.",
            &mut simple("xmppagent_approvals_asked_total", |s| &s.asked),
        );
        family(
            "xmppagent_approvals_approved_total",
            "counter",
            "Approvals that were allowed.",
            &mut simple("xmppagent_approvals_approved_total", |s| &s.approved),
        );
        family(
            "xmppagent_approvals_denied_total",
            "counter",
            "Approvals that were denied, for any reason but a timeout.",
            &mut simple("xmppagent_approvals_denied_total", |s| &s.denied),
        );
        family(
            "xmppagent_approvals_timed_out_total",
            "counter",
            "Approvals that nobody answered in time.",
            &mut simple("xmppagent_approvals_timed_out_total", |s| &s.timed_out),
        );
        family(
            "xmppagent_messages_dropped_total",
            "counter",
            "Messages that did not become a turn, by reason.",
            &mut |out| {
                for slot in slots {
                    for (index, why) in Dropped::ALL.iter().enumerate() {
                        let label = ("reason", why.label());
                        line(
                            out,
                            "xmppagent_messages_dropped_total",
                            slot,
                            Some(label),
                            &slot.dropped[index],
                        );
                    }
                }
            },
        );
        family(
            "xmppagent_reconnects_total",
            "counter",
            "Reconnects of the chat connection.",
            &mut |out| {
                let count = self.inner.reconnects.load(Ordering::Relaxed);
                out.push_str(&format!("xmppagent_reconnects_total {count}\n"));
            },
        );
        family(
            "xmppagent_acp_exits_total",
            "counter",
            "Times the agent process ended.",
            &mut simple("xmppagent_acp_exits_total", |s| &s.acp_exits),
        );
        family(
            "xmppagent_busy_sessions",
            "gauge",
            "Sessions with a turn open now.",
            &mut simple("xmppagent_busy_sessions", |s| &s.busy),
        );
        family(
            "xmppagent_comms_calls_total",
            "counter",
            "Comms MCP tool calls in wrapper mode, by tool and outcome.",
            &mut |out| {
                for slot in slots {
                    for tool in CommsTool::ALL {
                        for outcome in CommsOutcome::ALL {
                            line_pairs(
                                out,
                                "xmppagent_comms_calls_total",
                                slot,
                                &[("tool", tool.label()), ("outcome", outcome.label())],
                                &slot.comms[tool.index()][outcome.index()],
                            );
                        }
                    }
                }
            },
        );
        out
    }
}

/// One series: `name{room="..",extra="..."} value`.
fn line(out: &mut String, name: &str, slot: &Slot, extra: Option<(&str, &str)>, value: &AtomicU64) {
    match extra {
        Some(pair) => line_pairs(out, name, slot, &[pair], value),
        None => line_pairs(out, name, slot, &[], value),
    }
}

fn line_pairs(
    out: &mut String,
    name: &str,
    slot: &Slot,
    extras: &[(&str, &str)],
    value: &AtomicU64,
) {
    let mut labels: Vec<String> = Vec::new();
    if let Some(room) = &slot.room {
        labels.push(format!("room=\"{}\"", escape(room)));
    }
    for (key, text) in extras {
        labels.push(format!("{key}=\"{}\"", escape(text)));
    }
    let labels = if labels.is_empty() {
        String::new()
    } else {
        format!("{{{}}}", labels.join(","))
    };
    out.push_str(&format!(
        "{name}{labels} {}\n",
        value.load(Ordering::Relaxed)
    ));
}

/// A label value in the text format: backslash, quote and newline are escaped.
fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn count_reconnect(inner: &Inner, event: &Event) {
    if matches!(event, Event::Reconnected { .. }) {
        inner.reconnects.fetch_add(1, Ordering::Relaxed);
    }
}

impl Scope {
    /// A handle that counts nothing.
    pub fn none() -> Self {
        Self::default()
    }

    /// Return `true` when this scope is bound to a live metrics slot.
    pub fn is_active(&self) -> bool {
        self.metrics.is_some()
    }

    fn slot(&self) -> Option<&Slot> {
        self.metrics
            .as_ref()
            .map(|(inner, index)| &inner.slots[*index])
    }

    /// A prompt reached the agent.
    pub fn turn_started(&self) {
        if let Some(slot) = self.slot() {
            slot.started.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A turn ended with the agent's `stop_reason`, which is mapped to a closed set.
    pub fn turn_ended(&self, stop_reason: &str) {
        if let Some(slot) = self.slot() {
            slot.ended[stop_bucket(stop_reason)].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A human was asked to decide a request.
    pub fn approval_asked(&self) {
        if let Some(slot) = self.slot() {
            slot.asked.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A request got its decision: allowed, timed out, or denied for any other reason.
    pub fn approval_decided(&self, behavior: Behavior, reason: ApprovalReason) {
        let Some(slot) = self.slot() else { return };
        let counter = match (behavior, reason) {
            (Behavior::Allow, _) => &slot.approved,
            (Behavior::Deny, ApprovalReason::Timeout) => &slot.timed_out,
            (Behavior::Deny, _) => &slot.denied,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// A message was dropped for `why`.
    pub fn dropped(&self, why: Dropped) {
        if let Some(slot) = self.slot() {
            let index = Dropped::ALL.iter().position(|d| *d == why).unwrap_or(0);
            slot.dropped[index].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// What became of an event handed to the room's inbox: a full inbox is a drop.
    pub fn delivery(&self, delivery: Delivery) {
        if delivery == Delivery::Full {
            self.dropped(Dropped::InboxFull);
        }
    }

    /// The agent process of this room ended.
    pub fn acp_exit(&self) {
        if let Some(slot) = self.slot() {
            slot.acp_exits.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Whether a turn is open in this room now.
    pub fn set_busy(&self, busy: bool) {
        if let Some(slot) = self.slot() {
            slot.busy.store(u64::from(busy), Ordering::Relaxed);
        }
    }

    /// Count a comms MCP tool call by tool name and outcome.
    pub fn comms_call(&self, tool: CommsTool, outcome: CommsOutcome) {
        if let Some(slot) = self.slot() {
            slot.comms[tool.index()][outcome.index()].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Count a completed reconnect, for a loop that serves direct messages.
    pub fn event(&self, event: &Event) {
        if let Some((inner, _)) = &self.metrics {
            count_reconnect(inner, event);
        }
    }
}

/// The longest request head the endpoint reads, and the longest it waits for one.
const REQUEST_MAX: usize = 4096;
const REQUEST_WAIT: Duration = Duration::from_secs(5);

/// Connections the endpoint serves at once; a client over the cap is closed unanswered.
pub const MAX_CONNECTIONS: usize = 16;

/// Serve [`Metrics::render`] on `listener` until the task is dropped: `GET /metrics` answers, anything else is refused. Every
/// connection is read once, answered once and closed.
pub async fn serve(listener: TcpListener, metrics: Metrics) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // a failed accept (out of file descriptors, a reset) must not end the endpoint, nor spin
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        // over the cap the stream is dropped, which closes it unanswered
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let metrics = metrics.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let _ = timeout(REQUEST_WAIT, answer(stream, &metrics)).await;
        });
    }
}

async fn answer(mut stream: TcpStream, metrics: &Metrics) {
    let mut head = Vec::new();
    let mut chunk = [0u8; 512];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        if head.len() >= REQUEST_MAX {
            return;
        }
        match stream.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => head.extend_from_slice(&chunk[..n]),
        }
    }
    let reply = reply_to(&head, metrics);
    let _ = stream.write_all(reply.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn reply_to(head: &[u8], metrics: &Metrics) -> String {
    let first = head
        .split(|b| *b == b'\n')
        .next()
        .map(|l| String::from_utf8_lossy(l).trim_end().to_owned())
        .unwrap_or_default();
    let mut parts = first.split(' ');
    let (method, path, version) = (parts.next(), parts.next(), parts.next());
    let status = match (method, path, version, parts.next()) {
        (Some(m), Some(p), Some(v), None) if v.starts_with("HTTP/1.") && !m.is_empty() => {
            if m != "GET" {
                "405 Method Not Allowed"
            } else if p != "/metrics" {
                "404 Not Found"
            } else {
                let body = metrics.render();
                return format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        }
        _ => "400 Bad Request",
    };
    format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
}

/// The address of the endpoint from the settings, or why it cannot be used: an IP and a port, no wildcard, no port 0.
pub fn parse_listen(text: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = text
        .parse()
        .map_err(|_| "use an IP address and a port, like 127.0.0.1:9464".to_owned())?;
    // `::ffff:0.0.0.0` is the IPv4 wildcard in IPv6 clothes
    if address.ip().to_canonical().is_unspecified() {
        return Err(
            "a wildcard address is refused: name the interface the scraper reaches".to_owned(),
        );
    }
    if address.port() == 0 {
        return Err("port 0 is refused: the scraper needs a fixed port".to_owned());
    }
    Ok(address)
}

#[cfg(test)]
mod tests;
