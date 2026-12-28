//! Engine integration tests: two engines talking through mock adapters, with the network under the test's control.
//! These run the real identity, crypto, handshake, storage-port and delivery logic; only the radio and the disk are fakes.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::{
    card::ContactCard, identity::Identity, rng::SeededEntropy, secure_channel::SecureChannel,
};
use privcord_domain::{
    message::{ChatMessage, DeliveryState},
    privacy::ContactTrust,
    state::{ConnectionFailure, ConnectionPath, ConnectionState},
    ConversationId, MessageId, UserId,
};
use privcord_engine::{
    core::{
        DIRECT_TEXT_DELIVERY_WINDOW_MS, MAX_OUTBOX_ENTRIES, RETRY_AFTER_MS, TEXT_DELIVERY_WINDOW_MS,
    },
    Core, EngineEvent, ErrorCode, EventStream, LinkSecurity, Ports,
};
use privcord_ports::{
    testing::{FakeClock, MemorySecureStore, MemoryStorage, RecordingNotifier, RecordingTransport},
    Clock, Notification, OutboxEntry, Storage, StorageOp, StoredMessage,
};
use serde_json::{json, Value};
use std::sync::Arc;

struct Node {
    core: Core,
    transport: Arc<RecordingTransport>,
    storage: Arc<MemoryStorage>,
    secure: Arc<MemorySecureStore>,
    notifier: Arc<RecordingNotifier>,
    clock: Arc<FakeClock>,
    events: EventStream,
    phrase: String,
}

fn boot(
    seed: &str,
    storage: Arc<MemoryStorage>,
    secure: Arc<MemorySecureStore>,
    clock: Arc<FakeClock>,
) -> Node {
    let transport = RecordingTransport::new();
    let notifier = RecordingNotifier::new();
    let ports = Ports {
        storage: storage.clone(),
        secure: secure.clone(),
        transport: transport.clone(),
        clock: clock.clone(),
        notifier: notifier.clone(),
        entropy: Box::new(SeededEntropy::new(seed)),
    };
    let mut core = Core::new(ports).unwrap();
    let events = core.subscribe();
    Node {
        core,
        transport,
        storage,
        secure,
        notifier,
        clock,
        events,
        phrase: String::new(),
    }
}

fn fresh(seed: &str, clock: &Arc<FakeClock>) -> Node {
    let mut n = boot(
        seed,
        MemoryStorage::new(),
        MemorySecureStore::new(),
        clock.clone(),
    );
    n.phrase = n.core.create_identity().unwrap().to_string();
    n
}

/// Two people who have swapped cards (verified), not yet connected.
fn pair() -> (Node, Node, UserId, UserId) {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = fresh("alice", &clock);
    let mut b = fresh("bob", &clock);
    let (au, bu) = (
        a.core.own_uid().unwrap().clone(),
        b.core.own_uid().unwrap().clone(),
    );
    let (ac, bc) = (
        a.core.own_card(Some("Alice")).unwrap(),
        b.core.own_card(Some("Bob")).unwrap(),
    );
    assert_eq!(a.core.add_contact(&bc, ContactTrust::Verified).unwrap(), bu);
    assert_eq!(b.core.add_contact(&ac, ContactTrust::Verified).unwrap(), au);
    (a, b, au, bu)
}

