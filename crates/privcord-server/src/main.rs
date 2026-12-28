//! `privcord-server`: run your own relay and/or TURN server for PrivCord.

use clap::{Parser, Subcommand};
use privcord_server::{config::Config, nat};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "privcord-server",
    version,
    about = "A relay and an optional TURN server for PrivCord. You run it, you are responsible for it."
)]
struct Cli {
    /// The settings file.
    #[arg(
        short,
        long,
        env = "PRIVCORD_CONFIG",
        default_value = "privcord-server.toml",
        global = true
    )]
    config: PathBuf,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the server (the default).
    Serve,
    /// Write a starting settings file.
    Init {
        /// Also run the TURN role.
        #[arg(long)]
        turn: bool,
        /// Let anyone use the server. Without this the file is private: a random access token is made and only people who
        /// have it can connect (the safe choice for a home machine, a Raspberry Pi or a spare laptop).
        #[arg(long)]
        open: bool,
    },
    /// Check this machine and network for what would stop the server working.
    Doctor,
    /// Verify the roles advertised by a server with a previously pinned key.
    InspectNode {
        /// HTTP or HTTPS base URL of the server.
        base: String,
        /// The pinned server identity key as 64 hexadecimal characters.
        #[arg(long)]
        key: String,
        /// Require the signed proof to match this separately provisioned private network ID.
        #[arg(long, conflicts_with = "bootstrap_link")]
        private_network: Option<String>,
        /// Print a pinned HTTPS bootstrap link after a successful capability check.
        #[arg(long)]
        bootstrap_link: bool,
    },
    /// Make a storage key (32 random bytes as 64 hex characters) in a new file, for `storage.encrypt = true`. The key is not
    /// printed. Keep the file away from the data folder and back it up: without it, encrypted data cannot be read.
    StoreKey {
        /// The file to create (it must not exist).
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Make a one-time setup code for another admin (works while the server runs). They enter it on the panel's login page
    /// and get their own token there; nothing long-lived is printed.
    /// Save everything in the data folder (messages waiting, Nostr events, admins, TURN secret) to one file. Stop the server
    /// first if it uses the disk store. To move to another server: back up, copy the file there, `restore`.
    Backup {
        /// The file to create (it must not exist).
        #[arg(long)]
        out: PathBuf,
        /// Also keep the settings file in the backup.
        #[arg(long)]
        with_config: bool,
        /// Encrypt the backup with the passphrase held in this environment variable.
        #[arg(long, value_name = "NAME")]
        passphrase_env: Option<String>,
    },
    /// Put a backup back into the data folder, after checking all of it. Run it before the server's first start there.
    Restore {
        /// The backup file.
        #[arg(long = "in")]
        input: PathBuf,
        /// The passphrase's environment variable, if the backup is encrypted.
        #[arg(long, value_name = "NAME")]
        passphrase_env: Option<String>,
        /// The data folder already holds data: move it aside (to `<folder>.before-restore`) and restore.
        #[arg(long)]
        replace: bool,
    },
    /// Look for a newer program, check its signature, keep the one running now beside it and put the new one in its place.
    /// Nothing updates by itself. Restart the server afterwards.
    Update {
        /// Where releases are published (a folder URL holding server-manifest.json).
        #[arg(long, env = "PRIVCORD_UPDATE_BASE")]
        base: Option<String>,
        /// Only say whether a newer program exists.
        #[arg(long)]
        check: bool,
        /// Install even if it is not newer.
        #[arg(long)]
        force: bool,
    },
    /// Go back to the program that was running before the last `update` (run it again to go forward). Restart afterwards.
    Rollback,
    /// Make a release signing key pair. The secret is written to a new private file (it is never printed) for you to put in the
    /// release workflow's secrets and then delete; the public key is printed for update_keys.txt.
    ReleaseKey {
        /// The file for the secret key (it must not exist).
        #[arg(long)]
        out: PathBuf,
    },
    /// For the release workflow: write a signed manifest for the privcord-server-* files in a folder.
    ReleaseSign {
        #[arg(long)]
        dir: PathBuf,
        /// The build number of this release.
        #[arg(long)]
        build: u64,
        /// The environment variable holding the release secret key.
        #[arg(long, default_value = "RELEASE_SIGNING_KEY")]
        key_env: String,
    },
    AdminInvite {
        /// A name for this admin.
        #[arg(long, default_value = "admin")]
        name: String,
        /// owner (everything), moderator (rules, tokens, remove events) or viewer (look only).
        #[arg(long, default_value = "owner")]
        role: String,
    },
}

