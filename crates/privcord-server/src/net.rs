//! The web side: the relay's WebSocket, `/healthz`, `/.well-known/privcord-server` (what this server offers) and `/turn`
//! (short-lived TURN credentials).

use crate::config::Config;
use crate::relay::{Conn, Out, Relay, Session, MAX_BLOB};
use axum::{
    extract::{
        ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const HEARTBEAT: Duration = Duration::from_secs(30);

/// What a connection presented when it was let in, kept to check again later (see `App::still_welcome`).
struct Who {
    headers: HeaderMap,
    query: HashMap<String, String>,
    peer: std::net::IpAddr,
    ip: String,
}

pub struct App {
    pub cfg: Config,
    pub relay: Option<Arc<Relay>>,
    /// `Some((secret, urls))` when the TURN role is on.
    pub turn: Option<(Vec<u8>, Vec<String>)>,
    /// SHA-256 of each accepted token (empty: open to anyone): the ones in the settings file plus those the admin panel made.
    tokens: std::sync::RwLock<Vec<[u8; 32]>>,
    base_tokens: Vec<[u8; 32]>,
    pub trusted_proxies: Vec<std::net::IpAddr>,
    pub started: std::time::Instant,
    next_conn: AtomicU64,
    access_changed: tokio::sync::watch::Sender<()>,
    storage_slots: Arc<tokio::sync::Semaphore>,
    turn_asks: Mutex<HashMap<String, (u32, u64)>>,
    node_probes: Mutex<crate::node::ProbeBudget>,
    mgmt_asks: Mutex<HashMap<String, (u32, u64)>>,
    /// Addresses refused by the management API (`blockip`): the relay, the Nostr relay and TURN (credentials and logins).
    blocked_ips: std::sync::RwLock<std::collections::HashSet<std::net::IpAddr>>,
    /// The admin state, once it exists: the management API changes what the panel saves.
    pub admin: std::sync::OnceLock<std::sync::Weak<crate::admin::AdminState>>,
    /// Traffic counted this month (and its cap).
    pub usage: Arc<crate::limits::Usage>,
    /// Where the router port forwarding stands (see `portmap`).
    pub portmap: crate::portmap::Status,
    /// Set when the panel asks for a restart with new choices (see `supervise`).
    pub restart: tokio::sync::Notify,
    /// Authorization events of the management API already used (see `nostr::nip98::Seen`).
    pub nip98_seen: crate::nostr::nip98::Seen,
    /// This server's signing key: who it is (see `identity`).
    pub identity: crate::identity::Identity,
    trust: std::sync::RwLock<crate::identity::Trust>,
    /// Tunnel state: the home end's status and the edge's connected home servers (see `tunnel`).
    pub tunnel: crate::tunnel::State,
    /// Failures per address, temporary blocks, and sign-up proofs already used (see `abuse`).
    pub guard: crate::abuse::Guard,
    /// Whether a scheduled or requested backup is running (see `backups`).
    pub backups: crate::backups::State,
    /// Signs the proof-of-work challenges; made at start, so a restart voids the ones outstanding.
    pow_secret: [u8; 32],
}

impl App {
    pub fn new(
        cfg: Config,
        relay: Option<Arc<Relay>>,
        turn: Option<(Vec<u8>, Vec<String>)>,
        usage: Arc<crate::limits::Usage>,
        portmap: crate::portmap::Status,
    ) -> Self {
        let cfg_trusted: Vec<std::net::IpAddr> = cfg
            .server
            .trusted_proxies
            .iter()
            .filter_map(|a| a.trim().parse().ok())
            .collect();
        let tokens: Vec<[u8; 32]> = cfg
            .server
            .access_tokens
            .iter()
            .map(|t| Sha256::digest(t.as_bytes()).into())
            .collect();
        let identity = crate::identity::Identity::load_or_make(&cfg.server.data_dir)
            .unwrap_or_else(|e| {
                log::warn!("identity: {e}; using a key that lasts until this server stops");
                crate::identity::Identity::ephemeral()
            });
        let trust = crate::identity::Trust::load(&cfg.server.data_dir);
        let tunnel = crate::tunnel::State::load(&cfg.server.data_dir);
        let mut pow_secret = [0u8; 32];
        crate::fsutil::random(&mut pow_secret);
        let nip98_seen =
            crate::nostr::nip98::Seen::persistent(&cfg.server.data_dir, now_ms() / 1000);
        Self {
            identity,
            tunnel,
            guard: crate::abuse::Guard::default(),
            backups: crate::backups::State::default(),
            pow_secret,
            trust: std::sync::RwLock::new(trust),
            cfg,
            relay,
            turn,
            tokens: std::sync::RwLock::new(tokens.clone()),
            base_tokens: tokens,
            trusted_proxies: cfg_trusted,
            started: std::time::Instant::now(),
            next_conn: AtomicU64::new(1),
            access_changed: tokio::sync::watch::channel(()).0,
            storage_slots: Arc::new(tokio::sync::Semaphore::new(16)),
            turn_asks: Mutex::new(HashMap::new()),
            node_probes: Mutex::default(),
            mgmt_asks: Mutex::new(HashMap::new()),
            blocked_ips: std::sync::RwLock::new(std::collections::HashSet::new()),
            admin: std::sync::OnceLock::new(),
            usage,
            portmap,
            restart: tokio::sync::Notify::new(),
            nip98_seen,
        }
    }

    pub fn backups_running(&self) -> bool {
        self.backups.is_running()
    }

    /// Looks at the trust list.
    pub fn trust_view<R>(&self, f: impl FnOnce(&crate::identity::Trust) -> R) -> R {
        f(&self
            .trust
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// Changes the trust list and saves it; if saving fails nothing has changed.
    pub fn trust_edit<R>(
        &self,
        f: impl FnOnce(&mut crate::identity::Trust) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut g = self
            .trust
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut next = g.clone();
        let r = f(&mut next)?;
        next.save(&self.cfg.server.data_dir)?;
        *g = next;
        Ok(r)
    }

    /// Replaces the tokens made in the admin panel (the ones from the settings file always stay).
    pub fn set_extra_tokens(&self, extra: &[[u8; 32]]) {
        let mut all = self.base_tokens.clone();
        all.extend_from_slice(extra);
        *self
            .tokens
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = all;
        self.access_changed.send_replace(());
    }

    /// Replaces the blocked addresses. An IPv6 address blocks its whole /64, the unit every limit counts as one visitor
    /// (one machine can present billions of addresses inside it), so a block cannot be walked around.
    pub fn set_blocked_ips(&self, ips: std::collections::HashSet<std::net::IpAddr>) {
        *self
            .blocked_ips
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            ips.into_iter().map(ip_group).collect();
        self.access_changed.send_replace(());
    }

    /// Whether this address is blocked (by an administrator, or automatically for misbehaving). Covers the relay, the
    /// Nostr relay, TURN credentials and TURN itself.
    pub fn ip_blocked(&self, ip: std::net::IpAddr) -> bool {
        self.blocked_ips
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&ip_group(ip))
            || self.guard.is_blocked(ip_group(ip), now_ms())
    }

    /// An address failed at something (a wrong token, a wrong proof): enough of those and it is blocked for a while.
    pub fn strike(&self, ip: std::net::IpAddr, why: &str) {
        let a = &self.cfg.abuse;
        // Through a tunnel every visitor arrives from this machine's own address: blocking it locked every visitor
        // out because of one.
        if ip.is_loopback() && !self.cfg.tunnel.edge.trim().is_empty() {
            return;
        }
        if a.auto_block {
            self.guard
                .strike(ip, why, a.block_strikes, a.block_minutes, now_ms());
        }
    }

    /// Whether clients must present a token.
    pub fn requires_token(&self) -> bool {
        self.cfg.server.private_network_id.is_some()
            || !self
                .tokens
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
    }

    /// Whether a connection that was let in is still welcome: its token is still accepted (a token deleted in the panel
    /// must lock out the sockets it opened, not only new ones) and its address has not been blocked since.
    fn still_welcome(&self, who: &Who) -> bool {
        self.allowed(&who.headers, &who.query)
            && !(self.ip_blocked(who.peer) || who.ip.parse().is_ok_and(|a| self.ip_blocked(a)))
    }

    fn allowed(&self, headers: &HeaderMap, query: &HashMap<String, String>) -> bool {
        let bearer = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        let tokens = self
            .tokens
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let presented = if let Some(id) = &self.cfg.server.private_network_id {
            let mut network = headers.get_all("x-privcord-network").iter();
            if network.next().and_then(|value| value.to_str().ok()) != Some(id.as_str())
                || network.next().is_some()
                || headers.get_all("authorization").iter().count() != 1
                || query.contains_key("token")
            {
                return false;
            }
            let Some(bearer) = bearer else { return false };
            bearer
        } else if headers.contains_key("x-privcord-network") {
            return false;
        } else if tokens.is_empty() {
            return true;
        } else {
            bearer
                .or_else(|| query.get("token").map(String::as_str))
                .unwrap_or("")
        };
        let hash: [u8; 32] = Sha256::digest(presented.as_bytes()).into();
        // Compared as hashes, over every accepted token, without stopping early.
        tokens.iter().fold(false, |ok, t| ok | ct_eq(t, &hash))
    }
}

fn ct_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b.iter()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// The address limits are counted against. An IPv6 visitor controls a whole /64, so that is what counts as one visitor
/// (otherwise one machine could present billions of "different" addresses).
pub fn ip_group(ip: std::net::IpAddr) -> std::net::IpAddr {
    // On a listener bound to `[::]` an IPv4 visitor arrives as `::ffff:a.b.c.d`: cutting that to its /64 made every IPv4
    // visitor one and the same address (one block or one full quota shut all of them out).
    match ip.to_canonical() {
        v4 @ std::net::IpAddr::V4(_) => v4,
        std::net::IpAddr::V6(v6) => {
            let mut o = v6.octets();
            for b in o.iter_mut().skip(8) {
                *b = 0;
            }
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(o))
        }
    }
}

/// This machine, or an address on a private network (a proxy in front of us on the same host, in a container network or on the
/// same LAN).
fn is_local(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

/// The visitor's address as an address (grouped like [`client_ip`]), for counting wrong tokens against; the peer's own when
/// the header gives none.
pub fn client_addr(
    addr: SocketAddr,
    headers: &HeaderMap,
    cfg: &crate::config::ServerConfig,
    trusted: &[std::net::IpAddr],
) -> std::net::IpAddr {
    client_ip(addr, headers, cfg.trust_proxy, &cfg.real_ip_header, trusted)
        .parse()
        .unwrap_or_else(|_| ip_group(addr.ip()))
}

pub fn client_ip(
    addr: SocketAddr,
    headers: &HeaderMap,
    trust_proxy: bool,
    header: &str,
    trusted_proxies: &[std::net::IpAddr],
) -> String {
    // With a list, only those proxies are believed. With none, only a proxy on this machine or its own network is: a header
    // from an address on the internet could be anything the visitor wrote, and would let them pick the address that limits
    // and blocks are counted against.
    let peer = addr.ip().to_canonical();
    let believe = trust_proxy
        && if trusted_proxies.is_empty() {
            is_local(peer)
        } else {
            trusted_proxies.contains(&peer) || trusted_proxies.contains(&addr.ip())
        };
    if believe {
        // A proxy may add a header line of its own instead of extending the visitor's: the LAST value is the one our
        // proxy wrote; earlier ones are whatever the visitor claimed.
        let last = headers
            .get_all(header)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .next_back()
            .and_then(|v| v.rsplit(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(last) = last {
            return match last.parse::<std::net::IpAddr>() {
                Ok(ip) => ip_group(ip).to_string(),
                // Not an address: still one key, but never an unbounded string.
                Err(_) => last.chars().take(64).collect(),
            };
        }
    }
    ip_group(addr.ip()).to_string()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
}

/// What an app (a desktop window is a web page) needs to ask this server about itself from another origin: `GET` with an
/// `Authorization` header. `/turn` still needs the access token (when there is one); nothing is opened that was closed.
async fn cors(mut r: Response) -> Response {
    let h = r.headers_mut();
    for (k, v) in [
        ("access-control-allow-origin", "*"),
        (
            "access-control-allow-headers",
            "authorization, content-type",
        ),
        ("access-control-allow-methods", "GET, OPTIONS"),
        ("access-control-max-age", "600"),
    ] {
        h.insert(
            axum::http::HeaderName::from_static(k),
            axum::http::HeaderValue::from_static(v),
        );
    }
    r
}

async fn preflight() -> StatusCode {
    StatusCode::NO_CONTENT
}

pub fn router(app: Arc<App>) -> Router {
    let open = Router::new()
        .route(
            "/.well-known/privcord-server",
            get(about).options(preflight),
        )
        .route("/turn", get(turn_credentials).options(preflight))
        .route("/identity", get(identity_page).options(preflight))
        .route("/identity/prove", get(identity_prove).options(preflight))
        .route(
            "/identity/capabilities",
            get(identity_capabilities).options(preflight),
        );
    let open = if app.cfg.server.private_network_id.is_none() {
        open.route("/trust", get(trust_page).options(preflight))
            .route("/tunnel", get(tunnel_socket))
            .route("/join", get(join_page).post(join_post))
            .route("/join.js", get(join_script))
            .route("/join/info", get(join_info))
            .route("/join/challenge", get(join_challenge))
    } else {
        open
    };
    Router::new()
        .route("/healthz", get(healthz))
        .merge(open.layer(axum::middleware::map_response(cors)))
        .route("/metrics", get(metrics))
        // NIP-86: management calls are POSTs to the relay's own address; a GET there is still the relay's socket.
        .route(
            "/",
            post(management)
                .layer(axum::extract::DefaultBodyLimit::max(64 * 1024))
                .fallback(socket),
        )
        .fallback(socket)
        .with_state(app)
}

async fn healthz(State(app): State<Arc<App>>, headers: HeaderMap) -> Json<Value> {
    // Asked through a proxy: a minimal answer, and no counters.
    if app.cfg.server.private_network_id.is_some()
        || headers.contains_key(app.cfg.server.real_ip_header.as_str())
        || headers.contains_key("x-forwarded-for")
    {
        return Json(json!({ "ok": true }));
    }
    Json(
        app.relay
            .as_ref()
            .map_or_else(|| json!({ "ok": true }), |r| r.health()),
    )
}

/// Prometheus-style counters, when the administrator turned them on.
async fn metrics(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if !app.cfg.server.metrics {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !app.allowed(&headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    fn flatten(prefix: &str, v: &Value, out: &mut String) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    flatten(&format!("{prefix}_{k}"), x, out);
                }
            }
            Value::Number(n) => {
                out.push_str(&format!("{prefix} {n}\n"));
            }
            _ => {}
        }
    }
    let mut text = String::new();
    if let Some(r) = &app.relay {
        flatten("privcord", &r.health(), &mut text);
    }
    (
        [
            ("content-type", "text/plain; version=0.0.4"),
            ("cache-control", "no-store"),
        ],
        text,
    )
        .into_response()
}

async fn about(State(app): State<Arc<App>>) -> Json<Value> {
    let c = &app.cfg;
    let mut roles = Vec::new();
    if app.relay.is_some() {
        roles.push("relay");
    }
    if app.turn.is_some() {
        roles.push("turn");
    }
    let mut body = json!({
        "name": "privcord-server",
        "version": env!("CARGO_PKG_VERSION"),
        "roles": roles,
        "capability_proof_version": if c.server.private_network_id.is_some() {
            crate::node::PRIVATE_VERSION
        } else {
            crate::node::PUBLIC_VERSION
        },
        "admin": c.server.admin_contact,
        "requires_token": app.requires_token(),
        "relay": app.relay.as_ref().map(|r| json!({
            "store_and_forward": r.store_and_forward(),
            "max_blob_bytes": MAX_BLOB,
            "max_message_ttl_secs": crate::relay::MAX_MSG_TTL,
        })),
        "turn": app.turn.as_ref().map(|(_, urls)| json!({ "urls": urls, "credentials": "/turn", "ttl_secs": c.turn.ttl_secs })),
        "note": "This server is run by its administrator, who is responsible for it. It carries sealed messages and cannot read them.",
    });
    if let (Some(id), Some(fields)) = (&c.server.private_network_id, body.as_object_mut()) {
        fields.insert("private_network_id".into(), json!(id));
    }
    Json(body)
}

const JOIN_HTML: &str = include_str!("join/index.html");
const JOIN_JS: &str = include_str!("join/join.js");

/// The sign-up page and its script: same-origin only, nothing from elsewhere.
fn page(body: &'static str, content_type: &'static str) -> Response {
    (
        [
            ("content-type", content_type),
            ("cache-control", "no-store"),
            ("x-content-type-options", "nosniff"),
            ("referrer-policy", "no-referrer"),
            (
                "content-security-policy",
                "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            ),
        ],
        body,
    )
        .into_response()
}

async fn join_page(State(app): State<Arc<App>>) -> Response {
    if app.cfg.abuse.join == "off" {
        return StatusCode::NOT_FOUND.into_response();
    }
    page(JOIN_HTML, "text/html; charset=utf-8")
}

async fn join_script(State(app): State<Arc<App>>) -> Response {
    if app.cfg.abuse.join == "off" {
        return StatusCode::NOT_FOUND.into_response();
    }
    page(JOIN_JS, "text/javascript; charset=utf-8")
}

async fn join_info(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({ "mode": app.cfg.abuse.join, "pow_bits": app.cfg.abuse.pow_bits }))
}

async fn join_challenge(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if app.cfg.abuse.join != "pow" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let ip = client_addr(addr, &headers, &app.cfg.server, &app.trusted_proxies);
    if app.ip_blocked(ip) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let now = now_ms() / 1000;
    let bits = app.guard.pow_bits(app.cfg.abuse.pow_bits, now);
    let c = crate::abuse::make_challenge(&app.pow_secret, now, bits);
    Json(json!({ "nonce": c.nonce, "expires": c.expires, "bits": c.bits, "mac": c.mac }))
        .into_response()
}

/// Gives an access token: for an invite code, or for a solved challenge. Failures count as strikes against the address.
async fn join_post(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let reply = |code: StatusCode, msg: &str| (code, Json(json!({ "error": msg }))).into_response();
    let mode = app.cfg.abuse.join.as_str();
    if mode == "off" {
        return StatusCode::NOT_FOUND.into_response();
    }
    let ip = client_addr(addr, &headers, &app.cfg.server, &app.trusted_proxies);
    if app.ip_blocked(ip) {
        return reply(
            StatusCode::FORBIDDEN,
            "too many failed tries: try again later",
        );
    }
    let Some(admin) = app.admin.get().and_then(std::sync::Weak::upgrade) else {
        return reply(
            StatusCode::SERVICE_UNAVAILABLE,
            "sign-up is not available right now",
        );
    };
    let cap = app.cfg.abuse.join_max_total as usize;
    let now = now_ms();
    let token = if mode == "invite" {
        let code = body.get("invite").and_then(Value::as_str).unwrap_or("");
        match admin.redeem_join_invite(code, cap) {
            Ok(t) => t,
            Err(e) => {
                app.strike(ip, "wrong invite codes");
                return reply(StatusCode::BAD_REQUEST, &e);
            }
        }
    } else {
        let parsed = body.get("challenge").and_then(|c| {
            Some(crate::abuse::Challenge {
                nonce: c.get("nonce")?.as_str()?.to_owned(),
                expires: c.get("expires")?.as_i64()?,
                bits: u8::try_from(c.get("bits")?.as_u64()?).ok()?,
                mac: c.get("mac")?.as_str()?.to_owned(),
            })
        });
        let (Some(c), Some(counter)) = (parsed, body.get("counter").and_then(Value::as_u64)) else {
            app.strike(ip, "bad sign-up requests");
            return reply(
                StatusCode::BAD_REQUEST,
                "a challenge and its answer are needed",
            );
        };
        if let Err(e) = app.guard.check_proof(
            &app.pow_secret,
            &c,
            counter,
            app.cfg.abuse.pow_bits,
            now / 1000,
        ) {
            if e == crate::abuse::BUSY {
                return reply(StatusCode::SERVICE_UNAVAILABLE, e);
            }
            app.strike(ip, "wrong sign-up proofs");
            return reply(StatusCode::BAD_REQUEST, e);
        }
        if !app.guard.may_join(app.cfg.abuse.join_per_hour, now) {
            return reply(
                StatusCode::TOO_MANY_REQUESTS,
                "a lot of people joined in the last hour: try again later",
            );
        }
        let (date, _) = crate::health::civil(u64::try_from(now / 1000).unwrap_or(0));
        match admin.issue_signup_token(&date, cap) {
            Ok(t) => t,
            Err(e) => return reply(StatusCode::SERVICE_UNAVAILABLE, &e),
        }
    };
    Json(json!({ "token": token })).into_response()
}

/// A home server dialling in (only on an edge).
async fn tunnel_socket(
    State(app): State<Arc<App>>,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let (true, Ok(ws)) = (app.cfg.edge.enabled, ws) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    ws.max_message_size(64 * 1024).on_upgrade(move |socket| {
        crate::tunnel::edge_session(app, crate::tunnel::from_axum(socket))
    })
}

/// Who this server is: its key and the short form two operators compare.
async fn identity_page(State(app): State<Arc<App>>) -> Json<Value> {
    let key = app.identity.public_hex();
    Json(
        json!({ "key": key, "fingerprint": crate::identity::fingerprint(&key), "name": app.cfg.nostr.name }),
    )
}

/// `?nonce=` (16 to 64 hexadecimal characters): the server signs it, which shows it holds its key now.
async fn identity_prove(
    State(app): State<Arc<App>>,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    let Some(nonce) = q.get("nonce") else {
        return (
            StatusCode::BAD_REQUEST,
            "nonce: 16 to 64 hexadecimal characters",
        )
            .into_response();
    };
    if !(16..=64).contains(&nonce.len()) || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return (
            StatusCode::BAD_REQUEST,
            "nonce: 16 to 64 hexadecimal characters",
        )
            .into_response();
    }
    let key = app.identity.public_hex();
    Json(json!({ "key": key, "nonce": nonce, "sig": app.identity.prove(nonce) })).into_response()
}

/// A challenge-bound inventory of this server's enabled roles.
async fn identity_capabilities(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    use crate::node::{Capabilities, SignedCapabilities};

    let Some(nonce) = q
        .get("nonce")
        .filter(|nonce| crate::node::valid_nonce(nonce))
    else {
        return (
            StatusCode::BAD_REQUEST,
            "nonce: 16 to 64 hexadecimal characters",
        )
            .into_response();
    };
    let ip = client_addr(addr, &headers, &app.cfg.server, &app.trusted_proxies);
    if app.ip_blocked(ip) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let admitted = app
        .node_probes
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .admit(ip, app.started.elapsed().as_secs());
    if !admitted {
        return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "60")]).into_response();
    }
    let caps = Capabilities {
        relay: app.relay.is_some(),
        mailbox: app
            .relay
            .as_ref()
            .is_some_and(|relay| relay.store_and_forward()),
        nostr: app.cfg.nostr.enabled,
        turn: app.turn.is_some(),
        requires_token: app.requires_token(),
    };
    (
        [("cache-control", "no-store")],
        Json(SignedCapabilities::new(
            &app.identity,
            nonce,
            caps,
            app.cfg.server.private_network_id.as_deref(),
        )),
    )
        .into_response()
}

