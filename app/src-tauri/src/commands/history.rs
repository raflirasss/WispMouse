//! Settings history, usage counts and battery history.

use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager};

use super::blocking;
use super::macros::unbind_unsaved;
use crate::device::{self, Cmd, Handle};
use crate::history::{self, History, Sample};
use crate::prefs::Store;
use crate::{stats, undo, watch};

#[tauri::command]
pub fn undo_list(app: AppHandle) -> Vec<undo::Snap> {
    app.state::<undo::Undo>().list()
}

/// Settings history: forget every entry (the mouse keeps its settings).
#[tauri::command]
pub fn undo_clear(app: AppHandle) -> Vec<undo::Snap> {
    app.state::<undo::Undo>().clear();
    vec![]
}

/// Settings history: keep only the newest `keep` entries (10 / 20 / 30 / 50); older ones go now.
#[tauri::command]
pub fn set_undo_keep(app: AppHandle, keep: u8) -> Result<Vec<undo::Snap>, String> {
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
pub async fn undo_restore(app: AppHandle, index: usize) -> Result<device::State, String> {
    blocking(move || {
        let mut snap = app.state::<undo::Undo>().get(index).ok_or("Riwayat tidak ditemukan.")?;
        let dev = app.state::<Handle>().inner().clone();
        // an entry from another mouse model: this mouse keeps its own extras and buttons
        let st = dev.snapshot();
        watch::fit_to_mouse(&snap.driver, snap.stored_hz(), snap.own_buttons, &st, &mut snap.settings, &mut snap.buttons, &mut snap.light)?;
        // each onboard profile has its own values: never put one profile's back into another
        if let (Some(p), true) = (snap.profile, watch::driver_id(&st) == snap.driver && st.profile != snap.profile) {
            return Err(format!("Riwayat ini dari profil {p}. Pindah ke profil {p} dulu."));
        }
        if unbind_unsaved(&app, st.profile, &mut snap.buttons)? {
            watch::popup(&app, watch::macros_left());
        }
        dev.call_on(st.profile, device::CALL, move |r| Cmd::ApplyAll(snap.settings, snap.buttons, snap.light, Some(r)))
    })
    .await
}

#[derive(Serialize)]
pub struct Usage {
    days: Vec<stats::Day>,
    hours: Vec<stats::Hour>,
}

/// Click / distance counts per day (90 days) and per hour (31 days), for the range filter on the Stats tab.
#[tauri::command]
pub fn usage_stats(app: AppHandle) -> Usage {
    let s = app.state::<Arc<stats::Stats>>();
    Usage { days: s.days(), hours: s.hours() }
}

#[derive(Serialize)]
pub struct BatteryInfo {
    samples: Vec<Sample>,
    estimate_hours: Option<f64>,
    calib: Option<history::Calib>,
}

#[tauri::command]
pub fn battery_info(app: AppHandle) -> BatteryInfo {
    let h = app.state::<History>();
    // the chart and daily use show the connected (or last) mouse only
    let mouse = watch::driver_id(&app.state::<Handle>().snapshot());
    BatteryInfo { samples: h.since(30 * 24 * 3600, &mouse), estimate_hours: h.estimate_hours(), calib: h.calib() }
}
