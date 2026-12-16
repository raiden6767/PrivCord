//! NIP-98: HTTP authentication with a signed Nostr event. The request carries `Authorization: Nostr <base64 of the event>`; the
//! event (kind 27235) names the URL and method it is for, and, for a request with a body, the body's SHA-256, so it cannot be
//! replayed for another request. It is only good for a minute.

use super::event::{hex, Event, Id};
use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

const HTTP_AUTH_KIND: u64 = 27_235;
/// How far the event's time may be from ours, in seconds.
const WINDOW_SECS: i64 = 60;

/// Remembers the Authorization events already used, until they are too old to be accepted anyway. With a folder it also
/// keeps them on disk, so a signed request that was captured cannot be played again just because the server restarted
/// inside its window.
#[derive(Debug, Default)]
pub struct Seen {
    map: std::sync::Mutex<std::collections::HashMap<Id, i64>>,
    /// The open log, how many lines it holds, and where it lives (to rewrite it when it has grown).
    log: std::sync::Mutex<Option<(std::fs::File, usize, std::path::PathBuf)>>,
}

/// The log is rewritten from what is still remembered once it holds this many more lines than that.
const COMPACT_SLACK: usize = 1024;

/// Writes `map` as the whole log and opens it for appending.
fn rewrite(
    path: &std::path::Path,
    map: &std::collections::HashMap<Id, i64>,
) -> Option<(std::fs::File, usize, std::path::PathBuf)> {
    let body: String = map
        .iter()
        .map(|(id, at)| format!("{} {at}\n", hex(id)))
        .collect();
    crate::fsutil::write_private_atomic(path, body.as_bytes()).ok()?;
    let file = crate::fsutil::open_private_append(path).ok()?;
    Some((file, map.len(), path.to_owned()))
}

const SEEN_FILE: &str = "nip98-seen.log";

impl Seen {
    /// Remembers across restarts, in `dir`. What is older than the window is not read back (it could not be replayed
    /// anyway) and is left out of the rewritten file.
    pub fn persistent(dir: &std::path::Path, now: i64) -> Self {
        let path = dir.join(SEEN_FILE);
        let mut map = std::collections::HashMap::new();
        if let Ok(text) = std::fs::read_to_string(&path) {
            for line in text.lines() {
                let Some((id, at)) = line.split_once(' ') else {
                    continue;
                };
                if let (Some(id), Ok(at)) = (super::event::unhex::<32>(id), at.parse::<i64>()) {
                    if now - at <= 2 * WINDOW_SECS {
                        map.insert(id, at);
                    }
                }
            }
        }
        let file = rewrite(&path, &map);
        Self {
            map: std::sync::Mutex::new(map),
            log: std::sync::Mutex::new(file),
        }
    }

    /// False if this event was used before (the request is a replay). Entries older than the window are dropped.
    pub fn first_use(&self, id: Id, now: i64) -> bool {
        let fresh = {
            let mut m = self
                .map
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            m.retain(|_, at| now - *at <= 2 * WINDOW_SECS);
            m.insert(id, now).is_none()
        };
        if fresh {
            use std::io::Write;
            let mut log = self
                .log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some((f, lines, _)) = log.as_mut() {
                let _ = writeln!(f, "{} {now}", hex(&id));
                *lines += 1;
            }
            // Without this the file grew by a line per admin call until the next restart. Rewriting it from the map keeps
            // every id still inside its window, so replay protection across a restart is unchanged.
            let grown = log.as_ref().and_then(|(_, lines, path)| {
                let map = self
                    .map
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                (*lines > map.len() + COMPACT_SLACK).then(|| (path.clone(), map.clone()))
            });
            if let Some((path, map)) = grown {
                // On failure keep appending to the old file rather than lose the log.
                if let Some(fresh) = rewrite(&path, &map) {
                    *log = Some(fresh);
                }
            }
        }
        fresh
    }
}

/// The part of a URL that has to match: `host[:port]` (lower case) and the path with its query. The scheme is left out: a proxy
/// that ends TLS makes the server see `http` where the client signed `https`.
pub(crate) fn host_and_path(url: &str) -> Option<(String, String)> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let (host, path) = match rest.find('/') {
        Some(i) => (rest.get(..i)?, rest.get(i..)?),
        None => (rest, "/"),
    };
    (!host.is_empty()).then(|| (host.to_ascii_lowercase(), path.to_owned()))
}

