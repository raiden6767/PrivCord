//! The engine's state machine. Synchronous and deterministic: every input is a method call, every effect goes out
//! through a port. The async runtime in `runtime.rs` is only a thin shell around this, which is what makes the rules
//! testable without threads, sockets or sleeps.
//!
//! Responsibilities (the PRD's services, kept as separate sections rather than one giant type):
//! identity, contacts and trust, peer lifecycle and authentication, messaging, delivery (outbox and retries),
//! state snapshots and events.

use crate::{
    api::{ContactView, DeliveryDetail, EngineEvent, GroupView, MessagePage, Snapshot},
    error::ErrorCode,
    events::{EventHub, EventStream},
};
use privcord_crypto::{
    card::{Contact, ContactCard},
    channel::{derive_channel, open_channel_message, seal_channel_message, ChannelKeys},
    group::Role,
    group_coordinator::{
        GroupCoordinator, GroupError, GroupFrame, GroupMessage, GroupResult, MessageVerdict, Who,
    },
    identity::{Identity, StoredSecrets},
    peer_auth::{Expected, PeerAuth},
    pq_channel::{PqChannel, PqData, PqHello, PqKem},
    rng::Entropy,
    safety::derive_safety_number,
    secure_channel::{Data, Hello, SecureChannel},
    CryptoError,
};
use privcord_domain::{
    blob::{PublicJwk, SealedBlob},
    signaling::PutKind,
};
use privcord_domain::{
    channel::{location_channel_code, normalize_channel_name},
    files::{file_chunks, AssembleResult, BeginOutcome, FileAssembler, FileChunk, FileOffer},
    limits::{MAX_STORED_FILE_BYTES, PROTOCOL_VERSION},
    link_policy::{
        due_links, is_initiator, LinkInfo, LivenessMonitor, LivenessTick, PendingGroupBuffer,
        MAX_CONNECTING, MAX_LINKS, PING_INTERVAL_MS,
    },
    mesh::{MeshNode, Outgoing as MeshOutgoing},
    message::{
        declined_frame, parse_declined_frame, ChatMessage, DeclineReason, DeliveryState,
        MessageKind, ReplyRef, TransportKind,
    },
    privacy::{accepts_direct, can_start_direct, ContactTrust},
    state::{ConnectionEvent, ConnectionFailure, ConnectionPath, ConnectionState},
    ConversationId, GroupId, MessageId, UserId,
};
use privcord_ports::{
    Clock, Notification, Notifier, OutboxEntry, SecureStore, Storage, StorageOp, StoredContact,
    StoredFile, StoredMessage, Transport,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};
use zeroize::Zeroizing;

mod backup;
mod bigmedia;
mod chat_tools;
mod devices;
mod diag;
mod filestream;
mod game;
mod health;
mod invites;
mod keys;
pub mod lan;
mod legacy_groups;
mod linking;
mod media;
mod message_store;
mod prefs;
mod privacy;
mod profile;
mod receipts;
mod removal;
mod resume;
mod scheduled;
mod signaling;
mod snapshots;
mod social;
mod sync;

pub use backup::RestoreSummary;
pub use prefs::{Prefs, QuietHours, MUTE_FOREVER};
pub use scheduled::{QuickTime, Scheduled};
pub use social::SearchHit;

pub use invites::InvitePreview;

/// A frame larger than this is dropped before it is parsed (SEC-04, SEC-09).
pub const MAX_FRAME_BYTES: usize = 128 * 1024;
/// Time for the post-quantum handshake once a link is authenticated.
/// The most that files received and sent keep on one device (8 GiB); more are declined until some are deleted.
/// How often the person is told that storing something failed.
const STORAGE_TROUBLE_REPEAT_MS: i64 = 60 * 60 * 1000;

/// Room a file of `size` bytes needs while it is staged or received: its own size, an eighth over for the database's
/// overhead, and 64 MiB so the device is not left with none.
pub(crate) fn free_space_needed(size: usize) -> u64 {
    let size = size as u64;
    size.saturating_add(size / 8).saturating_add(64 << 20)
}

/// Would taking `offered` more bytes of files go past what this device keeps?
fn over_storage_cap(stored: u64, offered: usize) -> bool {
    stored.saturating_add(offered as u64) > MAX_STORED_FILE_BYTES
}

const PQ_SETUP_MS: i64 = 10_000;
/// A link that is open but whose own handshake never finishes (the other side froze, does not know us, or dropped our hello)
/// is dropped after this long, so it cannot hold one of the few dial slots for ever.
/// The shortest time between two forced retries of one friend (half a second) (see `reset_dial_backoff`).
const RESET_MIN_GAP_MS: i64 = 500;
const IDLE_RELAY_RETRY_MS: i64 = 60_000;
const LINK_HANDSHAKE_MS: i64 = 20_000;
/// Initial wait for a text delivery receipt.
pub const RETRY_AFTER_MS: i64 = 20_000;
/// Maximum pending recipient deliveries admitted by new sends on this device.
pub const MAX_OUTBOX_ENTRIES: usize = 4_096;
/// Automatic retries for a new text use one durable seven-day window.
pub const TEXT_DELIVERY_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
/// Direct text expiry uses the shared text retry window.
pub const DIRECT_TEXT_DELIVERY_WINDOW_MS: i64 = TEXT_DELIVERY_WINDOW_MS;
/// A queued file may resume or retry for up to seven days.
pub const FILE_DELIVERY_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1_000;
const MAX_TEXT_RETRY_AFTER_MS: i64 = 120_000;

/// Space repeated retries without consuming session entropy.
fn text_retry_delay(entry: &OutboxEntry) -> i64 {
    use std::hash::{DefaultHasher, Hash, Hasher};

    if entry.attempts == 0 {
        return RETRY_AFTER_MS;
    }
    let delay = (RETRY_AFTER_MS << entry.attempts.min(3)).min(MAX_TEXT_RETRY_AFTER_MS);
    let mut hash = DefaultHasher::new();
    entry.message_id.hash(&mut hash);
    entry.recipient.hash(&mut hash);
    entry.attempts.hash(&mut hash);
    let jitter = i64::try_from(hash.finish() % 1_000).unwrap_or_default();
    delay - jitter
}
/// How long a file is left to arrive (and be acknowledged) before it is sent again.
pub const FILE_RETRY_AFTER_MS: i64 = 120_000;
/// How long to wait before offering a file again to someone who was busy receiving others.
const BUSY_RETRY_MS: i64 = 8_000;
/// How long a hello that arrived early stays valid.
const EARLY_HELLO_MS: i64 = 10_000;
/// A dial request counts as in progress for this long unless the link comes up or fails sooner.
const DIAL_GRACE_MS: i64 = 8_000;
/// Sending to someone we are not linked to dials them at once, unless we tried within this long.
const RECONNECT_ON_SEND_AFTER_MS: i64 = 30_000;
const KV_DEVICE_ID: &str = "device_id";
const KV_GROUP_ONLY: &str = "settings.group_only";
const KV_ACCEPT_REQUESTS: &str = "settings.accept_requests";
pub(super) const KV_GROUPS: &str = "groups.v1";
/// The channels joined. Kept as a preference ("pref." keys travel to the account's other devices), so a channel joined on
/// the phone shows up on the laptop too. (Older installs kept it under `channels.v1`; that is read when this is not there.)
const KV_CHANNELS: &str = "pref.channels.v1";
const KV_CHANNELS_OLD: &str = "channels.v1";
const KV_CHANNEL_PEOPLE: &str = "channel.people.v1";
/// Channel authors whose names we remember at most.
const MAX_CHANNEL_PEOPLE: usize = 2000;
/// Messages kept per public channel: anyone can post there, so older ones are deleted past this. At most
/// `MAX_CHANNEL_PRUNE` go per arrival, so a store already over the cap shrinks over a few arrivals, not in one huge write.
const MAX_CHANNEL_MESSAGES: usize = 2000;
const MAX_CHANNEL_PRUNE: usize = 200;

impl From<Vec<u8>> for FileBody {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(bytes)
    }
}

/// What a file message is made of when it is queued.
#[derive(Debug)]
pub enum FileBody {
    /// The whole file, in memory (photos, voice messages, small files).
    Bytes(Vec<u8>),
    /// A file already staged in the database under `id` (see `Storage::part_write`), with its size and hash.
    Staged {
        id: MessageId,
        size: usize,
        sha256: String,
    },
}

/// Everything the engine reaches the outside world through.
pub struct Ports {
    pub storage: Arc<dyn Storage>,
    pub secure: Arc<dyn SecureStore>,
    pub transport: Arc<dyn Transport>,
    pub clock: Arc<dyn Clock>,
    pub notifier: Arc<dyn Notifier>,
    pub entropy: Box<dyn Entropy + Send>,
}

impl std::fmt::Debug for Ports {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ports(..)")
    }
}

/// How the link to a person is protected and authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSecurity {
    /// The adapter's link is not encrypted (Bluetooth): the engine authenticates with the secure-channel handshake and
    /// encrypts every frame itself.
    EngineEncrypted,
    /// The link is already encrypted (a WebRTC data channel): the engine uses the legacy peer handshake the existing apps
    /// speak and sends plain frames afterwards, so it can talk to them.
    TransportEncrypted,
    /// What the existing apps do over Bluetooth: the secure-channel handshake first, then the legacy peer handshake
    /// inside the encrypted channel, then encrypted frames.
    Layered,
}

/// A secure channel with the legacy peer handshake running inside it.
struct Layered {
    channel: SecureChannel,
    auth: PeerAuth,
    auth_sent: bool,
}

enum Session {
    Secure(Box<SecureChannel>),
    Legacy(Box<PeerAuth>),
    Layered(Box<Layered>),
}

struct Peer {
    state: ConnectionState,
    session: Option<Session>,
    path: ConnectionPath,
    /// Their "stay group-only" choice, once they have told us.
    group_only: Option<bool>,
    /// Their hello, if it arrived a moment before the adapter told us the link was up (and when).
    early_hello: Option<(Value, i64)>,
    /// Files arriving from them right now.
    files: FileAssembler,
    /// When each of those last moved (an offer or a chunk): a sender that paused or deleted one tells us nothing.
    file_seen: HashMap<MessageId, i64>,
    /// When anything last arrived on this link.
    liveness: LivenessMonitor,
    last_ping_at: i64,
    /// Dial bookkeeping for the reconnect backoff.
    attempts: u32,
    last_attempt_at: i64,
    /// Frames in a row that failed to decrypt: a link that only produces those is out of step and is restarted.
    bad_frames: u32,
    /// Connection setup: the id of the offer we are waiting to have answered, the id of the last offer they sent us (echoed
    /// in our answer), and the sender's own time on the newest offer seen from them (older ones replayed by a relay are
    /// dropped).
    offer_out: Option<String>,
    offer_out_at: i64,
    offer_in: Option<String>,
    offer_in_at: i64,
    /// Linked-play renegotiation: same bookkeeping as the first offer, kept
    /// apart so a renegotiation never disturbs the connection setup above.
    roffer_out: Option<String>,
    roffer_out_at: i64,
    roffer_in: Option<String>,
    roffer_in_at: i64,
    /// The peer said it supports linked play, and with which game crypto.
    /// Capabilities belong to the peer (their app version), so this survives
    /// a relink; the session keys in `game` do not.
    game_caps: Option<String>,
    /// Linked play with this peer was asked for and not closed or failed.
    game_wanted: bool,
    /// This link session's game channels (keyed at PQ establishment).
    game: Option<game::GameLink>,
    /// Protocol v2: the post-quantum channel inside the link. The link carries nothing else until it is ready.
    pq: Option<Box<PqChannel>>,
    /// The handshake above must be done by this time, or the link is dropped and made again.
    pq_deadline: i64,
    /// When the platform said the link was up: its own handshake (hello) must finish within `LINK_HANDSHAKE_MS`.
    linked_at: i64,
    /// Which of our addresses this link is with (how they reached us); `None` means our default (`own_address`).
    as_me: Option<UserId>,
}

impl Peer {
    fn offline() -> Self {
        Self {
            state: ConnectionState::Offline,
            session: None,
            path: ConnectionPath::Unknown,
            group_only: None,
            early_hello: None,
            files: FileAssembler::new(),
            file_seen: HashMap::new(),
            liveness: LivenessMonitor::new(0),
            last_ping_at: 0,
            attempts: 0,
            last_attempt_at: 0,
            bad_frames: 0,
            offer_out: None,
            offer_out_at: 0,
            pq: None,
            pq_deadline: 0,
            linked_at: 0,
            offer_in: None,
            offer_in_at: 0,
            roffer_out: None,
            roffer_out_at: 0,
            roffer_in: None,
            roffer_in_at: 0,
            game_caps: None,
            game_wanted: false,
            game: None,
            as_me: None,
        }
    }
    /// Ready to carry messages: the link is authenticated AND its post-quantum channel is up.
    fn ready(&self) -> bool {
        self.outer_ready() && self.pq.as_ref().is_some_and(|c| c.ready())
    }

    /// The link itself is authenticated (its own handshake is done); the post-quantum handshake runs inside it.
    fn outer_ready(&self) -> bool {
        match &self.session {
            Some(Session::Secure(c)) => c.ready(),
            Some(Session::Legacy(a)) => a.authenticated(),
            Some(Session::Layered(l)) => l.channel.ready() && l.auth.authenticated(),
            None => false,
        }
    }
}

pub struct Core {
    ports: Ports,
    identity: Option<Identity>,
    uid: Option<UserId>,
    contacts: BTreeMap<UserId, StoredContactState>,
    messages: message_store::MessageStore,
    outbox: Vec<OutboxEntry>,
    peers: HashMap<UserId, Peer>,
    group_only: bool,
    /// People from a group may ask to chat (on unless turned off).
    accept_requests: bool,
    hub: EventHub,
    shut_down: bool,
    /// Names the conversation in the legacy handshake challenge. Must equal the other app's setting ("duo" by default).
    context: String,
    /// Group logs and their rules; built once there is an identity.
    groups: Option<GroupCoordinator>,
    /// Public channels we have joined, with their derived keys.
    channels: BTreeMap<String, ChannelKeys>,
    /// Our place in the Bluetooth mesh (neighbours are anonymous radio links, not contacts).
    mesh: MeshNode,
    /// Channel (storage key) to the radio hops its latest mesh message took and who wrote it. Memory only; a direct
    /// link to the writer clears it.
    mesh_hops: BTreeMap<String, (u32, UserId)>,
    invites: invites::InviteState,
    /// Protocol v2 keys for sealed blobs (ours and our contacts').
    keys: keys::KeyState,
    legacy_groups: Vec<crate::api::LegacyGroupView>,
    /// This install's device id and the account's device list (`core/devices.rs`).
    device_id: Option<String>,
    device_list: Option<privcord_crypto::devices::DeviceList>,
    /// The sync log and self-mailbox (`core/sync.rs`), once there is an identity.
    sync: Option<sync::SyncState>,
    /// Prevent repeated sync-storage failures from flooding the diagnostic log.
    sync_storage_warning: bool,
    internet_sync_allowed: bool,
    battery_idle: bool,
    dial_relay_online: bool,
    dial_focus: Option<String>,
    /// Linking a device by QR code, while it happens (`core/linking.rs`).
    link: Option<linking::LinkState>,
    /// Files moving between the account's devices (`core/media.rs`).
    media: media::MediaState,
    /// The account's public keys (sign, agree). Every device of the account has them; only a device holding the account
    /// key also has `identity`.
    account: Option<(PublicJwk, PublicJwk)>,
    /// The storage port as wrapped by the sync recorder.
    recorder: Arc<sync::Recorder>,
    sealed: signaling::SealedState,
    /// The diagnostic log (`core/diag.rs`).
    diag: diag::DiagState,
    /// Files offered again whose receiver has not said where it is yet: (who, message) -> when to send it all.
    paused_files: BTreeSet<MessageId>,
    transfer_wifi: bool,
    transfer_wifi_only: bool,
    file_waits: std::collections::HashMap<(UserId, MessageId), i64>,
    /// Files being sent: their offers (shared by every recipient of the message).
    file_sends: std::collections::HashMap<MessageId, filestream::FileSend>,
    /// How far each recipient has got with a file, so the next window can go.
    file_streams: std::collections::HashMap<(UserId, MessageId), filestream::FileStream>,
    /// When staged files nobody is receiving any more were last swept out of the database.
    parts_swept_at: i64,
    /// When the person was last told that storing something failed.
    storage_trouble_told_at: i64,
    last_link_tick: Option<i64>,
    /// Files being staged by a caller that has not sent them yet (kept out of the sweep).
    staging: std::collections::HashMap<MessageId, i64>,
    /// Channel mailboxes we are listening on (the adapter opens the sockets).
    channel_subscribed: HashSet<String>,
    /// The name each person gave in a channel message (they are not contacts).
    channel_people: BTreeMap<UserId, String>,
    /// Group messages that arrived before we knew the group: held for a minute, then dropped.
    pending_group: PendingGroupBuffer<Value>,
    /// Everyone's reactions, per message.
    reactions: HashMap<MessageId, BTreeMap<UserId, String>>,
    /// Messages deleted for everyone (only a tombstone is kept).
    deleted: std::collections::HashSet<MessageId>,
    /// People whose channel messages we hide.
    muted: BTreeSet<UserId>,
    /// Pins, archive, mute-for-a-while and quiet hours (synced to the account's devices).
    prefs: Prefs,
    /// Minutes east of UTC, set by the app (see `set_utc_offset`).
    utc_offset_min: i32,
    /// True only while a message that came through the signaling service is being handled.
    relay_inbound: bool,
    /// Tests only: behave like an app from before device lists (accepts only account signatures, says nothing of
    /// devices), to check that such friends are still reached.
    old_version: bool,
    /// The account's list (signed by the account) removed this install: it erases itself on the next tick.
    removed_from_account: bool,
    /// The name on our invite cards.
    display_name: Option<String>,
}

struct StoredContactState {
    stored: StoredContact,
    contact: Contact,
}

impl std::fmt::Debug for Core {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Core")
            .field("uid", &self.uid)
            .field("contacts", &self.contacts.len())
            .finish_non_exhaustive()
    }
}

fn group_mention_preview(text: &str, own: Option<&UserId>) -> (String, bool) {
    let mut parts = text.split("@[");
    let mut preview = parts.next().unwrap_or_default().to_owned();
    let mut mentioned = false;
    for part in parts {
        let mention = part.split_once("](").and_then(|(name, rest)| {
            let (uid, tail) = rest.split_once(')')?;
            let valid = !name.is_empty()
                && !name.contains(['\n', '\r', ']'])
                && uid.len() == 64
                && uid
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'));
            valid.then_some((name, uid, tail))
        });
        if let Some((name, uid, tail)) = mention {
            preview.push('@');
            preview.push_str(name);
            preview.push_str(tail);
            mentioned |= own.is_some_and(|id| id.as_str() == uid);
        } else {
            preview.push_str("@[");
            preview.push_str(part);
        }
    }
    if mentioned {
        preview.insert_str(0, "Mentioned you: ");
    }
    (preview, mentioned)
}

impl Core {
    /// Load everything persisted. Corrupt or unverifiable contact records are skipped, never trusted.
    pub fn new(ports: Ports) -> Result<Self, ErrorCode> {
        Self::new_with_context(ports, "duo")
    }

