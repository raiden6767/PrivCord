//! Verification of modern signed BitChat group invites and key updates.

use crate::{
    kdf::sha256,
    rng::{random_array, OsEntropy},
};
use privcord_domain::codec::hex;
use ring::signature::{UnparsedPublicKey, ED25519};
use std::{collections::BTreeSet, fmt};
use zeroize::Zeroizing;

use super::{fields, put, take, GroupEpoch, GroupText, PublicSender};
use crate::bitchat::PublicPeer;

const MAX_MEMBERS: usize = 64;
const MAX_STATE_BYTES: usize = 16 * 1024;
const MAX_EPOCH_STEP: u32 = 1_024;

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct GroupIdentity {
    fingerprint: [u8; 32],
    signing_key: [u8; 32],
}

impl GroupIdentity {
    /// Use the remote static Noise key and the Ed25519 key authenticated by the
    /// session. For the local identity, use the matching local public keys.
    pub fn from_fingerprint(fingerprint: [u8; 32], signing_key: [u8; 32]) -> Self {
        Self {
            fingerprint,
            signing_key,
        }
    }

    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    pub fn signing_key(&self) -> [u8; 32] {
        self.signing_key
    }

    pub fn from_public_keys(noise_key: &[u8; 32], signing_key: [u8; 32]) -> Self {
        Self {
            fingerprint: sha256(noise_key),
            signing_key,
        }
    }
}

impl fmt::Debug for GroupIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupIdentity").finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct GroupMember {
    identity: GroupIdentity,
    pub nickname: String,
    /// A route signed by the group admin. A transport still needs to
    /// authenticate the Nostr peer before trusting control messages from it.
    pub nostr_routing_key: Option<[u8; 32]>,
}

impl GroupMember {
    pub fn identity(&self) -> GroupIdentity {
        self.identity
    }
}

impl fmt::Debug for GroupMember {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupMember").finish_non_exhaustive()
    }
}

pub struct GroupState {
    epoch: GroupEpoch,
    key: Zeroizing<[u8; 32]>,
    name: String,
    members: Vec<GroupMember>,
    creator: GroupIdentity,
    admins: BTreeSet<[u8; 32]>,
    crew_mode: bool,
}

impl fmt::Debug for GroupState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupState")
            .field("epoch", &self.epoch.number)
            .field("member_count", &self.members.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum GroupUpdate {
    Active(GroupState),
    Removed(GroupEpoch),
}

/// One founder-authorized change to a nearby group's roster.
#[derive(Debug)]
pub enum GroupMembershipChange<'a> {
    Add(&'a PublicPeer),
    Remove(GroupIdentity),
}

pub struct GroupRotation {
    /// Updated roster and key. Only send it to members in the new roster.
    pub signed_state: Zeroizing<Vec<u8>>,
    /// Updated roster with an unrelated key for the removed peer.
    pub removal_notice: Option<Zeroizing<Vec<u8>>>,
}

impl fmt::Debug for GroupRotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GroupRotation").finish_non_exhaustive()
    }
}

impl GroupState {
    /// Generate a creator-signed epoch for a new nearby group. Invitees must
    /// come from verified discovery and receive the payload only through Noise.
    pub fn create(
        creator: &PublicSender,
        name: &str,
        invitees: &[&PublicPeer],
    ) -> Option<Zeroizing<Vec<u8>>> {
        let epoch = GroupEpoch {
            id: random_array(&mut OsEntropy).ok()?,
            number: 1,
        };
        let key = Zeroizing::new(random_array(&mut OsEntropy).ok()?);
        Self::sign_initial(creator, name, invitees, epoch, &key)
    }

