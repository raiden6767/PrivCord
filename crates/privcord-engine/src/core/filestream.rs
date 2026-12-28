//! Sending a file in windows, and keeping its bytes sealed while it is in memory.
//!
//! A file is offered alone; the receiver answers with `file_have` (where it is: 0, or further if it kept part of an
//! earlier try). The sender then sends a window of chunks, and sends the next whenever the receiver's `file_ack` says it
//! got far enough, so a big file never floods the link. A receiver that never answers (an older version) is sent the
//! whole file after `HAVE_WAIT_MS` if it is small enough for that version, as before.
//!
//! Neither side holds the file in memory. The sender reads each chunk from the (encrypted) database when it goes into a
//! frame, and works out the file's hash by reading it a piece at a time. The receiver writes what arrives to a staging
//! file in the database, a window at a time, and the file becomes the message's file in the same write as the message
//! (`StorageOp::CommitPart`), so what a transfer keeps in memory is never more than a window or two.

use super::Core;
use privcord_domain::{
    codec,
    files::{file_chunks, ChunkStore, FileChunk, FileHasher, FileOffer},
    limits::{FILE_CHUNK_BYTES, FILE_WINDOW_CHUNKS, LEGACY_MAX_FILE_BYTES},
    message::MessageKind,
    ConversationId, MessageId, UserId,
};
use privcord_ports::Storage;
use serde_json::Value;
use std::sync::Arc;

/// How long a retrying sender waits for `file_have` before sending the whole file (to a receiver that may not know it).
pub(super) const HAVE_WAIT_MS: i64 = 10_000;
/// An upload (a file handed over in pieces) that is not finished within this long is removed.
const UPLOAD_TTL_MS: i64 = 6 * 60 * 60 * 1000;
/// How often staged files nobody is receiving are swept out.
const PART_SWEEP_MS: i64 = 60_000;
/// A transfer the receiver has not answered for this long is dropped (the retry offers it again).
const STALL_MS: i64 = 90_000;

/// Bytes read from the database at a time when a file's hash is worked out.
const HASH_STEP: usize = 1 << 20;
/// Chunks the receiver collects before they are written to the staging file (one window).
const STAGE_EVERY_BYTES: usize = FILE_WINDOW_CHUNKS * FILE_CHUNK_BYTES;

/// The chunks of a file being received: written to a staging file in the database a window at a time.
pub(super) struct StagedChunks {
    storage: Arc<dyn Storage>,
    id: MessageId,
    size: u64,
    /// Bytes already in the staging file; those after them wait here for the next write.
    flushed: usize,
    pending: Vec<u8>,
    /// A write failed: the file will not match its hash, and the sender is told it was refused.
    broken: bool,
}

impl std::fmt::Debug for StagedChunks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StagedChunks")
            .field("id", &self.id)
            .field("flushed", &self.flushed)
            .finish_non_exhaustive()
    }
}

impl StagedChunks {
    pub fn new(storage: Arc<dyn Storage>, id: &MessageId, size: usize) -> Self {
        Self {
            storage,
            id: id.clone(),
            size: size as u64,
            flushed: 0,
            pending: Vec::new(),
            broken: false,
        }
    }

    /// A store that already holds the first `chunks` chunks (the staging file an earlier attempt left).
    pub fn resumed(storage: Arc<dyn Storage>, id: &MessageId, size: usize, chunks: usize) -> Self {
        let mut s = Self::new(storage, id, size);
        s.flushed = chunks * FILE_CHUNK_BYTES;
        s
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        if self
            .storage
            .part_write(&self.id, self.size, self.flushed as u64, &self.pending)
            .is_err()
        {
            self.broken = true;
        }
        self.flushed += self.pending.len();
        self.pending.clear();
    }
}

impl ChunkStore for StagedChunks {
    fn push(&mut self, chunk: &[u8]) {
        self.pending.extend_from_slice(chunk);
        if self.pending.len() >= STAGE_EVERY_BYTES {
            self.flush();
        }
    }

    fn range(&self, from: usize, to: usize) -> Vec<u8> {
        let held = self.flushed + self.pending.len();
        let (a, b) = (
            from.saturating_mul(FILE_CHUNK_BYTES).min(held),
            to.saturating_mul(FILE_CHUNK_BYTES).min(held),
        );
        let mut out = Vec::with_capacity(b.saturating_sub(a));
        if a < self.flushed {
            let upto = b.min(self.flushed);
            if let Ok(Some(bytes)) =
                self.storage
                    .part_read(&self.id, a as u64, upto.saturating_sub(a))
            {
                out.extend_from_slice(&bytes);
            }
        }
        if b > self.flushed {
            let start = a.max(self.flushed) - self.flushed;
            if let Some(tail) = self.pending.get(start..b - self.flushed) {
                out.extend_from_slice(tail);
            }
        }
        out
    }

