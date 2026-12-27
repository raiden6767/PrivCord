//! The Rust engine, hosted in the shell (milestone M7). Nothing in the app calls this yet: it is the seam the page will use
//! when `engine.ts` is rewired onto the engine (docs/rust/M7_DESKTOP_PLAN.md).
//!
//! The page owns WebRTC. The relay sockets are the shell's own (`privcord_desktop_host::native_signaling`), so messages,
//! sync and notifications go on with the window closed and PrivCord in the tray.
//!
//! (Earlier the page owned the relay sockets too.) It tells the engine what happened (`engine_invoke("link_up", ..)`,
//! `"frame_received"`, `"signal_blob"`) and listens for what the engine wants done, as Tauri events:
//!
//! | event                          | payload                                   | page should                                   |
//! |--------------------------------|-------------------------------------------|-----------------------------------------------|
//! | `privcord://event`             | an engine event (see `privcord-ffi`)      | refresh the snapshot, dial, show a toast, ... |
//! | `privcord://frame`             | `{ peer, frame }`                         | write the frame to that peer's data channel   |
//! | `privcord://game-frame`        | `{ peer, reliable, data }` (bytes as base64) | write to that peer's game channel  |
//! | `privcord://close`             | `{ peer }`                                | close that peer's link                        |
//! | `privcord://signal-subscribe`  | `{ mailbox }`                             | listen on that mailbox                        |
//! | `privcord://signal-unsubscribe`| `{ mailbox }`                             | stop listening                                |
//! | `privcord://signal-put`        | `{ mailbox, blob, kind, ttlSec }`         | publish the blob to the relays                |
//! | `privcord://notify`            | `{ conversation, sender, preview, silent }` | show a notification                           |

use privcord_desktop_host::{native_signaling::NativeSignaling, sealed_file, DesktopHost};
use privcord_domain::network::{NetworkConfig, TransportMode};
use privcord_domain::signaling::PutKind;
use privcord_ffi::{
    DatabaseKeyRead, GameTransportCallbacks, NotifierCallbacks, SecureStoreCallbacks, SignalKind,
    TransportCallbacks,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

const SERVICE: &str = "com.duochat.desktop";
const IDENTITY_KEY: &str = "engine-identity-v1";
/// The database encryption key (SQLCipher), separate from the identity.
const DATABASE_KEY: &str = "engine-database-key-v1";
/// The key the saved network settings file is encrypted under.
const NETWORK_FILE_KEY: &str = "network-settings-file-key-v1";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// The identity's private scalars live in the OS credential store (Windows Credential Manager), never in the database.
struct KeyringSecure;

impl SecureStoreCallbacks for KeyringSecure {
    fn load_identity(&self) -> Option<Vec<u8>> {
        let entry = keyring::Entry::new(SERVICE, IDENTITY_KEY).ok()?;
        unhex(&entry.get_password().ok()?)
    }

    fn save_identity(&self, secrets: Vec<u8>) -> bool {
        keyring::Entry::new(SERVICE, IDENTITY_KEY)
            .and_then(|entry| entry.set_password(&hex(&secrets)))
            .is_ok()
    }

    fn delete_identity(&self) {
        if let Ok(entry) = keyring::Entry::new(SERVICE, IDENTITY_KEY) {
            let _ = entry.delete_credential();
        }
    }

    /// The database key, in its own Credential Manager entry (deleting the identity does not touch it).
    /// Only "no entry" (or an entry that can never decode) is Missing; any other keyring error (locked, no access,
    /// platform failure) is Unavailable, so a locked store never leads to a new key.
    fn load_database_key(&self) -> DatabaseKeyRead {
        let Ok(entry) = keyring::Entry::new(SERVICE, DATABASE_KEY) else {
            return DatabaseKeyRead::Unavailable;
        };
        match entry.get_password() {
            Ok(text) => unhex(&text).map_or(DatabaseKeyRead::Missing, |key| {
                DatabaseKeyRead::Found { key }
            }),
            Err(keyring::Error::NoEntry | keyring::Error::BadEncoding(_)) => {
                DatabaseKeyRead::Missing
            }
            Err(_) => DatabaseKeyRead::Unavailable,
        }
    }

    fn save_database_key(&self, key: Vec<u8>) -> bool {
        keyring::Entry::new(SERVICE, DATABASE_KEY)
            .and_then(|entry| entry.set_password(&hex(&key)))
            .is_ok()
    }
}

/// The relay sockets, started with the engine.
static NATIVE: std::sync::OnceLock<NativeSignaling> = std::sync::OnceLock::new();
/// Peers the page has an open link with (it reports `link_up` / `link_down`): when the window goes, they are all down.
static LINKED: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

fn host_of(app: &AppHandle) -> Option<Arc<DesktopHost>> {
    let state = app.state::<EngineState>();
    let guard = state.0.lock().ok()?;
    guard.as_ref().map(|r| r.host.clone())
}

fn native(app: &AppHandle) -> &'static NativeSignaling {
    NATIVE.get_or_init(|| {
        let (blobs, status, diagnostics) = (app.clone(), app.clone(), app.clone());
        NativeSignaling::start_with_diagnostics(
            Arc::new(move |mailbox, blob| {
                if let Some(host) = host_of(&blobs) {
                    let _ =
                        host.invoke("signal_blob", &json!({ "mailbox": mailbox, "blob": blob }));
                }
            }),
            Arc::new(move |online| {
                SIGNAL_ONLINE.store(online, Ordering::Relaxed);
                let _ = status.emit("privcord://signal-status", json!({ "online": online }));
            }),
            Arc::new(move |event, detail| {
                if let Some(host) = host_of(&diagnostics) {
                    let _ = host.invoke(
                        "diag_log",
                        &json!({ "category": "relay", "event": event, "detail": detail }),
                    );
                }
            }),
            privcord_desktop_host::native_signaling::Timing::default(),
        )
    })
}

