#![allow(clippy::unwrap_used)]

use std::{
    collections::{HashSet, VecDeque},
    sync::{
        atomic::{AtomicUsize, Ordering::Relaxed},
        Arc, Mutex,
    },
};

use privcord_crypto::bitchat::PublicSender;
use privcord_domain::interoperability::{
    Capability, Content, Destination, Encryption, InteroperableMessage, Protocol,
    ProtocolConversation, ProtocolIdentity,
};
use privcord_domain::{ConversationId, MessageId};
use privcord_engine::interoperability::bitchat::{BitChatAdapter, PublicTransport, PUBLIC_ROOM};
use privcord_engine::interoperability::{Adapter, AdapterError, AdapterState, ProtocolManager};
use privcord_ports::testing::FakeClock;

#[derive(Default)]
struct Calls {
    starts: AtomicUsize,
    stops: AtomicUsize,
    sends: AtomicUsize,
}

struct TestAdapter {
    protocol: Protocol,
    calls: Arc<Calls>,
    fail_start: bool,
    incoming: Vec<InteroperableMessage>,
}

impl Adapter for TestAdapter {
    fn protocol(&self) -> Protocol {
        self.protocol
    }

    fn state(&self) -> AdapterState {
        AdapterState::Ready
    }

    fn start(&mut self) -> Result<(), AdapterError> {
        self.calls.starts.fetch_add(1, Relaxed);
        if self.fail_start {
            Err(AdapterError::Unavailable)
        } else {
            Ok(())
        }
    }

    fn stop(&mut self) {
        self.calls.stops.fetch_add(1, Relaxed);
    }

    fn discover(&mut self) -> Result<Vec<ProtocolIdentity>, AdapterError> {
        Ok(vec![ProtocolIdentity {
            protocol: self.protocol,
            address: "peer".into(),
        }])
    }

    fn capabilities(&self, _: &Destination) -> HashSet<Capability> {
        HashSet::from([Capability::PublicText])
    }

    fn send_text(&mut self, _: &Destination, _: &str, _: Encryption) -> Result<(), AdapterError> {
        self.calls.sends.fetch_add(1, Relaxed);
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<InteroperableMessage>, AdapterError> {
        Ok(std::mem::take(&mut self.incoming))
    }
}

fn register(manager: &mut ProtocolManager, protocol: Protocol, fail_start: bool) -> Arc<Calls> {
    let calls = Arc::new(Calls::default());
    manager
        .register(Box::new(TestAdapter {
            protocol,
            calls: Arc::clone(&calls),
            fail_start,
            incoming: Vec::new(),
        }))
        .unwrap();
    calls
}

#[test]
fn adapters_start_disabled_and_shutdown_is_independent() {
    let mut manager = ProtocolManager::default();
    let mesh = register(&mut manager, Protocol::BitChatMesh, false);
    let nostr = register(&mut manager, Protocol::Nostr, true);

    assert_eq!(
        manager.discover(Protocol::BitChatMesh),
        Err(AdapterError::Disabled)
    );
    manager.set_enabled(Protocol::BitChatMesh, true).unwrap();
    manager.set_enabled(Protocol::BitChatMesh, true).unwrap();
    assert_eq!(mesh.starts.load(Relaxed), 1);

    assert_eq!(
        manager.set_enabled(Protocol::Nostr, true),
        Err(AdapterError::Unavailable)
    );
    assert_eq!(nostr.stops.load(Relaxed), 1);
    assert_eq!(manager.state(Protocol::Nostr), Ok(AdapterState::Disabled));
    assert_eq!(manager.discover(Protocol::BitChatMesh).unwrap().len(), 1);

    manager.set_enabled(Protocol::BitChatMesh, false).unwrap();
    assert_eq!(
        manager.discover(Protocol::BitChatMesh),
        Err(AdapterError::Disabled)
    );
    drop(manager);
    assert_eq!(mesh.stops.load(Relaxed), 1);
}

#[test]
fn public_send_requires_explicit_protection_and_never_falls_back() {
    let mut manager = ProtocolManager::default();
    let mesh = register(&mut manager, Protocol::BitChatMesh, false);
    let nostr = register(&mut manager, Protocol::Nostr, false);
    manager.set_enabled(Protocol::BitChatMesh, true).unwrap();
    manager.set_enabled(Protocol::Nostr, true).unwrap();

    let room = Destination::PublicRoom {
        protocol: Protocol::BitChatMesh,
        address: "nearby".into(),
    };
    let peer = Destination::Peer(ProtocolIdentity {
        protocol: Protocol::BitChatMesh,
        address: "peer".into(),
    });
    let client_support = HashSet::from([Capability::PublicText, Capability::Files]);
    assert_eq!(
        manager.capabilities(&room, &client_support).unwrap(),
        HashSet::from([Capability::PublicText])
    );
    assert_eq!(
        manager.send_text(&room, "public", Encryption::EndToEnd),
        Err(AdapterError::ProtectionUnavailable)
    );
    assert_eq!(
        manager.send_text(&peer, "private", Encryption::EndToEnd),
        Err(AdapterError::Unsupported)
    );
    assert_eq!(
        manager.send_text(&peer, "private", Encryption::Public),
        Err(AdapterError::ProtectionUnavailable)
    );
    assert_eq!(mesh.sends.load(Relaxed), 0);

    manager
        .send_text(&room, "hello", Encryption::Public)
        .unwrap();
    assert_eq!(mesh.sends.load(Relaxed), 1);
    assert_eq!(nostr.sends.load(Relaxed), 0);
    drop(manager);
    assert_eq!(mesh.stops.load(Relaxed), 1);
    assert_eq!(nostr.stops.load(Relaxed), 1);
}

type WireQueue = Arc<Mutex<VecDeque<Vec<u8>>>>;

struct Radio {
    inbox: WireQueue,
    remote: WireQueue,
    remote_peer: Option<[u8; 8]>,
    online: bool,
}

impl PublicTransport for Radio {
    fn start(&mut self) -> Result<(), AdapterError> {
        self.online = true;
        Ok(())
    }

