//! Presets and per-app rules.

use tauri::{AppHandle, Manager};

use super::blocking;
use super::settings::{prefs_changed, prefs_view, PrefsView};
use crate::device::{self, Handle};
use crate::prefs::{AppRule, Preset, Store};
use crate::{driver, watch, winutil};

/// Delete every preset and per-app rule.
#[tauri::command]
pub fn delete_presets(app: AppHandle) -> PrefsView {
    app.state::<Store>().update(|p| {
        p.presets.clear();
        p.rules.clear();
    });
    prefs_changed(&app)
}

/// Save what the mouse has now as a preset (replaces one with the same name).
#[tauri::command]
pub fn save_preset(app: AppHandle, name: String) -> Result<PrefsView, String> {
    let name = name.trim().to_string();
    if name.is_empty() || name.chars().count() > 32 {
        return Err("Nama preset 1–32 karakter.".into());
    }
    let st = app.state::<Handle>().snapshot();
    let driver = watch::driver_id(&st);
    let rate_hz = st.rate_hz();
    let light = st.light;
    let (Some(settings), Some(buttons)) = (st.settings, st.buttons) else {
        return Err("Belum ada data dari mouse.".into());
    };
    app.state::<Store>().update(|p| {
        let buttons = driver::stored_buttons(st.caps.as_ref().is_some_and(|c| c.buttons), buttons);
        let preset = Preset { name: name.clone(), settings, buttons, driver, light, own_buttons: true, rate_hz, own_rate: true };
        match p.presets.iter_mut().find(|x| x.name == name) {
            Some(x) => *x = preset,
            None => p.presets.push(preset),
        }
    });
    Ok(prefs_changed(&app))
}

/// A preset from a code a friend sent (the window unpacks it, app/src/pages/presetcode.ts). Only stored here: putting it
/// on a mouse goes through the same checks as every preset. Never replaces one that is there.
#[tauri::command]
pub fn add_preset(app: AppHandle, preset: serde_json::Value) -> Result<PrefsView, String> {
    let preset = from_code(preset)?;
    let store = app.state::<Store>();
    if store.get().presets.iter().any(|x| x.name == preset.name) {
        return Err("Sudah ada preset dengan nama itu.".into());
    }
    store.update(|p| p.presets.push(preset));
    Ok(prefs_changed(&app))
}

/// What the types allow but no mouse has is refused; values this mouse does not take are found when it is applied.
fn from_code(v: serde_json::Value) -> Result<Preset, String> {
    let bad = || "Kode preset ini tidak lengkap atau rusak.".to_string();
    let mut p: Preset = serde_json::from_value(v).map_err(|_| bad())?;
    p.name = p.name.trim().into();
    let s = &p.settings;
    let ok = (1..=32).contains(&p.name.chars().count())
        && !p.name.chars().any(char::is_control)
        && (1..=s.dpi.len()).contains(&(s.dpi_count as usize))
        && s.active_stage <= s.dpi_count
        && s.extras.len() <= 64
        && s.extras.keys().all(|k| k.len() <= 40)
        && p.light.as_ref().is_none_or(|l| l.colors.len() <= s.dpi.len());
    // a macro button points at a slot of the friend's own macros: here it would be another macro, or none
    if !ok || p.buttons.iter().any(|b| b[0] == 0x70) {
        return Err(bad());
    }
    if driver::caps_of(&p.driver).is_none() {
        return Err("Preset ini dari mouse yang belum dikenal versi ini. Update Wispmouse dulu, lalu tempel lagi.".into());
    }
    Ok(p)
}

#[tauri::command]
pub fn delete_preset(app: AppHandle, name: String) -> PrefsView {
    app.state::<Store>().update(|p| {
        p.presets.retain(|x| x.name != name);
        p.rules.retain(|r| r.preset != name);
    });
    prefs_changed(&app)
}

#[tauri::command]
pub async fn apply_preset(app: AppHandle, name: String) -> Result<device::State, String> {
    blocking(move || {
        let p = watch::find_preset(&app, &name).ok_or("Preset tidak ditemukan.")?;
        watch::apply_preset(&app, &p)
    })
    .await
}

#[tauri::command]
pub fn set_rules(app: AppHandle, rules: Vec<AppRule>) -> PrefsView {
    let rules = rules
        .into_iter()
        .map(|r| AppRule { exe: r.exe.trim().to_string(), preset: r.preset })
        .filter(|r| !r.exe.is_empty())
        .collect();
    app.state::<Store>().update(|p| p.rules = rules);
    prefs_view(&app)
}

#[tauri::command]
pub fn open_apps() -> Vec<String> {
    winutil::open_apps()
}

#[cfg(test)]
mod tests {
    use super::from_code;
    use serde_json::{json, Value};

    fn code(change: impl FnOnce(&mut Value)) -> Value {
        let mut v = json!({
            "name": " Gaming ", "driver": "spirit", "own_buttons": true, "own_rate": true, "rate_hz": 1000,
            "settings": { "rate_idx": 4, "dpi_count": 3, "active_stage": 2, "dpi": [400, 800, 1600], "scroll_reversed": false, "debounce_ms": 4 },
            "buttons": [[32, 1, 0, 0], [32, 2, 0, 0], [192, 255, 255, 255], [32, 8, 0, 0], [32, 16, 0, 0], [33, 85, 0, 0], [33, 56, 1, 0], [33, 56, 255, 0]],
        });
        change(&mut v);
        v
    }

    #[test]
    fn a_shared_preset_is_checked_before_it_is_kept() {
        let p = from_code(code(|_| ())).unwrap();
        assert_eq!((p.name.as_str(), p.settings.dpi[2], p.stored_hz().unwrap().hz), ("Gaming", 1600, 1000));
        type Change = fn(&mut Value);
        let bad: [Change; 11] = [
            |v| v["name"] = json!("  "),
            |v| v["name"] = json!("x".repeat(33)),
            |v| v["name"] = json!("a\nb"),
            |v| v["settings"]["dpi_count"] = json!(9),
            |v| v["settings"]["dpi_count"] = json!(0),
            |v| v["settings"]["active_stage"] = json!(4),
            |v| v["settings"]["dpi"][0] = json!(70000),
            |v| v["buttons"][3] = json!([112, 0, 1, 0]), // a macro
            |v| v["buttons"] = json!([]),
            |v| v["light"] = json!({ "colors": vec!["#ffffff"; 9] }),
            |v| v["settings"] = Value::Null,
        ];
        for (i, change) in bad.into_iter().enumerate() {
            assert!(from_code(code(change)).is_err(), "{i}");
        }
        assert!(from_code(code(|v| v["driver"] = json!("mouse-of-2030"))).unwrap_err().contains("Update Wispmouse"));
    }
}
