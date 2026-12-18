//! The events a Nostr relay keeps: indexed by time, author, kind and tag, with a log on disk.

use super::disk::DiskStore;
use super::event::{Event, Id};
use super::filter::Filter;
use crate::record::{Codec, Decoded};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

type Key = (i64, Id);

#[derive(Default)]
struct Inner {
    by_id: HashMap<Id, Arc<Event>>,
    by_time: BTreeSet<Key>,
    by_author: HashMap<Id, BTreeSet<Key>>,
    by_kind: HashMap<u64, BTreeSet<Key>>,
    by_tag: HashMap<(char, String), BTreeSet<Key>>,
    /// Which event currently holds a replaceable or addressable slot.
    slots: HashMap<(Id, u64, String), Id>,
    expiring: BTreeSet<Key>,
    /// Deletions of events that were here and the asker's own, as (target id, who asked). One entry per asker: somebody
    /// else naming the same id cannot displace the author's own deletion. Bounded.
    deleted: HashSet<(Id, Id)>,
    /// Addresses (author, kind, d tag) of events that were here, deleted up to and including a time (NIP-09 `a` tags).
    /// Bounded.
    deleted_addrs: HashMap<(Id, u64, String), i64>,
    /// Deletions of events that have not arrived (yet), so one that shows up after its deletion is refused. Anybody can
    /// name any id, so these are kept apart: they cannot crowd out the real ones, and the oldest are forgotten first.
    pending_deleted: Recent<(Id, Id), ()>,
    pending_addrs: Recent<(Id, u64, String), i64>,
    /// Events an administrator removed: refused whoever publishes them. Bounded.
    banned: HashSet<Id>,
    /// NIP-62: an author with events here asked to be forgotten up to a time: what they published before is gone and
    /// refused. Bounded: the events that let an author in here are gone after the request, so fresh keys could add
    /// entries for ever; past the bound new ones go to `pending_vanished`.
    vanished: HashMap<Id, i64>,
    /// The same, for authors with nothing here (anybody can make a key and ask): bounded, the oldest forgotten first.
    pending_vanished: Recent<Id, i64>,
    bytes: usize,
}

/// A fixed number of entries, the oldest forgotten first to make room.
#[derive(Default)]
struct Recent<K, V> {
    map: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: std::hash::Hash + Eq + Clone, V: Copy + Ord> Recent<K, V> {
    fn get(&self, k: &K) -> Option<V> {
        self.map.get(k).copied()
    }

    /// Adds `k`, or raises its value to `v`.
    fn put(&mut self, k: K, v: V) {
        if let Some(old) = self.map.get_mut(&k) {
            *old = (*old).max(v);
            return;
        }
        if self.order.len() >= MAX_PENDING {
            if let Some(gone) = self.order.pop_front() {
                self.map.remove(&gone);
            }
        }
        self.order.push_back(k.clone());
        self.map.insert(k, v);
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Put {
    Stored,
    Duplicate,
    /// A newer event already holds this replaceable slot.
    Stale,
    Deleted,
    /// The store is at its size limit and this event alone is too big to keep.
    Full,
    /// The disk refused the write (full, or failing): the event is not kept, so it is not confirmed either.
    Failed,
}

pub struct MemStore {
    inner: RwLock<Inner>,
    log: Option<Mutex<std::fs::File>>,
    path: Option<PathBuf>,
    /// The most bytes of events to hold (0: no limit); the oldest go first when it is exceeded.
    max_bytes: usize,
    lines: std::sync::atomic::AtomicUsize,
    /// How each record is written (a check, and encryption with a key).
    codec: Arc<Codec>,
    /// Records that could not be trusted when the log was read (skipped).
    corrupt: std::sync::atomic::AtomicUsize,
    /// A failed write could not be cut off again, or the log could not be reopened after a rewrite: nothing more is
    /// accepted until a rewrite makes it whole (otherwise the next event would be glued to a torn one, or written to a
    /// file nobody reads at the next start).
    broken: std::sync::atomic::AtomicBool,
}

const LABEL: &str = "nostr-events";

impl std::fmt::Debug for MemStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nostr::MemStore")
    }
}

pub(super) const MAX_TOMBSTONES: usize = 500_000;
/// The most deletions (and requests to vanish) kept for targets this relay does not hold, per kind of target.
pub(super) const MAX_PENDING: usize = 50_000;
/// The longest d-tag a deletion by address is remembered for (real ones are short identifiers).
pub(super) const MAX_DTAG_BYTES: usize = 256;
/// The most index entries one query looks at, however many events there are: a wide or hostile filter cannot hold the
/// store's lock for long.
pub(super) const MAX_SCAN: usize = 200_000;
/// The most events COUNT will count.
pub(super) const MAX_COUNT: usize = 100_000;

pub(super) fn tag_keys(e: &Event) -> impl Iterator<Item = (char, String)> + '_ {
    e.tags.iter().filter_map(|t| {
        let name = t.first()?;
        let mut c = name.chars();
        let (Some(letter), None) = (c.next(), c.next()) else {
            return None;
        };
        letter
            .is_ascii_alphabetic()
            .then(|| (letter, t.get(1).cloned().unwrap_or_default()))
    })
}

