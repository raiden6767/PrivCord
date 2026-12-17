//! The group log against the TypeScript traces in `docs/group-vectors.json`: every step's status, effect, roster and name,
//! the final order, heads and effective events must be identical.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::{
    card::ContactCard,
    group::{sign_group_event, AddStatus, EventType, GroupLog, NewEvent, MAX_EVENTS_PER_ACTOR},
    identity::Identity,
    rng::SeededEntropy,
};
use serde_json::Value;

fn vectors() -> Value {
    let root = env!("CARGO_MANIFEST_DIR");
    serde_json::from_str(
        &std::fs::read_to_string(format!("{root}/../../docs/group-vectors.json")).unwrap(),
    )
    .unwrap()
}

fn roster(log: &GroupLog) -> Vec<String> {
    log.state()
        .map(|s| s.members.keys().cloned().collect())
        .unwrap_or_default()
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|s| s.as_str().unwrap().to_owned())
        .collect()
}

/// Scenarios whose last event this log refuses to store, where the TypeScript one stored it without effect.
fn refused(label: &str) -> bool {
    matches!(label, "outsider" | "forged")
}

/// Replay `events` and compare with the TypeScript trace.
fn check(group_id: &str, events: &[Value], expected: &Value, label: &str) {
    let mut log = GroupLog::new(group_id);
    for (i, ev) in events.iter().enumerate() {
        let status = log.add(ev);
        let step = &expected["steps"][i];
        let id = ev["eventId"].as_str().unwrap();
        // The TypeScript log stored events nobody could have signed (an outsider's, a forged signature) without effect;
        // this one refuses to store them, so a member cannot fill the log with them.
        let ts_status = step["status"].as_str().unwrap();
        let want = if refused(label) && i + 1 == events.len() {
            "invalid"
        } else {
            ts_status
        };
        assert_eq!(status.as_str(), want, "{label} step {i} status");
        assert_eq!(
            log.is_effective(id),
            step["effective"].as_bool().unwrap(),
            "{label} step {i} effective"
        );
        assert_eq!(
            roster(&log),
            strings(&step["roster"]),
            "{label} step {i} roster"
        );
        assert_eq!(
            log.state().map(|s| s.name.clone()),
            step["name"].as_str().map(str::to_owned),
            "{label} step {i} name"
        );
    }
    let last = events
        .last()
        .map(|e| e["eventId"].as_str().unwrap().to_owned());
    let mut order = strings(&expected["order"]);
    if refused(label) {
        order.retain(|id| Some(id) != last.as_ref());
    }
    assert_eq!(
        log.all()
            .iter()
            .map(|e| e.event_id.clone())
            .collect::<Vec<_>>(),
        order,
        "{label} order"
    );
    if !refused(label) {
        assert_eq!(log.heads(), strings(&expected["heads"]), "{label} heads");
    }
    assert_eq!(roster(&log), strings(&expected["roster"]), "{label} roster");
    let effective: Vec<String> = log
        .all()
        .into_iter()
        .filter(|e| log.is_effective(&e.event_id))
        .map(|e| e.event_id)
        .collect();
    assert_eq!(
        effective,
        strings(&expected["effective"]),
        "{label} effective set"
    );
}

#[test]
fn every_typescript_scenario_folds_identically() {
    let v = vectors();
    let group_id = v["groupId"].as_str().unwrap();
    let base: Vec<Value> = v["base"].as_array().unwrap().clone();
    let with_base = |extra: &[Value]| [base.clone(), extra.to_vec()].concat();

    let concurrent: Vec<Value> = v["concurrent"]["events"].as_array().unwrap().clone();
    check(
        group_id,
        &with_base(&concurrent),
        &v["concurrent"]["expected"],
        "concurrent",
    );
    let linear: Vec<Value> = v["linear"]["events"].as_array().unwrap().clone();
    check(group_id, &linear, &v["linear"]["expected"], "linear");
    let buffered: Vec<Value> = v["buffered"]["events"].as_array().unwrap().clone();
    check(
        group_id,
        &with_base(&buffered),
        &v["buffered"]["expected"],
        "buffered",
    );
    for r in v["rejects"].as_array().unwrap() {
        check(
            group_id,
            &with_base(std::slice::from_ref(&r["event"])),
            &r["expected"],
            r["label"].as_str().unwrap(),
        );
    }
}

