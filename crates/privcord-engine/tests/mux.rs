//! The multi-mailbox signaling layer driven the way an adapter drives it: one connection per relay however many mailboxes,
//! routing by mailbox, one copy of each blob, one answer per put, and a link that goes quiet is replaced.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::{
    identity::Identity,
    nostr::make_event,
    rng::{random_array, OsEntropy, SeededEntropy},
    seal::{mailbox_for, seal},
};
use privcord_domain::{blob::SealedBlob, signaling::PutKind};
use privcord_engine::signaling::{
    mux::{MuxConfig, MuxEvent, SignalingMux, MAX_MAILBOXES},
    Action, PutRequest, SignalingStatus,
};
use serde_json::{json, Value};

const NOSTR: &str = "wss://nostr.example";
const RELAY: &str = "ws://relay.example";

fn mux() -> SignalingMux {
    SignalingMux::new(&MuxConfig {
        nostr: vec![NOSTR.into()],
        relays: vec![RELAY.into()],
    })
}

fn blob(seed: &str) -> SealedBlob {
    let mut rng = SeededEntropy::new(seed);
    let (a, b) = (
        Identity::generate(&mut rng).unwrap(),
        Identity::generate(&mut rng).unwrap(),
    );
    seal(
        &a,
        &b.uid().unwrap(),
        &b.dh_public(),
        &json!({ "t": "ready", "n": seed }),
        &mut rng,
    )
    .unwrap()
}

/// An anonymous envelope: nothing names a sender or a recipient, and the signature is empty. Its iv is random, as a real
/// one is, so no two are alike.
fn envelope() -> SealedBlob {
    let mut b = blob("envelope");
    let iv: [u8; 12] = random_array(&mut OsEntropy).unwrap();
    b.v = 3;
    b.to = String::new();
    b.from = String::new();
    b.sig = String::new();
    b.iv = privcord_domain::codec::encode(&iv);
    b.kem = Some("kem".into());
    b.key = Some("key".into());
    b
}

fn sends(actions: &[Action], url: &str) -> Vec<String> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Send { url: u, text } if u == url => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn connects(actions: &[Action]) -> Vec<&str> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::Connect { url } => Some(url.as_str()),
            _ => None,
        })
        .collect()
}

fn open_both(m: &mut SignalingMux, now: i64) -> Vec<Action> {
    let mut out = m.socket_opened(RELAY, now).actions;
    out.extend(m.socket_opened(NOSTR, now).actions);
    out
}

fn blobs(events: &[MuxEvent]) -> Vec<(String, String)> {
    events
        .iter()
        .filter_map(|e| match e {
            MuxEvent::Blob { mailbox, blob, .. } => Some((mailbox.clone(), blob.iv.clone())),
            _ => None,
        })
        .collect()
}

#[test]
fn ten_mailboxes_use_one_connection_per_relay() {
    let mut m = mux();
    let mut all = Vec::new();
    for i in 0..10 {
        all.extend(
            m.subscribe(&mailbox_for(&format!("user-{i}")), 1_000)
                .actions,
        );
    }
    // Two relays, so two connections, however many mailboxes.
    assert_eq!(connects(&all).len(), 2, "{all:?}");
    assert_eq!(m.link_count(), 2);
    // Once open, each relay is asked about every mailbox (and about no other).
    let asked = open_both(&mut m, 2_000);
    assert_eq!(sends(&asked, RELAY).len(), 10);
    assert_eq!(sends(&asked, NOSTR).len(), 10);
    assert_eq!(m.status(), SignalingStatus::Online);
}

#[test]
fn a_mailbox_added_later_is_asked_for_on_the_open_connections_without_a_new_one() {
    let mut m = mux();
    let first = mailbox_for("first");
    m.subscribe(&first, 0);
    open_both(&mut m, 1);
    let out = m.subscribe(&mailbox_for("second"), 2);
    assert!(connects(&out.actions).is_empty());
    assert_eq!(sends(&out.actions, RELAY).len(), 1);
    assert_eq!(sends(&out.actions, NOSTR).len(), 1);
}

