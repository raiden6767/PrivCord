//! BitChat Android v2.2.0 account DMs over NIP-17 and NIP-59.
//! The identity and transport are separate from native PrivCord signaling and BitChat BLE Noise.

use crate::rng::{random_array, OsEntropy};
pub use ::nostr::prelude::{Keys, PublicKey, SecretKey};
use ::nostr::{
    nips::{
        nip44::{self, Version},
        nip59::UnwrappedGift,
    },
    prelude::{Event, EventBuilder, FinalizeEvent, Kind, Tag, Tags, Timestamp, UnsignedEvent},
};
use privcord_domain::{codec, signaling::SeenSet};

use super::{private::PrivateText, Packet, BROADCAST, MAX_PUBLIC_PACKET_BYTES, NOISE_TRANSPORT};

const PREFIX: &str = "bitchat1:";
const MAX_EVENT_BYTES: usize = 16 * 1024;
const LOOKBACK_SECS: u64 = 48 * 3600 + 15 * 60;
// Android v2.2.0 randomizes both signed layers within 22 hours for iOS's 24-hour subscription.
const WRAP_OFFSET_SECS: u32 = 22 * 3600;
const FUTURE_SKEW_SECS: u64 = 10 * 60;

/// The operator or user has verified the binding between these two addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contact {
    pub nostr_key: PublicKey,
    pub mesh_id: [u8; 8],
}

#[derive(Debug, PartialEq, Eq)]
pub struct ReceivedText {
    pub sender: Contact,
    pub rumor_id: String,
    pub sent_secs: u64,
    pub text: PrivateText,
}

fn obscured_time(now: u64) -> Option<Timestamp> {
    let sample = u32::from_le_bytes(random_array(&mut OsEntropy).ok()?);
    Some(Timestamp::from_secs(
        now.saturating_sub(u64::from(sample % (WRAP_OFFSET_SECS + 1))),
    ))
}

/// Returns a signed Nostr event. Plaintext is only embedded inside the encrypted rumor.
pub fn gift_wrap_text(
    sender: &Keys,
    local_mesh_id: [u8; 8],
    peer: Contact,
    text: &PrivateText,
    now_secs: u64,
) -> Option<String> {
    if sender.public_key() == peer.nostr_key
        || local_mesh_id == peer.mesh_id
        || local_mesh_id == BROADCAST
        || peer.mesh_id == BROADCAST
    {
        return None;
    }

    let packet = Packet {
        version: 1,
        kind: NOISE_TRANSPORT,
        timestamp: now_secs.checked_mul(1000)?,
        sender: local_mesh_id,
        recipient: Some(peer.mesh_id),
        route: None,
        wire_payload: &text.encode()?,
        compressed: false,
    }
    .encode(7, None);
    let mut rumor = UnsignedEvent::new(
        sender.public_key(),
        Timestamp::from_secs(now_secs),
        Kind::PrivateDirectMessage,
        [Tag::public_key(peer.nostr_key)],
        format!("{PREFIX}{}", codec::encode(&packet)),
    );
    rumor.ensure_id();
    let content = nip44::encrypt(
        sender.secret_key(),
        &peer.nostr_key,
        rumor.as_json(),
        Version::V2,
    )
    .ok()?;
    let seal = EventBuilder::new(Kind::Seal, content)
        .custom_created_at(obscured_time(now_secs)?)
        .finalize(sender)
        .ok()?;

    let ephemeral = Keys::generate();
    let content = nip44::encrypt(
        ephemeral.secret_key(),
        &peer.nostr_key,
        seal.as_json(),
        Version::V2,
    )
    .ok()?;
    Some(
        EventBuilder::new(Kind::GiftWrap, content)
            .tag(Tag::public_key(peer.nostr_key))
            .custom_created_at(obscured_time(now_secs)?)
            .finalize(&ephemeral)
            .ok()?
            .as_json(),
    )
}

fn admissible_time(timestamp: u64, now: u64) -> bool {
    timestamp >= now.saturating_sub(LOOKBACK_SECS)
        && timestamp <= now.saturating_add(FUTURE_SKEW_SECS)
}

fn addressed_to(tags: &Tags, recipient: PublicKey) -> bool {
    let encoded = recipient.to_hex();
    let mut recipients = tags
        .iter()
        .filter(|tag| tag.as_slice().first().is_some_and(|field| field == "p"));
    recipients
        .next()
        .is_some_and(|tag| tag.as_slice().get(1) == Some(&encoded))
        && recipients.next().is_none()
}

fn has_expired(event: &Event, now: u64) -> bool {
    event.tags.iter().any(|tag| {
        let fields = tag.as_slice();
        fields.first().is_some_and(|name| name == "expiration")
            && fields
                .get(1)
                .and_then(|field| field.parse::<u64>().ok())
                .is_none_or(|expires| expires <= now)
    })
}

