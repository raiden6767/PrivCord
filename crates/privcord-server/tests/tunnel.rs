//! Reachability without a router change, through real sockets: a home server dials an edge, and a visitor who connects to the
//! edge's public port reaches the home server's relay. Also: an edge refuses a home server it does not trust, and a home server
//! refuses an edge whose key is not the one it was told.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use futures_util::{SinkExt, StreamExt};
use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n");
    if let Some(t) = token {
        req.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    if !body.is_empty() {
        req.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    req.push_str("\r\n");
    req.push_str(&body);
    s.write_all(req.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).await.unwrap();
    let out = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (
        status,
        serde_json::from_str(body).unwrap_or(Value::String(body.to_owned())),
    )
}

/// An edge with its admin panel; returns it, its admin token, its public port.
async fn edge() -> (Running, tempfile::TempDir, String, u16) {
    let dir = tempfile::tempdir().unwrap();
    let port = free_port();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    c.admin.enabled = true;
    c.admin.listen = "127.0.0.1:0".into();
    c.relay.enabled = false;
    c.nostr.enabled = true;
    c.edge.enabled = true;
    c.edge.public_bind = "127.0.0.1".into();
    c.edge.port_min = port;
    c.edge.port_max = port;
    let r = start(c).await.unwrap();
    let code = r.admin_setup_code().unwrap().to_owned();
    let (s, b) = http(
        r.admin_addr().unwrap(),
        "POST",
        "/admin/api/setup",
        None,
        Some(json!({ "code": code })),
    )
    .await;
    assert_eq!(s, 200);
    (r, dir, b["token"].as_str().unwrap().to_owned(), port)
}

async fn key_of(r: &Running) -> (String, String) {
    let (_, v) = http(r.addr, "GET", "/identity", None, None).await;
    (
        v["key"].as_str().unwrap().to_owned(),
        v["fingerprint"].as_str().unwrap().to_owned(),
    )
}

/// A home server that tunnels to `edge_addr`, expecting the edge to have key `edge_key`.
async fn home(edge_addr: SocketAddr, edge_key: &str) -> (Running, tempfile::TempDir) {
    home_forward(edge_addr, edge_key, None).await
}

async fn home_forward(
    edge_addr: SocketAddr,
    edge_key: &str,
    forward: Option<SocketAddr>,
) -> (Running, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let listen = format!("127.0.0.1:{}", free_port());
    let mut c = Config::default();
    c.server.listen = listen;
    c.server.data_dir = dir.path().into();
    c.relay.rate_limit = 100_000;
    c.tunnel.edge = format!("ws://{edge_addr}/tunnel");
    c.tunnel.edge_key = edge_key.to_owned();
    c.tunnel.forward = forward.map(|addr| addr.to_string()).unwrap_or_default();
    (start(c).await.unwrap(), dir)
}

async fn wait_state(h: &Running, state: &str) -> privcord_server::tunnel::HomeStatus {
    for _ in 0..200 {
        let s = h.tunnel_status();
        if s.state == state {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the tunnel never reached {state}: {:?}", h.tunnel_status());
}

async fn recv_json(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    want: &str,
) -> Value {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("an answer")
            .unwrap()
            .unwrap();
        if let Message::Text(t) = m {
            let v: Value = serde_json::from_str(&t).unwrap();
            if v["op"] == want {
                return v;
            }
        }
    }
}

#[tokio::test]
async fn a_visitor_reaches_a_home_server_through_the_edge() {
    let (e, _de, token, public_port) = edge().await;
    let (ekey, _) = key_of(&e).await;
    let (h, _dh) = home(e.addr, &ekey).await;
    let (hkey, hfp) = key_of(&h).await;
    // Until the edge's operator trusts it, the home server is turned away, and says why.
    let refused = wait_state(&h, "refused").await;
    assert!(refused.detail.contains("does not trust"), "{refused:?}");
    let (s, _) = http(
        e.admin_addr().unwrap(),
        "POST",
        "/admin/api/trust/servers",
        Some(&token),
        Some(json!({ "key": hkey, "name": "Home", "fingerprint": hfp })),
    )
    .await;
    assert_eq!(s, 200);
    let up = wait_state(&h, "up").await;
    assert_eq!(up.port, Some(public_port));

    // A visitor uses the edge's public port as if it were the relay (two of them, to see messages pass).
    let url = format!("ws://127.0.0.1:{public_port}");
    let (mut listener, _) = connect_async(&url).await.unwrap();
    let (mut sender, _) = connect_async(&url).await.unwrap();
    listener
        .send(Message::Text(
            json!({ "op": "sub", "mailbox": "mb" }).to_string().into(),
        ))
        .await
        .unwrap();
    recv_json(&mut listener, "ok").await;
    sender.send(Message::Text(json!({ "op": "put", "mailbox": "mb", "id": "s1", "blob": "THROUGH THE TUNNEL", "ttl": 60, "kind": "sig" }).to_string().into())).await.unwrap();
    recv_json(&mut sender, "ok").await;
    let ev = recv_json(&mut listener, "event").await;
    assert_eq!(ev["blob"], "THROUGH THE TUNNEL");

    // A large message crosses in pieces and arrives whole.
    let big = "x".repeat(60_000);
    sender.send(Message::Text(json!({ "op": "put", "mailbox": "mb", "id": "s2", "blob": big, "ttl": 60, "kind": "sig" }).to_string().into())).await.unwrap();
    let ev = recv_json(&mut listener, "event").await;
    assert_eq!(ev["blob"].as_str().unwrap().len(), 60_000);

    // The edge's panel shows the home server, online.
    let (_, homes) = http(
        e.admin_addr().unwrap(),
        "GET",
        "/admin/api/edge",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(homes["homes"][0]["online"], true, "{homes}");
    assert_eq!(homes["homes"][0]["port"], public_port);

    // Stopping the home server closes its public port's service: new visitors are not served.
    h.stop().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, homes) = http(
        e.admin_addr().unwrap(),
        "GET",
        "/admin/api/edge",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(homes["homes"][0]["online"], false, "{homes}");
    e.stop().await;
}

#[tokio::test]
async fn a_tunnel_passes_a_reply_after_the_visitor_finishes_writing() {
    let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service_addr = service.local_addr().unwrap();
    let response = tokio::spawn(async move {
        let (mut stream, _) = service.accept().await.unwrap();
        let mut request = Vec::new();
        stream.read_to_end(&mut request).await.unwrap();
        assert_eq!(request, b"request");
        stream.write_all(b"reply").await.unwrap();
        stream.shutdown().await.unwrap();
    });
    let (e, _de, token, port) = edge().await;
    let (key, _) = key_of(&e).await;
    let (h, _dh) = home_forward(e.addr, &key, Some(service_addr)).await;
    let (key, fingerprint) = key_of(&h).await;
    let (status, _) = http(
        e.admin_addr().unwrap(),
        "POST",
        "/admin/api/trust/servers",
        Some(&token),
        Some(json!({ "key": key, "fingerprint": fingerprint, "name": "Home" })),
    )
    .await;
    assert_eq!(status, 200);
    wait_state(&h, "up").await;

    let mut visitor = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    visitor.write_all(b"request").await.unwrap();
    visitor.shutdown().await.unwrap();
    let mut reply = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), visitor.read_to_end(&mut reply))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply, b"reply");
    response.await.unwrap();
    h.stop().await;
    e.stop().await;
}

