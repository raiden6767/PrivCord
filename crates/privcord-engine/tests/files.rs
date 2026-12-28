//! File transfer through the engine: real engines, fake radios.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::rng::SeededEntropy;
use privcord_domain::{
    message::DeliveryState, privacy::ContactTrust, state::ConnectionPath, UserId,
};
use privcord_engine::{core::FILE_DELIVERY_WINDOW_MS, Core, FileBody, Ports};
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
    uid: UserId,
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
    let uid = core.own_uid().unwrap().clone();
    Node {
        core,
        transport,
        storage,
        secure,
        clock,
        uid,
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

fn befriend(a: &mut Node, b: &mut Node) {
    let (ac, bc) = (
        a.core.own_card(None).unwrap(),
        b.core.own_card(None).unwrap(),
    );
    a.core.add_contact(&bc, ContactTrust::Verified).unwrap();
    b.core.add_contact(&ac, ContactTrust::Verified).unwrap();
}

#[test]
fn outgoing_files_respect_disk_space_without_changing_queued_work() {
    use privcord_ports::Storage;

    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    let mut b = node("bob", &clock);
    befriend(&mut a, &mut b);
    let pending = a.core.send_message(&b.uid, "already queued", None).unwrap();
    a.storage.set_free_bytes(Some(1 << 20));
    assert_eq!(
        a.core
            .send_file(&b.uid, "note.txt", "text/plain", b"hello".to_vec(), None),
        Err(privcord_engine::ErrorCode::DiskFull)
    );
    assert_eq!(a.storage.messages().unwrap().len(), 1);
    assert_eq!(a.storage.outbox().unwrap()[0].message_id, pending);
    a.storage.set_free_bytes(Some(1 << 30));
    let file = a
        .core
        .send_file(&b.uid, "note.txt", "text/plain", b"hello".to_vec(), None)
        .unwrap();
    assert_eq!(a.core.file(&file).unwrap().unwrap().bytes, b"hello");
    assert_eq!(a.storage.outbox().unwrap().len(), 2);
}

/// Deliver every frame in flight between all nodes until quiet.
fn pump(nodes: &mut [&mut Node]) {
    loop {
        let mut moved = false;
        let uids: Vec<UserId> = nodes.iter().map(|n| n.uid.clone()).collect();
        for i in 0..nodes.len() {
            for (to, frame) in nodes[i].transport.drain() {
                moved = true;
                if let Some(j) = uids.iter().position(|u| *u == to) {
                    let from = uids[i].clone();
                    nodes[j].core.frame_received(&from, &frame);
                }
            }
        }
        if !moved {
            return;
        }
    }
}

fn link(nodes: &mut [&mut Node], i: usize, j: usize) {
    let (ui, uj) = (nodes[i].uid.clone(), nodes[j].uid.clone());
    nodes[i].transport.set_connected(&uj, true);
    nodes[j].transport.set_connected(&ui, true);
    nodes[i]
        .core
        .link_up(&uj, ConnectionPath::DirectLan)
        .unwrap();
    nodes[j]
        .core
        .link_up(&ui, ConnectionPath::DirectLan)
        .unwrap();
    pump(nodes);
}

fn file_of(n: &Node, id: &privcord_domain::MessageId) -> Option<privcord_ports::StoredFile> {
    n.core.file(id).unwrap()
}

fn state_of(n: &Node, id: &privcord_domain::MessageId) -> DeliveryState {
    n.core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .find(|m| &m.message_id == id)
        .unwrap()
        .delivery_state
}

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

#[test]
fn a_file_arrives_intact_is_kept_and_acknowledged() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(40_000); // several chunks
    let id = a
        .core
        .send_file(
            &b.uid,
            "../notes.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    assert_eq!(state_of(&a, &id), DeliveryState::Queued, "waits for a link");
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    let got = file_of(b, &id).expect("receiver stored the file");
    assert_eq!(got.bytes, data);
    assert!(!got.name.contains('/'), "name is cleaned: {}", got.name);
    assert_eq!(state_of(a, &id), DeliveryState::Delivered);
    assert_eq!(a.core.snapshot().queued, 0);
    // The receiver's message row says it is a file and carries the cleaned name.
    let msg = b
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .find(|m| m.message_id == id)
        .unwrap();
    assert_eq!(msg.kind, privcord_domain::message::MessageKind::File);
    assert_eq!(msg.text, got.name);
}

#[test]
fn a_file_frame_tampered_in_transit_is_refused_and_never_stored() {
    use privcord_engine::LinkSecurity;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core
        .link_up_with(
            &bu,
            ConnectionPath::DirectNat,
            LinkSecurity::TransportEncrypted,
        )
        .unwrap();
    b.core
        .link_up_with(
            &au,
            ConnectionPath::DirectNat,
            LinkSecurity::TransportEncrypted,
        )
        .unwrap();
    // Connect fully first (handshakes and the key handover), then send the file: the first big frame after that is a
    // piece of it.
    loop {
        let (from_a, from_b) = (a.transport.drain(), b.transport.drain());
        if from_a.is_empty() && from_b.is_empty() {
            break;
        }
        for (_, f) in from_a {
            b.core.frame_received(&au, &f);
        }
        for (_, f) in from_b {
            a.core.frame_received(&bu, &f);
        }
    }
    let id = a
        .core
        .send_file(&b.uid, "pic.png", "image/png", sample(30_000), None)
        .unwrap();
    // Protocol v2: every frame is inside the post-quantum channel, so a byte changed in transit makes the frame fail to
    // decrypt; the chunk is refused whole and can never be stored as part of the file. (The file's own hash check
    // against a dishonest sender is covered by the domain crate's file tests.)
    let mut tampered = false;
    loop {
        let from_a = a.transport.drain();
        let from_b = b.transport.drain();
        if from_a.is_empty() && from_b.is_empty() {
            break;
        }
        for (_, f) in from_a {
            let mut v: serde_json::Value = serde_json::from_str(&f).unwrap();
            assert_ne!(
                v["kind"], "file_chunk",
                "no file chunk travels outside the channel"
            );
            // The first big frame is a file chunk.
            if !tampered && v["kind"] == "pq" && v["ct"].as_str().is_some_and(|c| c.len() > 10_000)
            {
                let data = v["ct"].as_str().unwrap().to_owned();
                let first = if data.starts_with('A') { "B" } else { "A" };
                v["ct"] = serde_json::Value::String(format!("{first}{}", &data[1..]));
                tampered = true;
            }
            b.core.frame_received(&au, &v.to_string());
        }
        for (_, f) in from_b {
            a.core.frame_received(&bu, &f);
        }
    }
    assert!(tampered);
    assert!(
        file_of(&b, &id).is_none(),
        "a file with a refused chunk is not stored"
    );
    assert_ne!(state_of(&a, &id), DeliveryState::Delivered);
}

#[test]
fn bad_sizes_and_unwanted_files_are_refused() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    assert_eq!(
        a.core
            .send_file(&b.uid, "x", "text/plain", Vec::new(), None),
        Err(privcord_engine::ErrorCode::BadFile)
    );
    let reserved = a.core.reserve_file_id().unwrap();
    assert_eq!(
        a.core.send_file(
            &b.uid,
            "big",
            "text/plain",
            FileBody::Staged {
                id: reserved,
                size: privcord_domain::limits::MAX_FILE_BYTES + 1,
                sha256: "x".into(),
            },
            None
        ),
        Err(privcord_engine::ErrorCode::BadFile)
    );
    // Dave stays group-only: a file from someone he only knows by introduction is declined, not stored.
    let clock2 = FakeClock::at(1_700_000_000_000);
    let (mut c, mut d) = (node("carol", &clock2), node("dave", &clock2));
    let (cc, dc) = (
        c.core.own_card(None).unwrap(),
        d.core.own_card(None).unwrap(),
    );
    c.core.add_contact(&dc, ContactTrust::Verified).unwrap();
    d.core.add_contact(&cc, ContactTrust::Introduced).unwrap();
    d.core.set_group_only(true).unwrap();
    let id = c
        .core
        .send_file(&d.uid, "a.txt", "text/plain", sample(100), None)
        .unwrap();
    let mut all = [&mut c, &mut d];
    link(&mut all, 0, 1);
    let [c, d] = all;
    assert!(file_of(d, &id).is_none());
    assert_eq!(state_of(c, &id), DeliveryState::Failed);
}

