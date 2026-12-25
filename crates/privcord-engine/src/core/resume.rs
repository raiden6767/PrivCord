//! Resuming a file transfer after the link dropped or the app restarted: the receiver's checkpoints.
//!
//! The receiver keeps what it has of a file in the encrypted database, in pieces: every `PART_EVERY` chunks one more whole
//! segment is added (nothing already saved is written again), and the chunks after the last segment are kept as a tail
//! that is replaced when the link goes. On the sender's next offer it says where it is (`file_have`, `filestream.rs`) and
//! the sender goes on from there.

use super::Core;
use privcord_domain::{
    files::FileOffer,
    limits::{FILE_CHUNK_BYTES, MAX_FILE_CHUNKS, PROTOCOL_VERSION},
    ConversationId, MessageId, UserId,
};
use privcord_ports::StorageOp;
use serde_json::{json, Value};

/// Chunks in one saved segment (768 KiB); also how often a checkpoint is made.
pub(super) const PART_EVERY: usize = 64;
/// Checkpoints kept at once; the oldest goes first.
const MAX_PARTS: usize = 3;
/// A checkpoint nobody went on from is dropped after this long (a day).
const PART_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const KV_PARTS: &str = "file.parts";

fn valid_staged_prefix(chunks: usize, size: usize) -> bool {
    chunks > 0
        && chunks
            .checked_mul(FILE_CHUNK_BYTES)
            .is_some_and(|bytes| bytes < size)
}

fn head_key(id: &str) -> String {
    format!("file.part.{id}")
}
fn seg_key(id: &str, k: usize) -> String {
    format!("file.part.{id}.s{k}")
}
fn tail_key(id: &str) -> String {
    format!("file.part.{id}.t")
}

impl Core {
    pub(super) fn part_ids(&self) -> Option<Vec<String>> {
        match self.ports.storage.kv(KV_PARTS) {
            Ok(None) => Some(Vec::new()),
            // Older wipes stored an empty value, not JSON. Treat it as the empty list.
            Ok(Some(bytes)) if bytes.is_empty() => Some(Vec::new()),
            Ok(Some(bytes)) => serde_json::from_slice(&bytes).ok(),
            Err(_) => None,
        }
    }

    /// What is saved for `id`: (sha256, size, whole segments).
    fn part_head(&self, id: &str) -> Option<(String, u64, usize)> {
        let h: Value = self.kv_json(&head_key(id))?;
        Some((
            h.get("sha256")?.as_str()?.to_owned(),
            h.get("size")?.as_u64()?,
            usize::try_from(h.get("segments")?.as_u64()?).ok()?,
        ))
    }

    /// Writes that remove everything saved for `id`.
    fn part_removals(&self, id: &str) -> Vec<StorageOp> {
        let segments = self
            .part_head(id)
            .map_or(0, |h| h.2.min(MAX_FILE_CHUNKS.div_ceil(PART_EVERY)));
        let mut ops = vec![
            StorageOp::SetKv {
                key: head_key(id),
                value: Vec::new(),
            },
            StorageOp::SetKv {
                key: tail_key(id),
                value: Vec::new(),
            },
        ];
        ops.extend((0..segments).map(|k| StorageOp::SetKv {
            key: seg_key(id, k),
            value: Vec::new(),
        }));
        ops
    }

