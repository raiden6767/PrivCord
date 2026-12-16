//! Linked play (binary game channels) through two engines with fake radios
//! and a fake signaling service. The platform's part — creating channels on
//! a live WebRTC connection after renegotiation — is played by the test:
//! fake descriptions go through the real sealed signaling, and the test
//! reports the channels open, exactly as an adapter will.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::rng::SeededEntropy;
use privcord_domain::{
    privacy::ContactTrust,
    signaling::PutKind,
    state::{ConnectionPath, ConnectionState},
    ConversationId, UserId,
};
use privcord_engine::SignalMessage;
use privcord_engine::{Core, EngineEvent, EventStream, GameFailReason, GameOpenAction, Ports};
use privcord_ports::testing::{
    FakeClock, MemorySecureStore, MemoryStorage, RecordingNotifier, RecordingTransport, SignalOp,
};
use std::sync::Arc;

struct Node {
    core: Core,
    transport: Arc<RecordingTransport>,
    clock: Arc<FakeClock>,
    events: EventStream,
    uid: UserId,
}

fn node(seed: &str, clock: &Arc<FakeClock>) -> Node {
    let (storage, secure, transport) = (
        MemoryStorage::new(),
        MemorySecureStore::new(),
        RecordingTransport::new(),
    );
    let mut core = Core::new(Ports {
        storage: storage.clone(),
        secure: secure.clone(),
        transport: transport.clone(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new(seed)),
    })
    .unwrap();
    let events = core.subscribe();
    core.create_identity().unwrap();
    let uid = core.own_uid().unwrap().clone();
    Node {
        core,
        transport,
        clock: clock.clone(),
        events,
        uid,
    }
}

fn befriend(a: &mut Node, b: &mut Node) {
    let (ac, bc) = (
        a.core.own_card(Some("A")).unwrap(),
        b.core.own_card(Some("B")).unwrap(),
    );
    a.core.add_contact(&bc, ContactTrust::Verified).unwrap();
    b.core.add_contact(&ac, ContactTrust::Verified).unwrap();
}

fn pump(a: &mut Node, b: &mut Node) {
    loop {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            return;
        }
        for (_, f) in fa {
            b.core.frame_received(&a.uid, &f);
        }
        for (_, f) in fb {
            a.core.frame_received(&b.uid, &f);
        }
    }
}

fn connect(a: &mut Node, b: &mut Node) {
    a.transport.set_connected(&b.uid, true);
    b.transport.set_connected(&a.uid, true);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    a.core.link_up(&b.uid, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&a.uid, ConnectionPath::DirectLan).unwrap();
    pump(a, b);
}

fn pass_time(a: &mut Node, b: &mut Node, ms: i64) {
    let mut left = ms;
    while left > 0 {
        let step = left.min(2_000);
        a.clock.advance(step);
        left -= step;
        a.core.tick();
        b.core.tick();
        pump(a, b);
    }
}

fn drain_events(n: &mut Node) -> Vec<EngineEvent> {
    let mut out = Vec::new();
    while let Ok((_, e)) = n.events.try_recv() {
        out.push(e);
    }
    out
}

fn put_blobs(n: &Node) -> Vec<(String, String, PutKind)> {
    n.transport
        .drain_signals()
        .into_iter()
        .filter_map(|o| match o {
            SignalOp::Put {
                mailbox,
                blob,
                kind,
                ..
            } => Some((mailbox, blob, kind)),
            _ => None,
        })
        .collect()
}

/// The two nodes as (initiator, answerer): the lower uid offers.
fn sides<'a>(a: &'a mut Node, b: &'a mut Node) -> (&'a mut Node, &'a mut Node) {
    if a.uid.as_str() < b.uid.as_str() {
        (a, b)
    } else {
        (b, a)
    }
}

/// Play the platform's part of the renegotiation: the initiator asks to
/// open, fake descriptions travel sealed, and both sides report their game
/// channels open.
fn negotiate(initiator: &mut Node, answerer: &mut Node) {
    assert_eq!(
        answerer.core.open_game(&initiator.uid).unwrap(),
        GameOpenAction::WaitForPeer
    );
    assert_eq!(
        initiator.core.open_game(&answerer.uid).unwrap(),
        GameOpenAction::OfferRenegotiation
    );
    initiator.transport.drain_signals();
    initiator
        .core
        .send_signal(
            &answerer.uid,
            &SignalMessage::RenegotiateOffer("v=0 roffer".into()),
        )
        .unwrap();
    let puts = put_blobs(initiator);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].2, PutKind::Sig);
    answerer.core.signal_blob(&puts[0].0, &puts[0].1);
    assert!(drain_events(answerer).iter().any(|e| matches!(
        e,
        EngineEvent::SignalReceived {
            message: SignalMessage::RenegotiateOffer(s), ..
        } if s == "v=0 roffer"
    )));

    answerer.transport.drain_signals();
    answerer
        .core
        .send_signal(
            &initiator.uid,
            &SignalMessage::RenegotiateAnswer("v=0 roanswer".into()),
        )
        .unwrap();
    let back = put_blobs(answerer);
    assert_eq!(back.len(), 1);
    initiator.core.signal_blob(&back[0].0, &back[0].1);
    assert!(drain_events(initiator).iter().any(|e| matches!(
        e,
        EngineEvent::SignalReceived {
            message: SignalMessage::RenegotiateAnswer(s), ..
        } if s == "v=0 roanswer"
    )));

    let (iu, au) = (initiator.uid.clone(), answerer.uid.clone());
    for n in [&mut *initiator, &mut *answerer] {
        let peer = if n.uid == iu { &au } else { &iu };
        n.core.game_channel_open(peer, true);
        n.core.game_channel_open(peer, false);
    }
}

