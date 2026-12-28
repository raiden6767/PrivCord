//! The relay sockets, owned by the desktop shell in Rust instead of by the web page (docs/design/syncengine.md §10).
//!
//! With the sockets here, the window can be closed completely when DuoCord sits in the tray: messages, sync entries
//! and notifications keep arriving with only the Rust engine running. The relay and Nostr protocol logic is the
//! engine's own (`privcord_engine::signaling`), the same the phone uses; this file only carries out what it asks for
//! on real WebSockets: one connection per relay, whatever the number of mailboxes (`SignalingMux`).
//!
//! In private mode every connection goes through Tor's SOCKS proxy, and host names are resolved by Tor (never here).
//!
//! Socket handshakes run off the worker so an unreachable relay cannot stall traffic on healthy links.

use privcord_crypto::rng::{Entropy, OsEntropy};
use privcord_domain::{
    blob::SealedBlob,
    network::{NetworkConfig, SignalingConfig, TransportMode},
    signaling::{PutKind, SignalingStatus},
};
use privcord_engine::signaling::{
    mux::{MuxConfig, MuxEvent, MuxOut, SignalingMux},
    Action, PutRequest,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
    net::{Shutdown, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{channel, Receiver, Sender},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tungstenite::{client::IntoClientRequest, stream::MaybeTlsStream, Message, WebSocket};

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;
#[derive(Default)]
enum ConnectionState {
    #[default]
    Connecting,
    Socket(TcpStream),
    Cancelled,
}

#[derive(Default)]
struct ConnectionAttempt(Mutex<ConnectionState>);

impl ConnectionAttempt {
    fn check(&self) -> Result<(), String> {
        let state = self.0.lock().map_err(|_| "relay connection unavailable")?;
        if matches!(*state, ConnectionState::Cancelled) {
            return Err("relay connection cancelled".into());
        }
        Ok(())
    }

    fn attach(&self, socket: &TcpStream) -> Result<(), String> {
        let mut state = self.0.lock().map_err(|_| "relay connection unavailable")?;
        if matches!(*state, ConnectionState::Cancelled) {
            let _ = socket.shutdown(Shutdown::Both);
            return Err("relay connection cancelled".into());
        }
        *state = ConnectionState::Socket(socket.try_clone().map_err(|e| e.to_string())?);
        Ok(())
    }

    fn cancel(&self) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let ConnectionState::Socket(socket) =
            std::mem::replace(&mut *state, ConnectionState::Cancelled)
        {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

struct PendingHandshake {
    id: u64,
    attempt: Arc<ConnectionAttempt>,
}

type Handshake = (String, u64, Result<Ws, String>);
/// Called with (mailbox, encoded sealed blob) for every blob that arrives.
pub type BlobSink = Arc<dyn Fn(String, String) + Send + Sync>;
/// Called when the relays as a whole go online or offline.
pub type StatusSink = Arc<dyn Fn(bool) + Send + Sync>;
/// A safe relay lifecycle event and a broad failure class; never includes relay URLs or raw socket errors.
pub type DiagnosticSink = Arc<dyn Fn(&'static str, &'static str) + Send + Sync>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
/// How long one read waits on an idle socket.
const READ_WAIT: Duration = Duration::from_millis(2);
const TICK_EVERY: Duration = Duration::from_millis(500);
/// A put waits this long for a relay to be online, as the page did.
const PUT_WAIT: Duration = Duration::from_secs(20);
const PUT_RETRY: Duration = Duration::from_secs(3);
/// Bound publications across the command queue, retries, and in-flight writes.
const MAX_PENDING_PUTS: usize = 256;
/// Give healthy relay sockets a chance to receive even during a burst of commands.
const COMMANDS_PER_PASS: usize = 32;

struct PutSlot(Arc<AtomicUsize>);

impl PutSlot {
    fn acquire(count: &Arc<AtomicUsize>) -> Option<Self> {
        let mut current = count.load(Ordering::Acquire);
        loop {
            if current >= MAX_PENDING_PUTS {
                return None;
            }
            match count.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self(count.clone())),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for PutSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
const IDLE_SLEEP: Duration = Duration::from_millis(60);
/// Keep a sustained stream from turning the worker into an unbounded busy loop while keeping traffic responsive.
const BUSY_SLEEP: Duration = Duration::from_millis(2);
/// A socket that has been silent this long is asked a question (a WebSocket ping, which every relay answers)...
const PING_EVERY_MS: i64 = 20_000;
/// ...and is replaced if nothing at all has come from it for this long. A laptop that slept or changed network leaves
/// sockets that look open and carry nothing; relays do not keep the live signals sent meanwhile.
const DEAD_AFTER_MS: i64 = 55_000;
/// The worker ticks twice a second: a gap this long between two ticks means the machine was asleep.
const RESUME_GAP_MS: i64 = 10_000;

/// When a socket is pinged and when it is given up on (milliseconds; shortened by the tests).
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    ping_every_ms: i64,
    dead_after_ms: i64,
    resume_gap_ms: i64,
}

impl Timing {
    pub fn new(ping_every_ms: i64, dead_after_ms: i64, resume_gap_ms: i64) -> Self {
        Self {
            ping_every_ms,
            dead_after_ms,
            resume_gap_ms,
        }
    }
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            ping_every_ms: PING_EVERY_MS,
            dead_after_ms: DEAD_AFTER_MS,
            resume_gap_ms: RESUME_GAP_MS,
        }
    }
}

enum Cmd {
    Configure {
        config: NetworkConfig,
        socks: Option<String>,
    },
    Subscribe(String),
    Unsubscribe(String),
    /// Stop listening on every mailbox but the idle one, and drop waiting puts (the account they were for is gone).
    Reset,
    Put {
        mailbox: String,
        blob: String,
        kind: PutKind,
        ttl_sec: u32,
        slot: PutSlot,
        until: Instant,
    },
    Stop,
}

/// The relay sockets of one install, on their own thread.
pub struct NativeSignaling {
    tx: Sender<Cmd>,
    online: Arc<AtomicBool>,
    pending_puts: Arc<AtomicUsize>,
    worker: Option<JoinHandle<()>>,
}

impl NativeSignaling {
    pub fn start(sink: BlobSink, status: StatusSink) -> Self {
        Self::start_with(sink, status, Timing::default())
    }

    pub fn start_with(sink: BlobSink, status: StatusSink, timing: Timing) -> Self {
        Self::start_with_diagnostics(sink, status, Arc::new(|_, _| {}), timing)
    }

    pub fn start_with_diagnostics(
        sink: BlobSink,
        status: StatusSink,
        diagnostic: DiagnosticSink,
        timing: Timing,
    ) -> Self {
        let (tx, rx) = channel();
        let online = Arc::new(AtomicBool::new(false));
        let flag = online.clone();
        let worker = std::thread::Builder::new()
            .name("relay-sockets".into())
            .spawn(move || Worker::new(sink, status, diagnostic, flag, timing).run(&rx))
            .ok();
        Self {
            tx,
            online,
            pending_puts: Arc::new(AtomicUsize::new(0)),
            worker,
        }
    }

    /// New network settings (the page's saved JSON) and, in private mode, Tor's SOCKS proxy. Every mailbox's sockets
    /// are opened again with them.
    pub fn configure(&self, network_json: &str, socks: Option<String>) {
        let config = NetworkConfig::parse(Some(network_json));
        let _ = self.tx.send(Cmd::Configure { config, socks });
    }

    pub fn subscribe(&self, mailbox: &str) -> bool {
        self.tx.send(Cmd::Subscribe(mailbox.to_owned())).is_ok()
    }

    pub fn unsubscribe(&self, mailbox: &str) {
        let _ = self.tx.send(Cmd::Unsubscribe(mailbox.to_owned()));
    }

    /// The engine stopped (kill switch, another identity): forget every mailbox it listened on. The sockets stay open.
    pub fn reset(&self) {
        let _ = self.tx.send(Cmd::Reset);
    }

    /// Queues a publication. Return false when offline or full so the engine can retry or choose another route.
    pub fn put(&self, mailbox: &str, blob: &str, kind: PutKind, ttl_sec: u32) -> bool {
        if !self.online() {
            return false;
        }
        let Some(slot) = PutSlot::acquire(&self.pending_puts) else {
            return false;
        };
        self.tx
            .send(Cmd::Put {
                mailbox: mailbox.to_owned(),
                blob: blob.to_owned(),
                kind,
                ttl_sec,
                slot,
                until: Instant::now() + PUT_WAIT,
            })
            .is_ok()
    }

    pub fn online(&self) -> bool {
        self.online.load(Ordering::SeqCst)
    }
}

impl std::fmt::Debug for NativeSignaling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeSignaling")
            .field("online", &self.online())
            .finish_non_exhaustive()
    }
}

impl Drop for NativeSignaling {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

struct PendingPut {
    _slot: PutSlot,
    mailbox: String,
    blob: SealedBlob,
    kind: PutKind,
    ttl_sec: u32,
    until: Instant,
    retry_at: Instant,
}

struct Worker {
    /// A mailbox nobody writes to, kept subscribed so the relay sockets are open (and `online` is true) even before any
    /// conversation or link has a mailbox of its own. Without it a fresh install, with no contacts, reports "offline"
    /// and cannot start linking to another device (which has to find a relay online before it subscribes).
    idle: String,
    config: NetworkConfig,
    socks: Option<String>,
    /// Every mailbox listened on, over one connection per relay (the engine's `SignalingMux` decides what to send where).
    mux: SignalingMux,
    mailboxes: BTreeSet<String>,
    sockets: BTreeMap<String, Ws>,
    /// Read sockets round-robin: a 2 ms timeout per socket made idle CPU grow with relay count.
    next_socket: usize,
    handshakes: BTreeMap<String, PendingHandshake>,
    handshake_tx: Sender<Handshake>,
    handshake_rx: Receiver<Handshake>,
    next_handshake: u64,
    /// Puts waiting for a relay to be online, and puts a relay refused (tried again until their time is up).
    puts: Vec<PendingPut>,
    in_flight: BTreeMap<String, PendingPut>,
    sink: BlobSink,
    status: StatusSink,
    diagnostic: DiagnosticSink,
    online: Arc<AtomicBool>,
    began: Instant,
    last_tick: Instant,
    /// The wall-clock time of the last tick, to notice that the machine was asleep.
    last_tick_wall: i64,
    timing: Timing,
}

fn mux_for(config: &NetworkConfig, timing: Timing) -> SignalingMux {
    let mut cfg = MuxConfig::default();
    if config.transport_mode.allows_internet() {
        for s in &config.signaling {
            match s {
                SignalingConfig::Relay { url } => cfg.relays.push(url.clone()),
                SignalingConfig::Nostr { relays } => cfg.nostr.extend(relays.iter().cloned()),
            }
        }
    }
    SignalingMux::new(&cfg).with_timing(timing.ping_every_ms, timing.dead_after_ms)
}

impl Worker {
    fn new(
        sink: BlobSink,
        status: StatusSink,
        diagnostic: DiagnosticSink,
        online: Arc<AtomicBool>,
        timing: Timing,
    ) -> Self {
        let mut raw = [0u8; 16];
        let _ = OsEntropy.fill(&mut raw);
        let config = NetworkConfig {
            signaling: Vec::new(),
            ..NetworkConfig::default()
        };
        let (handshake_tx, handshake_rx) = channel();
        Self {
            idle: raw.iter().map(|b| format!("{b:02x}")).collect(),
            mux: mux_for(&config, timing),
            config,
            socks: None,
            mailboxes: BTreeSet::new(),
            sockets: BTreeMap::new(),
            next_socket: 0,
            handshakes: BTreeMap::new(),
            handshake_tx,
            handshake_rx,
            next_handshake: 0,
            puts: Vec::new(),
            in_flight: BTreeMap::new(),
            sink,
            status,
            diagnostic,
            online,
            began: Instant::now(),
            last_tick: Instant::now(),
            last_tick_wall: 0,
            timing,
        }
    }

    fn now(&self) -> i64 {
        // Wall-clock milliseconds: the Nostr client stamps events with them.
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or_else(|_| i64::try_from(self.began.elapsed().as_millis()).unwrap_or(0))
    }

    fn run(mut self, rx: &Receiver<Cmd>) {
        loop {
            let iteration_started = Instant::now();
            let mut busy = false;
            for _ in 0..COMMANDS_PER_PASS {
                match rx.try_recv() {
                    Ok(Cmd::Stop) => {
                        self.stop_all();
                        return;
                    }
                    Ok(cmd) => {
                        busy = true;
                        self.handle(cmd);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.stop_all();
                        return;
                    }
                }
            }
            busy |= self.finish_handshakes();
            busy |= self.read_all();
            if self.last_tick.elapsed() >= TICK_EVERY {
                self.last_tick = Instant::now();
                self.tick_all();
            }
            busy |= self.flush_puts();
            self.report();
            let cadence = if busy { BUSY_SLEEP } else { IDLE_SLEEP };
            let elapsed = iteration_started.elapsed();
            if elapsed < cadence {
                std::thread::sleep(cadence - elapsed);
            }
        }
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Configure { config, socks } => {
                // The same settings again (the page sends them on every settings change, even a theme): keep the open
                // sockets, or live signaling sent while they reconnect is lost.
                if config.signaling == self.config.signaling
                    && config.transport_mode.allows_internet()
                        == self.config.transport_mode.allows_internet()
                    && socks == self.socks
                    && !self.sockets.is_empty()
                {
                    self.config = config;
                    return;
                }
                // New settings: close everything and listen again, on the new relays, for every mailbox we had.
                self.stop_all();
                if config.transport_mode == TransportMode::PrivateNetwork {
                    self.puts.clear();
                    self.in_flight.clear();
                }
                self.config = config;
                self.socks = socks;
                self.mux = mux_for(&self.config, self.timing);
                let mut mailboxes: Vec<String> = self.mailboxes.iter().cloned().collect();
                if !mailboxes.contains(&self.idle) {
                    mailboxes.push(self.idle.clone());
                }
                for m in mailboxes {
                    self.subscribe(&m);
                }
            }
            Cmd::Subscribe(m) => {
                if !self.mailboxes.contains(&m) {
                    self.subscribe(&m);
                }
            }
            Cmd::Unsubscribe(m) => {
                if m == self.idle {
                    return;
                }
                if self.mailboxes.remove(&m) {
                    let out = self.mux.unsubscribe(&m);
                    self.apply(out);
                }
            }
            Cmd::Reset => {
                let gone: Vec<String> = self
                    .mailboxes
                    .iter()
                    .filter(|m| **m != self.idle)
                    .cloned()
                    .collect();
                for m in gone {
                    self.handle(Cmd::Unsubscribe(m));
                }
                self.puts.clear();
                self.in_flight.clear();
            }
            Cmd::Put {
                mailbox,
                blob,
                kind,
                ttl_sec,
                slot,
                until,
            } => {
                let now = Instant::now();
                if until <= now || self.config.transport_mode == TransportMode::PrivateNetwork {
                    return;
                }
                if let Some(blob) = SealedBlob::decode(&blob) {
                    self.puts.push(PendingPut {
                        _slot: slot,
                        mailbox,
                        blob,
                        kind,
                        ttl_sec,
                        until,
                        retry_at: now,
                    });
                }
            }
            Cmd::Stop => {}
        }
    }

    fn subscribe(&mut self, mailbox: &str) {
        self.mailboxes.insert(mailbox.to_owned());
        let now = self.now();
        let out = self.mux.subscribe(mailbox, now);
        self.apply(out);
    }

    fn stop_all(&mut self) {
        let out = self.mux.stop();
        self.apply(out);
        for handshake in std::mem::take(&mut self.handshakes).into_values() {
            handshake.attempt.cancel();
        }
        for (_, mut s) in std::mem::take(&mut self.sockets) {
            let _ = s.close(None);
        }
    }

    /// Carries out what the mux asked for, and passes on what it reported.
    fn apply(&mut self, out: MuxOut) {
        let mut pending = vec![out];
        while let Some(out) = pending.pop() {
            for e in out.events {
                match e {
                    MuxEvent::Blob { mailbox, blob, .. } => (self.sink)(mailbox, blob.encode()),
                    MuxEvent::PutOk { put_id } => {
                        self.in_flight.remove(&put_id);
                    }
                    // A relay refused it, or none answered: it goes round again until its time is up.
                    MuxEvent::PutFailed { put_id, .. } => {
                        if let Some(mut p) = self.in_flight.remove(&put_id) {
                            p.retry_at = Instant::now() + PUT_RETRY;
                            if p.retry_at < p.until {
                                self.puts.push(p);
                            }
                        }
                    }
                }
            }
            for a in out.actions {
                let now = self.now();
                match a {
                    Action::Connect { url } => {
                        if !self.start_handshake(&url) {
                            pending.push(self.mux.socket_closed(&url, now));
                        }
                    }
                    Action::Send { url, text } => {
                        let failed = self
                            .sockets
                            .get_mut(&url)
                            .is_none_or(|s| s.send(Message::text(text)).is_err());
                        if failed {
                            self.sockets.remove(&url);
                            pending.push(self.mux.socket_closed(&url, now));
                        }
                    }
                    Action::Ping { url } => {
                        let failed = self
                            .sockets
                            .get_mut(&url)
                            .is_none_or(|s| s.send(Message::Ping(Vec::new().into())).is_err());
                        if failed {
                            self.sockets.remove(&url);
                            pending.push(self.mux.socket_closed(&url, now));
                        }
                    }
                    Action::Close { url } => {
                        if let Some(handshake) = self.handshakes.remove(&url) {
                            handshake.attempt.cancel();
                        }
                        if let Some(mut s) = self.sockets.remove(&url) {
                            let _ = s.close(None);
                        }
                    }
                }
            }
        }
    }

    fn start_handshake(&mut self, url: &str) -> bool {
        self.next_handshake += 1;
        let id = self.next_handshake;
        let tx = self.handshake_tx.clone();
        let socks = self.socks.clone();
        let address = url.to_owned();
        let attempt = Arc::new(ConnectionAttempt::default());
        let task = attempt.clone();
        let spawned = std::thread::Builder::new()
            .name("privcord-relay-connect".into())
            .spawn(move || {
                let result = connect(&address, socks.as_deref(), &task);
                let _ = tx.send((address, id, result));
            });
        if spawned.is_err() {
            return false;
        }
        if let Some(previous) = self
            .handshakes
            .insert(url.to_owned(), PendingHandshake { id, attempt })
        {
            previous.attempt.cancel();
        }
        true
    }

    fn finish_handshakes(&mut self) -> bool {
        let mut busy = false;
        while let Ok((url, id, result)) = self.handshake_rx.try_recv() {
            if self
                .handshakes
                .get(&url)
                .is_none_or(|pending| pending.id != id)
            {
                continue;
            }
            self.handshakes.remove(&url);
            let now = self.now();
            let out = match result {
                Ok(ws) => {
                    self.sockets.insert(url.clone(), ws);
                    (self.diagnostic)("connected", "");
                    self.mux.socket_opened(&url, now)
                }
                Err(error) => {
                    (self.diagnostic)("connection failed", connect_error_class(&error));
                    match handshake_status(&error) {
                        Some(status) => self.mux.socket_refused(&url, status, now),
                        None => self.mux.socket_closed(&url, now),
                    }
                }
            };
            self.apply(out);
            busy = true;
        }
        busy
    }

    /// Reads one socket per pass. The main loop revisits the rest after its short idle sleep.
    fn read_all(&mut self) -> bool {
        let urls: Vec<String> = self.sockets.keys().cloned().collect();
        if urls.is_empty() {
            self.next_socket = 0;
            return false;
        }
        let index = self.next_socket % urls.len();
        self.next_socket = (index + 1) % urls.len();
        let Some(url) = urls.get(index) else {
            return false;
        };
        let url = url.clone();
        let now = self.now();
        let Some(sock) = self.sockets.get_mut(&url) else {
            return false;
        };
        let (out, received_text) = match sock.read() {
            Ok(Message::Text(t)) => (self.mux.socket_message(&url, t.as_str(), now), true),
            Ok(Message::Close(_)) => {
                (self.diagnostic)("connection closed", "relay closed the socket");
                self.sockets.remove(&url);
                (self.mux.socket_closed(&url, now), false)
            }
            Ok(_) => {
                // A pong, a ping, anything: the other end is there.
                self.mux.socket_alive(&url, now);
                return false;
            }
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return false;
            }
            Err(_) => {
                (self.diagnostic)("connection closed", "socket read failed");
                self.sockets.remove(&url);
                (self.mux.socket_closed(&url, now), false)
            }
        };
        // ACKs and subscription responses are also productive reads. Treating them as idle
        // limited a busy relay to one response per 60 ms and unnecessarily filled the queue.
        self.apply(out);
        received_text
    }

    fn tick_all(&mut self) {
        let now = self.now();
        // The worker ticks twice a second. A long gap means the machine slept: every socket is suspect, so all are
        // replaced at once instead of waiting out the silence.
        let elapsed_wall = now.saturating_sub(self.last_tick_wall);
        let clock_discontinuity = self.last_tick_wall != 0
            && (elapsed_wall > self.timing.resume_gap_ms
                || elapsed_wall < -self.timing.resume_gap_ms);
        let out = if clock_discontinuity {
            self.mux.suspect_all(now)
        } else {
            self.mux.tick(now)
        };
        self.apply(out);
        // Measured from the end of the work, not the start: a tick that spent its time connecting to slow relays must not
        // make the next one believe the machine slept (that closed every healthy socket and started the storm again).
        self.last_tick_wall = self.now();
    }

    /// Sends queued puts once a relay is online. Returns whether one went out.
    fn flush_puts(&mut self) -> bool {
        let mut sent = false;
        let mut keep = Vec::new();
        let at = Instant::now();
        for p in std::mem::take(&mut self.puts) {
            if p.until <= at {
                continue;
            }
            if p.retry_at > at || self.mux.status() != SignalingStatus::Online {
                keep.push(p);
                continue;
            }
            // A relay stores items by mailbox and id, even across senders and process restarts.
            let put_id = privcord_crypto::kdf::sha256_hex(
                format!("{}|{}|{}", p.mailbox, p.kind.as_str(), p.blob.encode()).as_bytes(),
            );
            if self.in_flight.contains_key(&put_id) {
                continue;
            }
            let now = self.now();
            let req = PutRequest {
                mailbox: &p.mailbox,
                blob: &p.blob,
                kind: p.kind,
                ttl_sec: p.ttl_sec,
                put_id: &put_id,
            };
            if let Ok(out) = self.mux.put(req, now, &mut OsEntropy) {
                // The mux returns an empty step for a duplicate it is still tracking. This can
                // occur after one relay acknowledged while another remains outstanding. It will
                // never emit a second PutOk, so do not create a phantom in-flight publication.
                if out.actions.is_empty() && out.events.is_empty() {
                    continue;
                }
                self.in_flight.insert(put_id, p);
                self.apply(out);
                sent = true;
            } else {
                // A temporary construction failure must not discard an accepted publication.
                // Keep the original deadline and ordinary retry interval.
                let mut p = p;
                p.retry_at = Instant::now() + PUT_RETRY;
                if p.retry_at < p.until {
                    keep.push(p);
                }
            }
        }
        self.puts.append(&mut keep);
        sent
    }

    fn report(&mut self) {
        let online = self.mux.status() == SignalingStatus::Online;
        if self.online.swap(online, Ordering::SeqCst) != online {
            (self.status)(online);
        }
    }
}