    /// Saves what a transfer has so far: the new whole segments and the tail, in one batch with the list of checkpoints.
    pub(super) fn save_partial(&mut self, peer: &UserId, id: &MessageId) {
        let Some(mut ids) = self.part_ids() else {
            self.diag(
                "error",
                "file resume index could not be read",
                "checkpoint state was kept unchanged",
            );
            return;
        };
        let Some(offer) = self.peers.get(peer).and_then(|p| p.files.active_offer(id)) else {
            return;
        };
        let owner = offer
            .group_id
            .clone()
            .unwrap_or_else(|| Self::person_of(peer).as_str().to_owned());
        // A file staged in the database is its own checkpoint: only how far it got is written down.
        if let Some((sha, size, chunks)) = self
            .peers
            .get_mut(peer)
            .and_then(|p| p.files.checkpoint(id))
        {
            let key = id.as_str().to_owned();
            // Upgrading an older segmented checkpoint must clear its old
            // tail/segments, otherwise they remain in storage after commit.
            let mut ops = if self.part_head(&key).is_some_and(|h| h.2 > 0)
                || self
                    .ports
                    .storage
                    .kv(&tail_key(&key))
                    .ok()
                    .flatten()
                    .is_some_and(|b| !b.is_empty())
            {
                self.part_removals(&key)
            } else {
                Vec::new()
            };
            ops.push(StorageOp::SetKv {
                key: head_key(&key),
                value: json!({ "chat": owner, "sha256": sha, "size": size, "segments": 0, "staged": chunks, "at": self.now() })
                    .to_string()
                    .into_bytes(),
            });
            ids.retain(|i| *i != key);
            ids.push(key);
            // The oldest checkpoints go first, but never one of a file still arriving: dropping its staged bytes would
            // make it fail its hash check at the end (several files can arrive at once in a group).
            while ids.len() > MAX_PARTS {
                let Some(pos) = ids.iter().position(|i| {
                    MessageId::new(i.as_str()).map_or(true, |m| {
                        !self
                            .peers
                            .values()
                            .any(|p| p.files.active_offer(&m).is_some())
                    })
                }) else {
                    break;
                };
                let old = ids.remove(pos);
                ops.extend(self.part_removals(&old));
                if let Ok(old) = MessageId::new(old) {
                    let _ = self.ports.storage.part_drop(&old);
                }
            }
            ops.push(StorageOp::SetKv {
                key: KV_PARTS.into(),
                value: serde_json::to_vec(&ids).unwrap_or_default(),
            });
            if self.ports.storage.apply(&ops).is_err() {
                self.diag(
                    "error",
                    "file resume checkpoint could not be saved",
                    "storage write failed",
                );
            }
        }
        // The engine always uses StagedChunks. A failed checkpoint must
        // never fall back to copying possibly sparse/corrupt staged pieces
        // into a legacy in-memory-format checkpoint. A previous durable
        // checkpoint, if present, remains usable for the next attempt.
    }

    /// Checkpoints every transfer from this link (it is about to go).
    pub(super) fn checkpoint_files(&mut self, peer: &UserId) {
        let ids = self
            .peers
            .get(peer)
            .map(|p| p.files.active_ids())
            .unwrap_or_default();
        for id in ids {
            self.save_partial(peer, &id);
        }
    }

    /// What is saved for this offer, whole chunks from the start: nothing unless it is for the same file.
    pub(super) fn take_partial(&self, offer: &FileOffer) -> Vec<u8> {
        let id = offer.message_id.as_str();
        let Some((sha, size, segments)) = self.part_head(id) else {
            return Vec::new();
        };
        if sha != offer.sha256
            || size != offer.size as u64
            || segments > offer.size / (PART_EVERY * FILE_CHUNK_BYTES)
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for k in 0..segments {
            let Some(seg) = self.ports.storage.kv(&seg_key(id, k)).ok().flatten() else {
                return Vec::new();
            };
            if seg.len() != PART_EVERY * FILE_CHUNK_BYTES {
                return Vec::new();
            }
            out.extend_from_slice(&seg);
        }
        if let Some(tail) = self.ports.storage.kv(&tail_key(id)).ok().flatten() {
            if tail.len() < PART_EVERY * FILE_CHUNK_BYTES && tail.len() % FILE_CHUNK_BYTES == 0 {
                out.extend_from_slice(&tail);
            }
        }
        if out.len() >= offer.size {
            Vec::new()
        } else {
            out
        }
    }

