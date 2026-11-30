use rstest::rstest;

use super::*;
use crate::metrics::Metrics;

const NICK: &str = "helper";
const HARNESS: &[&str] = &["compact", "review"];
const TERMINAL: &[&str] = &["doctor"];

fn text(body: &str) -> Option<String> {
    addressed(body, NICK, HARNESS, TERMINAL)
}

#[rstest]
#[case("helper: run the tests", "run the tests")]
#[case("helper, run the tests", "run the tests")]
#[case("helper run the tests", "run the tests")]
#[case("@helper run the tests", "run the tests")]
#[case("@helper: run the tests", "run the tests")]
#[case("Helper: run the tests", "run the tests")]
#[case("HELPER run the tests", "run the tests")]
#[case("  helper:   run the tests  ", "run the tests")]
#[case("helper:run the tests", "run the tests")]
#[case("helper: /stop", "/stop")]
#[case("helper: /review src", "/review src")]
fn a_message_that_starts_with_the_nick_should_reach_the_agent_without_the_mention(
    #[case] body: &str,
    #[case] expected: &str,
) {
    assert_eq!(text(body).as_deref(), Some(expected), "{body:?}");
}

#[rstest]
#[case("please ask @helper to run the tests")]
#[case("could @Helper take a look?")]
#[case("done, thanks @helper.")]
#[case("@helper")]
#[case("hello @helper!")]
fn an_at_mention_anywhere_should_reach_the_agent_with_the_text_unchanged(#[case] body: &str) {
    let got = text(body);
    if body == "@helper" {
        assert_eq!(got, None, "a bare mention asks nothing");
    } else {
        assert_eq!(got.as_deref(), Some(body.trim()), "{body:?}");
    }
}

#[rstest]
#[case("run the tests")]
#[case("")]
#[case("   ")]
#[case("helpers: run the tests")]
#[case("helper-two: run the tests")]
#[case("helper_two run")]
#[case("helper.x run")]
#[case("the helper is slow")]
#[case("ask helper later")]
#[case("@helpers run")]
#[case("@helper-two run")]
#[case("see @helper.x run")]
#[case("see @helper..x")]
#[case("xhelper: run")]
#[case("email@helper.example run")]
#[case("helper")]
#[case("helper:")]
#[case("helper,   ")]
fn a_message_that_does_not_name_the_agent_should_never_reach_it(#[case] body: &str) {
    assert_eq!(text(body), None, "{body:?}");
}

#[rstest]
#[case("/stop")]
#[case("//stop")]
#[case("!stop")]
#[case("/new")]
#[case("/status")]
#[case("/review src")]
#[case("/compact")]
#[case("  /stop  ")]
fn a_command_of_the_router_should_reach_the_agent_without_a_mention(#[case] body: &str) {
    assert_eq!(text(body).as_deref(), Some(body.trim()), "{body:?}");
}

#[rstest]
#[case("/etc/hosts")]
#[case("/nope")]
#[case("/doctor")]
#[case("/")]
#[case("//")]
#[case("hello /stop")]
fn an_unknown_command_a_terminal_only_one_or_a_path_without_a_mention_should_be_dropped(
    #[case] body: &str,
) {
    assert_eq!(text(body), None, "{body:?}");
}

#[test]
fn a_nick_with_regex_characters_should_match_literally() {
    assert_eq!(
        addressed("a.b: hi", "a.b", HARNESS, TERMINAL).as_deref(),
        Some("hi")
    );
    assert_eq!(addressed("axb: hi", "a.b", HARNESS, TERMINAL), None);
    assert_eq!(
        addressed("x+y: hi", "x+y", HARNESS, TERMINAL).as_deref(),
        Some("hi")
    );
}

#[test]
fn a_mention_of_an_empty_nick_should_never_match() {
    assert_eq!(addressed(": hi", "", HARNESS, TERMINAL), None);
    assert_eq!(addressed("hi", "", HARNESS, TERMINAL), None);
}

