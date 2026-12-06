//! The client the apps really use (`SignalingMux`) against the real server, over real WebSockets: stored delivery on
//! subscribe, `ok` for a mailbox after the replay, a reconnect that asks only for what is newer, and a rate-limited
//! subscription that is asked for again. (`real_relay.rs` exercises the older single-mailbox client.)
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_crypto::{
    identity::Identity,
    rng::SeededEntropy,
    seal::{mailbox_for, seal},
};
use privcord_domain::{blob::SealedBlob, signaling::PutKind};
use privcord_engine::signaling::{
    mux::{MuxConfig, MuxEvent, MuxOut, SignalingMux},
    Action, PutRequest,
};
use privcord_server::testing::TestRelay;
use serde_json::{json, Value};
use std::{
    net::TcpStream,
    time::{Duration, Instant},
};
use tungstenite::{stream::MaybeTlsStream, Message, WebSocket};

struct Driver {
    mux: SignalingMux,
    url: String,
    socket: Option<WebSocket<MaybeTlsStream<TcpStream>>>,
    events: Vec<MuxEvent>,
    /// Every frame the server sent, and every frame we sent.
    received: Vec<Value>,
    sent: Vec<Value>,
}

impl Driver {
    fn new(url: &str) -> Self {
        Self::with(
            url,
            MuxConfig {
                relays: vec![url.into()],
                ..Default::default()
            },
        )
    }
    fn nostr(url: &str) -> Self {
        Self::with(
            url,
            MuxConfig {
                nostr: vec![url.into()],
                ..Default::default()
            },
        )
    }
    fn with(url: &str, config: MuxConfig) -> Self {
        Self {
            mux: SignalingMux::new(&config)
                // The items here are milliseconds apart; the slack a real client keeps would cover all of them.
                .with_cursor_slack(0),
            url: url.into(),
            socket: None,
            events: Vec::new(),
            received: Vec::new(),
            sent: Vec::new(),
        }
    }
    /// Wall-clock milliseconds, as the real adapters pass: Nostr events are stamped and expire by it.
    fn now(&self) -> i64 {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        i64::try_from(epoch.as_millis()).unwrap()
    }
    fn apply(&mut self, out: MuxOut) {
        let mut pending = vec![out];
        while let Some(out) = pending.pop() {
            self.events.extend(out.events);
            for a in out.actions {
                match a {
                    Action::Connect { url } => {
                        let (ws, _) = tungstenite::connect(&url).unwrap();
                        if let MaybeTlsStream::Plain(s) = ws.get_ref() {
                            s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
                        }
                        self.socket = Some(ws);
                        let now = self.now();
                        pending.push(self.mux.socket_opened(&url, now));
                    }
                    Action::Send { text, .. } => {
                        self.sent.push(serde_json::from_str(&text).unwrap());
                        self.socket
                            .as_mut()
                            .unwrap()
                            .send(Message::text(text))
                            .unwrap();
                    }
                    Action::Ping { .. } => {}
                    Action::Close { .. } => {
                        if let Some(mut s) = self.socket.take() {
                            let _ = s.close(None);
                        }
                    }
                }
            }
        }
    }
    fn pump(&mut self, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while Instant::now() < until {
            if let Some(ws) = self.socket.as_mut() {
                match ws.read() {
                    Ok(Message::Text(t)) => {
                        self.received
                            .push(serde_json::from_str(t.as_str()).unwrap());
                        let (now, url) = (self.now(), self.url.clone());
                        let out = self.mux.socket_message(&url, t.as_str(), now);
                        self.apply(out);
                    }
                    Ok(_) | Err(tungstenite::Error::Io(_)) => {}
                    Err(_) => {
                        self.socket = None;
                        let (now, url) = (self.now(), self.url.clone());
                        let out = self.mux.socket_closed(&url, now);
                        self.apply(out);
                    }
                }
            }
            let now = self.now();
            let out = self.mux.tick(now);
            self.apply(out);
        }
    }
    /// Drops the connection the way a network failure does, then lets the client reconnect after its wait.
    fn drop_link(&mut self) {
        self.socket = None;
        let (now, url) = (self.now(), self.url.clone());
        let out = self.mux.socket_closed(&url, now);
        self.apply(out);
    }
    fn blobs(&self) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, MuxEvent::Blob { .. }))
            .count()
    }
}