/// Bring the link up on both ends and let the handshakes complete.
fn connect(a: &mut Node, b: &mut Node, au: &UserId, bu: &UserId) {
    a.transport.set_connected(bu, true);
    b.transport.set_connected(au, true);
    a.core.link_up(bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(au, ConnectionPath::DirectLan).unwrap();
    pump(a, b, au, bu);
}

/// Deliver everything in flight, both ways, until quiet. Returns how many frames moved.
fn pump(a: &mut Node, b: &mut Node, au: &UserId, bu: &UserId) -> usize {
    let mut moved = 0;
    loop {
        let from_a = a.transport.drain();
        let from_b = b.transport.drain();
        if from_a.is_empty() && from_b.is_empty() {
            return moved;
        }
        for (_, f) in from_a {
            moved += 1;
            b.core.frame_received(au, &f);
        }
        for (_, f) in from_b {
            moved += 1;
            a.core.frame_received(bu, &f);
        }
    }
}

/// Let time pass the way it does in life: in small steps, with both sides ticking and their pings and pongs delivered.
/// (Jumping the clock in one go would look like a silent link, which the engine rightly declares dead.)
fn pass_time(a: &mut Node, b: &mut Node, au: &UserId, bu: &UserId, ms: i64) {
    let mut left = ms;
    while left > 0 {
        let step = left.min(2_000);
        a.clock.advance(step);
        left -= step;
        a.core.tick();
        b.core.tick();
        pump(a, b, au, bu);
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

fn status(n: &Node, id: &privcord_domain::MessageId) -> DeliveryState {
    n.core
        .snapshot()
        .messages
        .iter()
        .flat_map(|(_, v)| v)
        .find(|m| &m.message_id == id)
        .unwrap()
        .delivery_state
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
fn identity_is_created_once_persists_and_recovers_from_its_phrase() {
    let clock = FakeClock::at(1);
    let mut n = boot(
        "id",
        MemoryStorage::new(),
        MemorySecureStore::new(),
        clock.clone(),
    );
    assert_eq!(n.core.own_card(None).unwrap_err(), ErrorCode::NoIdentity);
    let phrase = n.core.create_identity().unwrap();
    let uid = n.core.own_uid().unwrap().clone();
    assert_eq!(
        n.core.create_identity().unwrap_err(),
        ErrorCode::IdentityExists
    );
    // The same identity comes back after a restart (secure storage) and from the phrase on another device.
    let again = boot("id2", n.storage.clone(), n.secure.clone(), clock.clone());
    assert_eq!(again.core.own_uid(), Some(&uid));
    let mut other = boot(
        "other",
        MemoryStorage::new(),
        MemorySecureStore::new(),
        clock,
    );
    other.core.recover_identity(&phrase, "").unwrap();
    assert_eq!(other.core.own_uid(), Some(&uid));
    assert_eq!(
        other.core.recover_identity(&phrase, "").unwrap_err(),
        ErrorCode::IdentityExists
    );
    let mut bad = boot(
        "bad",
        MemoryStorage::new(),
        MemorySecureStore::new(),
        FakeClock::at(1),
    );
    assert_eq!(
        bad.core
            .recover_identity("not a real phrase", "")
            .unwrap_err(),
        ErrorCode::InvalidPhrase
    );
}

#[test]
fn contacts_are_validated_and_trust_never_drops() {
    let (mut a, _b, _au, bu) = pair();
    assert_eq!(
        a.core
            .add_contact("garbage", ContactTrust::Verified)
            .unwrap_err(),
        ErrorCode::InvalidCard
    );
    let own = a.core.own_card(None).unwrap();
    assert_eq!(
        a.core
            .add_contact(&own, ContactTrust::Verified)
            .unwrap_err(),
        ErrorCode::OwnCard
    );
    // Meeting Bob again as "introduced" does not demote a verified contact.
    let bc = ContactCard::decode(&_b.core.own_card(Some("Bob")).unwrap()).unwrap();
    let _ = bc;
    let card = _b.core.own_card(Some("Bob")).unwrap();
    a.core.add_contact(&card, ContactTrust::Introduced).unwrap();
    let view = a
        .core
        .snapshot()
        .contacts
        .into_iter()
        .find(|c| c.uid == bu)
        .unwrap();
    assert_eq!(view.trust, ContactTrust::Verified);
    assert_eq!(view.safety_number.split(' ').count(), 6);
    // Both sides compute the same safety number.
    assert_eq!(view.safety_number, _b.core.safety_number(&_au).unwrap());
    // Checking safety numbers does not change trust.
    a.core.set_checked(&bu, true).unwrap();
    let v = a
        .core
        .snapshot()
        .contacts
        .into_iter()
        .find(|c| c.uid == bu)
        .unwrap();
    assert!(v.checked);
    assert_eq!(v.trust, ContactTrust::Verified);
}

#[test]
fn two_engines_authenticate_and_exchange_messages_with_receipts() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connected {
            path: ConnectionPath::DirectLan
        }
    );
    assert_eq!(
        state_of(&b, &au),
        ConnectionState::Connected {
            path: ConnectionPath::DirectLan
        }
    );

    let id = a.core.send_message(&bu, "héllo Bob ✓ 😀", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["héllo Bob ✓ 😀"]);
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
    assert_eq!(a.core.snapshot().queued, 0, "the receipt clears the outbox");
    assert!(
        matches!(b.notifier.taken().as_slice(), [Notification::MessageReceived { preview, silent: false, .. }] if preview.starts_with("héllo"))
    );

    // A reply quotes the original, and reading is reported back.
    b.clock.advance(1000); // the order is by the sender's clock, so give the reply a later time
    let reply = b.core.send_message(&au, "hi Alice", Some(&id)).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    let quoted = a.core.snapshot().messages[0]
        .1
        .iter()
        .find(|m| m.message_id == reply)
        .unwrap()
        .reply_to
        .clone()
        .unwrap();
    assert_eq!(quoted.id, id.to_string());
    assert_eq!(status(&b, &reply), DeliveryState::Delivered);
    a.core
        .mark_conversation_read(&privcord_domain::ConversationId::Direct(bu.clone()))
        .unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(status(&b, &reply), DeliveryState::Read);
    assert_eq!(texts(&a, &bu), vec!["héllo Bob ✓ 😀", "hi Alice"]);
}

#[test]
fn messages_written_offline_are_kept_and_sent_when_the_link_comes_up() {
    let (mut a, mut b, au, bu) = pair();
    let id = a
        .core
        .send_message(&bu, "while you were away", None)
        .unwrap();
    assert_eq!(status(&a, &id), DeliveryState::Queued);
    assert_eq!(a.core.snapshot().queued, 1);
    connect(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["while you were away"]);
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
    assert_eq!(a.core.snapshot().queued, 0);
}

#[test]
fn outbox_capacity_keeps_pending_work_intact_and_admits_a_group_atomically() {
    let (mut a, _, au, bu) = pair();
    let carol = fresh("carol", &a.clock);
    let card = carol.core.own_card(Some("Carol")).unwrap();
    let cu = a.core.add_contact(&card, ContactTrust::Verified).unwrap();
    let group = a
        .core
        .create_group("Trip", &[bu.clone(), cu.clone()])
        .unwrap();
    let now = a.clock.now_ms();
    let mut ops = Vec::with_capacity((MAX_OUTBOX_ENTRIES - 1) * 2);
    for n in 0..MAX_OUTBOX_ENTRIES - 1 {
        let id = MessageId::new(format!("existing-{n}")).unwrap();
        ops.push(StorageOp::InsertMessage(StoredMessage {
            conversation: ConversationId::Direct(bu.clone()),
            message: ChatMessage::outgoing(au.clone(), "pending", now, id.clone(), None).unwrap(),
        }));
        ops.push(StorageOp::PutOutbox(OutboxEntry {
            message_id: id,
            recipient: bu.clone(),
            attempts: 0,
            next_try_ms: now,
            expires_at_ms: None,
            can_cancel_group_send: false,
        }));
    }
    a.storage.apply(&ops).unwrap();
    let (storage, secure, clock) = (a.storage.clone(), a.secure.clone(), a.clock.clone());
    drop(a);
    let mut a = boot("alice-restarted", storage, secure, clock);
    assert_eq!(a.storage.outbox().unwrap().len(), MAX_OUTBOX_ENTRIES - 1);
    let before = a.storage.messages().unwrap().len();
    assert_eq!(
        a.core.send_group_message(&group, "needs two slots", None),
        Err(ErrorCode::OutboxFull)
    );
    assert_eq!(a.storage.outbox().unwrap().len(), MAX_OUTBOX_ENTRIES - 1);
    assert_eq!(a.storage.messages().unwrap().len(), before);

    let last_slot = a.core.send_message(&cu, "last slot", None).unwrap();
    assert_eq!(a.storage.outbox().unwrap().len(), MAX_OUTBOX_ENTRIES);
    assert_eq!(a.core.retry_message(&last_slot), Ok(()));
    assert_eq!(
        a.core
            .send_file(&bu, "note.txt", "text/plain", b"test".to_vec(), None),
        Err(ErrorCode::OutboxFull)
    );
    assert_eq!(
        a.core.send_message(&bu, "queue is full", None),
        Err(ErrorCode::OutboxFull)
    );
    assert_eq!(a.storage.messages().unwrap().len(), before + 1);

    a.core.send_message(&au, "local note", None).unwrap();
    assert_eq!(a.storage.outbox().unwrap().len(), MAX_OUTBOX_ENTRIES);
    let scheduled = a
        .core
        .schedule_message(bu.as_str(), false, "send later", now)
        .unwrap();
    a.core.tick();
    assert_eq!(a.core.scheduled()[0].id, scheduled);
    assert_eq!(a.storage.outbox().unwrap().len(), MAX_OUTBOX_ENTRIES);
    a.core.delete_message(&last_slot, false).unwrap();
    a.core.tick();
    assert!(a.core.scheduled().is_empty());
    assert_eq!(a.storage.outbox().unwrap().len(), MAX_OUTBOX_ENTRIES);

    for n in 0..2 {
        a.core
            .delete_message(&MessageId::new(format!("existing-{n}")).unwrap(), false)
            .unwrap();
    }
    let sent = a
        .core
        .send_group_message(&group, "two slots available", None)
        .unwrap();
    let outbox = a.storage.outbox().unwrap();
    assert_eq!(outbox.len(), MAX_OUTBOX_ENTRIES);
    assert_eq!(
        outbox
            .iter()
            .filter(|entry| entry.message_id == sent)
            .count(),
        2
    );
}

#[test]
fn a_lost_receipt_causes_a_resend_that_is_stored_once() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    let id = a.core.send_message(&bu, "once only", None).unwrap();
    // Deliver the message to Bob but lose his receipt on the way back.
    for (_, f) in a.transport.drain() {
        b.core.frame_received(&au, &f);
    }
    drop(b.transport.drain());
    assert_eq!(status(&a, &id), DeliveryState::Sent);
    // Nothing happens until the retry time; then Alice sends again.
    a.core.tick();
    assert!(a.transport.drain().is_empty());
    pass_time(&mut a, &mut b, &au, &bu, RETRY_AFTER_MS + 1);
    assert_eq!(
        texts(&b, &au),
        vec!["once only"],
        "stored once despite two deliveries"
    );
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
}

#[test]
fn an_unacknowledged_message_survives_a_restart_between_authenticated_routes() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    let id = a
        .core
        .send_message(&bu, "carry across routes", None)
        .unwrap();
    for (_, frame) in a.transport.drain() {
        b.core.frame_received(&au, &frame);
    }
    drop(b.transport.drain());
    assert_eq!(status(&a, &id), DeliveryState::Sent);
    assert_eq!(
        a.storage.outbox().unwrap()[0].next_try_ms,
        a.clock.now_ms() + RETRY_AFTER_MS
    );

    a.core.link_down(&bu);
    b.core.link_down(&au);
    assert_eq!(a.storage.outbox().unwrap()[0].next_try_ms, a.clock.now_ms());
    let (storage, secure, clock) = (a.storage.clone(), a.secure.clone(), a.clock.clone());
    drop(a);
    let mut a = boot("alice-restarted", storage, secure, clock);
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core
        .link_up_with(&bu, ConnectionPath::Bluetooth, LinkSecurity::Layered)
        .unwrap();
    assert_eq!(status(&a, &id), DeliveryState::Sent);
    b.core
        .link_up_with(&au, ConnectionPath::Bluetooth, LinkSecurity::Layered)
        .unwrap();
    pump(&mut a, &mut b, &au, &bu);

    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connected {
            path: ConnectionPath::Bluetooth
        }
    );
    assert_eq!(texts(&b, &au), vec!["carry across routes"]);
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
    assert!(a.storage.outbox().unwrap().is_empty());
}

