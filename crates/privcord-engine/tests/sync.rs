//! Two installs of one account (a phone and a laptop restored from the same recovery phrase) keep each other up to date
//! through the account's self-mailbox on a relay, even when they are never online at the same time
//! (docs/design/syncengine.md, step 4).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::rng::SeededEntropy;
use privcord_domain::{privacy::ContactTrust, MessageId, UserId};
use privcord_engine::{Core, Ports};
use privcord_ports::testing::{
    FakeClock, MemorySecureStore, MemoryStorage, RecordingNotifier, RecordingTransport, SignalOp,
};
use privcord_ports::{Storage, StorageOp};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// A relay that keeps everything posted (store and forward): a device that subscribes later gets what is there.
#[derive(Default)]
struct Relay {
    boxes: HashMap<String, Vec<String>>,
    /// While set, what is posted is lost on the way (a dropped connection).
    lose: bool,
}

struct Device {
    core: Core,
    storage: Arc<MemoryStorage>,
    secure: Arc<MemorySecureStore>,
    transport: Arc<RecordingTransport>,
    notifier: Arc<RecordingNotifier>,
    subscribed: BTreeSet<String>,
    /// How far each mailbox has been delivered to this device.
    read: HashMap<String, usize>,
}

impl Device {
    fn new(seed: &str, clock: &Arc<FakeClock>) -> Self {
        Self::on(seed, clock, MemoryStorage::new(), MemorySecureStore::new())
    }

    /// An install on existing storage (the app started again).
    fn on(
        seed: &str,
        clock: &Arc<FakeClock>,
        storage: Arc<MemoryStorage>,
        secure: Arc<MemorySecureStore>,
    ) -> Self {
        let transport = RecordingTransport::new();
        transport.set_signaling(true);
        let notifier = RecordingNotifier::new();
        let core = Core::new(Ports {
            storage: storage.clone(),
            secure: secure.clone(),
            transport: transport.clone(),
            clock: clock.clone(),
            notifier: notifier.clone(),
            entropy: Box::new(SeededEntropy::new(seed)),
        })
        .unwrap();
        Self {
            core,
            storage,
            secure,
            transport,
            notifier,
            subscribed: BTreeSet::new(),
            read: HashMap::new(),
        }
    }

    /// The device is online for a moment: it ticks, posts, and reads what is waiting for it.
    fn online(&mut self, relay: &mut Relay) {
        for _ in 0..4 {
            self.core.tick();
            for op in self.transport.drain_signals() {
                match op {
                    SignalOp::Subscribe(m) => {
                        self.subscribed.insert(m);
                    }
                    SignalOp::Unsubscribe(m) => {
                        self.subscribed.remove(&m);
                    }
                    SignalOp::Put { mailbox, blob, .. } if !relay.lose => {
                        relay.boxes.entry(mailbox).or_default().push(blob)
                    }
                    _ => {}
                }
            }
            for m in self.subscribed.clone() {
                let all = relay.boxes.get(&m).cloned().unwrap_or_default();
                let from = self.read.get(&m).copied().unwrap_or(0);
                for blob in &all[from..] {
                    self.core.signal_blob(&m, blob);
                }
                self.read.insert(m, all.len());
            }
        }
    }

    fn texts(&self) -> Vec<String> {
        let mut t: Vec<String> = self
            .core
            .snapshot()
            .messages
            .into_iter()
            .flat_map(|(_, v)| v)
            .map(|m| m.text)
            .collect();
        t.sort();
        t
    }

    fn message_id(&self, text: &str) -> MessageId {
        self.core
            .snapshot()
            .messages
            .into_iter()
            .flat_map(|(_, v)| v)
            .find(|m| m.text == text)
            .map(|m| m.message_id)
            .unwrap()
    }
}

fn friend(clock: &Arc<FakeClock>) -> (String, UserId) {
    let mut f = Device::new("friend", clock);
    f.core.create_identity().unwrap();
    (
        f.core.own_card(Some("Fran")).unwrap(),
        f.core.own_uid().unwrap().clone(),
    )
}

#[test]
fn existing_account_backfills_contacts_after_the_old_history_marker_was_set() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-contacts-upgrade", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let (card, uid) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    // Simulate an install whose old all-history backfill already ran before contact migration existed.
    phone
        .storage
        .apply(&[StorageOp::SetKv {
            key: "sync.backfilled".into(),
            value: b"1".to_vec(),
        }])
        .unwrap();
    let mut laptop = Device::new("laptop-contacts-upgrade", &clock);
    laptop.core.recover_identity(&phrase, "").unwrap();

    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }

    assert!(
        laptop.core.snapshot().contacts.iter().any(|c| c.uid == uid),
        "existing contacts are re-announced after upgrading"
    );
    phone.core.remove_contact(&uid).unwrap();
    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        laptop.core.snapshot().contacts.iter().all(|c| c.uid != uid),
        "contact removal reaches the linked device"
    );
}

#[test]
fn phone_and_laptop_catch_up_with_each_other_without_ever_being_online_together() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let mut laptop = Device::new("laptop", &clock);
    laptop.core.recover_identity(&phrase, "").unwrap();

    // The two learn of each other through the relay, each online on its own: the restored laptop says hello, the
    // phone (which posts nothing while it is alone) hears it and answers, and the laptop reads the answer.
    phone.online(&mut relay);
    laptop.online(&mut relay);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert_eq!(phone.core.sync_devices().len(), 1);
    assert_eq!(laptop.core.sync_devices().len(), 1);
    // The two device lists (each install started its own) were merged and signed with the account key: one list,
    // both devices, the same on both.
    let (pl, ll) = (
        phone.core.device_list().unwrap().clone(),
        laptop.core.device_list().unwrap().clone(),
    );
    assert_eq!(pl.active().count(), 2);
    // More rounds do not keep re-signing: the list settles.
    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_eq!(
        phone.core.device_list().unwrap().version,
        laptop.core.device_list().unwrap().version
    );
    assert_eq!(
        phone.core.device_list().unwrap().version,
        pl.version.max(ll.version),
        "no merge loop"
    );
    assert_eq!(
        pl.active().map(|d| d.id.clone()).collect::<Vec<_>>(),
        ll.active().map(|d| d.id.clone()).collect::<Vec<_>>()
    );

    // On the phone: a new friend and two messages. Then the phone goes away.
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone
        .core
        .send_message(&fran, "hi from the phone", None)
        .unwrap();
    phone
        .core
        .send_message(&fran, "second from the phone", None)
        .unwrap();
    clock.advance(5_000);
    phone.online(&mut relay);

    // Later, only the laptop: it has the friend and both messages, and adds its own and a reaction.
    clock.advance(3_600_000);
    laptop.online(&mut relay);
    assert!(
        laptop
            .core
            .snapshot()
            .contacts
            .iter()
            .any(|c| c.uid == fran),
        "the friend came over"
    );
    assert_eq!(
        laptop.texts(),
        ["hi from the phone", "second from the phone"]
    );
    laptop
        .core
        .send_message(&fran, "from the laptop", None)
        .unwrap();
    let first = laptop.message_id("hi from the phone");
    laptop.core.react(&first, "👍").unwrap();
    laptop.online(&mut relay);

    // Later still, only the phone: it has everything the laptop did.
    clock.advance(3_600_000);
    phone.online(&mut relay);
    assert_eq!(
        phone.texts(),
        [
            "from the laptop",
            "hi from the phone",
            "second from the phone"
        ]
    );
    let reactions = phone.core.snapshot().reactions;
    assert!(
        reactions
            .iter()
            .any(|(id, r)| id == &first && r.iter().any(|(_, e)| e == "👍")),
        "the laptop's reaction is on the phone"
    );
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );

    // The laptop's copies of the phone's messages are not queued to the friend again: only its own message is.
    let laptop_queue: Vec<MessageId> = laptop
        .core
        .snapshot()
        .deliveries
        .into_iter()
        .map(|d| d.message_id)
        .collect();
    assert_eq!(laptop_queue, vec![laptop.message_id("from the laptop")]);

    // A delete on the phone reaches the laptop.
    let second = phone.message_id("second from the phone");
    phone.core.delete_message(&second, true).unwrap();
    for _ in 0..6 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(laptop.core.snapshot().deleted.contains(&second));
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );
}

#[test]
fn mentions_only_suppresses_ordinary_group_notifications() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _, _) = chatting_pair(&clock);
    let (ann_id, ben_id, ann_addr) = link_friend_to_phone(&mut ann, &mut ben, false);
    let group = ann
        .core
        .create_group("Team", std::slice::from_ref(&ben_id))
        .unwrap();
    pump_link(&mut ann, &ann_addr, &mut ben, &ben_id);
    ben.core
        .chat_tool("set_mentions_only", &group, "true")
        .unwrap();
    ben.notifier.taken();
    ann.core
        .send_group_message(&group, "ordinary group chatter", None)
        .unwrap();
    pump_link(&mut ann, &ann_addr, &mut ben, &ben_id);
    assert!(ben.notifier.taken().is_empty());
    assert!(ben.texts().iter().any(|m| m == "ordinary group chatter"));
    let mention = format!("@[Ben]({ben_id}) can you check this?");
    ann.core.send_group_message(&group, &mention, None).unwrap();
    pump_link(&mut ann, &ann_id, &mut ben, &ben_id);
    assert_eq!(ben.notifier.taken().len(), 1);
    assert_eq!(
        ben.core.chat_tool("notify", &group, "false").unwrap(),
        "false"
    );
    assert_eq!(
        ben.core.chat_tool("notify", &group, "true").unwrap(),
        "true"
    );
}

#[test]
fn transfer_inbox_pauses_uploads_and_resumes_when_wifi_is_available() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _, _) = chatting_pair(&clock);
    let (_, ben_id, ann_addr) = link_friend_to_phone(&mut ann, &mut ben, false);
    ann.core.chat_tool("wifi_only", "", "true").unwrap();
    let file = ann
        .core
        .send_file(
            &ben_id,
            "sample.txt",
            "text/plain",
            b"shared file".to_vec(),
            None,
        )
        .unwrap();
    ann.core.chat_tool("pause", file.as_str(), "").unwrap();
    let inbox = ann.core.chat_tool("transfers", "", "").unwrap();
    assert!(inbox.contains("paused"));
    assert_eq!(
        ann.core
            .chat_tool("file_transfer_settings", "", "")
            .unwrap(),
        r#"{"wifi_only":true,"has_paused":true}"#
    );
    ann.core.chat_tool("resume_paused_files", "", "").unwrap();
    assert_eq!(
        ann.core
            .chat_tool("file_transfer_settings", "", "")
            .unwrap(),
        r#"{"wifi_only":true,"has_paused":false}"#
    );
    assert!(ann
        .core
        .chat_tool("transfers", "", "")
        .unwrap()
        .contains("\"wifi\""));
    pump_link(&mut ann, &ann_addr, &mut ben, &ben_id);
    assert!(ben.core.file(&file).unwrap().is_none());
    ann.core.chat_tool("wifi_available", "", "true").unwrap();
    for _ in 0..4 {
        clock.advance(2_000);
        ann.core.tick();
        pump_link(&mut ann, &ann_addr, &mut ben, &ben_id);
    }
    assert_eq!(ben.core.file(&file).unwrap().unwrap().bytes, b"shared file");
    assert!(ann
        .core
        .chat_tool("transfers", "", "")
        .unwrap()
        .contains("complete"));
}

#[test]
fn drafts_catch_up_by_conversation_and_do_not_overwrite_a_newer_local_edit() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("drafts phone", &clock);
    phone.core.create_identity().unwrap();
    let own = phone.core.own_uid().unwrap().to_string();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let mut draft_events = laptop.core.subscribe();
    let set = |device: &mut Device, expected: &str, text: &str| {
        let input = serde_json::json!({ "expected": expected, "text": text }).to_string();
        let raw = device.core.chat_tool("set_draft", &own, &input).unwrap();
        serde_json::from_str::<serde_json::Value>(&raw).unwrap()
    };
    assert_eq!(set(&mut phone, "", "phone draft")["saved"], true);
    for _ in 0..5 {
        clock.advance(4_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_eq!(
        laptop.core.chat_tool("draft", &own, "").unwrap(),
        "\"phone draft\""
    );
    assert!(std::iter::from_fn(|| draft_events.try_recv().ok())
        .any(|(_, event)| matches!(event, privcord_engine::api::EngineEvent::DraftsChanged)));
    assert_eq!(set(&mut laptop, "", "stale draft")["saved"], false);
    assert_eq!(set(&mut laptop, "phone draft", "")["saved"], true);
    for _ in 0..5 {
        clock.advance(4_000);
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert_eq!(phone.core.chat_tool("draft", &own, "").unwrap(), "\"\"");
    assert!(phone.texts().is_empty());
}

#[test]
fn saved_notes_and_files_reach_linked_devices_without_a_friend_outbox() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("saved messages phone", &clock);
    phone.core.create_identity().unwrap();
    let own = phone.core.own_uid().unwrap().clone();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);

    phone
        .core
        .send_message(&own, "a note to myself", None)
        .unwrap();
    let file = phone
        .core
        .send_file(&own, "note.txt", "text/plain", b"saved file".to_vec(), None)
        .unwrap();
    assert_eq!(phone.core.snapshot().queued, 0);
    assert!(phone.core.snapshot().contacts.is_empty());
    for _ in 0..12 {
        clock.advance(2_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        if laptop.core.file(&file).unwrap().is_some() {
            break;
        }
    }
    assert!(laptop.texts().contains(&"a note to myself".to_owned()));
    assert_eq!(
        laptop.core.file(&file).unwrap().unwrap().bytes,
        b"saved file"
    );
    assert_eq!(laptop.core.snapshot().queued, 0);
    assert!(laptop.notifier.taken().is_empty());

    laptop
        .core
        .send_message(&own, "from the laptop", None)
        .unwrap();
    for _ in 0..4 {
        clock.advance(2_000);
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert!(phone.texts().contains(&"from the laptop".to_owned()));

    // An older build recorded the received sync cursor but skipped the personal conversation.
    let note = laptop.message_id("a note to myself");
    let (storage, secure) = (laptop.storage.clone(), laptop.secure.clone());
    drop(laptop);
    storage
        .apply(&[
            StorageOp::DeleteMessage(note),
            StorageOp::SetKv {
                key: "sync.projected.saved.v1".into(),
                value: b"false".to_vec(),
            },
        ])
        .unwrap();
    let upgraded = Device::on("upgraded laptop", &clock, storage, secure);
    assert!(upgraded.texts().contains(&"a note to myself".to_owned()));
}

#[test]
fn hiding_a_message_before_its_remote_deletion_does_not_stall_sync() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("deleting phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, friend) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    phone
        .core
        .send_message(&friend, "removed on both devices", None)
        .unwrap();
    for _ in 0..4 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }

    let id = laptop.message_id("removed on both devices");
    laptop.core.delete_message(&id, false).unwrap();
    phone.core.delete_message(&id, true).unwrap();
    phone
        .core
        .send_message(&friend, "sync continues after deletion", None)
        .unwrap();
    phone.online(&mut relay);
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }

    assert_eq!(laptop.texts(), ["sync continues after deletion"]);
}

#[test]
fn reconnect_requests_missing_messages_before_the_periodic_sync() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-reconnect", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let (card, friend) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone.online(&mut relay);
    laptop.online(&mut relay);

    // The adapter accepted the send, but its connection dropped before the relay stored the log entry.
    relay.lose = true;
    phone
        .core
        .send_message(&friend, "recover after reconnect", None)
        .unwrap();
    phone.online(&mut relay);
    relay.lose = false;
    assert!(!laptop
        .texts()
        .contains(&"recover after reconnect".to_owned()));

    clock.advance(21_000);
    laptop.core.reset_dial_backoff(None);
    laptop.online(&mut relay);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(laptop
        .texts()
        .contains(&"recover after reconnect".to_owned()));
}

#[test]
fn an_idle_linked_device_catches_up_after_the_first_copy_of_a_friends_message_is_lost() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, mut friend, _, mut relay) = chatting_pair(&clock);
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..4 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        friend.online(&mut relay);
    }
    // Let any catch-up work from pairing settle before the one-message scenario.
    for _ in 0..2 {
        clock.advance(40_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        friend.online(&mut relay);
    }
    relay.boxes.clear();
    phone.read.clear();
    laptop.read.clear();
    friend.read.clear();
    let (account, friend_addr, phone_addr) = link_friend_to_phone(&mut phone, &mut friend, true);
    friend
        .core
        .send_message(&account, "one inbound message", None)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut friend, &friend_addr);
    assert!(phone.texts().iter().any(|t| t == "one inbound message"));

    // The phone got the chat message directly. Its first relay upload was lost after the
    // adapter queued it, while both the friend and the laptop sent nothing else.
    relay.lose = true;
    phone.online(&mut relay);
    relay.lose = false;
    laptop.online(&mut relay);
    assert!(!laptop.texts().iter().any(|t| t == "one inbound message"));

    for _ in 0..10 {
        clock.advance(3_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(laptop.texts().iter().any(|t| t == "one inbound message"));
}

#[test]
fn sync_now_handles_a_linked_device_clock_one_minute_ahead() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, _, _, mut relay) = chatting_pair(&clock);
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let id = laptop.core.this_device_id().unwrap().to_owned();
    for _ in 0..5 {
        clock.advance(30_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let previous = phone.core.prefs().confirmed_checks.get(&id).cloned();
    phone.core.chat_tool("sync_now", "", "").unwrap();
    for _ in 0..10 {
        clock.advance(1_000);
        phone.online(&mut relay);
        clock.advance(60_000);
        laptop.online(&mut relay);
        clock.advance(-60_000);
    }
    assert_ne!(
        phone.core.prefs().confirmed_checks.get(&id),
        previous.as_ref()
    );
}

#[test]
fn sync_now_refreshes_linked_device_confirmation_without_new_messages() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, _, _, mut relay) = chatting_pair(&clock);
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let id = laptop.core.this_device_id().unwrap().to_owned();
    for _ in 0..5 {
        clock.advance(30_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let previous = phone.core.prefs().sync_checked_at[&id];
    clock.advance(2_000);
    phone.core.chat_tool("sync_now", "", "").unwrap();
    for _ in 0..4 {
        clock.advance(1_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(phone.core.prefs().sync_checked_at[&id] > previous);
    let first = phone.core.prefs().confirmed_checks[&id].clone();
    assert_eq!(first.len(), 32);
    phone.core.chat_tool("sync_now", "", "").unwrap();
    relay.lose = true;
    phone.online(&mut relay);
    relay.lose = false;
    clock.advance(21_000);
    laptop.online(&mut relay);
    phone.online(&mut relay);
    assert_eq!(phone.core.prefs().confirmed_checks[&id], first);
    for _ in 0..10 {
        clock.advance(1_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_ne!(phone.core.prefs().confirmed_checks[&id], first);
    assert_eq!(
        phone
            .core
            .snapshot()
            .devices
            .into_iter()
            .find(|d| d.id == id)
            .unwrap()
            .sync_confirmed,
        Some(true),
    );
}

#[test]
fn a_lost_catch_up_response_is_retried_and_confirmed_without_another_message() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, mut friend, _, mut relay) = chatting_pair(&clock);
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let confirmation = |from: &Device, other: &Device| {
        let id = other.core.this_device_id().unwrap();
        from.core
            .snapshot()
            .devices
            .into_iter()
            .find(|d| d.id == id)
            .unwrap()
            .sync_confirmed
    };
    for _ in 0..5 {
        clock.advance(30_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        friend.online(&mut relay);
    }
    assert_eq!(confirmation(&phone, &laptop), Some(true));

    let (account, friend_addr, phone_addr) = link_friend_to_phone(&mut phone, &mut friend, true);
    friend
        .core
        .send_message(&account, "one missed message", None)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut friend, &friend_addr);
    assert_eq!(confirmation(&phone, &laptop), Some(false));

    // Drop the first upload, then let the laptop see only the phone's new cursor.
    relay.lose = true;
    phone.online(&mut relay);
    relay.lose = false;
    clock.advance(5_000);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert_eq!(confirmation(&laptop, &phone), Some(false));

    // Also lose the response to the first catch-up request, after the adapter accepts it.
    relay.lose = true;
    phone.online(&mut relay);
    relay.lose = false;
    assert!(!laptop
        .texts()
        .iter()
        .any(|text| text == "one missed message"));

    for _ in 0..5 {
        clock.advance(10_000);
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert_eq!(
        laptop
            .texts()
            .iter()
            .filter(|text| *text == "one missed message")
            .count(),
        1
    );
    assert_eq!(confirmation(&laptop, &phone), Some(true));
    assert_eq!(confirmation(&phone, &laptop), Some(true));
}

#[test]
fn a_notification_is_not_read_and_opening_the_chat_on_a_linked_device_sends_the_receipt() {
    use privcord_domain::message::DeliveryState::{Delivered, Read};
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, mut friend, _, mut relay) = chatting_pair(&clock);
    let friend_uid = friend.core.own_uid().unwrap().clone();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..4 {
        clock.advance(30_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        friend.online(&mut relay);
    }
    phone.notifier.taken();

    let (account, friend_addr, phone_addr) = link_friend_to_phone(&mut phone, &mut friend, true);
    friend
        .core
        .send_message(&account, "notification only", None)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut friend, &friend_addr);
    assert_eq!(phone.notifier.taken().len(), 1);
    assert_eq!(delivery(&friend, "notification only"), Delivered);

    laptop.core.set_background_policy(false, false);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(!laptop
        .texts()
        .iter()
        .any(|text| text == "notification only"));

    // Model a network handoff with a fresh relay subscription. The friend sends nothing more.
    laptop.transport.set_signaling(false);
    laptop.online(&mut relay);
    laptop.transport.set_signaling(true);
    laptop.core.set_background_policy(true, true);
    laptop.core.reset_dial_backoff(None);
    for _ in 0..4 {
        clock.advance(5_000);
        laptop.online(&mut relay);
        phone.online(&mut relay);
        friend.online(&mut relay);
    }
    assert_eq!(delivery(&friend, "notification only"), Delivered);
    assert_eq!(
        laptop
            .texts()
            .iter()
            .filter(|text| *text == "notification only")
            .count(),
        1
    );
    laptop.core.mark_read(&friend_uid).unwrap();
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
        friend.online(&mut relay);
    }
    assert_eq!(delivery(&friend, "notification only"), Read);
    assert_eq!(
        phone
            .texts()
            .iter()
            .filter(|text| *text == "notification only")
            .count(),
        1
    );
}

#[test]
fn catch_up_retries_if_the_transport_rejects_the_response() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("retry catchup", &clock);
    phone.core.create_identity().unwrap();
    let (card, friend) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);

    // The initial send was queued but never stored by the relay.
    relay.lose = true;
    phone
        .core
        .send_message(&friend, "retried catch-up", None)
        .unwrap();
    phone.online(&mut relay);
    relay.lose = false;

    clock.advance(21_000);
    laptop.core.reset_dial_backoff(None);
    laptop.online(&mut relay);
    phone.transport.set_signal_fails(true);
    phone.online(&mut relay);
    phone.transport.set_signal_fails(false);
    laptop.online(&mut relay);
    assert!(!laptop.texts().iter().any(|t| t == "retried catch-up"));

    // The laptop does not need to send another hello.
    clock.advance(21_000);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(laptop.texts().iter().any(|t| t == "retried catch-up"));
}

