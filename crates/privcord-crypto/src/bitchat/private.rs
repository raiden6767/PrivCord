//! BitChat Noise XX handshakes and encrypted transport bound to signed peer announcements.

use std::{
    borrow::Cow,
    collections::BTreeSet,
    time::{Duration, Instant},
};

use super::{
    peer_id, take, FragmentAssembler, Packet, PublicPeer, PublicReceiver, BROADCAST, FRAGMENT,
    HAS_RECIPIENT, MAX_PAYLOAD, NOISE_HANDSHAKE, NOISE_TRANSPORT,
};
use snow::{Builder, HandshakeState, StatelessTransportState};
use zeroize::Zeroizing;

const PROTOCOL: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const SESSION_LIFETIME: Duration = Duration::from_secs(60 * 60);
const MESSAGE_LIMIT: u32 = 10_000;
const REPLAY_WINDOW: u32 = 1_024;
const NONCE_BYTES: usize = 4;
const TAG_BYTES: usize = 16;
pub(super) const MAX_PRIVATE_PLAINTEXT: usize = MAX_PAYLOAD - NONCE_BYTES - TAG_BYTES;

/// BitChat packet types containing Noise handshakes or encrypted transport data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivatePacketKind {
    Handshake,
    Transport,
}

pub fn private_peer_id(secret: &[u8; 32]) -> Option<[u8; 8]> {
    if secret == &[0; 32] {
        return None;
    }
    let secret = x25519_dalek::StaticSecret::from(*secret);
    Some(peer_id(&x25519_dalek::PublicKey::from(&secret).to_bytes()))
}

/// Identifies directed Noise frames and directed fragments before codec validation.
pub fn is_private_packet(wire: &[u8]) -> bool {
    match wire.get(1) {
        Some(&NOISE_HANDSHAKE | &NOISE_TRANSPORT) => true,
        Some(&FRAGMENT) if wire.get(11).is_some_and(|flags| flags & HAS_RECIPIENT != 0) => {
            let offset = match wire.first() {
                Some(1) => 22,
                Some(2) => 24,
                _ => return false,
            };
            wire.get(offset..offset + 8)
                .is_some_and(|recipient| recipient != BROADCAST)
        }
        _ => false,
    }
}

/// Bounded directed reassembly. Replacing the peer route starts a separate fragment set.
#[derive(Default)]
pub struct PrivateFragments(FragmentAssembler);

impl std::fmt::Debug for PrivateFragments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateFragments").finish_non_exhaustive()
    }
}

impl PrivateFragments {
    pub fn reassemble<'wire>(
        &mut self,
        wire: &'wire [u8],
        local: [u8; 8],
        now: u64,
        link_for_peer: impl FnOnce([u8; 8]) -> Option<u64>,
    ) -> Option<Cow<'wire, [u8]>> {
        if wire.get(1) != Some(&FRAGMENT) {
            return Some(Cow::Borrowed(wire));
        }
        let (fragment, _) = Packet::decode_wire(wire, now)?;
        if fragment.recipient != Some(local) || fragment.sender == local {
            return None;
        }
        let link = link_for_peer(fragment.sender)?;
        self.0.add(&fragment, now, link).map(Cow::Owned)
    }
}

/// Encodes the directed BitChat header. The payload is already a Noise value.
pub fn encode_packet(
    kind: PrivatePacketKind,
    sender: [u8; 8],
    recipient: [u8; 8],
    timestamp: u64,
    payload: &[u8],
) -> Option<Vec<u8>> {
    if sender == recipient
        || recipient == BROADCAST
        || payload.is_empty()
        || payload.len() > MAX_PAYLOAD
    {
        return None;
    }
    let kind = match kind {
        PrivatePacketKind::Handshake => NOISE_HANDSHAKE,
        PrivatePacketKind::Transport => NOISE_TRANSPORT,
    };
    Some(
        Packet {
            version: 1,
            kind,
            timestamp,
            sender,
            recipient: Some(recipient),
            route: None,
            wire_payload: payload,
            compressed: false,
        }
        .encode(7, None),
    )
}

