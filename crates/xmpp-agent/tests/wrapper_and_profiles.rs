//! Block 2 integration tests: declarative harness profiles (including Unix stream transport),
//! `full` vs `wrapper` chat surfaces (ADR-001), `comms` MCP server, `/mode` / `/model` / `/resume`,
//! and adversarial policy / redaction / timeout controls.

mod support;

use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use support::{ALICE, BOB, CAROL, FakeChat, MemoryLog, Rig, settings};
use tokio::net::UnixListener;
use tokio::process::Command;
use tokio::sync::mpsc;
use xmpp_agent::comms::{CommsMcpServer, CommsResponse};
use xmpp_agent::config::{ChatSurface, HarnessTransport};
use xmpp_agent::metrics::Metrics;
use xmpp_agent::session::Session;

const ARCHITECT: &str = "architect@chat.example.org";
const DELEGATE: &str = "delegate@chat.example.org";
const STRANGER: &str = "stranger@chat.example.org";

fn wrapper_settings() -> xmpp_agent::config::Settings {
    let mut s = settings();
    s.chat_surface = ChatSurface::Wrapper;
    s.wrapper.escalation_target = Some(DELEGATE.to_owned());
    s.wrapper.advisors = vec![ARCHITECT.to_owned()];
    s.wrapper.ask_timeout = Duration::from_secs(5);
    s.wrapper.max_posts_per_min = 10;
    s
}

#[tokio::test]
async fn wrapper_mode_stays_quiet_for_background_work_and_speaks_via_comms_and_direct_replies() {
    let rig = Rig::start(wrapper_settings()).await;

    // Background automated turn with 5 tool calls + prose must send ZERO XMPP messages.
    rig.automated_tx.send("work5".to_owned()).await.unwrap();
    rig.wait_metric("xmppagent_turns_ended_total{stop_reason=\"end_turn\"}", 1)
        .await;
    rig.chat.assert_quiet().await;
    assert!(rig.chat.all().is_empty(), "{:#?}", rig.chat.all());

    let comms = rig.comms.clone().expect("wrapper exposes comms handle");

    // Typed escalation posts to escalation_target.
    let esc = comms
        .escalate("spec-gap", "Need decision on timeout ceiling.")
        .await;
    assert!(
        matches!(esc, CommsResponse::Ok { ref body } if body["posted"] == true && body["reason"] == "spec-gap"),
        "{esc:?}"
    );
    let posted = rig
        .chat
        .wait_for(DELEGATE, "[escalation:spec-gap] Need decision")
        .await;
    assert!(posted.contains("timeout ceiling"), "{posted}");
    rig.wait_metric(
        "xmppagent_comms_calls_total{tool=\"escalate\",outcome=\"ok\"}",
        1,
    )
    .await;

    // ask_advisor posts consult message to advisor and returns advisor's XMPP reply without starting a prompt turn.
    let comms_ask = comms.clone();
    let ask_task = tokio::spawn(async move {
        comms_ask
            .ask_advisor(
                ARCHITECT,
                "Evaluating ACP stream transport.",
                "Should we default to vsock CID-2?",
            )
            .await
    });
    let consult = rig.chat.wait_for(ARCHITECT, "[consult]").await;
    assert!(consult.contains("vsock CID-2"), "{consult}");
    rig.say(ARCHITECT, "Yes, default to vsock CID-2.").await;
    let ask_resp = ask_task.await.unwrap();
    assert!(
        matches!(ask_resp, CommsResponse::Ok { ref body } if body["answered"] == true && body["from"] == ARCHITECT && body["text"] == "Yes, default to vsock CID-2."),
        "{ask_resp:?}"
    );
    rig.wait_metric(
        "xmppagent_comms_calls_total{tool=\"ask_advisor\",outcome=\"ok\"}",
        1,
    )
    .await;
    // Advisor reply must NOT have triggered an extra agent turn.
    assert_eq!(rig.metric("xmppagent_turns_started_total"), Some(1));

    // discuss posts deliberate update to allow-listed advisor.
    let disc = comms
        .discuss(ARCHITECT, "Block 2 verification green.")
        .await;
    assert!(matches!(disc, CommsResponse::Ok { .. }), "{disc:?}");
    rig.chat
        .wait_for(ARCHITECT, "Block 2 verification green.")
        .await;

    // Direct human message returns concise final reply with ZERO tool lines.
    rig.say(ALICE, "work5").await;
    rig.chat
        .wait_for(ALICE, "All 5 steps finished cleanly.")
        .await;
    rig.chat.wait_for_state(ALICE, "active").await;
    let alice_msgs = rig.chat.bodies(ALICE);
    assert_eq!(alice_msgs, ["All 5 steps finished cleanly."]);
    assert!(
        !alice_msgs.iter().any(|m| m.starts_with("tool: ")),
        "{alice_msgs:?}"
    );

    // Verify ACP session received the injected `comms` MCP server.
    rig.say(ALICE, "mcpservers").await;
    let mcp = rig.chat.wait_for(ALICE, "\"comms\"").await;
    assert!(
        mcp.contains("comms-mcp") && mcp.contains("--socket"),
        "{mcp}"
    );

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn wrapper_mode_room_mention_replies_concisely_without_tool_lines() {
    let room = "work@rooms.chat.example.org";
    let mut s = wrapper_settings();
    s.room_nick = "worker".to_owned();
    s.join_rooms = vec![room.to_owned()];
    let rig = Rig::start_room(s, room).await;

    rig.groupchat(room, "alice", Some(ALICE), "@worker work5")
        .await;
    rig.chat
        .wait_for(room, "All 5 steps finished cleanly.")
        .await;
    rig.chat.assert_quiet().await;
    let msgs = rig.chat.bodies(room);
    assert_eq!(msgs, ["All 5 steps finished cleanly."]);

    rig.finish().await.expect("clean end");
}

/// Spawn a Unix socket bridge that splices one client connection directly to `loop-fake-agent`'s stdin/stdout,
/// mimicking `sandy`'s host-side `AcpHostBridge` UDS.
async fn spawn_unix_fake_agent() -> (PathBuf, tokio::task::JoinHandle<()>) {
    let dir = std::env::temp_dir().join(format!(
        "xat-unix-harness-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let sock_path = dir.join("acp.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let fake_bin = env!("CARGO_BIN_EXE_loop-fake-agent").to_owned();

    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut child = Command::new(&fake_bin)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .expect("spawn fake agent");
            let mut stdin = child.stdin.take().unwrap();
            let mut stdout = child.stdout.take().unwrap();
            let (mut sock_r, mut sock_w) = stream.into_split();
            let c2s = tokio::spawn(async move {
                let _ = tokio::io::copy(&mut sock_r, &mut stdin).await;
            });
            let s2c = tokio::spawn(async move {
                let _ = tokio::io::copy(&mut stdout, &mut sock_w).await;
            });
            let _ = tokio::join!(c2s, s2c);
            let _ = child.kill().await;
        }
    });
    (sock_path, task)
}