#[test]
fn a_nostr_event_goes_to_its_own_mailbox_and_nowhere_else() {
    let mut m = mux();
    let (a, b) = (mailbox_for("a"), mailbox_for("b"));
    m.subscribe(&a, 0);
    m.subscribe(&b, 0);
    let asked = m.socket_opened(NOSTR, 1).actions;
    // The subscription id of each mailbox is in the request the relay got.
    let req_b: Value = sends(&asked, NOSTR)
        .iter()
        .map(|t| serde_json::from_str::<Value>(t).unwrap())
        .find(|v| v[2]["#t"][0] == b.as_str())
        .unwrap();
    let sub_b = req_b[1].as_str().unwrap().to_owned();
    let mut rng = SeededEntropy::new("ev");
    let event = make_event(&b, &blob("one"), PutKind::Sig, 120, 1, &mut rng).unwrap();
    let frame = json!(["EVENT", sub_b, event.to_value()]).to_string();
    let out = m.socket_message(NOSTR, &frame, 1_500);
    let got = blobs(&out.events);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, b, "it arrives on mailbox b");
    // The same event twice is one blob; an event for a subscription we never made is nothing.
    assert!(blobs(&m.socket_message(NOSTR, &frame, 1_600).events).is_empty());
    let stranger = json!(["EVENT", "pc-unknown", event.to_value()]).to_string();
    assert!(blobs(&m.socket_message(NOSTR, &stranger, 1_700).events).is_empty());
}

#[test]
fn reconnect_recovers_older_and_same_time_items_from_each_relay() {
    const OTHER: &str = "ws://other.example";
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into(), OTHER.into()],
        ..Default::default()
    });
    let mailbox = mailbox_for("a");
    m.subscribe(&mailbox, 0);
    m.socket_opened(RELAY, 1);
    m.socket_opened(OTHER, 1);
    let (first, missed, older) = (envelope(), envelope(), envelope());
    let frame = |blob: &SealedBlob, ts| {
        json!({ "op": "event", "mailbox": mailbox, "id": blob.iv, "blob": blob.encode(), "ts": ts })
            .to_string()
    };
    assert_eq!(
        m.socket_message(RELAY, &frame(&first, 500), 2).events.len(),
        1
    );
    m.socket_closed(RELAY, 3);
    m.socket_closed(OTHER, 3);
    assert!(m
        .socket_message(RELAY, &frame(&missed, 500), 4)
        .events
        .is_empty());
    m.tick(40_000);
    for url in [RELAY, OTHER] {
        let action = m.socket_opened(url, 40_001);
        let expected = json!({ "op": "sub", "mailbox": mailbox, "since": 0 });
        assert_eq!(sends(&action.actions, url), [expected.to_string()]);
    }
    // A fresh socket's replay is passed on again (the engine drops true repeats, and retries what it could not handle
    // before); within one socket a repeat is still one blob.
    assert_eq!(
        m.socket_message(RELAY, &frame(&first, 500), 40_002)
            .events
            .len(),
        1
    );
    assert!(m
        .socket_message(RELAY, &frame(&first, 500), 40_002)
        .events
        .is_empty());
    assert_eq!(
        m.socket_message(RELAY, &frame(&missed, 500), 40_003)
            .events
            .len(),
        1
    );
    assert_eq!(
        m.socket_message(OTHER, &frame(&older, 400), 40_004)
            .events
            .len(),
        1
    );
}

#[test]
fn rotated_mailboxes_free_slots_even_on_a_legacy_relay() {
    for confirms_unsubscribe in [true, false] {
        let mut m = SignalingMux::new(&MuxConfig {
            relays: vec![RELAY.into()],
            ..Default::default()
        });
        m.subscribe("keep", 0);
        m.socket_opened(RELAY, 1);
        for i in 0..19 {
            let mailbox = format!("temporary-{i}");
            m.subscribe(&mailbox, 2);
            let out = m.unsubscribe(&mailbox);
            assert_eq!(
                sends(&out.actions, RELAY),
                [json!({ "op": "unsub", "mailbox": mailbox }).to_string()]
            );
            if confirms_unsubscribe {
                m.socket_message(
                    RELAY,
                    &json!({ "op": "unsubscribed", "mailbox": mailbox }).to_string(),
                    3,
                );
            }
        }
        let next = m.subscribe("next", 4);
        if confirms_unsubscribe {
            assert_eq!(sends(&next.actions, RELAY).len(), 1);
        } else {
            assert_eq!(
                next.actions,
                [
                    Action::Close { url: RELAY.into() },
                    Action::Connect { url: RELAY.into() }
                ]
            );
            assert_eq!(sends(&m.socket_opened(RELAY, 5).actions, RELAY).len(), 2);
        }
    }
}

