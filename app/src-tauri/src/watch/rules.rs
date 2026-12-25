//! Presets, and the per-app rules that apply them.

use super::*;
use crate::prefs::AppRule;

/// An app rule (game) currently has its preset applied; the battery saver stays out of its way.
pub static RULE_ACTIVE: AtomicBool = AtomicBool::new(false);

/// The mouse this was read from is connected, but another one is in use.
pub(super) fn waits_elsewhere(driver: &str, st: &State) -> bool {
    !same_mouse(driver, st) && st.mice.iter().any(|m| !m.active && m.driver == driver)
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
    let left = crate::commands::macros::unbind_unsaved(app, profile, &mut b)?; // a macro bound in the preset may have been deleted since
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

/// Per-app profiles: when an app from the rules has been in front for a moment, its preset is applied;
/// when you leave it, the settings from before are put back. The delay avoids writing the mouse's
/// flash on every quick Alt+Tab.
pub fn start_app_rules(app: AppHandle) {
    let _ = std::thread::Builder::new().name("app-rules".into()).spawn(move || {
        let mut rules = AppRules::new(app);
        loop {
            std::thread::sleep(Duration::from_secs(1));
            rules.step();
        }
    });
}

/// How long an app must be in front before its preset is applied.
const SETTLE: Duration = Duration::from_secs(3);

struct AppRules {
    app: AppHandle,
    /// rule exe currently in front (lowercase)
    pending: Option<String>,
    since: Instant,
    /// rule exe whose preset is applied
    active: Option<String>,
    /// grows while putting the old setup back fails
    wait: Duration,
    /// the setup from before the first preset
    restore: Option<(Settings, [Button; 8])>,
}

impl AppRules {
    fn new(app: AppHandle) -> Self {
        let restore = app.state::<Store>().get().rule_restore;
        let mut active = None;
        if restore.is_some() {
            // the app quit while a rule preset was on the mouse: act as if that rule is still active,
            // so leaving it (or no rule app in front at start) puts the old settings back once
            active = Some(String::new());
            RULE_ACTIVE.store(true, Ordering::Relaxed);
        }
        AppRules { app, pending: None, since: Instant::now(), active, wait: SETTLE, restore }
    }

    /// One look, every second. Whatever cannot be done now is tried again at the next one.
    fn step(&mut self) {
        let rules = self.app.state::<Store>().get().rules;
        if rules.is_empty() && self.active.is_none() {
            return;
        }
        let fg = crate::winutil::foreground_exe().map(|s| s.to_lowercase());
        let hit = fg.and_then(|exe| rules.iter().find(|r| r.exe.to_lowercase() == exe).map(|_| exe));
        if hit != self.pending {
            self.pending = hit;
            self.since = Instant::now();
            self.wait = SETTLE;
        }
        if self.pending == self.active || self.since.elapsed() < self.wait {
            return;
        }
        let dev = self.app.state::<Handle>().inner().clone();
        let st = dev.snapshot();
        if !(st.connected && st.responding && !st.official_app) {
            return; // try again when the mouse is reachable
        }
        if self.restore.is_some() {
            let p = self.app.state::<Store>().get();
            // the setup to put back belongs to another onboard profile: wait until the mouse is on it again
            if p.rule_restore_profile.is_some() && p.rule_restore_driver == driver_id(&st) && p.rule_restore_profile != st.profile {
                return;
            }
        }
        match self.pending.clone() {
            Some(exe) => self.enter(&exe, &rules, &dev),
            None => self.leave(&dev, &st),
        }
    }

    /// An app with a rule is in front: its preset goes on the mouse.
    fn enter(&mut self, exe: &str, rules: &[AppRule], dev: &Handle) {
        let rule = rules.iter().find(|r| r.exe.to_lowercase() == exe);
        let Some(preset) = rule.and_then(|r| find_preset(&self.app, &r.preset)) else {
            self.active = self.pending.clone();
            return;
        };
        if self.active.is_none() && !self.remember(dev) {
            return;
        }
        // a preset this mouse does not take (or a write that fails) does not hold the battery saver back;
        // the rule still counts as handled, so it is not retried every second
        let ok = apply_preset(&self.app, &preset).is_ok();
        self.active = self.pending.clone();
        RULE_ACTIVE.store(ok, Ordering::Relaxed);
    }

    /// Keeps the setup the mouse has now, to put back later. False = the mouse did not answer.
    fn remember(&mut self, dev: &Handle) -> bool {
        // read the mouse first: some mice change stage/DPI with their button without telling us, and
        // a stale State would be restored later as if the user had set it
        let Ok(st) = dev.call(Cmd::Refresh) else { return false };
        if !st.responding {
            return false;
        }
        if let (Some(s), Some(b)) = (st.settings.clone(), st.buttons) {
            self.restore = Some((s, crate::driver::stored_buttons(st.caps.as_ref().is_some_and(|c| c.buttons), b)));
            self.app.state::<Store>().update(|p| {
                p.rule_restore = self.restore.clone();
                p.rule_restore_driver = driver_id(&st);
                p.rule_restore_light = st.light.clone();
                p.rule_restore_profile = st.profile;
                p.rule_restore_own = true;
                p.rule_restore_hz = st.rate_hz();
                p.rule_restore_own_rate = true;
            });
        }
        true
    }

    /// No app with a rule is in front any more: the setup from before goes back.
    fn leave(&mut self, dev: &Handle, st: &State) {
        if let Some((mut s, mut b)) = self.restore.clone() {
            let saved = self.app.state::<Store>().get();
            let hz = saved.rule_restore_hz.map(|hz| crate::driver::StoredHz { hz, exact: saved.rule_restore_own_rate });
            let drv = saved.rule_restore_driver;
            if waits_elsewhere(&drv, st) {
                return; // never onto the other mouse: put back once its own is in use again
            }
            let mut light = saved.rule_restore_light;
            if fit_to_mouse(&drv, hz, saved.rule_restore_own, st, &mut s, &mut b, &mut light).is_err() {
                return; // no readings from this mouse yet: try again
            }
            let ready = crate::commands::macros::unbind_unsaved(&self.app, st.profile, &mut b);
            if ready.and_then(|_| dev.call_on(st.profile, CALL, move |r| Cmd::ApplyAll(s, b, light, Some(r)))).is_err() {
                // asleep, or on another profile: the saved setup stays, tried again later and later
                self.since = Instant::now();
                self.wait = (self.wait * 2).min(Duration::from_secs(300));
                return;
            }
            self.wait = SETTLE;
            self.restore = None;
            self.app.state::<Store>().update(|p| {
                p.rule_restore = None;
                p.rule_restore_driver.clear();
                p.rule_restore_light = None;
                p.rule_restore_profile = None;
                p.rule_restore_own = false;
                p.rule_restore_hz = None;
                p.rule_restore_own_rate = false;
            });
            popup(&self.app, Msg::new(Kind::Info, t("Profil aplikasi"), t("Setting semula")));
        }
        self.active = None;
        RULE_ACTIVE.store(false, Ordering::Relaxed);
    }
}
