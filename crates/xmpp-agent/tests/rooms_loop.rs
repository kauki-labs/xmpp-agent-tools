//! The session loop in room mode: the real ACP session talking to the scripted fake agent, and a fake chat. Everything the loop says
//! goes to the room, never to a person.

mod support;

use support::{ALICE, BOB, CAROL, Rig, settings};
use xmpp_agent::config::{ChatMode, Settings};
use xmpp_agent::log::LogEvent;

const ROOM: &str = "plans@rooms.chat.example.org";
const OTHER_ROOM: &str = "lab@rooms.chat.example.org";
const BOT: &str = "bot-x@chat.example.org";

/// Alice and a bot may talk to the agent (nick `helper`), Bob only decides approvals, Carol is a stranger.
fn room_settings() -> Settings {
    let mut s = settings();
    s.chat = ChatMode::Rooms;
    s.join_rooms = vec![ROOM.to_owned()];
    s.room_nick = "helper".to_owned();
    s.allowed = vec![ALICE.to_owned(), BOT.to_owned()];
    s.approvers = vec![BOB.to_owned()];
    s
}

fn phone(jid: &str) -> String {
    format!("{jid}/phone")
}

#[tokio::test]
async fn a_message_that_names_the_agent_should_be_answered_in_the_room_with_a_tool_line() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    let bodies = rig.chat.bodies(ROOM);
    assert_eq!(bodies.len(), 2, "{bodies:?}");
    assert!(
        bodies[0].starts_with("tool: ") && bodies[0].contains("ls"),
        "{bodies:?}"
    );
    assert_eq!(bodies[1], "hello", "the mention is not part of the prompt");
    assert!(
        rig.chat.bodies(ALICE).is_empty(),
        "nothing goes to a person"
    );
    assert!(rig.chat.states(ALICE).is_empty() && rig.chat.states(ROOM).is_empty());
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_message_that_does_not_name_the_agent_should_never_reach_it() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    for body in [
        "hello",
        "ask",
        "helpers: hello",
        "the helper is slow",
        "1",
        "/etc/hosts",
        "/nope",
    ] {
        rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), body)
            .await;
    }
    rig.chat.assert_quiet().await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "@helper hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_command_should_work_in_the_room_without_a_mention_and_answer_there() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "/status")
        .await;
    let status = rig.chat.wait_for(ROOM, "").await;
    assert!(!status.is_empty());
    assert!(rig.chat.bodies(ALICE).is_empty());
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "/stop")
        .await;
    rig.chat.wait_for(ROOM, "Nothing to stop.").await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: /new")
        .await;
    rig.chat.wait_for(ROOM, "New session started.").await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_sender_who_may_not_talk_or_whose_real_jid_is_hidden_should_be_ignored_and_logged() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "carol", Some(&phone(CAROL)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "alice", None, "helper: hello").await;
    rig.groupchat(ROOM, "helper", None, "helper: hello").await;
    rig.chat.assert_quiet().await;
    let log = rig.log.events();
    let ignored = log
        .iter()
        .filter(|e| matches!(e, LogEvent::IgnoredSender { .. }))
        .count();
    assert_eq!(ignored, 4, "{log:?}");
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn the_agents_own_messages_edits_and_other_rooms_should_be_ignored() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.event(xmpp_agent_xmpp::Event::Groupchat {
        room: ROOM.to_owned(),
        nick: "helper".to_owned(),
        real_jid: Some(phone(ALICE)),
        id: None,
        body: "helper: hello".to_owned(),
        replaces: None,
        from_self: true,
    })
    .await;
    rig.event(xmpp_agent_xmpp::Event::Groupchat {
        room: ROOM.to_owned(),
        nick: "alice".to_owned(),
        real_jid: Some(phone(ALICE)),
        id: Some("2".to_owned()),
        body: "helper: hello".to_owned(),
        replaces: Some("1".to_owned()),
        from_self: false,
    })
    .await;
    rig.groupchat(OTHER_ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.say(ALICE, "hello").await;
    rig.chat.assert_quiet().await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn an_approval_should_be_asked_in_the_room_and_decided_by_the_approvers_bare_answer() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    let ask = rig.chat.wait_for(ROOM, "Approval #").await;
    assert!(ask.contains("touch a.txt"), "{ask}");
    assert!(rig.chat.bodies(BOB).is_empty() && rig.chat.bodies(ALICE).is_empty());
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "1").await;
    rig.chat.wait_for(ROOM, "allowed:allow").await;
    let log = rig.log.events();
    assert!(
        log.iter().any(|e| matches!(e, LogEvent::ApprovalDecided { behavior, reason, .. } if behavior == "allow" && reason == "approved")),
        "{log:?}"
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_stranger_and_a_non_approver_should_not_decide_an_approval_in_the_room() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM, "Approval #a1").await;
    rig.groupchat(ROOM, "carol", Some(&phone(CAROL)), "1").await;
    rig.groupchat(ROOM, "carol", Some(&phone(CAROL)), "#a1 1")
        .await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "1").await;
    rig.groupchat(ROOM, "bob", None, "1").await;
    // Alice may talk but is not an approver: she is told so, and nothing is allowed
    rig.chat.wait_for(ROOM, "approver").await;
    rig.chat.assert_quiet().await;
    assert!(!rig.chat.bodies(ROOM).iter().any(|b| b.contains("allowed:")));
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "3").await;
    rig.chat.wait_for(ROOM, "rejected:reject").await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn an_approvers_bare_one_should_count_only_while_an_approval_is_pending_in_the_room() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "1").await;
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "2").await;
    rig.chat.assert_quiet().await;
    assert!(
        rig.log
            .events()
            .iter()
            .all(|e| !matches!(e, LogEvent::ApprovalDecided { .. }))
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn the_rate_limit_should_drop_the_messages_over_it_without_a_word() {
    let mut s = room_settings();
    s.room_rate_limit = 2;
    let rig = Rig::start_room(s, ROOM).await;
    for _ in 0..4 {
        rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
            .await;
    }
    rig.chat.wait_for(ROOM, "hello").await;
    rig.chat.assert_quiet().await;
    let answers = rig
        .chat
        .bodies(ROOM)
        .iter()
        .filter(|b| *b == "hello")
        .count();
    assert_eq!(answers, 2, "{:?}", rig.chat.bodies(ROOM));
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_bot_should_get_a_turn_cap_until_a_human_speaks() {
    let mut s = room_settings();
    s.agent_turn_cap = 1;
    let rig = Rig::start_room(s, ROOM).await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.chat.assert_quiet().await;
    assert_eq!(
        rig.chat
            .bodies(ROOM)
            .iter()
            .filter(|b| *b == "hello")
            .count(),
        1
    );
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for_count(ROOM, "hello", 2).await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.chat.wait_for_count(ROOM, "hello", 3).await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_dm_loop_should_still_ignore_room_messages() {
    let rig = Rig::start(settings()).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "hello")
        .await;
    rig.chat.assert_quiet().await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_bot_message_over_the_turn_cap_should_not_use_a_token_of_the_rate_limit() {
    let mut s = room_settings();
    s.room_rate_limit = 2;
    s.agent_turn_cap = 1;
    let rig = Rig::start_room(s, ROOM).await;
    // the bot's first turn takes one of the two tokens; its second is over the cap and must take none
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.chat.wait_for_count(ROOM, "hello", 1).await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.chat.assert_quiet().await;
    // so Alice still has the second token
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for_count(ROOM, "hello", 2).await;
    rig.finish().await.expect("clean end");
}

fn series(family: &str) -> String {
    format!("{family}{{room=\"{ROOM}\"}}")
}

fn ended(reason: &str) -> String {
    format!("xmppagent_turns_ended_total{{room=\"{ROOM}\",stop_reason=\"{reason}\"}}")
}

fn dropped(reason: &str) -> String {
    format!("xmppagent_messages_dropped_total{{room=\"{ROOM}\",reason=\"{reason}\"}}")
}

#[tokio::test]
async fn a_turn_should_count_as_started_and_ended_with_its_stop_reason_and_the_gauge_should_come_back_to_zero()
 {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    assert_eq!(
        rig.metric(&series("xmppagent_turns_started_total")),
        Some(0)
    );
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    rig.wait_metric(&series("xmppagent_turns_started_total"), 1)
        .await;
    rig.wait_metric(&ended("end_turn"), 1).await;
    rig.wait_metric(&series("xmppagent_busy_sessions"), 0).await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn the_busy_gauge_should_be_one_while_a_turn_waits_for_an_approval() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM, "Approval #").await;
    rig.wait_metric(&series("xmppagent_busy_sessions"), 1).await;
    assert_eq!(rig.metric(&ended("end_turn")), Some(0));
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "1").await;
    rig.chat.wait_for(ROOM, "allowed:allow").await;
    rig.wait_metric(&series("xmppagent_busy_sessions"), 0).await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn an_approval_should_count_as_asked_then_approved_and_not_denied() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM, "Approval #").await;
    rig.wait_metric(&series("xmppagent_approvals_asked_total"), 1)
        .await;
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_approved_total")),
        Some(0)
    );
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "1").await;
    rig.wait_metric(&series("xmppagent_approvals_approved_total"), 1)
        .await;
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_denied_total")),
        Some(0)
    );
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_timed_out_total")),
        Some(0)
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_refused_approval_should_count_as_denied_and_not_approved() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM, "Approval #").await;
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "3").await;
    rig.wait_metric(&series("xmppagent_approvals_denied_total"), 1)
        .await;
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_approved_total")),
        Some(0)
    );
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_timed_out_total")),
        Some(0)
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn an_approval_nobody_answers_should_count_as_timed_out_and_not_denied() {
    let mut s = room_settings();
    s.approval_timeout = std::time::Duration::from_secs(1);
    let rig = Rig::start_room(s, ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.wait_metric(&series("xmppagent_approvals_timed_out_total"), 1)
        .await;
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_denied_total")),
        Some(0)
    );
    assert_eq!(
        rig.metric(&series("xmppagent_approvals_approved_total")),
        Some(0)
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_message_for_nobody_should_count_as_not_addressed_and_one_for_the_agent_should_not() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "hello")
        .await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "/nope")
        .await;
    rig.wait_metric(&dropped("not_addressed"), 2).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    assert_eq!(rig.metric(&dropped("not_addressed")), Some(2));
    assert_eq!(
        rig.metric(&series("xmppagent_turns_started_total")),
        Some(1)
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_message_from_a_sender_who_may_not_talk_should_count_as_sender_not_allowed() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "carol", Some(&phone(CAROL)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "bob", Some(&phone(BOB)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "alice", None, "helper: hello").await;
    rig.wait_metric(&dropped("sender_not_allowed"), 3).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    assert_eq!(rig.metric(&dropped("sender_not_allowed")), Some(3));
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_message_over_the_rate_limit_should_count_as_rate_limit_and_not_as_turn_cap() {
    let mut s = room_settings();
    s.room_rate_limit = 1;
    let rig = Rig::start_room(s, ROOM).await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.wait_metric(&dropped("rate_limit"), 1).await;
    assert_eq!(rig.metric(&dropped("turn_cap")), Some(0));
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn a_message_over_the_turn_cap_should_count_as_turn_cap_and_not_as_rate_limit() {
    let mut s = room_settings();
    s.agent_turn_cap = 1;
    let rig = Rig::start_room(s, ROOM).await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    rig.groupchat(ROOM, "x", Some(&phone(BOT)), "helper: hello")
        .await;
    rig.wait_metric(&dropped("turn_cap"), 1).await;
    assert_eq!(rig.metric(&dropped("rate_limit")), Some(0));
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn an_agent_that_dies_should_count_as_an_exit_and_leave_the_gauge_at_zero() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    assert_eq!(rig.metric(&series("xmppagent_acp_exits_total")), Some(0));
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: die")
        .await;
    rig.wait_metric(&series("xmppagent_acp_exits_total"), 1)
        .await;
    rig.wait_metric(&series("xmppagent_busy_sessions"), 0).await;
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn only_the_room_of_the_loop_should_count() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(OTHER_ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), "helper: hello")
        .await;
    rig.chat.wait_for(ROOM, "hello").await;
    assert_eq!(
        rig.metric(&series("xmppagent_turns_started_total")),
        Some(1)
    );
    assert!(
        !rig.metrics.render().contains("lab@"),
        "{}",
        rig.metrics.render()
    );
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn no_series_should_carry_the_text_of_a_message() {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    for body in ["helper: hello", "secret-token-123 please", "/nope"] {
        rig.groupchat(ROOM, "alice", Some(&phone(ALICE)), body)
            .await;
    }
    rig.groupchat(
        ROOM,
        "carol",
        Some(&phone(CAROL)),
        "helper: carol-says-this",
    )
    .await;
    rig.chat.wait_for(ROOM, "hello").await;
    rig.wait_metric(&dropped("sender_not_allowed"), 1).await;
    let text = rig.metrics.render();
    for needle in ["secret-token", "carol", "alice", "nope", "hello"] {
        assert!(!text.contains(needle), "{needle}\n{text}");
    }
    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn chatter_from_a_stranger_should_count_as_not_addressed_and_only_a_request_as_sender_not_allowed()
 {
    let rig = Rig::start_room(room_settings(), ROOM).await;
    rig.groupchat(ROOM, "carol", Some(&phone(CAROL)), "good morning all")
        .await;
    rig.groupchat(ROOM, "carol", None, "lunch?").await;
    rig.wait_metric(&dropped("not_addressed"), 2).await;
    assert_eq!(rig.metric(&dropped("sender_not_allowed")), Some(0));
    rig.groupchat(ROOM, "carol", Some(&phone(CAROL)), "helper: hello")
        .await;
    rig.groupchat(ROOM, "carol", None, "helper: hello").await;
    rig.wait_metric(&dropped("sender_not_allowed"), 2).await;
    assert_eq!(rig.metric(&dropped("not_addressed")), Some(2));
    rig.finish().await.expect("clean end");
}