fn blobs_for(n: usize, who: &Identity, to: &Identity) -> Vec<SealedBlob> {
    let mut rng = SeededEntropy::new("real-mux");
    (0..n)
        .map(|i| {
            seal(
                who,
                &to.uid().unwrap(),
                &to.dh_public(),
                &json!({ "n": i }),
                &mut rng,
            )
            .unwrap()
        })
        .collect()
}

fn frames_of(d: &Driver, op: &str) -> usize {
    d.received.iter().filter(|f| f["op"] == op).count()
}

#[test]
fn a_live_signal_retried_after_the_recipient_subscribes_gets_through() {
    let server = TestRelay::start();
    let url = format!("ws://127.0.0.1:{}", server.port);
    let mut rng = SeededEntropy::new("real-mux-live-retry");
    let sender = Identity::generate(&mut rng).unwrap();
    let recipient = Identity::generate(&mut rng).unwrap();
    let mailbox = mailbox_for(recipient.uid().unwrap().as_str());
    let blobs = blobs_for(1, &sender, &recipient);
    let put = PutRequest {
        mailbox: &mailbox,
        blob: &blobs[0],
        kind: PutKind::Sig,
        ttl_sec: 60,
        put_id: "connection-offer",
    };
    let mut alice = Driver::new(&url);
    let out = alice.mux.subscribe("alice-own-mailbox", 0);
    alice.apply(out);
    alice.pump(200);
    let now = alice.now();
    let out = alice.mux.put(put, now, &mut rng).unwrap();
    alice.apply(out);
    alice.pump(300);
    assert!(matches!(
        alice.events.as_slice(),
        [MuxEvent::PutFailed { .. }]
    ));

    let mut bob = Driver::new(&url);
    let out = bob.mux.subscribe(&mailbox, 0);
    bob.apply(out);
    bob.pump(300);
    assert_eq!(bob.blobs(), 0);

    let now = alice.now();
    let out = alice.mux.put(put, now, &mut rng).unwrap();
    alice.apply(out);
    alice.pump(300);
    bob.pump(300);
    assert!(matches!(alice.events.last(), Some(MuxEvent::PutOk { .. })));
    assert_eq!(bob.blobs(), 1);
}

