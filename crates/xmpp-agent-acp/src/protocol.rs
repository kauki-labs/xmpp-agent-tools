//! Public types for ACP sessions: events, configurations, capabilities, and errors.

use std::fmt;
use std::path::{Path, PathBuf};

pub use agent_client_protocol::schema::v1::ToolCallLocation;
use agent_client_protocol::schema::v1::{
    ContentBlock, EmbeddedResource, EmbeddedResourceResource, EnvVariable, HttpHeader,
    ImageContent, McpServerHttp, McpServerSse, McpServerStdio, ResourceLink, TextContent,
    TextResourceContents,
};
use serde_json::Value;

/// What an agent tells the client during a turn.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    Text(String),
    Thought(String),
    ToolCall {
        id: String,
        title: String,
        kind: String,
        raw_input: Value,
    },
    ToolUpdate {
        id: String,
        status: String,
        content: Option<String>,
    },
    /// The agent waits for [`crate::session::AcpSession::respond_permission`].
    Permission {
        request_id: String,
        tool_call_id: String,
        title: String,
        kind: String,
        locations: Vec<ToolCallLocation>,
        raw_input: Value,
        options: Vec<PermOption>,
    },
    Commands(Vec<String>),
    Done {
        stop_reason: String,
    },
    Exited(String),
}

/// One choice of a permission request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermOption {
    pub id: String,
    pub name: String,
    pub kind: String,
}

impl PermOption {
    pub fn new(id: impl Into<String>, name: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            kind: kind.into(),
        }
    }
}

/// Description of an MCP server to provide to the agent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServer {
    Stdio {
        name: String,
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Http {
        name: String,
        url: String,
        headers: Vec<(String, String)>,
    },
    Sse {
        name: String,
        url: String,
        headers: Vec<(String, String)>,
    },
}

impl McpServer {
    pub fn stdio(
        name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
        env: Vec<(String, String)>,
    ) -> Self {
        Self::Stdio {
            name: name.into(),
            command: command.into(),
            args,
            env,
        }
    }

    pub fn http(
        name: impl Into<String>,
        url: impl Into<String>,
        headers: Vec<(String, String)>,
    ) -> Self {
        Self::Http {
            name: name.into(),
            url: url.into(),
            headers,
        }
    }

    pub fn sse(
        name: impl Into<String>,
        url: impl Into<String>,
        headers: Vec<(String, String)>,
    ) -> Self {
        Self::Sse {
            name: name.into(),
            url: url.into(),
            headers,
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Stdio { name, .. } => name,
            Self::Http { name, .. } => name,
            Self::Sse { name, .. } => name,
        }
    }
}

impl From<McpServer> for agent_client_protocol::schema::v1::McpServer {
    fn from(s: McpServer) -> Self {
        match s {
            McpServer::Stdio {
                name,
                command,
                args,
                env,
            } => {
                let mut stdio = McpServerStdio::new(name, command).args(args);
                if !env.is_empty() {
                    let vars: Vec<EnvVariable> = env
                        .into_iter()
                        .map(|(k, v)| EnvVariable::new(k, v))
                        .collect();
                    stdio = stdio.env(vars);
                }
                agent_client_protocol::schema::v1::McpServer::Stdio(stdio)
            }
            McpServer::Http { name, url, headers } => {
                let mut http = McpServerHttp::new(name, url);
                if !headers.is_empty() {
                    let hdrs: Vec<HttpHeader> = headers
                        .into_iter()
                        .map(|(k, v)| HttpHeader::new(k, v))
                        .collect();
                    http = http.headers(hdrs);
                }
                agent_client_protocol::schema::v1::McpServer::Http(http)
            }
            McpServer::Sse { name, url, headers } => {
                let mut sse = McpServerSse::new(name, url);
                if !headers.is_empty() {
                    let hdrs: Vec<HttpHeader> = headers
                        .into_iter()
                        .map(|(k, v)| HttpHeader::new(k, v))
                        .collect();
                    sse = sse.headers(hdrs);
                }
                agent_client_protocol::schema::v1::McpServer::Sse(sse)
            }
        }
    }
}

/// A multimodal block for prompts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptBlock {
    Text(String),
    Image {
        data: String,
        mime_type: String,
    },
    Resource {
        uri: String,
        text: Option<String>,
        mime_type: Option<String>,
    },
}

impl PromptBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    pub fn image(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self::Image {
            data: data.into(),
            mime_type: mime_type.into(),
        }
    }

    pub fn resource(
        uri: impl Into<String>,
        text: Option<String>,
        mime_type: Option<String>,
    ) -> Self {
        Self::Resource {
            uri: uri.into(),
            text,
            mime_type,
        }
    }
}

