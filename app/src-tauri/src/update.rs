//! Auto update, like Discord: the app asks GitHub Releases for `latest.json` shortly after start and then every
//! `update_every_h` hours (Settings > Update; 0 = only when the user clicks "Check now"). tauri-plugin-updater checks
//! the download's signature against the `pubkey` in tauri.conf.json, on download and again on install.
//!
//! - `auto_update` on: a newer version is downloaded in the background and kept on disk; it is installed by itself
//!   the next time Wispmouse starts (then the new version runs), or right away on "Restart & update" (tray or
//!   window). The installer shows a small progress window, except when Windows started Wispmouse: then nothing.
//! - `auto_update` off: the check only says a new version exists; nothing downloads until the user clicks.
//! - `update_popup`: one popup per version when it is ready (auto on) or found (auto off).
//!
//! Every change of the status goes to the window as `update-status` (the whole [`UpdateInfo`]); `update-ready` is
//! still sent once a download is ready. Debug builds (dev server) never check.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::prefs::Store;

/// What the window shows in Settings > Update.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct UpdateInfo {
    /// this app's version
    pub current: String,
    /// newest version found by the last successful check, when newer than `current`
    pub latest: Option<String>,
    /// `latest` is downloaded and signature-checked, ready to install
    pub ready: bool,
    /// 0..1 while `latest` downloads
    pub progress: Option<f32>,
    /// latest.json `notes` of `latest` (the release body: changelog JSON or plain text)
    pub notes: Option<String>,
    /// latest.json `pub_date` of `latest`
    pub date: Option<String>,
    /// end of the last check, unix ms
    pub last_check: Option<i64>,
    pub checking: bool,
    /// the last check or download failed: short text
    pub error: Option<String>,
}

#[derive(Default)]
struct Status {
    found: Option<Update>,
    progress: Option<f32>,
    last_check: Option<i64>,
    checking: bool,
    error: Option<String>,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);
/// The downloaded, signature-checked update waiting to be installed.
static READY: Mutex<Option<(Update, Vec<u8>)>> = Mutex::new(None);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
/// Wakes the check thread (interval changed, or "check now").
static WAKE: OnceLock<Mutex<Sender<()>>> = OnceLock::new();

const FIRST_CHECK: Duration = Duration::from_secs(20);
/// Before installing a download kept from the last run: let the tray come up first.
const PENDING_INSTALL_AFTER: Duration = Duration::from_secs(3);
pub const INTERVALS_H: [u8; 4] = [0, 1, 6, 24];