    /// Like `new`, with the conversation context used by the legacy handshake (the apps' `conversationId` setting).
    pub fn new_with_context(mut ports: Ports, context: &str) -> Result<Self, ErrorCode> {
        // Every change stored from here on passes the sync recorder (core/sync.rs).
        let recorder = Arc::new(sync::Recorder::new(ports.storage.clone()));
        ports.storage = recorder.clone();
        // What the engine holds of the history in memory is sealed under a key that exists only in this process.
        let seal = Arc::new(privcord_crypto::ramseal::RamSeal::new(&mut *ports.entropy)?);
        let mut core = Self {
            ports,
            identity: None,
            uid: None,
            contacts: BTreeMap::new(),
            messages: message_store::MessageStore::new(seal),
            file_sends: std::collections::HashMap::new(),
            file_streams: std::collections::HashMap::new(),
            parts_swept_at: 0,
            storage_trouble_told_at: i64::MIN / 2,
            last_link_tick: None,
            staging: std::collections::HashMap::new(),
            outbox: Vec::new(),
            peers: HashMap::new(),
            group_only: false,
            accept_requests: true,
            hub: EventHub::default(),
            shut_down: false,
            context: context.to_owned(),
            groups: None,
            channels: BTreeMap::new(),
            mesh: MeshNode::default(),
            mesh_hops: BTreeMap::new(),
            invites: invites::InviteState::default(),
            keys: keys::KeyState::default(),
            legacy_groups: Vec::new(),
            device_id: None,
            device_list: None,
            sync: None,
            sync_storage_warning: false,
            internet_sync_allowed: true,
            battery_idle: false,
            dial_relay_online: false,
            dial_focus: None,
            link: None,
            media: media::MediaState::default(),
            account: None,
            recorder,
            sealed: signaling::SealedState::default(),
            diag: diag::DiagState::default(),
            paused_files: BTreeSet::new(),
            transfer_wifi: false,
            transfer_wifi_only: false,
            file_waits: std::collections::HashMap::new(),
            channel_subscribed: HashSet::new(),
            channel_people: BTreeMap::new(),
            pending_group: PendingGroupBuffer::default(),
            reactions: HashMap::new(),
            deleted: std::collections::HashSet::new(),
            muted: BTreeSet::new(),
            prefs: Prefs::default(),
            utc_offset_min: 0,
            relay_inbound: false,
            old_version: false,
            removed_from_account: false,
            display_name: None,
        };
        if let Some(secrets) = core.ports.secure.load_identity()? {
            let mut stored = StoredSecrets {
                sign: [0u8; 32],
                dh: [0u8; 32],
            };
            for (dst, src) in stored
                .sign
                .iter_mut()
                .chain(stored.dh.iter_mut())
                .zip(secrets.iter())
            {
                *dst = *src;
            }
            let identity = Identity::from_stored(&stored)?;
            core.uid = Some(identity.uid()?);
            core.account = Some((identity.sign_public(), identity.dh_public()));
            core.identity = Some(identity);
        } else if let Some((sign, dh)) = core.linked_account() {
            // A device linked to an account whose key is on another device.
            core.uid = Some(privcord_crypto::identity::uid_from_keys(&sign, &dh)?);
            core.account = Some((sign, dh));
        }
        core.reload_from_storage()?;
        core.hub.publish(EngineEvent::Ready);
        Ok(core)
    }

    /// Ids used to come from the ECDH key alone (protocol v1); now they come from both public keys. Data stored under an
    /// old id (ours, or a friend's whose card shows it was theirs) moves to the new one, so chats survive the change. A
    /// no-op once moved.
    fn move_legacy_ids(&mut self) -> Result<(), ErrorCode> {
        use privcord_crypto::identity::legacy_uid;
        let mut ops = Vec::new();
        if let (Some(id), Some(own)) = (self.identity.as_ref(), self.uid.clone()) {
            if let Ok(old) = legacy_uid(&id.dh_public()) {
                ops.push(StorageOp::RenameUser { from: old, to: own });
            }
        }
        for stored in self.ports.storage.contacts()? {
            let Some(card) = ContactCard::decode(&stored.card) else {
                continue;
            };
            if card.uid != stored.uid
                && legacy_uid(&card.card.dh).is_ok_and(|old| old == stored.uid)
            {
                ops.push(StorageOp::RenameUser {
                    from: stored.uid,
                    to: card.uid,
                });
            }
        }
        if !ops.is_empty() {
            self.ports.storage.apply(&ops)?;
        }
        Ok(())
    }

    /// (Re)read everything the engine keeps from storage: after start, and after a backup was restored into it.
    fn reload_from_storage(&mut self) -> Result<(), ErrorCode> {
        self.contacts.clear();
        self.messages.clear();
        self.reactions.clear();
        self.channels.clear();
        self.channel_subscribed.clear();
        self.channel_people.clear();
        self.groups = None;
        self.load_keys()?;
        self.move_legacy_ids()?;
        for stored in self.ports.storage.contacts()? {
            if let Some(contact) = ContactCard::decode(&stored.card).filter(|c| c.uid == stored.uid)
            {
                self.contacts
                    .insert(stored.uid.clone(), StoredContactState { stored, contact });
            }
        }
        self.outbox = self.ports.storage.outbox()?;
        self.repair_outbox_deadlines();
        self.messages
            .load_metadata(self.ports.storage.message_metadata()?);
        let owed: BTreeSet<_> = self
            .outbox
            .iter()
            .map(|entry| entry.message_id.clone())
            .collect();
        for row in self.ports.storage.messages_by_id(&owed)? {
            self.messages.warm(row);
        }
        for r in self.ports.storage.reactions()? {
            self.reactions
                .entry(r.message_id)
                .or_default()
                .insert(r.uid, r.emoji);
        }
        self.deleted = self.ports.storage.deleted()?.into_iter().collect();
        self.load_muted()?;
        self.load_prefs()?;
        self.load_transfer_preferences()?;
        self.group_only = self
            .ports
            .storage
            .kv(KV_GROUP_ONLY)?
            .is_some_and(|v| v == b"1");
        self.accept_requests = self
            .ports
            .storage
            .kv(KV_ACCEPT_REQUESTS)?
            .is_none_or(|v| v == b"1");
        self.ensure_devices()?;
        self.ensure_groups()?;
        let joined = match self.ports.storage.kv(KV_CHANNELS)? {
            Some(b) => Some(b),
            None => self.ports.storage.kv(KV_CHANNELS_OLD)?,
        };
        if let Some(bytes) = joined {
            if let Ok(names) = serde_json::from_slice::<Vec<String>>(&bytes) {
                for n in names {
                    if let Some(name) = normalize_channel_name(&n) {
                        self.channels.insert(name.clone(), derive_channel(&name)?);
                    }
                }
            }
        }
        if let Some(bytes) = self.ports.storage.kv(KV_CHANNEL_PEOPLE)? {
            if let Ok(list) = serde_json::from_slice::<Vec<(String, String)>>(&bytes) {
                for (u, n) in list {
                    if let Ok(uid) = UserId::new(u) {
                        self.channel_people.insert(uid, n);
                    }
                }
            }
        }
        self.display_name = self
            .ports
            .storage
            .kv(invites::KV_NAME)?
            .and_then(|b| String::from_utf8(b).ok())
            .filter(|n| !n.is_empty());
        Ok(())
    }

    fn load_muted(&mut self) -> Result<(), ErrorCode> {
        if let Some(bytes) = self.ports.storage.kv(social::KV_MUTED)? {
            if let Ok(list) = serde_json::from_slice::<Vec<String>>(&bytes) {
                self.muted = list
                    .iter()
                    .filter_map(|u| UserId::new(u.as_str()).ok())
                    .collect();
            }
        }
        Ok(())
    }

    /// Sync changes only these message IDs, so leave the rest of the in-memory history alone.
    fn refresh_synced_messages(
        &mut self,
        ids: &std::collections::BTreeSet<MessageId>,
    ) -> Result<(), ErrorCode> {
        if ids.is_empty() {
            return Ok(());
        }
        let rows = self.ports.storage.messages_by_id(ids)?;
        let outbox = self.ports.storage.outbox()?;
        let reactions = self.ports.storage.reactions()?;
        let deleted = self.ports.storage.deleted()?;
        for id in ids {
            self.messages.remove(id);
        }
        let pinned: std::collections::HashSet<_> =
            outbox.iter().map(|entry| &entry.message_id).collect();
        for row in rows {
            self.messages.insert(row, &|id| pinned.contains(id));
        }
        self.outbox = outbox;
        self.repair_outbox_deadlines();
        self.reactions.clear();
        for reaction in reactions {
            self.reactions
                .entry(reaction.message_id)
                .or_default()
                .insert(reaction.uid, reaction.emoji);
        }
        self.deleted = deleted.into_iter().collect();
        Ok(())
    }

    pub fn subscribe(&mut self) -> EventStream {
        self.hub.subscribe()
    }

    fn now(&self) -> i64 {
        self.ports.clock.now_ms()
    }

    fn require_live(&self) -> Result<(), ErrorCode> {
        if self.shut_down || self.removed_here() {
            Err(ErrorCode::ShuttingDown)
        } else {
            Ok(())
        }
    }

    /* ---------------------------------------------------------------- identity */

    pub fn own_uid(&self) -> Option<&UserId> {
        self.uid.as_ref()
    }

    fn adopt(&mut self, identity: Identity) -> Result<(), ErrorCode> {
        let s = identity.export_for_storage();
        let mut both = Zeroizing::new([0u8; 64]);
        for (dst, src) in both.iter_mut().zip(s.sign.iter().chain(s.dh.iter())) {
            *dst = *src;
        }
        self.ports.secure.save_identity(&both)?;
        self.uid = Some(identity.uid()?);
        self.account = Some((identity.sign_public(), identity.dh_public()));
        self.identity = Some(identity);
        // Data already stored (an imported or restored database) may be under this identity's v1 id: move it, and
        // read it again now that cards can be checked against our own id.
        self.reload_from_storage()?;
        // Keys belong to an identity: a new one starts with none (contacts hand theirs over on the next link).
        self.reset_keys();
        self.groups = None;
        self.ensure_groups()?;
        self.hub.publish(EngineEvent::IdentityCreated);
        Ok(())
    }

    /// A new identity from a fresh 12-word phrase. The phrase is returned once; the engine does not keep it.
    pub fn create_identity(&mut self) -> Result<Zeroizing<String>, ErrorCode> {
        self.require_live()?;
        if self.account.is_some() {
            return Err(ErrorCode::IdentityExists);
        }
        let phrase = privcord_crypto::identity::generate_recovery_phrase(&mut *self.ports.entropy)?;
        let identity = Identity::from_phrase(&phrase, "")?;
        self.adopt(identity)?;
        Ok(phrase)
    }

    /// Restore the identity a phrase always produces.
    pub fn recover_identity(&mut self, phrase: &str, passphrase: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        if self.account.is_some() {
            return Err(ErrorCode::IdentityExists);
        }
        let identity = Identity::from_phrase(phrase, passphrase).map_err(|e| match e {
            CryptoError::InvalidPhrase => ErrorCode::InvalidPhrase,
            other => other.into(),
        })?;
        self.adopt(identity)?;
        // This install joins an account that may already have a device: it says hello to it (core/sync.rs).
        self.mark_joined();
        Ok(())
    }

    fn identity(&self) -> Result<&Identity, ErrorCode> {
        self.identity.as_ref().ok_or(if self.account.is_some() {
            ErrorCode::NeedsAccountKey
        } else {
            ErrorCode::NoIdentity
        })
    }

    /// Whether this device holds the account key (a device linked by QR code does not).
    pub fn holds_account_key(&self) -> bool {
        self.identity.is_some()
    }

    /// The `DUOID1:` text to hand to a friend.
    pub fn own_card(&self, name: Option<&str>) -> Result<String, ErrorCode> {
        Ok(self.own_contact_card(name)?.encode()?)
    }

    /// The account's card as stored on a linked device: its text, and the card itself (checked against our uid).
    pub(super) fn stored_account_card(&self) -> Option<(String, ContactCard)> {
        let text =
            String::from_utf8(self.ports.storage.kv(devices::KV_ACCOUNT_CARD).ok()??).ok()?;
        let contact = ContactCard::decode(&text).filter(|c| Some(&c.uid) == self.uid.as_ref())?;
        Some((text, contact.card))
    }

    /* ---------------------------------------------------------------- contacts */

    pub fn add_contact(
        &mut self,
        card_text: &str,
        trust: ContactTrust,
    ) -> Result<UserId, ErrorCode> {
        self.add_contact_from(card_text, trust, None)
    }

