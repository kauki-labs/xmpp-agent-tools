//! `xmpp-agent`: connect a human on XMPP to a coding agent over ACP.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use rmcp::ServiceExt;
use tokio::sync::mpsc;
use xmpp_agent::chat::{Chat, RoomChat};
use xmpp_agent::config::{ChatMode, Env, Settings};
use xmpp_agent::discovery::Discovery;
use xmpp_agent::log::{FileLog, Log, LogEvent, NoLog};
use xmpp_agent::metrics::{Metrics, Scope};
use xmpp_agent::rooms::{Delivery, Route, deliver, route_event};
use xmpp_agent::session::{Session, SessionError};
use xmpp_agent_directory::{Live, write_snapshot};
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
        metrics_listen: var("XAT_METRICS_LISTEN"),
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

async fn serve<C: Chat, L: Log>(
    settings: Settings,
    chat: C,
    log: L,
    mut events: mpsc::Receiver<Event>,
    metrics: Scope,
) -> Result<(), String> {
    let mut session = Session::new(settings, chat, log).with_metrics(metrics);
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
fn drop_note(log: &std::sync::Arc<dyn Log>, metrics: &Scope, room: &str, delivery: Delivery) {
    metrics.delivery(delivery);
    let what = match delivery {
        Delivery::Sent => return,
        Delivery::Full => format!("room {room}: the loop is behind, an event was dropped"),
        Delivery::Closed => format!("room {room}: the loop is gone, an event was dropped"),
    };
    log.record(&LogEvent::Error { what });
}

/// Room mode: join every room, run one loop and one agent per room, and give each loop the events of its room. A change of the
/// connection reaches every loop; a direct message reaches none. Ends when a loop ends, the connection ends for good or a signal comes.
async fn run_rooms(settings: Settings, metrics: Metrics) -> Result<(), String> {
    let config = XmppConfig {
        jid: settings.jid.clone(),
        password: settings.password.expose().to_owned(),
        server: settings.server.clone(),
    };
    let (client, events) = XmppClient::connect(config)
        .await
        .map_err(|e| e.to_string())?;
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
    let mut inboxes: Vec<(String, mpsc::Sender<Event>, Scope)> = Vec::new();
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
        if let Err(error) = session.start().await {
            started = Err(format!("{room}: {error}"));
            break;
        }
        let (tx, mut rx) = mpsc::channel(64);
        inboxes.push((room.clone(), tx, metrics.scope(Some(room))));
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
                metrics.event(&event);
                match route_event(&event, &settings.join_rooms) {
                    Route::Room(room) => {
                        if let Some((name, inbox, scope)) = inboxes.iter().find(|(name, _, _)| name == room) {
                            drop_note(&log, scope, name, deliver(inbox, event));
                        }
                    }
                    Route::All => {
                        for (name, inbox, scope) in &inboxes {
                            drop_note(&log, scope, name, deliver(inbox, event.clone()));
                        }
                    }
                    Route::Drop => {}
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
        tokio::spawn(xmpp_agent::metrics::serve(listener, metrics.clone()));
    }
    Ok(metrics)
}

async fn run(settings: Settings) -> Result<(), String> {
    let metrics = start_metrics(&settings).await?;
    if settings.chat == ChatMode::Rooms {
        return run_rooms(settings, metrics).await;
    }
    let server = settings.server.clone();
    let config = XmppConfig {
        jid: settings.jid.clone(),
        password: settings.password.expose().to_owned(),
        server,
    };
    let (client, events) = XmppClient::connect(config)
        .await
        .map_err(|e| e.to_string())?;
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
            )
            .await
        }
        None => serve(settings, client.clone(), NoLog, events, metrics.scope(None)).await,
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

fn main() -> ExitCode {
    let args = Args::parse();
    if let Some(Command::Mcp {
        directory,
        snapshot,
    }) = &args.command
    {
        return serve_mcp(directory, snapshot.as_deref());
    }
    let settings = match load_settings(&args) {
        Ok(settings) => settings,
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
    match runtime.block_on(run(settings)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

#[allow(dead_code)]
fn _log_event_is_used(_: LogEvent) {}
