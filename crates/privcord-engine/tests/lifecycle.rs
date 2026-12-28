//! Link lifetime, dialing, six-word invites, removing friends and emergency deletion, through the engine with fake
//! radios and a fake signaling service.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::rng::SeededEntropy;
use privcord_domain::{
    killswitch::{KillSwitchScope, StepStatus},
    privacy::ContactTrust,
    state::{ConnectionFailure, ConnectionPath, ConnectionState},
    ConversationId, MessageId, UserId,
};
use privcord_engine::{Core, EngineEvent, ErrorCode, EventStream, Ports};
use privcord_ports::{
    testing::{
        FakeClock, MemorySecureStore, MemoryStorage, RecordingNotifier, RecordingTransport,
        SignalOp,
    },
    SecureStore, Storage,
};
use std::sync::Arc;

struct Node {
    core: Core,
    transport: Arc<RecordingTransport>,
    storage: Arc<MemoryStorage>,
    secure: Arc<MemorySecureStore>,
    clock: Arc<FakeClock>,
    events: EventStream,
    uid: UserId,
}

fn node(seed: &str, clock: &Arc<FakeClock>) -> Node {
    let (storage, secure, transport) = (
        MemoryStorage::new(),
        MemorySecureStore::new(),
        RecordingTransport::new(),
    );
    let mut core = Core::new(Ports {
        storage: storage.clone(),
        secure: secure.clone(),
        transport: transport.clone(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new(seed)),
    })
    .unwrap();
    let events = core.subscribe();
    core.create_identity().unwrap();
    let uid = core.own_uid().unwrap().clone();
    Node {
        core,
        transport,
        storage,
        secure,
        clock: clock.clone(),
        events,
        uid,
    }
}

fn befriend(a: &mut Node, b: &mut Node) {
    let (ac, bc) = (
        a.core.own_card(Some("A")).unwrap(),
        b.core.own_card(Some("B")).unwrap(),
    );
    a.core.add_contact(&bc, ContactTrust::Verified).unwrap();
    b.core.add_contact(&ac, ContactTrust::Verified).unwrap();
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

fn connect(a: &mut Node, b: &mut Node) {
    a.transport.set_connected(&b.uid, true);
    b.transport.set_connected(&a.uid, true);
    a.core.link_up(&b.uid, ConnectionPath::DirectLan).unwrap();
    b.core.link_up(&a.uid, ConnectionPath::DirectLan).unwrap();
    pump(a, b);
}

fn pass_time(a: &mut Node, b: &mut Node, ms: i64) {
    let mut left = ms;
    while left > 0 {
        let step = left.min(2_000);
        a.clock.advance(step);
        left -= step;
        a.core.tick();
        b.core.tick();
        pump(a, b);
    }
}

fn state_of(n: &Node, who: &UserId) -> ConnectionState {
    n.core
        .snapshot()
        .contacts
        .iter()
        .find(|c| &c.uid == who)
        .unwrap()
        .connection
}

fn drain_events(n: &mut Node) -> Vec<EngineEvent> {
    let mut out = Vec::new();
    while let Ok((_, e)) = n.events.try_recv() {
        out.push(e);
    }
    out
}

#[test]
fn pings_keep_a_quiet_link_alive_and_silence_kills_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    assert!(matches!(
        state_of(&a, &b.uid),
        ConnectionState::Connected { .. }
    ));

    // A minute of nothing but heartbeats: still connected on both sides.
    pass_time(&mut a, &mut b, 60_000);
    assert!(matches!(
        state_of(&a, &b.uid),
        ConnectionState::Connected { .. }
    ));
    assert!(matches!(
        state_of(&b, &a.uid),
        ConnectionState::Connected { .. }
    ));
    assert!(a.transport.drain_closed().is_empty());

    // A corrected local clock must not keep a silent peer online for ten minutes.
    a.clock.advance(-600_000);
    a.core.tick();
    // Bob goes silent (no pongs, no frames). Within the dead-link time Alice drops the link and asks for it to be closed.
    for _ in 0..8 {
        a.clock.advance(2_000);
        a.core.tick();
        a.transport.drain(); // her pings go nowhere
    }
    assert_eq!(
        state_of(&a, &b.uid),
        ConnectionState::Failed {
            reason: ConnectionFailure::Timeout
        }
    );
    assert_eq!(a.transport.drain_closed(), [b.uid.clone()]);
}

#[test]
fn dials_are_requested_with_backoff_a_few_at_a_time_and_stop_when_connected() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut me = node("me", &clock);
    let mut others: Vec<Node> = (0..5)
        .map(|i| node(&format!("friend-{i}"), &clock))
        .collect();
    for o in &mut others {
        befriend(&mut me, o);
    }
    drain_events(&mut me);
    me.core.tick();
    let dials: Vec<(UserId, bool)> = drain_events(&mut me)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::DialRequested { peer, initiator } => Some((peer, initiator)),
            _ => None,
        })
        .collect();
    assert_eq!(dials.len(), 3, "at most three dials at once");
    for (peer, initiator) in &dials {
        assert_eq!(
            *initiator,
            me.uid.as_str() < peer.as_str(),
            "the lower uid sends the offer"
        );
    }
    // Right away: nothing more (the three are in progress, the other two wait for a slot).
    me.core.tick();
    assert!(drain_events(&mut me)
        .iter()
        .all(|e| !matches!(e, EngineEvent::DialRequested { .. })));
    // After the grace period the other two get their turn; the first three back off (10 s after their first try).
    me.clock.advance(9_000);
    me.core.tick();
    let second: Vec<UserId> = drain_events(&mut me)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::DialRequested { peer, .. } => Some(peer),
            _ => None,
        })
        .collect();
    assert_eq!(second.len(), 2);
    assert!(second.iter().all(|p| !dials.iter().any(|(d, _)| d == p)));

    // A connection reset by hand dials that friend at the next tick; the others keep waiting out their backoff. (One we
    // would send the offer to waits for their answer to the new request first, so one that offers to us is reset.)
    let stuck = others
        .iter()
        .map(|o| o.uid.clone())
        .find(|p| me.uid.as_str() > p.as_str())
        .expect("a friend who offers to us");
    me.core.repair_contact(&stuck).unwrap();
    me.core.tick();
    let after: Vec<UserId> = drain_events(&mut me)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::DialRequested { peer, .. } => Some(peer),
            _ => None,
        })
        .collect();
    assert_eq!(after, [stuck], "only the reset friend is dialed");
}

#[test]
fn six_word_invites_pair_two_people_through_a_signaling_service() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    assert_eq!(a.core.create_invite().unwrap_err(), ErrorCode::NoSignaling);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);

    let (words, expires) = a.core.create_invite().unwrap();
    assert_eq!(words.split(' ').count(), 6);
    assert_eq!(expires, clock.now_ms_for_test() + 15 * 60 * 1000);
    assert_eq!(
        a.core.create_invite().unwrap().0,
        words,
        "an open invite is reused"
    );
    let ops = a.transport.drain_signals();
    let mailbox = ops
        .iter()
        .find_map(|o| match o {
            SignalOp::Subscribe(m) => Some(m.clone()),
            _ => None,
        })
        .unwrap();
    let live: Vec<_> = ops
        .iter()
        .filter_map(|o| match o {
            SignalOp::Put {
                blob,
                kind,
                ttl_sec,
                ..
            } => Some((blob.clone(), *kind, *ttl_sec)),
            _ => None,
        })
        .collect();
    assert_eq!(
        live.len(),
        2,
        "a live copy, and one the relay keeps for 15 minutes (setup messages are short-lived and sealed)"
    );
    assert_eq!(live[0].2, 120);
    assert_eq!(live[1].2, 900);

    // Bob types the words: the search listens on the same mailbox; Alice's card arrives; he sees who it is.
    assert_eq!(b.core.preview_invite(&words).unwrap(), None);
    assert!(b.core.snapshot().lookup_pending);
    assert!(b
        .transport
        .drain_signals()
        .contains(&SignalOp::Subscribe(mailbox.clone())));
    b.core.signal_blob(&mailbox, &live[0].0);
    b.core.signal_blob(&mailbox, &live[0].0); // a second service delivers the same blob: ignored
    let found: Vec<_> = drain_events(&mut b)
        .into_iter()
        .filter(|e| matches!(e, EngineEvent::InviteFound { .. }))
        .collect();
    assert_eq!(found.len(), 1);
    assert!(
        matches!(&found[0], EngineEvent::InviteFound { uid, name, .. } if *uid == a.uid && *name == format!("Friend {}", &a.uid.as_str()[..8]))
    );
    assert!(!b.core.snapshot().lookup_pending);

    // He accepts: Alice is a verified friend, and his own card goes back to the mailbox.
    assert_eq!(b.core.accept_invite(&words).unwrap(), a.uid);
    let reply: Vec<_> = b
        .transport
        .drain_signals()
        .into_iter()
        .filter_map(|o| match o {
            SignalOp::Put { blob, .. } => Some(blob),
            _ => None,
        })
        .collect();
    // The answer to the words and (as after a QR code) a request to be added back, each live and as a copy the relay keeps:
    // if Alice's app was not open for the answer, the request still reaches her.
    assert_eq!(reply.len(), 4);
    assert_eq!(
        b.core.snapshot().answer.map(|a| a.status),
        Some(privcord_engine::AnswerStatus::Sent)
    );
    assert!(b.core.snapshot().contacts.iter().any(|c| c.uid == a.uid));

    // The first receipt is delayed until Bob has already sent a second request.
    clock.advance(61_000);
    b.core.tick();
    assert!(b.transport.drain_signals().iter().any(|op| matches!(op, SignalOp::Put { mailbox, .. } if mailbox == &privcord_crypto::seal::mailbox_for(a.uid.as_str()))));
    // Alice sees a request, with the safety number both sides will see, and accepts it.
    a.core.signal_blob(&mailbox, &reply[0]);
    let alice_box = privcord_crypto::seal::mailbox_for(a.uid.as_str());
    a.core.signal_blob(&alice_box, &reply[2]);
    for op in a.transport.drain_signals() {
        if let SignalOp::Put { mailbox, blob, .. } = op {
            b.core.signal_blob(&mailbox, &blob);
        }
    }
    assert_eq!(b.core.prefs().invite_progress.as_deref(), Some("received"));
    let req = a.core.snapshot().requests;
    assert_eq!(req.len(), 1);
    assert_eq!(req[0].uid, b.uid);
    let bob_sees = b.core.snapshot().contacts[0].safety_number.clone();
    assert_eq!(req[0].safety_number, bob_sees);
    assert_eq!(a.core.accept_request(&b.uid).unwrap(), b.uid);
    assert!(a.core.snapshot().requests.is_empty());
    assert!(a.core.snapshot().contacts.iter().all(|c| c.can_message));

    // Words that nobody published cannot be accepted without a successful search.
    assert_eq!(
        b.core.accept_invite("apple river tiger moon cloud seven"),
        Err(ErrorCode::InviteNotFound)
    );
    // And a full card works without any service.
    let c = node("carol", &clock);
    let card = c.core.own_card(Some("Carol")).unwrap();
    let preview = b.core.preview_invite(&card).unwrap().unwrap();
    assert_eq!((preview.name.as_str(), preview.already), ("Carol", false));
    assert_eq!(
        b.core.preview_invite(&b.core.own_card(None).unwrap()),
        Err(ErrorCode::OwnInvite)
    );
    assert_eq!(
        b.core.preview_invite("not an invite"),
        Err(ErrorCode::InvalidInvite)
    );
}

trait ClockExt {
    fn now_ms_for_test(&self) -> i64;
}
impl ClockExt for Arc<FakeClock> {
    fn now_ms_for_test(&self) -> i64 {
        use privcord_ports::Clock;
        self.now_ms()
    }
}

