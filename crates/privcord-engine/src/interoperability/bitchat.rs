//! Opt-in BitChat messaging over a host's separate BLE service.

mod direct;
mod groups;

pub use groups::{GroupMemberSummary, GroupMembership, GroupMessage, GroupStorage, GroupSummary};

use super::{Adapter, AdapterError, AdapterState};
use privcord_crypto::bitchat::{
    private::is_private_packet, PublicEvent, PublicReceiver, PublicSender,
};
use privcord_domain::{
    interoperability::{
        Capability, Content, Destination, Encryption, InteroperableMessage, Protocol,
        ProtocolConversation, ProtocolIdentity, Transport,
    },
    ConversationId, MessageId,
};
use privcord_ports::Clock;
use std::{collections::HashSet, sync::Arc};
use zeroize::Zeroizing;

pub const PUBLIC_ROOM: &str = "nearby";
const MAX_POLL_PACKETS: usize = 32;
const ANNOUNCE_INTERVAL_MS: u64 = 30_000;

/// The platform owns the BitChat GATT service, including bounded framing and delivery to nearby peers.
/// One received item is a complete wire packet. Polling must never block on the radio.
pub trait PublicTransport: Send {
    fn start(&mut self) -> Result<(), AdapterError>;
    fn stop(&mut self);
    fn online(&self) -> bool;
    fn broadcast(&mut self, wire: &[u8]) -> Result<(), AdapterError>;
    /// A fresh ID for each connection to a peer. An inactive route has no ID.
    fn peer_link(&self, _peer: [u8; 8]) -> Option<u64> {
        None
    }
    /// Queue a directed packet on the selected peer link. Hosts without
    /// peer routing leave this unavailable.
    fn unicast(&mut self, _peer: [u8; 8], _wire: &[u8]) -> Result<(), AdapterError> {
        Err(AdapterError::Unavailable)
    }
    /// Reports an encrypted acknowledgment for an accepted send to this peer.
    fn delivery_confirmed(&mut self, _peer: [u8; 8], _message_id: String) {}
    fn try_receive(&mut self) -> Result<Option<Vec<u8>>, AdapterError>;
}

/// Invitation details that can be shown before the host accepts the group.
pub struct GroupInviteSummary {
    pub group_id: [u8; 16],
    pub name: String,
    pub inviter: ProtocolIdentity,
    pub token: String,
    pub member_count: usize,
}

impl std::fmt::Debug for GroupInviteSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GroupInviteSummary")
            .field("member_count", &self.member_count)
            .finish_non_exhaustive()
    }
}

pub struct BitChatAdapter {
    transport: Box<dyn PublicTransport>,
    clock: Arc<dyn Clock>,
    sender: PublicSender,
    receiver: PublicReceiver,
    started: bool,
    announced_at: Option<u64>,
    last_text_at: Option<u64>,
    direct: Option<direct::DirectSessions>,
    groups: Option<groups::Groups>,
}

impl std::fmt::Debug for BitChatAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BitChatAdapter")
            .field("started", &self.started)
            .finish_non_exhaustive()
    }
}

impl BitChatAdapter {
    pub fn new(
        transport: Box<dyn PublicTransport>,
        clock: Arc<dyn Clock>,
        sender: PublicSender,
    ) -> Self {
        Self {
            transport,
            clock,
            sender,
            receiver: PublicReceiver::default(),
            started: false,
            announced_at: None,
            last_text_at: None,
            direct: None,
            groups: None,
        }
    }

    /// Enable private sessions for a host that can route by BitChat peer ID.
    pub fn with_private_identity(
        mut self,
        secret: Zeroizing<[u8; 32]>,
    ) -> Result<Self, AdapterError> {
        self.direct = Some(
            direct::DirectSessions::new(secret, &self.sender).ok_or(AdapterError::Unavailable)?,
        );
        Ok(self)
    }

    pub fn with_group_storage(
        mut self,
        storage: Arc<dyn GroupStorage>,
    ) -> Result<Self, AdapterError> {
        if self.direct.is_none() {
            return Err(AdapterError::ProtectionUnavailable);
        }
        let owner = self
            .sender
            .group_identity()
            .ok_or(AdapterError::Unavailable)?;
        self.groups = Some(groups::Groups::open(owner, storage)?);
        Ok(self)
    }

