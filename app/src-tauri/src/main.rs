#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autoclick;
mod cursor;
mod device;
mod driver;
mod hid;
mod history;
mod i18n;
mod indicator;
mod osd;
mod sound;
mod prefs;
mod protocol;
mod stats;
mod tray;
mod undo;
mod watch;
mod winutil;

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

use device::{Cmd, Handle};
use history::{History, Sample};
use prefs::{AppRule, Preset, Store, TrayShows};
use protocol::{Button, Settings};

/// Passed by the autostart entry: start silently in the tray.
const BACKGROUND_ARG: &str = "--background";

/// The settings window is created on demand and destroyed on close, so WebView2 only uses
/// memory while it is open.
pub fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("index.html".into()))
        .title("Wispmouse")
        // own title bar inside the page header (drag, minimize, maximize, close in index.html);
        // Windows still gives the undecorated window its shadow, rounded corners and resize edges
        .decorations(false)
        .inner_size(960.0, 700.0)
        .min_inner_size(840.0, 620.0)
        .build();
}

// ---------------------------------------------------------------- commands

type Dev<'a> = tauri::State<'a, Handle>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn get_state(dev: Dev) -> device::State {
    dev.snapshot()
}

#[tauri::command]
async fn refresh(dev: Dev<'_>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call(Cmd::Refresh)).await
}

#[tauri::command]
async fn apply_settings(dev: Dev<'_>, settings: Settings) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call(move |r| Cmd::ApplySettings(settings, r))).await
}

#[tauri::command]
async fn apply_buttons(dev: Dev<'_>, buttons: [Button; 8]) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call(move |r| Cmd::ApplyButtons(buttons, r))).await
}

#[derive(Serialize)]
struct Profile<'a> {
    format: &'a str,
    version: u8,
    model: Option<String>,
    settings: Settings,
    buttons: [Button; 8],
}

#[tauri::command]
fn export_profile(app: AppHandle, dev: Dev) -> Result<String, String> {
    let st = dev.snapshot();
    let (Some(settings), Some(buttons)) = (st.settings, st.buttons) else {
        return Err("Belum ada data dari mouse untuk diekspor.".into());
    };
    let profile = Profile {
        format: "wispmouse-profile",
        version: 1,
        model: st.firmware.map(|f| f.model),
        settings,
        buttons,
    };
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let path = dir.join(format!("wispmouse-profile-{}.json", history::now()));
    let json = serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("gagal menyimpan: {e}"))?;
    Ok(path.display().to_string())
}

#[derive(Serialize)]
struct PrefsView {
    tray_shows: TrayShows,
    autostart: bool,
    osd: bool,
    osd_sound: bool,
    notify_full: bool,
    notify_low: bool,
    low_at: [u8; 2],
    full_at: u8,
    crit_repeat: u8,
    osd_charge: bool,
    osd_link: bool,
    osd_pos: String,
    osd_time: String,
    osd_style: String,
    osd_opacity: u8,
    ac_indicator: bool,
    unplug_remind: bool,
    unplug_after_h: u8,
    weekly: bool,
    undo_keep: u8,
    presets: Vec<Preset>,
    rules: Vec<AppRule>,
    saver: bool,
    remind: bool,
    remind_at: u16,
    stats: bool,
    autoclick: autoclick::Config,
    autoclick_running: bool,
    onboard: Option<prefs::Onboard>,
    macros: Vec<Option<prefs::Macro>>,
}

fn prefs_view(app: &AppHandle) -> PrefsView {
    let p = app.state::<Store>().get();
    PrefsView {
        tray_shows: p.tray_shows,
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        osd: p.osd,
        osd_sound: p.osd_sound,
        notify_full: p.notify_full,
        notify_low: p.notify_low,
        low_at: p.low_at,
        full_at: p.full_at,
        crit_repeat: p.crit_repeat,
        osd_charge: p.osd_charge,
        osd_link: p.osd_link,
        osd_pos: if p.osd_pos == "corner" { "bottom-right".into() } else { p.osd_pos.clone() }, // old name
        osd_time: p.osd_time.clone(),
        osd_style: p.osd_style.clone(),
        osd_opacity: p.osd_opacity,
        ac_indicator: p.ac_indicator,
        unplug_remind: p.unplug_remind,
        unplug_after_h: p.unplug_after_h,
        weekly: p.weekly,
        undo_keep: p.undo_keep,
        presets: p.presets,
        rules: p.rules,
        saver: p.saver,
        remind: p.remind,
        remind_at: p.remind_at,
        stats: p.stats,
        autoclick: p.autoclick,
        autoclick_running: autoclick::RUNNING.load(std::sync::atomic::Ordering::Relaxed),
        onboard: p.onboard,
        macros: p.macros,
    }
}

