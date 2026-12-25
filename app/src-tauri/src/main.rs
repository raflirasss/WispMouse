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
mod rec;
#[cfg(test)]
mod replay;
mod report;
mod stats;
mod tray;
mod undo;
mod update;
mod watch;
mod winutil;

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};

use device::{Cmd, Handle};
use history::{History, Sample};
use prefs::{AppRule, Preset, Store, TrayShows};
use protocol::{Button, Light, Settings};

/// Passed by the autostart entry: start silently in the tray.
const BACKGROUND_ARG: &str = "--background";

/// Started by Windows, not by the user: no window may show up by itself.
pub fn in_background() -> bool {
    std::env::args().any(|a| a == BACKGROUND_ARG)
}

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

/// Work with another of the connected mice (`State.mice`), and remember it.
#[tauri::command]
async fn use_mouse(app: AppHandle, id: String) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        // a per-app preset is on the mouse in use: its own setup goes back first. The game is not in front any more, so
        // watch.rs does that by itself in a few seconds; a mouse that does not answer cannot take it and is not waited for.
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
fn find_mice(dev: Dev, opened: bool) {
    dev.send(Cmd::FindMice(opened));
}

/// "Simpan permanen di mouse" (caps `save_permanent`): only from that button.
/// `settings` (with `base`, what the edit started from): the window's edit, for caps `stages_on_save`. `draft`: buttons,
/// G-Shift, profile name, lights and enabled profiles, for caps `buttons_on_save`; the macros come from the app's own store.
#[tauri::command]
async fn save_to_mouse(app: AppHandle, settings: Option<Settings>, base: Option<Settings>, draft: Option<driver::Draft>) -> Result<device::State, String> {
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
async fn apply_settings(dev: Dev<'_>, settings: Settings, base: Option<Settings>, profile: Option<u8>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call_on(profile, device::CALL, move |r| Cmd::ApplySettings(settings, base, r))).await
}

/// `base`: as in `apply_settings`.
#[tauri::command]
async fn apply_buttons(app: AppHandle, mut buttons: [Button; 8], base: Option<[Button; 8]>, profile: Option<u8>, confirmed: Option<bool>) -> Result<device::State, String> {
    blocking(move || {
        ready_macros(&app, profile, &mut buttons, Consent::asked(confirmed))?;
        app.state::<Handle>().call_on(profile, device::CALL, move |r| Cmd::ApplyButtons(buttons, base, r))
    })
    .await
}

/// DPI light of the mouse; a null field stays as it is.
#[tauri::command]
async fn apply_light(dev: Dev<'_>, light: Light, base: Option<Light>, profile: Option<u8>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    blocking(move || h.call_on(profile, device::CALL, move |r| Cmd::ApplyLight(light, base, r))).await
}

/// Switch the mouse to onboard profile 1..n; everything is read again. `confirmed`: the user agreed, on a mouse where
/// switching may write over the other profile's settings.
#[tauri::command]
async fn set_profile(dev: Dev<'_>, profile: u8, confirmed: Option<bool>) -> Result<device::State, String> {
    let h = dev.inner().clone();
    let st = h.snapshot();
    if !profile_switch_ok(st.caps.as_ref(), st.profile, profile, confirmed == Some(true)) {
        return Err("Pindah profil di mouse ini mungkin menimpa setting profil tujuan. Setujui dulu.".into());
    }
    blocking(move || h.call(move |r| Cmd::SetProfile(profile, r))).await
}

fn profile_switch_ok(c: Option<&driver::Caps>, now: Option<u8>, to: u8, confirmed: bool) -> bool {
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
fn export_profile(app: AppHandle, dev: Dev) -> Result<String, String> {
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

#[derive(Serialize, Clone)]
struct PrefsView {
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
}

fn prefs_view(app: &AppHandle) -> PrefsView {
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
const DEFAULT_ACTIONS: [Button; 8] = protocol::DEFAULT_BUTTONS;
/// Saving macros: small pieces, each read back (and the first time a copy of what the mouse had).
const MACRO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Every slot to send: the user macros, and the onboard autoclicker in slot 10 (Spirit: the mouse only takes the whole
/// pool, so saving one never wipes the other). Only a mouse with that autoclicker gives up slot 10 for it.
fn pool_slots(c: &driver::Caps, macros: &[Option<prefs::Macro>], onboard: Option<&prefs::Onboard>) -> Vec<Option<prefs::Macro>> {
    let user = if c.onboard_autoclick { ONBOARD_SLOT } else { c.onboard.macro_slots };
    let mut slots: Vec<_> = macros.iter().take(user as usize).cloned().collect();
    if let Some(o) = onboard.filter(|_| c.onboard_autoclick) {
        slots.resize(ONBOARD_SLOT as usize, None);
        slots.push(Some(prefs::Macro { name: "Autoclicker".into(), events: protocol::autoclick_macro(o.click, o.period_ms) }));
    }
    slots
}

fn upload_pool(dev: &Handle, c: &driver::Caps, profile: Option<u8>, macros: &[Option<prefs::Macro>], onboard: Option<&prefs::Onboard>) -> Result<(), String> {
    let slots = pool_slots(c, macros, onboard);
    dev.call_on(profile, MACRO_TIMEOUT, move |r| Cmd::UploadMacro(slots, vec![], r))?;
    Ok(())
}

/// Buttons bound to a macro slot that is now empty go back to their default action.
fn unbind_empty(buttons: &mut [Button; 8], slots: &[usize], filled: impl Fn(u8) -> bool) -> bool {
    let mut changed = false;
    for &i in slots {
        if buttons[i][0] == 0x70 && !filled(buttons[i][1]) {
            buttons[i] = DEFAULT_ACTIONS[i];
            changed = true;
        }
    }
    changed
}

/// Who answers for overwriting macros of a mouse that cannot show what it holds (`Onboard::macro_readable`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Consent {
    /// The window, which has not asked yet: refused, so that it can.
    Ask,
    /// The user said yes: remembered for those slots.
    Given,
    /// Preset, history, app rule: nobody to ask, so such a button stays as the mouse has it.
    Auto,
}

impl Consent {
    fn asked(confirmed: Option<bool>) -> Self {
        if confirmed == Some(true) { Consent::Given } else { Consent::Ask }
    }
}

/// Slots among `slots` whose old macro would be lost without the user having agreed. Where one save replaces the whole
/// macro memory, that is every slot.
fn unapproved(c: &driver::Caps, ok: &[u8], slots: &[u8]) -> Vec<u8> {
    if c.onboard.macro_readable || slots.is_empty() {
        return vec![];
    }
    let all: Vec<u8> = (0..c.onboard.macro_slots).collect();
    let touched = if c.onboard.macro_whole_pool { &all } else { slots };
    touched.iter().copied().filter(|s| !ok.contains(s)).collect()
}

/// Macro slots `new` plays on a button where `cur` does not.
fn newly_played(new: &[Button; 8], cur: &[Button; 8]) -> Vec<u8> {
    new.iter().zip(cur).filter(|(n, c)| n != c && n[0] == 0x70).map(|(n, _)| n[1]).collect()
}

/// Applies `how` to a button table that plays macros: the slots to remember as approved, and whether buttons were left
/// as the mouse has them (`Consent::Auto`).
fn consent(c: &driver::Caps, ok: &[u8], new: &mut [Button; 8], cur: &[Button; 8], how: Consent) -> Result<(Vec<u8>, bool), String> {
    let missing = unapproved(c, ok, &newly_played(new, cur));
    match how {
        _ if missing.is_empty() => Ok((vec![], false)),
        Consent::Given => Ok((missing, false)),
        Consent::Ask => Err(overwrite_msg(&missing)),
        Consent::Auto => {
            for (n, cur) in new.iter_mut().zip(cur) {
                if *n != *cur && n[0] == 0x70 && missing.contains(&n[1]) {
                    *n = *cur;
                }
            }
            Ok((vec![], true))
        }
    }
}

fn overwrite_msg(slots: &[u8]) -> String {
    let list: Vec<String> = slots.iter().map(|s| (s + 1).to_string()).collect();
    format!("Macro lama di slot {} tidak bisa dibaca atau dikembalikan. Setujui dulu untuk menimpanya.", list.join(", "))
}

/// Before a button table is written: consent for the macros it plays, then those macros into the mouse. True = some
/// macro buttons were left as they are because nobody agreed to overwrite their slot.
fn ready_macros(app: &AppHandle, profile: Option<u8>, buttons: &mut [Button; 8], how: Consent) -> Result<bool, String> {
    let st = app.state::<Handle>().snapshot();
    let (Some(c), Some(cur)) = (st.caps.filter(|c| c.macros), st.buttons) else { return Ok(false) };
    let ok = app.state::<Store>().get().slots_ok(c.id);
    let (approved, left) = consent(&c, &ok, buttons, &cur, how)?;
    if !approved.is_empty() {
        app.state::<Store>().update(|p| p.approve_slots(c.id, &approved));
    }
    send_macros(app, profile, buttons)?;
    Ok(left)
}

/// A button newly bound to a saved macro: put that macro in the mouse first (only written when the slot holds something
/// else). Not known is whether onboard profiles share the macro memory, so a slot is never trusted from memory.
fn send_macros(app: &AppHandle, profile: Option<u8>, buttons: &[Button; 8]) -> Result<(), String> {
    let dev = app.state::<Handle>().inner().clone();
    let st = dev.snapshot();
    let (Some(c), Some(cur)) = (st.caps.as_ref().filter(|c| c.macros && !c.onboard.macro_whole_pool), st.buttons) else { return Ok(()) };
    let p = app.state::<Store>().get();
    let slots = slots_to_send(p.macros_of(c.id), buttons, &cur);
    if slots.iter().any(|m| m.is_some()) {
        // a slot an unchanged button plays too is only replaced by saving the macros
        let keep = buttons.iter().zip(&cur).filter(|(n, c)| n == c && n[0] == 0x70).map(|(n, _)| n[1]).collect();
        dev.call_on(profile, MACRO_TIMEOUT, move |r| Cmd::UploadMacro(slots, keep, r))?;
    }
    Ok(())
}

/// The saved macros that `new` plays on a button where `cur` does not.
fn slots_to_send(saved: &[Option<prefs::Macro>], new: &[Button; 8], cur: &[Button; 8]) -> Vec<Option<prefs::Macro>> {
    let used = |s: usize| new.iter().zip(cur).any(|(n, c)| n != c && n[0] == 0x70 && n[1] as usize == s);
    saved.iter().enumerate().map(|(s, m)| m.clone().filter(|_| used(s))).collect()
}

/// unbind_empty against the macros saved now, for button tables stored earlier (history, presets,
/// per-app restore) that may point at a slot emptied since. Not for a mouse that keeps a slot until it is written
/// again: there the saved macros it plays are sent first, and the driver refuses a slot without a macro.
/// True = see `ready_macros`.
fn unbind_unsaved(app: &AppHandle, profile: Option<u8>, buttons: &mut [Button; 8]) -> Result<bool, String> {
    let st = app.state::<Handle>().snapshot();
    let left = ready_macros(app, profile, buttons, Consent::Auto)?;
    if let Some(c) = st.caps.as_ref().filter(|c| c.onboard.macro_whole_pool) {
        let p = app.state::<Store>().get();
        unbind_empty(buttons, &st.remappable(), |s| pool_has(c, p.macros_of(c.id), p.onboard.is_some(), s));
    }
    Ok(left)
}

/// Slot `s` holds a macro this app put there (slot 10 also the onboard autoclicker, on a mouse that has one).
fn pool_has(c: &driver::Caps, saved: &[Option<prefs::Macro>], autoclicker: bool, s: u8) -> bool {
    s == ONBOARD_SLOT && c.onboard_autoclick && autoclicker || saved.get(s as usize).is_some_and(|m| m.is_some())
}

/// The saved macros fit the mouse (slots, events, delays).
fn check_macros(c: &driver::Onboard, macros: &[Option<prefs::Macro>]) -> Result<(), String> {
    if macros.iter().skip(c.macro_slots as usize).any(|m| m.is_some()) {
        return Err(format!("maksimal {} macro", c.macro_slots));
    }
    for m in macros.iter().flatten() {
        if !(c.macro_min_events as usize..=c.macro_max_events as usize).contains(&m.events.len()) {
            return Err(format!("macro \"{}\" harus berisi {}–{} event", m.name, c.macro_min_events, c.macro_max_events));
        }
        if c.macro_keys_only && m.events.iter().any(|e| e.kind != protocol::MacroKind::Key) {
            return Err(format!("macro \"{}\": mouse ini hanya bisa memutar tombol keyboard", m.name));
        }
        if !m.events.iter().all(protocol::macro_event_ok) {
            return Err(format!("macro \"{}\" berisi tombol yang tidak dikenal", m.name));
        }
        if m.events.iter().any(|e| e.delay > c.macro_max_delay) {
            return Err(format!("jeda di macro \"{}\" maksimal {} ms", m.name, c.macro_max_delay));
        }
    }
    Ok(())
}

/// Slots saving `macros` writes: the filled ones, or any (so all) where the whole memory is replaced.
fn saved_slots(c: &driver::Caps, macros: &[Option<prefs::Macro>]) -> Vec<u8> {
    (0..c.onboard.macro_slots).filter(|&s| c.onboard.macro_whole_pool || macros.get(s as usize).is_some_and(|m| m.is_some())).collect()
}

/// Saves the user macro slots to the mouse. `confirmed`: the user agreed to lose the old macros of a mouse that cannot
/// show them. Buttons bound to a slot that was emptied get their default back.
#[tauri::command]
async fn save_macros(app: AppHandle, macros: Vec<Option<prefs::Macro>>, confirmed: Option<bool>) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.macros)?;
        let st = dev.snapshot();
        let profile = st.profile;
        let (Some(mut buttons), Some(c)) = (st.buttons, st.caps) else {
            return Err("Belum ada data tombol dari mouse.".into());
        };
        check_macros(&c.onboard, &macros)?;
        let old = app.state::<Store>().get();
        let onboard = old.onboard.clone().filter(|_| c.onboard_autoclick);
        let missing = unapproved(&c, &old.slots_ok(c.id), &saved_slots(&c, &macros));
        if !missing.is_empty() {
            if confirmed != Some(true) {
                return Err(overwrite_msg(&missing));
            }
            app.state::<Store>().update(|p| p.approve_slots(c.id, &missing));
        }
        upload_pool(&dev, &c, profile, &macros, onboard.as_ref())?;
        app.state::<Store>().update(|p| p.set_macros(c.id, macros.clone()));
        let has = |v: &[Option<prefs::Macro>], s: u8| v.get(s as usize).is_some_and(|m| m.is_some());
        // a slot this app never saved may hold a macro of the official app: its button stays, unless the pool was replaced
        let filled = |s: u8| {
            pool_has(&c, &macros, onboard.is_some(), s) || (!c.onboard.macro_whole_pool && !has(old.macros_of(c.id), s))
        };
        // buttons stored in the mouse's profile only change with the permanent save
        if !c.onboard.buttons_on_save && unbind_empty(&mut buttons, c.onboard.remappable, filled) {
            return dev.call_on(profile, device::CALL, move |r| Cmd::ApplyButtons(buttons, None, r));
        }
        Ok(dev.snapshot())
    })
    .await
}

