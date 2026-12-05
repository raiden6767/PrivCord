//! Keeping bad actors out, through real sockets: proof-of-work sign-up, invites, caps, and the automatic block.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use futures_util::StreamExt;
use privcord_server::abuse::{solve, Challenge};
use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::connect_async;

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

async fn boot(join: &str, tweak: impl FnOnce(&mut Config)) -> (Running, tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    c.admin.enabled = true;
    c.admin.listen = "127.0.0.1:0".into();
    c.abuse.join = join.into();
    c.abuse.pow_bits = 10;
    tweak(&mut c);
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
    let token = b["token"].as_str().unwrap().to_owned();
    (r, dir, token)
}

async fn api(
    r: &Running,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (u16, Value) {
    http(
        r.admin_addr().unwrap(),
        method,
        &format!("/admin/api{path}"),
        Some(token),
        body,
    )
    .await
}

async fn join_with_work(r: &Running) -> (u16, Value) {
    let (s, c) = http(r.addr, "GET", "/join/challenge", None, None).await;
    assert_eq!(s, 200, "{c}");
    let ch = Challenge {
        nonce: c["nonce"].as_str().unwrap().to_owned(),
        expires: c["expires"].as_i64().unwrap(),
        bits: u8::try_from(c["bits"].as_u64().unwrap()).unwrap(),
        mac: c["mac"].as_str().unwrap().to_owned(),
    };
    let counter = solve(&ch);
    http(
        r.addr,
        "POST",
        "/join",
        None,
        Some(json!({ "challenge": c, "counter": counter })),
    )
    .await
}

#[tokio::test]
async fn a_visitor_who_does_the_work_gets_a_token_that_works_and_a_challenge_works_once() {
    let (r, _d, admin) = boot("pow", |_| {}).await;
    // The page is there, and tells the browser how people get in.
    let (s, info) = http(r.addr, "GET", "/join/info", None, None).await;
    assert_eq!((s, info["mode"].as_str()), (200, Some("pow")));
    let (s, page) = http(r.addr, "GET", "/join", None, None).await;
    assert_eq!(s, 200);
    assert!(page.as_str().unwrap().contains("Join this server"));
    let (s, ok) = join_with_work(&r).await;
    assert_eq!(s, 200, "{ok}");
    let token = ok["token"].as_str().unwrap().to_owned();
    // The new token is a real access token, listed in the panel, and the server now needs one.
    let (_, list) = api(&r, "GET", "/access-tokens", &admin, None).await;
    assert!(list["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"].as_str().unwrap().starts_with("sign-up ")));
    let no_token = connect_async(format!("ws://{}", r.addr)).await;
    assert!(no_token.is_err(), "without a token the relay is closed");
    let (mut ws, _) = connect_async(format!("ws://{}/?token={token}", r.addr))
        .await
        .unwrap();
    drop(ws.next());
    // The same proof cannot be used twice.
    let (s, c) = http(r.addr, "GET", "/join/challenge", None, None).await;
    assert_eq!(s, 200);
    let ch = Challenge {
        nonce: c["nonce"].as_str().unwrap().into(),
        expires: c["expires"].as_i64().unwrap(),
        bits: 10,
        mac: c["mac"].as_str().unwrap().into(),
    };
    let counter = solve(&ch);
    let first = http(
        r.addr,
        "POST",
        "/join",
        None,
        Some(json!({ "challenge": c, "counter": counter })),
    )
    .await;
    assert_eq!(first.0, 200);
    let again = http(
        r.addr,
        "POST",
        "/join",
        None,
        Some(json!({ "challenge": c, "counter": counter })),
    )
    .await;
    assert_eq!(again.0, 400);
    // A made-up challenge, or no work, gets nothing.
    let fake = http(r.addr, "POST", "/join", None, Some(json!({ "challenge": { "nonce": "00".repeat(16), "expires": 9_999_999_999i64, "bits": 10, "mac": "00" }, "counter": 1 }))).await;
    assert_eq!(fake.0, 400);
    r.stop().await;
}

#[tokio::test]
async fn sign_ups_are_capped_and_a_closed_server_has_no_sign_up_page() {
    let (r, _d, _a) = boot("pow", |c| c.abuse.join_per_hour = 2).await;
    assert_eq!(join_with_work(&r).await.0, 200);
    assert_eq!(join_with_work(&r).await.0, 200);
    assert_eq!(
        join_with_work(&r).await.0,
        429,
        "the third in an hour is refused"
    );
    r.stop().await;
    let (closed, _d2, _a2) = boot("off", |_| {}).await;
    assert_eq!(http(closed.addr, "GET", "/join", None, None).await.0, 404);
    assert_eq!(
        http(closed.addr, "GET", "/join/challenge", None, None)
            .await
            .0,
        404
    );
    assert_eq!(
        http(closed.addr, "POST", "/join", None, Some(json!({})))
            .await
            .0,
        404
    );
    closed.stop().await;
}

