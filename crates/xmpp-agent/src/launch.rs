//! The MCP servers of a session, built from the settings.

use std::path::Path;

use crate::config::{Capability, ChatSurface, HarnessTransport, Settings};

pub use xmpp_agent_acp::McpServer;

/// The servers the granted capabilities add. `exe` is this binary, which serves the directory tools.
pub fn mcp_servers(settings: &Settings, exe: &Path) -> Vec<McpServer> {
    mcp_servers_with_comms(settings, exe, None, None)
}

/// The servers the granted capabilities add, plus the `comms` MCP server when running in `wrapper` mode.
/// In `stdio` transport, uses host stdio comms server with `comms_socket`.
/// In remote (`unix` or `tcp`) transport, uses Streamable HTTP comms server when `http_token` is provided.
pub fn mcp_servers_with_comms(
    settings: &Settings,
    exe: &Path,
    comms_socket: Option<&Path>,
    http_token: Option<&str>,
) -> Vec<McpServer> {
    let path = |p: &Path| p.to_string_lossy().into_owned();
    let mut servers: Vec<McpServer> = settings
        .capabilities
        .iter()
        .filter_map(|capability| match capability {
            // The rooms server reads its rights URL and token from its own config file: only the path goes here, never a secret.
            Capability::Rooms => settings
                .rooms_config
                .as_deref()
                .map(|config| McpServer::Stdio {
                    name: "rooms".to_owned(),
                    command: "xmpp-agent-rooms".to_owned(),
                    args: vec![
                        "--config".to_owned(),
                        path(config),
                        "--capabilities".to_owned(),
                        "rooms".to_owned(),
                        "mcp".to_owned(),
                    ],
                    env: Vec::new(),
                }),
            Capability::Directory => {
                settings
                    .directory_document
                    .as_deref()
                    .map(|document| McpServer::Stdio {
                        name: "directory".to_owned(),
                        command: path(exe),
                        args: directory_args(document, settings.live_snapshot.as_deref()),
                        env: Vec::new(),
                    })
            }
        })
        .collect();
    if settings.chat_surface == ChatSurface::Wrapper {
        if settings.harness.transport == HarnessTransport::Stdio {
            if let Some(socket) = comms_socket {
                servers.push(McpServer::Stdio {
                    name: "comms".to_owned(),
                    command: path(exe),
                    args: vec!["comms-mcp".to_owned(), "--socket".to_owned(), path(socket)],
                    env: Vec::new(),
                });
            }
        } else if let (Some(token), Some(url)) =
            (http_token, settings.wrapper.comms_guest_url.as_deref())
        {
            servers.push(McpServer::Http {
                name: "comms".to_owned(),
                url: url.to_owned(),
                headers: vec![("Authorization".to_owned(), format!("Bearer {token}"))],
            });
        }
    }
    servers
}