/// Binds saved macro `slot` to `button`: mode 0 = play `count` times, 2 = repeat while held, 3 = until pressed again,
/// 4 = until any button (`Onboard::macro_modes`).
#[tauri::command]
async fn bind_macro(app: AppHandle, button: usize, slot: u8, mode: u8, count: u8, confirmed: Option<bool>) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.macros)?;
        let st = dev.snapshot();
        let profile = st.profile;
        let slots = st.remappable();
        let Some(c) = st.caps else { return Err("Mouse tidak terhubung.".into()) };
        let saved = app.state::<Store>().get().macros_of(c.id).get(slot as usize).is_some_and(|m| m.is_some());
        if !saved || slot >= c.onboard.macro_slots {
            return Err("Simpan macro ke mouse dulu sebelum dipasang.".into());
        }
        let action = protocol::macro_binding(slot, mode, count);
        if !slots.contains(&button) || !c.onboard.macro_modes.contains(&mode) || action[2] > c.onboard.macro_max_count {
            return Err("pengaturan tombol macro tidak valid".into());
        }
        let Some(mut buttons) = st.buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        buttons[button] = action;
        ready_macros(&app, profile, &mut buttons, Consent::asked(confirmed))?;
        dev.call_on(profile, device::CALL, move |r| Cmd::ApplyButtons(buttons, None, r))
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
        let st = dev.snapshot();
        let (Some(mut buttons), Some(c)) = (st.buttons, st.caps) else { return Err("Belum ada data tombol dari mouse.".into()) };
        let cfg = prefs::Onboard { button, click, period_ms, hold };
        upload_pool(&dev, &c, None, &app.state::<Store>().get().macros, Some(&cfg))?;
        // only one button carries the autoclicker: any other binding to slot 10 goes back to its default
        for i in protocol::REMAPPABLE {
            if buttons[i][0] == 0x70 && buttons[i][1] == ONBOARD_SLOT {
                buttons[i] = DEFAULT_ACTIONS[i];
            }
        }
        let mode = if hold { protocol::MACRO_MODE_HOLD } else { protocol::MACRO_MODE_TOGGLE };
        buttons[button] = protocol::macro_binding(ONBOARD_SLOT, mode, 1);
        let st = dev.call(move |r| Cmd::ApplyButtons(buttons, None, r))?;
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
        let st = dev.call(move |r| Cmd::ApplyButtons(buttons, None, r))?;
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
        let st = dev.call(move |r| Cmd::ApplyAll(protocol::DEFAULT_SETTINGS, protocol::DEFAULT_BUTTONS, None, Some(r)))?;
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
            macros_by: keep.macros_by,
            macro_slots_ok: keep.macro_slots_ok,
            onboard: keep.onboard,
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

