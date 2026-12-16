//! Reachability without a router change: a home server dials *out* to an edge server on a machine with a public address, and
//! the edge hands each of its visitors' connections back down that one connection. Nothing is opened on the home router.
//!
//! * The two ends know each other by key (see `identity`). The edge accepts a home server only if its key is trusted in the edge's
//!   own trust list (the operator typed its fingerprint); the home server accepts only the edge key written in its settings.
//!   Each proves it holds its key by signing the other's fresh challenge, for this purpose only (`prove_for`).
//! * One WebSocket carries many TCP connections, each a numbered stream. The tunnel does not look inside them: the relay, Nostr
//!   and anything added later work through it unchanged, and TLS, if used, is between the visitor and the home server.
//! * A slow stream is cut off rather than slowing the others, a visitor address and a home server have caps, and the edge counts
//!   the traffic against its own monthly cap.
//! * UDP (TURN relaying) cannot go through a TCP tunnel; the edge can run its own TURN role for that.

use crate::net::App;
use axum::extract::ws::{Message as AxMessage, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{mpsc, watch};

const OPEN: u8 = 1;
const DATA: u8 = 2;
const CLOSE: u8 = 3;
const FIN: u8 = 4;
const CHUNK: usize = 16 * 1024;
const STREAM_BACKLOG: usize = 64;
const OUT_BACKLOG: usize = 256;
const PING_EVERY: Duration = Duration::from_secs(25);
const DEAD_AFTER: Duration = Duration::from_secs(75);
const HANDSHAKE: Duration = Duration::from_secs(10);
/// A stream with no bytes either way for this long is closed, so idle visitors cannot hold every stream slot.
const STREAM_IDLE: Duration = Duration::from_secs(120);
const PORTS_FILE: &str = "edge-ports.json";

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ---- a connection that carries text (the handshake) and binary frames (the streams) ----

#[derive(Debug)]
pub enum Frame {
    Text(String),
    Bin(Vec<u8>),
}

pub struct Duplex {
    pub tx: mpsc::Sender<Frame>,
    pub rx: mpsc::Receiver<Frame>,
}

impl std::fmt::Debug for Duplex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tunnel::Duplex")
    }
}