#[test]
fn cancelling_unsent_text_clears_the_persistent_outbox_before_reconnection() {
    let (mut a, mut b, au, bu) = pair();
    let id = a
        .core
        .send_message(&bu, "cancel before reconnecting", None)
        .unwrap();
    assert_eq!(status(&a, &id), DeliveryState::Queued);
    a.storage.fail_next_applies(1);
    assert!(a
        .core
        .chat_tool("cancel_queued_send", id.as_str(), "")
        .is_err());
    assert_eq!(status(&a, &id), DeliveryState::Queued);
    assert_eq!(a.storage.outbox().unwrap().len(), 1);
    assert_eq!(
        a.core
            .chat_tool("cancel_queued_send", id.as_str(), "")
            .unwrap(),
        "true"
    );
    assert!(a.storage.outbox().unwrap().is_empty());

    let mut a = boot(
        "alice",
        a.storage.clone(),
        a.secure.clone(),
        a.clock.clone(),
    );
    connect(&mut a, &mut b, &au, &bu);
    assert!(texts(&b, &au).is_empty());
    let delivered = a.core.send_message(&bu, "already delivered", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(status(&a, &delivered), DeliveryState::Delivered);
    assert_eq!(
        a.core
            .chat_tool("cancel_queued_send", delivered.as_str(), "")
            .unwrap(),
        "false"
    );
    assert_eq!(texts(&a, &bu), ["already delivered"]);
}

#[test]
fn direct_texts_expire_after_restart_and_can_be_retried_explicitly() {
    let (mut a, mut b, au, bu) = pair();
    let id = a.core.send_message(&bu, "keep my text", None).unwrap();
    let deadline = a.clock.now_ms() + DIRECT_TEXT_DELIVERY_WINDOW_MS;
    assert_eq!(a.storage.outbox().unwrap()[0].expires_at_ms, Some(deadline));
    a.clock.advance(DIRECT_TEXT_DELIVERY_WINDOW_MS);
    let mut a = boot(
        "alice",
        a.storage.clone(),
        a.secure.clone(),
        a.clock.clone(),
    );
    // Before the first tick, reconnect must not transmit the expired message.
    connect(&mut a, &mut b, &au, &bu);
    assert!(texts(&b, &au).is_empty());
    a.storage.fail_next_applies(1);
    a.core.tick();
    assert_eq!(a.storage.outbox().unwrap().len(), 1);
    assert_eq!(status(&a, &id), DeliveryState::Queued);
    a.core.tick();
    assert!(a.storage.outbox().unwrap().is_empty());
    assert_eq!(status(&a, &id), DeliveryState::Expired);
    assert_eq!(texts(&a, &bu), ["keep my text"]);
    a.core.retry_message(&id).unwrap();
    assert_eq!(
        a.storage.outbox().unwrap()[0].expires_at_ms,
        Some(deadline + DIRECT_TEXT_DELIVERY_WINDOW_MS),
    );
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), ["keep my text"]);
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
}

#[test]
fn native_backup_keeps_a_direct_text_delivery_deadline() {
    let (mut a, _, _, bu) = pair();
    let id = a
        .core
        .send_message(&bu, "pending in the backup", None)
        .unwrap();
    let deadline = a.clock.now_ms() + DIRECT_TEXT_DELIVERY_WINDOW_MS;
    let backup = a.core.export_backup("a test backup passphrase").unwrap();
    a.clock.advance(DIRECT_TEXT_DELIVERY_WINDOW_MS + 1);
    let mut restored = boot(
        "restored",
        MemoryStorage::new(),
        MemorySecureStore::new(),
        a.clock,
    );
    restored.core.recover_identity(&a.phrase, "").unwrap();
    restored
        .core
        .import_backup(&backup, "a test backup passphrase")
        .unwrap();
    assert_eq!(
        restored.storage.outbox().unwrap()[0].expires_at_ms,
        Some(deadline)
    );
    restored.core.tick();
    assert_eq!(status(&restored, &id), DeliveryState::Expired);
    assert!(restored.storage.outbox().unwrap().is_empty());
}

#[test]
fn native_backup_keeps_group_text_delivery_deadlines() {
    let (mut a, _, _, bu) = pair();
    let group = a
        .core
        .create_group("Trip", std::slice::from_ref(&bu))
        .unwrap();
    let id = a
        .core
        .send_group_message(&group, "group reminder", None)
        .unwrap();
    let deadline = a.clock.now_ms() + TEXT_DELIVERY_WINDOW_MS;
    let backup = a.core.export_backup("a test backup passphrase").unwrap();
    a.clock.advance(TEXT_DELIVERY_WINDOW_MS);
    let mut restored = boot(
        "restored",
        MemoryStorage::new(),
        MemorySecureStore::new(),
        a.clock,
    );
    restored.core.recover_identity(&a.phrase, "").unwrap();
    restored
        .core
        .import_backup(&backup, "a test backup passphrase")
        .unwrap();
    let pending = restored.storage.outbox().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message_id, id);
    assert_eq!(pending[0].recipient, bu);
    assert_eq!(pending[0].expires_at_ms, Some(deadline));
    restored.core.tick();
    assert!(restored.storage.outbox().unwrap().is_empty());
    assert_eq!(status(&restored, &id), DeliveryState::Expired);
}

