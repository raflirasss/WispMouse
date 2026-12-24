//! Reacting to state changes (popup, low-battery warning) and the per-app profile switcher.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::device::{Cmd, Handle, State, CALL};
use crate::driver::compx::DEB_KEEP;
use crate::i18n::t;
use crate::osd::{self, Kind, Meter, Msg};
use crate::prefs::{Preset, Store};
use crate::protocol::{Button, Light, Settings};

/// Compares each new state with the previous one and says what deserves a popup.
pub struct Observer {
    prev: Option<State>,
    /// lowest threshold already warned about in this discharge (0 = none)
    warned: u8,
    /// "full" already shown in this charge
    full_shown: bool,
    /// low battery thresholds (high, low; 0 = off) and the "charged" level, from Settings
    pub low: [u8; 2],
    pub full_at: u8,
}

impl Default for Observer {
    fn default() -> Self {
        Observer { prev: None, warned: 0, full_shown: false, low: [20, 10], full_at: 100 }
    }
}

/// When the last low battery warning was shown (for the "repeat while critical" reminder).
static LAST_LOW: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

fn low_msg(p: u8) -> Msg {
    Msg::new(Kind::Warn, format!("{} · {}", t("Baterai lemah"), t("segera isi daya")), format!("{p}%")).meter(Meter::Battery(p))
}

/// The "charged" popup: full at 100 %, otherwise "charged enough" at the chosen level.
pub fn full_msg(level: u8) -> Msg {
    let label = if level >= 100 { t("Baterai penuh") } else { t("Sudah cukup terisi") };
    Msg::new(Kind::Full, format!("{label} · {}", t("kabel boleh dicabut")), format!("{level}%")).meter(Meter::Battery(level))
}

impl Observer {
    /// Another mouse is in use from `st` on: what it shows now is not news, also not a level that was low before.
    pub fn switched(&mut self, st: &State) {
        self.prev = None;
        let pct = st.battery.as_ref().and_then(|b| b.percent);
        self.warned = pct.filter(|_| !st.charging()).and_then(|p| self.low.into_iter().filter(|&th| th > 0 && p <= th).min()).unwrap_or(0);
        self.full_shown = st.charging() && pct.is_some_and(|p| p >= self.full_at.min(100));
    }

    /// The settings in `st` are known already: `on_state` says nothing about them.
    pub fn skip_settings(&mut self, st: &State) {
        if let Some(p) = &mut self.prev {
            p.settings = st.settings.clone();
        }
    }

    pub fn on_state(&mut self, st: &State) -> Option<Msg> {
        let prev = self.prev.replace(st.clone());
        let prev = prev?;
        // dongle / cable plugged in or pulled out (not counting the official app taking the mouse over)
        if st.connected != prev.connected && !st.official_app && !prev.official_app {
            return Some(if st.connected {
                Msg::new(Kind::Link(true), t("Mouse terhubung"), st.mode.as_deref().map(t_mode).unwrap_or(st.model_name()).to_string())
            } else {
                Msg::new(Kind::Link(false), t("Mouse terputus"), t("dongle atau kabel dicabut"))
            });
        }
        if !st.connected || !prev.connected {
            return None;
        }
        let charging = st.charging();
        let was_charging = prev.charging();
        let pct = st.battery.as_ref().and_then(|b| b.percent);
        if charging && !was_charging {
            self.warned = 0;
            self.full_shown = false;
            // short value (the number), the words go in the small label: nothing gets cut off
            let value = pct.map(|p| format!("{p}%")).unwrap_or_else(|| "USB".into());
            return Some(Msg::new(Kind::Charge, t("Mengisi daya"), value).meter(Meter::Battery(pct.unwrap_or(100))));
        }
        // lifted off the dock / charger unplugged (the mouse itself is still connected)
        if !charging && was_charging {
            let value = pct.map(|p| format!("{p}%")).unwrap_or_else(|| "–".into());
            return Some(Msg::new(Kind::Uncharge, t("Berhenti mengisi"), value).meter(pct.map_or(Meter::None, Meter::Battery)));
        }
        if charging {
            if pct.is_some_and(|p| p >= self.full_at.min(100)) && !self.full_shown {
                self.full_shown = true;
                return Some(full_msg(pct.unwrap_or(100)));
            }
        } else {
            self.full_shown = false;
        }
        if let Some(p) = st.battery.as_ref().and_then(|b| b.percent).filter(|_| !charging) {
            let low = self.low;
            if p > low[0] + 5 {
                self.warned = 0;
            }
            // lowest threshold reached that wasn't warned about yet (0 = that threshold is off)
            if let Some(&th) = low.iter().filter(|&&th| th > 0).rev().find(|&&th| p <= th) {
                if self.warned == 0 || th < self.warned {
                    self.warned = th;
                    *LAST_LOW.lock().unwrap() = Some(Instant::now());
                    return Some(low_msg(p));
                }
            }
        }
        let (Some(s), Some(o)) = (&st.settings, &prev.settings) else { return None };
        let i = State::stage_index(s);
        // active_stage 0 / rate_idx 0: a value the app cannot show (stage 7 of 8, 8000 Hz): no popup for it. DPI 0 is
        // one the driver could not read: a new stage still pops up ("? DPI"), the same stage turning unknown does not
        let new_stage = s.active_stage != o.active_stage;
        if s.active_stage >= 1 && (new_stage || (s.dpi[i] != o.dpi[State::stage_index(o)] && s.dpi[i] != 0)) {
            return Some(Msg::new(Kind::Dpi, format!("Stage {}", s.active_stage), if s.dpi[i] == 0 { "? DPI".into() } else { format!("{} DPI", s.dpi[i]) }).meter(Meter::Stages(s.active_stage, s.dpi_count)));
        }
        if let (true, Some(hz)) = (s.rate_idx != o.rate_idx, st.rate_hz()) {
            let label = if SAVER_CHANGED.swap(false, Ordering::Relaxed) { t("Hemat baterai") } else { "Polling rate" };
            return Some(Msg::new(Kind::Info, label, format!("{hz} Hz")));
        }
        None
    }
}

fn t_mode(m: &str) -> &str {
    if m == "Kabel USB" { t("Kabel USB") } else { m }
}

/// An app rule (game) currently has its preset applied; the battery saver stays out of its way.
pub static RULE_ACTIVE: AtomicBool = AtomicBool::new(false);

const SAVER_AT: u8 = 20;

/// Battery saver decision. `restore` = the saver is active (the 1000 Hz index it lowered; that list may have changed
/// since, so 1000 Hz is looked up again).
/// Returns the polling index to write, if any.
pub fn saver_step(st: &State, enabled: bool, rule_active: bool, restore: &mut Option<u8>) -> Option<u8> {
    let (Some(b), Some(s)) = (&st.battery, &st.settings) else { return None };
    let charging = st.charging();
    // on the cable some mice report a fixed 1000 Hz: leave the saver's state alone until back on the dongle
    if !(st.connected && st.responding && !st.official_app) || st.mode.as_deref() == Some("Kabel USB") {
        return None;
    }
    // drops 1000 Hz to 500 Hz; a mouse without both rates, or a connection that does not take both now
    // (`limits`), is left alone, its restore kept for later (indices come from its rate list)
    if !(st.rate_live() && st.rate_ok(1000) && st.rate_ok(500)) {
        return None;
    }
    let (Some(rate_1000), Some(rate_500)) = (st.rate_idx_of(1000), st.rate_idx_of(500)) else { return None };
    match *restore {
        // charging, switched off, or charged meanwhile (e.g. on the cable)
        Some(_) if charging || !enabled || b.percent.is_some_and(|p| p > SAVER_AT + 5) => {
            *restore = None;
            // only put it back if nobody changed the polling since
            (s.rate_idx == rate_500).then_some(rate_1000)
        }
        None if enabled && !charging && !rule_active && s.rate_idx == rate_1000 && b.percent.is_some_and(|p| p <= SAVER_AT) => {
            *restore = Some(rate_1000);
            Some(rate_500)
        }
        _ => None,
    }
}

/// Where this mouse's restore is kept: under its name, or without one when it had not told it yet.
fn saver_key(kept: &std::collections::BTreeMap<String, u8>, st: &State) -> String {
    let nameless = format!("{}/{}", driver_id(st), st.caps.as_ref().map_or("", |c| c.name));
    let key = mouse_key(st);
    if !kept.contains_key(&key) && kept.contains_key(&nameless) { nameless } else { key }
}