/// Wraps the edge's end (an upgraded request).
pub fn from_axum(ws: WebSocket) -> Duplex {
    let (mut sink, mut stream) = ws.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(OUT_BACKLOG);
    let (in_tx, in_rx) = mpsc::channel::<Frame>(OUT_BACKLOG);
    tokio::spawn(async move {
        while let Some(f) = out_rx.recv().await {
            let m = match f {
                Frame::Text(t) => AxMessage::Text(t.into()),
                Frame::Bin(b) => AxMessage::Binary(b.into()),
            };
            if sink.send(m).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    tokio::spawn(async move {
        while let Some(Ok(m)) = stream.next().await {
            let f = match m {
                AxMessage::Text(t) => Frame::Text(t.as_str().to_owned()),
                AxMessage::Binary(b) => Frame::Bin(b.to_vec()),
                AxMessage::Close(_) => break,
                _ => continue,
            };
            if in_tx.send(f).await.is_err() {
                break;
            }
        }
    });
    Duplex {
        tx: out_tx,
        rx: in_rx,
    }
}

/// Connects to an edge (the home server's end).
pub async fn dial(url: &str) -> Result<Duplex, String> {
    use tokio_tungstenite::tungstenite::Message as TMessage;
    let (tls, rest) = if let Some(r) = url.strip_prefix("wss://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("ws://") {
        (false, r)
    } else {
        return Err("the tunnel address must start with wss:// or ws://".into());
    };
    let hostport = rest.split('/').next().unwrap_or("");
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() => {
            (h.trim_matches(['[', ']']), p.parse::<u16>().unwrap_or(0))
        }
        _ => (hostport, if tls { 443 } else { 80 }),
    };
    let tcp = tokio::time::timeout(HANDSHAKE, TcpStream::connect((host, port)))
        .await
        .map_err(|_| format!("{host}:{port} did not answer in time"))?
        .map_err(|e| format!("could not connect to {host}:{port}: {e}"))?;
    let _ = tcp.set_nodelay(true);
    type Boxed = Box<dyn AsyncStream>;
    let io: Boxed = if tls {
        let cfg = crate::peers::tls_config()
            .ok_or("secure connections are not available on this machine")?;
        let name = rustls::pki_types::ServerName::try_from(host.to_owned())
            .map_err(|_| "bad server name".to_owned())?;
        // Bounded like the steps around it: an edge (or a box on the way) that takes the connection and then says nothing
        // left the tunnel "connecting" for good, with no retry.
        Box::new(
            tokio::time::timeout(
                HANDSHAKE,
                tokio_rustls::TlsConnector::from(cfg).connect(name, tcp),
            )
            .await
            .map_err(|_| format!("the secure connection to {host} timed out"))?
            .map_err(|e| format!("the secure connection to {host} failed: {e}"))?,
        )
    } else {
        Box::new(tcp)
    };
    let (ws, _) = tokio::time::timeout(HANDSHAKE, tokio_tungstenite::client_async(url, io))
        .await
        .map_err(|_| "the tunnel handshake timed out".to_owned())?
        .map_err(|e| format!("the edge refused the tunnel: {e}"))?;
    let (mut sink, mut stream) = ws.split();
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(OUT_BACKLOG);
    let (in_tx, in_rx) = mpsc::channel::<Frame>(OUT_BACKLOG);
    tokio::spawn(async move {
        while let Some(f) = out_rx.recv().await {
            let m = match f {
                Frame::Text(t) => TMessage::Text(t.into()),
                Frame::Bin(b) => TMessage::Binary(b.into()),
            };
            if sink.send(m).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });
    tokio::spawn(async move {
        while let Some(Ok(m)) = stream.next().await {
            let f = match m {
                TMessage::Text(t) => Frame::Text(t.as_str().to_owned()),
                TMessage::Binary(b) => Frame::Bin(b.to_vec()),
                TMessage::Close(_) => break,
                _ => continue,
            };
            if in_tx.send(f).await.is_err() {
                break;
            }
        }
    });
    Ok(Duplex {
        tx: out_tx,
        rx: in_rx,
    })
}

pub trait AsyncStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> AsyncStream for T {}

// ---- visitors' addresses on the home server ----

/// The visitor behind each stream this home server forwards, by the local address of its connection to the web side: limits
/// and blocks are counted per visitor, not against this machine's own address (one visitor could otherwise use them up
/// for everyone).
static VISITORS: Mutex<BTreeMap<SocketAddr, IpAddr>> = Mutex::new(BTreeMap::new());

/// The visitor an edge reported for a connection that arrived from `peer`, if it is one of this server's tunnel streams.
pub fn visitor(peer: SocketAddr) -> Option<IpAddr> {
    let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
    if !peer.ip().is_loopback() {
        return None;
    }
    lock(&VISITORS).get(&peer).copied()
}

/// A stream's entry in `VISITORS`, removed when the stream ends.
struct Visitor(SocketAddr);
impl Drop for Visitor {
    fn drop(&mut self) {
        lock(&VISITORS).remove(&self.0);
    }
}

/// Connects a stream to `target`. With the visitor known (an older edge sends nothing) and `target` on this machine, the
/// connection is bound first, so its address is recorded before the web side accepts it.
async fn connect_for(
    target: &str,
    visitor: Option<IpAddr>,
) -> std::io::Result<(TcpStream, Option<Visitor>)> {
    let to = match visitor {
        Some(_) => tokio::net::lookup_host(target)
            .await?
            .find(|a| a.ip().is_loopback()),
        None => None,
    };
    let (Some(ip), Some(to)) = (visitor, to) else {
        return Ok((TcpStream::connect(target).await?, None));
    };
    let socket = if to.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.bind(SocketAddr::new(to.ip(), 0))?;
    let local = socket.local_addr()?;
    lock(&VISITORS).insert(local, ip);
    let entry = Visitor(local);
    Ok((socket.connect(to).await?, Some(entry)))
}

// ---- streams ----

fn encode(kind: u8, id: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(5 + payload.len());
    v.push(kind);
    v.extend_from_slice(&id.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

fn decode(b: &[u8]) -> Option<(u8, u32, &[u8])> {
    let kind = *b.first()?;
    let id = u32::from_be_bytes(b.get(1..5)?.try_into().ok()?);
    Some((kind, id, b.get(5..)?))
}

type StreamFrames = mpsc::Receiver<Option<Vec<u8>>>;

struct Stream {
    frames: mpsc::Sender<Option<Vec<u8>>>,
    _open: watch::Sender<()>,
}

/// Many TCP connections over one tunnel.
struct Mux {
    out: mpsc::Sender<Frame>,
    streams: Mutex<HashMap<u32, Stream>>,
    next: AtomicU32,
    open: Arc<AtomicUsize>,
    max: usize,
    half_close: bool,
    stopped: watch::Sender<bool>,
    app: Arc<App>,
    /// The home end connects each OPEN to this address; the edge end never gets an OPEN.
    forward: Option<String>,
}

impl Mux {
    fn new(
        app: Arc<App>,
        out: mpsc::Sender<Frame>,
        max: usize,
        half_close: bool,
        forward: Option<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            out,
            streams: Mutex::new(HashMap::new()),
            next: AtomicU32::new(1),
            open: Arc::new(AtomicUsize::new(0)),
            max,
            half_close,
            stopped: watch::channel(false).0,
            app,
            forward,
        })
    }

    fn register(&self, id: u32) -> Option<(StreamFrames, watch::Receiver<()>)> {
        let mut g = lock(&self.streams);
        if *self.stopped.borrow() || g.len() >= self.max || g.contains_key(&id) {
            return None;
        }
        let (tx, rx) = mpsc::channel(STREAM_BACKLOG);
        let (open, closed) = watch::channel(());
        g.insert(
            id,
            Stream {
                frames: tx,
                _open: open,
            },
        );
        self.open.store(g.len(), Ordering::Relaxed);
        Some((rx, closed))
    }

    fn forget(&self, id: u32) {
        let mut g = lock(&self.streams);
        g.remove(&id);
        self.open.store(g.len(), Ordering::Relaxed);
    }

    fn send_close(&self, id: u32) {
        if self
            .out
            .try_send(Frame::Bin(encode(CLOSE, id, &[])))
            .is_err()
        {
            // A stuck downstream cannot receive stream closures. Reconnect the tunnel to release its streams.
            self.close_all();
        }
    }

    /// A visitor connected to the edge: tell the home server and carry the bytes.
    async fn open_visitor(self: &Arc<Self>, tcp: TcpStream, from: IpAddr, hold: IpGuard) {
        if self.app.usage.over_cap() {
            return;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let Some((rx, mut closed)) = self.register(id) else {
            return;
        };
        tokio::select! {
            // The visitor's address goes with the stream, so the home server counts limits per visitor.
            result = self.out.send(Frame::Bin(encode(OPEN, id, from.to_string().as_bytes()))) => {
                if result.is_ok() {
                    self.clone().pump(id, tcp, rx, closed, hold);
                } else {
                    self.forget(id);
                }
            }
            _ = closed.changed() => {}
        }
    }

    fn pump(
        self: Arc<Self>,
        id: u32,
        tcp: TcpStream,
        mut rx: StreamFrames,
        mut closed: watch::Receiver<()>,
        hold: impl Send + 'static,
    ) {
        let _ = tcp.set_nodelay(true);
        let (mut r, mut w) = tcp.into_split();
        tokio::spawn(async move {
            let _hold = hold;
            // Last traffic either way (ms since `start`): a side waits only while the stream as a whole is not idle,
            // which also bounds the wait for the other side's FIN.
            let start = tokio::time::Instant::now();
            let last = AtomicU64::new(0);
            let touch = || {
                last.store(
                    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                )
            };
            let idle = || {
                start
                    .elapsed()
                    .saturating_sub(Duration::from_millis(last.load(Ordering::Relaxed)))
                    >= STREAM_IDLE
            };
            let reading = async {
                let mut buf = vec![0u8; CHUNK];
                loop {
                    let read = match tokio::time::timeout(STREAM_IDLE, r.read(&mut buf)).await {
                        Ok(read) => read,
                        Err(_) if idle() => return false,
                        Err(_) => continue,
                    };
                    touch();
                    match read {
                        Ok(0) => {
                            return self.half_close
                                && self
                                    .out
                                    .send(Frame::Bin(encode(FIN, id, &[])))
                                    .await
                                    .is_ok();
                        }
                        Err(_) => return false,
                        Ok(n) => {
                            if !self.app.usage.admit_web(n, 0) {
                                return false;
                            }
                            if self
                                .out
                                .send(Frame::Bin(encode(
                                    DATA,
                                    id,
                                    buf.get(..n).unwrap_or_default(),
                                )))
                                .await
                                .is_err()
                            {
                                return false;
                            }
                        }
                    }
                }
            };
            let writing = async {
                loop {
                    let chunk = match tokio::time::timeout(STREAM_IDLE, rx.recv()).await {
                        Ok(Some(chunk)) => chunk,
                        Ok(None) => return false,
                        Err(_) if idle() => return false,
                        Err(_) => continue,
                    };
                    touch();
                    let Some(chunk) = chunk else {
                        return w.shutdown().await.is_ok();
                    };
                    if !self.app.usage.admit_web(0, chunk.len())
                        || w.write_all(&chunk).await.is_err()
                    {
                        return false;
                    }
                }
            };
            tokio::pin!(reading, writing);
            let copy = async {
                tokio::select! {
                    clean = &mut reading => clean && writing.await,
                    clean = &mut writing => clean && reading.await,
                }
            };
            let mut stopping = self.stopped.subscribe();
            let clean = tokio::select! {
                clean = copy => clean,
                _ = closed.changed(), if self.half_close => return,
                _ = stopping.wait_for(|stop| *stop) => return,
            };
            self.forget(id);
            // Both FINs already followed the data on a clean half-close. An abort would discard queued data.
            if !clean {
                self.send_close(id);
            }
        });
    }

    /// A binary frame from the other end.
    fn dispatch(self: &Arc<Self>, bytes: &[u8]) {
        let Some((kind, id, payload)) = decode(bytes) else {
            return;
        };
        match kind {
            OPEN => {
                let Some(target) = self.forward.clone() else {
                    return;
                };
                // Empty from an older edge: the visitor is unknown.
                let from = std::str::from_utf8(payload)
                    .ok()
                    .and_then(|s| s.parse::<IpAddr>().ok());
                let me = self.clone();
                match self.register(id) {
                    Some((rx, mut closed)) => {
                        tokio::spawn(async move {
                            let connect = tokio::time::timeout(
                                Duration::from_secs(5),
                                connect_for(&target, from),
                            );
                            tokio::select! {
                                result = connect => match result {
                                    Ok(Ok((tcp, entry))) => me.pump(id, tcp, rx, closed, entry),
                                    _ => {
                                        me.forget(id);
                                        me.send_close(id);
                                    }
                                },
                                _ = closed.changed() => {}
                            }
                        });
                    }
                    None => self.send_close(id),
                }
            }
            DATA | FIN if kind == DATA || self.half_close => {
                let tx = lock(&self.streams)
                    .get(&id)
                    .map(|stream| stream.frames.clone());
                if let Some(tx) = tx {
                    // An overloaded stream is disconnected without creating a task for each rejected frame.
                    if tx
                        .try_send((kind == DATA).then(|| payload.to_vec()))
                        .is_err()
                    {
                        self.forget(id);
                        self.send_close(id);
                    }
                }
            }
            CLOSE => self.forget(id),
            _ => {}
        }
    }

    fn close_all(&self) {
        self.stopped.send_replace(true);
        let mut g = lock(&self.streams);
        g.clear();
        self.open.store(0, Ordering::Relaxed);
    }
}

/// Closes every stream when dropped, so a tunnel that is abandoned (the server is stopping) really goes away.
struct CloseOnDrop(Arc<Mux>);
impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.close_all();
    }
}

/// Reads frames until the other end goes quiet for too long or closes; sends a ping now and then.
async fn drive(
    mux: &Arc<Mux>,
    mut rx: mpsc::Receiver<Frame>,
    mut cancel: watch::Receiver<bool>,
    trusted: impl Fn() -> bool,
) {
    let mut ping = tokio::time::interval(PING_EVERY);
    let mut last = tokio::time::Instant::now();
    let mut recheck = tokio::time::interval(Duration::from_secs(1));
    let mut stopping = mux.stopped.subscribe();
    loop {
        tokio::select! {
            f = rx.recv() => match f {
                Some(Frame::Bin(b)) => { last = tokio::time::Instant::now(); mux.dispatch(&b); }
                Some(Frame::Text(_)) => { last = tokio::time::Instant::now(); }
                None => break,
            },
            _ = ping.tick() => {
                if last.elapsed() > DEAD_AFTER { break; }
                if mux.out.try_send(Frame::Text("ping".into())).is_err() {
                    break;
                }
            }
            _ = recheck.tick() => { if !trusted() { break; } }
            _ = cancel.changed() => break,
            _ = stopping.wait_for(|stop| *stop) => break,
        }
    }
    mux.close_all();
}

// ---- state shown to the operator ----

#[derive(Debug, Clone, Default, Serialize)]
pub struct HomeStatus {
    /// `off`, `connecting`, `up` or `refused`.
    pub state: String,
    pub detail: String,
    /// The public port on the edge, when up.
    pub port: Option<u16>,
    pub since: i64,
}

struct Online {
    session: u64,
    since: i64,
    streams: Arc<AtomicUsize>,
    cancel: watch::Sender<bool>,
}

#[derive(Default)]
pub struct State {
    home: Mutex<HomeStatus>,
    ports: Mutex<BTreeMap<String, u16>>,
    online: Mutex<HashMap<String, Online>>,
    sessions: std::sync::atomic::AtomicU64,
}

impl std::fmt::Debug for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("tunnel::State")
    }
}

