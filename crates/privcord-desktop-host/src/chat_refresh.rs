//! Desktop window updates. A baseline holds IDs and keyed fingerprints, never a second copy of message text.

use privcord_ffi::{ConversationDto, SnapshotDto};
use serde_json::{json, Map, Value};
use std::{
    collections::HashMap,
    hash::{BuildHasher, RandomState},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{json_of, HostError};

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(crate) struct ChatRefresh {
    hashes: RandomState,
    previous: Option<Baseline>,
}

#[derive(Default)]
struct Conversation {
    messages: HashMap<String, u64>,
    last: u64,
    unread: u32,
}

struct Baseline {
    revision: String,
    fields: HashMap<String, u64>,
    order: Vec<String>,
    chats: HashMap<String, Conversation>,
}

impl ChatRefresh {
    pub(crate) fn update(
        &mut self,
        base: Option<&str>,
        mut snapshot: SnapshotDto,
        prefs: &privcord_engine::core::Prefs,
    ) -> Result<Value, HostError> {
        let conversations = std::mem::take(&mut snapshot.conversations);
        let Value::Object(mut fields) = json_of(&snapshot)? else {
            return Err("snapshot must be an object".into());
        };
        fields.remove("conversations");
        fields.insert("prefs".into(), json_of(prefs)?);

        let order: Vec<_> = conversations.iter().map(|chat| chat.id.clone()).collect();
        let next = Baseline {
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed).to_string(),
            fields: fields
                .iter()
                .map(|(key, value)| (key.clone(), self.hashes.hash_one(value)))
                .collect(),
            chats: conversations
                .iter()
                .map(|chat| {
                    (
                        chat.id.clone(),
                        Conversation {
                            messages: chat
                                .messages
                                .iter()
                                .map(|m| (m.id.clone(), self.hashes.hash_one(m)))
                                .collect(),
                            last: self.hashes.hash_one(&chat.last),
                            unread: chat.unread,
                        },
                    )
                })
                .collect(),
            order,
        };
        let response = if let Some(previous) = self
            .previous
            .as_ref()
            .filter(|p| Some(p.revision.as_str()) == base)
        {
            fields.retain(|key, _| previous.fields.get(key) != next.fields.get(key));
            let changes: Vec<_> = conversations
                .iter()
                .filter_map(|chat| {
                    changes(
                        chat,
                        previous.chats.get(&chat.id),
                        next.chats.get(&chat.id)?,
                    )
                })
                .collect();
            let mut response = Map::from_iter([
                ("revision".into(), json!(next.revision)),
                ("base".into(), json!(previous.revision)),
                ("fields".into(), Value::Object(fields)),
                ("chats".into(), Value::Array(changes)),
            ]);
            if previous.order != next.order {
                response.insert("order".into(), json!(next.order));
            }
            Value::Object(response)
        } else {
            fields.insert("conversations".into(), json_of(&conversations)?);
            json!({ "revision": next.revision, "snapshot": fields })
        };
        self.previous = Some(next);
        Ok(response)
    }
}

fn changes(
    chat: &ConversationDto,
    previous: Option<&Conversation>,
    next: &Conversation,
) -> Option<Value> {
    let mut patch = Map::new();
    if previous.is_none_or(|p| p.last != next.last) {
        patch.insert("last".into(), json!(chat.last));
    }
    if previous.is_none_or(|p| p.unread != next.unread) {
        patch.insert("unread".into(), json!(chat.unread));
    }
    let upserts: Vec<_> = chat
        .messages
        .iter()
        .enumerate()
        .filter_map(|(index, m)| {
            let old = previous.and_then(|p| p.messages.get(&m.id));
            (old != next.messages.get(&m.id)).then(|| json!({ "index": index, "message": m }))
        })
        .collect();
    if !upserts.is_empty() {
        patch.insert("messages".into(), json!(upserts));
    }
    if let Some(previous) = previous {
        let removed: Vec<_> = previous
            .messages
            .keys()
            .filter(|id| !next.messages.contains_key(*id))
            .collect();
        if !removed.is_empty() {
            patch.insert("removed".into(), json!(removed));
        }
    }
    if patch.is_empty() {
        return None;
    }
    patch.insert("id".into(), json!(chat.id));
    Some(Value::Object(patch))
}
