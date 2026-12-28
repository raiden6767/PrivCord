//! The desktop shell's own relay sockets against the real relay (`privcord-server`, started in this process): a blob
//! put by one install reaches another that listens on the mailbox, including one put while the listener was not there
//! yet (stored on the relay). Nothing to install.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use privcord_crypto::{identity::Identity, rng::SeededEntropy, seal::seal};
use privcord_desktop_host::native_signaling::NativeSignaling;
use privcord_domain::signaling::PutKind;
use privcord_server::testing::TestRelay;
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn start_relay() -> (TestRelay, u16) {
    let relay = TestRelay::start();
    let port = relay.port;
    (relay, port)
}

type Inbox = Arc<Mutex<Vec<(String, String)>>>;

fn install(port: u16) -> (NativeSignaling, Inbox) {
    install_on(&[port])
}

fn install_on(ports: &[u16]) -> (NativeSignaling, Inbox) {
    let inbox: Inbox = Arc::default();
    let sink = inbox.clone();
    let s = NativeSignaling::start(
        Arc::new(move |mailbox, blob| sink.lock().unwrap().push((mailbox, blob))),
        Arc::new(|_| {}),
    );
    let signaling: Vec<_> = ports
        .iter()
        .map(|port| json!({ "kind": "relay", "url": format!("ws://127.0.0.1:{port}") }))
        .collect();
    s.configure(&json!({ "signaling": signaling }).to_string(), None);
    (s, inbox)
}

#[test]
fn a_live_relay_shutdown_preserves_delivery_via_the_other_relay() {
    let (primary, primary_port) = start_relay();
    let (_alternative, alternative_port) = start_relay();
    let (sender, _) = install_on(&[primary_port, alternative_port]);
    let (witness, primary_inbox) = install(primary_port);
    let (alternative_witness, alternative_inbox) = install(alternative_port);
    let (recipient, inbox) = install_on(&[primary_port, alternative_port]);
    let mailbox = "failover-test-box";
    witness.subscribe(mailbox);
    alternative_witness.subscribe(mailbox);
    recipient.subscribe(mailbox);
    let mut rng = SeededEntropy::new("native-signaling-relay-shutdown");
    let sender_identity = Identity::generate(&mut rng).unwrap();
    let recipient_identity = Identity::generate(&mut rng).unwrap();
    let mut blob = |step: &str| {
        seal(
            &sender_identity,
            &recipient_identity.uid().unwrap(),
            &recipient_identity.dh_public(),
            &json!({ "step": step }),
            &mut rng,
        )
        .unwrap()
        .encode()
    };
    let before = blob("before shutdown");
    let received = |inbox: &Inbox, blob: &str| {
        inbox
            .lock()
            .unwrap()
            .iter()
            .any(|(m, b)| m == mailbox && b == blob)
    };
    // Each witness can observe traffic from only one relay.
    wait("delivery through both relays", || {
        if received(&primary_inbox, &before) && received(&alternative_inbox, &before) {
            return true;
        }
        sender.put(mailbox, &before, PutKind::Msg, 60);
        false
    });
    drop(primary);
    wait("the primary-only client to go offline", || {
        !witness.online()
    });
    let after = blob("after shutdown");
    assert!(sender.put(mailbox, &after, PutKind::Msg, 60));
    wait("delivery through the surviving relay", || {
        received(&inbox, &after)
    });
    assert!(sender.online());
    assert!(recipient.online());
}

