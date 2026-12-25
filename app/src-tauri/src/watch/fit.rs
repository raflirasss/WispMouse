//! Making a stored setup (preset, history, per-app restore) fit the connected mouse.

use super::*;
use crate::driver::Caps;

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
    spread_one_dpi(driver, st, s, b);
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
    keep_locked_dpi(st, s, pc);
    // Logitech files from before its scroll direction was read hold "normal" as a stand-in
    if driver == "logitech" && !own {
        if let Some(cur) = &st.settings {
            s.scroll_reversed = cur.scroll_reversed;
        }
    }
    if !same_mouse(driver, st) {
        from_other_model(driver, hz, st, s, b)?;
    } else if let (Some(c), Some(cur_b)) = (&st.caps, &st.buttons) {
        // a record this app cannot name is never written: that button stays as the mouse has it
        for (b, cur) in b.iter_mut().zip(cur_b) {
            if c.unknown_button(b) {
                *b = *cur;
            }
        }
    }
    keep_known_extras(driver, st, s);
    keep_own_values(driver, st, s, b, light, pc);
    match fit_issue(s, driver, st) {
        Some(e) => Err(format!("Tidak bisa dipasang: {e}.")),
        None => Ok(()),
    }
}

/// Its DPI goes to the stage in use when the setup comes from a mouse with one DPI and no stages.
fn spread_one_dpi(driver: &str, st: &State, s: &mut Settings, b: &[Button; 8]) {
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
}

/// The stages of a mouse whose DPI cannot be written, and the stage of one that goes to "Dari PC" (`pc`).
fn keep_locked_dpi(st: &State, s: &mut Settings, pc: bool) {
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
}

/// A setup from another model: this mouse keeps its own extras, buttons and whatever the other one could not know.
fn from_other_model(driver: &str, hz: Option<crate::driver::StoredHz>, st: &State, s: &mut Settings, b: &mut [Button; 8]) -> Result<(), String> {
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
    Ok(())
}

/// 40 models share this driver id and have different extras: what this mouse has not, did not read or does not take
/// (sensor mode MAX) stays as it is here, and the rest of the setup is applied
fn keep_known_extras(driver: &str, st: &State, s: &mut Settings) {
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
}

/// What a preset never changes, because the mouse's own profile holds it or the mouse has no such setting.
fn keep_own_values(driver: &str, st: &State, s: &mut Settings, b: &mut [Button; 8], light: &mut Option<Light>, pc: bool) {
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
}

/// Logitech on its onboard profile (stages shown, DPI locked): a one-DPI setup that switches to "Dari PC" keeps its own
/// DPI, which the driver writes after the switch. `profile_mode`: 1 onboard, 2 Dari PC. `pcMode` in app/src/mouse/modes.ts mirrors it.
pub(super) fn to_pc(driver: &str, st: &State, s: &Settings) -> bool {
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
pub(super) fn same_mouse(driver: &str, st: &State) -> bool {
    let stored = if driver.is_empty() { "spirit" } else { driver };
    st.caps.as_ref().is_some_and(|c| c.id == stored)
}

/// 0 (unknown, kept as is) in a setup from another model means nothing here: use what this mouse has.
pub(super) fn fill_unknown(s: &mut Settings, cur: &Settings) {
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

/// `fit_issue` for the DPI of each stage. `single`: only the active stage's DPI is used.
fn dpi_issue(s: &Settings, st: &State, cur: &Settings, c: &Caps, other: bool, pc: bool, single: bool) -> Option<String> {
    // DPI: this connection's ranges, else the caps' ranges, else dpi_min..max by dpi_step
    let lim_ranges = st.limits.as_ref().and_then(|l| l.dpi_ranges.as_ref()).filter(|r| !r.is_empty());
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
    None
}

/// `fit_issue` for the debounce.
fn debounce_issue(s: &Settings, st: &State, cur: &Settings, c: &Caps, other: bool) -> Option<String> {
    // no debounce on this mouse: the stored value is not used (as fitIssue)
    if c.debounce_max == 0 {
        return None;
    }
    // 255 = unreadable on the mouse it came from: fine from this model (kept), else only if this mouse has 255 too
    if s.debounce_ms == DEB_KEEP {
        return (other && cur.debounce_ms != DEB_KEEP).then(|| "debounce-nya tidak terbaca di mouse asalnya".to_string());
    }
    let opts: &[u8] = st.limits.as_ref().and_then(|l| l.debounce_opts.as_deref()).unwrap_or(c.debounce_opts);
    if s.debounce_ms != cur.debounce_ms && (s.debounce_ms > c.debounce_max || (!opts.is_empty() && !opts.contains(&s.debounce_ms))) {
        return Some(format!("debounce {} ms tidak didukung mouse ini", s.debounce_ms));
    }
    None
}

/// Why stored settings (preset, history) cannot go to the connected mouse; None = they fit. Mirrors `fitIssue` in
/// app/src/core/stored.ts (stage count, DPI in this connection's ranges, rate in `limits`, debounce options), with two
/// differences: a 0 equal to what the mouse has is a KEEP on any model (after `fill_unknown`), and a single-DPI
/// mouse takes a multi-stage setup (its active stage's DPI, see `merge`). None while the mouse sent nothing yet.
pub fn fit_issue(s: &Settings, driver: &str, st: &State) -> Option<String> {
    let (Some(cur), Some(c)) = (&st.settings, &st.caps) else { return None };
    if c.onboard.read_only {
        return Some("mouse ini hanya bisa dibaca".into());
    }
    let other = !same_mouse(driver, st);
    let stages = c.takes_stages(s.dpi_count);
    let pc = to_pc(driver, st, s);
    let single = pc || cur.dpi_count == 1 && s.dpi_count != 1 && !stages;
    if s.dpi_count != cur.dpi_count && !single && !stages {
        return Some(format!("dibuat untuk mouse dengan {} stage DPI, mouse ini {}", s.dpi_count, cur.dpi_count));
    }
    if s.active_stage > s.dpi_count || (other && s.active_stage < 1 && cur.active_stage >= 1) {
        return Some("stage aktifnya tidak ada di mouse ini".into());
    }
    if let Some(e) = dpi_issue(s, st, cur, c, other, pc, single) {
        return Some(e);
    }
    let rates = c.rates_hz;
    if !rates.is_empty()
        && (s.rate_idx as usize > rates.len()
            || (other && s.rate_idx < 1 && cur.rate_idx >= 1)
            || (s.rate_idx >= 1 && !st.rate_ok(rates[s.rate_idx as usize - 1])))
    {
        return Some("polling rate-nya tidak didukung mouse ini".into());
    }
    debounce_issue(s, st, cur, c, other)
}

/// `stages`: this mouse can be set to the preset's number of DPI stages.
pub(super) fn merge(p: &Preset, cur_s: &Settings, cur_b: &[Button; 8], remappable: &[usize], stages: bool) -> (Settings, [Button; 8]) {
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
