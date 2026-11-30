//! The session loop: one human conversation with one agent, in direct messages.
//!
//! One task owns all the state and reacts to three sources, agent events first: the agent's events, the chat's events and a timer
//! for approval timeouts. The loop fails closed: an unknown sender is ignored, an approval that nobody answers is denied, and a dead
//! agent gets no more prompts until `/new`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout, timeout_at};
use xmpp_agent_acp::{AcpSession, AgentEvent, Error as AcpError, PermOption, SpawnConfig};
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
use crate::config::Settings;
use crate::format::{
    HELP, blocked_prompt, denied_prompt, display_tool, honest_approval_text, pick_option,
    rejection_text, status_text, tool_line, turn_messages,
};
use crate::log::{ERROR_MAX_CHARS, Log, LogEvent};
use crate::metrics::{Dropped, Scope};
use crate::rooms::{RateLimiter, TurnCap, addressed, is_agent_jid};

/// The approvals context: there is one conversation, so one context.
const CONTEXT: &str = "dm";

/// The longest [`Session::start`] and `/new` wait for the agent's command list.
const COMMANDS_WAIT: Duration = Duration::from_secs(1);

/// How often the loop looks for approvals that ran out of time.
const TICK: Duration = Duration::from_millis(250);

/// Commands the agent lists but that only work in a terminal (docs/experiments.md E6).
const TERMINAL_COMMANDS: [&str; 4] = ["doctor", "color", "focus", "reload-plugins"];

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
    acp_id: u64,
    tool: String,
    options: Vec<PermOption>,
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
    spawn: SpawnConfig,
    /// Behind a mutex only so the loop is `Send`; it is never locked across an await.
    broker: Mutex<Broker>,
    agent: Option<AcpSession>,
    agent_events: Option<mpsc::Receiver<AgentEvent>>,
    harness_commands: Vec<String>,
    /// Bare JIDs of the humans whose prompts have a turn that has not ended, oldest first. The agent works one turn at a time, so
    /// the front owns the output now.
    turns: VecDeque<String>,
    turn_text: String,
    /// `/stop` was sent and the turn has not ended: a permission request that comes now is answered "cancelled".
    stopped: bool,
    /// Humans who were told the agent is gone; cleared by `/new`.
    told_dead: HashSet<String>,
    waiting: HashMap<String, Waiting>,
    /// Set in room mode: the room this loop serves and its limits.
    room: Option<RoomState>,
    /// The clock of the room limiter, in seconds since the loop was built.
    clock: Instant,
    metrics: Scope,
    /// Set by [`Session::with_signing`]: the keys and the replay memory.
    signing: Option<Signing>,
}

