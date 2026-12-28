//! What happens once, when the app starts: old data taken over, stores loaded, popups, autoclicker, tray and mouse worker
//! started.

use std::sync::{Arc, Mutex};

use tauri::{App, AppHandle, Emitter, Manager};
use tauri_plugin_autostart::ManagerExt;

use crate::commands::{popups::popup_detail, settings::prefs_view, AutoCfg};
use crate::device::{self, State};
use crate::history::History;
use crate::prefs::Store;
use crate::{autoclick, driver, i18n, in_background, indicator, open_settings, osd, pcmacro, sound, stats, tray, undo, update, watch};

/// The app was called "Spirit Tray" before. Once, on the first start under the new name: copy its settings,
/// presets, stats and battery history (Roaming) and the window's own storage (theme, sounds, ...; Local, WebView2)
/// to the new folders, and take over its autostart entry. The old folders are left as they were (copy, not move).
/// Returns true when the old app was set to start with Windows.
pub fn migrate_from_spirit_tray() -> bool {
    const OLD: &str = "id.local.spirit-tray";
    const NEW: &str = "com.wispmouse";
    fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
        let Ok(entries) = std::fs::read_dir(from) else { return };
        let _ = std::fs::create_dir_all(to);
        for e in entries.flatten() {
            let (src, dst) = (e.path(), to.join(e.file_name()));
            if src.is_dir() {
                copy_dir(&src, &dst);
            } else {
                let _ = std::fs::copy(&src, &dst); // a locked file (old app still open) is skipped
            }
        }
    }
    for var in ["APPDATA", "LOCALAPPDATA"] {
        if let Ok(base) = std::env::var(var) {
            let (old, new) = (std::path::Path::new(&base).join(OLD), std::path::Path::new(&base).join(NEW));
            if old.is_dir() && !new.exists() {
                copy_dir(&old, &new);
            }
        }
    }
    // the old "Spirit Tray" Run entry would start the old exe as well: remove it; true = it was there
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, HKEY_CURRENT_USER};
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let key = w("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), w("Spirit Tray").as_ptr()) == 0 }
}

/// Everything Tauri needs before its event loop runs. `had_old_autostart`: from `migrate_from_spirit_tray`.
pub fn setup(app: &mut App, had_old_autostart: bool) -> Result<(), Box<dyn std::error::Error>> {
    load_stores(app, had_old_autostart)?;
    apply_saved_prefs(app);
    start_popups(app);
    start_autoclicker(app);
    start_pc_macros(app);
    tray::build(app.handle())?;
    start_worker(app);
    update::start(app.handle().clone());
    watch::start_app_rules(app.handle().clone());
    watch::start_reminder(app.handle().clone());

    if !in_background() {
        open_settings(app.handle());
    }
    Ok(())
}

/// Reads the app's own files and hands them to Tauri, where the commands find them.
fn load_stores(app: &App, had_old_autostart: bool) -> tauri::Result<()> {
    let dir = app.path().app_config_dir()?;
    let _ = driver::CONFIG_DIR.set(dir.clone());
    let store = Store::load(dir.join("prefs.json"));
    if !store.get().autostart_initialized || had_old_autostart {
        // first run, or the old "Spirit Tray" started with Windows: the new name does now
        let _ = app.autolaunch().enable();
        store.update(|p| p.autostart_initialized = true);
    }
    app.manage(store);
    app.manage(History::load(dir.join("battery.json")));
    let undo = undo::Undo::load(dir.join("settings-history.json"));
    undo.set_keep(app.state::<Store>().get().undo_keep as usize);
    app.manage(undo);
    let usage = stats::Stats::load(dir.join("usage.json"));
    stats::start(usage.clone(), app.state::<Store>().get().stats);
    app.manage(usage);
    Ok(())
}

/// The saved language, sound and popup settings, put to work.
fn apply_saved_prefs(app: &App) {
    i18n::set(&app.state::<Store>().get().lang);
    sound::set_volume(app.state::<Store>().get().osd_volume);
    {
        let p = app.state::<Store>().get();
        sound::start(p.sound_master && p.osd_sound); // keeps the audio awake while popup sounds are on
    }
    {
        let p = app.state::<Store>().get();
        osd::configure(&p.osd_pos, &p.osd_time, &p.osd_style, p.osd_opacity);
        osd::set_look(p.osd_look.as_ref());
        indicator::configure(p.ac_indicator, &p.ac_badge_pos);
    }
}

