//! Settings: a TOML file with environment overrides, validated once at start.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use xmpp_agent_acp::SpawnConfig;

use crate::rooms::is_agent_jid;

/// Default time an approval waits for an answer, in seconds.
pub const DEFAULT_APPROVAL_TIMEOUT_SECS: u64 = 600;

/// Longest approval timeout accepted, in seconds (one day).
pub const MAX_APPROVAL_TIMEOUT_SECS: u64 = 86_400;

/// Environment variables with a secret. The agent's process does not get them: it runs under `env -u`.
pub const SECRET_ENV: [&str; 2] = ["XAT_PASSWORD", "XAT_PASSWORD_FILE"];

/// Longest start timeout accepted, in seconds.
pub const MAX_AGENT_START_TIMEOUT_SECS: u64 = 600;

/// Default time the agent has to open a session, in seconds.
pub const DEFAULT_AGENT_START_TIMEOUT_SECS: u64 = 60;

/// Port of the direct-TLS XMPP endpoint when a server host is given without a port.
pub const DEFAULT_SERVER_PORT: u16 = 5223;

/// Default timeout in seconds for `ask_advisor` in wrapper mode.
pub const DEFAULT_WRAPPER_ASK_TIMEOUT_SECS: u64 = 300;
/// Maximum timeout in seconds for `ask_advisor` in wrapper mode.
pub const MAX_WRAPPER_ASK_TIMEOUT_SECS: u64 = 3600;
/// Default rate limit for `comms` posts per minute in wrapper mode.
pub const DEFAULT_WRAPPER_MAX_POSTS_PER_MIN: u32 = 6;
/// Maximum rate limit for `comms` posts per minute in wrapper mode.
pub const MAX_WRAPPER_MAX_POSTS_PER_MIN: u32 = 600;

/// Returns true for permission modes that cannot be gated by human approvals.
pub fn is_forbidden_mode(mode: &str) -> bool {
    matches!(
        mode.trim().to_ascii_lowercase().as_str(),
        "bypasspermissions" | "auto" | "dontask"
    )
}

/// How `xmpp-agent` connects to the ACP harness.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HarnessTransport {
    /// Spawn the harness command locally over stdio.
    #[default]
    Stdio,
    /// Connect to an external ACP stream over a Unix domain socket (e.g. host-side `sandy` bridge).
    Unix(PathBuf),
    /// Connect to an external ACP stream over TCP (`HOST:PORT`).
    Tcp(String),
}

/// Declarative ACP harness profile (`[harness]`). Zero harness-name conditionals in code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessProfile {
    /// Optional human-readable profile name shown in `/status`.
    pub name: Option<String>,
    /// Underlying stream transport.
    pub transport: HarnessTransport,
    /// Executable command when `transport == Stdio`.
    pub command: String,
    /// Arguments when `transport == Stdio`.
    pub args: Vec<String>,
    /// Extra environment variables passed verbatim to a spawned harness process.
    pub env: BTreeMap<String, String>,
    /// Optional ACP `authenticate` method id to run after `initialize`.
    pub auth_method: Option<String>,
    /// Optional ACP mode id to apply after session creation.
    pub default_mode: Option<String>,
    /// Slash commands blocked from chat (e.g. terminal-only commands).
    pub blocked_commands: Vec<String>,
}

impl Default for HarnessProfile {
    fn default() -> Self {
        Self {
            name: None,
            transport: HarnessTransport::Stdio,
            command: DEFAULT_AGENT_COMMAND.to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
            auth_method: None,
            default_mode: None,
            blocked_commands: Vec::new(),
        }
    }
}

impl HarnessProfile {
    /// Human-readable label shown in `/status`.
    pub fn display_label(&self) -> String {
        if let Some(name) = &self.name {
            return name.clone();
        }
        match &self.transport {
            HarnessTransport::Stdio => self.command.clone(),
            HarnessTransport::Unix(_) => "unix".to_owned(),
            HarnessTransport::Tcp(_) => "tcp".to_owned(),
        }
    }
}

/// XMPP chat-surface policy (ADR-001).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatSurface {
    /// Interactive pairing: relays redacted tool lines and full turn output.
    #[default]
    Full,
    /// Quiet human-mimicking org worker: silences routine ACP noise and exposes `comms` MCP tools.
    Wrapper,
}

impl ChatSurface {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Wrapper => "wrapper",
        }
    }
}

/// Settings for `chat_surface = "wrapper"` (`[wrapper]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrapperSettings {
    /// Bare JID (user or room) that receives typed escalations and crash notices.
    pub escalation_target: Option<String>,
    /// Bare JIDs of advisors that `ask_advisor` and `discuss` may contact.
    pub advisors: Vec<String>,
    /// Timeout awaiting an advisor reply in `ask_advisor`.
    pub ask_timeout: Duration,
    /// Maximum `comms` XMPP posts per minute.
    pub max_posts_per_min: u32,
    /// Host listener socket path for Streamable HTTP comms server (UDS or loopback TCP).
    pub comms_http_socket: Option<PathBuf>,
    /// Streamable HTTP comms server URL exposed inside the guest container.
    pub comms_guest_url: Option<String>,
}

impl Default for WrapperSettings {
    fn default() -> Self {
        Self {
            escalation_target: None,
            advisors: Vec::new(),
            ask_timeout: Duration::from_secs(DEFAULT_WRAPPER_ASK_TIMEOUT_SECS),
            max_posts_per_min: DEFAULT_WRAPPER_MAX_POSTS_PER_MIN,
            comms_http_socket: None,
            comms_guest_url: None,
        }
    }
}

/// The permission mode the agent session starts in, the values of `/mode` that a launch config may name. `bypassPermissions` and
/// `auto` are refused: the approvals cannot gate them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PermissionMode {
    #[default]
    Default,
    AcceptEdits,
    Plan,
}

impl PermissionMode {
    /// The name the harness knows.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
        }
    }
}

/// Where the agent talks to people: in direct messages, in the rooms it joins, or both. Chosen at start; there is no switch at run time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChatMode {
    /// Direct messages from the JIDs in `allowed`.
    #[default]
    Dm,
    /// The rooms in `join_rooms`, one ACP session per room.
    Rooms,
    /// Both direct messages from `allowed` and the rooms in `join_rooms`, sharing one ACP session.
    Both,
}

/// Default of `room_rate_limit`: messages per minute per room.
pub const DEFAULT_ROOM_RATE_LIMIT: u32 = 6;
/// Highest `room_rate_limit`.
pub const MAX_ROOM_RATE_LIMIT: u32 = 600;
/// Default of `agent_turn_cap`.
pub const DEFAULT_AGENT_TURN_CAP: u32 = 2;
/// Highest `agent_turn_cap`.
pub const MAX_AGENT_TURN_CAP: u32 = 50;

/// Default of `signing.window_secs`: how old a signed prompt may be.
pub const DEFAULT_SIGNING_WINDOW_SECS: u32 = 300;
/// Highest `signing.window_secs`.
pub const MAX_SIGNING_WINDOW_SECS: u32 = 3600;
/// Default of `signing.skew_secs`: how far ahead of the agent's clock a signature may be.
pub const DEFAULT_SIGNING_SKEW_SECS: u32 = 30;
/// Highest `signing.skew_secs`.
pub const MAX_SIGNING_SKEW_SECS: u32 = 300;

/// What the agent may be given besides the chat: each capability adds one MCP server to its session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capability {
    /// Create rooms and assign members, through the rights service (`xmpp-agent-rooms`).
    Rooms,
    /// Read the directory of rooms and accounts (`xmpp-agent mcp --directory`).
    Directory,
}

/// A secret. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wrap a secret.
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The value, for the login only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret([redacted])")
    }
}