fn pump_binary(from: &mut Node, to: &mut Node) {
    for (peer, reliable, bytes) in from.transport.drain_binary() {
        assert_eq!(peer, to.uid);
        to.core.game_bytes_received(&from.uid, reliable, &bytes);
    }
}

fn state_of(n: &Node, who: &UserId) -> ConnectionState {
    n.core
        .snapshot()
        .contacts
        .iter()
        .find(|c| &c.uid == who)
        .unwrap()
        .connection
}

fn texts(n: &Node, with: &UserId) -> Vec<String> {
    n.core
        .snapshot()
        .messages
        .into_iter()
        .find(|(c, _)| c == &ConversationId::Direct(with.clone()))
        .map(|(_, v)| v.into_iter().map(|m| m.text).collect())
        .unwrap_or_default()
}

#[test]
fn linked_play_flows_on_both_game_channels_and_chat_is_untouched() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    // Both sides announced game support during link-up, inside PQ.
    assert!(drain_events(&mut a)
        .iter()
        .any(|e| matches!(e, EngineEvent::GameCaps { .. })));
    assert!(drain_events(&mut b)
        .iter()
        .any(|e| matches!(e, EngineEvent::GameCaps { .. })));

    let (initiator, answerer) = sides(&mut a, &mut b);
    let (iu, au) = (initiator.uid.clone(), answerer.uid.clone());
    negotiate(initiator, answerer);
    assert!(drain_events(initiator)
        .iter()
        .any(|e| matches!(e, EngineEvent::GameReady { peer } if *peer == au)));
    assert!(drain_events(answerer)
        .iter()
        .any(|e| matches!(e, EngineEvent::GameReady { peer } if *peer == iu)));

    // Reliable bytes one way, unordered the other; both arrive intact.
    initiator
        .core
        .send_game(&au, true, b"hello-reliable")
        .unwrap();
    pump_binary(initiator, answerer);
    assert!(drain_events(answerer).iter().any(|e| matches!(
        e,
        EngineEvent::GameBytes { reliable: true, bytes, .. } if bytes == b"hello-reliable"
    )));
    answerer.core.send_game(&iu, false, b"snapshot-7").unwrap();
    pump_binary(answerer, initiator);
    assert!(drain_events(initiator).iter().any(|e| matches!(
        e,
        EngineEvent::GameBytes { reliable: false, bytes, .. } if bytes == b"snapshot-7"
    )));

    // Chat over the same link still works as before.
    initiator.core.send_message(&au, "hi bob", None).unwrap();
    pump(initiator, answerer);
    assert_eq!(texts(answerer, &iu), vec!["hi bob".to_string()]);
    assert!(matches!(
        state_of(initiator, &au),
        ConnectionState::Connected { .. }
    ));
}

#[test]
fn a_renegotiation_offer_from_the_wrong_side_is_ignored() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let (initiator, answerer) = sides(&mut a, &mut b);
    drain_events(initiator);
    drain_events(answerer);

    // The answerer (not the initiator) tries to renegotiate: dropped.
    answerer.transport.drain_signals();
    answerer
        .core
        .send_signal(
            &initiator.uid,
            &SignalMessage::RenegotiateOffer("v=0 wrong way".into()),
        )
        .unwrap();
    let puts = put_blobs(answerer);
    assert_eq!(puts.len(), 1);
    initiator.core.signal_blob(&puts[0].0, &puts[0].1);
    assert!(drain_events(initiator)
        .iter()
        .all(|e| !matches!(e, EngineEvent::SignalReceived { .. })));
}

