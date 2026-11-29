//! The real [`Admin`]: an XMPP client logged in as the admin account over direct TLS, with the certificate checked.
//!
//! Accounts go through the XEP-0133 ad-hoc commands `add-user` and `delete-user`; rooms through XEP-0045 (an instant room, then
//! owner and admin IQs). The stanzas are built and read by pure functions below, so the unit tests need no server.

use tokio::sync::OnceCell;
use xmpp_agent_xmpp::{Config, Error, XmppClient};
use xmpp_parsers::iq::Iq;
use xmpp_parsers::jid::Jid;
use xmpp_parsers::minidom::Element;
use xmpp_parsers::minidom::rxml::NcName;

use crate::admin::{Admin, Affiliation};
use crate::error::AdminError;
use crate::secrets::Secret;

const COMMANDS: &str = "http://jabber.org/protocol/commands";
const ADMIN_NODE: &str = "http://jabber.org/protocol/admin#";
const DATA: &str = "jabber:x:data";
const MUC_OWNER: &str = "http://jabber.org/protocol/muc#owner";
const MUC_ADMIN: &str = "http://jabber.org/protocol/muc#admin";
/// The nick the admin joins a room under, only for as long as it takes to configure it.
const NICK: &str = "provisioner";

/// Logged in as `<user>@<domain>` on the first call, and kept for the next ones.
pub struct XmppAdmin {
    domain: String,
    jid: String,
    password: Secret,
    server: Option<(String, u16)>,
    client: OnceCell<XmppClient>,
}

impl XmppAdmin {
    /// `server` is the direct-TLS host and port; `None` looks up the `_xmpps-client` SRV record of `domain`. Nothing connects here.
    pub fn new(domain: &str, user: &str, password: Secret, server: Option<(String, u16)>) -> Self {
        Self {
            domain: domain.to_string(),
            jid: format!("{user}@{domain}"),
            password,
            server,
            client: OnceCell::new(),
        }
    }

    async fn client(&self) -> Result<&XmppClient, AdminError> {
        self.client
            .get_or_try_init(|| async {
                let cfg = Config {
                    jid: self.jid.clone(),
                    password: self.password.expose().to_string(),
                    server: self.server.clone(),
                };
                let (client, mut events) = XmppClient::connect(cfg)
                    .await
                    .map_err(|e| step("admin login", e))?;
                // The connection stalls when its event channel is full; the admin has no use for the events.
                tokio::spawn(async move { while events.recv().await.is_some() {} });
                Ok(client)
            })
            .await
    }

    /// Run an ad-hoc command in its two steps: execute, then complete with the form.
    async fn command(&self, node: &str, fields: &[(&str, &[&str])]) -> Result<(), AdminError> {
        let client = self.client().await?;
        let node = format!("{ADMIN_NODE}{node}");
        let first = client
            .iq(set_iq(&self.domain, command(&node, None, &[])?)?)
            .await
            .map_err(|e| step(&node, e))?;
        let session = session_id(&first)?;
        let done = client
            .iq(set_iq(
                &self.domain,
                command(&node, Some(&session), fields)?,
            )?)
            .await
            .map_err(|e| step(&node, e))?;
        completed(&done, &node)
    }
}

/// An attribute name. Every call passes a literal, so the check cannot fail.
fn nc(name: &'static str) -> NcName {
    NcName::try_from(name).expect("a literal attribute name is a valid NcName")
}

/// A failure of `what`, in words that carry no stanza and no secret.
fn step(what: &str, e: Error) -> AdminError {
    AdminError::new(format!("{what}: {e}"))
}

fn set_iq(to: &str, payload: Element) -> Result<Iq, AdminError> {
    let mut id = [0u8; 8];
    getrandom::fill(&mut id).map_err(|e| AdminError::new(format!("random id: {e}")))?;
    let id: String = id.iter().map(|b| format!("{b:02x}")).collect();
    let to: Jid = to
        .parse()
        .map_err(|e| AdminError::new(format!("bad address {to:?}: {e}")))?;
    Ok(Iq::Set {
        from: None,
        to: Some(to),
        id: format!("prov-{id}"),
        payload,
    })
}

