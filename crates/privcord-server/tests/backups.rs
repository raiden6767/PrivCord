//! Scheduled backups, through real sockets: a folder destination with retention, an S3-compatible destination (a fake that checks
//! every signature and payload hash), restoring what was delivered, and backing up a disk-backed Nostr store while it runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use futures_util::SinkExt;
use k256::schnorr::SigningKey;
use privcord_server::nostr::event::hex;
use privcord_server::{config::Config, start, Running};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};

async fn http(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n");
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

async fn boot(tweak: impl FnOnce(&mut Config)) -> (Running, tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Config::default();
    c.server.listen = "127.0.0.1:0".into();
    c.server.data_dir = dir.path().into();
    c.admin.enabled = true;
    c.admin.listen = "127.0.0.1:0".into();
    tweak(&mut c);
    let r = start(c).await.unwrap();
    let code = r.admin_setup_code().unwrap().to_owned();
    let mut s = tokio::net::TcpStream::connect(r.admin_addr().unwrap())
        .await
        .unwrap();
    let body = json!({ "code": code }).to_string();
    s.write_all(format!("POST /admin/api/setup HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).await.unwrap();
    let j: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
    (r, dir, j["token"].as_str().unwrap().to_owned())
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
        token,
        body,
    )
    .await
}

async fn wait_for_run(r: &Running, token: &str, after: i64) -> Value {
    for _ in 0..300 {
        let (_, v) = api(r, "GET", "/backups", token, None).await;
        if v["running"] == false && v["last"]["at"].as_i64().unwrap_or(0) > after {
            return v["last"].clone();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the backup never finished");
}

// ---- a fake S3 that checks signatures ----

type Objects = Arc<Mutex<BTreeMap<String, Vec<u8>>>>;

const ACCESS: &str = "AKIATESTACCESSKEY";
const SECRET: &str = "test/secret+key/for/signing";

async fn fake_s3() -> (String, Objects) {
    let objects: Objects = Arc::default();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let o = objects.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let o = o.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = vec![0u8; 65536];
                let (head, mut body) = loop {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break (
                            String::from_utf8_lossy(&raw[..p]).into_owned(),
                            raw[p + 4..].to_vec(),
                        );
                    }
                };
                let mut lines = head.lines();
                let first = lines.next().unwrap().to_owned();
                let hdr = |name: &str| {
                    lines
                        .clone()
                        .find_map(|l| {
                            l.split_once(':')
                                .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                                .map(|(_, v)| v.trim().to_owned())
                        })
                        .unwrap_or_default()
                };
                let len: usize = hdr("content-length").parse().unwrap_or(0);
                while body.len() < len {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&buf[..n]);
                }
                let mut parts = first.split_whitespace();
                let (method, target) = (parts.next().unwrap(), parts.next().unwrap());
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                // Is the signature right, for exactly this request and this body?
                let t = privcord_server::s3::Target {
                    endpoint: String::new(),
                    region: "test-1".into(),
                    bucket: "bk".into(),
                    access_key: ACCESS.into(),
                    secret_key: SECRET.into(),
                    prefix: String::new(),
                };
                let hash = hdr("x-amz-content-sha256");
                let q: Vec<(String, String)> = query
                    .split('&')
                    .filter(|p| !p.is_empty())
                    .map(|p| {
                        let (k, v) = p.split_once('=').unwrap_or((p, ""));
                        (pct_decode(k), pct_decode(v))
                    })
                    .collect();
                let headers = vec![
                    ("host".to_owned(), hdr("host")),
                    ("x-amz-content-sha256".to_owned(), hash.clone()),
                    ("x-amz-date".to_owned(), hdr("x-amz-date")),
                ];
                let want = privcord_server::s3::authorization(
                    method,
                    &pct_decode(path),
                    &q,
                    &headers,
                    &hash,
                    &t,
                    &hdr("x-amz-date"),
                );
                let signed_ok =
                    want == hdr("authorization") && hash == hex(&Sha256::digest(&body[..len]));
                let reply = |code: u16, text: &str, body: Vec<u8>| {
                    let mut r = format!(
                        "HTTP/1.1 {code} {text}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .into_bytes();
                    r.extend_from_slice(&body);
                    r
                };
                let out = if !signed_ok {
                    reply(
                        403,
                        "Forbidden",
                        b"<Error><Code>SignatureDoesNotMatch</Code></Error>".to_vec(),
                    )
                } else if method == "PUT" {
                    o.lock()
                        .unwrap()
                        .insert(pct_decode(path), body[..len].to_vec());
                    reply(200, "OK", Vec::new())
                } else if method == "DELETE" {
                    o.lock().unwrap().remove(&pct_decode(path));
                    reply(204, "No Content", Vec::new())
                } else {
                    let prefix = q
                        .iter()
                        .find(|(k, _)| k == "prefix")
                        .map(|(_, v)| v.clone())
                        .unwrap_or_default();
                    let offset: usize = q
                        .iter()
                        .find(|(k, _)| k == "continuation-token")
                        .and_then(|(_, v)| v.strip_prefix("page&=")?.parse().ok())
                        .unwrap_or(0);
                    let mut matching: Vec<_> = o
                        .lock()
                        .unwrap()
                        .keys()
                        .filter_map(|k| k.strip_prefix("/bk/"))
                        .filter(|k| k.starts_with(&prefix))
                        .map(str::to_owned)
                        .collect();
                    matching.sort();
                    let keys: String = matching
                        .iter()
                        .skip(offset)
                        .take(1)
                        .map(|k| format!("<Contents><Key>{k}</Key></Contents>"))
                        .collect();
                    let next = if offset + 1 < matching.len() {
                        format!("<IsTruncated>true</IsTruncated><NextContinuationToken>page&amp;={}</NextContinuationToken>", offset + 1)
                    } else {
                        "<IsTruncated>false</IsTruncated>".into()
                    };
                    reply(
                        200,
                        "OK",
                        format!("<ListBucketResult>{keys}{next}</ListBucketResult>").into_bytes(),
                    )
                };
                let _ = s.write_all(&out).await;
            });
        }
    });
    (format!("http://{addr}"), objects)
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

