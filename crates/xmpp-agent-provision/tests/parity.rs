//! The Rust binary and the Python provisioner it replaces, run on the same inputs against two identical throwaway Prosodys, with the
//! results compared: exit codes, the JSON on stdout, and what the server then does (logins, room membership).
//!
//! Needs `XAT_TEST_PROSODY_BIN` (as `prosody.rs`) and `XAT_TEST_ORACLE_PYTHON`, a `python3` that can import `slixmpp`. Without the
//! oracle the test says `NOT COMPARED` on stderr and passes, unless `XAT_REQUIRE_ORACLE` is set, which makes it fail: CI sets it.
//! Values that cannot be equal (a random password, the clock, the epoch in a sandbox name) are compared by shape, and the test
//! prints each such field. `delete` is a known difference: the Rust binary refuses anything but an agent account.

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use common::*;
use serde_json::{Value, json};

const ORACLE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracle");
const ROOM: &str = "plans@rooms.localhost";

#[derive(Clone, Copy, Debug)]
enum Side {
    Rust,
    Python,
}

fn say(text: &str) {
    // straight to stderr: the harness captures `eprintln!` of a passing test
    let _ = writeln!(std::io::stderr(), "{text}");
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// One implementation, one server: the commands run so far and what came of them.
struct Tx<'a> {
    side: Side,
    python: &'a Path,
    pki: &'a Path,
    c2s: u16,
    lines: Vec<String>,
    notes: Vec<&'static str>,
    /// The stderr of the last command, to explain a command that printed nothing and should have.
    last_stderr: String,
}

impl Tx<'_> {
    async fn exec(&self, args: &[&str]) -> Out {
        let org = Path::new(ORACLE_DIR).join("org-groups.json");
        match self.side {
            Side::Rust => cli(self.c2s, self.pki, &org, "pw-provisioner", args).await,
            Side::Python => {
                let mut python = tokio::process::Command::new(self.python);
                if std::env::var_os("XAT_ORACLE_DEBUG").is_some() {
                    // the oracle with slixmpp's debug log, to see why it cannot connect
                    python.args(["-c", "import logging, runpy, sys; logging.basicConfig(level=logging.DEBUG); sys.argv = sys.argv[1:]; runpy.run_path(sys.argv[0], run_name='__main__')"]);
                }
                let o = python
                    .arg(Path::new(ORACLE_DIR).join("xmpp_provision.py"))
                    .args(["--domain", "localhost", "--port", &self.c2s.to_string()])
                    .args(args)
                    .env_clear()
                    .env("XMPP_ADMIN_PASSWORD", "pw-provisioner")
                    .env("SSL_CERT_FILE", self.pki.join("ca.pem"))
                    .output()
                    .await
                    .expect("run the Python oracle");
                Out {
                    code: o.status.code(),
                    stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                    stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
                }
            }
        }
    }

    /// Run a command and record its exit code, whether it complained, and its JSON with the fields that cannot be equal replaced
    /// by their shape. Returns the JSON as printed.
    async fn run(&mut self, args: &[&str], ttl: u64) -> Option<Value> {
        let out = self.exec(args).await;
        self.last_stderr = out.stderr.clone();
        let failed = out.code != Some(0);
        self.lines.push(format!("$ {}", args.join(" ")));
        self.lines.push(format!("  exit {:?}", out.code));
        // stderr is not compared word for word (a Python traceback is not a Rust error line): a failure must say something. On
        // success it is not compared at all: the oracle's Python may print deprecation warnings there (the CI Python does).
        let verdict = match (failed, out.stderr.trim().is_empty()) {
            (true, true) => "EMPTY ON FAILURE",
            (true, false) => "says something",
            (false, _) => "not compared on success",
        };
        self.lines.push(format!("  stderr {verdict}"));
        if out.stdout.trim().is_empty() {
            self.lines.push("  stdout (none)".into());
            return None;
        }
        let raw: Value = serde_json::from_str(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {:?} / {}",
                out.stdout, out.stderr
            )
        });
        let shown = self.normalize(raw.clone(), ttl);
        self.lines.push(format!("  stdout {shown}"));
        Some(raw)
    }

    /// `run` for a command that must print JSON.
    async fn must(&mut self, args: &[&str], ttl: u64) -> Value {
        match self.run(args, ttl).await {
            Some(v) => v,
            None => panic!(
                "{:?}: `{}` printed no JSON; stderr: {}\n{}",
                self.side,
                args.join(" "),
                self.last_stderr,
                self.lines.join("\n")
            ),
        }
    }

    /// The JSON of a result with the random password, the clock and the epoch replaced by their shape.
    fn normalize(&mut self, mut v: Value, ttl: u64) -> Value {
        let Some(map) = v.as_object_mut() else {
            return v;
        };
        if map.get("port").and_then(Value::as_u64) == Some(self.c2s.into()) {
            map.insert("port".into(), json!("<the port of this server>"));
            self.notes
                .push("port (each side has its own server): compared with that server's port");
        }
        if let Some(p) = map.get("password").and_then(Value::as_str) {
            let url_safe = p
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if p.len() == 43 && url_safe {
                map.insert("password".into(), json!("<43 url-safe characters>"));
                self.notes.push("password (random): compared by shape");
            }
        }
        if let Some(at) = map.get("expires_at").and_then(Value::as_u64) {
            if at.abs_diff(now() + ttl) <= 60 {
                map.insert("expires_at".into(), json!("<now + ttl>"));
                self.notes
                    .push("expires_at (clock): compared with now + ttl");
            }
            if let Some(jid) = map.get("jid").and_then(Value::as_str) {
                let stamped = jid.replace(&format!("-{at}@"), "-<expires_at>@");
                map.insert("jid".into(), json!(stamped));
                self.notes
                    .push("epoch in the sandbox name: compared with expires_at");
            }
        }
        v
    }

    fn observe(&mut self, what: &str, result: bool) {
        self.lines.push(format!("  server: {what} = {result}"));
    }

    async fn can_login(&mut self, jid: &Value, password: &Value) -> bool {
        let user = jid.as_str().unwrap().split('@').next().unwrap();
        login(self.c2s, user, password.as_str().unwrap())
            .await
            .is_ok()
    }
}