const TEMPLATE: &str = r#"# PrivCord server settings. Whoever runs this server is responsible for it and for what it is used for.
[server]
listen = "0.0.0.0:8787"        # the relay's web address (put a TLS proxy such as Caddy in front for wss://)
data_dir = "./data"
# port_mapping = true           # ask the home router (UPnP) to forward this server's ports, and remove them at stop
trust_proxy = false             # true only behind a proxy you control that sets the header below
# real_ip_header = "x-forwarded-for"   # e.g. "cf-connecting-ip" behind Cloudflare
# metrics = false               # Prometheus counters at /metrics (needs a token if tokens are set)
access_tokens = [ACCESS_TOKENS]   # empty: anyone can use it; otherwise clients must send one of these (add it to the address as ?token=...)
admin_contact = ""              # shown on the discovery page

[relay]
enabled = true
store_and_forward = true        # keep sealed messages for people who are offline (7 days at most)

[nostr]
enabled = false                 # also speak the Nostr relay protocol on the same port (NIP-1, 9, 11, 13, 40, 42, 45)
store_events = true
name = "My PrivCord server"
description = "A relay run by its administrator."
retention_days = 30
max_events = 1000000
# durable = false               # confirm an event only after it is safely on disk (batched, so still fast)
# persist = true                # false: keep events in memory only
# auth_dms = false              # NIP-42: direct messages only to their sender and recipient
# events_per_second_global = 0  # cap on events per second for the whole relay (0: none)
# reqs_per_minute_per_conn = 0  # cap on subscriptions one connection may open per minute (0: none)
# admin_pubkey = ""             # your Nostr key (hex), shown in the information document
# allowed_pubkeys = []          # hex keys; if any are listed, only they may publish
# blocked_pubkeys = []
# allowed_kinds = []
# min_pow = 0                   # NIP-13 difficulty (bits) required to publish
# auth_required = false         # NIP-42: clients must prove who they are first

[admin]                         # a web page and API to manage the server
enabled = false
listen = "127.0.0.1:8788"       # keep this on localhost or a private network (a VPN such as Tailscale), not the open internet
# tls = false                   # serve it over TLS (needs [tls]); otherwise tokens travel unencrypted

[tls]                           # needed for wss://, the admin panel over https, and TURN over TLS
# cert_file = "/etc/letsencrypt/live/example.org/fullchain.pem"   # read again when it changes (renewals need no restart)
# key_file = "/etc/letsencrypt/live/example.org/privkey.pem"
# self_signed = false           # true: make a certificate for trying things out (apps will not trust it)
# domain = "turn.example.org"   # the name people use; shown in turns: addresses
# https_listen = "0.0.0.0:8443" # serve the relay (and admin) over TLS here, next to the plain listener

[turn]
enabled = TURN_ENABLED
listen = "0.0.0.0:3478"         # UDP
# tcp_listen = "0.0.0.0:3478"   # also over TCP, for networks that block UDP
# tls_listen = "0.0.0.0:443"    # also over TLS, for networks that only let TLS through (needs [tls])
public_ip = "auto"              # "auto" asks a public STUN server; or write the address
min_port = 49152                # open this UDP range in your firewall / forward it on your router
max_port = 49400
max_kbps = 0                    # per relayed connection, 0 = no limit
# stun_only = true              # only answer STUN: no relaying, no logins, no port range to open