#[test]
fn a_catch_up_request_cannot_block_another_device_with_a_different_gap() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-three", &clock);
    phone.core.create_identity().unwrap();
    let mut older = link_device(&mut phone, &mut relay, &clock, "older");
    let mut newer = link_device(&mut phone, &mut relay, &clock, "newer");
    let (card, friend) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    for i in 0..410 {
        phone
            .core
            .send_message(&friend, &format!("history {i}"), None)
            .unwrap();
    }
    phone.online(&mut relay);
    newer.online(&mut relay);
    assert_eq!(newer.texts().len(), 410);

    relay.lose = true;
    phone
        .core
        .send_message(&friend, "newest message", None)
        .unwrap();
    phone.online(&mut relay);
    relay = Relay::default();
    phone.read.clear();
    older.read.clear();
    newer.read.clear();

    // The first request can only carry the first 400 entries. The other device needs the one after that backlog.
    clock.advance(21_000);
    older.core.reset_dial_backoff(None);
    older.online(&mut relay);
    newer.core.reset_dial_backoff(None);
    newer.online(&mut relay);
    phone.online(&mut relay);
    newer.online(&mut relay);
    assert!(newer.texts().contains(&"newest message".to_owned()));
    // No new messages or manual refreshes are needed to request the remaining pages.
    for _ in 0..4 {
        clock.advance(21_000);
        phone.online(&mut relay);
        older.online(&mut relay);
    }
    assert_eq!(older.texts().len(), 411);
}

#[test]
fn a_large_remote_history_does_not_block_new_relay_posts() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let (older, newer) = if phone.core.this_device_id() < laptop.core.this_device_id() {
        (&mut phone, &mut laptop)
    } else {
        (&mut laptop, &mut phone)
    };
    let (card, fran) = friend(&clock);
    older
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    for i in 0..410 {
        older
            .core
            .send_message(&fran, &format!("history {i}"), None)
            .unwrap();
    }
    older.online(&mut relay);
    newer.online(&mut relay);
    assert_eq!(newer.texts().len(), 410);

    newer.core.send_message(&fran, "new reply", None).unwrap();
    newer.online(&mut relay);
    older.online(&mut relay);
    assert!(older.texts().contains(&"new reply".to_owned()));
}

#[test]
fn weekly_sync_replaces_expired_mailboxes_without_leaking_subscriptions() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut device = Device::new("weekly", &clock);
    let mut relay = Relay::default();
    device.core.create_identity().unwrap();
    device.online(&mut relay);
    let self_boxes = |device: &Device| {
        device
            .subscribed
            .iter()
            .filter(|m| m.starts_with("self-"))
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    let mut previous = self_boxes(&device);
    assert_eq!(previous.len(), 2);
    for _ in 0..24 {
        clock.advance(privcord_crypto::selfbox::EPOCH_MS);
        device.online(&mut relay);
        let current = self_boxes(&device);
        assert_eq!(current.len(), 2);
        assert_eq!(current.intersection(&previous).count(), 1);
        previous = current;
    }
}

#[test]
fn reconnect_after_weekly_rotation_unsubscribes_old_mailboxes() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut device = Device::new("offline rotation", &clock);
    let mut relay = Relay::default();
    device.core.create_identity().unwrap();
    device.online(&mut relay);
    let original = device.subscribed.clone();
    device.transport.set_signaling(false);
    device.core.tick();
    clock.advance(3 * privcord_crypto::selfbox::EPOCH_MS);
    device.core.tick();
    device.transport.set_signaling(true);
    device.online(&mut relay);
    assert_eq!(
        device
            .subscribed
            .iter()
            .filter(|m| m.starts_with("self-"))
            .count(),
        2
    );
    assert!(device
        .subscribed
        .intersection(&original)
        .all(|m| !m.starts_with("self-")));
}

#[test]
fn a_large_group_history_and_later_messages_sync_through_relays() {
    let clock = FakeClock::at(1_700_000_000_000);
    let storage = MemoryStorage::new();
    let mut device = Device::on(
        "group history",
        &clock,
        storage.clone(),
        MemorySecureStore::new(),
    );
    device.core.create_identity().unwrap();
    let (card, friend) = friend(&clock);
    device
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut relay = Relay::default();
    let mut laptop = link_laptop(&mut device, &mut relay, &clock);
    let group = device
        .core
        .create_group("Group history", std::slice::from_ref(&friend))
        .unwrap();
    let mut latest = String::new();
    for number in 0..64 {
        latest = format!("Group rename {number}");
        clock.advance(1);
        device.core.rename_group(&group, &latest).unwrap();
    }
    use privcord_ports::Storage;
    let group_log = storage.kv("groups.v1").unwrap().unwrap();
    assert!(
        group_log.len() > 24 * 1024,
        "test needs a history larger than one relay entry"
    );
    device
        .core
        .send_message(&friend, "after the large group history", None)
        .unwrap();
    device.online(&mut relay);
    laptop.online(&mut relay);
    let groups = laptop.core.snapshot().groups;
    assert!(
        groups
            .iter()
            .any(|g| g.group_id == group && g.name == latest),
        "{groups:?}"
    );
    assert!(laptop
        .texts()
        .contains(&"after the large group history".to_owned()));
}

#[test]
fn a_group_and_its_first_message_reach_a_linked_device_together() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, friend) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    // The laptop is away while the group is made and first written to; it then gets both in one go.
    let group = phone
        .core
        .create_group("Picnic", std::slice::from_ref(&friend))
        .unwrap();
    phone
        .core
        .send_group_message(&group, "first words in the picnic group", None)
        .unwrap();
    phone.online(&mut relay);
    for _ in 0..3 {
        laptop.online(&mut relay);
    }
    assert!(laptop
        .core
        .snapshot()
        .groups
        .iter()
        .any(|g| g.group_id == group));
    assert!(
        laptop
            .texts()
            .contains(&"first words in the picnic group".to_owned()),
        "the group's first message was dropped on the linked device"
    );
}

#[test]
fn local_log_write_failure_retries_before_the_entry_is_advertised() {
    let clock = FakeClock::at(1_700_000_000_000);
    let storage = MemoryStorage::new();
    let mut device = Device::on(
        "retry journal",
        &clock,
        storage.clone(),
        MemorySecureStore::new(),
    );
    device.core.create_identity().unwrap();
    let (card, friend) = friend(&clock);
    device
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut relay = Relay::default();
    let mut laptop = link_laptop(&mut device, &mut relay, &clock);
    device
        .core
        .send_message(&friend, "retry the sync write", None)
        .unwrap();
    let before = device.core.sync_log_len();
    storage.fail_next_applies(1);
    device.core.tick();
    assert_eq!(device.core.sync_log_len(), before);
    laptop.online(&mut relay);
    assert!(!laptop.texts().iter().any(|t| t == "retry the sync write"));

    device.online(&mut relay);
    laptop.online(&mut relay);
    assert!(laptop.texts().iter().any(|t| t == "retry the sync write"));
}

#[test]
fn relay_sync_waits_for_the_background_policy_and_catches_up_on_resume() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("power policy phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, peer) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..4 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    laptop.core.set_background_policy(false, false);
    phone
        .core
        .send_message(&peer, "catch up once charged", None)
        .unwrap();
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(laptop
        .subscribed
        .iter()
        .all(|mailbox| !mailbox.starts_with("self-")));
    assert!(!laptop
        .texts()
        .iter()
        .any(|text| text == "catch up once charged"));

    laptop.core.set_background_policy(true, true);
    let scans = laptop.storage.message_scans();
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert!(laptop
        .texts()
        .iter()
        .any(|text| text == "catch up once charged"));
    assert_eq!(
        laptop.storage.message_scans(),
        scans,
        "a regular incoming message needs only indexed reads"
    );
}

#[test]
fn incoming_sync_retries_a_failed_chat_write_before_advancing_the_index() {
    use privcord_ports::Storage;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("projection phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, peer) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..4 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    phone
        .core
        .send_message(&peer, "retry incoming projection", None)
        .unwrap();
    phone.online(&mut relay);
    let old = laptop.storage.kv("sync.index").unwrap();
    let boxes: Vec<_> = laptop
        .subscribed
        .iter()
        .filter(|m| m.starts_with("self-"))
        .cloned()
        .collect();
    laptop.storage.fail_next_applies(20);
    for mailbox in boxes {
        if let Some(blobs) = relay.boxes.get(&mailbox) {
            let from = laptop.read.get(&mailbox).copied().unwrap_or_default();
            for blob in &blobs[from..] {
                laptop.core.signal_blob(&mailbox, blob);
            }
            laptop.read.insert(mailbox, blobs.len());
        }
    }
    assert_eq!(laptop.storage.kv("sync.index").unwrap(), old);
    assert!(!laptop
        .texts()
        .iter()
        .any(|text| text == "retry incoming projection"));
    laptop.storage.fail_next_applies(0);
    laptop.core.tick();
    assert!(laptop
        .texts()
        .iter()
        .any(|text| text == "retry incoming projection"));
    assert_ne!(laptop.storage.kv("sync.index").unwrap(), old);
}

#[test]
fn restart_loads_local_entries_written_before_the_index_update() {
    use privcord_ports::Storage;
    let clock = FakeClock::at(1_700_000_000_000);
    let storage = MemoryStorage::new();
    let secure = MemorySecureStore::new();
    let mut device = Device::on("durable journal", &clock, storage.clone(), secure.clone());
    device.core.create_identity().unwrap();
    let (card, friend) = friend(&clock);
    device
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut relay = Relay::default();
    let mut laptop = link_laptop(&mut device, &mut relay, &clock);
    device.transport.set_signaling(false);
    let old_index = storage.kv("sync.index").unwrap().unwrap();
    device
        .core
        .send_message(&friend, "written just before restart", None)
        .unwrap();
    // The journal write succeeds. The next write (its replica index) fails.
    storage.fail_apply_at(2);
    device.core.tick();
    assert_eq!(storage.kv("sync.index").unwrap().unwrap(), old_index);
    drop(device);

    let mut device = Device::on("restart durable journal", &clock, storage.clone(), secure);
    assert_ne!(storage.kv("sync.index").unwrap().unwrap(), old_index);
    device
        .core
        .send_message(&friend, "written just after restart", None)
        .unwrap();
    device.online(&mut relay);
    laptop.online(&mut relay);
    assert!(laptop
        .texts()
        .iter()
        .any(|t| t == "written just before restart"));
    assert!(laptop
        .texts()
        .iter()
        .any(|t| t == "written just after restart"));
}

#[test]
fn a_single_install_posts_only_a_short_hello_and_a_stranger_cannot_read_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut alone = Device::new("alone", &clock);
    alone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    alone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    for i in 0..5 {
        alone
            .core
            .send_message(&fran, &format!("m{i}"), None)
            .unwrap();
    }
    alone.online(&mut relay);
    // Only hellos: nobody else is there to read entries.
    let posted: usize = relay.boxes.values().map(Vec::len).sum();
    assert!(posted <= 2, "posted {posted}");

    let mut stranger = Device::new("stranger", &clock);
    stranger.core.create_identity().unwrap();
    stranger.online(&mut relay);
    // A different account listens on different mailboxes.
    assert!(stranger.subscribed.is_disjoint(&alone.subscribed));
    for (m, blobs) in &relay.boxes {
        for b in blobs {
            stranger.core.signal_blob(m, b);
        }
    }
    assert!(stranger.texts().is_empty());
    assert!(stranger.core.sync_devices().is_empty());
}

#[test]
fn a_restarted_install_carries_on_its_log_without_reusing_a_number() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let (laptop_storage, laptop_secure) = (MemoryStorage::new(), MemorySecureStore::new());
    let mut laptop = Device::on(
        "laptop",
        &clock,
        laptop_storage.clone(),
        laptop_secure.clone(),
    );
    laptop.core.recover_identity(&phrase, "").unwrap();
    phone.online(&mut relay);
    laptop.online(&mut relay);
    phone.online(&mut relay);
    laptop.online(&mut relay);

    let (card, fran) = friend(&clock);
    laptop
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    laptop
        .core
        .send_message(&fran, "before the restart", None)
        .unwrap();
    laptop.online(&mut relay);
    let device = laptop.core.this_device_id().unwrap().to_owned();
    drop(laptop);

    // The laptop app starts again (a different random seed: nothing may depend on luck).
    let mut laptop = Device::on("laptop-again", &clock, laptop_storage, laptop_secure);
    laptop.subscribed.clear();
    assert_eq!(laptop.core.this_device_id(), Some(device.as_str()));
    assert_eq!(
        laptop.core.sync_devices().len(),
        1,
        "it still knows the phone"
    );
    laptop
        .core
        .send_message(&fran, "after the restart", None)
        .unwrap();
    laptop.read = HashMap::new();
    laptop.online(&mut relay);

    phone.online(&mut relay);
    assert_eq!(phone.texts(), ["after the restart", "before the restart"]);
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );
}

#[test]
fn history_from_before_sync_groups_and_read_marks_reach_a_restored_install() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let phone_card = phone.core.own_card(Some("Pat")).unwrap();
    let fran_card = fran.core.own_card(Some("Fran")).unwrap();
    phone
        .core
        .add_contact(&fran_card, ContactTrust::Verified)
        .unwrap();
    fran.core
        .add_contact(&phone_card, ContactTrust::Verified)
        .unwrap();

    // Fran writes while the phone is away; the relay keeps it (store and forward), the phone picks it up.
    fran.core.set_store_forward(true).unwrap();
    fran.core
        .send_message(phone.core.own_uid().unwrap(), "hello phone", None)
        .unwrap();
    fran.online(&mut relay);
    phone.online(&mut relay);
    assert_eq!(phone.texts(), ["hello phone"]);

    // The phone's history before any other device exists: a reply, a reaction, a group.
    phone.core.send_message(&fran_uid, "reply", None).unwrap();
    let hello = phone.message_id("hello phone");
    phone.core.react(&hello, "😂").unwrap();
    phone
        .core
        .create_group("Trip", std::slice::from_ref(&fran_uid))
        .unwrap();
    phone.online(&mut relay);

    // Much later a laptop is restored from the phrase and meets the phone through the relay.
    clock.advance(86_400_000);
    let mut laptop = Device::new("laptop", &clock);
    laptop.core.recover_identity(&phrase, "").unwrap();
    laptop.online(&mut relay);
    phone.online(&mut relay);
    laptop.online(&mut relay);

    let snap = laptop.core.snapshot();
    assert!(
        snap.contacts.iter().any(|c| c.uid == fran_uid),
        "the friend"
    );
    assert_eq!(laptop.texts(), ["hello phone", "reply"], "the messages");
    assert!(snap.groups.iter().any(|g| g.name == "Trip"), "the group");
    assert!(
        snap.reactions
            .iter()
            .any(|(id, r)| id == &hello && r.iter().any(|(_, e)| e == "😂")),
        "the reaction"
    );

    // Read on the laptop, read on the phone (and nothing new for Fran: the laptop already told her nothing twice).
    let unread = |d: &Device| {
        d.core
            .snapshot()
            .messages
            .into_iter()
            .flat_map(|(_, v)| v)
            .filter(|m| m.text == "hello phone" && m.read_at.is_none())
            .count()
    };
    assert_eq!(unread(&laptop), 1);
    laptop.core.mark_read(&fran_uid).unwrap();
    laptop.online(&mut relay);
    phone.online(&mut relay);
    assert_eq!(unread(&phone), 0, "read on the laptop, read on the phone");
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );
}

fn link_codes(events: &mut privcord_engine::EventStream) -> (Vec<String>, Vec<String>) {
    let (mut codes, mut stages) = (Vec::new(), Vec::new());
    while let Ok((_, e)) = events.try_recv() {
        if let privcord_engine::EngineEvent::DeviceLink { stage, code, .. } = e {
            if let Some(c) = code {
                codes.push(c);
            }
            stages.push(stage);
        }
    }
    (codes, stages)
}

#[test]
fn a_device_linked_by_code_gets_the_history_but_never_the_account_key() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone
        .core
        .send_message(&fran, "before the laptop", None)
        .unwrap();
    phone.online(&mut relay);

    let mut laptop = Device::new("laptop", &clock);
    let mut phone_events = phone.core.subscribe();
    let mut laptop_events = laptop.core.subscribe();
    let code = phone.core.start_device_link().unwrap();
    laptop.core.join_device_link(&code, "Laptop").unwrap();
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // Both screens show the same six digits, and the person confirms on the phone.
    let (phone_code, _) = link_codes(&mut phone_events);
    let (laptop_code, _) = link_codes(&mut laptop_events);
    assert_eq!(phone_code.len(), 1);
    assert_eq!(phone_code, laptop_code);
    phone.core.confirm_device_link(true).unwrap();
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // Whoever sends the grant, the laptop waits for the person to say the digits match: a grant must not join it to an
    // account before that.
    let (_, early) = link_codes(&mut laptop_events);
    assert!(
        !early.contains(&"done".to_owned()),
        "joined without a confirm: {early:?}"
    );
    assert!(laptop.core.device_list().is_none());
    assert_eq!(laptop.core.submit_link_code(&laptop_code[0]), Ok(true));
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let (_, stages) = link_codes(&mut laptop_events);
    assert!(stages.contains(&"done".to_owned()), "{stages:?}");

    // The laptop is a device of the same account, without the account key.
    assert_eq!(laptop.core.own_uid(), phone.core.own_uid());
    assert!(phone.core.holds_account_key());
    assert!(!laptop.core.holds_account_key());
    assert_eq!(phone.core.device_list().unwrap().active().count(), 2);
    assert_eq!(
        laptop.core.device_list().unwrap(),
        phone.core.device_list().unwrap()
    );
    assert_eq!(
        laptop.core.own_card(None).unwrap(),
        phone.core.own_card(None).unwrap(),
        "it shares the account's card"
    );

    // It got the sync key from the phone (sealed to it) and the history through the self-mailbox.
    assert!(laptop
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|c| c.uid == fran));
    assert_eq!(laptop.texts(), ["before the laptop"]);

    // Linking another device needs the account key (it signs the list): the laptop says so.
    assert_eq!(
        laptop.core.start_device_link().err(),
        Some(privcord_engine::ErrorCode::NeedsAccountKey)
    );

    // What the laptop does that needs no account key still syncs back: a delete for me.
    let id = laptop.message_id("before the laptop");
    laptop.core.delete_message(&id, false).unwrap();
    // A deletion asks for a snapshot (so the deleted text can leave the log): give it the rounds to settle.
    for _ in 0..6 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert!(phone.texts().is_empty(), "hidden on the phone too");
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );
}

#[test]
fn a_wrong_code_links_nothing() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = Device::new("laptop", &clock);
    phone.online(&mut relay);
    let _code = phone.core.start_device_link().unwrap();
    assert_eq!(
        laptop
            .core
            .join_device_link("duocord-link-1:not-a-code", "Laptop")
            .err(),
        Some(privcord_engine::ErrorCode::InvalidInvite)
    );
    // A code the phone never made: nobody answers, nothing is granted.
    let mut other = Device::new("other", &clock);
    other.core.create_identity().unwrap();
    other.online(&mut relay);
    let foreign = other.core.start_device_link().unwrap();
    let mut stranger = Device::new("stranger", &clock);
    stranger
        .core
        .join_device_link(&foreign, "Stranger")
        .unwrap();
    for _ in 0..3 {
        stranger.online(&mut relay);
        other.online(&mut relay);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    // Without confirming on `other`, the stranger has no account, and the phone's list is untouched.
    assert!(stranger.core.own_uid().is_none());
    assert_eq!(phone.core.device_list().unwrap().active().count(), 1);
    // Refusing ends it.
    other.online(&mut relay);
    other.core.confirm_device_link(false).unwrap();
    for _ in 0..2 {
        stranger.online(&mut relay);
        other.online(&mut relay);
    }
    assert!(stranger.core.own_uid().is_none());
}

