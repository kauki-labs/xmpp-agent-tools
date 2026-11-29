//! The real [`Affiliations`]: asks Prosody for the owners and admins of a room (XEP-0045 `muc#admin` get) over an XMPP admin login.

use xmpp_parsers::iq::Iq;
use xmpp_parsers::jid::{BareJid, Jid};
use xmpp_parsers::minidom::Element;
use xmpp_parsers::minidom::rxml::NcName;

use crate::service::{Affiliations, BackendError, BackendErrorKind, BoxFuture, RoomAffiliation};

const MUC_ADMIN: &str = "http://jabber.org/protocol/muc#admin";

fn other() -> BackendError {
    BackendError::new(BackendErrorKind::Other)
}

/// The question "who holds `affiliation` in `room`": a `muc#admin` get with one `item`.
fn list_request(room: &str, affiliation: &str) -> Result<Iq, BackendError> {
    let to: BareJid = room.parse().map_err(|_| other())?;
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).map_err(|_| other())?;
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let item = Element::builder("item", MUC_ADMIN)
        .attr(
            NcName::try_from("affiliation").map_err(|_| other())?,
            affiliation,
        )
        .build();
    Ok(Iq::Get {
        from: None,
        to: Some(Jid::from(to)),
        id: format!("rights-{id}"),
        payload: Element::builder("query", MUC_ADMIN).append(item).build(),
    })
}

/// The bare form compared: lowercase, no resource.
fn bare_lower(jid: &str) -> String {
    jid.split('/').next().unwrap_or("").to_lowercase()
}

/// Whether the answer lists `jid`. Anything but a result with a `muc#admin` query is an error: the lookup fails closed.
fn lists(answer: &Iq, jid: &str) -> Result<bool, BackendError> {
    let Iq::Result {
        payload: Some(query),
        ..
    } = answer
    else {
        return Err(other());
    };
    if !query.is("query", MUC_ADMIN) {
        return Err(other());
    }
    let wanted = bare_lower(jid);
    Ok(query
        .children()
        .filter(|item| item.is("item", MUC_ADMIN))
        .filter_map(|item| item.attr("jid"))
        .any(|listed| bare_lower(listed) == wanted))
}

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
        room: &'a str,
        jid: &'a str,
    ) -> BoxFuture<'a, Result<RoomAffiliation, BackendError>> {
        Box::pin(async move {
            for (name, found) in [
                ("owner", RoomAffiliation::Owner),
                ("admin", RoomAffiliation::Admin),
            ] {
                let answer = self.client.ask(list_request(room, name)?).await?;
                if lists(&answer, jid)? {
                    return Ok(found);
                }
            }
            Ok(RoomAffiliation::None)
        })
    }
}

#[cfg(test)]
mod tests;