    fn sign_initial(
        creator: &PublicSender,
        name: &str,
        invitees: &[&PublicPeer],
        epoch: GroupEpoch,
        key: &[u8; 32],
    ) -> Option<Zeroizing<Vec<u8>>> {
        if invitees.len() >= MAX_MEMBERS {
            return None;
        }
        let local = GroupMember {
            identity: creator.group_identity()?,
            nickname: creator.nickname.clone(),
            nostr_routing_key: None,
        };
        let members: Vec<_> = std::iter::once(local)
            .chain(invitees.iter().map(|peer| nearby_member(peer)))
            .collect();
        Self::sign_founder_state(creator, name, &members, epoch, key)
    }

    /// Prepare a new epoch for a locally founded nearby group. The caller must
    /// persist the state and its recipient-specific deliveries as one operation.
    pub fn rotate_founder(
        &self,
        creator: &PublicSender,
        change: GroupMembershipChange<'_>,
    ) -> Option<GroupRotation> {
        let owner = creator.group_identity()?;
        if !self.can_rotate_as(owner) {
            return None;
        }
        let mut members = self.members.clone();
        let removed = match change {
            GroupMembershipChange::Add(peer) => {
                if self.contains(peer.group_identity()) {
                    return None;
                }
                members.push(nearby_member(peer));
                false
            }
            GroupMembershipChange::Remove(identity) => {
                if identity == owner {
                    return None;
                }
                let index = members
                    .iter()
                    .position(|member| member.identity == identity)?;
                members.remove(index);
                true
            }
        };
        let number = self
            .epoch
            .number
            .checked_add(1)
            .filter(|number| *number < u32::MAX)?;
        let epoch = GroupEpoch {
            id: self.epoch.id,
            number,
        };
        let key = Zeroizing::new(random_array(&mut OsEntropy).ok()?);
        if *key == *self.key {
            return None;
        }
        let signed_state = Self::sign_founder_state(creator, &self.name, &members, epoch, &key)?;
        let removal_notice = if removed {
            let throwaway = Zeroizing::new(random_array(&mut OsEntropy).ok()?);
            if *throwaway == *key || *throwaway == *self.key {
                return None;
            }
            Some(Self::sign_founder_state(
                creator, &self.name, &members, epoch, &throwaway,
            )?)
        } else {
            None
        };
        Some(GroupRotation {
            signed_state,
            removal_notice,
        })
    }

    fn sign_founder_state(
        creator: &PublicSender,
        name: &str,
        members: &[GroupMember],
        epoch: GroupEpoch,
        key: &[u8; 32],
    ) -> Option<Zeroizing<Vec<u8>>> {
        let name = name.trim();
        if name.is_empty()
            || name.len() > 160
            || name.chars().count() > 40
            || name.chars().any(char::is_control)
            || !(1..=MAX_MEMBERS).contains(&members.len())
        {
            return None;
        }
        let owner = creator.group_identity()?;
        let mut roster = vec![u8::try_from(members.len()).ok()?];
        for member in members {
            let nickname = member.nickname.as_str();
            let mut end = nickname.len().min(64);
            while !nickname.is_char_boundary(end) {
                end -= 1;
            }
            let nickname = nickname.get(..end)?;
            roster.extend_from_slice(&member.identity.fingerprint);
            roster.extend_from_slice(&member.identity.signing_key);
            roster.push(u8::try_from(nickname.len()).ok()?);
            roster.extend_from_slice(nickname.as_bytes());
        }
        // Reject duplicate Noise fingerprints or signing keys before signing.
        parse_roster(&roster)?;
        let common = signature_body(epoch, key, &roster, name);
        let fingerprint_hash = sha256(hex(&owner.fingerprint).as_bytes());
        let legacy = [b"bitchat-group-v1".as_slice(), &common].concat();
        let authority = [fingerprint_hash.as_slice(), &fingerprint_hash, &[0]].concat();
        let modern = modern_signature_body(&common, &owner.fingerprint, &authority, &[]);
        let mut payload = Zeroizing::new(Vec::with_capacity(roster.len() + name.len() + 256));
        put(&mut payload, 1, &epoch.id)?;
        put(&mut payload, 2, name.as_bytes())?;
        put(&mut payload, 3, key)?;
        put(&mut payload, 4, &epoch.number.to_be_bytes())?;
        put(&mut payload, 5, &roster)?;
        put(&mut payload, 6, &owner.fingerprint)?;
        put(&mut payload, 7, creator.signer.sign(&legacy).as_ref())?;
        put(&mut payload, 12, creator.signer.sign(&modern).as_ref())?;
        (payload.len() < crate::bitchat::private::MAX_PRIVATE_PLAINTEXT).then_some(payload)
    }

