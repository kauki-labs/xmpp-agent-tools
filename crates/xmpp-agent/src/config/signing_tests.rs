//! The `[signing]` settings: the keys of the humans and the rules for signed messages. Anything wrong stops the start.

use std::path::{Path, PathBuf};

use rstest::rstest;

use super::*;

const MINIMAL: &str = "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\napprovers = [\"bob@chat.example.org\"]\n";
const ALICE: &str = "alice@chat.example.org";
const BOB: &str = "bob@chat.example.org";

fn load(file: &str, env: &Env) -> Result<Settings, ConfigError> {
    let read = |_: &Path| Ok("s3cret-pw\n".to_owned());
    Settings::load(Some(file), env, &read)
}

/// The base file, then the `[signing]` table: a table must come after the plain keys.
fn with_signing(table: &str) -> String {
    format!("{MINIMAL}\n[signing]\n{table}")
}

fn invalid(result: Result<Settings, ConfigError>, wanted: &'static str) {
    assert!(
        matches!(&result, Err(ConfigError::Invalid { field, .. }) if *field == wanted),
        "{wanted}: {result:?}"
    );
}

fn keys(pairs: &[(&str, &str)]) -> String {
    let mut out = "[signing.keys]\n".to_owned();
    for (jid, path) in pairs {
        out.push_str(&format!("\"{jid}\" = \"{path}\"\n"));
    }
    out
}

#[test]
fn the_defaults_are_no_keys_a_five_minute_window_and_nothing_required() {
    let s = load(MINIMAL, &Env::default()).unwrap();
    assert_eq!(s.signing, SigningSettings::default());
    assert!(s.signing.keys.is_empty());
    assert_eq!(s.signing.window_secs, 300);
    assert_eq!(s.signing.skew_secs, 30);
    assert!(!s.signing.require_approvals && !s.signing.require_prompts);
}

#[test]
fn the_file_sets_keys_window_skew_and_both_requirements() {
    let file = with_signing(&format!(
        "window_secs = 120\nskew_secs = 10\nrequire_signed_approvals = true\nrequire_signed_prompts = true\n{}",
        keys(&[(ALICE, "/etc/xat/alice.asc"), (BOB, "/etc/xat/bob.asc")])
    ));
    let s = load(&file, &Env::default()).unwrap();
    assert_eq!(s.signing.window_secs, 120);
    assert_eq!(s.signing.skew_secs, 10);
    assert!(s.signing.require_approvals && s.signing.require_prompts);
    assert_eq!(
        s.signing.keys.get(ALICE),
        Some(&PathBuf::from("/etc/xat/alice.asc"))
    );
    assert_eq!(
        s.signing.keys.get(BOB),
        Some(&PathBuf::from("/etc/xat/bob.asc"))
    );
    assert_eq!(s.signing.keys.len(), 2);
}

#[test]
fn the_environment_wins_over_the_file_for_every_signing_setting() {
    let file = with_signing(&format!(
        "window_secs = 120\nskew_secs = 10\nrequire_signed_approvals = true\n{}",
        keys(&[(ALICE, "/etc/xat/alice.asc")])
    ));
    let env = Env {
        signing_keys: Some(format!("{BOB}=/run/bob.asc, {ALICE}=/run/alice.asc")),
        signing_window_secs: Some("600".to_owned()),
        signing_skew_secs: Some("20".to_owned()),
        require_signed_approvals: Some("false".to_owned()),
        require_signed_prompts: Some("true".to_owned()),
        ..Env::default()
    };
    let s = load(&file, &env).unwrap();
    assert_eq!(s.signing.window_secs, 600);
    assert_eq!(s.signing.skew_secs, 20);
    assert!(!s.signing.require_approvals);
    assert!(s.signing.require_prompts);
    // the environment list replaces the file's whole table
    assert_eq!(s.signing.keys.len(), 2);
    assert_eq!(
        s.signing.keys.get(ALICE),
        Some(&PathBuf::from("/run/alice.asc"))
    );
    assert_eq!(
        s.signing.keys.get(BOB),
        Some(&PathBuf::from("/run/bob.asc"))
    );
}

#[test]
fn a_key_jid_is_lowercased_like_the_other_jids() {
    let file = with_signing(&keys(&[("Alice@Chat.Example.org", "/etc/xat/alice.asc")]));
    let s = load(&file, &Env::default()).unwrap();
    assert!(s.signing.keys.contains_key(ALICE));
}

