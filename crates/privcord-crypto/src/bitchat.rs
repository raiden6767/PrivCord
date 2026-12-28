//! Signed public packets for BitChat Android v2.2.0.
//! The public profile accepts announcement and text packets, including fragmented delivery.

use flate2::{Decompress, FlushDecompress, Status};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

pub mod group;
#[cfg(feature = "external-nostr")]
pub mod nostr;
pub mod private;

const ANNOUNCE: u8 = 1;
const TEXT: u8 = 2;
const FRAGMENT: u8 = 0x20;
const FILE_TRANSFER: u8 = 0x22;
const GROUP_TEXT: u8 = 0x25;
const NOISE_HANDSHAKE: u8 = 0x10;
const NOISE_TRANSPORT: u8 = 0x11;
const HAS_RECIPIENT: u8 = 1;
const HAS_SIGNATURE: u8 = 2;
const IS_COMPRESSED: u8 = 4;
const HAS_ROUTE: u8 = 8;
const MAX_ROUTE_HOPS: usize = 7;
/// Maximum value of a GATT characteristic.
pub const MAX_BLE_CHUNK_BYTES: usize = 512;
const BROADCAST: [u8; 8] = [0xff; 8];
const MAX_PAYLOAD: usize = 4_096;
// Older transceivers can re-compress packets when reconstructing the signature preimage.
const UNCOMPRESSED_TEXT_LIMIT: usize = 99;
/// Largest complete signed wire packet accepted by the public codec.
pub const MAX_PUBLIC_PACKET_BYTES: usize =
    16 + 8 + 8 + 1 + MAX_ROUTE_HOPS * 8 + MAX_PAYLOAD + 64 + 255;
// BitChat v2 media may be up to 10 MiB. Drain unsupported frames in place,
// keeping the smaller text allocation limit and an upper bound on wire length.
const MAX_SKIPPED_MEDIA_BYTES: usize = 10 * 1024 * 1024 + 16 + 8 + 8 + 1 + MAX_ROUTE_HOPS * 8 + 64;
const MAX_CLOCK_SKEW_MS: u64 = 10 * 60 * 1_000;
const MAX_PUBLIC_PEERS: usize = 256;
const MAX_SEEN_TEXTS: usize = 4_096;
const MAX_FRAGMENT_SETS: usize = 16;
const MAX_FRAGMENTS: usize = 32;
const FRAGMENT_HEADER_BYTES: usize = 13;
const FRAGMENT_WINDOW_MS: u64 = 30_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicPeer {
    pub nickname: String,
    noise_key: [u8; 32],
    signing_key: [u8; 32],
}

impl PublicPeer {
    pub fn id(&self) -> [u8; 8] {
        peer_id(&self.noise_key)
    }

    pub fn signing_public_key(&self) -> [u8; 32] {
        self.signing_key
    }

    pub fn group_identity(&self) -> group::GroupIdentity {
        group::GroupIdentity::from_public_keys(&self.noise_key, self.signing_key)
    }
}

fn peer_id(noise_key: &[u8; 32]) -> [u8; 8] {
    let digest: [u8; 32] = Sha256::digest(noise_key).into();
    digest.first_chunk().copied().unwrap_or_default()
}

struct Packet<'a> {
    version: u8,
    kind: u8,
    timestamp: u64,
    sender: [u8; 8],
    recipient: Option<[u8; 8]>,
    route: Option<&'a [u8]>,
    wire_payload: &'a [u8],
    compressed: bool,
}

fn take<'a, const N: usize>(input: &mut &'a [u8]) -> Option<&'a [u8; N]> {
    let (chunk, rest) = input.split_first_chunk()?;
    *input = rest;
    Some(chunk)
}

fn read_size(version: u8, input: &mut &[u8]) -> Option<usize> {
    match version {
        1 => Some(usize::from(u16::from_be_bytes(*take(input)?))),
        2 => usize::try_from(u32::from_be_bytes(*take(input)?)).ok(),
        _ => None,
    }
}

/// Parses the length of a raw BitChat frame before its optional wire padding.
fn frame_length(bytes: &[u8]) -> Option<usize> {
    let version = *bytes.first()?;
    let &flags = bytes.get(11)?;
    let mut length_field = bytes.get(12..)?;
    let payload = read_size(version, &mut length_field)?;
    let header = bytes.len() - length_field.len();
    let mut prefix = header + 8;
    if flags & HAS_RECIPIENT != 0 {
        prefix += 8;
    }
    if version == 2 && flags & HAS_ROUTE != 0 {
        prefix += 1 + usize::from(*bytes.get(prefix)?) * 8;
    }
    let signature = if flags & HAS_SIGNATURE != 0 { 64 } else { 0 };
    Some(prefix.saturating_add(payload).saturating_add(signature))
}

