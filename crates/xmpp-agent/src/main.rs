//! `xmpp-agent`: connect a human on XMPP to a coding agent over ACP.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use rmcp::ServiceExt;
use tokio::sync::mpsc;
use xmpp_agent::chat::{Chat, HybridChat, RoomChat};
use xmpp_agent::config::{ChatMode, Env, Settings};
use xmpp_agent::discovery::Discovery;
use xmpp_agent::log::{FileLog, Log, LogEvent, NoLog};
use xmpp_agent::metrics::{Metrics, Scope};
use xmpp_agent::rooms::{Delivery, Inbox, route_to_inboxes};
use xmpp_agent::session::{Session, SessionError, WallClock};
use xmpp_agent_directory::{Live, write_snapshot};
use xmpp_agent_signing::{KeyError, Keys};
use xmpp_agent_xmpp::{Config as XmppConfig, Event, XmppClient};

/// Connect a human on XMPP to a coding agent over ACP (DM mode).
#[derive(Debug, Parser)]
#[command(name = "xmpp-agent", version)]
struct Args {
    /// TOML config file. Environment variables override it.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Validate the config and exit: 0 when it is usable, 2 when it is not.
    #[arg(long)]
    check_config: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, clap::Subcommand)]
enum Command {
    /// Serve the read-only directory tools (directory_list, directory_whois, guide) as an MCP server on stdio.
    Mcp {
        /// The directory document: a JSON file, or an `https://` URL fetched once at start (certificate checked, no redirect, size and
        /// time limited). The URL is never printed.
        #[arg(long)]
        directory: String,
        /// The live snapshot file that `xmpp-agent` writes when `live_snapshot` is set; read again on every call.
        #[arg(long)]
        snapshot: Option<PathBuf>,
    },
    /// Serve the wrapper-mode comms tools (`ask_advisor`, `escalate`, `discuss`) as an MCP server on stdio.
    CommsMcp {
        /// Local Unix domain socket bound by the owning `xmpp-agent` session.
        #[arg(long)]
        socket: PathBuf,
    },
}

/// Exit code for a config that cannot be used.
const EXIT_CONFIG: u8 = 2;

fn read_env() -> Env {
    let var = |name: &str| std::env::var(name).ok();
    Env {
        jid: var("XAT_JID"),
        password: var("XAT_PASSWORD"),
        password_file: var("XAT_PASSWORD_FILE"),
        allowed: var("XAT_ALLOWED"),
        approvers: var("XAT_APPROVERS"),
        cwd: var("XAT_CWD"),
        approval_timeout_secs: var("XAT_APPROVAL_TIMEOUT_SECS"),
        log_path: var("XAT_LOG_PATH"),
        live_snapshot: var("XAT_LIVE_SNAPSHOT"),
        mode: var("XAT_MODE"),
        control_room: var("XAT_CONTROL_ROOM"),
        capabilities: var("XAT_CAPABILITIES"),
        directory_document: var("XAT_DIRECTORY_DOCUMENT"),
        rooms_config: var("XAT_ROOMS_CONFIG"),
        chat: var("XAT_CHAT"),
        join_rooms: var("XAT_JOIN_ROOMS"),
        room_nick: var("XAT_ROOM_NICK"),
        room_rate_limit: var("XAT_ROOM_RATE_LIMIT"),
        agent_turn_cap: var("XAT_AGENT_TURN_CAP"),
        signing_keys: var("XAT_SIGNING_KEYS"),
        signing_window_secs: var("XAT_SIGNING_WINDOW_SECS"),
        signing_skew_secs: var("XAT_SIGNING_SKEW_SECS"),
        require_signed_approvals: var("XAT_REQUIRE_SIGNED_APPROVALS"),
        require_signed_prompts: var("XAT_REQUIRE_SIGNED_PROMPTS"),
        metrics_listen: var("XAT_METRICS_LISTEN"),
        xmpp_proxy: var("XAT_XMPP_PROXY"),
        harness_connect: var("XAT_HARNESS_CONNECT"),
        chat_surface: var("XAT_CHAT_SURFACE"),
        wrapper_escalation_target: var("XAT_WRAPPER_ESCALATION_TARGET"),
        wrapper_advisors: var("XAT_WRAPPER_ADVISORS"),
        wrapper_ask_timeout_secs: var("XAT_WRAPPER_ASK_TIMEOUT_SECS"),
        wrapper_max_posts_per_min: var("XAT_WRAPPER_MAX_POSTS_PER_MIN"),
        wrapper_comms_http_socket: var("XAT_WRAPPER_COMMS_HTTP_SOCKET"),
        wrapper_comms_guest_url: var("XAT_WRAPPER_COMMS_GUEST_URL"),
    }
}