#[test]
fn nostr_put_waits_for_the_matching_acknowledgement() {
    let mut m = mux();
    let mut rng = SeededEntropy::new("nostr put");
    let mailbox = mailbox_for("a");
    m.subscribe(&mailbox, 0);
    m.socket_opened(NOSTR, 1);
    for accepted in [true, false] {
        let out = m
            .put(
                PutRequest {
                    mailbox: &mailbox,
                    blob: &blob("content"),
                    kind: PutKind::Msg,
                    ttl_sec: 60,
                    put_id: "local-id",
                },
                2,
                &mut rng,
            )
            .unwrap();
        let frame: Value = serde_json::from_str(&sends(&out.actions, NOSTR)[0]).unwrap();
        assert!(out.events.is_empty());
        assert!(m
            .socket_message(NOSTR, r#"["OK","unknown",true,""]"#, 3)
            .events
            .is_empty());
        let ack = json!(["OK", frame[1]["id"], accepted, "blocked: relay policy"]).to_string();
        let out = m.socket_message(NOSTR, &ack, 4);
        let expected = if accepted {
            MuxEvent::PutOk {
                put_id: "local-id".into(),
            }
        } else {
            MuxEvent::PutFailed {
                put_id: "local-id".into(),
                reason: "blocked: relay policy".into(),
            }
        };
        assert_eq!(out.events, [expected]);
        assert!(m.socket_message(NOSTR, &ack, 5).events.is_empty());
    }
}

#[test]
fn every_anonymous_envelope_gets_through_and_only_a_real_copy_is_dropped() {
    // The bug that dropped every envelope after the first: they all have an empty signature.
    let mut m = mux();
    let a = mailbox_for("a");
    m.subscribe(&a, 0);
    m.socket_opened(RELAY, 1);
    let (one, two, three) = (envelope(), envelope(), envelope());
    let frame = |e: &SealedBlob| {
        json!({ "op": "event", "mailbox": a, "id": e.iv, "blob": e.encode(), "ts": 1 }).to_string()
    };
    let mut got = Vec::new();
    for e in [&one, &two, &three, &two] {
        got.extend(blobs(&m.socket_message(RELAY, &frame(e), 2).events));
    }
    assert_eq!(
        got.iter().map(|(_, iv)| iv.clone()).collect::<Vec<_>>(),
        [one.iv.clone(), two.iv.clone(), three.iv.clone()]
    );
}

#[test]
fn live_put_can_retry_when_no_one_is_listening() {
    let mut m = mux();
    let mut rng = SeededEntropy::new("live put retry");
    let mailbox = mailbox_for("friend");
    let blob = blob("offer");
    m.subscribe("own", 0);
    m.socket_opened(RELAY, 1);

    let mut put = |m: &mut SignalingMux, kind, id, time| {
        m.put(
            PutRequest {
                mailbox: &mailbox,
                blob: &blob,
                kind,
                ttl_sec: 60,
                put_id: id,
            },
            time,
            &mut rng,
        )
        .unwrap()
    };
    assert_eq!(
        sends(&put(&mut m, PutKind::Sig, "live", 2).actions, RELAY).len(),
        1
    );
    let zero = r#"{"op":"ok","id":"live","delivered":0}"#;
    assert!(matches!(
        m.socket_message(RELAY, zero, 3).events.as_slice(),
        [MuxEvent::PutFailed { put_id, .. }] if put_id == "live"
    ));

    // The adapters retry with the same put ID after the backoff.
    assert_eq!(
        sends(&put(&mut m, PutKind::Sig, "live", 3_003).actions, RELAY).len(),
        1
    );
    let heard = r#"{"op":"ok","id":"live","delivered":1}"#;
    assert_eq!(
        m.socket_message(RELAY, heard, 3_004).events,
        [MuxEvent::PutOk {
            put_id: "live".into()
        }]
    );

    put(&mut m, PutKind::Msg, "stored", 3_005);
    let stored = r#"{"op":"ok","id":"stored","delivered":0}"#;
    assert_eq!(
        m.socket_message(RELAY, stored, 3_006).events,
        [MuxEvent::PutOk {
            put_id: "stored".into()
        }]
    );

    put(&mut m, PutKind::Sig, "legacy", 3_007);
    let legacy = r#"{"op":"ok","id":"legacy"}"#;
    assert_eq!(
        m.socket_message(RELAY, legacy, 3_008).events,
        [MuxEvent::PutOk {
            put_id: "legacy".into()
        }]
    );
}

#[test]
fn a_put_is_taken_when_any_relay_takes_it_and_failed_only_when_all_refuse() {
    let mut rng = SeededEntropy::new("put");
    let mut m = SignalingMux::new(&MuxConfig {
        nostr: vec![],
        relays: vec![RELAY.into(), "ws://other.example".into()],
    });
    let a = mailbox_for("a");
    m.subscribe(&a, 0);
    m.socket_opened(RELAY, 1);
    m.socket_opened("ws://other.example", 1);
    let out = m
        .put(
            PutRequest {
                mailbox: &a,
                blob: &blob("p"),
                kind: PutKind::Sig,
                ttl_sec: 60,
                put_id: "p1",
            },
            2,
            &mut rng,
        )
        .unwrap();
    assert_eq!(sends(&out.actions, RELAY).len(), 1);
    assert!(out.events.is_empty(), "nothing is known yet");
    // One relay without listeners does not fail a live put that reached another relay.
    let refused = m.socket_message(
        RELAY,
        &json!({ "op": "ok", "id": "p1", "delivered": 0 }).to_string(),
        3,
    );
    assert!(refused.events.is_empty());
    let taken = m.socket_message(
        "ws://other.example",
        &json!({ "op": "ok", "id": "p1", "delivered": 1 }).to_string(),
        4,
    );
    assert_eq!(
        taken.events,
        vec![MuxEvent::PutOk {
            put_id: "p1".into()
        }]
    );

    // Both refuse: one failure, with the first reason.
    m.put(
        PutRequest {
            mailbox: &a,
            blob: &blob("q"),
            kind: PutKind::Msg,
            ttl_sec: 60,
            put_id: "p2",
        },
        5,
        &mut rng,
    )
    .unwrap();
    m.socket_message(
        RELAY,
        &json!({ "op": "err", "id": "p2", "reason": "relay full" }).to_string(),
        6,
    );
    let failed = m.socket_message(
        "ws://other.example",
        &json!({ "op": "err", "id": "p2", "reason": "rate limited" }).to_string(),
        7,
    );
    assert_eq!(
        failed.events,
        vec![MuxEvent::PutFailed {
            put_id: "p2".into(),
            reason: "relay full".into()
        }]
    );
}

#[test]
fn a_put_nobody_answers_fails_and_with_no_relay_open_fails_at_once() {
    let mut rng = SeededEntropy::new("put2");
    let mut m = mux();
    let a = mailbox_for("a");
    m.subscribe(&a, 0);
    let none = m
        .put(
            PutRequest {
                mailbox: &a,
                blob: &blob("p"),
                kind: PutKind::Sig,
                ttl_sec: 60,
                put_id: "x",
            },
            1,
            &mut rng,
        )
        .unwrap();
    assert!(matches!(none.events[..], [MuxEvent::PutFailed { .. }]));
    m.socket_opened(RELAY, 2);
    // Only the PrivCord relay is open and it never answers.
    m.put(
        PutRequest {
            mailbox: &a,
            blob: &blob("p"),
            kind: PutKind::Sig,
            ttl_sec: 60,
            put_id: "y",
        },
        3,
        &mut rng,
    )
    .unwrap();
    let late = m.tick(3 + 9_000);
    assert!(late
        .events
        .iter()
        .any(|e| matches!(e, MuxEvent::PutFailed { put_id, .. } if put_id == "y")));
}

#[test]
fn a_silent_link_is_pinged_then_replaced_and_a_woken_machine_replaces_all_at_once() {
    let mut m = mux();
    m.subscribe(&mailbox_for("a"), 0);
    open_both(&mut m, 0);
    let ping = m.tick(21_000).actions;
    assert!(ping
        .iter()
        .any(|a| matches!(a, Action::Ping { url } if url == RELAY)));
    // Nothing came back at all: dead after 55 seconds, closed, and connected again after the backoff.
    let dead = m.tick(56_000).actions;
    assert!(dead
        .iter()
        .any(|a| matches!(a, Action::Close { url } if url == RELAY)));
    assert_eq!(m.status(), SignalingStatus::Error);
    // After the backoff it connects again.
    assert_eq!(connects(&m.tick(58_000).actions).len(), 2);
}

#[test]
fn an_answering_link_is_kept_and_waking_from_sleep_reconnects_every_link_at_once() {
    let mut m = mux();
    m.subscribe(&mailbox_for("a"), 0);
    open_both(&mut m, 0);
    for t in [20_000, 40_000, 60_000, 80_000] {
        m.socket_alive(RELAY, t - 1);
        m.socket_alive(NOSTR, t - 1);
        let out = m.tick(t).actions;
        assert!(
            !out.iter().any(|a| matches!(a, Action::Close { .. })),
            "kept at {t}"
        );
    }
    let woke = m.suspect_all(100_000);
    let closed = woke
        .actions
        .iter()
        .filter(|a| matches!(a, Action::Close { .. }))
        .count();
    assert_eq!(closed, 2);
    // Connected again straight away (no backoff, it is not the relay's fault).
    assert_eq!(connects(&m.tick(100_001).actions).len(), 2);
}

#[test]
fn nothing_connects_until_there_is_a_mailbox_and_stop_closes_everything() {
    let mut m = mux();
    assert!(connects(&m.tick(1).actions).is_empty());
    assert_eq!(m.status(), SignalingStatus::Error);
    m.subscribe(&mailbox_for("a"), 2);
    open_both(&mut m, 3);
    let out = m.stop();
    assert_eq!(
        out.actions
            .iter()
            .filter(|a| matches!(a, Action::Close { .. }))
            .count(),
        2
    );
    assert_eq!(m.status(), SignalingStatus::Idle);
}

#[test]
fn waiting_subscriptions_fill_slots_and_can_be_cancelled() {
    let mut m = SignalingMux::new(&MuxConfig {
        nostr: vec![NOSTR.into()],
        ..Default::default()
    });
    for i in 0..MAX_MAILBOXES {
        m.subscribe(&format!("active-{i}"), 0);
    }
    m.socket_opened(NOSTR, 1);
    assert!(m.subscribe("cancelled", 2).actions.is_empty());
    assert!(m.subscribe("next", 2).actions.is_empty());
    assert!(m.subscribe("next", 2).actions.is_empty());
    assert!(m.subscribe("later", 2).actions.is_empty());
    m.unsubscribe("cancelled");
    m.unsubscribe("active-0");
    let actions = m.tick(3).actions;
    let requests = sends(&actions, NOSTR);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("next"));
    assert_eq!(m.mailboxes().len(), MAX_MAILBOXES);

    m.unsubscribe("active-1");
    let requests = sends(&m.tick(4).actions, NOSTR);
    assert_eq!(requests.len(), 1);
    assert!(requests[0].contains("later"));
}