#[test]
fn a_group_file_reaches_every_member_and_survives_a_restart() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    let gid = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    let mut all = [&mut a, &mut b, &mut c];
    link(&mut all, 0, 1);
    link(&mut all, 0, 2);
    let [a, b, c] = all;
    let data = sample(20_000);
    let id = a
        .core
        .send_group_file(&gid, "map.png", "image/png", data.clone(), None)
        .unwrap();
    let mut all = [&mut *a, &mut *b, &mut *c];
    pump(&mut all);
    assert_eq!(file_of(b, &id).unwrap().bytes, data);
    assert_eq!(file_of(c, &id).unwrap().bytes, data);
    assert_eq!(a.core.snapshot().queued, 0);

    // Bob restarts from the same storage and still has it.
    let (storage, secure, clock) = (b.storage.clone(), b.secure.clone(), b.clock.clone());
    let again = start("bob-2", storage, secure, clock, false);
    assert_eq!(file_of(&again, &id).unwrap().bytes, data);
}

#[test]
fn the_first_group_file_receipt_does_not_finish_the_other_stream() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    let gid = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    link(&mut [&mut a, &mut b, &mut c], 0, 1);
    link(&mut [&mut a, &mut b, &mut c], 0, 2);
    let mut events = a.core.subscribe();
    let id = a
        .core
        .send_group_file(&gid, "photo.png", "image/png", sample(200_000), None)
        .unwrap();
    // Let both recipients respond to their initial offers.
    for (to, frame) in a.transport.drain() {
        if to == b.uid {
            b.core.frame_received(&a.uid, &frame);
        } else if to == c.uid {
            c.core.frame_received(&a.uid, &frame);
        }
    }
    for (_, frame) in b.transport.drain() {
        a.core.frame_received(&b.uid, &frame);
    }
    for (_, frame) in c.transport.drain() {
        a.core.frame_received(&c.uid, &frame);
    }
    let mut held = Vec::new();
    // Only Bob receives chunks until the end. Hold Carol's already active stream.
    for _ in 0..100 {
        for (to, frame) in a.transport.drain() {
            if to == b.uid {
                b.core.frame_received(&a.uid, &frame);
            } else if to == c.uid {
                held.push(frame);
            }
        }
        for (_, frame) in b.transport.drain() {
            a.core.frame_received(&b.uid, &frame);
        }
        if file_of(&b, &id).is_some() {
            break;
        }
    }
    assert!(file_of(&b, &id).is_some());
    assert!(file_of(&c, &id).is_none());
    assert!(!held.is_empty());
    while let Ok((_, event)) = events.try_recv() {
        if let privcord_engine::EngineEvent::FileProgress {
            message_id,
            percent,
        } = event
        {
            if message_id == id {
                assert!(percent < 100, "Carol has not received the file");
            }
        }
    }
    for frame in held {
        c.core.frame_received(&a.uid, &frame);
    }
    pump(&mut [&mut a, &mut b, &mut c]);
    assert!(file_of(&c, &id).is_some());
    let mut finished = false;
    while let Ok((_, event)) = events.try_recv() {
        if let privcord_engine::EngineEvent::FileProgress {
            message_id,
            percent,
        } = event
        {
            finished |= message_id == id && percent == 100;
        }
    }
    assert!(finished);
}

/// Delivers frames one at a time, stopping after `limit` from `from` to `to` (a link that dies mid-transfer).
fn pump_limited(a: &mut Node, b: &mut Node, limit: usize) -> usize {
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    let mut n = 0;
    loop {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            return n;
        }
        for (_, f) in fa {
            if n >= limit {
                return n;
            }
            n += 1;
            b.core.frame_received(&au, &f);
        }
        for (_, f) in fb {
            a.core.frame_received(&bu, &f);
        }
    }
}