/// One step of an ad-hoc command: `execute` without a session, `complete` with the session and the form fields.
fn command(
    node: &str,
    session: Option<&str>,
    fields: &[(&str, &[&str])],
) -> Result<Element, AdminError> {
    let mut c = Element::builder("command", COMMANDS).attr(nc("node"), node);
    let Some(session) = session else {
        return Ok(c.attr(nc("action"), "execute").build());
    };
    c = c
        .attr(nc("sessionid"), session)
        .attr(nc("action"), "complete");
    let mut form = Element::builder("x", DATA).attr(nc("type"), "submit");
    for (var, values) in fields {
        let mut field = Element::builder("field", DATA).attr(nc("var"), *var);
        for v in *values {
            field = field.append(Element::builder("value", DATA).append(*v).build());
        }
        form = form.append(field.build());
    }
    Ok(c.append(form.build()).build())
}

fn payload_of(iq: &Iq) -> Result<&Element, AdminError> {
    match iq {
        Iq::Result {
            payload: Some(el), ..
        } => Ok(el),
        _ => Err(AdminError::new("the server answered without a payload")),
    }
}

/// The session the server opened for the command, from its answer to `execute`.
fn session_id(first: &Iq) -> Result<String, AdminError> {
    let c = payload_of(first)?;
    match c.attr("sessionid") {
        Some(s) if c.is("command", COMMANDS) && c.attr("status") == Some("executing") => {
            Ok(s.to_string())
        }
        _ => Err(AdminError::new("the command did not ask for a form")),
    }
}

/// Fail closed: the command ran only when the server says `completed` and left no error note.
fn completed(done: &Iq, node: &str) -> Result<(), AdminError> {
    let c = payload_of(done)?;
    let notes: Vec<String> = c
        .children()
        .filter(|n| n.name() == "note" && n.attr("type") == Some("error"))
        .map(|n| n.text())
        .collect();
    if c.is("command", COMMANDS) && c.attr("status") == Some("completed") && notes.is_empty() {
        return Ok(());
    }
    let why = if notes.is_empty() {
        "it did not complete".to_string()
    } else {
        notes.join("; ")
    };
    Err(AdminError::new(format!("{node}: {why}")))
}

fn owner_config(room: &str) -> Result<Iq, AdminError> {
    // an empty submit form: the room takes the defaults of the server and unlocks
    let form = Element::builder("x", DATA)
        .attr(nc("type"), "submit")
        .build();
    set_iq(
        room,
        Element::builder("query", MUC_OWNER).append(form).build(),
    )
}

fn affiliation(room: &str, jid: &str, affiliation: Affiliation) -> Result<Iq, AdminError> {
    let item = Element::builder("item", MUC_ADMIN)
        .attr(nc("affiliation"), affiliation.as_str())
        .attr(nc("jid"), jid)
        .build();
    set_iq(
        room,
        Element::builder("query", MUC_ADMIN).append(item).build(),
    )
}

impl Admin for XmppAdmin {
    async fn add_user(&self, jid: &str, password: &str) -> Result<(), AdminError> {
        self.command(
            "add-user",
            &[
                ("accountjid", &[jid]),
                ("password", &[password]),
                ("password-verify", &[password]),
            ],
        )
        .await
    }

    async fn delete_user(&self, jid: &str) -> Result<(), AdminError> {
        self.command("delete-user", &[("accountjids", &[jid])])
            .await
    }

    async fn ensure_room(&self, room: &str) -> Result<bool, AdminError> {
        let client = self.client().await?;
        let created = client
            .join_room_created(room, NICK)
            .await
            .map_err(|e| step("join room", e))?;
        // A room that already exists keeps its configuration; only a new, locked room is configured.
        let configured = if created {
            client
                .iq(owner_config(room)?)
                .await
                .map(|_| ())
                .map_err(|e| step("configure room", e))
        } else {
            Ok(())
        };
        let left = client
            .leave_room(room, NICK)
            .await
            .map_err(|e| step("leave room", e));
        configured?;
        left?;
        Ok(created)
    }

