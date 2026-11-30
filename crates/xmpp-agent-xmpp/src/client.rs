//! The networked client: one background task owns the stream; [`XmppClient`] talks to it over a channel.
//!
//! Every IQ is tracked here, not by `tokio-xmpp`, so that the `<fin/>` of an archive query is handled in stream order, after
//! the result messages that precede it.

use std::collections::HashMap;
use std::net::IpAddr;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use futures::StreamExt;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_xmpp::connect::{DirectTlsServerConnector, DnsConfig};
use tokio_xmpp::stanzastream::{
    Event as StreamItem, StanzaStage, StanzaState, StanzaStream, StreamEvent,
};
use tokio_xmpp::xmlstream::Timeouts;
use tokio_xmpp::{Stanza, rustls};
use xmpp_parsers::http_upload::SlotResult;
use xmpp_parsers::iq::Iq;
use xmpp_parsers::jid::Jid;
use xmpp_parsers::message::Message;

use crate::login;
use crate::proxy::ProxyServerConnector;
use crate::stanza::{self, Parser};
use crate::{Archived, Error, Event};

/// The longest a request waits for its answer.
const TIMEOUT: Duration = Duration::from_secs(20);
/// The longest a first connection, with its login, may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// How to connect. `server` is host and port of a direct-TLS endpoint; `None` looks up the `_xmpps-client` SRV record of the JID's
/// domain.
#[derive(Clone)]
pub struct Config {
    pub jid: String,
    pub password: String,
    pub server: Option<(String, u16)>,
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("jid", &self.jid)
            .field("password", &"[redacted]")
            .field("server", &self.server)
            .finish()
    }
}

/// A random id. An iq answer and an archive result are matched by id, so a guessable one could be answered by anyone.
fn next_id() -> Result<String, Error> {
    let r = getrandom::u64()
        .map_err(|e| Error::Io(std::io::Error::other(format!("random id: {e}"))))?;
    Ok(format!("xat-{r:016x}"))
}

/// Refuse an upload slot URL that is not HTTPS (XEP-0363 requires it), except on a loopback host.
fn check_slot_url(url: &str) -> Result<(), Error> {
    let refused = || Error::Server(format!("refused upload URL {url:?}: not https"));
    let parsed = reqwest::Url::parse(url).map_err(|_| refused())?;
    let loopback = match parsed.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    };
    match parsed.scheme() {
        "https" => Ok(()),
        "http" if loopback => Ok(()),
        _ => Err(refused()),
    }
}

type Reply<T> = oneshot::Sender<Result<T, Error>>;

enum Pending {
    Iq(Reply<Iq>),
    History {
        queryid: String,
        scope: String,
        items: Vec<Archived>,
        reply: Reply<Vec<Archived>>,
    },
}

impl Pending {
    /// The caller stopped waiting (it timed out): the answer has nobody to go to.
    fn abandoned(&self) -> bool {
        match self {
            Pending::Iq(reply) => reply.is_closed(),
            Pending::History { reply, .. } => reply.is_closed(),
        }
    }
}

enum Cmd {
    Send(Stanza, Reply<()>),
    /// `scope` is the bare JID the result messages must come from; `None` means our own account.
    Iq(Iq, Pending, Option<String>),
    /// The reply carries whether the join created the room.
    Join(String, String, Reply<bool>),
    Leave(String, String, Reply<()>),
    Disconnect(oneshot::Sender<()>),
}

/// A connected client. Clones share one connection.
#[derive(Clone)]
pub struct XmppClient {
    tx: mpsc::Sender<Cmd>,
}

impl XmppClient {
    /// [`XmppClient::connect`] through an HTTP CONNECT proxy, named `HOST:PORT` or `http://HOST:PORT`. A proxy needs an explicit
    /// `cfg.server`: the proxy resolves the name, and no SRV lookup runs here. A bad proxy, a missing server or a server name that
    /// is not a plain host is refused before any connection; a proxy that answers the CONNECT with anything but 200 ends the
    /// login with [`Error::Server`].
    pub async fn connect_via(
        cfg: Config,
        proxy: &str,
    ) -> Result<(XmppClient, mpsc::Receiver<Event>), Error> {
        let proxy = crate::proxy::parse_proxy(proxy).map_err(Error::InvalidArgument)?;
        let Some((host, _)) = &cfg.server else {
            return Err(Error::InvalidArgument(
                "a proxy needs an explicit server host and port: no SRV lookup runs through it"
                    .into(),
            ));
        };
        crate::proxy::check_target(host).map_err(Error::InvalidArgument)?;
        Self::start(cfg, Some(proxy)).await
    }

    /// Connect, log in and bind. The receiver must be read: a full channel stalls the connection.
    pub async fn connect(cfg: Config) -> Result<(XmppClient, mpsc::Receiver<Event>), Error> {
        Self::start(cfg, None).await
    }

