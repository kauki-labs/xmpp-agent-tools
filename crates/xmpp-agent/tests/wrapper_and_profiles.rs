//! Block 2 integration tests: declarative harness profiles (including Unix stream transport),
//! `full` vs `wrapper` chat surfaces (ADR-001), `comms` MCP server, `/mode` / `/model` / `/resume`,
//! and adversarial policy / redaction / timeout controls.

mod support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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

async fn post_uds_http(sock: &Path, auth: Option<&str>, body: &str) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::UnixStream::connect(sock)
        .await
        .expect("connect uds");
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(token) = auth {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    let _ = stream.write_all(req.as_bytes()).await;

    let mut resp = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = stream.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        resp.extend_from_slice(&buf[..n]);
        let text = String::from_utf8_lossy(&resp);
        if let Some(idx) = text.find("\r\n\r\n") {
            let header = &text[..idx];
            let body_part = &text[idx + 4..];
            let content_len = header
                .lines()
                .find(|l| l.to_ascii_lowercase().starts_with("content-length:"))
                .and_then(|l| l.split(':').nth(1))
                .and_then(|val| val.trim().parse::<usize>().ok());
            if content_len.is_some_and(|len| body_part.len() >= len) {
                break;
            }
        }
    }
    let text = String::from_utf8_lossy(&resp);
    let parts: Vec<&str> = text.split("\r\n\r\n").collect();
    let status_line = parts[0].lines().next().unwrap_or("");
    let status_code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let json_body: Value = if parts.len() > 1 && !parts[1].trim().is_empty() {
        serde_json::from_str(parts[1].trim()).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    (status_code, json_body)
}

#[tokio::test]
async fn wrapper_mode_with_remote_transport_and_http_comms_injects_http_server_and_services_authenticated_calls()
 {
    let (harness_sock, bridge_task) = spawn_unix_fake_agent().await;
    let temp_parent = std::env::temp_dir().join(format!(
        "xat-comms-http-dir-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp_parent).unwrap();
    std::fs::set_permissions(&temp_parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let http_sock_path = temp_parent.join("comms-http.sock");

    let mut s = wrapper_settings();
    s.harness.name = Some("guest-acp".to_owned());
    s.harness.transport = HarnessTransport::Unix(harness_sock.clone());
    s.harness.command.clear();
    s.wrapper.comms_http_socket = Some(http_sock_path.clone());
    s.wrapper.comms_guest_url = Some("http://127.0.0.1:18080/mcp".to_owned());

    let rig = Rig::start(s).await;

    // Verify socket was created with 0600 mode.
    assert!(http_sock_path.exists());
    let perms = std::fs::metadata(&http_sock_path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(perms, 0o600);

    // Query fake agent for injected mcp servers: comms MUST be present as McpServer::Http with Bearer token.
    rig.say(ALICE, "mcpservers").await;
    let mcp_raw = rig.chat.wait_for(ALICE, "\"comms\"").await;
    let servers: Value = serde_json::from_str(&mcp_raw).expect("valid mcp json");
    let comms_srv = servers
        .as_array()
        .unwrap()
        .iter()
        .find(|srv| srv["name"] == "comms")
        .expect("comms server in mcpServers");
    assert_eq!(comms_srv["url"], "http://127.0.0.1:18080/mcp");
    let headers = comms_srv["headers"].as_array().expect("headers array");
    let auth_header = headers
        .iter()
        .find(|h| h["name"] == "Authorization")
        .expect("Authorization header");
    let auth_val = auth_header["value"].as_str().expect("string auth value");
    assert!(auth_val.starts_with("Bearer "));
    let token = auth_val["Bearer ".len()..].to_owned();
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));

    // 1. Authenticated ask_advisor tool call over Streamable HTTP reaches mock XMPP chat.
    let ask_sock = http_sock_path.clone();
    let ask_token = token.clone();
    let ask_body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {
            "name": "ask_advisor",
            "arguments": {
                "to": ARCHITECT,
                "context": "ACP stream transport",
                "question": "Should we default to vsock?"
            }
        }
    })
    .to_string();
    let ask_task =
        tokio::spawn(async move { post_uds_http(&ask_sock, Some(&ask_token), &ask_body).await });
    let consult = rig.chat.wait_for(ARCHITECT, "[consult]").await;
    assert!(consult.contains("vsock"), "{consult}");
    rig.say(ARCHITECT, "Yes, default to vsock.").await;
    let (ask_status, ask_resp) = ask_task.await.unwrap();
    assert_eq!(ask_status, 200);
    assert!(
        ask_resp["result"]["isError"].is_null() || ask_resp["result"]["isError"] == false,
        "{ask_resp:?}"
    );
    let text = ask_resp["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Yes, default to vsock."), "{text}");

    // 2. Authenticated discuss tool call over Streamable HTTP reaches mock XMPP chat.
    let disc_body = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {
            "name": "discuss",
            "arguments": {
                "to": ARCHITECT,
                "message": "Block 5 verification green."
            }
        }
    })
    .to_string();
    let (disc_status, disc_resp) = post_uds_http(&http_sock_path, Some(&token), &disc_body).await;
    assert_eq!(disc_status, 200);
    assert!(
        disc_resp["result"]["isError"].is_null() || disc_resp["result"]["isError"] == false,
        "{disc_resp:?}"
    );
    rig.chat
        .wait_for(ARCHITECT, "Block 5 verification green.")
        .await;

    // 3. Authenticated escalate tool call over Streamable HTTP reaches mock XMPP chat.
    let esc_body = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "escalate",
            "arguments": {
                "reason": "blocker",
                "detail": "Need decision on timeout ceiling."
            }
        }
    })
    .to_string();
    let (esc_status, esc_resp) = post_uds_http(&http_sock_path, Some(&token), &esc_body).await;
    assert_eq!(esc_status, 200);
    assert!(
        esc_resp["result"]["isError"].is_null() || esc_resp["result"]["isError"] == false,
        "{esc_resp:?}"
    );
    let esc_posted = rig.chat.wait_for(DELEGATE, "[escalation:blocker]").await;
    assert!(
        esc_posted.contains("Need decision on timeout ceiling."),
        "{esc_posted}"
    );

    rig.finish().await.expect("clean end");
    bridge_task.abort();
    if let Some(parent) = harness_sock.parent() {
        let _ = std::fs::remove_dir_all(parent);
    }

    // Verify socket was unlinked on session drop, while caller-owned parent dir remains intact.
    assert!(
        !http_sock_path.exists(),
        "comms http socket should be unlinked on drop"
    );
    assert!(
        temp_parent.exists(),
        "caller-owned parent dir must not be deleted by agent"
    );
    let _ = std::fs::remove_dir_all(&temp_parent);
}