/// `mcp --directory <document> [--snapshot <live snapshot>]`: the live snapshot `xmpp-agent` writes is the file the tools read.
fn directory_args(document: &Path, snapshot: Option<&Path>) -> Vec<String> {
    let mut args = vec![
        "mcp".to_owned(),
        "--directory".to_owned(),
        document.to_string_lossy().into_owned(),
    ];
    if let Some(snapshot) = snapshot {
        args.push("--snapshot".to_owned());
        args.push(snapshot.to_string_lossy().into_owned());
    }
    args
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::config::{
        Capability, ChatMode, ChatSurface, HarnessProfile, PermissionMode, Secret, WrapperSettings,
    };

    fn settings(capabilities: Vec<Capability>) -> Settings {
        Settings {
            jid: "agent@chat.example.org".to_owned(),
            password: Secret::new("pw-launch-secret-31".to_owned()),
            server: None,
            harness: HarnessProfile::default(),
            chat_surface: ChatSurface::Full,
            wrapper: WrapperSettings::default(),
            cwd: PathBuf::from("."),
            allowed: vec!["alice@chat.example.org".to_owned()],
            approvers: vec!["alice@chat.example.org".to_owned()],
            approval_timeout: Duration::from_secs(600),
            agent_start_timeout: Duration::from_secs(60),
            log_path: None,
            mode: PermissionMode::Default,
            control_room: None,
            capabilities,
            directory_document: Some(PathBuf::from("/etc/xat/directory.json")),
            rooms_config: Some(PathBuf::from("/etc/xat/rooms.toml")),
            chat: ChatMode::Dm,
            join_rooms: Vec::new(),
            room_nick: String::new(),
            room_rate_limit: 6,
            agent_turn_cap: 2,
            metrics_listen: None,
            xmpp_proxy: None,
            signing: crate::config::SigningSettings::default(),
            live_snapshot: None,
        }
    }

    const EXE: &str = "/opt/xat/bin/xmpp-agent";

    #[test]
    fn no_capability_should_add_no_server() {
        assert!(mcp_servers(&settings(vec![]), Path::new(EXE)).is_empty());
    }

    #[test]
    fn the_directory_capability_should_start_this_binary_with_the_document() {
        let servers = mcp_servers(&settings(vec![Capability::Directory]), Path::new(EXE));
        assert_eq!(
            servers,
            [McpServer::Stdio {
                name: "directory".to_owned(),
                command: EXE.to_owned(),
                args: ["mcp", "--directory", "/etc/xat/directory.json"]
                    .map(str::to_owned)
                    .to_vec(),
                env: Vec::new(),
            }]
        );
    }

    #[test]
    fn the_directory_server_should_get_the_live_snapshot_when_the_setting_is_set() {
        let mut s = settings(vec![Capability::Directory]);
        s.live_snapshot = Some(PathBuf::from("/run/xat/live.json"));
        let servers = mcp_servers(&s, Path::new(EXE));
        let McpServer::Stdio { args, env, .. } = &servers[0] else {
            panic!("expected stdio");
        };
        assert_eq!(
            args,
            &[
                "mcp",
                "--directory",
                "/etc/xat/directory.json",
                "--snapshot",
                "/run/xat/live.json"
            ]
            .map(str::to_owned)
            .to_vec()
        );
        assert!(env.is_empty());
    }

    #[test]
    fn the_snapshot_should_not_reach_the_rooms_server_nor_a_directory_without_a_document() {
        let mut s = settings(vec![Capability::Rooms]);
        s.live_snapshot = Some(PathBuf::from("/run/xat/live.json"));
        let rooms = mcp_servers(&s, Path::new(EXE));
        let McpServer::Stdio { args, .. } = &rooms[0] else {
            panic!("expected stdio");
        };
        assert!(!args.iter().any(|a| a.contains("snapshot")));
        let mut s = settings(vec![Capability::Directory]);
        s.directory_document = None;
        s.live_snapshot = Some(PathBuf::from("/run/xat/live.json"));
        assert!(mcp_servers(&s, Path::new(EXE)).is_empty());
    }

    #[test]
    fn the_rooms_capability_should_start_the_rooms_server_with_its_config_file_and_the_capability()
    {
        let servers = mcp_servers(&settings(vec![Capability::Rooms]), Path::new(EXE));
        assert_eq!(
            servers,
            [McpServer::Stdio {
                name: "rooms".to_owned(),
                command: "xmpp-agent-rooms".to_owned(),
                args: [
                    "--config",
                    "/etc/xat/rooms.toml",
                    "--capabilities",
                    "rooms",
                    "mcp"
                ]
                .map(str::to_owned)
                .to_vec(),
                env: Vec::new(),
            }]
        );
    }

    #[test]
    fn both_capabilities_should_add_both_servers_in_the_order_of_the_capabilities() {
        let both = mcp_servers(
            &settings(vec![Capability::Rooms, Capability::Directory]),
            Path::new(EXE),
        );
        let names: Vec<_> = both.iter().map(|s| s.name()).collect();
        assert_eq!(names, ["rooms", "directory"]);
    }

    #[test]
    fn a_capability_without_its_path_should_add_no_server() {
        let mut s = settings(vec![Capability::Rooms, Capability::Directory]);
        s.directory_document = None;
        s.rooms_config = None;
        assert!(mcp_servers(&s, Path::new(EXE)).is_empty());
    }

    #[test]
    fn no_server_should_carry_a_secret_in_its_arguments_or_environment() {
        let s = settings(vec![Capability::Rooms, Capability::Directory]);
        for server in mcp_servers(&s, Path::new(EXE)) {
            let McpServer::Stdio { env, .. } = &server else {
                panic!("expected stdio");
            };
            assert!(env.is_empty(), "{server:?}");
            let shown = format!("{server:?}");
            assert!(!shown.contains(s.password.expose()), "{shown}");
            assert!(!shown.contains("token"), "{shown}");
        }
    }

    #[test]
    fn wrapper_surface_should_inject_comms_mcp_server_with_socket_path() {
        let mut s = settings(vec![]);
        s.chat_surface = ChatSurface::Wrapper;
        let servers =
            mcp_servers_with_comms(&s, Path::new(EXE), Some(Path::new("/tmp/c.sock")), None);
        assert_eq!(
            servers,
            [McpServer::Stdio {
                name: "comms".to_owned(),
                command: EXE.to_owned(),
                args: ["comms-mcp", "--socket", "/tmp/c.sock"]
                    .map(str::to_owned)
                    .to_vec(),
                env: Vec::new(),
            }]
        );
        s.chat_surface = ChatSurface::Full;
        assert!(
            mcp_servers_with_comms(&s, Path::new(EXE), Some(Path::new("/tmp/c.sock")), None)
                .is_empty()
        );
    }

    #[test]
    fn wrapper_surface_with_remote_transport_should_not_inject_comms_mcp_server() {
        let mut s = settings(vec![]);
        s.chat_surface = ChatSurface::Wrapper;
        s.harness.transport =
            crate::config::HarnessTransport::Unix(PathBuf::from("/tmp/guest.sock"));
        let servers =
            mcp_servers_with_comms(&s, Path::new(EXE), Some(Path::new("/tmp/c.sock")), None);
        assert!(
            servers.is_empty(),
            "expected no comms mcp server for unix transport without guest url, got: {servers:?}"
        );

        s.harness.transport =
            crate::config::HarnessTransport::Tcp("127.0.0.1:9999".parse().unwrap());
        let servers_tcp =
            mcp_servers_with_comms(&s, Path::new(EXE), Some(Path::new("/tmp/c.sock")), None);
        assert!(
            servers_tcp.is_empty(),
            "expected no comms mcp server for tcp transport without guest url, got: {servers_tcp:?}"
        );
    }

    #[test]
    fn wrapper_surface_with_remote_transport_and_guest_url_injects_http_server() {
        let mut s = settings(vec![]);
        s.chat_surface = ChatSurface::Wrapper;
        s.harness.transport =
            crate::config::HarnessTransport::Unix(PathBuf::from("/tmp/guest.sock"));
        s.wrapper.comms_guest_url = Some("http://192.0.2.1:8080/mcp".to_owned());
        s.wrapper.comms_http_socket = Some(PathBuf::from("/tmp/parent/comms-http.sock"));

        let servers = mcp_servers_with_comms(
            &s,
            Path::new(EXE),
            Some(Path::new("/tmp/parent/comms-http.sock")),
            Some("dummytoken1234"),
        );
        assert_eq!(
            servers,
            [McpServer::Http {
                name: "comms".to_owned(),
                url: "http://192.0.2.1:8080/mcp".to_owned(),
                headers: vec![(
                    "Authorization".to_owned(),
                    "Bearer dummytoken1234".to_owned()
                )],
            }]
        );
    }
}
