use super::{
    groups::{Groups, VerifiedGroup},
    hex, peer_identity, AdapterError, GroupInviteSummary, PublicTransport,
};
use privcord_crypto::{
    bitchat::{
        group::{GroupIdentity, GroupState, GroupUpdate},
        private::{
            decode_packet, encode_packet, private_peer_id, PrivateFragments, PrivateHandshake,
            PrivatePacketKind, PrivatePayload, PrivatePeerState, PrivateText, PrivateTransport,
        },
        PublicReceiver, PublicSender,
    },
    kdf::sha256_hex,
    rng::{random_array, OsEntropy},
};
use privcord_domain::{
    interoperability::{
        Content, Destination, Encryption, InteroperableMessage, Protocol, ProtocolConversation,
        Transport,
    },
    signaling::SeenSet,
    ConversationId, MessageId, UserId,
};
use std::collections::{BTreeMap, VecDeque};
use zeroize::Zeroizing;

const MAX_PEERS: usize = 8;
const MAX_AWAITING_ACK: usize = 100;
const MAX_PENDING_INVITES: usize = 8;
const INVITE_TIMEOUT_MS: u64 = 120_000;

type Peer = [u8; 8];

#[derive(Default)]
struct Session {
    link_id: u64,
    pending: Option<PrivateHandshake>,
    ready: Option<PrivateTransport>,
    peer_state: Option<PrivatePeerState>,
    queued: Option<PrivateText>,
    queued_invite: Option<[u8; 16]>,
    rotations_sent: BTreeMap<[u8; 16], u32>,
    awaiting_ack: VecDeque<String>,
}

struct PendingInvite {
    group: VerifiedGroup,
    expires_at_ms: u64,
    inviter: Peer,
}

pub(super) struct DirectSessions {
    secret: Zeroizing<[u8; 32]>,
    local: Peer,
    local_state: PrivatePeerState,
    local_group: GroupIdentity,
    pending_invites: BTreeMap<[u8; 16], PendingInvite>,
    peers: BTreeMap<Peer, Session>,
    seen: SeenSet,
    fragments: PrivateFragments,
}

impl DirectSessions {
    pub(super) fn new(secret: Zeroizing<[u8; 32]>, sender: &PublicSender) -> Option<Self> {
        let local = sender.id();
        let signing_key = sender.signing_public_key()?;
        let local_group = sender.group_identity()?;
        (private_peer_id(&secret)? == local).then(|| Self {
            secret,
            local,
            // Private text and delivery receipts do not have capability bits.
            local_state: PrivatePeerState {
                capabilities: 0,
                signing_key,
            },
            local_group,
            pending_invites: BTreeMap::new(),
            peers: BTreeMap::new(),
            seen: SeenSet::new(4096),
            fragments: PrivateFragments::default(),
        })
    }

    pub(super) fn clear(&mut self) {
        self.peers.clear();
        self.pending_invites.clear();
        self.seen = SeenSet::new(4096);
        self.fragments = PrivateFragments::default();
    }

    pub(super) fn expire_invites(&mut self, now: u64) {
        self.pending_invites
            .retain(|_, invite| now < invite.expires_at_ms);
    }

    pub(super) fn group_invites(&self) -> Vec<GroupInviteSummary> {
        self.pending_invites
            .values()
            .map(|invite| GroupInviteSummary {
                group_id: invite.group.state.epoch().id,
                name: invite.group.state.name().into(),
                inviter: peer_identity(invite.inviter),
                token: invite.group.token(),
                member_count: invite.group.state.members().len(),
            })
            .collect()
    }

    pub(super) fn accept_invite(
        &mut self,
        id: [u8; 16],
        token: &str,
        groups: &mut Groups,
    ) -> Result<(), AdapterError> {
        let invite = self
            .pending_invites
            .get(&id)
            .ok_or(AdapterError::Unavailable)?;
        if invite.group.token() != token {
            return Err(AdapterError::Unavailable);
        }
        groups.accept(&invite.group)?;
        self.pending_invites.remove(&id);
        Ok(())
    }

