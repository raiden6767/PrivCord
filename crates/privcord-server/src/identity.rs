//! Who this server is, and which other servers it trusts.
//!
//! * A server has a **signing key** made on first start (`data_dir/identity.key`, private to the server's user; it is part of
//!   a backup, so a server that moves keeps its identity). Its public half is the server's identity, and its fingerprint is
//!   what two operators compare out loud or on paper.
//! * Trust is made of small **signed statements** that anyone can check without asking the issuer: a *vouch* ("I, server A,
//!   vouch that this key is a real server, until this date") and a *revocation* ("do not trust this key any more"). Because
//!   a statement proves itself, it does not matter how it reached you, and a server that is not vouched for by anyone you
//!   trust is simply *unknown*: a fake server cannot make itself trusted.
//! * What a server trusts directly are its **roots**: keys an operator added after comparing fingerprints with the other
//!   operator. Trust spreads only along vouches, only a few steps (`MAX_DEPTH`), only while a vouch has not expired, and a
//!   revocation from any trusted key ends it. The trust list is kept in `data_dir/trust.json`.

use crate::nostr::event::{hex, unhex};
use k256::schnorr::{Signature, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const KEY_FILE: &str = "identity.key";
const TRUST_FILE: &str = "trust.json";
/// How many vouches deep trust may reach: roots vouch for servers that vouch for servers.
pub const MAX_DEPTH: usize = 3;
/// A vouch lasts at most this long, so a forgotten one stops counting.
pub const MAX_VOUCH_SECS: i64 = 400 * 24 * 3600;
const MAX_ROOTS: usize = 500;
const MAX_STATEMENTS: usize = 5000;

fn digest(domain: &str, parts: &[&str]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(domain.as_bytes());
    for p in parts {
        h.update([0u8]);
        h.update(p.as_bytes());
    }
    h.finalize().into()
}

/// This server's key.
pub struct Identity {
    key: SigningKey,
    public: [u8; 32],
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({})", self.public_hex())
    }
}

impl Identity {
    fn from_secret(secret: [u8; 32]) -> Option<Self> {
        let key = SigningKey::from_bytes(&k256::FieldBytes::from(secret)).ok()?;
        let public = key.verifying_key().to_bytes().into();
        Some(Self { key, public })
    }

    /// Reads the key in `dir`, or makes one on first start.
    pub fn load_or_make(dir: &Path) -> Result<Self, String> {
        let path: PathBuf = dir.join(KEY_FILE);
        // Only a missing file is a first start: any other read error must not replace the server's identity.
        match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("could not read {}: {e}", path.display())),
            Ok(text) => {
                let secret = unhex::<32>(text.trim())
                    .ok_or_else(|| format!("{} is damaged", path.display()))?;
                return Self::from_secret(secret)
                    .ok_or_else(|| format!("{} holds an invalid key", path.display()));
            }
        }
        loop {
            let mut secret = [0u8; 32];
            crate::fsutil::random(&mut secret);
            if let Some(id) = Self::from_secret(secret) {
                crate::fsutil::write_private_atomic(&path, hex(&secret).as_bytes())?;
                return Ok(id);
            }
        }
    }

    /// A key that lives only in memory (tests).
    pub fn ephemeral() -> Self {
        loop {
            let mut secret = [0u8; 32];
            crate::fsutil::random(&mut secret);
            if let Some(id) = Self::from_secret(secret) {
                return id;
            }
        }
    }

    pub fn public_hex(&self) -> String {
        hex(&self.public)
    }

    fn sign(&self, msg: &[u8; 32]) -> String {
        let mut aux = [0u8; 32];
        crate::fsutil::random(&mut aux);
        // Signing fails only for a key that is not on the curve, which `from_secret` rules out.
        self.key
            .sign_raw(msg, &aux)
            .map(|s| hex(&s.to_bytes()))
            .unwrap_or_default()
    }

    /// Proof, for whoever sent `nonce`, that this server holds its key right now (and was not copied from a page).
    pub fn prove(&self, nonce: &str) -> String {
        self.sign(&digest("privcord-prove-v1", &[&self.public_hex(), nonce]))
    }

    /// Proof for one purpose only (`context` names it, and is signed): what is signed for a tunnel cannot be reused elsewhere.
    pub fn prove_for(&self, context: &str, nonce: &str) -> String {
        self.sign(&digest(
            "privcord-prove-for-v1",
            &[&self.public_hex(), context, nonce],
        ))
    }

    /// A vouch from this server for `subject`.
    pub fn vouch(
        &self,
        subject: &str,
        name: &str,
        now: i64,
        ttl_secs: i64,
    ) -> Result<Vouch, String> {
        check_key(subject)?;
        check_name(name)?;
        let ttl = ttl_secs.clamp(60, MAX_VOUCH_SECS);
        let mut v = Vouch {
            issuer: self.public_hex(),
            subject: subject.to_owned(),
            name: name.to_owned(),
            issued: now,
            expires: now.saturating_add(ttl),
            sig: String::new(),
        };
        v.sig = self.sign(&v.digest());
        Ok(v)
    }

    /// A revocation from this server for `subject`.
    pub fn revoke(&self, subject: &str, reason: &str, now: i64) -> Result<Revocation, String> {
        check_key(subject)?;
        check_name(reason)?;
        let mut r = Revocation {
            issuer: self.public_hex(),
            subject: subject.to_owned(),
            reason: reason.to_owned(),
            issued: now,
            sig: String::new(),
        };
        r.sig = self.sign(&r.digest());
        Ok(r)
    }
}

