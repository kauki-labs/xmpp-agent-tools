use super::*;
use crate::jid::Jid;
use crate::model::{
    DocEntry, Entry, Kind, Live, LiveContact, LiveMember, LiveRoom, Presence, Source,
};

fn jid(text: &str) -> Jid {
    Jid::parse(text).unwrap()
}

fn doc(kind: Kind, text: &str, about: Option<&str>) -> DocEntry {
    DocEntry {
        kind,
        jid: jid(text),
        about: about.map(str::to_owned),
    }
}

fn room(text: &str, members: Vec<LiveMember>) -> LiveRoom {
    LiveRoom {
        jid: jid(text),
        members,
    }
}

fn member(nick: &str, real: Option<&str>, online: bool) -> LiveMember {
    LiveMember {
        nick: nick.to_owned(),
        real_jid: real.map(jid),
        online,
    }
}

fn contact(text: &str, online: bool) -> LiveContact {
    LiveContact {
        jid: jid(text),
        online,
    }
}

fn find<'a>(directory: &'a Directory, kind: Kind, text: &str) -> &'a Entry {
    let all = directory.list(Some(kind));
    all.into_iter()
        .find(|e| e.jid == text)
        .unwrap_or_else(|| panic!("no {kind:?} entry {text}"))
}

#[test]
fn merge_should_give_an_empty_directory_for_two_empty_sources() {
    let directory = merge(&Live::default(), &[]);
    assert!(directory.list(None).is_empty());
    assert!(directory.whois("a@b").is_empty());
}

#[test]
fn merge_should_list_a_joined_room_from_live_alone() {
    let live = Live {
        rooms: vec![room("ops@rooms.example.org", vec![])],
        roster: vec![],
    };
    let directory = merge(&live, &[]);
    let entry = find(&directory, Kind::Room, "ops@rooms.example.org");
    assert!(entry.joined);
    assert_eq!(entry.source, Source::Live);
    assert_eq!(entry.about, None);
    assert_eq!(entry.presence, Presence::Unknown);
}

#[test]
fn merge_should_add_a_room_only_the_document_names_as_not_joined() {
    let documents = [doc(
        Kind::Room,
        "hidden@rooms.example.org",
        Some("the hidden room"),
    )];
    let directory = merge(&Live::default(), &documents);
    let entry = find(&directory, Kind::Room, "hidden@rooms.example.org");
    assert!(!entry.joined);
    assert_eq!(entry.source, Source::Document);
    assert_eq!(entry.about.as_deref(), Some("the hidden room"));
}

#[test]
fn merge_should_let_live_win_a_conflict_on_joined_and_keep_the_document_text() {
    let live = Live {
        rooms: vec![room("ops@rooms.example.org", vec![])],
        roster: vec![],
    };
    let documents = [doc(Kind::Room, "ops@rooms.example.org", Some("operations"))];
    let directory = merge(&live, &documents);
    assert_eq!(directory.list(Some(Kind::Room)).len(), 1);
    let entry = find(&directory, Kind::Room, "ops@rooms.example.org");
    assert!(entry.joined);
    assert_eq!(entry.source, Source::Both);
    assert_eq!(entry.about.as_deref(), Some("operations"));
}

#[test]
fn merge_should_let_live_presence_win_over_an_unknown_document_account() {
    let live = Live {
        rooms: vec![],
        roster: vec![contact("bot-a@chat.example.org", true)],
    };
    let documents = [doc(Kind::Contact, "bot-a@chat.example.org", Some("a bot"))];
    let directory = merge(&live, &documents);
    let entry = find(&directory, Kind::Contact, "bot-a@chat.example.org");
    assert_eq!(entry.presence, Presence::Online);
    assert_eq!(entry.source, Source::Both);
    assert_eq!(entry.about.as_deref(), Some("a bot"));
}

#[test]
fn merge_should_report_an_offline_roster_contact_as_offline_and_a_document_only_one_as_unknown() {
    let live = Live {
        rooms: vec![],
        roster: vec![contact("a@chat.example.org", false)],
    };
    let documents = [doc(Kind::Contact, "b@chat.example.org", None)];
    let directory = merge(&live, &documents);
    assert_eq!(
        find(&directory, Kind::Contact, "a@chat.example.org").presence,
        Presence::Offline
    );
    let only_document = find(&directory, Kind::Contact, "b@chat.example.org");
    assert_eq!(only_document.presence, Presence::Unknown);
    assert_eq!(only_document.source, Source::Document);
}

