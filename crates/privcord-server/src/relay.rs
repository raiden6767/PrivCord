//! The relay: a mailbox for sealed blobs. It never parses, logs or decrypts what it carries; it sees mailbox names, sizes
//! and timing. The rules are the ones the apps already talk to (the first version of this relay was a small Node.js
//! program, since retired: this is the only relay now). The state is split into shards by mailbox name, so many busy
//! connections do not wait on one lock.

use crate::config::RelayConfig;
use crate::push_wake::PushWake;
use crate::store::Store;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

pub const MAX_BLOB: usize = 64 * 1024;
pub const MAX_SIG_TTL: i64 = 120;
pub const MAX_MSG_TTL: i64 = 7 * 24 * 3600;
pub const MAX_PER_MAILBOX: usize = 500;
const MAX_FIELD: usize = 128;
const SHARDS: usize = 32;
const RATE_WINDOW_MS: i64 = 60_000;
/// Outbound bytes waiting for one connection before it is dropped as a peer that never reads.
pub const MAX_BUFFERED: usize = 2 * MAX_PER_MAILBOX * MAX_BLOB;

/// What a connection's writer is told to do.
#[derive(Debug)]
pub enum Out {
    Text(Arc<str>),
    Ping,
    Close(u16, &'static str),
}

/// Where a connection's output goes: its writer task, and how many bytes are waiting there.
#[derive(Clone, Debug)]
pub struct Conn {
    pub id: u64,
    pub tx: tokio::sync::mpsc::UnboundedSender<Out>,
    /// Bytes queued for this connection and not yet written.
    pub pending: Arc<AtomicUsize>,
    /// Bytes queued for every connection together (what the senders are slowed down by).
    pub total: Arc<AtomicUsize>,
    pub limit: usize,
    /// Set when this connection went over its limit: its reader ends it, dropping what is queued, instead of the close
    /// waiting behind everything already queued.
    pub kick: Arc<std::sync::atomic::AtomicBool>,
}

impl Conn {
    /// Queues text for this connection. One allocation is shared by everyone who receives the same event.
    pub fn send(&self, text: impl Into<Arc<str>>) {
        let text: Arc<str> = text.into();
        let len = text.len();
        // Reserve the bytes first (so two senders cannot both pass the check and together go over), and give them back
        // when the message is not queued after all.
        let before = self.pending.fetch_add(len, Ordering::AcqRel);
        if before.saturating_add(len) > self.limit {
            self.pending.fetch_sub(len, Ordering::AcqRel);
            self.kick.store(true, Ordering::Release);
            let _ = self.tx.send(Out::Close(1013, "too slow"));
            return;
        }
        self.total.fetch_add(len, Ordering::AcqRel);
        if self.tx.send(Out::Text(text)).is_err() {
            // The writer has ended: nobody will ever subtract these.
            self.pending.fetch_sub(len, Ordering::AcqRel);
            self.total.fetch_sub(len, Ordering::AcqRel);
        }
    }
}

#[derive(Clone, Debug)]
struct Item {
    id: String,
    blob: String,
    ts: i64,
    exp: i64,
    /// Kept in memory to count one sender's share of a mailbox; never written anywhere.
    ip: String,
}

#[derive(Default)]
struct Shard {
    queues: HashMap<String, Vec<Item>>,
    subs: HashMap<String, Vec<Conn>>,
}

#[derive(Default, Debug)]
pub struct Stats {
    pub connections: AtomicU64,
    pub put: AtomicU64,
    pub delivered: AtomicU64,
    pub rejected: AtomicU64,
}

/// One connection's own state (nobody else touches it, so no lock).
#[derive(Default, Debug)]
pub struct Session {
    pub mailboxes: HashSet<String>,
    /// Mailboxes whose replay was cut short on this connection, with the time of the last item sent: the client is told to
    /// ask again and the replay goes on from there, whatever `since` it sends (live events may have moved its position past
    /// what was never replayed).
    pub replay_from: HashMap<String, i64>,
    pub nostr: crate::nostr::Session,
}

/// The limits an administrator can change while the server runs (the settings file gives the starting values).
#[derive(Debug)]
pub struct RelayLimits {
    /// Keep messages for people who are offline.
    pub keep_offline: std::sync::atomic::AtomicBool,
    pub frames_per_minute: AtomicU64,
    pub connections_per_address: AtomicUsize,
    pub mailboxes_per_connection: AtomicUsize,
}

pub struct Relay {
    push: Option<PushWake>,
    limits: RelayLimits,
    cfg: RelayConfig,
    shards: Vec<Mutex<Shard>>,
    stats: Stats,
    queued: AtomicUsize,
    bytes: AtomicUsize,
    mailboxes: AtomicUsize,
    rates: Mutex<HashMap<String, (u64, i64)>>,
    /// Offline messages held per sending address (count, bytes), so one address cannot take the whole store.
    per_ip: Mutex<HashMap<String, (usize, usize)>>,
    conn_counts: Mutex<HashMap<String, usize>>,
    /// Connections open now, all addresses together (changed only under the `conn_counts` lock, so the check against the
    /// limit and the count cannot disagree).
    open_total: AtomicUsize,
    store: Option<Mutex<Store>>,
    /// A put holds this shared while it stores a message; a rewrite of the queue (compaction, clearing) holds it alone, so
    /// the file is never replaced by a snapshot older than a message that was already acknowledged.
    barrier: RwLock<()>,
    out_total: Arc<AtomicUsize>,
    nostr: Option<Arc<crate::nostr::Nostr>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not take the relay down with it: the data is still consistent enough to carry on.
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn valid(v: Option<&Value>) -> Option<&str> {
    let s = v?.as_str()?;
    (!s.is_empty() && s.encode_utf16().count() <= MAX_FIELD).then_some(s)
}

fn shard_of(mailbox: &str) -> usize {
    // FNV-1a: cheap, and it spreads names evenly.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in mailbox.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    usize::try_from(h % SHARDS as u64).unwrap_or(0)
}

impl Relay {
    #[allow(clippy::indexing_slicing)] // shard_of is always below the number of shards
    fn shard(&self, mailbox: &str) -> &Mutex<Shard> {
        &self.shards[shard_of(mailbox)]
    }