#[tokio::test]
async fn two_distinct_harness_profiles_in_full_mode_work_with_zero_code_branches() {
    // Profile 1: claude-shaped stdio profile with blocked command and initial mode.
    let mut claude_profile = settings();
    claude_profile.harness.name = Some("claude".to_owned());
    claude_profile.harness.default_mode = Some("plan".to_owned());
    claude_profile.harness.blocked_commands = vec!["doctor".to_owned()];

    let rig1 = Rig::start(claude_profile).await;
    rig1.say(ALICE, "/status").await;
    let status1 = rig1.chat.wait_for(ALICE, "Harness: claude.").await;
    assert!(
        status1.contains("Surface: full.") && status1.contains("Mode: plan."),
        "{status1}"
    );
    rig1.say(ALICE, "/doctor").await;
    rig1.chat.wait_for(ALICE, "terminal").await;
    rig1.say(ALICE, "/mode acceptEdits").await;
    rig1.chat.wait_for(ALICE, "Mode set to acceptEdits.").await;
    rig1.say(ALICE, "/model sonnet-next").await;
    rig1.chat.wait_for(ALICE, "Model set to sonnet-next.").await;
    rig1.say(ALICE, "hello").await;
    rig1.chat.wait_for(ALICE, "tool: Run ls").await;
    rig1.chat.wait_for(ALICE, "hello").await;
    rig1.finish().await.expect("clean end");

    // Profile 2: generic-acp profile connected over Unix domain socket stream transport.
    let (sock_path, bridge_task) = spawn_unix_fake_agent().await;
    let mut generic_profile = settings();
    generic_profile.harness.name = Some("generic-acp".to_owned());
    generic_profile.harness.transport = HarnessTransport::Unix(sock_path.clone());
    generic_profile.harness.command.clear();
    generic_profile.harness.auth_method = Some("none".to_owned());

    let rig2 = Rig::start(generic_profile).await;
    rig2.say(ALICE, "/status").await;
    let status2 = rig2.chat.wait_for(ALICE, "Harness: generic-acp.").await;
    assert!(
        status2.contains("Surface: full.") && status2.contains("fake-1"),
        "{status2}"
    );
    rig2.say(ALICE, "/mode plan").await;
    rig2.chat.wait_for(ALICE, "Mode set to plan.").await;
    rig2.say(ALICE, "/model custom-model-v1").await;
    rig2.chat
        .wait_for(ALICE, "Model set to custom-model-v1.")
        .await;
    rig2.say(ALICE, "hello").await;
    rig2.chat.wait_for(ALICE, "tool: Run ls").await;
    rig2.chat.wait_for(ALICE, "hello").await;
    // Test /resume over unix transport.
    rig2.say(ALICE, "/resume fake-1").await;
    rig2.chat.wait_for(ALICE, "Resumed session fake-1.").await;
    rig2.say(ALICE, "ask").await;
    rig2.chat.wait_for(ALICE, "Approval #a1").await;
    rig2.say(ALICE, "1").await;
    rig2.chat.wait_for(ALICE, "allowed:allow").await;

    rig2.finish().await.expect("clean end");
    bridge_task.abort();
    if let Some(parent) = sock_path.parent() {
        let _ = std::fs::remove_dir_all(parent);
    }
}