#[test]
fn native_backup_keeps_a_file_delivery_deadline_and_attachment() {
    let (mut a, _, _, bu) = pair();
    let id = a
        .core
        .send_file(
            &bu,
            "note.txt",
            "text/plain",
            b"file to keep".to_vec(),
            None,
        )
        .unwrap();
    let deadline = a.storage.outbox().unwrap()[0].expires_at_ms.unwrap();
    let backup = a.core.export_backup("a test backup passphrase").unwrap();
    let mut restored = boot(
        "restored",
        MemoryStorage::new(),
        MemorySecureStore::new(),
        a.clock,
    );
    restored.core.recover_identity(&a.phrase, "").unwrap();
    restored
        .core
        .import_backup(&backup, "a test backup passphrase")
        .unwrap();
    let pending = restored.storage.outbox().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].message_id, id);
    assert_eq!(pending[0].expires_at_ms, Some(deadline));
    assert_eq!(
        restored.core.file(&id).unwrap().unwrap().bytes,
        b"file to keep"
    );
}

#[test]
fn unanswered_text_retries_back_off_without_blocking_new_messages() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    let id = a.core.send_message(&bu, "keeps waiting", None).unwrap();
    drop(a.transport.drain());
    let pending = |a: &Node| {
        a.storage
            .outbox()
            .unwrap()
            .into_iter()
            .find(|e| e.message_id == id)
            .unwrap()
    };
    for (attempts, target_ms) in [
        (1, 20_000),
        (2, 40_000),
        (3, 80_000),
        (4, 120_000),
        (5, 120_000),
    ] {
        let entry = pending(&a);
        let wait = entry.next_try_ms - a.clock.now_ms();
        assert_eq!(entry.attempts, attempts);
        assert!(
            (target_ms - 999..=target_ms).contains(&wait),
            "retry wait {wait}"
        );
        pass_time(&mut a, &mut b, &au, &bu, wait - 1);
        assert_eq!(pending(&a).attempts, attempts);
        a.clock.advance(1);
        a.core.tick();
        drop(a.transport.drain());
    }

    let newer = a.core.send_message(&bu, "new message", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["new message"]);
    assert_eq!(status(&a, &newer), DeliveryState::Delivered);
    assert_eq!(status(&a, &id), DeliveryState::Sent);
}

#[test]
fn replayed_tampered_and_oversized_frames_are_dropped() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    a.core.send_message(&bu, "real", None).unwrap();
    let frames = a.transport.drain();
    assert_eq!(frames.len(), 1);
    let original = frames[0].1.clone();

    // One changed character in the ciphertext: refused.
    let mut v: Value = serde_json::from_str(&original).unwrap();
    let ct = v["ct"].as_str().unwrap().to_owned();
    v["ct"] = format!(
        "{}{}",
        &ct[..ct.len() - 2],
        if ct.ends_with("AA") { "BB" } else { "AA" }
    )
    .into();
    b.core.frame_received(&au, &v.to_string());
    assert!(texts(&b, &au).is_empty());

    // The real one works, and playing it again changes nothing.
    b.core.frame_received(&au, &original);
    b.core.frame_received(&au, &original);
    assert_eq!(texts(&b, &au), vec!["real"]);
    assert_eq!(
        b.transport.drain().len(),
        1,
        "only one receipt, the replay got none"
    );

    // Unauthenticated plaintext, junk, and a huge frame are ignored.
    b.core.frame_received(&au, &json!({ "v": 1, "kind": "message", "messageId": "x", "clientMessageId": "x", "senderId": au.to_string(), "text": "plain", "clientCreatedAt": 5 }).to_string());
    b.core.frame_received(&au, "not json");
    b.core.frame_received(&au, &"x".repeat(200 * 1024));
    assert_eq!(texts(&b, &au), vec!["real"]);
}

#[test]
fn an_impostor_cannot_complete_the_handshake() {
    let (_a, mut b, au, bu) = pair();
    b.transport.set_connected(&au, true);
    b.core.link_up(&au, ConnectionPath::Bluetooth).unwrap();
    let _ours = b.transport.drain();
    // Mallory answers as Alice but signs with her own key.
    let mallory = Identity::generate(&mut SeededEntropy::new("mallory")).unwrap();
    let alice_card = ContactCard::decode(&_a.core.own_card(None).unwrap())
        .unwrap()
        .card;
    let fake = SecureChannel::new(
        au.as_str(),
        bu.as_str(),
        alice_card.sign.clone(),
        &mut SeededEntropy::new("m"),
    )
    .unwrap();
    let hello = fake.hello(&mallory).unwrap();
    b.core.frame_received(&au, &hello.to_value().to_string());
    assert_eq!(
        state_of(&b, &au),
        ConnectionState::Failed {
            reason: ConnectionFailure::AuthenticationFailed
        }
    );
    // And nothing she sends afterwards is believed.
    b.core.frame_received(
        &au,
        &json!({ "v": 1, "kind": "sc_data", "n": 0, "ct": "AAAA" }).to_string(),
    );
    assert!(texts(&b, &au).is_empty());
}

#[test]
fn a_message_that_claims_another_sender_is_refused() {
    use privcord_crypto::secure_channel::Hello;
    let (a, mut b, au, bu) = pair();
    // A peer that really holds Alice's key completes the handshake with Bob, then puts someone else's name on a message.
    let alice = Identity::from_phrase(&a.phrase, "").unwrap();
    assert_eq!(alice.uid().unwrap(), au);
    let bob_card = ContactCard::decode(&b.core.own_card(None).unwrap())
        .unwrap()
        .card;
    b.transport.set_connected(&au, true);
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    let bob_hello =
        Hello::from_value(&serde_json::from_str(&b.transport.drain()[0].1).unwrap()).unwrap();
    let mut chan = SecureChannel::new(
        au.as_str(),
        bu.as_str(),
        bob_card.sign.clone(),
        &mut SeededEntropy::new("forger"),
    )
    .unwrap();
    b.core
        .frame_received(&au, &chan.hello(&alice).unwrap().to_value().to_string());
    chan.accept(&bob_hello).unwrap();
    // Protocol v2: the post-quantum channel inside the link, done by hand as well.
    use privcord_crypto::{
        pq_channel::{PqChannel, PqData, PqHello, PqKem},
        secure_channel::Data,
    };
    let mut rng = SeededEntropy::new("forger-pq");
    let mut pq = PqChannel::new(au.as_str(), bu.as_str(), bob_card.sign.clone(), &mut rng).unwrap();
    let from_bob = |chan: &mut SecureChannel, b: &Node| -> Vec<Value> {
        b.transport
            .drain()
            .into_iter()
            .map(|(_, f)| {
                chan.decrypt(&Data::from_value(&serde_json::from_str(&f).unwrap()).unwrap())
                    .unwrap()
            })
            .collect()
    };
    let bob_pq_hello = from_bob(&mut chan, &b)
        .into_iter()
        .find_map(|v| PqHello::from_value(&v))
        .unwrap();
    let my_kem = pq.on_hello(&bob_pq_hello, &mut rng).unwrap();
    for frame in [pq.hello(&alice).to_value(), my_kem.to_value()] {
        b.core
            .frame_received(&au, &chan.encrypt(&frame).unwrap().to_value().to_string());
    }
    let bob_kem = from_bob(&mut chan, &b)
        .into_iter()
        .find_map(|v| PqKem::from_value(&v))
        .unwrap();
    pq.on_kem(&bob_kem).unwrap();
    let _ = PqData::from_value;
    let mut send = |sender: &str, id: &str| {
        let frame = json!({ "v": 1, "kind": "message", "messageId": id, "clientMessageId": id, "senderId": sender, "text": "from someone", "clientCreatedAt": 5 });
        let wrapped = pq.encrypt(&frame).unwrap().to_value();
        b.core
            .frame_received(&au, &chan.encrypt(&wrapped).unwrap().to_value().to_string());
    };
    // Message ids carry their author's tag (16 hex digits of a hash of the id): one under someone else's tag is refused
    // even from the right sender, so nobody can take the id of a message another person is about to send.
    let tag = |u: &UserId| {
        let mut t = privcord_crypto::kdf::sha256_hex(format!("duocord-msg-v2|{u}").as_bytes());
        t.truncate(16);
        t
    };
    let honest = format!("{}-00000000000000000000000000000001", tag(&au));
    send(
        "somebody-else",
        &format!("{}-00000000000000000000000000000002", tag(&au)),
    );
    send(
        au.as_str(),
        &format!("{}-00000000000000000000000000000003", tag(&bu)),
    );
    send(au.as_str(), "m-untagged");
    send(au.as_str(), &honest);
    assert_eq!(texts(&b, &au), vec!["from someone"]);
    assert_eq!(
        b.core.snapshot().messages[0].1[0].message_id.as_str(),
        honest
    );
}

