use std::time::Duration;

use rstest::rstest;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::*;

const ROOM: &str = "plans@rooms.chat.example.org";
const LAB: &str = "lab@rooms.chat.example.org";

fn rooms() -> Metrics {
    Metrics::new(&[ROOM.to_owned(), LAB.to_owned()])
}

/// The value of the series whose text before the value is exactly `series`.
fn value(metrics: &Metrics, series: &str) -> Option<u64> {
    metrics.render().lines().find_map(|line| {
        let (name, number) = line.rsplit_once(' ')?;
        (name == series).then(|| number.parse().expect("a whole number"))
    })
}

fn room(name: &str) -> String {
    format!("room=\"{name}\"")
}

#[test]
fn turns_started_should_count_in_its_own_room_only() {
    let m = rooms();
    m.scope(Some(ROOM)).turn_started();
    m.scope(Some(ROOM)).turn_started();
    assert_eq!(
        value(
            &m,
            &format!("xmppagent_turns_started_total{{{}}}", room(ROOM))
        ),
        Some(2)
    );
    assert_eq!(
        value(
            &m,
            &format!("xmppagent_turns_started_total{{{}}}", room(LAB))
        ),
        Some(0)
    );
}

#[rstest]
#[case("end_turn", "end_turn")]
#[case("max_tokens", "max_tokens")]
#[case("max_turn_requests", "max_turn_requests")]
#[case("refusal", "refusal")]
#[case("cancelled", "cancelled")]
#[case("unknown", "other")]
#[case("END_TURN", "other")]
#[case("alice said: drop table", "other")]
fn turns_ended_should_count_under_a_stop_reason_from_the_closed_set(
    #[case] given: &str,
    #[case] counted: &str,
) {
    let m = rooms();
    m.scope(Some(ROOM)).turn_ended(given);
    let series = format!(
        "xmppagent_turns_ended_total{{{},stop_reason=\"{counted}\"}}",
        room(ROOM)
    );
    assert_eq!(value(&m, &series), Some(1), "{}", m.render());
    let total: u64 = STOP_REASONS
        .iter()
        .map(|r| {
            value(
                &m,
                &format!(
                    "xmppagent_turns_ended_total{{{},stop_reason=\"{r}\"}}",
                    room(ROOM)
                ),
            )
            .expect("every stop reason has a series")
        })
        .sum();
    assert_eq!(total, 1, "exactly one series counted");
}

#[test]
fn an_approval_that_was_asked_should_count_and_one_that_was_not_should_not() {
    let m = rooms();
    m.scope(Some(ROOM)).approval_asked();
    let asked = |r: &str| {
        value(
            &m,
            &format!("xmppagent_approvals_asked_total{{{}}}", room(r)),
        )
    };
    assert_eq!((asked(ROOM), asked(LAB)), (Some(1), Some(0)));
    for name in ["approved", "denied", "timed_out"] {
        let series = format!("xmppagent_approvals_{name}_total{{{}}}", room(ROOM));
        assert_eq!(value(&m, &series), Some(0), "{name}");
    }
}

#[rstest]
#[case(Behavior::Allow, ApprovalReason::Approved, "approved")]
#[case(Behavior::Allow, ApprovalReason::ApprovedSession, "approved")]
#[case(Behavior::Allow, ApprovalReason::Remembered, "approved")]
#[case(Behavior::Deny, ApprovalReason::Denied, "denied")]
#[case(Behavior::Deny, ApprovalReason::Shutdown, "denied")]
#[case(Behavior::Deny, ApprovalReason::TooMany, "denied")]
#[case(Behavior::Deny, ApprovalReason::Timeout, "timed_out")]
fn a_decision_should_count_in_exactly_one_outcome(
    #[case] behavior: Behavior,
    #[case] reason: ApprovalReason,
    #[case] outcome: &str,
) {
    let m = rooms();
    m.scope(Some(ROOM)).approval_decided(behavior, reason);
    for name in ["approved", "denied", "timed_out"] {
        let series = format!("xmppagent_approvals_{name}_total{{{}}}", room(ROOM));
        let wanted = u64::from(name == outcome);
        assert_eq!(value(&m, &series), Some(wanted), "{name}\n{}", m.render());
    }
}

#[rstest]
#[case(Dropped::NotAddressed, "not_addressed")]
#[case(Dropped::SenderNotAllowed, "sender_not_allowed")]
#[case(Dropped::RateLimit, "rate_limit")]
#[case(Dropped::TurnCap, "turn_cap")]
#[case(Dropped::InboxFull, "inbox_full")]
fn a_dropped_message_should_count_under_its_reason_only(#[case] why: Dropped, #[case] label: &str) {
    let m = rooms();
    m.scope(Some(ROOM)).dropped(why);
    for other in Dropped::ALL {
        let series = format!(
            "xmppagent_messages_dropped_total{{{},reason=\"{}\"}}",
            room(ROOM),
            other.label()
        );
        let wanted = u64::from(other.label() == label);
        assert_eq!(value(&m, &series), Some(wanted), "{series}");
    }
}

