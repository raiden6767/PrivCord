//! TURN load for any TURN server (this one, coturn): many phones each get a relay and echo packets through it with a
//! peer on this machine, so both directions of the relay are used. Prints packets per second, loss and round-trip times.
//!
//!   turn_bench --server 127.0.0.1:3478 --user U --pass P [--clients 20] [--packets 2000] [--size 1000] [--window 16] [--pid SERVER_PID]
//!
//! The server must let relays reach 127.0.0.1 (`allow_private_peers = true`; coturn: `allow-loopback-peers`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::Semaphore;
use turn::client::{Client, ClientConfig};
use webrtc_util::Conn;

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter()
        .position(|x| x == name)
        .and_then(|i| a.get(i + 1).cloned())
}
fn num(name: &str, d: usize) -> usize {
    arg(name).and_then(|v| v.parse().ok()).unwrap_or(d)
}

/// (cpu seconds, resident kB) of a process.
fn proc_stats(pid: u32) -> (f64, u64) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let f: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let cpu = (f.get(11).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0)
        + f.get(12).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0))
        / 100.0;
    let rss = std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0);
    (cpu, rss)
}

async fn one_phone(
    server: String,
    user: String,
    pass: String,
    packets: usize,
    size: usize,
    window: usize,
) -> (Vec<Duration>, usize) {
    let conn = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let client = Client::new(ClientConfig {
        stun_serv_addr: String::new(),
        turn_serv_addr: server,
        username: user,
        password: pass,
        realm: "privcord".into(),
        software: String::new(),
        rto_in_ms: 300,
        conn,
        vnet: None,
    })
    .await
    .unwrap();
    client.listen().await.unwrap();
    let relay = Arc::new(client.allocate().await.expect("allocate"));
    let relay_addr = relay.local_addr().unwrap();
    let peer = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let peer_addr = peer.local_addr().unwrap();
    let echo = peer.clone();
    let echoer = tokio::spawn(async move {
        let mut b = vec![0u8; 2048];
        while let Ok((n, _)) = echo.recv_from(&mut b).await {
            let _ = echo.send_to(&b[..n], relay_addr).await;
        }
    });
    let sem = Arc::new(Semaphore::new(window));
    let starts = Arc::new(std::sync::Mutex::new(vec![None::<Instant>; packets]));
    let (r2, s2, st2) = (relay.clone(), sem.clone(), starts.clone());
    let rtts = Arc::new(std::sync::Mutex::new(Vec::with_capacity(packets)));
    let rt2 = rtts.clone();
    let receiver = tokio::spawn(async move {
        let mut b = vec![0u8; 2048];
        while let Ok((n, _)) = r2.recv_from(&mut b).await {
            if n < 4 {
                continue;
            }
            let seq = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
            let t = st2.lock().unwrap().get(seq).copied().flatten();
            if let Some(t) = t {
                rt2.lock().unwrap().push(t.elapsed());
                s2.add_permits(1);
            }
        }
    });
    let mut payload = vec![7u8; size.max(4)];
    for seq in 0..packets {
        // A lost packet never gives its slot back: after a second, count it lost and go on.
        if let Ok(p) = tokio::time::timeout(Duration::from_secs(1), sem.acquire()).await {
            p.unwrap().forget();
        }
        payload[..4].copy_from_slice(&(seq as u32).to_be_bytes());
        starts.lock().unwrap()[seq] = Some(Instant::now());
        relay.send_to(&payload, peer_addr).await.unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while rtts.lock().unwrap().len() < packets && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    receiver.abort();
    echoer.abort();
    let _ = client.close().await;
    let got = rtts.lock().unwrap().clone();
    let lost = packets - got.len();
    (got, lost)
}

#[tokio::main]
async fn main() {
    let server = arg("--server").expect("--server IP:PORT");
    let (user, pass) = (
        arg("--user").expect("--user"),
        arg("--pass").expect("--pass"),
    );
    let (clients, packets, size, window) = (
        num("--clients", 20),
        num("--packets", 2000),
        num("--size", 1000),
        num("--window", 16),
    );
    let pid = arg("--pid").and_then(|p| p.parse::<u32>().ok());
    let before = pid.map(proc_stats);
    let t0 = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..clients {
        tasks.push(tokio::spawn(one_phone(
            server.clone(),
            user.clone(),
            pass.clone(),
            packets,
            size,
            window,
        )));
    }
    let mut all = Vec::new();
    let mut lost = 0;
    for t in tasks {
        let (r, l) = t.await.unwrap();
        all.extend(r);
        lost += l;
    }
    let secs = t0.elapsed().as_secs_f64();
    all.sort();
    let pct = |p: f64| {
        all.get(((all.len() as f64) * p) as usize)
            .copied()
            .unwrap_or_default()
    };
    let sent = clients * packets;
    // Each packet crosses the relay twice (phone to peer, peer back to phone).
    println!(
        "{clients} phones x {packets} packets of {size} B: {} echoed, {lost} lost in {secs:.2} s = {:.0} packets/s through the relay ({:.1} Mbit/s each way), round trip p50 {:?} p99 {:?}",
        all.len(),
        (all.len() * 2) as f64 / secs,
        (all.len() * size * 8) as f64 / secs / 1e6,
        pct(0.5),
        pct(0.99),
    );
    let _ = sent;
    if let (Some(p), Some((c0, _))) = (pid, before) {
        let (c1, rss) = proc_stats(p);
        println!("server: cpu {:.2} s, resident {} kB", c1 - c0, rss);
    }
}