    /// Verify an invite from an authenticated peer for this local identity.
    /// The group service must still obtain user consent and check any
    /// previously known state or removal for this group ID.
    pub fn verify_invite(
        payload: &[u8],
        authenticated_sender: GroupIdentity,
        recipient: GroupIdentity,
    ) -> Option<Self> {
        let state = Self::verify(payload, authenticated_sender)?;
        state.contains(recipient).then_some(state)
    }

    /// Verify a rotation against existing authority. Use the resulting removal
    /// epoch as a tombstone instead of persisting a key for the removed member.
    pub fn verify_update(
        &self,
        payload: &[u8],
        authenticated_sender: GroupIdentity,
        recipient: GroupIdentity,
    ) -> Option<GroupUpdate> {
        if !self.contains(authenticated_sender)
            || !self.admins.contains(&authenticated_sender.fingerprint)
            || !self.contains(recipient)
        {
            return None;
        }
        let next = Self::verify(payload, authenticated_sender)?;
        let advance = next.epoch.number.checked_sub(self.epoch.number)?;
        if next.epoch.id != self.epoch.id
            || next.creator != self.creator
            || advance > MAX_EPOCH_STEP
            || (advance == 0 && *next.key >= *self.key)
        {
            return None;
        }
        match next
            .members
            .iter()
            .find(|m| m.identity.fingerprint == recipient.fingerprint)
        {
            Some(member) if member.identity == recipient => Some(GroupUpdate::Active(next)),
            Some(_) => None,
            None => Some(GroupUpdate::Removed(next.epoch)),
        }
    }

    /// Check a later removal notice against the creator pinned at removal time.
    pub fn verify_creator_removal(
        payload: &[u8],
        creator: GroupIdentity,
        removed: GroupIdentity,
    ) -> Option<GroupEpoch> {
        let state = Self::verify(payload, creator)?;
        (state.is_creator(creator)
            && !state
                .members
                .iter()
                .any(|member| member.identity.fingerprint == removed.fingerprint))
        .then_some(state.epoch)
    }

    pub fn state_group_id(payload: &[u8]) -> Option<[u8; 16]> {
        if payload.len() > MAX_STATE_BYTES {
            return None;
        }
        fields::<13>(payload)?[1]?.try_into().ok()
    }