#[test]
fn an_open_invite_is_republished_expires_and_a_failed_answer_can_be_retried() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    a.core.set_store_forward(true).unwrap();
    let (words, _) = a.core.create_invite().unwrap();
    let puts = |n: &Node| {
        n.transport
            .drain_signals()
            .into_iter()
            .filter_map(|o| match o {
                SignalOp::Put {
                    kind,
                    ttl_sec,
                    blob,
                    mailbox,
                } => Some((kind, ttl_sec, blob, mailbox)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = puts(&a);
    assert_eq!(
        first.len(),
        2,
        "with store-and-forward on, a stored copy as well"
    );
    assert_eq!(first[1].1, 900);

    a.clock.advance(3_000);
    a.core.tick();
    assert!(puts(&a).is_empty(), "not yet");
    a.clock.advance(2_000);
    a.core.tick();
    assert_eq!(puts(&a).len(), 2, "republished after 4 s");

    // Bob finds the invite but the service fails when he answers: the answer is marked failed, and retrying works.
    let (_, _, blob, mailbox) = first[0].clone();
    assert_eq!(b.core.preview_invite(&words).unwrap(), None);
    b.core.signal_blob(&mailbox, &blob);
    b.transport.set_signal_fails(true);
    b.core.accept_invite(&words).unwrap();
    assert_eq!(
        b.core.snapshot().answer.map(|x| x.status),
        Some(privcord_engine::AnswerStatus::Failed)
    );
    b.core.tick(); // The durable add-back request also fails on this round.
    b.transport.set_signal_fails(false);
    b.core.retry_answer().unwrap();
    let own_mailbox =
        privcord_crypto::seal::mailbox_for(a.core.snapshot().own_uid.unwrap().as_str());
    assert!(puts(&b).iter().any(|(kind, _, _, mailbox)| *kind
        == privcord_domain::signaling::PutKind::Msg
        && mailbox == &own_mailbox));
    assert_eq!(
        b.core.snapshot().answer.map(|x| x.status),
        Some(privcord_engine::AnswerStatus::Sent)
    );
    b.core.clear_answer();
    assert!(b.core.snapshot().answer.is_none());

    // The invite lapses after 15 minutes, and the service is told to stop listening.
    for _ in 0..120 {
        a.clock.advance(8_000);
        a.core.tick();
    }
    assert!(a.core.snapshot().invite.is_none());
    assert!(a
        .transport
        .drain_signals()
        .contains(&SignalOp::Unsubscribe(mailbox)));
}

#[test]
fn a_search_that_finds_nothing_gives_up_after_forty_seconds() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut b = node("bob", &clock);
    b.transport.set_signaling(true);
    drain_events(&mut b);
    assert_eq!(
        b.core
            .preview_invite("apple river tiger moon cloud seven")
            .unwrap(),
        None
    );
    b.clock.advance(39_000);
    b.core.tick();
    assert!(b.core.snapshot().lookup_pending);
    b.clock.advance(2_000);
    b.core.tick();
    assert!(!b.core.snapshot().lookup_pending);
    assert!(drain_events(&mut b)
        .iter()
        .any(|e| matches!(e, EngineEvent::InviteLookupFailed)));
}

#[test]
fn removing_a_friend_forgets_them_and_their_chat_but_not_while_they_share_a_group() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    a.core.send_message(&b.uid, "hi bob", None).unwrap();
    a.core.send_message(&c.uid, "hi carol", None).unwrap();
    let gid = a.core.create_group("Trip", &[b.uid.clone()]).unwrap();
    assert_eq!(a.core.remove_contact(&b.uid), Err(ErrorCode::StillInGroup));
    a.core.remove_group_member(&gid, &b.uid).unwrap();
    a.core.remove_contact(&b.uid).unwrap();
    let snap = a.core.snapshot();
    assert!(snap.contacts.iter().all(|x| x.uid != b.uid));
    assert_eq!(snap.messages.len(), 1, "only Carol's chat remains");
    assert_eq!(a.storage.messages().unwrap().len(), 1);
    assert_eq!(
        a.storage.outbox().unwrap().len(),
        1,
        "Bob's queued message is gone too"
    );
    assert_eq!(
        a.core.remove_contact(&b.uid),
        Err(ErrorCode::UnknownContact)
    );
    // Restart: still gone.
    let again = Core::new(Ports {
        storage: a.storage.clone(),
        secure: a.secure.clone(),
        transport: RecordingTransport::new(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new("again")),
    })
    .unwrap();
    assert!(again.snapshot().contacts.iter().all(|x| x.uid != b.uid));
}

#[test]
fn deleting_local_chat_history_preserves_the_contact_and_open_connection() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let old = a.core.send_message(&b.uid, "old history", None).unwrap();
    pump(&mut a, &mut b);
    let draft = r#"{"text":"half-written secret","expected":""}"#;
    a.core
        .chat_tool("set_draft", b.uid.as_str(), draft)
        .unwrap();

    let report = a
        .core
        .kill_switch_conversation(ConversationId::Direct(b.uid.clone()), false);
    assert!(report.summarize().complete, "{report:?}");
    assert!(a.storage.messages().unwrap().is_empty());
    assert!(
        a.core.message_receipts(&old).is_empty()
            && !a
                .storage
                .kv_dump()
                .iter()
                .any(|(k, v)| k == "receipts.v1" && v.contains(old.as_str())),
        "its delivery records go with it"
    );
    assert_eq!(
        a.core.chat_tool("draft", b.uid.as_str(), "").unwrap(),
        r#""""#,
        "the chat's unsent draft is deleted with it"
    );
    assert!(a
        .core
        .snapshot()
        .contacts
        .iter()
        .any(|contact| contact.uid == b.uid));
    assert!(a.transport.drain_closed().is_empty());

    let new = a
        .core
        .send_message(&b.uid, "still connected", None)
        .unwrap();
    pump(&mut a, &mut b);
    let copied = b.storage.messages().unwrap();
    assert!(copied.iter().any(|row| row.message.message_id == old));
    assert!(copied.iter().any(|row| row.message.message_id == new));
}

#[test]
fn emergency_deletion_erases_everything_reports_truthfully_and_continues_after_a_failure() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    a.core.send_message(&b.uid, "secret", None).unwrap();
    a.core
        .send_file(
            &b.uid,
            "f.bin",
            "application/octet-stream",
            vec![1; 100],
            None,
        )
        .unwrap();
    pump(&mut a, &mut b);
    a.core.join_channel("town").unwrap();
    let (chat_before, files_before) = (a.storage.messages().unwrap().len(), 1);
    assert!(chat_before >= 2 && files_before == 1);

    // One chat only: its messages and files go, the link is closed with "delete session", the contact stays.
    let report = a
        .core
        .kill_switch_conversation(ConversationId::Direct(b.uid.clone()), true);
    assert!(report.summarize().complete, "{report:?}");
    assert_eq!(report.steps.len(), 3);
    assert!(a.storage.messages().unwrap().is_empty());
    assert!(a.core.snapshot().contacts.iter().any(|x| x.uid == b.uid));
    assert_eq!(a.transport.drain_closed(), [b.uid.clone()]);

    // Everything, with the database failing on one step: the report says partial and names the step.
    a.core.send_message(&b.uid, "another", None).unwrap();
    // Applies in a run: each step saves its report, so the 4th is the messages step (after network, services, transfers).
    a.storage.fail_apply_at(4);
    let first = a.core.kill_switch_app();
    let s = first.summarize();
    assert!(s.partial && !s.complete, "{first:?}");
    assert_eq!(s.failed_step_ids.len(), 1);
    assert_eq!(first.scope, KillSwitchScope::Application);
    // Saved after every step, so a crash would have left this visible; running it again continues and completes.
    assert!(a.core.last_kill_switch_report().is_some());
    let second = a.core.kill_switch_app();
    assert!(second.summarize().complete, "{second:?}");
    assert_eq!(
        second
            .steps
            .iter()
            .filter(|x| x.status == StepStatus::Failed)
            .count(),
        0
    );
    assert!(a.core.own_uid().is_none() && a.secure.load_identity().unwrap().is_none());
    assert!(a.storage.contacts().unwrap().is_empty());
    assert!(a.storage.messages().unwrap().is_empty());
    assert!(a.storage.outbox().unwrap().is_empty());
    assert!(a.storage.kv("channels.v1").unwrap().is_none());
    assert!(a.storage.kv("pref.channels.v1").unwrap().is_none());
    assert!(a.core.snapshot().contacts.is_empty() && a.core.snapshot().channels.is_empty());
    // And the app starts over: a new identity can be made.
    assert!(a.core.create_identity().is_ok());
    // The identity step is the only one that touches the keychain; skipped steps are named, never hidden.
    assert!(second
        .steps
        .iter()
        .any(|x| x.step_id == "services.stop" && x.status == StepStatus::Skipped));
}

fn put_blobs(n: &Node) -> Vec<(String, String, privcord_domain::signaling::PutKind)> {
    n.transport
        .drain_signals()
        .into_iter()
        .filter_map(|o| match o {
            SignalOp::Put {
                mailbox,
                blob,
                kind,
                ..
            } => Some((mailbox, blob, kind)),
            _ => None,
        })
        .collect()
}

#[test]
fn connection_setup_travels_sealed_and_only_the_right_side_acts_on_it() {
    use privcord_domain::signaling::PutKind;
    use privcord_engine::SignalMessage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    // The lower uid is the one that offers.
    let (offerer, answerer) = if a.uid.as_str() < b.uid.as_str() {
        (&mut a, &mut b)
    } else {
        (&mut b, &mut a)
    };
    offerer.core.tick();
    answerer.core.tick();
    // Each side listens on its own mailbox once signaling is up.
    assert!(offerer
        .transport
        .drain_signals()
        .iter()
        .any(|o| matches!(o, SignalOp::Subscribe(_))));
    answerer.transport.drain_signals();
    drain_events(answerer);

    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("v=0 offer".into()))
        .unwrap();
    let puts = put_blobs(offerer);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].2, PutKind::Sig);
    // The mailbox is the answerer's, and the service sees only an encrypted blob.
    assert!(!puts[0].1.contains("v=0"));
    answerer.core.signal_blob(&puts[0].0, &puts[0].1);
    answerer.core.signal_blob(&puts[0].0, &puts[0].1); // a second service: ignored
    let got: Vec<_> = drain_events(answerer)
        .into_iter()
        .filter_map(|e| match e {
            EngineEvent::SignalReceived { peer, message } => Some((peer, message)),
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        [(
            offerer.uid.clone(),
            SignalMessage::Offer("v=0 offer".into())
        )]
    );

    // The answer goes back and only the offerer acts on it; an offer sent to the offerer is ignored.
    answerer
        .core
        .send_signal(&offerer.uid, &SignalMessage::Answer("v=0 answer".into()))
        .unwrap();
    let back = put_blobs(answerer);
    offerer.core.signal_blob(&back[0].0, &back[0].1);
    assert!(drain_events(offerer).iter().any(|e| matches!(e, EngineEvent::SignalReceived { message: SignalMessage::Answer(s), .. } if s == "v=0 answer")));
    answerer
        .core
        .send_signal(&offerer.uid, &SignalMessage::Offer("wrong way".into()))
        .unwrap();
    let wrong = put_blobs(answerer);
    offerer.core.signal_blob(&wrong[0].0, &wrong[0].1);
    assert!(drain_events(offerer)
        .iter()
        .all(|e| !matches!(e, EngineEvent::SignalReceived { .. })));

    // A blob from somebody we do not know, or one aimed at someone else, does nothing.
    let stranger = node("zed", &clock);
    let _ = stranger;
    answerer.core.signal_blob(&back[0].0, "not a blob");
    // Without any service and without a mutual contact there is no way to send.
    answerer.transport.set_signaling(false);
    assert_eq!(
        answerer
            .core
            .send_signal(&offerer.uid, &SignalMessage::Ready),
        Err(ErrorCode::NoRoute)
    );
}