#[test]
fn friends_hear_of_a_linked_device_once_and_keep_the_newest_list() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    phone.core.set_store_forward(false).unwrap();
    fran.core.set_store_forward(false).unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let phone_uid = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    phone.online(&mut relay);
    fran.online(&mut relay);
    // One device only: friends are told nothing.
    assert!(fran.core.contact_device_list(&phone_uid).is_none());
    let fran_box = privcord_crypto::seal::mailbox_for(fran_uid.as_str());
    let posted_before = relay.boxes.get(&fran_box).map_or(0, Vec::len);
    assert_eq!(posted_before, 0);

    let mut laptop = Device::new("laptop", &clock);
    laptop.core.set_store_forward(false).unwrap();
    let mut laptop_events = laptop.core.subscribe();
    let code = phone.core.start_device_link().unwrap();
    laptop.core.join_device_link(&code, "Laptop").unwrap();
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let (shown, _) = link_codes(&mut laptop_events);
    assert_eq!(laptop.core.submit_link_code(&shown[0]), Ok(true));
    phone.core.confirm_device_link(true).unwrap();
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert_eq!(phone.core.device_list().unwrap().active().count(), 2);

    // The phone and the laptop each told Fran (sealed to her mailbox) once, and she keeps the list they carry.
    fran.online(&mut relay);
    let known = fran
        .core
        .contact_device_list(&phone_uid)
        .expect("Fran knows the devices");
    assert_eq!(&known, phone.core.device_list().unwrap());
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    assert!(known.get(&laptop_id).is_some_and(|d| d.active()));
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert_eq!(
        relay.boxes.get(&fran_box).map_or(0, Vec::len),
        2,
        "told once by each device"
    );

    // Removing the friend forgets their devices too.
    fran.core.remove_contact(&phone_uid).unwrap();
    assert!(fran.core.contact_device_list(&phone_uid).is_none());
}

/// The scan direction's first half: the laptop shows a code, the phone scans it, both ends run the exchange.
/// Returns the laptop, the code the laptop showed and the six digits the phone shows.
fn scan_link_until_digits(
    phone: &mut Device,
    laptop: &mut Device,
    relay: &mut Relay,
    phone_events: &mut privcord_engine::EventStream,
    laptop_events: &mut privcord_engine::EventStream,
) -> (String, String) {
    let code = laptop.core.start_scan_link_offer("Laptop").unwrap();
    // The laptop's request waits on the relay: the phone scans a moment later.
    laptop.online(relay);
    phone.core.host_scanned_link(&code).unwrap();
    for _ in 0..3 {
        phone.online(relay);
        laptop.online(relay);
    }
    let (phone_codes, _) = link_codes(phone_events);
    let (laptop_codes, laptop_stages) = link_codes(laptop_events);
    assert_eq!(phone_codes.len(), 1, "the phone shows six digits");
    assert!(
        laptop_codes.is_empty(),
        "the laptop never shows its digits: {laptop_codes:?}"
    );
    assert!(
        laptop_stages.contains(&"enter-code".to_owned()),
        "{laptop_stages:?}"
    );
    (code, phone_codes[0].clone())
}

#[test]
fn a_laptop_that_shows_the_code_is_linked_by_the_phone_after_the_digits_are_typed() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone
        .core
        .send_message(&fran, "before the laptop", None)
        .unwrap();
    phone.online(&mut relay);

    let mut laptop = Device::new("laptop", &clock);
    let mut phone_events = phone.core.subscribe();
    let mut laptop_events = laptop.core.subscribe();
    let (_code, digits) = scan_link_until_digits(
        &mut phone,
        &mut laptop,
        &mut relay,
        &mut phone_events,
        &mut laptop_events,
    );

    // The person types the phone's digits on the laptop (spaces and dashes do not matter), then taps Link on the phone.
    let spaced = format!("{} {}", &digits[..3], &digits[3..]);
    assert_eq!(laptop.core.submit_link_code(&spaced), Ok(true));
    phone.core.confirm_device_link(true).unwrap();
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let (_, stages) = link_codes(&mut laptop_events);
    assert!(stages.contains(&"matched".to_owned()), "{stages:?}");
    assert!(stages.contains(&"done".to_owned()), "{stages:?}");

    assert_eq!(laptop.core.own_uid(), phone.core.own_uid());
    assert!(phone.core.holds_account_key());
    assert!(
        !laptop.core.holds_account_key(),
        "the account key stays on the phone"
    );
    assert_eq!(phone.core.device_list().unwrap().active().count(), 2);
    assert_eq!(laptop.texts(), ["before the laptop"], "the history follows");
}

#[test]
fn the_grant_waits_for_the_digits_and_goes_through_once_they_match() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    phone.online(&mut relay);
    let mut laptop = Device::new("laptop", &clock);
    let mut phone_events = phone.core.subscribe();
    let mut laptop_events = laptop.core.subscribe();
    let (_code, digits) = scan_link_until_digits(
        &mut phone,
        &mut laptop,
        &mut relay,
        &mut phone_events,
        &mut laptop_events,
    );
    // The person taps Link on the phone first: the laptop holds the grant, it does not become a device yet.
    phone.core.confirm_device_link(true).unwrap();
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert!(
        laptop.core.own_uid().is_none(),
        "not linked before the digits match"
    );
    // Then the digits: now it is.
    assert_eq!(laptop.core.submit_link_code(&digits), Ok(true));
    for _ in 0..3 {
        laptop.online(&mut relay);
    }
    assert_eq!(laptop.core.own_uid(), phone.core.own_uid());
}

#[test]
fn wrong_digits_never_link_and_three_wrong_tries_end_the_link() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    phone.online(&mut relay);
    let mut laptop = Device::new("laptop", &clock);
    let mut phone_events = phone.core.subscribe();
    let mut laptop_events = laptop.core.subscribe();
    let (_code, digits) = scan_link_until_digits(
        &mut phone,
        &mut laptop,
        &mut relay,
        &mut phone_events,
        &mut laptop_events,
    );
    let wrong = if digits == "000000" {
        "111111"
    } else {
        "000000"
    };
    phone.core.confirm_device_link(true).unwrap();
    assert_eq!(laptop.core.submit_link_code(wrong), Ok(false));
    assert_eq!(
        laptop.core.submit_link_code("12"),
        Ok(false),
        "too short is wrong too"
    );
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert!(laptop.core.own_uid().is_none(), "wrong digits link nothing");
    // The third wrong try ends it: even the right digits do nothing afterwards.
    assert_eq!(laptop.core.submit_link_code(wrong), Ok(false));
    let (_, stages) = link_codes(&mut laptop_events);
    assert!(
        stages.contains(&"wrong-code".to_owned()) && stages.contains(&"failed".to_owned()),
        "{stages:?}"
    );
    assert_eq!(
        laptop.core.submit_link_code(&digits),
        Err(privcord_engine::ErrorCode::InviteNotFound)
    );
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    assert!(laptop.core.own_uid().is_none());
}

#[test]
fn someone_who_photographed_the_laptops_code_cannot_pose_as_the_phone() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    // The attacker has an account of their own and the laptop's code (a photo of the QR).
    let mut attacker = Device::new("attacker", &clock);
    attacker.core.create_identity().unwrap();
    attacker.online(&mut relay);
    let mut laptop = Device::new("laptop", &clock);
    let mut laptop_events = laptop.core.subscribe();
    let code = laptop.core.start_scan_link_offer("Laptop").unwrap();
    laptop.online(&mut relay);
    attacker.core.host_scanned_link(&code).unwrap();
    for _ in 0..3 {
        attacker.online(&mut relay);
        laptop.online(&mut relay);
    }
    // The attacker answers, sees the same digits as the laptop and grants at once: the laptop still holds it, because
    // the person has no digits to type (the real phone was never involved).
    attacker.core.confirm_device_link(true).unwrap();
    for _ in 0..4 {
        attacker.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        laptop.core.own_uid().is_none(),
        "the attacker's account is not adopted"
    );
    // Guessing: three tries at six digits do not get there either, and then it is over.
    for guess in ["123456", "654321", "246802"] {
        let r = laptop.core.submit_link_code(guess);
        assert!(
            r == Ok(false) || r == Err(privcord_engine::ErrorCode::InviteNotFound),
            "{r:?}"
        );
    }
    assert!(laptop.core.own_uid().is_none());
    let (laptop_codes, _) = link_codes(&mut laptop_events);
    assert!(
        laptop_codes.is_empty(),
        "the laptop never shows digits to copy"
    );
}

#[test]
fn the_phone_answers_only_the_first_request_and_repeats_its_answer_for_the_same_one() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    phone.online(&mut relay);
    let mut laptop = Device::new("laptop", &clock);
    let mut phone_events = phone.core.subscribe();
    let mut laptop_events = laptop.core.subscribe();
    let code = laptop.core.start_scan_link_offer("Laptop").unwrap();
    laptop.online(&mut relay);
    phone.core.host_scanned_link(&code).unwrap();
    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let answers = |relay: &Relay| -> usize {
        relay
            .boxes
            .values()
            .flatten()
            .filter(|b| !b.is_empty())
            .count()
    };
    let after_first = answers(&relay);
    assert!(after_first >= 3, "request, answer, reveal");

    // The laptop's request posted again (as it is every few seconds until an answer comes): the phone answers the same
    // request again with the same answer, and the exchange goes on to the same digits.
    clock.advance(6_000);
    laptop.online(&mut relay);
    phone.online(&mut relay);
    let (phone_codes, _) = link_codes(&mut phone_events);
    assert_eq!(
        phone_codes.len(),
        1,
        "one set of digits, not two: {phone_codes:?}"
    );
    let _ = link_codes(&mut laptop_events);

    // Someone with a photo of the code joins the same mailbox with a request of their own: the phone does not answer it
    // (it holds the one request it answered), so the real exchange goes on undisturbed to the same digits.
    let mut intruder = Device::new("intruder", &clock);
    let _ = intruder.core.join_device_link(&code, "Intruder");
    for _ in 0..3 {
        intruder.online(&mut relay);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let (more_phone_codes, _) = link_codes(&mut phone_events);
    assert!(
        more_phone_codes.is_empty(),
        "no second set of digits: {more_phone_codes:?}"
    );
    assert_eq!(laptop.core.submit_link_code(&phone_codes[0]), Ok(true));
    phone.core.confirm_device_link(true).unwrap();
    for _ in 0..4 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        intruder.online(&mut relay);
    }
    assert_eq!(
        laptop.core.own_uid(),
        phone.core.own_uid(),
        "the real laptop is linked"
    );
    assert!(intruder.core.own_uid().is_none(), "the intruder is not");
    assert_eq!(phone.core.device_list().unwrap().active().count(), 2);
}

#[test]
fn an_offer_that_nobody_scans_expires_and_the_request_is_posted_again_meanwhile() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut laptop = Device::new("laptop", &clock);
    let mut laptop_events = laptop.core.subscribe();
    let _code = laptop.core.start_scan_link_offer("Laptop").unwrap();
    laptop.online(&mut relay);
    let posted = |relay: &Relay| relay.boxes.values().map(Vec::len).sum::<usize>();
    assert_eq!(posted(&relay), 1);
    // Nothing scans it: a few seconds later the request is posted again (not on every tick).
    laptop.online(&mut relay);
    assert_eq!(posted(&relay), 1, "not before the repost interval");
    clock.advance(6_000);
    laptop.online(&mut relay);
    assert_eq!(posted(&relay), 2, "posted again");
    // After ten minutes it is gone.
    clock.advance(11 * 60_000);
    laptop.online(&mut relay);
    let (_, stages) = link_codes(&mut laptop_events);
    assert!(stages.contains(&"expired".to_owned()), "{stages:?}");
    assert_eq!(
        laptop.core.submit_link_code("123456"),
        Err(privcord_engine::ErrorCode::InviteNotFound)
    );
}

#[test]
fn a_device_with_an_account_cannot_start_a_scan_offer_and_the_phone_needs_the_account_key() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    phone.online(&mut relay);
    assert_eq!(
        phone.core.start_scan_link_offer("Phone").err(),
        Some(privcord_engine::ErrorCode::IdentityExists)
    );
    // A linked laptop does not hold the account key, so it cannot host a scanned code either.
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let mut third = Device::new("third", &clock);
    let code = third.core.start_scan_link_offer("Third").unwrap();
    assert_eq!(
        laptop.core.host_scanned_link(&code).err(),
        Some(privcord_engine::ErrorCode::NeedsAccountKey)
    );
    assert_eq!(
        phone.core.host_scanned_link("not a code").err(),
        Some(privcord_engine::ErrorCode::InvalidInvite)
    );
}

/// Links a laptop to `phone` by code, through `relay`.
fn link_laptop(phone: &mut Device, relay: &mut Relay, clock: &Arc<FakeClock>) -> Device {
    link_device(phone, relay, clock, "laptop")
}

fn link_device(
    phone: &mut Device,
    relay: &mut Relay,
    clock: &Arc<FakeClock>,
    seed: &str,
) -> Device {
    let mut laptop = Device::new(seed, clock);
    let mut laptop_events = laptop.core.subscribe();
    let code = phone.core.start_device_link().unwrap();
    laptop.core.join_device_link(&code, seed).unwrap();
    for _ in 0..3 {
        laptop.online(relay);
        phone.online(relay);
    }
    let (shown, _) = link_codes(&mut laptop_events);
    assert_eq!(laptop.core.submit_link_code(&shown[0]), Ok(true));
    phone.core.confirm_device_link(true).unwrap();
    for _ in 0..4 {
        laptop.online(relay);
        phone.online(relay);
    }
    assert!(phone
        .core
        .device_list()
        .unwrap()
        .get(laptop.core.this_device_id().unwrap())
        .is_some());
    laptop
}

#[test]
fn a_failed_disk_write_while_confirming_a_link_leaves_the_new_device_unlinked() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = Device::new("laptop", &clock);
    let mut laptop_events = laptop.core.subscribe();
    let code = phone.core.start_device_link().unwrap();
    laptop.core.join_device_link(&code, "laptop").unwrap();
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let (shown, _) = link_codes(&mut laptop_events);
    assert_eq!(laptop.core.submit_link_code(&shown[0]), Ok(true));
    phone.storage.fail_next_applies(1);
    assert!(phone.core.confirm_device_link(true).is_err());
    for _ in 0..4 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // The phone never saved the laptop: the laptop must not believe it was let in.
    assert_eq!(phone.core.device_list().unwrap().devices.len(), 1);
    assert!(
        laptop.core.own_uid().is_none(),
        "half-linked: the laptop joined an account whose list does not have it"
    );
    // Trying again works.
    let laptop = link_laptop(&mut phone, &mut relay, &clock);
    assert_eq!(laptop.core.own_uid(), phone.core.own_uid());
}

fn delivery(d: &Device, text: &str) -> privcord_domain::message::DeliveryState {
    d.core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .find(|m| m.text == text)
        .map(|m| m.delivery_state)
        .unwrap()
}

#[test]
fn a_linked_device_talks_to_a_friend_and_every_device_gets_the_answer() {
    use privcord_domain::message::DeliveryState;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let pat = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    // Messages wait on the relay for whoever is offline.
    phone.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_store_forward(true).unwrap();

    // The laptop, without the account key, writes to Fran. She gets it from Pat, and her receipt reaches the laptop.
    laptop
        .core
        .send_message(&fran_uid, "hi from the laptop", None)
        .unwrap();
    for _ in 0..2 {
        laptop.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(fran.texts().contains(&"hi from the laptop".to_owned()));
    let from = fran
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(c, v)| v.into_iter().map(move |m| (c.clone(), m)))
        .find(|(_, m)| m.text == "hi from the laptop")
        .unwrap();
    assert_eq!(from.0, privcord_domain::ConversationId::Direct(pat.clone()));
    assert_eq!(from.1.sender_id, pat);
    laptop.online(&mut relay);
    assert_eq!(
        delivery(&laptop, "hi from the laptop"),
        DeliveryState::Delivered
    );

    // The phone has the message through sync, and the tick too.
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert_eq!(
        delivery(&phone, "hi from the laptop"),
        DeliveryState::Delivered
    );

    // Fran answers: a copy goes to each of Pat's devices, and both have it straight from her.
    fran.core.send_message(&pat, "hello Pat", None).unwrap();
    fran.online(&mut relay);
    fran.online(&mut relay);
    // The phone has it from Fran herself (the laptop has not been online since, so no sync copy exists yet).
    phone.online(&mut relay);
    assert!(phone.texts().contains(&"hello Pat".to_owned()));
    laptop.online(&mut relay);
    assert!(laptop.texts().contains(&"hello Pat".to_owned()));
    fran.online(&mut relay);
    assert_eq!(delivery(&fran, "hello Pat"), DeliveryState::Delivered);

    // Fran can see which of Pat's devices has it: each answered once.
    let receipts = fran.core.message_receipts(&fran.message_id("hello Pat"));
    let phone_id = phone.core.this_device_id().unwrap();
    let laptop_id = laptop.core.this_device_id().unwrap();
    let mut ids: Vec<&str> = receipts.iter().map(|r| r.device_id.as_str()).collect();
    ids.sort_unstable();
    let mut want = vec![phone_id, laptop_id];
    want.sort_unstable();
    assert_eq!(ids, want, "{receipts:?}");
    assert!(receipts
        .iter()
        .all(|r| r.state == "delivered" && r.device_name.is_some() && r.at > 0));
    // An unknown message has no receipts.
    assert_eq!(
        fran.core
            .message_receipts(&MessageId::new("0".repeat(32)).unwrap()),
        vec![]
    );
}

/// Frames between two devices that are linked directly. `a_addr` is how `b` names `a`, `b_addr` how `a` names `b`.
fn pump_link(a: &mut Device, a_addr: &UserId, b: &mut Device, b_addr: &UserId) {
    for _ in 0..50 {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            return;
        }
        for (to, f) in fa {
            if &to == b_addr {
                b.core.frame_received(a_addr, &f);
            }
        }
        for (to, f) in fb {
            if &to == a_addr {
                a.core.frame_received(b_addr, &f);
            }
        }
    }
}

#[test]
fn a_linked_device_and_a_friend_link_directly_each_by_its_own_keys() {
    use privcord_domain::{message::DeliveryState, state::ConnectionPath};
    use privcord_engine::LinkSecurity;
    for security in [
        LinkSecurity::EngineEncrypted,
        LinkSecurity::TransportEncrypted,
        LinkSecurity::Layered,
    ] {
        let clock = FakeClock::at(1_700_000_000_000);
        let mut relay = Relay::default();
        let mut phone = Device::new("phone", &clock);
        phone.core.create_identity().unwrap();
        let mut fran = Device::new("fran", &clock);
        fran.core.create_identity().unwrap();
        let fran_uid = fran.core.own_uid().unwrap().clone();
        let pat = phone.core.own_uid().unwrap().clone();
        phone
            .core
            .add_contact(
                &fran.core.own_card(Some("Fran")).unwrap(),
                ContactTrust::Verified,
            )
            .unwrap();
        fran.core
            .add_contact(
                &phone.core.own_card(Some("Pat")).unwrap(),
                ContactTrust::Verified,
            )
            .unwrap();
        let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
        // Fran hears of the laptop (the phone's notice), and from then on reaches each of Pat's devices.
        fran.online(&mut relay);
        let laptop_addr =
            UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();

        // Over Bluetooth each pair of devices finds only each other: the laptop and Fran share a secret the phone
        // does not have.
        let secret = laptop.core.ble_secret(&fran_uid).unwrap();
        assert_eq!(secret, fran.core.ble_secret(&laptop_addr).unwrap());
        assert_ne!(secret, phone.core.ble_secret(&fran_uid).unwrap());

        laptop.transport.set_connected(&fran_uid, true);
        fran.transport.set_connected(&laptop_addr, true);
        laptop
            .core
            .link_up_with(&fran_uid, ConnectionPath::DirectLan, security)
            .unwrap();
        fran.core
            .link_up_with(&laptop_addr, ConnectionPath::DirectLan, security)
            .unwrap();
        pump_link(&mut laptop, &laptop_addr, &mut fran, &fran_uid);
        let connected = |d: &Device, who: &UserId| {
            d.core
                .snapshot()
                .contacts
                .iter()
                .find(|c| &c.uid == who)
                .map(|c| c.connection)
        };
        assert!(
            matches!(
                connected(&laptop, &fran_uid),
                Some(privcord_domain::state::ConnectionState::Connected { .. })
            ),
            "{security:?}"
        );
        assert!(matches!(
            connected(&fran, &pat),
            Some(privcord_domain::state::ConnectionState::Connected { .. })
        ));

        laptop
            .core
            .send_message(&fran_uid, "over the link", None)
            .unwrap();
        pump_link(&mut laptop, &laptop_addr, &mut fran, &fran_uid);
        assert!(fran.texts().contains(&"over the link".to_owned()));
        assert_eq!(delivery(&laptop, "over the link"), DeliveryState::Delivered);

        // Fran's answer goes over the live link too.
        fran.core.send_message(&pat, "back to you", None).unwrap();
        pump_link(&mut laptop, &laptop_addr, &mut fran, &fran_uid);
        assert!(laptop.texts().contains(&"back to you".to_owned()));
    }
}

#[test]
fn a_link_claiming_a_device_that_is_not_on_the_list_is_refused() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    // Fran knows of no device of Pat's: an address naming one is nobody to her.
    let made_up = UserId::new(format!("{pat}.00112233445566778899aabbccddeeff")).unwrap();
    assert!(fran
        .core
        .link_up(&made_up, ConnectionPath::DirectLan)
        .is_err());
    fran.core.frame_received(&made_up, "{\"kind\":\"hello\"}");
    assert!(fran.transport.drain().is_empty());
}