impl State {
    pub fn load(dir: &Path) -> Self {
        let ports: BTreeMap<String, u16> = std::fs::read_to_string(dir.join(PORTS_FILE))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Self {
            ports: Mutex::new(ports),
            ..Self::default()
        }
    }

    pub fn home(&self) -> HomeStatus {
        lock(&self.home).clone()
    }

    fn set_home(&self, state: &str, detail: &str, port: Option<u16>) {
        let mut h = lock(&self.home);
        h.state = state.into();
        h.detail = detail.into();
        h.port = port;
        h.since = crate::net::now_ms() / 1000;
    }

    /// The home servers that have a port here, and whether each is connected now.
    pub fn homes(&self, trust_name: impl Fn(&str) -> String) -> Vec<Value> {
        let online = lock(&self.online);
        lock(&self.ports)
            .iter()
            .map(|(k, p)| {
                let o = online.get(k);
                json!({
                    "key": k, "fingerprint": crate::identity::fingerprint(k), "name": trust_name(k), "port": p,
                    "online": o.is_some(), "since": o.map(|x| x.since), "streams": o.map(|x| x.streams.load(Ordering::Relaxed)),
                })
            })
            .collect()
    }

    fn port_for(&self, dir: &Path, key: &str, min: u16, max: u16) -> Result<u16, String> {
        let mut g = lock(&self.ports);
        if let Some(p) = g.get(key) {
            return Ok(*p);
        }
        let used: std::collections::HashSet<u16> = g.values().copied().collect();
        let port = (min..=max)
            .find(|p| !used.contains(p))
            .ok_or("this edge has no free port left for another home server")?;
        g.insert(key.to_owned(), port);
        let text = serde_json::to_string_pretty(&*g).map_err(|e| e.to_string())?;
        crate::fsutil::write_private_atomic(&dir.join(PORTS_FILE), text.as_bytes())?;
        Ok(port)
    }
}