    pub fn list_groups(&self) -> Vec<GroupSummary> {
        self.groups
            .as_ref()
            .map_or_else(Vec::new, groups::Groups::summaries)
    }

    pub fn create_group(
        &mut self,
        name: &str,
        addresses: &[String],
    ) -> Result<[u8; 16], AdapterError> {
        self.ready()?;
        if !(1..=7).contains(&addresses.len()) {
            return Err(AdapterError::Unsupported);
        }
        let peers: Vec<_> = addresses
            .iter()
            .map(|address| {
                let id = direct::peer_address(address)?;
                (id != self.sender.id() && self.transport.peer_link(id).is_some()).then_some(())?;
                self.receiver.peers().find(|peer| peer.id() == id)
            })
            .collect::<Option<_>>()
            .ok_or(AdapterError::Unavailable)?;
        let signer = self
            .sender
            .group_identity()
            .ok_or(AdapterError::Unavailable)?;
        let signed =
            privcord_crypto::bitchat::group::GroupState::create(&self.sender, name, &peers)
                .ok_or(AdapterError::Unsupported)?;
        let state =
            privcord_crypto::bitchat::group::GroupState::verify_invite(&signed, signer, signer)
                .ok_or(AdapterError::Unavailable)?;
        let id = state.epoch().id;
        self.groups
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?
            .accept(&groups::VerifiedGroup::new(state, &signed, signer))?;
        Ok(id)
    }

    pub fn group_membership(&self, id: [u8; 16]) -> Option<GroupMembership> {
        let groups = self.groups.as_ref()?;
        groups.membership(
            id,
            self.receiver
                .peers()
                .filter(|peer| self.transport.peer_link(peer.id()).is_some())
                .map(|peer| (hex(&peer.id()), peer.group_identity())),
        )
    }

    pub fn add_group_member(&mut self, id: [u8; 16], address: &str) -> Result<(), AdapterError> {
        self.ready()?;
        let peer = direct::peer_address(address).ok_or(AdapterError::Unsupported)?;
        let known = self
            .receiver
            .peers()
            .find(|known| known.id() == peer)
            .filter(|_| self.transport.peer_link(peer).is_some())
            .ok_or(AdapterError::Unavailable)?;
        self.groups
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?
            .change_membership(
                id,
                &self.sender,
                privcord_crypto::bitchat::group::GroupMembershipChange::Add(known),
            )
    }

    pub fn remove_group_member(
        &mut self,
        id: [u8; 16],
        fingerprint: [u8; 32],
    ) -> Result<(), AdapterError> {
        self.ready()?;
        let groups = self
            .groups
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?;
        let member = groups
            .member_by_fingerprint(id, fingerprint)
            .ok_or(AdapterError::Unsupported)?;
        groups.change_membership(
            id,
            &self.sender,
            privcord_crypto::bitchat::group::GroupMembershipChange::Remove(member),
        )
    }

    pub fn group_invite_targets(&self, id: [u8; 16]) -> Vec<String> {
        let Some(groups) = self
            .groups
            .as_ref()
            .filter(|_| self.state() == AdapterState::Ready)
        else {
            return Vec::new();
        };
        self.receiver
            .peers()
            .filter(|peer| {
                self.transport.peer_link(peer.id()).is_some()
                    && groups.invitation(id, peer.group_identity()).is_some()
            })
            .map(|peer| hex(&peer.id()))
            .collect()
    }

    pub fn invite_group_peer(&mut self, id: [u8; 16], address: &str) -> Result<(), AdapterError> {
        self.ready()?;
        let now = self.now()?;
        let peer = direct::peer_address(address).ok_or(AdapterError::Unsupported)?;
        let known = self
            .receiver
            .peers()
            .find(|known| known.id() == peer)
            .ok_or(AdapterError::Unavailable)?;
        let groups = self
            .groups
            .as_ref()
            .ok_or(AdapterError::ProtectionUnavailable)?;
        self.direct
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?
            .invite(self.transport.as_mut(), known, id, groups, now)
    }

    pub fn accept_group(&mut self, id: [u8; 16], token: &str) -> Result<(), AdapterError> {
        self.ready()?;
        let now = self.now()?;
        let groups = self
            .groups
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?;
        let direct = self
            .direct
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?;
        direct.expire_invites(now);
        direct.accept_invite(id, token, groups)
    }