    /// `store` is `Some` when messages are kept for offline people.
    pub fn new(cfg: RelayConfig, store: Option<Store>, now_ms: i64) -> Self {
        let relay = Self {
            push: cfg.push_wake_file.as_deref().and_then(PushWake::load),
            limits: RelayLimits {
                keep_offline: std::sync::atomic::AtomicBool::new(true),
                frames_per_minute: AtomicU64::new(cfg.rate_limit),
                connections_per_address: AtomicUsize::new(cfg.max_conns_per_ip),
                mailboxes_per_connection: AtomicUsize::new(cfg.max_subs_per_conn),
            },
            cfg,
            shards: (0..SHARDS).map(|_| Mutex::new(Shard::default())).collect(),
            stats: Stats::default(),
            queued: AtomicUsize::new(0),
            bytes: AtomicUsize::new(0),
            mailboxes: AtomicUsize::new(0),
            rates: Mutex::new(HashMap::new()),
            per_ip: Mutex::new(HashMap::new()),
            conn_counts: Mutex::new(HashMap::new()),
            open_total: AtomicUsize::new(0),
            store: store.map(Mutex::new),
            barrier: RwLock::new(()),
            out_total: Arc::new(AtomicUsize::new(0)),
            nostr: None,
        };
        if let Some(s) = &relay.store {
            lock(s).set_durable(relay.cfg.durable);
            let items = lock(s).load(now_ms);
            let mut left_out = 0usize;
            for (mailbox, id, blob, ts, exp) in items {
                // What was written under looser settings (or by hand) is held to today's limits: never over budget.
                let fits = !mailbox.is_empty()
                    && !id.is_empty()
                    && mailbox.encode_utf16().count() <= MAX_FIELD
                    && id.encode_utf16().count() <= MAX_FIELD
                    && !blob.is_empty()
                    && blob.len() <= MAX_BLOB
                    && exp > ts;
                let mut shard = lock(relay.shard(&mailbox));
                let room = shard.queues.get(&mailbox).map_or(0, Vec::len) < MAX_PER_MAILBOX;
                if fits && room && relay.reserve(blob.len()) {
                    shard.queues.entry(mailbox).or_default().push(Item {
                        id,
                        blob,
                        ts,
                        exp,
                        ip: String::new(),
                    });
                } else {
                    left_out += 1;
                }
            }
            if left_out > 0 {
                // The rewrite below drops them: keep the file as it was so nothing is lost for good.
                let kept = lock(s).keep_copy("over-limit").map_or_else(
                    || "no copy could be made".to_owned(),
                    |p| p.display().to_string(),
                );
                eprintln!(
                    "privcord-server: {left_out} stored messages are over the current limits (or invalid) and were left out; \
                     the queue as it was is in {kept}"
                );
            }
            relay.compact(now_ms);
        }
        relay
    }

