//! The session loop in hybrid (`both`) mode: one shared ACP session serving both direct messages
//! and joined rooms, routing replies, chat states, approvals, and limits per channel.

mod support;

use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use support::{ALICE, BOB, CAROL, Rig, settings};
use xmpp_agent::config::{ChatMode, ChatSurface, Settings};
use xmpp_agent::log::LogEvent;
use xmpp_agent_signing::Keys;

const ROOM_A: &str = "plans@rooms.chat.example.org";
const ROOM_B: &str = "lab@rooms.chat.example.org";
const UNJOINED_ROOM: &str = "other@rooms.chat.example.org";
const BOT: &str = "bot-x@chat.example.org";
const T0: i64 = 1_796_040_000;

fn both_settings(rooms: &[&str]) -> Settings {
    let mut s = settings();
    s.chat = ChatMode::Both;
    s.join_rooms = rooms.iter().map(|r| (*r).to_owned()).collect();
    s.room_nick = "helper".to_owned();
    s.allowed = vec![ALICE.to_owned(), BOT.to_owned()];
    s.approvers = vec![BOB.to_owned()];
    s
}

fn phone(jid: &str) -> String {
    format!("{jid}/phone")
}

fn vector(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../xmpp-agent-signing/tests/vectors")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn signing_keys() -> Arc<Keys> {
    let dir = std::env::temp_dir().join(format!(
        "xat-both-signing-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("dir");
    let mut files = HashMap::new();
    for (jid, name) in [(ALICE, "alice.pub.asc"), (BOB, "bob.pub.asc")] {
        let path = dir.join(name);
        fs::write(&path, vector(name)).expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod");
        files.insert(jid.to_owned(), path);
    }
    Arc::new(Keys::load(&files).expect("the keys load"))
}

#[tokio::test]
async fn both_mode_should_route_dm_and_room_replies_back_to_their_own_channels() {
    let rig = Rig::start_both(both_settings(&[ROOM_A, ROOM_B]), &[ROOM_A, ROOM_B]).await;

    // Direct message -> reply via DM with chat states, nothing in rooms.
    rig.say(&phone(ALICE), "hello-dm").await;
    rig.chat.wait_for(ALICE, "hello-dm").await;
    rig.chat.wait_for_state(ALICE, "composing").await;
    rig.chat.wait_for_state(ALICE, "active").await;
    assert!(rig.chat.bodies(ROOM_A).is_empty());
    assert!(rig.chat.bodies(ROOM_B).is_empty());

    // Mention in room A -> reply in room A, no chat state, nothing in DM or room B.
    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: hello-a")
        .await;
    rig.chat.wait_for(ROOM_A, "hello-a").await;
    assert!(rig.chat.states(ROOM_A).is_empty());
    assert!(rig.chat.bodies(ROOM_B).is_empty());
    assert!(!rig.chat.bodies(ALICE).iter().any(|b| b.contains("hello-a")));

    // Mention in room B -> reply in room B (mixed-case room JID normalized).
    rig.groupchat(
        "LAB@ROOMS.CHAT.EXAMPLE.ORG",
        "alice",
        Some(&phone(ALICE)),
        "@helper hello-b",
    )
    .await;
    rig.chat.wait_for(ROOM_B, "hello-b").await;
    assert!(rig.chat.states(ROOM_B).is_empty());

    // Unjoined room is ignored.
    rig.groupchat(
        UNJOINED_ROOM,
        "alice",
        Some(&phone(ALICE)),
        "helper: ignored",
    )
    .await;
    rig.chat.assert_quiet().await;

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_route_local_commands_back_to_the_channel_that_sent_them() {
    let rig = Rig::start_both(both_settings(&[ROOM_A]), &[ROOM_A]).await;

    rig.say(ALICE, "/status").await;
    rig.chat.wait_for(ALICE, "Session:").await;
    assert!(rig.chat.bodies(ROOM_A).is_empty());

    rig.say(ALICE, "!help").await;
    rig.chat.wait_for(ALICE, "Commands:").await;
    assert!(rig.chat.bodies(ROOM_A).is_empty());

    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "!status")
        .await;
    rig.chat.wait_for(ROOM_A, "Session:").await;

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_enforce_sender_checks_and_room_limits_without_blocking_dms() {
    let mut s = both_settings(&[ROOM_A, ROOM_B]);
    s.room_rate_limit = 1;
    s.agent_turn_cap = 1;
    let rig = Rig::start_both(s, &[ROOM_A, ROOM_B]).await;

    // Unauthorized DM sender, unaddressed room message, and hidden real_jid in room are all dropped.
    rig.say(&phone(CAROL), "hello").await;
    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "just chatter")
        .await;
    rig.groupchat(ROOM_A, "alice", None, "helper: hidden").await;
    rig.chat.assert_quiet().await;

    // Exhaust room A's rate limit (1/min).
    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: first-a")
        .await;
    rig.chat.wait_for(ROOM_A, "first-a").await;
    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: second-a")
        .await;
    rig.chat.assert_quiet().await;

    // Room B and DMs must remain unaffected by room A's rate limit.
    rig.groupchat(ROOM_B, "alice", Some(&phone(ALICE)), "helper: first-b")
        .await;
    rig.chat.wait_for(ROOM_B, "first-b").await;
    rig.say(ALICE, "dm-still-works").await;
    rig.chat.wait_for(ALICE, "dm-still-works").await;

    // Room-scoped drops carry room="..." labels; DM drops stay on the unlabeled series.
    rig.wait_metric(
        &format!("xmppagent_messages_dropped_total{{room=\"{ROOM_A}\",reason=\"rate_limit\"}}"),
        1,
    )
    .await;
    rig.wait_metric(
        &format!("xmppagent_messages_dropped_total{{room=\"{ROOM_A}\",reason=\"not_addressed\"}}"),
        1,
    )
    .await;
    rig.wait_metric(
        &format!(
            "xmppagent_messages_dropped_total{{room=\"{ROOM_A}\",reason=\"sender_not_allowed\"}}"
        ),
        1,
    )
    .await;
    rig.wait_metric(
        "xmppagent_messages_dropped_total{reason=\"sender_not_allowed\"}",
        1,
    )
    .await;
    assert_eq!(
        rig.metric(&format!(
            "xmppagent_turns_started_total{{room=\"{ROOM_A}\"}}"
        )),
        Some(1)
    );
    assert_eq!(
        rig.metric(&format!(
            "xmppagent_turns_started_total{{room=\"{ROOM_B}\"}}"
        )),
        Some(1)
    );
    assert_eq!(rig.metric("xmppagent_turns_started_total"), Some(1));

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_enforce_bot_turn_cap_independently_per_room_and_allow_dms() {
    let mut s = both_settings(&[ROOM_A, ROOM_B]);
    s.agent_turn_cap = 1;
    let rig = Rig::start_both(s, &[ROOM_A, ROOM_B]).await;

    // Bot gets 1 turn in ROOM_A; second consecutive bot message in ROOM_A is dropped by turn_cap.
    rig.groupchat(ROOM_A, "bot", Some(&phone(BOT)), "helper: bot-a1")
        .await;
    rig.chat.wait_for(ROOM_A, "bot-a1").await;
    rig.groupchat(ROOM_A, "bot", Some(&phone(BOT)), "helper: bot-a2")
        .await;
    rig.wait_metric(
        &format!("xmppagent_messages_dropped_total{{room=\"{ROOM_A}\",reason=\"turn_cap\"}}"),
        1,
    )
    .await;

    // Bot still has its own 1-turn budget in ROOM_B, and Alice's DM still works.
    rig.groupchat(ROOM_B, "bot", Some(&phone(BOT)), "helper: bot-b1")
        .await;
    rig.chat.wait_for(ROOM_B, "bot-b1").await;
    rig.say(ALICE, "dm-during-cap").await;
    rig.chat.wait_for(ALICE, "dm-during-cap").await;

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_route_room_and_dm_approvals_to_the_originating_channel() {
    let rig = Rig::start_both(both_settings(&[ROOM_A]), &[ROOM_A]).await;

    // Room-originated turn asks approval in ROOM_A (not DM to Bob).
    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM_A, "Approval #a1").await;
    assert!(rig.chat.bodies(BOB).is_empty());
    assert!(rig.chat.bodies(ALICE).is_empty());

    // Approver answers in ROOM_A -> turn output goes to ROOM_A.
    rig.groupchat(ROOM_A, "bob", Some(&phone(BOB)), "1").await;
    rig.chat.wait_for(ROOM_A, "allowed:allow").await;
    assert!(rig.chat.bodies(ALICE).is_empty());

    // DM-originated turn asks approval via DM to approver (Bob), not ROOM_A.
    let room_before = rig.chat.bodies(ROOM_A).len();
    rig.say(ALICE, "ask").await;
    rig.chat.wait_for(BOB, "Approval #a2").await;
    assert_eq!(rig.chat.bodies(ROOM_A).len(), room_before);

    // Bob answers via DM -> confirmation to Bob, turn output to Alice.
    rig.say(BOB, "1").await;
    rig.chat.wait_for(ALICE, "allowed:allow").await;
    assert_eq!(rig.chat.bodies(ROOM_A).len(), room_before);

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_allow_dm_approver_reply_to_unblock_a_room_turn_and_deliver_output_to_room()
 {
    let rig = Rig::start_both(both_settings(&[ROOM_A]), &[ROOM_A]).await;

    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM_A, "Approval #a1").await;

    // Bob approves via DM; confirmation goes to Bob, while the turn still completes in ROOM_A.
    rig.say(BOB, "1").await;
    rig.chat.wait_for(ROOM_A, "allowed:allow").await;
    assert!(rig.chat.bodies(ALICE).is_empty());

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_send_approval_timeout_notice_to_the_channel_where_it_was_asked() {
    let mut s = both_settings(&[ROOM_A]);
    s.approval_timeout = Duration::from_secs(1);
    let rig = Rig::start_both(s, &[ROOM_A]).await;

    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: ask")
        .await;
    rig.chat.wait_for(ROOM_A, "Approval #a1").await;
    rig.chat.wait_for(ROOM_A, "timed out").await;
    assert!(rig.chat.bodies(BOB).is_empty());

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_check_signed_message_target_per_channel() {
    let mut s = both_settings(&[ROOM_A]);
    s.signing.require_prompts = true;
    let clock = Arc::new(AtomicI64::new(T0 - 100));
    let wall = Arc::clone(&clock);
    let rig = Rig::start_both_configured(s, &[ROOM_A], move |session| {
        session.with_signing(
            signing_keys(),
            Arc::new(move || wall.load(Ordering::SeqCst)),
        )
    })
    .await;
    clock.store(T0 + 10, Ordering::SeqCst);

    // Room-targeted signature sent in a DM must be refused as wrong-room.
    rig.say(ALICE, &vector("loop.alice.room-prompt.asc")).await;
    rig.chat.assert_quiet().await;
    assert!(
        rig.log.events().iter().any(
            |e| matches!(e, LogEvent::SignatureRefused { reason, .. } if reason == "wrong-room")
        ),
        "{:?}",
        rig.log.events()
    );

    // Same room-targeted signature sent in ROOM_A succeeds and replies in ROOM_A.
    rig.groupchat(
        ROOM_A,
        "alice",
        Some(&phone(ALICE)),
        &vector("loop.alice.room-prompt.asc"),
    )
    .await;
    rig.chat.wait_for(ROOM_A, "hello").await;

    // DM-targeted signature sent in ROOM_A must be refused as wrong-room.
    rig.groupchat(
        ROOM_A,
        "alice",
        Some(&phone(ALICE)),
        &vector("loop.alice.dm-prompt.asc"),
    )
    .await;
    rig.chat.assert_quiet().await;

    // DM-targeted signature sent in DM succeeds without a mention and replies in DM.
    rig.say(ALICE, &vector("loop.alice.dm-prompt.asc")).await;
    rig.chat.wait_for(ALICE, "hello").await;

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_wrapper_surface_should_route_human_replies_in_both_channels() {
    let mut s = both_settings(&[ROOM_A]);
    s.chat_surface = ChatSurface::Wrapper;
    let rig = Rig::start_both(s, &[ROOM_A]).await;

    rig.say(ALICE, "quiet-dm").await;
    rig.chat.wait_for(ALICE, "quiet-dm").await;
    assert!(
        !rig.chat
            .bodies(ALICE)
            .iter()
            .any(|b| b.starts_with("tool: ")),
        "wrapper surface suppresses tool lines"
    );

    rig.groupchat(ROOM_A, "alice", Some(&phone(ALICE)), "helper: quiet-room")
        .await;
    rig.chat.wait_for(ROOM_A, "quiet-room").await;
    assert!(
        !rig.chat
            .bodies(ROOM_A)
            .iter()
            .any(|b| b.starts_with("tool: ")),
        "wrapper surface suppresses tool lines in rooms too"
    );

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn both_mode_should_notify_both_dm_and_joined_rooms_when_agent_crashes_outside_human_turn() {
    let rig = Rig::start_both(both_settings(&[ROOM_A, ROOM_B]), &[ROOM_A, ROOM_B]).await;

    rig.automated_tx
        .send("die".to_owned())
        .await
        .expect("send automated crash trigger");
    rig.chat.wait_for(ALICE, "The agent stopped").await;
    rig.chat.wait_for(ROOM_A, "The agent stopped").await;
    rig.chat.wait_for(ROOM_B, "The agent stopped").await;

    rig.finish().await.expect("clean end");
}