    pub fn send_group_text(&mut self, id: [u8; 16], text: &str) -> Result<String, AdapterError> {
        self.ready()?;
        let now = self.now()?;
        let groups = self
            .groups
            .as_mut()
            .ok_or(AdapterError::ProtectionUnavailable)?;
        groups.flush()?;
        let (message_id, wire) = groups
            .send(id, &self.sender, text, now)
            .ok_or(AdapterError::Unsupported)?;
        self.transport.broadcast(&wire)?;
        Ok(message_id)
    }

    pub fn group_storage_pending(&self) -> bool {
        self.groups.as_ref().is_some_and(groups::Groups::needs_save)
    }

    pub fn drain_group_messages(&mut self) -> Vec<GroupMessage> {
        self.groups
            .as_mut()
            .map_or_else(Vec::new, groups::Groups::drain)
    }

    pub fn pending_group_invites(&mut self) -> Vec<GroupInviteSummary> {
        let Ok(now) = self.now() else {
            return Vec::new();
        };
        let Some(direct) = &mut self.direct else {
            return Vec::new();
        };
        direct.expire_invites(now);
        direct.group_invites()
    }

    fn ready(&self) -> Result<(), AdapterError> {
        match self.state() {
            AdapterState::Ready => Ok(()),
            AdapterState::Disabled => Err(AdapterError::Disabled),
            _ => Err(AdapterError::Unavailable),
        }
    }

    fn now(&self) -> Result<u64, AdapterError> {
        u64::try_from(self.clock.now_ms()).map_err(|_| AdapterError::Unavailable)
    }

    fn announce_if_due(&mut self, now: u64) -> Result<(), AdapterError> {
        if self
            .announced_at
            .is_none_or(|last| now.saturating_sub(last) >= ANNOUNCE_INTERVAL_MS)
        {
            let wire = self.sender.announce(now).ok_or(AdapterError::Unavailable)?;
            self.transport.broadcast(&wire)?;
            self.announced_at = Some(now);
        }
        Ok(())
    }
}

fn is_public_room(destination: &Destination) -> bool {
    matches!(destination, Destination::PublicRoom { protocol: Protocol::BitChatMesh, address } if address == PUBLIC_ROOM)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut id = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(id, "{byte:02x}");
    }
    id
}

pub fn peer_identity(peer: [u8; 8]) -> ProtocolIdentity {
    ProtocolIdentity {
        protocol: Protocol::BitChatMesh,
        address: hex(&peer),
    }
}

impl Adapter for BitChatAdapter {
    fn protocol(&self) -> Protocol {
        Protocol::BitChatMesh
    }

    fn start(&mut self) -> Result<(), AdapterError> {
        if !self.started {
            self.transport
                .start()
                .inspect_err(|_| self.transport.stop())?;
            self.started = true;
        }
        Ok(())
    }

    fn stop(&mut self) {
        if self.started {
            self.transport.stop();
            self.started = false;
            self.announced_at = None;
            self.receiver = PublicReceiver::default();
            if let Some(direct) = &mut self.direct {
                direct.clear();
            }
            if let Some(groups) = &mut self.groups {
                let _ = groups.flush();
                groups.clear_messages();
            }
        }
    }

    fn state(&self) -> AdapterState {
        if !self.started {
            AdapterState::Disabled
        } else if self.transport.online() {
            AdapterState::Ready
        } else {
            AdapterState::Offline
        }
    }

    fn discover(&mut self) -> Result<Vec<ProtocolIdentity>, AdapterError> {
        self.ready()?;
        let own = self.sender.id();
        Ok(self
            .receiver
            .peers()
            .map(|peer| peer.id())
            .filter(|id| *id != own)
            .map(peer_identity)
            .collect())
    }

    fn capabilities(&self, destination: &Destination) -> HashSet<Capability> {
        if self.state() != AdapterState::Ready {
            return HashSet::new();
        }
        if is_public_room(destination) {
            return HashSet::from([Capability::PublicText, Capability::Offline]);
        }
        if let Destination::Peer(peer) = destination {
            if self.direct.is_some()
                && peer.protocol == Protocol::BitChatMesh
                && self
                    .receiver
                    .peers()
                    .any(|known| known.id() != self.sender.id() && hex(&known.id()) == peer.address)
            {
                return HashSet::from([
                    Capability::PrivateText,
                    Capability::Offline,
                    Capability::DeliveryReceipts,
                ]);
            }
        }
        HashSet::new()
    }