/// Runs the battery saver on each state change. Sends without waiting (called from the HID thread).
pub fn saver(app: &AppHandle, st: &State) {
    let store = app.state::<Store>();
    let p = store.get();
    let key = saver_key(&p.saver_restores, st);
    let before = p.saver_restores.get(&key).copied().or(p.saver_restore);
    let mut restore = before;
    let write = saver_step(st, p.saver, RULE_ACTIVE.load(Ordering::Relaxed), &mut restore);
    if restore != before {
        store.update(|p| {
            p.saver_restore = None;
            match restore {
                Some(idx) => p.saver_restores.insert(key, idx),
                None => p.saver_restores.remove(&key),
            };
        });
    }
    let Some(idx) = write else { return };
    if let Some(dev) = app.try_state::<Handle>() {
        // the popup comes from the Observer when the new polling shows up, labelled "Hemat baterai"
        SAVER_CHANGED.store(true, Ordering::Relaxed);
        // called on the HID thread: wait for the result elsewhere. A write that fails shows no new polling, so the
        // label must not stick to the next polling change the user makes.
        let dev = dev.inner().clone();
        std::thread::spawn(move || {
            if dev.call(move |r| Cmd::SetRate(idx, Some(r))).is_err() {
                SAVER_CHANGED.store(false, Ordering::Relaxed);
            }
        });
    }
}

static SAVER_CHANGED: AtomicBool = AtomicBool::new(false);

/// Charging reminder: once a day, at the set time (within half an hour after it), when the battery is low.
pub fn start_reminder(app: AppHandle) {
    const BELOW: u8 = 30;
    let _ = std::thread::Builder::new().name("reminder".into()).spawn(move || {
        let mut fired_on = String::new();
        loop {
            std::thread::sleep(Duration::from_secs(60));
            let p = app.state::<Store>().get();
            critical_repeat(&app, &p);
            unplug_check(&app, &p);
            weekly_check(&app, &p);
            if !p.remind {
                continue;
            }
            let (day, min) = crate::winutil::local_now();
            if day == fired_on || min < p.remind_at || min >= p.remind_at + 30 {
                continue;
            }
            let st = app.state::<Handle>().snapshot();
            // a mouse that does not answer shows an old level: wait until it does
            let Some(b) = st.battery.as_ref().filter(|_| st.connected && st.responding) else { continue };
            fired_on = day;
            if let (false, Some(pct)) = (st.charging(), b.percent) {
                if pct < BELOW {
                    osd::show(Msg::new(Kind::Warn, format!("{} · {}", t("Jangan lupa ngecas"), t("taruh di dock malam ini")), format!("{pct}%")).meter(Meter::Battery(pct)));
                }
            }
        }
    });
}

/// "Last week · 3.24 km" / "45,210 clicks": the Monday summary (shown once per week, from 09:00, or later in the
/// week if the PC was off on Monday). Numbers follow the language.
pub fn weekly_msg(clicks: u32, meters: f64) -> Msg {
    let en = crate::i18n::is_en();
    let group = |n: u32| {
        let s = n.to_string();
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(if en { ',' } else { '.' });
            }
            out.push(c);
        }
        out
    };
    let dist = if meters >= 1000.0 {
        let km = format!("{:.2}", meters / 1000.0);
        format!("{} km", if en { km } else { km.replace('.', ",") })
    } else {
        format!("{} m", meters.round() as u32)
    };
    Msg::new(Kind::Info, format!("{} · {dist}", t("Minggu lalu")), format!("{} {}", group(clicks), t("klik")))
}

fn weekly_check(app: &AppHandle, p: &crate::prefs::Prefs) {
    if !p.weekly {
        return;
    }
    let (today, min) = crate::winutil::local_now();
    let Some(day) = crate::stats::day_number(&today) else { return };
    let weekday = (day + 3).rem_euclid(7); // 0 = Monday (1970-01-01 was a Thursday)
    let monday = crate::stats::date_of(day - weekday);
    if p.weekly_shown == monday || (weekday == 0 && min < 9 * 60) {
        return;
    }
    // last week: the 7 days before this Monday
    let from = crate::stats::date_of(day - weekday - 7);
    let days = app.state::<std::sync::Arc<crate::stats::Stats>>().days();
    let week: Vec<_> = days.iter().filter(|d| d.date >= from && d.date < monday).collect();
    let clicks: u32 = week.iter().map(|d| d.left + d.right + d.middle + d.side).sum();
    let meters: f64 = week.iter().map(|d| d.meters).sum();
    app.state::<Store>().update(|p| p.weekly_shown = monday.clone());
    if clicks > 0 {
        osd::show(weekly_msg(clicks, meters));
    }
}

/// Battery care: since when the mouse sits on the dock at 100 %, and whether that was already mentioned.
static FULL_SINCE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
static UNPLUG_SAID: AtomicBool = AtomicBool::new(false);

/// "Still on the dock, take it off to spare the battery" after it sat at 100 % for the chosen hours.
pub fn unplug_msg(hours: u8) -> Msg {
    Msg::new(Kind::Full, format!("{} · {}", t("Masih di dock"), t("angkat supaya baterai awet")), format!("100% · {hours} {}", t("jam")))
        .meter(Meter::Battery(100))
}

/// Checked once a minute. Relies on the charging flag the mouse reports (the dock itself is invisible to Windows).
fn unplug_check(app: &AppHandle, p: &crate::prefs::Prefs) {
    let st = app.state::<Handle>().snapshot();
    let full_on_dock = st.connected && st.charging() && st.battery.as_ref().is_some_and(|b| b.percent == Some(100));
    let mut since = FULL_SINCE.lock().unwrap();
    if !full_on_dock {
        *since = None;
        UNPLUG_SAID.store(false, Ordering::Relaxed); // lifted off: the next full charge may remind again
        return;
    }
    let start = *since.get_or_insert_with(Instant::now);
    if p.unplug_remind && !UNPLUG_SAID.load(Ordering::Relaxed) && start.elapsed() >= Duration::from_secs(p.unplug_after_h as u64 * 3600) {
        UNPLUG_SAID.store(true, Ordering::Relaxed); // once per charge
        drop(since);
        osd::show(unplug_msg(p.unplug_after_h));
    }
}

/// Still at or below the lowest low-battery threshold and not charging: warn again every `crit_repeat` minutes.
fn critical_repeat(app: &AppHandle, p: &crate::prefs::Prefs) {
    if !p.notify_low || p.crit_repeat == 0 {
        return;
    }
    let st = app.state::<Handle>().snapshot();
    let (Some(b), true) = (st.battery.as_ref(), st.connected && st.responding) else { return };
    let crit = p.low_at.iter().copied().filter(|&th| th > 0).min().unwrap_or(0);
    let Some(pct) = b.percent.filter(|&pct| !st.charging() && pct <= crit) else { return };
    let mut last = LAST_LOW.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(p.crit_repeat as u64 * 60)) {
        return;
    }
    *last = Some(Instant::now());
    drop(last);
    osd::show(low_msg(pct));
}

pub fn popup(app: &AppHandle, msg: Msg) {
    let p = app.state::<Store>().get();
    let on = match msg.kind {
        Kind::Full => p.notify_full,
        Kind::Warn => p.notify_low,
        Kind::Charge | Kind::Uncharge => p.osd_charge,
        Kind::Link(_) => p.osd_link,
        _ => p.osd,
    };
    if on {
        osd::show(msg);
    }
}

pub fn find_preset(app: &AppHandle, name: &str) -> Option<Preset> {
    app.state::<Store>().get().presets.into_iter().find(|p| p.name == name)
}

/// Caps id of the connected (or last) mouse, stored with presets, history and the per-app restore.
pub fn driver_id(st: &State) -> String {
    st.caps.as_ref().map_or("", |c| c.id).to_string()
}

/// Driver and model: what belongs to one mouse while two are connected.
pub fn mouse_key(st: &State) -> String {
    format!("{}/{}", driver_id(st), st.model_name())
}

/// The mouse this was read from is connected, but another one is in use.
fn waits_elsewhere(driver: &str, st: &State) -> bool {
    !same_mouse(driver, st) && st.mice.iter().any(|m| !m.active && m.driver == driver)
}