/// What this server itself vouches for and has revoked. Each statement proves itself, so a copy is as good as the original.
async fn trust_page(State(app): State<Arc<App>>) -> Json<Value> {
    let me = app.identity.public_hex();
    let now = now_ms() / 1000;
    let (vouches, revocations) = app.trust_view(|t| {
        (
            t.vouches
                .iter()
                .filter(|v| v.issuer == me && v.expires > now)
                .cloned()
                .collect::<Vec<_>>(),
            t.revocations
                .iter()
                .filter(|r| r.issuer == me)
                .cloned()
                .collect::<Vec<_>>(),
        )
    });
    Json(json!({ "issuer": me, "vouches": vouches, "revocations": revocations }))
}

fn traffic_allowance_used() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [("retry-after", crate::limits::RETRY_AFTER_SECS.to_string())],
        "this server has used its traffic allowance for the month",
    )
        .into_response()
}

async fn turn_credentials(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let Some((secret, urls)) = &app.turn else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !app.allowed(&headers, &q) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let ip = client_ip(
        addr,
        &headers,
        app.cfg.server.trust_proxy,
        &app.cfg.server.real_ip_header,
        &app.trusted_proxies,
    );
    // A blocked address gets no TURN credentials either (the block is for the whole server, not only the relay's socket).
    if app.ip_blocked(client_addr(
        addr,
        &headers,
        &app.cfg.server,
        &app.trusted_proxies,
    )) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if app.usage.over_cap() {
        return traffic_allowance_used();
    }
    let now = now_ms().max(0) as u64 / 1000;
    {
        // A few asks a minute from one address: credentials are cheap, but not free.
        let mut asks = app
            .turn_asks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        asks.retain(|_, (_, reset)| *reset > now);
        let e = asks.entry(ip).or_insert((0, now + 60));
        e.0 += 1;
        if e.0 > 20 {
            return StatusCode::TOO_MANY_REQUESTS.into_response();
        }
    }
    let ttl = app.cfg.turn.ttl_secs;
    let (username, credential) = crate::turn_role::issue(secret, now, ttl);
    (
        [("cache-control", "no-store")],
        Json(json!({ "urls": urls, "username": username, "credential": credential, "ttl": ttl })),
    )
        .into_response()
}