    fn send_text(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<(), AdapterError> {
        self.send_text_tracked(destination, text, encryption)
            .map(|_| ())
    }

    fn send_text_tracked(
        &mut self,
        destination: &Destination,
        text: &str,
        encryption: Encryption,
    ) -> Result<Option<String>, AdapterError> {
        self.ready()?;
        if let (Destination::Peer(peer), Encryption::EndToEnd) = (destination, encryption) {
            if peer.protocol != Protocol::BitChatMesh {
                return Err(AdapterError::Unsupported);
            }
            let now = self.now()?;
            let address = direct::peer_address(&peer.address).ok_or(AdapterError::Unsupported)?;
            let direct = self
                .direct
                .as_mut()
                .ok_or(AdapterError::ProtectionUnavailable)?;
            return direct
                .send(self.transport.as_mut(), &self.receiver, address, text, now)
                .map(Some);
        }
        if !is_public_room(destination) || encryption != Encryption::Public {
            return Err(AdapterError::ProtectionUnavailable);
        }
        let now = self.now()?;
        // A signature over identical text and millisecond timestamps would look like one message.
        let timestamp = self
            .last_text_at
            .map_or(now, |last| now.max(last.saturating_add(1)));
        let wire = self
            .sender
            .text(text, timestamp)
            .ok_or(AdapterError::Unsupported)?;
        self.announce_if_due(now)?;
        self.transport.broadcast(&wire)?;
        self.last_text_at = Some(timestamp);
        Ok(None)
    }

    fn receive(&mut self) -> Result<Vec<InteroperableMessage>, AdapterError> {
        self.ready()?;
        let now = self.now()?;
        // A failed broadcast should not prevent reading packets already delivered by the radio.
        let _ = self.announce_if_due(now);
        if let Some(direct) = &mut self.direct {
            direct.reap(self.transport.as_ref());
            direct.expire_invites(now);
        }
        let mut messages = Vec::new();
        for _ in 0..MAX_POLL_PACKETS {
            let Some(wire) = (match self.transport.try_receive() {
                Ok(wire) => wire,
                Err(error) if messages.is_empty() => return Err(error),
                Err(_) => break,
            }) else {
                break;
            };
            if is_private_packet(&wire) {
                if let Some(message) = self.direct.as_mut().and_then(|direct| {
                    direct.receive(
                        self.transport.as_mut(),
                        &self.receiver,
                        &wire,
                        now,
                        self.groups.as_mut(),
                    )
                }) {
                    messages.push(message);
                }
                continue;
            }
            if privcord_crypto::bitchat::group::is_group_packet(&wire) {
                if let Some(groups) = &mut self.groups {
                    groups.receive(&wire, now);
                }
                continue;
            }
            let Some(PublicEvent::Text {
                sender,
                text,
                timestamp_ms,
                id,
            }) = self.receiver.receive(&wire, now)
            else {
                continue;
            };
            if sender == self.sender.id() {
                continue;
            }
            let external_id = hex(&id);
            let id = MessageId::new(external_id.clone()).map_err(|_| AdapterError::Unavailable)?;
            messages.push(InteroperableMessage {
                id,
                external_id: Some(external_id),
                sender: peer_identity(sender),
                destination: Destination::PublicRoom {
                    protocol: Protocol::BitChatMesh,
                    address: PUBLIC_ROOM.into(),
                },
                conversation: ProtocolConversation {
                    protocol: Protocol::BitChatMesh,
                    id: ConversationId::Channel(PUBLIC_ROOM.into()),
                },
                content: Content::Text(text.into()),
                sent_at_ms: Some(timestamp_ms),
                received_at_ms: Some(now),
                delivery: None,
                encryption: Some(Encryption::Public),
                transport: Some(Transport::Bluetooth),
                expires_at_ms: None,
                metadata: None,
            });
        }
        if let Some(groups) = &mut self.groups {
            let _ = groups.flush();
            if let Some(direct) = &mut self.direct {
                direct.flush_invites(self.transport.as_mut(), &self.receiver, groups, now);
                direct.sync_rotations(self.transport.as_mut(), &self.receiver, groups, now);
            }
        }
        Ok(messages)
    }
}

impl Drop for BitChatAdapter {
    fn drop(&mut self) {
        self.stop();
    }
}