#[test]
fn a_transfer_cut_short_resumes_from_the_checkpoint_after_a_restart() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(12_288 * 130); // 130 chunks: a checkpoint at 64 and at 128
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    // The handshakes, the offer and 100 of the chunks get through, then the link dies.
    let delivered = pump_limited(&mut a, &mut b, 120);
    assert!(delivered >= 100);
    assert!(file_of(&b, &id).is_none());
    assert!(a
        .core
        .chat_tool("transfers", "", "")
        .unwrap()
        .contains(r#""sending""#));
    // Bob crashes (no goodbye, so only the periodic checkpoint exists); Alice sees the link go.
    a.core.link_down(&bu);
    assert!(a
        .core
        .chat_tool("transfers", "", "")
        .unwrap()
        .contains(r#""waiting""#));
    a.transport.drain();
    b.transport.drain();

    // Bob restarts from the same storage.
    let (storage, secure, bclock) = (b.storage.clone(), b.secure.clone(), b.clock.clone());
    let mut b = start("bob-2", storage, secure, bclock, false);
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    // Count the big frames from Alice (each is one chunk).
    let mut resent = 0;
    loop {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            break;
        }
        for (_, f) in fa {
            resent += usize::from(f.len() > 10_000);
            b.core.frame_received(&au, &f);
        }
        for (_, f) in fb {
            a.core.frame_received(&bu, &f);
        }
    }
    assert_eq!(file_of(&b, &id).expect("file arrived").bytes, data);
    assert_eq!(state_of(&a, &id), DeliveryState::Delivered);
    // Only what followed the checkpoint at chunk 64 went again (66 of 130), not the whole file.
    assert!((60..=70).contains(&resent), "resent {resent} chunks");
}

#[test]
fn stopping_an_active_file_is_durable_and_keeps_the_attachment_for_retry() {
    use privcord_domain::limits::{FILE_CHUNK_BYTES, FILE_WINDOW_CHUNKS};
    use privcord_ports::Storage;

    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    link(&mut [&mut a, &mut b], 0, 1);
    let data = sample(FILE_CHUNK_BYTES * (FILE_WINDOW_CHUNKS + 2));
    let id = a
        .core
        .send_file(
            &b.uid,
            "note.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    for (_, offer) in a.transport.drain() {
        b.core.frame_received(&a.uid, &offer);
    }
    for (_, have) in b.transport.drain() {
        a.core.frame_received(&b.uid, &have);
    }
    for (_, chunk) in a.transport.drain() {
        b.core.frame_received(&a.uid, &chunk);
    }
    let acknowledgements = b.transport.drain();
    assert!(!acknowledgements.is_empty());
    assert!(file_of(&b, &id).is_none());

    a.storage.fail_next_applies(1);
    assert!(a.core.chat_tool("stop_file_send", id.as_str(), "").is_err());
    assert_eq!(state_of(&a, &id), DeliveryState::Sent);
    assert_eq!(a.storage.outbox().unwrap().len(), 1);
    assert_eq!(
        a.core.chat_tool("stop_file_send", id.as_str(), "").unwrap(),
        "true"
    );
    for (_, ack) in acknowledgements {
        a.core.frame_received(&b.uid, &ack);
    }
    assert!(a.transport.drain().is_empty());
    assert!(a.storage.outbox().unwrap().is_empty());
    assert_eq!(state_of(&a, &id), DeliveryState::Cancelled);

    let mut a = start("alice-restarted", a.storage, a.secure, clock, false);
    assert_eq!(state_of(&a, &id), DeliveryState::Cancelled);
    link(&mut [&mut a, &mut b], 0, 1);
    assert!(file_of(&b, &id).is_none());
    assert_eq!(file_of(&a, &id).unwrap().bytes, data);
    assert_eq!(
        a.core.chat_tool("stop_file_send", id.as_str(), "").unwrap(),
        "false"
    );
    a.core.retry_message(&id).unwrap();
    pump(&mut [&mut a, &mut b]);
    assert_eq!(file_of(&b, &id).unwrap().bytes, data);
    assert_eq!(state_of(&a, &id), DeliveryState::Delivered);
}

#[test]
fn stopping_a_paused_group_file_preserves_the_receipt_already_received() {
    use privcord_ports::Storage;

    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    let group = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    link(&mut [&mut a, &mut b, &mut c], 0, 1);
    let data = sample(20_000);
    let id = a
        .core
        .send_group_file(&group, "map.png", "image/png", data.clone(), None)
        .unwrap();
    pump(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(a.core.message_receipts(&id).len(), 1);
    assert_eq!(a.storage.outbox().unwrap()[0].recipient, c.uid);
    a.core.chat_tool("pause", id.as_str(), "").unwrap();
    assert_eq!(
        a.core.chat_tool("stop_file_send", id.as_str(), "").unwrap(),
        "true"
    );
    assert_eq!(a.core.message_receipts(&id).len(), 1);
    assert!(a.storage.outbox().unwrap().is_empty());

    let mut a = start("alice-restarted", a.storage, a.secure, clock, false);
    link(&mut [&mut a, &mut b, &mut c], 0, 2);
    assert!(file_of(&c, &id).is_none());
    assert_eq!(file_of(&b, &id).unwrap().bytes, data);
    a.core.retry_message(&id).unwrap();
    pump(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(file_of(&c, &id).unwrap().bytes, data);
}

#[test]
fn a_file_stops_sending_after_expiry_even_if_cleanup_cannot_be_saved() {
    use privcord_domain::limits::{FILE_CHUNK_BYTES, FILE_WINDOW_CHUNKS};
    use privcord_ports::Storage;

    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    link(&mut [&mut a, &mut b], 0, 1);
    let data = sample(FILE_CHUNK_BYTES * (FILE_WINDOW_CHUNKS + 2));
    let id = a
        .core
        .send_file(
            &b.uid,
            "stalled.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    assert_eq!(
        a.storage.outbox().unwrap()[0].expires_at_ms,
        Some(1_700_000_000_000 + FILE_DELIVERY_WINDOW_MS)
    );
    for (_, offer) in a.transport.drain() {
        b.core.frame_received(&a.uid, &offer);
    }
    for (_, have) in b.transport.drain() {
        a.core.frame_received(&b.uid, &have);
    }
    for (_, chunk) in a.transport.drain() {
        b.core.frame_received(&a.uid, &chunk);
    }
    let acknowledgements = b.transport.drain();
    assert!(!acknowledgements.is_empty());
    assert!(file_of(&b, &id).is_none());

    clock.advance(FILE_DELIVERY_WINDOW_MS);
    for (_, ack) in acknowledgements {
        a.core.frame_received(&b.uid, &ack);
    }
    assert!(a.transport.drain().is_empty());
    a.storage.fail_next_applies(1);
    a.core.tick();
    assert_eq!(a.storage.outbox().unwrap().len(), 1);
    assert_eq!(state_of(&a, &id), DeliveryState::Sent);
    a.core.tick();
    assert!(a.storage.outbox().unwrap().is_empty());
    assert_eq!(state_of(&a, &id), DeliveryState::Expired);
    assert_eq!(file_of(&a, &id).unwrap().bytes, data);

    link(&mut [&mut a, &mut b], 0, 1);
    a.core.retry_message(&id).unwrap();
    assert_eq!(
        a.storage.outbox().unwrap()[0].expires_at_ms,
        Some(1_700_000_000_000 + 2 * FILE_DELIVERY_WINDOW_MS)
    );
    pump(&mut [&mut a, &mut b]);
    assert_eq!(file_of(&b, &id).unwrap().bytes, data);
    assert_eq!(state_of(&a, &id), DeliveryState::Delivered);
}

#[test]
fn a_group_file_deadline_survives_restart_and_preserves_partial_delivery() {
    use privcord_ports::Storage;

    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    let group = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    link(&mut [&mut a, &mut b, &mut c], 0, 1);
    let data = sample(20_000);
    let id = a
        .core
        .send_group_file(&group, "map.png", "image/png", data.clone(), None)
        .unwrap();
    pump(&mut [&mut a, &mut b, &mut c]);
    assert_eq!(file_of(&b, &id).unwrap().bytes, data);
    assert_eq!(a.storage.outbox().unwrap()[0].recipient, c.uid);

    clock.advance(FILE_DELIVERY_WINDOW_MS);
    let mut a = start("alice-restarted", a.storage, a.secure, clock, false);
    link(&mut [&mut a, &mut b, &mut c], 0, 2);
    assert!(file_of(&c, &id).is_none());
    a.core.tick();
    pump(&mut [&mut a, &mut b, &mut c]);
    assert!(file_of(&c, &id).is_none());
    assert!(a.storage.outbox().unwrap().is_empty());
    assert_eq!(state_of(&a, &id), DeliveryState::Expired);
    assert_eq!(a.core.message_receipts(&id).len(), 1);
    assert_eq!(file_of(&a, &id).unwrap().bytes, data);
}

#[test]
fn a_stalled_file_is_reoffered_while_the_link_stays_open() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    link(&mut [&mut a, &mut b], 0, 1);
    let data = sample(12_288 * 32);
    let id = a
        .core
        .send_file(
            &b.uid,
            "stalled.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    for (_, offer) in a.transport.drain() {
        b.core.frame_received(&a.uid, &offer);
    }
    for (_, have) in b.transport.drain() {
        a.core.frame_received(&b.uid, &have);
    }
    assert!(!a.transport.drain().is_empty(), "drop the first window");
    assert!(a
        .core
        .chat_tool("transfers", "", "")
        .unwrap()
        .contains(r#""sending""#));

    for _ in 0..10 {
        clock.advance(10_000);
        a.core.tick();
        b.core.tick();
        pump(&mut [&mut a, &mut b]);
    }
    assert!(file_of(&b, &id).is_none());
    assert!(a
        .core
        .chat_tool("transfers", "", "")
        .unwrap()
        .contains(r#""waiting""#));
    clock.advance(1_000);
    a.core.tick();
    pump(&mut [&mut a, &mut b]);
    assert_eq!(file_of(&b, &id).unwrap().bytes, data);
    assert_eq!(state_of(&a, &id), DeliveryState::Delivered);
}

#[test]
fn a_receiver_that_never_says_where_it_is_still_gets_the_whole_file() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(12_288 * 20);
    let id = a
        .core
        .send_file(
            &b.uid,
            "old.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    pump_limited(&mut a, &mut b, 8); // handshakes and a few chunks, then the link dies
    a.core.link_down(&bu);
    b.core.link_down(&au);
    a.transport.drain();
    b.transport.drain();
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    // The link sets itself up (two rounds), Alice offers the file again, and from then on everything Bob says is lost
    // (as if his version did not know `file_have`), so Alice's wait runs out.
    for round in 0..6 {
        for (_, f) in a.transport.drain() {
            b.core.frame_received(&au, &f);
        }
        for (_, f) in b.transport.drain() {
            if round < 2 {
                a.core.frame_received(&bu, &f);
            }
        }
    }
    assert!(file_of(&b, &id).is_none());
    clock.advance(11_000);
    a.core.tick();
    // Now Bob's answers get through again (the acknowledgement among them).
    let mut all = [&mut a, &mut b];
    pump(&mut all);
    let [a, b] = all;
    assert_eq!(file_of(b, &id).expect("file arrived").bytes, data);
    assert_eq!(state_of(a, &id), DeliveryState::Delivered);
}

#[test]
fn a_windowed_snapshot_keeps_its_size_and_pages_give_back_the_rest() {
    use privcord_domain::ConversationId;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    for i in 0..30 {
        clock.advance(10);
        a.core.send_message(&b.uid, &format!("m{i}"), None).unwrap();
        let mut all = [&mut *a, &mut *b];
        pump(&mut all);
    }
    let conv = ConversationId::Direct(a.uid.clone());
    let full: Vec<_> = b
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .collect();
    assert_eq!(full.len(), 30);
    assert!(b.core.snapshot().older.is_empty());

    let recent = b.core.snapshot_recent(10);
    let kept: Vec<_> = recent
        .messages
        .iter()
        .flat_map(|(_, v)| v.clone())
        .collect();
    assert_eq!(kept, full[20..]);
    assert_eq!(recent.older, vec![(conv.clone(), 20)]);
    assert_eq!(recent.usage.messages, 30, "usage still counts everything");

    // Walk back through the rest, ten at a time.
    let p1 = b
        .core
        .messages_before(&conv, Some(&kept[0].message_id), 10)
        .unwrap();
    assert_eq!(p1.messages, full[10..20]);
    assert!(p1.more);
    let p2 = b
        .core
        .messages_before(&conv, Some(&p1.messages[0].message_id), 10)
        .unwrap();
    assert_eq!(p2.messages, full[..10]);
    assert!(!p2.more);
    // No anchor: the newest page. An unknown anchor is an error, not an empty page.
    assert_eq!(
        b.core.messages_before(&conv, None, 5).unwrap().messages,
        full[25..]
    );
    let unknown = privcord_domain::MessageId::new("nope").unwrap();
    assert!(b.core.messages_before(&conv, Some(&unknown), 5).is_err());
}

#[test]
fn a_page_of_cold_messages_uses_indexed_reads() {
    use privcord_domain::{
        message::{ChatMessage, MessageKind, TransportKind},
        ConversationId, MessageId,
    };
    use privcord_ports::{Storage, StorageOp, StoredMessage};

    let clock = FakeClock::at(1_700_000_000_000);
    let a = node("alice", &clock);
    let b = node("bob", &clock);
    let conv = ConversationId::Direct(a.uid.clone());
    let id = |i| MessageId::new(format!("message-{i:04}")).unwrap();
    let rows: Vec<_> = (0..280)
        .map(|i| {
            StorageOp::InsertMessage(StoredMessage {
                conversation: conv.clone(),
                message: ChatMessage {
                    message_id: id(i),
                    client_message_id: id(i),
                    sender_id: a.uid.clone(),
                    text: format!("message {i}"),
                    client_created_at: i / 2,
                    kind: MessageKind::Text,
                    transport: TransportKind::P2p,
                    delivery_state: DeliveryState::Delivered,
                    read_at: None,
                    reply_to: None,
                },
            })
        })
        .collect();
    b.storage.apply(&rows).unwrap();
    let reads_before_restart = b.storage.message_rows_read();
    let b = start("bob", b.storage, b.secure, clock, false);
    let scans = b.storage.message_scans();
    assert_eq!(b.storage.message_rows_read(), reads_before_restart);

    let first = b
        .core
        .desktop_snapshot(5, &Default::default(), &Default::default());
    let after_first = b.storage.message_rows_read();
    assert_eq!(first.snapshot.messages[0].1.len(), 5);
    let known = first.versions.into_iter().collect();
    let second = b.core.desktop_snapshot(5, &Default::default(), &known);
    assert!(second.snapshot.messages.is_empty());
    assert!(second.snapshot.summaries.is_empty());
    assert_eq!(second.snapshot.older, [(conv.clone(), 275)]);
    assert_eq!(b.storage.message_rows_read(), after_first);

    let page = b.core.messages_before(&conv, Some(&id(10)), 3).unwrap();
    assert_eq!(
        page.messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["message 7", "message 8", "message 9"]
    );
    assert_eq!(b.storage.message_scans(), scans);

    let recent = b.core.snapshot_recent(5);
    assert_eq!(recent.older, [(conv.clone(), 275)]);
    assert_eq!(
        recent.messages[0]
            .1
            .iter()
            .map(|m| m.message_id.clone())
            .collect::<Vec<_>>(),
        (275..280).map(id).collect::<Vec<_>>(),
    );
    let recipients_only = b.core.snapshot_recent(0);
    assert_eq!(recipients_only.older, [(conv, 280)]);
    assert!(recipients_only.messages[0].1.is_empty());
    assert_eq!(b.storage.message_scans(), scans);
}

#[test]
fn erasing_a_chat_also_erases_a_saved_part_of_a_file() {
    use privcord_domain::ConversationId;
    use privcord_ports::Storage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            sample(12_288 * 300),
            None,
        )
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    pump_limited(&mut a, &mut b, 150);
    let mut c = node("carol", &clock);
    befriend(&mut b, &mut c);
    let held = || {
        b.storage.part_read(&id, 0, 1).unwrap().is_some()
            && b.storage
                .kv(&format!("file.part.{id}"))
                .unwrap()
                .is_some_and(|v| !v.is_empty())
    };
    assert!(held(), "a part of the file was saved");
    b.core
        .kill_switch_conversation(ConversationId::Direct(c.uid.clone()), false);
    assert!(held(), "another chat must keep its file progress");
    let report = b
        .core
        .kill_switch_conversation(ConversationId::Direct(au.clone()), false);
    assert!(report.summarize().complete, "{report:?}");
    assert!(!held(), "the saved part went with the chat");
}

#[test]
fn a_chat_longer_than_the_in_memory_window_still_works_for_its_old_messages() {
    use privcord_domain::ConversationId;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    let n = 700; // more than the 512 that trigger cooling, so the oldest lose their text from memory
    for i in 0..n {
        clock.advance(10);
        a.core
            .send_message(
                &b.uid,
                &format!("note {i} zebra{}", if i == 3 { "!" } else { "" }),
                None,
            )
            .unwrap();
        if i % 50 == 49 {
            let mut all = [&mut *a, &mut *b];
            pump(&mut all);
        }
    }
    let mut all = [&mut *a, &mut *b];
    pump(&mut all);
    let conv = ConversationId::Direct(a.uid.clone());
    let full: Vec<_> = b
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .collect();
    assert_eq!(full.len(), n);
    assert!(full
        .windows(2)
        .all(|w| w[0].client_created_at <= w[1].client_created_at));
    assert_eq!(
        full[3].text, "note 3 zebra!",
        "an old message still has its text"
    );

    // Paging back reaches the cold region and gives the same messages.
    let recent = b.core.snapshot_recent(100);
    assert_eq!(recent.older, vec![(conv.clone(), n - 100)]);
    let first_kept = recent.messages[0].1[0].message_id.clone();
    let page = b
        .core
        .messages_before(&conv, Some(&first_kept), 600)
        .unwrap();
    assert_eq!(page.messages, full[..600]);
    assert!(!page.more);

    // Old messages can be searched, reacted to and deleted.
    let hits = b.core.search("zebra!", 10);
    assert_eq!(hits.len(), 1);
    b.core.react(&full[3].message_id, "👍").unwrap();
    b.core.delete_message(&full[3].message_id, false).unwrap();
    assert_eq!(b.core.snapshot().messages[0].1.len(), n - 1);
    assert!(b.core.search("zebra!", 10).is_empty());

    // After a restart the history is the same (read back from storage).
    let (storage, secure, bclock) = (b.storage.clone(), b.secure.clone(), b.clock.clone());
    let again = start("bob-3", storage, secure, bclock, false);
    let after: Vec<_> = again
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .collect();
    assert_eq!(after.len(), n - 1);
    assert_eq!(after.last(), full.last());
}

#[test]
fn a_file_above_the_old_limit_arrives_intact_in_windows() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(9 * 1024 * 1024 + 123); // over the 8 MiB older versions took
    let id = a
        .core
        .send_file(
            &b.uid,
            "video.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    assert_eq!(file_of(b, &id).expect("file arrived").bytes, data);
    assert_eq!(state_of(a, &id), DeliveryState::Delivered);
}

#[test]
fn the_sender_never_has_more_than_one_window_in_flight_until_the_receiver_answers() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            sample(12_288 * 300),
            None,
        )
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    // The link sets itself up, Alice offers the file and Bob says where he is (five rounds, both ways); from then on Bob's
    // answers are lost, so nothing but the first window can go.
    let mut chunks = 0;
    for round in 0..40 {
        for (_, f) in a.transport.drain() {
            if round >= 5 && f.len() > 10_000 {
                chunks += 1;
            }
            b.core.frame_received(&au, &f);
        }
        for (_, f) in b.transport.drain() {
            if round < 5 {
                a.core.frame_received(&bu, &f);
            }
        }
    }
    assert_eq!(chunks, 64, "one window of 64 chunks, then it waits");
    assert!(file_of(&b, &id).is_none());
}

#[test]
fn files_up_to_fifty_megabytes_go_to_a_group_and_more_is_refused() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let gid = a.core.create_group("Trip", &[b.uid.clone()]).unwrap();
    assert!(a
        .core
        .send_group_file(
            &gid,
            "ok.bin",
            "application/octet-stream",
            vec![7; 50 * 1024 * 1024],
            None
        )
        .is_ok());
    assert_eq!(
        a.core.send_group_file(
            &gid,
            "no.bin",
            "application/octet-stream",
            vec![7; 50 * 1024 * 1024 + 1],
            None
        ),
        Err(privcord_engine::ErrorCode::BadFile)
    );
    // A direct chat takes the same file (and bigger ones: its limit is 500 MB).
    assert!(a
        .core
        .send_file(
            &b.uid,
            "ok2.bin",
            "application/octet-stream",
            vec![7; 50 * 1024 * 1024 + 1],
            None
        )
        .is_ok());
}

/// A 17 MB file crosses between two linked engines intact and is acknowledged (and prints how long the engine alone took).
#[test]
fn a_seventeen_megabyte_file_crosses_quickly() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(17 * 1024 * 1024);
    let started = std::time::Instant::now();
    let id = a
        .core
        .send_file(&b.uid, "clip.mp4", "video/mp4", data.clone(), None)
        .unwrap();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    let took = started.elapsed();
    eprintln!("17 MiB took {took:?}");
    assert_eq!(file_of(b, &id).expect("stored").bytes, data);
    assert_eq!(state_of(a, &id), DeliveryState::Delivered);
    // No time limit asserted: debug builds are many times slower than release (about 2 s), and a clock check is flaky on a
    // busy CI machine. The figure is printed for anyone watching for a regression.
}

/// How long the engine alone (no network, no phone) takes to move a big file: both ends, sealing, framing, checkpoints and
/// the final hash. Run it with `cargo test -p privcord-engine --release --test files -- --ignored --nocapture big_file`.
/// What a phone adds on top (radio, data channel, storage) is not in this number.
#[test]
#[ignore = "timing run, see the doc comment"]
fn big_file_engine_cpu_time() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(17 * 1024 * 1024);
    let started = std::time::Instant::now();
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let queued_in = started.elapsed();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [_, b] = all;
    let total = started.elapsed();
    let got = file_of(b, &id).expect("receiver stored the file");
    assert_eq!(got.bytes.len(), data.len());
    println!(
        "17 MiB: queued in {queued_in:?}, delivered by {total:?} ({:.1} MiB/s)",
        17.0 / total.as_secs_f64()
    );
}

#[test]
fn a_big_file_leaves_its_timing_in_the_diagnostics_log() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    // 40 chunks of 12 KiB: several acknowledgements, so each quarter shows up.
    let data = sample(40 * privcord_domain::limits::FILE_CHUNK_BYTES);
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    assert_eq!(file_of(b, &id).expect("stored").bytes, data);
    let log = a.core.diag_export("");
    assert!(
        log.contains("send progress") && log.contains("last answer took"),
        "{log}"
    );
}

