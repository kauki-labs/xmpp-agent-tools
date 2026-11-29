//! The Prosody side, as the four calls the operations need.

use std::future::Future;

use crate::error::AdminError;

/// The affiliations `set_affiliation` can set. Never admin, owner or outcast: the type cannot say them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affiliation {
    Member,
    None,
}

impl Affiliation {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Member => "member",
            Self::None => "none",
        }
    }
}

/// What the operations need from Prosody. An implementation is logged in as the admin account.
///
/// Connect on the first call, not in the constructor: the operations validate their input before they call the admin, so bad
/// input from an untrusted caller must not cost a login.
///
/// Every call fails with an [`AdminError`] on an error reply, a timeout or a lost session; none guesses. The futures are `Send`, so
/// the operations can run on a multi-threaded runtime.
pub trait Admin: Send + Sync {
    /// Create an account (XEP-0133 `add-user`).
    fn add_user(
        &self,
        jid: &str,
        password: &str,
    ) -> impl Future<Output = Result<(), AdminError>> + Send;
    /// Delete an account (XEP-0133 `delete-user`).
    fn delete_user(&self, jid: &str) -> impl Future<Output = Result<(), AdminError>> + Send;
    /// Make the room exist (XEP-0045 instant room). `true` when this call created it.
    fn ensure_room(&self, room: &str) -> impl Future<Output = Result<bool, AdminError>> + Send;
    /// Set the affiliation of `jid` in `room` (XEP-0045 owner IQ).
    fn set_affiliation(
        &self,
        room: &str,
        jid: &str,
        affiliation: Affiliation,
    ) -> impl Future<Output = Result<(), AdminError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_affiliation_should_name_itself_the_way_xep_0045_does() {
        assert_eq!(Affiliation::Member.as_str(), "member");
        assert_eq!(Affiliation::None.as_str(), "none");
    }
}