    fn take(&mut self) -> Vec<u8> {
        self.flush();
        let all = self.flushed;
        let out = self
            .storage
            .part_read(&self.id, 0, all)
            .ok()
            .flatten()
            .unwrap_or_default();
        let _ = self.storage.part_drop(&self.id);
        self.flushed = 0;
        out
    }

    fn checkpoint(&mut self) -> Option<usize> {
        self.flush();
        (!self.broken).then_some(self.flushed / FILE_CHUNK_BYTES)
    }

    fn finish_staged(&mut self, chunks: usize) -> Option<String> {
        self.flush();
        let total = usize::try_from(self.size).unwrap_or(usize::MAX);
        let held = chunks.saturating_mul(FILE_CHUNK_BYTES).min(total);
        if self.broken || self.flushed != held {
            // Not a hash anything matches.
            return Some(String::new());
        }
        let mut hash = FileHasher::new();
        let mut at = 0;
        while at < held {
            let n = HASH_STEP.min(held - at);
            match self.storage.part_read(&self.id, at as u64, n) {
                Ok(Some(bytes)) if bytes.len() == n => hash.update(&bytes),
                _ => return Some(String::new()),
            }
            at += n;
        }
        Some(hash.finish_b64())
    }
}

/// A file being sent: its offer. The bytes stay in the database; each chunk is read when it goes out. Shared by every
/// recipient of the message.
pub(super) struct FileSend {
    offer: FileOffer,
    chunks: usize,
}

/// How far one recipient has got.
pub(super) struct FileStream {
    total: usize,
    /// The receiver has this many chunks.
    acked: usize,
    /// Chunks sent so far.
    sent_to: usize,
    /// When the receiver last answered.
    at: i64,
    /// When the receiver took the offer, and the last quarter of the file written to the diagnostics log.
    started: i64,
    quarter: usize,
}

impl Core {
    /// Makes the offer for a file message: its hash is worked out once, reading the file from storage a piece at a time.
    fn ensure_send(&mut self, id: &MessageId) -> bool {
        if self.file_sends.contains_key(id) {
            return true;
        }
        let Some(row) = self.message(id) else {
            return false;
        };
        if row.message.kind != MessageKind::File {
            return false;
        }
        let Ok(Some(info)) = self.ports.storage.file_info(id) else {
            return false;
        };
        let Ok(size) = usize::try_from(info.size) else {
            return false;
        };
        let mut hash = FileHasher::new();
        let mut at = 0;
        while at < size {
            let n = HASH_STEP.min(size - at);
            match self.ports.storage.file_read(id, at as u64, n) {
                Ok(Some(bytes)) if bytes.len() == n => hash.update(&bytes),
                _ => return false,
            }
            at += n;
        }
        let group = match &row.conversation {
            ConversationId::Group(g) => Some(g.as_str().to_owned()),
            _ => None,
        };
        let Ok(offer) = FileOffer::describe(
            id.clone(),
            group,
            &info.name,
            &info.mime,
            size,
            hash.finish_b64(),
            row.message.client_created_at,
            row.message.reply_to.clone(),
        ) else {
            return false;
        };
        let chunks = size.div_ceil(FILE_CHUNK_BYTES);
        self.file_sends
            .insert(id.clone(), FileSend { offer, chunks });
        true
    }

    /// The offer frame for a file message.
    pub(super) fn file_offer_frame(&mut self, id: &MessageId) -> Option<Value> {
        if self.file_blocked(id) || !self.ensure_send(id) {
            return None;
        }
        Some(self.file_sends.get(id)?.offer.to_frame())
    }

    /// Tells the screens how far a file has got with the receiver (what they have confirmed, never the whole until the
    /// delivery receipt comes).
    pub(super) fn show_active_file_progress(&mut self, id: &MessageId) {
        // Multiple recipients share one outgoing message. Show the slowest active stream so a
        // fast recipient's acknowledgments cannot disguise another recipient's unfinished transfer.
        let percent = self
            .file_streams
            .iter()
            .filter(|((_, message_id), _)| message_id == id)
            .map(|(_, stream)| {
                u8::try_from((stream.acked * 100 / stream.total.max(1)).min(99)).unwrap_or(99)
            })
            .min();
        if let Some(percent) = percent {
            self.hub.publish(crate::api::EngineEvent::FileProgress {
                message_id: id.clone(),
                percent,
            });
        }
    }

    fn file_recipient_allowed(&self, peer: &UserId, id: &MessageId) -> bool {
        let who = Self::person_of(peer);
        self.owes_file(peer, id, self.now()) && self.outbox_recipient_allowed(id, &who)
    }