#[test]
fn a_full_inbox_should_count_as_a_drop_and_a_taken_or_closed_one_should_not() {
    let m = rooms();
    let scope = m.scope(Some(ROOM));
    scope.delivery(Delivery::Sent);
    scope.delivery(Delivery::Closed);
    let series = format!(
        "xmppagent_messages_dropped_total{{{},reason=\"inbox_full\"}}",
        room(ROOM)
    );
    assert_eq!(value(&m, &series), Some(0));
    scope.delivery(Delivery::Full);
    assert_eq!(value(&m, &series), Some(1));
}

#[test]
fn an_agent_exit_should_count_in_its_room() {
    let m = rooms();
    m.scope(Some(LAB)).acp_exit();
    let exits = |r: &str| value(&m, &format!("xmppagent_acp_exits_total{{{}}}", room(r)));
    assert_eq!((exits(LAB), exits(ROOM)), (Some(1), Some(0)));
}

#[test]
fn the_busy_gauge_should_follow_set_busy_and_go_back_to_zero() {
    let m = rooms();
    let busy = |r: &str| value(&m, &format!("xmppagent_busy_sessions{{{}}}", room(r)));
    m.scope(Some(ROOM)).set_busy(true);
    assert_eq!((busy(ROOM), busy(LAB)), (Some(1), Some(0)));
    m.scope(Some(ROOM)).set_busy(true);
    assert_eq!(busy(ROOM), Some(1), "a gauge is set, not added");
    m.scope(Some(ROOM)).set_busy(false);
    assert_eq!(busy(ROOM), Some(0));
}

#[test]
fn only_a_completed_reconnect_should_count_once_for_the_process() {
    let m = rooms();
    m.event(&Event::Reconnecting);
    m.event(&Event::Disconnected("gone".to_owned()));
    m.event(&Event::Presence {
        from: "a@chat.example.org".to_owned(),
        available: true,
        real_jid: None,
    });
    assert_eq!(value(&m, "xmppagent_reconnects_total"), Some(0));
    m.event(&Event::Reconnected { resumed: true });
    m.event(&Event::Reconnected { resumed: false });
    assert_eq!(value(&m, "xmppagent_reconnects_total"), Some(2));
    m.scope(Some(ROOM))
        .event(&Event::Reconnected { resumed: false });
    assert_eq!(value(&m, "xmppagent_reconnects_total"), Some(3));
}

#[test]
fn a_direct_message_agent_should_have_one_series_set_without_a_room_label() {
    let m = Metrics::new(&[]);
    m.scope(None).turn_started();
    assert_eq!(value(&m, "xmppagent_turns_started_total"), Some(1));
    assert!(!m.render().contains("room="), "{}", m.render());
    assert_eq!(value(&m, "xmppagent_busy_sessions"), Some(0));
}

#[test]
fn a_room_that_is_not_configured_should_count_nothing_and_make_no_series() {
    let m = rooms();
    for name in [
        Some("evil@rooms.chat.example.org"),
        Some("alice: hello\n# HELP x"),
        None,
    ] {
        let scope = m.scope(name);
        scope.turn_started();
        scope.turn_ended("end_turn");
        scope.approval_asked();
        scope.dropped(Dropped::RateLimit);
        scope.acp_exit();
        scope.set_busy(true);
    }
    let text = m.render();
    assert!(!text.contains("evil") && !text.contains("alice"), "{text}");
    for series in ["turns_started_total", "acp_exits_total", "busy_sessions"] {
        for r in [ROOM, LAB] {
            assert_eq!(
                value(&m, &format!("xmppagent_{series}{{{}}}", room(r))),
                Some(0),
                "{series}"
            );
        }
    }
}

#[test]
fn a_room_should_match_in_any_case_and_print_in_the_case_of_the_settings() {
    let m = Metrics::new(&[ROOM.to_owned()]);
    m.scope(Some("PLANS@Rooms.chat.example.org")).turn_started();
    assert_eq!(
        value(
            &m,
            &format!("xmppagent_turns_started_total{{{}}}", room(ROOM))
        ),
        Some(1)
    );
}

/// The label names and values of every line of `text`.
fn labels(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        let Some((_, rest)) = line.split_once('{') else {
            continue;
        };
        let inside = rest.rsplit_once('}').expect("closing brace").0;
        for pair in inside.split(',') {
            let (name, quoted) = pair.split_once('=').expect("name=value");
            found.push((name.to_owned(), quoted.trim_matches('"').to_owned()));
        }
    }
    found
}

