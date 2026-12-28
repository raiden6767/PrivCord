//! Six-word invites, the people who answer them, and removing a friend (`engine.ts` "six-word invites").
//!
//! The engine never opens a socket. It tells the transport which mailbox to listen on and what to publish
//! (`Transport::signal_*`); blobs that arrive come back through `signal_blob`. Time passes through `tick`.

use super::{Core, StorageOp};
use crate::{
    api::{AnswerStatus, EngineEvent},
    error::ErrorCode,
};
use privcord_crypto::{
    card::{Contact, ContactCard},
    invite::{
        derive_invite, new_invite_words, open_invite, parse_invite_words, seal_invite, InviteKind,
        Rendezvous, INVITE_TTL_SEC,
    },
    safety::derive_safety_number,
};
use privcord_domain::{
    blob::SealedBlob,
    privacy::ContactTrust,
    signaling::{PutKind, SeenSet},
    ConversationId, UserId,
};
use privcord_ports::EraseScope;
use std::collections::{BTreeMap, VecDeque};

pub(super) const KV_STORE_FORWARD: &str = "settings.store_forward";
pub(super) const KV_NAME: &str = "profile.name";
/// The invite card is published again this often while the invite is open: relays differ in what they keep. Each post
/// shows a relay that someone is waiting at this mailbox, so after the first minute (when a friend is most likely to be
/// answering) it slows down; a search lasts 40 s, so a later one still finds it.
const REPUBLISH_MS: i64 = 4_000;
const REPUBLISH_SLOW_MS: i64 = 12_000;
const REPUBLISH_FAST_FOR_MS: i64 = 60_000;
const LOOKUP_MS: i64 = 40_000;
const ANSWER_LINGER_MS: i64 = 1_500;
const LIVE_TTL_SEC: u32 = 120;
/// After adding someone from their card (a QR code), we ask them to add us back this often until we are connected...
const HELLO_EVERY_MS: i64 = 60_000;
/// After the first ten minutes the request is repeated less often: every quarter hour for six hours, then hourly.
const HELLO_SLOW_EVERY_MS: i64 = 15 * 60_000;
const HELLO_SLOWER_EVERY_MS: i64 = 60 * 60_000;
/// A copy of the request the relay keeps for a week, left now and then (a friend who is away from their phone, or asleep, or
/// on the other side of the world gets it whenever they next open the app).
const HELLO_KEPT_TTL_SEC: u32 = 7 * 24 * 3600;
const HELLO_KEPT_EVERY_MS: i64 = 12 * 3600 * 1000;
/// A reset by hand is not repeated within this long (it takes a few seconds to bring a link up).
const REPAIR_MIN_GAP_MS: i64 = 15_000;
/// ...for at most this long (they may be away for days; on their side it waits as a request).
const HELLO_FOR_MS: i64 = 30 * 24 * 3600 * 1000;
/// Requests kept at once: someone who saw our QR code cannot fill the screen with them.
const MAX_REQUESTS: usize = 20;
/// People turned down with "Not them", remembered so their app's repeated requests (it asks for a month) stay away.
const MAX_DECLINED: usize = 200;
/// How long a "request to chat" waits for an answer (the relay keeps it this long).
const CHAT_ASK_FOR_MS: i64 = HELLO_KEPT_TTL_SEC as i64 * 1000;
/// How long a "Not them" holds. Closing the dialog by accident also turns a request down, so it comes back the next day
/// instead of every minute, rather than never.
const DECLINED_FOR_MS: i64 = 24 * 3600 * 1000;
const KV_PENDING: &str = "invites.pending.v1";
const KV_ACTIVE: &str = "invites.active.v1";

#[derive(serde::Deserialize, serde::Serialize)]
struct SavedInvite {
    owner: String,
    words: String,
    expires_at: i64,
}

struct Hello {
    next_at: i64,
    until: i64,
    /// When a stored copy of the request was last left on the relay (0: never). One now and then, not one a minute: they are
    /// for a phone that was away, and must not pile up in its mailbox.
    stored_at: i64,
}

struct ActiveInvite {
    words: String,
    rv: Rendezvous,
    started_at: i64,
    expires_at: i64,
    next_publish_at: i64,
    /// A stored copy of the card is on the relay (so a friend who types the words after the app was left still finds it).
    stored: bool,
    subscribed: bool,
}

struct Lookup {
    words: String,
    rv: Rendezvous,
    deadline: i64,
}

struct Redeemed {
    words: String,
    rv: Rendezvous,
    contact: Contact,
}

struct Answer {
    uid: UserId,
    rv: Rendezvous,
    status: AnswerStatus,
    request_ivs: VecDeque<String>,
    progress: Option<&'static str>,
    /// Stop listening on the mailbox at this time.
    unsubscribe_at: Option<i64>,
}

pub(super) struct Request {
    pub contact: Contact,
    pub safety_number: String,
}

#[derive(Default)]
pub(super) struct InviteState {
    active: Option<ActiveInvite>,
    active_loaded: bool,
    lookup: Option<Lookup>,
    redeemed: Option<Redeemed>,
    answer: Option<Answer>,
    pub(super) requests: BTreeMap<UserId, Request>,
    hellos: BTreeMap<UserId, Hello>,
    /// Turned down (oldest first): their requests are dropped instead of asking again every few minutes.
    declined: VecDeque<(UserId, i64)>,
    /// People from a group we asked to chat, and when each ask runs out (a week: how long the relay keeps it).
    chat_asked: BTreeMap<UserId, i64>,
    /// When each request to chat we received runs out (a week after it arrived).
    request_until: BTreeMap<UserId, i64>,
    /// Acceptances we still have to get to the person who asked (retried until they go through, or a week).
    accept_owed: BTreeMap<UserId, i64>,
    /// When each friend's connection was last reset by hand: tapping again within a few seconds does nothing (each reset
    /// tears down the try the last one started).
    repaired_at: BTreeMap<UserId, i64>,
    seen: SeenSet,
    /// `requests` and `hellos` are kept across restarts (see `persist_pending`).
    pending_loaded: bool,
    pending_saved: Vec<u8>,
}

/// What a person sees before saving a friend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvitePreview {
    pub uid: UserId,
    pub name: String,
    pub safety_number: String,
    /// They are already a verified friend.
    pub already: bool,
}

fn short(uid: &UserId) -> String {
    uid.as_str().chars().take(8).collect()
}

impl Core {
    /// We added this person from their card and they have not added us back yet (the request is still being sent).
    pub(super) fn awaiting_acceptance(&self, person: &UserId) -> bool {
        self.invites.hellos.contains_key(person)
    }