    fn owes_file(&self, peer: &UserId, id: &MessageId, now: i64) -> bool {
        let who = Self::person_of(peer);
        self.outbox
            .iter()
            .any(|entry| &entry.message_id == id && entry.recipient == who && !entry.expired(now))
    }

    /// Sends the next window of chunks to one recipient: up to `FILE_WINDOW_CHUNKS` past what they have.
    fn pump_stream(&mut self, peer: &UserId, id: &MessageId) {
        if self.file_blocked(id) || !self.file_recipient_allowed(peer, id) {
            return;
        }
        let key = (peer.clone(), id.clone());
        let Some(st) = self.file_streams.get(&key) else {
            return;
        };
        let (from, limit) = (st.sent_to, (st.acked + FILE_WINDOW_CHUNKS).min(st.total));
        if !self.file_sends.contains_key(id) {
            return;
        }
        // Read from the database as the window goes out; a chunk that cannot be read ends the window there.
        let frames: Vec<Value> = (from..limit)
            .map_while(|i| {
                let plain = self
                    .ports
                    .storage
                    .file_read(id, (i * FILE_CHUNK_BYTES) as u64, FILE_CHUNK_BYTES)
                    .ok()
                    .flatten()
                    .filter(|b| !b.is_empty())?;
                Some(
                    FileChunk {
                        message_id: id.clone(),
                        index: i,
                        data: codec::encode(&plain),
                    }
                    .to_frame(),
                )
            })
            .collect();
        let mut sent = from;
        for f in frames {
            if !self.send_secure(peer, &f) {
                break;
            }
            sent += 1;
        }
        if let Some(st) = self.file_streams.get_mut(&key) {
            st.sent_to = sent;
        }
    }

