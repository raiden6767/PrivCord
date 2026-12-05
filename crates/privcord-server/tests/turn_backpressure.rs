#![cfg(feature = "turn")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
//! TURN over a stream is reliable: a frame is queued or the caller is told it was not, a client that stops reading is hung
//! up on, and everything waiting for slow clients together stays under one budget.

use privcord_server::turn_stream::{spawn_listener, StreamMux};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use webrtc_util::Conn;

/// A ChannelData frame (channel 0x4000 and up) with `n` bytes of payload.
fn channel_data(n: usize) -> Vec<u8> {
    let mut f = vec![0x40, 0x01];
    f.extend_from_slice(&u16::try_from(n).unwrap().to_be_bytes());
    f.resize(4 + n, 7);
    f
}

async fn listening(budget_kib: usize) -> (Arc<StreamMux>, SocketAddr, watch::Sender<bool>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let mux = StreamMux::with_budget(addr, budget_kib);
    let (stop, rx) = watch::channel(false);
    spawn_listener(mux.clone(), l, None, rx);
    (mux, addr, stop)
}

async fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..200 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test]
async fn a_client_that_never_reads_is_hung_up_on_and_the_sender_is_told() {
    let (mux, addr, _stop) = listening(64 * 1024).await;
    // Connects and then never reads a byte.
    let mut slow = TcpStream::connect(addr).await.unwrap();
    let client = slow.local_addr().unwrap();
    wait_for("the client is registered", || mux.clients() == 1).await;

    let frame = channel_data(4000);
    let mut first_error = None;
    for i in 0..20_000 {
        if let Err(e) = mux.send_to(&frame, client).await {
            first_error = Some((i, e.to_string()));
            break;
        }
    }
    let (_, why) = first_error
        .expect("a client that does not read must eventually be refused, not reported as sent");
    assert!(
        why.contains("does not read") || why.contains("too much"),
        "{why}"
    );

    // It is disconnected, and what was waiting for it is not held any more.
    wait_for("the stream is gone", || mux.clients() == 0).await;
    wait_for("the budget is given back", || mux.queued_kib() == 0).await;
    assert!(mux.dropped_frames() >= 1);
    // The client sees the connection end (after whatever the kernel had already taken).
    let mut sink = vec![0u8; 64 * 1024];
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match slow.read(&mut sink).await {
                Ok(0) | Err(_) => return true,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert_eq!(ended, Ok(true), "the connection was closed");
}

#[tokio::test]
async fn what_waits_for_all_slow_clients_together_stays_under_the_budget() {
    // A budget of 24 KiB for everyone: a few slow clients use it up and the next frame is refused (while the clients stay
    // connected: the server is full, they did nothing wrong).
    let (mux, addr, _stop) = listening(24).await;
    let mut slow = Vec::new();
    for _ in 0..3 {
        slow.push(TcpStream::connect(addr).await.unwrap());
    }
    wait_for("three clients", || mux.clients() == 3).await;
    let clients: Vec<SocketAddr> = slow.iter().map(|s| s.local_addr().unwrap()).collect();
    let frame = channel_data(8000);
    let mut refused = false;
    'outer: for _ in 0..20_000 {
        for c in &clients {
            match mux.send_to(&frame, *c).await {
                Ok(_) => {}
                Err(e) => {
                    assert!(e.to_string().contains("too much"), "{e}");
                    refused = true;
                    break 'outer;
                }
            }
        }
        assert!(mux.queued_kib() <= 24, "never above the budget");
    }
    assert!(refused, "the budget must be able to run out");
    assert!(mux.queued_kib() <= 24);
    assert_eq!(
        mux.clients(),
        3,
        "refusing a frame for lack of budget disconnects nobody"
    );
}

#[tokio::test]
async fn a_client_that_reads_is_never_refused_and_the_budget_returns() {
    let (mux, addr, _stop) = listening(64).await;
    let mut c = TcpStream::connect(addr).await.unwrap();
    let client = c.local_addr().unwrap();
    wait_for("registered", || mux.clients() == 1).await;
    let frame = channel_data(2000);
    let reader = tokio::spawn(async move {
        let mut got = 0usize;
        let mut buf = vec![0u8; 16 * 1024];
        while got < 500 * 2004 {
            match c.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        got
    });
    for _ in 0..500 {
        // A reading client may briefly have a full queue's worth waiting: wait for room rather than fail.
        loop {
            match mux.send_to(&frame, client).await {
                Ok(_) => break,
                Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
            }
            assert_eq!(mux.clients(), 1, "a client that reads must stay connected");
        }
    }
    assert_eq!(reader.await.unwrap(), 500 * 2004);
    wait_for("the budget is given back", || mux.queued_kib() == 0).await;
}
