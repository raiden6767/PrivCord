//! Optional wake hints for an operator's own devices. Network clients cannot enroll destinations.
use std::{
    collections::BTreeMap,
    io::Read,
    path::Path,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use http_body_util::Full;
use hyper::{body::Bytes, Request, Uri};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{connect::HttpConnector, Client},
    rt::TokioExecutor,
};
use serde::Deserialize;
use tokio::{runtime::Handle, sync::Semaphore};

const COOLDOWN_MS: i64 = 20_000;
const MAX_BINDINGS: usize = 256;

#[derive(Deserialize)]
struct Binding {
    endpoint: String,
    secret: String,
    mailboxes: Vec<String>,
}

struct Destination {
    endpoint: Uri,
    secret: Bytes,
    last_sent: Mutex<Option<i64>>,
}

pub(crate) struct PushWake {
    mailboxes: BTreeMap<String, Vec<Arc<Destination>>>,
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    capacity: Arc<Semaphore>,
}

impl PushWake {
    pub(crate) fn load(path: &Path) -> Option<Self> {
        let plan = Self::read(path);
        if plan.is_none() {
            log::warn!("Push wake is disabled: check the operator's bindings file and TLS roots");
        }
        plan
    }

    fn read(path: &Path) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        let bindings: Vec<Binding> = serde_json::from_reader(file.take(256 * 1024)).ok()?;
        if bindings.is_empty() || bindings.len() > MAX_BINDINGS {
            return None;
        }
        let mut mailboxes: BTreeMap<String, Vec<Arc<Destination>>> = BTreeMap::new();
        for binding in bindings {
            let endpoint: Uri = binding.endpoint.parse().ok()?;
            if endpoint.scheme_str() != Some("https")
                || endpoint.authority()?.as_str().contains('@')
                || endpoint.path() == "/"
                || binding.endpoint.len() > 2048
                || !hex(&binding.secret, 32)
                || binding.mailboxes.is_empty()
                || binding.mailboxes.len() > 16
            {
                return None;
            }
            let destination = Arc::new(Destination {
                endpoint,
                secret: binding.secret.into(),
                last_sent: Mutex::new(None),
            });
            for mailbox in binding.mailboxes {
                if mailbox.is_empty() || mailbox.len() > 128 || !mailbox.is_ascii() {
                    return None;
                }
                let targets = mailboxes.entry(mailbox).or_default();
                if !targets
                    .iter()
                    .any(|prior| prior.endpoint == destination.endpoint)
                {
                    targets.push(Arc::clone(&destination));
                }
            }
        }
        let connector = HttpsConnectorBuilder::new()
            .with_provider_and_native_roots(rustls::crypto::ring::default_provider())
            .ok()?
            .https_only()
            .enable_http1()
            .build();
        let client = Client::builder(TokioExecutor::new())
            .pool_max_idle_per_host(0)
            .build(connector);
        Some(Self {
            mailboxes,
            client,
            capacity: Arc::new(Semaphore::new(8)),
        })
    }

    pub(crate) fn accepted(&self, mailbox: &str, now: i64) {
        let Some(targets) = self.mailboxes.get(mailbox) else {
            return;
        };
        let Ok(runtime) = Handle::try_current() else {
            return;
        };
        for target in targets {
            let mut last = target
                .last_sent
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if last.is_some_and(|previous| {
                now.saturating_sub(previous) < COOLDOWN_MS && now >= previous
            }) {
                continue;
            }
            let Ok(permit) = Arc::clone(&self.capacity).try_acquire_owned() else {
                break;
            };
            *last = Some(now);
            let client = self.client.clone();
            let target = Arc::clone(target);
            runtime.spawn(async move {
                let _permit = permit;
                // The protocol sends only a wake token, never the mailbox, sender, or sealed blob.
                let Ok(request) = Request::post(target.endpoint.clone())
                    .header("content-type", "application/octet-stream")
                    .header("ttl", "60")
                    .body(Full::new(target.secret.clone()))
                else {
                    return;
                };
                let _ = tokio::time::timeout(Duration::from_secs(8), client.request(request)).await;
            });
        }
    }
}

fn hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_only_explicit_mailboxes_to_https_endpoints() -> std::io::Result<()> {
        let folder = tempfile::tempdir()?;
        let file = folder.path().join("push.json");
        let token = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let configuration = |endpoint: &str| {
            serde_json::json!([{
                "endpoint": endpoint, "secret": token, "mailboxes": ["private-mailbox"],
            }])
            .to_string()
        };
        std::fs::write(&file, configuration("https://example.test/one"))?;
        let wake = PushWake::read(&file)
            .ok_or_else(|| std::io::Error::other("valid bindings rejected"))?;
        assert_eq!(
            wake.mailboxes.keys().collect::<Vec<_>>(),
            vec!["private-mailbox"]
        );
        for endpoint in [
            "http://example.test/one",
            "https://user@example.test/one",
            "https://example.test/",
        ] {
            std::fs::write(&file, configuration(endpoint))?;
            assert!(PushWake::read(&file).is_none());
        }
        Ok(())
    }
}
