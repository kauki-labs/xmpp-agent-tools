//! End to end, room mode: the real `xmpp-agent` binary with `chat = "rooms"` against a real Prosody, with the scripted fake ACP
//! agent, driven by XMPP clients that play the humans and other agents. Skipped unless `XAT_TEST_PROSODY_BIN` points at a `prosody`
//! binary (its `prosodyctl` sits next to it).
//!
//! The rules under test are those of issue #63: only rooms in `join_rooms` are served; only a message that addresses the agent
//! reaches the model; one ACP session per room; approvals are asked in the room that asked and decided only by an approver's real
//! JID; a room that hides real JIDs leaves the agent silent; a bot-* or sbx-* sender is capped until a human speaks. One test runs
//! every step in order: the steps share one server and one running binary, and `SSL_CERT_FILE` is process-wide. The server harness
//! follows `tests/prosody.rs`.

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;
use xmpp_agent_xmpp::{Config, Event, XmppClient};

const AGENT_BIN: &str = env!("CARGO_BIN_EXE_xmpp-agent");
const FAKE_AGENT: &str = env!("CARGO_BIN_EXE_loop-fake-agent");
const AGENT_JID: &str = "agent@localhost";
/// The agent's nick in every room it joins.
const NICK: &str = "agent";
/// Two rooms that show real JIDs, and one that hides them.
const LAB: &str = "lab@rooms.localhost";
const OPS: &str = "ops@rooms.localhost";
const HIDDEN: &str = "quiet@hidden.localhost";
/// A room the agent is not told to join.
const OTHER: &str = "other@rooms.localhost";
const TURN_CAP: u32 = 2;

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("addr")
        .port()
}

