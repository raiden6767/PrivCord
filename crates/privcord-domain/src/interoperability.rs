//! Protocol-scoped identities and explicit message guarantees.

use crate::{ConversationId, MessageId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    PrivCord,
    BitChatMesh,
    Nostr,
}

/// Protocol identifiers are public addresses. Private keys live in the owning adapter's key store.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProtocolIdentity {
    pub protocol: Protocol,
    pub address: String,
}

/// Destinations carry their protocol. Display names never participate in routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Destination {
    PublicRoom { protocol: Protocol, address: String },
    Peer(ProtocolIdentity),
}

impl Destination {
    pub fn protocol(&self) -> Protocol {
        match self {
            Self::PublicRoom { protocol, .. } => *protocol,
            Self::Peer(identity) => identity.protocol,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encryption {
    Public,
    EndToEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transport {
    Bluetooth,
    Internet,
    LocalNetwork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Capability {
    PublicText,
    PrivateText,
    Images,
    Files,
    VoiceNotes,
    VoiceCalls,
    VideoCalls,
    DeliveryReceipts,
    ReadReceipts,
    Typing,
    Editing,
    Deletion,
    Groups,
    Offline,
    MeshRelay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Content {
    Text(String),
    Attachment {
        /// Local reference to the verified attachment bytes.
        id: String,
        media_type: String,
    },
}

/// Keeps equally named conversations from different protocols in separate local namespaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProtocolConversation {
    pub protocol: Protocol,
    pub id: ConversationId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InteroperableMessage {
    pub id: MessageId,
    pub external_id: Option<String>,
    pub sender: ProtocolIdentity,
    pub destination: Destination,
    pub conversation: ProtocolConversation,
    pub content: Content,
    /// Timestamp supplied by the sending protocol, when available.
    pub sent_at_ms: Option<u64>,
    pub received_at_ms: Option<u64>,
    pub delivery: Option<crate::message::DeliveryState>,
    /// Absent when the adapter cannot establish a security guarantee.
    pub encryption: Option<Encryption>,
    pub transport: Option<Transport>,
    pub expires_at_ms: Option<u64>,
    /// Adapter-owned, versioned metadata. Never contains local private keys.
    pub metadata: Option<serde_json::Value>,
}