    /// Takes one message and `len` bytes out of the global budget, atomically (two puts on different shards cannot both
    /// see room that only one of them can have). False when either limit would be crossed.
    #[allow(deprecated, reason = "keep the minimum Rust version for the server")]
    fn reserve(&self, len: usize) -> bool {
        let (max_q, max_b) = (self.cfg.max_queued, self.cfg.max_queued_bytes);
        if self
            .queued
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |q| {
                (q < max_q).then_some(q + 1)
            })
            .is_err()
        {
            return false;
        }
        if self
            .bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |b| {
                b.checked_add(len).filter(|n| *n <= max_b)
            })
            .is_err()
        {
            self.queued.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        true
    }

    /// Counts a message from `ip` against its share of the store (a sixteenth of each global limit). Addresses that
    /// stand for everyone (a local proxy that passes no visitor address, or messages reloaded at start) have no share.
    fn take_ip_share(&self, ip: &str, len: usize) -> bool {
        if ip.is_empty() || ip == "127.0.0.1" || ip == "::1" {
            return true;
        }
        let (max_q, max_b) = (
            (self.cfg.max_queued / 16).max(1),
            (self.cfg.max_queued_bytes / 16).max(MAX_BLOB),
        );
        let mut map = lock(&self.per_ip);
        let e = map.entry(ip.to_owned()).or_insert((0, 0));
        if e.0 >= max_q || e.1.saturating_add(len) > max_b {
            return false;
        }
        e.0 += 1;
        e.1 += len;
        true
    }

    /// Gives back what [`Self::take_ip_share`] took.
    fn give_ip_share(&self, ip: &str, len: usize) {
        let mut map = lock(&self.per_ip);
        if let Some(e) = map.get_mut(ip) {
            e.0 = e.0.saturating_sub(1);
            e.1 = e.1.saturating_sub(len);
            if e.0 == 0 {
                map.remove(ip);
            }
        }
    }