/// The environment overrides, read once by the caller. A set but empty value counts as unset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// `XAT_JID`.
    pub jid: Option<String>,
    /// `XAT_PASSWORD`.
    pub password: Option<String>,
    /// `XAT_PASSWORD_FILE`.
    pub password_file: Option<String>,
    /// `XAT_ALLOWED`: bare JIDs separated by commas or whitespace.
    pub allowed: Option<String>,
    /// `XAT_APPROVERS`: bare JIDs separated by commas or whitespace.
    pub approvers: Option<String>,
    /// `XAT_CWD`.
    pub cwd: Option<String>,
    /// `XAT_APPROVAL_TIMEOUT_SECS`.
    pub approval_timeout_secs: Option<String>,
    /// `XAT_LOG_PATH`.
    pub log_path: Option<String>,
    /// `XAT_LIVE_SNAPSHOT`.
    pub live_snapshot: Option<String>,
    /// `XAT_MODE`.
    pub mode: Option<String>,
    /// `XAT_CONTROL_ROOM`.
    pub control_room: Option<String>,
    /// `XAT_CAPABILITIES`: names separated by commas or whitespace.
    pub capabilities: Option<String>,
    /// `XAT_DIRECTORY_DOCUMENT`.
    pub directory_document: Option<String>,
    /// `XAT_ROOMS_CONFIG`.
    pub rooms_config: Option<String>,
    /// `XAT_CHAT`: `dm`, `rooms`, or `both`.
    pub chat: Option<String>,
    /// `XAT_JOIN_ROOMS`: bare room JIDs separated by commas or whitespace.
    pub join_rooms: Option<String>,
    /// `XAT_ROOM_NICK`.
    pub room_nick: Option<String>,
    /// `XAT_ROOM_RATE_LIMIT`.
    pub room_rate_limit: Option<String>,
    /// `XAT_AGENT_TURN_CAP`.
    pub agent_turn_cap: Option<String>,
    /// `XAT_METRICS_LISTEN`.
    pub metrics_listen: Option<String>,
    /// `XAT_XMPP_PROXY`.
    pub xmpp_proxy: Option<String>,
    /// `XAT_SIGNING_KEYS`: `jid=path` pairs separated by commas or whitespace.
    pub signing_keys: Option<String>,
    /// `XAT_SIGNING_WINDOW_SECS`.
    pub signing_window_secs: Option<String>,
    /// `XAT_SIGNING_SKEW_SECS`.
    pub signing_skew_secs: Option<String>,
    /// `XAT_REQUIRE_SIGNED_APPROVALS`: `true` or `false`.
    pub require_signed_approvals: Option<String>,
    /// `XAT_REQUIRE_SIGNED_PROMPTS`: `true` or `false`.
    pub require_signed_prompts: Option<String>,
    /// `XAT_HARNESS_CONNECT`: `unix:///path` or `tcp://host:port`.
    pub harness_connect: Option<String>,
    /// `XAT_CHAT_SURFACE`: `full` or `wrapper`.
    pub chat_surface: Option<String>,
    /// `XAT_WRAPPER_ESCALATION_TARGET`: bare JID for escalations in wrapper mode.
    pub wrapper_escalation_target: Option<String>,
    /// `XAT_WRAPPER_ADVISORS`: bare JIDs separated by commas or whitespace.
    pub wrapper_advisors: Option<String>,
    /// `XAT_WRAPPER_ASK_TIMEOUT_SECS`: seconds `ask_advisor` waits for a reply.
    pub wrapper_ask_timeout_secs: Option<String>,
    /// `XAT_WRAPPER_MAX_POSTS_PER_MIN`: wrapper comms post rate limit.
    pub wrapper_max_posts_per_min: Option<String>,
    /// `XAT_WRAPPER_COMMS_HTTP_SOCKET`: host socket path for HTTP comms server.
    pub wrapper_comms_http_socket: Option<String>,
    /// `XAT_WRAPPER_COMMS_GUEST_URL`: container URL for HTTP comms server.
    pub wrapper_comms_guest_url: Option<String>,
}

/// Why the settings are unusable. No variant holds a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// The file is not valid TOML for these keys.
    Parse(String),
    /// A required setting is absent.
    Missing(&'static str),
    /// A setting has a bad value.
    Invalid {
        /// The setting.
        field: &'static str,
        /// What is wrong.
        reason: String,
    },
    /// The password file cannot be read.
    PasswordFile(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(text) => write!(f, "config file: {text}"),
            Self::Missing(name) => write!(f, "missing setting: {name}"),
            Self::Invalid { field, reason } => write!(f, "{field}: {reason}"),
            Self::PasswordFile(text) => write!(f, "password file: {text}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// The validated settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The agent's bare JID.
    pub jid: String,
    /// The password of that account.
    pub password: Secret,
    /// Host and port of a direct-TLS server; `None` looks up the SRV record of the JID's domain.
    pub server: Option<(String, u16)>,
    /// Declarative ACP harness profile and transport.
    pub harness: HarnessProfile,
    /// XMPP chat surface (`full` or `wrapper`).
    pub chat_surface: ChatSurface,
    /// Settings for `chat_surface = "wrapper"`.
    pub wrapper: WrapperSettings,
    /// The agent's working directory.
    pub cwd: PathBuf,
    /// Bare, lowercase JIDs that may talk to the agent.
    pub allowed: Vec<String>,
    /// Bare, lowercase JIDs whose answers decide approvals.
    pub approvers: Vec<String>,
    /// Time an approval waits before it is denied.
    pub approval_timeout: Duration,
    /// Time the agent has to open a session before the start is given up.
    pub agent_start_timeout: Duration,
    /// Where the operational JSONL log goes; `None` writes none.
    pub log_path: Option<PathBuf>,
    /// Where the live discovery snapshot for the directory tools is written; `None` writes none.
    pub live_snapshot: Option<PathBuf>,
    /// The permission mode a session starts in.
    pub mode: PermissionMode,
    /// The bare JID of the control room, an `org_` room. Carried and validated; nothing reads it yet.
    pub control_room: Option<String>,
    /// What the agent is given besides the chat.
    pub capabilities: Vec<Capability>,
    /// The directory document, for the `directory` capability.
    pub directory_document: Option<PathBuf>,
    /// The config file of `xmpp-agent-rooms`, for the `rooms` capability.
    pub rooms_config: Option<PathBuf>,
    /// Direct messages or rooms.
    pub chat: ChatMode,
    /// The rooms to join in `rooms` mode: bare, lowercase room JIDs on the agent's domain or a subdomain of it.
    pub join_rooms: Vec<String>,
    /// The nickname in every room.
    pub room_nick: String,
    /// Messages the agent accepts per minute in one room; more are dropped. At least 1.
    pub room_rate_limit: u32,
    /// Consecutive turns that agent accounts (`bot-*`, `sbx-*`) may start in one room before a human speaks. At least 1.
    pub agent_turn_cap: u32,
    /// Where the metrics endpoint listens: an IP address and a port, never a wildcard. `None` serves none.
    pub metrics_listen: Option<std::net::SocketAddr>,
    /// HTTP CONNECT proxy the XMPP connection goes through, `HOST:PORT` or `http://HOST:PORT`; no credentials. Needs `server`.
    pub xmpp_proxy: Option<String>,
    /// Signed messages from the humans: the keys and the rules.
    pub signing: SigningSettings,
}

/// The `[signing]` settings: the public key of a human per JID, and what a signature must satisfy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningSettings {
    /// The owner-only file with the armored public key of each JID (bare, lowercase). Only a JID in `allowed` or `approvers`.
    pub keys: BTreeMap<String, PathBuf>,
    /// A signed prompt may not be older than this many seconds. 1 to 3600.
    pub window_secs: u32,
    /// A signature may be this many seconds ahead of the clock of the agent. 1 to 300.
    pub skew_secs: u32,
    /// An approval without a valid signature is ignored.
    pub require_approvals: bool,
    /// A prompt for the agent without a valid signature is ignored. Commands such as `/stop` still work.
    pub require_prompts: bool,
}

impl Default for SigningSettings {
    fn default() -> Self {
        Self {
            keys: BTreeMap::new(),
            window_secs: DEFAULT_SIGNING_WINDOW_SECS,
            skew_secs: DEFAULT_SIGNING_SKEW_SECS,
            require_approvals: false,
            require_prompts: false,
        }
    }
}

/// The keys of the config file. Unknown keys are an error, so a password written into the file is refused, not ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    jid: Option<String>,
    password_file: Option<String>,
    server_host: Option<String>,
    server_port: Option<u16>,
    agent_command: Option<String>,
    agent_args: Option<Vec<String>>,
    harness: Option<HarnessFile>,
    chat_surface: Option<String>,
    wrapper: Option<WrapperFile>,
    cwd: Option<String>,
    allowed: Option<Vec<String>>,
    approvers: Option<Vec<String>>,
    approval_timeout_secs: Option<u64>,
    agent_start_timeout_secs: Option<u64>,
    log_path: Option<String>,
    live_snapshot: Option<String>,
    mode: Option<String>,
    control_room: Option<String>,
    capabilities: Option<Vec<String>>,
    directory: Option<DirectoryFile>,
    rooms: Option<RoomsFile>,
    chat: Option<String>,
    join_rooms: Option<Vec<String>>,
    room_nick: Option<String>,
    room_rate_limit: Option<i64>,
    agent_turn_cap: Option<i64>,
    metrics_listen: Option<String>,
    xmpp_proxy: Option<String>,
    signing: Option<SigningFile>,
}

/// The `[harness]` table. Unknown keys are an error.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessFile {
    name: Option<String>,
    transport: Option<String>,
    connect: Option<String>,
    command: Option<String>,
    args: Option<Vec<String>>,
    env: Option<BTreeMap<String, String>>,
    auth_method: Option<String>,
    default_mode: Option<String>,
    blocked_commands: Option<Vec<String>>,
}

/// The `[wrapper]` table. Unknown keys are an error.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrapperFile {
    escalation_target: Option<String>,
    advisors: Option<Vec<String>>,
    ask_timeout_secs: Option<u64>,
    max_posts_per_min: Option<i64>,
    comms_http_socket: Option<String>,
    comms_guest_url: Option<String>,
}

/// The `[signing]` table. Unknown keys are an error here too.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SigningFile {
    keys: Option<BTreeMap<String, String>>,
    window_secs: Option<i64>,
    skew_secs: Option<i64>,
    require_signed_approvals: Option<bool>,
    require_signed_prompts: Option<bool>,
}

/// The `[directory]` table. Unknown keys are an error here too.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryFile {
    document: Option<String>,
}

/// The `[rooms]` table: the rooms server reads its own settings, here is only where its config file is.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RoomsFile {
    config: Option<String>,
}

/// The agent command when the file names none.
const DEFAULT_AGENT_COMMAND: &str = "claude-agent-acp";

fn invalid(field: &'static str, reason: &str) -> ConfigError {
    ConfigError::Invalid {
        field,
        reason: reason.to_owned(),
    }
}

/// An error text that names the line and never quotes the file: the parser's message can repeat a value.
fn file_error(text: &str, error: &toml::de::Error) -> ConfigError {
    let line = error.span().map_or(0, |span| {
        text.get(..span.start)
            .map_or(0, |head| head.matches('\n').count() + 1)
    });
    ConfigError::Parse(format!("not valid TOML for these keys (line {line})"))
}