/// The same commands for both implementations, with what the server does after each.
async fn scenario(tx: &mut Tx<'_>) {
    let human = tx
        .must(&["add-human", "--group", "observer", "--user", "bob"], 0)
        .await;
    let ok = tx.can_login(&human["jid"], &human["password"]).await;
    tx.observe("the human logs in", ok);

    let created = tx.must(&["room-create", "plans"], 0).await;
    assert_eq!(created["room"], ROOM);
    tx.run(&["room-create", "plans"], 0).await;

    // reconcile: the org member (cs-ann, from the org file) cannot join the members-only room before and can after; a second run
    // changes nothing
    let ann = tx
        .must(&["add-human", "--group", "c-suite", "--user", "ann"], 0)
        .await;
    let ann_client = login(tx.c2s, "cs-ann", ann["password"].as_str().unwrap()).await;
    if let Ok(c) = &ann_client {
        let before = c.join_room(ROOM, "ann").await.is_err();
        tx.observe("an org member cannot join before reconcile", before);
        assert!(
            before,
            "the scenario expects the org member to be refused before reconcile"
        );
    }
    for round in ["first", "second"] {
        tx.run(&["reconcile", "--group", "plans"], 0).await;
        if let Ok(c) = &ann_client {
            let after = c.join_room(ROOM, "ann").await.is_ok();
            tx.observe(
                &format!("an org member can join after the {round} reconcile"),
                after,
            );
            assert!(
                after,
                "the scenario expects the org member in after the {round} reconcile"
            );
            let _ = c.leave_room(ROOM, "ann").await;
        }
    }

    let bot = tx
        .must(&["add-bot", "--user", "x", "--group", "plans"], 0)
        .await;
    let client = login(tx.c2s, "bot-x", bot["password"].as_str().unwrap()).await;
    let joined = match &client {
        Ok(c) => c.join_room(ROOM, "x").await.is_ok(),
        Err(_) => false,
    };
    tx.observe(
        "the bot logs in and joins its room",
        client.is_ok() && joined,
    );
    if let Ok(c) = &client {
        let _ = c.leave_room(ROOM, "x").await;
    }

    let sandbox = tx
        .must(
            &["create", "--id", "a1", "--group", "plans", "--ttl", "600"],
            600,
        )
        .await;
    let ok = tx.can_login(&sandbox["jid"], &sandbox["password"]).await;
    tx.observe("the sandbox account logs in", ok);

    tx.run(
        &[
            "room-assign",
            "plans",
            "bot-x@localhost",
            "--affiliation",
            "none",
        ],
        0,
    )
    .await;
    if let Ok(c) = &client {
        let blocked = c.join_room(ROOM, "x").await.is_err();
        tx.observe("affiliation none keeps the bot out", blocked);
    }
    tx.run(&["room-assign", "plans", "bot-x@localhost"], 0)
        .await;
    if let Ok(c) = &client {
        let back = c.join_room(ROOM, "x").await.is_ok();
        tx.observe("member lets the bot in again", back);
        let _ = c.leave_room(ROOM, "x").await;
    }
    tx.run(&["reconcile", "--group", "plans"], 0).await;

    tx.run(
        &["delete", "--jid", "bot-x@localhost", "--group", "plans"],
        0,
    )
    .await;
    let gone = login(tx.c2s, "bot-x", bot["password"].as_str().unwrap())
        .await
        .is_err();
    tx.observe("the deleted bot cannot log in", gone);

    // input both refuse, with the exit code each gives
    for args in [
        &["room-create", "Bad Name"][..],
        &["room-create", "org_x"],
        &["room-create", "_x"],
        &["room-assign", "plans", "cs-ann@localhost"],
        &["room-assign", "plans", "bot-a@other.example"],
        &[
            "room-assign",
            "plans",
            "bot-a@localhost",
            "--affiliation",
            "owner",
        ],
        &["create", "--id", "A!", "--group", "plans"],
        &["create", "--id", "a2", "--group", "Bad Group"],
        &["create", "--id", "a2", "--ttl", "0"],
        &["create", "--id", "a2", "--ttl", "90000"],
        &["add-human", "--group", "ceo", "--user", "ann"],
        &["add-human", "--group", "observer", "--user", "A b"],
        &["add-bot", "--user", "a"],
        &["add-bot", "--user", "a b", "--group", "plans"],
        &["nope"],
    ] {
        tx.run(args, 0).await;
    }
}