    fn update_pending_invite(
        &mut self,
        id: [u8; 16],
        signer: GroupIdentity,
        signed: &[u8],
    ) -> Option<bool> {
        let pending = self.pending_invites.get_mut(&id)?;
        match pending
            .group
            .state
            .verify_update(signed, signer, self.local_group)?
        {
            GroupUpdate::Active(state) => {
                pending.group = VerifiedGroup::new(state, signed, signer);
                Some(false)
            }
            GroupUpdate::Removed(_) => {
                self.pending_invites.remove(&id);
                Some(true)
            }
        }
    }

    pub(super) fn reap(&mut self, radio: &dyn PublicTransport) {
        self.peers.retain(|peer, session| {
            if radio.peer_link(*peer) != Some(session.link_id) {
                return false;
            }
            if session
                .pending
                .as_ref()
                .is_some_and(PrivateHandshake::is_expired)
            {
                session.pending = None;
                session.queued = None;
                session.queued_invite = None;
            }
            if session
                .ready
                .as_ref()
                .is_some_and(PrivateTransport::is_expired)
            {
                session.ready = None;
                session.peer_state = None;
            }
            session.ready.is_some() || session.pending.is_some()
        });
    }

    pub(super) fn send(
        &mut self,
        radio: &mut dyn PublicTransport,
        public: &PublicReceiver,
        peer: Peer,
        text: &str,
        now: u64,
    ) -> Result<String, AdapterError> {
        if text.is_empty() || text.len() > 255 || peer == self.local {
            return Err(AdapterError::Unsupported);
        }
        let known = public
            .peers()
            .find(|entry| entry.id() == peer)
            .ok_or(AdapterError::Unavailable)?;
        self.reap(radio);
        let link_id = radio.peer_link(peer).ok_or(AdapterError::Unavailable)?;
        if self.peers.len() >= MAX_PEERS && !self.peers.contains_key(&peer) {
            return Err(AdapterError::Unavailable);
        }
        let session = self.peers.entry(peer).or_insert_with(|| Session {
            link_id,
            ..Session::default()
        });
        if session.queued.is_some() {
            return Err(AdapterError::Unavailable);
        }
        let mut id = random_array::<16>(&mut OsEntropy).map_err(|_| AdapterError::Unavailable)?;
        if let Some(version) = id.get_mut(6) {
            *version = (*version & 0x0f) | 0x40;
        }
        if let Some(variant) = id.get_mut(8) {
            *variant = (*variant & 0x3f) | 0x80;
        }
        let mut message_id = hex(&id);
        for index in [20, 16, 12, 8] {
            message_id.insert(index, '-');
        }
        let message = PrivateText {
            message_id,
            text: text.into(),
        };
        let message_id = message.message_id.clone();
        if let Some(ready) = &mut session.ready {
            let cipher = ready.seal_text(&message).ok_or(AdapterError::Unavailable)?;
            send_packet(
                radio,
                PrivatePacketKind::Transport,
                self.local,
                peer,
                now,
                &cipher,
            )?;
            track_ack(&mut session.awaiting_ack, message.message_id);
            return Ok(message_id);
        }
        if session.pending.is_none() {
            let (pending, first) =
                PrivateHandshake::initiate(&self.secret, known).ok_or(AdapterError::Unavailable)?;
            send_packet(
                radio,
                PrivatePacketKind::Handshake,
                self.local,
                peer,
                now,
                &first,
            )?;
            session.pending = Some(pending);
        }
        session.queued = Some(message);
        Ok(message_id)
    }

