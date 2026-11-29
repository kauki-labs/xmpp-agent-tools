use std::time::Duration;

use tokio::sync::mpsc;
use xmpp_agent_directory::{Jid, Live, LiveContact, LiveMember, LiveRoom};
use xmpp_agent_xmpp::Event;

use super::*;

const ROOM: &str = "ops@rooms.example.org";

fn jid(text: &str) -> Jid {
    Jid::parse(text).unwrap()
}

fn presence(from: &str, available: bool, real_jid: Option<&str>) -> Event {
    Event::Presence {
        from: from.to_owned(),
        available,
        real_jid: real_jid.map(str::to_owned),
    }
}

fn roster(jids: &[&str]) -> Discovery {
    let mut d = Discovery::new();
    d.set_roster(&jids.iter().map(|j| (*j).to_owned()).collect::<Vec<_>>());
    d
}

#[test]
fn a_new_picture_should_be_empty() {
    assert_eq!(Discovery::new().snapshot(), Live::default());
}

#[test]
fn the_roster_should_show_every_contact_with_no_presence_as_offline() {
    let d = roster(&["bob@chat.example.org", "ann@chat.example.org"]);
    assert_eq!(
        d.snapshot().roster,
        vec![
            LiveContact {
                jid: jid("ann@chat.example.org"),
                online: false
            },
            LiveContact {
                jid: jid("bob@chat.example.org"),
                online: false
            },
        ]
    );
}

#[test]
fn a_roster_entry_that_is_not_a_jid_should_be_skipped() {
    let d = roster(&["bad jid@chat.example.org", "ann@chat.example.org"]);
    assert_eq!(d.snapshot().roster.len(), 1);
}

#[test]
fn a_contact_should_be_online_while_any_resource_is_available() {
    let mut d = roster(&["ann@chat.example.org"]);
    assert!(d.apply(&presence("ann@chat.example.org/phone", true, None)));
    assert!(d.apply(&presence("ann@chat.example.org/laptop", true, None)));
    assert!(d.snapshot().roster[0].online);
    d.apply(&presence("ann@chat.example.org/phone", false, None));
    assert!(d.snapshot().roster[0].online, "the laptop is still there");
    d.apply(&presence("ann@chat.example.org/laptop", false, None));
    assert!(!d.snapshot().roster[0].online);
}

#[test]
fn a_presence_should_report_a_change_only_when_the_picture_changes() {
    let mut d = roster(&["ann@chat.example.org"]);
    assert!(d.apply(&presence("ann@chat.example.org/phone", true, None)));
    assert!(!d.apply(&presence("ann@chat.example.org/phone", true, None)));
    assert!(d.apply(&presence("ann@chat.example.org/phone", false, None)));
    assert!(!d.apply(&presence("ann@chat.example.org/phone", false, None)));
}

#[test]
fn a_presence_from_a_stranger_should_not_add_a_contact_or_change_anything() {
    let mut d = roster(&["ann@chat.example.org"]);
    assert!(!d.apply(&presence("eve@chat.example.org/x", true, None)));
    assert_eq!(d.snapshot().roster.len(), 1);
    assert!(d.snapshot().rooms.is_empty());
}

#[test]
fn a_joined_room_should_list_its_occupants_with_the_real_jid_only_when_known() {
    let mut d = Discovery::new();
    d.join(ROOM, "bot");
    assert_eq!(
        d.snapshot().rooms,
        vec![LiveRoom {
            jid: jid(ROOM),
            members: vec![]
        }]
    );
    assert!(d.apply(&presence(
        &format!("{ROOM}/bob"),
        true,
        Some("bob@chat.example.org")
    )));
    assert!(d.apply(&presence(&format!("{ROOM}/eve"), true, None)));
    assert_eq!(
        d.snapshot().rooms[0].members,
        vec![
            LiveMember {
                nick: "bob".to_owned(),
                real_jid: Some(jid("bob@chat.example.org")),
                online: true
            },
            LiveMember {
                nick: "eve".to_owned(),
                real_jid: None,
                online: true
            },
        ]
    );
}

