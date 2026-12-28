//! BitChat 0x25 group text payloads. The caller supplies the active group epoch
//! and its authenticated roster. Delivery, epoch updates and replay tracking
//! belong to the group service.

use ring::{
    aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305},
    signature::{KeyPair, UnparsedPublicKey, ED25519},
};
use std::fmt;
use zeroize::Zeroizing;

use super::{take, Packet, PublicSender, GROUP_TEXT, MAX_PAYLOAD};
use crate::rng::{random_array, OsEntropy};
use std::borrow::Cow;

mod state;

pub use state::{
    GroupIdentity, GroupMember, GroupMembershipChange, GroupRotation, GroupState, GroupUpdate,
};

/// Group packets are unsigned on the outside. The envelope authenticates
/// its author and content against the group’s current epoch and roster.
pub fn encode_packet(sender: &PublicSender, timestamp_ms: u64, envelope: &[u8]) -> Option<Vec<u8>> {
    if envelope.is_empty() || envelope.len() > MAX_PAYLOAD {
        return None;
    }
    Some(
        Packet {
            version: 1,
            kind: GROUP_TEXT,
            timestamp: timestamp_ms,
            sender: sender.id(),
            recipient: None,
            route: None,
            wire_payload: envelope,
            compressed: false,
        }
        .encode(7, None),
    )
}

pub fn is_group_packet(wire: &[u8]) -> bool {
    wire.get(1) == Some(&GROUP_TEXT)
}

pub fn decode_packet(wire: &[u8], now_ms: u64) -> Option<Cow<'_, [u8]>> {
    let (packet, _) = Packet::decode_wire(wire, now_ms)?;
    (packet.kind == GROUP_TEXT)
        .then(|| packet.payload())
        .flatten()
}

pub fn envelope_group_id(payload: &[u8]) -> Option<[u8; 16]> {
    fields::<6>(payload)?[1]?.try_into().ok()
}

const LEGACY_DOMAIN: &[u8] = b"bitchat-group-msg-v1";
const DOMAIN: &[u8] = b"bitchat-group-msg-v2";
const SIGNATURE_V2_FIELD: usize = 13;
const MAX_ID_BYTES: usize = 128;
const TAG_BYTES: usize = 16;

/// An authenticated message from a member of the supplied epoch roster.
#[derive(PartialEq, Eq)]
pub struct GroupText {
    pub id: String,
    pub sender_signing_key: [u8; 32],
    pub nickname: String,
    pub timestamp_ms: u64,
    pub text: String,
}

impl fmt::Debug for GroupText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupText").finish_non_exhaustive()
    }
}

#[derive(Clone, Copy)]
pub struct GroupEpoch {
    pub id: [u8; 16],
    pub number: u32,
}

impl fmt::Debug for GroupEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupEpoch")
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

impl GroupEpoch {
    /// Seal text for the active epoch, including both official signature fields.
    pub fn seal_text(
        self,
        key: &[u8; 32],
        sender: &PublicSender,
        id: &str,
        timestamp_ms: u64,
        text: &str,
    ) -> Option<Vec<u8>> {
        let nonce = random_array(&mut OsEntropy).ok()?;
        self.seal_with_nonce(key, sender, id, timestamp_ms, text, nonce)
    }