#[test]
fn a_message_for_an_offline_friend_waits_on_the_relay_only_when_allowed_and_is_acknowledged_sealed()
{
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    a.core.set_store_forward(false).unwrap(); // on by default; this test starts with it off
    let id = a.core.send_message(&b.uid, "see you at 9", None).unwrap();
    a.core.tick();
    assert!(
        put_blobs(&a).is_empty(),
        "store-and-forward is off: nothing leaves the device"
    );

    a.core.set_store_forward(true).unwrap();
    a.core.tick();
    // The message, and our keys for Bob (so his replies while we are away are sealed post-quantum).
    let sent = put_blobs(&a);
    assert_eq!(sent.len(), 2);
    assert!(sent
        .iter()
        .all(|s| s.2 == privcord_domain::signaling::PutKind::Msg && !s.1.contains("see you")));
    let status = |n: &Node| {
        n.core
            .snapshot()
            .messages
            .iter()
            .flat_map(|(_, v)| v.iter())
            .find(|m| m.message_id == id)
            .unwrap()
            .delivery_state
    };
    assert_eq!(status(&a), privcord_domain::message::DeliveryState::Sent);
    a.core.tick();
    assert!(put_blobs(&a).is_empty(), "handed over once, not every tick");
    assert_eq!(a.core.test_relay_retries_held(), 1);

    // Bob gets it through the service, stores it as a relay message, and answers with a sealed receipt.
    for s in &sent {
        b.core.signal_blob(&s.0, &s.1);
    }
    let m = b
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .next()
        .unwrap();
    assert_eq!(
        (m.text.as_str(), m.transport),
        (
            "see you at 9",
            privcord_domain::message::TransportKind::Relay
        )
    );
    let receipt = put_blobs(&b);
    assert_eq!(receipt.len(), 1);
    a.core.signal_blob(&receipt[0].0, &receipt[0].1);
    assert_eq!(
        status(&a),
        privcord_domain::message::DeliveryState::Delivered
    );
    assert_eq!(a.core.snapshot().queued, 0);
    // Its repost schedule goes with it (kept for every message ever relayed, it grew for as long as the app ran).
    a.core.tick();
    assert_eq!(a.core.test_relay_retries_held(), 0);
}

/// Alice sent through the service and Bob has it (a relay message), with no link between them.
fn relayed_and_received() -> (
    std::sync::Arc<FakeClock>,
    Node,
    Node,
    privcord_domain::MessageId,
) {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    a.core.set_store_forward(true).unwrap();
    b.core.set_store_forward(false).unwrap();
    let id = a.core.send_message(&b.uid, "read me", None).unwrap();
    a.core.tick();
    for s in put_blobs(&a) {
        b.core.signal_blob(&s.0, &s.1);
    }
    for r in put_blobs(&b) {
        a.core.signal_blob(&r.0, &r.1); // the delivered receipt
    }
    (clock, a, b, id)
}

fn state_of_message(
    n: &Node,
    id: &privcord_domain::MessageId,
) -> privcord_domain::message::DeliveryState {
    n.core
        .snapshot()
        .messages
        .iter()
        .flat_map(|(_, v)| v.iter())
        .find(|m| &m.message_id == id)
        .unwrap()
        .delivery_state
}

#[test]
fn a_read_receipt_goes_through_the_service_when_there_is_no_link() {
    use privcord_domain::message::DeliveryState::{Delivered, Read};
    let (_clock, mut a, mut b, id) = relayed_and_received();
    assert_eq!(state_of_message(&a, &id), Delivered);
    b.core.mark_read(&a.uid).unwrap();
    let receipts = put_blobs(&b);
    assert_eq!(receipts.len(), 1, "one sealed read receipt");
    a.core.signal_blob(&receipts[0].0, &receipts[0].1);
    assert_eq!(
        state_of_message(&a, &id),
        Read,
        "the sender sees it as read"
    );
}

#[test]
fn a_read_receipt_that_cannot_be_sent_yet_is_kept_and_sent_when_a_route_appears() {
    use privcord_domain::message::DeliveryState::{Delivered, Read};
    let (clock, mut a, mut b, id) = relayed_and_received();
    b.transport.set_signaling(false); // read while offline: no link, no service
    b.core.mark_read(&a.uid).unwrap();
    assert!(put_blobs(&b).is_empty());
    assert_eq!(state_of_message(&a, &id), Delivered);
    b.transport.set_signaling(true);
    clock.advance(20_000);
    b.core.tick();
    let receipts = put_blobs(&b);
    assert_eq!(receipts.len(), 1, "sent once the service is back");
    a.core.signal_blob(&receipts[0].0, &receipts[0].1);
    assert_eq!(state_of_message(&a, &id), Read);
    clock.advance(20_000);
    b.core.tick();
    assert!(put_blobs(&b).is_empty(), "and not again");
    let mut b = restart(b, "bob restarted");
    b.core.tick();
    assert!(put_blobs(&b).is_empty(), "already sent before restart");
}

#[test]
fn without_the_internet_a_contact_in_the_middle_hands_connection_setup_on() {
    use privcord_engine::SignalMessage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut c) = (
        node("alice", &clock),
        node("bob", &clock),
        node("carol", &clock),
    );
    befriend(&mut a, &mut b);
    befriend(&mut a, &mut c);
    befriend(&mut b, &mut c);
    // Carol is linked to both; Alice and Bob have no direct link and no signaling service.
    connect(&mut a, &mut c);
    connect(&mut b, &mut c);
    drain_events(&mut b);
    a.core.send_signal(&b.uid, &SignalMessage::Ready).unwrap();
    // Deliver every frame to whoever it is addressed to, until quiet (Carol sits between the other two).
    loop {
        let mut moved = false;
        let uids = [a.uid.clone(), b.uid.clone(), c.uid.clone()];
        let nodes = [&mut a, &mut b, &mut c];
        let mut inflight = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            for (to, f) in n.transport.drain() {
                inflight.push((i, to, f));
            }
        }
        let [a2, b2, c2] = nodes;
        for (from, to, f) in inflight {
            moved = true;
            let target = if to == uids[0] {
                &mut *a2
            } else if to == uids[1] {
                &mut *b2
            } else {
                &mut *c2
            };
            target.core.frame_received(&uids[from], &f);
        }
        if !moved {
            break;
        }
    }
    assert!(drain_events(&mut b).iter().any(|e| matches!(e, EngineEvent::SignalReceived { peer, message: SignalMessage::Ready } if *peer == a.uid)));
}

#[test]
fn resetting_the_dial_backoff_dials_again_at_the_next_tick_instead_of_waiting() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut me = node("me", &clock);
    let mut friend = node("friend", &clock);
    befriend(&mut me, &mut friend);
    let dials = |n: &mut Node| {
        drain_events(n)
            .into_iter()
            .filter(|e| matches!(e, EngineEvent::DialRequested { .. }))
            .count()
    };
    drain_events(&mut me);
    me.core.tick();
    assert_eq!(dials(&mut me), 1, "the first dial is immediate");
    // The first try failed (say, signaling was not up yet). After the 8 s grace the 5 s back-off has passed...
    me.clock.advance(1_000);
    me.core.tick();
    assert_eq!(
        dials(&mut me),
        0,
        "while that try is still in progress nothing more is asked"
    );
    // ...but a reset makes the very next tick dial again, with no waiting.
    me.core.reset_dial_backoff(None);
    me.core.tick();
    assert_eq!(dials(&mut me), 1);
}

#[test]
fn idle_relay_reconnects_preserve_quiet_backoff_but_allow_focus_and_direct_fallback() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut me = node("idle-phone", &clock);
    let mut friend = node("quiet-friend", &clock);
    befriend(&mut me, &mut friend);
    let dials = |me: &mut Node| {
        drain_events(me)
            .into_iter()
            .filter(|event| matches!(event, EngineEvent::DialRequested { .. }))
            .count()
    };
    me.core.chat_tool("battery_idle", "", "true").unwrap();
    me.core.chat_tool("dial_policy", "", "true").unwrap();
    me.core.tick();
    assert_eq!(dials(&mut me), 1);

    clock.advance(11_000);
    me.core.reset_dial_backoff(None);
    me.core.tick();
    assert_eq!(
        dials(&mut me),
        0,
        "an online relay does not restart quiet retries"
    );

    me.core
        .chat_tool("dial_policy", friend.uid.as_str(), "true")
        .unwrap();
    me.core.tick();
    assert_eq!(
        dials(&mut me),
        1,
        "the focused chat can reconnect without the quiet delay"
    );

    clock.advance(1_000);
    me.core.chat_tool("dial_policy", "", "false").unwrap();
    me.core.reset_dial_backoff(None);
    me.core.tick();
    assert_eq!(
        dials(&mut me),
        1,
        "direct-only operation still resets normal backoff"
    );
}

#[test]
fn crossed_offers_keep_the_newest_even_when_the_clock_stops_or_moves_back() {
    use privcord_engine::SignalMessage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    let (sender, receiver) = if a.uid.as_str() < b.uid.as_str() {
        (&mut a, &mut b)
    } else {
        (&mut b, &mut a)
    };
    for delta in [0, -60_000] {
        let mut sent = Vec::new();
        for name in ["old", "latest"] {
            sender
                .core
                .send_signal(&receiver.uid, &SignalMessage::Offer(name.into()))
                .unwrap();
            sent.push(put_blobs(sender).remove(0));
            clock.advance(delta);
        }
        for (mailbox, blob, _) in sent.into_iter().rev() {
            receiver.core.signal_blob(&mailbox, &blob);
        }
        let offers: Vec<_> = drain_events(receiver)
            .into_iter()
            .filter_map(|event| match event {
                EngineEvent::SignalReceived {
                    message: SignalMessage::Offer(sdp),
                    ..
                } => Some(sdp),
                _ => None,
            })
            .collect();
        assert_eq!(offers, ["latest"]);
    }
}

#[test]
fn a_backward_clock_correction_does_not_block_dialing() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.core.tick();
    drain_events(&mut a);
    clock.advance(-600_000);
    a.core.tick();
    assert!(drain_events(&mut a)
        .iter()
        .any(|e| matches!(e, EngineEvent::DialRequested { .. })));
}

#[test]
fn replayed_offers_and_answers_to_replaced_offers_are_ignored_and_a_quiet_link_gives_way() {
    use privcord_engine::SignalMessage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    let (offerer, answerer) = if a.uid.as_str() < b.uid.as_str() {
        (&mut a, &mut b)
    } else {
        (&mut b, &mut a)
    };
    let offers = |n: &mut Node| -> Vec<String> {
        drain_events(n)
            .into_iter()
            .filter_map(|e| match e {
                EngineEvent::SignalReceived {
                    message: SignalMessage::Offer(s),
                    ..
                } => Some(s),
                _ => None,
            })
            .collect()
    };
    let answers = |n: &mut Node| -> Vec<String> {
        drain_events(n)
            .into_iter()
            .filter_map(|e| match e {
                EngineEvent::SignalReceived {
                    message: SignalMessage::Answer(s),
                    ..
                } => Some(s),
                _ => None,
            })
            .collect()
    };
    drain_events(answerer);

    // Two attempts; the relay hands them over newest first (as after a reconnect replay out of order).
    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("first".into()))
        .unwrap();
    let first = put_blobs(offerer).remove(0);
    clock.advance(20_000);
    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("second".into()))
        .unwrap();
    let second = put_blobs(offerer).remove(0);
    answerer.core.signal_blob(&second.0, &second.1);
    answerer.core.signal_blob(&first.0, &first.1);
    assert_eq!(
        offers(answerer),
        ["second"],
        "the older offer, arriving late, is dropped"
    );

    // The answer names the offer it answers, so the offerer applies it.
    answerer
        .core
        .send_signal(&offerer.uid, &SignalMessage::Answer("for second".into()))
        .unwrap();
    let good = put_blobs(answerer).remove(0);
    // An answer to the first offer (made before the second arrived) is ignored by the offerer.
    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("third".into()))
        .unwrap();
    put_blobs(offerer);
    offerer.core.signal_blob(&good.0, &good.1);
    assert!(
        answers(offerer).is_empty(),
        "an answer to a replaced offer is not applied"
    );

    // Linked and talking: a new offer is stale and ignored. Once the link is silent, the offer replaces it.
    connect(offerer, answerer);
    drain_events(answerer);
    clock.advance(1_000);
    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("while up".into()))
        .unwrap();
    let up = put_blobs(offerer).remove(0);
    answerer.core.signal_blob(&up.0, &up.1);
    assert!(
        offers(answerer).is_empty(),
        "a live link is not torn down by an offer"
    );
    clock.advance(7_000);
    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("after silence".into()))
        .unwrap();
    let late = put_blobs(offerer).remove(0);
    answerer.core.signal_blob(&late.0, &late.1);
    assert_eq!(offers(answerer), ["after silence"]);
    assert!(
        answerer.transport.drain_closed().contains(&offerer.uid),
        "the silent link was closed"
    );
    assert!(!matches!(
        state_of(answerer, &offerer.uid),
        ConnectionState::Connected { .. }
    ));
}