/// NIP-86 (relay management), authenticated with NIP-98: `POST /` with `Content-Type: application/nostr+json+rpc`, the body
/// `{"method": ..., "params": [...]}` and `Authorization: Nostr <signed event>` from one of the configured administrator keys.
async fn management(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let reply = |code: StatusCode, v: Value| {
        (
            code,
            [("content-type", "application/nostr+json+rpc")],
            Json(v),
        )
            .into_response()
    };
    let rpc = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.starts_with("application/nostr+json+rpc"));
    let Some(n) = app.relay.as_ref().and_then(|r| r.nostr()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let keys = n.admin_keys();
    if !rpc || keys.is_empty() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let now = now_ms().max(0) as u64 / 1000;
    {
        // A few calls a minute from one address: checking a signature is cheap, but not free.
        let ip = client_ip(
            addr,
            &headers,
            app.cfg.server.trust_proxy,
            &app.cfg.server.real_ip_header,
            &app.trusted_proxies,
        );
        let mut asks = app
            .mgmt_asks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        asks.retain(|_, (_, reset)| *reset > now);
        let e = asks.entry(ip).or_insert((0, now + 60));
        e.0 += 1;
        if e.0 > 60 {
            return reply(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "error": "too many calls; wait a minute" }),
            );
        }
    }
    // The caller picks the Host header, so it would let a token made for another server be replayed here: with a
    // relay_url set, only its host counts.
    let hosts: Vec<String> = crate::nostr::nip98::host_and_path(&app.cfg.nostr.relay_url)
        .map(|(h, _)| h)
        .or_else(|| {
            headers
                .get("host")
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        })
        .into_iter()
        .collect();
    let auth = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    match crate::nostr::nip98::verify(
        auth,
        "POST",
        &hosts,
        path,
        &body,
        i64::try_from(now).unwrap_or(0),
    ) {
        Err(why) => return reply(StatusCode::UNAUTHORIZED, json!({ "error": why })),
        Ok((pk, _)) if !keys.contains(&pk) => {
            return reply(
                StatusCode::UNAUTHORIZED,
                json!({ "error": "that key is not an administrator of this relay" }),
            )
        }
        Ok((_, id)) => {
            // One signed request is good once: a copy of it captured on the way cannot be sent again.
            if !app
                .nip98_seen
                .first_use(id, i64::try_from(now).unwrap_or(0))
            {
                return reply(
                    StatusCode::UNAUTHORIZED,
                    json!({ "error": "this Authorization event was already used; sign a new one" }),
                );
            }
        }
    }
    let Some(admin) = app.admin.get().and_then(std::sync::Weak::upgrade) else {
        return reply(
            StatusCode::OK,
            json!({ "error": "turn the admin panel on ([admin] enabled = true): it keeps what the management API changes" }),
        );
    };
    // A small, typed request: a method name and a list of parameters, nothing else is read.
    #[derive(serde::Deserialize)]
    struct Call {
        method: String,
        #[serde(default)]
        params: Vec<Value>,
    }
    let call = match std::str::from_utf8(&body)
        .ok()
        .filter(|t| t.len() <= 64 * 1024)
        .and_then(|t| serde_json::from_str::<Call>(t).ok())
    {
        Some(c) if c.method.len() <= 64 && c.params.len() <= 64 => c,
        _ => {
            return reply(
                StatusCode::OK,
                json!({ "error": "the body must be JSON: {\"method\": ..., \"params\": [...]}" }),
            )
        }
    };
    let (method, params) = (call.method.as_str(), call.params);
    match admin.nip86(method, &params) {
        Ok(result) => reply(StatusCode::OK, json!({ "result": result })),
        Err(e) => reply(StatusCode::OK, json!({ "error": e })),
    }
}

