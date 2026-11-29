//! The merge of live discovery and a document.

use std::collections::{BTreeMap, BTreeSet};

use crate::jid::Jid;
use crate::model::{Directory, DocEntry, Entry, Kind, Live, Presence, Source};

type Key = (Kind, String);

/// Merge the live source and the document entries. Live wins for presence and for `joined`; the document adds its text and the
/// entries live discovery did not see. An account is online when any live sighting of it is online. A repeated document entry
/// keeps the first. A document entry of kind [`Kind::Occupant`] is ignored: an occupant exists only live.
pub fn merge(live: &Live, document: &[DocEntry]) -> Directory {
    let mut entries: BTreeMap<Key, Entry> = BTreeMap::new();
    add_live(&mut entries, live);
    add_document(&mut entries, document);
    Directory::new(entries.into_values().collect())
}

fn add_live(entries: &mut BTreeMap<Key, Entry>, live: &Live) {
    for room in &live.rooms {
        let mut entry = fresh(Kind::Room, room.jid.as_str(), Source::Live);
        entry.joined = true;
        entries.insert(key(&entry), entry);
        for member in &room.members {
            match &member.real_jid {
                Some(real) => see_contact(entries, real, member.online, Some(&room.jid)),
                None => {
                    let jid = format!("{}/{}", room.jid.as_str(), member.nick);
                    see(entries, Kind::Occupant, &jid, member.online);
                }
            }
        }
    }
    for contact in &live.roster {
        see_contact(entries, &contact.jid, contact.online, None);
    }
}

fn add_document(entries: &mut BTreeMap<Key, Entry>, document: &[DocEntry]) {
    let mut seen: BTreeSet<Key> = BTreeSet::new();
    for item in document.iter().filter(|d| d.kind != Kind::Occupant) {
        let key = (item.kind, item.jid.as_str().to_owned());
        if !seen.insert(key.clone()) {
            continue;
        }
        match entries.get_mut(&key) {
            Some(entry) => {
                entry.source = Source::Both;
                entry.about = item.about.clone();
            }
            None => {
                let mut entry = fresh(item.kind, item.jid.as_str(), Source::Document);
                entry.about = item.about.clone();
                entries.insert(key, entry);
            }
        }
    }
}

fn fresh(kind: Kind, jid: &str, source: Source) -> Entry {
    Entry {
        kind,
        jid: jid.to_owned(),
        about: None,
        presence: Presence::Unknown,
        joined: false,
        rooms: Vec::new(),
        source,
    }
}

fn key(entry: &Entry) -> Key {
    (entry.kind, entry.jid.clone())
}

/// Record a live sighting of an account or occupant: online if any sighting is.
fn see<'a>(
    entries: &'a mut BTreeMap<Key, Entry>,
    kind: Kind,
    jid: &str,
    online: bool,
) -> &'a mut Entry {
    let entry = entries
        .entry((kind, jid.to_owned()))
        .or_insert_with(|| fresh(kind, jid, Source::Live));
    let was_online = entry.presence == Presence::Online;
    entry.presence = match was_online || online {
        true => Presence::Online,
        false => Presence::Offline,
    };
    entry
}

fn see_contact(entries: &mut BTreeMap<Key, Entry>, jid: &Jid, online: bool, room: Option<&Jid>) {
    let entry = see(entries, Kind::Contact, jid.as_str(), online);
    if let Some(room) = room
        && !entry.rooms.contains(room)
    {
        entry.rooms.push(room.clone());
        entry.rooms.sort();
    }
}

#[cfg(test)]
mod tests;