fn start_popups(app: &App) {
    let dh = app.handle().clone();
    osd::set_detail_source(move |m| popup_detail(&dh, m));
    osd::start();
}

fn start_autoclicker(app: &App) {
    let auto: AutoCfg = Arc::new(Mutex::new(app.state::<Store>().get().autoclick));
    let ah = app.handle().clone();
    autoclick::start(auto.clone(), move |running, c| {
        // always shown (not tied to the popup setting): clicking by itself must never go unnoticed
        let value = if running {
            format!("ON · {}{}", indicator::does(&c.plan()), if c.hold { format!(" · {}", i18n::t("tahan")) } else { String::new() })
        } else {
            "OFF".into()
        };
        osd::show(osd::Msg::new(osd::Kind::Info, "Autoclicker", value));
        indicator::set_running(running.then_some(c));
        let _ = ah.emit("autoclick", running);
    });
    app.manage(auto);
}

/// The macros this PC plays itself. A popup only for one that goes on until its trigger is pressed again.
fn start_pc_macros(app: &App) {
    pcmacro::start(app.state::<Store>().get().pc_macros, |name, on| {
        osd::show(osd::Msg::new(osd::Kind::Info, "Macro", format!("{} · {name}", if on { "ON" } else { "OFF" })));
    });
}

/// The thread that owns the mouse. Everything it reports goes through `Listener::on_state`.
fn start_worker(app: &App) {
    let listener = Listener {
        app: app.handle().clone(),
        observer: Mutex::new(watch::Observer::default()),
        // diagnostics: SPIRIT_TRAY_LOG=<file> appends every state change as one JSON line
        log: std::env::var_os("SPIRIT_TRAY_LOG"),
        shown: Mutex::new(String::new()),
    };
    let picked = app.state::<Store>().get().mouse;
    app.manage(device::spawn(picked, move |st, ev| listener.on_state(st, ev)));
}

/// Passes on what the mouse worker reports: history, popups, tray and window.
struct Listener {
    app: AppHandle,
    observer: Mutex<watch::Observer>,
    log: Option<std::ffi::OsString>,
    /// driver of the mouse the window shows now
    shown: Mutex<String>,
}

impl Listener {
    fn on_state(&self, st: &State, ev: device::Event) {
        let h = &self.app;
        self.write_log(st);
        if let (true, Some(b)) = (st.connected && st.responding, &st.battery) {
            h.state::<History>().record(b.percent, st.charging(), &watch::driver_id(st));
        }
        if let device::Event::Wrote(s, b, l, p) = &ev {
            h.state::<undo::Undo>().push(s.clone(), st.hz_of(s.rate_idx), driver::stored_buttons(st.caps.as_ref().is_some_and(|c| c.buttons), *b), l.clone(), *p, &watch::driver_id(st), st.model_name());
        }
        if let Some(dpi) = st.settings.as_ref().and_then(stats::known_dpi) {
            stats::DPI.store(dpi, std::sync::atomic::Ordering::Relaxed);
        }
        // the worker goes on after a panic in here (device.rs `guarded`), and so do these two
        let mut o = self.observer.lock().unwrap_or_else(|e| e.into_inner());
        let p = h.state::<Store>().get();
        (o.low, o.full_at) = (p.low_at, p.full_at);
        match ev {
            device::Event::Reread => o.skip_settings(st),
            device::Event::Switched => o.switched(st),
            _ => {}
        }
        if let Some(msg) = o.on_state(st) {
            watch::popup(h, msg);
        }
        watch::saver(h, st);
        tray::refresh(h, st);
        let _ = h.emit("state", st);
        // another mouse: the window's macro list is that mouse's own
        let id = watch::driver_id(st);
        if std::mem::replace(&mut *self.shown.lock().unwrap_or_else(|e| e.into_inner()), id.clone()) != id {
            let _ = h.emit("prefs", prefs_view(h));
        }
        if let device::Event::DpiButton(stage) = ev {
            let _ = h.emit("dpi-button", stage);
        }
    }

    fn write_log(&self, st: &State) {
        if let Some(path) = &self.log {
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                let _ = writeln!(f, "{}", serde_json::to_string(st).unwrap_or_default());
            }
        }
    }
}