[limits]                        # what this server may use; all 0 = no limit. These suit a Pi or an old laptop on a home line.
monthly_traffic_gb = 100        # relay, Nostr and TURN together; at the cap new connections wait for next month
connection_kbps = 2000          # per connection, both directions
disk_quota_mb = 2000            # shared out as the Nostr and waiting-message caps
"#;

/// A minimal logger to stderr. Quiet by default (warnings and errors only); `PRIVCORD_LOG=info|debug|trace` turns it up. At
/// debug level the TURN library logs client addresses, so leave it off in normal use.
struct StderrLog(log::LevelFilter);

impl log::Log for StderrLog {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= self.0
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!(
                "{} {:5} {}: {}",
                privcord_server::net::now_ms() / 1000,
                r.level(),
                r.target(),
                r.args()
            );
        }
    }
    fn flush(&self) {}
}

fn init_logging() {
    let level = std::env::var("PRIVCORD_LOG")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(log::LevelFilter::Warn);
    if log::set_logger(Box::leak(Box::new(StderrLog(level)))).is_ok() {
        log::set_max_level(level);
    }
}

fn main() -> std::process::ExitCode {
    init_logging();
    let cli = Cli::parse();
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => return fail(&e.to_string()),
    };
    let result = match cli.cmd.unwrap_or(Cmd::Serve) {
        Cmd::Init { turn, open } => init(&cli.config, turn, open),
        Cmd::Serve => rt.block_on(serve(&cli.config)),
        Cmd::Doctor => rt.block_on(doctor(&cli.config)),
        Cmd::InspectNode {
            base,
            key,
            private_network,
            bootstrap_link,
        } => rt.block_on(async {
            let link = if bootstrap_link {
                Some(privcord_server::node::bootstrap_link(&base, &key)?)
            } else {
                None
            };
            let reply =
                privcord_server::node::inspect_for_network(&base, &key, private_network.as_deref())
                    .await?;
            let output = match link {
                Some(link) => link,
                None => serde_json::to_string_pretty(&reply).map_err(|e| e.to_string())?,
            };
            println!("{output}");
            Ok(())
        }),
        Cmd::StoreKey { out } => store_key(&out),
        Cmd::Backup {
            out,
            with_config,
            passphrase_env,
        } => backup(&cli.config, &out, with_config, passphrase_env.as_deref()),
        Cmd::Restore {
            input,
            passphrase_env,
            replace,
        } => restore(&cli.config, &input, passphrase_env.as_deref(), replace),
        Cmd::Update { base, check, force } => rt.block_on(update_cmd(base, check, force)),
        Cmd::Rollback => rollback_cmd(),
        Cmd::ReleaseKey { out } => release_key(&out),
        Cmd::ReleaseSign {
            dir,
            build,
            key_env,
        } => release_sign(&dir, build, &key_env),
        Cmd::AdminInvite { name, role } => admin_invite(&cli.config, &name, &role),
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => fail(&e),
    }
}

fn passphrase(var: Option<&str>) -> Result<Option<String>, String> {
    var.map(|v| {
        std::env::var(v)
            .ok()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| format!("the environment variable {v} is empty or not set"))
    })
    .transpose()
}

fn backup(
    cfg: &std::path::Path,
    out: &std::path::Path,
    with_config: bool,
    pass: Option<&str>,
) -> Result<(), String> {
    let c = load(cfg)?;
    let pass = passphrase(pass)?;
    let s = privcord_server::backup::create(
        &c.server.data_dir,
        with_config.then_some(cfg),
        out,
        pass.as_deref(),
    )?;
    println!(
        "saved {} files ({} bytes) to {}{}",
        s.files,
        s.bytes,
        out.display(),
        if pass.is_some() { ", encrypted" } else { "" }
    );
    if pass.is_none() {
        println!("this file is not encrypted: it holds your admins' access and the TURN secret. Keep it private, or add --passphrase-env.");
    }
    if c.storage.encrypt {
        println!("storage.encrypt is on: the storage key is NOT in this file. Copy it separately, or the data cannot be read.");
    }
    Ok(())
}

