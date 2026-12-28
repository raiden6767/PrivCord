//! The relay, through real sockets: the same cases the Node relay's tests cover, and the access token and discovery page.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use futures_util::{SinkExt, StreamExt};
use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{connect_async, tungstenite::Message};

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

fn config(dir: &std::path::Path) -> Config {
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.to_path_buf();
    c.relay.rate_limit = 100_000;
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
        self.0
            .send(Message::Text(v.to_string().into()))
            .await
            .unwrap();
    }
    async fn raw(&mut self, text: &str) {
        self.0
            .send(Message::Text(text.to_owned().into()))
            .await
            .unwrap();
    }
    /// The next JSON message that satisfies `want`.
    async fn next(&mut self, want: impl Fn(&Value) -> bool) -> Value {
        loop {
            let m = tokio::time::timeout(Duration::from_secs(5), self.0.next())
                .await
                .expect("timed out")
                .expect("closed")
                .unwrap();
            if let Message::Text(t) = m {
                let v: Value = serde_json::from_str(&t).unwrap();
                if want(&v) {
                    return v;
                }
            }
        }
    }
    async fn any(&mut self) -> Value {
        self.next(|_| true).await
    }
    async fn quiet(&mut self) -> bool {
        tokio::time::timeout(Duration::from_millis(300), self.0.next())
            .await
            .is_err()
    }
}

fn put(mailbox: &str, id: &str, blob: &str, ttl: i64, kind: &str) -> Value {
    json!({ "op": "put", "mailbox": mailbox, "id": id, "blob": blob, "ttl": ttl, "kind": kind })
}

async fn http_get(addr: std::net::SocketAddr, path: &str, extra: &str) -> (u16, String) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let status = out.split_whitespace().nth(1).unwrap().parse().unwrap();
    (
        status,
        out.split("\r\n\r\n").nth(1).unwrap_or("").to_owned(),
    )
}

const ORCHARD_TOKEN: &str = "orchard-fixture-only-0123456789abcdef";
const ORCHARD_NEXT_TOKEN: &str = "orchard-replacement-0123456789abcdef";
const HARBOR_TOKEN: &str = "harbor-fixture-only-0123456789abcdef";

fn private_config(dir: &std::path::Path, id: &str, token: &str) -> Config {
    let mut config = config(dir);
    config.server.private_network_id = Some(id.to_owned());
    config.server.access_tokens = vec![token.to_owned()];
    config.admin.enabled = false;
    config.nostr.enabled = false;
    config
}

async fn private_connect(
    url: &str,
    scope: Option<&str>,
    token: Option<&str>,
) -> Result<Client, tokio_tungstenite::tungstenite::Error> {
    let mut request = url.into_client_request().unwrap();
    if let Some(scope) = scope {
        request
            .headers_mut()
            .insert("x-privcord-network", scope.parse().unwrap());
    }
    if let Some(token) = token {
        request
            .headers_mut()
            .insert("authorization", format!("Bearer {token}").parse().unwrap());
    }
    connect_async(request)
        .await
        .map(|(socket, _)| Client(socket))
}