impl Inner {
    fn add(&mut self, e: Arc<Event>) {
        let key = (e.created_at, e.id);
        self.by_time.insert(key);
        self.by_author.entry(e.pubkey).or_default().insert(key);
        self.by_kind.entry(e.kind).or_default().insert(key);
        for t in tag_keys(&e) {
            self.by_tag.entry(t).or_default().insert(key);
        }
        if let Some(exp) = e.expiration() {
            self.expiring.insert((exp, e.id));
        }
        if let Some(slot) = e.replace_key() {
            self.slots.insert(slot, e.id);
        }
        self.bytes += e.size();
        self.by_id.insert(e.id, e);
    }

    /// NIP-62 request to vanish: everything the author published up to now goes, and so do the gift wraps (kind 1059) sent
    /// to them; older events of theirs that arrive later are refused.
    fn vanish(&mut self, req: &Event) {
        let known = self.vanished.contains_key(&req.pubkey);
        if known
            || (self.by_author.contains_key(&req.pubkey) && self.vanished.len() < MAX_TOMBSTONES)
        {
            let t = self.vanished.entry(req.pubkey).or_insert(0);
            *t = (*t).max(req.created_at);
        } else {
            self.pending_vanished.put(req.pubkey, req.created_at);
        }
        let mut gone: Vec<Id> = self
            .by_author
            .get(&req.pubkey)
            .map(|s| {
                s.iter()
                    .filter(|k| k.0 <= req.created_at)
                    .map(|k| k.1)
                    .collect()
            })
            .unwrap_or_default();
        let to = ('p', super::event::hex(&req.pubkey));
        if let Some(s) = self.by_tag.get(&to) {
            gone.extend(
                s.iter()
                    .filter(|k| k.0 <= req.created_at)
                    .map(|k| k.1)
                    .filter(|id| self.by_id.get(id).is_some_and(|e| e.kind == 1059)),
            );
        }
        for id in gone {
            self.remove(&id);
        }
    }

    fn remove(&mut self, id: &Id) -> Option<Arc<Event>> {
        let e = self.by_id.remove(id)?;
        let key = (e.created_at, e.id);
        self.by_time.remove(&key);
        if let Some(s) = self.by_author.get_mut(&e.pubkey) {
            s.remove(&key);
            if s.is_empty() {
                self.by_author.remove(&e.pubkey);
            }
        }
        if let Some(s) = self.by_kind.get_mut(&e.kind) {
            s.remove(&key);
            if s.is_empty() {
                self.by_kind.remove(&e.kind);
            }
        }
        for t in tag_keys(&e) {
            if let Some(s) = self.by_tag.get_mut(&t) {
                s.remove(&key);
                if s.is_empty() {
                    self.by_tag.remove(&t);
                }
            }
        }
        if let Some(exp) = e.expiration() {
            self.expiring.remove(&(exp, e.id));
        }
        if let Some(slot) = e.replace_key() {
            if self.slots.get(&slot) == Some(id) {
                self.slots.remove(&slot);
            }
        }
        self.bytes = self.bytes.saturating_sub(e.size());
        Some(e)
    }

    /// Records a deletion: `real` when the asker's own event was here and is now gone.
    fn tombstone(&mut self, id: Id, by: Id, real: bool) {
        let k = (id, by);
        if self.deleted.contains(&k) {
            return;
        }
        if real && self.deleted.len() < MAX_TOMBSTONES {
            self.deleted.insert(k);
        } else {
            self.pending_deleted.put(k, ());
        }
    }

