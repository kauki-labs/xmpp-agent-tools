//! The rules of room mode that need no I/O: which room messages are for the agent, how many it accepts, and when it stops answering
//! other agents. Every function takes its clock and its state as arguments.

use std::collections::VecDeque;

use xmpp_agent_client::router::{Routed, route};

/// The text the agent should act on for a room message, or `None` when the message is not for it and must never reach the model.
///
/// A message is for the agent when it names the agent's nickname (`nick: ...`, `nick, ...`, `nick ...` or `@nick` anywhere), or when
/// it is a command the router knows: a bridge command (`/stop`, `//stop`, `!stop`) or a command of the harness. A mention is taken off
/// the front. Plain text that does not name the agent is dropped, and so is an unknown `/name`: nothing answers noise in a room.
pub fn addressed(
    _body: &str,
    _nick: &str,
    _harness_commands: &[&str],
    _terminal_commands: &[&str],
) -> Option<String> {
    let _ = route as fn(&str, &[&str], &[&str]) -> Routed;
    None
}

/// Whether the account named by this JID is another agent: `bot-<name>` or `sbx-<id>-<epoch>`, the names the provisioner makes.
pub fn is_agent_jid(_jid: &str) -> bool {
    false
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
    pub fn allow(&mut self, _now: f64) -> bool {
        let _ = (&self.max, &self.stamps);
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

    /// Whether a message may start a turn. A human message always may and resets the count; an agent message may while fewer than
    /// `cap` agent turns came in a row. A refused message is not counted.
    pub fn admit(&mut self, _from_agent: bool) -> bool {
        let _ = (self.cap, self.consecutive);
        true
    }
}

#[cfg(test)]
mod tests;