    pub fn epoch(&self) -> GroupEpoch {
        self.epoch
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn creator(&self) -> GroupIdentity {
        self.creator
    }

    pub fn is_creator(&self, identity: GroupIdentity) -> bool {
        self.creator == identity
    }

    pub fn can_rotate_as(&self, identity: GroupIdentity) -> bool {
        self.is_creator(identity)
            && self.admins.len() == 1
            && !self.crew_mode
            && self
                .members
                .iter()
                .all(|member| member.nostr_routing_key.is_none())
    }

    pub fn has_member(&self, identity: GroupIdentity) -> bool {
        self.contains(identity)
    }

    pub fn members(&self) -> &[GroupMember] {
        &self.members
    }

    pub fn crew_mode(&self) -> bool {
        self.crew_mode
    }

    /// Seal text only for a sender in the verified epoch roster.
    pub fn seal_text(
        &self,
        sender: &PublicSender,
        id: &str,
        timestamp_ms: u64,
        text: &str,
    ) -> Option<Vec<u8>> {
        let identity = sender.group_identity()?;
        if !self.contains(identity) {
            return None;
        }
        self.epoch
            .seal_text(&self.key, sender, id, timestamp_ms, text)
    }

    /// Open a group text using only the signing keys from verified state.
    pub fn open_text(&self, payload: &[u8]) -> Option<GroupText> {
        let roster: Vec<_> = self
            .members
            .iter()
            .map(|m| m.identity.signing_key)
            .collect();
        self.epoch.open_text(&self.key, &roster, payload)
    }

    fn contains(&self, identity: GroupIdentity) -> bool {
        self.members
            .iter()
            .any(|member| member.identity == identity)
    }

    fn verify(payload: &[u8], sender: GroupIdentity) -> Option<Self> {
        if payload.len() > MAX_STATE_BYTES {
            return None;
        }
        let fields = fields::<13>(payload)?;
        let epoch = GroupEpoch {
            id: fields[1]?.try_into().ok()?,
            number: u32::from_be_bytes(fields[4]?.try_into().ok()?),
        };
        if !(1..u32::MAX).contains(&epoch.number) {
            return None;
        }
        let name = str::from_utf8(fields[2]?).ok()?;
        if name.is_empty() || name.len() > 160 || name.trim().is_empty() {
            return None;
        }

        let roster = fields[5]?;
        let creator_fp = fields[6]?.try_into().ok()?;
        let mut members = parse_roster(roster)?;
        let creator = members
            .iter()
            .find(|m| m.identity.fingerprint == creator_fp)?
            .identity;
        let admins = fields[9].map_or_else(|| Some(BTreeSet::from([creator_fp])), parse_admins)?;
        let signer = fields[10].map_or(Some(creator_fp), |value| value.try_into().ok())?;
        let crew_mode = match fields[11] {
            None | Some([0]) => false,
            Some([1]) => true,
            _ => return None,
        };
        if signer != sender.fingerprint
            || !admins.contains(&signer)
            || !admins.contains(&creator_fp)
            || !admins
                .iter()
                .all(|fp| members.iter().any(|m| m.identity.fingerprint == *fp))
            || !members.iter().any(|member| member.identity == sender)
        {
            return None;
        }

        let key = Zeroizing::new(<[u8; 32]>::try_from(fields[3]?).ok()?);
        let signed = signature_body(epoch, &key, roster, name);

        let admins_hex = admins
            .iter()
            .map(|fp| hex(fp))
            .collect::<Vec<_>>()
            .join(",");
        let mut authority = Vec::new();
        authority.extend_from_slice(&sha256(admins_hex.as_bytes()));
        authority.extend_from_slice(&sha256(hex(&signer).as_bytes()));
        authority.push(u8::from(crew_mode));

        let verifying_key = UnparsedPublicKey::new(&ED25519, sender.signing_key);
        let creator_only = signer == creator_fp && admins.len() == 1 && !crew_mode;
        let compat = if creator_only {
            [b"bitchat-group-v1".as_slice(), &signed].concat()
        } else {
            [b"bitchat-group-v2".as_slice(), &signed, &authority].concat()
        };
        verifying_key.verify(&compat, fields[7]?).ok()?;

        let routes = fields[8].unwrap_or_default();
        let modern = modern_signature_body(&signed, &creator_fp, &authority, routes);
        verifying_key.verify(&modern, fields[12]?).ok()?;
        if fields[8].is_some() {
            apply_routes(&mut members, routes)?;
        }

        Some(Self {
            epoch,
            key,
            name: name.trim().to_owned(),
            members,
            creator,
            admins,
            crew_mode,
        })
    }
}

fn nearby_member(peer: &PublicPeer) -> GroupMember {
    GroupMember {
        identity: peer.group_identity(),
        nickname: peer.nickname.clone(),
        nostr_routing_key: None,
    }
}

fn signature_body(epoch: GroupEpoch, key: &[u8; 32], roster: &[u8], name: &str) -> Vec<u8> {
    [
        epoch.context().as_slice(),
        &sha256(key),
        &sha256(roster),
        &sha256(name.as_bytes()),
    ]
    .concat()
}

fn modern_signature_body(
    common: &[u8],
    creator: &[u8; 32],
    authority: &[u8],
    routes: &[u8],
) -> Vec<u8> {
    [
        b"bitchat-group-v3".as_slice(),
        common,
        &sha256(hex(creator).as_bytes()),
        authority,
        &sha256(routes),
    ]
    .concat()
}

fn parse_roster(mut roster: &[u8]) -> Option<Vec<GroupMember>> {
    let (count, content) = roster.split_first()?;
    let count = usize::from(*count);
    if !(1..=MAX_MEMBERS).contains(&count) {
        return None;
    }
    roster = content;
    let mut members = Vec::with_capacity(count);
    let mut fingerprints = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for _ in 0..count {
        let fingerprint = *take(&mut roster)?;
        let signing_key = *take(&mut roster)?;
        let [nickname_len] = *take(&mut roster)?;
        if nickname_len > 64 || !fingerprints.insert(fingerprint) || !keys.insert(signing_key) {
            return None;
        }
        let (nickname, remaining) = roster.split_at_checked(usize::from(nickname_len))?;
        members.push(GroupMember {
            identity: GroupIdentity {
                fingerprint,
                signing_key,
            },
            nickname: str::from_utf8(nickname).ok()?.to_owned(),
            nostr_routing_key: None,
        });
        roster = remaining;
    }
    roster.is_empty().then_some(members)
}

fn parse_admins(mut data: &[u8]) -> Option<BTreeSet<[u8; 32]>> {
    let [count] = *take(&mut data)?;
    let count = usize::from(count);
    if !(1..=MAX_MEMBERS).contains(&count) || data.len() != count * 32 {
        return None;
    }
    let admins: BTreeSet<_> = data.as_chunks::<32>().0.iter().copied().collect();
    (admins.len() == count).then_some(admins)
}

fn apply_routes(members: &mut [GroupMember], mut routes: &[u8]) -> Option<()> {
    let [count] = *take(&mut routes)?;
    let count = usize::from(count);
    if !(1..=members.len()).contains(&count) || routes.len() != count * 64 {
        return None;
    }
    let mut remaining = members.iter_mut();
    for _ in 0..count {
        let fingerprint = *take::<32>(&mut routes)?;
        let public_key = *take(&mut routes)?;
        let member = remaining.find(|member| member.identity.fingerprint == fingerprint)?;
        member.nostr_routing_key = Some(public_key);
    }
    Some(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn founder_encoding_matches_the_independent_noise_invite_fixture() {
        use crate::bitchat::PublicReceiver;
        let creator = PublicSender::from_secrets("Alice".into(), &[1; 32], &[0x42; 32]).unwrap();
        let bob = PublicSender::from_secrets("Bob".into(), &[2; 32], &[0x43; 32]).unwrap();
        let now = 1_700_000_000_000;
        let mut discovery = PublicReceiver::default();
        discovery.receive(&bob.announce(now).unwrap(), now).unwrap();
        let peer = discovery.peers().next().unwrap();
        let signed = GroupState::sign_initial(
            &creator,
            "Night route",
            &[peer],
            GroupEpoch {
                id: [0x10; 16],
                number: 7,
            },
            &[0x20; 32],
        )
        .unwrap();
        assert_eq!(signed.as_slice(), fixture("NOISE_INVITE"));
        assert!(GroupState::create(&creator, "Room", &[peer, peer]).is_none());
        assert!(GroupState::create(&creator, "  ", &[]).is_none());
    }

    #[test]
    fn founder_rotation_admits_new_members_and_withholds_the_live_key_from_removals() {
        use crate::bitchat::PublicReceiver;
        let creator = PublicSender::from_secrets("Alice".into(), &[1; 32], &[0x42; 32]).unwrap();
        let bob = PublicSender::from_secrets("Bob".into(), &[2; 32], &[0x43; 32]).unwrap();
        let charlie = PublicSender::from_secrets("Charlie".into(), &[3; 32], &[0x44; 32]).unwrap();
        let owner = creator.group_identity().unwrap();
        let bob_identity = bob.group_identity().unwrap();
        let charlie_identity = charlie.group_identity().unwrap();
        let prior = GroupState::verify_invite(&fixture("NOISE_INVITE"), owner, owner).unwrap();

        let now = 1_700_000_000_000;
        let mut discovery = PublicReceiver::default();
        discovery
            .receive(&charlie.announce(now).unwrap(), now)
            .unwrap();
        let peer = discovery.peers().next().unwrap();
        assert!(prior
            .rotate_founder(&bob, GroupMembershipChange::Add(peer))
            .is_none());
        assert!(prior
            .rotate_founder(&creator, GroupMembershipChange::Remove(owner))
            .is_none());

        let add = prior
            .rotate_founder(&creator, GroupMembershipChange::Add(peer))
            .unwrap();
        assert!(add.removal_notice.is_none());
        let added = GroupState::verify_invite(&add.signed_state, owner, charlie_identity).unwrap();
        assert_eq!(added.epoch.number, prior.epoch.number + 1);
        assert_ne!(*added.key, *prior.key);
        assert!(matches!(
            prior.verify_update(&add.signed_state, owner, bob_identity),
            Some(GroupUpdate::Active(_))
        ));
        assert!(added
            .rotate_founder(&creator, GroupMembershipChange::Add(peer))
            .is_none());

        let remove = added
            .rotate_founder(&creator, GroupMembershipChange::Remove(bob_identity))
            .unwrap();
        let active =
            GroupState::verify_invite(&remove.signed_state, owner, charlie_identity).unwrap();
        assert_eq!(active.epoch.number, added.epoch.number + 1);
        assert_ne!(*active.key, *added.key);
        assert!(GroupState::verify_invite(&remove.signed_state, owner, bob_identity).is_none());
        let notice = remove.removal_notice.unwrap();
        let notice_state = GroupState::verify(&notice, owner).unwrap();
        assert_eq!(notice_state.epoch.number, active.epoch.number);
        assert_ne!(*notice_state.key, *active.key);
        assert!(matches!(
            added.verify_update(&notice, owner, bob_identity),
            Some(GroupUpdate::Removed(_))
        ));
        let outgoing = active
            .seal_text(&creator, "test", now, "After removal")
            .unwrap();
        assert!(notice_state.open_text(&outgoing).is_none());
        assert!(added.open_text(&outgoing).is_none());
        assert_eq!(active.open_text(&outgoing).unwrap().text, "After removal");
    }

    fn fixture(name: &str) -> Vec<u8> {
        // Independent Python Ed25519/SHA-256 fixture following the pinned Swift group-state encoding.
        let data: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/bitchat-group-states.json"
        ))
        .unwrap();
        let (pairs, tail) = data
            .get(name)
            .unwrap()
            .as_str()
            .unwrap()
            .as_bytes()
            .as_chunks::<2>();
        assert!(tail.is_empty());
        pairs
            .iter()
            .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect()
    }

