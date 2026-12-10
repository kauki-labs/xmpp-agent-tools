//! Transport abstractions for ACP: stdio subprocess or generic stream (UDS, vsock, duplex).

use futures::io::{AsyncRead, AsyncWrite};
use std::path::PathBuf;

use crate::protocol::McpServer;

/// Transport options for establishing an ACP connection.
pub enum AcpTransport {
    /// Spawn the agent in its own process group with piped stdio.
    Stdio(SpawnConfig),
    /// Direct stream transport (e.g. Unix domain socket, vsock, or in-memory duplex).
    Stream {
        read: Box<dyn AsyncRead + Unpin + Send>,
        write: Box<dyn AsyncWrite + Unpin + Send>,
    },
}

impl AcpTransport {
    /// Create a stdio transport with the given spawn configuration.
    pub fn stdio(config: SpawnConfig) -> Self {
        Self::Stdio(config)
    }

    /// Create a stream transport from futures AsyncRead + AsyncWrite implementations.
    pub fn stream<R, W>(read: R, write: W) -> Self
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::Stream {
            read: Box::new(read),
            write: Box::new(write),
        }
    }

    /// Create a stream transport from Tokio AsyncRead + AsyncWrite implementations.
    pub fn from_tokio<R, W>(read: R, write: W) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};
        Self::Stream {
            read: Box::new(read.compat()),
            write: Box::new(write.compat_write()),
        }
    }
}

/// How to spawn the agent subprocess for stdio transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnConfig {
    pub command: String,
    pub args: Vec<String>,
    /// Added to the inherited environment.
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// The MCP servers the agent starts for the session.
    pub mcp_servers: Vec<McpServer>,
}
