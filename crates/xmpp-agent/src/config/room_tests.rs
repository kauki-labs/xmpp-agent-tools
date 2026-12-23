//! The settings of room mode: `chat`, `join_rooms`, `room_nick`, `room_rate_limit` and `agent_turn_cap`.

use std::path::Path;

use rstest::rstest;

use super::*;

const MINIMAL: &str = "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\n";

fn load(file: &str, env: &Env) -> Result<Settings, ConfigError> {
    let read = |_: &Path| Ok("s3cret-pw\n".to_owned());
    Settings::load(Some(file), env, &read)
}

fn rooms_file(extra: &str) -> String {
    format!("{MINIMAL}chat = \"rooms\"\njoin_rooms = [\"plans@rooms.chat.example.org\"]\n{extra}")
}

fn both_file(extra: &str) -> String {
    format!("{MINIMAL}chat = \"both\"\njoin_rooms = [\"plans@rooms.chat.example.org\"]\n{extra}")
}

fn invalid(result: Result<Settings, ConfigError>, wanted: &'static str) {
    assert!(
        matches!(&result, Err(ConfigError::Invalid { field, .. }) if *field == wanted),
        "{wanted}: {result:?}"
    );
}

#[test]
fn the_defaults_should_be_dm_mode_no_rooms_and_the_documented_limits() {
    let s = load(MINIMAL, &Env::default()).unwrap();
    assert_eq!(s.chat, ChatMode::Dm);
    assert!(s.join_rooms.is_empty());
    assert_eq!(s.room_nick, "agent");
    assert_eq!(s.room_rate_limit, 6);
    assert_eq!(s.agent_turn_cap, 2);
}

#[test]
fn rooms_mode_should_read_the_rooms_the_nick_and_both_limits_from_the_file() {
    let file = rooms_file("room_nick = \"helper\"\nroom_rate_limit = 20\nagent_turn_cap = 5\n");
    let s = load(&file, &Env::default()).unwrap();
    assert_eq!(s.chat, ChatMode::Rooms);
    assert_eq!(s.join_rooms, ["plans@rooms.chat.example.org"]);
    assert_eq!(s.room_nick, "helper");
    assert_eq!(s.room_rate_limit, 20);
    assert_eq!(s.agent_turn_cap, 5);
}

#[test]
fn the_environment_should_win_over_the_file_for_every_room_setting() {
    let file = rooms_file("room_nick = \"helper\"\nroom_rate_limit = 20\nagent_turn_cap = 5\n");
    let env = Env {
        chat: Some("dm".to_owned()),
        join_rooms: Some(
            "a@rooms.chat.example.org, b@rooms.chat.example.org c@chat.example.org".to_owned(),
        ),
        room_nick: Some("envnick".to_owned()),
        room_rate_limit: Some("30".to_owned()),
        agent_turn_cap: Some("7".to_owned()),
        ..Env::default()
    };
    let s = load(&file, &env).unwrap();
    assert_eq!(s.chat, ChatMode::Dm);
    assert_eq!(
        s.join_rooms,
        [
            "a@rooms.chat.example.org",
            "b@rooms.chat.example.org",
            "c@chat.example.org"
        ]
    );
    assert_eq!(s.room_nick, "envnick");
    assert_eq!(s.room_rate_limit, 30);
    assert_eq!(s.agent_turn_cap, 7);
}

#[test]
fn rooms_should_be_lowercased_and_a_repeat_dropped() {
    let file = format!(
        "{MINIMAL}chat = \"rooms\"\njoin_rooms = [\"Plans@Rooms.Chat.Example.Org\", \"plans@rooms.chat.example.org\"]\n"
    );
    let s = load(&file, &Env::default()).unwrap();
    assert_eq!(s.join_rooms, ["plans@rooms.chat.example.org"]);
}

#[test]
fn the_nick_should_default_to_the_local_part_of_the_jid() {
    let file = "jid = \"Helper-1@chat.example.org\"\npassword_file = \"/x\"\nallowed = [\"alice@chat.example.org\"]\n";
    assert_eq!(load(file, &Env::default()).unwrap().room_nick, "helper-1");
}

#[rstest]
#[case("room")]
#[case("Rooms")]
#[case("Both")]
#[case("")]
#[case("dm,rooms")]
fn chat_should_be_dm_rooms_or_both_and_nothing_else(#[case] value: &str) {
    invalid(
        load(&format!("{MINIMAL}chat = \"{value}\"\n"), &Env::default()),
        "chat",
    );
}

#[test]
fn rooms_mode_should_refuse_an_empty_or_missing_room_list() {
    invalid(
        load(&format!("{MINIMAL}chat = \"rooms\"\n"), &Env::default()),
        "join_rooms",
    );
    invalid(
        load(
            &format!("{MINIMAL}chat = \"rooms\"\njoin_rooms = []\n"),
            &Env::default(),
        ),
        "join_rooms",
    );
}

