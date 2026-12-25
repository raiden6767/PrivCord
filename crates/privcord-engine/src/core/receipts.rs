//! Which of a friend's devices has a message, and which has read it. A message to a person with several devices goes
//! to each device; the message's own delivery state counts the first answer, so the per-device answers are kept here
//! (ids, states and times only, never text) for the newest messages.

use super::{Core, ErrorCode, StorageOp};
use privcord_domain::{ConversationId, MessageId, UserId};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const KV_RECEIPTS: &str = "receipts.v1";
/// Messages whose receipts are kept; the oldest go first.
const MAX_MESSAGES: usize = 2000;
/// The device id recorded for an answer from a friend's bare account address (they have no device list yet).
const ACCOUNT_DEVICE: &str = "account";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Answered {
    state: String,
    at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    member: Option<String>,
}

/// Oldest message first.
type Stored = Vec<(String, BTreeMap<String, Answered>)>;

/// One device's answer for a message of ours.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Receipt {
    pub device_id: String,
    pub device_name: Option<String>,
    /// `"delivered"`, `"read"`, or `"waiting"` (a device we sent to that has not answered yet).
    pub state: String,
    /// When it answered (milliseconds); 0 while waiting.
    pub at: i64,
}

impl Core {
    fn load_receipts(&self) -> Result<Stored, ErrorCode> {
        match self.ports.storage.kv(KV_RECEIPTS)? {
            None => Ok(Vec::new()),
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage),
        }
    }

    /// A later read receipt is authorized after that member's delivery
    /// receipt removed the outbox entry. Don't assume new group members
    /// received old messages.
    pub(super) fn has_group_receipt_from(&self, id: &MessageId, person: &UserId) -> bool {
        self.load_receipts()
            .ok()
            .and_then(|all| all.into_iter().find(|(m, _)| m == id.as_str()))
            .is_some_and(|(_, devices)| {
                devices.iter().any(|(key, answer)| {
                    answer.member.as_deref() == Some(person.as_str())
                        || (answer.member.is_none()
                            && (key == person.as_str()
                                || self
                                    .contact_device_list(person)
                                    .is_some_and(|list| list.get(key).is_some())))
                })
            })
    }

    /// The receipt, delivery transition and outbox removal belong to one
    /// transaction. If storage fails, the recipient is still owed the message.
    pub(super) fn receipt_update_op(
        &self,
        id: &MessageId,
        peer: &UserId,
        read: bool,
    ) -> Result<Option<StorageOp>, ErrorCode> {
        let in_group = matches!(
            self.messages.meta(id).map(|m| &m.conversation),
            Some(ConversationId::Group(_))
        );
        let person = Self::person_of(peer);
        let device = if in_group {
            peer.to_string()
        } else {
            Self::device_of(peer).unwrap_or(ACCOUNT_DEVICE).to_owned()
        };
        let state = if read { "read" } else { "delivered" };
        let mut all = self.load_receipts()?;
        let pos = match all.iter().position(|(m, _)| m == id.as_str()) {
            Some(p) => p,
            None => {
                all.push((id.to_string(), BTreeMap::new()));
                all.len() - 1
            }
        };
        if let Some((_, devices)) = all.get_mut(pos) {
            // Migrate a legacy group device key when the same authenticated device answers.
            if in_group {
                if let Some(old_key) = Self::device_of(peer).filter(|d| *d != device.as_str()) {
                    if let Some(old) = devices.remove(old_key) {
                        devices.entry(device.clone()).or_insert(old);
                    }
                }
            }
            if let Some(old) = devices.get(&device) {
                if old.state == state || (old.state == "read" && !read) {
                    // The first timestamp is the useful one. A migrated group receipt
                    // still needs writing so later lookups use its new key.
                    if !in_group || old.member.as_deref() == Some(person.as_str()) {
                        return Ok(None);
                    }
                    let mut old = old.clone();
                    old.member = Some(person.to_string());
                    devices.insert(device, old);
                } else {
                    devices.insert(
                        device,
                        Answered {
                            state: state.into(),
                            at: self.now(),
                            member: in_group.then(|| person.to_string()),
                        },
                    );
                }
            } else {
                devices.insert(
                    device,
                    Answered {
                        state: state.into(),
                        at: self.now(),
                        member: in_group.then(|| person.to_string()),
                    },
                );
            }
        }
        let drop = all.len().saturating_sub(MAX_MESSAGES);
        all.drain(..drop);
        let value = serde_json::to_vec(&all).map_err(|_| ErrorCode::Storage)?;
        Ok(Some(StorageOp::SetKv {
            key: KV_RECEIPTS.into(),
            value,
        }))
    }

    /// Forgets the receipts of messages that are gone (a chat erased here): who got them and when is part of the chat.
    pub(super) fn forget_receipts(&mut self, ids: &[MessageId]) {
        let Ok(mut all) = self.load_receipts() else {
            return;
        };
        let before = all.len();
        all.retain(|(m, _)| !ids.iter().any(|id| id.as_str() == m));
        if all.len() != before {
            if let Ok(value) = serde_json::to_vec(&all) {
                let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                    key: KV_RECEIPTS.into(),
                    value,
                }]);
            }
        }
    }

    /// Per-device receipts for one of our messages: the devices that answered, and (for a message to one friend
    /// whose device list we know) the devices that have not yet, as `"waiting"`. Groups list only who answered.
    pub fn message_receipts(&self, id: &MessageId) -> Vec<Receipt> {
        let answered = self
            .load_receipts()
            .unwrap_or_default()
            .into_iter()
            .find(|(m, _)| m == id.as_str())
            .map(|(_, d)| d)
            .unwrap_or_default();
        let list = match self.messages.meta(id).map(|m| &m.conversation) {
            Some(ConversationId::Direct(uid)) => self.contact_device_list(uid),
            _ => None,
        };
        let name_of = |dev: &str| {
            list.as_ref()
                .and_then(|l| l.get(dev))
                .map(|e| e.name.clone())
        };
        let mut out: Vec<Receipt> = answered
            .into_iter()
            .map(|(device_id, a)| Receipt {
                device_name: name_of(&device_id),
                device_id,
                state: a.state,
                at: a.at,
            })
            .collect();
        if let Some(l) = &list {
            for d in l.active() {
                if !out.iter().any(|r| r.device_id == d.id) {
                    out.push(Receipt {
                        device_id: d.id.clone(),
                        device_name: Some(d.name.clone()),
                        state: "waiting".into(),
                        at: 0,
                    });
                }
            }
        }
        out.sort_by(|a, b| (a.at == 0, a.at, &a.device_id).cmp(&(b.at == 0, b.at, &b.device_id)));
        out
    }
}
