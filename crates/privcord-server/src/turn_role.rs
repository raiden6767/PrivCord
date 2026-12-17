//! The TURN role: relaying traffic for phones that cannot connect to each other directly.
//!
//! Credentials are short-lived: a user name that carries the moment it stops working, and a password that is a keyed hash
//! of it, so the server keeps no list of accounts and a leaked password stops working within the hour. (Fixed accounts can
//! also be set in the config, for apps that can only type a password in by hand.)

use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// The secret that signs credentials: made once and kept in the data folder.
pub fn load_or_make_secret(dir: &std::path::Path) -> Result<Vec<u8>, String> {
    load_or_make_secret_with(dir, &crate::record::Codec::plain())
}

/// The same, written through the settings' codec: encrypted at rest when a storage key is set (an older plain file is read, and
/// written again encrypted).
pub fn load_or_make_secret_with(
    dir: &std::path::Path,
    codec: &crate::record::Codec,
) -> Result<Vec<u8>, String> {
    let path = dir.join("turn-secret");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let line = text.trim();
        let hex = match codec.decode("turn-secret", line) {
            crate::record::Decoded::Payload(p) => Some(p),
            crate::record::Decoded::NeedsKey => {
                return Err(format!(
                    "{} is encrypted but no storage key is set (storage.key_file, or the storage.key_env variable)",
                    path.display()
                ))
            }
            // A plain secret (the shape before encryption was an option) is just the hex; an encrypted one that does not open
            // is the wrong key: nothing is replaced.
            crate::record::Decoded::Corrupt if line.starts_with("e1 ") => {
                return Err(format!(
                    "{} cannot be read with this storage key (nothing was changed)",
                    path.display()
                ))
            }
            crate::record::Decoded::Corrupt => Some(line.to_owned()),
        };
        if let Some(hex) = hex.filter(|h| h.len() == 64) {
            if codec.encrypts() && !line.starts_with("e1 ") {
                crate::fsutil::write_private_atomic(
                    &path,
                    codec.encode("turn-secret", &hex).as_bytes(),
                )?;
            }
            return Ok(hex.into_bytes());
        }
    }
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| format!("no randomness: {e}"))?;
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    crate::fsutil::create_private_dir(dir)?;
    let written = if codec.encrypts() {
        codec.encode("turn-secret", &hex)
    } else {
        hex.clone()
    };
    crate::fsutil::write_private_atomic(&path, written.as_bytes())?;
    Ok(hex.into_bytes())
}

