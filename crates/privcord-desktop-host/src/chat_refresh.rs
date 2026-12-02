//! Desktop window updates. A baseline holds IDs and keyed fingerprints, never a second copy of message text.

use privcord_ffi::{ConversationDto, DesktopWindowDto};
use serde_json::{json, Map, Value};
use std::{
    collections::{BTreeMap, HashMap},
    hash::{BuildHasher, RandomState},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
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
    chats: HashMap<String, Arc<Conversation>>,
    versions: BTreeMap<String, u64>,
}

impl ChatRefresh {
    pub(crate) fn known_versions(&self, base: Option<&str>) -> BTreeMap<String, u64> {
        self.previous
            .as_ref()
            .filter(|p| Some(p.revision.as_str()) == base)
            .map_or_else(BTreeMap::new, |p| p.versions.clone())
    }

    pub(crate) fn update(
        &mut self,
        base: Option<&str>,
        window: DesktopWindowDto,
    ) -> Result<Value, HostError> {
        let DesktopWindowDto {
            mut snapshot,
            prefs,
            versions,
        } = window;
        let conversations = std::mem::take(&mut snapshot.conversations);
        let Value::Object(mut fields) = json_of(&snapshot)? else {
            return Err("snapshot must be an object".into());
        };
        fields.remove("conversations");
        fields.insert("prefs".into(), json_of(&prefs)?);

        let previous = self
            .previous
            .as_ref()
            .filter(|p| Some(p.revision.as_str()) == base);
        let mut chats: HashMap<String, Arc<Conversation>> = conversations
            .iter()
            .map(|chat| {
                (
                    chat.id.clone(),
                    Arc::new(Conversation {
                        messages: chat
                            .messages
                            .iter()
                            .map(|m| (m.id.clone(), self.hashes.hash_one(m)))
                            .collect(),
                        last: self.hashes.hash_one(&chat.last),
                        unread: chat.unread,
                    }),
                )
            })
            .collect();
        for (id, _) in &versions {
            if !chats.contains_key(id) {
                let existing = previous
                    .and_then(|p| p.chats.get(id))
                    .ok_or("missing baseline for an unchanged chat")?;
                chats.insert(id.clone(), Arc::clone(existing));
            }
        }
        let next = Baseline {
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed).to_string(),
            fields: fields
                .iter()
                .map(|(key, value)| (key.clone(), self.hashes.hash_one(value)))
                .collect(),
            order: versions.iter().map(|(id, _)| id.clone()).collect(),
            versions: versions.into_iter().collect(),
            chats,
        };
        let response = if let Some(previous) = previous {
            fields.retain(|key, _| previous.fields.get(key) != next.fields.get(key));
            let changes: Vec<_> = conversations
                .iter()
                .filter_map(|chat| {
                    changes(
                        chat,
                        previous.chats.get(&chat.id).map(Arc::as_ref),
                        next.chats.get(&chat.id)?.as_ref(),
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