/// The HTTP status a refused WebSocket handshake carried (tungstenite says "HTTP error: 403 Forbidden").
fn handshake_status(error: &str) -> Option<u16> {
    let lower = error.to_ascii_lowercase();
    let rest = lower.split("http error: ").nth(1)?;
    rest.split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn connect_error_class(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("timeout") || error.contains("timed out") {
        "timeout"
    } else if error.contains("dns") || error.contains("resolve") || error.contains("lookup") {
        "DNS lookup"
    } else if error.contains("tls") || error.contains("certificate") {
        "TLS handshake"
    } else if error.contains("proxy") || error.contains("socks") {
        "proxy connection"
    } else if let Some(status) = handshake_status(&error) {
        match status {
            401 | 403 => "login refused by the server",
            429 | 503 => "server busy",
            _ => "server refused the connection",
        }
    } else if error.contains("refused") {
        "connection refused"
    } else {
        "network or socket error"
    }
}

/// What a relay may send in one message: a relay event or a signal is a few KiB, so a megabyte is generous, and a relay
/// that sends the library's default (64 MiB) cannot make the app buffer that much.
fn socket_limits() -> tungstenite::protocol::WebSocketConfig {
    tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(1 << 20))
        .max_frame_size(Some(1 << 20))
}

/// Opens a WebSocket (TLS for `wss://`), through a SOCKS5 proxy when one is given.
fn connect(url: &str, socks: Option<&str>, attempt: &ConnectionAttempt) -> Result<Ws, String> {
    attempt.check()?;
    let request = url.into_client_request().map_err(|e| e.to_string())?;
    let uri = request.uri().clone();
    let host = uri
        .host()
        .ok_or("no host")?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("wss") {
            443
        } else {
            80
        });
    let tcp = match socks {
        Some(proxy) => socks5(proxy, &host, port, attempt)?,
        None => {
            let addresses = (host.as_str(), port)
                .to_socket_addrs()
                .map_err(|e| e.to_string())?;
            let mut result = Err("no address".to_owned());
            for address in addresses {
                attempt.check()?;
                result = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT / 2)
                    .map_err(|e| e.to_string());
                if result.is_ok() {
                    break;
                }
            }
            let socket = result?;
            attempt.attach(&socket)?;
            socket
        }
    };
    attempt.check()?;
    tcp.set_read_timeout(Some(CONNECT_TIMEOUT))
        .map_err(|e| e.to_string())?;
    tcp.set_write_timeout(Some(CONNECT_TIMEOUT))
        .map_err(|e| e.to_string())?;
    #[cfg(feature = "tls")]
    let (ws, _) = tungstenite::client_tls_with_config(request, tcp, Some(socket_limits()), None)
        .map_err(|e| e.to_string())?;
    #[cfg(not(feature = "tls"))]
    let (ws, _) = {
        if uri.scheme_str() == Some("wss") {
            return Err("built without TLS".into());
        }
        tungstenite::client::client_with_config(
            request,
            MaybeTlsStream::Plain(tcp),
            Some(socket_limits()),
        )
        .map_err(|e| e.to_string())?
    };
    // The worker reads sockets round-robin, so a short timeout on each keeps a slow relay from stalling others.
    let stream = match ws.get_ref() {
        MaybeTlsStream::Plain(s) => Some(s),
        #[cfg(feature = "tls")]
        MaybeTlsStream::NativeTls(s) => Some(s.get_ref()),
        _ => None,
    };
    if let Some(s) = stream {
        s.set_read_timeout(Some(READ_WAIT))
            .map_err(|e| e.to_string())?;
    }
    Ok(ws)
}

