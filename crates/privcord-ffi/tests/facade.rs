//! The facade, driven the way Kotlin will drive it: through callbacks and plain data only.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_ffi::*;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Default)]
struct FakeKeystore(Mutex<Option<Vec<u8>>>, Mutex<Option<Vec<u8>>>);
impl SecureStoreCallbacks for FakeKeystore {
    fn load_identity(&self) -> Option<Vec<u8>> {
        self.0.lock().unwrap().clone()
    }
    fn save_identity(&self, secrets: Vec<u8>) -> bool {
        *self.0.lock().unwrap() = Some(secrets);
        true
    }
    fn delete_identity(&self) {
        *self.0.lock().unwrap() = None;
    }
    // Keeps the database key the engine generates, in this store's own slot (like the OS key store would).
    fn load_database_key(&self) -> DatabaseKeyRead {
        match self.1.lock().unwrap().clone() {
            Some(key) => DatabaseKeyRead::Found { key },
            None => DatabaseKeyRead::Missing,
        }
    }
    fn save_database_key(&self, key: Vec<u8>) -> bool {
        *self.1.lock().unwrap() = Some(key);
        true
    }
}

#[derive(Default)]
struct ProfileKeystore(Mutex<std::collections::BTreeMap<String, Arc<FakeKeystore>>>);

impl ProfileKeystore {
    fn slot(&self, namespace: String) -> Arc<FakeKeystore> {
        self.0.lock().unwrap().entry(namespace).or_default().clone()
    }
}

impl PrivateProfileSecureStoreCallbacks for ProfileKeystore {
    fn load_identity(&self, namespace: String) -> Option<Vec<u8>> {
        self.slot(namespace).load_identity()
    }

    fn save_identity(&self, namespace: String, secrets: Vec<u8>) -> bool {
        self.slot(namespace).save_identity(secrets)
    }

    fn delete_identity(&self, namespace: String) {
        self.slot(namespace).delete_identity();
    }

    fn load_database_key(&self, namespace: String) -> DatabaseKeyRead {
        self.slot(namespace).load_database_key()
    }

    fn save_database_key(&self, namespace: String, key: Vec<u8>) -> bool {
        self.slot(namespace).save_database_key(key)
    }
}

#[test]
fn private_profile_restart_keeps_identity_and_outbox_in_their_own_scope() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_string_lossy().into_owned();
    let keys = Arc::new(ProfileKeystore::default());
    let first = format!("private-v1-{}", "a1".repeat(32));
    let second = format!("private-v1-{}", "b2".repeat(32));
    let open = |namespace: &str| {
        PrivcordEngine::start_offline_private_profile(root.clone(), namespace.into(), keys.clone())
    };
    assert!(matches!(open("../invalid"), Err(FfiError::InvalidArgument)));
    assert!(keys.0.lock().unwrap().is_empty());

    let public = PrivcordEngine::start(
        dir.path().join("engine.db").to_string_lossy().into_owned(),
        "duo".into(),
        Arc::new(FakeKeystore::default()),
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    )
    .unwrap();
    public.create_identity().unwrap();
    let card = public.own_card(Some("Peer".into())).unwrap();
    let profile = open(&first).unwrap();
    assert!(matches!(open(&first), Err(FfiError::Busy)));
    profile.create_identity().unwrap();
    let peer = profile.add_contact(card, true).unwrap();
    profile
        .send_message(peer, "only the first profile can see this".into(), None)
        .unwrap();
    let before = profile.snapshot().unwrap();
    assert_eq!(before.queued, 1);
    assert_eq!(public.snapshot().unwrap().queued, 0);

    let other = open(&second).unwrap();
    other.create_identity().unwrap();
    let separate = other.snapshot().unwrap();
    assert_ne!(before.own_uid, separate.own_uid);
    assert_eq!(separate.queued, 0);
    assert!(separate.conversations.is_empty());
    assert_ne!(
        keys.load_database_key(first.clone()),
        keys.load_database_key(second.clone()),
    );
    profile.shutdown().unwrap();
    drop(profile);
    let restarted = open(&first).unwrap();
    let after = restarted.snapshot().unwrap();
    assert_eq!(before.own_uid, after.own_uid);
    assert_eq!(after.queued, 1);
    assert_eq!(
        after.conversations[0].messages[0].text,
        "only the first profile can see this"
    );
    restarted.shutdown().unwrap();
    drop(restarted);

    let db = dir
        .path()
        .join("private-profiles")
        .join(format!("{first}.db"));
    let saved = std::fs::read(&db).unwrap();
    assert!(!saved.starts_with(b"SQLite format 3"));
    let slot = keys.slot(first.clone());
    let correct_key = slot.1.lock().unwrap().take().unwrap();
    assert!(matches!(open(&first), Err(FfiError::SecureStorage)));
    assert!(slot.1.lock().unwrap().is_none());
    assert_eq!(std::fs::read(&db).unwrap(), saved);
    assert!(slot.save_database_key(vec![0xff; 32]));
    assert!(matches!(open(&first), Err(FfiError::Storage)));
    assert_eq!(std::fs::read(&db).unwrap(), saved);
    assert!(slot.save_database_key(correct_key));
    assert_eq!(open(&first).unwrap().snapshot().unwrap().queued, 1);
}

