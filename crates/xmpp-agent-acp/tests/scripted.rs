//! Integration tests against `fake-acp-agent`, a scripted ACP agent (see `tests/support/fake_agent.rs`).

use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc::Receiver;
use tokio::time::{sleep, timeout};
use xmpp_agent_acp::{AcpSession, AgentEvent, Error, McpServer, SpawnConfig};

fn cfg() -> SpawnConfig {
    SpawnConfig {
        command: env!("CARGO_BIN_EXE_fake-acp-agent").into(),
        args: vec![],
        env: vec![],
        cwd: std::env::temp_dir(),
        mcp_servers: vec![],
    }
}

async fn ev(rx: &mut Receiver<AgentEvent>) -> AgentEvent {
    timeout(Duration::from_secs(20), rx.recv())
        .await
        .expect("timed out waiting for an event")
        .expect("channel closed")
}

/// Events up to and including the next `Done`.
async fn turn(rx: &mut Receiver<AgentEvent>) -> Vec<AgentEvent> {
    let mut out = vec![];
    loop {
        let e = ev(rx).await;
        let done = matches!(e, AgentEvent::Done { .. });
        out.push(e);
        if done {
            return out;
        }
    }
}

fn done(reason: &str) -> AgentEvent {
    AgentEvent::Done {
        stop_reason: reason.into(),
    }
}