#[tokio::test]
async fn private_relays_require_membership_and_keep_mailboxes_separate() {
    let orchard = tempfile::tempdir().unwrap();
    let harbor = tempfile::tempdir().unwrap();
    let public = tempfile::tempdir().unwrap();
    let (orchard_server, orchard_url) =
        spawn(private_config(orchard.path(), "orchard", ORCHARD_TOKEN)).await;
    let (harbor_server, harbor_url) =
        spawn(private_config(harbor.path(), "harbor", HARBOR_TOKEN)).await;
    let (public_server, public_url) = spawn(config(public.path())).await;
    let (status, about) = http_get(orchard_server.addr, "/.well-known/privcord-server", "").await;
    let about: Value = serde_json::from_str(&about).unwrap();
    assert_eq!(status, 200);
    assert_eq!(about["private_network_id"], "orchard");
    assert_eq!(about["capability_proof_version"], 2);
    assert_eq!(about["requires_token"], true);
    assert!(!about.to_string().contains(ORCHARD_TOKEN));
    assert_eq!(http_get(orchard_server.addr, "/trust", "").await.0, 404);
    let (status, health) = http_get(orchard_server.addr, "/healthz", "").await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&health).unwrap(),
        json!({ "ok": true })
    );

    for (url, scope, token) in [
        (orchard_url.as_str(), None, Some(ORCHARD_TOKEN)),
        (orchard_url.as_str(), Some("harbor"), Some(ORCHARD_TOKEN)),
        (orchard_url.as_str(), Some("orchard"), Some(HARBOR_TOKEN)),
        (orchard_url.as_str(), Some("orchard"), None),
        (harbor_url.as_str(), Some("harbor"), Some(ORCHARD_TOKEN)),
        (public_url.as_str(), Some("orchard"), Some(ORCHARD_TOKEN)),
        (public_url.as_str(), Some("orchard"), None),
    ] {
        let result = private_connect(url, scope, token).await;
        assert!(
            matches!(result, Err(tokio_tungstenite::tungstenite::Error::Http(response)) if response.status() == 401)
        );
    }
    assert!(private_connect(
        &format!("{orchard_url}/?token={ORCHARD_TOKEN}"),
        Some("orchard"),
        None
    )
    .await
    .is_err());
    let mut sender = private_connect(&orchard_url, Some("orchard"), Some(ORCHARD_TOKEN))
        .await
        .unwrap();
    sender
        .send(put("same-mailbox", "item", "SEALED", 60, "msg"))
        .await;
    assert_eq!(sender.next(|msg| msg["op"] == "ok").await["id"], "item");

    for mut receiver in [
        private_connect(&harbor_url, Some("harbor"), Some(HARBOR_TOKEN))
            .await
            .unwrap(),
        Client::open(&public_url).await,
    ] {
        receiver
            .send(json!({ "op": "sub", "mailbox": "same-mailbox" }))
            .await;
        assert_eq!(receiver.any().await["op"], "ok");
        assert!(receiver.quiet().await);
    }
    drop(sender);
    orchard_server.stop().await;
    let (orchard_server, orchard_url) = spawn(private_config(
        orchard.path(),
        "orchard",
        ORCHARD_NEXT_TOKEN,
    ))
    .await;
    assert!(
        private_connect(&orchard_url, Some("orchard"), Some(ORCHARD_TOKEN))
            .await
            .is_err()
    );
    let mut receiver = private_connect(&orchard_url, Some("orchard"), Some(ORCHARD_NEXT_TOKEN))
        .await
        .unwrap();
    receiver
        .send(json!({ "op": "sub", "mailbox": "same-mailbox" }))
        .await;
    assert_eq!(
        receiver.next(|msg| msg["op"] == "event").await["id"],
        "item"
    );
    orchard_server.stop().await;
    harbor_server.stop().await;
    public_server.stop().await;
}