fn nonce() -> String {
    let mut n = [0u8; 16];
    crate::fsutil::random(&mut n);
    crate::nostr::event::hex(&n)
}

async fn next_text(rx: &mut mpsc::Receiver<Frame>) -> Result<Value, String> {
    match tokio::time::timeout(HANDSHAKE, rx.recv()).await {
        Ok(Some(Frame::Text(t))) => {
            serde_json::from_str(&t).map_err(|_| "not understood".to_owned())
        }
        Ok(_) => Err("the other end closed during the handshake".into()),
        Err(_) => Err("the handshake timed out".into()),
    }
}

// ---- the edge ----

/// A visitor address's open connections, released when the connection ends.
struct IpGuard(Arc<Mutex<HashMap<IpAddr, usize>>>, IpAddr);
impl IpGuard {
    fn take(map: &Arc<Mutex<HashMap<IpAddr, usize>>>, ip: IpAddr, max: usize) -> Option<Self> {
        let mut g = lock(map);
        let n = g.entry(ip).or_insert(0);
        if *n >= max {
            return None;
        }
        *n += 1;
        Some(Self(map.clone(), ip))
    }
}
impl Drop for IpGuard {
    fn drop(&mut self) {
        let mut g = lock(&self.0);
        if let Some(n) = g.get_mut(&self.1) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                g.remove(&self.1);
            }
        }
    }
}