#[rstest]
#[case::zero("window_secs = 0\n")]
#[case::negative("window_secs = -1\n")]
#[case::over_the_limit("window_secs = 3601\n")]
fn a_bad_window_stops_the_start(#[case] line: &str) {
    invalid(
        load(&with_signing(line), &Env::default()),
        "signing.window_secs",
    );
}

#[rstest]
#[case::zero("skew_secs = 0\n")]
#[case::over_the_limit("skew_secs = 301\n")]
fn a_bad_skew_stops_the_start(#[case] line: &str) {
    invalid(
        load(&with_signing(line), &Env::default()),
        "signing.skew_secs",
    );
}

#[test]
fn the_limits_themselves_are_accepted() {
    for (window, skew) in [(1, 1), (3600, 300)] {
        let s = load(
            &with_signing(&format!("window_secs = {window}\nskew_secs = {skew}\n")),
            &Env::default(),
        )
        .unwrap();
        assert_eq!((s.signing.window_secs, s.signing.skew_secs), (window, skew));
    }
}

#[rstest]
#[case::text("abc")]
#[case::fraction("1.5")]
#[case::over("99999")]
fn a_bad_number_in_the_environment_stops_the_start(#[case] value: &str) {
    let env = Env {
        signing_window_secs: Some(value.to_owned()),
        ..Env::default()
    };
    invalid(load(MINIMAL, &env), "signing.window_secs");
    let env = Env {
        signing_skew_secs: Some(value.to_owned()),
        ..Env::default()
    };
    invalid(load(MINIMAL, &env), "signing.skew_secs");
}

#[rstest]
#[case("yes")]
#[case("1")]
#[case("TRUE")]
#[case("on")]
#[case(" true")]
fn only_true_and_false_are_a_flag_in_the_environment(#[case] value: &str) {
    let env = Env {
        require_signed_approvals: Some(value.to_owned()),
        ..Env::default()
    };
    invalid(load(MINIMAL, &env), "signing.require_signed_approvals");
    let env = Env {
        require_signed_prompts: Some(value.to_owned()),
        ..Env::default()
    };
    invalid(load(MINIMAL, &env), "signing.require_signed_prompts");
}

#[rstest]
#[case::not_a_jid("alice")]
#[case::with_resource("alice@chat.example.org/phone")]
#[case::two_ats("a@b@chat.example.org")]
fn a_key_for_something_that_is_not_a_bare_jid_stops_the_start(#[case] jid: &str) {
    let file = with_signing(&keys(&[(jid, "/etc/xat/k.asc")]));
    invalid(load(&file, &Env::default()), "signing.keys");
}

#[test]
fn a_key_for_a_jid_that_may_neither_talk_nor_approve_stops_the_start() {
    let file = with_signing(&keys(&[("carol@chat.example.org", "/etc/xat/carol.asc")]));
    invalid(load(&file, &Env::default()), "signing.keys");
}

#[rstest]
#[case::empty("")]
#[case::relative("keys/alice.asc")]
#[case::dot_relative("./alice.asc")]
fn a_key_path_must_be_absolute(#[case] path: &str) {
    let file = with_signing(&keys(&[(ALICE, path)]));
    invalid(load(&file, &Env::default()), "signing.keys");
}

#[test]
fn two_entries_for_one_jid_after_lowercasing_stop_the_start() {
    let file = with_signing(&keys(&[
        (ALICE, "/a.asc"),
        ("ALICE@chat.example.org", "/b.asc"),
    ]));
    invalid(load(&file, &Env::default()), "signing.keys");
    let env = Env {
        signing_keys: Some(format!("{ALICE}=/a.asc {ALICE}=/b.asc")),
        ..Env::default()
    };
    invalid(load(MINIMAL, &env), "signing.keys");
}

#[rstest]
#[case::no_equals("alice@chat.example.org")]
#[case::no_path("alice@chat.example.org=")]
#[case::no_jid("=/etc/xat/alice.asc")]
fn a_malformed_key_list_in_the_environment_stops_the_start(#[case] list: &str) {
    let env = Env {
        signing_keys: Some(list.to_owned()),
        ..Env::default()
    };
    invalid(load(MINIMAL, &env), "signing.keys");
    // refused as a malformed entry, not by a later check of the JID or the path (which also name this field)
    let reason = load(MINIMAL, &env).unwrap_err().to_string();
    assert!(
        reason.contains("each entry must be <jid>=<path>"),
        "{reason}"
    );
}