    fn stop(&mut self) {
        self.online = false;
        self.inbox.lock().unwrap().clear();
    }

    fn online(&self) -> bool {
        self.online
    }

    fn broadcast(&mut self, wire: &[u8]) -> Result<(), AdapterError> {
        assert!(self.online);
        assert!(matches!(wire.get(1), Some(1 | 2 | 0x25)));
        let mut remote = self.remote.lock().unwrap();
        remote.push_back(wire.to_vec());
        // A relayed copy can change the hop limit without changing the signed packet.
        let mut relayed = wire.to_vec();
        *relayed.get_mut(2).unwrap() = 3;
        remote.push_back(relayed);
        Ok(())
    }

    fn peer_link(&self, peer: [u8; 8]) -> Option<u64> {
        (self.online && self.remote_peer == Some(peer)).then_some(1)
    }

    fn unicast(&mut self, peer: [u8; 8], wire: &[u8]) -> Result<(), AdapterError> {
        if !self.online || self.remote_peer != Some(peer) {
            return Err(AdapterError::Unavailable);
        }
        assert!(matches!(wire.get(1), Some(0x10 | 0x11)));
        assert_eq!(wire.get(22..30), Some(peer.as_slice()));
        self.remote.lock().unwrap().push_back(wire.to_vec());
        Ok(())
    }

    fn try_receive(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
        Ok(self.inbox.lock().unwrap().pop_front())
    }
}

#[test]
fn bit_chat_adapter_exchanges_public_text_within_its_own_namespace() {
    let inbox_a = WireQueue::default();
    let inbox_b = WireQueue::default();
    let clock = FakeClock::at(1_700_000_000_000);
    let protocol = Protocol::BitChatMesh;
    let room = Destination::PublicRoom {
        protocol,
        address: PUBLIC_ROOM.into(),
    };
    let mut a = ProtocolManager::default();
    let mut b = ProtocolManager::default();
    for (manager, name, key, inbox, remote) in [
        (&mut a, "Alice", 1u8, inbox_a.clone(), inbox_b.clone()),
        (&mut b, "Bob", 2u8, inbox_b.clone(), inbox_a.clone()),
    ] {
        let sender = PublicSender::new(name.into(), [key; 32], &[key + 10; 32]).unwrap();
        manager
            .register(Box::new(BitChatAdapter::new(
                Box::new(Radio {
                    inbox,
                    remote,
                    remote_peer: None,
                    online: false,
                }),
                clock.clone(),
                sender,
            )))
            .unwrap();
    }
    assert_eq!(
        a.send_text(&room, "before opt-in", Encryption::Public),
        Err(AdapterError::Disabled)
    );
    a.set_enabled(protocol, true).unwrap();
    b.set_enabled(protocol, true).unwrap();
    assert_eq!(
        a.send_text(&room, "private", Encryption::EndToEnd),
        Err(AdapterError::ProtectionUnavailable)
    );
    let wrong_room = Destination::PublicRoom {
        protocol,
        address: "elsewhere".into(),
    };
    assert_eq!(
        a.send_text(&wrong_room, "wrong room", Encryption::Public),
        Err(AdapterError::Unsupported)
    );
    assert!(inbox_b.lock().unwrap().is_empty());
    a.send_text(&room, "hello", Encryption::Public).unwrap();
    a.send_text(&room, "hello", Encryption::Public).unwrap();
    let received = b.receive(protocol).unwrap();
    assert_eq!(received.len(), 2);
    let first = received.first().unwrap();
    assert_ne!(first.id, received.last().unwrap().id);
    assert_eq!(
        b.discover(protocol).unwrap().as_slice(),
        std::slice::from_ref(&first.sender)
    );
    for message in received {
        assert_eq!(message.content, Content::Text("hello".into()));
        assert_eq!(message.destination, room);
        assert_eq!(message.sender.protocol, protocol);
        assert_eq!(message.conversation.protocol, protocol);
        assert_eq!(message.encryption, Some(Encryption::Public));
        assert_eq!(
            message.transport,
            Some(privcord_domain::interoperability::Transport::Bluetooth)
        );
        assert!(message.delivery.is_none());
    }
    b.send_text(&room, "reply", Encryption::Public).unwrap();
    let received = a.receive(protocol).unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received.first().unwrap().content,
        Content::Text("reply".into())
    );
    b.set_enabled(protocol, false).unwrap();
    assert_eq!(b.receive(protocol), Err(AdapterError::Disabled));
}

