use rstest::rstest;
use serde_json::json;

use super::*;
use crate::jid::Jid;
use crate::model::{LiveContact, LiveMember, LiveRoom};

const NOW: u64 = 1_000_000;

fn jid(text: &str) -> Jid {
    Jid::parse(text).unwrap()
}

fn sample() -> Live {
    Live {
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
            online: true,
        }],
    }
}

fn bytes(value: serde_json::Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

#[test]
fn decode_should_return_what_encode_wrote() {
    let text = encode(&sample(), NOW);
    assert_eq!(decode(text.as_bytes(), NOW).unwrap(), sample());
    let empty = encode(&Live::default(), NOW);
    assert_eq!(decode(empty.as_bytes(), NOW).unwrap(), Live::default());
}

#[test]
fn encode_should_write_the_version_the_time_and_no_field_for_a_hidden_real_jid() {
    let value: serde_json::Value = serde_json::from_str(&encode(&sample(), NOW)).unwrap();
    assert_eq!(value["version"], 1);
    assert_eq!(value["at"], NOW);
    let members = &value["rooms"][0]["members"];
    assert_eq!(members[0]["real_jid"], "ann@chat.example.org");
    assert!(members[1].get("real_jid").is_none(), "{members}");
}

#[test]
fn decode_should_accept_an_age_of_the_limit_and_refuse_one_second_more_or_the_future() {
    let at = |when: u64| encode(&sample(), when);
    assert!(decode(at(NOW - MAX_AGE_SECS).as_bytes(), NOW).is_ok());
    assert_eq!(
        decode(at(NOW - MAX_AGE_SECS - 1).as_bytes(), NOW),
        Err(SnapshotError::Stale)
    );
    assert!(decode(at(NOW + 5).as_bytes(), NOW).is_ok());
    assert!(decode(at(NOW + 60).as_bytes(), NOW).is_ok());
    assert_eq!(
        decode(at(NOW + 61).as_bytes(), NOW),
        Err(SnapshotError::Stale)
    );
}

#[rstest]
#[case(json!({"at": 1000000, "rooms": [], "roster": []}))]
#[case(json!({"version": 2, "at": 1000000, "rooms": [], "roster": []}))]
#[case(json!({"version": "1", "at": 1000000}))]
fn decode_should_refuse_a_missing_or_unknown_version(#[case] value: serde_json::Value) {
    assert_eq!(decode(&bytes(value), NOW), Err(SnapshotError::Version));
}

#[rstest]
#[case(b"".as_slice())]
#[case(b"not json".as_slice())]
#[case(b"[]".as_slice())]
#[case(b"\xff\xfe".as_slice())]
#[case(br#"{"version":1,"at":1000000,"rooms":{},"roster":[]}"#.as_slice())]
#[case(br#"{"version":1,"at":"now","rooms":[],"roster":[]}"#.as_slice())]
#[case(br#"{"version":1,"at":1000000,"rooms":[],"roster":[],"token":"x"}"#.as_slice())]
#[case(br#"{"version":1,"at":1000000,"rooms":[{"jid":"a@b.example","members":[{"nick":"n","online":true,"password":"x"}]}],"roster":[]}"#.as_slice())]
#[case(br#"{"version":1,"at":1000000,"rooms":[{"jid":"a@b.example","members":[{"nick":3,"online":true}]}],"roster":[]}"#.as_slice())]
fn decode_should_refuse_a_file_that_is_not_schema_version_1(#[case] input: &[u8]) {
    assert_eq!(
        decode(input, NOW),
        Err(SnapshotError::Malformed),
        "{input:?}"
    );
}

#[test]
fn decode_should_name_the_entry_with_a_bad_jid_and_load_nothing() {
    let bad_room = json!({"version": 1, "at": NOW, "rooms": [
        {"jid": "ok@rooms.example.org", "members": []},
        {"jid": "bad", "members": []},
    ], "roster": []});
    assert_eq!(decode(&bytes(bad_room), NOW), Err(SnapshotError::Entry(1)));
    let bad_real = json!({"version": 1, "at": NOW, "rooms": [
        {"jid": "ok@rooms.example.org", "members": [{"nick": "n", "real_jid": "x/y@z", "online": true}]},
    ], "roster": []});
    assert_eq!(decode(&bytes(bad_real), NOW), Err(SnapshotError::Entry(0)));
    let bad_contact = json!({"version": 1, "at": NOW, "rooms": [], "roster": [
        {"jid": "a@b.example", "online": true},
        {"jid": "a b@c.example", "online": true},
    ]});
    assert_eq!(
        decode(&bytes(bad_contact), NOW),
        Err(SnapshotError::Entry(1))
    );
}

#[test]
fn decode_should_take_a_nick_of_256_characters_and_refuse_257() {
    let doc = |n: usize| {
        json!({"version": 1, "at": NOW, "roster": [], "rooms": [
            {"jid": "ok@rooms.example.org", "members": [{"nick": "n".repeat(n), "online": true}]},
        ]})
    };
    assert!(decode(&bytes(doc(256)), NOW).is_ok());
    assert_eq!(decode(&bytes(doc(257)), NOW), Err(SnapshotError::Entry(0)));
}

#[test]
fn decode_should_refuse_a_file_over_the_size_limit_before_parsing_it() {
    let big = vec![b' '; MAX_SNAPSHOT_BYTES + 1];
    assert_eq!(decode(&big, NOW), Err(SnapshotError::TooLarge));
    let at_limit = vec![b' '; MAX_SNAPSHOT_BYTES];
    assert_eq!(decode(&at_limit, NOW), Err(SnapshotError::Malformed));
}

#[test]
fn errors_should_name_the_problem_and_never_a_value() {
    for (error, word) in [
        (SnapshotError::Missing, "no snapshot"),
        (SnapshotError::TooLarge, "larger than"),
        (SnapshotError::Malformed, "schema version 1"),
        (SnapshotError::Version, "version"),
        (SnapshotError::Stale, "old"),
        (SnapshotError::Entry(4), "entry 4"),
        (SnapshotError::Unreadable("NotAFile".to_owned()), "NotAFile"),
    ] {
        assert!(error.to_string().contains(word), "{error}");
    }
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("xat-snap-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
#[test]
fn write_snapshot_should_make_an_owner_only_file_that_read_snapshot_returns() {
    use std::os::unix::fs::PermissionsExt;
    let path = temp_dir("rw").join("live.json");
    write_snapshot(&path, &sample(), NOW).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    assert_eq!(read_snapshot(&path, NOW).unwrap(), sample());
}

#[cfg(unix)]
#[test]
fn write_snapshot_should_replace_the_file_and_leave_no_temporary_file_behind() {
    let dir = temp_dir("replace");
    let path = dir.join("live.json");
    write_snapshot(&path, &Live::default(), NOW).unwrap();
    write_snapshot(&path, &sample(), NOW + 1).unwrap();
    assert_eq!(read_snapshot(&path, NOW + 1).unwrap(), sample());
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["live.json"]);
}

#[cfg(unix)]
#[test]
fn read_snapshot_should_refuse_a_file_that_group_or_other_can_read_or_write() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o640, 0o604, 0o644, 0o620, 0o666] {
        let path = temp_dir(&format!("mode{mode:o}")).join("live.json");
        write_snapshot(&path, &sample(), NOW).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        assert!(
            matches!(read_snapshot(&path, NOW), Err(SnapshotError::Unreadable(_))),
            "{mode:o}"
        );
    }
}