// ---- tests ----

#[tokio::test]
async fn offline_maintenance_refuses_a_running_relay_without_a_database() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let active = dir.path().join("active");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("marker"), b"old").unwrap();
    let archive = dir.path().join("saved.pcb");
    privcord_server::backup::create(&source, None, &archive, None).unwrap();

    let mut cfg = privcord_server::config::Config::default();
    cfg.server.listen = "127.0.0.1:0".into();
    cfg.server.data_dir = active.clone();
    cfg.relay.store_and_forward = false;
    let running = privcord_server::start(cfg.clone()).await.unwrap();

    let attempt = dir.path().join("concurrent.pcb");
    let error = privcord_server::backup::create(&active, None, &attempt, None).unwrap_err();
    assert!(error.contains("already in use"), "{error}");
    assert!(!attempt.exists());
    let error = privcord_server::backup::restore(&archive, &active, None, true).unwrap_err();
    assert!(error.contains("already in use"), "{error}");
    running.stop().await;
    privcord_server::backup::restore(&archive, &active, None, true).unwrap();
    assert_eq!(std::fs::read(active.join("marker")).unwrap(), b"old");
    privcord_server::start(cfg).await.unwrap().stop().await;
}

#[tokio::test]
async fn a_folder_destination_gets_encrypted_verified_backups_and_old_ones_are_pruned() {
    let (r, _d, tok) = boot(|_| {}).await;
    let usb = tempfile::tempdir().unwrap();
    // Not before there is somewhere to put it.
    let (s, _) = api(
        &r,
        "PUT",
        "/backups",
        &tok,
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(s, 400);
    // A folder inside the data folder, or a relative one, is refused.
    let (s, _) = api(
        &r,
        "POST",
        "/backups/targets",
        &tok,
        Some(json!({ "kind": "folder", "name": "bad", "path": "relative" })),
    )
    .await;
    assert_eq!(s, 400);
    let (s, _) = api(
        &r,
        "POST",
        "/backups/targets",
        &tok,
        Some(
            json!({ "kind": "folder", "name": "USB drive", "path": usb.path().to_str().unwrap() }),
        ),
    )
    .await;
    assert_eq!(s, 200);
    let (s, on) = api(
        &r,
        "PUT",
        "/backups",
        &tok,
        Some(json!({ "enabled": true, "keep": 2, "every_hours": 12 })),
    )
    .await;
    assert_eq!(s, 200, "{on}");
    let pass = on["passphrase_once"]
        .as_str()
        .expect("the passphrase is shown once")
        .to_owned();
    let (_, again) = api(&r, "GET", "/backups", &tok, None).await;
    assert!(again.get("passphrase_once").is_none(), "and never again");
    let mut last_at = 0;
    for _ in 0..4 {
        let (s, _) = api(&r, "POST", "/backups/run", &tok, None).await;
        assert_eq!(s, 202);
        let run = wait_for_run(&r, &tok, last_at).await;
        assert_eq!(run["ok"], true, "{run}");
        assert_eq!(run["results"][0]["ok"], true);
        last_at = run["at"].as_i64().unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    let mut names: Vec<String> = std::fs::read_dir(usb.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names.len(), 2, "only the newest two are kept: {names:?}");
    // What was delivered is encrypted, and restores with the passphrase (and only with it).
    let archive = usb.path().join(names.last().unwrap());
    let bytes = std::fs::read(&archive).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains("privcord"),
        "the file names are not readable in it"
    );
    let into = tempfile::tempdir().unwrap();
    let target = into.path().join("restored");
    assert!(
        privcord_server::backup::restore(&archive, &target, Some("wrong-passphrase"), false)
            .is_err()
    );
    let (sum, _) = privcord_server::backup::restore(&archive, &target, Some(&pass), false).unwrap();
    assert!(sum.files >= 2);
    assert!(
        target.join("identity.key").exists(),
        "the server's identity is in the backup"
    );
    assert!(
        !target.join("backup-plan.json").exists(),
        "the plan (passphrase, cloud keys) is never in a backup"
    );
    // The panel and the health marker know.
    let (_, view) = api(&r, "GET", "/backups", &tok, None).await;
    assert_eq!(view["last"]["ok"], true);
    assert!(view["targets"][0]["detail"]
        .as_str()
        .unwrap()
        .contains(usb.path().to_str().unwrap()));
    assert!(privcord_server::health::last_backup(_d.path()).is_some());
    r.stop().await;
}

#[tokio::test]
async fn an_s3_destination_is_tested_before_it_is_accepted_and_receives_signed_uploads() {
    let (url, objects) = fake_s3().await;
    let (r, _d, tok) = boot(|_| {}).await;
    let good = |secret: &str| json!({ "kind": "s3", "name": "Cloud", "endpoint": url, "region": "test-1", "bucket": "bk", "access_key": ACCESS, "secret_key": secret, "prefix": "pc" });
    // A wrong secret is found when it is added, with the storage's own reason.
    let (s, e) = api(
        &r,
        "POST",
        "/backups/targets",
        &tok,
        Some(good("not-the-secret")),
    )
    .await;
    assert_eq!(s, 400);
    assert!(
        e["error"].as_str().unwrap().contains("refused the keys"),
        "{e}"
    );
    assert!(
        objects.lock().unwrap().is_empty(),
        "the test object was removed again / never stored"
    );
    let (s, view) = api(&r, "POST", "/backups/targets", &tok, Some(good(SECRET))).await;
    assert_eq!(s, 200, "{view}");
    assert!(
        !view.to_string().contains(SECRET),
        "the secret is never shown again"
    );
    let (_, on) = api(
        &r,
        "PUT",
        "/backups",
        &tok,
        Some(json!({ "enabled": true, "keep": 2 })),
    )
    .await;
    assert!(on["passphrase_once"].is_string());
    let mut last_at = 0;
    for _ in 0..3 {
        api(&r, "POST", "/backups/run", &tok, None).await;
        let run = wait_for_run(&r, &tok, last_at).await;
        assert_eq!(run["ok"], true, "{run}");
        last_at = run["at"].as_i64().unwrap();
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    let keys: Vec<String> = objects.lock().unwrap().keys().cloned().collect();
    assert_eq!(keys.len(), 2, "the oldest was deleted: {keys:?}");
    assert!(keys
        .iter()
        .all(|k| k.starts_with("/bk/pc/privcord-backup-") && k.ends_with(".pcb")));
    r.stop().await;
}

#[tokio::test]
async fn a_backup_taken_while_nostr_is_busy_restores_with_the_events() {
    let (r, d, tok) = boot(|c| {
        c.nostr.enabled = true;
        c.nostr.backend = "disk".into();
        c.nostr.events_per_minute_per_ip = 0;
    })
    .await;
    let usb = tempfile::tempdir().unwrap();
    api(
        &r,
        "POST",
        "/backups/targets",
        &tok,
        Some(json!({ "kind": "folder", "name": "disk", "path": usb.path().to_str().unwrap() })),
    )
    .await;
    let (_, on) = api(
        &r,
        "PUT",
        "/backups",
        &tok,
        Some(json!({ "enabled": true })),
    )
    .await;
    let pass = on["passphrase_once"].as_str().unwrap().to_owned();
    let (mut ws, _) = connect_async(format!("ws://{}", r.addr)).await.unwrap();
    let key = loop {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).unwrap();
        if let Ok(k) = SigningKey::from_bytes(&k256::FieldBytes::from(b)) {
            break k;
        }
    };
    let publish = |i: usize| {
        let pubkey = hex(&key.verifying_key().to_bytes());
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let content = format!("note {i}");
        let id: [u8; 32] = Sha256::digest(
            json!([0, pubkey, created, 1, Vec::<Vec<String>>::new(), content])
                .to_string()
                .as_bytes(),
        )
        .into();
        let mut aux = [0u8; 32];
        getrandom::fill(&mut aux).unwrap();
        let sig = key.sign_raw(&id, &aux).unwrap();
        json!(["EVENT", { "id": hex(&id), "pubkey": pubkey, "created_at": created, "kind": 1, "tags": [], "content": content, "sig": hex(&sig.to_bytes()) }]).to_string()
    };
    for i in 0..40 {
        ws.send(Message::Text(publish(i).into())).await.unwrap();
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    // The backup runs while more events keep arriving.
    api(&r, "POST", "/backups/run", &tok, None).await;
    for i in 40..80 {
        ws.send(Message::Text(publish(i).into())).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let run = wait_for_run(&r, &tok, 0).await;
    assert_eq!(run["ok"], true, "{run}");
    let archive = std::fs::read_dir(usb.path())
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().ends_with(".pcb"))
        .unwrap()
        .path();
    let into = tempfile::tempdir().unwrap();
    let target = into.path().join("restored");
    privcord_server::backup::restore(&archive, &target, Some(&pass), false).unwrap();
    // The event database in the backup opens cleanly and holds the events that were there when it was taken (at least the first 40).
    let store = privcord_server::nostr::store::Store::open_disk(
        &target,
        1 << 30,
        Arc::new(privcord_server::record::Codec::plain()),
    )
    .unwrap();
    let held = match &store {
        privcord_server::nostr::store::Store::Disk(s) => s.len(),
        privcord_server::nostr::store::Store::Memory(_) => 0,
    };
    assert!(
        (40..=80).contains(&held),
        "the restored database holds {held} events"
    );
    drop(store);
    let _ = d;
    r.stop().await;
}