    fn add_contact_from(
        &mut self,
        card_text: &str,
        trust: ContactTrust,
        introduced_by: Option<UserId>,
    ) -> Result<UserId, ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let contact = ContactCard::decode(card_text).ok_or(ErrorCode::InvalidCard)?;
        if contact.uid == own {
            return Err(ErrorCode::OwnCard);
        }
        // A card proves its signing key, not the key the uid comes from: anyone can pair someone else's uid with their
        // own signing key. A friend's keys never change (they come from the recovery phrase), so a card that would
        // replace the signing key we already hold for this uid is a forgery.
        if self
            .contacts
            .get(&contact.uid)
            .is_some_and(|c| c.contact.card.sign != contact.card.sign)
        {
            return Err(ErrorCode::InvalidCard);
        }
        // Meeting someone again never lowers trust.
        let trust = match self.contacts.get(&contact.uid) {
            Some(existing) if existing.stored.trust == ContactTrust::Verified => {
                ContactTrust::Verified
            }
            _ => trust,
        };
        // A name the person gave this friend (it differs from the one on their card) survives meeting them again.
        let name = match self.contacts.get(&contact.uid) {
            Some(e) if e.stored.name != e.contact.card.name => e.stored.name.clone(),
            _ => contact.card.name.clone(),
        };
        let stored = StoredContact {
            uid: contact.uid.clone(),
            card: card_text.trim().to_owned(),
            name,
            trust,
            checked: self
                .contacts
                .get(&contact.uid)
                .is_some_and(|c| c.stored.checked),
            introduced_by,
            created_at: self.now(),
        };
        self.ports
            .storage
            .apply(&[StorageOp::PutContact(stored.clone())])?;
        let uid = contact.uid.clone();
        let new = !self.contacts.contains_key(&uid);
        self.contacts
            .insert(uid.clone(), StoredContactState { stored, contact });
        if new {
            // Keys left from an earlier friendship (before they were forgotten on removal) must not be used again.
            self.forget_keys_of_person(&uid);
            self.hub
                .publish(EngineEvent::ContactAdded { uid: uid.clone() });
        }
        Ok(uid)
    }

    /// Mark that safety numbers were compared. Does not change trust.
    pub fn set_checked(&mut self, uid: &UserId, checked: bool) -> Result<(), ErrorCode> {
        self.require_live()?;
        let c = self
            .contacts
            .get_mut(uid)
            .ok_or(ErrorCode::UnknownContact)?;
        let mut stored = c.stored.clone();
        stored.checked = checked;
        self.ports
            .storage
            .apply(&[StorageOp::PutContact(stored.clone())])?;
        c.stored = stored;
        Ok(())
    }

    /// The 32-byte secret shared with a contact. Bluetooth uses it only to pick which advertisements to accept; it is
    /// never sent anywhere.
    pub fn ble_secret(&self, uid: &UserId) -> Result<Vec<u8>, ErrorCode> {
        // Per address: the key we use with them on this route and the key of theirs that address names (their account,
        // or one of their devices), so each pair of devices finds only each other.
        let (_, dh) = self.keys_of_address(uid).ok_or(ErrorCode::UnknownContact)?;
        let own = self.as_me(uid).ok_or(ErrorCode::NoIdentity)?;
        let key = self
            .key_for_address(&own)
            .ok_or(ErrorCode::NeedsAccountKey)?;
        Ok(key.agree(&dh)?.to_vec())
    }

    pub fn safety_number(&self, uid: &UserId) -> Result<String, ErrorCode> {
        let c = self.contacts.get(uid).ok_or(ErrorCode::UnknownContact)?;
        Ok(derive_safety_number(
            &self.account.as_ref().ok_or(ErrorCode::NoIdentity)?.0,
            &c.contact.card.sign,
        )?)
    }

    pub fn set_group_only(&mut self, value: bool) -> Result<(), ErrorCode> {
        self.require_live()?;
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_GROUP_ONLY.into(),
            value: vec![u8::from(value) + b'0'],
        }])?;
        self.group_only = value;
        let peers: Vec<UserId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.ready())
            .map(|(u, _)| u.clone())
            .collect();
        for p in peers {
            self.send_privacy(&p);
        }
        Ok(())
    }

    pub fn set_accept_requests(&mut self, value: bool) -> Result<(), ErrorCode> {
        self.require_live()?;
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_ACCEPT_REQUESTS.into(),
            value: vec![u8::from(value) + b'0'],
        }])?;
        self.accept_requests = value;
        Ok(())
    }

    fn may_start_direct(&self, uid: &UserId) -> bool {
        self.contacts.get(uid).is_some_and(|c| {
            can_start_direct(
                c.stored.trust,
                self.group_only,
                self.peers
                    .iter()
                    .filter(|(a, _)| &Self::person_of(a) == uid)
                    .find_map(|(_, p)| p.group_only),
            )
        })
    }

    /* ---------------------------------------------------------------- peers */

    fn set_state(&mut self, peer: &UserId, state: ConnectionState) {
        let p = self.peers.entry(peer.clone()).or_insert_with(Peer::offline);
        if p.state != state {
            p.state = state;
            self.hub.publish(EngineEvent::PeerStateChanged {
                peer: peer.clone(),
                state,
            });
        }
    }

    fn step(&mut self, peer: &UserId, event: ConnectionEvent) {
        let current = self
            .peers
            .get(peer)
            .map_or(ConnectionState::Offline, |p| p.state);
        if let Some(next) = current.on(event) {
            self.set_state(peer, next);
        }
    }

    /// A link to a known contact is up (the adapter reports it), protected by the engine's own channel.
    pub fn link_up(&mut self, peer: &UserId, path: ConnectionPath) -> Result<(), ErrorCode> {
        self.link_up_with(peer, path, LinkSecurity::EngineEncrypted)
    }

    /// A link is up. The engine authenticates it before trusting it, in the way `security` says.
    pub fn link_up_with(
        &mut self,
        peer: &UserId,
        path: ConnectionPath,
        security: LinkSecurity,
    ) -> Result<(), ErrorCode> {
        self.require_live()?;
        self.diag(
            "link",
            "link up (from the platform)",
            &format!("{peer} path={path:?}"),
        );
        let (sign, dh) = self
            .keys_of_address(peer)
            .ok_or(ErrorCode::UnknownContact)?;
        let person = Self::person_of(peer);
        self.mesh_hops.retain(|_, (_, who)| *who != person);
        let own = self.as_me(peer).ok_or(ErrorCode::NoIdentity)?;
        let key = self
            .key_for_address(&own)
            .and_then(devices::copy_key)
            .ok_or(ErrorCode::NoIdentity)?;
        // The other side checks a device by its own keys: its uid there is the one those keys give.
        let expected_uid = match Self::device_of(peer) {
            Some(_) => privcord_crypto::identity::uid_from_keys(&sign, &dh)?.to_string(),
            None => peer.to_string(),
        };
        // A new link replaces any older state for this person. A hello that overtook this link-up
        // report is kept across that reset: the peer sends it only once.
        let early_hello = self.peers.get_mut(peer).and_then(|p| p.early_hello.take());
        if self
            .peers
            .get(peer)
            .is_some_and(|p| p.state != ConnectionState::Offline)
        {
            self.link_down(peer);
        }
        let (session, hello) = match security {
            LinkSecurity::Layered => {
                let channel = SecureChannel::new(
                    own.as_str(),
                    peer.as_str(),
                    sign.clone(),
                    &mut *self.ports.entropy,
                )?;
                let hello = channel.hello(&key)?.to_value();
                let device = self.device_id()?;
                let expected = Expected {
                    uid: expected_uid,
                    sign,
                    dh,
                };
                let auth = PeerAuth::new(
                    &self.context,
                    &key,
                    &device,
                    expected,
                    &mut *self.ports.entropy,
                )?;
                (
                    Session::Layered(Box::new(Layered {
                        channel,
                        auth,
                        auth_sent: false,
                    })),
                    hello,
                )
            }
            LinkSecurity::EngineEncrypted => {
                let channel = SecureChannel::new(
                    own.as_str(),
                    peer.as_str(),
                    sign,
                    &mut *self.ports.entropy,
                )?;
                let hello = channel.hello(&key)?.to_value();
                (Session::Secure(Box::new(channel)), hello)
            }
            LinkSecurity::TransportEncrypted => {
                let device = self.device_id()?;
                let expected = Expected {
                    uid: expected_uid,
                    sign,
                    dh,
                };
                let auth = PeerAuth::new(
                    &self.context,
                    &key,
                    &device,
                    expected,
                    &mut *self.ports.entropy,
                )?;
                let hello = auth.hello(&key)?;
                (Session::Legacy(Box::new(auth)), hello)
            }
        };
        let linked_now = self.now();
        {
            let p = self.peers.entry(peer.clone()).or_insert_with(Peer::offline);
            p.session = Some(session);
            p.path = path;
            p.as_me = Some(own);
            p.linked_at = linked_now;
        }
        self.step(peer, ConnectionEvent::Dial);
        // The handshake travels in the clear by design: it is signed, and carries only keys and a nonce.
        if self.ports.transport.send(peer, &hello.to_string()).is_err() {
            self.fail(peer, ConnectionFailure::TransportClosed);
            return Ok(());
        }
        let now = self.now();
        let early = early_hello
            .or_else(|| self.peers.get_mut(peer).and_then(|p| p.early_hello.take()))
            .filter(|(_, at)| now - at <= EARLY_HELLO_MS);
        if let Some((hello, _)) = early {
            self.handshake_frame(peer, &hello);
        }
        Ok(())
    }

    /// A stable random id for this installation, made on first use (the legacy handshake carries one).
    fn device_id(&mut self) -> Result<String, ErrorCode> {
        if let Some(existing) = self.ports.storage.kv(KV_DEVICE_ID)? {
            if let Ok(text) = String::from_utf8(existing) {
                return Ok(text);
            }
        }
        let bytes: [u8; 16] = privcord_crypto::rng::random_array(&mut *self.ports.entropy)?;
        let id = privcord_domain::codec::hex(&bytes);
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_DEVICE_ID.into(),
            value: id.clone().into_bytes(),
        }])?;
        Ok(id)
    }

    /// The adapter lost the link. Identity and message state are untouched; only the session ends.
    pub fn link_down(&mut self, peer: &UserId) {
        self.diag("link", "link down", peer.as_str());
        let was_ready = self.peers.get(peer).is_some_and(Peer::ready);
        self.game_link_down(peer);
        self.media_link_down(peer);
        if let Some(p) = self.peers.get_mut(peer) {
            p.session = None;
            p.pq = None;
            p.early_hello = None;
        }
        self.checkpoint_files(peer);
        if let Some(p) = self.peers.get_mut(peer) {
            p.files.clear();
            p.file_seen.clear();
        }
        self.retry_files_now(peer);
        if was_ready {
            self.retry_text_after_disconnect(peer);
        }
        self.step(peer, ConnectionEvent::Closed);
        if self
            .peers
            .get(peer)
            .is_some_and(|p| matches!(p.state, ConnectionState::Connecting))
        {
            self.set_state(peer, ConnectionState::Offline);
        }
    }

    fn fail(&mut self, peer: &UserId, reason: ConnectionFailure) {
        self.diag("link", "link failed", &format!("{peer} reason={reason:?}"));
        let was_ready = self.peers.get(peer).is_some_and(Peer::ready);
        self.game_link_down(peer);
        self.media_link_down(peer);
        if let Some(p) = self.peers.get_mut(peer) {
            p.session = None;
            p.pq = None;
        }
        self.checkpoint_files(peer);
        if let Some(p) = self.peers.get_mut(peer) {
            p.files.clear();
            p.file_seen.clear();
        }
        self.retry_files_now(peer);
        if was_ready {
            self.retry_text_after_disconnect(peer);
        }
        self.step(peer, ConnectionEvent::Failed(reason));
        if !matches!(
            self.peers.get(peer).map(|p| p.state),
            Some(ConnectionState::Failed { .. })
        ) {
            self.set_state(peer, ConnectionState::Failed { reason });
        }
    }

    /// A replacement authenticated link can retry unacknowledged text immediately.
    /// Save the deadline so restarting between links does not restore the previous wait.
    fn retry_text_after_disconnect(&mut self, peer: &UserId) {
        let recipient = Self::person_of(peer);
        if self.person_ready(&recipient) {
            return;
        }
        let now = self.now();
        let mut ops = Vec::new();
        for entry in &mut self.outbox {
            if entry.recipient == recipient
                && entry.attempts > 0
                && entry.next_try_ms > now
                && self
                    .messages
                    .meta(&entry.message_id)
                    .is_some_and(|m| m.kind == MessageKind::Text)
            {
                entry.next_try_ms = now;
                ops.push(StorageOp::PutOutbox(entry.clone()));
            }
        }
        if !ops.is_empty() && self.ports.storage.apply(&ops).is_err() {
            // The pending message stays in storage and can still retry promptly in this process.
            self.diag("send", "could not save retry deadline", "");
        }
    }

    /// One frame arrived from a peer. Anything malformed, too big, unauthenticated or replayed is dropped.
    pub fn frame_received(&mut self, peer: &UserId, text: &str) {
        if self.shut_down || text.len() > MAX_FRAME_BYTES || !self.known_address(peer) {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        // A hello can overtake the adapter's own "link is up" report. Keep one for a few seconds instead of losing it.
        if self.peers.get(peer).is_none_or(|p| p.session.is_none()) {
            if matches!(
                value.get("kind").and_then(Value::as_str),
                Some("sc_hello" | "hello")
            ) {
                let now = self.now();
                self.peers
                    .entry(peer.clone())
                    .or_insert_with(Peer::offline)
                    .early_hello = Some((value, now));
            }
            return;
        }
        let outer_ready = self.peers.get(peer).is_some_and(Peer::outer_ready);
        if !outer_ready {
            self.heard_from(peer);
            self.handshake_frame(peer, &value);
            return;
        }
        let inner = match self.peers.get_mut(peer).and_then(|p| p.session.as_mut()) {
            // Engine-encrypted: decrypt and check the counter.
            Some(Session::Secure(c)) => {
                let Some(data) = Data::from_value(&value) else {
                    return;
                };
                match c.decrypt(&data) {
                    Ok(v) => v,
                    Err(_) => {
                        self.bad_frame(peer);
                        return;
                    }
                }
            }
            Some(Session::Layered(l)) => {
                let Some(data) = Data::from_value(&value) else {
                    return;
                };
                match l.channel.decrypt(&data) {
                    Ok(v) => v,
                    Err(_) => {
                        self.bad_frame(peer);
                        return;
                    }
                }
            }
            // Transport-encrypted: the frame is already plain JSON.
            Some(Session::Legacy(_)) => value,
            None => return,
        };
        // Anything that decrypted and passed the counter check is proof the other side is alive.
        if let Some(p) = self.peers.get_mut(peer) {
            p.bad_frames = 0;
        }
        self.heard_from(peer);
        self.on_inner(peer, &inner);
    }

    /// A frame inside an authenticated link: the post-quantum handshake, or a frame of the post-quantum channel.
    /// Nothing else is accepted (protocol v2 has no plain frames).
    fn on_inner(&mut self, peer: &UserId, frame: &Value) {
        match frame.get("kind").and_then(Value::as_str) {
            Some("pq_hello") => {
                let Some(hello) = PqHello::from_value(frame) else {
                    return;
                };
                let reply = match self.peers.get_mut(peer).and_then(|p| p.pq.as_mut()) {
                    Some(c) => c.on_hello(&hello, &mut *self.ports.entropy),
                    None => return,
                };
                match reply {
                    Ok(kem) => {
                        self.send_outer(peer, &kem.to_value());
                        self.pq_progress(peer);
                    }
                    Err(_) => self.pq_failed(peer),
                }
            }
            Some("pq_kem") => {
                let Some(kem) = PqKem::from_value(frame) else {
                    return;
                };
                let done = match self.peers.get_mut(peer).and_then(|p| p.pq.as_mut()) {
                    Some(c) => c.on_kem(&kem),
                    None => return,
                };
                match done {
                    Ok(()) => self.pq_progress(peer),
                    Err(_) => self.pq_failed(peer),
                }
            }
            Some("pq") => {
                let Some(data) = PqData::from_value(frame) else {
                    return;
                };
                let inner = match self.peers.get_mut(peer).and_then(|p| p.pq.as_mut()) {
                    Some(c) if c.ready() => c.decrypt(&data),
                    _ => return,
                };
                match inner {
                    // A frame inside the channel never carries another channel frame.
                    Ok(v)
                        if !matches!(
                            v.get("kind").and_then(Value::as_str),
                            Some("pq" | "pq_hello" | "pq_kem")
                        ) =>
                    {
                        self.dispatch(peer, &v)
                    }
                    Ok(_) => {}
                    Err(_) => self.bad_frame(peer),
                }
            }
            // A plain frame on a v2 link: refused.
            _ => {}
        }
    }

    /// The link is authenticated: start the post-quantum handshake inside it.
    fn start_pq(&mut self, peer: &UserId) {
        let Some(own) = self.as_me(peer) else {
            return;
        };
        let (Some(key), Some((sign, _))) = (
            self.key_for_address(&own).and_then(devices::copy_key),
            self.keys_of_address(peer),
        ) else {
            return;
        };
        let Ok(channel) =
            PqChannel::new(own.as_str(), peer.as_str(), sign, &mut *self.ports.entropy)
        else {
            self.pq_failed(peer);
            return;
        };
        let hello = channel.hello(&key).to_value();
        let deadline = self.now() + PQ_SETUP_MS;
        if let Some(p) = self.peers.get_mut(peer) {
            p.pq = Some(Box::new(channel));
            p.pq_deadline = deadline;
        }
        self.send_outer(peer, &hello);
    }

    /// The post-quantum handshake moved on; once it is done the link is up for messages.
    fn pq_progress(&mut self, peer: &UserId) {
        if !self.peers.get(peer).is_some_and(Peer::ready) {
            return;
        }
        let path = self
            .peers
            .get(peer)
            .map_or(ConnectionPath::Unknown, |p| p.path);
        let now = self.now();
        if let Some(p) = self.peers.get_mut(peer) {
            p.liveness = LivenessMonitor::new(now);
            p.last_ping_at = now;
            p.attempts = 0;
        }
        self.step(peer, ConnectionEvent::Established(path));
        // Key this session's game channels and announce linked-play support.
        self.game_established(peer);
        self.keys_on_link(peer);
        if self.is_own_person(peer) {
            // Another device of ours: only sync and files travel here.
            self.link_sync_hello(peer);
            return;
        }
        self.tell_devices_on_link(peer);
        self.tell_name_on_link(peer);
        self.send_privacy(peer);
        self.send_group_hello(peer);
        self.sync_social(peer);
        self.flush(peer);
    }

    /// The post-quantum handshake failed (or never finished): this link is not used; it is closed and made again.
    fn pq_failed(&mut self, peer: &UserId) {
        self.fail(peer, ConnectionFailure::AuthenticationFailed);
        self.ports.transport.close(peer);
    }

    /// A frame would not decrypt. One is noise; several in a row mean the two ends are out of step (a lost frame, a
    /// replayed counter), so the link is closed and made again instead of staying up and deaf.
    fn bad_frame(&mut self, peer: &UserId) {
        let Some(p) = self.peers.get_mut(peer) else {
            return;
        };
        p.bad_frames += 1;
        if p.bad_frames >= 20 {
            p.bad_frames = 0;
            self.fail(peer, ConnectionFailure::AuthenticationFailed);
            self.ports.transport.close(peer);
        }
    }

    fn heard_from(&mut self, peer: &UserId) {
        let now = self.now();
        if let Some(p) = self.peers.get_mut(peer) {
            p.liveness.on_inbound(now);
        }
    }

    /// One handshake frame on a layered link: the channel's hello first, then the peer handshake, encrypted. Returns the
    /// frames to send (already encrypted), or `Err` when the other side failed to prove itself.
    fn layered_step(
        l: &mut Layered,
        own: &privcord_crypto::identity::Identity,
        value: &Value,
    ) -> Option<Result<Vec<Value>, ()>> {
        if !l.channel.ready() {
            let hello = Hello::from_value(value)?;
            if l.channel.accept(&hello).is_err() {
                return Some(Err(()));
            }
            // The channel is up: our peer-handshake hello goes inside it.
            let first = l.auth.hello(own).ok()?;
            l.auth_sent = true;
            let data = l.channel.encrypt(&first).ok()?;
            return Some(Ok(vec![data.to_value()]));
        }
        let inner = match Data::from_value(value).map(|d| l.channel.decrypt(&d)) {
            Some(Ok(v)) => v,
            _ => return Some(Err(())),
        };
        match l.auth.on_frame(own, &inner) {
            Ok(Some(out)) => {
                let mut sealed = Vec::with_capacity(out.len());
                for f in out {
                    match l.channel.encrypt(&f) {
                        Ok(d) => sealed.push(d.to_value()),
                        Err(_) => return Some(Err(())),
                    }
                }
                Some(Ok(sealed))
            }
            Ok(None) => None,
            Err(_) => Some(Err(())),
        }
    }

    fn handshake_frame(&mut self, peer: &UserId, value: &Value) {
        let Some(mut session) = self.peers.get_mut(peer).and_then(|p| p.session.take()) else {
            return;
        };
        // Looked up before the match: a session taken out above must always go back, or the link would sit "connecting"
        // with nothing to finish it (and never be dialed again).
        let own_key = if matches!(session, Session::Secure(_)) {
            None
        } else {
            self.link_key(peer)
        };
        let outcome = match &mut session {
            Session::Secure(channel) => Hello::from_value(value)
                .map(|hello| channel.accept(&hello).map(|()| Vec::new()).map_err(|_| ())),
            Session::Legacy(auth) => match own_key.as_ref() {
                None => Some(Err(())),
                Some(own) => match auth.on_frame(own, value) {
                    Ok(Some(out)) => Some(Ok(out)),
                    Ok(None) => None,
                    Err(_) => Some(Err(())),
                },
            },
            Session::Layered(l) => match own_key.as_ref() {
                None => Some(Err(())),
                Some(own) => Self::layered_step(l, own, value),
            },
        };
        let ready = match &session {
            Session::Secure(c) => c.ready(),
            Session::Legacy(a) => a.authenticated(),
            Session::Layered(l) => l.channel.ready() && l.auth.authenticated(),
        };
        if let Some(p) = self.peers.get_mut(peer) {
            p.session = Some(session);
        }
        match outcome {
            Some(Ok(out)) => {
                for frame in out {
                    if self.ports.transport.send(peer, &frame.to_string()).is_err() {
                        self.link_down(peer);
                        return;
                    }
                }
                if ready {
                    // The link is authenticated. Messages wait for the post-quantum channel inside it.
                    self.start_pq(peer);
                }
            }
            Some(Err(())) => self.fail(peer, ConnectionFailure::AuthenticationFailed),
            None => {}
        }
    }

    /// Send one frame to a peer: inside the post-quantum channel, which must be up (protocol v2 sends nothing plain).
    pub(super) fn send_secure(&mut self, peer: &UserId, frame: &Value) -> bool {
        let wrapped = match self.peers.get_mut(peer).and_then(|p| p.pq.as_mut()) {
            Some(c) if c.ready() => match c.encrypt(frame) {
                Ok(d) => d.to_value(),
                Err(_) => return false,
            },
            _ => return false,
        };
        self.send_outer(peer, &wrapped)
    }

    /// Send one frame through the link's own layer: encrypted by the engine on a link that is not encrypted, as it is on
    /// one that is. A transport that refuses ends the session (it will be re-established).
    fn send_outer(&mut self, peer: &UserId, frame: &Value) -> bool {
        let text = match self.peers.get_mut(peer).and_then(|p| p.session.as_mut()) {
            Some(Session::Secure(c)) if c.ready() => match c.encrypt(frame) {
                Ok(data) => data.to_value().to_string(),
                Err(_) => return false,
            },
            Some(Session::Legacy(a)) if a.authenticated() => frame.to_string(),
            Some(Session::Layered(l)) if l.channel.ready() && l.auth.authenticated() => {
                match l.channel.encrypt(frame) {
                    Ok(data) => data.to_value().to_string(),
                    Err(_) => return false,
                }
            }
            _ => return false,
        };
        if self.ports.transport.send(peer, &text).is_err() {
            self.link_down(peer);
            return false;
        }
        true
    }

    fn send_privacy(&mut self, peer: &UserId) {
        let mut frame =
            json!({ "v": PROTOCOL_VERSION, "kind": "privacy", "groupOnly": self.group_only });
        self.mark_devices(&mut frame);
        self.send_secure(peer, &frame);
    }

    /* ---------------------------------------------------------------- inbound frames */

    fn dispatch(&mut self, peer: &UserId, frame: &Value) {
        if self.is_own_person(peer) {
            // From another device of ours: the sync log and files, and the link's own upkeep. Nothing else (a device of
            // ours is not a friend writing to us).
            match frame.get("kind").and_then(Value::as_str) {
                Some("keys") => self.take_keys(peer, frame),
                Some("sync") => self.on_sync_frame(peer, frame),
                Some("media_want") => self.on_media_want(peer, frame),
                Some("media_piece") => self.on_media_piece(frame),
                Some("media_big_get") => self.on_media_big_get(peer, frame),
                Some("media_big_data") => self.on_media_big_data(peer, frame),
                Some("media_big_none") => self.on_media_big_none(peer, frame),
                Some("ping") => {
                    let at = frame.get("at").cloned().unwrap_or(Value::Null);
                    self.send_secure(
                        peer,
                        &json!({ "v": PROTOCOL_VERSION, "kind": "pong", "at": at }),
                    );
                }
                _ => {}
            }
            return;
        }
        match frame.get("kind").and_then(Value::as_str) {
            Some("message") => self.on_message(peer, frame),
            Some("ack") => self.on_ack(peer, frame),
            Some("keys") => self.take_keys(peer, frame),
            Some("declined") => self.on_declined(peer, frame),
            Some("group_push" | "group_events" | "group_have") => {
                self.on_group_frame(&Self::person_of(peer), frame)
            }
            Some("gmsg") => self.on_group_message(peer, frame),
            Some("relay_blob") => self.on_relay_blob(peer, frame),
            Some("location_channel") if self.channel_webrtc_ready(peer) => {
                if let Some(blob) = frame
                    .get("blob")
                    .and_then(Value::as_str)
                    .and_then(SealedBlob::decode)
                {
                    self.accept_channel_blob(&blob, None, Some(peer));
                }
            }
            Some("delete") => self.on_delete_frame(&Self::person_of(peer), frame),
            Some("react") => self.on_react_frame(&Self::person_of(peer), frame),
            Some("file_offer") => self.on_file_offer(peer, frame),
            Some("file_chunk") => self.on_file_chunk(peer, frame),
            Some("file_have") => self.on_file_have(peer, frame),
            Some("file_ack") => self.on_file_ack(peer, frame),
            Some("devices") => self.on_device_notice(peer, frame),
            Some("profile") => self.on_profile_notice(peer, frame),
            Some("privacy") => {
                self.note_devices(peer, frame);
                if let Some(g) = frame.get("groupOnly").and_then(Value::as_bool) {
                    if let Some(p) = self.peers.get_mut(peer) {
                        p.group_only = Some(g);
                    }
                }
            }
            Some("ping") => {
                let at = frame.get("at").cloned().unwrap_or(Value::Null);
                self.send_secure(
                    peer,
                    &json!({ "v": PROTOCOL_VERSION, "kind": "pong", "at": at }),
                );
            }
            // Linked-play support. Unknown to older apps, which ignore it.
            Some("game_caps") => self.on_game_caps(peer, frame),
            _ => {}
        }
    }

    fn on_message(&mut self, peer: &UserId, frame: &Value) {
        let who = &Self::person_of(peer);
        let Some(mut message) = ChatMessage::from_peer_frame(frame) else {
            return;
        };
        // The link is authenticated as `peer`; a message that claims another sender, or carries an id that is not
        // theirs, is forged.
        if &message.sender_id != who || !id_is_from(&message.message_id, who) {
            return;
        }
        let trust = self
            .contacts
            .get(who)
            .map_or(ContactTrust::Introduced, |c| c.stored.trust);
        if !accepts_direct(trust, self.group_only) {
            self.send_secure(
                peer,
                &declined_frame(&message.message_id, DeclineReason::DirectNotAccepted),
            );
            return;
        }
        let ack = |core: &mut Self, id: &MessageId| {
            let at = core.now();
            core.send_ack(peer, id, at);
        };
        // A retry or a copy of a message already removed on a linked device needs only an acknowledgement.
        if self.messages.contains_key(&message.message_id)
            || self.synced_message_removed(&message.message_id)
        {
            let id = message.message_id.clone();
            ack(self, &id);
            // Already read here, and the sender asks again: they never heard that it was read.
            if let Some(at) = self.messages.meta(&id).and_then(|m| m.read_at) {
                let _ = self.send_read_receipt(peer, &id, at);
            }
            return;
        }
        message.delivery_state = DeliveryState::Delivered;
        message.transport = self.inbound_transport();
        let conversation = ConversationId::Direct(who.clone());
        let row = StoredMessage {
            conversation: conversation.clone(),
            message: message.clone(),
        };
        if self
            .ports
            .storage
            .apply(&[StorageOp::InsertMessage(row.clone())])
            .is_err()
        {
            // Not stored, so not acknowledged: the sender will send it again.
            return;
        }
        self.remember(row);
        self.hub.publish(EngineEvent::MessageAdded {
            conversation: conversation.clone(),
            message_id: message.message_id.clone(),
            own: false,
        });
        self.notify_message(Notification::MessageReceived {
            conversation,
            sender: who.clone(),
            preview: message.text.chars().take(80).collect(),
            silent: false,
        });
        let id = message.message_id;
        ack(self, &id);
    }

    /// Is this a message we sent to `peer` (directly, or as one member of a group)?
    fn is_ours_to(&self, id: &MessageId, peer: &UserId) -> bool {
        self.messages.meta(id).is_some_and(|m| {
            Some(&m.sender_id) == self.uid.as_ref()
                && match &m.conversation {
                    ConversationId::Direct(p) => p == peer,
                    // A group message went to each member separately: that member (and only they) may answer for it.
                    ConversationId::Group(_) => self
                        .outbox
                        .iter()
                        .any(|o| &o.message_id == id && &o.recipient == peer),
                    ConversationId::Channel(_) => false,
                }
        })
    }

    fn on_ack(&mut self, peer: &UserId, frame: &Value) {
        let who = &Self::person_of(peer);
        let Some(id) = frame
            .get("messageId")
            .and_then(Value::as_str)
            .and_then(|s| MessageId::new(s).ok())
        else {
            return;
        };
        let state = match frame.get("state").and_then(Value::as_str) {
            Some("DELIVERED") => DeliveryState::Delivered,
            Some("READ") => DeliveryState::Read,
            _ => return,
        };
        // Only the person we sent it to may acknowledge it.
        let ours = self.is_ours_to(&id, who)
            || self.messages.meta(&id).is_some_and(|m| {
                Some(&m.sender_id) == self.uid.as_ref()
                    && matches!(&m.conversation, ConversationId::Group(_))
                    && self.has_group_receipt_from(&id, who)
            });
        if !ours {
            return;
        }
        let Ok(receipt_op) = self.receipt_update_op(&id, peer, state == DeliveryState::Read) else {
            self.diag(
                "error",
                "delivery receipt could not be saved",
                "the queued message will be retried",
            );
            return;
        };
        let Some(current) = self.messages.meta(&id).map(|m| m.delivery_state) else {
            return;
        };
        let mut next = DeliveryState::highest(current, state);
        // A group message counts as delivered when everyone has it, not when the first person does.
        let others_pending = matches!(
            self.messages.meta(&id).map(|m| &m.conversation),
            Some(ConversationId::Group(_))
        ) && self
            .outbox
            .iter()
            .any(|o| o.message_id == id && &o.recipient != who);
        if others_pending && matches!(next, DeliveryState::Delivered | DeliveryState::Read) {
            next = current;
        }
        // The first READ sets the time; a later one (another device, a resent receipt) keeps it.
        let read_at =
            (next == DeliveryState::Read && current != DeliveryState::Read).then(|| self.now());
        let mut ops = vec![
            StorageOp::SetDelivery {
                id: id.clone(),
                state: next,
                read_at,
            },
            StorageOp::RemoveOutbox {
                message_id: id.clone(),
                recipient: who.clone(),
            },
        ];
        if let Some(op) = receipt_op {
            ops.push(op);
        }
        if self.ports.storage.apply(&ops).is_err() {
            return;
        }
        self.outbox
            .retain(|o| !(o.message_id == id && &o.recipient == who));
        self.messages.set_delivery(&id, next, read_at);
        // A receipt completes this recipient's stream, not the whole group transfer.
        self.file_waits.remove(&(peer.clone(), id.clone()));
        let finished_stream = self
            .file_streams
            .remove(&(peer.clone(), id.clone()))
            .is_some();
        if finished_stream {
            if self
                .file_streams
                .keys()
                .any(|(_, message_id)| *message_id == id)
            {
                self.show_active_file_progress(&id);
            } else {
                self.finish_progress(&id);
            }
        }
        if next != current {
            self.hub.publish(EngineEvent::MessageStatusChanged {
                message_id: id,
                status: next,
            });
        }
    }

    fn on_declined(&mut self, peer: &UserId, frame: &Value) {
        let who = &Self::person_of(peer);
        let Some((id, reason)) = parse_declined_frame(frame) else {
            return;
        };
        let ours = self.is_ours_to(&id, who);
        if !ours {
            return;
        }
        // Their "no" (or "not now") is the answer the file offer waited for: the whole file must not be sent anyway.
        self.file_waits.remove(&(peer.clone(), id.clone()));
        // "Busy" is not a refusal of the message, only of this moment (they are already receiving other files): keep it
        // queued and offer it again shortly.
        if reason == DeclineReason::Busy {
            let next_try = self.now() + BUSY_RETRY_MS;
            if let Some(entry) = self
                .outbox
                .iter_mut()
                .find(|o| o.message_id == id && &o.recipient == who)
            {
                entry.next_try_ms = next_try;
                let saved = entry.clone();
                let _ = self.ports.storage.apply(&[StorageOp::PutOutbox(saved)]);
            }
            return;
        }
        let in_group = matches!(
            self.messages.meta(&id).map(|m| &m.conversation),
            Some(ConversationId::Group(_))
        );
        let others_pending = self
            .outbox
            .iter()
            .any(|o| o.message_id == id && &o.recipient != who);
        let current = self.messages.meta(&id).map(|m| m.delivery_state);
        // In a group one person refusing does not make the message a failure for everybody else: it only fails when
        // nobody else has it and nobody else is still to get it. When the others already have it, it is delivered (as
        // the last of their acknowledgements would have made it, had this person not been the last to answer).
        // A device that declines after another of the person's devices already took the message does not undo that.
        let open = matches!(current, Some(DeliveryState::Queued | DeliveryState::Sent));
        let delivered =
            open && in_group && !others_pending && !self.message_receipts(&id).is_empty();
        let fail = open && !delivered && (!in_group || !others_pending);
        let mut ops = vec![StorageOp::RemoveOutbox {
            message_id: id.clone(),
            recipient: who.clone(),
        }];
        let next = if fail {
            Some(DeliveryState::Failed)
        } else if delivered {
            Some(DeliveryState::Delivered)
        } else {
            None
        };
        if let Some(state) = next {
            ops.push(StorageOp::SetDelivery {
                id: id.clone(),
                state,
                read_at: None,
            });
        }
        if self.ports.storage.apply(&ops).is_err() {
            return;
        }
        self.outbox
            .retain(|o| !(o.message_id == id && &o.recipient == who));
        if fail {
            self.messages.set_delivery(&id, DeliveryState::Failed, None);
            self.hub
                .publish(EngineEvent::MessageRefused { message_id: id });
        } else if delivered {
            self.messages
                .set_delivery(&id, DeliveryState::Delivered, None);
            self.hub.publish(EngineEvent::MessageStatusChanged {
                message_id: id,
                status: DeliveryState::Delivered,
            });
        }
    }

    /* ---------------------------------------------------------------- messaging and delivery */

    /// A new id for one of our messages: our author tag, then 128 random bits. Ids are one namespace across everyone, so
    /// they carry their author: nobody else can send a message under one of ours to make the real one look like a
    /// repeat (see [`id_is_from`]).
    fn new_message_id(&mut self) -> Result<MessageId, ErrorCode> {
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let mut b = [0u8; 16];
        self.ports.entropy.fill(&mut b).map_err(ErrorCode::from)?;
        let random: String = b.iter().map(|x| format!("{x:02x}")).collect();
        MessageId::new(format!("{}-{random}", author_tag(&own))).map_err(|_| ErrorCode::Crypto)
    }

    fn require_outbox_room(&self, additional: usize) -> Result<(), ErrorCode> {
        if additional > MAX_OUTBOX_ENTRIES.saturating_sub(self.outbox.len()) {
            return Err(ErrorCode::OutboxFull);
        }
        Ok(())
    }

    /// Write a message to someone. It is stored with its outbox entry in one atomic step, so a crash can never lose it
    /// or leave it half-recorded; it is then sent as soon as the link is up.
    pub fn send_message(
        &mut self,
        peer: &UserId,
        text: &str,
        reply_to: Option<&MessageId>,
    ) -> Result<MessageId, ErrorCode> {
        self.send_message_with_schedule(peer, text, reply_to, None)
    }

    fn send_message_with_schedule(
        &mut self,
        peer: &UserId,
        text: &str,
        reply_to: Option<&MessageId>,
        schedule_update: Option<StorageOp>,
    ) -> Result<MessageId, ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let to_self = &own == peer;
        if !to_self && !self.contacts.contains_key(peer) {
            return Err(ErrorCode::UnknownContact);
        }
        if !to_self && !self.may_start_direct(peer) {
            return Err(ErrorCode::DirectNotAllowed);
        }
        self.require_outbox_room(usize::from(!to_self))?;
        let reply = match reply_to {
            None => None,
            Some(id) => {
                let m = self.message(id).ok_or(ErrorCode::UnknownMessage)?;
                Some(ReplyRef::quoting(
                    &m.message.message_id,
                    &m.message.sender_id,
                    &m.message.text,
                ))
            }
        };
        let id = self.new_message_id()?;
        let now = self.now();
        let mut message =
            ChatMessage::outgoing(own, text, now, id.clone(), reply).map_err(|e| match e {
                privcord_domain::DomainError::EmptyMessage => ErrorCode::EmptyMessage,
                _ => ErrorCode::MessageTooLong,
            })?;
        let conversation = ConversationId::Direct(peer.clone());
        if to_self {
            message.delivery_state = DeliveryState::Read;
            message.read_at = Some(now);
        }
        let row = StoredMessage {
            conversation: conversation.clone(),
            message,
        };
        let mut ops = vec![StorageOp::InsertMessage(row.clone())];
        let recipient = (!to_self).then(|| OutboxEntry {
            message_id: id.clone(),
            recipient: peer.clone(),
            attempts: 0,
            next_try_ms: now,
            expires_at_ms: Some(now.saturating_add(TEXT_DELIVERY_WINDOW_MS)),
            can_cancel_group_send: false,
        });
        if let Some(entry) = &recipient {
            ops.push(StorageOp::PutOutbox(entry.clone()));
        }
        ops.extend(schedule_update);
        self.ports.storage.apply(&ops)?;
        self.remember(row);
        if let Some(entry) = recipient {
            self.outbox.push(entry);
        }
        self.hub.publish(EngineEvent::MessageAdded {
            conversation,
            message_id: id.clone(),
            own: true,
        });
        if !to_self {
            self.flush_person(peer);
        }
        Ok(id)
    }

    /// Send what is due for one person, if their link is up and authenticated.
    /// The frames that carry one stored message: a text frame, or a file offer and its chunks.
    pub(super) fn outbox_frames(&self, message_id: &MessageId) -> Option<Vec<Value>> {
        let row = self.message(message_id)?;
        let entry_id = message_id;
        let frames: Vec<Value> = if row.message.kind == MessageKind::File {
            let Ok(Some(file)) = self.ports.storage.file(entry_id) else {
                return None;
            };
            let group = match &row.conversation {
                ConversationId::Group(g) => Some(g.as_str().to_owned()),
                _ => None,
            };
            let Ok(offer) = FileOffer::make(
                entry_id.clone(),
                group,
                &file.name,
                &file.mime,
                &file.bytes,
                row.message.client_created_at,
                row.message.reply_to.clone(),
            ) else {
                return None;
            };
            std::iter::once(offer.to_frame())
                .chain(file_chunks(entry_id, &file.bytes).map(|c| c.to_frame()))
                .collect()
        } else {
            vec![match &row.conversation {
                ConversationId::Group(g) => GroupFrame::Message(GroupMessage {
                    group_id: g.as_str().to_owned(),
                    message_id: row.message.message_id.clone(),
                    text: row.message.text.clone(),
                    client_created_at: row.message.client_created_at,
                    reply_to: row.message.reply_to.clone(),
                })
                .to_value(),
                _ => row.message.to_peer_frame(),
            }]
        };
        Some(frames)
    }

    /// A queued message must still be authorized for this recipient at the
    /// moment it leaves the device, even if persisting an outbox prune failed.
    pub(super) fn outbox_recipient_allowed(&self, id: &MessageId, recipient: &UserId) -> bool {
        self.messages
            .meta(id)
            .is_some_and(|row| match &row.conversation {
                ConversationId::Direct(peer) => peer == recipient && self.may_start_direct(peer),
                ConversationId::Group(group) => self.groups.as_ref().is_some_and(|g| {
                    self.uid
                        .as_ref()
                        .is_some_and(|own| g.is_member(group.as_str(), own.as_str()))
                        && g.is_member(group.as_str(), recipient.as_str())
                }),
                ConversationId::Channel(_) => false,
            })
    }

    fn flush(&mut self, peer: &UserId) {
        let who = Self::person_of(peer);
        if !self.peers.get(peer).is_some_and(Peer::ready) {
            return;
        }
        let now = self.now();
        let due: Vec<OutboxEntry> = self
            .outbox
            .iter()
            .filter(|o| o.recipient == who && o.next_try_ms <= now && !o.expired(now))
            .cloned()
            .collect();
        if !due.is_empty() && !self.record_before_delivery() {
            self.diag(
                "sync",
                "message held until its sync record is saved",
                "storage is unavailable; the queued message will retry",
            );
            return;
        }
        for entry in due {
            if !self.outbox_recipient_allowed(&entry.message_id, &entry.recipient) {
                continue;
            }
            let Some(row) = self.messages.meta(&entry.message_id) else {
                continue;
            };
            let was_queued = row.delivery_state == DeliveryState::Queued;
            let is_file = row.kind == MessageKind::File;
            // A file goes as its offer alone: the receiver says where it is (`file_have`, which may be part way if it kept
            // some of an earlier try) and the chunks follow in windows, each answered by `file_ack`. A receiver that never
            // answers is sent a small file whole by `tick_file_waits`. A file is hundreds of frames: give the whole
            // transfer time to finish before offering it again.
            let frames = if is_file {
                match self.file_offer_frame(&entry.message_id) {
                    Some(offer) => vec![offer],
                    None => continue,
                }
            } else {
                match self.outbox_frames(&entry.message_id) {
                    Some(f) => f,
                    None => continue,
                }
            };
            let wait = if is_file {
                FILE_RETRY_AFTER_MS
            } else {
                text_retry_delay(&entry)
            };
            let attempts = entry.attempts.saturating_add(1);
            if entry.can_cancel_group_send && self.begin_group_dispatch(&entry.message_id).is_err()
            {
                return;
            }
            let all_sent = frames.iter().all(|f| self.send_secure(peer, f));
            if !all_sent {
                self.diag(
                    "send",
                    "could not send from the queue",
                    &format!("to={peer} msg={}", entry.message_id),
                );
                return;
            }
            self.diag(
                "send",
                "sent from the queue",
                &format!("to={peer} msg={} attempt={}", entry.message_id, attempts),
            );
            if is_file {
                self.file_waits.insert(
                    (peer.clone(), entry.message_id.clone()),
                    now + filestream::HAVE_WAIT_MS,
                );
            }
            let next = OutboxEntry {
                attempts,
                next_try_ms: now.saturating_add(wait),
                can_cancel_group_send: false,
                ..entry.clone()
            };
            let mut ops = vec![StorageOp::PutOutbox(next.clone())];
            if was_queued {
                ops.push(StorageOp::SetDelivery {
                    id: entry.message_id.clone(),
                    state: DeliveryState::Sent,
                    read_at: None,
                });
            }
            if self.ports.storage.apply(&ops).is_err() {
                continue;
            }
            if let Some(o) = self
                .outbox
                .iter_mut()
                .find(|o| o.message_id == next.message_id && o.recipient == next.recipient)
            {
                *o = next;
            }
            if was_queued {
                self.messages
                    .set_delivery(&entry.message_id, DeliveryState::Sent, None);
                self.hub.publish(EngineEvent::MessageStatusChanged {
                    message_id: entry.message_id,
                    status: DeliveryState::Sent,
                });
            }
        }
    }

    /// Mark everything from a person as read and tell them.
    pub fn mark_read(&mut self, peer: &UserId) -> Result<(), ErrorCode> {
        self.require_live()?;
        let ids = self
            .messages
            .unread_ids(&ConversationId::Direct(peer.clone()), |sender| {
                sender == peer
            });
        let now = self.now();
        let any = !ids.is_empty();
        for id in ids {
            self.ports.storage.apply(&[StorageOp::SetDelivery {
                id: id.clone(),
                state: DeliveryState::Read,
                read_at: Some(now),
            }])?;
            self.messages
                .set_delivery(&id, DeliveryState::Read, Some(now));
            if !self.send_read_receipt(peer, &id, now) {
                self.owe_read_receipt(peer, &id, now);
            }
        }
        // Like a group being read: screens that only follow events (the chat list, another window) clear the unread badge.
        if any {
            self.hub.publish(EngineEvent::SettingsChanged);
        }
        Ok(())
    }

    /// The adapter found out how a link is really routed (this can take a moment, so the link is opened first).
    pub fn set_link_path(&mut self, peer: &UserId, path: ConnectionPath) {
        let Some(p) = self.peers.get_mut(peer) else {
            return;
        };
        p.path = path;
        if matches!(p.state, ConnectionState::Connected { .. }) {
            p.state = ConnectionState::Connected { path };
            let state = p.state;
            self.hub.publish(EngineEvent::PeerStateChanged {
                peer: peer.clone(),
                state,
            });
        }
    }

    /// Forget the retry back-off so the next tick dials again at once: for one contact, or for every contact that is not
    /// linked. An adapter calls this when something that was in the way is gone (signaling came online, the other side
    /// announced it is online), so a link does not wait out a delay that was earned while it could not have worked.
    pub fn reset_dial_backoff(&mut self, peer: Option<&UserId>) {
        if peer.is_none() {
            self.refresh_account_sync();
        }
        let now = self.now();
        let conserve = peer.is_none() && self.conserve_relay_dials();
        let active = conserve.then(|| self.active_dial_people(now));
        let own = self.uid.as_ref();
        for (uid, p) in &mut self.peers {
            if p.ready() || peer.is_some_and(|only| only != uid && only != &Self::person_of(uid)) {
                continue;
            }
            let person = Self::person_of(uid);
            if active
                .as_ref()
                .is_some_and(|people| Some(&person) != own && !people.contains(&person))
            {
                continue;
            }
            // A dial asked for under half a second ago is still being tried: many reasons to retry arriving together (a
            // phone waking up, every relay answering) made hundreds of dial requests in half a second.
            if p.attempts > 0 && now - p.last_attempt_at < RESET_MIN_GAP_MS {
                continue;
            }
            p.attempts = 0;
            p.last_attempt_at = 0;
        }
    }

    fn conserve_relay_dials(&self) -> bool {
        self.battery_idle && self.dial_relay_online && self.internet_sync_allowed
    }

    fn focused_dial_people(&self) -> BTreeSet<UserId> {
        let Some(chat) = self.dial_focus.as_deref() else {
            return BTreeSet::new();
        };
        if let Ok(peer) = UserId::new(chat) {
            if self.contacts.contains_key(&peer) {
                return BTreeSet::from([peer]);
            }
        }
        self.groups
            .as_ref()
            .filter(|groups| {
                self.uid
                    .as_ref()
                    .is_some_and(|me| groups.is_member(chat, me.as_str()))
            })
            .map(|groups| {
                groups
                    .recipients(chat)
                    .iter()
                    .filter_map(|id| UserId::new(id.as_str()).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn queued_dial_people(&self, now: i64) -> BTreeSet<UserId> {
        self.outbox
            .iter()
            .filter(|row| row.next_try_ms <= now && !row.expired(now))
            .filter(|row| {
                self.messages.meta(&row.message_id).is_some_and(|message| {
                    message.kind != MessageKind::File || !self.file_blocked(&row.message_id)
                })
            })
            .map(|row| Self::person_of(&row.recipient))
            .collect()
    }

    fn active_dial_people(&self, now: i64) -> BTreeSet<UserId> {
        let mut people = self.focused_dial_people();
        people.extend(self.queued_dial_people(now));
        people
    }

    // Scheduled sends live separately. An unsent outbox row should be due
    // immediately, and even a file retry cannot be hours in the future.
    fn repair_outbox_deadlines(&mut self) {
        let now = self.now();
        for entry in &mut self.outbox {
            if entry.next_try_ms > now
                && (entry.attempts == 0
                    || entry.next_try_ms > now.saturating_add(FILE_RETRY_AFTER_MS))
            {
                entry.next_try_ms = now;
            }
        }
    }

    fn expire_deliveries(&mut self, now: i64) {
        let expired: BTreeSet<_> = self
            .outbox
            .iter()
            .filter(|entry| entry.expired(now))
            .map(|entry| (entry.message_id.clone(), entry.recipient.clone()))
            .collect();
        if expired.is_empty() {
            return;
        }
        let mut ops: Vec<_> = expired
            .iter()
            .map(|(id, recipient)| StorageOp::RemoveOutbox {
                message_id: id.clone(),
                recipient: recipient.clone(),
            })
            .collect();
        let finished: BTreeSet<_> = expired
            .iter()
            .filter(|(id, _)| {
                self.messages.meta(id).is_some_and(|row| {
                    matches!(
                        row.conversation,
                        ConversationId::Direct(_) | ConversationId::Group(_)
                    ) && matches!(
                        row.delivery_state,
                        DeliveryState::Queued | DeliveryState::Sent
                    )
                })
            })
            .map(|(id, _)| id.clone())
            .collect();
        ops.extend(finished.iter().map(|id| StorageOp::SetDelivery {
            id: id.clone(),
            state: DeliveryState::Expired,
            read_at: None,
        }));
        if self.ports.storage.apply(&ops).is_err() {
            return;
        }
        self.outbox.retain(|entry| {
            !expired.contains(&(entry.message_id.clone(), entry.recipient.clone()))
        });
        for id in finished {
            self.sealed.reset_message_retry(&id);
            self.messages
                .set_delivery(&id, DeliveryState::Expired, None);
            self.hub.publish(EngineEvent::MessageStatusChanged {
                message_id: id,
                status: DeliveryState::Expired,
            });
        }
    }

    /// Time passes: ping live links, drop silent ones, ask adapters to dial what is due, resend what was never
    /// acknowledged, and keep invites moving.
    pub fn tick(&mut self) {
        if self.shut_down {
            return;
        }
        // A revocation loaded from disk or learned between ticks is acted on
        // before any queued message, direct link or mailbox work.
        if self.removed_here() {
            self.tick_removals();
            return;
        }
        let now = self.now();
        self.expire_deliveries(now);
        // A wall-clock correction must not strand timers in the future. Keep
        // offer ordering separate: the remote side remembers our last stamp.
        if let Some(previous) = self
            .last_link_tick
            .replace(now)
            .filter(|previous| now < *previous)
        {
            let delta = previous.saturating_sub(now);
            self.sealed.adjust_retry_clock(delta);
            for entry in &mut self.outbox {
                entry.next_try_ms = entry.next_try_ms.saturating_sub(delta);
            }
            for p in self.peers.values_mut() {
                if p.last_attempt_at > now {
                    p.attempts = 0;
                    p.last_attempt_at = 0;
                }
                if p.liveness.quiet_for(now) < 0 {
                    p.liveness.on_inbound(now);
                }
                p.last_ping_at = p.last_ping_at.min(now);
                p.linked_at = p.linked_at.min(now);
                p.pq_deadline = p.pq_deadline.min(now.saturating_add(PQ_SETUP_MS));
            }
        }
        // Most writes are fire-and-forget (settings, receipts, key marks): when the store cannot be written (a full disk), the
        // person is told, at most once an hour, instead of finding out when something is missing.
        if self.recorder.take_trouble()
            && now - self.storage_trouble_told_at >= STORAGE_TROUBLE_REPEAT_MS
        {
            self.storage_trouble_told_at = now;
            self.hub.publish(EngineEvent::StorageTrouble);
        }
        // An authenticated link whose post-quantum handshake did not finish in time is dropped and made again.
        let stalled: Vec<UserId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.outer_ready() && !p.ready() && p.pq.is_some() && now > p.pq_deadline)
            .map(|(u, _)| u.clone())
            .collect();
        for peer in stalled {
            self.pq_failed(&peer);
        }
        // A link that never finished its own handshake is dropped too (it still counts as a dial in progress otherwise).
        let unanswered: Vec<UserId> = self
            .peers
            .iter()
            .filter(|(_, p)| {
                p.session.is_some()
                    && !p.outer_ready()
                    && p.state == ConnectionState::Connecting
                    && now - p.linked_at > LINK_HANDSHAKE_MS
            })
            .map(|(u, _)| u.clone())
            .collect();
        for peer in unanswered {
            self.fail(&peer, ConnectionFailure::Timeout);
            self.ports.transport.close(&peer);
        }
        // A linked-play opening that never completes fails the game only.
        self.game_timeouts();
        let ready: Vec<UserId> = self
            .peers
            .iter()
            .filter(|(_, p)| p.ready())
            .map(|(u, _)| u.clone())
            .collect();
        for peer in ready {
            let Some(p) = self.peers.get_mut(&peer) else {
                continue;
            };
            if p.liveness.tick(now) == LivenessTick::Lost {
                // Nothing at all for too long: the link is dead even if the radio never said so.
                self.fail(&peer, ConnectionFailure::Timeout);
                self.ports.transport.close(&peer);
                continue;
            }
            if now - p.last_ping_at >= PING_INTERVAL_MS {
                p.last_ping_at = now;
                self.send_secure(
                    &peer,
                    &json!({ "v": PROTOCOL_VERSION, "kind": "ping", "at": now }),
                );
            }
            self.flush(&peer);
        }
        self.pending_group.expire(now);
        self.request_dials(now);
        self.tick_invites();
        // Before the store-and-forward pass: a message's sync copy goes up no later than the message does.
        self.tick_sync();
        self.tick_removals();
        if self.removed_here() {
            return;
        }
        self.tick_scheduled();
        // Before the check below: a new device that is being linked has no account yet, and its offer still runs out
        // (and its request is posted again) on this tick.
        self.tick_link();
        if self.uid.is_none() {
            // This install was removed from the account and erased itself.
            return;
        }
        self.tick_device_notices();
        self.tick_name_notices();
        self.tick_key_handover();
        self.tick_media();
        self.tick_file_waits();
        self.tick_sealed();
        self.tick_diag();
        self.tick_group_mesh();
        self.tick_channels();
    }

    /// Ask for a dial to each person whose link is down and whose backoff has passed (5 s doubling to 2 minutes, a few
    /// at a time, never past the open-link cap).
    fn request_dials(&mut self, now: i64) {
        let focused = self.focused_dial_people();
        let queued = self.queued_dial_people(now);
        let conserve = self.conserve_relay_dials();
        let mut addresses: Vec<UserId> = self
            .contacts
            .keys()
            .flat_map(|uid| self.addresses_of(uid))
            .collect();
        // Our own other devices too: they sync directly when they can reach each other (step 7).
        addresses.extend(self.own_other_devices());
        let links: Vec<LinkInfo> = addresses
            .iter()
            .map(|uid| {
                let p = self.peers.get(uid);
                let person = Self::person_of(uid);
                let priority = if focused.contains(&person) {
                    0
                } else if queued.contains(&person) {
                    1
                } else {
                    2
                };
                let quiet = conserve && priority == 2 && self.uid.as_ref() != Some(&person);
                // Someone we added from their card who has not added us back yet cannot answer an offer: it would be
                // thrown away, and would use up the retry delay the real attempt then has to wait out. Their own
                // "ready" (sent as soon as they accept) starts the dial. Only the side that offers waits.
                let waiting_for_them = self.awaiting_acceptance(&Self::person_of(uid))
                    && self
                        .as_me(uid)
                        .is_some_and(|me| is_initiator(me.as_str(), uid.as_str()));
                LinkInfo {
                    uid: uid.to_string(),
                    ready: p.is_some_and(Peer::ready),
                    // A dial the adapter has not reported yet still takes up a slot for a few seconds.
                    connecting: p.is_some_and(|p| {
                        p.state == ConnectionState::Connecting
                            || (!p.ready()
                                && p.attempts > 0
                                && now - p.last_attempt_at < DIAL_GRACE_MS)
                    }),
                    last_attempt_at: p.map_or(0, |p| p.last_attempt_at),
                    attempts: p.map_or(0, |p| p.attempts),
                    dialable: !waiting_for_them,
                    priority,
                    min_retry_ms: if quiet { IDLE_RELAY_RETRY_MS } else { 0 },
                }
            })
            .collect();
        let Some(own) = self.uid.clone() else {
            return;
        };
        for uid in due_links(&links, now, MAX_CONNECTING, MAX_LINKS) {
            let Ok(peer) = UserId::new(uid.as_str()) else {
                continue;
            };
            let p = self.peers.entry(peer.clone()).or_insert_with(Peer::offline);
            p.last_attempt_at = now;
            p.attempts = p.attempts.saturating_add(1);
            // Compared as the two ends name each other, so two devices of one account agree too.
            let me = self.as_me(&peer).unwrap_or_else(|| own.clone());
            self.hub.publish(EngineEvent::DialRequested {
                initiator: is_initiator(me.as_str(), uid.as_str()),
                peer,
            });
        }
    }

    /* ---------------------------------------------------------------- groups */

    /// Build the coordinator from the saved group logs (events that no longer verify are dropped).
    fn ensure_groups(&mut self) -> Result<(), ErrorCode> {
        if self.groups.is_some() {
            return Ok(());
        }
        let Some(uid) = self.uid.clone() else {
            return Ok(());
        };
        let own_card = match self.identity.as_ref() {
            Some(id) => ContactCard::of(id, None)?,
            None => match self.stored_account_card() {
                Some((_, card)) => card,
                None => return Ok(()),
            },
        };
        let mut coordinator = GroupCoordinator::new(uid.as_str(), own_card);
        if let Some(bytes) = self.ports.storage.kv(KV_GROUPS)? {
            let saved = serde_json::from_slice::<BTreeMap<String, Vec<Value>>>(&bytes)
                .map_err(|_| ErrorCode::Storage)?;
            coordinator.load(&saved);
            // A group we are no longer in under our v2 id (its history may still half-load) counts as gone.
            let live = coordinator
                .my_groups()
                .into_iter()
                .map(|g| g.group_id.clone())
                .collect();
            self.remember_legacy_groups(&saved, &live);
        }
        self.groups = Some(coordinator);
        Ok(())
    }

    fn persist_groups(&mut self, mut extra: Vec<StorageOp>) -> Result<(), ErrorCode> {
        let Some(g) = self.groups.as_ref() else {
            return Ok(());
        };
        let value = serde_json::to_vec(&g.export()).map_err(|_| ErrorCode::Storage)?;
        extra.push(StorageOp::SetKv {
            key: KV_GROUPS.into(),
            value,
        });
        self.ports.storage.apply(&extra)?;
        Ok(())
    }

    fn group_error(e: &GroupError) -> ErrorCode {
        match e {
            GroupError::NotMember => ErrorCode::NoSuchGroup,
            GroupError::NotAllowed | GroupError::AlreadyMember => ErrorCode::GroupRefused,
            GroupError::Full | GroupError::TooManyMembers => ErrorCode::GroupFull,
            GroupError::Crypto(_) => ErrorCode::Crypto,
        }
    }

    fn card_of(&self, uid: &UserId) -> Result<ContactCard, ErrorCode> {
        Ok(self
            .contacts
            .get(uid)
            .ok_or(ErrorCode::UnknownContact)?
            .contact
            .card
            .clone())
    }

    /// Save what a group operation changed, tell members, add the people it introduced and publish the news.
    fn finish_group_result(
        &mut self,
        result: GroupResult,
        previous: Option<GroupCoordinator>,
        extra: Vec<StorageOp>,
    ) -> Result<(), ErrorCode> {
        // Write only when something changed: a plain "here is what I have" must not touch the disk.
        let changed =
            !(result.changed.is_empty() && result.joined.is_empty() && result.left.is_empty());
        if changed || !extra.is_empty() {
            if let Err(error) = self.persist_groups(extra) {
                // No gossip, contact additions or outbox pruning on a failed
                // group write. Restore the exact pre-operation state.
                if let Some(previous) = previous {
                    self.groups = Some(previous);
                }
                return Err(error);
            }
        }
        if changed {
            self.prune_group_outbox(result.changed.iter().chain(result.left.iter()));
        }
        for nc in &result.new_contacts {
            let (Ok(text), Ok(introducer)) =
                (nc.card.encode(), UserId::new(nc.introduced_by.as_str()))
            else {
                continue;
            };
            // Introduced people are never trusted more than "introduced": only a safety-number check raises that.
            let _ = self.add_contact_from(&text, ContactTrust::Introduced, Some(introducer));
        }
        for out in &result.outgoing {
            if let Ok(to) = UserId::new(out.to.as_str()) {
                for addr in self.ready_addresses(&to) {
                    self.send_secure(&addr, &out.frame.to_value());
                }
            }
        }
        for group_id in result.changed.iter().chain(result.joined.iter()) {
            self.hub.publish(EngineEvent::GroupChanged {
                group_id: group_id.clone(),
            });
        }
        // Someone joined (or we did, or we just met members): connect to every member we are not linked to now, instead
        // of waiting out a retry delay earned before. Members we never verified are linked too: the link carries group
        // traffic only, direct chats stay behind the usual trust rules.
        if changed || !result.new_contacts.is_empty() {
            self.connect_group_members(result.changed.iter().chain(result.joined.iter()));
        }
        self.release_pending_group();
        Ok(())
    }

    /// Stop owing group messages to people who are no longer in the group (to anyone, once we are out): otherwise they
    /// stay queued and are sent again for ever. A message nobody is owed any more counts as delivered if someone has
    /// answered for it, as the last acknowledgement would have made it.
    fn prune_group_outbox<'a>(&mut self, groups: impl Iterator<Item = &'a String>) {
        let own = self.uid.as_ref().map(|u| u.as_str().to_owned());
        let mut gone: Vec<(MessageId, UserId)> = Vec::new();
        for gid in groups {
            let Some(state) = self.groups.as_ref().and_then(|g| g.state(gid)) else {
                continue;
            };
            let we_are_in = own.as_ref().is_some_and(|o| state.members.contains_key(o));
            for o in &self.outbox {
                let in_group = matches!(
                    self.messages.meta(&o.message_id).map(|m| &m.conversation),
                    Some(ConversationId::Group(g)) if g.as_str() == gid.as_str()
                );
                if in_group
                    && (!we_are_in || !state.members.contains_key(o.recipient.as_str()))
                    && !gone.contains(&(o.message_id.clone(), o.recipient.clone()))
                {
                    gone.push((o.message_id.clone(), o.recipient.clone()));
                }
            }
        }
        if gone.is_empty() {
            return;
        }
        let ops: Vec<StorageOp> = gone
            .iter()
            .map(|(id, r)| StorageOp::RemoveOutbox {
                message_id: id.clone(),
                recipient: r.clone(),
            })
            .collect();
        if self.ports.storage.apply(&ops).is_err() {
            return;
        }
        self.outbox
            .retain(|o| !gone.contains(&(o.message_id.clone(), o.recipient.clone())));
        let ids: BTreeSet<MessageId> = gone.into_iter().map(|(id, _)| id).collect();
        for id in ids {
            if self.outbox.iter().any(|o| o.message_id == id)
                || self.message_receipts(&id).is_empty()
            {
                continue;
            }
            let Some(current) = self.messages.meta(&id).map(|m| m.delivery_state) else {
                continue;
            };
            let next = DeliveryState::highest(current, DeliveryState::Delivered);
            if next == current
                || self
                    .ports
                    .storage
                    .apply(&[StorageOp::SetDelivery {
                        id: id.clone(),
                        state: next,
                        read_at: None,
                    }])
                    .is_err()
            {
                continue;
            }
            self.messages.set_delivery(&id, next, None);
            self.hub.publish(EngineEvent::MessageStatusChanged {
                message_id: id,
                status: next,
            });
        }
    }

    /// Forget the retry delay for every member of these groups we have no link to, and ask for the dials at once.
    fn connect_group_members<'a>(&mut self, groups: impl Iterator<Item = &'a String>) {
        let own = self.uid.as_ref().map(|u| u.as_str().to_owned());
        let members: Vec<UserId> = groups
            .flat_map(|g| {
                self.groups
                    .as_ref()
                    .map(|c| c.recipients(g))
                    .unwrap_or_default()
            })
            .filter(|u| Some(u) != own.as_ref())
            .filter_map(|u| UserId::new(u.as_str()).ok())
            .filter(|u| self.contacts.contains_key(u))
            .collect();
        for uid in &members {
            self.reset_dial_backoff(Some(uid));
        }
        if !members.is_empty() {
            let now = self.now();
            self.request_dials(now);
        }
    }

    /// Messages that waited for their group: handle them now that it is known (expired ones are dropped).
    fn release_pending_group(&mut self) {
        if self.pending_group.is_empty() {
            return;
        }
        let now = self.now();
        let mut buffer = std::mem::take(&mut self.pending_group);
        // A held file offer is kept under the address it came from (its transfer belongs to that link).
        let ready = buffer.release(now, |group, from| {
            let who = UserId::new(from)
                .map_or_else(|_| from.to_owned(), |u| Self::person_of(&u).to_string());
            self.groups
                .as_ref()
                .is_some_and(|g| g.check_message(&who, group) == MessageVerdict::Ok)
        });
        self.pending_group = buffer;
        for (_, from, frame) in ready {
            if let Ok(from) = UserId::new(from.as_str()) {
                if frame.get("kind").and_then(Value::as_str) == Some("file_offer") {
                    self.on_file_offer(&from, &frame);
                } else {
                    self.on_group_message(&from, &frame);
                }
            }
        }
    }

    /// Tell a newly authenticated peer which groups we share and what we hold, so both sides catch up.
    fn send_group_hello(&mut self, peer: &UserId) {
        let frames = self
            .groups
            .as_ref()
            .map(|g| g.on_link_open(Self::person_of(peer).as_str()))
            .unwrap_or_default();
        for f in frames {
            self.send_secure(peer, &f.frame.to_value());
        }
    }

    fn on_group_frame(&mut self, peer: &UserId, value: &Value) {
        let Some(frame) = GroupFrame::parse(value) else {
            return;
        };
        let known: BTreeSet<String> = self.contacts.keys().map(ToString::to_string).collect();
        let Some(groups) = self.groups.as_mut() else {
            return;
        };
        let previous = groups.checkpoint_for_frame(&frame);
        let result = groups.handle(
            peer.as_str(),
            &frame,
            &Who {
                known: &known,
                trusted: None,
            },
        );
        if self.finish_group_result(result, None, Vec::new()).is_err() {
            if let Some(groups) = self.groups.as_mut() {
                groups.restore_checkpoint(previous);
            }
        }
    }

    pub fn create_group(&mut self, name: &str, members: &[UserId]) -> Result<String, ErrorCode> {
        self.require_live()?;
        let cards = members
            .iter()
            .map(|u| self.card_of(u))
            .collect::<Result<Vec<_>, _>>()?;
        let now = self.now();
        let author = Self::group_author(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(groups) = self.groups.as_mut() else {
            return Err(ErrorCode::NoIdentity);
        };
        let previous = groups.clone();
        let (group_id, result) = match groups.create_group(&author, name, &cards, now) {
            Ok(result) => result,
            Err(error) => {
                self.groups = Some(previous);
                return Err(Self::group_error(&error));
            }
        };
        self.finish_group_result(result, Some(previous), Vec::new())?;
        Ok(group_id)
    }

    pub fn add_group_member(&mut self, group_id: &str, uid: &UserId) -> Result<(), ErrorCode> {
        self.require_live()?;
        let card = self.card_of(uid)?;
        let now = self.now();
        let author = Self::group_author(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(groups) = self.groups.as_mut() else {
            return Err(ErrorCode::NoIdentity);
        };
        let previous = groups.clone();
        let result = match groups.add_member(&author, group_id, &card, now) {
            Ok(result) => result,
            Err(error) => {
                self.groups = Some(previous);
                return Err(Self::group_error(&error));
            }
        };
        self.finish_group_result(result, Some(previous), Vec::new())
    }

    pub fn remove_group_member(&mut self, group_id: &str, uid: &UserId) -> Result<(), ErrorCode> {
        self.require_live()?;
        let now = self.now();
        let author = Self::group_author(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(groups) = self.groups.as_mut() else {
            return Err(ErrorCode::NoIdentity);
        };
        let previous = groups.clone();
        let result = match groups.remove_member(&author, group_id, uid.as_str(), now) {
            Ok(result) => result,
            Err(error) => {
                self.groups = Some(previous);
                return Err(Self::group_error(&error));
            }
        };
        self.finish_group_result(result, Some(previous), Vec::new())
    }

    pub fn leave_group(&mut self, group_id: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let conv =
            ConversationId::Group(GroupId::new(group_id).map_err(|_| ErrorCode::NoSuchGroup)?);
        let mut extra = vec![Core::clear_draft_op(group_id)];
        if let Some(op) = self.remove_chat_schedule_op(&conv)? {
            extra.push(op);
        }
        let now = self.now();
        let author = Self::group_author(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(groups) = self.groups.as_mut() else {
            return Err(ErrorCode::NoIdentity);
        };
        let previous = groups.clone();
        let result = match groups.leave(&author, group_id, now) {
            Ok(result) => result,
            Err(error) => {
                self.groups = Some(previous);
                return Err(Self::group_error(&error));
            }
        };
        self.finish_group_result(result, Some(previous), extra)?;
        // Clear the display preferences only after the leave was durable.
        self.forget_chat_prefs(group_id);
        Ok(())
    }

    pub fn rename_group(&mut self, group_id: &str, name: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let now = self.now();
        let author = Self::group_author(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(groups) = self.groups.as_mut() else {
            return Err(ErrorCode::NoIdentity);
        };
        let previous = groups.clone();
        let result = match groups.rename(&author, group_id, name, now) {
            Ok(result) => result,
            Err(error) => {
                self.groups = Some(previous);
                return Err(Self::group_error(&error));
            }
        };
        self.finish_group_result(result, Some(previous), Vec::new())
    }

    /// Write to a group: stored once, with one outbox entry per other member, each sent when that member's link is up.
    pub fn send_group_message(
        &mut self,
        group_id: &str,
        text: &str,
        reply_to: Option<&MessageId>,
    ) -> Result<MessageId, ErrorCode> {
        self.send_group_message_with_schedule(group_id, text, reply_to, None)
    }

    fn send_group_message_with_schedule(
        &mut self,
        group_id: &str,
        text: &str,
        reply_to: Option<&MessageId>,
        schedule_update: Option<StorageOp>,
    ) -> Result<MessageId, ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let groups = self.groups.as_ref().ok_or(ErrorCode::NoIdentity)?;
        if !groups.is_member(group_id, own.as_str()) {
            return Err(ErrorCode::NoSuchGroup);
        }
        let recipients: Vec<UserId> = groups
            .recipients(group_id)
            .iter()
            .filter_map(|u| UserId::new(u.as_str()).ok())
            .collect();
        self.require_outbox_room(recipients.len())?;
        let gid = GroupId::new(group_id).map_err(|_| ErrorCode::NoSuchGroup)?;
        let reply = match reply_to {
            None => None,
            Some(id) => {
                let m = self.message(id).ok_or(ErrorCode::UnknownMessage)?;
                Some(ReplyRef::quoting(
                    &m.message.message_id,
                    &m.message.sender_id,
                    &m.message.text,
                ))
            }
        };
        let id = self.new_message_id()?;
        let now = self.now();
        let mut message =
            ChatMessage::outgoing(own, text, now, id.clone(), reply).map_err(|e| match e {
                privcord_domain::DomainError::EmptyMessage => ErrorCode::EmptyMessage,
                _ => ErrorCode::MessageTooLong,
            })?;
        // Alone in the group: there is nobody to wait for, so it must not sit "waiting to send" forever.
        if recipients.is_empty() {
            message.delivery_state = DeliveryState::Sent;
        }
        let conversation = ConversationId::Group(gid);
        let row = StoredMessage {
            conversation: conversation.clone(),
            message,
        };
        let entries: Vec<OutboxEntry> = recipients
            .iter()
            .map(|r| OutboxEntry {
                message_id: id.clone(),
                recipient: r.clone(),
                attempts: 0,
                next_try_ms: now,
                expires_at_ms: Some(now.saturating_add(TEXT_DELIVERY_WINDOW_MS)),
                can_cancel_group_send: true,
            })
            .collect();
        let mut ops = vec![StorageOp::InsertMessage(row.clone())];
        ops.extend(entries.iter().cloned().map(StorageOp::PutOutbox));
        ops.extend(schedule_update);
        self.ports.storage.apply(&ops)?;
        self.remember(row);
        self.outbox.extend(entries);
        self.hub.publish(EngineEvent::MessageAdded {
            conversation,
            message_id: id.clone(),
            own: true,
        });
        for r in &recipients {
            self.flush_person(r);
        }
        self.connect_now(&recipients);
        Ok(id)
    }

    /// We have something for these people and no link to some of them: dial those now (forgetting any retry delay), so
    /// two members who are both online talk directly. Passing it through other members (`tick_group_mesh`) is only the
    /// fallback for when that does not work out within a few seconds.
    fn connect_now(&mut self, people: &[UserId]) {
        // Not on every send: a dial tried in the last half minute is still under way or just failed, and sending several
        // messages to someone offline must not turn the backoff into a dial per message.
        let now = self.now();
        let mut any = false;
        for uid in people {
            if !self.contacts.contains_key(uid) || self.person_ready(uid) {
                continue;
            }
            for addr in self.addresses_of(uid) {
                let recent = self.peers.get(&addr).is_some_and(|p| {
                    p.attempts > 0 && now - p.last_attempt_at < RECONNECT_ON_SEND_AFTER_MS
                });
                if !recent {
                    self.reset_dial_backoff(Some(&addr));
                    any = true;
                }
            }
        }
        if any {
            self.request_dials(now);
        }
    }

    /// Send one of our own messages again from the start: after a friend refused it (a file that arrived while they were busy,
    /// say), or when the person taps "retry". Everyone it was for gets it again; receivers ignore a message they have.
    pub fn retry_message(&mut self, id: &MessageId) -> Result<(), ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let row = self.messages.meta(id).ok_or(ErrorCode::UnknownMessage)?;
        // A message deleted for everyone has no text left: the receiver drops it unanswered, so a retry would queue
        // it for ever.
        if row.sender_id != own
            || row.delivery_state == DeliveryState::Read
            || self.deleted.contains(id)
        {
            return Err(ErrorCode::UnknownMessage);
        }
        let recipients: Vec<UserId> = match &row.conversation {
            ConversationId::Direct(p) => vec![p.clone()],
            // Out of the group: there is nobody left to send it to.
            ConversationId::Group(g)
                if !self
                    .groups
                    .as_ref()
                    .is_some_and(|gr| gr.is_member(g.as_str(), own.as_str())) =>
            {
                return Err(ErrorCode::NoSuchGroup);
            }
            ConversationId::Group(g) => self
                .groups
                .as_ref()
                .map(|gr| {
                    gr.recipients(g.as_str())
                        .iter()
                        .filter_map(|u| UserId::new(u.as_str()).ok())
                        .collect()
                })
                .unwrap_or_default(),
            ConversationId::Channel(_) => return Ok(()),
        };
        let additional = recipients
            .iter()
            .filter(|r| {
                !self
                    .outbox
                    .iter()
                    .any(|o| &o.message_id == id && &o.recipient == *r)
            })
            .count();
        self.require_outbox_room(additional)?;
        let now = self.now();
        let expires_at_ms = match row.kind {
            MessageKind::Text => Some(now.saturating_add(TEXT_DELIVERY_WINDOW_MS)),
            MessageKind::File => Some(now.saturating_add(FILE_DELIVERY_WINDOW_MS)),
        };
        let entries: Vec<OutboxEntry> = recipients
            .iter()
            .map(|r| OutboxEntry {
                message_id: id.clone(),
                recipient: r.clone(),
                attempts: 0,
                next_try_ms: now,
                expires_at_ms,
                can_cancel_group_send: false,
            })
            .collect();
        // Nobody else left in the group: nothing will acknowledge it, so it must not go back to "waiting to send".
        let state = if entries.is_empty() {
            DeliveryState::Sent
        } else {
            DeliveryState::Queued
        };
        let mut ops = vec![StorageOp::SetDelivery {
            id: id.clone(),
            state,
            read_at: None,
        }];
        ops.extend(entries.iter().cloned().map(StorageOp::PutOutbox));
        self.ports.storage.apply(&ops)?;
        self.messages.set_delivery(id, state, None);
        // It is owed to someone again, so its text comes back into memory (sealed) for the sends.
        if let Some(whole) = self.message(id) {
            self.messages.warm(whole);
        }
        // Replace existing deadlines only after the durable outbox update succeeds.
        self.outbox
            .retain(|o| &o.message_id != id || !recipients.contains(&o.recipient));
        self.sealed.reset_message_retry(id);
        self.outbox.extend(entries);
        self.hub.publish(EngineEvent::MessageStatusChanged {
            message_id: id.clone(),
            status: state,
        });
        for r in &recipients {
            self.flush_person(r);
        }
        Ok(())
    }

    fn on_group_message(&mut self, peer: &UserId, value: &Value) {
        let who = &Self::person_of(peer);
        let Some(GroupFrame::Message(m)) = GroupFrame::parse(value) else {
            return;
        };
        let Some(groups) = self.groups.as_ref() else {
            return;
        };
        match groups.check_message(who.as_str(), &m.group_id) {
            MessageVerdict::Ok => {}
            MessageVerdict::UnknownGroup => {
                // The group's history may be a moment behind the message: hold it. A full buffer drops it, and with no
                // acknowledgement the sender sends it again.
                let now = self.now();
                self.pending_group
                    .hold(&m.group_id, who.as_str(), value.clone(), now);
                return;
            }
            MessageVerdict::NotMember => return,
        }
        let Ok(gid) = GroupId::new(m.group_id.as_str()) else {
            return;
        };
        if !id_is_from(&m.message_id, who) {
            return;
        }
        let ack = |core: &mut Self, id: &MessageId| {
            let at = core.now();
            core.send_ack(peer, id, at);
        };
        if self.messages.contains_key(&m.message_id) || self.synced_message_removed(&m.message_id) {
            ack(self, &m.message_id);
            return;
        }
        let message = ChatMessage {
            message_id: m.message_id.clone(),
            client_message_id: m.message_id.clone(),
            sender_id: who.clone(),
            text: m.text,
            client_created_at: m.client_created_at,
            kind: privcord_domain::message::MessageKind::Text,
            transport: self.inbound_transport(),
            delivery_state: DeliveryState::Delivered,
            reply_to: m.reply_to,
            read_at: None,
        };
        let conversation = ConversationId::Group(gid);
        let row = StoredMessage {
            conversation: conversation.clone(),
            message: message.clone(),
        };
        if self
            .ports
            .storage
            .apply(&[StorageOp::InsertMessage(row.clone())])
            .is_err()
        {
            return;
        }
        self.remember(row);
        self.hub.publish(EngineEvent::MessageAdded {
            conversation: conversation.clone(),
            message_id: message.message_id.clone(),
            own: false,
        });
        let (preview, mentioned) = group_mention_preview(&message.text, self.uid.as_ref());
        self.notify_message_with_mention(
            Notification::MessageReceived {
                conversation,
                sender: who.clone(),
                preview: preview.chars().take(80).collect(),
                silent: false,
            },
            mentioned,
        );
        ack(self, &message.message_id);
    }

    /* ---------------------------------------------------------------- files */

    /// Keep a file message and its bytes together with one outbox entry per recipient, then try to send.
    fn queue_file(
        &mut self,
        conversation: ConversationId,
        recipients: Vec<UserId>,
        name: &str,
        mime: &str,
        body: FileBody,
        reply_to: Option<&MessageId>,
    ) -> Result<MessageId, ErrorCode> {
        let staged = match &body {
            FileBody::Staged { id, .. } => Some(id.clone()),
            FileBody::Bytes(_) => None,
        };
        let result = self.queue_file_body(conversation, recipients, name, mime, body, reply_to);
        if let Some(id) = staged {
            // Whatever came of it, the staged file is no longer waiting for this call.
            self.staging.remove(&id);
            if result.is_err() {
                let _ = self.ports.storage.part_drop(&id);
            }
        }
        result
    }

    fn queue_file_body(
        &mut self,
        conversation: ConversationId,
        recipients: Vec<UserId>,
        name: &str,
        mime: &str,
        body: FileBody,
        reply_to: Option<&MessageId>,
    ) -> Result<MessageId, ErrorCode> {
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        // A group's members each get the whole file: only a direct chat takes a big one.
        let size = match &body {
            FileBody::Bytes(b) => b.len(),
            FileBody::Staged { size, .. } => *size,
        };
        if matches!(conversation, ConversationId::Group(_))
            && size > privcord_domain::limits::MAX_GROUP_FILE_BYTES
        {
            return Err(ErrorCode::BadFile);
        }
        self.require_outbox_room(recipients.len())?;
        let needs_staging_space = matches!(&body, FileBody::Bytes(_));
        if size == 0 || size > privcord_domain::limits::MAX_FILE_BYTES {
            return Err(ErrorCode::BadFile);
        }
        if self.file_quota_exceeded(size)?
            || (needs_staging_space && self.file_disk_space_insufficient(size))
        {
            return Err(ErrorCode::DiskFull);
        }
        let reply = match reply_to {
            None => None,
            Some(id) => {
                let m = self.message(id).ok_or(ErrorCode::UnknownMessage)?;
                Some(ReplyRef::quoting(
                    &m.message.message_id,
                    &m.message.sender_id,
                    &m.message.text,
                ))
            }
        };
        let id = match &body {
            FileBody::Staged { id, .. } => id.clone(),
            FileBody::Bytes(_) => self.new_message_id()?,
        };
        let now = self.now();
        let group_id = match &conversation {
            ConversationId::Group(g) => Some(g.as_str().to_owned()),
            _ => None,
        };
        let offer = match &body {
            FileBody::Bytes(bytes) => {
                FileOffer::make(id.clone(), group_id, name, mime, bytes, now, reply.clone())
            }
            FileBody::Staged { size, sha256, .. } => FileOffer::describe(
                id.clone(),
                group_id,
                name,
                mime,
                *size,
                sha256.clone(),
                now,
                reply.clone(),
            ),
        }
        .map_err(|_| ErrorCode::BadFile)?;
        let to_self = matches!(&conversation, ConversationId::Direct(peer) if peer == &own);
        let message = ChatMessage {
            message_id: id.clone(),
            client_message_id: id.clone(),
            sender_id: own,
            // As in the apps, a file message's text is its (cleaned) name.
            text: offer.name.clone(),
            client_created_at: now,
            kind: MessageKind::File,
            transport: TransportKind::P2p,
            delivery_state: if to_self {
                DeliveryState::Read
            } else if recipients.is_empty() {
                // Alone in the group: nobody will acknowledge it, so it must not sit "waiting to send" for ever.
                DeliveryState::Sent
            } else {
                DeliveryState::Queued
            },
            reply_to: reply,
            read_at: to_self.then_some(now),
        };
        let row = StoredMessage {
            conversation: conversation.clone(),
            message,
        };
        let entries: Vec<OutboxEntry> = recipients
            .iter()
            .map(|r| OutboxEntry {
                message_id: id.clone(),
                recipient: r.clone(),
                attempts: 0,
                next_try_ms: now,
                expires_at_ms: Some(now.saturating_add(FILE_DELIVERY_WINDOW_MS)),
                can_cancel_group_send: false,
            })
            .collect();
        let mut ops = vec![
            StorageOp::InsertMessage(row.clone()),
            match body {
                FileBody::Bytes(bytes) => StorageOp::PutFile(StoredFile {
                    message_id: id.clone(),
                    name: offer.name,
                    mime: offer.mime,
                    bytes,
                }),
                FileBody::Staged { .. } => StorageOp::CommitPart {
                    message_id: id.clone(),
                    name: offer.name,
                    mime: offer.mime,
                },
            },
        ];
        ops.extend(entries.iter().cloned().map(StorageOp::PutOutbox));
        self.ports.storage.apply(&ops)?;
        self.remember(row);
        self.outbox.extend(entries);
        self.hub.publish(EngineEvent::MessageAdded {
            conversation,
            message_id: id.clone(),
            own: true,
        });
        for r in &recipients {
            self.flush_person(r);
        }
        self.connect_now(&recipients);
        Ok(id)
    }

    /// Send a file (at most 8 MB) to one person.
    pub fn send_file(
        &mut self,
        peer: &UserId,
        name: &str,
        mime: &str,
        bytes: impl Into<FileBody>,
        reply_to: Option<&MessageId>,
    ) -> Result<MessageId, ErrorCode> {
        let bytes = bytes.into();
        self.require_live()?;
        let to_self = self.uid.as_ref() == Some(peer);
        if !to_self && !self.contacts.contains_key(peer) {
            return Err(ErrorCode::UnknownContact);
        }
        if !to_self && !self.may_start_direct(peer) {
            return Err(ErrorCode::DirectNotAllowed);
        }
        self.queue_file(
            ConversationId::Direct(peer.clone()),
            if to_self {
                Vec::new()
            } else {
                vec![peer.clone()]
            },
            name,
            mime,
            bytes,
            reply_to,
        )
    }

    /// Send a file to every other member of a group.
    pub fn send_group_file(
        &mut self,
        group_id: &str,
        name: &str,
        mime: &str,
        bytes: impl Into<FileBody>,
        reply_to: Option<&MessageId>,
    ) -> Result<MessageId, ErrorCode> {
        let bytes = bytes.into();
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let groups = self.groups.as_ref().ok_or(ErrorCode::NoIdentity)?;
        if !groups.is_member(group_id, own.as_str()) {
            return Err(ErrorCode::NoSuchGroup);
        }
        let recipients = groups
            .recipients(group_id)
            .iter()
            .filter_map(|u| UserId::new(u.as_str()).ok())
            .collect();
        let gid = GroupId::new(group_id).map_err(|_| ErrorCode::NoSuchGroup)?;
        self.queue_file(
            ConversationId::Group(gid),
            recipients,
            name,
            mime,
            bytes,
            reply_to,
        )
    }

    /// Reserves the id of a file the caller is about to stage in the database piece by piece. Until it is sent (or given
    /// up with [`release_file_id`](Self::release_file_id)) the staged bytes are not swept away.
    pub fn reserve_file_id(&mut self) -> Result<MessageId, ErrorCode> {
        self.require_live()?;
        let id = self.new_message_id()?;
        let now = self.now();
        self.staging.insert(id.clone(), now);
        Ok(id)
    }

    /// Gives up a reserved id: whatever was staged under it is removed.
    pub fn release_file_id(&mut self, id: &MessageId) {
        self.staging.remove(id);
        let _ = self.ports.storage.part_drop(id);
    }

    /// The bytes of a stored file message.
    pub fn file(&self, id: &MessageId) -> Result<Option<StoredFile>, ErrorCode> {
        Ok(self.ports.storage.file(id)?)
    }

    fn decline(&mut self, peer: &UserId, id: &MessageId, reason: DeclineReason) {
        self.send_secure(peer, &declined_frame(id, reason));
    }

    /// Whether a new attachment would exceed the retained file quota.
    pub(crate) fn file_quota_exceeded(&self, offered: usize) -> Result<bool, ErrorCode> {
        self.messages
            .iter()
            .filter(|(_, m)| m.kind == MessageKind::File)
            .try_fold(0u64, |stored, (id, _)| {
                let size = self
                    .ports
                    .storage
                    .file_info(id)?
                    .map_or(0, |info| info.size);
                Ok(stored.saturating_add(size))
            })
            .map(|stored| over_storage_cap(stored, offered))
    }

    fn file_disk_space_insufficient(&self, offered: usize) -> bool {
        self.ports
            .storage
            .free_bytes()
            .is_some_and(|free| free < free_space_needed(offered))
    }

    fn on_file_offer(&mut self, peer: &UserId, frame: &Value) {
        let who = &Self::person_of(peer);
        let Some(offer) = FileOffer::from_frame(frame) else {
            return;
        };
        let id = offer.message_id.clone();
        if !id_is_from(&id, who) {
            return;
        }
        let (group, name, size) = (offer.group_id.clone(), offer.name.clone(), offer.size);
        match &offer.group_id {
            None => {
                let trust = self
                    .contacts
                    .get(who)
                    .map_or(ContactTrust::Introduced, |c| c.stored.trust);
                if !accepts_direct(trust, self.group_only) {
                    self.decline(peer, &id, DeclineReason::DirectNotAccepted);
                    return;
                }
            }
            Some(g) => match self
                .groups
                .as_ref()
                .map(|c| c.check_message(who.as_str(), g))
            {
                Some(MessageVerdict::Ok) => {}
                Some(MessageVerdict::UnknownGroup) => {
                    // As with a group message: held until the group's history catches up (taken up then, not at the
                    // sender's next offer minutes later). A full buffer drops it, and the sender offers again.
                    let now = self.now();
                    self.pending_group
                        .hold(g, peer.as_str(), frame.clone(), now);
                    return;
                }
                _ => return,
            },
        }
        // Already have it or removed it: acknowledge again and store nothing.
        if self.messages.contains_key(&id) || self.synced_message_removed(&id) {
            let at = self.now();
            self.send_ack(peer, &id, at);
            return;
        }
        // The same file offered again while it is arriving (the sender's retry timer ran out) is not a new start: say where
        // we are and carry on. Otherwise start from what an earlier try left (nothing if there is none).
        let continuing = self.peers.get(peer).is_some_and(|p| p.files.holds(&offer));
        // Several devices of one account can offer the same id. The staging
        // file is keyed by message id, so two assemblers must never write it.
        if self
            .peers
            .iter()
            .any(|(address, p)| address != peer && p.files.active_offer(&id).is_some())
        {
            self.decline(peer, &id, DeclineReason::Busy);
            return;
        }

        // A contact cannot fill the disk: past a total of files kept on this device, new offers are declined.
        // Past the cap, or a disk with no room for it: the wire says "too large" (older apps know no other reason), but the
        // person here is told it is their room that ran out: they would otherwise never learn why a friend's file did not
        // arrive. A disk is only asked when the offer is new, and only for files too big to be a small message.
        let no_room = !continuing
            && (self.file_quota_exceeded(size).unwrap_or(true)
                || self.file_disk_space_insufficient(size));
        if no_room {
            self.hub.publish(EngineEvent::FileTurnedAway { name, size });
            self.decline(peer, &id, DeclineReason::TooLarge);
            return;
        }
        if !continuing {
            self.free_quiet_transfers(peer);
        }
        let outcome = if continuing {
            BeginOutcome::Ok
        } else {
            let staged = self.staged_chunks(&offer);
            let held = if staged == 0 {
                self.take_partial(&offer)
            } else {
                Vec::new()
            };
            let store = Box::new(if staged > 0 {
                filestream::StagedChunks::resumed(self.ports.storage.clone(), &id, size, staged)
            } else {
                // Not what an earlier attempt left: nothing of it is kept.
                let _ = self.ports.storage.part_drop(&id);
                filestream::StagedChunks::new(self.ports.storage.clone(), &id, size)
            });
            self.peers
                .get_mut(peer)
                .map(|p| {
                    if staged > 0 {
                        p.files.begin_staged(offer, staged, store)
                    } else {
                        p.files.begin_with(offer, held, store)
                    }
                })
                .unwrap_or(BeginOutcome::Busy)
        };
        match outcome {
            BeginOutcome::Ok => {
                let now = self.now();
                if let Some(p) = self.peers.get_mut(peer) {
                    p.file_seen.insert(id.clone(), now);
                }
                let conversation = match group {
                    None => Some(ConversationId::Direct(who.clone())),
                    Some(g) => GroupId::new(g.as_str()).ok().map(ConversationId::Group),
                };
                self.send_have(peer, &id);
                if let Some(conversation) = conversation {
                    self.hub.publish(EngineEvent::FileIncoming {
                        conversation,
                        sender: who.clone(),
                        message_id: id,
                        name,
                        size,
                    });
                }
            }
            BeginOutcome::TooLarge => self.decline(peer, &id, DeclineReason::TooLarge),
            BeginOutcome::Busy => self.decline(peer, &id, DeclineReason::Busy),
        }
    }

    /// Transfers from this person that have not moved for a while (the sender paused or deleted them, which nothing
    /// tells us) give up their slot: kept as a checkpoint, so they go on from there if the sender comes back. Without
    /// this, two paused files blocked every other file from that person until the link dropped.
    fn free_quiet_transfers(&mut self, peer: &UserId) {
        const QUIET_MS: i64 = 60_000;
        let now = self.now();
        let quiet: Vec<MessageId> = self
            .peers
            .get(peer)
            .map(|p| {
                p.files
                    .active_ids()
                    .into_iter()
                    .filter(|id| now - p.file_seen.get(id).copied().unwrap_or(0) > QUIET_MS)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(p) = self.peers.get_mut(peer) {
            let active: HashSet<MessageId> = p.files.active_ids().into_iter().collect();
            p.file_seen.retain(|id, _| active.contains(id));
        }
        for id in quiet {
            self.save_partial(peer, &id);
            if let Some(p) = self.peers.get_mut(peer) {
                p.files.abort(&id);
                p.file_seen.remove(&id);
            }
            self.finish_progress(&id);
        }
    }

    fn on_file_chunk(&mut self, peer: &UserId, frame: &Value) {
        let Some(chunk) = FileChunk::from_frame(frame) else {
            return;
        };
        let id = chunk.message_id.clone();
        // A chunk of a transfer we are not receiving (left over from before a reconnect): nothing to refuse, just drop it.
        if self
            .peers
            .get(peer)
            .is_none_or(|p| p.files.progress(&id).is_none())
        {
            return;
        }
        // The file was stored meanwhile (fetched from another device of ours): it is here, so the transfer ends and the
        // sender is told so. Writing on would reset the stored file's rows.
        if self.ports.storage.file_info(&id).ok().flatten().is_some() {
            if let Some(p) = self.peers.get_mut(peer) {
                p.files.abort(&id);
            }
            self.finish_progress(&id);
            self.drop_partial(&id);
            let at = self.now();
            self.send_ack(peer, &id, at);
            return;
        }
        let now = self.now();
        let result = match self.peers.get_mut(peer) {
            Some(p) => {
                p.file_seen.insert(id.clone(), now);
                p.files.chunk(&chunk)
            }
            None => return,
        };
        match result {
            AssembleResult::More => {
                let next = self.peers.get(peer).and_then(|p| p.files.next_index(&id));
                if let Some(n) = next {
                    if n % privcord_domain::limits::FILE_ACK_EVERY == 0 {
                        self.send_ack_progress(peer, &id, n);
                    }
                    if n % resume::PART_EVERY == 0 {
                        self.save_partial(peer, &id);
                    }
                }
                let fraction = self
                    .peers
                    .get(peer)
                    .and_then(|p| p.files.progress(&id))
                    .unwrap_or(0.0);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let percent = (fraction.clamp(0.0, 1.0) * 100.0) as u8;
                self.hub.publish(EngineEvent::FileProgress {
                    message_id: id,
                    percent,
                });
            }
            AssembleResult::Failed(reason) => {
                self.finish_progress(&id);
                self.drop_partial(&id);
                let _ = self.ports.storage.part_drop(&id);
                self.decline(peer, &id, reason);
            }
            AssembleResult::Done { offer, bytes } => {
                self.finish_progress(&id);
                self.drop_partial(&id);
                self.store_received_file(peer, *offer, bytes);
            }
        }
    }

    /// Tell the app a transfer is over (arrived or abandoned) so it stops showing a progress bar.
    fn finish_progress(&mut self, id: &MessageId) {
        self.hub.publish(EngineEvent::FileProgress {
            message_id: id.clone(),
            percent: 100,
        });
    }

    fn store_received_file(&mut self, peer: &UserId, offer: FileOffer, bytes: Vec<u8>) {
        if self.synced_message_removed(&offer.message_id) {
            let _ = self.ports.storage.part_drop(&offer.message_id);
            let at = self.now();
            self.send_ack(peer, &offer.message_id, at);
            return;
        }
        let who = &Self::person_of(peer);
        let permitted = match &offer.group_id {
            None => self
                .contacts
                .get(who)
                .is_some_and(|c| accepts_direct(c.stored.trust, self.group_only)),
            Some(group) => self.groups.as_ref().is_some_and(|g| {
                matches!(g.check_message(who.as_str(), group), MessageVerdict::Ok)
            }),
        };
        if !permitted {
            let _ = self.ports.storage.part_drop(&offer.message_id);
            self.decline(peer, &offer.message_id, DeclineReason::DirectNotAccepted);
            return;
        }
        let conversation = match &offer.group_id {
            None => ConversationId::Direct(who.clone()),
            Some(g) => match GroupId::new(g.as_str()) {
                Ok(g) => ConversationId::Group(g),
                Err(_) => return,
            },
        };
        let message = ChatMessage {
            message_id: offer.message_id.clone(),
            client_message_id: offer.message_id.clone(),
            sender_id: who.clone(),
            text: offer.name.clone(),
            client_created_at: offer.client_created_at,
            kind: MessageKind::File,
            transport: self.inbound_transport(),
            delivery_state: DeliveryState::Delivered,
            reply_to: offer.reply_to.clone(),
            read_at: None,
        };
        let row = StoredMessage {
            conversation: conversation.clone(),
            message: message.clone(),
        };
        // A file that arrived in memory is stored as it is; one that was staged in the database (no bytes here: a file is
        // never empty) becomes the message's file in the same write.
        let file_op = if bytes.is_empty() {
            StorageOp::CommitPart {
                message_id: offer.message_id.clone(),
                name: offer.name.clone(),
                mime: offer.mime.clone(),
            }
        } else {
            StorageOp::PutFile(StoredFile {
                message_id: offer.message_id.clone(),
                name: offer.name.clone(),
                mime: offer.mime,
                bytes,
            })
        };
        let ops = [StorageOp::InsertMessage(row.clone()), file_op];
        // Not stored, so not acknowledged: the sender will send it again.
        if self.ports.storage.apply(&ops).is_err() {
            let _ = self.ports.storage.part_drop(&offer.message_id);
            return;
        }
        self.remember(row);
        self.hub.publish(EngineEvent::MessageAdded {
            conversation: conversation.clone(),
            message_id: message.message_id.clone(),
            own: false,
        });
        self.notify_message(Notification::MessageReceived {
            conversation,
            sender: who.clone(),
            preview: privcord_domain::files::file_preview_text(&offer.name),
            silent: false,
        });
        let at = self.now();
        self.send_ack(peer, &message.message_id, at);
    }

    /* ---------------------------------------------------------------- channels and the mesh */

    fn persist_channels(&mut self) -> Result<(), ErrorCode> {
        let names: Vec<&String> = self.channels.keys().collect();
        let value = serde_json::to_vec(&names).map_err(|_| ErrorCode::Storage)?;
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_CHANNELS.into(),
            value,
        }])?;
        Ok(())
    }

    /// Join a public channel by name ("#General Chat" becomes "general-chat"). Returns the normalised name.
    pub fn join_channel(&mut self, raw: &str) -> Result<String, ErrorCode> {
        self.require_live()?;
        let name = normalize_channel_name(raw).ok_or(ErrorCode::BadChannel)?;
        if self.channels.contains_key(&name) {
            return Ok(name);
        }
        self.channels.insert(name.clone(), derive_channel(&name)?);
        if let Err(e) = self.persist_channels() {
            self.channels.remove(&name);
            return Err(e);
        }
        Ok(name)
    }

    /// Stop listening to a channel. Its saved messages stay.
    pub fn leave_channel(&mut self, raw: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let name = normalize_channel_name(raw).ok_or(ErrorCode::BadChannel)?;
        if let Some(keys) = self.channels.remove(&name) {
            if let Err(e) = self.persist_channels() {
                self.channels.insert(name, keys);
                return Err(e);
            }
            if self.channel_subscribed.remove(&keys.mailbox) {
                self.ports.transport.signal_unsubscribe(&keys.mailbox);
            }
            // The chat list names a channel `chan:<name>`; nothing pinned, archived or muted stays for one we left.
            let id = ConversationId::Channel(name.clone()).storage_key();
            self.forget_chat_prefs(&id);
            self.forget_chat_prefs(&name);
            self.record();
        }
        Ok(())
    }

    /// Listen on the mailbox of every channel we joined, once signaling is up (the adapter opens the sockets).
    fn tick_channels(&mut self) {
        if !self.ports.transport.signal_available() {
            self.channel_subscribed.clear();
            return;
        }
        let mailboxes: Vec<String> = self.channels.values().map(|k| k.mailbox.clone()).collect();
        for m in mailboxes {
            if !self.channel_subscribed.contains(&m)
                && self.ports.transport.signal_subscribe(&m).is_ok()
            {
                self.channel_subscribed.insert(m);
            }
        }
    }

    /// Hand a channel message to the signaling service: a live copy always, and a stored copy (history for people who
    /// join later) only when store-and-forward is on. True if the service took at least one.
    fn put_channel(&self, mailbox: &str, blob: &SealedBlob) -> bool {
        let text = blob.encode();
        let live = self
            .ports
            .transport
            .signal_put(mailbox, &text, PutKind::Sig, 120)
            .is_ok();
        let stored = self.store_forward()
            && self
                .ports
                .transport
                .signal_put(
                    mailbox,
                    &text,
                    PutKind::Msg,
                    u32::try_from(privcord_crypto::channel::CHANNEL_TTL_SEC).unwrap_or(86_400),
                )
                .is_ok();
        live || stored
    }

    fn channel_webrtc_ready(&self, peer: &UserId) -> bool {
        self.peers
            .get(peer)
            .is_some_and(|link| link.ready() && matches!(link.session, Some(Session::Legacy(_))))
    }

    /// Share an area post with a connected contact only after a recent authenticated post from them in the same room.
    fn put_location_channel(&mut self, name: &str, blob: &SealedBlob, now: i64) -> bool {
        if location_channel_code(name).is_none() {
            return false;
        }
        let conversation = ConversationId::Channel(name.to_owned());
        let Ok((recent, _)) = self.messages.page(&conversation, None, 64) else {
            return false;
        };
        let since = now.saturating_sub(30 * 60 * 1000);
        let members: BTreeSet<_> = recent
            .iter()
            .filter_map(|id| self.messages.meta(id))
            .filter(|message| {
                message.client_created_at >= since
                    && self.contacts.contains_key(&message.sender_id)
                    && !self.muted.contains(&message.sender_id)
            })
            .map(|message| message.sender_id.clone())
            .collect();
        let peers: Vec<_> = self
            .peers
            .keys()
            .filter(|peer| {
                self.channel_webrtc_ready(peer) && members.contains(&Self::person_of(peer))
            })
            .cloned()
            .collect();
        let frame =
            json!({ "v": PROTOCOL_VERSION, "kind": "location_channel", "blob": blob.encode() });
        let mut sent = false;
        for peer in peers {
            sent |= self.send_secure(&peer, &frame);
        }
        sent
    }

    /// Write to a channel you joined: sealed, signed, stored, sent through the signaling service and flooded over the
    /// mesh to every neighbour (and carried for neighbours that arrive later). Nobody is told it arrived: a channel is a
    /// broadcast.
    pub fn send_channel_message(&mut self, raw: &str, text: &str) -> Result<MessageId, ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let name = normalize_channel_name(raw).ok_or(ErrorCode::BadChannel)?;
        let now = self.now();
        let card = self.own_contact_card(self.display_name.as_deref())?;
        let author = Self::author_of(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(keys) = self.channels.get(&name) else {
            return Err(ErrorCode::NotJoined);
        };
        let mailbox = keys.mailbox.clone();
        let blob = seal_channel_message(keys, &author, &card, text, now, &mut *self.ports.entropy)
            .map_err(|e| match e {
                CryptoError::EmptyMessage => ErrorCode::EmptyMessage,
                other => ErrorCode::from(other),
            })?;
        let id = MessageId::new(privcord_domain::mesh::packet_id(&blob))
            .map_err(|_| ErrorCode::Crypto)?;
        let text: String = privcord_domain::text::js_trim(text)
            .chars()
            .take(privcord_domain::limits::MAX_CHANNEL_TEXT)
            .collect();
        let out = self
            .mesh
            .inject(blob.clone(), u64::try_from(now).unwrap_or(0));
        let over_webrtc = self.put_location_channel(&name, &blob, now);
        let over_signaling = self.put_channel(&mailbox, &blob);
        // A signaling service is configured but took nothing, and no neighbour can carry it: say so instead of storing a
        // message that nobody will ever get. (With no service configured the mesh may still carry it later.)
        if self.ports.transport.signal_available()
            && !over_webrtc
            && !over_signaling
            && out.is_empty()
        {
            return Err(ErrorCode::NoSignaling);
        }
        let conversation = ConversationId::Channel(name);
        let row = StoredMessage {
            conversation: conversation.clone(),
            message: ChatMessage {
                message_id: id.clone(),
                client_message_id: id.clone(),
                sender_id: own,
                text,
                client_created_at: now,
                kind: MessageKind::Text,
                transport: TransportKind::P2p,
                delivery_state: DeliveryState::Sent,
                reply_to: None,
                read_at: None,
            },
        };
        self.ports
            .storage
            .apply(&[StorageOp::InsertMessage(row.clone())])?;
        self.remember(row);
        self.hub.publish(EngineEvent::MessageAdded {
            conversation,
            message_id: id.clone(),
            own: true,
        });
        self.mesh_send(out);
        Ok(id)
    }

    fn mesh_send(&mut self, outgoing: Vec<MeshOutgoing>) {
        for o in outgoing {
            let Ok(text) = serde_json::to_string(&o.packet) else {
                continue;
            };
            if self.ports.transport.send_raw(&o.link, &text).is_err() {
                // The radio refused: treat the link as gone so the next link-up hands everything over again.
                self.mesh.link_down(&o.link);
            }
        }
    }

    /// The radio found a mesh neighbour. It is handed everything we carry that it has not seen.
    pub fn mesh_link_up(&mut self, link: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let now = u64::try_from(self.now()).unwrap_or(0);
        let out = self.mesh.link_up(link, now);
        self.mesh_send(out);
        Ok(())
    }

    pub fn mesh_link_down(&mut self, link: &str) {
        self.mesh.link_down(link);
    }

    /// A packet came from a mesh neighbour. Garbage, oversize, repeats and flooding are dropped; the rest is passed
    /// on, and kept here if it is for a channel we joined.
    pub fn mesh_frame(&mut self, link: &str, text: &str) {
        if self.shut_down || text.len() > MAX_FRAME_BYTES {
            return;
        }
        let Ok(value) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let now = u64::try_from(self.now()).unwrap_or(0);
        let result = self.mesh.handle(&value, link, now);
        self.mesh_send(result.forward);
        if let Some(blob) = result.accepted {
            self.accept_channel_blob(&blob, Some(result.hops), None);
        }
    }

    /// Channel (storage key) to the radio hops its latest mesh message travelled (1 = from a neighbour). Gone once a
    /// direct link to the writer comes up.
    pub fn mesh_hops(&self) -> BTreeMap<String, u32> {
        self.mesh_hops
            .iter()
            .map(|(k, (h, _))| (k.clone(), *h))
            .collect()
    }

    /// A sealed blob for one of our channels, from the mesh or from the signaling service: open it, remember who wrote
    /// it, keep it, tell the app. Repeats, our own messages and people we muted are dropped.
    fn accept_channel_blob(
        &mut self,
        blob: &SealedBlob,
        mesh_hops: Option<u32>,
        direct_peer: Option<&UserId>,
    ) {
        let Ok(blob_value) = serde_json::to_value(blob) else {
            return;
        };
        let opened = self
            .channels
            .values()
            .find(|k| k.tag == blob.to)
            .and_then(|k| open_channel_message(k, &blob_value));
        let Some(m) = opened else {
            return;
        };
        if direct_peer.is_some_and(|peer| {
            location_channel_code(&m.channel).is_none() || Self::person_of(peer) != m.contact.uid
        }) {
            return;
        }
        let Ok(id) = MessageId::new(privcord_domain::mesh::packet_id(blob)) else {
            return;
        };
        if self.messages.contains_key(&id)
            || self.synced_message_removed(&id)
            || Some(&m.contact.uid) == self.uid.as_ref()
            || self.muted.contains(&m.contact.uid)
            // Posting as one of our friends with another signing key (a card can name someone else's uid).
            || self
                .contacts
                .get(&m.contact.uid)
                .is_some_and(|c| c.contact.card.sign != m.contact.card.sign)
        {
            return;
        }
        if let Some(n) = m.contact.card.name.as_ref().filter(|n| !n.is_empty()) {
            // Anyone can post under fresh identities: the name list stops growing at a cap (they show unnamed).
            let room = self.channel_people.len() < MAX_CHANNEL_PEOPLE
                || self.channel_people.contains_key(&m.contact.uid);
            if room && self.channel_people.get(&m.contact.uid) != Some(n) {
                self.channel_people.insert(m.contact.uid.clone(), n.clone());
                let list: Vec<(&str, &String)> = self
                    .channel_people
                    .iter()
                    .map(|(u, n)| (u.as_str(), n))
                    .collect();
                if let Ok(value) = serde_json::to_vec(&list) {
                    let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                        key: KV_CHANNEL_PEOPLE.into(),
                        value,
                    }]);
                }
            }
        }
        let conversation = ConversationId::Channel(m.channel.clone());
        if let Some(h) = mesh_hops {
            self.mesh_hops
                .insert(conversation.storage_key(), (h, m.contact.uid.clone()));
        }
        let row = StoredMessage {
            conversation: conversation.clone(),
            message: ChatMessage {
                message_id: id.clone(),
                client_message_id: id.clone(),
                sender_id: m.contact.uid.clone(),
                text: m.text.clone(),
                // The writer's clock is not trusted to be ahead of ours: a message dated in the future would stay "newest"
                // and push everyone else's out of the capped channel.
                client_created_at: m.at.min(self.now()),
                kind: MessageKind::Text,
                transport: TransportKind::P2p,
                delivery_state: DeliveryState::Delivered,
                reply_to: None,
                read_at: None,
            },
        };
        if self
            .ports
            .storage
            .apply(&[StorageOp::InsertMessage(row.clone())])
            .is_err()
        {
            return;
        }
        self.remember(row);
        let prune =
            self.messages
                .oldest_beyond(&conversation, MAX_CHANNEL_MESSAGES, MAX_CHANNEL_PRUNE);
        if !prune.is_empty() {
            // Recorded like "delete for me", so the account's other devices drop them too and a late copy is not taken again.
            if self.delete_here(&prune).is_ok() && prune.contains(&id) {
                // Older than everything kept: nothing to show.
                return;
            }
        }
        self.hub.publish(EngineEvent::MessageAdded {
            conversation: conversation.clone(),
            message_id: id,
            own: false,
        });
        self.notify_message(Notification::MessageReceived {
            conversation,
            sender: m.contact.uid,
            preview: m.text.chars().take(80).collect(),
            silent: false,
        });
    }

    /* ---------------------------------------------------------------- state */

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_window(None, &BTreeMap::new(), None).0
    }

    /// The snapshot with only the newest `per_chat` messages of each chat, so it stays the same size however long the
    /// history grows. What was left out is counted in `older` and comes by `messages_before`.
    pub fn snapshot_recent(&self, per_chat: usize) -> Snapshot {
        self.snapshot_window(Some(per_chat), &BTreeMap::new(), None)
            .0
    }

    /// Up to `limit` messages of a chat that came before `before` (the newest ones when `before` is `None`), oldest
    /// first.
    pub fn messages_before(
        &self,
        conversation: &ConversationId,
        before: Option<&MessageId>,
        limit: usize,
    ) -> Result<MessagePage, ErrorCode> {
        let (ids, more) = self.messages.page(conversation, before, limit)?;
        let messages: Vec<ChatMessage> =
            self.rows_for(&ids).into_iter().map(|r| r.message).collect();
        let files = messages
            .iter()
            .filter(|m| m.kind == MessageKind::File)
            .filter_map(|m| {
                let info = self.ports.storage.file_info(&m.message_id).ok().flatten()?;
                Some((m.message_id.clone(), info))
            })
            .collect();
        let reactions = messages
            .iter()
            .filter_map(|m| {
                let r = self.reactions.get(&m.message_id)?;
                Some((
                    m.message_id.clone(),
                    r.iter().map(|(u, e)| (u.clone(), e.clone())).collect(),
                ))
            })
            .collect();
        let deleted = messages
            .iter()
            .filter(|m| self.deleted.contains(&m.message_id))
            .map(|m| m.message_id.clone())
            .collect();
        let total = match conversation {
            ConversationId::Group(_) => self.conversation_others(conversation).len(),
            _ => 1,
        };
        let deliveries = messages
            .iter()
            .filter_map(|m| {
                let pending = self
                    .outbox
                    .iter()
                    .filter(|o| o.message_id == m.message_id)
                    .count();
                (pending > 0).then(|| DeliveryDetail {
                    message_id: m.message_id.clone(),
                    pending,
                    total,
                })
            })
            .collect();
        Ok(MessagePage {
            more,
            own_uid: self.uid.clone(),
            messages,
            files,
            reactions,
            deleted,
            deliveries,
        })
    }

    pub fn desktop_snapshot(
        &self,
        per_chat: usize,
        expanded: &BTreeMap<String, usize>,
        known: &BTreeMap<String, u64>,
    ) -> crate::api::DesktopWindow {
        let (snapshot, versions) = self.snapshot_window(Some(per_chat), expanded, Some(known));
        crate::api::DesktopWindow {
            snapshot,
            versions,
            prefs: self.prefs(),
        }
    }

    /// Quick Send needs only names and ids. Apply the same direct-chat and membership rules as the full view.
    pub fn send_recipients(&self) -> Vec<crate::api::SendRecipient> {
        let contacts = self
            .contacts
            .values()
            .filter(|c| self.may_start_direct(&c.stored.uid))
            .map(|c| crate::api::SendRecipient {
                id: c.stored.uid.to_string(),
                name: display_contact_name(&c.stored),
                group: false,
            });
        let groups =
            self.groups
                .iter()
                .flat_map(|g| g.my_groups())
                .map(|g| crate::api::SendRecipient {
                    id: g.group_id.clone(),
                    name: g.name.clone(),
                    group: true,
                });
        contacts.chain(groups).collect()
    }

    fn snapshot_window(
        &self,
        window: Option<usize>,
        expanded: &BTreeMap<String, usize>,
        known: Option<&BTreeMap<String, u64>>,
    ) -> (Snapshot, Vec<(String, u64)>) {
        let removals = self.pending_removals();
        let sync_confirmations = self.device_sync_confirmations();
        let media_report_times = self.sync_report_times();
        let local_media_report = self.local_media_sync_report();
        // Safety numbers cover the account key, which every device of the account knows.
        let own = self.account.as_ref().map(|(sign, _)| sign);
        let contacts = self
            .contacts
            .values()
            .map(|c| ContactView {
                uid: c.stored.uid.clone(),
                name: c.stored.name.clone(),
                display_name: display_contact_name(&c.stored),
                introduced_by: c.stored.introduced_by.clone(),
                trust: c.stored.trust,
                checked: c.stored.checked,
                safety_number: own
                    .and_then(|s| derive_safety_number(s, &c.contact.card.sign).ok())
                    .unwrap_or_default(),
                connection: self.person_state(&c.stored.uid),
                can_message: self.may_start_direct(&c.stored.uid),
                awaiting_acceptance: self.awaiting_acceptance(&c.stored.uid),
                chat_requested: self.chat_requested(&c.stored.uid),
            })
            .collect();
        let groups = self.groups.as_ref().map_or_else(Vec::new, |g| {
            g.my_groups()
                .into_iter()
                .map(|s| GroupView {
                    am_admin: self
                        .uid
                        .as_ref()
                        .and_then(|u| s.members.get(u.as_str()))
                        .is_some_and(|m| m.role == Role::Admin),
                    full: s.members.len() >= privcord_domain::limits::MAX_GROUP_MEMBERS,
                    max_members: privcord_domain::limits::MAX_GROUP_MEMBERS,
                    connected: s
                        .members
                        .keys()
                        .filter(|u| Some(u.as_str()) != self.uid.as_ref().map(UserId::as_str))
                        .filter(|u| {
                            UserId::new(u.as_str()).is_ok_and(|u| {
                                matches!(self.person_state(&u), ConnectionState::Connected { .. })
                            })
                        })
                        .count(),
                    group_id: s.group_id.clone(),
                    name: s.name.clone(),
                    created_by: s.created_by.clone(),
                    members: s
                        .members
                        .values()
                        .map(|m| (m.uid.clone(), m.role == Role::Admin))
                        .collect(),
                })
                .collect()
        });
        let (invite, requests, answer, lookup_pending) = self.invite_views();
        let deliveries = self.deliveries();
        let reactions = self.reaction_views();
        let files: Vec<(MessageId, privcord_ports::FileInfo)> = self
            .messages
            .file_ids()
            .filter_map(|id| {
                self.ports
                    .storage
                    .file_info(id)
                    .ok()
                    .flatten()
                    .map(|i| (id.clone(), i))
            })
            .collect();
        let versions = known.map_or_else(Vec::new, |_| {
            self.desktop_versions(
                window.unwrap_or_default(),
                expanded,
                &deliveries,
                &files,
                &reactions,
            )
        });
        let unchanged: BTreeSet<&str> = versions
            .iter()
            .filter_map(|(id, version)| {
                (known.and_then(|k| k.get(id)) == Some(version)).then_some(id.as_str())
            })
            .collect();
        let include = |chat: &ConversationId| {
            unchanged.is_empty() || !unchanged.contains(chat.storage_key().as_str())
        };
        let mut messages = Vec::new();
        let mut older = Vec::new();
        for (conv, skip, ids) in self.messages.chat_windows(window, expanded, include) {
            if skip > 0 {
                older.push((conv.clone(), skip));
            }
            if let Some(ids) = ids {
                let rows = self.rows_for(&ids);
                messages.push((conv.clone(), rows.into_iter().map(|r| r.message).collect()));
            }
        }
        let summaries = self.summaries(include);
        let usage = crate::api::UsageView {
            messages: self.messages.len() as u64,
            files: files.len() as u64,
            file_bytes: files.iter().map(|(_, f)| f.size).sum(),
            contacts: self.contacts.len() as u64,
            sync_entries: self.sync_log_len() as u64,
        };
        let snapshot = Snapshot {
            seq: self.hub.seq(),
            own_uid: self.uid.clone(),
            contacts,
            groups,
            summaries,
            deliveries,
            channels: self.channels.keys().cloned().collect(),
            reactions,
            deleted: self.deleted.iter().cloned().collect(),
            muted: self.muted.iter().cloned().collect(),
            invite,
            requests,
            answer,
            lookup_pending,
            messages,
            queued: self.outbox.len(),
            channel_people: self
                .channel_people
                .iter()
                .map(|(u, n)| (u.clone(), n.clone()))
                .collect(),
            files,
            legacy_groups: self.legacy_groups.clone(),
            devices: self
                .device_list
                .as_ref()
                .map(|l| {
                    l.active()
                        .map(|d| {
                            let last_seen = self.device_last_seen(&d.id);
                            let now = self.now();
                            crate::api::DeviceView {
                                id: d.id.clone(),
                                name: if d.name == devices::FIRST_NAME {
                                    devices::FIRST_NAME_ELSEWHERE.to_owned()
                                } else {
                                    d.name.clone()
                                },
                                added_at: d.added_at,
                                this_device: self.device_id.as_deref() == Some(d.id.as_str()),
                                last_seen,
                                sync_confirmed: sync_confirmations.get(d.id.as_str()).copied(),
                                media_sync_enabled: if self.device_id.as_deref()
                                    == Some(d.id.as_str())
                                {
                                    local_media_report.as_ref().map(|r| r.enabled)
                                } else {
                                    self.remote_media_sync_report(&d.id).map(|r| r.enabled)
                                },
                                media_pending_files: if self.device_id.as_deref()
                                    == Some(d.id.as_str())
                                {
                                    local_media_report
                                        .as_ref()
                                        .map(|r| i64::from(r.pending_files))
                                } else {
                                    self.remote_media_sync_report(&d.id)
                                        .map(|r| i64::from(r.pending_files))
                                },
                                media_pending_bytes: if self.device_id.as_deref()
                                    == Some(d.id.as_str())
                                {
                                    local_media_report
                                        .as_ref()
                                        .and_then(|r| i64::try_from(r.pending_bytes).ok())
                                } else {
                                    self.remote_media_sync_report(&d.id)
                                        .and_then(|r| i64::try_from(r.pending_bytes).ok())
                                },
                                media_reported_at: if self.device_id.as_deref()
                                    == Some(d.id.as_str())
                                {
                                    Some(now)
                                } else {
                                    media_report_times.get(&d.id).copied()
                                },
                                stale: now - last_seen.unwrap_or(d.added_at)
                                    >= removal::STALE_AFTER_MS,
                                removal_at: removals
                                    .iter()
                                    .find(|(r, _)| r == &d.id)
                                    .map(|(_, at)| at + removal::REMOVE_AFTER_MS),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default(),
            holds_account_key: self.identity.is_some(),
            sync_lost: self.sync_lost(),
            scheduled: self.scheduled(),
            usage,
            older,
        };
        (snapshot, versions)
    }

    /// Combine the row revision with metadata that can change independently of the message index.
    fn desktop_versions(
        &self,
        window: usize,
        expanded: &BTreeMap<String, usize>,
        deliveries: &[crate::DeliveryDetail],
        files: &[(MessageId, privcord_ports::FileInfo)],
        reactions: &[(MessageId, Vec<(UserId, String)>)],
    ) -> Vec<(String, u64)> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut by_chat: BTreeMap<&ConversationId, DefaultHasher> = self
            .messages
            .chat_versions()
            .map(|(chat, version)| {
                let mut hash = DefaultHasher::new();
                (
                    version,
                    self.uid.as_ref(),
                    window.saturating_add(message_store::extra_window(expanded, chat)),
                )
                    .hash(&mut hash);
                (chat, hash)
            })
            .collect();
        let mut add = |id, input: u64| {
            if let Some(chat) = self
                .messages
                .meta(id)
                .and_then(|meta| by_chat.get_mut(&meta.conversation))
            {
                input.hash(chat);
            }
        };
        let fingerprint = |f: &dyn Fn(&mut DefaultHasher)| {
            let mut h = DefaultHasher::new();
            f(&mut h);
            h.finish()
        };
        for delivery in deliveries {
            add(
                &delivery.message_id,
                fingerprint(&|h| {
                    (0u8, &delivery.message_id, delivery.pending, delivery.total).hash(h)
                }),
            );
        }
        for (id, file) in files {
            add(
                id,
                fingerprint(&|h| (1u8, id, &file.mime, file.size).hash(h)),
            );
        }
        for (id, reactions) in reactions {
            add(id, fingerprint(&|h| (2u8, id, reactions).hash(h)));
        }
        let mut deleted: Vec<_> = self.deleted.iter().collect();
        deleted.sort_unstable();
        for id in deleted {
            add(id, fingerprint(&|h| (3u8, id).hash(h)));
        }
        by_chat
            .into_iter()
            .map(|(chat, hash)| (chat.storage_key(), hash.finish()))
            .collect()
    }

    /// Stop accepting work and end every session. Durable state was written as it changed, so there is nothing to flush.
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        for p in self.peers.values_mut() {
            p.session = None;
        }
        self.hub.publish(EngineEvent::ShutDown);
    }
}

fn display_contact_name(contact: &StoredContact) -> String {
    contact
        .name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            format!(
                "Friend {}",
                contact.uid.as_str().chars().take(8).collect::<String>()
            )
        })
}

