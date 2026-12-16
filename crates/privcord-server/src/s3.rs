//! A small client for S3-compatible storage (Amazon S3, Backblaze B2, Cloudflare R2, Wasabi, MinIO...): put a file, list names,
//! delete one. Requests are signed with AWS Signature Version 4. The addressing is path style (`https://endpoint/bucket/key`), which
//! all of those accept.
//!
//! What is put there is already encrypted by the backup (`backup.rs`), so the storage provider sees only an opaque file.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type HmacSha256 = Hmac<Sha256>;

const SERVICE: &str = "s3";
const MAX_REPLY: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Target {
    /// `https://s3.us-east-005.backblazeb2.com`, `https://<account>.r2.cloudflarestorage.com`, `http://192.168.1.5:9000`...
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    /// A folder inside the bucket, without slashes at the ends. May be empty.
    #[serde(default)]
    pub prefix: String,
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let Ok(mut m) = <HmacSha256 as KeyInit>::new_from_slice(key) else {
        return Vec::new();
    };
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn hex(b: &[u8]) -> String {
    crate::nostr::event::hex(b)
}

/// Percent-encodes everything but letters, digits and `-_.~` (and `/` when `keep_slash`), as the signing rules require.
fn encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The `Authorization` header for a request. `headers` are the ones to sign (lower-case names, trimmed values), and must include
/// `host`, `x-amz-content-sha256` and `x-amz-date`. `query` is `(name, value)` pairs, not yet encoded.
#[allow(clippy::too_many_arguments)]
pub fn authorization(
    method: &str,
    path: &str,
    query: &[(String, String)],
    headers: &[(String, String)],
    payload_hash: &str,
    t: &Target,
    amz_date: &str,
) -> String {
    let mut hs: Vec<(String, String)> = headers.to_vec();
    hs.sort();
    let signed = hs
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let canon_headers: String = hs.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let mut q: Vec<(String, String)> = query
        .iter()
        .map(|(k, v)| (encode(k, false), encode(v, false)))
        .collect();
    q.sort();
    let canon_query = q
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let canonical = format!(
        "{method}\n{}\n{canon_query}\n{canon_headers}\n{signed}\n{payload_hash}",
        encode(path, true)
    );
    let day = amz_date.get(..8).unwrap_or(amz_date);
    let scope = format!("{day}/{}/{SERVICE}/aws4_request", t.region);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        hex(&Sha256::digest(canonical.as_bytes()))
    );
    let k_date = hmac(format!("AWS4{}", t.secret_key).as_bytes(), day);
    let k_region = hmac(&k_date, &t.region);
    let k_service = hmac(&k_region, SERVICE);
    let k_signing = hmac(&k_service, "aws4_request");
    let sig = hex(&hmac(&k_signing, &to_sign));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope},SignedHeaders={signed},Signature={sig}",
        t.access_key
    )
}

/// `20130524T000000Z`: the time as the signing rules write it.
fn amz_time(secs: u64) -> String {
    let (date, _) = crate::health::civil(secs);
    let day = secs % 86_400;
    format!(
        "{}T{:02}{:02}{:02}Z",
        date.replace('-', ""),
        day / 3600,
        day % 3600 / 60,
        day % 60
    )
}

fn amz_now() -> String {
    amz_time(u64::try_from(crate::net::now_ms() / 1000).unwrap_or(0))
}

struct Url {
    tls: bool,
    host: String,
    port: u16,
    /// What goes in the Host header.
    host_header: String,
}

fn parse_endpoint(endpoint: &str) -> Result<Url, String> {
    let (tls, rest) = if let Some(r) = endpoint.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = endpoint.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(
            "the endpoint must start with https:// (or http:// for a machine on your own network)"
                .into(),
        );
    };
    let hostport = rest.trim_end_matches('/');
    if hostport.is_empty() || hostport.contains(['/', '@', ' ']) {
        return Err("the endpoint should be just a host, like https://s3.example.com".into());
    }
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => (h.to_owned(), p.parse().unwrap_or(0)),
        _ => (hostport.to_owned(), if tls { 443 } else { 80 }),
    };
    Ok(Url {
        tls,
        host,
        port,
        host_header: hostport.to_owned(),
    })
}