    /// We asked this group member to chat and they have not answered yet.
    pub(super) fn chat_requested(&self, person: &UserId) -> bool {
        self.invites.chat_asked.contains_key(person)
    }

    /// "Request to chat": ask a person we only know from a group to become a friend. The request is a sealed message
    /// like any other (the relay sees who and when, not what) and waits for them a week. They decide; a refusal looks
    /// the same as silence.
    pub fn request_chat(&mut self, uid: &UserId) -> Result<(), ErrorCode> {
        self.require_live()?;
        let trust = self
            .contacts
            .get(uid)
            .ok_or(ErrorCode::UnknownContact)?
            .stored
            .trust;
        if trust != ContactTrust::Introduced || self.invites.chat_asked.contains_key(uid) {
            return Ok(());
        }
        let card = self.own_card(self.display_name.clone().as_deref())?;
        let payload = serde_json::json!({ "t": "chat_request", "card": card });
        self.put_chat_message(uid, &payload)?;
        let until = self.now() + CHAT_ASK_FOR_MS;
        self.invites.chat_asked.insert(uid.clone(), until);
        self.persist_pending();
        self.hub.publish(EngineEvent::InviteChanged);
        Ok(())
    }

    /// Live to whoever listens, and a copy the relay keeps for a week.
    fn put_chat_message(
        &mut self,
        uid: &UserId,
        payload: &serde_json::Value,
    ) -> Result<(), ErrorCode> {
        let live = self.put_sealed(uid, payload, PutKind::Sig, LIVE_TTL_SEC);
        let kept = self.put_sealed(uid, payload, PutKind::Msg, HELLO_KEPT_TTL_SEC);
        live.or(kept)
    }

    /// A group member asks to chat (opened and checked as coming from them). Refusals are silent: nothing is sent back.
    pub(super) fn on_chat_request(&mut self, from: &UserId, card_text: &str) {
        let Some(identity) = self.identity.as_ref() else {
            return;
        };
        let known = self
            .contacts
            .get(from)
            .map(|c| (c.stored.trust, c.contact.card.sign.clone()));
        let Some((ContactTrust::Introduced, sign)) = known else {
            return; // a friend already, or nobody we know
        };
        let Some(card) = ContactCard::decode(card_text) else {
            return;
        };
        if !self.accept_requests
            || &card.uid != from
            || card.card.sign != sign
            || self.is_declined(from)
            || (self.invites.requests.len() >= MAX_REQUESTS
                && !self.invites.requests.contains_key(from))
        {
            return;
        }
        let Ok(safety_number) = derive_safety_number(&identity.sign_public(), &card.card.sign)
        else {
            return;
        };
        self.invites.requests.insert(
            from.clone(),
            Request {
                contact: card,
                safety_number,
            },
        );
        let until = self.now() + CHAT_ASK_FOR_MS;
        self.invites.request_until.insert(from.clone(), until);
        self.persist_pending();
        self.hub
            .publish(EngineEvent::InviteRequest { uid: from.clone() });
    }

    /// They said yes to our request to chat: they are a friend now.
    pub(super) fn on_chat_accept(&mut self, from: &UserId, card_text: &str) {
        // The card must be the sender's own, with the keys we already hold for them: a group member cannot answer
        // with someone else's card and make that person a friend.
        let same = ContactCard::decode(card_text).is_some_and(|c| {
            &c.uid == from
                && self
                    .contacts
                    .get(from)
                    .is_some_and(|k| k.contact.card.sign == c.card.sign)
        });
        if !same || self.invites.chat_asked.remove(from).is_none() {
            return;
        }
        if self
            .add_contact_from(card_text, ContactTrust::Verified, None)
            .is_ok()
        {
            self.persist_pending();
            self.hub.publish(EngineEvent::InviteChanged);
        }
    }

    /// Tell the people whose request we accepted (tried again each round until it goes through).
    fn send_owed_accepts(&mut self) {
        let now = self.now();
        let owed: Vec<UserId> = self.invites.accept_owed.keys().cloned().collect();
        for uid in owed {
            let until = self.invites.accept_owed.get(&uid).copied().unwrap_or(0);
            let sent = until > now
                && self
                    .own_card(self.display_name.clone().as_deref())
                    .ok()
                    .is_some_and(|card| {
                        self.put_chat_message(
                            &uid,
                            &serde_json::json!({ "t": "chat_accept", "card": card }),
                        )
                        .is_ok()
                    });
            if sent || until <= now {
                self.invites.accept_owed.remove(&uid);
            }
        }
    }

    /// A blob that could not be handled yet counts as new again when it is replayed (see `handle_own_blob`).
    pub(super) fn forget_seen_blob(&mut self, id: &str) {
        self.invites.seen.forget(id);
    }

    pub(super) fn invite_progress(&self) -> Option<String> {
        self.invites.answer.as_ref()?.progress.map(str::to_owned)
    }

    pub(super) fn invite_received(&mut self, from: &UserId, iv: &str) {
        if let Some(answer) = self.invites.answer.as_mut() {
            if answer.uid == *from
                && answer.request_ivs.iter().any(|sent| sent == iv)
                && answer.progress.is_none()
            {
                answer.progress = Some("received");
                self.hub.publish(EngineEvent::AnswerChanged);
            }
        }
    }

    /// Messages (and setup) wait on the relay, sealed, for a friend who is offline. On unless the person turned it off:
    /// without it a message reaches a friend only while both phones are online and able to open a direct link, which is a
    /// gamble; with it, delivery needs only a relay that both can reach, whenever each opens the app.
    pub(super) fn store_forward(&self) -> bool {
        !matches!(self.ports.storage.kv(KV_STORE_FORWARD), Ok(Some(v)) if v == b"0")
    }