/// Captures outbound relay blobs without opening a second profile on the same
/// platform. The other device in the test uses the ordinary engine with its
/// own database and the same conversation context.
struct ProfileRelayWire {
    namespace: String,
    online: std::sync::atomic::AtomicBool,
    blobs: Mutex<Vec<(String, String, SignalKind)>>,
}

impl ProfileRelayWire {
    fn new(namespace: &str, online: bool) -> Self {
        Self {
            namespace: namespace.into(),
            online: online.into(),
            blobs: Mutex::default(),
        }
    }

    fn take(&self) -> Vec<(String, String, SignalKind)> {
        std::mem::take(&mut *self.blobs.lock().unwrap())
    }
}

impl PrivateRelayCallbacks for ProfileRelayWire {
    fn available(&self, namespace: String) -> bool {
        assert_eq!(namespace, self.namespace);
        self.online.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn subscribe(&self, namespace: String, _mailbox: String) -> bool {
        self.available(namespace)
    }

    fn unsubscribe(&self, namespace: String, _mailbox: String) {
        assert_eq!(namespace, self.namespace);
    }

    fn publish(
        &self,
        namespace: String,
        mailbox: String,
        blob: String,
        kind: SignalKind,
        _ttl: u32,
    ) -> bool {
        if !self.available(namespace) {
            return false;
        }
        self.blobs.lock().unwrap().push((mailbox, blob, kind));
        true
    }
}

impl TransportCallbacks for ProfileRelayWire {
    fn send(&self, _peer: String, _frame: String) -> bool {
        false
    }
    fn send_raw(&self, _link: String, _frame: String) -> bool {
        false
    }
    fn close(&self, _peer: String) {}
    fn signal_available(&self) -> bool {
        self.available(self.namespace.clone())
    }
    fn signal_subscribe(&self, mailbox: String) -> bool {
        self.subscribe(self.namespace.clone(), mailbox)
    }
    fn signal_unsubscribe(&self, mailbox: String) {
        self.unsubscribe(self.namespace.clone(), mailbox);
    }
    fn signal_put(&self, mailbox: String, blob: String, kind: SignalKind, ttl: u32) -> bool {
        self.publish(self.namespace.clone(), mailbox, blob, kind, ttl)
    }
}

#[test]
fn private_relay_resumes_the_isolated_outbox_and_rejects_other_ingress() {
    use std::{
        sync::atomic::Ordering,
        time::{Duration, Instant},
    };

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_string_lossy().into_owned();
    // A signed capability reply from a disposable native PrivCord relay.
    let proof = |network: &str| PrivateProfileProof {
        anchor_key: "df77aba8183140907fcc9b0beb39b55b65eda03fe809487586a897d61a7a7c4f".into(),
        network: network.into(),
        challenge: "294a39cac40c4883a8db269f396b0a1f".into(),
        signed_capabilities: include_str!("fixtures/private-relay-proof.json").into(),
    };
    let provisioned = proof("orchard");
    let namespace = server_verify_private_profile(
        provisioned.anchor_key.clone(),
        provisioned.challenge.clone(),
        provisioned.network.clone(),
        provisioned.signed_capabilities.clone(),
    )
    .unwrap();
    let other_scope = format!("private-v1-{}", "d4".repeat(32));
    let relay = Arc::new(ProfileRelayWire::new(&namespace, false));
    let peer_relay = Arc::new(ProfileRelayWire::new(&namespace, true));
    let keys = Arc::new(ProfileKeystore::default());
    assert!(matches!(
        PrivcordEngine::start_private_relay_profile(
            root.clone(),
            proof("harbor"),
            keys.clone(),
            relay.clone(),
            Arc::new(Bell::default()),
        ),
        Err(FfiError::InvalidArgument)
    ));
    assert!(!dir.path().join("private-profiles").exists());
    let local = PrivcordEngine::start_offline_private_profile(
        root.clone(),
        namespace.clone(),
        keys.clone(),
    )
    .unwrap();
    let peer = PrivcordEngine::start(
        dir.path()
            .join("other-device.db")
            .to_string_lossy()
            .into_owned(),
        namespace.clone(),
        Arc::new(FakeKeystore::default()),
        peer_relay.clone(),
        Arc::new(Bell::default()),
    )
    .unwrap();
    peer.create_identity().unwrap();
    local.create_identity().unwrap();
    let peer_id = local
        .add_contact(peer.own_card(Some("Peer".into())).unwrap(), true)
        .unwrap();
    peer.add_contact(local.own_card(Some("Local".into())).unwrap(), true)
        .unwrap();
    local.set_store_forward(true).unwrap();
    let text = "The isolated relay resumed this message";
    let message = local
        .send_message(peer_id.clone(), text.into(), None)
        .unwrap();
    assert_eq!(local.snapshot().unwrap().queued, 1);
    local.shutdown().unwrap();
    drop(local);

    let bell = Arc::new(Bell::default());
    let local =
        PrivcordEngine::start_private_relay_profile(root, provisioned, keys, relay.clone(), bell)
            .unwrap();
    assert_eq!(local.snapshot().unwrap().queued, 1);
    assert!(relay.take().is_empty());
    assert!(local.join_channel("general".into()).is_err());
    assert!(local
        .send_channel_message("general".into(), "blocked".into())
        .is_err());
    assert!(local.mesh_link_up("mesh".into()).is_err());
    assert!(local.mesh_frame("mesh".into(), "blocked".into()).is_err());
    assert!(local
        .link_up(peer_id.clone(), PathKind::DirectNat, LinkKind::Encrypted)
        .is_err());
    assert!(local
        .frame_received(peer_id.clone(), "blocked".into())
        .is_err());
    assert!(local
        .send_signal(peer_id, SignalKindDto::Offer, Some("blocked SDP".into()))
        .is_err());

    relay.online.store(true, Ordering::SeqCst);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        for (mailbox, blob, kind) in relay.take() {
            assert_eq!(kind, SignalKind::Stored);
            assert!(!blob.contains(text));
            assert!(peer
                .private_relay_blob(namespace.clone(), mailbox.clone(), blob.clone())
                .is_err());
            peer.signal_blob(mailbox, blob).unwrap();
        }
        for (mailbox, blob, _) in peer_relay.take() {
            assert!(local.signal_blob(mailbox.clone(), blob.clone()).is_err());
            assert!(local
                .private_relay_blob(other_scope.clone(), mailbox.clone(), blob.clone())
                .is_err());
            local
                .private_relay_blob(namespace.clone(), mailbox, blob)
                .unwrap();
        }
        let snapshot = local.snapshot().unwrap();
        if snapshot.queued == 0 {
            let sent = snapshot
                .conversations
                .iter()
                .flat_map(|c| &c.messages)
                .find(|m| m.id == message)
                .unwrap();
            assert_eq!(sent.delivery, Delivery::Delivered);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the private relay did not deliver a receipt"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let received = peer.snapshot().unwrap();
    assert_eq!(
        received
            .conversations
            .iter()
            .flat_map(|c| &c.messages)
            .filter(|m| m.text == text)
            .count(),
        1
    );
    local.shutdown().unwrap();
    peer.shutdown().unwrap();
}

#[derive(Default)]
struct Wire {
    to: OnceLock<Arc<PrivcordEngine>>,
    me: OnceLock<String>,
}
impl TransportCallbacks for Wire {
    fn send(&self, _peer: String, frame: String) -> bool {
        match (self.to.get(), self.me.get()) {
            (Some(to), Some(me)) => to.frame_received(me.clone(), frame).is_ok(),
            _ => false,
        }
    }
    fn send_raw(&self, _link: String, _frame: String) -> bool {
        false
    }
    fn close(&self, _peer: String) {}
    fn signal_available(&self) -> bool {
        false
    }
    fn signal_subscribe(&self, _mailbox: String) -> bool {
        false
    }
    fn signal_unsubscribe(&self, _mailbox: String) {}
    fn signal_put(
        &self,
        _mailbox: String,
        _blob: String,
        _kind: SignalKind,
        _ttl_sec: u32,
    ) -> bool {
        false
    }
}

/// A radio for the mesh test: each engine knows its neighbours by name and delivers straight into them.
#[derive(Default)]
struct MeshWire {
    name: OnceLock<String>,
    peers: Mutex<std::collections::HashMap<String, Arc<PrivcordEngine>>>,
}
impl TransportCallbacks for MeshWire {
    fn send(&self, _peer: String, _frame: String) -> bool {
        false
    }
    fn send_raw(&self, link: String, frame: String) -> bool {
        let peer = self.peers.lock().unwrap().get(&link).cloned();
        match (peer, self.name.get()) {
            (Some(p), Some(me)) => p.mesh_frame(me.clone(), frame).is_ok(),
            _ => false,
        }
    }
    fn close(&self, _peer: String) {}
    fn signal_available(&self) -> bool {
        false
    }
    fn signal_subscribe(&self, _mailbox: String) -> bool {
        false
    }
    fn signal_unsubscribe(&self, _mailbox: String) {}
    fn signal_put(
        &self,
        _mailbox: String,
        _blob: String,
        _kind: SignalKind,
        _ttl_sec: u32,
    ) -> bool {
        false
    }
}

#[derive(Default)]
struct Bell(Mutex<Vec<(String, String, String)>>);
impl NotifierCallbacks for Bell {
    fn message_received(
        &self,
        conversation: String,
        sender: String,
        preview: String,
        _silent: bool,
    ) {
        self.0.lock().unwrap().push((conversation, sender, preview));
    }
}

fn start<T: TransportCallbacks + 'static>(
    dir: &std::path::Path,
    name: &str,
    keystore: Arc<FakeKeystore>,
    wire: Arc<T>,
    bell: Arc<Bell>,
) -> Arc<PrivcordEngine> {
    PrivcordEngine::start(
        dir.join(name).to_string_lossy().into_owned(),
        "duo".into(),
        keystore,
        wire,
        bell,
    )
    .unwrap()
}

#[test]
fn android_chat_windows_only_load_history_for_the_selected_chat() {
    let dir = tempfile::tempdir().unwrap();
    let device = |name| {
        start(
            dir.path(),
            name,
            Arc::new(FakeKeystore::default()),
            Arc::new(Wire::default()),
            Arc::new(Bell::default()),
        )
    };
    let a = device("window-a.db");
    let b = device("window-b.db");
    a.create_identity().unwrap();
    b.create_identity().unwrap();
    let own = a.snapshot_recent(0).unwrap().own_uid.unwrap();
    let friend = a
        .add_contact(b.own_card(Some("Bob".into())).unwrap(), true)
        .unwrap();
    a.send_message(own.clone(), "old note".into(), None)
        .unwrap();
    // Chat ordering uses the sender's millisecond timestamp, then message ID.
    // This test is about paging, not the deterministic tie-break for two
    // messages created in the same millisecond.
    std::thread::sleep(std::time::Duration::from_millis(10));
    a.send_message(own.clone(), "new note".into(), None)
        .unwrap();
    a.send_message(friend.clone(), "hello friend".into(), None)
        .unwrap();

    let home = a.chat_window(None, 1, Default::default()).unwrap();
    assert_eq!(home.snapshot.conversations.len(), 2);
    assert!(home
        .snapshot
        .conversations
        .iter()
        .all(|chat| chat.messages.is_empty() && chat.last.is_some()));
    let selected = a.chat_window(Some(own.clone()), 1, home.versions).unwrap();
    assert_eq!(selected.snapshot.conversations.len(), 1);
    assert_eq!(
        selected.snapshot.conversations[0].messages[0].text,
        "new note"
    );
    assert!(selected
        .snapshot
        .older
        .iter()
        .any(|chat| chat.conversation == own && chat.count == 1));
    let unchanged = a
        .chat_window(Some(own.clone()), 1, selected.versions)
        .unwrap();
    assert!(unchanged.snapshot.conversations.is_empty());
    let more = a
        .chat_window(Some(own.clone()), 2, unchanged.versions)
        .unwrap();
    assert_eq!(more.snapshot.conversations[0].messages.len(), 2);
    let switched = a
        .chat_window(Some(friend.clone()), 1, more.versions)
        .unwrap();
    assert!(switched
        .snapshot
        .conversations
        .iter()
        .any(|chat| chat.id == own && chat.messages.is_empty()));
    assert!(switched
        .snapshot
        .conversations
        .iter()
        .any(|chat| chat.id == friend && chat.messages.len() == 1));
    a.shutdown().unwrap();
    b.shutdown().unwrap();
}

#[test]
fn the_facade_runs_a_whole_conversation_with_plain_data() {
    let dir = tempfile::tempdir().unwrap();
    let (wa, wb) = (Arc::new(Wire::default()), Arc::new(Wire::default()));
    let (ka, kb) = (
        Arc::new(FakeKeystore::default()),
        Arc::new(FakeKeystore::default()),
    );
    let bell = Arc::new(Bell::default());
    let a = start(
        dir.path(),
        "a.db",
        ka.clone(),
        wa.clone(),
        Arc::new(Bell::default()),
    );
    let b = start(dir.path(), "b.db", kb, wb.clone(), bell.clone());

    let phrase = a.create_identity().unwrap();
    assert_eq!(phrase.split(' ').count(), 12);
    b.create_identity().unwrap();
    let (au, bu) = (
        a.snapshot().unwrap().own_uid.unwrap(),
        b.snapshot().unwrap().own_uid.unwrap(),
    );
    wa.to.set(b.clone()).unwrap();
    wa.me.set(au.clone()).unwrap();
    wb.to.set(a.clone()).unwrap();
    wb.me.set(bu.clone()).unwrap();

    assert_eq!(
        a.add_contact(b.own_card(Some("Bob".into())).unwrap(), true)
            .unwrap(),
        bu
    );
    assert_eq!(
        b.add_contact(a.own_card(Some("Alice".into())).unwrap(), true)
            .unwrap(),
        au
    );
    a.link_up(bu.clone(), PathKind::Bluetooth, LinkKind::Open)
        .unwrap();
    b.link_up(au.clone(), PathKind::Bluetooth, LinkKind::Open)
        .unwrap();
    let up = |e: &PrivcordEngine, who: &str| {
        for _ in 0..200 {
            if matches!(
                e.snapshot()
                    .unwrap()
                    .contacts
                    .iter()
                    .find(|c| c.uid == who)
                    .map(|c| c.link.clone()),
                Some(LinkState::Connected {
                    path: PathKind::Bluetooth
                })
            ) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    };
    assert!(up(&a, &bu) && up(&b, &au));

    let id = a
        .send_message(bu.clone(), "hello over the facade".into(), None)
        .unwrap();
    for _ in 0..200 {
        let snap = a.snapshot().unwrap();
        if snap
            .conversations
            .iter()
            .flat_map(|c| &c.messages)
            .any(|m| m.id == id && m.delivery == Delivery::Delivered)
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let got = b.snapshot().unwrap();
    assert_eq!(
        got.conversations[0].messages[0].text,
        "hello over the facade"
    );
    assert_eq!(bell.0.lock().unwrap()[0].2, "hello over the facade");

    // A windowed snapshot leaves the history out and says how much; a page brings it back.
    let recent = b.snapshot_recent(0).unwrap();
    assert!(recent.conversations.iter().all(|c| c.messages.is_empty()));
    assert_eq!(recent.older.len(), 1);
    assert_eq!(recent.older[0].count, 1);
    let page = b
        .messages_before(recent.older[0].conversation.clone(), None, 10)
        .unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].text, "hello over the facade");
    assert!(!page.more);

    // Events come out in order and end with ShutDown.
    let mut saw_connected = false;
    while let Some(e) = a.next_event(0) {
        saw_connected |= matches!(
            e,
            EventDto::PeerStateChanged {
                link: LinkState::Connected { .. },
                ..
            }
        );
    }
    assert!(saw_connected);
    a.shutdown().unwrap();
    a.shutdown().unwrap();
    assert_eq!(a.snapshot().unwrap_err(), FfiError::ShuttingDown);
    b.shutdown().unwrap();

    // The identity lives in the platform's secure store only; a restart finds the same person.
    let again = start(
        dir.path(),
        "a.db",
        ka.clone(),
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    );
    assert_eq!(
        again.snapshot().unwrap().own_uid.as_deref(),
        Some(au.as_str())
    );
    assert_eq!(again.snapshot().unwrap().conversations[0].messages.len(), 1);
    again.shutdown().unwrap();
    assert_eq!(ka.0.lock().unwrap().as_ref().map(Vec::len), Some(64));
}

#[test]
fn bad_input_gives_stable_codes() {
    let dir = tempfile::tempdir().unwrap();
    let e = start(
        dir.path(),
        "x.db",
        Arc::new(FakeKeystore::default()),
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    );
    assert_eq!(e.own_card(None).unwrap_err(), FfiError::NoIdentity);
    assert_eq!(
        e.recover_identity("nonsense".into(), String::new())
            .unwrap_err(),
        FfiError::InvalidPhrase
    );
    e.create_identity().unwrap();
    assert_eq!(
        e.add_contact("nope".into(), true).unwrap_err(),
        FfiError::InvalidCard
    );
    assert_eq!(
        e.send_message("not-a-contact".into(), "hi".into(), None)
            .unwrap_err(),
        FfiError::UnknownContact
    );
    assert_eq!(
        e.send_message(String::new(), "hi".into(), None)
            .unwrap_err(),
        FfiError::InvalidArgument
    );
    // A wrong-size secret from the platform store is refused rather than trusted.
    let bad = Arc::new(FakeKeystore::default());
    *bad.0.lock().unwrap() = Some(vec![1, 2, 3]);
    assert!(PrivcordEngine::start(
        dir.path().join("y.db").to_string_lossy().into_owned(),
        "duo".into(),
        bad,
        Arc::new(Wire::default()),
        Arc::new(Bell::default())
    )
    .is_err());
    e.shutdown().unwrap();
}

#[test]
fn a_channel_message_crosses_the_mesh_over_two_hops_and_a_stranger_in_the_middle_only_relays() {
    let dir = tempfile::tempdir().unwrap();
    let mk = |name: &str| {
        let wire = Arc::new(MeshWire::default());
        wire.name.set(name.to_owned()).unwrap();
        let e = start(
            dir.path(),
            &format!("{name}.db"),
            Arc::new(FakeKeystore::default()),
            wire.clone(),
            Arc::new(Bell::default()),
        );
        e.create_identity().unwrap();
        (e, wire)
    };
    let ((a, wa), (b, wb), (c, wc)) = (mk("a"), mk("b"), mk("c"));
    wa.peers.lock().unwrap().insert("b".into(), b.clone());
    wb.peers.lock().unwrap().insert("a".into(), a.clone());
    wb.peers.lock().unwrap().insert("c".into(), c.clone());
    wc.peers.lock().unwrap().insert("b".into(), b.clone());
    // A and C joined; B never did and cannot read it, yet it must relay.
    assert_eq!(
        a.join_channel("  #General Chat ".into()).unwrap(),
        "general-chat"
    );
    c.join_channel("general-chat".into()).unwrap();
    assert_eq!(
        a.join_channel("###".into()).unwrap_err(),
        FfiError::BadChannel
    );
    assert_eq!(
        b.send_channel_message("general-chat".into(), "x".into())
            .unwrap_err(),
        FfiError::NotJoined
    );
    a.mesh_link_up("b".into()).unwrap();
    b.mesh_link_up("a".into()).unwrap();
    b.mesh_link_up("c".into()).unwrap();
    c.mesh_link_up("b".into()).unwrap();

    a.send_channel_message("general-chat".into(), "anyone near?".into())
        .unwrap();
    let mut got = None;
    for _ in 0..300 {
        let snap = c.snapshot().unwrap();
        got = snap
            .conversations
            .iter()
            .find(|v| v.id == "chan:general-chat")
            .and_then(|v| v.messages.first().cloned());
        if got.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let got = got.expect("C received the message across two hops");
    assert_eq!(got.text, "anyone near?");
    assert_eq!(got.sender, a.snapshot().unwrap().own_uid.unwrap());
    assert!(
        b.snapshot().unwrap().conversations.is_empty(),
        "the relay stored nothing"
    );
    assert_eq!(c.snapshot().unwrap().channels, ["general-chat"]);
    for e in [a, b, c] {
        e.shutdown().unwrap();
    }
}

#[test]
fn the_on_device_self_test_passes_here_too() {
    assert_eq!(self_test(), "ok");
    assert!(!core_version().is_empty());
}

/// A key store that is there but locked: it can neither read nor write.
struct LockedKeystore;
impl SecureStoreCallbacks for LockedKeystore {
    fn load_identity(&self) -> Option<Vec<u8>> {
        None
    }
    fn save_identity(&self, _secrets: Vec<u8>) -> bool {
        false
    }
    fn delete_identity(&self) {}
    fn load_database_key(&self) -> DatabaseKeyRead {
        DatabaseKeyRead::Unavailable
    }
    fn save_database_key(&self, _key: Vec<u8>) -> bool {
        false
    }
}

#[test]
fn a_locked_key_store_does_not_set_the_database_aside() {
    let dir = tempfile::tempdir().unwrap();
    let keystore = Arc::new(FakeKeystore::default());
    let e = start(
        dir.path(),
        "z.db",
        keystore.clone(),
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    );
    e.create_identity().unwrap();
    e.shutdown().unwrap();
    drop(e);
    let path = dir.path().join("z.db").to_string_lossy().into_owned();
    assert_eq!(
        PrivcordEngine::start(
            path.clone(),
            "duo".into(),
            Arc::new(LockedKeystore),
            Arc::new(Wire::default()),
            Arc::new(Bell::default())
        )
        .unwrap_err(),
        FfiError::SecureStorage
    );
    for entry in std::fs::read_dir(dir.path()).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!name.contains(".unreadable-"), "{name} was set aside");
    }
    // Once the store is unlocked again, the same database opens with its own key.
    let e = PrivcordEngine::start(
        path,
        "duo".into(),
        keystore,
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    )
    .unwrap();
    assert!(e.own_card(None).is_ok());
    e.shutdown().unwrap();
}