    fn identity(noise_byte: u8, seed_byte: u8) -> GroupIdentity {
        let key = Ed25519KeyPair::from_seed_unchecked(&[seed_byte; 32]).unwrap();
        GroupIdentity::from_public_keys(
            &[noise_byte; 32],
            key.public_key().as_ref().try_into().unwrap(),
        )
    }

    fn owner() -> GroupIdentity {
        identity(0x13, 0x42)
    }
    fn guest() -> GroupIdentity {
        identity(0x14, 0x43)
    }
    fn admin() -> GroupIdentity {
        identity(0x15, 0x44)
    }

    fn invite() -> GroupState {
        GroupState::verify_invite(&fixture("INVITE"), owner(), guest()).unwrap()
    }

    #[test]
    fn creator_invite_keeps_only_authenticated_roster_and_routes() {
        let state = invite();
        assert_eq!(state.epoch().number, 7);
        assert_eq!(state.name(), "Night route");
        assert_eq!(state.members().len(), 2);
        let guest_member = state
            .members()
            .iter()
            .find(|member| member.identity() == guest())
            .unwrap();
        assert_eq!(guest_member.nickname, "Álex");
        assert_eq!(guest_member.nostr_routing_key, Some([0x51; 32]));
        assert!(!state.crew_mode());

        let sender = PublicSender::new("Noor".into(), [0x13; 32], &[0x42; 32]).unwrap();
        let wire = state.seal_text(&sender, "test", 1, "Hello").unwrap();
        assert_eq!(state.open_text(&wire).unwrap().text, "Hello");
        let stranger = PublicSender::new("Kai".into(), [0x15; 32], &[0x44; 32]).unwrap();
        assert!(state.seal_text(&stranger, "test", 1, "Hello").is_none());

        let bytes = fixture("INVITE");
        assert!(GroupState::verify_invite(&bytes, admin(), guest()).is_none());
        assert!(GroupState::verify_invite(&bytes, identity(0x13, 0x47), guest()).is_none());
        assert!(GroupState::verify_invite(&bytes, owner(), admin()).is_none());
        let mut damaged = bytes.clone();
        *damaged.last_mut().unwrap() ^= 1;
        assert!(GroupState::verify_invite(&damaged, owner(), guest()).is_none());
        let original = fields::<13>(&bytes).unwrap();
        let mut rewritten = Vec::new();
        for (tag, value) in original.into_iter().enumerate() {
            if let Some(value) = value {
                let mut value = value.to_vec();
                if tag == 8 {
                    *value.last_mut().unwrap() ^= 1;
                }
                super::super::put(&mut rewritten, tag as u8, &value).unwrap();
            }
        }
        assert!(GroupState::verify_invite(&rewritten, owner(), guest()).is_none());
        for cut in 0..bytes.len() {
            assert!(
                GroupState::verify_invite(bytes.get(..cut).unwrap(), owner(), guest()).is_none()
            );
        }
    }