/// The Donate button in the title bar: the donation page in the default browser. The address is fixed here, the window
/// can't ask for another one. Not async on purpose: ShellExecute wants the main thread, where COM is already set up.
#[tauri::command]
fn open_donate() -> Result<(), String> {
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, url) = (w("open"), w("https://wispmouse.rafliras.site/donate/"));
    let null = std::ptr::null();
    let code = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), url.as_ptr(), null, null, SW_SHOWNORMAL) } as isize;
    if code > 32 { Ok(()) } else { Err("Browser tidak bisa dibuka. Buka wispmouse.rafliras.site/donate sendiri, ya.".into()) } // 32 and below are errors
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
fn set_sound_master(app: AppHandle, enabled: bool) -> PrefsView {
    app.state::<Store>().update(|p| p.sound_master = enabled);
    let p = app.state::<Store>().get();
    sound::set_enabled(p.sound_master && p.osd_sound);
    prefs_changed(&app)
}

/// Popup sound volume, 0..=100 % (the slider under the sound switch). Plays nothing; call `test_osd_sound` to hear it.
#[tauri::command]
fn set_osd_volume(app: AppHandle, volume: u8) -> Result<PrefsView, String> {
    if volume > 100 {
        return Err("volume 0–100".into());
    }
    app.state::<Store>().update(|p| p.osd_volume = volume);
    sound::set_volume(volume);
    Ok(prefs_view(&app))
}

