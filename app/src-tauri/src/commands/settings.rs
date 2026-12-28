//! App settings as the window sees them, and the small switches.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;

use crate::device::Handle;
use crate::prefs::{self, AppRule, Preset, Store, TrayShows};
use crate::{autoclick, i18n, indicator, pcmacro, stats, tray, update, watch};

#[derive(Serialize, Clone)]
pub struct PrefsView {
    tray_shows: TrayShows,
    autostart: bool,
    osd: bool,
    osd_sound: bool,
    sound_master: bool,
    osd_volume: u8,
    auto_update: bool,
    update_popup: bool,
    update_every_h: u8,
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
    ac_badge_pos: String,
    /// where it goes now: the popup has priority
    ac_badge_at: &'static str,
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
    /// slots of the connected mouse that may be overwritten without asking (`Onboard::macro_readable`)
    macro_slots_ok: Vec<u8>,
    pc_macros: pcmacro::Config,
}

pub fn prefs_view(app: &AppHandle) -> PrefsView {
    let p = app.state::<Store>().get();
    // the window only knows the macros of the mouse it shows
    let macros = app.try_state::<Handle>().map_or_else(|| p.macros.clone(), |d| p.macros_of(&watch::driver_id(&d.snapshot())).to_vec());
    let macro_slots_ok = p.slots_ok(&app.try_state::<Handle>().map_or_else(String::new, |d| watch::driver_id(&d.snapshot())));
    PrefsView {
        tray_shows: p.tray_shows,
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        osd: p.osd,
        osd_sound: p.osd_sound,
        sound_master: p.sound_master,
        osd_volume: p.osd_volume.min(100),
        auto_update: p.auto_update,
        update_popup: p.update_popup,
        update_every_h: if update::INTERVALS_H.contains(&p.update_every_h) { p.update_every_h } else { 1 },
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
        ac_badge_pos: p.ac_badge_pos.clone(),
        ac_badge_at: indicator::spot_now(),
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
        macros,
        macro_slots_ok,
        pc_macros: p.pc_macros,
    }
}

/// A page in the default browser; false = Windows could not open it. Only for addresses made in here, never one the
/// window asks for. Its commands are not async on purpose: ShellExecute wants the main thread, where COM is already set up.
fn open_page(url: &str) -> bool {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, url) = (w("open"), w(url));
    let null = std::ptr::null();
    let code = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), url.as_ptr(), null, null, SW_SHOWNORMAL) } as isize;
    code > 32 // 32 and below are errors
}

/// The Donate button in the title bar: the donation page.
#[tauri::command]
pub fn open_donate() -> Result<(), String> {
    if open_page("https://wispmouse.rafliras.site/donate/") { Ok(()) } else { Err("Browser tidak bisa dibuka. Buka wispmouse.rafliras.site/donate sendiri, ya.".into()) }
}

/// "1.0.12", nothing else: it goes into an address.
fn is_version(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Back to an older version: opens its download page on GitHub and gets ready for its installer.
///
/// - `auto_update` goes off, or the next start would put the newer version back.
/// - That installer removes the newer version first unless told otherwise, and with it the entry that starts Wispmouse
///   with Windows. Every version sets that entry when `autostart_initialized` is false, so the older one does it again.
///
/// The settings stay: every version can read this one's prefs.json (what it does not know, it leaves out).
#[tauri::command]
pub fn open_old_version(app: AppHandle, version: String) -> Result<PrefsView, String> {
    if !is_version(&version) {
        return Err("Versi itu tidak dikenal.".into());
    }
    if !open_page(&format!("https://github.com/raflirasss/WispMouse/releases/tag/v{version}")) {
        return Err("Browser tidak bisa dibuka. Cari Wispmouse di GitHub, lalu buka Releases.".into());
    }
    let starts = app.autolaunch().is_enabled().unwrap_or(false);
    app.state::<Store>().update(|p| {
        p.auto_update = false;
        if starts {
            p.autostart_initialized = false;
        }
    });
    update::prefs_changed(&app);
    Ok(prefs_view(&app))
}

/// On/off switches for the extra features: "saver", "remind" or "stats".
#[tauri::command]
pub fn set_feature(app: AppHandle, which: String, enabled: bool) -> Result<PrefsView, String> {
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
pub fn set_remind_at(app: AppHandle, minutes: u16) -> Result<PrefsView, String> {
    if minutes >= 24 * 60 {
        return Err("jam tidak valid".into());
    }
    app.state::<Store>().update(|p| p.remind_at = minutes);
    Ok(prefs_view(&app))
}

pub fn prefs_changed(app: &AppHandle) -> PrefsView {
    tray::refresh(app, &app.state::<Handle>().snapshot());
    prefs_view(app)
}

#[tauri::command]
pub fn get_prefs(app: AppHandle) -> PrefsView {
    prefs_view(&app)
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<PrefsView, String> {
    let al = app.autolaunch();
    if enabled { al.enable() } else { al.disable() }.map_err(|e| e.to_string())?;
    app.state::<Store>().update(|p| p.autostart_initialized = true); // chosen by the user, also after `open_old_version`
    Ok(prefs_changed(&app))
}

#[tauri::command]
pub fn set_tray_shows(app: AppHandle, value: TrayShows) -> PrefsView {
    app.state::<Store>().update(|p| p.tray_shows = value);
    prefs_changed(&app)
}

/// The window's language choice, so the tray menu and popups follow it.
#[tauri::command]
pub fn set_lang(app: AppHandle, lang: String) {
    let lang = if lang == "en" { "en" } else { "id" };
    app.state::<Store>().update(|p| p.lang = lang.into());
    i18n::set(lang);
    tray::refresh(&app, &app.state::<Handle>().snapshot());
}

/// Settings > Update, all at once. A new interval takes effect right away.
#[derive(Deserialize)]
pub struct UpdatePrefs {
    auto_update: bool,
    update_popup: bool,
    update_every_h: u8,
}

#[tauri::command]
pub fn set_update_prefs(app: AppHandle, cfg: UpdatePrefs) -> Result<PrefsView, String> {
    if !update::INTERVALS_H.contains(&cfg.update_every_h) {
        return Err("interval update tidak valid".into());
    }
    app.state::<Store>().update(|p| {
        p.auto_update = cfg.auto_update;
        p.update_popup = cfg.update_popup;
        p.update_every_h = cfg.update_every_h;
    });
    update::prefs_changed(&app);
    Ok(prefs_view(&app))
}

#[cfg(test)]
mod tests {
    use super::is_version;

    #[test]
    fn only_a_version_goes_into_the_address() {
        assert!(is_version("1.0.0") && is_version("1.0.13"));
        for bad in ["", "1.0", "1.0.0.1", "1..0", "v1.0.0", "1.0.0/../..", "1.0.0-beta", "1.0.12345", "+1.0.0", " 1.0.0"] {
            assert!(!is_version(bad), "{bad:?}");
        }
    }
}
