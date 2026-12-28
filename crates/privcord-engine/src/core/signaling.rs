//! Sealed messages between contacts over the signaling services, and over mutual contacts when there is no internet
//! (`engine.ts` "signaling" and "store-and-forward").
//!
//! A sealed message is encrypted to one contact and signed by us (`crypto::seal`). Three kinds of payload travel this way:
//! connection setup (`ready`, `offer`, `answer`: handed to the platform's WebRTC code through events), messages for a
//! friend who is offline (`msg`, kept on the relay only when the person turned store-and-forward on), and their receipts
//! (`ack`). Without any service, a sealed blob can be handed to up to two connected contacts, who pass it on to its
//! addressee (`relay_blob`, at most two hops).

use super::{Core, StorageOp};
use crate::{
    api::{EngineEvent, SignalMessage},
    error::ErrorCode,
};
use privcord_crypto::{
    group_coordinator::GroupFrame,
    seal::{inbox_mailbox, mailbox_for},
};
use privcord_domain::{
    blob::SealedBlob,
    link_policy::is_initiator,
    message::{DeliveryState, MessageKind},
    signaling::{PutKind, SeenSet},
    ConversationId, MessageId, UserId,
};
use serde_json::{json, Value};

const RELAY_TTL_SEC: u32 = 7 * 24 * 3600;
const LIVE_TTL_SEC: u32 = 120;
/// An offer older than the newest one we took, by less than this, is a replay (live signals last two minutes on a relay).
const OFFER_REPLAY_WINDOW_MS: i64 = 5 * 60_000;
/// How often a group message for a member we have no link to is handed again to the members we do have links to.
const MESH_RETRY_MS: i64 = 15_000;
/// A direct link gets this long to come up (the dial starts the moment the message is sent) before the message is also
/// handed to other members to pass on.
const MESH_AFTER_MS: i64 = 10_000;
/// Rounds of passing a message on before giving up on that route (direct delivery keeps retrying as always): about five
/// minutes for text, three tries for a file (each is the whole file again, through other people's links).
const MESH_MAX_ROUNDS_TEXT: u32 = 20;
const MESH_MAX_ROUNDS_FILE: u32 = 3;
/// How long a message handed to a relay waits for its receipt before it is posted again (the wait after the first post,
/// the second, and so on; after the last one the relay's copy has outlived its week).
const RELAY_REPOST_AFTER_MS: [i64; 8] = [
    60_000,
    5 * 60_000,
    30 * 60_000,
    2 * 3_600_000,
    6 * 3_600_000,
    6 * 3_600_000,
    6 * 3_600_000,
    6 * 3_600_000,
];

#[derive(Default)]
pub(super) struct SealedState {
    /// The mailboxes we listen on: the account's (with its key) and this device's (once the account has several).
    subscribed: Vec<String>,
    /// (message, recipient) pairs already handed to a signaling service, when last and how many times: until their receipt
    /// arrives the message is posted again after a growing wait (a post can be lost without anyone being told).
    relayed: std::collections::HashMap<(MessageId, UserId), (i64, usize)>,
    /// (message, member) pairs handed to other members to pass on, and when.
    /// (message, member) pairs handed to other members to pass on: when last, and how many rounds so far.
    meshed: std::collections::HashMap<(MessageId, UserId), (i64, u32)>,
    seen: SeenSet,
    /// The ids in `seen` are kept across restarts: a subscription now reaches back a week, so without this every start would
    /// hand the same stored messages over again.
    seen_loaded: bool,
    seen_dirty: bool,
    seen_saved_at: i64,
    /// Read receipts that could not be handed over yet (no link and no service): kept across restarts and tried again, so
    /// a message that was read never stays on one tick for the sender.
    owed_reads: Vec<(UserId, MessageId, i64)>,
    owed_loaded: bool,
    owed_try_at: i64,
    /// People not added yet whose blobs were left for later (their keys, or messages sent before we added them). Once one
    /// is added, our mailboxes are listened on afresh: an open relay connection asks only for what is newer than the
    /// newest item it gave, so without that those blobs would come again only after a restart.
    parked: std::collections::BTreeSet<UserId>,
}

/// Senders whose blobs wait for them to be added, kept at most (anyone can post to our public mailbox).
const MAX_PARKED: usize = 50;

const KV_SEEN: &str = "signaling.seen.v1";
const KV_OWED_READS: &str = "receipts.owed-reads.v1";
const OWED_RETRY_MS: i64 = 15_000;
const MAX_OWED_READS: usize = 500;
const SEEN_SAVE_EVERY_MS: i64 = 20_000;

impl SealedState {
    pub(super) fn reset_message_retry(&mut self, id: &MessageId) {
        self.relayed.retain(|(m, _), _| m != id);
        self.meshed.retain(|(m, _), _| m != id);
    }

    // Preserve elapsed retry time and attempt counts across a backward clock step.
    pub(super) fn adjust_retry_clock(&mut self, delta: i64) {
        for (at, _) in self.relayed.values_mut() {
            *at = at.saturating_sub(delta);
        }
        for (at, _) in self.meshed.values_mut() {
            *at = at.saturating_sub(delta);
        }
        self.owed_try_at = self.owed_try_at.saturating_sub(delta);
        self.seen_saved_at = self.seen_saved_at.saturating_sub(delta);
    }
}