fn password_for(secret: &[u8], username: &str) -> String {
    // HMAC accepts a key of any length, so this does not fail; if it ever did, no password could match.
    let Ok(mut mac) = <HmacSha256 as KeyInit>::new_from_slice(secret) else {
        return String::new();
    };
    mac.update(username.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
}

/// A user name and password valid for `ttl_secs` from `now_secs`.
pub fn issue(secret: &[u8], now_secs: u64, ttl_secs: u64) -> (String, String) {
    let mut tag = [0u8; 4];
    crate::fsutil::random(&mut tag);
    let tag: String = tag.iter().map(|b| format!("{b:02x}")).collect();
    let username = format!("{}:{tag}", now_secs.saturating_add(ttl_secs));
    let password = password_for(secret, &username);
    (username, password)
}

/// The password for `username` if it is one of ours and has not expired.
pub fn password_if_valid(secret: &[u8], username: &str, now_secs: u64) -> Option<String> {
    let (expires, _) = username.split_once(':')?;
    let expires: u64 = expires.parse().ok()?;
    (expires > now_secs).then(|| password_for(secret, username))
}

/// How many different source ports (about: devices or sessions) one address may use to log in to TURN at the same time.
/// The relay ports are a small pool (a few hundred); one login can otherwise open allocations from many ports and take
/// them all. A home or office network behind one address is still far below this.
pub const MAX_SESSIONS_PER_ADDRESS: usize = 32;

/// Source ports seen logging in, per address, for the last `SESSION_WINDOW`.
#[derive(Default, Debug)]
pub struct Sessions {
    seen: std::sync::Mutex<
        std::collections::HashMap<std::net::IpAddr, Vec<(u16, std::time::Instant)>>,
    >,
    /// Sessions one address may hold; 0 means `MAX_SESSIONS_PER_ADDRESS`.
    per_address: usize,
}

const SESSION_WINDOW: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// Addresses tracked at once: when that many are still active, a new one waits (spoofed sources cannot grow the table).
const MAX_ADDRESSES: usize = 4096;

impl Sessions {
    /// Sized for a pool of `ports` relay ports: one address may hold a sixteenth of it (4 to `MAX_SESSIONS_PER_ADDRESS`), so a
    /// handful of addresses cannot take every port of a small pool.
    pub fn for_pool(ports: usize) -> Self {
        Self {
            per_address: (ports / 16).clamp(4, MAX_SESSIONS_PER_ADDRESS),
            ..Self::default()
        }
    }

    /// Whether `ip` may log in from `port` now: a port already in use always may (a refresh), a new one only while the
    /// address holds fewer than `MAX_SESSIONS_PER_ADDRESS`.
    pub fn admit(&self, ip: std::net::IpAddr, port: u16, now: std::time::Instant) -> bool {
        self.check(ip, port, now, true)
    }

    /// Whether `admit` would let `ip` in from `port` now, without taking a slot. A login is only counted once the server
    /// has checked its password (`count_answer`): a forged request in someone else's name, with any password, must not
    /// fill their address's slots.
    pub fn would_admit(&self, ip: std::net::IpAddr, port: u16, now: std::time::Instant) -> bool {
        self.check(ip, port, now, false)
    }

    /// The server is answering an allocation (or its refresh) with success: its login was checked, so it now holds a slot.
    pub fn count_answer(&self, packet: &[u8], to: std::net::SocketAddr, now: std::time::Instant) {
        if is_allocation_success(packet) {
            self.check(to.ip(), to.port(), now, true);
        }
    }

    fn check(&self, ip: std::net::IpAddr, port: u16, now: std::time::Instant, take: bool) -> bool {
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Addresses that went quiet are forgotten, so the table cannot grow without end.
        // An IPv6 visitor holds a whole /64: that counts as one address, not billions.
        let group = crate::net::ip_group(ip);
        if seen.len() >= MAX_ADDRESSES && !seen.contains_key(&group) {
            seen.retain(|_, ports| {
                ports
                    .iter()
                    .any(|(_, at)| now.duration_since(*at) < SESSION_WINDOW)
            });
            if seen.len() >= MAX_ADDRESSES {
                return false;
            }
        }
        if !take && !seen.contains_key(&group) {
            return true;
        }
        let ports = seen.entry(group).or_default();
        ports.retain(|(_, at)| now.duration_since(*at) < SESSION_WINDOW);
        if let Some(entry) = ports.iter_mut().find(|(p, _)| *p == port) {
            if take {
                entry.1 = now;
            }
            return true;
        }
        let cap = if self.per_address == 0 {
            MAX_SESSIONS_PER_ADDRESS
        } else {
            self.per_address
        };
        if ports.len() >= cap {
            return false;
        }
        if take {
            ports.push((port, now));
        }
        true
    }
}

/// A STUN success answer to an Allocate (0x0103) or a Refresh (0x0104): sent only after the request's password checked out.
fn is_allocation_success(packet: &[u8]) -> bool {
    matches!(
        packet.get(..8),
        Some([0x01, 0x03 | 0x04, _, _, 0x21, 0x12, 0xa4, 0x42])
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn a_login_takes_a_slot_only_once_the_server_accepts_it() {
        let s = Sessions::for_pool(64); // 4 per address
        let ip: std::net::IpAddr = "203.0.113.9".parse().unwrap();
        let now = std::time::Instant::now();
        // Forged requests in this address's name, from many ports: none is answered with success, none takes a slot.
        for port in 1000..1100 {
            assert!(s.would_admit(ip, port, now));
        }
        let ok = [0x01, 0x03, 0, 0, 0x21, 0x12, 0xa4, 0x42, 0, 0, 0, 0];
        let refused = [0x01, 0x13, 0, 0, 0x21, 0x12, 0xa4, 0x42, 0, 0, 0, 0];
        s.count_answer(&refused, std::net::SocketAddr::new(ip, 2000), now);
        assert!(
            s.would_admit(ip, 5000, now),
            "an error answer takes nothing"
        );
        for port in 2000..2004 {
            s.count_answer(&ok, std::net::SocketAddr::new(ip, port), now);
        }
        assert!(
            !s.would_admit(ip, 5000, now),
            "four accepted logins fill it"
        );
        assert!(
            s.would_admit(ip, 2001, now),
            "a refresh from a counted port still may"
        );
    }

    #[test]
    fn one_address_holds_at_most_a_sixteenth_of_a_small_pool() {
        let s = Sessions::for_pool(249);
        let ip: std::net::IpAddr = std::net::Ipv4Addr::new(10, 0, 0, 1).into();
        let now = std::time::Instant::now();
        for port in 0..15 {
            assert!(s.admit(ip, port, now));
        }
        assert!(!s.admit(ip, 99, now), "the sixteenth is refused");
        assert!(s.admit(ip, 3, now), "a refresh still may");
    }

    #[test]
    fn the_session_table_stops_taking_new_addresses_when_full() {
        let s = Sessions::default();
        let now = std::time::Instant::now();
        for i in 0..MAX_ADDRESSES {
            let ip = std::net::Ipv4Addr::from(0x0a00_0000 + u32::try_from(i).unwrap());
            assert!(s.admit(ip.into(), 1, now));
        }
        let known = std::net::Ipv4Addr::from(0x0a00_0000);
        assert!(s.admit(known.into(), 2, now), "a known address still may");
        assert!(!s.admit(std::net::Ipv4Addr::new(9, 9, 9, 9).into(), 1, now));
        let later = now + SESSION_WINDOW + std::time::Duration::from_secs(1);
        assert!(
            s.admit(std::net::Ipv4Addr::new(9, 9, 9, 9).into(), 1, later),
            "quiet ones are forgotten"
        );
    }

    #[test]
    fn a_credential_works_until_it_expires_and_only_with_its_own_name() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let secret = &load_or_make_secret(a.path()).unwrap()[..];
        let other = load_or_make_secret(b.path()).unwrap();
        let (user, pass) = issue(secret, 1_000, 3_600);
        assert_eq!(
            password_if_valid(secret, &user, 1_000).as_deref(),
            Some(pass.as_str())
        );
        assert_eq!(
            password_if_valid(secret, &user, 4_599).as_deref(),
            Some(pass.as_str())
        );
        assert!(password_if_valid(secret, &user, 4_600).is_none(), "expired");
        assert!(
            password_if_valid(&other, &user, 1_000).is_some_and(|p| p != pass),
            "another server's secret gives another password"
        );
        assert!(password_if_valid(secret, "not-a-time:abc", 1_000).is_none());
        assert!(password_if_valid(secret, "nocolon", 1_000).is_none());
        // Changing the expiry changes the password: a name cannot be stretched.
        let stretched = user.replacen(
            &format!("{}:", 1_000 + 3_600),
            &format!("{}:", 9_999_999),
            1,
        );
        assert_ne!(password_if_valid(secret, &stretched, 1_000), Some(pass));
    }

    /// Where a TURN client must never be able to make the server send: one table, written from the IANA special-purpose
    /// address registries and the metadata services of the large clouds.
    #[test]
    fn the_destination_filter_refuses_every_special_purpose_and_metadata_address() {
        let refused = [
            // IPv4
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.100.100.200",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.1",
            "255.255.255.255",
            "192.0.0.8",
            "192.0.2.7",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.5",
            "192.88.99.1",
            "240.0.0.1",
            "168.63.129.16",
            // IPv6, and IPv4 dressed as IPv6
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "fec0::1",
            "feff::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
            "64:ff9b:1::1",
            "2002:7f00:1::1",
            "2002:a9fe:a9fe::1",
            "2001::1",
            "2001:db8::1",
            "3fff::1",
            "2001:2::1",
            "2001:10::1",
            "100::1",
            "5f00::1",
        ];
        for a in refused {
            let ip: std::net::IpAddr = a.parse().unwrap();
            assert!(is_blocked(ip), "{a} must not be reachable through TURN");
        }
        let allowed = [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "100.63.255.255",
            "100.128.0.1",
            "172.15.0.1",
            "172.32.0.1",
            "198.17.0.1",
            "198.20.0.1",
            "168.63.129.15",
            "168.63.129.17",
            "2606:4700:4700::1111",
            "2a00:1450:4001::1",
            "64:ff9b::808:808",
            "2002:808:808::1",
        ];
        for a in allowed {
            let ip: std::net::IpAddr = a.parse().unwrap();
            assert!(
                !is_blocked(ip),
                "{a} is an ordinary public address and must stay reachable"
            );
        }
    }
}

/// Whether a relayed packet may go to this address. A TURN server that relays to anywhere can be used to reach the
/// machine it runs on and the network behind it (a router's login page, a cloud provider's metadata service), so those are
/// refused unless the administrator says otherwise.
pub fn is_blocked(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_unspecified()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || o[0] == 0 // "this network"
                || (o[0] == 100 && (64..128).contains(&o[1])) // carrier-grade NAT
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // protocol assignments
                || (o[0] == 198 && (18..20).contains(&o[1])) // benchmarking
                || (o[0] == 192 && o[1] == 0 && o[2] == 2) // documentation (TEST-NET-1)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100) // documentation (TEST-NET-2)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113) // documentation (TEST-NET-3)
                || (o[0] == 192 && o[1] == 88 && o[2] == 99) // 6to4 relay anycast (deprecated)
                || o == [168, 63, 129, 16] // Azure's platform service (its metadata and wire server)
                || o[0] >= 240 // reserved
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_blocked(IpAddr::V4(v4));
            }
            let seg = v6.segments();
            let v4_of = |hi: u16, lo: u16| {
                std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8)
            };
            // Ways to write an IPv4 address inside an IPv6 one: what they point at is judged as the IPv4 address it is, so
            // a private address cannot be reached by dressing it up.
            if seg[0] == 0x2002 {
                // 6to4
                return is_blocked(IpAddr::V4(v4_of(seg[1], seg[2])));
            }
            if seg[0] == 0x0064 && seg[1] == 0xff9b {
                // NAT64: the well-known /96 stands for the IPv4 address in its last 32 bits; the local-use /48 is private.
                return seg[2] != 0
                    || seg[3..6].iter().any(|s| *s != 0)
                    || is_blocked(IpAddr::V4(v4_of(seg[6], seg[7])));
            }
            if seg[0] == 0x2001 && seg[1] == 0 {
                return true; // Teredo: tunnels to who-knows-where
            }
            if seg[0] == 0x2001 && seg[1] == 0x0db8 {
                return true; // documentation
            }
            if seg[0] == 0x3fff && seg[1] < 0x1000 {
                return true; // documentation (3fff::/20)
            }
            if seg[0] == 0x2001
                && (seg[1] == 2 || (seg[1] & 0xfff0) == 0x0010 || (seg[1] & 0xfff0) == 0x0020)
            {
                return true; // benchmarking (2001:2::/48), ORCHID (2001:10::/28) and ORCHIDv2 (2001:20::/28)
            }
            if seg[0] == 0x0100 && seg[1..4].iter().all(|s| *s == 0) {
                return true; // discard-only (100::/64)
            }
            if seg[0] == 0x5f00 {
                return true; // segment-routing SIDs
            }
            if seg[..6].iter().all(|s| *s == 0) {
                // ::a.b.c.d (deprecated IPv4-compatible)
                return is_blocked(IpAddr::V4(v4_of(seg[6], seg[7])));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00 // unique local
                || (seg[0] & 0xffc0) == 0xfe80 // link local
                || (seg[0] & 0xffc0) == 0xfec0 // site local (deprecated, but still routed inside some networks)
        }
    }
}

