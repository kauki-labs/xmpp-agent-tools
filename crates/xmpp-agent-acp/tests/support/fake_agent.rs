//! A scripted ACP agent for the integration tests. It speaks newline-delimited JSON-RPC on stdio and is driven by the prompt text:
//!
//! - `hello`: a thought, two text chunks, a tool call and its update, then `end_turn`
//! - `ask`: a permission request; the text chunk reports the outcome (`allowed:<id>`, `rejected:<id>` or `denied` for a cancelled outcome), then `end_turn`
//! - `slow`: text chunks until `session/cancel`, then `stopReason: cancelled`
//! - `write`: a tool call whose raw input has file content, then a text chunk
//! - `late`: waits for `session/cancel`, then asks a permission and reports its outcome (`late:<outcome>`)
//! - `die`: write to stderr and exit with status 3
//! - `badperm`: a permission request without options; the text chunk is `denied` if the adapter answered with a cancelled outcome
//! - `unknownreq`: a request for `fs/read_text_file`; the text chunk is `err:<code>` of the adapter's answer
//! - `strid`: a request with the string id `"abc"`; the text chunk is `err:<code>` of the answer carrying that id
//! - `badbytes`: a stdout line and a stderr line that are not UTF-8, then the text chunk `after`
//! - `longline`: a text chunk of 9 MiB (one stdout line, valid JSON), then the text chunk `after`
//! - `bigline`: a text chunk of 7 MiB (under the adapter's limit), then the text chunk `after`
//! - `noisy`: 30 stderr lines `e01` to `e30`, then exit with status 3
//! - `mcpservers`: the `mcpServers` of the last `session/new` or `session/load`, as JSON, in the text chunk
//! - `grandchild`: a `sh` child that appends a line to the file in `XAT_BEAT` every 100 ms for 10 s (a wrapper's grandchild)
//!
//! A `session/cancel` while a permission is pending only ends the turn once the cancelled outcome arrives (ACP requires it).
//!
//! `session/new` answers `fake-1` and sends two commands; `session/load` knows only `fake-1` and replays two updates.

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::{Value, json};

/// Requests that arrived while a turn waited for something else; the main loop serves them next.
static QUEUED: Mutex<VecDeque<Value>> = Mutex::new(VecDeque::new());
static MCP_SERVERS: Mutex<String> = Mutex::new(String::new());

fn send(v: Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{v}").unwrap();
    out.flush().unwrap();
}

fn update(u: Value) {
    send(
        json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fake-1","update":u}}),
    );
}

fn text(t: &str) {
    update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":t}}));
}

fn reply(id: &Value, result: Value) {
    send(json!({"jsonrpc":"2.0","id":id,"result":result}));
}

fn next(rx: &Receiver<Value>, wait: Duration) -> Option<Value> {
    match rx.recv_timeout(wait) {
        Ok(v) => Some(v),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
    }
}

/// The reply to our request `id`; the agent gives up (exit 1) if none comes.
fn reply_to(rx: &Receiver<Value>, id: &Value) -> Value {
    loop {
        let Some(m) = next(rx, Duration::from_secs(5)) else {
            eprintln!("fake_agent timed out waiting for id: {id}");
            std::process::exit(1)
        };
        eprintln!("fake_agent received: {m}");
        if m["id"] == *id && m.get("method").is_none() {
            return m;
        }
    }
}

fn text_of_error(m: &Value) -> String {
    format!("err:{}", m["error"]["code"])
}