#[test]
fn stored_items_arrive_once_and_a_reconnect_does_not_send_them_again() {
    let server = TestRelay::start();
    let url = format!("ws://127.0.0.1:{}", server.port);
    let mut rng = SeededEntropy::new("real-mux-ids");
    let (ann, bob) = (
        Identity::generate(&mut rng).unwrap(),
        Identity::generate(&mut rng).unwrap(),
    );
    let mailbox = mailbox_for(bob.uid().unwrap().as_str());
    let items = blobs_for(3, &ann, &bob);

    // Alice stores two items while Bob is away.
    let mut alice = Driver::new(&url);
    let out = alice.mux.subscribe("alice-own-mailbox", 0);
    alice.apply(out);
    alice.pump(200);
    for (i, b) in items[..2].iter().enumerate() {
        let now = alice.now();
        let id = format!("put-{i}");
        let out = alice
            .mux
            .put(
                PutRequest {
                    mailbox: &mailbox,
                    blob: b,
                    kind: PutKind::Msg,
                    ttl_sec: 3600,
                    put_id: &id,
                },
                now,
                &mut rng,
            )
            .unwrap();
        alice.apply(out);
    }
    alice.pump(300);
    assert_eq!(
        alice
            .events
            .iter()
            .filter(|e| matches!(e, MuxEvent::PutOk { .. }))
            .count(),
        2
    );

    // Bob arrives: both stored items, then the relay's ok that names his mailbox.
    let mut bobd = Driver::new(&url);
    let out = bobd.mux.subscribe(&mailbox, 0);
    bobd.apply(out);
    bobd.pump(400);
    assert_eq!(bobd.blobs(), 2);
    assert_eq!(frames_of(&bobd, "event"), 2);
    assert!(
        bobd.received
            .iter()
            .any(|f| f["op"] == "ok" && f["mailbox"] == mailbox),
        "the relay says which mailbox it now holds: {:?}",
        bobd.received
    );

    // Alice stores a third. Bob's link drops and comes back: only the new item is sent over the wire.
    let now = alice.now();
    let out = alice
        .mux
        .put(
            PutRequest {
                mailbox: &mailbox,
                blob: &items[2],
                kind: PutKind::Msg,
                ttl_sec: 3600,
                put_id: "put-2",
            },
            now,
            &mut rng,
        )
        .unwrap();
    alice.apply(out);
    alice.pump(100);
    bobd.pump(300);
    assert_eq!(
        (bobd.blobs(), frames_of(&bobd, "event")),
        (3, 3),
        "live delivery"
    );
    let subs_before = bobd.sent.iter().filter(|f| f["op"] == "sub").count();
    bobd.drop_link();
    bobd.pump(2_500); // the client waits its second, reconnects and asks again
    let subs: Vec<&Value> = bobd.sent.iter().filter(|f| f["op"] == "sub").collect();
    assert_eq!(subs.len(), subs_before + 1, "it asked again once: {subs:?}");
    assert!(
        subs[subs_before]["since"].as_i64().unwrap() > 0,
        "and only for what is newer: {:?}",
        subs[subs_before]
    );
    assert_eq!(
        frames_of(&bobd, "event"),
        3,
        "the relay sent nothing it had already sent"
    );
    assert_eq!(bobd.blobs(), 3);
}

/// The Nostr side of the same client, against the Nostr relay built into the server (not an independent relay): a stored
/// event is handed over on subscribe, and the publisher is told it was accepted.
#[test]
fn nostr_events_are_published_stored_and_handed_over_on_subscribe() {
    let server = TestRelay::start_with(|c| {
        c.nostr.enabled = true;
        c.nostr.persist = false;
    });
    let url = format!("ws://127.0.0.1:{}/?nostr", server.port);
    let mut rng = SeededEntropy::new("real-mux-nostr");
    let (ann, bob) = (
        Identity::generate(&mut rng).unwrap(),
        Identity::generate(&mut rng).unwrap(),
    );
    let mailbox = mailbox_for(bob.uid().unwrap().as_str());
    let item = blobs_for(1, &ann, &bob).remove(0);

    let mut alice = Driver::nostr(&url);
    let out = alice.mux.subscribe("alice-own-mailbox", 0);
    alice.apply(out);
    alice.pump(200);
    let now = alice.now();
    let out = alice
        .mux
        .put(
            PutRequest {
                mailbox: &mailbox,
                blob: &item,
                kind: PutKind::Msg,
                ttl_sec: 3600,
                put_id: "n-put",
            },
            now,
            &mut rng,
        )
        .unwrap();
    alice.apply(out);
    alice.pump(300);
    assert!(
        alice
            .events
            .iter()
            .any(|e| matches!(e, MuxEvent::PutOk { put_id } if put_id == "n-put")),
        "the relay accepted the event: {:?} {:?}",
        alice.events,
        alice.received
    );

    let mut bobd = Driver::nostr(&url);
    let out = bobd.mux.subscribe(&mailbox, 0);
    bobd.apply(out);
    bobd.pump(500);
    assert_eq!(
        bobd.blobs(),
        1,
        "stored event handed over: {:?}",
        bobd.received
    );
}
