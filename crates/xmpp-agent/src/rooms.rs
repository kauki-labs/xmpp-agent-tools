//! The rules of room mode that need no I/O: which room messages are for the agent, how many it accepts, and when it stops answering
//! other agents. Every function takes its clock and its state as arguments.

use std::collections::VecDeque;

use tokio::sync::mpsc::Sender;
use xmpp_agent_client::router::{Routed, route};
use xmpp_agent_xmpp::Event;

use crate::metrics::{Metrics, Scope};

/// The text the agent should act on for a room message, or `None` when the message is not for it and must never reach the model.
///
/// A message is for the agent when it names the agent's nickname (`nick: ...`, `nick, ...`, `nick ...` or `@nick` anywhere), or when
/// it is a command the router knows: a bridge command (`/stop`, `//stop`, `!stop`) or a command of the harness. A mention is taken off
/// the front. Plain text that does not name the agent is dropped, and so is an unknown `/name`: nothing answers noise in a room.
pub fn addressed(
    body: &str,
    nick: &str,
    harness_commands: &[&str],
    terminal_commands: &[&str],
) -> Option<String> {
    let text = body.trim();
    if let Some(rest) = strip_leading_mention(text, nick) {
        let rest = rest.trim();
        return (!rest.is_empty()).then(|| rest.to_owned());
    }
    if mentions_with_at(text, nick) {
        return Some(text.to_owned());
    }
    match route(text, harness_commands, terminal_commands) {
        Routed::Local(_) | Routed::Harness(_) => Some(text.to_owned()),
        Routed::Prompt(_) | Routed::Rejected(_) => None,
    }
}

/// A character that can continue a nickname: a mention ends before it is one of these.
fn is_nick_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// The text after a nickname at the start of `text` (`nick`, `@nick`), when the name is followed by the end, a space, `:` or `,`.
fn strip_leading_mention<'a>(text: &'a str, nick: &str) -> Option<&'a str> {
    if nick.is_empty() {
        return None;
    }
    let text = text.strip_prefix('@').unwrap_or(text);
    let head = text.get(..nick.len())?;
    if !head.eq_ignore_ascii_case(nick) {
        return None;
    }
    let rest = &text[nick.len()..];
    match rest.chars().next() {
        None => Some(rest),
        Some(':' | ',') => Some(&rest[1..]),
        Some(c) if c.is_whitespace() => Some(rest),
        Some(_) => None,
    }
}

/// Whether `@nick` appears anywhere as a whole word, so that "please ask @helper" reaches the agent.
fn mentions_with_at(text: &str, nick: &str) -> bool {
    if nick.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    let wanted = format!("@{}", nick.to_lowercase());
    let mut from = 0;
    while let Some(found) = lower[from..].find(&wanted) {
        let start = from + found;
        let end = start + wanted.len();
        let before_ok = lower[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !is_nick_char(c));
        let mut after = lower[end..].chars();
        let after_ok = match after.next() {
            None => true,
            // a full stop that ends a sentence is not part of the name: "thanks @helper."
            Some('.') => after.next().is_none_or(|c| !is_nick_char(c)),
            Some(c) => !is_nick_char(c),
        };
        if before_ok && after_ok {
            return true;
        }
        from = end;
    }
    false
}

/// Where an event of the chat connection goes in room mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route<'a> {
    /// To the loop of this room.
    Room(&'a str),
    /// To every room's loop: the connection changed.
    All,
    /// Nowhere: room mode takes nothing else, not even a direct message.
    Drop,
}

/// Where `event` goes, given the rooms that were joined. A room message goes to its room only when the room was joined; a change of the
/// connection goes to all; a direct message, a presence, a reaction and the rest are dropped.
pub fn route_event<'a>(event: &Event, rooms: &'a [String]) -> Route<'a> {
    match event {
        Event::Groupchat { room, .. } => rooms
            .iter()
            .find(|joined| *joined == room)
            .map_or(Route::Drop, |joined| Route::Room(joined)),
        Event::Reconnecting | Event::Reconnected { .. } | Event::Disconnected(_) => Route::All,
        Event::Chat { .. }
        | Event::Reaction { .. }
        | Event::ChatState { .. }
        | Event::Presence { .. } => Route::Drop,
    }
}

/// What became of an event handed to a room's inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The inbox took it.
    Sent,
    /// The inbox is full: the room's loop is behind. The event is dropped so that one slow room cannot hold up the others or the
    /// shutdown signal.
    Full,
    /// The room's loop is gone.
    Closed,
}