/// What a loop in room mode knows about its room.
struct RoomState {
    jid: String,
    nick: String,
    limiter: RateLimiter,
    cap: TurnCap,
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

impl<C: Chat, L: Log> Session<C, L> {
    fn broker(&self) -> MutexGuard<'_, Broker> {
        self.broker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A loop for these settings. Nothing runs until [`Session::start`].
    pub fn new(settings: Settings, chat: C, log: L) -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| "xmpp-agent".into());
        let spawn = settings.spawn_config(&exe);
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
        Self {
            chat,
            log,
            settings,
            spawn,
            broker: Mutex::new(broker),
            agent: None,
            agent_events: None,
            harness_commands: Vec::new(),
            turns: VecDeque::new(),
            turn_text: String::new(),
            stopped: false,
            told_dead: HashSet::new(),
            waiting: HashMap::new(),
            room: None,
            clock: started,
            metrics: Scope::none(),
            signing: None,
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

    /// A loop for one room: it answers in `room` and takes only the room's messages. The settings carry the nickname and the limits.
    pub fn new_room(settings: Settings, chat: C, log: L, room: &str) -> Self {
        let state = RoomState {
            jid: room.to_lowercase(),
            nick: settings.room_nick.clone(),
            limiter: RateLimiter::new(settings.room_rate_limit),
            cap: TurnCap::new(settings.agent_turn_cap),
        };
        let mut session = Self::new(settings, chat, log);
        session.room = Some(state);
        session
    }

    /// Start the agent.
    pub async fn start(&mut self) -> Result<(), SessionError> {
        self.log.record(&LogEvent::Started);
        self.spawn_agent()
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
                        self.apply(decision, None).await;
                    }
                }
            }
        }
    }

    /// Stop the agent and deny what waits.
    pub async fn shutdown(&mut self) {
        self.close_approvals();
        if let Some(agent) = self.agent.take() {
            agent.shutdown().await;
        }
        self.agent_events = None;
        self.log.record(&LogEvent::Stopped);
    }

    /// Start an agent session. An agent that hangs before it opens one must not freeze the loop, so the start has a time limit.
    async fn spawn_agent(&mut self) -> Result<(), String> {
        let limit = self.settings.agent_start_timeout;
        let started = match timeout(limit, AcpSession::spawn(self.spawn.clone())).await {
            Ok(Ok(started)) => started,
            Ok(Err(error)) => return Err(error.to_string()),
            Err(_) => {
                return Err(format!(
                    "the agent did not open a session; timed out after {} s",
                    limit.as_secs()
                ));
            }
        };
        let (agent, events) = started;
        self.log.record(&LogEvent::AgentStarted {
            session_id: agent.session_id().to_owned(),
        });
        self.agent = Some(agent);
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

    /// Everything goes to the room in room mode, whoever it is for.
    async fn say(&self, to: &str, body: &str) {
        let to = self.room.as_ref().map_or(to, |room| room.jid.as_str());
        if let Err(error) = self.chat.send(to, body).await {
            self.log.record(&LogEvent::Error {
                what: format!("send failed: {error}"),
            });
        }
    }

    async fn typing(&self, to: &str, state: &str) {
        if self.room.is_some() {
            return; // a typing indication in a room tells everyone nothing useful
        }
        // A lost typing indication is not worth a log line.
        let _ = self.chat.state(to, state).await;
    }

    async fn on_chat(&mut self, event: Event) {
        if self.room.is_none() {
            // in room mode the process counts a reconnect once, not once per room
            self.metrics.event(&event);
        }
        match event {
            // A correction (XEP-0308) is an edit; edits are out of scope.
            Event::Chat {
                replaces: Some(_), ..
            } => {}
            // In room mode a direct message is not for this loop, and in direct-message mode a room message is not.
            Event::Chat { .. } if self.room.is_some() => {}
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
        if !may_talk && !self.settings.approvers.contains(&sender) {
            self.metrics.dropped(Dropped::SenderNotAllowed);
            self.log.record(&LogEvent::IgnoredSender { from: sender });
            return;
        }
        let Inbound::Take { text, signed } = self.inbound(&sender, body) else {
            return;
        };
        if self
            .approval_reply(&sender, &text, may_talk, signed.is_some())
            .await
        {
            return;
        }
        self.dispatch(&sender, &text, signed.as_ref()).await;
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
        let Some(state) = self.room.as_ref() else {
            return;
        };
        if room != state.jid {
            return;
        }
        let Some(real) = real_jid else {
            self.count_refused(body);
            self.log.record(&LogEvent::IgnoredSender {
                from: format!("{room}/{nick}"),
            });
            return;
        };
        let sender = bare(&real);
        let may_talk = self.settings.allowed.contains(&sender);
        if !may_talk && !self.settings.approvers.contains(&sender) {
            self.count_refused(body);
            self.log.record(&LogEvent::IgnoredSender { from: sender });
            return;
        }
        let Inbound::Take { text: body, signed } = self.inbound(&sender, body) else {
            return;
        };
        if self
            .approval_reply(&sender, &body, may_talk, signed.is_some())
            .await
        {
            return;
        }
        let from_agent = is_agent_jid(&sender);
        // An unsigned message that `require_signed_prompts` refuses is not accepted, so it does not give the bots their turns back.
        let accepted = signed.is_some() || !self.settings.signing.require_prompts;
        if may_talk && !from_agent && accepted {
            // a human spoke: the count of agent turns starts again, whether or not the message was for the agent
            if let Some(state) = self.room.as_mut() {
                state.cap.admit(false);
            }
        }
        let text = self.addressed_text(&body);
        let Some(text) = text else {
            self.metrics.dropped(Dropped::NotAddressed);
            return;
        };
        let now = self.clock.elapsed().as_secs_f64();
        // The cap is asked first and counted last: a message the cap refuses must not use a token of the rate limit, and a message the
        // limit refuses must not count as an agent turn.
        let refused = self.room.as_mut().and_then(|state| {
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
            self.metrics.dropped(why);
            self.log.record(&LogEvent::Error {
                what: "room limit: a message was dropped".to_owned(),
            });
            return;
        }
        self.dispatch(&sender, &text, signed.as_ref()).await;
    }

    /// The text of a room message that is for the agent, or `None`.
    fn addressed_text(&self, body: &str) -> Option<String> {
        let names: Vec<&str> = self.harness_commands.iter().map(String::as_str).collect();
        let nick = self.room.as_ref().map_or("", |state| state.nick.as_str());
        addressed(body, nick, &names, &TERMINAL_COMMANDS)
    }

    /// Count a message of a sender who may not talk to the agent. In a room only a message that asks the agent for something is a
    /// refused request; the rest is chatter that nobody answers anyway and counts as `not_addressed`.
    fn count_refused(&self, body: &str) {
        let why = if self.room.is_some() && self.addressed_text(body).is_none() {
            Dropped::NotAddressed
        } else {
            Dropped::SenderNotAllowed
        };
        self.metrics.dropped(why);
    }

    /// An approver's answer to a pending approval. `true` when the message was dealt with here and must go no further. An approver may
    /// answer approvals without being allowed to talk to the agent; the broker decides who counts.
    async fn approval_reply(
        &mut self,
        sender: &str,
        body: &str,
        may_talk: bool,
        verified: bool,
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
                self.count_refused(body);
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
                    self.say(sender, &honest_approval_text(&notice)).await;
                }
                if let Some(decision) = reply.decision {
                    self.apply(decision, Some(sender)).await;
                }
                true
            }
            ReplyKind::Forbidden => {
                let notice = if reply.notice.is_empty() {
                    "Only an approver can answer an approval request.".to_owned()
                } else {
                    reply.notice
                };
                self.say(sender, &notice).await;
                true
            }
            ReplyKind::UnknownRequest | ReplyKind::Ambiguous | ReplyKind::Invalid => {
                if !reply.notice.is_empty() {
                    self.say(sender, &reply.notice).await;
                }
                true
            }
        }
    }

    /// Route a message that is for the agent and act on it.
    async fn dispatch(&mut self, sender: &str, body: &str, signed: Option<&Signed>) {
        let routed = {
            let names: Vec<&str> = self.harness_commands.iter().map(String::as_str).collect();
            route(body, &names, &TERMINAL_COMMANDS)
        };
        // When prompts must be signed, text for the model without a valid signature is ignored; the local commands (/stop, /new, /status,
        // /help) are not prompts and still work.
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
                    self.prompt(sender, &text).await;
                }
                None => self.prompt(sender, &prompt.text).await,
            },
            Routed::Harness(command) => self.prompt(sender, &command.text).await,
            Routed::Local(command) => self.local(sender, &command).await,
            Routed::Rejected(rejected) => {
                if let Some(text) = rejection_text(&rejected) {
                    self.say(sender, &text).await;
                }
            }
        }
    }

    /// Look at a message for a signature. A message with no signed block comes back with its marker-like text made harmless. A signed
    /// one is checked against the key bound to the sender, the room (or the agent's own JID), the time and the replay memory, and
    /// comes back as its body; a refusal is logged with a fixed reason and never with the message, and the message goes no further.
    fn inbound(&mut self, sender: &str, body: &str) -> Inbound {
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
        let target = self
            .room
            .as_ref()
            .map_or_else(|| bare(&self.settings.jid), |state| state.jid.clone());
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
        let named = if self.room.is_some() {
            self.addressed_text(&signed.body)
        } else {
            Some(signed.body.clone())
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
                let text = status_text(
                    self.agent.is_some(),
                    !self.turns.is_empty(),
                    self.agent.as_ref().map(AcpSession::session_id),
                    self.broker().pending(None).len(),
                );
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
        self.turns.push_back(sender.to_owned());
        self.typing(sender, "composing").await;
        let sent = agent.prompt(text).await;
        if sent.is_ok() {
            self.metrics.turn_started();
            self.metrics.set_busy(true);
        }
        if let Err(error) = sent {
            self.turns.pop_back();
            match error {
                AcpError::Exited => self.agent_gone("the agent has exited".to_owned()).await,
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
        self.turn_text.clear();
        self.turns.clear();
        self.metrics.set_busy(false);
        self.stopped = false;
        match self.spawn_agent().await {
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
                self.log_decision(&decision, &waiting.tool);
                self.answer_agent(waiting.acp_id, None).await;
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
                self.log_decision(&decision, &waiting.tool);
            }
        }
        self.waiting.clear();
        self.broker().forget(CONTEXT);
    }

    fn log_decision(&self, decision: &Decision, tool: &str) {
        self.metrics
            .approval_decided(decision.behavior, decision.reason);
        self.log.record(&LogEvent::ApprovalDecided {
            request_id: decision.request.request_id.clone(),
            tool: tool.to_owned(),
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
                title, raw_input, ..
            }) => {
                if let Some(to) = self.turns.front().cloned() {
                    self.say(&to, &tool_line(&title, &raw_input)).await;
                }
            }
            Some(AgentEvent::Commands(names)) => self.harness_commands = names,
            Some(AgentEvent::Permission {
                request_id,
                tool,
                options,
            }) => self.on_permission(request_id, tool, options).await,
            Some(AgentEvent::Done { stop_reason }) => {
                let owner = self.turns.pop_front();
                self.metrics.turn_ended(&stop_reason);
                self.metrics.set_busy(!self.turns.is_empty());
                self.stopped = false;
                let text = std::mem::take(&mut self.turn_text);
                if let Some(to) = owner {
                    for message in turn_messages(&text, &stop_reason) {
                        self.say(&to, &message).await;
                    }
                    // Typing goes on while a queued prompt still has a turn open.
                    if self.turns.is_empty() {
                        self.typing(&to, "active").await;
                    }
                }
            }
            Some(AgentEvent::Thought(_) | AgentEvent::ToolUpdate { .. }) => {}
        }
    }

    async fn on_permission(&mut self, acp_id: u64, tool: String, options: Vec<PermOption>) {
        if self.stopped {
            // The human stopped the turn: nobody is asked about a call the stop already cancelled.
            self.answer_agent(acp_id, None).await;
            return;
        }
        let tool = display_tool(&tool);
        // The event carries no raw input, so the broker sees an empty one.
        let submitted = self
            .broker()
            .submit(CONTEXT, &tool, &Value::Null, &acp_id.to_string());
        let submitted = match submitted {
            Ok(submitted) => submitted,
            Err(error) => {
                self.log.record(&LogEvent::Error {
                    what: format!("approval refused: {error}"),
                });
                self.answer_agent(acp_id, pick_option(&options, false))
                    .await;
                return;
            }
        };
        if let Some(decision) = submitted.decision {
            self.waiting.insert(
                decision.request.request_id.clone(),
                Waiting {
                    acp_id,
                    tool,
                    options,
                },
            );
            self.apply(decision, None).await;
            return;
        }
        let (Some(request), Some(text)) = (submitted.request, submitted.text) else {
            self.answer_agent(acp_id, pick_option(&options, false))
                .await;
            return;
        };
        self.metrics.approval_asked();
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
            },
        );
        let text = honest_approval_text(&text);
        for approver in self.settings.approvers.clone() {
            self.say(&approver, &text).await;
        }
    }

    async fn answer_agent(&self, acp_id: u64, option: Option<String>) {
        if let Some(agent) = &self.agent
            && let Err(error) = agent.respond_permission(acp_id, option.as_deref()).await
        {
            self.log.record(&LogEvent::Error {
                what: format!("answering the agent failed: {error}"),
            });
        }
    }

    /// Turn a broker decision into the agent's answer, and tell the agent why when it was denied for a reason.
    /// `by` is the approver whose answer made the decision; none for a timeout or a remembered answer.
    async fn apply(&mut self, decision: Decision, by: Option<&str>) {
        let Some(waiting) = self.waiting.remove(&decision.request.request_id) else {
            return;
        };
        self.log_decision(&decision, &waiting.tool);
        let allow = decision.behavior == Behavior::Allow;
        // The event has no raw input, so "allow again in this session" cannot match an exact call: never remember it.
        if decision.reason == ApprovalReason::ApprovedSession {
            self.broker().forget(CONTEXT);
        }
        self.answer_agent(waiting.acp_id, pick_option(&waiting.options, allow))
            .await;
        if allow {
            return;
        }
        let follow_up = match decision.reason {
            ApprovalReason::Timeout => {
                for approver in self.settings.approvers.clone() {
                    self.say(&approver, &decision.notice).await;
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
        let owner = self
            .turns
            .front()
            .cloned()
            .or_else(|| by.map(str::to_owned));
        if let (Some(text), Some(to)) = (follow_up, owner) {
            self.prompt(&to, &text).await;
        }
    }

    /// The agent is gone: deny what waits, tell the human once, and wait for `/new`.
    async fn agent_gone(&mut self, reason: String) {
        self.agent = None;
        self.agent_events = None;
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
        let targets = match owner {
            Some(to) => vec![to],
            None => self.settings.allowed.clone(),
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
