//! The settings file of the service binary and the token file. Secrets are never in the settings file: tokens come from a file the
//! settings name, and the admin password from the environment.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::PathBuf;

use serde::Deserialize;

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    listen: SocketAddr,
    certificate: PathBuf,
    private_key: PathBuf,
    tokens: PathBuf,
    domain: String,
    control_room: String,
    xmpp_host: Option<String>,
    #[serde(default = "default_port")]
    xmpp_port: u16,
    #[serde(default = "default_admin")]
    admin_user: String,
    #[serde(default = "default_connections")]
    max_connections: usize,
}

fn default_port() -> u16 {
    5223
}

fn default_admin() -> String {
    "provisioner".to_owned()
}

fn default_connections() -> usize {
    256
}

impl Settings {
    /// Read the settings from TOML text.
    pub fn parse(text: &str) -> Result<Self, SettingsError> {
        let raw: Raw = toml::from_str(text).map_err(|e| SettingsError(format!("settings: {e}")))?;
        if raw.max_connections == 0 {
            return Err(SettingsError(
                "settings: max_connections must be at least 1".to_owned(),
            ));
        }
        Ok(Self {
            listen: raw.listen,
            certificate: raw.certificate,
            private_key: raw.private_key,
            tokens: raw.tokens,
            xmpp_host: raw.xmpp_host.unwrap_or_else(|| raw.domain.clone()),
            domain: raw.domain,
            control_room: raw.control_room,
            xmpp_port: raw.xmpp_port,
            admin_user: raw.admin_user,
            max_connections: raw.max_connections,
        })
    }
}

/// The fewest characters of a token. A token is a random secret, not a name.
const MIN_TOKEN: usize = 16;

/// The token table from the text of the token file: one `<token> <bare jid>` per line, `#` starts a comment line.
pub fn parse_tokens(text: &str) -> Result<StaticTokenVerifier, SettingsError> {
    let mut verifier = StaticTokenVerifier::default();
    let mut seen = HashSet::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let bad = |why: &str| SettingsError(format!("token file, line {}: {why}", number + 1));
        let parts: Vec<&str> = line.split_whitespace().collect();
        let [token, jid] = parts[..] else {
            return Err(bad("needs a token and a jid"));
        };
        if token.chars().count() < MIN_TOKEN {
            return Err(bad("the token is too short (16 characters at least)"));
        }
        let bare = match jid.split_once('@') {
            Some((local, host))
                if !local.is_empty()
                    && !host.is_empty()
                    && !jid.contains('/')
                    && !host.contains('@') =>
            {
                jid.to_lowercase()
            }
            _ => return Err(bad("the jid is not a bare jid")),
        };
        if !seen.insert(token.to_owned()) {
            return Err(bad("the token is listed twice"));
        }
        verifier = verifier.with(token, &bare);
    }
    if seen.is_empty() {
        return Err(SettingsError("token file: no tokens".to_owned()));
    }
    Ok(verifier)
}

#[cfg(test)]
mod tests;