    pub(super) fn invite(
        &mut self,
        radio: &mut dyn PublicTransport,
        known: &privcord_crypto::bitchat::PublicPeer,
        id: [u8; 16],
        groups: &Groups,
        now: u64,
    ) -> Result<(), AdapterError> {
        let peer = known.id();
        let signed = groups
            .invitation(id, known.group_identity())
            .ok_or(AdapterError::Unsupported)?;
        self.reap(radio);
        let link_id = radio.peer_link(peer).ok_or(AdapterError::Unavailable)?;
        if self.peers.len() >= MAX_PEERS && !self.peers.contains_key(&peer) {
            return Err(AdapterError::Unavailable);
        }
        let session = self.peers.entry(peer).or_insert_with(|| Session {
            link_id,
            ..Session::default()
        });
        if session.queued_invite.is_some_and(|queued| queued != id) {
            return Err(AdapterError::Unavailable);
        }
        if session.peer_state.is_some() {
            let ready = session.ready.as_mut().ok_or(AdapterError::Unavailable)?;
            let cipher = ready
                .seal_group_invite(signed)
                .ok_or(AdapterError::Unavailable)?;
            send_packet(
                radio,
                PrivatePacketKind::Transport,
                self.local,
                peer,
                now,
                &cipher,
            )?;
            session.queued_invite = None;
            return Ok(());
        }
        if session.pending.is_none() && session.ready.is_none() {
            let (pending, first) =
                PrivateHandshake::initiate(&self.secret, known).ok_or(AdapterError::Unavailable)?;
            send_packet(
                radio,
                PrivatePacketKind::Handshake,
                self.local,
                peer,
                now,
                &first,
            )?;
            session.pending = Some(pending);
        }
        session.queued_invite = Some(id);
        Ok(())
    }

    pub(super) fn flush_invites(
        &mut self,
        radio: &mut dyn PublicTransport,
        public: &PublicReceiver,
        groups: &Groups,
        now: u64,
    ) {
        for (peer, session) in &mut self.peers {
            let Some(id) = session.queued_invite else {
                continue;
            };
            if session.peer_state.is_none() {
                continue;
            }
            let Some(signed) = public
                .peers()
                .find(|known| known.id() == *peer)
                .and_then(|known| groups.invitation(id, known.group_identity()))
            else {
                session.queued_invite = None;
                continue;
            };
            let Some(cipher) = session
                .ready
                .as_mut()
                .and_then(|ready| ready.seal_group_invite(signed))
            else {
                continue;
            };
            if send_packet(
                radio,
                PrivatePacketKind::Transport,
                self.local,
                *peer,
                now,
                &cipher,
            )
            .is_ok()
            {
                session.queued_invite = None;
            }
        }
    }

    pub(super) fn sync_rotations(
        &mut self,
        radio: &mut dyn PublicTransport,
        public: &PublicReceiver,
        groups: &Groups,
        now: u64,
    ) {
        for known in public.peers() {
            let peer = known.id();
            let Some(link_id) = radio.peer_link(peer).filter(|_| peer != self.local) else {
                continue;
            };
            let mut deliveries = groups.rotation_deliveries(known.group_identity());
            if let Some(session) = self.peers.get_mut(&peer) {
                let Some(ready) = session
                    .ready
                    .as_mut()
                    .filter(|_| session.peer_state.is_some())
                else {
                    continue;
                };
                let Some((id, epoch, is_member, signed)) = deliveries
                    .find(|(id, epoch, _, _)| session.rotations_sent.get(id) != Some(epoch))
                else {
                    continue;
                };
                // An invite also advances the epoch of a known group. This
                // reaches roster members even if their first invite never arrived.
                let cipher = if is_member {
                    ready.seal_group_invite(signed)
                } else {
                    ready.seal_group_update(signed)
                };
                if let Some(cipher) = cipher {
                    if send_packet(
                        radio,
                        PrivatePacketKind::Transport,
                        self.local,
                        peer,
                        now,
                        &cipher,
                    )
                    .is_ok()
                    {
                        session.rotations_sent.insert(id, epoch);
                    }
                }
            } else if self.peers.len() < MAX_PEERS && deliveries.next().is_some() {
                if let Some((pending, first)) = PrivateHandshake::initiate(&self.secret, known) {
                    if send_packet(
                        radio,
                        PrivatePacketKind::Handshake,
                        self.local,
                        peer,
                        now,
                        &first,
                    )
                    .is_ok()
                    {
                        self.peers.insert(
                            peer,
                            Session {
                                link_id,
                                pending: Some(pending),
                                ..Session::default()
                            },
                        );
                    }
                }
            }
        }
    }