    async fn start(
        cfg: Config,
        proxy: Option<(String, u16)>,
    ) -> Result<(XmppClient, mpsc::Receiver<Event>), Error> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let jid: Jid = cfg
            .jid
            .parse()
            .map_err(|e| Error::InvalidArgument(format!("jid {:?}: {e}", cfg.jid)))?;
        let dns = match &cfg.server {
            Some((host, port)) => DnsConfig::NoSrv {
                host: host.clone(),
                port: *port,
                resolver: None,
            },
            None => DnsConfig::srv_xmpps(jid.domain().as_ref()),
        };
        let unconfirmed = login::Unconfirmed::default();
        let (fatal_tx, fatal) = mpsc::unbounded_channel();
        let connector = match (proxy, cfg.server) {
            (Some(proxy), Some(target)) => login::connector(
                ProxyServerConnector { proxy, target },
                jid,
                cfg.password,
                Timeouts::default(),
                unconfirmed.clone(),
                fatal_tx,
            ),
            _ => login::connector(
                DirectTlsServerConnector::from(dns),
                jid,
                cfg.password,
                Timeouts::default(),
                unconfirmed.clone(),
                fatal_tx,
            ),
        };
        let stream = StanzaStream::new(connector, 32);
        let (events, events_rx) = mpsc::channel(256);
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (ready_tx, ready_rx) = oneshot::channel();
        let actor = Actor {
            stream,
            events,
            parser: Parser::new(),
            pending: HashMap::new(),
            joins: HashMap::new(),
            rooms: HashMap::new(),
            own_bare: String::new(),
            ready: Some(ready_tx),
            unconfirmed,
        };
        tokio::spawn(actor.run(cmd_rx, fatal));
        // A refused login is reported at once; an unreachable server or an untrusted certificate retries, and the timeout reports it.
        match timeout(CONNECT_TIMEOUT, ready_rx).await {
            Ok(Ok(Ok(()))) => Ok((XmppClient { tx: cmd_tx }, events_rx)),
            Ok(Ok(Err(e))) => Err(e),
            Ok(Err(_)) => Err(Error::Disconnected),
            Err(_) => Err(Error::Timeout(
                "connect (an untrusted certificate or an unreachable server)",
            )),
        }
    }

    async fn ask<T>(
        &self,
        step: &'static str,
        make: impl FnOnce(Reply<T>) -> Cmd,
    ) -> Result<T, Error> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(make(tx))
            .await
            .map_err(|_| Error::Disconnected)?;
        match timeout(TIMEOUT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(Error::Disconnected),
            Err(_) => Err(Error::Timeout(step)),
        }
    }

    async fn send_message(&self, m: Message) -> Result<(), Error> {
        self.ask("send", |r| Cmd::Send(Stanza::Message(m), r)).await
    }

    /// Send a one-to-one message and return its id.
    pub async fn send_chat(&self, to: &str, body: &str) -> Result<String, Error> {
        let id = next_id()?;
        self.send_message(stanza::chat(to, &id, body)?).await?;
        Ok(id)
    }

    pub async fn send_groupchat(&self, room: &str, body: &str) -> Result<String, Error> {
        let id = next_id()?;
        self.send_message(stanza::groupchat(room, &id, body)?)
            .await?;
        Ok(id)
    }

    /// Replace the message `replaces_id` and return the id of the correction.
    pub async fn correct(
        &self,
        to: &str,
        groupchat: bool,
        replaces_id: &str,
        new_body: &str,
    ) -> Result<String, Error> {
        let id = next_id()?;
        self.send_message(stanza::correction(
            to,
            groupchat,
            &id,
            replaces_id,
            new_body,
        )?)
        .await?;
        Ok(id)
    }

    pub async fn react(
        &self,
        to: &str,
        groupchat: bool,
        target_id: &str,
        emojis: &[&str],
    ) -> Result<(), Error> {
        self.send_message(stanza::reaction(
            to,
            groupchat,
            &next_id()?,
            target_id,
            emojis,
        )?)
        .await
    }

    /// `active`, `composing`, `paused`, `inactive` or `gone`, to a one-to-one peer.
    pub async fn chat_state(&self, to: &str, state: &str) -> Result<(), Error> {
        self.send_message(stanza::chat_state(to, &next_id()?, state)?)
            .await
    }

    /// Join an existing room and wait for the room to confirm. The room must already exist and be unlocked: this does not
    /// accept a default configuration. The client joins it again after a reconnect.
    pub async fn join_room(&self, room: &str, nick: &str) -> Result<(), Error> {
        self.join_room_created(room, nick).await.map(|_| ())
    }

    /// Join like [`join_room`](Self::join_room) and report whether this join created the room (status 201). A new room is
    /// locked until its owner configures it; the joiner is that owner.
    pub async fn join_room_created(&self, room: &str, nick: &str) -> Result<bool, Error> {
        stanza::join(room, nick)?; // validate before anything is recorded
        let room = stanza::bare(room)?;
        self.ask("join room", |r| Cmd::Join(room, nick.to_string(), r))
            .await
    }

    /// Leave a room and do not join it again after a reconnect.
    pub async fn leave_room(&self, room: &str, nick: &str) -> Result<(), Error> {
        stanza::leave(room, nick)?;
        let room = stanza::bare(room)?;
        self.ask("leave room", |r| Cmd::Leave(room, nick.to_string(), r))
            .await
    }

    /// The bare JIDs on our roster (RFC 6121), casefolded.
    pub async fn roster(&self) -> Result<Vec<String>, Error> {
        let reply = self.iq(stanza::roster_get(&next_id()?)).await?;
        stanza::parse_roster(&reply)
    }

    /// Send an iq of type get or set and return the result. An error answer is [`Error::Server`]. Only the entity the iq was
    /// addressed to (its `to`, or our own account without one) may answer.
    pub async fn iq(&self, iq: Iq) -> Result<Iq, Error> {
        self.ask("iq", |r| Cmd::Iq(iq, Pending::Iq(r), None)).await
    }

    /// Upload a file through the XEP-0363 service `upload_host` and return the URL to fetch it from.
    pub async fn upload_file(
        &self,
        upload_host: &str,
        path: &Path,
        content_type: &str,
    ) -> Result<String, Error> {
        let bytes = tokio::fs::read(path).await?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::InvalidArgument("the path has no file name".into()))?;
        let iq = stanza::slot_request(
            upload_host,
            &next_id()?,
            name,
            bytes.len() as u64,
            content_type,
        )?;
        let reply = self
            .ask("upload slot", |r| Cmd::Iq(iq, Pending::Iq(r), None))
            .await?;
        let slot = match reply {
            Iq::Result {
                payload: Some(el), ..
            } => SlotResult::try_from(el)
                .map_err(|e| Error::Server(format!("bad upload slot: {e}")))?,
            _ => return Err(Error::Server("empty upload slot".into())),
        };
        check_slot_url(&slot.put.url)?;
        check_slot_url(&slot.get.url)?;
        let http = reqwest::Client::builder()
            .timeout(UPLOAD_TIMEOUT)
            .build()
            .map_err(|e| Error::Http(e.to_string()))?;
        let mut put = http
            .put(&slot.put.url)
            .header("content-type", content_type)
            .body(bytes);
        for h in &slot.put.headers {
            put = put.header(h.name.as_str(), h.value.clone());
        }
        let status = put
            .send()
            .await
            .map_err(|e| Error::Http(e.to_string()))?
            .status();
        if !status.is_success() {
            return Err(Error::Http(format!("the upload was refused: {status}")));
        }
        Ok(slot.get.url)
    }

    /// The newest `limit` archived messages before the archive id `before` (the newest overall when `None`), oldest first.
    /// `with` is a peer's bare JID, or the room's when `room` is set. Page backwards by passing the first entry's id as `before`.
    pub async fn history(
        &self,
        with: Option<&str>,
        room: bool,
        limit: usize,
        before: Option<&str>,
    ) -> Result<Vec<Archived>, Error> {
        if limit == 0 {
            return Err(Error::InvalidArgument("limit must be at least 1".into()));
        }
        let (id, queryid) = (next_id()?, next_id()?);
        let iq = stanza::history_query(&id, &queryid, with, room, limit, before)?;
        let scope = match (room, with) {
            (true, Some(room)) => Some(stanza::bare(room)?),
            _ => None,
        };
        let step = "history";
        let (tx, rx) = oneshot::channel();
        let pending = Pending::History {
            queryid,
            scope: String::new(),
            items: Vec::new(),
            reply: tx,
        };
        self.tx
            .send(Cmd::Iq(iq, pending, scope))
            .await
            .map_err(|_| Error::Disconnected)?;
        match timeout(TIMEOUT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(Error::Disconnected),
            Err(_) => Err(Error::Timeout(step)),
        }
    }

    /// Close the session. [`Event::Disconnected`] follows.
    pub async fn disconnect(&self) {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(Cmd::Disconnect(tx)).await.is_ok() {
            let _ = timeout(TIMEOUT, rx).await;
        }
    }
}