#[test]
fn group_only_privacy_blocks_direct_messages_from_introduced_people_but_not_verified_ones() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = fresh("alice", &clock);
    let mut b = fresh("bob", &clock);
    let (au, bu) = (
        a.core.own_uid().unwrap().clone(),
        b.core.own_uid().unwrap().clone(),
    );
    // Alice knows Bob only through a group (introduced). Bob has stayed group-only.
    a.core
        .add_contact(&b.core.own_card(None).unwrap(), ContactTrust::Introduced)
        .unwrap();
    b.core
        .add_contact(&a.core.own_card(None).unwrap(), ContactTrust::Introduced)
        .unwrap();
    b.core.set_group_only(true).unwrap();
    connect(&mut a, &mut b, &au, &bu);
    // Alice learned Bob's choice over the link, so she cannot even start a direct chat.
    assert!(!a.core.snapshot().contacts[0].can_message);
    assert_eq!(
        a.core.send_message(&bu, "hi", None).unwrap_err(),
        ErrorCode::DirectNotAllowed
    );
    assert_eq!(
        b.core.send_message(&au, "hi", None).unwrap_err(),
        ErrorCode::DirectNotAllowed
    );

    // If a message arrives anyway (she had not heard yet) it is declined and she is told.
    let mut a2 = fresh("alice2", &clock);
    let au2 = a2.core.own_uid().unwrap().clone();
    a2.core
        .add_contact(&b.core.own_card(None).unwrap(), ContactTrust::Introduced)
        .unwrap();
    b.core
        .add_contact(&a2.core.own_card(None).unwrap(), ContactTrust::Introduced)
        .unwrap();
    a2.transport.set_connected(&bu, true);
    b.transport.set_connected(&au2, true);
    a2.core.link_up(&bu, ConnectionPath::DirectNat).unwrap();
    b.core.link_up(&au2, ConnectionPath::DirectNat).unwrap();
    // Handshake only: hold back Bob's privacy frame so Alice does not know yet. Frames go both ways until Alice is
    // connected; whatever Bob sent after that (his privacy choice among it) is dropped.
    let connected =
        |n: &Node, who: &UserId| matches!(state_of(n, who), ConnectionState::Connected { .. });
    while !connected(&a2, &bu) {
        for (_, f) in a2.transport.drain() {
            b.core.frame_received(&au2, &f);
        }
        for (_, f) in b.transport.drain() {
            if !connected(&a2, &bu) {
                a2.core.frame_received(&bu, &f);
            }
        }
    }
    let id = a2.core.send_message(&bu, "uninvited", None).unwrap();
    for (_, f) in a2.transport.drain() {
        b.core.frame_received(&au2, &f);
    }
    for (_, f) in b.transport.drain() {
        a2.core.frame_received(&bu, &f);
    }
    assert_eq!(status(&a2, &id), DeliveryState::Failed);
    assert!(texts(&b, &au2).is_empty());

    // A verified contact is never blocked by group-only.
    let mut c = fresh("carol", &clock);
    let cu = c.core.own_uid().unwrap().clone();
    b.core
        .add_contact(&c.core.own_card(None).unwrap(), ContactTrust::Verified)
        .unwrap();
    c.core
        .add_contact(&b.core.own_card(None).unwrap(), ContactTrust::Verified)
        .unwrap();
    assert!(b.core.send_message(&cu, "hello Carol", None).is_ok());
}

#[test]
fn a_failed_write_changes_nothing_and_a_failed_receive_is_not_acknowledged() {
    let (mut a, mut b, au, bu) = pair();
    // Sending: the message and its outbox entry are stored together or not at all.
    a.storage.fail_next_applies(1);
    assert_eq!(
        a.core.send_message(&bu, "lost", None).unwrap_err(),
        ErrorCode::Storage
    );
    assert!(a.core.snapshot().messages.is_empty());
    assert_eq!(a.core.snapshot().queued, 0);
    assert!(a.storage.messages().unwrap().is_empty() && a.storage.outbox().unwrap().is_empty());
    let id = a.core.send_message(&bu, "kept", None).unwrap();
    assert_eq!(a.storage.messages().unwrap().len(), 1);
    assert_eq!(a.storage.outbox().unwrap().len(), 1);

    // Receiving: if Bob cannot store it he does not acknowledge, so Alice's retry delivers it.
    connect(&mut a, &mut b, &au, &bu);
    // Connect first (connecting also stores the keys the two exchange), then make Bob's next write, the message
    // itself, fail.
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    b.storage.fail_next_applies(1);
    let id2 = a.core.send_message(&bu, "will retry", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert!(texts(&b, &au).is_empty());
    assert_ne!(status(&a, &id2), DeliveryState::Delivered);
    pass_time(&mut a, &mut b, &au, &bu, RETRY_AFTER_MS + 1);
    assert_eq!(texts(&b, &au), vec!["will retry"]);
    assert_eq!(status(&a, &id2), DeliveryState::Delivered);
    let _ = id;
}

#[test]
fn state_survives_a_restart() {
    let (mut a, b, _au, bu) = pair();
    let id = a
        .core
        .send_message(&bu, "queued before the crash", None)
        .unwrap();
    // "Crash": throw the engine away and rebuild it from what was persisted.
    let rebuilt = boot(
        "alice-again",
        a.storage.clone(),
        a.secure.clone(),
        a.clock.clone(),
    );
    assert_eq!(rebuilt.core.own_uid(), a.core.own_uid());
    let snap = rebuilt.core.snapshot();
    assert_eq!(snap.contacts.len(), 1);
    assert_eq!(snap.queued, 1);
    assert_eq!(snap.messages[0].1[0].message_id, id);
    // ...and it still delivers once the link is up.
    let (mut a, mut b) = (rebuilt, b);
    let (au, bu) = (
        a.core.own_uid().unwrap().clone(),
        b.core.own_uid().unwrap().clone(),
    );
    connect(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["queued before the crash"]);
}

#[test]
fn a_dropped_transport_keeps_identity_and_reconnects() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    a.core.link_down(&bu);
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Reconnecting { attempt: 1 }
    );
    // The session ended, not the identity: a new link authenticates again and carries on.
    a.transport.drain();
    b.core.link_down(&au);
    connect(&mut a, &mut b, &au, &bu);
    a.core.send_message(&bu, "after the drop", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["after the drop"]);
}