type AutoCfg = Arc<Mutex<autoclick::Config>>;

#[tauri::command]
fn set_autoclick(app: AppHandle, cfg: autoclick::Config) -> Result<PrefsView, String> {
    cfg.validate()?;
    *app.state::<AutoCfg>().lock().unwrap() = cfg.clone();
    app.state::<Store>().update(|p| p.autoclick = cfg);
    Ok(prefs_view(&app))
}

/// Gives the user 3 seconds to point at a spot, then returns the cursor position.
#[tauri::command]
async fn pick_position() -> Result<(i32, i32), String> {
    blocking(|| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) };
        Ok((p.x, p.y))
    })
    .await
}

/// Mice Wispmouse has a driver for (shown before a mouse is connected).
#[tauri::command]
fn supported_mice() -> Vec<driver::Supported> {
    driver::supported()
}

/// The connected mouse supports `what` (macros, onboard autoclicker, reset use the Spirit codec in protocol.rs,
/// so they are only allowed for a driver whose caps say so).
fn need(dev: &Handle, has: fn(&driver::Caps) -> bool) -> Result<(), String> {
    match dev.snapshot().caps {
        Some(c) if has(&c) => Ok(()),
        Some(_) => Err("Fitur ini tidak didukung mouse ini.".into()),
        None => Err("Mouse tidak terhubung.".into()),
    }
}

/// Macro slot used by the onboard autoclicker (the last of the 10).
const ONBOARD_SLOT: u8 = 9;
const DEFAULT_ACTIONS: [Button; 5] = [[0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0], [0x20, 16, 0, 0]];

/// Uploads every slot at once (the mouse only takes the whole pool): user macros in slots 1..9,
/// the onboard autoclicker in slot 10. Saving one never wipes the other.
fn upload_pool(dev: &Handle, macros: &[Option<prefs::Macro>], onboard: Option<&prefs::Onboard>) -> Result<(), String> {
    let mut slots = vec![Vec::new(); protocol::MACRO_SLOTS];
    for (i, m) in macros.iter().enumerate().take(ONBOARD_SLOT as usize) {
        if let Some(m) = m {
            slots[i] = m.events.clone();
        }
    }
    if let Some(o) = onboard {
        slots[ONBOARD_SLOT as usize] = protocol::autoclick_macro(o.click, o.period_ms);
    }
    let (pool, used) = protocol::build_macro_pool(&slots)?;
    let frames = protocol::req_macro_upload(&pool, used);
    dev.call(move |r| Cmd::UploadMacro(frames, r))?;
    Ok(())
}

/// Buttons bound to a macro slot that is now empty go back to their default action.
fn unbind_empty(buttons: &mut [Button; 8], filled: impl Fn(u8) -> bool) -> bool {
    let mut changed = false;
    for i in protocol::REMAPPABLE {
        if buttons[i][0] == 0x70 && !filled(buttons[i][1]) {
            buttons[i] = DEFAULT_ACTIONS[i];
            changed = true;
        }
    }
    changed
}

/// unbind_empty against the macros saved now, for button tables stored earlier (history, presets,
/// per-app restore) that may point at a slot emptied since.
fn unbind_unsaved(app: &AppHandle, buttons: &mut [Button; 8]) {
    let p = app.state::<Store>().get();
    unbind_empty(buttons, |s| s == ONBOARD_SLOT && p.onboard.is_some() || p.macros.get(s as usize).is_some_and(|m| m.is_some()));
}

/// Saves the 9 user macro slots to the mouse. Buttons bound to a slot that was emptied get their default back.
#[tauri::command]
async fn save_macros(app: AppHandle, macros: Vec<Option<prefs::Macro>>) -> Result<device::State, String> {
    if macros.len() > ONBOARD_SLOT as usize {
        return Err("maksimal 9 macro".into());
    }
    for m in macros.iter().flatten() {
        if m.events.is_empty() || m.events.len() > protocol::MACRO_MAX_EVENTS {
            return Err(format!("macro \"{}\" harus berisi 1–{} event", m.name, protocol::MACRO_MAX_EVENTS));
        }
        if !m.events.iter().all(protocol::macro_event_ok) {
            return Err(format!("macro \"{}\" berisi tombol yang tidak dikenal", m.name));
        }
    }
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.macros)?;
        let Some(mut buttons) = dev.snapshot().buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        let onboard = app.state::<Store>().get().onboard;
        upload_pool(&dev, &macros, onboard.as_ref())?;
        app.state::<Store>().update(|p| p.macros = macros.clone());
        let filled = |s: u8| s == ONBOARD_SLOT && onboard.is_some() || macros.get(s as usize).is_some_and(|m| m.is_some());
        if unbind_empty(&mut buttons, filled) {
            return dev.call(move |r| Cmd::ApplyButtons(buttons, r));
        }
        Ok(dev.snapshot())
    })
    .await
}

