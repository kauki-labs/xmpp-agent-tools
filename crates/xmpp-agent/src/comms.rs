//! Wrapper-mode communications bridge (`ADR-001`): intentional worker speech via MCP (`ask_advisor`, `escalate`, `discuss`).
//!
//! `xmpp-agent` injects this MCP server into the ACP session when `chat_surface = "wrapper"`. Each tool call validates its
//! inputs (typed escalation reasons, allow-listed targets), redacts secrets before cutting, enforces the wrapper rate limit,
//! and routes through the active [`crate::session::Session`] over a `0700`-scoped Unix domain socket (or in-process handle).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rmcp::ErrorData as McpError;
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use xmpp_agent_common::redact::redact;

/// Closed set of escalation reasons matching `skills-private` (`management/organization/skills/workflow/references/escalation.md`).
pub const ESCALATION_REASONS: [&str; 4] = ["spec-gap", "ambiguity", "unsolvable", "blocker"];

/// Maximum characters emitted for a single `comms` message body after redaction.
pub const COMMS_MAX_CHARS: usize = 1500;

/// Maximum JSON line accepted over the local comms IPC socket (64 KiB).
const MAX_IPC_LINE: usize = 64 * 1024;

static SOCKET_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns true iff `reason` is one of the four typed escalation reasons.
pub fn is_valid_escalation_reason(reason: &str) -> bool {
    ESCALATION_REASONS.contains(&reason)
}

/// Redact secrets first, then cut to `max_chars` so a token never survives as a prefix.
pub fn sanitize_payload(text: &str, max_chars: usize) -> String {
    let clean = redact(text.trim());
    if clean.chars().count() <= max_chars {
        return clean;
    }
    let kept: String = clean.chars().take(max_chars.saturating_sub(3)).collect();
    format!("{kept}...")
}

/// Format an `ask_advisor` message in `consult` style (concise context + one question).
pub fn format_consult(context: &str, question: &str) -> String {
    let ctx = sanitize_payload(context, COMMS_MAX_CHARS / 2);
    let q = sanitize_payload(question, COMMS_MAX_CHARS / 2);
    format!("[consult] Context: {ctx}\nQuestion: {q}")
}

/// Format an `escalate` message with its typed reason tag.
pub fn format_escalation(reason: &str, detail: &str) -> String {
    let body = sanitize_payload(detail, COMMS_MAX_CHARS);
    format!("[escalation:{reason}] {body}")
}

/// Request sent from the `comms` MCP server (or test handle) to the `Session` loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum CommsRequest {
    AskAdvisor {
        to: String,
        context: String,
        question: String,
    },
    Escalate {
        reason: String,
        detail: String,
    },
    Discuss {
        to: String,
        message: String,
    },
}

/// Response returned from the `Session` loop to the `comms` MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommsResponse {
    Ok { body: Value },
    Err { code: String, message: String },
}

/// One in-flight comms call delivered to [`crate::session::Session`].
pub struct CommsEnvelope {
    pub request: CommsRequest,
    pub reply: oneshot::Sender<CommsResponse>,
}

/// In-process handle for invoking `comms` tools directly against a running [`crate::session::Session`].
#[derive(Debug, Clone)]
pub struct CommsHandle {
    tx: mpsc::Sender<CommsEnvelope>,
}

impl CommsHandle {
    pub(crate) fn new(tx: mpsc::Sender<CommsEnvelope>) -> Self {
        Self { tx }
    }

    /// Send a comms request to the session loop and await its response.
    pub async fn call(&self, request: CommsRequest) -> CommsResponse {
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(CommsEnvelope {
                request,
                reply: reply_tx,
            })
            .await
            .is_err()
        {
            return CommsResponse::Err {
                code: "closed".to_owned(),
                message: "the session loop is closed".to_owned(),
            };
        }
        reply_rx.await.unwrap_or_else(|_| CommsResponse::Err {
            code: "closed".to_owned(),
            message: "the session loop dropped the request".to_owned(),
        })
    }

    pub async fn ask_advisor(&self, to: &str, context: &str, question: &str) -> CommsResponse {
        self.call(CommsRequest::AskAdvisor {
            to: to.to_owned(),
            context: context.to_owned(),
            question: question.to_owned(),
        })
        .await
    }

    pub async fn escalate(&self, reason: &str, detail: &str) -> CommsResponse {
        self.call(CommsRequest::Escalate {
            reason: reason.to_owned(),
            detail: detail.to_owned(),
        })
        .await
    }