#[test]
fn bit_chat_private_text_uses_only_peer_addressed_noise_packets() {
    use privcord_crypto::bitchat::private::private_peer_id;
    use privcord_domain::codec::hex;
    use zeroize::Zeroizing;

    let inbox_a = WireQueue::default();
    let inbox_b = WireQueue::default();
    let clock = FakeClock::at(1_700_000_000_000);
    let protocol = Protocol::BitChatMesh;
    let mut a = ProtocolManager::default();
    let mut b = ProtocolManager::default();
    for (manager, key, remote_key, inbox, remote) in [
        (&mut a, [1; 32], [2; 32], inbox_a.clone(), inbox_b.clone()),
        (&mut b, [2; 32], [1; 32], inbox_b.clone(), inbox_a.clone()),
    ] {
        let sender = PublicSender::from_secrets("Nearby".into(), &key, &[3; 32]).unwrap();
        let adapter = BitChatAdapter::new(
            Box::new(Radio {
                inbox,
                remote,
                remote_peer: private_peer_id(&remote_key),
                online: false,
            }),
            clock.clone(),
            sender,
        )
        .with_private_identity(Zeroizing::new(key))
        .unwrap();
        manager.register(Box::new(adapter)).unwrap();
        manager.set_enabled(protocol, true).unwrap();
    }
    let target = |key| {
        Destination::Peer(ProtocolIdentity {
            protocol,
            address: hex(&private_peer_id(&[key; 32]).unwrap()),
        })
    };
    assert_eq!(
        a.send_text(&target(2), "too early", Encryption::EndToEnd),
        Err(AdapterError::Unsupported)
    );
    assert!(a.receive(protocol).unwrap().is_empty());
    assert!(b.receive(protocol).unwrap().is_empty());
    assert!(a.receive(protocol).unwrap().is_empty());

    assert_eq!(
        a.send_text(&target(2), "never public", Encryption::Public),
        Err(AdapterError::ProtectionUnavailable)
    );
    a.send_text(&target(2), "only Bob sees this", Encryption::EndToEnd)
        .unwrap();
    assert!(b.receive(protocol).unwrap().is_empty());
    assert!(a.receive(protocol).unwrap().is_empty());
    let encrypted = inbox_b.lock().unwrap().back().unwrap().clone();
    assert!(!encrypted
        .windows(b"only Bob sees this".len())
        .any(|value| value == b"only Bob sees this"));
    let messages = b.receive(protocol).unwrap();
    let received = messages.first().unwrap();
    assert_eq!(received.encryption, Some(Encryption::EndToEnd));
    assert_eq!(received.content, Content::Text("only Bob sees this".into()));
    assert_eq!(received.destination, target(2));
    inbox_b.lock().unwrap().push_back(encrypted);
    assert!(b.receive(protocol).unwrap().is_empty());

    b.send_text(&target(1), "only Alice sees this", Encryption::EndToEnd)
        .unwrap();
    let messages = a.receive(protocol).unwrap();
    assert_eq!(
        messages.first().unwrap().content,
        Content::Text("only Alice sees this".into())
    );
    assert_eq!(
        messages.first().unwrap().encryption,
        Some(Encryption::EndToEnd)
    );

    b.set_enabled(protocol, false).unwrap();
    b.set_enabled(protocol, true).unwrap();
    assert_eq!(
        b.send_text(&target(1), "old session", Encryption::EndToEnd),
        Err(AdapterError::Unsupported)
    );
}