// ---- what a client must do when a server pushes back ----

/// The times the mux asks for a new connection to `url` over a run of connect / open / drop cycles that never get anywhere.
fn retry_delays_when_the_server_drops_us_at_once(cycles: usize) -> Vec<i64> {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let mailbox = mailbox_for("flap");
    let mut now = 0;
    let mut first = m.subscribe(&mailbox, now).actions;
    let mut delays = Vec::new();
    for _ in 0..cycles {
        assert_eq!(connects(&first), [RELAY], "the mux asks to connect");
        // The socket opens, and the server closes it straight away (a full server, a revoked token).
        m.socket_opened(RELAY, now);
        now += 50;
        m.socket_closed(RELAY, now);
        // How long until it tries again?
        let dropped_at = now;
        first = Vec::new();
        while first.is_empty() {
            now += 100;
            first = m.tick(now).actions;
            assert!(now - dropped_at < 120_000, "it never tries again");
        }
        delays.push(now - dropped_at);
    }
    delays
}

#[test]
fn a_server_that_drops_us_the_moment_we_connect_is_not_hammered_once_a_second() {
    let delays = retry_delays_when_the_server_drops_us_at_once(7);
    // A link that has not stayed up has not earned a fresh start: the wait grows to its ceiling (30 s).
    assert!(delays[0] <= 1_200, "{delays:?}");
    assert!(
        delays[3] >= 7_000,
        "after four quick drops the wait is long: {delays:?}"
    );
    assert!(delays[6] >= 25_000, "and reaches the ceiling: {delays:?}");
}