/// Anything else: a WebSocket for the relay (the apps connect to the root path, with or without a query).
async fn socket(
    State(app): State<Arc<App>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
    ws: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    // NIP-11: a plain request that asks for the relay information document.
    if let (Some(n), Err(_)) = (app.relay.as_ref().and_then(|r| r.nostr()), &ws) {
        let wants = headers
            .get("accept")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|a| a.contains("application/nostr+json"));
        if wants {
            return (
                [
                    ("content-type", "application/nostr+json"),
                    ("access-control-allow-origin", "*"),
                    ("access-control-allow-headers", "*"),
                    ("access-control-allow-methods", "GET, OPTIONS"),
                ],
                Json(n.info(&app.cfg.server.admin_contact)),
            )
                .into_response();
        }
    }
    let (Some(_), Ok(ws)) = (&app.relay, ws) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // The address is used in memory for limits only; it is never logged or stored.
    let ip = client_ip(
        addr,
        &headers,
        app.cfg.server.trust_proxy,
        &app.cfg.server.real_ip_header,
        &app.trusted_proxies,
    );
    if !app.allowed(&headers, &q) {
        // A wrong or missing token counts against the address; enough of them and it is blocked for a while.
        app.strike(
            client_addr(addr, &headers, &app.cfg.server, &app.trusted_proxies),
            "wrong access tokens",
        );
        return StatusCode::UNAUTHORIZED.into_response();
    }
    // An address an administrator blocked (the management API): the peer's own, and the one a proxy reported.
    if app.ip_blocked(addr.ip()) || ip.parse().is_ok_and(|a| app.ip_blocked(a)) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if app.usage.over_cap() {
        return traffic_allowance_used();
    }
    let biggest = if app.cfg.nostr.enabled {
        app.cfg.nostr.max_message_bytes
    } else {
        MAX_BLOB + 1024
    };
    ws.max_message_size(biggest)
        .read_buffer_size(4 * 1024)
        .max_write_buffer_size(256 * 1024)
        .max_frame_size(biggest)
        .on_upgrade(move |socket| {
            let who = Who {
                headers,
                query: q,
                peer: addr.ip(),
                ip: ip.clone(),
            };
            serve(socket, app, ip, who)
        })
}

