#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! Every kind of Nostr frame costs the server something, so a connection has a budget for all of them together, and
//! authentication attempts (a signature check each) are few.

use futures_util::{SinkExt, StreamExt};
use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use std::time::Duration;
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn boot(tweak: impl FnOnce(&mut Config)) -> (Running, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    c.admin.enabled = false;
    c.turn.enabled = false;
    c.nostr.enabled = true;
    tweak(&mut c);
    (start(c).await.unwrap(), dir)
}

async fn send(ws: &mut Ws, v: Value) {
    ws.send(Message::text(v.to_string())).await.unwrap();
}

/// Everything the server says within `ms`.
async fn replies(ws: &mut Ws, ms: u64) -> Vec<Value> {
    let mut out = Vec::new();
    while let Ok(Some(Ok(m))) = tokio::time::timeout(Duration::from_millis(ms), ws.next()).await {
        if let Message::Text(t) = m {
            out.push(serde_json::from_str(t.as_str()).unwrap());
        }
    }
    out
}

#[tokio::test]
async fn a_connection_that_sends_too_many_frames_is_told_once_and_then_ignored() {
    let (r, _d) = boot(|c| c.nostr.frames_per_minute_per_conn = 20).await;
    let (mut ws, _) = connect_async(format!("ws://{}", r.addr)).await.unwrap();
    replies(&mut ws, 200).await;
    for i in 0..60 {
        // Unknown messages are answered with a NOTICE each, which makes the count visible.
        send(&mut ws, json!(["WHAT", i])).await;
    }
    let said = replies(&mut ws, 600).await;
    let limited = said
        .iter()
        .filter(|m| m[0] == "NOTICE" && m[1].as_str().is_some_and(|s| s.contains("rate-limited")))
        .count();
    let answered = said
        .iter()
        .filter(|m| {
            m[0] == "NOTICE" && m[1].as_str().is_some_and(|s| s.contains("unknown message"))
        })
        .count();
    assert_eq!(limited, 1, "told once: {said:?}");
    assert!(answered <= 20, "only the budget was served: {answered}");
    r.stop().await;
}

#[tokio::test]
async fn authentication_attempts_on_one_connection_are_few() {
    let (r, _d) = boot(|c| {
        c.nostr.auth_dms = true;
        c.nostr.relay_url = "wss://relay.example".into();
    })
    .await;
    let (mut ws, _) = connect_async(format!("ws://{}", r.addr)).await.unwrap();
    replies(&mut ws, 200).await;
    for _ in 0..15 {
        send(&mut ws, json!(["AUTH", { "id": "00" }])).await;
    }
    let said = replies(&mut ws, 500).await;
    let refused_for_count = said
        .iter()
        .filter(|m| {
            m[0] == "OK"
                && m[3]
                    .as_str()
                    .is_some_and(|s| s.contains("too many authentication attempts"))
        })
        .count();
    assert_eq!(
        refused_for_count, 7,
        "attempts 9 to 15 are refused without checking anything: {said:?}"
    );
    r.stop().await;
}