#[rstest]
#[case("bot-a@chat.example.org", true)]
#[case("bot-a1b2@chat.example.org", true)]
#[case("BOT-A@chat.example.org", true)]
#[case("sbx-abc123-1700000000@chat.example.org", true)]
#[case("sbx-a-1@chat.example.org", true)]
#[case("bot-@chat.example.org", false)]
#[case("bot-a-b@chat.example.org", false)]
#[case("bot-a_b@chat.example.org", false)]
#[case("sbx-abc@chat.example.org", false)]
#[case("sbx--1@chat.example.org", false)]
#[case("sbx-abc-@chat.example.org", false)]
#[case("sbx-abc-1x@chat.example.org", false)]
#[case("alice@chat.example.org", false)]
#[case("cs-ann@chat.example.org", false)]
#[case("robot-a@chat.example.org", false)]
#[case("bot-a", false)]
#[case("", false)]
#[case("@chat.example.org", false)]
fn is_agent_jid_should_follow_the_provisioners_account_names(
    #[case] jid: &str,
    #[case] expected: bool,
) {
    assert_eq!(is_agent_jid(jid), expected, "{jid:?}");
}

#[test]
fn is_agent_jid_should_take_the_longest_names_and_refuse_one_more() {
    assert!(is_agent_jid(&format!("bot-{}@x.example", "a".repeat(32))));
    assert!(!is_agent_jid(&format!("bot-{}@x.example", "a".repeat(33))));
    assert!(is_agent_jid(&format!(
        "sbx-{}-{}@x.example",
        "a".repeat(40),
        "1".repeat(12)
    )));
    assert!(!is_agent_jid(&format!(
        "sbx-{}-1@x.example",
        "a".repeat(41)
    )));
    assert!(!is_agent_jid(&format!(
        "sbx-a-{}@x.example",
        "1".repeat(13)
    )));
}

#[test]
fn the_limiter_should_allow_the_limit_and_refuse_the_next_message_in_the_window() {
    let mut limiter = RateLimiter::new(3);
    assert!(limiter.allow(0.0));
    assert!(limiter.allow(1.0));
    assert!(limiter.allow(2.0));
    assert!(!limiter.allow(3.0));
    assert!(!limiter.allow(59.9));
}

#[test]
fn the_limiter_should_free_a_slot_when_the_oldest_message_leaves_the_window() {
    let mut limiter = RateLimiter::new(2);
    assert!(limiter.allow(10.0));
    assert!(limiter.allow(20.0));
    assert!(!limiter.allow(69.9));
    assert!(
        limiter.allow(70.0),
        "the message of t=10 is a full window old"
    );
    assert!(!limiter.allow(71.0));
    assert!(limiter.allow(80.0), "the message of t=20 left too");
}

#[test]
fn the_limiter_should_not_count_a_refused_message() {
    let mut limiter = RateLimiter::new(1);
    assert!(limiter.allow(0.0));
    for t in 1..50 {
        assert!(!limiter.allow(f64::from(t)));
    }
    assert!(
        limiter.allow(60.0),
        "only the accepted message of t=0 counted"
    );
}

#[test]
fn a_limit_of_one_should_allow_one_message_per_window() {
    let mut limiter = RateLimiter::new(1);
    assert!(limiter.allow(5.0));
    assert!(!limiter.allow(64.9));
    assert!(limiter.allow(65.0));
}

#[test]
fn the_window_should_be_a_minute() {
    assert_eq!(WINDOW_SECS, 60.0);
}

#[test]
fn the_cap_should_let_agents_start_the_cap_many_turns_in_a_row_then_refuse() {
    let mut cap = TurnCap::new(2);
    assert!(cap.admit(true));
    assert!(cap.admit(true));
    assert!(!cap.admit(true));
    assert!(!cap.admit(true));
}

#[test]
fn a_human_message_should_always_be_admitted_and_reset_the_count() {
    let mut cap = TurnCap::new(2);
    assert!(cap.admit(true));
    assert!(cap.admit(true));
    assert!(!cap.admit(true));
    assert!(cap.admit(false), "a human may always speak");
    assert!(cap.admit(true));
    assert!(cap.admit(true));
    assert!(!cap.admit(true));
}

#[test]
fn a_refused_agent_message_should_not_count_and_humans_never_count() {
    let mut cap = TurnCap::new(1);
    for _ in 0..5 {
        assert!(cap.admit(false));
    }
    assert!(cap.admit(true));
    assert!(!cap.admit(true));
    assert!(cap.admit(false));
    assert!(cap.admit(true), "the count started again after the human");
}

#[test]
fn a_cap_of_one_should_allow_exactly_one_agent_turn_between_humans() {
    let mut cap = TurnCap::new(1);
    assert!(cap.admit(true));
    assert!(!cap.admit(true));
    assert!(cap.admit(false));
    assert!(cap.admit(true));
}