#[derive(Default)]
struct GroupStore {
    record: Mutex<Option<zeroize::Zeroizing<Vec<u8>>>>,
    fail_write: std::sync::atomic::AtomicBool,
}

impl privcord_engine::interoperability::bitchat::GroupStorage for GroupStore {
    fn load(&self) -> Result<Option<zeroize::Zeroizing<Vec<u8>>>, AdapterError> {
        Ok(self.record.lock().unwrap().clone())
    }

    fn save(&self, snapshot: &[u8]) -> Result<(), AdapterError> {
        if self.fail_write.load(Relaxed) {
            return Err(AdapterError::GroupStorage);
        }
        *self.record.lock().unwrap() = Some(zeroize::Zeroizing::new(snapshot.into()));
        Ok(())
    }
}

#[test]
fn bit_chat_group_invites_persist_after_consent_and_route_only_current_epoch_text() {
    use privcord_crypto::bitchat::{
        gatt_frames,
        group::{self, GroupState},
        private::{
            decode_packet, encode_packet, PrivateHandshake, PrivatePacketKind, PrivatePeerState,
        },
        PublicFragments, PublicReceiver,
    };
    use zeroize::Zeroizing;

    let alice_secret = [1; 32];
    let bob_secret = [2; 32];
    let alice = PublicSender::from_secrets("Alice".into(), &alice_secret, &[0x42; 32]).unwrap();
    let bob = PublicSender::from_secrets("Bob".into(), &bob_secret, &[0x43; 32]).unwrap();
    let alice_id = alice.id();
    let bob_id = bob.id();
    let now = 1_700_000_000_000;
    let clock = FakeClock::at(now as i64);
    let bob_inbox = WireQueue::default();
    let alice_inbox = WireQueue::default();
    let mut alice_peers = PublicReceiver::default();
    alice_peers
        .receive(&bob.announce(now).unwrap(), now)
        .unwrap();
    let store = Arc::new(GroupStore::default());
    let open_bob = || {
        let bob = PublicSender::from_secrets("Bob".into(), &bob_secret, &[0x43; 32]).unwrap();
        BitChatAdapter::new(
            Box::new(Radio {
                inbox: bob_inbox.clone(),
                remote: alice_inbox.clone(),
                remote_peer: Some(alice_id),
                online: false,
            }),
            clock.clone(),
            bob,
        )
        .with_private_identity(Zeroizing::new(bob_secret))
        .unwrap()
        .with_group_storage(store.clone())
        .unwrap()
    };
    let mut bob_adapter = open_bob();
    bob_adapter.start().unwrap();
    bob_inbox
        .lock()
        .unwrap()
        .push_back(alice.announce(now).unwrap());

    let send = |receiver: &mut BitChatAdapter, kind, cipher: &[u8]| {
        let packet = encode_packet(kind, alice_id, bob_id, now, cipher).unwrap();
        bob_inbox.lock().unwrap().push_back(packet);
        assert!(receiver.receive().unwrap().is_empty());
    };
    let (handshake, first) =
        PrivateHandshake::initiate(&alice_secret, alice_peers.peers().next().unwrap()).unwrap();
    send(&mut bob_adapter, PrivatePacketKind::Handshake, &first);
    let response = alice_inbox.lock().unwrap().pop_back().unwrap();
    let (kind, _, response) = decode_packet(&response, alice_id, now, &alice_peers).unwrap();
    assert_eq!(kind, PrivatePacketKind::Handshake);
    let (mut session, third) = handshake.finish(&response).unwrap();
    send(
        &mut bob_adapter,
        PrivatePacketKind::Handshake,
        &third.unwrap(),
    );

    // Independent X25519, Ed25519 and SHA-256 fixture using the official group-state encoding.
    let fixtures: serde_json::Value = serde_json::from_str(include_str!(
        "../../privcord-crypto/tests/fixtures/bitchat-group-states.json"
    ))
    .unwrap();
    let signed_state = |name: &str| -> Vec<u8> {
        fixtures
            .get(name)
            .unwrap()
            .as_str()
            .unwrap()
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    };
    let signed_invite = signed_state("NOISE_INVITE");
    let alice_group = |signed: &[u8]| {
        GroupState::verify_invite(
            signed,
            alice.group_identity().unwrap(),
            alice.group_identity().unwrap(),
        )
        .unwrap()
    };
    let epoch_seven = alice_group(&signed_invite);
    let id = epoch_seven.epoch().id;
    let incoming = |state: &GroupState, id, text| {
        let envelope = state.seal_text(&alice, id, now, text).unwrap();
        group::encode_packet(&alice, now, &envelope).unwrap()
    };
    let push_group = |target: &mut BitChatAdapter, wire: &[u8]| {
        let mut fragments = PublicFragments::default();
        let parts = gatt_frames(wire, 72, now).unwrap();
        assert!(parts.len() > 1);
        for part in parts {
            if let Some(wire) = fragments.reassemble(part, now, 1) {
                bob_inbox.lock().unwrap().push_back(wire);
            }
        }
        assert!(target.receive().unwrap().is_empty());
    };
    let early = incoming(&epoch_seven, "before-consent", "Discard until accepted");
    push_group(&mut bob_adapter, &early);
    assert!(bob_adapter.drain_group_messages().is_empty());
    let transport = PrivatePacketKind::Transport;
    let invite = session.seal_group_invite(&signed_invite).unwrap();
    send(&mut bob_adapter, transport, &invite);
    assert!(bob_adapter.pending_group_invites().is_empty());

    let peer_state = session
        .seal_peer_state(&PrivatePeerState {
            capabilities: 0,
            signing_key: alice.signing_public_key().unwrap(),
        })
        .unwrap();
    send(&mut bob_adapter, transport, &peer_state);
    let mut damaged = signed_invite.clone();
    *damaged.last_mut().unwrap() ^= 1;
    let bad_invite = session.seal_group_invite(&damaged).unwrap();
    send(&mut bob_adapter, transport, &bad_invite);
    assert!(bob_adapter.pending_group_invites().is_empty());

    let invite = session.seal_group_invite(&signed_invite).unwrap();
    send(&mut bob_adapter, transport, &invite);
    send(&mut bob_adapter, transport, &invite);
    let duplicate = session.seal_group_invite(&signed_invite).unwrap();
    send(&mut bob_adapter, transport, &duplicate);
    let mut pending = bob_adapter.pending_group_invites();
    assert_eq!(pending.len(), 1);
    let metadata = pending.pop().unwrap();
    assert_eq!(metadata.name, "Night route");
    assert_eq!(
        metadata.inviter,
        privcord_engine::interoperability::bitchat::peer_identity(alice_id)
    );
    assert_eq!(metadata.member_count, 2);
    assert_eq!(metadata.group_id, [0x10; 16]);
    assert_eq!(
        bob_adapter.accept_group(id, "stale token"),
        Err(AdapterError::Unavailable)
    );
    assert!(bob_adapter.list_groups().is_empty());
    store.fail_write.store(true, Relaxed);
    assert_eq!(
        bob_adapter.accept_group(id, &metadata.token),
        Err(AdapterError::GroupStorage)
    );
    assert!(bob_adapter.list_groups().is_empty());
    assert_eq!(bob_adapter.pending_group_invites().len(), 1);
    store.fail_write.store(false, Relaxed);
    bob_adapter.accept_group(id, &metadata.token).unwrap();
    assert!(bob_adapter.pending_group_invites().is_empty());

    let mut reopened = open_bob();
    reopened.start().unwrap();
    assert_eq!(reopened.list_groups().first().unwrap().name, "Night route");
    let received = incoming(&epoch_seven, "alice-message", "Only the group sees this");
    push_group(&mut bob_adapter, &received);
    push_group(&mut bob_adapter, &received);
    let messages = bob_adapter.drain_group_messages();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages.first().unwrap().text, "Only the group sees this");
    let mut reopened_after_message = open_bob();
    reopened_after_message.start().unwrap();
    push_group(&mut reopened_after_message, &received);
    assert!(reopened_after_message.drain_group_messages().is_empty());

    let sent_id = reopened
        .send_group_text(id, "Bob replies after restarting")
        .unwrap();
    let packet = alice_inbox.lock().unwrap().pop_back().unwrap();
    let body = group::decode_packet(&packet, now).unwrap();
    let message = epoch_seven.open_text(&body).unwrap();
    assert_eq!(message.id, sent_id);
    assert_eq!(message.text, "Bob replies after restarting");

    let rotation = signed_state("NOISE_ROTATION");
    let epoch_eight = alice_group(&rotation);
    let rotated = session.seal_group_update(&rotation).unwrap();
    send(&mut bob_adapter, transport, &rotated);
    let previous = incoming(&epoch_seven, "previous-epoch", "Old key");
    push_group(&mut bob_adapter, &previous);
    assert!(bob_adapter.drain_group_messages().is_empty());
    let current = incoming(&epoch_eight, "current-epoch", "New key");
    push_group(&mut bob_adapter, &current);
    assert_eq!(bob_adapter.drain_group_messages().len(), 1);

    let removal = session
        .seal_group_update(&signed_state("NOISE_REMOVAL"))
        .unwrap();
    store.fail_write.store(true, Relaxed);
    send(&mut bob_adapter, transport, &removal);
    assert!(bob_adapter.group_storage_pending());
    assert!(bob_adapter.list_groups().is_empty());
    assert_eq!(
        bob_adapter.send_group_text(id, "Blocked"),
        Err(AdapterError::GroupStorage)
    );
    store.fail_write.store(false, Relaxed);
    assert!(bob_adapter.receive().unwrap().is_empty());
    assert!(!bob_adapter.group_storage_pending());
    assert!(open_bob().list_groups().is_empty());
    let snapshot = store.record.lock().unwrap();
    assert!(!snapshot
        .as_ref()
        .unwrap()
        .windows(32)
        .any(|bytes| bytes == [0x22; 32]));
    drop(snapshot);
    let retry = session.seal_group_invite(&signed_invite).unwrap();
    send(&mut bob_adapter, transport, &retry);
    assert!(bob_adapter.pending_group_invites().is_empty());
}