    pub async fn discuss(&self, to: &str, message: &str) -> CommsResponse {
        self.call(CommsRequest::Discuss {
            to: to.to_owned(),
            message: message.to_owned(),
        })
        .await
    }
}

/// RAII guard that aborts the UDS accept loop and deletes its `0700` temp directory on drop.
pub struct CommsBridgeGuard {
    dir: PathBuf,
    sock_path: PathBuf,
    task: JoinHandle<()>,
}

impl CommsBridgeGuard {
    pub fn socket_path(&self) -> &Path {
        &self.sock_path
    }
}

impl Drop for CommsBridgeGuard {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Bind a `0700`-scoped Unix domain socket and bridge JSON-line comms requests into `tx`.
pub fn spawn_uds_bridge(tx: mpsc::Sender<CommsEnvelope>) -> std::io::Result<CommsBridgeGuard> {
    let seq = SOCKET_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("xat-comms-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    let sock_path = dir.join("comms.sock");
    let _ = std::fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path)?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let tx = tx.clone();
            tokio::spawn(async move {
                handle_ipc_client(stream, tx).await;
            });
        }
    });
    Ok(CommsBridgeGuard {
        dir,
        sock_path,
        task,
    })
}

async fn handle_ipc_client(stream: UnixStream, tx: mpsc::Sender<CommsEnvelope>) {
    let (read, mut write) = stream.into_split();
    let mut reader = BufReader::new(read.take((MAX_IPC_LINE + 1) as u64));
    let mut buf = Vec::new();
    let Ok(n) = reader.read_until(b'\n', &mut buf).await else {
        return;
    };
    if n == 0 || buf.len() > MAX_IPC_LINE || !buf.ends_with(b"\n") {
        let resp = CommsResponse::Err {
            code: "invalid_request".to_owned(),
            message: "empty or oversized IPC request".to_owned(),
        };
        if let Ok(mut bytes) = serde_json::to_vec(&resp) {
            bytes.push(b'\n');
            let _ = write.write_all(&bytes).await;
        }
        return;
    }
    let resp = match serde_json::from_slice::<CommsRequest>(&buf) {
        Ok(request) => {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(CommsEnvelope {
                    request,
                    reply: reply_tx,
                })
                .await
                .is_err()
            {
                CommsResponse::Err {
                    code: "closed".to_owned(),
                    message: "session loop closed".to_owned(),
                }
            } else {
                reply_rx.await.unwrap_or_else(|_| CommsResponse::Err {
                    code: "closed".to_owned(),
                    message: "session loop dropped request".to_owned(),
                })
            }
        }
        Err(_) => CommsResponse::Err {
            code: "invalid_request".to_owned(),
            message: "malformed comms request".to_owned(),
        },
    };
    if let Ok(mut bytes) = serde_json::to_vec(&resp) {
        bytes.push(b'\n');
        let _ = write.write_all(&bytes).await;
        let _ = write.shutdown().await;
    }
}

/// Send one request over the local Unix socket to the running `xmpp-agent` session.
pub async fn send_over_socket(socket: &Path, request: &CommsRequest) -> CommsResponse {
    let stream = match UnixStream::connect(socket).await {
        Ok(s) => s,
        Err(e) => {
            return CommsResponse::Err {
                code: "ipc_connect".to_owned(),
                message: format!("cannot connect to comms socket: {}", e.kind()),
            };
        }
    };
    let (read, mut write) = stream.into_split();
    let Ok(mut payload) = serde_json::to_vec(request) else {
        return CommsResponse::Err {
            code: "encode".to_owned(),
            message: "cannot serialize request".to_owned(),
        };
    };
    payload.push(b'\n');
    if write.write_all(&payload).await.is_err() {
        return CommsResponse::Err {
            code: "ipc_write".to_owned(),
            message: "failed writing request to comms socket".to_owned(),
        };
    }
    let _ = write.shutdown().await;

    let mut reader = BufReader::new(read.take((MAX_IPC_LINE + 1) as u64));
    let mut line = Vec::new();
    match reader.read_until(b'\n', &mut line).await {
        Ok(0) => CommsResponse::Err {
            code: "ipc_eof".to_owned(),
            message: "comms socket closed without response".to_owned(),
        },
        Ok(_) if line.len() <= MAX_IPC_LINE && line.ends_with(b"\n") => {
            serde_json::from_slice(&line).unwrap_or_else(|_| CommsResponse::Err {
                code: "ipc_decode".to_owned(),
                message: "invalid response from comms socket".to_owned(),
            })
        }
        Ok(_) => CommsResponse::Err {
            code: "ipc_oversized".to_owned(),
            message: "oversized response from comms socket".to_owned(),
        },
        Err(e) => CommsResponse::Err {
            code: "ipc_read".to_owned(),
            message: format!("failed reading comms response: {}", e.kind()),
        },
    }
}

