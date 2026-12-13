//! The event database on disk must behave exactly like the in-memory store. A long run of random operations (new events,
//! replaceable and addressable ones, deletions, requests to vanish, bans, expiry, sweeps) is applied to both, and after
//! every step their answers must be the same. Then: what is on disk is still there after the store is closed and opened.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use k256::schnorr::SigningKey;
use privcord_server::nostr::{
    event::{hex, Event},
    filter::Filter,
    store::Store,
};
use privcord_server::record::Codec;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

fn key() -> SigningKey {
    loop {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).unwrap();
        if let Ok(k) = SigningKey::from_bytes(&k256::FieldBytes::from(b)) {
            return k;
        }
    }
}

fn make(
    k: &SigningKey,
    kind: u64,
    created_at: i64,
    tags: Vec<Vec<String>>,
    content: &str,
) -> Arc<Event> {
    let pubkey = hex(&k.verifying_key().to_bytes());
    let id: [u8; 32] = Sha256::digest(
        json!([0, pubkey, created_at, kind, tags, content])
            .to_string()
            .as_bytes(),
    )
    .into();
    let mut aux = [0u8; 32];
    getrandom::fill(&mut aux).unwrap();
    let sig = k.sign_raw(&id, &aux).unwrap();
    let v = json!({ "id": hex(&id), "pubkey": pubkey, "created_at": created_at, "kind": kind, "tags": tags, "content": content, "sig": hex(&sig.to_bytes()) });
    Arc::new(Event::parse(&v).unwrap())
}