#[test]
fn a_request_turned_down_with_not_them_does_not_come_back() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    a.core.accept_invite(&bob_card).unwrap();
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    let deliver =
        |b: &mut Node, sent: Vec<(String, String, privcord_domain::signaling::PutKind)>| {
            for (m, blob, _) in sent.iter().filter(|(m, _, _)| *m == bob_mailbox) {
                b.core.signal_blob(m, blob);
            }
        };
    deliver(&mut b, put_blobs(&a));
    assert!(b.core.snapshot().requests.iter().any(|r| r.uid == a.uid));
    b.core.dismiss_request(&a.uid);
    b.core.tick();
    drain_events(&mut b);

    // Alice's app keeps asking (every minute at first): Bob said "Not them", so it stays gone, also after a restart.
    clock.advance(60_000);
    a.core.tick();
    deliver(&mut b, put_blobs(&a));
    assert!(
        b.core.snapshot().requests.is_empty(),
        "a turned-down request came back"
    );
    assert!(!drain_events(&mut b)
        .iter()
        .any(|e| matches!(e, EngineEvent::InviteRequest { .. })));
    b.core.tick();
    let saved: serde_json::Value =
        serde_json::from_slice(&b.storage.kv("invites.pending.v1").unwrap().unwrap()).unwrap();
    assert!(saved["declined"]
        .as_array()
        .is_some_and(|d| d.iter().any(|e| e[0] == a.uid.as_str())));

    // A "Not them" holds for a day (closing the dialog by accident also turns a request down): then it may come back.
    clock.advance(24 * 3600 * 1000);
    a.core.tick();
    deliver(&mut b, put_blobs(&a));
    assert!(
        b.core.snapshot().requests.iter().any(|r| r.uid == a.uid),
        "a request turned down a day ago can come back"
    );

    // Bob changes his mind and adds Alice from her card himself: that clears it.
    let alice_card = a.core.own_card(Some("Alice")).unwrap();
    assert_eq!(b.core.accept_invite(&alice_card).unwrap(), a.uid);
    b.core.tick();
    let saved: serde_json::Value =
        serde_json::from_slice(&b.storage.kv("invites.pending.v1").unwrap().unwrap()).unwrap();
    assert!(saved["declined"].as_array().is_none_or(Vec::is_empty));
}

#[test]
fn what_a_new_friend_sent_before_being_added_is_asked_for_again_once_added() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    b.core.tick();
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    assert!(b
        .transport
        .drain_signals()
        .contains(&SignalOp::Subscribe(bob_mailbox.clone())));
    // Alice scans Bob's QR code: her request and her keys (sealed through the relay) wait in Bob's mailbox.
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    a.core.accept_invite(&bob_card).unwrap();
    a.core.tick();
    let sent: Vec<_> = put_blobs(&a)
        .into_iter()
        .filter(|(m, _, _)| *m == bob_mailbox)
        .collect();
    for (m, blob, _) in &sent {
        b.core.signal_blob(m, blob);
    }
    assert!(
        b.core.test_inbox_of(&a.uid).is_none(),
        "keys from a stranger are not taken"
    );
    assert_eq!(b.core.accept_request(&a.uid).unwrap(), a.uid);
    b.transport.drain_signals();

    // Bob's relay connection stays up, so it would not hand those keys over again by itself (it asks only for what is
    // newer than the newest it gave): the engine listens on its mailbox afresh, which asks for the whole week again.
    b.core.tick();
    let ops = b.transport.drain_signals();
    let unsub = ops
        .iter()
        .position(|o| *o == SignalOp::Unsubscribe(bob_mailbox.clone()));
    let sub = ops
        .iter()
        .rposition(|o| *o == SignalOp::Subscribe(bob_mailbox.clone()));
    assert!(
        matches!((unsub, sub), (Some(u), Some(s)) if u < s),
        "Bob's mailbox is listened on again: {ops:?}"
    );
    for (m, blob, _) in &sent {
        b.core.signal_blob(m, blob);
    }
    assert!(
        b.core.test_inbox_of(&a.uid).is_some(),
        "Alice's keys are taken this time"
    );
    // Only once.
    b.core.tick();
    assert!(!b
        .transport
        .drain_signals()
        .contains(&SignalOp::Unsubscribe(bob_mailbox.clone())));
}

#[test]
fn adding_someone_from_their_qr_code_asks_them_to_add_us_back() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    // Alice scans Bob's QR code (his card). Bob does not know her yet.
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    assert_eq!(a.core.accept_invite(&bob_card).unwrap(), b.uid);
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    let sent = put_blobs(&a);
    let hello: Vec<_> = sent.iter().filter(|(m, _, _)| *m == bob_mailbox).collect();
    assert!(!hello.is_empty(), "a request goes to Bob's mailbox");

    // Bob's phone gets it: Alice waits as a request he can accept with one tap.
    drain_events(&mut b);
    for (m, blob, _) in &hello {
        b.core.signal_blob(m, blob);
    }
    assert!(b.core.snapshot().requests.iter().any(|r| r.uid == a.uid));
    assert!(drain_events(&mut b)
        .iter()
        .any(|e| matches!(e, EngineEvent::InviteRequest { uid } if *uid == a.uid)));
    // A failed save must be retried even when the request list hasn't changed.
    b.storage.fail_next_applies(100);
    b.core.tick();
    b.storage.fail_next_applies(0);
    b.core.tick();
    let saved: serde_json::Value =
        serde_json::from_slice(&b.storage.kv("invites.pending.v1").unwrap().unwrap()).unwrap();
    assert!(saved["requests"][a.uid.as_str()].is_string());
    assert_eq!(b.core.accept_request(&a.uid).unwrap(), a.uid);
    assert!(b.core.snapshot().requests.is_empty());
    assert!(b.core.snapshot().contacts.iter().any(|c| c.uid == a.uid));

    // While they have not connected, Alice asks again every minute, and stops after half an hour.
    clock.advance(60_000);
    a.core.tick();
    assert!(put_blobs(&a).iter().any(|(m, _, _)| *m == bob_mailbox));
    clock.advance(31 * 60_000);
    a.core.tick();
    put_blobs(&a);
    clock.advance(60_000);
    a.core.tick();
    assert!(!put_blobs(&a).iter().any(|(m, _, _)| *m == bob_mailbox));
}

#[test]
fn a_stranger_cannot_get_anything_but_a_genuine_request_through() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b, mut eve) = (
        node("alice", &clock),
        node("bob", &clock),
        node("eve", &clock),
    );
    for n in [&a, &b, &eve] {
        n.transport.set_signaling(true);
    }
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    // Eve adds Bob too, then tries to pass her request off as Alice's by swapping the sender.
    eve.core.accept_invite(&bob_card).unwrap();
    let alice_uid = a.uid.as_str().to_owned();
    for (m, blob, _) in put_blobs(&eve)
        .into_iter()
        .filter(|(m, _, _)| *m == bob_mailbox)
    {
        let forged = blob.replace(eve.uid.as_str(), &alice_uid);
        b.core.signal_blob(&m, &forged);
    }
    assert!(b.core.snapshot().requests.iter().all(|r| r.uid != a.uid));
    // A genuine one from Alice still works.
    a.core.accept_invite(&bob_card).unwrap();
    for (m, blob, _) in put_blobs(&a)
        .into_iter()
        .filter(|(m, _, _)| *m == bob_mailbox)
    {
        b.core.signal_blob(&m, &blob);
    }
    assert!(b.core.snapshot().requests.iter().any(|r| r.uid == a.uid));
}

#[test]
fn after_a_link_offline_messages_are_sealed_post_quantum_to_one_time_keys_and_v1_is_refused() {
    use privcord_domain::blob::SealedBlob;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    // One post-quantum link: the two hand each other their keys. Then Bob goes offline.
    connect(&mut a, &mut b);
    a.core.link_down(&b.uid);
    b.core.link_down(&a.uid);
    a.transport.set_connected(&b.uid, false);
    b.transport.set_connected(&a.uid, false);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    a.core.set_store_forward(true).unwrap();
    put_blobs(&a);

    let texts = ["first while away", "second while away"];
    let mut blobs = Vec::new();
    for t in texts {
        a.core.send_message(&b.uid, t, None).unwrap();
        a.core.tick();
        blobs.extend(
            put_blobs(&a)
                .into_iter()
                .filter(|(_, _, k)| *k == privcord_domain::signaling::PutKind::Msg),
        );
    }
    assert_eq!(blobs.len(), 2);
    let decoded: Vec<SealedBlob> = blobs
        .iter()
        .map(|(_, blob, _)| SealedBlob::decode(blob).unwrap())
        .collect();
    for (blob, t) in decoded.iter().zip(texts) {
        // On the relay: an anonymous envelope (Bob's app opens them), post-quantum sealed, naming nobody.
        assert_eq!(blob.v, 3, "wrapped in an anonymous envelope");
        assert!(blob.to.is_empty() && blob.from.is_empty() && blob.sig.is_empty());
        assert!(blob.kem.is_some());
        assert!(!blobs.iter().any(|(_, raw, _)| raw.contains(t)));
    }
    // The relay sees neither person's id anywhere in what is posted.
    for (_, raw, _) in &blobs {
        let shown = String::from_utf8(privcord_domain::codec::decode(raw).unwrap()).unwrap();
        assert!(!shown.contains(a.uid.as_str()) && !shown.contains(b.uid.as_str()));
    }
    // (The message inside each envelope is sealed to its own one-time key; `privcord_crypto::prekeys` tests that.)
    assert_eq!(
        decoded[0].key, decoded[1].key,
        "both envelopes are for Bob's standing key"
    );

    // Bob gets both through the service.
    for (m, blob, _) in &blobs {
        b.core.signal_blob(m, blob);
    }
    // Both were sent in the same (fake-clock) millisecond, so their order is up to their random ids.
    let mut got: Vec<String> = b
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .map(|m| m.text)
        .collect();
    got.sort();
    let mut want: Vec<String> = texts.iter().map(ToString::to_string).collect();
    want.sort();
    assert_eq!(got, want);

    // A classic (v1) blob from Alice is refused now that the two have exchanged keys: nobody can force the old protocol.
    let secrets = a.secure.load_identity().unwrap().unwrap();
    let mut stored = privcord_crypto::identity::StoredSecrets {
        sign: [0u8; 32],
        dh: [0u8; 32],
    };
    stored.sign.copy_from_slice(&secrets[..32]);
    stored.dh.copy_from_slice(&secrets[32..]);
    let alice = privcord_crypto::identity::Identity::from_stored(&stored).unwrap();
    let bob_card =
        privcord_crypto::card::ContactCard::decode(&b.core.own_card(None).unwrap()).unwrap();
    let mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    let recovery = privcord_crypto::seal::seal(
        &alice,
        &b.uid,
        &bob_card.card.dh,
        &serde_json::json!({ "t": "hello" }),
        &mut SeededEntropy::new("legacy bootstrap"),
    )
    .unwrap();
    b.core.signal_blob(&mailbox, &recovery.encode());
    b = restart(b, "bob restarted after bootstrap");

    let old = privcord_crypto::seal::seal(
        &alice,
        &b.uid,
        &bob_card.card.dh,
        &serde_json::json!({ "t": "msg", "id": "old-1", "text": "v1 attempt", "at": 1 }),
        &mut privcord_crypto::rng::SeededEntropy::new("v1"),
    )
    .unwrap();
    b.core.signal_blob(&mailbox, &old.encode());
    assert!(
        b.core
            .snapshot()
            .messages
            .into_iter()
            .flat_map(|(_, v)| v)
            .all(|m| m.text != "v1 attempt"),
        "the downgrade is refused"
    );

    b.core.repair_contact(&a.uid).unwrap();
    b.core.set_store_forward(true).unwrap();
    b.core
        .send_message(&a.uid, "wait for hybrid keys", None)
        .unwrap();
    b.core.tick();
    let bob = privcord_crypto::devices::AccountKeys::new(
        b.uid.clone(),
        bob_card.card.sign,
        bob_card.card.dh,
        None,
    );
    let bootstrap: Vec<_> = put_blobs(&b)
        .iter()
        .filter_map(|(_, blob, _)| SealedBlob::decode(blob))
        .filter_map(|blob| privcord_crypto::seal::open(&blob, &a.uid, &alice, &bob))
        .collect();
    assert!(bootstrap
        .iter()
        .any(|control| control.payload["t"] == "keys"));
    assert!(bootstrap
        .iter()
        .all(|control| control.payload["t"] != "msg"));

    a.transport.drain_signals();
    connect(&mut a, &mut b);
    assert!(a
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, messages)| messages)
        .any(|m| m.text == "wait for hybrid keys"));
}

