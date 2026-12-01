use super::*;
use rstest::rstest;
use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};
use tokio::time::timeout;

/// Any wait in these tests gets a deadline: a broken `tunnel` leaves the proxy side or the reader waiting for bytes nobody
/// sends, and that must fail by assertion, not hang the suite.
async fn soon<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    timeout(std::time::Duration::from_secs(5), f)
        .await
        .unwrap_or_else(|_| panic!("{what} should finish within 5 seconds"))
}

async fn tunnel_within(io: &mut tokio::io::DuplexStream, host: &str, port: u16) -> io::Result<()> {
    soon("tunnel", tunnel(io, host, port)).await
}

#[rstest]
#[case::plain("chat.example.org")]
#[case::ipv4("192.0.2.1")]
#[case::ipv6("2001:db8::1")]
#[case::dash_and_digit("a-1.example.org")]
fn check_target_should_accept(#[case] host: &str) {
    assert_eq!(check_target(host), Ok(()));
}

#[rstest]
#[case::empty("")]
#[case::space("chat example.org")]
#[case::tab("chat\texample.org")]
#[case::newline("chat\nexample.org")]
#[case::nul("chat\0example.org")]
#[case::slash("chat.example.org/x")]
#[case::at("user@chat.example.org")]
#[case::question("chat.example.org?x")]
#[case::hash("chat.example.org#x")]
#[case::open_bracket("[chat.example.org")]
#[case::close_bracket("chat.example.org]")]
fn check_target_should_refuse(#[case] host: &str) {
    assert!(check_target(host).is_err(), "{host:?} must be refused");
}

#[rstest]
#[case("127.0.0.1:3128", "127.0.0.1", 3128)]
#[case("http://127.0.0.1:3128", "127.0.0.1", 3128)]
#[case("proxy.example.org:8080", "proxy.example.org", 8080)]
#[case("[::1]:3128", "::1", 3128)]
#[case("http://[2001:db8::1]:1", "2001:db8::1", 1)]
#[case("localhost:65535", "localhost", 65535)]
fn parse_proxy_should_accept_host_and_port(
    #[case] raw: &str,
    #[case] host: &str,
    #[case] port: u16,
) {
    assert_eq!(parse_proxy(raw), Ok((host.to_owned(), port)));
}

#[rstest]
#[case::empty("")]
#[case::no_port("127.0.0.1")]
#[case::no_host(":3128")]
#[case::port_zero("127.0.0.1:0")]
#[case::port_too_big("127.0.0.1:65536")]
#[case::port_not_a_number("127.0.0.1:http")]
#[case::tls_to_the_proxy("https://127.0.0.1:3128")]
#[case::other_scheme("socks5://127.0.0.1:1080")]
#[case::user_info("user:secret@127.0.0.1:3128")]
#[case::user_info_with_scheme("http://user:secret@127.0.0.1:3128")]
#[case::path("127.0.0.1:3128/x")]
#[case::query("127.0.0.1:3128?x=1")]
#[case::space("127.0.0.1 :3128")]
#[case::newline("127.0.0.1:3128\r\nX: y")]
#[case::bare_v6("::1:3128")]
#[case::empty_brackets("[]:3128")]
#[case::trailing_slash("http://127.0.0.1:3128/")]
fn parse_proxy_should_refuse(#[case] raw: &str) {
    let err = parse_proxy(raw).expect_err("must be refused");
    // a scheme other than http is named as such, not only caught later by the path check
    if raw.contains("://") && !raw.starts_with("http://") {
        assert!(err.contains("only http://"), "{err}");
    }
    // the text of a refused value may hold a password: the message must not repeat it
    assert!(!err.contains("secret"), "{err}");
}

/// The proxy side: read the request head, answer with `reply`, return what was sent.
async fn answer(mut proxy: tokio::io::DuplexStream, reply: &'static [u8]) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if proxy.read(&mut byte).await.unwrap() == 0 {
            break;
        }
        head.push(byte[0]);
    }
    proxy.write_all(reply).await.unwrap();
    proxy.flush().await.unwrap();
    String::from_utf8(head).unwrap()
}

#[tokio::test]
async fn tunnel_should_send_one_connect_request_for_the_target() {
    let (mut client, proxy) = duplex(4096);
    let proxy = tokio::spawn(answer(
        proxy,
        b"HTTP/1.1 200 Connection established\r\n\r\n",
    ));
    tunnel_within(&mut client, "chat.example.org", 5223)
        .await
        .expect("a 200 opens the tunnel");
    let sent = soon("the proxy side", proxy).await.unwrap();
    assert_eq!(
        sent,
        "CONNECT chat.example.org:5223 HTTP/1.1\r\nHost: chat.example.org:5223\r\n\r\n"
    );
}

#[tokio::test]
async fn tunnel_should_bracket_an_ipv6_target() {
    let (mut client, proxy) = duplex(4096);
    let proxy = tokio::spawn(answer(proxy, b"HTTP/1.0 200 OK\r\n\r\n"));
    tunnel_within(&mut client, "2001:db8::1", 5223)
        .await
        .unwrap();
    assert!(
        soon("the proxy side", proxy)
            .await
            .unwrap()
            .starts_with("CONNECT [2001:db8::1]:5223 HTTP/1.1\r\n")
    );
}