fn groupchat(room: &str) -> Event {
    Event::Groupchat {
        room: room.to_owned(),
        nick: "alice".to_owned(),
        real_jid: None,
        id: None,
        body: "hi".to_owned(),
        replaces: None,
        from_self: false,
    }
}

#[test]
fn a_room_message_should_go_to_its_room_only_when_the_room_was_joined() {
    let rooms = vec![
        "plans@rooms.example.org".to_owned(),
        "lab@rooms.example.org".to_owned(),
    ];
    assert_eq!(
        route_event(&groupchat("lab@rooms.example.org"), &rooms),
        Route::Room("lab@rooms.example.org")
    );
    assert_eq!(
        route_event(&groupchat("plans@rooms.example.org"), &rooms),
        Route::Room("plans@rooms.example.org")
    );
    assert_eq!(
        route_event(&groupchat("other@rooms.example.org"), &rooms),
        Route::Drop
    );
    assert_eq!(
        route_event(&groupchat("plans@rooms.example.org"), &[]),
        Route::Drop
    );
}

#[test]
fn a_change_of_the_connection_should_go_to_every_room() {
    let rooms = vec!["plans@rooms.example.org".to_owned()];
    for event in [
        Event::Reconnecting,
        Event::Reconnected { resumed: true },
        Event::Reconnected { resumed: false },
        Event::Disconnected("x".to_owned()),
    ] {
        assert_eq!(route_event(&event, &rooms), Route::All, "{event:?}");
    }
}

#[test]
fn a_direct_message_a_presence_a_reaction_and_a_chat_state_should_go_nowhere_in_room_mode() {
    let rooms = vec!["plans@rooms.example.org".to_owned()];
    for event in [
        Event::Chat {
            from: "alice@example.org/x".to_owned(),
            id: None,
            body: "hi".to_owned(),
            replaces: None,
        },
        Event::Presence {
            from: "plans@rooms.example.org/alice".to_owned(),
            available: true,
            real_jid: None,
        },
        Event::Reaction {
            from: "plans@rooms.example.org/alice".to_owned(),
            target_id: "1".to_owned(),
            emojis: vec![],
        },
        Event::ChatState {
            from: "alice@example.org/x".to_owned(),
            state: "composing".to_owned(),
        },
    ] {
        assert_eq!(route_event(&event, &rooms), Route::Drop, "{event:?}");
    }
}

#[test]
fn would_admit_should_answer_like_admit_without_counting() {
    let mut cap = TurnCap::new(2);
    for _ in 0..5 {
        assert!(cap.would_admit(true), "asking does not count");
    }
    assert!(cap.admit(true));
    assert!(cap.would_admit(true));
    assert!(cap.admit(true));
    assert!(!cap.would_admit(true), "the cap is reached");
    assert!(!cap.would_admit(true));
    assert!(cap.would_admit(false), "a human may always speak");
    assert!(!cap.admit(true), "the refused ask did not change the count");
    assert!(cap.admit(false));
    assert!(cap.would_admit(true));
}

fn presence() -> Event {
    Event::Presence {
        from: "plans@rooms.example.org/alice".to_owned(),
        available: true,
        real_jid: None,
    }
}

#[tokio::test]
async fn deliver_should_send_to_an_inbox_with_room_and_say_full_without_waiting_when_it_has_none() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(2);
    assert_eq!(deliver(&tx, presence()), Delivery::Sent);
    assert_eq!(deliver(&tx, presence()), Delivery::Sent);
    // a full inbox must give an answer at once, not wait for the loop behind it
    let started = std::time::Instant::now();
    assert_eq!(deliver(&tx, presence()), Delivery::Full);
    assert!(started.elapsed() < std::time::Duration::from_millis(500));
    assert_eq!(rx.recv().await, Some(presence()));
    assert_eq!(
        deliver(&tx, presence()),
        Delivery::Sent,
        "a free slot takes the next event"
    );
}

#[tokio::test]
async fn deliver_should_say_closed_when_the_loop_is_gone() {
    let (tx, rx) = tokio::sync::mpsc::channel(2);
    drop(rx);
    assert_eq!(deliver(&tx, presence()), Delivery::Closed);
}

