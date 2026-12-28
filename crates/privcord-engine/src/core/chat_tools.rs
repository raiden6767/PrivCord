use super::{Core, StorageOp};
use crate::{api::EngineEvent, error::ErrorCode};
use privcord_domain::{
    message::{DeliveryState, MessageKind},
    ConversationId, MessageId, UserId,
};
use serde_json::{json, Value};

pub(super) const DRAFT_PREFIX: &str = "pref.draft.";
pub(super) const MENTIONS_PREFIX: &str = "pref.mentions.";
const PAUSED_KEY: &str = "transfers.paused.v1";
const WIFI_KEY: &str = "transfers.wifi.v1";

impl Core {
    pub(crate) fn idle_on_battery(&self) -> bool {
        self.battery_idle && self.outbox.is_empty() && self.file_streams.is_empty()
    }

    pub(super) fn load_transfer_preferences(&mut self) -> Result<(), ErrorCode> {
        let paused = match self.ports.storage.kv(PAUSED_KEY)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage)?,
            None => Default::default(),
        };
        let wifi_only = match self.ports.storage.kv(WIFI_KEY)? {
            Some(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::Storage)?,
            None => false,
        };
        self.paused_files = paused;
        self.transfer_wifi_only = wifi_only;
        Ok(())
    }

    pub(super) fn file_blocked(&self, id: &MessageId) -> bool {
        self.paused_files.contains(id) || self.transfer_waits_for_wifi()
    }

    pub(super) fn transfer_waits_for_wifi(&self) -> bool {
        self.transfer_wifi_only && !self.transfer_wifi
    }

    fn resume_file_offers(
        &mut self,
        matches: impl Fn(&MessageId) -> bool,
    ) -> Result<(), ErrorCode> {
        let now = self.now();
        let ops: Vec<_> = self
            .outbox
            .iter()
            .filter(|row| matches(&row.message_id))
            .filter(|row| {
                self.messages
                    .meta(&row.message_id)
                    .is_some_and(|m| m.kind == MessageKind::File)
            })
            .map(|row| {
                StorageOp::PutOutbox(privcord_ports::OutboxEntry {
                    next_try_ms: now,
                    ..row.clone()
                })
            })
            .collect();
        self.ports.storage.apply(&ops)?;
        for op in ops {
            if let StorageOp::PutOutbox(next) = op {
                if let Some(row) = self.outbox.iter_mut().find(|row| {
                    row.message_id == next.message_id && row.recipient == next.recipient
                }) {
                    row.next_try_ms = now;
                }
            }
        }
        self.file_streams
            .retain(|(_, message), _| !matches(message));
        self.file_waits.retain(|(_, message), _| !matches(message));
        Ok(())
    }

    fn save_paused_files(
        &mut self,
        paused: std::collections::BTreeSet<MessageId>,
    ) -> Result<(), ErrorCode> {
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: PAUSED_KEY.into(),
            value: serde_json::to_vec(&paused).map_err(|_| ErrorCode::Storage)?,
        }])?;
        self.paused_files = paused;
        self.hub.publish(EngineEvent::SettingsChanged);
        Ok(())
    }

    fn stop_file_send(&mut self, id: &MessageId) -> Result<bool, ErrorCode> {
        let own = self.uid.as_ref().ok_or(ErrorCode::NoIdentity)?;
        let eligible = self.messages.meta(id).is_some_and(|row| {
            &row.sender_id == own
                && row.kind == MessageKind::File
                && matches!(
                    row.delivery_state,
                    DeliveryState::Queued | DeliveryState::Sent
                )
                && matches!(
                    row.conversation,
                    ConversationId::Direct(_) | ConversationId::Group(_)
                )
        });
        if !eligible {
            return Ok(false);
        }
        let mut ops: Vec<_> = self
            .outbox
            .iter()
            .filter(|entry| &entry.message_id == id)
            .map(|entry| StorageOp::RemoveOutbox {
                message_id: id.clone(),
                recipient: entry.recipient.clone(),
            })
            .collect();
        if ops.is_empty() {
            return Ok(false);
        }
        ops.push(StorageOp::SetDelivery {
            id: id.clone(),
            state: DeliveryState::Cancelled,
            read_at: None,
        });
        if self.paused_files.contains(id) {
            let mut paused = self.paused_files.clone();
            paused.remove(id);
            ops.push(StorageOp::SetKv {
                key: PAUSED_KEY.into(),
                value: serde_json::to_vec(&paused).map_err(|_| ErrorCode::Storage)?,
            });
        }
        self.ports.storage.apply(&ops)?;
        self.paused_files.remove(id);
        self.outbox.retain(|entry| &entry.message_id != id);
        self.file_waits.retain(|(_, message), _| message != id);
        self.file_streams.retain(|(_, message), _| message != id);
        self.file_sends.remove(id);
        self.sealed.reset_message_retry(id);
        self.messages
            .set_delivery(id, DeliveryState::Cancelled, None);
        self.record();
        self.hub.publish(EngineEvent::MessageStatusChanged {
            message_id: id.clone(),
            status: DeliveryState::Cancelled,
        });
        self.finish_progress(id);
        Ok(true)
    }

    pub(super) fn mentions_only(&self, id: &str) -> bool {
        self.kv_json::<bool>(&format!("{MENTIONS_PREFIX}{id}.v1"))
            .unwrap_or(false)
    }

    /// A file inbox, drafts and notification preferences share one small bridge on desktop and Android.
    pub fn chat_tool(&mut self, action: &str, id: &str, value: &str) -> Result<String, ErrorCode> {
        self.require_live()?;
        if action == "battery_idle" {
            self.battery_idle = value == "true";
            return Ok("null".into());
        }
        if action == "dial_policy" {
            self.dial_relay_online = value == "true";
            if self.dial_focus.as_deref().unwrap_or_default() != id {
                self.dial_focus = (!id.is_empty()).then(|| id.to_owned());
                self.connect_now(&self.focused_dial_people().into_iter().collect::<Vec<_>>());
            }
            return Ok("null".into());
        }
        let own = self.uid.as_ref().ok_or(ErrorCode::NoIdentity)?;
        let group = self
            .groups
            .as_ref()
            .is_some_and(|g| g.is_member(id, own.as_str()));
        let direct =
            UserId::new(id).is_ok_and(|peer| &peer == own || self.contacts.contains_key(&peer));
        let channel = id
            .strip_prefix("chan:")
            .is_some_and(|name| self.channels.contains_key(name));
        let draft_key = || {
            format!(
                "{DRAFT_PREFIX}{}",
                privcord_crypto::kdf::sha256_hex(id.as_bytes())
            )
        };
        let result = match action {
            "cancel_queued_send" => {
                let message = MessageId::new(id).map_err(|_| ErrorCode::UnknownMessage)?;
                json!(self.cancel_queued_send(&message)?)
            }
            "stop_file_send" => {
                let message = MessageId::new(id).map_err(|_| ErrorCode::UnknownMessage)?;
                json!(self.stop_file_send(&message)?)
            }
            "sync_now" => {
                self.request_account_sync()?;
                Value::Null
            }

            "wake_mailboxes" => {
                let mut mailboxes = Vec::new();
                if self.identity.is_some() {
                    mailboxes.extend(self.own_inbox_mailbox(own));
                }
                if let Some(address) = self.own_address().filter(|address| address != own) {
                    mailboxes.extend(self.own_inbox_mailbox(&address));
                }
                json!(mailboxes)
            }
            "draft" | "set_draft" if group || direct || channel => {
                let key = draft_key();
                let current = match self.ports.storage.kv(&format!("{key}.v1"))? {
                    None => String::new(),
                    Some(bytes) => {
                        serde_json::from_slice::<String>(&bytes).map_err(|_| ErrorCode::Storage)?
                    }
                };
                if action == "draft" {
                    json!(current)
                } else {
                    let input: Value =
                        serde_json::from_str(value).map_err(|_| ErrorCode::Storage)?;
                    let text = input
                        .get("text")
                        .and_then(Value::as_str)
                        .ok_or(ErrorCode::Storage)?;
                    if text.chars().count() > privcord_domain::limits::MAX_TEXT_LENGTH {
                        return Err(ErrorCode::MessageTooLong);
                    }
                    let matches =
                        input.get("expected").and_then(Value::as_str) == Some(current.as_str());
                    if matches && text != current {
                        self.save_pref(&key, json!(text))?;
                    }
                    json!({ "saved": matches, "current": if matches { text } else { &current } })
                }
            }
            "mentions_only" if group => json!(self.mentions_only(id)),
            "set_mentions_only" if group => {
                self.save_pref(&format!("{MENTIONS_PREFIX}{id}"), json!(value == "true"))?;
                Value::Null
            }
            "notify" => json!(
                self.should_notify(id) && (!group || value == "true" || !self.mentions_only(id))
            ),
            "transfers" => {
                let active: std::collections::HashSet<_> =
                    self.file_streams.keys().map(|(_, id)| id).collect();
                let mut files: Vec<_> = self
                    .messages
                    .iter()
                    .filter(|(id, meta)| {
                        meta.kind == MessageKind::File && !self.deleted.contains(*id)
                    })
                    .collect();
                files.sort_unstable_by_key(|(_, meta)| std::cmp::Reverse(meta.client_created_at));
                // Every unfinished transfer is listed, however old (a big file waiting for a device must not drop off
                // the list because newer ones were added); of the finished ones only the 200 newest.
                let mut finished = 0usize;
                let mut rows: Vec<Value> = Vec::new();
                for (id, meta) in files {
                    let Some(message) = self.message(id) else {
                        continue;
                    };
                    let outgoing = &meta.sender_id == own
                        && !matches!(&meta.conversation, ConversationId::Direct(peer) if peer == own);
                    let stored = self.ports.storage.file_info(id).ok().flatten().is_some();
                    let state = if outgoing {
                        if meta.delivery_state == DeliveryState::Failed {
                            "failed"
                        } else if meta.delivery_state == DeliveryState::Expired {
                            "expired"
                        } else if meta.delivery_state == DeliveryState::Cancelled {
                            "cancelled"
                        } else if matches!(
                            meta.delivery_state,
                            DeliveryState::Delivered | DeliveryState::Read
                        ) {
                            "complete"
                        } else if !self.outbox.iter().any(|o| &o.message_id == id) {
                            // Owed to nobody (alone in the group, or the others left): nothing more will happen.
                            "complete"
                        } else if self.paused_files.contains(id) {
                            "paused"
                        } else if self.transfer_waits_for_wifi() {
                            "wifi"
                        } else if active.contains(id) {
                            "sending"
                        } else {
                            "waiting"
                        }
                    } else if stored {
                        "complete"
                    } else if active.contains(id) {
                        "receiving"
                    } else {
                        "waiting"
                    };
                    if state == "complete" {
                        finished += 1;
                        if finished > 200 {
                            continue;
                        }
                    }
                    rows.push(json!({ "id": id, "conversation": meta.conversation.storage_key(), "name": message.message.text, "outgoing": outgoing, "state": state }));
                }
                json!({ "items": rows, "wifi_only": self.transfer_wifi_only })
            }
            "file_transfer_settings" => json!({
                "wifi_only": self.transfer_wifi_only,
                "has_paused": self.outbox.iter().any(|row| self.paused_files.contains(&row.message_id)),
            }),
            "resume_paused_files" => {
                let paused = self.paused_files.clone();
                if !paused.is_empty() {
                    self.resume_file_offers(|id| paused.contains(id))?;
                    self.save_paused_files(Default::default())?;
                }
                Value::Null
            }
            "pause" | "resume" => {
                let message = MessageId::new(id).map_err(|_| ErrorCode::UnknownMessage)?;
                let is_outgoing = self
                    .messages
                    .meta(&message)
                    .is_some_and(|meta| meta.kind == MessageKind::File && &meta.sender_id == own);
                if !is_outgoing || !self.outbox.iter().any(|entry| entry.message_id == message) {
                    return Err(ErrorCode::UnknownMessage);
                }
                let mut paused = self.paused_files.clone();
                if action == "pause" {
                    paused.insert(message);
                } else {
                    paused.remove(&message);
                    self.resume_file_offers(|id| id == &message)?;
                }
                self.save_paused_files(paused)?;
                Value::Null
            }
            "wifi_only" => {
                self.ports.storage.apply(&[StorageOp::SetKv {
                    key: WIFI_KEY.into(),
                    value: serde_json::to_vec(&(value == "true"))
                        .map_err(|_| ErrorCode::Storage)?,
                }])?;
                self.transfer_wifi_only = value == "true";
                if self.transfer_waits_for_wifi() {
                    self.media.big.forget_requests();
                } else {
                    self.resume_file_offers(|_| true)?;
                }
                Value::Null
            }
            "wifi_available" => {
                let blocked = self.transfer_waits_for_wifi();
                self.transfer_wifi = value == "true";
                if self.transfer_waits_for_wifi() {
                    self.media.big.forget_requests();
                } else if blocked {
                    self.resume_file_offers(|_| true)?;
                }
                Value::Null
            }
            _ => return Err(ErrorCode::UnknownContact),
        };
        Ok(result.to_string())
    }
}
