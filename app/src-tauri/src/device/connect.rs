//! Finding and opening the mouse: which drivers are asked, and which are kept off because an official app runs.

use super::*;

impl Worker {
    /// Ask each driver in turn; the first whose mouse opens becomes active. One HID listing per round: drivers
    /// with none of their USB ids plugged in, or held by their official app, are skipped (counted as absent).
    ///
    /// Scan errors: a driver that sees its PID but cannot use it puts the reason in `State.error` (and returns Absent
    /// or Failed). Such an error stays while that driver's USB id is plugged in (it may skip rounds, e.g. Dell's 30 s
    /// backoff, or set it again), and goes when the id is unplugged (or its official app holds it), when a mouse opens,
    /// or when anything else replaces it. Errors from elsewhere (a failed write) are not touched here.
    pub(super) fn connect(&mut self) -> bool {
        self.connect_from(&crate::hid::all_paths())
    }

    pub(super) fn connect_with(&mut self, present: &[(u16, u16)]) -> bool {
        let shown = self.state().error;
        match self.scan_error.take() {
            Some((i, e)) if shown.as_ref() == Some(&e) => {
                let c = self.drivers[i].caps();
                if blocked(&self.apps, c) || !(plugged(c, present) || family_present(self.drivers[i].family(), present)) {
                    // quietly: emitted below once the round is done (no flash if a driver sets it again)
                    self.cx.shared.lock().unwrap().error = None;
                } else {
                    self.scan_error = Some((i, e));
                }
            }
            _ => {} // replaced by another error meanwhile: not a scan error any more
        }
        let (ok, failed, setter) = self.connect_round(present);
        if ok {
            self.scan_error = None;
            return true;
        }
        let st = self.state();
        if let Some(i) = setter {
            self.scan_error = st.error.clone().map(|e| (i, e));
        }
        // the open mouse's interface came back but would not open (e.g. after plug_changed): it does not answer
        if failed && st.responding {
            self.cx.update(|s| s.responding = false);
        } else if st.error != shown {
            self.cx.emit(Event::Changed); // the old scan error went quietly: show that
        }
        false
    }

    /// One pass over the drivers: (a mouse opened, a driver saw its device but could not open it, the last driver
    /// that changed `State.error`).
    pub(super) fn connect_round(&mut self, present: &[(u16, u16)]) -> (bool, bool, Option<usize>) {
        let mut absent = true;
        let mut setter = None;
        let mut round = Vec::new();
        for i in 0..self.drivers.len() {
            let c = self.drivers[i].caps();
            let app = self.apps.iter().find(|a| overlaps(a, c)).filter(|_| plugged(c, present));
            if let Some(a) = app {
                round.push(Try { driver: c.id, result: Tried::Blocked(a.official_app.unwrap_or(a.id)), error: None, at: Instant::now() });
            }
            if blocked(&self.apps, c) || !(maybe_present(c, present) || family_present(self.drivers[i].family(), present)) {
                continue;
            }
            self.forget_limits();
            let before = self.state().error;
            crate::hid::forget_opened();
            let (answer, new) = {
                let _rec = rec::driver(c.id, self.drivers[i].type_name());
                self.cx.opening(|| self.drivers[i].connect(&self.cx))
            };
            let now = self.state().error;
            if rec::on() {
                mark_answer(c, &answer, now.as_ref().filter(|_| now != before));
            }
            let result = match answer {
                Connect::Ok => Tried::Ok,
                Connect::Failed => Tried::Failed,
                Connect::Absent => Tried::Absent,
            };
            // unchanged but this driver's own from an earlier round: it still stands (repeated, or a skipped round)
            let own = now != before || self.scan_error.as_ref().is_some_and(|(by, e)| *by == i && now.as_ref() == Some(e));
            round.push(Try { driver: c.id, result, error: now.filter(|_| own && result != Tried::Ok), at: Instant::now() });
            match answer {
                Connect::Ok => {
                    for d in &self.drivers[i + 1..] {
                        let c = d.caps();
                        if plugged(c, present) && !blocked(&self.apps, c) {
                            round.push(Try { driver: c.id, result: Tried::NotAsked, error: None, at: Instant::now() });
                        }
                    }
                    *self.round.lock().unwrap() = Some(round);
                    self.opened(i, before, new);
                    return (true, false, None);
                }
                Connect::Failed => absent = false,
                Connect::Absent => {}
            }
            if self.state().error != before {
                setter = Some(i);
            }
        }
        *self.round.lock().unwrap() = Some(round);
        if absent && (self.state().connected || self.state().cable) {
            self.cx.update(|s| {
                s.connected = false;
                s.responding = false;
                s.cable = false;
                s.unknown_model = false;
            });
        }
        (false, !absent, setter)
    }