/// Network settings and notification choices, saved so a start in the tray (no page yet) has them.
fn saved_network_path(app: &AppHandle) -> Option<std::path::PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|d| d.join("network.json"))
}

fn apply_network(app: &AppHandle, saved: &Value) {
    let network = saved.get("network").and_then(Value::as_str).unwrap_or("");
    let config = NetworkConfig::parse(Some(network));
    crate::updater::apply_network_policy(&config);
    let tor = crate::tor_active();
    native(app).configure(network, tor.then(|| crate::TOR_PROXY.to_owned()));
    if let Some(host) = host_of(app) {
        let _ = host.set_lan_enabled(!tor && config.transport_mode.allows_lan());
        let _ = host.invoke(
            "chat_tool",
            &json!({
                "action": "battery_idle",
                "id": "",
                "value": (config.transport_mode == TransportMode::BatterySaver).to_string(),
            }),
        );
    }
}

/// The page hands over its network settings (the same JSON it keeps) and notification choices.
#[tauri::command]
pub fn engine_network(
    app: AppHandle,
    network: String,
    startup_network: Option<String>,
    server_checks_pending: Option<bool>,
    notify: bool,
    previews: bool,
) -> Result<(), String> {
    let saved = json!({ "network": network, "notify": notify, "previews": previews });
    // Kept in memory too: with no credential store the file is not written, and the tray would not know the choices.
    *NOTIFY_PREFS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(json!({ "notify": notify, "previews": previews }));
    // A cold start must not connect with server credentials from a prior verification.
    let startup = json!({ "network": startup_network.unwrap_or_else(|| "{}".into()),
        "notify": notify, "previews": previews, "base_only": true });
    // The live relays come first: a settings file that cannot be written must not keep them on the old settings.
    apply_network(&app, &saved);
    let written = save_network(&app, &startup);
    // Started at sign-in: the page was only needed to start the engine. Now that the relays are set up, its window
    // goes, and PrivCord sits in the tray with only Rust running.
    if std::env::args().any(|a| a == crate::HIDDEN_ARG)
        && !server_checks_pending.unwrap_or(false)
        && !HIDDEN_START_DONE.swap(true, Ordering::Relaxed)
    {
        if let Some(w) = app
            .get_webview_window("main")
            .filter(|w| !w.is_visible().unwrap_or(true))
        {
            let _ = w.destroy();
        }
    }
    written
}

static HIDDEN_START_DONE: AtomicBool = AtomicBool::new(false);
/// The notification choices the page last handed over (see `engine_network`).
static NOTIFY_PREFS: Mutex<Option<Value>> = Mutex::new(None);