/// Backend used by [`CommsMcpServer`].
#[derive(Debug, Clone)]
enum Backend {
    Socket(PathBuf),
    Handle(CommsHandle),
}

/// MCP server exposing `ask_advisor`, `escalate`, and `discuss`.
#[derive(Debug, Clone)]
pub struct CommsMcpServer {
    backend: Backend,
}

impl CommsMcpServer {
    /// Serve MCP tool calls by forwarding over the local Unix domain socket at `socket`.
    pub fn over_socket(socket: PathBuf) -> Self {
        Self {
            backend: Backend::Socket(socket),
        }
    }

    /// Serve MCP tool calls directly through an in-process [`CommsHandle`].
    pub fn over_handle(handle: CommsHandle) -> Self {
        Self {
            backend: Backend::Handle(handle),
        }
    }

    async fn dispatch(&self, req: CommsRequest) -> CommsResponse {
        match &self.backend {
            Backend::Socket(path) => send_over_socket(path, &req).await,
            Backend::Handle(handle) => handle.call(req).await,
        }
    }
}

fn tool_schema(value: Value) -> Arc<Map<String, Value>> {
    let Value::Object(map) = value else {
        unreachable!("schema literal must be a JSON object");
    };
    Arc::new(map)
}

/// Tool definitions exposed by the `comms` MCP server.
pub fn tool_list() -> Vec<Tool> {
    vec![
        Tool::new(
            "ask_advisor",
            "Ask an allow-listed advisor a concise question (2-3 lines of context + one closed question) and wait for their XMPP reply.",
            tool_schema(json!({
                "type": "object",
                "properties": {
                    "to": { "type": "string", "description": "Bare JID of an allow-listed advisor." },
                    "context": { "type": "string", "description": "2-3 concise lines of context." },
                    "question": { "type": "string", "description": "One focused question." }
                },
                "required": ["to", "context", "question"]
            })),
        ),
        Tool::new(
            "escalate",
            "Raise one typed escalation to the configured escalation_target (delegate or owner).",
            tool_schema(json!({
                "type": "object",
                "properties": {
                    "reason": {
                        "type": "string",
                        "enum": ESCALATION_REASONS,
                        "description": "One of: spec-gap, ambiguity, unsolvable, blocker."
                    },
                    "detail": { "type": "string", "description": "Concise decision-ready summary of the escalation." }
                },
                "required": ["reason", "detail"]
            })),
        ),
        Tool::new(
            "discuss",
            "Send a deliberate milestone update or discussion message to an allow-listed peer or room.",
            tool_schema(json!({
                "type": "object",
                "properties": {
                    "to": { "type": "string", "description": "Bare JID of an allow-listed peer or room." },
                    "message": { "type": "string", "description": "Concise message body." }
                },
                "required": ["to", "message"]
            })),
        ),
    ]
}

fn req_str(args: &Option<Map<String, Value>>, key: &str) -> Result<String, String> {
    match args.as_ref().and_then(|m| m.get(key)) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
        Some(Value::String(_)) => Err(format!("{key} must not be empty")),
        Some(_) => Err(format!("{key} must be a string")),
        None => Err(format!("{key} is required")),
    }
}

fn to_mcp_response(resp: CommsResponse) -> CallToolResponse {
    match resp {
        CommsResponse::Ok { body } => {
            CallToolResult::success(vec![ContentBlock::text(body.to_string())]).into()
        }
        CommsResponse::Err { code, message } => {
            CallToolResult::error(vec![ContentBlock::text(format!("{code}: {message}"))]).into()
        }
    }
}

fn refusal(msg: &str) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(msg)]).into()
}

/// Validate parameters and execute a comms tool call against a [`CommsHandle`].
pub async fn execute_tool_call(
    handle: &CommsHandle,
    name: &str,
    args: &Option<Map<String, Value>>,
) -> Result<CallToolResponse, McpError> {
    let req = match name {
        "ask_advisor" => {
            let to = match req_str(args, "to") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            let context = match req_str(args, "context") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            let question = match req_str(args, "question") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            CommsRequest::AskAdvisor {
                to,
                context,
                question,
            }
        }
        "escalate" => {
            let reason = match req_str(args, "reason") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            if !is_valid_escalation_reason(&reason) {
                return Ok(refusal(&format!(
                    "invalid_reason: reason must be one of {}",
                    ESCALATION_REASONS.join(", ")
                )));
            }
            let detail = match req_str(args, "detail") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            CommsRequest::Escalate { reason, detail }
        }
        "discuss" => {
            let to = match req_str(args, "to") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            let message = match req_str(args, "message") {
                Ok(v) => v,
                Err(e) => return Ok(refusal(&e)),
            };
            CommsRequest::Discuss { to, message }
        }
        _ => return Err(McpError::invalid_params("unknown tool", None)),
    };
    Ok(to_mcp_response(handle.call(req).await))
}

