use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
use xmpp_agent_acp::{
    AcpSession, AcpTransport, AgentEvent, McpServer, PromptBlock, SessionOptions,
};

#[tokio::test]
async fn stream_roundtrip_positive() {
    let (client_io, server_io) = tokio::io::duplex(128 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::stream(client_read.compat(), client_write.compat_write());

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        // 1. initialize
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(init_req["method"], "initialize");
        let init_id = &init_req["id"];
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_id,
            "result": {
                "protocolVersion": 1,
                "authMethods": [{"id": "bearer", "name": "Bearer Auth"}],
                "agentCapabilities": {
                    "loadSession": true,
                    "promptCapabilities": {
                        "image": true,
                        "embeddedContext": true
                    },
                    "mcpCapabilities": {
                        "http": true,
                        "sse": true
                    }
                }
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", init_resp).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // 2. authenticate
        let line = server_lines.next_line().await.unwrap().unwrap();
        let auth_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(auth_req["method"], "authenticate");
        assert_eq!(auth_req["params"]["methodId"], "bearer");
        let auth_resp = json!({
            "jsonrpc": "2.0",
            "id": auth_req["id"],
            "result": {}
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", auth_resp).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // 3. session/new
        let line = server_lines.next_line().await.unwrap().unwrap();
        let new_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(new_req["method"], "session/new");
        let mcp_servers = &new_req["params"]["mcpServers"];
        assert_eq!(mcp_servers[0]["name"], "weather");
        assert_eq!(mcp_servers[0]["url"], "https://weather.example.com/mcp");
        let new_resp = json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": {
                "sessionId": "test-session-stream",
                "modes": {
                    "currentModeId": "default",
                    "availableModes": [
                        {"id": "default", "name": "Default Mode", "description": "Standard"}
                    ]
                },
                "configOptions": [
                    {
                        "id": "theme",
                        "name": "Theme",
                        "category": "display",
                        "type": "select",
                        "currentValue": "dark",
                        "options": [
                            {"value": "dark", "name": "Dark"},
                            {"value": "light", "name": "Light"}
                        ]
                    }
                ]
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", new_resp).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // 4. session/set_mode
        let line = server_lines.next_line().await.unwrap().unwrap();
        let mode_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(mode_req["method"], "session/set_mode");
        assert_eq!(mode_req["params"]["modeId"], "architect");
        let mode_resp = json!({
            "jsonrpc": "2.0",
            "id": mode_req["id"],
            "result": {}
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", mode_resp).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // 5. session/set_config_option
        let line = server_lines.next_line().await.unwrap().unwrap();
        let cfg_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(cfg_req["method"], "session/set_config_option");
        assert_eq!(cfg_req["params"]["configId"], "theme");
        assert_eq!(cfg_req["params"]["value"], "light");
        let cfg_resp = json!({
            "jsonrpc": "2.0",
            "id": cfg_req["id"],
            "result": {
                "configOptions": [
                    {
                        "id": "theme",
                        "name": "Theme",
                        "category": "display",
                        "type": "select",
                        "currentValue": "light",
                        "options": [
                            {"value": "dark", "name": "Dark"},
                            {"value": "light", "name": "Light"}
                        ]
                    }
                ]
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", cfg_resp).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // 6. prompt
        let line = server_lines.next_line().await.unwrap().unwrap();
        let prompt_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(prompt_req["method"], "session/prompt");

        // Send text chunk notification
        let notif_chunk = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "test-session-stream",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": "Hello from stream"
                    }
                }
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", notif_chunk).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // Send permission request to client
        let perm_req = json!({
            "jsonrpc": "2.0",
            "id": 999,
            "method": "session/request_permission",
            "params": {
                "sessionId": "test-session-stream",
                "toolCall": {
                    "toolCallId": "call-1",
                    "title": "Edit File",
                    "kind": "edit",
                    "locations": [{"path": "/src/main.rs"}],
                    "rawInput": {"path": "/src/main.rs", "line": 42}
                },
                "options": [
                    {"optionId": "opt-allow", "name": "Allow", "kind": "allow_once"},
                    {"optionId": "opt-deny", "name": "Deny", "kind": "reject_once"}
                ]
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", perm_req).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // Receive client's respond_permission answer
        let line = server_lines.next_line().await.unwrap().unwrap();
        let perm_resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(perm_resp["id"], 999);
        assert_eq!(perm_resp["result"]["outcome"]["outcome"], "selected");
        assert_eq!(perm_resp["result"]["outcome"]["optionId"], "opt-allow");

        // Complete the prompt
        let prompt_resp = json!({
            "jsonrpc": "2.0",
            "id": prompt_req["id"],
            "result": {
                "stopReason": "end_turn"
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", prompt_resp).as_bytes(),
        )
        .await
        .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // 7. cancel
        let line = server_lines.next_line().await.unwrap().unwrap();
        let cancel_notif: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(cancel_notif["method"], "session/cancel");
    });

    let options = SessionOptions::new()
        .auth_method("bearer")
        .cwd(PathBuf::from("/workspace"))
        .mcp_servers(vec![McpServer::http(
            "weather",
            "https://weather.example.com/mcp",
            Vec::new(),
        )]);

    let (session, info, mut rx) = AcpSession::connect(transport, options).await.unwrap();

    // Verify discovered info
    assert_eq!(info.auth_methods, vec!["bearer"]);
    assert!(info.load_session);
    assert!(info.prompt_capabilities.image);
    assert!(info.prompt_capabilities.embedded_context);
    assert!(info.mcp_capabilities.http);
    assert!(info.mcp_capabilities.sse);
    assert_eq!(info.modes.current, Some("default".into()));
    assert_eq!(info.config_options.len(), 1);
    assert_eq!(info.config_options[0].id, "theme");

    // set_mode and set_config_option
    session.set_mode("architect").await.unwrap();
    session.set_config_option("theme", "light").await.unwrap();

    // prompt with PromptBlock
    session
        .prompt(vec![PromptBlock::text("test prompt")])
        .await
        .unwrap();

    // Wait for text chunk event
    let ev1 = rx.recv().await.unwrap();
    assert_eq!(ev1, AgentEvent::Text("Hello from stream".into()));

    // Wait for permission event and verify preserved fields
    let ev2 = rx.recv().await.unwrap();
    let (req_id, tool_call_id, title, kind, locations, raw_input, options) = match ev2 {
        AgentEvent::Permission {
            request_id,
            tool_call_id,
            title,
            kind,
            locations,
            raw_input,
            options,
        } => (
            request_id,
            tool_call_id,
            title,
            kind,
            locations,
            raw_input,
            options,
        ),
        other => panic!("expected Permission, got {other:?}"),
    };

    assert_eq!(tool_call_id, "call-1");
    assert_eq!(title, "Edit File");
    assert_eq!(kind, "edit");
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0].path.to_str().unwrap(), "/src/main.rs");
    assert_eq!(raw_input["line"], 42);
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].id, "opt-allow");

    // Respond allow
    session
        .respond_permission(&req_id, Some("opt-allow"))
        .await
        .unwrap();

    // Wait for Done
    let ev3 = rx.recv().await.unwrap();
    assert_eq!(
        ev3,
        AgentEvent::Done {
            stop_reason: "end_turn".into()
        }
    );

    // Cancel
    session.cancel().await.unwrap();

    server_task.await.unwrap();
}

#[tokio::test]
async fn stream_load_session_positive() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::stream(client_read.compat(), client_write.compat_write());

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        // initialize
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(init_req["method"], "initialize");
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_req["id"],
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {
                    "loadSession": true
                }
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", init_resp).as_bytes(),
        )
        .await
        .unwrap();

        // session/load
        let line = server_lines.next_line().await.unwrap().unwrap();
        let load_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(load_req["method"], "session/load");
        assert_eq!(load_req["params"]["sessionId"], "existing-session-42");
        let load_resp = json!({
            "jsonrpc": "2.0",
            "id": load_req["id"],
            "result": {
                "modes": null,
                "configOptions": []
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", load_resp).as_bytes(),
        )
        .await
        .unwrap();
    });

    let options = SessionOptions::new().cwd(PathBuf::from("/workspace"));
    let (session, info, _rx) = AcpSession::load_over(transport, options, "existing-session-42")
        .await
        .unwrap();

    assert_eq!(session.session_id(), "existing-session-42");
    assert!(info.load_session);

    server_task.await.unwrap();
    session.shutdown().await;
}

#[tokio::test]
async fn adversarial_unhandled_fs_request_gets_method_not_found() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::stream(client_read.compat(), client_write.compat_write());

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        // initialize
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_req["id"],
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {}
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", init_resp).as_bytes(),
        )
        .await
        .unwrap();

        // session/new
        let line = server_lines.next_line().await.unwrap().unwrap();
        let new_req: Value = serde_json::from_str(&line).unwrap();
        let new_resp = json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": {
                "sessionId": "s-adversarial-1"
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", new_resp).as_bytes(),
        )
        .await
        .unwrap();

        // Agent attempts unhandled fs/read_text_file
        let fs_req = json!({
            "jsonrpc": "2.0",
            "id": 555,
            "method": "fs/read_text_file",
            "params": {
                "sessionId": "s-adversarial-1",
                "path": "/etc/shadow"
            }
        });
        tokio::io::AsyncWriteExt::write_all(&mut server_write, format!("{}\n", fs_req).as_bytes())
            .await
            .unwrap();

        // Verify client responds with -32601 Method not found
        let line = server_lines.next_line().await.unwrap().unwrap();
        let fs_resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(fs_resp["id"], 555);
        assert_eq!(fs_resp["error"]["code"], -32601);
    });

    let (session, _info, _rx) = AcpSession::connect(transport, SessionOptions::new())
        .await
        .unwrap();

    server_task.await.unwrap();
    session.shutdown().await;
}

