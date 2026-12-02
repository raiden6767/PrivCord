#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! What the offline-message queue promises, tested at the edges the engineering audit named: an acknowledged message
//! survives compaction and restart, ids that clients reuse do not lose messages, the limits hold under concurrency, and
//! a damaged or oversized queue file never starts the server over budget.

use futures_util::{SinkExt, StreamExt};
use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn config(dir: &std::path::Path) -> Config {
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.to_path_buf();
    c.relay.rate_limit = 1_000_000;
    c.relay.max_conns_per_ip = 1000;
    c.relay.max_per_mailbox_per_ip = 100_000;
    c.nostr.enabled = false;
    c.admin.enabled = false;
    c.turn.enabled = false;
    c
}

async fn spawn(c: Config) -> (Running, String) {
    let r = start(c).await.unwrap();
    let url = format!("ws://{}", r.addr);
    (r, url)
}

struct Client(Ws);

impl Client {
    async fn open(url: &str) -> Self {
        Self(connect_async(url).await.unwrap().0)
    }
    async fn send(&mut self, v: Value) {
        self.0.send(Message::text(v.to_string())).await.unwrap();
    }
    async fn next(&mut self, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(10), self.0.next())
                .await
                .expect("the relay answers")
                .expect("still open")
                .unwrap();
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if want(&v) {
                    return v;
                }
            }
        }
    }
    /// A stored message: Some(true) accepted, Some(false) refused.
    async fn put(&mut self, mailbox: &str, id: &str, blob: &str) -> bool {
        self.send(json!({ "op": "put", "mailbox": mailbox, "id": id, "blob": blob, "ttl": 3600, "kind": "msg" }))
            .await;
        self.next(|m| m["op"] == "ok" || m["op"] == "err").await["op"] == "ok"
    }
    /// Everything waiting in a mailbox: the blobs the replay carries.
    async fn waiting(&mut self, mailbox: &str) -> Vec<String> {
        self.send(json!({ "op": "sub", "mailbox": mailbox })).await;
        let mut out = Vec::new();
        loop {
            let m = self.next(|m| m["op"] == "event" || m["op"] == "ok").await;
            if m["op"] == "ok" {
                return out;
            }
            out.push(m["blob"].as_str().unwrap().to_owned());
        }
    }
}

#[tokio::test]
async fn two_messages_that_reuse_an_id_are_both_kept() {
    // The apps number their puts per process ("n1", "a1"): two senders to one mailbox, or one sender after a restart,
    // reuse ids all the time. Before, the second message was not stored (and still answered ok).
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let mut a = Client::open(&url).await;
    assert!(a.put("bob", "n1", "FROM-ANN").await);
    let mut c = Client::open(&url).await;
    assert!(c.put("bob", "n1", "FROM-CAT").await);
    let mut blobs = Client::open(&url).await.waiting("bob").await;
    blobs.sort();
    assert_eq!(blobs, ["FROM-ANN", "FROM-CAT"]);
    // And after a restart.
    drop((a, c));
    r.stop().await;
    let (r, url) = spawn(config(dir.path())).await;
    let mut blobs = Client::open(&url).await.waiting("bob").await;
    blobs.sort();
    assert_eq!(blobs, ["FROM-ANN", "FROM-CAT"]);
    r.stop().await;
}

#[tokio::test]
async fn the_same_message_sent_twice_is_kept_once_and_not_announced_again() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let mut listener = Client::open(&url).await;
    listener
        .send(json!({ "op": "sub", "mailbox": "bob" }))
        .await;
    listener.next(|m| m["op"] == "ok").await;
    let mut a = Client::open(&url).await;
    assert!(a.put("bob", "n1", "ONCE").await);
    listener.next(|m| m["op"] == "event").await;
    assert!(a.put("bob", "n1", "ONCE").await, "a retry is accepted");
    // Not delivered a second time to the live listener.
    assert!(tokio::time::timeout(
        Duration::from_millis(300),
        listener.next(|m| m["op"] == "event")
    )
    .await
    .is_err());
    assert_eq!(Client::open(&url).await.waiting("bob").await, ["ONCE"]);
    assert_eq!(r.relay().unwrap().queued(), 1);
    r.stop().await;
}