    /// With this on, invites are also kept on the relay for 15 minutes; with it off nothing may be stored there.
    pub fn set_store_forward(&mut self, value: bool) -> Result<(), ErrorCode> {
        self.require_live()?;
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_STORE_FORWARD.into(),
            value: vec![u8::from(value) + b'0'],
        }])?;
        Ok(())
    }

    /// The name put on invite cards.
    pub fn set_display_name(&mut self, name: &str) -> Result<(), ErrorCode> {
        self.require_live()?;
        let name: String = privcord_domain::text::js_trim(name)
            .chars()
            .take(40)
            .collect();
        self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_NAME.into(),
            value: name.clone().into_bytes(),
        }])?;
        let changed = self.display_name.as_deref() != Some(name.as_str()) && !name.is_empty();
        self.display_name = Some(name).filter(|n| !n.is_empty());
        if changed {
            self.note_name_set();
        }
        Ok(())
    }

    fn preview_of(&self, contact: &Contact) -> Result<InvitePreview, ErrorCode> {
        if Some(&contact.uid) == self.uid.as_ref() {
            return Err(ErrorCode::OwnInvite);
        }
        let own = self.identity()?;
        Ok(InvitePreview {
            uid: contact.uid.clone(),
            name: contact
                .card
                .name
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Friend {}", short(&contact.uid))),
            safety_number: derive_safety_number(&own.sign_public(), &contact.card.sign)?,
            already: self
                .contacts
                .get(&contact.uid)
                .is_some_and(|c| c.stored.trust == ContactTrust::Verified),
        })
    }

    /* ---------------------------------------------------------------- show your words */

    /// Publish our card under fresh words and listen for people who answer. Returns the words and when they expire.
    pub fn create_invite(&mut self) -> Result<(String, i64), ErrorCode> {
        self.require_live()?;
        let now = self.now();
        self.restore_active_invite(now)?;
        if let Some(a) = &self.invites.active {
            if a.expires_at > now {
                return Ok((a.words.clone(), a.expires_at));
            }
        }
        self.stop_invite();
        if !self.ports.transport.signal_available() {
            return Err(ErrorCode::NoSignaling);
        }
        let owner = self
            .own_uid()
            .ok_or(ErrorCode::NoIdentity)?
            .as_str()
            .to_owned();
        let words = new_invite_words(&mut *self.ports.entropy)?;
        let rv = derive_invite(&words)?;
        self.ports
            .transport
            .signal_subscribe(&rv.mailbox)
            .map_err(|_| ErrorCode::NoSignaling)?;
        let text = words.join(" ");
        let expires_at = now + i64::try_from(INVITE_TTL_SEC).unwrap_or(900) * 1000;
        let saved = SavedInvite {
            owner,
            words: text.clone(),
            expires_at,
        };
        let value = serde_json::to_vec(&saved).map_err(|_| ErrorCode::InvalidInvite)?;
        if let Err(error) = self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_ACTIVE.into(),
            value,
        }]) {
            self.ports.transport.signal_unsubscribe(&rv.mailbox);
            return Err(error.into());
        }
        self.invites.active = Some(ActiveInvite {
            words: text.clone(),
            rv,
            started_at: now,
            expires_at,
            next_publish_at: now + REPUBLISH_MS,
            stored: false,
            subscribed: true,
        });
        if self.publish_invite().is_err() {
            self.stop_invite();
            return Err(ErrorCode::NoSignaling);
        }
        self.hub.publish(EngineEvent::InviteChanged);
        Ok((text, expires_at))
    }

    fn restore_active_invite(&mut self, now: i64) -> Result<(), ErrorCode> {
        let Some(owner) = self.uid.as_ref() else {
            return Ok(());
        };
        if self.invites.active_loaded {
            return Ok(());
        }
        let saved = self.ports.storage.kv(KV_ACTIVE)?;
        self.invites.active_loaded = true;
        let Some(saved) =
            saved.and_then(|bytes| serde_json::from_slice::<SavedInvite>(&bytes).ok())
        else {
            return Ok(());
        };
        let duration = i64::try_from(INVITE_TTL_SEC).unwrap_or(900) * 1000;
        if saved.owner != owner.as_str()
            || saved.expires_at <= now
            || saved.expires_at > now.saturating_add(duration)
        {
            self.clear_saved_invite();
            return Ok(());
        }
        let Some(words) = parse_invite_words(&saved.words) else {
            return Ok(());
        };
        let Ok(rv) = derive_invite(&words) else {
            return Ok(());
        };
        self.invites.active = Some(ActiveInvite {
            words: saved.words,
            rv,
            started_at: saved.expires_at - duration,
            expires_at: saved.expires_at,
            next_publish_at: now,
            stored: false,
            subscribed: false,
        });
        self.hub.publish(EngineEvent::InviteChanged);
        Ok(())
    }

    fn clear_saved_invite(&self) {
        let _ = self.ports.storage.apply(&[StorageOp::SetKv {
            key: KV_ACTIVE.into(),
            value: Vec::new(),
        }]);
    }

    /// Sends a connection-setup message: live to whoever is listening, and, when `keep` (or the person allows messages to
    /// wait), a copy the relay keeps for 15 minutes for a phone that is not listening right now (a friend who left the app to
    /// send the words, a phone with no signal for a minute). Setup messages are sealed (the card is under a key from the words,
    /// the request to the friend's own key) and short-lived, so the relay learns nothing from holding one.
    fn put_everywhere(
        &self,
        mailbox: &str,
        blob: &SealedBlob,
        keep: Option<u32>,
    ) -> Result<bool, ErrorCode> {
        let text = blob.encode();
        let live = self
            .ports
            .transport
            .signal_put(mailbox, &text, PutKind::Sig, LIVE_TTL_SEC);
        let stored = keep.map(|ttl| {
            self.ports
                .transport
                .signal_put(mailbox, &text, PutKind::Msg, ttl)
        });
        let stored = stored.is_some_and(|s| s.is_ok());
        if live.is_ok() || stored {
            Ok(stored)
        } else {
            Err(ErrorCode::NoSignaling)
        }
    }

    fn publish_invite(&mut self) -> Result<(), ErrorCode> {
        let Some(active) = self.invites.active.as_mut() else {
            return Ok(());
        };
        if !active.subscribed {
            self.ports
                .transport
                .signal_subscribe(&active.rv.mailbox)
                .map_err(|_| ErrorCode::NoSignaling)?;
            active.subscribed = true;
        }
        let card = self.own_contact_card(self.display_name.as_deref())?;
        let author = Self::author_of(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let Some(a) = &self.invites.active else {
            return Ok(());
        };
        let first = !a.stored;
        let remaining = a.expires_at.saturating_sub(self.now());
        let ttl = u32::try_from(remaining.saturating_add(999) / 1000)
            .unwrap_or(0)
            .min(u32::try_from(INVITE_TTL_SEC).unwrap_or(900));
        if ttl == 0 {
            return Err(ErrorCode::InviteNotFound);
        }
        let blob = seal_invite(
            &a.rv,
            InviteKind::Card,
            &author,
            &card,
            &mut *self.ports.entropy,
        )?;
        let mailbox = a.rv.mailbox.clone();
        let sent = self.put_everywhere(
            &mailbox,
            &blob,
            (first || self.store_forward()).then_some(ttl),
        );
        if first && sent == Ok(true) {
            if let Some(a) = self.invites.active.as_mut() {
                a.stored = true;
            }
        }
        sent.map(|_| ())
    }

    pub fn stop_invite(&mut self) {
        let _ = self.restore_active_invite(self.now());
        if let Some(a) = self.invites.active.take() {
            self.ports.transport.signal_unsubscribe(&a.rv.mailbox);
            self.clear_saved_invite();
            self.hub.publish(EngineEvent::InviteChanged);
        }
    }

    /* ---------------------------------------------------------------- enter their words (or paste a card) */

    /// Look at an invite without saving anything. A full card answers at once; six words start a search that ends with
    /// `InviteFound` or `InviteLookupFailed` (15 seconds at most).
    pub fn preview_invite(&mut self, text: &str) -> Result<Option<InvitePreview>, ErrorCode> {
        self.require_live()?;
        let Some(words) = parse_invite_words(text) else {
            let contact = ContactCard::decode(text).ok_or(ErrorCode::InvalidInvite)?;
            return self.preview_of(&contact).map(Some);
        };
        let key = words.join(" ");
        if self
            .invites
            .active
            .as_ref()
            .is_some_and(|a| a.words == key && a.expires_at > self.now())
        {
            return Err(ErrorCode::OwnInvite);
        }
        if let Some(r) = self.invites.redeemed.as_ref().filter(|r| r.words == key) {
            return self.preview_of(&r.contact).map(Some);
        }
        if !self.ports.transport.signal_available() {
            return Err(ErrorCode::NoSignaling);
        }
        self.cancel_lookup();
        let rv = derive_invite(&words)?;
        self.ports
            .transport
            .signal_subscribe(&rv.mailbox)
            .map_err(|_| ErrorCode::NoSignaling)?;
        let deadline = self.now() + LOOKUP_MS;
        self.invites.lookup = Some(Lookup {
            words: key,
            rv,
            deadline,
        });
        Ok(None)
    }

    fn cancel_lookup(&mut self) {
        if let Some(l) = self.invites.lookup.take() {
            self.ports.transport.signal_unsubscribe(&l.rv.mailbox);
        }
    }

    /// Save a friend from their invite and return who they are. After typing their words we also answer with our own
    /// card, so they can accept us on their side.
    pub fn accept_invite(&mut self, text: &str) -> Result<UserId, ErrorCode> {
        self.require_live()?;
        let (contact, answer_with) = match parse_invite_words(text) {
            Some(words) => {
                let key = words.join(" ");
                match self.invites.redeemed.take() {
                    Some(r) if r.words == key => (r.contact, Some(r.rv)),
                    other => {
                        self.invites.redeemed = other;
                        return Err(ErrorCode::InviteNotFound);
                    }
                }
            }
            None => (
                ContactCard::decode(text).ok_or(ErrorCode::InvalidInvite)?,
                None,
            ),
        };
        if Some(&contact.uid) == self.uid.as_ref() {
            return Err(ErrorCode::OwnInvite);
        }
        let text = contact.card.encode()?;
        let uid = self.add_contact_from(&text, ContactTrust::Verified, None)?;
        self.invites.requests.remove(&uid);
        self.invites.declined.retain(|(d, _)| *d != uid);
        if let Some(rv) = answer_with {
            self.run_answer(uid.clone(), rv);
        }
        // They do not know us yet. Ask them to add us back, so they only have to accept: from a QR code that is the only
        // way, and with six words it also works when the invite expired or was ended before the answer arrived.
        let now = self.now();
        self.invites.hellos.insert(
            uid.clone(),
            Hello {
                next_at: now,
                until: now + HELLO_FOR_MS,
                stored_at: 0,
            },
        );
        self.send_hellos();
        Ok(uid)
    }

    /// People who asked to be added (they wait for a tap) and people we asked to add us back (we keep asking for half an
    /// hour) survive the app being closed: otherwise a request is lost with the process, and with relays handing a week
    /// of messages over again the same blob is rightly not handled twice.
    fn persist_pending(&mut self) {
        if !self.invites.pending_loaded {
            let Some(identity) = self.identity.as_ref() else {
                return;
            };
            // A transient read error must not replace saved requests with an empty list.
            let Ok(raw) = self.ports.storage.kv(KV_PENDING) else {
                return;
            };
            self.invites.pending_loaded = true;
            let saved: serde_json::Value = raw
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            let now = self.now();
            let mut woke = Vec::new();
            for (uid, card) in saved
                .get("requests")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
            {
                let (Some(text), Ok(uid)) = (card.as_str(), UserId::new(uid)) else {
                    continue;
                };
                let Some(contact) = ContactCard::decode(text) else {
                    continue;
                };
                let Ok(safety_number) =
                    derive_safety_number(&identity.sign_public(), &contact.card.sign)
                else {
                    continue;
                };
                let open = self
                    .contacts
                    .get(&uid)
                    .is_none_or(|c| c.stored.trust == ContactTrust::Introduced);
                if contact.uid == uid && open {
                    self.invites.requests.insert(
                        uid.clone(),
                        Request {
                            contact,
                            safety_number,
                        },
                    );
                    woke.push(uid);
                }
            }
            for (uid, until) in saved
                .get("hellos")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
            {
                let (Some(until), Ok(uid)) = (until.as_i64(), UserId::new(uid)) else {
                    continue;
                };
                if until > now {
                    // When the kept copy was last left: without it every restart left one more week-long copy in
                    // their mailbox.
                    let stored_at = saved
                        .get("hellosStored")
                        .and_then(|m| m.get(uid.as_str()))
                        .and_then(serde_json::Value::as_i64)
                        .filter(|at| *at <= now)
                        .unwrap_or(0);
                    self.invites.hellos.insert(
                        uid,
                        Hello {
                            next_at: now,
                            until,
                            stored_at,
                        },
                    );
                }
            }
            for (uid, until) in saved
                .get("asked")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
            {
                if let (Some(until), Ok(uid)) = (until.as_i64(), UserId::new(uid)) {
                    if until > now {
                        self.invites.chat_asked.entry(uid).or_insert(until);
                    }
                }
            }
            for (uid, until) in saved
                .get("owed")
                .and_then(serde_json::Value::as_object)
                .into_iter()
                .flatten()
            {
                if let (Some(until), Ok(uid)) = (until.as_i64(), UserId::new(uid)) {
                    if until > now {
                        self.invites.accept_owed.entry(uid).or_insert(until);
                    }
                }
            }
            for uid in self.invites.requests.keys().cloned().collect::<Vec<_>>() {
                if self.contacts.contains_key(&uid) {
                    let until = saved
                        .get("requestUntil")
                        .and_then(|m| m.get(uid.as_str()))
                        .and_then(serde_json::Value::as_i64)
                        .unwrap_or(now + CHAT_ASK_FOR_MS);
                    self.invites.request_until.insert(uid, until);
                }
            }
            // Added to what was turned down before this first load (a request can arrive before the first tick).
            for (uid, until) in saved
                .get("declined")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    let e = e.as_array()?;
                    Some((UserId::new(e.first()?.as_str()?).ok()?, e.get(1)?.as_i64()?))
                })
            {
                if until > now
                    && self.invites.declined.len() < MAX_DECLINED
                    && !self.invites.declined.iter().any(|(d, _)| *d == uid)
                {
                    self.invites.declined.push_back((uid, until));
                }
            }
            for uid in woke {
                self.hub.publish(EngineEvent::InviteRequest { uid });
            }
        }
        let requests: serde_json::Map<String, serde_json::Value> = self
            .invites
            .requests
            .iter()
            .filter_map(|(u, r)| {
                Some((
                    u.to_string(),
                    serde_json::json!(r.contact.card.encode().ok()?),
                ))
            })
            .collect();
        let hellos: serde_json::Map<String, serde_json::Value> = self
            .invites
            .hellos
            .iter()
            .map(|(u, h)| (u.to_string(), serde_json::json!(h.until)))
            .collect();
        let hellos_stored: serde_json::Map<String, serde_json::Value> = self
            .invites
            .hellos
            .iter()
            .filter(|(_, h)| h.stored_at > 0)
            .map(|(u, h)| (u.to_string(), serde_json::json!(h.stored_at)))
            .collect();
        let now = self.now();
        let asked: serde_json::Map<String, serde_json::Value> = self
            .invites
            .chat_asked
            .iter()
            .map(|(u, until)| (u.to_string(), serde_json::json!(until)))
            .collect();
        let owed: serde_json::Map<String, serde_json::Value> = self
            .invites
            .accept_owed
            .iter()
            .map(|(u, until)| (u.to_string(), serde_json::json!(until)))
            .collect();
        let request_until: serde_json::Map<String, serde_json::Value> = self
            .invites
            .request_until
            .iter()
            .map(|(u, until)| (u.to_string(), serde_json::json!(until)))
            .collect();
        let declined: Vec<serde_json::Value> = self
            .invites
            .declined
            .iter()
            .filter(|(_, until)| *until > now)
            .map(|(u, until)| serde_json::json!([u.as_str(), until]))
            .collect();
        let bytes = serde_json::to_vec(
            &serde_json::json!({
                "requests": requests, "hellos": hellos, "hellosStored": hellos_stored, "declined": declined,
                "asked": asked, "owed": owed, "requestUntil": request_until,
            }),
        )
        .unwrap_or_default();
        if bytes != self.invites.pending_saved
            && self
                .ports
                .storage
                .apply(&[StorageOp::SetKv {
                    key: KV_PENDING.into(),
                    value: bytes.clone(),
                }])
                .is_ok()
        {
            self.invites.pending_saved = bytes;
        }
    }

    /// Sends the "please add me back" requests that are due, until the link is up or the time runs out.
    fn send_hellos(&mut self) {
        let now = self.now();
        let accepted = self
            .invites
            .answer
            .as_ref()
            .map(|a| &a.uid)
            .filter(|uid| self.invites.hellos.contains_key(*uid) && self.person_ready(uid));
        let due: Vec<UserId> = self
            .invites
            .hellos
            .iter()
            .filter(|(uid, h)| h.next_at <= now || h.until <= now || accepted == Some(*uid))
            .map(|(u, _)| u.clone())
            .collect();
        for uid in due {
            let linked = self.person_ready(&uid);
            let expired = self.invites.hellos.get(&uid).is_none_or(|h| h.until <= now);
            if linked || expired || !self.contacts.contains_key(&uid) {
                self.invites.hellos.remove(&uid);
                if let Some(answer) = self.invites.answer.as_mut().filter(|a| a.uid == uid) {
                    answer.progress = Some(if linked { "accepted" } else { "expired" });
                    self.hub.publish(EngineEvent::AnswerChanged);
                }
                continue;
            }
            let mut keep = None;
            if let Some(h) = self.invites.hellos.get_mut(&uid) {
                let age = now - (h.until - HELLO_FOR_MS);
                h.next_at = now
                    + if age < 10 * 60_000 {
                        HELLO_EVERY_MS
                    } else if age < 6 * 3600 * 1000 {
                        HELLO_SLOW_EVERY_MS
                    } else {
                        HELLO_SLOWER_EVERY_MS
                    };
                if h.stored_at == 0 || now - h.stored_at >= HELLO_KEPT_EVERY_MS {
                    keep = Some(HELLO_KEPT_TTL_SEC);
                }
            }
            let Ok(card) = self.own_card(self.display_name.clone().as_deref()) else {
                continue;
            };
            let mut payload = serde_json::json!({ "t": "hello", "card": card });
            if self
                .invites
                .answer
                .as_ref()
                .is_some_and(|a| a.uid == uid && a.progress.is_none())
            {
                if let Some(fields) = payload.as_object_mut() {
                    fields.insert("receipt".into(), serde_json::Value::Bool(true));
                }
            }
            self.diag("invite", "asking to be added back", uid.as_str());
            if let Ok(blob) = self.seal_to(&uid, &payload) {
                if let Some(answer) = self.invites.answer.as_mut().filter(|a| a.uid == uid) {
                    // A receipt may arrive after a later attempt. Keep a bounded
                    // history scoped to this answer, never a previous invitation.
                    if answer.request_ivs.len() >= 16 {
                        answer.request_ivs.pop_front();
                    }
                    answer.request_ivs.push_back(blob.iv.clone());
                }
                // A failed send is tried again on the next round.
                let stored = self.put_everywhere(
                    &privcord_crypto::seal::mailbox_for(uid.as_str()),
                    &blob,
                    keep,
                );
                if stored == Ok(true) {
                    if let Some(hello) = self.invites.hellos.get_mut(&uid) {
                        hello.stored_at = now;
                    }
                }
            }
        }
    }

    /// Someone added us from our card and asks to be added back: it waits as a request, like someone who used our
    /// six words. Only a blob signed by the identity on the card inside it gets this far (`open_from_stranger`).
    /// Whether the blob was taken as a request (false: refused, so it may be looked at again later).
    pub(super) fn on_friend_request(&mut self, blob: &SealedBlob) -> bool {
        let (Some(own_uid), Some(identity)) = (self.uid.clone(), self.identity.as_ref()) else {
            return false;
        };
        let Some((contact, opened)) =
            privcord_crypto::seal::open_from_stranger(blob, &own_uid, identity)
        else {
            self.diag(
                "invite",
                "request refused: not readable or not signed by the card inside",
                blob.from.as_str(),
            );
            return false;
        };
        let payload = opened.payload;
        if payload.get("t").and_then(serde_json::Value::as_str) != Some("hello")
            || contact.uid == own_uid
        {
            self.diag(
                "invite",
                "request refused: not a hello",
                contact.uid.as_str(),
            );
            return false;
        }
        if self.is_declined(&contact.uid) {
            // Handled (kept as seen): asked again by someone turned down with "Not them".
            self.diag(
                "invite",
                "request dropped: turned down before",
                contact.uid.as_str(),
            );
            return true;
        }
        if self.invites.requests.len() >= MAX_REQUESTS
            && !self.invites.requests.contains_key(&contact.uid)
        {
            self.diag(
                "invite",
                "request refused: too many waiting",
                contact.uid.as_str(),
            );
            return false;
        }
        let Ok(safety_number) = derive_safety_number(&identity.sign_public(), &contact.card.sign)
        else {
            return false;
        };
        let uid = contact.uid.clone();
        // Acknowledge the authenticated request independently of the user's decision.
        if payload.get("receipt").and_then(serde_json::Value::as_bool) == Some(true) {
            let receipt = serde_json::json!({"t":"invite_received", "iv":blob.iv});
            if let Ok(ack) = privcord_crypto::seal::seal(
                identity,
                &uid,
                &contact.card.dh,
                &receipt,
                &mut *self.ports.entropy,
            ) {
                let mailbox = privcord_crypto::seal::mailbox_for(uid.as_str());
                let _ = self.ports.transport.signal_put(
                    &mailbox,
                    &ack.encode(),
                    PutKind::Sig,
                    LIVE_TTL_SEC,
                );
            }
        }
        let new = !self.invites.requests.contains_key(&uid);
        self.invites.requests.insert(
            uid.clone(),
            Request {
                contact,
                safety_number,
            },
        );
        self.diag(
            "invite",
            if new {
                "someone asked to be added"
            } else {
                "asked again to be added"
            },
            uid.as_str(),
        );
        if new {
            self.hub.publish(EngineEvent::InviteRequest { uid });
        }
        true
    }

    fn run_answer(&mut self, uid: UserId, rv: Rendezvous) {
        let _ = self.ports.transport.signal_subscribe(&rv.mailbox);
        let status = match self.send_reply(&rv) {
            Ok(()) => AnswerStatus::Sent,
            Err(_) => AnswerStatus::Failed,
        };
        let unsubscribe_at = Some(self.now() + ANSWER_LINGER_MS);
        self.invites.answer = Some(Answer {
            uid,
            rv,
            status,
            request_ivs: VecDeque::new(),
            progress: None,
            unsubscribe_at,
        });
        self.hub.publish(EngineEvent::AnswerChanged);
    }

    fn send_reply(&mut self, rv: &Rendezvous) -> Result<(), ErrorCode> {
        let card = self.own_contact_card(self.display_name.as_deref())?;
        let author = Self::author_of(
            self.uid.as_ref(),
            self.identity.as_ref(),
            self.sync.as_ref(),
            self.device_list.as_ref(),
        )?;
        let blob = seal_invite(
            rv,
            InviteKind::Reply,
            &author,
            &card,
            &mut *self.ports.entropy,
        )?;
        self.put_everywhere(
            &rv.mailbox,
            &blob,
            Some(u32::try_from(INVITE_TTL_SEC).unwrap_or(900)),
        )
        .map(|_| ())
    }

    /// Send our answer again after it failed.
    pub fn retry_answer(&mut self) -> Result<(), ErrorCode> {
        self.require_live()?;
        let Some(a) = self.invites.answer.take() else {
            return Ok(());
        };
        let now = self.now();
        if let Some(hello) = self.invites.hellos.get_mut(&a.uid) {
            hello.next_at = now;
        }
        self.run_answer(a.uid, a.rv);
        self.send_hellos();
        Ok(())
    }

    pub fn clear_answer(&mut self) {
        if let Some(a) = self.invites.answer.take() {
            self.ports.transport.signal_unsubscribe(&a.rv.mailbox);
            self.hub.publish(EngineEvent::AnswerChanged);
        }
    }

    /* ---------------------------------------------------------------- people who used our words */

    /// Accept somebody who used our words.
    pub fn accept_request(&mut self, uid: &UserId) -> Result<UserId, ErrorCode> {
        self.require_live()?;
        let r = self
            .invites
            .requests
            .remove(uid)
            .ok_or(ErrorCode::InviteNotFound)?;
        let text = r.contact.card.encode()?;
        let was_group = self
            .contacts
            .get(uid)
            .is_some_and(|c| c.stored.trust == ContactTrust::Introduced);
        let added = self.add_contact_from(&text, ContactTrust::Verified, None);
        self.invites.request_until.remove(uid);
        if was_group && added.is_ok() {
            let until = self.now() + CHAT_ASK_FOR_MS;
            self.invites.accept_owed.insert(uid.clone(), until);
            self.send_owed_accepts();
            self.persist_pending();
        }
        // A failed save (storage busy or full) must not lose the request: it stays to be accepted again. A forged card
        // (another signing key for a friend we hold) is not worth keeping.
        if matches!(&added, Err(e) if !matches!(e, ErrorCode::InvalidCard | ErrorCode::OwnCard)) {
            self.invites.requests.insert(uid.clone(), r);
        }
        added
    }

    /// Turned down with "Not them" less than a day ago.
    fn is_declined(&self, uid: &UserId) -> bool {
        let now = self.now();
        self.invites
            .declined
            .iter()
            .any(|(d, until)| d == uid && *until > now)
    }

    pub fn dismiss_request(&mut self, uid: &UserId) {
        self.invites.request_until.remove(uid);
        if self.invites.requests.remove(uid).is_some() {
            let until = self.now() + DECLINED_FOR_MS;
            self.invites.declined.retain(|(d, _)| d != uid);
            if self.invites.declined.len() >= MAX_DECLINED {
                self.invites.declined.pop_front();
            }
            self.invites.declined.push_back((uid.clone(), until));
            self.hub.publish(EngineEvent::InviteChanged);
        }
    }

    /* ---------------------------------------------------------------- blobs from the signaling service */

    /// A blob arrived on a mailbox we listen on. The first copy wins when several services deliver it.
    pub fn signal_blob(&mut self, mailbox: &str, encoded: &str) {
        if self.shut_down {
            return;
        }
        let Some(blob) = SealedBlob::decode(encoded) else {
            return;
        };
        let outer_id = privcord_crypto::seal::replay_id(&blob);
        if !self.invites.seen.first_time(&outer_id) {
            return;
        }
        // An anonymous envelope: only on our own mailboxes, opened with one of our standing keys; what is inside goes
        // through the same checks as any other message.
        if blob.v == 3 {
            if self.own_mailboxes().iter().any(|m| m == mailbox) {
                match self.open_anon_blob(&blob) {
                    Some(inner) => {
                        let inner_id = privcord_crypto::seal::replay_id(&inner);
                        self.signal_blob(mailbox, &inner.encode());
                        // The inner message could not be handled yet and was forgotten: the envelope must be
                        // forgotten too, or the relay's next hand-over is dropped as seen before.
                        if !self.invites.seen.contains(&inner_id) {
                            self.invites.seen.forget(&outer_id);
                        }
                    }
                    None => self.diag(
                        "relay",
                        "an envelope on our mailbox could not be opened",
                        "",
                    ),
                }
            } else {
                self.diag(
                    "relay",
                    "an envelope came on a mailbox that is not ours",
                    "",
                );
            }
            return;
        }
        // Linking a device: the new device has no account yet, so this comes first.
        if self.is_link_mailbox(mailbox) {
            self.link_blob(&blob);
            return;
        }
        // Another device of this account (a linked device has no account key, so this comes before what needs it).
        if self.is_self_mailbox(mailbox) {
            self.sync_blob(mailbox, &blob);
            return;
        }
        // A piece of a file coming from another device of this account.
        if self.is_media_mailbox(mailbox) {
            self.media_blob(mailbox, &blob);
            return;
        }
        let Ok(value) = serde_json::to_value(&blob) else {
            return;
        };
        // The account's public key (for safety numbers): every device of the account has it.
        let Some(own) = self.account.as_ref().map(|(sign, _)| sign.clone()) else {
            return;
        };
        // A message in a public channel we joined, carried by the signaling service.
        if self.channels.values().any(|k| k.mailbox == mailbox) {
            self.accept_channel_blob(&blob, None, None);
            return;
        }
        // Someone answered our words.
        if let Some(a) = self
            .invites
            .active
            .as_ref()
            .filter(|a| a.rv.mailbox == mailbox && a.expires_at > self.now())
        {
            let Some(m) = open_invite(&a.rv, &value).filter(|m| m.kind == InviteKind::Reply) else {
                return;
            };
            let contact = m.contact;
            let already_friend = self
                .contacts
                .get(&contact.uid)
                .is_some_and(|c| c.stored.trust == ContactTrust::Verified);
            // A stored reply handed over again (after a restart) from someone turned down with "Not them".
            if Some(&contact.uid) == self.uid.as_ref()
                || already_friend
                || self.is_declined(&contact.uid)
            {
                return;
            }
            // Anyone holding the words can answer under any number of fresh identities: same cap as card requests.
            if self.invites.requests.len() >= MAX_REQUESTS
                && !self.invites.requests.contains_key(&contact.uid)
            {
                return;
            }
            let Ok(safety_number) = derive_safety_number(&own, &contact.card.sign) else {
                return;
            };
            let uid = contact.uid.clone();
            let new = !self.invites.requests.contains_key(&uid);
            self.invites.requests.insert(
                uid.clone(),
                Request {
                    contact,
                    safety_number,
                },
            );
            if new {
                self.hub.publish(EngineEvent::InviteRequest { uid });
            }
            return;
        }
        // Something sealed for us, on our own mailbox.
        if self.own_mailboxes().iter().any(|m| m == mailbox) {
            self.handle_own_blob(blob);
            return;
        }
        // The card behind words we typed.
        let found = self
            .invites
            .lookup
            .as_ref()
            .filter(|l| l.rv.mailbox == mailbox)
            .and_then(|l| open_invite(&l.rv, &value))
            .filter(|m| m.kind == InviteKind::Card);
        if let Some(m) = found {
            if let Some(l) = self.invites.lookup.take() {
                self.ports.transport.signal_unsubscribe(&l.rv.mailbox);
                let preview = self.preview_of(&m.contact);
                self.invites.redeemed = Some(Redeemed {
                    words: l.words,
                    rv: l.rv,
                    contact: m.contact,
                });
                match preview {
                    Ok(p) => self.hub.publish(EngineEvent::InviteFound {
                        uid: p.uid,
                        name: p.name,
                        safety_number: p.safety_number,
                        already: p.already,
                    }),
                    // Their own card (words typed by the person who made them).
                    Err(_) => {
                        self.invites.redeemed = None;
                        self.hub.publish(EngineEvent::InviteLookupFailed);
                    }
                }
            }
        }
    }

    /// Time passes: republish the open invite, expire it, give up on a search, stop listening after an answer.
    pub(super) fn tick_invites(&mut self) {
        self.persist_pending();
        let now = self.now();
        let before = self.invites.chat_asked.len();
        self.invites.chat_asked.retain(|_, until| *until > now);
        let stale: Vec<UserId> = self
            .invites
            .request_until
            .iter()
            .filter(|(_, until)| **until <= now)
            .map(|(u, _)| u.clone())
            .collect();
        for uid in &stale {
            self.invites.request_until.remove(uid);
            self.invites.requests.remove(uid);
        }
        if self.invites.chat_asked.len() != before || !stale.is_empty() {
            self.hub.publish(EngineEvent::InviteChanged);
        }
        self.send_owed_accepts();
        self.send_hellos();
        let now = self.now();
        let _ = self.restore_active_invite(now);
        let (expired, due) = self.invites.active.as_ref().map_or((false, false), |a| {
            (a.expires_at <= now, a.next_publish_at <= now)
        });
        if expired {
            self.stop_invite();
        } else if due {
            if let Some(a) = self.invites.active.as_mut() {
                let every = if now - a.started_at < REPUBLISH_FAST_FOR_MS {
                    REPUBLISH_MS
                } else {
                    REPUBLISH_SLOW_MS
                };
                a.next_publish_at = now + every;
            }
            let _ = self.publish_invite(); // a failed republish is retried on the next round
        }
        if self
            .invites
            .lookup
            .as_ref()
            .is_some_and(|l| l.deadline <= now)
        {
            self.cancel_lookup();
            self.hub.publish(EngineEvent::InviteLookupFailed);
        }
        if let Some(a) = self.invites.answer.as_mut() {
            if a.unsubscribe_at.is_some_and(|t| t <= now) {
                a.unsubscribe_at = None;
                let mailbox = a.rv.mailbox.clone();
                self.ports.transport.signal_unsubscribe(&mailbox);
            }
        }
    }

    pub(super) fn invite_views(
        &self,
    ) -> (
        Option<crate::api::InviteView>,
        Vec<crate::api::RequestView>,
        Option<crate::api::AnswerView>,
        bool,
    ) {
        let invite = self
            .invites
            .active
            .as_ref()
            .map(|a| crate::api::InviteView {
                words: a.words.clone(),
                expires_at: a.expires_at,
            });
        let requests = self
            .invites
            .requests
            .iter()
            .map(|(uid, r)| crate::api::RequestView {
                uid: uid.clone(),
                name: r
                    .contact
                    .card
                    .name
                    .clone()
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| format!("Friend {}", short(uid))),
                safety_number: r.safety_number.clone(),
                in_group: self.contacts.contains_key(uid),
            })
            .collect();
        let answer = self
            .invites
            .answer
            .as_ref()
            .map(|a| crate::api::AnswerView {
                uid: a.uid.clone(),
                status: a.status,
            });
        (invite, requests, answer, self.invites.lookup.is_some())
    }

    /* ---------------------------------------------------------------- forgetting a friend */

    /// Forget a friend and their chat. Refused while they share a group with us, because the group would bring them
    /// straight back.
    /// Everything else kept about a person besides their messages and keys: a person removed and added again must come
    /// back as a stranger would, not muted, pinned or half-introduced (and nothing about them may stay on the phone).
    fn forget_person_state(&mut self, uid: &UserId) {
        self.invites.hellos.remove(uid);
        self.forget_aware(uid);
        if self.muted.remove(uid) {
            let list: Vec<&str> = self.muted.iter().map(UserId::as_str).collect();
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: super::social::KV_MUTED.into(),
                value: serde_json::to_vec(&list).unwrap_or_default(),
            }]);
        }
        self.forget_chat_prefs(uid.as_str());
        let mut all = self.scheduled();
        let before = all.len();
        all.retain(|s| s.group || s.target != uid.as_str());
        if all.len() != before {
            let _ = self.save_scheduled_list(&all);
        }
    }

    /// Starts the connection with a friend over, for a friendship that stays stuck: the keys exchanged with them are forgotten
    /// (they are given again on the next link or through the relay), any link is dropped, they are asked once more to add us
    /// back (a no-op for a friend who already did), and the next tick dials at once. Nothing else about them changes.
    pub fn repair_contact(&mut self, uid: &UserId) -> Result<(), ErrorCode> {
        self.require_live()?;
        if !self.contacts.contains_key(uid) {
            return Err(ErrorCode::UnknownContact);
        }
        let now = self.now();
        if self
            .invites
            .repaired_at
            .get(uid)
            .is_some_and(|at| now - at < REPAIR_MIN_GAP_MS)
        {
            self.diag(
                "link",
                "reset ignored: one is already under way",
                uid.as_str(),
            );
            return Ok(());
        }
        self.invites.repaired_at.insert(uid.clone(), now);
        let addrs: Vec<UserId> = self
            .peers
            .keys()
            .filter(|a| &Self::person_of(a) == uid)
            .cloned()
            .collect();
        for a in &addrs {
            self.link_down(a);
            self.ports.transport.close(a);
        }
        self.repair_contact_keys(uid);
        // Only this friend's backoff: resetting everyone's re-dialed every offline friend at once, and with more than a
        // few of them the one being reset could miss the few dial slots.
        for (a, p) in &mut self.peers {
            if Self::person_of(a) == *uid {
                p.attempts = 0;
                p.last_attempt_at = 0;
            }
        }
        let now = self.now();
        self.invites.hellos.insert(
            uid.clone(),
            Hello {
                next_at: now,
                until: now + HELLO_FOR_MS,
                stored_at: 0,
            },
        );
        self.send_hellos();
        self.diag("link", "connection reset by the person", uid.as_str());
        Ok(())
    }

    pub fn remove_contact(&mut self, uid: &UserId) -> Result<(), ErrorCode> {
        self.require_live()?;
        if !self.contacts.contains_key(uid) {
            return Err(ErrorCode::UnknownContact);
        }
        if self.groups.as_ref().is_some_and(|g| {
            g.my_groups()
                .iter()
                .any(|s| s.members.contains_key(uid.as_str()))
        }) {
            return Err(ErrorCode::StillInGroup);
        }
        let conv = ConversationId::Direct(uid.clone());
        let mut ops = vec![
            StorageOp::Erase(EraseScope::Conversation(conv.clone())),
            StorageOp::DeleteContact(uid.clone()),
            Core::clear_draft_op(uid.as_str()),
        ];
        if let Some(op) = self.remove_chat_schedule_op(&conv)? {
            ops.push(op);
        }
        self.ports.storage.apply(&ops)?;
        self.forget_contact_devices(uid);
        self.forget_keys_of_person(uid);
        self.forget_person_state(uid);
        self.forget_owed_reads(uid);
        if self
            .cancel_chat_transfers(&ConversationId::Direct(uid.clone()))
            .is_err()
        {
            self.diag(
                "error",
                "removed friend's file checkpoint cleanup failed",
                "saved checkpoints may remain until cleanup succeeds",
            );
        }
        // They know our private inbox: move to a new one and tell everyone else.
        self.rotate_inbox();
        let addrs: Vec<UserId> = self
            .peers
            .keys()
            .filter(|a| &Self::person_of(a) == uid)
            .cloned()
            .collect();
        for a in addrs {
            self.link_down(&a);
            self.ports.transport.close(&a);
            self.peers.remove(&a);
        }
        self.contacts.remove(uid);
        let gone: Vec<_> = self
            .messages
            .iter()
            .filter(|(_, m)| m.conversation == ConversationId::Direct(uid.clone()))
            .map(|(id, _)| id.clone())
            .collect();
        self.forget_receipts(&gone);
        self.messages
            .retain(|m| m.conversation != ConversationId::Direct(uid.clone()));
        self.outbox
            .retain(|o| self.messages.contains_key(&o.message_id));
        self.invites.requests.remove(uid);
        self.hub
            .publish(EngineEvent::ContactRemoved { uid: uid.clone() });
        Ok(())
    }
}
