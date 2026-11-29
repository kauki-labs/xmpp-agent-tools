//! The throwaway Prosody, its certificates and the helpers the tests of this crate share.

#![allow(dead_code)] // each test crate uses a part of this

use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use tokio::time::timeout;
use xmpp_agent_xmpp::{Config, XmppClient};

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub fn run(cmd: &mut Command) {
    let out = cmd
        .output()
        .unwrap_or_else(|e| panic!("cannot run {cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The key identifiers are there because Python 3.13 verifies strictly and refuses a leaf without an authority key identifier.
/// A throwaway CA and a leaf for `localhost`, made with `openssl`. LibreSSL (macOS) and OpenSSL both take these options.
pub fn make_pki(dir: &Path) {
    let p = |n: &str| dir.join(n);
    fs::write(p("ca.cnf"), "[req]\ndistinguished_name=dn\n[dn]\n[ca]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n").unwrap();
    fs::write(p("leaf.cnf"), "basicConstraints=CA:FALSE\nsubjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\nkeyUsage=digitalSignature,keyEncipherment\nauthorityKeyIdentifier=keyid:always\n").unwrap();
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

/// One CA for every test in this process: `SSL_CERT_FILE` is process-wide, so it is set once, here. The throwaway CA is the
/// only trust root the process needs; no system store is touched.
pub fn shared_pki() -> &'static Path {
    static PKI: OnceLock<PathBuf> = OnceLock::new();
    PKI.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("xat-pki-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        make_pki(&dir);
        unsafe { std::env::set_var("SSL_CERT_FILE", dir.join("ca.pem")) };
        dir
    })
}

pub fn prosody_config(dir: &Path, c2s: u16) -> String {
    let d = dir.display();
    format!(
        r#"pidfile = "{d}/prosody.pid"
data_path = "{d}/data"
interfaces = {{ "127.0.0.1" }}
admins = {{ "provisioner@localhost" }}
modules_enabled = {{ "disco"; "roster"; "saslauth"; "tls"; "ping"; "admin_adhoc" }}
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
  restrict_room_creation = true
  muc_room_locking = true
  muc_room_default_persistent = true
  muc_room_default_members_only = true
  muc_room_default_public = false
  muc_room_default_public_jids = false
"#
    )
}

pub struct Server {
    bin: PathBuf,
    dir: PathBuf,
    child: Option<Child>,
    pub c2s: u16,
}

impl Server {
    /// A server whose certificate comes from `pki`.
    pub fn new(bin: PathBuf, pki: &Path) -> Server {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("xat-prov-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        for f in ["srv.key", "srv.pem"] {
            fs::copy(pki.join(f), dir.join(f)).unwrap();
        }
        let c2s = free_port();
        fs::write(dir.join("prosody.cfg.lua"), prosody_config(&dir, c2s)).unwrap();
        Server {
            bin,
            dir,
            child: None,
            c2s,
        }
    }

    pub fn ctl(&self, args: &[&str]) {
        let ctl = self.bin.parent().unwrap().join("prosodyctl");
        run(Command::new(ctl)
            .args(args)
            .env("PROSODY_CONFIG", self.dir.join("prosody.cfg.lua")));
    }

    pub fn start(&mut self) {
        let child = Command::new(&self.bin)
            .arg("-F")
            .env("PROSODY_CONFIG", self.dir.join("prosody.cfg.lua"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start prosody");
        self.child = Some(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(("127.0.0.1", self.c2s)).is_err() {
            assert!(Instant::now() < deadline, "prosody did not listen in time");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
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
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub const PW: &str = "pw-provisioner";

pub fn pass(name: &str) {
    eprintln!("PASS {name}");
}

/// Log in as `user`; `Err` when the server refuses or does not answer in time.
pub async fn login(c2s: u16, user: &str, password: &str) -> Result<XmppClient, String> {
    let cfg = Config {
        jid: format!("{user}@localhost"),
        password: password.into(),
        server: Some(("localhost".into(), c2s)),
    };
    match timeout(Duration::from_secs(10), XmppClient::connect(cfg)).await {
        Ok(Ok((client, mut events))) => {
            tokio::spawn(async move { while events.recv().await.is_some() {} });
            Ok(client)
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("timed out".into()),
    }
}

pub struct Out {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Run the binary against the throwaway server. The trust root goes to the child through its own environment.
pub async fn cli(c2s: u16, pki: &Path, org: &Path, password: &str, args: &[&str]) -> Out {
    let o = tokio::process::Command::new(env!("CARGO_BIN_EXE_xmpp-agent-provision"))
        .args([
            "--domain",
            "localhost",
            "--port",
            &c2s.to_string(),
            "--org-groups",
        ])
        .arg(org)
        .args(args)
        .env_clear()
        .env("XMPP_ADMIN_PASSWORD", password)
        .env("SSL_CERT_FILE", pki.join("ca.pem"))
        .output()
        .await
        .expect("run the binary");
    Out {
        code: o.status.code(),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

pub fn json(o: &Out) -> serde_json::Value {
    serde_json::from_str(&o.stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {:?} / {}", o.stdout, o.stderr))
}

pub fn local(jid: &serde_json::Value) -> &str {
    jid.as_str().unwrap().split('@').next().unwrap()
}
