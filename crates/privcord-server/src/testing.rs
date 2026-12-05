//! A real server for other crates' tests (feature `test-support`): the apps' relay client is checked against the server
//! it will actually talk to, started in this process on a free port, with nothing to install and no other language.

use crate::{config::Config, start};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;

/// A relay running on 127.0.0.1 until dropped. Stores sealed messages for absent listeners (as the apps expect).
pub struct TestRelay {
    pub port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    dir: PathBuf,
}

impl std::fmt::Debug for TestRelay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestRelay")
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl TestRelay {
    /// Starts the relay (the mailbox only: no Nostr, no TURN, no admin panel).
    ///
    /// # Panics
    /// If the server cannot start; this is test support.
    #[must_use]
    #[allow(clippy::expect_used, clippy::panic)]
    pub fn start() -> Self {
        Self::start_with(|_| {})
    }

    /// Like [`TestRelay::start`], with the settings changed by `tweak` (turn the Nostr side on, lower a limit).
    ///
    /// # Panics
    /// If the server cannot start; this is test support.
    #[must_use]
    #[allow(clippy::expect_used, clippy::panic)]
    pub fn start_with(tweak: impl FnOnce(&mut Config)) -> Self {
        let dir = std::env::temp_dir().join(format!("privcord-test-relay-{}", unique_number()));
        std::fs::create_dir_all(&dir).expect("a data directory for the test relay");
        let mut cfg = Config::default();
        cfg.server.listen = "127.0.0.1:0".into();
        cfg.server.data_dir.clone_from(&dir);
        cfg.nostr.enabled = false;
        cfg.admin.enabled = false;
        cfg.turn.enabled = false;
        cfg.relay.store_and_forward = true;
        tweak(&mut cfg);
        let (port_tx, port_rx) = mpsc::channel();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("a runtime for the test relay");
            rt.block_on(async move {
                let running = start(cfg).await.expect("the test relay starts");
                let _ = port_tx.send(running.addr.port());
                let _ = stopped.await;
                running.stop().await;
            });
        });
        let port = port_rx.recv().expect("the test relay reports its port");
        Self {
            port,
            stop: Some(stop),
            thread: Some(thread),
            dir,
        }
    }
}

impl Drop for TestRelay {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A unique-enough number for a directory name (time, process and a counter; not for secrets).
fn unique_number() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(0));
    t ^ (u64::from(std::process::id()) << 32) ^ N.fetch_add(1, Ordering::Relaxed).rotate_left(17)
}
