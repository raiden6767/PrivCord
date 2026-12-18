//! Signaling for every mailbox over **one connection per relay**.
//!
//! The older clients (`hub`, `relay`, `nostr`) listen on a single mailbox each, so an install with ten mailboxes opened
//! thirty sockets (ten per relay) and could run into a relay's connection limit. This keeps one link per URL, however many
//! mailboxes are listened on, and does everything the platform used to do in its own copy: reconnect with backoff, ask
//! again for what was missed, notice a silent link, publish to every relay and report one answer, and drop copies.
//!
//! Nothing here opens a socket or reads a clock. The adapter owns the WebSockets and reports what happened
//! (`socket_opened`, `socket_message`, `socket_closed`, `socket_alive`, `tick`); it carries out the [`Action`]s that come
//! back. That is all the platform has to be.

use super::{Action, PutRequest, PUT_TIMEOUT_MS};
use privcord_crypto::{
    kdf::sha256_hex,
    nostr::{accept_relay_message, event_frame, make_event, NOSTR_LOOKBACK_SECS},
    rng::Entropy,
    seal::replay_id,
    CryptoError,
};
use privcord_domain::{
    blob::SealedBlob,
    signaling::{relay, socket_backoff_ms, PutKind, SeenSet, SignalingStatus},
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// A link that has said nothing for this long (not even to a ping) is dead, whatever the OS thinks.
pub const DEAD_AFTER_MS: i64 = 55_000;
/// How often the adapter is asked to ping an open link.
pub const PING_EVERY_MS: i64 = 20_000;
/// A relay that holds more subscriptions than this on one connection refuses the rest; stay under the smallest limit seen.
pub const MAX_MAILBOXES: usize = 20;
/// A link must stay open this long before its next failure counts as a fresh start (a server that accepts the socket and
/// drops it at once, or a full one, must not be asked again every second).
pub const STABLE_AFTER_MS: i64 = 20_000;
/// Wait after a relay refused our login (HTTP 401/403): the token is wrong or revoked, asking again soon only adds load.
pub const REFUSED_LOGIN_WAIT_MS: i64 = 300_000;
/// Wait after a relay said it is busy (HTTP 429/503).
pub const BUSY_WAIT_MS: i64 = 60_000;
/// The first wait before a refused subscription is asked for again; it doubles up to [`SUB_RETRY_MAX_MS`].
const CONNECT_TIMEOUT_MS: i64 = 30_000;
const SUB_RETRY_BASE_MS: i64 = 2_000;
const SUB_RETRY_MAX_MS: i64 = 30_000;
/// A relay that says it holds as many subscriptions as it will on one connection is not going to change its mind in seconds
/// (it is a setting): ask again only rarely.
const SUB_LIMIT_WAIT_MS: i64 = 300_000;
/// A reconnect asks for what is newer than the newest item seen, minus this much: the relay stamps items with its own clock,
/// which can step back or order two near-simultaneous puts the other way round. What is received twice is dropped by id.
const CURSOR_SLACK_MS: i64 = 5_000;

/// Which relays to use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MuxConfig {
    /// Public Nostr relays (`wss://…`).
    pub nostr: Vec<String>,
    /// PrivCord relays (`ws://…` or `wss://…`, with `?token=` when the relay wants one).
    pub relays: Vec<String>,
}

/// News for the owner of the mux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MuxEvent {
    /// A blob that arrived for `mailbox`, with the service's id for it (used to remove it).
    Blob {
        mailbox: String,
        blob: Box<SealedBlob>,
        id: String,
    },
    /// A put was taken by at least one relay.
    PutOk { put_id: String },
    /// No relay took a put.
    PutFailed { put_id: String, reason: String },
}

/// What a call returns: sockets to drive, and news.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MuxOut {
    pub actions: Vec<Action>,
    pub events: Vec<MuxEvent>,
}