/// Authenticates both signed layers and delivers once per rumor in the caller's bounded replay window.
pub fn open_gift_wrapped_text(
    recipient: &Keys,
    local_mesh_id: [u8; 8],
    known_peer: impl FnOnce(PublicKey) -> Option<Contact>,
    raw: &str,
    now_secs: u64,
    seen: &mut SeenSet,
) -> Option<ReceivedText> {
    if raw.len() > MAX_EVENT_BYTES || local_mesh_id == BROADCAST {
        return None;
    }
    let event = Event::from_json(raw).ok()?;
    if !admissible_time(event.created_at.as_secs(), now_secs)
        || has_expired(&event, now_secs)
        || !addressed_to(&event.tags, recipient.public_key())
    {
        return None;
    }
    let gift = UnwrappedGift::from_gift_wrap(recipient, &event).ok()?;
    let rumor = gift.rumor;
    let sender = known_peer(gift.sender)?;
    if gift.sender != sender.nostr_key
        || gift.sender == recipient.public_key()
        || sender.mesh_id == local_mesh_id
        || sender.mesh_id == BROADCAST
        || rumor.kind != Kind::PrivateDirectMessage
        || !admissible_time(rumor.created_at.as_secs(), now_secs)
        || !addressed_to(&rumor.tags, recipient.public_key())
    {
        return None;
    }

    let encoded = rumor.content.strip_prefix(PREFIX)?;
    if encoded.len() > MAX_PUBLIC_PACKET_BYTES * 2 {
        return None;
    }
    let wire = codec::decode(encoded)?;
    let sent_ms = rumor.created_at.as_secs().checked_mul(1000)?;
    let (packet, signature) = Packet::decode_wire(&wire, sent_ms)?;
    if signature.is_some()
        || packet.kind != NOISE_TRANSPORT
        || packet.route.is_some()
        || packet.sender != sender.mesh_id
        || packet.recipient != Some(local_mesh_id)
    {
        return None;
    }
    let text = PrivateText::decode(&packet.payload()?)?;
    let id = rumor.id?.to_hex();
    seen.first_time(&id).then_some(ReceivedText {
        sender,
        rumor_id: id,
        sent_secs: rumor.created_at.as_secs(),
        text,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn identity(byte: u8) -> Keys {
        Keys::new(SecretKey::from_slice(&[byte; 32]).unwrap())
    }

    #[test]
    fn account_gift_wrap_checks_recipient_peer_binding_and_rumor_replay() {
        let alice = identity(7);
        let bob = identity(9);
        let alice_contact = Contact {
            nostr_key: alice.public_key(),
            mesh_id: [1; 8],
        };
        let bob_contact = Contact {
            nostr_key: bob.public_key(),
            mesh_id: [2; 8],
        };
        let text = PrivateText {
            message_id: "message-id".into(),
            text: "Only Bob should read this".into(),
        };
        let raw = gift_wrap_text(&alice, alice_contact.mesh_id, bob_contact, &text, NOW).unwrap();
        let outer = Event::from_json(&raw).unwrap();
        assert_eq!(outer.kind, Kind::GiftWrap);
        assert_ne!(outer.pubkey, alice.public_key());
        assert_ne!(outer.pubkey, bob.public_key());
        assert!(!raw.contains(&text.text));
        assert!(!raw.contains(&alice.public_key().to_hex()));
        let sdk = UnwrappedGift::from_gift_wrap(&bob, &outer).unwrap();
        assert_eq!(sdk.sender, alice.public_key());
        assert_eq!(sdk.rumor.kind, Kind::PrivateDirectMessage);
        assert!(sdk.rumor.content.starts_with(PREFIX));

        let mut seen = SeenSet::new(100);
        let wrong_mesh = Contact {
            mesh_id: [3; 8],
            ..alice_contact
        };
        let wrong_nostr = Contact {
            nostr_key: identity(10).public_key(),
            ..alice_contact
        };
        let open = |recipient: &Keys, local, peer, raw: &str, now, seen: &mut SeenSet| {
            open_gift_wrapped_text(recipient, local, |_| Some(peer), raw, now, seen).map(|m| m.text)
        };
        assert!(open(&bob, bob_contact.mesh_id, wrong_mesh, &raw, NOW, &mut seen).is_none());
        assert!(open(&bob, bob_contact.mesh_id, wrong_nostr, &raw, NOW, &mut seen).is_none());
        assert!(open(
            &identity(10),
            bob_contact.mesh_id,
            alice_contact,
            &raw,
            NOW,
            &mut seen
        )
        .is_none());
        let mut tampered = outer;
        tampered.content.push('A');
        assert!(open(
            &bob,
            bob_contact.mesh_id,
            alice_contact,
            &tampered.as_json(),
            NOW,
            &mut seen
        )
        .is_none());
        assert!(open(
            &bob,
            bob_contact.mesh_id,
            alice_contact,
            &raw,
            NOW + LOOKBACK_SECS + 1,
            &mut seen
        )
        .is_none());

        assert_eq!(
            open(
                &bob,
                bob_contact.mesh_id,
                alice_contact,
                &raw,
                NOW,
                &mut seen
            ),
            Some(text.clone())
        );
        assert!(open(
            &bob,
            bob_contact.mesh_id,
            alice_contact,
            &raw,
            NOW,
            &mut seen
        )
        .is_none());
        let rewrapped =
            gift_wrap_text(&alice, alice_contact.mesh_id, bob_contact, &text, NOW).unwrap();
        assert_ne!(raw, rewrapped);
        assert!(open(
            &bob,
            bob_contact.mesh_id,
            alice_contact,
            &rewrapped,
            NOW,
            &mut seen
        )
        .is_none());
    }
}
