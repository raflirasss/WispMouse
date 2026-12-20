//! Auto update, like Discord: shortly after start and then every 6 hours the app asks GitHub Releases for
//! `latest.json`. A newer version is downloaded in the background, its signature checked by tauri-plugin-updater
//! against the `pubkey` in tauri.conf.json, and kept until the user picks "Restart & update" (tray or window).
//! Nothing is installed without that click. Offline or a failed check is silent; the next round tries again.
//! Debug builds (dev server) never check.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The downloaded, signature-checked update waiting for the user's click.
static READY: Mutex<Option<(Update, Vec<u8>)>> = Mutex::new(None);
const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(6 * 3600);

/// Version of the update that is ready to install, if any.
pub fn ready_version() -> Option<String> {
    READY.lock().unwrap().as_ref().map(|(u, _)| u.version.clone())
}

pub fn start(app: AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK);
        loop {
            let _ = tauri::async_runtime::block_on(check_once(&app));
            std::thread::sleep(EVERY);
        }
    });
}

async fn check_once(app: &AppHandle) -> Result<(), String> {
    let e = |e: tauri_plugin_updater::Error| e.to_string();
    let Some(update) = app.updater().map_err(e)?.check().await.map_err(e)? else { return Ok(()) };
    if ready_version().as_deref() == Some(update.version.as_str()) {
        return Ok(());
    }
    let bytes = update.download(|_, _| {}, || {}).await.map_err(e)?;
    let version = update.version.clone();
    *READY.lock().unwrap() = Some((update, bytes));
    let _ = app.emit("update-ready", &version);
    crate::tray::refresh(app, &app.state::<crate::device::Handle>().snapshot());
    Ok(())
}

/// Runs the downloaded installer (passive: a small progress window, no questions) and restarts into the new version.
pub fn install(app: &AppHandle) -> Result<(), String> {
    let Some((update, bytes)) = READY.lock().unwrap().take() else { return Err("no update ready".into()) };
    app.state::<Arc<crate::stats::Stats>>().save(); // the installer ends this process before RunEvent::Exit
    update.install(bytes).map_err(|e| e.to_string())?;
    app.restart()
}

#[tauri::command]
pub fn update_ready() -> Option<String> {
    ready_version()
}

#[tauri::command]
pub fn update_install(app: AppHandle) -> Result<(), String> {
    install(&app)
}