/// A minimal SOCKS5 CONNECT (no authentication), with the host name resolved by the proxy (Tor).
fn socks5(
    proxy: &str,
    host: &str,
    port: u16,
    attempt: &ConnectionAttempt,
) -> Result<TcpStream, String> {
    let addr = proxy
        .trim_start_matches("socks5h://")
        .trim_start_matches("socks5://");
    let proxy_addr = addr
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .next()
        .ok_or("bad proxy")?;
    attempt.check()?;
    let mut s =
        TcpStream::connect_timeout(&proxy_addr, CONNECT_TIMEOUT).map_err(|e| e.to_string())?;
    attempt.attach(&s)?;
    s.set_read_timeout(Some(CONNECT_TIMEOUT))
        .map_err(|e| e.to_string())?;
    s.write_all(&[5, 1, 0]).map_err(|e| e.to_string())?;
    let mut reply = [0u8; 2];
    s.read_exact(&mut reply).map_err(|e| e.to_string())?;
    if reply != [5, 0] {
        return Err("the proxy refused".into());
    }
    let name = host.as_bytes();
    let len = u8::try_from(name.len()).map_err(|_| "host name too long")?;
    let mut req = vec![5, 1, 0, 3, len];
    req.extend_from_slice(name);
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req).map_err(|e| e.to_string())?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head).map_err(|e| e.to_string())?;
    if head[1] != 0 {
        return Err(format!("the proxy could not connect ({})", head[1]));
    }
    // The bound address that follows, which we do not need.
    let rest = match head[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).map_err(|e| e.to_string())?;
            usize::from(l[0]) + 2
        }
        _ => return Err("bad proxy reply".into()),
    };
    let mut skip = vec![0u8; rest];
    s.read_exact(&mut skip).map_err(|e| e.to_string())?;
    Ok(s)
}