/// Prepare complete BitChat frames for one GATT link. The signed or encrypted
/// inner frame stays intact, apart from its optional wire padding.
pub fn gatt_frames(wire: &[u8], limit: usize, now: u64) -> Option<Vec<Vec<u8>>> {
    if !(1..=MAX_BLE_CHUNK_BYTES).contains(&limit) {
        return None;
    }
    let (packet, _) = Packet::decode_wire(wire, now)?;
    let frame = wire.get(..frame_length(wire)?)?;
    if frame.len() <= limit {
        return Some(vec![frame.to_vec()]);
    }
    if packet.kind == FRAGMENT {
        return None;
    }
    let fragment = Packet {
        kind: FRAGMENT,
        compressed: false,
        wire_payload: &[],
        ..packet
    };
    let ttl = *wire.get(2)?;
    let overhead = fragment.encode_unpadded(ttl, None).len() + FRAGMENT_HEADER_BYTES;
    let available = limit.checked_sub(overhead).filter(|size| *size != 0)?;
    let total = frame.len().div_ceil(available);
    if total > MAX_FRAGMENTS {
        return None;
    }
    let id = crate::rng::random_array::<8>(&mut crate::rng::OsEntropy).ok()?;
    let total = u16::try_from(total).ok()?.to_be_bytes();
    frame
        .chunks(available)
        .enumerate()
        .map(|(index, data)| {
            let mut payload = Vec::with_capacity(FRAGMENT_HEADER_BYTES + data.len());
            payload.extend(id);
            payload.extend(u16::try_from(index).ok()?.to_be_bytes());
            payload.extend(total);
            payload.push(packet.kind);
            payload.extend_from_slice(data);
            let part = Packet {
                wire_payload: &payload,
                ..fragment
            };
            Some(part.encode_unpadded(ttl, None))
        })
        .collect()
}

/// One BLE connection's ordered characteristic values. Complete frames still go
/// through the public or private codec for packet and identity validation.
#[derive(Default)]
pub struct BlePublicStream {
    pending: Vec<u8>,
    skip_remaining: usize,
    after_frame: bool,
    failed: bool,
}

impl std::fmt::Debug for BlePublicStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlePublicStream")
            .field("pending_bytes", &self.pending.len())
            .field("failed", &self.failed)
            .finish_non_exhaustive()
    }
}

impl BlePublicStream {
    /// Returns false on malformed framing or backpressure. The caller should
    /// close the link, since skipping bytes could mix two adjacent frames.
    pub fn push(&mut self, chunk: &[u8], offer: impl FnMut(Vec<u8>) -> bool) -> bool {
        if self.failed {
            return false;
        }
        if chunk.is_empty() || chunk.len() > MAX_BLE_CHUNK_BYTES || !self.push_inner(chunk, offer) {
            self.pending.clear();
            self.failed = true;
            return false;
        }
        true
    }

    fn push_inner(&mut self, chunk: &[u8], mut offer: impl FnMut(Vec<u8>) -> bool) -> bool {
        self.pending.extend_from_slice(chunk);
        let mut offset = 0;
        while let Some(bytes) = self.pending.get(offset..).filter(|bytes| !bytes.is_empty()) {
            if self.skip_remaining != 0 {
                let skipped = self.skip_remaining.min(bytes.len());
                self.skip_remaining -= skipped;
                offset += skipped;
                self.after_frame = self.skip_remaining == 0;
                continue;
            }
            let Some(&first) = bytes.first() else {
                break;
            };
            if !matches!(first, 1 | 2) {
                // The wire uses repeated length bytes, with at least 16 bytes
                // of padding, immediately after a frame.
                if !self.after_frame || first < 16 {
                    return false;
                }
                let count = usize::from(first);
                if !bytes.iter().take(count).all(|byte| *byte == first) {
                    return false;
                }
                if bytes.len() < count {
                    break;
                }
                offset += count;
                self.after_frame = false;
                continue;
            }
            let Some(length) = frame_length(bytes) else {
                break;
            };
            if length > MAX_PUBLIC_PACKET_BYTES {
                if length > MAX_SKIPPED_MEDIA_BYTES
                    || !matches!(bytes.get(1), Some(&FILE_TRANSFER | &NOISE_TRANSPORT))
                {
                    return false;
                }
                self.skip_remaining = length;
                continue;
            }
            let Some(frame) = bytes.get(..length) else {
                break;
            };
            if matches!(
                frame.get(1),
                Some(
                    &ANNOUNCE
                        | &TEXT
                        | &FRAGMENT
                        | &NOISE_HANDSHAKE
                        | &NOISE_TRANSPORT
                        | &GROUP_TEXT
                )
            ) && !offer(frame.to_vec())
            {
                return false;
            }
            offset += length;
            self.after_frame = true;
        }
        self.pending.drain(..offset);
        true
    }
}

fn inflate_exact(input: &[u8], output: &mut [u8], expected: usize, zlib: bool) -> bool {
    let mut decoder = Decompress::new(zlib);
    matches!(
        decoder.decompress(input, output, FlushDecompress::Finish),
        Ok(Status::StreamEnd)
    ) && decoder.total_in() == input.len() as u64
        && decoder.total_out() == expected as u64
}

fn pad(mut bytes: Vec<u8>) -> Vec<u8> {
    if let Some(size) = [256, 512, 1024, 2048]
        .into_iter()
        .find(|size| *size >= bytes.len() + 16)
    {
        if let Ok(count) = u8::try_from(size - bytes.len()) {
            bytes.resize(size, count);
        }
    }
    bytes
}

impl<'a> Packet<'a> {
    fn decode(input: &'a [u8], now_ms: u64) -> Option<(Self, &'a [u8; 64])> {
        let (packet, signature) = Self::decode_wire(input, now_ms)?;
        Some((packet, signature?))
    }