/// Binds saved macro `slot` (0..8) to `button`: mode 0 = play `count` times, 2 = repeat while held, 3 = toggle.
#[tauri::command]
async fn bind_macro(app: AppHandle, button: usize, slot: u8, mode: u8, count: u8) -> Result<device::State, String> {
    let saved = app.state::<Store>().get().macros.get(slot as usize).is_some_and(|m| m.is_some());
    if !saved || slot >= ONBOARD_SLOT {
        return Err("Simpan macro ke mouse dulu sebelum dipasang.".into());
    }
    let action = protocol::macro_binding(slot, mode, count);
    if !protocol::REMAPPABLE.contains(&button) || !protocol::action_allowed(&action) {
        return Err("pengaturan tombol macro tidak valid".into());
    }
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.macros)?;
        let Some(mut buttons) = dev.snapshot().buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        buttons[button] = action;
        dev.call(move |r| Cmd::ApplyButtons(buttons, r))
    })
    .await
}

/// Onboard autoclicker: puts the click macro in slot 10 (uploaded together with the saved user macros)
/// and binds it to `button` (1 right, 2 middle, 3 back, 4 forward) in hold or toggle mode.
#[tauri::command]
async fn onboard_autoclick(app: AppHandle, button: usize, click: u8, period_ms: u16, hold: bool) -> Result<device::State, String> {
    if !protocol::REMAPPABLE.contains(&button) || ![1, 2, 4].contains(&click) || period_ms > 510 {
        return Err("pengaturan autoclicker onboard tidak valid".into());
    }
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.onboard_autoclick)?;
        let Some(mut buttons) = dev.snapshot().buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        let cfg = prefs::Onboard { button, click, period_ms, hold };
        upload_pool(&dev, &app.state::<Store>().get().macros, Some(&cfg))?;
        // only one button carries the autoclicker: any other binding to slot 10 goes back to its default
        for i in protocol::REMAPPABLE {
            if buttons[i][0] == 0x70 && buttons[i][1] == ONBOARD_SLOT {
                buttons[i] = DEFAULT_ACTIONS[i];
            }
        }
        let mode = if hold { protocol::MACRO_MODE_HOLD } else { protocol::MACRO_MODE_TOGGLE };
        buttons[button] = protocol::macro_binding(ONBOARD_SLOT, mode, 1);
        let st = dev.call(move |r| Cmd::ApplyButtons(buttons, r))?;
        app.state::<Store>().update(|p| p.onboard = Some(cfg));
        Ok(st)
    })
    .await
}

/// Takes the onboard autoclicker off its button (the button gets its default action back).
#[tauri::command]
async fn onboard_remove(app: AppHandle) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.onboard_autoclick)?;
        let Some(mut buttons) = dev.snapshot().buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        for i in protocol::REMAPPABLE {
            if buttons[i][0] == 0x70 && buttons[i][1] == ONBOARD_SLOT {
                buttons[i] = DEFAULT_ACTIONS[i];
            }
        }
        let st = dev.call(move |r| Cmd::ApplyButtons(buttons, r))?;
        app.state::<Store>().update(|p| p.onboard = None);
        Ok(st)
    })
    .await
}

// ---------------------------------------------------------------- Settings > Danger zone

/// Mouse back to factory settings and buttons, with the proven setting / button writes (NOT a firmware
/// factory-reset command, which stays forbidden). The current setup goes into the settings history first,
/// so "Restore" brings it back. Macros stay in the mouse, only unbound; the onboard autoclicker is unbound too.
#[tauri::command]
async fn reset_mouse(app: AppHandle) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.reset)?;
        let snap = dev.snapshot();
        if snap.settings.is_none() || snap.buttons.is_none() {
            return Err("Belum ada data dari mouse.".into());
        }
        // one command, so one history entry: the worker records what the mouse had before it (Event::Wrote). Two
        // commands also stored the in-between state (factory settings with the old buttons).
        let st = dev.call(move |r| Cmd::ApplyAll(protocol::DEFAULT_SETTINGS, protocol::DEFAULT_BUTTONS, Some(r)))?;
        app.state::<Store>().update(|p| p.onboard = None);
        Ok(st)
    })
    .await
}

/// App settings back to default (popups, notifications, sounds, saver, reminder, ...). Keeps presets, app rules,
/// the macro copies and what the mouse holds.
#[tauri::command]
fn reset_app(app: AppHandle) -> PrefsView {
    let d = prefs::Prefs::default();
    app.state::<Store>().update(|p| {
        let keep = std::mem::take(p);
        *p = prefs::Prefs {
            presets: keep.presets,
            rules: keep.rules,
            macros: keep.macros,
            onboard: keep.onboard,
            saver_restore: keep.saver_restore,
            rule_restore: keep.rule_restore,
            rule_restore_driver: keep.rule_restore_driver,
            autostart_initialized: keep.autostart_initialized,
            lang: keep.lang, // the window resets the language itself
            ..d
        };
    });
    apply_prefs_runtime(&app);
    prefs_changed(&app)
}

