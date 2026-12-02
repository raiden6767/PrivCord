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
                kind: PutKind::Msg,
                ttl_sec: 60,
                put_id: "p1",
            },
            2,
            &mut rng,
        )
        .unwrap();
    assert_eq!(sends(&out.actions, RELAY).len(), 1);
    assert!(out.events.is_empty(), "nothing is known yet");
    // The first refusal is not the answer; the second relay takes it.
    let refused = m.socket_message(
        RELAY,
        &json!({ "op": "err", "id": "p1", "reason": "mailbox full" }).to_string(),
        3,
    );
    assert!(refused.events.is_empty());
    let taken = m.socket_message(
        "ws://other.example",
        &json!({ "op": "ok", "id": "p1" }).to_string(),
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