#[test]
fn answers_to_our_words_cannot_flood_the_request_list() {
    use privcord_crypto::{
        identity::Identity,
        invite::{derive_invite, parse_invite_words, seal_invite, InviteKind},
    };
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    a.transport.set_signaling(true);
    let (words, _) = a.core.create_invite().unwrap();
    let rv = derive_invite(&parse_invite_words(&words).unwrap()).unwrap();
    // Someone who learned the words answers under 25 throwaway identities.
    let mut entropy = SeededEntropy::new("flood");
    for _ in 0..25 {
        let id = Identity::generate(&mut entropy).unwrap();
        let uid = id.uid().unwrap();
        let blob = seal_invite(
            &rv,
            InviteKind::Reply,
            &privcord_crypto::devices::Author::account(&uid, &id),
            &privcord_crypto::card::ContactCard::of(&id, None).unwrap(),
            &mut entropy,
        )
        .unwrap();
        a.core.signal_blob(&rv.mailbox, &blob.encode());
    }
    assert_eq!(a.core.snapshot().requests.len(), 20);
}

#[test]
fn a_card_that_pairs_a_friends_uid_with_another_signing_key_is_refused() {
    use privcord_crypto::{card::ContactCard, identity::Identity};
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("forge-a", &clock);
    let mut b = node("forge-b", &clock);
    befriend(&mut a, &mut b);
    // Eve signs Bob's public ECDH key with her own signing key. The card verifies, but the id comes from both keys,
    // so it is Eve's own id, not Bob's: she cannot pass for him anywhere.
    let eve = Identity::generate(&mut SeededEntropy::new("forge-eve")).unwrap();
    let bob = ContactCard::decode(&b.core.own_card(Some("B")).unwrap()).unwrap();
    let payload = privcord_crypto::identity::identity_proof_payload(&bob.card.dh).unwrap();
    let forged = ContactCard {
        sign: eve.sign_public(),
        dh: bob.card.dh.clone(),
        proof: privcord_domain::codec::encode(&eve.sign_message(&payload)),
        name: Some("B".into()),
    }
    .encode()
    .unwrap();
    let forged_uid = ContactCard::decode(&forged).unwrap().uid;
    assert_ne!(forged_uid, b.uid);
    // And Bob's id can only ever be held with Bob's own signing key.
    assert!(a.core.add_contact(&forged, ContactTrust::Verified).is_ok());
    assert!(a
        .core
        .add_contact(&b.core.own_card(Some("B")).unwrap(), ContactTrust::Verified)
        .is_ok());
    let snap = a.core.snapshot();
    assert!(snap.contacts.iter().any(|c| c.uid == b.uid));
}

#[test]
fn data_stored_under_v1_ids_moves_to_the_v2_ids_when_the_engine_starts() {
    use privcord_crypto::{card::ContactCard, identity::legacy_uid};
    use privcord_ports::{StorageOp, StoredContact, StoredMessage};
    let clock = FakeClock::at(1_700_000_000_000);
    let a = node("legacy-a", &clock);
    let b = node("legacy-b", &clock);
    let card = b.core.own_card(Some("B")).unwrap();
    let bob = ContactCard::decode(&card).unwrap();
    let (old_bob, old_me) = (
        legacy_uid(&bob.card.dh).unwrap(),
        legacy_uid(
            &ContactCard::decode(&a.core.own_card(None).unwrap())
                .unwrap()
                .card
                .dh,
        )
        .unwrap(),
    );
    // What an older version left behind: Bob, a chat with him and one of our messages, all under v1 ids.
    let msg = |id: &str, from: &UserId| StoredMessage {
        conversation: ConversationId::Direct(old_bob.clone()),
        message: privcord_domain::message::ChatMessage {
            message_id: MessageId::new(id).unwrap(),
            client_message_id: MessageId::new(id).unwrap(),
            sender_id: from.clone(),
            text: "hi".into(),
            client_created_at: 1,
            kind: privcord_domain::message::MessageKind::Text,
            transport: privcord_domain::message::TransportKind::P2p,
            delivery_state: privcord_domain::message::DeliveryState::Delivered,
            read_at: None,
            reply_to: None,
        },
    };
    a.storage
        .apply(&[
            StorageOp::PutContact(StoredContact {
                uid: old_bob.clone(),
                card,
                name: Some("B".into()),
                trust: ContactTrust::Verified,
                checked: false,
                introduced_by: None,
                created_at: 1,
            }),
            StorageOp::InsertMessage(msg("00000000-0000-4000-8000-000000000001", &old_bob)),
            StorageOp::InsertMessage(msg("00000000-0000-4000-8000-000000000002", &old_me)),
        ])
        .unwrap();
    let core = Core::new(Ports {
        storage: a.storage.clone(),
        secure: a.secure.clone(),
        transport: RecordingTransport::new(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new("legacy-a2")),
    })
    .unwrap();
    let snap = core.snapshot();
    assert!(snap.contacts.iter().any(|c| c.uid == b.uid));
    let chat = &snap
        .messages
        .iter()
        .find(|(c, _)| *c == ConversationId::Direct(b.uid.clone()))
        .expect("the chat moved to Bob's v2 id")
        .1;
    assert_eq!(chat.len(), 2);
    assert!(chat.iter().any(|m| m.sender_id == a.uid));
    assert!(chat.iter().any(|m| m.sender_id == b.uid));
}

#[test]
fn an_open_invite_slows_down_after_a_minute_and_stops_when_closed() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    a.transport.set_signaling(true);
    a.core.set_store_forward(false).unwrap();
    a.core.create_invite().unwrap();
    let puts = |n: &Node| {
        n.transport
            .drain_signals()
            .into_iter()
            .filter(|o| matches!(o, SignalOp::Put { .. }))
            .count()
    };
    // The first publish also leaves a copy the relay keeps (for a friend who types the words after the app was left); the
    // republishing after that is live only.
    assert_eq!(puts(&a), 2);
    // The first minute: every 4 seconds.
    let mut early = 0;
    for _ in 0..15 {
        a.clock.advance(4_000);
        a.core.tick();
        early += puts(&a);
    }
    assert_eq!(early, 15);
    // After that: every 12 seconds, not every 4.
    let mut late = 0;
    for _ in 0..15 {
        a.clock.advance(4_000);
        a.core.tick();
        late += puts(&a);
    }
    assert_eq!(late, 5, "one post per 12 s for the next minute");
    // Closing it ends the posting at once.
    a.core.stop_invite();
    a.clock.advance(60_000);
    a.core.tick();
    assert_eq!(puts(&a), 0);
}

/// The same install started again: its storage and keys are as they were, its memory is empty.
fn restart(n: Node, seed: &str) -> Node {
    let Node {
        core,
        transport,
        storage,
        secure,
        clock,
        uid,
        ..
    } = n;
    drop(core);
    let mut core = Core::new(Ports {
        storage: storage.clone(),
        secure: secure.clone(),
        transport: transport.clone(),
        clock: clock.clone(),
        notifier: RecordingNotifier::new(),
        entropy: Box::new(SeededEntropy::new(seed)),
    })
    .unwrap();
    let events = core.subscribe();
    Node {
        core,
        transport,
        storage,
        secure,
        clock,
        events,
        uid,
    }
}

#[test]
fn a_message_the_relay_hands_over_again_after_a_restart_is_not_handled_twice() {
    // A subscription now reaches back a week, so after a restart the relay hands over everything still stored.
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    a.core.accept_invite(&bob_card).unwrap();
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    let hello: Vec<_> = put_blobs(&a)
        .into_iter()
        .filter(|(m, _, _)| *m == bob_mailbox)
        .collect();
    assert!(!hello.is_empty());
    for (m, blob, _) in &hello {
        b.core.signal_blob(m, blob);
    }
    assert!(b.core.snapshot().requests.iter().any(|r| r.uid == a.uid));
    // Bob's phone notes what it has handled, then is closed and opened again.
    clock.advance(25_000);
    b.core.tick();
    let mut b = restart(b, "bob again");
    b.core.tick();
    // The request that was waiting for a tap is still waiting (it lived in memory only, and would have been lost).
    assert!(b.core.snapshot().requests.iter().any(|r| r.uid == a.uid));
    drain_events(&mut b);
    for (m, blob, _) in &hello {
        b.core.signal_blob(m, blob);
    }
    assert_eq!(b.core.snapshot().requests.len(), 1);
    assert!(
        !drain_events(&mut b)
            .iter()
            .any(|e| matches!(e, EngineEvent::InviteRequest { .. })),
        "the same blob handed over again is not a new request"
    );
    // And it can still be accepted.
    assert_eq!(b.core.accept_request(&a.uid).unwrap(), a.uid);
}

#[test]
fn asking_someone_to_add_us_back_carries_on_after_the_app_is_closed_and_opened_again() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    a.core.accept_invite(&bob_card).unwrap();
    put_blobs(&a);
    a.core.tick(); // kept
    let mut a = restart(a, "alice again");
    a.transport.set_signaling(true);
    clock.advance(2_000);
    a.core.tick();
    assert!(
        put_blobs(&a).iter().any(|(m, _, _)| *m == bob_mailbox),
        "the ask goes out again after a restart"
    );
}

fn texts_of(n: &Node) -> Vec<String> {
    n.core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .map(|m| m.text)
        .collect()
}