#[test]
fn the_order_of_arrival_does_not_change_the_result() {
    let v = vectors();
    let group_id = v["groupId"].as_str().unwrap();
    let mut all: Vec<Value> = v["base"].as_array().unwrap().clone();
    all.extend(
        v["concurrent"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .cloned(),
    );
    let reference = {
        let mut l = GroupLog::new(group_id);
        all.iter().for_each(|e| {
            let _ = l.add(e);
        });
        (
            roster(&l),
            l.heads(),
            l.all()
                .iter()
                .map(|e| e.event_id.clone())
                .collect::<Vec<_>>(),
        )
    };
    // Reversed, and rotated: events whose dependencies are missing are buffered, then released.
    for shift in 0..all.len() {
        let mut shuffled = all.clone();
        shuffled.rotate_left(shift);
        shuffled.reverse();
        let mut l = GroupLog::new(group_id);
        shuffled.iter().for_each(|e| {
            let _ = l.add(e);
        });
        assert_eq!(
            (
                roster(&l),
                l.heads(),
                l.all()
                    .iter()
                    .map(|e| e.event_id.clone())
                    .collect::<Vec<_>>()
            ),
            reference,
            "shift {shift}"
        );
    }
}

fn person(seed: u8) -> (Identity, ContactCard, String) {
    let phrase = privcord_crypto::identity::generate_recovery_phrase(&mut SeededEntropy::new(
        &format!("p{seed}"),
    ))
    .unwrap();
    let id = Identity::from_phrase(&phrase, "").unwrap();
    let card = ContactCard::of(&id, Some("P")).unwrap();
    let uid = id.uid().unwrap().to_string();
    (id, card, uid)
}

#[allow(clippy::too_many_arguments)]
fn event(
    identity: &Identity,
    group: &str,
    kind: EventType,
    actor: &str,
    ts: i64,
    deps: &[String],
    target: Option<&str>,
    card: Option<&ContactCard>,
    name: Option<&str>,
) -> Value {
    sign_group_event(
        identity,
        NewEvent {
            group_id: group.into(),
            kind,
            actor: actor.into(),
            ts,
            deps: deps.to_vec(),
            target: target.map(str::to_owned),
            card: card.cloned(),
            name: name.map(str::to_owned),
        },
    )
    .unwrap()
    .to_value()
}

#[test]
fn events_signed_in_rust_are_accepted_and_the_ten_member_cap_holds() {
    let (admin, admin_card, admin_uid) = person(0);
    let create = event(
        &admin,
        "",
        EventType::Create,
        &admin_uid,
        1000,
        &[],
        None,
        Some(&admin_card),
        Some("Rust group"),
    );
    let group_id = create["groupId"].as_str().unwrap().to_owned();
    assert_eq!(create["eventId"], create["groupId"]);
    let mut log = GroupLog::new(&group_id);
    assert_eq!(log.add(&create), AddStatus::Applied);
    assert_eq!(log.add(&create), AddStatus::Duplicate);

    // Add eleven more people in a chain: only nine fit (the creator is the tenth).
    let mut head = vec![create["eventId"].as_str().unwrap().to_owned()];
    let mut added = vec![];
    for i in 1..=11u8 {
        let (_, card, uid) = person(i);
        let e = event(
            &admin,
            &group_id,
            EventType::Add,
            &admin_uid,
            1000 + i64::from(i) * 10,
            &head,
            Some(&uid),
            Some(&card),
            None,
        );
        head = vec![e["eventId"].as_str().unwrap().to_owned()];
        assert_eq!(log.add(&e), AddStatus::Applied);
        added.push((uid, e["eventId"].as_str().unwrap().to_owned()));
    }
    assert_eq!(log.state().unwrap().members.len(), 10, "hard cap");
    assert!(log.is_effective(&added[8].1), "the ninth add fits");
    assert!(
        !log.is_effective(&added[9].1) && !log.is_effective(&added[10].1),
        "the rest do nothing, on every replica"
    );

    // Only an admin renames; a member's rename is stored but has no effect.
    let (member_id, _, member_uid) = person(1);
    let ren = event(
        &member_id,
        &group_id,
        EventType::Rename,
        &member_uid,
        5000,
        &head,
        None,
        None,
        Some("hijacked"),
    );
    assert_eq!(log.add(&ren), AddStatus::Applied);
    assert_eq!(log.state().unwrap().name, "Rust group");
    // A member can leave on their own, and then cannot write any more.
    let leave = event(
        &member_id,
        &group_id,
        EventType::Remove,
        &member_uid,
        5100,
        &[ren["eventId"].as_str().unwrap().to_owned()],
        Some(&member_uid),
        None,
        None,
    );
    assert_eq!(log.add(&leave), AddStatus::Applied);
    assert!(!log.state().unwrap().members.contains_key(&member_uid));
}

#[test]
fn tampering_missing_parents_and_foreign_groups_are_refused() {
    let (admin, card, uid) = person(0);
    let create = event(
        &admin,
        "",
        EventType::Create,
        &uid,
        1000,
        &[],
        None,
        Some(&card),
        Some("G"),
    );
    let gid = create["groupId"].as_str().unwrap().to_owned();
    let mut log = GroupLog::new(&gid);
    log.add(&create);
    let (_, c2, u2) = person(1);
    let good = event(
        &admin,
        &gid,
        EventType::Add,
        &uid,
        1100,
        std::slice::from_ref(&gid),
        Some(&u2),
        Some(&c2),
        None,
    );

    let mut tampered = good.clone();
    tampered["ts"] = 1101.into();
    assert_eq!(
        log.add(&tampered),
        AddStatus::Invalid,
        "id no longer matches"
    );
    let mut forged_sig = good.clone();
    forged_sig["sig"] = create["sig"].clone();
    assert_eq!(
        log.add(&forged_sig),
        AddStatus::Invalid,
        "a bad signature is not even stored"
    );
    assert!(!log.has(good["eventId"].as_str().unwrap()));
    assert_eq!(log.state().unwrap().members.len(), 1);
    // The broken copy came first, but it must not shadow the genuine event: the real one still takes effect, and a
    // broken copy arriving after it changes nothing.
    assert_eq!(log.add(&good), AddStatus::Applied);
    assert!(log.is_effective(good["eventId"].as_str().unwrap()));
    assert_eq!(log.state().unwrap().members.len(), 2);
    assert_eq!(log.add(&forged_sig), AddStatus::Duplicate);
    assert!(log.is_effective(good["eventId"].as_str().unwrap()));

    let mut other = GroupLog::new("0".repeat(64).as_str());
    assert_eq!(other.add(&good), AddStatus::Invalid, "wrong group");
    let no_deps = event(
        &admin,
        &gid,
        EventType::Add,
        &uid,
        1200,
        &[],
        Some(&u2),
        Some(&c2),
        None,
    );
    assert_eq!(log.add(&no_deps), AddStatus::Invalid);
    let orphan = event(
        &admin,
        &gid,
        EventType::Add,
        &uid,
        1300,
        &["f".repeat(64)],
        Some(&u2),
        Some(&c2),
        None,
    );
    assert_eq!(log.add(&orphan), AddStatus::Buffered);
    assert_eq!(log.missing_deps(), vec!["f".repeat(64)]);
    // Garbage is invalid, not a panic.
    assert_eq!(log.add(&Value::Null), AddStatus::Invalid);
    assert_eq!(
        log.add(&serde_json::json!({ "v": 1, "kind": "group_event" })),
        AddStatus::Invalid
    );
}

#[test]
fn a_device_on_the_members_list_changes_the_group_and_a_removed_one_stops_at_its_removal() {
    use privcord_crypto::devices::{Author, DeviceEntry, DeviceList};
    use privcord_crypto::group::sign_group_event_as;
    let mut rng = SeededEntropy::new("group-devices");
    let id = |rng: &mut SeededEntropy| Identity::generate(rng).unwrap();
    let (ann, phone, laptop, bob, cat, eve) = (
        id(&mut rng),
        id(&mut rng),
        id(&mut rng),
        id(&mut rng),
        id(&mut rng),
        id(&mut rng),
    );
    let au = ann.uid().unwrap();
    let laptop_id =
        privcord_crypto::devices::device_id(&laptop.sign_public(), &laptop.dh_public()).unwrap();
    let two = DeviceList::first(&ann, &phone, "Phone", 1)
        .unwrap()
        .with_added(&ann, DeviceEntry::new(&laptop, "Laptop", 2).unwrap())
        .unwrap();
    let card = |i: &Identity, n: &str| ContactCard::of(i, Some(n)).unwrap();
    let event = |author: &Author<'_>,
                 group: &str,
                 kind: EventType,
                 ts: i64,
                 deps: Vec<String>,
                 target: Option<&Identity>,
                 name: Option<&str>| {
        sign_group_event_as(
            author,
            NewEvent {
                group_id: group.into(),
                kind,
                actor: au.to_string(),
                ts,
                deps,
                target: target.map(|t| t.uid().unwrap().to_string()),
                card: match kind {
                    EventType::Create => Some(card(&ann, "Ann")),
                    EventType::Add => target.map(|t| card(t, "X")),
                    _ => None,
                },
                name: name.map(str::to_owned),
            },
        )
        .unwrap()
        .to_value()
    };
    let as_ann = Author::account(&au, &ann);
    let as_laptop = Author::device(&au, &laptop, &two);
    let create = event(
        &as_ann,
        "",
        EventType::Create,
        1000,
        vec![],
        None,
        Some("G"),
    );
    let gid = create["groupId"].as_str().unwrap().to_owned();
    let mut log = GroupLog::new(&gid);
    assert_eq!(log.add(&create), AddStatus::Applied);
    let head = || vec![create["eventId"].as_str().unwrap().to_owned()];

    // The laptop (no account key) adds Bob: its list vouches for it.
    let add_bob = event(
        &as_laptop,
        &gid,
        EventType::Add,
        2000,
        head(),
        Some(&bob),
        None,
    );
    log.add(&add_bob);
    assert!(log.is_effective(add_bob["eventId"].as_str().unwrap()));
    assert!(roster(&log).contains(&bob.uid().unwrap().to_string()));

    // A device not on Ann's list, carrying her list: no effect.
    let as_eve = Author::device(&au, &eve, &two);
    let add_cat = event(
        &as_eve,
        &gid,
        EventType::Add,
        2500,
        head(),
        Some(&cat),
        None,
    );
    log.add(&add_cat);
    assert!(!log.is_effective(add_cat["eventId"].as_str().unwrap()));

    // Ann removes the laptop at 5000; her next change carries the new list.
    let three = two.with_removed(&ann, &laptop_id, 5000).unwrap();
    let as_ann_with_list = Author {
        list: Some(&three),
        ..as_ann
    };
    let rename = event(
        &as_ann_with_list,
        &gid,
        EventType::Rename,
        6000,
        vec![add_bob["eventId"].as_str().unwrap().to_owned()],
        None,
        Some("H"),
    );
    log.add(&rename);
    assert!(log.is_effective(rename["eventId"].as_str().unwrap()));
    // Whatever the laptop signs after its removal, with the old list it still has, does nothing...
    let late = event(
        &as_laptop,
        &gid,
        EventType::Add,
        7000,
        vec![rename["eventId"].as_str().unwrap().to_owned()],
        Some(&cat),
        None,
    );
    log.add(&late);
    assert!(!log.is_effective(late["eventId"].as_str().unwrap()));
    // ...and what it did before stands.
    assert!(log.is_effective(add_bob["eventId"].as_str().unwrap()));
    assert!(!roster(&log).contains(&cat.uid().unwrap().to_string()));

    // Dating a change before its removal does not help it: nothing that counts built on it, so it does nothing, and the
    // next change is not built on it either.
    let backdated = event(
        &as_laptop,
        &gid,
        EventType::Add,
        4000,
        head(),
        Some(&cat),
        None,
    );
    let backdated_id = backdated["eventId"].as_str().unwrap().to_owned();
    log.add(&backdated);
    assert!(!log.is_effective(&backdated_id));
    assert!(!roster(&log).contains(&cat.uid().unwrap().to_string()));
    assert!(!log.build_on().contains(&backdated_id));
    // A change it made before the removal, which Ann built on then, stood all along (it is anchored).
    let mut fresh = GroupLog::new(&gid);
    for e in [&create, &add_bob, &rename, &backdated, &late] {
        fresh.add(e);
    }
    assert!(fresh.is_effective(add_bob["eventId"].as_str().unwrap()));
    assert!(!fresh.is_effective(&backdated_id));
    assert_eq!(roster(&fresh), roster(&log));

    // Without a real change of Ann's to carry the new list, her "add" of herself carries it: nothing else changes, and
    // what the laptop signed after its removal stops counting.
    let mut quiet = GroupLog::new(&gid);
    quiet.add(&create);
    quiet.add(&add_bob);
    let late2 = event(
        &as_laptop,
        &gid,
        EventType::Add,
        7000,
        vec![add_bob["eventId"].as_str().unwrap().to_owned()],
        Some(&cat),
        None,
    );
    quiet.add(&late2);
    let before = roster(&quiet);
    let announce = event(
        &as_ann_with_list,
        &gid,
        EventType::Add,
        8000,
        vec![add_bob["eventId"].as_str().unwrap().to_owned()],
        Some(&ann),
        None,
    );
    quiet.add(&announce);
    assert!(quiet.is_effective(announce["eventId"].as_str().unwrap()));
    assert!(!quiet.is_effective(late2["eventId"].as_str().unwrap()));
    assert!(!roster(&quiet).contains(&cat.uid().unwrap().to_string()));
    assert!(before.contains(&cat.uid().unwrap().to_string()));
    assert!(roster(&quiet).contains(&au.to_string()));
}

#[test]
fn a_member_cannot_fill_the_log_and_lock_the_admin_out() {
    let (admin, admin_card, admin_uid) = person(0);
    let (bob, bob_card, bob_uid) = person(1);
    let create = event(
        &admin,
        "",
        EventType::Create,
        &admin_uid,
        1000,
        &[],
        None,
        Some(&admin_card),
        Some("G"),
    );
    let gid = create["groupId"].as_str().unwrap().to_owned();
    let mut log = GroupLog::new(&gid);
    log.add(&create);
    let add = event(
        &admin,
        &gid,
        EventType::Add,
        &admin_uid,
        1100,
        std::slice::from_ref(&gid),
        Some(&bob_uid),
        Some(&bob_card),
        None,
    );
    assert_eq!(log.add(&add), AddStatus::Applied);
    let add_id = add["eventId"].as_str().unwrap().to_owned();
    // An event Bob signs in Ann's name is not stored at all.
    let forged = event(
        &bob,
        &gid,
        EventType::Rename,
        &admin_uid,
        1150,
        std::slice::from_ref(&add_id),
        None,
        None,
        Some("x"),
    );
    assert_eq!(log.add(&forged), AddStatus::Invalid);
    // Bob's own junk (a member may not rename) is stored without effect, up to his share of the log.
    for i in 0..MAX_EVENTS_PER_ACTOR {
        let junk = event(
            &bob,
            &gid,
            EventType::Rename,
            &bob_uid,
            1200 + i as i64,
            std::slice::from_ref(&add_id),
            None,
            None,
            Some("x"),
        );
        assert_eq!(log.add(&junk), AddStatus::Applied, "junk {i}");
    }
    let more = event(
        &bob,
        &gid,
        EventType::Rename,
        &bob_uid,
        9000,
        std::slice::from_ref(&add_id),
        None,
        None,
        Some("x"),
    );
    // One more than his share either takes the place of his highest-id latest event or is refused: the log does not grow.
    let full = log.len();
    log.add(&more);
    assert_eq!(log.len(), full);
    // The admin still has room to remove him.
    let remove = event(
        &admin,
        &gid,
        EventType::Remove,
        &admin_uid,
        9100,
        &log.build_on(),
        Some(&bob_uid),
        None,
        None,
    );
    assert_eq!(log.add(&remove), AddStatus::Applied);
    assert!(log.is_effective(remove["eventId"].as_str().unwrap()));
    assert_eq!(roster(&log), vec![admin_uid]);
}

/// A group with an admin and Bob (a member), and `count` events Bob signs that all build on his own add: a flood of
/// siblings, none building on another.
fn flooded_group(count: usize) -> (Identity, String, String, String, Vec<Value>, Vec<Value>) {
    let (admin, admin_card, admin_uid) = person(0);
    let (bob, bob_card, bob_uid) = person(1);
    let create = event(
        &admin,
        "",
        EventType::Create,
        &admin_uid,
        1000,
        &[],
        None,
        Some(&admin_card),
        Some("G"),
    );
    let gid = create["groupId"].as_str().unwrap().to_owned();
    let add = event(
        &admin,
        &gid,
        EventType::Add,
        &admin_uid,
        1100,
        std::slice::from_ref(&gid),
        Some(&bob_uid),
        Some(&bob_card),
        None,
    );
    let add_id = add["eventId"].as_str().unwrap().to_owned();
    let flood = (0..count)
        .map(|i| {
            event(
                &bob,
                &gid,
                EventType::Rename,
                &bob_uid,
                2000 + i as i64,
                std::slice::from_ref(&add_id),
                None,
                None,
                Some("x"),
            )
        })
        .collect();
    (admin, admin_uid, bob_uid, gid, vec![create, add], flood)
}

/// A deterministic shuffle (no randomness crate needed).
fn shuffled(mut items: Vec<Value>, seed: u64) -> Vec<Value> {
    let mut state = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    for i in (1..items.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        items.swap(i, (state >> 33) as usize % (i + 1));
    }
    items
}

fn ids(log: &GroupLog) -> Vec<String> {
    let mut v: Vec<String> = log.all().into_iter().map(|e| e.event_id).collect();
    v.sort();
    v
}

#[test]
fn a_flood_of_sibling_events_leaves_every_device_the_same_log_whatever_the_arrival_order() {
    let (_admin, _uid, _bob, gid, base, flood) = flooded_group(MAX_EVENTS_PER_ACTOR + 150);
    let mut kept: Option<Vec<String>> = None;
    for seed in 0..8u64 {
        let mut log = GroupLog::new(&gid);
        for e in &base {
            log.add(e);
        }
        for e in shuffled(flood.clone(), seed) {
            log.add(&e);
        }
        let now = ids(&log);
        assert!(
            now.len() <= base.len() + MAX_EVENTS_PER_ACTOR,
            "seed {seed}: the budget holds"
        );
        match &kept {
            None => kept = Some(now),
            Some(first) => assert_eq!(&now, first, "seed {seed}: the same events are kept"),
        }
    }
}

#[test]
fn a_removal_that_builds_on_events_a_device_dropped_still_applies_after_a_sync() {
    let (admin, admin_uid, bob_uid, gid, base, flood) = flooded_group(MAX_EVENTS_PER_ACTOR + 150);
    let add_id = base[1]["eventId"].as_str().unwrap().to_owned();
    // The admin's device saw the flood in one order and built a removal on the highest-id events it kept.
    let mut theirs = GroupLog::new(&gid);
    for e in &base {
        theirs.add(e);
    }
    for e in &flood {
        theirs.add(e);
    }
    let mut kept: Vec<String> = theirs
        .all()
        .into_iter()
        .filter(|e| e.actor == bob_uid)
        .map(|e| e.event_id)
        .collect();
    kept.sort();
    let mut deps = vec![add_id];
    deps.extend(kept.iter().rev().take(3).cloned());
    let remove = event(
        &admin,
        &gid,
        EventType::Remove,
        &admin_uid,
        9100,
        &deps,
        Some(&bob_uid),
        None,
        None,
    );
    assert_eq!(theirs.add(&remove), AddStatus::Applied);
    // Another device saw the flood in the opposite order, then the removal.
    let mut mine = GroupLog::new(&gid);
    for e in &base {
        mine.add(e);
    }
    for e in flood.iter().rev() {
        mine.add(e);
    }
    mine.add(&remove);
    // It syncs: the other device sends what this one lacks, until nothing is left to send.
    for _ in 0..6 {
        let have = ids(&mine);
        let missing = theirs.missing_for(have.iter().map(String::as_str));
        if missing.is_empty() {
            break;
        }
        for e in missing {
            mine.add(&e.to_value());
        }
    }
    assert!(
        mine.has(remove["eventId"].as_str().unwrap()),
        "the removal is stored"
    );
    assert!(
        mine.is_effective(remove["eventId"].as_str().unwrap()),
        "and it counts"
    );
    assert!(!roster(&mine).contains(&bob_uid));
}

#[test]
fn forged_admin_events_waiting_in_the_buffer_do_not_make_every_arrival_slow() {
    let (_admin, admin_uid, _bob_uid, gid, base, flood) = flooded_group(MAX_EVENTS_PER_ACTOR + 200);
    let (bob, _, _) = person(1);
    let mut log = GroupLog::new(&gid);
    for e in &base {
        log.add(e);
    }
    // Bob fills the buffer with events that claim to be the admin's (he cannot sign them), waiting on ids nobody has.
    for i in 0..300 {
        let fake = event(
            &bob,
            &gid,
            EventType::Rename,
            &admin_uid,
            5000 + i,
            &[format!("missing{i}")],
            None,
            None,
            Some("x"),
        );
        assert_eq!(log.add(&fake), AddStatus::Buffered);
    }
    let start = std::time::Instant::now();
    for e in &flood {
        log.add(e);
    }
    let slow = start.elapsed();
    let mut clean = GroupLog::new(&gid);
    for e in &base {
        clean.add(e);
    }
    let start = std::time::Instant::now();
    for e in &flood {
        clean.add(e);
    }
    let fast = start.elapsed();
    assert!(
        slow < fast * 5 + std::time::Duration::from_millis(500),
        "forged buffer: {slow:?}, clean: {fast:?}"
    );
}
