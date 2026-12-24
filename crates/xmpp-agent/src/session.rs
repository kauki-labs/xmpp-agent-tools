//! The session loop: one human conversation (or autonomous wrapper) with one agent over ACP.
//!
//! One task owns all the state and reacts to agent events, chat events, wrapper `comms` calls, and a timer
//! for approval and advisor timeouts. The loop fails closed: an unknown sender is ignored, an approval that nobody
//! answers is denied, and a dead agent gets no more prompts until `/new`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, MissedTickBehavior, interval, timeout, timeout_at};
use xmpp_agent_acp::{
    AcpSession, AcpTransport, AgentEvent, AgentInfo, Error as AcpError, PermOption, SessionOptions,
};
use xmpp_agent_approvals::{
    Aims, Behavior, Broker, DEFAULT_MAX_PENDING, DENY_MESSAGE, Decision, Reason as ApprovalReason,
    ReplyKind,
};
use xmpp_agent_client::router::{Local, Routed, route};
use xmpp_agent_common::redact::redact;
use xmpp_agent_signing::{
    Keys, Replay, Signed, Since, check_fresh, looks_signed, neutralise, render,
};
use xmpp_agent_xmpp::Event;

use crate::chat::Chat;
use crate::comms::{
    COMMS_MAX_CHARS, CommsBridgeGuard, CommsEnvelope, CommsHandle, CommsRequest, CommsResponse,
    ESCALATION_REASONS, format_consult, format_escalation, is_valid_escalation_reason,
    sanitize_payload, spawn_uds_bridge,
};
use crate::config::{ChatSurface, HarnessTransport, PermissionMode, Settings, is_forbidden_mode};
use crate::format::{
    HELP, StatusInfo, blocked_prompt, denied_prompt, display_tool, pick_option, rejection_text,
    status_text, tool_line, turn_messages,
};
use crate::log::{ERROR_MAX_CHARS, Log, LogEvent};
use crate::metrics::{CommsOutcome, CommsTool, Dropped, Metrics, Scope};
use crate::rooms::{RateLimiter, TurnCap, addressed, is_agent_jid};

/// The approvals context: there is one conversation, so one context.
const CONTEXT: &str = "dm";

/// The longest [`Session::start`] and `/new` wait for the agent's command list.
const COMMANDS_WAIT: Duration = Duration::from_secs(1);

/// How often the loop looks for approvals and advisor requests that ran out of time.
const TICK: Duration = Duration::from_millis(250);

/// Why the loop ended with an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    /// The agent could not be started.
    Agent(String),
    /// The chat connection ended for good.
    Disconnected(String),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Agent(text) => write!(f, "agent: {text}"),
            Self::Disconnected(text) => write!(f, "disconnected: {text}"),
        }
    }
}

impl std::error::Error for SessionError {}

/// A permission request that waits for a human.
struct Waiting {
    /// The id the agent gave the request; the answer goes back under it.
    acp_id: String,
    tool: String,
    options: Vec<PermOption>,
    /// When set, approval timeout notices go to this room instead of direct messages to approvers.
    notify_room: Option<String>,
}

/// Who initiated an active turn.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TurnOrigin {
    /// A human sent a direct message or mentioned the agent in a room.
    Human(String),
    /// An automated/background turn (quiet in `wrapper` mode).
    Automated,
}

/// An in-flight `ask_advisor` request waiting for a reply from `to`.
struct PendingAsk {
    to: String,
    reply_tx: oneshot::Sender<CommsResponse>,
    deadline: Instant,
}

/// The wall clock, in seconds since the epoch. A test supplies its own.
pub type WallClock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// What a loop needs to check signed messages.
struct Signing {
    keys: Arc<Keys>,
    wall: WallClock,
    replay: Replay,
    /// The wall-clock second each pending approval was put to the approvers, by request id. Written by the loop, never read from a
    /// message.
    issued: HashMap<String, i64>,
    /// The wall-clock second the loop was given its keys: no signature made before it counts.
    started: i64,
}

/// How many signatures are remembered per sender for the replay check.
const REPLAY_PER_SENDER: usize = 4096;

/// The loop and its state.
pub struct Session<C, L> {
    chat: C,
    log: L,
    settings: Settings,
    exe: PathBuf,
    /// Behind a mutex only so the loop is `Send`; it is never locked across an await.
    broker: Mutex<Broker>,
    agent: Option<AcpSession>,
    agent_info: Option<AgentInfo>,
    agent_events: Option<mpsc::Receiver<AgentEvent>>,
    harness_commands: Vec<String>,
    current_mode: Option<String>,
    current_model: Option<String>,
    /// Origins of open turns, oldest first. The agent works one turn at a time, so the front owns the output now.
    turns: VecDeque<TurnOrigin>,
    turn_text: String,
    /// `/stop` was sent and the turn has not ended: a permission request that comes now is answered "cancelled".
    stopped: bool,
    /// Humans who were told the agent is gone; cleared by `/new`.
    told_dead: HashSet<String>,
    waiting: HashMap<String, Waiting>,
    /// Whether this loop accepts direct messages (`true` in `dm` and `both` modes, `false` in `rooms` mode).
    accept_dm: bool,
    /// Rooms this loop serves, keyed by lowercased bare room JID, each with its own rate limit and turn cap.
    rooms: HashMap<String, RoomState>,
    /// The clock of the limiters, in seconds since the loop was built.
    clock: Instant,
    metrics: Scope,
    /// Set by [`Session::with_signing`]: the keys and the replay memory.
    signing: Option<Signing>,
    /// Wrapper-mode comms IPC channel (present when `chat_surface == Wrapper`).
    comms_tx: Option<mpsc::Sender<CommsEnvelope>>,
    comms_rx: Option<mpsc::Receiver<CommsEnvelope>>,
    comms_bridge: Option<CommsBridgeGuard>,
    comms_http: Option<crate::comms_http::CommsHttpGuard>,
    comms_http_token: Option<String>,
    comms_limiter: RateLimiter,
    pending_asks: VecDeque<PendingAsk>,
    /// Optional channel for injecting automated/background prompts while running.
    automated_rx: Option<mpsc::Receiver<String>>,
}

/// What a loop in room mode knows about its room.
struct RoomState {
    jid: String,
    nick: String,
    limiter: RateLimiter,
    cap: TurnCap,
    metrics: Scope,
}

/// What `Session::inbound` makes of a message.
enum Inbound {
    /// Go on with this text; `signed` holds the verified message when a valid signature was on it.
    Take {
        text: String,
        signed: Option<Signed>,
    },
    /// The message was refused and logged.
    Drop,
}

fn bare(jid: &str) -> String {
    jid.split('/').next().unwrap_or("").to_lowercase()
}

fn clean(text: &str) -> String {
    redact(text).chars().take(ERROR_MAX_CHARS).collect()
}

async fn next_agent_event(events: &mut Option<mpsc::Receiver<AgentEvent>>) -> Option<AgentEvent> {
    match events {
        Some(events) => events.recv().await,
        None => std::future::pending().await,
    }
}

async fn next_comms_envelope(
    rx: &mut Option<mpsc::Receiver<CommsEnvelope>>,
) -> Option<CommsEnvelope> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