impl MuxOut {
    fn extend(&mut self, other: Self) {
        self.actions.extend(other.actions);
        self.events.extend(other.events);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Nostr,
    Relay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Down,
    Connecting,
    Open,
}

#[derive(Debug)]
struct Link {
    url: String,
    kind: Kind,
    state: State,
    attempt: u32,
    retry_at: Option<i64>,
    refused_until: Option<i64>,
    last_rx: i64,
    last_ping: i64,
    opened_at: i64,
    requested: BTreeSet<String>,
    /// Mailboxes the relay refused: when to ask again (`None` once asked) and how many refusals so far.
    sub_retry: BTreeMap<String, (Option<i64>, u32)>,
    /// Per mailbox: the relay time of the newest item that is safely in hand (a reconnect asks only for what is newer).
    cursor: BTreeMap<String, i64>,
    /// Mailboxes whose stored items are still arriving (the relay has not yet said "ok"), with the newest time seen so far.
    /// Items before that "ok" are not trusted as a position: live ones can overtake older stored ones.
    replaying: BTreeMap<String, i64>,
}

#[derive(Debug)]
struct Sub {
    /// The id this mailbox's subscription has on Nostr relays.
    sub_id: String,
    /// Shared by all links for this mailbox. Catch-up can replay the retained queue.
    blobs_seen: SeenSet,
}

/// Where one put stands: the relays still to answer, and whether any took it.
#[derive(Debug)]
struct Put {
    awaiting: BTreeSet<String>,
    nostr_id: Option<String>,
    kind: PutKind,
    done: bool,
    first_failure: Option<String>,
    deadline: i64,
}

#[derive(Debug)]
pub struct SignalingMux {
    links: Vec<Link>,
    subs: BTreeMap<String, Sub>,
    waiting_subs: VecDeque<String>,
    sub_to_mailbox: BTreeMap<String, String>,
    /// Nostr event ids, so a relay that sends one twice (or two that both hold it) counts once.
    events_seen: SeenSet,
    nostr_puts: BTreeMap<String, String>,
    puts: BTreeMap<String, Put>,
    stopped: bool,
    ping_every_ms: i64,
    dead_after_ms: i64,
    cursor_slack_ms: i64,
}

impl SignalingMux {
    pub fn new(config: &MuxConfig) -> Self {
        let mut links = Vec::new();
        let mut add = |urls: &[String], kind: Kind| {
            for url in urls {
                if !links.iter().any(|l: &Link| l.url == *url) {
                    links.push(Link {
                        url: url.clone(),
                        kind,
                        state: State::Down,
                        attempt: 0,
                        retry_at: None,
                        refused_until: None,
                        last_rx: 0,
                        last_ping: 0,
                        opened_at: 0,
                        requested: BTreeSet::new(),
                        sub_retry: BTreeMap::new(),
                        cursor: BTreeMap::new(),
                        replaying: BTreeMap::new(),
                    });
                }
            }
        };
        add(&config.relays, Kind::Relay);
        add(&config.nostr, Kind::Nostr);
        Self {
            links,
            subs: BTreeMap::new(),
            waiting_subs: VecDeque::new(),
            sub_to_mailbox: BTreeMap::new(),
            events_seen: SeenSet::default(),
            nostr_puts: BTreeMap::new(),
            puts: BTreeMap::new(),
            stopped: false,
            ping_every_ms: PING_EVERY_MS,
            dead_after_ms: DEAD_AFTER_MS,
            cursor_slack_ms: CURSOR_SLACK_MS,
        }
    }

    /// How far before the newest item seen a reconnect asks again (for a relay whose clock is steadier than usual, and for
    /// tests that cannot wait seconds between items).
    #[must_use]
    pub fn with_cursor_slack(mut self, ms: i64) -> Self {
        self.cursor_slack_ms = ms.max(0);
        self
    }

    /// Shorter (or longer) than the defaults: how often a quiet link is pinged and how long before it is given up on.
    #[must_use]
    pub fn with_timing(mut self, ping_every_ms: i64, dead_after_ms: i64) -> Self {
        self.ping_every_ms = ping_every_ms;
        self.dead_after_ms = dead_after_ms;
        self
    }

    /// For a platform whose WebSocket library already pings and closes a socket that stops answering (OkHttp does): the
    /// mux then neither pings nor decides a quiet link is dead, and just reacts to the socket being closed.
    #[must_use]
    pub fn with_transport_liveness(mut self) -> Self {
        self.ping_every_ms = i64::MAX / 4;
        self.dead_after_ms = i64::MAX / 4;
        self
    }

    pub fn enabled(&self) -> bool {
        !self.links.is_empty()
    }