/// Parses a directed frame from a known peer. When the sender supplies
/// an outer signature, it must verify against the pinned signing key.
/// Noise authentication is still required before accepting its contents.
pub fn decode_packet<'wire, 'peers>(
    wire: &'wire [u8],
    local: [u8; 8],
    now: u64,
    peers: &'peers PublicReceiver,
) -> Option<(PrivatePacketKind, &'peers PublicPeer, Cow<'wire, [u8]>)> {
    let kind = match *wire.get(1)? {
        NOISE_HANDSHAKE => PrivatePacketKind::Handshake,
        NOISE_TRANSPORT => PrivatePacketKind::Transport,
        _ => return None,
    };
    let (packet, signature) = Packet::decode_wire(wire, now)?;
    if packet.recipient != Some(local) || packet.sender == local {
        return None;
    }
    let peer = peers.peers().find(|peer| peer.id() == packet.sender)?;
    if let Some(signature) = signature {
        packet.verify(&peer.signing_key, signature)?;
    }
    Some((kind, peer, packet.payload()?))
}

/// A pending handshake. The expected static key comes from a verified BitChat announcement.
pub struct PrivateHandshake {
    state: HandshakeState,
    expected_key: [u8; 32],
    deadline: Instant,
}

impl std::fmt::Debug for PrivateHandshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateHandshake").finish_non_exhaustive()
    }
}

impl PrivateHandshake {
    fn new(local_secret: &[u8; 32], expected: &PublicPeer, initiator: bool) -> Option<Self> {
        if local_secret == &[0; 32] || expected.noise_key == [0; 32] {
            return None;
        }
        let builder = Builder::new(PROTOCOL.parse().ok()?)
            .local_private_key(local_secret)
            .ok()?;
        let state = if initiator {
            builder.build_initiator().ok()?
        } else {
            builder.build_responder().ok()?
        };
        Some(Self {
            state,
            expected_key: expected.noise_key,
            deadline: Instant::now() + HANDSHAKE_TIMEOUT,
        })
    }

    /// Emits the first XX packet containing the ephemeral public key.
    pub fn initiate(local_secret: &[u8; 32], expected: &PublicPeer) -> Option<(Self, Vec<u8>)> {
        let mut handshake = Self::new(local_secret, expected, true)?;
        let first = handshake.write(32)?;
        Some((handshake, first))
    }

    /// Accepts the first packet and emits the responder's handshake packet.
    pub fn respond(
        local_secret: &[u8; 32],
        expected: &PublicPeer,
        first: &[u8],
    ) -> Option<(Self, Vec<u8>)> {
        let mut handshake = Self::new(local_secret, expected, false)?;
        handshake.read(first, 32)?;
        let second = handshake.write(96)?;
        Some((handshake, second))
    }

    pub fn waiting_for_reply(&self) -> bool {
        self.state.is_initiator()
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Authenticates the peer and yields transport keys. The initiator returns
    /// a final handshake packet that must be sent before transport data.
    pub fn finish(mut self, incoming: &[u8]) -> Option<(PrivateTransport, Option<Vec<u8>>)> {
        let initiator = self.state.is_initiator();
        self.read(incoming, if initiator { 96 } else { 64 })?;
        if self.state.get_remote_static()? != self.expected_key {
            return None;
        }
        let reply = if initiator {
            Some(self.write(64)?)
        } else {
            None
        };
        let cipher = self.state.into_stateless_transport_mode().ok()?;
        Some((
            PrivateTransport {
                cipher,
                deadline: Instant::now() + SESSION_LIFETIME,
                send_nonce: 0,
                received: BTreeSet::new(),
            },
            reply,
        ))
    }

    fn read(&mut self, incoming: &[u8], expected_size: usize) -> Option<()> {
        if incoming.len() != expected_size || Instant::now() >= self.deadline {
            return None;
        }
        (self.state.read_message(incoming, &mut []).ok()? == 0).then_some(())
    }

    fn write(&mut self, size: usize) -> Option<Vec<u8>> {
        let mut packet = vec![0; size];
        (self.state.write_message(&[], &mut packet).ok()? == size).then_some(packet)
    }
}

/// Private message fields inside an authenticated BitChat transport packet.
#[derive(Clone, PartialEq, Eq)]
pub struct PrivateText {
    pub message_id: String,
    pub text: String,
}

impl std::fmt::Debug for PrivateText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateText").finish_non_exhaustive()
    }
}