/// Reading fails for a moment but saving works: the old code took the failed read as "no key" and replaced the real one.
struct FlakyRead(Arc<FakeKeystore>);
impl SecureStoreCallbacks for FlakyRead {
    fn load_identity(&self) -> Option<Vec<u8>> {
        self.0.load_identity()
    }
    fn save_identity(&self, secrets: Vec<u8>) -> bool {
        self.0.save_identity(secrets)
    }
    fn delete_identity(&self) {}
    fn load_database_key(&self) -> DatabaseKeyRead {
        DatabaseKeyRead::Unavailable
    }
    fn save_database_key(&self, key: Vec<u8>) -> bool {
        self.0.save_database_key(key)
    }
}

#[test]
fn a_key_store_that_cannot_read_right_now_never_gets_a_new_key() {
    let dir = tempfile::tempdir().unwrap();
    let keystore = Arc::new(FakeKeystore::default());
    let e = start(
        dir.path(),
        "f.db",
        keystore.clone(),
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    );
    e.create_identity().unwrap();
    e.shutdown().unwrap();
    drop(e);
    let before = keystore.1.lock().unwrap().clone();
    let path = dir.path().join("f.db").to_string_lossy().into_owned();
    assert_eq!(
        PrivcordEngine::start(
            path.clone(),
            "duo".into(),
            Arc::new(FlakyRead(keystore.clone())),
            Arc::new(Wire::default()),
            Arc::new(Bell::default())
        )
        .unwrap_err(),
        FfiError::SecureStorage
    );
    assert_eq!(
        *keystore.1.lock().unwrap(),
        before,
        "the real key was replaced"
    );
    let e = PrivcordEngine::start(
        path,
        "duo".into(),
        keystore,
        Arc::new(Wire::default()),
        Arc::new(Bell::default()),
    )
    .unwrap();
    assert!(e.own_card(None).is_ok());
    e.shutdown().unwrap();
}