fn with_status<R>(f: impl FnOnce(&mut Status) -> R) -> R {
    let mut g = STATUS.lock().unwrap();
    f(g.get_or_insert_with(Status::default))
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Version of the update that is ready to install, if any.
pub fn ready_version() -> Option<String> {
    READY.lock().unwrap().as_ref().map(|(u, _)| u.version.clone())
}

pub fn info(app: &AppHandle) -> UpdateInfo {
    let ready = ready_version();
    with_status(|s| {
        let latest = s.found.as_ref().map(|u| u.version.clone()).or_else(|| ready.clone());
        let src = s.found.as_ref();
        UpdateInfo {
            current: app.package_info().version.to_string(),
            ready: ready.is_some() && ready == latest,
            latest,
            progress: s.progress,
            notes: src.and_then(|u| u.body.clone()),
            date: src.and_then(|u| u.raw_json.get("pub_date")).and_then(|v| v.as_str()).map(str::to_string),
            last_check: s.last_check,
            checking: s.checking,
            error: s.error.clone(),
        }
    })
}

fn emit(app: &AppHandle) {
    let _ = app.emit("update-status", info(app));
}

fn wake() {
    if let Some(tx) = WAKE.get() {
        let _ = tx.lock().unwrap().send(());
    }
}

/// Settings > Update changed: the check thread picks the new interval up at once, and turning auto update on
/// starts the download of a version that was only found.
pub fn prefs_changed(app: &AppHandle) {
    wake();
    let found = with_status(|s| s.found.as_ref().map(|u| u.version.clone()));
    if app.state::<Store>().get().auto_update && found.is_some() && ready_version() != found {
        spawn_download(app.clone());
    }
}

// ---------------------------------------------------------------- the download kept on disk

fn pending_paths(app: &AppHandle) -> Option<(PathBuf, PathBuf)> {
    let dir = app.path().app_config_dir().ok()?;
    Some((dir.join("update-pending.bin"), dir.join("update-pending.txt")))
}

fn save_pending(app: &AppHandle, version: &str, bytes: &[u8]) {
    let Some((bin, ver)) = pending_paths(app) else { return };
    // version last: a half-written installer is never picked up
    let _ = std::fs::remove_file(&ver);
    if std::fs::write(&bin, bytes).is_ok() {
        let _ = std::fs::write(&ver, version);
    }
}

fn drop_pending(app: &AppHandle) {
    if let Some((bin, ver)) = pending_paths(app) {
        let _ = std::fs::remove_file(ver);
        let _ = std::fs::remove_file(bin);
    }
}

fn load_pending(app: &AppHandle) -> Option<(String, Vec<u8>)> {
    let (bin, ver) = pending_paths(app)?;
    let version = std::fs::read_to_string(ver).ok()?.trim().to_string();
    Some((version, std::fs::read(bin).ok()?))
}

/// At start with auto update on: install the download kept from the last run, when latest.json still announces that
/// version (the plugin checks the bytes against its signature again). Ends this process on success.
async fn install_pending(app: &AppHandle) {
    let Some((version, bytes)) = load_pending(app) else { return };
    let current = app.package_info().version.to_string();
    let mut builder = app.updater_builder();
    if crate::in_background() {
        builder = builder.installer_arg("/S"); // silent: no window while the PC starts
    }
    let Ok(updater) = builder.build() else { return };
    match updater.check().await {
        Ok(Some(u)) if u.version == version => {
            drop_pending(app); // the installer ends this process: don't leave it to run again
            app.state::<Arc<crate::stats::Stats>>().save();
            if run_installer(&u, &bytes).is_ok() {
                app.restart();
            }
        }
        Ok(_) => drop_pending(app), // a newer version came out, or this one is installed already
        Err(_) => {
            if version == current {
                drop_pending(app);
            } // offline: keep it for the next start
        }
    }
}

/// Starts the installer. That ends this process, so the autoclicker lets go of its button first; when it does not start
/// (blocked, disk full), Wispmouse stays open and the autoclicker has to work again.
fn run_installer(update: &Update, bytes: &[u8]) -> Result<(), String> {
    crate::autoclick::quit();
    crate::pcmacro::quit();
    update.install(bytes).map_err(|e| {
        crate::autoclick::stay();
        crate::pcmacro::stay();
        e.to_string()
    })
}

// ---------------------------------------------------------------- check and download

pub fn start(app: AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    let (tx, rx) = channel::<()>();
    let _ = WAKE.set(Mutex::new(tx));
    std::thread::spawn(move || {
        if app.state::<Store>().get().auto_update {
            std::thread::sleep(PENDING_INSTALL_AFTER);
            tauri::async_runtime::block_on(install_pending(&app));
        } else if load_pending(&app).is_some_and(|(v, _)| v == app.package_info().version.to_string()) {
            drop_pending(&app);
        }
        let started = Instant::now();
        let mut last: Option<Instant> = None;
        loop {
            let every_h = app.state::<Store>().get().update_every_h;
            if every_h == 0 {
                if rx.recv().is_err() {
                    return;
                }
                continue;
            }
            let due = match last {
                Some(t) => t + Duration::from_secs(every_h as u64 * 3600),
                None => started + FIRST_CHECK,
            };
            let now = Instant::now();
            if now >= due {
                let _ = tauri::async_runtime::block_on(check(&app, false));
                last = Some(Instant::now());
                continue;
            }
            if let Err(RecvTimeoutError::Disconnected) = rx.recv_timeout(due - now) {
                return;
            }
        }
    });
}

/// In Indonesian like every message from here (the window translates it): the updater's own texts are English only.
fn short_error(e: tauri_plugin_updater::Error) -> String {
    use tauri_plugin_updater::Error::*;
    eprintln!("update: {e}");
    match e {
        Reqwest(_) => "offline",
        Network(_) | ReleaseNotFound => "server update tidak menjawab",
        Minisign(_) | Base64(_) | SignatureUtf8(_) | SignedVersionMismatch { .. } | MissingSignedVersion => "file update tidak asli, jadi tidak dipasang",
        _ => "info update tidak bisa dibaca",
    }
    .into()
}

/// Ask latest.json once. `asked`: the user clicked "Check now", so a newer version downloads whatever
/// `auto_update` says.
async fn check(app: &AppHandle, asked: bool) -> Result<(), String> {
    with_status(|s| {
        s.checking = true;
        s.error = None;
    });
    emit(app);
    let res = match app.updater() {
        Ok(u) => u.check().await.map_err(short_error),
        Err(e) => Err(short_error(e)),
    };
    let found = with_status(|s| {
        s.checking = false;
        s.last_check = Some(now_ms());
        match &res {
            Ok(u) => {
                s.found = u.clone();
                if u.is_none() {
                    s.progress = None;
                }
            }
            Err(e) => s.error = Some(e.clone()),
        }
        s.found.as_ref().map(|u| u.version.clone())
    });
    emit(app);
    res?;
    let Some(version) = found else { return Ok(()) };
    if ready_version().as_deref() == Some(version.as_str()) {
        return Ok(());
    }
    let p = app.state::<Store>().get();
    if asked || p.auto_update {
        spawn_download(app.clone());
    } else {
        popup_once(app, &version, false);
    }
    Ok(())
}

fn spawn_download(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let _ = download(&app).await;
    });
}

