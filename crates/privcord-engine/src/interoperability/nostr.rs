//! An opt-in BitChat account DM adapter for an explicitly configured Nostr transport.

use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

use privcord_crypto::{
    bitchat::{
        nostr::{gift_wrap_text, open_gift_wrapped_text, Contact, Keys, PublicKey, SecretKey},
        private::PrivateText,
    },
    rng::{random_array, OsEntropy},
};
use privcord_domain::{
    codec,
    interoperability::{
        Capability, Content, Destination, Encryption, InteroperableMessage, Protocol,
        ProtocolConversation, ProtocolIdentity, Transport,
    },
    signaling::SeenSet,
    ConversationId, MessageId, UserId,
};
use privcord_ports::Clock;
use zeroize::Zeroizing;

use super::{Adapter, AdapterError, AdapterState};

const MAX_CONTACTS: usize = 256;
const MAX_POLL_EVENTS: usize = 32;

/// Carries signed events over the authorized relay session. The host owns relay eligibility and shutdown.
pub trait GiftWrapTransport: Send {
    fn start(&mut self, recipient_key: String) -> Result<(), AdapterError>;
    fn stop(&mut self);
    fn online(&self) -> bool;
    fn publish(&mut self, event: String) -> Result<(), AdapterError>;
    fn try_receive(&mut self) -> Result<Option<String>, AdapterError>;
}

pub struct NostrBitChatAdapter {
    keys: Keys,
    mesh_id: [u8; 8],
    contacts: BTreeMap<PublicKey, Contact>,
    transport: Box<dyn GiftWrapTransport>,
    clock: Arc<dyn Clock>,
    seen: SeenSet,
    enabled: bool,
}

impl std::fmt::Debug for NostrBitChatAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NostrBitChatAdapter")
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl NostrBitChatAdapter {
    pub fn new(
        secret: Zeroizing<[u8; 32]>,
        mesh_id: [u8; 8],
        contacts: Vec<Contact>,
        transport: Box<dyn GiftWrapTransport>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, AdapterError> {
        let keys = Keys::new(
            SecretKey::from_slice(secret.as_ref()).map_err(|_| AdapterError::Unsupported)?,
        );
        if contacts.len() > MAX_CONTACTS || mesh_id == [0xff; 8] {
            return Err(AdapterError::Unsupported);
        }
        let len = contacts.len();
        let contacts: BTreeMap<_, _> = contacts
            .into_iter()
            .map(|peer| (peer.nostr_key, peer))
            .collect();
        if contacts.len() != len
            || contacts.values().any(|peer| {
                peer.nostr_key == keys.public_key()
                    || peer.mesh_id == mesh_id
                    || peer.mesh_id == [0xff; 8]
            })
        {
            return Err(AdapterError::Unsupported);
        }
        Ok(Self {
            keys,
            mesh_id,
            contacts,
            transport,
            clock,
            seen: SeenSet::new(4096),
            enabled: false,
        })
    }

    fn ready(&self) -> Result<(), AdapterError> {
        if !self.enabled {
            return Err(AdapterError::Disabled);
        }
        if !self.transport.online() {
            return Err(AdapterError::Unavailable);
        }
        Ok(())
    }

    fn peer(&self, destination: &Destination) -> Option<Contact> {
        let Destination::Peer(peer) = destination else {
            return None;
        };
        if peer.protocol != Protocol::Nostr {
            return None;
        }
        let key = PublicKey::from_hex(&peer.address).ok()?;
        (key.to_hex() == peer.address).then_some(())?;
        self.contacts.get(&key).copied()
    }
}

fn identity(key: PublicKey) -> ProtocolIdentity {
    ProtocolIdentity {
        protocol: Protocol::Nostr,
        address: key.to_hex(),
    }
}

impl Adapter for NostrBitChatAdapter {
    fn protocol(&self) -> Protocol {
        Protocol::Nostr
    }

    fn start(&mut self) -> Result<(), AdapterError> {
        self.transport.start(self.keys.public_key().to_hex())?;
        self.enabled = true;
        Ok(())
    }

    fn stop(&mut self) {
        self.transport.stop();
        self.enabled = false;
    }

    fn state(&self) -> AdapterState {
        if !self.enabled {
            AdapterState::Disabled
        } else if self.transport.online() {
            AdapterState::Ready
        } else {
            AdapterState::Offline
        }
    }

    fn discover(&mut self) -> Result<Vec<ProtocolIdentity>, AdapterError> {
        self.ready()?;
        Ok(self.contacts.keys().copied().map(identity).collect())
    }

    fn capabilities(&self, destination: &Destination) -> HashSet<Capability> {
        if self.state() == AdapterState::Ready && self.peer(destination).is_some() {
            HashSet::from([Capability::PrivateText])
        } else {
            HashSet::new()
        }
    }

    fn send_text(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<(), AdapterError> {
        self.ready()?;
        if encryption != Encryption::EndToEnd {
            return Err(AdapterError::ProtectionUnavailable);
        }
        let peer = self.peer(destination).ok_or(AdapterError::Unsupported)?;
        let now = u64::try_from(self.clock.now_ms()).map_err(|_| AdapterError::Unavailable)?;
        let bytes = random_array::<16>(&mut OsEntropy).map_err(|_| AdapterError::Unavailable)?;
        let text = PrivateText {
            message_id: codec::hex(&bytes),
            text: text.into(),
        };
        let event = gift_wrap_text(&self.keys, self.mesh_id, peer, &text, now / 1000)
            .ok_or(AdapterError::Unavailable)?;
        self.transport.publish(event)
    }

    fn receive(&mut self) -> Result<Vec<InteroperableMessage>, AdapterError> {
        self.ready()?;
        let now = u64::try_from(self.clock.now_ms()).map_err(|_| AdapterError::Unavailable)?;
        let mut messages = Vec::new();
        for _ in 0..MAX_POLL_EVENTS {
            let Some(raw) = (match self.transport.try_receive() {
                Ok(raw) => raw,
                Err(error) if messages.is_empty() => return Err(error),
                Err(_) => break,
            }) else {
                break;
            };
            let Some(received) = open_gift_wrapped_text(
                &self.keys,
                self.mesh_id,
                |key| self.contacts.get(&key).copied(),
                &raw,
                now / 1000,
                &mut self.seen,
            ) else {
                continue;
            };
            let sender = identity(received.sender.nostr_key);
            let id = MessageId::new(received.rumor_id).map_err(|_| AdapterError::Unavailable)?;
            let conversation = ConversationId::Direct(
                UserId::new(sender.address.clone()).map_err(|_| AdapterError::Unavailable)?,
            );
            messages.push(InteroperableMessage {
                id,
                external_id: Some(received.text.message_id),
                sender,
                destination: Destination::Peer(identity(self.keys.public_key())),
                conversation: ProtocolConversation {
                    protocol: Protocol::Nostr,
                    id: conversation,
                },
                content: Content::Text(received.text.text),
                sent_at_ms: received.sent_secs.checked_mul(1000),
                received_at_ms: Some(now),
                delivery: None,
                encryption: Some(Encryption::EndToEnd),
                transport: Some(Transport::Internet),
                expires_at_ms: None,
                metadata: None,
            });
        }
        Ok(messages)
    }
}