    fn decode_wire(mut input: &'a [u8], now_ms: u64) -> Option<(Self, Option<&'a [u8; 64]>)> {
        if input.len() > MAX_PUBLIC_PACKET_BYTES {
            return None;
        }
        let &[version, kind, _ttl] = take(&mut input)?;
        let directed = matches!(kind, NOISE_HANDSHAKE | NOISE_TRANSPORT);
        if !directed && !matches!(kind, ANNOUNCE | TEXT | FRAGMENT | GROUP_TEXT) {
            return None;
        }
        let timestamp = u64::from_be_bytes(*take(&mut input)?);
        if timestamp.abs_diff(now_ms) > MAX_CLOCK_SKEW_MS {
            return None;
        }
        let &[flags] = take(&mut input)?;
        let signed = flags & HAS_SIGNATURE != 0;
        let routed = flags & HAS_ROUTE != 0;
        if (!directed && signed != matches!(kind, ANNOUNCE | TEXT))
            || flags & !(HAS_RECIPIENT | HAS_SIGNATURE | IS_COMPRESSED | HAS_ROUTE) != 0
            || (routed && (version != 2 || !(directed || kind == FRAGMENT)))
        {
            return None;
        }
        let len = read_size(version, &mut input)?;
        if len == 0 || len > MAX_PAYLOAD {
            return None;
        }
        let sender = *take(&mut input)?;
        let recipient = if flags & HAS_RECIPIENT != 0 {
            let recipient = *take(&mut input)?;
            if (directed && recipient == BROADCAST)
                || (!directed && kind != FRAGMENT && recipient != BROADCAST)
            {
                return None;
            }
            Some(recipient)
        } else if directed {
            return None;
        } else {
            None
        };
        let route = if routed {
            let &[count] = take(&mut input)?;
            let count = usize::from(count);
            let destination = recipient?;
            if destination == BROADCAST || !(1..=MAX_ROUTE_HOPS).contains(&count) {
                return None;
            }
            let (hops, rest) = input.split_at_checked(count * 8)?;
            let (hop_ids, _) = hops.as_chunks::<8>();
            for (index, hop) in hop_ids.iter().enumerate() {
                if *hop == BROADCAST
                    || *hop == sender
                    || *hop == destination
                    || hop_ids.get(..index)?.contains(hop)
                {
                    return None;
                }
            }
            input = rest;
            Some(hops)
        } else {
            None
        };
        let (payload, mut remainder) = input.split_at_checked(len)?;
        let signature = if signed {
            Some(take(&mut remainder)?)
        } else {
            None
        };
        if !remainder.is_empty() {
            let count = u8::try_from(remainder.len()).ok()?;
            if !remainder.iter().all(|byte| *byte == count) {
                return None;
            }
        }
        Some((
            Self {
                version,
                kind,
                timestamp,
                sender,
                recipient,
                route,
                wire_payload: payload,
                compressed: flags & IS_COMPRESSED != 0,
            },
            signature,
        ))
    }

    fn payload(&self) -> Option<Cow<'a, [u8]>> {
        if !self.compressed {
            return Some(Cow::Borrowed(self.wire_payload));
        }
        let mut input = self.wire_payload;
        let expected = read_size(self.version, &mut input)?;
        if !(1..=MAX_PAYLOAD).contains(&expected) || input.is_empty() {
            return None;
        }
        // The extra byte lets the decoder detect a stream longer than its advertised size.
        let mut output = vec![0; expected + 1];
        if !inflate_exact(input, &mut output, expected, false)
            && !inflate_exact(input, &mut output, expected, true)
        {
            return None;
        }
        output.truncate(expected);
        Some(Cow::Owned(output))
    }

    fn encode(&self, ttl: u8, signature: Option<&[u8]>) -> Vec<u8> {
        pad(self.encode_unpadded(ttl, signature))
    }

    fn encode_unpadded(&self, ttl: u8, signature: Option<&[u8]>) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(16 + 16 + self.wire_payload.len() + 64);
        bytes.extend([self.version, self.kind, ttl]);
        bytes.extend(self.timestamp.to_be_bytes());
        let flags = (u8::from(self.recipient.is_some()) * HAS_RECIPIENT)
            | (u8::from(signature.is_some()) * HAS_SIGNATURE)
            | (u8::from(self.compressed) * IS_COMPRESSED)
            | (u8::from(self.route.is_some()) * HAS_ROUTE);
        bytes.push(flags);
        let len = u16::try_from(self.wire_payload.len()).unwrap_or_default();
        if self.version == 1 {
            bytes.extend(len.to_be_bytes());
        } else {
            bytes.extend(u32::from(len).to_be_bytes());
        }
        bytes.extend(self.sender);
        if let Some(recipient) = self.recipient {
            bytes.extend(recipient);
        }
        if let Some(hops) = self.route {
            bytes.push(u8::try_from(hops.len() / 8).unwrap_or_default());
            bytes.extend(hops);
        }
        bytes.extend(self.wire_payload);
        if let Some(signature) = signature {
            bytes.extend(signature);
        }
        bytes
    }

    fn verify(&self, key: &[u8; 32], signature: &[u8; 64]) -> Option<()> {
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&self.encode(0, None), signature)
            .ok()
    }
}

/// Verifies what a peer announced. This authenticates the packet, not the person's nickname.
/// The host must keep established peer keys pinned and handle a key change explicitly.
pub fn verify_announcement(bytes: &[u8], now_ms: u64) -> Option<PublicPeer> {
    let (packet, signature) = Packet::decode(bytes, now_ms)?;
    announcement(&packet, signature)
}

fn announcement(packet: &Packet<'_>, signature: &[u8; 64]) -> Option<PublicPeer> {
    if packet.kind != ANNOUNCE {
        return None;
    }
    let payload = packet.payload()?;
    let mut rest = payload.as_ref();
    let (mut nickname, mut noise_key, mut signing_key) = (None, None, None);
    while !rest.is_empty() {
        let &[tag, len] = take(&mut rest)?;
        let (value, remaining) = rest.split_at_checked(usize::from(len))?;
        rest = remaining;
        match tag {
            1 if nickname.is_none() => nickname = Some(std::str::from_utf8(value).ok()?),
            2 if noise_key.is_none() => noise_key = Some(value.try_into().ok()?),
            3 if signing_key.is_none() => signing_key = Some(value.try_into().ok()?),
            1..=3 => return None,
            _ => {}
        }
    }
    let peer = PublicPeer {
        nickname: nickname?.to_owned(),
        noise_key: noise_key?,
        signing_key: signing_key?,
    };
    if peer.id() != packet.sender {
        return None;
    }
    packet.verify(&peer.signing_key, signature)?;
    Some(peer)
}