fn read_password_file(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {}", path.display(), e.kind()))
}

fn load_settings(args: &Args) -> Result<Settings, String> {
    let file = match &args.config {
        Some(path) => Some(
            std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {}", path.display(), e.kind()))?,
        ),
        None => None,
    };
    Settings::load(file.as_deref(), &read_env(), &read_password_file).map_err(|e| e.to_string())
}

/// Ctrl-C, or SIGTERM where there is one (a service manager stops a service with it).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = terminate.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

/// Read the key files of the `[signing]` settings. Any bad file stops the start, so a configured key is never silently missing.
fn load_keys(settings: &Settings) -> Result<std::sync::Arc<Keys>, String> {
    let files: std::collections::HashMap<String, PathBuf> = settings
        .signing
        .keys
        .iter()
        .map(|(jid, path)| (jid.clone(), path.clone()))
        .collect();
    Keys::load(&files)
        .map(std::sync::Arc::new)
        .map_err(|(jid, error)| match error {
            KeyError::Revoked => format!("signing key for {jid}: the key is revoked"),
            KeyError::Unreadable(why) => format!("signing key for {jid}: {why}"),
        })
}

/// The wall clock of the loops, in seconds since the epoch.
fn wall_clock() -> WallClock {
    std::sync::Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
    })
}

async fn serve<C: Chat, L: Log>(
    settings: Settings,
    chat: C,
    log: L,
    mut events: mpsc::Receiver<Event>,
    metrics: Scope,
    keys: std::sync::Arc<Keys>,
) -> Result<(), String> {
    let signing = !settings.signing.keys.is_empty();
    let mut session = Session::new(settings, chat, log).with_metrics(metrics);
    if signing {
        session = session.with_signing(keys, wall_clock());
    }
    session.start().await.map_err(|e| e.to_string())?;
    let outcome = tokio::select! {
        outcome = session.run(&mut events) => outcome.map_err(|e| e.to_string()),
        () = shutdown_signal() => Ok(()),
    };
    session.shutdown().await;
    outcome
}

/// How often the snapshot is written when nothing changes: well inside the age the reader accepts.
const SNAPSHOT_HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(30);

/// Put live discovery between the client and the session: it reads the roster, watches the presence events and writes the snapshot
/// file, and passes every event on. A roster that cannot be read leaves the picture without contacts; a write that fails is
/// reported once on stderr.
async fn start_discovery(
    client: &XmppClient,
    events: mpsc::Receiver<Event>,
    path: PathBuf,
    rooms: &[String],
    nick: &str,
) -> mpsc::Receiver<Event> {
    let mut discovery = Discovery::new();
    for room in rooms {
        discovery.join(room, nick);
    }
    match client.roster().await {
        Ok(jids) => discovery.set_roster(&jids),
        Err(error) => eprintln!("warning: live discovery has no roster: {error}"),
    }
    let (tx, rx) = mpsc::channel(64);
    let mut reported = false;
    tokio::spawn(xmpp_agent::discovery::forward(
        events,
        tx,
        discovery,
        SNAPSHOT_HEARTBEAT,
        move |live: &Live| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            if let Err(error) = write_snapshot(&path, live, now)
                && !reported
            {
                reported = true;
                eprintln!("warning: cannot write the live snapshot: {}", error.kind());
            }
        },
    ));
    rx
}

/// A log that several loops share.
struct SharedLog(std::sync::Arc<dyn Log>);

impl Log for SharedLog {
    fn record(&self, event: &LogEvent) {
        self.0.record(event);
    }
}

/// An event the router could not hand to a room's loop is dropped, never waited for: one room that is behind must not hold up the
/// others or the shutdown signal. The drop goes to the operational log.
fn drop_note(log: &std::sync::Arc<dyn Log>, room: &str, delivery: Delivery) {
    let what = match delivery {
        Delivery::Sent => return,
        Delivery::Full => format!("room {room}: the loop is behind, an event was dropped"),
        Delivery::Closed => format!("room {room}: the loop is gone, an event was dropped"),
    };
    log.record(&LogEvent::Error { what });
}