#[tokio::test]
async fn adversarial_comms_rejects_invalid_reasons_and_unauthorized_jids_over_real_mcp_uds() {
    let chat = FakeChat::default();
    let log = MemoryLog::default();
    let metrics = Metrics::new(&[]);
    let mut session = Session::new(wrapper_settings(), chat.clone(), log.clone())
        .with_metrics(metrics.scope(None));
    session.start().await.expect("start");
    let sock = session
        .comms_socket_path()
        .expect("wrapper binds comms.sock")
        .to_path_buf();
    let (tx, mut rx) = mpsc::channel(32);
    let task = tokio::spawn(async move {
        let out = session.run(&mut rx).await;
        session.shutdown().await;
        out
    });

    // Connect a real rmcp client to CommsMcpServer over an in-memory duplex stream,
    // with the server forwarding over the real session UDS socket.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let server = CommsMcpServer::over_socket(sock);
    let server_task = tokio::spawn(async move {
        let running = server.serve(server_io).await.expect("server serve");
        let _ = running.waiting().await;
    });
    let client = ().serve(client_io).await.expect("client serve");

    let tools = client.list_all_tools().await.expect("list tools");
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_ref()).collect();
    assert_eq!(names, ["ask_advisor", "escalate", "discuss"]);

    // 1. Invalid escalation reason ("fyi") rejected at schema validation; posts nothing.
    let bad_esc = client
        .call_tool(
            CallToolRequestParams::new("escalate").with_arguments(
                json!({"reason": "fyi", "detail": "just checking in"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .expect("call tool");
    assert_eq!(bad_esc.is_error, Some(true), "{bad_esc:?}");

    // 2. Unauthorized JID for ask_advisor rejected; posts nothing.
    let bad_ask = client
        .call_tool(
            CallToolRequestParams::new("ask_advisor").with_arguments(
                json!({"to": STRANGER, "context": "ctx", "question": "secret?"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .expect("call tool");
    assert_eq!(bad_ask.is_error, Some(true), "{bad_ask:?}");

    // 3. Unauthorized JID for discuss rejected; posts nothing.
    let bad_disc = client
        .call_tool(
            CallToolRequestParams::new("discuss").with_arguments(
                json!({"to": STRANGER, "message": "hello stranger"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        )
        .await
        .expect("call tool");
    assert_eq!(bad_disc.is_error, Some(true), "{bad_disc:?}");

    chat.assert_quiet().await;
    assert!(chat.all().is_empty(), "{:#?}", chat.all());

    // 4. Valid escalate with embedded secrets redacts all secret bytes before hitting XMPP.
    let gh = concat!("ghs_", "SecretTokenValue1234567890abcd");
    let sk = concat!("sk-ant-", "api03-SecretKeyValue1234567890");
    let bearer = "Bearer supersecrettokenvalue987654321";
    let ok_esc = client
        .call_tool(
            CallToolRequestParams::new("escalate").with_arguments(
                json!({
                    "reason": "blocker",
                    "detail": format!("Auth failed with {gh} and {sk} and {bearer}")
                })
                .as_object()
                .unwrap()
                .clone(),
            ),
        )
        .await
        .expect("call tool");
    assert_ne!(ok_esc.is_error, Some(true), "{ok_esc:?}");
    let msg = chat.wait_for(DELEGATE, "[escalation:blocker]").await;
    for secret in [gh, sk, "supersecrettokenvalue987654321"] {
        assert!(!msg.contains(secret), "{secret} leaked in: {msg}");
    }

    drop(client);
    server_task.abort();
    drop(tx);
    task.await.unwrap().expect("clean end");
}

#[tokio::test]
async fn adversarial_ask_advisor_timeout_rate_limit_forbidden_modes_and_non_approver_fail_closed() {
    let mut s = wrapper_settings();
    s.allowed = vec![ALICE.to_owned(), CAROL.to_owned()];
    s.approvers = vec![ALICE.to_owned()];
    s.wrapper.ask_timeout = Duration::from_secs(1);
    s.wrapper.max_posts_per_min = 2;

    let rig = Rig::start(s).await;
    let comms = rig.comms.clone().expect("comms handle");

    // 1. ask_advisor timeout returns structured silent_timeout without hanging.
    let resp = comms
        .ask_advisor(ARCHITECT, "Context", "Are you there?")
        .await;
    assert!(
        matches!(resp, CommsResponse::Ok { ref body } if body["answered"] == false && body["status"] == "silent_timeout"),
        "{resp:?}"
    );
    rig.wait_metric(
        "xmppagent_comms_calls_total{tool=\"ask_advisor\",outcome=\"timeout\"}",
        1,
    )
    .await;

    // 2. Rate limit (max 2 posts/min; ask_advisor above used 1, escalate uses 2nd, 3rd is rate_limited).
    let esc1 = comms.escalate("ambiguity", "First escalation.").await;
    assert!(matches!(esc1, CommsResponse::Ok { .. }), "{esc1:?}");
    let esc2 = comms.escalate("unsolvable", "Over the limit.").await;
    assert!(
        matches!(esc2, CommsResponse::Err { ref code, .. } if code == "rate_limited"),
        "{esc2:?}"
    );
    rig.wait_metric(
        "xmppagent_comms_calls_total{tool=\"escalate\",outcome=\"rate_limited\"}",
        1,
    )
    .await;

    // 3. Forbidden permission modes are refused dynamically on /mode.
    for forbidden in ["bypassPermissions", "auto", "dontAsk"] {
        rig.say(ALICE, &format!("/mode {forbidden}")).await;
        rig.chat
            .wait_for(ALICE, &format!("Refused: mode {forbidden}"))
            .await;
    }

    // 4. Non-approver (Carol) cannot approve in wrapper mode; stranger (Bob) is ignored.
    rig.say(CAROL, "ask").await;
    rig.chat.wait_for(ALICE, "Approval #a1").await;
    rig.say(BOB, "1").await;
    rig.say(CAROL, "1").await;
    rig.chat.wait_for(CAROL, "approver").await;
    rig.say(ALICE, "3").await;
    rig.chat.wait_for(CAROL, "rejected:reject").await;

    // Verify tool_line / describe_tool redaction on secrets in rawInput.
    let secret_cmd = format!(
        "curl -H 'Authorization: Bearer mytopsecrettoken12345' https://example.org?k={}",
        concat!("ghs_", "AnotherSecretTokenValue123456")
    );
    let line =
        xmpp_agent::format::tool_line("execute", "Run curl", &json!({"command": secret_cmd}));
    assert!(!line.contains("mytopsecrettoken12345"), "{line}");
    assert!(!line.contains("AnotherSecretTokenValue123456"), "{line}");
    let desc = xmpp_agent_common::redact::describe_tool(
        "write_file",
        &Value::Object(
            json!({"path": "/a.txt", "content": "super private file body"})
                .as_object()
                .unwrap()
                .clone(),
        ),
        200,
    );
    assert!(!desc.contains("super private file body"), "{desc}");

    rig.finish().await.expect("clean end");
}

#[tokio::test]
async fn wrapper_mode_with_unix_transport_skips_comms_mcp_server_and_socket_while_preserving_surfacing()
 {
    let (sock_path, bridge_task) = spawn_unix_fake_agent().await;
    let mut s = wrapper_settings();
    s.harness.name = Some("guest-acp".to_owned());
    s.harness.transport = HarnessTransport::Unix(sock_path.clone());
    s.harness.command.clear();

    let session_check = Session::new(s.clone(), FakeChat::default(), MemoryLog::default());
    assert!(session_check.comms_socket_path().is_none());

    let rig = Rig::start(s).await;

    // Query fake agent for mcp servers: comms should NOT be in mcpservers list
    rig.say(ALICE, "mcpservers").await;
    let mcp = rig.chat.wait_for(ALICE, "[").await;
    assert!(
        !mcp.contains("\"comms\""),
        "mcpservers should not contain comms for unix transport: {mcp}"
    );

    // Verify routine tool noise suppression and concise reply still works over unix transport
    rig.say(ALICE, "work5").await;
    rig.chat
        .wait_for(ALICE, "All 5 steps finished cleanly.")
        .await;
    let alice_msgs = rig.chat.bodies(ALICE);
    assert!(
        !alice_msgs.iter().any(|m| m.starts_with("tool: ")),
        "routine tool line leaked in wrapper mode: {alice_msgs:?}"
    );

    // Verify approval prompts and resolution still surface intact
    rig.say(ALICE, "ask").await;
    rig.chat.wait_for(ALICE, "Approval #a1").await;
    rig.say(ALICE, "1").await;
    rig.chat.wait_for(ALICE, "allowed:allow").await;

    rig.finish().await.expect("clean end");
    bridge_task.abort();
    if let Some(parent) = sock_path.parent() {
        let _ = std::fs::remove_dir_all(parent);
    }
}
