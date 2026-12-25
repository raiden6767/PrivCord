//! The messages the engine knows about, without holding the whole history's text in memory.
//!
//! Every message has a small index entry (`Meta`: chat, sender, time, kind, delivery state, read time): that is all most
//! of the engine asks about a message. Only the newest `HOT_PER_CHAT` messages of each chat (and every message still
//! owed to someone) also keep their text and quoted reply (`Body`), and even that only sealed (AES-256-GCM under a key
//! made at start, see `RamSeal`): the plain text exists for the moment something uses it. Older messages are "cold" and
//! their text is read back from storage (itself encrypted, SQLCipher) when something needs it (`Core::message`,
//! `Core::rows_for`). Storage stays the only place the history lives; this adds nothing to it and writes nothing.

use privcord_crypto::ramseal::RamSeal;
use privcord_domain::{
    message::{ChatMessage, DeliveryState, MessageKind, ReplyRef, TransportKind},
    text::cmp_utf16,
    ConversationId, MessageId, UserId,
};
use privcord_ports::{StoredMessage, StoredMessageMeta};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// Messages of one chat that keep their text in memory.
pub(super) const HOT_PER_CHAT: usize = 256;
/// A chat holding more than this many hot messages cools the oldest down to `HOT_PER_CHAT`.
const TRIM_AT: usize = 512;

/// What is known of every message.
#[derive(Debug, Clone)]
pub(super) struct Meta {
    pub conversation: ConversationId,
    pub sender_id: UserId,
    pub client_created_at: i64,
    pub kind: MessageKind,
    pub delivery_state: DeliveryState,
    pub read_at: Option<i64>,
}

fn compare(a: (&MessageId, &Meta), b: (&MessageId, &Meta)) -> Ordering {
    a.1.client_created_at
        .cmp(&b.1.client_created_at)
        .then_with(|| cmp_utf16(a.0.as_str(), b.0.as_str()))
}

/// The rest of a message, kept for the newest ones only.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Body {
    client_message_id: MessageId,
    text: String,
    transport: TransportKind,
    reply_to: Option<ReplyRef>,
}

/// The sender's clock, then the JavaScript-compatible order of message IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OrderKey(i64, MessageId);

impl Ord for OrderKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0
            .cmp(&other.0)
            .then_with(|| cmp_utf16(self.1.as_str(), other.1.as_str()))
    }
}

impl PartialOrd for OrderKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Default)]
struct ChatIndex {
    version: u64,
    ordered: BTreeSet<OrderKey>,
    unread: HashMap<UserId, usize>,
}