    /// Gives back what [`Self::reserve`] took (a message that was not stored after all).
    #[allow(deprecated, reason = "keep the minimum Rust version for the server")]
    fn release(&self, len: usize) {
        let _ = self
            .queued
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |q| {
                Some(q.saturating_sub(1))
            });
        let _ = self
            .bytes
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |b| {
                Some(b.saturating_sub(len))
            });
    }

    /// Records in the offline-message queue that could not be trusted when it was read.
    pub fn queue_corrupt(&self) -> usize {
        self.store.as_ref().map_or(0, |s| lock(s).corrupt_lines())
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    pub fn store_and_forward(&self) -> bool {
        self.store.is_some()
    }

    pub fn limits(&self) -> &RelayLimits {
        &self.limits
    }

    /// Devices connected right now.
    pub fn open_connections(&self) -> usize {
        lock(&self.conn_counts).values().sum()
    }

    /// Removes every message waiting for a recipient (the store is emptied too). How many there were, or why the file could
    /// not be emptied (then nothing is reported as cleared: the old file would bring the messages back at the next start).
    pub fn clear_stored(&self, _now: i64) -> Result<usize, String> {
        // Alone: no put is half way between its shard and the file while the queue is emptied and rewritten.
        let _alone = self
            .barrier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self
            .store
            .as_ref()
            .is_some_and(|store| !lock(store).rewrite(&[]))
        {
            return Err("could not rewrite the queue; stored messages were kept".into());
        }
        let mut removed = 0;
        for shard in &self.shards {
            let mut s = lock(shard);
            removed += s.queues.values().map(Vec::len).sum::<usize>();
            s.queues.clear();
        }
        self.queued.store(0, Ordering::Release);
        self.bytes.store(0, Ordering::Release);
        lock(&self.per_ip).clear();
        Ok(removed)
    }

    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::Relaxed)
    }

    pub fn mailbox_count(&self) -> usize {
        self.mailboxes.load(Ordering::Relaxed)
    }

    /// A connection arrives from `ip`: false when that address already holds too many.
    pub fn admit(&self, ip: &str) -> bool {
        let mut counts = lock(&self.conn_counts);
        // A ceiling for the whole server, shared by every listener and both protocols: a crowd of different addresses (each
        // within its own limit) cannot hold more than this.
        let cap = self.cfg.max_connections;
        if cap > 0 && self.open_total.load(Ordering::Acquire) >= cap {
            self.stats.rejected.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let open = counts.entry(ip.to_owned()).or_insert(0);
        if *open >= self.limits.connections_per_address.load(Ordering::Relaxed) {
            self.stats.rejected.fetch_add(1, Ordering::Relaxed);
            if *open == 0 {
                counts.remove(ip);
            }
            return false;
        }
        *open += 1;
        self.open_total.fetch_add(1, Ordering::AcqRel);
        self.stats.connections.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// A connection ended: forget its subscriptions.
    /// Adds the Nostr protocol to this relay.
    #[must_use]
    pub fn with_nostr(mut self, n: Arc<crate::nostr::Nostr>) -> Self {
        self.nostr = Some(n);
        self
    }

    pub fn nostr(&self) -> Option<&Arc<crate::nostr::Nostr>> {
        self.nostr.as_ref()
    }

    /// Called once when a connection opens.
    pub fn connected(&self, conn: &Conn, session: &mut Session) {
        if let Some(n) = &self.nostr {
            n.challenge(conn, &mut session.nostr);
        }
    }

    #[allow(deprecated, reason = "keep the minimum Rust version for the server")]
    pub fn leave(&self, ip: &str, conn: &Conn, session: &mut Session) {
        if let Some(n) = &self.nostr {
            n.leave(&mut session.nostr, conn);
        }
        {
            let mut counts = lock(&self.conn_counts);
            if let Some(n) = counts.get_mut(ip) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    counts.remove(ip);
                }
                let _ = self
                    .open_total
                    .fetch_update(Ordering::AcqRel, Ordering::Acquire, |t| {
                        Some(t.saturating_sub(1))
                    });
            }
        }
        for mailbox in session.mailboxes.drain() {
            self.unsubscribe(&mailbox, conn);
        }
    }

    fn unsubscribe(&self, mailbox: &str, conn: &Conn) {
        let mut shard = lock(self.shard(mailbox));
        if let Some(list) = shard.subs.get_mut(mailbox) {
            list.retain(|c| c.id != conn.id);
            if list.is_empty() {
                shard.subs.remove(mailbox);
                self.mailboxes.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }

    /// `Some(ms until the window resets)` when this address is over its limit.
    fn limited(&self, ip: &str, now: i64) -> Option<i64> {
        let mut rates = lock(&self.rates);
        let entry = rates
            .entry(ip.to_owned())
            .or_insert((0, now + RATE_WINDOW_MS));
        if entry.1 <= now {
            *entry = (0, now + RATE_WINDOW_MS);
        }
        entry.0 += 1;
        (entry.0 > self.limits.frames_per_minute.load(Ordering::Relaxed))
            .then(|| (entry.1 - now).max(1))
    }

    /// One frame from a connection.
    pub(crate) fn frame_can_read_disk(&self, raw: &str) -> bool {
        if raw.trim_start().starts_with('[') {
            self.nostr.as_ref().is_some_and(|n| n.cfg.persist)
        } else {
            self.store.is_some()
        }
    }

    /// A frame whose handling panics is dropped, not the connection's state: unwinding out of here (on the disk worker or
    /// the connection's own task) lost the session, so `leave` never removed its subscriptions or gave back its slot.
    pub fn frame(&self, conn: &Conn, session: &mut Session, ip: &str, raw: &str, now: i64) {
        let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.frame_inner(conn, session, ip, raw, now);
        }));
        if handled.is_err() {
            log::error!("a frame could not be handled; it was dropped");
        }
    }

    fn frame_inner(&self, conn: &Conn, session: &mut Session, ip: &str, raw: &str, now: i64) {
        #[cfg(test)]
        assert!(raw != "panic", "a test frame that panics");
        // A JSON array is a Nostr message, an object is ours.
        if let Some(n) = &self.nostr {
            if raw.trim_start().starts_with('[') {
                return n.frame(conn, &mut session.nostr, ip, raw, now);
            }
        }
        if !self.cfg.enabled {
            return conn.send(
                json!({ "op": "err", "reason": "the PrivCord protocol is off on this server" })
                    .to_string(),
            );
        }
        if let Some(retry_ms) = self.limited(ip, now) {
            self.stats.rejected.fetch_add(1, Ordering::Relaxed);
            // Say which frame was refused and when to come back, so the client asks again for a refused `sub` instead of
            // waiting for an answer that never arrives. A big frame is not parsed just to be refused.
            let mut o = json!({ "op": "err", "reason": "rate limited", "retry_ms": retry_ms });
            if raw.len() <= 4096 {
                if let (Ok(Value::Object(m)), Some(map)) =
                    (serde_json::from_str::<Value>(raw), o.as_object_mut())
                {
                    for key in ["id", "mailbox"] {
                        if let Some(v) = valid(m.get(key)) {
                            map.insert(key.into(), json!(v));
                        }
                    }
                }
            }
            return conn.send(o.to_string());
        }
        let Ok(m) = serde_json::from_str::<Value>(raw) else {
            return conn.send(json!({ "op": "err", "reason": "bad json" }).to_string());
        };
        let Some(obj) = m.as_object() else {
            return conn.send(json!({ "op": "err", "reason": "bad frame" }).to_string());
        };
        let echo = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| s.encode_utf16().count() <= MAX_FIELD)
            .map(str::to_owned);
        let fail = |reason: &str| {
            self.stats.rejected.fetch_add(1, Ordering::Relaxed);
            let mut o = json!({ "op": "err", "reason": reason });
            if let Some(map) = o.as_object_mut() {
                if let Some(id) = &echo {
                    map.insert("id".into(), json!(id));
                }
                if let Some(mailbox) = valid(obj.get("mailbox")) {
                    map.insert("mailbox".into(), json!(mailbox));
                }
            }
            conn.send(o.to_string());
        };
        match obj.get("op").and_then(Value::as_str) {
            Some("sub") => self.sub(conn, session, obj, now, &fail),
            Some("unsub") => {
                let Some(mailbox) = valid(obj.get("mailbox")) else {
                    return fail("bad mailbox");
                };
                session.replay_from.remove(mailbox);
                if session.mailboxes.remove(mailbox) {
                    self.unsubscribe(mailbox, conn);
                }
                conn.send(json!({ "op": "unsubscribed", "mailbox": mailbox }).to_string());
            }
            Some("put") => self.put(conn, ip, obj, now, &fail),
            Some("del") => {
                if let (Some(_), Some(id)) = (valid(obj.get("mailbox")), valid(obj.get("id"))) {
                    // Deleting on request is not supported: anyone who can work a mailbox name out from a contact card could
                    // wipe what waits there. Messages leave by expiry. Still "ok", so older clients carry on, but it says
                    // what happened: nothing was deleted.
                    conn.send(json!({ "op": "ok", "id": id, "deleted": false }).to_string());
                } else {
                    fail("bad del");
                }
            }
            _ => fail("unknown op"),
        }
    }

    fn sub(
        &self,
        conn: &Conn,
        session: &mut Session,
        obj: &serde_json::Map<String, Value>,
        now: i64,
        fail: &dyn Fn(&str),
    ) {
        let Some(mailbox) = valid(obj.get("mailbox")) else {
            return fail("bad mailbox");
        };
        if session.mailboxes.len() >= self.limits.mailboxes_per_connection.load(Ordering::Relaxed)
            && !session.mailboxes.contains(mailbox)
        {
            return fail("too many subscriptions");
        }
        session.mailboxes.insert(mailbox.to_owned());
        let since = match session.replay_from.remove(mailbox) {
            Some(ts) => ts as f64,
            None => obj
                .get("since")
                .and_then(Value::as_f64)
                .filter(|f| f.is_finite())
                .unwrap_or(0.0),
        };
        let mut replay: Vec<String> = Vec::new();
        // One subscription replays at most a quarter of what the connection may have queued, so repeated subscriptions
        // cannot pin memory. A replay cut short ends with an `err` that asks the client to subscribe again (not "ok": the
        // client takes that to mean everything stored has arrived), and goes on from `replay_from`. It is cut only between
        // two different times, so nothing is skipped by a `since` equal to the last time sent.
        let budget = (conn.limit / 4).saturating_sub(conn.pending.load(Ordering::Acquire));
        let mut replay_bytes = 0usize;
        let mut last_ts: Option<i64> = None;
        let mut cut = false;
        {
            let mut shard = lock(self.shard(mailbox));
            let list = shard.subs.entry(mailbox.to_owned()).or_default();
            if list.is_empty() {
                self.mailboxes.fetch_add(1, Ordering::Relaxed);
            }
            if !list.iter().any(|c| c.id == conn.id) {
                list.push(conn.clone());
            }
            if let Some(q) = shard.queues.get(mailbox) {
                for it in q {
                    if it.exp > now && (it.ts as f64) > since {
                        if replay_bytes.saturating_add(it.blob.len()) > budget
                            && last_ts.is_some_and(|t| t != it.ts)
                        {
                            cut = true;
                            break;
                        }
                        replay_bytes += it.blob.len();
                        last_ts = Some(it.ts);
                        replay.push(json!({ "op": "event", "mailbox": mailbox, "id": it.id, "blob": it.blob, "ts": it.ts }).to_string());
                    }
                }
            }
        }
        self.stats
            .delivered
            .fetch_add(replay.len() as u64, Ordering::Relaxed);
        for text in replay {
            conn.send(text);
        }
        if let (true, Some(ts)) = (cut, last_ts) {
            session.replay_from.insert(mailbox.to_owned(), ts);
            return conn.send(
                json!({ "op": "err", "reason": "more stored messages: subscribe again", "mailbox": mailbox, "retry_ms": 1000 })
                    .to_string(),
            );
        }
        conn.send(json!({ "op": "ok", "mailbox": mailbox }).to_string());
    }

    fn put(
        &self,
        conn: &Conn,
        ip: &str,
        obj: &serde_json::Map<String, Value>,
        now: i64,
        fail: &dyn Fn(&str),
    ) {
        let Some(mailbox) = valid(obj.get("mailbox")) else {
            return fail("bad mailbox");
        };
        let Some(id) = valid(obj.get("id")) else {
            return fail("bad id");
        };
        let blob = match obj.get("blob").and_then(Value::as_str) {
            Some(b) if !b.is_empty() => b,
            _ => return fail("bad blob"),
        };
        if blob.len() > MAX_BLOB {
            return fail("blob too large");
        }
        let kind = obj.get("kind").and_then(Value::as_str);
        if kind != Some("sig") && kind != Some("msg") {
            return fail("bad kind");
        }
        let ttl = match obj.get("ttl").and_then(Value::as_f64) {
            Some(t) if t.fract() == 0.0 && t > 0.0 && t < 1e12 => t as i64,
            _ => return fail("bad ttl"),
        };
        if ttl
            > if kind == Some("sig") {
                MAX_SIG_TTL
            } else {
                MAX_MSG_TTL
            }
        {
            return fail("ttl too large");
        }
        let mut stored_event_ts = now;
        if kind == Some("msg") {
            let keeping = self.limits.keep_offline.load(Ordering::Relaxed);
            let Some(store) = self.store.as_ref().filter(|_| keeping) else {
                return fail("store-and-forward disabled");
            };
            // Shared with other puts, never with a rewrite of the queue (see `barrier`).
            let _shared = self
                .barrier
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut shard = lock(self.shard(mailbox));
            let q = shard.queues.entry(mailbox.to_owned()).or_default();
            // A stored message is told apart by its id AND its content: the apps number their puts per process, so two
            // senders (or one sender after a restart) reuse an id for different messages, and both must be kept. The very
            // same message sent again (a retry) is kept once and not announced again.
            let exists = q.iter().any(|i| i.id == id && i.blob == blob);
            if exists {
                let empty = q.is_empty();
                drop(shard);
                let _ = empty;
                self.stats.put.fetch_add(1, Ordering::Relaxed);
                conn.send(json!({ "op": "ok", "id": id }).to_string());
                return;
            }
            if q.len() >= MAX_PER_MAILBOX {
                return self.drop_empty(&mut shard, mailbox, || fail("mailbox full"));
            }
            if !q.is_empty()
                && q.iter().filter(|i| i.ip == ip).count() >= self.cfg.max_per_mailbox_per_ip
            {
                return fail("mailbox quota for this address");
            }
            if !self.take_ip_share(ip, blob.len()) {
                return self
                    .drop_empty(&mut shard, mailbox, || fail("relay quota for this address"));
            }
            if !self.reserve(blob.len()) {
                self.give_ip_share(ip, blob.len());
                return self.drop_empty(&mut shard, mailbox, || fail("relay full"));
            }
            let exp = now + ttl * 1000;
            let stored = match store.lock() {
                Ok(mut s) => s.append_put(mailbox, id, blob, now, exp),
                Err(poisoned) => poisoned
                    .into_inner()
                    .append_put(mailbox, id, blob, now, exp),
            };
            if !stored {
                self.release(blob.len());
                self.give_ip_share(ip, blob.len());
                return self.drop_empty(&mut shard, mailbox, || fail("storage error"));
            }
            if let Some(q) = shard.queues.get_mut(mailbox) {
                q.push(Item {
                    id: id.to_owned(),
                    blob: blob.to_owned(),
                    ts: now,
                    exp,
                    ip: ip.to_owned(),
                });
            }
            stored_event_ts = now;
        }
        self.stats.put.fetch_add(1, Ordering::Relaxed);
        if kind == Some("msg") {
            if let Some(push) = &self.push {
                push.accepted(mailbox, now);
            }
        }
        // Everyone listening gets it (a copy of each connection's handle, so no lock is held while sending).
        let listeners: Vec<Conn> = lock(self.shard(mailbox))
            .subs
            .get(mailbox)
            .cloned()
            .unwrap_or_default();
        if !listeners.is_empty() {
            let event: Arc<str> = json!({ "op": "event", "mailbox": mailbox, "id": id, "blob": blob, "ts": stored_event_ts }).to_string().into();
            self.stats
                .delivered
                .fetch_add(listeners.len() as u64, Ordering::Relaxed);
            for l in &listeners {
                l.send(event.clone());
            }
        }
        // `delivered`: how many connections were handed it just now (a live-only `sig` that nobody heard is "ok" too, but the
        // sender can tell).
        conn.send(json!({ "op": "ok", "id": id, "delivered": listeners.len() }).to_string());
    }

    /// A mailbox the failed put created for nothing is not left behind; then the failure is reported.
    fn drop_empty(&self, shard: &mut Shard, mailbox: &str, report: impl FnOnce()) {
        if shard.queues.get(mailbox).is_some_and(Vec::is_empty) {
            shard.queues.remove(mailbox);
        }
        report();
    }

    /// Drops what has expired and forgets old rate counters.
    pub fn sweep(&self, now: i64) {
        if let Some(n) = &self.nostr {
            n.sweep(now / 1000);
        }
        if let Some(store) = &self.store {
            lock(store).sync();
        }
        for shard in &self.shards {
            let mut s = lock(shard);
            let mut freed = 0usize;
            let mut gone = 0usize;
            let mut expired: Vec<(String, usize)> = Vec::new();
            s.queues.retain(|_, q| {
                q.retain(|it| {
                    let keep = it.exp > now;
                    if !keep {
                        freed += it.blob.len();
                        gone += 1;
                        if !it.ip.is_empty() {
                            expired.push((it.ip.clone(), it.blob.len()));
                        }
                    }
                    keep
                });
                !q.is_empty()
            });
            for (ip, len) in expired {
                self.give_ip_share(&ip, len);
            }
            self.bytes.fetch_sub(
                freed.min(self.bytes.load(Ordering::Relaxed)),
                Ordering::Relaxed,
            );
            self.queued.fetch_sub(
                gone.min(self.queued.load(Ordering::Relaxed)),
                Ordering::Relaxed,
            );
        }
        lock(&self.rates).retain(|_, (_, reset)| *reset > now);
    }

    /// Rewrites the log from what is held (drops what expired). True when the new log is in place (or there is no log).
    pub fn compact(&self, now: i64) -> bool {
        if let Some(n) = &self.nostr {
            n.compact();
        }
        // Alone: every message acknowledged so far is in the shards, and none arrives between the snapshot and the file.
        let _alone = self
            .barrier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.rewrite_queue(now)
    }

    /// Like [`Self::compact`], calling `between` after the snapshot is taken and before the file is replaced: the moment a
    /// put used to be able to slip in unseen. For tests.
    #[doc(hidden)]
    pub fn compact_with_pause(&self, now: i64, between: &dyn Fn()) -> bool {
        let _alone = self
            .barrier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.rewrite_queue_with(now, Some(between))
    }

    /// The snapshot and the rewrite (the caller holds the barrier).
    fn rewrite_queue(&self, now: i64) -> bool {
        self.rewrite_queue_with(now, None)
    }

    fn rewrite_queue_with(&self, now: i64, between: Option<&dyn Fn()>) -> bool {
        let Some(store) = &self.store else {
            return true;
        };
        if let Some(between) = between {
            between();
        }
        let live = self.shards.iter().flat_map(|shard| {
            let mut entries = Vec::new();
            for (mailbox, queue) in &lock(shard).queues {
                entries.extend(queue.iter().filter(|item| item.exp > now).map(|item| {
                    (
                        mailbox.clone(),
                        item.id.clone(),
                        item.blob.clone(),
                        item.ts,
                        item.exp,
                    )
                }));
            }
            entries
        });
        lock(store).rewrite_iter(live)
    }

    pub(crate) fn has_queue_store(&self) -> bool {
        self.store.is_some()
    }

    pub(crate) fn snapshot_queue(&self, to: &std::path::Path) -> Result<(), String> {
        let _alone = self
            .barrier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(store) = &self.store {
            lock(store).snapshot_to(to)?;
        }
        Ok(())
    }

    /// Final compaction and release of the queue's folder (the server is stopping).
    pub fn close(&self, now: i64) {
        if let Some(n) = &self.nostr {
            n.compact();
        }
        let _alone = self
            .barrier
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.rewrite_queue(now);
        if let Some(store) = &self.store {
            lock(store).close();
        }
    }

    /// The numbers `/healthz` reports (counters only; nothing about people).
    /// Bytes waiting to be written to connections, in all, and the handle each connection adds to.
    pub fn out_total(&self) -> &Arc<AtomicUsize> {
        &self.out_total
    }

    pub fn stall_ms(&self) -> u64 {
        self.cfg.stall_secs.saturating_mul(1000)
    }

    pub fn out_limit(&self) -> (usize, usize) {
        (self.cfg.max_buffered_per_conn, self.cfg.backpressure_bytes)
    }

    pub fn health(&self) -> Value {
        let mut v = json!({
            "ok": true,
            "queued": self.queued(),
            "mailboxes": self.mailbox_count(),
            "connections": self.stats.connections.load(Ordering::Relaxed),
            "open_connections": self.open_connections(),
            "put": self.stats.put.load(Ordering::Relaxed),
            "delivered": self.stats.delivered.load(Ordering::Relaxed),
            "rejected": self.stats.rejected.load(Ordering::Relaxed),
        });
        if let (Some(n), Some(o)) = (&self.nostr, v.as_object_mut()) {
            o.insert("nostr".into(), n.counters());
        }
        if let (Some(store), Some(o)) = (&self.store, v.as_object_mut()) {
            let st = lock(store);
            o.insert(
                "storage".into(),
                json!({ "ok": st.healthy() && st.sync_errors() == 0, "durable": st.durable(), "sync_errors": st.sync_errors() }),
            );
        }
        v
    }
}