/// Takes `n` from a byte count without ever going below zero.
fn give_back(count: &AtomicUsize, n: usize) {
    // A plain compare-and-swap loop: `fetch_update` is deprecated on newer toolchains for `usize`.
    let mut current = count.load(Ordering::Acquire);
    loop {
        match count.compare_exchange_weak(
            current,
            current.saturating_sub(n),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => return,
            Err(actual) => current = actual,
        }
    }
}

/// A connection's output queue, owned by its writer. Each queued frame is counted out exactly once: by the writer when it
/// is written, or here when the writer ends (however it ends, an abort included) with frames still queued or half written.
/// Counting them out from the reader instead raced with the writer and with late senders, and the shared total drifted
/// (up: every reader slowed for good; or below zero: wrapped).
struct Outbox {
    rx: tokio::sync::mpsc::UnboundedReceiver<Out>,
    pending: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
    /// Bytes taken off the queue and not yet written.
    inflight: usize,
}

impl Outbox {
    fn written(&mut self) {
        give_back(&self.pending, self.inflight);
        give_back(&self.total, self.inflight);
        self.inflight = 0;
    }
}

impl Drop for Outbox {
    fn drop(&mut self) {
        // Closed first: a sender that comes later is refused and takes back its own count.
        self.rx.close();
        while let Ok(out) = self.rx.try_recv() {
            if let Out::Text(t) = out {
                self.inflight += t.len();
            }
        }
        self.written();
    }
}