struct Actor {
    stream: StanzaStream,
    events: mpsc::Sender<Event>,
    parser: Parser,
    /// Requests waiting for an answer, by iq id, with the `to` the answer must come from.
    pending: HashMap<String, (Option<Jid>, Pending)>,
    /// Joins waiting for the room's answer, keyed by room and nick.
    joins: HashMap<(String, String), Reply<bool>>,
    /// Rooms to join again after a reconnect: room to nick.
    rooms: HashMap<String, String>,
    own_bare: String,
    /// Answered by the first session; `None` afterwards, which is how a later session is told from the first.
    ready: Option<Reply<()>>,
    /// Shared with the connector: cleared once a session is up.
    unconfirmed: login::Unconfirmed,
}

impl Actor {
    async fn run(
        mut self,
        mut cmds: mpsc::Receiver<Cmd>,
        mut fatal: mpsc::UnboundedReceiver<Error>,
    ) {
        let mut done = None;
        // reported once as `Disconnected`, and only after a first session: before one, `connect` reports the failure
        let mut reason = Some(String::from("closed"));
        loop {
            tokio::select! {
                cmd = cmds.recv() => match cmd {
                    None => break,
                    Some(Cmd::Disconnect(d)) => { done = Some(d); break }
                    Some(cmd) => self.command(cmd).await,
                },
                Some(err) = fatal.recv() => {
                    match self.ready.take() {
                        Some(ready) => { let _ = ready.send(Err(err)); reason = None; }
                        None => reason = Some(err.to_string()),
                    }
                    break;
                }
                item = self.stream.next() => match item {
                    None => break,
                    Some(item) => self.item(item).await,
                },
            }
        }
        let _ = timeout(Duration::from_secs(3), self.stream.close()).await;
        if self.ready.is_none()
            && let Some(reason) = reason
        {
            let _ = self.events.send(Event::Disconnected(reason)).await;
        }
        if let Some(d) = done {
            let _ = d.send(());
        }
    }