    fn seal_with_nonce(
        self,
        key: &[u8; 32],
        sender: &PublicSender,
        id: &str,
        timestamp_ms: u64,
        text: &str,
        nonce: [u8; 12],
    ) -> Option<Vec<u8>> {
        let nickname = sender.nickname.as_str();
        if !valid_text(id, nickname, text) {
            return None;
        }
        let aad = self.context();
        let legacy = signing_content(None, &aad, id, timestamp_ms, text)?;
        let current = signing_content(Some(nickname), &aad, id, timestamp_ms, text)?;
        let mut inner = Zeroizing::new(Vec::new());
        put(&mut inner, 1, id.as_bytes())?;
        put(&mut inner, 2, sender.signer.public_key().as_ref())?;
        put(&mut inner, 3, nickname.as_bytes())?;
        put(&mut inner, 4, &timestamp_ms.to_be_bytes())?;
        put(&mut inner, 5, text.as_bytes())?;
        put(&mut inner, 6, sender.signer.sign(&legacy).as_ref())?;
        put(
            &mut inner,
            SIGNATURE_V2_FIELD as u8,
            sender.signer.sign(&current).as_ref(),
        )?;
        aead(key)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut *inner,
            )
            .ok()?;
        let mut out = Vec::new();
        put(&mut out, 1, &self.id)?;
        put(&mut out, 2, &self.number.to_be_bytes())?;
        put(&mut out, 3, &nonce)?;
        put(&mut out, 4, &inner)?;
        (out.len() <= MAX_PAYLOAD).then_some(out)
    }

    /// Open text only for this exact group and epoch. The roster must come
    /// from verified group state and must not be derived from the message.
    /// Callers must separately enforce freshness and deduplicate message IDs.
    pub fn open_text(
        self,
        key: &[u8; 32],
        roster: &[[u8; 32]],
        payload: &[u8],
    ) -> Option<GroupText> {
        if payload.len() > MAX_PAYLOAD {
            return None;
        }
        let outer = fields::<6>(payload)?;
        if outer[1]? != self.id || outer[2]? != self.number.to_be_bytes() || outer[5].is_some() {
            return None;
        }
        let nonce = outer[3]?.try_into().ok()?;
        let encrypted = outer[4]?;
        if encrypted.len() <= TAG_BYTES {
            return None;
        }
        let aad = self.context();
        let mut plaintext = Zeroizing::new(encrypted.to_vec());
        let inner = aead(key)?
            .open_in_place(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut plaintext,
            )
            .ok()?;
        let inner = fields::<{ SIGNATURE_V2_FIELD + 1 }>(inner)?;
        let id = str::from_utf8(inner[1]?).ok()?;
        let signer = <[u8; 32]>::try_from(inner[2]?).ok()?;
        let nickname = str::from_utf8(inner[3]?).ok()?;
        let timestamp_ms = u64::from_be_bytes(inner[4]?.try_into().ok()?);
        let text = str::from_utf8(inner[5]?).ok()?;
        if !roster.contains(&signer) || !valid_text(id, nickname, text) {
            return None;
        }
        let verifying_key = UnparsedPublicKey::new(&ED25519, signer);
        verifying_key
            .verify(
                &signing_content(None, &aad, id, timestamp_ms, text)?,
                inner[6]?,
            )
            .ok()?;
        verifying_key
            .verify(
                &signing_content(Some(nickname), &aad, id, timestamp_ms, text)?,
                inner[SIGNATURE_V2_FIELD]?,
            )
            .ok()?;
        Some(GroupText {
            id: id.to_owned(),
            sender_signing_key: signer,
            nickname: nickname.to_owned(),
            timestamp_ms,
            text: text.to_owned(),
        })
    }

    fn context(self) -> [u8; 20] {
        let mut aad = [0; 20];
        aad[..16].copy_from_slice(&self.id);
        aad[16..].copy_from_slice(&self.number.to_be_bytes());
        aad
    }
}

fn valid_text(id: &str, nickname: &str, text: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.bytes().any(|byte| byte.is_ascii_control())
        && nickname.len() <= usize::from(u8::MAX)
        && text.len() <= MAX_PAYLOAD
        && !text.trim().is_empty()
}

fn aead(key: &[u8; 32]) -> Option<LessSafeKey> {
    UnboundKey::new(&CHACHA20_POLY1305, key)
        .ok()
        .map(LessSafeKey::new)
}

fn signing_content(
    nickname: Option<&str>,
    aad: &[u8; 20],
    id: &str,
    timestamp_ms: u64,
    text: &str,
) -> Option<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(nickname.map_or(LEGACY_DOMAIN, |_| DOMAIN).to_vec());
    out.extend_from_slice(aad);
    if let Some(nickname) = nickname {
        for value in [id, nickname] {
            out.extend_from_slice(&u32::try_from(value.len()).ok()?.to_be_bytes());
            out.extend_from_slice(value.as_bytes());
        }
    } else {
        out.extend_from_slice(id.as_bytes());
    }
    out.extend_from_slice(&timestamp_ms.to_be_bytes());
    if nickname.is_some() {
        out.extend_from_slice(&u32::try_from(text.len()).ok()?.to_be_bytes());
    }
    out.extend_from_slice(text.as_bytes());
    Some(out)
}

fn put(out: &mut Vec<u8>, tag: u8, value: &[u8]) -> Option<()> {
    out.push(tag);
    out.extend_from_slice(&u16::try_from(value.len()).ok()?.to_be_bytes());
    out.extend_from_slice(value);
    Some(())
}

