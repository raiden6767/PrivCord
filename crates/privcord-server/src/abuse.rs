//! Keeping bad actors out beyond rate limits: proof of work for self-service sign-up, and a temporary block for an address that
//! keeps failing.
//!
//! * A **proof of work** challenge is stateless: the server signs `nonce|expires|bits` with a secret it makes at start, the visitor
//!   finds a counter so that SHA-256(nonce|counter) starts with `bits` zero bits, and sends all of it back. Each challenge works once
//!   and for a few minutes. It costs a visitor seconds and a flood of visitors a great deal, while the server's cost is one hash.
//! * **Strikes**: failures (a wrong token, a wrong proof, a used invite) from one address within a minute add up; at the limit the
//!   address is blocked for a while, with the reason kept so the operator can see it and lift it.

use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};

type HmacSha256 = Hmac<Sha256>;

/// A challenge works for this long.
pub const CHALLENGE_SECS: i64 = 300;
/// How many used challenges are remembered (about 80 bytes each). A flood that fills this is refused with [`BUSY`], so it
/// is large, and new challenges get harder as it fills ([`Guard::pow_bits`]), which makes filling it far costlier.
const MAX_USED: usize = 200_000;
/// Said when the record of used challenges is full: not the visitor's fault, so not a strike against them.
pub const BUSY: &str = "too many sign-ups right now: try again in a few minutes";
const MAX_TRACKED: usize = 50_000;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub nonce: String,
    pub expires: i64,
    pub bits: u8,
    pub mac: String,
}

fn mac(secret: &[u8], nonce: &str, expires: i64, bits: u8) -> String {
    let Ok(mut m) = <HmacSha256 as KeyInit>::new_from_slice(secret) else {
        return String::new();
    };
    m.update(format!("{nonce}|{expires}|{bits}").as_bytes());
    crate::nostr::event::hex(&m.finalize().into_bytes())
}

pub fn leading_zero_bits(hash: &[u8]) -> u32 {
    let mut n = 0;
    for b in hash {
        if *b == 0 {
            n += 8;
        } else {
            n += b.leading_zeros();
            break;
        }
    }
    n
}

fn work(nonce: &str, counter: u64) -> [u8; 32] {
    Sha256::digest(format!("{nonce}|{counter}").as_bytes()).into()
}

pub fn make_challenge(secret: &[u8], now: i64, bits: u8) -> Challenge {
    let mut n = [0u8; 16];
    crate::fsutil::random(&mut n);
    let nonce = crate::nostr::event::hex(&n);
    let expires = now + CHALLENGE_SECS;
    let mac = mac(secret, &nonce, expires, bits);
    Challenge {
        nonce,
        expires,
        bits,
        mac,
    }
}

/// Finds the counter (what a visitor's browser does; here for tests and a command-line client).
pub fn solve(c: &Challenge) -> u64 {
    (0u64..)
        .find(|n| leading_zero_bits(&work(&c.nonce, *n)) >= u32::from(c.bits))
        .unwrap_or(0)
}

/// What the server remembers: challenges already used, and strikes and blocks per address.
#[derive(Debug, Default)]
pub struct Guard {
    used: Mutex<HashMap<String, i64>>,
    strikes: Mutex<HashMap<IpAddr, (u32, i64)>>,
    blocks: Mutex<HashMap<IpAddr, (i64, String)>>,
    joined: Mutex<Vec<i64>>,
}