/// A file is staged in the database while it arrives and is never left there: not once it is stored, not when it is
/// refused, and not when the transfer is abandoned.
#[test]
fn a_file_is_staged_while_it_arrives_and_staging_is_always_cleaned_up() {
    use privcord_ports::Storage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            sample(12_288 * 300),
            None,
        )
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    // Bob's answers stop after the handshake and the first window: he has staged that window, and the file is not his yet.
    for round in 0..40 {
        for (_, f) in a.transport.drain() {
            b.core.frame_received(&au, &f);
        }
        for (_, f) in b.transport.drain() {
            if round < 5 {
                a.core.frame_received(&bu, &f);
            }
        }
    }
    assert!(file_of(&b, &id).is_none());
    assert!(
        b.storage.part_read(&id, 0, 1).unwrap().is_some(),
        "the window that arrived is staged in the database"
    );
    // The link goes: what arrived is kept for the sender's next try, and goes after a day if nobody goes on from it.
    b.core.link_down(&au);
    b.clock.advance(61_000);
    b.core.tick();
    assert!(b.storage.part_read(&id, 0, 1).unwrap().is_some(), "kept");
    b.clock.advance(25 * 3_600_000);
    b.core.tick();
    assert_eq!(b.storage.part_read(&id, 0, 1).unwrap(), None, "expired");

    // A whole transfer ends with the file stored and nothing staged.
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(3 * 1024 * 1024 + 7);
    let id = a
        .core
        .send_file(
            &b.uid,
            "w.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    assert_eq!(file_of(b, &id).unwrap().bytes, data);
    assert_eq!(b.storage.part_read(&id, 0, 1).unwrap(), None);
    assert_eq!(state_of(a, &id), DeliveryState::Delivered);
}