/// After app settings were replaced as a whole (reset, import): put them to work right away.
fn apply_prefs_runtime(app: &AppHandle) {
    let p = app.state::<Store>().get();
    sound::set_enabled(p.osd_sound);
    osd::configure(&p.osd_pos, &p.osd_time, &p.osd_style, p.osd_opacity);
    indicator::set_enabled(p.ac_indicator);
    stats::set_enabled(p.stats);
    i18n::set(&p.lang);
    *app.state::<AutoCfg>().lock().unwrap() = p.autoclick.clone();
    app.state::<undo::Undo>().set_keep(p.undo_keep as usize);
}

/// Prefs that describe this PC / this mouse, not the user's taste: never exported or imported.
const LOCAL_PREFS: [&str; 7] =
    ["macros", "onboard", "saver_restore", "rule_restore", "rule_restore_driver", "autostart_initialized", "weekly_shown"];

/// Settings > App > back up: app settings (popups, notifications, presets, app rules, autoclicker, ...) plus the
/// window's own look & sound settings, to a JSON file in Downloads. Not the mouse (that is "Export" on the Mouse tab).
#[tauri::command]
fn export_app_settings(app: AppHandle, window: serde_json::Value) -> Result<String, String> {
    let mut prefs = serde_json::to_value(app.state::<Store>().get()).map_err(|e| e.to_string())?;
    if let Some(o) = prefs.as_object_mut() {
        for k in LOCAL_PREFS {
            o.remove(k);
        }
    }
    let file = serde_json::json!({ "format": "wispmouse-app", "version": 1, "prefs": prefs, "window": window });
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let path = dir.join(format!("wispmouse-app-settings-{}.json", history::now()));
    std::fs::write(&path, serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?).map_err(|e| format!("gagal menyimpan: {e}"))?;
    Ok(path.display().to_string())
}

/// Read a file from export_app_settings: its app settings replace the current ones (the local ones stay), and
/// its window settings go back to the window, which stores them and reloads.
#[tauri::command]
fn import_app_settings(app: AppHandle, json: String) -> Result<serde_json::Value, String> {
    let file: serde_json::Value = serde_json::from_str(&json).map_err(|_| "File bukan JSON yang valid.".to_string())?;
    if file["format"] != "wispmouse-app" && file["format"] != "spirit-tray-app" {
        // backups made before the rename still load
        return Err("Bukan file pengaturan app Wispmouse.".into());
    }
    let Some(incoming) = file["prefs"].as_object() else { return Err("Bukan file pengaturan app Wispmouse.".into()) };
    let mut merged = serde_json::to_value(app.state::<Store>().get()).map_err(|e| e.to_string())?;
    let o = merged.as_object_mut().ok_or("prefs")?;
    for (k, v) in incoming {
        if !LOCAL_PREFS.contains(&k.as_str()) && o.contains_key(k) {
            o.insert(k.clone(), v.clone());
        }
    }
    let new: prefs::Prefs = serde_json::from_value(merged).map_err(|_| "Isi file pengaturan app tidak valid.".to_string())?;
    new.autoclick.validate()?;
    let [hi, lo] = new.low_at;
    let ok = (5..=50).contains(&hi)
        && (lo == 0 || (1..hi).contains(&lo))
        && (50..=100).contains(&new.full_at)
        && (1..=8).contains(&new.unplug_after_h)
        && (osd::POSITIONS.contains(&new.osd_pos.as_str()) || new.osd_pos == "corner")
        && ["short", "normal", "long"].contains(&new.osd_time.as_str())
        && ["id", "en"].contains(&new.lang.as_str());
    if !ok {
        return Err("Isi file pengaturan app tidak valid.".into());
    }
    app.state::<Store>().update(|p| *p = new);
    apply_prefs_runtime(&app);
    tray::refresh(&app, &app.state::<Handle>().snapshot());
    Ok(file["window"].clone())
}

/// Forget the click / distance counts and the battery history (local files only).
#[tauri::command]
fn clear_data(app: AppHandle) {
    app.state::<Arc<stats::Stats>>().clear();
    app.state::<History>().clear();
}

/// Delete every preset and per-app rule.
#[tauri::command]
fn delete_presets(app: AppHandle) -> PrefsView {
    app.state::<Store>().update(|p| {
        p.presets.clear();
        p.rules.clear();
    });
    prefs_changed(&app)
}