/// Download the version found by the last check (one download at a time; a second call waits for the first).
async fn download(app: &AppHandle) -> Result<(), String> {
    if DOWNLOADING.swap(true, Ordering::SeqCst) {
        while DOWNLOADING.load(Ordering::SeqCst) {
            tokio_sleep(Duration::from_millis(200)).await;
        }
        return if ready_version().is_some() { Ok(()) } else { Err("unduhan gagal".into()) };
    }
    let res = download_inner(app).await;
    DOWNLOADING.store(false, Ordering::SeqCst);
    if let Err(e) = &res {
        with_status(|s| {
            s.progress = None;
            s.error = Some(e.clone());
        });
        emit(app);
    }
    res
}

async fn tokio_sleep(d: Duration) {
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(d)).await;
}

async fn download_inner(app: &AppHandle) -> Result<(), String> {
    let Some(update) = with_status(|s| s.found.clone()) else { return Err("belum ada update".into()) };
    if ready_version().as_deref() == Some(update.version.as_str()) {
        return Ok(());
    }
    with_status(|s| {
        s.progress = Some(0.0);
        s.error = None;
    });
    emit(app);
    let mut got: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let bytes = update
        .download(
            |chunk, total| {
                got += chunk as u64;
                if let Some(t) = total.filter(|&t| t > 0) {
                    with_status(|s| s.progress = Some((got as f32 / t as f32).min(1.0)));
                }
                if last_emit.elapsed() >= Duration::from_millis(100) {
                    last_emit = Instant::now();
                    emit(app);
                }
            },
            || {},
        )
        .await
        .map_err(short_error)?;
    let version = update.version.clone();
    save_pending(app, &version, &bytes);
    *READY.lock().unwrap() = Some((update, bytes));
    with_status(|s| s.progress = None);
    emit(app);
    let _ = app.emit("update-ready", &version);
    crate::tray::refresh(app, &app.state::<crate::device::Handle>().snapshot());
    if app.state::<Store>().get().auto_update {
        popup_once(app, &version, true);
    }
    Ok(())
}

/// The "new version" popup, once per version (`update_seen` remembers it across restarts).
fn popup_once(app: &AppHandle, version: &str, ready: bool) {
    let p = app.state::<Store>().get();
    if !p.update_popup || p.update_seen == version {
        return;
    }
    app.state::<Store>().update(|p| p.update_seen = version.to_string());
    let what = crate::i18n::t(if ready { "siap dipasang" } else { "tersedia" });
    crate::osd::show(crate::osd::Msg::new(crate::osd::Kind::Info, format!("Wispmouse {version}"), what));
}

/// Runs the downloaded installer (passive: a small progress window, no questions) and restarts into the new version.
pub fn install(app: &AppHandle) -> Result<(), String> {
    let Some((update, bytes)) = READY.lock().unwrap().take() else { return Err("update belum siap dipasang".into()) };
    drop_pending(app); // the installer ends this process: don't install it again at the next start
    app.state::<Arc<crate::stats::Stats>>().save(); // the installer ends this process before RunEvent::Exit
    run_installer(&update, &bytes)?;
    app.restart()
}

// ---------------------------------------------------------------- commands

#[tauri::command]
pub fn update_ready() -> Option<String> {
    ready_version()
}

#[tauri::command]
pub fn update_info(app: AppHandle) -> UpdateInfo {
    info(&app)
}

/// "Check now": checks even when the interval is "never"; a newer version starts downloading (progress comes as
/// `update-status`). Returns when the check itself is done.
#[tauri::command]
pub async fn check_update(app: AppHandle) -> Result<UpdateInfo, String> {
    if cfg!(debug_assertions) {
        return Err("ini versi uji coba, jadi tidak memeriksa update".into());
    }
    let _ = check(&app, true).await;
    Ok(info(&app))
}

/// "Restart & update": downloads first when the found version is not downloaded yet, then installs and restarts.
#[tauri::command]
pub async fn update_install(app: AppHandle) -> Result<(), String> {
    if READY.lock().unwrap().is_none() {
        download(&app).await?;
    }
    install(&app)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intervals_and_info_defaults() {
        assert_eq!(INTERVALS_H, [0, 1, 6, 24]);
        let i = UpdateInfo::default();
        assert!(!i.ready && i.latest.is_none() && i.progress.is_none() && !i.checking);
        let j = serde_json::to_value(&i).unwrap();
        for k in ["current", "latest", "ready", "progress", "notes", "date", "last_check", "checking", "error"] {
            assert!(j.get(k).is_some(), "UpdateInfo misses {k}");
        }
    }
}
