//! Settings: the rights service URL, the bearer token, the timeout and the granted capabilities.

use std::fmt;
use std::time::Duration;

use serde::Deserialize;

use crate::errors::ConfigError;

/// Request timeout used when the config file sets none, in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 10;

/// The bearer token. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// Wrap a token.
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The secret value, for the `Authorization` header and for scrubbing output.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token([redacted])")
    }
}

/// The settings of the rights service client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Base URL of the rights service, without a trailing slash.
    pub rights_url: String,
    /// The bearer token bound to the caller's JID.
    pub token: Token,
    /// Time allowed for one request.
    pub timeout: Duration,
}

/// The settings that come from the environment, read once by the caller.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    /// `XAT_RIGHTS_URL`.
    pub rights_url: Option<String>,
    /// `XAT_RIGHTS_TOKEN`.
    pub token: Option<String>,
    /// `XAT_CAPABILITIES`.
    pub capabilities: Option<String>,
}

/// The keys of the `--config` file. Unknown keys are an error so a typo does not pass as a missing setting.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    rights_url: Option<String>,
    rights_token: Option<String>,
    timeout_secs: Option<u64>,
}

/// An error text that names the line and never quotes the file: the parser's own message can repeat a value, and a value may be the token.
fn file_error(text: &str, error: &toml::de::Error) -> ConfigError {
    let line = error.span().map_or(0, |span| {
        text.get(..span.start)
            .map_or(0, |head| head.matches('\n').count() + 1)
    });
    ConfigError::File(format!(
        "the file is not valid TOML with the keys rights_url, rights_token and timeout_secs (line {line})"
    ))
}

/// Plain `http://` is allowed to a loopback host only: the bearer token and the answers would cross the network in the clear.
fn is_loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    matches!(host, "127.0.0.1" | "::1" | "localhost")
}

impl Config {
    /// Merge the environment over the TOML text of a config file. An environment value wins.
    pub fn load(env: &Env, file: Option<&str>) -> Result<Self, ConfigError> {
        let from_file = match file {
            Some(text) => toml::from_str::<FileSettings>(text).map_err(|e| file_error(text, &e))?,
            None => FileSettings::default(),
        };
        let present = |value: &Option<String>| value.clone().filter(|v| !v.is_empty());
        let url = present(&env.rights_url)
            .or_else(|| present(&from_file.rights_url))
            .ok_or(ConfigError::Missing("XAT_RIGHTS_URL"))?;
        let token = present(&env.token)
            .or_else(|| present(&from_file.rights_token))
            .ok_or(ConfigError::Missing("XAT_RIGHTS_TOKEN"))?;
        if !(url.starts_with("https://") || is_loopback_http(&url)) {
            return Err(ConfigError::Url);
        }
        let timeout_secs = match from_file.timeout_secs {
            Some(0) => {
                return Err(ConfigError::File(
                    "timeout_secs must be at least 1".to_owned(),
                ));
            }
            Some(secs) => secs,
            None => DEFAULT_TIMEOUT_SECS,
        };
        Ok(Self {
            rights_url: url.trim_end_matches('/').to_owned(),
            token: Token::new(token),
            timeout: Duration::from_secs(timeout_secs),
        })
    }
}

/// The capabilities granted to this process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities(Vec<String>);

impl Capabilities {
    /// Split a comma or space separated list into whole tokens.
    pub fn parse(list: &str) -> Self {
        Self(
            list.split(|c: char| c == ',' || c.is_whitespace())
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect(),
        )
    }

    /// The `--capabilities` flag when given, otherwise `XAT_CAPABILITIES`, otherwise none.
    pub fn from_sources(flag: Option<&str>, env: Option<&str>) -> Self {
        flag.or(env).map(Self::parse).unwrap_or_default()
    }

    /// True when `rooms` is one of the tokens.
    pub fn allows_rooms(&self) -> bool {
        self.0.iter().any(|token| token == "rooms")
    }
}

#[cfg(test)]
mod settings {
    use rstest::rstest;

    use super::*;

    fn env(url: Option<&str>, token: Option<&str>) -> Env {
        Env {
            rights_url: url.map(str::to_owned),
            token: token.map(str::to_owned),
            capabilities: None,
        }
    }

    #[test]
    fn load_should_use_the_environment_when_there_is_no_file() {
        let config = Config::load(
            &env(Some("https://rights.example.org"), Some("tok-1")),
            None,
        )
        .expect("loads");
        assert_eq!(config.rights_url, "https://rights.example.org");
        assert_eq!(config.token.expose(), "tok-1");
        assert_eq!(config.timeout, Duration::from_secs(DEFAULT_TIMEOUT_SECS));
    }

    #[test]
    fn load_should_trim_trailing_slashes_when_the_url_has_them() {
        let config = Config::load(
            &env(Some("https://rights.example.org//"), Some("tok-1")),
            None,
        )
        .expect("loads");
        assert_eq!(config.rights_url, "https://rights.example.org");
    }

    #[test]
    fn load_should_read_the_file_when_the_environment_is_empty() {
        let file = "rights_url = \"https://rights.example.org:8080\"\nrights_token = \"tok-file\"\ntimeout_secs = 3\n";
        let config = Config::load(&Env::default(), Some(file)).expect("loads");
        assert_eq!(config.rights_url, "https://rights.example.org:8080");
        assert_eq!(config.token.expose(), "tok-file");
        assert_eq!(config.timeout, Duration::from_secs(3));
    }

    #[test]
    fn load_should_prefer_the_environment_when_the_file_sets_the_same_value() {
        let file = "rights_url = \"https://file.example.org\"\nrights_token = \"tok-file\"\n";
        let config = Config::load(
            &env(Some("https://env.example.org"), Some("tok-env")),
            Some(file),
        )
        .expect("loads");
        assert_eq!(config.rights_url, "https://env.example.org");
        assert_eq!(config.token.expose(), "tok-env");
    }