#[tokio::test]
async fn a_home_server_refuses_an_edge_that_is_not_the_one_it_was_told() {
    let (real, _dr, _, _) = edge().await;
    let (imposter, _di, _, _) = edge().await;
    let (rkey, _) = key_of(&real).await;
    // The settings name the real edge's key, but the address leads to the imposter.
    let (h, _dh) = home(imposter.addr, &rkey).await;
    let refused = wait_state(&h, "refused").await;
    assert!(
        refused.detail.contains("not the edge you set"),
        "{refused:?}"
    );
    for r in [h, real, imposter] {
        r.stop().await;
    }
}

#[tokio::test]
async fn a_plain_server_is_not_an_edge() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    let r = start(c).await.unwrap();
    let (s, _) = http(r.addr, "GET", "/tunnel", None, None).await;
    assert_eq!(s, 404);
    r.stop().await;
}

#[tokio::test]
async fn dialing_an_edge_that_stalls_the_secure_handshake_gives_up() {
    // Takes the connection and then says nothing: the home server must give up and try again, not wait for ever.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = silent.local_addr().unwrap().port();
    let _held = tokio::spawn(async move {
        let mut kept = Vec::new();
        while let Ok((s, _)) = silent.accept().await {
            kept.push(s);
        }
    });
    let r = tokio::time::timeout(
        Duration::from_secs(30),
        privcord_server::tunnel::dial(&format!("wss://127.0.0.1:{port}/tunnel")),
    )
    .await
    .expect("dial hung on a silent edge");
    assert!(r.is_err());
}