fn fields<const N: usize>(mut input: &[u8]) -> Option<[Option<&[u8]>; N]> {
    let mut out = [None; N];
    while !input.is_empty() {
        let [tag, high, low] = *take(&mut input)?;
        let size = usize::from(u16::from_be_bytes([high, low]));
        let (value, tail) = input.split_at_checked(size)?;
        if let Some(slot) = out.get_mut(usize::from(tag)) {
            if slot.replace(value).is_some() {
                return None;
            }
        }
        input = tail;
    }
    Some(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    // Generated independently with Python cryptography's Ed25519 and
    // ChaCha20-Poly1305 against the official Swift GroupCrypto wire layout.
    const REFERENCE: &str = concat!(
        "010010101010101010101010101010101010100200040000000703000c30303030303030",
        "30303030300400e846ba39033e2e0bd69108e12dee6e462c1c2af9e743ac850529904d70",
        "9c30fa77c8be486152eb611232e319f1132defc070dccad12519a67f611563caedddb981",
        "e7ea854a95a436290b6a8ab633eca17c74311fd924e2802c5c014e58d982e506c96caca7",
        "23e61f443dbd2febee005f7baddb3074e98ce1936d4c00b0f45ee40c1cbb469fc0745365",
        "a8fc09bcfdf7feafb921862fe41a82edb5eb3f27fd018288959f3c5b3dfcb77c767c3348",
        "6c973673057c07e4adc0b8df31e1f9f5b3d257dd3130eb513fbee2b6f8141b1459dd0e03",
        "b7b8acd8f5abe584411b3d0ca48a53db668d644f04b4dbed",
    );
    const EPOCH: GroupEpoch = GroupEpoch {
        id: [0x10; 16],
        number: 7,
    };
    const KEY: [u8; 32] = [0x20; 32];
    const NONCE: [u8; 12] = [0x30; 12];
    const TIMESTAMP: u64 = 1_750_000_000_001;
    const TEXT: &str = "Meet at the café";

    fn reference() -> Vec<u8> {
        let (pairs, tail) = REFERENCE.as_bytes().as_chunks::<2>();
        assert!(tail.is_empty());
        pairs
            .iter()
            .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn sender() -> PublicSender {
        PublicSender::from_secrets("Noor".to_owned(), &[0x13; 32], &[0x42; 32]).unwrap()
    }

    #[test]
    fn matches_reference_in_both_directions() {
        let sender = sender();
        let expected = reference();
        assert_eq!(
            EPOCH
                .seal_with_nonce(&KEY, &sender, "msg-12", TIMESTAMP, TEXT, NONCE)
                .unwrap(),
            expected
        );
        let roster = [sender.signing_public_key().unwrap()];
        let message = EPOCH.open_text(&KEY, &roster, &expected).unwrap();
        assert_eq!(message.id, "msg-12");
        assert_eq!(message.nickname, "Noor");
        assert_eq!(message.text, TEXT);
        assert_eq!(message.timestamp_ms, TIMESTAMP);
        assert_eq!(message.sender_signing_key, roster[0]);

        let first = EPOCH
            .seal_text(&KEY, &sender, "msg-12", TIMESTAMP, TEXT)
            .unwrap();
        let second = EPOCH
            .seal_text(&KEY, &sender, "msg-12", TIMESTAMP, TEXT)
            .unwrap();
        assert_ne!(first, second);
        assert!(EPOCH.open_text(&KEY, &roster, &first) == Some(message));
    }

    #[test]
    fn rejects_invalid_epoch_roster_and_wire() {
        let wire = reference();
        let roster = [sender().signing_public_key().unwrap()];
        assert!(EPOCH.open_text(&KEY, &[], &wire).is_none());
        assert!(EPOCH.open_text(&[0; 32], &roster, &wire).is_none());
        assert!(GroupEpoch { number: 8, ..EPOCH }
            .open_text(&KEY, &roster, &wire)
            .is_none());
        assert!(GroupEpoch {
            id: [0; 16],
            ..EPOCH
        }
        .open_text(&KEY, &roster, &wire)
        .is_none());
        let mut damaged = wire.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert!(EPOCH.open_text(&KEY, &roster, &damaged).is_none());
        let mut repeated = wire.clone();
        repeated.extend_from_slice(wire.get(..19).unwrap());
        assert!(EPOCH.open_text(&KEY, &roster, &repeated).is_none());
        for cut in 0..wire.len() {
            assert!(EPOCH
                .open_text(&KEY, &roster, wire.get(..cut).unwrap())
                .is_none());
        }
    }

    #[test]
    fn shared_epoch_key_cannot_substitute_a_sender_nickname() {
        let wire = reference();
        let roster = [sender().signing_public_key().unwrap()];
        let outer = fields::<6>(&wire).unwrap();
        let mut body = outer[4].unwrap().to_vec();
        let cipher = aead(&KEY).unwrap();
        let aad = EPOCH.context();
        let plain = cipher
            .open_in_place(
                Nonce::assume_unique_for_key(NONCE),
                Aad::from(aad),
                &mut body,
            )
            .unwrap();
        let source = fields::<{ SIGNATURE_V2_FIELD + 1 }>(plain).unwrap();
        let mut changed = Vec::new();
        for (tag, value) in source.into_iter().enumerate() {
            if let Some(value) = value {
                put(
                    &mut changed,
                    tag as u8,
                    if tag == 3 { b"Impersonator" } else { value },
                )
                .unwrap();
            }
        }
        let mut rewritten = Vec::new();
        let nonce = [0x31; 12];
        cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                &mut changed,
            )
            .unwrap();
        put(&mut rewritten, 1, &EPOCH.id).unwrap();
        put(&mut rewritten, 2, &EPOCH.number.to_be_bytes()).unwrap();
        put(&mut rewritten, 3, &nonce).unwrap();
        put(&mut rewritten, 4, &changed).unwrap();
        assert!(EPOCH.open_text(&KEY, &roster, &rewritten).is_none());
    }
}