/// The short form two people compare: the first 20 characters of the key, in groups of four.
pub fn fingerprint(public_hex: &str) -> String {
    public_hex
        .chars()
        .take(20)
        .collect::<Vec<_>>()
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

fn check_key(k: &str) -> Result<(), String> {
    unhex::<32>(k)
        .map(|_| ())
        .ok_or_else(|| "a server key is 64 hexadecimal characters".to_owned())
}

fn check_name(n: &str) -> Result<(), String> {
    if n.trim().is_empty() || n.chars().count() > 80 || n.chars().any(char::is_control) {
        return Err("give a short plain name or reason (1 to 80 characters)".into());
    }
    Ok(())
}

fn verify_sig(public: &str, msg: &[u8; 32], sig: &str) -> bool {
    let (Some(p), Some(s)) = (unhex::<32>(public), unhex::<64>(sig)) else {
        return false;
    };
    let Ok(key) = VerifyingKey::from_bytes(&k256::FieldBytes::from(p)) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(s.as_slice()) else {
        return false;
    };
    key.verify_raw(msg, &sig).is_ok()
}

/// Checks the answer to a challenge: the key `public` signed `nonce` just now.
pub fn verify_proof(public: &str, nonce: &str, sig: &str) -> bool {
    verify_sig(public, &digest("privcord-prove-v1", &[public, nonce]), sig)
}

/// Checks a proof made with `prove_for`.
pub fn verify_proof_for(public: &str, context: &str, nonce: &str, sig: &str) -> bool {
    verify_sig(
        public,
        &digest("privcord-prove-for-v1", &[public, context, nonce]),
        sig,
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vouch {
    pub issuer: String,
    pub subject: String,
    pub name: String,
    pub issued: i64,
    pub expires: i64,
    pub sig: String,
}

impl Vouch {
    fn digest(&self) -> [u8; 32] {
        digest(
            "privcord-vouch-v1",
            &[
                &self.issuer,
                &self.subject,
                &self.name,
                &self.issued.to_string(),
                &self.expires.to_string(),
            ],
        )
    }

    /// Well formed, signed by its issuer, not longer than allowed, and not expired at `now`.
    pub fn valid_at(&self, now: i64) -> bool {
        check_key(&self.issuer).is_ok()
            && check_key(&self.subject).is_ok()
            && self.issuer != self.subject
            && check_name(&self.name).is_ok()
            && self.expires > now
            && self.issued <= now.saturating_add(300)
            && self.expires.saturating_sub(self.issued) <= MAX_VOUCH_SECS
            && verify_sig(&self.issuer, &self.digest(), &self.sig)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revocation {
    pub issuer: String,
    pub subject: String,
    pub reason: String,
    pub issued: i64,
    pub sig: String,
}

impl Revocation {
    fn digest(&self) -> [u8; 32] {
        digest(
            "privcord-revoke-v1",
            &[
                &self.issuer,
                &self.subject,
                &self.reason,
                &self.issued.to_string(),
            ],
        )
    }

    pub fn valid(&self) -> bool {
        check_key(&self.issuer).is_ok()
            && check_key(&self.subject).is_ok()
            && check_name(&self.reason).is_ok()
            && verify_sig(&self.issuer, &self.digest(), &self.sig)
    }
}

/// A server an operator added after comparing fingerprints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Root {
    pub key: String,
    pub name: String,
    /// Where it was reached when it was added (for refreshing its statements); empty if added by key alone.
    pub url: String,
    pub added: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Trusted, by this chain of keys (the first is a root, the last is the subject).
    Trusted(Vec<String>),
    /// Someone trusted has revoked it.
    Revoked { by: String, reason: String },
    /// No chain from any root: could be anyone.
    Unknown,
}

/// The trust list: roots, and every statement seen (our own and the ones pulled from other servers).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trust {
    pub roots: Vec<Root>,
    pub vouches: Vec<Vouch>,
    pub revocations: Vec<Revocation>,
}

impl Trust {
    pub fn load(dir: &Path) -> Self {
        std::fs::read_to_string(dir.join(TRUST_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::fsutil::write_private_atomic(&dir.join(TRUST_FILE), text.as_bytes())
    }

    pub fn add_root(&mut self, key: &str, name: &str, url: &str, now: i64) -> Result<(), String> {
        check_key(key)?;
        check_name(name)?;
        if self.roots.iter().any(|r| r.key == key) {
            return Err("that server is already trusted".into());
        }
        if self.roots.len() >= MAX_ROOTS {
            return Err("that is plenty of trusted servers; remove some first".into());
        }
        self.roots.push(Root {
            key: key.to_owned(),
            name: name.to_owned(),
            url: url.to_owned(),
            added: now,
        });
        Ok(())
    }

    pub fn remove_root(&mut self, key: &str) -> bool {
        let before = self.roots.len();
        self.roots.retain(|r| r.key != key);
        self.roots.len() != before
    }

    /// Keeps a statement if it checks out; what does not check out is refused, and so is a flood (the list is bounded, and the
    /// oldest statements go first).
    pub fn accept_vouch(&mut self, v: Vouch, now: i64) -> bool {
        if !v.valid_at(now) {
            return false;
        }
        if self.vouches.iter().any(|x| x == &v) {
            return true;
        }
        // One vouch per issuer and subject: a newer one replaces an older one.
        self.vouches
            .retain(|x| !(x.issuer == v.issuer && x.subject == v.subject && x.issued <= v.issued));
        if self
            .vouches
            .iter()
            .any(|x| x.issuer == v.issuer && x.subject == v.subject)
        {
            return true;
        }
        self.vouches.push(v);
        self.trim();
        true
    }

    pub fn accept_revocation(&mut self, r: Revocation) -> bool {
        if !r.valid() {
            return false;
        }
        if !self.revocations.iter().any(|x| x == &r) {
            self.revocations.push(r);
            self.trim();
        }
        true
    }

    fn trim(&mut self) {
        while self.vouches.len() > MAX_STATEMENTS {
            self.vouches.remove(0);
        }
        while self.revocations.len() > MAX_STATEMENTS {
            self.revocations.remove(0);
        }
    }

    /// Drops what no longer counts (expired vouches), so the file stays small.
    pub fn forget_expired(&mut self, now: i64) {
        self.vouches.retain(|v| v.expires > now);
    }

    /// Withdraws a statement this server made earlier (its own vouch for `subject`).
    pub fn withdraw_vouch(&mut self, me: &str, subject: &str) -> bool {
        let before = self.vouches.len();
        self.vouches
            .retain(|v| !(v.issuer == me && v.subject == subject));
        self.vouches.len() != before
    }

    /// Is `subject` trusted by this server (whose own key is `me`) at `now`?
    pub fn evaluate(&self, me: &str, subject: &str, now: i64) -> Verdict {
        // The set of keys trusted so far, with the chain that led to each.
        let mut trusted: Vec<(String, Vec<String>)> = std::iter::once(me.to_owned())
            .chain(self.roots.iter().map(|r| r.key.clone()))
            .map(|k| (k.clone(), vec![k]))
            .collect();
        for _ in 0..MAX_DEPTH {
            // Each round extends trust by one step, from the keys trusted when the round began.
            let mut added: Vec<(String, Vec<String>)> = Vec::new();
            for v in &self.vouches {
                if !v.valid_at(now)
                    || trusted.iter().any(|(k, _)| k == &v.subject)
                    || added.iter().any(|(k, _)| k == &v.subject)
                {
                    continue;
                }
                if let Some((_, path)) = trusted.iter().find(|(k, _)| k == &v.issuer) {
                    let mut p = path.clone();
                    p.push(v.subject.clone());
                    added.push((v.subject.clone(), p));
                }
            }
            if added.is_empty() {
                break;
            }
            trusted.extend(added);
        }
        // A revocation counts when the one who made it is trusted (so a stranger cannot revoke anyone).
        for r in &self.revocations {
            if r.subject == subject
                && r.valid()
                && trusted.iter().any(|(k, _)| k == &r.issuer)
                && r.issuer != subject
            {
                return Verdict::Revoked {
                    by: r.issuer.clone(),
                    reason: r.reason.clone(),
                };
            }
        }
        match trusted.into_iter().find(|(k, _)| k == subject) {
            Some((_, path)) => Verdict::Trusted(path),
            None => Verdict::Unknown,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const DAY: i64 = 86_400;

    fn fresh() -> Identity {
        Identity::ephemeral()
    }

    /// A random challenge, as a verifier would make.
    fn nonce() -> String {
        let mut n = [0u8; 16];
        crate::fsutil::random(&mut n);
        hex(&n)
    }

    #[test]
    fn the_key_is_made_once_and_survives_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let a = Identity::load_or_make(d.path()).unwrap();
        let b = Identity::load_or_make(d.path()).unwrap();
        assert_eq!(a.public_hex(), b.public_hex());
        assert_eq!(a.public_hex().len(), 64);
        std::fs::write(d.path().join(KEY_FILE), "nonsense").unwrap();
        assert!(Identity::load_or_make(d.path()).is_err());
    }

    #[test]
    fn a_proof_works_only_for_its_nonce_and_its_key() {
        let a = fresh();
        let b = fresh();
        let (n1, n2) = (nonce(), nonce());
        let sig = a.prove(&n1);
        assert!(verify_proof(&a.public_hex(), &n1, &sig));
        assert!(!verify_proof(&a.public_hex(), &n2, &sig));
        assert!(!verify_proof(&b.public_hex(), &n1, &sig));
        assert!(!verify_proof(&a.public_hex(), &n1, "00"));
    }

    #[test]
    fn a_proof_for_one_purpose_is_no_good_for_another() {
        let a = fresh();
        let n = nonce();
        let sig = a.prove_for("tunnel-home", &n);
        assert!(verify_proof_for(&a.public_hex(), "tunnel-home", &n, &sig));
        assert!(!verify_proof_for(&a.public_hex(), "tunnel-edge", &n, &sig));
        assert!(!verify_proof(&a.public_hex(), &n, &sig));
    }

    #[test]
    fn a_vouch_proves_itself_and_cannot_be_altered_or_stretched() {
        let a = fresh();
        let b = fresh();
        let v = a
            .vouch(&b.public_hex(), "Bob's server", NOW, 30 * DAY)
            .unwrap();
        assert!(v.valid_at(NOW + DAY));
        assert!(!v.valid_at(NOW + 31 * DAY), "expired");
        let mut moved = v.clone();
        moved.subject = fresh().public_hex();
        assert!(!moved.valid_at(NOW), "vouch for another key");
        let mut longer = v.clone();
        longer.expires += 100 * DAY;
        assert!(!longer.valid_at(NOW), "stretched");
        let mut renamed = v;
        renamed.name = "Mallory".into();
        assert!(!renamed.valid_at(NOW));
        let own = a.vouch(&a.public_hex(), "me", NOW, DAY).unwrap();
        assert!(!own.valid_at(NOW), "nobody vouches for themselves");
        assert!(a.vouch("zz", "x", NOW, DAY).is_err());
        assert!(a.vouch(&b.public_hex(), "", NOW, DAY).is_err());
    }

    #[test]
    fn a_fake_server_is_unknown_and_a_vouched_one_is_trusted() {
        let me = fresh();
        let friend = fresh();
        let friend_of_friend = fresh();
        let fake = fresh();
        let mut t = Trust::default();
        t.add_root(&friend.public_hex(), "Friend", "", NOW).unwrap();
        assert!(t.accept_vouch(
            friend
                .vouch(
                    &friend_of_friend.public_hex(),
                    "Their friend",
                    NOW,
                    30 * DAY
                )
                .unwrap(),
            NOW
        ));
        assert_eq!(
            t.evaluate(&me.public_hex(), &me.public_hex(), NOW),
            Verdict::Trusted(vec![me.public_hex()])
        );
        assert!(matches!(
            t.evaluate(&me.public_hex(), &friend.public_hex(), NOW),
            Verdict::Trusted(p) if p.len() == 1
        ));
        assert!(matches!(
            t.evaluate(&me.public_hex(), &friend_of_friend.public_hex(), NOW),
            Verdict::Trusted(p) if p.len() == 2
        ));
        assert_eq!(
            t.evaluate(&me.public_hex(), &fake.public_hex(), NOW),
            Verdict::Unknown
        );
        // A fake that vouches for itself through a stranger gets nowhere.
        let stranger = fresh();
        assert!(t.accept_vouch(
            stranger
                .vouch(&fake.public_hex(), "Totally real", NOW, DAY)
                .unwrap(),
            NOW
        ));
        assert_eq!(
            t.evaluate(&me.public_hex(), &fake.public_hex(), NOW),
            Verdict::Unknown
        );
    }

    #[test]
    fn trust_stops_at_the_depth_limit_and_at_expiry() {
        let me = fresh();
        let chain: Vec<Identity> = (0..6).map(|_| fresh()).collect();
        let mut t = Trust::default();
        t.add_root(&chain[0].public_hex(), "root", "", NOW).unwrap();
        for w in chain.windows(2) {
            assert!(t.accept_vouch(
                w[0].vouch(&w[1].public_hex(), "next", NOW, 10 * DAY)
                    .unwrap(),
                NOW
            ));
        }
        let m = me.public_hex();
        assert!(matches!(
            t.evaluate(&m, &chain[MAX_DEPTH].public_hex(), NOW),
            Verdict::Trusted(_)
        ));
        assert_eq!(
            t.evaluate(&m, &chain[MAX_DEPTH + 1].public_hex(), NOW),
            Verdict::Unknown
        );
        assert_eq!(
            t.evaluate(&m, &chain[1].public_hex(), NOW + 11 * DAY),
            Verdict::Unknown,
            "expired vouch"
        );
    }

    #[test]
    fn only_a_trusted_key_can_revoke_and_a_revoked_server_is_not_trusted() {
        let me = fresh();
        let friend = fresh();
        let bad = fresh();
        let stranger = fresh();
        let mut t = Trust::default();
        t.add_root(&friend.public_hex(), "Friend", "", NOW).unwrap();
        t.accept_vouch(
            friend
                .vouch(&bad.public_hex(), "Bad", NOW, 30 * DAY)
                .unwrap(),
            NOW,
        );
        let m = me.public_hex();
        assert!(matches!(
            t.evaluate(&m, &bad.public_hex(), NOW),
            Verdict::Trusted(_)
        ));
        // A stranger's revocation of a good server does nothing.
        assert!(t.accept_revocation(
            stranger
                .revoke(&friend.public_hex(), "I dislike them", NOW)
                .unwrap()
        ));
        assert!(matches!(
            t.evaluate(&m, &friend.public_hex(), NOW),
            Verdict::Trusted(_)
        ));
        // The friend revokes the server it vouched for.
        assert!(t.accept_revocation(friend.revoke(&bad.public_hex(), "was hacked", NOW).unwrap()));
        assert!(matches!(
            t.evaluate(&m, &bad.public_hex(), NOW),
            Verdict::Revoked { reason, .. } if reason == "was hacked"
        ));
        // Altered revocations are refused.
        let mut forged = stranger.revoke(&friend.public_hex(), "x", NOW).unwrap();
        forged.issuer = friend.public_hex();
        assert!(!t.accept_revocation(forged));
    }

    #[test]
    fn the_list_is_kept_between_runs_and_junk_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let a = fresh();
        let b = fresh();
        let mut t = Trust::default();
        t.add_root(&b.public_hex(), "B", "http://b.example:8787", NOW)
            .unwrap();
        assert!(t.add_root(&b.public_hex(), "B again", "", NOW).is_err());
        assert!(t.add_root("nothex", "x", "", NOW).is_err());
        assert!(!t.accept_vouch(
            Vouch {
                issuer: a.public_hex(),
                subject: b.public_hex(),
                name: "x".into(),
                issued: NOW,
                expires: NOW + DAY,
                sig: "00".into()
            },
            NOW
        ));
        t.save(d.path()).unwrap();
        assert_eq!(Trust::load(d.path()), t);
        assert_eq!(Trust::load(&d.path().join("nowhere")), Trust::default());
        assert!(t.remove_root(&b.public_hex()));
        assert!(!t.remove_root(&b.public_hex()));
    }

    #[test]
    fn a_newer_vouch_replaces_an_older_one() {
        let a = fresh();
        let b = fresh();
        let mut t = Trust::default();
        assert!(t.accept_vouch(a.vouch(&b.public_hex(), "B", NOW, DAY).unwrap(), NOW));
        assert!(t.accept_vouch(
            a.vouch(&b.public_hex(), "B", NOW + 10, 5 * DAY).unwrap(),
            NOW + 10
        ));
        assert_eq!(t.vouches.len(), 1);
        assert!(t.vouches[0].expires > NOW + 4 * DAY);
        assert_eq!(fingerprint(&a.public_hex()).split(' ').count(), 5);
    }
}
