//! The session part: connect to an agent over stdio or generic streams using the official ACP SDK.
//!
//! Spawns or connects an agent, speaks ACP JSON-RPC over the transport, and turns what it sends into [`AgentEvent`]s.
//! Dropping every handle (or calling [`AcpSession::shutdown`]) kills the agent process group (for stdio) and shuts down
//! the connection.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::schema::v1::{
    AuthMethodId, AuthenticateRequest, CancelNotification, ContentBlock, InitializeRequest,
    LoadSessionRequest, NewSessionRequest, PermissionOptionId, PromptRequest,
    RequestPermissionOutcome, RequestPermissionRequest, RequestPermissionResponse,
    SelectedPermissionOutcome, SessionConfigId, SessionConfigKind, SessionConfigOptionValue,
    SessionConfigSelectOptions, SessionConfigValueId, SessionModeId, SessionNotification,
    SessionUpdate, SetSessionConfigOptionRequest, SetSessionModeRequest, StopReason,
    ToolCallContent,
};
use agent_client_protocol::{Agent, Client, ConnectionTo, Lines, Responder, UntypedMessage};
use futures::io::{AsyncRead, AsyncWrite};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::bounded::{
    MAX_FRAME_SIZE, bounded_incoming_lines_with_eof, next_bounded_line, outgoing_lines_sink,
};
use crate::protocol::{
    AgentEvent, AgentInfo, ConfigOptionInfo, Error, McpCapabilitiesInfo, ModeInfo, ModesInfo,
    PermOption, PromptCapabilitiesInfo, PromptInput, SessionOptions,
};
pub use crate::transport::{AcpTransport, SpawnConfig};

const EVENT_BUFFER: usize = 1024;
const STDERR_LINES: usize = 20;

struct PromptState {
    running: bool,
    queue: VecDeque<PromptRequest>,
}

struct Shared {
    conn: ConnectionTo<Agent>,
    pending_permissions: Arc<Mutex<HashMap<String, Responder<RequestPermissionResponse>>>>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
    child_kill_tx: Mutex<Option<oneshot::Sender<()>>>,
    exit_reason: Arc<Mutex<Option<String>>>,
    events_tx: mpsc::Sender<AgentEvent>,
    prompt_state: Mutex<PromptState>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        {
            let mut state = self.prompt_state.lock().unwrap();
            state.queue.clear();
        }
        if let Some(kill) = self.child_kill_tx.lock().unwrap().take() {
            let _ = kill.send(());
        }
        if let Some(shutdown) = self.shutdown_tx.lock().unwrap().take() {
            let _ = shutdown.send(());
        }
        let pending: Vec<(String, Responder<RequestPermissionResponse>)> = {
            let mut map = self.pending_permissions.lock().unwrap();
            map.drain().collect()
        };
        for (_id, responder) in pending {
            let _ = responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ));
        }
    }
}