impl ServerHandler for CommsMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("xmpp-agent-comms", env!("CARGO_PKG_VERSION")),
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tool_list()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = &request.arguments;
        match &self.backend {
            Backend::Handle(handle) => execute_tool_call(handle, request.name.as_ref(), args).await,
            Backend::Socket(_) => {
                let req = match request.name.as_ref() {
                    "ask_advisor" => {
                        let to = match req_str(args, "to") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        let context = match req_str(args, "context") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        let question = match req_str(args, "question") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        CommsRequest::AskAdvisor {
                            to,
                            context,
                            question,
                        }
                    }
                    "escalate" => {
                        let reason = match req_str(args, "reason") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        if !is_valid_escalation_reason(&reason) {
                            return Ok(refusal(&format!(
                                "invalid_reason: reason must be one of {}",
                                ESCALATION_REASONS.join(", ")
                            )));
                        }
                        let detail = match req_str(args, "detail") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        CommsRequest::Escalate { reason, detail }
                    }
                    "discuss" => {
                        let to = match req_str(args, "to") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        let message = match req_str(args, "message") {
                            Ok(v) => v,
                            Err(e) => return Ok(refusal(&e)),
                        };
                        CommsRequest::Discuss { to, message }
                    }
                    _ => return Err(McpError::invalid_params("unknown tool", None)),
                };
                Ok(to_mcp_response(self.dispatch(req).await))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_escalation_reasons_are_closed_set() {
        for r in ["spec-gap", "ambiguity", "unsolvable", "blocker"] {
            assert!(is_valid_escalation_reason(r), "{r}");
        }
        for bad in ["fyi", "urgent", "SPEC-GAP", "", "info"] {
            assert!(!is_valid_escalation_reason(bad), "{bad}");
        }
    }

    #[test]
    fn sanitize_payload_redacts_before_cutting() {
        let gh = concat!("ghs_", "AbCdEfGhIjKlMnOpQrStUvWx123456");
        let sk = concat!("sk-ant-", "api03-AbCdEfGhIjKlMnOpQrStUvWx");
        let text = format!("token {gh} and {sk} and Bearer abcdefghijklmnop");
        let out = sanitize_payload(&text, 200);
        assert!(!out.contains(gh), "{out}");
        assert!(!out.contains(sk), "{out}");
        assert!(!out.contains("abcdefghijklmnop"), "{out}");
    }

    #[tokio::test]
    async fn uds_bridge_round_trips_requests_enforces_perms_bounds_reads_and_cleans_up_on_drop() {
        let (tx, mut rx) = mpsc::channel(4);
        let guard = spawn_uds_bridge(tx).expect("bind uds");
        let sock = guard.socket_path().to_path_buf();
        let dir = sock.parent().unwrap().to_path_buf();
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let sock_mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(sock_mode, 0o600);

        // Oversized line without newline must be rejected cleanly with bounded allocation.
        let mut raw = UnixStream::connect(&sock).await.expect("connect");
        let flood = vec![b'a'; MAX_IPC_LINE + 4096];
        let _ = raw.write_all(&flood).await;
        let _ = raw.shutdown().await;
        let mut reply_buf = String::new();
        let mut reader = BufReader::new(raw);
        let _ = reader.read_line(&mut reply_buf).await;
        assert!(reply_buf.contains("invalid_request"), "{reply_buf}");

        let responder = tokio::spawn(async move {
            let env = rx.recv().await.expect("env");
            let _ = env.reply.send(CommsResponse::Ok {
                body: json!({"posted": true}),
            });
        });

        let resp = send_over_socket(
            &sock,
            &CommsRequest::Escalate {
                reason: "spec-gap".to_owned(),
                detail: "missing rate limit".to_owned(),
            },
        )
        .await;
        assert_eq!(
            resp,
            CommsResponse::Ok {
                body: json!({"posted": true})
            }
        );

        responder.await.unwrap();
        drop(guard);
        assert!(!dir.exists(), "socket dir should be removed on drop");
    }
}
