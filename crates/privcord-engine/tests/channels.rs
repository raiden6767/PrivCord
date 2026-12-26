//! Channels and the mesh through the engine: real engines, fake radios.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::rng::SeededEntropy;
use privcord_engine::{Core, Ports};
use privcord_ports::testing::{
    FakeClock, MemorySecureStore, MemoryStorage, RecordingNotifier, RecordingTransport,
};
use std::sync::Arc;

struct Node {
    core: Core,
    transport: Arc<RecordingTransport>,
    storage: Arc<MemoryStorage>,
    secure: Arc<MemorySecureStore>,
    clock: Arc<FakeClock>,
}

fn start(
    seed: &str,
    storage: Arc<MemoryStorage>,
    secure: Arc<MemorySecureStore>,
    clock: Arc<FakeClock>,
    create: bool,
) -> Node {
    let transport = RecordingTransport::new();
    let mut core = Core::new(Ports {
        storage: storage.clone(),
        secure: secure.clone(),
        transport: transport.clone(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new(seed)),
    })
    .unwrap();
    if create {
        core.create_identity().unwrap();
    }
    Node {
        core,
        transport,
        storage,
        secure,
        clock,
    }
}

fn node(seed: &str, clock: &Arc<FakeClock>) -> Node {
    start(
        seed,
        MemoryStorage::new(),
        MemorySecureStore::new(),
        clock.clone(),
        true,
    )
}

fn channel_texts(n: &Node, name: &str) -> Vec<String> {
    let key = format!("chan:{name}");
    n.core
        .snapshot()
        .messages
        .into_iter()
        .filter(|(c, _)| c.storage_key() == key)
        .flat_map(|(_, v)| v.into_iter().map(|m| m.text))
        .collect()
}

#[test]
fn channels_are_normalised_remembered_and_can_be_left() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    assert_eq!(a.core.join_channel(" #Cafe Talk ").unwrap(), "cafe-talk");
    assert_eq!(
        a.core.join_channel("cafe-talk").unwrap(),
        "cafe-talk",
        "joining twice is harmless"
    );
    assert_eq!(
        a.core.join_channel("!!!"),
        Err(privcord_engine::ErrorCode::BadChannel)
    );
    assert_eq!(a.core.snapshot().channels, ["cafe-talk"]);
    let (storage, secure, clock2) = (a.storage.clone(), a.secure.clone(), a.clock.clone());
    let mut again = start("alice-2", storage, secure, clock2, false);
    assert_eq!(
        again.core.snapshot().channels,
        ["cafe-talk"],
        "survives a restart"
    );
    again.core.leave_channel("cafe-talk").unwrap();
    assert!(again.core.snapshot().channels.is_empty());
    assert_eq!(
        again.core.send_channel_message("cafe-talk", "hi"),
        Err(privcord_engine::ErrorCode::NotJoined)
    );
}

#[test]
fn a_message_is_carried_for_a_neighbour_who_arrives_later_and_never_stored_twice() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut other) = (
        node("alice", &clock),
        node("bob", &clock),
        node("zed", &clock),
    );
    for n in [&mut a, &mut b] {
        n.core.join_channel("town").unwrap();
    }
    other.core.join_channel("elsewhere").unwrap();
    // Alone: nobody to send to, but the message is kept and shown as sent.
    a.core
        .send_channel_message("town", "  hello town ")
        .unwrap();
    assert!(a.transport.drain_raw().is_empty());
    assert_eq!(channel_texts(&a, "town"), ["hello town"]);

    // Bob walks into range: Alice hands over what she carries.
    a.core.mesh_link_up("bob-phone").unwrap();
    let sent = a.transport.drain_raw();
    assert_eq!(sent.len(), 1);
    b.core.mesh_frame("alice-phone", &sent[0].1);
    assert_eq!(channel_texts(&b, "town"), ["hello town"]);
    // A copy arriving again (another route) changes nothing.
    b.core.mesh_frame("somebody-else", &sent[0].1);
    assert_eq!(channel_texts(&b, "town"), ["hello town"]);

    // Someone in a different channel cannot read it.
    other.core.mesh_frame("alice-phone", &sent[0].1);
    assert!(channel_texts(&other, "town").is_empty());
    assert!(other.core.snapshot().messages.is_empty());

    // Garbage and oversize frames are ignored.
    b.core.mesh_frame("x", "not json");
    b.core.mesh_frame("x", &"a".repeat(200_000));
    assert_eq!(channel_texts(&b, "town").len(), 1);

    // A link that drops loses nothing: coming back, everything is handed over again.
    a.core.mesh_link_down("bob-phone");
    a.core.mesh_link_up("bob-phone").unwrap();
    assert_eq!(a.transport.drain_raw().len(), 1);
}

