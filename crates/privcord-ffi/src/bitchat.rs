//! Packet interface for explicitly enabled BitChat sessions.

use super::{FfiError, SystemClock};
use privcord_crypto::bitchat::{
    gatt_frames, private::is_private_packet, verify_announcement, BlePublicStream, PublicFragments,
    PublicSender, MAX_BLE_CHUNK_BYTES, MAX_PUBLIC_PACKET_BYTES,
};
use privcord_domain::interoperability::{
    Capability, Content, Destination, Encryption, InteroperableMessage, Protocol, ProtocolIdentity,
};
use privcord_engine::interoperability::{
    bitchat::{peer_identity, BitChatAdapter, GroupStorage, PublicTransport, PUBLIC_ROOM},
    Adapter, AdapterError, AdapterState,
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

/// The host stores a device-bound group snapshot in its BitChat Keystore slot.
#[uniffi::export(with_foreign)]
pub trait BitChatGroupCallbacks: Send + Sync {
    /// None means no saved groups. An empty record indicates unreadable storage.
    fn load_bitchat_groups(&self) -> Option<Vec<u8>>;
    fn save_bitchat_groups(&self, snapshot: Vec<u8>) -> bool;
}

struct GroupStore(Arc<dyn BitChatGroupCallbacks>);

impl GroupStorage for GroupStore {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AdapterError> {
        Ok(self.0.load_bitchat_groups().map(Zeroizing::new))
    }

    fn save(&self, snapshot: &[u8]) -> Result<(), AdapterError> {
        self.0
            .save_bitchat_groups(snapshot.to_vec())
            .then_some(())
            .ok_or(AdapterError::GroupStorage)
    }
}

#[derive(uniffi::Record)]
pub struct BitChatGroup {
    pub id: String,
    pub name: String,
    pub member_count: u32,
}

impl std::fmt::Debug for BitChatGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitChatGroup").finish_non_exhaustive()
    }
}

#[derive(uniffi::Record)]
pub struct BitChatGroupInvite {
    pub group: BitChatGroup,
    pub inviter: String,
    pub token: String,
}

impl std::fmt::Debug for BitChatGroupInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitChatGroupInvite").finish_non_exhaustive()
    }
}

#[derive(uniffi::Record)]
pub struct BitChatGroupMessage {
    pub group_id: String,
    pub id: String,
    pub nickname: String,
    pub text: String,
    pub sent_at_ms: u64,
}

impl std::fmt::Debug for BitChatGroupMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitChatGroupMessage")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatGroupMember {
    pub fingerprint: String,
    pub nickname: String,
    pub is_founder: bool,
}

#[derive(Debug, uniffi::Record)]
pub struct BitChatGroupMembership {
    pub members: Vec<BitChatGroupMember>,
    pub addable_peers: Vec<String>,
}

fn group_id(value: &str) -> Result<[u8; 16], FfiError> {
    hex_id(value)
}

fn hex_id<const N: usize>(value: &str) -> Result<[u8; N], FfiError> {
    let mut id = [0; N];
    let (pairs, tail) = value.as_bytes().as_chunks::<2>();
    if !tail.is_empty() || pairs.len() != id.len() {
        return Err(FfiError::InvalidArgument);
    }
    for (byte, pair) in id.iter_mut().zip(pairs) {
        let value = std::str::from_utf8(pair).map_err(|_| FfiError::InvalidArgument)?;
        *byte = u8::from_str_radix(value, 16).map_err(|_| FfiError::InvalidArgument)?;
    }
    Ok(id)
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
        AdapterError::GroupStorage => FfiError::SecureStorage,
        _ => FfiError::Busy,
    }
}

/// A separate BitChat session. A host transports the bounded packet batches over its own GATT service.
#[derive(uniffi::Object)]
pub struct BitChatSession {
    adapter: Mutex<BitChatAdapter>,
    packets: Arc<Mutex<Packets>>,
    private_enabled: bool,
}

