//! The settings file of the service binary and the token file. Secrets are never in the settings file: tokens come from a file the
//! settings name, and the admin password from the environment.

use std::net::SocketAddr;
use std::path::PathBuf;

use crate::token::StaticTokenVerifier;

/// What the settings file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// Where to listen.
    pub listen: SocketAddr,
    /// The PEM certificate chain.
    pub certificate: PathBuf,
    /// The PEM private key.
    pub private_key: PathBuf,
    /// The file of `<token> <jid>` lines.
    pub tokens: PathBuf,
    /// The XMPP domain of agent accounts.
    pub domain: String,
    /// The bare JID of the control room.
    pub control_room: String,
    /// The XMPP server host; the domain when unset.
    pub xmpp_host: String,
    /// The XMPP direct-TLS port.
    pub xmpp_port: u16,
    /// The admin account's local part.
    pub admin_user: String,
    /// Most connections served at once.
    pub max_connections: usize,
}

/// Why the settings or the token file were refused. The text names a key or a line, never a value from a secret file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsError(pub String);

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SettingsError {}

impl Settings {
    /// Read the settings from TOML text.
    pub fn parse(_text: &str) -> Result<Self, SettingsError> {
        Err(SettingsError("not implemented".to_owned()))
    }
}

/// The token table from the text of the token file.
pub fn parse_tokens(_text: &str) -> Result<StaticTokenVerifier, SettingsError> {
    Err(SettingsError("not implemented".to_owned()))
}

#[cfg(test)]
mod tests;