    /// Queue a stanza; the token resolves when it was written or the stream gave up on it.
    async fn queue(&self, stanza: Stanza) -> tokio_xmpp::stanzastream::StanzaToken {
        self.stream.send(Box::new(stanza)).await
    }

    async fn command(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Send(stanza, reply) => {
                let mut token = self.queue(stanza).await;
                tokio::spawn(async move {
                    let r = match timeout(TIMEOUT, token.wait_for(StanzaStage::Sent)).await {
                        Ok(Some(StanzaState::Sent { .. } | StanzaState::Acked { .. })) => Ok(()),
                        Ok(_) => Err(Error::Disconnected),
                        Err(_) => Err(Error::Timeout("send")),
                    };
                    let _ = reply.send(r);
                });
            }
            Cmd::Iq(iq, mut pending, scope) => {
                self.pending.retain(|_, (_, p)| !p.abandoned());
                if let Pending::History { scope: s, .. } = &mut pending {
                    *s = scope.unwrap_or_else(|| self.own_bare.clone());
                }
                self.pending
                    .insert(iq.id().to_string(), (iq.to().cloned(), pending));
                self.queue(Stanza::Iq(iq)).await;
            }
            Cmd::Join(room, nick, reply) => {
                let Ok(presence) = stanza::join(&room, &nick) else {
                    return;
                };
                self.joins.retain(|_, reply| !reply.is_closed());
                self.parser.set_nick(&room, &nick);
                self.rooms.insert(room.clone(), nick.clone());
                self.joins.insert((room, nick), reply);
                self.queue(Stanza::Presence(presence)).await;
            }
            Cmd::Leave(room, nick, reply) => {
                self.rooms.remove(&room);
                self.joins.retain(|(r, _), _| *r != room);
                self.parser.forget(&room);
                let r = match stanza::leave(&room, &nick) {
                    Ok(p) => {
                        self.queue(Stanza::Presence(p)).await;
                        Ok(())
                    }
                    Err(e) => Err(e),
                };
                let _ = reply.send(r);
            }
            Cmd::Disconnect(_) => {}
        }
    }

    async fn emit(&self, ev: Event) {
        let _ = self.events.send(ev).await;
    }

    async fn item(&mut self, item: StreamItem) {
        match item {
            StreamItem::Stream(StreamEvent::Reset { bound_jid, .. }) => {
                self.own_bare = bound_jid.to_bare().to_string();
                // a new session: the rooms are joined anew and their occupants announced again
                self.parser.clear_occupants();
                // Requests of the old session will never be answered; dropping them reports `Disconnected` to their callers.
                self.pending.clear();
                self.queue(Stanza::Presence(stanza::initial_presence()))
                    .await;
                for (room, nick) in self.rooms.clone() {
                    if let Ok(p) = stanza::join(&room, &nick) {
                        self.queue(Stanza::Presence(p)).await;
                    }
                }
                self.unconfirmed.store(false, Ordering::SeqCst);
                match self.ready.take() {
                    Some(ready) => {
                        let _ = ready.send(Ok(()));
                    }
                    None => self.emit(Event::Reconnected { resumed: false }).await,
                }
            }
            StreamItem::Stream(StreamEvent::Suspended) => {
                if self.ready.is_none() {
                    self.emit(Event::Reconnecting).await;
                }
            }
            StreamItem::Stream(StreamEvent::Resumed) => {
                self.unconfirmed.store(false, Ordering::SeqCst);
                self.emit(Event::Reconnected { resumed: true }).await
            }
            StreamItem::Stanza(Stanza::Iq(iq)) => self.iq(iq).await,
            StreamItem::Stanza(Stanza::Message(m)) => {
                if let Some((queryid, entry)) = stanza::mam_result(&m) {
                    self.archive_result(&m, &queryid, entry);
                    return;
                }
                for ev in self.parser.handle(&Stanza::Message(m)) {
                    self.emit(ev).await;
                }
            }
            StreamItem::Stanza(Stanza::Presence(p)) => {
                let answered: Vec<_> = self
                    .joins
                    .keys()
                    .filter_map(|(room, nick)| {
                        stanza::join_result(&p, room, nick)
                            .map(|r| ((room.clone(), nick.clone()), r))
                    })
                    .collect();
                for (key, result) in answered {
                    if let Some(reply) = self.joins.remove(&key) {
                        let created = stanza::room_created(&p);
                        let _ = reply.send(result.map(|()| created).map_err(Error::Server));
                    }
                }
                // a refused join, waited for or sent after a reconnect, is not sent again
                let refused: Vec<_> = self
                    .rooms
                    .iter()
                    .filter(|(room, nick)| {
                        matches!(stanza::join_result(&p, room, nick), Some(Err(_)))
                    })
                    .map(|(room, _)| room.clone())
                    .collect();
                for room in refused {
                    self.rooms.remove(&room);
                    self.parser.forget(&room);
                }
                for ev in self.parser.handle(&Stanza::Presence(p)) {
                    self.emit(ev).await;
                }
            }
        }
    }

    /// Keep an archive result only for a pending query and only from the account or room that was asked: anyone else could
    /// otherwise write into the history. The sender must be exactly that JID: a room occupant shares the room's bare JID.
    fn archive_result(&mut self, m: &Message, queryid: &str, entry: Archived) {
        let sender = m.from.as_ref().map(ToString::to_string);
        for (_, p) in self.pending.values_mut() {
            if let Pending::History {
                queryid: q,
                scope,
                items,
                ..
            } = p
                && q == queryid
                && sender.as_ref().is_none_or(|s| s == scope)
            {
                items.push(entry);
                return;
            }
        }
    }

    /// Whether an answer from `from` can be the answer to a request sent to `to`. A request without `to` goes to our own
    /// account, which answers without `from` or from our bare JID (RFC 6120 10.3.3).
    fn answers(&self, to: Option<&Jid>, from: Option<&Jid>) -> bool {
        match (to, from) {
            (Some(to), Some(from)) => to == from,
            (None, None) => true,
            (None, Some(from)) => from.to_string() == self.own_bare,
            (Some(_), None) => false,
        }
    }

    async fn iq(&mut self, iq: Iq) {
        match iq {
            Iq::Result { .. } | Iq::Error { .. } => {
                // anyone can send an iq with a pending id: only the entity that was asked may answer
                let answered = self
                    .pending
                    .get(iq.id())
                    .is_some_and(|(to, _)| self.answers(to.as_ref(), iq.from()));
                if !answered {
                    return;
                }
                let Some((_, pending)) = self.pending.remove(iq.id()) else {
                    return;
                };
                match (pending, iq) {
                    (Pending::History { items, reply, .. }, iq)
                        if stanza::mam_fin(&iq).is_some() =>
                    {
                        let _ = reply.send(Ok(items));
                    }
                    (Pending::Iq(reply), iq @ Iq::Result { .. }) => {
                        let _ = reply.send(Ok(iq));
                    }
                    (Pending::Iq(reply), Iq::Error { error, .. }) => {
                        let _ = reply
                            .send(Err(Error::Server(format!("{:?}", error.defined_condition))));
                    }
                    (Pending::History { reply, .. }, Iq::Error { error, .. }) => {
                        let _ = reply
                            .send(Err(Error::Server(format!("{:?}", error.defined_condition))));
                    }
                    (Pending::History { reply, .. }, _) => {
                        let _ = reply.send(Err(Error::Server(
                            "the archive answered without a fin".into(),
                        )));
                    }
                    (Pending::Iq(_), _) => {}
                }
            }
            request => {
                if let Some(reply) = stanza::iq_reply(&request) {
                    self.queue(Stanza::Iq(reply)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod offline {
    use super::*;
    use rstest::rstest;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use tokio::sync::oneshot::error::TryRecvError;
    use tokio_xmpp::parsers::stream_features::StreamFeatures;
    use xmpp_parsers::minidom::Element;
    use xmpp_parsers::presence::Presence;

    const OWN: &str = "bot@example.org";
    const ROOM: &str = "room@rooms.example.org";

    /// An actor on a stream that never connects. The connector holds the slot: dropping it makes the stream panic.
    fn offline() -> (Actor, mpsc::Receiver<Event>) {
        let connector: login::Connector = Box::new(|_, mut slot| {
            tokio::spawn(async move { slot.closed().await });
        });
        let (events, events_rx) = mpsc::channel(16);
        let actor = Actor {
            stream: StanzaStream::new(connector, 32),
            events,
            parser: Parser::new(),
            pending: HashMap::new(),
            joins: HashMap::new(),
            rooms: HashMap::new(),
            own_bare: OWN.into(),
            ready: None,
            unconfirmed: login::Unconfirmed::default(),
        };
        (actor, events_rx)
    }

    fn iq(xml: &str) -> Iq {
        Iq::try_from(xml.parse::<Element>().unwrap()).unwrap()
    }

    fn slot_result(id: &str, from: &str) -> Iq {
        iq(&format!(
            "<iq xmlns='jabber:client' type='result' id='{id}' from='{from}'><slot xmlns='urn:xmpp:http:upload:0'><put url='https://upload.example.org/a'/><get url='https://upload.example.org/a'/></slot></iq>"
        ))
    }

    fn fin(id: &str, from: Option<&str>) -> Iq {
        let from = from.map(|f| format!(" from='{f}'")).unwrap_or_default();
        iq(&format!(
            "<iq xmlns='jabber:client' type='result' id='{id}'{from}><fin xmlns='urn:xmpp:mam:2' complete='true'><set xmlns='http://jabber.org/protocol/rsm'/></fin></iq>"
        ))
    }

    #[tokio::test]
    async fn actor_should_not_resolve_an_upload_slot_when_the_result_comes_from_another_sender() {
        let (mut actor, _events) = offline();
        let (tx, mut rx) = oneshot::channel();
        let request =
            stanza::slot_request("upload.example.org", "u1", "a.txt", 1, "text/plain").unwrap();
        actor.command(Cmd::Iq(request, Pending::Iq(tx), None)).await;

        actor.iq(slot_result("u1", "eve@example.org/x")).await;
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

        actor.iq(slot_result("u1", "upload.example.org")).await;
        assert!(matches!(rx.try_recv(), Ok(Ok(Iq::Result { .. }))));
    }

    #[tokio::test]
    async fn actor_should_not_end_a_room_history_when_the_fin_comes_from_another_sender() {
        let (mut actor, _events) = offline();
        let (tx, mut rx) = oneshot::channel();
        let query = stanza::history_query("h1", "q1", Some(ROOM), true, 5, None).unwrap();
        let pending = Pending::History {
            queryid: "q1".into(),
            scope: String::new(),
            items: Vec::new(),
            reply: tx,
        };
        actor
            .command(Cmd::Iq(query, pending, Some(ROOM.into())))
            .await;

        actor.iq(fin("h1", Some("eve@example.org/x"))).await;
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

        actor.iq(fin("h1", Some(ROOM))).await;
        assert!(matches!(rx.try_recv(), Ok(Ok(_))));
    }

    #[rstest]
    #[case::own_account_without_from(None, true)]
    #[case::own_bare_jid(Some(OWN), true)]
    #[case::someone_else(Some("eve@example.org/x"), false)]
    #[tokio::test]
    async fn actor_should_end_an_own_archive_query_only_when_the_fin_comes_from_our_account(
        #[case] from: Option<&str>,
        #[case] resolved: bool,
    ) {
        let (mut actor, _events) = offline();
        let (tx, mut rx) = oneshot::channel();
        let query = stanza::history_query("h2", "q2", None, false, 5, None).unwrap();
        let pending = Pending::History {
            queryid: "q2".into(),
            scope: String::new(),
            items: Vec::new(),
            reply: tx,
        };
        actor.command(Cmd::Iq(query, pending, None)).await;

        actor.iq(fin("h2", from)).await;
        assert_eq!(matches!(rx.try_recv(), Ok(Ok(_))), resolved);
    }

    fn presence(xml: &str) -> StreamItem {
        StreamItem::Stanza(Stanza::Presence(
            Presence::try_from(xml.parse::<Element>().unwrap()).unwrap(),
        ))
    }

    fn message(xml: &str) -> StreamItem {
        StreamItem::Stanza(Stanza::Message(
            Message::try_from(xml.parse::<Element>().unwrap()).unwrap(),
        ))
    }

    fn room_history(
        id: &str,
        queryid: &str,
    ) -> (Cmd, oneshot::Receiver<Result<Vec<Archived>, Error>>) {
        let (tx, rx) = oneshot::channel();
        let query = stanza::history_query(id, queryid, Some(ROOM), true, 5, None).unwrap();
        let pending = Pending::History {
            queryid: queryid.into(),
            scope: String::new(),
            items: Vec::new(),
            reply: tx,
        };
        (Cmd::Iq(query, pending, Some(ROOM.into())), rx)
    }

    #[tokio::test]
    async fn actor_should_keep_a_room_archive_result_only_when_it_comes_from_the_room_itself() {
        let (mut actor, _events) = offline();
        let (cmd, mut rx) = room_history("h3", "q3");
        actor.command(cmd).await;
        // an occupant shares the room's bare JID but is not the room
        actor.item(message("<message xmlns='jabber:client' from='room@rooms.example.org/eve'><result xmlns='urn:xmpp:mam:2' queryid='q3' id='a1'><forwarded xmlns='urn:xmpp:forward:0'><delay xmlns='urn:xmpp:delay' stamp='2026-01-02T03:04:05Z'/><message xmlns='jabber:client' from='room@rooms.example.org/boss' type='groupchat'><body>forged</body></message></forwarded></result></message>")).await;
        actor.item(message("<message xmlns='jabber:client' from='room@rooms.example.org'><result xmlns='urn:xmpp:mam:2' queryid='q3' id='a2'><forwarded xmlns='urn:xmpp:forward:0'><delay xmlns='urn:xmpp:delay' stamp='2026-01-02T03:04:05Z'/><message xmlns='jabber:client' from='room@rooms.example.org/bob' type='groupchat'><body>real</body></message></forwarded></result></message>")).await;
        actor.iq(fin("h3", Some(ROOM))).await;
        let got = rx.try_recv().unwrap().unwrap();
        assert_eq!(
            got.iter().map(|a| a.body.as_str()).collect::<Vec<_>>(),
            ["real"]
        );
    }

    #[tokio::test]
    async fn actor_should_report_disconnected_once_when_the_login_is_refused_after_a_first_session()
    {
        let (actor, mut events) = offline();
        let (_cmds, cmd_rx) = mpsc::channel(1);
        let (fatal, fatal_rx) = mpsc::unbounded_channel();
        let run = tokio::spawn(actor.run(cmd_rx, fatal_rx));
        fatal.send(Error::Auth("refused".into())).unwrap();
        run.await.unwrap();
        let mut disconnected = 0;
        while let Ok(ev) = events.try_recv() {
            disconnected += usize::from(matches!(ev, Event::Disconnected(_)));
        }
        assert_eq!(disconnected, 1);
    }

    #[tokio::test]
    async fn actor_should_forget_real_jids_when_the_session_is_reset() {
        let (mut actor, _events) = offline();
        actor.parser.set_nick(ROOM, "bot");
        actor.item(presence("<presence xmlns='jabber:client' from='room@rooms.example.org/bob'><x xmlns='http://jabber.org/protocol/muc#user'><item affiliation='member' role='participant' jid='bob@example.org/phone'/></x></presence>")).await;
        actor
            .item(StreamItem::Stream(StreamEvent::Reset {
                bound_jid: "bot@example.org/r2".parse().unwrap(),
                features: StreamFeatures::default(),
            }))
            .await;
        // until bob's presence arrives again, "bob" in the room may be someone else
        let events = actor.parser.handle(&Stanza::Message(
            Message::try_from("<message xmlns='jabber:client' from='room@rooms.example.org/bob' type='groupchat'><body>x</body></message>".parse::<Element>().unwrap()).unwrap(),
        ));
        assert!(
            matches!(events.as_slice(), [Event::Groupchat { real_jid: None, .. }]),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn actor_should_drop_requests_whose_caller_gave_up_when_a_new_request_comes() {
        let (mut actor, _events) = offline();
        let (cmd, rx) = room_history("h4", "q4");
        actor.command(cmd).await;
        let (tx, join_rx) = oneshot::channel();
        actor
            .command(Cmd::Join(ROOM.into(), "bot".into(), tx))
            .await;
        // both callers time out
        drop((rx, join_rx));
        let (cmd, _rx) = room_history("h5", "q5");
        actor.command(cmd).await;
        let (tx, _join_rx) = oneshot::channel();
        actor
            .command(Cmd::Join(
                "other@rooms.example.org".into(),
                "bot".into(),
                tx,
            ))
            .await;
        assert_eq!(actor.pending.keys().collect::<Vec<_>>(), ["h5"]);
        assert_eq!(actor.joins.len(), 1);
    }

    #[tokio::test]
    async fn actor_should_not_join_a_room_again_when_the_room_refused_the_join() {
        let (mut actor, _events) = offline();
        let (tx, mut rx) = oneshot::channel();
        actor
            .command(Cmd::Join(ROOM.into(), "bot".into(), tx))
            .await;
        actor.item(presence("<presence xmlns='jabber:client' from='room@rooms.example.org/bot' type='error'><error type='cancel'><forbidden xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/></error></presence>")).await;
        assert!(matches!(rx.try_recv(), Ok(Err(Error::Server(_)))));
        assert!(actor.rooms.is_empty(), "{:?}", actor.rooms);
    }

    #[tokio::test]
    async fn actor_should_forget_a_room_when_a_join_after_a_reconnect_is_refused() {
        let (mut actor, _events) = offline();
        // joined in an earlier session; the join sent after the reconnect has no caller waiting
        actor.rooms.insert(ROOM.into(), "bot".into());
        actor.item(presence("<presence xmlns='jabber:client' from='room@rooms.example.org/bot' type='error'><error type='auth'><forbidden xmlns='urn:ietf:params:xml:ns:xmpp-stanzas'/></error></presence>")).await;
        assert!(actor.rooms.is_empty(), "{:?}", actor.rooms);
    }

    /// A TCP listener that closes every connection at once, so every login fails fast, and counts them.
    async fn refusing_listener() -> (u16, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = accepted.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                drop(socket);
            }
        });
        (port, accepted)
    }

    #[tokio::test]
    async fn connector_should_stop_logging_in_when_the_client_is_gone() {
        let (port, accepted) = refusing_listener().await;
        let cfg = Config {
            jid: "bot@example.org".into(),
            password: "pw".into(),
            server: Some(("127.0.0.1".into(), port)),
        };
        let err = XmppClient::connect(cfg).await.err();
        assert!(matches!(err, Some(Error::Timeout(_))), "{err:?}");
        // the client is gone; give its task time to close the stream
        tokio::time::sleep(Duration::from_secs(5)).await;
        let after_close = accepted.load(Ordering::SeqCst);
        assert!(after_close > 0, "the listener saw no login");
        // longer than the longest retry delay: a connector that outlived the stream would log in again
        tokio::time::sleep(login::MAX_DELAY + Duration::from_secs(5)).await;
        assert_eq!(accepted.load(Ordering::SeqCst), after_close);
    }

    #[tokio::test]
    async fn connect_should_fail_at_once_when_the_jid_has_no_local_part() {
        let (port, _accepted) = refusing_listener().await;
        let cfg = Config {
            jid: "example.org".into(),
            password: "pw".into(),
            server: Some(("127.0.0.1".into(), port)),
        };
        let started = std::time::Instant::now();
        let err = XmppClient::connect(cfg).await.err();
        assert!(matches!(err, Some(Error::InvalidArgument(_))), "{err:?}");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn next_id_should_end_in_a_random_part_when_called_twice() {
        let tail = |id: &str| id.rsplit('-').next().unwrap_or_default().to_string();
        let (a, b) = (tail(&next_id().unwrap()), tail(&next_id().unwrap()));
        assert_eq!(a.len(), 16, "{a}");
        assert_ne!(a, b);
    }

    #[rstest]
    #[case::https("https://upload.example.org/a", true)]
    #[case::http_localhost("http://localhost:5280/a", true)]
    #[case::http_loopback_v4("http://127.0.0.1:5280/a", true)]
    #[case::http_loopback_v6("http://[::1]:5280/a", true)]
    #[case::http_remote("http://upload.example.org/a", false)]
    #[case::other_scheme("ftp://upload.example.org/a", false)]
    #[case::not_a_url("not a url", false)]
    fn check_slot_url_should_accept_only_https_or_loopback_http(
        #[case] url: &str,
        #[case] accepted: bool,
    ) {
        assert_eq!(check_slot_url(url).is_ok(), accepted, "{url}");
    }

    #[tokio::test]
    async fn leave_room_should_ask_the_actor_to_leave_with_the_bare_room_and_the_nick() {
        let (tx, mut rx) = mpsc::channel(4);
        let client = XmppClient { tx };
        let call =
            tokio::spawn(async move { client.leave_room("Room@Rooms.Example.org", "bot").await });
        let Some(Cmd::Leave(room, nick, reply)) =
            timeout(Duration::from_secs(2), rx.recv()).await.unwrap()
        else {
            panic!("no leave command was sent");
        };
        assert_eq!((room.as_str(), nick.as_str()), (ROOM, "bot"));
        reply.send(Ok(())).unwrap();
        call.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn leaving_a_room_should_drop_it_from_the_rooms_joined_again_after_a_reconnect() {
        let (mut actor, _events) = offline();
        actor.rooms.insert(ROOM.into(), "bot".into());
        let (tx, rx) = oneshot::channel();
        actor
            .command(Cmd::Leave(ROOM.into(), "bot".into(), tx))
            .await;
        assert!(actor.rooms.is_empty());
        rx.await.unwrap().unwrap();
    }
}
