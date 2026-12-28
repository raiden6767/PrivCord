//! The account's other devices on the local network, with no internet and no relay (docs/design/syncengine.md step 7).
//!
//! Every few seconds this sends the engine's beacon (`lan_beacon`) to the network's broadcast address and listens for
//! the others'. A beacon only devices of the account can read names one of them and the port it listens on; the side
//! the engine picks opens a TCP connection there. Its first line is a fresh beacon of its own, so the other side knows
//! (and checks) who it is; after that each line is one frame, and the engine authenticates and encrypts the link with
//! both devices' own keys, as over Bluetooth. Only the standard library: one thread for beacons out, one for beacons
//! in, one to accept, and one reader per connection.

use std::{
    collections::{HashMap, VecDeque},
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::Duration,
};

/// What the network side needs from the engine.
pub trait LanEngine: Send + Sync + 'static {
    /// The beacon to send now, saying we listen on `port` (`None`: nothing to find).
    fn beacon(&self, port: u16) -> Option<String>;
    /// A beacon heard: `(address, port, we connect)` when it is another device of ours.
    fn seen(&self, beacon: &str) -> Option<(String, u16, bool)>;
    fn link_up(&self, peer: &str);
    fn frame(&self, peer: &str, text: &str);
    fn link_down(&self, peer: &str);
}

/// Where beacons go and how often.
#[derive(Debug, Clone)]
pub struct LanConfig {
    /// The UDP port beacons are heard on.
    pub beacon_port: u16,
    /// Where beacons are sent (the broadcast address; loopback ports in tests).
    pub targets: Vec<SocketAddr>,
    pub every: Duration,
}

/// The well-known UDP port for beacons.
pub const BEACON_PORT: u16 = 47_811;
/// The longest line read from a connection (a frame is at most 128 KiB, and JSON-escaped text fits well within this).
const MAX_LINE: usize = 512 * 1024;
/// The longest first line (a beacon) accepted from a connection that has not proved anything yet.
const MAX_HELLO: usize = 4096;

impl Default for LanConfig {
    fn default() -> Self {
        Self {
            beacon_port: BEACON_PORT,
            targets: vec![SocketAddr::from(([255, 255, 255, 255], BEACON_PORT))],
            every: Duration::from_secs(5),
        }
    }
}

type Conns = Arc<Mutex<HashMap<String, Arc<TcpStream>>>>;
/// Beacons already heard (broadcast, so anyone on the network has them too) or already used as a hello. A connection's
/// hello is a fresh beacon made for it, never one of these: a copy is someone replaying it to take that device's place.
type Heard = Arc<Mutex<VecDeque<String>>>;
/// ponytail: how many beacons are remembered (a device sends one every 5 s); an older one replayed still passes here,
/// and only then is refused by the link's own handshake.
const HEARD_MAX: usize = 4096;

/// Remembers `beacon`; `false` if it was already known.
fn first_time(heard: &Heard, beacon: &str) -> bool {
    let Ok(mut h) = heard.lock() else {
        return false;
    };
    if h.iter().any(|b| b == beacon) {
        return false;
    }
    if h.len() >= HEARD_MAX {
        h.pop_front();
    }
    h.push_back(beacon.to_owned());
    true
}

impl std::fmt::Debug for Lan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Lan")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

pub struct Lan {
    conns: Conns,
    stop: Arc<AtomicBool>,
    engine: Arc<dyn LanEngine>,
    /// The TCP port this device listens on.
    pub port: u16,
}