#[test]
fn a_friend_on_an_old_version_is_still_reached_from_every_device() {
    use privcord_domain::message::DeliveryState;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    // Fran's app predates device lists: it believes only the account key and never mentions devices.
    let mut fran = Device::new("fran", &clock);
    fran.core.act_as_old_version();
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let pat = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    for d in [&mut phone, &mut fran] {
        d.core.set_store_forward(true).unwrap();
    }
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_store_forward(true).unwrap();

    // The phone speaks to her as the account, so her app believes it.
    phone
        .core
        .send_message(&fran_uid, "from the phone", None)
        .unwrap();
    phone.online(&mut relay);
    fran.online(&mut relay);
    assert!(fran.texts().contains(&"from the phone".to_owned()));
    assert!(fran.core.contact_device_list(&pat).is_none());

    // What the laptop writes to her goes out from the phone (the laptop's own copy is one her app cannot check).
    laptop
        .core
        .send_message(&fran_uid, "from the laptop", None)
        .unwrap();
    laptop.online(&mut relay);
    fran.online(&mut relay);
    assert!(!fran.texts().contains(&"from the laptop".to_owned()));
    phone.online(&mut relay);
    phone.online(&mut relay);
    fran.online(&mut relay);
    assert!(fran.texts().contains(&"from the laptop".to_owned()));
    // Her receipt reaches the phone, and the laptop sees the tick.
    phone.online(&mut relay);
    laptop.online(&mut relay);
    laptop.online(&mut relay);
    assert_eq!(
        delivery(&laptop, "from the laptop"),
        DeliveryState::Delivered
    );

    // Her answers reach Pat's account, and through it the laptop.
    fran.core.send_message(&pat, "hi Pat", None).unwrap();
    fran.online(&mut relay);
    phone.online(&mut relay);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(phone.texts().contains(&"hi Pat".to_owned()));
    assert!(laptop.texts().contains(&"hi Pat".to_owned()));
}

#[test]
fn a_linked_device_creates_and_changes_a_group() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let pat = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    fran.online(&mut relay);
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();
    laptop.transport.set_connected(&fran_uid, true);
    fran.transport.set_connected(&laptop_addr, true);
    laptop
        .core
        .link_up(&fran_uid, ConnectionPath::DirectLan)
        .unwrap();
    fran.core
        .link_up(&laptop_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(&mut laptop, &laptop_addr, &mut fran, &fran_uid);

    // The laptop has no account key, and still makes the group: Fran's app checks the laptop against Pat's list.
    let gid = laptop
        .core
        .create_group("Weekend", std::slice::from_ref(&fran_uid))
        .unwrap();
    pump_link(&mut laptop, &laptop_addr, &mut fran, &fran_uid);
    let group_on = |d: &Device| {
        d.core
            .snapshot()
            .groups
            .into_iter()
            .find(|g| g.group_id == gid)
    };
    let on_fran = group_on(&fran).expect("Fran is in the group");
    assert_eq!(on_fran.name, "Weekend");
    laptop.core.rename_group(&gid, "Long weekend").unwrap();
    pump_link(&mut laptop, &laptop_addr, &mut fran, &fran_uid);
    assert_eq!(group_on(&fran).unwrap().name, "Long weekend");

    // The phone has the group through sync.
    laptop.online(&mut relay);
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert_eq!(group_on(&phone).expect("on the phone").name, "Long weekend");
}

#[test]
fn keys_go_ahead_through_the_relay_so_a_first_message_is_sealed_post_quantum() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core.set_store_forward(true).unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_store_forward(true).unwrap();
    // Fran hears of the laptop; the laptop hands her its keys through the relay. They never link.
    fran.online(&mut relay);
    laptop.online(&mut relay);
    fran.online(&mut relay);
    let before = counts(&relay);

    fran.core.send_message(&pat, "first ever", None).unwrap();
    fran.online(&mut relay);
    let new: Vec<privcord_domain::blob::SealedBlob> = relay
        .boxes
        .iter()
        .flat_map(|(m, v)| {
            let n = before.get(m).copied().unwrap_or(0);
            v[n..].iter()
        })
        .filter_map(|b| privcord_domain::blob::SealedBlob::decode(b))
        .collect();
    assert!(!new.is_empty());
    let laptop_addr = format!("{pat}.{}", laptop.core.this_device_id().unwrap());
    assert!(
        new.iter()
            .any(|b| b.v == 3 && b.to.is_empty() && b.from.is_empty()),
        "an anonymous envelope, sealed to the laptop's own keys"
    );
    assert!(
        new.iter().all(|b| b.to != laptop_addr),
        "nothing names the laptop"
    );
    laptop.online(&mut relay);
    assert!(laptop.texts().contains(&"first ever".to_owned()));
}

#[test]
fn a_file_reaches_the_other_devices_whole_and_only_when_bulk_work_is_allowed() {
    use privcord_domain::background::{DeviceState, NetworkKind};
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);

    // A photo of three chunks and a bit, sent from the phone.
    let bytes: Vec<u8> = (0..(3 * 32 * 1024 + 77))
        .map(|i| (i * 31 % 253) as u8)
        .collect();
    let id = phone
        .core
        .send_file(&fran, "beach.jpg", "image/jpeg", bytes.clone(), None)
        .unwrap();
    // The phone is on mobile data: the message syncs, its pieces wait.
    phone.core.set_bulk_allowed(
        privcord_domain::background::plan(DeviceState {
            battery_percent: Some(80),
            charging: false,
            network: NetworkKind::Metered,
            data_saver: false,
            power_saver: false,
            foreground: false,
        })
        .bulk,
    );
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(
        laptop.core.file(&id).unwrap().is_none(),
        "no bulk on mobile data"
    );
    assert!(
        !relay.boxes.keys().any(|m| m.starts_with("media-")),
        "nothing went up"
    );

    // On Wi-Fi the pieces go up, and the laptop puts the file together.
    phone.core.set_bulk_allowed(
        privcord_domain::background::plan(DeviceState {
            battery_percent: Some(80),
            charging: false,
            network: NetworkKind::Unmetered,
            data_saver: false,
            power_saver: false,
            foreground: false,
        })
        .bulk,
    );
    phone.online(&mut relay);
    laptop.online(&mut relay);
    laptop.online(&mut relay);
    let got = laptop
        .core
        .file(&id)
        .unwrap()
        .expect("the laptop has the file");
    assert_eq!(got.bytes, bytes);
    assert_eq!(
        (got.name.as_str(), got.mime.as_str()),
        ("beach.jpg", "image/jpeg")
    );
    // What the relay holds is unreadable without the key.
    let pieces: Vec<&String> = relay
        .boxes
        .iter()
        .filter(|(m, _)| m.starts_with("media-"))
        .flat_map(|(_, b)| b)
        .collect();
    assert_eq!(pieces.len(), 5, "the hash list and four chunks");
    assert!(pieces.iter().all(|p| !p.contains("beach")));
}

#[test]
fn a_file_a_friend_sends_reaches_both_the_phone_and_the_linked_laptop() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _storage, mut relay) = chatting_pair(&clock);
    let ann_uid = ann.core.own_uid().unwrap().clone();
    let ben_uid = ben.core.own_uid().unwrap().clone();
    let mut laptop = link_laptop(&mut ann, &mut relay, &clock);
    // Ben hears of the laptop; from then on he reaches each of Ann's devices by its own address.
    for _ in 0..4 {
        ben.online(&mut relay);
        ann.online(&mut relay);
        laptop.online(&mut relay);
    }
    let phone_addr =
        UserId::new(format!("{ann_uid}.{}", ann.core.this_device_id().unwrap())).unwrap();
    // A file goes over a live link: Ben and the phone are linked, the laptop is not (it is off, or elsewhere).
    ann.transport.set_connected(&ben_uid, true);
    ben.transport.set_connected(&phone_addr, true);
    ann.core
        .link_up(&ben_uid, ConnectionPath::DirectLan)
        .unwrap();
    ben.core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(&mut ann, &phone_addr, &mut ben, &ben_uid);
    let bytes: Vec<u8> = (0..(2 * 32 * 1024 + 5))
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    let id = ben
        .core
        .send_file(
            &ann_uid,
            "screenshot.jpg",
            "image/jpeg",
            bytes.clone(),
            None,
        )
        .unwrap();
    for _ in 0..10 {
        ben.core.tick();
        ann.core.tick();
        pump_link(&mut ann, &phone_addr, &mut ben, &ben_uid);
        ben.online(&mut relay);
        ann.online(&mut relay);
        laptop.online(&mut relay);
    }
    let on_phone = ann.core.file(&id).unwrap();
    assert!(
        on_phone.is_some(),
        "the phone that was sent the file has it"
    );
    assert_eq!(on_phone.map(|f| f.bytes), Some(bytes.clone()));
    for _ in 0..6 {
        ann.online(&mut relay);
        laptop.online(&mut relay);
    }
    let on_laptop = laptop.core.file(&id).unwrap();
    assert!(on_laptop.is_some(), "the linked laptop has the file too");
    assert_eq!(on_laptop.map(|f| f.bytes), Some(bytes));
}

/// Ben and Ann's phone linked over a live link (a file goes over a link, not through the relay).
fn link_friend_to_phone(
    ann: &mut Device,
    ben: &mut Device,
    by_device: bool,
) -> (UserId, UserId, UserId) {
    use privcord_domain::state::ConnectionPath;
    let ann_uid = ann.core.own_uid().unwrap().clone();
    let ben_uid = ben.core.own_uid().unwrap().clone();
    // A friend reaches each device of a many-device account by its own address, and a one-device account by its id.
    let phone_addr = if by_device {
        UserId::new(format!("{ann_uid}.{}", ann.core.this_device_id().unwrap())).unwrap()
    } else {
        ann_uid.clone()
    };
    ann.transport.set_connected(&ben_uid, true);
    ben.transport.set_connected(&phone_addr, true);
    ann.core
        .link_up(&ben_uid, ConnectionPath::DirectLan)
        .unwrap();
    ben.core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(ann, &phone_addr, ben, &ben_uid);
    (ann_uid, ben_uid, phone_addr)
}

fn send_file_over_link(
    ann: &mut Device,
    ben: &mut Device,
    phone_addr: &UserId,
    ben_uid: &UserId,
    ann_uid: &UserId,
    name: &str,
    bytes: &[u8],
) -> privcord_domain::MessageId {
    let id = ben
        .core
        .send_file(ann_uid, name, "image/jpeg", bytes.to_vec(), None)
        .unwrap();
    for _ in 0..20 {
        ben.core.tick();
        ann.core.tick();
        pump_link(ann, phone_addr, ben, ben_uid);
    }
    id
}

#[test]
fn every_device_of_the_account_ends_up_with_every_file() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _storage, mut relay) = chatting_pair(&clock);
    let mut laptop = link_laptop(&mut ann, &mut relay, &clock);
    let mut tablet = link_device(&mut ann, &mut relay, &clock, "tablet");
    for _ in 0..4 {
        ben.online(&mut relay);
        ann.online(&mut relay);
        laptop.online(&mut relay);
        tablet.online(&mut relay);
    }
    let (ann_uid, ben_uid, phone_addr) = link_friend_to_phone(&mut ann, &mut ben, true);
    let bytes: Vec<u8> = (0..70_000).map(|i| (i * 13 % 251) as u8).collect();
    let id = send_file_over_link(
        &mut ann,
        &mut ben,
        &phone_addr,
        &ben_uid,
        &ann_uid,
        "a.jpg",
        &bytes,
    );
    for _ in 0..12 {
        ann.online(&mut relay);
        laptop.online(&mut relay);
        tablet.online(&mut relay);
    }
    for (name, d) in [("phone", &ann), ("laptop", &laptop), ("tablet", &tablet)] {
        let f = d.core.file(&id).unwrap();
        assert_eq!(
            f.map(|f| f.bytes),
            Some(bytes.clone()),
            "the {name} has the file"
        );
    }
}

#[test]
fn a_device_linked_after_a_file_arrived_still_gets_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _storage, mut relay) = chatting_pair(&clock);
    let (ann_uid, ben_uid, phone_addr) = link_friend_to_phone(&mut ann, &mut ben, false);
    let bytes: Vec<u8> = (0..70_000).map(|i| (i * 17 % 251) as u8).collect();
    // The file arrives while the phone is the only device.
    let id = send_file_over_link(
        &mut ann,
        &mut ben,
        &phone_addr,
        &ben_uid,
        &ann_uid,
        "old.jpg",
        &bytes,
    );
    assert!(ann.core.file(&id).unwrap().is_some());
    // Later a laptop is linked. The file arrived while the phone was alone, so its message carries no file reference and
    // nothing was ever put on the relay: the laptop has to ask for it.
    let mut laptop = link_laptop(&mut ann, &mut relay, &clock);
    for _ in 0..14 {
        ann.online(&mut relay);
        laptop.online(&mut relay);
    }
    let f = laptop.core.file(&id).unwrap();
    if f.is_none() {
        eprintln!("LAPTOP texts: {:?}", laptop.texts());
        eprintln!(
            "LAPTOP diag:\n{}",
            laptop
                .core
                .diag_export("x")
                .lines()
                .rev()
                .take(40)
                .collect::<Vec<_>>()
                .join("\n")
        );
        eprintln!(
            "PHONE diag:\n{}",
            ann.core
                .diag_export("x")
                .lines()
                .filter(|l| l.contains("file"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    assert_eq!(
        f.map(|f| f.bytes),
        Some(bytes),
        "the laptop has the older file"
    );
}

#[test]
fn a_device_that_was_off_until_the_relay_forgot_the_pieces_still_gets_the_file() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _storage, mut relay) = chatting_pair(&clock);
    let mut laptop = link_laptop(&mut ann, &mut relay, &clock);
    for _ in 0..4 {
        ben.online(&mut relay);
        ann.online(&mut relay);
        laptop.online(&mut relay);
    }
    let (ann_uid, ben_uid, phone_addr) = link_friend_to_phone(&mut ann, &mut ben, true);
    let bytes: Vec<u8> = (0..70_000).map(|i| (i * 19 % 251) as u8).collect();
    let id = send_file_over_link(
        &mut ann,
        &mut ben,
        &phone_addr,
        &ben_uid,
        &ann_uid,
        "away.jpg",
        &bytes,
    );
    // The phone puts the pieces up; the laptop is off and never sees them.
    for _ in 0..4 {
        ann.online(&mut relay);
    }
    assert!(
        relay.boxes.keys().any(|m| m.starts_with("media-")),
        "the pieces went up"
    );
    // A week passes: the relay forgets them.
    relay.boxes.retain(|m, _| !m.starts_with("media-"));
    for _ in 0..3 {
        laptop.online(&mut relay);
        ann.online(&mut relay);
    }
    assert!(
        laptop.core.file(&id).unwrap().is_none(),
        "nothing to fetch yet"
    );
    // The laptop waits a little for the file to arrive by itself, then asks the others to send it again.
    clock.advance(10 * 60 * 1000);
    for _ in 0..12 {
        laptop.online(&mut relay);
        ann.online(&mut relay);
    }
    let f = laptop.core.file(&id).unwrap();
    assert_eq!(
        f.map(|f| f.bytes),
        Some(bytes),
        "the laptop has the file after asking again"
    );
}

#[test]
fn two_devices_of_one_account_sync_directly_without_any_relay() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let (phone_storage, phone_secure) = (MemoryStorage::new(), MemorySecureStore::new());
    let mut phone = Device::on("phone", &clock, phone_storage.clone(), phone_secure.clone());
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();

    // The laptop is offline while the phone records a history snapshot.
    phone
        .core
        .send_message(&fran, "written offline", None)
        .unwrap();
    // Direct sync frames must fit after padding and encryption, including when there is a backlog.
    let history: Vec<_> = (0..40)
        .map(|i| format!("{i}: {}", "a".repeat(3900)))
        .collect();
    for text in &history {
        phone.core.send_message(&fran, text, None).unwrap();
    }
    let bytes: Vec<u8> = (0..(2 * 32 * 1024 + 9)).map(|i| (i % 241) as u8).collect();
    let id = phone
        .core
        .send_file(&fran, "notes.pdf", "application/pdf", bytes.clone(), None)
        .unwrap();

    phone.core.tick();
    assert!(phone.core.make_snapshot());
    let snapshot_id = serde_json::from_str::<serde_json::Value>(&phone.core.test_sync_state_dump())
        .unwrap()["snapshots"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let short: String = snapshot_id.chars().take(32).collect();
    let snapshot = phone_storage
        .kv(&format!("sync.snap.{short}"))
        .unwrap()
        .unwrap();
    // Restore from the cut to model a pruned log. The laptop remains behind that cut.
    phone_storage
        .apply(&[StorageOp::SetKv {
            key: "sync.base".into(),
            value: snapshot,
        }])
        .unwrap();
    let fingerprint = phone.core.sync_fingerprint();
    drop(phone);
    let mut phone = Device::on("phone-restarted", &clock, phone_storage, phone_secure);
    assert_eq!(phone.core.sync_fingerprint(), fingerprint);

    // The internet is gone. The two find each other nearby and link with their own device keys.
    phone.transport.set_signaling(false);
    laptop.transport.set_signaling(false);
    phone.transport.set_connected(&laptop_addr, true);
    laptop.transport.set_connected(&phone_addr, true);
    phone
        .core
        .link_up(&laptop_addr, ConnectionPath::DirectLan)
        .unwrap();
    laptop
        .core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);

    // The phone's history and snapshot arrive over the link alone.
    for _ in 0..8 {
        phone.core.tick();
        laptop.core.tick();
        pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    }
    assert!(laptop.texts().contains(&"written offline".to_owned()));
    let texts = laptop.texts();
    assert!(history.iter().all(|message| texts.contains(message)));
    let got = laptop
        .core
        .file(&id)
        .unwrap()
        .expect("the file came over the link");
    assert_eq!(got.bytes, bytes);
    assert!(
        relay.boxes.keys().all(|m| !m.starts_with("media-")),
        "nothing went through a relay"
    );

    // And back: a delete on the laptop reaches the phone over the link.
    let mid = laptop.message_id("written offline");
    laptop.core.delete_message(&mid, false).unwrap();
    for _ in 0..3 {
        laptop.core.tick();
        phone.core.tick();
        pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    }
    assert!(!phone.texts().contains(&"written offline".to_owned()));
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );
}

#[test]
fn devices_of_one_account_find_each_other_on_the_local_network_and_nobody_else_can() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    // Alone, there is nothing to find: no beacon at all.
    assert!(phone.core.lan_beacon(5000).is_none());
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let pat = phone.core.own_uid().unwrap().clone();

    let from_phone = phone.core.lan_beacon(5000).unwrap();
    let from_laptop = laptop.core.lan_beacon(6000).unwrap();
    assert_ne!(
        from_phone,
        phone.core.lan_beacon(5000).unwrap(),
        "each beacon looks new"
    );
    let seen_by_laptop = laptop.core.lan_beacon_seen(&from_phone).unwrap();
    let seen_by_phone = phone.core.lan_beacon_seen(&from_laptop).unwrap();
    assert_eq!(seen_by_laptop.port, 5000);
    assert_eq!(seen_by_phone.port, 6000);
    assert_eq!(
        seen_by_laptop.address.as_str(),
        format!("{pat}.{}", phone.core.this_device_id().unwrap())
    );
    assert_ne!(
        seen_by_laptop.initiator, seen_by_phone.initiator,
        "exactly one opens the connection"
    );
    // Its own beacon means nothing to a device.
    assert!(phone.core.lan_beacon_seen(&from_phone).is_none());

    // Someone else on the network, with an account of their own, reads nothing.
    let mut other = Device::new("stranger", &clock);
    other.core.create_identity().unwrap();
    assert!(other.core.lan_beacon_seen(&from_phone).is_none());
    // A few minutes of clock difference still finds the device (the handshake authenticates), but a beacon
    // recorded and played back hours later is ignored.
    clock.advance(10 * 60 * 1000);
    assert!(laptop.core.lan_beacon_seen(&from_phone).is_some());
    clock.advance(2 * 60 * 60 * 1000);
    assert!(laptop.core.lan_beacon_seen(&from_phone).is_none());
}

#[test]
fn a_snapshot_lets_every_device_prune_and_a_device_linked_later_gets_the_whole_history() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let (storage, secure) = (MemoryStorage::new(), MemorySecureStore::new());
    let mut phone = Device::on("phone", &clock, storage.clone(), secure.clone());
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_sync_media(false).unwrap();
    for i in 0..6 {
        phone
            .core
            .send_message(&fran, &format!("old {i}"), None)
            .unwrap();
    }
    let first = phone.message_id("old 0");
    phone.core.react(&first, "👍").unwrap();
    phone
        .core
        .delete_message(&phone.message_id("old 5"), false)
        .unwrap();
    phone.online(&mut relay); // writes what was stored into the log
    let before = phone.core.sync_log_len();
    assert!(before > 5, "{before}");

    // The deletion asks for a snapshot by itself; both devices fetch or hold it and say so; then both prune, and the
    // deleted message's text goes with the entries it was in.
    for _ in 0..8 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        phone.core.sync_log_len() < before,
        "{} of {before}",
        phone.core.sync_log_len()
    );
    assert!(laptop.core.sync_log_len() < before);
    assert_eq!(
        phone.core.sync_fingerprint(),
        laptop.core.sync_fingerprint()
    );
    // The deleted message's text is gone from the merged state on both devices; the others' text is still there.
    for d in [&phone, &laptop] {
        let dump = d.core.test_sync_state_dump();
        assert!(!dump.contains("old 5"), "deleted text left in the state");
        assert!(
            dump.contains("old 4"),
            "a message that was not deleted is kept"
        );
    }

    // The phone starts again from storage: from its snapshot, with nothing lost.
    let fp = phone.core.sync_fingerprint();
    let texts = phone.texts();
    drop(phone);
    let mut phone = Device::on("phone2", &clock, storage, secure);
    assert_eq!(phone.core.sync_fingerprint(), fp);
    assert_eq!(phone.texts(), texts);

    // A tablet linked now gets the old history from the snapshot, and what came after from the log.
    phone
        .core
        .send_message(&fran, "after the snapshot", None)
        .unwrap();
    let mut tablet = link_device(&mut phone, &mut relay, &clock, "tablet");
    for _ in 0..5 {
        phone.online(&mut relay);
        tablet.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        tablet.texts().contains(&"old 1".to_owned()),
        "{:?}",
        tablet.texts()
    );
    assert!(tablet.texts().contains(&"after the snapshot".to_owned()));
    assert!(
        !tablet.texts().contains(&"old 5".to_owned()),
        "deleted stays deleted"
    );
    let reactions = tablet.core.snapshot().reactions;
    assert!(reactions
        .iter()
        .any(|(id, r)| id == &first && r.iter().any(|(_, e)| e == "👍")));
    assert_eq!(
        tablet.core.sync_fingerprint(),
        phone.core.sync_fingerprint()
    );
}

