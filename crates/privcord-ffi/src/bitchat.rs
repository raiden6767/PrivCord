//! Packet interface for explicitly enabled BitChat sessions.

use super::{FfiError, SystemClock};
use privcord_crypto::bitchat::{
    gatt_frames, private::is_private_packet, verify_announcement, BlePublicStream, PublicFragments,
    PublicSender, MAX_BLE_CHUNK_BYTES, MAX_PUBLIC_PACKET_BYTES,
};
use privcord_domain::interoperability::{
    Content, Destination, Encryption, InteroperableMessage, Protocol, ProtocolIdentity,
};
use privcord_engine::interoperability::{
    bitchat::{peer_identity, BitChatAdapter, PublicTransport, PUBLIC_ROOM},
    AdapterError, ProtocolManager,
};
use privcord_ports::Clock;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};
use zeroize::Zeroizing;

const MAX_PACKETS: usize = 64;
const MAX_BLE_LINKS: usize = 8;
const MAX_PEER_ROUTES: usize = 32;

/// Convert a locally generated BitChat packet to complete GATT values.
#[uniffi::export]
pub fn bitchat_gatt_frames(packet: Vec<u8>, limit: u16) -> Vec<Vec<u8>> {
    u64::try_from(SystemClock.now_ms())
        .ok()
        .and_then(|now| gatt_frames(&packet, usize::from(limit), now))
        .unwrap_or_default()
}