/// Only a known, previously verified peer may produce a text result.
pub fn verify_public_text<'a>(
    bytes: &'a [u8],
    peer: &PublicPeer,
    now_ms: u64,
) -> Option<Cow<'a, str>> {
    let (packet, signature) = Packet::decode(bytes, now_ms)?;
    public_text(&packet, signature, peer)
}

fn public_text<'a>(
    packet: &Packet<'a>,
    signature: &[u8; 64],
    peer: &PublicPeer,
) -> Option<Cow<'a, str>> {
    if packet.kind != TEXT || packet.sender != peer.id() {
        return None;
    }
    packet.verify(&peer.signing_key, signature)?;
    match packet.payload()? {
        Cow::Borrowed(bytes) => std::str::from_utf8(bytes).ok().map(Cow::Borrowed),
        Cow::Owned(bytes) => String::from_utf8(bytes).ok().map(Cow::Owned),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PublicEvent<'a> {
    Announcement(PublicPeer),
    Text {
        sender: [u8; 8],
        text: Cow<'a, str>,
        timestamp_ms: u64,
        id: [u8; 32],
    },
}

struct FragmentSet {
    kind: u8,
    timestamp: u64,
    started: u64,
    bytes: usize,
    pieces: Vec<Option<Vec<u8>>>,
}

type FragmentKey = (u64, [u8; 8], [u8; 8]);

#[derive(Default)]
struct FragmentAssembler {
    sets: BTreeMap<FragmentKey, FragmentSet>,
}

impl FragmentAssembler {
    fn add(&mut self, fragment: &Packet<'_>, now: u64, link: u64) -> Option<Vec<u8>> {
        let payload = fragment.payload()?;
        let mut data = payload.as_ref();
        let id = *take::<8>(&mut data)?;
        let index = usize::from(u16::from_be_bytes(*take(&mut data)?));
        let total = usize::from(u16::from_be_bytes(*take(&mut data)?));
        let &[kind] = take(&mut data)?;
        let directed = fragment.recipient.is_some_and(|id| id != BROADCAST);
        let supported_type = if directed {
            matches!(kind, NOISE_HANDSHAKE | NOISE_TRANSPORT)
        } else {
            matches!(kind, ANNOUNCE | TEXT | GROUP_TEXT)
        };
        if !supported_type
            || !(2..=MAX_FRAGMENTS).contains(&total)
            || index >= total
            || data.is_empty()
        {
            return None;
        }

        self.sets
            .retain(|_, set| now.saturating_sub(set.started) < FRAGMENT_WINDOW_MS);
        let key = (link, fragment.sender, id);
        if self.sets.len() >= MAX_FRAGMENT_SETS && !self.sets.contains_key(&key) {
            return None;
        }
        let set = self.sets.entry(key).or_insert_with(|| FragmentSet {
            kind,
            timestamp: fragment.timestamp,
            started: now,
            bytes: 0,
            pieces: vec![None; total],
        });
        if set.kind != kind || set.timestamp != fragment.timestamp || set.pieces.len() != total {
            return None;
        }
        let slot = set.pieces.get_mut(index)?;
        if slot.is_some() || set.bytes + data.len() > MAX_PUBLIC_PACKET_BYTES {
            return None;
        }
        *slot = Some(data.to_vec());
        set.bytes += data.len();
        if set.pieces.iter().any(Option::is_none) {
            return None;
        }

        let set = self.sets.remove(&key)?;
        let mut wire = Vec::with_capacity(set.bytes);
        for piece in set.pieces.into_iter().flatten() {
            wire.extend(piece);
        }
        let (inner, _) = Packet::decode_wire(&wire, now)?;
        (inner.sender == fragment.sender
            && inner.recipient == fragment.recipient
            && inner.route == fragment.route
            && inner.timestamp == fragment.timestamp
            && inner.kind == set.kind)
            .then_some(wire)
    }
}

/// Reassemble public frames at the BLE boundary while retaining ingress-link
/// identity. The reconstructed frame still needs signature verification.
#[derive(Default)]
pub struct PublicFragments(FragmentAssembler);

impl std::fmt::Debug for PublicFragments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PublicFragments").finish_non_exhaustive()
    }
}

impl PublicFragments {
    pub fn reassemble(&mut self, wire: Vec<u8>, now: u64, link: u64) -> Option<Vec<u8>> {
        if wire.get(1) != Some(&FRAGMENT) {
            return Some(wire);
        }
        let (fragment, _) = Packet::decode_wire(&wire, now)?;
        if fragment.recipient.is_some_and(|peer| peer != BROADCAST) {
            return None;
        }
        self.0.add(&fragment, now, link)
    }

    pub fn forget_link(&mut self, link: u64) {
        self.0.sets.retain(|(ingress, _, _), _| *ingress != link);
    }
}

/// Bounded receive state for one BitChat session, separate from native contacts and queues.
#[derive(Default)]
pub struct PublicReceiver {
    peers: BTreeMap<[u8; 8], (PublicPeer, u64)>,
    seen: BTreeSet<(u64, [u8; 64])>,
    latest_clock: u64,
    fragments: FragmentAssembler,
}