#[test]
fn a_link_that_stayed_up_starts_over_with_a_short_wait() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let mailbox = mailbox_for("steady");
    m.subscribe(&mailbox, 0);
    // Several quick failures first.
    let mut now = 0;
    for _ in 0..4 {
        m.socket_opened(RELAY, now);
        now += 10;
        m.socket_closed(RELAY, now);
        now += 40_000;
        m.tick(now);
    }
    // Then a connection that lasts a good while (the link answers pings, so it is kept).
    m.socket_opened(RELAY, now);
    for _ in 0..10 {
        now += 10_000;
        m.socket_alive(RELAY, now);
        m.tick(now);
    }
    m.socket_closed(RELAY, now);
    let dropped_at = now;
    let mut retried_after = None;
    for _ in 0..400 {
        now += 100;
        if !m.tick(now).actions.is_empty() {
            retried_after = Some(now - dropped_at);
            break;
        }
    }
    assert!(retried_after.unwrap() <= 1_200, "{retried_after:?}");
}

/// Android leaves liveness to OkHttp, so nothing asks for a tick while a link is up: a link that stayed up for an hour
/// still earns a fresh start when it drops, instead of waiting out the backoff of failures from long before.
#[test]
fn a_link_that_stayed_up_starts_over_even_when_nothing_ticked_meanwhile() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    })
    .with_transport_liveness();
    m.subscribe(&mailbox_for("quiet"), 0);
    let mut now = 0;
    for _ in 0..5 {
        m.socket_opened(RELAY, now);
        now += 10;
        m.socket_closed(RELAY, now);
        now += 40_000;
        m.tick(now);
    }
    m.socket_opened(RELAY, now);
    assert_eq!(m.next_tick_at(), None, "an open link asks for no tick here");
    now += 3_600_000;
    m.socket_closed(RELAY, now);
    let retry = m.next_tick_at().unwrap();
    assert!(retry - now <= 1_250, "waited {} ms", retry - now);
}