/// A small deterministic stream of choices (the events themselves are signed with random keys).
struct Dice(u64);
impl Dice {
    fn next(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

fn tag(a: &str, b: &str) -> Vec<String> {
    vec![a.to_owned(), b.to_owned()]
}

fn filter(v: Value) -> Filter {
    Filter::parse(&v).unwrap()
}

fn ids(s: &Store, f: &Filter, now: i64) -> Vec<String> {
    s.query(f, now, 500).iter().map(|e| hex(&e.id)).collect()
}

#[test]
fn the_disk_store_answers_exactly_like_the_memory_store() {
    let dir = tempfile::tempdir().unwrap();
    let mem = Store::open(None, 0).unwrap();
    let disk = Store::open_disk(dir.path(), 0, Arc::new(Codec::plain())).unwrap();
    let authors: Vec<SigningKey> = (0..4).map(|_| key()).collect();
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let base = 1_700_000_000_i64;
    let mut made: Vec<Arc<Event>> = Vec::new();
    let filters: Vec<Filter> = vec![
        filter(json!({})),
        filter(json!({ "kinds": [1] })),
        filter(json!({ "kinds": [0, 3, 10002] })),
        filter(json!({ "kinds": [30023] })),
        filter(json!({ "#t": ["a"] })),
        filter(json!({ "#t": ["a", "b"], "limit": 7 })),
        filter(json!({ "#d": ["x"] })),
        filter(json!({ "since": base + 10, "until": base + 30 })),
        filter(json!({ "kinds": [1], "#t": ["c"], "limit": 3 })),
        filter(json!({ "kinds": [1059] })),
    ];
    for step in 0..600 {
        let author = &authors[dice.next(4) as usize];
        let at = base + dice.next(60) as i64;
        let (e, ban): (Option<Arc<Event>>, Option<usize>) = match dice.next(12) {
            0..=4 => {
                let t = ["a", "b", "c"][dice.next(3) as usize];
                (
                    Some(make(
                        author,
                        1,
                        at,
                        vec![tag("t", t)],
                        &format!("note {step}"),
                    )),
                    None,
                )
            }
            5 => (
                Some(make(
                    author,
                    [0, 3, 10002][dice.next(3) as usize],
                    at,
                    vec![],
                    &format!("meta {step}"),
                )),
                None,
            ),
            6 => {
                let d = ["x", "y"][dice.next(2) as usize];
                (
                    Some(make(
                        author,
                        30023,
                        at,
                        vec![tag("d", d), tag("t", "a")],
                        &format!("long {step}"),
                    )),
                    None,
                )
            }
            7 if !made.is_empty() => {
                // A deletion naming an event (maybe somebody else's) and an address.
                let target = &made[dice.next(made.len() as u64) as usize];
                let tags = vec![
                    tag("e", &hex(&target.id)),
                    tag("a", &format!("30023:{}:x", hex(&target.pubkey))),
                ];
                (Some(make(author, 5, at + 5, tags, "")), None)
            }
            8 if dice.next(8) == 0 => (
                Some(make(
                    author,
                    62,
                    at + 10,
                    vec![tag("relay", "ALL_RELAYS")],
                    "",
                )),
                None,
            ),
            9 => {
                let to = hex(&authors[dice.next(4) as usize].verifying_key().to_bytes());
                (
                    Some(make(author, 1059, at, vec![tag("p", &to)], "wrapped")),
                    None,
                )
            }
            10 => {
                let exp = if dice.next(2) == 0 {
                    base + 5
                } else {
                    base + 100_000
                };
                (
                    Some(make(
                        author,
                        1,
                        at,
                        vec![tag("t", "b"), tag("expiration", &exp.to_string())],
                        "short lived",
                    )),
                    None,
                )
            }
            _ if !made.is_empty() => (None, Some(dice.next(made.len() as u64) as usize)),
            _ => (None, None),
        };
        if let Some(e) = e {
            made.push(e.clone());
            assert_eq!(
                mem.insert(e.clone()),
                disk.insert(e),
                "step {step}: the two stores disagree on an event"
            );
        } else if let Some(i) = ban {
            let id = made[i].id;
            if dice.next(3) == 0 {
                assert_eq!(
                    mem.unban_event(&id),
                    disk.unban_event(&id),
                    "step {step}: unban"
                );
            } else {
                assert_eq!(mem.ban_event(&id), disk.ban_event(&id), "step {step}: ban");
            }
        }
        if step % 40 == 39 {
            let now = base + 20;
            assert_eq!(
                mem.sweep(now, 0, 0),
                disk.sweep(now, 0, 0),
                "step {step}: sweep"
            );
        }
        if step % 25 == 24 {
            let now = base + 20;
            assert_eq!(mem.len(), disk.len(), "step {step}: how many events");
            assert_eq!(mem.bytes(), disk.bytes(), "step {step}: how many bytes");
            for (i, f) in filters.iter().enumerate() {
                assert_eq!(
                    ids(&mem, f, now),
                    ids(&disk, f, now),
                    "step {step}: filter {i}"
                );
            }
            assert_eq!(
                mem.banned_events(),
                disk.banned_events(),
                "step {step}: bans"
            );
        }
    }
    assert!(mem.len() > 20, "the run kept some events ({})", mem.len());
}

#[test]
fn the_size_cap_drops_the_oldest_first_on_both() {
    let dir = tempfile::tempdir().unwrap();
    let k = key();
    let one = make(&k, 1, 1_700_000_000, vec![], "x".repeat(300).as_str());
    let cap = one.size() * 5;
    let mem = Store::open(None, cap).unwrap();
    let disk = Store::open_disk(dir.path(), cap, Arc::new(Codec::plain())).unwrap();
    for i in 0..12 {
        let e = make(&k, 1, 1_700_000_000 + i, vec![], "x".repeat(300).as_str());
        assert_eq!(mem.insert(e.clone()), disk.insert(e));
    }
    assert_eq!(mem.len(), disk.len());
    let f = filter(json!({}));
    assert_eq!(ids(&mem, &f, 0), ids(&disk, &f, 0));
    assert!(disk.len() <= 5);
}

#[test]
fn what_is_on_disk_survives_closing_and_opening_the_store() {
    let dir = tempfile::tempdir().unwrap();
    let k = key();
    let a = make(&k, 1, 1_700_000_000, vec![tag("t", "keep")], "kept");
    let doomed = make(&k, 1, 1_700_000_001, vec![], "deleted");
    let banned = make(&k, 1, 1_700_000_002, vec![], "banned");
    {
        let s = Store::open_disk(dir.path(), 0, Arc::new(Codec::plain())).unwrap();
        for e in [&a, &doomed, &banned] {
            s.insert(e.clone());
        }
        s.insert(make(
            &k,
            5,
            1_700_000_003,
            vec![tag("e", &hex(&doomed.id))],
            "",
        ));
        s.ban_event(&banned.id);
        assert!(s.sync());
        s.close();
    }
    let s = Store::open_disk(dir.path(), 0, Arc::new(Codec::plain())).unwrap();
    assert_eq!(
        s.len(),
        2,
        "the kept event and the deletion are still there"
    );
    assert_eq!(
        ids(&s, &filter(json!({ "#t": ["keep"] })), 0),
        vec![hex(&a.id)]
    );
    // What was deleted or banned stays refused after a restart.
    assert_eq!(
        s.insert(doomed),
        privcord_server::nostr::store::Put::Deleted
    );
    assert_eq!(
        s.insert(banned),
        privcord_server::nostr::store::Put::Deleted
    );
}

#[test]
fn a_closed_store_does_nothing_instead_of_failing_loudly() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open_disk(dir.path(), 0, Arc::new(Codec::plain())).unwrap();
    s.close();
    let e = make(&key(), 1, 1_700_000_000, vec![], "late");
    assert_eq!(s.insert(e), privcord_server::nostr::store::Put::Failed);
    assert!(s.query(&filter(json!({})), 0, 10).is_empty());
}

use privcord_server::nostr::store::Put;

/// Both stores, each in its own folder, to be reopened after anything that must survive.
fn both(dir: &std::path::Path, cap: usize) -> [(&'static str, Store); 2] {
    let (m, d) = (dir.join("mem"), dir.join("disk"));
    [
        ("memory", Store::open(Some(&m), cap).unwrap()),
        (
            "disk",
            Store::open_disk(&d, cap, Arc::new(Codec::plain())).unwrap(),
        ),
    ]
}

fn reopen(dir: &std::path::Path, which: &str, cap: usize) -> Store {
    if which == "memory" {
        Store::open(Some(&dir.join("mem")), cap).unwrap()
    } else {
        Store::open_disk(&dir.join("disk"), cap, Arc::new(Codec::plain())).unwrap()
    }
}

#[test]
fn an_event_too_big_for_the_cap_is_refused_and_nothing_old_is_evicted() {
    let dir = tempfile::tempdir().unwrap();
    let k = key();
    let small = |i: i64| make(&k, 1, 1_700_000_000 + i, vec![], "x".repeat(200).as_str());
    let cap = small(0).size() * 5;
    for (name, s) in both(dir.path(), cap) {
        for i in 0..3 {
            assert_eq!(s.insert(small(i)), Put::Stored, "{name}");
        }
        let huge = make(&k, 1, 1_700_000_100, vec![], "H".repeat(cap).as_str());
        assert_eq!(s.insert(huge), Put::Full, "{name}");
        assert_eq!(
            s.len(),
            3,
            "{name}: nothing was evicted for an event that could not fit"
        );
    }
}

#[test]
fn a_refused_deleting_event_does_not_delete_anything() {
    // A kind-5 event that is too big for the cap is refused: the event it names must still be there.
    let dir = tempfile::tempdir().unwrap();
    let k = key();
    let cap = 2_000;
    for (name, s) in both(dir.path(), cap) {
        let target = make(&k, 1, 1_700_000_000, vec![], "keep me");
        assert_eq!(s.insert(target.clone()), Put::Stored, "{name}");
        let tags = vec![tag("e", &hex(&target.id)), tag("pad", &"p".repeat(cap))];
        let del = make(&k, 5, 1_700_000_001, tags, "");
        assert_eq!(s.insert(del), Put::Full, "{name}");
        assert_eq!(s.len(), 1, "{name}: the target is still stored");
        assert_eq!(s.insert(target), Put::Duplicate, "{name}");
    }
}

#[test]
fn deletions_and_requests_to_vanish_survive_clearing_compaction_and_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (key(), key());
    for (name, s) in both(dir.path(), 0) {
        // A deletion of an event that was stored, and an author who asked to vanish.
        let doomed = make(&a, 1, 1_700_000_000, vec![], "doomed");
        assert_eq!(s.insert(doomed.clone()), Put::Stored, "{name}");
        let del = make(&a, 5, 1_700_000_010, vec![tag("e", &hex(&doomed.id))], "");
        assert_eq!(s.insert(del), Put::Stored, "{name}");
        let old = make(&b, 1, 1_700_000_005, vec![], "before vanishing");
        assert_eq!(s.insert(old), Put::Stored, "{name}");
        let vanish = make(&b, 62, 1_700_000_020, vec![tag("relay", "ALL_RELAYS")], "");
        assert_eq!(s.insert(vanish), Put::Stored, "{name}");
        // Clearing removes the events themselves, the deleting and vanishing ones included.
        s.clear();
        assert_eq!(s.len(), 0, "{name}");
        assert!(s.sync());
        drop(s);
        let s = reopen(dir.path(), name, 0);
        let again = make(&a, 1, 1_700_000_000, vec![], "doomed");
        assert_eq!(
            s.insert(again),
            Put::Deleted,
            "{name}: still deleted after clear and restart"
        );
        let older = make(&b, 1, 1_700_000_015, vec![], "published before the request");
        assert_eq!(
            s.insert(older),
            Put::Deleted,
            "{name}: still vanished after clear and restart"
        );
        let newer = make(&b, 1, 1_700_000_030, vec![], "after the request");
        assert_eq!(
            s.insert(newer),
            Put::Stored,
            "{name}: later events are welcome"
        );
    }
}

#[test]
fn many_threads_inserting_at_once_each_get_the_right_answer_and_nothing_is_lost() {
    let dir = tempfile::tempdir().unwrap();
    let s = Arc::new(Store::open_disk(dir.path(), 0, Arc::new(Codec::plain())).unwrap());
    let shared = make(&key(), 1, 1_700_000_000, vec![], "everyone posts this one");
    let (threads, each) = (16usize, 150usize);
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let (s, shared) = (s.clone(), shared.clone());
            std::thread::spawn(move || {
                let k = key();
                let mut stored = 0usize;
                let mut mine = Vec::new();
                for i in 0..each {
                    let e = make(
                        &k,
                        1,
                        1_700_000_100 + (t * each + i) as i64,
                        vec![tag("t", "room")],
                        "x",
                    );
                    assert_eq!(s.insert(e.clone()), Put::Stored);
                    mine.push(hex(&e.id));
                }
                if s.insert(shared) == Put::Stored {
                    stored += 1;
                }
                (stored, mine)
            })
        })
        .collect();
    let mut shared_stored = 0;
    let mut all = Vec::new();
    for h in handles {
        let (stored, mine) = h.join().unwrap();
        shared_stored += stored;
        all.extend(mine);
    }
    assert_eq!(
        shared_stored, 1,
        "exactly one thread stored the shared event"
    );
    assert_eq!(s.len(), threads * each + 1);
    let found: Vec<String> = s
        .query(&filter(json!({ "#t": ["room"], "limit": 5000 })), 0, 5000)
        .iter()
        .map(|e| hex(&e.id))
        .collect();
    assert_eq!(
        found.len(),
        threads * each,
        "every event is findable by its tag"
    );
    for id in all {
        assert!(found.contains(&id), "{id} was lost");
    }
    assert!(s.bytes() > 0);
}