const PRIVATE_TEXT: u8 = 0x01;
const DELIVERED: u8 = 0x03;
const GROUP_INVITE: u8 = 0x06;
const GROUP_UPDATE: u8 = 0x07;
const PEER_STATE: u8 = 0x21;
const PEER_STATE_VERSION: u8 = 1;

impl PrivateText {
    pub(super) fn encode(&self) -> Option<Vec<u8>> {
        if self.message_id.is_empty() || self.text.is_empty() {
            return None;
        }
        let mut bytes = vec![PRIVATE_TEXT];
        for (tag, field) in [(0, &self.message_id), (1, &self.text)] {
            bytes.extend([tag, u8::try_from(field.len()).ok()?]);
            bytes.extend(field.as_bytes());
        }
        Some(bytes)
    }

    pub(super) fn decode(mut bytes: &[u8]) -> Option<Self> {
        if take(&mut bytes)? != &[PRIVATE_TEXT] {
            return None;
        }
        let (mut message_id, mut text) = (None, None);
        while !bytes.is_empty() {
            let &[tag, length] = take(&mut bytes)?;
            let (field, rest) = bytes.split_at_checked(usize::from(length))?;
            let target = match tag {
                0 if message_id.is_none() => &mut message_id,
                1 if text.is_none() => &mut text,
                _ => return None,
            };
            if field.is_empty() {
                return None;
            }
            *target = Some(std::str::from_utf8(field).ok()?.to_owned());
            bytes = rest;
        }
        Some(Self {
            message_id: message_id?,
            text: text?,
        })
    }
}

/// Capabilities and signing key advertised inside an authenticated Noise session.
#[derive(Debug, PartialEq, Eq)]
pub struct PrivatePeerState {
    pub capabilities: u64,
    pub signing_key: [u8; 32],
}

impl PrivatePeerState {
    fn encode(&self) -> Vec<u8> {
        let capabilities = self.capabilities.to_le_bytes();
        let len = capabilities
            .iter()
            .rposition(|byte| *byte != 0)
            .map_or(1, |last| last + 1);
        let mut bytes = vec![PEER_STATE, PEER_STATE_VERSION, 1, len as u8];
        bytes.extend(capabilities.into_iter().take(len));
        bytes.extend([2, 32]);
        bytes.extend(self.signing_key);
        bytes
    }

    fn decode(mut payload: &[u8]) -> Option<Self> {
        if take(&mut payload)? != &[PEER_STATE_VERSION] {
            return None;
        }
        let mut capabilities = None;
        let mut signing_key = None;
        while !payload.is_empty() {
            let &[tag, len] = take(&mut payload)?;
            let (value, rest) = payload.split_at_checked(usize::from(len))?;
            payload = rest;
            match tag {
                1 if capabilities.is_none() && (1..=8).contains(&len) => {
                    if len > 1 && value.last() == Some(&0) {
                        return None;
                    }
                    let mut decoded = [0; 8];
                    decoded.get_mut(..usize::from(len))?.copy_from_slice(value);
                    capabilities = Some(u64::from_le_bytes(decoded));
                }
                2 if signing_key.is_none() => signing_key = Some(value.try_into().ok()?),
                1 | 2 => return None,
                _ => {}
            }
        }
        Some(Self {
            capabilities: capabilities?,
            signing_key: signing_key?,
        })
    }
}

/// An authenticated BitChat application payload supported by this session.
#[derive(Debug, PartialEq, Eq)]
pub enum PrivatePayload {
    Text(PrivateText),
    Delivered(String),
    PeerState(PrivatePeerState),
    GroupInvite(PrivateGroupInvite),
    GroupUpdate(PrivateGroupInvite),
}

pub struct PrivateGroupInvite(Zeroizing<Vec<u8>>);

impl PrivateGroupInvite {
    pub fn signed_payload(&self) -> &[u8] {
        &self.0
    }
}

impl PartialEq for PrivateGroupInvite {
    fn eq(&self, other: &Self) -> bool {
        self.signed_payload() == other.signed_payload()
    }
}

impl Eq for PrivateGroupInvite {}

impl std::fmt::Debug for PrivateGroupInvite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateGroupInvite").finish_non_exhaustive()
    }
}

