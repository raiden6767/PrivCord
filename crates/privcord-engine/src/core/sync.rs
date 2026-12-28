//! Keeping the devices of one account in step (docs/design/syncengine.md §5, step 4).
//!
//! * **Recording.** Every change this install stores that matters to the person (a message sent or received, a delete,
//!   a reaction, a contact, who is muted) becomes an entry in this device's sync log, automatically: the storage port is
//!   wrapped by [`Recorder`], so no code path can store a change and forget to sync it.
//! * **The self-mailbox.** Entries go to the account's self-mailbox on the relays (`privcord_crypto::selfbox`): a
//!   weekly label and key only the account's devices can compute. Relays keep them for 7 days, so a device that comes
//!   online later still finds them.
//! * **Catching up.** On start and every few minutes, a device posts a short *hello* with how far it has each device's
//!   log; any other device that has more answers with exactly the missing entries. That also covers anything older
//!   than the relays keep.
//! * **Applying.** Entries from another device go through the sync log's merge rules, then into storage the way a
//!   restored backup does (nothing that exists is replaced), with the recorder quiet so they are not recorded again.
//!
//! Which devices count: this install's own device list, and the lists of other installs of the same account that
//! verify against the account's keys (an install restored from the recovery phrase). Linking a device by QR code adds
//! to the same list once its screens are in.
//!
//! Before an outbox message or file offer leaves over a live link, its pending changes are committed to the local sync
//! log. The next sync tick publishes those entries to the self-mailbox before the relay store-and-forward pass. Relay
//! acceptance is asynchronous and is not a prerequisite for direct delivery.

