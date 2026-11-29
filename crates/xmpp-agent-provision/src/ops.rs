//! The operations. They validate first and call the admin second, and they undo what they did when a call fails.

use serde::Serialize;

use crate::admin::{Admin, Affiliation};
use crate::error::{AdminError, Invalid, ProvisionError};
#[cfg(test)]
use crate::names::org_members;
use crate::names::{
    MAX_TTL, OrgMembers, assign_target, bot_user, org_jid, room_jid, rooms_for, username,
};
use crate::secrets::{Secret, Secrets};

/// The domain of the accounts and the host of the rooms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    domain: String,
    muc: String,
}

impl Site {
    /// `muc` is `rooms.<domain>`.
    pub fn new(domain: &str) -> Result<Self, Invalid> {
        // Labels of 1 to 63 characters from [a-z0-9-], not starting or ending with a hyphen; 253 characters at most.
        let label = |l: &str| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        if domain.len() > 253 || !domain.split('.').all(label) {
            return Err(Invalid::Domain);
        }
        Ok(Self {
            domain: domain.to_owned(),
            muc: format!("rooms.{domain}"),
        })
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    pub fn muc(&self) -> &str {
        &self.muc
    }
}

/// A sandbox account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Created {
    pub jid: String,
    pub password: Secret,
    pub expires_at: u64,
    pub rooms: Vec<String>,
}

/// An org human.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Human {
    pub jid: String,
    pub password: Secret,
}

/// A bot account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bot {
    pub jid: String,
    pub password: Secret,
    pub rooms: Vec<String>,
}

/// The answer of `room-create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RoomCreated {
    pub room: String,
    pub created: bool,
}

/// The operations over an [`Admin`].
pub struct Provisioner<A, S> {
    admin: A,
    secrets: S,
    site: Site,
}

impl<A: Admin, S: Secrets> Provisioner<A, S> {
    pub fn new(admin: A, secrets: S, site: Site) -> Self {
        Self {
            admin,
            secrets,
            site,
        }
    }

    pub fn admin(&self) -> &A {
        &self.admin
    }

    /// A sandbox account that expires `ttl` seconds after `now`, a member of each group's room and of every room for `org`.
    pub async fn create(
        &self,
        id: &str,
        groups: &[&str],
        ttl: u64,
        now: u64,
        org: &OrgMembers,
    ) -> Result<Created, ProvisionError> {
        if !(1..=MAX_TTL).contains(&ttl) {
            return Err(Invalid::Ttl(MAX_TTL).into());
        }
        let rooms = rooms_for(groups, &self.site.muc)?;
        let expires_at = now.saturating_add(ttl);
        let jid = format!("{}@{}", username(id, expires_at)?, self.site.domain);
        let password = self.secrets.password();
        self.admin.add_user(&jid, password.expose()).await?;
        let filled = async {
            for room in &rooms {
                self.admin.ensure_room(room).await?;
                for member in std::iter::once(&jid).chain(org.as_slice()) {
                    self.admin
                        .set_affiliation(room, member, Affiliation::Member)
                        .await?;
                }
            }
            Ok(())
        };
        // No half-provisioned account is left behind.
        if let Err(cause) = filled.await {
            return Err(undo(cause, self.admin.delete_user(&jid).await));
        }
        Ok(Created {
            jid,
            password,
            expires_at,
            rooms,
        })
    }

    /// An org human account `cs-<name>` or `obs-<name>`; no expiry.
    pub async fn add_human(&self, group: &str, name: &str) -> Result<Human, ProvisionError> {
        let jid = org_jid(group, name, &self.site.domain)?;
        let password = self.secrets.password();
        self.admin.add_user(&jid, password.expose()).await?;
        Ok(Human { jid, password })
    }