/// "Salin laporan": the connected mouse, what the window shows for it, every mouse-like HID device and the driver's own
/// reading, as one text without private data (report.rs). Only reads; gives a text in every state.
#[tauri::command]
async fn mouse_report(app: AppHandle, dev: Dev<'_>) -> Result<String, String> {
    let (h, version) = (dev.inner().clone(), app.package_info().version.to_string());
    blocking(move || Ok(report::gather(&h, &version))).await
}

/// The recording of a mouse report (rec.rs): in memory only; has the worker open and read the mouse again so that this is
/// in it. Works without a connected mouse too: the tries to open it are recorded then. One that already runs just goes
/// on. The window hears every change, also when it stops by itself, in the "recording" event, and every button press of
/// any mouse in "mouse-press".
#[tauri::command]
async fn record_start(app: AppHandle, dev: Dev<'_>) -> Result<rec::Status, String> {
    let h = dev.inner().clone();
    blocking(move || {
        let Some(number) = rec::start(rec::plugged) else { return Ok(rec::status()) };
        h.send(device::Cmd::Reconnect);
        let st = rec::status();
        let _ = app.emit("recording", &st);
        let a = app.clone();
        let on_press = move |p: &stats::Press| {
            rec::mark(&format!("tombol {}: {}", if p.id.is_empty() { "tanpa id" } else { &p.id }, p.what));
            let _ = a.emit("mouse-press", p);
        };
        stats::watch(number, Box::new(on_press));
        std::thread::spawn(move || {
            // of this recording alone: it may be cancelled and the next one started between two looks
            while rec::status_of(number).state == "recording" {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            stats::unwatch(number);
            // stop and cancel tell the window themselves
            let st = rec::status_of(number);
            if matches!(st.ended, Some("time" | "size")) {
                let _ = app.emit("recording", st);
            }
        });
        Ok(st)
    })
    .await
}

/// Ends the recording: the report of `mouse_report`, then what went over. The same text again until `record_cancel`.
#[tauri::command]
async fn record_stop(app: AppHandle, dev: Dev<'_>) -> Result<String, String> {
    let (h, version) = (dev.inner().clone(), app.package_info().version.to_string());
    blocking(move || {
        let running = rec::status().state == "recording";
        let text = rec::finish(|| report::gather(&h, &version)).ok_or("Tidak ada rekaman.")?;
        if running {
            let _ = app.emit("recording", rec::status());
        }
        Ok(text)
    })
    .await
}

#[tauri::command]
fn record_cancel(app: AppHandle) -> rec::Status {
    rec::cancel();
    let st = rec::status();
    let _ = app.emit("recording", &st);
    st
}

#[tauri::command]
fn record_state() -> rec::Status {
    rec::status()
}

/// Saves the text the window shows (the report, with the user's note on top) in Downloads.
#[tauri::command]
fn record_save(app: AppHandle, text: String) -> Result<String, String> {
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let path = dir.join(report::file_name());
    std::fs::write(&path, text).map_err(|e| format!("gagal menyimpan: {e}"))?;
    Ok(path.display().to_string())
}

/// The same text on the clipboard, as a file to paste in a chat.
#[tauri::command]
async fn report_copy(text: String) -> Result<(), String> {
    blocking(move || report::copy(&text, stats::window())).await
}

/// The popup follows the window's theme: its colours, already resolved for the current mode, are saved and used by
/// every popup from now on (also after a restart, before the window is open).
#[tauri::command]
fn set_osd_look(app: AppHandle, look: osd::OsdLook) -> Result<(), String> {
    osd::check_look(&look)?;
    if app.state::<Store>().get().osd_look.as_ref() != Some(&look) {
        app.state::<Store>().update(|p| p.osd_look = Some(look.clone()));
    }
    osd::set_look(Some(&look));
    Ok(())
}

/// Settings > Update, all at once. A new interval takes effect right away.
#[derive(Deserialize)]
struct UpdatePrefs {
    auto_update: bool,
    update_popup: bool,
    update_every_h: u8,
}

#[tauri::command]
fn set_update_prefs(app: AppHandle, cfg: UpdatePrefs) -> Result<PrefsView, String> {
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

/// Play one popup sound (no popup) at the current volume, e.g. after the volume slider is let go.
#[tauri::command]
fn test_osd_sound() {
    sound::play_sample();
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

/// The AUTO badge (Autoclicker tab): on or off, and its spot. Shows a sample there for a moment.
#[tauri::command]
fn set_ac_badge(app: AppHandle, enabled: bool, pos: String) -> Result<PrefsView, String> {
    if !osd::POSITIONS.contains(&pos.as_str()) {
        return Err("posisi tidak valid".into());
    }
    app.state::<Store>().update(|p| {
        p.ac_indicator = enabled;
        p.ac_badge_pos = pos.clone();
    });
    indicator::configure(enabled, &pos);
    if enabled {
        indicator::sample();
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
        (osd::Kind::Link(true), _) => st.firmware.as_ref().map(|_| st.model_name().to_string()),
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
    // `--dell-guard <pid> <marker>`: the Dell button guard (no window, tray, single instance or prefs), then quits
    if driver::dell::guard_main() {
        return;
    }
    let had_old_autostart = migrate_from_spirit_tray();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // started again while it runs: the user wants the window, Windows' own start does not
            if !args.iter().any(|a| a == BACKGROUND_ARG) {
                open_settings(app);
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![BACKGROUND_ARG])))
        .invoke_handler(tauri::generate_handler![
            get_state,
            supported_mice,
            refresh,
            use_mouse,
            find_mice,
            save_to_mouse,
            apply_settings,
            apply_buttons,
            export_profile,
            get_prefs,
            set_autostart,
            set_tray_shows,
            set_osd,
            set_osd_sound,
            set_sound_master,
            set_osd_volume,
            set_osd_look,
            mouse_report,
            record_start,
            record_stop,
            record_cancel,
            record_state,
            record_save,
            report_copy,
            test_osd_sound,
            set_notify_cfg,
            reset_mouse,
            export_app_settings,
            import_app_settings,
            open_donate,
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
            set_ac_badge,
            pick_position,
            onboard_autoclick,
            onboard_remove,
            apply_light,
            set_profile,
            save_macros,
            bind_macro,
            cursor::cursor_state,
            cursor::cursor_import,
            cursor::cursor_save,
            cursor::cursor_delete,
            cursor::cursor_apply,
            cursor::cursor_reset,
            cursor::cursor_size,
            update::update_ready,
            update::update_install,
            update::update_info,
            update::check_update,
            set_update_prefs
        ])
        .setup(move |app| {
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
            let dh = app.handle().clone();
            osd::set_detail_source(move |m| popup_detail(&dh, m));
            osd::start();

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
            tray::build(app.handle())?;

            let h = app.handle().clone();
            let observer = Mutex::new(watch::Observer::default());
            // diagnostics: SPIRIT_TRAY_LOG=<file> appends every state change as one JSON line
            let log = std::env::var_os("SPIRIT_TRAY_LOG");
            let shown = Mutex::new(String::new());
            let picked = app.state::<Store>().get().mouse;
            let dev = device::spawn(picked, move |st, ev| {
                if let Some(path) = &log {
                    use std::io::Write;
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                        let _ = writeln!(f, "{}", serde_json::to_string(st).unwrap_or_default());
                    }
                }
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
                let mut o = observer.lock().unwrap_or_else(|e| e.into_inner());
                let p = h.state::<Store>().get();
                (o.low, o.full_at) = (p.low_at, p.full_at);
                match ev {
                    device::Event::Reread => o.skip_settings(st),
                    device::Event::Switched => o.switched(st),
                    _ => {}
                }
                if let Some(msg) = o.on_state(st) {
                    watch::popup(&h, msg);
                }
                watch::saver(&h, st);
                tray::refresh(&h, st);
                let _ = h.emit("state", st);
                // another mouse: the window's macro list is that mouse's own
                let id = watch::driver_id(st);
                if std::mem::replace(&mut *shown.lock().unwrap_or_else(|e| e.into_inner()), id.clone()) != id {
                    let _ = h.emit("prefs", prefs_view(&h));
                }
                if let device::Event::DpiButton(stage) = ev {
                    let _ = h.emit("dpi-button", stage);
                }
            });
            app.manage(dev);
            update::start(app.handle().clone());
            watch::start_app_rules(app.handle().clone());
            watch::start_reminder(app.handle().clone());

            if !in_background() {
                open_settings(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build app");

    // Closing the settings window must not quit: the app lives in the tray until "Keluar".
    app.run(|app, e| match e {
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        RunEvent::Exit => {
            autoclick::quit();
            app.state::<Arc<stats::Stats>>().save()
        }
        _ => {}
    });
}

#[cfg(test)]
mod import_tests {
    use super::*;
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
    }

    #[test]
    fn a_broken_file_changes_nothing() {
        let now = prefs::Prefs::default();
        for bad in [json!({ "ac_badge_pos": "middle" }), json!({ "autoclick": { "cps": 5000 } }), json!({ "autoclick": { "press_ms": -1 } }), json!({ "autoclick": 3 })] {
            assert!(import(&now, bad.clone()).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod macro_tests {
    use super::*;
    use driver::{Caps, Onboard};

    const PLAY: fn(u8) -> Button = |slot| [0x70, slot, 1, 0];

    fn caps(readable: bool, whole: bool) -> Caps {
        let o = driver::spirit::CAPS.onboard.clone();
        Caps { id: "x", onboard_autoclick: false, onboard: Onboard { macro_slots: 10, macro_readable: readable, macro_whole_pool: whole, ..o }, ..driver::spirit::CAPS.clone() }
    }
    fn mac(name: &str) -> Option<prefs::Macro> {
        Some(prefs::Macro { name: name.into(), events: protocol::autoclick_macro(1, 20) })
    }
    fn with(slots: &[(usize, u8)]) -> [Button; 8] {
        let mut b = DEFAULT_ACTIONS;
        for &(i, s) in slots {
            b[i] = PLAY(s);
        }
        b
    }

    /// The tenth macro goes to a mouse without the onboard autoclicker; the Spirit keeps slot 10 for it.
    #[test]
    fn tenth_slot() {
        let macros: Vec<_> = (0..10).map(|i| mac(&i.to_string())).collect();
        let ac = prefs::Onboard { button: 3, click: 1, period_ms: 50, hold: true };
        let other = caps(false, true);
        let names = |v: Vec<Option<prefs::Macro>>| v.into_iter().map(|m| m.map(|m| m.name)).collect::<Vec<_>>();
        let all: Vec<_> = (0..10).map(|i| Some(i.to_string())).collect();
        assert_eq!(names(pool_slots(&other, &macros, Some(&ac))), all);
        let spirit = &driver::spirit::CAPS;
        let mut want = all.clone();
        want[9] = Some("Autoclicker".into());
        assert_eq!(names(pool_slots(spirit, &macros, Some(&ac))), want);
        assert_eq!(pool_slots(spirit, &macros, None).len(), 9);
        // a saved Spirit autoclicker does not fill slot 10 of another mouse
        assert!(pool_has(spirit, &[], true, 9) && !pool_has(&other, &[], true, 9) && pool_has(&other, &macros, false, 9));
    }

    /// Saving: asks for the filled slots, or for all where the whole memory is replaced.
    #[test]
    fn consent_when_saving() {
        let macros = vec![None, mac("a"), None, mac("b")];
        let one = caps(false, false);
        assert_eq!(unapproved(&one, &[], &saved_slots(&one, &macros)), [1, 3]);
        assert_eq!(unapproved(&one, &[1], &saved_slots(&one, &macros)), [3]);
        assert!(unapproved(&one, &[1, 3], &saved_slots(&one, &macros)).is_empty());
        let whole = caps(false, true);
        assert_eq!(unapproved(&whole, &[], &saved_slots(&whole, &[])).len(), 10);
        let readable = caps(true, false);
        assert!(unapproved(&readable, &[], &saved_slots(&readable, &macros)).is_empty());
        assert_eq!(overwrite_msg(&[1, 3]), "Macro lama di slot 2, 4 tidak bisa dibaca atau dikembalikan. Setujui dulu untuk menimpanya.");
    }

    /// Binding from the window: refused until the user agreed; then those slots are remembered.
    #[test]
    fn consent_when_binding() {
        let c = caps(false, false);
        let cur = with(&[(2, 5)]);
        let mut new = with(&[(2, 5), (3, 1)]);
        let want = new;
        assert!(consent(&c, &[], &mut new, &cur, Consent::Ask).unwrap_err().contains("slot 2 "));
        assert_eq!(consent(&c, &[], &mut new, &cur, Consent::Given), Ok((vec![1], false)));
        assert_eq!(consent(&c, &[1], &mut new, &cur, Consent::Ask), Ok((vec![], false)));
        assert_eq!(new, want);
        let mut p = prefs::Prefs::default();
        p.approve_slots("x", &[1]);
        p.approve_slots("x", &[0, 1]);
        assert_eq!((p.slots_ok("x"), p.slots_ok("y")), (vec![0, 1], vec![]));
        assert_eq!(p.slots_ok("spirit").len(), 10, "the Spirit never asked");
    }

    /// Preset, history, app rule: nobody to ask, so that button stays and the rest goes through.
    #[test]
    fn consent_on_its_own() {
        let c = caps(false, false);
        let cur = DEFAULT_ACTIONS;
        let mut new = with(&[(3, 1), (4, 2)]);
        new[1] = [0x30, 0xE9, 0, 0];
        assert_eq!(consent(&c, &[2], &mut new, &cur, Consent::Auto), Ok((vec![], true)));
        assert_eq!(new, { let mut b = with(&[(4, 2)]); b[1] = [0x30, 0xE9, 0, 0]; b });
        // a mouse whose macros can be read: unchanged
        let mut new = with(&[(3, 1)]);
        assert_eq!(consent(&caps(true, false), &[], &mut new, &cur, Consent::Auto), Ok((vec![], false)));
        assert_eq!(new, with(&[(3, 1)]));
    }

    #[test]
    fn risky_profile_switch_needs_a_yes() {
        let mut c = caps(true, false);
        assert!(profile_switch_ok(Some(&c), Some(1), 2, false));
        c.onboard.profile_may_overwrite = true;
        assert!(!profile_switch_ok(Some(&c), Some(1), 2, false));
        assert!(profile_switch_ok(Some(&c), Some(1), 2, true) && profile_switch_ok(Some(&c), Some(2), 2, false));
    }
}

#[cfg(test)]
mod guard_tests {
    /// The Dell guard (`wispmouse.exe --dell-guard ..`) returns before anything else runs: no Tauri, single instance,
    /// autostart, tray or prefs. A normal start (as this test run) is not the guard.
    #[test]
    fn dell_guard_runs_before_the_app() {
        assert!(!crate::driver::dell::guard_main());
        let src = include_str!("main.rs");
        let body = &src[src.find("\nfn main() {").unwrap()..];
        let guard = body.find("driver::dell::guard_main()").unwrap();
        for later in ["migrate_from_spirit_tray()", "tauri::Builder", "single_instance", "autostart"] {
            assert!(body.find(later).unwrap() > guard, "{later}");
        }
    }
}