#[tokio::test]
async fn private_node_capabilities_prove_the_expected_network() {
    use privcord_crypto::server_identity::verify_private_profile;
    use privcord_server::node::{inspect, inspect_for_network};

    let dir = tempfile::tempdir().unwrap();
    let (server, _) = spawn(private_config(dir.path(), "orchard", ORCHARD_TOKEN)).await;
    let base = format!("http://{}", server.addr);
    let (_, identity) = http_get(server.addr, "/identity", "").await;
    let identity: Value = serde_json::from_str(&identity).unwrap();
    let key = identity["key"].as_str().unwrap();

    let proof = inspect_for_network(&base, key, Some("orchard"))
        .await
        .unwrap();
    assert_eq!(proof.version, 2);
    assert_eq!(proof.private_network_id.as_deref(), Some("orchard"));
    let wire = serde_json::to_string(&proof).unwrap();
    assert!(!wire.contains(ORCHARD_TOKEN));
    let verify_client = privcord_crypto::server_identity::verify_private_capabilities;
    assert!(verify_client(key, &proof.nonce, "orchard", &wire));
    assert!(!verify_client(key, &proof.nonce, "harbor", &wire));
    assert!(!verify_client(key, "fedcba9876543210", "orchard", &wire));
    assert!(!verify_client(
        &"00".repeat(32),
        &proof.nonce,
        "orchard",
        &wire
    ));
    assert!(!privcord_crypto::server_identity::verify_capabilities(
        key,
        &proof.nonce,
        &wire
    ));
    assert!(inspect(&base, key).await.is_err());
    assert!(inspect_for_network(&base, key, Some("harbor"))
        .await
        .is_err());

    let namespace = verify_private_profile(key, &proof.nonce, "orchard", &wire).unwrap();
    assert!(namespace.starts_with("private-v1-"));
    assert_eq!(namespace.len(), "private-v1-".len() + 64);
    assert!(verify_private_profile(key, "fedcba9876543210", "orchard", &wire).is_none());
    let next = inspect_for_network(&base, key, Some("orchard"))
        .await
        .unwrap();
    assert_ne!(next.nonce, proof.nonce);
    assert_eq!(
        verify_private_profile(
            &key.to_ascii_uppercase(),
            &next.nonce,
            "orchard",
            &serde_json::to_string(&next).unwrap(),
        ),
        Some(namespace.clone())
    );
    let alternate = tempfile::tempdir().unwrap();
    let (other, _) = spawn(private_config(alternate.path(), "orchard", ORCHARD_TOKEN)).await;
    let (_, other_identity) = http_get(other.addr, "/identity", "").await;
    let other_identity: Value = serde_json::from_str(&other_identity).unwrap();
    let other_key = other_identity["key"].as_str().unwrap();
    let other_proof = inspect_for_network(
        &format!("http://{}", other.addr),
        other_key,
        Some("orchard"),
    )
    .await
    .unwrap();
    let other_wire = serde_json::to_string(&other_proof).unwrap();
    assert!(verify_private_profile(key, &other_proof.nonce, "orchard", &other_wire).is_none());
    assert_ne!(
        verify_private_profile(other_key, &other_proof.nonce, "orchard", &other_wire).unwrap(),
        namespace
    );
    other.stop().await;

    let mut wrong_scope = proof.clone();
    wrong_scope.private_network_id = Some("harbor".into());
    assert!(!wrong_scope.verify_for_network(key, &proof.nonce, Some("harbor")));
    assert!(!verify_client(
        key,
        &proof.nonce,
        "harbor",
        &serde_json::to_string(&wrong_scope).unwrap(),
    ));
    let mut dropped_scope = proof.clone();
    dropped_scope.private_network_id = None;
    dropped_scope.version = 1;
    assert!(!dropped_scope.verify(key, &proof.nonce));

    let key = key.to_owned();
    let cli = tokio::task::spawn_blocking(move || {
        std::process::Command::new(env!("CARGO_BIN_EXE_privcord-server"))
            .args([
                "inspect-node",
                &base,
                "--key",
                &key,
                "--private-network",
                "orchard",
            ])
            .output()
    })
    .await
    .unwrap()
    .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let printed: privcord_server::node::SignedCapabilities =
        serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(printed.private_network_id.as_deref(), Some("orchard"));
    server.stop().await;
}