fn restore(
    cfg: &std::path::Path,
    input: &std::path::Path,
    pass: Option<&str>,
    replace: bool,
) -> Result<(), String> {
    let c = load(cfg)?;
    let pass = passphrase(pass)?;
    let (s, conf) =
        privcord_server::backup::restore(input, &c.server.data_dir, pass.as_deref(), replace)?;
    println!(
        "restored {} files ({} bytes) into {}",
        s.files,
        s.bytes,
        c.server.data_dir.display()
    );
    if let Some(p) = conf {
        println!(
            "the old settings are in {} for you to look at; they were not applied.",
            p.display()
        );
    }
    println!("start the server as usual. If its address changed, tell your people the new one.");
    Ok(())
}

async fn update_cmd(base: Option<String>, check: bool, force: bool) -> Result<(), String> {
    use privcord_server::update as u;
    let base = base.unwrap_or_else(|| u::DEFAULT_BASE.to_owned());
    let keys = u::release_keys();
    let now = u::build_number();
    if check {
        let l = u::check(&base, &keys, now).await?;
        if l.newer {
            println!("a newer program is available: build {} (this is build {now}). Run `privcord-server update`.", l.manifest.build);
        } else {
            println!("this program (build {now}) is the newest.");
        }
        return Ok(());
    }
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot tell where this program is: {e}"))?;
    let m = u::apply(&exe, &base, &keys, now, u::platform(), force).await?;
    println!("updated to build {} (was {now}). The earlier program is kept as {}.prev; `privcord-server rollback` goes back.", m.build, exe.display());
    println!("restart the server to use it.");
    Ok(())
}

fn release_key(out: &std::path::Path) -> Result<(), String> {
    let (secret, public) = privcord_server::update::make_release_key();
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(out).map_err(|e| {
        format!(
            "cannot create {} (it must not exist yet): {e}",
            out.display()
        )
    })?;
    std::io::Write::write_all(&mut f, secret.as_bytes()).map_err(|e| e.to_string())?;
    println!("the secret key is in {} (private to you): put it in the release workflow's secrets as RELEASE_SIGNING_KEY, then delete the file", out.display());
    println!("public (add this line to crates/privcord-server/src/update_keys.txt): {public}");
    Ok(())
}

fn rollback_cmd() -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("cannot tell where this program is: {e}"))?;
    privcord_server::update::rollback(&exe)?;
    println!("went back to the earlier program. Restart the server to use it. Run `rollback` again to go forward.");
    Ok(())
}

fn release_sign(dir: &std::path::Path, build: u64, key_env: &str) -> Result<(), String> {
    use privcord_server::update as u;
    let secret = std::env::var(key_env).map_err(|_| format!("{key_env} is not set"))?;
    let m = u::make_manifest(dir, build)?;
    let bytes = serde_json::to_vec(&m).map_err(|e| e.to_string())?;
    let sig = u::sign(&secret, &bytes)?;
    // Refuse to publish something this program's own keys would not accept (a wrong secret, or a key not yet in update_keys.txt).
    if !u::verify(&u::release_keys(), &bytes, &sig) {
        return Err("the signature is not valid for any key in update_keys.txt: add the public key that goes with this secret first".into());
    }
    std::fs::write(dir.join("server-manifest.json"), &bytes).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("server-manifest.json.sig"), sig.as_bytes())
        .map_err(|e| e.to_string())?;
    println!("signed {} files for build {build}", m.files.len());
    Ok(())
}

fn fail(msg: &str) -> std::process::ExitCode {
    eprintln!("error: {msg}");
    std::process::ExitCode::FAILURE
}