#[test]
fn a_channel_also_travels_through_the_signaling_service() {
    use privcord_domain::signaling::PutKind;
    use privcord_ports::testing::SignalOp;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut bob) = (node("ann", &clock), node("bob", &clock));
    for n in [&mut ann, &mut bob] {
        n.transport.set_signaling(true);
        n.core.set_store_forward(false).unwrap(); // (messages wait on the relay by default; this test is about it being off)
        n.core.join_channel("general").unwrap();
        n.core.tick();
    }
    // Each listens on the channel's mailbox.
    let subscribed = |n: &Node| -> Vec<String> {
        n.transport
            .drain_signals()
            .into_iter()
            .filter_map(|op| match op {
                SignalOp::Subscribe(m) => Some(m),
                _ => None,
            })
            .collect()
    };
    let (ann_boxes, bob_boxes) = (subscribed(&ann), subscribed(&bob));
    let mailbox = ann_boxes
        .iter()
        .find(|m| bob_boxes.contains(m) && !m.is_empty())
        .cloned()
        .expect("both listen on the channel's mailbox");
    // Ann writes: a live copy goes to the service.
    ann.core.set_display_name("Ann").unwrap();
    ann.core
        .send_channel_message("general", "hello all")
        .unwrap();
    let puts: Vec<_> = ann
        .transport
        .drain_signals()
        .into_iter()
        .filter_map(|op| match op {
            SignalOp::Put {
                mailbox: m,
                blob,
                kind,
                ..
            } if m == mailbox => Some((blob, kind)),
            _ => None,
        })
        .collect();
    assert_eq!(
        puts.len(),
        1,
        "a live copy, and no stored copy while store-and-forward is off"
    );
    assert_eq!(puts[0].1, PutKind::Sig);
    // Bob's service delivers it: it is kept, and Ann's chosen name is remembered.
    bob.core.signal_blob(&mailbox, &puts[0].0);
    assert_eq!(channel_texts(&bob, "general"), vec!["hello all"]);
    assert!(bob
        .core
        .snapshot()
        .channel_people
        .iter()
        .any(|(_, name)| name == "Ann"));
    // The same blob arriving again (several relays) is kept once.
    bob.core.signal_blob(&mailbox, &puts[0].0);
    assert_eq!(channel_texts(&bob, "general"), vec!["hello all"]);
    // A service is configured but unreachable, and no neighbour is near: refused, nothing is stored.
    let mut lonely = node("lonely", &clock);
    lonely.transport.set_signaling(true);
    lonely.transport.set_signal_fails(true);
    lonely.core.join_channel("general").unwrap();
    assert!(lonely
        .core
        .send_channel_message("general", "anyone?")
        .is_err());
    assert!(channel_texts(&lonely, "general").is_empty());
}

#[test]
fn mesh_hops_are_remembered_per_channel_and_a_direct_link_to_the_writer_clears_them() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    for n in [&mut a, &mut b, &mut c] {
        n.core.join_channel("town").unwrap();
    }
    a.core.send_channel_message("town", "hello").unwrap();
    a.core.mesh_link_up("bob-phone").unwrap();
    let sent = a.transport.drain_raw();
    assert!(b.core.mesh_hops().is_empty());
    // From a neighbour: one hop.
    b.core.mesh_frame("alice-phone", &sent[0].1);
    assert_eq!(b.core.mesh_hops().get("chan:town"), Some(&1));
    // Passed on twice before it reached Carol: three hops (the writer sends at 7, each forwarder takes one off).
    let mut v: serde_json::Value = serde_json::from_str(&sent[0].1).unwrap();
    v["ttl"] = serde_json::json!(5);
    c.core.mesh_frame("dave-phone", &v.to_string());
    assert_eq!(c.core.mesh_hops().get("chan:town"), Some(&3));
    // Memory only: a restart forgets it.
    assert!(start(
        "bob",
        b.storage.clone(),
        b.secure.clone(),
        clock.clone(),
        false
    )
    .core
    .mesh_hops()
    .is_empty());
    // A direct link to the writer clears it.
    let (card, uid) = (
        a.core.own_card(Some("Alice")).unwrap(),
        a.core.own_uid().unwrap().clone(),
    );
    c.core
        .add_contact(&card, privcord_domain::privacy::ContactTrust::Verified)
        .unwrap();
    c.core.link_up(&uid, ConnectionPath::DirectLan).unwrap();
    assert!(c.core.mesh_hops().is_empty());
    assert_eq!(b.core.mesh_hops().len(), 1, "other engines are untouched");
}