#[tokio::test]
async fn tunnel_should_leave_the_bytes_after_the_answer_for_the_caller() {
    let (mut client, mut proxy) = duplex(4096);
    // the server may speak first (it does not in XMPP, but the proxy may pipeline its own data): nothing past the blank line
    // may be consumed by the tunnel step
    tokio::spawn(async move {
        let mut head = Vec::new();
        let mut byte = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            proxy.read_exact(&mut byte).await.unwrap();
            head.push(byte[0]);
        }
        proxy
            .write_all(b"HTTP/1.1 200 OK\r\n\r\nFIRST-BYTES")
            .await
            .unwrap();
    });
    tunnel_within(&mut client, "chat.example.org", 5223)
        .await
        .unwrap();
    let mut rest = [0u8; 11];
    soon("the read", client.read_exact(&mut rest))
        .await
        .unwrap();
    assert_eq!(&rest, b"FIRST-BYTES");
}

#[rstest]
#[case(b"HTTP/1.1 403 Forbidden\r\n\r\n".as_slice(), 403)]
#[case(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n".as_slice(), 407)]
#[case(b"HTTP/1.1 502 Bad Gateway\r\n\r\n".as_slice(), 502)]
#[case(b"HTTP/1.1 301 Moved\r\nLocation: http://x\r\n\r\n".as_slice(), 301)]
#[tokio::test]
async fn tunnel_should_refuse_a_status_other_than_200(
    #[case] reply: &'static [u8],
    #[case] status: u16,
) {
    let (mut client, proxy) = duplex(4096);
    tokio::spawn(answer(proxy, reply));
    let err = tunnel_within(&mut client, "chat.example.org", 5223)
        .await
        .expect_err("only a 200 opens the tunnel");
    let refused = err
        .get_ref()
        .and_then(|e| e.downcast_ref::<ProxyRefused>())
        .expect("a refusal is a ProxyRefused");
    assert_eq!(refused.0, status);
}

#[test]
fn a_proxy_refusal_should_say_the_status() {
    assert_eq!(
        ProxyRefused(407).to_string(),
        "the proxy refused the CONNECT (status 407)"
    );
}

#[tokio::test]
async fn refusal_should_find_the_proxy_refusal_and_nothing_else() {
    let (mut client, proxy) = duplex(4096);
    tokio::spawn(answer(
        proxy,
        b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n",
    ));
    let err = tunnel(&mut client, "chat.example.org", 5223)
        .await
        .expect_err("a 407 does not open the tunnel");
    assert_eq!(refusal(&err).map(|r| r.0), Some(407));
    // an I/O error that is not a refusal, and one without a source, hold none
    assert!(refusal(&io::Error::other("the proxy hung up")).is_none());
    assert!(refusal(&io::Error::from(io::ErrorKind::UnexpectedEof)).is_none());
}

#[rstest]
#[case::not_http(b"SSH-2.0-OpenSSH_9.9\r\n\r\n".as_slice())]
#[case::no_status(b"HTTP/1.1\r\n\r\n".as_slice())]
#[case::word_status(b"HTTP/1.1 OK fine\r\n\r\n".as_slice())]
#[case::wrong_version(b"HTTP/2 200 OK\r\n\r\n".as_slice())]
// three digits and then more: not the status 200 (a mutant that joins the two checks with `&&` reads it as one)
#[case::four_digit_status(b"HTTP/1.1 2000 OK\r\n\r\n".as_slice())]
#[case::status_glued_to_text(b"HTTP/1.1 200OK\r\n\r\n".as_slice())]
#[case::empty_line(b"\r\n\r\n".as_slice())]
#[case::closed_before_the_head_ends(b"HTTP/1.1 200 OK\r\n".as_slice())]
#[tokio::test]
async fn tunnel_should_fail_on_an_answer_that_is_not_a_success(#[case] reply: &'static [u8]) {
    let (mut client, proxy) = duplex(4096);
    tokio::spawn(async move {
        let mut proxy = proxy;
        let mut sink = [0u8; 256];
        let _ = proxy.read(&mut sink).await;
        proxy.write_all(reply).await.unwrap();
        // closing here ends the stream for the case with no blank line
    });
    let err = tunnel_within(&mut client, "chat.example.org", 5223)
        .await
        .expect_err("must not open the tunnel");
    // none of these is a policy refusal: they are not retried as one
    assert!(
        err.get_ref()
            .and_then(|e| e.downcast_ref::<ProxyRefused>())
            .is_none(),
        "{err}"
    );
}

#[tokio::test]
async fn tunnel_should_refuse_an_answer_head_that_never_ends() {
    let (mut client, mut proxy) = duplex(1 << 20);
    tokio::spawn(async move {
        let mut sink = [0u8; 256];
        let _ = proxy.read(&mut sink).await;
        proxy.write_all(b"HTTP/1.1 200 OK\r\n").await.unwrap();
        // a header that never ends: the reader must stop on its own bound
        for _ in 0..4096 {
            if proxy
                .write_all(b"X-Padding: aaaaaaaaaaaaaaaa\r\n")
                .await
                .is_err()
            {
                return;
            }
        }
    });
    let err = tunnel_within(&mut client, "chat.example.org", 5223)
        .await
        .expect_err("an unbounded head is refused");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
}

#[rstest]
#[case::space("chat example.org")]
#[case::newline("chat.example.org\r\nX: y")]
#[case::empty("")]
#[case::slash("chat.example.org/x")]
#[tokio::test]
async fn tunnel_should_not_send_a_target_that_could_inject_a_header(#[case] host: &str) {
    let (mut client, mut proxy) = duplex(4096);
    let err = tunnel_within(&mut client, host, 5223)
        .await
        .expect_err("a bad target is refused");
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
    drop(client);
    let mut sent = Vec::new();
    proxy.read_to_end(&mut sent).await.unwrap();
    assert!(sent.is_empty(), "nothing is written for a bad target");
}