fn split_list(list: &str) -> Vec<String> {
    list.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// A bare JID in lowercase: `<local>@<domain>`, one `@`, no resource, no whitespace or control character.
fn bare_jid(field: &'static str, jid: &str) -> Result<String, ConfigError> {
    let forbidden = |c: char| c == '/' || c.is_whitespace() || c.is_control();
    match jid.split_once('@') {
        Some((local, domain))
            if !local.is_empty()
                && !domain.is_empty()
                && !domain.contains('@')
                && !jid.contains(forbidden) =>
        {
            Ok(jid.to_lowercase())
        }
        _ => Err(invalid(field, "must be a bare JID: <local>@<domain>")),
    }
}

/// A lowercase host name: dot-separated labels of letters, digits and inner hyphens.
fn is_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        })
}

/// The rooms to join: bare JIDs whose domain is the agent's domain or a subdomain of it, lowercase, each once.
fn join_rooms(rooms: &[String], agent_jid: &str) -> Result<Vec<String>, ConfigError> {
    let bad = || {
        invalid(
            "join_rooms",
            "must be bare room JIDs on the agent's domain or a subdomain of it",
        )
    };
    let agent_domain = agent_jid.split_once('@').map_or("", |(_, domain)| domain);
    let mut out: Vec<String> = Vec::new();
    for room in rooms {
        let room = bare_jid("join_rooms", room).map_err(|_| bad())?;
        let domain = room.split_once('@').map_or("", |(_, domain)| domain);
        let on_domain = domain == agent_domain
            || domain
                .strip_suffix(agent_domain)
                .is_some_and(|rest| rest.ends_with('.'));
        if !is_host(domain) || !on_domain {
            return Err(bad());
        }
        if !out.contains(&room) {
            out.push(room);
        }
    }
    Ok(out)
}

/// A nickname: 1 to 64 of letters, digits, dot, underscore and hyphen.
fn is_nick(nick: &str) -> bool {
    (1..=64).contains(&nick.len())
        && nick
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// A switch from the environment (`true` or `false`, nothing else) or the file. Anything else refuses to start, so a typo never
/// means "off".
fn flag(
    field: &'static str,
    env: &Option<String>,
    file: Option<bool>,
) -> Result<bool, ConfigError> {
    match env.as_deref().filter(|text| !text.is_empty()) {
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(_) => Err(invalid(field, "must be true or false")),
        None => Ok(file.unwrap_or(false)),
    }
}

/// The `[signing]` settings. A key is bound to one JID that may talk or approve; a requirement needs a key it can be met with, so
/// a setting that nobody could satisfy stops the start.
fn signing(
    env: &Env,
    file: Option<&SigningFile>,
    allowed: &[String],
    approvers: &[String],
) -> Result<SigningSettings, ConfigError> {
    let bad_keys = |why: &str| invalid("signing.keys", why);
    let pairs: Vec<(String, String)> = match set_text(&env.signing_keys) {
        Some(list) => split_list(list)
            .iter()
            .map(|item| match item.split_once('=') {
                Some((jid, path)) if !jid.is_empty() && !path.is_empty() => {
                    Ok((jid.to_owned(), path.to_owned()))
                }
                _ => Err(bad_keys("each entry must be <jid>=<path>")),
            })
            .collect::<Result<_, _>>()?,
        None => file
            .and_then(|f| f.keys.as_ref())
            .map(|keys| keys.iter().map(|(j, p)| (j.clone(), p.clone())).collect())
            .unwrap_or_default(),
    };
    let mut keys = BTreeMap::new();
    for (jid, path) in pairs {
        let jid = bare_jid("signing.keys", &jid)?;
        if !allowed.contains(&jid) && !approvers.contains(&jid) {
            return Err(bad_keys("a key is only for a JID in allowed or approvers"));
        }
        if !Path::new(&path).is_absolute() {
            return Err(bad_keys("a key path must be absolute"));
        }
        if keys.insert(jid, PathBuf::from(path)).is_some() {
            return Err(bad_keys("two keys for one JID"));
        }
    }
    let window_secs = limit(
        "signing.window_secs",
        &env.signing_window_secs,
        file.and_then(|f| f.window_secs),
        DEFAULT_SIGNING_WINDOW_SECS,
        MAX_SIGNING_WINDOW_SECS,
    )?;
    let skew_secs = limit(
        "signing.skew_secs",
        &env.signing_skew_secs,
        file.and_then(|f| f.skew_secs),
        DEFAULT_SIGNING_SKEW_SECS,
        MAX_SIGNING_SKEW_SECS,
    )?;
    let require_approvals = flag(
        "signing.require_signed_approvals",
        &env.require_signed_approvals,
        file.and_then(|f| f.require_signed_approvals),
    )?;
    let require_prompts = flag(
        "signing.require_signed_prompts",
        &env.require_signed_prompts,
        file.and_then(|f| f.require_signed_prompts),
    )?;
    // A requirement locks out whoever has no key, and the lockout would show only at run time. So every approver, and every human in
    // `allowed`, needs a key. An agent account (`bot-*`, `sbx-*`) cannot sign and is not asked for one.
    let missing = |who: &mut dyn Iterator<Item = &String>| {
        who.filter(|jid| !keys.contains_key(*jid))
            .cloned()
            .collect::<Vec<_>>()
    };
    if require_approvals {
        let lacking = missing(&mut approvers.iter());
        if !lacking.is_empty() {
            return Err(invalid(
                "signing.require_signed_approvals",
                &format!(
                    "needs a key for every approver, missing: {}",
                    lacking.join(", ")
                ),
            ));
        }
    }
    if require_prompts {
        let lacking = missing(&mut allowed.iter().filter(|jid| !is_agent_jid(jid)));
        if !lacking.is_empty() {
            return Err(invalid(
                "signing.require_signed_prompts",
                &format!(
                    "needs a key for every human in allowed, missing: {}",
                    lacking.join(", ")
                ),
            ));
        }
    }
    Ok(SigningSettings {
        keys,
        window_secs,
        skew_secs,
        require_approvals,
        require_prompts,
    })
}

/// A set, non-empty environment value.
fn set_text(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|text| !text.is_empty())
}

/// A limit from the environment or the file: a whole number from 1 to `max`. Anything else refuses to start, so a bad value never
/// means "no limit".
fn limit(
    field: &'static str,
    env: &Option<String>,
    file: Option<i64>,
    default: u32,
    max: u32,
) -> Result<u32, ConfigError> {
    let bad = || invalid(field, &format!("must be a whole number from 1 to {max}"));
    let value = match env.as_deref().filter(|text| !text.is_empty()) {
        Some(text) => text.trim().parse::<i64>().map_err(|_| bad())?,
        None => match file {
            Some(value) => value,
            None => return Ok(default),
        },
    };
    u32::try_from(value)
        .ok()
        .filter(|v| (1..=max).contains(v))
        .ok_or_else(bad)
}

/// A bare `org_` room JID: the rule of the rights service for its control room, so that both sides accept the same value.
fn control_room(room: &str) -> Result<String, ConfigError> {
    let bad = || {
        invalid(
            "control_room",
            "must be a bare org room JID: org_<name>@<host>",
        )
    };
    let (local, host) = room.split_once('@').ok_or_else(bad)?;
    let local_ok = local.starts_with("org_")
        && local.len() <= 32
        && local
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'));
    if local_ok && is_host(host) {
        Ok(room.to_owned())
    } else {
        Err(bad())
    }
}

fn bare_list(field: &'static str, jids: &[String]) -> Result<Vec<String>, ConfigError> {
    let mut out: Vec<String> = Vec::new();
    for jid in jids {
        let jid = bare_jid(field, jid)?;
        if !out.contains(&jid) {
            out.push(jid);
        }
    }
    Ok(out)
}