/// A setup stored on another mouse model (preset, history, per-app restore): extras keys and button tables
/// mean different things per driver, so this mouse keeps its own, and the values the other mouse could not read
/// (0 = KEEP there) become what this mouse has. "" = saved by the old Spirit-only app. Then the same fit check as the
/// window (`fit_issue`): a setup this mouse cannot take is refused before anything is sent.
///
/// `hz`: the polling stored with it (a rate its own driver no longer lists has no index any more).
/// `own`: stored by a version that knew which values were the mouse's own (`Preset::own_buttons`).
/// `light`: dropped for another model. Buttons the app did not know when it was stored stay as the mouse has them.
pub fn fit_to_mouse(driver: &str, hz: Option<crate::driver::StoredHz>, own: bool, st: &State, s: &mut Settings, b: &mut [Button; 8], light: &mut Option<Light>) -> Result<(), String> {
    if !same_mouse(driver, st) {
        *light = None; // its levels and effects mean nothing here
    }
    if let (Some(cur), Some(c)) = (&st.settings, &st.caps) {
        // a mouse with one DPI and no stages (Razer before its stages were read: no buttons either) says nothing about
        // how many stages to have: its DPI goes to the stage in use
        let one_dpi = crate::driver::caps_of(driver).is_some_and(|c| c.settings && c.max_stages == 1)
            || (driver == "razer" && *b == [crate::driver::UNKNOWN_BUTTON; 8]);
        if c.onboard.stages_editable && one_dpi && s.dpi_count == 1 && cur.dpi_count > 1 {
            let dpi = s.dpi[0];
            s.dpi = cur.dpi;
            if dpi != 0 {
                s.dpi[State::stage_index(cur)] = dpi;
            }
            (s.dpi_count, s.active_stage) = (cur.dpi_count, cur.active_stage);
        }
    }
    // one driver can give its models different rate lists, so the stored Hz counts, not the index. Files from before 1.0.8
    // are the other way round: their Hz came from the wrong list, their index is into this mouse's own
    if let (true, Some(h)) = (same_mouse(driver, st), hz.filter(|h| h.exact)) {
        s.rate_idx = st.rate_idx_of(h.hz).unwrap_or(0);
    }
    // DPI the mouse cannot take (`dpi_readonly`: model with an unknown sensor): the preset keeps the mouse's own
    let pc = to_pc(driver, st, s);
    // what only the stored profile holds is never taken from a preset
    if st.caps.as_ref().is_some_and(|c| c.onboard.dpi_readonly) {
        s.extras.retain(|k, _| k != "default_stage" && k != "shift_stage");
    }
    if let (Some(cur), Some(c)) = (&st.settings, &st.caps) {
        if pc {
            s.active_stage = 1;
        } else if c.onboard.dpi_readonly {
            // one DPI (every Logitech setup before the stages were read) says nothing about the stage: keep it
            if s.dpi_count == 1 && cur.dpi_count > 1 {
                s.active_stage = cur.active_stage;
            }
            (s.dpi, s.dpi_count) = (cur.dpi, cur.dpi_count);
        }
    }
    // Logitech files from before its scroll direction was read hold "normal" as a stand-in
    if driver == "logitech" && !own {
        if let Some(cur) = &st.settings {
            s.scroll_reversed = cur.scroll_reversed;
        }
    }
    if !same_mouse(driver, st) {
        let (Some(cur_s), Some(cur_b)) = (&st.settings, st.buttons) else { return Err("Belum ada data dari mouse.".into()) };
        s.extras = cur_s.extras.clone();
        *b = cur_b;
        // the same Hz in this mouse's list; a rate it does not have: it keeps its own
        s.rate_idx = hz.map(|h| h.hz).or_else(|| crate::driver::rate_hz_of(driver, s.rate_idx)).and_then(|hz| st.rate_idx_of(hz)).unwrap_or(0);
        // what the other mouse has no setting for was only a stand-in
        if let Some(from) = crate::driver::caps_of(driver) {
            if from.debounce_max == 0 || (s.debounce_ms == DEB_KEEP && driver.starts_with("noir-m1")) {
                s.debounce_ms = cur_s.debounce_ms;
            }
            if !from.scroll_reverse {
                s.scroll_reversed = cur_s.scroll_reversed;
            }
        }
        fill_unknown(s, cur_s);
    } else if let (Some(c), Some(cur_b)) = (&st.caps, &st.buttons) {
        // a record this app cannot name is never written: that button stays as the mouse has it
        for (b, cur) in b.iter_mut().zip(cur_b) {
            if c.unknown_button(b) {
                *b = *cur;
            }
        }
    }
    // 40 models share this driver id and have different extras: what this mouse has not, did not read or does not take
    // (sensor mode MAX) stays as it is here, and the rest of the setup is applied
    if let (true, "atk-3955", Some(cur), Some(c)) = (same_mouse(driver, st), driver, &st.settings, &st.caps) {
        s.extras.retain(|k, v| {
            let Some(&has) = cur.extras.get(k) else { return false };
            let Some(x) = c.extras.iter().find(|x| x.key == k) else { return false };
            if !x.accepts(*v) {
                *v = has;
            }
            true
        });
    }
    // buttons, polling and lights stored in the mouse's profile are never taken from a preset
    if let (Some(cur), Some(c)) = (&st.settings, &st.caps) {
        if c.onboard.rate_on_save && !pc {
            s.rate_idx = cur.rate_idx;
        }
        if c.onboard.light_on_save {
            *light = None;
        }
    }
    if let (Some(cur_b), true) = (st.buttons, st.caps.as_ref().is_some_and(|c| c.onboard.buttons_on_save)) {
        *b = cur_b;
    }
    if let (Some(cur), Some(c)) = (&st.settings, &st.caps) {
        // a mouse without debounce keeps its own value; 255 (unreadable, kept) from this same model is the mouse's own
        if c.debounce_max == 0 || (s.debounce_ms == DEB_KEEP && same_mouse(driver, st)) {
            s.debounce_ms = cur.debounce_ms;
        }
    }
    match fit_issue(s, driver, st) {
        Some(e) => Err(format!("Tidak bisa dipasang: {e}.")),
        None => Ok(()),
    }
}

/// Logitech on its onboard profile (stages shown, DPI locked): a one-DPI setup that switches to "Dari PC" keeps its own
/// DPI, which the driver writes after the switch. `profile_mode`: 1 onboard, 2 Dari PC. `pcMode` in main.ts mirrors it.
fn to_pc(driver: &str, st: &State, s: &Settings) -> bool {
    let mode = |v: &Settings| v.extras.get("profile_mode").copied();
    driver == "logitech"
        && same_mouse(driver, st)
        && st.caps.as_ref().is_some_and(|c| c.onboard.dpi_readonly && !c.onboard.read_only)
        && s.dpi_count == 1
        && s.dpi[0] != 0
        && mode(s) == Some(2)
        && st.settings.as_ref().and_then(mode) == Some(1)
}

/// The setup was stored on the connected mouse's model ("" = the old Spirit-only app).
fn same_mouse(driver: &str, st: &State) -> bool {
    let stored = if driver.is_empty() { "spirit" } else { driver };
    st.caps.as_ref().is_some_and(|c| c.id == stored)
}

/// 0 (unknown, kept as is) in a setup from another model means nothing here: use what this mouse has.
fn fill_unknown(s: &mut Settings, cur: &Settings) {
    if s.rate_idx == 0 {
        s.rate_idx = cur.rate_idx;
    }
    if s.active_stage == 0 {
        s.active_stage = cur.active_stage;
    }
    let cur_dpi = cur.dpi[State::stage_index(cur)];
    for i in 0..(s.dpi_count as usize).min(s.dpi.len()) {
        if s.dpi[i] == 0 {
            s.dpi[i] = if i < cur.dpi_count as usize { cur.dpi[i] } else { cur_dpi };
        }
    }
}

/// Why stored settings (preset, history) cannot go to the connected mouse; None = they fit. Mirrors `fitIssue` in
/// app/src/main.ts (stage count, DPI in this connection's ranges, rate in `limits`, debounce options), with two
/// differences: a 0 equal to what the mouse has is a KEEP on any model (after `fill_unknown`), and a single-DPI
/// mouse takes a multi-stage setup (its active stage's DPI, see `merge`). None while the mouse sent nothing yet.
pub fn fit_issue(s: &Settings, driver: &str, st: &State) -> Option<String> {
    let (Some(cur), Some(c)) = (&st.settings, &st.caps) else { return None };
    if c.onboard.read_only {
        return Some("mouse ini hanya bisa dibaca".into());
    }
    let other = !same_mouse(driver, st);
    let lim = st.limits.as_ref();
    let stages = c.takes_stages(s.dpi_count);
    let pc = to_pc(driver, st, s);
    let single = pc || cur.dpi_count == 1 && s.dpi_count != 1 && !stages;
    if s.dpi_count != cur.dpi_count && !single && !stages {
        return Some(format!("dibuat untuk mouse dengan {} stage DPI, mouse ini {}", s.dpi_count, cur.dpi_count));
    }
    if s.active_stage > s.dpi_count || (other && s.active_stage < 1 && cur.active_stage >= 1) {
        return Some("stage aktifnya tidak ada di mouse ini".into());
    }
    // DPI: this connection's ranges, else the caps' ranges, else dpi_min..max by dpi_step
    let lim_ranges = lim.and_then(|l| l.dpi_ranges.as_ref()).filter(|r| !r.is_empty());
    let max_dpi = lim_ranges.and_then(|r| r.last()).map(|r| r.max).or(st.told_max_dpi()).unwrap_or(c.dpi_max);
    let min_dpi = lim_ranges.and_then(|r| r.first()).map_or(c.dpi_min, |r| r.min);
    let one = [crate::driver::DpiRange { min: min_dpi, max: max_dpi, step: c.dpi_step }];
    let ranges: &[crate::driver::DpiRange] = match lim_ranges {
        Some(r) => r,
        None if !c.dpi_ranges.is_empty() => c.dpi_ranges,
        None => &one,
    };
    let valid = |d: u16| d <= max_dpi && ranges.iter().any(|r| r.contains(d));
    // (stored value, what the mouse has in that slot)
    let slots: Vec<(u16, u16)> = if single {
        if s.active_stage < 1 && !pc { vec![] } else { vec![(s.dpi[State::stage_index(s)], cur.dpi[0])] }
    } else {
        s.dpi.iter().zip(cur.dpi.iter()).take(s.dpi_count as usize).map(|(a, b)| (*a, *b)).collect()
    };
    for (d, has) in slots {
        if d == 0 && other && has != 0 {
            return Some("ada DPI stage yang tidak terbaca di mouse asalnya".into());
        }
        if d != 0 && d != has && !valid(d) {
            return Some(format!("DPI {d} tidak didukung mouse ini"));
        }
    }
    let rates = c.rates_hz;
    if !rates.is_empty()
        && (s.rate_idx as usize > rates.len()
            || (other && s.rate_idx < 1 && cur.rate_idx >= 1)
            || (s.rate_idx >= 1 && !st.rate_ok(rates[s.rate_idx as usize - 1])))
    {
        return Some("polling rate-nya tidak didukung mouse ini".into());
    }
    // no debounce on this mouse: the stored value is not used (as fitIssue)
    if c.debounce_max == 0 {
        return None;
    }
    // 255 = unreadable on the mouse it came from: fine from this model (kept), else only if this mouse has 255 too
    if s.debounce_ms == DEB_KEEP {
        return (other && cur.debounce_ms != DEB_KEEP).then(|| "debounce-nya tidak terbaca di mouse asalnya".to_string());
    }
    let opts: &[u8] = lim.and_then(|l| l.debounce_opts.as_deref()).unwrap_or(c.debounce_opts);
    if s.debounce_ms != cur.debounce_ms && (s.debounce_ms > c.debounce_max || (!opts.is_empty() && !opts.contains(&s.debounce_ms))) {
        return Some(format!("debounce {} ms tidak didukung mouse ini", s.debounce_ms));
    }
    None
}

