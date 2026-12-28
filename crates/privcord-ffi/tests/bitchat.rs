#![allow(clippy::unwrap_used)]

use privcord_ffi::{bitchat_gatt_frames, BitChatKeyCallbacks, BitChatSession, FfiError};
use std::sync::Arc;

struct Keys(u8);

impl BitChatKeyCallbacks for Keys {
    fn load_bitchat_identity(&self) -> Option<Vec<u8>> {
        let mut material = vec![self.0; 32];
        material.extend([self.0 + 3; 32]);
        Some(material)
    }
}

#[test]
fn session_refuses_an_invalid_separate_identity() {
    assert!(matches!(
        BitChatSession::open("Alice".into(), Arc::new(Keys(0))),
        Err(FfiError::SecureStorage),
    ));
}

#[test]
fn reopening_with_the_same_sealed_material_preserves_the_public_peer_id() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let peer_id = |key| {
        let session = BitChatSession::open("Alice".into(), Arc::new(Keys(key))).unwrap();
        session.set_enabled(true).unwrap();
        session.poll_public_messages().unwrap();
        let packets = session.drain_packets();
        let now = u64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        privcord_crypto::bitchat::verify_announcement(packets.first().unwrap(), now)
            .unwrap()
            .id()
    };
    assert_eq!(peer_id(1), peer_id(1));
    assert_ne!(peer_id(1), peer_id(2));
}

#[test]
fn public_sessions_exchange_only_verified_packets_and_clear_on_disable() {
    let a = BitChatSession::open("Alice".into(), Arc::new(Keys(1))).unwrap();
    let b = BitChatSession::open("Bob".into(), Arc::new(Keys(2))).unwrap();
    assert!(a.drain_packets().is_empty());
    assert_eq!(a.send_public_text("disabled".into()), Err(FfiError::Busy));
    assert!(!b.push_packet(vec![1]));
    a.set_enabled(true).unwrap();
    b.set_enabled(true).unwrap();
    a.send_public_text("hello".into()).unwrap();
    let packets = a.drain_packets();
    assert_eq!(packets.len(), 2);
    assert!(!b.push_packet(vec![0; 8192]));
    for wire in packets {
        assert!(b.push_packet(wire.clone()));
        assert!(b.push_packet(wire));
    }
    let received = b.poll_public_messages().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received.first().unwrap().text, "hello");
    assert!(!b.drain_packets().is_empty());
    for _ in 0..64 {
        assert!(b.push_packet(vec![0]));
    }
    assert!(!b.push_packet(vec![0]));
    b.send_public_text("queued on the host".into()).unwrap();
    b.set_enabled(false).unwrap();
    assert!(b.drain_packets().is_empty());
    b.set_enabled(true).unwrap();
    assert!(b.poll_public_messages().unwrap().is_empty());
}

#[test]
fn a_full_outbound_queue_keeps_pending_packets_until_the_host_drains_them() {
    let session = BitChatSession::open("Alice".into(), Arc::new(Keys(1))).unwrap();
    session.set_enabled(true).unwrap();
    for _ in 0..63 {
        session.send_public_text("pending".into()).unwrap();
    }
    assert_eq!(
        session.send_public_text("overflow".into()),
        Err(FfiError::Busy)
    );
    // One announcement and one packet for each accepted send.
    assert_eq!(session.drain_packets().len(), 64);
    session.send_public_text("after drain".into()).unwrap();
    assert_eq!(session.drain_packets().len(), 1);
}

#[test]
fn ble_stream_preserves_signed_frames_across_split_and_coalesced_values() {
    let a = BitChatSession::open("Alice".into(), Arc::new(Keys(1))).unwrap();
    let b = BitChatSession::open("Bob".into(), Arc::new(Keys(2))).unwrap();
    assert!(!b.push_ble_chunk(1, vec![1]));
    a.set_enabled(true).unwrap();
    b.set_enabled(true).unwrap();
    a.send_public_text("hello over Bluetooth".into()).unwrap();
    let wire = a.drain_packets().concat();
    assert!(b.push_ble_chunk(1, wire.get(..17).unwrap().to_vec()));
    // Incomplete data on a second link must not be combined with the first.
    assert!(b.push_ble_chunk(2, wire.get(..4).unwrap().to_vec()));
    assert!(b.poll_public_messages().unwrap().is_empty());
    for value in wire.get(17..).unwrap().chunks(53) {
        assert!(b.push_ble_chunk(1, value.to_vec()));
    }
    let received = b.poll_public_messages().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(received.first().unwrap().text, "hello over Bluetooth");

    b.close_ble_link(2);
    assert!(b.push_ble_chunk(3, wire));
    assert!(b.poll_public_messages().unwrap().is_empty());
}