impl Settings {
    /// Parse the TOML text of the config file (if any), apply the environment over it, and validate.
    ///
    /// `read_password_file` reads a password file; it is called only when no password is set in the environment.
    pub fn load(
        file: Option<&str>,
        env: &Env,
        read_password_file: &dyn Fn(&Path) -> Result<String, String>,
    ) -> Result<Self, ConfigError> {
        let raw = match file {
            Some(text) => toml::from_str::<FileSettings>(text).map_err(|e| file_error(text, &e))?,
            None => FileSettings::default(),
        };
        let set = |value: &Option<String>| {
            value
                .as_deref()
                .filter(|v| !v.trim().is_empty())
                .map(str::to_owned)
        };

        let jid = set(&env.jid)
            .or_else(|| raw.jid.clone())
            .ok_or(ConfigError::Missing("jid"))?;
        let jid = bare_jid("jid", &jid)?;

        let allowed = match set(&env.allowed) {
            Some(list) => split_list(&list),
            None => raw.allowed.clone().unwrap_or_default(),
        };
        if allowed.is_empty() {
            return Err(ConfigError::Missing("allowed"));
        }
        let allowed = bare_list("allowed", &allowed)?;
        let approvers = match (set(&env.approvers), &raw.approvers) {
            (Some(list), _) => bare_list("approvers", &split_list(&list))?,
            (None, Some(list)) => bare_list("approvers", list)?,
            (None, None) => allowed.clone(),
        };
        if approvers.is_empty() {
            return Err(invalid("approvers", "must not be empty"));
        }

        let password = match set(&env.password) {
            Some(password) => password,
            None => {
                let path = set(&env.password_file)
                    .or_else(|| raw.password_file.clone())
                    .ok_or(ConfigError::Missing("password"))?;
                let text =
                    read_password_file(Path::new(&path)).map_err(ConfigError::PasswordFile)?;
                let password = text.trim_end_matches(['\r', '\n']);
                if password.is_empty() {
                    return Err(ConfigError::Missing("password"));
                }
                password.to_owned()
            }
        };

        let timeout_secs = match set(&env.approval_timeout_secs) {
            Some(text) => text.trim().parse::<u64>().map_err(|_| {
                invalid("approval_timeout_secs", "must be a whole number of seconds")
            })?,
            None => raw
                .approval_timeout_secs
                .unwrap_or(DEFAULT_APPROVAL_TIMEOUT_SECS),
        };
        if !(1..=MAX_APPROVAL_TIMEOUT_SECS).contains(&timeout_secs) {
            return Err(invalid(
                "approval_timeout_secs",
                &format!("must be between 1 and {MAX_APPROVAL_TIMEOUT_SECS}"),
            ));
        }

        let start_timeout_secs = raw
            .agent_start_timeout_secs
            .unwrap_or(DEFAULT_AGENT_START_TIMEOUT_SECS);
        if !(1..=MAX_AGENT_START_TIMEOUT_SECS).contains(&start_timeout_secs) {
            return Err(invalid(
                "agent_start_timeout_secs",
                &format!("must be between 1 and {MAX_AGENT_START_TIMEOUT_SECS}"),
            ));
        }

        let host = raw.server_host.clone().filter(|h| !h.trim().is_empty());
        let server = match (host, raw.server_port) {
            (Some(_), Some(0)) | (None, Some(0)) => {
                return Err(invalid("server_port", "must be between 1 and 65535"));
            }
            (Some(host), port) => Some((host, port.unwrap_or(DEFAULT_SERVER_PORT))),
            (None, Some(_)) => return Err(invalid("server_port", "needs server_host")),
            (None, None) => None,
        };

        let harness = parse_harness(env, &raw)?;

        let chat_surface = match set(&env.chat_surface).or_else(|| raw.chat_surface.clone()) {
            None => ChatSurface::Full,
            Some(name) => match name.as_str() {
                "full" => ChatSurface::Full,
                "wrapper" => ChatSurface::Wrapper,
                _ => return Err(invalid("chat_surface", "must be full or wrapper")),
            },
        };

        let wrapper = parse_wrapper(env, raw.wrapper.as_ref())?;

        let mode = match set(&env.mode)
            .or_else(|| raw.mode.clone())
            .filter(|m| !m.is_empty())
        {
            None => PermissionMode::default(),
            Some(name) => match name.as_str() {
                "default" => PermissionMode::Default,
                "acceptEdits" => PermissionMode::AcceptEdits,
                "plan" => PermissionMode::Plan,
                // bypassPermissions and auto cannot be gated by the approvals, so they are not on the list
                _ => return Err(invalid("mode", "must be one of default, acceptEdits, plan")),
            },
        };

        let chat = match set(&env.chat).or_else(|| raw.chat.clone()) {
            None => ChatMode::Dm,
            Some(name) => match name.as_str() {
                "dm" => ChatMode::Dm,
                "rooms" => ChatMode::Rooms,
                "both" => ChatMode::Both,
                _ => return Err(invalid("chat", "must be dm, rooms, or both")),
            },
        };
        let rooms = match set(&env.join_rooms) {
            Some(list) => split_list(&list),
            None => raw.join_rooms.clone().unwrap_or_default(),
        };
        let join_rooms = join_rooms(&rooms, &jid)?;
        let uses_rooms = matches!(chat, ChatMode::Rooms | ChatMode::Both);
        if uses_rooms && join_rooms.is_empty() {
            return Err(invalid(
                "join_rooms",
                "needs at least one room in rooms or both mode",
            ));
        }
        let room_nick = match set(&env.room_nick).or_else(|| raw.room_nick.clone()) {
            Some(nick) if is_nick(&nick) => nick,
            Some(_) => {
                return Err(invalid(
                    "room_nick",
                    "must be 1 to 64 of letters, digits, dot, underscore and hyphen",
                ));
            }
            None => {
                let local = jid.split_once('@').map_or("", |(local, _)| local);
                if uses_rooms && !is_nick(local) {
                    return Err(invalid(
                        "room_nick",
                        "set it: the JID's local part is not a usable nickname",
                    ));
                }
                local.to_owned()
            }
        };
        let room_rate_limit = limit(
            "room_rate_limit",
            &env.room_rate_limit,
            raw.room_rate_limit,
            DEFAULT_ROOM_RATE_LIMIT,
            MAX_ROOM_RATE_LIMIT,
        )?;
        let agent_turn_cap = limit(
            "agent_turn_cap",
            &env.agent_turn_cap,
            raw.agent_turn_cap,
            DEFAULT_AGENT_TURN_CAP,
            MAX_AGENT_TURN_CAP,
        )?;

        let control_room = match set(&env.control_room).or_else(|| raw.control_room.clone()) {
            Some(room) => Some(control_room(&room)?),
            None => None,
        };

        let names = match set(&env.capabilities) {
            Some(list) => split_list(&list),
            None => raw.capabilities.clone().unwrap_or_default(),
        };
        let mut capabilities: Vec<Capability> = Vec::new();
        for name in &names {
            let capability = match name.as_str() {
                "rooms" => Capability::Rooms,
                "directory" => Capability::Directory,
                other => {
                    return Err(invalid(
                        "capabilities",
                        &format!("unknown capability {other:?}; known: rooms, directory"),
                    ));
                }
            };
            if !capabilities.contains(&capability) {
                capabilities.push(capability);
            }
        }
        let directory_document = set(&env.directory_document)
            .or_else(|| raw.directory.as_ref().and_then(|d| d.document.clone()))
            .map(PathBuf::from);
        let rooms_config = set(&env.rooms_config)
            .or_else(|| raw.rooms.as_ref().and_then(|r| r.config.clone()))
            .map(PathBuf::from);
        if capabilities.contains(&Capability::Directory) && directory_document.is_none() {
            return Err(invalid(
                "directory.document",
                "the directory capability needs the path of the directory document",
            ));
        }
        if capabilities.contains(&Capability::Rooms) && rooms_config.is_none() {
            return Err(invalid(
                "rooms.config",
                "the rooms capability needs the path of the rooms config file",
            ));
        }

        let metrics_listen = match set(&env.metrics_listen).or_else(|| raw.metrics_listen.clone()) {
            Some(text) => Some(
                crate::metrics::parse_listen(&text)
                    .map_err(|reason| invalid("metrics_listen", &reason))?,
            ),
            None => None,
        };

        // not `set`: a present but empty variable is refused, never read as "no proxy" (a direct connection)
        let xmpp_proxy = match env.xmpp_proxy.clone().or_else(|| raw.xmpp_proxy.clone()) {
            Some(text) => {
                xmpp_agent_xmpp::parse_proxy(&text)
                    .map_err(|reason| invalid("xmpp_proxy", &reason))?;
                // no SRV lookup runs through a proxy: the server must be named, and fit in a CONNECT line
                let Some((host, _)) = &server else {
                    return Err(invalid("xmpp_proxy", "needs server_host"));
                };
                xmpp_agent_xmpp::check_target(host)
                    .map_err(|reason| invalid("server_host", &reason))?;
                Some(text)
            }
            None => None,
        };
        let signing = signing(env, raw.signing.as_ref(), &allowed, &approvers)?;

        Ok(Self {
            jid,
            password: Secret::new(password),
            server,
            harness,
            chat_surface,
            wrapper,
            cwd: PathBuf::from(
                set(&env.cwd)
                    .or_else(|| raw.cwd.clone())
                    .unwrap_or_else(|| ".".to_owned()),
            ),
            allowed,
            approvers,
            approval_timeout: Duration::from_secs(timeout_secs),
            agent_start_timeout: Duration::from_secs(start_timeout_secs),
            log_path: set(&env.log_path)
                .or_else(|| raw.log_path.clone())
                .map(PathBuf::from),
            live_snapshot: set(&env.live_snapshot)
                .or_else(|| raw.live_snapshot.clone())
                .map(PathBuf::from),
            mode,
            control_room,
            capabilities,
            directory_document,
            rooms_config,
            chat,
            join_rooms,
            room_nick,
            room_rate_limit,
            agent_turn_cap,
            metrics_listen,
            xmpp_proxy,
            signing,
        })
    }

    /// How to start the agent over stdio.
    /// `exe` is this binary, which serves the directory and comms tools.
    pub fn spawn_config(&self, exe: &Path) -> SpawnConfig {
        self.spawn_config_with_comms(exe, None)
    }

    /// How to start the agent over stdio, optionally attaching the `comms` MCP server on `comms_socket`.
    pub fn spawn_config_with_comms(&self, exe: &Path, comms_socket: Option<&Path>) -> SpawnConfig {
        let mut args: Vec<String> = SECRET_ENV
            .iter()
            .flat_map(|name| ["-u".to_owned(), (*name).to_owned()])
            .collect();
        args.push(self.harness.command.clone());
        args.extend(self.harness.args.iter().cloned());
        SpawnConfig {
            command: "env".to_owned(),
            args,
            env: self
                .harness
                .env
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            cwd: self.cwd.clone(),
            mcp_servers: crate::launch::mcp_servers_with_comms(self, exe, comms_socket, None),
        }
    }
}

