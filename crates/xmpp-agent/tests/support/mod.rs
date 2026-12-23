//! A fake chat, a memory log and a rig that runs the session loop against the real ACP session and the scripted fake agent.

// Each integration test file uses a different part of this module.
#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep};
use xmpp_agent::chat::{Chat, ChatError};
use xmpp_agent::comms::CommsHandle;
use xmpp_agent::config::{
    ChatMode, ChatSurface, HarnessProfile, PermissionMode, Secret, Settings, SigningSettings,
    WrapperSettings,
};
use xmpp_agent::log::{Log, LogEvent};
use xmpp_agent::metrics::Metrics;
use xmpp_agent::session::{Session, SessionError};
use xmpp_agent_xmpp::Event;

pub const AGENT: &str = "agent@chat.example.org";
pub const ALICE: &str = "alice@chat.example.org";
pub const BOB: &str = "bob@chat.example.org";
pub const CAROL: &str = "carol@chat.example.org";

/// The longest a test waits for something that must happen.
const WAIT: Duration = Duration::from_secs(20);
/// How long a test watches for something that must not happen.
pub const QUIET: Duration = Duration::from_millis(600);

/// One thing the loop sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    Message { to: String, body: String },
    State { to: String, state: String },
}

/// A chat that records what the loop sends.
#[derive(Debug, Clone, Default)]
pub struct FakeChat {
    sent: Arc<Mutex<Vec<Out>>>,
}

impl Chat for FakeChat {
    async fn send(&self, to: &str, body: &str) -> Result<(), ChatError> {
        self.sent.lock().expect("lock").push(Out::Message {
            to: to.to_owned(),
            body: body.to_owned(),
        });
        Ok(())
    }

    async fn state(&self, to: &str, state: &str) -> Result<(), ChatError> {
        self.sent.lock().expect("lock").push(Out::State {
            to: to.to_owned(),
            state: state.to_owned(),
        });
        Ok(())
    }
}

impl FakeChat {
    pub fn all(&self) -> Vec<Out> {
        self.sent.lock().expect("lock").clone()
    }

    /// The bodies of the messages to `to`, oldest first.
    pub fn bodies(&self, to: &str) -> Vec<String> {
        self.all()
            .into_iter()
            .filter_map(|o| match o {
                Out::Message { to: t, body } if t == to => Some(body),
                _ => None,
            })
            .collect()
    }

    /// The chat states sent to `to`, oldest first.
    pub fn states(&self, to: &str) -> Vec<String> {
        self.all()
            .into_iter()
            .filter_map(|o| match o {
                Out::State { to: t, state } if t == to => Some(state),
                _ => None,
            })
            .collect()
    }