    /// How many connections are configured (one per relay, however many mailboxes).
    pub fn link_count(&self) -> usize {
        self.links.len()
    }

    pub fn mailboxes(&self) -> Vec<String> {
        self.subs.keys().cloned().collect()
    }

    pub fn status(&self) -> SignalingStatus {
        if self.stopped || self.links.is_empty() {
            return SignalingStatus::Idle;
        }
        if self.links.iter().any(|l| l.state == State::Open) {
            SignalingStatus::Online
        } else if self.links.iter().any(|l| l.state == State::Connecting) {
            SignalingStatus::Connecting
        } else {
            SignalingStatus::Error
        }
    }

    /// How many links are open right now (for the connection stage shown to the person).
    pub fn open_links(&self) -> usize {
        self.links.iter().filter(|l| l.state == State::Open).count()
    }

    fn sub_id_for(mailbox: &str) -> String {
        sha256_hex(mailbox.as_bytes())
    }

    /// Listen on a mailbox. Connects the relays if they are not connected yet; a link that is already open just gets the
    /// subscription added.
    pub fn subscribe(&mut self, mailbox: &str, now_ms: i64) -> MuxOut {
        if self.subs.contains_key(mailbox)
            || self.waiting_subs.iter().any(|waiting| waiting == mailbox)
        {
            return MuxOut::default();
        }
        if self.subs.len() >= MAX_MAILBOXES || !self.waiting_subs.is_empty() {
            self.waiting_subs.push_back(mailbox.to_owned());
            return MuxOut::default();
        }
        self.activate_subscription(mailbox, now_ms)
    }

    fn activate_subscription(&mut self, mailbox: &str, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        let sub_id = Self::sub_id_for(mailbox);
        self.sub_to_mailbox
            .insert(sub_id.clone(), mailbox.to_owned());
        self.subs.insert(
            mailbox.to_owned(),
            Sub {
                sub_id,
                blobs_seen: SeenSet::default(),
            },
        );
        self.stopped = false;
        let open: Vec<String> = self
            .links
            .iter()
            .filter(|l| l.state == State::Open)
            .map(|l| l.url.clone())
            .collect();
        for url in open {
            let l = self.links.iter().find(|l| l.url == url);
            if l.is_some_and(|l| {
                l.kind == Kind::Relay
                    && l.requested.len() >= MAX_MAILBOXES
                    && !l.requested.contains(mailbox)
            }) {
                // Older PrivCord relays can't release slots until we replace the connection.
                out.actions.push(Action::Close { url: url.clone() });
                out.extend(self.socket_closed(&url, now_ms));
                if let Some(l) = self.links.iter_mut().find(|l| l.url == url) {
                    l.retry_at = Some(now_ms);
                }
            } else {
                out.actions
                    .extend(self.subscribe_frame(&url, mailbox, now_ms));
            }
        }
        out.extend(self.connect_down_links(now_ms));
        out
    }

    /// Stop listening on a mailbox (the connections stay: other mailboxes still use them).
    pub fn unsubscribe(&mut self, mailbox: &str) -> MuxOut {
        let mut out = MuxOut::default();
        let Some(sub) = self.subs.remove(mailbox) else {
            self.waiting_subs.retain(|waiting| waiting != mailbox);
            return out;
        };
        self.sub_to_mailbox.remove(&sub.sub_id);
        for l in &mut self.links {
            l.sub_retry.remove(mailbox);
            l.cursor.remove(mailbox);
            l.replaying.remove(mailbox);
        }
        for l in &self.links {
            if l.state != State::Open {
                continue;
            }
            let text = match l.kind {
                Kind::Nostr => json!(["CLOSE", sub.sub_id]).to_string(),
                Kind::Relay => json!({ "op": "unsub", "mailbox": mailbox }).to_string(),
            };
            out.actions.push(Action::Send {
                url: l.url.clone(),
                text,
            });
        }
        out
    }