#[test]
fn ble_stream_bounds_link_count_and_fails_closed_on_invalid_lengths() {
    let s = BitChatSession::open("Alice".into(), Arc::new(Keys(1))).unwrap();
    s.set_enabled(true).unwrap();
    assert!(!s.push_ble_chunk(0, vec![0; 513]));
    for link in 0..8 {
        assert!(s.push_ble_chunk(link, vec![1]));
    }
    assert!(!s.push_ble_chunk(8, vec![1]));
    s.close_ble_link(0);

    let mut too_large = vec![2, 2, 0];
    too_large.extend([0; 8]);
    too_large.push(2);
    too_large.extend(u32::MAX.to_be_bytes());
    assert!(!s.push_ble_chunk(8, too_large));
    assert!(!s.push_ble_chunk(8, vec![1]));
    s.close_ble_link(8);
    assert!(s.push_ble_chunk(9, vec![1]));
    s.set_enabled(false).unwrap();
    s.set_enabled(true).unwrap();
    for link in 10..18 {
        assert!(s.push_ble_chunk(link, vec![2]));
    }
    assert!(s.poll_public_messages().unwrap().is_empty());
}

#[test]
fn ble_stream_shares_inbound_capacity_with_complete_packets() {
    let s = BitChatSession::open("Alice".into(), Arc::new(Keys(1))).unwrap();
    s.set_enabled(true).unwrap();
    s.poll_public_messages().unwrap();
    let mut packets = s.drain_packets();
    let announcement = packets.pop().unwrap();
    for _ in 0..64 {
        assert!(s.push_packet(vec![0]));
    }
    assert!(!s.push_ble_chunk(1, announcement.clone()));
    s.poll_public_messages().unwrap();
    assert!(!s.push_ble_chunk(1, announcement.clone()));
    s.close_ble_link(1);
    assert!(s.push_ble_chunk(2, announcement));
}

#[test]
fn private_sessions_exchange_messages_on_the_selected_ble_link() {
    exercise_private_ble_link(None);
}

#[test]
fn private_sessions_discover_and_exchange_receipts_at_a_small_gatt_limit() {
    exercise_private_ble_link(Some(72));
}

#[test]
fn a_fragmented_announcement_establishes_only_its_ingress_route() {
    let sender = BitChatSession::open_with_private("Alice".into(), Arc::new(Keys(1))).unwrap();
    let receiver = BitChatSession::open_with_private("Bob".into(), Arc::new(Keys(2))).unwrap();
    sender.set_enabled(true).unwrap();
    receiver.set_enabled(true).unwrap();
    sender.poll_nearby_messages().unwrap();
    let mut fragments = bitchat_gatt_frames(sender.drain_packets().remove(0), 72);
    assert!(fragments.len() > 1);
    let first = fragments.remove(0);
    assert!(receiver.push_ble_chunk(9, first.clone()));
    for part in fragments {
        assert!(receiver.push_ble_chunk(10, part));
    }
    receiver.poll_nearby_messages().unwrap();
    assert!(receiver.list_peers().unwrap().is_empty());

    receiver.close_ble_link(9);
    assert!(receiver.push_ble_chunk(10, first));
    receiver.poll_nearby_messages().unwrap();
    let peer = receiver.list_peers().unwrap().remove(0);
    receiver
        .send_private_text(peer, "Hello Alice".into())
        .unwrap();
    assert_eq!(receiver.drain_directed_packets().remove(0).link_id, 10);
}

