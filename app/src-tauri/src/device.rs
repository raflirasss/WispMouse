//! HID worker: one thread owns the device, serializes every request, listens for DPI-button
//! notifications and polls the battery now and then. Everything mouse-specific is in driver/.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::driver::{self, Caps, Connect, Ctx, Driver};
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings};
use crate::rec;

#[cfg(test)]
mod bench;
mod commands;
mod connect;
mod handle;
mod mice;
mod state;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub use bench::Bench;
pub use connect::never_opened;
pub use handle::{Cmd, Event, Handle, Round, Tried, Try, CALL, NO_DIAGNOSE};
pub use mice::{Choice, Mouse};
pub use state::State;

use commands::*;
use connect::*;
use handle::Reply;

const RECONNECT_EVERY: Duration = Duration::from_secs(3);
const BATTERY_EVERY: Duration = Duration::from_secs(90);
/// While charging the level is polled more often, so "full" is noticed quickly.
const BATTERY_EVERY_CHARGING: Duration = Duration::from_secs(30);
const APP_CHECK_EVERY: Duration = Duration::from_secs(15);
/// Re-probe interval while the dongle is there but the mouse does not answer.
const PROBE_EVERY: Duration = Duration::from_secs(10);
const SCAN_EVERY: Duration = Duration::from_secs(4);
/// How often the list of plugged-in devices is compared, open mouse or not. One listing takes about 1 ms and opens nothing.
const PLUGS_EVERY: Duration = Duration::from_secs(1);
/// After a mouse's cable or receiver came or went (`Settle`): how often, for how long, and at least how long an answering
/// mouse is looked at (one on its receiver goes silent only a moment after its cable came in).
const SETTLE_EVERY: Duration = Duration::from_millis(2500);
const SETTLE_FOR: Duration = Duration::from_secs(45);
const SETTLE_MIN: Duration = Duration::from_secs(8);
/// A mouse whose settings were never read since it was opened is opened anew after this many probes.
const REOPEN_AFTER: u8 = 3;

const THREAD: &str = "hid";

/// `choice`: the mouse the user picked last time.
pub fn spawn(choice: Option<Choice>, on_event: impl Fn(&State, Event) + Send + 'static) -> Handle {
    note_crashes();
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(State::default()));
    let shared = state.clone();
    let round: Arc<Mutex<Round>> = Default::default();
    let kept = round.clone();
    std::thread::Builder::new()
        .name(THREAD.into())
        .spawn(move || {
            let w = Worker::new(rx, Ctx { shared, on_event: Box::new(on_event) }, driver::all(), kept);
            Worker { choice, ..w }.run()
        })
        .expect("spawn hid thread");
    Handle { tx, state, round }
}

struct Worker {
    rx: mpsc::Receiver<Cmd>,
    cx: Ctx,
    drivers: Vec<Box<dyn Driver>>,
    /// Index of the driver whose mouse is open.
    active: Option<usize>,
    /// Caps of the drivers whose official app is running (checked every APP_CHECK_EVERY).
    apps: Vec<&'static Caps>,
    /// read_battery gave a reading since this mouse was opened, so it can serve as the cheap wake-up check.
    quick: bool,
    /// The `State.error` a connect round left while no mouse opened (a driver saying why the PID it saw is not
    /// usable: `dell::scan_note`, Failed), with the index of the driver that set it. See `connect`.
    scan_error: Option<(usize, String)>,
    /// Shared with `Handle::round`.
    round: Arc<Mutex<Round>>,
    /// The next connect round is due now (`Cmd::Reconnect`, or something was plugged in or pulled out).
    reconnect: bool,
    /// The plugged-in HID paths at the last look; None = not looked yet.
    paths: Option<Vec<String>>,
    settle: Option<Settle>,
    /// Probes that did not get the settings since the mouse was opened.
    unread: u8,
    /// More than one device that may be a mouse (`mice.rs`): those devices, the mouse the user picked, when to look again,
    /// and where a second set of drivers comes from.
    units: Vec<mice::Unit>,
    choice: Option<Choice>,
    survey_at: Option<Instant>,
    make: fn() -> Vec<Box<dyn Driver>>,
}

/// Where the worker panicked last ("src/driver/x.rs:12"), for the report. Not the message: it may hold a value.
static CRASH: Mutex<Option<String>> = Mutex::new(None);