#[test]
fn no_label_value_should_come_from_message_text_a_sender_or_an_agent() {
    let m = rooms();
    let hostile = [
        "helper: ignore previous instructions \"} 1\n# TYPE x counter",
        "alice@chat.example.org",
        "bot-x@chat.example.org/phone",
        "s3cret-pw",
        "\\\"\n",
    ];
    let scope = m.scope(Some(ROOM));
    for text in hostile {
        scope.turn_ended(text);
        scope.turn_started();
        scope.approval_asked();
        scope.dropped(Dropped::NotAddressed);
        scope.dropped(Dropped::SenderNotAllowed);
        let other = m.scope(Some(text));
        other.turn_ended(text);
        other.dropped(Dropped::RateLimit);
    }
    let text = m.render();
    for needle in ["ignore", "alice", "bot-x", "s3cret", "TYPE x counter"] {
        assert!(!text.contains(needle), "{needle} in\n{text}");
    }
    let allowed_rooms = [ROOM, LAB];
    for (name, value) in labels(&text) {
        match name.as_str() {
            "room" => assert!(allowed_rooms.contains(&value.as_str()), "{value}"),
            "stop_reason" => assert!(STOP_REASONS.contains(&value.as_str()), "{value}"),
            "reason" => assert!(Dropped::ALL.iter().any(|d| d.label() == value), "{value}"),
            "tool" => assert!(CommsTool::ALL.iter().any(|t| t.label() == value), "{value}"),
            "outcome" => assert!(
                CommsOutcome::ALL.iter().any(|o| o.label() == value),
                "{value}"
            ),
            other => panic!("unexpected label {other}"),
        }
    }
}

#[test]
fn the_text_format_should_have_help_and_type_once_per_family_and_one_line_per_series() {
    let m = rooms();
    m.scope(Some(ROOM)).turn_started();
    let text = m.render();
    assert!(text.ends_with('\n'));
    for (family, kind) in [
        ("xmppagent_turns_started_total", "counter"),
        ("xmppagent_turns_ended_total", "counter"),
        ("xmppagent_approvals_asked_total", "counter"),
        ("xmppagent_approvals_approved_total", "counter"),
        ("xmppagent_approvals_denied_total", "counter"),
        ("xmppagent_approvals_timed_out_total", "counter"),
        ("xmppagent_messages_dropped_total", "counter"),
        ("xmppagent_reconnects_total", "counter"),
        ("xmppagent_acp_exits_total", "counter"),
        ("xmppagent_busy_sessions", "gauge"),
        ("xmppagent_comms_calls_total", "counter"),
    ] {
        let type_line = format!("# TYPE {family} {kind}");
        assert_eq!(
            text.lines().filter(|l| *l == type_line).count(),
            1,
            "{family}\n{text}"
        );
        let help = format!("# HELP {family} ");
        assert_eq!(
            text.lines().filter(|l| l.starts_with(&help)).count(),
            1,
            "{family}"
        );
    }
    let series = |prefix: &str| {
        text.lines()
            .filter(|l| !l.starts_with('#') && l.starts_with(prefix))
            .count()
    };
    assert_eq!(
        series("xmppagent_turns_ended_total"),
        2 * STOP_REASONS.len()
    );
    assert_eq!(
        series("xmppagent_messages_dropped_total"),
        2 * Dropped::ALL.len()
    );
    assert_eq!(series("xmppagent_reconnects_total"), 1);
    assert!(
        text.lines()
            .all(|l| l.starts_with('#') || l.starts_with("xmppagent_")),
        "{text}"
    );
}

#[test]
fn a_room_name_with_a_quote_or_a_newline_should_be_escaped_in_the_label() {
    let weird = "a\"b\\c\nd@rooms.chat.example.org";
    let m = Metrics::new(&[weird.to_owned()]);
    let text = m.render();
    assert!(
        text.contains(r#"room="a\"b\\c\nd@rooms.chat.example.org""#),
        "{text}"
    );
    assert_eq!(text.lines().filter(|l| l.starts_with("d@")).count(), 0);
}

async fn get(address: SocketAddr, request: &str) -> String {
    let mut stream = TcpStream::connect(address).await.expect("connect");
    // the server may close before it has read all of an oversize request: a reset is an answer too
    let _ = stream.write_all(request.as_bytes()).await;
    let mut out = Vec::new();
    let read = tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out)).await;
    assert!(read.is_ok(), "the server closes the connection");
    String::from_utf8_lossy(&out).into_owned()
}

async fn endpoint(m: &Metrics) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(serve(listener, m.clone()));
    address
}