    /// The frames that ask one link for one mailbox.
    fn subscribe_frame(&mut self, url: &str, mailbox: &str, now_ms: i64) -> Option<Action> {
        let cursor_slack = self.cursor_slack_ms;
        let link = self.links.iter_mut().find(|l| l.url == url)?;
        let sub = self.subs.get(mailbox)?;
        let text = match link.kind {
            Kind::Nostr => privcord_crypto::nostr::req_frame(
                &sub.sub_id,
                mailbox,
                now_ms / 1000 - NOSTR_LOOKBACK_SECS,
            ),
            Kind::Relay => {
                link.requested.insert(mailbox.to_owned());
                // Live frames can precede older retained items while the stored ones are still arriving, so a position
                // is taken only from what arrived before the relay's "ok" (see `replaying`). A relay that never says
                // which mailbox it is "ok" for leaves this at 0: everything stored is sent again, as it always was.
                link.replaying.insert(mailbox.to_owned(), 0);
                let since = link
                    .cursor
                    .get(mailbox)
                    .map_or(0, |c| (c - cursor_slack).max(0));
                relay::sub_frame(mailbox, since)
            }
        };
        Some(Action::Send {
            url: url.to_owned(),
            text,
        })
    }

    fn connect_down_links(&mut self, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        if self.stopped || self.subs.is_empty() {
            return out;
        }
        for l in &mut self.links {
            if l.state == State::Down && l.retry_at.is_none_or(|t| t <= now_ms) {
                l.state = State::Connecting;
                l.opened_at = now_ms;
                l.retry_at = None;
                out.actions.push(Action::Connect { url: l.url.clone() });
            }
        }
        out
    }

    /// The adapter opened a socket: ask for every mailbox, from where each left off.
    pub fn socket_opened(&mut self, url: &str, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        let Some(l) = self.links.iter_mut().find(|l| l.url == url) else {
            return out;
        };
        if self.stopped || l.state != State::Connecting {
            return out;
        }
        l.state = State::Open;
        l.requested.clear();
        l.sub_retry.clear();
        l.replaying.clear();
        // `attempt` is not reset here: it is reset once the link has stayed up (see `tick`).
        l.retry_at = None;
        l.refused_until = None;
        l.opened_at = now_ms;
        l.last_rx = now_ms;
        l.last_ping = now_ms;
        // A fresh socket replays the relay's week: blobs the engine could not handle before (and forgot) get another
        // try instead of being dropped here as seen before. The engine still drops true repeats.
        for sub in self.subs.values_mut() {
            sub.blobs_seen = SeenSet::default();
        }
        let mailboxes: Vec<String> = self.subs.keys().cloned().collect();
        for m in mailboxes {
            out.actions.extend(self.subscribe_frame(url, &m, now_ms));
        }
        out
    }

    /// Anything arrived on the socket, a pong included: it is alive.
    pub fn socket_alive(&mut self, url: &str, now_ms: i64) {
        if let Some(l) = self.links.iter_mut().find(|l| l.url == url) {
            l.last_rx = now_ms;
        }
    }

    /// The socket failed to open or dropped: try again after the backoff, and settle what was waiting on it.
    pub fn socket_closed(&mut self, url: &str, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        let stopped = self.stopped;
        let Some(l) = self.links.iter_mut().find(|l| l.url == url) else {
            return out;
        };
        if l.state == State::Down {
            return out;
        }
        // A link that stayed up earned a fresh start even if nothing ticked meanwhile (transport liveness asks for no tick).
        if l.state == State::Open && now_ms.saturating_sub(l.opened_at) >= STABLE_AFTER_MS {
            l.attempt = 0;
        }
        l.state = State::Down;
        l.sub_retry.clear();
        if !stopped {
            let delay = i64::try_from(socket_backoff_ms(l.attempt)).unwrap_or(i64::MAX);
            // Spread by up to a quarter: when a relay restarts, every client has the same attempt count and would otherwise
            // come back at the same instants (a storm on a small server). The millisecond a client noticed the drop
            // differs between clients, so it is enough to spread them.
            let delay = delay.saturating_add(now_ms.rem_euclid(delay / 4 + 1));
            l.attempt = l.attempt.saturating_add(1);
            l.retry_at = Some(now_ms + delay);
        }
        out.extend(self.settle_link(url, "Relay connection closed."));
        out
    }

