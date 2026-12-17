//! The admin panel: who may manage this server, and what they can change while it runs.
//!
//! Admins sign in with a token (shown once when it is made, kept only as a hash). Three roles: an **owner** can do
//! everything including adding and removing admins; a **moderator** can change the Nostr rules, the access tokens and remove
//! events; a **viewer** can only look. Everything changed here is saved in `data_dir/admin.json` and applied at once. The
//! panel has its own listener (see `[admin]`), meant for localhost or a private network.

use crate::net::{now_ms, App};
use axum::{
    extract::{ConnectInfo, DefaultBodyLimit, Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Owner,
    Moderator,
    Viewer,
}

impl Role {
    fn can_change(self) -> bool {
        matches!(self, Self::Owner | Self::Moderator)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Admin {
    pub id: String,
    pub name: String,
    pub role: Role,
    hash: String,
    pub created: i64,
    #[serde(default)]
    pub last_used: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AccessToken {
    pub id: String,
    pub name: String,
    hash: String,
    pub created: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct PolicyJson {
    #[serde(default)]
    allowed_pubkeys: Vec<String>,
    #[serde(default)]
    blocked_pubkeys: Vec<String>,
    #[serde(default)]
    allowed_kinds: Vec<u64>,
    #[serde(default)]
    blocked_kinds: Vec<u64>,
}

/// Limits changed from the panel. Only what was changed is here; the rest follow the settings file.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct SettingsJson {
    #[serde(default)]
    keep_offline_messages: Option<bool>,
    #[serde(default)]
    frames_per_minute: Option<u64>,
    #[serde(default)]
    connections_per_address: Option<u64>,
    #[serde(default)]
    mailboxes_per_connection: Option<u64>,
    #[serde(default)]
    nostr_events_per_minute: Option<u64>,
    #[serde(default)]
    nostr_requests_per_minute: Option<u64>,
    #[serde(default)]
    nostr_keep_days: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct Stored {
    #[serde(default)]
    settings: Option<SettingsJson>,
    #[serde(default)]
    admins: Vec<Admin>,
    #[serde(default)]
    access_tokens: Vec<AccessToken>,
    /// The Nostr rules last saved from the panel; they win over the settings file.
    #[serde(default)]
    policy: Option<PolicyJson>,
    /// Why a public key, an event or an address was banned or blocked (kept for the management API's lists): keys like
    /// `pk:<hex>`, `ev:<hex>`, `ip:<address>`.
    #[serde(default)]
    reasons: std::collections::BTreeMap<String, String>,
    /// Addresses refused by the management API's `blockip`.
    #[serde(default)]
    blocked_ips: Vec<String>,
    /// Name, description and icon set through the management API.
    #[serde(default)]
    relay_info: Option<RelayInfo>,
    /// One-time codes an admin made for someone to get an access token at `/join` (hashes only).
    #[serde(default)]
    join_invites: Vec<JoinInvite>,
    /// One-time setup codes made with `admin-invite`: hashes only, each for one named admin, until it expires.
    #[serde(default)]
    invites: Vec<Invite>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
struct RelayInfo {
    name: Option<String>,
    description: Option<String>,
    icon: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct JoinInvite {
    id: String,
    hash: String,
    name: String,
    /// Seconds since 1970.
    expires: i64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Invite {
    hash: String,
    name: String,
    role: Role,
    /// Seconds since 1970.
    expires: i64,
}

fn sha_hex(s: &str) -> String {
    crate::nostr::event::hex(&Sha256::digest(s.as_bytes()))
}

/// A fresh secret: `prefix` and 43 URL-safe characters of randomness. Returns the secret and its hash.
fn new_secret(prefix: &str) -> (String, String) {
    use base64::Engine;
    let mut raw = [0u8; 32];
    crate::fsutil::random(&mut raw);
    let secret = format!(
        "{prefix}{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
    );
    let hash = sha_hex(&secret);
    (secret, hash)
}

/// How long a setup code works, and what it is made of: 20 letters and digits without look-alikes (about 99 bits).
const SETUP_CODE_SECS: i64 = 15 * 60;
const SETUP_ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

/// A one-time setup code like `abcd-efgh-jkmn-pqrs-tuvw` and its hash.
fn new_setup_code() -> (String, String) {
    // 248 = 8 x 31: bytes at or above it are skipped so every letter is equally likely.
    let limit = 248u8;
    let mut letters: Vec<char> = Vec::with_capacity(20);
    while letters.len() < 20 {
        let mut raw = [0u8; 32];
        crate::fsutil::random(&mut raw);
        for b in raw {
            if b < limit && letters.len() < 20 {
                if let Some(c) = SETUP_ALPHABET.get(usize::from(b) % SETUP_ALPHABET.len()) {
                    letters.push(char::from(*c));
                }
            }
        }
    }
    let code = letters
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-");
    let hash = sha_hex(&normalize_code(&code));
    (code, hash)
}

fn normalize_code(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn new_id() -> String {
    let mut b = [0u8; 6];
    crate::fsutil::random(&mut b);
    crate::nostr::event::hex(&b)
}

fn ct_eq_hex(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

pub struct AdminState {
    path: PathBuf,
    inner: Mutex<(Stored, Option<SystemTime>)>,
    app: Arc<App>,
    fails: Mutex<HashMap<IpAddr, (u32, i64)>>,
    /// The hash of the setup code that lets the first owner in, and when it stops working. Memory only: never written to disk.
    setup: Mutex<Option<(String, i64)>>,
    tls_self_signed: bool,
}

impl std::fmt::Debug for AdminState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AdminState")
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn mtime(p: &std::path::Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

impl AdminState {
    /// Opens (or starts) the admin accounts in `dir`. When there is no admin yet, a one-time setup code is returned (see
    /// `claim`); no token exists until it is used.
    pub fn open(
        dir: &std::path::Path,
        app: Arc<App>,
        tls_self_signed: bool,
    ) -> Result<(Arc<Self>, Option<String>), String> {
        crate::fsutil::create_private_dir(dir)?;
        let path = dir.join("admin.json");
        let stored: Stored = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Stored::default(),
            // Starting empty would drop every admin and hand out a new setup code.
            Err(e) => return Err(format!("could not read {}: {e}", path.display())),
        };
        let state = Arc::new(Self {
            inner: Mutex::new((stored, mtime(&path))),
            path,
            app,
            fails: Mutex::new(HashMap::new()),
            setup: Mutex::new(None),
            tls_self_signed,
        });
        // No admin yet: nobody is made and no token exists. A setup code that works once, for 15 minutes, lets the person
        // who runs the server claim ownership from the panel (the token is then shown once, in their browser).
        let first = if !state.has_valid_owner() {
            let (code, hash) = new_setup_code();
            *lock(&state.setup) = Some((hash, now_ms() / 1000 + SETUP_CODE_SECS));
            Some(code)
        } else {
            None
        };
        state.apply();
        Ok((state, first))
    }

    /// Makes a one-time setup code for another admin from the command line (works while the server runs: it notices the
    /// file changed). The person enters it on the panel's login page and gets their own token there: no long-lived secret
    /// is printed. Only the code's hash is kept.
    pub fn add_admin_invite_offline(
        dir: &std::path::Path,
        name: &str,
        role: Role,
    ) -> Result<String, String> {
        crate::fsutil::create_private_dir(dir)?;
        let path = dir.join("admin.json");
        let mut stored: Stored = match std::fs::read_to_string(&path) {
            Ok(t) => serde_json::from_str(&t).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(_) => Stored::default(),
        };
        let now = now_ms() / 1000;
        stored.invites.retain(|i| i.expires > now);
        let (code, hash) = new_setup_code();
        stored.invites.push(Invite {
            hash,
            name: name.chars().take(60).collect(),
            role,
            expires: now + SETUP_CODE_SECS,
        });
        write_atomic(&path, &stored)?;
        Ok(code)
    }

    /// Whether this admin's token has run out (`admin.token_days`; 0 means it never does).
    fn expired(&self, a: &Admin, now: i64) -> bool {
        let days = i64::from(self.app.cfg.admin.token_days);
        days > 0 && a.created + days * 86_400 <= now
    }

    /// An owner whose token still works. With none, a setup code is printed at start so the panel cannot be locked out.
    fn has_valid_owner(&self) -> bool {
        let now = now_ms() / 1000;
        lock(&self.inner)
            .0
            .admins
            .iter()
            .any(|a| a.role == Role::Owner && !self.expired(a, now))
    }

    /// Whether a setup code is waiting to be used (no admin yet and the code has not expired).
    fn setup_open(&self) -> bool {
        self.reload_if_changed();
        let now = now_ms() / 1000;
        let open = !self.has_valid_owner()
            && lock(&self.setup)
                .as_ref()
                .is_some_and(|(_, until)| *until > now);
        if !open {
            *lock(&self.setup) = None;
        }
        open
    }

    /// A setup code (printed at start, or made with `admin-invite`) makes an admin and returns their token, once. Wrong codes
    /// count like wrong tokens.
    #[allow(clippy::result_large_err)]
    fn claim(&self, ip: IpAddr, code: &str) -> Result<String, Response> {
        let now = now_ms() / 1000;
        {
            let mut f = lock(&self.fails);
            f.retain(|_, (_, until)| *until > now);
            if f.get(&ip).is_some_and(|(n, _)| *n >= 10) {
                return Err(text(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many wrong codes; wait a minute",
                ));
            }
        }
        let hash = sha_hex(&normalize_code(code));
        let wrong = || {
            lock(&self.fails).entry(ip).or_insert((0, now + 60)).0 += 1;
            text(
                StatusCode::UNAUTHORIZED,
                "that setup code is not right, or it has expired or been used",
            )
        };
        // The code printed at start (when there is no owner), or a one-time code made with `admin-invite`.
        let first_run = self.setup_open()
            && lock(&self.setup)
                .as_ref()
                .is_some_and(|(h, _)| ct_eq_hex(h, &hash));
        self.reload_if_changed();
        let (secret, token_hash) = new_secret("pca_");
        let mut g = lock(&self.inner);
        let (name, role) = if first_run {
            ("owner".to_owned(), Role::Owner)
        } else {
            g.0.invites.retain(|i| i.expires > now);
            let Some(i) = g.0.invites.iter().position(|i| ct_eq_hex(&i.hash, &hash)) else {
                drop(g);
                return Err(wrong());
            };
            let inv = g.0.invites.remove(i);
            (inv.name, inv.role)
        };
        // Tokens that have run out are dropped when a new one is made, so the list stays honest.
        g.0.admins.retain(|a| !self.expired(a, now));
        g.0.admins.push(Admin {
            id: new_id(),
            name,
            role,
            hash: token_hash,
            created: now,
            last_used: 0,
        });
        if let Err(e) = self.save(&mut g) {
            return Err(text(StatusCode::INTERNAL_SERVER_ERROR, &e));
        }
        drop(g);
        if first_run {
            *lock(&self.setup) = None; // one use
        }
        Ok(secret)
    }

    /// Replaces the signed-in admin's own token (the old one stops working at once) and starts a new lifetime.
    fn rotate(&self, id: &str) -> Result<String, String> {
        let (secret, hash) = new_secret("pca_");
        let mut g = lock(&self.inner);
        let now = now_ms() / 1000;
        let a =
            g.0.admins
                .iter_mut()
                .find(|a| a.id == id)
                .ok_or("no such admin")?;
        let (old_hash, old_created) = (std::mem::replace(&mut a.hash, hash), a.created);
        a.created = now;
        if let Err(e) = self.save(&mut g) {
            // The new token was never shown: keep the old one working instead of locking this admin out until a restart.
            if let Some(a) = g.0.admins.iter_mut().find(|a| a.id == id) {
                a.hash = old_hash;
                a.created = old_created;
            }
            return Err(e);
        }
        Ok(secret)
    }

    /// The NIP-86 management API: one call. `method` and `params` are as the client sent them. The result goes back as
    /// `{"result": ...}`, an error as `{"error": "..."}`. Whatever is changed is saved with the panel's settings, applied at once
    /// and kept across restarts.
    pub fn nip86(&self, method: &str, params: &[Value]) -> Result<Value, String> {
        const METHODS: [&str; 18] = [
            "supportedmethods",
            "banpubkey",
            "listbannedpubkeys",
            "allowpubkey",
            "listallowedpubkeys",
            "listeventsneedingmoderation",
            "allowevent",
            "banevent",
            "listbannedevents",
            "changerelayname",
            "changerelaydescription",
            "changerelayicon",
            "allowkind",
            "disallowkind",
            "listallowedkinds",
            "blockip",
            "unblockip",
            "listblockedips",
        ];
        let n = self
            .app
            .relay
            .as_ref()
            .and_then(|r| r.nostr())
            .ok_or("the Nostr role is off")?
            .clone();
        let text = |i: usize| -> Result<String, String> {
            params
                .get(i)
                .and_then(Value::as_str)
                .map(|s| s.trim().to_owned())
                .ok_or_else(|| format!("parameter {} must be text", i + 1))
        };
        let reason = |i: usize| {
            params
                .get(i)
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(200)
                .collect::<String>()
        };
        let key = |i: usize| -> Result<String, String> {
            let k = text(i)?.to_lowercase();
            crate::nostr::event::unhex::<32>(&k)
                .map(|_| k.clone())
                .ok_or_else(|| "a public key or event id is 64 hex characters".to_owned())
        };
        let mut g = lock(&self.inner);
        // The rules as they are now: those saved, else those from the settings file.
        let mut p = g.0.policy.clone().unwrap_or_else(|| {
            let cur = n.policy();
            let hexes = |s: &std::collections::HashSet<[u8; 32]>| {
                let mut v: Vec<String> = s.iter().map(|k| crate::nostr::event::hex(k)).collect();
                v.sort();
                v
            };
            let mut ak: Vec<u64> = cur.allowed_kinds.iter().copied().collect();
            ak.sort_unstable();
            let mut bk: Vec<u64> = cur.blocked_kinds.iter().copied().collect();
            bk.sort_unstable();
            PolicyJson {
                allowed_pubkeys: hexes(&cur.allowed_pubkeys),
                blocked_pubkeys: hexes(&cur.blocked_pubkeys),
                allowed_kinds: ak,
                blocked_kinds: bk,
            }
        });
        let list = |items: Vec<(String, String)>, name: &str| -> Value {
            Value::Array(
                items
                    .into_iter()
                    .map(|(k, r)| json!({ name: k, "reason": r }))
                    .collect(),
            )
        };
        let result = match method {
            "supportedmethods" => json!(METHODS),
            "banpubkey" => {
                let k = key(0)?;
                p.allowed_pubkeys.retain(|x| *x != k);
                if !p.blocked_pubkeys.contains(&k) {
                    p.blocked_pubkeys.push(k.clone());
                }
                g.0.reasons.insert(format!("pk:{k}"), reason(1));
                json!(true)
            }
            "allowpubkey" => {
                let k = key(0)?;
                p.blocked_pubkeys.retain(|x| *x != k);
                if !p.allowed_pubkeys.contains(&k) {
                    p.allowed_pubkeys.push(k.clone());
                }
                g.0.reasons.insert(format!("pk:{k}"), reason(1));
                json!(true)
            }
            "listbannedpubkeys" => list(
                p.blocked_pubkeys
                    .iter()
                    .map(|k| {
                        (
                            k.clone(),
                            g.0.reasons
                                .get(&format!("pk:{k}"))
                                .cloned()
                                .unwrap_or_default(),
                        )
                    })
                    .collect(),
                "pubkey",
            ),
            "listallowedpubkeys" => list(
                p.allowed_pubkeys
                    .iter()
                    .map(|k| {
                        (
                            k.clone(),
                            g.0.reasons
                                .get(&format!("pk:{k}"))
                                .cloned()
                                .unwrap_or_default(),
                        )
                    })
                    .collect(),
                "pubkey",
            ),
            "listeventsneedingmoderation" => json!([]),
            "banevent" => {
                let id = key(0)?;
                n.ban_event(&id);
                g.0.reasons.insert(format!("ev:{id}"), reason(1));
                json!(true)
            }
            "allowevent" => {
                let id = key(0)?;
                n.unban_event(&id);
                g.0.reasons.remove(&format!("ev:{id}"));
                json!(true)
            }
            "listbannedevents" => list(
                n.banned_events()
                    .into_iter()
                    .map(|id| {
                        let r =
                            g.0.reasons
                                .get(&format!("ev:{id}"))
                                .cloned()
                                .unwrap_or_default();
                        (id, r)
                    })
                    .collect(),
                "id",
            ),
            "changerelayname" | "changerelaydescription" | "changerelayicon" => {
                let v = text(0)?.chars().take(500).collect::<String>();
                let info = g.0.relay_info.get_or_insert_with(RelayInfo::default);
                match method {
                    "changerelayname" => info.name = Some(v),
                    "changerelaydescription" => info.description = Some(v),
                    _ => info.icon = Some(v),
                }
                json!(true)
            }
            "allowkind" | "disallowkind" => {
                let k = params
                    .first()
                    .and_then(Value::as_u64)
                    .filter(|k| *k <= 65_535)
                    .ok_or("a kind is a number from 0 to 65535")?;
                if method == "allowkind" {
                    p.blocked_kinds.retain(|x| *x != k);
                    if !p.allowed_kinds.contains(&k) {
                        p.allowed_kinds.push(k);
                    }
                } else {
                    p.allowed_kinds.retain(|x| *x != k);
                    // Taken off the allow list alone, the last allowed kind left it empty, which accepts every kind.
                    if !p.blocked_kinds.contains(&k) {
                        p.blocked_kinds.push(k);
                    }
                }
                json!(true)
            }
            "listallowedkinds" => json!(p.allowed_kinds),
            "blockip" => {
                let ip: std::net::IpAddr = text(0)?
                    .parse()
                    .map_err(|_| "that is not an IP address".to_owned())?;
                let s = ip.to_string();
                if !g.0.blocked_ips.contains(&s) {
                    g.0.blocked_ips.push(s.clone());
                }
                g.0.reasons.insert(format!("ip:{s}"), reason(1));
                json!(true)
            }
            "unblockip" => {
                let ip: std::net::IpAddr = text(0)?
                    .parse()
                    .map_err(|_| "that is not an IP address".to_owned())?;
                let s = ip.to_string();
                g.0.blocked_ips.retain(|x| *x != s);
                g.0.reasons.remove(&format!("ip:{s}"));
                json!(true)
            }
            "listblockedips" => list(
                g.0.blocked_ips
                    .iter()
                    .map(|ip| {
                        (
                            ip.clone(),
                            g.0.reasons
                                .get(&format!("ip:{ip}"))
                                .cloned()
                                .unwrap_or_default(),
                        )
                    })
                    .collect(),
                "ip",
            ),
            other => return Err(format!("method not supported: {other}")),
        };
        // What changed is kept and applied: the rules, the blocked addresses and the relay's name.
        if !method.starts_with("list") && method != "supportedmethods" {
            n.set_policy(policy_from_json(&p));
            g.0.policy = Some(p);
            self.save(&mut g)?;
            drop(g);
            self.apply();
        }
        Ok(result)
    }

    fn save(&self, g: &mut MutexGuard<'_, (Stored, Option<SystemTime>)>) -> Result<(), String> {
        write_atomic(&self.path, &g.0)?;
        g.1 = mtime(&self.path);
        Ok(())
    }

    /// Pushes what is saved into the running server: the access tokens and the Nostr rules.
    /// Hands out an access token for someone who signed up by themselves (`abuse.join`); at most `cap_total` such tokens exist.
    pub fn issue_signup_token(&self, label: &str, cap_total: usize) -> Result<String, String> {
        let mut g = lock(&self.inner);
        if g.0
            .access_tokens
            .iter()
            .filter(|t| t.name.starts_with("sign-up "))
            .count()
            >= cap_total
        {
            return Err("sign-ups are full for now".into());
        }
        let (secret, hash) = new_secret("pcs_");
        g.0.access_tokens.push(AccessToken {
            id: new_id(),
            name: format!("sign-up {label}"),
            hash,
            created: now_ms() / 1000,
        });
        self.save(&mut g)?;
        drop(g);
        self.apply();
        Ok(secret)
    }

    /// A one-time code for someone to get an access token at `/join` (shown once, kept as a hash).
    pub fn make_join_invite(&self, name: &str, days: i64) -> Result<(String, String), String> {
        let name = clean_name(Some(&json!(name)))?;
        let mut g = lock(&self.inner);
        let now = now_ms() / 1000;
        g.0.join_invites.retain(|i| i.expires > now);
        if g.0.join_invites.len() >= 200 {
            return Err("that is plenty of invites; wait for some to be used or expire".into());
        }
        let (code, hash) = new_secret("pci_");
        let id = new_id();
        g.0.join_invites.push(JoinInvite {
            id: id.clone(),
            hash,
            name,
            expires: now + days.clamp(1, 30) * 86_400,
        });
        self.save(&mut g)?;
        Ok((id, code))
    }

    /// Uses an invite up: it works once, and gives an access token.
    pub fn redeem_join_invite(&self, code: &str, cap_total: usize) -> Result<String, String> {
        let hash = sha_hex(code.trim());
        let now = now_ms() / 1000;
        let mut g = lock(&self.inner);
        let Some(i) =
            g.0.join_invites
                .iter()
                .position(|i| i.expires > now && ct_eq_hex(&i.hash, &hash))
        else {
            return Err("that invite is not valid (it may have been used or expired)".into());
        };
        if g.0
            .access_tokens
            .iter()
            .filter(|t| t.name.starts_with("sign-up "))
            .count()
            >= cap_total
        {
            return Err("sign-ups are full for now".into());
        }
        let inv = g.0.join_invites.remove(i);
        let (secret, thash) = new_secret("pcs_");
        g.0.access_tokens.push(AccessToken {
            id: new_id(),
            name: format!("sign-up {}", inv.name),
            hash: thash,
            created: now,
        });
        self.save(&mut g)?;
        drop(g);
        self.apply();
        Ok(secret)
    }

    pub fn list_join_invites(&self) -> Vec<Value> {
        let now = now_ms() / 1000;
        lock(&self.inner)
            .0
            .join_invites
            .iter()
            .filter(|i| i.expires > now)
            .map(|i| json!({ "id": i.id, "name": i.name, "expires": i.expires }))
            .collect()
    }

    pub fn remove_join_invite(&self, id: &str) -> Result<bool, String> {
        let mut g = lock(&self.inner);
        let before = g.0.join_invites.len();
        g.0.join_invites.retain(|i| i.id != id);
        let removed = g.0.join_invites.len() != before;
        if removed {
            self.save(&mut g)?;
        }
        Ok(removed)
    }

    fn apply(&self) {
        let g = lock(&self.inner);
        let extra: Vec<[u8; 32]> =
            g.0.access_tokens
                .iter()
                .filter_map(|t| crate::nostr::event::unhex::<32>(&t.hash))
                .collect();
        self.app.set_extra_tokens(&extra);
        let ips: std::collections::HashSet<std::net::IpAddr> =
            g.0.blocked_ips
                .iter()
                .filter_map(|s| s.parse().ok())
                .collect();
        self.app.set_blocked_ips(ips);
        if let (Some(i), Some(n)) = (
            &g.0.relay_info,
            self.app.relay.as_ref().and_then(|r| r.nostr()),
        ) {
            n.set_info(i.name.clone(), i.description.clone(), i.icon.clone());
        }
        if let (Some(p), Some(n)) = (&g.0.policy, self.app.relay.as_ref().and_then(|r| r.nostr())) {
            n.set_policy(policy_from_json(p));
        }
        if let (Some(s), Some(r)) = (&g.0.settings, self.app.relay.as_ref()) {
            use std::sync::atomic::Ordering::Relaxed;
            let l = r.limits();
            if let Some(v) = s.keep_offline_messages {
                l.keep_offline.store(v, Relaxed);
            }
            if let Some(v) = s.frames_per_minute {
                l.frames_per_minute.store(v, Relaxed);
            }
            if let Some(v) = s.connections_per_address {
                l.connections_per_address
                    .store(usize::try_from(v).unwrap_or(usize::MAX), Relaxed);
            }
            if let Some(v) = s.mailboxes_per_connection {
                l.mailboxes_per_connection
                    .store(usize::try_from(v).unwrap_or(usize::MAX), Relaxed);
            }
            if let Some(n) = r.nostr() {
                let nl = n.limits();
                if let Some(v) = s.nostr_events_per_minute {
                    nl.events_per_minute.store(v, Relaxed);
                }
                if let Some(v) = s.nostr_requests_per_minute {
                    nl.requests_per_minute.store(v, Relaxed);
                }
                if let Some(v) = s.nostr_keep_days {
                    nl.keep_days.store(v, Relaxed);
                }
            }
        }
    }

    fn reload_if_changed(&self) {
        let now = mtime(&self.path);
        let changed = lock(&self.inner).1 != now;
        if changed {
            if let Some(stored) = std::fs::read_to_string(&self.path)
                .ok()
                .and_then(|t| serde_json::from_str::<Stored>(&t).ok())
            {
                *lock(&self.inner) = (stored, now);
                self.apply();
            }
        }
    }

    #[allow(clippy::result_large_err)] // the error is the HTTP answer itself, built once and returned
    /// Who is calling. Wrong tokens are counted per address and, after too many, refused for a while.
    fn authenticate(&self, headers: &HeaderMap, ip: IpAddr) -> Result<Admin, Response> {
        let now = now_ms() / 1000;
        {
            let mut f = lock(&self.fails);
            f.retain(|_, (_, until)| *until > now);
            if f.get(&ip).is_some_and(|(n, _)| *n >= 10) {
                return Err(text(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too many wrong tokens; wait a minute",
                ));
            }
        }
        self.reload_if_changed();
        let presented = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        let hash = sha_hex(presented);
        let mut g = lock(&self.inner);
        // Every admin is compared, without stopping at the first match.
        let mut found: Option<usize> = None;
        for (i, a) in g.0.admins.iter().enumerate() {
            if ct_eq_hex(&a.hash, &hash) {
                found = Some(i);
            }
        }
        let Some(i) = found else {
            drop(g);
            let mut f = lock(&self.fails);
            let e = f.entry(ip).or_insert((0, now + 60));
            e.0 += 1;
            return Err(text(
                StatusCode::UNAUTHORIZED,
                "sign in with an admin token",
            ));
        };
        let Some(admin) = g.0.admins.get_mut(i) else {
            return Err(text(
                StatusCode::UNAUTHORIZED,
                "sign in with an admin token",
            ));
        };
        if self.expired(admin, now) {
            return Err(text(
                StatusCode::UNAUTHORIZED,
                "that token has expired: make a new one with a setup code",
            ));
        }
        // (last_used is kept in memory only: writing the file on every request would be wasteful)
        admin.last_used = now;
        Ok(admin.clone())
    }
}

fn write_atomic(path: &std::path::Path, stored: &Stored) -> Result<(), String> {
    let text = serde_json::to_string_pretty(stored).map_err(|e| e.to_string())?;
    crate::fsutil::write_private_atomic(path, text.as_bytes())
}

fn policy_from_json(p: &PolicyJson) -> crate::nostr::Policy {
    let keys = |v: &[String]| {
        v.iter()
            .filter_map(|s| crate::nostr::event::unhex::<32>(s))
            .collect()
    };
    crate::nostr::Policy {
        allowed_pubkeys: keys(&p.allowed_pubkeys),
        blocked_pubkeys: keys(&p.blocked_pubkeys),
        allowed_kinds: p.allowed_kinds.iter().copied().collect(),
        blocked_kinds: p.blocked_kinds.iter().copied().collect(),
    }
}

fn text(code: StatusCode, msg: &str) -> Response {
    (code, Json(json!({ "error": msg }))).into_response()
}

#[derive(Clone, Debug)]
pub struct AdminApp {
    pub state: Arc<AdminState>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Need {
    Read,
    Change,
    Owner,
}

#[allow(clippy::result_large_err)] // the error is the HTTP answer itself
fn guard(
    a: &AdminApp,
    headers: &HeaderMap,
    addr: SocketAddr,
    need: Need,
) -> Result<Admin, Response> {
    let admin = a.state.authenticate(
        headers,
        crate::net::client_addr(
            addr,
            headers,
            &a.state.app.cfg.server,
            &a.state.app.trusted_proxies,
        ),
    )?;
    let ok = match need {
        Need::Read => true,
        Need::Change => admin.role.can_change(),
        Need::Owner => admin.role == Role::Owner,
    };
    if ok {
        Ok(admin)
    } else {
        Err(text(StatusCode::FORBIDDEN, "your role cannot do that"))
    }
}

macro_rules! admin_or_return {
    ($a:expr, $h:expr, $addr:expr, $need:expr) => {
        match guard(&$a, &$h, $addr, $need) {
            Ok(x) => x,
            Err(r) => return r,
        }
    };
}

fn public_admin(a: &Admin) -> Value {
    json!({ "id": a.id, "name": a.name, "role": a.role, "created": a.created, "last_used": a.last_used })
}

async fn setup_status(State(a): State<AdminApp>) -> Response {
    Json(json!({ "open": a.state.setup_open() })).into_response()
}

async fn setup_claim(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let code = body.get("code").and_then(Value::as_str).unwrap_or("");
    let who = crate::net::client_addr(
        addr,
        &headers,
        &a.state.app.cfg.server,
        &a.state.app.trusted_proxies,
    );
    match a.state.claim(who, code) {
        Ok(token) => Json(json!({ "token": token })).into_response(),
        Err(r) => r,
    }
}

async fn me(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let me = admin_or_return!(a, headers, addr, Need::Read);
    let days = i64::from(a.state.app.cfg.admin.token_days);
    let left = (days > 0).then(|| ((me.created + days * 86_400 - now_ms() / 1000) / 86_400).max(0));
    Json(json!({ "name": me.name, "role": me.role, "days_left": left })).into_response()
}

/// The signed-in admin replaces their own token: the old one stops working at once, the new one is shown once.
async fn rotate_me(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let me = admin_or_return!(a, headers, addr, Need::Read);
    match a.state.rotate(&me.id) {
        Ok(token) => Json(json!({ "token": token })).into_response(),
        Err(e) => text(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

async fn overview(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let app = &a.state.app;
    let c = &app.cfg;
    let host = if !c.tls.domain.is_empty() {
        c.tls.domain.clone()
    } else if !matches!(c.turn.public_ip.trim(), "" | "auto") {
        c.turn.public_ip.clone()
    } else {
        "YOUR-SERVER".to_owned()
    };
    let port_of = |listen: &str| listen.rsplit(':').next().unwrap_or("").to_owned();
    let https = !c.tls.https_listen.is_empty();
    let relay_url = if https {
        let p = port_of(&c.tls.https_listen);
        if p == "443" {
            format!("wss://{host}")
        } else {
            format!("wss://{host}:{p}")
        }
    } else {
        format!("ws://{host}:{}", port_of(&c.server.listen))
    };
    let from_panel = lock(&a.state.inner).0.access_tokens.len();
    let mut warnings: Vec<Value> = Vec::new();
    if !app.requires_token() && c.relay.enabled {
        warnings.push(json!({ "text": "Anyone who finds this server can use it: no access tokens are set. Make a token under People to make it private.", "go": "people" }));
    }
    if c.admin
        .listen
        .parse::<SocketAddr>()
        .is_ok_and(|s| !s.ip().is_loopback())
        && !c.admin.tls
    {
        warnings.push(json!({ "text": "This panel is served over plain HTTP on a non-local address: tokens travel unencrypted. Use localhost, a VPN, or turn on admin.tls.", "go": null }));
    }
    if a.state.tls_self_signed {
        warnings.push(json!({ "text": "The TLS certificate is self-signed: apps and browsers will not trust it. Use real certificate files for production.", "go": null }));
    }
    if c.turn.enabled
        && !c.turn.stun_only
        && c.turn.tcp_listen.is_empty()
        && c.turn.tls_listen.is_empty()
    {
        warnings.push(json!({ "text": "TURN accepts UDP only: phones on networks that block UDP cannot use it. Set turn.tcp_listen and turn.tls_listen.", "go": null }));
    }
    if c.nostr.enabled && c.nostr.allowed_pubkeys.is_empty() && !app.requires_token() {
        warnings.push(json!({ "text": "The Nostr side accepts events from anyone. Set allowed authors under Rules if this relay is for your own use.", "go": "rules" }));
    }
    let damaged = app.relay.as_ref().map_or(0, |r| {
        r.queue_corrupt()
            + r.nostr()
                .and_then(|n| n.store())
                .map_or(0, |s| s.corrupt_lines())
    });
    if damaged > 0 {
        warnings.push(json!({ "text": format!("{damaged} damaged records were skipped when the server started: the files had been changed or corrupted. A copy of each damaged file was kept next to it (named .damaged-…)."), "go": null }));
    }
    let mut counters = app.relay.as_ref().map_or(json!({}), |r| r.health());
    if let Some(o) = counters.as_object_mut() {
        o.remove("ok");
    }
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptime_secs": app.started.elapsed().as_secs(),
        "roles": { "relay": c.relay.enabled, "nostr": c.nostr.enabled, "turn": app.turn.is_some() },
        "access": { "private": app.requires_token(), "from_settings_file": c.server.access_tokens.len(), "from_panel": from_panel },
        "addresses": {
            "relay": relay_url,
            "nostr": c.nostr.enabled.then(|| relay_url.clone()),
            "turn": app.turn.as_ref().map(|(_, urls)| urls),
            // The TURN port also answers STUN (no login), so the same server is a STUN server for the apps' address lookup.
            "stun": app.turn.as_ref().map(|(_, urls)| {
                urls.iter()
                    .filter(|u| u.starts_with("turn:") && !u.contains('?'))
                    .map(|u| u.replacen("turn:", "stun:", 1))
                    .collect::<Vec<_>>()
            }),
        },
        "tls": { "https": https, "self_signed": a.state.tls_self_signed },
        "storage": { "encrypted": c.storage.encrypt, "checksums": c.storage.checksums, "damaged_records": damaged },
        "limits": {
            "max_connections_per_address": c.relay.max_conns_per_ip, "messages_kept_at_most": c.relay.max_queued,
            "store_and_forward": c.relay.store_and_forward, "nostr_durable": c.nostr.durable,
        },
        "counters": counters,
        "warnings": warnings,
    }))
    .into_response()
}

/// What is wrong or at risk, in plain words (the Home page's health card).
async fn health_checks(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let app = &a.state.app;
    let list = crate::health::checks(app, &app.cfg.server.data_dir, a.state.tls_self_signed);
    Json(crate::health::checks_json(&list)).into_response()
}

/// The same, as a text file to download and send to whoever is helping.
async fn health_report(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let app = &a.state.app;
    let body = crate::health::report_text(app, &app.cfg.server.data_dir, a.state.tls_self_signed);
    let name = format!(
        "privcord-health-{}.txt",
        crate::health::civil(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs())
        )
        .0
    );
    (
        [
            ("content-type", "text/plain; charset=utf-8".to_owned()),
            (
                "content-disposition",
                format!("attachment; filename=\"{name}\""),
            ),
            ("cache-control", "no-store".to_owned()),
        ],
        body,
    )
        .into_response()
}

fn protocols_view(a: &AdminApp) -> Value {
    let app = &a.state.app;
    let dir = &app.cfg.server.data_dir;
    let panel = crate::protocols::Panel::load(dir);
    json!({
        "protocols": crate::protocols::describe(&app.cfg, &panel),
        "limits": crate::protocols::limits(&app.cfg, &panel),
        "usage": app.usage.snapshot(),
        "data_bytes": crate::health::data_bytes(dir),
        "last_error": crate::protocols::last_error(dir),
    })
}

async fn get_protocols(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    Json(protocols_view(&a)).into_response()
}

/// Changes what the server runs and its limits, then restarts it (about a second) with the new choices. Owners only. A key
/// that is `null` goes back to the settings file's value. If the new choices cannot start, the server returns to the last that
/// worked and the panel shows why.
async fn put_protocols(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let app = &a.state.app;
    let dir = &app.cfg.server.data_dir;
    let Some(change) = body.as_object() else {
        return text(StatusCode::BAD_REQUEST, "send an object");
    };
    let mut merged =
        serde_json::to_value(crate::protocols::Panel::load(dir)).unwrap_or(Value::Null);
    if let Some(m) = merged.as_object_mut() {
        for (k, v) in change {
            m.insert(k.clone(), v.clone());
        }
    }
    let panel = match crate::protocols::Panel::from_json(&merged) {
        Ok(p) => p,
        Err(e) => return text(StatusCode::BAD_REQUEST, &e),
    };
    // The same checks as at start-up, on the settings these choices would give.
    let mut candidate = app.cfg.clone();
    panel.apply(&mut candidate);
    let problems = candidate.problems();
    if !problems.is_empty() {
        return text(StatusCode::BAD_REQUEST, &problems.join("; "));
    }
    if let Err(e) = panel.save(dir) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    // Answer first: the restart closes this listener.
    let app = app.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        app.restart.notify_one();
    });
    (StatusCode::ACCEPTED, Json(json!({ "restarting": true }))).into_response()
}

/// Live numbers (memory, disk, connections, events), read every few seconds by the panel if the person turned them on.
async fn live_numbers(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let app = &a.state.app;
    let mut resp = Json(crate::health::live(app, &app.cfg.server.data_dir)).into_response();
    resp.headers_mut().insert(
        "cache-control",
        "no-store"
            .parse()
            .unwrap_or_else(|_| axum::http::HeaderValue::from_static("no-store")),
    );
    resp
}

fn nostr_of(a: &AdminApp) -> Option<&Arc<crate::nostr::Nostr>> {
    a.state.app.relay.as_ref().and_then(|r| r.nostr())
}

async fn get_policy(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let Some(n) = nostr_of(&a) else {
        return text(StatusCode::NOT_FOUND, "the Nostr role is off");
    };
    let p = n.policy();
    let hexes = |s: &std::collections::HashSet<[u8; 32]>| {
        let mut v: Vec<String> = s.iter().map(|k| crate::nostr::event::hex(k)).collect();
        v.sort();
        v
    };
    let kinds = |s: &std::collections::HashSet<u64>| {
        let mut v: Vec<u64> = s.iter().copied().collect();
        v.sort_unstable();
        v
    };
    Json(json!({
        "allowed_pubkeys": hexes(&p.allowed_pubkeys), "blocked_pubkeys": hexes(&p.blocked_pubkeys),
        "allowed_kinds": kinds(&p.allowed_kinds), "blocked_kinds": kinds(&p.blocked_kinds),
    }))
    .into_response()
}

async fn put_policy(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let Some(n) = nostr_of(&a) else {
        return text(StatusCode::NOT_FOUND, "the Nostr role is off");
    };
    let keys = |k: &str| -> Result<Vec<String>, String> {
        let list = body
            .get(k)
            .and_then(Value::as_array)
            .ok_or(format!("{k} must be a list"))?;
        let mut out = Vec::new();
        for v in list.iter().take(10_000) {
            let s = v
                .as_str()
                .ok_or(format!("{k} holds something that is not text"))?
                .trim()
                .to_lowercase();
            if crate::nostr::event::unhex::<32>(&s).is_none() {
                return Err(format!("\"{s}\" is not a 64-character hex public key"));
            }
            out.push(s);
        }
        Ok(out)
    };
    let kinds = |k: &str| -> Result<Vec<u64>, String> {
        let list = body
            .get(k)
            .and_then(Value::as_array)
            .ok_or(format!("{k} must be a list"))?;
        list.iter()
            .take(10_000)
            .map(|v| {
                v.as_u64().filter(|n| *n <= 65_535).ok_or(format!(
                    "{k} holds a kind that is not a number from 0 to 65535"
                ))
            })
            .collect()
    };
    let parsed = (|| -> Result<PolicyJson, String> {
        Ok(PolicyJson {
            allowed_pubkeys: keys("allowed_pubkeys")?,
            blocked_pubkeys: keys("blocked_pubkeys")?,
            allowed_kinds: kinds("allowed_kinds")?,
            blocked_kinds: kinds("blocked_kinds")?,
        })
    })();
    let p = match parsed {
        Ok(p) => p,
        Err(e) => return text(StatusCode::BAD_REQUEST, &e),
    };
    n.set_policy(policy_from_json(&p));
    let mut g = lock(&a.state.inner);
    g.0.policy = Some(p);
    if let Err(e) = a.state.save(&mut g) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(json!({ "ok": true })).into_response()
}

fn settings_view(a: &AdminApp) -> Value {
    use std::sync::atomic::Ordering::Relaxed;
    let app = &a.state.app;
    let relay = app.relay.as_ref();
    let nostr = relay.and_then(|r| r.nostr());
    json!({
        "relay": relay.map(|r| json!({
            "keep_offline_messages": r.limits().keep_offline.load(Relaxed) && r.store_and_forward(),
            "can_keep_offline_messages": r.store_and_forward(),
            "frames_per_minute": r.limits().frames_per_minute.load(Relaxed),
            "connections_per_address": r.limits().connections_per_address.load(Relaxed),
            "mailboxes_per_connection": r.limits().mailboxes_per_connection.load(Relaxed),
            "stored_messages": r.queued(),
        })),
        "nostr": nostr.map(|n| json!({
            "events_per_minute": n.limits().events_per_minute.load(Relaxed),
            "requests_per_minute": n.limits().requests_per_minute.load(Relaxed),
            "keep_days": n.limits().keep_days.load(Relaxed),
            "stored_events": n.store().map_or(0, crate::nostr::store::Store::len),
        })),
    })
}

async fn get_settings(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    Json(settings_view(&a)).into_response()
}

async fn put_settings(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    // Each value is checked against a sensible range; only what is present is changed.
    let num = |k: &str, lo: u64, hi: u64| -> Result<Option<u64>, String> {
        match body.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .filter(|n| (lo..=hi).contains(n))
                .map(Some)
                .ok_or(format!("{k} must be a whole number from {lo} to {hi}")),
        }
    };
    let parsed = (|| -> Result<SettingsJson, String> {
        Ok(SettingsJson {
            keep_offline_messages: match body.get("keep_offline_messages") {
                None | Some(Value::Null) => None,
                Some(v) => Some(
                    v.as_bool()
                        .ok_or("keep_offline_messages must be true or false")?,
                ),
            },
            frames_per_minute: num("frames_per_minute", 10, 1_000_000)?,
            connections_per_address: num("connections_per_address", 1, 10_000)?,
            mailboxes_per_connection: num("mailboxes_per_connection", 1, 1_000)?,
            nostr_events_per_minute: num("nostr_events_per_minute", 0, 100_000)?,
            nostr_requests_per_minute: num("nostr_requests_per_minute", 0, 100_000)?,
            nostr_keep_days: num("nostr_keep_days", 0, 3_650)?,
        })
    })();
    let new = match parsed {
        Ok(n) => n,
        Err(e) => return text(StatusCode::BAD_REQUEST, &e),
    };
    {
        let mut g = lock(&a.state.inner);
        let cur = g.0.settings.get_or_insert_with(SettingsJson::default);
        macro_rules! take {
            ($f:ident) => {
                if new.$f.is_some() {
                    cur.$f = new.$f;
                }
            };
        }
        take!(keep_offline_messages);
        take!(frames_per_minute);
        take!(connections_per_address);
        take!(mailboxes_per_connection);
        take!(nostr_events_per_minute);
        take!(nostr_requests_per_minute);
        take!(nostr_keep_days);
        if let Err(e) = a.state.save(&mut g) {
            return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
        }
    }
    a.state.apply();
    Json(settings_view(&a)).into_response()
}

/// Removing data cannot be undone, so the request has to say it is meant.
fn confirmed(body: &Value) -> bool {
    body.get("confirm").and_then(Value::as_bool) == Some(true)
}

async fn clear_messages(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    if !confirmed(&body) {
        return text(
            StatusCode::BAD_REQUEST,
            "send {\"confirm\": true} to remove every stored message",
        );
    }
    let Some(r) = a.state.app.relay.as_ref() else {
        return text(StatusCode::NOT_FOUND, "the relay is off");
    };
    match r.clear_stored(now_ms()) {
        Ok(n) => Json(json!({ "removed": n })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e })),
        )
            .into_response(),
    }
}

async fn clear_nostr(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    if !confirmed(&body) {
        return text(
            StatusCode::BAD_REQUEST,
            "send {\"confirm\": true} to remove every stored Nostr event",
        );
    }
    let Some(n) = nostr_of(&a) else {
        return text(StatusCode::NOT_FOUND, "the Nostr role is off");
    };
    Json(json!({ "removed": n.clear_events() })).into_response()
}

async fn ban_event(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let Some(n) = nostr_of(&a) else {
        return text(StatusCode::NOT_FOUND, "the Nostr role is off");
    };
    match n.ban_event(id.trim()) {
        None => text(StatusCode::BAD_REQUEST, "an event id is 64 hex characters"),
        Some(was_there) => Json(json!({ "ok": true, "removed": was_there })).into_response(),
    }
}

async fn list_tokens(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let g = lock(&a.state.inner);
    let list: Vec<Value> =
        g.0.access_tokens
            .iter()
            .map(|t| json!({ "id": t.id, "name": t.name, "created": t.created }))
            .collect();
    Json(
        json!({ "tokens": list, "from_settings_file": a.state.app.cfg.server.access_tokens.len() }),
    )
    .into_response()
}

fn clean_name(v: Option<&Value>) -> Result<String, String> {
    let s = v.and_then(Value::as_str).unwrap_or("").trim().to_owned();
    if s.is_empty() || s.chars().count() > 60 || s.chars().any(char::is_control) {
        return Err("give it a name of 1 to 60 characters".into());
    }
    Ok(s)
}

async fn add_token(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let name = match clean_name(body.get("name")) {
        Ok(n) => n,
        Err(e) => return text(StatusCode::BAD_REQUEST, &e),
    };
    let (secret, hash) = new_secret("pcs_");
    let mut g = lock(&a.state.inner);
    if g.0.access_tokens.len() >= 500 {
        return text(
            StatusCode::BAD_REQUEST,
            "that is plenty of tokens; remove some first",
        );
    }
    let id = new_id();
    g.0.access_tokens.push(AccessToken {
        id: id.clone(),
        name,
        hash,
        created: now_ms() / 1000,
    });
    if let Err(e) = a.state.save(&mut g) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    drop(g);
    a.state.apply();
    Json(json!({ "id": id, "token": secret, "note": "this is the only time the token is shown" }))
        .into_response()
}

async fn del_token(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let mut g = lock(&a.state.inner);
    // Removing the last token opens the server to everyone, so that has to be said out loud.
    if g.0.access_tokens.len() == 1
        && g.0.access_tokens.iter().any(|t| t.id == id)
        && a.state.app.cfg.server.access_tokens.is_empty()
        && q.get("open").map(String::as_str) != Some("true")
    {
        return text(
            StatusCode::CONFLICT,
            "this is the last token: removing it opens the server to anyone (add open=true to confirm)",
        );
    }
    let before = g.0.access_tokens.len();
    g.0.access_tokens.retain(|t| t.id != id);
    if g.0.access_tokens.len() == before {
        return text(StatusCode::NOT_FOUND, "no such token");
    }
    if let Err(e) = a.state.save(&mut g) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    drop(g);
    a.state.apply();
    Json(json!({ "ok": true })).into_response()
}

// ---- trust between servers (see `identity`) ----

fn trust_view(app: &App) -> Value {
    let me = app.identity.public_hex();
    let now = now_ms() / 1000;
    app.trust_view(|t| {
        let roots: Vec<Value> = t
            .roots
            .iter()
            .map(|r| {
                json!({ "key": r.key, "fingerprint": crate::identity::fingerprint(&r.key), "name": r.name, "url": r.url, "added": r.added,
                        "vouches": t.vouches.iter().filter(|v| v.issuer == r.key && v.expires > now).count() })
            })
            .collect();
        let mine: Vec<Value> = t
            .vouches
            .iter()
            .filter(|v| v.issuer == me && v.expires > now)
            .map(|v| json!({ "subject": v.subject, "fingerprint": crate::identity::fingerprint(&v.subject), "name": v.name, "expires": v.expires }))
            .collect();
        let revoked: Vec<Value> = t
            .revocations
            .iter()
            .filter(|r| r.issuer == me)
            .map(|r| json!({ "subject": r.subject, "fingerprint": crate::identity::fingerprint(&r.subject), "reason": r.reason }))
            .collect();
        json!({
            "key": me,
            "fingerprint": crate::identity::fingerprint(&me),
            "trusted": roots,
            "vouched_by_me": mine,
            "revoked_by_me": revoked,
            "statements_known": { "vouches": t.vouches.len(), "revocations": t.revocations.len() },
        })
    })
}

async fn get_trust(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    Json(trust_view(&a.state.app)).into_response()
}

/// Is this key trusted? (`?key=`)
async fn check_trust(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let key = q.get("key").map(String::as_str).unwrap_or("");
    let me = a.state.app.identity.public_hex();
    let v = a
        .state
        .app
        .trust_view(|t| t.evaluate(&me, key, now_ms() / 1000));
    Json(match v {
        crate::identity::Verdict::Trusted(path) => json!({ "verdict": "trusted", "path": path }),
        crate::identity::Verdict::Revoked { by, reason } => {
            json!({ "verdict": "revoked", "by": by, "reason": reason })
        }
        crate::identity::Verdict::Unknown => json!({ "verdict": "unknown" }),
    })
    .into_response()
}

/// Trusting a server takes its fingerprint typed in by the operator, who got it from the other operator out loud or on paper:
/// that is what stops a fake server being added by pasting whatever a web page says.
async fn add_trusted(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let s = |k: &str| {
        body.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let (key, name, url) = (s("key").to_lowercase(), s("name"), s("url"));
    let typed: String = s("fingerprint")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    if typed.is_empty() || typed != crate::identity::fingerprint(&key).replace(' ', "") {
        return text(
            StatusCode::BAD_REQUEST,
            "type the fingerprint the other operator gave you (the first 20 characters of its key); it does not match this key",
        );
    }
    if !url.is_empty() && !(url.starts_with("http://") || url.starts_with("https://")) {
        return text(
            StatusCode::BAD_REQUEST,
            "the address must start with http:// or https://",
        );
    }
    let now = now_ms() / 1000;
    if key == a.state.app.identity.public_hex() {
        return text(StatusCode::BAD_REQUEST, "that is this server's own key");
    }
    match a
        .state
        .app
        .trust_edit(|t| t.add_root(&key, &name, &url, now))
    {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => text(StatusCode::BAD_REQUEST, &e),
    }
}

async fn del_trusted(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    match a.state.app.trust_edit(|t| {
        if t.remove_root(&key) {
            Ok(())
        } else {
            Err("that server is not in the list".into())
        }
    }) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => text(StatusCode::NOT_FOUND, &e),
    }
}

async fn vouch_for(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let subject = body
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let days = body
        .get("days")
        .and_then(Value::as_i64)
        .unwrap_or(90)
        .clamp(1, 365);
    let now = now_ms() / 1000;
    let app = &a.state.app;
    match app.trust_edit(|t| {
        let v = app.identity.vouch(&subject, &name, now, days * 86_400)?;
        t.accept_vouch(v, now);
        Ok(())
    }) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => text(StatusCode::BAD_REQUEST, &e),
    }
}

async fn withdraw_vouch(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let me = a.state.app.identity.public_hex();
    match a.state.app.trust_edit(|t| {
        if t.withdraw_vouch(&me, &key) {
            Ok(())
        } else {
            Err("you have not vouched for that server".into())
        }
    }) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => text(StatusCode::NOT_FOUND, &e),
    }
}

async fn revoke_server(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let subject = body
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let reason = body
        .get("reason")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned();
    let now = now_ms() / 1000;
    let app = &a.state.app;
    match app.trust_edit(|t| {
        let r = app.identity.revoke(&subject, &reason, now)?;
        t.remove_root(&subject);
        t.withdraw_vouch(&app.identity.public_hex(), &subject);
        t.accept_revocation(r);
        Ok(())
    }) {
        Ok(()) => Json(json!({ "ok": true })).into_response(),
        Err(e) => text(StatusCode::BAD_REQUEST, &e),
    }
}

async fn refresh_trust(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let reports = crate::peers::refresh(&a.state.app).await;
    Json(json!({ "servers": reports.iter().map(|r| json!({ "key": r.key, "name": r.name, "ok": r.ok, "message": r.message })).collect::<Vec<_>>() }))
        .into_response()
}

/// The tunnel, both ends: the home servers connected to this edge (if it is one), and this server's own tunnel to an edge.
async fn get_edge(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let app = &a.state.app;
    let name = |k: &str| {
        app.trust_view(|t| {
            t.roots
                .iter()
                .find(|r| r.key == k)
                .map(|r| r.name.clone())
                .unwrap_or_default()
        })
    };
    let t = &app.cfg.tunnel;
    let status = app.tunnel.home();
    // What to give friends: the edge's address with the port it assigned.
    let host = t
        .edge
        .split("://")
        .nth(1)
        .unwrap_or("")
        .split('/')
        .next()
        .unwrap_or("")
        .rsplit_once(':')
        .map_or_else(
            || {
                t.edge
                    .split("://")
                    .nth(1)
                    .unwrap_or("")
                    .split('/')
                    .next()
                    .unwrap_or("")
                    .to_owned()
            },
            |(h, _)| h.to_owned(),
        );
    Json(json!({
        "enabled": app.cfg.edge.enabled,
        "homes": app.tunnel.homes(name),
        "tunnel": {
            "configured": !t.edge.is_empty(),
            "edge": t.edge,
            "edge_fingerprint": crate::identity::fingerprint(&t.edge_key),
            "status": status,
            "public_address": status.port.map(|p| format!("{host}:{p}")),
        },
    }))
    .into_response()
}

// ---- keeping bad actors out (see `abuse`) ----

async fn get_abuse(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    let app = &a.state.app;
    let c = &app.cfg.abuse;
    let now = now_ms();
    let signups = lock(&a.state.inner)
        .0
        .access_tokens
        .iter()
        .filter(|t| t.name.starts_with("sign-up "))
        .count();
    let blocks: Vec<Value> = app
        .guard
        .blocks(now)
        .into_iter()
        .map(|(ip, until, why)| json!({ "address": ip.to_string(), "minutes_left": ((until - now) / 60_000).max(1), "reason": why }))
        .collect();
    Json(json!({
        "settings": { "join": c.join, "pow_bits": c.pow_bits, "join_per_hour": c.join_per_hour, "join_max_total": c.join_max_total,
                      "auto_block": c.auto_block, "block_strikes": c.block_strikes, "block_minutes": c.block_minutes },
        "signups": signups,
        "invites": a.state.list_join_invites(),
        "blocks": blocks,
    }))
    .into_response()
}

async fn make_invite(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    let name = body.get("name").and_then(Value::as_str).unwrap_or("");
    let days = body.get("days").and_then(Value::as_i64).unwrap_or(7);
    match a.state.make_join_invite(name, days) {
        Ok((id, code)) => Json(
            json!({ "id": id, "code": code, "note": "this is the only time the code is shown" }),
        )
        .into_response(),
        Err(e) => text(StatusCode::BAD_REQUEST, &e),
    }
}

async fn del_invite(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    match a.state.remove_join_invite(&id) {
        Ok(true) => Json(json!({ "ok": true })).into_response(),
        Ok(false) => text(StatusCode::NOT_FOUND, "no such invite"),
        Err(e) => text(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

async fn del_block(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(ip): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Change);
    match ip.parse::<IpAddr>() {
        Ok(ip) if a.state.app.guard.unblock(ip) => Json(json!({ "ok": true })).into_response(),
        Ok(_) => text(StatusCode::NOT_FOUND, "that address is not blocked"),
        Err(_) => text(StatusCode::BAD_REQUEST, "not an address"),
    }
}

// ---- scheduled backups (see `backups`) ----

fn backups_view(app: &App) -> Value {
    let plan = crate::backups::Plan::load(&app.cfg.server.data_dir);
    let targets: Vec<Value> = plan
        .targets
        .iter()
        .map(|d| {
            let detail = match d.kind.as_str() {
                "folder" => d.path.clone(),
                _ => {
                    d.s3.as_ref()
                        .map(|t| {
                            format!(
                                "{} / {}{}",
                                t.endpoint,
                                t.bucket,
                                if t.prefix.is_empty() {
                                    String::new()
                                } else {
                                    format!(" / {}", t.prefix)
                                }
                            )
                        })
                        .unwrap_or_default()
                }
            };
            json!({ "id": d.id, "name": d.name, "kind": d.kind, "detail": detail })
        })
        .collect();
    json!({
        "enabled": plan.enabled, "every_hours": plan.every_hours, "keep": plan.keep,
        "passphrase_set": !plan.passphrase.is_empty(), "targets": targets, "last": plan.last,
        "running": app.backups_running(),
    })
}

async fn get_backups(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Read);
    Json(backups_view(&a.state.app)).into_response()
}

/// Turns scheduled backups on or off and sets how often and how many are kept. The first time it is turned on a passphrase is made
/// and shown once: it is needed to restore, and the server keeps it only so unattended runs work.
async fn put_backups(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let dir = &a.state.app.cfg.server.data_dir;
    let mut plan = crate::backups::Plan::load(dir);
    if let Some(v) = body.get("every_hours").and_then(Value::as_u64) {
        if !(1..=24 * 90).contains(&v) {
            return text(
                StatusCode::BAD_REQUEST,
                "how often: between 1 hour and 90 days",
            );
        }
        plan.every_hours = u32::try_from(v).unwrap_or(24);
    }
    if let Some(v) = body.get("keep").and_then(Value::as_u64) {
        if !(1..=365).contains(&v) {
            return text(
                StatusCode::BAD_REQUEST,
                "how many to keep: between 1 and 365",
            );
        }
        plan.keep = u32::try_from(v).unwrap_or(7);
    }
    let mut shown = None;
    if let Some(on) = body.get("enabled").and_then(Value::as_bool) {
        if on && plan.targets.is_empty() {
            return text(
                StatusCode::BAD_REQUEST,
                "add a destination first (a folder or a storage bucket)",
            );
        }
        if on && plan.passphrase.is_empty() {
            plan.passphrase = crate::backups::new_passphrase();
            shown = Some(plan.passphrase.clone());
        }
        plan.enabled = on;
    }
    if let Err(e) = plan.save(dir) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    let mut v = backups_view(&a.state.app);
    if let (Some(p), Some(o)) = (shown, v.as_object_mut()) {
        o.insert("passphrase_once".into(), json!(p));
    }
    Json(v).into_response()
}

async fn new_backup_passphrase(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let dir = &a.state.app.cfg.server.data_dir;
    let mut plan = crate::backups::Plan::load(dir);
    plan.passphrase = crate::backups::new_passphrase();
    if let Err(e) = plan.save(dir) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(json!({ "passphrase_once": plan.passphrase, "note": "backups made before this one need the old passphrase" })).into_response()
}

async fn add_backup_target(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let dir = a.state.app.cfg.server.data_dir.clone();
    // A field that is not there is not made up: it stays `None`, and a destination that needs it is refused.
    let s = |k: &str| {
        body.get(k)
            .and_then(Value::as_str)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    let name = match clean_name(body.get("name")) {
        Ok(n) => n,
        Err(e) => return text(StatusCode::BAD_REQUEST, &e),
    };
    let mut dest = crate::backups::Dest {
        id: crate::backups::new_id(),
        name,
        kind: s("kind").unwrap_or_default(),
        path: String::new(),
        s3: None,
    };
    match dest.kind.as_str() {
        "folder" => {
            let Some(path) = s("path") else {
                return text(StatusCode::BAD_REQUEST, "give the folder's full path");
            };
            dest.path = path;
            let (p, d) = (dest.path.clone(), dir.clone());
            match tokio::task::spawn_blocking(move || crate::backups::check_folder(&p, &d)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return text(StatusCode::BAD_REQUEST, &e),
                Err(e) => return text(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
            }
        }
        "s3" => {
            let (Some(endpoint), Some(region), Some(bucket), Some(access_key), Some(secret_key)) = (
                s("endpoint"),
                s("region"),
                s("bucket"),
                s("access_key"),
                s("secret_key"),
            ) else {
                return text(
                    StatusCode::BAD_REQUEST,
                    "the endpoint, region, bucket, access key and secret key are all needed",
                );
            };
            let t = crate::s3::Target {
                endpoint,
                region,
                bucket,
                access_key,
                secret_key,
                prefix: s("prefix").unwrap_or_default(),
            };
            // The storage is tried with a small test object before it is accepted, so a wrong key is found now, not at 3 a.m.
            if let Err(e) = crate::s3::test(&t).await {
                return text(
                    StatusCode::BAD_REQUEST,
                    &format!("could not use that storage: {e}"),
                );
            }
            dest.s3 = Some(t);
        }
        _ => return text(StatusCode::BAD_REQUEST, "kind must be \"folder\" or \"s3\""),
    }
    let mut plan = crate::backups::Plan::load(&dir);
    if plan.targets.len() >= 10 {
        return text(StatusCode::BAD_REQUEST, "ten destinations is plenty");
    }
    plan.targets.push(dest);
    if let Err(e) = plan.save(&dir) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(backups_view(&a.state.app)).into_response()
}

async fn del_backup_target(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let dir = &a.state.app.cfg.server.data_dir;
    let mut plan = crate::backups::Plan::load(dir);
    let before = plan.targets.len();
    plan.targets.retain(|d| d.id != id);
    if plan.targets.len() == before {
        return text(StatusCode::NOT_FOUND, "no such destination");
    }
    if plan.targets.is_empty() {
        plan.enabled = false;
    }
    if let Err(e) = plan.save(dir) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(backups_view(&a.state.app)).into_response()
}

/// Makes a backup now, in the background; the panel reads the result from the same page.
async fn backup_now(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    if a.state.app.backups_running() {
        return text(StatusCode::CONFLICT, "a backup is already running");
    }
    let app = a.state.app.clone();
    tokio::spawn(async move {
        let _ = crate::backups::run_now(&app).await;
    });
    (StatusCode::ACCEPTED, Json(json!({ "started": true }))).into_response()
}

async fn list_admins(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let g = lock(&a.state.inner);
    Json(json!({ "admins": g.0.admins.iter().map(public_admin).collect::<Vec<_>>() }))
        .into_response()
}

async fn add_admin(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let name = match clean_name(body.get("name")) {
        Ok(n) => n,
        Err(e) => return text(StatusCode::BAD_REQUEST, &e),
    };
    let role = match body.get("role").and_then(Value::as_str) {
        Some("owner") => Role::Owner,
        Some("moderator") => Role::Moderator,
        Some("viewer") => Role::Viewer,
        _ => {
            return text(
                StatusCode::BAD_REQUEST,
                "role must be owner, moderator or viewer",
            )
        }
    };
    let (secret, hash) = new_secret("pca_");
    let mut g = lock(&a.state.inner);
    if g.0.admins.len() >= 100 {
        return text(StatusCode::BAD_REQUEST, "that is plenty of admins");
    }
    let id = new_id();
    g.0.admins.push(Admin {
        id: id.clone(),
        name,
        role,
        hash,
        created: now_ms() / 1000,
        last_used: 0,
    });
    if let Err(e) = a.state.save(&mut g) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(json!({ "id": id, "token": secret, "note": "this is the only time the token is shown" }))
        .into_response()
}

async fn del_admin(
    State(a): State<AdminApp>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let _ = admin_or_return!(a, headers, addr, Need::Owner);
    let mut g = lock(&a.state.inner);
    let Some(target) = g.0.admins.iter().find(|x| x.id == id).cloned() else {
        return text(StatusCode::NOT_FOUND, "no such admin");
    };
    // An owner whose token ran out cannot sign in: counting them let the last working owner be removed, locking the panel
    // until a restart.
    let now = now_ms() / 1000;
    let owners =
        g.0.admins
            .iter()
            .filter(|x| x.role == Role::Owner && x.id != id && !a.state.expired(x, now))
            .count();
    if target.role == Role::Owner && owners == 0 {
        return text(StatusCode::CONFLICT, "there must always be one owner");
    }
    g.0.admins.retain(|x| x.id != id);
    if let Err(e) = a.state.save(&mut g) {
        return text(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(json!({ "ok": true })).into_response()
}

// ---- the page itself: fixed files, no external resources ----

const INDEX: &str = include_str!("admin/index.html");
const CSS: &str = include_str!("admin/app.css");
const JS: &str = include_str!("admin/app.js");
const THEME_JS: &str = include_str!("admin/theme.js");
const BRAND: &str = include_str!("admin/brand.svg");
const FONT_DISPLAY: &[u8] = include_bytes!("admin/fonts/bricolage.woff2");
const FONT_TEXT: &[u8] = include_bytes!("admin/fonts/figtree.ttf");

fn asset(content_type: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
}

/// Headers for everything the panel serves: nothing cached, nothing framed, nothing loaded from elsewhere.
async fn secure_headers(req: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    for (k, v) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "no-referrer"),
        ("x-frame-options", "DENY"),
        ("strict-transport-security", "max-age=31536000"),
        (
            "content-security-policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; img-src 'self' data:; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
    ] {
        if let Ok(v) = header::HeaderValue::from_str(v) {
            h.insert(header::HeaderName::from_static(k), v);
        }
    }
    r
}

pub fn router(state: Arc<AdminState>) -> Router {
    let app = AdminApp { state };
    Router::new()
        .route(
            "/",
            get(|| async { axum::response::Redirect::to("/admin") }),
        )
        .route(
            "/admin",
            get(|| async { asset("text/html; charset=utf-8", INDEX) }),
        )
        .route(
            "/admin/app.css",
            get(|| async { asset("text/css; charset=utf-8", CSS) }),
        )
        .route(
            "/admin/app.js",
            get(|| async { asset("text/javascript; charset=utf-8", JS) }),
        )
        .route(
            "/admin/theme.js",
            get(|| async { asset("text/javascript; charset=utf-8", THEME_JS) }),
        )
        .route(
            "/admin/brand.svg",
            get(|| async { asset("image/svg+xml", BRAND) }),
        )
        .route(
            "/admin/fonts/bricolage.woff2",
            get(|| async {
                ([(header::CONTENT_TYPE, "font/woff2")], FONT_DISPLAY).into_response()
            }),
        )
        .route(
            "/admin/fonts/figtree.ttf",
            get(|| async { ([(header::CONTENT_TYPE, "font/ttf")], FONT_TEXT).into_response() }),
        )
        .route("/admin/api/setup", get(setup_status).post(setup_claim))
        .route("/admin/api/me", get(me))
        .route("/admin/api/me/token", post(rotate_me))
        .route("/admin/api/overview", get(overview))
        .route("/admin/api/health", get(health_checks))
        .route("/admin/api/health/report", get(health_report))
        .route("/admin/api/live", get(live_numbers))
        .route(
            "/admin/api/protocols",
            get(get_protocols).put(put_protocols),
        )
        .route("/admin/api/settings", get(get_settings).put(put_settings))
        .route("/admin/api/clear/messages", post(clear_messages))
        .route("/admin/api/clear/nostr", post(clear_nostr))
        .route("/admin/api/nostr/policy", get(get_policy).put(put_policy))
        .route("/admin/api/nostr/events/{id}", delete(ban_event))
        .route("/admin/api/access-tokens", get(list_tokens).post(add_token))
        .route("/admin/api/access-tokens/{id}", delete(del_token))
        .route("/admin/api/edge", get(get_edge))
        .route("/admin/api/backups", get(get_backups).put(put_backups))
        .route("/admin/api/backups/passphrase", post(new_backup_passphrase))
        .route("/admin/api/backups/targets", post(add_backup_target))
        .route("/admin/api/backups/targets/{id}", delete(del_backup_target))
        .route("/admin/api/backups/run", post(backup_now))
        .route("/admin/api/abuse", get(get_abuse))
        .route("/admin/api/abuse/invites", post(make_invite))
        .route("/admin/api/abuse/invites/{id}", delete(del_invite))
        .route("/admin/api/abuse/blocks/{ip}", delete(del_block))
        .route("/admin/api/trust", get(get_trust))
        .route("/admin/api/trust/check", get(check_trust))
        .route("/admin/api/trust/servers", post(add_trusted))
        .route("/admin/api/trust/servers/{key}", delete(del_trusted))
        .route("/admin/api/trust/vouch", post(vouch_for))
        .route("/admin/api/trust/vouch/{key}", delete(withdraw_vouch))
        .route("/admin/api/trust/revoke", post(revoke_server))
        .route("/admin/api/trust/refresh", post(refresh_trust))
        .route("/admin/api/admins", get(list_admins).post(add_admin))
        .route("/admin/api/admins/{id}", delete(del_admin))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(axum::middleware::from_fn(secure_headers))
        .with_state(app)
}