impl Shared {
    fn enqueue_prompt(self: &Arc<Self>, req: PromptRequest) {
        let mut state = self.prompt_state.lock().unwrap();
        if state.running {
            state.queue.push_back(req);
            return;
        }
        state.running = true;
        let sent = self.conn.send_request(req);
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            shared.run_prompt_loop(sent).await;
        });
    }

    async fn run_prompt_loop(
        self: Arc<Self>,
        mut sent: agent_client_protocol::SentRequest<
            agent_client_protocol::schema::v1::PromptResponse,
        >,
    ) {
        loop {
            let resp_result = sent.block_task().await;
            match resp_result {
                Ok(resp) => {
                    let stop_reason = match resp.stop_reason {
                        StopReason::EndTurn => "end_turn",
                        StopReason::MaxTokens => "max_tokens",
                        StopReason::MaxTurnRequests => "max_turn_requests",
                        StopReason::Refusal => "refusal",
                        StopReason::Cancelled => "cancelled",
                        _ => "end_turn",
                    };
                    let _ = self
                        .events_tx
                        .send(AgentEvent::Done {
                            stop_reason: stop_reason.to_string(),
                        })
                        .await;
                }
                Err(e) => {
                    if agent_client_protocol::is_incoming_transport_closed(&e)
                        || e.message.contains("transport closed")
                        || e.message.contains("never received")
                    {
                        let mut lock = self.exit_reason.lock().unwrap();
                        if lock.is_none() {
                            *lock = Some(e.message);
                        }
                        drop(lock);
                        {
                            let mut state = self.prompt_state.lock().unwrap();
                            state.queue.clear();
                            state.running = false;
                        }
                        // Unblock `connect_with` so the exit watcher emits `AgentEvent::Exited` even on write-side disconnect.
                        if let Some(shutdown) = self.shutdown_tx.lock().unwrap().take() {
                            let _ = shutdown.send(());
                        }
                        break;
                    } else {
                        let _ = self
                            .events_tx
                            .send(AgentEvent::Done {
                                stop_reason: format!("error: {e}"),
                            })
                            .await;
                    }
                }
            }

            let next_req = {
                let mut state = self.prompt_state.lock().unwrap();
                if let Some(next) = state.queue.pop_front() {
                    next
                } else {
                    state.running = false;
                    break;
                }
            };

            sent = self.conn.send_request(next_req);
        }
    }
}

/// A handle to one agent session; cheap to clone.
#[derive(Clone)]
pub struct AcpSession {
    session_id: String,
    info: AgentInfo,
    shared: Arc<Shared>,
}

type Spawned = (AcpSession, mpsc::Receiver<AgentEvent>);

impl AcpSession {
    /// Start the agent over stdio and run `initialize` and `session/new`.
    pub async fn spawn(cfg: SpawnConfig) -> Result<Spawned, Error> {
        let cwd = cfg.cwd.clone();
        let mcp = cfg.mcp_servers.clone();
        let options = SessionOptions::new().cwd(cwd).mcp_servers(mcp);
        let (session, _info, rx) = Self::connect(AcpTransport::stdio(cfg), options).await?;
        Ok((session, rx))
    }

    /// Start the agent over stdio and `session/load` an existing session. Replayed history is dropped.
    pub async fn load(cfg: SpawnConfig, session_id: &str) -> Result<Spawned, Error> {
        let cwd = cfg.cwd.clone();
        let mcp = cfg.mcp_servers.clone();
        let options = SessionOptions::new()
            .cwd(cwd)
            .mcp_servers(mcp)
            .load_session_id(session_id);
        let (session, _info, rx) = Self::connect(AcpTransport::stdio(cfg), options).await?;
        Ok((session, rx))
    }

    /// Load an existing session over any supported [`AcpTransport`].
    pub async fn load_over(
        transport: AcpTransport,
        mut options: SessionOptions,
        session_id: &str,
    ) -> Result<(AcpSession, AgentInfo, mpsc::Receiver<AgentEvent>), Error> {
        options.load_session_id = Some(session_id.to_string());
        Self::connect(transport, options).await
    }

