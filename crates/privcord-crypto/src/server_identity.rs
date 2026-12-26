//! Checking who a PrivCord server is (the apps' side of `privcord-server`'s identity, see its `identity.rs`).
//!
//! A server has a signing key; its public half is its identity and its first 20 characters, in groups of four, are the fingerprint
//! two people compare. A server proves it holds its key by signing a fresh random challenge (`GET /identity/prove?nonce=`). An app
//! pins the key the first time it adds a server, shows the fingerprint, and from then on refuses a server whose key is different:
//! an imposter cannot answer the challenge for a key it does not hold.

use k256::schnorr::{Signature, VerifyingKey};
use privcord_domain::{codec, network::valid_private_network_id};
use serde::Deserialize;
use sha2::{Digest, Sha256};

fn from_hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// `8ff5 0c40 4d93 a789 b75d`: what two operators or friends compare. Empty for anything that is not a 64-character hex key.
pub fn fingerprint(key_hex: &str) -> String {
    if from_hex::<32>(key_hex).is_none() {
        return String::new();
    }
    key_hex
        .to_ascii_lowercase()
        .chars()
        .take(20)
        .collect::<Vec<_>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Did the holder of `key_hex` sign `nonce` (the challenge the app sent, 16 to 64 hex characters)?
pub fn verify_proof(key_hex: &str, nonce: &str, sig_hex: &str) -> bool {
    verify_scoped("privcord-prove-v1", key_hex, None, nonce, sig_hex)
}

fn verify_scoped(
    domain: &str,
    key_hex: &str,
    context: Option<&str>,
    nonce: &str,
    sig_hex: &str,
) -> bool {
    if !(16..=64).contains(&nonce.len()) || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let key_hex = key_hex.to_ascii_lowercase();
    let (Some(key), Some(sig)) = (from_hex::<32>(&key_hex), from_hex::<64>(sig_hex)) else {
        return false;
    };
    let mut h = Sha256::new();
    h.update(domain.as_bytes());
    for part in std::iter::once(key_hex.as_str())
        .chain(context)
        .chain(std::iter::once(nonce))
    {
        h.update([0u8]);
        h.update(part.as_bytes());
    }
    let msg: [u8; 32] = h.finalize().into();
    let Ok(vk) = VerifyingKey::from_bytes(&k256::FieldBytes::from(key)) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(sig.as_slice()) else {
        return false;
    };
    vk.verify_raw(&msg, &sig).is_ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Roles {
    relay: bool,
    mailbox: bool,
    nostr: bool,
    turn: bool,
    requires_token: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CapabilityProof {
    version: u8,
    key: String,
    nonce: String,
    capabilities: Roles,
    sig: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PrivateCapabilityProof {
    version: u8,
    key: String,
    nonce: String,
    capabilities: Roles,
    private_network_id: String,
    sig: String,
}

impl Roles {
    fn proof_context(&self, version: u8) -> String {
        format!(
            "node-capabilities-v{version}:{}:{}:{}:{}:{}",
            u8::from(self.relay),
            u8::from(self.mailbox),
            u8::from(self.nostr),
            u8::from(self.turn),
            u8::from(self.requires_token),
        )
    }
}

/// Verify the versioned capability reply from a pinned or freshly authenticated server key.
pub fn verify_capabilities(key: &str, nonce: &str, proof: &str) -> bool {
    if proof.len() > 4096 {
        return false;
    }
    let Ok(reply) = serde_json::from_str::<CapabilityProof>(proof) else {
        return false;
    };
    let r = reply.capabilities;
    if reply.version != 1
        || !reply.key.eq_ignore_ascii_case(key)
        || reply.nonce != nonce
        || (r.mailbox && !r.relay)
    {
        return false;
    }
    verify_scoped(
        "privcord-prove-for-v1",
        key,
        Some(&r.proof_context(1)),
        nonce,
        &reply.sig,
    )
}

/// Verify the network ID and roles against a separately provisioned pin and network ID.
pub fn verify_private_capabilities(key: &str, nonce: &str, network: &str, proof: &str) -> bool {
    if proof.len() > 4096 || !valid_private_network_id(network) {
        return false;
    }
    let Ok(reply) = serde_json::from_str::<PrivateCapabilityProof>(proof) else {
        return false;
    };
    let roles = reply.capabilities;
    reply.version == 2
        && reply.private_network_id == network
        && reply.key.eq_ignore_ascii_case(key)
        && reply.nonce == nonce
        && roles.relay
        && roles.requires_token
        && !roles.nostr
        && !roles.turn
        && verify_scoped(
            "privcord-prove-for-v1",
            key,
            Some(&format!("{}:{network}", roles.proof_context(2))),
            nonce,
            &reply.sig,
        )
}

/// Return the local namespace for a private profile after its anchor relay
/// proves the expected key and network against the current challenge.
pub fn verify_private_profile(
    key: &str,
    nonce: &str,
    network: &str,
    proof: &str,
) -> Option<String> {
    if !verify_private_capabilities(key, nonce, network, proof) {
        return None;
    }
    let anchor = from_hex::<32>(key)?;
    let mut hash = Sha256::new();
    hash.update(b"privcord-private-profile-v1\0");
    hash.update(anchor);
    hash.update(network.as_bytes());
    Some(format!("private-v1-{}", codec::hex(&hash.finalize())))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn vectors() -> serde_json::Value {
        serde_json::from_str(include_str!("../../../docs/server-identity-vectors.json")).unwrap()
    }

    #[test]
    fn the_servers_own_proof_checks_out_and_nothing_else_does() {
        let v = vectors();
        let (key, nonce, sig, fp) = (
            v["valid"]["key"].as_str().unwrap(),
            v["valid"]["nonce"].as_str().unwrap(),
            v["valid"]["sig"].as_str().unwrap(),
            v["valid"]["fingerprint"].as_str().unwrap(),
        );
        assert!(verify_proof(key, nonce, sig));
        assert!(verify_proof(&key.to_uppercase(), nonce, sig));
        assert_eq!(fingerprint(key), fp);
        // Another challenge, another key, a damaged signature, junk: no.
        // Another challenge (the same one with its characters reversed).
        let other_nonce: String = nonce.chars().rev().collect();
        assert!(!verify_proof(key, &other_nonce, sig));
        assert!(!verify_proof(v["other_key"].as_str().unwrap(), nonce, sig));
        let mut bad = sig.to_owned();
        bad.replace_range(0..2, if &sig[0..2] == "ff" { "00" } else { "ff" });
        assert!(!verify_proof(key, nonce, &bad));
        assert!(
            !verify_proof(key, &nonce[..8], sig),
            "too short a challenge"
        );
        assert!(!verify_proof("nothex", nonce, sig));
        assert!(!verify_proof(key, nonce, "00"));
        assert_eq!(fingerprint("nope"), "");
    }
}