fn init(path: &std::path::Path, turn: bool, open: bool) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "{} already exists; not overwriting it",
            path.display()
        ));
    }
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| format!("no randomness: {e}"))?;
    let token: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let tokens = if open {
        String::new()
    } else {
        format!("\"{token}\"")
    };
    // The file holds the access token: readable by the owner only, like every other secret the server writes.
    privcord_server::fsutil::write_private_atomic(
        path,
        TEMPLATE
            .replace("TURN_ENABLED", if turn { "true" } else { "false" })
            .replace("ACCESS_TOKENS", &tokens)
            .as_bytes(),
    )
    .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    println!("wrote {}.", path.display());
    if open {
        println!("this server is OPEN: anyone who finds its address can use it (within the limits in the file).");
    } else {
        println!("this server is PRIVATE: people need this access token (it is also in the file): {token}");
        println!(
            "give friends the address with it, for example ws://YOUR-ADDRESS:8787/?token={token}"
        );
    }
    println!("next: privcord-server doctor");
    Ok(())
}

fn load(path: &std::path::Path) -> Result<Config, String> {
    if path.exists() {
        Config::load(path)
    } else {
        Ok(Config::default())
    }
}

fn store_key(out: &std::path::Path) -> Result<(), String> {
    use std::io::Write;
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).map_err(|e| format!("no randomness: {e}"))?;
    let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o400);
    }
    let mut f = o.open(out).map_err(|e| {
        format!(
            "could not create {} (it must not exist yet): {e}",
            out.display()
        )
    })?;
    f.write_all(format!("{hex}\n").as_bytes())
        .and_then(|()| f.sync_all())
        .map_err(|e| format!("could not write {}: {e}", out.display()))?;
    println!(
        "storage key written to {} (read-only for this user). Set storage.encrypt = true and storage.key_file = \"{}\", \
         and keep a copy somewhere safe: without it, the encrypted data cannot be read.",
        out.display(),
        out.display()
    );
    Ok(())
}

fn admin_invite(path: &std::path::Path, name: &str, role: &str) -> Result<(), String> {
    let cfg = load(path)?;
    let role = match role {
        "owner" => privcord_server::admin::Role::Owner,
        "moderator" => privcord_server::admin::Role::Moderator,
        "viewer" => privcord_server::admin::Role::Viewer,
        other => {
            return Err(format!(
                "role must be owner, moderator or viewer, not \"{other}\""
            ))
        }
    };
    let code = privcord_server::admin::AdminState::add_admin_invite_offline(
        &cfg.server.data_dir,
        name,
        role,
    )?;
    println!(
        "setup code for {name} ({role:?}), works once, for 15 minutes: {code}\n\
         They open the admin panel, enter it under \"Have a setup code?\", and get their own token there."
    );
    Ok(())
}

async fn serve(path: &std::path::Path) -> Result<(), String> {
    let cfg = load(path)?;
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("could not listen for SIGTERM: {e}"))?;
    privcord_server::supervise(
        cfg,
        async {
            #[cfg(unix)]
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = terminate.recv() => {},
            }
            #[cfg(not(unix))]
            let _ = tokio::signal::ctrl_c().await;
        },
        |running| {
            // What is on may change while the server runs (the panel can restart it with other choices).
            let c = running.config();
            println!(
                "privcord-server {} listening on {} (relay: {}, nostr: {}, turn: {}). Ctrl-C to stop.",
                env!("CARGO_PKG_VERSION"),
                running.addr,
                c.relay.enabled,
                c.nostr.enabled,
                if !c.turn.enabled { "off" } else if c.turn.stun_only { "stun only" } else { "on" },
            );
            if let Some(a) = running.admin_addr() {
                println!(
                    "admin panel: {}://{a}/admin",
                    if c.admin.tls { "https" } else { "http" }
                );
                if let Some(code) = running.admin_setup_code() {
                    // Not a token: it works once and stops after 15 minutes, so a terminal log that keeps it is worth nothing later.
                    println!("first time here? open the page and enter this setup code (works once, for 15 minutes): {code}");
                }
            }
        },
    )
    .await
}