impl Guard {
    /// Is this a challenge we made, not expired, with enough work done, and not used before? It is used up by being checked.
    pub fn check_proof(
        &self,
        secret: &[u8],
        c: &Challenge,
        counter: u64,
        min_bits: u8,
        now: i64,
    ) -> Result<(), &'static str> {
        if c.bits < min_bits || c.mac != mac(secret, &c.nonce, c.expires, c.bits) {
            return Err("that challenge was not made by this server");
        }
        if c.expires < now {
            return Err("that challenge has run out: ask for a new one");
        }
        if leading_zero_bits(&work(&c.nonce, counter)) < u32::from(c.bits) {
            return Err("not enough work was done");
        }
        let mut used = lock(&self.used);
        used.retain(|_, exp| *exp >= now);
        if used.contains_key(&c.nonce) {
            return Err("that challenge was already used");
        }
        if used.len() >= MAX_USED {
            return Err(BUSY);
        }
        used.insert(c.nonce.clone(), c.expires);
        Ok(())
    }

    /// How much work a new challenge asks for: `base`, plus a bit each time the record of used challenges doubles past a
    /// sixteenth of its room (up to five more bits, 32 times the work, when it is full). A flood of solved challenges is
    /// what fills it; real sign-ups barely notice.
    pub fn pow_bits(&self, base: u8, now: i64) -> u8 {
        let mut used = lock(&self.used);
        used.retain(|_, exp| *exp >= now);
        let step = MAX_USED / 16;
        let extra = match used.len() / step {
            0 => 0,
            n => n.ilog2() + 1,
        };
        base.saturating_add(u8::try_from(extra.min(5)).unwrap_or(5))
    }

    /// Notes that an address failed at something. True if that earned it a block (and says why to the caller via `blocks`).
    pub fn strike(&self, ip: IpAddr, why: &str, limit: u32, minutes: u32, now_ms: i64) -> bool {
        if limit == 0 {
            return false;
        }
        let mut s = lock(&self.strikes);
        if s.len() > MAX_TRACKED {
            s.retain(|_, (_, t)| now_ms - *t < 60_000);
        }
        let e = s.entry(ip).or_insert((0, now_ms));
        if now_ms - e.1 > 60_000 {
            *e = (0, now_ms);
        }
        e.0 += 1;
        if e.0 < limit {
            return false;
        }
        s.remove(&ip);
        drop(s);
        let until = now_ms + i64::from(minutes.max(1)) * 60_000;
        let mut b = lock(&self.blocks);
        // Expired blocks were only forgotten when the same address came back, so blocks from many addresses piled up.
        if b.len() >= MAX_TRACKED {
            b.retain(|_, (u, _)| *u > now_ms);
        }
        // ponytail: still full of live blocks, the one ending soonest gives way (O(n) only while under that flood).
        if b.len() >= MAX_TRACKED {
            if let Some(first) = b.iter().min_by_key(|(_, (u, _))| *u).map(|(ip, _)| *ip) {
                b.remove(&first);
            }
        }
        b.insert(ip, (until, why.to_owned()));
        true
    }

    pub fn is_blocked(&self, ip: IpAddr, now_ms: i64) -> bool {
        let mut b = lock(&self.blocks);
        match b.get(&ip) {
            Some((until, _)) if *until > now_ms => true,
            Some(_) => {
                b.remove(&ip);
                false
            }
            None => false,
        }
    }

    pub fn blocks(&self, now_ms: i64) -> Vec<(IpAddr, i64, String)> {
        let mut v: Vec<_> = lock(&self.blocks)
            .iter()
            .filter(|(_, (u, _))| *u > now_ms)
            .map(|(ip, (u, r))| (*ip, *u, r.clone()))
            .collect();
        v.sort_by_key(|x| x.1);
        v
    }

    pub fn unblock(&self, ip: IpAddr) -> bool {
        lock(&self.blocks).remove(&ip).is_some()
    }

    /// May another token be handed out now (at most `per_hour` in the last hour)? If so, counts it.
    pub fn may_join(&self, per_hour: u32, now_ms: i64) -> bool {
        let mut j = lock(&self.joined);
        j.retain(|t| now_ms - *t < 3_600_000);
        if j.len() >= per_hour as usize {
            return false;
        }
        j.push(now_ms);
        true
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_flood_of_proofs_makes_challenges_harder_and_full_is_busy_not_used() {
        let g = Guard::default();
        assert_eq!(g.pow_bits(10, 0), 10);
        {
            let mut used = lock(&g.used);
            for i in 0..MAX_USED / 16 {
                used.insert(format!("n{i}"), 100);
            }
        }
        assert_eq!(g.pow_bits(10, 0), 11);
        {
            let mut used = lock(&g.used);
            for i in 0..MAX_USED {
                used.insert(format!("n{i}"), 100);
            }
        }
        assert_eq!(g.pow_bits(10, 0), 15);
        let secret = &fresh_secret()[..];
        let c = make_challenge(secret, 0, 1);
        let n = solve(&c);
        assert_eq!(g.check_proof(secret, &c, n, 1, 0), Err(BUSY));
        // Once those run out, room comes back and the work drops again.
        assert_eq!(g.pow_bits(10, 200), 10);
        assert_eq!(g.check_proof(secret, &c, n, 1, 200), Ok(()));
    }

    /// A secret as the server makes at start-up: random, never written down.
    fn fresh_secret() -> [u8; 32] {
        // Read straight from the system's generator into memory that held nothing: there is no fixed starting value.
        let mut raw = [std::mem::MaybeUninit::<u8>::uninit(); 32];
        let got = getrandom::fill_uninit(&mut raw).unwrap();
        <[u8; 32]>::try_from(&*got).unwrap()
    }

    #[test]
    fn a_challenge_is_solved_checked_and_works_once() {
        let g = Guard::default();
        let secret = &fresh_secret()[..];
        let c = make_challenge(secret, 1000, 10);
        let n = solve(&c);
        assert_eq!(g.check_proof(secret, &c, n, 10, 1001), Ok(()));
        assert_eq!(
            g.check_proof(secret, &c, n, 10, 1001),
            Err("that challenge was already used")
        );
    }

    #[test]
    fn work_that_was_not_done_a_forged_or_old_challenge_or_an_easier_one_is_refused() {
        let g = Guard::default();
        let secret = &fresh_secret()[..];
        let c = make_challenge(secret, 1000, 12);
        // A counter that is plainly not enough work.
        let short = (0u64..)
            .find(|n| leading_zero_bits(&work(&c.nonce, *n)) < 12)
            .unwrap();
        assert_eq!(
            g.check_proof(secret, &c, short, 12, 1001),
            Err("not enough work was done")
        );
        let n = solve(&c);
        // Expired.
        assert!(g
            .check_proof(secret, &c, n, 12, 1000 + CHALLENGE_SECS + 1)
            .is_err());
        // Made by someone else.
        assert!(g.check_proof(&fresh_secret(), &c, n, 12, 1001).is_err());
        // Altered difficulty (a visitor asking for easier work).
        let mut easy = c.clone();
        easy.bits = 1;
        assert!(g.check_proof(secret, &easy, solve(&easy), 1, 1001).is_err());
        // The server now wants more than the challenge asked.
        assert!(g.check_proof(secret, &c, n, 16, 1001).is_err());
        // The answer to one challenge is no good for another: a counter that is not enough for the other nonce is refused.
        let other = make_challenge(secret, 1000, 12);
        let wrong = (0u64..)
            .find(|k| leading_zero_bits(&work(&other.nonce, *k)) < 12)
            .unwrap();
        assert!(g.check_proof(secret, &other, wrong, 12, 1001).is_err());
    }

    #[test]
    fn many_failures_in_a_minute_earn_a_block_that_ends_and_can_be_lifted() {
        let g = Guard::default();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        for i in 0..4 {
            assert!(!g.strike(ip, "wrong token", 5, 30, 1_000 + i));
        }
        assert!(!g.is_blocked(ip, 2_000));
        assert!(g.strike(ip, "wrong token", 5, 30, 1_100));
        assert!(g.is_blocked(ip, 2_000));
        assert_eq!(g.blocks(2_000)[0].2, "wrong token");
        assert!(!g.is_blocked(ip, 1_100 + 30 * 60_000 + 1), "the block ends");
        assert!(g.strike(ip, "x", 1, 1, 5_000_000));
        assert!(g.unblock(ip));
        assert!(!g.is_blocked(ip, 5_000_001));
    }

    #[test]
    fn blocks_from_many_addresses_do_not_pile_up() {
        let g = Guard::default();
        let ip = |i: usize| IpAddr::from([10, (i >> 16) as u8, (i >> 8) as u8, i as u8]);
        for i in 0..MAX_TRACKED {
            g.strike(ip(i), "x", 1, 1, 0);
        }
        // A minute later those have run out: a new block clears them instead of adding to them.
        g.strike(ip(MAX_TRACKED), "x", 1, 1, 120_000);
        assert_eq!(lock(&g.blocks).len(), 1);
        // Full of live blocks, it stays at the cap.
        for i in 0..=MAX_TRACKED {
            g.strike(ip(i), "x", 1, 10, 200_000 + i as i64);
        }
        assert_eq!(lock(&g.blocks).len(), MAX_TRACKED);
        assert!(g.is_blocked(ip(MAX_TRACKED), 200_000 + MAX_TRACKED as i64));
    }

    #[test]
    fn slow_failures_do_not_add_up_and_zero_turns_blocking_off() {
        let g = Guard::default();
        let ip: IpAddr = "203.0.113.10".parse().unwrap();
        for i in 0..20 {
            assert!(
                !g.strike(ip, "x", 5, 30, i * 61_000),
                "spread out, never five in a minute"
            );
        }
        assert!(!g.strike(ip, "x", 0, 30, 0));
    }

    #[test]
    fn sign_ups_are_capped_per_hour() {
        let g = Guard::default();
        assert!(g.may_join(2, 0));
        assert!(g.may_join(2, 1));
        assert!(!g.may_join(2, 2));
        assert!(g.may_join(2, 3_600_001), "the hour has passed");
    }

    #[test]
    fn the_bits_are_counted_right() {
        assert_eq!(leading_zero_bits(&[0, 0, 0xff]), 16);
        assert_eq!(leading_zero_bits(&[0x0f]), 4);
        assert_eq!(leading_zero_bits(&[0x80]), 0);
    }
}