impl std::fmt::Debug for Relay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Relay")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_replay_cut_short_asks_again_and_goes_on_where_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = RelayConfig {
            rate_limit: 1_000_000,
            ..RelayConfig::default()
        };
        let relay = Relay::new(cfg, Some(Store::open(dir.path()).unwrap()), 1_000);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = Conn {
            id: 1,
            tx,
            pending: Arc::new(AtomicUsize::new(0)),
            total: Arc::new(AtomicUsize::new(0)),
            // A quarter of this is a bit more than two blobs.
            limit: 4 * 2_500,
            kick: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut s = Session::default();
        let blob = "A".repeat(1_000);
        // Two at the same moment, then three more: a cut must not fall between the first two.
        for (i, ts) in [(0, 10), (1, 10), (2, 11), (3, 12), (4, 13)] {
            let put = json!({ "op": "put", "mailbox": "mb", "id": format!("m{i}"), "blob": blob, "ttl": 600, "kind": "msg" });
            relay.frame(&conn, &mut s, "", &put.to_string(), ts);
        }
        let mut drain = |conn: &Conn| {
            let mut got = Vec::new();
            while let Ok(Out::Text(t)) = rx.try_recv() {
                conn.pending.fetch_sub(t.len(), Ordering::AcqRel);
                got.push(serde_json::from_str::<Value>(&t).unwrap());
            }
            got
        };
        drain(&conn);
        let mut ids = Vec::new();
        // A live event moved the client's position past everything: the continuation still wins.
        let mut since = 0;
        for _ in 0..10 {
            let sub = json!({ "op": "sub", "mailbox": "mb", "since": since });
            relay.frame(&conn, &mut s, "", &sub.to_string(), 20);
            since = 13;
            let got = drain(&conn);
            ids.extend(
                got.iter()
                    .filter(|v| v["op"] == "event")
                    .map(|v| v["id"].as_str().unwrap().to_owned()),
            );
            let last = got.last().unwrap();
            if last["op"] == "ok" {
                break;
            }
            assert_eq!(last["op"], "err");
            assert_eq!(last["mailbox"], "mb");
        }
        assert_eq!(ids, ["m0", "m1", "m2", "m3", "m4"]);
    }

    #[test]
    fn a_frame_that_panics_keeps_the_session_so_leaving_frees_its_subscriptions() {
        let dir = tempfile::tempdir().unwrap();
        let relay = Relay::new(
            RelayConfig::default(),
            Some(Store::open(dir.path()).unwrap()),
            1_000,
        );
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = Conn {
            id: 7,
            tx,
            pending: Arc::new(AtomicUsize::new(0)),
            total: Arc::new(AtomicUsize::new(0)),
            limit: 1 << 20,
            kick: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let mut s = Session::default();
        relay.frame(
            &conn,
            &mut s,
            "",
            &json!({ "op": "sub", "mailbox": "mb" }).to_string(),
            1,
        );
        assert_eq!(relay.mailboxes.load(Ordering::Relaxed), 1);
        relay.frame(&conn, &mut s, "", "panic", 2);
        assert!(s.mailboxes.contains("mb"), "the session survived the panic");
        relay.leave("", &conn, &mut s);
        assert_eq!(relay.mailboxes.load(Ordering::Relaxed), 0);
    }
}