/// Supplies an identity from the host's separate BitChat key store.
#[uniffi::export(with_foreign)]
pub trait BitChatKeyCallbacks: Send + Sync {
    /// Returns 64 bytes: the 32-byte X25519 private key followed by the 32-byte Ed25519 seed.
    fn load_bitchat_identity(&self) -> Option<Vec<u8>>;
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatPublicMessage {
    pub id: String,
    pub sender: String,
    pub text: String,
    pub sent_at_ms: u64,
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatNearbyMessage {
    pub id: String,
    pub sender: String,
    pub text: String,
    pub received_at_ms: u64,
    pub is_private: bool,
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatDirectedPacket {
    pub link_id: u64,
    pub bytes: Vec<u8>,
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatNearbyPeer {
    pub address: String,
    pub nickname: String,
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatDeliveryReceipt {
    pub peer: String,
    pub message_id: String,
}

struct PeerRoute {
    link_id: u64,
    nickname: String,
}

struct InboundPacket {
    wire: Vec<u8>,
    link_id: Option<u64>,
}

#[derive(Default)]
struct Packets {
    enabled: bool,
    inbound: VecDeque<InboundPacket>,
    outbound: Vec<Vec<u8>>,
    directed: Vec<BitChatDirectedPacket>,
    receipts: Vec<BitChatDeliveryReceipt>,
    ble_links: BTreeMap<u64, BlePublicStream>,
    public_fragments: PublicFragments,
    peer_routes: BTreeMap<[u8; 8], PeerRoute>,
}

struct PacketTransport(Arc<Mutex<Packets>>);

impl PublicTransport for PacketTransport {
    fn start(&mut self) -> Result<(), AdapterError> {
        self.0
            .lock()
            .map_err(|_| AdapterError::Unavailable)?
            .enabled = true;
        Ok(())
    }

    fn stop(&mut self) {
        if let Ok(mut packets) = self.0.lock() {
            *packets = Packets::default();
        }
    }

    fn online(&self) -> bool {
        self.0.lock().is_ok_and(|packets| packets.enabled)
    }

    fn broadcast(&mut self, wire: &[u8]) -> Result<(), AdapterError> {
        let mut packets = self.0.lock().map_err(|_| AdapterError::Unavailable)?;
        if !packets.enabled
            || packets.outbound.len() + packets.directed.len() >= MAX_PACKETS
            || wire.len() > MAX_PUBLIC_PACKET_BYTES
        {
            return Err(AdapterError::Unavailable);
        }
        packets.outbound.push(wire.to_vec());
        Ok(())
    }

    fn peer_link(&self, peer: [u8; 8]) -> Option<u64> {
        Some(self.0.lock().ok()?.peer_routes.get(&peer)?.link_id)
    }

    fn unicast(&mut self, peer: [u8; 8], wire: &[u8]) -> Result<(), AdapterError> {
        let mut packets = self.0.lock().map_err(|_| AdapterError::Unavailable)?;
        let link_id = packets
            .peer_routes
            .get(&peer)
            .ok_or(AdapterError::Unavailable)?
            .link_id;
        if !packets.enabled
            || packets.outbound.len() + packets.directed.len() >= MAX_PACKETS
            || wire.len() > MAX_PUBLIC_PACKET_BYTES
        {
            return Err(AdapterError::Unavailable);
        }
        packets.directed.push(BitChatDirectedPacket {
            link_id,
            bytes: wire.to_vec(),
        });
        Ok(())
    }

    fn delivery_confirmed(&mut self, peer: [u8; 8], message_id: String) {
        if let Ok(mut packets) = self.0.lock() {
            if packets.receipts.len() < MAX_PACKETS {
                packets.receipts.push(BitChatDeliveryReceipt {
                    peer: peer_identity(peer).address,
                    message_id,
                });
            }
        }
    }

    fn try_receive(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
        let mut packets = self.0.lock().map_err(|_| AdapterError::Unavailable)?;
        let Some(InboundPacket { wire, link_id }) = packets.inbound.pop_front() else {
            return Ok(None);
        };
        if let (Some(link_id), Ok(now)) = (link_id, u64::try_from(SystemClock.now_ms())) {
            if packets.peer_routes.len() < MAX_PEER_ROUTES {
                if let Some(peer) = verify_announcement(&wire, now) {
                    // The route locates a connection. Noise authenticates its peer.
                    packets.peer_routes.entry(peer.id()).or_insert(PeerRoute {
                        link_id,
                        nickname: peer.nickname,
                    });
                }
            }
        }
        Ok(Some(wire))
    }
}

fn ffi_error(error: AdapterError) -> FfiError {
    match error {
        AdapterError::Unsupported | AdapterError::ProtectionUnavailable => {
            FfiError::InvalidArgument
        }
        _ => FfiError::Busy,
    }
}

/// A separate BitChat session. A host transports the bounded packet batches over its own GATT service.
#[derive(uniffi::Object)]
pub struct BitChatSession {
    manager: Mutex<ProtocolManager>,
    packets: Arc<Mutex<Packets>>,
    private_enabled: bool,
}

impl std::fmt::Debug for BitChatSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BitChatSession(..)")
    }
}

impl BitChatSession {
    fn open_mode(
        nickname: String,
        keys: Arc<dyn BitChatKeyCallbacks>,
        private_enabled: bool,
    ) -> Result<Arc<Self>, FfiError> {
        let material = Zeroizing::new(
            keys.load_bitchat_identity()
                .ok_or(FfiError::SecureStorage)?,
        );
        let (noise, seed) = material
            .split_first_chunk::<32>()
            .ok_or(FfiError::SecureStorage)?;
        let seed = seed.try_into().map_err(|_| FfiError::SecureStorage)?;
        if noise == &[0; 32] || seed == &[0; 32] {
            return Err(FfiError::SecureStorage);
        }
        let sender =
            PublicSender::from_secrets(nickname, noise, seed).ok_or(FfiError::InvalidArgument)?;
        let packets = Arc::new(Mutex::new(Packets::default()));
        let mut adapter = BitChatAdapter::new(
            Box::new(PacketTransport(packets.clone())),
            Arc::new(SystemClock),
            sender,
        );
        if private_enabled {
            adapter = adapter
                .with_private_identity(Zeroizing::new(*noise))
                .map_err(ffi_error)?;
        }
        let mut manager = ProtocolManager::default();
        manager.register(Box::new(adapter)).map_err(ffi_error)?;
        Ok(Arc::new(Self {
            manager: Mutex::new(manager),
            packets,
            private_enabled,
        }))
    }

    fn poll(&self) -> Result<Vec<InteroperableMessage>, FfiError> {
        self.manager
            .lock()
            .map_err(|_| FfiError::Busy)?
            .receive(Protocol::BitChatMesh)
            .map_err(ffi_error)
    }
}

#[uniffi::export]
impl BitChatSession {
    #[uniffi::constructor]
    pub fn open(
        nickname: String,
        keys: Arc<dyn BitChatKeyCallbacks>,
    ) -> Result<Arc<Self>, FfiError> {
        Self::open_mode(nickname, keys, false)
    }

    /// Opens a session with private messaging over attributed BLE links.
    #[uniffi::constructor]
    pub fn open_with_private(
        nickname: String,
        keys: Arc<dyn BitChatKeyCallbacks>,
    ) -> Result<Arc<Self>, FfiError> {
        Self::open_mode(nickname, keys, true)
    }

    /// A new session is disabled. Disabling it clears all undelivered packets and receive state.
    pub fn set_enabled(&self, enabled: bool) -> Result<(), FfiError> {
        self.manager
            .lock()
            .map_err(|_| FfiError::Busy)?
            .set_enabled(Protocol::BitChatMesh, enabled)
            .map_err(ffi_error)
    }

    pub fn push_packet(&self, packet: Vec<u8>) -> bool {
        if packet.is_empty() || packet.len() > MAX_PUBLIC_PACKET_BYTES || is_private_packet(&packet)
        {
            return false;
        }
        let Ok(mut packets) = self.packets.lock() else {
            return false;
        };
        if !packets.enabled || packets.inbound.len() >= MAX_PACKETS {
            return false;
        }
        packets.inbound.push_back(InboundPacket {
            wire: packet,
            link_id: None,
        });
        true
    }

    /// Supplies one ordered characteristic value from a BLE link. Link IDs
    /// must be unique per connection and retired on disconnect.
    pub fn push_ble_chunk(&self, link_id: u64, chunk: Vec<u8>) -> bool {
        let Ok(mut packets) = self.packets.lock() else {
            return false;
        };
        if !packets.enabled || chunk.is_empty() || chunk.len() > MAX_BLE_CHUNK_BYTES {
            return false;
        }
        let Packets {
            ble_links,
            inbound,
            public_fragments,
            ..
        } = &mut *packets;
        if ble_links.len() >= MAX_BLE_LINKS && !ble_links.contains_key(&link_id) {
            return false;
        }
        let Ok(now) = u64::try_from(SystemClock.now_ms()) else {
            return false;
        };
        ble_links.entry(link_id).or_default().push(&chunk, |frame| {
            let wire = if is_private_packet(&frame) {
                if !self.private_enabled {
                    return true;
                }
                frame
            } else {
                let Some(wire) = public_fragments.reassemble(frame, now, link_id) else {
                    return true;
                };
                wire
            };
            if inbound.len() >= MAX_PACKETS {
                return false;
            }
            inbound.push_back(InboundPacket {
                wire,
                link_id: self.private_enabled.then_some(link_id),
            });
            true
        })
    }

    /// Discards an unfinished frame. Late callbacks for a closed link must be
    /// ignored by the host, before it supplies the next connection.
    pub fn close_ble_link(&self, link_id: u64) {
        if let Ok(mut packets) = self.packets.lock() {
            packets.ble_links.remove(&link_id);
            packets.public_fragments.forget_link(link_id);
            packets
                .peer_routes
                .retain(|_, route| route.link_id != link_id);
            packets
                .inbound
                .retain(|packet| packet.link_id != Some(link_id));
            packets.directed.retain(|packet| packet.link_id != link_id);
        }
    }

    /// Polls verified public messages and schedules an announcement when due.
    pub fn poll_public_messages(&self) -> Result<Vec<BitChatPublicMessage>, FfiError> {
        if self.private_enabled {
            return Err(FfiError::InvalidArgument);
        }
        Ok(self
            .poll()?
            .into_iter()
            .filter(|message| message.encryption == Some(Encryption::Public))
            .filter_map(|message| {
                let Content::Text(text) = message.content else {
                    return None;
                };
                Some(BitChatPublicMessage {
                    id: message.id.to_string(),
                    sender: message.sender.address,
                    text,
                    sent_at_ms: message.sent_at_ms?,
                })
            })
            .collect())
    }

    /// Polls authenticated incoming messages and advances pending handshakes.
    pub fn poll_nearby_messages(&self) -> Result<Vec<BitChatNearbyMessage>, FfiError> {
        Ok(self
            .poll()?
            .into_iter()
            .filter_map(|message| {
                let Content::Text(text) = message.content else {
                    return None;
                };
                Some(BitChatNearbyMessage {
                    id: message.id.to_string(),
                    sender: message.sender.address,
                    text,
                    received_at_ms: message.received_at_ms?,
                    is_private: message.encryption? == Encryption::EndToEnd,
                })
            })
            .collect())
    }

    pub fn list_peers(&self) -> Result<Vec<String>, FfiError> {
        Ok(self
            .list_peer_details()?
            .into_iter()
            .map(|peer| peer.address)
            .collect())
    }

    /// The nickname comes from the signed announcement. Routing uses the address.
    pub fn list_peer_details(&self) -> Result<Vec<BitChatNearbyPeer>, FfiError> {
        let peers = self
            .manager
            .lock()
            .map_err(|_| FfiError::Busy)?
            .discover(Protocol::BitChatMesh)
            .map_err(ffi_error)?;
        let packets = self.packets.lock().map_err(|_| FfiError::Busy)?;
        Ok(packets
            .peer_routes
            .iter()
            .filter_map(|(id, route)| {
                let identity = peer_identity(*id);
                peers.contains(&identity).then(|| BitChatNearbyPeer {
                    address: identity.address,
                    nickname: route.nickname.clone(),
                })
            })
            .collect())
    }

    /// Queues a private send. The handshake and Bluetooth delivery are asynchronous.
    pub fn send_private_text(&self, peer: String, text: String) -> Result<(), FfiError> {
        self.send_private_text_tracked(peer, text).map(|_| ())
    }

    /// Returns the message ID used by authenticated delivery receipts.
    pub fn send_private_text_tracked(
        &self,
        peer: String,
        text: String,
    ) -> Result<String, FfiError> {
        let destination = Destination::Peer(ProtocolIdentity {
            protocol: Protocol::BitChatMesh,
            address: peer,
        });
        self.manager
            .lock()
            .map_err(|_| FfiError::Busy)?
            .send_text_tracked(&destination, &text, Encryption::EndToEnd)
            .map_err(ffi_error)?
            .ok_or(FfiError::InvalidArgument)
    }

    pub fn drain_delivery_receipts(&self) -> Vec<BitChatDeliveryReceipt> {
        self.packets
            .lock()
            .map(|mut packets| std::mem::take(&mut packets.receipts))
            .unwrap_or_default()
    }

    /// Each encrypted packet belongs to exactly one current BLE link.
    pub fn drain_directed_packets(&self) -> Vec<BitChatDirectedPacket> {
        self.packets
            .lock()
            .map(|mut packets| std::mem::take(&mut packets.directed))
            .unwrap_or_default()
    }

    pub fn send_public_text(&self, text: String) -> Result<(), FfiError> {
        let room = Destination::PublicRoom {
            protocol: Protocol::BitChatMesh,
            address: PUBLIC_ROOM.into(),
        };
        self.manager
            .lock()
            .map_err(|_| FfiError::Busy)?
            .send_text(&room, &text, Encryption::Public)
            .map_err(ffi_error)
    }

    pub fn drain_packets(&self) -> Vec<Vec<u8>> {
        self.packets
            .lock()
            .map(|mut packets| std::mem::take(&mut packets.outbound))
            .unwrap_or_default()
    }
}