fn run(cmd: &mut Command) {
    let out = cmd
        .output()
        .unwrap_or_else(|e| panic!("cannot run {cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A throwaway CA and a leaf for `localhost`, made with `openssl`. LibreSSL (macOS) and OpenSSL both take these options.
fn make_pki(dir: &Path) {
    fs::write(dir.join("ca.cnf"), "[req]\ndistinguished_name=dn\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n").expect("write");
    fs::write(
        dir.join("leaf.cnf"),
        "basicConstraints=CA:FALSE\nsubjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\nkeyUsage=digitalSignature,keyEncipherment\n",
    )
    .expect("write");
    let ssl = |args: &[&str]| run(Command::new("openssl").args(args).current_dir(dir));
    ssl(&["genrsa", "-out", "ca.key", "2048"]);
    ssl(&[
        "req",
        "-x509",
        "-new",
        "-key",
        "ca.key",
        "-subj",
        "/CN=xat-test-ca",
        "-days",
        "2",
        "-config",
        "ca.cnf",
        "-extensions",
        "ca",
        "-out",
        "ca.pem",
    ]);
    ssl(&["genrsa", "-out", "srv.key", "2048"]);
    ssl(&[
        "req",
        "-new",
        "-key",
        "srv.key",
        "-subj",
        "/CN=localhost",
        "-out",
        "srv.csr",
    ]);
    ssl(&[
        "x509",
        "-req",
        "-in",
        "srv.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "2",
        "-extfile",
        "leaf.cnf",
        "-out",
        "srv.pem",
    ]);
}

fn prosody_config(dir: &Path, c2s: u16) -> String {
    let d = dir.display();
    format!(
        r#"pidfile = "{d}/prosody.pid"
data_path = "{d}/data"
interfaces = {{ "127.0.0.1" }}
admins = {{ }}
modules_enabled = {{ "disco"; "roster"; "saslauth"; "tls"; "ping"; "carbons"; "smacks"; "csi_simple" }}
modules_disabled = {{ "s2s"; "posix" }}
c2s_ports = {{ }}
c2s_direct_tls_ports = {{ {c2s} }}
c2s_require_encryption = true
allow_unencrypted_plain_auth = false
authentication = "internal_hashed"
ssl = {{ key = "{d}/srv.key"; certificate = "{d}/srv.pem" }}
log = {{ info = "{d}/prosody.log" }}
VirtualHost "localhost"
Component "rooms.localhost" "muc"
  restrict_room_creation = false
  muc_room_locking = false
  muc_room_default_public_jids = true
Component "hidden.localhost" "muc"
  restrict_room_creation = false
  muc_room_locking = false
  muc_room_default_public_jids = false
"#
    )
}

struct Server {
    bin: PathBuf,
    dir: PathBuf,
    child: Option<Child>,
    c2s: u16,
}

impl Server {
    fn new(bin: PathBuf) -> Self {
        let dir = std::env::temp_dir().join(format!("xat-agent-rooms-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).expect("dir");
        // The guard exists before anything can fail, so a failed `openssl` still removes the directory.
        let server = Self {
            bin,
            dir,
            child: None,
            c2s: free_port(),
        };
        make_pki(&server.dir);
        server.write_config();
        server
    }

    fn write_config(&self) {
        fs::write(
            self.dir.join("prosody.cfg.lua"),
            prosody_config(&self.dir, self.c2s),
        )
        .expect("write");
    }

    fn ctl(&self, args: &[&str]) {
        let ctl = self.bin.parent().expect("bin dir").join("prosodyctl");
        run(Command::new(ctl)
            .args(args)
            .env("PROSODY_CONFIG", self.dir.join("prosody.cfg.lua")));
    }

    /// Start Prosody. The first start may pick another port when a different process took the one `free_port` returned; a restart
    /// keeps its port, because the binary under test knows it.
    fn start(&mut self, may_change_port: bool) {
        for attempt in 0..3 {
            if self.try_start() {
                return;
            }
            assert!(
                may_change_port && attempt < 2,
                "prosody did not start and listen on port {}",
                self.c2s
            );
            self.stop();
            self.c2s = free_port();
            self.write_config();
        }
    }

    /// True when Prosody itself listens: its process is alive when the port accepts and still alive a moment later.
    fn try_start(&mut self) -> bool {
        let child = Command::new(&self.bin)
            .arg("-F")
            .env("PROSODY_CONFIG", self.dir.join("prosody.cfg.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start prosody");
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        let alive = |s: &mut Self| {
            s.child
                .as_mut()
                .is_some_and(|c| c.try_wait().is_ok_and(|status| status.is_none()))
        };
        while Instant::now() < deadline {
            if !alive(self) {
                return false;
            }
            if TcpStream::connect(("127.0.0.1", self.c2s)).is_ok() {
                std::thread::sleep(Duration::from_millis(300));
                return alive(self);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
        if std::thread::panicking() {
            let log = fs::read_to_string(self.dir.join("prosody.log")).unwrap_or_default();
            let tail: Vec<&str> = log.lines().rev().take(30).collect();
            eprintln!(
                "--- prosody log tail ---\n{}",
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
            let agent_err = fs::read_to_string(self.dir.join("agent.err")).unwrap_or_default();
            eprintln!("--- xmpp-agent stderr ---\n{agent_err}");
            let ops = fs::read_to_string(self.dir.join("ops.jsonl")).unwrap_or_default();
            eprintln!("--- xmpp-agent log ---\n{ops}");
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The real binary, running. Dropping it kills it.
struct Agent {
    child: Child,
}

impl Agent {
    fn start(server: &Server) -> Self {
        let dir = &server.dir;
        fs::write(
            dir.join("agent.toml"),
            format!(
                "jid = \"{AGENT_JID}\"\nserver_host = \"localhost\"\nserver_port = {}\nagent_command = \"{FAKE_AGENT}\"\ncwd = \"{}\"\nallowed = [\"alice@localhost\", \"bot-1@localhost\", \"bot-2@localhost\"]\napprovers = [\"alice@localhost\"]\napproval_timeout_secs = 60\nchat = \"rooms\"\njoin_rooms = [\"{LAB}\", \"{OPS}\", \"{HIDDEN}\"]\nroom_nick = \"{NICK}\"\nroom_rate_limit = 60\nagent_turn_cap = {TURN_CAP}\nlog_path = \"{}\"\n",
                server.c2s,
                dir.display(),
                dir.join("ops.jsonl").display(),
            ),
        )
        .expect("write");
        let stderr = fs::File::create(dir.join("agent.err")).expect("file");
        let child = Command::new(AGENT_BIN)
            .args(["--config", dir.join("agent.toml").to_str().expect("utf8")])
            .env_clear()
            // The loop starts the agent through `env`, which is found on PATH.
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("SSL_CERT_FILE", dir.join("ca.pem"))
            .env("XAT_PASSWORD", "pw-agent")
            .stdout(Stdio::null())
            .stderr(stderr)
            .spawn()
            .expect("start xmpp-agent");
        Self { child }
    }

    /// Send SIGTERM and wait for the exit status.
    fn terminate(&mut self) -> std::process::ExitStatus {
        run(Command::new("kill")
            .arg("-TERM")
            .arg(self.child.id().to_string()));
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "xmpp-agent did not stop after SIGTERM"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn connect(c2s: u16, user: &str) -> (XmppClient, Receiver<Event>) {
    let cfg = Config {
        jid: format!("{user}@localhost"),
        password: format!("pw-{user}"),
        server: Some(("localhost".into(), c2s)),
    };
    XmppClient::connect(cfg)
        .await
        .unwrap_or_else(|e| panic!("connect {user}: {e}"))
}

/// Read events until `f` accepts one. Panics with `what` on a timeout, so a failing step names itself.
async fn expect<T>(
    rx: &mut Receiver<Event>,
    secs: u64,
    what: &str,
    mut f: impl FnMut(&Event) -> Option<T>,
) -> T {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match timeout(left, rx.recv()).await {
            Ok(Some(event)) => {
                if let Some(value) = f(&event) {
                    return value;
                }
            }
            Ok(None) => panic!("{what}: the event channel closed"),
            Err(_) => panic!("{what}: timed out after {secs} s"),
        }
    }
}

/// A message of the agent in `room` (not a correction of an earlier one).
fn from_agent<'a>(event: &'a Event, room: &str) -> Option<&'a str> {
    match event {
        Event::Groupchat {
            room: r,
            nick,
            body,
            replaces: None,
            ..
        } if r == room && nick == NICK => Some(body.as_str()),
        _ => None,
    }
}

/// Every message of the agent in `room` up to and including the first one that satisfies `stop`.
async fn messages_until(
    rx: &mut Receiver<Event>,
    room: &str,
    what: &str,
    stop: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut seen = Vec::new();
    expect(rx, 20, what, |event| {
        let body = from_agent(event, room)?;
        seen.push(body.to_owned());
        stop(body).then_some(())
    })
    .await;
    seen
}

/// Messages the agent sends in `room` within `secs` seconds (none is the point of the call).
async fn agent_messages_within(rx: &mut Receiver<Event>, room: &str, secs: u64) -> Vec<String> {
    let mut seen = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(secs);
    while let Ok(Some(event)) = timeout(
        deadline.saturating_duration_since(tokio::time::Instant::now()),
        rx.recv(),
    )
    .await
    {
        if let Some(body) = from_agent(&event, room) {
            seen.push(body.to_owned());
        }
    }
    seen
}

/// Ask `/status` in `room` until the binary answers: it needs a moment after a start and after a server restart.
async fn wait_until_ready(human: &XmppClient, rx: &mut Receiver<Event>, room: &str, what: &str) {
    // 45 rounds of 2 s: the xmpp crate's own test allows 90 s per client after a restart.
    for _ in 0..45 {
        let _ = human
            .send_groupchat(room, &format!("{NICK}: /status"))
            .await;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while let Ok(Some(event)) = timeout(
            deadline.saturating_duration_since(tokio::time::Instant::now()),
            rx.recv(),
        )
        .await
        {
            if from_agent(&event, room).is_some_and(|body| body.contains("Agent: running")) {
                return;
            }
        }
    }
    panic!("{what}: the agent did not answer /status in {room} in time");
}

/// What a person types to address the agent in a room.
fn to_agent(text: &str) -> String {
    format!("{NICK}: {text}")
}

fn pass(name: &str) {
    eprintln!("PASS {name}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn xmpp_agent_in_rooms_against_a_real_prosody() {
    let Some(bin) = std::env::var_os("XAT_TEST_PROSODY_BIN") else {
        eprintln!(
            "SKIPPED xmpp_agent_in_rooms_against_a_real_prosody: XAT_TEST_PROSODY_BIN is not set, nothing was tested"
        );
        return;
    };
    let mut server = Server::new(PathBuf::from(bin));
    for user in ["agent", "alice", "bob", "bot-1"] {
        server.ctl(&["register", user, "localhost", &format!("pw-{user}")]);
    }
    server.start(true);
    // The throwaway CA is the only trust root this process needs; no system store is touched.
    unsafe { std::env::set_var("SSL_CERT_FILE", server.dir.join("ca.pem")) };
    let (alice, mut alice_rx) = connect(server.c2s, "alice").await;
    let (bob, mut bob_rx) = connect(server.c2s, "bob").await;
    let (bot, mut bot_rx) = connect(server.c2s, "bot-1").await;
    for room in [LAB, OPS, HIDDEN, OTHER] {
        alice.join_room(room, "alice").await.expect("join");
    }
    for room in [LAB, OPS] {
        bob.join_room(room, "bob").await.expect("join");
        bot.join_room(room, "bot-1").await.expect("join");
    }
    let mut agent = Agent::start(&server);
    wait_until_ready(&alice, &mut alice_rx, LAB, "start").await;
    wait_until_ready(&alice, &mut alice_rx, OPS, "start").await;
    pass("the binary joins its rooms and answers /status in each");

    // A message that names the agent is answered in the room it came from, and in no other.
    alice
        .send_groupchat(LAB, &to_agent("hello"))
        .await
        .expect("send");
    let seen = messages_until(&mut alice_rx, LAB, "mention answer", |b| b == "hello").await;
    assert!(
        seen.iter()
            .any(|b| b.starts_with("tool: ") && b.contains("ls")),
        "no tool line in {seen:?}"
    );
    let in_ops = agent_messages_within(&mut alice_rx, OPS, 2).await;
    assert!(
        in_ops.is_empty(),
        "the answer leaked to the other room: {in_ops:?}"
    );
    pass("a mention is answered in its own room only");

    // A message that does not address the agent never reaches the model.
    alice.send_groupchat(LAB, "hello").await.expect("send");
    let silent = agent_messages_within(&mut alice_rx, LAB, 3).await;
    assert!(
        silent.is_empty(),
        "an unaddressed message was answered: {silent:?}"
    );
    pass("a message that does not address the agent is ignored");

    // One session per room: /stop in one room does not touch a turn running in the other.
    alice
        .send_groupchat(LAB, &to_agent("slow"))
        .await
        .expect("send");
    // A room has no typing indication and the slow turn says nothing until it is stopped: give the turn a moment to start.
    tokio::time::sleep(Duration::from_secs(2)).await;
    alice
        .send_groupchat(OPS, &to_agent("hello"))
        .await
        .expect("send");
    messages_until(&mut alice_rx, OPS, "OPS answers while LAB is busy", |b| {
        b == "hello"
    })
    .await;
    alice
        .send_groupchat(LAB, &to_agent("/stop"))
        .await
        .expect("send");
    messages_until(&mut alice_rx, LAB, "stopped", |b| b == "Stopped.").await;
    pass("each room has its own session: /stop in one leaves the other alone");

    // An approval is asked in the room that asked; only an approver's real JID decides it, and a bare 1 counts only while one is pending.
    alice
        .send_groupchat(LAB, &to_agent("ask"))
        .await
        .expect("send");
    let seen = messages_until(&mut alice_rx, LAB, "approval prompt", |b| {
        b.contains("Approval #")
    })
    .await;
    assert!(
        seen.last().is_some_and(|b| b.contains("touch a.txt")),
        "{seen:?}"
    );
    assert!(
        agent_messages_within(&mut alice_rx, OPS, 1)
            .await
            .is_empty(),
        "the approval was asked in the wrong room"
    );
    bob.send_groupchat(LAB, "1").await.expect("send");
    bob.send_groupchat(LAB, &to_agent("1")).await.expect("send");
    assert!(
        agent_messages_within(&mut alice_rx, LAB, 1)
            .await
            .iter()
            .all(|b| b != "allowed:allow"),
        "a stranger approved"
    );
    alice.send_groupchat(OPS, "1").await.expect("send");
    assert!(
        agent_messages_within(&mut alice_rx, LAB, 1)
            .await
            .iter()
            .all(|b| b != "allowed:allow"),
        "an approval in another room decided this one"
    );
    alice.send_groupchat(LAB, "1").await.expect("send");
    messages_until(&mut alice_rx, LAB, "the approver's 1", |b| {
        b == "allowed:allow"
    })
    .await;
    alice.send_groupchat(LAB, "1").await.expect("send");
    assert!(
        agent_messages_within(&mut alice_rx, LAB, 3)
            .await
            .is_empty(),
        "a bare 1 with nothing pending was answered"
    );
    pass("an approval is asked and decided in its own room, by an approver only");

    // A stranger who addresses the agent gets nothing.
    // bob sees every message of the agent in LAB: drop what the earlier steps left in his queue.
    agent_messages_within(&mut bob_rx, LAB, 1).await;
    bob.send_groupchat(LAB, &to_agent("hello"))
        .await
        .expect("send");
    assert!(
        agent_messages_within(&mut bob_rx, LAB, 3).await.is_empty(),
        "a stranger was answered"
    );
    pass("a sender who is not allowed is ignored");

    // A room that hides real JIDs leaves the agent silent, and so does a room it was not told to join.
    alice
        .send_groupchat(HIDDEN, &to_agent("hello"))
        .await
        .expect("send");
    assert!(
        agent_messages_within(&mut alice_rx, HIDDEN, 3)
            .await
            .is_empty(),
        "the agent answered in a room that hides real JIDs"
    );
    alice
        .send_groupchat(OTHER, &to_agent("hello"))
        .await
        .expect("send");
    assert!(
        agent_messages_within(&mut alice_rx, OTHER, 3)
            .await
            .is_empty(),
        "the agent answered in a room it did not join"
    );
    pass("no answer in a room that hides real JIDs or in one that is not configured");

    // A bot-* sender gets TURN_CAP turns in a row; a human message in the room starts the count again.
    agent_messages_within(&mut bot_rx, LAB, 1).await;
    for n in 0..TURN_CAP {
        bot.send_groupchat(LAB, &to_agent("hello"))
            .await
            .expect("send");
        messages_until(&mut bot_rx, LAB, &format!("bot turn {n}"), |b| b == "hello").await;
    }
    bot.send_groupchat(LAB, &to_agent("hello"))
        .await
        .expect("send");
    assert!(
        agent_messages_within(&mut bot_rx, LAB, 3).await.is_empty(),
        "the agent answered past the cap of {TURN_CAP} turns"
    );
    alice
        .send_groupchat(LAB, &to_agent("hello"))
        .await
        .expect("send");
    messages_until(&mut alice_rx, LAB, "the human turn", |b| b == "hello").await;
    bot.send_groupchat(LAB, &to_agent("hello"))
        .await
        .expect("send");
    messages_until(&mut bot_rx, LAB, "a bot turn after a human spoke", |b| {
        b == "hello"
    })
    .await;
    pass("a bot sender is capped until a human speaks");

    // A server restart. Prosody is killed, so its session state is gone: the agent and the clients log in afresh and rejoin their
    // rooms by themselves. A new mention is still answered.
    server.stop();
    expect(&mut alice_rx, 30, "alice sees the drop", |e| {
        matches!(e, Event::Reconnecting).then_some(())
    })
    .await;
    server.start(false);
    expect(&mut alice_rx, 90, "alice reconnects", |e| {
        matches!(e, Event::Reconnected { .. }).then_some(())
    })
    .await;
    wait_until_ready(&alice, &mut alice_rx, LAB, "after the restart").await;
    wait_until_ready(&alice, &mut alice_rx, OPS, "after the restart").await;
    alice
        .send_groupchat(OPS, &to_agent("hello"))
        .await
        .expect("send");
    messages_until(&mut alice_rx, OPS, "answer after the restart", |b| {
        b == "hello"
    })
    .await;
    pass("after a Prosody restart the agent is back in its rooms and answers");

    // SIGTERM stops the binary cleanly, and the log holds no message body.
    let status = agent.terminate();
    assert!(status.success(), "exit status {status}");
    let ops = fs::read_to_string(server.dir.join("ops.jsonl")).expect("ops log");
    assert!(
        !ops.contains("pw-agent") && !ops.contains("allowed:allow") && !ops.contains("hello"),
        "{ops}"
    );
    pass("SIGTERM stops the binary with exit 0 and the log holds no message body");
}