#[cfg(feature = "turn")]
pub mod server {
    use super::{is_blocked, password_if_valid};
    use crate::config::TurnConfig;
    use async_trait::async_trait;
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};
    use turn::auth::{generate_auth_key, AuthHandler};
    use turn::relay::relay_range::RelayAddressGeneratorRanges;
    use turn::relay::RelayAddressGenerator;
    use turn::server::config::{ConnConfig, ServerConfig};
    use turn::server::Server;
    use webrtc_util::vnet::net::Net;
    use webrtc_util::Conn;

    /// Whether the server's block list covers an address. Set once the web side exists (it owns the list).
    pub type BlockCheck =
        Arc<std::sync::OnceLock<Arc<dyn Fn(std::net::IpAddr) -> bool + Send + Sync>>>;

    struct Auth {
        blocked: BlockCheck,
        usage: Arc<crate::limits::Usage>,
        /// STUN-only: nobody gets a login, so nobody can allocate a relay (Binding needs none).
        stun_only: bool,
        secret: Vec<u8>,
        users: HashMap<String, String>,
        sessions: Arc<super::Sessions>,
    }

    impl AuthHandler for Auth {
        fn auth_handle(
            &self,
            username: &str,
            realm: &str,
            src: SocketAddr,
        ) -> Result<Vec<u8>, turn::Error> {
            if self.blocked.get().is_some_and(|f| f(src.ip())) {
                return Err(turn::Error::Other("this address is blocked".into()));
            }
            if self.stun_only {
                return Err(turn::Error::Other("this server only answers STUN".into()));
            }
            if self.usage.over_cap() {
                return Err(turn::Error::Other("traffic allowance used up".into()));
            }
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            // The name is checked before a session slot is taken, so junk logins cannot fill an address's slots.
            let password = match self.users.get(username) {
                Some(p) => p.clone(),
                None => password_if_valid(&self.secret, username, now)
                    .ok_or_else(|| turn::Error::Other("unknown or expired user".into()))?,
            };
            if !self
                .sessions
                .would_admit(src.ip(), src.port(), Instant::now())
            {
                return Err(turn::Error::Other(
                    "too many sessions from this address".into(),
                ));
            }
            Ok(generate_auth_key(username, realm, &password))
        }
    }

    /// One relayed connection: refuses to send to addresses it should not, and keeps to a speed limit.
    struct Guard {
        inner: Arc<dyn Conn + Send + Sync>,
        /// The relay ports in use, and this one's own, so the allocation can be taken off the list when it ends.
        live: LivePorts,
        port: u16,
        /// This server's address as phones see it. Traffic between two of our own allocations is delivered locally, because
        /// many routers (and some clouds) cannot loop a packet back to their own public address.
        public_ip: std::net::IpAddr,
        allow_private: bool,
        bucket: Option<Mutex<Bucket>>,
        /// One speed limit shared by every allocation (`max_total_kbps`): the per-allocation one can be multiplied by opening
        /// more allocations.
        total: Option<Arc<Mutex<Bucket>>>,
        usage: Arc<crate::limits::Usage>,
    }

    struct Bucket {
        tokens: f64,
        last: Instant,
        per_sec: f64,
    }

    impl Guard {
        /// A packet that came from this machine itself is, to everybody else, from the public address.
        fn is_live_port(&self, port: u16) -> bool {
            self.live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&port)
        }

        fn as_seen_from_outside(&self, from: SocketAddr) -> SocketAddr {
            // Only another allocation of ours can be the source: anything else on this machine that happens to use a
            // loopback address is not presented as a legitimate peer.
            if from.ip().is_loopback() && self.is_live_port(from.port()) {
                SocketAddr::new(self.public_ip, from.port())
            } else {
                from
            }
        }

        fn allows(&self, target: SocketAddr, len: usize) -> bool {
            if !self.allow_private && is_blocked(target.ip()) {
                return false;
            }
            // This allocation's own limit first: a packet it is over its limit for must not be charged to the limit all
            // allocations share, or one allocation sending far too fast would use up everybody's allowance.
            if let Some(b) = &self.bucket {
                if !take(b, len) {
                    return false;
                }
            }
            self.total.as_ref().is_none_or(|total| take(total, len))
        }
    }

    /// A shared speed limit for a test: every call takes from the same allowance.
    #[cfg(test)]
    pub fn test_total_limit(kbps: u64) -> impl Fn(usize) -> bool {
        let b = Mutex::new(Bucket {
            tokens: kbps as f64 * 125.0,
            last: Instant::now(),
            per_sec: kbps as f64 * 125.0,
        });
        move |len| take(&b, len)
    }

    /// Takes `len` bytes from a speed limit (a second's worth may be used at once); false when it is used up.
    fn take(b: &Mutex<Bucket>, len: usize) -> bool {
        let mut b = b.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let now = Instant::now();
        let burst = b.per_sec;
        b.tokens = (b.tokens + now.duration_since(b.last).as_secs_f64() * b.per_sec).min(burst);
        b.last = now;
        if b.tokens >= len as f64 {
            b.tokens -= len as f64;
            true
        } else {
            false
        }
    }

    #[async_trait]
    impl Conn for Guard {
        async fn connect(&self, addr: SocketAddr) -> webrtc_util::Result<()> {
            self.inner.connect(addr).await
        }
        async fn recv(&self, buf: &mut [u8]) -> webrtc_util::Result<usize> {
            self.inner.recv(buf).await
        }
        async fn recv_from(&self, buf: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
            loop {
                let (n, from) = self.inner.recv_from(buf).await?;
                let from = self.as_seen_from_outside(from);
                if self.allows(from, n) && self.usage.admit_turn(n, 0) {
                    return Ok((n, from));
                }
                if self.usage.over_cap() {
                    return Err(webrtc_util::Error::Other(
                        "traffic allowance used up".into(),
                    ));
                }
            }
        }
        async fn send(&self, buf: &[u8]) -> webrtc_util::Result<usize> {
            self.inner.send(buf).await
        }
        async fn send_to(&self, buf: &[u8], target: SocketAddr) -> webrtc_util::Result<usize> {
            if !self.allows(target, buf.len()) || !self.usage.admit_turn(0, buf.len()) {
                // Dropped, as a congested network would: the sender is told it went.
                return Ok(buf.len());
            }
            // To our own public address and another allocation's port: deliver it here instead (the receiving side maps it
            // back, see `recv_from`). Only for a live relay port: a client must not be able to aim a packet at any other
            // port on this machine's loopback (a local resolver, a database) by naming our public address.
            // Any other port on our own public address is dropped: it arrives on loopback (or the router's WAN side),
            // where firewalls let everything in, so it would reach services the firewall blocks from outside.
            if target.ip() == self.public_ip
                && !self.public_ip.is_loopback()
                && !self.is_live_port(target.port())
            {
                return Ok(buf.len());
            }
            let target = match (target.ip() == self.public_ip, self.public_ip) {
                (true, std::net::IpAddr::V4(_)) => {
                    SocketAddr::new(std::net::Ipv4Addr::LOCALHOST.into(), target.port())
                }
                _ => target,
            };
            self.inner.send_to(buf, target).await
        }
        fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
            self.inner.local_addr()
        }
        fn remote_addr(&self) -> Option<SocketAddr> {
            self.inner.remote_addr()
        }
        async fn close(&self) -> webrtc_util::Result<()> {
            self.inner.close().await
        }
        fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
            self
        }
    }

    /// The relay ports of the allocations that exist now (shared by every transport).
    type LivePorts = Arc<Mutex<std::collections::HashSet<u16>>>;

    /// The kernel's default UDP receive buffer (about 200 KB) holds some 200 packets: a burst of video or a file that arrives
    /// while this thread is busy overflows it and the packets are simply gone (2% of them in the 60-phone benchmark, against
    /// 0.08% for coturn, which asks for more). A larger buffer costs memory only while packets wait in it. The kernel caps
    /// the request at `net.core.rmem_max`, and a refusal is not an error: the default stays.
    const LISTEN_BUFFER: usize = 4 * 1024 * 1024;
    const RELAY_BUFFER: usize = 1024 * 1024;
    fn roomy_buffers(sock: &tokio::net::UdpSocket, bytes: usize) {
        let s = socket2::SockRef::from(sock);
        let _ = s.set_recv_buffer_size(bytes);
        let _ = s.set_send_buffer_size(bytes);
    }

    /// A listening socket that counts a login's session slot when the server answers its allocation with success, that
    /// is after its password was checked (`Sessions::count_answer`).
    struct Counted {
        inner: Arc<dyn Conn + Send + Sync>,
        sessions: Arc<super::Sessions>,
    }

    #[async_trait]
    impl Conn for Counted {
        async fn connect(&self, addr: SocketAddr) -> webrtc_util::Result<()> {
            self.inner.connect(addr).await
        }
        async fn recv(&self, buf: &mut [u8]) -> webrtc_util::Result<usize> {
            self.inner.recv(buf).await
        }
        async fn recv_from(&self, buf: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
            self.inner.recv_from(buf).await
        }
        async fn send(&self, buf: &[u8]) -> webrtc_util::Result<usize> {
            self.inner.send(buf).await
        }
        async fn send_to(&self, buf: &[u8], target: SocketAddr) -> webrtc_util::Result<usize> {
            self.sessions.count_answer(buf, target, Instant::now());
            self.inner.send_to(buf, target).await
        }
        fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
            self.inner.local_addr()
        }
        fn remote_addr(&self) -> Option<SocketAddr> {
            self.inner.remote_addr()
        }
        async fn close(&self) -> webrtc_util::Result<()> {
            self.inner.close().await
        }
        fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
            self.inner.as_any()
        }
    }

    struct Gen {
        inner: RelayAddressGeneratorRanges,
        allow_private: bool,
        kbps: u64,
        total: Option<Arc<Mutex<Bucket>>>,
        live: LivePorts,
        usage: Arc<crate::limits::Usage>,
    }

    #[async_trait]
    impl RelayAddressGenerator for Gen {
        fn validate(&self) -> Result<(), turn::Error> {
            self.inner.validate()
        }
        fn supports_family(&self, use_ipv4: bool) -> bool {
            self.inner.supports_family(use_ipv4)
        }
        async fn allocate_conn(
            &self,
            use_ipv4: bool,
            requested_port: u16,
        ) -> Result<(Arc<dyn Conn + Send + Sync>, SocketAddr), turn::Error> {
            let (conn, addr) = self.inner.allocate_conn(use_ipv4, requested_port).await?;
            if let Some(sock) = conn.as_any().downcast_ref::<tokio::net::UdpSocket>() {
                roomy_buffers(sock, RELAY_BUFFER);
            }
            let bucket = (self.kbps > 0).then(|| {
                Mutex::new(Bucket {
                    tokens: self.kbps as f64 * 125.0,
                    last: Instant::now(),
                    per_sec: self.kbps as f64 * 125.0,
                })
            });
            self.live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(addr.port());
            Ok((
                Arc::new(Guard {
                    inner: conn,
                    live: self.live.clone(),
                    port: addr.port(),
                    public_ip: self.inner.relay_address,
                    allow_private: self.allow_private,
                    bucket,
                    total: self.total.clone(),
                    usage: self.usage.clone(),
                }),
                addr,
            ))
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.port);
        }
    }

    /// A stand-in for a relay socket, for tests: remembers where packets were sent and plays back sources it is given.
    #[cfg(test)]
    #[derive(Clone, Default, Debug)]
    pub struct MockConn {
        sent: Arc<Mutex<Vec<SocketAddr>>>,
        incoming: Arc<Mutex<Vec<SocketAddr>>>,
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    impl MockConn {
        pub fn sent(&self) -> Vec<SocketAddr> {
            self.sent.lock().unwrap().clone()
        }
        pub fn queue_incoming(&self, a: SocketAddr) {
            self.incoming.lock().unwrap().push(a);
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    #[async_trait]
    impl Conn for MockConn {
        async fn connect(&self, _: SocketAddr) -> webrtc_util::Result<()> {
            Ok(())
        }
        async fn recv(&self, b: &mut [u8]) -> webrtc_util::Result<usize> {
            self.recv_from(b).await.map(|x| x.0)
        }
        async fn recv_from(&self, _: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
            let mut q = self.incoming.lock().unwrap();
            if q.is_empty() {
                return Err(webrtc_util::Error::ErrUseClosedNetworkConn);
            }
            Ok((0, q.remove(0)))
        }
        async fn send(&self, b: &[u8]) -> webrtc_util::Result<usize> {
            Ok(b.len())
        }
        async fn send_to(&self, b: &[u8], t: SocketAddr) -> webrtc_util::Result<usize> {
            self.sent.lock().unwrap().push(t);
            Ok(b.len())
        }
        fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
            Ok("0.0.0.0:0".parse().unwrap())
        }
        fn remote_addr(&self) -> Option<SocketAddr> {
            None
        }
        async fn close(&self) -> webrtc_util::Result<()> {
            Ok(())
        }
        fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
            self
        }
    }

    #[cfg(test)]
    #[allow(clippy::unwrap_used)]
    pub fn test_guard(inner: MockConn, public_ip: &str, live_ports: &[u16]) -> impl Conn {
        Guard {
            inner: Arc::new(inner),
            live: Arc::new(Mutex::new(live_ports.iter().copied().collect())),
            port: 0,
            public_ip: public_ip.parse().unwrap(),
            allow_private: false,
            bucket: None,
            total: None,
            usage: crate::limits::Usage::unlimited(),
        }
    }

    #[test]
    fn an_allocation_over_its_own_limit_does_not_use_up_the_shared_one() {
        let bucket = |kbps: f64| {
            Mutex::new(Bucket {
                tokens: kbps * 125.0,
                last: Instant::now(),
                per_sec: kbps * 125.0,
            })
        };
        let total = Arc::new(bucket(80.0)); // 10_000 bytes a second for everyone
        let guard = |own: f64| Guard {
            inner: Arc::new(MockConn::default()),
            live: Arc::new(Mutex::new(std::collections::HashSet::new())),
            port: 0,
            public_ip: "34.96.1.10"
                .parse()
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
            allow_private: false,
            bucket: Some(bucket(own)),
            total: Some(total.clone()),
            usage: crate::limits::Usage::unlimited(),
        };
        let (flood, call) = (guard(8.0), guard(40.0)); // 1_000 and 5_000 bytes a second
        let to: SocketAddr = "8.8.8.8:3478"
            .parse()
            .unwrap_or(SocketAddr::from(([8, 8, 8, 8], 3478)));
        let passed = (0..100).filter(|_| flood.allows(to, 500)).count();
        assert_eq!(passed, 2, "the flood gets its own second's worth");
        assert!(
            call.allows(to, 4_000),
            "and the other call still has the shared allowance"
        );
    }

    pub struct TurnServer {
        server: Server,
        /// Where the UDP side listens.
        pub addr: SocketAddr,
        /// Where TURN over TCP / over TLS listens, if enabled.
        pub tcp_addr: Option<SocketAddr>,
        pub tls_addr: Option<SocketAddr>,
        stop: tokio::sync::watch::Sender<bool>,
        listeners: Vec<tokio::task::JoinHandle<()>>,
    }

    impl std::fmt::Debug for TurnServer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("TurnServer")
        }
    }

    impl TurnServer {
        pub async fn close(&self) {
            let _ = self.stop.send(true);
            let _ = self.server.close().await;
        }

        /// Waits for the TCP and TLS listeners to finish (after `close`).
        pub async fn finish(self) {
            for l in self.listeners {
                let _ = l.await;
            }
        }
    }

    /// Starts the TURN server: UDP, and TURN over TCP and over TLS when asked. `public_ip` is what phones are told to send
    /// traffic to.
    pub async fn start(
        cfg: &TurnConfig,
        secret: Vec<u8>,
        public_ip: std::net::IpAddr,
        tls: Option<&crate::tls::Tls>,
        usage: Arc<crate::limits::Usage>,
        blocked: BlockCheck,
    ) -> Result<TurnServer, String> {
        let socket = tokio::net::UdpSocket::bind(&cfg.listen)
            .await
            .map_err(|e| format!("could not listen for TURN on {} (UDP): {e}", cfg.listen))?;
        roomy_buffers(&socket, LISTEN_BUFFER);
        let addr = socket.local_addr().map_err(|e| e.to_string())?;
        let users: HashMap<String, String> = cfg
            .users
            .iter()
            .filter_map(|u| u.split_once(':').map(|(n, p)| (n.to_owned(), p.to_owned())))
            .collect();
        // Every transport relays the same way: its own generator (they share the port range; a taken port is retried).
        let live: LivePorts = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let total = (cfg.max_total_kbps > 0).then(|| {
            Arc::new(Mutex::new(Bucket {
                tokens: cfg.max_total_kbps as f64 * 125.0,
                last: Instant::now(),
                per_sec: cfg.max_total_kbps as f64 * 125.0,
            }))
        });
        let generator = || -> Box<dyn RelayAddressGenerator + Send + Sync> {
            Box::new(Gen {
                inner: RelayAddressGeneratorRanges {
                    relay_address: public_ip,
                    // STUN-only never allocates, but the library wants a range.
                    min_port: if cfg.stun_only { 49152 } else { cfg.min_port },
                    max_port: if cfg.stun_only { 49152 } else { cfg.max_port },
                    max_retries: 20,
                    address: "0.0.0.0".into(),
                    net: Arc::new(Net::new(None)),
                },
                allow_private: cfg.allow_private_peers,
                kbps: cfg.max_kbps,
                total: total.clone(),
                live: live.clone(),
                usage: usage.clone(),
            })
        };
        let sessions = Arc::new(super::Sessions::for_pool(
            usize::from(cfg.max_port.saturating_sub(cfg.min_port)) + 1,
        ));
        let counted = |conn: Arc<dyn Conn + Send + Sync>| -> Arc<dyn Conn + Send + Sync> {
            Arc::new(Counted {
                inner: conn,
                sessions: sessions.clone(),
            })
        };
        let mut conn_configs = vec![ConnConfig {
            conn: counted(Arc::new(socket)),
            relay_addr_generator: generator(),
        }];
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let mut listeners = Vec::new();
        let stream_listener = |listen: &str, acceptor: Option<tokio_rustls::TlsAcceptor>| {
            let listen = listen.to_owned();
            let stopped = stopped.clone();
            async move {
                let tcp = tokio::net::TcpListener::bind(&listen)
                    .await
                    .map_err(|e| format!("could not listen for TURN on {listen} (TCP): {e}"))?;
                let local = tcp.local_addr().map_err(|e| e.to_string())?;
                let mux = crate::turn_stream::StreamMux::new(local);
                let task = crate::turn_stream::spawn_listener(mux.clone(), tcp, acceptor, stopped);
                Ok::<_, String>((mux, task, local))
            }
        };
        let (mut tcp_addr, mut tls_addr) = (None, None);
        if !cfg.tcp_listen.is_empty() {
            let (mux, task, local) = stream_listener(&cfg.tcp_listen, None).await?;
            conn_configs.push(ConnConfig {
                conn: counted(mux),
                relay_addr_generator: generator(),
            });
            listeners.push(task);
            tcp_addr = Some(local);
        }
        if !cfg.tls_listen.is_empty() {
            let tls = tls.ok_or("turn.tls_listen needs a certificate ([tls])")?;
            let (mux, task, local) =
                stream_listener(&cfg.tls_listen, Some(tls.turn.clone())).await?;
            conn_configs.push(ConnConfig {
                conn: counted(mux),
                relay_addr_generator: generator(),
            });
            listeners.push(task);
            tls_addr = Some(local);
        }
        let server = Server::new(ServerConfig {
            conn_configs,
            realm: cfg.realm.clone(),
            auth_handler: Arc::new(Auth {
                blocked,
                usage: usage.clone(),
                stun_only: cfg.stun_only,
                secret,
                users,
                sessions,
            }),
            channel_bind_timeout: Duration::from_secs(0),
            alloc_close_notify: None,
        })
        .await
        .map_err(|e| format!("could not start TURN: {e}"))?;
        Ok(TurnServer {
            server,
            addr,
            tcp_addr,
            tls_addr,
            stop,
            listeners,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod block_tests {
    use super::is_blocked;

    #[test]
    fn one_address_cannot_take_every_relay_port_with_one_login() {
        use super::{Sessions, MAX_SESSIONS_PER_ADDRESS};
        let (ip, other) = (
            "203.0.113.9".parse().unwrap(),
            "203.0.113.10".parse().unwrap(),
        );
        let now = std::time::Instant::now();
        let s = Sessions::default();
        for port in 0..MAX_SESSIONS_PER_ADDRESS as u16 {
            assert!(s.admit(ip, 40_000 + port, now));
        }
        // A new source port is refused; one already in use (a refresh) and another address are not.
        assert!(!s.admit(ip, 50_000, now));
        assert!(s.admit(ip, 40_000, now));
        assert!(s.admit(other, 50_000, now));
        // A whole IPv6 /64 is one visitor: other addresses of it share the limit.
        let six: std::net::IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let s = Sessions::default();
        for port in 0..MAX_SESSIONS_PER_ADDRESS as u16 {
            let host = format!("2001:db8:1:2::{:x}", port + 1).parse().unwrap();
            assert!(s.admit(host, 40_000 + port, now));
        }
        assert!(!s.admit(six, 50_000, now));
        // After the window the old ones are forgotten.
        let later = now + std::time::Duration::from_secs(11 * 60);
        assert!(s.admit(ip, 50_000, later));
    }

    #[test]
    fn the_machine_itself_and_the_networks_behind_it_are_off_limits() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.9",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.0.1",
            "::ffff:127.0.0.1",
            "255.255.255.255",
            // IPv4 addresses written inside IPv6 ones
            "2002:c0a8:0101::1",                    // 6to4 of 192.168.1.1
            "2002:7f00:0001::1",                    // 6to4 of 127.0.0.1
            "64:ff9b::a00:1",                       // NAT64 of 10.0.0.1
            "64:ff9b:1::1",                         // NAT64 local use
            "2001:0:4136:e378:8000:63bf:3fff:fdd2", // Teredo
            "2001:db8::1",                          // documentation
            "::10.0.0.1",                           // IPv4-compatible
            "::7f00:1",
        ] {
            assert!(is_blocked(bad.parse().unwrap()), "{bad} should be blocked");
        }
        for fine in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "100.63.255.255",
            "2606:4700::1111",
            "::ffff:8.8.8.8",
            "2002:0808:0808::1", // 6to4 of 8.8.8.8
            "64:ff9b::808:808",  // NAT64 of 8.8.8.8
        ] {
            assert!(
                !is_blocked(fine.parse().unwrap()),
                "{fine} should be allowed"
            );
        }
    }
}