#[tokio::test]
async fn a_relay_cannot_reopen_storage_under_a_different_scope() {
    let dir = tempfile::tempdir().unwrap();
    let mut without_members = private_config(dir.path(), "orchard", ORCHARD_TOKEN);
    without_members.server.access_tokens.clear();
    assert!(start(without_members).await.is_err());
    let (server, _) = spawn(private_config(dir.path(), "orchard", ORCHARD_TOKEN)).await;
    server.stop().await;
    assert!(start(config(dir.path())).await.is_err());
    assert!(start(private_config(dir.path(), "harbor", HARBOR_TOKEN))
        .await
        .is_err());

    let legacy = tempfile::tempdir().unwrap();
    let (server, _) = spawn(config(legacy.path())).await;
    server.stop().await;
    assert!(
        start(private_config(legacy.path(), "orchard", ORCHARD_TOKEN))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn live_signals_reach_a_listener_and_are_never_stored() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let (mut a, mut b) = (Client::open(&url).await, Client::open(&url).await);
    b.send(json!({ "op": "sub", "mailbox": "mb" })).await;
    b.next(|m| m["op"] == "ok").await;
    a.send(put("mb", "s1", "SIGNAL", 60, "sig")).await;
    assert_eq!(a.next(|m| m["op"] == "ok").await["id"], "s1");
    let e = b.next(|m| m["op"] == "event").await;
    assert_eq!(
        (e["blob"].as_str(), e["mailbox"].as_str(), e["id"].as_str()),
        (Some("SIGNAL"), Some("mb"), Some("s1"))
    );
    // A listener who comes later finds nothing: a signal is live only.
    let mut c = Client::open(&url).await;
    c.send(json!({ "op": "sub", "mailbox": "mb" })).await;
    assert_eq!(c.any().await["op"], "ok");
    assert!(c.quiet().await);
    r.stop().await;
}

#[tokio::test]
async fn messages_wait_survive_a_restart_and_deleting_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let mut a = Client::open(&url).await;
    a.send(put("mb", "m1", "ONE", 3600, "msg")).await;
    a.next(|m| m["op"] == "ok").await;
    tokio::time::sleep(Duration::from_millis(30)).await;
    let mid = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    tokio::time::sleep(Duration::from_millis(30)).await;
    a.send(put("mb", "m2", "TWO", 3600, "msg")).await;
    a.next(|m| m["op"] == "ok").await;
    a.send(json!({ "op": "del", "mailbox": "mb", "id": "m2" }))
        .await;
    assert_eq!(
        a.next(|m| m["op"] == "ok" && m["id"] == "m2").await["id"],
        "m2"
    );
    drop(a);
    r.stop().await;

    // The relay starts again on the same folder: both are still there.
    let mut cfg = config(dir.path());
    cfg.server.listen = "127.0.0.1:0".into();
    let (r, url) = spawn(cfg).await;
    let mut b = Client::open(&url).await;
    b.send(json!({ "op": "sub", "mailbox": "mb" })).await;
    let mut blobs = vec![
        b.next(|m| m["op"] == "event").await["blob"]
            .as_str()
            .unwrap()
            .to_owned(),
        b.next(|m| m["op"] == "event").await["blob"]
            .as_str()
            .unwrap()
            .to_owned(),
    ];
    blobs.sort();
    assert_eq!(blobs, ["ONE", "TWO"]);
    b.next(|m| m["op"] == "ok").await;
    // `since` is respected.
    let mut c = Client::open(&url).await;
    c.send(json!({ "op": "sub", "mailbox": "mb", "since": mid }))
        .await;
    assert_eq!(c.next(|m| m["op"] == "event").await["blob"], "TWO");
    c.next(|m| m["op"] == "ok").await;
    assert!(c.quiet().await);
    r.stop().await;
}

#[tokio::test]
async fn an_expired_message_is_not_handed_over() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let mut a = Client::open(&url).await;
    a.send(put("mb", "m1", "SHORT", 1, "msg")).await;
    a.next(|m| m["op"] == "ok").await;
    tokio::time::sleep(Duration::from_millis(1_300)).await;
    a.send(json!({ "op": "sub", "mailbox": "mb" })).await;
    assert_eq!(a.any().await["op"], "ok", "no event before the ok");
    r.stop().await;
    // And it is not there after a restart either.
    let (r, url) = spawn(config(dir.path())).await;
    let mut b = Client::open(&url).await;
    b.send(json!({ "op": "sub", "mailbox": "mb" })).await;
    assert_eq!(b.any().await["op"], "ok");
    r.stop().await;
}