#[test]
fn a_gap_left_by_a_device_that_is_gone_is_closed_by_the_account_and_what_came_after_shows() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // What the laptop posts next never reaches anyone (lost on the way).
    let sizes: HashMap<String, usize> = relay
        .boxes
        .iter()
        .map(|(m, b)| (m.clone(), b.len()))
        .collect();
    laptop
        .core
        .send_message(&fran, "never arrives", None)
        .unwrap();
    laptop.online(&mut relay);
    for (m, b) in relay.boxes.iter_mut() {
        if m.starts_with("self-") {
            b.truncate(sizes.get(m).copied().unwrap_or(0));
        }
    }
    // Then one more, and the laptop is gone for good.
    laptop
        .core
        .send_message(&fran, "after the gap", None)
        .unwrap();
    laptop.online(&mut relay);
    drop(laptop);
    phone.online(&mut relay);
    assert!(
        !phone.texts().contains(&"after the gap".to_owned()),
        "it waits for the gap"
    );
    assert_eq!(phone.core.snapshot().sync_lost, 0);

    // A week and more later, the phone (it holds the account key) gives the gap up, and goes on.
    clock.advance(9 * 24 * 3600 * 1000);
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert!(
        phone.texts().contains(&"after the gap".to_owned()),
        "{:?}",
        phone.texts()
    );
    assert!(!phone.texts().contains(&"never arrives".to_owned()));
    assert!(phone.core.snapshot().sync_lost >= 1);
}

/// The mailboxes `d` posted to since `before` (counts per mailbox on the relay).
fn posted_since(relay: &Relay, before: &HashMap<String, usize>) -> BTreeSet<String> {
    relay
        .boxes
        .iter()
        .filter(|(m, v)| v.len() > before.get(*m).copied().unwrap_or(0))
        .map(|(m, _)| m.clone())
        .collect()
}

fn counts(relay: &Relay) -> HashMap<String, usize> {
    relay
        .boxes
        .iter()
        .map(|(m, v)| (m.clone(), v.len()))
        .collect()
}

#[test]
fn a_removal_waits_a_day_can_be_taken_back_and_then_locks_the_device_out() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    phone.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let mut tablet = link_device(&mut phone, &mut relay, &clock, "tablet");
    for d in [&mut laptop, &mut tablet] {
        d.core.set_store_forward(true).unwrap();
    }
    for _ in 0..3 {
        laptop.online(&mut relay);
        tablet.online(&mut relay);
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    let tablet_id = tablet.core.this_device_id().unwrap().to_owned();
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    let tablet_addr = UserId::new(format!("{pat}.{tablet_id}")).unwrap();

    // Not this device, and not one that is not on the list.
    assert_eq!(
        laptop.core.request_device_removal(&laptop_id),
        Err(privcord_engine::ErrorCode::UnknownDevice)
    );
    assert_eq!(
        laptop.core.request_device_removal("nope"),
        Err(privcord_engine::ErrorCode::UnknownDevice)
    );

    // The laptop asks; every device shows it, and the phone takes it back.
    laptop.core.request_device_removal(&tablet_id).unwrap();
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
        tablet.online(&mut relay);
    }
    let shown = |d: &Device| {
        d.core
            .snapshot()
            .devices
            .into_iter()
            .find(|v| v.id == tablet_id)
            .and_then(|v| v.removal_at)
    };
    assert!(shown(&phone).is_some() && shown(&tablet).is_some());
    phone.core.cancel_device_removal(&tablet_id).unwrap();
    for _ in 0..2 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(shown(&laptop).is_none());
    clock.advance(DAY + 1);
    phone.online(&mut relay);
    assert!(phone
        .core
        .device_list()
        .unwrap()
        .get(&tablet_id)
        .unwrap()
        .active());

    // Asked again: nothing happens before a day has passed, then the phone carries it out.
    laptop.core.request_device_removal(&tablet_id).unwrap();
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let tablet_boxes = tablet.subscribed.clone();
    clock.advance(DAY - 60_000);
    phone.online(&mut relay);
    assert!(phone
        .core
        .device_list()
        .unwrap()
        .get(&tablet_id)
        .unwrap()
        .active());
    clock.advance(120_000);
    phone.online(&mut relay);
    let list = phone.core.device_list().unwrap().clone();
    assert!(!list.get(&tablet_id).unwrap().active());

    // The laptop gets the new list and key; what it writes from now on goes where the tablet never listened.
    laptop.online(&mut relay);
    laptop.online(&mut relay);
    assert_eq!(laptop.core.device_list(), Some(&list));
    let before = counts(&relay);
    laptop
        .core
        .send_message(&fran_uid, "after the tablet went", None)
        .unwrap();
    laptop.online(&mut relay);
    let posted = posted_since(&relay, &before);
    assert!(!posted.is_empty());
    assert!(
        posted.is_disjoint(&tablet_boxes),
        "nothing goes where the tablet listens"
    );
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert!(phone.texts().contains(&"after the tablet went".to_owned()));

    // Fran hears of the removal: the tablet's keys are gone, and she no longer writes to it.
    fran.online(&mut relay);
    fran.online(&mut relay);
    let hers = fran.core.contact_device_list(&pat).unwrap();
    assert!(!hers.get(&tablet_id).unwrap().active());
    assert!(fran.texts().contains(&"after the tablet went".to_owned()));
    let before = counts(&relay);
    fran.core
        .send_message(&pat, "to Pat's devices", None)
        .unwrap();
    fran.online(&mut relay);
    let tablet_inbox = privcord_crypto::seal::mailbox_for(tablet_addr.as_str());
    assert!(!posted_since(&relay, &before).contains(&tablet_inbox));
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(phone.texts().contains(&"to Pat's devices".to_owned()));
    assert!(laptop.texts().contains(&"to Pat's devices".to_owned()));

    // The tablet, back online, gets the signed wipe and erases itself.
    tablet.online(&mut relay);
    assert!(tablet.core.own_uid().is_none(), "the tablet erased itself");
    assert!(tablet.texts().is_empty());
}

#[test]
fn the_phrase_removes_a_device_at_once_and_a_request_cannot_remove_the_account_key() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let mut tablet = link_device(&mut phone, &mut relay, &clock, "tablet");
    for _ in 0..3 {
        laptop.online(&mut relay);
        tablet.online(&mut relay);
        phone.online(&mut relay);
    }
    let phone_id = phone.core.this_device_id().unwrap().to_owned();
    let tablet_id = tablet.core.this_device_id().unwrap().to_owned();

    // A request to remove the phone (it holds the account key) waits for the phrase: the phone never carries it out.
    tablet.core.request_device_removal(&phone_id).unwrap();
    tablet.online(&mut relay);
    clock.advance(DAY * 2);
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert!(phone
        .core
        .device_list()
        .unwrap()
        .get(&phone_id)
        .unwrap()
        .active());
    assert!(phone.core.own_uid().is_some());

    // A wrong phrase removes nothing; the right one, on the laptop, removes the tablet at once.
    assert_eq!(
        laptop
            .core
            .remove_device_now(&tablet_id, "not the phrase at all", ""),
        Err(privcord_engine::ErrorCode::InvalidPhrase)
    );
    laptop
        .core
        .remove_device_now(&tablet_id, &phrase, "")
        .unwrap();
    assert!(!laptop
        .core
        .device_list()
        .unwrap()
        .get(&tablet_id)
        .unwrap()
        .active());
    assert!(
        !laptop.core.holds_account_key(),
        "the account key is not kept"
    );
    laptop.online(&mut relay);
    phone.online(&mut relay);
    phone.online(&mut relay);
    assert!(!phone
        .core
        .device_list()
        .unwrap()
        .get(&tablet_id)
        .unwrap()
        .active());
    // The phone took the laptop's new key: they still sync.
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone.online(&mut relay);
    laptop.online(&mut relay);
    laptop.online(&mut relay);
    assert!(laptop
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|c| c.uid == fran));
    tablet.online(&mut relay);
    assert!(tablet.core.own_uid().is_none());
}

#[test]
fn a_device_not_heard_from_for_ninety_days_is_shown_as_stale() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    let view = |p: &Device| {
        p.core
            .snapshot()
            .devices
            .into_iter()
            .find(|v| v.id == laptop_id)
            .unwrap()
    };
    assert!(!view(&phone).stale);
    clock.advance(91 * 24 * 60 * 60 * 1000);
    phone.online(&mut relay);
    assert!(view(&phone).stale);
    assert!(
        !phone
            .core
            .snapshot()
            .devices
            .into_iter()
            .find(|v| v.this_device)
            .unwrap()
            .stale
    );
}

#[test]
fn a_scheduled_message_waits_goes_out_at_its_time_and_can_be_taken_back() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut pat = Device::new("pat", &clock);
    pat.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let pat_uid = pat.core.own_uid().unwrap().clone();
    pat.core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &pat.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    pat.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    let now = 1_700_000_000_000;
    let hour = 3_600_000;

    // Bad input is refused up front.
    assert!(pat
        .core
        .schedule_message(fran_uid.as_str(), false, "  ", now + hour)
        .is_err());
    assert!(pat
        .core
        .schedule_message("nobody", false, "hi", now + hour)
        .is_err());
    assert!(pat
        .core
        .schedule_message("nobody", true, "hi", now + hour)
        .is_err());

    pat.core
        .schedule_message(fran_uid.as_str(), false, "later", now + hour)
        .unwrap();
    let dropped = pat
        .core
        .schedule_message(fran_uid.as_str(), false, "never", now + 2 * hour)
        .unwrap();
    assert_eq!(pat.core.snapshot().scheduled.len(), 2);
    pat.core.cancel_scheduled(&dropped).unwrap();
    for _ in 0..2 {
        pat.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(
        !fran.texts().contains(&"later".to_owned()),
        "not before its time"
    );

    clock.advance(hour + 1);
    for _ in 0..3 {
        pat.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(fran.texts().contains(&"later".to_owned()));
    assert!(!fran.texts().contains(&"never".to_owned()));
    assert!(pat.core.snapshot().scheduled.is_empty());
    assert_eq!(
        fran.core
            .snapshot()
            .messages
            .into_iter()
            .flat_map(|(_, v)| v)
            .find(|m| m.text == "later")
            .unwrap()
            .sender_id,
        pat_uid
    );
}

#[test]
fn pins_archive_mutes_and_quiet_hours_follow_the_person_to_every_device() {
    let clock = FakeClock::at(1_700_000_000_000);
    let now = 1_700_000_000_000_i64;
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // Made on the laptop, seen on the phone.
    laptop.core.toggle_pin("chat-a").unwrap();
    laptop.core.toggle_pin("chat-b").unwrap();
    laptop.core.set_archived("chat-c", true).unwrap();
    laptop
        .core
        .set_mute_until("chat-d", now + 3_600_000)
        .unwrap();
    laptop.core.set_quiet_hours(true, 22 * 60, 7 * 60).unwrap();
    laptop.core.set_secure_screen(true).unwrap();
    laptop.core.set_silent("chat-e", true).unwrap();
    for _ in 0..3 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let p = phone.core.prefs();
    assert_eq!(p.pins, vec!["chat-a", "chat-b"]);
    assert_eq!(p.archived, vec!["chat-c"]);
    assert_eq!(p.mute_until.get("chat-d"), Some(&(now + 3_600_000)));
    assert!(p.quiet.enabled && p.quiet.from == 22 * 60 && p.quiet.to == 7 * 60);
    assert!(p.secure_screen, "the screen-privacy choice follows too");
    assert_eq!(p.silent_chats, vec!["chat-e"], "silent chats follow too");
    // 1_700_000_000_000 ms is 22:13 UTC, inside the 22:00 to 07:00 window; a zone 10 hours behind makes it midday.
    assert!(!phone.core.should_notify("chat-x"), "quiet hours");
    phone.core.set_utc_offset(-613);
    assert!(phone.core.should_notify("chat-x"), "midday there");
    assert!(
        !phone.core.should_notify("chat-d"),
        "muted for an hour, whatever the time"
    );
    // The mute runs out by itself.
    clock.advance(2 * 3_600_000);
    assert!(phone.core.should_notify("chat-d"));
    assert!(phone.core.prefs().mute_until.is_empty());

    // Made on the phone afterwards (the later write wins), seen on the laptop.
    clock.advance(1000);
    phone.core.toggle_pin("chat-a").unwrap();
    phone.core.set_archived("chat-c", false).unwrap();
    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let l = laptop.core.prefs();
    assert_eq!(l.pins, vec!["chat-b"]);
    assert!(l.archived.is_empty());

    // A device linked later gets them too.
    let mut tablet = link_device(&mut phone, &mut relay, &clock, "tablet");
    for _ in 0..4 {
        tablet.online(&mut relay);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_eq!(tablet.core.prefs().pins, vec!["chat-b"]);
    assert_eq!(tablet.core.prefs().silent_chats, vec!["chat-e"]);
    assert!(tablet.core.prefs().quiet.enabled);
}

#[test]
fn preferences_survive_a_restart_and_a_fourth_pin_drops_the_oldest() {
    let clock = FakeClock::at(1_700_000_000_000);
    let storage = MemoryStorage::new();
    let secure = MemorySecureStore::new();
    let mut d = Device::on("solo", &clock, storage.clone(), secure.clone());
    d.core.create_identity().unwrap();
    for id in ["a", "b", "c", "d"] {
        d.core.toggle_pin(id).unwrap();
    }
    d.core.set_quiet_hours(true, 60, 120).unwrap();
    assert_eq!(d.core.prefs().pins, vec!["b", "c", "d"]);
    drop(d);
    let again = Device::on("solo", &clock, storage, secure);
    assert_eq!(again.core.prefs().pins, vec!["b", "c", "d"]);
    assert_eq!(again.core.prefs().quiet.from, 60);
}

// ---------------------------------------------------------------------------------------------------------------
// Unlinking scenarios (docs/BUG_CLASSES.md): the cases around a removal that a real set of devices hits.
// ---------------------------------------------------------------------------------------------------------------

/// Three devices of one account (phone holds the key) and one friend who has them as a contact and the other way round.
struct Household {
    clock: Arc<FakeClock>,
    relay: Relay,
    phone: Device,
    laptop: Device,
    tablet: Device,
    fran: Device,
    phrase: String,
    pat: UserId,
    fran_uid: UserId,
    tablet_id: String,
}

fn household() -> Household {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    phone.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let mut tablet = link_device(&mut phone, &mut relay, &clock, "tablet");
    for d in [&mut laptop, &mut tablet] {
        d.core.set_store_forward(true).unwrap();
    }
    for _ in 0..3 {
        laptop.online(&mut relay);
        tablet.online(&mut relay);
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    let tablet_id = tablet.core.this_device_id().unwrap().to_owned();
    Household {
        clock,
        relay,
        phone,
        laptop,
        tablet,
        fran,
        phrase: phrase.to_string(),
        pat,
        fran_uid,
        tablet_id,
    }
}

impl Household {
    fn is_active(&self, d: &Device, id: &str) -> bool {
        d.core
            .device_list()
            .and_then(|l| l.get(id))
            .is_some_and(privcord_crypto::devices::DeviceEntry::active)
    }
}

#[test]
fn a_removal_that_falls_due_while_the_key_holder_is_away_happens_a_day_after_it_returns() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let mut h = household();
    h.laptop.core.request_device_removal(&h.tablet_id).unwrap();
    for _ in 0..2 {
        h.laptop.online(&mut h.relay);
        h.tablet.online(&mut h.relay);
    }
    // Three days pass with the phone (the only install that can carry it out) switched off.
    h.clock.advance(3 * DAY);
    for _ in 0..3 {
        h.laptop.online(&mut h.relay);
        h.tablet.online(&mut h.relay);
    }
    assert!(h.is_active(&h.laptop, &h.tablet_id), "nothing happened yet");
    let shown = h
        .laptop
        .core
        .snapshot()
        .devices
        .into_iter()
        .find(|v| v.id == h.tablet_id)
        .and_then(|v| v.removal_at);
    assert!(shown.is_some(), "the screens still show it as pending");
    // The phone comes back. It cannot tell an overdue request from one written by a device whose clock runs behind, so
    // the day counts from when it first sees the request: nothing at once, the removal a day later.
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
    }
    assert!(h.is_active(&h.phone, &h.tablet_id), "not forced early");
    h.clock.advance(DAY);
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
    }
    assert!(!h.is_active(&h.phone, &h.tablet_id));
    for _ in 0..3 {
        h.laptop.online(&mut h.relay);
    }
    assert!(!h.is_active(&h.laptop, &h.tablet_id));
    h.tablet.online(&mut h.relay);
    assert!(
        h.tablet.core.own_uid().is_none(),
        "the tablet erased itself"
    );
}

#[test]
fn a_device_that_was_away_for_a_removal_catches_up_and_still_syncs() {
    let mut h = household();
    let (phrase, tablet_id) = (h.phrase.clone(), h.tablet_id.clone());
    // The laptop is off while the phone removes the tablet (the sync key changes) and then makes a change.
    h.phone
        .core
        .remove_device_now(&tablet_id, &phrase, "")
        .unwrap();
    for _ in 0..2 {
        h.phone.online(&mut h.relay);
    }
    let (card, new_friend) = friend(&h.clock);
    h.phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    h.phone.online(&mut h.relay);
    // The laptop returns: it gets the new list and key, and the change written under the new key.
    for _ in 0..4 {
        h.laptop.online(&mut h.relay);
        h.phone.online(&mut h.relay);
    }
    assert!(!h.is_active(&h.laptop, &tablet_id));
    assert!(
        h.laptop
            .core
            .snapshot()
            .contacts
            .iter()
            .any(|c| c.uid == new_friend),
        "the laptop missed the removal's new sync key and cannot read what the phone writes now"
    );
}

#[test]
fn a_remaining_device_catches_up_after_each_of_two_removals() {
    let mut h = household();
    let spare = link_device(&mut h.phone, &mut h.relay, &h.clock, "spare");
    let spare_id = spare.core.this_device_id().unwrap().to_owned();
    for target in [h.tablet_id.clone(), spare_id] {
        h.phone
            .core
            .remove_device_now(&target, &h.phrase, "")
            .unwrap();
        let mut friend = Device::new(&target, &h.clock);
        friend.core.create_identity().unwrap();
        let card = friend.core.own_card(None).unwrap();
        let contact = friend.core.own_uid().unwrap();
        h.phone
            .core
            .add_contact(&card, ContactTrust::Verified)
            .unwrap();
        h.phone.online(&mut h.relay);
        for _ in 0..4 {
            h.laptop.online(&mut h.relay);
            h.phone.online(&mut h.relay);
        }
        assert!(!h.is_active(&h.laptop, &target));
        assert!(h
            .laptop
            .core
            .snapshot()
            .contacts
            .iter()
            .any(|c| &c.uid == contact));
        h.clock.advance(21_000);
    }
}

#[test]
fn a_removed_device_can_be_replaced_by_linking_a_fresh_one() {
    let mut h = household();
    let (phrase, tablet_id) = (h.phrase.clone(), h.tablet_id.clone());
    h.phone
        .core
        .remove_device_now(&tablet_id, &phrase, "")
        .unwrap();
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
        h.tablet.online(&mut h.relay);
    }
    assert!(h.tablet.core.own_uid().is_none());
    // The same hardware, set up again from nothing, joins like any new device.
    let mut again = link_device(&mut h.phone, &mut h.relay, &h.clock, "tablet-again");
    for _ in 0..3 {
        again.online(&mut h.relay);
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    let new_id = again.core.this_device_id().unwrap().to_owned();
    assert_ne!(new_id, tablet_id);
    assert!(h.is_active(&h.phone, &new_id));
    assert!(!h.is_active(&h.phone, &tablet_id));
    assert!(again.core.own_uid().is_some());
    assert_eq!(again.core.own_uid(), h.phone.core.own_uid());
}

#[test]
fn keep_it_takes_back_every_request_to_remove_a_device() {
    const DAY: i64 = 24 * 60 * 60 * 1000;
    let mut h = household();
    // Two devices ask before either hears of the other's request.
    h.laptop.core.request_device_removal(&h.tablet_id).unwrap();
    h.clock.advance(60_000);
    h.phone.core.request_device_removal(&h.tablet_id).unwrap();
    for _ in 0..3 {
        h.laptop.online(&mut h.relay);
        h.phone.online(&mut h.relay);
    }
    h.phone.core.cancel_device_removal(&h.tablet_id).unwrap();
    assert!(
        h.phone.core.pending_removals().is_empty(),
        "Keep it left the second request standing"
    );
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    h.clock.advance(2 * DAY);
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    assert!(h.is_active(&h.phone, &h.tablet_id));
    assert!(h.laptop.core.pending_removals().is_empty());
}