impl ChatIndex {
    fn changed(&mut self) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.version = NEXT.fetch_add(1, Ordering::Relaxed);
    }

    fn remove_unread(&mut self, sender: &UserId) {
        if let std::collections::hash_map::Entry::Occupied(mut count) =
            self.unread.entry(sender.clone())
        {
            *count.get_mut() -= 1;
            if *count.get() == 0 {
                count.remove();
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct MessageStore {
    meta: HashMap<MessageId, Meta>,
    chats: BTreeMap<ConversationId, ChatIndex>,
    files: BTreeSet<MessageId>,
    /// Sealed `Body` values.
    body: HashMap<MessageId, Vec<u8>>,
    hot: HashMap<ConversationId, usize>,
    seal: Arc<RamSeal>,
}

impl MessageStore {
    pub fn new(seal: Arc<RamSeal>) -> Self {
        Self {
            meta: HashMap::new(),
            chats: BTreeMap::new(),
            files: BTreeSet::new(),
            body: HashMap::new(),
            hot: HashMap::new(),
            seal,
        }
    }

    pub fn clear(&mut self) {
        self.meta.clear();
        self.chats.clear();
        self.files.clear();
        self.body.clear();
        self.hot.clear();
    }

    pub fn len(&self) -> usize {
        self.meta.len()
    }

    pub fn contains_key(&self, id: &MessageId) -> bool {
        self.meta.contains_key(id)
    }

    pub fn meta(&self, id: &MessageId) -> Option<&Meta> {
        self.meta.get(id)
    }

    pub fn set_delivery(&mut self, id: &MessageId, state: DeliveryState, read_at: Option<i64>) {
        if let Some(meta) = self.meta.get_mut(id) {
            let changes =
                meta.delivery_state != state || read_at.is_some_and(|at| meta.read_at != Some(at));
            if changes {
                if let Some(chat) = self.chats.get_mut(&meta.conversation) {
                    if read_at.is_some() && meta.read_at.is_none() {
                        chat.remove_unread(&meta.sender_id);
                    }
                    chat.changed();
                }
                meta.delivery_state = state;
                meta.read_at = read_at.or(meta.read_at);
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&MessageId, &Meta)> {
        self.meta.iter()
    }

    /// The whole message, if its text is in memory.
    pub fn hot_row(&self, id: &MessageId) -> Option<StoredMessage> {
        let m = self.meta.get(id)?;
        let opened = self.seal.open(id.as_str(), self.body.get(id)?)?;
        let b: Body = serde_json::from_slice(&opened).ok()?;
        Some(StoredMessage {
            conversation: m.conversation.clone(),
            message: ChatMessage {
                message_id: id.clone(),
                client_message_id: b.client_message_id.clone(),
                sender_id: m.sender_id.clone(),
                text: b.text.clone(),
                client_created_at: m.client_created_at,
                kind: m.kind,
                transport: b.transport,
                delivery_state: m.delivery_state,
                reply_to: b.reply_to.clone(),
                read_at: m.read_at,
            },
        })
    }

    /// Adds a message (or replaces what is held for its id), hot. A chat that grew past `TRIM_AT` hot messages cools its
    /// oldest, except those `pinned` says are still needed in full.
    pub fn insert(&mut self, row: StoredMessage, pinned: &dyn Fn(&MessageId) -> bool) {
        let conv = row.conversation.clone();
        self.put(row);
        if self.hot.get(&conv).is_some_and(|n| *n > TRIM_AT) {
            self.trim(&conv, pinned);
        }
    }

    /// Start with the metadata index; pending messages are warmed separately.
    pub fn load_metadata(&mut self, rows: Vec<StoredMessageMeta>) {
        for row in rows {
            self.index(
                row.id,
                Meta {
                    conversation: row.conversation,
                    sender_id: row.sender,
                    client_created_at: row.at,
                    kind: row.kind,
                    delivery_state: row.delivery,
                    read_at: row.read_at,
                },
            );
        }
    }

    /// A message deleted for everyone: it keeps no text, no file mark and no quote in memory.
    pub fn forget_text(&mut self, id: &MessageId) {
        if let Some(m) = self.meta.get_mut(id) {
            m.kind = MessageKind::Text;
            if let Some(chat) = self.chats.get_mut(&m.conversation) {
                chat.changed();
            }
            self.files.remove(id);
            let conv = m.conversation.clone();
            if self.body.remove(id).is_some() {
                self.cool_count(&conv);
            }
        }
    }

    /// Gives a message already indexed its text again (read back from storage).
    pub fn warm(&mut self, row: StoredMessage) {
        if self.meta.contains_key(&row.message.message_id) {
            self.put(row);
        }
    }

    fn put(&mut self, row: StoredMessage) {
        let id = row.message.message_id.clone();
        let m = row.message;
        // Whatever was held for this id is replaced: take it out of the count of its chat first.
        let held_in = self
            .body
            .remove(&id)
            .is_some()
            .then(|| self.meta.get(&id).map(|o| o.conversation.clone()))
            .flatten();
        if let Some(c) = held_in {
            self.cool_count(&c);
        }
        self.index(
            id.clone(),
            Meta {
                conversation: row.conversation.clone(),
                sender_id: m.sender_id,
                client_created_at: m.client_created_at,
                kind: m.kind,
                delivery_state: m.delivery_state,
                read_at: m.read_at,
            },
        );
        let body = Body {
            client_message_id: m.client_message_id,
            text: m.text,
            transport: m.transport,
            reply_to: m.reply_to,
        };
        // Sealed, or not kept at all (then it is read back from storage when needed).
        let sealed = serde_json::to_vec(&body).ok().and_then(|json| {
            self.seal
                .seal(id.as_str(), &zeroize::Zeroizing::new(json))
                .ok()
        });
        if let Some(sealed) = sealed {
            self.body.insert(id, sealed);
            *self.hot.entry(row.conversation).or_default() += 1;
        }
    }

    fn cool_count(&mut self, conv: &ConversationId) {
        if let Some(n) = self.hot.get_mut(conv) {
            *n = n.saturating_sub(1);
        }
    }

    fn trim(&mut self, conv: &ConversationId, pinned: &dyn Fn(&MessageId) -> bool) {
        let mut ids: Vec<&MessageId> = self
            .body
            .keys()
            .filter(|id| self.meta.get(*id).is_some_and(|m| &m.conversation == conv))
            .collect();
        ids.sort_unstable_by(|a, b| {
            self.meta
                .get(*a)
                .map(|m| m.client_created_at)
                .cmp(&self.meta.get(*b).map(|m| m.client_created_at))
                .then_with(|| cmp_utf16(a.as_str(), b.as_str()))
        });
        let excess = ids.len().saturating_sub(HOT_PER_CHAT);
        let cool: Vec<MessageId> = ids
            .into_iter()
            .take(excess)
            .filter(|id| !pinned(id))
            .cloned()
            .collect();
        for id in cool {
            self.body.remove(&id);
            self.cool_count(conv);
        }
    }

    pub fn remove(&mut self, id: &MessageId) {
        if let Some(m) = self.meta.remove(id) {
            self.unindex(id, &m);
            if self.body.remove(id).is_some() {
                self.cool_count(&m.conversation);
            }
        }
    }

    /// Keeps the messages `keep` says to keep.
    pub fn retain(&mut self, keep: impl Fn(&Meta) -> bool) {
        let gone: Vec<MessageId> = self
            .meta
            .iter()
            .filter(|(_, m)| !keep(m))
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.remove(&id);
        }
    }

    fn index(&mut self, id: MessageId, meta: Meta) {
        if let Some(old) = self.meta.remove(&id) {
            self.unindex(&id, &old);
        }
        let chat = self.chats.entry(meta.conversation.clone()).or_default();
        chat.changed();
        chat.ordered
            .insert(OrderKey(meta.client_created_at, id.clone()));
        if meta.read_at.is_none() {
            *chat.unread.entry(meta.sender_id.clone()).or_default() += 1;
        }
        if meta.kind == MessageKind::File {
            self.files.insert(id.clone());
        }
        self.meta.insert(id, meta);
    }

    fn unindex(&mut self, id: &MessageId, meta: &Meta) {
        if let std::collections::btree_map::Entry::Occupied(mut entry) =
            self.chats.entry(meta.conversation.clone())
        {
            let chat = entry.get_mut();
            chat.changed();
            chat.ordered
                .remove(&OrderKey(meta.client_created_at, id.clone()));
            if meta.read_at.is_none() {
                chat.remove_unread(&meta.sender_id);
            }
            if chat.ordered.is_empty() {
                entry.remove();
            }
        }
        self.files.remove(id);
    }

    /// Every message of one chat moves to another (an old group's history into the group made again).
    pub fn move_conversation(&mut self, from: &ConversationId, to: &ConversationId) {
        if from == to {
            return;
        }
        if let Some(chat) = self.chats.remove(from) {
            let dest = self.chats.entry(to.clone()).or_default();
            dest.changed();
            for key in &chat.ordered {
                if let Some(meta) = self.meta.get_mut(&key.1) {
                    meta.conversation = to.clone();
                }
            }
            dest.ordered.extend(chat.ordered);
            for (sender, count) in chat.unread {
                *dest.unread.entry(sender).or_default() += count;
            }
        }
        if let Some(n) = self.hot.remove(from) {
            *self.hot.entry(to.clone()).or_default() += n;
        }
    }

    /// The oldest messages of a chat beyond its newest `keep`, oldest first, at most `limit` of them.
    pub fn oldest_beyond(
        &self,
        conversation: &ConversationId,
        keep: usize,
        limit: usize,
    ) -> Vec<MessageId> {
        self.chats.get(conversation).map_or_else(Vec::new, |chat| {
            let excess = chat.ordered.len().saturating_sub(keep).min(limit);
            chat.ordered
                .iter()
                .take(excess)
                .map(|k| k.1.clone())
                .collect()
        })
    }

    /// The most recent IDs before an optional anchor, in display order.
    pub fn page(
        &self,
        conversation: &ConversationId,
        before: Option<&MessageId>,
        limit: usize,
    ) -> Result<(Vec<MessageId>, bool), super::ErrorCode> {
        let anchor = before
            .map(|id| {
                self.meta
                    .get(id)
                    .filter(|m| &m.conversation == conversation)
                    .map(|m| OrderKey(m.client_created_at, id.clone()))
                    .ok_or(super::ErrorCode::UnknownMessage)
            })
            .transpose()?;
        let Some(chat) = self.chats.get(conversation) else {
            return Ok((Vec::new(), false));
        };
        use std::ops::Bound::{Excluded, Unbounded};
        let mut range = chat
            .ordered
            .range((Unbounded, anchor.map_or(Unbounded, Excluded)))
            .rev();
        let mut ids: Vec<_> = range.by_ref().take(limit).map(|k| k.1.clone()).collect();
        ids.reverse();
        Ok((ids, range.next().is_some()))
    }

    pub fn chat_versions(&self) -> impl Iterator<Item = (&ConversationId, u64)> {
        self.chats.iter().map(|(chat, index)| (chat, index.version))
    }

    /// Each chat's older-message count and any requested IDs, oldest first.
    pub fn chat_windows<'a>(
        &'a self,
        window: Option<usize>,
        expanded: &'a BTreeMap<String, usize>,
        include: impl Fn(&ConversationId) -> bool + 'a,
    ) -> impl Iterator<Item = (&'a ConversationId, usize, Option<Vec<MessageId>>)> + 'a {
        self.chats.iter().map(move |(chat, index)| {
            let requested = window.map_or(index.ordered.len(), |n| {
                n.saturating_add(extra_window(expanded, chat))
            });
            let ids = include(chat).then(|| {
                let mut ids: Vec<_> = index
                    .ordered
                    .iter()
                    .rev()
                    .take(requested)
                    .map(|k| k.1.clone())
                    .collect();
                ids.reverse();
                ids
            });
            (chat, index.ordered.len().saturating_sub(requested), ids)
        })
    }

    pub fn chat_previews<'a>(
        &'a self,
        own: Option<&'a UserId>,
    ) -> impl Iterator<Item = (&'a ConversationId, &'a MessageId, usize)> + 'a {
        self.chats.iter().filter_map(move |(conversation, chat)| {
            let unread = chat
                .unread
                .iter()
                .filter(|(sender, _)| Some(*sender) != own)
                .map(|(_, count)| count)
                .sum();
            Some((conversation, &chat.ordered.last()?.1, unread))
        })
    }

    pub fn unread_ids(
        &self,
        conversation: &ConversationId,
        includes: impl Fn(&UserId) -> bool,
    ) -> Vec<MessageId> {
        let Some(chat) = self.chats.get(conversation) else {
            return Vec::new();
        };
        let count = chat
            .unread
            .iter()
            .filter(|(sender, _)| includes(sender))
            .map(|(_, count)| count)
            .sum();
        chat.ordered
            .iter()
            .rev()
            .filter(|key| {
                self.meta
                    .get(&key.1)
                    .is_some_and(|m| m.read_at.is_none() && includes(&m.sender_id))
            })
            .take(count)
            .map(|key| key.1.clone())
            .collect()
    }

    pub fn file_ids(&self) -> impl Iterator<Item = &MessageId> {
        self.files.iter()
    }
}

pub(super) fn extra_window(
    expanded: &BTreeMap<String, usize>,
    conversation: &ConversationId,
) -> usize {
    if expanded.is_empty() {
        return 0;
    }
    expanded
        .get(&conversation.storage_key())
        .copied()
        .unwrap_or(0)
}

impl super::Core {
    /// Stores a message in the engine's index (the caller has already written it to storage). Messages still owed to
    /// someone keep their text in memory even when they are old.
    pub(super) fn remember(&mut self, row: StoredMessage) {
        let outbox = &self.outbox;
        self.messages
            .insert(row, &|id| outbox.iter().any(|o| &o.message_id == id));
    }

    /// The whole message: from memory if its text is there, else read back from storage.
    pub(super) fn message(&self, id: &MessageId) -> Option<StoredMessage> {
        if let Some(row) = self.messages.hot_row(id) {
            return Some(row);
        }
        if !self.messages.contains_key(id) {
            return None;
        }
        self.ports
            .storage
            .messages_by_id(&BTreeSet::from([id.clone()]))
            .ok()?
            .pop()
    }

    /// The whole messages for these ids, in the order given (one storage read covers every cold one).
    pub(super) fn rows_for(&self, ids: &[MessageId]) -> Vec<StoredMessage> {
        let mut found: HashMap<MessageId, StoredMessage> = HashMap::new();
        let mut missing = BTreeSet::new();
        for id in ids {
            match self.messages.hot_row(id) {
                Some(row) => {
                    found.insert(id.clone(), row);
                }
                None if self.messages.contains_key(id) => {
                    missing.insert(id.clone());
                }
                None => {}
            }
        }
        if !missing.is_empty() {
            let storage = &self.ports.storage;
            let stored = if ids.len() == self.messages.len() {
                // A full snapshot or backup is cheaper as a single scan.
                storage.messages()
            } else {
                storage.messages_by_id(&missing)
            };
            for row in stored.unwrap_or_default() {
                if missing.contains(&row.message.message_id) {
                    found.insert(row.message.message_id.clone(), row);
                }
            }
        }
        ids.iter().filter_map(|id| found.remove(id)).collect()
    }

    /// Every message, whole, in message order (a full snapshot, a backup).
    pub(super) fn all_rows(&self) -> Result<Vec<StoredMessage>, super::ErrorCode> {
        let mut ids: Vec<(&MessageId, &Meta)> = self.messages.iter().collect();
        ids.sort_by(|a, b| compare(*a, *b));
        let ids: Vec<MessageId> = ids.into_iter().map(|(id, _)| id.clone()).collect();
        let rows = self.rows_for(&ids);
        // Ordinary snapshots are best effort; a backup or initial sync must
        // never silently mark an incomplete history as exported.
        if rows.len() != ids.len() {
            return Err(super::ErrorCode::Storage);
        }
        Ok(rows)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use privcord_crypto::rng::SeededEntropy;

    fn row(i: usize, conv: &ConversationId, text: &str) -> StoredMessage {
        let id = MessageId::new(format!("m{i:05}")).unwrap();
        StoredMessage {
            conversation: conv.clone(),
            message: ChatMessage {
                message_id: id.clone(),
                client_message_id: id,
                sender_id: UserId::new("a".repeat(64)).unwrap(),
                text: text.to_owned(),
                client_created_at: i as i64,
                kind: MessageKind::Text,
                transport: TransportKind::P2p,
                delivery_state: DeliveryState::Delivered,
                reply_to: None,
                read_at: None,
            },
        }
    }

    fn store() -> MessageStore {
        let mut e = SeededEntropy::new("store");
        MessageStore::new(Arc::new(RamSeal::new(&mut e).unwrap()))
    }

    #[test]
    fn text_in_memory_is_sealed_and_the_oldest_cool_down() {
        let conv = ConversationId::Direct(UserId::new("b".repeat(64)).unwrap());
        let mut s = store();
        let secret = "a very private sentence";
        for i in 0..(TRIM_AT + 50) {
            s.insert(row(i, &conv, secret), &|_| false);
        }
        // No sealed body holds the text in the clear.
        let needle = secret.as_bytes();
        assert!(s
            .body
            .values()
            .all(|b| !b.windows(needle.len()).any(|w| w == needle)));
        assert_eq!(s.len(), TRIM_AT + 50, "every message stays indexed");
        // The newest keep their text (opened on use); the oldest were cooled to the index only.
        let newest = MessageId::new(format!("m{:05}", TRIM_AT + 49)).unwrap();
        assert_eq!(s.hot_row(&newest).unwrap().message.text, secret);
        let oldest = MessageId::new("m00000").unwrap();
        assert!(s.contains_key(&oldest) && s.hot_row(&oldest).is_none());
        assert!(s.body.len() <= TRIM_AT, "{} bodies in memory", s.body.len());
        // A pinned message (still owed to someone) is never cooled.
        let mut p = store();
        for i in 0..(TRIM_AT + 50) {
            p.insert(row(i, &conv, "x"), &|id| id.as_str() == "m00000");
        }
        assert!(p.hot_row(&oldest).is_some());
        // Deleted for everyone: nothing of the text stays.
        s.forget_text(&newest);
        assert!(s.hot_row(&newest).is_none() && s.contains_key(&newest));
    }

    #[test]
    fn a_sealed_body_cannot_be_moved_to_another_message() {
        let conv = ConversationId::Direct(UserId::new("b".repeat(64)).unwrap());
        let mut s = store();
        s.insert(row(1, &conv, "one"), &|_| false);
        s.insert(row(2, &conv, "two"), &|_| false);
        let (one, two) = (
            MessageId::new("m00001").unwrap(),
            MessageId::new("m00002").unwrap(),
        );
        let stolen = s.body.get(&one).unwrap().clone();
        s.body.insert(two.clone(), stolen);
        assert!(
            s.hot_row(&two).is_none(),
            "the label (message id) is part of what is sealed"
        );
    }

    #[test]
    fn chat_index_tracks_replacements_reads_moves_and_deletion() {
        let one = ConversationId::Direct(UserId::new("b".repeat(64)).unwrap());
        let two = ConversationId::Direct(UserId::new("c".repeat(64)).unwrap());
        let mut s = store();
        let mut file = row(3, &one, "a photo");
        file.message.kind = MessageKind::File;
        let id = file.message.message_id.clone();
        s.load_metadata(
            [row(1, &one, "one"), row(2, &two, "two"), file.clone()]
                .iter()
                .map(StoredMessageMeta::from)
                .collect(),
        );
        assert_eq!(
            s.chat_previews(None)
                .map(|(_, _, count)| count)
                .collect::<Vec<_>>(),
            [2, 1]
        );
        assert_eq!(
            s.chat_previews(Some(&file.message.sender_id))
                .map(|(_, _, count)| count)
                .collect::<Vec<_>>(),
            [0, 0]
        );

        s.set_delivery(&id, DeliveryState::Read, Some(10));
        s.set_delivery(&id, DeliveryState::Read, Some(11));
        assert_eq!(s.chat_previews(None).next().unwrap().2, 1);
        assert_eq!(s.unread_ids(&one, |_| true)[0].as_str(), "m00001");
        assert!(s.unread_ids(&one, |_| false).is_empty());
        s.move_conversation(&one, &two);
        let (ids, more) = s.page(&two, Some(&id), 1).unwrap();
        assert_eq!(ids[0].as_str(), "m00002");
        assert!(more);
        assert!(s.page(&one, Some(&id), 1).is_err());
        assert_eq!(s.chat_previews(None).next().unwrap().2, 2);

        assert_eq!(s.file_ids().collect::<Vec<_>>(), [&id]);
        s.forget_text(&id);
        assert!(s.file_ids().next().is_none());
        file.conversation = one.clone();
        file.message.client_created_at = 0;
        s.insert(file, &|_| false);
        assert_eq!(
            s.page(&one, None, 1).unwrap().0.as_slice(),
            std::slice::from_ref(&id)
        );
        assert_eq!(s.page(&two, None, 10).unwrap().0.len(), 2);
        assert_eq!(s.chat_previews(None).next().unwrap().2, 1);
        s.remove(&id);
        assert!(s.file_ids().next().is_none());
        assert_eq!(s.chat_previews(None).count(), 1);
    }
}
