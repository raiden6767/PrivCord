#![cfg(feature = "external-nostr")]
#![allow(clippy::unwrap_used)]

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use privcord_crypto::bitchat::nostr::{Contact, Keys, SecretKey};
use privcord_domain::interoperability::{
    Content, Destination, Encryption, Protocol, ProtocolIdentity, Transport,
};
use privcord_engine::interoperability::{
    nostr::{GiftWrapTransport, NostrBitChatAdapter},
    AdapterError, ProtocolManager,
};
use privcord_ports::Clock;
use zeroize::Zeroizing;

type Queue = Arc<Mutex<VecDeque<String>>>;

struct Link {
    inbox: Queue,
    outbox: Queue,
    recipient: Option<String>,
}

impl GiftWrapTransport for Link {
    fn start(&mut self, recipient_key: String) -> Result<(), AdapterError> {
        self.recipient = Some(recipient_key);
        Ok(())
    }

    fn stop(&mut self) {
        self.recipient = None;
        self.inbox.lock().unwrap().clear();
    }

    fn online(&self) -> bool {
        self.recipient.is_some()
    }

    fn publish(&mut self, event: String) -> Result<(), AdapterError> {
        self.outbox.lock().unwrap().push_back(event);
        Ok(())
    }

    fn try_receive(&mut self) -> Result<Option<String>, AdapterError> {
        Ok(self.inbox.lock().unwrap().pop_front())
    }
}

struct TestClock;
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        1_800_000_000_000
    }
}

#[test]
fn external_nostr_exchanges_private_text_only_between_configured_contacts() {
    let (alice_secret, bob_secret) = ([3; 32], [7; 32]);
    let contact = |secret: &[u8], mesh_id| Contact {
        nostr_key: Keys::new(SecretKey::from_slice(secret).unwrap()).public_key(),
        mesh_id,
    };
    let (alice, bob) = (contact(&alice_secret, [1; 8]), contact(&bob_secret, [2; 8]));
    let (to_alice, to_bob): (Queue, Queue) = Default::default();
    let adapter = |secret, local: Contact, peer, inbox, outbox| {
        let mut manager = ProtocolManager::default();
        manager
            .register(Box::new(
                NostrBitChatAdapter::new(
                    Zeroizing::new(secret),
                    local.mesh_id,
                    vec![peer],
                    Box::new(Link {
                        inbox,
                        outbox,
                        recipient: None,
                    }),
                    Arc::new(TestClock),
                )
                .unwrap(),
            ))
            .unwrap();
        manager
    };
    let mut a = adapter(alice_secret, alice, bob, to_alice.clone(), to_bob.clone());
    let mut b = adapter(bob_secret, bob, alice, to_bob.clone(), to_alice.clone());
    let target = |peer: Contact| {
        Destination::Peer(ProtocolIdentity {
            protocol: Protocol::Nostr,
            address: peer.nostr_key.to_hex(),
        })
    };
    let to_bob_peer = target(bob);
    assert_eq!(
        a.send_text(&to_bob_peer, "disabled", Encryption::EndToEnd),
        Err(AdapterError::Disabled)
    );
    for manager in [&mut a, &mut b] {
        manager.set_enabled(Protocol::Nostr, true).unwrap();
    }
    assert_eq!(
        a.send_text(&to_bob_peer, "public", Encryption::Public),
        Err(AdapterError::ProtectionUnavailable)
    );
    assert_eq!(
        a.send_text(
            &target(contact(&[4; 32], [4; 8])),
            "unknown peer",
            Encryption::EndToEnd
        ),
        Err(AdapterError::Unsupported)
    );
    assert!(to_bob.lock().unwrap().is_empty());

    a.send_text(
        &to_bob_peer,
        "private account message",
        Encryption::EndToEnd,
    )
    .unwrap();
    let encrypted = to_bob.lock().unwrap().front().unwrap().clone();
    assert!(!encrypted.contains("private account message"));
    let message = b.receive(Protocol::Nostr).unwrap().remove(0);
    assert_eq!(
        message.content,
        Content::Text("private account message".into())
    );
    assert_eq!(message.conversation.protocol, Protocol::Nostr);
    assert_eq!(message.destination, to_bob_peer);
    assert_eq!(message.encryption, Some(Encryption::EndToEnd));
    assert_eq!(message.transport, Some(Transport::Internet));
    to_bob.lock().unwrap().push_back(encrypted);
    assert!(b.receive(Protocol::Nostr).unwrap().is_empty());

    b.send_text(&target(alice), "reply", Encryption::EndToEnd)
        .unwrap();
    assert_eq!(
        a.receive(Protocol::Nostr).unwrap().remove(0).content,
        Content::Text("reply".into())
    );
    a.set_enabled(Protocol::Nostr, false).unwrap();
    assert_eq!(a.receive(Protocol::Nostr), Err(AdapterError::Disabled));
}
