//! The real [`RoomBackend`]: the provisioner's room operations over an XMPP admin.

use xmpp_agent_provision::{Admin, Affiliation, ProvisionError, Provisioner, Secrets};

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

/// A kind for the audit log. The provisioner's own text can hold a server note, so it is dropped here.
fn kind(error: &ProvisionError) -> BackendErrorKind {
    match error {
        ProvisionError::Invalid(_) => BackendErrorKind::Refused,
        ProvisionError::Admin(_) | ProvisionError::Incomplete { .. } => BackendErrorKind::Other,
    }
}

impl<A: Admin, S: Secrets> RoomBackend for ProvisionerBackend<A, S> {
    fn create_room<'a>(
        &'a self,
        name: &'a RoomName,
    ) -> BoxFuture<'a, Result<Created, BackendError>> {
        Box::pin(async move {
            let made = self
                .provisioner
                .room_create(name.as_str(), false)
                .await
                .map_err(|e| BackendError::new(kind(&e)))?;
            Ok(Created {
                room: made.room,
                created: made.created,
            })
        })
    }

    fn set_affiliation<'a>(
        &'a self,
        room: &'a RoomName,
        jid: &'a AgentJid,
        affiliation: Assignable,
    ) -> BoxFuture<'a, Result<(), BackendError>> {
        Box::pin(async move {
            let affiliation = match affiliation {
                Assignable::Member => Affiliation::Member,
                Assignable::None => Affiliation::None,
            };
            self.provisioner
                .room_assign(room.as_str(), jid.as_str(), affiliation, false)
                .await
                .map_err(|e| BackendError::new(kind(&e)))
        })
    }
}

#[cfg(test)]
mod tests;
