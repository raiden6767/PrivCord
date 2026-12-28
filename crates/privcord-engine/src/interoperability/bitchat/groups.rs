use super::{hex, AdapterError, PublicSender};
use privcord_crypto::{
    bitchat::group::{
        self, GroupIdentity, GroupMembershipChange, GroupState, GroupText, GroupUpdate,
    },
    kdf::{sha256, sha256_hex},
    rng::{random_array, OsEntropy},
};
use std::{collections::BTreeMap, sync::Arc};
use zeroize::Zeroizing;

const MAX_RECORDS: usize = 64;
const MAX_REMOVAL_NOTICES: usize = 32;
const MAX_SNAPSHOT: usize = 450 * 1024;
const MAX_REPLAY_IDS: usize = 4096;
const WINDOW_MS: u64 = 600_000;
const MAGIC: &[u8] = b"PCBG\x01";

/// Storage must atomically replace an authenticated, encrypted snapshot.
pub trait GroupStorage: Send + Sync {
    fn load(&self) -> Result<Option<Zeroizing<Vec<u8>>>, AdapterError>;
    fn save(&self, snapshot: &[u8]) -> Result<(), AdapterError>;
}

#[derive(Clone)]
struct RemovalNotice {
    recipient: GroupIdentity,
    signed: Zeroizing<Vec<u8>>,
}

pub(super) struct VerifiedGroup {
    pub(super) state: GroupState,
    signed: Zeroizing<Vec<u8>>,
    signer: GroupIdentity,
    removals: Vec<RemovalNotice>,
}

impl VerifiedGroup {
    pub(super) fn new(state: GroupState, signed: &[u8], signer: GroupIdentity) -> Self {
        Self {
            state,
            signed: Zeroizing::new(signed.to_vec()),
            signer,
            removals: Vec::new(),
        }
    }

    pub(super) fn token(&self) -> String {
        sha256_hex(&self.signed)
    }
}

enum SavedGroup {
    Active(Box<VerifiedGroup>),
    Removed {
        epoch: u32,
        creator: Option<GroupIdentity>,
    },
}

#[derive(Debug)]
pub struct GroupSummary {
    pub id: [u8; 16],
    pub name: String,
    pub member_count: usize,
}

#[derive(Debug)]
pub struct GroupMemberSummary {
    pub fingerprint: [u8; 32],
    pub nickname: String,
    pub is_founder: bool,
}

#[derive(Debug)]
pub struct GroupMembership {
    pub members: Vec<GroupMemberSummary>,
    pub addable_peers: Vec<String>,
}

pub struct GroupMessage {
    pub group_id: [u8; 16],
    pub id: String,
    pub nickname: String,
    pub text: String,
    pub timestamp_ms: u64,
}

impl std::fmt::Debug for GroupMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GroupMessage").finish_non_exhaustive()
    }
}

pub(super) struct Groups {
    owner: GroupIdentity,
    storage: Arc<dyn GroupStorage>,
    saved: BTreeMap<[u8; 16], SavedGroup>,
    replay: BTreeMap<[u8; 32], u64>,
    messages: Vec<GroupMessage>,
    dirty: bool,
    replay_dirty: bool,
}

impl Groups {
    pub(super) fn open(
        owner: GroupIdentity,
        storage: Arc<dyn GroupStorage>,
    ) -> Result<Self, AdapterError> {
        let mut groups = Self {
            owner,
            storage,
            saved: BTreeMap::new(),
            replay: BTreeMap::new(),
            messages: Vec::new(),
            dirty: false,
            replay_dirty: false,
        };
        if let Some(snapshot) = groups.storage.load()? {
            groups
                .restore(&snapshot)
                .ok_or(AdapterError::GroupStorage)?;
        }
        Ok(groups)
    }