    /// Limits and "no battery" belong to the mouse a driver is about to open (it sets them in connect/read).
    fn forget_limits(&self) {
        let st = self.state();
        if st.limits.is_some() || st.battery_none {
            self.cx.update(|s| {
                s.limits = None;
                s.battery_none = false;
            });
        }
    }

    /// Driver `i` opened its mouse. `before`: `State.error` as it was before this driver was asked.
    fn opened(&mut self, i: usize, before: Option<String>, new: driver::Readings) {
        self.active = Some(i);
        (self.quick, self.unread) = (false, 0);
        // asked again: a driver may know only now which variant it opened (no light, fewer buttons)
        let c = self.drivers[i].caps();
        let unknown = !self.drivers[i].model_known();
        let keys_blocked = crate::hid::keyboard_blocked(&crate::hid::units_in_use());
        self.cx.update(|s| {
            s.keys_blocked = keys_blocked;
            s.set_caps(c, new);
            s.unknown_model = unknown;
            s.official_app = false; // this mouse is not held by an official app
            // an error this driver did not touch was left by an earlier driver's scan: not about this mouse
            if before.is_some() && s.error == before {
                s.error = None;
            }
        });
    }

    pub(super) fn release(&mut self) {
        if let Some(i) = self.active.take() {
            let _rec = rec::driver(self.drivers[i].caps().id, self.drivers[i].type_name());
            self.drivers[i].release();
        }
    }

    /// Official apps: release the open mouse if its app (or the app of a mouse sharing its USB ids) runs, and show
    /// "official app open" only when such a mouse is open or plugged in and no other mouse is open.
    pub(super) fn check_official_apps(&mut self) {
        self.apps = official_apps_running();
        let open = self.active.map(|i| self.drivers[i].caps());
        let mut app = open.and_then(|c| self.apps.iter().copied().find(|a| overlaps(a, c)));
        if app.is_some() {
            self.release(); // stay off the device while its official app is open
        }
        if self.active.is_none() && app.is_none() && !self.apps.is_empty() {
            let all: Vec<&Caps> = self.drivers.iter().map(|d| d.caps()).collect();
            app = plugged_app(&self.apps, &all, &crate::hid::present_ids());
        }
        let st = self.state();
        if app.is_some() == st.official_app && app.is_none_or(|a| st.caps.as_ref().map(|c| c.id) == Some(a.id)) {
            return;
        }
        self.cx.update(|s| {
            s.official_app = app.is_some();
            if let Some(c) = app {
                s.connected = false;
                s.responding = false;
                s.set_caps(c, Default::default());
            }
        });
    }
}

/// How one driver's try ended, for the recording. `why`: the reason it gave.
fn mark_answer(c: &Caps, answer: &Connect, why: Option<&String>) {
    let end = match (answer, why) {
        (Connect::Ok, _) => "terhubung",
        (_, Some(e)) => e,
        (Connect::Failed, None) => "gagal",
        (Connect::Absent, None) => "bukan mouse-nya",
    };
    rec::mark(&format!("sambung {}: {end}", c.id));
}

