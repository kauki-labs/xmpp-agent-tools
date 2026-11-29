//! The real admin client against a throwaway Prosody. Skipped unless `XAT_TEST_PROSODY_BIN` points at a `prosody` binary (its
//! `prosodyctl` sits next to it). One test runs every check in order: they share one server, and the checks set
//! `SSL_CERT_FILE`, which is process-wide.

mod common;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use common::*;
use xmpp_agent_provision::{
    Admin, Affiliation, OsSecrets, Provisioner, Secret, Site, XmppAdmin, org_members,
};

fn admin(c2s: u16, user: &str, password: &str) -> XmppAdmin {
    XmppAdmin::new(
        "localhost",
        user,
        Secret::new(password),
        Some(("localhost".into(), c2s)),
    )
}

/// The trust root (`SSL_CERT_FILE`) is set before the runtime starts: changing the environment while worker threads run is unsound.
#[test]
fn the_admin_client_against_a_real_prosody() {
    let Some(bin) = std::env::var_os("XAT_TEST_PROSODY_BIN").map(PathBuf::from) else {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: XAT_TEST_PROSODY_BIN is not set"
        );
        return;
    };
    let pki = shared_pki();
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(checks(bin, pki));
}

async fn checks(bin: PathBuf, pki: &Path) {
    let mut server = Server::new(bin.clone(), pki);
    for (u, pw) in [("provisioner", PW), ("alice", "pw-alice")] {
        server.ctl(&["register", u, "localhost", pw]);
    }
    server.start();
    let c2s = server.c2s;
    let ok = admin(c2s, "provisioner", PW);

    // an account made by add_user can log in with that password
    ok.add_user("bob@localhost", "pw-bob").await.unwrap();
    login(c2s, "bob", "pw-bob").await.expect("bob logs in");
    assert!(login(c2s, "bob", "wrong").await.is_err());
    pass("add_user creates a working account");

    // an existing account is not overwritten
    let e = ok.add_user("bob@localhost", "pw-other").await.unwrap_err();
    assert!(!e.to_string().contains("pw-other"), "{e}");
    login(c2s, "bob", "pw-bob")
        .await
        .expect("bob keeps his password");
    pass("add_user refuses an existing account");

    // delete_user removes it
    ok.delete_user("bob@localhost").await.unwrap();
    assert!(login(c2s, "bob", "pw-bob").await.is_err());
    pass("delete_user removes the account");

    // a non-admin account cannot manage accounts
    let alice = admin(c2s, "alice", "pw-alice");
    assert!(alice.add_user("eve@localhost", "pw-eve").await.is_err());
    assert!(login(c2s, "eve", "pw-eve").await.is_err());
    pass("a non-admin cannot add_user");

    // a wrong admin password fails and the error does not carry it
    let bad = admin(c2s, "provisioner", "not-the-password-xyz");
    let e = bad.add_user("eve@localhost", "pw-eve").await.unwrap_err();
    assert!(!e.to_string().contains("not-the-password-xyz"), "{e}");
    pass("a wrong admin password is an error without the password");

    // instant room: created once, then it exists
    assert!(ok.ensure_room("room@rooms.localhost").await.unwrap());
    assert!(!ok.ensure_room("room@rooms.localhost").await.unwrap());
    pass("ensure_room reports creation once");

    // members-only: member gets in, none keeps out
    ok.add_user("carol@localhost", "pw-carol").await.unwrap();
    let carol = login(c2s, "carol", "pw-carol").await.unwrap();
    assert!(
        carol
            .join_room("room@rooms.localhost", "carol")
            .await
            .is_err(),
        "not yet a member"
    );
    ok.set_affiliation(
        "room@rooms.localhost",
        "carol@localhost",
        Affiliation::Member,
    )
    .await
    .unwrap();
    carol
        .join_room("room@rooms.localhost", "carol")
        .await
        .expect("member joins");
    carol
        .leave_room("room@rooms.localhost", "carol")
        .await
        .unwrap();
    ok.set_affiliation("room@rooms.localhost", "carol@localhost", Affiliation::None)
        .await
        .unwrap();
    assert!(
        carol
            .join_room("room@rooms.localhost", "carol")
            .await
            .is_err(),
        "affiliation none keeps out"
    );
    pass("set_affiliation gates a members-only room");

    // the whole create operation over the real admin
    let site = Site::new("localhost").unwrap();
    let prov = Provisioner::new(ok, OsSecrets, site);
    let org = org_members(&[], "localhost").unwrap();
    let made = prov.create("sbx1", &[], 600, 1_000, &org).await.unwrap();
    login(
        c2s,
        made.jid.split('@').next().unwrap(),
        made.password.expose(),
    )
    .await
    .expect("the created account logs in");
    pass("Provisioner::create over the real admin");

    // the binary, on the same server
    let org = std::env::temp_dir().join(format!("xat-org-{}.json", std::process::id()));
    fs::write(&org, r#"{"c-suite": ["ann"], "observer": []}"#).unwrap();
    let run = |args: &'static [&'static str]| cli(c2s, pki, &org, PW, args);

    let o = run(&["add-human", "--group", "observer", "--user", "bob"]).await;
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let v = json(&o);
    assert_eq!(v["jid"], "obs-bob@localhost");
    assert_eq!(
        (v["host"].as_str(), v["port"].as_u64()),
        (Some("localhost"), Some(c2s.into()))
    );
    login(c2s, local(&v["jid"]), v["password"].as_str().unwrap())
        .await
        .expect("obs-bob logs in");

    let o = run(&["room-create", "plans"]).await;
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    assert_eq!(
        json(&o),
        serde_json::json!({"room": "plans@rooms.localhost", "created": true})
    );
    let o = run(&["room-create", "plans"]).await;
    assert_eq!(json(&o)["created"], false);

    // reconcile: the org members (cs-ann, from the org file) become members of the room, and a second run changes nothing
    let o = run(&["add-human", "--group", "c-suite", "--user", "ann"]).await;
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let v = json(&o);
    assert_eq!(v["jid"], "cs-ann@localhost");
    let ann = login(c2s, "cs-ann", v["password"].as_str().unwrap())
        .await
        .expect("cs-ann logs in");
    assert!(
        ann.join_room("plans@rooms.localhost", "ann").await.is_err(),
        "not a member before reconcile"
    );
    for _ in 0..2 {
        let o = run(&["reconcile", "--group", "plans"]).await;
        assert_eq!((o.code, o.stdout.as_str()), (Some(0), ""), "{}", o.stderr);
        ann.join_room("plans@rooms.localhost", "ann")
            .await
            .expect("a member after reconcile");
        ann.leave_room("plans@rooms.localhost", "ann")
            .await
            .unwrap();
    }

    let o = run(&["add-bot", "--user", "x", "--group", "plans"]).await;
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let v = json(&o);
    assert_eq!(v["jid"], "bot-x@localhost");
    assert_eq!(v["rooms"], serde_json::json!(["plans@rooms.localhost"]));
    let bot = login(c2s, "bot-x", v["password"].as_str().unwrap())
        .await
        .expect("bot-x logs in");
    bot.join_room("plans@rooms.localhost", "x")
        .await
        .expect("the bot is a member");
    bot.leave_room("plans@rooms.localhost", "x").await.unwrap();

    let o = run(&[
        "room-assign",
        "plans",
        "bot-x@localhost",
        "--affiliation",
        "none",
    ])
    .await;
    assert_eq!((o.code, o.stdout.as_str()), (Some(0), ""), "{}", o.stderr);
    assert!(
        bot.join_room("plans@rooms.localhost", "x").await.is_err(),
        "no longer a member"
    );
    let o = run(&["room-assign", "plans", "bot-x@localhost"]).await;
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    bot.join_room("plans@rooms.localhost", "x")
        .await
        .expect("a member again");
    bot.leave_room("plans@rooms.localhost", "x").await.unwrap();

    let o = run(&["delete", "--jid", "bot-x@localhost", "--group", "plans"]).await;
    assert_eq!((o.code, o.stdout.as_str()), (Some(0), ""), "{}", o.stderr);
    assert!(login(c2s, "bot-x", "anything").await.is_err());

    let o = run(&["create", "--id", "a1", "--group", "plans", "--ttl", "600"]).await;
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let v = json(&o);
    assert!(v["jid"].as_str().unwrap().starts_with("sbx-a1-"), "{v}");
    login(c2s, local(&v["jid"]), v["password"].as_str().unwrap())
        .await
        .expect("the sandbox logs in");

    let o = run(&["room-create", "Bad Name"]).await;
    assert_eq!(o.code, Some(2), "{}", o.stderr);
    let o = cli(
        c2s,
        pki,
        &org,
        "not-the-password-xyz",
        &["add-human", "--group", "observer", "--user", "eve"],
    )
    .await;
    assert_eq!(o.code, Some(1));
    assert!(
        !o.stderr.contains("not-the-password-xyz") && !o.stdout.contains("not-the-password-xyz")
    );
    let _ = fs::remove_file(&org);
    pass("the binary: every subcommand, its JSON and its exit codes");

    // a server whose certificate is signed by a CA the process does not trust is refused, and the error holds no password
    let other = std::env::temp_dir().join(format!("xat-prov-untrusted-{}", std::process::id()));
    let _ = fs::remove_dir_all(&other);
    fs::create_dir_all(&other).unwrap();
    make_pki(&other);
    let mut untrusted = Server::new(bin, &other);
    untrusted.ctl(&["register", "provisioner", "localhost", "pw-untrusted-xyz"]);
    untrusted.start();
    let stranger = admin(untrusted.c2s, "provisioner", "pw-untrusted-xyz");
    let e = stranger
        .add_user("eve@localhost", "pw-eve")
        .await
        .unwrap_err();
    assert!(!e.to_string().contains("pw-untrusted-xyz"), "{e}");
    let _ = fs::remove_dir_all(&other);
    pass("an untrusted certificate is refused");
}