#[tokio::test]
async fn deleting_on_request_says_it_did_not_delete() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let mut a = Client::open(&url).await;
    assert!(a.put("bob", "n1", "KEEP").await);
    a.send(json!({ "op": "del", "mailbox": "bob", "id": "n1" }))
        .await;
    let reply = a.next(|m| m["op"] == "ok" || m["op"] == "err").await;
    // Still "ok" (older apps carry on), but it no longer pretends: nothing was deleted.
    assert_eq!(reply["op"], "ok");
    assert_eq!(reply["deleted"], false);
    assert_eq!(Client::open(&url).await.waiting("bob").await, ["KEEP"]);
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_acknowledged_message_survives_compaction_and_a_restart() {
    // Puts from many connections while the queue is rewritten again and again: the rewrite must never replace the log
    // with a snapshot older than a message that was already acknowledged.
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let relay = r.relay().unwrap().clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let compactor = {
        let (relay, stop) = (relay.clone(), stop.clone());
        tokio::task::spawn_blocking(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                relay.compact(privcord_server::net::now_ms());
                // A rewrite excludes puts while it runs (that is the point); without a pause between rewrites the puts
                // would never get a turn, which no real schedule (one rewrite every ten minutes) can do.
                std::thread::sleep(Duration::from_millis(5));
            }
        })
    };
    let mut workers = Vec::new();
    for w in 0..8 {
        let url = url.clone();
        workers.push(tokio::spawn(async move {
            let mut c = Client::open(&url).await;
            let mut acked = Vec::new();
            for i in 0..60 {
                let mailbox = format!("box{}", (w * 60 + i) % 40);
                let (id, blob) = (format!("w{w}-{i}"), format!("blob-{w}-{i}"));
                if c.put(&mailbox, &id, &blob).await {
                    acked.push((mailbox, blob));
                }
            }
            acked
        }));
    }
    let mut acked = Vec::new();
    for w in workers {
        acked.extend(w.await.unwrap());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    compactor.await.unwrap();
    assert_eq!(acked.len(), 8 * 60, "every put was accepted");
    r.stop().await;

    let (r, url) = spawn(config(dir.path())).await;
    let mut got = BTreeSet::new();
    let mut c = Client::open(&url).await;
    for b in 0..40 {
        for blob in c.waiting(&format!("box{b}")).await {
            got.insert(blob);
        }
    }
    let lost: Vec<_> = acked.iter().filter(|(_, b)| !got.contains(b)).collect();
    assert!(
        lost.is_empty(),
        "{} acknowledged messages were lost",
        lost.len()
    );
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_global_limit_is_never_exceeded_by_concurrent_puts() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.relay.max_queued = 40;
    let (r, url) = spawn(cfg).await;
    let mut workers = Vec::new();
    for w in 0..16 {
        let url = url.clone();
        workers.push(tokio::spawn(async move {
            let mut c = Client::open(&url).await;
            let mut ok = 0usize;
            for i in 0..30 {
                // Different mailboxes, so different shards: the case a per-shard check cannot see.
                if c.put(&format!("m{w}-{i}"), &format!("id{i}"), "X").await {
                    ok += 1;
                }
            }
            ok
        }));
    }
    let mut accepted = 0;
    for w in workers {
        accepted += w.await.unwrap();
    }
    assert_eq!(accepted, 40, "exactly the limit was accepted");
    assert_eq!(r.relay().unwrap().queued(), 40);
    r.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clearing_while_messages_arrive_leaves_memory_and_disk_agreeing() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let relay = r.relay().unwrap().clone();
    let putter = {
        let url = url.clone();
        tokio::spawn(async move {
            let mut c = Client::open(&url).await;
            for i in 0..150 {
                c.put(&format!("c{}", i % 10), &format!("i{i}"), &format!("B{i}"))
                    .await;
            }
        })
    };
    for _ in 0..10 {
        let relay = relay.clone();
        tokio::task::spawn_blocking(move || {
            relay.clear_stored(privcord_server::net::now_ms()).unwrap();
        })
        .await
        .unwrap();
    }
    putter.await.unwrap();
    let in_memory = relay.queued();
    r.stop().await;
    // After a restart the queue holds exactly what memory said it held.
    let (r, _url) = spawn(config(dir.path())).await;
    assert_eq!(r.relay().unwrap().queued(), in_memory);
    r.stop().await;
}

#[tokio::test]
async fn a_queue_file_over_the_limits_does_not_start_the_server_over_budget() {
    let dir = tempfile::tempdir().unwrap();
    let now = privcord_server::net::now_ms();
    let mut text = String::new();
    // 60 messages for one mailbox (the cap is 500, the global limit below is 25), one oversized blob, one with no blob.
    for i in 0..60 {
        text.push_str(&format!(
            "{}\n",
            json!({ "op": "put", "mailbox": format!("m{}", i % 6), "id": format!("i{i}"), "blob": "x", "ts": now, "exp": now + 3_600_000 })
        ));
    }
    text.push_str(&format!(
        "{}\n",
        json!({ "op": "put", "mailbox": "big", "id": "b", "blob": "y".repeat(200_000), "ts": now, "exp": now + 3_600_000 })
    ));
    text.push_str(
        "{\"op\":\"put\",\"mailbox\":\"odd\",\"id\":\"o\",\"ts\":1,\"exp\":99999999999999}\n",
    );
    std::fs::write(dir.path().join("queue.jsonl"), text).unwrap();
    let mut cfg = config(dir.path());
    cfg.relay.max_queued = 25;
    let (r, _url) = spawn(cfg).await;
    assert_eq!(r.relay().unwrap().queued(), 25, "never above the limit");
    r.stop().await;
    // What was left out is not gone: a copy of the file as it was is kept for the operator.
    let kept = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().contains("over-limit"));
    assert!(kept, "a copy of the original queue was kept");
}

