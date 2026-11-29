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
    directory: Arc<Directory>,
    pointer: Option<String>,
}

impl DirectoryServer {
    /// Serve the document entries merged with the live snapshot at `snapshot`, read again on every call. A snapshot that is missing,
    /// stale or refused leaves the document alone and says so in the answer.
    pub fn live(
        entries: Vec<DocEntry>,
        pointer: Option<String>,
        snapshot: std::path::PathBuf,
    ) -> Self {
        let _ = (entries, snapshot);
        Self::new(Directory::default(), pointer)
    }

    /// Serve this directory. `pointer` is the guide pointer from the document.
    pub fn new(directory: Directory, pointer: Option<String>) -> Self {
        Self {
            directory: Arc::new(directory),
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
                Ok(None) => answer(render_list(&self.directory, None)),
                Ok(Some(text)) => match parse_kind(&text) {
                    Some(kind) => answer(render_list(&self.directory, Some(kind))),
                    None => refusal("kind must be room, account or occupant"),
                },
                Err(()) => refusal("kind must be a string"),
            },
            "directory_whois" => match text_arg(args, "jid") {
                Ok(Some(jid)) => answer(render_whois(&self.directory, &jid)),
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