/// On/off switches for the extra features: "saver", "remind" or "stats".
#[tauri::command]
fn set_feature(app: AppHandle, which: String, enabled: bool) -> Result<PrefsView, String> {
    let store = app.state::<Store>();
    match which.as_str() {
        "saver" => {
            store.update(|p| p.saver = enabled);
            // switching it off while it is active puts the polling back right away
            watch::saver(&app, &app.state::<Handle>().snapshot());
        }
        "remind" => store.update(|p| p.remind = enabled),
        "stats" => {
            store.update(|p| p.stats = enabled);
            stats::set_enabled(enabled);
        }
        _ => return Err("unknown feature".into()),
    }
    Ok(prefs_view(&app))
}

#[tauri::command]
fn set_remind_at(app: AppHandle, minutes: u16) -> Result<PrefsView, String> {
    if minutes >= 24 * 60 {
        return Err("jam tidak valid".into());
    }
    app.state::<Store>().update(|p| p.remind_at = minutes);
    Ok(prefs_view(&app))
}

#[tauri::command]
fn undo_list(app: AppHandle) -> Vec<undo::Snap> {
    app.state::<undo::Undo>().list()
}

/// Settings history: forget every entry (the mouse keeps its settings).
#[tauri::command]
fn undo_clear(app: AppHandle) -> Vec<undo::Snap> {
    app.state::<undo::Undo>().clear();
    vec![]
}

/// Settings history: keep only the newest `keep` entries (10 / 20 / 30 / 50); older ones go now.
#[tauri::command]
fn set_undo_keep(app: AppHandle, keep: u8) -> Result<Vec<undo::Snap>, String> {
    if !undo::KEEP_CHOICES.contains(&(keep as usize)) {
        return Err("batas riwayat tidak valid".into());
    }
    app.state::<Store>().update(|p| p.undo_keep = keep);
    let u = app.state::<undo::Undo>();
    u.set_keep(keep as usize);
    Ok(u.list())
}

/// Put back the settings and buttons from history entry `index` (0 = before the last change).
#[tauri::command]
async fn undo_restore(app: AppHandle, index: usize) -> Result<device::State, String> {
    blocking(move || {
        let mut snap = app.state::<undo::Undo>().get(index).ok_or("Riwayat tidak ditemukan.")?;
        let dev = app.state::<Handle>().inner().clone();
        // an entry from another mouse model: this mouse keeps its own extras and buttons
        watch::fit_to_mouse(&snap.driver, &dev.snapshot(), &mut snap.settings, &mut snap.buttons)?;
        unbind_unsaved(&app, &mut snap.buttons);
        dev.call(move |r| Cmd::ApplyAll(snap.settings, snap.buttons, Some(r)))
    })
    .await
}

#[derive(Serialize)]
struct Usage {
    days: Vec<stats::Day>,
    hours: Vec<stats::Hour>,
}

/// Click / distance counts per day (90 days) and per hour (31 days), for the range filter on the Stats tab.
#[tauri::command]
fn usage_stats(app: AppHandle) -> Usage {
    let s = app.state::<Arc<stats::Stats>>();
    Usage { days: s.days(), hours: s.hours() }
}

fn prefs_changed(app: &AppHandle) -> PrefsView {
    tray::refresh(app, &app.state::<Handle>().snapshot());
    prefs_view(app)
}

#[tauri::command]
fn get_prefs(app: AppHandle) -> PrefsView {
    prefs_view(&app)
}

#[tauri::command]
fn set_autostart(app: AppHandle, enabled: bool) -> Result<PrefsView, String> {
    let al = app.autolaunch();
    if enabled { al.enable() } else { al.disable() }.map_err(|e| e.to_string())?;
    Ok(prefs_changed(&app))
}

#[tauri::command]
fn set_tray_shows(app: AppHandle, value: TrayShows) -> PrefsView {
    app.state::<Store>().update(|p| p.tray_shows = value);
    prefs_changed(&app)
}

#[tauri::command]
fn set_osd(app: AppHandle, enabled: bool) -> PrefsView {
    app.state::<Store>().update(|p| p.osd = enabled);
    if enabled {
        osd::show(osd::Msg::new(osd::Kind::Info, i18n::t("Popup info"), i18n::t("Aktif")));
    }
    prefs_view(&app)
}

/// The window's language choice, so the tray menu and popups follow it.
#[tauri::command]
fn set_lang(app: AppHandle, lang: String) {
    let lang = if lang == "en" { "en" } else { "id" };
    app.state::<Store>().update(|p| p.lang = lang.into());
    i18n::set(lang);
    tray::refresh(&app, &app.state::<Handle>().snapshot());
}