#[rstest]
#[case("plans")]
#[case("plans@")]
#[case("@rooms.chat.example.org")]
#[case("plans@rooms.chat.example.org/res")]
#[case("pl ans@rooms.chat.example.org")]
#[case("plans@rooms.chat.example.org\n")]
#[case("plans@other.example.net")]
#[case("plans@xchat.example.org")]
#[case("plans@xxchat.example.org")]
#[case("plans@.chat.example.org")]
#[case("plans@chat.example.org.evil.net")]
#[case("a@b@rooms.chat.example.org")]
fn a_room_must_be_a_bare_jid_on_the_agents_domain_or_a_subdomain(#[case] room: &str) {
    let room = room.replace('\n', "\\n");
    let file = format!("{MINIMAL}chat = \"rooms\"\njoin_rooms = [\"{room}\"]\n");
    invalid(load(&file, &Env::default()), "join_rooms");
}

#[rstest]
#[case("plans@chat.example.org")]
#[case("plans@rooms.chat.example.org")]
#[case("plans@a.b.chat.example.org")]
fn a_room_on_the_domain_or_below_it_should_be_accepted(#[case] room: &str) {
    let file = format!("{MINIMAL}chat = \"rooms\"\njoin_rooms = [\"{room}\"]\n");
    assert!(load(&file, &Env::default()).is_ok(), "{room}");
}

#[test]
fn join_rooms_in_dm_mode_should_still_be_validated_but_not_required() {
    let ok = format!("{MINIMAL}join_rooms = [\"plans@rooms.chat.example.org\"]\n");
    assert_eq!(load(&ok, &Env::default()).unwrap().chat, ChatMode::Dm);
    let bad = format!("{MINIMAL}join_rooms = [\"nope\"]\n");
    invalid(load(&bad, &Env::default()), "join_rooms");
}

#[rstest]
#[case("")]
#[case("with space")]
#[case("nick@host")]
#[case("nick/res")]
#[case("nick:x")]
#[case("nick\n")]
#[case("n\u{43e}ck")]
fn a_bad_nick_should_be_refused(#[case] nick: &str) {
    let nick = nick.replace('\n', "\\n");
    invalid(
        load(
            &rooms_file(&format!("room_nick = \"{nick}\"\n")),
            &Env::default(),
        ),
        "room_nick",
    );
}

#[test]
fn a_nick_of_64_characters_should_pass_and_65_should_not() {
    let ok = rooms_file(&format!("room_nick = \"{}\"\n", "n".repeat(64)));
    assert!(load(&ok, &Env::default()).is_ok());
    let bad = rooms_file(&format!("room_nick = \"{}\"\n", "n".repeat(65)));
    invalid(load(&bad, &Env::default()), "room_nick");
}

/// The file of `rooms_file` or `MINIMAL` with another JID, and no `room_nick`.
fn with_jid(file: &str, jid: &str) -> String {
    file.replace("agent@chat.example.org", jid)
}

// With no `room_nick`, the nick is the local part of the JID. A local part that is not a usable nick (here a `+`, or 65
// characters) is refused in rooms mode and costs nothing in DM mode, where no nick is used (#105).
#[rstest]
#[case::plus("a+b@chat.example.org".to_owned())]
#[case::too_long(format!("{}@chat.example.org", "n".repeat(65)))]
fn rooms_mode_should_refuse_a_jid_local_part_that_is_not_a_nick(#[case] jid: String) {
    let file = with_jid(&rooms_file(""), &jid);
    invalid(load(&file, &Env::default()), "room_nick");
}

#[rstest]
#[case::plus("a+b@chat.example.org".to_owned())]
#[case::too_long(format!("{}@chat.example.org", "n".repeat(65)))]
fn dm_mode_should_not_need_a_nick(#[case] jid: String) {
    let file = with_jid(MINIMAL, &jid);
    let s = load(&file, &Env::default()).unwrap();
    assert_eq!(s.chat, ChatMode::Dm);
}

#[test]
fn rooms_mode_should_use_a_usable_local_part_as_the_nick() {
    let file = with_jid(&rooms_file(""), "helper-1@chat.example.org");
    assert_eq!(load(&file, &Env::default()).unwrap().room_nick, "helper-1");
}

#[rstest]
#[case("room_rate_limit", 0)]
#[case("room_rate_limit", -1)]
#[case("room_rate_limit", 601)]
#[case("room_rate_limit", 4294967296)]
#[case("agent_turn_cap", 0)]
#[case("agent_turn_cap", -3)]
#[case("agent_turn_cap", 51)]
fn a_limit_out_of_range_should_refuse_to_start_and_never_mean_unlimited(
    #[case] key: &'static str,
    #[case] value: i64,
) {
    invalid(
        load(&rooms_file(&format!("{key} = {value}\n")), &Env::default()),
        key,
    );
}