    /// The socket could not be opened because the server answered the handshake with an HTTP status. A refused login or a
    /// busy server is not asked again in a second: the wait is minutes, not seconds.
    pub fn socket_refused(&mut self, url: &str, status: u16, now_ms: i64) -> MuxOut {
        let out = self.socket_closed(url, now_ms);
        let wait = match status {
            401 | 403 => REFUSED_LOGIN_WAIT_MS,
            429 | 503 => BUSY_WAIT_MS,
            _ => return out,
        };
        if let Some(l) = self.links.iter_mut().find(|l| l.url == url) {
            if l.state == State::Down && !self.stopped {
                l.refused_until = Some(now_ms.saturating_add(wait));
                l.retry_at = l.retry_at.max(l.refused_until);
            }
        }
        out
    }

    /// A text frame from a relay.
    pub fn socket_message(&mut self, url: &str, text: &str, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        let Some(kind) = self
            .links
            .iter()
            .find(|l| l.url == url && l.state == State::Open)
            .map(|l| l.kind)
        else {
            return out;
        };
        self.socket_alive(url, now_ms);
        match kind {
            Kind::Nostr => self.nostr_message(url, text, now_ms / 1000, &mut out),
            Kind::Relay => self.relay_message(url, text, now_ms, &mut out),
        }
        out
    }

    fn deliver(&mut self, mailbox: &str, blob: SealedBlob, id: String, out: &mut MuxOut) {
        let Some(sub) = self.subs.get_mut(mailbox) else {
            return;
        };
        if !sub.blobs_seen.first_time(&replay_id(&blob)) {
            return;
        }
        out.events.push(MuxEvent::Blob {
            mailbox: mailbox.to_owned(),
            blob: Box::new(blob),
            id,
        });
    }

    fn nostr_message(&mut self, url: &str, text: &str, now_secs: i64, out: &mut MuxOut) {
        // Which subscription is it for? ["EVENT", sub_id, event]
        let Ok(Value::Array(frame)) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let Some(id) = frame.get(1).and_then(Value::as_str) else {
            return;
        };
        if frame.first().and_then(Value::as_str) == Some("OK") {
            if let (Some(put_id), Some(accepted)) = (
                self.nostr_puts.get(id).cloned(),
                frame.get(2).and_then(Value::as_bool),
            ) {
                let refusal = (!accepted).then(|| {
                    frame
                        .get(3)
                        .and_then(Value::as_str)
                        .unwrap_or("Relay refused the message.")
                        .to_owned()
                });
                out.extend(self.put_answer(&put_id, url, refusal));
            }
            return;
        }
        let sub_id = id;
        let Some(mailbox) = self.sub_to_mailbox.get(sub_id).cloned() else {
            return;
        };
        if frame.first().and_then(Value::as_str) == Some("CLOSED") {
            // The relay ended this subscription (rate limit, auth needed, too many): ask again later.
            self.sub_refused(url, &mailbox, None, now_secs * 1000);
            return;
        }
        if let Some((blob, id)) =
            accept_relay_message(text, sub_id, &mailbox, &mut self.events_seen, now_secs)
        {
            self.deliver(&mailbox, blob, id, out);
        }
    }