#[test]
fn events_are_numbered_in_order_and_a_slow_subscriber_is_told_it_lagged() {
    let (mut a, mut b, au, bu) = pair();
    // A reader that keeps up sees every event, numbered without gaps.
    let mut seen = vec![];
    connect(&mut a, &mut b, &au, &bu);
    while let Ok((seq, e)) = a.events.try_recv() {
        seen.push((seq, e));
    }
    assert!(seen.windows(2).all(|w| w[1].0 == w[0].0 + 1), "{seen:?}");
    assert!(seen.iter().any(|(_, e)| matches!(
        e,
        EngineEvent::PeerStateChanged {
            state: ConnectionState::Connected { .. },
            ..
        }
    )));

    // One that never reads is told how many it missed, instead of the engine blocking or losing events silently.
    for i in 0..400 {
        a.core.send_message(&bu, &format!("m{i}"), None).unwrap();
    }
    let mut lagged = 0;
    let mut last = 0;
    while let Ok((seq, e)) = a.events.try_recv() {
        last = seq;
        if let EngineEvent::Lagged { missed } = e {
            lagged += missed;
        }
    }
    assert!(lagged > 0 && last > 0);
    // The snapshot has everything regardless of what was missed.
    assert_eq!(a.core.snapshot().messages[0].1.len(), 400);
}

#[test]
fn shutdown_refuses_further_work_and_is_idempotent() {
    let (mut a, _b, _au, bu) = pair();
    a.core.shutdown();
    a.core.shutdown();
    assert_eq!(
        a.core.send_message(&bu, "late", None).unwrap_err(),
        ErrorCode::ShuttingDown
    );
    assert_eq!(
        a.core.add_contact("x", ContactTrust::Verified).unwrap_err(),
        ErrorCode::ShuttingDown
    );
    let mut last = None;
    while let Ok((_, e)) = a.events.try_recv() {
        last = Some(e);
    }
    assert_eq!(last, Some(EngineEvent::ShutDown));
}

#[test]
fn a_hello_that_overtakes_the_link_up_report_is_not_lost() {
    let (mut a, mut b, au, bu) = pair();
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    // Alice's hello reaches Bob before his adapter has reported the link.
    for (_, f) in a.transport.drain() {
        b.core.frame_received(&au, &f);
    }
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connected {
            path: ConnectionPath::DirectLan
        }
    );
    assert_eq!(
        state_of(&b, &au),
        ConnectionState::Connected {
            path: ConnectionPath::DirectLan
        }
    );
    // An old early hello is not kept forever.
    let (mut a, mut b, au, bu) = pair();
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    for (_, f) in a.transport.drain() {
        b.core.frame_received(&au, &f);
    }
    b.clock.advance(60_000);
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_ne!(
        state_of(&b, &au),
        ConnectionState::Connected {
            path: ConnectionPath::DirectLan
        }
    );
}

#[test]
fn the_engine_runs_on_real_sqlite_and_recovers_after_a_restart() {
    use privcord_storage::SqliteStorage;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("alice.db");
    let clock = FakeClock::at(1_700_000_000_000);
    let secure = MemorySecureStore::new();
    let (bu, bob_card, mut b) = {
        let b = fresh("bob", &clock);
        (
            b.core.own_uid().unwrap().clone(),
            b.core.own_card(Some("Bob")).unwrap(),
            b,
        )
    };
    let sqlite =
        |p: &std::path::Path| -> Arc<dyn Storage> { Arc::new(SqliteStorage::open(p).unwrap()) };
    let make = |storage: Arc<dyn Storage>, seed: &str| {
        let transport = RecordingTransport::new();
        let ports = Ports {
            storage,
            secure: secure.clone(),
            transport: transport.clone(),
            clock: clock.clone(),
            notifier: RecordingNotifier::new(),
            entropy: Box::new(SeededEntropy::new(seed)),
        };
        (Core::new(ports).unwrap(), transport)
    };
    let (mut core, _t) = make(sqlite(&path), "a1");
    core.create_identity().unwrap();
    let au = core.own_uid().unwrap().clone();
    core.add_contact(&bob_card, ContactTrust::Verified).unwrap();
    let id = core.send_message(&bu, "stored in sqlite", None).unwrap();
    drop(core);

    // A new process opens the same file and finds everything, including the undelivered message.
    let (mut core, transport) = make(sqlite(&path), "a2");
    assert_eq!(core.own_uid(), Some(&au));
    let snap = core.snapshot();
    assert_eq!((snap.contacts.len(), snap.queued), (1, 1));
    assert_eq!(snap.messages[0].1[0].message_id, id);

    // And it delivers to a live peer once the link is up.
    b.core
        .add_contact(
            &core.own_card(Some("Alice")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&au, ConnectionPath::DirectLan).unwrap();
    for _ in 0..4 {
        for (_, f) in transport.drain() {
            b.core.frame_received(&au, &f);
        }
        for (_, f) in b.transport.drain() {
            core.frame_received(&bu, &f);
        }
    }
    assert_eq!(texts(&b, &au), vec!["stored in sqlite"]);
    assert_eq!(core.snapshot().queued, 0);
    assert_eq!(
        core.snapshot().messages[0].1[0].delivery_state,
        DeliveryState::Delivered
    );
}

fn connect_with(
    a: &mut Node,
    b: &mut Node,
    au: &UserId,
    bu: &UserId,
    security: privcord_engine::LinkSecurity,
) {
    a.transport.set_connected(bu, true);
    b.transport.set_connected(au, true);
    a.core
        .link_up_with(bu, ConnectionPath::DirectNat, security)
        .unwrap();
    b.core
        .link_up_with(au, ConnectionPath::DirectNat, security)
        .unwrap();
    pump(a, b, au, bu);
}

#[test]
fn over_an_already_encrypted_link_messages_still_travel_inside_the_post_quantum_channel() {
    use privcord_engine::LinkSecurity;
    let (mut a, mut b, au, bu) = pair();
    connect_with(&mut a, &mut b, &au, &bu, LinkSecurity::TransportEncrypted);
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connected {
            path: ConnectionPath::DirectNat
        }
    );
    assert_eq!(
        state_of(&b, &au),
        ConnectionState::Connected {
            path: ConnectionPath::DirectNat
        }
    );

    // Protocol v2: even over DTLS, every frame is a post-quantum channel frame; the text never appears.
    let id = a
        .core
        .send_message(&bu, "inside the channel", None)
        .unwrap();
    let frames = a.transport.drain();
    assert_eq!(frames.len(), 1);
    let v: Value = serde_json::from_str(&frames[0].1).unwrap();
    assert_eq!(v["kind"], "pq");
    assert!(!frames[0].1.contains("inside the channel"));
    b.core.frame_received(&au, &frames[0].1);
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["inside the channel"]);
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
}