fn object_path(t: &Target, name: &str) -> String {
    if t.prefix.is_empty() {
        format!("/{}/{name}", t.bucket)
    } else {
        format!("/{}/{}/{name}", t.bucket, t.prefix)
    }
}

pub fn check_target(t: &Target) -> Result<(), String> {
    parse_endpoint(&t.endpoint)?;
    let ok = |s: &str| !s.is_empty() && s.len() <= 200 && !s.contains(['\r', '\n', ' ']);
    if !ok(&t.region) || !ok(&t.bucket) || !ok(&t.access_key) || !ok(&t.secret_key) {
        return Err("the region, bucket, access key and secret key are all needed".into());
    }
    if t.bucket.contains('/')
        || t.prefix.starts_with('/')
        || t.prefix.ends_with('/')
        || t.prefix.contains("..")
        || t.prefix.contains(['\r', '\n'])
    {
        return Err(
            "the bucket is a plain name; the folder inside it has no slash at either end".into(),
        );
    }
    Ok(())
}

/// One signed request. `body` is a file to send (streamed), or none. Returns (status, reply body).
async fn call(
    t: &Target,
    method: &str,
    path: &str,
    query: &[(String, String)],
    body: Option<&Path>,
) -> Result<(u16, Vec<u8>), String> {
    let url = parse_endpoint(&t.endpoint)?;
    let (payload_hash, len) = match body {
        Some(p) => {
            let mut f = tokio::fs::File::open(p)
                .await
                .map_err(|e| format!("cannot read {}: {e}", p.display()))?;
            let mut h = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            let mut n = 0u64;
            loop {
                let got = f.read(&mut buf).await.map_err(|e| e.to_string())?;
                if got == 0 {
                    break;
                }
                h.update(buf.get(..got).unwrap_or_default());
                n += got as u64;
            }
            (hex(&h.finalize()), n)
        }
        None => (hex(&Sha256::digest(b"")), 0),
    };
    let date = amz_now();
    let headers = vec![
        ("host".to_owned(), url.host_header.clone()),
        ("x-amz-content-sha256".to_owned(), payload_hash.clone()),
        ("x-amz-date".to_owned(), date.clone()),
    ];
    let auth = authorization(method, path, query, &headers, &payload_hash, t, &date);
    let q = if query.is_empty() {
        String::new()
    } else {
        let mut v: Vec<(String, String)> = query
            .iter()
            .map(|(k, v)| (encode(k, false), encode(v, false)))
            .collect();
        v.sort();
        format!(
            "?{}",
            v.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&")
        )
    };
    let head = format!(
        "{method} {}{q} HTTP/1.1\r\nHost: {}\r\nx-amz-date: {date}\r\nx-amz-content-sha256: {payload_hash}\r\nAuthorization: {auth}\r\nContent-Length: {len}\r\nConnection: close\r\nUser-Agent: privcord-server\r\n\r\n",
        encode(path, true),
        url.host_header
    );
    let work = async {
        let tcp = tokio::net::TcpStream::connect((url.host.as_str(), url.port))
            .await
            .map_err(|e| format!("could not connect to {}: {e}", url.host))?;
        let mut raw = Vec::new();
        if url.tls {
            let name = rustls::pki_types::ServerName::try_from(url.host.clone())
                .map_err(|_| "bad server name".to_owned())?;
            let cfg: Arc<rustls::ClientConfig> = crate::peers::tls_config()
                .ok_or("secure connections are not available on this machine")?;
            let mut s = tokio_rustls::TlsConnector::from(cfg)
                .connect(name, tcp)
                .await
                .map_err(|e| format!("secure connection to {} failed: {e}", url.host))?;
            exchange(&mut s, &head, body).await?;
            let _ = (&mut s).take(MAX_REPLY as u64).read_to_end(&mut raw).await;
        } else {
            let mut s = tcp;
            exchange(&mut s, &head, body).await?;
            let _ = (&mut s).take(MAX_REPLY as u64).read_to_end(&mut raw).await;
        }
        Ok::<_, String>(raw)
    };
    // A big file over a slow line takes long; the limit is generous but finite.
    let limit = Duration::from_secs(60 + len / (50 * 1024));
    let raw = tokio::time::timeout(limit, work)
        .await
        .map_err(|_| "the storage did not answer in time".to_owned())??;
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("the storage sent no answer")?;
    let head = String::from_utf8_lossy(raw.get(..end).unwrap_or_default()).to_lowercase();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = raw.get(end + 4..).unwrap_or_default();
    // S3 sends listings chunked: the chunk sizes would otherwise land in the middle of names and closing tags.
    let body = if head.contains("transfer-encoding: chunked") {
        crate::peers::dechunk(body, MAX_REPLY)?
    } else {
        body.to_vec()
    };
    Ok((status, body))
}

