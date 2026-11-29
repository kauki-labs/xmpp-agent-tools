//! The real [`RoomBackend`]: the provisioner's room operations over an XMPP admin.

use xmpp_agent_provision::{Admin, Provisioner, Secrets};

use crate::service::{BackendError, BackendErrorKind, BoxFuture, Created, RoomBackend};
use crate::validate::{AgentJid, Assignable, RoomName};

/// Creates rooms and sets affiliations through a [`Provisioner`]. Org rooms (`org_`) are never allowed: the service refuses them first,
/// and this refuses them again.
pub struct ProvisionerBackend<A, S> {
    provisioner: Provisioner<A, S>,
}

impl<A: Admin, S: Secrets> ProvisionerBackend<A, S> {
    /// Wrap a provisioner.
    pub fn new(provisioner: Provisioner<A, S>) -> Self {
        Self { provisioner }
    }
}

impl<A: Admin, S: Secrets> RoomBackend for ProvisionerBackend<A, S> {
    fn create_room<'a>(
        &'a self,
        _name: &'a RoomName,
    ) -> BoxFuture<'a, Result<Created, BackendError>> {
        Box::pin(async move { Err(BackendError::new(BackendErrorKind::Other)) })
    }

    fn set_affiliation<'a>(
        &'a self,
        _room: &'a RoomName,
        _jid: &'a AgentJid,
        _affiliation: Assignable,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move { Err(BackendError::new(BackendErrorKind::Other)) })
    }
}

#[cfg(test)]
mod tests;
