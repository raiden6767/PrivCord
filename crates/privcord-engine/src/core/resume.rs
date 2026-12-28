//! Resuming a file transfer after the link dropped or the app restarted: the receiver's checkpoints.
//!
//! The receiver keeps what it has of a file in the encrypted database, in pieces: every `PART_EVERY` chunks one more whole
//! segment is added (nothing already saved is written again), and the chunks after the last segment are kept as a tail
//! that is replaced when the link goes. On the sender's next offer it says where it is (`file_have`, `filestream.rs`) and
//! the sender goes on from there.

use super::Core;
use privcord_domain::{
    files::FileOffer,
    limits::{FILE_CHUNK_BYTES, PROTOCOL_VERSION},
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
        let segments = self.part_head(id).map_or(0, |h| h.2);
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
            let mut ops = vec![StorageOp::SetKv {
                key: head_key(&key),
                value: json!({ "chat": owner, "sha256": sha, "size": size, "segments": 0, "staged": chunks, "at": self.now() })
                    .to_string()
                    .into_bytes(),
            }];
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
            return;
        }
        let Some(p) = self.peers.get(peer) else {
            return;
        };
        let Some(next) = p.files.next_index(id) else {
            return;
        };
        let key = id.as_str().to_owned();
        let Some((offer, _)) = p.files.partial(id, 0, 0) else {
            return;
        };
        let (sha, size) = (offer.sha256.clone(), offer.size);
        let whole = next / PART_EVERY;
        let kept = self
            .part_head(&key)
            .filter(|h| h.0 == sha && h.1 == size as u64)
            .map_or(0, |h| h.2);
        let mut ops = Vec::new();
        if kept == 0 && self.part_head(&key).is_some() {
            // Saved for another file under this id: start over.
            ops.extend(self.part_removals(&key));
        }
        let Some(p) = self.peers.get(peer) else {
            return;
        };
        for k in kept..whole {
            if let Some((_, bytes)) = p.files.partial(id, k * PART_EVERY, (k + 1) * PART_EVERY) {
                ops.push(StorageOp::SetKv {
                    key: seg_key(&key, k),
                    value: bytes,
                });
            }
        }
        let tail = p
            .files
            .partial(id, whole * PART_EVERY, next)
            .map(|(_, b)| b)
            .unwrap_or_default();
        ops.push(StorageOp::SetKv {
            key: tail_key(&key),
            value: tail,
        });
        ops.push(StorageOp::SetKv {
            key: head_key(&key),
            value: json!({ "chat": owner, "sha256": sha, "size": size, "segments": whole, "at": self.now() })
                .to_string()
                .into_bytes(),
        });
        ids.retain(|i| *i != key);
        ids.push(key);
        while ids.len() > MAX_PARTS {
            let old = ids.remove(0);
            ops.extend(self.part_removals(&old));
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
        if sha != offer.sha256 || size != offer.size as u64 {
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
            if tail.len() % FILE_CHUNK_BYTES == 0 {
                out.extend_from_slice(&tail);
            }
        }
        out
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
                    .is_some_and(|at| now - at > PART_TTL_MS)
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
        let there = chunks > 0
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
        let Some(mut ids) = self.part_ids() else {
            return;
        };
        if !ids.iter().any(|i| i == id.as_str()) {
            return;
        }
        ids.retain(|i| i != id.as_str());
        let mut ops = self.part_removals(id.as_str());
        ops.push(StorageOp::SetKv {
            key: KV_PARTS.into(),
            value: serde_json::to_vec(&ids).unwrap_or_default(),
        });
        let _ = self.ports.storage.apply(&ops);
    }

    /// Older checkpoints have no owner. Erase those conservatively on a wipe.
    pub(super) fn cancel_chat_transfers(&mut self, conv: &ConversationId) {
        let key = conv.storage_key();
        let ids = self.part_ids();
        for (addr, p) in &mut self.peers {
            let person = Self::person_of(addr);
            for id in p.files.active_ids() {
                if p.files.active_offer(&id).is_some_and(|offer| {
                    offer.group_id.as_deref().unwrap_or(person.as_str()) == key
                }) {
                    p.files.abort(&id);
                    let _ = self.ports.storage.part_drop(&id);
                }
            }
        }
        let Some(ids) = ids else {
            self.diag(
                "error",
                "file resume index could not be read",
                "saved chat checkpoints were left untouched",
            );
            return;
        };
        for id in ids {
            let head = self.kv_json::<Value>(&head_key(&id));
            if head
                .as_ref()
                .and_then(|h| h.get("chat"))
                .and_then(Value::as_str)
                .is_some_and(|owner| owner != key)
            {
                continue;
            }
            if let Ok(id) = MessageId::new(id) {
                let _ = self.ports.storage.part_drop(&id);
                self.drop_partial(&id);
            }
        }
    }

    /// Forgets every checkpoint (erasing messages or files, cancelling transfers).
    pub(super) fn drop_all_partials(&mut self) {
        let Some(ids) = self.part_ids() else {
            // This path is used by explicit erase operations. Remove every staged file even if the index is unreadable.
            let _ = self.ports.storage.part_sweep(&[]);
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: KV_PARTS.into(),
                value: Vec::new(),
            }]);
            self.diag(
                "error",
                "file resume index could not be read",
                "all staged pieces were removed during erase",
            );
            return;
        };
        if ids.is_empty() {
            return;
        }
        let mut ops = Vec::new();
        for id in ids {
            ops.extend(self.part_removals(&id));
            if let Ok(id) = MessageId::new(id) {
                let _ = self.ports.storage.part_drop(&id);
            }
        }
        ops.push(StorageOp::SetKv {
            key: KV_PARTS.into(),
            value: Vec::new(),
        });
        let _ = self.ports.storage.apply(&ops);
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
