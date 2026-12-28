//! Delete for everyone, reactions, search and muting (`engine.ts` "delete, reactions, search").
//!
//! None of this can be enforced against a modified app: a receiver who wants to keep a message can. The apps say so.

use super::{Core, StorageOp};
use crate::{
    api::{ConversationSummary, DeliveryDetail, EngineEvent, LastMessage},
    error::ErrorCode,
};
use privcord_domain::signaling::PutKind;
use privcord_domain::{
    message::{DeliveryState, MessageKind},
    social::{delete_frame, parse_delete_frame, parse_react_frame, react_frame, REACTION_EMOJI},
    ConversationId, MessageId, UserId,
};
use privcord_ports::StoredMessage;
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(super) const KV_MUTED: &str = "muted.v1";
/// Our reactions taken back (`[message id, emoji]`, newest last): said again when a link comes up, like the reactions we
/// made, so a friend who was away when we took one back does not keep showing it.
const KV_WITHDRAWN: &str = "reactions.withdrawn.v1";
const MAX_WITHDRAWN: usize = 500;
/// How long a delete or a reaction for a friend we have no link to waits on the relays (as long as a message does).
const SOCIAL_RELAY_TTL_SEC: u32 = 7 * 24 * 3600;

/// One search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub message_id: MessageId,
    pub conversation: ConversationId,
    pub sender: UserId,
    pub text: String,
    pub at: i64,
}

impl Core {
    /// Everyone in a conversation except us (the people a delete or a reaction must reach).
    pub(super) fn conversation_others(&self, conversation: &ConversationId) -> Vec<UserId> {
        match conversation {
            ConversationId::Direct(p) => vec![p.clone()],
            ConversationId::Group(g) => self
                .groups
                .as_ref()
                .map(|c| {
                    c.recipients(g.as_str())
                        .iter()
                        .filter_map(|u| UserId::new(u.as_str()).ok())
                        .collect()
                })
                .unwrap_or_default(),
            ConversationId::Channel(_) => Vec::new(),
        }
    }

    fn apply_tombstone(&mut self, id: &MessageId) -> Result<(), ErrorCode> {
        self.ports
            .storage
            .apply(&[StorageOp::Tombstone(id.clone())])?;
        // Nothing of the text or the quote stays in memory.
        self.messages.forget_text(id);
        self.reactions.remove(id);
        self.outbox.retain(|o| &o.message_id != id);
        self.deleted.insert(id.clone());
        self.forget_media(std::slice::from_ref(id));
        self.hub.publish(EngineEvent::MessageChanged {
            message_id: id.clone(),
        });
        Ok(())
    }

