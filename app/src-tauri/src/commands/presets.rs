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
