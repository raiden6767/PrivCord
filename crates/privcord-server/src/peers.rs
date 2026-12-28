//! Talking to other servers about trust: a small HTTP(S) GET, and the refresh that pulls each trusted server's own statements.
//!
//! What is fetched is public and proves itself (see `identity`), so the transport is not what is trusted: a server's answer is
//! used only if it signs a fresh challenge with the key the operator verified. https uses the system's certificate roots.

use crate::identity::{verify_proof, Revocation, Vouch};
use crate::net::{now_ms, App};
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const MAX_BODY: usize = 512 * 1024;
const TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) fn tls_config() -> Option<Arc<rustls::ClientConfig>> {
    static CFG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        for c in rustls_native_certs::load_native_certs().certs {
            let _ = roots.add(c);
        }
        let b = rustls::ClientConfig::builder_with_provider(Arc::new(crate::tls::ring_provider()))
            .with_safe_default_protocol_versions()
            .ok()?;
        Some(Arc::new(
            b.with_root_certificates(roots).with_no_client_auth(),
        ))
    })
    .clone()
}

fn split(url: &str) -> Result<(bool, String, u16, String), String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("the address must start with http:// or https://".into());
    };
    let (hostport, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
    if hostport.is_empty()
        || hostport.contains(['@', ' ', '\\', '\r', '\n', '\t'])
        || path.contains([' ', '\r', '\n'])
    {
        return Err("that address does not look right".into());
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => (
            h.trim_matches(['[', ']']).to_owned(),
            p.parse::<u16>().map_err(|_| "bad port".to_owned())?,
        ),
        _ => (hostport.to_owned(), if tls { 443 } else { 80 }),
    };
    Ok((tls, host, port, format!("/{path}")))
}

/// GET `url`, answer body if the status is 200.
pub async fn get(url: &str) -> Result<Vec<u8>, String> {
    fetch(url, MAX_BODY, TIMEOUT).await
}

/// Retrieve a bounded capability response from exactly the configured address.
pub(crate) async fn get_capabilities(url: &str) -> Result<Vec<u8>, String> {
    match fetch_once(url, 4096, TIMEOUT).await? {
        Answer::Body(body) => Ok(body),
        Answer::Redirect(_) => {
            Err("the capability endpoint redirected; check the configured address".into())
        }
    }
}

/// GET with a larger body and more time (a program download), following up to five redirects (a release file is served from
/// another host). A redirect to plain http from https is refused.
pub async fn fetch(url: &str, max_body: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    let mut url = url.to_owned();
    for _ in 0..6 {
        match fetch_once(&url, max_body, timeout).await? {
            Answer::Body(b) => return Ok(b),
            Answer::Redirect(to) => {
                let next = if to.starts_with("http://") || to.starts_with("https://") {
                    to
                } else {
                    let (tls, host, port, _) = split(&url)?;
                    format!("{}://{host}:{port}{to}", if tls { "https" } else { "http" })
                };
                if url.starts_with("https://") && !next.starts_with("https://") {
                    return Err(
                        "refused a redirect from a secure address to an insecure one".into(),
                    );
                }
                url = next;
            }
        }
    }
    Err("too many redirects".into())
}

enum Answer {
    Body(Vec<u8>),
    Redirect(String),
}