/// A file staged in the database by the caller (as the phone does with a file it picked) is sent without ever being held
/// whole in memory by the engine, arrives intact, and a transfer cut off goes on from the staged bytes: the sender
/// resends only what the receiver did not get.
#[test]
fn a_staged_file_is_sent_and_a_cut_transfer_resumes_from_what_is_staged() {
    use privcord_domain::files::FileHasher;
    use privcord_ports::Storage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(12_288 * 200 + 5);
    let id = a.core.reserve_file_id().unwrap();
    let mut hash = FileHasher::new();
    for (k, piece) in data.chunks(100_000).enumerate() {
        a.storage
            .part_write(&id, data.len() as u64, (k * 100_000) as u64, piece)
            .unwrap();
        hash.update(piece);
    }
    // While it is being staged the sweep leaves it alone.
    a.clock.advance(61_000);
    a.core.tick();
    assert!(a.storage.part_read(&id, 0, 1).unwrap().is_some());
    let sent = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            FileBody::Staged {
                id: id.clone(),
                size: data.len(),
                sha256: hash.finish_b64(),
            },
            None,
        )
        .unwrap();
    assert_eq!(sent, id);
    assert_eq!(a.storage.part_read(&id, 0, 1).unwrap(), None, "committed");
    assert_eq!(file_of(&a, &id).unwrap().bytes, data);

    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    let delivered = pump_limited(&mut a, &mut b, 120);
    assert!(delivered >= 100);
    assert!(file_of(&b, &id).is_none());
    // The link goes: what arrived stays staged (nothing is copied to the key-value store) past the sweep.
    b.core.link_down(&au);
    a.core.link_down(&bu);
    a.transport.drain();
    b.transport.drain();
    b.clock.advance(61_000);
    b.core.tick();
    assert!(
        b.storage.part_read(&id, 0, 1).unwrap().is_some(),
        "kept for the next attempt"
    );
    // Bob restarts from the same storage and the file goes on from there.
    let (storage, secure, bclock) = (b.storage.clone(), b.secure.clone(), b.clock.clone());
    let mut b = start("bob-2", storage, secure, bclock, false);
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    let mut resent = 0;
    loop {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            break;
        }
        for (_, f) in fa {
            resent += usize::from(f.len() > 10_000);
            b.core.frame_received(&au, &f);
        }
        for (_, f) in fb {
            a.core.frame_received(&bu, &f);
        }
    }
    assert_eq!(file_of(&b, &id).expect("file arrived").bytes, data);
    assert_eq!(b.storage.part_read(&id, 0, 1).unwrap(), None);
    assert!(resent < 150, "resent {resent} of 201 chunks");
}

