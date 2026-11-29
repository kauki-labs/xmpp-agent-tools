//! Live discovery: what the logged-in client sees of the roster, the joined rooms and their occupants, kept as a [`Live`] value.
//!
//! [`Discovery`] is pure: it takes [`Event`]s and returns whether the picture changed. [`forward`] is the loop that feeds it from
//! the client's events and hands the picture to a sink, which writes the snapshot file the directory tools read.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tokio::sync::mpsc::{Receiver, Sender};
use tokio::time::MissedTickBehavior;
use xmpp_agent_directory::{Jid, Live, LiveContact, LiveMember, LiveRoom};
use xmpp_agent_xmpp::Event;

/// One occupant of a joined room.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Occupant {
    real_jid: Option<String>,
}

/// One joined room: our own nick and who is in it, by nick.
#[derive(Debug, Default)]
struct Room {
    own_nick: String,
    occupants: BTreeMap<String, Occupant>,
}

/// The picture of the roster, the joined rooms and their occupants.
#[derive(Debug, Default)]
pub struct Discovery {
    /// Bare JID to the resources that are available.
    roster: BTreeMap<String, BTreeSet<String>>,
    rooms: BTreeMap<String, Room>,
}

/// A JID as the directory shows it: bare, lowercase, valid. `None` for anything else.
fn bare(text: &str) -> Option<String> {
    let base = text.split_once('/').map_or(text, |(bare, _)| bare);
    Jid::parse(base).ok().map(|jid| jid.as_str().to_owned())
}

impl Discovery {
    /// An empty picture.
    pub fn new() -> Self {
        Self::default()
    }

    /// The roster: the bare JIDs to show. Replaces the earlier one; presence already seen for a kept contact stays.
    pub fn set_roster(&mut self, jids: &[String]) {
        let mut next = BTreeMap::new();
        for jid in jids.iter().filter_map(|j| bare(j)) {
            let seen = self.roster.remove(&jid).unwrap_or_default();
            next.insert(jid, seen);
        }
        self.roster = next;
    }

    /// Note a room the client joined, under our own nick (our own occupant is not listed).
    pub fn join(&mut self, room: &str, own_nick: &str) {
        if let Some(room) = bare(room) {
            self.rooms.insert(
                room,
                Room {
                    own_nick: own_nick.to_owned(),
                    occupants: BTreeMap::new(),
                },
            );
        }
    }

    /// Note a room the client left.
    pub fn leave(&mut self, room: &str) {
        if let Some(room) = bare(room) {
            self.rooms.remove(&room);
        }
    }

    /// Take one event. `true` when the picture changed.
    pub fn apply(&mut self, event: &Event) -> bool {
        match event {
            Event::Presence {
                from,
                available,
                real_jid,
            } => self.presence(from, *available, real_jid.as_deref()),
            Event::Reconnected { resumed: false } => self.forget_presence(),
            _ => false,
        }
    }

    fn presence(&mut self, from: &str, available: bool, real_jid: Option<&str>) -> bool {
        let Some((base, resource)) = from.split_once('/') else {
            return false;
        };
        let Some(base) = bare(base) else {
            return false;
        };
        if let Some(room) = self.rooms.get_mut(&base) {
            if resource == room.own_nick {
                return false;
            }
            let occupant = Occupant {
                real_jid: real_jid.and_then(bare),
            };
            return match available {
                true => {
                    room.occupants.insert(resource.to_owned(), occupant.clone()) != Some(occupant)
                }
                false => room.occupants.remove(resource).is_some(),
            };
        }
        let Some(resources) = self.roster.get_mut(&base) else {
            return false;
        };
        match available {
            true => resources.insert(resource.to_owned()),
            false => resources.remove(resource),
        }
    }

    /// After a new session nobody is known to be online: the server sends the presences again.
    fn forget_presence(&mut self) -> bool {
        let had_roster = self.roster.values().any(|r| !r.is_empty());
        let had_room = self.rooms.values().any(|r| !r.occupants.is_empty());
        self.roster.values_mut().for_each(BTreeSet::clear);
        self.rooms.values_mut().for_each(|r| r.occupants.clear());
        had_roster || had_room
    }

    /// The picture as a [`Live`] value, in a fixed order.
    pub fn snapshot(&self) -> Live {
        let jid = |text: &str| Jid::parse(text).ok();
        let rooms = self
            .rooms
            .iter()
            .filter_map(|(name, room)| {
                let members = room
                    .occupants
                    .iter()
                    .map(|(nick, occupant)| LiveMember {
                        nick: nick.clone(),
                        real_jid: occupant.real_jid.as_deref().and_then(jid),
                        online: true,
                    })
                    .collect();
                Some(LiveRoom {
                    jid: jid(name)?,
                    members,
                })
            })
            .collect();
        let roster = self
            .roster
            .iter()
            .filter_map(|(name, resources)| {
                Some(LiveContact {
                    jid: jid(name)?,
                    online: !resources.is_empty(),
                })
            })
            .collect();
        Live { rooms, roster }
    }
}

/// Pass every event on to `out`, feed it to `discovery`, and call `sink` with the picture at the start, on every change and at least
/// every `heartbeat`, so that a reader can tell a quiet writer from a dead one. Ends when `events` closes; a closed `out` stops the
/// forwarding but not the sink.
pub async fn forward(
    mut events: Receiver<Event>,
    out: Sender<Event>,
    mut discovery: Discovery,
    heartbeat: Duration,
    mut sink: impl FnMut(&Live) + Send,
) {
    sink(&discovery.snapshot());
    let mut tick = tokio::time::interval(heartbeat);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tick.tick().await; // the first tick is immediate
    let mut out = Some(out);
    loop {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                if discovery.apply(&event) {
                    sink(&discovery.snapshot());
                    tick.reset();
                }
                if let Some(sender) = &out
                    && sender.send(event).await.is_err()
                {
                    out = None;
                }
            }
            _ = tick.tick() => sink(&discovery.snapshot()),
        }
    }
}

#[cfg(test)]
mod tests;