#[tokio::test]
async fn spawn_opens_a_session_and_reports_commands() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    assert_eq!(s.session_id(), "fake-1");
    assert_eq!(
        ev(&mut rx).await,
        AgentEvent::Commands(vec!["compact".into(), "init".into()])
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_turn_streams_events_and_ends_with_done() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    assert!(matches!(ev(&mut rx).await, AgentEvent::Commands(_)));
    s.prompt("hello").await.unwrap();
    let events = turn(&mut rx).await;
    assert_eq!(
        events,
        vec![
            AgentEvent::Thought("thinking".into()),
            AgentEvent::Text("hel".into()),
            AgentEvent::Text("lo".into()),
            AgentEvent::ToolCall {
                id: "t1".into(),
                title: "Run ls".into(),
                kind: "execute".into(),
                raw_input: serde_json::json!({"command": "ls"})
            },
            AgentEvent::ToolUpdate {
                id: "t1".into(),
                status: "completed".into(),
                content: Some("ok".into())
            },
            done("end_turn"),
        ]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn prompts_sent_back_to_back_both_complete_in_order() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("hello").await.unwrap();
    s.prompt("second").await.unwrap();
    let first = turn(&mut rx).await;
    let second = turn(&mut rx).await;
    assert!(first.contains(&AgentEvent::Text("hel".into())));
    assert_eq!(
        second,
        vec![AgentEvent::Text("echo:second".into()), done("end_turn")]
    );
    s.shutdown().await;
}

async fn permission(rx: &mut Receiver<AgentEvent>) -> String {
    loop {
        if let AgentEvent::Permission {
            request_id,
            title,
            options,
            ..
        } = ev(rx).await
        {
            assert_eq!(title, "touch a.txt");
            assert_eq!(options.len(), 2);
            assert_eq!(options[0].id, "allow");
            assert_eq!(options[0].kind, "allow_once");
            assert_eq!(options[1].kind, "reject_once");
            return request_id;
        }
    }
}

#[tokio::test]
async fn a_permission_is_allowed() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("ask").await.unwrap();
    let id = permission(&mut rx).await;
    s.respond_permission(id, Some("allow")).await.unwrap();
    assert_eq!(
        turn(&mut rx).await,
        vec![AgentEvent::Text("allowed:allow".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_permission_is_denied() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("ask").await.unwrap();
    let id = permission(&mut rx).await;
    s.respond_permission(id, Some("reject")).await.unwrap();
    assert_eq!(
        turn(&mut rx).await,
        vec![AgentEvent::Text("rejected:reject".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_cancelled_permission_outcome_reaches_the_agent() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("ask").await.unwrap();
    let id = permission(&mut rx).await;
    s.respond_permission(id, None).await.unwrap();
    assert_eq!(
        turn(&mut rx).await,
        vec![AgentEvent::Text("denied".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn cancel_ends_a_running_turn_and_the_session_stays_usable() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("slow").await.unwrap();
    loop {
        if matches!(ev(&mut rx).await, AgentEvent::Text(_)) {
            break;
        }
    }
    s.cancel().await.unwrap();
    let events = turn(&mut rx).await;
    assert_eq!(events.last(), Some(&done("cancelled")));
    s.prompt("again").await.unwrap();
    let again = turn(&mut rx).await;
    assert!(again.contains(&AgentEvent::Text("echo:again".into())));
    s.shutdown().await;
}

#[tokio::test]
async fn cancel_while_waiting_for_a_permission_ends_the_turn() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("ask").await.unwrap();
    permission(&mut rx).await;
    s.cancel().await.unwrap();
    assert_eq!(turn(&mut rx).await, vec![done("cancelled")]);
    s.shutdown().await;
}

#[tokio::test]
async fn load_resumes_a_session_without_replaying_history() {
    let (s, mut rx) = AcpSession::load(cfg(), "fake-1").await.unwrap();
    assert_eq!(s.session_id(), "fake-1");
    s.prompt("hello").await.unwrap();
    let events = turn(&mut rx).await;
    assert!(
        !events.contains(&AgentEvent::Text("old1".into())),
        "history replayed: {events:?}"
    );
    assert_eq!(
        events.first(),
        Some(&AgentEvent::Thought("thinking".into()))
    );
    s.shutdown().await;
}

#[tokio::test]
async fn load_of_an_unknown_session_is_an_rpc_error() {
    match AcpSession::load(cfg(), "nope").await {
        Err(Error::Rpc { code, message }) => {
            assert_eq!(code, -32002);
            assert_eq!(message, "Resource not found");
        }
        other => panic!("expected an rpc error, got {:?}", other.map(|_| ())),
    }
}

#[tokio::test]
async fn an_agent_that_exits_yields_exited_with_its_stderr() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("die").await.unwrap();
    loop {
        match ev(&mut rx).await {
            AgentEvent::Exited(why) => {
                assert!(why.contains('3'), "exit status missing: {why}");
                assert!(why.contains("boom"), "stderr missing: {why}");
                break;
            }
            AgentEvent::Commands(_) => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(matches!(s.prompt("hello").await, Err(Error::Exited(_))));
}

#[tokio::test]
async fn spawning_a_missing_command_fails() {
    let mut c = cfg();
    c.command = "/nonexistent/xat-agent".into();
    assert!(matches!(AcpSession::spawn(c).await, Err(Error::Io(_))));
}

#[tokio::test]
async fn an_agent_that_dies_during_the_handshake_is_an_error() {
    let mut c = cfg();
    c.command = "true".into();
    assert!(matches!(AcpSession::spawn(c).await, Err(Error::Exited(_))));
}

#[tokio::test]
async fn the_env_reaches_the_agent() {
    let mut c = cfg();
    c.command = "sh".into();
    c.args = vec![
        "-c".into(),
        "test \"$XAT_PROBE\" = yes && exec \"$0\"".into(),
        env!("CARGO_BIN_EXE_fake-acp-agent").into(),
    ];
    c.env = vec![("XAT_PROBE".into(), "yes".into())];
    let (s, _rx) = AcpSession::spawn(c).await.unwrap();
    s.shutdown().await;
}

/// Skip the `Commands` event that `session/new` sends, then take the events of the next turn.
async fn first_turn(rx: &mut Receiver<AgentEvent>) -> Vec<AgentEvent> {
    let mut events = turn(rx).await;
    if matches!(events.first(), Some(AgentEvent::Commands(_))) {
        events.remove(0);
    }
    events
}

#[tokio::test]
async fn a_permission_request_without_options_is_answered_as_cancelled() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("badperm").await.unwrap();
    assert_eq!(
        first_turn(&mut rx).await,
        vec![AgentEvent::Text("denied".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_request_for_an_unknown_method_gets_method_not_found() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("unknownreq").await.unwrap();
    assert_eq!(
        first_turn(&mut rx).await,
        vec![AgentEvent::Text("err:-32601".into()), done("end_turn")]
    );
    s.shutdown().await;
}

/// The events up to the `Exited` one, whatever they are.
async fn until_exited(rx: &mut Receiver<AgentEvent>, wait: Duration) -> String {
    timeout(wait, async {
        loop {
            match rx.recv().await {
                Some(AgentEvent::Exited(why)) => return why,
                Some(_) => {}
                None => panic!("the channel closed without an Exited event"),
            }
        }
    })
    .await
    .expect("no Exited event in time")
}

#[tokio::test]
async fn shutdown_stops_the_agent_and_says_so() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.shutdown().await;
    let why = until_exited(&mut rx, Duration::from_secs(5)).await;
    assert!(why.contains("stopped"), "{why}");
}

#[tokio::test]
async fn dropping_the_session_ends_the_event_channel_at_once() {
    // The fake agent would idle for 60 s on its own: the channel only ends because the drop killed it.
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    drop(s);
    let ended = timeout(Duration::from_secs(5), async {
        while rx.recv().await.is_some() {}
    })
    .await;
    assert!(ended.is_ok(), "the agent still runs");
}

fn beat_file(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("xat-acp-beat-{}-{name}", std::process::id()))
}

fn lines_in(path: &PathBuf) -> usize {
    std::fs::read_to_string(path).map_or(0, |t| t.lines().count())
}

#[tokio::test]
async fn a_handshake_that_never_finishes_is_stopped_when_the_caller_gives_up() {
    // `spawn` has no timeout of its own: the caller wraps it, and dropping the future kills the agent.
    let beat = beat_file("handshake");
    let _ = std::fs::remove_file(&beat);
    let mut c = cfg();
    c.command = "sh".into();
    c.args = vec![
        "-c".into(),
        "i=0; while [ $i -lt 100 ]; do echo x >> \"$1\"; i=$((i+1)); sleep 0.1; done".into(),
        "beat".into(),
        beat.to_string_lossy().into(),
    ];
    let spawned = timeout(Duration::from_millis(500), AcpSession::spawn(c)).await;
    assert!(spawned.is_err(), "the handshake cannot finish");
    sleep(Duration::from_millis(500)).await;
    let before = lines_in(&beat);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(lines_in(&beat), before, "the agent still runs");
    let _ = std::fs::remove_file(&beat);
}

#[tokio::test]
async fn a_request_with_a_string_id_gets_an_error_that_echoes_the_id() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("strid").await.unwrap();
    assert_eq!(
        first_turn(&mut rx).await,
        vec![AgentEvent::Text("err:-32600".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_line_that_is_not_utf8_is_skipped_on_stdout_and_stderr() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("badbytes").await.unwrap();
    assert_eq!(
        first_turn(&mut rx).await,
        vec![AgentEvent::Text("after".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_message_line_over_the_limit_is_skipped_and_reading_goes_on() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("longline").await.unwrap();
    assert_eq!(
        first_turn(&mut rx).await,
        vec![AgentEvent::Text("after".into()), done("end_turn")]
    );
    s.shutdown().await;
}

#[tokio::test]
async fn a_message_line_under_the_limit_is_delivered() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("bigline").await.unwrap();
    let events = first_turn(&mut rx).await;
    assert_eq!(events.len(), 3, "{} events", events.len());
    assert!(matches!(&events[0], AgentEvent::Text(t) if t.len() == 7 * 1024 * 1024));
    assert_eq!(events[1], AgentEvent::Text("after".into()));
    s.shutdown().await;
}

#[tokio::test]
async fn the_exit_message_keeps_the_last_twenty_stderr_lines() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    s.prompt("noisy").await.unwrap();
    let why = until_exited(&mut rx, Duration::from_secs(10)).await;
    assert!(why.contains("e30"), "{why}");
    assert!(why.contains("e11"), "{why}");
    assert!(!why.contains("e10"), "{why}");
}

#[tokio::test]
async fn shutdown_also_stops_the_processes_the_agent_started() {
    let beat = beat_file("grandchild");
    let _ = std::fs::remove_file(&beat);
    let mut c = cfg();
    c.env = vec![("XAT_BEAT".into(), beat.to_string_lossy().into())];
    let (s, mut rx) = AcpSession::spawn(c).await.unwrap();
    s.prompt("grandchild").await.unwrap();
    assert_eq!(
        first_turn(&mut rx).await,
        vec![AgentEvent::Text("started".into()), done("end_turn")]
    );
    // A loaded builder may start the grandchild late: wait for its first beat.
    for _ in 0..100 {
        if lines_in(&beat) > 0 {
            break;
        }
        sleep(Duration::from_millis(50)).await;
    }
    assert!(lines_in(&beat) > 0, "the grandchild does not run");
    s.shutdown().await;
    until_exited(&mut rx, Duration::from_secs(5)).await;
    sleep(Duration::from_millis(500)).await;
    let before = lines_in(&beat);
    sleep(Duration::from_millis(500)).await;
    let after = lines_in(&beat);
    let _ = std::fs::remove_file(&beat);
    assert_eq!(after, before, "the grandchild still runs");
}

fn servers() -> Vec<McpServer> {
    vec![McpServer::Stdio {
        name: "directory".into(),
        command: "/opt/xat/bin/xmpp-agent".into(),
        args: vec!["mcp".into(), "--directory".into(), "/etc/d.json".into()],
        env: vec![],
    }]
}

/// What the agent must have received, compared as JSON values: the order of the keys in the text is not part of the contract.
fn assert_servers(event: AgentEvent) {
    let AgentEvent::Text(text) = event else {
        panic!("not a text chunk: {event:?}");
    };
    let got: serde_json::Value = serde_json::from_str(&text).expect("the agent reported JSON");
    assert_eq!(
        got,
        serde_json::json!([{
            "name": "directory",
            "command": "/opt/xat/bin/xmpp-agent",
            "args": ["mcp", "--directory", "/etc/d.json"],
            "env": [],
        }])
    );
}

#[tokio::test]
async fn spawn_should_give_the_agent_the_mcp_servers_of_the_config() {
    let mut c = cfg();
    c.mcp_servers = servers();
    let (s, mut rx) = AcpSession::spawn(c).await.unwrap();
    let _ = ev(&mut rx).await; // the commands
    s.prompt("mcpservers").await.unwrap();
    assert_servers(ev(&mut rx).await);
    s.shutdown().await;
}

#[tokio::test]
async fn spawn_should_give_the_agent_no_mcp_server_when_the_config_has_none() {
    let (s, mut rx) = AcpSession::spawn(cfg()).await.unwrap();
    let _ = ev(&mut rx).await;
    s.prompt("mcpservers").await.unwrap();
    assert_eq!(ev(&mut rx).await, AgentEvent::Text("[]".into()));
    s.shutdown().await;
}

#[tokio::test]
async fn load_should_give_the_agent_the_mcp_servers_of_the_config() {
    let mut c = cfg();
    c.mcp_servers = servers();
    let (s, mut rx) = AcpSession::load(c, "fake-1").await.unwrap();
    s.prompt("mcpservers").await.unwrap();
    assert_servers(ev(&mut rx).await);
    s.shutdown().await;
}
