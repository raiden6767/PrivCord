//! A changed display name reaches friends who already have the person.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::rng::SeededEntropy;
use privcord_domain::{privacy::ContactTrust, state::ConnectionPath, UserId};
use privcord_engine::{Core, Ports};
use privcord_ports::testing::{
    FakeClock, MemorySecureStore, MemoryStorage, RecordingNotifier, RecordingTransport,
};
use std::sync::Arc;

struct Node {
    core: Core,
    transport: Arc<RecordingTransport>,
    clock: Arc<FakeClock>,
    uid: UserId,
}

fn node(seed: &str, clock: &Arc<FakeClock>) -> Node {
    let transport = RecordingTransport::new();
    let mut core = Core::new(Ports {
        storage: MemoryStorage::new(),
        secure: MemorySecureStore::new(),
        transport: transport.clone(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new(seed)),
    })
    .unwrap();
    core.create_identity().unwrap();
    let uid = core.own_uid().unwrap().clone();
    Node {
        core,
        transport,
        clock: clock.clone(),
        uid,
    }
}

fn pump(a: &mut Node, b: &mut Node) {
    loop {
        let (fa, fb) = (a.transport.drain(), b.transport.drain());
        if fa.is_empty() && fb.is_empty() {
            return;
        }
        for (_, f) in fa {
            b.core.frame_received(&a.uid, &f);
        }
        for (_, f) in fb {
            a.core.frame_received(&b.uid, &f);
        }
    }
}

/// Two friends, who know each other by the names on their cards ("Ann" and "Bob"), with a link up between them.
fn pair() -> (Node, Node) {
    let clock = FakeClock::at(1_000_000);
    let (mut ann, mut bob) = (node("ann", &clock), node("bob", &clock));
    let (ac, bc) = (
        ann.core.own_card(Some("Ann")).unwrap(),
        bob.core.own_card(Some("Bob")).unwrap(),
    );
    ann.core.add_contact(&bc, ContactTrust::Verified).unwrap();
    bob.core.add_contact(&ac, ContactTrust::Verified).unwrap();
    ann.transport.set_connected(&bob.uid, true);
    bob.transport.set_connected(&ann.uid, true);
    ann.core
        .link_up(&bob.uid, ConnectionPath::DirectLan)
        .unwrap();
    bob.core
        .link_up(&ann.uid, ConnectionPath::DirectLan)
        .unwrap();
    pump(&mut ann, &mut bob);
    (ann, bob)
}

fn name_of(n: &Node, uid: &UserId) -> String {
    n.core
        .snapshot()
        .contacts
        .into_iter()
        .find(|c| &c.uid == uid)
        .unwrap()
        .display_name
}

#[test]
fn a_new_name_reaches_a_friend_whose_link_is_up_and_the_newest_wins() {
    let (mut ann, mut bob) = pair();
    assert_eq!(name_of(&bob, &ann.uid), "Ann");
    ann.core.set_display_name("Ann Lee").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Ann Lee");
    ann.clock.advance(5_000);
    ann.core.set_display_name("Annie").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Annie");
}

#[test]
fn a_name_the_friend_was_given_by_us_is_kept() {
    let (mut ann, mut bob) = pair();
    bob.core.rename_contact(&ann.uid, "Mum").unwrap();
    ann.core.set_display_name("Ann Lee").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Mum");
}

#[test]
fn a_friend_removed_and_added_again_still_gets_their_new_names() {
    let (mut ann, mut bob) = pair();
    ann.core.set_display_name("Ann Lee").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Ann Lee");
    // They part, and later become friends again from fresh cards.
    bob.core.remove_contact(&ann.uid).unwrap();
    ann.core.remove_contact(&bob.uid).unwrap();
    ann.transport.drain();
    bob.transport.drain();
    ann.clock.advance(5_000);
    ann.core.set_display_name("Annie").unwrap();
    let (ac, bc) = (
        ann.core.own_card(Some("Annie")).unwrap(),
        bob.core.own_card(Some("Bob")).unwrap(),
    );
    bob.core.add_contact(&ac, ContactTrust::Verified).unwrap();
    ann.core.add_contact(&bc, ContactTrust::Verified).unwrap();
    // She changes her name again before the link comes up (her card is older than her name).
    ann.clock.advance(5_000);
    ann.core.set_display_name("Ann C").unwrap();
    ann.core
        .link_up(&bob.uid, ConnectionPath::DirectLan)
        .unwrap();
    bob.core
        .link_up(&ann.uid, ConnectionPath::DirectLan)
        .unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Ann C");
    ann.clock.advance(5_000);
    ann.core.set_display_name("Ann B").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Ann B");
}

#[test]
fn a_name_set_after_the_clock_went_back_still_reaches_the_friend() {
    let (mut ann, mut bob) = pair();
    ann.core.set_display_name("Ann Lee").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Ann Lee");
    // Her clock was ahead and is put right: the next name is set "earlier" than the last.
    ann.clock.advance(-60_000);
    ann.core.set_display_name("Annie").unwrap();
    pump(&mut ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Annie");
}

/// Hands every blob Ann posted to Bob's side, as a relay would.
fn deliver_posts(ann: &Node, bob: &mut Node) {
    for op in ann.transport.drain_signals() {
        if let privcord_ports::testing::SignalOp::Put { mailbox, blob, .. } = op {
            bob.core.signal_blob(&mailbox, &blob);
        }
    }
}

#[test]
fn a_second_new_name_is_posted_to_an_offline_friend_without_waiting_days() {
    let clock = FakeClock::at(1_000_000);
    let (mut ann, mut bob) = (node("ann", &clock), node("bob", &clock));
    let (ac, bc) = (
        ann.core.own_card(Some("Ann")).unwrap(),
        bob.core.own_card(Some("Bob")).unwrap(),
    );
    ann.core.add_contact(&bc, ContactTrust::Verified).unwrap();
    bob.core.add_contact(&ac, ContactTrust::Verified).unwrap();
    ann.transport.set_signaling(true);
    ann.core.set_display_name("Ann Lee").unwrap();
    ann.core.tick();
    deliver_posts(&ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Ann Lee");
    clock.advance(3_600_000);
    ann.core.set_display_name("Annie").unwrap();
    ann.core.tick();
    deliver_posts(&ann, &mut bob);
    assert_eq!(name_of(&bob, &ann.uid), "Annie");
}