/// Checks the `Authorization` header of a request. `hosts` are the names this server answers to (the host of
/// `nostr.relay_url` when set, else the request's `Host` header); `path` is the request's path and query. Returns who signed it and the event's id (the
/// caller remembers ids for a minute or two, so one signed request cannot be played again within its window).
pub fn verify(
    authorization: &str,
    method: &str,
    hosts: &[String],
    path: &str,
    body: &[u8],
    now: i64,
) -> Result<(Id, Id), &'static str> {
    let b64 = authorization
        .strip_prefix("Nostr ")
        .ok_or("the Authorization header must be: Nostr <base64 event>")?;
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .map_err(|_| "the Authorization event is not base64")?;
    let v: Value =
        serde_json::from_slice(&raw).map_err(|_| "the Authorization event is not JSON")?;
    // The id and the signature are checked here.
    let e = Event::parse(&v).map_err(|_| "the Authorization event is not a valid signed event")?;
    if e.kind != HTTP_AUTH_KIND {
        return Err("the Authorization event must be kind 27235");
    }
    if (e.created_at - now).abs() > WINDOW_SECS {
        return Err("the Authorization event is too old or too new (a minute either way)");
    }
    let tag = |name: &str| {
        e.tags
            .iter()
            .find(|t| t.first().is_some_and(|n| n == name))
            .and_then(|t| t.get(1))
    };
    if !tag("method").is_some_and(|m| m.eq_ignore_ascii_case(method)) {
        return Err("the Authorization event is for another HTTP method");
    }
    let (host, p) = tag("u")
        .and_then(|u| host_and_path(u))
        .ok_or("the Authorization event names no URL")?;
    if !hosts.iter().any(|h| h.eq_ignore_ascii_case(&host)) || p != path {
        return Err("the Authorization event is for another URL");
    }
    if !body.is_empty() {
        let want = hex(&Sha256::digest(body));
        if !tag("payload").is_some_and(|t| t.eq_ignore_ascii_case(&want)) {
            return Err("the Authorization event's payload tag does not match the body");
        }
    }
    Ok((e.pubkey, e.id))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_compared_by_host_and_path_not_scheme() {
        assert_eq!(
            host_and_path("https://Relay.Example.com:8443/a?b=1"),
            Some(("relay.example.com:8443".into(), "/a?b=1".into()))
        );
        assert_eq!(host_and_path("http://x"), Some(("x".into(), "/".into())));
        assert_eq!(host_and_path("https:///nope"), None);
    }

    #[test]
    fn a_captured_request_cannot_be_replayed_after_a_restart_inside_its_window() {
        let dir = tempfile::tempdir().unwrap();
        let first = Seen::persistent(dir.path(), 1_000);
        assert!(first.first_use([7; 32], 1_000));
        assert!(!first.first_use([7; 32], 1_001));
        drop(first);
        // The server restarts 30 seconds later: the same signed request is still refused.
        let after = Seen::persistent(dir.path(), 1_030);
        assert!(!after.first_use([7; 32], 1_031), "replay after a restart");
        assert!(
            after.first_use([8; 32], 1_031),
            "a different request is fine"
        );
        // Long after its window it is forgotten (and could not be accepted anyway).
        drop(after);
        let later = Seen::persistent(dir.path(), 5_000);
        assert!(later.first_use([7; 32], 5_000));
    }

    #[test]
    fn the_seen_log_stays_small_while_the_server_runs() {
        let dir = tempfile::tempdir().unwrap();
        let seen = Seen::persistent(dir.path(), 0);
        let mut last = [0u8; 32];
        for i in 0..5_000u32 {
            let mut id = [0u8; 32];
            id[..4].copy_from_slice(&i.to_be_bytes());
            // One admin call a second: only the last two minutes need remembering.
            assert!(seen.first_use(id, i64::from(i)));
            last = id;
        }
        let lines = std::fs::read_to_string(dir.path().join(SEEN_FILE))
            .unwrap()
            .lines()
            .count();
        assert!(lines < 2_000, "the log kept {lines} lines");
        drop(seen);
        // The newest request is still refused after a restart.
        let after = Seen::persistent(dir.path(), 5_000);
        assert!(!after.first_use(last, 5_000));
    }

    #[test]
    fn an_authorization_event_can_be_used_once_within_its_window() {
        let seen = Seen::default();
        assert!(seen.first_use([1; 32], 1_000));
        assert!(!seen.first_use([1; 32], 1_030), "played again");
        assert!(seen.first_use([2; 32], 1_030));
        // long after the window the entry is gone (the event itself would be refused as too old)
        assert!(seen.first_use([1; 32], 1_200));
    }

    #[test]
    fn a_header_that_is_not_an_event_is_refused_with_a_reason() {
        let hosts = vec!["x".to_owned()];
        assert!(verify("Bearer abc", "POST", &hosts, "/", b"", 0).is_err());
        assert!(verify("Nostr !!!", "POST", &hosts, "/", b"", 0).is_err());
        let not_event = base64::engine::general_purpose::STANDARD.encode(b"{}");
        assert!(verify(&format!("Nostr {not_event}"), "POST", &hosts, "/", b"", 0).is_err());
    }
}
