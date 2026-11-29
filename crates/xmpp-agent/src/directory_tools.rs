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
use xmpp_agent_directory::Directory;

/// The MCP handler.
#[derive(Debug, Clone)]
pub struct DirectoryServer {
    directory: Arc<Directory>,
    pointer: Option<String>,
}

impl DirectoryServer {
    /// Serve this directory. `pointer` is the guide pointer from the document.
    pub fn new(directory: Directory, pointer: Option<String>) -> Self {
        Self {
            directory: Arc::new(directory),
            pointer,
        }
    }
}

/// The tool definitions.
pub fn tool_list() -> Vec<Tool> {
    Vec::new()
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
        _request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let _ = (
            &self.directory,
            &self.pointer,
            json!({}),
            Map::<String, Value>::new(),
        );
        Ok(CallToolResult::error(vec![ContentBlock::text("not implemented")]).into())
    }
}