    /// A bot account `bot-<name>`, a member of those rooms only, plus the org.
    pub async fn add_bot(
        &self,
        name: &str,
        groups: &[&str],
        org: &OrgMembers,
    ) -> Result<Bot, ProvisionError> {
        let user = bot_user(name)?;
        if groups.is_empty() {
            return Err(Invalid::BotNeedsGroup.into());
        }
        let rooms = rooms_for(groups, &self.site.muc)?;
        // No expiry suffix: the server deletes only `sbx-*` accounts, so a bot stays.
        let jid = format!("{user}@{}", self.site.domain);
        let password = self.secrets.password();
        self.admin.add_user(&jid, password.expose()).await?;
        let mut joined: Vec<&String> = Vec::new();
        let filled = async {
            for room in &rooms {
                self.admin.ensure_room(room).await?;
                joined.push(room);
                for member in std::iter::once(&jid).chain(org.as_slice()) {
                    self.admin
                        .set_affiliation(room, member, Affiliation::Member)
                        .await?;
                }
            }
            Ok(())
        };
        if let Err(cause) = filled.await {
            // `bot-<name>` is reused, so no member entry may outlive a failed run. The org entries stay: they belong everywhere.
            let mut cleanup = Ok(());
            for room in joined {
                if let Err(e) = self
                    .admin
                    .set_affiliation(room, &jid, Affiliation::None)
                    .await
                {
                    cleanup = cleanup.and(Err(e));
                }
            }
            let deleted = self.admin.delete_user(&jid).await;
            return Err(undo(cause, cleanup.and(deleted)));
        }
        Ok(Bot {
            jid,
            password,
            rooms,
        })
    }

    /// Make `members` members of each group's room.
    pub async fn reconcile(
        &self,
        groups: &[&str],
        members: &OrgMembers,
    ) -> Result<(), ProvisionError> {
        for room in rooms_for(groups, &self.site.muc)? {
            for member in members.as_slice() {
                self.admin
                    .set_affiliation(&room, member, Affiliation::Member)
                    .await?;
            }
        }
        Ok(())
    }

    /// Make the room exist.
    pub async fn room_create(
        &self,
        name: &str,
        allow_org: bool,
    ) -> Result<RoomCreated, ProvisionError> {
        let room = room_jid(name, &self.site.muc, allow_org)?;
        let created = self.admin.ensure_room(&room).await?;
        Ok(RoomCreated { room, created })
    }

    /// Add an agent account to a room or remove it. Org humans, the admin and look-alikes are refused.
    pub async fn room_assign(
        &self,
        name: &str,
        jid: &str,
        affiliation: Affiliation,
        allow_org: bool,
    ) -> Result<(), ProvisionError> {
        let room = room_jid(name, &self.site.muc, allow_org)?;
        assign_target(&self.site.domain, jid)?;
        Ok(self.admin.set_affiliation(&room, jid, affiliation).await?)
    }

    /// Remove an agent account from the rooms of `groups`, then delete it.
    pub async fn delete(&self, jid: &str, groups: &[&str]) -> Result<(), ProvisionError> {
        // Only an agent account: never the admin, an org human or an account on another host.
        assign_target(&self.site.domain, jid)?;
        for room in rooms_for(groups, &self.site.muc)? {
            self.admin
                .set_affiliation(&room, jid, Affiliation::None)
                .await?;
        }
        Ok(self.admin.delete_user(jid).await?)
    }
}