#[tokio::test]
async fn adversarial_oversized_frame_rejected_without_oom() {
    let (client_io, server_io) = tokio::io::duplex(256 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::stream(client_read.compat(), client_write.compat_write());

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        // initialize
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_req["id"],
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {}
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", init_resp).as_bytes(),
        )
        .await
        .unwrap();

        // session/new
        let line = server_lines.next_line().await.unwrap().unwrap();
        let new_req: Value = serde_json::from_str(&line).unwrap();
        let new_resp = json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": {
                "sessionId": "s-oversized-1"
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", new_resp).as_bytes(),
        )
        .await
        .unwrap();

        // Send a 12 MiB hostile oversized frame chunk by chunk
        let chunk = vec![b'a'; 64 * 1024];
        let total_chunks = (12 * 1024 * 1024) / chunk.len();
        for _ in 0..total_chunks {
            tokio::io::AsyncWriteExt::write_all(&mut server_write, &chunk)
                .await
                .unwrap();
        }
        tokio::io::AsyncWriteExt::write_all(&mut server_write, b"\n")
            .await
            .unwrap();

        // Immediately follow with a valid notification
        let valid_notif = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "s-oversized-1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {
                        "type": "text",
                        "text": "survived oversized frame"
                    }
                }
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", valid_notif).as_bytes(),
        )
        .await
        .unwrap();
    });

    let (session, _info, mut rx) = AcpSession::connect(transport, SessionOptions::new())
        .await
        .unwrap();

    // Verify the client skipped the 12 MiB hostile frame and successfully received the subsequent notification
    let ev = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("timed out waiting for event after oversized frame")
        .expect("channel closed");

    assert_eq!(ev, AgentEvent::Text("survived oversized frame".into()));

    server_task.await.unwrap();
    session.shutdown().await;
}