#[tokio::test]
async fn adversarial_comms_http_bearer_auth_and_policy_enforcement() {
    let (harness_sock, bridge_task) = spawn_unix_fake_agent().await;
    let temp_parent = std::env::temp_dir().join(format!(
        "xat-comms-http-adv-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&temp_parent).unwrap();
    std::fs::set_permissions(&temp_parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    let http_sock_path = temp_parent.join("comms-http.sock");

    let mut s = wrapper_settings();
    s.harness.name = Some("guest-acp".to_owned());
    s.harness.transport = HarnessTransport::Unix(harness_sock.clone());
    s.harness.command.clear();
    s.wrapper.comms_http_socket = Some(http_sock_path.clone());
    s.wrapper.comms_guest_url = Some("http://127.0.0.1:18080/mcp".to_owned());
    s.wrapper.max_posts_per_min = 3;

    let rig = Rig::start(s).await;

    // Retrieve expected bearer token.
    rig.say(ALICE, "mcpservers").await;
    let mcp_raw = rig.chat.wait_for(ALICE, "\"comms\"").await;
    let servers: Value = serde_json::from_str(&mcp_raw).expect("valid mcp json");
    let comms_srv = servers
        .as_array()
        .unwrap()
        .iter()
        .find(|srv| srv["name"] == "comms")
        .expect("comms server in mcpServers");
    let headers = comms_srv["headers"].as_array().expect("headers array");
    let auth_header = headers
        .iter()
        .find(|h| h["name"] == "Authorization")
        .expect("Authorization header");
    let auth_val = auth_header["value"].as_str().expect("string auth value");
    let token = auth_val["Bearer ".len()..].to_owned();

    let disc_payload = json!({
        "jsonrpc": "2.0",
        "id": 100,
        "method": "tools/call",
        "params": {
            "name": "discuss",
            "arguments": {
                "to": ARCHITECT,
                "message": "Testing auth invariants."
            }
        }
    })
    .to_string();

    // 1. Missing Authorization header returns HTTP 401 with zero XMPP messages (INV-8).
    let (status_no_auth, _) = post_uds_http(&http_sock_path, None, &disc_payload).await;
    assert_eq!(status_no_auth, 401);
    rig.chat.assert_quiet().await;

    // 2. Wrong token returns HTTP 401 with zero XMPP messages (INV-8).
    let wrong_token = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let (status_wrong, _) = post_uds_http(&http_sock_path, Some(wrong_token), &disc_payload).await;
    assert_eq!(status_wrong, 401);
    rig.chat.assert_quiet().await;

    // 3. Prefix-truncated token returns HTTP 401 with zero XMPP messages (INV-8).
    let (status_trunc1, _) =
        post_uds_http(&http_sock_path, Some(&token[..63]), &disc_payload).await;
    assert_eq!(status_trunc1, 401);
    let (status_trunc2, _) =
        post_uds_http(&http_sock_path, Some(&token[..32]), &disc_payload).await;
    assert_eq!(status_trunc2, 401);
    rig.chat.assert_quiet().await;

    // 4. Verify token bytes never logged anywhere (INV-7).
    for ev in rig.log.events() {
        let ev_str = format!("{ev:?}");
        assert!(
            !ev_str.contains(&token),
            "token leaked in event log: {ev_str}"
        );
    }

    // 5. Disallowed ask_advisor target refused (INV-8 policy pass-through).
    let bad_ask = json!({
        "jsonrpc": "2.0",
        "id": 101,
        "method": "tools/call",
        "params": {
            "name": "ask_advisor",
            "arguments": {
                "to": STRANGER,
                "context": "ctx",
                "question": "question"
            }
        }
    })
    .to_string();
    let (status_bad_ask, resp_bad_ask) =
        post_uds_http(&http_sock_path, Some(&token), &bad_ask).await;
    assert_eq!(status_bad_ask, 200);
    assert_eq!(resp_bad_ask["result"]["isError"], true);
    rig.chat.assert_quiet().await;

    // 6. Invalid escalate reason refused.
    let bad_esc = json!({
        "jsonrpc": "2.0",
        "id": 102,
        "method": "tools/call",
        "params": {
            "name": "escalate",
            "arguments": {
                "reason": "fyi",
                "detail": "just checking"
            }
        }
    })
    .to_string();
    let (status_bad_esc, resp_bad_esc) =
        post_uds_http(&http_sock_path, Some(&token), &bad_esc).await;
    assert_eq!(status_bad_esc, 200);
    assert_eq!(resp_bad_esc["result"]["isError"], true);
    rig.chat.assert_quiet().await;

    // 7. Rate limit: burst > max_posts_per_min (3) is rate-limited.
    for i in 0..3 {
        let burst = json!({
            "jsonrpc": "2.0",
            "id": 200 + i,
            "method": "tools/call",
            "params": {
                "name": "discuss",
                "arguments": {
                    "to": ARCHITECT,
                    "message": format!("burst {i}")
                }
            }
        })
        .to_string();
        let (st, resp) = post_uds_http(&http_sock_path, Some(&token), &burst).await;
        assert_eq!(st, 200);
        assert!(
            resp["result"]["isError"].is_null() || resp["result"]["isError"] == false,
            "{resp:?}"
        );
    }
    // 4th message exceeds max_posts_per_min (3) and must be rate-limited
    let burst_over = json!({
        "jsonrpc": "2.0",
        "id": 299,
        "method": "tools/call",
        "params": {
            "name": "discuss",
            "arguments": {
                "to": ARCHITECT,
                "message": "overflow burst"
            }
        }
    })
    .to_string();
    let (st_over, resp_over) = post_uds_http(&http_sock_path, Some(&token), &burst_over).await;
    assert_eq!(st_over, 200);
    assert_eq!(resp_over["result"]["isError"], true);
    let err_msg = resp_over["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        err_msg.contains("rate_limited"),
        "expected rate_limited error, got: {err_msg}"
    );

    // 8. Payload exceeding max_body (2 MiB) is rejected with HTTP 413 Payload Too Large.
    let oversized = "x".repeat(2 * 1024 * 1024 + 1024);
    let (st_oversized, _) = post_uds_http(&http_sock_path, Some(&token), &oversized).await;
    assert_eq!(st_oversized, 413);

    // 9. Insecure parent directory refused (INV-8 safe transport).
    let insecure_parent = temp_parent.join("insecure_dir");
    std::fs::create_dir_all(&insecure_parent).unwrap();
    std::fs::set_permissions(&insecure_parent, std::fs::Permissions::from_mode(0o777)).unwrap();
    let val_res = xmpp_agent::comms_http::validate_uds_parent_dir(&insecure_parent);
    assert!(val_res.is_err(), "insecure 0777 parent dir must be refused");

    rig.finish().await.expect("clean end");
    bridge_task.abort();
    if let Some(parent) = harness_sock.parent() {
        let _ = std::fs::remove_dir_all(parent);
    }
    let _ = std::fs::remove_dir_all(&temp_parent);
}