async fn doctor(path: &std::path::Path) -> Result<(), String> {
    let mut cfg = load(path)?;
    let mut bad = 0;
    let mut say = |ok: bool, text: String| {
        println!("{} {text}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            bad += 1;
        }
    };
    if matches!(cfg.turn.public_ip.trim(), "" | "auto") && cfg.turn.enabled && !cfg.turn.stun_only {
        match nat::public_ip().await {
            Ok(ip) => {
                say(true, format!("public address seen from the internet: {ip}"));
                if !nat::is_public(ip) {
                    say(false, format!("{ip} is not a public address: your provider shares one address between customers (carrier-grade NAT). Phones cannot reach this machine; use a VPS, or a tunnel to one."));
                }
                cfg.turn.public_ip = ip.to_string();
            }
            Err(e) => say(false, e),
        }
    }
    for p in cfg.problems() {
        say(false, p);
    }
    say(
        tokio::net::TcpListener::bind(&cfg.server.listen)
            .await
            .is_ok(),
        format!("relay can listen on {} (TCP)", cfg.server.listen),
    );
    if cfg.turn.enabled {
        say(
            tokio::net::UdpSocket::bind(&cfg.turn.listen).await.is_ok(),
            format!("TURN can listen on {} (UDP)", cfg.turn.listen),
        );
        if cfg.turn.stun_only {
            println!(
                "note: STUN only: forward just UDP {} to this machine (no relay ports are used).",
                cfg.turn.listen
            );
        } else {
            let n = u32::from(cfg.turn.max_port.saturating_sub(cfg.turn.min_port)) + 1;
            println!("note: forward UDP {} and UDP {}-{} to this machine ({n} simultaneous relayed connections).", cfg.turn.listen, cfg.turn.min_port, cfg.turn.max_port);
        }
        if !cfg.turn.tcp_listen.is_empty() || !cfg.turn.tls_listen.is_empty() {
            println!("note: also forward the TCP port(s) you set for TURN over TCP / TLS; relayed traffic still leaves over UDP.");
        }
        println!("note: from inside your own network, test with a phone on mobile data, not Wi-Fi (many routers cannot loop back to their own public address).");
    }
    if !cfg.tunnel.edge.is_empty() {
        println!("note: a tunnel to {} is set: no router change is needed, friends use the edge's address (the panel shows it once connected).", cfg.tunnel.edge);
    }
    if cfg.edge.enabled {
        println!("note: this server is an edge: open the web port ({}) and TCP {}-{} (one public port per home server) in the firewall.", cfg.server.listen, cfg.edge.port_min, cfg.edge.port_max);
    }
    let open_to_world = cfg.server.access_tokens.is_empty()
        && !cfg.server.listen.starts_with("127.")
        && !cfg.server.listen.starts_with("[::1]");
    if open_to_world && !cfg.server.trust_proxy {
        println!("note: no access token is set and the server listens on {}: anyone who finds the address can use it (and your bandwidth). `init` makes a private file by default; add access_tokens, or keep this only for a server you mean to run publicly.", cfg.server.listen);
    }
    if cfg.limits.disk_quota_mb == 0 && cfg.limits.monthly_traffic_gb == 0 {
        println!("note: [limits] sets no disk or traffic cap. On a small machine or a metered line set disk_quota_mb and monthly_traffic_gb.");
    }
    if std::fs::read_to_string("/proc/self/status").is_ok_and(|s| {
        s.lines()
            .any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(1) == Some("0"))
    }) {
        println!("note: running as root. Run it as its own user (contrib/privcord-server.service does this), so a flaw in the server cannot touch the rest of the machine.");
    }
    if bad == 0 {
        println!("all checks passed.");
        Ok(())
    } else {
        Err(format!("{bad} problem(s) found"))
    }
}
