//! Files between the devices of one account (docs/design/syncengine.md §8, step 6).
//!
//! A file message travels in the sync log like any message, with a [`MediaRef`] (root, key, size): never the bytes.
//! The device that holds the bytes cuts them into encrypted chunks (`privcord_crypto::media`) and leaves them in a
//! relay mailbox only the account's devices can find; the others fetch, check every chunk against the root, and store
//! the file once it is whole. Moving the chunks is bulk work: it waits while the background plan says no (mobile data,
//! low battery, Data Saver).
//!
//! The key for a file comes from a secret of this install and the message id, so the pieces can be cut again at any
//! time and nothing but the list of what is still to go up is kept. What is still to come down is kept too, so both
//! carry on after a restart (the relay keeps the pieces for a week and gives them all again on subscribing).

use super::{Core, StorageOp};
use crate::api::EngineEvent;
use privcord_crypto::media::{file_key, seal_media_with, MediaAssembler, MediaBox, MediaRef};
use privcord_domain::{signaling::PutKind, MessageId, UserId};
use privcord_ports::StoredFile;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use zeroize::Zeroizing;

/// This install's secret the file keys come from.
const KV_SECRET: &str = "media.secret";
/// Message ids whose pieces still have to go up.
const KV_OUT: &str = "media.out";
/// Files still to come down: `{ message id: Wanted }`.
const KV_IN: &str = "media.in";
const KV_PARTS: &str = "media.parts.";
/// A file still missing is asked for again from the account's other devices this often (they put its pieces up again), and
/// at most this many times in one run: a file that every device has deleted must not be asked for for ever.
const ASK_AGAIN_MS: i64 = 6 * 3600 * 1000;
const ASK_AT_MOST: u32 = 12;
/// A file asked for over a direct link, and still not whole after this long, is asked for again over the same link: the
/// other device says nothing when it cannot send (on mobile data, low battery), and the link may stay up for days.
const ASK_LINK_AGAIN_MS: i64 = 30 * 60 * 1000;
/// A file that is wanted is first given this long to arrive by itself (its pieces are usually already on their way): asking
/// at once would make the other device put them up a second time.
const FIRST_ASK_AFTER_MS: i64 = 5 * 60 * 1000;

impl Core {
    /// Do not turn a failed or corrupt state read into an empty queue that a later update overwrites.
    fn media_json<T: serde::de::DeserializeOwned + Default>(&mut self, key: &str) -> Option<T> {
        match self.ports.storage.kv(key) {
            Ok(None) => Some(T::default()),
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(value) => Some(value),
                Err(_) => {
                    self.diag(
                        "error",
                        "media state could not be read",
                        "stored media state is invalid",
                    );
                    None
                }
            },
            Err(_) => {
                self.diag(
                    "error",
                    "media state could not be read",
                    "storage read failed",
                );
                None
            }
        }
    }
}
/// How long the pieces wait on the relay (its longest).
const MEDIA_TTL_SEC: u32 = 7 * 24 * 3600;
/// The largest piece sent over Bluetooth: after both encryption layers it stays well under the 64 KiB BLE message
/// limit. A file whose sealed chunks (fixed at 32 KiB) are bigger is not served over Bluetooth; it goes by the relay.
pub(super) const BLE_PIECE_BYTES: usize = 8 * 1024;
/// Files listened for at the relay at once, and how long one has before it makes room for another still waiting.
const MEDIA_SUBS_AT_ONCE: usize = 4;
const MEDIA_TURN_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Wanted {
    #[serde(rename = "ref")]
    reference: MediaRef,
    name: String,
    mime: String,
}

/// A device's media backlog, reported to other devices with sync hellos. This is distinct from the history cursor:
/// matching history says nothing about whether attachments have finished arriving on this install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct MediaSyncReport {
    pub(super) enabled: bool,
    pub(super) pending_files: u32,
    pub(super) pending_bytes: u64,
}

pub(super) struct MediaState {
    /// Files coming down, by mailbox label.
    fetching: HashMap<String, (MessageId, MediaAssembler)>,
    /// Labels we listen on at the relay, and since when.
    subscribed: HashMap<String, i64>,
    /// When each label last had its turn at the relay taken away (it waits behind the labels that have not had one).
    turn_ended: HashMap<String, i64>,
    /// (label, device address) pairs asked for a file over a direct link, and when.
    asked: HashMap<(String, String), i64>,
    /// Whether bulk work may run now (the background plan; on until a platform says otherwise).
    pub(super) bulk: bool,
    /// When (ms) the stored messages were last looked through for files this device lacks.
    history_checked: i64,
    /// Files asked for by message id, and when: each is asked for again only after `ASK_AGAIN_MS`, so a look-through
    /// that goes 50 at a time carries on after them instead of asking the same 50 again every minute when no device
    /// holds them.
    history_asked: HashMap<String, i64>,
    /// When (ms) each wanted file was last asked for from the other devices through the relay, and how many times.
    asked_relay: HashMap<String, (i64, u32)>,
    /// Messages whose upload trouble was already written to the log (once each, so a relay that keeps refusing does not flood it).
    upload_trouble: std::collections::HashSet<String>,
    /// Big files coming from the account's other devices over a direct link (`bigmedia.rs`).
    pub(super) big: super::bigmedia::BigState,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            fetching: HashMap::new(),
            subscribed: HashMap::new(),
            turn_ended: HashMap::new(),
            asked: HashMap::new(),
            bulk: true,
            upload_trouble: std::collections::HashSet::new(),
            asked_relay: HashMap::new(),
            history_checked: 0,
            history_asked: HashMap::new(),
            big: super::bigmedia::BigState::default(),
        }
    }
}