#[test]
fn a_layered_link_runs_the_peer_handshake_inside_the_secure_channel_and_encrypts_frames() {
    use privcord_engine::LinkSecurity;
    let (mut a, mut b, au, bu) = pair();
    connect_with(&mut a, &mut b, &au, &bu, LinkSecurity::Layered);
    for (node, peer) in [(&a, &bu), (&b, &au)] {
        assert_eq!(
            state_of(node, peer),
            ConnectionState::Connected {
                path: ConnectionPath::DirectNat
            }
        );
    }
    let id = a
        .core
        .send_message(&bu, "secret over bluetooth", None)
        .unwrap();
    let frames = a.transport.drain();
    assert_eq!(frames.len(), 1);
    assert!(!frames[0].1.contains("secret over bluetooth"));
    let v: Value = serde_json::from_str(&frames[0].1).unwrap();
    assert_eq!(v["kind"], "sc_data");
    b.core.frame_received(&au, &frames[0].1);
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["secret over bluetooth"]);
    assert_eq!(status(&a, &id), DeliveryState::Delivered);
}

#[test]
fn the_legacy_handshake_refuses_a_stranger_and_ignores_frames_before_it_finishes() {
    use privcord_crypto::peer_auth::{Expected, PeerAuth};
    use privcord_engine::LinkSecurity;
    let (_a, mut b, au, bu) = pair();
    b.transport.set_connected(&au, true);
    b.core
        .link_up_with(
            &au,
            ConnectionPath::DirectNat,
            LinkSecurity::TransportEncrypted,
        )
        .unwrap();
    let sent = b.transport.drain();
    assert_eq!(
        serde_json::from_str::<Value>(&sent[0].1).unwrap()["kind"],
        "hello"
    );
    // A message before the handshake completes is not believed.
    b.core.frame_received(
        &au,
        &json!({ "v": 1, "kind": "message", "messageId": "x", "clientMessageId": "x", "senderId": au.to_string(), "text": "too early", "clientCreatedAt": 5 }).to_string(),
    );
    assert!(texts(&b, &au).is_empty());
    // A stranger answers as Alice with their own keys: authentication fails.
    let mallory = Identity::generate(&mut SeededEntropy::new("mallory")).unwrap();
    let fake = PeerAuth::with_nonce(
        "duo",
        mallory.uid().unwrap().as_str(),
        "dev",
        Expected {
            uid: bu.to_string(),
            sign: mallory.sign_public(),
            dh: mallory.dh_public(),
        },
        "c3".repeat(24),
    );
    b.core
        .frame_received(&au, &fake.hello(&mallory).unwrap().to_string());
    assert_eq!(
        state_of(&b, &au),
        ConnectionState::Failed {
            reason: ConnectionFailure::AuthenticationFailed
        }
    );
}

#[test]
fn a_friend_can_be_given_a_name_of_your_own_and_it_can_be_cleared() {
    let (mut a, _b, _au, bu) = pair();
    let shown = |n: &Node| {
        n.core
            .snapshot()
            .contacts
            .iter()
            .find(|c| c.uid == bu)
            .map(|c| c.display_name.clone())
            .unwrap()
    };
    a.core.rename_contact(&bu, "  Mum  ").unwrap();
    assert_eq!(shown(&a), "Mum");
    a.core.rename_contact(&bu, "   ").unwrap();
    assert!(shown(&a).starts_with("Friend"), "{}", shown(&a));
}

#[test]
fn meeting_a_friend_again_keeps_the_name_you_gave_them() {
    let (mut a, b, _au, bu) = pair();
    a.core.rename_contact(&bu, "Mum").unwrap();
    let card = b.core.own_card(None).unwrap();
    a.core.add_contact(&card, ContactTrust::Introduced).unwrap();
    let shown = a
        .core
        .snapshot()
        .contacts
        .iter()
        .find(|c| c.uid == bu)
        .map(|c| c.display_name.clone())
        .unwrap();
    assert_eq!(shown, "Mum");
}

#[test]
fn the_route_of_a_link_that_is_already_up_can_be_corrected_afterwards() {
    use privcord_engine::LinkSecurity;
    let (mut a, mut b, au, bu) = pair();
    connect_with(&mut a, &mut b, &au, &bu, LinkSecurity::TransportEncrypted);
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connected {
            path: ConnectionPath::DirectNat
        }
    );
    a.core.set_link_path(&bu, ConnectionPath::Relayed);
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connected {
            path: ConnectionPath::Relayed
        }
    );
}

#[test]
fn retrying_a_message_queues_it_again_once_and_only_for_our_own_messages() {
    let (mut a, mut b, au, bu) = pair();
    let id = a.core.send_message(&bu, "later", None).unwrap();
    assert_eq!(a.core.snapshot().queued, 1);
    a.core.retry_message(&id).unwrap();
    assert_eq!(a.core.snapshot().queued, 1, "no second copy in the outbox");
    assert_eq!(status(&a, &id), DeliveryState::Queued);
    // Once the link is up it goes out and is acknowledged.
    connect_with(
        &mut a,
        &mut b,
        &au,
        &bu,
        privcord_engine::LinkSecurity::TransportEncrypted,
    );
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(texts(&b, &au), vec!["later"]);
    // Someone else's message, or one that does not exist, is refused.
    let theirs = b.core.send_message(&au, "mine", None).unwrap();
    assert!(a.core.retry_message(&theirs).is_err());
    assert!(a
        .core
        .retry_message(&privcord_domain::MessageId::new("nope").unwrap())
        .is_err());
}