#[test]
fn a_subscription_the_relay_refuses_is_asked_again_later() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let (a, b) = (mailbox_for("a"), mailbox_for("b"));
    m.subscribe(&a, 0);
    m.subscribe(&b, 0);
    m.socket_opened(RELAY, 1);
    // The relay is busy and says so for `b` (the refusal names the mailbox, and says when to come back).
    let refusal = json!({ "op": "err", "reason": "rate limited", "mailbox": b, "retry_ms": 4_000 });
    assert!(m
        .socket_message(RELAY, &refusal.to_string(), 100)
        .events
        .is_empty());
    // Not at once.
    assert!(sends(&m.tick(2_000).actions, RELAY).is_empty());
    // After the time the relay gave, `b` (and only `b`) is asked for again.
    let again = sends(&m.tick(4_200).actions, RELAY);
    assert_eq!(again.len(), 1, "{again:?}");
    let frame: Value = serde_json::from_str(&again[0]).unwrap();
    assert_eq!(frame["op"], "sub");
    assert_eq!(frame["mailbox"], b);
    // A refusal that says nothing about when waits a little, and a second refusal waits longer than the first.
    let first = json!({ "op": "err", "reason": "busy", "mailbox": a });
    m.socket_message(RELAY, &first.to_string(), 5_000);
    assert!(sends(&m.tick(5_500).actions, RELAY).is_empty());
    assert_eq!(sends(&m.tick(7_100).actions, RELAY).len(), 1);
    m.socket_message(RELAY, &first.to_string(), 7_200);
    assert!(
        sends(&m.tick(10_000).actions, RELAY).is_empty(),
        "longer the second time"
    );
    assert_eq!(sends(&m.tick(11_400).actions, RELAY).len(), 1);
    // Once the relay confirms it, nothing more is asked.
    let ok = json!({ "op": "ok", "mailbox": a });
    m.socket_message(RELAY, &ok.to_string(), 11_500);
    assert!(sends(&m.tick(60_000).actions, RELAY).is_empty());
}

#[test]
fn a_refusal_for_a_mailbox_we_stopped_listening_to_is_ignored() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let a = mailbox_for("gone");
    m.subscribe(&a, 0);
    m.socket_opened(RELAY, 1);
    m.unsubscribe(&a);
    let refusal = json!({ "op": "err", "reason": "rate limited", "mailbox": a });
    m.socket_message(RELAY, &refusal.to_string(), 10);
    assert!(sends(&m.tick(60_000).actions, RELAY).is_empty());
}