impl Core {
    pub(super) fn local_media_sync_report(&self) -> Option<MediaSyncReport> {
        let wanted: BTreeMap<String, Wanted> = match self.ports.storage.kv(KV_IN) {
            Ok(Some(bytes)) => serde_json::from_slice(&bytes).ok()?,
            Ok(None) => BTreeMap::new(),
            Err(_) => return None,
        };
        let pending: Vec<&Wanted> = wanted
            .iter()
            .filter(|(id, _)| {
                !id.starts_with(super::snapshots::SNAP_PREFIX) && self.prefs.sync_media
            })
            .map(|(_, item)| item)
            .collect();
        let (big_files, big_bytes) = if self.prefs.sync_media {
            self.big_media_pending_report()?
        } else {
            (0, 0)
        };
        Some(MediaSyncReport {
            enabled: self.prefs.sync_media,
            pending_files: u32::try_from(pending.len())
                .unwrap_or(u32::MAX)
                .saturating_add(big_files),
            pending_bytes: pending
                .iter()
                .fold(0u64, |total, item| {
                    total.saturating_add(item.reference.size)
                })
                .saturating_add(big_bytes),
        })
    }

    pub(super) fn set_media_sync_allowed(&mut self, allowed: bool) {
        if !allowed {
            for label in std::mem::take(&mut self.media.subscribed).into_keys() {
                self.ports.transport.signal_unsubscribe(&label);
            }
            self.media.fetching.clear();
            self.media.asked.clear();
            self.media.big.forget_requests();
        }
    }

    fn media_secret(&mut self) -> Option<Zeroizing<[u8; 32]>> {
        match self.ports.storage.kv(KV_SECRET) {
            Ok(Some(bytes)) => {
                let bytes = Zeroizing::new(bytes);
                match <[u8; 32]>::try_from(bytes.as_slice()) {
                    Ok(secret) => return Some(Zeroizing::new(secret)),
                    Err(_) => {
                        self.diag(
                            "error",
                            "media encryption key could not be read",
                            "stored key is invalid; keeping it unchanged",
                        );
                        return None;
                    }
                }
            }
            Err(_) => {
                self.diag(
                    "error",
                    "media encryption key could not be read",
                    "storage read failed; keeping the stored key unchanged",
                );
                return None;
            }
            Ok(None) => {}
        }
        let fresh: [u8; 32] = privcord_crypto::rng::random_array(&mut *self.ports.entropy).ok()?;
        self.ports
            .storage
            .apply(&[StorageOp::SetKv {
                key: KV_SECRET.into(),
                value: fresh.to_vec(),
            }])
            .ok()?;
        Some(Zeroizing::new(fresh))
    }

