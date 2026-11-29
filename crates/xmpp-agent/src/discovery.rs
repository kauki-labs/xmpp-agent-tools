//! Live discovery: what the logged-in client sees of the roster, the joined rooms and their occupants, kept as a [`Live`] value.
//!
//! [`Discovery`] is pure: it takes [`Event`]s and returns whether the picture changed. [`forward`] is the loop that feeds it from
//! the client's events and hands the picture to a sink, which writes the snapshot file the directory tools read.

use std::time::Duration;

use tokio::sync::mpsc::{Receiver, Sender};
use xmpp_agent_directory::Live;
use xmpp_agent_xmpp::Event;

/// The picture of the roster, the joined rooms and their occupants.
#[derive(Debug, Default)]
pub struct Discovery {}

impl Discovery {
    /// An empty picture.
    pub fn new() -> Self {
        Self::default()
    }

    /// The roster: the bare JIDs to show. Replaces the earlier one; presence already seen for a kept contact stays.
    pub fn set_roster(&mut self, _jids: &[String]) {}

    /// Note a room the client joined, under our own nick (our own occupant is not listed).
    pub fn join(&mut self, _room: &str, _own_nick: &str) {}

    /// Note a room the client left.
    pub fn leave(&mut self, _room: &str) {}

    /// Take one event. `true` when the picture changed.
    pub fn apply(&mut self, _event: &Event) -> bool {
        false
    }

    /// The picture as a [`Live`] value, in a fixed order.
    pub fn snapshot(&self) -> Live {
        Live::default()
    }
}

/// Pass every event on to `out`, feed it to `discovery`, and call `sink` with the picture on every change and at least every
/// `heartbeat`, so that a reader can tell a quiet writer from a dead one. Ends when `events` closes; a closed `out` stops the
/// forwarding but not the sink.
pub async fn forward(
    _events: Receiver<Event>,
    _out: Sender<Event>,
    _discovery: Discovery,
    _heartbeat: Duration,
    _sink: impl FnMut(&Live) + Send,
) {
}

#[cfg(test)]
mod tests;