#[cfg(all(test, feature = "turn"))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod local_delivery_tests {
    use super::server::{test_guard, test_total_limit, MockConn};
    use std::net::SocketAddr;
    use webrtc_util::Conn;

    #[test]
    fn one_allowance_is_shared_by_everything_that_takes_from_it() {
        // 8 kbit/s is 1000 bytes a second, once: however many allocations send, together they get no more.
        let allowance = test_total_limit(8);
        assert!(allowance(600));
        assert!(
            !allowance(600),
            "a second allocation cannot have its own 1000 bytes"
        );
        assert!(allowance(400));
    }

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[tokio::test]
    async fn a_packet_to_our_own_public_address_goes_to_loopback_only_for_a_live_relay_port() {
        let mock = MockConn::default();
        let g = test_guard(mock.clone(), "34.96.1.10", &[49300]);
        g.send_to(b"x", addr("34.96.1.10:49300")).await.unwrap();
        g.send_to(b"y", addr("34.96.1.10:53")).await.unwrap(); // not an allocation: dropped, never 127.0.0.1:53
        g.send_to(b"z", addr("8.8.8.8:53")).await.unwrap();
        g.send_to(b"w", addr("127.0.0.1:53")).await.unwrap(); // loopback itself is refused outright
        assert_eq!(
            mock.sent(),
            vec![addr("127.0.0.1:49300"), addr("8.8.8.8:53")]
        );
    }

    #[tokio::test]
    async fn a_live_relay_port_maps_to_the_public_address_and_other_private_packets_are_dropped() {
        let mock = MockConn::default();
        let g = test_guard(mock.clone(), "34.96.1.10", &[49300]);
        mock.queue_incoming(addr("127.0.0.1:49300"));
        mock.queue_incoming(addr("127.0.0.1:53")); // some other program on this machine
        mock.queue_incoming(addr("8.8.8.8:4000"));
        let mut buf = [0u8; 8];
        assert_eq!(
            g.recv_from(&mut buf).await.unwrap().1,
            addr("34.96.1.10:49300")
        );
        assert_eq!(g.recv_from(&mut buf).await.unwrap().1, addr("8.8.8.8:4000"));
    }
}