    /// "Delete for me" removes the message here only. "Delete for everyone" (your own messages) also asks the others to
    /// remove it, and leaves a tombstone so a late copy cannot bring it back.
    pub fn delete_message(&mut self, id: &MessageId, everyone: bool) -> Result<(), ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        let (conversation, sender) = {
            let m = self.messages.meta(id).ok_or(ErrorCode::UnknownMessage)?;
            (m.conversation.clone(), m.sender_id.clone())
        };
        if !everyone || sender != own {
            return self.delete_here(std::slice::from_ref(id));
        }
        if self.deleted.contains(id) {
            return Ok(());
        }
        self.apply_tombstone(id)?;
        for peer in self.conversation_others(&conversation) {
            self.send_social(&peer, &delete_frame(id));
        }
        Ok(())
    }

    /// Persist the start of group delivery before any route can hand off the text.
    pub(super) fn begin_group_dispatch(&mut self, id: &MessageId) -> Result<(), ErrorCode> {
        let waiting = |entry: &privcord_ports::OutboxEntry| {
            &entry.message_id == id && entry.can_cancel_group_send
        };
        let ops: Vec<_> = self
            .outbox
            .iter()
            .filter(|entry| waiting(entry))
            .map(|entry| {
                StorageOp::PutOutbox(privcord_ports::OutboxEntry {
                    can_cancel_group_send: false,
                    ..entry.clone()
                })
            })
            .collect();
        if !ops.is_empty() {
            self.ports.storage.apply(&ops)?;
            for entry in self.outbox.iter_mut().filter(|entry| waiting(entry)) {
                entry.can_cancel_group_send = false;
            }
        }
        Ok(())
    }

    /// Stop a queued text and remove it from this account's history.
    pub fn cancel_queued_send(&mut self, id: &MessageId) -> Result<bool, ErrorCode> {
        self.require_live()?;
        let own = self.uid.as_ref().ok_or(ErrorCode::NoIdentity)?;
        let Some(row) = self.messages.meta(id) else {
            return Ok(false);
        };
        if &row.sender_id != own
            || row.kind != MessageKind::Text
            || row.delivery_state != DeliveryState::Queued
        {
            return Ok(false);
        }
        let mut pending = self.outbox.iter().filter(|entry| &entry.message_id == id);
        let cancellable = match &row.conversation {
            ConversationId::Direct(_) => pending.any(|entry| entry.attempts == 0),
            ConversationId::Group(_) => {
                let eligible = |entry: &privcord_ports::OutboxEntry| {
                    entry.can_cancel_group_send && entry.attempts == 0
                };
                pending.next().is_some_and(eligible) && pending.all(eligible)
            }
            ConversationId::Channel(_) => false,
        };
        if !cancellable {
            return Ok(false);
        }
        self.delete_here(std::slice::from_ref(id))?;
        self.sealed.reset_message_retry(id);
        Ok(true)
    }

    /// Remove messages from this install (and, through sync, from the account's other devices), as "delete for me" does.
    pub(super) fn delete_here(&mut self, ids: &[MessageId]) -> Result<(), ErrorCode> {
        let ops: Vec<StorageOp> = ids.iter().cloned().map(StorageOp::DeleteMessage).collect();
        self.ports.storage.apply(&ops)?;
        // Into the sync log now, not on the next tick: until then a resend of the message would bring it back.
        self.record();
        for id in ids {
            self.messages.remove(id);
            self.reactions.remove(id);
            self.deleted.remove(id);
            self.outbox.retain(|o| &o.message_id != id);
        }
        self.forget_media(ids);
        for id in ids {
            self.hub.publish(EngineEvent::MessageRemoved {
                message_id: id.clone(),
            });
        }
        Ok(())
    }

    /// Give a friend a name of your own (shown instead of the one on their card). An empty name clears it.
    pub fn rename_contact(&mut self, uid: &UserId, name: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let name =
            privcord_domain::text::take_code_points(privcord_domain::text::js_trim(name), 64);
        let c = self
            .contacts
            .get_mut(uid)
            .ok_or(ErrorCode::UnknownContact)?;
        let mut stored = c.stored.clone();
        stored.name = if name.is_empty() { None } else { Some(name) };
        self.ports
            .storage
            .apply(&[StorageOp::PutContact(stored.clone())])?;
        c.stored = stored;
        self.hub.publish(crate::EngineEvent::SettingsChanged);
        Ok(())
    }

    /// Mark a conversation read, sending read receipts for direct chats.
    pub fn mark_conversation_read(
        &mut self,
        conversation: &ConversationId,
    ) -> Result<(), ErrorCode> {
        if let ConversationId::Direct(peer) = conversation {
            return self.mark_read(peer);
        }
        self.require_live()?;
        let me = self.uid.clone();
        let ids = self
            .messages
            .unread_ids(conversation, |sender| Some(sender) != me.as_ref());
        let now = self.now();
        for id in ids {
            let state = self
                .messages
                .meta(&id)
                .map_or(DeliveryState::Read, |m| m.delivery_state);
            self.ports.storage.apply(&[StorageOp::SetDelivery {
                id: id.clone(),
                state,
                read_at: Some(now),
            }])?;
            self.messages.set_delivery(&id, state, Some(now));
        }
        self.hub.publish(crate::EngineEvent::SettingsChanged);
        Ok(())
    }

    /// Toggle my reaction on a message (the same emoji again removes it). One emoji per person per message.
    pub fn react(&mut self, id: &MessageId, emoji: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let own = self.uid.clone().ok_or(ErrorCode::NoIdentity)?;
        if !REACTION_EMOJI.contains(&emoji) {
            return Err(ErrorCode::BadReaction);
        }
        let conversation = {
            let m = self.messages.meta(id).ok_or(ErrorCode::UnknownMessage)?;
            if self.deleted.contains(id) || matches!(m.conversation, ConversationId::Channel(_)) {
                return Err(ErrorCode::UnknownMessage);
            }
            m.conversation.clone()
        };
        let on = self
            .reactions
            .get(id)
            .and_then(|r| r.get(&own))
            .map(String::as_str)
            != Some(emoji);
        // Read and persist the offline replay ledger before changing the local reaction. If
        // the ledger is unavailable, do not claim success while an offline device can retain
        // a reaction that this device has removed.
        let mut withdrawn = self.withdrawn_reactions()?;
        let before = withdrawn.len();
        withdrawn.retain(|(m, _)| m != id.as_str());
        if !on {
            withdrawn.push((id.to_string(), emoji.to_owned()));
            let drop = withdrawn.len().saturating_sub(MAX_WITHDRAWN);
            withdrawn.drain(..drop);
        }
        if !on || withdrawn.len() != before {
            let value = serde_json::to_vec(&withdrawn).map_err(|_| ErrorCode::Storage)?;
            self.ports.storage.apply(&[StorageOp::SetKv {
                key: KV_WITHDRAWN.into(),
                value,
            }])?;
        }
        self.set_reaction(id, &own, on.then_some(emoji))?;
        for peer in self.conversation_others(&conversation) {
            self.send_social(&peer, &react_frame(id, emoji, on));
        }
        Ok(())
    }

    /// A delete or a reaction for one person: over the link to each of their devices that is up, and through the relays
    /// to the others. Friends who only ever reach each other through the relays never link, so waiting for a link
    /// (`sync_social`) would never deliver it.
    fn send_social(&mut self, peer: &UserId, frame: &Value) {
        let ready = self.ready_addresses(peer);
        let all = self.addresses_of(peer);
        for addr in &all {
            if ready.contains(addr) {
                self.send_secure(addr, frame);
            } else {
                let payload = json!({ "t": "social", "f": frame });
                let _ = self.put_sealed(addr, &payload, PutKind::Msg, SOCIAL_RELAY_TTL_SEC);
            }
        }
        // A linked device not on the list we know of yet still hears it over its link, as before.
        for addr in ready.iter().filter(|a| !all.contains(a)) {
            self.send_secure(addr, frame);
        }
    }

    /// A delete or a reaction that came through the relays (`send_social`), from `from`'s device.
    pub(super) fn on_relayed_social(&mut self, from: &UserId, frame: &Value) {
        let person = Self::person_of(from);
        match frame.get("kind").and_then(Value::as_str) {
            Some("delete") => self.on_delete_frame(&person, frame),
            Some("react") => self.on_react_frame(&person, frame),
            _ => {}
        }
    }

    fn withdrawn_reactions(&self) -> Result<Vec<(String, String)>, ErrorCode> {
        self.ports
            .storage
            .kv(KV_WITHDRAWN)?
            .map(|b| serde_json::from_slice(&b).map_err(|_| ErrorCode::Storage))
            .transpose()
            .map(|v| v.unwrap_or_default())
    }

    fn set_reaction(
        &mut self,
        id: &MessageId,
        who: &UserId,
        emoji: Option<&str>,
    ) -> Result<(), ErrorCode> {
        self.ports.storage.apply(&[StorageOp::SetReaction {
            message_id: id.clone(),
            uid: who.clone(),
            emoji: emoji.map(str::to_owned),
        }])?;
        let entry = self.reactions.entry(id.clone()).or_default();
        match emoji {
            Some(e) => {
                entry.insert(who.clone(), e.to_owned());
            }
            None => {
                entry.remove(who);
            }
        }
        if entry.is_empty() {
            self.reactions.remove(id);
        }
        self.hub.publish(EngineEvent::MessageChanged {
            message_id: id.clone(),
        });
        Ok(())
    }

    pub(super) fn on_delete_frame(&mut self, from: &UserId, frame: &Value) {
        let Some(id) = parse_delete_frame(frame) else {
            return;
        };
        // Only the author can delete a message for everyone.
        let ok = self
            .messages
            .meta(&id)
            .is_some_and(|m| &m.sender_id == from && !self.deleted.contains(&id));
        if ok {
            let _ = self.apply_tombstone(&id);
        } else if self.messages.meta(&id).is_none() && super::id_is_from(&id, from) {
            // A file of theirs still arriving (or cut off earlier): the transfer ends and nothing of it is kept.
            let mut arriving = false;
            for (addr, p) in &mut self.peers {
                if &Self::person_of(addr) == from && p.files.progress(&id).is_some() {
                    p.files.abort(&id);
                    p.file_seen.remove(&id);
                    arriving = true;
                }
            }
            self.drop_partial(&id);
            let _ = self.ports.storage.part_drop(&id);
            if arriving {
                self.finish_progress(&id);
            }
        }
    }

    pub(super) fn on_react_frame(&mut self, from: &UserId, frame: &Value) {
        let Some(r) = parse_react_frame(frame) else {
            return;
        };
        let Some(m) = self.messages.meta(&r.message_id) else {
            return;
        };
        let in_conversation = match &m.conversation {
            ConversationId::Direct(p) => p == from,
            ConversationId::Group(g) => self
                .groups
                .as_ref()
                .is_some_and(|c| c.is_member(g.as_str(), from.as_str())),
            ConversationId::Channel(_) => false,
        };
        if !in_conversation || self.deleted.contains(&r.message_id) {
            return;
        }
        let current = self
            .reactions
            .get(&r.message_id)
            .and_then(|x| x.get(from))
            .cloned();
        let next = if r.on {
            Some(r.emoji)
        } else if current.as_deref() == Some(r.emoji) {
            None
        } else {
            return;
        };
        let _ = self.set_reaction(&r.message_id.clone(), from, next);
    }

    /// A link is up: say again what we did while this person was away (our deletes, our reactions). The other side
    /// ignores what it already knows.
    pub(super) fn sync_social(&mut self, peer: &UserId) {
        let Some(own) = self.uid.clone() else {
            return;
        };
        let who = Self::person_of(peer);
        let member_of: Vec<String> = self
            .groups
            .as_ref()
            .map(|c| {
                c.my_groups()
                    .iter()
                    .filter(|s| s.members.contains_key(who.as_str()))
                    .map(|s| s.group_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let Ok(withdrawn) = self.withdrawn_reactions() else {
            return;
        };
        let withdrawn: BTreeMap<String, String> = withdrawn.into_iter().collect();
        let mut frames: Vec<Value> = Vec::new();
        for (id, m) in self.messages.iter() {
            let relevant = match &m.conversation {
                ConversationId::Direct(p) => p == &who,
                ConversationId::Group(g) => member_of.iter().any(|x| x == g.as_str()),
                ConversationId::Channel(_) => false,
            };
            if !relevant {
                continue;
            }
            if self.deleted.contains(id) {
                if m.sender_id == own {
                    frames.push(delete_frame(id));
                }
            } else if let Some(mine) = self.reactions.get(id).and_then(|r| r.get(&own)) {
                frames.push(react_frame(id, mine, true));
            } else if let Some(emoji) = withdrawn.get(id.as_str()) {
                frames.push(react_frame(id, emoji, false));
            }
        }
        for f in frames {
            if !self.send_secure(peer, &f) {
                return;
            }
        }
    }

    /// Look through the messages on this device (nothing leaves it). Deleted messages and messages from muted people
    /// are skipped. Newest first.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let q = privcord_domain::text::js_trim(query).to_lowercase();
        if q.encode_utf16().count() < 2 {
            return Vec::new();
        }
        let own = self.uid.as_ref();
        // Read from storage, one row at a time into the filter: nothing but the hits is kept.
        let mut hits: Vec<SearchHit> = self
            .ports
            .storage
            .messages()
            .unwrap_or_default()
            .into_iter()
            .filter(|m| {
                !self.deleted.contains(&m.message.message_id)
                    && m.message.text.to_lowercase().contains(&q)
                    && !(Some(&m.message.sender_id) != own
                        && self.muted.contains(&m.message.sender_id))
            })
            .map(|m| SearchHit {
                message_id: m.message.message_id,
                conversation: m.conversation,
                sender: m.message.sender_id,
                text: m.message.text,
                at: m.message.client_created_at,
            })
            .collect();
        hits.sort_by(|a, b| {
            b.at.cmp(&a.at)
                .then_with(|| b.message_id.cmp(&a.message_id))
        });
        hits.truncate(limit);
        hits
    }

    /// Stop showing someone's channel messages (kept on this device only), or show them again.
    pub fn set_muted(&mut self, uid: &UserId, muted: bool) -> Result<(), ErrorCode> {
        self.require_live()?;
        let mut next = self.muted.clone();
        if muted {
            next.insert(uid.clone());
        } else {
            next.remove(uid);
        }
        let list: Vec<&str> = next.iter().map(UserId::as_str).collect();
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_MUTED.into(),
            value: serde_json::to_vec(&list).map_err(|_| ErrorCode::Storage)?,
        }])?;
        self.muted = next;
        self.hub.publish(EngineEvent::SettingsChanged);
        Ok(())
    }

    /// The chat list: newest message and unread count per requested conversation.
    pub(super) fn summaries(
        &self,
        include: impl Fn(&ConversationId) -> bool,
    ) -> Vec<ConversationSummary> {
        let own = self.uid.as_ref();
        let by_conv: Vec<_> = self
            .messages
            .chat_previews(own)
            .filter(|(conversation, _, _)| include(conversation))
            .collect();
        // The newest message of each chat is read whole (its text is in memory, sealed, or comes back from storage).
        let newest_ids: Vec<MessageId> = by_conv.iter().map(|(_, id, _)| (*id).clone()).collect();
        let mut newest: std::collections::HashMap<MessageId, StoredMessage> = self
            .rows_for(&newest_ids)
            .into_iter()
            .map(|r| (r.message.message_id.clone(), r))
            .collect();
        by_conv
            .into_iter()
            .map(|(conversation, best, unread)| ConversationSummary {
                last: newest.remove(best).map(|m| LastMessage {
                    text: if self.deleted.contains(&m.message.message_id) {
                        "Message deleted".to_owned()
                    } else if m.message.kind == MessageKind::File {
                        privcord_domain::files::file_preview_text(&m.message.text)
                    } else {
                        m.message.text.clone()
                    },
                    at: m.message.client_created_at,
                    own: Some(&m.message.sender_id) == own,
                    sender: m.message.sender_id.clone(),
                }),
                conversation: conversation.clone(),
                unread,
            })
            .collect()
    }

    pub(super) fn deliveries(&self) -> Vec<DeliveryDetail> {
        let mut pending: BTreeMap<&MessageId, usize> = BTreeMap::new();
        for o in &self.outbox {
            *pending.entry(&o.message_id).or_default() += 1;
        }
        pending
            .into_iter()
            .filter_map(|(id, pending)| {
                let m = self.messages.meta(id)?;
                let total = match &m.conversation {
                    ConversationId::Group(_) => self.conversation_others(&m.conversation).len(),
                    _ => 1,
                };
                Some(DeliveryDetail {
                    message_id: id.clone(),
                    pending,
                    total,
                })
            })
            .collect()
    }

    pub(super) fn reaction_views(&self) -> Vec<(MessageId, Vec<(UserId, String)>)> {
        let sorted: BTreeMap<&MessageId, &BTreeMap<UserId, String>> =
            self.reactions.iter().collect();
        sorted
            .into_iter()
            .map(|(id, r)| {
                (
                    id.clone(),
                    r.iter().map(|(u, e)| (u.clone(), e.clone())).collect(),
                )
            })
            .collect()
    }
}