    /// Drops the checkpoints of staged transfers nobody went on from for a day (they hold the file's bytes). One that went
    /// on from its checkpoint is arriving again and keeps its bytes, however old the checkpoint is.
    pub(super) fn expire_partials(&mut self) {
        let now = self.now();
        let Some(mut ids) = self.part_ids() else {
            self.diag(
                "error",
                "file resume index could not be read",
                "expired checkpoints were left untouched",
            );
            return;
        };
        let old: Vec<String> = ids
            .iter()
            .filter(|id| {
                self.kv_json::<Value>(&head_key(id))
                    .and_then(|h| h.get("at").and_then(Value::as_i64))
                    .is_some_and(|at| now.saturating_sub(at) > PART_TTL_MS)
            })
            .filter(|id| {
                MessageId::new(id.as_str()).map_or(true, |m| {
                    !self
                        .peers
                        .values()
                        .any(|p| p.files.active_offer(&m).is_some())
                })
            })
            .cloned()
            .collect();
        if old.is_empty() {
            return;
        }
        let mut ops = Vec::new();
        for id in &old {
            ids.retain(|i| i != id);
            ops.extend(self.part_removals(id));
            if let Ok(m) = MessageId::new(id.clone()) {
                let _ = self.ports.storage.part_drop(&m);
            }
        }
        ops.push(StorageOp::SetKv {
            key: KV_PARTS.into(),
            value: serde_json::to_vec(&ids).unwrap_or_default(),
        });
        let _ = self.ports.storage.apply(&ops);
    }