async fn transcript(
    side: Side,
    bin: &Path,
    python: &Path,
    pki: &Path,
) -> (Vec<String>, Vec<&'static str>) {
    let mut server = Server::new(bin.to_path_buf(), pki);
    server.ctl(&["register", "provisioner", "localhost", "pw-provisioner"]);
    server.start();
    let mut tx = Tx {
        side,
        python,
        pki,
        c2s: server.c2s,
        lines: Vec::new(),
        notes: Vec::new(),
        last_stderr: String::new(),
    };
    scenario(&mut tx).await;
    (tx.lines, tx.notes)
}

#[test]
fn the_rust_binary_and_the_python_provisioner_agree() {
    let Some(bin) = std::env::var_os("XAT_TEST_PROSODY_BIN").map(PathBuf::from) else {
        say(
            "SKIPPED the_rust_binary_and_the_python_provisioner_agree: XAT_TEST_PROSODY_BIN is not set",
        );
        return;
    };
    let Some(python) = std::env::var_os("XAT_TEST_ORACLE_PYTHON").map(PathBuf::from) else {
        let why =
            "NOT COMPARED: XAT_TEST_ORACLE_PYTHON is not set, so the Python oracle did not run";
        say(why);
        assert!(std::env::var_os("XAT_REQUIRE_ORACLE").is_none(), "{why}");
        return;
    };
    let pki = shared_pki(); // the trust root is set before the runtime starts
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (rust, notes) = runtime.block_on(transcript(Side::Rust, &bin, &python, pki));
    let (python_lines, _) = runtime.block_on(transcript(Side::Python, &bin, &python, pki));
    let mut notes = notes;
    notes.sort_unstable();
    notes.dedup();
    for n in &notes {
        say(&format!("COMPARED BY SHAPE: {n}"));
    }
    say(
        "KNOWN DIFFERENCE, not run on the oracle: delete refuses anything but an agent account (the Python deletes any account)",
    );
    assert_eq!(
        rust,
        python_lines,
        "the Rust binary and the Python oracle differ\n--- rust\n{}\n--- python\n{}",
        rust.join("\n"),
        python_lines.join("\n")
    );
    say(&format!(
        "PASS parity: {} lines of transcript are identical",
        rust.len()
    ));
}