#[test]
fn an_occupant_who_leaves_should_drop_out_and_our_own_nick_is_never_listed() {
    let mut d = Discovery::new();
    d.join(ROOM, "bot");
    d.apply(&presence(&format!("{ROOM}/bob"), true, None));
    d.apply(&presence(&format!("{ROOM}/bot"), true, None));
    assert_eq!(d.snapshot().rooms[0].members.len(), 1);
    assert!(d.apply(&presence(&format!("{ROOM}/bob"), false, None)));
    assert!(d.snapshot().rooms[0].members.is_empty());
}

#[test]
fn a_presence_from_a_room_we_did_not_join_should_be_ignored() {
    let mut d = Discovery::new();
    d.join(ROOM, "bot");
    assert!(!d.apply(&presence("other@rooms.example.org/bob", true, None)));
    assert_eq!(d.snapshot().rooms.len(), 1);
}

#[test]
fn leaving_a_room_should_drop_it() {
    let mut d = Discovery::new();
    d.join(ROOM, "bot");
    d.leave(ROOM);
    assert!(d.snapshot().rooms.is_empty());
}

#[test]
fn rooms_and_occupants_should_come_in_a_fixed_order() {
    let mut d = Discovery::new();
    d.join("zeta@rooms.example.org", "bot");
    d.join("alpha@rooms.example.org", "bot");
    d.apply(&presence("alpha@rooms.example.org/zed", true, None));
    d.apply(&presence("alpha@rooms.example.org/abe", true, None));
    let snapshot = d.snapshot();
    let rooms: Vec<&str> = snapshot.rooms.iter().map(|r| r.jid.as_str()).collect();
    assert_eq!(rooms, ["alpha@rooms.example.org", "zeta@rooms.example.org"]);
    let nicks: Vec<&str> = snapshot.rooms[0]
        .members
        .iter()
        .map(|m| m.nick.as_str())
        .collect();
    assert_eq!(nicks, ["abe", "zed"]);
}

#[test]
fn a_new_session_should_forget_who_is_online_but_keep_the_roster_and_the_rooms() {
    let mut d = roster(&["ann@chat.example.org"]);
    d.join(ROOM, "bot");
    d.apply(&presence("ann@chat.example.org/phone", true, None));
    d.apply(&presence(&format!("{ROOM}/bob"), true, None));
    assert!(d.apply(&Event::Reconnected { resumed: false }));
    let snapshot = d.snapshot();
    assert!(!snapshot.roster[0].online);
    assert_eq!(snapshot.rooms.len(), 1);
    assert!(snapshot.rooms[0].members.is_empty());
}

#[test]
fn a_resumed_session_and_other_events_should_change_nothing() {
    let mut d = roster(&["ann@chat.example.org"]);
    d.apply(&presence("ann@chat.example.org/phone", true, None));
    for event in [
        Event::Reconnected { resumed: true },
        Event::Reconnecting,
        Event::Disconnected("x".to_owned()),
        Event::Chat {
            from: "ann@chat.example.org/phone".to_owned(),
            id: None,
            body: "hi".to_owned(),
            replaces: None,
        },
    ] {
        assert!(!d.apply(&event), "{event:?}");
    }
    assert!(d.snapshot().roster[0].online);
}

#[test]
fn setting_the_roster_again_should_keep_the_presence_of_a_kept_contact_and_drop_the_rest() {
    let mut d = roster(&["ann@chat.example.org", "bob@chat.example.org"]);
    d.apply(&presence("ann@chat.example.org/phone", true, None));
    d.apply(&presence("bob@chat.example.org/phone", true, None));
    d.set_roster(&["ann@chat.example.org".to_owned()]);
    let snapshot = d.snapshot();
    assert_eq!(snapshot.roster.len(), 1);
    assert!(snapshot.roster[0].online);
}