    /// How many chunks of this offer's file are staged in the database from an earlier attempt (0 if none, or if what
    /// is there is for another file).
    pub(super) fn staged_chunks(&self, offer: &FileOffer) -> usize {
        let id = offer.message_id.as_str();
        let Some(h) = self.kv_json::<Value>(&head_key(id)) else {
            return 0;
        };
        let chunks = h
            .get("staged")
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0);
        let same = h.get("sha256").and_then(Value::as_str) == Some(offer.sha256.as_str())
            && h.get("size").and_then(Value::as_u64) == Some(offer.size as u64);
        // A valid resume must be a whole, nonempty prefix shorter than the offered file.
        let there = valid_staged_prefix(chunks, offer.size)
            && matches!(
                self.ports
                    .storage
                    .part_read(&offer.message_id, (chunks * FILE_CHUNK_BYTES - 1) as u64, 1),
                Ok(Some(b)) if b.len() == 1
            );
        if same && there {
            chunks
        } else {
            0
        }
    }

    /// Forgets the checkpoint of a transfer that is over. The staged file itself is not touched: when the transfer
    /// succeeded it is about to become the stored file.
    pub(super) fn drop_partial(&mut self, id: &MessageId) {
        if self.try_drop_partial(id).is_err() {
            self.diag(
                "error",
                "file checkpoint cleanup failed",
                "will retry during cleanup",
            );
        }
    }

    fn try_drop_partial(&mut self, id: &MessageId) -> Result<(), String> {
        let Some(mut ids) = self.part_ids() else {
            return Err("File checkpoint index could not be read.".into());
        };
        if !ids.iter().any(|i| i == id.as_str()) {
            return Ok(());
        }
        ids.retain(|i| i != id.as_str());
        let mut ops = self.part_removals(id.as_str());
        ops.push(StorageOp::SetKv {
            key: KV_PARTS.into(),
            value: serde_json::to_vec(&ids).map_err(|e| e.to_string())?,
        });
        self.ports.storage.apply(&ops).map_err(|e| e.to_string())
    }

    /// Older checkpoints have no owner. Erase those conservatively on a wipe.
    pub(super) fn cancel_chat_transfers(&mut self, conv: &ConversationId) -> Result<(), String> {
        let key = conv.storage_key();
        let ids = self.part_ids();
        let mut failed = false;
        for (addr, p) in &mut self.peers {
            let person = Self::person_of(addr);
            for id in p.files.active_ids() {
                if p.files.active_offer(&id).is_some_and(|offer| {
                    offer.group_id.as_deref().unwrap_or(person.as_str()) == key
                }) {
                    p.files.abort(&id);
                    if self.ports.storage.part_drop(&id).is_err() {
                        failed = true;
                    }
                }
            }
        }
        let Some(ids) = ids else {
            self.diag(
                "error",
                "file resume index could not be read",
                "saved chat checkpoints were left untouched",
            );
            return Err("File checkpoint index could not be read.".into());
        };
        for id in ids {
            // Never mistake a storage read failure for an ownerless old
            // checkpoint and erase another conversation's transfer.
            let head = match self.ports.storage.kv(&head_key(&id)) {
                Ok(None) => None,
                Ok(Some(bytes)) if bytes.is_empty() => None,
                Ok(Some(bytes)) => match serde_json::from_slice::<Value>(&bytes) {
                    Ok(head) => Some(head),
                    Err(_) => {
                        failed = true;
                        continue;
                    }
                },
                Err(_) => {
                    failed = true;
                    continue;
                }
            };
            if head
                .as_ref()
                .and_then(|h| h.get("chat"))
                .and_then(Value::as_str)
                .is_some_and(|owner| owner != key)
            {
                continue;
            }
            match MessageId::new(id) {
                Ok(id) => {
                    if self.ports.storage.part_drop(&id).is_err()
                        || self.try_drop_partial(&id).is_err()
                    {
                        failed = true;
                    }
                }
                Err(_) => failed = true,
            }
        }
        if failed {
            Err("Some file checkpoints could not be removed.".into())
        } else {
            Ok(())
        }
    }

    /// Erase all staging data, including uncheckpointed pieces. Don't report
    /// success if storage could not prove legacy checkpoint payloads were erased.
    pub(super) fn drop_all_partials(&mut self) -> Result<(), String> {
        self.ports
            .storage
            .part_sweep(&[])
            .map_err(|e| e.to_string())?;
        let Some(ids) = self.part_ids() else {
            self.diag(
                "error",
                "file resume index could not be read",
                "staged rows removed, legacy checkpoint cleanup unverified",
            );
            return Err("Legacy file checkpoint index could not be read.".into());
        };
        if ids.is_empty() {
            return Ok(());
        }
        let mut ops = Vec::new();
        for id in ids {
            ops.extend(self.part_removals(&id));
        }
        ops.push(StorageOp::SetKv {
            key: KV_PARTS.into(),
            value: b"[]".to_vec(),
        });
        self.ports.storage.apply(&ops).map_err(|e| e.to_string())
    }

    /// Receiver: tell the sender where we are (sent after every accepted offer).
    pub(super) fn send_have(&mut self, peer: &UserId, id: &MessageId) {
        let next = self
            .peers
            .get(peer)
            .and_then(|p| p.files.next_index(id))
            .unwrap_or(0);
        self.send_secure(
            peer,
            &json!({ "v": PROTOCOL_VERSION, "kind": "file_have", "messageId": id, "next": next }),
        );
    }

    /// Receiver: tell the sender how far we got, so it may send the next window.
    pub(super) fn send_ack_progress(&mut self, peer: &UserId, id: &MessageId, next: usize) {
        self.send_secure(
            peer,
            &json!({ "v": PROTOCOL_VERSION, "kind": "file_ack", "messageId": id, "next": next }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_prefix_must_fit_and_leave_file_unfinished() {
        assert!(valid_staged_prefix(1, FILE_CHUNK_BYTES + 1));
        assert!(!valid_staged_prefix(0, FILE_CHUNK_BYTES));
        assert!(!valid_staged_prefix(1, FILE_CHUNK_BYTES));
        assert!(!valid_staged_prefix(2, FILE_CHUNK_BYTES));
        assert!(!valid_staged_prefix(usize::MAX, FILE_CHUNK_BYTES));
    }
}