impl From<PromptBlock> for ContentBlock {
    fn from(block: PromptBlock) -> Self {
        match block {
            PromptBlock::Text(s) => ContentBlock::Text(TextContent::new(s)),
            PromptBlock::Image { data, mime_type } => {
                ContentBlock::Image(ImageContent::new(data, mime_type))
            }
            PromptBlock::Resource {
                uri,
                text,
                mime_type,
            } => {
                if let Some(txt) = text {
                    let mut res = TextResourceContents::new(txt, &uri);
                    if let Some(mt) = mime_type {
                        res = res.mime_type(mt);
                    }
                    ContentBlock::Resource(EmbeddedResource::new(
                        EmbeddedResourceResource::TextResourceContents(res),
                    ))
                } else {
                    ContentBlock::ResourceLink(ResourceLink::new(&uri, &uri))
                }
            }
        }
    }
}

/// Trait for types convertible into a list of ACP `ContentBlock`s.
pub trait PromptInput {
    fn into_content_blocks(self) -> Vec<ContentBlock>;
}

impl PromptInput for &str {
    fn into_content_blocks(self) -> Vec<ContentBlock> {
        vec![ContentBlock::Text(TextContent::new(self))]
    }
}

impl PromptInput for String {
    fn into_content_blocks(self) -> Vec<ContentBlock> {
        vec![ContentBlock::Text(TextContent::new(self))]
    }
}

impl PromptInput for PromptBlock {
    fn into_content_blocks(self) -> Vec<ContentBlock> {
        vec![self.into()]
    }
}

impl PromptInput for Vec<PromptBlock> {
    fn into_content_blocks(self) -> Vec<ContentBlock> {
        self.into_iter().map(Into::into).collect()
    }
}

impl PromptInput for ContentBlock {
    fn into_content_blocks(self) -> Vec<ContentBlock> {
        vec![self]
    }
}

impl PromptInput for Vec<ContentBlock> {
    fn into_content_blocks(self) -> Vec<ContentBlock> {
        self
    }
}

/// Discovered capabilities and metadata of the connected ACP agent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentInfo {
    pub auth_methods: Vec<String>,
    pub load_session: bool,
    pub prompt_capabilities: PromptCapabilitiesInfo,
    pub mcp_capabilities: McpCapabilitiesInfo,
    pub modes: ModesInfo,
    pub config_options: Vec<ConfigOptionInfo>,
    pub available_commands: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromptCapabilitiesInfo {
    pub image: bool,
    pub embedded_context: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpCapabilitiesInfo {
    pub http: bool,
    pub sse: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModesInfo {
    pub current: Option<String>,
    pub available: Vec<ModeInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOptionInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub current_value: Option<String>,
    pub options: Vec<String>,
}

/// Options when creating or attaching to an ACP session.
#[derive(Debug, Clone, Default)]
pub struct SessionOptions {
    pub cwd: Option<PathBuf>,
    pub mcp_servers: Vec<McpServer>,
    pub mode: Option<String>,
    pub config_options: Vec<(String, String)>,
    pub auth_method: Option<String>,
    pub load_session_id: Option<String>,
}

impl SessionOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cwd(mut self, path: impl AsRef<Path>) -> Self {
        self.cwd = Some(path.as_ref().to_path_buf());
        self
    }

    pub fn mcp_servers(mut self, servers: Vec<McpServer>) -> Self {
        self.mcp_servers = servers;
        self
    }

    pub fn add_mcp_server(mut self, server: McpServer) -> Self {
        self.mcp_servers.push(server);
        self
    }

    pub fn mode(mut self, mode: impl Into<String>) -> Self {
        self.mode = Some(mode.into());
        self
    }

    pub fn config_option(mut self, id: impl Into<String>, value: impl Into<String>) -> Self {
        self.config_options.push((id.into(), value.into()));
        self
    }

    pub fn auth_method(mut self, method_id: impl Into<String>) -> Self {
        self.auth_method = Some(method_id.into());
        self
    }

    pub fn load_session_id(mut self, session_id: impl Into<String>) -> Self {
        self.load_session_id = Some(session_id.into());
        self
    }
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// A message that violates the protocol or lacks a required field.
    Protocol(String),
    /// The agent answered a request with an RPC error.
    Rpc {
        code: i64,
        message: String,
    },
    /// The agent process has exited.
    Exited(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Protocol(m) => write!(f, "protocol: {m}"),
            Error::Rpc { code, message } => write!(f, "agent error {code}: {message}"),
            Error::Exited(detail) => {
                if detail.is_empty() {
                    write!(f, "the agent process has exited")
                } else {
                    write!(f, "the agent process has exited: {detail}")
                }
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<agent_client_protocol::Error> for Error {
    fn from(e: agent_client_protocol::Error) -> Self {
        if agent_client_protocol::is_incoming_transport_closed(&e)
            || e.message.contains("transport closed")
            || e.message.contains("never received")
        {
            Error::Exited(e.message)
        } else {
            Error::Rpc {
                code: i32::from(e.code) as i64,
                message: e.message,
            }
        }
    }
}