use super::{Core, StorageOp, StoredContactState};
use crate::{api::EngineEvent, error::ErrorCode};
use privcord_crypto::{
    card::ContactCard,
    devices::DeviceList,
    identity::Identity,
    selfbox::{device_inbox, open_from_device, seal_to_device, signed_by, SelfBox, SyncKey},
    synclog::{kind, Entry, Replica, Snapshot, Summary, Writer},
};
use privcord_domain::{
    blob::SealedBlob, message::DeliveryState, signaling::PutKind, ConversationId, MessageId, UserId,
};
use privcord_import::{backup::read_bundle, import, FileSource, Source};
use privcord_ports::{
    OutboxEntry, Storage, StorageError, StoredContact, StoredFile, StoredMessage, StoredReaction,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

const KV_WRITER: &str = "sync.writer";
pub(super) const KV_INDEX: &str = "sync.index";
const KV_PENDING: &str = "sync.pending.v1";
const KV_LISTS: &str = "sync.lists";
const KV_PUSHED: &str = "sync.pushed";
/// The account's sync key (not the account key): `{ "v": version, "key": base64 }`.
const KV_SYNC_KEY: &str = "sync.key";
/// A device without the sync key asks the others for it this often.
const ASK_KEY_EVERY_MS: i64 = 10 * 60 * 1000;
/// Set on an install that restored an existing account from its recovery phrase.
const KV_JOINED: &str = "sync.joined";
/// The first sync key (version 0), kept after it is replaced: see `SyncState::first_key`.
const KV_FIRST_KEY: &str = "sync.key0";

/// What the account signs for a sync key after the first: its version and a hash of it.
pub(super) fn key_body(key: &SyncKey) -> Value {
    json!({
        "t": "sync-key",
        "v": key.version,
        "hash": privcord_crypto::kdf::sha256_hex(&key.to_bytes()),
    })
}
/// Contacts and groups are not merge-rule kinds of the log; the engine applies them (unknown kinds pass through).
const KIND_CONTACT: &str = "contact";
/// One group's signed events (membership, name): merged event by event, each one checked again.
const KIND_GROUP: &str = "group";
/// Set once this install has put the history it had before sync into its log.
const KV_BACKFILLED: &str = "sync.backfilled";
/// Set while a long history is being put into the log in slices (see `backfill`); informational only.
const KV_BACKFILL_PARTIAL: &str = "sync.backfill.partial";
const KV_SAVED_PROJECTED: &str = "sync.projected.saved.v1";
/// Existing installs may have marked history backfilled before contacts were included.
const KV_CONTACTS_BACKFILLED: &str = "sync.backfilled.contacts.v1";
const MAX_PENDING_OPS: usize = 100_000;
/// Synced messages whose friend or group had not reached this device yet, to be put in chat history when it does.
const KV_UNPLACED: &str = "sync.unplaced.v1";
// ponytail: past this many, newer stragglers are not retried; a pruned set by age if that ever matters.
const MAX_UNPLACED: usize = 5_000;
const SETTING_MUTED: &str = "muted";
const HELLO_EVERY_MS: i64 = 10 * 60 * 1000;
const MANUAL_CHECK_MS: i64 = 30_000;
// The receiver can have a different wall clock. Only the current challenge
// can confirm a request. Keep the local send and retry deadlines unchanged.
const CHECK_CLOCK_TOLERANCE_MS: u64 = 5 * 60_000;
/// The transport can accept a put before a relay stores it. Advertise the new head separately.
const HELLO_AFTER_PUT_MS: i64 = 3 * 1000;
/// Retry known gaps without waiting for the periodic hello.
const HELLO_WITH_GAPS_MS: i64 = 25 * 1000;
const MAX_QUICK_HELLOS: u8 = 4;
/// Limit catch-up responses to each device independently.
const ANSWER_GAP_MS: i64 = 20 * 1000;
const RELAY_TTL_SEC: u32 = 7 * 24 * 3600;
/// Plaintext per blob, below what relays accept.
const BATCH_BYTES: usize = 24 * 1024;
/// Leave room for the entry's signature and other fields.
const GROUP_BATCH_BYTES: usize = 20 * 1024;
/// Entries one answer carries at most; the rest follow on the next hello.
const ANSWER_MAX: usize = 400;
/// Leave room for padding, JSON and base64 expansion across both encryption layers of a direct link.
const LINK_BATCH_BYTES: usize = 48 * 1024;
/// Over Bluetooth a frame grows about 16/9 through the two encryption layers (padding to 4 KiB, base64 twice) and the
/// result must stay under the BLE message limit (64 KiB), or the platform closes the link.
const BLE_BATCH_BYTES: usize = 24 * 1024;
/// One entry bigger than this cannot cross Bluetooth at all (pads past 32 KiB): it is left for the relay.
const BLE_ENTRY_MAX: usize = 30 * 1024;

// StorageOp's internally tagged representation cannot serialize primitive newtype variants such as
// Tombstone(MessageId). The pending journal uses an adjacent tag so every operation is representable.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "op", content = "data", rename_all = "snake_case")]
enum PendingOp {
    PutContact(StoredContact),
    DeleteContact(UserId),
    InsertMessage(StoredMessage),
    SetDelivery {
        id: MessageId,
        state: DeliveryState,
        read_at: Option<i64>,
    },
    DeleteMessage(MessageId),
    PutOutbox(OutboxEntry),
    RemoveOutbox {
        message_id: MessageId,
        recipient: UserId,
    },
    SetKv {
        key: String,
        value: Vec<u8>,
    },
    PutFile(StoredFile),
    SetReaction {
        message_id: MessageId,
        uid: UserId,
        emoji: Option<String>,
    },
    Tombstone(MessageId),
    Erase(privcord_ports::EraseScope),
    RenameUser {
        from: UserId,
        to: UserId,
    },
    MoveConversation {
        from: ConversationId,
        to: ConversationId,
    },
}

impl From<&StorageOp> for PendingOp {
    fn from(op: &StorageOp) -> Self {
        match op {
            StorageOp::PutContact(v) => Self::PutContact(v.clone()),
            StorageOp::DeleteContact(v) => Self::DeleteContact(v.clone()),
            StorageOp::InsertMessage(v) => Self::InsertMessage(v.clone()),
            StorageOp::SetDelivery { id, state, read_at } => Self::SetDelivery {
                id: id.clone(),
                state: *state,
                read_at: *read_at,
            },
            StorageOp::DeleteMessage(v) => Self::DeleteMessage(v.clone()),
            StorageOp::PutOutbox(v) => Self::PutOutbox(v.clone()),
            StorageOp::RemoveOutbox {
                message_id,
                recipient,
            } => Self::RemoveOutbox {
                message_id: message_id.clone(),
                recipient: recipient.clone(),
            },
            StorageOp::SetKv { key, value } => Self::SetKv {
                key: key.clone(),
                value: value.clone(),
            },
            StorageOp::PutFile(v) => Self::PutFile(v.clone()),
            // Never queued (see `Recorder::apply`): a received file reaches the other devices through the message.
            StorageOp::CommitPart { .. } => Self::SetKv {
                key: "file.commit.unrecorded".into(),
                value: Vec::new(),
            },
            StorageOp::SetReaction {
                message_id,
                uid,
                emoji,
            } => Self::SetReaction {
                message_id: message_id.clone(),
                uid: uid.clone(),
                emoji: emoji.clone(),
            },
            StorageOp::Tombstone(v) => Self::Tombstone(v.clone()),
            StorageOp::Erase(v) => Self::Erase(v.clone()),
            StorageOp::RenameUser { from, to } => Self::RenameUser {
                from: from.clone(),
                to: to.clone(),
            },
            StorageOp::MoveConversation { from, to } => Self::MoveConversation {
                from: from.clone(),
                to: to.clone(),
            },
        }
    }
}

impl From<PendingOp> for StorageOp {
    fn from(op: PendingOp) -> Self {
        match op {
            PendingOp::PutContact(v) => Self::PutContact(v),
            PendingOp::DeleteContact(v) => Self::DeleteContact(v),
            PendingOp::InsertMessage(v) => Self::InsertMessage(v),
            PendingOp::SetDelivery { id, state, read_at } => {
                Self::SetDelivery { id, state, read_at }
            }
            PendingOp::DeleteMessage(v) => Self::DeleteMessage(v),
            PendingOp::PutOutbox(v) => Self::PutOutbox(v),
            PendingOp::RemoveOutbox {
                message_id,
                recipient,
            } => Self::RemoveOutbox {
                message_id,
                recipient,
            },
            PendingOp::SetKv { key, value } => Self::SetKv { key, value },
            PendingOp::PutFile(v) => Self::PutFile(v),
            PendingOp::SetReaction {
                message_id,
                uid,
                emoji,
            } => Self::SetReaction {
                message_id,
                uid,
                emoji,
            },
            PendingOp::Tombstone(v) => Self::Tombstone(v),
            PendingOp::Erase(v) => Self::Erase(v),
            PendingOp::RenameUser { from, to } => Self::RenameUser { from, to },
            PendingOp::MoveConversation { from, to } => Self::MoveConversation { from, to },
        }
    }
}

fn encode_pending(ops: &[StorageOp]) -> Result<Vec<u8>, StorageError> {
    let pending: Vec<PendingOp> = ops.iter().map(PendingOp::from).collect();
    serde_json::to_vec(&pending).map_err(|_| StorageError::Rejected)
}

fn decode_pending(bytes: &[u8]) -> Result<Vec<StorageOp>, StorageError> {
    serde_json::from_slice::<Vec<PendingOp>>(bytes)
        .map(|ops| ops.into_iter().map(StorageOp::from).collect())
        // Read queue values written by earlier versions, which used StorageOp's legacy format.
        .or_else(|_| serde_json::from_slice::<Vec<StorageOp>>(bytes))
        .map_err(|_| StorageError::Corrupt)
}

pub(super) fn entry_key(device: &str, series: u32, seq: u64) -> String {
    format!("sync.e.{device}.{series}.{seq}")
}

/* ------------------------------------------------------------------ recorder */

/// The storage port, wrapped: changes worth syncing are queued for the sync log as they are stored.
pub(crate) struct Recorder {
    inner: Arc<dyn Storage>,
    queue: Mutex<()>,
    quiet: AtomicBool,
    /// A write failed since the engine last asked (see `take_trouble`).
    trouble: AtomicBool,
}

impl Recorder {
    /// Did a write fail since the last call? (Clears the mark.)
    pub(crate) fn take_trouble(&self) -> bool {
        self.trouble.swap(false, Ordering::SeqCst)
    }

    pub(crate) fn new(inner: Arc<dyn Storage>) -> Self {
        Self {
            inner,
            queue: Mutex::new(()),
            quiet: AtomicBool::new(false),
            trouble: AtomicBool::new(false),
        }
    }

    fn read_pending(&self) -> Result<Vec<StorageOp>, StorageError> {
        match self.inner.kv(KV_PENDING)? {
            Some(bytes) => decode_pending(&bytes),
            None => Ok(Vec::new()),
        }
    }

    fn pending(&self) -> Result<Vec<StorageOp>, StorageError> {
        let _guard = self.queue.lock().map_err(|_| StorageError::Unavailable)?;
        self.read_pending()
    }

    fn quiet(&self, on: bool) {
        self.quiet.store(on, Ordering::SeqCst);
    }

    /// Queues changes as if they had just been stored (the history that predates sync).
    fn push_and_mark(
        &self,
        ops: Vec<StorageOp>,
        marker: &str,
        marker_value: Vec<u8>,
    ) -> Result<(), StorageError> {
        let _guard = self.queue.lock().map_err(|_| StorageError::Unavailable)?;
        let mut pending = self.read_pending()?;
        pending.extend(ops);
        if pending.len() > MAX_PENDING_OPS {
            return Err(StorageError::Rejected);
        }
        let value = encode_pending(&pending)?;
        self.inner.apply(&[
            StorageOp::SetKv {
                key: KV_PENDING.into(),
                value,
            },
            StorageOp::SetKv {
                key: marker.into(),
                value: marker_value,
            },
        ])?;
        Ok(())
    }

    /// Write log entries and consume the represented operations in the same storage transaction.
    fn commit(&self, batch: &[StorageOp], consumed: &[StorageOp]) -> Result<(), StorageError> {
        let _guard = self.queue.lock().map_err(|_| StorageError::Unavailable)?;
        let pending = self.read_pending()?;
        let remaining = pending
            .strip_prefix(consumed)
            .ok_or(StorageError::Rejected)?
            .to_vec();
        let value = encode_pending(&remaining)?;
        let mut atomic = batch.to_vec();
        atomic.push(StorageOp::SetKv {
            key: KV_PENDING.into(),
            value,
        });
        self.inner.apply(&atomic)?;
        Ok(())
    }
}

impl Recorder {
    fn apply_recorded(&self, batch: &[StorageOp]) -> Result<(), StorageError> {
        if self.quiet.load(Ordering::SeqCst) {
            return self.inner.apply(batch);
        }
        let worth: Vec<StorageOp> = batch
            .iter()
            .filter(|op| match op {
                StorageOp::InsertMessage(_) => true,
                StorageOp::Tombstone(_)
                | StorageOp::DeleteMessage(_)
                | StorageOp::SetReaction { .. }
                | StorageOp::PutContact(_)
                | StorageOp::DeleteContact(_) => true,
                StorageOp::SetKv { key, .. } => {
                    key == super::social::KV_MUTED
                        || key == super::KV_GROUPS
                        || key.starts_with(super::prefs::PREFIX)
                }
                // A message read here, or one of ours delivered or read there (the engine decides below which).
                StorageOp::SetDelivery {
                    read_at: Some(_), ..
                }
                | StorageOp::SetDelivery {
                    state: DeliveryState::Delivered | DeliveryState::Read,
                    ..
                } => true,
                _ => false,
            })
            .cloned()
            .collect();
        use privcord_ports::EraseScope;
        let erasures: Vec<_> = batch
            .iter()
            .filter_map(|op| {
                if let StorageOp::Erase(scope) = op {
                    Some(scope)
                } else {
                    None
                }
            })
            .collect();
        if worth.is_empty() && erasures.is_empty() {
            return self.inner.apply(batch);
        }
        let _guard = self.queue.lock().map_err(|_| StorageError::Unavailable)?;
        if erasures
            .iter()
            .any(|scope| matches!(scope, EraseScope::All))
        {
            return self.inner.apply(batch);
        }
        let mut pending = self.read_pending()?;
        if !erasures.is_empty() {
            let all_messages = erasures
                .iter()
                .any(|scope| matches!(scope, EraseScope::Messages));
            let contacts = erasures
                .iter()
                .any(|scope| matches!(scope, EraseScope::Contacts));
            let conversations: BTreeSet<_> = erasures
                .iter()
                .filter_map(|scope| {
                    if let EraseScope::Conversation(chat) = scope {
                        Some(chat)
                    } else {
                        None
                    }
                })
                .collect();
            let local_ids: BTreeSet<_> = if all_messages || conversations.is_empty() {
                BTreeSet::new()
            } else {
                self.inner
                    .message_metadata()?
                    .into_iter()
                    .filter(|row| conversations.contains(&row.conversation))
                    .map(|row| row.id)
                    .collect()
            };
            pending.retain(|op| match op {
                StorageOp::InsertMessage(row) => {
                    !all_messages
                        && !conversations.contains(&row.conversation)
                        && !local_ids.contains(&row.message.message_id)
                }
                StorageOp::Tombstone(id)
                | StorageOp::DeleteMessage(id)
                | StorageOp::SetDelivery { id, .. }
                | StorageOp::SetReaction { message_id: id, .. } => {
                    !all_messages && !local_ids.contains(id)
                }
                StorageOp::PutContact(_) => !contacts,
                StorageOp::DeleteContact(_) => !contacts,
                _ => true,
            });
        }
        pending.extend(worth);
        if pending.len() > MAX_PENDING_OPS {
            return Err(StorageError::Rejected);
        }
        let value = encode_pending(&pending)?;
        let mut atomic = batch.to_vec();
        atomic.push(StorageOp::SetKv {
            key: KV_PENDING.into(),
            value,
        });
        self.inner.apply(&atomic)
    }
}

impl Storage for Recorder {
    fn apply(&self, batch: &[StorageOp]) -> Result<(), StorageError> {
        let done = self.apply_recorded(batch);
        // A write that failed because the store cannot be used (a full disk, a locked or damaged file) is remembered, so the
        // engine can tell the person once: most of these writes are fire-and-forget and would otherwise fail silently.
        if matches!(done, Err(StorageError::Unavailable | StorageError::Corrupt)) {
            self.trouble.store(true, Ordering::SeqCst);
        }
        done
    }
    fn contacts(&self) -> Result<Vec<StoredContact>, StorageError> {
        self.inner.contacts()
    }
    fn messages(&self) -> Result<Vec<StoredMessage>, StorageError> {
        self.inner.messages()
    }
    fn message_metadata(&self) -> Result<Vec<privcord_ports::StoredMessageMeta>, StorageError> {
        self.inner.message_metadata()
    }
    fn messages_by_id(
        &self,
        ids: &BTreeSet<MessageId>,
    ) -> Result<Vec<privcord_ports::StoredMessage>, StorageError> {
        self.inner.messages_by_id(ids)
    }
    fn outbox(&self) -> Result<Vec<OutboxEntry>, StorageError> {
        self.inner.outbox()
    }
    fn kv(&self, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.kv(key)
    }
    fn file(&self, id: &MessageId) -> Result<Option<StoredFile>, StorageError> {
        self.inner.file(id)
    }
    fn file_info(&self, id: &MessageId) -> Result<Option<privcord_ports::FileInfo>, StorageError> {
        self.inner.file_info(id)
    }
    fn file_read(
        &self,
        id: &MessageId,
        offset: u64,
        len: usize,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.file_read(id, offset, len)
    }
    fn free_bytes(&self) -> Option<u64> {
        self.inner.free_bytes()
    }
    fn part_write(
        &self,
        id: &MessageId,
        size: u64,
        offset: u64,
        data: &[u8],
    ) -> Result<(), StorageError> {
        self.inner.part_write(id, size, offset, data)
    }
    fn part_read(
        &self,
        id: &MessageId,
        offset: u64,
        len: usize,
    ) -> Result<Option<Vec<u8>>, StorageError> {
        self.inner.part_read(id, offset, len)
    }
    fn part_drop(&self, id: &MessageId) -> Result<(), StorageError> {
        self.inner.part_drop(id)
    }
    fn part_sweep(&self, keep: &[MessageId]) -> Result<(), StorageError> {
        self.inner.part_sweep(keep)
    }
    fn reactions(&self) -> Result<Vec<StoredReaction>, StorageError> {
        self.inner.reactions()
    }
    fn deleted(&self) -> Result<Vec<MessageId>, StorageError> {
        self.inner.deleted()
    }
}

/* ------------------------------------------------------------------ state */

pub(super) struct SyncState {
    device: Identity,
    writer: Writer,
    pending_items: Vec<(&'static str, Value)>,
    pub(super) projection_pending: bool,
    pub(super) snapshot_pending: bool,
    replica: Replica,
    /// Other devices of this account seen so far.
    others: BTreeSet<String>,
    /// Device lists of other installs, as received (kept to vouch for them again after a restart).
    lists: Vec<String>,
    subscribed: Vec<String>,
    resubscribe: bool,
    last_hello: i64,
    hello_due_at: Option<i64>,
    quick_hellos: u8,
    last_answer: BTreeMap<String, i64>,
    pending_answers: BTreeMap<String, Summary>,
    /// Authenticated cursors that the other devices have actually reported applying.
    remote_summaries: BTreeMap<String, Summary>,
    /// Last media backlog reported by each authenticated account device.
    remote_media: BTreeMap<String, super::media::MediaSyncReport>,
    media_report_order: BTreeMap<String, i64>,
    report_times: BTreeMap<String, i64>,
    /// The newest `sent_at` seen per device (that device's clock), to drop a replayed older hello.
    report_order: BTreeMap<String, i64>,
    manual_check_at: Option<i64>,
    check_retry_at: Option<i64>,
    check_id: String,
    replies: BTreeMap<String, String>,
    pub(super) confirmed_checks: BTreeMap<String, String>,
    /// Devices whose hellos carried the check fields (an older build's do not, so it can never answer a check).
    capable: BTreeSet<String>,
    /// The last check request each device asked of us, so a relay replay does not make us answer it again.
    answered_checks: BTreeMap<String, (String, i64)>,
    /// Our own entries up to this number have been posted.
    pushed: u64,
    background_batch_at: Option<i64>,
    /// The ids of each group's events already put in the log: a change puts only the events not among them, not the
    /// whole history again (which made the log grow with the square of a group's history).
    group_sent: BTreeMap<String, BTreeSet<String>>,
    /// The account's sync key; `None` on a linked device until another device of the account hands it over.
    key: Option<SyncKey>,
    /// The account's signature over the key (every key after the first, which comes from the account key itself).
    key_sig: Option<String>,
    /// The key before the last replacement (a device still on it is found on the local network, and given the new one).
    prev_key: Option<SyncKey>,
    /// The first key (derived from the account key): an install set up from the recovery phrase starts on it, so every
    /// device keeps listening there for device lists only, and hands the current key to a device it did not know.
    first_key: Option<SyncKey>,
    /// This device's inbox (where the sync key is handed over) is being listened on.
    inbox: Option<String>,
    last_ask: i64,
    /// The summary last told to each of our devices over a direct link (said again only when it changes).
    link_told: BTreeMap<String, String>,
    /// When this install last made a snapshot (a deletion asks for one, at most every few hours).
    pub(super) last_snapshot: i64,
    /// When making a snapshot last failed (too big to seal, say): the next try waits `SNAPSHOT_RETRY_MS`.
    pub(super) snapshot_failed_at: Option<i64>,
}

struct NoFiles;
impl FileSource for NoFiles {
    fn file(&self, _message_id: &str) -> Option<Vec<u8>> {
        None
    }
}

/// On a message entry: written by a device without the account key.
const FIELD_HELP: &str = "byDevice";

impl Core {
    /// Messages a device of ours without the account key wrote to a friend whose app predates device lists: that friend checks only the
    /// account key, so the install holding it sends them (they stay waiting in its outbox until the friend's receipt,
    /// which then reaches the other devices as a tick).
    fn deliver_for_devices(
        &self,
        own: &[privcord_ports::StoredMessage],
        by_device: &std::collections::BTreeMap<String, Option<i64>>,
    ) -> Vec<StorageOp> {
        if self.identity.is_none() {
            return Vec::new();
        }
        let now = self.now();
        own.iter()
            .filter(|m| by_device.contains_key(m.message.message_id.as_str()))
            .filter(|m| {
                matches!(
                    m.message.delivery_state,
                    DeliveryState::Queued | DeliveryState::Sent
                )
            })
            .filter_map(|m| match &m.conversation {
                ConversationId::Direct(p)
                    if self.uid.as_ref() != Some(p)
                        && !self.understands_devices(p)
                        && !self
                            .outbox
                            .iter()
                            .any(|o| o.message_id == m.message.message_id) =>
                {
                    Some(StorageOp::PutOutbox(privcord_ports::OutboxEntry {
                        message_id: m.message.message_id.clone(),
                        recipient: p.clone(),
                        attempts: 0,
                        next_try_ms: now,
                        can_cancel_group_send: false,
                        expires_at_ms: by_device
                            .get(m.message.message_id.as_str())
                            .copied()
                            .flatten(),
                    }))
                }
                _ => None,
            })
            .collect()
    }
}

impl SyncState {
    /// This device's own keys.
    pub(super) fn device_key(&self) -> &Identity {
        &self.device
    }

    pub(super) fn replica(&self) -> &Replica {
        &self.replica
    }

    pub(super) fn replica_mut(&mut self) -> &mut Replica {
        &mut self.replica
    }

    /// The account's sync key, once this device has it.
    pub(super) fn sync_key(&self) -> Option<&SyncKey> {
        self.key.as_ref()
    }

    /// The account's device list changed (a device was linked or removed): its devices write entries this device
    /// accepts.
    pub(super) fn devices_changed(&mut self, list: &DeviceList) {
        self.replica.set_devices(list.clone());
        self.last_ask = i64::MIN / 2;
        let own = self.writer.device.clone();
        self.others
            .extend(list.active().map(|d| d.id.clone()).filter(|d| d != &own));
        self.others.retain(|d| {
            list.get(d)
                .is_none_or(privcord_crypto::devices::DeviceEntry::active)
        });
    }

    /// The key before the last replacement, if any.
    pub(super) fn prev_key(&self) -> Option<&SyncKey> {
        self.prev_key.as_ref()
    }
}

impl Core {
    pub(super) fn kv_json<T: serde::de::DeserializeOwned>(&self, key: &str) -> Option<T> {
        self.ports
            .storage
            .kv(key)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
    }

    /// Loads (or starts) this device's sync log. Runs whenever the identity and device are known.
    pub(super) fn ensure_sync(&mut self, device: Identity) -> Result<(), ErrorCode> {
        let (Some(list), Some(id)) = (self.device_list.clone(), self.device_id.clone()) else {
            self.sync = None;
            return Ok(());
        };
        let now = self.now();
        // Do not restart the cursor on a transient read error or damaged value: the writer
        // sequence is part of each durable entry key, so guessing 1 can overwrite the log.
        let writer = match self.ports.storage.kv(KV_WRITER)? {
            Some(bytes) => {
                let stored: Writer =
                    serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage)?;
                if stored.device == id {
                    stored
                } else {
                    Writer::new(&id, 1)
                }
            }
            None => Writer::new(&id, 1),
        };
        let mut replica = Replica::new(list);
        if let Some((sign, _)) = &self.account {
            replica.set_account(sign.clone());
        }
        // Where the log starts, once older entries were pruned: the snapshot kept then.
        let base = self.stored_base()?;
        if let Some(b) = &base {
            replica.restore(b.clone(), now);
        }
        let mut others = BTreeSet::new();
        let lists: Vec<String> = match self.ports.storage.kv(KV_LISTS)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage)?,
            None => Vec::new(),
        };
        if let Some(account) = &self.identity {
            let (sign, dh) = (account.sign_public(), account.dh_public());
            for text in &lists {
                if let Ok(l) = DeviceList::from_json(text) {
                    if l.verify(&sign, &dh).is_ok() {
                        replica.vouch(&l);
                        others.extend(l.devices.iter().map(|d| d.id.clone()).filter(|d| d != &id));
                    }
                }
            }
        }
        // Every entry after the base is read and checked again at start (the pruned ones are in the base).
        let mut index: Summary = match self.ports.storage.kv(KV_INDEX)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage)?,
            None => Summary::default(),
        };
        // The writer and its entries are saved atomically. A crash before saving the
        // replica index can leave the durable writer ahead of that index.
        let own_stream = format!("{}/{}", writer.device, writer.series);
        let journal_head = writer.next_seq.saturating_sub(1);
        let recover_journal = journal_head > index.get(&own_stream).copied().unwrap_or_default();
        if recover_journal {
            index.insert(own_stream, journal_head);
        }
        for (stream, have) in &index {
            let Some((dev, series)) = stream.rsplit_once('/') else {
                continue;
            };
            let Ok(series) = series.parse::<u32>() else {
                continue;
            };
            let from = base
                .as_ref()
                .and_then(|b| b.upto.get(stream))
                .copied()
                .unwrap_or(0)
                + 1;
            for seq in from..=*have {
                if let Some(e) = self.kv_json::<Entry>(&entry_key(dev, series, seq)) {
                    replica.receive(e, now);
                }
            }
        }
        let pushed: u64 = match self.ports.storage.kv(KV_PUSHED)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage)?,
            None => 0,
        };
        // The sync key: stored, or (a holder of the account key) derived; a linked device waits to be given it.
        let stored = self.kv_json::<Value>(KV_SYNC_KEY);
        let key_sig = stored
            .as_ref()
            .and_then(|v| v.get("sig")?.as_str().map(str::to_owned));
        let mut key = stored.and_then(|v| {
            let version = u32::try_from(v.get("v")?.as_u64()?).ok()?;
            SyncKey::from_bytes(
                version,
                &privcord_domain::codec::decode(v.get("key")?.as_str()?)?,
            )
        });
        if key.is_none() {
            if let Some(account) = &self.identity {
                let derived = SyncKey::from_account(account)?;
                Self::store_key(&*self.ports.storage, &derived, None)?;
                key = Some(derived);
            }
        }
        let first_key = match &self.identity {
            Some(account) => Some(SyncKey::from_account(account)?),
            None => key
                .clone()
                .filter(|k| k.version == 0)
                .or_else(|| Self::load_key(&*self.ports.storage, KV_FIRST_KEY)),
        };
        // The other devices of this account's own list.
        if let Some(list) = &self.device_list {
            others.extend(list.active().map(|d| d.id.clone()).filter(|d| d != &id));
        }
        let mut group_sent: BTreeMap<String, BTreeSet<String>> = self
            .kv_json::<BTreeMap<String, Vec<Value>>>(super::KV_GROUPS)
            .unwrap_or_default()
            .into_iter()
            .map(|(id, events)| (id, event_ids(&events)))
            .collect();
        // A group change stored but not yet put in the log when the app last stopped waits in the queue: its events are
        // not in the log, so they must not count as sent (or the queued change went nowhere and linked devices missed it).
        let queued_groups = self.recorder.pending().ok().and_then(|ops| {
            ops.into_iter().rev().find_map(|op| match op {
                StorageOp::SetKv { key, value } if key == super::KV_GROUPS => {
                    serde_json::from_slice::<BTreeMap<String, Vec<Value>>>(&value).ok()
                }
                _ => None,
            })
        });
        if let Some(queued) = queued_groups {
            let logged: BTreeSet<String> = replica
                .entries()
                .filter(|e| e.kind == KIND_GROUP)
                .filter_map(|e| e.body.get("events").and_then(Value::as_array).cloned())
                .flat_map(|events| event_ids(&events))
                .collect();
            for (id, events) in queued {
                if let Some(sent) = group_sent.get_mut(&id) {
                    for e in event_ids(&events) {
                        if !logged.contains(&e) {
                            sent.remove(&e);
                        }
                    }
                }
            }
        }
        self.sync = Some(SyncState {
            device,
            writer,
            pending_items: Vec::new(),
            projection_pending: false,
            snapshot_pending: false,
            replica,
            others,
            lists,
            subscribed: Vec::new(),
            resubscribe: false,
            last_hello: i64::MIN / 2,
            hello_due_at: None,
            quick_hellos: 0,
            last_answer: BTreeMap::new(),
            pending_answers: BTreeMap::new(),
            remote_summaries: BTreeMap::new(),
            remote_media: BTreeMap::new(),
            media_report_order: BTreeMap::new(),
            report_times: BTreeMap::new(),
            report_order: BTreeMap::new(),
            manual_check_at: None,
            check_retry_at: None,
            check_id: String::new(),
            replies: BTreeMap::new(),
            confirmed_checks: BTreeMap::new(),
            capable: BTreeSet::new(),
            answered_checks: BTreeMap::new(),
            pushed,
            background_batch_at: None,
            group_sent,
            key,
            key_sig,
            prev_key: None,
            first_key,
            inbox: None,
            last_ask: i64::MIN / 2,
            link_told: BTreeMap::new(),
            last_snapshot: 0,
            snapshot_failed_at: None,
        });
        if recover_journal {
            self.take_entries(Vec::new(), now);
        }
        self.recover_saved_messages();
        Ok(())
    }

    /// Older apps could keep a saved message in the sync log but skip it when applying it to chat history.
    fn recover_saved_messages(&mut self) {
        if self.kv_json::<bool>(KV_SAVED_PROJECTED) == Some(true) {
            return;
        }
        let (Some(sync), Some(own)) = (self.sync.as_ref(), self.uid.as_ref()) else {
            return;
        };
        let saved: Vec<Value> = sync
            .replica
            .state()
            .message_bodies()
            .filter_map(|(id, body)| {
                let personal = body.get("conv").and_then(Value::as_str) == Some(own.as_str())
                    && body.get("senderId").and_then(Value::as_str) == Some(own.as_str());
                (personal && MessageId::new(id).is_ok_and(|id| !self.messages.contains_key(&id)))
                    .then_some(body)
            })
            .collect();
        if self.project_sync_changes(&[], &saved) {
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: KV_SAVED_PROJECTED.into(),
                value: b"true".to_vec(),
            }]);
        }
    }

    fn store_key(
        storage: &dyn Storage,
        key: &SyncKey,
        sig: Option<&str>,
    ) -> Result<(), StorageError> {
        let mut value =
            json!({ "v": key.version, "key": privcord_domain::codec::encode(&key.to_bytes()) });
        if let (Some(s), Some(o)) = (sig, value.as_object_mut()) {
            o.insert("sig".into(), json!(s));
        }
        let mut ops = vec![StorageOp::SetKv {
            key: KV_SYNC_KEY.into(),
            value: value.to_string().into_bytes(),
        }];
        if key.version == 0 {
            ops.push(StorageOp::SetKv {
                key: KV_FIRST_KEY.into(),
                value: value.to_string().into_bytes(),
            });
        }
        storage.apply(&ops)
    }

    fn load_key(storage: &dyn privcord_ports::Storage, at: &str) -> Option<SyncKey> {
        let v: Value = serde_json::from_slice(&storage.kv(at).ok()??).ok()?;
        let version = u32::try_from(v.get("v")?.as_u64()?).ok()?;
        SyncKey::from_bytes(
            version,
            &privcord_domain::codec::decode(v.get("key")?.as_str()?)?,
        )
    }

    /// Takes a sync key (a replacement, already checked): stored, used from now on, the old one kept for the local
    /// network.
    pub(super) fn take_sync_key(
        &mut self,
        key: SyncKey,
        sig: Option<String>,
    ) -> Result<(), StorageError> {
        Self::store_key(&*self.ports.storage, &key, sig.as_deref())?;
        if let Some(s) = self.sync.as_mut() {
            if key.version == 0 && s.first_key.is_none() {
                s.first_key = Some(key.clone());
            }
            s.prev_key = s.key.replace(key);
            s.key_sig = sig;
            // The next tick reconciles the active and rendezvous mailboxes against the new key.
            s.last_hello = i64::MIN / 2;
            s.last_ask = i64::MIN / 2;
        }
        Ok(())
    }

    /// The sync key, for another device of the account: with the list, the account's signature, and the first key.
    pub(super) fn sync_key_message(&self, list: &DeviceList) -> Value {
        let Some(s) = self.sync.as_ref() else {
            return Value::Null;
        };
        let Some(key) = s
            .key
            .as_ref()
            .filter(|k| k.version >= Self::required_sync_key_version(list))
        else {
            return Value::Null;
        };
        let mut m = json!({
            "t": "sync-key",
            "v": key.version,
            "key": privcord_domain::codec::encode(&key.to_bytes()),
            "list": list.to_json(),
        });
        if let Some(o) = m.as_object_mut() {
            if let Some(sig) = &s.key_sig {
                o.insert("sig".into(), json!(sig));
            }
            if let Some(k0) = s.first_key.as_ref().filter(|_| key.version > 0) {
                o.insert(
                    "k0".into(),
                    json!(privcord_domain::codec::encode(&k0.to_bytes())),
                );
            }
        }
        m
    }

    /// The account's public keys, which every device has (device lists and posts are checked against them).
    pub(super) fn account_public(
        &self,
    ) -> Option<(
        privcord_domain::blob::PublicJwk,
        privcord_domain::blob::PublicJwk,
    )> {
        self.account.clone()
    }

    /// Other devices of this account seen so far (none until another install of it shows up).
    pub fn sync_devices(&self) -> Vec<String> {
        self.sync
            .as_ref()
            .map(|s| s.others.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The merged sync state as text, for tests that look for what it must not contain.
    #[doc(hidden)]
    pub fn test_sync_state_dump(&self) -> String {
        self.sync
            .as_ref()
            .and_then(|s| serde_json::to_string(s.replica.state()).ok())
            .unwrap_or_default()
    }

    /// The merged sync state's fingerprint, for checks.
    pub fn sync_fingerprint(&self) -> Option<String> {
        self.sync.as_ref().map(|s| s.replica.state().fingerprint())
    }

    /// Log a sync-storage outage once and its recovery once, not on every retry tick.
    fn sync_storage_status(&mut self, healthy: bool) {
        if healthy == !self.sync_storage_warning {
            return;
        }
        self.sync_storage_warning = !healthy;
        if healthy {
            self.diag("sync", "account sync storage recovered", "");
        } else {
            self.diag(
                "error",
                "account sync could not be saved",
                "storage read or transaction failed; queued changes will retry",
            );
        }
    }

    /// Turns what was stored since the last tick into entries of this device's log.
    pub(super) fn record(&mut self) {
        let ops = match self.recorder.pending() {
            Ok(ops) => ops,
            Err(_) => {
                self.sync_storage_status(false);
                return;
            }
        };
        if ops.is_empty() {
            // Items written straight to the log (a removal asked for, a snapshot ruling) whose write failed wait in
            // memory: tried again here, or they were lost unless something else was stored before a restart.
            if self
                .sync
                .as_ref()
                .is_some_and(|s| !s.pending_items.is_empty())
            {
                let saved = self.append_items(Vec::new(), &[]);
                self.sync_storage_status(saved);
            }
            return;
        }
        if self.sync.is_none() {
            return;
        }
        let mut items: Vec<(&'static str, Value)> = Vec::new();
        let latest_groups = ops
            .iter()
            .rposition(|op| matches!(op, StorageOp::SetKv { key, .. } if key == super::KV_GROUPS));
        for (index, op) in ops.iter().cloned().enumerate() {
            match op {
                StorageOp::InsertMessage(row) => {
                    let Ok(mut v) = self.row_json(&row) else {
                        self.sync_storage_status(false);
                        return;
                    };
                    if let Some(o) = v.as_object_mut() {
                        // Who it still has to reach, its reactions and deletion travel separately.
                        for k in ["recipients", "reactions", "deleted"] {
                            o.remove(k);
                        }
                        o.insert("id".into(), json!(row.message.message_id));
                        o.insert("conv".into(), json!(row.conversation.storage_key()));
                        // A file's bytes do not go in the log: its reference does, and the pieces go up apart.
                        if o.contains_key("file") {
                            if let Some(r) = self.media_for_sync(&row.message.message_id) {
                                o.insert("media".into(), json!(r));
                            } else if let Some(big) = self.big_for_sync(&row.message.message_id) {
                                o.insert("mediabig".into(), big);
                            }
                        }
                        // Ours, written without the account key: friends whose app checks only that key get it
                        // from an install that holds it (`deliver_for_devices`).
                        if self.identity.is_none()
                            && Some(&row.message.sender_id) == self.uid.as_ref()
                        {
                            o.insert(FIELD_HELP.into(), json!(true));
                        }
                    }
                    items.push((kind::MESSAGE, v));
                }
                StorageOp::Tombstone(id) => items.push((kind::DELETE, json!({ "target": id }))),
                StorageOp::DeleteMessage(id) => items.push((kind::HIDE, json!({ "target": id }))),
                StorageOp::SetReaction {
                    message_id,
                    uid,
                    emoji,
                } => items.push((
                    kind::REACT,
                    json!({ "target": message_id, "by": uid, "emoji": emoji }),
                )),
                StorageOp::PutContact(stored) => {
                    if let Some(contact) =
                        ContactCard::decode(&stored.card).filter(|c| c.uid == stored.uid)
                    {
                        let v = Self::contact_json(&StoredContactState { stored, contact });
                        items.push((KIND_CONTACT, v));
                    }
                }
                StorageOp::DeleteContact(uid) => {
                    items.push((kind::CONTACT_REMOVE, json!({ "uid": uid })));
                }
                StorageOp::SetKv { key, value } if key == super::KV_GROUPS => {
                    // Each write contains all group histories, so the last write covers this tick.
                    if Some(index) != latest_groups {
                        continue;
                    }
                    let groups: BTreeMap<String, Vec<Value>> = match serde_json::from_slice(&value)
                    {
                        Ok(groups) => groups,
                        Err(_) => {
                            self.sync_storage_status(false);
                            return;
                        }
                    };
                    for (id, events) in groups {
                        let sent = self.sync.as_ref().and_then(|s| s.group_sent.get(&id));
                        let new: Vec<Value> = events
                            .into_iter()
                            .filter(|e| {
                                sent.is_none_or(|sent| {
                                    !e.get("eventId")
                                        .and_then(Value::as_str)
                                        .is_some_and(|i| sent.contains(i))
                                })
                            })
                            .collect();
                        if new.is_empty() {
                            continue;
                        }
                        let mut batch = Vec::new();
                        let mut size = 0;
                        for event in new {
                            let bytes = event.to_string().len() + 1;
                            if !batch.is_empty() && size + bytes > GROUP_BATCH_BYTES {
                                items.push((
                                    KIND_GROUP,
                                    json!({ "id": id, "events": std::mem::take(&mut batch) }),
                                ));
                                size = 0;
                            }
                            batch.push(event);
                            size += bytes;
                        }
                        if !batch.is_empty() {
                            items.push((KIND_GROUP, json!({ "id": id, "events": batch })));
                        }
                    }
                }
                StorageOp::SetKv { key, value } if key.starts_with(super::prefs::PREFIX) => {
                    // "pref.pins.v1" travels as the setting "pref.pins".
                    let name = key.strip_suffix(".v1").unwrap_or(&key).to_owned();
                    let v: Value = match serde_json::from_slice(&value) {
                        Ok(value) => value,
                        Err(_) => {
                            self.sync_storage_status(false);
                            return;
                        }
                    };
                    items.push((kind::SETTING, json!({ "key": name, "value": v })));
                }
                StorageOp::SetKv { key, value } if key == super::social::KV_MUTED => {
                    let list: Value = match serde_json::from_slice(&value) {
                        Ok(list) => list,
                        Err(_) => {
                            self.sync_storage_status(false);
                            return;
                        }
                    };
                    items.push((
                        kind::SETTING,
                        json!({ "key": SETTING_MUTED, "value": list }),
                    ));
                }
                StorageOp::SetKv { .. } => {}
                StorageOp::SetDelivery { id, state, read_at } => {
                    // A message from someone else: read here, read everywhere. One of ours: how far it got with them
                    // (the receipt came to the device that sent it; the others learn it here).
                    let theirs = self
                        .messages
                        .meta(&id)
                        .is_some_and(|m| Some(&m.sender_id) != self.uid.as_ref());
                    if theirs {
                        if read_at.is_some() {
                            items.push((kind::SEEN, json!({ "target": id })));
                        }
                    } else {
                        match state {
                            DeliveryState::Delivered => items
                                .push((kind::TICK, json!({ "target": id, "state": "delivered" }))),
                            DeliveryState::Read => {
                                items.push((kind::TICK, json!({ "target": id, "state": "read" })));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let groups = ops.iter().rev().find_map(|op| match op {
            StorageOp::SetKv { key, value } if key == super::KV_GROUPS => {
                serde_json::from_slice::<BTreeMap<String, Vec<Value>>>(value).ok()
            }
            _ => None,
        });
        let saved = self.append_items(items, &ops);
        self.sync_storage_status(saved);
        if saved {
            if let (Some(sync), Some(groups)) = (self.sync.as_mut(), groups) {
                for (id, events) in groups {
                    sync.group_sent
                        .entry(id)
                        .or_default()
                        .extend(event_ids(&events));
                }
            }
        }
    }

    /// Commit pending durable changes to the local sync log before an outbox entry can leave this device.
    /// A send must remain queued if recording fails: otherwise a peer could acknowledge a message that this
    /// account's other devices cannot recover after the sending app closes.
    pub(super) fn record_before_delivery(&mut self) -> bool {
        if self.sync.is_none() {
            return true;
        }
        self.record();
        match self.recorder.pending() {
            Ok(pending) => pending.is_empty(),
            Err(_) => false,
        }
    }

    /// Withdraw a removal that never made it into the durable log.
    pub(super) fn cancel_unwritten_removal(&mut self, device: &str) {
        if let Some(sync) = self.sync.as_mut() {
            sync.pending_items.retain(|(k, body)| {
                *k != kind::REMOVE || body.get("device").and_then(Value::as_str) != Some(device)
            });
        }
    }

    /// Writes entries of this device's log, saved with its counter and index in one batch.
    pub(super) fn append_items(
        &mut self,
        items: Vec<(&'static str, Value)>,
        consumed: &[StorageOp],
    ) -> bool {
        let now = self.now();
        let Some(sync) = self.sync.as_mut() else {
            return false;
        };
        for item in items {
            if !sync.pending_items.contains(&item) {
                sync.pending_items.push(item);
            }
        }
        if sync.pending_items.is_empty() {
            return consumed.is_empty() || self.recorder.commit(&[], consumed).is_ok();
        }
        let mut writer = sync.writer.clone();
        let mut batch = Vec::new();
        let mut entries = Vec::new();
        for (kind, body) in &sync.pending_items {
            writer.observe(sync.replica.clock, now);
            let entry = match writer.append(&sync.device, kind, body.clone(), now) {
                Ok(entry) => entry,
                // An item over the entry size limit can never be written. Waiting on it froze the log for good: every
                // later change queued behind it until the queue was full and stored messages were refused. It is left
                // out (the writer is unchanged by a refused append) and the rest goes on.
                Err(privcord_crypto::CryptoError::TooLarge) => continue,
                Err(_) => return false,
            };
            batch.push(StorageOp::SetKv {
                key: entry_key(&entry.device, entry.series, entry.seq),
                value: match serde_json::to_vec(&entry) {
                    Ok(value) => value,
                    Err(_) => return false,
                },
            });
            entries.push(entry);
        }
        if batch.is_empty() {
            if !consumed.is_empty() && self.recorder.commit(&[], consumed).is_err() {
                return false;
            }
            sync.pending_items.clear();
            return true;
        }
        // Save the entries and counter before advancing the in-memory log or advertising it.
        batch.push(StorageOp::SetKv {
            key: KV_WRITER.into(),
            value: match serde_json::to_vec(&writer) {
                Ok(value) => value,
                Err(_) => return false,
            },
        });
        if self.recorder.commit(&batch, consumed).is_err() {
            return false;
        }
        sync.pending_items.clear();
        sync.writer = writer;
        for entry in entries {
            sync.replica.receive(entry, now);
        }
        // Our entries may have let others' through (a lost marker closing a gap): store and apply those, and the index
        // with them.
        self.take_entries(Vec::new(), now);
        true
    }

    /// Posts `payload` to this week's self-mailbox.
    fn post_self(&mut self, payload: &Value) -> bool {
        if !self.internet_sync_allowed || self.waiting_for_key() {
            return false;
        }
        let now = self.now();
        let (Some(s), Some(own)) = (self.sync.as_ref(), self.device_id.clone()) else {
            return false;
        };
        let Some(key) = s.key.as_ref() else {
            return false;
        };
        let Ok([this_week, _]) = SelfBox::current(key, now) else {
            return false;
        };
        // Signed by this device; the payload says which device that is.
        let mut payload = payload.clone();
        if let Some(o) = payload.as_object_mut() {
            o.insert("device".into(), json!(own));
        }
        let Ok(blob) = this_week.seal(&s.device, &payload, &mut *self.ports.entropy) else {
            return false;
        };
        self.ports
            .transport
            .signal_put(
                &this_week.label,
                &blob.encode(),
                PutKind::Msg,
                RELAY_TTL_SEC,
            )
            .is_ok()
    }

    /// Removed devices stay on signed lists. Each revocation requires its own key epoch.
    pub(super) fn required_sync_key_version(list: &DeviceList) -> u32 {
        u32::try_from(list.devices.iter().filter(|d| !d.active()).count()).unwrap_or(u32::MAX)
    }

    pub(super) fn waiting_for_key(&self) -> bool {
        let required = self
            .device_list
            .as_ref()
            .map_or(0, Self::required_sync_key_version);
        required > 0
            && self
                .sync
                .as_ref()
                .is_none_or(|s| s.key.as_ref().is_none_or(|k| k.version < required))
    }

    fn sync_projection_pending(&self) -> bool {
        self.sync
            .as_ref()
            .is_some_and(|s| s.projection_pending || s.snapshot_pending)
    }

    /// Posts entries in batches that fit a relay event.
    fn post_entries(&mut self, entries: Vec<Entry>) -> bool {
        let Some(list) = self.device_list.as_ref().map(DeviceList::to_json) else {
            return false;
        };
        if self.sync_projection_pending() || self.waiting_for_key() {
            return false;
        }
        let mut batch: Vec<Value> = Vec::new();
        let mut size = 0;
        let mut ok = true;
        for e in entries {
            let v = serde_json::to_value(&e).unwrap_or(Value::Null);
            let n = v.to_string().len();
            if n > BATCH_BYTES {
                // This entry needs direct sync. Relay receivers hold later entries in
                // this stream until the oversized entry arrives.
                continue;
            }
            if !batch.is_empty() && size + n > BATCH_BYTES {
                ok &= self.post_self(
                    &json!({ "t": "entries", "list": list, "entries": std::mem::take(&mut batch) }),
                );
                size = 0;
            }
            size += n;
            batch.push(v);
        }
        if !batch.is_empty() {
            ok &= self.post_self(&json!({ "t": "entries", "list": list, "entries": batch }));
        }
        ok
    }

    /// Whether each active device of the account reported the same durably applied chat history. A device that has
    /// not reported at all counts as not matched (it is not left out of the count).
    pub(super) fn device_sync_confirmations(&self) -> BTreeMap<&str, bool> {
        let (Some(sync), Some(list), Some(me)) = (
            self.sync.as_ref(),
            self.device_list.as_ref(),
            self.device_id.as_deref(),
        ) else {
            return BTreeMap::new();
        };
        let ours = sync.replica.summary();
        let mut locally_complete = None;
        list.active()
            .filter(|d| d.id != me)
            .map(|d| {
                let confirmed = sync.remote_summaries.get(&d.id).is_some_and(|theirs| {
                    ours == *theirs
                        && *locally_complete.get_or_insert_with(|| {
                            !self.sync_projection_pending()
                                && !self.waiting_for_key()
                                && sync.pending_items.is_empty()
                                && self.ports.storage.kv(KV_PENDING).is_ok_and(|pending| {
                                    pending.as_deref().is_none_or(|bytes| bytes == b"[]")
                                })
                        })
                });
                (d.id.as_str(), confirmed)
            })
            .collect()
    }

    pub(super) fn sync_report_times(&self) -> BTreeMap<String, i64> {
        self.sync
            .as_ref()
            .map_or_else(BTreeMap::new, |sync| sync.report_times.clone())
    }

    pub(super) fn remote_media_sync_report(
        &self,
        device: &str,
    ) -> Option<super::media::MediaSyncReport> {
        self.sync
            .as_ref()
            .and_then(|sync| sync.remote_media.get(device).cloned())
    }

    fn remember_media_report(
        &mut self,
        device: &str,
        report: Option<super::media::MediaSyncReport>,
        sent_at: Option<i64>,
    ) {
        let Some(report) = report else { return };
        if !self
            .device_list
            .as_ref()
            .and_then(|list| list.get(device))
            .is_some_and(privcord_crypto::devices::DeviceEntry::active)
        {
            return;
        }
        let Some(sync) = self.sync.as_mut() else {
            return;
        };
        if let Some(at) = sent_at {
            if sync
                .media_report_order
                .get(device)
                .is_some_and(|last| at <= *last)
            {
                return;
            }
            sync.media_report_order.insert(device.to_owned(), at);
        }
        if sync.remote_media.get(device) != Some(&report) {
            sync.remote_media.insert(device.to_owned(), report);
            self.hub.publish(EngineEvent::SettingsChanged);
        }
    }

    fn remember_sync_summary(
        &mut self,
        device: &str,
        reported: &Summary,
        sent_at: Option<i64>,
        reply: Option<&str>,
        capable: bool,
    ) {
        let received = self.now();
        let Some(sync) = self.sync.as_mut() else {
            return;
        };
        if !self
            .device_list
            .as_ref()
            .and_then(|list| list.get(device))
            .is_some_and(privcord_crypto::devices::DeviceEntry::active)
        {
            return;
        }
        let summaries = &mut sync.remote_summaries;
        let previous = summaries.get(device);
        // A relay can replay older hellos after a reconnect. Do not turn back a cursor because of one.
        if previous.is_some_and(|heads| {
            heads
                .iter()
                .any(|(stream, seq)| reported.get(stream).copied().unwrap_or_default() < *seq)
        }) {
            return;
        }
        let changed = previous != Some(reported);
        if changed {
            summaries.insert(device.to_owned(), reported.clone());
            sync.quick_hellos = 0;
            if sent_at.is_none() {
                sync.report_times.remove(device);
                sync.report_order.remove(device);
            }
        }
        let newer = sent_at.is_some_and(|at| {
            if sync
                .report_order
                .get(device)
                .is_some_and(|last| at <= *last)
            {
                return false;
            }
            // Ordered by the sender's own clock, shown by ours: two clocks need not agree.
            sync.report_order.insert(device.to_owned(), at);
            sync.report_times.insert(device.to_owned(), received);
            true
        });
        if capable {
            sync.capable.insert(device.to_owned());
        }
        let answered = !sync.check_id.is_empty()
            && reply == Some(sync.check_id.as_str())
            && sync.confirmed_checks.get(device) != Some(&sync.check_id);
        if answered {
            sync.confirmed_checks
                .insert(device.to_owned(), sync.check_id.clone());
        }
        if changed || newer || answered {
            self.hub.publish(EngineEvent::SettingsChanged);
        }
    }

    fn post_hello(&mut self) {
        if self.sync_projection_pending() {
            return;
        }
        let (Some(sync), Some(list)) = (self.sync.as_ref(), self.device_list.as_ref()) else {
            return;
        };
        let now = self.now();
        let media = self.local_media_sync_report();
        let check = sync
            .manual_check_at
            .is_some_and(|at| now.saturating_sub(at) <= MANUAL_CHECK_MS);
        let payload = json!({
            "t": "hello", "list": list.to_json(), "summary": sync.replica.summary(),
            "sent_at": now, "check": check, "media": media,
            "request_id": check.then_some(&sync.check_id), "replies": sync.replies,
        });
        let posted = self.post_self(&payload);
        if let Some(s) = self.sync.as_mut() {
            let now = self.ports.clock.now_ms();
            s.last_hello = now;
            s.hello_due_at = (!posted).then_some(now + HELLO_WITH_GAPS_MS);
            if posted {
                s.replies.clear();
            }
            if posted || !check {
                s.manual_check_at = None;
            }
        }
    }

    fn retry_relay_sync(&self, now: i64) -> bool {
        let Some(sync) = self.sync.as_ref() else {
            return false;
        };
        if now.saturating_sub(sync.last_hello) < HELLO_WITH_GAPS_MS
            || sync.remote_summaries.is_empty()
            || sync.quick_hellos >= MAX_QUICK_HELLOS
        {
            return false;
        }
        let ours = sync.replica.summary();
        sync.remote_summaries.iter().any(|(device, theirs)| {
            self.device_list
                .as_ref()
                .and_then(|list| list.get(device))
                .is_some_and(privcord_crypto::devices::DeviceEntry::active)
                && theirs
                    .iter()
                    .any(|(stream, seq)| ours.get(stream).copied().unwrap_or_default() < *seq)
        })
    }

    /// Request fresh sync reports without resetting unrelated friends' connection backoff.
    pub(super) fn request_account_sync(&mut self) -> Result<(), ErrorCode> {
        let bytes: [u8; 16] = privcord_crypto::rng::random_array(&mut *self.ports.entropy)?;
        self.refresh_account_sync();
        let now = self.now();
        if let Some(sync) = self.sync.as_mut() {
            sync.manual_check_at = Some(now);
            sync.check_retry_at = Some(now + HELLO_WITH_GAPS_MS);
            sync.check_id = privcord_domain::codec::hex(&bytes);
        }
        for peer in self.own_other_devices() {
            if self.peers.get(&peer).is_some_and(super::Peer::ready) {
                self.send_link_sync_hello(&peer, true, None);
            } else {
                self.reset_dial_backoff(Some(&peer));
            }
        }
        Ok(())
    }

    pub(super) fn refresh_account_sync(&mut self) {
        if let Some(s) = self.sync.as_mut() {
            s.last_hello = i64::MIN / 2;
            s.quick_hellos = 0;
            s.link_told.clear();
            s.background_batch_at = Some(self.ports.clock.now_ms());
        }
    }

    /// Apply the platform's background plan. Live chats and the device control inbox remain connected.
    pub fn set_background_policy(&mut self, internet_sync: bool, bulk: bool) {
        self.set_bulk_allowed(bulk);
        if self.internet_sync_allowed == internet_sync {
            return;
        }
        self.internet_sync_allowed = internet_sync;
        self.diag(
            "sync",
            if internet_sync {
                "internet sync resumed"
            } else {
                "internet sync paused"
            },
            "",
        );
        if let Some(sync) = self.sync.as_mut() {
            if internet_sync {
                sync.last_hello = i64::MIN / 2;
                sync.quick_hellos = 0;
                sync.link_told.clear();
            } else {
                for label in sync.subscribed.drain(..) {
                    self.ports.transport.signal_unsubscribe(&label);
                }
            }
        }
    }

    /// The link to `peer` runs over Bluetooth, where frames must stay small (see `BLE_BATCH_BYTES`).
    pub(super) fn on_bluetooth(&self, peer: &UserId) -> bool {
        self.peers
            .get(peer)
            .is_some_and(|p| matches!(p.path, super::ConnectionPath::Bluetooth))
    }

    fn direct_sync_allowed(&self, peer: &UserId) -> bool {
        self.internet_sync_allowed
            || self.peers.get(peer).is_some_and(|p| {
                matches!(
                    p.path,
                    super::ConnectionPath::DirectLan | super::ConnectionPath::Bluetooth
                )
            })
    }

    /// Runs every engine tick, before the store-and-forward pass.
    pub(super) fn tick_sync(&mut self) {
        if self.sync_projection_pending() {
            self.finish_pending_snapshot();
            self.take_entries(Vec::new(), self.now());
        }
        self.backfill_contacts();
        self.record();
        if self.sync.is_none() {
            return;
        }
        self.tick_link_sync();
        self.backfill_channels();
        let direct_sync_available = self.own_other_devices().iter().any(|peer| {
            self.direct_sync_allowed(peer) && self.peers.get(peer).is_some_and(super::Peer::ready)
        });
        if (self.internet_sync_allowed || direct_sync_available) && !self.sync_projection_pending()
        {
            self.tick_snapshots();
        }
        if !self.ports.transport.signal_available() {
            if let Some(s) = self.sync.as_mut() {
                s.resubscribe = true;
            }
            return;
        }
        let now = self.now();
        let Some(s) = self.sync.as_mut() else { return };
        let resubscribe = std::mem::take(&mut s.resubscribe);
        if resubscribe {
            s.inbox = None;
        }
        self.tick_inbox(now);
        if !self.internet_sync_allowed {
            return;
        }
        let mut labels: Vec<String> = match self
            .sync
            .as_ref()
            .and_then(|s| s.key.as_ref())
            .map(|k| SelfBox::current(k, now))
        {
            Some(Ok(boxes)) => boxes.iter().map(|b| b.label.clone()).collect(),
            _ => return,
        };
        labels.extend(self.rendezvous_labels(now));
        // Free expired slots before adding this week's mailboxes or rotating keys.
        if let Some(s) = self.sync.as_mut() {
            s.subscribed.retain(|label| {
                let keep = labels.contains(label);
                if !keep {
                    self.ports.transport.signal_unsubscribe(label);
                }
                keep
            });
            if resubscribe {
                s.subscribed.clear();
            }
        }
        let mut fresh = false;
        for label in &labels {
            let known = self
                .sync
                .as_ref()
                .is_some_and(|s| s.subscribed.contains(label));
            if !known && self.ports.transport.signal_subscribe(label).is_ok() {
                if let Some(s) = self.sync.as_mut() {
                    s.subscribed.push(label.clone());
                    fresh = true;
                }
            }
        }
        // A lone install posts nothing at all (risk 25): it only listens. It says hello once it knows another device of
        // the account, or when it was itself set up from the recovery phrase (it is joining an account that already
        // has a device).
        // A relay may accept a request and lose it before any device sees it.
        // Retry once for missing replies, using the same challenge.
        if self
            .sync
            .as_ref()
            .is_some_and(|s| s.check_retry_at.is_some_and(|at| at <= now))
        {
            let peers = self.own_other_devices();
            if let Some(s) = self.sync.as_mut() {
                let due = s.check_retry_at.take().unwrap_or(now);
                // An older build never answers a check. Once the wait is over, its matching history stands in for the
                // answer, so the status does not stay on "still waiting" for a device that cannot reply.
                let ours = s.replica.summary();
                let check = s.check_id.clone();
                let mut stood_in = false;
                for id in peers.iter().filter_map(Self::device_of) {
                    if !s.capable.contains(id)
                        && s.remote_summaries.get(id) == Some(&ours)
                        && s.confirmed_checks.get(id) != Some(&check)
                    {
                        s.confirmed_checks.insert(id.to_owned(), check.clone());
                        stood_in = true;
                    }
                }
                if stood_in {
                    self.hub.publish(EngineEvent::SettingsChanged);
                }
                if now.saturating_sub(due) < 15_000
                    && peers
                        .iter()
                        .filter_map(Self::device_of)
                        .any(|id| s.confirmed_checks.get(id) != Some(&s.check_id))
                {
                    s.manual_check_at = Some(now);
                    s.hello_due_at = Some(now);
                }
            }
        }
        let joined = matches!(self.ports.storage.kv(KV_JOINED), Ok(Some(_)));
        let talk = joined || self.sync.as_ref().is_some_and(|s| !s.others.is_empty());
        let due = self.sync.as_ref().is_some_and(|s| {
            now - s.last_hello >= HELLO_EVERY_MS || s.hello_due_at.is_some_and(|at| now >= at)
        });
        if talk && (fresh || due) {
            let periodic = self
                .sync
                .as_ref()
                .is_some_and(|s| now - s.last_hello >= HELLO_EVERY_MS);
            self.post_hello();
            if let Some(s) = self.sync.as_mut().filter(|_| fresh || periodic) {
                s.quick_hellos = 0;
            }
        } else if talk && !self.sync_projection_pending() && self.retry_relay_sync(now) {
            self.diag("sync", "requesting missing history again", "");
            self.post_hello();
            if let Some(s) = self.sync.as_mut() {
                s.quick_hellos += 1;
            }
        }
        self.flush_sync_answers(now);
        // Our own new entries, once there is another device to read them.
        let Some(s) = self.sync.as_ref() else { return };
        if s.others.is_empty() {
            return;
        }
        let (device, series, pushed) = (s.writer.device.clone(), s.writer.series, s.pushed);
        // Exclude known remote entries before applying the limit, so their history cannot crowd out our own.
        let mut summary = s.replica.summary();
        summary.insert(format!("{device}/{series}"), pushed);
        let mine: Vec<Entry> = s
            .replica
            .missing_for(&summary, ANSWER_MAX)
            .into_iter()
            .filter(|e| e.device == device && e.series == series)
            .collect();
        let Some(top) = mine.last().map(|e| e.seq) else {
            return;
        };
        if self.battery_idle
            && mine.len() < ANSWER_MAX
            && mine.iter().all(|entry| {
                matches!(
                    entry.kind.as_str(),
                    kind::READ | kind::SEEN | kind::TICK | kind::SETTING
                )
            })
        {
            if let Some(s) = self.sync.as_mut() {
                let due = *s
                    .background_batch_at
                    .get_or_insert(now.saturating_add(8_000));
                if now < due {
                    return;
                }
            }
        }
        if self.post_entries(mine) {
            if let Some(s) = self.sync.as_mut() {
                s.pushed = top;
                s.background_batch_at = None;
                s.hello_due_at.get_or_insert(now + HELLO_AFTER_PUT_MS);
            }
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: KV_PUSHED.into(),
                value: serde_json::to_vec(&top).unwrap_or_default(),
            }]);
        }
    }

    /// A direct link to another device of ours is up (step 7): say where our log stands; it answers with what we lack,
    /// and with its own summary if we hold what it lacks. No relay, no relay size limits.
    pub(super) fn link_sync_hello(&mut self, peer: &UserId) {
        self.send_link_sync_hello(peer, false, None);
    }

    fn send_link_sync_hello(&mut self, peer: &UserId, check: bool, reply: Option<&str>) {
        if !self.direct_sync_allowed(peer) || self.sync_projection_pending() {
            return;
        }
        let media = self.local_media_sync_report();
        let sent_at = self.now();
        let Some(s) = self.sync.as_mut() else { return };
        let summary = s.replica.summary();
        let text = serde_json::json!({"summary": summary, "media": media}).to_string();
        let frame = json!({ "v": privcord_domain::limits::PROTOCOL_VERSION, "kind": "sync", "t": "hello", "summary": summary, "media": media, "sent_at": sent_at, "check": check, "request_id": check.then_some(&s.check_id), "reply": reply });
        if self.send_secure(peer, &frame) {
            if let Some(s) = self.sync.as_mut() {
                s.link_told.insert(peer.to_string(), text);
            }
        }
    }

    /// Our log changed: tell the devices we are linked to directly.
    fn tick_link_sync(&mut self) {
        let peers: Vec<UserId> = self
            .own_other_devices()
            .into_iter()
            .filter(|peer| {
                self.direct_sync_allowed(peer)
                    && self.peers.get(peer).is_some_and(super::Peer::ready)
            })
            .collect();
        if peers.is_empty() {
            return;
        }
        let Some(s) = self.sync.as_ref() else { return };
        let now_text = serde_json::json!({
            "summary": s.replica.summary(),
            "media": self.local_media_sync_report(),
        })
        .to_string();
        let due: Vec<UserId> = peers
            .into_iter()
            .filter(|peer| s.link_told.get(peer.as_str()) != Some(&now_text))
            .collect();
        for peer in due {
            self.link_sync_hello(&peer);
        }
    }

    /// Sync over a direct link with another device of ours. The link is authenticated with that device's own keys from
    /// the account's list, so what it sends is taken as a post of it would be.
    pub(super) fn on_sync_frame(&mut self, peer: &UserId, frame: &Value) {
        let now = self.now();
        if let Some((_, device)) = peer.as_str().split_once('.') {
            self.note_device_seen(device);
        }
        match frame.get("t").and_then(Value::as_str) {
            Some("hello") if self.direct_sync_allowed(peer) && !self.sync_projection_pending() => {
                let Some(theirs) = frame
                    .get("summary")
                    .and_then(|s| serde_json::from_value::<Summary>(s.clone()).ok())
                else {
                    return;
                };
                let sent_at = frame.get("sent_at").and_then(Value::as_i64).unwrap_or(now);
                if let Some(device) = Self::device_of(peer) {
                    self.remember_sync_summary(
                        device,
                        &theirs,
                        Some(sent_at),
                        frame.get("reply").and_then(Value::as_str),
                        frame.get("reply").is_some(),
                    );
                    self.remember_media_report(
                        device,
                        frame
                            .get("media")
                            .and_then(|value| serde_json::from_value(value.clone()).ok()),
                        Some(sent_at),
                    );
                }
                let Some(s) = self.sync.as_ref() else { return };
                let base_note = s
                    .replica
                    .needs_base(&theirs)
                    .map(Snapshot::id)
                    .and_then(|id| {
                        s.replica.entries().find(|entry| {
                            entry.kind == kind::SNAPSHOT
                                && entry.body.get("id").and_then(Value::as_str) == Some(id.as_str())
                        })
                    });
                let missing = s.replica.missing_for(&theirs, usize::MAX);
                let ours = s.replica.summary();
                let behind = theirs
                    .iter()
                    .any(|(k, v)| ours.get(k).copied().unwrap_or(0) < *v);
                if let Some(entry) = base_note {
                    self.send_secure(
                        peer,
                        &json!({ "v": 1, "kind": "sync", "t": "base", "entry": entry }),
                    );
                }
                let ble = self.on_bluetooth(peer);
                let limit = if ble {
                    BLE_BATCH_BYTES
                } else {
                    LINK_BATCH_BYTES
                };
                let mut batch: Vec<Value> = Vec::new();
                let mut size = 0;
                let mut too_big = 0;
                for e in missing {
                    let v = serde_json::to_value(&e).unwrap_or(Value::Null);
                    let n = v.to_string().len();
                    if ble && n > BLE_ENTRY_MAX {
                        too_big += 1;
                        continue;
                    }
                    if !batch.is_empty() && size + n > limit {
                        let entries = std::mem::take(&mut batch);
                        self.send_secure(
                            peer,
                            &json!({ "v": 1, "kind": "sync", "t": "entries", "entries": entries }),
                        );
                        size = 0;
                    }
                    size += n;
                    batch.push(v);
                }
                if !batch.is_empty() {
                    self.send_secure(
                        peer,
                        &json!({ "v": 1, "kind": "sync", "t": "entries", "entries": batch }),
                    );
                }
                if too_big > 0 {
                    self.diag(
                        "sync",
                        "entries too big for Bluetooth left for the relay",
                        &too_big.to_string(),
                    );
                }
                if behind || frame.get("check").and_then(Value::as_bool) == Some(true) {
                    let reply = frame
                        .get("request_id")
                        .and_then(Value::as_str)
                        .filter(|id| id.len() == 32);
                    self.send_link_sync_hello(peer, false, reply);
                }
            }
            Some("entries") if self.direct_sync_allowed(peer) => {
                let entries: Vec<Entry> = frame
                    .get("entries")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                self.take_entries(entries, now);
            }
            Some("base") if self.direct_sync_allowed(peer) => {
                let Some(entry) = frame
                    .get("entry")
                    .and_then(|entry| serde_json::from_value::<Entry>(entry.clone()).ok())
                    .filter(|entry| entry.kind == kind::SNAPSHOT)
                else {
                    return;
                };
                let Some((id, reference)) = entry
                    .body
                    .get("id")
                    .and_then(Value::as_str)
                    .zip(entry.body.get("ref"))
                    .and_then(|(id, reference)| {
                        let reference = serde_json::from_value::<privcord_crypto::media::MediaRef>(
                            reference.clone(),
                        )
                        .ok()?;
                        reference.plausible().then(|| (id.to_owned(), reference))
                    })
                else {
                    return;
                };
                self.take_entries(vec![entry], now);
                self.want_snapshot(&super::snapshots::short(&id), reference);
            }
            Some("inbox") => {
                let sender = Self::device_of(peer).and_then(|d| {
                    self.device_list
                        .as_ref()
                        .and_then(|l| l.get(d))
                        .filter(|e| e.active())
                        .cloned()
                });
                if let (Some(sender), Some(payload)) = (sender, frame.get("payload")) {
                    self.device_message(&sender, &payload.clone());
                }
            }
            _ => {}
        }
    }

    /// Is this mailbox one of our self-mailboxes?
    pub(super) fn is_self_mailbox(&self, mailbox: &str) -> bool {
        self.sync.as_ref().is_some_and(|s| {
            s.subscribed.iter().any(|l| l == mailbox) || s.inbox.as_deref() == Some(mailbox)
        })
    }

    /// The first key's mailboxes, once the key was replaced (see `SyncState::first_key`).
    fn rendezvous_labels(&self, now: i64) -> Vec<String> {
        self.sync
            .as_ref()
            .filter(|s| s.key.as_ref().is_some_and(|k| k.version > 0))
            .and_then(|s| s.first_key.as_ref())
            .and_then(|k| SelfBox::current(k, now).ok())
            .map(|b| b.iter().map(|b| b.label.clone()).collect())
            .unwrap_or_default()
    }

    /// A post on the first key's mailbox after the key was replaced: only the device list it carries counts (that key
    /// is known to removed devices). A device we did not know (an install set up from the phrase) is given the key.
    fn rendezvous_blob(&mut self, mailbox: &str, blob: &SealedBlob, now: i64) {
        let Some(k0) = self.sync.as_ref().and_then(|s| s.first_key.clone()) else {
            return;
        };
        let Some(payload) = SelfBox::current(&k0, now)
            .ok()
            .and_then(|boxes| boxes.into_iter().find(|b| b.label == mailbox))
            .and_then(|b| b.open(blob))
        else {
            return;
        };
        let Some((sign, dh)) = self.account_public() else {
            return;
        };
        let Some(text) = payload.get("list").and_then(Value::as_str) else {
            return;
        };
        let Ok(list) = DeviceList::from_json(text) else {
            return;
        };
        if list.verify(&sign, &dh).is_err() {
            return;
        }
        let author = payload
            .get("device")
            .and_then(Value::as_str)
            .and_then(|d| list.get(d));
        if !author.is_some_and(|d| d.active() && signed_by(blob, d)) {
            return;
        }
        let Some(device) = payload.get("device").and_then(Value::as_str) else {
            return;
        };
        if self.device_id.as_deref() == Some(device) {
            return;
        }
        self.note_device_seen(device);
        let learned = self.learn_list(&list, text);
        if self.removed_here() {
            return;
        }
        if learned {
            let Some(ours) = self.device_list.clone() else {
                return;
            };
            let message = self.sync_key_message(&ours);
            let own = self.device_id.clone().unwrap_or_default();
            let others: Vec<_> = ours.active().filter(|d| d.id != own).cloned().collect();
            for d in others {
                self.send_to_device(&d, &message);
            }
        }
    }

    /// A blob arrived on our self-mailbox.
    pub(super) fn sync_blob(&mut self, mailbox: &str, blob: &SealedBlob) {
        let now = self.now();
        if self.sync.as_ref().and_then(|s| s.inbox.as_deref()) == Some(mailbox) {
            self.inbox_blob(blob);
            return;
        }
        if !self.internet_sync_allowed {
            return;
        }
        if self.rendezvous_labels(now).iter().any(|l| l == mailbox) {
            self.rendezvous_blob(mailbox, blob, now);
            return;
        }
        let Some(key) = self.sync.as_ref().and_then(|s| s.key.clone()) else {
            return;
        };
        let Ok(boxes) = SelfBox::current(&key, now) else {
            return;
        };
        let Some(payload) = boxes
            .iter()
            .find(|b| b.label == mailbox)
            .and_then(|b| b.open(blob))
        else {
            return;
        };
        // The author's device list, checked against the account's keys, and the post signed by that device in it.
        let Some((sign, dh)) = self.account_public() else {
            return;
        };
        let Some(text) = payload.get("list").and_then(Value::as_str) else {
            return;
        };
        let Ok(list) = DeviceList::from_json(text) else {
            return;
        };
        if list.verify(&sign, &dh).is_err() {
            return;
        }
        let author = payload
            .get("device")
            .and_then(Value::as_str)
            .and_then(|d| list.get(d));
        if !author.is_some_and(|d| d.active() && signed_by(blob, d)) {
            return;
        }
        let Some(device) = payload.get("device").and_then(Value::as_str) else {
            return;
        };
        if self.device_id.as_deref() == Some(device) {
            return;
        }
        self.note_device_seen(device);
        let learned = self.learn_list(&list, text);
        // A historically valid signed list is not proof that its author
        // remains active on the newer list we have since accepted.
        if self.removed_here()
            || self
                .device_list
                .as_ref()
                .and_then(|l| l.get(device))
                .is_some_and(|d| !d.active())
        {
            return;
        }
        if learned {
            // A device we did not know: tell it about us, so it starts posting what it writes, and give it our history.
            self.backfill();
            self.record();
            self.post_hello();
        }
        match payload.get("t").and_then(Value::as_str) {
            Some("hello") => {
                let Some(theirs) = payload
                    .get("summary")
                    .and_then(|s| serde_json::from_value::<Summary>(s.clone()).ok())
                else {
                    return;
                };
                let issued = payload.get("sent_at").and_then(Value::as_i64);
                let sent_at =
                    issued.filter(|at| *at >= 0 && *at <= now.saturating_add(MANUAL_CHECK_MS));
                let reply = self
                    .device_id
                    .as_deref()
                    .and_then(|id| payload.get("replies")?.get(id)?.as_str());
                self.remember_sync_summary(
                    device,
                    &theirs,
                    sent_at,
                    reply,
                    payload.get("replies").is_some(),
                );
                self.remember_media_report(
                    device,
                    payload
                        .get("media")
                        .and_then(|value| serde_json::from_value(value.clone()).ok()),
                    sent_at,
                );
                if payload.get("check").and_then(Value::as_bool) == Some(true)
                    && issued
                        .is_some_and(|at| at >= 0 && now.abs_diff(at) <= CHECK_CLOCK_TOLERANCE_MS)
                {
                    if let Some(sync) = self.sync.as_mut() {
                        if let Some(id) = payload
                            .get("request_id")
                            .and_then(Value::as_str)
                            .filter(|id| id.len() == 32)
                            .filter(|id| {
                                // A relay replay repeats the same hello (same `sent_at`); the deliberate retry of a
                                // check whose answer was lost carries a newer one and must be answered again.
                                sync.answered_checks.get(device).is_none_or(|(seen, at)| {
                                    seen != *id || issued.is_some_and(|now_at| now_at > *at)
                                })
                            })
                        {
                            sync.answered_checks.insert(
                                device.to_owned(),
                                (id.to_owned(), issued.unwrap_or_default()),
                            );
                            sync.replies.insert(device.to_owned(), id.to_owned());
                            let due = now.max(sync.last_hello.saturating_add(HELLO_AFTER_PUT_MS));
                            sync.hello_due_at =
                                Some(sync.hello_due_at.map_or(due, |at| at.min(due)));
                        }
                    }
                }
                // A relay drain can include both an old summary and that device's current one.
                // Answer once on the next tick, after all summaries in the drain have arrived.
                if let Some(sync) = self.sync.as_mut() {
                    sync.pending_answers.insert(device.to_owned(), theirs);
                }
            }
            Some("entries") => {
                let entries: Vec<Entry> = payload
                    .get("entries")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                self.take_entries(entries, now);
            }
            _ => {}
        }
    }

    /// Channels joined before they travelled with the account: put in the log once, so the account's other devices (a laptop
    /// linked long ago) get them too.
    pub(super) fn backfill_channels(&mut self) {
        const KEY: &str = "sync.backfilled.channels";
        if matches!(self.ports.storage.kv(KEY), Ok(Some(_))) {
            return;
        }
        let names: Vec<String> = self.channels.keys().cloned().collect();
        let Ok(value) = serde_json::to_vec(&names) else {
            return;
        };
        let _ = self.recorder.push_and_mark(
            vec![StorageOp::SetKv {
                key: super::KV_CHANNELS.into(),
                value,
            }],
            KEY,
            b"1".to_vec(),
        );
    }

    /// Puts what this install held before sync into its log, once: contacts, groups, messages (newest first), their
    /// reactions, deletions and read marks. Runs when another device of the account first shows up, so that device
    /// gets the whole history, not only what changes from now on.
    pub(super) fn backfill(&mut self) {
        if matches!(self.ports.storage.kv(KV_BACKFILLED), Ok(Some(_))) {
            return;
        }
        let mut ops: Vec<StorageOp> = self
            .contacts
            .values()
            .map(|c| StorageOp::PutContact(c.stored.clone()))
            .collect();
        match self.ports.storage.kv(super::KV_GROUPS) {
            Ok(Some(value)) => {
                if let Some(s) = self.sync.as_mut() {
                    s.group_sent.clear();
                }
                ops.push(StorageOp::SetKv {
                    key: super::KV_GROUPS.into(),
                    value,
                });
            }
            Ok(None) => {}
            Err(_) => return,
        }
        let Ok(mut rows) = self.all_rows() else {
            self.diag(
                "error",
                "initial sync history could not be read",
                "will retry instead of marking complete",
            );
            return;
        };
        rows.sort_by_key(|m| std::cmp::Reverse(m.message.client_created_at));
        for m in rows {
            let id = m.message.message_id.clone();
            ops.push(StorageOp::InsertMessage(m.clone()));
            if self.deleted.contains(&id) {
                ops.push(StorageOp::Tombstone(id.clone()));
            }
            if m.message.read_at.is_some() {
                ops.push(StorageOp::SetDelivery {
                    id: id.clone(),
                    state: m.message.delivery_state,
                    read_at: m.message.read_at,
                });
            }
            for (uid, emoji) in self.reactions.get(&id).into_iter().flatten() {
                ops.push(StorageOp::SetReaction {
                    message_id: id.clone(),
                    uid: uid.clone(),
                    emoji: Some(emoji.clone()),
                });
            }
        }
        if let Ok(list) =
            serde_json::to_vec(&self.muted.iter().map(UserId::as_str).collect::<Vec<_>>())
        {
            ops.push(StorageOp::SetKv {
                key: super::social::KV_MUTED.into(),
                value: list,
            });
        }
        let p = &self.prefs;
        for (key, value) in [
            (super::prefs::KV_PINS, serde_json::json!(p.pins)),
            (super::prefs::KV_ARCHIVED, serde_json::json!(p.archived)),
            (super::prefs::KV_MUTE_UNTIL, serde_json::json!(p.mute_until)),
            (super::prefs::KV_QUIET, serde_json::json!(p.quiet)),
            (super::prefs::KV_SECURE, serde_json::json!(p.secure_screen)),
            (super::prefs::KV_SILENT, serde_json::json!(p.silent_chats)),
        ] {
            ops.push(StorageOp::SetKv {
                key: format!("{key}.v1"),
                value: serde_json::to_vec(&value).unwrap_or_default(),
            });
        }
        // A long history goes into the log a slice at a time, each recorded before the next: pushed at once it went
        // over the queue's limit, was refused without a word and the new device got no history at all. The history is
        // only marked as done with the last slice, so a failure part-way starts again next time.
        const SLICE: usize = 5_000;
        while ops.len() > SLICE {
            let rest = ops.split_off(SLICE);
            let slice = std::mem::replace(&mut ops, rest);
            if self
                .recorder
                .push_and_mark(slice, KV_BACKFILL_PARTIAL, b"1".to_vec())
                .is_err()
            {
                return;
            }
            self.record();
        }
        let _ = self
            .recorder
            .push_and_mark(ops, KV_BACKFILLED, b"1".to_vec());
    }

    /// Upgrade older account-key installs by putting their current roster into the sync log once.
    pub(super) fn backfill_contacts(&mut self) {
        if self.identity.is_none()
            || self.sync.is_none()
            || matches!(self.ports.storage.kv(KV_CONTACTS_BACKFILLED), Ok(Some(_)))
        {
            return;
        }
        let ops = self
            .contacts
            .values()
            .map(|c| StorageOp::PutContact(c.stored.clone()))
            .collect();
        let _ = self
            .recorder
            .push_and_mark(ops, KV_CONTACTS_BACKFILLED, b"1".to_vec());
    }

    /// Marks this install as joining an account that already exists (restored from the recovery phrase).
    pub(super) fn mark_joined(&mut self) {
        let _ = self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_JOINED.into(),
            value: b"1".to_vec(),
        }]);
    }

    /// Another device's copy of the account's device list (already checked against the account's keys). A newer
    /// list that extends ours replaces it; two lists that fork (an install restored from the recovery phrase started
    /// its own) are merged and signed by a device holding the account key. Returns whether a device we did not know
    /// appeared.
    fn learn_list(&mut self, list: &DeviceList, text: &str) -> bool {
        let Some((sign, dh)) = self.account_public() else {
            return false;
        };
        let Some(current) = self.device_list.clone() else {
            return false;
        };
        // The same devices, signed separately (two holders of the account key merged at once): both sides keep the same
        // one, chosen without signing anything new, so merges never go back and forth.
        let same_devices = |a: &DeviceList, b: &DeviceList| {
            let key = |l: &DeviceList| {
                let mut v: Vec<(String, Option<i64>)> = l
                    .devices
                    .iter()
                    .map(|d| (d.id.clone(), d.removed_at))
                    .collect();
                v.sort();
                v
            };
            key(a) == key(b)
        };
        let next = if current.accepts(list, &sign, &dh).is_ok() {
            Some(list.clone())
        } else if list.accepts(&current, &sign, &dh).is_ok() || list == &current {
            None
        } else if same_devices(list, &current) {
            (list.version > current.version
                || (list.version == current.version && list.sig < current.sig))
                .then(|| list.clone())
        } else if let Some(merged) = self
            .identity
            .as_ref()
            .and_then(|a| current.merged(list, a).ok())
        {
            Some(merged)
        } else {
            // A fork this device cannot sign a merge for: trust its devices until a holder of the account key does.
            if let Some(s) = self.sync.as_mut() {
                s.replica.vouch(list);
                // Every post of that device carries the same list: kept once, not once per post (the saved copy grew
                // with every hello until a holder of the account key merged the two).
                if !s.lists.iter().any(|l| l == text) {
                    s.lists.push(text.to_owned());
                    let value = serde_json::to_vec(&s.lists).unwrap_or_default();
                    let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                        key: KV_LISTS.into(),
                        value,
                    }]);
                }
            }
            None
        };
        let own = self.device_id.clone().unwrap_or_default();
        let before: BTreeSet<String> = self
            .sync
            .as_ref()
            .map(|s| s.others.clone())
            .unwrap_or_default();
        if let Some(next) = next {
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: super::devices::KV_DEVICE_LIST.into(),
                value: next.to_json().into_bytes(),
            }]);
            if let Some(s) = self.sync.as_mut() {
                s.devices_changed(&next);
            }
            self.device_list = Some(next);
        }
        if let Some(s) = self.sync.as_mut() {
            s.others
                .extend(list.active().map(|d| d.id.clone()).filter(|d| d != &own));
            if let Some(current) = self.device_list.as_ref() {
                s.others
                    .retain(|d| current.get(d).is_none_or(|entry| entry.active()));
            }
            return s.others.len() > before.len();
        }
        false
    }

    /* ---------------------------------------------------------------- the device inbox (handing over the sync key) */

    /// Listens on this device's inbox, and (a device without the sync key) asks the other devices for it.
    fn tick_inbox(&mut self, now: i64) {
        let Some(own) = self.device_id.clone() else {
            return;
        };
        let label = device_inbox(&own);
        if self
            .sync
            .as_ref()
            .is_some_and(|s| s.inbox.as_deref() != Some(label.as_str()))
            && self.ports.transport.signal_subscribe(&label).is_ok()
        {
            if let Some(s) = self.sync.as_mut() {
                s.inbox = Some(label);
            }
        }
        let waiting = self.waiting_for_key();
        let asking = self
            .sync
            .as_ref()
            .is_some_and(|s| (s.key.is_none() || waiting) && now - s.last_ask >= ASK_KEY_EVERY_MS);
        if !asking {
            return;
        }
        let (Some(list), Some(s)) = (self.device_list.clone(), self.sync.as_mut()) else {
            return;
        };
        s.last_ask = now;
        let payload = json!({ "t": "need-key", "list": list.to_json() });
        for d in list.active().filter(|d| d.id != own) {
            self.put_to_device(d, &payload);
        }
    }

    /// Something for one other device of ours: over a direct link when there is one, and sealed to its inbox.
    pub(super) fn send_to_device(
        &mut self,
        to: &privcord_crypto::devices::DeviceEntry,
        payload: &Value,
    ) {
        if let Some(addr) = self
            .uid
            .as_ref()
            .and_then(|u| UserId::new(format!("{u}.{}", to.id)).ok())
        {
            if self.peers.get(&addr).is_some_and(super::Peer::ready) {
                self.send_secure(
                    &addr,
                    &json!({ "v": 1, "kind": "sync", "t": "inbox", "payload": payload }),
                );
            }
        }
        if self.ports.transport.signal_available() {
            self.put_to_device(to, payload);
        }
    }

    fn put_to_device(&mut self, to: &privcord_crypto::devices::DeviceEntry, payload: &Value) {
        let Some(s) = self.sync.as_ref() else { return };
        let Ok(blob) = seal_to_device(&s.device, to, payload, &mut *self.ports.entropy) else {
            return;
        };
        let _ = self.ports.transport.signal_put(
            &device_inbox(&to.id),
            &blob.encode(),
            PutKind::Msg,
            RELAY_TTL_SEC,
        );
    }

    /// Something another device of this account sealed to this device.
    fn inbox_blob(&mut self, blob: &SealedBlob) {
        let (Some(list), Some(own)) = (self.device_list.clone(), self.device_id.clone()) else {
            return;
        };
        let Some(own_entry) = list.get(&own).cloned() else {
            return;
        };
        // The sender is a device of the account's list (by the id its keys give it).
        let sender = list.active().find(|d| {
            privcord_crypto::identity::uid_from_keys(&d.sign, &d.dh)
                .is_ok_and(|u| u.as_str() == blob.from)
        });
        let Some(sender) = sender.cloned() else {
            return;
        };
        let Some(payload) = self
            .sync
            .as_ref()
            .and_then(|s| open_from_device(blob, &s.device, &own_entry, &sender))
        else {
            return;
        };
        self.device_message(&sender, &payload);
    }

    /// Something another device of ours sent this one (sealed to its inbox, or over a direct link with it).
    fn device_message(&mut self, sender: &privcord_crypto::devices::DeviceEntry, payload: &Value) {
        // A list it carries (signed by the account) is learned first: a removal, or a device added since.
        let carried = payload
            .get("list")
            .and_then(Value::as_str)
            .and_then(|t| DeviceList::from_json(t).ok().map(|l| (l, t.to_owned())));
        if let (Some((list, text)), Some((sign, dh))) = (&carried, self.account_public()) {
            if list.verify(&sign, &dh).is_ok() {
                self.learn_list(list, text);
            }
        }
        // The revocation is actionable before handling any further mailbox
        // requests, including media wants and key handovers.
        if self.removed_here() {
            return;
        }
        // Still on the list, by what we know now.
        if !self
            .device_list
            .as_ref()
            .and_then(|l| l.get(&sender.id))
            .is_some_and(privcord_crypto::devices::DeviceEntry::active)
        {
            return;
        }
        match payload.get("t").and_then(Value::as_str) {
            Some("need-key") => {
                let Some(list) = self.device_list.clone() else {
                    return;
                };
                let reply = self.sync_key_message(&list);
                if !reply.is_null() {
                    self.send_to_device(sender, &reply);
                }
            }
            Some("sync-key") => self.offered_key(payload),
            Some("media-want") => self.on_media_want_relay(sender, payload),
            Some("media-have") => self.on_media_have(payload),
            // The account removed this device: everything on it is erased (the tick does it once the list says so; the
            // list came with this message and was learned above).
            Some("wipe") => {}
            _ => {}
        }
    }

    /// A sync key from another device of ours. The first key (version 0) is the one derived from the account key and
    /// is taken while this device has none; every later key must carry the account's signature, so a device cannot
    /// hand out a key of its own. A newer version replaces ours; two different keys of the same version (two installs
    /// holding the account key replaced it at once) settle on the one with the lower hash.
    fn offered_key(&mut self, payload: &Value) {
        let version = payload
            .get("v")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());
        let bytes = payload
            .get("key")
            .and_then(Value::as_str)
            .and_then(privcord_domain::codec::decode);
        let Some(key) = version
            .zip(bytes)
            .and_then(|(v, b)| SyncKey::from_bytes(v, &b))
        else {
            return;
        };
        let sig = payload
            .get("sig")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if key.version > 0 {
            let Some((account, _)) = self.account_public() else {
                return;
            };
            let mut body = key_body(&key);
            if let (Some(s), Some(o)) = (&sig, body.as_object_mut()) {
                o.insert("accountSig".into(), json!(s));
            }
            if !privcord_crypto::synclog::ruling_valid(&body, &account) {
                return;
            }
        }
        let k0 = payload
            .get("k0")
            .and_then(Value::as_str)
            .and_then(privcord_domain::codec::decode)
            .and_then(|b| SyncKey::from_bytes(0, &b));
        if let Some(k0) = k0 {
            if self.sync.as_ref().is_some_and(|s| s.first_key.is_none()) {
                let value =
                    json!({ "v": 0, "key": privcord_domain::codec::encode(&k0.to_bytes()) });
                if self
                    .ports
                    .storage
                    .apply(&[StorageOp::SetKv {
                        key: KV_FIRST_KEY.into(),
                        value: value.to_string().into_bytes(),
                    }])
                    .is_ok()
                {
                    if let Some(s) = self.sync.as_mut() {
                        s.first_key = Some(k0);
                    }
                }
            }
        }
        let hash = |k: &SyncKey| privcord_crypto::kdf::sha256_hex(&k.to_bytes());
        let take = self.sync.as_ref().is_some_and(|s| match &s.key {
            None => true,
            Some(cur) => {
                cur.version < key.version || (cur.version == key.version && hash(&key) < hash(cur))
            }
        });
        if take {
            let _ = self.take_sync_key(key, sig);
        }
    }

    fn flush_sync_answers(&mut self, now: i64) {
        let Some(s) = self.sync.as_mut() else { return };
        let mut due = Vec::new();
        s.pending_answers.retain(|device, summary| {
            let active = self
                .device_list
                .as_ref()
                .and_then(|list| list.get(device))
                .is_some_and(|entry| entry.active());
            if !active {
                return false;
            }
            if s.last_answer
                .get(device)
                .is_none_or(|at| now.saturating_sub(*at) >= ANSWER_GAP_MS)
            {
                due.push((device.clone(), summary.clone()));
                return false;
            }
            true
        });
        for (device, summary) in due {
            self.answer_hello(&device, &summary, now);
        }
    }

    /// Another device said how far it has each log: send what it lacks, and ask for what we lack.
    fn answer_hello(&mut self, device: &str, theirs: &Summary, now: i64) {
        let Some(s) = self.sync.as_ref() else { return };
        let needs = s.replica.needs_base(theirs).map(Snapshot::id);
        let missing = s.replica.missing_for(theirs, ANSWER_MAX);
        let ours = s.replica.summary();
        let behind = theirs
            .iter()
            .any(|(k, v)| ours.get(k).copied().unwrap_or(0) < *v);
        if !missing.is_empty() {
            let full_batch = missing.len() == ANSWER_MAX;
            let count = missing.len();
            let posted = self.post_entries(missing);
            self.diag(
                "sync",
                if posted {
                    "queued catch-up entries"
                } else {
                    "catch-up send will retry"
                },
                &format!("entries={count}"),
            );
            if let Some(s) = self.sync.as_mut() {
                // Back off even if the transport rejected the send, then retry with this summary.
                s.last_answer.insert(device.to_owned(), now);
                if posted {
                    s.pending_answers.remove(device);
                    if full_batch {
                        s.hello_due_at.get_or_insert(now + HELLO_AFTER_PUT_MS);
                    }
                } else {
                    s.pending_answers.insert(device.to_owned(), theirs.clone());
                }
            }
        }
        if behind
            && self
                .sync
                .as_ref()
                .is_some_and(|s| now.saturating_sub(s.last_hello) >= HELLO_AFTER_PUT_MS)
        {
            self.post_hello();
        }
        if let Some(id) = needs {
            self.offer_base(&id);
        }
    }

    /// Entries from another device (or echoes of ours): through the merge rules, then into storage.
    pub(super) fn take_entries(&mut self, entries: Vec<Entry>, now: i64) {
        let own = self.device_id.clone().unwrap_or_default();
        if let Some(s) = self.sync.as_mut() {
            for e in entries {
                // Held-back entries are applied when their gap fills; a refused one is simply dropped.
                let _ = s.replica.receive(e, now);
            }
        }
        let Some(s) = self.sync.as_mut() else { return };
        s.projection_pending = true;
        if s.snapshot_pending {
            return;
        }
        // Only advance the persisted and advertised cursor after the chat changes are durable.
        let stored = match self.ports.storage.kv(KV_INDEX) {
            Ok(stored) => stored,
            Err(_) => {
                self.sync_storage_status(false);
                return;
            }
        };
        let stored: Summary = stored
            .as_deref()
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();
        let new_entries = s.replica.missing_for(&stored, usize::MAX);
        let latest = s.replica.summary();
        let applied: Vec<Entry> = new_entries
            .iter()
            .filter(|e| e.device != own)
            .cloned()
            .collect();
        if !self.apply_entries(&applied) {
            self.sync_storage_status(false);
            return;
        }
        if !new_entries.is_empty() || latest != stored {
            let mut keep: Vec<StorageOp> = new_entries
                .iter()
                .map(|e| StorageOp::SetKv {
                    key: entry_key(&e.device, e.series, e.seq),
                    value: serde_json::to_vec(e).unwrap_or_default(),
                })
                .collect();
            keep.push(StorageOp::SetKv {
                key: KV_INDEX.into(),
                value: serde_json::to_vec(&latest).unwrap_or_default(),
            });
            if self.ports.storage.apply(&keep).is_err() {
                self.sync_storage_status(false);
                return;
            }
        }
        if let Some(s) = self.sync.as_mut() {
            s.projection_pending = false;
            if !applied.is_empty() {
                s.quick_hellos = 0;
                // The other device can confirm convergence only after our durable cursor is advertised.
                s.hello_due_at.get_or_insert(now + HELLO_AFTER_PUT_MS);
            }
        }
        if !applied.is_empty() {
            self.diag(
                "sync",
                "saved linked-device history",
                &format!("entries={}", applied.len()),
            );
        }
        self.sync_storage_status(true);
    }

    pub(super) fn synced_message_removed(&self, id: &MessageId) -> bool {
        self.sync.as_ref().is_some_and(|sync| {
            let state = sync.replica.state();
            state.is_deleted(id.as_str()) || state.is_hidden(id.as_str())
        })
    }

    /// Writes other devices' entries into storage, without recording them again.
    pub(super) fn apply_entries(&mut self, entries: &[Entry]) -> bool {
        self.project_sync_changes(entries, &[])
    }

    /// Messages of the sync log that could not go into chat history when they came (another device's history can
    /// bring a message before its friend or group), in the conversations of the friends and groups these entries bring.
    fn late_messages(&self, entries: &[Entry], unplaced: &BTreeSet<String>) -> Vec<Value> {
        let convs: BTreeSet<&str> = entries
            .iter()
            .filter_map(|e| match e.kind.as_str() {
                KIND_CONTACT => e.body.get("uid").and_then(Value::as_str),
                KIND_GROUP => e.body.get("id").and_then(Value::as_str),
                _ => None,
            })
            .collect();
        let Some(sync) = self
            .sync
            .as_ref()
            .filter(|_| !convs.is_empty() && !unplaced.is_empty())
        else {
            return Vec::new();
        };
        sync.replica
            .state()
            .message_bodies()
            .filter(|(id, body)| {
                unplaced.contains(id.as_str())
                    && body
                        .get("conv")
                        .and_then(Value::as_str)
                        .is_some_and(|c| convs.contains(c))
            })
            .map(|(_, body)| body)
            .collect()
    }

    fn project_sync_changes(&mut self, entries: &[Entry], saved: &[Value]) -> bool {
        if entries.is_empty() && saved.is_empty() {
            return true;
        }
        let Some(own) = self.uid.clone() else {
            return false;
        };
        let mut messages = Vec::new();
        let mut contact_uids = BTreeSet::new();
        let mut contacts = Vec::new();
        let mut deleted_contacts = Vec::new();
        let mut touched: BTreeSet<String> = BTreeSet::new();
        // Messages written by a device without the account key.
        let mut by_device = std::collections::BTreeMap::new();
        // File messages whose bytes come separately.
        let mut with_media: Vec<Value> = Vec::new();
        let mut muted: Option<Value> = None;
        let mut pref_settings: BTreeSet<String> = BTreeSet::new();
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        let mut synced_groups: Vec<String> = Vec::new();
        let mut unplaced: BTreeSet<String> = match self.ports.storage.kv(KV_UNPLACED) {
            Ok(None) => BTreeSet::new(),
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(ids) => ids,
                Err(_) => {
                    self.sync_storage_status(false);
                    return false;
                }
            },
            Err(_) => {
                self.sync_storage_status(false);
                return false;
            }
        };
        let late = self.late_messages(entries, &unplaced);
        for (kind, body) in entries
            .iter()
            .map(|entry| (entry.kind.as_str(), &entry.body))
            .chain(saved.iter().chain(&late).map(|body| (kind::MESSAGE, body)))
        {
            match kind {
                kind::MESSAGE => {
                    if let Some(id) = body.get("id").and_then(Value::as_str) {
                        touched.insert(id.to_owned());
                        if self.sync.as_ref().is_some_and(|sync| {
                            let state = sync.replica.state();
                            state.is_hidden(id) || state.is_deleted(id)
                        }) {
                            continue;
                        }
                        if body.get(FIELD_HELP).and_then(Value::as_bool) == Some(true) {
                            by_device.insert(
                                id.to_owned(),
                                body.get("deliveryExpiresAt").and_then(Value::as_i64),
                            );
                        }
                    }
                    if body.get("media").is_some() || body.get("mediabig").is_some() {
                        with_media.push(body.clone());
                    }
                    messages.push(body.clone());
                }
                kind::DELETE | kind::HIDE | kind::REACT => {
                    if let Some(id) = body.get("target").and_then(Value::as_str) {
                        touched.insert(id.to_owned());
                    }
                }
                KIND_CONTACT | kind::CONTACT_REMOVE => {
                    if let Some(uid) = body.get("uid").and_then(Value::as_str) {
                        contact_uids.insert(uid.to_owned());
                    }
                }
                KIND_GROUP => {
                    if let (Some(id), Some(events)) = (
                        body.get("id").and_then(Value::as_str),
                        body.get("events").and_then(Value::as_array),
                    ) {
                        groups
                            .entry(id.to_owned())
                            .or_default()
                            .extend(events.iter().cloned());
                    }
                }
                kind::SEEN | kind::TICK => {
                    if let Some(id) = body.get("target").and_then(Value::as_str) {
                        touched.insert(id.to_owned());
                    }
                }
                kind::SETTING
                    if body
                        .get("key")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k.starts_with(super::prefs::PREFIX)) =>
                {
                    if let Some(k) = body.get("key").and_then(Value::as_str) {
                        pref_settings.insert(k.to_owned());
                    }
                }
                kind::SETTING if body.get("key").and_then(Value::as_str) == Some(SETTING_MUTED) => {
                    muted = self
                        .sync
                        .as_ref()
                        .and_then(|s| s.replica.state().setting(SETTING_MUTED));
                }
                _ => {}
            }
        }
        if let Some(sync) = self.sync.as_ref() {
            let state = sync.replica.state();
            for uid in &contact_uids {
                if let Some(contact) = state.contact(uid) {
                    contacts.push(contact);
                } else if state.contact_removed(uid) {
                    if let Ok(uid) = UserId::new(uid.as_str()) {
                        deleted_contacts.push(uid);
                    }
                }
            }
        }
        let touched: BTreeSet<MessageId> = touched
            .into_iter()
            .filter_map(|id| MessageId::new(id).ok())
            .collect();
        // Contact aliases, group logs and channel membership can change which conversations exist.
        let reload = !contacts.is_empty()
            || !deleted_contacts.is_empty()
            || !groups.is_empty()
            || pref_settings.contains(super::KV_CHANNELS.trim_end_matches(".v1"));
        let refresh_muted = muted.is_some();
        self.recorder.quiet(true);
        let saved = (|| -> Result<(), StorageError> {
            let now = self.now();
            // Groups: each event is checked again and added to what this install has (never replacing it). Before the
            // messages, or a message to a group that came in the same batch was dropped as being to nobody we know.
            if !groups.is_empty() {
                let mut saved: BTreeMap<String, Vec<Value>> =
                    match self.ports.storage.kv(super::KV_GROUPS)? {
                        Some(bytes) => {
                            serde_json::from_slice(&bytes).map_err(|_| StorageError::Corrupt)?
                        }
                        None => BTreeMap::new(),
                    };
                synced_groups.extend(groups.keys().cloned());
                for (id, events) in groups {
                    let mut log = privcord_crypto::group::GroupLog::new(&id);
                    for e in saved.get(&id).into_iter().flatten().chain(events.iter()) {
                        let _ = log.add(e);
                    }
                    let all: Vec<Value> = log
                        .all()
                        .iter()
                        .map(privcord_crypto::group::GroupEvent::to_value)
                        .collect();
                    if !all.is_empty() {
                        // Only the events that came through sync count as already in the log: one a friend pushed
                        // here that `record()` has not written yet must still go in, or linked devices miss it.
                        if let Some(s) = self.sync.as_mut() {
                            s.group_sent
                                .entry(id.clone())
                                .or_default()
                                .extend(event_ids(&events));
                        }
                        saved.insert(id, all);
                    }
                }
                if let Ok(value) = serde_json::to_vec(&saved) {
                    self.ports.storage.apply(&[StorageOp::SetKv {
                        key: super::KV_GROUPS.into(),
                        value,
                    }])?;
                }
            }
            if !messages.is_empty() || !contacts.is_empty() {
                let data =
                    json!({ "v": 1, "uid": own, "contacts": contacts, "messages": messages });
                let Some((_, bundle)) = read_bundle(&data) else {
                    return Err(StorageError::Corrupt);
                };
                import(
                    &bundle,
                    Source::Sync,
                    &NoFiles,
                    &own,
                    &*self.ports.storage,
                    now,
                )
                .map_err(|privcord_import::ImportError::Storage(error)| error)?;
            }
            if !deleted_contacts.is_empty() {
                // Removing a friend erases the chat with them (`remove_contact`): on every device, not just that one.
                self.ports.storage.apply(
                    &deleted_contacts
                        .iter()
                        .flat_map(|uid| {
                            [
                                StorageOp::Erase(privcord_ports::EraseScope::Conversation(
                                    privcord_domain::ConversationId::Direct(uid.clone()),
                                )),
                                StorageOp::DeleteContact(uid.clone()),
                            ]
                        })
                        .collect::<Vec<_>>(),
                )?;
            }
            // A file message that came without a reference (written when its device was alone) is asked for by its id.
            if messages.iter().any(|m| {
                m.get("file").is_some() && m.get("media").is_none() && m.get("mediabig").is_none()
            }) {
                self.recheck_history_files();
            }
            for body in &with_media {
                if let Some(id) = body
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|i| MessageId::new(i).ok())
                {
                    self.want_media(&id, body);
                }
            }
            // Deletes and reactions, as the merged state has them, for every message these entries touched (in any
            // order: a reaction that came before its message is applied now that the message is here).
            let mut ops: Vec<StorageOp> = Vec::new();
            // Read storage once for both delivery state on our own messages and read state on touched messages.
            let mut own_rows = Vec::new();
            let mut unread = std::collections::HashMap::new();
            let mut present = BTreeSet::new();
            for row in self.ports.storage.messages_by_id(&touched)? {
                present.insert(row.message.message_id.clone());
                let message = &row.message;
                if message.read_at.is_none() {
                    unread.insert(message.message_id.clone(), message.delivery_state);
                }
                if Some(&message.sender_id) == self.uid.as_ref() {
                    own_rows.push(row);
                }
            }
            // Messages that did not go in (their friend or group is not here yet) are tried again when it comes.
            let before = unplaced.len();
            unplaced.retain(|id| {
                MessageId::new(id.as_str())
                    .is_ok_and(|id| !present.contains(&id) && !self.synced_message_removed(&id))
            });
            let mut changed = unplaced.len() != before;
            for id in messages
                .iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str))
            {
                if MessageId::new(id).is_ok_and(|id| !present.contains(&id))
                    && unplaced.len() < MAX_UNPLACED
                {
                    changed |= unplaced.insert(id.to_owned());
                }
            }
            if changed {
                ops.push(StorageOp::SetKv {
                    key: KV_UNPLACED.into(),
                    value: serde_json::to_vec(&unplaced).unwrap_or_default(),
                });
            }
            let own_state: std::collections::HashMap<MessageId, DeliveryState> = own_rows
                .iter()
                .map(|m| (m.message.message_id.clone(), m.message.delivery_state))
                .collect();
            if let Some(s) = self.sync.as_ref() {
                let state = s.replica.state();
                for mid in &touched {
                    let id = mid.as_str();
                    if state.is_hidden(id) {
                        if present.contains(mid) {
                            ops.push(StorageOp::DeleteMessage(mid.clone()));
                        }
                        continue;
                    }
                    if state.is_deleted(id) {
                        // The sync log retains the deletion even if this device never had the row.
                        if present.contains(mid) {
                            ops.push(StorageOp::Tombstone(mid.clone()));
                        }
                        continue;
                    }
                    if let (Some(level), Some(cur)) = (state.tick(id), own_state.get(mid)) {
                        // A synced receipt can arrive in the same batch as the outgoing message.
                        by_device.remove(id);
                        let seen = if level >= 2 {
                            DeliveryState::Read
                        } else {
                            DeliveryState::Delivered
                        };
                        if DeliveryState::highest(*cur, seen) != *cur {
                            ops.push(StorageOp::SetDelivery {
                                id: mid.clone(),
                                state: seen,
                                read_at: (seen == DeliveryState::Read).then_some(now),
                            });
                        }
                    }
                    if state.is_seen(id) {
                        if let Some(delivery) = unread.get(mid) {
                            ops.push(StorageOp::SetDelivery {
                                id: mid.clone(),
                                state: *delivery,
                                read_at: Some(now),
                            });
                        }
                    }
                    for (by, emoji) in state
                        .reactions_raw(id)
                        .into_iter()
                        .filter(|_| present.contains(mid))
                    {
                        if let Ok(uid) = UserId::new(by.as_str()) {
                            ops.push(StorageOp::SetReaction {
                                message_id: mid.clone(),
                                uid,
                                emoji,
                            });
                        }
                    }
                }
            }
            ops.extend(self.deliver_for_devices(&own_rows, &by_device));
            if let Some(list) = muted {
                ops.push(StorageOp::SetKv {
                    key: super::social::KV_MUTED.into(),
                    value: serde_json::to_vec(&list).unwrap_or_default(),
                });
            }
            // Preferences: the merged value of each setting that arrived (last writer wins).
            if let Some(s) = self.sync.as_ref() {
                for key in &pref_settings {
                    if let Some(v) = s.replica.state().setting(key) {
                        ops.push(StorageOp::SetKv {
                            key: format!("{key}.v1"),
                            value: serde_json::to_vec(&v).unwrap_or_default(),
                        });
                    }
                }
            }
            if !ops.is_empty() {
                self.ports.storage.apply(&ops)?;
            }
            Ok(())
        })();
        self.recorder.quiet(false);
        if saved.is_err() {
            self.sync_storage_status(false);
            return false;
        }
        // Messages another device deleted: their files are no longer fetched here.
        let removed: Vec<MessageId> = touched
            .iter()
            .filter(|m| self.synced_message_removed(m))
            .cloned()
            .collect();
        self.forget_media(&removed);
        let refreshed = if reload {
            self.reload_from_storage()
        } else {
            self.refresh_synced_messages(&touched).and_then(|()| {
                if refresh_muted {
                    self.load_muted()?;
                }
                if !pref_settings.is_empty() {
                    self.load_prefs()?;
                }
                Ok(())
            })
        };
        if refreshed.is_err() {
            self.sync_storage_status(false);
            return false;
        }
        self.sync_storage_status(true);
        // Membership learned through sync clears queued messages nobody in the group should get any more, as it does
        // when the change arrives from a friend.
        if !synced_groups.is_empty() {
            self.prune_group_outbox(synced_groups.iter());
        }
        if pref_settings
            .iter()
            .any(|key| key.starts_with(super::chat_tools::DRAFT_PREFIX))
        {
            self.hub.publish(EngineEvent::DraftsChanged);
        }
        self.hub.publish(EngineEvent::Restored);
        true
    }
}

