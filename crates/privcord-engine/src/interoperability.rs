//! Lifecycle and routing for opt-in protocol adapters. The native engine keeps its own runtime.

pub mod bitchat;
#[cfg(feature = "external-nostr")]
pub mod nostr;

use std::collections::{HashMap, HashSet};
use std::fmt;

use privcord_domain::interoperability::{
    Capability, Destination, Encryption, InteroperableMessage, Protocol, ProtocolIdentity,
};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterState {
    Disabled,
    Connecting,
    Ready,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum AdapterError {
    #[error("protocol is not registered")]
    Unregistered,
    #[error("protocol is already registered")]
    AlreadyRegistered,
    #[error("native protocol is managed by the native engine")]
    NativeProtocol,
    #[error("protocol is disabled")]
    Disabled,
    #[error("protocol is unavailable")]
    Unavailable,
    #[error("conversation does not support the requested operation")]
    Unsupported,
    #[error("requested protection is unavailable for this destination")]
    ProtectionUnavailable,
    #[error("BitChat group storage is unavailable")]
    GroupStorage,
}

/// Adapter-local state includes credentials and sessions. Hosts must provide protocol-specific
/// secure storage and validate inbound messages before returning them to the manager.
pub trait Adapter: Send {
    fn protocol(&self) -> Protocol;
    fn start(&mut self) -> Result<(), AdapterError>;
    /// Releases resources after a normal shutdown or a partially failed start.
    fn stop(&mut self);
    fn state(&self) -> AdapterState;
    fn discover(&mut self) -> Result<Vec<ProtocolIdentity>, AdapterError>;

    /// Offers must reflect the current session, peer and transport. PrivateText requires an
    /// authenticated end-to-end encrypted session.
    fn capabilities(&self, destination: &Destination) -> HashSet<Capability>;
    fn send_text(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<(), AdapterError>;
    /// Returns an adapter message ID when the selected protocol tracks delivery.
    fn send_text_tracked(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<Option<String>, AdapterError> {
        self.send_text(destination, text, encryption)?;
        Ok(None)
    }
    /// Each poll must return a bounded batch of verified and normalized messages.
    fn receive(&mut self) -> Result<Vec<InteroperableMessage>, AdapterError>;
}

struct Entry {
    enabled: bool,
    adapter: Box<dyn Adapter>,
}

#[derive(Default)]
pub struct ProtocolManager {
    adapters: HashMap<Protocol, Entry>,
}

impl fmt::Debug for ProtocolManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProtocolManager")
            .field("adapter_count", &self.adapters.len())
            .finish()
    }
}

impl ProtocolManager {
    pub fn register(&mut self, adapter: Box<dyn Adapter>) -> Result<(), AdapterError> {
        let protocol = adapter.protocol();
        if protocol == Protocol::PrivCord {
            return Err(AdapterError::NativeProtocol);
        }
        match self.adapters.entry(protocol) {
            std::collections::hash_map::Entry::Occupied(_) => Err(AdapterError::AlreadyRegistered),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Entry {
                    enabled: false,
                    adapter,
                });
                Ok(())
            }
        }
    }

    pub fn set_enabled(&mut self, protocol: Protocol, enabled: bool) -> Result<(), AdapterError> {
        let entry = self
            .adapters
            .get_mut(&protocol)
            .ok_or(AdapterError::Unregistered)?;
        if entry.enabled == enabled {
            return Ok(());
        }
        if enabled {
            if let Err(error) = entry.adapter.start() {
                entry.adapter.stop();
                return Err(error);
            }
        } else {
            entry.adapter.stop();
        }
        entry.enabled = enabled;
        Ok(())
    }

    pub fn state(&self, protocol: Protocol) -> Result<AdapterState, AdapterError> {
        let entry = self
            .adapters
            .get(&protocol)
            .ok_or(AdapterError::Unregistered)?;
        Ok(if entry.enabled {
            entry.adapter.state()
        } else {
            AdapterState::Disabled
        })
    }

    pub fn discover(&mut self, protocol: Protocol) -> Result<Vec<ProtocolIdentity>, AdapterError> {
        let adapter = self.active(protocol)?;
        let mut peers = adapter.discover()?;
        peers.retain(|peer| peer.protocol == protocol);
        Ok(peers)
    }

    pub fn capabilities(
        &self,
        destination: &Destination,
        client_support: &HashSet<Capability>,
    ) -> Result<HashSet<Capability>, AdapterError> {
        let entry = self
            .adapters
            .get(&destination.protocol())
            .ok_or(AdapterError::Unregistered)?;
        if !entry.enabled {
            return Err(AdapterError::Disabled);
        }
        if entry.adapter.state() != AdapterState::Ready {
            return Err(AdapterError::Unavailable);
        }
        Ok(entry
            .adapter
            .capabilities(destination)
            .intersection(client_support)
            .copied()
            .collect())
    }

    /// Success means the selected adapter accepted the send. Receipts flow separately.
    pub fn send_text(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<(), AdapterError> {
        self.send_text_tracked(destination, text, encryption)
            .map(|_| ())
    }

    pub fn send_text_tracked(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<Option<String>, AdapterError> {
        let capability = match (destination, encryption) {
            (Destination::PublicRoom { .. }, Encryption::Public) => Capability::PublicText,
            (Destination::Peer(_), Encryption::EndToEnd) => Capability::PrivateText,
            _ => return Err(AdapterError::ProtectionUnavailable),
        };
        let adapter = self.active(destination.protocol())?;
        if !adapter.capabilities(destination).contains(&capability) {
            return Err(AdapterError::Unsupported);
        }
        adapter.send_text_tracked(destination, text, encryption)
    }

    pub fn receive(
        &mut self,
        protocol: Protocol,
    ) -> Result<Vec<InteroperableMessage>, AdapterError> {
        let adapter = self.active(protocol)?;
        let mut messages = adapter.receive()?;
        messages.retain(|message| {
            message.sender.protocol == protocol
                && message.destination.protocol() == protocol
                && message.conversation.protocol == protocol
                && matches!(
                    (&message.destination, message.encryption),
                    (Destination::PublicRoom { .. }, Some(Encryption::Public))
                        | (Destination::Peer(_), Some(Encryption::EndToEnd))
                )
        });
        Ok(messages)
    }

    fn active(&mut self, protocol: Protocol) -> Result<&mut dyn Adapter, AdapterError> {
        let entry = self
            .adapters
            .get_mut(&protocol)
            .ok_or(AdapterError::Unregistered)?;
        if !entry.enabled {
            return Err(AdapterError::Disabled);
        }
        if entry.adapter.state() != AdapterState::Ready {
            return Err(AdapterError::Unavailable);
        }
        Ok(entry.adapter.as_mut())
    }
}

impl Drop for ProtocolManager {
    fn drop(&mut self) {
        for entry in self.adapters.values_mut().filter(|entry| entry.enabled) {
            entry.adapter.stop();
        }
    }
}