impl Core {
    pub(super) fn inbound_transport(&self) -> privcord_domain::message::TransportKind {
        if self.relay_inbound {
            privcord_domain::message::TransportKind::Relay
        } else {
            privcord_domain::message::TransportKind::P2p
        }
    }

    /// The mailboxes sealed blobs for us arrive on: the account's (where an install holding its key answers; a linked
    /// device has its own and the account's is no use to it) and this device's, once the account has several devices.
    pub(super) fn own_mailboxes(&self) -> Vec<String> {
        let mut out = Vec::new();
        // Older generations stay listened to while a friend may not have heard of the new one yet: they still post there.
        let gens = self.inbox_generations_held();
        let inboxes = |a: &UserId| -> Vec<String> {
            gens.iter()
                .filter_map(|g| self.own_inbox_mailbox_gen(a, *g))
                .collect()
        };
        if let (Some(uid), true) = (&self.uid, self.identity.is_some()) {
            out.push(mailbox_for(uid.as_str()));
            out.extend(inboxes(uid));
        }
        if let Some(a) = self.own_address().filter(|a| Self::device_of(a).is_some()) {
            out.push(mailbox_for(a.as_str()));
            out.extend(inboxes(&a));
        }
        out
    }

    /// The private inbox of one of our addresses: a name made from that address's own key, handed only to friends (with
    /// our keys), so unlike [`mailbox_for`] nobody can work it out from our public id. It changes (generation) when a
    /// contact is removed.
    pub(super) fn own_inbox_mailbox(&self, addr: &UserId) -> Option<String> {
        self.own_inbox_mailbox_gen(addr, self.inbox_generation())
    }

    fn own_inbox_mailbox_gen(&self, addr: &UserId, gen: u32) -> Option<String> {
        let key = self.key_for_address(addr)?;
        let label = if gen == 0 {
            format!("inbox-v1|{addr}")
        } else {
            format!("inbox-v1|{addr}|g{gen}")
        };
        let secret = key.derive_secret(&label).ok()?;
        Some(inbox_mailbox(&secret[..]))
    }

    #[doc(hidden)]
    pub fn test_relay_retries_held(&self) -> usize {
        self.sealed.relayed.len()
    }

    /// Acknowledge a delivered message: over the link if it came over the link, sealed through the service if not.
    pub(super) fn send_ack(&mut self, peer: &UserId, id: &MessageId, at: i64) {
        if self.relay_inbound {
            let _ = self.put_sealed(
                peer,
                &json!({ "t": "ack", "id": id }),
                PutKind::Msg,
                RELAY_TTL_SEC,
            );
        } else if !self.send_secure(
            peer,
            &json!({ "v": privcord_domain::limits::PROTOCOL_VERSION, "kind": "ack", "messageId": id, "state": "DELIVERED", "at": at }),
        ) {
            // The link went away between the message and its receipt: through the service instead (the sender asks again
            // until it hears, and a repeat is answered again).
            let _ = self.put_sealed(
                peer,
                &json!({ "t": "ack", "id": id }),
                PutKind::Msg,
                RELAY_TTL_SEC,
            );
        }
    }

    /// Tell `peer` that we read `id`: over a link when one is up, otherwise sealed through the service. True once handed over.
    pub(super) fn send_read_receipt(&mut self, peer: &UserId, id: &MessageId, at: i64) -> bool {
        let mut sent = false;
        for addr in self.ready_addresses(peer) {
            sent |= self.send_secure(
                &addr,
                &json!({ "v": privcord_domain::limits::PROTOCOL_VERSION, "kind": "ack", "messageId": id, "state": "READ", "at": at }),
            );
        }
        if sent {
            return true;
        }
        // Through the service, to each of their devices (a device that was linked without the account key listens only on
        // its own address, so a receipt for the account alone would never reach it): the sender's device hears at once.
        let mut put = false;
        for addr in self.addresses_of(peer) {
            put |= self
                .put_sealed(
                    &addr,
                    &json!({ "t": "ack", "id": id, "state": "READ", "at": at }),
                    PutKind::Msg,
                    RELAY_TTL_SEC,
                )
                .is_ok();
        }
        put
    }

    /// Remember a read receipt that could not be sent, and try again later.
    pub(super) fn owe_read_receipt(&mut self, peer: &UserId, id: &MessageId, at: i64) {
        self.load_owed_reads();
        if self.sealed.owed_reads.len() >= MAX_OWED_READS {
            self.sealed.owed_reads.remove(0);
        }
        self.sealed.owed_reads.push((peer.clone(), id.clone(), at));
        self.save_owed_reads();
    }

    fn load_owed_reads(&mut self) {
        if self.sealed.owed_loaded {
            return;
        }
        self.sealed.owed_loaded = true;
        if let Ok(Some(bytes)) = self.ports.storage.kv(KV_OWED_READS) {
            if let Ok(rows) = serde_json::from_slice::<Vec<(String, String, i64)>>(&bytes) {
                self.sealed.owed_reads = rows
                    .into_iter()
                    .filter_map(|(p, m, at)| {
                        Some((UserId::new(p).ok()?, MessageId::new(m).ok()?, at))
                    })
                    .collect();
            }
        }
    }

