//! In-app updates on Windows read `latest.json` from the PrivCord release and verify the installer
//! against the public key in `tauri.conf.json` before installation.
//! Both the shell and webview check the current network settings before contacting GitHub.

use privcord_domain::network::NetworkConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri_plugin_updater::UpdaterExt;

/// When this build was made (build.rs).
const BUILT_AT: &str = env!("PRIVCORD_BUILT_AT");

static ACTIVE_POLICY_BLOCKS_UPDATES: AtomicBool = AtomicBool::new(false);

fn permits_updates(network: &NetworkConfig) -> bool {
    network.transport_mode.allows_internet() && !network.force_relay
}

pub(crate) fn apply_network_policy(network: &NetworkConfig) {
    ACTIVE_POLICY_BLOCKS_UPDATES.store(!permits_updates(network), Ordering::Relaxed);
}

/// An update whose signature names another version than the manifest, or is older than this build, is a rollback.
fn is_rollback(u: &tauri_plugin_updater::Update) -> bool {
    privcord_desktop_host::update_guard::is_rollback(&u.signature, &u.version, BUILT_AT.parse().unwrap_or(0))
}

#[derive(serde::Serialize)]
pub struct UpdateFound {
    version: String,
    notes: Option<String>,
}

fn check_policy(app: &tauri::AppHandle) -> Result<(), String> {
    if !cfg!(windows) {
        return Err("Download Linux updates from the PrivCord GitHub releases page.".into());
    }
    let saved = crate::engine_host::settings_get(app.clone(), "network".into())?;
    let network = NetworkConfig::parse(saved.as_deref());
    if ACTIVE_POLICY_BLOCKS_UPDATES.load(Ordering::Relaxed)
        || !permits_updates(&network)
        || crate::tor_active()
    {
        return Err("Updates are unavailable with your current connection settings.".into());
    }
    Ok(())
}

/// `None` when this is already the newest build.
#[tauri::command]
pub async fn update_check(app: tauri::AppHandle) -> Result<Option<UpdateFound>, String> {
    check_policy(&app)?;
    let updater = app.updater().map_err(|e| e.to_string())?;
    let found = updater
        .check()
        .await
        .map_err(|e| e.to_string())?
        .filter(|u| !is_rollback(u));
    Ok(found.map(|u| UpdateFound {
        version: u.version,
        notes: u.body,
    }))
}

/// Downloads the newest build, checks its signature and starts the installer (the app closes and restarts).
#[tauri::command]
pub async fn update_install(app: tauri::AppHandle, expected_version: String) -> Result<(), String> {
    check_policy(&app)?;
    let updater = app.updater().map_err(|e| e.to_string())?;
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        return Err("PrivCord is already up to date.".into());
    };
    if update.version != expected_version {
        return Err("The available version changed. Check for updates again before installing.".into());
    }
    if is_rollback(&update) {
        return Err("That update is older than this version, so it was not installed.".into());
    }
    check_policy(&app)?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())
}
