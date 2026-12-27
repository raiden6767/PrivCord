#[cfg(desktop)]
mod autobackup;
#[cfg(desktop)]
mod ble;
#[cfg(desktop)]
mod engine_host;
#[cfg(desktop)]
mod profile_keyring;
#[cfg(windows)]
mod mic_permission;
#[cfg(desktop)]
mod tray;
#[cfg(desktop)]
mod updater;

const SERVICE: &str = "com.duochat.desktop";

/// The engine's own entries (its identity and database key) are kept by the shell; the page never reads or writes
/// them (it may only delete the identity, when the person erases it), so script in the page cannot take or replace
/// the database key.
fn page_entry(key: &str, deleting: bool) -> Result<keyring::Entry, String> {
    // Compared without case: Windows Credential Manager finds "ENGINE-DATABASE-KEY-V1" as the engine's own entry.
    let lower = key.to_ascii_lowercase();
    // The shell's own keys (settings file key, automatic-backup passphrase) are as closed to the page as the engine's.
    let shell_key = lower == "network-settings-file-key-v1" || lower == "auto-backup-passphrase-v1";
    if shell_key || (lower.starts_with("engine-") && !(deleting && key == "engine-identity-v1")) {
        return Err("not available to the page".into());
    }
    keyring::Entry::new(SERVICE, key).map_err(|error| error.to_string())
}