async fn serve(mut socket: WebSocket, app: Arc<App>, ip: String, who: Who) {
    let Some(relay) = app.relay.clone() else {
        return;
    };
    let mut access_changed = app.access_changed.subscribe();
    if !app.still_welcome(&who) {
        return;
    }
    if !relay.admit(&ip) {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: 1013,
                reason: "too many connections".into(),
            })))
            .await;
        return;
    }
    let (mut sink, mut stream) = socket.split();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Out>();
    let pending = Arc::new(AtomicUsize::new(0));
    let conn = Conn {
        id: app.next_conn.fetch_add(1, Ordering::Relaxed),
        tx: tx.clone(),
        pending: pending.clone(),
        total: relay.out_total().clone(),
        limit: relay.out_limit().0,
        kick: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    };
    let kick = conn.kick.clone();
    let total = relay.out_total().clone();
    let writer_pending = pending.clone();
    // When the last write to this client completed: a client that takes nothing for a long time is cut off.
    let progress = Arc::new(AtomicU64::new(now_ms().unsigned_abs()));
    let writer_progress = progress.clone();
    let usage_w = app.usage.clone();
    let mut pace_out = crate::limits::Pace::new(app.cfg.limits.connection_kbps);
    let who = Arc::new(who);
    let writer_who = who.clone();
    let writer_app = app.clone();
    let mut writer_access = access_changed.clone();
    // Built before the spawn, so a writer aborted before it was ever polled still counts its queued frames out.
    let outbox = Outbox {
        rx,
        pending: writer_pending,
        total,
        inflight: 0,
    };
    let writer = tokio::spawn(async move {
        let mut outbox = outbox;
        let progress = writer_progress;
        while let Some(out) = outbox.rx.recv().await {
            match out {
                Out::Text(t) => {
                    outbox.inflight = t.len();
                    if writer_access.has_changed().unwrap_or(true) {
                        writer_access.borrow_and_update();
                        if !writer_app.still_welcome(&writer_who) {
                            break;
                        }
                    }
                    let n = t.len();
                    if !usage_w.admit_web(0, n) {
                        break;
                    }
                    // Frames that are waiting behind this one go out in the same write: flush only when the queue is empty
                    // (or before waiting for the speed limit), so a burst costs one system call, not one per message.
                    let mut sent = sink.feed(Message::Text(t.as_ref().into())).await;
                    if sent.is_ok() && (outbox.rx.is_empty() || pace_out.is_some()) {
                        sent = sink.flush().await;
                    }
                    if let Some(p) = pace_out.as_mut() {
                        p.wait(n).await;
                    }
                    progress.store(now_ms().unsigned_abs(), Ordering::Relaxed);
                    outbox.written();
                    if sent.is_err() {
                        break;
                    }
                }
                Out::Ping => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        break;
                    }
                }
                Out::Close(code, reason) => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code,
                            reason: reason.into(),
                        })))
                        .await;
                    break;
                }
            }
        }
    });
    let mut session = Session::default();
    relay.connected(&conn, &mut session);
    let mut alive = true;
    let mut beat = tokio::time::interval(HEARTBEAT);
    beat.tick().await;
    let soft = relay.out_limit().1;
    let mut pace_in = crate::limits::Pace::new(app.cfg.limits.connection_kbps);
    let stall_ms = relay.stall_ms();
    let mut reaper = tokio::time::interval(Duration::from_millis((stall_ms / 3).clamp(250, 5000)));
    reaper.tick().await;
    loop {
        // A flood is slowed at the door: while too much is waiting to be written, this socket is not read, so the
        // sender's own connection fills up and it slows down, instead of the relay growing.
        // (For a quarter of a second at most per frame: a client that never reads is cut off by the stall check below, so
        // it cannot keep everyone else slowed down.)
        let mut waited = 0;
        while relay.out_total().load(Ordering::Relaxed) > soft && waited < 250 {
            tokio::time::sleep(Duration::from_millis(1)).await;
            waited += 1;
        }
        tokio::select! {
            _ = access_changed.changed() => {
                if !app.still_welcome(&who) {
                    break;
                }
            }
            incoming = stream.next() => {
                let Some(Ok(msg)) = incoming else { break };
                alive = true;
                let text = match msg {
                    Message::Text(t) => t.to_string(),
                    Message::Binary(_) => {
                        // Every frame of this protocol is text. Converting bytes to text would parse garbage as if the
                        // client had sent it.
                        conn.send(r#"{"op":"err","reason":"text frames only"}"#);
                        continue;
                    }
                    Message::Close(_) => break,
                    _ => continue,
                };
                if !app.usage.admit_web(text.len(), 0) {
                    let _ = tx.send(Out::Close(1013, "traffic allowance used up"));
                    break;
                }
                if let Some(p) = pace_in.as_mut() {
                    p.wait(text.len()).await;
                }
                if !app.still_welcome(&who) {
                    let _ = tx.send(Out::Close(1008, "no longer allowed"));
                    break;
                }
                if relay.frame_can_read_disk(&text) {
                    let Ok(slot) = app.storage_slots.clone().acquire_owned().await else { break };
                    let (worker, sender, client) = (relay.clone(), conn.clone(), ip.clone());
                    let result = tokio::task::spawn_blocking(move || {
                        let _slot = slot;
                        worker.frame(&sender, &mut session, &client, &text, now_ms());
                        session
                    }).await;
                    match result {
                        Ok(next) => session = next,
                        Err(error) => {
                            log::error!("relay task failed: {error}");
                            session = Session::default();
                            break;
                        }
                    }
                } else {
                    relay.frame(&conn, &mut session, &ip, &text, now_ms());
                }
            }
            _ = reaper.tick() => {
                // Over its output limit: end it now rather than after the queue in front of the close is written.
                if kick.load(Ordering::Acquire) {
                    break;
                }
                if stall_ms > 0
                    && pending.load(Ordering::Relaxed) > 0
                    && now_ms().unsigned_abs().saturating_sub(progress.load(Ordering::Relaxed)) > stall_ms
                {
                    break;
                }
            }
            _ = beat.tick() => {
                // Nothing heard since the last beat (not even a pong): the other end is gone.
                if !alive || !app.still_welcome(&who) { break }
                alive = false;
                let _ = tx.send(Out::Ping);
            }
        }
    }
    relay.leave(&ip, &conn, &mut session);
    // Whatever was still queued for this connection is counted out by the writer's `Outbox` as it is dropped.
    writer.abort();
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("App")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod outbox_tests {
    use super::*;

    #[test]
    fn frames_left_in_a_closed_outbox_are_counted_out_once() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Out>();
        let (pending, total) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let conn = Conn {
            id: 1,
            tx,
            pending: pending.clone(),
            total: total.clone(),
            limit: 1 << 20,
            kick: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        // Another connection's bytes in the shared total must survive this one ending.
        total.fetch_add(1000, Ordering::AcqRel);
        conn.send("hello");
        conn.send("world!");
        let mut outbox = Outbox {
            rx,
            pending: pending.clone(),
            total: total.clone(),
            inflight: 0,
        };
        // One frame taken and being written when the writer is aborted.
        if let Ok(Out::Text(t)) = outbox.rx.try_recv() {
            outbox.inflight = t.len();
        }
        drop(outbox);
        assert_eq!(pending.load(Ordering::Acquire), 0);
        assert_eq!(total.load(Ordering::Acquire), 1000);
        // A late sender is refused and takes its own count back.
        conn.send("late");
        assert_eq!(pending.load(Ordering::Acquire), 0);
        assert_eq!(total.load(Ordering::Acquire), 1000);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod address_tests {
    use super::*;

    #[test]
    fn ipv4_visitors_on_a_dual_stack_listener_stay_apart() {
        let a: std::net::IpAddr = "::ffff:203.0.113.5".parse().unwrap();
        let b: std::net::IpAddr = "::ffff:198.51.100.7".parse().unwrap();
        assert_ne!(ip_group(a), ip_group(b));
        assert_eq!(
            ip_group(a),
            "203.0.113.5".parse::<std::net::IpAddr>().unwrap()
        );
        // A proxy on this machine, seen through a dual-stack listener, is still this machine.
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "198.51.100.7".parse().unwrap());
        let proxy: SocketAddr = "[::ffff:127.0.0.1]:5000".parse().unwrap();
        assert_eq!(
            client_ip(proxy, &h, true, "x-forwarded-for", &[]),
            "198.51.100.7"
        );
    }
}