/// The ids of these saved group events.
fn event_ids(events: &[Value]) -> BTreeSet<String> {
    events
        .iter()
        .filter_map(|e| e.get("eventId").and_then(Value::as_str).map(str::to_owned))
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod durable_queue_tests {
    use super::*;
    use privcord_ports::testing::MemoryStorage;

    #[test]
    fn queued_operations_survive_recorder_reconstruction() {
        let storage = MemoryStorage::new();
        let recorder = Recorder::new(storage.clone());
        let op = StorageOp::SetKv {
            key: super::super::social::KV_MUTED.into(),
            value: b"[]".to_vec(),
        };

        recorder.apply(std::slice::from_ref(&op)).unwrap();
        let restarted = Recorder::new(storage);
        assert_eq!(restarted.pending().unwrap(), vec![op]);
    }

    #[test]
    fn tombstones_are_serializable_in_the_durable_queue() {
        let op = StorageOp::Tombstone(MessageId::new("message-1").unwrap());
        let encoded = encode_pending(std::slice::from_ref(&op)).unwrap();
        assert_eq!(decode_pending(&encoded).unwrap(), vec![op]);
    }

    #[test]
    fn failed_sync_commit_keeps_the_pending_operations() {
        let storage = MemoryStorage::new();
        let recorder = Recorder::new(storage.clone());
        let op = StorageOp::SetKv {
            key: super::super::social::KV_MUTED.into(),
            value: b"[]".to_vec(),
        };

        recorder.apply(std::slice::from_ref(&op)).unwrap();
        storage.fail_next_applies(1);
        assert!(recorder.commit(&[], std::slice::from_ref(&op)).is_err());
        assert_eq!(recorder.pending().unwrap(), vec![op.clone()]);
        recorder.commit(&[], std::slice::from_ref(&op)).unwrap();
        assert!(recorder.pending().unwrap().is_empty());
    }
    #[test]
    fn deletions_survive_restart_and_wiping_messages_clears_the_queue() {
        let storage = MemoryStorage::new();
        let recorder = Recorder::new(storage.clone());
        let deletion = StorageOp::DeleteMessage(MessageId::new("old-message").unwrap());
        recorder.apply(std::slice::from_ref(&deletion)).unwrap();
        assert_eq!(Recorder::new(storage).pending().unwrap(), vec![deletion]);
        recorder
            .apply(&[StorageOp::Erase(privcord_ports::EraseScope::Messages)])
            .unwrap();
        assert!(recorder.pending().unwrap().is_empty());
    }
}