impl Drop for BitChatSession {
    fn drop(&mut self) {
        if let Ok(adapter) = self.adapter.get_mut() {
            adapter.stop();
        }
    }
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
        groups: Option<Arc<dyn BitChatGroupCallbacks>>,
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
        if let Some(groups) = groups {
            adapter = adapter
                .with_group_storage(Arc::new(GroupStore(groups)))
                .map_err(ffi_error)?;
        }
        Ok(Arc::new(Self {
            adapter: Mutex::new(adapter),
            packets,
            private_enabled,
        }))
    }

    fn poll(&self) -> Result<Vec<InteroperableMessage>, FfiError> {
        self.adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .receive()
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
        Self::open_mode(nickname, keys, false, None)
    }

    /// Opens a session with private messaging over attributed BLE links.
    #[uniffi::constructor]
    pub fn open_with_private(
        nickname: String,
        keys: Arc<dyn BitChatKeyCallbacks>,
    ) -> Result<Arc<Self>, FfiError> {
        Self::open_mode(nickname, keys, true, None)
    }

    #[uniffi::constructor]
    pub fn open_with_groups(
        nickname: String,
        keys: Arc<dyn BitChatKeyCallbacks>,
        groups: Arc<dyn BitChatGroupCallbacks>,
    ) -> Result<Arc<Self>, FfiError> {
        Self::open_mode(nickname, keys, true, Some(groups))
    }

    pub fn list_groups(&self) -> Result<Vec<BitChatGroup>, FfiError> {
        let adapter = self.adapter.lock().map_err(|_| FfiError::Busy)?;
        Ok(adapter
            .list_groups()
            .into_iter()
            .map(|group| BitChatGroup {
                id: privcord_domain::codec::hex(&group.id),
                name: group.name,
                member_count: group.member_count as u32,
            })
            .collect())
    }

    pub fn list_group_invites(&self) -> Result<Vec<BitChatGroupInvite>, FfiError> {
        let mut adapter = self.adapter.lock().map_err(|_| FfiError::Busy)?;
        Ok(adapter
            .pending_group_invites()
            .into_iter()
            .map(|invite| BitChatGroupInvite {
                group: BitChatGroup {
                    id: privcord_domain::codec::hex(&invite.group_id),
                    name: invite.name,
                    member_count: invite.member_count as u32,
                },
                inviter: invite.inviter.address,
                token: invite.token,
            })
            .collect())
    }

    pub fn create_group(&self, name: String, peers: Vec<String>) -> Result<String, FfiError> {
        let id = self
            .adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .create_group(&name, &peers)
            .map_err(ffi_error)?;
        Ok(privcord_domain::codec::hex(&id))
    }

    pub fn group_membership(&self, id: String) -> Result<Option<BitChatGroupMembership>, FfiError> {
        Ok(self
            .adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .group_membership(group_id(&id)?)
            .map(|membership| BitChatGroupMembership {
                members: membership
                    .members
                    .into_iter()
                    .map(|member| BitChatGroupMember {
                        fingerprint: privcord_domain::codec::hex(&member.fingerprint),
                        nickname: member.nickname,
                        is_founder: member.is_founder,
                    })
                    .collect(),
                addable_peers: membership.addable_peers,
            }))
    }

    pub fn add_group_member(&self, id: String, peer: String) -> Result<(), FfiError> {
        self.adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .add_group_member(group_id(&id)?, &peer)
            .map_err(ffi_error)
    }

    pub fn remove_group_member(&self, id: String, fingerprint: String) -> Result<(), FfiError> {
        self.adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .remove_group_member(group_id(&id)?, hex_id(&fingerprint)?)
            .map_err(ffi_error)
    }

    pub fn group_invite_targets(&self, id: String) -> Result<Vec<String>, FfiError> {
        Ok(self
            .adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .group_invite_targets(group_id(&id)?))
    }

    pub fn invite_group_peer(&self, id: String, peer: String) -> Result<(), FfiError> {
        self.adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .invite_group_peer(group_id(&id)?, &peer)
            .map_err(ffi_error)
    }

    pub fn accept_group(&self, id: String, token: String) -> Result<(), FfiError> {
        self.adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .accept_group(group_id(&id)?, &token)
            .map_err(ffi_error)
    }

    pub fn send_group_text(&self, id: String, text: String) -> Result<String, FfiError> {
        self.adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .send_group_text(group_id(&id)?, &text)
            .map_err(ffi_error)
    }

    pub fn group_storage_pending(&self) -> Result<bool, FfiError> {
        Ok(self
            .adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .group_storage_pending())
    }

    pub fn drain_group_messages(&self) -> Result<Vec<BitChatGroupMessage>, FfiError> {
        let mut adapter = self.adapter.lock().map_err(|_| FfiError::Busy)?;
        Ok(adapter
            .drain_group_messages()
            .into_iter()
            .map(|message| BitChatGroupMessage {
                group_id: privcord_domain::codec::hex(&message.group_id),
                id: message.id,
                nickname: message.nickname,
                text: message.text,
                sent_at_ms: message.timestamp_ms,
            })
            .collect())
    }

    /// A new session is disabled. Disabling it clears all undelivered packets and receive state.
    pub fn set_enabled(&self, enabled: bool) -> Result<(), FfiError> {
        let mut adapter = self.adapter.lock().map_err(|_| FfiError::Busy)?;
        if enabled {
            adapter.start().map_err(ffi_error)
        } else {
            adapter.stop();
            Ok(())
        }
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
            .adapter
            .lock()
            .map_err(|_| FfiError::Busy)?
            .discover()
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
        let mut adapter = self.adapter.lock().map_err(|_| FfiError::Busy)?;
        if adapter.state() == AdapterState::Ready
            && !adapter
                .capabilities(&destination)
                .contains(&Capability::PrivateText)
        {
            return Err(FfiError::InvalidArgument);
        }
        adapter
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
        self.adapter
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
