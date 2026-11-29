//! Plain text for the read-only tools. Pure: the MCP layer only passes arguments in and text out.

use crate::model::{Directory, Kind};

/// `room`, `account` or `occupant`.
pub fn parse_kind(_text: &str) -> Option<Kind> {
    None
}

/// One line per entry, or `no entries`.
pub fn render_list(_directory: &Directory, _kind: Option<Kind>) -> String {
    String::new()
}

/// The entries for one JID, or a line saying there is none.
pub fn render_whois(_directory: &Directory, _jid: &str) -> String {
    String::new()
}

/// The built-in guide, then the pointer from the document when there is one.
pub fn guide(_pointer: Option<&str>) -> String {
    String::new()
}

#[cfg(test)]
mod tests;