fn parse_harness(env: &Env, raw: &FileSettings) -> Result<HarnessProfile, ConfigError> {
    let hf = raw.harness.as_ref();
    let connect_raw = set_text(&env.harness_connect)
        .map(str::to_owned)
        .or_else(|| hf.and_then(|h| h.connect.clone()))
        .filter(|s| !s.trim().is_empty());
    let transport_raw = hf.and_then(|h| h.transport.as_deref());

    let transport = match (transport_raw, connect_raw.as_deref()) {
        (None | Some("unix"), Some(c)) if c.starts_with("unix://") => {
            let path = c.strip_prefix("unix://").unwrap_or("");
            if path.is_empty() || !Path::new(path).is_absolute() {
                return Err(invalid(
                    "harness.connect",
                    "unix:// connect URI must name an absolute socket path",
                ));
            }
            HarnessTransport::Unix(PathBuf::from(path))
        }
        (None | Some("tcp"), Some(c)) if c.starts_with("tcp://") => {
            let addr = c.strip_prefix("tcp://").unwrap_or("");
            if addr.is_empty() || !addr.contains(':') || addr.contains(char::is_whitespace) {
                return Err(invalid(
                    "harness.connect",
                    "tcp:// connect URI must be tcp://HOST:PORT",
                ));
            }
            HarnessTransport::Tcp(addr.to_owned())
        }
        (Some("unix"), Some(path)) => {
            if !Path::new(path).is_absolute() {
                return Err(invalid(
                    "harness.connect",
                    "unix transport requires an absolute socket path",
                ));
            }
            HarnessTransport::Unix(PathBuf::from(path))
        }
        (Some("unix"), None) => {
            return Err(invalid(
                "harness.connect",
                "unix transport requires harness.connect",
            ));
        }
        (Some("tcp"), Some(addr)) => {
            if !addr.contains(':') || addr.contains(char::is_whitespace) {
                return Err(invalid(
                    "harness.connect",
                    "tcp transport requires HOST:PORT in harness.connect",
                ));
            }
            HarnessTransport::Tcp(addr.to_owned())
        }
        (Some("tcp"), None) => {
            return Err(invalid(
                "harness.connect",
                "tcp transport requires harness.connect",
            ));
        }
        (None | Some("stdio"), None) => HarnessTransport::Stdio,
        (Some("stdio"), Some(_)) => {
            return Err(invalid(
                "harness.connect",
                "stdio transport must not set harness.connect",
            ));
        }
        (None, Some(_)) => {
            return Err(invalid(
                "harness.connect",
                "connect must start with unix:// or tcp://",
            ));
        }
        (Some(_), _) => {
            return Err(invalid("harness.transport", "must be stdio, unix, or tcp"));
        }
    };

    let command = hf
        .and_then(|h| h.command.clone())
        .or_else(|| raw.agent_command.clone())
        .unwrap_or_else(|| DEFAULT_AGENT_COMMAND.to_owned());
    if transport == HarnessTransport::Stdio && command.trim().is_empty() {
        let field = if hf.and_then(|h| h.command.as_ref()).is_some() {
            "harness.command"
        } else {
            "agent_command"
        };
        return Err(invalid(field, "must not be empty"));
    }

    let args = hf
        .and_then(|h| h.args.clone())
        .or_else(|| raw.agent_args.clone())
        .unwrap_or_default();

    let env_map = hf.and_then(|h| h.env.clone()).unwrap_or_default();
    for key in env_map.keys() {
        if SECRET_ENV.contains(&key.as_str()) {
            return Err(invalid(
                "harness.env",
                "must not set XMPP secret environment variables",
            ));
        }
    }

    let default_mode = match hf.and_then(|h| h.default_mode.clone()) {
        Some(m) if m.trim().is_empty() => None,
        Some(m) if is_forbidden_mode(&m) => {
            return Err(invalid(
                "harness.default_mode",
                "bypassPermissions, auto, and dontAsk cannot be gated by approvals",
            ));
        }
        Some(m) if m != m.trim() => {
            return Err(invalid(
                "harness.default_mode",
                "must not contain leading or trailing whitespace",
            ));
        }
        Some(m) => Some(m),
        None => None,
    };

    let auth_method = hf
        .and_then(|h| h.auth_method.clone())
        .filter(|s| !s.trim().is_empty());

    let name = hf
        .and_then(|h| h.name.clone())
        .filter(|s| !s.trim().is_empty());

    let blocked_commands = hf
        .and_then(|h| h.blocked_commands.clone())
        .unwrap_or_default();

    Ok(HarnessProfile {
        name,
        transport,
        command,
        args,
        env: env_map,
        auth_method,
        default_mode,
        blocked_commands,
    })
}

fn parse_wrapper(env: &Env, file: Option<&WrapperFile>) -> Result<WrapperSettings, ConfigError> {
    let escalation_target = match set_text(&env.wrapper_escalation_target)
        .map(str::to_owned)
        .or_else(|| file.and_then(|w| w.escalation_target.clone()))
        .filter(|s| !s.trim().is_empty())
    {
        Some(jid) => Some(bare_jid("wrapper.escalation_target", &jid)?),
        None => None,
    };

    let advisors_raw = match set_text(&env.wrapper_advisors) {
        Some(list) => split_list(list),
        None => file.and_then(|w| w.advisors.clone()).unwrap_or_default(),
    };
    let advisors = bare_list("wrapper.advisors", &advisors_raw)?;

    let ask_timeout_secs = match set_text(&env.wrapper_ask_timeout_secs) {
        Some(text) => text.trim().parse::<u64>().map_err(|_| {
            invalid(
                "wrapper.ask_timeout_secs",
                "must be a whole number of seconds",
            )
        })?,
        None => file
            .and_then(|w| w.ask_timeout_secs)
            .unwrap_or(DEFAULT_WRAPPER_ASK_TIMEOUT_SECS),
    };
    if !(1..=MAX_WRAPPER_ASK_TIMEOUT_SECS).contains(&ask_timeout_secs) {
        return Err(invalid(
            "wrapper.ask_timeout_secs",
            &format!("must be between 1 and {MAX_WRAPPER_ASK_TIMEOUT_SECS}"),
        ));
    }

    let max_posts_per_min = limit(
        "wrapper.max_posts_per_min",
        &env.wrapper_max_posts_per_min,
        file.and_then(|w| w.max_posts_per_min),
        DEFAULT_WRAPPER_MAX_POSTS_PER_MIN,
        MAX_WRAPPER_MAX_POSTS_PER_MIN,
    )?;

    let comms_http_socket_str = set_text(&env.wrapper_comms_http_socket)
        .map(str::to_owned)
        .or_else(|| file.and_then(|w| w.comms_http_socket.clone()))
        .filter(|s| !s.trim().is_empty());

    let comms_guest_url = set_text(&env.wrapper_comms_guest_url)
        .map(str::to_owned)
        .or_else(|| file.and_then(|w| w.comms_guest_url.clone()))
        .filter(|s| !s.trim().is_empty());

    match (&comms_http_socket_str, &comms_guest_url) {
        (Some(_), None) => {
            return Err(invalid(
                "wrapper.comms_guest_url",
                "must be set when wrapper.comms_http_socket is configured",
            ));
        }
        (None, Some(_)) => {
            return Err(invalid(
                "wrapper.comms_http_socket",
                "must be set when wrapper.comms_guest_url is configured",
            ));
        }
        _ => {}
    }

    let comms_http_socket = comms_http_socket_str.map(PathBuf::from);

    Ok(WrapperSettings {
        escalation_target,
        advisors,
        ask_timeout: Duration::from_secs(ask_timeout_secs),
        max_posts_per_min,
        comms_http_socket,
        comms_guest_url,
    })
}

#[cfg(test)]
mod metrics_tests;
#[cfg(test)]
mod proxy_tests;
#[cfg(test)]
mod room_tests;
#[cfg(test)]
mod signing_tests;

#[cfg(test)]
mod loading {
    use rstest::rstest;

    use super::*;

    const EXE: &str = "/opt/xat/bin/xmpp-agent";

    const MINIMAL: &str = "jid = \"agent@chat.example.org\"\npassword_file = \"/run/secrets/xat\"\nallowed = [\"alice@chat.example.org\"]\n";

