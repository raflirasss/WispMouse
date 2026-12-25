//! The connected mouse: its state, settings, buttons, lights and profiles.

use serde::Serialize;
use tauri::{AppHandle, Manager};

use super::macros::{ready_macros, Consent};
use super::{blocking, Dev};
use crate::device::{self, Cmd, Handle};
use crate::prefs::Store;
use crate::protocol::{self, Button, Light, Settings};
use crate::{driver, history, watch};

#[tauri::command]
pub fn get_state(dev: Dev) -> device::State {
    dev.snapshot()
}

#[tauri::command]
pub async fn refresh(dev: Dev<'_>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call(Cmd::Refresh)).await
}

/// Work with another of the connected mice (`State.mice`), and remember it.
#[tauri::command]
pub async fn use_mouse(app: AppHandle, id: String) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        // a per-app preset is on the mouse in use: its own setup goes back first. The game is not in front any more, so
        // watch/rules.rs does that by itself in a few seconds; a mouse that does not answer cannot take it and is not waited for.
        let started = std::time::Instant::now();
        loop {
            let (p, st) = (app.state::<Store>().get(), dev.snapshot());
            if p.rule_restore.is_none() {
                break;
            }
            if !(st.connected && st.responding) || started.elapsed().as_secs() >= 10 {
                // with one driver for both mice it could end up on the other one
                let to = st.mice.iter().find(|m| m.id == id);
                if to.is_some_and(|m| m.driver == p.rule_restore_driver) {
                    return Err("Preset aplikasi masih terpasang di mouse ini. Nyalakan mouse-nya sebentar, lalu coba lagi.".into());
                }
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let st = dev.call(move |r| Cmd::UseMouse(id, r))?;
        if let Some(c) = st.choice() {
            app.state::<Store>().update(|p| p.mouse = Some(c));
        }
        Ok(st)
    })
    .await
}

/// The window came to the front, or its mouse list was opened: look again which mice are connected (`State.mice` follows).
#[tauri::command]
pub fn find_mice(dev: Dev, opened: bool) {
    dev.send(Cmd::FindMice(opened));
}

/// "Simpan permanen di mouse" (caps `save_permanent`): only from that button.
/// `settings` (with `base`, what the edit started from): the window's edit, for caps `stages_on_save`. `draft`: buttons,
/// G-Shift, profile name, lights and enabled profiles, for caps `buttons_on_save`; the macros come from the app's own store.
#[tauri::command]
pub async fn save_to_mouse(app: AppHandle, settings: Option<Settings>, base: Option<Settings>, draft: Option<driver::Draft>) -> Result<device::State, String> {
    let h = app.state::<Handle>().inner().clone();
    let draft = draft.map(|mut d| {
        if let Some(c) = h.snapshot().caps {
            d.macros = app.state::<Store>().get().macros_of(c.id).to_vec();
        }
        Box::new(d)
    });
    // flash writes with their read-backs, and restores when one fails, take far longer than a setting
    blocking(move || h.call_for(device::CALL * 8, |r| Cmd::SaveToMouse(settings, base, draft, r))).await
}

/// `base`: the settings the window's edit started from, so that only the edited fields are written.
#[tauri::command]
pub async fn apply_settings(dev: Dev<'_>, settings: Settings, base: Option<Settings>, profile: Option<u8>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call_on(profile, device::CALL, move |r| Cmd::ApplySettings(settings, base, r))).await
}

/// `base`: as in `apply_settings`.
#[tauri::command]
pub async fn apply_buttons(app: AppHandle, mut buttons: [Button; 8], base: Option<[Button; 8]>, profile: Option<u8>, confirmed: Option<bool>) -> Result<device::State, String> {
    blocking(move || {
        ready_macros(&app, profile, &mut buttons, Consent::asked(confirmed))?;
        app.state::<Handle>().call_on(profile, device::CALL, move |r| Cmd::ApplyButtons(buttons, base, r))
    })
    .await
}

/// DPI light of the mouse; a null field stays as it is.
#[tauri::command]
pub async fn apply_light(dev: Dev<'_>, light: Light, base: Option<Light>, profile: Option<u8>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call_on(profile, device::CALL, move |r| Cmd::ApplyLight(light, base, r))).await
}

/// The picture on the mouse's own screen (caps `screen`), as `Driver::screen` describes it.
#[tauri::command]
pub async fn mouse_screen(dev: Dev<'_>) -> Result<Vec<u8>, String> {
    let h = dev.inner().clone();
    blocking(move || h.screen()).await
}