impl Lan {
    pub fn start(config: LanConfig, engine: Arc<dyn LanEngine>) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        let port = listener.local_addr()?.port();
        // A LAN that was just stopped can still hold the port for a moment (its listener waits up to half a second).
        let mut tries = 0;
        let udp = loop {
            match UdpSocket::bind(("0.0.0.0", config.beacon_port)) {
                Ok(udp) => break udp,
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && tries < 15 => {
                    tries += 1;
                    thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e),
            }
        };
        udp.set_broadcast(true)?;
        udp.set_read_timeout(Some(Duration::from_millis(500)))?;
        let lan = Self {
            conns: Arc::new(Mutex::new(HashMap::new())),
            stop: Arc::new(AtomicBool::new(false)),
            engine: engine.clone(),
            port,
        };
        // Beacons out.
        {
            let (udp, engine, stop, cfg) =
                (udp.try_clone()?, engine.clone(), lan.stop.clone(), config);
            thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Some(b) = engine.beacon(port) {
                        for t in &cfg.targets {
                            let _ = udp.send_to(b.as_bytes(), t);
                        }
                    }
                    // Wakes often to see the stop flag: this thread holds the beacon port, and a restart right
                    // after a stop (relinking, first setup) could not bind it again while it slept.
                    let until = std::time::Instant::now() + cfg.every;
                    while std::time::Instant::now() < until && !stop.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(100).min(cfg.every));
                    }
                }
            });
        }
        let heard: Heard = Arc::default();
        // Beacons in: the side the engine picks connects.
        {
            let (engine, stop, conns, heard) = (
                engine.clone(),
                lan.stop.clone(),
                lan.conns.clone(),
                heard.clone(),
            );
            thread::spawn(move || {
                let mut buf = vec![0u8; 2048];
                while !stop.load(Ordering::Relaxed) {
                    let Ok((n, from)) = udp.recv_from(&mut buf) else {
                        continue;
                    };
                    let Some(text) = buf.get(..n).and_then(|b| std::str::from_utf8(b).ok()) else {
                        continue;
                    };
                    let Some((peer, their_port, initiator)) = engine.seen(text) else {
                        continue;
                    };
                    first_time(&heard, text);
                    let known = conns.lock().is_ok_and(|c| c.contains_key(&peer));
                    if !initiator || known {
                        continue;
                    }
                    let Ok(stream) = TcpStream::connect_timeout(
                        &SocketAddr::new(from.ip(), their_port),
                        Duration::from_secs(3),
                    ) else {
                        continue;
                    };
                    // Who we are, for the other side: a fresh beacon of ours.
                    let Some(hello) = engine.beacon(port) else {
                        continue;
                    };
                    let mut w = match stream.try_clone() {
                        Ok(w) => w,
                        Err(_) => continue,
                    };
                    if writeln!(w, "{hello}").is_err() {
                        continue;
                    }
                    open(peer, stream, None, &conns, &engine, &stop);
                }
            });
        }
        // Connections in.
        {
            let (engine, stop, conns) = (engine, lan.stop.clone(), lan.conns.clone());
            listener.set_nonblocking(false)?;
            thread::spawn(move || {
                // Each connection's hello is read on a thread of its own: one that says nothing must not hold up the
                // others (it would, for the whole read timeout, if they queued behind it). At most `MAX_HELLOS` wait at once.
                let waiting = Arc::new(AtomicUsize::new(0));
                for stream in listener.incoming() {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    if waiting.fetch_add(1, Ordering::AcqRel) >= MAX_HELLOS {
                        waiting.fetch_sub(1, Ordering::AcqRel);
                        continue; // dropped: closes the connection
                    }
                    let (engine, stop, conns, waiting, heard) = (
                        engine.clone(),
                        stop.clone(),
                        conns.clone(),
                        waiting.clone(),
                        heard.clone(),
                    );
                    thread::spawn(move || {
                        accept(stream, &conns, &heard, &engine, &stop);
                        waiting.fetch_sub(1, Ordering::AcqRel);
                    });
                }
            });
        }
        Ok(lan)
    }

    /// Sends one frame to a device we are connected to. `false` when there is no such connection (or it broke).
    pub fn send(&self, peer: &str, frame: &str) -> bool {
        self.send_if_connected(peer, frame).unwrap_or(false)
    }

    /// Distinguish an absent LAN route from a failed write on the current LAN session.
    pub(crate) fn send_if_connected(&self, peer: &str, frame: &str) -> Option<bool> {
        let stream = self.conns.lock().ok()?.get(peer)?.clone();
        if writeln!(&*stream, "{frame}").is_ok() {
            return Some(true);
        }
        // The reader owns link-down reporting, including when a write wakes it by closing the socket.
        let _ = stream.shutdown(std::net::Shutdown::Both);
        Some(false)
    }

    pub fn connected(&self, peer: &str) -> bool {
        self.conns.lock().is_ok_and(|c| c.contains_key(peer))
    }

    /// Closes the connection to one device (the engine dropped the link).
    pub fn close(&self, peer: &str) {
        if let Some(s) = self.conns.lock().ok().and_then(|mut c| c.remove(peer)) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        // Turned off with the engine still running, the engine would otherwise keep those devices linked over sockets
        // that are gone. Told here rather than by the readers: a blocked read is not always woken by the shutdown (on
        // Windows it can wait for the other side), and once out of the map a reader reports nothing itself.
        let gone: Vec<String> = match self.conns.lock() {
            Ok(mut c) => c
                .drain()
                .map(|(peer, s)| {
                    let _ = s.shutdown(std::net::Shutdown::Both);
                    peer
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        for peer in gone {
            self.engine.link_down(&peer);
        }
        // Wake the accept loop so it sees the stop.
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

/// The most connections whose hello is being waited for at once.
const MAX_HELLOS: usize = 16;

/// Reads the hello of one incoming connection and, if it is another device of ours, opens it.
fn accept(
    stream: TcpStream,
    conns: &Conns,
    heard: &Heard,
    engine: &Arc<dyn LanEngine>,
    stop: &Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut first = String::new();
    let Ok(mut r) = stream.try_clone().map(BufReader::new) else {
        return;
    };
    // The first line is a beacon of a few hundred bytes: anything longer is not one, and is not read to the end
    // (a machine on the network could otherwise send endless text without a line break).
    if r.by_ref()
        .take(MAX_HELLO as u64)
        .read_line(&mut first)
        .is_err()
        || !first.ends_with('\n')
    {
        return;
    }
    // Only another device of ours, saying so with a beacon of its own (one we would not connect to:
    // it is the side that connects).
    let Some((peer, _, false)) = engine.seen(first.trim()) else {
        return;
    };
    if !first_time(heard, first.trim()) {
        return;
    }
    let _ = stream.set_read_timeout(None);
    open(peer, stream, Some(r), conns, engine, stop);
}

/// A connection to another device of ours is open: register it, tell the engine, and read frames until it ends.
fn open(
    peer: String,
    stream: TcpStream,
    reader: Option<BufReader<TcpStream>>,
    conns: &Conns,
    engine: &Arc<dyn LanEngine>,
    stop: &Arc<AtomicBool>,
) {
    let Some(mut r) = reader.or_else(|| stream.try_clone().ok().map(BufReader::new)) else {
        return;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let stream = Arc::new(stream);
    {
        let Ok(mut connections) = conns.lock() else {
            return;
        };
        if stop.load(Ordering::Relaxed) || connections.contains_key(&peer) {
            return;
        }
        connections.insert(peer.clone(), Arc::clone(&stream));
    }
    engine.link_up(&peer);
    let (conns, engine, stop) = (conns.clone(), engine.clone(), stop.clone());
    thread::spawn(move || {
        let mut line = String::new();
        loop {
            line.clear();
            match r.by_ref().take(MAX_LINE as u64).read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if !line.ends_with('\n') => break, // too long: not one of ours
                Ok(_) => {
                    let current = conns
                        .lock()
                        .is_ok_and(|c| c.get(&peer).is_some_and(|link| Arc::ptr_eq(link, &stream)));
                    if !current {
                        break;
                    }
                    engine.frame(&peer, line.trim_end());
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
        }
        let gone = conns.lock().is_ok_and(|mut c| {
            if !c.get(&peer).is_some_and(|link| Arc::ptr_eq(link, &stream)) {
                return false;
            }
            c.remove(&peer);
            true
        });
        if gone {
            engine.link_down(&peer);
        }
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use std::sync::mpsc::{channel, Sender};

    /// The tests pick free ports and bind them a moment later: run side by side, two can pick the same one. One at a time.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    fn alone() -> std::sync::MutexGuard<'static, ()> {
        ONE_AT_A_TIME
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Two "devices" that know each other's beacon text.
    struct Fake {
        me: &'static str,
        other: &'static str,
        connect: bool,
        events: Mutex<Sender<String>>,
    }

    impl LanEngine for Fake {
        /// Fresh each time, as the engine's are (a new nonce).
        fn beacon(&self, port: u16) -> Option<String> {
            static NONCE: AtomicUsize = AtomicUsize::new(0);
            let n = NONCE.fetch_add(1, Ordering::Relaxed);
            Some(format!("dcl1.{}.{port}.{n}", self.me))
        }
        fn seen(&self, beacon: &str) -> Option<(String, u16, bool)> {
            let rest = beacon.strip_prefix("dcl1.")?;
            let (who, rest) = rest.split_once('.')?;
            let port = rest.split('.').next()?;
            (who == self.other).then(|| (who.to_owned(), port.parse().unwrap(), self.connect))
        }
        fn link_up(&self, peer: &str) {
            let _ = self
                .events
                .lock()
                .unwrap()
                .send(format!("{}: up {peer}", self.me));
        }
        fn frame(&self, peer: &str, text: &str) {
            let _ = self
                .events
                .lock()
                .unwrap()
                .send(format!("{}: {peer} says {text}", self.me));
        }
        fn link_down(&self, peer: &str) {
            let _ = self
                .events
                .lock()
                .unwrap()
                .send(format!("{}: down {peer}", self.me));
        }
    }

    fn free_udp_ports() -> (u16, u16) {
        // Keep the first reservation open while choosing the second: releasing each socket
        // inside `free_udp_port` let Windows hand the same ephemeral port back twice.
        let first = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let second = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let ports = (
            first.local_addr().unwrap().port(),
            second.local_addr().unwrap().port(),
        );
        drop((first, second));
        ports
    }

    fn free_udp_port() -> u16 {
        UdpSocket::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[test]
    fn the_first_frame_can_arrive_with_the_beacon() {
        let _alone = alone();
        let (tx, rx) = channel();
        let b = Lan::start(
            LanConfig {
                beacon_port: free_udp_port(),
                targets: vec![],
                every: Duration::from_millis(100),
            },
            Arc::new(Fake {
                me: "b",
                other: "a",
                connect: false,
                events: Mutex::new(tx),
            }),
        )
        .unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
        stream.write_all(b"dcl1.a.12345\ninitial frame\n").unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "b: up a");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "b: a says initial frame"
        );
        // Turning the local network off takes its links down for the engine too.
        b.stop();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "b: down a"
        );
        assert!(!b.connected("a"));
    }

    #[test]
    fn a_broadcast_beacon_played_back_as_a_hello_is_refused() {
        let _alone = alone();
        let (tx, rx) = channel();
        let port = free_udp_port();
        let b = Lan::start(
            LanConfig {
                beacon_port: port,
                targets: vec![],
                every: Duration::from_millis(100),
            },
            Arc::new(Fake {
                me: "b",
                other: "a",
                connect: false,
                events: Mutex::new(tx),
            }),
        )
        .unwrap();
        // Device a's beacon, as everyone on the network hears it.
        let udp = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        udp.send_to(b"dcl1.a.12345", ("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let mut replay = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
        replay.write_all(b"dcl1.a.12345\n").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
        // The real device, with a fresh beacon of its own, still gets in.
        let mut real = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
        real.write_all(b"dcl1.a.12346\n").unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "b: up a");
        b.stop();
    }

    #[test]
    fn a_silent_connection_does_not_hold_up_a_real_device() {
        let _alone = alone();
        let (tx, rx) = channel();
        let b = Lan::start(
            LanConfig {
                beacon_port: free_udp_port(),
                targets: vec![],
                every: Duration::from_millis(100),
            },
            Arc::new(Fake {
                me: "b",
                other: "a",
                connect: false,
                events: Mutex::new(tx),
            }),
        )
        .unwrap();
        // Someone on the network opens connections and says nothing: each would hold the listener for the whole read timeout.
        let silent: Vec<_> = (0..4)
            .map(|_| TcpStream::connect(("127.0.0.1", b.port)).unwrap())
            .collect();
        let mut stream = TcpStream::connect(("127.0.0.1", b.port)).unwrap();
        stream.write_all(b"dcl1.a.12345\n").unwrap();
        // Well inside the 5 s read timeout of the silent ones.
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "b: up a");
        drop(silent);
        b.stop();
    }

    #[test]
    fn two_devices_find_each_other_and_exchange_frames() {
        let _alone = alone();
        let (tx, rx) = channel();
        let (pa, pb) = free_udp_ports();
        let cfg = |to: u16, me: u16| LanConfig {
            beacon_port: me,
            targets: vec![SocketAddr::from(([127, 0, 0, 1], to))],
            every: Duration::from_millis(100),
        };
        let a = Lan::start(
            cfg(pb, pa),
            Arc::new(Fake {
                me: "a",
                other: "b",
                connect: true,
                events: Mutex::new(tx.clone()),
            }),
        )
        .unwrap();
        let b = Lan::start(
            cfg(pa, pb),
            Arc::new(Fake {
                me: "b",
                other: "a",
                connect: false,
                events: Mutex::new(tx),
            }),
        )
        .unwrap();
        let mut seen = Vec::new();
        let wait = |seen: &mut Vec<String>, what: &str| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !seen.iter().any(|e| e == what) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "waiting for {what}: {seen:?}"
                );
                if let Ok(e) = rx.recv_timeout(Duration::from_millis(200)) {
                    seen.push(e);
                }
            }
        };
        wait(&mut seen, "a: up b");
        wait(&mut seen, "b: up a");
        assert!(a.send("b", "{\"kind\":\"ping\"}"));
        wait(&mut seen, "b: a says {\"kind\":\"ping\"}");
        assert!(b.send("a", "hello back"));
        wait(&mut seen, "a: b says hello back");
        // One connection, not two.
        assert_eq!(seen.iter().filter(|e| e.contains(": up ")).count(), 2);
        a.close("b");
        wait(&mut seen, "b: down a");
        a.stop();
        b.stop();
    }
}