async fn fetch_once(url: &str, max_body: usize, timeout: Duration) -> Result<Answer, String> {
    let (tls, host, port, path) = split(url)?;
    let work = async {
        let tcp = tokio::net::TcpStream::connect((host.as_str(), port))
            .await
            .map_err(|e| format!("could not connect to {host}:{port}: {e}"))?;
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\nUser-Agent: privcord-server\r\nAccept: */*\r\n\r\n"
        );
        let limit = max_body as u64 + 8192;
        let mut raw = Vec::new();
        if tls {
            let name = rustls::pki_types::ServerName::try_from(host.clone())
                .map_err(|_| "bad server name".to_owned())?;
            let cfg = tls_config().ok_or("secure connections are not available on this machine")?;
            let mut s = tokio_rustls::TlsConnector::from(cfg)
                .connect(name, tcp)
                .await
                .map_err(|e| format!("secure connection to {host} failed: {e}"))?;
            s.write_all(req.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
            let _ = s.take(limit).read_to_end(&mut raw).await;
        } else {
            let mut s = tcp;
            s.write_all(req.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
            let _ = s.take(limit).read_to_end(&mut raw).await;
        }
        Ok::<_, String>(raw)
    };
    let raw = tokio::time::timeout(timeout, work)
        .await
        .map_err(|_| format!("{host} did not answer in time"))??;
    if let Some(to) = redirect_target(&raw) {
        return Ok(Answer::Redirect(to));
    }
    parse_response(&raw, max_body).map(Answer::Body)
}

/// The `Location` of a 301, 302, 303, 307 or 308 answer.
fn redirect_target(raw: &[u8]) -> Option<String> {
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(raw.get(..end)?).into_owned();
    let status = head.split_whitespace().nth(1)?;
    if !matches!(status, "301" | "302" | "303" | "307" | "308") {
        return None;
    }
    head.lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("location")
                .then(|| v.trim().to_owned())
        })
        .filter(|v| !v.is_empty() && !v.contains(['\r', '\n', ' ']))
}

fn parse_response(raw: &[u8], max_body: usize) -> Result<Vec<u8>, String> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("not an HTTP answer")?;
    let head = String::from_utf8_lossy(raw.get(..end).unwrap_or_default()).to_lowercase();
    let body = raw.get(end + 4..).unwrap_or_default();
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        return Err(format!("the server answered {status}"));
    }
    let body = if head.contains("transfer-encoding: chunked") {
        dechunk(body, max_body)?
    } else {
        body.to_vec()
    };
    if body.len() > max_body {
        return Err("the answer is too big".into());
    }
    Ok(body)
}

pub(crate) fn dechunk(mut b: &[u8], max_body: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n").ok_or("bad chunk")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(b.get(..eol).unwrap_or_default())
                .map_err(|_| "bad chunk")?
                .split(';')
                .next()
                .unwrap_or("")
                .trim(),
            16,
        )
        .map_err(|_| "bad chunk")?;
        b = b.get(eol + 2..).ok_or("bad chunk")?;
        if size == 0 {
            return Ok(out);
        }
        out.extend_from_slice(b.get(..size).ok_or("bad chunk")?);
        b = b.get(size + 2..).ok_or("bad chunk")?;
        if out.len() > max_body {
            return Err("the answer is too big".into());
        }
    }
}

fn base(url: &str) -> &str {
    url.trim_end_matches('/')
}

/// What was learned about one trusted server in a refresh.
#[derive(Debug, Clone)]
pub struct Report {
    pub key: String,
    pub name: String,
    pub ok: bool,
    pub message: String,
}

/// Fetches the statements of one server whose key the operator verified, after it proves it holds that key.
pub async fn pull(app: &App, key: &str, url: &str) -> Result<(usize, usize), String> {
    let mut nonce = [0u8; 16];
    crate::fsutil::random(&mut nonce);
    let nonce = crate::nostr::event::hex(&nonce);
    let proof: Value =
        serde_json::from_slice(&get(&format!("{}/identity/prove?nonce={nonce}", base(url))).await?)
            .map_err(|_| "its identity answer is not understood".to_owned())?;
    let sig = proof.get("sig").and_then(Value::as_str).unwrap_or("");
    if proof.get("key").and_then(Value::as_str) != Some(key) || !verify_proof(key, &nonce, sig) {
        return Err(
            "it did not prove it holds the key you verified: this may not be that server".into(),
        );
    }
    let list: Value = serde_json::from_slice(&get(&format!("{}/trust", base(url))).await?)
        .map_err(|_| "its trust list is not understood".to_owned())?;
    if list.get("issuer").and_then(Value::as_str) != Some(key) {
        return Err("its trust list is for another key".into());
    }
    let vouches: Vec<Vouch> =
        serde_json::from_value(list.get("vouches").cloned().unwrap_or_default())
            .map_err(|_| "its vouches are not understood".to_owned())?;
    let revocations: Vec<Revocation> =
        serde_json::from_value(list.get("revocations").cloned().unwrap_or_default())
            .map_err(|_| "its revocations are not understood".to_owned())?;
    let now = now_ms() / 1000;
    app.trust_edit(|t| {
        let mut v = 0;
        let mut r = 0;
        // Only statements this server itself signed are taken from it: what others say, they say themselves.
        for x in vouches.into_iter().take(1000).filter(|x| x.issuer == key) {
            v += usize::from(t.accept_vouch(x, now));
        }
        for x in revocations
            .into_iter()
            .take(1000)
            .filter(|x| x.issuer == key)
        {
            r += usize::from(t.accept_revocation(x));
        }
        t.forget_expired(now);
        Ok((v, r))
    })
}

/// Refreshes every trusted server that has an address.
pub async fn refresh(app: &App) -> Vec<Report> {
    let roots = app.trust_view(|t| t.roots.clone());
    let mut out = Vec::new();
    for r in roots {
        if r.url.is_empty() {
            continue;
        }
        let (ok, message) = match pull(app, &r.key, &r.url).await {
            Ok((v, x)) => (true, format!("{v} vouches and {x} revocations seen")),
            Err(e) => (false, e),
        };
        out.push(Report {
            key: r.key,
            name: r.name,
            ok,
            message,
        });
    }
    out
}

/// Keeps the trust list fresh while the server runs: soon after the start, then every six hours (a revocation should not
/// wait long to be noticed).
pub fn keep_fresh(app: Arc<App>, mut stop: tokio::sync::watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut wait = Duration::from_secs(60);
        loop {
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stop.changed() => return,
            }
            for r in refresh(&app).await {
                if !r.ok {
                    log::warn!(
                        "trust: {} ({}): {}",
                        r.name,
                        crate::identity::fingerprint(&r.key),
                        r.message
                    );
                }
            }
            wait = Duration::from_secs(6 * 3600);
        }
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_split_and_junk_refused() {
        assert_eq!(
            split("http://a.example:8787/x/y").unwrap(),
            (false, "a.example".into(), 8787, "/x/y".into())
        );
        assert_eq!(
            split("https://a.example").unwrap(),
            (true, "a.example".into(), 443, "/".into())
        );
        assert!(split("ftp://a").is_err());
        assert!(split("http://user@a/").is_err());
        assert!(split("http://").is_err());
        assert!(split("http://a.example\r\nX-Evil: 1/").is_err());
    }

    #[test]
    fn redirects_are_read() {
        assert_eq!(
            redirect_target(b"HTTP/1.1 302 Found\r\nLocation: https://x.example/f\r\n\r\n")
                .as_deref(),
            Some("https://x.example/f")
        );
        assert_eq!(
            redirect_target(b"HTTP/1.1 200 OK\r\nLocation: /f\r\n\r\n"),
            None
        );
        assert_eq!(redirect_target(b"HTTP/1.1 302 Found\r\n\r\n"), None);
    }

    #[test]
    fn answers_are_read_even_when_chunked() {
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nhi", MAX_BODY).unwrap(),
            b"hi"
        );
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n2\r\nhi\r\n3\r\nyou\r\n0\r\n\r\n", MAX_BODY).unwrap(),
            b"hiyou"
        );
        assert!(parse_response(b"HTTP/1.1 404 Not Found\r\n\r\n", MAX_BODY).is_err());
        assert!(parse_response(b"nonsense", MAX_BODY).is_err());
    }
}
