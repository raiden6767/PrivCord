//! Two hosted engines, driven only through the JSON interface the desktop page uses, pair up, connect over an in-memory
//! "link" and exchange a message. This is the desktop's M7 seam tested without Tauri, a webview or a radio.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_desktop_host::DesktopHost;
use privcord_ffi::{
    DatabaseKeyRead, NotifierCallbacks, SecureStoreCallbacks, SignalKind, TransportCallbacks,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Keys(Mutex<Option<Vec<u8>>>, Mutex<Option<Vec<u8>>>);
impl SecureStoreCallbacks for Keys {
    fn load_identity(&self) -> Option<Vec<u8>> {
        self.0.lock().unwrap().clone()
    }
    fn save_identity(&self, secrets: Vec<u8>) -> bool {
        *self.0.lock().unwrap() = Some(secrets);
        true
    }
    fn delete_identity(&self) {
        *self.0.lock().unwrap() = None;
    }
    // Keeps the database key the engine generates, in this store's own slot (like the OS key store would).
    fn load_database_key(&self) -> DatabaseKeyRead {
        match self.1.lock().unwrap().clone() {
            Some(key) => DatabaseKeyRead::Found { key },
            None => DatabaseKeyRead::Missing,
        }
    }
    fn save_database_key(&self, key: Vec<u8>) -> bool {
        *self.1.lock().unwrap() = Some(key);
        true
    }
}

/// What the page would carry to the other side: frames the engine wants sent, as (peer, frame).
#[derive(Default)]
struct Wire(Mutex<Vec<(String, String)>>);
impl TransportCallbacks for Wire {
    fn send(&self, peer: String, frame: String) -> bool {
        self.0.lock().unwrap().push((peer, frame));
        true
    }
    fn send_raw(&self, _link: String, _frame: String) -> bool {
        false
    }
    fn close(&self, _peer: String) {}
    fn signal_available(&self) -> bool {
        false
    }
    fn signal_subscribe(&self, _mailbox: String) -> bool {
        false
    }
    fn signal_unsubscribe(&self, _mailbox: String) {}
    fn signal_put(&self, _m: String, _b: String, _k: SignalKind, _t: u32) -> bool {
        false
    }
}

struct Quiet;
impl NotifierCallbacks for Quiet {
    fn message_received(&self, _c: String, _s: String, _p: String, _silent: bool) {}
}

struct Side {
    host: DesktopHost,
    wire: Arc<Wire>,
    _dir: tempfile::TempDir,
}

fn side() -> Side {
    let dir = tempfile::tempdir().unwrap();
    let wire = Arc::new(Wire::default());
    let host = DesktopHost::start(
        dir.path().join("engine.db").to_str().unwrap(),
        "duo",
        Arc::new(Keys::default()),
        wire.clone(),
        Arc::new(Quiet),
    )
    .unwrap();
    Side {
        host,
        wire,
        _dir: dir,
    }
}

/// Carry every queued frame to the other side until both are quiet (the page's job).
fn pump(a: &Side, a_uid: &str, b: &Side, b_uid: &str) {
    // The engines answer on their own threads, so a quiet wire may only mean a reply is still on its way (a file takes
    // several round trips): it is over after a stretch of quiet, not at the first empty look.
    let mut quiet = 0;
    for _ in 0..400 {
        let from_a: Vec<_> = std::mem::take(&mut *a.wire.0.lock().unwrap());
        let from_b: Vec<_> = std::mem::take(&mut *b.wire.0.lock().unwrap());
        if from_a.is_empty() && from_b.is_empty() {
            quiet += 1;
            if quiet >= 8 {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            continue;
        }
        quiet = 0;
        for (_, frame) in from_a {
            b.host
                .invoke("frame_received", &json!({ "peer": a_uid, "frame": frame }))
                .unwrap();
        }
        for (_, frame) in from_b {
            a.host
                .invoke("frame_received", &json!({ "peer": b_uid, "frame": frame }))
                .unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Carry frames until `ready` gives an answer (up to a minute): how long a transfer takes depends on the machine, so a
/// test waits for what it needs instead of for a fixed stretch of quiet.
fn pump_until<T>(
    a: &Side,
    a_uid: &str,
    b: &Side,
    b_uid: &str,
    mut ready: impl FnMut() -> Option<T>,
) -> T {
    for _ in 0..60 {
        pump(a, a_uid, b, b_uid);
        if let Some(v) = ready() {
            return v;
        }
    }
    panic!("nothing arrived within a minute");
}

fn snapshot_text(s: &Side) -> String {
    s.host.invoke("snapshot", &json!({})).unwrap().to_string()
}

/// Two engines, paired as verified friends, with their link up (the handshake already carried across).
fn paired() -> (Side, Side, String, String) {
    let (a, b) = (side(), side());
    assert!(a
        .host
        .invoke("create_identity", &json!({}))
        .unwrap()
        .as_str()
        .is_some_and(|words| words.split(' ').count() == 12));
    b.host.invoke("create_identity", &json!({})).unwrap();

    let card_a = a
        .host
        .invoke("own_card", &json!({ "name": "Ann" }))
        .unwrap();
    let card_b = b
        .host
        .invoke("own_card", &json!({ "name": "Bob" }))
        .unwrap();
    let b_uid = a
        .host
        .invoke("add_contact", &json!({ "card": card_b, "verified": true }))
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let a_uid = b
        .host
        .invoke("add_contact", &json!({ "card": card_a, "verified": true }))
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(a_uid, b_uid);

    // The page reports each WebRTC link opening; the engine then runs its handshake through the wire.
    for (side, peer) in [(&a, &b_uid), (&b, &a_uid)] {
        side.host
            .invoke(
                "link_up",
                &json!({ "peer": peer, "path": "direct_lan", "kind": "encrypted" }),
            )
            .unwrap();
    }
    // Wait for both sides to say so rather than for a short quiet: a loaded machine answers late.
    pump_until(&a, &a_uid, &b, &b_uid, || {
        (snapshot_text(&a).contains("Connected") && snapshot_text(&b).contains("Connected"))
            .then_some(())
    });

    (a, b, a_uid, b_uid)
}

#[test]
fn two_hosted_engines_pair_connect_and_exchange_a_message_through_json() {
    let (a, b, a_uid, b_uid) = paired();
    let id = a
        .host
        .invoke(
            "send_message",
            &json!({ "peer": b_uid, "text": "hello from the hosted engine" }),
        )
        .unwrap();
    assert!(id.is_string());
    pump(&a, &a_uid, &b, &b_uid);
    assert!(snapshot_text(&b).contains("hello from the hosted engine"));

    // The windowed snapshot and the page of older messages, as the page asks for them.
    let recent = b
        .host
        .invoke("snapshot_recent", &json!({ "per_chat": 0 }))
        .unwrap();
    assert_eq!(recent["older"][0]["count"], 1);
    assert_eq!(
        recent["conversations"][0]["messages"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    let page = b
        .host
        .invoke(
            "messages_before",
            &json!({ "conversation": a_uid, "before": null, "limit": 10 }),
        )
        .unwrap();
    assert_eq!(page["messages"][0]["text"], "hello from the hosted engine");
    assert_eq!(page["more"], false);

    // `WRITE_FIXTURE=1 cargo test -p privcord-desktop-host` refreshes the real snapshot the page's TypeScript tests read.
    if std::env::var_os("WRITE_FIXTURE").is_some() {
        let snapshot = b.host.invoke("snapshot", &json!({})).unwrap();
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../apps/desktop/src/lib/hosted/fixtures/snapshot.json"
        );
        std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, serde_json::to_string_pretty(&snapshot).unwrap()).unwrap();
    }

    // Bob's side told the page about it.
    let mut saw_message = false;
    while let Some(event) = b.host.next_event(200) {
        saw_message |= event.to_string().contains("MessageAdded");
    }
    assert!(saw_message, "an engine event should have reached the page");

    a.host.shutdown();
    b.host.shutdown();
}

#[test]
fn desktop_refresh_sends_only_changes_and_recovers_from_a_stale_baseline() {
    let (a, b, a_uid, b_uid) = paired();
    let refresh = |host: &DesktopHost, base: &Value, extra| {
        host.invoke(
            "chat_refresh",
            &json!({
                "per_chat": 1, "base": base, "expanded": { a_uid.clone(): extra }
            }),
        )
        .unwrap()
    };
    let first = a
        .host
        .invoke("send_message", &json!({ "peer": b_uid, "text": "first" }))
        .unwrap();
    pump(&a, &a_uid, &b, &b_uid);
    let full = refresh(&b.host, &Value::Null, 0);
    assert_eq!(full["snapshot"]["conversations"][0]["unread"], 1);
    assert_eq!(
        full["snapshot"]["conversations"][0]["messages"][0]["id"],
        first
    );
    assert!(full["snapshot"]["prefs"]["pins"].is_array());
    let quiet = refresh(&b.host, &full["revision"], 0);
    // The clock can advance the local device's last-seen time even between these two calls.
    assert!(quiet["fields"].get("prefs").is_none());
    assert!(quiet["fields"].get("contacts").is_none());
    assert_eq!(quiet["chats"], json!([]));

    let second = a
        .host
        .invoke("send_message", &json!({ "peer": b_uid, "text": "second" }))
        .unwrap();
    pump(&a, &a_uid, &b, &b_uid);
    let update = refresh(&b.host, &quiet["revision"], 0);
    assert_eq!(update["base"], quiet["revision"]);
    assert_eq!(update["chats"][0]["messages"][0]["message"]["id"], second);
    assert_eq!(update["chats"][0]["removed"], json!([first]));
    assert_eq!(update["chats"][0]["unread"], 2);
    assert_eq!(update["fields"]["older"][0]["count"], 1);

    let expanded = refresh(&b.host, &update["revision"], 1);
    assert_eq!(expanded["chats"][0]["messages"][0]["index"], 0);
    assert_eq!(expanded["chats"][0]["messages"][0]["message"]["id"], first);
    assert_eq!(expanded["fields"]["older"], json!([]));
    assert!(expanded["chats"][0].get("unread").is_none());

    b.host
        .invoke("toggle_pin", &json!({ "conversation": a_uid }))
        .unwrap();
    b.host
        .invoke("mark_conversation_read", &json!({ "conversation": a_uid }))
        .unwrap();
    let read = refresh(&b.host, &expanded["revision"], 1);
    assert_eq!(read["fields"]["prefs"]["pins"], json!([a_uid]));
    assert_eq!(read["chats"][0]["unread"], 0);

    pump(&a, &a_uid, &b, &b_uid);
    let delivered = refresh(&a.host, &Value::Null, 1);
    assert_eq!(
        delivered["snapshot"]["conversations"][0]["messages"][0]["delivery"],
        "Read"
    );
    let recovered = refresh(&b.host, &full["revision"], 1);
    assert!(recovered.get("base").is_none());
    assert_eq!(
        recovered["snapshot"]["conversations"][0]["messages"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(recovered["snapshot"]["conversations"][0]["unread"], 0);
    a.host.shutdown();
    b.host.shutdown();
}

#[test]
fn quick_send_returns_only_direct_chats_and_current_groups() {
    let (a, b, _a_uid, b_uid) = paired();
    let group = a
        .host
        .invoke(
            "create_group",
            &json!({
                "name": "Weekend", "members": [b_uid]
            }),
        )
        .unwrap();
    let recipients = a.host.invoke("send_recipients", &json!({})).unwrap();
    let rows = recipients.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|r| r["id"] == b_uid && r["group"] == false));
    assert!(rows
        .iter()
        .any(|r| r == &json!({ "id": group, "name": "Weekend", "group": true })));
    a.host.shutdown();
    b.host.shutdown();
}

#[test]
fn unknown_commands_and_bad_arguments_are_errors_not_silence() {
    let a = side();
    assert!(a.host.invoke("no_such_command", &json!({})).is_err());
    assert!(a
        .host
        .invoke("send_message", &json!({ "peer": 7 }))
        .is_err());
    assert!(a
        .host
        .invoke(
            "link_up",
            &json!({ "peer": "x", "path": "wormhole", "kind": "encrypted" })
        )
        .is_err());
    let _: Value = a.host.invoke("snapshot", &json!({})).unwrap();
    a.host.shutdown();
}

#[test]
fn files_search_and_group_commands_work_through_json() {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    let (a, b, a_uid, b_uid) = paired();

    // A file goes across as base64 and comes back byte for byte.
    let bytes: Vec<u8> = (0..30_000u32).map(|i| (i % 251) as u8).collect();
    let id = a
        .host
        .invoke(
            "send_file",
            &json!({ "peer": b_uid, "name": "data.bin", "mime": "application/octet-stream", "data": B64.encode(&bytes) }),
        )
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    // B sees the file message and can read it. A slow machine needs longer than any fixed quiet stretch, so carry frames
    // until the message is really there (up to a minute) instead of guessing how long a file takes.
    let mut snapshot = Value::Null;
    for _ in 0..60 {
        pump(&a, &a_uid, &b, &b_uid);
        snapshot = b.host.invoke("snapshot", &json!({})).unwrap();
        if snapshot["conversations"][0]["messages"][0]["id"].is_string() {
            break;
        }
    }
    let file_id = snapshot["conversations"][0]["messages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(file_id, id);
    let loaded = b
        .host
        .invoke("load_file", &json!({ "message_id": file_id }))
        .unwrap();
    assert_eq!(B64.decode(loaded["data"].as_str().unwrap()).unwrap(), bytes);

    // The same file as raw bytes (no base64 text in between), in both directions.
    let raw_id = a
        .host
        .send_file_bytes(
            &json!({ "peer": b_uid, "name": "raw.bin", "mime": "application/octet-stream" }),
            bytes.clone(),
        )
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let got = pump_until(&a, &a_uid, &b, &b_uid, || {
        b.host.load_file_bytes(&raw_id).unwrap()
    });
    assert_eq!(got, bytes);
    assert!(b.host.load_file_bytes("no-such-message").unwrap().is_none());

    // Search finds a text message.
    a.host
        .invoke(
            "send_message",
            &json!({ "peer": b_uid, "text": "pineapple pizza" }),
        )
        .unwrap();
    let hits = pump_until(&a, &a_uid, &b, &b_uid, || {
        let hits = b
            .host
            .invoke("search", &json!({ "query": "pineapple" }))
            .unwrap();
        let found = hits.as_array().is_some_and(|h| !h.is_empty());
        found.then_some(hits)
    });
    assert_eq!(hits.as_array().unwrap().len(), 1);

    // A group can be made with the friend; the page asks only through commands.
    let group = a
        .host
        .invoke(
            "create_group",
            &json!({ "name": "Trip", "members": [b_uid] }),
        )
        .unwrap();
    assert!(group.is_string());
    assert!(a.host.invoke("snapshot", &json!({})).unwrap()["groups"][0]["name"] == "Trip");
}