#[test]
fn a_file_is_turned_away_when_the_receivers_disk_has_no_room() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("erin", &clock), node("frank", &clock));
    befriend(&mut a, &mut b);
    // Frank's disk has 1 MiB free: a 100 byte file needs 64 MiB of margin.
    b.storage.set_free_bytes(Some(1 << 20));
    let id = a
        .core
        .send_file(&b.uid, "a.txt", "text/plain", sample(100), None)
        .unwrap();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [a, b] = all;
    assert!(file_of(b, &id).is_none(), "nothing was stored");
    assert_eq!(
        state_of(a, &id),
        DeliveryState::Failed,
        "the sender is told it was refused"
    );
}

#[test]
fn a_file_is_taken_when_the_disk_has_room_or_cannot_say() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("gina", &clock), node("hugo", &clock));
    befriend(&mut a, &mut b);
    b.storage.set_free_bytes(Some(10 << 30));
    let id = a
        .core
        .send_file(&b.uid, "a.txt", "text/plain", sample(100), None)
        .unwrap();
    let mut all = [&mut a, &mut b];
    link(&mut all, 0, 1);
    let [_, b] = all;
    assert!(file_of(b, &id).is_some());
}

#[test]
fn a_member_who_turned_a_group_file_away_is_not_sent_it_anyway() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    let gid = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    // Bob has no room; Carol is linked but does not answer, so the file stays owed to her.
    b.storage.set_free_bytes(Some(1 << 20));
    let mut all = [&mut a, &mut b, &mut c];
    link(&mut all, 0, 1);
    link(&mut all, 0, 2);
    let [a, b, _] = all;
    let id = a
        .core
        .send_group_file(&gid, "map.png", "image/png", sample(200_000), None)
        .unwrap();
    pump(&mut [&mut *a, &mut *b]);
    assert!(file_of(b, &id).is_none());
    // The wait for Bob's answer runs out: his "no" was the answer, so nothing more goes to him.
    clock.advance(11_000);
    a.core.tick();
    let to_bob = a
        .transport
        .drain()
        .into_iter()
        .filter(|(to, _)| *to == b.uid)
        .count();
    assert!(
        to_bob < 3,
        "{to_bob} frames went to Bob after he turned the file away"
    );
}