#[test]
fn the_engine_itself_keeps_quiet_for_a_muted_chat_and_in_quiet_hours() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    let chat = au.as_str().to_owned();
    // Heard normally.
    a.core.send_message(&bu, "one", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(b.notifier.taken().len(), 1);

    // Muted for an hour: nothing shown, and it comes back by itself.
    let now = privcord_ports::Clock::now_ms(&*b.clock);
    b.core.set_mute_until(&chat, now + 3_600_000).unwrap();
    b.clock.advance(1000);
    a.core.send_message(&bu, "two", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert!(b.notifier.taken().is_empty(), "a muted chat stays quiet");
    b.clock.advance(2 * 3_600_000);
    a.core.send_message(&bu, "three", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(b.notifier.taken().len(), 1, "the mute ran out");

    // Quiet hours in the person's own time: 1_700_000_000_000 ms is 22:13 UTC; with +1 hour it is 23:13 local.
    b.core.set_quiet_hours(true, 22 * 60, 7 * 60).unwrap();
    b.core.set_utc_offset(60);
    b.clock.advance(1000);
    a.core.send_message(&bu, "four", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert!(b.notifier.taken().is_empty(), "inside quiet hours");
    // Eight hours on it is morning there.
    b.clock.advance(9 * 3_600_000);
    a.core.send_message(&bu, "five", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert_eq!(b.notifier.taken().len(), 1, "quiet hours are over");
    // The messages themselves were all kept.
    assert_eq!(texts(&b, &au).len(), 5);
}

#[test]
fn storage_by_chat_counts_what_each_chat_holds_and_skips_what_was_deleted() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    let keep = a.core.send_message(&bu, "hello", None).unwrap();
    let gone = a.core.send_message(&bu, "to be removed", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    let rows = a.core.storage_by_chat();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, bu.as_str());
    assert_eq!(rows[0].messages, 2);
    assert_eq!(
        rows[0].bytes,
        ("hello".len() + "to be removed".len()) as u64
    );
    a.core.delete_message(&gone, true).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    let rows = a.core.storage_by_chat();
    assert_eq!(
        rows[0].messages, 1,
        "a message deleted for everyone is free"
    );
    assert_eq!(rows[0].bytes, "hello".len() as u64);
    let _ = keep;
}

#[test]
fn the_diagnostics_report_holds_counts_and_never_content_and_the_self_test_passes() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);
    a.core.send_message(&bu, "a secret sentence", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    let report = a
        .core
        .diagnostics(r#"{"platform":"test","version":"1.2.3"}"#);
    assert!(report.contains("\"contacts\": 1"));
    assert!(report.contains("\"platform\": \"test\""));
    assert!(!report.contains("secret sentence"), "no message text");
    assert!(!report.contains(bu.as_str()), "no contact ids");
    assert!(!report.contains(au.as_str()), "no own id");
    let results = a.core.self_test();
    assert!(results.iter().all(|r| r.ok), "{results:?}");
    assert!(results.len() >= 4);
}

#[test]
fn a_silent_chat_notifies_flagged_silent_and_a_muted_one_not_at_all() {
    let (mut a, mut b, au, bu) = pair();
    connect(&mut a, &mut b, &au, &bu);

    // A silent chat still notifies, flagged silent; a muted one does not notify at all.
    b.core.set_silent(au.as_ref(), true).unwrap();
    a.core.send_message(&bu, "quiet one", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert!(
        matches!(b.notifier.taken().as_slice(), [Notification::MessageReceived { preview, silent: true, .. }] if preview == "quiet one")
    );
    b.core.set_silent(au.as_ref(), false).unwrap();
    assert!(b.core.prefs().silent_chats.is_empty());
    b.core.set_silent(au.as_ref(), true).unwrap();
    b.core.set_mute_until(au.as_ref(), i64::MAX / 2).unwrap();
    a.core.send_message(&bu, "muted one", None).unwrap();
    pump(&mut a, &mut b, &au, &bu);
    assert!(b.notifier.taken().is_empty());
}

#[test]
fn the_chat_list_and_history_group_interleaved_chats_correctly() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = fresh("alice", &clock);
    let b = fresh("bob", &clock);
    let c = fresh("carol", &clock);
    let bu = a
        .core
        .add_contact(
            &b.core.own_card(Some("Bob")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    let cu = a
        .core
        .add_contact(
            &c.core.own_card(Some("Carol")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    // Alternate between the two chats so the messages of one chat are never next to each other in storage order.
    for i in 0..6 {
        clock.advance(1_000);
        a.core
            .send_message(&bu, &format!("to bob {i}"), None)
            .unwrap();
        clock.advance(1_000);
        a.core
            .send_message(&cu, &format!("to carol {i}"), None)
            .unwrap();
    }
    let snap = a.core.snapshot();
    assert_eq!(snap.summaries.len(), 2);
    for (who, label) in [(&bu, "to bob 5"), (&cu, "to carol 5")] {
        let conv = ConversationId::Direct(who.clone());
        let summary = snap
            .summaries
            .iter()
            .find(|s| s.conversation == conv)
            .unwrap();
        assert_eq!(summary.last.as_ref().unwrap().text, label);
        assert!(summary.last.as_ref().unwrap().own);
        assert_eq!(summary.unread, 0);
        let history = &snap.messages.iter().find(|(c, _)| *c == conv).unwrap().1;
        assert_eq!(history.len(), 6);
        assert!(
            history
                .windows(2)
                .all(|w| w[0].client_created_at <= w[1].client_created_at),
            "oldest first"
        );
        assert!(history
            .iter()
            .all(|m| m.text.starts_with(if label.contains("bob") {
                "to bob"
            } else {
                "to carol"
            })));
    }
}

#[test]
fn a_link_that_never_finishes_its_handshake_is_dropped_and_frees_its_dial_slot() {
    let (mut a, b, au, bu) = pair();
    a.transport.set_connected(&bu, true);
    b.transport.set_connected(&au, true);
    // A's link is up, but nothing A sends ever reaches B (it froze or lost the hello): A waits for an answer.
    a.core.link_up(&bu, ConnectionPath::DirectLan).unwrap();
    let _ = a.transport.drain();
    assert_eq!(state_of(&a, &bu), ConnectionState::Connecting);
    a.clock.advance(10_000);
    a.core.tick();
    assert_eq!(
        state_of(&a, &bu),
        ConnectionState::Connecting,
        "still within its time"
    );
    a.clock.advance(15_000);
    a.core.tick();
    assert_ne!(
        state_of(&a, &bu),
        ConnectionState::Connecting,
        "after 20 seconds with no handshake the link is dropped, so it no longer occupies a dial slot"
    );
}

#[test]
fn the_side_that_offers_does_not_dial_someone_who_has_not_added_it_back_yet() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (x, y) = (fresh("alice", &clock), fresh("bob", &clock));
    // `lo` is the one whose id sorts lower, so it is the one that sends offers.
    let (xu, yu) = (
        x.core.own_uid().unwrap().clone(),
        y.core.own_uid().unwrap().clone(),
    );
    let (mut lo, mut hi, lou, hiu) = if xu < yu {
        (x, y, xu, yu)
    } else {
        (y, x, yu, xu)
    };
    let hi_card = hi.core.own_card(Some("Hi")).unwrap();
    let lo_card = lo.core.own_card(Some("Lo")).unwrap();
    let dials = |n: &mut Node, peer: &UserId| {
        let mut out = vec![];
        while let Ok((_, e)) = n.events.try_recv() {
            if let EngineEvent::DialRequested { peer: p, initiator } = e {
                if &p == peer {
                    out.push(initiator);
                }
            }
        }
        out
    };

    // The low side scans the high side's card: nobody has accepted yet, so an offer would be thrown away.
    lo.core.accept_invite(&hi_card).unwrap();
    assert!(
        lo.core.snapshot().contacts[0].awaiting_acceptance,
        "the app can say it is waiting for them to accept"
    );
    let _ = dials(&mut lo, &hiu);
    for _ in 0..4 {
        lo.clock.advance(2_000);
        lo.core.tick();
    }
    assert!(
        dials(&mut lo, &hiu).is_empty(),
        "no offer while the other side has not added us back"
    );

    // The high side scans the low side's card: it only announces itself ("ready"), which is what starts the offer.
    hi.core.accept_invite(&lo_card).unwrap();
    let _ = dials(&mut hi, &lou);
    hi.clock.advance(2_000);
    hi.core.tick();
    assert_eq!(
        dials(&mut hi, &lou),
        vec![false],
        "the waiting side still announces itself"
    );
}

#[test]
fn a_write_that_fails_in_the_background_is_told_to_the_person_once() {
    let (mut a, _b, _au, _bu) = pair();
    while a.events.try_recv().is_ok() {}
    // A settings change is stored and forgotten: the call succeeds, the write fails.
    a.storage.fail_next_applies(1);
    let _ = a.core.set_group_only(true);
    a.core.tick();
    let mut told = 0;
    while let Ok((_, e)) = a.events.try_recv() {
        if matches!(e, privcord_engine::EngineEvent::StorageTrouble) {
            told += 1;
        }
    }
    assert_eq!(told, 1, "told once");
    // A second failure straight after is not told again.
    a.storage.fail_next_applies(1);
    let _ = a.core.set_group_only(false);
    a.core.tick();
    while let Ok((_, e)) = a.events.try_recv() {
        assert!(
            !matches!(e, privcord_engine::EngineEvent::StorageTrouble),
            "not told again within the hour"
        );
    }
}