fn wait(what: &str, mut ok: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(10);
    while !ok() {
        assert!(Instant::now() < until, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn blobs_cross_between_two_installs_through_the_real_relay() {
    let (_server, port) = start_relay();
    let mut rng = SeededEntropy::new("native-signaling");
    let (ann, bob) = (
        Identity::generate(&mut rng).unwrap(),
        Identity::generate(&mut rng).unwrap(),
    );
    let blob = |n: &str, rng: &mut SeededEntropy| {
        seal(
            &ann,
            &bob.uid().unwrap(),
            &bob.dh_public(),
            &json!({ "n": n }),
            rng,
        )
        .unwrap()
        .encode()
    };

    let (sender, _) = install(port);
    sender.subscribe("sender-own");
    wait("the sender to be online", || sender.online());

    // Put while nobody listens: the relay keeps it.
    let early = blob("early", &mut rng);
    assert!(sender.put("bob-box", &early, PutKind::Msg, 3600));
    // Another installation sends its first item to the same mailbox before the listener joins.
    // Previously both writers called that item n1, so the relay stored only one of the two.
    let (second_sender, _) = install(port);
    wait("the second sender to be online", || second_sender.online());
    let second = blob("second sender", &mut rng);
    assert!(second_sender.put("bob-box", &second, PutKind::Msg, 3600));
    std::thread::sleep(Duration::from_millis(300));

    let (listener, inbox) = install(port);
    listener.subscribe("bob-box");
    wait("the stored blob", || {
        inbox
            .lock()
            .unwrap()
            .iter()
            .any(|(m, b)| m == "bob-box" && b == &early)
    });

    wait("the other device's stored blob", || {
        inbox
            .lock()
            .unwrap()
            .iter()
            .any(|(m, b)| m == "bob-box" && b == &second)
    });

    // And one put while it listens.
    let live = blob("live", &mut rng);
    assert!(sender.put("bob-box", &live, PutKind::Msg, 3600));
    wait("the live blob", || {
        inbox.lock().unwrap().iter().any(|(_, b)| b == &live)
    });

    // Unsubscribed: nothing more arrives for that mailbox.
    listener.unsubscribe("bob-box");
    std::thread::sleep(Duration::from_millis(200));
    let before = inbox.lock().unwrap().len();
    assert!(sender.put("bob-box", &blob("after", &mut rng), PutKind::Msg, 3600));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(inbox.lock().unwrap().len(), before);
}

#[test]
fn after_a_reset_nothing_arrives_for_the_old_mailboxes_even_with_new_settings() {
    let (_server, port) = start_relay();
    let mut rng = SeededEntropy::new("native-signaling-reset");
    let (ann, bob) = (
        Identity::generate(&mut rng).unwrap(),
        Identity::generate(&mut rng).unwrap(),
    );
    let blob = |rng: &mut SeededEntropy| {
        seal(&ann, &bob.uid().unwrap(), &bob.dh_public(), &json!({}), rng)
            .unwrap()
            .encode()
    };
    let (sender, _) = install(port);
    let (listener, inbox) = install(port);
    listener.subscribe("old-account-box");
    wait("both online", || sender.online() && listener.online());
    std::thread::sleep(Duration::from_millis(300));
    // The kill switch stops the engine; the next account's settings come in (which used to listen again on every box).
    listener.reset();
    listener.configure(
        &json!({ "signaling": [{ "kind": "relay", "url": format!("ws://127.0.0.1:{port}") }] })
            .to_string(),
        None,
    );
    wait("online again", || listener.online());
    std::thread::sleep(Duration::from_millis(300));
    assert!(sender.put("old-account-box", &blob(&mut rng), PutKind::Sig, 60));
    std::thread::sleep(Duration::from_millis(800));
    assert!(inbox.lock().unwrap().is_empty());
}

#[test]
fn it_is_online_with_no_mailbox_subscribed_so_a_fresh_install_can_start_linking() {
    let (_server, port) = start_relay();
    // A new install has no contacts, so nothing is subscribed: the relay sockets must still be up, or "link to a device
    // you already use" (which needs a relay online before it subscribes its own mailbox) can never start.
    let (s, _) = install(port);
    wait(
        "the relay sockets to be online with no subscription",
        || s.online(),
    );
    assert!(s.put("a-mailbox-nobody-listens-on", "x", PutKind::Msg, 60));
}

#[test]
fn with_no_relay_configured_it_stays_offline_and_refuses_puts() {
    let s = NativeSignaling::start(Arc::new(|_, _| {}), Arc::new(|_| {}));
    s.configure(&json!({ "signaling": [] }).to_string(), None);
    s.subscribe("m");
    std::thread::sleep(Duration::from_millis(200));
    assert!(!s.online());
    assert!(!s.put("m", "x", PutKind::Msg, 60));
}

#[test]
fn a_stalled_handshake_does_not_hold_up_other_relays() {
    let (_server, healthy_port) = start_relay();
    // The kernel accepts TCP here, but the listener never answers the upgrade request.
    let stalled = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let stalled_port = stalled.local_addr().unwrap().port();
    let signaling = NativeSignaling::start(Arc::new(|_, _| {}), Arc::new(|_| {}));
    signaling.configure(
        &json!({ "signaling": [
            { "kind": "relay", "url": format!("ws://127.0.0.1:{stalled_port}") },
            { "kind": "relay", "url": format!("ws://127.0.0.1:{healthy_port}") }
        ] })
        .to_string(),
        None,
    );
    let until = Instant::now() + Duration::from_secs(5);
    while !signaling.online() {
        assert!(
            Instant::now() < until,
            "healthy relay was blocked by a stalled handshake"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