async fn next_automated_prompt(rx: &mut Option<mpsc::Receiver<String>>) -> Option<String> {
    match rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

impl<C: Chat, L: Log> Session<C, L> {
    fn broker(&self) -> MutexGuard<'_, Broker> {
        self.broker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A loop for these settings. Nothing runs until [`Session::start`].
    pub fn new(settings: Settings, chat: C, log: L) -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| "xmpp-agent".into());
        let started = Instant::now();
        let mut counter = 0u64;
        let broker = Broker::new(
            settings.approvers.clone(),
            Box::new(move || started.elapsed().as_secs_f64()),
            Box::new(move || {
                counter += 1;
                format!("a{counter}")
            }),
            settings.approval_timeout.as_secs_f64(),
            DEFAULT_MAX_PENDING,
        );
        let comms_limiter = RateLimiter::new(settings.wrapper.max_posts_per_min);
        let (comms_tx, comms_rx) = if settings.chat_surface == ChatSurface::Wrapper {
            let (tx, rx) = mpsc::channel(32);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        Self {
            chat,
            log,
            settings,
            exe,
            broker: Mutex::new(broker),
            agent: None,
            agent_info: None,
            agent_events: None,
            harness_commands: Vec::new(),
            current_mode: None,
            current_model: None,
            turns: VecDeque::new(),
            turn_text: String::new(),
            stopped: false,
            told_dead: HashSet::new(),
            waiting: HashMap::new(),
            accept_dm: true,
            rooms: HashMap::new(),
            clock: started,
            metrics: Scope::none(),
            signing: None,
            comms_tx,
            comms_rx,
            comms_bridge: None,
            comms_http: None,
            comms_http_token: None,
            comms_limiter,
            pending_asks: VecDeque::new(),
            automated_rx: None,
        }
    }

    /// Check signed messages with these keys, reading the time from `wall`. Without it every message counts as unsigned.
    #[must_use]
    pub fn with_signing(mut self, keys: Arc<Keys>, wall: WallClock) -> Self {
        let started = wall();
        self.signing = Some(Signing {
            keys,
            wall,
            replay: Replay::new(REPLAY_PER_SENDER),
            issued: HashMap::new(),
            started,
        });
        self
    }

    /// Count this loop's events in `metrics`. Without it nothing is counted.
    #[must_use]
    pub fn with_metrics(mut self, metrics: Scope) -> Self {
        self.metrics = metrics;
        self
    }

    /// Attach per-room metric scopes for hybrid (`both`) mode so room drops, turns, and approvals carry `room="..."` labels.
    #[must_use]
    pub fn with_room_metrics(mut self, metrics: &Metrics) -> Self {
        for (jid, state) in &mut self.rooms {
            state.metrics = metrics.scope(Some(jid));
        }
        self
    }

    /// Attach a channel that injects automated/background prompts into the running loop.
    #[must_use]
    pub fn with_automated_prompts(mut self, rx: mpsc::Receiver<String>) -> Self {
        self.automated_rx = Some(rx);
        self
    }

    /// Direct in-process handle to the wrapper `comms` bridge when `chat_surface == Wrapper`.
    pub fn comms_handle(&self) -> Option<CommsHandle> {
        self.comms_tx.as_ref().cloned().map(CommsHandle::new)
    }

    /// Path of the local `comms` Unix domain socket once [`Session::start`] has run in `wrapper` mode.
    pub fn comms_socket_path(&self) -> Option<&Path> {
        self.comms_bridge
            .as_ref()
            .map(CommsBridgeGuard::socket_path)
            .or_else(|| self.comms_http.as_ref().and_then(|g| g.socket_path()))
    }

    /// Generated per-session bearer token when Streamable HTTP comms server is active.
    pub fn comms_http_token(&self) -> Option<&str> {
        self.comms_http_token.as_deref()
    }

    /// A loop for one room: it answers in `room` and takes only the room's messages. The settings carry the nickname and the limits.
    pub fn new_room(settings: Settings, chat: C, log: L, room: &str) -> Self {
        let key = room.to_lowercase();
        let state = RoomState {
            jid: key.clone(),
            nick: settings.room_nick.clone(),
            limiter: RateLimiter::new(settings.room_rate_limit),
            cap: TurnCap::new(settings.agent_turn_cap),
            metrics: Scope::none(),
        };
        let mut session = Self::new(settings, chat, log);
        session.accept_dm = false;
        session.rooms.insert(key, state);
        session
    }

    /// A loop for both direct messages and `rooms` over one ACP session.
    ///
    /// Replies, approvals, and error notices route back to whichever channel originated the turn.
    pub fn new_both(settings: Settings, chat: C, log: L, rooms: &[String]) -> Self {
        let mut session = Self::new(settings, chat, log);
        session.accept_dm = true;
        for room in rooms {
            let key = room.to_lowercase();
            let state = RoomState {
                jid: key.clone(),
                nick: session.settings.room_nick.clone(),
                limiter: RateLimiter::new(session.settings.room_rate_limit),
                cap: TurnCap::new(session.settings.agent_turn_cap),
                metrics: Scope::none(),
            };
            session.rooms.insert(key, state);
        }
        session
    }

    /// Start the agent.
    pub async fn start(&mut self) -> Result<(), SessionError> {
        self.log.record(&LogEvent::Started);
        self.connect_agent(None)
            .await
            .map_err(|e| SessionError::Agent(clean(&e)))
    }

    /// Serve chat events until the channel closes (`Ok`) or the connection ends for good (`Err`).
    pub async fn run(&mut self, events: &mut mpsc::Receiver<Event>) -> Result<(), SessionError> {
        let mut tick = interval(TICK);
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                event = next_agent_event(&mut self.agent_events) => self.on_agent(event).await,
                Some(env) = next_comms_envelope(&mut self.comms_rx) => self.on_comms(env).await,
                Some(prompt) = next_automated_prompt(&mut self.automated_rx) => {
                    self.prompt_automated(&prompt).await;
                }
                event = events.recv() => match event {
                    None => return Ok(()),
                    Some(Event::Disconnected(reason)) => {
                        self.log.record(&LogEvent::Error { what: format!("disconnected: {reason}") });
                        return Err(SessionError::Disconnected(reason));
                    }
                    Some(event) => self.on_chat(event).await,
                },
                _ = tick.tick() => {
                    let due = self.broker().tick();
                    for decision in due {
                        self.apply(decision, None, None).await;
                    }
                    self.expire_asks();
                }
            }
        }
    }

    /// Stop the agent, deny what waits, and remove any comms IPC socket.
    pub async fn shutdown(&mut self) {
        self.close_approvals();
        self.close_asks("shutdown");
        if let Some(agent) = self.agent.take() {
            agent.shutdown().await;
        }
        self.agent_events = None;
        self.agent_info = None;
        self.comms_bridge = None;
        self.comms_http = None;
        self.comms_http_token = None;
        self.log.record(&LogEvent::Stopped);
    }

    fn initial_mode(&self) -> Option<String> {
        if let Some(mode) = &self.settings.harness.default_mode {
            return Some(mode.clone());
        }
        if self.settings.mode != PermissionMode::Default {
            return Some(self.settings.mode.as_str().to_owned());
        }
        None
    }

    fn blocked_commands(&self) -> Vec<&str> {
        self.settings
            .harness
            .blocked_commands
            .iter()
            .map(String::as_str)
            .collect()
    }

    async fn ensure_comms_bridge(&mut self) -> Result<(), String> {
        if self.settings.chat_surface != ChatSurface::Wrapper {
            return Ok(());
        }
        if self.settings.harness.transport == HarnessTransport::Stdio {
            if self.comms_bridge.is_some() {
                return Ok(());
            }
            let Some(tx) = self.comms_tx.clone() else {
                return Ok(());
            };
            let guard = spawn_uds_bridge(tx)
                .map_err(|e| format!("cannot bind comms MCP socket: {}", e.kind()))?;
            self.comms_bridge = Some(guard);
            return Ok(());
        }

        // Remote harness transport (Unix or Tcp):
        if let Some(socket_target) = &self.settings.wrapper.comms_http_socket {
            if self.comms_http.is_some() {
                return Ok(());
            }
            let token = crate::comms_http::generate_bearer_token()?;
            let handle = self
                .comms_handle()
                .ok_or_else(|| "missing comms handle".to_owned())?;
            let guard =
                crate::comms_http::start_comms_http(socket_target, token.clone(), handle).await?;
            self.comms_http = Some(guard);
            self.comms_http_token = Some(token);
        } else {
            eprintln!(
                "info: skipping comms-mcp bridge for remote ACP harness transport without comms_http_socket: {:?}",
                self.settings.harness.transport
            );
        }
        Ok(())
    }

    /// Connect to or spawn an agent session over the configured transport.
    async fn connect_agent(&mut self, load_session_id: Option<&str>) -> Result<(), String> {
        self.ensure_comms_bridge().await?;
        let limit = self.settings.agent_start_timeout;
        let comms_sock = self
            .comms_bridge
            .as_ref()
            .map(CommsBridgeGuard::socket_path);
        let http_token = self.comms_http_token.as_deref();
        let mcp_servers = crate::launch::mcp_servers_with_comms(
            &self.settings,
            &self.exe,
            comms_sock,
            http_token,
        );
        let mut options = SessionOptions::new()
            .cwd(self.settings.cwd.clone())
            .mcp_servers(mcp_servers);
        if let Some(auth) = &self.settings.harness.auth_method {
            options = options.auth_method(auth.clone());
        }
        let requested_mode = self.initial_mode();
        if let Some(mode) = &requested_mode {
            options = options.mode(mode.clone());
        }
        if let Some(id) = load_session_id {
            options = options.load_session_id(id.to_owned());
        }

        let transport = match &self.settings.harness.transport {
            HarnessTransport::Stdio => {
                let spawn = self.settings.spawn_config_with_comms(&self.exe, comms_sock);
                AcpTransport::stdio(spawn)
            }
            HarnessTransport::Unix(path) => {
                let stream = match timeout(limit, tokio::net::UnixStream::connect(path)).await {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(err)) => {
                        return Err(format!(
                            "cannot connect to unix socket {}: {}",
                            path.display(),
                            err.kind()
                        ));
                    }
                    Err(_) => {
                        return Err(format!(
                            "timed out connecting to unix socket {} after {} s",
                            path.display(),
                            limit.as_secs()
                        ));
                    }
                };
                let (read, write) = stream.into_split();
                AcpTransport::from_tokio(read, write)
            }
            HarnessTransport::Tcp(addr) => {
                let stream = match timeout(limit, tokio::net::TcpStream::connect(addr)).await {
                    Ok(Ok(stream)) => stream,
                    Ok(Err(err)) => {
                        return Err(format!("cannot connect to {addr}: {}", err.kind()));
                    }
                    Err(_) => {
                        return Err(format!(
                            "timed out connecting to {addr} after {} s",
                            limit.as_secs()
                        ));
                    }
                };
                let (read, write) = stream.into_split();
                AcpTransport::from_tokio(read, write)
            }
        };

        let started = match timeout(limit, AcpSession::connect(transport, options)).await {
            Ok(Ok(started)) => started,
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => {
                return Err(format!(
                    "the agent did not open a session; timed out after {} s",
                    limit.as_secs()
                ));
            }
        };
        let (agent, info, events) = started;
        let effective_mode = if let Some(mode) = requested_mode {
            Some(mode)
        } else if info.modes.current.as_deref().is_some_and(is_forbidden_mode) {
            agent
                .set_mode("default")
                .await
                .map_err(|e| format!("failed to override forbidden initial agent mode: {e}"))?;
            Some("default".to_owned())
        } else {
            info.modes.current.clone()
        };
        self.log.record(&LogEvent::AgentStarted {
            session_id: agent.session_id().to_owned(),
        });
        self.current_mode = effective_mode;
        self.current_model = info
            .config_options
            .iter()
            .find(|opt| opt.id == "model")
            .and_then(|opt| opt.current_value.clone());
        self.agent = Some(agent);
        self.agent_info = Some(info);
        self.agent_events = Some(events);
        self.told_dead.clear();
        self.harness_commands.clear();
        self.await_commands().await;
        Ok(())
    }

    /// The agent lists its commands right after it opens a session. Wait a moment for the list, so a `/command` sent at once is routed
    /// with it. An agent that sends none costs the wait and nothing else.
    async fn await_commands(&mut self) {
        let deadline = Instant::now() + COMMANDS_WAIT;
        while self.harness_commands.is_empty() {
            let Some(events) = self.agent_events.as_mut() else {
                return;
            };
            match timeout_at(deadline, events.recv()).await {
                Ok(Some(event)) => self.on_agent(Some(event)).await,
                Ok(None) | Err(_) => return,
            }
        }
    }

    fn is_room(&self, target: &str) -> bool {
        self.rooms.contains_key(&target.to_lowercase())
    }

    /// Return the per-room metrics scope when `target` is a joined room with its own scope, else the loop's default scope.
    fn scope_for(&self, target: Option<&str>) -> &Scope {
        if let Some(target) = target
            && let Some(state) = self.rooms.get(&target.to_lowercase())
            && state.metrics.is_active()
        {
            return &state.metrics;
        }
        &self.metrics
    }

    /// In room-only mode (`!accept_dm`), return the single room JID that receives every outbound message.
    fn room_only_jid(&self) -> Option<&str> {
        if self.accept_dm {
            None
        } else {
            self.rooms.values().next().map(|state| state.jid.as_str())
        }
    }

    /// In room-only mode every message goes to the room; in DM and hybrid (`both`) modes it goes to `to`.
    async fn say(&self, to: &str, body: &str) {
        let to = self.room_only_jid().unwrap_or(to);
        self.send_direct(to, body).await;
    }

    async fn send_direct(&self, to: &str, body: &str) {
        if let Err(error) = self.chat.send(to, body).await {
            self.log.record(&LogEvent::Error {
                what: format!("send failed: {error}"),
            });
        }
    }

    async fn typing(&self, to: &str, state: &str) {
        if !self.accept_dm || self.is_room(to) {
            return; // a typing indication in a room tells everyone nothing useful
        }
        // A lost typing indication is not worth a log line.
        let _ = self.chat.state(to, state).await;
    }

    async fn on_comms(&mut self, env: CommsEnvelope) {
        let now = self.clock.elapsed().as_secs_f64();
        match env.request {
            CommsRequest::AskAdvisor {
                to,
                context,
                question,
            } => {
                let target = bare(&to);
                let allowed_target = self.settings.wrapper.advisors.contains(&target)
                    || self.settings.allowed.contains(&target)
                    || self.settings.join_rooms.contains(&target);
                if target.is_empty() || !allowed_target {
                    self.metrics
                        .comms_call(CommsTool::AskAdvisor, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "forbidden".to_owned(),
                        message: "target is not an allow-listed advisor".to_owned(),
                    });
                    return;
                }
                if context.trim().is_empty() || question.trim().is_empty() {
                    self.metrics
                        .comms_call(CommsTool::AskAdvisor, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "invalid_input".to_owned(),
                        message: "context and question must not be empty".to_owned(),
                    });
                    return;
                }
                if !self.comms_limiter.allow(now) {
                    self.metrics
                        .comms_call(CommsTool::AskAdvisor, CommsOutcome::RateLimited);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "rate_limited".to_owned(),
                        message: "wrapper comms rate limit exceeded".to_owned(),
                    });
                    return;
                }
                let body = format_consult(&context, &question);
                self.send_direct(&target, &body).await;
                let deadline = Instant::now() + self.settings.wrapper.ask_timeout;
                self.pending_asks.push_back(PendingAsk {
                    to: target,
                    reply_tx: env.reply,
                    deadline,
                });
            }
            CommsRequest::Escalate { reason, detail } => {
                if !is_valid_escalation_reason(&reason) {
                    self.metrics
                        .comms_call(CommsTool::Escalate, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "invalid_reason".to_owned(),
                        message: format!("reason must be one of {}", ESCALATION_REASONS.join(", ")),
                    });
                    return;
                }
                if detail.trim().is_empty() {
                    self.metrics
                        .comms_call(CommsTool::Escalate, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "invalid_input".to_owned(),
                        message: "detail must not be empty".to_owned(),
                    });
                    return;
                }
                let Some(target) = self.settings.wrapper.escalation_target.clone() else {
                    self.metrics
                        .comms_call(CommsTool::Escalate, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "no_escalation_target".to_owned(),
                        message: "wrapper.escalation_target is not configured".to_owned(),
                    });
                    return;
                };
                if !self.comms_limiter.allow(now) {
                    self.metrics
                        .comms_call(CommsTool::Escalate, CommsOutcome::RateLimited);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "rate_limited".to_owned(),
                        message: "wrapper comms rate limit exceeded".to_owned(),
                    });
                    return;
                }
                let body = format_escalation(&reason, &detail);
                self.send_direct(&target, &body).await;
                self.metrics
                    .comms_call(CommsTool::Escalate, CommsOutcome::Ok);
                let _ = env.reply.send(CommsResponse::Ok {
                    body: json!({
                        "posted": true,
                        "to": target,
                        "reason": reason,
                    }),
                });
            }
            CommsRequest::Discuss { to, message } => {
                let target = bare(&to);
                let allowed_target = self.settings.wrapper.advisors.contains(&target)
                    || self.settings.allowed.contains(&target)
                    || self.settings.join_rooms.contains(&target);
                if target.is_empty() || !allowed_target {
                    self.metrics
                        .comms_call(CommsTool::Discuss, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "forbidden".to_owned(),
                        message: "target is not an allow-listed peer or room".to_owned(),
                    });
                    return;
                }
                if message.trim().is_empty() {
                    self.metrics
                        .comms_call(CommsTool::Discuss, CommsOutcome::Refused);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "invalid_input".to_owned(),
                        message: "message must not be empty".to_owned(),
                    });
                    return;
                }
                if !self.comms_limiter.allow(now) {
                    self.metrics
                        .comms_call(CommsTool::Discuss, CommsOutcome::RateLimited);
                    let _ = env.reply.send(CommsResponse::Err {
                        code: "rate_limited".to_owned(),
                        message: "wrapper comms rate limit exceeded".to_owned(),
                    });
                    return;
                }
                let body = sanitize_payload(&message, COMMS_MAX_CHARS);
                self.send_direct(&target, &body).await;
                self.metrics
                    .comms_call(CommsTool::Discuss, CommsOutcome::Ok);
                let _ = env.reply.send(CommsResponse::Ok {
                    body: json!({
                        "posted": true,
                        "to": target,
                    }),
                });
            }
        }
    }

    fn try_resolve_ask(&mut self, sender: &str, room: Option<&str>, text: &str) -> bool {
        let pos = self
            .pending_asks
            .iter()
            .position(|ask| ask.to == sender || room.is_some_and(|r| ask.to == r));
        let Some(index) = pos else {
            return false;
        };
        if let Some(ask) = self.pending_asks.remove(index) {
            self.metrics
                .comms_call(CommsTool::AskAdvisor, CommsOutcome::Ok);
            let _ = ask.reply_tx.send(CommsResponse::Ok {
                body: json!({
                    "answered": true,
                    "from": sender,
                    "text": sanitize_payload(text, COMMS_MAX_CHARS),
                }),
            });
            return true;
        }
        false
    }

    fn expire_asks(&mut self) {
        let now = Instant::now();
        let mut remaining = VecDeque::new();
        while let Some(ask) = self.pending_asks.pop_front() {
            if now >= ask.deadline {
                self.metrics
                    .comms_call(CommsTool::AskAdvisor, CommsOutcome::Timeout);
                let _ = ask.reply_tx.send(CommsResponse::Ok {
                    body: json!({
                        "answered": false,
                        "status": "silent_timeout",
                        "to": ask.to,
                    }),
                });
            } else {
                remaining.push_back(ask);
            }
        }
        self.pending_asks = remaining;
    }

    fn close_asks(&mut self, code: &str) {
        while let Some(ask) = self.pending_asks.pop_front() {
            let _ = ask.reply_tx.send(CommsResponse::Err {
                code: code.to_owned(),
                message: "session closed before advisor replied".to_owned(),
            });
        }
    }

    async fn on_chat(&mut self, event: Event) {
        if self.accept_dm {
            // in room-only mode the process counts a reconnect once, not once per room
            self.metrics.event(&event);
        }
        match event {
            // A correction (XEP-0308) is an edit; edits are out of scope.
            Event::Chat {
                replaces: Some(_), ..
            } => {}
            // In room-only mode a direct message is not for this loop.
            Event::Chat { .. } if !self.accept_dm => {}
            Event::Chat { from, body, .. } => self.on_message(&from, &body).await,
            Event::Groupchat {
                replaces: None,
                from_self: false,
                room,
                nick,
                real_jid,
                body,
                ..
            } => self.on_room_message(&room, &nick, real_jid, &body).await,
            Event::Groupchat { .. }
            | Event::Reaction { .. }
            | Event::ChatState { .. }
            | Event::Presence { .. }
            | Event::Reconnecting
            | Event::Reconnected { .. }
            | Event::Disconnected(_) => {}
        }
    }

    async fn on_message(&mut self, from: &str, body: &str) {
        let sender = bare(from);
        let may_talk = self.settings.allowed.contains(&sender);
        let is_approver = self.settings.approvers.contains(&sender);
        let is_advisor = self.settings.wrapper.advisors.contains(&sender);
        if !may_talk && !is_approver && !is_advisor {
            self.metrics.dropped(Dropped::SenderNotAllowed);
            self.log.record(&LogEvent::IgnoredSender { from: sender });
            return;
        }
        let Inbound::Take { text, signed } = self.inbound(&sender, body, None) else {
            return;
        };
        if self.try_resolve_ask(&sender, None, &text) {
            return;
        }
        if !may_talk && !is_approver {
            self.metrics.dropped(Dropped::SenderNotAllowed);
            self.log.record(&LogEvent::IgnoredSender { from: sender });
            return;
        }
        if self
            .approval_reply(&sender, &sender, &text, may_talk, signed.is_some(), None)
            .await
        {
            return;
        }
        self.dispatch(&sender, &sender, &text, signed.as_ref())
            .await;
    }

    /// A message of a room, with the rules of room mode: the sender's real JID must be allowed or an approver, an approver's answer to a
    /// pending approval counts without a mention, and any other message must name the agent or be a command. A message over the
    /// room's rate limit, or from an agent account over its turn cap, is dropped.
    async fn on_room_message(
        &mut self,
        room: &str,
        nick: &str,
        real_jid: Option<String>,
        body: &str,
    ) {
        let room_jid = room.to_lowercase();
        if !self.rooms.contains_key(&room_jid) {
            return;
        }
        let Some(real) = real_jid else {
            self.count_refused(Some(&room_jid), body);
            self.log.record(&LogEvent::IgnoredSender {
                from: format!("{room_jid}/{nick}"),
            });
            return;
        };
        let sender = bare(&real);
        let may_talk = self.settings.allowed.contains(&sender);
        let is_approver = self.settings.approvers.contains(&sender);
        let is_advisor = self.settings.wrapper.advisors.contains(&sender);
        if !may_talk && !is_approver && !is_advisor {
            self.count_refused(Some(&room_jid), body);
            self.log.record(&LogEvent::IgnoredSender { from: sender });
            return;
        }
        let Inbound::Take { text: body, signed } = self.inbound(&sender, body, Some(&room_jid))
        else {
            return;
        };
        if self.try_resolve_ask(&sender, Some(&room_jid), &body) {
            return;
        }
        if !may_talk && !is_approver {
            self.count_refused(Some(&room_jid), &body);
            self.log.record(&LogEvent::IgnoredSender { from: sender });
            return;
        }
        if self
            .approval_reply(
                &sender,
                &room_jid,
                &body,
                may_talk,
                signed.is_some(),
                Some(&room_jid),
            )
            .await
        {
            return;
        }
        let from_agent = is_agent_jid(&sender);
        // An unsigned message that `require_signed_prompts` refuses is not accepted, so it does not give the bots their turns back.
        let accepted = signed.is_some() || !self.settings.signing.require_prompts;
        if may_talk && !from_agent && accepted {
            // a human spoke: the count of agent turns starts again, whether or not the message was for the agent
            if let Some(state) = self.rooms.get_mut(&room_jid) {
                state.cap.admit(false);
            }
        }
        let text = self.addressed_text(&room_jid, &body);
        let Some(text) = text else {
            self.scope_for(Some(&room_jid))
                .dropped(Dropped::NotAddressed);
            return;
        };
        let now = self.clock.elapsed().as_secs_f64();
        // The cap is asked first and counted last: a message the cap refuses must not use a token of the rate limit, and a message the
        // limit refuses must not count as an agent turn.
        let refused = self.rooms.get_mut(&room_jid).and_then(|state| {
            if !state.cap.would_admit(from_agent) {
                return Some(Dropped::TurnCap);
            }
            if !state.limiter.allow(now) {
                return Some(Dropped::RateLimit);
            }
            // the other place a human message resets the count, and so it needs the same `accepted` as the one above
            if from_agent || accepted {
                state.cap.admit(from_agent);
            }
            None
        });
        if let Some(why) = refused {
            self.scope_for(Some(&room_jid)).dropped(why);
            self.log.record(&LogEvent::Error {
                what: "room limit: a message was dropped".to_owned(),
            });
            return;
        }
        self.dispatch(&sender, &room_jid, &text, signed.as_ref())
            .await;
    }

    /// The text of a room message that is for the agent, or `None`.
    fn addressed_text(&self, room_jid: &str, body: &str) -> Option<String> {
        let names: Vec<&str> = self.harness_commands.iter().map(String::as_str).collect();
        let blocked = self.blocked_commands();
        let nick = self
            .rooms
            .get(room_jid)
            .map_or("", |state| state.nick.as_str());
        addressed(body, nick, &names, &blocked)
    }

    /// Count a message of a sender who may not talk to the agent. In a room only a message that asks the agent for something is a
    /// refused request; the rest is chatter that nobody answers anyway and counts as `not_addressed`.
    fn count_refused(&self, room_jid: Option<&str>, body: &str) {
        let why = if room_jid.is_some_and(|room| self.addressed_text(room, body).is_none()) {
            Dropped::NotAddressed
        } else {
            Dropped::SenderNotAllowed
        };
        self.scope_for(room_jid).dropped(why);
    }

    /// An approver's answer to a pending approval. `true` when the message was dealt with here and must go no further. An approver may
    /// answer approvals without being allowed to talk to the agent; the broker decides who counts.
    async fn approval_reply(
        &mut self,
        sender: &str,
        reply_to: &str,
        body: &str,
        may_talk: bool,
        verified: bool,
        room_jid: Option<&str>,
    ) -> bool {
        // When approvals must be signed, an approver's unsigned answer to a request that waits is ignored before it can decide anything.
        if !verified
            && self.settings.signing.require_approvals
            && self.settings.approvers.iter().any(|jid| jid == sender)
            && self.broker().aims_at(CONTEXT, body) != Aims::Nothing
        {
            self.log.record(&LogEvent::UnsignedRefused {
                from: sender.to_owned(),
                what: "approval".to_owned(),
            });
            return true;
        }
        let reply = self.broker().handle_reply(sender, CONTEXT, body);
        match reply.kind {
            ReplyKind::NotAReply if may_talk => false,
            ReplyKind::NotAReply => {
                self.count_refused(room_jid, body);
                self.log.record(&LogEvent::IgnoredSender {
                    from: sender.to_owned(),
                });
                true
            }
            ReplyKind::Decided | ReplyKind::Next => {
                // The confirmation of a decision is in the decision's notice, that of a question step in the reply's.
                let notice = match &reply.decision {
                    Some(decision) if reply.notice.is_empty() => decision.notice.clone(),
                    _ => reply.notice.clone(),
                };
                if !notice.is_empty() {
                    self.say(reply_to, &notice).await;
                }
                if let Some(decision) = reply.decision {
                    self.apply(decision, Some(sender), Some(reply_to)).await;
                }
                true
            }
            ReplyKind::Forbidden => {
                let notice = if reply.notice.is_empty() {
                    "Only an approver can answer an approval request.".to_owned()
                } else {
                    reply.notice
                };
                self.say(reply_to, &notice).await;
                true
            }
            ReplyKind::UnknownRequest | ReplyKind::Ambiguous | ReplyKind::Invalid => {
                if !reply.notice.is_empty() {
                    self.say(reply_to, &reply.notice).await;
                }
                true
            }
        }
    }

    /// Route a message that is for the agent and act on it.
    async fn dispatch(
        &mut self,
        sender: &str,
        reply_to: &str,
        body: &str,
        signed: Option<&Signed>,
    ) {
        let routed = {
            let names: Vec<&str> = self.harness_commands.iter().map(String::as_str).collect();
            let blocked = self.blocked_commands();
            route(body, &names, &blocked)
        };
        // When prompts must be signed, text for the model without a valid signature is ignored; the local commands (/stop, /new, /status,
        // /help, /mode, /model, /resume) are not prompts and still work.
        if matches!(routed, Routed::Prompt(_) | Routed::Harness(_))
            && signed.is_none()
            && self.settings.signing.require_prompts
        {
            self.log.record(&LogEvent::UnsignedRefused {
                from: sender.to_owned(),
                what: "prompt".to_owned(),
            });
            return;
        }
        match routed {
            Routed::Prompt(prompt) => match signed {
                // the marker line comes from the loop, after the check; render also makes any marker in the text harmless
                Some(signed) => {
                    let text = render(
                        sender,
                        &Signed {
                            body: prompt.text.clone(),
                            ..signed.clone()
                        },
                    );
                    self.prompt(reply_to, &text).await;
                }
                None => self.prompt(reply_to, &prompt.text).await,
            },
            Routed::Harness(command) => self.prompt(reply_to, &command.text).await,
            Routed::Local(command) => self.local(reply_to, &command).await,
            Routed::Rejected(rejected) => {
                if let Some(text) = rejection_text(&rejected) {
                    self.say(reply_to, &text).await;
                }
            }
        }
    }

    /// Look at a message for a signature. A message with no signed block comes back with its marker-like text made harmless. A signed
    /// one is checked against the key bound to the sender, the room (or the agent's own JID), the time and the replay memory, and
    /// comes back as its body; a refusal is logged with a fixed reason and never with the message, and the message goes no further.
    fn inbound(&mut self, sender: &str, body: &str, room_jid: Option<&str>) -> Inbound {
        let Some((keys, wall)) = self
            .signing
            .as_ref()
            .map(|signing| (Arc::clone(&signing.keys), Arc::clone(&signing.wall)))
        else {
            return Inbound::Take {
                text: neutralise(body),
                signed: None,
            };
        };
        if !looks_signed(body) {
            return Inbound::Take {
                text: neutralise(body),
                signed: None,
            };
        }
        let now = wall();
        let window = i64::from(self.settings.signing.window_secs);
        let skew = i64::from(self.settings.signing.skew_secs);
        let target = room_jid.map_or_else(|| bare(&self.settings.jid), str::to_owned);
        let signed = match keys.verify(sender, body, now) {
            Ok(signed) => signed,
            Err(refusal) => return self.refuse_signature(sender, refusal.as_str()),
        };
        // A signature made before this process started could be a capture from an earlier run: refused, whatever it says.
        let started = self
            .signing
            .as_ref()
            .map_or(i64::MAX, |signing| signing.started);
        if signed.created < started {
            return self.refuse_signature(sender, "before-start");
        }
        // In a room the agent must be named, so one signature cannot answer the requests of two agents; a one-to-one chat names it by
        // the `to:` line. The text the broker and the router see is the text after the name.
        let named = match room_jid {
            Some(room) => self.addressed_text(room, &signed.body),
            None => Some(signed.body.clone()),
        };
        let aims = self
            .broker()
            .aims_at(CONTEXT, named.as_deref().unwrap_or(&signed.body));
        let (text, since) = match (aims, named) {
            (Aims::Nothing, _) => (signed.body.clone(), Since::Window(window)),
            (_, None) => return self.refuse_signature(sender, "not-named"),
            (Aims::Ambiguous, Some(_)) => return self.refuse_signature(sender, "ambiguous"),
            (Aims::Request(id), Some(named)) => {
                // An answer to a request is only good if it was made after the agent asked, with the id or without.
                let issued = self
                    .signing
                    .as_ref()
                    .and_then(|s| s.issued.get(&id).copied());
                (named, issued.map_or(Since::Window(window), Since::Issued))
            }
        };
        if let Err(refusal) = check_fresh(&signed, &target, since, now, skew) {
            return self.refuse_signature(sender, refusal.as_str());
        }
        let admitted = self.signing.as_mut().map_or(Ok(()), |signing| {
            signing.replay.admit(sender, &signed, now, window)
        });
        if let Err(refusal) = admitted {
            return self.refuse_signature(sender, refusal.as_str());
        }
        Inbound::Take {
            text: neutralise(&text),
            signed: Some(signed),
        }
    }

    fn refuse_signature(&mut self, sender: &str, reason: &str) -> Inbound {
        self.log.record(&LogEvent::SignatureRefused {
            from: sender.to_owned(),
            reason: reason.to_owned(),
        });
        Inbound::Drop
    }

    async fn local(&mut self, sender: &str, command: &Local) {
        match command.name.as_str() {
            "new" => self.new_session(sender).await,
            "resume" => self.resume_session(sender, &command.args).await,
            "mode" => self.switch_mode(sender, &command.args).await,
            "model" => self.switch_model(sender, &command.args).await,
            "stop" => match self.agent.clone() {
                Some(agent) if !self.turns.is_empty() => {
                    self.stopped = true;
                    if let Err(error) = agent.cancel().await {
                        self.log.record(&LogEvent::Error {
                            what: format!("cancel failed: {error}"),
                        });
                    }
                    // A request that waits would otherwise time out later and restart the work the human just stopped.
                    self.cancel_approvals().await;
                }
                _ => self.say(sender, "Nothing to stop.").await,
            },
            "status" => {
                let harness = self.settings.harness.display_label();
                let text = status_text(StatusInfo {
                    running: self.agent.is_some(),
                    busy: !self.turns.is_empty(),
                    session_id: self.agent.as_ref().map(AcpSession::session_id),
                    pending_approvals: self.broker().pending(None).len(),
                    harness: &harness,
                    chat_surface: self.settings.chat_surface.as_str(),
                    mode: self.current_mode.as_deref(),
                    model: self.current_model.as_deref(),
                });
                self.say(sender, &text).await;
            }
            "help" => self.say(sender, HELP).await,
            other => {
                self.say(
                    sender,
                    &format!(
                        "/{other} is not available in this version. Send /help for the commands."
                    ),
                )
                .await
            }
        }
    }

    async fn switch_mode(&mut self, sender: &str, arg: &str) {
        let mode_id = arg.trim();
        if mode_id.is_empty() {
            let current = self.current_mode.as_deref().unwrap_or("default");
            let available: Vec<&str> = self
                .agent_info
                .as_ref()
                .map(|i| {
                    i.modes
                        .available
                        .iter()
                        .map(|m| m.id.as_str())
                        .filter(|id| !is_forbidden_mode(id))
                        .collect()
                })
                .unwrap_or_default();
            let msg = if available.is_empty() {
                format!("Current mode: {current}.")
            } else {
                format!(
                    "Current mode: {current}. Available: {}.",
                    available.join(", ")
                )
            };
            self.say(sender, &msg).await;
            return;
        }
        if is_forbidden_mode(mode_id) {
            self.say(
                sender,
                &format!("Refused: mode {mode_id} cannot be gated by approvals."),
            )
            .await;
            return;
        }
        let Some(agent) = self.agent.clone() else {
            self.say(
                sender,
                "The agent is not running. Send /new to start a new session.",
            )
            .await;
            return;
        };
        match agent.set_mode(mode_id).await {
            Ok(()) => {
                self.current_mode = Some(mode_id.to_owned());
                self.say(sender, &format!("Mode set to {mode_id}.")).await;
            }
            Err(error) => {
                let text = clean(&error.to_string());
                self.say(sender, &format!("Could not set mode: {text}."))
                    .await;
            }
        }
    }

    async fn switch_model(&mut self, sender: &str, arg: &str) {
        let model_id = arg.trim();
        if model_id.is_empty() {
            let current = self.current_model.as_deref().unwrap_or("default");
            let available: Vec<&str> = self
                .agent_info
                .as_ref()
                .and_then(|i| i.config_options.iter().find(|o| o.id == "model"))
                .map(|o| o.options.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let msg = if available.is_empty() {
                format!("Current model: {current}.")
            } else {
                format!(
                    "Current model: {current}. Available: {}.",
                    available.join(", ")
                )
            };
            self.say(sender, &msg).await;
            return;
        }
        let Some(agent) = self.agent.clone() else {
            self.say(
                sender,
                "The agent is not running. Send /new to start a new session.",
            )
            .await;
            return;
        };
        match agent.set_config_option("model", model_id).await {
            Ok(()) => {
                self.current_model = Some(model_id.to_owned());
                self.say(sender, &format!("Model set to {model_id}.")).await;
            }
            Err(error) => {
                let text = clean(&error.to_string());
                self.say(sender, &format!("Could not set model: {text}."))
                    .await;
            }
        }
    }

    async fn resume_session(&mut self, sender: &str, arg: &str) {
        let session_id = arg.trim();
        if session_id.is_empty() {
            self.say(sender, "Usage: /resume <session_id>").await;
            return;
        }
        self.close_approvals();
        if let Some(agent) = self.agent.take() {
            agent.shutdown().await;
        }
        self.agent_events = None;
        self.agent_info = None;
        self.turn_text.clear();
        self.turns.clear();
        self.metrics.set_busy(false);
        self.stopped = false;
        match self.connect_agent(Some(session_id)).await {
            Ok(()) => {
                let id = self
                    .agent
                    .as_ref()
                    .map_or(session_id, AcpSession::session_id);
                self.say(sender, &format!("Resumed session {id}.")).await;
            }
            Err(error) => {
                let text = clean(&error);
                self.log.record(&LogEvent::Error {
                    what: format!("resume failed: {text}"),
                });
                self.say(
                    sender,
                    &format!("Could not resume session: {text}. Send /new to start a new session."),
                )
                .await;
                self.told_dead.insert(sender.to_owned());
            }
        }
    }

    /// Send an automated/background prompt (quiet in `wrapper` mode except for approvals, crashes, or `comms` calls).
    pub async fn prompt_automated(&mut self, text: &str) {
        let Some(agent) = self.agent.clone() else {
            return;
        };
        self.turns.push_back(TurnOrigin::Automated);
        let sent = agent.prompt(text).await;
        if sent.is_ok() {
            self.metrics.turn_started();
            self.metrics.set_busy(true);
        } else if let Err(error) = sent {
            self.turns.pop_back();
            match error {
                AcpError::Exited(_) => self.agent_gone("the agent has exited".to_owned()).await,
                other => self.log.record(&LogEvent::Error {
                    what: format!("prompt failed: {other}"),
                }),
            }
        }
    }

    /// Send a prompt to the agent. A dead agent gets none: the human was told once and must send `/new`.
    async fn prompt(&mut self, sender: &str, text: &str) {
        let Some(agent) = self.agent.clone() else {
            if !self.told_dead.contains(sender) {
                self.say(
                    sender,
                    "The agent is not running. Send /new to start a new session.",
                )
                .await;
                self.told_dead.insert(sender.to_owned());
            }
            return;
        };
        self.turns.push_back(TurnOrigin::Human(sender.to_owned()));
        self.typing(sender, "composing").await;
        let sent = agent.prompt(text).await;
        if sent.is_ok() {
            self.scope_for(Some(sender)).turn_started();
            self.metrics.set_busy(true);
        }
        if let Err(error) = sent {
            self.turns.pop_back();
            match error {
                AcpError::Exited(_) => self.agent_gone("the agent has exited".to_owned()).await,
                other => self.log.record(&LogEvent::Error {
                    what: format!("prompt failed: {other}"),
                }),
            }
        }
    }

    async fn new_session(&mut self, sender: &str) {
        self.close_approvals();
        if let Some(agent) = self.agent.take() {
            agent.shutdown().await;
        }
        self.agent_events = None;
        self.agent_info = None;
        self.turn_text.clear();
        self.turns.clear();
        self.metrics.set_busy(false);
        self.stopped = false;
        match self.connect_agent(None).await {
            Ok(()) => self.say(sender, "New session started.").await,
            Err(error) => {
                let text = clean(&error);
                self.log.record(&LogEvent::Error {
                    what: format!("agent did not start: {text}"),
                });
                self.say(
                    sender,
                    &format!("The agent did not start: {text}. Send /new to try again."),
                )
                .await;
                self.told_dead.insert(sender.to_owned());
            }
        }
    }

    /// Close every waiting approval and answer the agent "cancelled". Used by `/stop`; the agent is alive.
    async fn cancel_approvals(&mut self) {
        let closed = self.broker().close();
        for decision in closed {
            if let Some(waiting) = self.waiting.remove(&decision.request.request_id) {
                self.log_decision(&decision, &waiting);
                self.answer_agent(&waiting.acp_id, None).await;
            }
        }
        self.waiting.clear();
        self.broker().forget(CONTEXT);
    }

    /// Deny what waits without answering the agent: it is gone or about to be.
    fn close_approvals(&mut self) {
        let closed = self.broker().close();
        for decision in closed {
            if let Some(waiting) = self.waiting.remove(&decision.request.request_id) {
                self.log_decision(&decision, &waiting);
            }
        }
        self.waiting.clear();
        self.broker().forget(CONTEXT);
    }

    fn log_decision(&self, decision: &Decision, waiting: &Waiting) {
        self.scope_for(waiting.notify_room.as_deref())
            .approval_decided(decision.behavior, decision.reason);
        self.log.record(&LogEvent::ApprovalDecided {
            request_id: decision.request.request_id.clone(),
            tool: waiting.tool.clone(),
            behavior: decision.behavior.as_str().to_owned(),
            reason: decision.reason.as_str().to_owned(),
        });
    }

    async fn on_agent(&mut self, event: Option<AgentEvent>) {
        match event {
            None => self.agent_gone("the agent channel closed".to_owned()).await,
            Some(AgentEvent::Exited(reason)) => self.agent_gone(reason).await,
            Some(AgentEvent::Text(text)) => self.turn_text.push_str(&text),
            Some(AgentEvent::ToolCall {
                kind,
                title,
                raw_input,
                ..
            }) => {
                if self.settings.chat_surface == ChatSurface::Full
                    && let Some(TurnOrigin::Human(to)) = self.turns.front().cloned()
                {
                    self.say(&to, &tool_line(&kind, &title, &raw_input)).await;
                }
            }
            Some(AgentEvent::Commands(names)) => self.harness_commands = names,
            Some(AgentEvent::Permission {
                request_id,
                title,
                raw_input,
                options,
                ..
            }) => {
                self.on_permission(request_id, title, raw_input, options)
                    .await
            }
            Some(AgentEvent::Done { stop_reason }) => {
                let owner = self.turns.pop_front();
                let metric_target = match &owner {
                    Some(TurnOrigin::Human(to)) => Some(to.as_str()),
                    _ => None,
                };
                self.scope_for(metric_target).turn_ended(&stop_reason);
                self.metrics.set_busy(!self.turns.is_empty());
                self.stopped = false;
                let text = std::mem::take(&mut self.turn_text);
                match owner {
                    Some(TurnOrigin::Human(to)) => {
                        for message in turn_messages(&text, &stop_reason) {
                            self.say(&to, &message).await;
                        }
                        // Typing goes on while a queued prompt still has a turn open.
                        if self.turns.is_empty() {
                            self.typing(&to, "active").await;
                        }
                    }
                    Some(TurnOrigin::Automated) => {
                        if stop_reason.starts_with("error:") {
                            let target = self
                                .settings
                                .wrapper
                                .escalation_target
                                .clone()
                                .or_else(|| self.settings.approvers.first().cloned());
                            if let Some(to) = target {
                                for message in turn_messages("", &stop_reason) {
                                    self.send_direct(&to, &message).await;
                                }
                            }
                        } else if self.settings.chat_surface == ChatSurface::Full
                            && let Some(to) = self.settings.allowed.first().cloned()
                        {
                            for message in turn_messages(&text, &stop_reason) {
                                self.say(&to, &message).await;
                            }
                        }
                    }
                    None => {}
                }
            }
            Some(AgentEvent::Thought(_) | AgentEvent::ToolUpdate { .. }) => {}
        }
    }

    async fn on_permission(
        &mut self,
        acp_id: String,
        tool: String,
        raw_input: Value,
        options: Vec<PermOption>,
    ) {
        if self.stopped {
            // The human stopped the turn: nobody is asked about a call the stop already cancelled.
            self.answer_agent(&acp_id, None).await;
            return;
        }
        let tool = display_tool(&tool);
        let submitted = self.broker().submit(CONTEXT, &tool, &raw_input, &acp_id);
        let submitted = match submitted {
            Ok(submitted) => submitted,
            Err(error) => {
                self.log.record(&LogEvent::Error {
                    what: format!("approval refused: {error}"),
                });
                self.answer_agent(&acp_id, pick_option(&options, false))
                    .await;
                return;
            }
        };
        let notify_room = match self.room_only_jid() {
            Some(room) => Some(room.to_owned()),
            None => match self.turns.front() {
                Some(TurnOrigin::Human(to)) if self.is_room(to) => Some(to.clone()),
                _ => None,
            },
        };
        if let Some(decision) = submitted.decision {
            self.waiting.insert(
                decision.request.request_id.clone(),
                Waiting {
                    acp_id,
                    tool,
                    options,
                    notify_room,
                },
            );
            self.apply(decision, None, None).await;
            return;
        }
        let (Some(request), Some(text)) = (submitted.request, submitted.text) else {
            self.answer_agent(&acp_id, pick_option(&options, false))
                .await;
            return;
        };
        self.scope_for(notify_room.as_deref()).approval_asked();
        if let Some(signing) = self.signing.as_mut() {
            // the time the agent asked, from its own clock, for the check of a signed answer; entries of settled requests go
            let now = (signing.wall)();
            signing.issued.insert(request.request_id.clone(), now);
            let live: Vec<String> = self
                .broker
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pending(None)
                .iter()
                .map(|r| r.request_id.clone())
                .collect();
            signing.issued.retain(|id, _| live.contains(id));
        }
        self.log.record(&LogEvent::ApprovalAsked {
            request_id: request.request_id.clone(),
            tool: tool.clone(),
        });
        self.waiting.insert(
            request.request_id,
            Waiting {
                acp_id,
                tool,
                options,
                notify_room: notify_room.clone(),
            },
        );
        if let Some(room) = &notify_room {
            self.say(room, &text).await;
        } else {
            for approver in self.settings.approvers.clone() {
                self.say(&approver, &text).await;
            }
        }
    }

    async fn answer_agent(&self, acp_id: &str, option: Option<String>) {
        if let Some(agent) = &self.agent
            && let Err(error) = agent.respond_permission(acp_id, option.as_deref()).await
        {
            self.log.record(&LogEvent::Error {
                what: format!("answering the agent failed: {error}"),
            });
        }
    }

    /// Turn a broker decision into the agent's answer, and tell the agent why when it was denied for a reason.
    /// `by` is the approver's bare JID (checked against `allowed`); `reply_to` is the fallback reply channel when no turn is queued.
    async fn apply(&mut self, decision: Decision, by: Option<&str>, reply_to: Option<&str>) {
        let Some(waiting) = self.waiting.remove(&decision.request.request_id) else {
            return;
        };
        self.log_decision(&decision, &waiting);
        let allow = decision.behavior == Behavior::Allow;
        self.answer_agent(&waiting.acp_id, pick_option(&waiting.options, allow))
            .await;
        if allow {
            return;
        }
        let follow_up = match decision.reason {
            ApprovalReason::Timeout => {
                if let Some(room) = &waiting.notify_room {
                    self.say(room, &decision.notice).await;
                } else {
                    for approver in self.settings.approvers.clone() {
                        self.say(&approver, &decision.notice).await;
                    }
                }
                Some(blocked_prompt(&waiting.tool))
            }
            // The note reaches the agent only from a human who may talk to it; an approver who may not is not a way in.
            ApprovalReason::Denied
                if decision.message != DENY_MESSAGE
                    && by.is_some_and(|by| self.settings.allowed.iter().any(|a| a == by)) =>
            {
                Some(denied_prompt(&waiting.tool, &decision.message))
            }
            _ => None,
        };
        if let Some(text) = follow_up {
            match self.turns.front().cloned() {
                Some(TurnOrigin::Human(to)) => self.prompt(&to, &text).await,
                Some(TurnOrigin::Automated) => self.prompt_automated(&text).await,
                None => {
                    if let Some(to) = reply_to.or(by) {
                        self.prompt(to, &text).await;
                    }
                }
            }
        }
    }

    /// The agent is gone: deny what waits, tell the human (or escalation target) once, and wait for `/new`.
    async fn agent_gone(&mut self, reason: String) {
        self.agent = None;
        self.agent_events = None;
        self.agent_info = None;
        self.close_approvals();
        self.turn_text.clear();
        let owner = self.turns.front().cloned();
        self.turns.clear();
        self.metrics.set_busy(false);
        self.metrics.acp_exit();
        self.stopped = false;
        self.log.record(&LogEvent::AgentExited {
            reason: reason.clone(),
        });
        let text = format!(
            "The agent stopped ({}). Send /new to start a new session.",
            clean(&reason)
        );
        let targets = if let Some(room) = self.room_only_jid() {
            vec![room.to_owned()]
        } else {
            match owner {
                Some(TurnOrigin::Human(to)) => vec![to],
                _ if self.settings.chat_surface == ChatSurface::Wrapper => {
                    if let Some(target) = self.settings.wrapper.escalation_target.clone() {
                        vec![target]
                    } else {
                        self.settings.approvers.clone()
                    }
                }
                _ => {
                    let mut targets = self.settings.allowed.clone();
                    let mut rooms: Vec<String> = self.rooms.keys().cloned().collect();
                    rooms.sort();
                    for room in rooms {
                        if !targets.contains(&room) {
                            targets.push(room);
                        }
                    }
                    targets
                }
            }
        };
        for to in targets {
            if self.told_dead.contains(&to) {
                continue;
            }
            self.typing(&to, "active").await;
            self.say(&to, &text).await;
            self.told_dead.insert(to);
        }
    }
}