/// Hand `event` to a room's inbox without waiting.
pub fn deliver(inbox: &Sender<Event>, event: Event) -> Delivery {
    use tokio::sync::mpsc::error::TrySendError;
    match inbox.try_send(event) {
        Ok(()) => Delivery::Sent,
        Err(TrySendError::Full(_)) => Delivery::Full,
        Err(TrySendError::Closed(_)) => Delivery::Closed,
    }
}

/// The inbox of one room's loop, with the counters of that room.
#[derive(Debug)]
pub struct Inbox {
    pub room: String,
    pub tx: Sender<Event>,
    pub scope: Scope,
}

/// Hand `event` to the inboxes it belongs to, count what the process counts (a completed reconnect, once) and what became of each
/// delivery (a full inbox), and say what happened to each inbox that was tried.
pub fn route_to_inboxes(
    event: Event,
    rooms: &[String],
    inboxes: &[Inbox],
    metrics: &Metrics,
) -> Vec<(String, Delivery)> {
    metrics.event(&event);
    let send = |inbox: &Inbox, event: Event| {
        let delivery = deliver(&inbox.tx, event);
        inbox.scope.delivery(delivery);
        (inbox.room.clone(), delivery)
    };
    match route_event(&event, rooms) {
        Route::Room(room) => inboxes
            .iter()
            .find(|inbox| inbox.room == room)
            .map(|inbox| send(inbox, event))
            .into_iter()
            .collect(),
        Route::All => inboxes
            .iter()
            .map(|inbox| send(inbox, event.clone()))
            .collect(),
        Route::Drop => Vec::new(),
    }
}

/// Whether the account named by this JID is another agent: `bot-<name>` or `sbx-<id>-<epoch>`, the names the provisioner makes.
pub fn is_agent_jid(jid: &str) -> bool {
    let local = jid
        .split_once('@')
        .map_or("", |(local, _)| local)
        .to_ascii_lowercase();
    let run = |text: &str, max: usize, accept: fn(char) -> bool| {
        (1..=max).contains(&text.len()) && text.chars().all(accept)
    };
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    match (local.strip_prefix("bot-"), local.strip_prefix("sbx-")) {
        (Some(name), _) => run(name, 32, alnum),
        (_, Some(rest)) => match rest.rsplit_once('-') {
            Some((id, epoch)) => run(id, 40, alnum) && run(epoch, 12, |c| c.is_ascii_digit()),
            None => false,
        },
        _ => false,
    }
}

/// A sliding-window limit on the messages a room may give the agent.
#[derive(Debug, Clone)]
pub struct RateLimiter {
    max: u32,
    stamps: VecDeque<f64>,
}

/// The window of [`RateLimiter`], in seconds.
pub const WINDOW_SECS: f64 = 60.0;

impl RateLimiter {
    /// At most `max_per_minute` messages in any window of a minute. `max_per_minute` is at least 1; the settings guarantee it.
    pub fn new(max_per_minute: u32) -> Self {
        Self {
            max: max_per_minute,
            stamps: VecDeque::new(),
        }
    }

    /// Count a message at `now` (seconds, any origin) and say whether it is within the limit. A refused message is not counted.
    pub fn allow(&mut self, now: f64) -> bool {
        while self.stamps.front().is_some_and(|t| now - t >= WINDOW_SECS) {
            self.stamps.pop_front();
        }
        if self.stamps.len() >= self.max as usize {
            return false;
        }
        self.stamps.push_back(now);
        true
    }
}

/// A cap on the consecutive turns that other agents start in one room.
#[derive(Debug, Clone)]
pub struct TurnCap {
    cap: u32,
    consecutive: u32,
}

impl TurnCap {
    /// At most `cap` consecutive agent-started turns until a human speaks. `cap` is at least 1; the settings guarantee it.
    pub fn new(cap: u32) -> Self {
        Self {
            cap,
            consecutive: 0,
        }
    }

    /// What [`TurnCap::admit`] would answer, without counting: a human message may always start a turn, an agent message may while fewer
    /// than `cap` agent turns came in a row.
    pub fn would_admit(&self, from_agent: bool) -> bool {
        !from_agent || self.consecutive < self.cap
    }

    /// Whether a message may start a turn. A human message always may and resets the count; an agent message may while fewer than
    /// `cap` agent turns came in a row. A refused message is not counted.
    pub fn admit(&mut self, from_agent: bool) -> bool {
        if !from_agent {
            self.consecutive = 0;
            return true;
        }
        if self.consecutive >= self.cap {
            return false;
        }
        self.consecutive += 1;
        true
    }
}

#[cfg(test)]
mod tests;