#[test]
fn a_transfer_resumed_from_an_old_checkpoint_keeps_its_staged_bytes() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let data = sample(12_288 * 200);
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            data.clone(),
            None,
        )
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    assert!(pump_limited(&mut a, &mut b, 100) >= 90);
    // The link goes (a checkpoint is saved) and comes back a day later, just before the sweep that would expire it.
    b.core.link_down(&au);
    a.core.link_down(&bu);
    a.transport.drain();
    b.transport.drain();
    clock.advance(24 * 3_600_000 + 1_000);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    // It goes on from the checkpoint, and the sweep runs while it does.
    let (mut chunks, mut ticked) = (0, false);
    loop {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            break;
        }
        for (_, f) in fa {
            chunks += usize::from(f.len() > 10_000);
            b.core.frame_received(&au, &f);
            if chunks == 10 && !ticked {
                ticked = true;
                b.core.tick();
            }
        }
        for (_, f) in fb {
            a.core.frame_received(&bu, &f);
        }
    }
    assert_eq!(file_of(&b, &id).expect("file arrived").bytes, data);
}

#[test]
fn a_send_that_ends_without_its_receipt_leaves_no_progress_bar() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    link(&mut [&mut a, &mut b], 0, 1);
    let mut events = a.core.subscribe();
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            sample(12_288 * 300),
            None,
        )
        .unwrap();
    // The offer, the answer, a window and its acknowledgements: the bar shows part of the file.
    for _ in 0..3 {
        for (_, f) in a.transport.drain() {
            b.core.frame_received(&a.uid, &f);
        }
        for (_, f) in b.transport.drain() {
            a.core.frame_received(&b.uid, &f);
        }
    }
    a.transport.drain();
    // Alice deletes it for everyone before it is through.
    a.core.delete_message(&id, true).unwrap();
    a.core.tick();
    let mut last = None;
    while let Ok((_, e)) = events.try_recv() {
        if let privcord_engine::EngineEvent::FileProgress {
            message_id,
            percent,
        } = e
        {
            if message_id == id {
                last = Some(percent);
            }
        }
    }
    assert_eq!(last, Some(100), "the progress bar goes");
}

#[test]
fn a_file_deleted_for_everyone_while_it_arrives_is_dropped_by_the_receiver() {
    use privcord_ports::Storage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    link(&mut [&mut a, &mut b], 0, 1);
    let mut events = b.core.subscribe();
    let id = a
        .core
        .send_file(
            &b.uid,
            "big.bin",
            "application/octet-stream",
            sample(12_288 * 300),
            None,
        )
        .unwrap();
    for _ in 0..3 {
        for (_, f) in a.transport.drain() {
            b.core.frame_received(&a.uid, &f);
        }
        for (_, f) in b.transport.drain() {
            a.core.frame_received(&b.uid, &f);
        }
    }
    assert!(b.storage.part_read(&id, 0, 1).unwrap().is_some(), "staged");
    a.core.delete_message(&id, true).unwrap();
    pump(&mut [&mut a, &mut b]);
    assert!(file_of(&b, &id).is_none(), "never stored");
    assert_eq!(
        b.storage.part_read(&id, 0, 1).unwrap(),
        None,
        "nothing kept"
    );
    let mut last = None;
    while let Ok((_, e)) = events.try_recv() {
        if let privcord_engine::EngineEvent::FileProgress {
            message_id,
            percent,
        } = e
        {
            if message_id == id {
                last = Some(percent);
            }
        }
    }
    assert_eq!(last, Some(100), "the progress bar goes");
}

