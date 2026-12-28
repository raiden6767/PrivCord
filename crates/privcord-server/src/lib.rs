//! A relay (a mailbox for sealed messages) and an optional TURN server, in one program you run yourself.
//!
//! The server carries sealed messages and cannot read them. Whoever runs it is responsible for it.

pub mod abuse;
pub mod acme;
pub mod admin;
pub mod backup;
pub mod backups;
pub mod config;
pub mod fsutil;
pub mod health;
pub mod identity;
pub mod limits;
pub mod nat;
pub mod net;
pub mod node;
pub mod nostr;
pub mod peers;
pub mod portmap;
pub mod protocols;
mod push_wake;
pub mod record;
pub mod relay;
pub mod s3;
pub mod serve;
pub mod store;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod tls;
pub mod tunnel;
pub mod turn_role;
#[cfg(feature = "turn")]
pub mod turn_stream;
pub mod update;

use axum::serve::ListenerExt;
use config::Config;
use relay::Relay;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

/// A server that is running: where it listens, and how to stop it.
pub struct Running {
    pub addr: SocketAddr,
    stop: tokio::sync::watch::Sender<bool>,
    done: tokio::task::JoinHandle<()>,
    relay: Option<Arc<Relay>>,
    turn_port: Option<u16>,
    turn_ports: Option<(Option<u16>, Option<u16>)>,
    tls_addr: Option<SocketAddr>,
    tls: Option<Arc<tls::Tls>>,
    admin_addr: Option<SocketAddr>,
    admin_token: Option<String>,
    usage: Arc<limits::Usage>,
    app: Arc<net::App>,
    _data_lock: std::fs::File,
}

impl Running {
    /// Asks the supervisor (see [`supervise`]) to restart with the panel's current choices.
    pub fn request_restart(&self) {
        self.app.restart.notify_one();
    }

    /// The same, as something that can be kept and called later (the admin panel and tests use it).
    pub fn restart_handle(&self) -> impl Fn() + Send + Sync + 'static {
        let app = self.app.clone();
        move || app.restart.notify_one()
    }

    /// How the tunnel to the edge stands (home end), for tests and the health page.
    pub fn tunnel_status(&self) -> tunnel::HomeStatus {
        self.app.tunnel.home()
    }

    /// The settings this run started with (the file with the panel's choices laid over it).
    pub fn config(&self) -> &Config {
        &self.app.cfg
    }

    /// The traffic counted this month.
    pub fn usage(&self) -> &Arc<limits::Usage> {
        &self.usage
    }

    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.done.await;
        if let Some(r) = &self.relay {
            r.close(net::now_ms());
            // Connections may still hold the relay for a moment; the event database is let go now, so the next start in
            // this process (or the next process) can open it.
            if let Some(store) = r.nostr().and_then(|n| n.store()) {
                store.close();
            }
        }
    }

    /// The UDP port the TURN role listens on, if it is running.
    /// Where the HTTPS side listens, if it does.
    pub fn tls_addr(&self) -> Option<SocketAddr> {
        self.tls_addr
    }

    /// The certificate in use (tests use it to trust a self-signed one).
    pub fn tls(&self) -> Option<&Arc<tls::Tls>> {
        self.tls.as_ref()
    }

    /// The TCP and TLS ports of the TURN role, when they are on.
    pub fn turn_stream_ports(&self) -> (Option<u16>, Option<u16>) {
        self.turn_ports.unwrap_or((None, None))
    }

    /// Where the admin panel listens, if it is on.
    pub fn admin_addr(&self) -> Option<SocketAddr> {
        self.admin_addr
    }

    /// The one-time setup code of a server that has no admin yet (only then): it works once, for 15 minutes.
    pub fn admin_setup_code(&self) -> Option<&str> {
        self.admin_token.as_deref()
    }

    pub fn turn_port(&self) -> Option<u16> {
        self.turn_port
    }

    pub fn relay(&self) -> Option<&Arc<Relay>> {
        self.relay.as_ref()
    }
}