/// Two drivers share a USB id (Spirit, NOVA Ergo v2 and ATLAS Lite all use A8A4/A8A5:2255).
pub(super) fn overlaps(a: &Caps, b: &Caps) -> bool {
    a.usb_ids.iter().any(|id| b.usb_ids.contains(id))
}

/// A running official app holds this driver's mouse (or one with the same USB ids): stay off it.
pub(super) fn blocked(apps: &[&Caps], c: &Caps) -> bool {
    apps.iter().any(|a| overlaps(a, c))
}

/// Drivers whose PID list lives outside `usb_ids` (logitech.rs keeps its own receiver/cable tables and is edited
/// separately): never skipped by the plug check. Its scan already lists HID paths only once.
pub(super) const UNFILTERED: &[&str] = &["logitech"];

/// Drivers tried when any id of these VIDs is plugged in: Noir E1/S1 PIDs are not proven (the official configurator
/// never checks one), so it matches by HID name on the YJX VIDs.
pub(super) const BY_VID: &[(&str, &[u16])] = &[("noir-yjx", &[0xA8A4, 0xA8A5])];

/// One of the driver's USB ids is plugged in (or the driver is not filtered), so its connect() is worth a try.
pub(super) fn maybe_present(c: &Caps, present: &[(u16, u16)]) -> bool {
    UNFILTERED.contains(&c.id)
        || c.usb_ids.iter().any(|id| present.contains(id))
        || BY_VID.iter().any(|(id, vids)| *id == c.id && present.iter().any(|(v, _)| vids.contains(v)))
}

/// A device of one of the family's vendors is plugged in whose USB id no driver lists (`Driver::family`): worth a
/// connect, which checks the usage page and asks the mouse who it is before opening it.
pub(super) fn family_present(family: &[(u16, u16)], present: &[(u16, u16)]) -> bool {
    !family.is_empty() && present.iter().any(|&id| family.iter().any(|(v, _)| *v == id.0) && driver::is_unlisted(id))
}

/// One of the shared ids nothing opens (`NEVER_OPENED`).
pub fn never_opened(id: (u16, u16)) -> bool {
    NEVER_OPENED.contains(&id)
}

/// One of the driver's own USB ids is plugged in (`maybe_present` without the always-asked drivers).
pub(super) fn plugged(c: &Caps, present: &[(u16, u16)]) -> bool {
    c.usb_ids.iter().any(|id| present.contains(id))
        || BY_VID.iter().any(|(id, vids)| *id == c.id && present.iter().any(|(v, _)| vids.contains(v)))
}

/// USB ids no driver opens: AERO and Ignix Xtreme share them and nothing proven tells them apart. A mouse on them is
/// never shown as one of those models, not even as held by an official app.
pub(super) const NEVER_OPENED: &[(u16, u16)] = &[(0x3554, 0xFB35), (0x3554, 0xFB36)];

/// First running official app whose mouse, or a mouse sharing its USB ids, is plugged in.
pub(super) fn plugged_app(apps: &[&'static Caps], all: &[&Caps], present: &[(u16, u16)]) -> Option<&'static Caps> {
    let here = |id: &(u16, u16)| present.contains(id) && !NEVER_OPENED.contains(id);
    apps.iter().copied().find(|a| all.iter().any(|c| overlaps(a, c) && c.usb_ids.iter().any(here)))
}

/// The caps of every driver whose official app is running.
pub(super) fn official_apps_running() -> Vec<&'static Caps> {
    let all = driver::caps_all();
    let mut found: Vec<&'static Caps> = Vec::new();
    for name in crate::winutil::processes() {
        for c in all.iter().copied().filter(|c| is_official_exe(c, &name)) {
            if !found.iter().any(|f| f.id == c.id) {
                found.push(c);
            }
        }
    }
    found
}

pub(super) fn is_official_exe(c: &Caps, name: &str) -> bool {
    c.official_exe.is_some_and(|exe| name.eq_ignore_ascii_case(exe))
}