#[cfg(test)]
mod handshake_tests {
    #![allow(clippy::unwrap_used)]
    use super::{connect_error_class, handshake_status, PutSlot, MAX_PENDING_PUTS};
    use super::{
        MuxConfig, MuxEvent, PendingPut, PutKind, PutRequest, SignalingMux, Timing, Worker,
        PUT_WAIT,
    };
    use privcord_crypto::{identity::Identity, rng::SeededEntropy, seal::seal};
    use serde_json::json;
    use std::sync::atomic::AtomicBool;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use std::time::Instant;

    #[test]
    fn publication_slots_cover_all_pending_work_and_return_when_dropped() {
        let count = Arc::new(AtomicUsize::new(0));
        let mut pending: Vec<_> = (0..MAX_PENDING_PUTS)
            .map(|_| PutSlot::acquire(&count).unwrap())
            .collect();
        assert!(PutSlot::acquire(&count).is_none());
        drop(pending.pop());
        pending.push(PutSlot::acquire(&count).unwrap());
        assert!(PutSlot::acquire(&count).is_none());
        drop(pending);
        assert_eq!(count.load(Ordering::Acquire), 0);
    }

    #[test]
    fn repeated_publication_does_not_hold_a_slot_after_first_relay_acknowledged() {
        let mut worker = Worker::new(
            Arc::new(|_, _| {}),
            Arc::new(|_| {}),
            Arc::new(|_, _| {}),
            Arc::new(AtomicBool::new(false)),
            Timing::default(),
        );
        // Drive the actual mux with two synthetic relay endpoints; no real server is contacted.
        let one = "ws://relay-one.invalid";
        let two = "ws://relay-two.invalid";
        worker.mux = SignalingMux::new(&MuxConfig {
            relays: vec![one.into(), two.into()],
            nostr: vec![],
        });
        let now = worker.now();
        let _ = worker.mux.subscribe("box", now);
        let _ = worker.mux.socket_opened(one, now);
        let _ = worker.mux.socket_opened(two, now);
        let mut entropy = SeededEntropy::new("duplicate-native-put");
        let a = Identity::generate(&mut entropy).unwrap();
        let b = Identity::generate(&mut entropy).unwrap();
        let blob = seal(
            &a,
            &b.uid().unwrap(),
            &b.dh_public(),
            &json!({"hello": "test"}),
            &mut entropy,
        )
        .unwrap();
        let id = privcord_crypto::kdf::sha256_hex(
            format!("box|{}|{}", PutKind::Msg.as_str(), blob.encode()).as_bytes(),
        );
        let out = worker
            .mux
            .put(
                PutRequest {
                    mailbox: "box",
                    blob: &blob,
                    kind: PutKind::Msg,
                    ttl_sec: 60,
                    put_id: &id,
                },
                now,
                &mut entropy,
            )
            .unwrap();
        assert_eq!(out.actions.len(), 2);
        let ack = worker
            .mux
            .socket_message(one, &json!({"op":"ok","id":id}).to_string(), now);
        assert!(matches!(ack.events.as_slice(), [MuxEvent::PutOk { .. }]));
        let count = Arc::new(AtomicUsize::new(0));
        worker.puts.push(PendingPut {
            _slot: PutSlot::acquire(&count).unwrap(),
            mailbox: "box".into(),
            blob,
            kind: PutKind::Msg,
            ttl_sec: 60,
            until: Instant::now() + PUT_WAIT,
            retry_at: Instant::now(),
        });
        assert!(!worker.flush_puts());
        assert!(worker.in_flight.is_empty());
        assert_eq!(count.load(Ordering::Acquire), 0);
    }

    #[test]
    fn the_status_of_a_refused_handshake_is_read_from_the_error() {
        assert_eq!(handshake_status("HTTP error: 403 Forbidden"), Some(403));
        assert_eq!(
            handshake_status("HTTP error: 429 Too Many Requests"),
            Some(429)
        );
        assert_eq!(handshake_status("connection refused"), None);
        assert_eq!(handshake_status("HTTP error: "), None);
        assert_eq!(
            connect_error_class("HTTP error: 401 Unauthorized"),
            "login refused by the server"
        );
    }
}