    #[test]
    fn a_stored_admin_can_rotate_and_remove_a_member() {
        let old = invite();
        assert!(old
            .verify_update(&fixture("UNKNOWN_ADMIN"), identity(0x16, 0x45), guest())
            .is_none());
        assert!(old
            .verify_update(&fixture("MISSING_EPOCH"), owner(), guest())
            .is_none());
        let next = old
            .verify_update(&fixture("PROMOTION"), owner(), guest())
            .and_then(|update| match update {
                GroupUpdate::Active(state) => Some(state),
                GroupUpdate::Removed(_) => None,
            })
            .unwrap();
        assert_eq!(next.epoch().number, 8);
        assert!(next
            .verify_update(&fixture("CREATOR_CHANGED"), admin(), guest())
            .is_none());
        assert!(next
            .verify_update(&fixture("REMOVAL"), owner(), guest())
            .is_none());
        assert!(
            matches!(next.verify_update(&fixture("REMOVAL"), admin(), guest()),
            Some(GroupUpdate::Removed(epoch)) if epoch.number == 9)
        );
        assert!(next
            .verify_update(&fixture("INVITE"), owner(), guest())
            .is_none());
    }

    #[test]
    fn equal_epoch_updates_use_the_official_key_order() {
        let state = invite();
        assert!(state
            .verify_update(&fixture("INVITE"), owner(), guest())
            .is_none());
        assert!(state
            .verify_update(&fixture("CONCURRENT_LOSER"), owner(), guest())
            .is_none());
        assert!(
            matches!(state.verify_update(&fixture("CONCURRENT_WINNER"), owner(), guest()),
            Some(GroupUpdate::Active(next)) if next.epoch().number == 7)
        );
    }
}