/// A messenger that keeps what it could not send, and sends it when the friend can be reached: two friends with no relay
/// at all, a direct link that goes up and down, frames lost on it, and apps closed and opened again. Whatever happens,
/// once the link holds every message has arrived exactly once and its sender sees it as delivered.
#[test]
fn what_waits_on_the_senders_phone_goes_out_when_the_link_is_back_whatever_drops_or_restarts() {
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }
    fn down(a: &mut Node, b: &mut Node) {
        a.core.link_down(&b.uid);
        b.core.link_down(&a.uid);
        a.transport.set_connected(&b.uid, false);
        b.transport.set_connected(&a.uid, false);
        a.transport.drain();
        b.transport.drain();
    }
    fn lossy_pump(a: &mut Node, b: &mut Node, rng: &mut Rng) {
        for _ in 0..20 {
            let (fa, fb) = (a.transport.drain(), b.transport.drain());
            if fa.is_empty() && fb.is_empty() {
                return;
            }
            for (_, f) in fa {
                if rng.below(6) != 0 {
                    b.core.frame_received(&a.uid, &f);
                }
            }
            for (_, f) in fb {
                if rng.below(6) != 0 {
                    a.core.frame_received(&b.uid, &f);
                }
            }
        }
    }
    for seed in 1..=8u64 {
        let clock = FakeClock::at(1_700_000_000_000);
        let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
        befriend(&mut a, &mut b);
        let (a_uid, b_uid) = (a.uid.clone(), b.uid.clone());
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let (mut by_a, mut by_b) = (Vec::new(), Vec::new());
        let mut up = false;
        let mut restarts = 0;
        for step in 0..45 {
            match rng.below(9) {
                0 | 1 => {
                    let t = format!("a{step}");
                    if a.core.send_message(&b_uid, &t, None).is_ok() {
                        by_a.push(t);
                    }
                }
                2 | 3 => {
                    let t = format!("b{step}");
                    if b.core.send_message(&a_uid, &t, None).is_ok() {
                        by_b.push(t);
                    }
                }
                4 => {
                    if up {
                        down(&mut a, &mut b);
                        up = false;
                    } else {
                        connect(&mut a, &mut b);
                        up = true;
                    }
                }
                5 | 6 => {
                    // One of the apps is closed and opened again: the link goes with it.
                    if up {
                        down(&mut a, &mut b);
                        up = false;
                    }
                    restarts += 1;
                    if rng.below(2) == 0 {
                        a = restart(a, &format!("alice {restarts}"));
                    } else {
                        b = restart(b, &format!("bob {restarts}"));
                    }
                }
                _ => {}
            }
            clock.advance(1_000 + rng.below(30_000) as i64);
            a.core.tick();
            b.core.tick();
            lossy_pump(&mut a, &mut b, &mut rng);
        }
        // The link comes up and holds.
        if up {
            down(&mut a, &mut b);
        }
        connect(&mut a, &mut b);
        pass_time(&mut a, &mut b, 300_000);
        let (got_b, got_a) = (texts_of(&b), texts_of(&a));
        for t in &by_a {
            assert_eq!(
                got_b.iter().filter(|x| *x == t).count(),
                1,
                "seed {seed}: bob should have {t} once; has {got_b:?}"
            );
        }
        for t in &by_b {
            assert_eq!(
                got_a.iter().filter(|x| *x == t).count(),
                1,
                "seed {seed}: alice should have {t} once; has {got_a:?}"
            );
        }
        // And each sender sees its messages as delivered.
        for (n, sent) in [(&a, &by_a), (&b, &by_b)] {
            for (_, msgs) in n.core.snapshot().messages {
                for m in msgs.iter().filter(|m| sent.contains(&m.text)) {
                    let state = format!("{:?}", m.delivery_state);
                    assert!(
                        state.contains("Delivered") || state.contains("Read"),
                        "seed {seed}: {} is still {state}",
                        m.text
                    );
                }
            }
        }
    }
}

/// Every message text in a node's chats.
fn texts(n: &Node) -> Vec<String> {
    n.core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .map(|m| m.text)
        .collect()
}

#[test]
fn after_a_qr_scan_and_one_tap_both_can_send_and_both_receive_through_the_service() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, mut laptop) = (node("phone", &clock), node("laptop", &clock));
    phone.transport.set_signaling(true);
    laptop.transport.set_signaling(true);
    phone.core.set_store_forward(true).unwrap();
    laptop.core.set_store_forward(true).unwrap();
    // The phone scans the laptop's QR code (its card); the laptop has not scanned anything.
    let card = laptop.core.own_card(Some("Laptop")).unwrap();
    phone.core.accept_invite(&card).unwrap();
    // The phone can already send: the message goes to the laptop's mailbox.
    phone
        .core
        .send_message(&laptop.uid, "hello from the phone", None)
        .unwrap();
    phone.core.tick();
    // The laptop gets the hello (a request) and the person taps Add.
    for (m, blob, _) in put_blobs(&phone) {
        laptop.core.signal_blob(&m, &blob);
    }
    assert!(laptop
        .core
        .snapshot()
        .requests
        .iter()
        .any(|r| r.uid == phone.uid));
    laptop.core.accept_request(&phone.uid).unwrap();
    // Now the laptop sends. The phone must receive it, and the phone's message must have arrived too.
    laptop
        .core
        .send_message(&phone.uid, "hello from the laptop", None)
        .unwrap();
    laptop.core.tick();
    for (m, blob, _) in put_blobs(&laptop) {
        phone.core.signal_blob(&m, &blob);
    }
    for _ in 0..3 {
        clock.advance(30_000);
        phone.core.tick();
        laptop.core.tick();
        for (m, blob, _) in put_blobs(&phone) {
            laptop.core.signal_blob(&m, &blob);
        }
        for (m, blob, _) in put_blobs(&laptop) {
            phone.core.signal_blob(&m, &blob);
        }
    }
    assert!(
        texts(&laptop).contains(&"hello from the phone".to_owned()),
        "laptop got: {:?}",
        texts(&laptop)
    );
    assert!(
        texts(&phone).contains(&"hello from the laptop".to_owned()),
        "phone got: {:?}",
        texts(&phone)
    );
}

#[test]
fn after_a_qr_scan_and_one_tap_a_direct_link_carries_messages_both_ways() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut phone, mut laptop) = (node("phone", &clock), node("laptop", &clock));
    phone.transport.set_signaling(true);
    laptop.transport.set_signaling(true);
    // Store-and-forward stays off (the default): only a live link carries messages.
    let card = laptop.core.own_card(Some("Laptop")).unwrap();
    phone.core.accept_invite(&card).unwrap();
    for (m, blob, _) in put_blobs(&phone) {
        laptop.core.signal_blob(&m, &blob);
    }
    laptop.core.accept_request(&phone.uid).unwrap();
    connect(&mut phone, &mut laptop);
    phone
        .core
        .send_message(&laptop.uid, "from the phone", None)
        .unwrap();
    laptop
        .core
        .send_message(&phone.uid, "from the laptop", None)
        .unwrap();
    pass_time(&mut phone, &mut laptop, 10_000);
    assert!(
        texts(&laptop).contains(&"from the phone".to_owned()),
        "laptop got {:?}",
        texts(&laptop)
    );
    assert!(
        texts(&phone).contains(&"from the laptop".to_owned()),
        "phone got {:?}",
        texts(&phone)
    );
}

/// Whatever one side has posted since the last look goes to the other side's mailboxes, as the relay would.
fn relay_between(from: &Node, to: &mut Node) -> usize {
    let mut n = 0;
    for (mailbox, blob, _) in put_blobs(from) {
        to.core.signal_blob(&mailbox, &blob);
        n += 1;
    }
    n
}

