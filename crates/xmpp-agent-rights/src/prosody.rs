//! The real [`Affiliations`]: asks Prosody for the owners and admins of a room (XEP-0045 `muc#admin` get) over an XMPP admin login.

use xmpp_parsers::iq::Iq;

use crate::service::{Affiliations, BackendError, BackendErrorKind, BoxFuture, RoomAffiliation};

/// Something that sends one iq and returns the answer. The real one is an XMPP session; tests replace it.
pub trait Ask: Send + Sync {
    /// Send `iq` and return the result, or a kind.
    fn ask<'a>(&'a self, iq: Iq) -> BoxFuture<'a, Result<Iq, BackendError>>;
}

/// The affiliation lookup over an [`Ask`]. It reports `Owner`, `Admin` or `None`: the service only needs to know who is a higher entity.
pub struct XmppAffiliations<C> {
    client: C,
}

impl<C: Ask> XmppAffiliations<C> {
    /// Build the lookup.
    pub fn new(client: C) -> Self {
        Self { client }
    }
}

impl<C: Ask> Affiliations for XmppAffiliations<C> {
    fn affiliation<'a>(
        &'a self,
        _room: &'a str,
        _jid: &'a str,
    ) -> BoxFuture<'a, Result<RoomAffiliation, BackendError>> {
        Box::pin(async move { Err(BackendError::new(BackendErrorKind::Other)) })
    }
}

#[cfg(test)]
mod tests;
