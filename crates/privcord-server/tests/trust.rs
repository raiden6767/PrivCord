//! Trust between servers, through real sockets: identity, proof of the key, vouches, revocation, and fake servers.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn boot() -> (Running, tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    c.admin.enabled = true;
    c.admin.listen = "127.0.0.1:0".into();
    c.relay.store_and_forward = false;
    let r = start(c).await.unwrap();
    let code = r.admin_setup_code().expect("a setup code").to_owned();
    let (s, b) = http(
        r.admin_addr().unwrap(),
        "POST",
        "/admin/api/setup",
        None,
        Some(json!({ "code": code })),
    )
    .await;
    assert_eq!(s, 200, "{b}");
    let token = b["token"].as_str().unwrap().to_owned();
    (r, dir, token)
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

async fn identity(r: &Running) -> (String, String) {
    let (s, v) = http(r.addr, "GET", "/identity", None, None).await;
    assert_eq!(s, 200);
    (
        v["key"].as_str().unwrap().to_owned(),
        v["fingerprint"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn a_server_has_a_stable_identity_that_it_can_prove() {
    let (a, dir, _t) = boot().await;
    let (key, fp) = identity(&a).await;
    assert_eq!(key.len(), 64);
    assert!(key.starts_with(&fp.replace(' ', "")));
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).unwrap();
    let nonce = privcord_server::nostr::event::hex(&raw);
    let nonce = nonce.as_str();
    let (s, p) = http(
        a.addr,
        "GET",
        &format!("/identity/prove?nonce={nonce}"),
        None,
        None,
    )
    .await;
    assert_eq!(s, 200);
    assert!(privcord_server::identity::verify_proof(
        &key,
        nonce,
        p["sig"].as_str().unwrap()
    ));
    let (s, _) = http(a.addr, "GET", "/identity/prove?nonce=zz", None, None).await;
    assert_eq!(s, 400);
    a.stop().await;
    // The same data folder, the same server.
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    let again = start(c).await.unwrap();
    assert_eq!(identity(&again).await.0, key);
    again.stop().await;
}

#[tokio::test]
async fn trust_needs_the_fingerprint_spreads_by_vouches_and_ends_at_a_revocation() {
    let (a, _da, ta) = boot().await;
    let (b, _db, tb) = boot().await;
    let (c, _dc, _tc) = boot().await;
    let (fake, _df, _) = boot().await;
    let (bkey, bfp) = identity(&b).await;
    let (ckey, _) = identity(&c).await;
    let (fkey, _) = identity(&fake).await;
    let b_url = format!("http://{}", b.addr);

    // Pasting a key is not enough: the fingerprint has to be typed in, and it has to match.
    let (s, _) = api(
        &a,
        "POST",
        "/trust/servers",
        &ta,
        Some(json!({ "key": bkey, "name": "B", "url": b_url, "fingerprint": "0000 0000" })),
    )
    .await;
    assert_eq!(s, 400);
    let (s, _) = api(
        &a,
        "POST",
        "/trust/servers",
        &ta,
        Some(json!({ "key": bkey, "name": "B", "url": b_url, "fingerprint": bfp })),
    )
    .await;
    assert_eq!(s, 200);

    // B vouches for C; A learns it by refreshing from B (and B proved it holds its key).
    let (s, _) = api(
        &b,
        "POST",
        "/trust/vouch",
        &tb,
        Some(json!({ "key": ckey, "name": "C", "days": 30 })),
    )
    .await;
    assert_eq!(s, 200);
    let (_, check) = api(&a, "GET", &format!("/trust/check?key={ckey}"), &ta, None).await;
    assert_eq!(check["verdict"], "unknown", "not before the refresh");
    let (s, rep) = api(&a, "POST", "/trust/refresh", &ta, None).await;
    assert_eq!(s, 200);
    assert_eq!(rep["servers"][0]["ok"], true, "{rep}");
    let (_, check) = api(&a, "GET", &format!("/trust/check?key={ckey}"), &ta, None).await;
    assert_eq!(check["verdict"], "trusted", "{check}");
    assert_eq!(check["path"].as_array().unwrap().len(), 2);

    // A fake server nobody vouched for stays unknown, however it presents itself.
    let (_, check) = api(&a, "GET", &format!("/trust/check?key={fkey}"), &ta, None).await;
    assert_eq!(check["verdict"], "unknown");

    // B is told C was hacked and revokes its vouch; the next refresh ends A's trust in C.
    let (s, _) = api(
        &b,
        "POST",
        "/trust/revoke",
        &tb,
        Some(json!({ "key": ckey, "reason": "was hacked" })),
    )
    .await;
    assert_eq!(s, 200);
    let (_, rep) = api(&a, "POST", "/trust/refresh", &ta, None).await;
    assert_eq!(rep["servers"][0]["ok"], true);
    let (_, check) = api(&a, "GET", &format!("/trust/check?key={ckey}"), &ta, None).await;
    assert_eq!(check["verdict"], "revoked", "{check}");
    assert_eq!(check["reason"], "was hacked");

    // The trust list is public for each server (its own statements only) and shown in the panel.
    let (s, list) = http(b.addr, "GET", "/trust", None, None).await;
    assert_eq!(s, 200);
    assert_eq!(list["issuer"], bkey);
    let (_, view) = api(&a, "GET", "/trust", &ta, None).await;
    assert_eq!(view["trusted"][0]["name"], "B");

    // Removing a trusted server takes everything that came through it with it.
    let (s, _) = api(&a, "DELETE", &format!("/trust/servers/{bkey}"), &ta, None).await;
    assert_eq!(s, 200);
    let (_, check) = api(&a, "GET", &format!("/trust/check?key={bkey}"), &ta, None).await;
    assert_eq!(check["verdict"], "unknown");

    // Without the admin token, nothing.
    let (s, _) = http(
        a.admin_addr().unwrap(),
        "GET",
        "/admin/api/trust",
        None,
        None,
    )
    .await;
    assert_eq!(s, 401);
    for r in [a, b, c, fake] {
        r.stop().await;
    }
}

#[tokio::test]
async fn an_imposter_at_a_trusted_address_is_not_believed() {
    let (a, _da, ta) = boot().await;
    let (real, _dr, _) = boot().await;
    let (imposter, _di, _) = boot().await;
    let (rkey, rfp) = identity(&real).await;
    // The operator added the real server's key, but the address now answers with the imposter.
    let url = format!("http://{}", imposter.addr);
    let (s, _) = api(
        &a,
        "POST",
        "/trust/servers",
        &ta,
        Some(json!({ "key": rkey, "name": "Real", "url": url, "fingerprint": rfp })),
    )
    .await;
    assert_eq!(s, 200);
    let (_, rep) = api(&a, "POST", "/trust/refresh", &ta, None).await;
    assert_eq!(rep["servers"][0]["ok"], false);
    assert!(
        rep["servers"][0]["message"]
            .as_str()
            .unwrap()
            .contains("did not prove"),
        "{rep}"
    );
    for r in [a, real, imposter] {
        r.stop().await;
    }
}

/// What the apps do: read the server's key over HTTP, send a fresh challenge, and check the answer with the app's own (different)
/// Rust verifier. An imposter that shows the key but signs with another one fails it.
#[tokio::test]
async fn the_apps_verifier_accepts_what_a_real_server_answers_over_http_and_refuses_an_imposter() {
    use privcord_crypto::server_identity::{fingerprint, verify_proof};
    let (real, _d1, _) = boot().await;
    let (imposter, _d2, _) = boot().await;
    let (key, fp) = identity(&real).await;
    assert_eq!(
        fingerprint(&key),
        fp,
        "the app computes the same fingerprint the server shows"
    );
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).unwrap();
    let nonce = privcord_server::nostr::event::hex(&raw);
    let (s, p) = http(
        real.addr,
        "GET",
        &format!("/identity/prove?nonce={nonce}"),
        None,
        None,
    )
    .await;
    assert_eq!(s, 200);
    assert_eq!(p["key"], key);
    assert!(
        verify_proof(&key, &nonce, p["sig"].as_str().unwrap()),
        "the app accepts the real server"
    );
    // The imposter answers the same challenge with its own key: the app, which pinned the real key, refuses it.
    let (_, q) = http(
        imposter.addr,
        "GET",
        &format!("/identity/prove?nonce={nonce}"),
        None,
        None,
    )
    .await;
    assert!(
        !verify_proof(&key, &nonce, q["sig"].as_str().unwrap()),
        "an imposter cannot answer for the real key"
    );
    for r in [real, imposter] {
        r.stop().await;
    }
}

#[tokio::test]
async fn pinned_node_capabilities_verify_across_two_independent_servers() {
    use privcord_server::node::{inspect, SignedCapabilities};

    let (a, _a_dir, _) = boot().await;
    let b_dir = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.server.listen = "127.0.0.1:0".into();
    cfg.server.data_dir = b_dir.path().into();
    cfg.server.access_tokens = vec!["fixture-token".into()];
    cfg.relay.enabled = true;
    cfg.relay.store_and_forward = true;
    cfg.turn.enabled = false;
    let b = start(cfg).await.unwrap();
    let (key_a, _) = identity(&a).await;
    let (key_b, _) = identity(&b).await;
    assert_ne!(key_a, key_b);

    let first = inspect(&format!("http://{}", a.addr), &key_a)
        .await
        .unwrap();
    let second = inspect(&format!("http://{}", b.addr), &key_b)
        .await
        .unwrap();
    assert!(first.capabilities.relay && !first.capabilities.mailbox);
    assert!(second.capabilities.relay && second.capabilities.mailbox);
    assert!(second.capabilities.requires_token && !second.capabilities.turn);
    let base = format!("http://{}", b.addr);
    let pin = key_b.to_ascii_uppercase();
    let cli = tokio::task::spawn_blocking(move || {
        std::process::Command::new(env!("CARGO_BIN_EXE_privcord-server"))
            .args(["inspect-node", &base, "--key", &pin])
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
    let cli_reply: SignedCapabilities = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli_reply.capabilities, second.capabilities);
    assert_ne!(first.nonce, second.nonce);
    assert!(inspect(&format!("http://{}", b.addr), &key_a)
        .await
        .is_err());

    let nonce = "0123456789abcdef";
    let path = format!("/identity/capabilities?nonce={nonce}");
    let (status, body) = http(b.addr, "GET", &path, None, None).await;
    assert_eq!(status, 200);
    assert!(!body.to_string().contains("fixture-token"));
    let signed: SignedCapabilities = serde_json::from_value(body).unwrap();
    assert!(signed.verify(&key_b, nonce));
    assert!(!signed.verify_for_network(&key_b, nonce, Some("orchard")));
    assert!(
        !privcord_crypto::server_identity::verify_private_capabilities(
            &key_b,
            nonce,
            "orchard",
            &serde_json::to_string(&signed).unwrap(),
        )
    );
    let app_verify = |reply: &SignedCapabilities| {
        privcord_crypto::server_identity::verify_capabilities(
            &key_b,
            nonce,
            &serde_json::to_string(reply).unwrap(),
        )
    };
    assert!(app_verify(&signed));
    assert!(!signed.verify(&key_b, "fedcba9876543210"));

    let mut modified = signed.clone();
    modified.capabilities.turn = !modified.capabilities.turn;
    assert!(!modified.verify(&key_b, nonce));
    assert!(!app_verify(&modified));
    modified = signed.clone();
    modified.version += 1;
    assert!(!modified.verify(&key_b, nonce));
    let (status, _) = http(b.addr, "GET", "/identity/capabilities?nonce=no", None, None).await;
    assert_eq!(status, 400);
    let (status, about) = http(b.addr, "GET", "/.well-known/privcord-server", None, None).await;
    assert_eq!(status, 200);
    assert_eq!(about["relay"]["store_and_forward"], true);

    a.stop().await;
    b.stop().await;
}