async fn exchange<S: tokio::io::AsyncWrite + Unpin>(
    s: &mut S,
    head: &str,
    body: Option<&Path>,
) -> Result<(), String> {
    s.write_all(head.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    if let Some(p) = body {
        let mut f = tokio::fs::File::open(p).await.map_err(|e| e.to_string())?;
        tokio::io::copy(&mut f, s)
            .await
            .map_err(|e| format!("sending the file failed: {e}"))?;
    }
    s.flush().await.map_err(|e| e.to_string())
}

fn explain(status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let code = text
        .split("<Code>")
        .nth(1)
        .and_then(|s| s.split("</Code>").next())
        .unwrap_or("");
    let why = match status {
        403 => "the storage refused the keys (wrong access key or secret, or no permission on this bucket)",
        404 => "that bucket was not found (check the bucket name and endpoint)",
        301 | 307 => "the bucket is in another region or endpoint",
        _ => "the storage refused the request",
    };
    if code.is_empty() {
        format!("{why} (answer {status})")
    } else {
        format!("{why} (answer {status}, {code})")
    }
}

pub async fn put_file(t: &Target, name: &str, file: &Path) -> Result<(), String> {
    let (s, b) = call(t, "PUT", &object_path(t, name), &[], Some(file)).await?;
    if (200..300).contains(&s) {
        Ok(())
    } else {
        Err(explain(s, &b))
    }
}

pub async fn delete(t: &Target, name: &str) -> Result<(), String> {
    let (s, b) = call(t, "DELETE", &object_path(t, name), &[], None).await?;
    if (200..300).contains(&s) || s == 404 {
        Ok(())
    } else {
        Err(explain(s, &b))
    }
}

fn xml_text(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Names (without the folder) of the objects in this target's folder that start with `starts`.
pub async fn list(t: &Target, starts: &str) -> Result<Vec<String>, String> {
    let folder = if t.prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", t.prefix)
    };
    let prefix = format!("{folder}{starts}");
    let path = format!("/{}", t.bucket);
    let mut query = vec![
        ("list-type".to_owned(), "2".to_owned()),
        ("max-keys".to_owned(), "100".to_owned()),
        ("prefix".to_owned(), prefix.clone()),
    ];
    let mut keys = Vec::new();
    let mut tokens = std::collections::HashSet::new();
    loop {
        let (status, body) = call(t, "GET", &path, &query, None).await?;
        if !(200..300).contains(&status) {
            return Err(explain(status, &body));
        }
        let text =
            std::str::from_utf8(&body).map_err(|e| format!("invalid storage listing: {e}"))?;
        if !text.contains("</ListBucketResult>") {
            return Err("the storage sent an incomplete listing".into());
        }
        keys.extend(
            text.split("<Key>")
                .skip(1)
                .filter_map(|entry| entry.split_once("</Key>"))
                .map(|(key, _)| xml_text(key))
                .filter(|key| key.starts_with(&prefix))
                .filter_map(|key| key.strip_prefix(&folder).map(str::to_owned)),
        );
        if !text.contains("<IsTruncated>true</IsTruncated>") {
            return Ok(keys);
        }
        let next = text
            .split_once("<NextContinuationToken>")
            .and_then(|(_, tail)| tail.split_once("</NextContinuationToken>"))
            .map(|(token, _)| xml_text(token))
            .filter(|token| !token.is_empty())
            .ok_or("the storage listing is missing its continuation token")?;
        if !tokens.insert(next.clone()) {
            return Err("the storage repeated a listing continuation token".into());
        }
        if let Some((_, token)) = query
            .iter_mut()
            .find(|(name, _)| name == "continuation-token")
        {
            *token = next;
        } else {
            query.push(("continuation-token".to_owned(), next));
        }
    }
}

/// Writes and removes a tiny object: shows that the keys, the bucket and the endpoint work, before a real backup depends on them.
pub async fn test(t: &Target) -> Result<(), String> {
    check_target(t)?;
    let dir = std::env::temp_dir();
    let mut r = [0u8; 6];
    crate::fsutil::random(&mut r);
    let file = dir.join(format!("privcord-s3-test-{}", hex(&r)));
    std::fs::write(&file, b"privcord backup test").map_err(|e| e.to_string())?;
    let name = format!("privcord-test-{}", hex(&r));
    let res = put_file(t, &name, &file).await;
    let _ = std::fs::remove_file(&file);
    res?;
    delete(t, &name).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example in Amazon's documentation for signing a GET Object request.
    #[test]
    fn signing_matches_amazons_published_example() {
        let t = Target {
            endpoint: "https://examplebucket.s3.amazonaws.com".into(),
            region: "us-east-1".into(),
            bucket: "examplebucket".into(),
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            prefix: String::new(),
        };
        let headers = vec![
            (
                "host".to_owned(),
                "examplebucket.s3.amazonaws.com".to_owned(),
            ),
            ("range".to_owned(), "bytes=0-9".to_owned()),
            (
                "x-amz-content-sha256".to_owned(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_owned(),
            ),
            ("x-amz-date".to_owned(), "20130524T000000Z".to_owned()),
        ];
        let a = authorization(
            "GET",
            "/test.txt",
            &[],
            &headers,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            &t,
            "20130524T000000Z",
        );
        assert!(
            a.ends_with(
                "Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
            ),
            "{a}"
        );
        assert!(a.contains("Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request"));
        assert!(a.contains("SignedHeaders=host;range;x-amz-content-sha256;x-amz-date"));
    }

    #[test]
    fn the_signing_time_is_written_with_its_seconds() {
        assert_eq!(amz_time(1_369_353_600), "20130524T000000Z");
        assert_eq!(
            amz_time(1_369_353_600 + 3 * 3600 + 25 * 60 + 9),
            "20130524T032509Z"
        );
    }

    #[test]
    fn names_are_encoded_the_way_signing_needs() {
        assert_eq!(encode("a b/c+d~e", true), "a%20b/c%2Bd~e");
        assert_eq!(encode("a/b", false), "a%2Fb");
    }

    #[test]
    fn a_target_is_checked_before_it_is_used() {
        let ok = Target {
            endpoint: "https://s3.example.com".into(),
            region: "eu".into(),
            bucket: "b".into(),
            access_key: "k".into(),
            secret_key: "s".into(),
            prefix: "privcord".into(),
        };
        assert!(check_target(&ok).is_ok());
        let mut bad = ok.clone();
        bad.endpoint = "ftp://x".into();
        assert!(check_target(&bad).is_err());
        bad = ok.clone();
        bad.prefix = "/x".into();
        assert!(check_target(&bad).is_err());
        bad = ok.clone();
        bad.bucket = "a/b".into();
        assert!(check_target(&bad).is_err());
        bad = ok;
        bad.secret_key = String::new();
        assert!(check_target(&bad).is_err());
    }

    #[tokio::test]
    #[allow(clippy::unwrap_used)]
    async fn a_chunked_listing_is_read_whole() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = s.read(&mut buf).await;
            // The chunk boundary falls inside a name, as it can on a real listing.
            let xml = "<ListBucketResult><Key>p/backup-1.enc</Key><Key>p/backup-2.enc</Key></ListBucketResult>";
            let (a, b) = xml.split_at(30);
            let reply = format!(
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n",
                a.len(),
                b.len()
            );
            s.write_all(reply.as_bytes()).await.unwrap();
        });
        let t = Target {
            endpoint: format!("http://127.0.0.1:{port}"),
            region: "eu".into(),
            bucket: "b".into(),
            access_key: "k".into(),
            secret_key: "s".into(),
            prefix: "p".into(),
        };
        assert_eq!(
            list(&t, "backup-").await.unwrap(),
            vec!["backup-1.enc".to_owned(), "backup-2.enc".to_owned()]
        );
    }
}
