//! The command line of `xmpp-agent-provision`: the subcommands, flags and exit codes of the Python provisioner it replaces
//! (`scripts/xmpp-provision/xmpp_provision.py` of the infra repository), as pure functions over a [`Provisioner`].
//!
//! Exit codes: 0 on success; 2 for a usage error, and for a bad `room-create` or `room-assign` argument; 1 for every other failure.
//! The admin password comes from the environment (`XMPP_ADMIN_PASSWORD`) or a file (`XMPP_ADMIN_PASSWORD_FILE`), never from argv,
//! and appears in no output and no error.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};

use crate::admin::{Admin, Affiliation};
use crate::error::{Invalid, ProvisionError};
use crate::names::{OrgMembers, assign_target, org_members, room_jid};
use crate::ops::{Provisioner, Site};
use crate::secrets::{Secret, Secrets};

/// Per-run XMPP accounts and rooms on Prosody.
#[derive(Debug, Parser, PartialEq, Eq)]
#[command(
    name = "xmpp-agent-provision",
    version,
    after_help = "Environment:\n  XMPP_DOMAIN                the domain (same as --domain); required, there is no default\n  XMPP_ORG_GROUPS_FILE       the org groups file (same as --org-groups); required by create, add-bot and reconcile, there is no default\n  XMPP_ADMIN_PASSWORD        the password of provisioner@<domain>\n  XMPP_ADMIN_PASSWORD_FILE   a file with that password instead; only its owner may read it; set one of the two\n\nThe password is never taken from the command line and never printed."
)]
pub struct Cli {
    /// The XMPP domain. The admin account is `provisioner@<domain>`.
    #[arg(long, env = "XMPP_DOMAIN", value_name = "DOMAIN (or env XMPP_DOMAIN)")]
    pub domain: String,
    /// Port of the direct-TLS endpoint on the domain's host.
    #[arg(long, default_value_t = 5223)]
    pub port: u16,
    /// JSON file `{"c-suite": [names], "observer": [names]}`: the org members of every sandbox and bot room. Required by `create`,
    /// `add-bot` and `reconcile`, which are the only commands that read it. There is no default.
    #[arg(long, env = "XMPP_ORG_GROUPS_FILE")]
    pub org_groups: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

/// The affiliations `room-assign` can set: never admin or owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AffiliationArg {
    Member,
    None,
}

/// A subcommand.
#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// A sandbox account that expires. Prints JSON with the JID, the password and the rooms.
    Create {
        #[arg(long)]
        id: String,
        #[arg(long = "group")]
        groups: Vec<String>,
        #[arg(long, default_value_t = 3600, allow_negative_numbers = true)]
        ttl: i64,
    },
    /// An org human account `cs-<name>` or `obs-<name>`, without expiry.
    AddHuman {
        #[arg(long, value_parser = ["c-suite", "observer"])]
        group: String,
        #[arg(long)]
        user: String,
    },
    /// A bot account `bot-<name>`, a member of those rooms only.
    AddBot {
        #[arg(long)]
        user: String,
        #[arg(long = "group")]
        groups: Vec<String>,
    },
    /// Make the org members members of those rooms.
    Reconcile {
        #[arg(long = "group")]
        groups: Vec<String>,
    },
    /// Remove an agent account from those rooms and delete it.
    Delete {
        #[arg(long)]
        jid: String,
        #[arg(long = "group")]
        groups: Vec<String>,
    },
    /// Make the room exist. Prints JSON with the room and whether this call created it.
    RoomCreate {
        name: String,
        #[arg(long)]
        allow_org_prefix: bool,
    },
    /// Make an agent account a member of a room, or remove it.
    RoomAssign {
        name: String,
        jid: String,
        #[arg(long, value_enum, default_value_t = AffiliationArg::Member)]
        affiliation: AffiliationArg,
        #[arg(long)]
        allow_org_prefix: bool,
    },
}

impl Command {
    /// Whether the command reads the org groups file.
    pub fn needs_org(&self) -> bool {
        matches!(
            self,
            Self::Create { .. } | Self::AddBot { .. } | Self::Reconcile { .. }
        )
    }
}