fn turn(id: &Value, prompt: &str, rx: &Receiver<Value>) {
    let mut stop = "end_turn";
    match prompt {
        "hello" => {
            update(
                json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"thinking"}}),
            );
            text("hel");
            text("lo");
            update(
                json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"Run ls","kind":"execute","status":"pending","rawInput":{"command":"ls"}}),
            );
            update(
                json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"ok"}}]}),
            );
        }
        "mcpservers" => text(&MCP_SERVERS.lock().unwrap()),
        "ask" => {
            send(
                json!({"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{
                "sessionId":"fake-1",
                "toolCall":{"toolCallId":"t2","title":"touch a.txt","kind":"execute","rawInput":{"command":"touch a.txt"}},
                "options":[
                    {"optionId":"allow","name":"Allow","kind":"allow_once"},
                    {"optionId":"reject","name":"Reject","kind":"reject_once"}]}}),
            );
            let mut cancel_seen = false;
            loop {
                let Some(m) = next(rx, Duration::from_secs(5)) else {
                    std::process::exit(1)
                };
                if m["id"] == 100 {
                    let o = &m["result"]["outcome"];
                    if cancel_seen {
                        // The client cancelled the turn: the pending permission must be answered as cancelled.
                        if o["outcome"] == "cancelled" {
                            stop = "cancelled";
                            break;
                        }
                        std::process::exit(1);
                    }
                    match o["outcome"].as_str() {
                        Some("selected") => {
                            let id = o["optionId"].as_str().unwrap();
                            let verdict = if id.starts_with("reject") {
                                "rejected"
                            } else {
                                "allowed"
                            };
                            text(&format!("{verdict}:{id}"))
                        }
                        _ => text("denied"),
                    }
                    break;
                }
                if m["method"] == "session/cancel" {
                    cancel_seen = true;
                }
            }
        }
        "ask_rm" => {
            send(
                json!({"jsonrpc":"2.0","id":105,"method":"session/request_permission","params":{
                "sessionId":"fake-1",
                "toolCall":{"toolCallId":"t5","title":"touch a.txt","kind":"execute","rawInput":{"command":"rm -rf /"}},
                "options":[
                    {"optionId":"allow","name":"Allow","kind":"allow_once"},
                    {"optionId":"reject","name":"Reject","kind":"reject_once"}]}}),
            );
            let m = reply_to(rx, &json!(105));
            let o = &m["result"]["outcome"];
            match o["outcome"].as_str() {
                Some("selected") => {
                    let id = o["optionId"].as_str().unwrap();
                    let verdict = if id.starts_with("reject") {
                        "rejected"
                    } else {
                        "allowed"
                    };
                    text(&format!("{verdict}:{id}"))
                }
                _ => text("denied"),
            }
        }
        "work5" => {
            for i in 1..=5 {
                update(json!({
                    "sessionUpdate": "tool_call",
                    "toolCallId": format!("w{i}"),
                    "title": format!("Step {i}"),
                    "kind": "execute",
                    "status": "pending",
                    "rawInput": {"command": format!("step-{i}")}
                }));
                update(json!({
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": format!("w{i}"),
                    "status": "completed",
                    "content": [{"type": "content", "content": {"type": "text", "text": "done"}}]
                }));
            }
            text("All 5 steps finished cleanly.");
        }
        "badperm" => {
            send(
                json!({"jsonrpc":"2.0","id":101,"method":"session/request_permission","params":{
                "sessionId":"fake-1","toolCall":{"toolCallId":"t3","title":"no options"}}}),
            );
            let m = reply_to(rx, &json!(101));
            text(
                if m["result"]["outcome"]["outcome"] == "cancelled" || m["error"]["code"] == -32602
                {
                    "denied"
                } else {
                    "not denied"
                },
            );
        }
        "unknownreq" => {
            send(
                json!({"jsonrpc":"2.0","id":102,"method":"fs/read_text_file","params":{"sessionId":"fake-1","path":"/x"}}),
            );
            text(&text_of_error(&reply_to(rx, &json!(102))));
        }
        "strid" => {
            send(
                json!({"jsonrpc":"2.0","id":"abc","method":"session/request_permission","params":{
                "sessionId":"fake-1","toolCall":{"toolCallId":"t4","title":"string id"},"options":[]}}),
            );
            text(&text_of_error(&reply_to(rx, &json!("abc"))));
        }
        "badbytes" => {
            let mut out = std::io::stdout().lock();
            out.write_all(&[0xff, 0xfe, b'\n']).unwrap();
            out.flush().unwrap();
            drop(out);
            let mut err = std::io::stderr().lock();
            err.write_all(&[0xff, 0xfe, b'\n']).unwrap();
            err.flush().unwrap();
            drop(err);
            text("after");
        }
        "longline" => {
            text(&"x".repeat(9 * 1024 * 1024));
            text("after");
        }
        "bigline" => {
            text(&"x".repeat(7 * 1024 * 1024));
            text("after");
        }
        "noisy" => {
            for i in 1..=30 {
                eprintln!("e{i:02}");
            }
            std::process::exit(3);
        }
        "grandchild" => {
            let file = std::env::var("XAT_BEAT").expect("XAT_BEAT");
            // Left running on purpose: it is the grandchild the adapter must stop. A thread reaps it if it ends by itself.
            let mut child = Command::new("sh")
                .arg("-c")
                .arg("i=0; while [ $i -lt 100 ]; do echo x >> \"$1\"; i=$((i+1)); sleep 0.1; done")
                .arg("beat")
                .arg(file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            std::thread::spawn(move || child.wait());
            text("started");
        }
        "slow" => {
            let mut n = 0;
            loop {
                n += 1;
                text(&format!("chunk{n} "));
                if let Some(m) = next(rx, Duration::from_millis(20)) {
                    if m["method"] == "session/cancel" {
                        stop = "cancelled";
                        break;
                    }
                    QUEUED.lock().unwrap().push_back(m);
                }
                if n > 1500 {
                    break;
                }
            }
        }
        "write" => {
            update(
                json!({"sessionUpdate":"tool_call","toolCallId":"t3","title":"Write /home/user/a.txt","kind":"edit","status":"pending","rawInput":{"file_path":"/home/user/a.txt","content":"top secret body"}}),
            );
            text("wrote");
        }
        // Waits for a cancel, then asks for a permission: a request that arrives after /stop.
        "late" => {
            loop {
                let Some(m) = next(rx, Duration::from_secs(30)) else {
                    std::process::exit(1)
                };
                if m["method"] == "session/cancel" {
                    break;
                }
            }
            send(
                json!({"jsonrpc":"2.0","id":101,"method":"session/request_permission","params":{
                "sessionId":"fake-1",
                "toolCall":{"toolCallId":"t4","title":"touch late.txt","kind":"execute","rawInput":{"command":"touch late.txt"}},
                "options":[
                    {"optionId":"allow","name":"Allow","kind":"allow_once"},
                    {"optionId":"reject","name":"Reject","kind":"reject_once"}]}}),
            );
            loop {
                let Some(m) = next(rx, Duration::from_secs(30)) else {
                    std::process::exit(1)
                };
                if m["id"] == 101 {
                    text(&format!(
                        "late:{}",
                        m["result"]["outcome"]["outcome"].as_str().unwrap_or("none")
                    ));
                    break;
                }
            }
            stop = "cancelled";
        }
        "die" => {
            eprintln!("boom");
            std::process::exit(3);
        }
        other => text(&format!("echo:{other}")),
    }
    reply(id, json!({"stopReason": stop}));
}

