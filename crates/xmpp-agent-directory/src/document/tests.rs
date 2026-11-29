use rstest::rstest;
use serde_json::json;

use super::*;
use crate::jid::Jid;
use crate::model::Kind;

fn bytes(value: serde_json::Value) -> Vec<u8> {
    value.to_string().into_bytes()
}

fn entry(kind: Kind, jid: &str, about: Option<&str>) -> DocEntry {
    DocEntry {
        kind,
        jid: Jid::parse(jid).unwrap(),
        about: about.map(str::to_owned),
    }
}

#[test]
fn load_should_read_a_valid_document_in_file_order() {
    let doc = load(&bytes(json!({
        "version": 1,
        "guide": "docs/guide.md",
        "entries": [
            {"kind": "room", "jid": "Ops@rooms.example.org", "about": "operations"},
            {"kind": "account", "jid": "bot-a@chat.example.org"},
        ],
    })))
    .unwrap();
    assert_eq!(doc.guide.as_deref(), Some("docs/guide.md"));
    assert_eq!(
        doc.entries,
        vec![
            entry(Kind::Room, "ops@rooms.example.org", Some("operations")),
            entry(Kind::Contact, "bot-a@chat.example.org", None),
        ]
    );
}

#[test]
fn load_should_take_a_document_with_no_entries_and_no_guide() {
    let doc = load(br#"{"version":1,"entries":[]}"#).unwrap();
    assert_eq!(doc, Document::default());
    assert_eq!(load(br#"{"version":1}"#).unwrap(), Document::default());
}

#[rstest]
#[case(json!({"entries": []}))]
#[case(json!({"version": 2, "entries": []}))]
#[case(json!({"version": 0, "entries": []}))]
#[case(json!({"version": "1", "entries": []}))]
#[case(json!({"version": 1.5, "entries": []}))]
#[case(json!({"version": -1, "entries": []}))]
#[case(json!({"version": null, "entries": []}))]
fn load_should_refuse_a_missing_or_unknown_version(#[case] value: serde_json::Value) {
    assert_eq!(load(&bytes(value)), Err(LoadError::Version));
}

#[test]
fn load_should_check_the_version_before_the_rest() {
    let doc = json!({"version": 2, "entries": "not a list", "other": 1});
    assert_eq!(load(&bytes(doc)), Err(LoadError::Version));
}

#[rstest]
#[case(b"".as_slice())]
#[case(b"not json".as_slice())]
#[case(b"[]".as_slice())]
#[case(b"{\"version\":1,".as_slice())]
#[case(b"\xff\xfe".as_slice())]
#[case(br#"{"version":1,"entries":{}}"#.as_slice())]
#[case(br#"{"version":1,"entries":[1]}"#.as_slice())]
#[case(br#"{"version":1,"entries":[{"kind":"room"}]}"#.as_slice())]
#[case(br#"{"version":1,"extra":true}"#.as_slice())]
#[case(br#"{"version":1,"entries":[{"kind":"room","jid":"a@b","token":"x"}]}"#.as_slice())]
#[case(br#"{"version":1,"guide":7}"#.as_slice())]
fn load_should_refuse_a_document_that_is_not_schema_version_1(#[case] input: &[u8]) {
    assert!(
        matches!(load(input), Err(LoadError::Malformed { .. })),
        "{input:?}"
    );
}

#[test]
fn load_should_name_the_line_and_column_of_a_syntax_error_and_never_echo_a_value() {
    let err = load(b"{\n  \"version\": 1,\n  \"entries\": [oops]\n}").unwrap_err();
    assert_eq!(
        err,
        LoadError::Malformed {
            line: 3,
            column: 15
        }
    );
    let secret = load(br#"{"version":1,"entries":[{"kind":"room","jid":"a@b","about":12345678}]}"#)
        .unwrap_err()
        .to_string();
    assert!(!secret.contains("12345678"), "{secret}");
}

#[rstest]
#[case("hidden")]
#[case("occupant")]
#[case("Room")]
#[case("")]
fn load_should_refuse_an_unknown_kind_and_name_the_entry(#[case] kind: &str) {
    let doc = json!({"version": 1, "entries": [
        {"kind": "room", "jid": "a@b.example"},
        {"kind": kind, "jid": "c@d.example"},
    ]});
    assert_eq!(load(&bytes(doc)), Err(LoadError::Entry(1)));
}

#[rstest]
#[case("")]
#[case("ops")]
#[case("ops@chat.example.org/res")]
#[case("ops@chat.example.org\n")]
#[case("a@b@c.example")]
fn load_should_refuse_a_bad_jid_and_name_the_entry(#[case] jid: &str) {
    let doc = json!({"version": 1, "entries": [{"kind": "account", "jid": jid}]});
    assert_eq!(load(&bytes(doc)), Err(LoadError::Entry(0)));
}

#[rstest]
#[case("line\nbreak")]
#[case("tab\there")]
#[case("bell\u{7}")]
#[case("escape\u{1b}[31m")]
#[case("")]
fn load_should_refuse_an_about_with_a_control_character_or_no_text(#[case] about: &str) {
    let doc =
        json!({"version": 1, "entries": [{"kind": "room", "jid": "a@b.example", "about": about}]});
    assert_eq!(load(&bytes(doc)), Err(LoadError::Entry(0)));
}

#[test]
fn load_should_take_an_about_of_200_characters_and_refuse_201() {
    let about = |n: usize| "\u{e9}".repeat(n);
    let doc = |n: usize| json!({"version": 1, "entries": [{"kind": "room", "jid": "a@b.example", "about": about(n)}]});
    assert!(load(&bytes(doc(200))).is_ok());
    assert_eq!(load(&bytes(doc(201))), Err(LoadError::Entry(0)));
}

#[test]
fn load_should_refuse_a_repeated_kind_and_jid_but_take_a_room_and_an_account_with_one_jid() {
    let repeat = json!({"version": 1, "entries": [
        {"kind": "room", "jid": "a@b.example"},
        {"kind": "account", "jid": "a@b.example"},
        {"kind": "room", "jid": "A@B.example", "about": "again"},
    ]});
    assert_eq!(load(&bytes(repeat)), Err(LoadError::Duplicate(2)));
    let apart = json!({"version": 1, "entries": [
        {"kind": "room", "jid": "a@b.example"},
        {"kind": "account", "jid": "a@b.example"},
    ]});
    assert_eq!(load(&bytes(apart)).unwrap().entries.len(), 2);
}

#[test]
fn load_should_take_1000_entries_and_refuse_1001() {
    let doc = |n: usize| {
        let entries: Vec<_> = (0..n)
            .map(|i| json!({"kind": "account", "jid": format!("u{i}@b.example")}))
            .collect();
        json!({"version": 1, "entries": entries})
    };
    assert_eq!(load(&bytes(doc(1000))).unwrap().entries.len(), 1000);
    assert_eq!(load(&bytes(doc(1001))), Err(LoadError::TooManyEntries));
}

#[rstest]
#[case("")]
#[case("two\nlines")]
#[case("bell\u{7}")]
fn load_should_refuse_a_bad_guide(#[case] guide: &str) {
    let doc = json!({"version": 1, "guide": guide, "entries": []});
    assert_eq!(load(&bytes(doc)), Err(LoadError::Guide));
}

#[test]
fn load_should_take_a_guide_of_500_characters_and_refuse_501() {
    let doc = |n: usize| json!({"version": 1, "guide": "g".repeat(n)});
    assert!(load(&bytes(doc(500))).is_ok());
    assert_eq!(load(&bytes(doc(501))), Err(LoadError::Guide));
}

#[test]
fn load_should_take_a_document_of_exactly_the_size_limit_and_refuse_one_byte_more() {
    let padded = |total: usize| {
        let head = br#"{"version":1,"guide":""#;
        let tail = br#""}"#;
        let fill = total - head.len() - tail.len();
        [
            head.as_slice(),
            "g".repeat(fill).as_bytes(),
            tail.as_slice(),
        ]
        .concat()
    };
    // The guide is too long, so the limit is checked first: TooLarge, not Guide.
    assert_eq!(load(&padded(MAX_BYTES + 1)), Err(LoadError::TooLarge));
    assert_eq!(load(&padded(MAX_BYTES)), Err(LoadError::Guide));
}

#[test]
fn load_should_load_nothing_when_a_late_entry_is_bad() {
    let mut entries: Vec<_> = (0..5)
        .map(|i| json!({"kind": "room", "jid": format!("r{i}@b.example")}))
        .collect();
    entries.push(json!({"kind": "room", "jid": "bad"}));
    let result = load(&bytes(json!({"version": 1, "entries": entries})));
    assert_eq!(result, Err(LoadError::Entry(5)));
}

#[rstest]
#[case(LoadError::TooLarge, "larger than 262144 bytes")]
#[case(LoadError::Version, "version")]
#[case(LoadError::Entry(3), "entry 3")]
#[case(LoadError::Duplicate(4), "entry 4")]
#[case(LoadError::TooManyEntries, "1000")]
#[case(LoadError::Guide, "guide")]
#[case(LoadError::Malformed { line: 2, column: 9 }, "line 2, column 9")]
#[case(LoadError::Unreadable("NotFound".to_owned()), "NotFound")]
fn load_error_should_say_what_is_wrong(#[case] error: LoadError, #[case] expected: &str) {
    assert!(error.to_string().contains(expected), "{error}");
}

fn temp_file(name: &str, content: &[u8]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("xmpp-agent-directory-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[test]
fn load_path_should_read_a_file_and_report_a_missing_one() {
    let path = temp_file("ok.json", br#"{"version":1,"guide":"g"}"#);
    assert_eq!(load_path(&path).unwrap().guide.as_deref(), Some("g"));
    let missing = path.with_file_name("missing.json");
    assert_eq!(
        load_path(&missing),
        Err(LoadError::Unreadable("NotFound".to_owned()))
    );
}

#[test]
fn load_path_should_refuse_a_file_over_the_limit() {
    let path = temp_file("big.json", &vec![b' '; MAX_BYTES + 1]);
    assert_eq!(load_path(&path), Err(LoadError::TooLarge));
}

#[test]
fn load_path_should_refuse_a_directory() {
    let dir = std::env::temp_dir();
    assert!(matches!(load_path(&dir), Err(LoadError::Unreadable(_))));
}