/// One home server connected to this edge.
pub async fn edge_session(app: Arc<App>, mut d: Duplex) {
    let cfg = app.cfg.edge.clone();
    let me = app.identity.public_hex();
    let ne = nonce();
    let refuse = |why: &str| json!({ "t": "refused", "why": why }).to_string();
    if d.tx
        .send(Frame::Text(
            json!({ "t": "challenge", "key": me, "nonce": ne, "half_close": true }).to_string(),
        ))
        .await
        .is_err()
    {
        return;
    }
    let auth = match next_text(&mut d.rx).await {
        Ok(v) => v,
        Err(_) => return,
    };
    let key = auth
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    let proof = auth.get("proof").and_then(Value::as_str).unwrap_or("");
    // The home server's own challenge for us: a text it chose, answered below. No default is made up for a missing one.
    let Some(nh) = auth
        .get("nonce")
        .and_then(Value::as_str)
        .filter(|n| (16..=64).contains(&n.len()))
    else {
        let _ = d.tx.send(Frame::Text(refuse("it sent no challenge"))).await;
        return;
    };
    if !crate::identity::verify_proof_for(&key, "tunnel-home", &ne, proof) {
        let _ =
            d.tx.send(Frame::Text(refuse("it did not prove it holds its key")))
                .await;
        return;
    }
    let now = crate::net::now_ms() / 1000;
    let verdict = app.trust_view(|t| t.evaluate(&me, &key, now));
    if !matches!(verdict, crate::identity::Verdict::Trusted(_)) {
        let _ = d
            .tx
            .send(Frame::Text(refuse("this edge does not trust that server: its operator must add its key, with its fingerprint, under Other servers")))
            .await;
        return;
    }
    let dir = app.cfg.server.data_dir.clone();
    let port = match app.tunnel.port_for(&dir, &key, cfg.port_min, cfg.port_max) {
        Ok(p) => p,
        Err(e) => {
            let _ = d.tx.send(Frame::Text(refuse(&e))).await;
            return;
        }
    };
    let bind = format!("{}:{port}", cfg.public_bind);
    // A second connection from the same home server replaces the first (it has probably lost its network and come back).
    let old = lock(&app.tunnel.online).remove(&key);
    if let Some(old) = old {
        let _ = old.cancel.send(true);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let listener = match TcpListener::bind(&bind).await {
        Ok(l) => l,
        Err(e) => {
            let _ =
                d.tx.send(Frame::Text(refuse(&format!(
                    "the edge could not open port {port}: {e}"
                ))))
                .await;
            return;
        }
    };
    let ready =
        json!({ "t": "ready", "port": port, "proof": app.identity.prove_for("tunnel-edge", nh) });
    if d.tx.send(Frame::Text(ready.to_string())).await.is_err() {
        return;
    }
    let half_close = auth.get("half_close").and_then(Value::as_bool) == Some(true);
    let mux = Mux::new(
        app.clone(),
        d.tx.clone(),
        cfg.max_streams_per_home,
        half_close,
        None,
    );
    let _close = CloseOnDrop(mux.clone());
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let session = app.tunnel.sessions.fetch_add(1, Ordering::Relaxed);
    lock(&app.tunnel.online).insert(
        key.clone(),
        Online {
            session,
            since: now,
            streams: mux.open.clone(),
            cancel: cancel_tx,
        },
    );
    let per_ip: Arc<Mutex<HashMap<IpAddr, usize>>> = Arc::default();
    let accept_mux = mux.clone();
    let max_ip = cfg.max_conns_per_ip;
    let mut stop = cancel_rx.clone();
    let acceptor = tokio::spawn(async move {
        loop {
            tokio::select! {
                a = listener.accept() => {
                    let Ok((tcp, peer)) = a else {
                        // Out of file descriptors, say: wait a little instead of spinning on the error.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    };
                    let Some(guard) = IpGuard::take(&per_ip, crate::net::ip_group(peer.ip()), max_ip) else { continue };
                    let m = accept_mux.clone();
                    tokio::spawn(async move { m.open_visitor(tcp, peer.ip(), guard).await; });
                }
                _ = stop.changed() => break,
            }
        }
    });
    drive(&mux, d.rx, cancel_rx, || {
        let now = crate::net::now_ms() / 1000;
        app.trust_view(|t| {
            matches!(
                t.evaluate(&me, &key, now),
                crate::identity::Verdict::Trusted(_)
            )
        })
    })
    .await;
    acceptor.abort();
    // Only remove our own entry: a replacement session may already be registered.
    let mut g = lock(&app.tunnel.online);
    if g.get(&key).is_some_and(|o| o.session == session) {
        g.remove(&key);
    }
}

// ---- the home server ----

/// Keeps a tunnel to the edge up while the server runs.
pub fn keep_up(app: Arc<App>, mut stop: watch::Receiver<bool>) {
    if app.cfg.tunnel.edge.is_empty() {
        return;
    }
    tokio::spawn(async move {
        let mut wait = Duration::from_secs(2);
        loop {
            app.tunnel.set_home("connecting", "", None);
            let result = tokio::select! {
                r = connect_once(&app) => r,
                _ = stop.changed() => return,
            };
            match result {
                Ok(()) => {
                    // It was up and then dropped: try again soon.
                    app.tunnel
                        .set_home("connecting", "the connection dropped; trying again", None);
                    wait = Duration::from_secs(2);
                }
                Err(e) => {
                    log::warn!("tunnel: {e}");
                    app.tunnel.set_home("refused", &e, None);
                    wait = (wait * 2).min(Duration::from_secs(300));
                }
            }
            let jitter =
                Duration::from_millis(u64::from(crate::net::now_ms().unsigned_abs() as u32 % 1000));
            tokio::select! {
                () = tokio::time::sleep(wait + jitter) => {}
                _ = stop.changed() => return,
            }
        }
    });
}

fn forward_address(app: &App) -> String {
    let f = app.cfg.tunnel.forward.trim();
    if !f.is_empty() {
        return f.to_owned();
    }
    app.cfg
        .server
        .listen
        .replace("0.0.0.0", "127.0.0.1")
        .replace("[::]", "[::1]")
}

async fn connect_once(app: &Arc<App>) -> Result<(), String> {
    let cfg = &app.cfg.tunnel;
    let mut d = dial(&cfg.edge).await?;
    let challenge = next_text(&mut d.rx).await?;
    let claimed = challenge
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_lowercase();
    if claimed != cfg.edge_key.to_lowercase() {
        return Err(format!(
            "the server at that address is not the edge you set: it has key {}, you set {}",
            crate::identity::fingerprint(&claimed),
            crate::identity::fingerprint(&cfg.edge_key)
        ));
    }
    let Some(ne) = challenge
        .get("nonce")
        .and_then(Value::as_str)
        .filter(|n| (16..=64).contains(&n.len()))
    else {
        return Err("the edge sent a bad challenge".into());
    };
    let half_close = challenge.get("half_close").and_then(Value::as_bool) == Some(true);
    let nh = nonce();
    d.tx.send(Frame::Text(
        json!({ "t": "auth", "key": app.identity.public_hex(), "nonce": nh, "proof": app.identity.prove_for("tunnel-home", ne), "half_close": half_close }).to_string(),
    ))
    .await
    .map_err(|_| "the connection closed".to_owned())?;
    let reply = next_text(&mut d.rx).await?;
    if reply.get("t").and_then(Value::as_str) == Some("refused") {
        return Err(format!(
            "the edge refused this server: {}",
            reply
                .get("why")
                .and_then(Value::as_str)
                .unwrap_or("no reason given")
        ));
    }
    let proof = reply.get("proof").and_then(Value::as_str).unwrap_or("");
    if !crate::identity::verify_proof_for(&claimed, "tunnel-edge", &nh, proof) {
        return Err("the edge did not prove it holds its key".into());
    }
    let port = reply
        .get("port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok());
    app.tunnel.set_home("up", "", port);
    let mux = Mux::new(
        app.clone(),
        d.tx.clone(),
        1000,
        half_close,
        Some(forward_address(app)),
    );
    let _close = CloseOnDrop(mux.clone());
    let (_keep, cancel) = watch::channel(false);
    drive(&mux, d.rx, cancel, || true).await;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_junk_is_ignored() {
        let f = encode(DATA, 7, b"hello");
        assert_eq!(decode(&f), Some((DATA, 7, &b"hello"[..])));
        assert_eq!(decode(&encode(CLOSE, 9, &[])), Some((CLOSE, 9, &b""[..])));
        assert_eq!(decode(&[1, 0, 0]), None);
        assert_eq!(decode(&[]), None);
    }

    #[tokio::test]
    async fn a_stream_from_the_edge_is_counted_against_its_visitor() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = listener.local_addr().unwrap().to_string();
        let who: IpAddr = "203.0.113.9".parse().unwrap();
        let (_tcp, entry) = connect_for(&target, Some(who)).await.unwrap();
        let (_, peer) = listener.accept().await.unwrap();
        assert_eq!(visitor(peer), Some(who));
        drop(entry);
        assert_eq!(visitor(peer), None, "forgotten when the stream ends");
        // An older edge sends no address: the connection is this machine's own, as before.
        let (_tcp, entry) = connect_for(&target, None).await.unwrap();
        let (_, peer) = listener.accept().await.unwrap();
        assert!(entry.is_none());
        assert_eq!(visitor(peer), None);
    }
}