#[test]
fn a_founder_sends_an_invite_only_after_the_direct_noise_handshake() {
    use privcord_domain::codec::hex;
    use zeroize::Zeroizing;

    let now = 1_700_000_000_000;
    let clock = FakeClock::at(now);
    let alice_seed = [1; 32];
    let bob_seed = [2; 32];
    let alice = PublicSender::from_secrets("Alice".into(), &alice_seed, &[0x42; 32]).unwrap();
    let bob = PublicSender::from_secrets("Bob".into(), &bob_seed, &[0x43; 32]).unwrap();
    let alice_id = alice.id();
    let bob_id = bob.id();
    let a_inbox = WireQueue::default();
    let b_inbox = WireQueue::default();
    let open = |sender, seed, remote_peer, inbox, remote| {
        BitChatAdapter::new(
            Box::new(Radio {
                inbox,
                remote,
                remote_peer: Some(remote_peer),
                online: false,
            }),
            clock.clone(),
            sender,
        )
        .with_private_identity(Zeroizing::new(seed))
        .unwrap()
        .with_group_storage(Arc::new(GroupStore::default()))
        .unwrap()
    };
    let mut alice = open(alice, alice_seed, bob_id, a_inbox.clone(), b_inbox.clone());
    let mut bob = open(bob, bob_seed, alice_id, b_inbox.clone(), a_inbox.clone());
    alice.start().unwrap();
    bob.start().unwrap();
    assert!(alice.receive().unwrap().is_empty());
    assert!(bob.receive().unwrap().is_empty());
    assert!(alice.receive().unwrap().is_empty());
    let address = hex(&bob_id);
    assert!(alice
        .create_group("Duplicate", &[address.clone(), address.clone()])
        .is_err());
    let id = alice
        .create_group("Night route", std::slice::from_ref(&address))
        .unwrap();
    assert_eq!(alice.group_invite_targets(id), vec![address.clone()]);
    assert!(bob.pending_group_invites().is_empty());
    assert!(alice.invite_group_peer(id, &hex(&[9; 8])).is_err());
    alice.invite_group_peer(id, &address).unwrap();
    for wire in b_inbox.lock().unwrap().iter() {
        // The queue initially carries a handshake rather than the signed group state.
        assert_eq!(wire.get(1), Some(&0x10));
    }
    for _ in 0..4 {
        assert!(bob.receive().unwrap().is_empty());
        assert!(alice.receive().unwrap().is_empty());
    }
    let invite = bob.pending_group_invites().pop().unwrap();
    assert_eq!(invite.group_id, id);
    assert!(bob.list_groups().is_empty());
    bob.accept_group(id, &invite.token).unwrap();
    assert!(bob.invite_group_peer(id, &hex(&alice_id)).is_err());
    alice.send_group_text(id, "Hello from the founder").unwrap();
    assert!(bob.receive().unwrap().is_empty());
    assert_eq!(
        bob.drain_group_messages().pop().unwrap().text,
        "Hello from the founder"
    );
}