    #[rstest]
    #[case(None, Some("tok"), ConfigError::Missing("XAT_RIGHTS_URL"))]
    #[case(Some(""), Some("tok"), ConfigError::Missing("XAT_RIGHTS_URL"))]
    #[case(
        Some("https://rights.example.org"),
        None,
        ConfigError::Missing("XAT_RIGHTS_TOKEN")
    )]
    #[case(
        Some("https://rights.example.org"),
        Some(""),
        ConfigError::Missing("XAT_RIGHTS_TOKEN")
    )]
    #[case(Some("rights.example.org"), Some("tok"), ConfigError::Url)]
    #[case(Some("ftp://rights.example.org"), Some("tok"), ConfigError::Url)]
    #[case(Some("http://rights.example.org"), Some("tok"), ConfigError::Url)]
    #[case(Some("http://127.0.0.1.example.org"), Some("tok"), ConfigError::Url)]
    #[case(Some("http://localhost.example.org"), Some("tok"), ConfigError::Url)]
    #[case(
        Some("http://127.0.0.1@rights.example.org"),
        Some("tok"),
        ConfigError::Url
    )]
    fn load_should_fail_with_a_clear_error_when_a_setting_is_missing_or_bad(
        #[case] url: Option<&str>,
        #[case] token: Option<&str>,
        #[case] expected: ConfigError,
    ) {
        assert_eq!(Config::load(&env(url, token), None), Err(expected));
    }

    #[rstest]
    #[case("http://127.0.0.1:8080")]
    #[case("http://127.0.0.1")]
    #[case("http://localhost:8080/")]
    #[case("http://[::1]:8080")]
    fn load_should_accept_plain_http_when_the_host_is_loopback(#[case] url: &str) {
        assert!(
            Config::load(&env(Some(url), Some("tok")), None).is_ok(),
            "{url}"
        );
    }

    #[test]
    fn load_should_fail_when_the_file_is_not_valid_toml() {
        assert!(matches!(
            Config::load(&Env::default(), Some("rights_url = ")),
            Err(ConfigError::File(_))
        ));
    }

    #[test]
    fn load_should_fail_when_the_timeout_is_zero() {
        let file = "timeout_secs = 0\n";
        assert!(matches!(
            Config::load(
                &env(Some("https://rights.example.org"), Some("tok")),
                Some(file)
            ),
            Err(ConfigError::File(_))
        ));
    }

    #[test]
    fn load_should_not_leak_the_token_when_the_file_is_broken() {
        let file = "rights_token = \"s3cr3t-in-file\nrights_url = 1\n";
        let error = Config::load(&Env::default(), Some(file)).expect_err("broken file");
        assert!(!error.to_string().contains("s3cr3t-in-file"), "{error}");
        assert!(
            !format!("{error:?}").contains("s3cr3t-in-file"),
            "{error:?}"
        );
    }

    #[rstest]
    #[case("rights_token = 987654321\n")]
    #[case("rights_url = 987654321\n")]
    #[case("timeout_secs = \"987654321\"\n")]
    #[case("987654321 = 1\n")]
    fn load_should_not_echo_values_when_the_file_has_a_wrong_type_or_key(#[case] file: &str) {
        let error = Config::load(&Env::default(), Some(file)).expect_err("bad file");
        assert!(matches!(error, ConfigError::File(_)), "{error:?}");
        assert!(
            !format!("{error} {error:?}").contains("987654321"),
            "{error}"
        );
    }

    #[test]
    fn load_should_name_the_line_when_the_file_has_a_wrong_type() {
        let error = Config::load(
            &Env::default(),
            Some("rights_url = \"http://x\"\n\ntimeout_secs = \"soon\"\n"),
        )
        .expect_err("bad file");
        assert!(error.to_string().contains("line 3"), "{error}");
    }

    #[test]
    fn debug_should_hide_the_token_when_the_config_is_printed() {
        let config = Config::load(
            &env(Some("https://rights.example.org"), Some("s3cr3t-value")),
            None,
        )
        .expect("loads");
        let shown = format!("{config:?} {:?}", config.token);
        assert!(!shown.contains("s3cr3t-value"), "{shown}");
        assert!(shown.contains("[redacted]"), "{shown}");
    }

    #[rstest]
    #[case("rooms", true)]
    #[case("rooms,directory", true)]
    #[case("directory rooms", true)]
    #[case(" directory , rooms ", true)]
    #[case("directory,rooms,guide", true)]
    #[case("", false)]
    #[case("directory", false)]
    #[case("chatrooms", false)]
    #[case("rooms2", false)]
    #[case("room", false)]
    #[case("ROOMS", false)]
    #[case("rooms:read", false)]
    fn capabilities_should_allow_rooms_only_when_rooms_is_a_whole_token(
        #[case] list: &str,
        #[case] allowed: bool,
    ) {
        assert_eq!(Capabilities::parse(list).allows_rooms(), allowed);
    }

    #[rstest]
    #[case(Some("rooms"), None, true)]
    #[case(None, Some("rooms"), true)]
    #[case(Some("rooms"), Some("directory"), true)]
    #[case(Some("directory"), Some("rooms"), false)]
    #[case(Some(""), Some("rooms"), false)]
    #[case(None, None, false)]
    fn capabilities_should_prefer_the_flag_when_both_sources_are_set(
        #[case] flag: Option<&str>,
        #[case] env: Option<&str>,
        #[case] allowed: bool,
    ) {
        assert_eq!(
            Capabilities::from_sources(flag, env).allows_rooms(),
            allowed
        );
    }
}