/// Room mode: join every room, run one loop and one agent per room, and give each loop the events of its room. A change of the
/// connection reaches every loop; a direct message reaches none. Ends when a loop ends, the connection ends for good or a signal comes.
async fn run_rooms(
    settings: Settings,
    metrics: Metrics,
    keys: std::sync::Arc<Keys>,
) -> Result<(), String> {
    let config = XmppConfig {
        jid: settings.jid.clone(),
        password: settings.password.expose().to_owned(),
        server: settings.server.clone(),
    };
    let connected = match settings.xmpp_proxy.as_deref() {
        Some(proxy) => XmppClient::connect_via(config, proxy).await,
        None => XmppClient::connect(config).await,
    };
    let (client, events) = connected.map_err(|e| e.to_string())?;
    let mut events = match settings.live_snapshot.clone() {
        Some(path) => {
            start_discovery(
                &client,
                events,
                path,
                &settings.join_rooms,
                &settings.room_nick,
            )
            .await
        }
        None => events,
    };
    let log: std::sync::Arc<dyn Log> = match settings.log_path.clone() {
        Some(path) => std::sync::Arc::new(FileLog::new(&path)),
        None => std::sync::Arc::new(NoLog),
    };
    let mut inboxes: Vec<Inbox> = Vec::new();
    let mut loops = tokio::task::JoinSet::new();
    let mut started: Result<(), String> = Ok(());
    for room in &settings.join_rooms {
        if let Err(error) = client.join_room(room, &settings.room_nick).await {
            started = Err(format!("cannot join {room}: {error}"));
            break;
        }
        let mut session = Session::new_room(
            settings.clone(),
            RoomChat::new(client.clone()),
            SharedLog(log.clone()),
            room,
        )
        .with_metrics(metrics.scope(Some(room)));
        if !settings.signing.keys.is_empty() {
            session = session.with_signing(keys.clone(), wall_clock());
        }
        if let Err(error) = session.start().await {
            started = Err(format!("{room}: {error}"));
            break;
        }
        let (tx, mut rx) = mpsc::channel(64);
        inboxes.push(Inbox {
            room: room.clone(),
            tx,
            scope: metrics.scope(Some(room)),
        });
        loops.spawn(async move {
            let outcome = session.run(&mut rx).await;
            session.shutdown().await;
            outcome
        });
    }
    let mut outcome = started;
    while outcome.is_ok() {
        tokio::select! {
            event = events.recv() => {
                let Some(event) = event else { break };
                for (room, delivery) in route_to_inboxes(event, &settings.join_rooms, &inboxes, &metrics) {
                    drop_note(&log, &room, delivery);
                }
            }
            ended = loops.join_next(), if !loops.is_empty() => {
                // a loop that ends takes the whole process with it: a room that is silently dead is worse than a restart
                outcome = match ended {
                    Some(Ok(Ok(()))) | None => Err("a room loop ended".to_owned()),
                    Some(Ok(Err(error))) => Err(error.to_string()),
                    Some(Err(error)) => Err(format!("a room loop failed: {error}")),
                };
            }
            () = shutdown_signal() => break,
        }
    }
    drop(inboxes);
    while let Some(ended) = loops.join_next().await {
        if let Ok(Err(SessionError::Disconnected(reason))) = ended
            && outcome.is_ok()
        {
            outcome = Err(format!("disconnected: {reason}"));
        }
    }
    client.disconnect().await;
    outcome
}

/// Bind the metrics endpoint when the settings ask for one, and serve it for the life of the process. A bind that fails ends the
/// start: an agent that was meant to be watched must not run unwatched.
async fn start_metrics(settings: &Settings) -> Result<Metrics, String> {
    let rooms = if settings.chat == ChatMode::Rooms {
        settings.join_rooms.clone()
    } else {
        Vec::new()
    };
    let metrics = Metrics::new(&rooms);
    if let Some(address) = settings.metrics_listen {
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .map_err(|e| format!("cannot listen for metrics on {address}: {}", e.kind()))?;
        eprintln!("metrics: listening on {address}");
        tokio::spawn(xmpp_agent::metrics::serve(listener, metrics.clone()));
    }
    Ok(metrics)
}

/// Hybrid (`both`) mode: join every configured room and serve both direct messages and those rooms
/// through one shared ACP session. Ends when the loop ends, the connection drops, or a signal comes.
async fn run_both(
    settings: Settings,
    metrics: Metrics,
    keys: std::sync::Arc<Keys>,
) -> Result<(), String> {
    let config = XmppConfig {
        jid: settings.jid.clone(),
        password: settings.password.expose().to_owned(),
        server: settings.server.clone(),
    };
    let connected = match settings.xmpp_proxy.as_deref() {
        Some(proxy) => XmppClient::connect_via(config, proxy).await,
        None => XmppClient::connect(config).await,
    };
    let (client, events) = connected.map_err(|e| e.to_string())?;
    let events = match settings.live_snapshot.clone() {
        Some(path) => {
            start_discovery(
                &client,
                events,
                path,
                &settings.join_rooms,
                &settings.room_nick,
            )
            .await
        }
        None => events,
    };
    for room in &settings.join_rooms {
        if let Err(error) = client.join_room(room, &settings.room_nick).await {
            client.disconnect().await;
            return Err(format!("cannot join {room}: {error}"));
        }
    }
    let chat = HybridChat::new(client.clone(), &settings.join_rooms);
    let rooms = settings.join_rooms.clone();
    let outcome = match settings.log_path.clone() {
        Some(path) => {
            serve_both(
                settings,
                chat,
                FileLog::new(&path),
                &rooms,
                events,
                metrics.scope(None),
                keys,
            )
            .await
        }
        None => {
            serve_both(
                settings,
                chat,
                NoLog,
                &rooms,
                events,
                metrics.scope(None),
                keys,
            )
            .await
        }
    };
    client.disconnect().await;
    outcome
}

