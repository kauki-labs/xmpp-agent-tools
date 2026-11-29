use std::sync::Mutex;

use xmpp_parsers::minidom::Element;

use super::*;

const ROOM: &str = "org_control@rooms.chat.example.org";
const NS: &str = "http://jabber.org/protocol/muc#admin";

/// Answers each question from a table keyed by the requested affiliation, and records the questions.
struct Table {
    owners: Vec<&'static str>,
    admins: Vec<&'static str>,
    fail: Option<BackendErrorKind>,
    asked: Mutex<Vec<Iq>>,
}

impl Table {
    fn new(owners: &[&'static str], admins: &[&'static str]) -> Self {
        Self {
            owners: owners.to_vec(),
            admins: admins.to_vec(),
            fail: None,
            asked: Mutex::new(Vec::new()),
        }
    }
}

fn answer(id: &str, jids: &[&str]) -> Iq {
    let mut query = Element::builder("query", NS);
    for jid in jids {
        query = query.append(
            Element::builder("item", NS)
                .attr(
                    xmpp_parsers::minidom::rxml::NcName::try_from("jid").unwrap(),
                    *jid,
                )
                .build(),
        );
    }
    Iq::Result {
        from: None,
        to: None,
        id: id.to_owned(),
        payload: Some(query.build()),
    }
}

impl Ask for Table {
    fn ask<'a>(&'a self, iq: Iq) -> BoxFuture<'a, Result<Iq, BackendError>> {
        Box::pin(async move {
            if let Some(kind) = self.fail {
                return Err(BackendError::new(kind));
            }
            let Iq::Get { id, payload, .. } = &iq else {
                panic!("not a get: {iq:?}");
            };
            let wanted = payload
                .get_child("item", NS)
                .and_then(|item| item.attr("affiliation"))
                .map(str::to_owned);
            let reply = match wanted.as_deref() {
                Some("owner") => answer(id, &self.owners),
                Some("admin") => answer(id, &self.admins),
                other => panic!("asked for {other:?}"),
            };
            self.asked.lock().unwrap().push(iq);
            Ok(reply)
        })
    }
}

async fn lookup(table: Table, jid: &str) -> Result<RoomAffiliation, BackendError> {
    XmppAffiliations::new(table).affiliation(ROOM, jid).await
}

#[tokio::test]
async fn affiliation_should_be_owner_when_the_jid_is_in_the_owner_list() {
    let table = Table::new(&["boss@chat.example.org"], &[]);
    assert_eq!(
        lookup(table, "boss@chat.example.org").await,
        Ok(RoomAffiliation::Owner)
    );
}

#[tokio::test]
async fn affiliation_should_be_admin_when_the_jid_is_in_the_admin_list_only() {
    let table = Table::new(&["boss@chat.example.org"], &["ops@chat.example.org"]);
    assert_eq!(
        lookup(table, "ops@chat.example.org").await,
        Ok(RoomAffiliation::Admin)
    );
}

#[tokio::test]
async fn affiliation_should_be_none_when_the_jid_is_in_neither_list() {
    let table = Table::new(&["boss@chat.example.org"], &["ops@chat.example.org"]);
    assert_eq!(
        lookup(table, "bot-a1@chat.example.org").await,
        Ok(RoomAffiliation::None)
    );
}

#[tokio::test]
async fn affiliation_should_match_the_bare_jid_without_case_or_resource() {
    let table = Table::new(&["boss@chat.example.org"], &[]);
    assert_eq!(
        lookup(table, "Boss@Chat.Example.org/phone").await,
        Ok(RoomAffiliation::Owner)
    );
}

#[tokio::test]
async fn affiliation_should_not_match_a_jid_that_only_shares_a_prefix() {
    let table = Table::new(&["boss@chat.example.org"], &["ops@chat.example.org"]);
    assert_eq!(
        lookup(table, "boss@chat.example.org.evil.example").await,
        Ok(RoomAffiliation::None)
    );
}

#[tokio::test]
async fn affiliation_should_ask_the_room_with_a_muc_admin_get_for_each_list() {
    let table = Table::new(&[], &[]);
    let lookup = XmppAffiliations::new(table);
    lookup
        .affiliation(ROOM, "x@chat.example.org")
        .await
        .unwrap();
    let asked = lookup.client.asked.lock().unwrap();
    assert_eq!(asked.len(), 2);
    for iq in asked.iter() {
        let Iq::Get { to, payload, .. } = iq else {
            panic!("not a get: {iq:?}");
        };
        assert_eq!(to.as_ref().map(ToString::to_string).as_deref(), Some(ROOM));
        assert!(payload.is("query", NS));
    }
}

#[tokio::test]
async fn affiliation_should_fail_with_the_kind_of_the_failure() {
    let mut table = Table::new(&[], &[]);
    table.fail = Some(BackendErrorKind::Timeout);
    assert_eq!(
        lookup(table, "x@chat.example.org").await,
        Err(BackendError::new(BackendErrorKind::Timeout))
    );
}

#[tokio::test]
async fn affiliation_should_fail_closed_when_the_answer_is_not_a_result() {
    struct Wrong;
    impl Ask for Wrong {
        fn ask<'a>(&'a self, _iq: Iq) -> BoxFuture<'a, Result<Iq, BackendError>> {
            Box::pin(async {
                Ok(Iq::Result {
                    from: None,
                    to: None,
                    id: "x".to_owned(),
                    payload: None,
                })
            })
        }
    }
    let result = XmppAffiliations::new(Wrong)
        .affiliation(ROOM, "boss@chat.example.org")
        .await;
    assert!(result.is_err(), "{result:?}");
}
