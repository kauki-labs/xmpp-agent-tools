//! The errors of the crate.

use std::fmt;

/// A failed call to the Prosody side. The text names the step. An implementation must never put a password, a stanza or a token in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminError(String);

impl AdminError {
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }
}

impl fmt::Display for AdminError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AdminError {}

/// Input that is refused before any call to the admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    SandboxId,
    Group,
    Room,
    OrgRoom,
    Ttl(u64),
    User,
    BotNeedsGroup,
    OrgGroup,
    AssignTarget(String),
    Domain,
    Jid,
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SandboxId => f.write_str("sandbox id must match [a-z0-9]{1,40}"),
            Self::Group => {
                f.write_str("group must match [a-z0-9_]{1,32}, starting with a letter or digit")
            }
            Self::Room => {
                f.write_str("room name must match [a-z0-9_]{1,32}, starting with a letter or digit")
            }
            Self::OrgRoom => {
                f.write_str("room names starting with org_ are control rooms (--allow-org-prefix)")
            }
            Self::Ttl(max) => write!(f, "ttl must be 1..{max} seconds"),
            Self::User => f.write_str("user name must match [a-z0-9]{1,32}"),
            Self::BotNeedsGroup => f.write_str("a bot needs at least one group"),
            Self::OrgGroup => f.write_str("org group must be one of [\"c-suite\", \"observer\"]"),
            Self::AssignTarget(domain) => write!(
                f,
                "jid must be a bot-<name> or sbx-<id>-<epoch> account on {domain}"
            ),
            Self::Domain => f.write_str("domain must be a plain host name"),
            Self::Jid => f.write_str("jid must be a bare jid"),
        }
    }
}

/// What an operation can fail with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProvisionError {
    /// The input was refused; nothing was sent.
    Invalid(Invalid),
    /// A call to the admin failed.
    Admin(AdminError),
    /// A call failed and the cleanup after it failed too: an account or an affiliation may be left behind.
    Incomplete {
        cause: AdminError,
        cleanup: AdminError,
    },
}

impl fmt::Display for ProvisionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(e) => e.fmt(f),
            Self::Admin(e) => e.fmt(f),
            Self::Incomplete { cause, cleanup } => write!(
                f,
                "{cause}; the cleanup failed too, check for leftovers: {cleanup}"
            ),
        }
    }
}

impl std::error::Error for ProvisionError {}

impl From<Invalid> for ProvisionError {
    fn from(e: Invalid) -> Self {
        Self::Invalid(e)
    }
}

impl From<AdminError> for ProvisionError {
    fn from(e: AdminError) -> Self {
        Self::Admin(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_errors_should_say_what_went_wrong() {
        assert_eq!(
            AdminError::new("add-user: refused").to_string(),
            "add-user: refused"
        );
        assert_eq!(
            Invalid::Ttl(86_400).to_string(),
            "ttl must be 1..86400 seconds"
        );
        assert!(
            Invalid::AssignTarget("chat.example.org".into())
                .to_string()
                .ends_with("on chat.example.org")
        );
        for invalid in [
            Invalid::SandboxId,
            Invalid::Group,
            Invalid::Room,
            Invalid::OrgRoom,
            Invalid::User,
            Invalid::BotNeedsGroup,
            Invalid::OrgGroup,
            Invalid::Domain,
        ] {
            assert!(!invalid.to_string().is_empty(), "{invalid:?}");
        }
        let both = ProvisionError::Incomplete {
            cause: AdminError::new("room: boom"),
            cleanup: AdminError::new("delete-user: refused"),
        };
        assert_eq!(
            both.to_string(),
            "room: boom; the cleanup failed too, check for leftovers: delete-user: refused"
        );
        assert_eq!(ProvisionError::Admin(AdminError::new("x")).to_string(), "x");
        assert_eq!(
            ProvisionError::Invalid(Invalid::BotNeedsGroup).to_string(),
            "a bot needs at least one group"
        );
    }
}