#[tokio::test]
async fn an_invite_works_once_and_can_be_taken_back() {
    let (r, _d, admin) = boot("invite", |_| {}).await;
    let (s, inv) = api(
        &r,
        "POST",
        "/abuse/invites",
        &admin,
        Some(json!({ "name": "Sam", "days": 3 })),
    )
    .await;
    assert_eq!(s, 200);
    let code = inv["code"].as_str().unwrap().to_owned();
    let (s, ok) = http(
        r.addr,
        "POST",
        "/join",
        None,
        Some(json!({ "invite": code })),
    )
    .await;
    assert_eq!(s, 200, "{ok}");
    assert!(ok["token"].as_str().unwrap().starts_with("pcs_"));
    let used = http(
        r.addr,
        "POST",
        "/join",
        None,
        Some(json!({ "invite": code })),
    )
    .await;
    assert_eq!(used.0, 400, "an invite works once");
    // A second invite, withdrawn before it is used.
    let (_, inv2) = api(
        &r,
        "POST",
        "/abuse/invites",
        &admin,
        Some(json!({ "name": "Kim" })),
    )
    .await;
    let (_, view) = api(&r, "GET", "/abuse", &admin, None).await;
    assert_eq!(view["invites"].as_array().unwrap().len(), 1);
    let (s, _) = api(
        &r,
        "DELETE",
        &format!("/abuse/invites/{}", inv2["id"].as_str().unwrap()),
        &admin,
        None,
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(
        http(
            r.addr,
            "POST",
            "/join",
            None,
            Some(json!({ "invite": inv2["code"] }))
        )
        .await
        .0,
        400
    );
    r.stop().await;
}

#[tokio::test]
async fn an_address_that_keeps_failing_is_blocked_for_a_while_and_the_admin_can_lift_it() {
    let (r, _d, admin) = boot("invite", |c| {
        c.abuse.block_strikes = 4;
        c.server.access_tokens = vec!["right-token".into()];
    })
    .await;
    for _ in 0..4 {
        let _ = connect_async(format!("ws://{}/?token=wrong", r.addr)).await;
    }
    // Even the right token is refused from the blocked address now.
    let blocked = connect_async(format!("ws://{}/?token=right-token", r.addr)).await;
    assert!(blocked.is_err());
    let (_, view) = api(&r, "GET", "/abuse", &admin, None).await;
    let b = view["blocks"].as_array().unwrap();
    assert_eq!(b.len(), 1, "{view}");
    assert_eq!(b[0]["reason"], "wrong access tokens");
    let addr = b[0]["address"].as_str().unwrap().to_owned();
    let (s, _) = api(&r, "DELETE", &format!("/abuse/blocks/{addr}"), &admin, None).await;
    assert_eq!(s, 200);
    assert!(connect_async(format!("ws://{}/?token=right-token", r.addr))
        .await
        .is_ok());
    r.stop().await;
}

#[tokio::test]
async fn blocking_can_be_turned_off() {
    let (r, _d, _a) = boot("off", |c| {
        c.abuse.auto_block = false;
        c.abuse.block_strikes = 2;
        c.server.access_tokens = vec!["right-token".into()];
    })
    .await;
    for _ in 0..6 {
        let _ = connect_async(format!("ws://{}/?token=wrong", r.addr)).await;
    }
    assert!(connect_async(format!("ws://{}/?token=right-token", r.addr))
        .await
        .is_ok());
    r.stop().await;
}

#[cfg(feature = "turn")]
#[tokio::test]
async fn a_blocked_address_gets_no_turn_credentials_either() {
    // The block is for the whole server: before, only the relay's socket looked at the list.
    let (r, _d, _admin) = boot("invite", |c| {
        c.abuse.block_strikes = 4;
        c.server.access_tokens = vec!["right-token".into()];
        c.turn.enabled = true;
        c.turn.listen = "127.0.0.1:0".into();
        c.turn.public_ip = "127.0.0.1".into();
        c.turn.min_port = 50400;
        c.turn.max_port = 50420;
    })
    .await;
    let (s, _) = http(r.addr, "GET", "/turn?token=right-token", None, None).await;
    assert_eq!(s, 200, "credentials for an address in good standing");
    for _ in 0..4 {
        let _ = connect_async(format!("ws://{}/?token=wrong", r.addr)).await;
    }
    let (s, _) = http(r.addr, "GET", "/turn?token=right-token", None, None).await;
    assert_eq!(s, 403, "a blocked address is refused TURN credentials");
    r.stop().await;
}

#[tokio::test]
async fn a_typo_in_the_trusted_proxies_stops_the_server_instead_of_being_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    c.server.trust_proxy = true;
    c.server.trusted_proxies = vec![
        "127.0.0.1".into(),
        "10.0.0.1/8".into(),
        "proxy.local".into(),
    ];
    let Err(err) = start(c).await else {
        panic!("must refuse to start");
    };
    assert!(err.contains("10.0.0.1/8"), "{err}");
    assert!(err.contains("proxy.local"), "{err}");
}