#[test]
fn repeated_and_stray_removal_calls_are_harmless() {
    let mut h = household();
    let (phrase, tablet_id) = (h.phrase.clone(), h.tablet_id.clone());
    h.laptop.core.request_device_removal(&tablet_id).unwrap();
    h.laptop.core.request_device_removal(&tablet_id).unwrap();
    assert_eq!(
        h.laptop.core.pending_removals().len(),
        1,
        "asked twice, pending once"
    );
    // Taking back what was never asked, or for a device that is not there, changes nothing.
    h.laptop.core.cancel_device_removal("not-a-device").unwrap();
    h.laptop.core.cancel_device_removal(&tablet_id).unwrap();
    h.laptop.core.cancel_device_removal(&tablet_id).unwrap();
    assert!(h.laptop.core.pending_removals().is_empty());
    // Removing an unknown device, or one already removed, is an UnknownDevice, not a crash or a silent success.
    assert_eq!(
        h.phone.core.remove_device_now("not-a-device", &phrase, ""),
        Err(privcord_engine::ErrorCode::UnknownDevice)
    );
    h.phone
        .core
        .remove_device_now(&tablet_id, &phrase, "")
        .unwrap();
    assert_eq!(
        h.phone.core.remove_device_now(&tablet_id, &phrase, ""),
        Err(privcord_engine::ErrorCode::UnknownDevice)
    );
    assert_eq!(
        h.phone.core.request_device_removal(&tablet_id),
        Err(privcord_engine::ErrorCode::UnknownDevice)
    );
}

#[test]
fn a_removed_device_that_has_not_heard_yet_cannot_write_to_a_friend() {
    let mut h = household();
    let (phrase, tablet_id) = (h.phrase.clone(), h.tablet_id.clone());
    h.phone
        .core
        .remove_device_now(&tablet_id, &phrase, "")
        .unwrap();
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
        h.fran.online(&mut h.relay);
    }
    let hers = h.fran.core.contact_device_list(&h.pat).unwrap();
    assert!(
        !hers.get(&tablet_id).unwrap().active(),
        "Fran heard of the removal"
    );
    // The tablet, which has not been online since, still believes it belongs to the account and writes to Fran.
    let sent = h
        .tablet
        .core
        .send_message(&h.fran_uid, "from the removed tablet", None);
    assert!(sent.is_ok(), "the tablet should be able to try: {sent:?}");
    h.tablet.online(&mut h.relay);
    for _ in 0..3 {
        h.fran.online(&mut h.relay);
    }
    assert!(
        !h.fran.texts().contains(&"from the removed tablet".to_owned()),
        "Fran opened a message from a device her contact's list had removed (send result: {sent:?})"
    );
}

#[test]
fn removing_a_device_with_the_phrase_needs_the_passphrase_the_account_was_made_with() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    // An account restored from a phrase plus an optional passphrase (a different account from the phrase alone).
    let phrase = Device::new("donor", &clock).core.create_identity().unwrap();
    let mut phone = Device::new("phone", &clock);
    phone
        .core
        .recover_identity(&phrase, "correct horse battery")
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    phone.online(&mut relay);
    laptop.online(&mut relay);
    // The phrase alone is refused, which is right: but then the screens must ask for the passphrase too.
    assert_eq!(
        phone.core.remove_device_now(&laptop_id, &phrase, ""),
        Err(privcord_engine::ErrorCode::InvalidPhrase)
    );
    phone
        .core
        .remove_device_now(&laptop_id, &phrase, "correct horse battery")
        .unwrap();
}

// ---------------------------------------------------------------------------------------------------------------
// What a relay can see (METADATA_AUDIT.md, M1): no sender, no recipient, no signature in what is posted.
// ---------------------------------------------------------------------------------------------------------------

/// Every blob in the relay, decoded, with the text of what it shows (the blob's own JSON).
fn everything_the_relay_holds(
    relay: &Relay,
) -> Vec<(String, privcord_domain::blob::SealedBlob, String)> {
    relay
        .boxes
        .iter()
        .flat_map(|(m, v)| v.iter().map(move |b| (m.clone(), b)))
        .filter_map(|(m, b)| {
            let blob = privcord_domain::blob::SealedBlob::decode(b)?;
            let shown = String::from_utf8(privcord_domain::codec::decode(b)?).ok()?;
            Some((m, blob, shown))
        })
        .collect()
}

#[test]
fn messages_through_a_relay_name_neither_sender_nor_recipient_once_both_apps_support_it() {
    let mut h = household();
    let (pat, fran) = (h.pat.clone(), h.fran_uid.clone());
    // Fran and Pat's devices have exchanged keys (they were online together), so each knows the other opens envelopes.
    for _ in 0..3 {
        h.fran.online(&mut h.relay);
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    let before: usize = h.relay.boxes.values().map(Vec::len).sum();
    h.fran
        .core
        .send_message(&pat, "to Pat, via the relay", None)
        .unwrap();
    h.fran.online(&mut h.relay);
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    // It arrives.
    assert!(h
        .phone
        .texts()
        .contains(&"to Pat, via the relay".to_owned()));
    let posted = everything_the_relay_holds(&h.relay);
    assert!(posted.len() > before);
    // What a relay holds names nobody: not Fran, not Pat, not any device of theirs.
    let names: Vec<String> = vec![
        fran.to_string(),
        pat.to_string(),
        h.tablet_id.clone(),
        h.laptop.core.this_device_id().unwrap().to_owned(),
        h.phone.core.this_device_id().unwrap().to_owned(),
    ];
    let mut envelopes = 0;
    for (_, blob, shown) in &posted {
        if blob.v == 3 {
            envelopes += 1;
            assert!(blob.to.is_empty() && blob.from.is_empty() && blob.sig.is_empty());
        }
        for n in &names {
            if blob.v == 3 {
                assert!(!shown.contains(n.as_str()), "an envelope shows {n}");
            }
        }
    }
    assert!(
        envelopes > 0,
        "something went through the relay as an envelope"
    );
}

#[test]
fn a_friend_whose_app_does_not_open_envelopes_still_gets_the_plain_sealed_message() {
    // An older app: it never says it opens envelopes, so nothing is wrapped for it.
    let mut h = household();
    let fran_uid = h.fran_uid.clone();
    for _ in 0..3 {
        h.fran.online(&mut h.relay);
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    // Forget that Fran's app opens envelopes (as if her keys had come from an older build).
    h.phone.core.test_forget_anon_support(&fran_uid);
    let before = h
        .relay
        .boxes
        .get(&privcord_crypto::seal::mailbox_for(fran_uid.as_str()))
        .map_or(0, Vec::len);
    h.phone
        .core
        .send_message(&fran_uid, "to an older app", None)
        .unwrap();
    h.phone.online(&mut h.relay);
    let fran_box = privcord_crypto::seal::mailbox_for(fran_uid.as_str());
    let new: Vec<_> = h
        .relay
        .boxes
        .get(&fran_box)
        .map(|v| v[before..].to_vec())
        .unwrap_or_default();
    // Whatever was posted for her is the old, plain shape (nothing is wrapped for an app that cannot open it).
    for raw in &new {
        let blob = privcord_domain::blob::SealedBlob::decode(raw).unwrap();
        assert_ne!(blob.v, 3, "wrapped for an app that cannot open it");
    }
    for _ in 0..3 {
        h.fran.online(&mut h.relay);
    }
    assert!(h.fran.texts().contains(&"to an older app".to_owned()));
}

#[test]
fn messages_go_to_a_private_inbox_that_cannot_be_worked_out_from_the_public_id() {
    let mut h = household();
    let (pat, fran) = (h.pat.clone(), h.fran_uid.clone());
    // Keys (and with them each side's private inbox) are exchanged when the two are online together.
    for _ in 0..10 {
        h.fran.online(&mut h.relay);
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    // The mailboxes anyone who knows Pat's public ids can compute.
    let public_boxes: Vec<String> = [
        pat.to_string(),
        format!("{pat}.{}", h.laptop.core.this_device_id().unwrap()),
        format!("{pat}.{}", h.tablet_id),
        format!("{pat}.{}", h.phone.core.this_device_id().unwrap()),
    ]
    .iter()
    .map(|a| privcord_crypto::seal::mailbox_for(a))
    .collect();
    let before = counts(&h.relay);
    h.fran
        .core
        .send_message(&pat, "for Pat only", None)
        .unwrap();
    h.fran.online(&mut h.relay);
    // What Fran herself posted, before anyone else gets a turn (Pat's own devices also post, to each other).
    let posted = posted_since(&h.relay, &before);
    for _ in 0..3 {
        h.phone.online(&mut h.relay);
        h.laptop.online(&mut h.relay);
    }
    assert!(!posted.is_empty(), "the message went through the relay");
    for (i, m) in public_boxes.iter().enumerate() {
        assert!(
            !posted.contains(m),
            "posted to a mailbox anyone with Pat's id can watch (address #{i}: 0 account, 1 laptop, 2 tablet, 3 phone)"
        );
    }
    assert!(
        h.phone.texts().contains(&"for Pat only".to_owned()),
        "and it still arrived"
    );
    // The same the other way: what Pat's devices post for Fran never goes to the mailbox made from Fran's id.
    let fran_public = privcord_crypto::seal::mailbox_for(fran.as_str());
    let before = counts(&h.relay);
    h.phone
        .core
        .send_message(&fran, "for Fran only", None)
        .unwrap();
    h.phone.online(&mut h.relay);
    assert!(!posted_since(&h.relay, &before).contains(&fran_public));
    for _ in 0..3 {
        h.fran.online(&mut h.relay);
    }
    assert!(h.fran.texts().contains(&"for Fran only".to_owned()));
}

#[test]
fn a_device_that_only_reads_still_shows_as_seen_on_the_other() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    // The phone writes; the laptop only takes it in.
    for _ in 0..3 {
        // Each device says hello every ten minutes, whether or not it has written anything.
        clock.advance(11 * 60 * 1000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    let seen = phone
        .core
        .snapshot()
        .devices
        .into_iter()
        .find(|d| d.id == laptop_id)
        .expect("the laptop is on the list")
        .last_seen;
    assert!(
        seen.is_some(),
        "the phone says 'not synced yet' though the laptop has been in touch"
    );
}

#[test]
fn removing_a_contact_moves_the_private_inbox_and_nobody_is_left_behind() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut pat = Device::new("pat", &clock);
    pat.core.create_identity().unwrap();
    let pat_uid = pat.core.own_uid().unwrap().clone();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let mut gus = Device::new("gus", &clock);
    gus.core.create_identity().unwrap();
    let gus_uid = gus.core.own_uid().unwrap().clone();
    for friend in [&mut fran, &mut gus] {
        pat.core
            .add_contact(
                &friend.core.own_card(Some("F")).unwrap(),
                ContactTrust::Verified,
            )
            .unwrap();
        friend
            .core
            .add_contact(
                &pat.core.own_card(Some("Pat")).unwrap(),
                ContactTrust::Verified,
            )
            .unwrap();
        friend.core.set_store_forward(true).unwrap();
    }
    pat.core.set_store_forward(true).unwrap();
    for _ in 0..6 {
        pat.online(&mut relay);
        fran.online(&mut relay);
        gus.online(&mut relay);
    }
    let old_inbox = gus
        .core
        .test_inbox_of(&pat_uid)
        .expect("Gus was told Pat's private inbox");
    assert_eq!(fran.core.test_inbox_of(&pat_uid).as_ref(), Some(&old_inbox));

    // Pat removes Gus while Fran is offline.
    pat.core.remove_contact(&gus_uid).unwrap();
    for _ in 0..3 {
        pat.online(&mut relay);
    }
    // Fran has not heard of the new inbox: her message still gets through (the old one is still listened to).
    fran.core
        .send_message(&pat_uid, "while you moved", None)
        .unwrap();
    fran.online(&mut relay);
    for _ in 0..3 {
        pat.online(&mut relay);
    }
    assert!(
        pat.texts().contains(&"while you moved".to_owned()),
        "nobody is left behind"
    );

    // Fran comes online and is told the new inbox; from then on she no longer posts where Gus can watch.
    for _ in 0..4 {
        fran.online(&mut relay);
        pat.online(&mut relay);
    }
    let new_inbox = fran
        .core
        .test_inbox_of(&pat_uid)
        .expect("Fran has Pat's new inbox");
    assert_ne!(new_inbox, old_inbox);
    let before = counts(&relay);
    fran.core
        .send_message(&pat_uid, "after the move", None)
        .unwrap();
    fran.online(&mut relay);
    let posted = posted_since(&relay, &before);
    assert!(posted.contains(&new_inbox), "posted to the new inbox");
    assert!(
        !posted.contains(&old_inbox),
        "nothing more goes where Gus can watch"
    );
    for _ in 0..3 {
        pat.online(&mut relay);
    }
    assert!(pat.texts().contains(&"after the move".to_owned()));
    let _ = fran_uid;
}

#[test]
fn a_contact_who_ran_out_of_one_time_keys_is_sent_a_fresh_batch_when_we_come_back() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut pat = Device::new("pat", &clock);
    pat.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let pat_uid = pat.core.own_uid().unwrap().clone();
    pat.core
        .add_contact(
            &fran.core.own_card(Some("F")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &pat.core.own_card(Some("P")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    pat.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    for _ in 0..6 {
        pat.online(&mut relay);
        fran.online(&mut relay);
    }
    assert_eq!(fran.core.test_onetime_left(&pat_uid), 10);
    // Pat is away; Fran sends more than a batch.
    for i in 1..=12 {
        fran.core
            .send_message(&pat_uid, &format!("m{i}"), None)
            .unwrap();
        fran.online(&mut relay);
    }
    assert_eq!(
        fran.core.test_onetime_left(&pat_uid),
        0,
        "the batch is used up"
    );
    // Pat comes back, opens them, and sends a new batch.
    let before_batch = counts(&relay);
    for _ in 0..6 {
        pat.online(&mut relay);
        fran.online(&mut relay);
    }
    // The batch fits in the anonymous envelope: nothing big goes out with sender and recipient in the clear.
    let plain_big = relay
        .boxes
        .iter()
        .flat_map(|(m, v)| v[before_batch.get(m).copied().unwrap_or(0)..].iter())
        .filter_map(|b| privcord_domain::blob::SealedBlob::decode(b))
        .filter(|b| b.v != 3 && b.encode().len() > 20_000)
        .count();
    assert_eq!(plain_big, 0, "a top-up batch went out unwrapped");
    assert!((1..=12).all(|i| pat.texts().contains(&format!("m{i}"))));
    assert!(
        fran.core.test_onetime_left(&pat_uid) >= 5,
        "Fran holds fresh one-time keys again: {}",
        fran.core.test_onetime_left(&pat_uid)
    );
    // Nothing more is sent while the contact still has plenty (no batch per message).
    let before = counts(&relay);
    fran.core.send_message(&pat_uid, "one more", None).unwrap();
    fran.online(&mut relay);
    pat.online(&mut relay);
    pat.online(&mut relay);
    let big: usize = relay
        .boxes
        .iter()
        .flat_map(|(m, v)| v[before.get(m).copied().unwrap_or(0)..].iter())
        .filter(|b| b.len() > 20_000)
        .count();
    assert_eq!(big, 0, "no new batch while keys are plentiful");
}

#[test]
fn a_channel_joined_on_the_phone_shows_up_on_the_laptop_and_leaving_follows() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let name = phone.core.join_channel("#General Chat").unwrap();
    for _ in 0..6 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        laptop.core.snapshot().channels.contains(&name),
        "the laptop did not get the channel: {:?}",
        laptop.core.snapshot().channels
    );
    phone.core.leave_channel(&name).unwrap();
    for _ in 0..6 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(laptop.core.snapshot().channels.is_empty());
}

#[test]
fn a_channel_joined_before_it_travelled_reaches_a_laptop_linked_later() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    // Joined while nothing was linked (and so nothing was recorded).
    let name = phone.core.join_channel("lounge").unwrap();
    for _ in 0..3 {
        phone.online(&mut relay);
    }
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..8 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        laptop.core.snapshot().channels.contains(&name),
        "{:?}",
        laptop.core.snapshot().channels
    );
}

/// Two friends who only ever reach each other through a relay, while their apps are closed and opened, one of them is
/// away, and some of what they post to the relay is lost: every message still arrives, once. Replayed with many seeds.
#[test]
fn messages_between_friends_arrive_once_whatever_is_closed_away_or_lost() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    for seed in 1..=8u64 {
        let clock = FakeClock::at(1_700_000_000_000);
        let mut relay = Relay::default();
        let (sa, ka) = (MemoryStorage::new(), MemorySecureStore::new());
        let (sb, kb) = (MemoryStorage::new(), MemorySecureStore::new());
        let mut a = Device::on("a0", &clock, sa.clone(), ka.clone());
        let mut b = Device::on("b0", &clock, sb.clone(), kb.clone());
        a.core.create_identity().unwrap();
        b.core.create_identity().unwrap();
        let (a_uid, b_uid) = (
            a.core.own_uid().unwrap().clone(),
            b.core.own_uid().unwrap().clone(),
        );
        a.core
            .add_contact(&b.core.own_card(Some("B")).unwrap(), ContactTrust::Verified)
            .unwrap();
        b.core
            .add_contact(&a.core.own_card(Some("A")).unwrap(), ContactTrust::Verified)
            .unwrap();
        a.core.set_store_forward(true).unwrap();
        b.core.set_store_forward(true).unwrap();
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (mut sent_by_a, mut sent_by_b) = (Vec::new(), Vec::new());
        let mut restarts = 0;
        for step in 0..45 {
            match rng.below(8) {
                0 | 1 => {
                    let text = format!("a{step}");
                    if a.core.send_message(&b_uid, &text, None).is_ok() {
                        sent_by_a.push(text);
                    }
                }
                2 | 3 => {
                    let text = format!("b{step}");
                    if b.core.send_message(&a_uid, &text, None).is_ok() {
                        sent_by_b.push(text);
                    }
                }
                4 => {
                    restarts += 1;
                    drop(a);
                    a = Device::on(&format!("a{restarts}"), &clock, sa.clone(), ka.clone());
                }
                5 => {
                    restarts += 1;
                    drop(b);
                    b = Device::on(&format!("b{restarts}"), &clock, sb.clone(), kb.clone());
                }
                _ => {}
            }
            // Who is online this moment (one of them is often away), and posts that are lost now and then.
            relay.lose = rng.below(5) == 0;
            if rng.below(3) != 0 {
                a.online(&mut relay);
            }
            if rng.below(3) != 0 {
                b.online(&mut relay);
            }
            relay.lose = false;
            clock.advance(1_000 + rng.below(40_000) as i64);
        }
        // Both settle: time passes (retry timers), both are online and stay online.
        for _ in 0..30 {
            clock.advance(30_000);
            a.online(&mut relay);
            b.online(&mut relay);
        }
        let (got_by_b, got_by_a) = (b.texts(), a.texts());
        for t in &sent_by_a {
            assert_eq!(
                got_by_b.iter().filter(|x| *x == t).count(),
                1,
                "seed {seed}: b should have {t} exactly once; has {got_by_b:?}"
            );
        }
        for t in &sent_by_b {
            assert_eq!(
                got_by_a.iter().filter(|x| *x == t).count(),
                1,
                "seed {seed}: a should have {t} exactly once; has {got_by_a:?}"
            );
        }
    }
}

