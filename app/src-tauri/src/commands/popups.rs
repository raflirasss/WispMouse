//! Popups on the screen: look, sound, notifications and samples.

use serde::Deserialize;
use tauri::{AppHandle, Manager};

use super::settings::{prefs_changed, prefs_view, PrefsView};
use crate::device::Handle;
use crate::history::History;
use crate::prefs::Store;
use crate::{i18n, osd, sound, tray, watch};

#[tauri::command]
pub fn set_osd(app: AppHandle, enabled: bool) -> PrefsView {
    app.state::<Store>().update(|p| p.osd = enabled);
    if enabled {
        osd::show(osd::Msg::new(osd::Kind::Info, i18n::t("Popup info"), i18n::t("Aktif")));
    }
    prefs_view(&app)
}

/// Popup sounds on/off. Turning them on plays a sample (DPI popup with its sound).
#[tauri::command]
pub fn set_osd_sound(app: AppHandle, enabled: bool) -> PrefsView {
    app.state::<Store>().update(|p| p.osd_sound = enabled);
    let master = app.state::<Store>().get().sound_master;
    sound::set_enabled(master && enabled);
    if enabled {
        osd::show(osd::Msg::new(osd::Kind::Dpi, format!("{} · Stage 3", i18n::t("Contoh")), "1600 DPI").meter(osd::Meter::Stages(3, 6)));
    }
    prefs_view(&app)
}

/// Main switch for all Wispmouse sound. Off closes the audio stream (no popup sounds, no keep-awake tone) and leaves
/// `osd_sound` as it is, so switching back on restores the popup sounds as they were.
#[tauri::command]
pub fn set_sound_master(app: AppHandle, enabled: bool) -> PrefsView {
    app.state::<Store>().update(|p| p.sound_master = enabled);
    let p = app.state::<Store>().get();
    sound::set_enabled(p.sound_master && p.osd_sound);
    prefs_changed(&app)
}

/// Popup sound volume, 0..=100 % (the slider under the sound switch). Plays nothing; call `test_osd_sound` to hear it.
#[tauri::command]
pub fn set_osd_volume(app: AppHandle, volume: u8) -> Result<PrefsView, String> {
    if volume > 100 {
        return Err("volume 0–100".into());
    }
    app.state::<Store>().update(|p| p.osd_volume = volume);
    sound::set_volume(volume);
    Ok(prefs_view(&app))
}

/// The popup follows the window's theme: its colours, already resolved for the current mode, are saved and used by
/// every popup from now on (also after a restart, before the window is open).
#[tauri::command]
pub fn set_osd_look(app: AppHandle, look: osd::OsdLook) -> Result<(), String> {
    osd::check_look(&look)?;
    if app.state::<Store>().get().osd_look.as_ref() != Some(&look) {
        app.state::<Store>().update(|p| p.osd_look = Some(look.clone()));
    }
    osd::set_look(Some(&look));
    Ok(())
}

/// Play one popup sound (no popup) at the current volume, e.g. after the volume slider is let go.
#[tauri::command]
pub fn test_osd_sound() {
    sound::play_sample();
}

/// Notification settings (Settings > Notifications), all at once.
#[derive(Deserialize)]
pub struct NotifyCfg {
    low_at: [u8; 2],
    full_at: u8,
    crit_repeat: u8,
    osd_charge: bool,
    osd_link: bool,
    osd_pos: String,
    osd_time: String,
    osd_style: String,
    osd_opacity: u8,
    unplug_remind: bool,
    unplug_after_h: u8,
    weekly: bool,
}

fn sample_low(pct: u8) -> osd::Msg {
    use i18n::t;
    osd::Msg::new(osd::Kind::Warn, format!("{} · {}", t("Baterai lemah"), t("segera isi daya")), format!("{pct}%")).meter(osd::Meter::Battery(pct))
}

#[tauri::command]
pub fn set_notify_cfg(app: AppHandle, cfg: NotifyCfg) -> Result<PrefsView, String> {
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
        p.unplug_remind = cfg.unplug_remind;
        p.unplug_after_h = cfg.unplug_after_h;
        p.weekly = cfg.weekly;
    });
    osd::configure(&cfg.osd_pos, &cfg.osd_time, &cfg.osd_style, cfg.osd_opacity);
    if moved {
        // show where / how long / how it looks now
        osd::show(osd::Msg::new(osd::Kind::Dpi, format!("{} · Stage 3", i18n::t("Contoh")), "1600 DPI").meter(osd::Meter::Stages(3, 6)));
    }
    Ok(prefs_view(&app))
}

/// Show one sample popup of a kind (the "Try" buttons in Settings).
#[tauri::command]
pub fn preview_popup(app: AppHandle, kind: String) {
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
pub fn set_notify(app: AppHandle, which: String, enabled: bool) -> Result<PrefsView, String> {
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

/// The extra line of the "detail" popup style: what the main line does not say.
pub fn popup_detail(app: &AppHandle, m: &osd::Msg) -> Option<String> {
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
        (osd::Kind::Link(true), _) => st.firmware.as_ref().map(|_| st.model_name().to_string()),
        _ => None,
    }
}