    fn reader(text: &str) -> impl Fn(&Path) -> Result<String, String> + '_ {
        move |_| Ok(text.to_owned())
    }

    fn load(file: &str, env: &Env) -> Result<Settings, ConfigError> {
        Settings::load(Some(file), env, &reader("s3cret-pw\n"))
    }

    #[test]
    fn load_should_fill_the_defaults_when_the_file_has_only_the_required_keys() {
        let s = load(MINIMAL, &Env::default()).expect("loads");
        assert_eq!(s.jid, "agent@chat.example.org");
        assert_eq!(s.password.expose(), "s3cret-pw");
        assert_eq!(s.server, None);
        assert_eq!(s.harness.command, "claude-agent-acp");
        assert!(s.harness.args.is_empty());
        assert!(s.harness.env.is_empty());
        assert_eq!(s.chat_surface, ChatSurface::Full);
        assert_eq!(s.cwd, PathBuf::from("."));
        assert_eq!(s.allowed, ["alice@chat.example.org"]);
        assert_eq!(s.approvers, ["alice@chat.example.org"]);
        assert_eq!(s.approval_timeout, Duration::from_secs(600));
        assert_eq!(s.log_path, None);
    }

    #[test]
    fn load_should_read_every_key_when_the_file_sets_them() {
        let file = r#"
jid = "agent@chat.example.org"
password_file = "/run/secrets/xat"
server_host = "xmpp.example.org"
server_port = 5223
agent_command = "my-agent"
agent_args = ["--acp", "--quiet"]
cwd = "/home/user/work"
allowed = ["Alice@Chat.Example.org", "bob@chat.example.org"]
approvers = ["bob@chat.example.org"]
approval_timeout_secs = 30
log_path = "/var/log/xat.jsonl"
"#;
        let s = load(file, &Env::default()).expect("loads");
        assert_eq!(s.server, Some(("xmpp.example.org".to_owned(), 5223)));
        assert_eq!(
            (s.harness.command.as_str(), s.harness.args.as_slice()),
            (
                "my-agent",
                ["--acp".to_owned(), "--quiet".to_owned()].as_slice()
            )
        );
        assert_eq!(s.cwd, PathBuf::from("/home/user/work"));
        assert_eq!(
            s.allowed,
            ["alice@chat.example.org", "bob@chat.example.org"]
        );
        assert_eq!(s.approvers, ["bob@chat.example.org"]);
        assert_eq!(s.approval_timeout, Duration::from_secs(30));
        assert_eq!(s.log_path, Some(PathBuf::from("/var/log/xat.jsonl")));
    }

    #[test]
    fn load_should_prefer_the_environment_when_it_sets_the_same_value_as_the_file() {
        let env = Env {
            jid: Some("other@chat.example.org".to_owned()),
            allowed: Some(
                "carol@chat.example.org, dave@chat.example.org erin@chat.example.org".to_owned(),
            ),
            approvers: Some("dave@chat.example.org".to_owned()),
            cwd: Some("/home/user/env".to_owned()),
            approval_timeout_secs: Some("45".to_owned()),
            log_path: Some("/tmp/env.jsonl".to_owned()),
            ..Env::default()
        };
        let s = load(MINIMAL, &env).expect("loads");
        assert_eq!(s.jid, "other@chat.example.org");
        assert_eq!(
            s.allowed,
            [
                "carol@chat.example.org",
                "dave@chat.example.org",
                "erin@chat.example.org"
            ]
        );
        assert_eq!(s.approvers, ["dave@chat.example.org"]);
        assert_eq!(s.cwd, PathBuf::from("/home/user/env"));
        assert_eq!(s.approval_timeout, Duration::from_secs(45));
        assert_eq!(s.log_path, Some(PathBuf::from("/tmp/env.jsonl")));
    }

    #[test]
    fn load_should_work_without_a_file_when_the_environment_has_everything() {
        let env = Env {
            jid: Some("agent@chat.example.org".to_owned()),
            password: Some("pw-from-env".to_owned()),
            allowed: Some("alice@chat.example.org".to_owned()),
            ..Env::default()
        };
        let s = Settings::load(None, &env, &reader("")).expect("loads");
        assert_eq!(s.password.expose(), "pw-from-env");
    }

    #[test]
    fn load_should_use_the_password_from_the_environment_before_any_file() {
        let env = Env {
            password: Some("pw-from-env".to_owned()),
            ..Env::default()
        };
        let never =
            |_: &Path| -> Result<String, String> { panic!("the password file must not be read") };
        let s = Settings::load(Some(MINIMAL), &env, &never).expect("loads");
        assert_eq!(s.password.expose(), "pw-from-env");
    }

    #[test]
    fn load_should_read_the_password_file_named_in_the_environment_when_the_file_names_another() {
        let env = Env {
            password_file: Some("/run/secrets/env".to_owned()),
            ..Env::default()
        };
        let seen = std::cell::RefCell::new(PathBuf::new());
        let read = |p: &Path| -> Result<String, String> {
            *seen.borrow_mut() = p.to_owned();
            Ok("pw\n".to_owned())
        };
        Settings::load(Some(MINIMAL), &env, &read).expect("loads");
        assert_eq!(*seen.borrow(), PathBuf::from("/run/secrets/env"));
    }

    #[rstest]
    #[case("pw\n", "pw")]
    #[case("pw\r\n", "pw")]
    #[case("pw", "pw")]
    #[case("p w\n\n", "p w")]
    fn load_should_strip_the_line_ending_when_the_password_comes_from_a_file(
        #[case] content: &str,
        #[case] expected: &str,
    ) {
        let s = Settings::load(Some(MINIMAL), &Env::default(), &reader(content)).expect("loads");
        assert_eq!(s.password.expose(), expected);
    }

    #[rstest]
    #[case("")]
    #[case("\n")]
    fn load_should_refuse_an_empty_password_file(#[case] content: &str) {
        assert_eq!(
            Settings::load(Some(MINIMAL), &Env::default(), &reader(content)),
            Err(ConfigError::Missing("password"))
        );
    }

    #[test]
    fn load_should_report_the_password_file_error_without_the_password() {
        let read = |_: &Path| -> Result<String, String> {
            Err("cannot read /run/secrets/xat: entity not found".to_owned())
        };
        let error = Settings::load(Some(MINIMAL), &Env::default(), &read).expect_err("unreadable");
        assert_eq!(
            error,
            ConfigError::PasswordFile("cannot read /run/secrets/xat: entity not found".to_owned())
        );
    }

    #[test]
    fn load_should_name_the_password_when_neither_a_value_nor_a_file_is_set() {
        let file = "jid = \"agent@chat.example.org\"\nallowed = [\"alice@chat.example.org\"]\n";
        assert_eq!(
            load(file, &Env::default()),
            Err(ConfigError::Missing("password"))
        );
    }

    #[test]
    fn load_should_refuse_a_password_written_in_the_file() {
        let file = format!("{MINIMAL}password = \"hunter2-value\"\n");
        let error = load(&file, &Env::default()).expect_err("unknown key");
        assert!(matches!(error, ConfigError::Parse(_)), "{error:?}");
        assert!(!format!("{error} {error:?}").contains("hunter2-value"));
    }

    #[test]
    fn load_should_not_echo_values_when_the_file_has_a_wrong_type() {
        let error = load("jid = 987654321\n", &Env::default()).expect_err("bad type");
        assert!(matches!(error, ConfigError::Parse(_)));
        assert!(!format!("{error} {error:?}").contains("987654321"));
    }

    #[test]
    fn load_should_name_the_line_when_the_file_is_broken() {
        let error = load(
            "jid = \"agent@chat.example.org\"\n\nallowed = 5\n",
            &Env::default(),
        )
        .expect_err("bad type");
        assert!(error.to_string().contains("line 3"), "{error}");
    }

    #[rstest]
    #[case("jid", ConfigError::Missing("jid"))]
    #[case("allowed", ConfigError::Missing("allowed"))]
    fn load_should_name_the_missing_setting_when_a_required_key_is_absent(
        #[case] drop: &str,
        #[case] expected: ConfigError,
    ) {
        let file: String = MINIMAL
            .lines()
            .filter(|l| !l.starts_with(drop))
            .map(|l| format!("{l}\n"))
            .collect();
        assert_eq!(load(&file, &Env::default()), Err(expected));
    }

    #[rstest]
    #[case("jid", "agent@chat.example.org/phone")]
    #[case("jid", "agent")]
    #[case("jid", "@chat.example.org")]
    #[case("jid", "agent@")]
    #[case("jid", "a b@chat.example.org")]
    #[case("jid", "")]
    fn load_should_refuse_a_jid_that_is_not_bare(#[case] field: &'static str, #[case] value: &str) {
        let file = MINIMAL.replace("agent@chat.example.org", value);
        assert_eq!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field,
                reason: "must be a bare JID: <local>@<domain>".to_owned()
            })
        );
    }

    #[rstest]
    #[case("alice@chat.example.org/phone")]
    #[case("alice")]
    #[case("")]
    #[case("alice@chat.example.org chat.example.org")]
    fn load_should_refuse_an_allowed_entry_that_is_not_bare(#[case] value: &str) {
        let file = MINIMAL.replace("\"alice@chat.example.org\"", &format!("\"{value}\""));
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "allowed",
                ..
            })
        ));
    }

    #[test]
    fn load_should_refuse_an_empty_allowed_list() {
        let file = MINIMAL.replace("[\"alice@chat.example.org\"]", "[]");
        assert_eq!(
            load(&file, &Env::default()),
            Err(ConfigError::Missing("allowed"))
        );
    }

    #[test]
    fn load_should_refuse_an_approver_that_is_not_bare() {
        let file = format!("{MINIMAL}approvers = [\"alice@chat.example.org/phone\"]\n");
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "approvers",
                ..
            })
        ));
    }

    #[test]
    fn load_should_drop_duplicates_and_lowercase_when_jids_repeat() {
        let file = MINIMAL.replace(
            "[\"alice@chat.example.org\"]",
            "[\"alice@chat.example.org\", \"ALICE@chat.example.org\"]",
        );
        assert_eq!(
            load(&file, &Env::default()).expect("loads").allowed,
            ["alice@chat.example.org"]
        );
    }

    #[rstest]
    #[case("1", Some(1))]
    #[case("86400", Some(86_400))]
    #[case("0", None)]
    #[case("86401", None)]
    #[case("-5", None)]
    #[case("soon", None)]
    #[case("", Some(600))]
    fn load_should_accept_an_approval_timeout_between_1_second_and_one_day(
        #[case] value: &str,
        #[case] expected: Option<u64>,
    ) {
        let env = Env {
            approval_timeout_secs: Some(value.to_owned()),
            ..Env::default()
        };
        match (load(MINIMAL, &env), expected) {
            (Ok(s), Some(secs)) => assert_eq!(s.approval_timeout, Duration::from_secs(secs)),
            (
                Err(ConfigError::Invalid {
                    field: "approval_timeout_secs",
                    ..
                }),
                None,
            ) => {}
            (other, expected) => panic!("{value}: {other:?} versus {expected:?}"),
        }
    }

    #[test]
    fn load_should_refuse_a_file_timeout_of_zero() {
        let file = format!("{MINIMAL}approval_timeout_secs = 0\n");
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "approval_timeout_secs",
                ..
            })
        ));
    }

    #[test]
    fn load_should_use_the_default_port_when_a_server_host_has_none() {
        let file = format!("{MINIMAL}server_host = \"xmpp.example.org\"\n");
        assert_eq!(
            load(&file, &Env::default()).expect("loads").server,
            Some(("xmpp.example.org".to_owned(), 5223))
        );
    }

    #[test]
    fn load_should_refuse_a_server_port_without_a_host() {
        let file = format!("{MINIMAL}server_port = 5223\n");
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "server_port",
                ..
            })
        ));
    }

    #[test]
    fn load_should_refuse_server_port_zero() {
        let file = format!("{MINIMAL}server_host = \"xmpp.example.org\"\nserver_port = 0\n");
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "server_port",
                ..
            })
        ));
    }

    #[rstest]
    #[case("agent_command = \"\"")]
    #[case("agent_command = \"   \"")]
    fn load_should_refuse_an_empty_agent_command(#[case] line: &str) {
        let file = format!("{MINIMAL}{line}\n");
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "agent_command",
                ..
            })
        ));
    }

    #[test]
    fn debug_should_hide_the_password_when_the_settings_are_printed() {
        let s = load(MINIMAL, &Env::default()).expect("loads");
        let shown = format!("{s:?} {:?}", s.password);
        assert!(!shown.contains("s3cret-pw"), "{shown}");
        assert!(shown.contains("[redacted]"), "{shown}");
    }

    #[test]
    fn spawn_config_should_run_the_agent_through_env_with_the_secrets_removed() {
        let file = format!(
            "{MINIMAL}cwd = \"/home/user/work\"\n[harness]\ncommand = \"my-agent\"\nargs = [\"--acp\"]\n[harness.env]\nFOO = \"bar\"\n"
        );
        let spawn = load(&file, &Env::default())
            .expect("loads")
            .spawn_config(Path::new(EXE));
        assert_eq!(spawn.command, "env");
        assert_eq!(
            spawn.args,
            [
                "-u",
                "XAT_PASSWORD",
                "-u",
                "XAT_PASSWORD_FILE",
                "my-agent",
                "--acp"
            ]
        );
        assert_eq!(spawn.env, [("FOO".to_owned(), "bar".to_owned())]);
        assert_eq!(spawn.cwd, PathBuf::from("/home/user/work"));
    }

    #[test]
    fn spawn_config_should_carry_the_mcp_servers_of_the_capabilities() {
        let file = format!(
            "{MINIMAL}capabilities = [\"directory\"]\n[directory]\ndocument = \"/etc/xat/directory.json\"\n"
        );
        let spawn = load(&file, &Env::default())
            .expect("loads")
            .spawn_config(Path::new(EXE));
        assert_eq!(spawn.mcp_servers.len(), 1);
        assert_eq!(spawn.mcp_servers[0].name(), "directory");
        let xmpp_agent_acp::McpServer::Stdio { command, .. } = &spawn.mcp_servers[0] else {
            panic!("expected stdio");
        };
        assert_eq!(command, "/opt/xat/bin/xmpp-agent");
        let none = load(MINIMAL, &Env::default())
            .expect("loads")
            .spawn_config(Path::new(EXE));
        assert!(none.mcp_servers.is_empty());
    }

    #[test]
    fn spawn_config_should_not_hand_the_password_to_the_agent_process() {
        let mut s = load(MINIMAL, &Env::default()).expect("loads");
        s.harness.command = "sh".to_owned();
        s.harness.args = vec![
            "-c".to_owned(),
            "printf '%s|%s|%s' \"$XAT_PASSWORD\" \"$XAT_PASSWORD_FILE\" \"$CUSTOM_ENV\"".to_owned(),
        ];
        s.harness
            .env
            .insert("CUSTOM_ENV".to_owned(), "passed".to_owned());
        let spawn = s.spawn_config(Path::new(EXE));
        let out = std::process::Command::new(&spawn.command)
            .args(&spawn.args)
            .envs(spawn.env.iter().map(|(k, v)| (k, v)))
            .env("XAT_PASSWORD", "hunter2-value")
            .env("XAT_PASSWORD_FILE", "/run/secrets/xat")
            .output()
            .expect("runs");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "||passed");
    }

    #[test]
    fn load_should_refuse_an_empty_approvers_list() {
        let file = format!("{MINIMAL}approvers = []\n");
        assert!(matches!(
            load(&file, &Env::default()),
            Err(ConfigError::Invalid {
                field: "approvers",
                ..
            })
        ));
    }

    #[test]
    fn load_should_accept_an_approver_who_may_not_talk_to_the_agent() {
        let file = format!("{MINIMAL}approvers = [\"bob@chat.example.org\"]\n");
        assert_eq!(
            load(&file, &Env::default()).expect("loads").approvers,
            ["bob@chat.example.org"]
        );
    }

    #[rstest]
    #[case("agent_start_timeout_secs = 5", Some(5))]
    #[case("agent_start_timeout_secs = 600", Some(600))]
    #[case("agent_start_timeout_secs = 0", None)]
    #[case("agent_start_timeout_secs = 601", None)]
    #[case("", Some(60))]
    fn load_should_accept_an_agent_start_timeout_between_1_and_600_seconds(
        #[case] line: &str,
        #[case] expected: Option<u64>,
    ) {
        let file = format!("{MINIMAL}{line}\n");
        match (load(&file, &Env::default()), expected) {
            (Ok(s), Some(secs)) => assert_eq!(s.agent_start_timeout, Duration::from_secs(secs)),
            (
                Err(ConfigError::Invalid {
                    field: "agent_start_timeout_secs",
                    ..
                }),
                None,
            ) => {}
            (other, expected) => panic!("{line}: {other:?} versus {expected:?}"),
        }
    }

    #[test]
    fn spawn_config_should_not_inject_claude_env_by_default() {
        let spawn = load(MINIMAL, &Env::default())
            .expect("loads")
            .spawn_config(Path::new(EXE));
        assert!(spawn.env.is_empty(), "{:?}", spawn.env);
    }

    #[test]
    fn load_should_parse_harness_unix_and_wrapper_tables() {
        let file = format!(
            "{MINIMAL}chat_surface = \"wrapper\"\n\
             [harness]\n\
             name = \"worker-acp\"\n\
             connect = \"unix:///run/sandy/acp.sock\"\n\
             auth_method = \"token\"\n\
             default_mode = \"plan\"\n\
             blocked_commands = [\"doctor\", \"color\"]\n\
             [wrapper]\n\
             escalation_target = \"delegate@chat.example.org\"\n\
             advisors = [\"architect@chat.example.org\", \"pm@chat.example.org\"]\n\
             ask_timeout_secs = 45\n\
             max_posts_per_min = 12\n"
        );
        let s = load(&file, &Env::default()).expect("loads");
        assert_eq!(s.chat_surface, ChatSurface::Wrapper);
        assert_eq!(s.harness.name.as_deref(), Some("worker-acp"));
        assert_eq!(
            s.harness.transport,
            HarnessTransport::Unix(PathBuf::from("/run/sandy/acp.sock"))
        );
        assert_eq!(s.harness.auth_method.as_deref(), Some("token"));
        assert_eq!(s.harness.default_mode.as_deref(), Some("plan"));
        assert_eq!(s.harness.blocked_commands, ["doctor", "color"]);
        assert_eq!(
            s.wrapper.escalation_target.as_deref(),
            Some("delegate@chat.example.org")
        );
        assert_eq!(
            s.wrapper.advisors,
            ["architect@chat.example.org", "pm@chat.example.org"]
        );
        assert_eq!(s.wrapper.ask_timeout, Duration::from_secs(45));
        assert_eq!(s.wrapper.max_posts_per_min, 12);
    }

    #[test]
    fn load_should_parse_wrapper_comms_http_settings_and_refuse_partial_config() {
        let valid_file = format!(
            "{MINIMAL}chat_surface = \"wrapper\"\n\
             [wrapper]\n\
             comms_http_socket = \"/tmp/comms.sock\"\n\
             comms_guest_url = \"http://127.0.0.1:8080/mcp\"\n"
        );
        let s = load(&valid_file, &Env::default()).expect("loads");
        assert_eq!(
            s.wrapper.comms_http_socket.as_deref(),
            Some(Path::new("/tmp/comms.sock"))
        );
        assert_eq!(
            s.wrapper.comms_guest_url.as_deref(),
            Some("http://127.0.0.1:8080/mcp")
        );

        let partial_socket_only = format!(
            "{MINIMAL}chat_surface = \"wrapper\"\n\
             [wrapper]\n\
             comms_http_socket = \"/tmp/comms.sock\"\n"
        );
        assert!(matches!(
            load(&partial_socket_only, &Env::default()),
            Err(ConfigError::Invalid { field, .. }) if field == "wrapper.comms_guest_url"
        ));

        let partial_url_only = format!(
            "{MINIMAL}chat_surface = \"wrapper\"\n\
             [wrapper]\n\
             comms_guest_url = \"http://127.0.0.1:8080/mcp\"\n"
        );
        assert!(matches!(
            load(&partial_url_only, &Env::default()),
            Err(ConfigError::Invalid { field, .. }) if field == "wrapper.comms_http_socket"
        ));
    }

    #[test]
    fn load_should_refuse_forbidden_harness_default_modes_and_secret_env() {
        for mode in ["bypassPermissions", "auto", "AUTO", "dontAsk"] {
            let file = format!("{MINIMAL}[harness]\ndefault_mode = \"{mode}\"\n");
            assert!(
                matches!(
                    load(&file, &Env::default()),
                    Err(ConfigError::Invalid {
                        field: "harness.default_mode",
                        ..
                    })
                ),
                "{mode}"
            );
        }
        let secret_env = format!("{MINIMAL}[harness.env]\nXAT_PASSWORD = \"oops\"\n");
        assert!(matches!(
            load(&secret_env, &Env::default()),
            Err(ConfigError::Invalid {
                field: "harness.env",
                ..
            })
        ));
    }

    #[test]
    fn live_snapshot_should_come_from_the_file_and_the_environment_wins() {
        let file = format!("{MINIMAL}\nlive_snapshot = \"/run/xat/live.json\"\n");
        let s = load(&file, &Env::default()).expect("loads");
        assert_eq!(s.live_snapshot, Some(PathBuf::from("/run/xat/live.json")));
        let env = Env {
            live_snapshot: Some("/tmp/env-live.json".to_owned()),
            ..Env::default()
        };
        let s = load(&file, &env).expect("loads");
        assert_eq!(s.live_snapshot, Some(PathBuf::from("/tmp/env-live.json")));
    }

    #[test]
    fn live_snapshot_should_be_none_when_unset() {
        let s = load(MINIMAL, &Env::default()).expect("loads");
        assert_eq!(s.live_snapshot, None);
    }

    // ---- the launch config: mode, control room, capabilities, directory, rooms ----

    const LAUNCH: &str = r#"