#[rstest]
#[case("room_rate_limit", 1)]
#[case("room_rate_limit", 600)]
#[case("agent_turn_cap", 1)]
#[case("agent_turn_cap", 50)]
fn a_limit_at_either_end_of_its_range_should_pass(#[case] key: &'static str, #[case] value: i64) {
    assert!(load(&rooms_file(&format!("{key} = {value}\n")), &Env::default()).is_ok());
}

#[rstest]
#[case("room_rate_limit", "")]
#[case("room_rate_limit", "0")]
#[case("room_rate_limit", "-5")]
#[case("room_rate_limit", "1.5")]
#[case("room_rate_limit", "many")]
#[case("room_rate_limit", "601")]
#[case("agent_turn_cap", "0")]
#[case("agent_turn_cap", "-1")]
#[case("agent_turn_cap", "2.0")]
#[case("agent_turn_cap", "none")]
#[case("agent_turn_cap", "51")]
fn a_bad_limit_in_the_environment_should_refuse_to_start(
    #[case] key: &'static str,
    #[case] value: &str,
) {
    let mut env = Env::default();
    match key {
        "room_rate_limit" => env.room_rate_limit = Some(value.to_owned()),
        _ => env.agent_turn_cap = Some(value.to_owned()),
    }
    let result = load(&rooms_file(""), &env);
    // an empty variable counts as unset, like every other XAT_* variable; anything else bad refuses
    if value.is_empty() {
        assert!(result.is_ok());
    } else {
        invalid(result, key);
    }
}

#[rstest]
#[case("room_rate_limit = \"6\"\n")]
#[case("room_rate_limit = 6.5\n")]
#[case("agent_turn_cap = true\n")]
#[case("agent_turn_cap = \"none\"\n")]
#[case("join_rooms = \"plans@rooms.chat.example.org\"\n")]
#[case("chat = 1\n")]
fn a_value_of_the_wrong_type_should_refuse_to_start_and_not_be_echoed(#[case] line: &str) {
    let error = load(&rooms_file(line), &Env::default()).unwrap_err();
    assert!(matches!(error, ConfigError::Parse(_)), "{error:?}");
    let shown = error.to_string();
    for echoed in ["6.5", "none", "true"] {
        assert!(!shown.contains(echoed), "{shown}");
    }
}

#[test]
fn an_unknown_key_next_to_the_room_keys_should_still_be_refused() {
    let file = rooms_file("room_burst = 3\n");
    assert!(matches!(
        load(&file, &Env::default()),
        Err(ConfigError::Parse(_))
    ));
}

#[test]
fn both_mode_should_load_rooms_nick_and_limits_from_the_file() {
    let file = both_file("room_nick = \"helper\"\nroom_rate_limit = 20\nagent_turn_cap = 5\n");
    let s = load(&file, &Env::default()).expect("chat = both should be accepted");
    assert_eq!(s.chat, ChatMode::Both);
    assert_eq!(s.join_rooms, ["plans@rooms.chat.example.org"]);
    assert_eq!(s.room_nick, "helper");
    assert_eq!(s.room_rate_limit, 20);
    assert_eq!(s.agent_turn_cap, 5);
}

#[test]
fn both_mode_should_be_selectable_through_xat_chat_env() {
    let file = format!("{MINIMAL}join_rooms = [\"plans@rooms.chat.example.org\"]\n");
    let env = Env {
        chat: Some("both".to_owned()),
        ..Env::default()
    };
    let s = load(&file, &env).expect("XAT_CHAT=both should be accepted");
    assert_eq!(s.chat, ChatMode::Both);
    assert_eq!(s.join_rooms, ["plans@rooms.chat.example.org"]);
}

#[test]
fn both_mode_should_refuse_an_empty_or_missing_room_list() {
    invalid(
        load(&format!("{MINIMAL}chat = \"both\"\n"), &Env::default()),
        "join_rooms",
    );
    invalid(
        load(
            &format!("{MINIMAL}chat = \"both\"\njoin_rooms = []\n"),
            &Env::default(),
        ),
        "join_rooms",
    );
}

#[rstest]
#[case::plus("a+b@chat.example.org".to_owned())]
#[case::too_long(format!("{}@chat.example.org", "n".repeat(65)))]
fn both_mode_should_refuse_a_jid_local_part_that_is_not_a_nick(#[case] jid: String) {
    let file = with_jid(&both_file(""), &jid);
    invalid(load(&file, &Env::default()), "room_nick");
}