/// Apply a preset, keeping the slots the app does not remap (left, DPI, wheel) as the mouse has them.
pub fn apply_preset(app: &AppHandle, preset: &Preset) -> Result<State, String> {
    let dev = app.state::<Handle>().inner().clone();
    let st = dev.snapshot();
    let mut preset = preset.clone();
    let mut light = preset.light.take();
    fit_to_mouse(&preset.driver, preset.stored_hz(), preset.own_buttons, &st, &mut preset.settings, &mut preset.buttons, &mut light)?;
    let profile = st.profile;
    let remappable = st.remappable();
    let stages = st.caps.as_ref().is_some_and(|c| c.takes_stages(preset.settings.dpi_count));
    let (Some(cur_s), Some(cur_b)) = (st.settings, st.buttons) else { return Err("Belum ada data dari mouse.".into()) };
    let (s, mut b) = merge(&preset, &cur_s, &cur_b, &remappable, stages);
    let left = crate::unbind_unsaved(app, profile, &mut b)?; // a macro bound in the preset may have been deleted since
    let r = dev.call_on(profile, CALL, move |reply| Cmd::ApplyAll(s, b, light, Some(reply)));
    if r.is_ok() {
        popup(app, if left { macros_left() } else { Msg::new(Kind::Info, "Preset", preset.name.clone()) });
    }
    r
}

/// Setup applied, but macro buttons stayed as they were: their slot holds a macro nobody agreed to overwrite.
pub fn macros_left() -> Msg {
    Msg::new(Kind::Info, t("Tombol macro tidak diubah"), t("Simpan macro dulu di tab Macro"))
}

/// `stages`: this mouse can be set to the preset's number of DPI stages.
fn merge(p: &Preset, cur_s: &Settings, cur_b: &[Button; 8], remappable: &[usize], stages: bool) -> (Settings, [Button; 8]) {
    let mut s = p.settings.clone();
    // a single-DPI mouse gets the DPI the preset's mouse was on (stage 0 = unknown there: this mouse keeps its own)
    if cur_s.dpi_count == 1 && s.dpi_count > 1 && !stages {
        s.dpi[0] = if s.active_stage >= 1 { s.dpi[State::stage_index(&s)] } else { cur_s.dpi[0] };
        s.active_stage = 1;
    }
    if !stages {
        s.dpi_count = cur_s.dpi_count;
    }
    // 0 = the preset was saved on a stage the app could not show: keep the mouse's own stage (0 again on such a mouse)
    s.active_stage = if s.active_stage == 0 { cur_s.active_stage } else { s.active_stage.clamp(1, s.dpi_count.max(1)) };
    let mut b = *cur_b;
    for &i in remappable {
        b[i] = p.buttons[i];
    }
    (s, b)
}