#[tokio::test]
async fn the_limits_hold_and_bad_frames_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let mut a = Client::open(&url).await;
    for (frame, reason) in [
        (
            put("mb", "x", &"x".repeat(64 * 1024 + 1), 60, "msg"),
            "blob too large",
        ),
        (put("mb", "x", "B", 120 + 1, "sig"), "ttl too large"),
        (
            put("mb", "x", "B", 7 * 24 * 3600 + 1, "msg"),
            "ttl too large",
        ),
        (put("mb", "x", "B", 0, "msg"), "bad ttl"),
        (put("mb", "x", "B", 60, "wat"), "bad kind"),
        (put("", "x", "B", 60, "msg"), "bad mailbox"),
        (put(&"m".repeat(129), "x", "B", 60, "msg"), "bad mailbox"),
        (put("mb", "", "B", 60, "msg"), "bad id"),
        (put("mb", "x", "", 60, "msg"), "bad blob"),
        (json!({ "op": "explode" }), "unknown op"),
        (json!([1, 2]), "bad frame"),
    ] {
        a.send(frame).await;
        assert_eq!(a.any().await["reason"], reason);
    }
    a.raw("{not json").await;
    assert_eq!(a.any().await["reason"], "bad json");
    // A mailbox holds 500, and then says so.
    for i in 0..500 {
        a.send(put("full", &format!("i{i}"), "B", 3600, "msg"))
            .await;
        a.next(|m| m["op"] == "ok" || m["op"] == "err").await;
    }
    // (one address is capped lower than the mailbox: the 101st from here is the first refusal)
    a.send(put("full", "last", "B", 3600, "msg")).await;
    let m = a.any().await;
    assert_eq!(m["op"], "err");
    r.stop().await;
}

#[tokio::test]
async fn too_many_messages_a_minute_from_one_address_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.relay.rate_limit = 5;
    let (r, url) = spawn(c).await;
    let mut a = Client::open(&url).await;
    let mut limited = 0;
    for i in 0..10 {
        a.send(put("mb", &format!("p{i}"), "B", 60, "sig")).await;
        if a.any().await["reason"] == "rate limited" {
            limited += 1;
        }
    }
    assert!(limited >= 4, "{limited}");
    r.stop().await;
}

#[tokio::test]
async fn without_store_and_forward_only_live_signals_pass() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.relay.store_and_forward = false;
    let (r, url) = spawn(c).await;
    let mut a = Client::open(&url).await;
    a.send(put("mb", "m", "B", 60, "msg")).await;
    assert_eq!(a.any().await["reason"], "store-and-forward disabled");
    a.send(put("mb", "s", "B", 60, "sig")).await;
    assert_eq!(a.any().await["op"], "ok");
    r.stop().await;
}

#[tokio::test]
async fn healthz_gives_counters_only_and_less_behind_a_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let (r, _url) = spawn(config(dir.path())).await;
    let (status, body) = http_get(r.addr, "/healthz", "").await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "connections",
            "delivered",
            "mailboxes",
            "ok",
            "open_connections",
            "put",
            "queued",
            "rejected",
            "storage"
        ]
    );
    let (_, proxied) = http_get(r.addr, "/healthz", "X-Forwarded-For: 1.2.3.4\r\n").await;
    assert_eq!(
        serde_json::from_str::<Value>(&proxied).unwrap(),
        json!({ "ok": true })
    );
    assert_eq!(http_get(r.addr, "/nope", "").await.0, 404);
    r.stop().await;
}

#[tokio::test]
async fn total_stored_bytes_are_capped() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.relay.max_queued_bytes = 2 * 64 * 1024;
    let (r, url) = spawn(c).await;
    let mut a = Client::open(&url).await;
    let big = "x".repeat(64 * 1024);
    for id in ["b1", "b2"] {
        a.send(put("mb", id, &big, 60, "msg")).await;
        assert_eq!(a.any().await["op"], "ok");
    }
    a.send(put("mb", "b3", &big, 60, "msg")).await;
    assert_eq!(a.any().await["reason"], "relay full");
    r.stop().await;
}