#[test]
fn a_new_member_and_an_existing_member_receive_the_same_saved_rotation() {
    use privcord_domain::codec::hex;
    use zeroize::Zeroizing;

    let clock = FakeClock::at(1_700_000_000_000);
    let sender = |seed| {
        PublicSender::from_secrets(format!("Peer {seed}"), &[seed; 32], &[seed + 0x40; 32]).unwrap()
    };
    let alice_id = sender(1).id();
    let alice_store = Arc::new(GroupStore::default());
    let bob_store = Arc::new(GroupStore::default());
    let charlie_store = Arc::new(GroupStore::default());
    let open = |seed, remote_peer, inbox, remote, store: Arc<GroupStore>| {
        let mut adapter = BitChatAdapter::new(
            Box::new(Radio {
                inbox,
                remote,
                remote_peer: Some(remote_peer),
                online: false,
            }),
            clock.clone(),
            sender(seed),
        )
        .with_private_identity(Zeroizing::new([seed; 32]))
        .unwrap()
        .with_group_storage(store)
        .unwrap();
        adapter.start().unwrap();
        adapter
    };
    let pair = |seed, peer_store| {
        let founder_inbox = WireQueue::default();
        let member_inbox = WireQueue::default();
        let peer_id = sender(seed).id();
        (
            open(
                1,
                peer_id,
                founder_inbox.clone(),
                member_inbox.clone(),
                alice_store.clone(),
            ),
            open(seed, alice_id, member_inbox, founder_inbox, peer_store),
            hex(&peer_id),
        )
    };
    let exchange = |founder: &mut BitChatAdapter, member: &mut BitChatAdapter| {
        for _ in 0..5 {
            assert!(founder.receive().unwrap().is_empty());
            assert!(member.receive().unwrap().is_empty());
        }
    };
    let (mut founder, mut bob, bob_address) = pair(2, bob_store.clone());
    exchange(&mut founder, &mut bob);
    let id = founder
        .create_group("Night route", std::slice::from_ref(&bob_address))
        .unwrap();
    founder.invite_group_peer(id, &bob_address).unwrap();
    exchange(&mut founder, &mut bob);
    let invite = bob.pending_group_invites().pop().unwrap();
    bob.accept_group(id, &invite.token).unwrap();
    assert!(bob.group_membership(id).is_none());
    founder.stop();
    bob.stop();

    let (mut founder, mut charlie, charlie_address) = pair(3, charlie_store);
    exchange(&mut founder, &mut charlie);
    let members = founder.group_membership(id).unwrap();
    assert_eq!(members.addable_peers, vec![charlie_address.clone()]);
    founder.add_group_member(id, &charlie_address).unwrap();
    exchange(&mut founder, &mut charlie);
    let invite = charlie.pending_group_invites().pop().unwrap();
    assert_eq!(invite.member_count, 3);
    assert!(charlie.list_groups().is_empty());
    charlie.accept_group(id, &invite.token).unwrap();
    charlie.send_group_text(id, "New member").unwrap();
    exchange(&mut founder, &mut charlie);
    assert_eq!(
        founder.drain_group_messages().pop().unwrap().text,
        "New member"
    );
    founder.stop();
    charlie.stop();

    let (mut founder, mut bob, _) = pair(2, bob_store);
    assert_eq!(bob.list_groups().first().unwrap().member_count, 2);
    exchange(&mut founder, &mut bob);
    assert!(bob.pending_group_invites().is_empty());
    assert_eq!(bob.list_groups().first().unwrap().member_count, 3);
    bob.send_group_text(id, "Existing member").unwrap();
    exchange(&mut founder, &mut bob);
    assert_eq!(
        founder.drain_group_messages().pop().unwrap().text,
        "Existing member"
    );
}