#[test]
fn a_refused_login_waits_minutes_not_seconds_and_a_busy_server_waits_a_minute() {
    for (status, shortest, longest) in [
        (401u16, 300_000, 310_000),
        (403, 300_000, 310_000),
        (429, 60_000, 70_000),
        (503, 60_000, 70_000),
    ] {
        let mut m = SignalingMux::new(&MuxConfig {
            relays: vec![RELAY.into()],
            ..Default::default()
        });
        m.subscribe(&mailbox_for("x"), 0);
        m.socket_refused(RELAY, status, 1_000);
        let mut when = None;
        let mut now = 1_000;
        while now < 400_000 {
            now += 1_000;
            if !connects(&m.tick(now).actions).is_empty() {
                when = Some(now - 1_000);
                break;
            }
        }
        let waited = when.unwrap_or(i64::MAX);
        assert!(
            (shortest..=longest).contains(&waited),
            "HTTP {status}: waited {waited} ms"
        );
    }
    // Any other failure keeps the ordinary short backoff.
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    m.subscribe(&mailbox_for("x"), 0);
    m.socket_refused(RELAY, 502, 1_000);
    // A second, plus up to a quarter of it spread between clients.
    assert!(!connects(&m.tick(2_300).actions).is_empty());
}

#[test]
fn a_nostr_relay_that_closes_our_subscription_is_asked_again_later() {
    let mut m = mux();
    let a = mailbox_for("closed");
    m.subscribe(&a, 0);
    m.socket_opened(NOSTR, 1_000);
    let sub_id = privcord_crypto::kdf::sha256_hex(a.as_bytes());
    let closed = json!(["CLOSED", sub_id, "rate-limited: slow down"]);
    m.socket_message(NOSTR, &closed.to_string(), 2_000);
    assert!(sends(&m.tick(3_000).actions, NOSTR).is_empty());
    let again = sends(&m.tick(5_000).actions, NOSTR);
    assert_eq!(again.len(), 1, "{again:?}");
    assert!(again[0].starts_with("[\"REQ\""), "{}", again[0]);
}

#[test]
fn a_relay_that_says_it_holds_no_more_subscriptions_is_not_asked_every_half_minute() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let a = mailbox_for("over");
    m.subscribe(&a, 0);
    m.socket_opened(RELAY, 1);
    let refusal = json!({ "op": "err", "reason": "too many subscriptions", "mailbox": a });
    m.socket_message(RELAY, &refusal.to_string(), 100);
    let mut now = 100;
    while now < 280_000 {
        now += 20_000;
        m.socket_alive(RELAY, now);
        assert!(
            sends(&m.tick(now).actions, RELAY).is_empty(),
            "asked again at {now}"
        );
    }
    now = 301_000;
    m.socket_alive(RELAY, now);
    assert_eq!(sends(&m.tick(now).actions, RELAY).len(), 1);
}

fn event_frame_at(mailbox: &str, b: &SealedBlob, ts: i64) -> String {
    json!({ "op": "event", "mailbox": mailbox, "id": b.iv, "blob": b.encode(), "ts": ts })
        .to_string()
}

#[test]
fn a_reconnect_asks_only_for_what_is_newer_than_what_was_safely_received() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let mailbox = mailbox_for("cursor");
    m.subscribe(&mailbox, 0);
    m.socket_opened(RELAY, 1);
    let (old, live, later) = (envelope(), envelope(), envelope());
    // A live item overtakes the stored one while the replay is still arriving: neither gives a position yet.
    m.socket_message(RELAY, &event_frame_at(&mailbox, &live, 90_000), 2);
    m.socket_message(RELAY, &event_frame_at(&mailbox, &old, 50_000), 3);
    // The relay is done replaying: now 90 000 is safe, because the stored items are all in hand.
    m.socket_message(
        RELAY,
        &json!({ "op": "ok", "mailbox": mailbox }).to_string(),
        4,
    );
    m.socket_message(RELAY, &event_frame_at(&mailbox, &later, 120_000), 5);
    // A frame the client cannot decode must not move the replay position.
    let malformed =
        json!({ "op": "event", "mailbox": mailbox, "id": "bad", "blob": "invalid", "ts": 900_000 });
    assert!(m
        .socket_message(RELAY, &malformed.to_string(), 5)
        .events
        .is_empty());
    m.socket_closed(RELAY, 6);
    m.tick(40_000);
    let frame = sends(&m.socket_opened(RELAY, 40_001).actions, RELAY);
    let frame: Value = serde_json::from_str(&frame[0]).unwrap();
    assert_eq!(frame["since"], 120_000 - 5_000);
}