#[test]
fn a_phone_with_a_linked_laptop_that_scans_a_friends_qr_code_gets_through_as_a_request() {
    // Seen on real phones: the account with two devices scanned the code; the friend's phone refused the request as
    // "not readable or not signed by the card inside", while the same thing the other way round worked.
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let _laptop = link_laptop(&mut phone, &mut relay, &clock);
    let pat = phone.core.own_uid().unwrap().clone();
    let fran_uid = fran.core.own_uid().unwrap().clone();

    phone
        .core
        .accept_invite(&fran.core.own_card(Some("Fran")).unwrap())
        .unwrap();
    for _ in 0..4 {
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(
        fran.core.snapshot().requests.iter().any(|r| r.uid == pat),
        "Fran sees Pat's request"
    );
    fran.core.accept_request(&pat).unwrap();
    for _ in 0..6 {
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(phone
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|c| c.uid == fran_uid));
}

#[test]
fn removing_a_friend_and_scanning_their_qr_code_again_gets_through_as_a_request() {
    // Seen on real phones: after a friend was removed, scanning their code again produced requests the other phone
    // refused as "not readable", because keys from the old friendship were still used to seal the new request.
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut ann = Device::new("ann", &clock);
    ann.core.create_identity().unwrap();
    let mut ben = Device::new("ben", &clock);
    ben.core.create_identity().unwrap();
    let (ann_uid, ben_uid) = (
        ann.core.own_uid().unwrap().clone(),
        ben.core.own_uid().unwrap().clone(),
    );
    ann.core.set_store_forward(true).unwrap();
    ben.core.set_store_forward(true).unwrap();

    for round in 0..2 {
        ann.core
            .accept_invite(&ben.core.own_card(Some("Ben")).unwrap())
            .unwrap();
        for _ in 0..4 {
            ann.online(&mut relay);
            ben.online(&mut relay);
        }
        assert!(
            ben.core
                .snapshot()
                .requests
                .iter()
                .any(|r| r.uid == ann_uid),
            "round {round}: Ben sees Ann's request"
        );
        ben.core.accept_request(&ann_uid).unwrap();
        for _ in 0..8 {
            ann.online(&mut relay);
            ben.online(&mut relay);
        }
        // They exchange messages, so keys are given and used.
        ann.core.send_message(&ben_uid, "hi", None).unwrap();
        ben.core.send_message(&ann_uid, "hello", None).unwrap();
        for _ in 0..8 {
            ann.online(&mut relay);
            ben.online(&mut relay);
        }
        ann.core.remove_contact(&ben_uid).unwrap();
        ben.core.remove_contact(&ann_uid).unwrap();
        for _ in 0..2 {
            ann.online(&mut relay);
            ben.online(&mut relay);
        }
    }
}

#[test]
fn removing_a_friend_leaves_nothing_about_them_behind() {
    // The class of bug behind the stale-keys failure: adding someone creates state in many places, and removing them
    // must undo all of it. Every stored value is searched for the friend's address after the removal.
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let storage = MemoryStorage::new();
    let mut ann = Device::on("ann", &clock, storage.clone(), MemorySecureStore::new());
    ann.core.create_identity().unwrap();
    let mut ben = Device::new("ben", &clock);
    ben.core.create_identity().unwrap();
    let (ann_uid, ben_uid) = (
        ann.core.own_uid().unwrap().clone(),
        ben.core.own_uid().unwrap().clone(),
    );
    ann.core.set_store_forward(true).unwrap();
    ben.core.set_store_forward(true).unwrap();
    ann.core
        .accept_invite(&ben.core.own_card(Some("Ben")).unwrap())
        .unwrap();
    for _ in 0..4 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ben.core.accept_request(&ann_uid).unwrap();
    for _ in 0..8 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core.send_message(&ben_uid, "hi", None).unwrap();
    ben.core.send_message(&ann_uid, "hello", None).unwrap();
    ann.core.set_muted(&ben_uid, true).unwrap();
    let conv = ben_uid.to_string();
    ann.core.toggle_pin(&conv).unwrap();
    ann.core.set_archived(&conv, true).unwrap();
    ann.core.set_silent(&conv, true).unwrap();
    ann.core
        .set_mute_until(&conv, 1_700_000_000_000 + 86_400_000)
        .unwrap();
    ann.core
        .schedule_message(&conv, false, "later", 1_700_000_000_000 + 3_600_000)
        .unwrap();
    for _ in 0..8 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core.remove_contact(&ben_uid).unwrap();
    ann.online(&mut relay);
    let needle = ben_uid.to_string();
    let leaks: Vec<String> = storage
        .kv_dump()
        .into_iter()
        // The sync log is the account's append-only history (it must keep "removed" to tell the other devices); an empty
        // value is a deleted entry.
        .filter(|(k, _)| !k.starts_with("sync.e."))
        .filter(|(k, v)| !v.is_empty() && (k.contains(&needle) || v.contains(&needle)))
        .map(|(k, v)| format!("{k} = {}", v.chars().take(300).collect::<String>()))
        .collect();
    assert!(
        leaks.is_empty(),
        "left behind after removing a friend: {leaks:#?}"
    );
}

/// Two friends who have chatted; returns (ann, ben, ann's storage, relay).
fn chatting_pair(clock: &Arc<FakeClock>) -> (Device, Device, Arc<MemoryStorage>, Relay) {
    let mut relay = Relay::default();
    let storage = MemoryStorage::new();
    let mut ann = Device::on("ann", clock, storage.clone(), MemorySecureStore::new());
    ann.core.create_identity().unwrap();
    let mut ben = Device::new("ben", clock);
    ben.core.create_identity().unwrap();
    let ann_uid = ann.core.own_uid().unwrap().clone();
    let ben_uid = ben.core.own_uid().unwrap().clone();
    ann.core.set_store_forward(true).unwrap();
    ben.core.set_store_forward(true).unwrap();
    ann.core
        .accept_invite(&ben.core.own_card(Some("Ben")).unwrap())
        .unwrap();
    for _ in 0..4 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ben.core.accept_request(&ann_uid).unwrap();
    for _ in 0..6 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core.send_message(&ben_uid, "hi", None).unwrap();
    for _ in 0..6 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    (ann, ben, storage, relay)
}

#[test]
fn leaving_a_group_leaves_nothing_about_it_behind() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, storage, mut relay) = chatting_pair(&clock);
    let ben_uid = ben.core.own_uid().unwrap().clone();
    let gid = ann.core.create_group("Trip", &[ben_uid]).unwrap();
    for _ in 0..6 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core.toggle_pin(&gid).unwrap();
    ann.core.leave_group(&gid).unwrap();
    ann.online(&mut relay);
    let leaks: Vec<String> = storage
        .kv_dump()
        .into_iter()
        // The group's own event log stays: it holds our "left" event, so an old copy of the log handed to us by another
        // member cannot put us back in.
        .filter(|(k, _)| !k.starts_with("sync.e.") && k != "groups.v1")
        .filter(|(k, v)| !v.is_empty() && (k.contains(&gid) || v.contains(&gid)))
        .map(|(k, v)| format!("{k} = {}", v.chars().take(200).collect::<String>()))
        .collect();
    assert!(
        leaks.is_empty(),
        "left behind after leaving a group: {leaks:#?}"
    );
}

#[test]
fn erasing_everything_leaves_no_stored_value_behind() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, _ben, storage, _relay) = chatting_pair(&clock);
    ann.core.kill_switch_app();
    let left: Vec<String> = storage
        .kv_dump()
        .into_iter()
        // The report shown to the person after the erase (no keys, names or addresses: it says what was done).
        .filter(|(k, v)| !v.is_empty() && k != "killswitch.report")
        .map(|(k, v)| format!("{k} = {}", v.chars().take(120).collect::<String>()))
        .collect();
    assert!(
        left.is_empty(),
        "still stored after erasing everything: {left:#?}"
    );
    assert!(ann.core.snapshot().contacts.is_empty());
}

#[test]
fn leaving_a_channel_leaves_nothing_about_it_behind() {
    let clock = FakeClock::at(1_700_000_000_000);
    let storage = MemoryStorage::new();
    let mut ann = Device::on("ann", &clock, storage.clone(), MemorySecureStore::new());
    ann.core.create_identity().unwrap();
    let id = ann.core.join_channel("zebra-crossing").unwrap();
    ann.core
        .send_channel_message("zebra-crossing", "hello")
        .unwrap();
    ann.core.toggle_pin(&id).unwrap();
    ann.core.leave_channel("zebra-crossing").unwrap();
    let leaks: Vec<String> = storage
        .kv_dump()
        .into_iter()
        .filter(|(k, _)| !k.starts_with("sync.e."))
        .filter(|(k, v)| !v.is_empty() && (k.contains("zebra") || v.contains("zebra")))
        .map(|(k, v)| format!("{k} = {}", v.chars().take(200).collect::<String>()))
        .collect();
    assert!(
        leaks.is_empty(),
        "left behind after leaving a channel: {leaks:#?}"
    );
}

#[test]
fn a_shared_six_word_invite_survives_the_app_restarting_and_a_relay_losing_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let secure = MemorySecureStore::new();
    let storage = MemoryStorage::new();
    let mut owner = Device::on("invite-owner", &clock, storage.clone(), secure.clone());
    owner.core.create_identity().unwrap();
    owner.core.set_store_forward(false).unwrap();
    let (words, expiry) = owner.core.create_invite().unwrap();
    drop(owner);

    // The first post never reached the relay. The app restarts before the friend looks up the words.
    clock.advance(60_000);
    let mut owner = Device::on("invite-restarted", &clock, storage, secure);
    let mut friend = Device::new("invite-friend", &clock);
    friend.core.create_identity().unwrap();
    let friend_uid = friend.core.own_uid().unwrap().clone();
    let mut relay = Relay::default();
    owner.online(&mut relay);
    friend.core.preview_invite(&words).unwrap();
    friend.online(&mut relay);
    friend.core.accept_invite(&words).unwrap();
    friend.online(&mut relay);
    owner.online(&mut relay);
    assert_eq!(owner.core.create_invite().unwrap(), (words, expiry));
    assert_eq!(owner.core.snapshot().requests[0].uid, friend_uid);
}

#[test]
fn a_stopped_or_expired_six_word_invite_does_not_come_back_after_restart() {
    let clock = FakeClock::at(1_700_000_000_000);
    for stop in [true, false] {
        let secure = MemorySecureStore::new();
        let storage = MemoryStorage::new();
        let mut owner = Device::on("invite-ending", &clock, storage.clone(), secure.clone());
        owner.core.create_identity().unwrap();
        let (words, _) = owner.core.create_invite().unwrap();
        if stop {
            owner.core.stop_invite();
        } else {
            clock.advance(900_001);
        }
        drop(owner);

        let mut owner = Device::on("invite-after-end", &clock, storage, secure);
        let mut relay = Relay::default();
        owner.online(&mut relay);
        assert!(owner.core.snapshot().invite.is_none());
        assert_ne!(owner.core.create_invite().unwrap().0, words);
    }
}

#[test]
fn a_phone_with_a_linked_laptop_that_uses_a_friends_six_words_gets_through_as_a_request() {
    // Seen on real phones: the friend (a new install) made six words, the other phone (an account with two devices) used
    // them and saw the friend's card, but the friend's phone refused the request and showed nothing.
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let _laptop = link_laptop(&mut phone, &mut relay, &clock);
    let pat = phone.core.own_uid().unwrap().clone();
    let fran_uid = fran.core.own_uid().unwrap().clone();

    let (words, _) = fran.core.create_invite().unwrap();
    for _ in 0..3 {
        fran.online(&mut relay);
        phone.online(&mut relay);
    }
    // Pat finds the words and sees Fran's card ...
    phone.core.preview_invite(&words).unwrap();
    for _ in 0..3 {
        phone.online(&mut relay);
    }
    // ... while Fran has left the app to send the words and closed the invite: nothing listens for the answer.
    fran.core.stop_invite();
    phone.core.accept_invite(&words).unwrap();
    for _ in 0..8 {
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(
        phone
            .core
            .snapshot()
            .contacts
            .iter()
            .any(|c| c.uid == fran_uid),
        "Pat sees Fran's card"
    );
    assert!(
        fran.core.snapshot().requests.iter().any(|r| r.uid == pat),
        "Fran sees Pat's request"
    );
}

#[test]
fn resetting_a_connection_keeps_the_friendship_and_messages_still_flow_after_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _storage, mut relay) = chatting_pair(&clock);
    let (ann_uid, ben_uid) = (
        ann.core.own_uid().unwrap().clone(),
        ben.core.own_uid().unwrap().clone(),
    );
    ann.core.repair_contact(&ben_uid).unwrap();
    assert!(
        ann.core
            .snapshot()
            .contacts
            .iter()
            .any(|c| c.uid == ben_uid),
        "still friends"
    );
    ann.core
        .send_message(&ben_uid, "after the reset", None)
        .unwrap();
    ben.core.send_message(&ann_uid, "and back", None).unwrap();
    for _ in 0..10 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    assert!(ben.texts().contains(&"after the reset".to_owned()));
    assert!(ann.texts().contains(&"and back".to_owned()));
    assert!(
        ann.core.repair_contact(&ann_uid).is_err(),
        "only a friend can be reset"
    );
}

#[test]
fn one_side_removing_a_friend_and_adding_them_again_while_the_other_never_removed_connects_again() {
    // Ann removes Ben and scans his QR code again; Ben never removed Ann, so his phone still holds the keys of the old
    // friendship and refuses the old protocol from her. Seen on real phones as "no connection after adding again".
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut ann, mut ben, _storage, mut relay) = chatting_pair(&clock);
    let (ann_uid, ben_uid) = (
        ann.core.own_uid().unwrap().clone(),
        ben.core.own_uid().unwrap().clone(),
    );
    ann.core.remove_contact(&ben_uid).unwrap();
    for _ in 0..3 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core
        .accept_invite(&ben.core.own_card(Some("Ben")).unwrap())
        .unwrap();
    for _ in 0..10 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    // Ben still has Ann as a friend, so there is no request to tap: both just talk again.
    ann.core.send_message(&ben_uid, "I am back", None).unwrap();
    ben.core
        .send_message(&ann_uid, "welcome back", None)
        .unwrap();
    for _ in 0..12 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    assert!(
        ben.texts().contains(&"I am back".to_owned()),
        "Ben got Ann's message"
    );
    assert!(
        ann.texts().contains(&"welcome back".to_owned()),
        "Ann got Ben's message"
    );
}

/// Ann shares her code; Ben enters it; Ann never enters Ben's code (she only accepts his request). They chat, then each app is
/// closed and opened again (what a person does when they go back to the main menu or close the app). Reported on real phones:
/// the connection broke until the person who had not entered a code entered it.
fn one_sided_pair_after(
    restart_ann: bool,
    restart_ben: bool,
    words: bool,
) -> (Vec<String>, Vec<String>) {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let (sa, ka) = (MemoryStorage::new(), MemorySecureStore::new());
    let (sb, kb) = (MemoryStorage::new(), MemorySecureStore::new());
    let mut ann = Device::on("ann", &clock, sa.clone(), ka.clone());
    let mut ben = Device::on("ben", &clock, sb.clone(), kb.clone());
    ann.core.create_identity().unwrap();
    ben.core.create_identity().unwrap();
    let (ann_uid, ben_uid) = (
        ann.core.own_uid().unwrap().clone(),
        ben.core.own_uid().unwrap().clone(),
    );
    ann.core.set_store_forward(true).unwrap();
    ben.core.set_store_forward(true).unwrap();
    // Ben enters Ann's code. Ann does not enter Ben's: she accepts the request that arrives.
    if words {
        let (phrase, _) = ann.core.create_invite().unwrap();
        ann.online(&mut relay);
        ben.core.preview_invite(&phrase).unwrap();
        ben.online(&mut relay);
        ben.core.accept_invite(&phrase).unwrap();
    } else {
        ben.core
            .accept_invite(&ann.core.own_card(Some("Ann")).unwrap())
            .unwrap();
    }
    for _ in 0..6 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    if words {
        assert_eq!(
            ben.core.prefs().invite_progress.as_deref(),
            Some("received")
        );
    }
    ann.core.accept_request(&ben_uid).unwrap();
    for _ in 0..8 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core.send_message(&ben_uid, "hello Ben", None).unwrap();
    ben.core.send_message(&ann_uid, "hello Ann", None).unwrap();
    for _ in 0..8 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    if !(ben.texts().contains(&"hello Ben".to_owned())
        && ann.texts().contains(&"hello Ann".to_owned()))
    {
        eprintln!(
            "ANN texts {:?} contacts {:?}",
            ann.texts(),
            ann.core
                .snapshot()
                .contacts
                .iter()
                .map(|c| (c.uid.to_string(), format!("{:?}", c.connection)))
                .collect::<Vec<_>>()
        );
        eprintln!(
            "BEN texts {:?} contacts {:?}",
            ben.texts(),
            ben.core
                .snapshot()
                .contacts
                .iter()
                .map(|c| (c.uid.to_string(), format!("{:?}", c.connection)))
                .collect::<Vec<_>>()
        );
    }
    assert!(
        ben.texts().contains(&"hello Ben".to_owned())
            && ann.texts().contains(&"hello Ann".to_owned()),
        "they talk before any restart"
    );
    // The apps are closed and opened again, and a day passes.
    clock.advance(24 * 3600 * 1000);
    if restart_ann {
        ann = Device::on("ann-2", &clock, sa, ka);
    }
    if restart_ben {
        ben = Device::on("ben-2", &clock, sb, kb);
    }
    for _ in 0..12 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    ann.core
        .send_message(&ben_uid, "after the restart, from Ann", None)
        .unwrap();
    ben.core
        .send_message(&ann_uid, "after the restart, from Ben", None)
        .unwrap();
    for _ in 0..16 {
        ann.online(&mut relay);
        ben.online(&mut relay);
    }
    (ann.texts(), ben.texts())
}

#[test]
fn when_only_one_person_entered_the_code_the_connection_survives_either_app_being_reopened() {
    for (ra, rb, who) in [
        (true, false, "Ann reopened"),
        (false, true, "Ben reopened"),
        (true, true, "both reopened"),
    ] {
        let (ann, ben) = one_sided_pair_after(ra, rb, false);
        assert!(
            ben.contains(&"after the restart, from Ann".to_owned()),
            "{who}: Ben got Ann's message: {ben:?}"
        );
        assert!(
            ann.contains(&"after the restart, from Ben".to_owned()),
            "{who}: Ann got Ben's message: {ann:?}"
        );
    }
}

#[test]
fn six_word_receipt_preserves_delivery_after_restart() {
    for (a, b) in [(true, false), (false, true), (true, true)] {
        let (ann, ben) = one_sided_pair_after(a, b, true);
        assert!(ann.contains(&"after the restart, from Ben".to_owned()));
        assert!(ben.contains(&"after the restart, from Ann".to_owned()));
    }
}

#[test]
fn a_friend_reaches_an_account_with_two_devices_again_after_a_link_dropped() {
    // Seen on real phones: the friend's phone could not set up a new link after the first one dropped, until the connection
    // was reset by hand: its "ready" and offer went to the account's address, sealed to a key the phone could not open.
    use privcord_domain::state::ConnectionPath;
    use privcord_engine::{EngineEvent, LinkSecurity, SignalMessage};
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let (fran_uid, pat) = (
        fran.core.own_uid().unwrap().clone(),
        phone.core.own_uid().unwrap().clone(),
    );
    phone.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    phone
        .core
        .accept_invite(&fran.core.own_card(Some("Fran")).unwrap())
        .unwrap();
    for _ in 0..4 {
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    fran.core.accept_request(&pat).unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_store_forward(true).unwrap();
    for _ in 0..6 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        fran.online(&mut relay);
    }
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    // The first link, phone to Fran: the keys change hands over it. Then it drops.
    phone.transport.set_connected(&fran_uid, true);
    fran.transport.set_connected(&phone_addr, true);
    phone
        .core
        .link_up_with(
            &fran_uid,
            ConnectionPath::DirectLan,
            LinkSecurity::EngineEncrypted,
        )
        .unwrap();
    fran.core
        .link_up_with(
            &phone_addr,
            ConnectionPath::DirectLan,
            LinkSecurity::EngineEncrypted,
        )
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut fran, &fran_uid);
    phone.core.link_down(&fran_uid);
    fran.core.link_down(&phone_addr);
    phone.transport.set_connected(&fran_uid, false);
    fran.transport.set_connected(&phone_addr, false);
    for _ in 0..4 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        fran.online(&mut relay);
    }
    let mut phone_events = phone.core.subscribe();
    let mut fran_events = fran.core.subscribe();
    let got = |ev: &mut privcord_engine::EventStream, want: &str| -> bool {
        let mut seen = false;
        while let Ok((_, e)) = ev.try_recv() {
            if let EngineEvent::SignalReceived { message, .. } = e {
                seen |= format!("{message:?}").starts_with(want);
            }
        }
        seen
    };
    // Fran says she is ready, to each address she might dial (the account and the phone's own).
    for (addr, what) in [(&pat, "the account"), (&phone_addr, "the phone")] {
        let _ = fran.core.send_signal(addr, &SignalMessage::Ready);
        for _ in 0..3 {
            fran.online(&mut relay);
            phone.online(&mut relay);
            laptop.online(&mut relay);
        }
        assert!(
            got(&mut phone_events, "Ready"),
            "the phone hears Fran's ready sent to {what}"
        );
    }
    // And the phone to Fran.
    let _ = phone.core.send_signal(&fran_uid, &SignalMessage::Ready);
    for _ in 0..3 {
        phone.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(
        got(&mut fran_events, "Ready"),
        "Fran hears the phone's ready"
    );
}

/// Seen as: Pat linked her laptop, then only the laptop was online when Fran wrote, and the laptop never got it and
/// Pat showed offline. Fran had never heard of the laptop: the one notice the devices left her had expired (7 days) or
/// been dropped, so she kept writing to the account, which only the phone answers.
#[test]
fn a_friend_who_missed_the_device_notice_hears_of_it_again_and_reaches_a_lone_laptop() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    for d in [&mut phone, &mut fran] {
        d.core.set_store_forward(true).unwrap();
    }
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_store_forward(true).unwrap();
    // The notices left for Fran are gone before she was ever online; the phone is off from now on.
    relay.boxes.clear();
    for d in [&mut phone, &mut laptop, &mut fran] {
        d.read.clear();
    }
    fran.online(&mut relay);
    assert!(fran.core.contact_device_list(&pat).is_none());
    // The laptop stays online for days; it tells Fran again.
    for _ in 0..4 {
        clock.advance(24 * 3600 * 1000);
        laptop.online(&mut relay);
        fran.online(&mut relay);
    }
    assert!(
        fran.core.contact_device_list(&pat).is_some(),
        "Fran never heard of the laptop"
    );
    fran.core.send_message(&pat, "are you there", None).unwrap();
    for _ in 0..4 {
        fran.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(laptop.texts().contains(&"are you there".to_owned()));
}

