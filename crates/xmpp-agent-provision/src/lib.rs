//! Provision XMPP accounts and rooms on Prosody.
//!
//! The operations (`create`, `add-human`, `add-bot`, `reconcile`, `room-create`, `room-assign`, `delete`) live in [`Provisioner`] and
//! work over the [`Admin`] trait, the four calls the Prosody side must offer. Validation is pure and runs before any call to the
//! admin, so bad input costs no session. [`fake::FakeAdmin`] records the calls for tests of this crate and of its users.
//! The port follows `scripts/xmpp-provision/xmpp_provision.py` of the infra repository.

pub mod admin;
pub mod error;
pub mod fake;
pub mod names;
pub mod ops;
pub mod secrets;

pub use admin::{Admin, Affiliation};
pub use error::{AdminError, Invalid, ProvisionError};
pub use names::{OrgMembers, org_members};
pub use ops::{Bot, Created, Human, Provisioner, RoomCreated, Site};
pub use secrets::{OsSecrets, Secret, Secrets};