/// Starts what `cfg` asks for. The returned address is the one the web side listens on.
pub async fn start(mut cfg: Config) -> Result<Running, String> {
    if cfg.server.private_network_id.is_none()
        && cfg.turn.enabled
        && !cfg.turn.stun_only
        && matches!(cfg.turn.public_ip.trim(), "" | "auto")
    {
        cfg.turn.public_ip = nat::public_ip().await?.to_string();
    }
    let problems = cfg.problems();
    if !problems.is_empty() {
        return Err(problems.join("; "));
    }
    let restoring = backup::restore_stage(&cfg.server.data_dir);
    if restoring.exists() {
        return Err(format!(
            "restore staging folder exists at {}; finish the restore before starting",
            restoring.display()
        ));
    }
    let data_lock = fsutil::lock_data_dir(&cfg.server.data_dir)?;
    if restoring.exists() {
        return Err(format!(
            "restore staging folder exists at {}; finish the restore before starting",
            restoring.display()
        ));
    }
    config::bind_private_scope(&cfg.server)?;
    limits::apply_disk_budget(&mut cfg);
    if let Some(cap) =
        health::memory_available_kb().and_then(|kb| limits::apply_memory_budget(&mut cfg, kb))
    {
        eprintln!("the machine has little free memory: the Nostr store is capped at {} MB (set nostr.backend = \"disk\" to keep more)", cap / (1024 * 1024));
    }
    let usage = limits::Usage::load(&cfg.server.data_dir, &cfg.limits);
    let tls = if cfg.wants_tls() {
        Some(tls::Tls::load(
            &cfg.tls,
            &cfg.server.data_dir,
            &cfg.turn.public_ip,
        )?)
    } else {
        None
    };
    // How the logs are written: a check on every record and, with a key, encryption (see record.rs).
    let codec = Arc::new(record::Codec::from_config(&cfg.storage)?);
    let relay = if cfg.relay.enabled || cfg.nostr.enabled {
        let store = if cfg.relay.enabled && cfg.relay.store_and_forward {
            Some(store::Store::open_with(
                &cfg.server.data_dir,
                codec.clone(),
            )?)
        } else {
            None
        };
        let mut r = Relay::new(cfg.relay.clone(), store, net::now_ms());
        if cfg.nostr.enabled {
            r = r.with_nostr(Arc::new(nostr::Nostr::with_codec(
                cfg.nostr.clone(),
                &cfg.server.data_dir,
                codec.clone(),
            )?));
        }
        Some(Arc::new(r))
    } else {
        None
    };
    // TURN logins are refused for blocked addresses too; the list lives in the web side, which is built after TURN starts.
    #[cfg(feature = "turn")]
    let block_check: turn_role::server::BlockCheck = Arc::default();
    #[cfg(feature = "turn")]
    let turn = if cfg.turn.enabled {
        let secret = turn_role::load_or_make_secret_with(&cfg.server.data_dir, &codec)?;
        // STUN-only never hands out a relay address, so it needs no public address (and works offline).
        let ip: std::net::IpAddr = if cfg.turn.stun_only {
            std::net::Ipv4Addr::LOCALHOST.into()
        } else {
            cfg.turn
                .public_ip
                .parse()
                .map_err(|_| "bad turn.public_ip".to_owned())?
        };
        let server = turn_role::server::start(
            &cfg.turn,
            secret.clone(),
            ip,
            tls.as_deref(),
            usage.clone(),
            block_check.clone(),
        )
        .await?;
        // What phones are told: UDP first, then the ways through a network that blocks it.
        let mut urls = vec![format!("turn:{ip}:{}", server.addr.port())];
        if let Some(a) = server.tcp_addr {
            urls.push(format!("turn:{ip}:{}?transport=tcp", a.port()));
        }
        if let Some(a) = server.tls_addr {
            let host = if cfg.tls.domain.is_empty() {
                ip.to_string()
            } else {
                cfg.tls.domain.clone()
            };
            urls.push(format!("turns:{host}:{}?transport=tcp", a.port()));
        }
        Some((server, secret, urls))
    } else {
        None
    };
    #[cfg(not(feature = "turn"))]
    if cfg.turn.enabled {
        return Err("this build has no TURN support".into());
    }
    let listener = tokio::net::TcpListener::bind(&cfg.server.listen)
        .await
        .map_err(|e| format!("could not listen on {}: {e}", cfg.server.listen))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    #[cfg(feature = "turn")]
    let (turn_server, turn_info) = match turn {
        // STUN-only has no logins to hand out: /turn answers "not here".
        Some((s, secret, urls)) => (Some(s), (!cfg.turn.stun_only).then_some((secret, urls))),
        None => (None, None),
    };
    #[cfg(feature = "turn")]
    let turn_port = turn_server.as_ref().map(|t| t.addr.port());
    #[cfg(feature = "turn")]
    let turn_ports = turn_server
        .as_ref()
        .map(|t| (t.tcp_addr.map(|a| a.port()), t.tls_addr.map(|a| a.port())));
    #[cfg(not(feature = "turn"))]
    let turn_ports: Option<(Option<u16>, Option<u16>)> = None;
    #[cfg(not(feature = "turn"))]
    let turn_port = None;
    #[cfg(not(feature = "turn"))]
    let turn_info = None;
    let portmap_status: portmap::Status = Arc::default();
    // What the router is asked to forward: the ports this server listens on (never the admin panel's).
    let mut mapped_ports: Vec<(portmap::Proto, u16)> = vec![(portmap::Proto::Tcp, addr.port())];
    if let Some(p) = cfg
        .tls
        .https_listen
        .parse::<SocketAddr>()
        .ok()
        .filter(|_| !cfg.tls.https_listen.is_empty())
    {
        mapped_ports.push((portmap::Proto::Tcp, p.port()));
    }
    if let Some(p) = turn_port {
        mapped_ports.push((portmap::Proto::Udp, p));
        if !cfg.turn.stun_only {
            mapped_ports
                .extend((cfg.turn.min_port..=cfg.turn.max_port).map(|p| (portmap::Proto::Udp, p)));
        }
    }
    // TURN over TCP and over TLS each have their own port: both are forwarded (only the first one was).
    let (turn_tcp, turn_tls) = match turn_ports {
        Some((tcp, tls)) => (tcp, tls),
        None => (None, None),
    };
    mapped_ports.extend(
        [turn_tcp, turn_tls]
            .into_iter()
            .flatten()
            .map(|p| (portmap::Proto::Tcp, p)),
    );
    let want_port_mapping = cfg.server.port_mapping;
    let https_listen = cfg.tls.https_listen.clone();
    let acme_cfg = cfg.tls.clone();
    let admin_cfg = cfg.admin.clone();
    let data_dir = cfg.server.data_dir.clone();
    let http_limits = serve::HttpLimits::from_config(&cfg.server);
    let app = Arc::new(net::App::new(
        cfg,
        relay.clone(),
        turn_info,
        usage.clone(),
        portmap_status.clone(),
    ));
    #[cfg(feature = "turn")]
    {
        let for_turn = app.clone();
        let _ = block_check.set(Arc::new(move |ip| for_turn.ip_blocked(ip)));
    }
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let router = net::router(app.clone());
    let mut for_server = stopped.clone();
    // Everything that can fail (a port taken, the admin files) is done before any task is started: a start that fails then
    // leaves nothing running that still holds the event database or a port, so the supervisor's fallback start can reuse them.
    let tls_ready = match (&tls, https_listen.is_empty()) {
        (Some(t), false) => {
            let tcp = tokio::net::TcpListener::bind(&https_listen)
                .await
                .map_err(|e| format!("could not listen for HTTPS on {https_listen}: {e}"))?;
            let listener =
                tls::TlsListener::new(tcp, t.https.clone()).map_err(|e| e.to_string())?;
            let addr = axum::serve::Listener::local_addr(&listener).map_err(|e| e.to_string())?;
            Some((listener, addr))
        }
        _ => None,
    };
    enum AdminIo {
        Tls(tls::TlsListener),
        Plain(tokio::net::TcpListener),
    }
    let admin_ready = if admin_cfg.enabled {
        let (state, first) = admin::AdminState::open(
            &data_dir,
            app.clone(),
            tls.as_ref().is_some_and(|t| t.self_signed),
        )?;
        let tcp = tokio::net::TcpListener::bind(&admin_cfg.listen)
            .await
            .map_err(|e| {
                format!(
                    "could not listen for the admin panel on {}: {e}",
                    admin_cfg.listen
                )
            })?;
        let bound = tcp.local_addr().map_err(|e| e.to_string())?;
        let io = match (admin_cfg.tls, &tls) {
            (true, Some(t)) => AdminIo::Tls(
                tls::TlsListener::new(tcp, t.https.clone()).map_err(|e| e.to_string())?,
            ),
            _ => AdminIo::Plain(tcp),
        };
        Some((state, first, io, bound))
    } else {
        None
    };
    if app.cfg.server.private_network_id.is_none() {
        peers::keep_fresh(app.clone(), stopped.clone());
        tunnel::keep_up(app.clone(), stopped.clone());
    }
    backups::keep_backing_up(app.clone(), stopped.clone());
    // HTTPS: the same web side, over TLS, on its own port.
    let (tls_addr, tls_server) = match tls_ready {
        Some((listener, addr)) => {
            let routes = net::router(app.clone());
            let mut stop_tls = stopped.clone();
            let task = tokio::spawn(async move {
                serve::run(listener, routes, http_limits, async move {
                    let _ = stop_tls.wait_for(|s| *s).await;
                })
                .await;
            });
            (Some(addr), Some(task))
        }
        None => (None, None),
    };
    // The admin panel, on its own listener.
    let (admin_addr, admin_server, admin_token) = match admin_ready {
        Some((state, first, io, bound)) => {
            let _ = app.admin.set(Arc::downgrade(&state));
            let routes = admin::router(state);
            let mut stop_admin = stopped.clone();
            let shutdown = async move {
                let _ = stop_admin.wait_for(|s| *s).await;
            };
            let task = match io {
                AdminIo::Tls(listener) => tokio::spawn(async move {
                    serve::run(listener, routes, http_limits, shutdown).await;
                }),
                AdminIo::Plain(tcp) => {
                    let listener = tcp.tap_io(|c| {
                        let _ = c.set_nodelay(true);
                    });
                    tokio::spawn(async move {
                        serve::run(listener, routes, http_limits, shutdown).await;
                    })
                }
            };
            (Some(bound), Some(task), first)
        }
        None => (None, None, None),
    };
    // A renewed certificate file is picked up without a restart.
    let cert_watch = tls.clone().map(|t| {
        let mut stop_watch = stopped.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            tick.tick().await;
            loop {
                tokio::select! {
                    _ = tick.tick() => {
                        match t.reload_if_changed() {
                            Ok(true) => eprintln!("TLS certificate reloaded"),
                            Ok(false) => {}
                            Err(e) => eprintln!("TLS certificate not reloaded (the old one stays): {e}"),
                        }
                    }
                    _ = stop_watch.wait_for(|s| *s) => break,
                }
            }
        })
    });
    let server = tokio::spawn(async move {
        // No Nagle: small replies must not wait for the other side's delayed ACK.
        let listener = listener.tap_io(|tcp| {
            let _ = tcp.set_nodelay(true);
        });
        serve::run(listener, router, http_limits, async move {
            let _ = for_server.wait_for(|s| *s).await;
        })
        .await;
    });
    // With `durable`, events are confirmed after a batched disk sync; this task does the batching.
    let committer = relay
        .as_ref()
        .and_then(|r| r.nostr().cloned())
        .filter(|n| n.cfg.durable && n.cfg.persist)
        .map(|n| tokio::spawn(n.run_committer(stopped.clone())));
    let stopped_for_acme = stopped.clone();
    // Forwarding the server's ports on the router, when asked for; the mappings are removed at stop.
    let portmap_task = want_port_mapping.then(|| {
        tokio::spawn(portmap::run(
            mapped_ports,
            portmap_status.clone(),
            stopped.clone(),
        ))
    });
    // The traffic counters are saved about once a minute, and once more at stop.
    let usage_task = {
        let (u, mut st) = (usage.clone(), stopped.clone());
        tokio::spawn(async move {
            let mut every = tokio::time::interval(Duration::from_secs(60));
            every.tick().await;
            loop {
                tokio::select! {
                    _ = every.tick() => u.tick(),
                    _ = st.wait_for(|s| *s) => break,
                }
            }
            u.tick();
        })
    };
    let sweeper = relay.clone().map(|r| {
        tokio::spawn(async move {
            let mut sweep = tokio::time::interval(Duration::from_millis(500));
            let mut compact = tokio::time::interval(Duration::from_secs(600));
            compact.tick().await;
            #[derive(Clone, Copy)]
            enum Tick {
                Sweep,
                Compact,
                Stop,
            }
            loop {
                let tick = tokio::select! {
                    _ = sweep.tick() => Tick::Sweep,
                    _ = compact.tick() => Tick::Compact,
                    _ = stopped.wait_for(|s| *s) => Tick::Stop,
                };
                // Disk work (an fsync, a rewrite of the queue) runs on its own thread, never on a network worker.
                let r = r.clone();
                match tick {
                    Tick::Sweep => {
                        let _ = tokio::task::spawn_blocking(move || r.sweep(net::now_ms())).await;
                    }
                    Tick::Compact => {
                        let _ = tokio::task::spawn_blocking(move || {
                            r.compact(net::now_ms());
                        })
                        .await;
                    }
                    Tick::Stop => break,
                }
            }
        })
    });
    // Certificates that renew themselves.
    let acme_task = tls.clone().filter(|_| acme_cfg.acme).map(|t| {
        tokio::spawn(acme::run(
            t,
            acme_cfg.clone(),
            data_dir.clone(),
            codec.clone(),
            stopped_for_acme,
        ))
    });
    let done = tokio::spawn(async move {
        let _ = server.await;
        if let Some(a) = acme_task {
            let _ = a.await;
        }
        if let Some(t) = tls_server {
            let _ = t.await;
        }
        if let Some(t) = admin_server {
            let _ = t.await;
        }
        if let Some(w) = cert_watch {
            let _ = w.await;
        }
        #[cfg(feature = "turn")]
        if let Some(t) = turn_server {
            t.close().await;
            t.finish().await;
        }
        if let Some(s) = sweeper {
            let _ = s.await;
        }
        let _ = usage_task.await;
        if let Some(t) = portmap_task {
            let _ = t.await;
        }
        if let Some(c) = committer {
            // Confirms what was still waiting for the disk.
            let _ = c.await;
        }
    });
    Ok(Running {
        addr,
        stop,
        done,
        relay,
        turn_port,
        turn_ports,
        tls_addr,
        tls,
        admin_addr,
        admin_token,
        usage,
        app,
        _data_lock: data_lock,
    })
}

