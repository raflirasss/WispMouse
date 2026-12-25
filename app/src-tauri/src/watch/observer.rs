//! Which popup a change of State deserves.

use super::*;

/// Compares each new state with the previous one and says what deserves a popup.
pub struct Observer {
    pub(super) prev: Option<State>,
    /// lowest threshold already warned about in this discharge (0 = none)
    pub(super) warned: u8,
    /// "full" already shown in this charge
    pub(super) full_shown: bool,
    /// low battery thresholds (high, low; 0 = off) and the "charged" level, from Settings
    pub low: [u8; 2],
    pub full_at: u8,
}

/// When the last low battery warning was shown (for the "repeat while critical" reminder).
pub(super) static LAST_LOW: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub(super) fn low_msg(p: u8) -> Msg {
    Msg::new(Kind::Warn, format!("{} · {}", t("Baterai lemah"), t("segera isi daya")), format!("{p}%")).meter(Meter::Battery(p))
}

/// The "charged" popup: full at 100 %, otherwise "charged enough" at the chosen level.
pub fn full_msg(level: u8) -> Msg {
    let label = if level >= 100 { t("Baterai penuh") } else { t("Sudah cukup terisi") };
    Msg::new(Kind::Full, format!("{label} · {}", t("kabel boleh dicabut")), format!("{level}%")).meter(Meter::Battery(level))
}

impl Default for Observer {
    fn default() -> Self {
        Observer { prev: None, warned: 0, full_shown: false, low: [20, 10], full_at: 100 }
    }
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
        self.battery_msg(st, &prev).or_else(|| settings_msg(st, &prev))
    }

    /// Charging started or stopped, full, or low.
    fn battery_msg(&mut self, st: &State, prev: &State) -> Option<Msg> {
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
        None
    }
}

pub(super) fn t_mode(m: &str) -> &str {
    if m == "Kabel USB" { t("Kabel USB") } else { m }
}

/// The DPI stage or the polling rate changed.
fn settings_msg(st: &State, prev: &State) -> Option<Msg> {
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