    fn relay_message(&mut self, url: &str, text: &str, now_ms: i64, out: &mut MuxOut) {
        use relay::Incoming;
        match relay::parse_incoming(text) {
            Some(Incoming::Event {
                id,
                blob,
                ts,
                mailbox: Some(mailbox),
            }) if self.subs.contains_key(&mailbox) => {
                let Some(blob) = SealedBlob::decode(&blob) else {
                    return;
                };
                if let (Some(ts), Some(link)) =
                    (ts, self.links.iter_mut().find(|link| link.url == url))
                {
                    if let Some(seen) = link.replaying.get_mut(&mailbox) {
                        *seen = (*seen).max(ts);
                    } else {
                        let c = link.cursor.entry(mailbox.clone()).or_insert(0);
                        *c = (*c).max(ts);
                    }
                }
                self.deliver(&mailbox, blob, id, out);
            }
            Some(Incoming::Unsubscribed { mailbox }) if !self.subs.contains_key(&mailbox) => {
                if let Some(link) = self.links.iter_mut().find(|link| link.url == url) {
                    link.requested.remove(&mailbox);
                }
            }
            Some(Incoming::Subscribed { mailbox }) => {
                if let Some(link) = self.links.iter_mut().find(|link| link.url == url) {
                    link.sub_retry.remove(&mailbox);
                    // Everything stored has arrived (one socket delivers in order): the newest seen is a safe position.
                    if let Some(seen) = link.replaying.remove(&mailbox) {
                        let c = link.cursor.entry(mailbox).or_insert(0);
                        *c = (*c).max(seen);
                    }
                }
            }
            Some(Incoming::Refused {
                mailbox: Some(mailbox),
                retry_ms,
                reason,
            }) => {
                let retry_ms = if reason.contains("too many subscriptions") {
                    retry_ms.max(Some(SUB_LIMIT_WAIT_MS.unsigned_abs()))
                } else {
                    retry_ms
                };
                // The relay would not take this subscription now (busy, or too many on the connection). Without this it
                // would stay "requested" and never be asked again.
                self.sub_refused(url, &mailbox, retry_ms, now_ms);
            }
            Some(Incoming::Ok { id, delivered }) => {
                // Live frames are never stored. Only an explicit zero proves this relay did
                // not hand the frame to a listener. Older relays and Nostr still report acceptance.
                let unheard = delivered == Some(0)
                    && self
                        .puts
                        .get(&id)
                        .is_some_and(|put| put.kind == PutKind::Sig);
                let refusal =
                    unheard.then(|| "No device was listening for this connection.".into());
                out.extend(self.put_answer(&id, url, refusal));
            }
            Some(Incoming::Err { id, reason }) => {
                out.extend(self.put_answer(&id, url, Some(reason)));
            }
            _ => {}
        }
    }

    /// Publish a blob to every open relay. One answer comes back as an event: `PutOk` as soon as any relay took it, or
    /// `PutFailed` (with the first reason) when none did.
    pub fn put(
        &mut self,
        req: PutRequest<'_>,
        now_ms: i64,
        entropy: &mut dyn Entropy,
    ) -> Result<MuxOut, CryptoError> {
        let PutRequest {
            mailbox,
            blob,
            kind,
            ttl_sec,
            put_id,
        } = req;
        let mut out = MuxOut::default();
        if self.puts.contains_key(put_id) {
            return Ok(out);
        }
        let open: Vec<(String, Kind)> = self
            .links
            .iter()
            .filter(|l| l.state == State::Open)
            .map(|l| (l.url.clone(), l.kind))
            .collect();
        if open.is_empty() {
            out.events.push(MuxEvent::PutFailed {
                put_id: put_id.to_owned(),
                reason: "No relay is connected.".into(),
            });
            return Ok(out);
        }
        let mut awaiting = BTreeSet::new();
        let mut nostr_id = None;
        let mut nostr_frame: Option<String> = None;
        let mut relay_blob = None;
        for (url, kind_of_link) in open {
            match kind_of_link {
                Kind::Nostr => {
                    let text = match &nostr_frame {
                        Some(t) => t.clone(),
                        None => {
                            let event =
                                make_event(mailbox, blob, kind, ttl_sec, now_ms / 1000, entropy)?;
                            let t = event_frame(&event);
                            nostr_id = Some(event.id);
                            nostr_frame = Some(t.clone());
                            t
                        }
                    };
                    out.actions.push(Action::Send {
                        url: url.clone(),
                        text,
                    });
                    awaiting.insert(url);
                }
                Kind::Relay => {
                    out.actions.push(Action::Send {
                        url: url.clone(),
                        text: relay::put_frame(
                            mailbox,
                            put_id,
                            relay_blob.get_or_insert_with(|| blob.encode()),
                            ttl_sec,
                            kind.as_str(),
                        ),
                    });
                    awaiting.insert(url);
                }
            }
        }
        if let Some(id) = &nostr_id {
            self.nostr_puts.insert(id.clone(), put_id.to_owned());
        }
        self.puts.insert(
            put_id.to_owned(),
            Put {
                awaiting,
                nostr_id,
                kind,
                done: false,
                first_failure: None,
                deadline: now_ms + PUT_TIMEOUT_MS,
            },
        );
        Ok(out)
    }

