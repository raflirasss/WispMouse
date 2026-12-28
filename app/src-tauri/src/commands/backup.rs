//! App settings as a whole: reset, export and import.

use std::sync::Arc;

use tauri::{AppHandle, Manager};

use super::settings::{prefs_changed, PrefsView};
use super::AutoCfg;
use crate::device::Handle;
use crate::history::{self, History};
use crate::prefs::{self, Store};
use crate::{i18n, indicator, osd, pcmacro, sound, stats, tray, undo, update};

/// App settings back to default (popups, notifications, sounds, saver, reminder, ...). Keeps presets, app rules,
/// the macros and what the mouse holds.
#[tauri::command]
pub fn reset_app(app: AppHandle) -> PrefsView {
    let d = prefs::Prefs::default();
    app.state::<Store>().update(|p| {
        let keep = std::mem::take(p);
        *p = prefs::Prefs {
            presets: keep.presets,
            rules: keep.rules,
            macros: keep.macros,
            macros_by: keep.macros_by,
            macro_slots_ok: keep.macro_slots_ok,
            onboard: keep.onboard,
            pc_macros: pcmacro::Config { enabled: false, ..keep.pc_macros },
            saver_restore: keep.saver_restore,
            saver_restores: keep.saver_restores,
            mouse: keep.mouse,
            rule_restore: keep.rule_restore,
            rule_restore_driver: keep.rule_restore_driver,
            rule_restore_light: keep.rule_restore_light,
            rule_restore_profile: keep.rule_restore_profile,
            rule_restore_own: keep.rule_restore_own,
            rule_restore_hz: keep.rule_restore_hz,
            rule_restore_own_rate: keep.rule_restore_own_rate,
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
    sound::set_enabled(p.sound_master && p.osd_sound);
    sound::set_volume(p.osd_volume);
    update::prefs_changed(app);
    osd::configure(&p.osd_pos, &p.osd_time, &p.osd_style, p.osd_opacity);
    osd::set_look(p.osd_look.as_ref());
    indicator::configure(p.ac_indicator, &p.ac_badge_pos);
    stats::set_enabled(p.stats);
    i18n::set(&p.lang);
    *app.state::<AutoCfg>().lock().unwrap() = p.autoclick.clone();
    pcmacro::configure(p.pc_macros.clone());
    app.state::<undo::Undo>().set_keep(p.undo_keep as usize);
}

/// Prefs that describe this PC / this mouse, not the user's taste: never exported or imported.
const LOCAL_PREFS: [&str; 16] = [
    "macros",
    "macros_by",
    "macro_slots_ok",
    "onboard",
    "saver_restore",
    "saver_restores",
    "mouse",
    "rule_restore",
    "rule_restore_driver",
    "rule_restore_light",
    "rule_restore_profile",
    "rule_restore_own",
    "rule_restore_hz",
    "rule_restore_own_rate",
    "autostart_initialized",
    "weekly_shown",
];

/// Settings > App > back up: app settings (popups, notifications, presets, app rules, autoclicker, ...) plus the
/// window's own look & sound settings, to a JSON file in Downloads. Not the mouse (that is "Export" on the Mouse tab).
#[tauri::command]
pub fn export_app_settings(app: AppHandle, window: serde_json::Value) -> Result<String, String> {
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
pub fn import_app_settings(app: AppHandle, json: String) -> Result<serde_json::Value, String> {
    let file: serde_json::Value = serde_json::from_str(&json).map_err(|_| "File bukan JSON yang valid.".to_string())?;
    if file["format"] != "wispmouse-app" && file["format"] != "spirit-tray-app" {
        // backups made before the rename still load
        return Err("Bukan file pengaturan app Wispmouse.".into());
    }
    let Some(incoming) = file["prefs"].as_object() else { return Err("Bukan file pengaturan app Wispmouse.".into()) };
    let new = imported_prefs(&app.state::<Store>().get(), incoming)?;
    app.state::<Store>().update(|p| *p = new);
    apply_prefs_runtime(&app);
    tray::refresh(&app, &app.state::<Handle>().snapshot());
    Ok(file["window"].clone())
}

/// `now` with the app settings of a file from export_app_settings in it. What an older file does not have stays as it is.
fn imported_prefs(now: &prefs::Prefs, incoming: &serde_json::Map<String, serde_json::Value>) -> Result<prefs::Prefs, String> {
    let mut merged = serde_json::to_value(now).map_err(|e| e.to_string())?;
    let o = merged.as_object_mut().ok_or("prefs")?;
    for (k, v) in incoming {
        if !LOCAL_PREFS.contains(&k.as_str()) && o.contains_key(k) {
            o.insert(k.clone(), v.clone());
        }
    }
    let mut new: prefs::Prefs = serde_json::from_value(merged).map_err(|_| "Isi file pengaturan app tidak valid.".to_string())?;
    new.update_loaded();
    new.autoclick.validate()?;
    new.pc_macros.validate()?;
    let [hi, lo] = new.low_at;
    let ok = (5..=50).contains(&hi)
        && (lo == 0 || (1..hi).contains(&lo))
        && (50..=100).contains(&new.full_at)
        && (1..=8).contains(&new.unplug_after_h)
        && (osd::POSITIONS.contains(&new.osd_pos.as_str()) || new.osd_pos == "corner")
        && osd::POSITIONS.contains(&new.ac_badge_pos.as_str())
        && ["short", "normal", "long"].contains(&new.osd_time.as_str())
        && ["id", "en"].contains(&new.lang.as_str());
    if ok { Ok(new) } else { Err("Isi file pengaturan app tidak valid.".into()) }
}

/// Forget the click / distance counts and the battery history (local files only).
#[tauri::command]
pub fn clear_data(app: AppHandle) {
    app.state::<Arc<stats::Stats>>().clear();
    app.state::<History>().clear();
}

#[cfg(test)]
mod import_tests {
    use super::*;
    use crate::autoclick;
    use serde_json::json;

    fn import(now: &prefs::Prefs, file: serde_json::Value) -> Result<prefs::Prefs, String> {
        imported_prefs(now, file.as_object().unwrap())
    }

    /// The autoclicker and badge as 1.0.12 wrote them, opened as prefs.json and imported from an export.
    #[test]
    fn autoclicker_settings_of_1_0_12() {
        let old = json!({
            "ac_indicator": false,
            "osd_pos": "top-right",
            "autoclick": { "enabled": true, "hotkey": 5, "hold": true, "interval_ms": 700, "jitter_ms": 3, "button": 1, "double": true, "repeat": 9, "fixed": [40, -7] },
        });
        let opened: prefs::Prefs = serde_json::from_value(old.clone()).unwrap();
        // imported over settings that already use what is new
        let mut now = prefs::Prefs { ac_badge_pos: "bottom".into(), ..Default::default() };
        now.autoclick = autoclick::Config { cps: 50.0, press_ms: 80, advanced: Some(true), keep: true, key: 0x45, ..Default::default() };
        let imported = import(&now, old).unwrap();
        for (p, badge) in [(&opened, "top-right"), (&imported, "bottom")] {
            let c = &p.autoclick;
            assert!(!p.ac_indicator && p.ac_badge_pos == badge);
            assert!(c.enabled && c.hold && c.hotkey == 5 && c.validate().is_ok());
            let plan = c.plan();
            assert_eq!((plan.period.as_millis(), plan.press.as_millis(), plan.button, plan.jitter_ms, plan.repeat), (700, 0, 1, 3, 9));
            assert_eq!((plan.points[0].x, plan.points[0].y, plan.double, plan.keep, plan.key), (40, -7, true, false, 0));
        }
    }

    #[test]
    fn an_export_comes_back_the_same() {
        let mut p = prefs::Prefs { ac_badge_pos: "bottom-left".into(), ..Default::default() };
        p.autoclick = autoclick::Config { cps: 12.5, press_ms: 30, advanced: Some(true), points: vec![autoclick::Point { x: 1, y: 2, wait_ms: 300 }], limit_s: 60, delay_s: 2, ..Default::default() };
        let back = import(&prefs::Prefs::default(), serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!((back.autoclick, back.ac_badge_pos.as_str()), (p.autoclick, "bottom-left"));
        // the macros of this PC go along, unlike those of a mouse
        let events = crate::protocol::autoclick_macro(1, 20);
        let m = pcmacro::PcMacro { name: "a".into(), events, hotkey: 5, mode: 2, count: 1 };
        let p = prefs::Prefs { pc_macros: pcmacro::Config { enabled: true, list: vec![None, Some(m)] }, ..Default::default() };
        let file = serde_json::to_value(&p).unwrap();
        assert_eq!(import(&prefs::Prefs::default(), file.clone()).unwrap().pc_macros, p.pc_macros);
        // a file from before there were any leaves them alone
        assert_eq!(import(&p, json!({ "osd": false })).unwrap().pc_macros, p.pc_macros);
        let mut bad = file;
        bad["pc_macros"]["list"][1]["hotkey"] = json!(1);
        assert!(import(&prefs::Prefs::default(), bad).is_err());
    }

    #[test]
    fn a_broken_file_changes_nothing() {
        let now = prefs::Prefs::default();
        for bad in [json!({ "ac_badge_pos": "middle" }), json!({ "autoclick": { "cps": 5000 } }), json!({ "autoclick": { "press_ms": -1 } }), json!({ "autoclick": 3 })] {
            assert!(import(&now, bad.clone()).is_err(), "{bad}");
        }
    }
}