    pub(super) fn receive(
        &mut self,
        radio: &mut dyn PublicTransport,
        public: &PublicReceiver,
        wire: &[u8],
        now: u64,
        groups: Option<&mut Groups>,
    ) -> Option<InteroperableMessage> {
        let wire = self
            .fragments
            .reassemble(wire, self.local, now, |peer| radio.peer_link(peer))?;
        let (kind, known, payload) = decode_packet(&wire, self.local, now, public)?;
        let peer = known.id();
        self.reap(radio);
        let link_id = radio.peer_link(peer)?;
        if kind == PrivatePacketKind::Handshake && payload.len() == 32 {
            if self.peers.len() >= MAX_PEERS && !self.peers.contains_key(&peer) {
                return None;
            }
            let session = self.peers.entry(peer).or_insert_with(|| Session {
                link_id,
                ..Session::default()
            });
            if session
                .pending
                .as_ref()
                .is_some_and(|pending| !pending.waiting_for_reply() || self.local < peer)
            {
                return None;
            }
            let (pending, response) = PrivateHandshake::respond(&self.secret, known, &payload)?;
            send_packet(radio, kind, self.local, peer, now, &response).ok()?;
            session.pending = Some(pending);
            return None;
        }
        let session = self.peers.get_mut(&peer)?;
        if kind == PrivatePacketKind::Handshake {
            let wait = session.pending.as_ref()?;
            if payload.len() != if wait.waiting_for_reply() { 96 } else { 64 } {
                return None;
            }
            let queued = session.queued.take();
            let (ready, reply) = session.pending.take()?.finish(&payload)?;
            if let Some(reply) = reply {
                send_packet(radio, kind, self.local, peer, now, &reply).ok()?;
            }
            let ready = session.ready.insert(ready);
            session.peer_state = None;
            session.rotations_sent.clear();
            session.awaiting_ack.clear();
            if let Some(state) = ready.seal_peer_state(&self.local_state) {
                let _ = send_packet(
                    radio,
                    PrivatePacketKind::Transport,
                    self.local,
                    peer,
                    now,
                    &state,
                );
            }
            if let Some(text) = queued {
                let cipher = ready.seal_text(&text)?;
                send_packet(
                    radio,
                    PrivatePacketKind::Transport,
                    self.local,
                    peer,
                    now,
                    &cipher,
                )
                .ok()?;
                track_ack(&mut session.awaiting_ack, text.message_id);
            }
            return None;
        }

        let ready = session.ready.as_mut()?;
        let text = match ready.open_payload(&payload)? {
            PrivatePayload::Text(text) => text,
            PrivatePayload::Delivered(id) => {
                if let Some(index) = session
                    .awaiting_ack
                    .iter()
                    .position(|pending| *pending == id)
                {
                    session.awaiting_ack.remove(index);
                    radio.delivery_confirmed(peer, id);
                }
                return None;
            }
            PrivatePayload::PeerState(state) => {
                if state.signing_key != known.signing_public_key()
                    || session
                        .peer_state
                        .as_ref()
                        .is_some_and(|prior| *prior != state)
                {
                    session.ready = None;
                    session.peer_state = None;
                    session.awaiting_ack.clear();
                    session.queued_invite = None;
                } else {
                    session.peer_state = Some(state);
                }
                return None;
            }
            PrivatePayload::GroupInvite(invite) => {
                session.peer_state.as_ref()?;
                let signed = invite.signed_payload();
                let id = GroupState::state_group_id(signed)?;
                let signer = known.group_identity();
                if groups.as_ref().is_some_and(|groups| groups.is_active(id)) {
                    groups?.apply_update(signer, signed)?;
                } else if self.pending_invites.contains_key(&id) {
                    if self.update_pending_invite(id, signer, signed)? {
                        let _ = groups.and_then(|groups| groups.apply_update(signer, signed));
                    }
                } else if self.pending_invites.len() < MAX_PENDING_INVITES {
                    let state = GroupState::verify_invite(signed, signer, self.local_group)?;
                    if groups
                        .as_ref()
                        .is_some_and(|groups| !groups.permits_invite(&state, signer))
                    {
                        return None;
                    }
                    self.pending_invites.insert(
                        id,
                        PendingInvite {
                            group: VerifiedGroup::new(state, signed, signer),
                            expires_at_ms: now.saturating_add(INVITE_TIMEOUT_MS),
                            inviter: peer,
                        },
                    );
                }
                return None;
            }
            PrivatePayload::GroupUpdate(update) => {
                session.peer_state.as_ref()?;
                let signed = update.signed_payload();
                let signer = known.group_identity();
                let id = GroupState::state_group_id(signed)?;
                if self.pending_invites.contains_key(&id) {
                    if self.update_pending_invite(id, signer, signed)? {
                        let _ = groups.and_then(|groups| groups.apply_update(signer, signed));
                    }
                } else {
                    groups?.apply_update(signer, signed)?;
                }
                return None;
            }
        };
        let mut scoped = Vec::from(peer);
        scoped.extend_from_slice(text.message_id.as_bytes());
        let unique = sha256_hex(&scoped);
        if !self.seen.first_time(&unique) {
            return None;
        }
        let sender = peer_identity(peer);
        let conversation = ConversationId::Direct(UserId::new(sender.address.clone()).ok()?);
        let id = MessageId::new(unique).ok()?;
        if let Some(receipt) = ready.seal_delivered(&text.message_id) {
            let _ = send_packet(
                radio,
                PrivatePacketKind::Transport,
                self.local,
                peer,
                now,
                &receipt,
            );
        }
        Some(InteroperableMessage {
            id,
            external_id: Some(text.message_id),
            sender,
            destination: Destination::Peer(peer_identity(self.local)),
            conversation: ProtocolConversation {
                protocol: Protocol::BitChatMesh,
                id: conversation,
            },
            content: Content::Text(text.text),
            // The directed header's timestamp is outside the authenticated payload.
            sent_at_ms: None,
            received_at_ms: Some(now),
            delivery: None,
            encryption: Some(Encryption::EndToEnd),
            transport: Some(Transport::Bluetooth),
            expires_at_ms: None,
            metadata: None,
        })
    }
}

fn track_ack(queue: &mut VecDeque<String>, id: String) {
    if queue.len() == MAX_AWAITING_ACK {
        queue.pop_front();
    }
    queue.push_back(id);
}

fn send_packet(
    radio: &mut dyn PublicTransport,
    kind: PrivatePacketKind,
    local: Peer,
    peer: Peer,
    now: u64,
    payload: &[u8],
) -> Result<(), AdapterError> {
    let wire = encode_packet(kind, local, peer, now, payload).ok_or(AdapterError::Unsupported)?;
    radio.unicast(peer, &wire)
}

pub(super) fn peer_address(address: &str) -> Option<Peer> {
    if !address.is_ascii() || address.len() != 16 {
        return None;
    }
    let mut peer = [0; 8];
    for (index, byte) in peer.iter_mut().enumerate() {
        *byte = u8::from_str_radix(address.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    (hex(&peer) == address).then_some(peer)
}
