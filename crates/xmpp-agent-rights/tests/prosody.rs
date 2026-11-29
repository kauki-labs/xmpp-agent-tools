//! The affiliation lookup and the whole service against a throwaway Prosody. Skipped unless `XAT_TEST_PROSODY_BIN` points at a
//! `prosody` binary (its `prosodyctl` sits next to it). One test runs every check: they share one server, and the trust root
//! (`SSL_CERT_FILE`) is process-wide.

use std::fs;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose,
};
use xmpp_agent_provision::{Admin, OsSecrets, Provisioner, Secret, Site, XmppAdmin};
use xmpp_agent_rights::{
    Affiliations, BackendErrorKind, FakeAudit, ProvisionerBackend, Request, RoomAffiliation,
    Service, ServiceConfig, StaticTokenVerifier, XmppAffiliations, XmppSession,
};

const PW: &str = "pw-provisioner";
const ROOM: &str = "org_control@rooms.localhost";
const BOSS: &str = "provisioner@localhost";
const STRANGER: &str = "stranger@localhost";
const BOSS_TOKEN: &str = "tok-boss-0123456789ab";
const STRANGER_TOKEN: &str = "tok-stranger-0123456789";

fn pass(name: &str) {
    eprintln!("PASS {name}");
}

/// A throwaway CA and a leaf for `localhost` in `dir`; `SSL_CERT_FILE` trusts the CA, and nothing else. The variable is process-wide, so
/// it is set before the runtime starts.
fn make_pki(dir: &Path) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::new()).unwrap();
    ca.distinguished_name
        .push(DnType::CommonName, "xat-test-ca");
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let leaf_key = KeyPair::generate().unwrap();
    let mut leaf = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    let issuer = rcgen::Issuer::new(ca, ca_key);
    let leaf_cert = leaf.signed_by(&leaf_key, &issuer).unwrap();
    fs::write(dir.join("ca.pem"), ca_cert.pem()).unwrap();
    fs::write(dir.join("srv.pem"), leaf_cert.pem()).unwrap();
    fs::write(dir.join("srv.key"), leaf_key.serialize_pem()).unwrap();
    unsafe { std::env::set_var("SSL_CERT_FILE", dir.join("ca.pem")) };
}

struct Server {
    bin: PathBuf,
    dir: PathBuf,
    child: Option<Child>,
    c2s: u16,
}

impl Server {
    fn new(bin: PathBuf) -> Self {
        let dir = std::env::temp_dir().join(format!("xat-rights-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("data")).unwrap();
        make_pki(&dir);
        let c2s = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let d = dir.display();
        fs::write(
            dir.join("prosody.cfg.lua"),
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
"#
            ),
        )
        .unwrap();
        Self {
            bin,
            dir,
            child: None,
            c2s,
        }
    }

    fn ctl(&self, args: &[&str]) {
        let out = Command::new(self.bin.parent().unwrap().join("prosodyctl"))
            .args(args)
            .env("PROSODY_CONFIG", self.dir.join("prosody.cfg.lua"))
            .output()
            .expect("run prosodyctl");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn start(&mut self) {
        self.child = Some(
            Command::new(&self.bin)
                .arg("-F")
                .env("PROSODY_CONFIG", self.dir.join("prosody.cfg.lua"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start prosody"),
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(("127.0.0.1", self.c2s)).is_err() {
            assert!(Instant::now() < deadline, "prosody did not listen in time");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn session(c2s: u16) -> XmppSession {
    XmppSession::new(
        "localhost",
        "provisioner",
        Secret::new(PW),
        Some(("localhost".into(), c2s)),
    )
}

fn admin(c2s: u16) -> XmppAdmin {
    XmppAdmin::new(
        "localhost",
        "provisioner",
        Secret::new(PW),
        Some(("localhost".into(), c2s)),
    )
}

fn post(token: &str, name: &str) -> Request {
    Request {
        method: "POST".to_owned(),
        path: "/v1/rooms".to_owned(),
        authorization: Some(format!("Bearer {token}")),
        body: format!(r#"{{"name":"{name}"}}"#),
    }
}

#[test]
fn the_service_against_a_real_prosody() {
    let Some(bin) = std::env::var_os("XAT_TEST_PROSODY_BIN").map(PathBuf::from) else {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: XAT_TEST_PROSODY_BIN is not set"
        );
        return;
    };
    let mut server = Server::new(bin);
    server.ctl(&["register", "provisioner", "localhost", PW]);
    server.start();
    let c2s = server.c2s;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(checks(c2s));
}

async fn checks(c2s: u16) {
    // the control room, owned by the admin account that makes it
    let provisioner = Provisioner::new(admin(c2s), OsSecrets, Site::new("localhost").unwrap());
    let made = provisioner.room_create("org_control", true).await.unwrap();
    assert_eq!(made.room, ROOM);

    let lookup = XmppAffiliations::new(session(c2s));
    assert_eq!(
        lookup.affiliation(ROOM, BOSS).await,
        Ok(RoomAffiliation::Owner)
    );
    pass("the owner of the room is an owner");
    assert_eq!(
        lookup.affiliation(ROOM, STRANGER).await,
        Ok(RoomAffiliation::None)
    );
    pass("a stranger holds nothing");
    let missing = lookup
        .affiliation("nosuch@rooms.localhost", BOSS)
        .await
        .expect_err("a room that does not exist");
    assert_eq!(missing.kind, BackendErrorKind::NotFound);
    pass("an unknown room is an error, not an affiliation");

    // the whole service: token, affiliation lookup, provisioner, audit
    let audit = Arc::new(FakeAudit::default());
    let service = Service::new(
        ServiceConfig {
            control_room: ROOM.to_owned(),
            domain: "localhost".to_owned(),
        },
        Arc::new(
            StaticTokenVerifier::default()
                .with(BOSS_TOKEN, BOSS)
                .with(STRANGER_TOKEN, STRANGER),
        ),
        Arc::new(XmppAffiliations::new(session(c2s))),
        Arc::new(ProvisionerBackend::new(Provisioner::new(
            admin(c2s),
            OsSecrets,
            Site::new("localhost").unwrap(),
        ))),
        audit.clone(),
    )
    .unwrap();
    let first = service.handle(&post(BOSS_TOKEN, "lab")).await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert!(first.body.contains(r#""created":true"#), "{}", first.body);
    let second = service.handle(&post(BOSS_TOKEN, "lab")).await;
    assert_eq!(second.status, 200, "{}", second.body);
    assert!(
        second.body.contains(r#""created":false"#),
        "{}",
        second.body
    );
    pass("an owner creates a room, and creates it again");

    let refused = service.handle(&post(STRANGER_TOKEN, "intruder")).await;
    assert_eq!(refused.status, 403, "{}", refused.body);
    assert!(
        admin(c2s)
            .ensure_room("intruder@rooms.localhost")
            .await
            .unwrap(),
        "the refused call must not have created the room"
    );
    pass("a stranger is refused and creates nothing");

    let text = format!("{:?}", audit.entries());
    assert!(!text.contains(BOSS_TOKEN) && !text.contains(PW), "{text}");
    pass("the audit holds no token and no password");
}