/// The first 16 hex digits of a hash of someone's id: the start of every message id they make. Making another person's
/// tag means finding keys whose id hashes to the same 64 bits.
fn author_tag(uid: &UserId) -> String {
    let mut tag = privcord_crypto::kdf::sha256_hex(format!("duocord-msg-v2|{uid}").as_bytes());
    tag.truncate(16);
    tag
}

/// Whether a message id was made by `author` (it starts with their tag).
fn id_is_from(id: &MessageId, author: &UserId) -> bool {
    id.as_str()
        .strip_prefix(author_tag(author).as_str())
        .is_some_and(|rest| rest.starts_with('-'))
}

#[cfg(test)]
mod storage_cap_tests {
    use super::{free_space_needed, over_storage_cap, MAX_STORED_FILE_BYTES};

    #[test]
    fn a_file_needs_its_size_an_eighth_over_and_a_margin() {
        assert_eq!(free_space_needed(0), 64 << 20);
        assert_eq!(free_space_needed(800), 800 + 100 + (64 << 20));
        assert!(free_space_needed(usize::MAX) >= u64::MAX / 2);
    }

    #[test]
    fn an_offer_that_would_pass_the_cap_is_turned_away() {
        assert!(!over_storage_cap(0, 1_000_000));
        assert!(!over_storage_cap(MAX_STORED_FILE_BYTES - 10, 10));
        assert!(over_storage_cap(MAX_STORED_FILE_BYTES - 10, 11));
        assert!(over_storage_cap(u64::MAX, 1));
    }
}