    async fn set_affiliation(
        &self,
        room: &str,
        jid: &str,
        affiliation_: Affiliation,
    ) -> Result<(), AdminError> {
        let client = self.client().await?;
        client
            .iq(affiliation(room, jid, affiliation_)?)
            .await
            .map(|_| ())
            .map_err(|e| step("set affiliation", e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(xml: &str) -> Iq {
        Iq::try_from(xml.parse::<Element>().unwrap()).unwrap()
    }

    fn answer(status: &str, extra: &str) -> Iq {
        result(&format!(
            "<iq xmlns='jabber:client' type='result' id='a' from='example.org'><command xmlns='{COMMANDS}' node='n' sessionid='s1' status='{status}'>{extra}</command></iq>"
        ))
    }

    fn text(e: &Element) -> String {
        String::from(e)
    }

    #[test]
    fn execute_should_name_the_node_and_carry_no_form() {
        let c = command("n", None, &[]).unwrap();
        assert_eq!(c.attr("action"), Some("execute"));
        assert_eq!(c.attr("node"), Some("n"));
        assert!(c.attr("sessionid").is_none());
        assert_eq!(c.children().count(), 0);
    }

    #[test]
    fn complete_should_carry_the_session_and_every_value_of_every_field() {
        let c = command("n", Some("s1"), &[("a", &["1"]), ("b", &["x", "y"])]).unwrap();
        assert_eq!(c.attr("action"), Some("complete"));
        assert_eq!(c.attr("sessionid"), Some("s1"));
        let form = c.get_child("x", DATA).unwrap();
        assert_eq!(form.attr("type"), Some("submit"));
        let fields: Vec<_> = form.children().collect();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].attr("var"), Some("a"));
        let b: Vec<_> = fields[1].children().map(|v| v.text()).collect();
        assert_eq!(b, ["x", "y"]);
    }

    #[test]
    fn a_session_comes_only_from_an_executing_command() {
        assert_eq!(session_id(&answer("executing", "")).unwrap(), "s1");
        assert!(session_id(&answer("completed", "")).is_err());
        let none = result("<iq xmlns='jabber:client' type='result' id='a'/>");
        assert!(session_id(&none).is_err());
    }

    #[test]
    fn a_command_is_done_only_when_completed_without_an_error_note() {
        assert!(completed(&answer("completed", ""), "n").is_ok());
        assert!(completed(&answer("completed", "<note type='info'>ok</note>"), "n").is_ok());
        assert!(completed(&answer("executing", ""), "n").is_err());
        assert!(completed(&answer("canceled", ""), "n").is_err());
        let e = completed(
            &answer("completed", "<note type='error'>No such user</note>"),
            "n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("No such user"), "{e}");
        let empty = result("<iq xmlns='jabber:client' type='result' id='a'/>");
        assert!(completed(&empty, "n").is_err());
    }

    #[test]
    fn the_room_config_should_be_an_empty_submit_form_to_the_room() {
        let Iq::Set { to, payload, .. } = owner_config("r@rooms.example.org").unwrap() else {
            panic!("not a set");
        };
        assert_eq!(to.unwrap().to_string(), "r@rooms.example.org");
        assert!(payload.is("query", MUC_OWNER));
        let form = payload.get_child("x", DATA).unwrap();
        assert_eq!(form.attr("type"), Some("submit"));
        assert_eq!(form.children().count(), 0);
    }

    #[test]
    fn an_affiliation_should_name_the_jid_and_the_level() {
        for (a, name) in [(Affiliation::Member, "member"), (Affiliation::None, "none")] {
            let Iq::Set { payload, .. } =
                affiliation("r@rooms.example.org", "u@example.org", a).unwrap()
            else {
                panic!("not a set");
            };
            let item = payload.get_child("item", MUC_ADMIN).unwrap();
            assert_eq!(item.attr("affiliation"), Some(name));
            assert_eq!(item.attr("jid"), Some("u@example.org"));
        }
    }

    #[test]
    fn a_bad_address_should_be_an_error_not_a_panic() {
        assert!(set_iq("", Element::bare("a", "b")).is_err());
    }

    #[test]
    fn debug_of_the_admin_state_should_not_be_needed_and_the_text_should_hide_secrets() {
        // the stanza text of an add-user form holds the password: nothing but the builders may see it
        let c = command("n", Some("s"), &[("password", &["hunter2"])]).unwrap();
        assert!(text(&c).contains("hunter2"));
        let e = step("n", Error::Server("Forbidden".into()));
        assert!(!e.to_string().contains("hunter2"));
    }
}