#[test]
fn requiring_signed_prompts_needs_a_key_for_someone_who_may_talk() {
    // Bob only approves: his key does not help a prompt
    let file = with_signing(&format!(
        "require_signed_prompts = true\n{}",
        keys(&[(BOB, "/b.asc")])
    ));
    invalid(
        load(&file, &Env::default()),
        "signing.require_signed_prompts",
    );
    let file = with_signing("require_signed_prompts = true\n");
    invalid(
        load(&file, &Env::default()),
        "signing.require_signed_prompts",
    );
    let file = with_signing(&format!(
        "require_signed_prompts = true\n{}",
        keys(&[(ALICE, "/a.asc")])
    ));
    assert!(
        load(&file, &Env::default())
            .unwrap()
            .signing
            .require_prompts
    );
}

#[test]
fn requiring_signed_approvals_needs_a_key_for_an_approver() {
    // Alice only talks: her key does not help an approval
    let file = with_signing(&format!(
        "require_signed_approvals = true\n{}",
        keys(&[(ALICE, "/a.asc")])
    ));
    invalid(
        load(&file, &Env::default()),
        "signing.require_signed_approvals",
    );
    let file = with_signing("require_signed_approvals = true\n");
    invalid(
        load(&file, &Env::default()),
        "signing.require_signed_approvals",
    );
    let file = with_signing(&format!(
        "require_signed_approvals = true\n{}",
        keys(&[(BOB, "/b.asc")])
    ));
    assert!(
        load(&file, &Env::default())
            .unwrap()
            .signing
            .require_approvals
    );
}

const CAROL: &str = "carol@chat.example.org";
const DAVE: &str = "dave@chat.example.org";
const BOT: &str = "bot-x@chat.example.org";

/// Two humans may talk, two may approve; `extra` is the rest of the file (the requirement and the keys).
fn two_and_two(extra: &str) -> String {
    format!(
        "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"{ALICE}\", \"{DAVE}\", \"{BOT}\"]\napprovers = [\"{BOB}\", \"{CAROL}\"]\n\n[signing]\n{extra}"
    )
}

fn message(result: Result<Settings, ConfigError>) -> String {
    result.expect_err("refused").to_string()
}

#[test]
fn requiring_signed_approvals_refuses_the_start_and_names_every_approver_without_a_key() {
    let file = two_and_two(&format!(
        "require_signed_approvals = true\n{}",
        keys(&[(BOB, "/b.asc")])
    ));
    let shown = message(load(&file, &Env::default()));
    assert!(
        shown.contains("signing.require_signed_approvals"),
        "{shown}"
    );
    assert!(shown.contains(CAROL) && !shown.contains(BOB), "{shown}");
    let file = two_and_two(&format!(
        "require_signed_approvals = true\n{}",
        keys(&[(BOB, "/b.asc"), (CAROL, "/c.asc")])
    ));
    assert!(
        load(&file, &Env::default())
            .unwrap()
            .signing
            .require_approvals
    );
}

#[test]
fn requiring_signed_prompts_refuses_the_start_and_names_every_human_without_a_key() {
    let file = two_and_two(&format!(
        "require_signed_prompts = true\n{}",
        keys(&[(ALICE, "/a.asc")])
    ));
    let shown = message(load(&file, &Env::default()));
    assert!(shown.contains("signing.require_signed_prompts"), "{shown}");
    assert!(shown.contains(DAVE) && !shown.contains(ALICE), "{shown}");
    // the bot in `allowed` cannot sign and is not asked for a key
    assert!(!shown.contains(BOT), "{shown}");
    let file = two_and_two(&format!(
        "require_signed_prompts = true\n{}",
        keys(&[(ALICE, "/a.asc"), (DAVE, "/d.asc")])
    ));
    assert!(
        load(&file, &Env::default())
            .unwrap()
            .signing
            .require_prompts
    );
}

#[test]
fn a_requirement_set_in_the_environment_needs_the_same_keys() {
    let env = Env {
        require_signed_approvals: Some("true".to_owned()),
        ..Env::default()
    };
    let file = two_and_two(&keys(&[(BOB, "/b.asc")]));
    let shown = message(load(&file, &env));
    assert!(shown.contains(CAROL), "{shown}");
}

#[test]
fn an_unknown_key_in_the_signing_table_is_refused() {
    invalid_parse(&with_signing("require_everything = true\n"));
}

fn invalid_parse(file: &str) {
    let result = load(file, &Env::default());
    assert!(matches!(result, Err(ConfigError::Parse(_))), "{result:?}");
}

#[test]
fn a_flag_with_a_wrong_type_in_the_file_is_a_parse_error() {
    invalid_parse(&with_signing("require_signed_prompts = \"true\"\n"));
}