/// The error of a failed run, or both errors when the cleanup failed too.
fn undo(cause: AdminError, cleanup: Result<(), AdminError>) -> ProvisionError {
    match cleanup {
        Ok(()) => ProvisionError::Admin(cause),
        Err(cleanup) => ProvisionError::Incomplete { cause, cleanup },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::admin::Affiliation::{self, Member, None as NoAff};
    use crate::fake::{Call, FakeAdmin};
    use crate::secrets::OsSecrets;

    const DOM: &str = "chat.example.org";
    const MUC: &str = "rooms.chat.example.org";

    /// Distinct, 43 characters long.
    #[derive(Default)]
    struct Counting(AtomicU32);

    impl Secrets for Counting {
        fn password(&self) -> Secret {
            Secret::new(format!("{:0>43}", self.0.fetch_add(1, Ordering::SeqCst)))
        }
    }

    fn prov() -> Provisioner<FakeAdmin, Counting> {
        Provisioner::new(
            FakeAdmin::default(),
            Counting::default(),
            Site::new(DOM).expect("site"),
        )
    }

    fn with(admin: FakeAdmin) -> Provisioner<FakeAdmin, Counting> {
        Provisioner::new(admin, Counting::default(), Site::new(DOM).expect("site"))
    }

    fn affs(p: &Provisioner<FakeAdmin, Counting>) -> Vec<(String, String, Affiliation)> {
        p.admin()
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                Call::Affiliate(r, j, a) => Some((r, j, a)),
                _ => None,
            })
            .collect()
    }

    fn org() -> OrgMembers {
        org_members(&[("c-suite", &["ann"]), ("observer", &["bob"])], DOM).expect("org")
    }

    #[test]
    fn site_should_put_the_rooms_on_a_rooms_subdomain_and_refuse_a_bad_domain() {
        let site = Site::new(DOM).expect("site");
        assert_eq!((site.domain(), site.muc()), (DOM, MUC));
        for bad in [
            "",
            "a@b",
            "a/b",
            "a b",
            "a\n",
            "chat.example.org\n",
            ".",
            "..",
            "a..b",
            "-a.org",
            "a-.org",
            "a.",
            ".a",
            "A.org",
            &"a".repeat(64),
            &format!("{}.org", "a".repeat(64)),
            &[
                "a".repeat(60),
                "b".repeat(60),
                "c".repeat(60),
                "d".repeat(60),
                "e".repeat(20),
            ]
            .join("."),
        ] {
            assert_eq!(Site::new(bad), Err(Invalid::Domain), "{bad:?}");
        }
        assert!(Site::new(&"a".repeat(63)).is_ok());
        assert!(Site::new("a-b.c1.example.org").is_ok());
    }

    #[tokio::test]
    async fn create_should_return_the_contract_and_add_the_account_first() {
        let p = prov();
        let r = p
            .create(
                "run42",
                &["alpha", "beta", "alpha"],
                600,
                1000,
                &OrgMembers::none(),
            )
            .await
            .expect("create");
        assert_eq!(r.jid, format!("sbx-run42-1600@{DOM}"));
        assert_eq!(r.expires_at, 1600);
        assert_eq!(r.rooms, [format!("alpha@{MUC}"), format!("beta@{MUC}")]);
        assert!(r.password.expose().len() >= 40);
        assert!(matches!(p.admin().calls()[0], Call::Add(..)));
        assert_eq!(affs(&p)[0], (format!("alpha@{MUC}"), r.jid.clone(), Member));
    }

    #[tokio::test]
    async fn create_should_use_a_new_password_each_time() {
        let a = Provisioner::new(FakeAdmin::default(), OsSecrets, Site::new(DOM).unwrap());
        let one = a
            .create("a", &[], 60, 0, &OrgMembers::none())
            .await
            .unwrap()
            .password;
        let two = a
            .create("a", &[], 60, 0, &OrgMembers::none())
            .await
            .unwrap()
            .password;
        assert_ne!(one, two);
        assert_eq!(one.expose().len(), 43);
    }

    #[tokio::test]
    async fn create_should_delete_the_account_when_a_room_fails() {
        let p = with(FakeAdmin::failing_room(&format!("beta@{MUC}")));
        let err = p
            .create("x", &["alpha", "beta"], 60, 0, &OrgMembers::none())
            .await
            .expect_err("fails");
        assert_eq!(
            err,
            ProvisionError::Admin(crate::AdminError::new("room: boom"))
        );
        assert_eq!(
            p.admin().calls().last(),
            Some(&Call::Delete(format!("sbx-x-60@{DOM}")))
        );
    }

    #[tokio::test]
    async fn create_should_say_so_when_the_cleanup_fails_too() {
        let admin = FakeAdmin::failing_room(&format!("beta@{MUC}"));
        admin.fail_deletes();
        let err = with(admin)
            .create("x", &["alpha", "beta"], 60, 0, &OrgMembers::none())
            .await
            .expect_err("fails");
        assert!(matches!(err, ProvisionError::Incomplete { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn create_should_make_the_org_a_member_of_each_room() {
        let p = prov();
        p.create("r1", &["alpha"], 60, 0, &org())
            .await
            .expect("create");
        let got = affs(&p);
        assert!(got.contains(&(format!("alpha@{MUC}"), format!("cs-ann@{DOM}"), Member)));
        assert!(got.contains(&(format!("alpha@{MUC}"), format!("obs-bob@{DOM}"), Member)));
    }

    #[tokio::test]
    async fn create_should_refuse_bad_input_before_any_call() {
        let cases: [(&str, &[&str], u64); 5] = [
            ("A", &["alpha"], 60),
            ("a", &["Alpha"], 60),
            ("a", &["alpha"], 0),
            ("a", &["alpha"], crate::names::MAX_TTL + 1),
            ("a\n", &["alpha"], 60),
        ];
        for (id, groups, ttl) in cases {
            let p = prov();
            assert!(
                p.create(id, groups, ttl, 0, &OrgMembers::none())
                    .await
                    .is_err(),
                "{id:?} {groups:?} {ttl}"
            );
            assert_eq!(p.admin().calls(), [], "{id:?} {groups:?} {ttl}");
        }
        assert_eq!(
            prov().create("a", &[], 0, 0, &OrgMembers::none()).await,
            Err(ProvisionError::Invalid(Invalid::Ttl(crate::names::MAX_TTL)))
        );
    }

    #[tokio::test]
    async fn delete_should_take_the_account_out_of_the_rooms_then_delete_it() {
        let p = prov();
        let jid = format!("sbx-a-1@{DOM}");
        p.delete(&jid, &["alpha"]).await.expect("delete");
        assert_eq!(
            p.admin().calls(),
            [
                Call::Affiliate(format!("alpha@{MUC}"), jid.clone(), NoAff),
                Call::Delete(jid)
            ]
        );
    }

    #[tokio::test]
    async fn delete_should_refuse_anything_but_an_agent_account_before_any_call() {
        for jid in [
            format!("provisioner@{DOM}"),
            format!("cs-x@{DOM}"),
            format!("obs-x@{DOM}"),
            format!("bot-a\n@{DOM}"),
            "bot-a@other.example".to_owned(),
            format!("bot-a@{DOM}/res"),
            "bot-a".to_owned(),
            String::new(),
        ] {
            let p = prov();
            assert_eq!(
                p.delete(&jid, &["alpha"]).await,
                Err(ProvisionError::Invalid(Invalid::AssignTarget(
                    DOM.to_owned()
                ))),
                "{jid:?}"
            );
            assert_eq!(p.admin().calls(), [], "{jid:?}");
        }
        assert!(prov().delete(&format!("bot-a@{DOM}"), &[]).await.is_ok());
    }

    #[tokio::test]
    async fn delete_should_refuse_a_bad_group_before_any_call() {
        let p = prov();
        assert!(
            p.delete(&format!("sbx-a-1@{DOM}"), &["alpha", "Bad"])
                .await
                .is_err()
        );
        assert_eq!(p.admin().calls(), []);
    }

    #[tokio::test]
    async fn add_human_should_name_the_account_outside_the_sandbox_pattern() {
        let p = prov();
        let r = p.add_human("observer", "bob").await.expect("human");
        assert_eq!(r.jid, format!("obs-bob@{DOM}"));
        assert_eq!(crate::names::expiry_of("obs-bob"), None);
        assert!(r.password.expose().len() >= 40);
        assert!(
            p.add_human("c-suite", "ann")
                .await
                .unwrap()
                .jid
                .starts_with("cs-ann@")
        );
        assert_eq!(
            p.add_human("sbx", "x").await,
            Err(ProvisionError::Invalid(Invalid::OrgGroup))
        );
    }

    #[tokio::test]
    async fn reconcile_should_affiliate_each_member_in_each_room() {
        let p = prov();
        p.reconcile(&["alpha", "beta"], &org())
            .await
            .expect("reconcile");
        assert_eq!(affs(&p).len(), 4);
        assert!(affs(&p).contains(&(format!("beta@{MUC}"), format!("obs-bob@{DOM}"), Member)));
    }

    #[tokio::test]
    async fn add_bot_should_return_the_contract_and_affiliate_bot_and_org() {
        let p = prov();
        let r = p
            .add_bot("bridge", &["ops", "eng", "ops"], &org())
            .await
            .expect("bot");
        assert_eq!(r.jid, format!("bot-bridge@{DOM}"));
        assert_eq!(r.rooms, [format!("ops@{MUC}"), format!("eng@{MUC}")]);
        assert!(matches!(p.admin().calls()[0], Call::Add(..)));
        for room in [format!("ops@{MUC}"), format!("eng@{MUC}")] {
            for who in [&r.jid, &format!("cs-ann@{DOM}"), &format!("obs-bob@{DOM}")] {
                assert!(
                    affs(&p).contains(&(room.clone(), who.clone(), Member)),
                    "{room} {who}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_bot_name_should_be_outside_the_server_name_patterns() {
        let user = prov()
            .add_bot("bridge", &["ops"], &OrgMembers::none())
            .await
            .unwrap()
            .jid;
        let user = user.split('@').next().unwrap().to_owned();
        assert_eq!(crate::names::expiry_of(&user), None);
        assert!(!user.starts_with("sbx-") && !user.starts_with("obs-") && !user.starts_with("cs-"));
    }

    #[tokio::test]
    async fn add_bot_should_refuse_bad_input_before_any_call() {
        let cases: [(&str, &[&str]); 8] = [
            ("", &["ops"]),
            ("A", &["ops"]),
            ("a-b", &["ops"]),
            ("a@b", &["ops"]),
            ("ok\n", &["ops"]),
            (&"x".repeat(33), &["ops"]),
            ("ok", &[]),
            ("ok", &["Bad"]),
        ];
        for (name, groups) in cases {
            let p = prov();
            assert!(
                p.add_bot(name, groups, &OrgMembers::none()).await.is_err(),
                "{name:?} {groups:?}"
            );
            assert_eq!(p.admin().calls(), [], "{name:?} {groups:?}");
        }
    }

    #[tokio::test]
    async fn add_bot_should_remove_its_affiliations_and_the_account_when_a_room_fails() {
        let p = with(FakeAdmin::failing_room(&format!("eng@{MUC}")));
        p.add_bot("bridge", &["ops", "eng"], &OrgMembers::none())
            .await
            .expect_err("fails");
        let bot = format!("bot-bridge@{DOM}");
        let calls = p.admin().calls();
        assert_eq!(
            calls[calls.len() - 2..],
            [
                Call::Affiliate(format!("ops@{MUC}"), bot.clone(), NoAff),
                Call::Delete(bot)
            ]
        );
    }

    #[tokio::test]
    async fn room_create_should_say_whether_it_made_the_room() {
        let p = prov();
        assert_eq!(
            p.room_create("ops_1", false).await,
            Ok(RoomCreated {
                room: format!("ops_1@{MUC}"),
                created: true
            })
        );
        assert_eq!(
            p.room_create("ops_1", false).await,
            Ok(RoomCreated {
                room: format!("ops_1@{MUC}"),
                created: false
            })
        );
        assert!(p.admin().calls().iter().all(|c| matches!(c, Call::Room(_))));
    }

    #[tokio::test]
    async fn room_create_should_refuse_a_bad_name_before_any_call() {
        for bad in [
            "", "Ops", "a.b", "a@b", "a/b", "a-b", "a b", "org_ops", "org_", "_", "_ops", "ops\n",
        ] {
            let p = prov();
            assert!(p.room_create(bad, false).await.is_err(), "{bad:?}");
            assert_eq!(p.admin().calls(), [], "{bad:?}");
        }
        assert!(prov().room_create("org_ops", true).await.is_ok());
        assert!(prov().room_create("organ", false).await.is_ok());
    }

    #[tokio::test]
    async fn room_assign_should_set_member_and_none() {
        let p = prov();
        let jid = format!("bot-a@{DOM}");
        p.room_assign("ops", &jid, Member, false)
            .await
            .expect("assign");
        p.room_assign("ops", &jid, NoAff, false)
            .await
            .expect("assign");
        assert_eq!(
            p.admin().calls(),
            [
                Call::Affiliate(format!("ops@{MUC}"), jid.clone(), Member),
                Call::Affiliate(format!("ops@{MUC}"), jid, NoAff)
            ]
        );
    }

    #[tokio::test]
    async fn room_assign_should_refuse_bad_input_before_any_call() {
        let ok = format!("bot-a@{DOM}");
        let cases = [
            ("Ops", ok.clone()),
            ("", ok.clone()),
            ("org_ops", ok.clone()),
            ("ops", format!("cs-ann@{DOM}")),
            ("ops", format!("provisioner@{DOM}")),
            ("ops", "bot-a@other.example".to_owned()),
        ];
        for (room, jid) in cases {
            let p = prov();
            assert!(
                p.room_assign(room, &jid, Member, false).await.is_err(),
                "{room:?} {jid:?}"
            );
            assert_eq!(p.admin().calls(), [], "{room:?} {jid:?}");
        }
        assert!(
            prov()
                .room_assign("org_ops", &ok, Member, true)
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn room_assign_should_accept_a_sandbox_account() {
        let p = prov();
        let sbx = format!("sbx-abc123-1700000000@{DOM}");
        p.room_assign("ops", &sbx, Member, false)
            .await
            .expect("assign");
        assert_eq!(
            p.admin().calls(),
            [Call::Affiliate(format!("ops@{MUC}"), sbx, Member)]
        );
    }

    #[test]
    fn a_password_should_not_show_in_debug_output() {
        let human = Human {
            jid: format!("obs-bob@{DOM}"),
            password: Secret::new("s3cr3t-value"),
        };
        assert!(!format!("{human:?}").contains("s3cr3t-value"));
    }

    #[tokio::test]
    async fn a_failed_call_should_not_put_the_password_in_the_error() {
        struct Refusing;
        impl Admin for Refusing {
            async fn add_user(&self, _: &str, _: &str) -> Result<(), AdminError> {
                Err(AdminError::new("add-user: refused"))
            }
            async fn delete_user(&self, _: &str) -> Result<(), AdminError> {
                Err(AdminError::new("delete-user: refused"))
            }
            async fn ensure_room(&self, _: &str) -> Result<bool, AdminError> {
                Err(AdminError::new("room: refused"))
            }
            async fn set_affiliation(
                &self,
                _: &str,
                _: &str,
                _: Affiliation,
            ) -> Result<(), AdminError> {
                Err(AdminError::new("affiliation: refused"))
            }
        }
        let p = Provisioner::new(Refusing, Counting::default(), Site::new(DOM).unwrap());
        let password = format!("{:0>43}", 0);
        for err in [
            p.create("a", &["alpha"], 60, 0, &OrgMembers::none())
                .await
                .expect_err("fails"),
            p.add_human("observer", "bob").await.expect_err("fails"),
        ] {
            assert!(!format!("{err} {err:?}").contains(&password), "{err:?}");
        }
    }
}
