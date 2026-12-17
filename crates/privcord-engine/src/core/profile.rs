//! Telling friends when our display name changes, and taking theirs.
//!
//! A name used to travel only on invite cards, so a friend who already had ours kept the old one for good. Now a short
//! `profile` notice carries `{ name, at }` (`at` is when it was set): over the link when it comes up, and sealed to the
//! friend's mailbox until they have had it. The newest `at` wins. A name the person gave that friend themselves is left
//! alone (it differs from the last name the friend told us, or from their card).

use super::{Core, StorageOp};
use privcord_domain::signaling::PutKind;
use privcord_domain::UserId;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// When our own name was last set (milliseconds).
const KV_NAME_AT: &str = "profile.name_at";
/// Which `at` each friend address (account or device) has been sent (`{ address: at }`).
const KV_NAME_TOLD: &str = "profile.name_told";
/// When each address was last handed the notice through its mailbox (`{ address: ms }`): posting is not receipt, so the
/// notice is posted again after a while (as the device-list notices are) until the link carries it.
const KV_NAME_POSTED: &str = "profile.name_posted";
const NOTICE_REFRESH_MS: i64 = 3 * 24 * 3600 * 1000;
/// The newest name each friend told us (`{ uid: [name, at] }`).
const KV_NAMES: &str = "profile.names";
const NOTICE_TTL_SEC: u32 = 7 * 24 * 3600;
const MAX_NAME_CHARS: usize = 40;

