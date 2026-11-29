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

/// A command line with the epoch of a sandbox account name replaced: `sbx-<id>-<epoch>@host` names the clock of its own run.
fn without_epoch(line: &str) -> String {
    line.split(' ')
        .map(|word| match word.split_once('@') {
            Some((local, host)) if local.starts_with("sbx-") => {
                let (stem, epoch) = local.rsplit_once('-').unwrap_or((local, ""));
                if !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()) {
                    format!("{stem}-<epoch>@{host}")
                } else {
                    word.to_string()
                }
            }
            _ => word.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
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
        self.lines
            .push(format!("$ {}", without_epoch(&args.join(" "))));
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

/// The edges of every limit, the paths that need `--allow-org-prefix` or an `sbx-` account, and what the server does with an account
/// that exists already.
async fn boundaries_and_more(tx: &mut Tx<'_>, human: &Value, sandbox: &Value) {
    let id40 = "b".repeat(40);
    let id41 = "b".repeat(41);
    let name32 = "n".repeat(32);
    let name33 = "n".repeat(33);
    let group32 = format!("g{}", "r".repeat(31));
    let group33 = format!("g{}", "r".repeat(32));

    // ttl: 1 and 86400 pass, 86401 does not (0 and 90000 are in the refusals below)
    tx.run(
        &["create", "--id", "t1", "--group", "plans", "--ttl", "1"],
        1,
    )
    .await;
    tx.run(
        &[
            "create", "--id", "t86400", "--group", "plans", "--ttl", "86400",
        ],
        86400,
    )
    .await;
    tx.run(
        &[
            "create", "--id", "t86401", "--group", "plans", "--ttl", "86401",
        ],
        0,
    )
    .await;
    // the id: 40 characters pass, 41 do not
    tx.run(
        &["create", "--id", &id40, "--group", "plans", "--ttl", "60"],
        60,
    )
    .await;
    tx.run(
        &["create", "--id", &id41, "--group", "plans", "--ttl", "60"],
        0,
    )
    .await;
    // a group: 32 characters pass (the room is made on demand), 33 do not
    tx.run(
        &[
            "create", "--id", "grp32", "--group", &group32, "--ttl", "60",
        ],
        60,
    )
    .await;
    tx.run(
        &[
            "create", "--id", "grp33", "--group", &group33, "--ttl", "60",
        ],
        0,
    )
    .await;
    // a user name: 32 pass, 33 do not
    tx.run(&["add-human", "--group", "observer", "--user", &name32], 0)
        .await;
    tx.run(&["add-human", "--group", "observer", "--user", &name33], 0)
        .await;
    tx.run(&["add-bot", "--user", &name32, "--group", "plans"], 0)
        .await;
    tx.run(&["add-bot", "--user", &name33, "--group", "plans"], 0)
        .await;

    // an account that exists already: both fail, and the first password still works
    tx.run(&["add-human", "--group", "observer", "--user", "bob"], 0)
        .await;
    let still = tx.can_login(&human["jid"], &human["password"]).await;
    tx.observe(
        "the first password of an existing account still works",
        still,
    );
    let y = tx
        .must(&["add-bot", "--user", "y", "--group", "plans"], 0)
        .await;
    tx.run(&["add-bot", "--user", "y", "--group", "plans"], 0)
        .await;
    let still = tx.can_login(&y["jid"], &y["password"]).await;
    tx.observe(
        "the first bot password still works after a second add-bot",
        still,
    );

    // the org prefix: a room, and a member of it, only with the flag
    tx.run(&["room-create", "org_x", "--allow-org-prefix"], 0)
        .await;
    tx.run(&["room-create", "org_x", "--allow-org-prefix"], 0)
        .await;
    tx.run(&["room-assign", "org_x", "bot-y@localhost"], 0)
        .await;
    tx.run(
        &[
            "room-assign",
            "org_x",
            "bot-y@localhost",
            "--allow-org-prefix",
        ],
        0,
    )
    .await;
    let y_client = login(tx.c2s, "bot-y", y["password"].as_str().unwrap()).await;
    if let Ok(c) = &y_client {
        let joined = c.join_room("org_x@rooms.localhost", "y").await.is_ok();
        tx.observe(
            "a member of an org room, assigned with the flag, joins it",
            joined,
        );
        let _ = c.leave_room("org_x@rooms.localhost", "y").await;
    }

    // a sandbox account: assigned to a room, then deleted
    let sbx = sandbox["jid"].as_str().unwrap().to_string();
    tx.run(&["room-assign", "plans", &sbx], 0).await;
    tx.run(&["delete", "--jid", &sbx, "--group", "plans"], 0)
        .await;
    let gone = !tx.can_login(&sandbox["jid"], &sandbox["password"]).await;
    tx.observe("the deleted sandbox account cannot log in", gone);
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

    boundaries_and_more(tx, &human, &sandbox).await;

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

/// The oracle is the only copy of the script's behaviour once infra drops it, so changing it must be deliberate: update this hash in
/// the same commit and say why. Compute it with `openssl dgst -sha256 -r crates/xmpp-agent-provision/tests/oracle/xmpp_provision.py`.
const ORACLE_SHA256: &str = "6eb03b2ed097d826f6b68f52cf63897d0761c184a41c322551c02e8d513c8238";

/// SHA-256 (FIPS 180-4) of `data`, in lowercase hex. Written here because the Nix test sandbox has no `openssl` and the pin must not
/// need a new dependency.
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for block in msg.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    h.iter().map(|word| format!("{word:08x}")).collect()
}

#[test]
fn sha256_hex_should_match_the_published_test_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    // 56 bytes: the padding needs a second block
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn the_oracle_should_be_the_pinned_file() {
    let bytes = std::fs::read(Path::new(ORACLE_DIR).join("xmpp_provision.py")).unwrap();
    assert_eq!(
        sha256_hex(&bytes),
        ORACLE_SHA256,
        "the oracle changed: if that is deliberate, update ORACLE_SHA256 and say why in the commit"
    );
}

#[test]
fn without_epoch_should_replace_only_the_epoch_of_a_sandbox_account() {
    assert_eq!(
        without_epoch("delete --jid sbx-a1-1795976994@localhost --group plans"),
        "delete --jid sbx-a1-<epoch>@localhost --group plans"
    );
    for same in [
        "room-assign plans bot-x@localhost",
        "delete --jid sbx-a1-x@localhost",
        "create --id a1 --ttl 600",
        "room-assign plans sbx-a1@localhost",
    ] {
        assert_eq!(without_epoch(same), same);
    }
}