fn exercise_private_ble_link(att_limit: Option<u16>) {
    let a = BitChatSession::open_with_private("Alice".into(), Arc::new(Keys(1))).unwrap();
    let b = BitChatSession::open_with_private("Bob".into(), Arc::new(Keys(2))).unwrap();
    let c = BitChatSession::open_with_private("Carol".into(), Arc::new(Keys(3))).unwrap();

    let deliver = |receiver: &BitChatSession, link, wire: &[u8]| {
        if let Some(limit) = att_limit {
            let values = bitchat_gatt_frames(wire.to_vec(), limit);
            assert!(!values.is_empty());
            for value in values {
                assert!(value.len() <= usize::from(limit));
                assert!(receiver.push_ble_chunk(link, value));
            }
        } else {
            for chunk in wire.chunks(39) {
                assert!(receiver.push_ble_chunk(link, chunk.to_vec()));
            }
        }
    };

    let mut announcements = Vec::new();
    for (sender, receiver, link) in [(&a, &b, 201), (&b, &a, 101), (&c, &a, 102)] {
        sender.set_enabled(true).unwrap();
        receiver.set_enabled(true).unwrap();
        assert!(sender.poll_nearby_messages().unwrap().is_empty());
        for packet in sender.drain_packets() {
            deliver(receiver, link, &packet);
            announcements.push(packet);
        }
    }
    assert!(c.list_peers().unwrap().is_empty());
    assert!(a.poll_nearby_messages().unwrap().is_empty());
    assert!(b.poll_nearby_messages().unwrap().is_empty());
    let alice = b.list_peer_details().unwrap().remove(0);
    assert_eq!(alice.nickname, "Alice");
    let alice = alice.address;
    let mut alice_peers = a.list_peers().unwrap();
    assert_eq!(alice_peers.len(), 2);
    a.close_ble_link(102);
    let bob = a.list_peers().unwrap().remove(0);
    alice_peers.retain(|peer| peer != &bob);
    assert_eq!(
        a.send_private_text(alice_peers.remove(0), "unreachable".into()),
        Err(FfiError::Busy)
    );

    let pump = |sender: &BitChatSession, receiver: &BitChatSession, outbound_link, inbound_link| {
        assert!(sender.drain_packets().is_empty());
        let packets = sender.drain_directed_packets();
        assert!(!packets.is_empty());
        for packet in packets {
            assert_eq!(packet.link_id, outbound_link);
            assert!(!receiver.push_packet(packet.bytes.clone()));
            deliver(receiver, inbound_link, &packet.bytes);
        }
        receiver.poll_nearby_messages().unwrap()
    };

    let text = "Hello Bob. ".repeat(20);
    let sent_id = a
        .send_private_text_tracked(bob.clone(), text.clone())
        .unwrap();
    assert!(a.drain_delivery_receipts().is_empty());
    assert!(pump(&a, &b, 101, 201).is_empty());
    assert!(pump(&b, &a, 201, 101).is_empty());
    let received = pump(&a, &b, 101, 201);
    assert_eq!(received.len(), 1);
    assert!(received[0].is_private);
    assert_eq!(received[0].sender, alice);
    assert_eq!(received[0].text, text);
    // The encrypted receipt returns on the selected link without a chat entry.
    assert!(pump(&b, &a, 201, 101).is_empty());
    let receipt = a.drain_delivery_receipts().remove(0);
    assert_eq!(receipt.peer, bob);
    assert_eq!(receipt.message_id, sent_id);
    assert!(a.drain_delivery_receipts().is_empty());

    b.send_private_text(alice, "Hello Alice".into()).unwrap();
    let received = pump(&b, &a, 201, 101);
    assert_eq!(received.len(), 1);
    assert!(received[0].is_private);
    assert_eq!(received[0].sender, bob);
    assert_eq!(received[0].text, "Hello Alice");
    assert!(pump(&a, &b, 101, 201).is_empty());

    a.send_private_text(bob.clone(), "Sent before reconnect".into())
        .unwrap();
    let old_packets = a.drain_directed_packets();
    assert!(!old_packets.is_empty());
    a.send_private_text(bob.clone(), "Dropped with the link".into())
        .unwrap();
    a.close_ble_link(101);
    assert!(a.drain_directed_packets().is_empty());
    assert!(a.list_peers().unwrap().is_empty());
    assert_eq!(
        a.send_private_text(bob.clone(), "Still offline".into()),
        Err(FfiError::Busy)
    );
    assert!(a.drain_packets().is_empty());

    b.close_ble_link(201);
    deliver(&b, 202, &announcements.remove(0));
    deliver(&a, 103, &announcements.remove(0));
    assert!(b.poll_nearby_messages().unwrap().is_empty());
    assert!(a.poll_nearby_messages().unwrap().is_empty());
    a.send_private_text(bob, "Hello again".into()).unwrap();
    assert!(pump(&a, &b, 103, 202).is_empty());
    assert!(pump(&b, &a, 202, 103).is_empty());
    let received = pump(&a, &b, 103, 202);
    assert_eq!(received.len(), 1);
    assert!(received[0].is_private);
    assert_eq!(received[0].text, "Hello again");

    assert!(pump(&b, &a, 202, 103).is_empty());
    for packet in old_packets {
        deliver(&b, 202, &packet.bytes);
    }
    assert!(b.poll_nearby_messages().unwrap().is_empty());
    assert!(b.drain_directed_packets().is_empty());
}