/// With no direct link (only the relay), a message is acknowledged and, once the chat is opened, shown as read without
/// waiting on any timer: both directions, one device or several on the sending side.
#[test]
fn relay_only_receipts_arrive_at_once_in_both_directions_for_one_or_two_devices() {
    use privcord_domain::message::DeliveryState;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut fran = Device::new("fran", &clock);
    fran.core.create_identity().unwrap();
    let fran_uid = fran.core.own_uid().unwrap().clone();
    let pat = phone.core.own_uid().unwrap().clone();
    phone
        .core
        .add_contact(
            &fran.core.own_card(Some("Fran")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    fran.core
        .add_contact(
            &phone.core.own_card(Some("Pat")).unwrap(),
            ContactTrust::Verified,
        )
        .unwrap();
    phone.core.set_store_forward(true).unwrap();
    fran.core.set_store_forward(true).unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_store_forward(true).unwrap();
    for _ in 0..3 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        fran.online(&mut relay);
    }

    // Laptop -> Fran, then Fran opens the chat.
    laptop.core.send_message(&fran_uid, "one", None).unwrap();
    for _ in 0..2 {
        laptop.online(&mut relay);
        fran.online(&mut relay);
    }
    assert_eq!(
        delivery(&laptop, "one"),
        DeliveryState::Delivered,
        "delivered"
    );
    fran.core.mark_read(&pat).unwrap();
    fran.online(&mut relay);
    laptop.online(&mut relay);
    assert_eq!(delivery(&laptop, "one"), DeliveryState::Read, "read");

    // Fran -> Pat's two devices; the laptop opens the chat.
    fran.core.send_message(&pat, "two", None).unwrap();
    for _ in 0..2 {
        fran.online(&mut relay);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_eq!(
        delivery(&fran, "two"),
        DeliveryState::Delivered,
        "fran delivered"
    );
    laptop.core.mark_read(&fran_uid).unwrap();
    laptop.online(&mut relay);
    fran.online(&mut relay);
    assert_eq!(delivery(&fran, "two"), DeliveryState::Read, "fran read");
}

#[test]
fn a_file_too_big_for_the_relay_goes_to_the_other_device_over_a_direct_link() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-big", &clock);
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();

    // One piece over what the relay's mailbox can hold (400 chunks of 32 KiB), and not a round number.
    let size = 400 * 32 * 1024 + 4099;
    let bytes: Vec<u8> = (0..size).map(|i| (i * 37 % 251) as u8).collect();
    let id = phone
        .core
        .send_file(&fran, "film.mkv", "video/x-matroska", bytes.clone(), None)
        .unwrap();
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(
        relay.boxes.keys().all(|m| !m.starts_with("media-")),
        "nothing of it goes through the relay"
    );
    assert!(laptop.core.file(&id).unwrap().is_none(), "no link yet");

    phone.transport.set_connected(&laptop_addr, true);
    laptop.transport.set_connected(&phone_addr, true);
    phone
        .core
        .link_up(&laptop_addr, ConnectionPath::DirectLan)
        .unwrap();
    laptop
        .core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    // Pause after sending the request but before the first window arrives.
    laptop.core.tick();
    laptop.core.set_bulk_allowed(false);
    pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    assert!(laptop.core.file(&id).unwrap().is_none());
    laptop.core.set_bulk_allowed(true);
    // Resume immediately, without advancing the 30-second request timeout.
    for _ in 0..6 {
        phone.core.tick();
        laptop.core.tick();
        pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    }
    let got = laptop
        .core
        .file(&id)
        .unwrap()
        .expect("the laptop has the big file");
    assert!(got.bytes == bytes, "every byte is where it was");
    assert_eq!(
        (got.name.as_str(), got.mime.as_str()),
        ("film.mkv", "video/x-matroska")
    );
}

#[test]
fn a_big_file_stops_coming_and_its_staged_bytes_go_when_its_chat_is_erased() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-big-gone", &clock);
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();
    let size = 400 * 32 * 1024 + 4099;
    let bytes: Vec<u8> = (0..size).map(|i| (i * 37 % 251) as u8).collect();
    let id = phone
        .core
        .send_file(&fran, "film.mkv", "video/x-matroska", bytes, None)
        .unwrap();
    phone.online(&mut relay);
    laptop.online(&mut relay);
    phone.transport.set_connected(&laptop_addr, true);
    laptop.transport.set_connected(&phone_addr, true);
    phone
        .core
        .link_up(&laptop_addr, ConnectionPath::DirectLan)
        .unwrap();
    laptop
        .core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    laptop.core.tick();
    // A few windows in, then the laptop erases the chat (removes the friend) mid-transfer.
    for _ in 0..4 {
        for (to, f) in laptop.transport.drain() {
            if to == phone_addr {
                phone.core.frame_received(&laptop_addr, &f);
            }
        }
        for (to, f) in phone.transport.drain() {
            if to == laptop_addr {
                laptop.core.frame_received(&phone_addr, &f);
            }
        }
    }
    assert!(
        laptop.storage.part_read(&id, 0, 1).unwrap().is_some(),
        "part of the file was staged"
    );
    laptop.core.remove_contact(&fran).unwrap();
    for _ in 0..6 {
        clock.advance(31_000);
        phone.core.tick();
        laptop.core.tick();
        for _ in 0..50 {
            let (fa, fb) = (phone.transport.drain(), laptop.transport.drain());
            if fa.is_empty() && fb.is_empty() {
                break;
            }
            for (to, f) in fa {
                if to == laptop_addr {
                    laptop.core.frame_received(&phone_addr, &f);
                }
            }
            for (to, f) in fb {
                if to == phone_addr {
                    phone.core.frame_received(&laptop_addr, &f);
                }
            }
        }
    }
    assert!(
        laptop.storage.part_read(&id, 0, 1).unwrap().is_none(),
        "the erased chat's file is not kept staged"
    );
}

#[test]
fn a_big_file_from_before_a_device_was_linked_is_asked_for_and_streamed() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-big-old", &clock);
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    // The file is sent while the phone is the only device: its message carries no reference.
    let size = 400 * 32 * 1024 + 11;
    let bytes: Vec<u8> = (0..size).map(|i| (i * 29 % 247) as u8).collect();
    let id = phone
        .core
        .send_file(&fran, "old.mkv", "video/x-matroska", bytes.clone(), None)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();
    phone.transport.set_connected(&laptop_addr, true);
    laptop.transport.set_connected(&phone_addr, true);
    phone
        .core
        .link_up(&laptop_addr, ConnectionPath::DirectLan)
        .unwrap();
    laptop
        .core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    for _ in 0..10 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    }
    let got = laptop
        .core
        .file(&id)
        .unwrap()
        .expect("the laptop has the old big file");
    assert!(got.bytes == bytes, "every byte is where it was");
}

/// Over Bluetooth every frame crosses two encryption layers (padding, base64 twice) and must stay under the BLE message
/// limit, or the platform closes the link and sync never completes: history batches and big-file pieces are cut smaller.
#[test]
fn own_devices_sync_over_bluetooth_with_every_frame_under_the_ble_limit() {
    use privcord_domain::{ble::BLE_MAX_MESSAGE_BYTES, state::ConnectionPath};
    use privcord_engine::LinkSecurity;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone-ble", &clock);
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();

    // A backlog of large entries (4-byte characters: about 16 KB each) and a file too big for the relay.
    let history: Vec<_> = (0..30)
        .map(|i| format!("{i}: {}", "\u{1F600}".repeat(3_900)))
        .collect();
    for text in &history {
        phone.core.send_message(&fran, text, None).unwrap();
    }
    let size = 400 * 32 * 1024 + 4099;
    let bytes: Vec<u8> = (0..size).map(|i| (i * 37 % 251) as u8).collect();
    let id = phone
        .core
        .send_file(&fran, "film.mkv", "video/x-matroska", bytes.clone(), None)
        .unwrap();

    phone.transport.set_signaling(false);
    laptop.transport.set_signaling(false);
    phone.transport.set_connected(&laptop_addr, true);
    laptop.transport.set_connected(&phone_addr, true);
    for (d, addr) in [(&mut phone, &laptop_addr), (&mut laptop, &phone_addr)] {
        d.core
            .link_up_with(addr, ConnectionPath::Bluetooth, LinkSecurity::Layered)
            .unwrap();
    }
    let mut largest = 0;
    for _ in 0..8 {
        phone.core.tick();
        laptop.core.tick();
        for _ in 0..200 {
            let (fa, fb) = (phone.transport.drain(), laptop.transport.drain());
            if fa.is_empty() && fb.is_empty() {
                break;
            }
            for (to, f) in fa {
                largest = largest.max(f.len());
                if to == laptop_addr {
                    laptop.core.frame_received(&phone_addr, &f);
                }
            }
            for (to, f) in fb {
                largest = largest.max(f.len());
                if to == phone_addr {
                    phone.core.frame_received(&laptop_addr, &f);
                }
            }
        }
    }
    assert!(
        largest < BLE_MAX_MESSAGE_BYTES,
        "largest frame {largest} bytes"
    );
    let texts = laptop.texts();
    assert!(history.iter().all(|m| texts.contains(m)));
    let got = laptop
        .core
        .file(&id)
        .unwrap()
        .expect("the big file came over Bluetooth");
    assert!(got.bytes == bytes);
}

#[test]
fn many_files_from_another_device_listen_a_few_at_a_time_and_all_arrive() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let ids: Vec<MessageId> = (0..9u8)
        .map(|n| {
            phone
                .core
                .send_file(
                    &fran,
                    &format!("f{n}.bin"),
                    "application/octet-stream",
                    vec![n; 1000],
                    None,
                )
                .unwrap()
        })
        .collect();
    for _ in 0..12 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
        // A relay connection holds about twenty subscriptions: files must not crowd out the account's own inboxes.
        let media = laptop
            .subscribed
            .iter()
            .filter(|m| m.starts_with("media-"))
            .count();
        assert!(media <= 4, "{media} file mailboxes at once");
    }
    for id in &ids {
        assert!(
            laptop.core.file(id).unwrap().is_some(),
            "every file arrives"
        );
    }
}

#[test]
fn making_a_new_link_code_stops_listening_for_the_old_one() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    phone.online(&mut relay);
    let before = phone.subscribed.len();
    phone.core.start_device_link().unwrap();
    phone.online(&mut relay);
    assert_eq!(phone.subscribed.len(), before + 1);
    phone.core.start_device_link().unwrap();
    phone.online(&mut relay);
    assert_eq!(
        phone.subscribed.len(),
        before + 1,
        "the first code's mailbox is let go"
    );
    phone.core.cancel_device_link();
    phone.online(&mut relay);
    assert_eq!(phone.subscribed.len(), before);
}

#[test]
fn an_older_snapshot_is_dropped_once_a_newer_one_is_the_base() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let (storage, secure) = (MemoryStorage::new(), MemorySecureStore::new());
    let mut phone = Device::on("phone", &clock, storage.clone(), secure);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_sync_media(false).unwrap();
    for i in 0..6 {
        phone
            .core
            .send_message(&fran, &format!("old {i}"), None)
            .unwrap();
    }
    phone
        .core
        .delete_message(&phone.message_id("old 5"), false)
        .unwrap();
    for _ in 0..8 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let snapshots = |d: &Device| -> Vec<String> {
        serde_json::from_str::<serde_json::Value>(&d.core.test_sync_state_dump()).unwrap()
            ["snapshots"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    let first = snapshots(&phone);
    assert_eq!(first.len(), 1, "one snapshot so far");
    let first: String = first[0].chars().take(32).collect();
    let kept = storage.kv(&format!("sync.snap.{first}")).unwrap().unwrap();
    assert!(String::from_utf8_lossy(&kept).contains("old 3"));

    // A later deletion makes a second snapshot; once it is the base, the first (which still holds "old 3") goes.
    phone
        .core
        .delete_message(&phone.message_id("old 3"), false)
        .unwrap();
    clock.advance(7 * 3_600_000);
    for _ in 0..10 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_eq!(snapshots(&phone).len(), 2, "a second snapshot was made");
    let left = storage
        .kv(&format!("sync.snap.{first}"))
        .unwrap()
        .unwrap_or_default();
    assert!(
        !String::from_utf8_lossy(&left).contains("old 3"),
        "the older snapshot kept a deleted message's text"
    );
    assert!(phone.texts().contains(&"old 4".to_owned()));
}

#[test]
fn a_message_that_arrives_before_its_friend_from_another_device_shows_once_the_friend_does() {
    use privcord_domain::state::ConnectionPath;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let pat = phone.core.own_uid().unwrap().clone();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let mut tablet = link_device(&mut phone, &mut relay, &clock, "tablet");
    for _ in 0..3 {
        clock.advance(10_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        tablet.online(&mut relay);
    }
    // Offline, the phone adds a friend and gives it to the laptop over a direct link.
    let phone_addr =
        UserId::new(format!("{pat}.{}", phone.core.this_device_id().unwrap())).unwrap();
    let laptop_addr =
        UserId::new(format!("{pat}.{}", laptop.core.this_device_id().unwrap())).unwrap();
    phone.transport.set_signaling(false);
    laptop.transport.set_signaling(false);
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone.transport.set_connected(&laptop_addr, true);
    laptop.transport.set_connected(&phone_addr, true);
    phone
        .core
        .link_up(&laptop_addr, ConnectionPath::DirectLan)
        .unwrap();
    laptop
        .core
        .link_up(&phone_addr, ConnectionPath::DirectLan)
        .unwrap();
    for _ in 0..4 {
        phone.core.tick();
        laptop.core.tick();
        pump_link(&mut phone, &phone_addr, &mut laptop, &laptop_addr);
    }
    assert!(laptop
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|c| c.uid == fran));
    // Back online, the laptop writes to the friend: the tablet hears of the message before the friend.
    laptop
        .core
        .send_message(&fran, "written on the laptop", None)
        .unwrap();
    laptop.transport.set_signaling(true);
    laptop.online(&mut relay);
    tablet.online(&mut relay);
    assert!(!tablet
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|c| c.uid == fran));
    phone.transport.set_signaling(true);
    for _ in 0..6 {
        clock.advance(10_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
        tablet.online(&mut relay);
    }
    assert!(tablet
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|c| c.uid == fran));
    assert!(
        tablet.texts().contains(&"written on the laptop".to_owned()),
        "a message that came before its friend was never shown"
    );
}

#[test]
fn removing_a_friend_also_removes_the_chat_on_linked_devices() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    phone
        .core
        .send_message(&fran, "a chat that should go with the friend", None)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..3 {
        clock.advance(10_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let text = "a chat that should go with the friend".to_owned();
    assert!(laptop.texts().contains(&text));
    phone.core.remove_contact(&fran).unwrap();
    assert!(!phone.texts().contains(&text));
    for _ in 0..3 {
        clock.advance(10_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(laptop
        .core
        .snapshot()
        .contacts
        .iter()
        .all(|c| c.uid != fran));
    assert!(
        !laptop.texts().contains(&text),
        "the removed friend's chat stayed on the linked device"
    );
    let left = laptop.storage.messages().unwrap();
    assert!(left.iter().all(|m| m.message.text != text));
}

#[test]
fn a_restart_does_not_let_the_next_deletion_make_a_snapshot_at_once() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let (card, fran) = friend(&clock);
    phone
        .core
        .add_contact(&card, ContactTrust::Verified)
        .unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    laptop.core.set_sync_media(false).unwrap();
    for i in 0..4 {
        phone
            .core
            .send_message(&fran, &format!("old {i}"), None)
            .unwrap();
    }
    phone
        .core
        .delete_message(&phone.message_id("old 3"), false)
        .unwrap();
    for _ in 0..8 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    let pruned = phone.core.sync_log_len();

    // Both apps are closed and opened again; another message is deleted an hour later.
    let restart = |d: Device, seed: &str| Device::on(seed, &clock, d.storage, d.secure);
    let (mut phone, mut laptop) = (restart(phone, "phone2"), restart(laptop, "laptop2"));
    clock.advance(3_600_000);
    phone
        .core
        .delete_message(&phone.message_id("old 2"), false)
        .unwrap();
    for _ in 0..8 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    // At most one snapshot every six hours for deletions: the new one waits (the log is not pruned again).
    let grown = phone.core.sync_log_len();
    assert!(grown > pruned, "{grown} after {pruned}");
    clock.advance(6 * 3_600_000);
    for _ in 0..8 {
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(phone.core.sync_log_len() < grown);
}

#[test]
fn old_files_no_device_holds_are_asked_for_in_steps_and_not_again_every_minute() {
    use privcord_domain::message::{ChatMessage, DeliveryState, MessageKind, TransportKind};
    use privcord_domain::ConversationId;
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // Sixty file messages whose bytes no device of the account holds.
    let me = laptop.core.own_uid().unwrap().clone();
    let rows: Vec<StorageOp> = (0..60)
        .map(|i| {
            let id = MessageId::new(format!("lost-file-{i:03}")).unwrap();
            StorageOp::InsertMessage(privcord_ports::StoredMessage {
                conversation: ConversationId::Direct(me.clone()),
                message: ChatMessage {
                    message_id: id.clone(),
                    client_message_id: id,
                    sender_id: me.clone(),
                    text: format!("f{i}.jpg"),
                    client_created_at: 1_600_000_000_000 + i,
                    kind: MessageKind::File,
                    transport: TransportKind::P2p,
                    delivery_state: DeliveryState::Sent,
                    reply_to: None,
                    read_at: None,
                },
            })
        })
        .collect();
    laptop.storage.apply(&rows).unwrap();
    // The next look through the history is due.
    clock.advance(7 * 3600 * 1000);
    let mut puts = Vec::new();
    for _ in 0..6 {
        laptop.core.tick();
        let n = laptop
            .transport
            .drain_signals()
            .into_iter()
            .filter(|op| matches!(op, SignalOp::Put { .. }))
            .count();
        puts.push(n);
        clock.advance(61_000);
    }
    let total: usize = puts.iter().sum();
    assert!(
        total < 80,
        "the sixty files are asked for once each, not fifty every minute: {puts:?}"
    );
}

#[test]
fn a_forked_list_is_kept_once_however_many_posts_carry_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    // A tablet restored from the phrase starts a list of its own and says hello many times, on a relay where it never
    // sees the others' posts (so it does not merge the two lists yet).
    let mut other_relay = Relay::default();
    let mut tablet = Device::new("tablet", &clock);
    tablet.core.recover_identity(&phrase, "").unwrap();
    for _ in 0..8 {
        tablet.online(&mut other_relay);
        clock.advance(11 * 60 * 1000);
    }
    // The laptop (no account key: it cannot merge the two lists) reads every one of those hellos at once.
    laptop.read.clear();
    laptop.online(&mut other_relay);
    let lists: Vec<String> = laptop
        .storage
        .kv("sync.lists")
        .unwrap()
        .map(|b| serde_json::from_slice(&b).unwrap())
        .unwrap_or_default();
    assert!(!lists.is_empty(), "the tablet's list was vouched for");
    let unique: BTreeSet<&String> = lists.iter().collect();
    assert_eq!(unique.len(), lists.len(), "each list is kept once");
}

#[test]
fn a_removal_asked_for_while_a_disk_write_failed_is_written_on_the_next_tick() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    // The write of the request fails once; nothing else is written afterwards.
    phone.storage.fail_next_applies(1);
    phone.core.request_device_removal(&laptop_id).unwrap();
    assert!(phone.core.pending_removals().is_empty());
    for _ in 0..2 {
        clock.advance(2_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert_eq!(
        phone
            .core
            .pending_removals()
            .into_iter()
            .map(|(d, _)| d)
            .collect::<Vec<_>>(),
        vec![laptop_id.clone()],
        "the request is written once the disk works again"
    );
    assert!(
        laptop
            .core
            .pending_removals()
            .iter()
            .any(|(d, _)| d == &laptop_id),
        "and every device shows it"
    );
}

#[test]
fn a_group_made_just_before_the_app_was_closed_still_reaches_the_linked_device() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let gid = phone.core.create_group("Trip", &[]).unwrap();
    // Closed before its next tick put the change in the sync log; started again.
    let mut phone = Device::on(
        "phone-2",
        &clock,
        phone.storage.clone(),
        phone.secure.clone(),
    );
    for _ in 0..3 {
        clock.advance(2_000);
        phone.online(&mut relay);
        laptop.online(&mut relay);
    }
    assert!(
        laptop
            .core
            .snapshot()
            .groups
            .iter()
            .any(|g| g.group_id == gid),
        "the group reaches the laptop"
    );
}

#[test]
fn cancelling_an_unwritten_device_removal_does_not_resurrect_it_on_tick() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    for _ in 0..2 {
        laptop.online(&mut relay);
        phone.online(&mut relay);
    }
    let laptop_id = laptop.core.this_device_id().unwrap().to_owned();
    phone.storage.fail_next_applies(1);
    phone.core.request_device_removal(&laptop_id).unwrap();
    assert!(phone.core.pending_removals().is_empty());
    phone.core.cancel_device_removal(&laptop_id).unwrap();
    clock.advance(2_000);
    phone.online(&mut relay);
    laptop.online(&mut relay);
    assert!(phone.core.pending_removals().is_empty());
    assert!(laptop.core.pending_removals().is_empty());
}

#[test]
fn a_phrase_holding_device_does_not_overwrite_its_signed_revocation_on_restart() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_id = phone.core.this_device_id().unwrap().to_owned();
    laptop
        .core
        .remove_device_now(&phone_id, &phrase, "")
        .unwrap();
    let revoked = laptop.core.device_list().unwrap().to_json();
    // Simulate a crash just after the signed list was persisted, before the
    // next engine tick erased the old phrase-holding installation.
    phone
        .storage
        .apply(&[StorageOp::SetKv {
            key: "devices.list".into(),
            value: revoked.as_bytes().to_vec(),
        }])
        .unwrap();
    let mut restarted = Device::on(
        "restarted",
        &clock,
        phone.storage.clone(),
        phone.secure.clone(),
    );
    assert!(!restarted
        .core
        .device_list()
        .unwrap()
        .get(&phone_id)
        .unwrap()
        .active());
    assert_eq!(
        restarted.storage.kv("devices.list").unwrap().unwrap(),
        revoked.into_bytes()
    );
    restarted.core.tick();
    assert!(restarted.core.own_uid().is_none());
}

#[test]
fn a_revoked_device_retries_a_failed_local_erase_before_resuming_work() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut relay = Relay::default();
    let mut phone = Device::new("phone", &clock);
    let phrase = phone.core.create_identity().unwrap();
    let mut laptop = link_laptop(&mut phone, &mut relay, &clock);
    let phone_id = phone.core.this_device_id().unwrap().to_owned();
    laptop
        .core
        .remove_device_now(&phone_id, &phrase, "")
        .unwrap();
    let revoked = laptop.core.device_list().unwrap().to_json();
    phone
        .storage
        .apply(&[StorageOp::SetKv {
            key: "devices.list".into(),
            value: revoked.into_bytes(),
        }])
        .unwrap();
    let mut restarted = Device::on(
        "restarted",
        &clock,
        phone.storage.clone(),
        phone.secure.clone(),
    );
    restarted.storage.fail_next_applies(100);
    restarted.core.tick();
    assert!(restarted.storage.kv("devices.list").unwrap().is_some());
    restarted.storage.fail_next_applies(0);
    restarted.core.tick();
    assert!(restarted.storage.kv("devices.list").unwrap().is_none());
    assert!(restarted.core.own_uid().is_none());
}