async fn serve_both<C: Chat, L: Log>(
    settings: Settings,
    chat: C,
    log: L,
    rooms: &[String],
    mut events: mpsc::Receiver<Event>,
    metrics: Scope,
    keys: std::sync::Arc<Keys>,
) -> Result<(), String> {
    let signing = !settings.signing.keys.is_empty();
    let mut session = Session::new_both(settings, chat, log, rooms).with_metrics(metrics);
    if signing {
        session = session.with_signing(keys, wall_clock());
    }
    session.start().await.map_err(|e| e.to_string())?;
    let outcome = tokio::select! {
        outcome = session.run(&mut events) => outcome.map_err(|e| e.to_string()),
        () = shutdown_signal() => Ok(()),
    };
    session.shutdown().await;
    outcome
}

async fn run(settings: Settings, keys: std::sync::Arc<Keys>) -> Result<(), String> {
    let metrics = start_metrics(&settings).await?;
    match settings.chat {
        ChatMode::Rooms => return run_rooms(settings, metrics, keys).await,
        ChatMode::Both => return run_both(settings, metrics, keys).await,
        ChatMode::Dm => {}
    }
    let server = settings.server.clone();
    let config = XmppConfig {
        jid: settings.jid.clone(),
        password: settings.password.expose().to_owned(),
        server,
    };
    let connected = match settings.xmpp_proxy.as_deref() {
        Some(proxy) => XmppClient::connect_via(config, proxy).await,
        None => XmppClient::connect(config).await,
    };
    let (client, events) = connected.map_err(|e| e.to_string())?;
    let events = match settings.live_snapshot.clone() {
        Some(path) => start_discovery(&client, events, path, &[], "").await,
        None => events,
    };
    let outcome = match settings.log_path.clone() {
        Some(path) => {
            serve(
                settings,
                client.clone(),
                FileLog::new(&path),
                events,
                metrics.scope(None),
                keys,
            )
            .await
        }
        None => {
            serve(
                settings,
                client.clone(),
                NoLog,
                events,
                metrics.scope(None),
                keys,
            )
            .await
        }
    };
    client.disconnect().await;
    outcome
}

/// Serve the directory tools on stdio until the client closes it. Stdout carries the protocol only.
fn serve_mcp(directory: &str, snapshot: Option<&Path>) -> ExitCode {
    let server = match xmpp_agent::directory_tools::from_source(
        directory,
        snapshot,
        &xmpp_agent::directory_url::FetchOptions::default(),
    ) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    let outcome = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let running = server
                    .serve(rmcp::transport::stdio())
                    .await
                    .map_err(|e| e.to_string())?;
                running.waiting().await.map_err(|e| e.to_string())?;
                Ok::<(), String>(())
            })
        });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

/// Serve the wrapper-mode comms tools on stdio until the client closes it.
fn serve_comms_mcp(socket: PathBuf) -> ExitCode {
    let server = xmpp_agent::comms::CommsMcpServer::over_socket(socket);
    let outcome = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
        .and_then(|runtime| {
            runtime.block_on(async {
                let running = server
                    .serve(rmcp::transport::stdio())
                    .await
                    .map_err(|e| e.to_string())?;
                running.waiting().await.map_err(|e| e.to_string())?;
                Ok::<(), String>(())
            })
        });
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(Command::Mcp {
        directory,
        snapshot,
    }) = &args.command
    {
        return serve_mcp(directory, snapshot.as_deref());
    }
    if let Some(Command::CommsMcp { socket }) = &args.command {
        return serve_comms_mcp(socket.clone());
    }
    let settings = match load_settings(&args) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    let keys = match load_keys(&settings) {
        Ok(keys) => keys,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    if args.check_config {
        if !settings.cwd.is_dir() {
            eprintln!("error: cwd: {} is not a directory", settings.cwd.display());
            return ExitCode::from(EXIT_CONFIG);
        }
        println!("config ok");
        return ExitCode::SUCCESS;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("error: cannot start the runtime: {error}");
            return ExitCode::from(1);
        }
    };
    match runtime.block_on(run(settings, keys)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

#[allow(dead_code)]
fn _log_event_is_used(_: LogEvent) {}