    /// Sender: a receiver said where it is. Starts the window.
    pub(super) fn on_file_have(&mut self, peer: &UserId, frame: &Value) {
        let Some(id) = frame
            .get("messageId")
            .and_then(Value::as_str)
            .and_then(|s| MessageId::new(s).ok())
        else {
            return;
        };
        if self
            .file_waits
            .remove(&(peer.clone(), id.clone()))
            .is_none()
            || !self.file_recipient_allowed(peer, &id)
            || !self.ensure_send(&id)
        {
            return;
        }
        let total = self.file_sends.get(&id).map_or(0, |s| s.chunks);
        let next = frame
            .get("next")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n < total)
            .unwrap_or(0);
        let at = self.now();
        self.file_streams.insert(
            (peer.clone(), id.clone()),
            FileStream {
                total,
                acked: next,
                sent_to: next,
                at,
                started: at,
                quarter: 0,
            },
        );
        self.show_active_file_progress(&id);
        self.pump_stream(peer, &id);
    }

    /// Sender: the receiver got this far. Moves the window on, and gives the transfer more time before it is offered again.
    pub(super) fn on_file_ack(&mut self, peer: &UserId, frame: &Value) {
        let Some(id) = frame
            .get("messageId")
            .and_then(Value::as_str)
            .and_then(|s| MessageId::new(s).ok())
        else {
            return;
        };
        let next = frame
            .get("next")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        if !self.file_recipient_allowed(peer, &id) {
            return;
        }
        let now = self.now();
        let key = (peer.clone(), id.clone());
        let Some(st) = self.file_streams.get_mut(&key) else {
            return;
        };
        let next = next.min(st.sent_to);
        if next <= st.acked {
            return;
        }
        let gap = now - st.at;
        st.acked = next;
        st.at = now;
        let (acked, total) = (st.acked, st.total);
        // A slow transfer is told apart in the diagnostics log: how long each quarter took, and how long the receiver took to
        // answer the last window (a big gap is the network or the receiver, not the engine).
        let quarter = acked * 4 / total.max(1);
        let started = st.started;
        let logged = quarter > st.quarter;
        if logged {
            st.quarter = quarter;
        }
        let who = Self::person_of(peer);
        if let Some(o) = self
            .outbox
            .iter_mut()
            .find(|o| o.message_id == id && o.recipient == who)
        {
            o.next_try_ms = now + super::FILE_RETRY_AFTER_MS;
        }
        if logged {
            self.diag(
                "file",
                "send progress",
                &format!("{acked}/{total} chunks, {} ms since the offer was taken, last answer took {gap} ms", now - started),
            );
        }
        self.show_active_file_progress(&id);
        self.pump_stream(peer, &id);
    }

    /// The chunks of a stored file from `from` on, as frames (for a receiver that does not answer).
    fn chunk_frames(&self, id: &MessageId, from: usize) -> Vec<Value> {
        let Ok(Some(file)) = self.ports.storage.file(id) else {
            return Vec::new();
        };
        file_chunks(id, &file.bytes)
            .skip(from)
            .map(|c| c.to_frame())
            .collect()
    }

    /// Housekeeping, every tick: gives up on stalled or finished transfers, forgets sealed files nobody is owed, and sends a
    /// whole small file to a receiver that did not answer in time.
    pub(super) fn tick_file_waits(&mut self) {
        let now = self.now();
        // Files staged for a transfer that is over (the link dropped, the app was closed) are removed once a minute.
        if now - self.parts_swept_at >= PART_SWEEP_MS {
            self.parts_swept_at = now;
            self.expire_partials();
            // An upload nobody finished within six hours is given up.
            self.staging.retain(|_, at| now - *at < UPLOAD_TTL_MS);
            // The big files being fetched are read from storage first: they are loaded lazily by the transfer tick,
            // which does not run while bulk transfers wait (mobile data, low battery), and a sweep before it deleted
            // a half-finished download.
            // If the durable big-transfer index is unreadable, its staged pieces are still live.
            // Skip sweeping until that index can be loaded; otherwise a temporary read error deletes resumable data.
            if self.load_big() {
                if let Some(parts) = self.part_ids() {
                    // Staged files a checkpoint points at stay too: they are what a transfer goes on from.
                    let live: Vec<MessageId> = self
                        .peers
                        .values()
                        .flat_map(|p| p.files.active_ids())
                        .chain(self.staging.keys().cloned())
                        .chain(self.media.big.ids())
                        .chain(parts.into_iter().filter_map(|i| MessageId::new(i).ok()))
                        .collect();
                    let _ = self.ports.storage.part_sweep(&live);
                } else {
                    self.diag(
                        "error",
                        "file resume index could not be read",
                        "staged pieces were not swept",
                    );
                }
            }
        }
        let mut stalled = std::collections::HashSet::new();
        let mut ended = Vec::new();
        let outbox = &self.outbox;
        self.file_streams.retain(|(peer, id), st| {
            let recipient = Self::person_of(peer);
            if !outbox
                .iter()
                .any(|o| &o.message_id == id && o.recipient == recipient && !o.expired(now))
            {
                ended.push(id.clone());
                return false;
            }
            if now - st.at > STALL_MS {
                stalled.insert((recipient, id.clone()));
                return false;
            }
            true
        });
        self.file_sends
            .retain(|id, _| outbox.iter().any(|o| &o.message_id == id));
        // A send that ended without its receipt (refused, deleted, taken by another of the person's devices, the member
        // removed) leaves no progress bar behind once nobody else is still receiving it.
        ended.sort_unstable_by(|a, b| a.as_str().cmp(b.as_str()));
        ended.dedup();
        for id in ended {
            if !self.file_streams.keys().any(|(_, i)| *i == id) {
                self.finish_progress(&id);
            }
        }
        if !stalled.is_empty() {
            for entry in &mut self.outbox {
                if stalled.contains(&(entry.recipient.clone(), entry.message_id.clone())) {
                    entry.next_try_ms = entry.next_try_ms.min(now);
                }
            }
            self.hub.publish(crate::api::EngineEvent::SettingsChanged);
        }
        if self.file_waits.is_empty() {
            return;
        }
        let due: Vec<(UserId, MessageId)> = self
            .file_waits
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for (peer, id) in due {
            self.file_waits.remove(&(peer.clone(), id.clone()));
            if self.file_blocked(&id) || !self.file_recipient_allowed(&peer, &id) {
                continue;
            }
            let small = self
                .file_sends
                .get(&id)
                .is_some_and(|s| s.offer.size <= LEGACY_MAX_FILE_BYTES);
            if !small {
                continue;
            }
            for f in self.chunk_frames(&id, 0) {
                if !self.send_secure(&peer, &f) {
                    break;
                }
            }
        }
    }

    /// Sender: the link carrying a file dropped, so it need not wait out the retry delay: it goes again as soon as the link
    /// is back (and the receiver says where it got to).
    pub(super) fn retry_files_now(&mut self, peer: &UserId) {
        let who = Self::person_of(peer);
        let now = self.now();
        let files: Vec<MessageId> = self
            .outbox
            .iter()
            .filter(|o| o.recipient == who && o.attempts > 0 && o.next_try_ms > now)
            .map(|o| o.message_id.clone())
            .filter(|id| {
                self.messages
                    .meta(id)
                    .is_some_and(|m| m.kind == MessageKind::File)
            })
            .collect();
        for o in self
            .outbox
            .iter_mut()
            .filter(|o| o.recipient == who && files.contains(&o.message_id))
        {
            o.next_try_ms = now;
        }
        self.file_waits.retain(|(p, _), _| p != peer);
        self.file_streams.retain(|(p, _), _| p != peer);
    }
}