#[tauri::command]
pub async fn set_mouse_screen(dev: Dev<'_>, picture: Vec<u8>, profile: Option<u8>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call_on(profile, device::CALL, move |r| Cmd::SetScreen(picture, r))).await
}

/// Switch the mouse to onboard profile 1..n; everything is read again. `confirmed`: the user agreed to lose what is not
/// saved in the profile in use, or that switching may write over the other profile's settings.
#[tauri::command]
pub async fn set_profile(dev: Dev<'_>, profile: u8, confirmed: Option<bool>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    let st = h.snapshot();
    if !profile_switch_ok(st.caps.as_ref(), st.profile, profile, confirmed == Some(true)) {
        return Err("Pindah profil di mouse ini mungkin menimpa setting profil tujuan. Setujui dulu.".into());
    }
    if st.unsaved && confirmed != Some(true) {
        return Err("Ada perubahan yang belum disimpan permanen di mouse. Kalau pindah profil sekarang, perubahannya hilang. Setujui dulu.".into());
    }
    blocking(move || h.call(move |r| Cmd::SetProfile(profile, r))).await
}

pub(super) fn profile_switch_ok(c: Option<&driver::Caps>, now: Option<u8>, to: u8, confirmed: bool) -> bool {
    confirmed || now == Some(to) || !c.is_some_and(|c| c.onboard.profile_may_overwrite)
}

#[derive(Serialize)]
struct Profile<'a> {
    format: &'a str,
    version: u8,
    model: Option<String>,
    /// Caps id: buttons and light only fit the same mouse model.
    driver: String,
    settings: Settings,
    /// `settings.rate_idx` in Hz: the index alone depends on the driver's rate list.
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_hz: Option<u16>,
    buttons: [Button; 8],
    #[serde(skip_serializing_if = "Option::is_none")]
    light: Option<Light>,
}

#[tauri::command]
pub fn export_profile(app: AppHandle, dev: Dev) -> Result<String, String> {
    let st = dev.snapshot();
    let driver = watch::driver_id(&st);
    let model = st.firmware.as_ref().map(|_| st.model_name().to_string());
    let rate_hz = st.rate_hz();
    let (Some(settings), Some(buttons)) = (st.settings, st.buttons) else {
        return Err("Belum ada data dari mouse untuk diekspor.".into());
    };
    let profile = Profile {
        format: "wispmouse-profile",
        // 1 could hold a stand-in button table of a mouse whose buttons were not read; up to 2 `rate_hz` could be wrong for
        // the same mouse (`driver::StoredHz`)
        version: 3,
        model,
        rate_hz,
        driver,
        settings,
        buttons,
        light: st.light,
    };
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let path = dir.join(format!("wispmouse-profile-{}.json", history::now()));
    let json = serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("gagal menyimpan: {e}"))?;
    Ok(path.display().to_string())
}

/// Mice Wispmouse has a driver for (shown before a mouse is connected).
#[tauri::command]
pub fn supported_mice() -> Vec<driver::Supported> {
    driver::supported()
}

/// The connected mouse supports `what` (macros, onboard autoclicker, reset use the Spirit codec in protocol.rs,
/// so they are only allowed for a driver whose caps say so).
pub fn need(dev: &Handle, has: fn(&driver::Caps) -> bool) -> Result<(), String> {
    match dev.snapshot().caps {
        Some(c) if has(&c) => Ok(()),
        Some(_) => Err("Fitur ini tidak didukung mouse ini.".into()),
        None => Err("Mouse tidak terhubung.".into()),
    }
}

/// Mouse back to factory settings and buttons, with the proven setting / button writes (NOT a firmware
/// factory-reset command, which stays forbidden). The current setup goes into the settings history first,
/// so "Restore" brings it back. Macros stay in the mouse, only unbound; the onboard autoclicker is unbound too.
#[tauri::command]
pub async fn reset_mouse(app: AppHandle) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.reset)?;
        let snap = dev.snapshot();
        if snap.settings.is_none() || snap.buttons.is_none() {
            return Err("Belum ada data dari mouse.".into());
        }
        // one command, so one history entry: the worker records what the mouse had before it (Event::Wrote). Two
        // commands also stored the in-between state (factory settings with the old buttons).
        let st = dev.call(move |r| Cmd::ApplyAll(protocol::DEFAULT_SETTINGS, protocol::DEFAULT_BUTTONS, None, Some(r)))?;
        app.state::<Store>().update(|p| p.onboard = None);
        Ok(st)
    })
    .await
}