    /// NIP-09: a kind 5 event removes the events it names, if they are the author's own, and refuses them if they arrive
    /// later. Whether the target is known yet does not matter.
    fn apply_deletion(&mut self, d: &Event) {
        // One deletion names at most this many targets: a single event must not be able to fill the record of deletions.
        for t in d.tags.iter().take(128) {
            match (t.first().map(String::as_str), t.get(1)) {
                (Some("e"), Some(id)) => {
                    if let Some(id) = super::event::unhex::<32>(id) {
                        // Somebody else's event: the entry could never refuse anything. A deletion stays.
                        match self.by_id.get(&id).map(|e| (e.pubkey == d.pubkey, e.kind)) {
                            Some((false, _)) => {}
                            Some((true, kind)) => {
                                if kind != 5 {
                                    self.remove(&id);
                                }
                                self.tombstone(id, d.pubkey, true);
                            }
                            None => self.tombstone(id, d.pubkey, false),
                        }
                    }
                }
                (Some("a"), Some(addr)) => {
                    let mut parts = addr.splitn(3, ':');
                    let (Some(kind), Some(pk), Some(dtag)) =
                        (parts.next(), parts.next(), parts.next())
                    else {
                        continue;
                    };
                    let (Ok(kind), Some(pk)) = (kind.parse::<u64>(), super::event::unhex::<32>(pk))
                    else {
                        continue;
                    };
                    // An address is kept as a key of the deletion table, which is limited by count only: a long
                    // d-tag (up to an event's size) let one client fill memory and disk with these records.
                    if pk != d.pubkey || dtag.len() > MAX_DTAG_BYTES {
                        continue;
                    }
                    let slot = (pk, kind, dtag.to_owned());
                    let held = self.slots.get(&slot).copied();
                    if let Some(id) = held {
                        if self
                            .by_id
                            .get(&id)
                            .is_some_and(|e| e.created_at <= d.created_at)
                        {
                            self.remove(&id);
                        }
                    }
                    if !self.deleted_addrs.contains_key(&slot)
                        && (held.is_none() || self.deleted_addrs.len() >= MAX_TOMBSTONES)
                    {
                        self.pending_addrs.put(slot, d.created_at);
                    } else {
                        let until = self
                            .deleted_addrs
                            .get(&slot)
                            .copied()
                            .unwrap_or(i64::MIN)
                            .max(d.created_at);
                        self.deleted_addrs.insert(slot, until);
                    }
                }
                _ => {}
            }
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl MemStore {
    /// A store that keeps its log in `dir` (or only in memory when `dir` is `None`), reading back what it finds. Plain lines
    /// with no check: use [`Store::open_with`] for the settings' codec.
    pub fn open(dir: Option<&std::path::Path>, max_bytes: usize) -> Result<Self, String> {
        Self::open_with(dir, max_bytes, Arc::new(Codec::plain()))
    }

    pub fn open_with(
        dir: Option<&std::path::Path>,
        max_bytes: usize,
        codec: Arc<Codec>,
    ) -> Result<Self, String> {
        let mut store = Self {
            inner: RwLock::new(Inner::default()),
            log: None,
            path: None,
            max_bytes,
            lines: std::sync::atomic::AtomicUsize::new(0),
            codec,
            corrupt: std::sync::atomic::AtomicUsize::new(0),
            broken: std::sync::atomic::AtomicBool::new(false),
        };
        let mut rewrite = false;
        if let Some(dir) = dir {
            crate::fsutil::create_private_dir(dir)?;
            let path = dir.join("nostr-events.jsonl");
            // A crash can leave half a line at the end: cut it, or the next event would be glued to it and lost.
            let cut = crate::fsutil::trim_torn_tail(&path)
                .map_err(|e| format!("could not check {}: {e}", path.display()))?;
            if cut > 0 {
                eprintln!(
                    "privcord-server: cut {cut} bytes of a half-written last line from {}",
                    path.display()
                );
            }
            // Only a missing log is a first start: anything else unreadable would be compacted away as if empty.
            let bytes = match std::fs::read(&path) {
                Ok(b) => Some(b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("could not read {}: {e}", path.display())),
            };
            if let Some(bytes) = bytes {
                let text = String::from_utf8_lossy(&bytes);
                crate::record::check_key(&store.codec, LABEL, &text, &path.display().to_string())?;
                let (mut n, mut corrupt, mut old) = (0, 0usize, 0usize);
                for raw in bytes.split(|b| *b == b'\n') {
                    // A line that is not UTF-8 is one damaged record, not a reason to drop the whole log.
                    let Ok(line) = std::str::from_utf8(raw) else {
                        corrupt += 1;
                        continue;
                    };
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    if line.is_empty() {
                        continue;
                    }
                    let payload = match store.codec.decode(LABEL, line) {
                        Decoded::Payload(p) => p,
                        Decoded::Corrupt => {
                            corrupt += 1;
                            continue;
                        }
                        Decoded::NeedsKey => {
                            return Err(format!(
                            "{} is encrypted but no storage key is set (storage.key_file or {})",
                            path.display(),
                            "the storage.key_env variable"
                        ))
                        }
                    };
                    if !store.codec.is_current(line) {
                        old += 1;
                    }
                    let Ok(v) = serde_json::from_str::<serde_json::Value>(&payload) else {
                        corrupt += 1;
                        continue;
                    };
                    if let Some(id) = v
                        .get("ban")
                        .and_then(serde_json::Value::as_str)
                        .and_then(super::event::unhex::<32>)
                    {
                        store.ban_inner(id);
                        n += 1;
                    } else if let Some(id) = v
                        .get("unban")
                        .and_then(serde_json::Value::as_str)
                        .and_then(super::event::unhex::<32>)
                    {
                        store
                            .inner
                            .write()
                            .unwrap_or_else(PoisonError::into_inner)
                            .banned
                            .remove(&id);
                        n += 1;
                    } else if let Some(t) = v.get("tomb").and_then(serde_json::Value::as_array) {
                        if let (Some(id), Some(asker)) = (
                            t.first()
                                .and_then(serde_json::Value::as_str)
                                .and_then(super::event::unhex::<32>),
                            t.get(1)
                                .and_then(serde_json::Value::as_str)
                                .and_then(super::event::unhex::<32>),
                        ) {
                            let mut w = store.inner.write().unwrap_or_else(PoisonError::into_inner);
                            if w.deleted.len() < MAX_TOMBSTONES {
                                w.deleted.insert((id, asker));
                            }
                        }
                        n += 1;
                    } else if let Some(t) = v.get("tomba").and_then(serde_json::Value::as_array) {
                        if let (Some(pk), Some(kind), Some(dtag), Some(until)) = (
                            t.first()
                                .and_then(serde_json::Value::as_str)
                                .and_then(super::event::unhex::<32>),
                            t.get(1).and_then(serde_json::Value::as_u64),
                            t.get(2).and_then(serde_json::Value::as_str),
                            t.get(3).and_then(serde_json::Value::as_i64),
                        ) {
                            let mut w = store.inner.write().unwrap_or_else(PoisonError::into_inner);
                            if w.deleted_addrs.len() < MAX_TOMBSTONES {
                                let slot = w
                                    .deleted_addrs
                                    .entry((pk, kind, dtag.to_owned()))
                                    .or_insert(until);
                                *slot = (*slot).max(until);
                            }
                        }
                        n += 1;
                    } else if let Some(t) = v.get("van").and_then(serde_json::Value::as_array) {
                        if let (Some(pk), Some(until)) = (
                            t.first()
                                .and_then(serde_json::Value::as_str)
                                .and_then(super::event::unhex::<32>),
                            t.get(1).and_then(serde_json::Value::as_i64),
                        ) {
                            let mut w = store.inner.write().unwrap_or_else(PoisonError::into_inner);
                            if w.vanished.contains_key(&pk) || w.vanished.len() < MAX_TOMBSTONES {
                                let t = w.vanished.entry(pk).or_insert(until);
                                *t = (*t).max(until);
                            }
                        }
                        n += 1;
                    } else if let Some(t) = v.get("pending").and_then(serde_json::Value::as_array) {
                        // Deletions and requests to vanish whose target was not here (see `compact`).
                        let text = |i: usize| t.get(i).and_then(serde_json::Value::as_str);
                        let key = |i: usize| text(i).and_then(super::event::unhex::<32>);
                        let int = |i: usize| t.get(i).and_then(serde_json::Value::as_i64);
                        let mut w = store.inner.write().unwrap_or_else(PoisonError::into_inner);
                        match (text(0), key(1)) {
                            (Some("e"), Some(id)) => {
                                if let Some(by) = key(2) {
                                    w.pending_deleted.put((id, by), ());
                                }
                            }
                            (Some("a"), Some(pk)) => {
                                let kind = t.get(2).and_then(serde_json::Value::as_u64);
                                if let (Some(kind), Some(dtag), Some(until)) =
                                    (kind, text(3), int(4))
                                {
                                    w.pending_addrs.put((pk, kind, dtag.to_owned()), until);
                                }
                            }
                            (Some("v"), Some(pk)) => {
                                if let Some(until) = int(2) {
                                    w.pending_vanished.put(pk, until);
                                }
                            }
                            _ => {}
                        }
                        n += 1;
                    } else if let Some(e) = Event::parse_trusted(&v) {
                        store.insert_inner(Arc::new(e), false);
                        n += 1;
                    }
                }
                store.lines.store(n, std::sync::atomic::Ordering::Relaxed);
                store
                    .corrupt
                    .store(corrupt, std::sync::atomic::Ordering::Relaxed);
                if corrupt > 0 {
                    // Kept as it was, before the next compaction drops what could not be read: the damage can be looked at.
                    let keep = dir.join(format!(
                        "nostr-events.jsonl.damaged-{}",
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_secs())
                    ));
                    let _ = std::fs::copy(&path, &keep);
                    eprintln!(
                        "privcord-server: {corrupt} damaged records in {} were skipped (a copy is in {})",
                        path.display(),
                        keep.display()
                    );
                }
                rewrite = old > 0 && store.codec.frames();
            }
            let file = crate::fsutil::open_private_writable(&path)
                .map_err(|e| format!("could not open {}: {e}", path.display()))?;
            store.log = Some(Mutex::new(file));
            store.path = Some(path);
        }
        // An older log is rewritten in the shape the settings ask for (checksummed, or encrypted) right away.
        if rewrite {
            store.compact(true);
        }
        Ok(store)
    }

    /// How many records could not be trusted when the log was read.
    pub fn corrupt_lines(&self) -> usize {
        self.corrupt.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Accepts an event in three steps, so a refusal or a failure leaves everything exactly as it was: the checks (nothing
    /// is touched), the write to the log (nothing in memory has changed yet), and only then the changes in memory (which
    /// cannot fail). A replaced event, a deletion, a request to vanish and the eviction of old events all belong to the
    /// third step.
    fn insert_inner(&self, e: Arc<Event>, log: bool) -> Put {
        let mut w = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        if w.by_id.contains_key(&e.id) {
            return Put::Duplicate;
        }
        let tomb = (e.id, e.pubkey);
        if w.banned.contains(&e.id)
            || w.deleted.contains(&tomb)
            || w.pending_deleted.get(&tomb).is_some()
        {
            return Put::Deleted;
        }
        if e.kind != 62
            && w.vanished
                .get(&e.pubkey)
                .copied()
                .max(w.pending_vanished.get(&e.pubkey))
                .is_some_and(|t| e.created_at <= t)
        {
            return Put::Deleted;
        }
        let mut replaces: Option<Id> = None;
        if let Some(slot) = e.replace_key() {
            if w.deleted_addrs
                .get(&slot)
                .copied()
                .max(w.pending_addrs.get(&slot))
                .is_some_and(|until| e.created_at <= until)
            {
                return Put::Deleted;
            }
            if let Some(old_id) = w.slots.get(&slot).copied() {
                if let Some(old) = w.by_id.get(&old_id) {
                    // The newer one wins; at the same second, the lower id.
                    if (old.created_at, std::cmp::Reverse(old.id))
                        >= (e.created_at, std::cmp::Reverse(e.id))
                    {
                        return Put::Stale;
                    }
                }
                replaces = Some(old_id);
            }
        }
        // An event that could never fit is refused before anything old is evicted for it.
        if self.max_bytes > 0 && e.size() > self.max_bytes {
            return Put::Full;
        }
        if log && !self.append_record(&e.json) {
            return Put::Failed;
        }
        if let Some(old_id) = replaces {
            w.remove(&old_id);
        }
        if e.kind == 5 {
            w.apply_deletion(&e);
        }
        if e.kind == 62 {
            w.vanish(&e);
        }
        w.add(e.clone());
        if self.max_bytes > 0 && w.bytes > self.max_bytes {
            // Over the size limit: the oldest events go first (never the one just added: it fits on its own).
            // Only as many as needed are looked at: collecting every id first walked the whole store on each insert
            // once it was full, under the write lock.
            let mut over = w.bytes - self.max_bytes;
            while over > 0 {
                let Some(id) = w.by_time.iter().map(|k| k.1).find(|id| *id != e.id) else {
                    break;
                };
                match w.remove(&id) {
                    Some(gone) => over = over.saturating_sub(gone.size()),
                    None => break,
                }
            }
        }
        Put::Stored
    }

    pub fn insert(&self, e: Arc<Event>) -> Put {
        self.insert_inner(e, true)
    }

    fn append_record(&self, record: &str) -> bool {
        let Some(f) = &self.log else {
            return true;
        };
        let mut file = lock(f);
        if self.broken.load(std::sync::atomic::Ordering::Relaxed) {
            return false;
        }
        let Ok(before) = file.seek(SeekFrom::End(0)) else {
            return false;
        };
        let mut line = self.codec.encode(LABEL, record);
        line.push('\n');
        if file.write_all(line.as_bytes()).is_err() {
            // A partial record would swallow the next one. Stop accepting events if it cannot be cut off.
            if file.set_len(before).is_err() {
                self.broken
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                eprintln!("privcord-server: a write to the event log failed and could not be undone; no more events are accepted until the log is rewritten");
            }
            return false;
        }
        self.lines
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// Asks the disk to keep what has been written so far (a power cut loses at most what came after the last call).
    pub fn sync(&self) -> bool {
        self.log
            .as_ref()
            .is_none_or(|f| lock(f).sync_data().is_ok())
    }

    /// The events an administrator banned (refused whoever publishes them).
    pub fn banned_events(&self) -> Vec<Id> {
        let mut v: Vec<Id> = self
            .inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .banned
            .iter()
            .copied()
            .collect();
        v.sort_unstable();
        v
    }

    /// Takes a ban back: the event may be published (and stored) again. Whether it was banned.
    pub fn unban_event(&self, id: &Id) -> bool {
        let was = self
            .inner
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .banned
            .remove(id);
        if was {
            self.append_record(&format!("{{\"unban\":\"{}\"}}", super::event::hex(id)));
        }
        was
    }

    /// An administrator removes an event for good (moderation): it goes, and nobody can publish it again.
    pub fn ban_event(&self, id: &Id) -> bool {
        let had = self.ban_inner(*id);
        // Written to the log, so the ban survives a restart (and a crash, which would otherwise reload the event).
        self.append_record(&format!("{{\"ban\":\"{}\"}}", super::event::hex(id)));
        had
    }

    fn ban_inner(&self, id: Id) -> bool {
        let mut w = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        let had = w.remove(&id).is_some();
        if w.banned.len() < MAX_TOMBSTONES {
            w.banned.insert(id);
        }
        had
    }

    /// Removes every stored event. Bans and deletions are kept, so what was removed on purpose stays refused.
    pub fn clear(&self) -> usize {
        let removed = {
            let mut w = self.inner.write().unwrap_or_else(PoisonError::into_inner);
            let n = w.by_id.len();
            let keep = (
                std::mem::take(&mut w.deleted),
                std::mem::take(&mut w.deleted_addrs),
                std::mem::take(&mut w.banned),
                std::mem::take(&mut w.vanished),
                std::mem::take(&mut w.pending_deleted),
                std::mem::take(&mut w.pending_addrs),
                std::mem::take(&mut w.pending_vanished),
            );
            *w = Inner::default();
            (
                w.deleted,
                w.deleted_addrs,
                w.banned,
                w.vanished,
                w.pending_deleted,
                w.pending_addrs,
                w.pending_vanished,
            ) = keep;
            n
        };
        self.compact(true);
        removed
    }

    pub fn len(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .by_id
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> usize {
        self.inner
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .bytes
    }

    /// The events that match `f`, newest first, at most `max` of them.
    pub fn query(&self, f: &Filter, now: i64, max: usize) -> Vec<Arc<Event>> {
        let limit = f.limit.map_or(max, |l| l.min(max));
        if limit == 0 {
            return Vec::new();
        }
        let r = self.inner.read().unwrap_or_else(PoisonError::into_inner);
        let live = |e: &Arc<Event>| e.expiration().is_none_or(|x| x > now) && f.matches(e);
        let mut out: Vec<Arc<Event>> = if let Some(ids) = f.exact_ids() {
            ids.iter()
                .filter_map(|id| r.by_id.get(id))
                .filter(|e| live(e))
                .cloned()
                .collect()
        } else {
            let lo = (f.since.unwrap_or(i64::MIN), [0u8; 32]);
            let hi = (f.until.unwrap_or(i64::MAX), [0xffu8; 32]);
            let mut options: Vec<Vec<&BTreeSet<Key>>> = Vec::new();
            for (name, values) in &f.tags {
                options.push(
                    values
                        .iter()
                        .filter_map(|v| r.by_tag.get(&(*name, v.clone())))
                        .collect(),
                );
            }
            if !f.authors.is_empty() && f.authors.iter().all(|a| a.len() == 64) {
                options.push(
                    f.authors
                        .iter()
                        .filter_map(|a| super::event::unhex::<32>(a))
                        .filter_map(|a| r.by_author.get(&a))
                        .collect(),
                );
            }
            if !f.kinds.is_empty() {
                options.push(f.kinds.iter().filter_map(|k| r.by_kind.get(k)).collect());
            }
            // The smallest group of candidate sets that must contain every match.
            let best = options
                .into_iter()
                .min_by_key(|sets| sets.iter().map(|s| s.len()).sum::<usize>());
            let sets = best.unwrap_or_else(|| vec![&r.by_time]);
            let mut found = Vec::new();
            // One budget for the whole filter, so repeating a value cannot multiply the scan.
            let mut steps = 0;
            for set in sets {
                if lo > hi || steps >= MAX_SCAN {
                    break;
                }
                let mut taken = 0;
                for key in set.range(lo..=hi).rev() {
                    if steps >= MAX_SCAN {
                        break;
                    }
                    steps += 1;
                    if let Some(e) = r.by_id.get(&key.1) {
                        if live(e) {
                            found.push(e.clone());
                            taken += 1;
                            if taken >= limit {
                                break;
                            }
                        }
                    }
                }
            }
            found
        };
        out.sort_unstable_by(|a, b| b.created_at.cmp(&a.created_at).then(a.id.cmp(&b.id)));
        out.dedup_by_key(|e| e.id);
        out.truncate(limit);
        out
    }

    pub fn count(&self, filters: &[Filter], now: i64) -> usize {
        let mut seen = HashSet::new();
        for f in filters {
            let g = Filter {
                limit: None,
                ..f.clone()
            };
            for e in self.query(&g, now, MAX_COUNT) {
                seen.insert(e.id);
            }
        }
        seen.len()
    }

    /// Drops what has expired, what is older than `retention_secs` (0: keep), and the oldest beyond `max_events` (0: no cap).
    pub fn sweep(&self, now: i64, retention_secs: i64, max_events: usize) -> usize {
        let mut w = self.inner.write().unwrap_or_else(PoisonError::into_inner);
        let mut gone = 0;
        let expired: Vec<Id> = w
            .expiring
            .range(..=(now, [0xffu8; 32]))
            .map(|k| k.1)
            .collect();
        for id in expired {
            gone += usize::from(w.remove(&id).is_some());
        }
        if retention_secs > 0 {
            let cutoff = now - retention_secs;
            let old: Vec<Id> = w
                .by_time
                .range(..(cutoff, [0u8; 32]))
                .filter_map(|k| w.by_id.get(&k.1))
                .filter(|e| e.replace_key().is_none() && e.kind != 5)
                .map(|e| e.id)
                .collect();
            for id in old {
                gone += usize::from(w.remove(&id).is_some());
            }
        }
        if max_events > 0 && w.by_id.len() > max_events {
            let excess = w.by_id.len() - max_events;
            let oldest: Vec<Id> = w.by_time.iter().take(excess).map(|k| k.1).collect();
            for id in oldest {
                gone += usize::from(w.remove(&id).is_some());
            }
        }
        gone
    }

    /// Rewrites the log with only what is still alive, when it has grown to twice that.
    pub fn compact(&self, force: bool) {
        let (Some(path), Some(log)) = (&self.path, &self.log) else {
            return;
        };
        let live = self.len();
        if !force
            && self.lines.load(std::sync::atomic::Ordering::Relaxed)
                < live.saturating_mul(2).max(10_000)
        {
            return;
        }
        let r = self.inner.read().unwrap_or_else(PoisonError::into_inner);
        let mut text = String::new();
        for id in &r.banned {
            text.push_str(
                &self
                    .codec
                    .encode(LABEL, &format!("{{\"ban\":\"{}\"}}", super::event::hex(id))),
            );
            text.push('\n');
        }
        // What was deleted or asked to vanish stays refused even when the deleting event itself is gone (evicted, expired,
        // or removed by clearing): the disk store keeps these in tables, and both stores must behave the same.
        for (id, asker) in &r.deleted {
            let rec =
                serde_json::json!({ "tomb": [super::event::hex(id), super::event::hex(asker)] });
            text.push_str(&self.codec.encode(LABEL, &rec.to_string()));
            text.push('\n');
        }
        for ((pk, kind, dtag), until) in &r.deleted_addrs {
            let rec = serde_json::json!({ "tomba": [super::event::hex(pk), kind, dtag, until] });
            text.push_str(&self.codec.encode(LABEL, &rec.to_string()));
            text.push('\n');
        }
        for (pk, until) in &r.vanished {
            let rec = serde_json::json!({ "van": [super::event::hex(pk), until] });
            text.push_str(&self.codec.encode(LABEL, &rec.to_string()));
            text.push('\n');
        }
        // The same for targets that were not here, oldest first (so the oldest are still the first forgotten): the deleting
        // event may be gone by the next start, and the disk store keeps these too.
        let mut pending: Vec<serde_json::Value> = Vec::new();
        for (id, by) in &r.pending_deleted.order {
            pending.push(serde_json::json!([
                "e",
                super::event::hex(id),
                super::event::hex(by)
            ]));
        }
        for slot in &r.pending_addrs.order {
            if let Some(until) = r.pending_addrs.get(slot) {
                pending.push(serde_json::json!([
                    "a",
                    super::event::hex(&slot.0),
                    slot.1,
                    slot.2,
                    until
                ]));
            }
        }
        for pk in &r.pending_vanished.order {
            if let Some(until) = r.pending_vanished.get(pk) {
                pending.push(serde_json::json!(["v", super::event::hex(pk), until]));
            }
        }
        for p in pending {
            let rec = serde_json::json!({ "pending": p });
            text.push_str(&self.codec.encode(LABEL, &rec.to_string()));
            text.push('\n');
        }
        for key in &r.by_time {
            if let Some(e) = r.by_id.get(&key.1) {
                text.push_str(&self.codec.encode(LABEL, &e.json));
                text.push('\n');
            }
        }
        // Written to a temporary file, synced, renamed over the log, and the folder synced: a power cut leaves the old log or
        // the new one, never a half-written file.
        if crate::fsutil::write_private_atomic(path, text.as_bytes()).is_ok() {
            match crate::fsutil::open_private_writable(path) {
                Ok(f) => {
                    *lock(log) = f;
                    self.lines.store(live, std::sync::atomic::Ordering::Relaxed);
                    self.broken
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                }
                Err(e) => {
                    // The old handle points at the replaced file: writing to it would lose events at the next start.
                    self.broken
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    eprintln!("privcord-server: could not reopen {} after compacting it ({e}); no more events are accepted", path.display());
                }
            }
        }
    }
}

/// The events a relay keeps: in memory with a log on disk (fast, bounded by memory), or in a database on disk (bounded by
/// the disk). Both behave the same; the same tests run against each.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // one store exists for the whole run; boxing would only add a pointer to every call
pub enum Store {
    Memory(MemStore),
    Disk(DiskStore),
}

macro_rules! each {
    ($self:ident, $s:ident => $e:expr) => {
        match $self {
            Store::Memory($s) => $e,
            Store::Disk($s) => $e,
        }
    };
}

impl Store {
    /// In memory, with a log in `dir` (plain lines).
    pub fn open(dir: Option<&std::path::Path>, max_bytes: usize) -> Result<Self, String> {
        MemStore::open(dir, max_bytes).map(Self::Memory)
    }

    /// In memory, with a log in `dir` written the way the settings ask (checked, or encrypted).
    pub fn open_with(
        dir: Option<&std::path::Path>,
        max_bytes: usize,
        codec: Arc<Codec>,
    ) -> Result<Self, String> {
        MemStore::open_with(dir, max_bytes, codec).map(Self::Memory)
    }

    /// In a database in `dir`: for relays with more events than memory holds.
    pub fn open_disk(
        dir: &std::path::Path,
        max_bytes: usize,
        codec: Arc<Codec>,
    ) -> Result<Self, String> {
        DiskStore::open(dir, max_bytes, codec).map(Self::Disk)
    }

    /// Releases the files (the server is stopping): the database lets go of its lock, so the next start can open it.
    pub fn close(&self) {
        if let Self::Disk(d) = self {
            d.close();
        }
    }

    pub(crate) fn snapshot_log_to(&self, dest: &std::path::Path) -> Result<(), String> {
        if let Self::Memory(store) = self {
            if let (Some(path), Some(log)) = (&store.path, &store.log) {
                // Mutations take the index lock before the file lock. This also serializes against compaction.
                let _index = store.inner.write().unwrap_or_else(PoisonError::into_inner);
                let _file = lock(log);
                if store.broken.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err("cannot back up an unavailable Nostr event log".into());
                }
                std::fs::copy(path, dest).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    /// Copies the event database (disk backend only) for a backup made while the server runs. `Ok(false)`: nothing to copy, the
    /// events are in memory with a log that is part of the data folder.
    pub fn snapshot_to(&self, dest: &std::path::Path) -> Result<bool, String> {
        match self {
            Self::Disk(d) => d.snapshot_to(dest).map(|()| true),
            Self::Memory(_) => Ok(false),
        }
    }

    pub fn is_disk(&self) -> bool {
        matches!(self, Self::Disk(_))
    }

    pub fn corrupt_lines(&self) -> usize {
        each!(self, s => s.corrupt_lines())
    }
    pub fn insert(&self, e: Arc<Event>) -> Put {
        each!(self, s => s.insert(e))
    }
    pub fn sync(&self) -> bool {
        each!(self, s => s.sync())
    }
    pub fn banned_events(&self) -> Vec<Id> {
        each!(self, s => s.banned_events())
    }
    pub fn unban_event(&self, id: &Id) -> bool {
        each!(self, s => s.unban_event(id))
    }
    pub fn ban_event(&self, id: &Id) -> bool {
        each!(self, s => s.ban_event(id))
    }
    pub fn clear(&self) -> usize {
        each!(self, s => s.clear())
    }
    pub fn len(&self) -> usize {
        each!(self, s => s.len())
    }
    pub fn is_empty(&self) -> bool {
        each!(self, s => s.is_empty())
    }
    pub fn bytes(&self) -> usize {
        each!(self, s => s.bytes())
    }
    pub fn query(&self, f: &Filter, now: i64, max: usize) -> Vec<Arc<Event>> {
        each!(self, s => s.query(f, now, max))
    }
    pub fn count(&self, filters: &[Filter], now: i64) -> usize {
        each!(self, s => s.count(filters, now))
    }
    pub fn sweep(&self, now: i64, retention_secs: i64, max_events: usize) -> usize {
        each!(self, s => s.sweep(now, retention_secs, max_events))
    }
    pub fn compact(&self, force: bool) {
        each!(self, s => s.compact(force));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn ev(pubkey: u8, n: u8, kind: u64, created_at: i64) -> Arc<Event> {
        Arc::new(Event {
            id: [n; 32],
            pubkey: [pubkey; 32],
            created_at,
            kind,
            tags: Vec::new(),
            content: String::new(),
            sig: [0; 64],
            json: "{}".into(),
        })
    }

    #[test]
    fn deletions_of_events_never_seen_survive_clearing_and_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let target = ev(7, 9, 1, 100);
        let mut del = (*ev(7, 2, 5, 200)).clone();
        del.tags = vec![vec!["e".into(), super::super::event::hex(&target.id)]];
        let mut vanish = (*ev(8, 3, 62, 200)).clone();
        vanish.tags = vec![vec!["relay".into(), "ALL_RELAYS".into()]];
        {
            let store = MemStore::open(Some(dir.path()), 0).unwrap();
            assert_eq!(store.insert(Arc::new(del)), Put::Stored);
            assert_eq!(store.insert(Arc::new(vanish)), Put::Stored);
            store.clear();
        }
        let store = MemStore::open(Some(dir.path()), 0).unwrap();
        assert_eq!(store.insert(target), Put::Deleted);
        assert_eq!(store.insert(ev(8, 4, 1, 150)), Put::Deleted);
    }

    #[test]
    fn requests_to_vanish_cannot_grow_the_record_for_ever() {
        let store = MemStore::open(None, 0).unwrap();
        {
            let mut w = store.inner.write().unwrap();
            for i in 0..MAX_TOMBSTONES as u64 {
                let mut k = [0xee; 32];
                k[..8].copy_from_slice(&i.to_be_bytes());
                w.vanished.insert(k, 1);
            }
        }
        // A fresh key publishes once, then asks to vanish: one more entry each time, without a bound.
        assert_eq!(store.insert(ev(7, 1, 1, 100)), Put::Stored);
        assert_eq!(store.insert(ev(7, 2, 62, 200)), Put::Stored);
        let w = store.inner.read().unwrap();
        assert_eq!(w.vanished.len(), MAX_TOMBSTONES);
        assert!(
            !w.by_id.contains_key(&[1; 32]),
            "the author's event is gone"
        );
        drop(w);
        // Still refused for now, from the bounded record of the rest.
        assert_eq!(store.insert(ev(7, 3, 1, 150)), Put::Deleted);
    }
}