/// A peer-authenticated Noise session with bounded, out-of-order receive.
pub struct PrivateTransport {
    cipher: StatelessTransportState,
    deadline: Instant,
    send_nonce: u32,
    received: BTreeSet<u32>,
}

impl std::fmt::Debug for PrivateTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrivateTransport").finish_non_exhaustive()
    }
}

impl PrivateTransport {
    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.deadline || self.send_nonce >= MESSAGE_LIMIT
    }

    pub fn seal_text(&mut self, text: &PrivateText) -> Option<Vec<u8>> {
        self.seal(&text.encode()?)
    }

    pub fn seal_delivered(&mut self, message_id: &str) -> Option<Vec<u8>> {
        if !(1..=usize::from(u8::MAX)).contains(&message_id.len()) {
            return None;
        }
        let mut plaintext = vec![DELIVERED];
        plaintext.extend_from_slice(message_id.as_bytes());
        self.seal(&plaintext)
    }

    pub fn seal_peer_state(&mut self, state: &PrivatePeerState) -> Option<Vec<u8>> {
        self.seal(&state.encode())
    }

    /// Carry a signed group invite and its epoch key only inside Noise.
    pub fn seal_group_invite(&mut self, signed_payload: &[u8]) -> Option<Vec<u8>> {
        self.seal_group_state(GROUP_INVITE, signed_payload)
    }

    pub fn seal_group_update(&mut self, signed_payload: &[u8]) -> Option<Vec<u8>> {
        self.seal_group_state(GROUP_UPDATE, signed_payload)
    }

    fn seal_group_state(&mut self, kind: u8, signed_payload: &[u8]) -> Option<Vec<u8>> {
        if signed_payload.is_empty() || signed_payload.len() >= MAX_PRIVATE_PLAINTEXT {
            return None;
        }
        let mut plaintext = Zeroizing::new(vec![kind]);
        plaintext.extend_from_slice(signed_payload);
        self.seal(&plaintext)
    }

    pub fn open_payload(&mut self, packet: &[u8]) -> Option<PrivatePayload> {
        let plaintext = self.open(packet)?;
        match plaintext.split_first()? {
            (&PRIVATE_TEXT, _) => PrivateText::decode(&plaintext).map(PrivatePayload::Text),
            (&DELIVERED, id) if (1..=usize::from(u8::MAX)).contains(&id.len()) => Some(
                PrivatePayload::Delivered(std::str::from_utf8(id).ok()?.into()),
            ),
            (&PEER_STATE, state) => PrivatePeerState::decode(state).map(PrivatePayload::PeerState),
            (&GROUP_INVITE, state) if !state.is_empty() => Some(PrivatePayload::GroupInvite(
                PrivateGroupInvite(Zeroizing::new(state.to_vec())),
            )),
            (&GROUP_UPDATE, state) if !state.is_empty() => Some(PrivatePayload::GroupUpdate(
                PrivateGroupInvite(Zeroizing::new(state.to_vec())),
            )),
            _ => None,
        }
    }

    pub fn open_text(&mut self, packet: &[u8]) -> Option<PrivateText> {
        if let PrivatePayload::Text(text) = self.open_payload(packet)? {
            return Some(text);
        }
        None
    }

    // The wire value carries a 32-bit big-endian nonce and the authenticated
    // Noise transport ciphertext.
    fn seal(&mut self, plaintext: &[u8]) -> Option<Vec<u8>> {
        if plaintext.is_empty()
            || plaintext.len() > MAX_PRIVATE_PLAINTEXT
            || self.send_nonce >= MESSAGE_LIMIT
            || Instant::now() >= self.deadline
        {
            return None;
        }
        let nonce = self.send_nonce;
        let mut packet = Vec::from(nonce.to_be_bytes());
        packet.resize(NONCE_BYTES + plaintext.len() + TAG_BYTES, 0);
        let ciphertext = packet.get_mut(NONCE_BYTES..)?;
        let length = self
            .cipher
            .write_message(u64::from(nonce), plaintext, ciphertext)
            .ok()?;
        if length != ciphertext.len() {
            return None;
        }
        self.send_nonce += 1;
        Some(packet)
    }

    fn open(&mut self, mut packet: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        if !(NONCE_BYTES + TAG_BYTES + 1..=MAX_PAYLOAD).contains(&packet.len())
            || Instant::now() >= self.deadline
        {
            return None;
        }
        let nonce = u32::from_be_bytes(*take(&mut packet)?);
        if nonce >= MESSAGE_LIMIT
            || self.received.contains(&nonce)
            || self
                .received
                .last()
                .is_some_and(|high| nonce + REPLAY_WINDOW <= *high)
        {
            return None;
        }
        let mut plaintext = Zeroizing::new(vec![0; packet.len() - TAG_BYTES]);
        let length = self
            .cipher
            .read_message(u64::from(nonce), packet, &mut plaintext)
            .ok()?;
        if length != plaintext.len() {
            return None;
        }
        self.received.insert(nonce);
        let floor = self.received.last()?.saturating_sub(REPLAY_WINDOW - 1);
        while self.received.first().is_some_and(|old| *old < floor) {
            self.received.pop_first();
        }
        Some(plaintext)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::bitchat::{verify_announcement, PublicSender};

    const NOW: u64 = 1_830_000_000_000;
    const ALICE: [u8; 32] = [1; 32];
    const BOB: [u8; 32] = [2; 32];
    const OTHER: [u8; 32] = [3; 32];

    fn peer(key: &[u8; 32]) -> PublicPeer {
        let sender = PublicSender::from_secrets("Peer".into(), key, &[11; 32]).unwrap();
        verify_announcement(&sender.announce(NOW).unwrap(), NOW).unwrap()
    }

    fn sessions() -> (PrivateTransport, PrivateTransport) {
        let (a, first) = PrivateHandshake::initiate(&ALICE, &peer(&BOB)).unwrap();
        let (b, second) = PrivateHandshake::respond(&BOB, &peer(&ALICE), &first).unwrap();
        let (a, third) = a.finish(&second).unwrap();
        let (b, reply) = b.finish(&third.unwrap()).unwrap();
        assert!(reply.is_none());
        (a, b)
    }

    #[test]
    fn private_transport_is_bidirectional_and_only_accepts_authenticated_unused_nonces() {
        let (mut a, mut b) = sessions();
        let first = a.seal(b"first").unwrap();
        let second = a.seal(b"second").unwrap();
        assert_eq!(&first[..4], &[0, 0, 0, 0]);
        assert_eq!(&second[..4], &[0, 0, 0, 1]);
        let mut changed = second.clone();
        changed[4] ^= 1;
        assert!(b.open(&changed).is_none());
        assert_eq!(b.open(&second).unwrap().as_slice(), b"second");
        assert_eq!(b.open(&first).unwrap().as_slice(), b"first");
        assert!(b.open(&first).is_none());
        assert_eq!(
            a.open(&b.seal(b"reply").unwrap()).unwrap().as_slice(),
            b"reply"
        );
        let oldest = a.seal(b"old").unwrap();
        for _ in 0..REPLAY_WINDOW {
            let newest = a.seal(b"new").unwrap();
            assert_eq!(b.open(&newest).unwrap().as_slice(), b"new");
        }
        assert!(b.open(&oldest).is_none());
    }

    #[test]
    fn private_text_uses_the_bit_chat_tlv_inside_the_authenticated_transport() {
        let message = PrivateText {
            message_id: "a1".into(),
            text: "hello".into(),
        };
        assert_eq!(message.encode().unwrap(), b"\x01\x00\x02a1\x01\x05hello");
        let (mut a, mut b) = sessions();
        let wire = a.seal_text(&message).unwrap();
        assert_eq!(b.open_text(&wire), Some(message));
        assert!(b.open_text(&wire).is_none());
        let duplicate = a.seal(b"\x01\x00\x01x\x00\x01y\x01\x01z").unwrap();
        assert!(b.open_text(&duplicate).is_none());
    }

    #[test]
    fn delivery_acknowledgments_use_the_official_type_and_message_id() {
        let (mut a, mut b) = sessions();
        let wire = a.seal_delivered("msg-1").unwrap();
        assert_eq!(b.open(&wire).unwrap().as_slice(), b"\x03msg-1");
        let receipt = b.seal_delivered("msg-2").unwrap();
        assert_eq!(
            a.open_payload(&receipt),
            Some(PrivatePayload::Delivered("msg-2".into()))
        );
        assert!(a.open_payload(&receipt).is_none());
        assert!(a.seal_delivered("").is_none());
        assert!(a.seal_delivered(&"x".repeat(256)).is_none());
    }

    #[test]
    fn peer_state_keeps_capabilities_canonical_and_binds_the_signing_key() {
        let state = PrivatePeerState {
            capabilities: 0x100,
            signing_key: [11; 32],
        };
        let mut expected = vec![0x21, 1, 1, 2, 0, 1, 2, 32];
        expected.extend([11; 32]);
        assert_eq!(state.encode(), expected);

        let (mut a, mut b) = sessions();
        let wire = a.seal_peer_state(&state).unwrap();
        assert_eq!(
            b.open_payload(&wire),
            Some(PrivatePayload::PeerState(state))
        );

        expected.extend([3, 1, 0]);
        assert!(PrivatePeerState::decode(&expected[1..]).is_some());
        expected.extend([1, 1, 0]);
        assert!(PrivatePeerState::decode(&expected[1..]).is_none());
        expected[5] = 0;
        assert!(PrivatePeerState::decode(&expected[1..expected.len() - 6]).is_none());
    }

    #[test]
    fn direct_frames_accept_optional_pinned_signatures_and_reject_forged_ones() {
        use ring::signature::Ed25519KeyPair;

        let alice = PublicSender::from_secrets("Alice".into(), &ALICE, &[11; 32]).unwrap();
        let bob = private_peer_id(&BOB).unwrap();
        let mut peers = PublicReceiver::default();
        peers.receive(&alice.announce(NOW).unwrap(), NOW).unwrap();
        for (kind, packet_kind) in [
            (NOISE_HANDSHAKE, PrivatePacketKind::Handshake),
            (NOISE_TRANSPORT, PrivatePacketKind::Transport),
        ] {
            let packet = Packet {
                version: 1,
                kind,
                timestamp: NOW,
                sender: alice.id(),
                recipient: Some(bob),
                route: None,
                wire_payload: &[4; 32],
                compressed: false,
            };
            let signer = Ed25519KeyPair::from_seed_unchecked(&[11; 32]).unwrap();
            let signature = signer.sign(&packet.encode(0, None));
            for wire in [
                packet.encode(7, None),
                packet.encode(7, Some(signature.as_ref())),
            ] {
                let (decoded, peer, payload) = decode_packet(&wire, bob, NOW, &peers).unwrap();
                assert_eq!(decoded, packet_kind);
                assert_eq!(peer.id(), alice.id());
                assert_eq!(&*payload, &[4; 32]);
                assert!(
                    decode_packet(&wire, private_peer_id(&OTHER).unwrap(), NOW, &peers).is_none()
                );
            }
            let forged = packet.encode(7, Some(&[0; 64]));
            assert!(decode_packet(&forged, bob, NOW, &peers).is_none());
        }
    }

    #[test]
    fn v2_directed_routes_are_bounded_and_part_of_the_signature() {
        use ring::signature::Ed25519KeyPair;

        let alice = PublicSender::from_secrets("Alice".into(), &ALICE, &[11; 32]).unwrap();
        let bob = private_peer_id(&BOB).unwrap();
        let mut peers = PublicReceiver::default();
        peers.receive(&alice.announce(NOW).unwrap(), NOW).unwrap();
        let hop = private_peer_id(&OTHER).unwrap();
        let mut packet = Packet {
            version: 2,
            kind: NOISE_HANDSHAKE,
            timestamp: NOW,
            sender: alice.id(),
            recipient: Some(bob),
            route: Some(&hop),
            wire_payload: &[4; 32],
            compressed: false,
        };
        let signer = Ed25519KeyPair::from_seed_unchecked(&[11; 32]).unwrap();
        let signature = signer.sign(&packet.encode(0, None));
        let mut wire = packet.encode(2, Some(signature.as_ref()));
        assert_eq!(&wire[11..16], &[0x0b, 0, 0, 0, 32]);
        assert_eq!(wire[32], 1);
        assert_eq!(&wire[33..41], &hop);
        assert!(decode_packet(&wire, bob, NOW, &peers).is_some());
        wire[33] ^= 1;
        assert!(decode_packet(&wire, bob, NOW, &peers).is_none());

        let repeated = [hop; 2].concat();
        packet.route = Some(&repeated);
        assert!(decode_packet(&packet.encode(2, None), bob, NOW, &peers).is_none());
        packet.route = Some(&bob);
        assert!(decode_packet(&packet.encode(2, None), bob, NOW, &peers).is_none());
        let oversized = [hop; 8].concat();
        packet.route = Some(&oversized);
        assert!(decode_packet(&packet.encode(2, None), bob, NOW, &peers).is_none());
    }

    #[test]
    fn private_fragment_sets_are_scoped_to_the_recipient_and_connection() {
        let peer = peer(&ALICE);
        let sender = peer.id();
        let recipient = private_peer_id(&BOB).unwrap();
        let other = private_peer_id(&OTHER).unwrap();
        let (mut a, mut b) = sessions();
        let text = PrivateText {
            message_id: "m1".into(),
            text: "Only Bob".into(),
        };
        let encrypted = a.seal_text(&text).unwrap();
        let mut wire = encode_packet(
            PrivatePacketKind::Transport,
            sender,
            recipient,
            NOW,
            &encrypted,
        )
        .unwrap();
        wire.truncate(super::super::frame_length(&wire).unwrap());

        let fragment = |index: u16, piece: &[u8], destination| {
            let mut bytes = b"fragment".to_vec();
            bytes.extend(index.to_be_bytes());
            bytes.extend(2u16.to_be_bytes());
            bytes.push(NOISE_TRANSPORT);
            bytes.extend(piece);
            Packet {
                version: 1,
                kind: FRAGMENT,
                timestamp: NOW,
                sender,
                recipient: Some(destination),
                route: None,
                wire_payload: &bytes,
                compressed: false,
            }
            .encode(7, None)
        };
        let head = fragment(0, &wire[..32], recipient);
        let tail = fragment(1, &wire[32..], recipient);
        assert!(is_private_packet(&head));
        let mut sets = PrivateFragments::default();
        assert!(sets
            .reassemble(&head, recipient, NOW, |_| Some(1))
            .is_none());
        assert!(sets
            .reassemble(&tail, recipient, NOW, |_| Some(2))
            .is_none());
        assert!(sets.reassemble(&head, other, NOW, |_| Some(2)).is_none());
        assert!(sets.reassemble(&tail, recipient, NOW, |_| None).is_none());
        let forged_head = fragment(0, &wire[..32], other);
        let forged_tail = fragment(1, &wire[32..], other);
        assert!(sets
            .reassemble(&forged_head, other, NOW, |_| Some(3))
            .is_none());
        assert!(sets
            .reassemble(&forged_tail, other, NOW, |_| Some(3))
            .is_none());
        let restored = sets.reassemble(&head, recipient, NOW, |_| Some(2)).unwrap();
        assert_eq!(&*restored, &wire);
        let mut peers = PublicReceiver::default();
        let public = PublicSender::from_secrets("Alice".into(), &ALICE, &[11; 32]).unwrap();
        peers.receive(&public.announce(NOW).unwrap(), NOW).unwrap();
        assert!(peers.receive(&head, NOW).is_none());
        assert!(peers.receive(&tail, NOW).is_none());
        let (_, _, payload) = decode_packet(&restored, recipient, NOW, &peers).unwrap();
        assert_eq!(b.open_text(&payload), Some(text));
    }

    #[test]
    fn private_handshake_rejects_a_static_key_other_than_the_announced_key() {
        let (a, first) = PrivateHandshake::initiate(&ALICE, &peer(&BOB)).unwrap();
        let (_, other) = PrivateHandshake::respond(&OTHER, &peer(&ALICE), &first).unwrap();
        assert!(a.finish(&other).is_none());

        let (a, first) = PrivateHandshake::initiate(&ALICE, &peer(&BOB)).unwrap();
        let (b, second) = PrivateHandshake::respond(&BOB, &peer(&OTHER), &first).unwrap();
        let (_, third) = a.finish(&second).unwrap();
        assert!(b.finish(&third.unwrap()).is_none());
    }
}
