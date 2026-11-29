//! Provision XMPP accounts and rooms on Prosody.
//!
//! The operations (`create`, `add-human`, `add-bot`, `reconcile`, `room-create`, `room-assign`, `delete`) live in [`Provisioner`] and
//! work over the [`Admin`] trait, the four calls the Prosody side must offer. Validation is pure and runs before any call to the
//! admin, so bad input costs no session. [`fake::FakeAdmin`] records the calls for tests of this crate and of its users.
//! [`XmppAdmin`] is the real one: an XMPP client logged in as the admin account over direct TLS (ad-hoc commands for accounts, XEP-0045
//! for rooms). Its test runs against a throwaway Prosody (`tests/prosody.rs`).
//! The binary `xmpp-agent-provision` ([`cli`]) has the subcommands, flags, JSON and exit codes of the Python script. Unlike the
//! script it has no default domain and no default org groups file: set `XMPP_DOMAIN` (or `--domain`), and `XMPP_ORG_GROUPS_FILE` (or
//! `--org-groups`) for `create`, `add-bot` and `reconcile`. The admin password is `XMPP_ADMIN_PASSWORD` or the file named by
//! `XMPP_ADMIN_PASSWORD_FILE` (readable by its owner only); an empty password is refused here, where the script tried it at login. A missing org groups option is a usage error with exit code 2, where
//! the script, which had a default path, failed with 1 on a missing file.
//! The port follows `scripts/xmpp-provision/xmpp_provision.py` of the infra repository.

pub mod admin;
pub mod cli;
pub mod error;
pub mod fake;
pub mod names;
pub mod ops;
pub mod secrets;
pub mod xmpp;

pub use admin::{Admin, Affiliation};
pub use error::{AdminError, Invalid, ProvisionError};
pub use names::{OrgMembers, org_members};
pub use ops::{Bot, Created, Human, Provisioner, RoomCreated, Site};
pub use secrets::{OsSecrets, Secret, Secrets};
pub use xmpp::XmppAdmin;