#[test]
fn garbage_on_the_reliable_channel_fails_the_game_not_the_chat() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let (initiator, answerer) = sides(&mut a, &mut b);
    let (iu, au) = (initiator.uid.clone(), answerer.uid.clone());
    negotiate(initiator, answerer);
    drain_events(initiator);
    drain_events(answerer);

    answerer
        .core
        .game_bytes_received(&iu, true, b"garbage-frame-bytes-1234");
    assert!(drain_events(answerer).iter().any(|e| matches!(
        e,
        EngineEvent::GameFailed { peer, reason }
            if *peer == iu && *reason == GameFailReason::CryptoMismatch
    )));

    // The chat link never noticed.
    initiator
        .core
        .send_message(&au, "still here", None)
        .unwrap();
    pump(initiator, answerer);
    assert_eq!(texts(answerer, &iu), vec!["still here".to_string()]);
    assert!(matches!(
        state_of(answerer, &iu),
        ConnectionState::Connected { .. }
    ));
}

#[test]
fn an_opening_that_never_completes_times_out() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let (initiator, answerer) = sides(&mut a, &mut b);
    assert_eq!(
        initiator.core.open_game(&answerer.uid).unwrap(),
        GameOpenAction::OfferRenegotiation
    );
    drain_events(initiator);
    // No renegotiation, no channels: 16 s of ticks fail the game only.
    pass_time(initiator, answerer, 16_000);
    assert!(drain_events(initiator).iter().any(|e| matches!(
        e,
        EngineEvent::GameFailed { reason, .. } if *reason == GameFailReason::ChannelsTimeout
    )));
}

#[test]
fn a_relink_rekeys_the_game_and_reopens_it_when_wanted() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let (initiator, answerer) = sides(&mut a, &mut b);
    let (iu, au) = (initiator.uid.clone(), answerer.uid.clone());
    negotiate(initiator, answerer);
    initiator
        .core
        .send_game(&au, true, b"first-session")
        .unwrap();
    pump_binary(initiator, answerer);
    drain_events(initiator);
    drain_events(answerer);

    // The link drops on both ends (as adapters report), then comes back.
    initiator.core.link_down(&au);
    answerer.core.link_down(&iu);
    assert!(drain_events(initiator)
        .iter()
        .any(|e| matches!(e, EngineEvent::GameClosed { .. })));
    connect(initiator, answerer);
    // The wish stood, so the initiator is asked to renegotiate again, and
    // the new session's keys carry the next match.
    assert!(drain_events(initiator).iter().any(|e| matches!(
        e,
        EngineEvent::GameRenegotiationRequested { peer } if *peer == au
    )));
    negotiate(initiator, answerer);
    initiator
        .core
        .send_game(&au, true, b"second-session")
        .unwrap();
    pump_binary(initiator, answerer);
    assert!(drain_events(answerer).iter().any(|e| matches!(
        e,
        EngineEvent::GameBytes { bytes, .. } if bytes == b"second-session"
    )));
}

fn ready_pair() -> (Node, Node) {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let (i, r) = if a.uid.as_str() < b.uid.as_str() {
        (a, b)
    } else {
        (b, a)
    };
    (i, r)
}

#[test]
fn probe_a_largest_allowed_plaintext_frame_arrives() {
    let (mut i, mut r) = ready_pair();
    let au = r.uid.clone();
    negotiate(&mut i, &mut r);
    drain_events(&mut i);
    drain_events(&mut r);
    let cap = privcord_domain::limits::MAX_GAME_FRAME_BYTES;
    // The counter and tag count against the cap, so a full-cap plaintext is refused up front.
    assert!(i.core.send_game(&au, true, &vec![7u8; cap]).is_err());
    let big = vec![7u8; cap - privcord_crypto::game_channel::FRAME_OVERHEAD];
    i.core.send_game(&au, true, &big).expect("send accepted");
    pump_binary(&mut i, &mut r);
    let ev = drain_events(&mut r);
    assert!(
        ev.iter()
            .any(|e| matches!(e, EngineEvent::GameBytes { bytes, .. } if bytes.len() == big.len())),
        "the receiver never got an accepted max-size frame"
    );
}

#[test]
fn probe_b_reliable_frame_lost_across_a_channel_close_fails_the_next_game() {
    let (mut i, mut r) = ready_pair();
    let (iu, au) = (i.uid.clone(), r.uid.clone());
    negotiate(&mut i, &mut r);
    i.core.send_game(&au, true, b"one").unwrap();
    pump_binary(&mut i, &mut r); // counter 0 delivered
    i.core.send_game(&au, true, b"two").unwrap();
    let _ = i.transport.drain_binary(); // counter 1 lost with the closing channel
    for (n, peer) in [(&mut i, &au), (&mut r, &iu)] {
        n.core.game_channel_closed(peer, true);
    }
    // The next game is asked for again (a closed game is over), then its channels open.
    for (n, peer) in [(&mut i, &au), (&mut r, &iu)] {
        n.core.open_game(peer).unwrap();
    }
    for (n, peer) in [(&mut i, &au), (&mut r, &iu)] {
        n.core.game_channel_open(peer, true);
        n.core.game_channel_open(peer, false);
    }
    drain_events(&mut i);
    drain_events(&mut r);
    i.core.send_game(&au, true, b"three").unwrap();
    pump_binary(&mut i, &mut r);
    let ev = drain_events(&mut r);
    assert!(
        ev.iter()
            .any(|e| matches!(e, EngineEvent::GameBytes { bytes, .. } if bytes == b"three")),
        "after a close and reopen the next frame was not delivered; events: {ev:?}"
    );
}