#[test]
fn an_ipv6_block_covers_the_whole_64_the_visitor_controls() {
    use std::net::IpAddr;
    let app_cfg = Config::default();
    assert!(app_cfg.problems().is_empty());
    let one: IpAddr = "2001:db8:1:2:aaaa:bbbb:cccc:dddd".parse().unwrap();
    let other: IpAddr = "2001:db8:1:2:1111:2222:3333:4444".parse().unwrap();
    let elsewhere: IpAddr = "2001:db8:1:3::1".parse().unwrap();
    assert_eq!(
        privcord_server::net::ip_group(one),
        privcord_server::net::ip_group(other)
    );
    assert_ne!(
        privcord_server::net::ip_group(one),
        privcord_server::net::ip_group(elsewhere)
    );
}

/// A refused frame says which mailbox and when to come back, and a subscription says which mailbox it holds, so a client
/// can tell a refused `sub` from one the relay never saw (it used to get an anonymous `err` and wait forever).
#[tokio::test]
async fn a_refused_subscription_names_its_mailbox_and_says_when_to_come_back() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let (r, _dir, _) = boot("off", |c| c.relay.rate_limit = 3).await;
    let (mut ws, _) = connect_async(format!("ws://{}/", r.addr)).await.unwrap();
    let mut replies = Vec::new();
    for i in 0..5 {
        let frame = json!({ "op": "sub", "mailbox": format!("mb-{i}"), "since": 0 });
        ws.send(Message::text(frame.to_string())).await.unwrap();
        let Some(Ok(Message::Text(t))) = ws.next().await else {
            panic!("no reply to frame {i}")
        };
        replies.push(serde_json::from_str::<Value>(&t).unwrap());
    }
    assert_eq!(replies[0], json!({ "op": "ok", "mailbox": "mb-0" }));
    assert_eq!(replies[2]["mailbox"], "mb-2");
    assert_eq!(replies[3]["op"], "err");
    assert_eq!(replies[3]["reason"], "rate limited");
    assert_eq!(replies[3]["mailbox"], "mb-3");
    let retry = replies[3]["retry_ms"].as_u64().unwrap();
    assert!((1..=60_000).contains(&retry), "{retry}");
    assert_eq!(replies[4]["mailbox"], "mb-4");
    r.stop().await;
}

#[tokio::test]
async fn binary_frames_are_refused_and_a_live_put_says_how_many_heard_it() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let (r, _dir, _) = boot("off", |_| {}).await;
    let (mut ws, _) = connect_async(format!("ws://{}/", r.addr)).await.unwrap();
    ws.send(Message::binary(br#"{"op":"sub","mailbox":"m1"}"#.to_vec()))
        .await
        .unwrap();
    let Some(Ok(Message::Text(t))) = ws.next().await else {
        panic!("no reply")
    };
    assert_eq!(
        serde_json::from_str::<Value>(&t).unwrap()["reason"],
        "text frames only"
    );
    // Nobody listens on m2: the put is taken, and says that nobody was told.
    let put = json!({ "op": "put", "mailbox": "m2", "id": "p1", "blob": "AAAA", "ttl": 30, "kind": "sig" });
    ws.send(Message::text(put.to_string())).await.unwrap();
    let Some(Ok(Message::Text(t))) = ws.next().await else {
        panic!("no reply")
    };
    let ok: Value = serde_json::from_str(&t).unwrap();
    assert_eq!(
        (ok["op"].as_str(), ok["delivered"].as_u64()),
        (Some("ok"), Some(0))
    );
    r.stop().await;
}