#[test]
fn a_public_channel_keeps_only_its_newest_messages() {
    use privcord_ports::testing::SignalOp;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut bob) = (node("ann", &clock), node("bob", &clock));
    for n in [&mut ann, &mut bob] {
        n.transport.set_signaling(true);
        n.core.set_store_forward(false).unwrap();
        n.core.join_channel("town").unwrap();
    }
    let total = 2_005;
    for i in 0..total {
        clock.advance(1);
        ann.core
            .send_channel_message("town", &format!("m{i}"))
            .unwrap();
        for op in ann.transport.drain_signals() {
            if let SignalOp::Put { mailbox, blob, .. } = op {
                bob.core.signal_blob(&mailbox, &blob);
            }
        }
        if i % 50 == 0 {
            // (moves what waits for the sync log into it, as the app's ticks do: the test stays quick)
            ann.core.tick();
            bob.core.tick();
        }
    }
    let texts = channel_texts(&bob, "town");
    assert_eq!(texts.len(), 2_000);
    assert!(!texts.contains(&"m4".to_owned()));
    assert!(texts.contains(&"m5".to_owned()));
    assert!(texts.contains(&format!("m{}", total - 1)));
    use privcord_ports::Storage;
    let stored = bob
        .storage
        .messages()
        .unwrap()
        .into_iter()
        .filter(|r| r.conversation.storage_key() == "chan:town")
        .count();
    assert_eq!(stored, 2_000);
}

#[test]
fn area_post_uses_an_authenticated_webrtc_link_to_a_recent_room_author() {
    use privcord_domain::{privacy::ContactTrust, state::ConnectionPath};
    use privcord_engine::LinkSecurity;
    use privcord_ports::testing::SignalOp;

    fn link(a: &mut Node, b: &mut Node) {
        let alice = a.core.own_uid().unwrap().clone();
        let bob = b.core.own_uid().unwrap().clone();
        a.core
            .add_contact(&b.core.own_card(None).unwrap(), ContactTrust::Verified)
            .unwrap();
        b.core
            .add_contact(&a.core.own_card(None).unwrap(), ContactTrust::Verified)
            .unwrap();
        a.transport.set_connected(&bob, true);
        b.transport.set_connected(&alice, true);
        a.core
            .link_up_with(
                &bob,
                ConnectionPath::DirectNat,
                LinkSecurity::TransportEncrypted,
            )
            .unwrap();
        b.core
            .link_up_with(
                &alice,
                ConnectionPath::DirectNat,
                LinkSecurity::TransportEncrypted,
            )
            .unwrap();
        loop {
            let (from_a, from_b) = (a.transport.drain(), b.transport.drain());
            if from_a.is_empty() && from_b.is_empty() {
                break;
            }
            for (_, frame) in from_a {
                b.core.frame_received(&alice, &frame);
            }
            for (_, frame) in from_b {
                a.core.frame_received(&bob, &frame);
            }
        }
    }

    let clock = FakeClock::at(1_700_000_000_000);
    let (mut alice, mut bob, mut carol) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    for node in [&mut alice, &mut bob] {
        node.core.join_channel("area-u4pru").unwrap();
    }
    carol.core.join_channel("area-u4ps").unwrap();
    link(&mut alice, &mut bob);
    link(&mut alice, &mut carol);
    bob.transport.set_signaling(true);
    bob.core
        .send_channel_message("area-u4pru", "hello area")
        .unwrap();
    for op in bob.transport.drain_signals() {
        if let SignalOp::Put { mailbox, blob, .. } = op {
            alice.core.signal_blob(&mailbox, &blob);
        }
    }
    assert_eq!(channel_texts(&alice, "area-u4pru"), ["hello area"]);
    alice.transport.drain();
    alice.transport.drain_signals();
    clock.advance(1);
    alice
        .core
        .send_channel_message("area-u4pru", "WebRTC reply")
        .unwrap();
    let alice_uid = alice.core.own_uid().unwrap().clone();
    let bob_uid = bob.core.own_uid().unwrap().clone();
    let frames = alice.transport.drain();
    assert_eq!(frames.len(), 1);
    for (peer, frame) in frames {
        assert_eq!(peer, bob_uid);
        assert!(!frame.contains("WebRTC reply"));
        bob.core.frame_received(&alice_uid, &frame);
    }
    assert_eq!(
        channel_texts(&bob, "area-u4pru"),
        ["hello area", "WebRTC reply"]
    );
    assert!(alice.transport.drain_signals().is_empty());
    assert!(channel_texts(&carol, "area-u4ps").is_empty());
}