#[test]
fn a_reliable_flood_past_the_frame_budget_fails_only_the_game() {
    let (mut i, mut r) = ready_pair();
    let (iu, au) = (i.uid.clone(), r.uid.clone());
    negotiate(&mut i, &mut r);
    drain_events(&mut i);
    drain_events(&mut r);
    for _ in 0..4_100 {
        i.core.send_game(&au, true, b"x").unwrap();
    }
    // Nobody reads events during the flood: the queue fills with game bytes, yet the failure notice must still arrive.
    pump_binary(&mut i, &mut r);
    let ev = drain_events(&mut r);
    assert!(ev
        .iter()
        .any(|e| matches!(e, EngineEvent::GameFailed { peer, .. } if *peer == iu)));
    assert!(matches!(
        state_of(&r, &iu),
        ConnectionState::Connected { .. }
    ));
}

#[test]
fn channel_reports_that_arrive_after_close_do_not_bring_the_game_back() {
    let (mut i, mut r) = ready_pair();
    let au = r.uid.clone();
    negotiate(&mut i, &mut r);
    i.core.close_game(&au);
    drain_events(&mut i);
    // The platform's channel callbacks raced the close: both report open again.
    i.core.game_channel_closed(&au, true);
    i.core.game_channel_open(&au, true);
    i.core.game_channel_open(&au, false);
    assert!(drain_events(&mut i)
        .iter()
        .all(|e| !matches!(e, EngineEvent::GameReady { .. })));
    assert!(i.core.send_game(&au, true, b"x").is_err());
}

#[test]
fn a_reliable_frame_the_event_queue_drops_fails_the_game() {
    let (mut i, mut r) = ready_pair();
    let (iu, au) = (i.uid.clone(), r.uid.clone());
    negotiate(&mut i, &mut r);
    drain_events(&mut i);
    drain_events(&mut r);
    // Well under the frame budget, but nobody reads events: the reader's game queue fills and drops frames.
    for _ in 0..300 {
        i.core.send_game(&au, true, b"x").unwrap();
    }
    pump_binary(&mut i, &mut r);
    let ev = drain_events(&mut r);
    assert!(ev
        .iter()
        .any(|e| matches!(e, EngineEvent::GameFailed { peer, .. } if *peer == iu)));
}

#[test]
fn a_clock_set_back_does_not_freeze_the_frame_budget() {
    let (mut i, mut r) = ready_pair();
    let (iu, au) = (i.uid.clone(), r.uid.clone());
    negotiate(&mut i, &mut r);
    i.core.send_game(&au, false, b"x").unwrap();
    pump_binary(&mut i, &mut r);
    drain_events(&mut r);
    // The clock is corrected an hour back; play goes on at a normal pace for a minute.
    i.clock.advance(-3_600_000);
    for _ in 0..60 {
        for _ in 0..100 {
            i.core.send_game(&au, true, b"x").unwrap();
        }
        pump_binary(&mut i, &mut r);
        let ev = drain_events(&mut r);
        assert!(
            ev.iter()
                .all(|e| !matches!(e, EngineEvent::GameFailed { peer, .. } if *peer == iu)),
            "the game failed after a clock correction"
        );
        i.clock.advance(1_000);
    }
}

#[test]
fn a_game_the_friend_closed_does_not_come_back_after_a_relink() {
    let (mut i, mut r) = ready_pair();
    let (iu, au) = (i.uid.clone(), r.uid.clone());
    negotiate(&mut i, &mut r);
    // The answering side quits; its adapter closes the channels, and the offering side hears them close.
    r.core.close_game(&iu);
    i.core.game_channel_closed(&au, true);
    i.core.game_channel_closed(&au, false);
    assert!(drain_events(&mut i)
        .iter()
        .any(|e| matches!(e, EngineEvent::GameClosed { .. })));
    // The link drops and comes back: nobody asked to play again, so no renegotiation starts.
    i.core.link_down(&au);
    r.core.link_down(&iu);
    connect(&mut i, &mut r);
    assert!(drain_events(&mut i)
        .iter()
        .all(|e| !matches!(e, EngineEvent::GameRenegotiationRequested { .. })));
}