    /// The messages are gone (deleted, or their chat erased): stop fetching their files from the account's other
    /// devices and drop what was staged. Left alone, a fetch went on for ever (the finished file could never be stored
    /// without its message) and kept the erased chat's file in the database.
    pub(super) fn forget_media(&mut self, ids: &[MessageId]) {
        if ids.is_empty() {
            return;
        }
        let gone: std::collections::HashSet<&str> = ids.iter().map(MessageId::as_str).collect();
        let Some(mut wanted): Option<BTreeMap<String, Wanted>> = self.media_json(KV_IN) else {
            return;
        };
        let before = wanted.len();
        let dropped: Vec<(String, Wanted)> = {
            let keys: Vec<String> = wanted
                .keys()
                .filter(|k| gone.contains(k.as_str()))
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|k| wanted.remove(&k).map(|w| (k, w)))
                .collect()
        };
        let labels: Vec<String> = self
            .media
            .fetching
            .iter()
            .filter(|(_, (id, _))| gone.contains(id.as_str()))
            .map(|(label, _)| label.clone())
            .collect();
        for label in labels {
            if self.media.fetching.remove(&label).is_none() {
                continue;
            }
            self.media.turn_ended.remove(&label);
            if self.media.subscribed.remove(&label).is_some() {
                self.ports.transport.signal_unsubscribe(&label);
            }
            self.media.asked.retain(|(l, _), _| *l != label);
        }
        // Saved pieces are cleared for every dropped download, also one not loaded yet (the media tick waits for Wi-Fi
        // or a charger): nothing else ever removes them.
        let partials: Vec<(String, u32)> = dropped
            .iter()
            .filter_map(|(_, w)| {
                MediaBox::of(&w.reference)
                    .ok()
                    .map(|b| (b.label, w.reference.chunks))
            })
            .collect();
        for (label, chunks) in partials {
            self.clear_partial_media(&label, chunks);
        }
        for (k, _) in &dropped {
            self.media.asked_relay.remove(k);
        }
        if wanted.len() != before {
            self.save_json(KV_IN, &wanted);
        }
        if self.load_big() {
            let mut big_changed = false;
            for id in ids {
                if self.media.big.forget(id.as_str()) {
                    big_changed = true;
                    let _ = self.ports.storage.part_drop(id);
                }
            }
            if big_changed {
                self.save_big_pub();
            }
        }
    }

    pub(super) fn media_secret_pub(&mut self) -> Option<Zeroizing<[u8; 32]>> {
        self.media_secret()
    }

    /// The pieces of one of our stored files (or a snapshot we hold), cut again from its bytes.
    fn sealed_media(&mut self, id: &MessageId) -> Option<privcord_crypto::media::SealedMedia> {
        if let Some(sh) = id.as_str().strip_prefix(super::snapshots::SNAP_PREFIX) {
            let (bytes, key) = self.snapshot_piece_source(sh)?;
            return seal_media_with(&bytes, &key).ok();
        }
        // Too big for the relay's mailbox: it goes over a direct link instead (`bigmedia.rs`), never loaded whole here.
        if self.ports.storage.file_info(id).ok()??.size
            > u64::from(privcord_crypto::media::MAX_CHUNKS)
                * privcord_crypto::media::CHUNK_BYTES as u64
        {
            return None;
        }
        let file = self.ports.storage.file(id).ok()??;
        let secret = self.media_secret()?;
        let key = file_key(&secret, id.as_str()).ok()?;
        seal_media_with(&file.bytes, &key).ok()
    }

    /// Puts something on the list of what goes up to the relay (pieces are cut when it is its turn).
    pub(super) fn queue_upload(&mut self, id: &str) {
        let Some(mut out): Option<Vec<String>> = self.media_json(KV_OUT) else {
            return;
        };
        if !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
            let _ = self.save_json(KV_OUT, &out);
        }
    }

    /// A snapshot to fetch (from a device of ours we are linked to, or the relay).
    pub(super) fn want_snapshot(&mut self, short: &str, reference: MediaRef) {
        if !reference.plausible() {
            return;
        }
        let Some(mut wanted): Option<BTreeMap<String, Wanted>> = self.media_json(KV_IN) else {
            return;
        };
        let id = format!("{}{short}", super::snapshots::SNAP_PREFIX);
        if wanted.contains_key(&id) {
            return;
        }
        wanted.insert(
            id,
            Wanted {
                reference,
                name: String::new(),
                mime: String::new(),
            },
        );
        let _ = self.save_json(KV_IN, &wanted);
    }

    /// The reference for a file message this install holds the bytes of, when other devices of the account need it;
    /// its pieces are queued to go up.
    pub(super) fn media_for_sync(&mut self, id: &MessageId) -> Option<MediaRef> {
        if !self.prefs.sync_media {
            return None;
        }
        let several = self
            .device_list
            .as_ref()
            .is_some_and(|l| l.active().count() > 1);
        if !several {
            return None;
        }
        let r = self.sealed_media(id)?.reference;
        let mut out: Vec<String> = self.media_json(KV_OUT)?;
        if !out.iter().any(|o| o == id.as_str()) {
            out.push(id.to_string());
            if !self.save_json(KV_OUT, &out) {
                return None;
            }
        }
        Some(r)
    }

    /// A file message arrived from another device without its bytes: fetch them.
    pub(super) fn want_media(&mut self, id: &MessageId, body: &Value) {
        if !self.prefs.sync_media {
            return;
        }
        if body.get("mediabig").is_some() {
            self.want_big(id, body);
            return;
        }
        let (Some(reference), Some(file)) = (
            body.get("media")
                .and_then(|m| serde_json::from_value::<MediaRef>(m.clone()).ok()),
            body.get("file"),
        ) else {
            return;
        };
        if !reference.plausible() || self.ports.storage.file_info(id).ok().flatten().is_some() {
            return;
        }
        let text = |k: &str| {
            file.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let Some(mut wanted): Option<BTreeMap<String, Wanted>> = self.media_json(KV_IN) else {
            return;
        };
        wanted.insert(
            id.to_string(),
            Wanted {
                reference: reference.clone(),
                name: privcord_domain::files::sanitize_file_name(&text("name")),
                mime: privcord_domain::files::sanitize_mime(&text("mime")),
            },
        );
        let _ = self.save_json(KV_IN, &wanted);
        if let Ok(mbox) = MediaBox::of(&reference) {
            if !self.media.fetching.contains_key(&mbox.label) {
                if let Some(mut asm) = MediaAssembler::new(reference.clone()) {
                    if let Ok(Some(leaves)) = self
                        .ports
                        .storage
                        .kv(&format!("{KV_PARTS}{}.leaves", mbox.label))
                    {
                        asm.on_leaves(&leaves);
                    }
                    for i in 0..reference.chunks {
                        if let Ok(Some(chunk)) = self
                            .ports
                            .storage
                            .kv(&format!("{KV_PARTS}{}.chunk.{i}", mbox.label))
                        {
                            asm.on_chunk(i, &chunk);
                        }
                    }
                    self.media.fetching.insert(mbox.label, (id.clone(), asm));
                }
            }
        }
        for peer in self.own_other_devices() {
            if self.peers.get(&peer).is_some_and(super::Peer::ready) {
                let frame = serde_json::json!({
                    "v": 1,
                    "kind": "media_want",
                    "id": id,
                    "ref": reference,
                });
                let _ = self.send_secure(&peer, &frame);
            }
        }
        self.diag("file", "a file from another device is wanted", "");
    }

    pub(super) fn save_json<T: Serialize>(&mut self, key: &str, value: &T) -> bool {
        match serde_json::to_vec(value) {
            Ok(bytes) => {
                if self
                    .ports
                    .storage
                    .apply(&[StorageOp::SetKv {
                        key: key.into(),
                        value: bytes,
                    }])
                    .is_err()
                {
                    self.diag(
                        "error",
                        "media state could not be saved",
                        "storage write failed",
                    );
                    return false;
                }
                true
            }
            Err(_) => {
                self.diag(
                    "error",
                    "media state could not be saved",
                    "state encoding failed",
                );
                false
            }
        }
    }

    fn save_media_piece(&mut self, label: &str, index: Option<u32>, bytes: &[u8]) {
        let suffix = index.map_or_else(|| "leaves".to_owned(), |i| format!("chunk.{i}"));
        if self
            .ports
            .storage
            .apply(&[StorageOp::SetKv {
                key: format!("{KV_PARTS}{label}.{suffix}"),
                value: bytes.to_vec(),
            }])
            .is_err()
        {
            self.diag(
                "error",
                "media checkpoint could not be saved",
                "storage write failed",
            );
        }
    }

    fn clear_partial_media(&mut self, label: &str, chunks: u32) {
        let mut ops = Vec::with_capacity(chunks as usize + 1);
        ops.push(StorageOp::SetKv {
            key: format!("{KV_PARTS}{label}.leaves"),
            value: Vec::new(),
        });
        for i in 0..chunks {
            ops.push(StorageOp::SetKv {
                key: format!("{KV_PARTS}{label}.chunk.{i}"),
                value: Vec::new(),
            });
        }
        if self.ports.storage.apply(&ops).is_err() {
            self.diag(
                "error",
                "media checkpoint cleanup failed",
                "storage write failed",
            );
        }
    }

    /// Whether bulk work may run now: what the shared background plan (`privcord_domain::background::plan`) says for
    /// the device, as the platform reports it.
    pub fn set_bulk_allowed(&mut self, allowed: bool) {
        if self.media.bulk != allowed {
            self.diag(
                "file",
                if allowed {
                    "file transfer between devices may run"
                } else {
                    "file transfer between devices paused (metered network, battery, or data saver)"
                },
                "",
            );
        }
        if !allowed {
            self.media.big.forget_requests();
        }
        self.media.bulk = allowed;
    }

    /// Bulk work for media, when allowed: one file's pieces go up per tick, and every file still to come down is
    /// listened for.
    pub(super) fn tick_media(&mut self) {
        if !self.media.bulk || self.transfer_waits_for_wifi() {
            return;
        }
        self.tick_big();
        let relay = self.ports.transport.signal_available();
        let wanted: BTreeMap<String, Wanted> = match self.ports.storage.kv(KV_IN) {
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(wanted) => wanted,
                Err(_) => {
                    self.diag(
                        "error",
                        "media download queue unreadable",
                        "storage value is invalid",
                    );
                    return;
                }
            },
            Ok(None) => BTreeMap::new(),
            Err(_) => {
                self.diag(
                    "error",
                    "media download queue unavailable",
                    "storage read failed",
                );
                return;
            }
        };
        let mut waiting: Vec<(i64, String)> = Vec::new();
        for (id, w) in &wanted {
            let snapshot = id.starts_with(super::snapshots::SNAP_PREFIX);
            if !snapshot && !self.prefs.sync_media {
                continue;
            }
            let (Ok(mid), Ok(mbox)) = (MessageId::new(id.as_str()), MediaBox::of(&w.reference))
            else {
                continue;
            };
            if !self.media.fetching.contains_key(&mbox.label) {
                let Some(mut asm) = MediaAssembler::new(w.reference.clone()) else {
                    continue;
                };
                if let Ok(Some(leaves)) = self
                    .ports
                    .storage
                    .kv(&format!("{KV_PARTS}{}.leaves", mbox.label))
                {
                    asm.on_leaves(&leaves);
                }
                for i in 0..w.reference.chunks {
                    if let Ok(Some(chunk)) = self
                        .ports
                        .storage
                        .kv(&format!("{KV_PARTS}{}.chunk.{i}", mbox.label))
                    {
                        asm.on_chunk(i, &chunk);
                    }
                }
                self.media
                    .fetching
                    .insert(mbox.label.clone(), (mid.clone(), asm));
            }
            // Nearest first: a device of ours we are linked to directly, then the relay.
            for peer in self.own_other_devices() {
                if !self.peers.get(&peer).is_some_and(super::Peer::ready) {
                    continue;
                }
                let key = (mbox.label.clone(), peer.to_string());
                let now = self.now();
                let due = self
                    .media
                    .asked
                    .get(&key)
                    .is_none_or(|at| now.saturating_sub(*at) >= ASK_LINK_AGAIN_MS);
                if due {
                    let frame = serde_json::json!({ "v": 1, "kind": "media_want", "id": mid, "ref": w.reference });
                    // Marked as asked only once it went out: a request that never left is made again.
                    if self.send_secure(&peer, &frame) {
                        self.media.asked.insert(key, now);
                    }
                }
            }
            if !self.media.subscribed.contains_key(&mbox.label) {
                let ended = self.media.turn_ended.get(&mbox.label).copied().unwrap_or(0);
                waiting.push((ended, mbox.label));
            }
        }
        if relay {
            self.media_relay_turns(waiting);
            if self.prefs.sync_media {
                self.ask_for_missing(&wanted);
                self.ask_for_history_files(&wanted);
            }
            self.upload_one(self.prefs.sync_media);
        }
    }

    /// Listens at the relay for a few files at a time, taking turns. A relay connection holds only so many subscriptions
    /// (`signaling::mux::MAX_MAILBOXES`) and the rest wait in line: with every missing file subscribed at once (dozens after
    /// linking a device), the account's own inboxes, asked for again after a network drop, queued behind them and friends'
    /// messages stopped arriving.
    fn media_relay_turns(&mut self, mut waiting: Vec<(i64, String)>) {
        if waiting.is_empty() {
            return;
        }
        let now = self.now();
        // A file that had its turn and is still not here makes room for one that has not had one.
        // ponytail: fixed turn length, regardless of whether pieces are still arriving; favour progress if it matters.
        if self.media.subscribed.len() >= MEDIA_SUBS_AT_ONCE {
            let over = self
                .media
                .subscribed
                .iter()
                .filter(|(_, since)| now.saturating_sub(**since) >= MEDIA_TURN_MS)
                .min_by_key(|(_, since)| **since)
                .map(|(label, _)| label.clone());
            if let Some(label) = over {
                self.media.subscribed.remove(&label);
                self.media.turn_ended.insert(label.clone(), now);
                self.ports.transport.signal_unsubscribe(&label);
            }
        }
        waiting.sort();
        for (_, label) in waiting {
            if self.media.subscribed.len() >= MEDIA_SUBS_AT_ONCE {
                break;
            }
            if self.ports.transport.signal_subscribe(&label).is_ok() {
                self.media.subscribed.insert(label, now);
            }
        }
    }

    /// A file that is still missing is asked for from the account's other devices through the relay: whichever holds it puts
    /// its pieces up again (they last a week on the relay, and a device linked or switched on later finds them gone).
    fn ask_for_missing(&mut self, wanted: &BTreeMap<String, Wanted>) {
        let now = self.now();
        let others: Vec<privcord_crypto::devices::DeviceEntry> =
            match (&self.device_list, &self.device_id) {
                (Some(l), Some(me)) => l.active().filter(|d| &d.id != me).cloned().collect(),
                _ => return,
            };
        if others.is_empty() {
            return;
        }
        for (id, w) in wanted {
            if id.starts_with(super::snapshots::SNAP_PREFIX) {
                continue;
            }
            // First seen: start the wait. Then ask once it has passed, and again every few hours.
            let Some((last, times)) = self.media.asked_relay.get(id).copied() else {
                self.media.asked_relay.insert(id.clone(), (now, 0));
                continue;
            };
            let waited = now.saturating_sub(last);
            if times >= ASK_AT_MOST
                || (times == 0 && waited < FIRST_ASK_AFTER_MS)
                || (times > 0 && waited < ASK_AGAIN_MS)
            {
                continue;
            }
            self.media.asked_relay.insert(id.clone(), (now, times + 1));
            let payload = serde_json::json!({ "t": "media-want", "id": id, "ref": w.reference });
            for d in &others {
                self.send_to_device(d, &payload);
            }
            self.diag("file", "asked the other devices to send a file again", "");
        }
    }

    /// Something arrived in the sync that may be a file this device lacks: look through the messages again at the next tick.
    pub(super) fn recheck_history_files(&mut self) {
        self.media.history_checked = 0;
    }

    /// Let an incomplete direct transfer ask again after this device reconnects.
    pub(super) fn media_link_down(&mut self, peer: &UserId) {
        self.media
            .asked
            .retain(|(_, address), _| address != peer.as_str());
        self.media.big.disconnected(peer);
    }

    /// A file message this device has no bytes for and knows no reference for (it arrived in the history of a device linked
    /// before this one, written when that device was alone): the other devices are asked for it by message id. Looked at
    /// when this device has company, once after a start and then every few hours.
    fn ask_for_history_files(&mut self, wanted: &BTreeMap<String, Wanted>) {
        let now = self.now();
        if self.media.history_checked != 0
            && now.saturating_sub(self.media.history_checked) < ASK_AGAIN_MS
        {
            return;
        }
        let others: Vec<privcord_crypto::devices::DeviceEntry> =
            match (&self.device_list, &self.device_id) {
                (Some(l), Some(me)) => l.active().filter(|d| &d.id != me).cloned().collect(),
                _ => return,
            };
        if others.is_empty() {
            return;
        }
        let Ok(rows) = self.ports.storage.messages() else {
            // Retry soon after a transient read failure instead of treating this scan as complete for six hours.
            self.media.history_checked = now.saturating_sub(ASK_AGAIN_MS).saturating_add(60_000);
            self.diag(
                "error",
                "file history scan could not be read",
                "storage read failed",
            );
            return;
        };
        self.media.history_checked = now;
        self.media
            .history_asked
            .retain(|_, at| now.saturating_sub(*at) < ASK_AGAIN_MS);
        let mut asked = 0usize;
        for row in rows {
            if row.message.kind != privcord_domain::message::MessageKind::File
                || wanted.contains_key(row.message.message_id.as_str())
                || self
                    .media
                    .history_asked
                    .contains_key(row.message.message_id.as_str())
                || self
                    .ports
                    .storage
                    .file_info(&row.message.message_id)
                    .ok()
                    .flatten()
                    .is_some()
            {
                continue;
            }
            // A bounded number per round, so a long history is asked for in steps.
            if asked >= 50 {
                self.media.history_checked = now - ASK_AGAIN_MS + 60_000;
                break;
            }
            asked += 1;
            self.media
                .history_asked
                .insert(row.message.message_id.as_str().to_owned(), now);
            let payload = serde_json::json!({ "t": "media-want", "id": row.message.message_id });
            for d in &others {
                self.send_to_device(d, &payload);
            }
        }
        if asked > 0 {
            self.diag(
                "file",
                "asked the other devices for files that arrived before this device was linked",
                &asked.to_string(),
            );
        }
    }

    /// Another device of ours says (through the relay or a link) that it lacks a file. With a reference: if we hold the file it
    /// names, its pieces go up again. Without one (it only knows the message): we say what the file is, and put its pieces up.
    pub(super) fn on_media_want_relay(
        &mut self,
        from: &privcord_crypto::devices::DeviceEntry,
        payload: &Value,
    ) {
        if !self.prefs.sync_media {
            return;
        }
        let Some(id) = payload
            .get("id")
            .and_then(Value::as_str)
            .and_then(|i| MessageId::new(i).ok())
        else {
            return;
        };
        if id.as_str().starts_with(super::snapshots::SNAP_PREFIX) {
            return;
        }
        if payload.get("ref").is_none() {
            if let Some(reply) = self.big_have(&id) {
                self.send_to_device(from, &reply);
                return;
            }
        }
        let Some(sealed) = self.sealed_media(&id) else {
            return;
        };
        match payload
            .get("ref")
            .and_then(|r| serde_json::from_value::<MediaRef>(r.clone()).ok())
        {
            Some(r) => {
                // Only the file the reference names.
                if r.plausible() && sealed.reference.root == r.root {
                    self.queue_upload(id.as_str());
                    self.diag(
                        "file",
                        "another device asked for a file: sending its pieces again",
                        "",
                    );
                }
            }
            None => {
                let Some(file) = self.ports.storage.file(&id).ok().flatten() else {
                    return;
                };
                self.queue_upload(id.as_str());
                let reply = serde_json::json!({
                    "t": "media-have", "id": id, "ref": sealed.reference, "name": file.name, "mime": file.mime,
                });
                self.send_to_device(from, &reply);
                self.diag(
                    "file",
                    "another device asked which file this is: told it and sending the pieces",
                    "",
                );
            }
        }
    }

    /// Another device of ours tells us what a file we asked for by message id is, and where to fetch it.
    pub(super) fn on_media_have(&mut self, payload: &Value) {
        if let (Some(id), Some(sha), Some(size)) = (
            payload
                .get("id")
                .and_then(Value::as_str)
                .and_then(|i| MessageId::new(i).ok()),
            payload.pointer("/big/sha").and_then(Value::as_str),
            payload.pointer("/big/size").and_then(Value::as_u64),
        ) {
            let is_file_message = self
                .messages
                .meta(&id)
                .is_some_and(|message| message.kind == privcord_domain::message::MessageKind::File);
            let text = |k: &str| payload.get(k).and_then(Value::as_str).unwrap_or_default();
            if is_file_message {
                self.add_big(&id, sha, size, text("name"), text("mime"));
            }
            return;
        }
        let (Some(id), Some(reference)) = (
            payload
                .get("id")
                .and_then(Value::as_str)
                .and_then(|i| MessageId::new(i).ok()),
            payload
                .get("ref")
                .and_then(|r| serde_json::from_value::<MediaRef>(r.clone()).ok()),
        ) else {
            return;
        };
        if !reference.plausible() || self.ports.storage.file_info(&id).ok().flatten().is_some() {
            return;
        }
        // Only for a file message we really have.
        let is_file_message = self
            .messages
            .meta(&id)
            .is_some_and(|message| message.kind == privcord_domain::message::MessageKind::File);
        if !is_file_message {
            return;
        }
        let text = |k: &str| {
            payload
                .get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let Some(mut wanted): Option<BTreeMap<String, Wanted>> = self.media_json(KV_IN) else {
            return;
        };
        wanted.insert(
            id.to_string(),
            Wanted {
                reference,
                name: privcord_domain::files::sanitize_file_name(&text("name")),
                mime: privcord_domain::files::sanitize_mime(&text("mime")),
            },
        );
        if !self.save_json(KV_IN, &wanted) {
            return;
        }
        self.diag(
            "file",
            "a file from before this device was linked is on its way",
            "",
        );
    }

    fn upload_one(&mut self, sync_media: bool) {
        let Some(mut out): Option<Vec<String>> = self.media_json(KV_OUT) else {
            return;
        };
        let index = if sync_media {
            (!out.is_empty()).then_some(0)
        } else {
            out.iter()
                .position(|id| id.starts_with(super::snapshots::SNAP_PREFIX))
        };
        let Some(index) = index else {
            return;
        };
        let Some(id) = out.get(index).cloned() else {
            return;
        };
        let done = |core: &mut Self, out: &mut Vec<String>| {
            out.remove(index);
            let _ = core.save_json(KV_OUT, out);
        };
        let (Ok(mid), Some(device)) = (
            MessageId::new(id.as_str()),
            self.sync
                .as_ref()
                .and_then(|s| super::devices::copy_key(s.device_key())),
        ) else {
            done(self, &mut out);
            return;
        };
        // Gone since (deleted): nothing to send.
        let Some(sealed) = self.sealed_media(&mid) else {
            // A deleted file can leave a stale queue item, but a read/key/crypto failure must
            // not silently discard a still-present attachment. Keep uncertain sources queued.
            let confirmed_missing = !id.starts_with(super::snapshots::SNAP_PREFIX)
                && matches!(self.ports.storage.file_info(&mid), Ok(None));
            if confirmed_missing {
                done(self, &mut out);
            } else {
                if self.media.upload_trouble.insert(id.clone()) {
                    self.diag(
                        "file",
                        "a queued file could not be read; will try again",
                        "local file or encryption state is temporarily unavailable",
                    );
                }
                self.requeue_last(&mut out, &id);
            }
            return;
        };
        let Ok(mbox) = MediaBox::of(&sealed.reference) else {
            done(self, &mut out);
            return;
        };
        let pieces = std::iter::once((None, sealed.leaves.as_slice())).chain(
            sealed
                .chunks
                .iter()
                .enumerate()
                .map(|(i, c)| (u32::try_from(i).ok(), c.as_slice())),
        );
        for (index, data) in pieces {
            let Ok(blob) = mbox.seal(&device, index, data, &mut *self.ports.entropy) else {
                self.requeue_last(&mut out, &id);
                return;
            };
            if self
                .ports
                .transport
                .signal_put(&mbox.label, &blob.encode(), PutKind::Msg, MEDIA_TTL_SEC)
                .is_err()
            {
                // Tried again on a later tick (the relay keeps one copy of each piece).
                if self.media.upload_trouble.insert(id.clone()) {
                    self.diag(
                        "file",
                        "the relay did not take a file piece; will try again",
                        "",
                    );
                }
                // To the back of the line: one file the relay keeps refusing must not hold every other file back.
                self.requeue_last(&mut out, &id);
                return;
            }
        }
        self.media.upload_trouble.remove(&id);
        self.diag(
            "file",
            "the pieces of a file were sent to the relay for your other devices",
            "",
        );
        done(self, &mut out);
    }

    /// A file whose upload failed waits behind the others.
    fn requeue_last(&mut self, out: &mut Vec<String>, id: &str) {
        if out.len() > 1 && out.first().is_some_and(|f| f == id) {
            let first = out.remove(0);
            out.push(first);
            let _ = self.save_json(KV_OUT, out);
        }
    }

    pub(super) fn is_media_mailbox(&self, mailbox: &str) -> bool {
        self.media.fetching.contains_key(mailbox)
    }

    /// Another device of ours asks for a file over our direct link: if we hold its bytes, cut them with the key its
    /// reference names (the same pieces whoever cuts them) and send them, unless they do not match its root.
    pub(super) fn on_media_want(&mut self, peer: &UserId, frame: &Value) {
        if !self.media.bulk || self.transfer_waits_for_wifi() {
            return;
        }
        let (Some(id), Some(r)) = (
            frame
                .get("id")
                .and_then(Value::as_str)
                .and_then(|i| MessageId::new(i).ok()),
            frame
                .get("ref")
                .and_then(|r| serde_json::from_value::<MediaRef>(r.clone()).ok()),
        ) else {
            return;
        };
        if !self.prefs.sync_media && !id.as_str().starts_with(super::snapshots::SNAP_PREFIX) {
            return;
        }
        let bytes = match id.as_str().strip_prefix(super::snapshots::SNAP_PREFIX) {
            Some(sh) => match self.snapshot_piece_source(sh) {
                Some((b, _)) => b,
                None => return,
            },
            None => match self.ports.storage.file(&id).ok().flatten() {
                Some(f) => f.bytes,
                None => return,
            },
        };
        let Some(key) = privcord_domain::codec::decode(&r.key)
            .and_then(|k| <[u8; 32]>::try_from(k.as_slice()).ok())
            .map(Zeroizing::new)
        else {
            return;
        };
        let Ok(sealed) = seal_media_with(&bytes, &key) else {
            return;
        };
        if sealed.reference.root != r.root {
            return;
        }
        if self.on_bluetooth(peer) && sealed.chunks.iter().any(|c| c.len() > BLE_PIECE_BYTES) {
            return;
        }
        let codec = privcord_domain::codec::encode;
        let piece = |i: Option<usize>, d: &[u8]| serde_json::json!({ "v": 1, "kind": "media_piece", "root": r.root, "i": i, "d": codec(d) });
        if !self.send_secure(peer, &piece(None, &sealed.leaves)) {
            return;
        }
        for (i, c) in sealed.chunks.iter().enumerate() {
            if !self.send_secure(peer, &piece(Some(i), c)) {
                return;
            }
        }
    }

    /// A piece of a file from another device of ours over a direct link: checked against the root like any other.
    pub(super) fn on_media_piece(&mut self, frame: &Value) {
        let (Some(root), Some(data)) = (
            frame.get("root").and_then(Value::as_str),
            frame
                .get("d")
                .and_then(Value::as_str)
                .and_then(privcord_domain::codec::decode),
        ) else {
            return;
        };
        let index = frame
            .get("i")
            .and_then(Value::as_u64)
            .and_then(|i| u32::try_from(i).ok());
        let (label, id, complete, accepted, was_present) = {
            let Some((label, (id, asm))) = self
                .media
                .fetching
                .iter_mut()
                .find(|(_, (_, a))| a.reference().root == root)
            else {
                return;
            };
            if !self.prefs.sync_media && !id.as_str().starts_with(super::snapshots::SNAP_PREFIX) {
                return;
            }
            let was_present = index.map_or_else(|| asm.have_leaves(), |i| asm.has_chunk(i));
            let accepted = match frame.get("i").and_then(Value::as_u64) {
                None => asm.on_leaves(&data),
                Some(i) => u32::try_from(i).is_ok_and(|i| asm.on_chunk(i, &data)),
            };
            (
                label.clone(),
                id.clone(),
                asm.complete(),
                accepted,
                was_present,
            )
        };
        if accepted && !was_present {
            self.save_media_piece(&label, index, &data);
        }
        if complete {
            self.media_done(&label, &id);
        }
    }

    /// A piece of a file we are fetching. Only pieces posted by a device on the account's list, and only what checks
    /// out against the file's root, are kept.
    pub(super) fn media_blob(&mut self, mailbox: &str, blob: &privcord_domain::blob::SealedBlob) {
        let Some((id, _)) = self.media.fetching.get(mailbox) else {
            return;
        };
        if !self.prefs.sync_media && !id.as_str().starts_with(super::snapshots::SNAP_PREFIX) {
            return;
        }
        let signed = self.device_list.as_ref().is_some_and(|l| {
            l.active()
                .any(|d| privcord_crypto::seal::verify_blob_signature(blob, &d.sign))
        });
        if !signed {
            return;
        }
        let (id, complete, piece, was_present) = {
            let Some((id, asm)) = self.media.fetching.get_mut(mailbox) else {
                return;
            };
            let Ok(mbox) = MediaBox::of(asm.reference()) else {
                return;
            };
            let piece: Option<(Option<u32>, Vec<u8>, bool)> = match mbox.open(blob) {
                Some((None, leaves)) => {
                    let present = asm.have_leaves();
                    let accepted = asm.on_leaves(&leaves);
                    accepted.then_some((None, leaves, present))
                }
                Some((Some(i), ct)) => {
                    let present = asm.has_chunk(i);
                    let accepted = asm.on_chunk(i, &ct);
                    accepted.then_some((Some(i), ct, present))
                }
                None => return,
            };
            let (index, bytes, present) = piece.unwrap_or((None, Vec::new(), true));
            (id.clone(), asm.complete(), (index, bytes), present)
        };
        if !was_present {
            self.save_media_piece(mailbox, piece.0, &piece.1);
        }
        if complete {
            self.media_done(mailbox, &id);
        }
    }

    fn media_done(&mut self, mailbox: &str, id: &MessageId) {
        let Some((_, asm)) = self.media.fetching.remove(mailbox) else {
            return;
        };
        self.media.turn_ended.remove(mailbox);
        if self.media.subscribed.remove(mailbox).is_some() {
            self.ports.transport.signal_unsubscribe(mailbox);
        }
        self.media.asked.retain(|(l, _), _| l != mailbox);
        let Some(mut wanted): Option<BTreeMap<String, Wanted>> = self.media_json(KV_IN) else {
            return;
        };
        let w = wanted.remove(id.as_str()).unwrap_or_else(|| Wanted {
            reference: asm.reference().clone(),
            name: String::new(),
            mime: String::new(),
        });
        let Some(bytes) = asm.finish() else {
            return;
        };
        if let Some(sh) = id.as_str().strip_prefix(super::snapshots::SNAP_PREFIX) {
            let sh = sh.to_owned();
            if !self.snapshot_arrived(&sh, bytes) {
                return;
            }
            let Ok(value) = serde_json::to_vec(&wanted) else {
                return;
            };
            if self
                .ports
                .storage
                .apply(&[StorageOp::SetKv {
                    key: KV_IN.into(),
                    value,
                }])
                .is_err()
            {
                self.diag(
                    "error",
                    "media state could not be saved",
                    "storage write failed",
                );
                return;
            }
            self.clear_partial_media(mailbox, w.reference.chunks);
            return;
        }
        let Ok(wanted_value) = serde_json::to_vec(&wanted) else {
            return;
        };
        let stored = self.ports.storage.apply(&[
            StorageOp::PutFile(StoredFile {
                message_id: id.clone(),
                name: w.name,
                mime: w.mime,
                bytes,
            }),
            StorageOp::SetKv {
                key: KV_IN.into(),
                value: wanted_value,
            },
        ]);
        if stored.is_ok() {
            self.clear_partial_media(mailbox, w.reference.chunks);
            self.diag("file", "a file arrived from another device", "");
            self.hub.publish(EngineEvent::FileProgress {
                message_id: id.clone(),
                percent: 100,
            });
        } else {
            self.diag(
                "file",
                "a file from another device could not be saved",
                "storage write failed",
            );
        }
    }
}
