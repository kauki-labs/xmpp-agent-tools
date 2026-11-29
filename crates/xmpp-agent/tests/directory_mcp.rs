//! The directory tools in process: a real rmcp client talks to the server over an in-memory pipe.

use std::borrow::Cow;

use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ContentBlock,
    Implementation,
};
use serde_json::{Map, Value, json};
use xmpp_agent::directory_tools::DirectoryServer;
use xmpp_agent_directory::{DocEntry, Jid, Kind, Live, LiveContact, merge};

type Client = rmcp::service::RunningService<rmcp::RoleClient, ClientConfig>;

fn jid(text: &str) -> Jid {
    Jid::parse(text).unwrap()
}

fn server(pointer: Option<&str>) -> DirectoryServer {
    let live = Live {
        rooms: vec![],
        roster: vec![LiveContact {
            jid: jid("bot-a@chat.example.org"),
            online: true,
        }],
    };
    let document = [DocEntry {
        kind: Kind::Room,
        jid: jid("ops@rooms.example.org"),
        about: Some("operations".to_owned()),
    }];
    DirectoryServer::new(merge(&live, &document), pointer.map(str::to_owned))
}

async fn connect(server: DirectoryServer) -> Client {
    let (server_end, client_end) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        let running = server.serve(server_end).await.expect("server starts");
        let _ = running.waiting().await;
    });
    let info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("test-client", "0"),
    );
    info.serve(client_end).await.expect("client starts")
}

fn call(name: &'static str, args: Value) -> CallToolRequestParams {
    let Value::Object(map) = args else {
        panic!("an object")
    };
    CallToolRequestParams::new(Cow::Borrowed(name)).with_arguments(map)
}