#[tokio::test]
async fn a_stranger_cannot_delete_what_waits_in_a_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let (r, url) = spawn(config(dir.path())).await;
    let (mut owner, mut stranger) = (Client::open(&url).await, Client::open(&url).await);
    owner.send(put("mine", "real", "SEALED", 3600, "msg")).await;
    owner.next(|m| m["op"] == "ok").await;
    stranger
        .send(json!({ "op": "sub", "mailbox": "mine" }))
        .await;
    stranger.next(|m| m["op"] == "event").await;
    stranger
        .send(json!({ "op": "del", "mailbox": "mine", "id": "real" }))
        .await;
    stranger
        .next(|m| m["op"] == "ok" && m["id"] == "real")
        .await;
    owner.send(json!({ "op": "sub", "mailbox": "mine" })).await;
    assert_eq!(owner.next(|m| m["op"] == "event").await["blob"], "SEALED");
    r.stop().await;
}

#[tokio::test]
async fn one_address_cannot_fill_a_mailbox_and_a_connection_cannot_listen_to_everything() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.relay.max_per_mailbox_per_ip = 3;
    c.relay.max_subs_per_conn = 2;
    let (r, url) = spawn(c).await;
    let mut a = Client::open(&url).await;
    for i in 0..3 {
        a.send(put("target", &format!("q{i}"), "B", 60, "msg"))
            .await;
        assert_eq!(a.any().await["op"], "ok");
    }
    a.send(put("target", "q4", "B", 60, "msg")).await;
    assert_eq!(a.any().await["reason"], "mailbox quota for this address");
    for mb in ["s1", "s2"] {
        a.send(json!({ "op": "sub", "mailbox": mb })).await;
        assert_eq!(a.any().await["op"], "ok");
    }
    a.send(json!({ "op": "sub", "mailbox": "s3" })).await;
    assert_eq!(a.any().await["reason"], "too many subscriptions");
    a.send(json!({ "op": "unsub", "mailbox": "s1" })).await;
    assert_eq!(
        a.any().await,
        json!({ "op": "unsubscribed", "mailbox": "s1" })
    );
    a.send(json!({ "op": "sub", "mailbox": "s3" })).await;
    assert_eq!(a.any().await["op"], "ok");
    for mb in ["s1", "s3"] {
        a.send(put(mb, mb, "B", 60, "sig")).await;
    }
    let event = a.next(|frame| frame["op"] == "event").await;
    assert_eq!(event["mailbox"], "s3");
    r.stop().await;
}

#[tokio::test]
async fn behind_a_trusted_proxy_the_address_is_the_one_the_proxy_added() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.server.trust_proxy = true;
    c.relay.max_conns_per_ip = 1;
    let (r, url) = spawn(c).await;
    let open = |xff: &str| {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = url.clone().into_client_request().unwrap();
        req.headers_mut()
            .insert("x-forwarded-for", xff.parse().unwrap());
        async move { connect_async(req).await.unwrap().0 }
    };
    let _first = open("6.6.6.6, 10.0.0.1").await;
    // A different rightmost address is a different visitor, whatever the visitor claims to the left of it.
    let mut second = open("6.6.6.6, 10.0.0.2").await;
    second
        .send(Message::Text(
            put("mb", "x", "B", 60, "sig").to_string().into(),
        ))
        .await
        .unwrap();
    // The same rightmost address as the first: refused with a close.
    let mut third = open("1.1.1.1, 10.0.0.1").await;
    let m = tokio::time::timeout(Duration::from_secs(3), third.next())
        .await
        .unwrap();
    assert!(matches!(m, Some(Ok(Message::Close(_)))), "{m:?}");
    r.stop().await;
}