/// Run one command. The answer is the JSON line to print, if the command prints one.
pub async fn run<A: Admin, S: Secrets>(
    command: &Command,
    prov: &Provisioner<A, S>,
    org: &OrgMembers,
    now: u64,
    domain: &str,
    port: u16,
) -> Result<Option<String>, ProvisionError> {
    let endpoint = |mut v: serde_json::Value| {
        v["host"] = domain.into();
        v["port"] = port.into();
        v
    };
    let line = |v: serde_json::Value| Some(v.to_string());
    match command {
        Command::Create { id, groups, ttl } => {
            // a negative ttl is out of range: 0 is refused the same way
            let ttl = u64::try_from(*ttl).unwrap_or(0);
            let c = prov.create(id, &strs(groups), ttl, now, org).await?;
            Ok(line(endpoint(serde_json::json!({
                "jid": c.jid,
                "password": c.password.expose(),
                "expires_at": c.expires_at,
                "rooms": c.rooms,
            }))))
        }
        Command::AddHuman { group, user } => {
            let h = prov.add_human(group, user).await?;
            Ok(line(endpoint(
                serde_json::json!({"jid": h.jid, "password": h.password.expose()}),
            )))
        }
        Command::AddBot { user, groups } => {
            let b = prov.add_bot(user, &strs(groups), org).await?;
            Ok(line(endpoint(serde_json::json!({
                "jid": b.jid,
                "password": b.password.expose(),
                "rooms": b.rooms,
            }))))
        }
        Command::Reconcile { groups } => {
            prov.reconcile(&strs(groups), org).await?;
            Ok(None)
        }
        Command::Delete { jid, groups } => {
            prov.delete(jid, &strs(groups)).await?;
            Ok(None)
        }
        Command::RoomCreate {
            name,
            allow_org_prefix,
        } => {
            let r = prov.room_create(name, *allow_org_prefix).await?;
            Ok(line(
                serde_json::json!({"room": r.room, "created": r.created}),
            ))
        }
        Command::RoomAssign {
            name,
            jid,
            affiliation,
            allow_org_prefix,
        } => {
            let affiliation = match affiliation {
                AffiliationArg::Member => Affiliation::Member,
                AffiliationArg::None => Affiliation::None,
            };
            prov.room_assign(name, jid, affiliation, *allow_org_prefix)
                .await?;
            Ok(None)
        }
    }
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

/// The arguments of `room-create` and `room-assign`, checked before the password is read or anything connects: the Python refused them
/// in its argument parser, with exit code 2. Other commands pass.
pub fn precheck(command: &Command, site: &Site) -> Result<(), Invalid> {
    match command {
        Command::RoomCreate {
            name,
            allow_org_prefix,
        } => room_jid(name, site.muc(), *allow_org_prefix).map(|_| ()),
        Command::RoomAssign {
            name,
            jid,
            allow_org_prefix,
            ..
        } => {
            room_jid(name, site.muc(), *allow_org_prefix)?;
            assign_target(site.domain(), jid).map(|_| ())
        }
        _ => Ok(()),
    }
}

/// The exit code of a failed command: 2 for a bad `room-create` or `room-assign` argument (the Python rejected those in its argument
/// parser), 1 for everything else.
pub fn exit_code(command: &Command, error: &ProvisionError) -> u8 {
    let room = matches!(
        command,
        Command::RoomCreate { .. } | Command::RoomAssign { .. }
    );
    if room && matches!(error, ProvisionError::Invalid(_)) {
        2
    } else {
        1
    }
}

/// The seconds since 1970 of `now`. A clock before 1970 is an error: a sandbox created at 0 would expire at once.
pub fn epoch_seconds(now: std::time::SystemTime) -> Result<u64, String> {
    now.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| {
            "the system clock is before 1970; refusing to set an expiry from it".to_string()
        })
}

/// Why a secret file was refused although the operating system let us open it: group or other can read it.
#[derive(Debug)]
struct TooOpen;

impl std::fmt::Display for TooOpen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("readable by group or other")
    }
}

impl std::error::Error for TooOpen {}