pub fn last_crash() -> Option<String> {
    CRASH.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn note_crashes() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some(THREAD) {
            *CRASH.lock().unwrap_or_else(|e| e.into_inner()) = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        }
        usual(info);
    }));
}

/// A cable or receiver just came or went. The mouse links again within seconds, so it is asked every few seconds with no
/// wait of an earlier silence in the way, until it answers or `SETTLE_FOR` has passed. Then the usual intervals are back.
#[derive(Clone, Copy)]
struct Settle {
    since: Instant,
    next: Instant,
}

/// When the looks of `Worker::keep_up` are due.
struct Due {
    probe: Instant,
    battery: Instant,
}

impl Worker {
    fn new(rx: mpsc::Receiver<Cmd>, cx: Ctx, drivers: Vec<Box<dyn Driver>>, round: Arc<Mutex<Round>>) -> Worker {
        Worker { rx, cx, drivers, active: None, apps: Vec::new(), quick: false, scan_error: None, round, reconnect: false, paths: None, settle: None, unread: 0, units: Vec::new(), choice: None, survey_at: None, make: driver::all }
    }

    /// Until the app ends. A driver that panics (an answer it did not expect) must not end this thread: no mouse would be
    /// seen again before the app is started anew, and nothing would say why.
    fn run(mut self) {
        while self.guarded(Self::work).is_none() {
            std::thread::sleep(RECONNECT_EVERY);
        }
    }