#[test]
fn a_group_file_offered_before_the_member_knows_the_group_arrives_without_waiting_for_a_retry() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    befriend(&mut b, &mut c);
    let gid = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    let mut all = [&mut a, &mut b, &mut c];
    link(&mut all, 0, 1);
    let [a, b, c] = all;
    // Bob knows the group; Carol has not heard of it yet when Bob's file is offered to her.
    let data = sample(20_000);
    let id = b
        .core
        .send_group_file(&gid, "map.png", "image/png", data.clone(), None)
        .unwrap();
    let mut all = [&mut *a, &mut *b, &mut *c];
    link(&mut all, 1, 2);
    let [_, b, c] = all;
    // No clock moves: nothing waits for the sender's retry.
    pump(&mut [&mut *b, &mut *c]);
    assert_eq!(file_of(c, &id).expect("arrived").bytes, data);
}

#[test]
fn an_old_empty_checkpoint_index_does_not_disable_future_resumes() {
    use privcord_ports::{Storage, StorageOp};
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    b.storage
        .apply(&[StorageOp::SetKv {
            key: "file.parts".into(),
            value: vec![],
        }])
        .unwrap();
    let data = sample(12_288 * 130);
    let id = a
        .core
        .send_file(&b.uid, "test.bin", "application/octet-stream", data, None)
        .unwrap();
    let (au, bu) = (a.uid.clone(), b.uid.clone());
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    pump_limited(&mut a, &mut b, 100);
    assert!(file_of(&b, &id).is_none());
    assert!(b
        .storage
        .kv(&format!("file.part.{id}"))
        .unwrap()
        .is_some_and(|v| !v.is_empty()));
}

#[test]
fn incoming_direct_file_is_refused_if_privacy_changes_mid_transfer() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    let (ac, bc) = (
        a.core.own_card(None).unwrap(),
        b.core.own_card(None).unwrap(),
    );
    a.core.add_contact(&bc, ContactTrust::Introduced).unwrap();
    b.core.add_contact(&ac, ContactTrust::Introduced).unwrap();
    link(&mut [&mut a, &mut b], 0, 1);
    let id = a
        .core
        .send_file(
            &b.uid,
            "test.bin",
            "application/octet-stream",
            sample(12_288 * 4),
            None,
        )
        .unwrap();
    // Deliver the offer, then the receiver's file_have but not any file chunks yet.
    for (_, frame) in a.transport.drain() {
        b.core.frame_received(&a.uid, &frame);
    }
    for (_, frame) in b.transport.drain() {
        a.core.frame_received(&b.uid, &frame);
    }
    b.core.set_group_only(true).unwrap();
    let held = a.transport.drain();
    assert!(!held.is_empty(), "the offer got an answer");
    for (_, frame) in held {
        b.core.frame_received(&a.uid, &frame);
    }
    pump(&mut [&mut a, &mut b]);
    assert!(file_of(&b, &id).is_none());
}

#[test]
fn late_file_ack_from_removed_group_member_cannot_trigger_more_chunks() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    let gid = a
        .core
        .create_group("Trip", &[b.uid.clone(), c.uid.clone()])
        .unwrap();
    link(&mut [&mut a, &mut b, &mut c], 0, 1);
    link(&mut [&mut a, &mut b, &mut c], 0, 2);
    let id = a
        .core
        .send_group_file(
            &gid,
            "test.bin",
            "application/octet-stream",
            sample(12_288 * 100),
            None,
        )
        .unwrap();
    for (to, frame) in a.transport.drain() {
        if to == b.uid {
            b.core.frame_received(&a.uid, &frame);
        }
    }
    for (_, frame) in b.transport.drain() {
        a.core.frame_received(&b.uid, &frame);
    }
    let window = a.transport.drain();
    assert!(window
        .iter()
        .any(|(to, f)| to == &b.uid && f.len() > 10_000));
    for (to, frame) in window {
        if to == b.uid {
            b.core.frame_received(&a.uid, &frame);
        }
    }
    let ack = b.transport.drain();
    assert!(!ack.is_empty());
    assert!(file_of(&b, &id).is_none());
    a.core.remove_group_member(&gid, &b.uid).unwrap();
    a.transport.drain(); // group update frames are not attachment data
    for (_, frame) in ack {
        a.core.frame_received(&b.uid, &frame);
    }
    assert!(!a
        .transport
        .drain()
        .iter()
        .any(|(to, f)| to == &b.uid && f.len() > 10_000));
}

#[test]
fn conversation_wipe_reports_unreadable_checkpoint_index_as_failure() {
    use privcord_domain::ConversationId;
    use privcord_ports::{Storage, StorageOp};
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let damaged = b"{bad".to_vec();
    a.storage
        .apply(&[StorageOp::SetKv {
            key: "file.parts".into(),
            value: damaged.clone(),
        }])
        .unwrap();
    let result = a
        .core
        .kill_switch_conversation(ConversationId::Direct(b.uid), false);
    assert!(!result.summarize().complete);
    assert_eq!(a.storage.kv("file.parts").unwrap(), Some(damaged));
}

#[test]
fn wiping_one_chat_does_not_erase_a_checkpoint_with_unreadable_owner() {
    use privcord_domain::{ConversationId, MessageId};
    use privcord_ports::{Storage, StorageOp};
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let id = MessageId::new("unknown-owner-part").unwrap();
    a.storage.part_write(&id, 4, 0, &[1, 2, 3, 4]).unwrap();
    a.storage
        .apply(&[
            StorageOp::SetKv {
                key: "file.parts".into(),
                value: serde_json::to_vec(&vec![id.to_string()]).unwrap(),
            },
            StorageOp::SetKv {
                key: format!("file.part.{id}"),
                value: b"{bad".to_vec(),
            },
        ])
        .unwrap();
    let result = a
        .core
        .kill_switch_conversation(ConversationId::Direct(b.uid), false);
    assert!(!result.summarize().complete);
    assert_eq!(
        a.storage.part_read(&id, 0, 4).unwrap(),
        Some(vec![1, 2, 3, 4])
    );
}