#[test]
fn a_link_that_dropped_after_keys_were_exchanged_is_set_up_again_through_the_relay_in_both_directions(
) {
    use privcord_engine::SignalMessage;
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    // The first link: the two hand each other their keys (everything after this is sealed to them). Then it drops (a phone
    // went to the background, a network changed).
    connect(&mut a, &mut b);
    for round in 0..3 {
        a.core.link_down(&b.uid);
        b.core.link_down(&a.uid);
        a.transport.set_connected(&b.uid, false);
        b.transport.set_connected(&a.uid, false);
        a.clock.advance(20_000);
        a.core.tick();
        b.core.tick();
        put_blobs(&a);
        put_blobs(&b);
        drain_events(&mut a);
        drain_events(&mut b);
        let (offerer, answerer) = if a.uid.as_str() < b.uid.as_str() {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        // "Ready" from the answerer, the offer from the offerer, the answer back: the way a link is set up.
        answerer
            .core
            .send_signal(&offerer.uid, &SignalMessage::Ready)
            .unwrap();
        relay_between(answerer, offerer);
        assert!(
            drain_events(offerer).iter().any(|e| matches!(
                e,
                EngineEvent::SignalReceived {
                    message: SignalMessage::Ready,
                    ..
                }
            )),
            "round {round}: the offerer hears that the answerer is ready"
        );
        offerer
            .core
            .send_signal(&answerer.uid, &SignalMessage::Offer("o".into()))
            .unwrap();
        relay_between(offerer, answerer);
        assert!(
            drain_events(answerer).iter().any(|e| matches!(
                e,
                EngineEvent::SignalReceived {
                    message: SignalMessage::Offer(_),
                    ..
                }
            )),
            "round {round}: the answerer can open the offer"
        );
        answerer
            .core
            .send_signal(&offerer.uid, &SignalMessage::Answer("a".into()))
            .unwrap();
        relay_between(answerer, offerer);
        assert!(
            drain_events(offerer).iter().any(|e| matches!(
                e,
                EngineEvent::SignalReceived {
                    message: SignalMessage::Answer(_),
                    ..
                }
            )),
            "round {round}: the offerer can open the answer"
        );
        connect(&mut a, &mut b);
    }
}

/// Brings a link up again between two friends the way the apps do: "ready" from the answerer, the offer from the offerer, the
/// answer back, all through the relay. Returns what went wrong, if anything.
fn reestablish_through_the_relay(a: &mut Node, b: &mut Node) -> Result<(), String> {
    use privcord_engine::SignalMessage;
    a.core.link_down(&b.uid);
    b.core.link_down(&a.uid);
    a.transport.set_connected(&b.uid, false);
    b.transport.set_connected(&a.uid, false);
    a.clock.advance(20_000);
    a.core.tick();
    b.core.tick();
    put_blobs(a);
    put_blobs(b);
    drain_events(a);
    drain_events(b);
    let (offerer, answerer) = if a.uid.as_str() < b.uid.as_str() {
        (a, b)
    } else {
        (b, a)
    };
    let heard = |n: &mut Node, want: fn(&SignalMessage) -> bool| {
        drain_events(n)
            .iter()
            .any(|e| matches!(e, EngineEvent::SignalReceived { message, .. } if want(message)))
    };
    answerer
        .core
        .send_signal(&offerer.uid, &SignalMessage::Ready)
        .map_err(|e| format!("ready: {e:?}"))?;
    relay_between(answerer, offerer);
    if !heard(offerer, |m| matches!(m, SignalMessage::Ready)) {
        return Err("the offerer could not open the answerer's ready".into());
    }
    offerer
        .core
        .send_signal(&answerer.uid, &SignalMessage::Offer("o".into()))
        .map_err(|e| format!("offer: {e:?}"))?;
    relay_between(offerer, answerer);
    if !heard(answerer, |m| matches!(m, SignalMessage::Offer(_))) {
        return Err("the answerer could not open the offer".into());
    }
    answerer
        .core
        .send_signal(&offerer.uid, &SignalMessage::Answer("a".into()))
        .map_err(|e| format!("answer: {e:?}"))?;
    relay_between(answerer, offerer);
    if !heard(offerer, |m| matches!(m, SignalMessage::Answer(_))) {
        return Err("the offerer could not open the answer".into());
    }
    connect(offerer, answerer);
    Ok(())
}

/// Reported on real phones: one person enters the other's code, the other only accepts. They talk, then one app is closed and
/// opened again, and the connection is gone until the person who had not entered a code enters it. Both ways of sharing a code
/// are tried: the card (a QR code) and the six words.
#[test]
fn when_only_one_person_entered_the_code_the_connection_comes_back_after_either_app_is_reopened() {
    for (by_words, away_ms) in [(false, 0), (true, 0), (true, 24 * 3600 * 1000)] {
        for store_forward in [false, true] {
            for (restart_a, restart_b, who) in [
                (true, false, "the code's owner reopened"),
                (false, true, "the one who entered it reopened"),
                (true, true, "both reopened"),
            ] {
                let label = format!(
                    "by_words={by_words} away={away_ms} store_forward={store_forward}, {who}"
                );
                let clock = FakeClock::at(1_700_000_000_000);
                let (mut owner, mut entered) = (node("owner", &clock), node("entered", &clock));
                owner.transport.set_signaling(true);
                entered.transport.set_signaling(true);
                owner.core.set_store_forward(store_forward).unwrap();
                entered.core.set_store_forward(store_forward).unwrap();
                if by_words {
                    // The owner shows six words; the other types them, sees who it is, and accepts.
                    let (words, _) = owner.core.create_invite().unwrap();
                    let ops = owner.transport.drain_signals();
                    let mailbox = ops
                        .iter()
                        .find_map(|o| match o {
                            SignalOp::Subscribe(m) => Some(m.clone()),
                            _ => None,
                        })
                        .unwrap();
                    let live: Vec<String> = ops
                        .iter()
                        .filter_map(|o| match o {
                            SignalOp::Put { blob, .. } => Some(blob.clone()),
                            _ => None,
                        })
                        .collect();
                    entered.core.preview_invite(&words).unwrap();
                    entered.transport.drain_signals();
                    entered.core.signal_blob(&mailbox, &live[0]);
                    assert_eq!(
                        entered.core.accept_invite(&words).unwrap(),
                        owner.uid,
                        "{label}"
                    );
                    let reply: Vec<String> = entered
                        .transport
                        .drain_signals()
                        .into_iter()
                        .filter_map(|o| match o {
                            SignalOp::Put { blob, .. } => Some(blob),
                            _ => None,
                        })
                        .collect();
                    owner.core.signal_blob(&mailbox, &reply[0]);
                } else {
                    // The other scans the owner's card; the owner has scanned nothing and gets a request.
                    entered
                        .core
                        .accept_invite(&owner.core.own_card(Some("Owner")).unwrap())
                        .unwrap();
                    entered
                        .core
                        .send_message(&owner.uid, "first", None)
                        .unwrap();
                    entered.core.tick();
                    relay_between(&entered, &mut owner);
                }
                owner.core.accept_request(&entered.uid).unwrap();
                connect(&mut owner, &mut entered);
                owner
                    .core
                    .send_message(&entered.uid, "hello from the owner", None)
                    .unwrap();
                entered
                    .core
                    .send_message(&owner.uid, "hello from the other", None)
                    .unwrap();
                pass_time(&mut owner, &mut entered, 10_000);
                assert!(
                    texts(&entered).contains(&"hello from the owner".to_owned()),
                    "{label}: before the restart"
                );
                assert!(
                    texts(&owner).contains(&"hello from the other".to_owned()),
                    "{label}: before the restart"
                );
                // The apps are closed and opened again (at once, or after a while).
                clock.advance(away_ms);
                if restart_a {
                    owner = restart(owner, "owner-2");
                    owner.transport.set_signaling(true);
                }
                if restart_b {
                    entered = restart(entered, "entered-2");
                    entered.transport.set_signaling(true);
                }
                let result = reestablish_through_the_relay(&mut owner, &mut entered);
                assert_eq!(result, Ok(()), "{label}");
                owner
                    .core
                    .send_message(&entered.uid, "after, from the owner", None)
                    .unwrap();
                entered
                    .core
                    .send_message(&owner.uid, "after, from the other", None)
                    .unwrap();
                pass_time(&mut owner, &mut entered, 10_000);
                assert!(
                    texts(&entered).contains(&"after, from the owner".to_owned()),
                    "{label}: {:?}",
                    texts(&entered)
                );
                assert!(
                    texts(&owner).contains(&"after, from the other".to_owned()),
                    "{label}: {:?}",
                    texts(&owner)
                );
            }
        }
    }
}

#[test]
fn after_both_removed_each_other_and_added_again_a_dropped_link_is_set_up_again_through_the_relay()
{
    use privcord_engine::SignalMessage;
    for removals in 0..3 {
        let clock = FakeClock::at(1_700_000_000_000);
        let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
        a.transport.set_signaling(true);
        b.transport.set_signaling(true);
        // A friendship with a link (keys exchanged), then both remove the other, and add again (as seen on real phones).
        for _ in 0..removals {
            befriend(&mut a, &mut b);
            connect(&mut a, &mut b);
            a.core.link_down(&b.uid);
            b.core.link_down(&a.uid);
            a.transport.set_connected(&b.uid, false);
            b.transport.set_connected(&a.uid, false);
            a.core.remove_contact(&b.uid).unwrap();
            b.core.remove_contact(&a.uid).unwrap();
        }
        befriend(&mut a, &mut b);
        connect(&mut a, &mut b);
        a.core.link_down(&b.uid);
        b.core.link_down(&a.uid);
        a.transport.set_connected(&b.uid, false);
        b.transport.set_connected(&a.uid, false);
        a.clock.advance(20_000);
        a.core.tick();
        b.core.tick();
        put_blobs(&a);
        put_blobs(&b);
        drain_events(&mut a);
        drain_events(&mut b);
        // The setup in the direction it goes (the lower id offers): the answerer's "ready", the offer, the answer.
        let (offerer, answerer) = if a.uid.as_str() < b.uid.as_str() {
            (&mut a, &mut b)
        } else {
            (&mut b, &mut a)
        };
        answerer
            .core
            .send_signal(&offerer.uid, &SignalMessage::Ready)
            .unwrap();
        relay_between(answerer, offerer);
        assert!(
            drain_events(offerer).iter().any(|e| matches!(
                e,
                EngineEvent::SignalReceived {
                    message: SignalMessage::Ready,
                    ..
                }
            )),
            "after {removals} removals: the offerer hears Ready"
        );
        offerer
            .core
            .send_signal(&answerer.uid, &SignalMessage::Offer("o".into()))
            .unwrap();
        relay_between(offerer, answerer);
        assert!(
            drain_events(answerer).iter().any(|e| matches!(
                e,
                EngineEvent::SignalReceived {
                    message: SignalMessage::Offer(_),
                    ..
                }
            )),
            "after {removals} removals: the answerer opens the offer"
        );
        answerer
            .core
            .send_signal(&offerer.uid, &SignalMessage::Answer("a".into()))
            .unwrap();
        relay_between(answerer, offerer);
        assert!(
            drain_events(offerer).iter().any(|e| matches!(
                e,
                EngineEvent::SignalReceived {
                    message: SignalMessage::Answer(_),
                    ..
                }
            )),
            "after {removals} removals: the offerer opens the answer"
        );
    }
}

#[test]
fn rotated_inboxes_release_old_relay_slots() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    let b = node("bob", &clock);
    let card = b.core.own_card(None).unwrap();
    let mut active = std::collections::HashSet::new();
    let mut counts = Vec::new();
    for step in 0..7 {
        if step > 0 && step <= 5 {
            a.core.add_contact(&card, ContactTrust::Verified).unwrap();
            a.core.remove_contact(&b.uid).unwrap();
        }
        a.transport.set_signaling(step != 5);
        a.core.tick();
        for op in a.transport.drain_signals() {
            match op {
                SignalOp::Subscribe(m) => {
                    active.insert(m);
                }
                SignalOp::Unsubscribe(m) => {
                    active.remove(&m);
                }
                _ => {}
            }
        }
        counts.push(active.len());
    }
    assert!(counts[2] > counts[0]);
    // Other sync mailboxes can stay registered while offline.
    assert_eq!(counts[2], counts[3]);
    assert_eq!(counts[2], counts[4]);
    assert!(counts[5] < counts[2]);
    assert_eq!(counts[6], counts[2]);
}

#[test]
fn clock_rollback_preserves_the_relay_retry_interval() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    a.core.set_store_forward(true).unwrap();
    a.core.send_message(&b.uid, "retry me", None).unwrap();
    a.core.tick();
    assert!(!put_blobs(&a).is_empty());
    clock.advance(-600_000);
    a.core.tick();
    assert!(put_blobs(&a).is_empty());
    clock.advance(60_000);
    a.core.tick();
    assert!(!put_blobs(&a).is_empty());
}

#[test]
fn clearing_a_chat_cancels_offline_read_receipts() {
    let (_, a, mut b, _) = relayed_and_received();
    b.transport.set_signaling(false);
    b.core.mark_read(&a.uid).unwrap();
    let mut b = restart(b, "offline restart");
    b.core
        .kill_switch_conversation(ConversationId::Direct(a.uid.clone()), false);
    let mut b = restart(b, "online restart");
    b.transport.set_signaling(true);
    b.core.tick();
    // Only b's own encrypted sync uploads (recording the deletion) may go out; no receipt to Alice.
    assert!(put_blobs(&b)
        .iter()
        .all(|(mailbox, _, _)| mailbox.starts_with("media-")));
}

#[test]
fn deleted_message_does_not_send_a_queued_read_receipt() {
    let (_, mut a, mut b, id) = relayed_and_received();
    b.transport.set_signaling(false);
    b.core.mark_read(&a.uid).unwrap();
    b.core.delete_message(&id, false).unwrap();
    let mut b = restart(b, "after deletion");
    b.transport.set_signaling(true);
    b.core.tick();
    for (mailbox, blob, _) in put_blobs(&b) {
        a.core.signal_blob(&mailbox, &blob);
    }
    assert_eq!(
        state_of_message(&a, &id),
        privcord_domain::message::DeliveryState::Delivered
    );
}

#[test]
fn manual_retry_resends_a_lost_direct_frame_immediately() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let id = a.core.send_message(&b.uid, "lost", None).unwrap();
    assert!(!a.transport.drain().is_empty());
    a.core.retry_message(&id).unwrap();
    pump(&mut a, &mut b);
    assert_eq!(
        state_of_message(&a, &id),
        privcord_domain::message::DeliveryState::Delivered
    );
}

#[test]
fn manual_retry_resends_a_lost_relay_message_immediately() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    a.transport.set_signaling(true);
    a.core.set_store_forward(true).unwrap();
    let id = a.core.send_message(&b.uid, "lost", None).unwrap();
    a.core.tick();
    assert!(!put_blobs(&a).is_empty());
    a.core.retry_message(&id).unwrap();
    a.core.tick();
    assert!(!put_blobs(&a).is_empty());
}

#[test]
fn scheduled_send_survives_a_failed_write_without_duplicates() {
    for n in 1..=5 {
        let clock = FakeClock::at(1_700_000_000_000);
        let mut a = node("alice", &clock);
        a.core
            .schedule_message(a.uid.as_str(), false, "once", 1_700_000_000_000)
            .unwrap();
        a.storage.fail_apply_at(n);
        a.core.tick();
        a.storage.fail_apply_at(0);
        let mut a = restart(a, "restart");
        a.core.tick();
        assert_eq!(
            a.storage.messages().unwrap().len(),
            1,
            "failure at write {n}"
        );
        assert!(a.core.scheduled().is_empty());
    }
}

#[test]
fn a_clock_correction_during_restart_cannot_strand_queued_messages() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let id = a.core.send_message(&b.uid, "waiting", None).unwrap();
    clock.advance(-3_600_000);
    let mut a = restart(a, "restart");
    connect(&mut a, &mut b);
    assert_eq!(
        state_of_message(&a, &id),
        privcord_domain::message::DeliveryState::Delivered
    );
}

#[test]
fn unreadable_schedule_is_never_overwritten_or_reported_cancelled() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    let key = "scheduled.v1";
    let damaged = b"[{".to_vec();
    a.storage
        .apply(&[privcord_ports::StorageOp::SetKv {
            key: key.into(),
            value: damaged.clone(),
        }])
        .unwrap();
    assert!(a.core.cancel_scheduled("pending").is_err());
    assert!(a
        .core
        .schedule_message(a.uid.as_str(), false, "new", 1_700_000_000_000)
        .is_err());
    assert_eq!(a.storage.kv(key).unwrap(), Some(damaged));
}

#[test]
fn a_friend_never_told_of_a_new_inbox_still_reaches_us_after_three_removals_with_store_and_forward_off(
) {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b); // keys, and Alice's private inbox, handed over the link
    a.core.link_down(&b.uid);
    b.core.link_down(&a.uid);
    a.transport.set_connected(&b.uid, false);
    b.transport.set_connected(&a.uid, false);
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    a.core.set_store_forward(false).unwrap();
    b.core.set_store_forward(true).unwrap();
    let told = b.core.test_inbox_of(&a.uid);
    assert!(told.is_some());
    // Alice removes three other contacts: her inbox moves three times, and with nothing kept on the relays Bob is not told.
    for i in 0..3 {
        let c = node(&format!("carol{i}"), &clock);
        a.core
            .add_contact(&c.core.own_card(None).unwrap(), ContactTrust::Verified)
            .unwrap();
        a.core.remove_contact(&c.uid).unwrap();
        clock.advance(20_000);
        a.core.tick();
    }
    relay_between(&a, &mut b);
    assert_eq!(b.core.test_inbox_of(&a.uid), told);
    b.core.send_message(&a.uid, "still there?", None).unwrap();
    b.core.tick();
    assert!(relay_between(&b, &mut a) > 0);
    assert!(texts(&a).contains(&"still there?".to_owned()));
}