#[test]
fn the_size_cap_holds_when_many_threads_insert_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let probe = make(&key(), 1, 1_700_000_000, vec![], "x".repeat(300).as_str());
    let cap = probe.size() * 40;
    let s = Arc::new(Store::open_disk(dir.path(), cap, Arc::new(Codec::plain())).unwrap());
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let s = s.clone();
            std::thread::spawn(move || {
                let k = key();
                for i in 0..60 {
                    let e = make(
                        &k,
                        1,
                        1_700_000_000 + t * 100 + i,
                        vec![],
                        "x".repeat(300).as_str(),
                    );
                    assert_eq!(s.insert(e), Put::Stored);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert!(s.bytes() <= cap, "{} bytes kept, cap {cap}", s.bytes());
    assert_eq!(
        s.len(),
        s.query(&filter(json!({ "limit": 5000 })), 0, 5000).len()
    );
}

/// Where the time of a stored event goes: `cargo test -p privcord-server --release --test disk_store -- --ignored --nocapture where_the_time`.
#[test]
#[ignore = "measurement, run on purpose"]
fn where_the_time_of_a_stored_event_goes() {
    use std::time::Instant;
    let n = 20_000usize;
    let k = key();
    let values: Vec<Value> = (0..n)
        .map(|i| {
            let e = make(&k, 1, 1_700_000_000 + i as i64, vec![tag("t", "room")], "x");
            serde_json::from_str(&e.json).unwrap()
        })
        .collect();
    let t = Instant::now();
    let events: Vec<Arc<Event>> = values
        .iter()
        .map(|v| Arc::new(Event::parse(v).unwrap()))
        .collect();
    let per = t.elapsed().as_secs_f64() / n as f64;
    println!(
        "parse + id + signature check + re-serialise: {:.0} us per event on one thread",
        per * 1e6
    );
    for threads in [1usize, 4, 16] {
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Store::open_disk(dir.path(), 0, Arc::new(Codec::plain())).unwrap());
        let t = Instant::now();
        let hs: Vec<_> = (0..threads)
            .map(|th| {
                let (s, evs) = (s.clone(), events.clone());
                std::thread::spawn(move || {
                    for e in evs.iter().skip(th).step_by(threads) {
                        assert_eq!(s.insert(e.clone()), Put::Stored);
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        println!(
            "store.insert alone, {threads:>2} threads: {:.0} events/s",
            n as f64 / t.elapsed().as_secs_f64()
        );
    }
}

/// A profile of parsing alone (no client, no store): `perf record` this one.
#[test]
#[ignore = "measurement, run on purpose"]
fn parse_only_for_profiling() {
    let k = key();
    let values: Vec<Value> = (0..200)
        .map(|i| {
            let e = make(&k, 1, 1_700_000_000 + i, vec![tag("t", "room")], "x");
            serde_json::from_str(&e.json).unwrap()
        })
        .collect();
    let t = std::time::Instant::now();
    let mut n = 0;
    for _ in 0..100 {
        for v in &values {
            n += Event::parse(v).unwrap().tags.len();
        }
    }
    println!(
        "{} parses, {:.0} us each",
        200 * 100,
        t.elapsed().as_secs_f64() / 20_000.0 * 1e6
    );
    assert!(n > 0);
}

#[test]
fn deletions_of_unknown_ids_cannot_crowd_out_real_ones() {
    let dir = tempfile::tempdir().unwrap();
    let (alice, mallory) = (key(), key());
    for (name, s) in both(dir.path(), 0) {
        // A real deletion: Alice's event was here.
        let doomed = make(&alice, 1, 1_700_000_000, vec![], "doomed");
        assert_eq!(s.insert(doomed.clone()), Put::Stored, "{name}");
        let del = make(
            &alice,
            5,
            1_700_000_010,
            vec![tag("e", &hex(&doomed.id))],
            "",
        );
        assert_eq!(s.insert(del), Put::Stored, "{name}");
        // A deletion that arrives before its event.
        let early = make(
            &alice,
            1,
            1_700_000_001,
            vec![],
            "deleted before it arrived",
        );
        let del = make(
            &alice,
            5,
            1_700_000_011,
            vec![tag("e", &hex(&early.id))],
            "",
        );
        assert_eq!(s.insert(del), Put::Stored, "{name}");
        // Mallory names 51,200 random ids (more than the 50,000 kept for unknown targets).
        for i in 0..400 {
            let tags = (0..128)
                .map(|_| {
                    let mut id = [0u8; 32];
                    getrandom::fill(&mut id).unwrap();
                    tag("e", &hex(&id))
                })
                .collect();
            let flood = make(&mallory, 5, 1_700_000_100 + i, tags, "");
            assert_eq!(s.insert(flood), Put::Stored, "{name}");
        }
        let again = make(&alice, 1, 1_700_000_000, vec![], "doomed");
        assert_eq!(
            s.insert(again),
            Put::Deleted,
            "{name}: the real deletion stays"
        );
        assert_eq!(
            s.insert(early),
            Put::Stored,
            "{name}: the oldest deletion of an unknown id made room"
        );
        // Someone with nothing here asks to vanish: still honoured.
        let bob = key();
        let vanish = make(
            &bob,
            62,
            1_700_000_020,
            vec![tag("relay", "ALL_RELAYS")],
            "",
        );
        assert_eq!(s.insert(vanish), Put::Stored, "{name}");
        let older = make(
            &bob,
            1,
            1_700_000_015,
            vec![],
            "published before the request",
        );
        assert_eq!(s.insert(older), Put::Deleted, "{name}");
    }
}