/// Popup sounds on/off. Turning them on plays a sample (DPI popup with its sound).
#[tauri::command]
fn set_osd_sound(app: AppHandle, enabled: bool) -> PrefsView {
    app.state::<Store>().update(|p| p.osd_sound = enabled);
    sound::set_enabled(enabled);
    if enabled {
        osd::show(osd::Msg::new(osd::Kind::Dpi, format!("{} · Stage 3", i18n::t("Contoh")), "1600 DPI").meter(osd::Meter::Stages(3, 6)));
    }
    prefs_view(&app)
}

/// Notification settings (Settings > Notifications), all at once.
#[derive(Deserialize)]
struct NotifyCfg {
    low_at: [u8; 2],
    full_at: u8,
    crit_repeat: u8,
    osd_charge: bool,
    osd_link: bool,
    osd_pos: String,
    osd_time: String,
    osd_style: String,
    osd_opacity: u8,
    ac_indicator: bool,
    unplug_remind: bool,
    unplug_after_h: u8,
    weekly: bool,
}

fn sample_low(pct: u8) -> osd::Msg {
    use i18n::t;
    osd::Msg::new(osd::Kind::Warn, format!("{} · {}", t("Baterai lemah"), t("segera isi daya")), format!("{pct}%")).meter(osd::Meter::Battery(pct))
}

#[tauri::command]
fn set_notify_cfg(app: AppHandle, cfg: NotifyCfg) -> Result<PrefsView, String> {
    let [hi, lo] = cfg.low_at;
    if !(5..=50).contains(&hi) || (lo != 0 && !(1..hi).contains(&lo)) {
        return Err("batas baterai lemah tidak valid".into());
    }
    if !(50..=100).contains(&cfg.full_at) || ![0, 5, 10, 15, 30].contains(&cfg.crit_repeat) || !(1..=8).contains(&cfg.unplug_after_h) {
        return Err("pengaturan notifikasi tidak valid".into());
    }
    if !osd::POSITIONS.contains(&cfg.osd_pos.as_str())
        || !["short", "normal", "long"].contains(&cfg.osd_time.as_str())
        || !["mini", "normal", "large", "detail"].contains(&cfg.osd_style.as_str())
        || !(40..=100).contains(&cfg.osd_opacity)
    {
        return Err("pengaturan popup tidak valid".into());
    }
    let moved = {
        let p = app.state::<Store>().get();
        p.osd_pos != cfg.osd_pos || p.osd_time != cfg.osd_time || p.osd_style != cfg.osd_style || p.osd_opacity != cfg.osd_opacity
    };
    app.state::<Store>().update(|p| {
        p.low_at = cfg.low_at;
        p.full_at = cfg.full_at;
        p.crit_repeat = cfg.crit_repeat;
        p.osd_charge = cfg.osd_charge;
        p.osd_link = cfg.osd_link;
        p.osd_pos = cfg.osd_pos.clone();
        p.osd_time = cfg.osd_time.clone();
        p.osd_style = cfg.osd_style.clone();
        p.osd_opacity = cfg.osd_opacity;
        p.ac_indicator = cfg.ac_indicator;
        p.unplug_remind = cfg.unplug_remind;
        p.unplug_after_h = cfg.unplug_after_h;
        p.weekly = cfg.weekly;
    });
    indicator::set_enabled(cfg.ac_indicator);
    osd::configure(&cfg.osd_pos, &cfg.osd_time, &cfg.osd_style, cfg.osd_opacity);
    if moved {
        // show where / how long / how it looks now
        osd::show(osd::Msg::new(osd::Kind::Dpi, format!("{} · Stage 3", i18n::t("Contoh")), "1600 DPI").meter(osd::Meter::Stages(3, 6)));
    }
    Ok(prefs_view(&app))
}

/// Show one sample popup of a kind (the "Try" buttons in Settings).
#[tauri::command]
fn preview_popup(app: AppHandle, kind: String) {
    use i18n::t;
    let p = app.state::<Store>().get();
    let m = match kind.as_str() {
        "low" => sample_low(p.low_at[0]),
        "full" => watch::full_msg(p.full_at),
        "charge" => osd::Msg::new(osd::Kind::Charge, t("Mengisi daya"), "84%").meter(osd::Meter::Battery(84)),
        "uncharge" => osd::Msg::new(osd::Kind::Uncharge, t("Berhenti mengisi"), "84%").meter(osd::Meter::Battery(84)),
        "link" => osd::Msg::new(osd::Kind::Link(true), t("Mouse terhubung"), "2.4 GHz"),
        "unplug" => watch::unplug_msg(p.unplug_after_h),
        "weekly" => watch::weekly_msg(45210, 3240.0),
        _ => osd::Msg::new(osd::Kind::Dpi, "Stage 3", "1600 DPI").meter(osd::Meter::Stages(3, 6)),
    };
    osd::show(m.sample(t("Contoh")));
}

