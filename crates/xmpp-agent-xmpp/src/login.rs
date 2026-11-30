//! The connector the stream uses to (re)connect, in place of `StanzaStream::new_c2s`, for two reasons.
//!
//! 1. A wrong password or a JID without a local part is final. `new_c2s` retries it forever; here it is reported once,
//!    through `fatal`. The owner dropping the `fatal` receiver also stops the retries: the stream does not drop its slot
//!    while it is still connecting, even once it is closed.
//! 2. Prosody answers a stream-management resumption of a session it no longer has (after a restart) with a `<failed/>` that has
//!    no `h` attribute, which xmpp-parsers 0.23 cannot parse: the stream closes and the next attempt resumes again, forever.
//!    A connection is handed out with stream management on, so a session that is still alive resumes. When the previous
//!    connection never became usable (`unconfirmed` still set), the next one hides the `sm` feature, so the stream binds anew.

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sasl::common::Credentials;
use tokio::sync::{mpsc, oneshot};
use tokio_xmpp::connect::ServerConnector;
use tokio_xmpp::jid::Jid;
use tokio_xmpp::parsers::ns;
use tokio_xmpp::parsers::stream_features::StreamFeatures;
use tokio_xmpp::stanzastream::Connection;
use tokio_xmpp::xmlstream::{StreamHeader, Timeouts, XmppStream};
use tokio_xmpp::{Error as XmppError, client_login};

use crate::Error;

pub(crate) const MAX_DELAY: Duration = Duration::from_secs(30);

pub type Connector = Box<dyn FnMut(Option<String>, oneshot::Sender<Connection>) + Send + 'static>;

/// Set when a connection was handed out, cleared by the owner once the stream reports a session (`Reset` or `Resumed`).
pub type Unconfirmed = Arc<AtomicBool>;

async fn login<S: ServerConnector>(
    server: &S,
    jid: &Jid,
    password: &str,
    timeouts: Timeouts,
    hide_sm: bool,
) -> Result<
    (
        StreamFeatures,
        XmppStream<S::Stream>,
    ),
    XmppError,
> {
    let username = jid.node().ok_or(XmppError::InvalidState)?.as_str();
    let (stream, channel_binding) = server.connect(jid, ns::JABBER_CLIENT, timeouts).await?;
    let (features, stream) = stream.recv_features().await?;
    let creds = Credentials::default()
        .with_username(username)
        .with_password(password)
        .with_channel_binding(channel_binding);
    let stream = client_login(stream, features.sasl_mechanisms, creds).await?;
    let header = StreamHeader {
        to: Some(Cow::Borrowed(jid.domain().as_str())),
        from: None,
        id: None,
    };
    let (mut features, stream) = stream.send_header(header).await?.recv_features().await?;
    if hide_sm {
        features.stream_management = None;
    }
    Ok((features, stream))
}

pub fn connector<S: ServerConnector>(
    server: S,
    jid: Jid,
    password: String,
    timeouts: Timeouts,
    unconfirmed: Unconfirmed,
    fatal: mpsc::UnboundedSender<Error>,
) -> Connector {
    Box::new(move |_location, mut slot| {
        let (server, jid, password) = (server.clone(), jid.clone(), password.clone());
        let (unconfirmed, fatal) = (unconfirmed.clone(), fatal.clone());
        tokio::spawn(async move {
            let hide_sm = unconfirmed.load(Ordering::SeqCst);
            let mut delay = Duration::from_secs(1);
            loop {
                let attempt = tokio::select! {
                    _ = slot.closed() => return,
                    _ = fatal.closed() => break,
                    r = login(&server, &jid, &password, timeouts, hide_sm) => r,
                };
                match attempt {
                    Ok((features, stream)) => {
                        unconfirmed.store(true, Ordering::SeqCst);
                        let conn = Connection {
                            stream: stream.box_stream(),
                            features,
                            identity: jid,
                        };
                        // the stream is gone: nobody will use this connection
                        let _ = slot.send(conn);
                        return;
                    }
                    Err(XmppError::Auth(e)) => {
                        let _ = fatal.send(Error::Auth(e.to_string()));
                        break;
                    }
                    // the proxy's policy answered: asking again changes nothing
                    Err(XmppError::Io(e)) if crate::proxy::refusal(&e).is_some() => {
                        let _ = fatal.send(Error::Server(e.to_string()));
                        break;
                    }
                    Err(XmppError::InvalidState) => {
                        let _ =
                            fatal.send(Error::InvalidArgument("the JID has no local part".into()));
                        break;
                    }
                    Err(e) => {
                        // the error names the step (DNS, TCP, TLS, stream); the password never reaches it
                        log::warn!("xmpp login failed, retrying in {delay:?}: {e}");
                        tokio::select! {
                            _ = slot.closed() => return,
                            _ = fatal.closed() => break,
                            _ = tokio::time::sleep(delay) => {}
                        }
                        delay = (delay * 2).min(MAX_DELAY);
                    }
                }
            }
            // Dropping the slot would make the stream panic; hold it until the stream lets go of it.
            slot.closed().await;
        });
    })
}