impl Core {
    /// Our name and when it was set, once there is one to tell.
    fn name_notice(&self) -> Option<(String, i64)> {
        let name = self.display_name.clone()?;
        let at = self
            .ports
            .storage
            .kv(KV_NAME_AT)
            .ok()
            .flatten()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| t.parse().ok())
            .unwrap_or(0);
        Some((name, at))
    }

    /// Our name was set just now: friends have not had this version.
    pub(super) fn note_name_set(&mut self) {
        // Always newer than the last name told: a clock set back (or two renames in one millisecond) must not give the new
        // name an older `at`, which friends (and our own "already told" check) would take as stale and drop.
        let before = self.name_notice().map_or(0, |(_, at)| at);
        let now = self.now().max(before.saturating_add(1));
        // A post of the old name says nothing about the new one: every address is due for it at once.
        let _ = self.ports.storage.apply(&[
            StorageOp::SetKv {
                key: KV_NAME_AT.into(),
                value: now.to_string().into_bytes(),
            },
            StorageOp::SetKv {
                key: KV_NAME_POSTED.into(),
                value: Vec::new(),
            },
        ]);
        // Friends whose link is up hear at once; the rest when it comes up, or through their mailbox.
        for person in self.contacts.keys().cloned().collect::<Vec<_>>() {
            for peer in self.ready_addresses(&person) {
                self.tell_name_on_link(&peer);
            }
        }
    }

    fn told_names(&self) -> BTreeMap<String, i64> {
        self.ports
            .storage
            .kv(KV_NAME_TOLD)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn posted_names(&self) -> BTreeMap<String, i64> {
        self.ports
            .storage
            .kv(KV_NAME_POSTED)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn told_names_op(told: &BTreeMap<String, i64>) -> StorageOp {
        StorageOp::SetKv {
            key: KV_NAME_TOLD.into(),
            value: serde_json::to_vec(told).unwrap_or_default(),
        }
    }

    /// A link to a friend is up: hand them our name if they have not had this version.
    pub(super) fn tell_name_on_link(&mut self, peer: &UserId) {
        let Some((name, at)) = self.name_notice() else {
            return;
        };
        let mut told = self.told_names();
        if told.get(peer.as_str()).is_some_and(|t| *t >= at) {
            return;
        }
        let frame = json!({
            "v": privcord_domain::limits::PROTOCOL_VERSION,
            "kind": "profile", "name": name, "at": at,
        });
        if self.send_secure(peer, &frame) {
            told.insert(peer.to_string(), at);
            let _ = self.ports.storage.apply(&[Self::told_names_op(&told)]);
        }
    }

    /// Addresses that have not had our newest name over a link get it sealed to their mailbox, again every few days.
    pub(super) fn tick_name_notices(&mut self) {
        let Some((name, at)) = self.name_notice() else {
            return;
        };
        if !self.ports.transport.signal_available() {
            return;
        }
        let told = self.told_names();
        let mut posted = self.posted_names();
        let now = self.now();
        let due: Vec<UserId> = self
            .contacts
            .keys()
            .flat_map(|u| self.addresses_of(u))
            .filter(|a| told.get(a.as_str()).is_none_or(|t| *t < at))
            .filter(|a| {
                posted
                    .get(a.as_str())
                    .is_none_or(|t| now - *t >= NOTICE_REFRESH_MS)
            })
            .collect();
        if due.is_empty() {
            return;
        }
        let notice = json!({ "t": "profile", "name": name, "at": at });
        let mut changed = false;
        for uid in due {
            if self
                .put_sealed(&uid, &notice, PutKind::Msg, NOTICE_TTL_SEC)
                .is_ok()
            {
                posted.insert(uid.to_string(), now);
                changed = true;
            }
        }
        if changed {
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: KV_NAME_POSTED.into(),
                value: serde_json::to_vec(&posted).unwrap_or_default(),
            }]);
        }
    }

    /// A friend is gone: the names they told us, and what we told them, go too. Kept, the old name made a friend added
    /// again look renamed by us, so none of their later names was ever shown (and the name stayed on the phone).
    pub(super) fn forget_profile_names(&mut self, person: &str) {
        let of_person = |a: &String| a.split('.').next() == Some(person);
        let mut ops = Vec::new();
        for key in [KV_NAMES, KV_NAME_TOLD, KV_NAME_POSTED] {
            let Some(mut map) = self
                .ports
                .storage
                .kv(key)
                .ok()
                .flatten()
                .and_then(|b| serde_json::from_slice::<BTreeMap<String, Value>>(&b).ok())
            else {
                continue;
            };
            let before = map.len();
            map.retain(|a, _| !of_person(a));
            if map.len() != before {
                ops.push(StorageOp::SetKv {
                    key: key.into(),
                    value: serde_json::to_vec(&map).unwrap_or_default(),
                });
            }
        }
        if !ops.is_empty() {
            let _ = self.ports.storage.apply(&ops);
        }
    }

    /// A friend's new name: shown unless we named them ourselves.
    pub(super) fn on_profile_notice(&mut self, from: &UserId, notice: &Value) {
        let person = Self::person_of(from);
        let Some(at) = notice.get("at").and_then(Value::as_i64) else {
            return;
        };
        let name: String = privcord_domain::text::js_trim(
            notice.get("name").and_then(Value::as_str).unwrap_or(""),
        )
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
        if name.is_empty() {
            return;
        }
        let mut known: BTreeMap<String, (String, i64)> = self
            .ports
            .storage
            .kv(KV_NAMES)
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if known.get(person.as_str()).is_some_and(|(_, t)| *t >= at) {
            return;
        }
        let Some(entry) = self.contacts.get_mut(&person) else {
            return;
        };
        // What we last showed for them if the person never renamed them: the last name they told us, else their card's.
        let last = known
            .get(person.as_str())
            .map(|(n, _)| Some(n.clone()))
            .unwrap_or_else(|| entry.contact.card.name.clone());
        let renamed_by_us = entry.stored.name != last;
        known.insert(person.to_string(), (name.clone(), at));
        let mut ops = vec![StorageOp::SetKv {
            key: KV_NAMES.into(),
            value: serde_json::to_vec(&known).unwrap_or_default(),
        }];
        if !renamed_by_us {
            let mut stored = entry.stored.clone();
            stored.name = Some(name);
            ops.push(StorageOp::PutContact(stored.clone()));
            if self.ports.storage.apply(&ops).is_ok() {
                entry.stored = stored;
                self.hub.publish(super::EngineEvent::SettingsChanged);
            }
        } else {
            let _ = self.ports.storage.apply(&ops);
        }
    }
}