#[tokio::test]
async fn a_private_server_needs_its_token_and_says_what_it_offers() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.server.access_tokens = vec!["let-me-in".into()];
    c.server.admin_contact = "admin@example.org".into();
    let (r, url) = spawn(c).await;
    assert!(connect_async(&url).await.is_err(), "no token");
    assert!(connect_async(format!("{url}/?token=wrong")).await.is_err());
    let mut ok = Client::open(&format!("{url}/?token=let-me-in")).await;
    ok.send(put("mb", "s", "B", 60, "sig")).await;
    assert_eq!(ok.any().await["op"], "ok");
    // The discovery page is open: an app reads it before it has a token.
    let (status, body) = http_get(r.addr, "/.well-known/privcord-server", "").await;
    assert_eq!(status, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["roles"], json!(["relay"]));
    assert_eq!(v["requires_token"], true);
    assert_eq!(v["admin"], "admin@example.org");
    assert_eq!(v["relay"]["max_blob_bytes"], 65_536);
    r.stop().await;
}

#[tokio::test]
async fn the_header_that_carries_the_client_address_is_configurable() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.server.trust_proxy = true;
    c.server.real_ip_header = "cf-connecting-ip".into();
    c.relay.max_conns_per_ip = 1;
    let (r, url) = spawn(c).await;
    let open = |header: &'static str, ip: &str| {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = url.clone().into_client_request().unwrap();
        req.headers_mut().insert(header, ip.parse().unwrap());
        async move { connect_async(req).await.unwrap().0 }
    };
    let _first = open("cf-connecting-ip", "6.6.6.6").await;
    // another visitor, as the configured header says
    let mut second = open("cf-connecting-ip", "7.7.7.7").await;
    second
        .send(Message::Text(
            put("mb", "x", "B", 60, "sig").to_string().into(),
        ))
        .await
        .unwrap();
    // x-forwarded-for is not the configured header, so it does not make a connection look like somebody else
    let mut third = open("x-forwarded-for", "9.9.9.9").await;
    let m = tokio::time::timeout(Duration::from_secs(3), third.next()).await;
    // third is seen as the proxy's own address (one connection from it is allowed), so it is not refused as a duplicate
    assert!(!matches!(m, Ok(Some(Ok(Message::Close(_))))), "{m:?}");
    r.stop().await;
}

#[tokio::test]
async fn metrics_are_off_by_default_and_need_the_token_when_on() {
    let dir = tempfile::tempdir().unwrap();
    let (r, _url) = spawn(config(dir.path())).await;
    assert_eq!(http_get(r.addr, "/metrics", "").await.0, 404);
    r.stop().await;

    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.server.metrics = true;
    c.server.access_tokens = vec!["sesame".into()];
    let (r, _url) = spawn(c).await;
    assert_eq!(http_get(r.addr, "/metrics", "").await.0, 401);
    let (code, body) = http_get(r.addr, "/metrics", "Authorization: Bearer sesame\r\n").await;
    assert_eq!(code, 200);
    assert!(
        body.contains("privcord_put ") && body.contains("privcord_connections "),
        "{body}"
    );
    r.stop().await;
}