#[test]
fn founder_removal_survives_restart_and_rejoining_requires_fresh_consent() {
    use privcord_domain::codec::hex;
    use zeroize::Zeroizing;

    let clock = FakeClock::at(1_700_000_000_000);
    let sender = |name: &str, seed, signing| {
        PublicSender::from_secrets(name.into(), &[seed; 32], &[signing; 32]).unwrap()
    };
    let alice_id = sender("Alice", 1, 0x42).id();
    let bob_sender = sender("Bob", 2, 0x43);
    let bob_id = bob_sender.id();
    let bob_fingerprint = bob_sender.group_identity().unwrap().fingerprint();
    let a_inbox = WireQueue::default();
    let b_inbox = WireQueue::default();
    let alice_store = Arc::new(GroupStore::default());
    let bob_store = Arc::new(GroupStore::default());
    let open = |sender, seed, remote_peer, inbox, remote, store: Arc<GroupStore>| {
        let mut adapter = BitChatAdapter::new(
            Box::new(Radio {
                inbox,
                remote,
                remote_peer: Some(remote_peer),
                online: false,
            }),
            clock.clone(),
            sender,
        )
        .with_private_identity(Zeroizing::new([seed; 32]))
        .unwrap()
        .with_group_storage(store)
        .unwrap();
        adapter.start().unwrap();
        adapter
    };
    let open_alice = || {
        open(
            sender("Alice", 1, 0x42),
            1,
            bob_id,
            a_inbox.clone(),
            b_inbox.clone(),
            alice_store.clone(),
        )
    };
    let open_bob = || {
        open(
            sender("Bob", 2, 0x43),
            2,
            alice_id,
            b_inbox.clone(),
            a_inbox.clone(),
            bob_store.clone(),
        )
    };
    let mut alice = open_alice();
    let mut bob = open_bob();
    let exchange = |alice: &mut BitChatAdapter, bob: &mut BitChatAdapter| {
        for _ in 0..5 {
            assert!(alice.receive().unwrap().is_empty());
            assert!(bob.receive().unwrap().is_empty());
        }
    };
    exchange(&mut alice, &mut bob);
    let address = hex(&bob_id);
    let group = alice
        .create_group("Night route", std::slice::from_ref(&address))
        .unwrap();
    alice.invite_group_peer(group, &address).unwrap();
    exchange(&mut alice, &mut bob);
    let invite = bob.pending_group_invites().pop().unwrap();
    bob.accept_group(group, &invite.token).unwrap();

    alice_store.fail_write.store(true, Relaxed);
    assert_eq!(
        alice.remove_group_member(group, bob_fingerprint),
        Err(AdapterError::GroupStorage)
    );
    alice_store.fail_write.store(false, Relaxed);
    assert_eq!(alice.list_groups().first().unwrap().member_count, 2);
    exchange(&mut alice, &mut bob);
    assert_eq!(bob.list_groups().len(), 1);

    alice.remove_group_member(group, bob_fingerprint).unwrap();
    assert_eq!(alice.list_groups().first().unwrap().member_count, 1);
    assert!(b_inbox.lock().unwrap().is_empty());
    alice.stop();
    bob.stop();

    let mut alice = open_alice();
    let mut bob = open_bob();
    assert_eq!(alice.list_groups().first().unwrap().member_count, 1);
    assert_eq!(bob.list_groups().len(), 1);
    exchange(&mut alice, &mut bob);
    assert!(bob.list_groups().is_empty());
    assert!(alice.group_invite_targets(group).is_empty());
    alice.send_group_text(group, "After removal").unwrap();
    exchange(&mut alice, &mut bob);
    assert!(bob.drain_group_messages().is_empty());
    alice.stop();
    bob.stop();

    let mut alice = open_alice();
    let mut bob = open_bob();
    assert!(bob.list_groups().is_empty());
    exchange(&mut alice, &mut bob);
    assert!(bob.pending_group_invites().is_empty());
    alice.add_group_member(group, &address).unwrap();
    exchange(&mut alice, &mut bob);
    let renewed = bob.pending_group_invites().pop().unwrap();
    assert!(bob.list_groups().is_empty());
    assert_ne!(renewed.token, invite.token);
    assert!(bob.accept_group(group, &invite.token).is_err());
    bob_store.fail_write.store(true, Relaxed);
    assert_eq!(
        bob.accept_group(group, &renewed.token),
        Err(AdapterError::GroupStorage)
    );
    bob_store.fail_write.store(false, Relaxed);
    assert!(open_bob().list_groups().is_empty());
    bob.accept_group(group, &renewed.token).unwrap();
    alice.send_group_text(group, "After rejoining").unwrap();
    exchange(&mut alice, &mut bob);
    assert_eq!(
        bob.drain_group_messages().pop().unwrap().text,
        "After rejoining"
    );
}