/// Battery alert toggles: `which` is "full" or "low". Turning one on shows a sample.
#[tauri::command]
fn set_notify(app: AppHandle, which: String, enabled: bool) -> Result<PrefsView, String> {
    match which.as_str() {
        "full" => app.state::<Store>().update(|p| p.notify_full = enabled),
        "low" => app.state::<Store>().update(|p| p.notify_low = enabled),
        _ => return Err("unknown notification".into()),
    }
    if enabled {
        use i18n::t;
        let p = app.state::<Store>().get();
        osd::show(if which == "full" { watch::full_msg(p.full_at) } else { sample_low(p.low_at[0]) }.sample(t("Contoh")));
    }
    Ok(prefs_view(&app))
}

/// Save what the mouse has now as a preset (replaces one with the same name).
#[tauri::command]
fn save_preset(app: AppHandle, name: String) -> Result<PrefsView, String> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 32 {
        return Err("Nama preset 1–32 karakter.".into());
    }
    let st = app.state::<Handle>().snapshot();
    let driver = watch::driver_id(&st);
    let (Some(settings), Some(buttons)) = (st.settings, st.buttons) else {
        return Err("Belum ada data dari mouse.".into());
    };
    app.state::<Store>().update(|p| {
        let preset = Preset { name: name.clone(), settings, buttons, driver };
        match p.presets.iter_mut().find(|x| x.name == name) {
            Some(x) => *x = preset,
            None => p.presets.push(preset),
        }
    });
    Ok(prefs_changed(&app))
}

#[tauri::command]
fn delete_preset(app: AppHandle, name: String) -> PrefsView {
    app.state::<Store>().update(|p| {
        p.presets.retain(|x| x.name != name);
        p.rules.retain(|r| r.preset != name);
    });
    prefs_changed(&app)
}

#[tauri::command]
async fn apply_preset(app: AppHandle, name: String) -> Result<device::State, String> {
    blocking(move || {
        let p = watch::find_preset(&app, &name).ok_or("Preset tidak ditemukan.")?;
        watch::apply_preset(&app, &p)
    })
    .await
}

#[tauri::command]
fn set_rules(app: AppHandle, rules: Vec<AppRule>) -> PrefsView {
    let rules = rules
        .into_iter()
        .map(|r| AppRule { exe: r.exe.trim().to_string(), preset: r.preset })
        .filter(|r| !r.exe.is_empty())
        .collect();
    app.state::<Store>().update(|p| p.rules = rules);
    prefs_view(&app)
}

#[tauri::command]
fn open_apps() -> Vec<String> {
    winutil::open_apps()
}

#[derive(Serialize)]
struct BatteryInfo {
    samples: Vec<Sample>,
    estimate_hours: Option<f64>,
    calib: Option<history::Calib>,
}

#[tauri::command]
fn battery_info(app: AppHandle) -> BatteryInfo {
    let h = app.state::<History>();
    // the chart and daily use show the connected (or last) mouse only
    let mouse = watch::driver_id(&app.state::<Handle>().snapshot());
    BatteryInfo { samples: h.since(30 * 24 * 3600, &mouse), estimate_hours: h.estimate_hours(), calib: h.calib() }
}

/// The extra line of the "detail" popup style: what the main line does not say.
fn popup_detail(app: &AppHandle, m: &osd::Msg) -> Option<String> {
    use i18n::t;
    let st = app.state::<Handle>().snapshot();
    match (m.kind, m.meter) {
        (osd::Kind::Dpi, osd::Meter::Stages(a, n)) => {
            let dpi = m.value.trim_end_matches(" DPI").trim().parse::<u32>().ok()?;
            let hz = st.rate_hz();
            let hz = hz.map(|h| format!(" · {h} Hz")).unwrap_or_default();
            let cm = osd::cm_across(dpi, osd::screen_width(), !i18n::is_en());
            Some(format!("Stage {a}/{n}{hz} · ±{cm} cm {}", t("= 1 lebar layar")))
        }
        (osd::Kind::Charge, _) => Some(t(if st.cable { "lewat kabel USB" } else { "lewat dock / charger" }).into()),
        (osd::Kind::Uncharge | osd::Kind::Warn, _) => {
            app.state::<History>().estimate_hours().map(|h| format!("{} {}", tray::hours_text(h), t("lagi")))
        }
        (osd::Kind::Full, _) => Some(t("angkat dari dock supaya baterai awet").into()),
        (osd::Kind::Link(true), _) => st.firmware.as_ref().map(|f| f.model.clone()),
        _ => None,
    }
}

// ---------------------------------------------------------------- main

