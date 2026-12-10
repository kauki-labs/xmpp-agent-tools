//! Agent Client Protocol (ACP) adapter: spawn an agent, speak JSON-RPC over its stdio, and turn what it sends into [`AgentEvent`]s.
//!
//! [`protocol`] is pure (decode and build messages, no I/O); [`session`] owns the process.

pub mod bounded;
pub mod protocol;
pub mod session;
pub mod transport;

pub use protocol::{
    AgentEvent, AgentInfo, Error, McpServer, PermOption, PromptBlock, PromptInput, SessionOptions,
};
pub use session::AcpSession;
pub use transport::{AcpTransport, SpawnConfig};