#[test]
fn a_drop_in_the_middle_of_a_replay_does_not_skip_what_had_not_arrived() {
    let mut m = SignalingMux::new(&MuxConfig {
        relays: vec![RELAY.into()],
        ..Default::default()
    });
    let mailbox = mailbox_for("midreplay");
    m.subscribe(&mailbox, 0);
    m.socket_opened(RELAY, 1);
    // A live item (newest) arrives before the older stored ones, then the socket drops before the "ok".
    m.socket_message(RELAY, &event_frame_at(&mailbox, &envelope(), 900_000), 2);
    m.socket_closed(RELAY, 3);
    m.tick(40_000);
    let frame = sends(&m.socket_opened(RELAY, 40_001).actions, RELAY);
    let frame: Value = serde_json::from_str(&frame[0]).unwrap();
    assert_eq!(
        frame["since"], 0,
        "the stored items may not all have arrived"
    );
}

#[test]
fn native_socket_adapters_only_need_a_timer_for_actual_relay_work() {
    let url = "wss://relay.example.test";
    let mut mux = SignalingMux::new(&MuxConfig {
        relays: vec![url.into()],
        nostr: vec![],
    })
    .with_transport_liveness();
    assert_eq!(mux.next_tick_at(), None);
    assert!(!mux.subscribe("mailbox", 1000).actions.is_empty());
    mux.socket_opened(url, 1000);
    assert_eq!(mux.next_tick_at(), None);

    mux.socket_closed(url, 2000);
    let retry = mux.next_tick_at().unwrap();
    assert!(retry > 2000);
    assert!(mux.tick(retry - 1).actions.is_empty());
    assert!(!mux.tick(retry).actions.is_empty());
    mux.socket_opened(url, retry);
    assert_eq!(mux.next_tick_at(), None);
    mux.suspect_all(retry + 1000);
    assert_eq!(mux.next_tick_at(), Some(retry + 1000));
    mux.unsubscribe("mailbox");
    assert_eq!(mux.next_tick_at(), None);
}

#[test]
fn network_change_wakes_disconnected_relays_and_respects_refusals() {
    let mut m = mux();
    let now = 50_000;
    m.subscribe("mailbox", now);
    m.socket_closed(RELAY, now);
    m.socket_refused(NOSTR, 429, now);
    assert!(connects(&m.tick(now).actions).is_empty());
    m.suspect_all(now);
    assert_eq!(connects(&m.tick(now).actions), vec![RELAY]);
}

#[test]
fn clients_that_lose_a_relay_together_do_not_all_return_at_the_same_instant() {
    // Each client noticed the drop at its own millisecond: the return times must differ, and stay within a quarter more.
    let mut returns = std::collections::BTreeSet::new();
    for noticed in [10_000, 10_137, 10_251, 10_499, 10_873] {
        let mut m = SignalingMux::new(&MuxConfig {
            relays: vec![RELAY.into()],
            ..Default::default()
        });
        m.subscribe(&mailbox_for("x"), 0);
        m.socket_closed(RELAY, noticed);
        let mut now = noticed;
        let back = loop {
            now += 1;
            if !connects(&m.tick(now).actions).is_empty() {
                break now - noticed;
            }
            assert!(now < noticed + 5_000, "never came back");
        };
        assert!((1_000..=1_250).contains(&back), "came back after {back} ms");
        returns.insert(back);
    }
    assert!(
        returns.len() > 1,
        "all returned after the same wait: {returns:?}"
    );
}

#[test]
fn hung_socket_opens_have_a_deadline_even_with_native_pings() {
    let mut m = mux().with_transport_liveness();
    m.subscribe("mailbox", 100);
    assert_eq!(m.next_tick_at(), Some(30_100));
    let expired = m.tick(30_100);
    assert_eq!(
        expired
            .actions
            .iter()
            .filter(|a| matches!(a, Action::Close { .. }))
            .count(),
        2
    );
    assert_eq!(connects(&m.tick(40_000).actions).len(), 2);
}