    /// Runs `f`; None = it panicked. Then every device is let go, and the next round opens the mouse as at the start.
    fn guarded<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        let r = catch_unwind(AssertUnwindSafe(|| f(self))).ok();
        if r.is_none() {
            self.cx.recover();
            self.round.clear_poison();
            // the mice are looked at anew, in case that is what went wrong
            self.units.clear();
            crate::hid::see(crate::hid::See::All);
            self.active = None;
            for d in &mut self.drivers {
                let _ = catch_unwind(AssertUnwindSafe(|| d.release()));
            }
            (self.quick, self.settle, self.reconnect) = (false, None, true);
            rec::mark("pembaca mouse berhenti karena error, mulai lagi");
            // whatever listens may be what panicked
            let _ = catch_unwind(AssertUnwindSafe(|| self.cx.update(|s| s.responding = false)));
        }
        r
    }

    fn work(&mut self) {
        let mut next_connect = Instant::now();
        let mut next_app_check = Instant::now();
        let mut next_scan = Instant::now() + SCAN_EVERY;
        let mut next_plugs = Instant::now();
        let mut due = Due { probe: Instant::now() + PROBE_EVERY, battery: Instant::now() + self.battery_interval() };
        loop {
            let now = Instant::now();
            if now >= next_plugs {
                let paths = crate::hid::all_paths();
                // a computer that is slow at listing gets fewer looks: never more than 2 % of the time
                next_plugs = Instant::now() + PLUGS_EVERY.max(now.elapsed() * 50);
                self.plugs(now, paths);
            }
            // plugging / unplugging the cable or dongle: reconnect so the best path and the charging flag follow
            if now >= next_scan {
                next_scan = now + SCAN_EVERY;
                if let Some(d) = self.drv() {
                    if d.plug_changed() {
                        self.release();
                        self.reconnect = true;
                    }
                }
            }
            if now >= next_app_check {
                next_app_check = now + APP_CHECK_EVERY;
                self.check_official_apps();
            }
            // mice an official app holds are skipped inside connect(); every other mouse still connects
            if self.active.is_none() && (std::mem::take(&mut self.reconnect) || (self.settle.is_none() && now >= next_connect)) {
                next_connect = now + RECONNECT_EVERY;
                if self.connect() {
                    self.with(|d, cx| d.read_all(cx));
                    due.battery = Instant::now() + self.battery_interval();
                }
                self.settle_later(now);
            } else if self.settle_tick(now) {
                due.battery = Instant::now() + self.battery_interval();
            }
            self.survey_tick(now);
            match self.rx.recv_timeout(Duration::from_millis(60)) {
                Ok(cmd) => self.handle(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            self.with(|d, cx| d.pump(cx));
            self.keep_up(Instant::now(), &mut due);
        }
    }

    /// The regular looks at an open mouse, when they are due: does it still answer, and its battery.
    fn keep_up(&mut self, now: Instant, due: &mut Due) {
        // mouse went quiet (asleep / out of range) or its settings are still missing: a check every 10 s notices it
        // waking, instead of waiting up to 90 s for the battery tick. Nothing extra runs while it answers.
        if self.active.is_some() && self.settle.is_none() && now >= due.probe {
            self.probe(now, due);
        }
        if self.active.is_some() && now >= due.battery {
            self.battery_tick(now, due);
        }
    }

    /// Asks a mouse that is silent, or was never read, whether it answers now.
    fn probe(&mut self, now: Instant, due: &mut Due) {
        due.probe = now + PROBE_EVERY;
        let st = self.state();
        if !st.responding && self.quick {
            // its battery read answers: one short try (a full read of a sleeping mouse blocks for seconds)
            if let Some(b) = self.with(|d, cx| d.read_battery(cx)).flatten() {
                self.cx.update(|s| {
                    s.battery = Some(b.keep(s.battery.as_ref()));
                    s.responding = true;
                });
                due.battery = now; // full tick now: re-reads settings / model if still missing
                // what went wrong while it was silent is over once it is read again
                if st.error.is_some() {
                    self.with(|d, cx| d.read_all(cx));
                }
            }
        } else if needs_probe(&st) {
            // no battery reading from this mouse (yet): a full read, which marks it responding when it answers
            self.with(|d, cx| d.read_all(cx));
            due.battery = now + self.battery_interval();
            // never read since it was opened: what the driver learned while opening may be from a receiver without its
            // mouse, so all of it is done again, as when the app starts
            let st = self.state();
            if self.active.is_some() && st.settings.is_none() && st.caps.is_some_and(|c| c.settings) {
                self.unread += 1;
                if self.unread >= REOPEN_AFTER {
                    self.release();
                    self.forget_waits();
                    self.reconnect = true;
                }
            }
        }
    }

    fn battery_tick(&mut self, now: Instant, due: &mut Due) {
        due.battery = now + self.battery_interval();
        // a sleeping mouse simply does not answer; retry the full read when it wakes
        if self.state().settings.is_none() {
            self.with(|d, cx| d.read_all(cx));
            return;
        }
        match self.with(|d, cx| d.read_battery(cx)) {
            Some(Some(b)) => {
                self.quick = true;
                self.cx.update(|s| {
                    s.battery = Some(b.keep(s.battery.as_ref()));
                    s.responding = true;
                });
                self.with(|d, cx| d.refresh_model(cx));
            }
            // no answer from a mouse whose battery read answered before: it went to sleep / out of range
            Some(None) if self.quick && silent_means_asleep(&self.state()) => {
                self.cx.update(|s| s.responding = false);
            }
            // it counts as awake, but this path gives no level (some drivers over the cable)
            Some(None) if self.active.is_some() && self.state().responding => self.cx.level_is_old(),
            _ => {}
        }
    }

    /// Compares the plugged-in devices with the last look. Only a device some driver could open counts, so a keyboard or a
    /// USB stick does nothing. A mouse that answers stays open, unless its own driver says its path changed.
    fn plugs(&mut self, now: Instant, paths: Vec<String>) {
        let Some(old) = self.paths.replace(paths) else { return self.mice_changed(now) };
        let new = self.paths.as_deref().unwrap_or(&[]);
        let moved = old.iter().filter(|p| !new.contains(p)).chain(new.iter().filter(|p| !old.contains(p)));
        let ids: Vec<(u16, u16)> = moved.filter_map(|p| crate::hid::path_ids(p)).collect();
        if !ids.iter().any(|id| self.ours(id)) {
            return;
        }
        rec::mark("kabel atau receiver berubah");
        let answers = self.active.is_some() && self.state().responding;
        // whatever the driver itself makes of it, a device that was pulled out is not open any more
        let gone: Vec<&String> = old.iter().filter(|p| !new.contains(p)).collect();
        let pulled = crate::hid::is_open(&gone);
        if self.drv().is_some_and(|d| d.plug_changed()) || pulled || !answers {
            self.release();
            self.reconnect = true;
        }
        self.forget_waits();
        self.settle = Some(Settle { since: now, next: now + SETTLE_EVERY });
        self.mice_changed(now);
    }

    /// Every driver but the open one (`Driver::forget_waits`).
    fn forget_waits(&mut self) {
        for (i, d) in self.drivers.iter_mut().enumerate() {
            if self.active != Some(i) {
                d.forget_waits();
            }
        }
    }

    /// The next look counts from the end of this one, so commands that came in meanwhile get their turn first.
    fn settle_later(&mut self, now: Instant) {
        if let Some(s) = &mut self.settle {
            s.next = now.max(Instant::now()) + SETTLE_EVERY;
        }
    }

    /// One step of `Settle` when it is due; true = the mouse was asked something. Only reads that connecting and probing
    /// send anyway. A silent mouse is let go and opened again: the cable may be the way to it now.
    fn settle_tick(&mut self, now: Instant) -> bool {
        let Some(s) = self.settle.filter(|s| now >= s.next) else { return false };
        let age = now.saturating_duration_since(s.since);
        if age >= SETTLE_FOR {
            self.settled(now);
            return false;
        }
        if self.active.is_some() && self.state().responding {
            self.look();
            let st = self.state();
            if self.active.is_none() || !st.responding {
                // the next step opens it again; not in this one, which already waited for its silence
                self.settle = Some(Settle { next: now, ..s });
                return true;
            }
            if age >= SETTLE_MIN && !needs_probe(&st) {
                self.settled(now);
                return true;
            }
        } else {
            self.release();
            self.forget_waits();
            let paths = self.paths.clone().unwrap_or_default();
            if self.connect_from(&paths) {
                self.with(|d, cx| d.read_all(cx));
            }
        }
        self.settle_later(now);
        true
    }

    /// Does the open mouse still answer? The battery when that is known to work, else (or without an answer) a full read,
    /// which marks a silent mouse as not responding.
    fn look(&mut self) {
        if self.quick && self.state().settings.is_some() {
            if let Some(b) = self.with(|d, cx| d.read_battery(cx)).flatten() {
                return self.cx.update(|s| s.battery = Some(b.keep(s.battery.as_ref())));
            }
        }
        self.with(|d, cx| d.read_all(cx));
    }

    fn battery_interval(&self) -> Duration {
        if self.state().charging() { BATTERY_EVERY_CHARGING } else { BATTERY_EVERY }
    }

    fn state(&self) -> State {
        self.cx.state()
    }

    fn drv(&mut self) -> Option<&mut Box<dyn Driver>> {
        self.active.map(|i| &mut self.drivers[i])
    }

    /// Run `f` on the open driver. A driver that lost its device on the way is dropped, so the next
    /// connect round looks at every driver again.
    fn with<T>(&mut self, f: impl FnOnce(&mut Box<dyn Driver>, &Ctx) -> T) -> Option<T> {
        let i = self.active?;
        let r = {
            let _rec = rec::driver(self.drivers[i].caps().id, self.drivers[i].type_name());
            f(&mut self.drivers[i], &self.cx)
        };
        if !self.drivers[i].is_open() {
            self.active = None;
        }
        // mice whose buttons we can't remap get the stock layout as a stand-in, so presets, undo and the
        // window (which pair settings with buttons) work the same; it is never written (see ApplyAll)
        if !self.drivers[i].caps().buttons {
            let st = self.state();
            if st.settings.is_some() && st.buttons.is_none() {
                self.cx.update(|s| s.buttons = Some(crate::protocol::DEFAULT_BUTTONS));
            }
        }
        Some(r)
    }
}

/// No battery reading on the tick means the mouse stopped answering, for a mouse with a battery and settings (a
/// wired-only model, or a detected-only one, has nothing to read). The worker asks this only after the same
/// connection gave a reading (`Worker::quick`): drivers that never read the battery on some path (cable) return None
/// while the mouse is awake. Drivers that set `responding` themselves (spirit, logitech) are unaffected.
fn silent_means_asleep(st: &State) -> bool {
    st.responding && !st.battery_none && st.caps.as_ref().is_some_and(|c| c.battery && c.settings)
}

/// The probe does a full read while the mouse does not answer or its settings are still unknown
/// (never for a detected-only mouse, which has no settings to read). Settings without any DPI and polling rate (0 = not
/// known) are what a driver makes of an empty block that it did not refuse: asked again too.
fn needs_probe(st: &State) -> bool {
    let read = st.settings.as_ref().is_some_and(|s| s.rate_idx != 0 || s.dpi.iter().any(|&d| d != 0));
    !st.responding || (!read && st.caps.as_ref().is_none_or(|c| c.settings))
}