/// Per-app profiles: when an app from the rules has been in front for a moment, its preset is applied;
/// when you leave it, the settings from before are put back. The delay avoids writing the mouse's
/// flash on every quick Alt+Tab.
pub fn start_app_rules(app: AppHandle) {
    const SETTLE: Duration = Duration::from_secs(3);
    let _ = std::thread::Builder::new().name("app-rules".into()).spawn(move || {
        let mut pending: Option<String> = None; // rule exe currently in front (lowercase)
        let mut since = Instant::now();
        let mut active: Option<String> = None; // rule exe whose preset is applied
        let mut wait = SETTLE; // grows while putting the old setup back fails
        let mut restore = app.state::<Store>().get().rule_restore;
        if restore.is_some() {
            // the app quit while a rule preset was on the mouse: act as if that rule is still active,
            // so leaving it (or no rule app in front at start) puts the old settings back once
            active = Some(String::new());
            RULE_ACTIVE.store(true, Ordering::Relaxed);
        }
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let rules = app.state::<Store>().get().rules;
            if rules.is_empty() && active.is_none() {
                continue;
            }
            let fg = crate::winutil::foreground_exe().map(|s| s.to_lowercase());
            let hit = fg.and_then(|exe| rules.iter().find(|r| r.exe.to_lowercase() == exe).map(|_| exe));
            if hit != pending {
                pending = hit;
                since = Instant::now();
                wait = SETTLE;
            }
            if pending == active || since.elapsed() < wait {
                continue;
            }
            let dev = app.state::<Handle>().inner().clone();
            let st = dev.snapshot();
            if !(st.connected && st.responding && !st.official_app) {
                continue; // try again when the mouse is reachable
            }
            if restore.is_some() {
                let p = app.state::<Store>().get();
                // the setup to put back belongs to another onboard profile: wait until the mouse is on it again
                if p.rule_restore_profile.is_some() && p.rule_restore_driver == driver_id(&st) && p.rule_restore_profile != st.profile {
                    continue;
                }
            }
            match &pending {
                Some(exe) => {
                    let rule = rules.iter().find(|r| r.exe.to_lowercase() == *exe);
                    let Some(preset) = rule.and_then(|r| find_preset(&app, &r.preset)) else {
                        active = pending.clone();
                        continue;
                    };
                    if active.is_none() {
                        // read the mouse first: some mice change stage/DPI with their button without telling us, and
                        // a stale State would be restored later as if the user had set it
                        let Ok(st) = dev.call(Cmd::Refresh) else { continue };
                        if !st.responding {
                            continue;
                        }
                        if let (Some(s), Some(b)) = (st.settings.clone(), st.buttons) {
                            restore = Some((s, crate::driver::stored_buttons(st.caps.as_ref().is_some_and(|c| c.buttons), b)));
                            app.state::<Store>().update(|p| {
                                p.rule_restore = restore.clone();
                                p.rule_restore_driver = driver_id(&st);
                                p.rule_restore_light = st.light.clone();
                                p.rule_restore_profile = st.profile;
                                p.rule_restore_own = true;
                                p.rule_restore_hz = st.rate_hz();
                                p.rule_restore_own_rate = true;
                            });
                        }
                    }
                    // a preset this mouse does not take (or a write that fails) does not hold the battery saver back;
                    // the rule still counts as handled, so it is not retried every second
                    let ok = apply_preset(&app, &preset).is_ok();
                    active = pending.clone();
                    RULE_ACTIVE.store(ok, Ordering::Relaxed);
                }
                None => {
                    if let Some((mut s, mut b)) = restore.clone() {
                        let saved = app.state::<Store>().get();
                        let hz = saved.rule_restore_hz.map(|hz| crate::driver::StoredHz { hz, exact: saved.rule_restore_own_rate });
                        let drv = saved.rule_restore_driver;
                        if waits_elsewhere(&drv, &st) {
                            continue; // never onto the other mouse: put back once its own is in use again
                        }
                        let mut light = saved.rule_restore_light;
                        if fit_to_mouse(&drv, hz, saved.rule_restore_own, &st, &mut s, &mut b, &mut light).is_err() {
                            continue; // no readings from this mouse yet: try again
                        }
                        let ready = crate::unbind_unsaved(&app, st.profile, &mut b);
                        if ready.and_then(|_| dev.call_on(st.profile, CALL, move |r| Cmd::ApplyAll(s, b, light, Some(r)))).is_err() {
                            // asleep, or on another profile: the saved setup stays, tried again later and later
                            since = Instant::now();
                            wait = (wait * 2).min(Duration::from_secs(300));
                            continue;
                        }
                        wait = SETTLE;
                        restore = None;
                        app.state::<Store>().update(|p| {
                            p.rule_restore = None;
                            p.rule_restore_driver.clear();
                            p.rule_restore_light = None;
                            p.rule_restore_profile = None;
                            p.rule_restore_own = false;
                            p.rule_restore_hz = None;
                            p.rule_restore_own_rate = false;
                        });
                        popup(&app, Msg::new(Kind::Info, t("Profil aplikasi"), t("Setting semula")));
                    }
                    active = None;
                    RULE_ACTIVE.store(false, Ordering::Relaxed);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Battery;

    fn st(stage: u8, rate: u8, pct: Option<u8>, charging: bool) -> State {
        State {
            connected: true,
            responding: true,
            battery: Some(Battery { percent: pct, charging, ..Battery::now() }),
            settings: Some(Settings {
                rate_idx: rate,
                dpi_count: 6,
                active_stage: stage,
                dpi: crate::protocol::stages([400, 800, 1600, 3200, 6400, 12000]),
                scroll_reversed: false,
                debounce_ms: 8,
                extras: Default::default(),
            }),
            caps: Some(crate::driver::spirit::CAPS.clone()),
            ..Default::default()
        }
    }

    #[test]
    fn popups() {
        let mut o = Observer::default();
        assert_eq!(o.on_state(&st(3, 4, Some(50), false)), None); // first state: nothing
        assert_eq!(o.on_state(&st(2, 4, Some(50), false)).unwrap().value, "800 DPI");
        assert_eq!(o.on_state(&st(2, 3, Some(50), false)).unwrap().value, "500 Hz");
        assert_eq!(o.on_state(&st(2, 3, Some(20), false)).unwrap().kind, Kind::Warn);
        assert_eq!(o.on_state(&st(2, 3, Some(19), false)), None); // warned once per threshold
        assert_eq!(o.on_state(&st(2, 3, Some(10), false)).unwrap().kind, Kind::Warn);
        assert_eq!(o.on_state(&st(2, 3, Some(80), true)).unwrap().value, "80%");
        assert_eq!(o.on_state(&st(2, 3, Some(95), true)), None);
        assert_eq!(o.on_state(&st(2, 3, Some(100), true)).unwrap().kind, Kind::Full);
        assert_eq!(o.on_state(&st(2, 3, Some(100), true)), None); // once per charge
        assert_eq!(o.on_state(&st(2, 3, Some(100), false)).unwrap().kind, Kind::Uncharge); // lifted off the dock
        assert_eq!(o.on_state(&st(2, 3, Some(100), false)), None);
        assert_eq!(o.on_state(&st(2, 3, Some(100), true)).unwrap().kind, Kind::Charge); // plugged again
        assert_eq!(o.on_state(&st(2, 3, Some(100), true)).unwrap().kind, Kind::Full);
    }

    #[test]
    fn custom_thresholds() {
        let mut o = Observer { low: [30, 0], full_at: 80, ..Default::default() };
        assert_eq!(o.on_state(&st(3, 4, Some(50), false)), None);
        assert_eq!(o.on_state(&st(3, 4, Some(30), false)).unwrap().kind, Kind::Warn); // own threshold
        assert_eq!(o.on_state(&st(3, 4, Some(10), false)), None); // second threshold off
        assert_eq!(o.on_state(&st(3, 4, Some(70), true)).unwrap().kind, Kind::Charge);
        let m = o.on_state(&st(3, 4, Some(80), true)).unwrap();
        assert_eq!((m.kind, m.value.as_str()), (Kind::Full, "80%")); // "charged enough" at 80 %
    }

    #[test]
    fn plug_popups() {
        let mut o = Observer::default();
        let on = st(3, 4, Some(50), false);
        let off = State { connected: false, ..on.clone() };
        assert_eq!(o.on_state(&on), None); // app start: no popup
        assert_eq!(o.on_state(&off).unwrap().kind, Kind::Link(false));
        assert_eq!(o.on_state(&off), None);
        assert_eq!(o.on_state(&on).unwrap().kind, Kind::Link(true));
        // the official app taking the mouse over is not a plug event
        let official = State { connected: false, official_app: true, ..on.clone() };
        assert_eq!(o.on_state(&official), None);
    }

    #[test]
    fn battery_saver() {
        let mut r = None;
        assert_eq!(saver_step(&st(1, 4, Some(50), false), true, false, &mut r), None);
        assert_eq!(saver_step(&st(1, 4, Some(20), false), false, false, &mut r), None); // switched off
        assert_eq!(saver_step(&st(1, 4, Some(20), false), true, true, &mut r), None); // game running
        assert_eq!(saver_step(&st(1, 3, Some(20), false), true, false, &mut r), None); // already 500 Hz
        assert_eq!(saver_step(&st(1, 4, Some(20), false), true, false, &mut r), Some(3));
        assert_eq!(r, Some(4));
        assert_eq!(saver_step(&st(1, 3, Some(15), false), true, false, &mut r), None); // once
        assert_eq!(saver_step(&st(1, 3, Some(15), true), true, false, &mut r), Some(4)); // charging: back
        assert_eq!(r, None);
        // the user picked another polling meanwhile: leave it alone
        let mut r = Some(4);
        assert_eq!(saver_step(&st(1, 2, Some(40), true), true, false, &mut r), None);
        assert_eq!(r, None);
    }

    #[test]
    fn saver_waits_off_the_cable() {
        let cable = |rate, pct, charging| State { mode: Some("Kabel USB".into()), ..st(1, rate, pct, charging) };
        let dongle = |rate, pct, charging| State { mode: Some("Dongle".into()), ..st(1, rate, pct, charging) };
        let mut r = None;
        assert_eq!(saver_step(&dongle(4, Some(20), false), true, false, &mut r), Some(3));
        // on the cable the mouse reports a fixed 1000 Hz while charging: the restore stays
        assert_eq!(saver_step(&cable(4, Some(30), true), true, false, &mut r), None);
        assert_eq!(r, Some(4));
        // nor does the cable start the saver
        let mut none = None;
        assert_eq!(saver_step(&cable(4, Some(10), false), true, false, &mut none), None);
        assert_eq!(none, None);
        // back on the dongle, still low and not charging: keep 500 Hz
        assert_eq!(saver_step(&dongle(3, Some(20), false), true, false, &mut r), None);
        assert_eq!(r, Some(4));
        // back on the dongle after charging on the cable: 1000 Hz again
        assert_eq!(saver_step(&dongle(3, Some(80), false), true, false, &mut r), Some(4));
        assert_eq!(r, None);
    }

    #[test]
    fn preset_stage_0_keeps_the_mouse_stage() {
        let cur = st(2, 4, None, false);
        let mut p = Preset { name: "p".into(), settings: cur.settings.clone().unwrap(), buttons: [[0x20, 1, 0, 0]; 8], driver: String::new(), light: None, own_buttons: true, rate_hz: None, own_rate: true };
        p.settings.active_stage = 0;
        let mut cs = cur.settings.clone().unwrap();
        cs.active_stage = 2;
        assert_eq!(merge(&p, &cs, &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.active_stage, 2);
        cs.active_stage = 0;
        assert_eq!(merge(&p, &cs, &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.active_stage, 0);
        p.settings.active_stage = 9;
        assert_eq!(merge(&p, &cs, &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.active_stage, cs.dpi_count);
    }

    #[test]
    fn other_mouse_keeps_its_extras_and_buttons() {
        let mut cur = st(2, 4, Some(50), false);
        cur.caps = Some(crate::driver::irisv2::CAPS.clone());
        let mut s = cur.settings.clone().unwrap();
        s.extras.insert("performance".into(), 0);
        cur.settings = Some(s);
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        // a preset saved on a Spirit (old file: no driver) with its own extras and buttons
        let mut p = Preset { name: "p".into(), settings: st(1, 3, None, false).settings.unwrap(), buttons: [[0x20, 1, 0, 0]; 8], driver: String::new(), light: None, own_buttons: true, rate_hz: None, own_rate: true };
        p.settings.extras.insert("sleep".into(), 5);
        fit_to_mouse(&p.driver, None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
        let (s, b) = merge(&p, cur.settings.as_ref().unwrap(), cur.buttons.as_ref().unwrap(), &crate::protocol::REMAPPABLE, false);
        assert_eq!(s.extras, cur.settings.as_ref().unwrap().extras);
        assert_eq!((s.rate_idx, s.active_stage), (3, 1)); // the shared settings still apply
        assert_eq!(b, [[0x20, 9, 0, 0]; 8]);
        // same model: the preset's extras and buttons apply
        let mut p2 = Preset { driver: "iris-v2".into(), ..p.clone() };
        p2.settings.extras.insert("sleep".into(), 5);
        p2.buttons = [[0x20, 1, 0, 0]; 8];
        let (mut s2, mut b2) = (p2.settings.clone(), p2.buttons);
        fit_to_mouse(&p2.driver, None, true, &cur, &mut s2, &mut b2, &mut None).unwrap();
        assert_eq!((s2.extras.get("sleep"), b2), (Some(&5), [[0x20, 1, 0, 0]; 8]));
        // another model without readings yet: refused instead of sending foreign values
        let empty = State { settings: None, ..cur.clone() };
        assert!(fit_to_mouse("spirit", None, true, &empty, &mut s2, &mut b2, &mut None).is_err());
        assert!(fit_to_mouse("iris-v2", None, true, &empty, &mut s2, &mut b2, &mut None).is_ok());
        // old Spirit-only file ("") on a Spirit: same model, its own extras and buttons stay
        let spirit = State { settings: None, ..st(1, 4, None, false) };
        assert!(fit_to_mouse("", None, true, &spirit, &mut s2, &mut b2, &mut None).is_ok());
        assert_eq!((s2.extras.get("sleep"), b2), (Some(&5), [[0x20, 1, 0, 0]; 8]));
    }

    #[test]
    fn charging_on_the_cable_without_the_flag() {
        // dell / logitech style: the cable is in, the reading says charging:false
        let mut o = Observer::default();
        let off = st(3, 4, Some(60), false);
        let cable = State { cable: true, ..off.clone() };
        assert_eq!(o.on_state(&off), None);
        assert_eq!(o.on_state(&cable).unwrap().kind, Kind::Charge);
        let full = State { cable: true, ..st(3, 4, Some(100), false) };
        assert_eq!(o.on_state(&full).unwrap().kind, Kind::Full);
        assert_eq!(o.on_state(&st(3, 4, Some(100), false)).unwrap().kind, Kind::Uncharge);
        // the saver treats the cable as charging too
        let mut r = Some(4);
        assert_eq!(saver_step(&State { cable: true, ..st(1, 3, Some(15), false) }, true, false, &mut r), Some(4));
    }

    #[test]
    fn unknown_dpi_on_the_same_stage_is_no_popup() {
        let mut o = Observer::default();
        let a = st(2, 4, Some(50), false);
        let mut unknown = a.clone();
        unknown.settings.as_mut().unwrap().dpi[1] = 0;
        assert_eq!(o.on_state(&a), None);
        assert_eq!(o.on_state(&unknown), None); // stage 2 stays, its DPI became unreadable
        // a new stage whose DPI is unknown still pops up, as "? DPI"
        let mut s3 = unknown.clone();
        let set = s3.settings.as_mut().unwrap();
        set.active_stage = 3;
        set.dpi[2] = 0;
        assert_eq!(o.on_state(&s3).unwrap().value, "? DPI");
    }

    #[test]
    fn saver_needs_both_rates_on_this_connection() {
        let limited = |rates: Vec<u16>| State {
            limits: Some(crate::driver::Limits { rates_hz: Some(rates), ..Default::default() }),
            ..st(1, 4, Some(20), false)
        };
        let mut r = None;
        assert_eq!(saver_step(&limited(vec![1000]), true, false, &mut r), None);
        assert_eq!(r, None);
        assert_eq!(saver_step(&limited(vec![500, 1000]), true, false, &mut r), Some(3));
        // a pending restore waits while the connection does not take the rates
        let mut r = Some(4);
        assert_eq!(saver_step(&State { battery: Some(Battery { percent: Some(80), charging: true, ..Battery::now() }), ..limited(vec![1000]) }, true, false, &mut r), None);
        assert_eq!(r, Some(4));
    }

    fn preset(driver: &str, s: Settings) -> Preset {
        Preset { name: "p".into(), settings: s, buttons: [[0x20, 1, 0, 0]; 8], driver: driver.into(), light: None, own_buttons: true, rate_hz: None, own_rate: true }
    }

    fn exact(hz: u16) -> crate::driver::StoredHz {
        crate::driver::StoredHz { hz, exact: true }
    }

    /// 1.0.7 stored the Hz of the driver's static list next to the index into the list of the mouse. The files it wrote for
    /// an MCHOSE without 125 Hz and a Vancer still give the polling they were saved with: preset, history and per-app rule.
    #[test]
    fn polling_saved_by_1_0_7() {
        // (caps id, list of the mouse, saved index, Hz 1.0.7 wrote, real Hz)
        let vancer: &'static [u16] = &[500, 1000, 2000, 4000, 8000];
        let mchose: &'static [u16] = &[500, 1000, 2000, 4000, 8000];
        for (id, list, idx, wrote, real) in [
            ("mchose", mchose, 3u8, 1000u16, 2000u16), ("mchose", mchose, 1, 125, 500), ("mchose", mchose, 4, 2000, 4000),
            ("lamzu", vancer, 2, 250, 1000), ("lamzu", vancer, 4, 1000, 4000),
        ] {
            assert_eq!(crate::driver::rate_hz_of(id, idx), Some(wrote), "{id}: what 1.0.7 wrote");
            let mut cur = st(2, 1, Some(50), false);
            cur.buttons = Some([[0x20, 1, 0, 0]; 8]);
            let mut c = cur.caps.clone().unwrap();
            (c.id, c.rates_hz) = (id, list);
            cur.caps = Some(c);
            let set = Settings { rate_idx: idx, ..cur.settings.clone().unwrap() };
            let b = [[0x20, 1, 0, 0]; 8];
            let old = serde_json::json!({
                "presets": [{ "name": "p", "settings": set, "buttons": b, "driver": id, "own_buttons": true, "rate_hz": wrote }],
                "rule_restore": [set, b], "rule_restore_driver": id, "rule_restore_own": true, "rule_restore_hz": wrote,
            });
            let hz_after = |h: Option<crate::driver::StoredHz>, s: &Settings| {
                let (mut s, mut b) = (s.clone(), b);
                fit_to_mouse(id, h, true, &cur, &mut s, &mut b, &mut None).unwrap();
                cur.hz_of(s.rate_idx)
            };
            // loaded, saved and loaded again
            let mut p: crate::prefs::Prefs = serde_json::from_value(old).unwrap();
            for _ in 0..2 {
                p.update_loaded();
                assert_eq!(hz_after(p.presets[0].stored_hz(), &p.presets[0].settings), Some(real), "{id} preset");
                assert!(!p.rule_restore_own_rate);
                let r = p.rule_restore_hz.map(|hz| crate::driver::StoredHz { hz, exact: p.rule_restore_own_rate });
                assert_eq!(hz_after(r, &p.rule_restore.as_ref().unwrap().0), Some(real), "{id} rule");
                p = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
            }
            let path = std::env::temp_dir().join(format!("wispmouse-undo107-{}-{id}-{idx}.json", std::process::id()));
            let h = serde_json::json!([{ "t": 1, "settings": set, "buttons": b, "driver": id, "own_buttons": true, "rate_hz": wrote }]);
            std::fs::write(&path, h.to_string()).unwrap();
            let u = crate::undo::Undo::load(path.clone()).get(0).unwrap();
            let _ = std::fs::remove_file(&path);
            assert_eq!(hz_after(u.stored_hz(), &u.settings), Some(real), "{id} history");

            // saved now at 8000 Hz, which the driver's static list may not have: survives a restart
            let new = Preset { settings: Settings { rate_idx: 5, ..set.clone() }, rate_hz: cur.hz_of(5), ..preset(id, set.clone()) };
            let mut q = crate::prefs::Prefs { presets: vec![new], ..Default::default() };
            for _ in 0..2 {
                q = serde_json::from_value(serde_json::to_value(&q).unwrap()).unwrap();
                q.update_loaded();
            }
            assert_eq!(hz_after(q.presets[0].stored_hz(), &q.presets[0].settings), Some(8000));
        }
    }

    /// Same mouse, another list (its model or receiver changed): the stored Hz counts, not the position in the list.
    #[test]
    fn stored_hz_beats_the_index() {
        let mut cur = st(2, 1, Some(50), false);
        cur.caps.as_mut().unwrap().rates_hz = &[500, 1000, 2000];
        let fit = |idx, hz: Option<u16>| {
            let mut s = Settings { rate_idx: idx, ..cur.settings.clone().unwrap() };
            let mut b = [[0x20, 1, 0, 0]; 8];
            fit_to_mouse("spirit", hz.map(exact), true, &cur, &mut s, &mut b, &mut None).map(|_| s.rate_idx)
        };
        assert_eq!(fit(4, Some(1000)), Ok(2));
        assert_ne!(fit(7, Some(8000)), Ok(7), "never the position");
    }

    #[test]
    fn fit_issue_mirrors_the_window() {
        let cur = st(2, 4, Some(50), false); // Spirit: 6 stages, 125..1000 Hz
        let base = cur.settings.clone().unwrap();
        let fits = |s: &Settings, d: &str| fit_issue(s, d, &cur);
        assert_eq!(fits(&base, "spirit"), None);
        // stage count
        assert!(fits(&Settings { dpi_count: 4, ..base.clone() }, "spirit").unwrap().contains("stage DPI"));
        // DPI out of range / off step; the value the mouse already holds passes
        let mut s = base.clone();
        s.dpi[0] = 30000;
        assert!(fits(&s, "spirit").unwrap().contains("30000"));
        // rate index beyond the list, or not taken over this connection
        assert!(fits(&Settings { rate_idx: 9, ..base.clone() }, "spirit").unwrap().contains("polling"));
        let cable = State { limits: Some(crate::driver::Limits { rates_hz: Some(vec![1000]), ..Default::default() }), ..cur.clone() };
        assert!(fit_issue(&Settings { rate_idx: 3, ..base.clone() }, "spirit", &cable).is_some());
        assert_eq!(fit_issue(&base, "spirit", &cable), None);
        // 0 = KEEP on the same model
        let mut keep = base.clone();
        keep.dpi[3] = 0;
        keep.rate_idx = 0;
        assert_eq!(fits(&keep, "spirit"), None);
        // ... but from another model it is refused unless filled from this mouse first
        assert!(fits(&keep, "razer").is_some());
        // debounce outside the mouse's range
        assert!(fits(&Settings { debounce_ms: 99, ..base.clone() }, "spirit").unwrap().contains("debounce"));
        // debounce 255 (unreadable, kept): fine from this model, refused from another unless this mouse has 255 too
        assert_eq!(fits(&Settings { debounce_ms: DEB_KEEP, ..base.clone() }, "spirit"), None);
        assert!(fits(&Settings { debounce_ms: DEB_KEEP, ..base.clone() }, "razer").unwrap().contains("tidak terbaca"));
        // a mouse without debounce ignores the stored value
        let mut nodeb = cur.clone();
        nodeb.caps = cur.caps.clone().map(|c| crate::driver::Caps { debounce_max: 0, ..c });
        assert_eq!(fit_issue(&Settings { debounce_ms: 8, ..base.clone() }, "razer", &nodeb), None);
        // a driver that refuses every write takes no preset, not even one that equals the mouse
        let mut ro = cur.clone();
        ro.caps.as_mut().unwrap().onboard.read_only = true;
        assert_eq!(fit_issue(&base, "spirit", &ro).as_deref(), Some("mouse ini hanya bisa dibaca"));
        // nothing read yet: no verdict (the caller refuses on its own)
        assert_eq!(fit_issue(&base, "spirit", &State { settings: None, ..cur.clone() }), None);
        // a mouse that does not tell its highest DPI (0): the caps' limit counts, both ways
        let c = cur.caps.clone().unwrap();
        let fw = crate::protocol::Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: String::new(), max_dpi: 0 };
        let quiet = State { firmware: Some(fw), limits: None, ..cur.clone() };
        let at = |d: u16| Settings { dpi: { let mut v = base.dpi; v[0] = d; v }, ..base.clone() };
        assert_ne!(quiet.settings.as_ref().unwrap().dpi[0], c.dpi_max);
        assert_eq!(fit_issue(&at(c.dpi_max), "spirit", &quiet), None);
        assert!(fit_issue(&at(c.dpi_max + c.dpi_step), "spirit", &quiet).is_some());
    }

    #[test]
    fn other_mouse_unknowns_become_this_mouses_values() {
        let mut cur = st(2, 4, Some(50), false);
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        // a Razer preset: rate and stage 4 unknown there
        let mut s = cur.settings.clone().unwrap();
        s.rate_idx = 0;
        s.dpi[3] = 0;
        s.active_stage = 0;
        let mut p = preset("razer", s);
        fit_to_mouse(&p.driver, None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
        let has = cur.settings.as_ref().unwrap();
        assert_eq!((p.settings.rate_idx, p.settings.dpi[3], p.settings.active_stage), (has.rate_idx, has.dpi[3], has.active_stage));
        // the same model keeps its zeros (KEEP for its driver)
        let mut s = has.clone();
        s.rate_idx = 0;
        let mut same = preset("spirit", s);
        fit_to_mouse(&same.driver, None, true, &cur, &mut same.settings, &mut same.buttons, &mut None).unwrap();
        assert_eq!(same.settings.rate_idx, 0);
        // a preset this mouse cannot take is refused before anything is sent
        let mut bad = preset("spirit", Settings { dpi_count: 3, ..has.clone() });
        assert!(fit_to_mouse(&bad.driver, None, true, &cur, &mut bad.settings, &mut bad.buttons, &mut None).is_err());
    }

    /// Mice number their rates differently: a setup from another mouse is matched by Hz.
    #[test]
    fn polling_from_another_mouse_goes_by_hz() {
        let mut cur = st(2, 1, Some(50), false); // Spirit at 125 Hz
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        let rate = |driver: &str, idx: u8| {
            let mut p = preset(driver, Settings { rate_idx: idx, ..cur.settings.clone().unwrap() });
            fit_to_mouse(&p.driver, None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
            p.settings.rate_idx
        };
        assert_eq!((rate("razer", 2), rate("razer", 3)), (3, 4)); // 500 and 1000 Hz
        assert_eq!(rate("razer", 5), 1); // 4000 Hz: the Spirit keeps its own
        assert_eq!(rate("razer-basilisk", 3), 4);
        assert_eq!(rate("spirit", 3), 3);
    }

    #[test]
    fn a_reread_is_quiet_about_settings_only() {
        let mut o = Observer::default();
        assert_eq!(o.on_state(&st(3, 4, Some(50), false)), None);
        let woke = st(1, 2, Some(50), false); // other stage and polling after it was switched off
        o.skip_settings(&woke);
        assert_eq!(o.on_state(&woke), None);
        let low = st(2, 4, Some(5), false);
        o.skip_settings(&low);
        assert_eq!(o.on_state(&low).unwrap().kind, Kind::Warn);
        assert_eq!(o.on_state(&st(3, 4, Some(5), false)).unwrap().kind, Kind::Dpi); // the user again
    }

    /// What the source mouse cannot set is a stand-in in its presets; 250 Hz has no index on a Razer any more but its Hz.
    #[test]
    fn stand_ins_from_another_mouse_are_not_written() {
        let mut cur = st(2, 1, Some(50), false);
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        {
            let s = cur.settings.as_mut().unwrap();
            (s.debounce_ms, s.scroll_reversed) = (6, true);
        }
        let put = |driver: &str, hz: Option<u16>, s: Settings| {
            let mut p = preset(driver, s);
            fit_to_mouse(driver, hz.map(exact), true, &cur, &mut p.settings, &mut p.buttons, &mut None).map(|_| p.settings)
        };
        let base = Settings { rate_idx: 0, debounce_ms: 0, scroll_reversed: false, ..cur.settings.clone().unwrap() };
        let got = put("razer", Some(250), base.clone()).unwrap();
        assert_eq!((got.rate_idx, got.debounce_ms, got.scroll_reversed), (2, 6, true));
        let got = put("noir-m1nex", None, Settings { debounce_ms: DEB_KEEP, ..base.clone() }).unwrap();
        assert_eq!((got.rate_idx, got.debounce_ms), (1, 6));
        // ICARUS has a scroll direction: that one is real
        assert!(!put("icarus-v2", None, Settings { debounce_ms: 8, ..base }).unwrap().scroll_reversed);
    }

    /// A mouse whose DPI may not be written (`dpi_readonly`, an ATK model with an unknown sensor) keeps its own DPI
    /// and stage count; polling still comes from the preset.
    #[test]
    fn readonly_dpi_keeps_the_mouse_dpi() {
        let mut cur = st(2, 1, Some(50), false);
        cur.caps = Some(crate::driver::compx_brands::ATK_BASIC.clone());
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        let have = cur.settings.clone().unwrap();
        let mut p = preset("atk-unknown", Settings { dpi_count: 1, dpi: crate::protocol::stages([12345]), ..have.clone() });
        fit_to_mouse("atk-unknown", None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
        assert_eq!((p.settings.dpi, p.settings.dpi_count), (have.dpi, have.dpi_count));
        assert!(crate::driver::compx_brands::ATK_BASIC.onboard.dpi_readonly && !crate::driver::NO_ONBOARD.dpi_readonly);
    }

    /// A mouse that keeps polling, stages, buttons and lights in its profile (G PRO Wireless, G703): presets, undo and app
    /// rules leave them as they are, and the battery saver has nothing to switch.
    #[test]
    fn what_a_profile_stores_is_not_taken_from_a_preset() {
        let caps = crate::driver::logitech::stored_caps().into_iter().find(|(n, _)| *n == "G703").unwrap().1;
        let mut cur = st(1, 4, Some(10), false);
        cur.caps = Some(caps.clone());
        cur.buttons = Some(crate::protocol::DEFAULT_BUTTONS);
        let have = cur.settings.clone().unwrap();
        let mut p = preset("logitech", Settings { rate_idx: 2, dpi: crate::protocol::stages([12000]), dpi_count: 1, ..have.clone() });
        let mut light = Some(Light::default());
        fit_to_mouse("logitech", None, true, &cur, &mut p.settings, &mut p.buttons, &mut light).unwrap();
        assert_eq!((p.settings.rate_idx, p.settings.dpi, p.settings.dpi_count), (have.rate_idx, have.dpi, have.dpi_count));
        assert_eq!((p.buttons, light), (crate::protocol::DEFAULT_BUTTONS, None));
        assert_eq!(saver_step(&cur, true, false, &mut None), None);
        // the same mouse without the rule does take the 500 Hz
        cur.caps.as_mut().unwrap().onboard.rate_on_save = false;
        assert!(saver_step(&cur, true, false, &mut None).is_some());
    }

    /// A setup from one PAW3955 Master on another: extras it has not (receiver light, angle on CID 2), did not read (long
    /// range here) or does not take (sensor mode MAX) are left out, and the rest is applied. The window's own choices do
    /// not come through here, so they are still refused by the driver.
    #[test]
    fn atk_3955_setup_from_another_model() {
        use crate::driver::{check_settings, compx_brands::{a9_air_plus_caps, caps_3955_of}};
        let mut cur = st(4, 2, Some(50), false);
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        let put = |cur: &State, extras: &[(&str, u16)]| {
            let mut s = cur.settings.clone().unwrap();
            s.extras = extras.iter().map(|&(k, v)| (k.to_string(), v)).collect();
            s.dpi[0] = 1650;
            let (stored, mut b) = (s.clone(), cur.buttons.unwrap());
            fit_to_mouse("atk-3955", None, true, cur, &mut s, &mut b, &mut None).unwrap();
            assert_eq!(s.dpi[0], 1650, "the rest is still applied");
            let c = cur.caps.as_ref().unwrap();
            check_settings(c, c.dpi_max, &s, cur.settings.as_ref().unwrap()).unwrap();
            (s.extras, check_settings(c, c.dpi_max, &stored, cur.settings.as_ref().unwrap()))
        };
        let map = |e: &[(&str, u16)]| e.iter().map(|&(k, v)| (k.to_string(), v)).collect::<std::collections::BTreeMap<_, _>>();
        let saved = [("sensor_mode", 2), ("motion_sync", 1), ("ripple", 1), ("angle_tune", 5), ("bhop", 200), ("far_distance", 1), ("dongle_led", 1)];
        // CID 2 over the cable: no angle, bhop, light or MAX; its long range was not read
        cur.caps = Some(caps_3955_of(2, 129, false).clone());
        cur.settings.as_mut().unwrap().extras = map(&[("sensor_mode", 1), ("motion_sync", 0), ("ripple", 0)]);
        let (extras, direct) = put(&cur, &saved);
        assert_eq!(extras, map(&[("sensor_mode", 1), ("motion_sync", 1), ("ripple", 1)]));
        assert!(direct.is_err(), "the same, chosen in the window");
        // the A9 Air + has them all, but its angle was not read
        cur.caps = Some(a9_air_plus_caps().clone());
        cur.settings.as_mut().unwrap().extras =
            map(&[("sensor_mode", 0), ("motion_sync", 0), ("ripple", 0), ("bhop", 0), ("far_distance", 0), ("dongle_led", 0)]);
        let want: Vec<_> = saved.into_iter().filter(|(k, _)| *k != "angle_tune").collect();
        assert_eq!(put(&cur, &saved).0, map(&want));
    }

    /// A Logitech preset from before 16/12 knows no scroll direction: the mouse keeps its own; a newer one sets it.
    #[test]
    fn old_logitech_preset_keeps_the_scroll_direction() {
        let mut cur = st(2, 1, Some(50), false);
        cur.caps = Some(crate::driver::logitech::CAPS.clone());
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        cur.settings.as_mut().unwrap().scroll_reversed = true;
        let put = |own: bool| {
            let mut p = preset("logitech", Settings { scroll_reversed: false, ..cur.settings.clone().unwrap() });
            fit_to_mouse("logitech", None, own, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
            p.settings.scroll_reversed
        };
        assert!(put(false));
        assert!(!put(true));
    }

    /// A preset of a mouse with one DPI does not take away the stages of a mouse that can have fewer.
    #[test]
    fn one_dpi_preset_keeps_the_stages() {
        let mut cur = st(3, 4, Some(50), false);
        cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
        let mut razer = crate::driver::caps_of("razer").unwrap().clone();
        cur.caps = Some(razer.clone());
        let has = cur.settings.clone().unwrap();
        let one = Settings { dpi_count: 1, active_stage: 1, dpi: crate::protocol::stages([1250]), ..has.clone() };
        let put = |driver: &str, cur: &State, mut b: [Button; 8]| {
            let mut s = one.clone();
            fit_to_mouse(driver, None, true, cur, &mut s, &mut b, &mut None).map(|_| s)
        };
        for (driver, b) in [("razer", [crate::driver::UNKNOWN_BUTTON; 8]), ("logitech", crate::protocol::DEFAULT_BUTTONS)] {
            let s = put(driver, &cur, b).unwrap();
            assert_eq!((s.dpi_count, s.active_stage, s.dpi[2], s.dpi[0]), (has.dpi_count, 3, 1250, has.dpi[0]), "{driver}");
        }
        // saved by the user with one stage since: that is what they get
        assert_eq!(put("razer", &cur, crate::protocol::DEFAULT_BUTTONS).unwrap().dpi_count, 1);
        // a mouse with a fixed number of stages still refuses it
        razer.onboard.stages_editable = false;
        cur.caps = Some(razer);
        assert!(put("logitech", &cur, crate::protocol::DEFAULT_BUTTONS).is_err());
    }

    /// The saver lowered 1000 Hz when that was number 4 in the list; it puts back 1000 Hz, not number 4.
    #[test]
    fn saver_puts_back_1000_hz_after_a_list_change() {
        let mut s = st(1, 2, Some(80), true);
        let razer = crate::driver::all().iter().map(|d| d.caps()).find(|c| c.id == "razer").unwrap();
        s.caps = Some(razer.clone());
        assert_eq!(s.rate_hz(), Some(500));
        let mut restore = Some(4);
        assert_eq!(saver_step(&s, true, false, &mut restore), Some(3));
        assert_eq!(restore, None);
    }

    #[test]
    fn single_dpi_mouse_takes_the_active_stage() {
        let mut cur = st(1, 4, Some(50), false);
        {
            let s = cur.settings.as_mut().unwrap();
            s.dpi_count = 1;
            s.dpi = crate::protocol::stages([800, 0, 0, 0, 0, 0]);
        }
        let p = preset("spirit", st(3, 4, None, false).settings.unwrap()); // stage 3 = 1600 DPI
        assert_eq!(fit_issue(&p.settings, &p.driver, &cur), None);
        let (s, _) = merge(&p, cur.settings.as_ref().unwrap(), &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false);
        assert_eq!((s.dpi_count, s.active_stage, s.dpi[0]), (1, 1, 1600));
        // stage unknown in the preset: the mouse keeps its DPI
        let mut p0 = p.clone();
        p0.settings.active_stage = 0;
        assert_eq!(merge(&p0, cur.settings.as_ref().unwrap(), &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.dpi[0], 800);
    }

    /// A mouse whose number of DPI stages can be set takes a preset with another number, up to its limit.
    #[test]
    fn preset_with_other_stage_count() {
        let mut cur = st(1, 4, None, false);
        cur.settings.as_mut().unwrap().dpi_count = 1;
        let p = preset("spirit", st(3, 4, None, false).settings.unwrap());
        let (cs, cb) = (cur.settings.clone().unwrap(), [[0x20, 1, 0, 0]; 8]);
        assert_eq!(merge(&p, &cs, &cb, &[], false).0.dpi_count, 1);
        let mut c = crate::driver::spirit::CAPS.clone();
        c.onboard.stages_editable = true;
        cur.caps = Some(c.clone());
        assert_eq!(fit_issue(&p.settings, "spirit", &cur), None);
        let s = merge(&p, &cs, &cb, &[], true).0;
        assert_eq!((s.dpi_count, s.active_stage, s.dpi), (p.settings.dpi_count, 3, p.settings.dpi));
        assert!(crate::driver::check_settings(&c, 16000, &s, &cs).is_ok());
        let seven = Settings { dpi_count: 7, ..p.settings.clone() };
        assert!(crate::driver::check_settings(&c, 16000, &seven, &cs).unwrap_err().contains("1..6"));
        c.onboard.stages_editable = false;
        assert!(crate::driver::check_settings(&c, 16000, &s, &cs).is_err());
    }

    /// Stored before Wispmouse read this mouse's buttons: each stays as the mouse has it.
    #[test]
    fn old_onboard_setup_keeps_the_mouses_buttons() {
        let mut cur = st(1, 3, None, false);
        cur.caps = Some(crate::driver::compx::CAPS_SPIRIT_PRO.clone());
        let mine = [[0x10, 1, 6, 0]; 8];
        cur.buttons = Some(mine);
        let mut s = cur.settings.clone().unwrap();
        let mut b = crate::driver::loaded_buttons("spirit-pro", false, crate::protocol::DEFAULT_BUTTONS);
        fit_to_mouse("spirit-pro", None, true, &cur, &mut s, &mut b, &mut None).unwrap();
        assert_eq!(b, mine);
        let mut light = Some(Light::default());
        let mut b = crate::protocol::DEFAULT_BUTTONS;
        fit_to_mouse("spirit-pro", None, true, &cur, &mut s, &mut b, &mut light).unwrap();
        assert_eq!((b, light.is_some()), (crate::protocol::DEFAULT_BUTTONS, true));
        fit_to_mouse("iris", None, true, &cur, &mut s, &mut b, &mut light).unwrap();
        assert_eq!((b, light), (mine, None), "another model: neither buttons nor light");
    }
}
