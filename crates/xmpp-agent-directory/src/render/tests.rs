use rstest::rstest;

use super::*;
use crate::jid::Jid;
use crate::merge::merge;
use crate::model::{DocEntry, Live, LiveContact, LiveMember, LiveRoom};

fn jid(text: &str) -> Jid {
    Jid::parse(text).unwrap()
}

fn sample() -> Directory {
    let live = Live {
        rooms: vec![LiveRoom {
            jid: jid("ops@rooms.example.org"),
            members: vec![
                LiveMember {
                    nick: "ann".to_owned(),
                    real_jid: Some(jid("ann@chat.example.org")),
                    online: true,
                },
                LiveMember {
                    nick: "hidden".to_owned(),
                    real_jid: None,
                    online: false,
                },
            ],
        }],
        roster: vec![LiveContact {
            jid: jid("bot-a@chat.example.org"),
            online: false,
        }],
    };
    let document = [
        DocEntry {
            kind: Kind::Room,
            jid: jid("ops@rooms.example.org"),
            about: Some("operations".to_owned()),
        },
        DocEntry {
            kind: Kind::Room,
            jid: jid("hidden@rooms.example.org"),
            about: None,
        },
        DocEntry {
            kind: Kind::Contact,
            jid: jid("dave@chat.example.org"),
            about: None,
        },
    ];
    merge(&live, &document)
}

#[rstest]
#[case("room", Some(Kind::Room))]
#[case("account", Some(Kind::Contact))]
#[case("occupant", Some(Kind::Occupant))]
#[case("Room", None)]
#[case("rooms", None)]
#[case("", None)]
#[case("room\n", None)]
fn parse_kind_should_take_only_the_three_words(#[case] text: &str, #[case] expected: Option<Kind>) {
    assert_eq!(parse_kind(text), expected);
}

#[test]
fn render_list_should_give_one_line_per_entry_in_directory_order() {
    let text = render_list(&sample(), None);
    assert_eq!(
        text,
        [
            "room hidden@rooms.example.org (not joined)",
            "room ops@rooms.example.org (joined) - operations",
            "account ann@chat.example.org (online) rooms: ops@rooms.example.org",
            "account bot-a@chat.example.org (offline)",
            "account dave@chat.example.org (unknown)",
            "occupant ops@rooms.example.org/hidden (offline)",
        ]
        .join("\n")
    );
}

#[rstest]
#[case(Kind::Room, 2)]
#[case(Kind::Contact, 3)]
#[case(Kind::Occupant, 1)]
fn render_list_should_keep_only_the_asked_kind(#[case] kind: Kind, #[case] lines: usize) {
    assert_eq!(render_list(&sample(), Some(kind)).lines().count(), lines);
}

#[test]
fn render_list_should_say_so_when_there_is_nothing() {
    assert_eq!(render_list(&Directory::default(), None), "no entries");
    assert_eq!(
        render_list(&sample(), Some(Kind::Occupant)).lines().count(),
        1
    );
    let none = merge(&Live::default(), &[]);
    assert_eq!(render_list(&none, Some(Kind::Room)), "no entries");
}

#[test]
fn render_list_should_list_every_shared_room_of_an_account() {
    let live = Live {
        rooms: ["b", "a"]
            .map(|name| LiveRoom {
                jid: jid(&format!("{name}@rooms.example.org")),
                members: vec![LiveMember {
                    nick: "n".to_owned(),
                    real_jid: Some(jid("ann@chat.example.org")),
                    online: true,
                }],
            })
            .to_vec(),
        roster: vec![],
    };
    let text = render_list(&merge(&live, &[]), Some(Kind::Contact));
    assert_eq!(
        text,
        "account ann@chat.example.org (online) rooms: a@rooms.example.org, b@rooms.example.org"
    );
}

#[test]
fn render_list_should_replace_control_characters_in_a_live_nickname() {
    let live = Live {
        rooms: vec![LiveRoom {
            jid: jid("ops@rooms.example.org"),
            members: vec![LiveMember {
                nick: "evil\n\u{1b}[31mnick".to_owned(),
                real_jid: None,
                online: true,
            }],
        }],
        roster: vec![],
    };
    let text = render_list(&merge(&live, &[]), Some(Kind::Occupant));
    assert_eq!(text.lines().count(), 1, "{text:?}");
    assert!(!text.chars().any(char::is_control), "{text:?}");
    assert!(
        text.starts_with("occupant ops@rooms.example.org/evil"),
        "{text:?}"
    );
}

#[test]
fn render_whois_should_show_the_entry_for_a_jid_ignoring_case() {
    assert_eq!(
        render_whois(&sample(), "ANN@chat.example.org"),
        "account ann@chat.example.org (online) rooms: ops@rooms.example.org"
    );
    assert_eq!(
        render_whois(&sample(), "ops@rooms.example.org/hidden"),
        "occupant ops@rooms.example.org/hidden (offline)"
    );
}

#[test]
fn render_whois_should_say_there_is_no_entry_and_never_guess() {
    assert_eq!(render_whois(&sample(), "ann"), "no entry for ann");
    assert_eq!(render_whois(&sample(), ""), "no entry for ");
}

#[test]
fn render_whois_should_not_echo_control_characters_of_the_query() {
    let text = render_whois(&sample(), "x\n\u{1b}[31my");
    assert_eq!(text.lines().count(), 1, "{text:?}");
    assert!(!text.chars().any(char::is_control), "{text:?}");
    assert!(text.starts_with("no entry for x"), "{text:?}");
}

#[test]
fn render_whois_should_cut_a_very_long_query() {
    let text = render_whois(&sample(), &"x".repeat(10_000));
    assert!(text.chars().count() < 300, "{}", text.len());
}

#[test]
fn render_whois_should_list_a_room_and_an_account_that_share_a_jid() {
    let document = [Kind::Room, Kind::Contact].map(|kind| DocEntry {
        kind,
        jid: jid("x@example.org"),
        about: None,
    });
    let text = render_whois(&merge(&Live::default(), &document), "x@example.org");
    assert_eq!(
        text,
        "room x@example.org (not joined)\naccount x@example.org (unknown)"
    );
}

#[test]
fn guide_should_explain_the_tools_and_append_the_pointer() {
    let text = guide(Some("docs/guide.md"));
    for word in ["directory_list", "directory_whois", "occupant"] {
        assert!(text.contains(word), "{word}");
    }
    assert!(text.ends_with("More guidance: docs/guide.md"), "{text}");
    assert!(!guide(None).contains("More guidance"));
    assert!(guide(None).len() < 1200);
}

#[test]
fn guide_should_say_nothing_about_monitoring() {
    let text = guide(None).to_lowercase();
    for word in ["monitor", "observ", "watch", "surveil", "audit", "log"] {
        assert!(!text.contains(word), "{word}");
    }
}