    fn save_owed_reads(&mut self) {
        let rows: Vec<(&str, &str, i64)> = self
            .sealed
            .owed_reads
            .iter()
            .map(|(p, m, at)| (p.as_str(), m.as_str(), *at))
            .collect();
        if let Ok(value) = serde_json::to_vec(&rows) {
            let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                key: KV_OWED_READS.into(),
                value,
            }]);
        }
    }

    pub(super) fn forget_owed_reads(&mut self, peer: &UserId) {
        self.load_owed_reads();
        let before = self.sealed.owed_reads.len();
        self.sealed.owed_reads.retain(|(p, _, _)| p != peer);
        if self.sealed.owed_reads.len() != before {
            self.save_owed_reads();
        }
    }

    /// Try the read receipts that are still owed (every few seconds, while any are).
    fn tick_owed_reads(&mut self) {
        self.load_owed_reads();
        let now = self.now();
        if self.sealed.owed_reads.is_empty() || now < self.sealed.owed_try_at {
            return;
        }
        self.sealed.owed_try_at = now + OWED_RETRY_MS;
        let rows = std::mem::take(&mut self.sealed.owed_reads);
        let before = rows.len();
        let mut left = Vec::new();
        for (peer, id, at) in rows {
            // A single message may have been deleted locally or by another
            // device while we were offline. Never revive its receipt.
            if self.deleted.contains(&id)
                || !self.messages.meta(&id).is_some_and(|m| m.sender_id == peer)
            {
                continue;
            }
            if !self.send_read_receipt(&peer, &id, at) {
                left.push((peer, id, at));
            }
        }
        self.sealed.owed_reads = left;
        if self.sealed.owed_reads.len() != before {
            self.save_owed_reads();
        }
    }

    pub(super) fn seal_to(
        &mut self,
        peer: &UserId,
        payload: &Value,
    ) -> Result<SealedBlob, ErrorCode> {
        let (_, dh) = self
            .keys_of_address(peer)
            .ok_or(ErrorCode::UnknownContact)?;
        // v2 to one of their keys once we have them; v1 only before the first link (see core::keys).
        let mut payload = payload.clone();
        self.mark_devices(&mut payload);
        self.seal_for(peer, &payload, &dh)
    }

    /// Seal `payload` to a contact and send it: through signaling if it is up, else (for live signaling only) through
    /// mutual contacts.
    pub(super) fn put_sealed(
        &mut self,
        peer: &UserId,
        payload: &Value,
        kind: PutKind,
        ttl_sec: u32,
    ) -> Result<(), ErrorCode> {
        let blob = self.seal_to(peer, payload)?;
        // Their private inbox once they have told us (with their keys); until then the one made from their public id.
        let mailbox = self
            .keys_inbox_of(peer)
            .unwrap_or_else(|| mailbox_for(peer.as_str()));
        // Through a relay the sealed message goes inside an anonymous envelope when the friend's app opens one; the
        // mutual-contact path below hands over the sealed message itself, over an encrypted link.
        let wire = self.wire_for_relay(peer, &blob);
        let sent = self.ports.transport.signal_available()
            && self
                .ports
                .transport
                .signal_put(&mailbox, &wire, kind, ttl_sec)
                .is_ok();
        // Connection setup and receipts can also go through mutual contacts; messages do that only on purpose
        // (`tick_group_mesh`), never as a side effect of the service being down.
        let small =
            matches!(kind, PutKind::Sig) || payload.get("t").and_then(Value::as_str) == Some("ack");
        let ok = sent || (small && self.forward_via(peer, &blob));
        let t = payload
            .get("t")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_owned();
        self.diag(
            "relay",
            if ok { "posted" } else { "post failed" },
            &format!("t={t} to={peer} box={mailbox} kind={kind:?} relay={sent}"),
        );
        if ok {
            Ok(())
        } else {
            Err(ErrorCode::NoRoute)
        }
    }

    /// Ask up to two connected contacts to hand a sealed blob to `to` (signaling without the internet).
    fn forward_via(&mut self, to: &UserId, blob: &SealedBlob) -> bool {
        let candidates: Vec<UserId> = self
            .peers
            .iter()
            .filter(|(u, p)| *u != to && p.ready())
            .map(|(u, _)| u.clone())
            .collect();
        let frame = GroupFrame::RelayBlob {
            blob: Box::new(blob.clone()),
            hops: 1,
        }
        .to_value();
        let mut n = 0;
        for c in candidates {
            if self.send_secure(&c, &frame) {
                n += 1;
            }
            if n >= 2 {
                break;
            }
        }
        n > 0
    }

    /// Tell a contact how to reach us (`ready`), or hand over a connection offer or answer. The platform makes the
    /// session description; the engine seals it and finds a way to deliver it.
    pub fn send_signal(&mut self, peer: &UserId, message: &SignalMessage) -> Result<(), ErrorCode> {
        let kind = match message {
            SignalMessage::Ready => "Ready",
            SignalMessage::Offer(_) => "Offer",
            SignalMessage::Answer(_) => "Answer",
            SignalMessage::RenegotiateOffer(_) => "RenegotiateOffer",
            SignalMessage::RenegotiateAnswer(_) => "RenegotiateAnswer",
        };
        self.diag(
            "link",
            "connection setup sent",
            &format!("peer={peer} kind={kind}"),
        );
        self.require_live()?;
        let now = self.now();
        let payload = match message {
            SignalMessage::Ready => json!({ "t": "ready" }),
            SignalMessage::Offer(sdp) => {
                // Each offer gets an id; the answer echoes it, so an answer to an older offer (replayed by a relay, or
                // crossing a newer one) is never applied to the connection we are opening now.
                let mut raw = [0u8; 8];
                self.ports.entropy.fill(&mut raw)?;
                let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
                let link = self
                    .peers
                    .entry(peer.clone())
                    .or_insert_with(super::Peer::offline);
                link.offer_out = Some(id.clone());
                // The receiver orders attempts by this field. Rapid retries can share
                // a millisecond and a network time correction can move it backwards.
                link.offer_out_at = now.max(link.offer_out_at.saturating_add(1));
                json!({ "t": "offer", "sdp": sdp, "o": id, "at": link.offer_out_at })
            }
            SignalMessage::Answer(sdp) => {
                match self.peers.get(peer).and_then(|p| p.offer_in.clone()) {
                    Some(id) => json!({ "t": "answer", "sdp": sdp, "o": id }),
                    None => json!({ "t": "answer", "sdp": sdp }),
                }
            }
            SignalMessage::RenegotiateOffer(sdp) => {
                // Linked play: like an offer, but on the connection that is
                // already up. Its id bookkeeping is kept apart (roffer_*), so
                // a renegotiation never disturbs connection setup.
                let mut raw = [0u8; 8];
                self.ports.entropy.fill(&mut raw)?;
                let id: String = raw.iter().map(|b| format!("{b:02x}")).collect();
                let link = self
                    .peers
                    .entry(peer.clone())
                    .or_insert_with(super::Peer::offline);
                link.roffer_out = Some(id.clone());
                link.roffer_out_at = now.max(link.roffer_out_at.saturating_add(1));
                json!({ "t": "roffer", "sdp": sdp, "o": id, "at": link.roffer_out_at })
            }
            SignalMessage::RenegotiateAnswer(sdp) => {
                match self.peers.get(peer).and_then(|p| p.roffer_in.clone()) {
                    Some(id) => json!({ "t": "roanswer", "sdp": sdp, "o": id }),
                    None => json!({ "t": "roanswer", "sdp": sdp }),
                }
            }
        };
        if matches!(message, SignalMessage::RenegotiateOffer(_)) {
            self.game_roffer_sent(peer);
        }
        self.put_sealed(peer, &payload, PutKind::Sig, LIVE_TTL_SEC)
    }

    pub(super) fn on_relay_blob(&mut self, from: &UserId, frame: &Value) {
        let Some(GroupFrame::RelayBlob { blob, hops }) = GroupFrame::parse(frame) else {
            return;
        };
        if self.is_own_address(&blob.to) {
            self.handle_own_blob(*blob);
            return;
        }
        let Ok(target) = UserId::new(blob.to.as_str()) else {
            return;
        };
        if hops < 2 && &target != from && self.peers.get(&target).is_some_and(super::Peer::ready) {
            let next = GroupFrame::RelayBlob {
                blob,
                hops: hops + 1,
            }
            .to_value();
            self.send_secure(&target, &next);
        }
    }

    /// Loads the blobs already handled (once), and saves them when they changed (at most every few seconds).
    fn persist_seen(&mut self) {
        if !self.sealed.seen_loaded {
            self.sealed.seen_loaded = true;
            if let Ok(Some(bytes)) = self.ports.storage.kv(KV_SEEN) {
                if let Ok(ids) = serde_json::from_slice::<Vec<String>>(&bytes) {
                    self.sealed.seen.restore(ids);
                }
            }
        }
        let now = self.now();
        if self.sealed.seen_dirty && now - self.sealed.seen_saved_at >= SEEN_SAVE_EVERY_MS {
            self.sealed.seen_dirty = false;
            self.sealed.seen_saved_at = now;
            if let Ok(value) = serde_json::to_vec(&self.sealed.seen.ids()) {
                let _ = self.ports.storage.apply(&[StorageOp::SetKv {
                    key: KV_SEEN.into(),
                    value,
                }]);
            }
        }
    }

    /// A blob on our own mailbox (from the service, or handed over by a contact).
    pub(super) fn handle_own_blob(&mut self, blob: SealedBlob) {
        // The ids are loaded before the first blob is looked at (a blob can arrive before the first tick).
        if !self.sealed.seen_loaded {
            self.persist_seen();
        }
        let replay = privcord_crypto::seal::replay_id(&blob);
        if !self.sealed.seen.first_time(&replay) {
            self.diag("relay", "message seen before, dropped", blob.from.as_str());
            return;
        }
        self.sealed.seen_dirty = true;
        let (Ok(person), Ok(own)) = (
            UserId::new(blob.from.as_str()),
            UserId::new(blob.to.as_str()),
        ) else {
            return;
        };
        if !self.is_own_address(own.as_str()) {
            self.diag(
                "relay",
                "message for an address that is not ours",
                own.as_str(),
            );
            return;
        }
        let Some(keys) = self.contact_keys(&person) else {
            // Not a contact: the only thing a stranger may send is a friend request after adding us from our card.
            if self.uid.as_ref() == Some(&own) {
                self.diag(
                    "invite",
                    "message from someone not added yet",
                    person.as_str(),
                );
                // Anything that is not a valid hello (their messages or keys, sent before we added them) is not
                // remembered as seen: once we add them, the relay's next hand-over delivers it instead of it being
                // dropped as "seen before" for good.
                if !self.on_friend_request(&blob) {
                    self.sealed.seen.forget(&replay);
                    self.forget_seen_blob(&replay);
                    if self.sealed.parked.len() < MAX_PARKED {
                        self.sealed.parked.insert(person);
                    }
                }
            } else {
                self.diag(
                    "relay",
                    "message from a stranger to another address of ours",
                    person.as_str(),
                );
            }
            return;
        };
        let Some((Value::Object(payload), from)) = self.open_from_contact(&blob, &keys) else {
            // Perhaps their keys or device list have not reached us yet: when the relay hands it over again (every
            // reconnect gives back a week), it gets another try instead of being dropped as "seen before" for good.
            self.sealed.seen.forget(&replay);
            self.forget_seen_blob(&replay);
            self.diag(
                "relay",
                "message from a friend could not be opened or its signature did not match",
                person.as_str(),
            );
            return;
        };
        if !self.known_address(&from) {
            self.sealed.seen.forget(&replay);
            self.forget_seen_blob(&replay);
            self.diag(
                "relay",
                "message from an address not in their device list",
                from.as_str(),
            );
            return;
        }
        // An invitation receipt proves delivery only. It cannot select a route for later traffic.
        if payload.get("t").and_then(Value::as_str) == Some("invite_received") {
            if let Some(iv) = payload.get("iv").and_then(Value::as_str) {
                self.invite_received(&Self::person_of(&from), iv);
            }
            return;
        }
        self.note_devices(&from, &Value::Object(payload.clone()));
        // From another device of ours: only connection setup and keys (sync and files have their own paths).
        if self.is_own_person(&from)
            && !matches!(
                payload.get("t").and_then(Value::as_str),
                Some("ready" | "offer" | "answer" | "keys")
            )
        {
            return;
        }
        // They reached us at `own`: that is who we are on this route.
        self.peers
            .entry(from.clone())
            .or_insert_with(super::Peer::offline)
            .as_me = Some(own.clone());
        let text = |k: &str| payload.get(k).and_then(Value::as_str);
        let kind = text("t").unwrap_or("?").to_owned();
        if blob.v == 1 && matches!(kind.as_str(), "keys" | "hello") {
            self.keys_recovery_requested(&from);
        }
        self.diag("relay", "received", &format!("t={kind} from={from}"));
        match text("t") {
            Some("chat_request") => {
                if let Some(card) = text("card") {
                    self.on_chat_request(&Self::person_of(&from), card);
                }
            }
            Some("chat_accept") => {
                if let Some(card) = text("card") {
                    self.on_chat_accept(&Self::person_of(&from), card);
                }
            }
            Some("ready") => {
                // They are online and waiting: if we dial, do it now.
                self.reset_dial_backoff(Some(&from));
                self.hub.publish(EngineEvent::SignalReceived {
                    peer: from,
                    message: SignalMessage::Ready,
                });
            }
            Some("offer") => {
                let Some(sdp) = text("sdp") else { return };
                if is_initiator(own.as_str(), from.as_str()) {
                    return;
                }
                let now = self.now();
                // Their own clock, compared only with their own earlier offers: a relay replaying the last minutes after
                // a reconnect must not make us answer an offer they have already given up on.
                let at = payload.get("at").and_then(Value::as_i64);
                let peer = self
                    .peers
                    .entry(from.clone())
                    .or_insert_with(super::Peer::offline);
                if let Some(at) = at {
                    // A relay replays an offer within its two-minute life: only a slightly older one is a replay. A
                    // device whose clock was corrected backwards (it started with a wrong time) is heard again.
                    if at < peer.offer_in_at && peer.offer_in_at - at < OFFER_REPLAY_WINDOW_MS {
                        return;
                    }
                    peer.offer_in_at = at;
                }
                if peer.ready() {
                    // We think the link is up. If it is still talking, this offer is stale; if it went quiet, they lost
                    // it before we noticed: drop it now and take the new one instead of waiting for our own timeout.
                    if peer.liveness.quiet_for(now)
                        < privcord_domain::link_policy::OFFER_REPLACES_QUIET_LINK_MS
                    {
                        return;
                    }
                    self.ports.transport.close(&from);
                    self.link_down(&from);
                }
                if let Some(p) = self.peers.get_mut(&from) {
                    p.offer_in = text("o").map(str::to_owned);
                }
                self.hub.publish(EngineEvent::SignalReceived {
                    peer: from,
                    message: SignalMessage::Offer(sdp.to_owned()),
                });
            }
            Some("answer") => {
                // Only an answer to the offer we are waiting on counts, and only once: one naming another offer, none,
                // or arriving when nothing is pending (a relay replaying an old answer) is ignored.
                let waiting = self.peers.get(&from).and_then(|p| p.offer_out.as_deref());
                if text("o").is_none() || text("o") != waiting {
                    return;
                }
                if let (true, Some(sdp)) = (is_initiator(own.as_str(), from.as_str()), text("sdp"))
                {
                    if let Some(p) = self.peers.get_mut(&from) {
                        p.offer_out = None;
                    }
                    self.hub.publish(EngineEvent::SignalReceived {
                        peer: from,
                        message: SignalMessage::Answer(sdp.to_owned()),
                    });
                }
            }
            Some("roffer") => {
                // Linked play: the initiator renegotiates the connection that
                // is already up to add the game channels. Accepted only from
                // the initiator, only with negotiated game support, and only
                // on a ready (PQ-established) link — unlike a first offer, a
                // busy talking link is exactly what this expects.
                let Some(sdp) = text("sdp") else { return };
                if is_initiator(own.as_str(), from.as_str()) {
                    return;
                }
                let Some(peer) = self.peers.get(&from) else {
                    return;
                };
                if peer.game_caps.is_none() || !peer.ready() {
                    return;
                }
                let at = payload.get("at").and_then(Value::as_i64);
                if let (Some(at), prev) = (at, peer.roffer_in_at) {
                    if at < prev && prev - at < OFFER_REPLAY_WINDOW_MS {
                        return;
                    }
                }
                if let Some(p) = self.peers.get_mut(&from) {
                    p.roffer_in = text("o").map(str::to_owned);
                    if let Some(at) = at {
                        p.roffer_in_at = at;
                    }
                }
                self.game_roffer_received(&from);
                self.hub.publish(EngineEvent::SignalReceived {
                    peer: from,
                    message: SignalMessage::RenegotiateOffer(sdp.to_owned()),
                });
            }
            Some("roanswer") => {
                // Only an answer to the renegotiation offer we are waiting on.
                let waiting = self.peers.get(&from).and_then(|p| p.roffer_out.as_deref());
                if text("o").is_none() || text("o") != waiting {
                    return;
                }
                if let (true, Some(sdp)) = (is_initiator(own.as_str(), from.as_str()), text("sdp"))
                {
                    if let Some(p) = self.peers.get_mut(&from) {
                        p.roffer_out = None;
                    }
                    self.hub.publish(EngineEvent::SignalReceived {
                        peer: from,
                        message: SignalMessage::RenegotiateAnswer(sdp.to_owned()),
                    });
                }
            }
            Some("msg") => {
                let (Some(id), Some(body), Some(at)) = (
                    text("id"),
                    text("text"),
                    payload.get("at").and_then(Value::as_i64),
                ) else {
                    return;
                };
                let mut frame = match text("g") {
                    Some(g) => {
                        json!({ "v": 1, "kind": "gmsg", "groupId": g, "messageId": id, "text": body, "clientCreatedAt": at })
                    }
                    None => {
                        json!({ "v": 1, "kind": "message", "messageId": id, "clientMessageId": id, "senderId": person.as_str(), "text": body, "clientCreatedAt": at })
                    }
                };
                // The quoted message, when it is a reply (older apps send none): a malformed one is dropped, not the message.
                if let (Some(r), Some(o)) = (
                    payload
                        .get("r")
                        .and_then(privcord_domain::message::ReplyRef::from_value),
                    frame.as_object_mut(),
                ) {
                    o.insert("replyTo".into(), json!(r));
                }
                self.relay_inbound = true;
                if text("g").is_some() {
                    self.on_group_message(&from, &frame);
                } else {
                    self.on_message(&from, &frame);
                }
                self.relay_inbound = false;
            }
            Some("frame") => {
                // A group file passed on by other members: handled exactly as if it came over a link from the sender.
                // Only group file frames are accepted this way.
                let Some(f) = payload.get("f") else { return };
                match f.get("kind").and_then(Value::as_str) {
                    Some("file_offer") if f.get("groupId").is_some_and(|g| !g.is_null()) => {
                        // A retry while the first copy is still arriving: keep the transfer we have.
                        let arriving = privcord_domain::files::FileOffer::from_frame(f)
                            .is_some_and(|o| {
                                self.peers
                                    .get(&from)
                                    .is_some_and(|p| p.files.next_index(&o.message_id).is_some())
                            });
                        if arriving {
                            return;
                        }
                        self.peers
                            .entry(from.clone())
                            .or_insert_with(super::Peer::offline);
                        self.relay_inbound = true;
                        self.on_file_offer(&from, f);
                        self.relay_inbound = false;
                    }
                    Some("file_chunk") => {
                        let Some(chunk) = privcord_domain::files::FileChunk::from_frame(f) else {
                            return;
                        };
                        // Only the chunk the transfer needs next goes in: the second helper's copy of one we have, or one
                        // from an earlier attempt that overtook, is skipped rather than spoiling the transfer.
                        let next = self
                            .peers
                            .get(&from)
                            .and_then(|p| p.files.next_index(&chunk.message_id));
                        if next != Some(chunk.index) {
                            return;
                        }
                        self.relay_inbound = true;
                        self.on_file_chunk(&from, f);
                        self.relay_inbound = false;
                    }
                    _ => {}
                }
            }
            Some("social") => {
                if let Some(f) = payload.get("f") {
                    self.on_relayed_social(&from, f);
                }
            }
            Some("devices") => self.on_device_notice(&from, &Value::Object(payload.clone())),
            Some("profile") => self.on_profile_notice(&from, &Value::Object(payload.clone())),
            Some("keys") => self.take_keys(&from, &Value::Object(payload.clone())),
            Some("ack") => {
                if let Some(id) = text("id") {
                    let state = if text("state") == Some("READ") {
                        "READ"
                    } else {
                        "DELIVERED"
                    };
                    self.on_ack(&from, &json!({ "messageId": id, "state": state }));
                }
            }
            _ => {}
        }
    }

    /// Group members who are not linked to each other (they never verified each other, or one cannot reach the other)
    /// still get each other's messages: a group message still waiting for a member we have no link to is sealed to that
    /// member and handed to up to two members we are linked to, who pass it on (`relay_blob`). Only the addressee can
    /// open it; their receipt comes back the same way (or through the service), and the message then counts as
    /// delivered to them like any other.
    pub(super) fn tick_group_mesh(&mut self) {
        let Some(uid) = self.uid.clone() else { return };
        let now = self.now();
        if !self.peers.values().any(super::Peer::ready) {
            return;
        }
        let due: Vec<_> = self
            .outbox
            .iter()
            .filter(|o| {
                !o.expired(now)
                    && !self.person_ready(&o.recipient)
                    && self
                        .sealed
                        .meshed
                        .get(&(o.message_id.clone(), o.recipient.clone()))
                        .is_none_or(|(at, _)| now - at >= MESH_RETRY_MS)
            })
            .cloned()
            .collect();
        for entry in due {
            if !self.outbox_recipient_allowed(&entry.message_id, &entry.recipient) {
                continue;
            }
            let Some(row) = self.messages.meta(&entry.message_id) else {
                continue;
            };
            let ConversationId::Group(g) = &row.conversation else {
                continue;
            };
            if row.sender_id != uid || now - row.client_created_at < MESH_AFTER_MS {
                continue;
            }
            let key = (entry.message_id.clone(), entry.recipient.clone());
            let (last, rounds) = self.sealed.meshed.get(&key).copied().unwrap_or((0, 0));
            let is_text = row.kind == MessageKind::Text;
            let max = if is_text {
                MESH_MAX_ROUNDS_TEXT
            } else {
                MESH_MAX_ROUNDS_FILE
            };
            if rounds >= max || (!is_text && rounds > 0 && now - last < super::FILE_RETRY_AFTER_MS)
            {
                continue;
            }
            // Helpers: members of this same group we are linked to (the ones likely linked to the member too).
            let helpers: Vec<UserId> = self
                .groups
                .as_ref()
                .map(|c| c.recipients(g.as_str()))
                .unwrap_or_default()
                .iter()
                .filter_map(|u| UserId::new(u.as_str()).ok())
                .filter(|u| *u != entry.recipient)
                .filter_map(|u| self.ready_addresses(&u).into_iter().next())
                .take(2)
                .collect();
            if helpers.is_empty() {
                continue;
            }
            let payloads: Vec<Value> = if is_text {
                // The text is read here, for the moment it is sent (it is sealed in memory the rest of the time).
                let Some(whole) = self.message(&entry.message_id) else {
                    continue;
                };
                let mut payload = json!({ "t": "msg", "id": whole.message.message_id, "text": whole.message.text,
                    "at": whole.message.client_created_at, "g": g.as_str() });
                if let (Some(r), Some(o)) = (&whole.message.reply_to, payload.as_object_mut()) {
                    o.insert("r".into(), json!(r));
                }
                vec![payload]
            } else {
                // A file (voice note, photo, anything): its offer and every chunk, each sealed to the member, in order.
                // Both helpers get the same sealed copies; the member keeps the first of each and skips repeats.
                // Handed on member to member as one sealed blob per frame: only files of the size older versions took.
                if self.file_blocked(&entry.message_id) {
                    continue;
                }
                let fits = self
                    .ports
                    .storage
                    .file_info(&entry.message_id)
                    .ok()
                    .flatten()
                    .is_some_and(|i| {
                        i.size <= privcord_domain::limits::LEGACY_MAX_FILE_BYTES as u64
                    });
                if !fits {
                    continue;
                }
                let Some(frames) = self.outbox_frames(&entry.message_id) else {
                    continue;
                };
                frames
                    .into_iter()
                    .map(|f| json!({ "t": "frame", "f": f }))
                    .collect()
            };
            let mut targets = self.addresses_of(&entry.recipient);
            targets.retain(|addr| self.can_seal_content(addr));
            if targets.is_empty()
                || (entry.can_cancel_group_send
                    && self.begin_group_dispatch(&entry.message_id).is_err())
            {
                continue;
            }
            let mut sent = true;
            'payloads: for payload in payloads {
                for target in &targets {
                    let Ok(blob) = self.seal_to(target, &payload) else {
                        sent = false;
                        break 'payloads;
                    };
                    let frame = GroupFrame::RelayBlob {
                        blob: Box::new(blob),
                        hops: 1,
                    }
                    .to_value();
                    let mut any = false;
                    for h in &helpers {
                        any |= self.send_secure(h, &frame);
                    }
                    if !any {
                        sent = false;
                        break 'payloads;
                    }
                }
            }
            if sent {
                self.sealed.meshed.insert(key, (now, rounds + 1));
            }
        }
        let outbox = &self.outbox;
        self.sealed.meshed.retain(|(m, r), _| {
            outbox
                .iter()
                .any(|o| &o.message_id == m && &o.recipient == r)
        });
    }

    /// Listen on our own mailbox once signaling is up, and (only with store-and-forward on) put messages for friends who
    /// are offline on the relay.
    pub(super) fn tick_sealed(&mut self) {
        self.persist_seen();
        self.tick_owed_reads();
        let available = self.ports.transport.signal_available();
        if !available {
            for m in self.sealed.subscribed.drain(..) {
                self.ports.transport.signal_unsubscribe(&m);
            }
            return;
        }
        let Some(uid) = self.uid.clone() else {
            return;
        };
        // Transports can retain subscriptions across reconnects. Release expired
        // generations before requesting new slots on a capacity-limited relay.
        let wanted = self.own_mailboxes();
        self.sealed.subscribed.retain(|m| {
            let keep = wanted.contains(m);
            if !keep {
                self.ports.transport.signal_unsubscribe(m);
            }
            keep
        });
        // Someone whose blobs were left for later has been added: ask the relays for the week again (handled ones are
        // dropped as seen).
        let before = self.sealed.parked.len();
        let contacts = &self.contacts;
        self.sealed.parked.retain(|p| !contacts.contains_key(p));
        if self.sealed.parked.len() != before {
            for m in std::mem::take(&mut self.sealed.subscribed) {
                self.ports.transport.signal_unsubscribe(&m);
            }
        }
        for m in wanted {
            if !self.sealed.subscribed.contains(&m) {
                if self.ports.transport.signal_subscribe(&m).is_ok() {
                    self.diag("relay", "listening", &format!("box={m}"));
                    self.sealed.subscribed.push(m);
                } else {
                    self.diag("relay", "could not listen", &format!("box={m}"));
                }
            }
        }
        if !matches!(self.ports.storage.kv(super::invites::KV_STORE_FORWARD), Ok(Some(v)) if v == b"1")
        {
            return;
        }
        // Delivered (or no longer owed): its repost schedule goes too.
        let owed: std::collections::HashSet<(&MessageId, &UserId)> = self
            .outbox
            .iter()
            .map(|o| (&o.message_id, &o.recipient))
            .collect();
        self.sealed
            .relayed
            .retain(|(m, r), _| owed.contains(&(m, r)));
        let now = self.now();
        let due: Vec<_> = self
            .outbox
            .iter()
            .filter(|o| {
                !o.expired(now)
                    && !self.person_ready(&o.recipient)
                    && match self
                        .sealed
                        .relayed
                        .get(&(o.message_id.clone(), o.recipient.clone()))
                    {
                        None => true,
                        // After the list runs out, keep posting at its last interval: a friend offline for
                        // longer than the relay keeps a copy still gets the message.
                        Some((at, tries)) => RELAY_REPOST_AFTER_MS
                            .get(tries.saturating_sub(1))
                            .or(RELAY_REPOST_AFTER_MS.last())
                            .is_some_and(|wait| now - at >= *wait),
                    }
            })
            .cloned()
            .collect();
        for entry in due {
            if !self.outbox_recipient_allowed(&entry.message_id, &entry.recipient) {
                continue;
            }
            let Some(row) = self.message(&entry.message_id) else {
                continue;
            };
            if row.message.kind != MessageKind::Text || row.message.sender_id != uid {
                continue;
            }
            let ttl = entry.expires_at_ms.map_or(RELAY_TTL_SEC, |deadline| {
                let seconds = deadline.saturating_sub(now) / 1_000;
                u32::try_from(seconds.clamp(0, i64::from(RELAY_TTL_SEC))).unwrap_or_default()
            });
            if ttl == 0 {
                continue;
            }
            let mut payload = json!({ "t": "msg", "id": row.message.message_id, "text": row.message.text, "at": row.message.client_created_at });
            if let (ConversationId::Group(g), Some(o)) =
                (&row.conversation, payload.as_object_mut())
            {
                o.insert("g".into(), json!(g.as_str()));
            }
            if let (Some(r), Some(o)) = (&row.message.reply_to, payload.as_object_mut()) {
                o.insert("r".into(), json!(r));
            }
            let was_queued = row.message.delivery_state == DeliveryState::Queued;
            let key = (entry.message_id.clone(), entry.recipient.clone());
            let tries = self.sealed.relayed.get(&key).map_or(0, |(_, t)| *t);
            let mut targets = self.addresses_of(&entry.recipient);
            targets.retain(|addr| self.can_seal_content(addr));
            if targets.is_empty()
                || (entry.can_cancel_group_send
                    && self.begin_group_dispatch(&entry.message_id).is_err())
            {
                continue;
            }
            let kept = self.sealed.relayed.insert(key.clone(), (now, tries + 1));
            // A copy for each of their devices: the first receipt from any of them counts.
            let mut put = false;
            for addr in targets {
                put |= self.put_sealed(&addr, &payload, PutKind::Msg, ttl).is_ok();
            }
            self.diag(
                "relay",
                if put {
                    "message handed to the relay"
                } else {
                    "message not handed to the relay"
                },
                &format!(
                    "msg={} to={} try={}",
                    entry.message_id,
                    entry.recipient,
                    tries + 1
                ),
            );
            if !put {
                // Not handed over at all: as if never tried.
                match kept {
                    Some(before) => self.sealed.relayed.insert(key, before),
                    None => self.sealed.relayed.remove(&key),
                };
                continue;
            }
            if was_queued
                && self
                    .ports
                    .storage
                    .apply(&[StorageOp::SetDelivery {
                        id: entry.message_id.clone(),
                        state: DeliveryState::Sent,
                        read_at: None,
                    }])
                    .is_ok()
            {
                self.messages
                    .set_delivery(&entry.message_id, DeliveryState::Sent, None);
                self.hub.publish(EngineEvent::MessageStatusChanged {
                    message_id: entry.message_id,
                    status: DeliveryState::Sent,
                });
            }
        }
    }
}