#[tokio::test]
async fn adversarial_malformed_permission_fails_closed() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::stream(client_read.compat(), client_write.compat_write());

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        // initialize
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_req["id"],
            "result": {
                "protocolVersion": 1,
                "agentCapabilities": {}
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", init_resp).as_bytes(),
        )
        .await
        .unwrap();

        // session/new
        let line = server_lines.next_line().await.unwrap().unwrap();
        let new_req: Value = serde_json::from_str(&line).unwrap();
        let new_resp = json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": {
                "sessionId": "s-malformed-perm"
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", new_resp).as_bytes(),
        )
        .await
        .unwrap();

        // Malformed permission: missing "options" field completely
        let bad_perm = json!({
            "jsonrpc": "2.0",
            "id": 888,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s-malformed-perm",
                "toolCall": {
                    "toolCallId": "bad-call",
                    "title": "Bad Call"
                }
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", bad_perm).as_bytes(),
        )
        .await
        .unwrap();

        // Receive client's error response (code -32602 invalid params)
        let line = server_lines.next_line().await.unwrap().unwrap();
        let resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], 888);
        assert_eq!(resp["error"]["code"], -32602);

        // Empty options permission: options is []
        let empty_perm = json!({
            "jsonrpc": "2.0",
            "id": 889,
            "method": "session/request_permission",
            "params": {
                "sessionId": "s-malformed-perm",
                "toolCall": {
                    "toolCallId": "empty-call",
                    "title": "Empty Call"
                },
                "options": []
            }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{}\n", empty_perm).as_bytes(),
        )
        .await
        .unwrap();

        // Receive client's response: outcome cancelled (fails closed, never allow)
        let line = server_lines.next_line().await.unwrap().unwrap();
        let resp: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(resp["id"], 889);
        assert_eq!(resp["result"]["outcome"]["outcome"], "cancelled");
    });

    let (session, _info, _rx) = AcpSession::connect(transport, SessionOptions::new())
        .await
        .unwrap();

    server_task.await.unwrap();
    session.shutdown().await;
}

