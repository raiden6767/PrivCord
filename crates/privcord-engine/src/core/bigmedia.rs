//! Big files between the devices of one account.
//!
//! A file too big for the relay (its mailbox holds about 12.8 MB: `privcord_crypto::media::MAX_CHUNKS`) never goes
//! through it. The sync log carries only `"mediabig": { "sha", "size" }` (the file's own SHA-256, worked out by reading
//! it a piece at a time), and the device that lacks the bytes pulls them over the direct link to another device of the
//! account, a window at a time: it asks for a range, the holder reads just that range from its database and sends it,
//! and the receiver writes it to a staging file (`Storage::part_write`). Neither side holds more than a window in
//! memory. When the end is reached the staged file's hash is checked and it becomes the message's file
//! (`StorageOp::CommitPart`). The link is already encrypted and authenticated, so a piece needs no check of its own.
//! How far it got is kept, so a restart or a link that drops carries on from there.
//!
//! Older builds ignore `mediabig` and the frames, as they ignore any kind they do not know.

use super::{Core, StorageOp};
use crate::api::EngineEvent;
use privcord_crypto::media::{CHUNK_BYTES, MAX_CHUNKS};
use privcord_domain::{
    codec,
    files::{sanitize_file_name, sanitize_mime, FileHasher},
    MessageId, UserId,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// Files kept going between this device and the others: `{ message id: BigIn }`.
const KV_BIG: &str = "media.big";
/// Bytes in one piece, and pieces in one window (one request).
const PIECE: usize = CHUNK_BYTES;
const WINDOW: u64 = 16;
/// Bytes read from the database at a time when a hash is worked out.
const HASH_STEP: usize = 1 << 20;
/// A window not answered within this long is asked for again.
const STALL_MS: i64 = 30_000;
/// A file asked for this many times in a row without a single new byte backs off for an hour.
const MAX_STALLS: u32 = 40;
const SLOW_MS: i64 = 15 * 60_000;
/// A file whose staged bytes fail the hash this often is given up on.
const MAX_BAD: u32 = 3;

/// Whether a file of this size is too big for the relay path.
pub(super) fn is_big(size: u64) -> bool {
    size > u64::from(MAX_CHUNKS) * CHUNK_BYTES as u64
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct BigIn {
    size: u64,
    /// base64url SHA-256 of the whole file.
    sha: String,
    name: String,
    mime: String,
    /// Bytes already staged.
    next: u64,
    /// Whole-file hash mismatches so far (a staging file that fails is dropped and fetched again).
    #[serde(default)]
    bad: u32,
}

#[derive(Default)]
pub(super) struct BigState {
    files: BTreeMap<String, BigIn>,
    loaded: bool,
    /// The open request per file: when it was sent and the byte it runs to.
    asked: HashMap<String, (i64, u64)>,
    hashes: HashMap<String, (u64, String)>,
    source: HashMap<String, UserId>,
    /// Requests in a row that brought nothing.
    stalls: HashMap<String, u32>,
    retry_after: HashMap<String, i64>,
    storage_failures: HashMap<String, u32>,
}

impl BigState {
    fn storage_retry_delay(&mut self, id: &str) -> i64 {
        // A failed commit can require reading the whole staged file again.
        let failures = self.storage_failures.entry(id.to_owned()).or_default();
        let delay = STALL_MS << *failures;
        *failures = (*failures + 1).min(5);
        delay
    }

    /// Files whose staging file must be kept.
    pub(super) fn ids(&self) -> Vec<MessageId> {
        self.files
            .keys()
            .filter_map(|i| MessageId::new(i.as_str()).ok())
            .collect()
    }

    fn order_sources(&self, id: &str, ready: &mut [UserId]) {
        if let Some(index) = ready.iter().position(|p| self.source.get(id) == Some(p)) {
            // Keep the working source, but move past one that timed out.
            let skip = usize::from(self.stalls.contains_key(id));
            ready.rotate_left(index + skip);
        }
    }

    pub(super) fn disconnected(&mut self, peer: &UserId) {
        self.asked.retain(|id, _| self.source.get(id) != Some(peer));
    }

    pub(super) fn forget_requests(&mut self) {
        self.asked.clear();
        self.stalls.clear();
    }

    /// Stops fetching one file (its message is gone). Whether it was being fetched.
    pub(super) fn forget(&mut self, id: &str) -> bool {
        self.asked.remove(id);
        self.hashes.remove(id);
        self.source.remove(id);
        self.stalls.remove(id);
        self.retry_after.remove(id);
        self.storage_failures.remove(id);
        self.files.remove(id).is_some()
    }
}

impl Core {
    pub(super) fn big_media_pending_report(&self) -> Option<(u32, u64)> {
        let files: BTreeMap<String, BigIn> = match self.ports.storage.kv(KV_BIG) {
            Ok(Some(bytes)) => serde_json::from_slice(&bytes).ok()?,
            Ok(None) => BTreeMap::new(),
            Err(_) => return None,
        };
        Some((
            u32::try_from(files.len()).unwrap_or(u32::MAX),
            files.values().fold(0u64, |total, file| {
                total.saturating_add(file.size.saturating_sub(file.next))
            }),
        ))
    }

    /// The `mediabig` entry of a file message this install holds, when the file is too big for the relay and other
    /// devices exist. `None` otherwise (the relay path, or nothing to do).
    pub(super) fn big_for_sync(&mut self, id: &MessageId) -> Option<Value> {
        if !self.prefs.sync_media
            || !self
                .device_list
                .as_ref()
                .is_some_and(|l| l.active().count() > 1)
        {
            return None;
        }
        let size = self.ports.storage.file_info(id).ok()??.size;
        if !is_big(size) {
            return None;
        }
        let sha = self.cached_hash(id, size)?;
        Some(json!({ "sha": sha, "size": size }))
    }

    /// [`Self::stored_hash`], remembered: a big file is read through once, not at every sync or request.
    fn cached_hash(&mut self, id: &MessageId, size: u64) -> Option<String> {
        if let Some((s, sha)) = self.media.big.hashes.get(id.as_str()) {
            if *s == size {
                return Some(sha.clone());
            }
        }
        let sha = self.stored_hash(id, size)?;
        if self.media.big.hashes.len() >= 64 {
            self.media.big.hashes.clear();
        }
        self.media
            .big
            .hashes
            .insert(id.to_string(), (size, sha.clone()));
        Some(sha)
    }

    /// The SHA-256 of a stored file, read a piece at a time.
    pub(super) fn stored_hash(&self, id: &MessageId, size: u64) -> Option<String> {
        let mut hash = FileHasher::new();
        let mut at = 0u64;
        while at < size {
            let n = HASH_STEP.min(usize::try_from(size - at).unwrap_or(HASH_STEP));
            match self.ports.storage.file_read(id, at, n) {
                Ok(Some(bytes)) if bytes.len() == n => hash.update(&bytes),
                _ => return None,
            }
            at += n as u64;
        }
        Some(hash.finish_b64())
    }

    /// A file message arrived from another device with a `mediabig` entry: pull the file.
    pub(super) fn want_big(&mut self, id: &MessageId, body: &Value) {
        let (Some(sha), Some(size)) = (
            body.pointer("/mediabig/sha").and_then(Value::as_str),
            body.pointer("/mediabig/size").and_then(Value::as_u64),
        ) else {
            return;
        };
        let text = |k: &str| {
            body.pointer(&format!("/file/{k}"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        self.add_big(id, sha, size, &text("name"), &text("mime"));
    }

    /// Starts fetching a big file (from the log, or from another device telling us what it is).
    pub(super) fn add_big(&mut self, id: &MessageId, sha: &str, size: u64, name: &str, mime: &str) {
        if !self.prefs.sync_media
            || !is_big(size)
            || sha.len() != 43
            || self.ports.storage.file_info(id).ok().flatten().is_some()
        {
            return;
        }
        if !self.load_big() {
            return;
        }
        if self.media.big.files.contains_key(id.as_str()) {
            return;
        }
        let Ok(usize_size) = usize::try_from(size) else {
            return;
        };
        let no_room = super::over_storage_cap(self.stored_file_bytes(), usize_size)
            || self
                .ports
                .storage
                .free_bytes()
                .is_some_and(|free| free < super::free_space_needed(usize_size));
        let name = sanitize_file_name(name);
        if no_room {
            self.hub.publish(EngineEvent::FileTurnedAway {
                name,
                size: usize_size,
            });
            return;
        }
        self.media.big.files.insert(
            id.to_string(),
            BigIn {
                size,
                sha: sha.to_owned(),
                name,
                mime: sanitize_mime(mime),
                next: 0,
                bad: 0,
            },
        );
        self.save_big();
        self.diag("file", "a big file from another device is wanted", "");
    }

    pub(super) fn load_big(&mut self) -> bool {
        if self.media.big.loaded {
            return true;
        }
        match self.ports.storage.kv(KV_BIG) {
            Ok(None) => self.media.big.files.clear(),
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(files) => self.media.big.files = files,
                Err(_) => {
                    self.diag(
                        "error",
                        "large file transfer state could not be read",
                        "stored transfer state is invalid",
                    );
                    return false;
                }
            },
            Err(_) => {
                self.diag(
                    "error",
                    "large file transfer state could not be read",
                    "storage read failed",
                );
                return false;
            }
        }
        self.media.big.loaded = true;
        true
    }

    pub(super) fn save_big_pub(&mut self) {
        self.save_big();
    }

    fn save_big(&mut self) {
        let files = self.media.big.files.clone();
        self.save_json(KV_BIG, &files);
    }

    /// Bulk work: asks a linked device of ours for the next window of every big file still to come, and again for one
    /// that went quiet.
    pub(super) fn tick_big(&mut self) {
        if !self.load_big() {
            return;
        }
        if self.media.big.files.is_empty() || !self.prefs.sync_media {
            return;
        }
        let now = self.now();
        let ids: Vec<String> = self.media.big.files.keys().cloned().collect();
        for id in ids {
            // Stored by another path (the friend's own transfer): nothing left to fetch.
            if MessageId::new(id.as_str())
                .ok()
                .and_then(|mid| self.ports.storage.file_info(&mid).ok().flatten())
                .is_some()
            {
                self.media.big.forget(&id);
                self.save_big();
                continue;
            }
            if self.drop_big_if_gone(&id) {
                continue;
            }
            if self
                .media
                .big
                .retry_after
                .get(&id)
                .is_some_and(|at| now < *at)
            {
                continue;
            }
            if self
                .media
                .big
                .asked
                .get(&id)
                .is_some_and(|(at, _)| now.saturating_sub(*at) < STALL_MS)
            {
                continue;
            }
            if self.media.big.asked.remove(&id).is_some() {
                *self.media.big.stalls.entry(id.clone()).or_default() += 1;
            }
            if self
                .media
                .big
                .stalls
                .get(&id)
                .is_some_and(|n| *n >= MAX_STALLS)
            {
                self.media.big.stalls.remove(&id);
                self.media
                    .big
                    .retry_after
                    .insert(id, now.saturating_add(SLOW_MS));
                continue;
            }
            let whole = self
                .media
                .big
                .files
                .get(&id)
                .is_some_and(|f| f.next >= f.size);
            match MessageId::new(id.as_str()) {
                // Everything is staged but could not be committed yet: try again.
                Ok(mid) if whole => self.big_done(&mid),
                _ => self.ask_window(&id),
            }
        }
    }

    /// The file's message is gone (its chat erased, the friend removed, every message erased): a fetch would go on for
    /// ever, as the finished file can never be stored without its message, and keep the deleted file staged. Stopped
    /// and what was staged dropped. Whether it was gone.
    fn drop_big_if_gone(&mut self, id: &str) -> bool {
        let Ok(mid) = MessageId::new(id) else {
            return false;
        };
        let gone = self
            .ports
            .storage
            .messages_by_id(&std::collections::BTreeSet::from([mid.clone()]))
            .is_ok_and(|rows| rows.is_empty());
        if gone {
            self.media.big.forget(id);
            let _ = self.ports.storage.part_drop(&mid);
            self.save_big();
        }
        gone
    }

    /// Asks the first ready device of ours for the window that follows what is staged.
    fn ask_window(&mut self, id: &str) {
        let Some(file) = self.media.big.files.get(id) else {
            return;
        };
        let (at, size, sha) = (file.next, file.size, file.sha.clone());
        let mut ready: Vec<_> = self
            .own_other_devices()
            .into_iter()
            .filter(|p| self.peers.get(p).is_some_and(super::Peer::ready))
            .collect();
        self.media.big.order_sources(id, &mut ready);
        let frame = json!({ "v": 1, "kind": "media_big_get", "id": id, "sha": sha, "at": at });
        if let Some(peer) = ready
            .into_iter()
            .find(|peer| self.send_secure(peer, &frame))
        {
            self.media.big.source.insert(id.to_owned(), peer);
            let to = at.saturating_add(WINDOW * PIECE as u64).min(size);
            let now = self.now();
            self.media.big.asked.insert(id.to_owned(), (now, to));
        }
    }

    /// Another device of ours asks for a window of a big file we hold: read from the database and sent, nothing kept.
    pub(super) fn on_media_big_get(&mut self, peer: &UserId, frame: &Value) {
        if !self.media.bulk || self.transfer_waits_for_wifi() || !self.prefs.sync_media {
            return;
        }
        let (Some(id), Some(at)) = (
            frame
                .get("id")
                .and_then(Value::as_str)
                .and_then(|i| MessageId::new(i).ok()),
            frame.get("at").and_then(Value::as_u64),
        ) else {
            return;
        };
        let info = match self.ports.storage.file_info(&id) {
            Ok(Some(info)) if is_big(info.size) => info,
            // This device does not have the file: say so, so the asker turns to another device at once.
            Ok(_) => {
                self.send_secure(peer, &json!({ "v": 1, "kind": "media_big_none", "id": id }));
                return;
            }
            Err(_) => return,
        };
        // The window covers the same bytes whatever the piece size (the asker waits for all of them); over Bluetooth
        // the pieces are smaller so each frame fits the BLE limit. Receivers take any piece up to `PIECE`.
        let piece_size = if self.on_bluetooth(peer) {
            super::media::BLE_PIECE_BYTES
        } else {
            PIECE
        };
        let mut at = at;
        let window_end = at.saturating_add(WINDOW * PIECE as u64);
        while at < window_end {
            if at >= info.size {
                return;
            }
            let n = piece_size.min(usize::try_from(info.size - at).unwrap_or(piece_size));
            let Ok(Some(bytes)) = self.ports.storage.file_read(&id, at, n) else {
                return;
            };
            if bytes.len() != n {
                return;
            }
            let piece = json!({
                "v": 1, "kind": "media_big_data", "id": id, "at": at, "size": info.size, "d": codec::encode(&bytes),
            });
            if !self.send_secure(peer, &piece) {
                return;
            }
            at += n as u64;
        }
    }

    /// The device asked does not hold the file: ask another one at the next tick.
    pub(super) fn on_media_big_none(&mut self, peer: &UserId, frame: &Value) {
        let Some(id) = frame.get("id").and_then(Value::as_str) else {
            return;
        };
        if self.media.big.source.get(id) == Some(peer) && self.media.big.asked.remove(id).is_some()
        {
            *self.media.big.stalls.entry(id.to_owned()).or_default() += 1;
        }
    }

    /// A piece of a big file: staged if it is the next one (a repeat or a stray is dropped).
    pub(super) fn on_media_big_data(&mut self, peer: &UserId, frame: &Value) {
        if !self.media.bulk || self.transfer_waits_for_wifi() || !self.prefs.sync_media {
            return;
        }
        let Some(key) = frame.get("id").and_then(Value::as_str) else {
            return;
        };
        if !self.media.big.asked.contains_key(key) || self.media.big.source.get(key) != Some(peer) {
            return;
        }
        let (Some(id), Some(at), Some(size), Some(data)) = (
            frame.get("id").and_then(Value::as_str),
            frame.get("at").and_then(Value::as_u64),
            frame.get("size").and_then(Value::as_u64),
            frame
                .get("d")
                .and_then(Value::as_str)
                .and_then(codec::decode),
        ) else {
            return;
        };
        if !self.load_big() {
            return;
        }
        let Some(file) = self.media.big.files.get(id) else {
            return;
        };
        if file.size != size || file.next != at || data.is_empty() || data.len() > PIECE {
            return;
        }
        let Ok(mid) = MessageId::new(id) else {
            return;
        };
        // Stored meanwhile (the friend's own transfer finished first): its rows are the file's now, so stop here.
        if self.ports.storage.file_info(&mid).ok().flatten().is_some() {
            self.media.big.forget(id);
            self.save_big();
            return;
        }
        let end = at + data.len() as u64;
        if end > size
            || self
                .ports
                .storage
                .part_write(&mid, size, at, &data)
                .is_err()
        {
            self.media.big.asked.remove(id);
            self.defer_big_save(&mid);
            self.diag(
                "error",
                "a big file piece could not be staged",
                "storage write failed",
            );
            return;
        }
        if let Some(file) = self.media.big.files.get_mut(id) {
            file.next = end;
        }
        self.media.big.storage_failures.remove(id);
        self.media.big.stalls.remove(id);
        let window_to = self.media.big.asked.get(id).map_or(end, |(_, to)| *to);
        if end >= size {
            self.big_done(&mid);
        } else if end >= window_to {
            // The window is in: remember how far, and ask for the next one at once.
            self.save_big();
            let percent = u8::try_from((end * 100 / size.max(1)).min(99)).unwrap_or(99);
            self.hub.publish(EngineEvent::FileProgress {
                message_id: mid,
                percent,
            });
            self.media.big.asked.remove(id);
            if !self.drop_big_if_gone(id) {
                self.ask_window(id);
            }
        } else {
            // Pieces are still coming: the request is alive.
            let now = self.now();
            if let Some(open) = self.media.big.asked.get_mut(id) {
                open.0 = now;
            }
        }
    }

    /// Every byte is staged: check the hash, then the staged file becomes the message's file.
    fn big_done(&mut self, id: &MessageId) {
        let Some(file) = self.media.big.files.get(id.as_str()).cloned() else {
            return;
        };
        self.media.big.source.remove(id.as_str());
        self.media.big.asked.remove(id.as_str());
        self.media.big.retry_after.remove(id.as_str());
        let matches = match self.staged_hash(id, file.size) {
            Ok(hash) => hash.as_deref() == Some(file.sha.as_str()),
            Err(_) => {
                self.defer_big_save(id);
                return;
            }
        };
        if !matches {
            self.media.big.storage_failures.remove(id.as_str());
            let _ = self.ports.storage.part_drop(id);
            let bad = file.bad + 1;
            if bad >= MAX_BAD {
                self.media.big.files.remove(id.as_str());
                self.diag(
                    "error",
                    "a big file from another device did not match and was given up",
                    "",
                );
            } else if let Some(f) = self.media.big.files.get_mut(id.as_str()) {
                f.next = 0;
                f.bad = bad;
                self.diag("error", "a big file did not match; fetching it again", "");
            }
            self.save_big();
            return;
        }
        let stored = self.ports.storage.apply(&[StorageOp::CommitPart {
            message_id: id.clone(),
            name: file.name,
            mime: file.mime,
        }]);
        if stored.is_ok() {
            self.media.big.storage_failures.remove(id.as_str());
            self.media.big.files.remove(id.as_str());
            self.save_big();
            self.diag("file", "a big file arrived from another device", "");
            self.hub.publish(EngineEvent::FileProgress {
                message_id: id.clone(),
                percent: 100,
            });
        } else {
            // The message may not be stored yet: the whole file is kept and the commit tried again at the next tick.
            self.diag(
                "file",
                "a big file from another device could not be saved yet",
                "storage write failed",
            );
            self.defer_big_save(id);
        }
    }

    fn defer_big_save(&mut self, id: &MessageId) {
        let retry = self
            .now()
            .saturating_add(self.media.big.storage_retry_delay(id.as_str()));
        self.media.big.retry_after.insert(id.to_string(), retry);
        self.save_big();
    }

    fn staged_hash(
        &self,
        id: &MessageId,
        size: u64,
    ) -> Result<Option<String>, privcord_ports::StorageError> {
        let mut hash = FileHasher::new();
        let mut at = 0u64;
        while at < size {
            let n = HASH_STEP.min(usize::try_from(size - at).unwrap_or(HASH_STEP));
            match self.ports.storage.part_read(id, at, n)? {
                Some(bytes) if bytes.len() == n => hash.update(&bytes),
                _ => return Ok(None),
            }
            at += n as u64;
        }
        Ok(Some(hash.finish_b64()))
    }

    /// What a device of ours that holds a big file tells another that asked for it by message id.
    pub(super) fn big_have(&mut self, id: &MessageId) -> Option<Value> {
        let info = self.ports.storage.file_info(id).ok()??;
        let sha = if is_big(info.size) {
            self.cached_hash(id, info.size)?
        } else {
            return None;
        };
        Some(json!({
            "t": "media-have", "id": id, "big": { "sha": sha, "size": info.size }, "name": info.name, "mime": info.mime,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_retry_is_bounded_and_independent_per_file() {
        let mut state = BigState::default();
        for multiplier in [1, 2, 4, 8, 16, 32, 32] {
            assert_eq!(state.storage_retry_delay("one"), multiplier * STALL_MS);
        }
        assert_eq!(state.storage_retry_delay("two"), STALL_MS);
    }

    #[test]
    fn a_stalled_source_yields_to_the_next_device_and_unrelated_disconnects_do_not_interrupt_it(
    ) -> Result<(), String> {
        let a = UserId::new("a".repeat(64)).map_err(|err| format!("{err:?}"))?;
        let b = UserId::new("b".repeat(64)).map_err(|err| format!("{err:?}"))?;
        let mut state = BigState::default();
        state.source.insert("file".into(), a.clone());
        state.stalls.insert("file".into(), 1);
        let mut ready = [a.clone(), b.clone()];
        state.order_sources("file", &mut ready);
        assert_eq!(ready[0], b);
        state.source.insert("file".into(), b.clone());
        state.stalls.remove("file");
        state.asked.insert("file".into(), (1, 100));
        state.disconnected(&a);
        assert!(state.asked.contains_key("file"));
        let mut ready = [a, b.clone()];
        state.order_sources("file", &mut ready);
        assert_eq!(ready[0], b);
        state.disconnected(&b);
        assert!(state.asked.is_empty());
        Ok(())
    }
}