    /// One relay answered a put (`reason` is the refusal, if it was one).
    fn put_answer(&mut self, put_id: &str, url: &str, refusal: Option<String>) -> MuxOut {
        let mut out = MuxOut::default();
        let Some(p) = self.puts.get_mut(put_id) else {
            return out;
        };
        if !p.awaiting.remove(url) {
            return out;
        }
        match refusal {
            None if !p.done => {
                p.done = true;
                out.events.push(MuxEvent::PutOk {
                    put_id: put_id.to_owned(),
                });
            }
            Some(reason) => {
                p.first_failure.get_or_insert(reason);
            }
            None => {}
        }
        if p.awaiting.is_empty() {
            let failed = (!p.done).then(|| {
                p.first_failure
                    .clone()
                    .unwrap_or_else(|| "Relay refused the message.".into())
            });
            if let Some(id) = self.puts.remove(put_id).and_then(|p| p.nostr_id) {
                self.nostr_puts.remove(&id);
            }
            if let Some(reason) = failed {
                out.events.push(MuxEvent::PutFailed {
                    put_id: put_id.to_owned(),
                    reason,
                });
            }
        }
        out
    }

    /// A link went away: the puts that were waiting on it will not be answered.
    fn settle_link(&mut self, url: &str, reason: &str) -> MuxOut {
        let mut out = MuxOut::default();
        let ids: Vec<String> = self
            .puts
            .iter()
            .filter(|(_, p)| p.awaiting.contains(url))
            .map(|(id, _)| id.clone())
            .collect();
        for id in ids {
            out.extend(self.put_answer(&id, url, Some(reason.to_owned())));
        }
        out
    }

    /// Tell the relays a stored item was handled (PrivCord relays only; Nostr relays cannot delete on our behalf).
    pub fn remove(&mut self, mailbox: &str, id: &str) -> MuxOut {
        MuxOut {
            actions: self
                .links
                .iter()
                .filter(|l| l.kind == Kind::Relay && l.state == State::Open)
                .map(|l| Action::Send {
                    url: l.url.clone(),
                    text: relay::del_frame(mailbox, id),
                })
                .collect(),
            events: vec![],
        }
    }

    /// Reconnect after a wake or a network change, respecting explicit relay refusal delays.
    pub fn suspect_all(&mut self, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        if self.stopped {
            return out;
        }
        for link in &mut self.links {
            if link.state == State::Down
                && link.retry_at.is_some()
                && link.refused_until.is_none_or(|until| now_ms >= until)
            {
                link.attempt = 0;
                link.retry_at = Some(now_ms);
            }
        }
        let urls: Vec<String> = self
            .links
            .iter()
            .filter(|l| l.state != State::Down)
            .map(|l| l.url.clone())
            .collect();
        for url in urls {
            out.actions.push(Action::Close { url: url.clone() });
            // Not a failure of the relay: reconnect at once, without growing the backoff.
            if let Some(l) = self.links.iter_mut().find(|l| l.url == url) {
                l.attempt = 0;
            }
            out.extend(self.socket_closed(&url, now_ms));
            if let Some(l) = self.links.iter_mut().find(|l| l.url == url) {
                l.retry_at = Some(now_ms);
            }
        }
        out
    }

    /// Earliest protocol work, or None while the owner can block on its sockets.
    pub fn next_tick_at(&self) -> Option<i64> {
        if self.stopped {
            return None;
        }
        if self.subs.len() < MAX_MAILBOXES && !self.waiting_subs.is_empty() {
            return Some(0);
        }
        let puts = self.puts.values().map(|put| put.deadline);
        let links = self.links.iter().filter_map(|link| match link.state {
            State::Down if !self.subs.is_empty() => link.retry_at,
            State::Connecting => Some(link.opened_at.saturating_add(CONNECT_TIMEOUT_MS)),
            State::Open if self.ping_every_ms != i64::MAX / 4 => Some(
                link.last_rx
                    .saturating_add(self.dead_after_ms)
                    .saturating_add(1)
                    .min(link.last_ping.saturating_add(self.ping_every_ms)),
            ),
            _ => None,
        });
        let subscriptions = self
            .links
            .iter()
            .filter(|l| l.state == State::Open)
            .flat_map(|l| l.sub_retry.values().filter_map(|(at, _)| *at));
        puts.chain(links).chain(subscriptions).min()
    }