/// The key the saved network settings are encrypted under, in the credential store (made on first use if `create`).
fn network_file_key(create: bool) -> Option<[u8; 32]> {
    let entry = keyring::Entry::new(SERVICE, NETWORK_FILE_KEY).ok()?;
    match entry.get_password() {
        Ok(text) => unhex(&text)?.try_into().ok(),
        Err(keyring::Error::NoEntry) if create => {
            let key = sealed_file::new_key()?;
            entry.set_password(&hex(&key)).ok()?;
            Some(key)
        }
        Err(_) => None,
    }
}

/// What the page keeps as settings ("settings", "network"), saved encrypted so nothing of them sits on disk as plain text.
#[tauri::command]
pub fn settings_get(app: AppHandle, name: String) -> Result<Option<String>, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    sealed_file::read_blob(&dir, network_file_key(false).as_ref(), &name)
}

#[tauri::command]
pub fn settings_set(app: AppHandle, name: String, text: String) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    let key = network_file_key(true).ok_or("the credential store is not available")?;
    sealed_file::write_blob(&dir, &key, &name, &text)
}

/// Saves the settings encrypted. With no credential store to hold the key nothing is written (and any older plain-text
/// copy is removed): the page hands the settings over again at every start.
fn save_network(app: &AppHandle, saved: &Value) -> Result<(), String> {
    let Some(path) = saved_network_path(app) else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let sealed = network_file_key(true).and_then(|k| sealed_file::seal(&k, saved.to_string().as_bytes()));
    match sealed {
        Some(bytes) => sealed_file::write_atomic(&path, &bytes).map_err(|e| e.to_string()),
        None => {
            let _ = std::fs::remove_file(&path);
            Ok(())
        }
    }
}

fn saved_network(app: &AppHandle) -> Option<Value> {
    let path = saved_network_path(app)?;
    let bytes = std::fs::read(&path).ok()?;
    if sealed_file::is_sealed(&bytes) {
        let plain = sealed_file::open(&network_file_key(false)?, &bytes)?;
        return serde_json::from_slice(&plain).ok();
    }
    // A plain-text file from an older version: use it once, and put it back encrypted (or remove it).
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let _ = save_network(app, &value);
    Some(value)
}

/// Send a file whose bytes come as they are: the page hands the raw bytes over (no base64 text in a JSON command, which for
/// a 50 MB file would be a 67 MB string) and the details (who, name, type) ride in a header as hex-encoded JSON.
#[tauri::command]
pub async fn engine_send_file(
    request: tauri::ipc::Request<'_>,
    state: State<'_, EngineState>,
) -> Result<Value, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected the file's bytes".into());
    };
    let details: Value = request
        .headers()
        .get("x-privcord-file")
        .and_then(|v| v.to_str().ok())
        .and_then(unhex)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("missing file details")?;
    let data = bytes.clone();
    let host = running(&state)?;
    tauri::async_runtime::spawn_blocking(move || host.send_file_bytes(&details, data))
        .await
        .map_err(|e| e.to_string())?
}

/// One piece of a big file the page is handing over: the raw bytes, and in a header (hex-encoded JSON) which upload,
/// where it goes and how big the whole file is. The pieces are staged in the database; `finish_file_upload` sends them.
#[tauri::command]
pub async fn engine_upload_write(
    request: tauri::ipc::Request<'_>,
    state: State<'_, EngineState>,
) -> Result<Value, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected the file's bytes".into());
    };
    let details: Value = request
        .headers()
        .get("x-privcord-upload")
        .and_then(|v| v.to_str().ok())
        .and_then(unhex)
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or("missing upload details")?;
    let data = bytes.clone();
    let host = running(&state)?;
    tauri::async_runtime::spawn_blocking(move || host.upload_write_bytes(&details, data))
        .await
        .map_err(|e| e.to_string())?
}