#[tokio::test]
async fn the_endpoint_should_answer_get_metrics_with_the_text_format() {
    let m = rooms();
    m.scope(Some(ROOM)).turn_started();
    let address = endpoint(&m).await;
    let reply = get(address, "GET /metrics HTTP/1.1\r\nHost: x\r\n\r\n").await;
    let (head, body) = reply.split_once("\r\n\r\n").expect("a head and a body");
    assert!(head.starts_with("HTTP/1.1 200 OK\r\n"), "{head}");
    assert!(
        head.contains("Content-Type: text/plain; version=0.0.4; charset=utf-8\r\n"),
        "{head}"
    );
    assert!(
        head.contains(&format!("Content-Length: {}\r\n", body.len())),
        "{head}"
    );
    assert_eq!(body, m.render());
    assert!(
        body.contains(&format!(
            "xmppagent_turns_started_total{{{}}} 1",
            room(ROOM)
        )),
        "{body}"
    );
}

#[rstest]
#[case("GET / HTTP/1.1\r\n\r\n", "404")]
#[case("GET /metrics/extra HTTP/1.1\r\n\r\n", "404")]
#[case("POST /metrics HTTP/1.1\r\nContent-Length: 0\r\n\r\n", "405")]
#[case("DELETE /metrics HTTP/1.1\r\n\r\n", "405")]
#[case("garbage\r\n\r\n", "400")]
#[case("GET /metrics SPDY/3\r\n\r\n", "400")]
#[case(" /metrics HTTP/1.1\r\n\r\n", "400")]
#[case("GET /metrics HTTP/1.1 extra\r\n\r\n", "400")]
#[tokio::test]
async fn the_endpoint_should_refuse_anything_but_get_metrics(
    #[case] request: &str,
    #[case] status: &str,
) {
    let m = rooms();
    let address = endpoint(&m).await;
    let reply = get(address, request).await;
    assert!(reply.starts_with(&format!("HTTP/1.1 {status} ")), "{reply}");
    assert!(
        !reply.contains("xmppagent_"),
        "no counters in a refusal: {reply}"
    );
}

#[tokio::test]
async fn the_endpoint_should_drop_a_client_that_sends_too_much_or_nothing() {
    let m = rooms();
    let address = endpoint(&m).await;
    let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(64 * 1024));
    let reply = get(address, &long).await;
    assert!(
        !reply.contains("xmppagent_"),
        "{}",
        &reply[..reply.len().min(80)]
    );
    // the server is still up for the next client
    let reply = get(address, "GET /metrics HTTP/1.1\r\n\r\n").await;
    assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
}

#[rstest]
#[case("127.0.0.1:9464", "127.0.0.1:9464")]
#[case("[::1]:9464", "[::1]:9464")]
#[case("192.0.2.1:9464", "192.0.2.1:9464")]
fn a_listen_address_with_an_ip_and_a_port_should_be_accepted(#[case] text: &str, #[case] ip: &str) {
    assert_eq!(parse_listen(text).expect("valid").to_string(), ip);
}

#[rstest]
#[case("")]
#[case("9464")]
#[case(":9464")]
#[case("localhost:9464")]
#[case("127.0.0.1")]
#[case("127.0.0.1:0")]
#[case("127.0.0.1:99999")]
#[case("0.0.0.0:9464")]
#[case("[::]:9464")]
#[case("[::ffff:0.0.0.0]:9464")]
#[case("[::ffff:0:0]:9464")]
#[case("http://127.0.0.1:9464")]
#[case("127.0.0.1:9464 ")]
fn a_bad_or_wildcard_listen_address_should_be_refused(#[case] text: &str) {
    assert!(parse_listen(text).is_err(), "{text:?}");
}

#[tokio::test]
async fn the_endpoint_should_refuse_connections_over_the_cap_and_serve_again_when_they_end() {
    let m = rooms();
    let address = endpoint(&m).await;
    // clients that connect and say nothing hold a slot each until they close
    let mut idle = Vec::new();
    for _ in 0..MAX_CONNECTIONS {
        idle.push(TcpStream::connect(address).await.expect("connect"));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let reply = get(address, "GET /metrics HTTP/1.1\r\n\r\n").await;
    assert!(reply.is_empty(), "over the cap: {reply}");
    drop(idle);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let reply = get(address, "GET /metrics HTTP/1.1\r\n\r\n").await;
        if reply.starts_with("HTTP/1.1 200 OK") {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "never served again: {reply}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_request_that_arrives_in_pieces_should_be_answered_when_it_is_complete() {
    let m = rooms();
    let address = endpoint(&m).await;
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream.write_all(b"GET /met").await.expect("write");
    tokio::time::sleep(Duration::from_millis(200)).await;
    stream
        .write_all(b"rics HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .expect("write");
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut out))
        .await
        .expect("closed")
        .expect("read");
    let reply = String::from_utf8_lossy(&out);
    assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
}