    /// Time passes: reconnect what is due, give up on puts nobody answered, ping quiet links and replace silent ones.
    pub fn tick(&mut self, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        if self.stopped {
            return out;
        }
        // Puts nobody answered.
        let expired: Vec<String> = self
            .puts
            .iter()
            .filter(|(_, p)| p.deadline <= now_ms)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            let urls: Vec<String> = self
                .puts
                .get(&id)
                .map(|p| p.awaiting.iter().cloned().collect())
                .unwrap_or_default();
            for url in urls {
                out.extend(self.put_answer(&id, &url, Some("Relay did not answer.".into())));
            }
        }
        // Links that went quiet, and links to ping.
        let mut dead = Vec::new();
        for l in &mut self.links {
            if l.state == State::Connecting
                && now_ms.saturating_sub(l.opened_at) >= CONNECT_TIMEOUT_MS
            {
                dead.push(l.url.clone());
            }
            if l.state != State::Open {
                continue;
            }
            if l.attempt > 0 && now_ms - l.opened_at >= STABLE_AFTER_MS {
                l.attempt = 0;
            }
            if now_ms - l.last_rx > self.dead_after_ms {
                dead.push(l.url.clone());
            } else if now_ms - l.last_ping >= self.ping_every_ms {
                l.last_ping = now_ms;
                out.actions.push(Action::Ping { url: l.url.clone() });
            }
        }
        for url in dead {
            out.actions.push(Action::Close { url: url.clone() });
            out.extend(self.socket_closed(&url, now_ms));
        }
        out.extend(self.resubscribe_refused(now_ms));
        while self.subs.len() < MAX_MAILBOXES {
            let Some(mailbox) = self.waiting_subs.pop_front() else {
                break;
            };
            out.extend(self.activate_subscription(&mailbox, now_ms));
        }
        out.extend(self.connect_down_links(now_ms));
        out
    }

    /// A relay would not take this subscription now (busy, or too many on the connection). Without this it would stay
    /// "requested" and never be asked again.
    fn sub_refused(&mut self, url: &str, mailbox: &str, retry_ms: Option<u64>, now_ms: i64) {
        if !self.subs.contains_key(mailbox) {
            return;
        }
        if let Some(link) = self.links.iter_mut().find(|link| link.url == url) {
            link.requested.remove(mailbox);
            link.replaying.remove(mailbox);
            let attempts = link.sub_retry.get(mailbox).map_or(0, |(_, n)| *n);
            let own = (SUB_RETRY_BASE_MS << attempts.min(4)).min(SUB_RETRY_MAX_MS);
            let asked = i64::try_from(retry_ms.unwrap_or(0))
                .unwrap_or(i64::MAX)
                .min(SUB_LIMIT_WAIT_MS);
            link.sub_retry.insert(
                mailbox.to_owned(),
                (Some(now_ms + own.max(asked)), attempts.saturating_add(1)),
            );
        }
    }

    /// Ask again for the subscriptions a relay refused, once their wait is over.
    fn resubscribe_refused(&mut self, now_ms: i64) -> MuxOut {
        let mut out = MuxOut::default();
        let mut due: Vec<(String, String)> = Vec::new();
        for l in &mut self.links {
            if l.state != State::Open {
                continue;
            }
            for (mailbox, (at, _)) in &mut l.sub_retry {
                if at.is_some_and(|t| t <= now_ms) {
                    *at = None;
                    due.push((l.url.clone(), mailbox.clone()));
                }
            }
        }
        for (url, mailbox) in due {
            out.actions
                .extend(self.subscribe_frame(&url, &mailbox, now_ms));
        }
        out
    }

    /// Close everything (the owner is done).
    pub fn stop(&mut self) -> MuxOut {
        self.stopped = true;
        let mut out = MuxOut::default();
        let urls: Vec<String> = self
            .links
            .iter()
            .filter(|l| l.state != State::Down)
            .map(|l| l.url.clone())
            .collect();
        for url in urls {
            out.actions.push(Action::Close { url });
        }
        for l in &mut self.links {
            l.state = State::Down;
            l.retry_at = None;
        }
        self.nostr_puts.clear();
        for (id, p) in std::mem::take(&mut self.puts) {
            if !p.done {
                out.events.push(MuxEvent::PutFailed {
                    put_id: id,
                    reason: "Stopped.".into(),
                });
            }
        }
        out
    }
}
