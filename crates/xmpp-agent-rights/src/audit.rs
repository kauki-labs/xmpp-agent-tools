//! The audit log as lines on standard error: one line per entry, never a token, a password or raw input.

use crate::service::{AuditEntry, AuditLog};

/// One line for `entry`: `caller=<jid|-> op=<operation> target=<text|-> status=<code|attempt> detail=<text|->`.
pub fn audit_line(_entry: &AuditEntry) -> String {
    String::new()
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