mode = "acceptEdits"
control_room = "org_ops@rooms.chat.example.org"
capabilities = ["rooms", "directory"]

[directory]
document = "/etc/xat/directory.json"

[rooms]
config = "/etc/xat/rooms.toml"
"#;

    fn with(extra: &str) -> String {
        format!("{MINIMAL}{extra}")
    }

    #[test]
    fn load_should_default_the_launch_settings_when_the_file_names_none() {
        let s = load(MINIMAL, &Env::default()).expect("loads");
        assert_eq!(s.mode, PermissionMode::Default);
        assert_eq!(s.control_room, None);
        assert!(s.capabilities.is_empty());
        assert_eq!(s.directory_document, None);
        assert_eq!(s.rooms_config, None);
    }

    #[test]
    fn a_permission_mode_should_name_itself_as_the_harness_does_and_every_name_should_load() {
        for (name, mode) in [
            ("default", PermissionMode::Default),
            ("acceptEdits", PermissionMode::AcceptEdits),
            ("plan", PermissionMode::Plan),
        ] {
            assert_eq!(mode.as_str(), name);
            let s = load(&with(&format!("mode = \"{name}\"\n")), &Env::default()).expect("loads");
            assert_eq!(s.mode, mode, "{name}");
        }
    }

    #[test]
    fn load_should_read_every_launch_key_when_the_file_sets_them() {
        let s = load(&with(LAUNCH), &Env::default()).expect("loads");
        assert_eq!(s.mode, PermissionMode::AcceptEdits);
        assert_eq!(
            s.control_room.as_deref(),
            Some("org_ops@rooms.chat.example.org")
        );
        assert_eq!(s.capabilities, [Capability::Rooms, Capability::Directory]);
        assert_eq!(
            s.directory_document,
            Some(PathBuf::from("/etc/xat/directory.json"))
        );
        assert_eq!(s.rooms_config, Some(PathBuf::from("/etc/xat/rooms.toml")));
    }

    #[test]
    fn load_should_prefer_the_environment_for_every_launch_key() {
        let env = Env {
            mode: Some("plan".to_owned()),
            control_room: Some("org_lab@rooms.chat.example.org".to_owned()),
            capabilities: Some("directory".to_owned()),
            directory_document: Some("/env/directory.json".to_owned()),
            rooms_config: Some("/env/rooms.toml".to_owned()),
            ..Env::default()
        };
        let s = load(&with(LAUNCH), &env).expect("loads");
        assert_eq!(s.mode, PermissionMode::Plan);
        assert_eq!(
            s.control_room.as_deref(),
            Some("org_lab@rooms.chat.example.org")
        );
        assert_eq!(s.capabilities, [Capability::Directory]);
        assert_eq!(
            s.directory_document,
            Some(PathBuf::from("/env/directory.json"))
        );
        assert_eq!(s.rooms_config, Some(PathBuf::from("/env/rooms.toml")));
    }

    #[test]
    fn load_should_work_from_the_environment_alone_for_the_launch_keys() {
        let env = Env {
            jid: Some("agent@chat.example.org".to_owned()),
            password: Some("pw".to_owned()),
            allowed: Some("alice@chat.example.org".to_owned()),
            mode: Some("plan".to_owned()),
            capabilities: Some("rooms, directory".to_owned()),
            directory_document: Some("/d.json".to_owned()),
            rooms_config: Some("/r.toml".to_owned()),
            ..Env::default()
        };
        let s = Settings::load(None, &env, &reader("")).expect("loads");
        assert_eq!(s.mode, PermissionMode::Plan);
        assert_eq!(s.capabilities, [Capability::Rooms, Capability::Directory]);
    }

    #[rstest]
    #[case("bypassPermissions")]
    #[case("auto")]
    #[case("dontAsk")]
    #[case("Plan")]
    #[case("")]
    #[case("plan ")]
    fn load_should_refuse_a_mode_outside_the_closed_set(#[case] mode: &str) {
        let error = load(&with(&format!("mode = \"{mode}\"\n")), &Env::default());
        if mode.is_empty() {
            // an empty value counts as unset, like the other settings
            assert!(error.is_ok());
        } else {
            assert!(
                matches!(error, Err(ConfigError::Invalid { field: "mode", .. })),
                "{mode:?}: {error:?}"
            );
        }
    }

    #[rstest]
    #[case("ops@rooms.chat.example.org")]
    #[case("org_ops")]
    #[case("org_ops@")]
    #[case("org_ops@rooms.chat.example.org/res")]
    #[case("ORG_ops@rooms.chat.example.org")]
    #[case("org_ops@rooms chat.example.org")]
    #[case("org_ops@a@b")]
    #[case("org_ops-x@rooms.chat.example.org")]
    #[case("org_aaaaaaaaaaaaaaaaaaaaaaaaaaaaa@rooms.chat.example.org")]
    fn load_should_refuse_a_control_room_that_is_not_a_bare_org_room(#[case] room: &str) {
        let error = load(
            &with(&format!("control_room = \"{room}\"\n")),
            &Env::default(),
        );
        assert!(
            matches!(
                error,
                Err(ConfigError::Invalid {
                    field: "control_room",
                    ..
                })
            ),
            "{room:?}: {error:?}"
        );
    }

    #[test]
    fn load_should_accept_a_control_room_of_32_characters() {
        let local = format!("org_{}", "a".repeat(28));
        assert_eq!(local.len(), 32);
        let s = load(
            &with(&format!(
                "control_room = \"{local}@rooms.chat.example.org\"\n"
            )),
            &Env::default(),
        )
        .expect("loads");
        assert!(s.control_room.is_some());
    }

    #[test]
    fn load_should_refuse_an_unknown_capability_and_name_it() {
        let error = load(
            &with("capabilities = [\"rooms\", \"shell\"]\n"),
            &Env::default(),
        );
        match error {
            Err(ConfigError::Invalid {
                field: "capabilities",
                reason,
            }) => assert!(reason.contains("shell"), "{reason}"),
            other => panic!("{other:?}"),
        }
        let env = Env {
            capabilities: Some("rooms,files".to_owned()),
            ..Env::default()
        };
        assert!(matches!(
            load(MINIMAL, &env),
            Err(ConfigError::Invalid {
                field: "capabilities",
                ..
            })
        ));
    }

    #[test]
    fn load_should_keep_each_capability_once_and_in_order() {
        let file = with(&format!(
            "capabilities = [\"directory\", \"rooms\", \"directory\"]\n{}",
            "[directory]\ndocument = \"/d.json\"\n[rooms]\nconfig = \"/r.toml\"\n"
        ));
        let s = load(&file, &Env::default()).expect("loads");
        assert_eq!(s.capabilities, [Capability::Directory, Capability::Rooms]);
    }

    #[test]
    fn load_should_refuse_a_capability_without_what_it_needs() {
        let error = load(&with("capabilities = [\"directory\"]\n"), &Env::default());
        assert!(
            matches!(
                error,
                Err(ConfigError::Invalid {
                    field: "directory.document",
                    ..
                })
            ),
            "{error:?}"
        );
        let error = load(&with("capabilities = [\"rooms\"]\n"), &Env::default());
        assert!(
            matches!(
                error,
                Err(ConfigError::Invalid {
                    field: "rooms.config",
                    ..
                })
            ),
            "{error:?}"
        );
    }

    #[test]
    fn load_should_refuse_an_unknown_key_inside_the_directory_and_rooms_tables() {
        for extra in [
            "[directory]\ndocument = \"/d.json\"\nurl = \"https://example.org/d.json\"\n",
            "[rooms]\nconfig = \"/r.toml\"\ntoken = \"tok-not-allowed\"\n",
            "[nope]\nx = 1\n",
        ] {
            let error = load(&with(extra), &Env::default());
            assert!(
                matches!(error, Err(ConfigError::Parse(_))),
                "{extra}: {error:?}"
            );
            assert!(!error.unwrap_err().to_string().contains("tok-not-allowed"));
        }
    }

    #[test]
    fn load_should_not_echo_a_launch_value_when_the_file_has_a_wrong_type() {
        let error = load(&with("mode = 12345678\n"), &Env::default()).unwrap_err();
        assert!(!error.to_string().contains("12345678"), "{error}");
    }
}
