//! The read-only directory tools as an MCP server: `directory_list`, `directory_whois` and `guide`.
//!
//! They answer from a [`Directory`] fixed at start. No tool creates a room, assigns anyone or sends a message; the room tools are a
//! different binary.

use std::sync::Arc;

use rmcp::ErrorData as McpError;
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use serde_json::{Map, Value, json};
use xmpp_agent_directory::{
    Directory, DocEntry, Live, guide, merge, parse_kind, render_list, render_whois,
};

/// The MCP handler.
#[derive(Debug, Clone)]
pub struct DirectoryServer {
    source: Arc<Source>,
    pointer: Option<String>,
}

/// Where the directory comes from on each call.
#[derive(Debug)]
enum Source {
    /// A directory fixed at start.
    Fixed(Directory),
    /// The document entries merged with the live snapshot at `snapshot`.
    Live {
        entries: Vec<DocEntry>,
        snapshot: std::path::PathBuf,
    },
}

/// The directory for one call, and the note to add when live data was expected and not used.
struct View {
    directory: Directory,
    note: Option<String>,
}

impl View {
    /// The answer, with the note on a line of its own.
    fn with_note(&self, text: String) -> String {
        match &self.note {
            Some(note) => format!("{text}\nnote: no live data: {note}"),
            None => text,
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Source {
    fn view(&self) -> View {
        match self {
            Self::Fixed(directory) => View {
                directory: directory.clone(),
                note: None,
            },
            Self::Live { entries, snapshot } => {
                match xmpp_agent_directory::read_snapshot(snapshot, now_secs()) {
                    Ok(live) => View {
                        directory: merge(&live, entries),
                        note: None,
                    },
                    Err(error) => View {
                        directory: merge(&Live::default(), entries),
                        note: Some(error.to_string()),
                    },
                }
            }
        }
    }
}

impl DirectoryServer {
    /// Serve the document entries merged with the live snapshot at `snapshot`, read again on every call. A snapshot that is missing,
    /// stale or refused leaves the document alone and says so in the answer.
    pub fn live(
        entries: Vec<DocEntry>,
        pointer: Option<String>,
        snapshot: std::path::PathBuf,
    ) -> Self {
        Self {
            source: Arc::new(Source::Live { entries, snapshot }),
            pointer,
        }
    }

    /// Serve this directory. `pointer` is the guide pointer from the document.
    pub fn new(directory: Directory, pointer: Option<String>) -> Self {
        Self {
            source: Arc::new(Source::Fixed(directory)),
            pointer,
        }
    }
}

fn schema(properties: &[(&str, &str)], required: &[&str]) -> Arc<Map<String, Value>> {
    let props: Map<String, Value> = properties
        .iter()
        .map(|(name, text)| {
            (
                (*name).to_owned(),
                json!({"type": "string", "description": text}),
            )
        })
        .collect();
    let Value::Object(map) = json!({"type": "object", "properties": props, "required": required})
    else {
        unreachable!("a json! object literal")
    };
    Arc::new(map)
}

/// The tool definitions.
pub fn tool_list() -> Vec<Tool> {
    vec![
        Tool::new(
            "directory_list",
            "List the rooms and accounts you can reach. Give kind to see one kind only.",
            schema(
                &[("kind", "room, account or occupant. Leave out for all.")],
                &[],
            ),
        ),
        Tool::new(
            "directory_whois",
            "Show what is known about one JID, for example a room or an account.",
            schema(&[("jid", "The JID to look up")], &["jid"]),
        ),
        Tool::new(
            "guide",
            "Explain how to find who and what you can reach in chat.",
            schema(&[], &[]),
        ),
    ]
}

fn refusal(text: &str) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(text)]).into()
}

fn answer(text: String) -> CallToolResponse {
    CallToolResult::success(vec![ContentBlock::text(text)]).into()
}

/// A string argument. `Ok(None)` when the argument is absent; `Err` when it is there and not a string.
fn text_arg(arguments: &Option<Map<String, Value>>, key: &str) -> Result<Option<String>, ()> {
    match arguments.as_ref().and_then(|map| map.get(key)) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(()),
    }
}

impl ServerHandler for DirectoryServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("xmpp-agent", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tool_list()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = &request.arguments;
        Ok(match request.name.as_ref() {
            "directory_list" => match text_arg(args, "kind") {
                Ok(None) => {
                    let view = self.source.view();
                    answer(view.with_note(render_list(&view.directory, None)))
                }
                Ok(Some(text)) => match parse_kind(&text) {
                    Some(kind) => {
                        let view = self.source.view();
                        answer(view.with_note(render_list(&view.directory, Some(kind))))
                    }
                    None => refusal("kind must be room, account or occupant"),
                },
                Err(()) => refusal("kind must be a string"),
            },
            "directory_whois" => match text_arg(args, "jid") {
                Ok(Some(jid)) => {
                    let view = self.source.view();
                    answer(view.with_note(render_whois(&view.directory, &jid)))
                }
                Ok(None) => refusal("jid is required"),
                Err(()) => refusal("jid must be a string"),
            },
            "guide" => answer(guide(self.pointer.as_deref())),
            _ => return Err(McpError::invalid_params("unknown tool", None)),
        })
    }
}

/// Build the server from a directory document on disk, with every entry from the document. The error names the path and the problem
/// and never repeats a value from the file.
pub fn from_document(path: &std::path::Path) -> Result<DirectoryServer, String> {
    from_files(path, None)
}

/// Build the server from a directory document and, when given, the live snapshot file that `xmpp-agent` writes. The document is
/// loaded now and refused whole when bad; the snapshot is read again on every call.
pub fn from_files(
    document: &std::path::Path,
    snapshot: Option<&std::path::Path>,
) -> Result<DirectoryServer, String> {
    let loaded = xmpp_agent_directory::load_path(document)
        .map_err(|error| format!("{}: {error}", document.display()))?;
    match snapshot {
        Some(path) => Ok(DirectoryServer::live(
            loaded.entries,
            loaded.guide,
            path.to_path_buf(),
        )),
        None => {
            let directory = merge(&Live::default(), &loaded.entries);
            Ok(DirectoryServer::new(directory, loaded.guide))
        }
    }
}

/// Build the server from a directory document that is a file path or an `https://` URL, and optionally the live snapshot file. A URL
/// that is not `https://` is refused, never read as a path. The error names the problem and never repeats the URL or a value from
/// the document.
pub fn from_source(
    source: &str,
    snapshot: Option<&std::path::Path>,
    options: &crate::directory_url::FetchOptions,
) -> Result<DirectoryServer, String> {
    if !crate::directory_url::is_url(source) {
        return from_files(std::path::Path::new(source), snapshot);
    }
    let document =
        crate::directory_url::fetch(source, options).map_err(|error| error.to_string())?;
    Ok(match snapshot {
        Some(path) => DirectoryServer::live(document.entries, document.guide, path.to_path_buf()),
        None => DirectoryServer::new(merge(&Live::default(), &document.entries), document.guide),
    })
}
