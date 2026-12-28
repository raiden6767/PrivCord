//! A versioned inventory signed by the server identity for a fresh client challenge.

use crate::identity::{verify_proof_for, Identity};
use privcord_domain::network::valid_private_network_id;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, net::IpAddr};

pub(crate) const PUBLIC_VERSION: u8 = 1;
pub(crate) const PRIVATE_VERSION: u8 = 2;

const PROBES_PER_MINUTE: u8 = 30;
const PROBE_ADDRESSES: usize = 1024;

#[derive(Debug, Default)]
pub(crate) struct ProbeBudget {
    minute: u64,
    counts: HashMap<IpAddr, u8>,
}

impl ProbeBudget {
    pub(crate) fn admit(&mut self, addr: IpAddr, elapsed_secs: u64) -> bool {
        let minute = elapsed_secs / 60;
        if self.minute != minute {
            self.minute = minute;
            self.counts.clear();
        }
        if self.counts.len() >= PROBE_ADDRESSES && !self.counts.contains_key(&addr) {
            return false;
        }
        let count = self.counts.entry(addr).or_default();
        if *count >= PROBES_PER_MINUTE {
            return false;
        }
        *count += 1;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    pub relay: bool,
    pub mailbox: bool,
    pub nostr: bool,
    pub turn: bool,
    pub requires_token: bool,
}

impl Capabilities {
    fn proof_context(self, network: Option<&str>) -> String {
        let version = if network.is_some() {
            PRIVATE_VERSION
        } else {
            PUBLIC_VERSION
        };
        let mut context = format!(
            "node-capabilities-v{version}:{}:{}:{}:{}:{}",
            u8::from(self.relay),
            u8::from(self.mailbox),
            u8::from(self.nostr),
            u8::from(self.turn),
            u8::from(self.requires_token),
        );
        if let Some(network) = network {
            context.push(':');
            context.push_str(network);
        }
        context
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedCapabilities {
    pub version: u8,
    pub key: String,
    pub nonce: String,
    pub capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_network_id: Option<String>,
    pub sig: String,
}

pub(crate) fn valid_nonce(value: &str) -> bool {
    (16..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl SignedCapabilities {
    pub(crate) fn new(
        identity: &Identity,
        nonce: &str,
        capabilities: Capabilities,
        network: Option<&str>,
    ) -> Self {
        Self {
            version: if network.is_some() {
                PRIVATE_VERSION
            } else {
                PUBLIC_VERSION
            },
            key: identity.public_hex(),
            nonce: nonce.to_owned(),
            capabilities,
            private_network_id: network.map(str::to_owned),
            sig: identity.prove_for(&capabilities.proof_context(network), nonce),
        }
    }

    /// Requires a key pinned through a separate trust decision and a fresh caller-generated nonce.
    pub fn verify(&self, pinned_key: &str, nonce: &str) -> bool {
        self.verify_for_network(pinned_key, nonce, None)
    }

    /// Verify the pinned identity, challenge, and independently provisioned network scope.
    pub fn verify_for_network(
        &self,
        pinned_key: &str,
        nonce: &str,
        expected: Option<&str>,
    ) -> bool {
        let caps = self.capabilities;
        let scope_valid = match (self.version, self.private_network_id.as_deref(), expected) {
            (PUBLIC_VERSION, None, None) => !caps.mailbox || caps.relay,
            (PRIVATE_VERSION, Some(claimed), Some(expected)) => {
                claimed == expected
                    && valid_private_network_id(claimed)
                    && caps.relay
                    && caps.requires_token
                    && !caps.nostr
                    && !caps.turn
            }
            _ => false,
        };
        scope_valid
            && self.key.eq_ignore_ascii_case(pinned_key)
            && valid_nonce(nonce)
            && self.nonce == nonce
            && verify_proof_for(&self.key, &caps.proof_context(expected), nonce, &self.sig)
    }
}

/// Format an HTTPS origin and a separately obtained pin for provisioning a client.
pub fn bootstrap_link(base: &str, pinned_key: &str) -> Result<String, String> {
    let invalid = || {
        "a bootstrap link needs an HTTPS origin without credentials, a path, query or fragment"
            .to_owned()
    };
    let url = base.parse::<hyper::Uri>().map_err(|_| invalid())?;
    let origin = url.authority().ok_or_else(invalid)?;
    if url.scheme_str() != Some("https")
        || url.path() != "/"
        || url.query().is_some()
        || origin.as_str().contains('@')
        || base.contains(['#', '\\'])
    {
        return Err(invalid());
    }
    let pinned_key = pinned_key.to_ascii_lowercase();
    if crate::nostr::event::unhex::<32>(&pinned_key).is_none() {
        return Err("the pinned server key must be 64 hexadecimal characters".into());
    }
    Ok(format!("https://{origin}/#privcord-node={pinned_key}"))
}

/// Query a configured node and return its advertised roles after verifying the pinned identity.
pub async fn inspect(base: &str, pinned_key: &str) -> Result<SignedCapabilities, String> {
    inspect_for_network(base, pinned_key, None).await
}

/// Inspect a node against a separately supplied scope. The probe sends no membership token.
pub async fn inspect_for_network(
    base: &str,
    pinned_key: &str,
    expected: Option<&str>,
) -> Result<SignedCapabilities, String> {
    let pinned_key = pinned_key.to_ascii_lowercase();
    if crate::nostr::event::unhex::<32>(&pinned_key).is_none() {
        return Err("the pinned server key must be 64 hexadecimal characters".into());
    }
    let base = base.trim_end_matches('/');
    let origin = base
        .strip_prefix("https://")
        .or_else(|| base.strip_prefix("http://"))
        .unwrap_or_default()
        .split('/')
        .next()
        .unwrap_or_default();
    if origin.is_empty()
        || origin.contains('@')
        || base.contains(['?', '#', '\\'])
        || base.chars().any(char::is_whitespace)
    {
        return Err(
            "give a server HTTP or HTTPS base URL without credentials, query or fragment".into(),
        );
    }
    if let Some(id) = expected {
        if !valid_private_network_id(id) {
            return Err("the expected private network ID must be a lowercase identifier".into());
        }
        if !base.starts_with("https://") {
            let address = origin.parse::<hyper::http::uri::Authority>().ok();
            let loopback = address
                .as_ref()
                .and_then(|authority| {
                    authority
                        .host()
                        .trim_matches(['[', ']'])
                        .parse::<IpAddr>()
                        .ok()
                })
                .is_some_and(|ip| ip.is_loopback());
            if !loopback {
                return Err("private node inspection requires HTTPS except on loopback".into());
            }
        }
    }
    let mut raw = [0u8; 16];
    getrandom::fill(&mut raw).map_err(|_| "could not generate a fresh challenge")?;
    let nonce = crate::nostr::event::hex(&raw);
    let url = format!("{base}/identity/capabilities?nonce={nonce}");
    let body = crate::peers::get_capabilities(&url).await?;
    let reply: SignedCapabilities = serde_json::from_slice(&body)
        .map_err(|_| "invalid or unsupported node capability reply")?;
    if !reply.verify_for_network(&pinned_key, &nonce, expected) {
        return Err("node capability proof did not match the pinned identity, challenge and expected network scope".into());
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn one_operator_key_namespaces_each_private_network_separately() -> serde_json::Result<()> {
        use privcord_crypto::server_identity::verify_private_profile;

        let identity = Identity::ephemeral();
        let key = identity.public_hex();
        let roles = Capabilities {
            relay: true,
            mailbox: true,
            nostr: false,
            turn: false,
            requires_token: true,
        };
        let namespace = |network, nonce| {
            let reply = SignedCapabilities::new(&identity, nonce, roles, Some(network));
            let proof = serde_json::to_string(&reply)?;
            Ok::<_, serde_json::Error>(verify_private_profile(&key, nonce, network, &proof))
        };
        let orchard = namespace("orchard", "0123456789abcdef")?;
        let harbor = namespace("harbor", "fedcba9876543210")?;
        assert!(orchard.is_some() && harbor.is_some());
        assert_ne!(orchard, harbor);
        Ok(())
    }

    #[test]
    fn bootstrap_links_include_the_pin_and_only_allow_an_https_origin() {
        let key = "AB".repeat(32);
        assert_eq!(
            bootstrap_link("https://relay.example:8443", &key).ok(),
            Some(format!(
                "https://relay.example:8443/#privcord-node={}",
                "ab".repeat(32)
            )),
        );
        for invalid in [
            "http://relay.example",
            "https://user@relay.example",
            "https://relay.example/path",
            "https://relay.example/?query",
            "https://relay.example/#fragment",
        ] {
            assert!(bootstrap_link(invalid, &key).is_err(), "{invalid}");
        }
        assert!(bootstrap_link("https://relay.example", "wrong").is_err());
    }

    #[test]
    fn probe_budget_limits_requests_and_address_state_until_next_minute() {
        let mut budget = ProbeBudget::default();
        let loopback = Ipv4Addr::LOCALHOST.into();
        for _ in 0..PROBES_PER_MINUTE {
            assert!(budget.admit(loopback, 0));
        }
        assert!(!budget.admit(loopback, 59));
        for i in 0..PROBE_ADDRESSES - 1 {
            let addr = Ipv4Addr::from(0x0a00_0000 | i as u32);
            assert!(budget.admit(addr.into(), 59));
        }
        let new = Ipv4Addr::new(10, 1, 0, 0).into();
        assert!(!budget.admit(new, 59));
        assert!(budget.admit(new, 60));
        assert!(budget.admit(loopback, 60));
    }
}