/// Asks where to save a stored file (the system's "save as" window, with `name` filled in) and writes it there a piece at
/// a time, so a file of any size never passes through the page. `{saved: false}` when the person cancels.
#[tauri::command]
pub async fn engine_save_file(
    app: AppHandle,
    state: State<'_, EngineState>,
    message_id: String,
    name: String,
) -> Result<Value, String> {
    use tauri_plugin_dialog::DialogExt;
    let host = running(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let Some(chosen) = app.dialog().file().set_file_name(name).blocking_save_file() else {
            return Ok(json!({ "saved": false }));
        };
        let path = chosen.into_path().map_err(|e| e.to_string())?;
        let path = path.to_str().ok_or("that location has no usable name")?;
        match host.save_file_to(&message_id, path)? {
            Value::Null => Err("that file is no longer stored".to_owned()),
            _ => Ok(json!({ "saved": true })),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// A stored file's bytes, handed back as they are (an ArrayBuffer in the page).
#[tauri::command]
pub async fn engine_load_file(
    state: State<'_, EngineState>,
    message_id: String,
) -> Result<tauri::ipc::Response, String> {
    let host = running(&state)?;
    let bytes = tauri::async_runtime::spawn_blocking(move || host.load_file_bytes(&message_id))
        .await
        .map_err(|e| e.to_string())??;
    bytes
        .map(tauri::ipc::Response::new)
        .ok_or_else(|| "that file is no longer stored".to_owned())
}

/// The window is gone (PrivCord stays in the tray): its WebRTC links went with it.
pub fn page_closed(app: &AppHandle) {
    let peers: Vec<String> = LINKED
        .lock()
        .map(|mut l| std::mem::take(&mut *l).into_iter().collect())
        .unwrap_or_default();
    if let Some(host) = host_of(app) {
        for peer in peers {
            let _ = host.invoke("link_down", &json!({ "peer": peer }));
        }
    }
}

fn has_page(app: &AppHandle) -> bool {
    app.get_webview_window("main").is_some()
}

/// Everything the engine wants the outside world to do: links go to the page, relay traffic to the shell's sockets.
struct PageTransport(AppHandle);

impl TransportCallbacks for PageTransport {
    fn send(&self, peer: String, frame: String) -> bool {
        // No window, no links: say so, so nothing counts as sent over a link that is gone.
        has_page(&self.0)
            && self
                .0
                .emit("privcord://frame", json!({ "peer": peer, "frame": frame }))
                .is_ok()
    }

    // Bluetooth mesh neighbours are not hosted on the desktop (Windows can only scan).
    fn send_raw(&self, _link: String, _frame: String) -> bool {
        false
    }

    fn close(&self, peer: String) {
        let _ = self.0.emit("privcord://close", json!({ "peer": peer }));
    }

    /// Whether the relay sockets are online. When they are down the engine hands connection setup and receipts to
    /// mutual contacts instead of a relay put that can only wait and fail.
    fn signal_available(&self) -> bool {
        native(&self.0).online()
    }

    fn signal_subscribe(&self, mailbox: String) -> bool {
        native(&self.0).subscribe(&mailbox)
    }

    fn signal_unsubscribe(&self, mailbox: String) {
        native(&self.0).unsubscribe(&mailbox);
    }

    fn signal_put(&self, mailbox: String, blob: String, kind: SignalKind, ttl_sec: u32) -> bool {
        let kind = match kind {
            SignalKind::Live => PutKind::Sig,
            SignalKind::Stored => PutKind::Msg,
        };
        native(&self.0).put(&mailbox, &blob, kind, ttl_sec)
    }
}

impl GameTransportCallbacks for PageTransport {
    fn send_game_binary(&self, peer: String, reliable: bool, bytes: Vec<u8>) -> bool {
        // Bytes ride as base64 text; the page turns them back into a Uint8Array for the data channel.
        has_page(&self.0)
            && self
                .0
                .emit(
                    "privcord://game-frame",
                    json!({ "peer": peer, "reliable": reliable, "data": privcord_desktop_host::encode_game_frame(&bytes) }),
                )
                .is_ok()
    }
}

struct PageNotifier(AppHandle);

impl NotifierCallbacks for PageNotifier {
    fn message_received(&self, conversation: String, sender: String, preview: String, silent: bool) {
        if has_page(&self.0) {
            // The page knows names and whether that chat is on screen.
            let _ = self.0.emit(
                "privcord://notify",
                json!({ "conversation": conversation, "sender": sender, "preview": preview, "silent": silent }),
            );
            return;
        }
        // In the tray: a notification from the shell, with the person's choices.
        // Like the page: at most three in ten seconds, then one summary, so a backlog after waking is not a flood.
        static BURST: Mutex<(Option<std::time::Instant>, u32)> = Mutex::new((None, 0));
        let summary = {
            let mut b = BURST.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if b.0.map_or(true, |t| t.elapsed() > std::time::Duration::from_secs(10)) {
                *b = (Some(std::time::Instant::now()), 0);
            }
            b.1 += 1;
            if b.1 > 4 {
                return;
            }
            b.1 == 4
        };
        let remembered = NOTIFY_PREFS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let saved = remembered
            .or_else(|| saved_network(&self.0))
            .unwrap_or(Value::Null);
        let Some(body) = privcord_desktop_host::tray_notification_body(&saved, preview, summary)
        else {
            return;
        };
        use tauri_plugin_notification::NotificationExt;
        let builder = self
            .0
            .notification()
            .builder()
            .title("New message")
            .body(body);
        // Like the page: notify-rust plays no sound on Windows unless one is named, so a tray notification was always
        // mute there; a chat set to silent stays quiet.
        let builder = if cfg!(windows) && !silent {
            builder.sound("Default")
        } else {
            builder
        };
        let _ = builder.show();
    }
}

struct Running {
    host: Arc<DesktopHost>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct EngineState(Mutex<Option<Running>>);

pub(crate) fn running(state: &State<'_, EngineState>) -> Result<Arc<DesktopHost>, String> {
    state
        .0
        .lock()
        .map_err(|_| "engine state is poisoned".to_owned())?
        .as_ref()
        .map(|r| r.host.clone())
        .ok_or_else(|| "the engine is not started".to_owned())
}

/// Start the engine (once; calling it again is harmless). Its database is `engine.db` in the app's data folder.
/// Whether the page's relay sockets are online (`engine_signal_status`). False until the page says otherwise.
static SIGNAL_ONLINE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Kept for older pages: the relay sockets are the shell's now, and their status comes from them.
#[tauri::command]
pub fn engine_signal_status(online: bool) {
    let _ = online;
}

/// Whether the relay sockets are online now (a page that opens late asks instead of waiting for a change).
#[tauri::command]
pub fn engine_signal_online(app: AppHandle) -> bool {
    native(&app).online()
}

/// Serialize startup, shutdown and deletion so erasure waits for the database connection to close.
static ENGINE_LIFECYCLE: std::sync::LazyLock<tauri::async_runtime::Mutex<()>> =
    std::sync::LazyLock::new(|| tauri::async_runtime::Mutex::new(()));

#[tauri::command]
pub async fn engine_start(app: AppHandle, state: State<'_, EngineState>) -> Result<(), String> {
    let _lifecycle = ENGINE_LIFECYCLE.lock().await;
    if state
        .0
        .lock()
        .map_err(|_| "engine state is poisoned".to_owned())?
        .is_some()
    {
        return Ok(());
    }
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // The old TypeScript engine's database (removed with that engine): its chats are not carried over, so do not leave
    // them on disk.
    for old in ["duochat.db", "duochat.db-wal", "duochat.db-shm"] {
        let _ = std::fs::remove_file(dir.join(old));
    }
    let db = dir.join("engine.db");
    let (a, b, app_for_network) = (app.clone(), app.clone(), app.clone());
    let host = tauri::async_runtime::spawn_blocking(move || {
        DesktopHost::start(
            &db.to_string_lossy(),
            "duo",
            Arc::new(KeyringSecure),
            Arc::new(PageTransport(a)),
            Arc::new(PageNotifier(b)),
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    let host = Arc::new(host);
    // Binary game frames go to the page like chat frames do (see PageTransport).
    let _ = host.set_game_transport(Arc::new(PageTransport(app.clone())));
    let stop = Arc::new(AtomicBool::new(false));
    // Weekly backups into the folder the person chose, while the engine runs (window open or not).
    crate::autobackup::start(app.clone(), host.clone(), stop.clone());
    // Engine events are forwarded to the page until the engine is stopped.
    let (pump_host, pump_stop, pump_app) = (host.clone(), stop.clone(), app);
    std::thread::spawn(move || {
        while !pump_stop.load(Ordering::Relaxed) {
            if let Some(event) = pump_host.next_event(500) {
                let _ = pump_app.emit("privcord://event", event);
            }
        }
    });
    *state
        .0
        .lock()
        .map_err(|_| "engine state is poisoned".to_owned())? = Some(Running { host, stop });
    // Started in the tray with no page yet: the relays from last time.
    if let Some(saved) = saved_network(&app_for_network)
        .filter(|s| s.get("base_only").and_then(Value::as_bool) == Some(true))
    {
        let cached_mode =
            NetworkConfig::parse(saved.get("network").and_then(Value::as_str)).transport_mode;
        let settings = settings_get(app_for_network.clone(), "network".to_owned());
        let matches_settings = match settings {
            Ok(Some(raw)) => NetworkConfig::parse(Some(&raw)).transport_mode == cached_mode,
            Ok(None) => true,
            Err(_) => false,
        };
        if matches_settings {
            apply_network(&app_for_network, &saved);
        } else {
            apply_network(&app_for_network, &json!({ "network": "" }));
        }
    } else {
        apply_network(&app_for_network, &json!({ "network": "" }));
    }
    Ok(())
}

/// Run one engine command with JSON arguments (see `privcord-desktop-host`). The call can wait on the engine, so it runs
/// off the UI thread.
#[tauri::command]
pub async fn engine_invoke(
    app: AppHandle,
    state: State<'_, EngineState>,
    command: String,
    args: Value,
) -> Result<Value, String> {
    let host = running(&state)?;
    if let (Some(peer), Ok(mut linked)) = (args.get("peer").and_then(Value::as_str), LINKED.lock())
    {
        match command.as_str() {
            "link_up" => {
                linked.insert(peer.to_owned());
            }
            "link_down" => {
                linked.remove(peer);
            }
            _ => {}
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut response = host.invoke(&command, &args)?;
        if command == "self_test" {
            if let Some(tests) = response.as_array_mut() {
                let outcome = app.path().app_cache_dir()
                    .map_err(|_| "Could not locate the diagnostics cache.")
                    .and_then(|path| crate::profile_keyring::run_probe(&path));
                tests.push(json!({
                    "name": "Private profile storage",
                    "ok": outcome.is_ok(),
                    "detail": outcome.err().unwrap_or("Separate profile identities and queues reopened."),
                }));
            }
        }
        Ok(response)
    })
        .await
        .map_err(|e| e.to_string())?
}

/// Stop the engine. The page can start it again.
#[tauri::command]
pub async fn engine_stop(state: State<'_, EngineState>) -> Result<(), String> {
    let _lifecycle = ENGINE_LIFECYCLE.lock().await;
    stop_engine(&state).await
}

async fn stop_engine(state: &EngineState) -> Result<(), String> {
    let taken = state
        .0
        .lock()
        .map_err(|_| "engine state is poisoned".to_owned())?
        .take();
    if let Some(running) = taken {
        running.stop.store(true, Ordering::Relaxed);
        tauri::async_runtime::spawn_blocking(move || running.host.shutdown())
            .await
            .map_err(|e| e.to_string())?;
    }
    // The relay sockets outlive the engine: stop them listening for an account that may be gone (kill switch, another
    // identity). The next engine subscribes its own mailboxes again.
    if let Some(native) = NATIVE.get() {
        native.reset();
    }
    Ok(())
}

/// Delete the engine's database files. Missing files are fine; anything else is an error, so a wipe never claims success it
/// did not have.
/// Every `engine.db*` file goes: the database and its journals, but also the pre-migration copies (`engine.db.bak-v<n>`,
/// encrypted with the database key, which stays in the credential store), set-aside files and an interrupted encryption.
fn erase_engine_files(dir: &std::path::Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("could not list the data folder: {e}")),
    };
    for entry in entries {
        let name = entry.map_err(|e| e.to_string())?.file_name();
        let Some(name) = name.to_str().filter(|n| n.starts_with("engine.db")) else {
            continue;
        };
        match std::fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("could not delete {name}: {e}")),
        }
    }
    Ok(())
}

/// Emergency wipe of everything the engine keeps, whether or not it is running: stop it, delete its database and its
/// identity in the credential store. (The wipe stops networking, and so the engine, before it erases data.)
#[tauri::command]
pub async fn engine_erase(app: AppHandle, state: State<'_, EngineState>) -> Result<(), String> {
    let _lifecycle = ENGINE_LIFECYCLE.lock().await;
    stop_engine(&state).await?;
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    erase_engine_files(&dir)?;
    // The settings files (display name, relay password, flags) and the keys that open them go too. Deleting the database
    // key is what makes a file an undelete tool recovers unreadable.
    erase_account_settings(&app, &dir);
    // Only "deleted" or "was not there" will do: `load_identity` reads any keyring error as "no identity", so it cannot
    // tell a wipe that worked from a store that is locked.
    for key in [IDENTITY_KEY, DATABASE_KEY, NETWORK_FILE_KEY] {
        if let Ok(entry) = keyring::Entry::new(SERVICE, key) {
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => return Err(format!("a key is still in the system credential store: {e}")),
            }
        }
    }
    Ok(())
}

/// What belongs to the account beside its database: automatic backups (folder and passphrase) and the sealed settings
/// files (display name, relay password, flags). Erased with the account, so a different account restored here neither
/// keeps exporting to the previous person's backup folder with their passphrase nor takes their name and relay login.
fn erase_account_settings(app: &AppHandle, dir: &std::path::Path) {
    crate::autobackup::erase(app);
    *NOTIFY_PREFS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            // `.tmp` too: one left by a write that was cut off.
            if name.contains(".sealed") || name.starts_with("network.json") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Give the engine the identity the page holds. `secrets_hex` is the signing scalar then the agreement scalar (32 bytes
/// each), so nobody has to re-enter their recovery phrase. Says `false` when the engine already has exactly this identity.
/// A *different* identity (the person restored another phrase) replaces the old one, and the old identity's chats, friends
/// and groups are erased with it: they belong to someone else and must not mix with the new identity. `uid` is the id the
/// page derives from these keys: on a computer linked to an account on another device the credential store holds no
/// identity (the account's public keys are in the database), so the database's account is compared with it instead.
#[tauri::command]
pub async fn engine_seed_identity(
    app: AppHandle,
    state: State<'_, EngineState>,
    secrets_hex: String,
    uid: Option<String>,
) -> Result<bool, String> {
    let bytes = unhex(&secrets_hex).ok_or_else(|| "the identity is not valid hex".to_owned())?;
    if bytes.len() != 64 {
        return Err("the identity must be 64 bytes".to_owned());
    }
    let _lifecycle = ENGINE_LIFECYCLE.lock().await;
    let secure = KeyringSecure;
    match secure.load_identity() {
        Some(existing) if existing == bytes => return Ok(false),
        Some(_) => {
            stop_engine(&state).await?;
            let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
            erase_engine_files(&dir)?;
            erase_account_settings(&app, &dir);
            secure.delete_identity();
        }
        None => {
            let linked = match uid {
                Some(_) => database_uid(&app, &state).await,
                None => None,
            };
            if linked.is_some() && linked != uid {
                stop_engine(&state).await?;
                let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
                erase_engine_files(&dir)?;
                erase_account_settings(&app, &dir);
            }
        }
    }
    if secure.save_identity(bytes) {
        Ok(true)
    } else {
        Err("could not save the identity to the system credential store".to_owned())
    }
}

/// The account the engine's database holds (`own_uid`), asked of the running engine, or of one started just for this when
/// none runs and a database exists. `None` when there is none or it cannot be read (the seed then goes on as before).
async fn database_uid(app: &AppHandle, state: &State<'_, EngineState>) -> Option<String> {
    let running = state.0.lock().ok()?.as_ref().map(|r| r.host.clone());
    let snapshot = match running {
        Some(host) => {
            tauri::async_runtime::spawn_blocking(move || host.invoke("snapshot", &json!({})))
                .await
                .ok()?
                .ok()?
        }
        None => {
            let db = app.path().app_data_dir().ok()?.join("engine.db");
            if !db.exists() {
                return None;
            }
            let (a, b) = (app.clone(), app.clone());
            tauri::async_runtime::spawn_blocking(move || {
                let host = DesktopHost::start(
                    &db.to_string_lossy(),
                    "duo",
                    Arc::new(KeyringSecure),
                    Arc::new(PageTransport(a)),
                    Arc::new(PageNotifier(b)),
                )
                .ok()?;
                let snapshot = host.invoke("snapshot", &json!({})).ok();
                host.shutdown();
                snapshot
            })
            .await
            .ok()??
        }
    };
    snapshot
        .get("own_uid")
        .and_then(Value::as_str)
        .map(str::to_owned)
}