/// The text of a secret file. A file that group or other can read is refused, as `ssh` refuses such a key. The file is opened once
/// and the check is made on the open handle, so the file checked is the file read.
pub fn read_secret_file(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                TooOpen,
            ));
        }
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// The org members from the text of the org groups file.
pub fn load_org(json: &str, domain: &str) -> Result<OrgMembers, String> {
    let bad = |why: &str| format!("org groups file: {why}");
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| bad(&format!("not JSON ({e})")))?;
    let object = value
        .as_object()
        .ok_or_else(|| bad("expected an object of group names to lists of names"))?;
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for (group, names) in object {
        let names = names
            .as_array()
            .ok_or_else(|| bad("every group needs a list of names"))?
            .iter()
            .map(|n| n.as_str().ok_or_else(|| bad("a name must be a string")))
            .collect::<Result<Vec<_>, _>>()?;
        groups.push((group, names));
    }
    let groups: Vec<(&str, &[&str])> = groups.iter().map(|(g, n)| (*g, n.as_slice())).collect();
    org_members(&groups, domain).map_err(|e| bad(&e.to_string()))
}

const PASSWORD: &str = "XMPP_ADMIN_PASSWORD";
const PASSWORD_FILE: &str = "XMPP_ADMIN_PASSWORD_FILE";