impl std::fmt::Debug for PublicReceiver {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PublicReceiver")
            .field("peer_count", &self.peers.len())
            .field("recent_text_count", &self.seen.len())
            .field("fragment_sets", &self.fragments.sets.len())
            .finish()
    }
}

impl PublicReceiver {
    pub fn peers(&self) -> impl Iterator<Item = &PublicPeer> {
        self.peers.values().map(|(peer, _)| peer)
    }

    pub fn receive<'a>(&mut self, bytes: &'a [u8], now_ms: u64) -> Option<PublicEvent<'a>> {
        // A wall-clock rollback must not make previously expired packets eligible again.
        self.latest_clock = self.latest_clock.max(now_ms);
        let now = self.latest_clock;
        if bytes.get(1) == Some(&FRAGMENT) {
            let (fragment, _) = Packet::decode_wire(bytes, now)?;
            if fragment.recipient.is_some_and(|peer| peer != BROADCAST) {
                return None;
            }
            let wire = self.fragments.add(&fragment, now, 0)?;
            let (packet, signature) = Packet::decode(&wire, now)?;
            return Some(match self.receive_signed(packet, signature, now)? {
                PublicEvent::Announcement(peer) => PublicEvent::Announcement(peer),
                PublicEvent::Text {
                    sender,
                    text,
                    timestamp_ms,
                    id,
                } => PublicEvent::Text {
                    sender,
                    text: Cow::Owned(text.into_owned()),
                    timestamp_ms,
                    id,
                },
            });
        }
        let (packet, signature) = Packet::decode(bytes, now)?;
        self.receive_signed(packet, signature, now)
    }

    fn receive_signed<'a>(
        &mut self,
        packet: Packet<'a>,
        signature: &'a [u8; 64],
        now: u64,
    ) -> Option<PublicEvent<'a>> {
        if packet.kind == ANNOUNCE {
            let peer = announcement(&packet, signature)?;
            if let Some((prior, timestamp)) = self.peers.get(&packet.sender) {
                if prior.noise_key != peer.noise_key
                    || prior.signing_key != peer.signing_key
                    || packet.timestamp <= *timestamp
                {
                    return None;
                }
            } else if self.peers.len() >= MAX_PUBLIC_PEERS {
                return None;
            }
            self.peers
                .insert(packet.sender, (peer.clone(), packet.timestamp));
            return Some(PublicEvent::Announcement(peer));
        }

        let seen_key = (packet.timestamp, *signature);
        while self
            .seen
            .first()
            .is_some_and(|(time, _)| *time < now.saturating_sub(MAX_CLOCK_SKEW_MS))
        {
            let _ = self.seen.pop_first();
        }
        if self.seen.len() >= MAX_SEEN_TEXTS || self.seen.contains(&seen_key) {
            return None;
        }
        let (peer, _) = self.peers.get(&packet.sender)?;
        let text = public_text(&packet, signature, peer)?;
        self.seen.insert(seen_key);
        Some(PublicEvent::Text {
            sender: packet.sender,
            text,
            timestamp_ms: packet.timestamp,
            id: Sha256::digest(signature).into(),
        })
    }
}

/// An external signing identity supplied by the host's BitChat-specific key store.
pub struct PublicSender {
    nickname: String,
    noise_public_key: [u8; 32],
    signer: Ed25519KeyPair,
}

impl std::fmt::Debug for PublicSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PublicSender(..)")
    }
}

impl PublicSender {
    pub fn from_secrets(
        nickname: String,
        noise_secret: &[u8; 32],
        signing_seed: &[u8; 32],
    ) -> Option<Self> {
        if noise_secret == &[0; 32] || signing_seed == &[0; 32] {
            return None;
        }
        let secret = x25519_dalek::StaticSecret::from(*noise_secret);
        let public = x25519_dalek::PublicKey::from(&secret).to_bytes();
        Self::new(nickname, public, signing_seed)
    }

    pub fn new(nickname: String, noise_public_key: [u8; 32], seed: &[u8; 32]) -> Option<Self> {
        if nickname.is_empty() || nickname.len() > usize::from(u8::MAX) {
            return None;
        }
        Some(Self {
            nickname,
            noise_public_key,
            signer: Ed25519KeyPair::from_seed_unchecked(seed).ok()?,
        })
    }

    pub fn id(&self) -> [u8; 8] {
        peer_id(&self.noise_public_key)
    }

    pub fn signing_public_key(&self) -> Option<[u8; 32]> {
        self.signer.public_key().as_ref().try_into().ok()
    }

    pub fn group_identity(&self) -> Option<group::GroupIdentity> {
        Some(group::GroupIdentity::from_public_keys(
            &self.noise_public_key,
            self.signing_public_key()?,
        ))
    }

    pub fn announce(&self, now_ms: u64) -> Option<Vec<u8>> {
        encode_announcement(&self.nickname, &self.noise_public_key, &self.signer, now_ms)
    }

    pub fn text(&self, text: &str, now_ms: u64) -> Option<Vec<u8>> {
        encode_public_text(text, &self.noise_public_key, &self.signer, now_ms)
    }
}

/// Builds a v1 signed public text frame with a dedicated external signing key.
pub fn encode_public_text(
    text: &str,
    noise_key: &[u8; 32],
    signer: &Ed25519KeyPair,
    now_ms: u64,
) -> Option<Vec<u8>> {
    if text.len() > UNCOMPRESSED_TEXT_LIMIT {
        return None;
    }
    encode_local(TEXT, text.as_bytes(), noise_key, signer, now_ms)
}

