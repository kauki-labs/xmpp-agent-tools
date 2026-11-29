//! Plain text for the read-only tools. Pure: the MCP layer only passes arguments in and text out.

use crate::model::{Directory, Entry, Kind, Presence};

/// Longest part of a query echoed back, in characters.
const MAX_ECHO_CHARS: usize = 100;

/// What the `guide` tool says first. It names the tools and the one place a JID can be hidden.
const GUIDE: &str = "\
You can look up who and what you can reach in chat.
directory_list shows the rooms and accounts you know of; give kind (room, account or occupant) to see one kind.
directory_whois shows what is known about one JID.
A room you have not joined is listed from a directory document, so a room can be listed that you cannot write in.
An occupant is shown as room@host/nick when the room does not show real addresses; use that name as given.
Presence is as last seen: unknown means it was not seen, not that it is offline.
If you need a room or an account that is not listed, ask a human.";

/// `room`, `account` or `occupant`.
pub fn parse_kind(text: &str) -> Option<Kind> {
    match text {
        "room" => Some(Kind::Room),
        "account" => Some(Kind::Contact),
        "occupant" => Some(Kind::Occupant),
        _ => None,
    }
}

/// One line per entry, or `no entries`.
pub fn render_list(directory: &Directory, kind: Option<Kind>) -> String {
    let lines: Vec<String> = directory.list(kind).into_iter().map(line).collect();
    match lines.is_empty() {
        true => "no entries".to_owned(),
        false => lines.join("\n"),
    }
}

/// The entries for one JID, or a line saying there is none.
pub fn render_whois(directory: &Directory, jid: &str) -> String {
    let lines: Vec<String> = directory.whois(jid).into_iter().map(line).collect();
    match lines.is_empty() {
        true => format!("no entry for {}", clean(jid, MAX_ECHO_CHARS)),
        false => lines.join("\n"),
    }
}

/// The built-in guide, then the pointer from the document when there is one.
pub fn guide(pointer: Option<&str>) -> String {
    match pointer {
        Some(pointer) => format!("{GUIDE}\nMore guidance: {pointer}"),
        None => GUIDE.to_owned(),
    }
}

fn line(entry: &Entry) -> String {
    let kind = match entry.kind {
        Kind::Room => "room",
        Kind::Contact => "account",
        Kind::Occupant => "occupant",
    };
    let state = match (entry.kind, entry.presence) {
        (Kind::Room, _) if entry.joined => "joined",
        (Kind::Room, _) => "not joined",
        (_, Presence::Online) => "online",
        (_, Presence::Offline) => "offline",
        (_, Presence::Unknown) => "unknown",
    };
    let mut text = format!("{kind} {} ({state})", clean(&entry.jid, usize::MAX));
    if !entry.rooms.is_empty() {
        let rooms: Vec<&str> = entry.rooms.iter().map(|room| room.as_str()).collect();
        text.push_str(&format!(" rooms: {}", rooms.join(", ")));
    }
    if let Some(about) = &entry.about {
        text.push_str(&format!(" - {about}"));
    }
    text
}

/// At most `max` characters, each control character replaced, so one entry stays one line and nothing can steer a terminal.
fn clean(text: &str, max: usize) -> String {
    text.chars()
        .take(max)
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

#[cfg(test)]
mod tests;