    /// Wait for a message to `to` that contains `needle`, and return its body.
    pub async fn wait_for(&self, to: &str, needle: &str) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(body) = self.bodies(to).into_iter().find(|b| b.contains(needle)) {
                return body;
            }
            assert!(
                Instant::now() < deadline,
                "no message to {to} containing {needle:?}; sent: {:#?}",
                self.all()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait until `to` has had at least `count` messages whose body is exactly `body`.
    pub async fn wait_for_count(&self, to: &str, body: &str, count: usize) {
        let deadline = Instant::now() + WAIT;
        while self.bodies(to).iter().filter(|b| *b == body).count() < count {
            assert!(
                Instant::now() < deadline,
                "fewer than {count} messages {body:?} to {to}; sent: {:#?}",
                self.all()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// Wait for a chat state sent to `to`.
    pub async fn wait_for_state(&self, to: &str, state: &str) {
        let deadline = Instant::now() + WAIT;
        while !self.states(to).iter().any(|s| s == state) {
            assert!(
                Instant::now() < deadline,
                "no state {state:?} to {to}; sent: {:#?}",
                self.all()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// Assert that nothing more is sent for a short while.
    pub async fn assert_quiet(&self) {
        let before = self.all().len();
        sleep(QUIET).await;
        let after = self.all();
        assert_eq!(
            after.len(),
            before,
            "unexpected output: {:#?}",
            &after[before..]
        );
    }
}

/// A log that keeps its events.
#[derive(Debug, Clone, Default)]
pub struct MemoryLog {
    events: Arc<Mutex<Vec<LogEvent>>>,
}

impl Log for MemoryLog {
    fn record(&self, event: &LogEvent) {
        self.events.lock().expect("lock").push(event.clone());
    }
}

impl MemoryLog {
    pub fn events(&self) -> Vec<LogEvent> {
        self.events.lock().expect("lock").clone()
    }
}

/// Settings for the fake agent: Alice may talk and approve, nobody else.
pub fn settings() -> Settings {
    let harness = HarnessProfile {
        command: env!("CARGO_BIN_EXE_loop-fake-agent").to_owned(),
        ..HarnessProfile::default()
    };
    Settings {
        jid: AGENT.to_owned(),
        password: Secret::new("pw-for-tests".to_owned()),
        server: None,
        harness,
        chat_surface: ChatSurface::Full,
        wrapper: WrapperSettings::default(),
        cwd: std::env::temp_dir(),
        allowed: vec![ALICE.to_owned()],
        approvers: vec![ALICE.to_owned()],
        approval_timeout: Duration::from_secs(600),
        agent_start_timeout: Duration::from_secs(60),
        log_path: None::<PathBuf>,
        live_snapshot: None::<PathBuf>,
        mode: PermissionMode::Default,
        control_room: None,
        capabilities: Vec::new(),
        directory_document: None,
        rooms_config: None,
        chat: ChatMode::Dm,
        join_rooms: Vec::new(),
        room_nick: String::new(),
        room_rate_limit: 6,
        agent_turn_cap: 2,
        metrics_listen: None,
        xmpp_proxy: None,
        signing: SigningSettings::default(),
    }
}

/// The loop, running in a task, with a way to feed it chat events.
pub struct Rig {
    pub chat: FakeChat,
    pub log: MemoryLog,
    pub metrics: Metrics,
    pub comms: Option<CommsHandle>,
    pub automated_tx: mpsc::Sender<String>,
    tx: mpsc::Sender<Event>,
    task: JoinHandle<Result<(), SessionError>>,
}

impl Rig {
    pub async fn start(settings: Settings) -> Self {
        let chat = FakeChat::default();
        let log = MemoryLog::default();
        let metrics = Metrics::new(&[]);
        let (automated_tx, automated_rx) = mpsc::channel(16);
        let mut session = Session::new(settings, chat.clone(), log.clone())
            .with_metrics(metrics.scope(None))
            .with_automated_prompts(automated_rx);
        let comms = session.comms_handle();
        session.start().await.expect("the agent starts");
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            let outcome = session.run(&mut rx).await;
            session.shutdown().await;
            outcome
        });
        Self {
            chat,
            log,
            metrics,
            comms,
            automated_tx,
            tx,
            task,
        }
    }

    /// The loop of one room, as `Session::new_room` builds it.
    pub async fn start_room(settings: Settings, room: &str) -> Self {
        let chat = FakeChat::default();
        let log = MemoryLog::default();
        let metrics = Metrics::new(&[room.to_owned()]);
        let (automated_tx, automated_rx) = mpsc::channel(16);
        let mut session = Session::new_room(settings, chat.clone(), log.clone(), room)
            .with_metrics(metrics.scope(Some(room)))
            .with_automated_prompts(automated_rx);
        let comms = session.comms_handle();
        session.start().await.expect("the agent starts");
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            let outcome = session.run(&mut rx).await;
            session.shutdown().await;
            outcome
        });
        Self {
            chat,
            log,
            metrics,
            comms,
            automated_tx,
            tx,
            task,
        }
    }

    /// A hybrid (`both`) loop serving direct messages and `rooms` over one ACP session.
    pub async fn start_both(settings: Settings, rooms: &[&str]) -> Self {
        Self::start_both_configured(settings, rooms, |session| session).await
    }

    /// A hybrid (`both`) loop configured by `configure` before it starts.
    pub async fn start_both_configured(
        settings: Settings,
        rooms: &[&str],
        configure: impl FnOnce(Session<FakeChat, MemoryLog>) -> Session<FakeChat, MemoryLog>,
    ) -> Self {
        let chat = FakeChat::default();
        let log = MemoryLog::default();
        let room_list: Vec<String> = rooms.iter().map(|r| (*r).to_owned()).collect();
        let metrics = Metrics::new_both(&room_list);
        let (automated_tx, automated_rx) = mpsc::channel(16);
        let session = Session::new_both(settings, chat.clone(), log.clone(), &room_list)
            .with_metrics(metrics.scope(None))
            .with_room_metrics(&metrics)
            .with_automated_prompts(automated_rx);
        let mut session = configure(session);
        let comms = session.comms_handle();
        session.start().await.expect("the agent starts");
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            let outcome = session.run(&mut rx).await;
            session.shutdown().await;
            outcome
        });
        Self {
            chat,
            log,
            metrics,
            comms,
            automated_tx,
            tx,
            task,
        }
    }

    /// The value of the series `name` (with its labels, as the endpoint prints it), or `None` when there is no such series.
    pub fn metric(&self, series: &str) -> Option<u64> {
        self.metrics.render().lines().find_map(|line| {
            let (name, number) = line.rsplit_once(' ')?;
            (name == series).then(|| number.parse().expect("a whole number"))
        })
    }

    /// Wait until the series `name` has the value `wanted`.
    pub async fn wait_metric(&self, series: &str, wanted: u64) {
        let deadline = Instant::now() + WAIT;
        while self.metric(series) != Some(wanted) {
            assert!(
                Instant::now() < deadline,
                "{series} is {:?}, not {wanted}\n{}",
                self.metric(series),
                self.metrics.render()
            );
            sleep(Duration::from_millis(20)).await;
        }
    }

    /// The loop of one room (or a one-to-one loop when `room` is `None`), changed by `configure` before it starts.
    pub async fn start_configured(
        settings: Settings,
        room: Option<&str>,
        configure: impl FnOnce(Session<FakeChat, MemoryLog>) -> Session<FakeChat, MemoryLog>,
    ) -> Self {
        let chat = FakeChat::default();
        let log = MemoryLog::default();
        let (metrics, scope) = match room {
            Some(room) => {
                let metrics = Metrics::new(&[room.to_owned()]);
                let scope = metrics.scope(Some(room));
                (metrics, scope)
            }
            None => {
                let metrics = Metrics::new(&[]);
                let scope = metrics.scope(None);
                (metrics, scope)
            }
        };
        let (automated_tx, automated_rx) = mpsc::channel(16);
        let session = match room {
            Some(room) => Session::new_room(settings, chat.clone(), log.clone(), room),
            None => Session::new(settings, chat.clone(), log.clone()),
        }
        .with_metrics(scope)
        .with_automated_prompts(automated_rx);
        let mut session = configure(session);
        let comms = session.comms_handle();
        session.start().await.expect("the agent starts");
        let (tx, mut rx) = mpsc::channel(64);
        let task = tokio::spawn(async move {
            let outcome = session.run(&mut rx).await;
            session.shutdown().await;
            outcome
        });
        Self {
            chat,
            log,
            metrics,
            comms,
            automated_tx,
            tx,
            task,
        }
    }

    /// A message in `room` from the occupant `nick`, whose real JID is `real` when the room shows it.
    pub async fn groupchat(&self, room: &str, nick: &str, real: Option<&str>, body: &str) {
        self.event(Event::Groupchat {
            room: room.to_owned(),
            nick: nick.to_owned(),
            real_jid: real.map(str::to_owned),
            id: None,
            body: body.to_owned(),
            replaces: None,
            from_self: false,
        })
        .await;
    }

    /// A one-to-one message from `from` (a full or bare JID).
    pub async fn say(&self, from: &str, body: &str) {
        self.event(Event::Chat {
            from: from.to_owned(),
            id: None,
            body: body.to_owned(),
            replaces: None,
        })
        .await;
    }

    pub async fn event(&self, event: Event) {
        self.tx.send(event).await.expect("the loop reads events");
    }

    /// Close the event channel and return how the loop ended.
    pub async fn finish(self) -> Result<(), SessionError> {
        drop(self.tx);
        self.task.await.expect("the loop task")
    }

    /// Wait for the loop to end on its own (a `Disconnected` event).
    pub async fn ended(self) -> Result<(), SessionError> {
        tokio::time::timeout(WAIT, self.task)
            .await
            .expect("the loop ends")
            .expect("the loop task")
    }
}