impl std::fmt::Debug for Running {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Running")
    }
}

/// Runs the server until `quit` finishes, and starts it again with the admin panel's choices whenever the panel asks for that.
/// If the new choices cannot start (a port is taken, a setting is refused), the last choices that worked are started again and
/// the reason is kept for the panel (`apply-error.txt`): a mistake in the panel must never leave the server down with the
/// panel gone. `started` is called after every successful start.
pub async fn supervise(
    base: Config,
    quit: impl std::future::Future<Output = ()>,
    mut started: impl FnMut(&Running),
) -> Result<(), String> {
    let dir = base.server.data_dir.clone();
    let with = |p: &protocols::Panel| {
        let mut c = base.clone();
        p.apply(&mut c);
        c
    };
    let mut good = protocols::Panel::load(&dir);
    let mut running = match start(with(&good)).await {
        Ok(r) => r,
        Err(e) if good != protocols::Panel::default() => {
            // The saved choices do not start (for example a port changed): start without them and say why.
            protocols::set_error(&dir, &format!("the saved panel choices did not start: {e}"));
            good = protocols::Panel::default();
            good.save(&dir)?;
            start(with(&good)).await?
        }
        Err(e) => return Err(e),
    };
    started(&running);
    tokio::pin!(quit);
    loop {
        let app = running.app.clone();
        tokio::select! {
            () = &mut quit => {
                running.stop().await;
                return Ok(());
            }
            () = app.restart.notified() => {}
        }
        running.stop().await;
        let wanted = protocols::Panel::load(&dir);
        running = match start(with(&wanted)).await {
            Ok(r) => {
                good = wanted;
                protocols::clear_error(&dir);
                r
            }
            Err(e) => {
                protocols::set_error(&dir, &format!("the new choices did not start, so the server went back to the last ones that worked: {e}"));
                good.save(&dir)?;
                start(with(&good)).await?
            }
        };
        started(&running);
    }
}