    fn restore(&mut self, mut input: &[u8]) -> Option<()> {
        if input.len() > MAX_SNAPSHOT {
            return None;
        }
        input = input.strip_prefix(MAGIC)?;
        let (owner, rest) = input.split_first_chunk::<64>()?;
        if *owner != self.owner_bytes() {
            return None;
        }
        let (count, rest) = rest.split_first_chunk::<2>()?;
        let count = usize::from(u16::from_be_bytes(*count));
        if count > MAX_REPLAY_IDS {
            return None;
        }
        let (replay, rest) = rest.split_at_checked(count * 40)?;
        for entry in replay.as_chunks::<40>().0 {
            let (key, timestamp) = entry.split_first_chunk::<32>()?;
            let time = u64::from_be_bytes(timestamp.try_into().ok()?);
            if self.replay.insert(*key, time).is_some() {
                return None;
            }
        }
        input = rest;
        while !input.is_empty() {
            if self.saved.len() >= MAX_RECORDS {
                return None;
            }
            let (id, rest) = input.split_first_chunk::<16>()?;
            let (&kind, rest) = rest.split_first()?;
            let (length, rest) = rest.split_first_chunk::<2>()?;
            let (data, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes(*length)))?;
            let entry = match kind {
                0 => SavedGroup::Removed {
                    epoch: u32::from_be_bytes(data.try_into().ok()?),
                    creator: None,
                },
                3 => {
                    let (epoch, identity) = data.split_first_chunk::<4>()?;
                    let (fp, signing) = identity.split_first_chunk::<32>()?;
                    SavedGroup::Removed {
                        epoch: u32::from_be_bytes(*epoch),
                        creator: Some(GroupIdentity::from_fingerprint(
                            *fp,
                            signing.try_into().ok()?,
                        )),
                    }
                }
                1 | 2 => {
                    let (fingerprint, rest) = data.split_first_chunk::<32>()?;
                    let (signing_key, data) = rest.split_first_chunk::<32>()?;
                    let signer = GroupIdentity::from_fingerprint(*fingerprint, *signing_key);
                    let (signed, notices) = if kind == 2 {
                        let (size, data) = data.split_first_chunk::<2>()?;
                        data.split_at_checked(usize::from(u16::from_be_bytes(*size)))?
                    } else {
                        (data, &[][..])
                    };
                    let state = GroupState::verify_invite(signed, signer, self.owner)?;
                    if &state.epoch().id != id {
                        return None;
                    }
                    let mut group = VerifiedGroup::new(state, signed, signer);
                    if kind == 2 {
                        self.restore_notices(&mut group, notices)?;
                    }
                    SavedGroup::Active(Box::new(group))
                }
                _ => return None,
            };
            if self.saved.insert(*id, entry).is_some() {
                return None;
            }
            input = rest;
        }
        Some(())
    }

    fn restore_notices(&self, group: &mut VerifiedGroup, mut data: &[u8]) -> Option<()> {
        if !group.state.is_creator(self.owner) || group.signer != self.owner {
            return None;
        }
        while !data.is_empty() {
            if group.removals.len() >= MAX_REMOVAL_NOTICES {
                return None;
            }
            let (fp, rest) = data.split_first_chunk::<32>()?;
            let (key, rest) = rest.split_first_chunk::<32>()?;
            let (size, rest) = rest.split_first_chunk::<2>()?;
            let (signed, rest) = rest.split_at_checked(usize::from(u16::from_be_bytes(*size)))?;
            let recipient = GroupIdentity::from_fingerprint(*fp, *key);
            let notice = GroupState::verify_invite(signed, self.owner, self.owner)?;
            if notice.epoch().id != group.state.epoch().id
                || notice.epoch().number > group.state.epoch().number
                || notice.has_member(recipient)
                || group
                    .state
                    .members()
                    .iter()
                    .any(|member| member.identity().fingerprint() == *fp)
                || group
                    .removals
                    .iter()
                    .any(|previous| previous.recipient.fingerprint() == *fp)
            {
                return None;
            }
            group.removals.push(RemovalNotice {
                recipient,
                signed: Zeroizing::new(signed.to_vec()),
            });
            data = rest;
        }
        Some(())
    }

    fn owner_bytes(&self) -> [u8; 64] {
        let mut out = [0; 64];
        let (fingerprint, key) = out.split_at_mut(32);
        fingerprint.copy_from_slice(&self.owner.fingerprint());
        key.copy_from_slice(&self.owner.signing_key());
        out
    }

    pub(super) fn flush(&mut self) -> Result<(), AdapterError> {
        if !self.dirty && !self.replay_dirty {
            return Ok(());
        }
        let mut snapshot = Zeroizing::new(Vec::with_capacity(MAX_SNAPSHOT));
        snapshot.extend_from_slice(MAGIC);
        snapshot.extend_from_slice(&self.owner_bytes());
        let replay_count =
            u16::try_from(self.replay.len()).map_err(|_| AdapterError::GroupStorage)?;
        snapshot.extend_from_slice(&replay_count.to_be_bytes());
        for (key, timestamp) in &self.replay {
            snapshot.extend_from_slice(key);
            snapshot.extend_from_slice(&timestamp.to_be_bytes());
        }
        for (id, record) in &self.saved {
            snapshot.extend_from_slice(id);
            match record {
                SavedGroup::Active(group) => {
                    let has_notices = !group.removals.is_empty();
                    let extra = if has_notices {
                        2 + group
                            .removals
                            .iter()
                            .map(|notice| 66 + notice.signed.len())
                            .sum::<usize>()
                    } else {
                        0
                    };
                    let length = u16::try_from(64 + group.signed.len() + extra)
                        .map_err(|_| AdapterError::GroupStorage)?;
                    snapshot.push(if has_notices { 2 } else { 1 });
                    snapshot.extend_from_slice(&length.to_be_bytes());
                    snapshot.extend_from_slice(&group.signer.fingerprint());
                    snapshot.extend_from_slice(&group.signer.signing_key());
                    if has_notices {
                        let size = u16::try_from(group.signed.len())
                            .map_err(|_| AdapterError::GroupStorage)?;
                        snapshot.extend_from_slice(&size.to_be_bytes());
                    }
                    snapshot.extend_from_slice(&group.signed);
                    for notice in &group.removals {
                        snapshot.extend_from_slice(&notice.recipient.fingerprint());
                        snapshot.extend_from_slice(&notice.recipient.signing_key());
                        let size = u16::try_from(notice.signed.len())
                            .map_err(|_| AdapterError::GroupStorage)?;
                        snapshot.extend_from_slice(&size.to_be_bytes());
                        snapshot.extend_from_slice(&notice.signed);
                    }
                }
                SavedGroup::Removed { epoch, creator } => match creator {
                    Some(creator) => {
                        snapshot.push(3);
                        snapshot.extend_from_slice(&68u16.to_be_bytes());
                        snapshot.extend_from_slice(&epoch.to_be_bytes());
                        snapshot.extend_from_slice(&creator.fingerprint());
                        snapshot.extend_from_slice(&creator.signing_key());
                    }
                    None => {
                        snapshot.push(0);
                        snapshot.extend_from_slice(&4u16.to_be_bytes());
                        snapshot.extend_from_slice(&epoch.to_be_bytes());
                    }
                },
            }
        }
        if snapshot.len() > MAX_SNAPSHOT {
            return Err(AdapterError::GroupStorage);
        }
        self.storage.save(&snapshot)?;
        self.dirty = false;
        self.replay_dirty = false;
        Ok(())
    }

    pub(super) fn is_active(&self, id: [u8; 16]) -> bool {
        matches!(self.saved.get(&id), Some(SavedGroup::Active(_)))
    }

    pub(super) fn permits_invite(&self, state: &GroupState, signer: GroupIdentity) -> bool {
        let epoch = state.epoch();
        match self.saved.get(&epoch.id) {
            None => self.saved.len() < MAX_RECORDS,
            Some(SavedGroup::Removed {
                epoch: previous,
                creator: Some(creator),
            }) => signer == *creator && state.is_creator(*creator) && epoch.number > *previous,
            _ => false,
        }
    }

    pub(super) fn summaries(&self) -> Vec<GroupSummary> {
        self.saved
            .iter()
            .filter_map(|(id, record)| {
                let SavedGroup::Active(group) = record else {
                    return None;
                };
                Some(GroupSummary {
                    id: *id,
                    name: group.state.name().into(),
                    member_count: group.state.members().len(),
                })
            })
            .collect()
    }

    pub(super) fn accept(&mut self, group: &VerifiedGroup) -> Result<(), AdapterError> {
        self.flush()?;
        let id = group.state.epoch().id;
        if !self.permits_invite(&group.state, group.signer) {
            return Err(AdapterError::Unsupported);
        }
        let state = GroupState::verify_invite(&group.signed, group.signer, self.owner)
            .ok_or(AdapterError::Unavailable)?;
        let previous = self.saved.insert(
            id,
            SavedGroup::Active(Box::new(VerifiedGroup::new(
                state,
                &group.signed,
                group.signer,
            ))),
        );
        self.dirty = true;
        if let Err(error) = self.flush() {
            if let Some(previous) = previous {
                self.saved.insert(id, previous);
            } else {
                self.saved.remove(&id);
            }
            self.dirty = false;
            return Err(error);
        }
        Ok(())
    }

    pub(super) fn invitation(&self, id: [u8; 16], peer: GroupIdentity) -> Option<&[u8]> {
        let SavedGroup::Active(group) = self.saved.get(&id)? else {
            return None;
        };
        (!self.dirty
            && group.state.is_creator(self.owner)
            && group.signer == self.owner
            && peer != self.owner
            && group.state.has_member(peer))
        .then_some(group.signed.as_slice())
    }

    pub(super) fn membership(
        &self,
        id: [u8; 16],
        nearby: impl Iterator<Item = (String, GroupIdentity)>,
    ) -> Option<GroupMembership> {
        let SavedGroup::Active(group) = self.saved.get(&id)? else {
            return None;
        };
        if !group.state.can_rotate_as(self.owner) {
            return None;
        }
        let members = group
            .state
            .members()
            .iter()
            .map(|member| GroupMemberSummary {
                fingerprint: member.identity().fingerprint(),
                nickname: member.nickname.clone(),
                is_founder: member.identity() == self.owner,
            })
            .collect();
        let addable_peers = nearby
            .filter_map(|(address, identity)| {
                (!group
                    .state
                    .members()
                    .iter()
                    .any(|member| member.identity().fingerprint() == identity.fingerprint())
                    && !group.removals.iter().any(|notice| {
                        notice.recipient.fingerprint() == identity.fingerprint()
                            && notice.recipient != identity
                    }))
                .then_some(address)
            })
            .collect();
        Some(GroupMembership {
            members,
            addable_peers,
        })
    }

    pub(super) fn member_by_fingerprint(
        &self,
        id: [u8; 16],
        fingerprint: [u8; 32],
    ) -> Option<GroupIdentity> {
        let SavedGroup::Active(group) = self.saved.get(&id)? else {
            return None;
        };
        group
            .state
            .members()
            .iter()
            .map(|member| member.identity())
            .find(|member| member.fingerprint() == fingerprint)
    }

    pub(super) fn change_membership(
        &mut self,
        id: [u8; 16],
        creator: &PublicSender,
        change: GroupMembershipChange<'_>,
    ) -> Result<(), AdapterError> {
        self.flush()?;
        let Some(SavedGroup::Active(prior)) = self.saved.get(&id) else {
            return Err(AdapterError::Unsupported);
        };
        let removal_target = match &change {
            GroupMembershipChange::Add(peer) => {
                if prior.removals.iter().any(|notice| {
                    notice.recipient.fingerprint() == peer.group_identity().fingerprint()
                        && notice.recipient != peer.group_identity()
                }) {
                    return Err(AdapterError::Unsupported);
                }
                None
            }
            GroupMembershipChange::Remove(identity) => {
                if prior.removals.len() >= MAX_REMOVAL_NOTICES {
                    return Err(AdapterError::Unsupported);
                }
                Some(*identity)
            }
        };
        let rotation = prior
            .state
            .rotate_founder(creator, change)
            .ok_or(AdapterError::Unsupported)?;
        let Some(GroupUpdate::Active(state)) =
            prior
                .state
                .verify_update(&rotation.signed_state, self.owner, self.owner)
        else {
            return Err(AdapterError::Unavailable);
        };
        let mut updated = VerifiedGroup::new(state, &rotation.signed_state, self.owner);
        updated.removals.clone_from(&prior.removals);
        updated
            .removals
            .retain(|notice| !updated.state.has_member(notice.recipient));
        if let (Some(recipient), Some(signed)) = (removal_target, rotation.removal_notice) {
            updated.removals.push(RemovalNotice { recipient, signed });
        }
        let previous = self
            .saved
            .insert(id, SavedGroup::Active(Box::new(updated)))
            .ok_or(AdapterError::Unavailable)?;
        self.dirty = true;
        if let Err(error) = self.flush() {
            self.saved.insert(id, previous);
            self.dirty = false;
            return Err(error);
        }
        Ok(())
    }

    /// Redeliver the current signed roster to its members and a separate removal
    /// notice to each removed identity. Each lookup is tied to the live Noise peer.
    pub(super) fn rotation_deliveries(
        &self,
        peer: GroupIdentity,
    ) -> impl Iterator<Item = ([u8; 16], u32, bool, &[u8])> {
        self.saved.iter().filter_map(move |(id, record)| {
            let SavedGroup::Active(group) = record else {
                return None;
            };
            let epoch = group.state.epoch().number;
            if self.dirty
                || epoch <= 1
                || !group.state.is_creator(self.owner)
                || group.signer != self.owner
                || peer == self.owner
            {
                return None;
            }
            if group.state.has_member(peer) {
                return Some((*id, epoch, true, group.signed.as_slice()));
            }
            group
                .removals
                .iter()
                .find(|notice| notice.recipient == peer)
                .map(|notice| (*id, epoch, false, notice.signed.as_slice()))
        })
    }

    pub(super) fn apply_update(&mut self, signer: GroupIdentity, signed: &[u8]) -> Option<()> {
        let id = GroupState::state_group_id(signed)?;
        let previous = match self.saved.get(&id)? {
            SavedGroup::Active(previous) => previous,
            SavedGroup::Removed {
                epoch,
                creator: Some(creator),
            } if signer == *creator => {
                let notice = GroupState::verify_creator_removal(signed, *creator, self.owner)?;
                if notice.number <= *epoch {
                    return None;
                }
                self.saved.insert(
                    id,
                    SavedGroup::Removed {
                        epoch: notice.number,
                        creator: Some(signer),
                    },
                );
                self.dirty = true;
                return Some(());
            }
            SavedGroup::Removed { .. } => return None,
        };
        let record = match previous.state.verify_update(signed, signer, self.owner)? {
            GroupUpdate::Active(next) => {
                SavedGroup::Active(Box::new(VerifiedGroup::new(next, signed, signer)))
            }
            GroupUpdate::Removed(epoch) => {
                self.messages.retain(|message| message.group_id != id);
                SavedGroup::Removed {
                    epoch: epoch.number,
                    creator: Some(previous.state.creator()),
                }
            }
        };
        self.saved.insert(id, record);
        self.dirty = true;
        Some(())
    }

    pub(super) fn send(
        &self,
        group_id: [u8; 16],
        sender: &PublicSender,
        text: &str,
        now: u64,
    ) -> Option<(String, Vec<u8>)> {
        let SavedGroup::Active(group) = self.saved.get(&group_id)? else {
            return None;
        };
        if self.dirty {
            return None;
        }
        let id = hex(&random_array::<16>(&mut OsEntropy).ok()?);
        let envelope = group.state.seal_text(sender, &id, now, text)?;
        Some((id, group::encode_packet(sender, now, &envelope)?))
    }

    pub(super) fn receive(&mut self, wire: &[u8], now: u64) -> Option<()> {
        if self.dirty || self.messages.len() >= 64 {
            return None;
        }
        let envelope = group::decode_packet(wire, now)?;
        let id = group::envelope_group_id(&envelope)?;
        let SavedGroup::Active(group) = self.saved.get(&id)? else {
            return None;
        };
        let GroupText {
            id: message_id,
            sender_signing_key,
            nickname,
            timestamp_ms,
            text,
        } = group.state.open_text(&envelope)?;
        if sender_signing_key == self.owner.signing_key() || timestamp_ms.abs_diff(now) > WINDOW_MS
        {
            return None;
        }
        self.replay
            .retain(|_, time| now <= time.saturating_add(WINDOW_MS));
        let message_key =
            sha256(&[id.as_slice(), &sender_signing_key, message_id.as_bytes()].concat());
        if self.replay.len() >= MAX_REPLAY_IDS || self.replay.contains_key(&message_key) {
            return None;
        }
        self.replay.insert(message_key, timestamp_ms);
        self.replay_dirty = true;
        self.messages.push(GroupMessage {
            group_id: id,
            id: hex(&message_key),
            nickname,
            text,
            timestamp_ms,
        });
        Some(())
    }

    pub(super) fn drain(&mut self) -> Vec<GroupMessage> {
        if self.dirty || self.replay_dirty {
            return Vec::new();
        }
        std::mem::take(&mut self.messages)
    }

    pub(super) fn needs_save(&self) -> bool {
        self.dirty || self.replay_dirty
    }

    pub(super) fn clear_messages(&mut self) {
        self.messages.clear();
    }
}