pub fn encode_announcement(
    nickname: &str,
    noise_key: &[u8; 32],
    signer: &Ed25519KeyPair,
    now_ms: u64,
) -> Option<Vec<u8>> {
    let len = u8::try_from(nickname.len()).ok()?;
    let mut payload = vec![1, len];
    payload.extend(nickname.as_bytes());
    payload.extend([2, 32]);
    payload.extend(noise_key);
    payload.extend([3, 32]);
    payload.extend(signer.public_key().as_ref());
    encode_local(ANNOUNCE, &payload, noise_key, signer, now_ms)
}

fn encode_local(
    kind: u8,
    payload: &[u8],
    noise_key: &[u8; 32],
    signer: &Ed25519KeyPair,
    timestamp: u64,
) -> Option<Vec<u8>> {
    if payload.is_empty() || payload.len() > MAX_PAYLOAD {
        return None;
    }
    let packet = Packet {
        version: 1,
        kind,
        timestamp,
        sender: peer_id(noise_key),
        recipient: None,
        route: None,
        wire_payload: payload,
        compressed: false,
    };
    let signature = signer.sign(&packet.encode(0, None));
    Some(packet.encode(7, Some(signature.as_ref())))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const NOW: u64 = 1_700_000_000_000;
    const NOISE: [u8; 32] = [0x23; 32];

    fn signer() -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[0x42; 32]).unwrap()
    }

    #[test]
    fn gatt_frames_fit_the_link_and_keep_the_original_signed_frame() {
        let signer = signer();
        let announcement = encode_announcement("Alice", &NOISE, &signer, NOW).unwrap();
        let text = "This text spans several GATT values.";
        let wire = encode_local(TEXT, text.as_bytes(), &NOISE, &signer, NOW).unwrap();
        let length = frame_length(&wire).unwrap();
        let single = gatt_frames(&wire, length, NOW).unwrap();
        assert_eq!(single, [wire[..length].to_vec()]);
        assert!(gatt_frames(&wire, MAX_BLE_CHUNK_BYTES + 1, NOW).is_none());
        assert!(gatt_frames(&wire, 35, NOW).is_none());
        let fragments = gatt_frames(&wire, 64, NOW).unwrap();
        assert!(fragments.len() > 1);
        let mut receiver = PublicReceiver::default();
        receiver.receive(&announcement, NOW).unwrap();
        let mut texts = Vec::new();
        for frame in fragments.iter().rev() {
            assert_eq!(frame.get(1), Some(&FRAGMENT));
            assert!(frame.len() <= 64);
            if let Some(PublicEvent::Text { text, .. }) = receiver.receive(frame, NOW) {
                texts.push(text.into_owned());
            }
        }
        assert_eq!(texts, [text]);
    }

    #[test]
    fn public_fragments_reassemble_out_of_order_and_still_require_the_inner_signature() {
        let signer = signer();
        let announcement = encode_announcement("Alice", &NOISE, &signer, NOW).unwrap();
        let text = "a".repeat(600);
        let mut signed = encode_local(TEXT, text.as_bytes(), &NOISE, &signer, NOW).unwrap();
        let unpadded = frame_length(&signed).unwrap();
        signed.truncate(unpadded);

        let fragment = |sender, index: u16, total: u16, part: &[u8]| {
            let mut payload = Vec::from(*b"fragment");
            payload.extend_from_slice(&index.to_be_bytes());
            payload.extend_from_slice(&total.to_be_bytes());
            payload.push(TEXT);
            payload.extend_from_slice(part);
            Packet {
                version: 1,
                kind: FRAGMENT,
                timestamp: NOW,
                sender,
                recipient: None,
                route: None,
                wire_payload: &payload,
                compressed: false,
            }
            .encode(4, None)
        };
        let sender = peer_id(&NOISE);
        let first = fragment(sender, 0, 2, &signed[..400]);
        let second = fragment(sender, 1, 2, &signed[400..]);
        let mut receiver = PublicReceiver::default();
        receiver.receive(&announcement, NOW).unwrap();
        assert!(receiver.receive(&second, NOW).is_none());
        assert!(receiver.receive(&second, NOW).is_none());
        assert!(receiver
            .receive(&fragment(sender, 0, 3, b"conflict"), NOW)
            .is_none());
        assert!(matches!(
            receiver.receive(&first, NOW),
            Some(PublicEvent::Text { text: received, .. }) if received == text
        ));
        assert!(receiver.receive(&first, NOW).is_none());
        assert!(receiver.receive(&second, NOW).is_none());

        // Exercise the same packet admission used by Android GATT.
        let mut receiver = PublicReceiver::default();
        let mut stream = BlePublicStream::default();
        let mut delivered = Vec::new();
        let wire = [announcement.as_slice(), &second, &first].concat();
        for value in wire.chunks(31) {
            assert!(stream.push(value, |frame| {
                if let Some(PublicEvent::Text { text, .. }) = receiver.receive(&frame, NOW) {
                    delivered.push(text.into_owned());
                }
                true
            }));
        }
        assert_eq!(delivered, [text]);

        let mut receiver = PublicReceiver::default();
        receiver.receive(&announcement, NOW).unwrap();
        assert!(receiver.receive(&first, NOW).is_none());
        assert!(receiver
            .receive(&second, NOW + FRAGMENT_WINDOW_MS)
            .is_none());
        signed[30] ^= 1;
        let corrupted = fragment(sender, 0, 2, &signed[..400]);
        assert!(receiver
            .receive(&corrupted, NOW + FRAGMENT_WINDOW_MS)
            .is_none());
        assert!(receiver.fragments.sets.is_empty());
    }

    #[test]
    fn oversized_media_is_drained_without_disturbing_the_next_text_frame() {
        let sender = PublicSender::from_secrets("Alice".into(), &[3; 32], &[4; 32]).unwrap();
        let text = sender.text("after the file", NOW).unwrap();
        let payload = [0x31; MAX_PUBLIC_PACKET_BYTES + 120];
        for kind in [FILE_TRANSFER, NOISE_TRANSPORT] {
            let mut media = vec![0u8; 24];
            media[0] = 2;
            media[1] = kind;
            media[12..16].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            media.extend_from_slice(&payload);
            media.extend_from_slice(&[32; 32]);
            media.extend_from_slice(&text);
            let mut stream = BlePublicStream::default();
            let mut frames = Vec::new();
            for value in media.chunks(31) {
                assert!(stream.push(value, |frame| {
                    frames.push(frame);
                    true
                }));
                assert!(stream.pending.len() <= MAX_BLE_CHUNK_BYTES);
            }
            assert_eq!(frames, [text[..frame_length(&text).unwrap()].to_vec()]);
        }
        let mut invalid = [0u8; 24];
        invalid[0] = 2;
        invalid[1] = FILE_TRANSFER;
        invalid[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
        let mut offered = false;
        assert!(!BlePublicStream::default().push(&invalid, |_| {
            offered = true;
            true
        }));
        assert!(!offered);
    }

    #[test]
    fn stored_bitchat_key_derives_the_rfc_7748_public_key() {
        let secret = [
            0x77, 0x07, 0x6d, 0x0a, 0x73, 0x18, 0xa5, 0x7d, 0x3c, 0x16, 0xc1, 0x72, 0x51, 0xb2,
            0x66, 0x45, 0xdf, 0x4c, 0x2f, 0x87, 0xeb, 0xc0, 0x99, 0x2a, 0xb1, 0x77, 0xfb, 0xa5,
            0x1d, 0xb9, 0x2c, 0x2a,
        ];
        let public = [
            0x85, 0x20, 0xf0, 0x09, 0x89, 0x30, 0xa7, 0x54, 0x74, 0x8b, 0x7d, 0xdc, 0xb4, 0x3e,
            0xf7, 0x5a, 0x0d, 0xbf, 0x3a, 0x0d, 0x26, 0x38, 0x1a, 0xf4, 0xeb, 0xa4, 0xa9, 0x8e,
            0xaa, 0x9b, 0x4e, 0x6a,
        ];
        let sender = PublicSender::from_secrets("Alice".into(), &secret, &[0x42; 32]).unwrap();
        assert_eq!(sender.noise_public_key, public);
    }

    #[test]
    fn signed_public_frames_require_a_current_announcement_and_known_key() {
        let signer = signer();
        let wire = encode_announcement("Alice", &NOISE, &signer, NOW).unwrap();
        let peer = verify_announcement(&wire, NOW).unwrap();
        assert_eq!(peer.nickname, "Alice");
        let mut text = encode_public_text("Hello", &NOISE, &signer, NOW).unwrap();
        assert_eq!(
            verify_public_text(&text, &peer, NOW).as_deref(),
            Some("Hello")
        );
        let wrong = Ed25519KeyPair::from_seed_unchecked(&[0x41; 32]).unwrap();
        let from_other_key = encode_public_text("Hello", &NOISE, &wrong, NOW).unwrap();
        assert!(verify_public_text(&from_other_key, &peer, NOW).is_none());
        assert!(verify_public_text(&text, &peer, NOW + MAX_CLOCK_SKEW_MS + 1).is_none());
        // BitChat relays can change TTL without changing the signed payload.
        text[2] = 3;
        assert_eq!(
            verify_public_text(&text, &peer, NOW).as_deref(),
            Some("Hello")
        );
        text[22] ^= 1;
        assert!(verify_public_text(&text, &peer, NOW).is_none());
    }

    #[test]
    fn receive_state_pins_peers_and_suppresses_duplicates_across_relay_ttls() {
        let signer = signer();
        let alternate = Ed25519KeyPair::from_seed_unchecked(&[0x41; 32]).unwrap();
        let announce = encode_announcement("Alice", &NOISE, &signer, NOW).unwrap();
        let mut message = encode_public_text("hello", &NOISE, &signer, NOW).unwrap();
        let mut r = PublicReceiver::default();
        assert!(r.receive(&message, NOW).is_none());
        assert!(matches!(
            r.receive(&announce, NOW),
            Some(PublicEvent::Announcement(_))
        ));
        assert!(r.receive(&announce, NOW).is_none());
        let changed_key = encode_announcement("Alice", &NOISE, &alternate, NOW + 1).unwrap();
        assert!(r.receive(&changed_key, NOW + 1).is_none());
        assert!(matches!(
            r.receive(&message, NOW + 1),
            Some(PublicEvent::Text { sender, text, timestamp_ms: NOW, .. })
                if sender == peer_id(&NOISE) && text == "hello"
        ));
        message[2] = 3;
        assert!(r.receive(&message, NOW + 1).is_none());
        assert!(r.receive(&message, NOW + MAX_CLOCK_SKEW_MS + 1).is_none());
        assert!(r.receive(&message, NOW).is_none());
    }

    #[test]
    fn a_full_replay_cache_keeps_current_entries_until_they_expire() {
        let signer = signer();
        let announce = encode_announcement("Alice", &NOISE, &signer, NOW).unwrap();
        let message = encode_public_text("first", &NOISE, &signer, NOW).unwrap();
        let mut r = PublicReceiver::default();
        assert!(r.receive(&announce, NOW).is_some());
        for n in 0..MAX_SEEN_TEXTS {
            let mut signature = [0u8; 64];
            signature[..std::mem::size_of::<usize>()].copy_from_slice(&n.to_be_bytes());
            r.seen.insert((NOW, signature));
        }
        assert!(r.receive(&message, NOW).is_none());
        assert_eq!(r.seen.len(), MAX_SEEN_TEXTS);
        let later = NOW + MAX_CLOCK_SKEW_MS + 1;
        let fresh = encode_public_text("second", &NOISE, &signer, later).unwrap();
        assert!(r.receive(&fresh, later).is_some());
        assert_eq!(r.seen.len(), 1);
    }

    #[test]
    fn signed_public_text_accepts_bounded_deflate_with_the_original_wire_bytes() {
        // Default-level DEFLATE from zlib for the expected text below, without its zlib wrapper.
        let raw = [
            0xf3, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0x2b, 0xca, 0xcf, 0x55, 0x48, 0xcc, 0x53,
            0xc8, 0x4f, 0x4b, 0xcb, 0x4c, 0xce, 0x4c, 0xcc, 0xd1, 0x2d, 0xce, 0xac, 0x4a, 0x4d,
            0x51, 0x28, 0x28, 0x4d, 0xca, 0xc9, 0x4c, 0x56, 0x28, 0x49, 0xad, 0x28, 0xd1, 0x53,
            0xf0, 0x18, 0x22, 0x2a, 0x5d, 0xf3, 0x52, 0xf4, 0x00,
        ];
        let expected = "Hello from an official-sized public text. ".repeat(5) + "End.";
        let signer = signer();
        let announce = encode_announcement("Alice", &NOISE, &signer, NOW).unwrap();
        let peer = verify_announcement(&announce, NOW).unwrap();
        let encode = |version, len: u16, compressed: &[u8]| {
            let mut wire_payload = if version == 1 {
                len.to_be_bytes().to_vec()
            } else {
                u32::from(len).to_be_bytes().to_vec()
            };
            wire_payload.extend_from_slice(compressed);
            let packet = Packet {
                version,
                kind: TEXT,
                timestamp: NOW,
                sender: peer.id(),
                recipient: None,
                route: None,
                wire_payload: &wire_payload,
                compressed: true,
            };
            let signature = signer.sign(&packet.encode(0, None));
            packet.encode(7, Some(signature.as_ref()))
        };

        let wire = encode(1, 214, &raw);
        let mut receiver = PublicReceiver::default();
        assert!(receiver.receive(&announce, NOW).is_some());
        assert!(matches!(
            receiver.receive(&wire, NOW),
            Some(PublicEvent::Text { text, .. }) if text == expected
        ));
        let mut relayed = wire.clone();
        relayed[2] = 3;
        assert!(receiver.receive(&relayed, NOW).is_none());
        relayed[30] ^= 1;
        assert!(verify_public_text(&relayed, &peer, NOW).is_none());

        let wrapped = [&[0x78, 0x9c][..], &raw, &[0x95, 0xbe, 0x4d, 0x40]].concat();
        let wire = encode(2, 214, &wrapped);
        assert_eq!(
            verify_public_text(&wire, &peer, NOW).as_deref(),
            Some(expected.as_str())
        );

        for len in [0, 213, 215, 4097] {
            let wire = encode(1, len, &raw);
            assert!(verify_public_text(&wire, &peer, NOW).is_none());
        }
        for invalid in [&raw[..raw.len() - 1], &[&raw[..], &[0]].concat()] {
            let wire = encode(1, 214, invalid);
            assert!(verify_public_text(&wire, &peer, NOW).is_none());
        }
    }

    #[test]
    fn v2_public_wire_handles_both_broadcast_forms_and_refuses_unsupported_frames() {
        let signer = signer();
        let peer = verify_announcement(
            &encode_announcement("Alice", &NOISE, &signer, NOW).unwrap(),
            NOW,
        )
        .unwrap();
        let mut packet = Packet {
            version: 2,
            kind: TEXT,
            timestamp: NOW,
            sender: peer.id(),
            recipient: Some(BROADCAST),
            route: None,
            wire_payload: b"hello",
            compressed: false,
        };
        let preimage = packet.encode(0, None);
        // Android v2.2.0 BinaryProtocol: version/type, TTL zero, big-endian timestamp, flags and length.
        assert_eq!(&preimage[..3], &[2, 2, 0]);
        assert_eq!(&preimage[3..11], &NOW.to_be_bytes());
        assert_eq!(&preimage[11..16], &[1, 0, 0, 0, 5]);
        assert_eq!(&preimage[24..37], b"\xff\xff\xff\xff\xff\xff\xff\xffhello");
        assert_eq!(preimage.len(), 256);
        let sig = signer.sign(&preimage);
        let mut wire = packet.encode(7, Some(sig.as_ref()));
        assert_eq!(
            verify_public_text(&wire, &peer, NOW).as_deref(),
            Some("hello")
        );
        assert_eq!(
            verify_public_text(&wire[..101], &peer, NOW).as_deref(),
            Some("hello")
        );
        wire[255] ^= 1;
        assert!(verify_public_text(&wire, &peer, NOW).is_none());
        wire.truncate(101);
        wire[11] |= 4;
        assert!(verify_public_text(&wire, &peer, NOW).is_none());
        packet.recipient = Some([1; 8]);
        let sig = signer.sign(&packet.encode(0, None));
        assert!(verify_public_text(&packet.encode(7, Some(sig.as_ref())), &peer, NOW).is_none());
        assert!(encode_public_text(&"a".repeat(100), &NOISE, &signer, NOW).is_none());
    }
}