#[tauri::command]
fn secret_get(key: String) -> Result<Option<String>, String> {
    let entry = page_entry(&key, false)?;
    match entry.get_password() {
        Ok(value) => Ok(Some(value)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
fn secret_set(key: String, value: String) -> Result<(), String> {
    let entry = page_entry(&key, false)?;
    entry
        .set_password(&value)
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn secret_delete(key: String) -> Result<(), String> {
    let entry = page_entry(&key, true)?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

/// Bluetooth LE bridge (central role only). UNTESTED on hardware; see docs/BLE_TRANSPORT.md.
#[cfg(desktop)]
mod ble_commands {
    use crate::ble::{scan_and_connect, BleEvent, BleLink, Sink};
    use std::sync::Arc;
    use std::time::Duration;
    use tauri::{AppHandle, Emitter, State};
    use tokio::sync::Mutex;

    #[derive(Default)]
    pub struct BleState(Mutex<Option<(String, BleLink)>>);

    fn unhex(s: &str) -> Result<Vec<u8>, String> {
        if s.len() % 2 != 0 || !s.is_ascii() {
            return Err("not hex".into());
        }
        (0..s.len())
            .step_by(2)
            .map(|i| {
                s.get(i..i + 2)
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                    .ok_or_else(|| "not hex".to_string())
            })
            .collect()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[tauri::command]
    pub fn ble_capabilities() -> serde_json::Value {
        serde_json::json!({
            "central": true,
            // btleplug has no GATT-server/advertising API: the desktop can only connect to a phone.
            "peripheral": false,
            "platform": std::env::consts::OS,
        })
    }

    /// Scan for any of `accept_tags_hex` (8-byte tags), connect, and stream events on `duochat://ble`.
    #[tauri::command]
    pub async fn ble_connect(
        app: AppHandle,
        state: State<'_, BleState>,
        session_id: String,
        accept_tags_hex: Vec<String>,
        timeout_secs: u64,
    ) -> Result<usize, String> {
        let tags = accept_tags_hex
            .iter()
            .map(|t| unhex(t))
            .collect::<Result<Vec<_>, _>>()?;
        let event_session = session_id.clone();
        let sink: Sink = Arc::new(move |event| {
            let mut payload = match event {
                BleEvent::Open { max_chunk } => {
                    serde_json::json!({ "kind": "open", "maxChunk": max_chunk })
                }
                BleEvent::Chunk(data) => serde_json::json!({ "kind": "chunk", "data": hex(&data) }),
                BleEvent::Close => serde_json::json!({ "kind": "close" }),
                BleEvent::Error(message) => {
                    serde_json::json!({ "kind": "error", "message": message })
                }
            };
            payload["sessionId"] = serde_json::Value::String(event_session.clone());
            let _ = app.emit("duochat://ble", payload);
        });
        {
            let mut slot = state.0.lock().await;
            if let Some((_, old)) = slot.take() {
                old.disconnect().await;
            }
        }
        // The lock is not held while scanning (up to two minutes), so Cancel (`ble_disconnect`) answers at once; a scan
        // cancelled meanwhile, or replaced by a newer one, drops the link it found instead of connecting anyway.
        *SCANNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session_id.clone());
        let found =
            scan_and_connect(tags, Duration::from_secs(timeout_secs.clamp(5, 120)), sink).await;
        let wanted = {
            let mut scanning = SCANNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let wanted = scanning.as_deref() == Some(session_id.as_str());
            if wanted {
                *scanning = None;
            }
            wanted
        };
        let link = found?;
        if !wanted {
            link.disconnect().await;
            return Err("Bluetooth connection was cancelled".to_owned());
        }
        let max_chunk = link.max_chunk();
        let mut slot = state.0.lock().await;
        if let Some((_, old)) = slot.replace((session_id, link)) {
            old.disconnect().await;
        }
        Ok(max_chunk)
    }

    /// The session whose scan is running, if any; cleared when it is cancelled or a newer scan starts.
    static SCANNING: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    #[tauri::command]
    pub async fn ble_write(
        state: State<'_, BleState>,
        session_id: String,
        chunk_hex: String,
    ) -> Result<(), String> {
        let slot = state.0.lock().await;
        let (_, link) = slot
            .as_ref()
            .filter(|(id, _)| id == &session_id)
            .ok_or("Bluetooth link is not open")?;
        link.write(&unhex(&chunk_hex)?).await
    }

    #[tauri::command]
    pub async fn ble_disconnect(state: State<'_, BleState>, session_id: String) -> Result<(), String> {
        {
            let mut scanning = SCANNING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if scanning.as_deref() == Some(session_id.as_str()) {
                *scanning = None;
            }
        }
        let mut slot = state.0.lock().await;
        if slot.as_ref().is_some_and(|(id, _)| id == &session_id) {
            if let Some((_, link)) = slot.take() {
                link.disconnect().await;
            }
        }
        Ok(())
    }
}

/// Private mode: the window was opened through Tor's SOCKS proxy (127.0.0.1:9050), so every relay connection goes
/// through Tor and the page makes no direct (WebRTC) connections. Read once at start; changing it restarts the app.
static TOR_MODE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub(crate) const TOR_PROXY: &str = "socks5://127.0.0.1:9050";

fn tor_flag(app: &tauri::AppHandle) -> Option<std::path::PathBuf> {
    use tauri::Manager;
    app.path().app_data_dir().ok().map(|d| d.join("tor-mode"))
}

/// Private mode is on for this run (the window and the relay sockets go through Tor).
pub(crate) fn tor_active() -> bool {
    TOR_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

#[tauri::command]
fn tor_mode() -> bool {
    TOR_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Saves private mode and restarts so the window is opened with (or without) the proxy.
#[tauri::command]
fn set_tor_mode(app: tauri::AppHandle, on: bool) -> Result<(), String> {
    let flag = tor_flag(&app).ok_or("no app data folder")?;
    if on {
        if let Some(dir) = flag.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&flag, b"1").map_err(|e| e.to_string())?;
    } else if flag.exists() {
        std::fs::remove_file(&flag).map_err(|e| e.to_string())?;
    }
    app.restart()
}

fn open_main_window(app: &tauri::App) -> tauri::Result<()> {
    // Started at login: stay in the tray until the person opens the window.
    let hidden = std::env::args().any(|a| a == HIDDEN_ARG);
    if tor_flag(app.handle()).is_some_and(|f| f.exists()) {
        TOR_MODE.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    open_window(app.handle(), hidden)?;
    #[cfg(desktop)]
    tray::install(app.handle())?;
    Ok(())
}

/// Passed by the login item, so the app starts in the tray instead of opening a window.
pub(crate) const HIDDEN_ARG: &str = "--hidden";

/// Builds the main window (at start, and again from the tray after it was closed).
pub(crate) fn open_window(handle: &tauri::AppHandle, hidden: bool) -> tauri::Result<()> {
    let config = handle
        .config()
        .app
        .windows
        .first()
        .cloned()
        .ok_or_else(|| tauri::Error::WindowNotFound)?;
    #[allow(unused_mut)]
    let mut builder = tauri::WebviewWindowBuilder::from_config(handle, &config)?.visible(!hidden);
    #[cfg(desktop)]
    if TOR_MODE.load(std::sync::atomic::Ordering::Relaxed) {
        builder = builder.proxy_url(tauri::Url::parse(TOR_PROXY).expect("valid proxy url"));
    }
    let window = builder.build()?;
    #[cfg(windows)]
    mic_permission::install(&window);
    #[cfg(desktop)]
    {
        let app = handle.clone();
        window.on_window_event(move |event| {
            if let tauri::WindowEvent::Destroyed = event {
                engine_host::page_closed(&app);
            }
        });
    }
    #[cfg(not(desktop))]
    let _ = window;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default();
    // One copy at a time: a second launch brings the first window forward (it must be the first plugin).
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app)
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![tray::HIDDEN_ARG]),
        ));
    // Ctrl+Alt+D opens the quick-send popup from anywhere (the shortcut may be taken by another program: then it is skipped).
    #[cfg(desktop)]
    let builder = builder.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(|app, _shortcut, event| {
                if event.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                    tray::toggle_quick(app);
                }
            })
            .build(),
    );
    // In-app updates: the settings (public key, where to look) are in tauri.conf.json under plugins.updater.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    let builder = builder.plugin(tauri_plugin_dialog::init());
    let builder = builder.plugin(tauri_plugin_notification::init()).setup(|app| {
        #[cfg(desktop)]
        {
            use tauri_plugin_global_shortcut::GlobalShortcutExt;
            let _ = app.global_shortcut().register("ctrl+alt+d");
        }
        Ok(open_main_window(app)?)
    });
    #[cfg(desktop)]
    let builder = builder
        .manage(ble_commands::BleState::default())
        .manage(engine_host::EngineState::default());
    #[cfg(desktop)]
    let builder = builder.invoke_handler(tauri::generate_handler![
        secret_get,
        secret_set,
        secret_delete,
        tor_mode,
        set_tor_mode,
        tray::background_settings,
        tray::set_close_to_tray,
        tray::set_start_at_login,
        tray::open_main,
        updater::update_check,
        updater::update_install,
        ble_commands::ble_capabilities,
        ble_commands::ble_connect,
        ble_commands::ble_write,
        ble_commands::ble_disconnect,
        engine_host::engine_start,
        engine_host::engine_invoke,
        engine_host::engine_send_file,
        engine_host::engine_load_file,
        engine_host::engine_upload_write,
        engine_host::engine_save_file,
        engine_host::engine_stop,
        engine_host::engine_seed_identity,
        engine_host::engine_erase,
        engine_host::engine_signal_status,
        engine_host::engine_signal_online,
        engine_host::engine_network,
        engine_host::settings_get,
        engine_host::settings_set,
        autobackup::auto_backup_status,
        autobackup::auto_backup_enable,
        autobackup::auto_backup_disable,
        autobackup::auto_backup_now
    ]);
    #[cfg(not(desktop))]
    let builder = builder.invoke_handler(tauri::generate_handler![
        secret_get,
        secret_set,
        secret_delete,
        tor_mode,
        set_tor_mode
    ]);
    builder
        .build(tauri::generate_context!())
        .expect("error while running PrivCord")
        .run(|app, event| {
            // Closing the window keeps PrivCord running in the tray (the engine and its relay sockets are Rust), unless
            // the person turned that off. Quit from the tray exits with a code and is let through.
            #[cfg(desktop)]
            if let tauri::RunEvent::ExitRequested {
                api, code: None, ..
            } = event
            {
                if tray::close_to_tray(app) {
                    api.prevent_exit();
                }
            }
            #[cfg(not(desktop))]
            let _ = (app, event);
        });
}
