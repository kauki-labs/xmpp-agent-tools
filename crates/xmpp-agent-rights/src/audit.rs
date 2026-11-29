//! The audit log as lines on standard error: one line per entry, never a token, a password or raw input.

use crate::service::{AuditEntry, AuditLog};

/// One line for `entry`: `caller=<jid|-> op=<operation> target=<text|-> status=<code|attempt> detail=<text|->`.
pub fn audit_line(entry: &AuditEntry) -> String {
    let status = entry
        .status
        .map_or_else(|| "attempt".to_owned(), |code| code.to_string());
    format!(
        "caller={} op={} target={} status={status} detail={}",
        field(entry.caller.as_deref()),
        entry.operation,
        field(entry.target.as_deref()),
        field(entry.detail),
    )
}

/// A field on one line: control characters become `?`, and text with a space or a quote is quoted.
fn field(text: Option<&str>) -> String {
    let Some(text) = text else {
        return "-".to_owned();
    };
    let clean: String = text
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    if clean.is_empty() {
        "-".to_owned()
    } else if clean.contains([' ', '"']) {
        format!("\"{}\"", clean.replace('"', "'"))
    } else {
        clean
    }
}

/// Writes every entry to standard error.
#[derive(Debug, Default)]
pub struct StderrAudit;

impl AuditLog for StderrAudit {
    fn record(&self, entry: &AuditEntry) {
        eprintln!("{}", audit_line(entry));
    }
}

#[cfg(test)]
mod tests;