#[test]
fn read_snapshot_should_report_a_missing_file_and_refuse_a_directory() {
    let dir = temp_dir("missing");
    assert_eq!(
        read_snapshot(&dir.join("nope.json"), NOW),
        Err(SnapshotError::Missing)
    );
    assert!(matches!(
        read_snapshot(&dir, NOW),
        Err(SnapshotError::Unreadable(_))
    ));
}

#[cfg(unix)]
#[test]
fn read_snapshot_should_refuse_a_symbolic_link() {
    let dir = temp_dir("link");
    let target = dir.join("real.json");
    write_snapshot(&target, &sample(), NOW).unwrap();
    let link = dir.join("link.json");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(matches!(
        read_snapshot(&link, NOW),
        Err(SnapshotError::Unreadable(_))
    ));
}

#[test]
fn read_snapshot_should_refuse_a_file_over_the_limit_without_reading_it_whole() {
    let path = temp_dir("big").join("live.json");
    write_snapshot(&path, &Live::default(), NOW).unwrap();
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(&vec![b' '; MAX_SNAPSHOT_BYTES]).unwrap();
    }
    assert_eq!(read_snapshot(&path, NOW), Err(SnapshotError::TooLarge));
}

#[test]
fn the_limits_should_be_one_mebibyte_and_two_minutes() {
    assert_eq!(MAX_SNAPSHOT_BYTES, 1_048_576);
    assert_eq!(MAX_AGE_SECS, 120);
}