#[tokio::test]
async fn a_client_that_stops_reading_is_cut_off_and_its_queue_released() {
    // Found in review: a client could subscribe to big mailboxes, never read, and hold the relay's memory (and slow everyone).
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.relay.stall_secs = 1;
    c.relay.max_conns_per_ip = 100;
    c.relay.max_per_mailbox_per_ip = 100_000;
    c.relay.backpressure_bytes = 1 << 30;
    let (r, url) = spawn(c).await;
    let blob = "A".repeat(60_000);
    let mut filler = Client::open(&url).await;
    for mb in 0..4 {
        for i in 0..120 {
            filler
                .send(put(
                    &format!("big{mb}"),
                    &format!("m{i}"),
                    &blob,
                    600,
                    "msg",
                ))
                .await;
            let reply = filler.next(|m| m["op"] == "ok" || m["op"] == "err").await;
            assert_eq!(reply["op"], "ok", "{reply}");
        }
    }
    // Keep the receiver's TCP window small so the test exercises the relay's queue on every host.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(16 * 1024).unwrap();
    let tcp = socket.connect(r.addr).await.unwrap();
    let (mut lazy, _) = tokio_tungstenite::client_async(url.as_str(), tcp)
        .await
        .unwrap();
    for mb in 0..4 {
        lazy.send(Message::Text(
            json!({ "op": "sub", "mailbox": format!("big{mb}") })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    }
    let relay = r.relay().unwrap();
    let queued = || relay.out_total().load(std::sync::atomic::Ordering::Relaxed);
    tokio::time::timeout(Duration::from_secs(5), async {
        while queued() == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the replay should be waiting to be written");
    tokio::time::timeout(Duration::from_secs(10), async {
        while queued() > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the stalled client's queue should have been released");
    drop(lazy);
    r.stop().await;
}

#[tokio::test]
async fn the_address_header_is_believed_only_from_the_proxies_you_name() {
    // Found in review: a visitor reaching the server directly could choose which address the limits counted.
    let dir = tempfile::tempdir().unwrap();
    let mut c = config(dir.path());
    c.server.trust_proxy = true;
    c.server.trusted_proxies = vec!["10.9.9.9".into()]; // not the test client (127.0.0.1)
    c.relay.max_conns_per_ip = 1;
    let (r, url) = spawn(c).await;
    let open = |xff: &'static str| {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let mut req = url.clone().into_client_request().unwrap();
        req.headers_mut()
            .insert("x-forwarded-for", xff.parse().unwrap());
        async move { connect_async(req).await.unwrap().0 }
    };
    let _first = open("6.6.6.6").await;
    // a different claimed address does not make it a different visitor: both are really 127.0.0.1
    let mut second = open("7.7.7.7").await;
    let m = tokio::time::timeout(Duration::from_secs(3), second.next())
        .await
        .unwrap();
    assert!(matches!(m, Some(Ok(Message::Close(_)))), "{m:?}");
    r.stop().await;
}

#[tokio::test]
async fn an_ipv6_visitor_counts_as_one_however_many_addresses_it_has() {
    use privcord_server::net::ip_group;
    let a: std::net::IpAddr = "2001:db8:1:2:aaaa:bbbb:cccc:dddd".parse().unwrap();
    let b: std::net::IpAddr = "2001:db8:1:2:1111:2222:3333:4444".parse().unwrap();
    let other: std::net::IpAddr = "2001:db8:1:3::1".parse().unwrap();
    assert_eq!(ip_group(a), ip_group(b));
    assert_ne!(ip_group(a), ip_group(other));
    let v4: std::net::IpAddr = "203.0.113.5".parse().unwrap();
    assert_eq!(ip_group(v4), v4);
}

/// One request with any method: (status, the head in lower case, the body).
async fn raw_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    extra: &str,
) -> (u16, String, String) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{extra}\r\n")
            .as_bytes(),
    )
    .await
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    (
        head.split_whitespace().nth(1).unwrap().parse().unwrap(),
        head.to_lowercase(),
        body.to_owned(),
    )
}

#[tokio::test]
async fn an_app_in_a_web_view_may_ask_the_server_about_itself_from_another_origin() {
    let dir = tempfile::tempdir().unwrap();
    let (r, _url) = spawn(config(dir.path())).await;
    // the preflight a browser makes before a GET with an Authorization header
    let (status, head, _) = raw_request(
        r.addr,
        "OPTIONS",
        "/turn",
        "Origin: https://app.example\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Headers: authorization\r\n",
    )
    .await;
    assert_eq!(status, 204, "{head}");
    assert!(
        head.contains("access-control-allow-origin: *") && head.contains("authorization"),
        "{head}"
    );
    // and the answer itself carries the permission
    let (status, head, body) = raw_request(
        r.addr,
        "GET",
        "/.well-known/privcord-server",
        "Origin: https://app.example\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert!(head.contains("access-control-allow-origin: *"), "{head}");
    assert!(body.contains("privcord-server"));
    // the counters get no such permission
    let (_, head, _) =
        raw_request(r.addr, "GET", "/healthz", "Origin: https://app.example\r\n").await;
    assert!(!head.contains("access-control-allow-origin"), "{head}");
}