#[tokio::test]
async fn a_full_inbox_should_not_keep_a_free_one_from_its_event() {
    let (full, _held) = tokio::sync::mpsc::channel(1);
    let (free, mut rx) = tokio::sync::mpsc::channel(4);
    assert_eq!(deliver(&full, presence()), Delivery::Sent);
    assert_eq!(deliver(&full, presence()), Delivery::Full);
    assert_eq!(deliver(&free, presence()), Delivery::Sent);
    assert_eq!(rx.recv().await, Some(presence()));
}

fn inbox(
    room: &str,
    metrics: &Metrics,
    capacity: usize,
) -> (Inbox, tokio::sync::mpsc::Receiver<Event>) {
    let (tx, rx) = tokio::sync::mpsc::channel(capacity);
    let scope = metrics.scope(Some(room));
    (
        Inbox {
            room: room.to_owned(),
            tx,
            scope,
        },
        rx,
    )
}

const PLANS: &str = "plans@rooms.chat.example.org";
const LAB: &str = "lab@rooms.chat.example.org";

fn said_in(room: &str) -> Event {
    Event::Groupchat {
        room: room.to_owned(),
        nick: "alice".to_owned(),
        real_jid: None,
        id: None,
        body: "hello".to_owned(),
        replaces: None,
        from_self: false,
    }
}

fn counted(metrics: &Metrics, series: &str) -> Option<u64> {
    metrics.render().lines().find_map(|line| {
        let (name, number) = line.rsplit_once(' ')?;
        (name == series).then(|| number.parse().expect("a whole number"))
    })
}

#[test]
fn a_reconnect_should_reach_every_inbox_and_count_once_for_the_process() {
    let rooms = vec![PLANS.to_owned(), LAB.to_owned()];
    let metrics = Metrics::new(&rooms);
    let (a, mut rx_a) = inbox(PLANS, &metrics, 4);
    let (b, mut rx_b) = inbox(LAB, &metrics, 4);
    let sent = route_to_inboxes(Event::Reconnecting, &rooms, &[a, b], &metrics);
    assert_eq!(sent.len(), 2);
    assert_eq!(counted(&metrics, "xmppagent_reconnects_total"), Some(0));
    let (a, b) = (inbox(PLANS, &metrics, 4), inbox(LAB, &metrics, 4));
    let sent = route_to_inboxes(
        Event::Reconnected { resumed: true },
        &rooms,
        &[a.0, b.0],
        &metrics,
    );
    assert_eq!(sent.len(), 2);
    assert_eq!(counted(&metrics, "xmppagent_reconnects_total"), Some(1));
    assert!(matches!(rx_a.try_recv(), Ok(Event::Reconnecting)));
    assert!(matches!(rx_b.try_recv(), Ok(Event::Reconnecting)));
}

#[test]
fn a_full_inbox_should_count_as_inbox_full_for_its_room_only() {
    let rooms = vec![PLANS.to_owned(), LAB.to_owned()];
    let metrics = Metrics::new(&rooms);
    let (a, _rx_a) = inbox(PLANS, &metrics, 1);
    let (b, _rx_b) = inbox(LAB, &metrics, 1);
    let inboxes = [a, b];
    let first = route_to_inboxes(said_in(PLANS), &rooms, &inboxes, &metrics);
    assert_eq!(first, [(PLANS.to_owned(), Delivery::Sent)]);
    let second = route_to_inboxes(said_in(PLANS), &rooms, &inboxes, &metrics);
    assert_eq!(second, [(PLANS.to_owned(), Delivery::Full)]);
    let series = |room: &str| {
        format!("xmppagent_messages_dropped_total{{room=\"{room}\",reason=\"inbox_full\"}}")
    };
    assert_eq!(counted(&metrics, &series(PLANS)), Some(1));
    assert_eq!(counted(&metrics, &series(LAB)), Some(0));
}

#[test]
fn a_message_for_another_room_or_a_direct_message_should_go_nowhere_and_count_nothing() {
    let rooms = vec![PLANS.to_owned()];
    let metrics = Metrics::new(&rooms);
    let (a, mut rx) = inbox(PLANS, &metrics, 4);
    let inboxes = [a];
    assert!(route_to_inboxes(said_in(LAB), &rooms, &inboxes, &metrics).is_empty());
    let dm = Event::Chat {
        from: "alice@chat.example.org".to_owned(),
        id: None,
        body: "hello".to_owned(),
        replaces: None,
    };
    assert!(route_to_inboxes(dm, &rooms, &inboxes, &metrics).is_empty());
    assert!(rx.try_recv().is_err());
    assert!(!metrics.render().contains("lab@"));
}