/// The app was called "Spirit Tray" before. Once, on the first start under the new name: copy its settings,
/// presets, stats and battery history (Roaming) and the window's own storage (theme, sounds, ...; Local, WebView2)
/// to the new folders, and take over its autostart entry. The old folders are left as they were (copy, not move).
/// Returns true when the old app was set to start with Windows.
fn migrate_from_spirit_tray() -> bool {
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

fn main() {
    let had_old_autostart = migrate_from_spirit_tray();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| open_settings(app)))
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![BACKGROUND_ARG])))
        .invoke_handler(tauri::generate_handler![
            get_state,
            supported_mice,
            refresh,
            apply_settings,
            apply_buttons,
            export_profile,
            get_prefs,
            set_autostart,
            set_tray_shows,
            set_osd,
            set_osd_sound,
            set_notify_cfg,
            reset_mouse,
            export_app_settings,
            import_app_settings,
            reset_app,
            clear_data,
            delete_presets,
            preview_popup,
            set_lang,
            set_notify,
            save_preset,
            delete_preset,
            apply_preset,
            set_rules,
            open_apps,
            battery_info,
            set_feature,
            set_remind_at,
            undo_list,
            undo_clear,
            set_undo_keep,
            undo_restore,
            usage_stats,
            set_autoclick,
            pick_position,
            onboard_autoclick,
            onboard_remove,
            save_macros,
            bind_macro,
            cursor::cursor_state,
            cursor::cursor_import,
            cursor::cursor_save,
            cursor::cursor_delete,
            cursor::cursor_apply,
            cursor::cursor_reset,
            cursor::cursor_size
        ])
        .setup(move |app| {
            let dir = app.path().app_config_dir()?;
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
            i18n::set(&app.state::<Store>().get().lang);
            sound::start(app.state::<Store>().get().osd_sound); // keeps the audio awake while popup sounds are on
            {
                let p = app.state::<Store>().get();
                osd::configure(&p.osd_pos, &p.osd_time, &p.osd_style, p.osd_opacity);
                indicator::set_enabled(p.ac_indicator);
            }
            let dh = app.handle().clone();
            osd::set_detail_source(move |m| popup_detail(&dh, m));
            osd::start();

            let auto: AutoCfg = Arc::new(Mutex::new(app.state::<Store>().get().autoclick));
            let ah = app.handle().clone();
            autoclick::start(auto.clone(), move |running, c| {
                // always shown (not tied to the popup setting): clicking by itself must never go unnoticed
                let value = if running {
                    format!("ON · {} ms{}", c.interval_ms, if c.hold { format!(" · {}", i18n::t("tahan")) } else { String::new() })
                } else {
                    "OFF".into()
                };
                osd::show(osd::Msg::new(osd::Kind::Info, "Autoclicker", value));
                indicator::set_running(running);
                let _ = ah.emit("autoclick", running);
            });
            app.manage(auto);
            tray::build(app.handle())?;

            let h = app.handle().clone();
            let observer = Mutex::new(watch::Observer::default());
            // diagnostics: SPIRIT_TRAY_LOG=<file> appends every state change as one JSON line
            let log = std::env::var_os("SPIRIT_TRAY_LOG");
            let dev = device::spawn(move |st, ev| {
                if let Some(path) = &log {
                    use std::io::Write;
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                        let _ = writeln!(f, "{}", serde_json::to_string(st).unwrap_or_default());
                    }
                }
                if let (true, Some(b)) = (st.connected && st.responding, &st.battery) {
                    h.state::<History>().record(b.percent, st.charging(), &watch::driver_id(st));
                }
                if let device::Event::Wrote(s, b) = &ev {
                    h.state::<undo::Undo>().push(s.clone(), *b, &watch::driver_id(st));
                }
                if let Some(dpi) = st.settings.as_ref().and_then(stats::known_dpi) {
                    stats::DPI.store(dpi, std::sync::atomic::Ordering::Relaxed);
                }
                let mut o = observer.lock().unwrap();
                let p = h.state::<Store>().get();
                (o.low, o.full_at) = (p.low_at, p.full_at);
                if let Some(msg) = o.on_state(st) {
                    watch::popup(&h, msg);
                }
                watch::saver(&h, st);
                tray::refresh(&h, st);
                let _ = h.emit("state", st);
                if let device::Event::DpiButton(stage) = ev {
                    let _ = h.emit("dpi-button", stage);
                }
            });
            app.manage(dev);
            watch::start_app_rules(app.handle().clone());
            watch::start_reminder(app.handle().clone());

            if !std::env::args().any(|a| a == BACKGROUND_ARG) {
                open_settings(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build app");

    // Closing the settings window must not quit: the app lives in the tray until "Keluar".
    app.run(|app, e| match e {
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        RunEvent::Exit => app.state::<Arc<stats::Stats>>().save(),
        _ => {}
    });
}