// ---- the forwarding loop ----

#[tokio::test]
async fn forward_should_pass_every_event_on_in_order_and_call_the_sink_on_a_change() {
    let (in_tx, in_rx) = mpsc::channel(8);
    let (out_tx, mut out_rx) = mpsc::channel(8);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Live>::new()));
    let sink_seen = seen.clone();
    let task = tokio::spawn(forward(
        in_rx,
        out_tx,
        roster(&["ann@chat.example.org"]),
        Duration::from_secs(3600),
        move |live: &Live| sink_seen.lock().unwrap().push(live.clone()),
    ));
    let on = presence("ann@chat.example.org/phone", true, None);
    let chat = Event::Chat {
        from: "ann@chat.example.org/phone".to_owned(),
        id: None,
        body: "hi".to_owned(),
        replaces: None,
    };
    in_tx.send(on.clone()).await.unwrap();
    in_tx.send(chat.clone()).await.unwrap();
    drop(in_tx);
    assert_eq!(out_rx.recv().await, Some(on));
    assert_eq!(out_rx.recv().await, Some(chat));
    assert_eq!(
        out_rx.recv().await,
        None,
        "the output closes when the input does"
    );
    task.await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "the start and the one change: {seen:?}");
    assert!(!seen[0].roster[0].online);
    assert!(seen[1].roster[0].online);
}

#[tokio::test]
async fn forward_should_call_the_sink_again_after_the_heartbeat_when_nothing_changes() {
    let (in_tx, in_rx) = mpsc::channel::<Event>(8);
    let (out_tx, _out_rx) = mpsc::channel(8);
    let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sink_count = count.clone();
    let task = tokio::spawn(forward(
        in_rx,
        out_tx,
        Discovery::new(),
        Duration::from_millis(20),
        move |_: &Live| {
            sink_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        },
    ));
    tokio::time::sleep(Duration::from_millis(250)).await;
    drop(in_tx);
    task.await.unwrap();
    assert!(count.load(std::sync::atomic::Ordering::SeqCst) >= 4);
}

#[tokio::test]
async fn forward_should_keep_calling_the_sink_after_the_output_is_closed() {
    let (in_tx, in_rx) = mpsc::channel(8);
    let (out_tx, out_rx) = mpsc::channel(8);
    drop(out_rx);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(0usize));
    let sink_seen = seen.clone();
    let task = tokio::spawn(forward(
        in_rx,
        out_tx,
        roster(&["ann@chat.example.org"]),
        Duration::from_secs(3600),
        move |_: &Live| *sink_seen.lock().unwrap() += 1,
    ));
    in_tx
        .send(presence("ann@chat.example.org/phone", true, None))
        .await
        .unwrap();
    drop(in_tx);
    task.await.unwrap();
    assert_eq!(*seen.lock().unwrap(), 2);
}

#[test]
fn a_new_session_should_report_a_change_when_only_the_roster_or_only_a_room_had_presence() {
    let mut roster_only = roster(&["ann@chat.example.org"]);
    roster_only.apply(&presence("ann@chat.example.org/phone", true, None));
    assert!(roster_only.apply(&Event::Reconnected { resumed: false }));

    let mut room_only = Discovery::new();
    room_only.join(ROOM, "bot");
    room_only.apply(&presence(&format!("{ROOM}/bob"), true, None));
    assert!(room_only.apply(&Event::Reconnected { resumed: false }));
}

#[test]
fn a_new_session_should_report_no_change_when_nobody_was_known_to_be_online() {
    let mut d = roster(&["ann@chat.example.org"]);
    d.join(ROOM, "bot");
    assert!(!d.apply(&Event::Reconnected { resumed: false }));
    d.apply(&presence("ann@chat.example.org/phone", true, None));
    d.apply(&Event::Reconnected { resumed: false });
    assert!(
        !d.apply(&Event::Reconnected { resumed: false }),
        "already forgotten"
    );
}