    /// Connect to an agent using the given transport and options, discovering capabilities during initialization.
    pub async fn connect(
        transport: AcpTransport,
        options: SessionOptions,
    ) -> Result<(AcpSession, AgentInfo, mpsc::Receiver<AgentEvent>), Error> {
        let (outgoing, incoming, child_kill_tx, kill_trigger) = match transport {
            AcpTransport::Stdio(cfg) => {
                let mut child = Command::new(&cfg.command)
                    .args(&cfg.args)
                    .envs(cfg.env.iter().map(|(k, v)| (k, v)))
                    .current_dir(&cfg.cwd)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .process_group(0)
                    .kill_on_drop(true)
                    .spawn()?;

                let pid = child.id();
                let stdin = child.stdin.take().expect("stdin is piped");
                let stdout = child.stdout.take().expect("stdout is piped");
                let stderr = child.stderr.take().expect("stderr is piped");

                let (kill_tx, mut kill_rx) = oneshot::channel::<()>();
                let (exit_tx, exit_rx) = oneshot::channel::<String>();

                tokio::spawn(async move {
                    let why = tokio::select! {
                        status = child.wait() => match status {
                            Ok(s) => format!("the agent exited: {s}"),
                            Err(e) => format!("waiting for the agent failed: {e}"),
                        },
                        _ = &mut kill_rx => {
                            kill_group(pid);
                            let _ = child.kill().await;
                            "the agent was stopped".to_string()
                        }
                    };
                    let _ = exit_tx.send(why);
                });

                let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
                let tail_w = tail.clone();
                let stderr_task = tokio::spawn(async move {
                    let mut reader = futures::io::BufReader::new(stderr.compat());
                    while let Ok(Some(line)) = next_bounded_line(&mut reader, MAX_FRAME_SIZE).await
                    {
                        let crate::bounded::Line::Text(l) = line else {
                            continue;
                        };
                        let mut t = tail_w.lock().unwrap();
                        if t.len() == STDERR_LINES {
                            t.pop_front();
                        }
                        t.push_back(l);
                    }
                });

                let outgoing: Box<dyn AsyncWrite + Unpin + Send> = Box::new(stdin.compat_write());
                let incoming: Box<dyn AsyncRead + Unpin + Send> = Box::new(stdout.compat());

                let trigger = StdioExitTrigger {
                    exit_rx,
                    stderr_task,
                    tail,
                };

                (outgoing, incoming, Some(kill_tx), Some(trigger))
            }
            AcpTransport::Stream { read, write } => {
                let outgoing: Box<dyn AsyncWrite + Unpin + Send> = write;
                let incoming: Box<dyn AsyncRead + Unpin + Send> = read;
                (outgoing, incoming, None, None)
            }
        };

        let (eof_tx, eof_rx) = oneshot::channel::<Option<String>>();
        let lines = Lines::new(
            outgoing_lines_sink(outgoing),
            bounded_incoming_lines_with_eof(incoming, MAX_FRAME_SIZE, Some(eof_tx)),
        );
        let (events_tx, events_rx) = mpsc::channel(EVENT_BUFFER);
        let pending_permissions = Arc::new(Mutex::new(HashMap::new()));
        let replaying = Arc::new(AtomicBool::new(false));

        let tx_notif = events_tx.clone();
        let replaying_notif = replaying.clone();
        let notif_handler = async move |notif: SessionNotification, _cx| {
            if replaying_notif.load(Ordering::SeqCst) {
                return Ok(());
            }
            match notif.update {
                SessionUpdate::AgentMessageChunk(chunk) => {
                    if let ContentBlock::Text(t) = chunk.content {
                        let _ = tx_notif.send(AgentEvent::Text(t.text)).await;
                    }
                }
                SessionUpdate::AgentThoughtChunk(chunk) => {
                    if let ContentBlock::Text(t) = chunk.content {
                        let _ = tx_notif.send(AgentEvent::Thought(t.text)).await;
                    }
                }
                SessionUpdate::ToolCall(tc) => {
                    let kind = serde_json::to_value(tc.kind)
                        .and_then(serde_json::from_value)
                        .unwrap_or_else(|_| "other".to_string());
                    let _ = tx_notif
                        .send(AgentEvent::ToolCall {
                            id: tc.tool_call_id.0.to_string(),
                            title: tc.title,
                            kind,
                            raw_input: tc.raw_input.unwrap_or(Value::Null),
                        })
                        .await;
                }
                SessionUpdate::ToolCallUpdate(tcu) => {
                    let status = tcu
                        .fields
                        .status
                        .and_then(|s| serde_json::to_value(s).ok())
                        .and_then(|v| serde_json::from_value(v).ok())
                        .unwrap_or_else(|| "pending".to_string());
                    let content = tcu.fields.content.and_then(|c| {
                        c.into_iter().find_map(|item| match item {
                            ToolCallContent::Content(c) => match c.content {
                                ContentBlock::Text(t) => Some(t.text),
                                _ => None,
                            },
                            _ => None,
                        })
                    });
                    let _ = tx_notif
                        .send(AgentEvent::ToolUpdate {
                            id: tcu.tool_call_id.0.to_string(),
                            status,
                            content,
                        })
                        .await;
                }
                SessionUpdate::AvailableCommandsUpdate(cmds) => {
                    let names = cmds
                        .available_commands
                        .into_iter()
                        .map(|c| c.name)
                        .collect();
                    let _ = tx_notif.send(AgentEvent::Commands(names)).await;
                }
                _ => {}
            }
            Ok(())
        };

        let tx_perm = events_tx.clone();
        let pending_perm = pending_permissions.clone();
        let req_handler = async move |req: RequestPermissionRequest,
                                      responder: Responder<RequestPermissionResponse>,
                                      _cx| {
            if matches!(
                responder.id(),
                agent_client_protocol::schema::v1::RequestId::Str(_)
            ) {
                let _ =
                    responder.respond_with_error(agent_client_protocol::Error::invalid_request());
                return Ok(());
            }

            if req.options.is_empty() {
                let _ = responder.respond(RequestPermissionResponse::new(
                    RequestPermissionOutcome::Cancelled,
                ));
                return Ok(());
            }

            let request_id = responder.id().to_string();
            let tool_call_id = req.tool_call.tool_call_id.0.to_string();
            let title = req.tool_call.fields.title.unwrap_or_default();
            let kind = req
                .tool_call
                .fields
                .kind
                .and_then(|k| serde_json::to_value(k).ok())
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_else(|| "other".to_string());
            let locations = req.tool_call.fields.locations.unwrap_or_default();
            let raw_input = req.tool_call.fields.raw_input.unwrap_or(Value::Null);
            let options: Vec<PermOption> = req
                .options
                .into_iter()
                .map(|opt| {
                    let kind = serde_json::to_value(opt.kind)
                        .and_then(serde_json::from_value)
                        .unwrap_or_else(|_| "allow_once".to_string());
                    PermOption::new(opt.option_id.0.to_string(), opt.name, kind)
                })
                .collect();

            pending_perm
                .lock()
                .unwrap()
                .insert(request_id.clone(), responder);
            let _ = tx_perm
                .send(AgentEvent::Permission {
                    request_id,
                    tool_call_id,
                    title,
                    kind,
                    locations,
                    raw_input,
                    options,
                })
                .await;
            Ok(())
        };

        let fallback_handler =
            async move |req: UntypedMessage, responder: Responder<serde_json::Value>, _cx| {
                let _ = responder.respond_with_error(
                    agent_client_protocol::Error::method_not_found().data(req.method),
                );
                Ok(())
            };

        let (ready_tx, ready_rx) = oneshot::channel();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let exit_reason = Arc::new(Mutex::new(None));
        let exit_reason_eof = exit_reason.clone();

        let mut client_task = tokio::spawn(async move {
            Client
                .builder()
                .on_receive_notification(
                    notif_handler,
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(req_handler, agent_client_protocol::on_receive_request!())
                .on_receive_request(
                    fallback_handler,
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(lines, |conn: ConnectionTo<Agent>| async move {
                    if ready_tx.send(conn).is_err() {
                        return Ok(());
                    }
                    tokio::select! {
                        _ = shutdown_rx => {}
                        eof = eof_rx => {
                            if let Ok(Some(err)) = eof {
                                let mut lock = exit_reason_eof.lock().unwrap();
                                if lock.is_none() {
                                    *lock = Some(format!("the connection closed with error: {err}"));
                                }
                            }
                            // Yield once so any final response decoded just before EOF delivers its Done event first.
                            tokio::task::yield_now().await;
                        }
                    }
                    Ok(())
                })
                .await
        });

        let conn = tokio::select! {
            conn_res = ready_rx => match conn_res {
                Ok(conn) => conn,
                Err(_) => {
                    match client_task.await {
                        Ok(Err(e)) => return Err(Error::from(e)),
                        Ok(Ok(())) => return Err(Error::Exited("connection closed during startup".into())),
                        Err(e) => return Err(Error::Protocol(format!("client task error: {e}"))),
                    }
                }
            },
            task_res = &mut client_task => {
                match task_res {
                    Ok(Err(e)) => return Err(Error::from(e)),
                    Ok(Ok(())) => return Err(Error::Exited("connection closed during startup".into())),
                    Err(e) => return Err(Error::Protocol(format!("client task error: {e}"))),
                }
            }
        };

        // Initialize agent handshake (advertising {} client capabilities)
        let init_resp = conn
            .send_request(InitializeRequest::new(ProtocolVersion::V1))
            .block_task()
            .await?;

        // Authenticate if requested
        if let Some(auth_method) = &options.auth_method {
            conn.send_request(AuthenticateRequest::new(AuthMethodId::new(
                auth_method.clone(),
            )))
            .block_task()
            .await?;
        }

        let cwd = options
            .cwd
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));

        let mcp_servers_schema: Vec<agent_client_protocol::schema::v1::McpServer> = options
            .mcp_servers
            .clone()
            .into_iter()
            .map(Into::into)
            .collect();

        let (session_id, modes, config_opts) = if let Some(load_id) = &options.load_session_id {
            replaying.store(true, Ordering::SeqCst);
            let mut req = LoadSessionRequest::new(load_id.clone(), cwd);
            if !mcp_servers_schema.is_empty() {
                req = req.mcp_servers(mcp_servers_schema);
            }
            let load_res = conn.send_request(req).block_task().await;
            replaying.store(false, Ordering::SeqCst);
            let load_resp = load_res?;
            (load_id.clone(), load_resp.modes, load_resp.config_options)
        } else {
            let req = NewSessionRequest::new(cwd).mcp_servers(mcp_servers_schema);
            let new_resp = conn.send_request(req).block_task().await?;
            (
                new_resp.session_id.0.to_string(),
                new_resp.modes,
                new_resp.config_options,
            )
        };

        // Discover AgentInfo
        let modes_info = if let Some(m) = modes {
            ModesInfo {
                current: Some(m.current_mode_id.0.to_string()),
                available: m
                    .available_modes
                    .into_iter()
                    .map(|mode| ModeInfo {
                        id: mode.id.0.to_string(),
                        name: mode.name,
                        description: mode.description,
                    })
                    .collect(),
            }
        } else {
            ModesInfo::default()
        };

        let config_options_info = if let Some(opts) = config_opts {
            opts.into_iter()
                .map(|opt| {
                    let (current_value, options) = match &opt.kind {
                        SessionConfigKind::Select(sel) => {
                            let opt_ids = match &sel.options {
                                SessionConfigSelectOptions::Ungrouped(opts) => {
                                    opts.iter().map(|o| o.value.0.to_string()).collect()
                                }
                                SessionConfigSelectOptions::Grouped(groups) => groups
                                    .iter()
                                    .flat_map(|g| g.options.iter().map(|o| o.value.0.to_string()))
                                    .collect(),
                                _ => Vec::new(),
                            };
                            (Some(sel.current_value.0.to_string()), opt_ids)
                        }
                        SessionConfigKind::Boolean(b) => (
                            Some(b.current_value.to_string()),
                            vec!["true".to_string(), "false".to_string()],
                        ),
                        _ => (None, Vec::new()),
                    };
                    ConfigOptionInfo {
                        id: opt.id.0.to_string(),
                        name: opt.name,
                        description: opt.description,
                        current_value,
                        options,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let info = AgentInfo {
            auth_methods: init_resp
                .auth_methods
                .into_iter()
                .map(|m| m.id().0.to_string())
                .collect(),
            load_session: init_resp.agent_capabilities.load_session,
            prompt_capabilities: PromptCapabilitiesInfo {
                image: init_resp.agent_capabilities.prompt_capabilities.image,
                embedded_context: init_resp
                    .agent_capabilities
                    .prompt_capabilities
                    .embedded_context,
            },
            mcp_capabilities: McpCapabilitiesInfo {
                http: init_resp.agent_capabilities.mcp_capabilities.http,
                sse: init_resp.agent_capabilities.mcp_capabilities.sse,
            },
            modes: modes_info,
            config_options: config_options_info,
            available_commands: Vec::new(),
        };

        let session = AcpSession {
            session_id: session_id.clone(),
            info: info.clone(),
            shared: Arc::new(Shared {
                conn,
                pending_permissions,
                shutdown_tx: Mutex::new(Some(shutdown_tx)),
                child_kill_tx: Mutex::new(child_kill_tx),
                exit_reason: exit_reason.clone(),
                events_tx: events_tx.clone(),
                prompt_state: Mutex::new(PromptState {
                    running: false,
                    queue: VecDeque::new(),
                }),
            }),
        };

        // Apply initial mode and config options if provided
        if let Some(mode) = &options.mode {
            session.set_mode(mode).await?;
        }
        for (k, v) in &options.config_options {
            session.set_config_option(k, v).await?;
        }

        // Spawn watcher for exit reporting
        if let Some(mut trigger) = kill_trigger {
            let events_tx_exit = events_tx.clone();
            let exit_reason_exit = exit_reason.clone();
            tokio::spawn(async move {
                let mut client_task = client_task;
                let why = tokio::select! {
                    res = &mut trigger.exit_rx => {
                        res.unwrap_or_else(|_| "the agent closed its output".into())
                    }
                    _ = &mut client_task => {
                        timeout(Duration::from_secs(5), trigger.exit_rx)
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .unwrap_or_else(|| "the agent closed its output".into())
                    }
                };
                let _ = timeout(Duration::from_secs(1), trigger.stderr_task).await;
                let stderr = trigger
                    .tail
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                let msg = if stderr.is_empty() {
                    why
                } else {
                    format!("{why}; stderr: {stderr}")
                };
                {
                    let mut lock = exit_reason_exit.lock().unwrap();
                    *lock = Some(msg.clone());
                }
                let _ = events_tx_exit.send(AgentEvent::Exited(msg)).await;
            });
        } else {
            let events_tx_exit = events_tx.clone();
            let exit_reason_exit = exit_reason.clone();
            let shared_exit = Arc::clone(&session.shared);
            tokio::spawn(async move {
                let res = client_task.await;
                let fallback = match res {
                    Ok(Ok(())) => "the connection closed".to_string(),
                    Ok(Err(e)) => format!("the connection closed with error: {e}"),
                    Err(e) => format!("client task join error: {e}"),
                };
                let detail = {
                    let mut lock = exit_reason_exit.lock().unwrap();
                    lock.get_or_insert(fallback).clone()
                };
                {
                    let mut state = shared_exit.prompt_state.lock().unwrap();
                    state.queue.clear();
                    state.running = false;
                }
                let pending: Vec<(String, Responder<RequestPermissionResponse>)> = {
                    let mut map = shared_exit.pending_permissions.lock().unwrap();
                    map.drain().collect()
                };
                for (_id, responder) in pending {
                    let _ = responder.respond(RequestPermissionResponse::new(
                        RequestPermissionOutcome::Cancelled,
                    ));
                }
                let _ = events_tx_exit.send(AgentEvent::Exited(detail)).await;
            });
        }

        Ok((session, info, events_rx))
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn info(&self) -> &AgentInfo {
        &self.info
    }

    /// Authenticate against the agent with the specified authentication method.
    pub async fn authenticate(&self, method_id: impl Into<String>) -> Result<(), Error> {
        let req = AuthenticateRequest::new(AuthMethodId::new(method_id.into()));
        self.shared.conn.send_request(req).block_task().await?;
        Ok(())
    }

    /// Send a prompt. It returns once the request is submitted; turn events stream on the event channel, ending with `Done`.
    pub async fn prompt(&self, input: impl PromptInput) -> Result<(), Error> {
        if let Some(reason) = &*self.shared.exit_reason.lock().unwrap() {
            return Err(Error::Exited(reason.clone()));
        }
        let blocks = input.into_content_blocks();
        let req = PromptRequest::new(self.session_id.clone(), blocks);
        self.shared.enqueue_prompt(req);
        Ok(())
    }

    /// Switch the active session mode.
    pub async fn set_mode(&self, mode_id: impl Into<String>) -> Result<(), Error> {
        let req =
            SetSessionModeRequest::new(self.session_id.clone(), SessionModeId::new(mode_id.into()));
        self.shared.conn.send_request(req).block_task().await?;
        Ok(())
    }

    /// Set a session configuration option value.
    pub async fn set_config_option(
        &self,
        config_id: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<(), Error> {
        let val_str = value.into();
        let req = SetSessionConfigOptionRequest::new(
            self.session_id.clone(),
            SessionConfigId::new(config_id.into()),
            SessionConfigOptionValue::value_id(SessionConfigValueId::new(val_str)),
        );
        self.shared.conn.send_request(req).block_task().await?;
        Ok(())
    }

    /// Cancel the running turn. All pending permission requests are answered as cancelled.
    pub async fn cancel(&self) -> Result<(), Error> {
        let notif = CancelNotification::new(self.session_id.clone());
        let _ = self.shared.conn.send_notification(notif);
        let pending: Vec<(String, Responder<RequestPermissionResponse>)> = {
            let mut map = self.shared.pending_permissions.lock().unwrap();
            map.drain().collect()
        };
        for (_id, responder) in pending {
            let _ = responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ));
        }
        Ok(())
    }

    /// Answer an [`AgentEvent::Permission`] request: the chosen option id, or `None` for cancelled.
    pub async fn respond_permission(
        &self,
        request_id: impl AsRef<str>,
        option_id: Option<&str>,
    ) -> Result<(), Error> {
        let responder = self
            .shared
            .pending_permissions
            .lock()
            .unwrap()
            .remove(request_id.as_ref());
        if let Some(responder) = responder {
            let outcome = match option_id {
                Some(opt) => RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new(
                    PermissionOptionId::new(opt),
                )),
                None => RequestPermissionOutcome::Cancelled,
            };
            responder.respond(RequestPermissionResponse::new(outcome))?;
        }
        Ok(())
    }

    /// Kill or close the agent connection.
    pub async fn shutdown(&self) {
        {
            let mut state = self.shared.prompt_state.lock().unwrap();
            state.queue.clear();
        }
        {
            let mut lock = self.shared.exit_reason.lock().unwrap();
            if lock.is_none() {
                *lock = Some("the session was stopped".into());
            }
        }
        if let Some(kill) = self.shared.child_kill_tx.lock().unwrap().take() {
            let _ = kill.send(());
        }
        if let Some(shutdown) = self.shared.shutdown_tx.lock().unwrap().take() {
            let _ = shutdown.send(());
        }
        let pending: Vec<(String, Responder<RequestPermissionResponse>)> = {
            let mut map = self.shared.pending_permissions.lock().unwrap();
            map.drain().collect()
        };
        for (_id, responder) in pending {
            let _ = responder.respond(RequestPermissionResponse::new(
                RequestPermissionOutcome::Cancelled,
            ));
        }
    }
}

struct StdioExitTrigger {
    exit_rx: oneshot::Receiver<String>,
    stderr_task: tokio::task::JoinHandle<()>,
    tail: Arc<Mutex<VecDeque<String>>>,
}

/// Kill the process group of the agent (`pid` is also its group id).
fn kill_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(group) = pid.and_then(|p| i32::try_from(p).ok()) {
        // SAFETY: `kill(2)` takes two integers and touches no memory; negative pid names the group of our child.
        let _ = unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    #[cfg(not(unix))]
    let _ = pid;
}