#[tokio::test]
async fn stream_remote_eof_while_idle_should_emit_exited_and_reject_subsequent_prompts() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::from_tokio(client_read, client_write);

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_req["id"],
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{init_resp}\n").as_bytes(),
        )
        .await
        .unwrap();

        let line = server_lines.next_line().await.unwrap().unwrap();
        let new_req: Value = serde_json::from_str(&line).unwrap();
        let new_resp = json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": { "sessionId": "s-idle-eof" }
        });
        tokio::io::AsyncWriteExt::write_all(&mut server_write, format!("{new_resp}\n").as_bytes())
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();
        // Remote side vanishes while the session is idle (e.g. microVM restart).
        drop(server_write);
        drop(server_lines);
    });

    let (session, _info, mut rx) = AcpSession::connect(transport, SessionOptions::new())
        .await
        .unwrap();
    server_task.await.unwrap();

    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("idle remote EOF must emit AgentEvent::Exited promptly");
    assert!(
        matches!(ev, Some(AgentEvent::Exited(_))),
        "expected AgentEvent::Exited, got {ev:?}"
    );
    let prompt_res = session.prompt("hello after eof").await;
    assert!(
        matches!(prompt_res, Err(xmpp_agent_acp::Error::Exited(_))),
        "prompt after remote EOF must return Error::Exited, got {prompt_res:?}"
    );
}

#[tokio::test]
async fn stream_remote_eof_mid_prompt_should_emit_exited_instead_of_hanging_busy() {
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (client_read, client_write) = tokio::io::split(client_io);
    let transport = AcpTransport::from_tokio(client_read, client_write);

    let (server_read, mut server_write) = tokio::io::split(server_io);
    let mut server_lines = BufReader::new(server_read).lines();

    let server_task = tokio::spawn(async move {
        let line = server_lines.next_line().await.unwrap().unwrap();
        let init_req: Value = serde_json::from_str(&line).unwrap();
        let init_resp = json!({
            "jsonrpc": "2.0",
            "id": init_req["id"],
            "result": { "protocolVersion": 1, "agentCapabilities": {} }
        });
        tokio::io::AsyncWriteExt::write_all(
            &mut server_write,
            format!("{init_resp}\n").as_bytes(),
        )
        .await
        .unwrap();

        let line = server_lines.next_line().await.unwrap().unwrap();
        let new_req: Value = serde_json::from_str(&line).unwrap();
        let new_resp = json!({
            "jsonrpc": "2.0",
            "id": new_req["id"],
            "result": { "sessionId": "s-mid-prompt-eof" }
        });
        tokio::io::AsyncWriteExt::write_all(&mut server_write, format!("{new_resp}\n").as_bytes())
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::flush(&mut server_write)
            .await
            .unwrap();

        // Wait for the prompt request, then drop the socket without answering.
        let line = server_lines.next_line().await.unwrap().unwrap();
        let prompt_req: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(prompt_req["method"], "session/prompt");
        drop(server_write);
        drop(server_lines);
    });

    let (session, _info, mut rx) = AcpSession::connect(transport, SessionOptions::new())
        .await
        .unwrap();
    session.prompt("hello").await.unwrap();
    server_task.await.unwrap();

    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("mid-prompt remote EOF must emit AgentEvent::Exited promptly");
    assert!(
        matches!(ev, Some(AgentEvent::Exited(_))),
        "expected AgentEvent::Exited, got {ev:?}"
    );
}