#[test]
fn merge_should_show_a_member_under_the_real_jid_only_when_the_room_shows_it() {
    let live = Live {
        rooms: vec![room(
            "ops@rooms.example.org",
            vec![
                member("ann", Some("ann@chat.example.org"), true),
                member("hidden", None, true),
            ],
        )],
        roster: vec![],
    };
    let directory = merge(&live, &[]);
    let ann = find(&directory, Kind::Contact, "ann@chat.example.org");
    assert_eq!(ann.presence, Presence::Online);
    assert_eq!(ann.rooms, vec![jid("ops@rooms.example.org")]);
    let hidden = find(&directory, Kind::Occupant, "ops@rooms.example.org/hidden");
    assert_eq!(hidden.presence, Presence::Online);
    assert_eq!(directory.list(Some(Kind::Contact)).len(), 1);
}

#[test]
fn merge_should_never_expose_a_real_jid_for_a_hidden_member() {
    let live = Live {
        rooms: vec![room(
            "ops@rooms.example.org",
            vec![member("hidden", None, true)],
        )],
        roster: vec![],
    };
    let directory = merge(&live, &[]);
    for entry in directory.list(None) {
        assert!(
            entry.jid == "ops@rooms.example.org" || entry.jid == "ops@rooms.example.org/hidden",
            "{entry:?}"
        );
    }
}

#[test]
fn merge_should_join_a_member_with_the_roster_entry_and_list_every_shared_room() {
    let live = Live {
        rooms: vec![
            room(
                "ops@rooms.example.org",
                vec![member("ann", Some("ann@chat.example.org"), true)],
            ),
            room(
                "dev@rooms.example.org",
                vec![member("ann2", Some("ann@chat.example.org"), true)],
            ),
        ],
        roster: vec![contact("ann@chat.example.org", false)],
    };
    let directory = merge(&live, &[]);
    assert_eq!(directory.list(Some(Kind::Contact)).len(), 1);
    let ann = find(&directory, Kind::Contact, "ann@chat.example.org");
    assert_eq!(ann.presence, Presence::Online);
    assert_eq!(
        ann.rooms,
        vec![jid("dev@rooms.example.org"), jid("ops@rooms.example.org")]
    );
}

#[test]
fn merge_should_call_a_contact_online_when_any_live_sighting_is_online() {
    let live = Live {
        rooms: vec![room(
            "ops@rooms.example.org",
            vec![member("ann", Some("ann@chat.example.org"), false)],
        )],
        roster: vec![contact("ann@chat.example.org", true)],
    };
    let directory = merge(&live, &[]);
    assert_eq!(
        find(&directory, Kind::Contact, "ann@chat.example.org").presence,
        Presence::Online
    );
}

#[test]
fn merge_should_keep_the_first_document_entry_for_a_repeated_jid() {
    let documents = [
        doc(Kind::Room, "ops@rooms.example.org", Some("first")),
        doc(Kind::Room, "ops@rooms.example.org", Some("second")),
    ];
    let directory = merge(&Live::default(), &documents);
    assert_eq!(directory.list(None).len(), 1);
    assert_eq!(directory.list(None)[0].about.as_deref(), Some("first"));
}

#[test]
fn merge_should_keep_a_room_and_an_account_with_the_same_jid_apart() {
    let documents = [
        doc(Kind::Room, "x@example.org", None),
        doc(Kind::Contact, "x@example.org", None),
    ];
    let directory = merge(&Live::default(), &documents);
    assert_eq!(directory.whois("x@example.org").len(), 2);
}

#[test]
fn list_should_order_by_kind_then_jid_and_filter_by_kind() {
    let live = Live {
        rooms: vec![
            room("zeta@rooms.example.org", vec![member("n", None, true)]),
            room("alpha@rooms.example.org", vec![]),
        ],
        roster: vec![
            contact("b@chat.example.org", true),
            contact("a@chat.example.org", true),
        ],
    };
    let directory = merge(&live, &[]);
    let order: Vec<&str> = directory
        .list(None)
        .iter()
        .map(|e| e.jid.as_str())
        .collect();
    assert_eq!(
        order,
        [
            "alpha@rooms.example.org",
            "zeta@rooms.example.org",
            "a@chat.example.org",
            "b@chat.example.org",
            "zeta@rooms.example.org/n",
        ]
    );
    assert_eq!(directory.list(Some(Kind::Room)).len(), 2);
    assert_eq!(directory.list(Some(Kind::Contact)).len(), 2);
    assert_eq!(directory.list(Some(Kind::Occupant)).len(), 1);
}

#[test]
fn whois_should_match_the_whole_jid_ignoring_case_and_nothing_else() {
    let live = Live {
        rooms: vec![room("ops@rooms.example.org", vec![member("n", None, true)])],
        roster: vec![contact("ann@chat.example.org", true)],
    };
    let directory = merge(&live, &[]);
    assert_eq!(directory.whois("ANN@Chat.Example.Org").len(), 1);
    assert_eq!(directory.whois("ops@rooms.example.org/N").len(), 0);
    assert_eq!(directory.whois("ops@rooms.example.org/n").len(), 1);
    assert!(directory.whois("ann").is_empty());
    assert!(directory.whois("").is_empty());
    assert!(directory.whois("ann@chat.example.org\n").is_empty());
}