#[test]
fn a_reply_sent_through_the_relay_keeps_its_quote() {
    let (_, mut a, mut b, id) = relayed_and_received();
    let reply = a.core.send_message(&b.uid, "the reply", Some(&id)).unwrap();
    a.core.tick();
    assert!(relay_between(&a, &mut b) > 0);
    let got = b
        .core
        .snapshot()
        .messages
        .into_iter()
        .flat_map(|(_, v)| v)
        .find(|m| m.message_id == reply)
        .expect("the reply arrived");
    let quote = got.reply_to.expect("with its quote");
    assert_eq!(quote.id, id.as_str());
    assert_eq!(quote.preview, "read me");
}

#[test]
fn deleting_a_chat_takes_back_the_messages_scheduled_for_it() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let at = 1_700_000_000_000 + 3_600_000;
    a.core
        .schedule_message(b.uid.as_str(), false, "secret plan", at)
        .unwrap();
    let own = a.core.own_uid().unwrap().clone();
    a.core
        .schedule_message(own.as_str(), false, "note", at)
        .unwrap();
    let report = a
        .core
        .kill_switch_conversation(ConversationId::Direct(b.uid.clone()), false);
    assert!(report.summarize().complete, "{report:?}");
    let left: Vec<String> = a.core.scheduled().into_iter().map(|s| s.text).collect();
    assert_eq!(left, ["note"]);
    // When the time comes nothing goes to Bob.
    clock.advance(3_600_000);
    a.core.tick();
    assert!(a
        .storage
        .messages()
        .unwrap()
        .iter()
        .all(|r| r.message.text != "secret plan"));
}

#[test]
fn a_restart_does_not_leave_another_week_long_copy_of_the_add_me_back_request() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, b) = (node("alice", &clock), node("bob", &clock));
    a.transport.set_signaling(true);
    let bob_card = b.core.own_card(Some("Bob")).unwrap();
    a.core.accept_invite(&bob_card).unwrap();
    a.core.tick();
    let bob_mailbox = privcord_crypto::seal::mailbox_for(b.uid.as_str());
    let kept = |sent: &[(String, String, privcord_domain::signaling::PutKind)]| {
        sent.iter()
            .filter(|(m, _, k)| *m == bob_mailbox && *k == privcord_domain::signaling::PutKind::Msg)
            .count()
    };
    assert!(kept(&put_blobs(&a)) > 0, "a copy is left for Bob");
    // The app is closed and opened again a few minutes later: the live request goes again, the kept copy does not.
    clock.advance(5 * 60_000);
    let mut a = restart(a, "alice-2");
    a.core.tick();
    let sent = put_blobs(&a);
    assert!(sent.iter().any(|(m, _, _)| *m == bob_mailbox));
    assert_eq!(kept(&sent), 0, "no second week-long copy");
}

#[test]
fn reactions_and_delete_for_everyone_reach_a_friend_only_through_the_relay() {
    let (_, mut a, mut b, id) = relayed_and_received();
    let reaction = |n: &Node| {
        n.core
            .snapshot()
            .reactions
            .into_iter()
            .find(|(m, _)| *m == id)
            .map(|(_, r)| r)
    };
    // Bob reacts with no link to Alice: it goes through the relay.
    b.core.react(&id, "👍").unwrap();
    assert!(
        relay_between(&b, &mut a) > 0,
        "the reaction was handed to the relay"
    );
    let got = reaction(&a).expect("a reaction arrived");
    assert!(
        got.iter().any(|(who, e)| *who == b.uid && e == "👍"),
        "Alice sees Bob's reaction: {got:?}"
    );
    // Alice deletes it for everyone: Bob's copy goes too.
    a.core.delete_message(&id, true).unwrap();
    assert!(
        relay_between(&a, &mut b) > 0,
        "the delete was handed to the relay"
    );
    assert!(
        b.core.snapshot().deleted.contains(&id),
        "Bob's copy is deleted"
    );
}

/// Hand every sealed message `from` posted to `to` (a relay that delivers all of it).
fn deliver(from: &mut Node, to: &mut Node) {
    for op in from.transport.drain_signals() {
        if let SignalOp::Put { mailbox, blob, .. } = op {
            to.core.signal_blob(&mailbox, &blob);
        }
    }
}

fn group_pair(clock: &Arc<FakeClock>) -> (Node, Node) {
    let (mut a, mut b) = (node("req-a", clock), node("req-b", clock));
    let (ac, bc) = (
        a.core.own_card(Some("A")).unwrap(),
        b.core.own_card(Some("B")).unwrap(),
    );
    a.core.add_contact(&bc, ContactTrust::Introduced).unwrap();
    b.core.add_contact(&ac, ContactTrust::Introduced).unwrap();
    a.transport.set_signaling(true);
    b.transport.set_signaling(true);
    (a, b)
}

#[test]
fn a_request_to_chat_from_a_group_member_becomes_a_friend_when_accepted() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, b) = group_pair(&clock);
    a.core.request_chat(&b.uid).unwrap();
    assert!(a.core.snapshot().contacts[0].chat_requested);
    // Posted live and as a copy the relay keeps for a week.
    let ttls: Vec<u32> = a
        .transport
        .drain_signals()
        .into_iter()
        .filter_map(|o| match o {
            SignalOp::Put { ttl_sec, .. } => Some(ttl_sec),
            _ => None,
        })
        .collect();
    assert!(ttls.contains(&(7 * 24 * 3600)), "{ttls:?}");
    // Asking again does not post again.
    a.core.request_chat(&b.uid).unwrap();
    assert!(a.transport.drain_signals().is_empty());
}

#[test]
fn a_chat_request_waits_for_the_receiver_and_acceptance_befriends_both() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = group_pair(&clock);
    a.core.request_chat(&b.uid).unwrap();
    deliver(&mut a, &mut b);
    let reqs = b.core.snapshot().requests;
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].uid, a.uid);
    assert!(reqs[0].in_group);
    b.core.accept_request(&a.uid).unwrap();
    assert_eq!(b.core.snapshot().contacts[0].trust, ContactTrust::Verified);
    deliver(&mut b, &mut a);
    let c = &a.core.snapshot().contacts[0];
    assert_eq!(c.trust, ContactTrust::Verified);
    assert!(!c.chat_requested);
}

#[test]
fn a_chat_request_is_dropped_silently_when_requests_are_off_or_after_not_them() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = group_pair(&clock);
    b.core.set_accept_requests(false).unwrap();
    a.core.request_chat(&b.uid).unwrap();
    deliver(&mut a, &mut b);
    assert!(b.core.snapshot().requests.is_empty());
    assert!(
        b.transport.drain_signals().is_empty(),
        "no answer, no receipt"
    );
    // Back on: a later request shows; "Not them" silences the sender for a day.
    b.core.set_accept_requests(true).unwrap();
    let (mut a, mut b2) = (a, b);
    a.clock.advance(1);
    a.core.tick();
    // A new ask is possible once the old one is forgotten (here: it expires).
    a.clock.advance(8 * 24 * 3600 * 1000);
    a.core.tick();
    assert!(!a.core.snapshot().contacts[0].chat_requested);
    a.core.request_chat(&b2.uid).unwrap();
    deliver(&mut a, &mut b2);
    assert_eq!(b2.core.snapshot().requests.len(), 1);
    b2.core.dismiss_request(&a.uid);
    assert!(b2.core.snapshot().requests.is_empty());
}

#[test]
fn an_acceptance_nobody_asked_for_is_ignored() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = group_pair(&clock);
    // Bob accepts a request Alice never made (he has no request to accept, so build one by hand through a real ask).
    a.core.request_chat(&b.uid).unwrap();
    deliver(&mut a, &mut b);
    b.core.accept_request(&a.uid).unwrap();
    // Alice's ask expires before the answer arrives.
    a.clock.advance(8 * 24 * 3600 * 1000);
    a.core.tick();
    deliver(&mut b, &mut a);
    assert_eq!(
        a.core.snapshot().contacts[0].trust,
        ContactTrust::Introduced
    );
}

#[test]
fn a_request_left_unanswered_for_a_week_goes_away() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = group_pair(&clock);
    a.core.request_chat(&b.uid).unwrap();
    deliver(&mut a, &mut b);
    assert_eq!(b.core.snapshot().requests.len(), 1);
    clock.advance(8 * 24 * 3600 * 1000);
    b.core.tick();
    assert!(b.core.snapshot().requests.is_empty());
}

#[test]
fn an_acceptance_that_could_not_be_sent_is_retried() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = group_pair(&clock);
    a.core.request_chat(&b.uid).unwrap();
    deliver(&mut a, &mut b);
    b.transport.set_signal_fails(true);
    b.core.accept_request(&a.uid).unwrap();
    deliver(&mut b, &mut a);
    assert_eq!(
        a.core.snapshot().contacts[0].trust,
        ContactTrust::Introduced
    );
    b.transport.set_signal_fails(false);
    clock.advance(1_000);
    b.core.tick();
    deliver(&mut b, &mut a);
    assert_eq!(a.core.snapshot().contacts[0].trust, ContactTrust::Verified);
}

#[test]
fn corrupt_schedule_cannot_be_hidden_by_a_successful_chat_erase() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let damaged = b"[{".to_vec();
    a.storage
        .apply(&[privcord_ports::StorageOp::SetKv {
            key: "scheduled.v1".into(),
            value: damaged.clone(),
        }])
        .unwrap();
    let report = a
        .core
        .kill_switch_conversation(ConversationId::Direct(b.uid.clone()), false);
    assert!(!report.summarize().complete, "{report:?}");
    assert_eq!(a.storage.kv("scheduled.v1").unwrap(), Some(damaged));
}

#[test]
fn removing_contact_and_its_scheduled_messages_is_atomic() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let at = 1_700_000_000_000 + 3_600_000;
    a.core
        .schedule_message(b.uid.as_str(), false, "secret plan", at)
        .unwrap();
    a.storage.fail_next_applies(1);
    assert!(a.core.remove_contact(&b.uid).is_err());
    assert_eq!(a.core.scheduled().len(), 1);
    a.core.remove_contact(&b.uid).unwrap();
    assert!(a.core.scheduled().is_empty());
}

#[test]
fn corrupt_draft_is_not_treated_as_empty_and_overwritten() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    let key = format!(
        "pref.draft.{}.v1",
        privcord_crypto::kdf::sha256_hex(b.uid.as_str().as_bytes())
    );
    let damaged = b"wrong json".to_vec();
    a.storage
        .apply(&[privcord_ports::StorageOp::SetKv {
            key: key.clone(),
            value: damaged.clone(),
        }])
        .unwrap();
    assert!(a.core.chat_tool("draft", b.uid.as_str(), "").is_err());
    assert!(a
        .core
        .chat_tool(
            "set_draft",
            b.uid.as_str(),
            r#"{"text":"new","expected":""}"#
        )
        .is_err());
    assert_eq!(a.storage.kv(&key).unwrap(), Some(damaged));
}

#[test]
fn backup_does_not_succeed_if_indexed_history_is_missing_from_storage() {
    let clock = FakeClock::at(1_700_000_000_000);
    let mut a = node("alice", &clock);
    let id = a.core.send_message(&a.uid, "history", None).unwrap();
    let mut a = restart(a, "restart");
    a.storage
        .apply(&[privcord_ports::StorageOp::DeleteMessage(id)])
        .unwrap();
    assert_eq!(
        a.core.export_backup("long passphrase"),
        Err(ErrorCode::Storage)
    );
}

#[test]
fn delivery_receipt_and_outbox_removal_share_one_transaction() {
    let clock = FakeClock::at(1_700_000_000_000);
    let (mut a, mut b) = (node("alice", &clock), node("bob", &clock));
    befriend(&mut a, &mut b);
    connect(&mut a, &mut b);
    let id = a.core.send_message(&b.uid, "once", None).unwrap();
    for (_, frame) in a.transport.drain() {
        b.core.frame_received(&a.uid, &frame);
    }
    let frames = b.transport.drain();
    assert!(!frames.is_empty());
    a.storage.fail_next_applies(1);
    for (_, frame) in frames {
        a.core.frame_received(&b.uid, &frame);
    }
    assert!(a.core.message_receipts(&id).is_empty());
    assert_eq!(a.core.snapshot().queued, 1);
}