fn text_of(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| match c {
            ContentBlock::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn list_tools_should_return_exactly_the_three_directory_tools_and_no_room_tool() {
    let client = connect(server(None)).await;
    let mut names: Vec<String> = client
        .list_all_tools()
        .await
        .expect("list")
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["directory_list", "directory_whois", "guide"]);
    assert!(names.iter().all(|n| !n.starts_with("room")), "{names:?}");
}

#[tokio::test]
async fn list_tools_should_describe_the_arguments() {
    let client = connect(server(None)).await;
    let tools = client.list_all_tools().await.expect("list");
    let schema = |name: &str| {
        let tool = tools.iter().find(|t| t.name == name).expect(name);
        Value::Object((*tool.input_schema).clone())
    };
    let list = schema("directory_list");
    assert_eq!(list["properties"]["kind"]["type"], "string");
    assert_eq!(list["required"].as_array().map_or(0, Vec::len), 0);
    let whois = schema("directory_whois");
    assert_eq!(whois["properties"]["jid"]["type"], "string");
    assert_eq!(whois["required"], json!(["jid"]));
    let guide = schema("guide");
    assert_eq!(guide["type"], "object");
    assert_eq!(guide["properties"].as_object().map_or(1, Map::len), 0);
    for tool in &tools {
        assert!(
            tool.description.as_deref().is_some_and(|d| d.len() > 10),
            "{}",
            tool.name
        );
    }
}

#[tokio::test]
async fn directory_list_should_return_every_entry_and_filter_by_kind() {
    let client = connect(server(None)).await;
    let all = client
        .call_tool(call("directory_list", json!({})))
        .await
        .expect("call");
    assert_ne!(all.is_error, Some(true));
    assert_eq!(
        text_of(&all),
        "room ops@rooms.example.org (not joined) - operations\naccount bot-a@chat.example.org (online)"
    );
    let rooms = client
        .call_tool(call("directory_list", json!({"kind": "room"})))
        .await
        .expect("call");
    assert_eq!(
        text_of(&rooms),
        "room ops@rooms.example.org (not joined) - operations"
    );
}

#[tokio::test]
async fn directory_list_should_refuse_an_unknown_or_non_string_kind() {
    let client = connect(server(None)).await;
    for kind in [json!("rooms"), json!(3), json!(null)] {
        let result = client
            .call_tool(call("directory_list", json!({"kind": kind})))
            .await
            .expect("call");
        assert_eq!(result.is_error, Some(true), "{kind}");
        assert!(text_of(&result).contains("kind"), "{kind}");
    }
}

#[tokio::test]
async fn directory_whois_should_return_the_entry_or_say_there_is_none() {
    let client = connect(server(None)).await;
    let found = client
        .call_tool(call(
            "directory_whois",
            json!({"jid": "BOT-A@chat.example.org"}),
        ))
        .await
        .expect("call");
    assert_eq!(text_of(&found), "account bot-a@chat.example.org (online)");
    let missing = client
        .call_tool(call(
            "directory_whois",
            json!({"jid": "nobody@chat.example.org"}),
        ))
        .await
        .expect("call");
    assert_eq!(text_of(&missing), "no entry for nobody@chat.example.org");
    assert_ne!(missing.is_error, Some(true));
}

#[tokio::test]
async fn directory_whois_should_refuse_a_missing_or_non_string_jid() {
    let client = connect(server(None)).await;
    for args in [json!({}), json!({"jid": 7}), json!({"jid": null})] {
        let result = client
            .call_tool(call("directory_whois", args.clone()))
            .await
            .expect("call");
        assert_eq!(result.is_error, Some(true), "{args}");
        assert!(text_of(&result).contains("jid"), "{args}");
    }
}

#[tokio::test]
async fn guide_should_return_the_built_in_text_and_the_pointer() {
    let client = connect(server(Some("docs/guide.md"))).await;
    let result = client
        .call_tool(call("guide", json!({})))
        .await
        .expect("call");
    let text = text_of(&result);
    assert!(text.contains("directory_list"), "{text}");
    assert!(text.ends_with("More guidance: docs/guide.md"), "{text}");
    let bare = connect(server(None)).await;
    let text = text_of(
        &bare
            .call_tool(call("guide", json!({})))
            .await
            .expect("call"),
    );
    assert!(!text.contains("More guidance"), "{text}");
}

#[tokio::test]
async fn call_tool_should_refuse_a_room_tool_and_any_unknown_name() {
    let client = connect(server(None)).await;
    for name in ["room_create", "room_assign", "room_unassign", "whoami", ""] {
        let outcome = client
            .call_tool(CallToolRequestParams::new(Cow::Owned(name.to_owned())))
            .await;
        assert!(outcome.is_err(), "{name}");
    }
}

#[tokio::test]
async fn the_server_should_name_itself_and_offer_tools_only() {
    let client = connect(server(None)).await;
    let info = client.peer_info().expect("the server answered initialize");
    let name = info.server_info.as_ref().map(|i| i.name.as_str());
    assert_eq!(name, Some("xmpp-agent"));
    assert!(info.capabilities.tools.is_some());
    assert!(info.capabilities.resources.is_none());
    assert!(info.capabilities.prompts.is_none());
}

// ---- the live snapshot ----

mod live {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use xmpp_agent::directory_tools::from_files;
    use xmpp_agent_directory::{LiveMember, LiveRoom, write_snapshot};

    use super::*;

    const DOC: &str = r#"{"version":1,"guide":"docs/guide.md","entries":[{"kind":"room","jid":"ops@rooms.example.org","about":"operations"},{"kind":"account","jid":"bot-a@chat.example.org"}]}"#;

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xat-live-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn live_with(online: bool) -> Live {
        Live {
            rooms: vec![LiveRoom {
                jid: jid("ops@rooms.example.org"),
                members: vec![LiveMember {
                    nick: "hidden".to_owned(),
                    real_jid: None,
                    online: true,
                }],
            }],
            roster: vec![LiveContact {
                jid: jid("bot-a@chat.example.org"),
                online,
            }],
        }
    }

    fn server_in(dir: &std::path::Path) -> (DirectoryServer, PathBuf) {
        let document = dir.join("directory.json");
        std::fs::write(&document, DOC).unwrap();
        let snapshot = dir.join("live.json");
        (from_files(&document, Some(&snapshot)).unwrap(), snapshot)
    }

    async fn text(client: &Client, name: &'static str, args: Value) -> String {
        text_of(&client.call_tool(call(name, args)).await.expect("call"))
    }

    #[tokio::test]
    async fn the_tools_should_merge_the_live_picture_over_the_document() {
        let dir = dir("merge");
        let (server, snapshot) = server_in(&dir);
        write_snapshot(&snapshot, &live_with(true), now()).unwrap();
        let client = connect(server).await;
        let list = text(&client, "directory_list", json!({})).await;
        assert_eq!(
            list,
            [
                "room ops@rooms.example.org (joined) - operations",
                "account bot-a@chat.example.org (online)",
                "occupant ops@rooms.example.org/hidden (online)",
            ]
            .join("\n")
        );
        let who = text(
            &client,
            "directory_whois",
            json!({"jid": "ops@rooms.example.org/hidden"}),
        )
        .await;
        assert_eq!(who, "occupant ops@rooms.example.org/hidden (online)");
    }

    #[tokio::test]
    async fn the_snapshot_should_be_read_again_on_every_call() {
        let dir = dir("again");
        let (server, snapshot) = server_in(&dir);
        write_snapshot(&snapshot, &live_with(true), now()).unwrap();
        let client = connect(server).await;
        let who = json!({"jid": "bot-a@chat.example.org"});
        assert!(
            text(&client, "directory_whois", who.clone())
                .await
                .contains("(online)")
        );
        write_snapshot(&snapshot, &live_with(false), now()).unwrap();
        assert!(
            text(&client, "directory_whois", who)
                .await
                .contains("(offline)")
        );
    }

    #[tokio::test]
    async fn a_missing_snapshot_should_leave_the_document_alone_and_say_so() {
        let dir = dir("missing");
        let (server, _) = server_in(&dir);
        let client = connect(server).await;
        let list = text(&client, "directory_list", json!({})).await;
        assert!(list.starts_with("room ops@rooms.example.org (not joined) - operations\naccount bot-a@chat.example.org (unknown)"), "{list}");
        assert!(
            list.contains("note: no live data: no snapshot file"),
            "{list}"
        );
    }

    #[tokio::test]
    async fn a_stale_snapshot_should_not_be_used_and_the_answer_says_so() {
        let dir = dir("stale");
        let (server, snapshot) = server_in(&dir);
        write_snapshot(&snapshot, &live_with(true), now() - 600).unwrap();
        let client = connect(server).await;
        let list = text(&client, "directory_list", json!({})).await;
        assert!(list.contains("(unknown)"), "{list}");
        assert!(
            list.contains("note: no live data: the snapshot is older"),
            "{list}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_snapshot_others_can_read_should_not_be_used_and_the_answer_says_so() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir("mode");
        let (server, snapshot) = server_in(&dir);
        write_snapshot(&snapshot, &live_with(true), now()).unwrap();
        std::fs::set_permissions(&snapshot, std::fs::Permissions::from_mode(0o644)).unwrap();
        let client = connect(server).await;
        let who = text(
            &client,
            "directory_whois",
            json!({"jid": "bot-a@chat.example.org"}),
        )
        .await;
        assert!(who.contains("(unknown)"), "{who}");
        assert!(who.contains("group or other"), "{who}");
    }

    #[tokio::test]
    async fn the_guide_should_not_carry_the_note() {
        let dir = dir("guide");
        let (server, _) = server_in(&dir);
        let client = connect(server).await;
        let text = text(&client, "guide", json!({})).await;
        assert!(!text.contains("note:"), "{text}");
        assert!(text.ends_with("More guidance: docs/guide.md"), "{text}");
    }

    #[tokio::test]
    async fn a_server_with_no_snapshot_configured_should_never_add_a_note() {
        let list = text_of(
            &connect(server(None))
                .await
                .call_tool(call("directory_list", json!({})))
                .await
                .unwrap(),
        );
        assert!(!list.contains("note:"), "{list}");
    }

    #[test]
    fn from_files_should_refuse_a_bad_document_even_with_a_snapshot() {
        let dir = dir("bad");
        let document = dir.join("directory.json");
        std::fs::write(&document, r#"{"version":9}"#).unwrap();
        let error = from_files(&document, Some(&dir.join("live.json"))).unwrap_err();
        assert!(error.contains("version"), "{error}");
    }
}