/// The admin password from the environment or a file. `var` reads an environment variable and `read` a file; the error names the
/// variable, never a value.
pub fn admin_password(
    var: impl Fn(&str) -> Option<String>,
    read: impl Fn(&Path) -> std::io::Result<String>,
) -> Result<Secret, String> {
    let secret = |text: String, source: &str| {
        if text.is_empty() {
            Err(format!("{source} is empty"))
        } else {
            Ok(Secret::new(text))
        }
    };
    match (var(PASSWORD), var(PASSWORD_FILE)) {
        (Some(_), Some(_)) => Err(format!("set only one of {PASSWORD} and {PASSWORD_FILE}")),
        (Some(text), None) => secret(text, PASSWORD),
        (None, Some(path)) => {
            let text = read(Path::new(&path)).map_err(|e| {
                // the refusal of `read_secret_file` and the operating system's own "permission denied" need different advice
                let why = if e.get_ref().is_some_and(|inner| inner.is::<TooOpen>()) {
                    "the file must be readable by its owner only, not by group or other".to_string()
                } else {
                    e.kind().to_string()
                };
                format!("cannot read the file named by {PASSWORD_FILE} ({why})")
            })?;
            let text = text.strip_suffix('\n').unwrap_or(&text);
            let text = text.strip_suffix('\r').unwrap_or(text);
            secret(text.to_string(), PASSWORD_FILE)
        }
        (None, None) => Err(format!("set {PASSWORD} or {PASSWORD_FILE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::admin::Affiliation;
    use crate::fake::{Call, FakeAdmin};
    use crate::ops::Site;
    use crate::secrets::Secret;

    struct Fixed;
    impl Secrets for Fixed {
        fn password(&self) -> Secret {
            Secret::new("pw-fixed-abc")
        }
    }

    const DOM: &str = "chat.example.org";

    fn prov() -> Provisioner<FakeAdmin, Fixed> {
        Provisioner::new(FakeAdmin::default(), Fixed, Site::new(DOM).unwrap())
    }

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(
            ["xmpp-agent-provision", "--domain", DOM]
                .into_iter()
                .chain(args.iter().copied()),
        )
    }

    fn command(args: &[&str]) -> Command {
        parse(args).unwrap().command
    }

    async fn out(args: &[&str]) -> Result<Option<String>, ProvisionError> {
        let org = org_members(&[("c-suite", &["ann"])], DOM).unwrap();
        run(&command(args), &prov(), &org, 1_000, DOM, 5223).await
    }

    fn json(line: Option<String>) -> serde_json::Value {
        serde_json::from_str(&line.expect("a JSON line")).unwrap()
    }

    // ---- the command line ----

    #[test]
    fn create_should_default_the_ttl_to_an_hour_and_collect_every_group() {
        let c = command(&["create", "--id", "a1", "--group", "plans", "--group", "lab"]);
        assert_eq!(
            c,
            Command::Create {
                id: "a1".into(),
                groups: vec!["plans".into(), "lab".into()],
                ttl: 3600
            }
        );
    }

    #[test]
    fn the_port_should_default_to_5223() {
        assert_eq!(parse(&["reconcile"]).unwrap().port, 5223);
        let cli = Cli::try_parse_from([
            "xmpp-agent-provision",
            "--domain",
            DOM,
            "--port",
            "5300",
            "reconcile",
        ])
        .unwrap();
        assert_eq!(cli.port, 5300);
    }

    #[test]
    fn room_assign_should_default_the_affiliation_to_member() {
        let c = command(&["room-assign", "plans", "bot-a@chat.example.org"]);
        assert_eq!(
            c,
            Command::RoomAssign {
                name: "plans".into(),
                jid: "bot-a@chat.example.org".into(),
                affiliation: AffiliationArg::Member,
                allow_org_prefix: false
            }
        );
    }

    #[test]
    fn the_parser_should_refuse_what_the_python_parser_refused() {
        for args in [
            &["add-human", "--group", "ceo", "--user", "ann"][..],
            &["add-human", "--user", "ann"],
            &[
                "room-assign",
                "plans",
                "bot-a@chat.example.org",
                "--affiliation",
                "owner",
            ],
            &["room-create"],
            &["delete"],
            &["create"],
            &["nope"],
            &[],
        ] {
            let e = parse(args).unwrap_err();
            assert_eq!(e.exit_code(), 2, "{args:?}");
        }
    }

    #[test]
    fn a_negative_ttl_should_parse_and_fail_in_the_operation_like_the_python() {
        assert!(matches!(
            command(&["create", "--id", "a1", "--ttl", "-5"]),
            Command::Create { ttl: -5, .. }
        ));
    }

    #[test]
    fn only_create_add_bot_and_reconcile_read_the_org_file() {
        assert!(command(&["create", "--id", "a"]).needs_org());
        assert!(command(&["add-bot", "--user", "a"]).needs_org());
        assert!(command(&["reconcile"]).needs_org());
        assert!(!command(&["add-human", "--group", "observer", "--user", "a"]).needs_org());
        assert!(!command(&["delete", "--jid", "x"]).needs_org());
        assert!(!command(&["room-create", "a"]).needs_org());
        assert!(!command(&["room-assign", "a", "b"]).needs_org());
    }

    // ---- the JSON on stdout ----

    #[tokio::test]
    async fn create_should_print_the_account_the_rooms_the_expiry_and_the_endpoint() {
        let v = json(
            out(&["create", "--id", "a1", "--group", "plans", "--ttl", "600"])
                .await
                .unwrap(),
        );
        assert_eq!(v["jid"], "sbx-a1-1600@chat.example.org");
        assert_eq!(v["password"], "pw-fixed-abc");
        assert_eq!(v["expires_at"], 1600);
        assert_eq!(
            v["rooms"],
            serde_json::json!(["plans@rooms.chat.example.org"])
        );
        assert_eq!(v["host"], DOM);
        assert_eq!(v["port"], 5223);
    }

    #[tokio::test]
    async fn add_human_should_print_the_jid_the_password_and_the_endpoint() {
        let v = json(
            out(&["add-human", "--group", "observer", "--user", "bob"])
                .await
                .unwrap(),
        );
        assert_eq!(v["jid"], "obs-bob@chat.example.org");
        assert_eq!(v["password"], "pw-fixed-abc");
        assert_eq!(v["host"], DOM);
        assert_eq!(v["port"], 5223);
        assert!(v.get("rooms").is_none());
    }

    #[tokio::test]
    async fn add_bot_should_print_the_jid_the_password_the_rooms_and_the_endpoint() {
        let v = json(
            out(&["add-bot", "--user", "a", "--group", "plans"])
                .await
                .unwrap(),
        );
        assert_eq!(v["jid"], "bot-a@chat.example.org");
        assert_eq!(
            v["rooms"],
            serde_json::json!(["plans@rooms.chat.example.org"])
        );
        assert_eq!(v["host"], DOM);
    }

    #[tokio::test]
    async fn room_create_should_print_the_room_and_whether_it_was_created() {
        let v = json(out(&["room-create", "plans"]).await.unwrap());
        assert_eq!(
            v,
            serde_json::json!({"room": "plans@rooms.chat.example.org", "created": true})
        );
    }

    #[tokio::test]
    async fn the_other_commands_should_print_nothing() {
        assert_eq!(out(&["reconcile", "--group", "plans"]).await.unwrap(), None);
        assert_eq!(
            out(&["room-assign", "plans", "bot-a@chat.example.org"])
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            out(&["delete", "--jid", "bot-a@chat.example.org"])
                .await
                .unwrap(),
            None
        );
    }

    #[tokio::test]
    async fn room_assign_none_should_remove_the_membership() {
        let p = prov();
        let org = org_members(&[], DOM).unwrap();
        let c = command(&[
            "room-assign",
            "plans",
            "bot-a@chat.example.org",
            "--affiliation",
            "none",
        ]);
        run(&c, &p, &org, 0, DOM, 5223).await.unwrap();
        assert!(matches!(
            p.admin().calls().last(),
            Some(Call::Affiliate(_, _, Affiliation::None))
        ));
    }

    #[tokio::test]
    async fn bad_input_should_fail_without_a_call_to_the_admin() {
        let p = prov();
        let org = org_members(&[], DOM).unwrap();
        let c = command(&["room-assign", "plans", "cs-ann@chat.example.org"]);
        assert!(run(&c, &p, &org, 0, DOM, 5223).await.is_err());
        assert!(p.admin().calls().is_empty());
    }

    // ---- the clock ----

    #[test]
    fn epoch_seconds_should_count_from_1970_and_refuse_a_clock_before_it() {
        use std::time::{Duration, UNIX_EPOCH};
        assert_eq!(epoch_seconds(UNIX_EPOCH + Duration::from_secs(5)), Ok(5));
        assert_eq!(epoch_seconds(UNIX_EPOCH), Ok(0));
        assert!(epoch_seconds(UNIX_EPOCH - Duration::from_secs(5)).is_err());
    }

    // ---- the secret file ----

    #[cfg(unix)]
    fn secret_file(mode: u32) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "xat-secret-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::write(&path, "pw-in-file\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_file_should_be_read_when_only_the_owner_can_read_it() {
        for mode in [0o600, 0o400] {
            let path = secret_file(mode);
            assert_eq!(read_secret_file(&path).unwrap(), "pw-in-file\n", "{mode:o}");
            let _ = std::fs::remove_file(path);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_secret_file_should_be_refused_when_group_or_other_can_read_it() {
        for mode in [0o640, 0o604, 0o644, 0o660, 0o666] {
            let path = secret_file(mode);
            let e = read_secret_file(&path).unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{mode:o}");
            assert!(!e.to_string().contains("pw-in-file"));
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn a_missing_secret_file_should_say_not_found() {
        let e = read_secret_file(Path::new("/nonexistent/xat-secret")).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn a_refused_password_file_should_say_why_without_the_password() {
        let e = admin_password(
            |k| (k == "XMPP_ADMIN_PASSWORD_FILE").then(|| "/run/secrets/admin".to_string()),
            |_| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    TooOpen,
                ))
            },
        )
        .unwrap_err();
        assert!(e.contains("group or other"), "{e}");
    }

    #[test]
    fn an_unreadable_password_file_should_not_get_the_group_or_other_advice() {
        let e = admin_password(
            |k| (k == "XMPP_ADMIN_PASSWORD_FILE").then(|| "/run/secrets/admin".to_string()),
            |_| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        )
        .unwrap_err();
        assert!(e.contains("permission denied"), "{e}");
        assert!(!e.contains("group or other"), "{e}");
    }

    // ---- the check before the login ----

    #[test]
    fn precheck_should_refuse_a_bad_room_command_and_pass_everything_else() {
        let site = Site::new(DOM).unwrap();
        for bad in [
            &["room-create", "Bad Name"][..],
            &["room-create", "org_x"],
            &["room-assign", "Bad Name", "bot-a@chat.example.org"],
            &["room-assign", "plans", "cs-ann@chat.example.org"],
            &["room-assign", "plans", "bot-a@other.example"],
        ] {
            assert!(precheck(&command(bad), &site).is_err(), "{bad:?}");
        }
        for good in [
            &["room-create", "plans"][..],
            &["room-create", "org_x", "--allow-org-prefix"],
            &["room-assign", "plans", "bot-a@chat.example.org"],
            &["create", "--id", "A!"],
            &["delete", "--jid", "cs-ann@chat.example.org"],
        ] {
            assert!(precheck(&command(good), &site).is_ok(), "{good:?}");
        }
    }

    // ---- exit codes ----

    #[tokio::test]
    async fn a_bad_room_argument_should_exit_2_and_any_other_failure_1() {
        let e = out(&["room-create", "Bad Name"]).await.unwrap_err();
        assert_eq!(exit_code(&command(&["room-create", "Bad Name"]), &e), 2);
        let e = out(&["room-assign", "plans", "cs-ann@chat.example.org"])
            .await
            .unwrap_err();
        assert_eq!(
            exit_code(
                &command(&["room-assign", "plans", "cs-ann@chat.example.org"]),
                &e
            ),
            2
        );
        let e = out(&["create", "--id", "a1", "--ttl", "-5"])
            .await
            .unwrap_err();
        assert_eq!(
            exit_code(&command(&["create", "--id", "a1", "--ttl", "-5"]), &e),
            1
        );
        let admin_down = ProvisionError::Admin(crate::error::AdminError::new("down"));
        assert_eq!(
            exit_code(&command(&["room-create", "plans"]), &admin_down),
            1
        );
    }

    // ---- the org file ----

    #[test]
    fn load_org_should_read_the_groups_in_file_order() {
        let org = load_org(r#"{"c-suite": ["ann"], "observer": ["bob", "cy"]}"#, DOM).unwrap();
        assert_eq!(
            org.as_slice(),
            [
                "cs-ann@chat.example.org",
                "obs-bob@chat.example.org",
                "obs-cy@chat.example.org"
            ]
        );
    }

    #[test]
    fn load_org_should_refuse_a_wrong_shape_an_unknown_group_and_a_bad_name() {
        for bad in [
            "[]",
            "not json",
            r#"{"c-suite": "ann"}"#,
            r#"{"c-suite": [1]}"#,
            r#"{"ceo": ["ann"]}"#,
            r#"{"c-suite": ["A b"]}"#,
        ] {
            assert!(load_org(bad, DOM).is_err(), "{bad}");
        }
    }

    // ---- the admin password ----

    fn no_file(_: &Path) -> std::io::Result<String> {
        Err(std::io::Error::other("no file"))
    }

    #[test]
    fn the_password_should_come_from_the_environment() {
        let p = admin_password(
            |k| (k == "XMPP_ADMIN_PASSWORD").then(|| "pw-env".to_string()),
            no_file,
        )
        .unwrap();
        assert_eq!(p.expose(), "pw-env");
    }

    #[test]
    fn the_password_should_come_from_a_file_without_its_trailing_newline() {
        let p = admin_password(
            |k| (k == "XMPP_ADMIN_PASSWORD_FILE").then(|| "/run/secrets/admin".to_string()),
            |path| {
                assert_eq!(path, Path::new("/run/secrets/admin"));
                Ok("pw-file\n".to_string())
            },
        )
        .unwrap();
        assert_eq!(p.expose(), "pw-file");
    }

    #[test]
    fn the_password_should_be_refused_when_missing_empty_or_given_twice() {
        let both = |k: &str| Some(format!("{k}-value"));
        assert!(admin_password(|_| None, no_file).is_err());
        assert!(
            admin_password(|k| (k == "XMPP_ADMIN_PASSWORD").then(String::new), no_file).is_err()
        );
        assert!(admin_password(both, |_| Ok("pw".into())).is_err());
        assert!(
            admin_password(
                |k| (k == "XMPP_ADMIN_PASSWORD_FILE").then(|| "/x".to_string()),
                |_| Ok("\n".into())
            )
            .is_err()
        );
    }

    #[test]
    fn a_password_error_should_not_hold_the_password_or_the_file_text() {
        let e = admin_password(
            |k| (k == "XMPP_ADMIN_PASSWORD_FILE").then(|| "/run/secrets/admin".to_string()),
            |_| Err(std::io::Error::other("secret-text-from-os")),
        )
        .unwrap_err();
        assert!(e.contains("XMPP_ADMIN_PASSWORD_FILE"), "{e}");
        let e = admin_password(|_| Some("hunter2-xyz".into()), |_| Ok("hunter2-xyz".into()))
            .unwrap_err();
        assert!(!e.contains("hunter2-xyz"), "{e}");
    }
}