#[tokio::test]
async fn a_second_server_on_the_same_folder_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (r, _url) = spawn(config(dir.path())).await;
    let second = start(config(dir.path())).await;
    let Err(err) = second else {
        panic!("the second server must not start");
    };
    assert!(err.contains("already in use"), "{err}");
    r.stop().await;
    // Once the first has stopped the folder is free again.
    let (r, _url) = spawn(config(dir.path())).await;
    r.stop().await;
}

#[tokio::test]
async fn durable_mode_acknowledges_only_after_the_disk_has_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.relay.durable = true;
    let (r, url) = spawn(cfg).await;
    let mut a = Client::open(&url).await;
    assert!(a.put("bob", "n1", "SAFE").await);
    let health = r.relay().unwrap().health();
    assert_eq!(health["storage"]["ok"], true);
    assert_eq!(health["storage"]["durable"], true);
    r.stop().await;
}

#[test]
fn a_closed_store_cannot_rewrite_the_queue_owned_by_its_replacement() {
    use privcord_server::store::Store;

    let dir = tempfile::tempdir().unwrap();
    let mut old = Store::open(dir.path()).unwrap();
    old.close();

    let mut replacement = Store::open(dir.path()).unwrap();
    assert!(replacement.append_put("bob", "new", "message", 1, 100));
    assert!(replacement.sync());
    assert!(!old.rewrite(&[]));

    let live = replacement.load(2);
    assert_eq!(
        live,
        vec![("bob".into(), "new".into(), "message".into(), 1, 100)]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_arriving_in_the_middle_of_a_compaction_is_not_lost() {
    // The exact moment the audit described: the snapshot is taken, then a put arrives, then the file is replaced. The put
    // must either wait for the rewrite or be part of it; it must never be acknowledged and then absent from the new file.
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let relay = r.relay().unwrap().clone();
    let mut a = Client::open(&url).await;
    assert!(a.put("bob", "n1", "BEFORE").await);

    let late = tokio::spawn(async move {
        let mut c = Client::open(&url).await;
        // Sent while the compaction is paused between its snapshot and its rewrite.
        c.put("bob", "n2", "DURING").await
    });
    let (pause_tx, pause_rx) = std::sync::mpsc::channel::<()>();
    let compaction = {
        let relay = relay.clone();
        tokio::task::spawn_blocking(move || {
            relay.compact_with_pause(privcord_server::net::now_ms(), &|| {
                let _ = pause_tx.send(());
                // Long enough for the put above to reach the relay and be accepted if nothing stops it.
                std::thread::sleep(Duration::from_millis(600));
            })
        })
    };
    pause_rx.recv().unwrap();
    assert!(compaction.await.unwrap());
    assert!(
        late.await.unwrap(),
        "the put is accepted (after the rewrite)"
    );
    // What is on disk right now, as a crash would leave it (a clean stop compacts again and would hide the loss).
    let crash = tempfile::tempdir().unwrap();
    std::fs::copy(
        dir.path().join("queue.jsonl"),
        crash.path().join("queue.jsonl"),
    )
    .unwrap();
    r.stop().await;

    let (r, url) = spawn(config(crash.path())).await;
    let mut got = Client::open(&url).await.waiting("bob").await;
    got.sort();
    assert_eq!(
        got,
        ["BEFORE", "DURING"],
        "an acknowledged message was lost by the rewrite"
    );
    r.stop().await;
}

#[tokio::test]
async fn connections_are_capped_for_the_whole_server_not_only_per_address() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.relay.max_connections = 3;
    let (r, url) = spawn(cfg).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        let mut c = Client::open(&url).await;
        c.send(json!({ "op": "sub", "mailbox": "m" })).await;
        c.next(|m| m["op"] == "ok").await;
        held.push(c);
    }
    // The fourth is turned away with "try again later", whatever its address.
    let mut fourth = Client::open(&url).await;
    fourth.send(json!({ "op": "sub", "mailbox": "m" })).await;
    let msg = tokio::time::timeout(Duration::from_secs(5), fourth.0.next())
        .await
        .unwrap();
    assert!(
        matches!(msg, Some(Ok(Message::Close(Some(ref f)))) if u16::from(f.code) == 1013),
        "{msg:?}"
    );
    // When one leaves there is room again.
    drop(held.pop());
    let mut again = None;
    for _ in 0..50 {
        let mut c = Client::open(&url).await;
        c.send(json!({ "op": "sub", "mailbox": "m" })).await;
        match tokio::time::timeout(Duration::from_secs(2), c.0.next()).await {
            Ok(Some(Ok(Message::Text(_)))) => {
                again = Some(c);
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    assert!(
        again.is_some(),
        "a freed place is given to the next visitor"
    );
    r.stop().await;
}