#[test]
fn only_matching_protocol_and_protection_can_enter_the_inbox() {
    let mesh = Protocol::BitChatMesh;
    let public = InteroperableMessage {
        id: MessageId::new("mesh-1").unwrap(),
        external_id: None,
        sender: ProtocolIdentity {
            protocol: mesh,
            address: "peer".into(),
        },
        destination: Destination::PublicRoom {
            protocol: mesh,
            address: "nearby".into(),
        },
        conversation: ProtocolConversation {
            protocol: mesh,
            id: ConversationId::Channel("nearby".into()),
        },
        content: Content::Text("hello".into()),
        sent_at_ms: None,
        received_at_ms: Some(12),
        delivery: None,
        encryption: Some(Encryption::Public),
        transport: None,
        expires_at_ms: None,
        metadata: None,
    };
    let cross_protocol = InteroperableMessage {
        conversation: ProtocolConversation {
            protocol: Protocol::PrivCord,
            ..public.conversation.clone()
        },
        ..public.clone()
    };
    let private_in_clear = InteroperableMessage {
        destination: Destination::Peer(ProtocolIdentity {
            protocol: mesh,
            address: "self".into(),
        }),
        ..public.clone()
    };
    let unknown_protection = InteroperableMessage {
        encryption: None,
        ..public.clone()
    };
    let mut manager = ProtocolManager::default();
    manager
        .register(Box::new(TestAdapter {
            protocol: mesh,
            calls: Arc::new(Calls::default()),
            fail_start: false,
            incoming: vec![
                cross_protocol,
                private_in_clear,
                unknown_protection,
                public.clone(),
            ],
        }))
        .unwrap();
    manager.set_enabled(mesh, true).unwrap();
    assert_eq!(manager.receive(mesh), Ok(vec![public]));
}