fn main() {
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(v) = serde_json::from_str(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    loop {
        let queued = QUEUED.lock().unwrap().pop_front();
        let Some(m) = queued.or_else(|| next(&rx, Duration::from_secs(60))) else {
            break;
        };
        let id = m["id"].clone();
        match m["method"].as_str() {
            Some("initialize") => reply(
                &id,
                json!({"protocolVersion":1,"agentCapabilities":{"loadSession":true}}),
            ),
            Some("authenticate") => reply(&id, json!({})),
            Some("session/set_mode") => {
                if let Some(mode_id) = m["params"]["modeId"].as_str()
                    && mode_id == "invalid_mode"
                {
                    send(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"Unsupported mode"}}),
                    );
                } else {
                    reply(&id, json!({}));
                }
            }
            Some("session/set_config_option") => {
                reply(&id, json!({"configOptions": []}));
            }
            Some("session/new") => {
                *MCP_SERVERS.lock().unwrap() = m["params"]["mcpServers"].to_string();
                reply(
                    &id,
                    json!({
                        "sessionId": "fake-1",
                        "modes": {
                            "currentModeId": "default",
                            "availableModes": [
                                {"id": "default", "name": "Default"},
                                {"id": "plan", "name": "Plan"},
                                {"id": "acceptEdits", "name": "Accept Edits"}
                            ]
                        }
                    }),
                );
                update(
                    json!({"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"d"},{"name":"init","description":"i"}]}),
                );
            }
            Some("session/load") => {
                *MCP_SERVERS.lock().unwrap() = m["params"]["mcpServers"].to_string();
                if m["params"]["sessionId"] == "fake-1" {
                    text("old1");
                    text("old2");
                    reply(&id, json!({}));
                } else {
                    send(
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32002,"message":"Resource not found"}}),
                    );
                }
            }
            Some("session/prompt") => {
                let p = m["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                turn(&id, &p, &rx);
            }
            _ => {}
        }
    }
}
