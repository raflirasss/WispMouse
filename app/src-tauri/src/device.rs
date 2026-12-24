//! HID worker: one thread owns the device, serializes every request, listens for DPI-button
//! notifications and polls the battery now and then. Everything mouse-specific is in driver/.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::driver::{self, Caps, Connect, Ctx, Driver};
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings};
use crate::rec;

mod mice;
pub use mice::{Choice, Mouse};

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

#[derive(Serialize, Clone, Debug, Default)]
pub struct State {
    /// The config interface (dongle or cable) is present.
    pub connected: bool,
    /// The mouse itself answered the last request (false when asleep / out of range).
    pub responding: bool,
    pub mode: Option<String>,
    /// The USB cable to the PC is plugged in (wired interface present), so the mouse is charging.
    pub cable: bool,
    pub firmware: Option<Firmware>,
    pub battery: Option<Battery>,
    pub settings: Option<Settings>,
    pub buttons: Option<[Button; 8]>,
    /// The mouse's official app is running: we stay off the device to avoid interleaved frames.
    pub official_app: bool,
    pub error: Option<String>,
    /// What the connected (or last connected) mouse supports; None before any mouse was seen.
    pub caps: Option<Caps>,
    /// What this mouse takes right now when it is narrower than caps (model, cable vs dongle, read from the mouse).
    /// Set by the driver; cleared before each connect.
    pub limits: Option<driver::Limits>,
    /// The mouse has no battery reading at all (wired-only model): the window hides the battery readout.
    pub battery_none: bool,
    /// DPI light (`Caps.onboard.lighting`); None = not read or no such control.
    pub light: Option<Light>,
    /// Active onboard profile, 1-based (`Caps.onboard.profiles`).
    pub profile: Option<u8>,
    /// The stored profile of a mouse with `Onboard::buttons_on_save`.
    pub stored: Option<driver::Stored>,
    /// The mouse came in by its protocol family and its model is not in the driver's list: only basic settings.
    pub unknown_model: bool,
    /// The mice to choose from; empty while there is only one (`device/mice.rs`).
    pub mice: Vec<Mouse>,
    /// Counts up when another of them is taken into use: two mice can have the same driver and model.
    pub switches: u32,
}

impl State {
    /// Polling rates of the mouse (empty when unknown or not adjustable).
    pub fn rates(&self) -> &'static [u16] {
        self.caps.as_ref().map(|c| c.rates_hz).unwrap_or(&[])
    }
    /// Current polling rate in Hz (`rate_idx` is a 1-based index into the mouse's rate list).
    pub fn rate_hz(&self) -> Option<u16> {
        self.hz_of(self.settings.as_ref()?.rate_idx)
    }
    /// `rate_idx` of a setup of this mouse in Hz: its caps in use, whose list can differ from the driver's static one.
    pub fn hz_of(&self, rate_idx: u8) -> Option<u16> {
        self.rates().get((rate_idx as usize).checked_sub(1)?).copied()
    }
    /// The polling can be changed at once; else it waits for the permanent save (`Onboard::rate_on_save`).
    pub fn rate_live(&self) -> bool {
        !self.caps.as_ref().is_some_and(|c| c.onboard.rate_on_save)
    }
    /// 1-based rate index of `hz`, if the mouse has it.
    pub fn rate_idx_of(&self, hz: u16) -> Option<u8> {
        self.rates().iter().position(|&r| r == hz).map(|i| i as u8 + 1)
    }
    /// Button slots this mouse lets the user change (`limits.remappable`, else its caps).
    pub fn remappable(&self) -> Vec<usize> {
        let all = self.caps.as_ref().map_or(&[][..], |c| c.onboard.remappable);
        let only = self.limits.as_ref().and_then(|l| l.remappable.as_ref());
        all.iter().copied().filter(|i| only.is_none_or(|o| o.contains(i))).collect()
    }
    /// `hz` is one of the mouse's rates and this connection takes it (`limits.rates_hz`, e.g. a cable that stays at
    /// 1000 Hz); the same rule as `rateOk` in the window.
    pub fn rate_ok(&self, hz: u16) -> bool {
        self.rates().contains(&hz) && self.limits.as_ref().and_then(|l| l.rates_hz.as_ref()).is_none_or(|r| r.contains(&hz))
    }
    /// The mouse charges: its own flag, or the USB cable is in and it has a battery. Drivers decode the flag where
    /// the mouse sends one; this covers those that only know the cable. Every reader (popups, tray, history, the
    /// fast battery poll) uses this, not `battery.charging`.
    pub fn charging(&self) -> bool {
        self.battery.as_ref().is_some_and(|b| b.charging) || (self.cable && self.battery.is_some() && !self.battery_none)
    }
    /// Active stage clamped to the stage count (1-based), for indexing `dpi`.
    pub fn stage_index(s: &Settings) -> usize {
        s.active_stage.clamp(1, s.dpi_count.clamp(1, s.dpi.len() as u8)) as usize - 1
    }
    /// Name to show for the mouse: the model when known, else the driver's generic name. Several drivers leave
    /// `Firmware.model` empty when the mouse does not tell it.
    pub fn model_name(&self) -> &str {
        match (self.firmware.as_ref().map(|f| f.model.trim()).filter(|m| !m.is_empty()), &self.caps) {
            (Some(m), _) => m,
            (None, Some(c)) => c.name,
            (None, None) => "Mouse",
        }
    }
    /// Highest DPI the mouse told; None = not told (drivers put 0 in `Firmware.max_dpi`), then the caps' limit counts.
    pub fn told_max_dpi(&self) -> Option<u16> {
        self.firmware.as_ref().map(|f| f.max_dpi).filter(|&d| d > 0)
    }
    /// Switch to `caps`; the readings of another mouse are dropped, they do not belong to this one. `new`: those the
    /// driver has just put here for the mouse it opened.
    fn set_caps(&mut self, caps: &Caps, new: driver::Readings) {
        fn keep<T>(v: &mut Option<T>, new: bool) {
            if !new {
                *v = None;
            }
        }
        // the same mouse on a new connection too: with the old settings here it would count as read (`needs_probe`), and
        // they would stay in the window until the app is started again
        keep(&mut self.settings, new.settings);
        if self.caps.as_ref().map(|c| c.id) != Some(caps.id) {
            keep(&mut self.firmware, new.firmware);
            keep(&mut self.buttons, new.buttons);
            keep(&mut self.stored, new.stored);
            keep(&mut self.battery, new.battery);
            keep(&mut self.light, new.light);
            keep(&mut self.profile, new.profile);
        }
        self.caps = Some(caps.clone());
    }
}

pub enum Event {
    Changed,
    DpiButton(u8),
    /// The driver read the settings again on its own (the mouse woke up, battery tick): what differs was not changed
    /// by the user just now, so no popup for it.
    Reread,
    /// A write succeeded; carries what the mouse had before it (for the undo history), and its onboard profile.
    Wrote(Settings, [Button; 8], Option<Light>, Option<u8>),
    /// Another of the connected mice is in use now: nothing in State is a change of the mouse before.
    Switched,
}

type Reply = mpsc::Sender<Result<State, String>>;

pub enum Cmd {
    Refresh(Reply),
    /// "Simpan permanen di mouse": the user's button only. Changes no setting, so no undo entry.
    /// With the window's edit and what it started from, for caps `stages_on_save`.
    SaveToMouse(Option<Settings>, Option<Settings>, Option<Box<driver::Draft>>, Reply),
    /// New settings, and the ones the window started from (None = `State`): only what differs between the two is changed.
    ApplySettings(Settings, Option<Settings>, Reply),
    /// As `ApplySettings`: only the buttons / light fields that differ from what the window started from.
    ApplyButtons([Button; 8], Option<[Button; 8]>, Reply),
    ApplyLight(Light, Option<Light>, Reply),
    /// Settings, buttons, then light (presets, per-app profiles). Buttons and light are only written when they differ.
    ApplyAll(Settings, [Button; 8], Option<Light>, Option<Reply>),
    /// Onboard profile, 1-based.
    SetProfile(u8, Reply),
    SetStage(u8),
    /// 1-based index into the mouse's rate list (`State::rates`); the reply (battery saver) says whether it was written.
    SetRate(u8, Option<Reply>),
    /// Saved macros, index = slot; slots that must not be replaced (see `Driver::upload_macro`).
    UploadMacro(Vec<Option<Macro>>, Vec<u8>, Reply),
    /// The driver's read-only report as text (`Driver::diagnose`).
    Report(mpsc::Sender<Result<String, String>>),
    /// A recording has just started: open the mouse again and read everything, so that is in it.
    Reconnect,
    /// Work with another of the connected mice (`Mouse::id`).
    UseMouse(String, Reply),
    /// Which mice are connected now? true = the list was opened, false = the window came to the front.
    FindMice(bool),
    /// The command, only while the mouse is on the onboard profile it was made for (`Handle::call_on`).
    OnProfile(u8, Box<Cmd>, Reply),
}

impl Cmd {
    /// For the marks in a recording; None = not something the user or a rule did to the mouse.
    fn name(&self) -> Option<&'static str> {
        Some(match self {
            Cmd::Refresh(_) => "baca ulang",
            Cmd::SaveToMouse(..) => "simpan permanen di mouse",
            Cmd::ApplySettings(..) => "terapkan setting",
            Cmd::ApplyButtons(..) => "terapkan tombol",
            Cmd::ApplyLight(..) => "terapkan lampu",
            Cmd::ApplyAll(..) => "terapkan preset",
            Cmd::SetProfile(..) => "ganti profil",
            Cmd::SetStage(_) => "ganti stage DPI",
            Cmd::SetRate(..) => "ganti polling rate",
            Cmd::UploadMacro(..) => "simpan macro",
            Cmd::UseMouse(..) => "ganti mouse",
            Cmd::Report(_) | Cmd::Reconnect | Cmd::FindMice(_) | Cmd::OnProfile(..) => return None,
        })
    }
}

/// Answer to `Cmd::Report` of a driver without `diagnose`; report.rs words it, the window never sees it.
pub const NO_DIAGNOSE: &str = "driver tanpa diagnose";

/// How long a command may take.
pub const CALL: Duration = Duration::from_secs(15);

/// What the latest connect round did with one driver, for the report (report.rs). In memory only.
#[derive(Clone, Debug)]
pub struct Try {
    pub driver: &'static str,
    pub result: Tried,
    /// The reason this driver put in `State.error`, in this round or in an earlier one that still stands.
    pub error: Option<String>,
    pub at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tried {
    Ok,
    Failed,
    Absent,
    /// Its USB id is plugged in, but this official app runs.
    Blocked(&'static str),
    /// Its USB id is plugged in, but an earlier driver opened a mouse first.
    NotAsked,
}

/// The latest round, replaced by each new one; None = no round yet.
pub type Round = Option<Vec<Try>>;

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Cmd>,
    pub state: Arc<Mutex<State>>,
    round: Arc<Mutex<Round>>,
}

impl Handle {
    pub fn call(&self, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        self.call_for(CALL, make)
    }
    /// `call` for a change made from a State on onboard profile `profile` (None = the mouse has none): refused when the
    /// mouse moved to another one meanwhile, so one profile's values never go into another.
    pub fn call_on(&self, profile: Option<u8>, limit: Duration, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        self.call_for(limit, |r| match profile {
            Some(p) => Cmd::OnProfile(p, Box::new(make(r.clone())), r),
            None => make(r),
        })
    }
    /// `call` for work that may take longer (macros go over in small pieces, each read back).
    pub fn call_for(&self, limit: Duration, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(make(tx)).map_err(|_| "worker berhenti".to_string())?;
        rx.recv_timeout(limit).map_err(|_| "timeout menunggu device".to_string())?
    }
    pub fn report(&self) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Cmd::Report(tx)).map_err(|_| "worker berhenti".to_string())?;
        rx.recv_timeout(CALL).map_err(|_| "timeout menunggu device".to_string())?
    }
    /// The latest connect round; does not wait for the worker.
    pub fn round(&self) -> Round {
        self.round.lock().unwrap().clone()
    }
    /// A handle whose worker is gone, holding `st`.
    #[cfg(test)]
    pub fn dead(st: State) -> Handle {
        Handle { tx: mpsc::channel().0, state: Arc::new(Mutex::new(st)), round: Default::default() }
    }
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    pub fn snapshot(&self) -> State {
        self.state.lock().unwrap().clone()
    }
}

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
        if self.active.is_some() && now >= due.battery {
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

    /// Ask each driver in turn; the first whose mouse opens becomes active. One HID listing per round: drivers
    /// with none of their USB ids plugged in, or held by their official app, are skipped (counted as absent).
    ///
    /// Scan errors: a driver that sees its PID but cannot use it puts the reason in `State.error` (and returns Absent
    /// or Failed). Such an error stays while that driver's USB id is plugged in (it may skip rounds, e.g. Dell's 30 s
    /// backoff, or set it again), and goes when the id is unplugged (or its official app holds it), when a mouse opens,
    /// or when anything else replaces it. Errors from elsewhere (a failed write) are not touched here.
    fn connect(&mut self) -> bool {
        self.connect_from(&crate::hid::all_paths())
    }

    fn connect_with(&mut self, present: &[(u16, u16)]) -> bool {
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
    fn connect_round(&mut self, present: &[(u16, u16)]) -> (bool, bool, Option<usize>) {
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
            // limits and "no battery" belong to the mouse a driver is about to open (it sets them in connect/read)
            let st = self.state();
            if st.limits.is_some() || st.battery_none {
                self.cx.update(|s| {
                    s.limits = None;
                    s.battery_none = false;
                });
            }
            let before = self.state().error;
            crate::hid::forget_opened();
            let (answer, new) = {
                let _rec = rec::driver(c.id, self.drivers[i].type_name());
                self.cx.opening(|| self.drivers[i].connect(&self.cx))
            };
            let now = self.state().error;
            if rec::on() {
                let why = now.as_ref().filter(|_| now != before);
                let end = match (&answer, why) {
                    (Connect::Ok, _) => "terhubung",
                    (_, Some(e)) => e,
                    (Connect::Failed, None) => "gagal",
                    (Connect::Absent, None) => "bukan mouse-nya",
                };
                rec::mark(&format!("sambung {}: {end}", c.id));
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
                    self.active = Some(i);
                    (self.quick, self.unread) = (false, 0);
                    // asked again: a driver may know only now which variant it opened (no light, fewer buttons)
                    let c = self.drivers[i].caps();
                    let unknown = !self.drivers[i].model_known();
                    self.cx.update(|s| {
                        s.set_caps(c, new);
                        s.unknown_model = unknown;
                        s.official_app = false; // this mouse is not held by an official app
                        // an error this driver did not touch was left by an earlier driver's scan: not about this mouse
                        if before.is_some() && s.error == before {
                            s.error = None;
                        }
                    });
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

    fn release(&mut self) {
        if let Some(i) = self.active.take() {
            let _rec = rec::driver(self.drivers[i].caps().id, self.drivers[i].type_name());
            self.drivers[i].release();
        }
    }

    /// Official apps: release the open mouse if its app (or the app of a mouse sharing its USB ids) runs, and show
    /// "official app open" only when such a mouse is open or plugged in and no other mouse is open.
    fn check_official_apps(&mut self) {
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

    fn handle(&mut self, cmd: Cmd) {
        let cmd = match cmd {
            Cmd::OnProfile(p, _, reply) if self.state().profile != Some(p) => {
                let _ = reply.send(Err(driver::OTHER_PROFILE.into()));
                return;
            }
            Cmd::OnProfile(_, cmd, _) => *cmd,
            cmd => cmd,
        };
        // the others record their own undo entry: their fresh read may change State before anything is written
        let write = matches!(cmd, Cmd::ApplyAll(..) | Cmd::UploadMacro(..));
        let before = self.state();
        let name = cmd.name();
        if let Some(n) = name {
            rec::mark(&format!("{n}: mulai"));
        }
        // macro contents and whole stored profiles go over: only frames known to be safe are recorded
        let strict = matches!(cmd, Cmd::UploadMacro(..) | Cmd::SaveToMouse(..) | Cmd::Report(_));
        let r = {
            let _rec = strict.then(rec::strict);
            self.handle_cmd(cmd)
        };
        match (name, &r) {
            // its reason may hold a piece of the macro
            (Some(n), Err(_)) if strict => rec::mark(&format!("{n}: GAGAL (alasan disembunyikan)")),
            (Some(n), r) => rec::mark_result(n, r),
            _ => {}
        }
        let after = self.state();
        if write {
            self.record(before, &after);
        }
    }

    /// Undo entry with what the mouse had `before` a write, when something changed.
    fn record(&self, before: State, after: &State) {
        if let (Some(s), Some(b)) = (before.settings, before.buttons) {
            // a profile the mouse moved to meanwhile holds other values: not a change the user made
            let same = after.profile == before.profile;
            if same && (after.settings.as_ref() != Some(&s) || after.buttons != Some(b) || after.light != before.light) {
                self.cx.emit(Event::Wrote(s, b, before.light, before.profile));
            }
        }
    }

    /// Reads the mouse again before buttons or light are written, so that what changed there since stays. What could
    /// not be read stays as State has it. Err when the mouse is on another profile now.
    fn reread(&mut self) -> Result<State, String> {
        self.guard()?;
        let profile = self.state().profile;
        self.with(|d, cx| d.read_all(cx));
        let now = self.state();
        if now.profile != profile { Err(driver::OTHER_PROFILE.into()) } else { Ok(now) }
    }

    /// Answers the command itself; what it returns is only for the recording.
    fn handle_cmd(&mut self, cmd: Cmd) -> Result<(), String> {
        let said = |r: &Result<State, String>| r.as_ref().map(|_| ()).map_err(String::clone);
        match cmd {
            Cmd::Reconnect => {
                self.release();
                self.reconnect = true;
                Ok(())
            }
            Cmd::UseMouse(id, reply) => {
                let r = self.use_mouse(&id).map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
            Cmd::FindMice(opened) => {
                if !self.units.is_empty() && self.settle.is_none() {
                    self.survey(Instant::now(), if opened { mice::OPENED } else { mice::SEEN });
                }
                Ok(())
            }
            Cmd::Refresh(reply) => {
                self.with(|d, cx| d.read_all(cx));
                let _ = reply.send(Ok(self.state()));
                Ok(())
            }
            Cmd::Report(reply) => {
                let r = self.guard().and_then(|_| {
                    self.with(|d, cx| d.diagnose(cx)).flatten().ok_or_else(|| NO_DIAGNOSE.to_string())
                });
                let _ = reply.send(r);
                Ok(())
            }
            Cmd::SaveToMouse(edit, from, draft, reply) => {
                let r = self.guard().and_then(|_| {
                    let st = self.state();
                    let Some(onboard) = st.caps.as_ref().map(|c| &c.onboard).filter(|o| o.save_permanent) else {
                        return Err("Mouse ini tidak punya simpan permanen.".to_string());
                    };
                    // only a mouse whose stages live in the profile takes the window's edit
                    let edit = match edit.filter(|_| onboard.stages_on_save) {
                        Some(new) => Some(stage_edit(&new, from.as_ref(), st.settings.as_ref())?),
                        None => None,
                    };
                    let draft = draft.filter(|_| onboard.buttons_on_save);
                    let draft = match (edit, draft) {
                        (None, None) => None,
                        (settings, draft) => Some(driver::Draft { settings, ..draft.map(|d| *d).unwrap_or_default() }),
                    };
                    self.with(|d, cx| match draft {
                        Some(draft) => d.save_draft(cx, draft),
                        None => d.save_to_mouse(cx),
                    })
                    .unwrap_or_else(|| Err(not_connected()))
                });
                let r = r.map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
            Cmd::ApplySettings(s, from, reply) => {
                let from = from.or_else(|| self.state().settings);
                let r = self.change_settings(|now| *now = rebase(&s, from.as_ref().unwrap_or(now), now)).map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
            Cmd::ApplyButtons(b, from, reply) => {
                let from = from.or(self.state().buttons);
                let r = self.reread().and_then(|now| {
                    let cur = now.buttons.ok_or("Belum ada data tombol dari mouse.")?;
                    let from = from.unwrap_or(cur);
                    let r = self.apply_buttons(std::array::from_fn(|i| if b[i] == from[i] { cur[i] } else { b[i] }));
                    self.record(now, &self.state());
                    r
                });
                let r = r.map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
            Cmd::ApplyLight(l, from, reply) => {
                let from = from.or_else(|| self.state().light);
                let r = self.reread().and_then(|now| {
                    let l = match (&from, &now.light) {
                        (Some(from), Some(cur)) => rebase_light(&l, from, cur),
                        _ => l,
                    };
                    let r = self.apply_light(&l);
                    self.record(now, &self.state());
                    r
                });
                let r = r.map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
            Cmd::SetProfile(n, reply) => {
                let r = self.guard().and_then(|_| {
                    if !(1..=self.profiles()).contains(&n) {
                        return Err("Profil tidak ada di mouse ini.".into());
                    }
                    self.with(|d, cx| d.set_profile(cx, n)).unwrap_or(Err(not_connected()))
                });
                let r = r.map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
            Cmd::ApplyAll(s, b, light, reply) => {
                let r = self
                    .apply_settings(s)
                    .and_then(|_| {
                        // buttons stored in the profile are never changed by a preset, app rule or undo
                        let remap = self.state().caps.is_some_and(|c| c.buttons && !c.onboard.buttons_on_save);
                        if !remap || self.state().buttons == Some(b) { Ok(()) } else { self.apply_buttons(b) }
                    })
                    .and_then(|_| match light.filter(|_| !self.state().caps.is_some_and(|c| c.onboard.light_on_save)) {
                        Some(l) if self.state().light.is_some_and(|cur| cur != l) => self.apply_light(&l),
                        _ => Ok(()),
                    })
                    .map(|_| self.state());
                let said = said(&r);
                if let Some(reply) = reply {
                    let _ = reply.send(r);
                }
                said
            }
            // One field changes: start from what the mouse has now (drivers that miss the DPI button re-read it in
            // fresh_settings), so a stage the user picked on the mouse is not written back.
            Cmd::SetStage(stage) => self.change_settings(|s| s.active_stage = stage),
            Cmd::SetRate(idx, reply) => {
                let r = self.change_settings(|s| s.rate_idx = idx).map(|_| self.state());
                let said = said(&r);
                if let Some(reply) = reply {
                    let _ = reply.send(r);
                }
                said
            }
            Cmd::OnProfile(_, cmd, _) => self.handle_cmd(*cmd), // unwrapped in handle
            Cmd::UploadMacro(slots, keep, reply) => {
                let r = self.guard().and_then(|_| self.with(|d, cx| d.upload_macro(cx, &slots, &keep)).unwrap_or(Err(not_connected())));
                let r = r.map(|_| self.state());
                let said = said(&r);
                let _ = reply.send(r);
                said
            }
        }
    }

    /// Change some fields, starting from what the mouse has now. A re-read that is not answered drops the change
    /// (State may be stale). The undo entry is the base it started from, and only when something changed.
    fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) -> Result<(), String> {
        // no re-read either while the official app holds the mouse
        if let Err(e) = self.guard() {
            self.cx.update(|s| s.error = Some(e.clone()));
            return Err(e);
        }
        let base = match self.with(|d, cx| d.fresh_settings(cx)) {
            Some(Ok(Some(s))) => s,
            Some(Ok(None)) | None => match self.state().settings {
                Some(s) => s,
                None => return Err("Belum ada data dari mouse.".into()),
            },
            Some(Err(e)) => {
                self.cx.update(|s| s.error = Some(e.clone()));
                return Err(e);
            }
        };
        let mut new = base.clone();
        change(&mut new);
        let before = State { settings: Some(base), ..self.state() };
        let r = self.apply_settings(new); // a write that stopped halfway is recorded too
        self.record(before, &self.state());
        r
    }

    fn guard(&self) -> Result<(), String> {
        let s = self.state();
        if s.official_app {
            let msg = s.caps.as_ref().map(|c| c.official_msg).unwrap_or("App resmi mouse sedang terbuka");
            return Err(format!("{msg}. Tutup dulu supaya tidak bentrok."));
        }
        if self.active.is_none() {
            return Err(not_connected());
        }
        Ok(())
    }

    fn apply_settings(&mut self, mut new: Settings) -> Result<(), String> {
        // a setup from a mouse with more stages may hold values in slots this one does not have: they would only
        // make the driver's read-back comparison fail
        if let Some(c) = self.state().caps {
            new.dpi.iter_mut().skip(c.max_stages.max(1) as usize).for_each(|d| *d = 0);
        }
        let res = self.guard().and_then(|_| self.with(|d, cx| d.apply_settings(cx, new)).unwrap_or(Err(not_connected())));
        if let Err(e) = &res {
            let e = e.clone();
            self.cx.update(|s| s.error = Some(e));
        }
        res
    }

    fn apply_buttons(&mut self, new: [Button; 8]) -> Result<(), String> {
        self.guard()?;
        self.with(|d, cx| d.apply_buttons(cx, new)).unwrap_or(Err(not_connected()))
    }

    fn apply_light(&mut self, new: &Light) -> Result<(), String> {
        self.guard()?;
        self.with(|d, cx| d.apply_light(cx, new)).unwrap_or(Err(not_connected()))
    }

    fn profiles(&self) -> u8 {
        self.state().caps.map_or(0, |c| c.onboard.profiles)
    }
}

/// `new` was edited from `from`; the mouse may have changed since (its own buttons, other software, power off). What the
/// user did not touch stays as the mouse has it `now`, the rest becomes what they chose.
fn rebase(new: &Settings, from: &Settings, now: &Settings) -> Settings {
    fn pick<T: PartialEq + Copy>(new: T, from: T, now: T) -> T {
        if new == from { now } else { new }
    }
    let mut extras = now.extras.clone();
    extras.extend(new.extras.iter().filter(|(k, v)| from.extras.get(*k) != Some(v)).map(|(k, v)| (k.clone(), *v)));
    let dpi_count = pick(new.dpi_count, from.dpi_count, now.dpi_count);
    Settings {
        rate_idx: pick(new.rate_idx, from.rate_idx, now.rate_idx),
        dpi_count,
        active_stage: pick(new.active_stage, from.active_stage, now.active_stage).min(dpi_count),
        dpi: std::array::from_fn(|i| pick(new.dpi[i], from.dpi[i], now.dpi[i])),
        scroll_reversed: pick(new.scroll_reversed, from.scroll_reversed, now.scroll_reversed),
        debounce_ms: pick(new.debounce_ms, from.debounce_ms, now.debounce_ms),
        extras,
    }
}

/// The window's edit for `save_draft`, on top of what State shows now. The stage list is one thing: if it changed since
/// the edit began (another profile, G HUB), nothing is merged, so no list the user never saw reaches the flash.
fn stage_edit(new: &Settings, from: Option<&Settings>, now: Option<&Settings>) -> Result<Settings, String> {
    let (Some(from), Some(now)) = (from, now) else {
        return Err("Stage DPI tidak bisa disimpan tanpa setting awalnya. Tidak ada yang ditulis.".into());
    };
    let marks = ["default_stage", "shift_stage"].iter().any(|&k| from.extras.get(k) != now.extras.get(k));
    if marks || from.dpi_count != now.dpi_count || from.dpi != now.dpi {
        return Err("Profil di mouse sudah berubah sejak dibaca. Periksa lagi nilainya, lalu simpan. Tidak ada yang ditulis.".into());
    }
    Ok(rebase(new, from, now))
}

/// `rebase` for the light.
fn rebase_light(new: &Light, from: &Light, now: &Light) -> Light {
    let pick = |new: Option<u8>, from: Option<u8>, now: Option<u8>| if new == from { now } else { new };
    let color = |(i, c): (usize, &Option<String>)| if from.colors.get(i) == Some(c) { now.colors.get(i).cloned().flatten() } else { c.clone() };
    Light {
        colors: new.colors.iter().enumerate().map(color).collect(),
        effect: pick(new.effect, from.effect, now.effect),
        brightness: pick(new.brightness, from.brightness, now.brightness),
        speed: pick(new.speed, from.speed, now.speed),
    }
}

fn not_connected() -> String {
    "Mouse tidak terhubung.".into()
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

/// Two drivers share a USB id (Spirit, NOVA Ergo v2 and ATLAS Lite all use A8A4/A8A5:2255).
fn overlaps(a: &Caps, b: &Caps) -> bool {
    a.usb_ids.iter().any(|id| b.usb_ids.contains(id))
}

/// A running official app holds this driver's mouse (or one with the same USB ids): stay off it.
fn blocked(apps: &[&Caps], c: &Caps) -> bool {
    apps.iter().any(|a| overlaps(a, c))
}

/// Drivers whose PID list lives outside `usb_ids` (logitech.rs keeps its own receiver/cable tables and is edited
/// separately): never skipped by the plug check. Its scan already lists HID paths only once.
const UNFILTERED: &[&str] = &["logitech"];
/// Drivers tried when any id of these VIDs is plugged in: Noir E1/S1 PIDs are not proven (the official configurator
/// never checks one), so it matches by HID name on the YJX VIDs.
const BY_VID: &[(&str, &[u16])] = &[("noir-yjx", &[0xA8A4, 0xA8A5])];

/// One of the driver's USB ids is plugged in (or the driver is not filtered), so its connect() is worth a try.
fn maybe_present(c: &Caps, present: &[(u16, u16)]) -> bool {
    UNFILTERED.contains(&c.id)
        || c.usb_ids.iter().any(|id| present.contains(id))
        || BY_VID.iter().any(|(id, vids)| *id == c.id && present.iter().any(|(v, _)| vids.contains(v)))
}

/// A device of one of the family's vendors is plugged in whose USB id no driver lists (`Driver::family`): worth a
/// connect, which checks the usage page and asks the mouse who it is before opening it.
fn family_present(family: &[(u16, u16)], present: &[(u16, u16)]) -> bool {
    !family.is_empty() && present.iter().any(|&id| family.iter().any(|(v, _)| *v == id.0) && driver::is_unlisted(id))
}

/// One of the shared ids nothing opens (`NEVER_OPENED`).
pub fn never_opened(id: (u16, u16)) -> bool {
    NEVER_OPENED.contains(&id)
}

/// One of the driver's own USB ids is plugged in (`maybe_present` without the always-asked drivers).
fn plugged(c: &Caps, present: &[(u16, u16)]) -> bool {
    c.usb_ids.iter().any(|id| present.contains(id))
        || BY_VID.iter().any(|(id, vids)| *id == c.id && present.iter().any(|(v, _)| vids.contains(v)))
}

/// USB ids no driver opens: AERO and Ignix Xtreme share them and nothing proven tells them apart. A mouse on them is
/// never shown as one of those models, not even as held by an official app.
const NEVER_OPENED: &[(u16, u16)] = &[(0x3554, 0xFB35), (0x3554, 0xFB36)];

/// First running official app whose mouse, or a mouse sharing its USB ids, is plugged in.
fn plugged_app(apps: &[&'static Caps], all: &[&Caps], present: &[(u16, u16)]) -> Option<&'static Caps> {
    let here = |id: &(u16, u16)| present.contains(id) && !NEVER_OPENED.contains(id);
    apps.iter().copied().find(|a| all.iter().any(|c| overlaps(a, c) && c.usb_ids.iter().any(here)))
}

/// The caps of every driver whose official app is running.
fn official_apps_running() -> Vec<&'static Caps> {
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

fn is_official_exe(c: &Caps, name: &str) -> bool {
    c.official_exe.is_some_and(|exe| name.eq_ignore_ascii_case(exe))
}

/// The worker without its thread, for tests on a replayed mouse (replay.rs): the test says when what happens.
#[cfg(test)]
pub struct Bench(Worker, Due, Instant);

#[cfg(test)]
impl Bench {
    pub fn new() -> Bench {
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let now = Instant::now();
        Bench(Worker::new(mpsc::channel().1, cx, driver::all(), Default::default()), Due { probe: now, battery: now }, now)
    }

    /// What the worker does by itself in the next `secs` seconds, without waiting for them. For a mouse that changes from
    /// the cable to its receiver: drop its `Replay` and plug in the other one.
    pub fn wait(&mut self, secs: u64) {
        let Bench(w, due, now) = self;
        for _ in 0..secs {
            *now += Duration::from_secs(1);
            w.plugs(*now, crate::hid::all_paths());
            if w.active.is_none() && (std::mem::take(&mut w.reconnect) || w.settle.is_none()) {
                if w.connect() {
                    w.with(|d, cx| d.read_all(cx));
                }
                w.settle_later(*now);
            } else {
                w.settle_tick(*now);
            }
            w.survey_tick(*now);
            w.with(|d, cx| d.pump(cx));
            w.keep_up(*now, due);
        }
    }

    /// Lets `secs` seconds pass in which nothing is asked.
    pub fn skip(&mut self, secs: u64) {
        self.2 += Duration::from_secs(secs);
    }

    /// One connect round and, when a mouse opened, the full read after it. False = nothing opened.
    pub fn connect(&mut self) -> bool {
        self.0.release();
        self.0.connect() && self.0.with(|d, cx| d.read_all(cx)).is_some()
    }

    pub fn state(&self) -> State {
        self.0.state()
    }

    /// What the window would get back.
    pub fn command(&mut self, make: impl FnOnce(Reply) -> Cmd) -> Result<State, String> {
        let (tx, rx) = mpsc::channel();
        self.0.handle(make(tx));
        rx.try_recv().expect("perintah ini tidak menjawab")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_edit_is_not_merged_onto_another_profile() {
        let mut from = crate::protocol::DEFAULT_SETTINGS;
        (from.dpi_count, from.active_stage) = (3, 2);
        from.extras.extend([("default_stage".to_string(), 2), ("shift_stage".to_string(), 1)]);
        let mut new = from.clone();
        new.dpi[0] += 50;
        // what is not part of the stage list may have moved: it is kept, the edit goes on top
        let mut now = from.clone();
        now.active_stage = 3;
        now.scroll_reversed = !from.scroll_reversed;
        let got = stage_edit(&new, Some(&from), Some(&now)).unwrap();
        assert_eq!((got.dpi[0], got.active_stage, got.scroll_reversed), (new.dpi[0], 3, now.scroll_reversed));

        let changes: [fn(&mut Settings); 4] = [
            |s| s.dpi_count = 2,
            |s| s.dpi[1] += 100,
            |s| {
                s.extras.insert("default_stage".into(), 3);
            },
            |s| {
                s.extras.insert("shift_stage".into(), 3);
            },
        ];
        for change in changes {
            let mut now = from.clone();
            change(&mut now);
            assert!(stage_edit(&new, Some(&from), Some(&now)).unwrap_err().contains("sudah berubah"));
        }
        assert!(stage_edit(&new, None, Some(&from)).is_err());
        assert!(stage_edit(&new, Some(&from), None).is_err());
    }

    /// A mouse that does not report its DPI button: fresh_settings gives what it has now (or fails).
    struct Fake {
        fresh: Result<Option<Settings>, String>,
        applied: std::sync::Arc<Mutex<Vec<Settings>>>,
    }

    impl Driver for Fake {
        fn caps(&self) -> &'static Caps {
            &driver::spirit::CAPS
        }
        fn connect(&mut self, _cx: &Ctx) -> driver::Connect {
            unreachable!()
        }
        fn is_open(&self) -> bool {
            true
        }
        fn release(&mut self) {}
        fn plug_changed(&mut self) -> bool {
            false
        }
        fn read_all(&mut self, _cx: &Ctx) {}
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            None
        }
        fn pump(&mut self, _cx: &Ctx) {}
        fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
            if let Ok(Some(s)) = &self.fresh {
                let s = s.clone();
                cx.update(|st| st.settings = Some(s));
            }
            self.fresh.clone()
        }
        fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
            self.applied.lock().unwrap().push(new.clone());
            cx.update(|st| st.settings = Some(new));
            Ok(())
        }
    }

    fn worker(fresh: Result<Option<Settings>, String>) -> (Worker, std::sync::Arc<Mutex<Vec<Settings>>>, std::sync::Arc<Mutex<Vec<Event>>>) {
        let applied = std::sync::Arc::new(Mutex::new(Vec::new()));
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let st = State {
            connected: true,
            responding: true,
            settings: Some(crate::protocol::DEFAULT_SETTINGS),
            buttons: Some(crate::protocol::DEFAULT_BUTTONS),
            ..Default::default()
        };
        let cx = Ctx { shared: std::sync::Arc::new(Mutex::new(st)), on_event: Box::new(move |_, e| ev.lock().unwrap().push(e)) };
        let drivers: Vec<Box<dyn Driver>> = vec![Box::new(Fake { fresh, applied: applied.clone() })];
        let w = Worker { active: Some(0), ..Worker::new(mpsc::channel().1, cx, drivers, Default::default()) };
        (w, applied, events)
    }

    /// A mouse that shows `now` when it is read again, and a variant of its driver known only once it is open.
    struct Held {
        now: State,
        wrote: std::sync::Arc<Mutex<(Vec<[Button; 8]>, Vec<Light>)>>,
        open: bool,
        variants: [&'static Caps; 2],
    }

    impl Driver for Held {
        fn caps(&self) -> &'static Caps {
            self.variants[self.open as usize]
        }
        fn connect(&mut self, _cx: &Ctx) -> driver::Connect {
            self.open = true;
            driver::Connect::Ok
        }
        fn is_open(&self) -> bool {
            self.open
        }
        fn release(&mut self) {}
        fn plug_changed(&mut self) -> bool {
            false
        }
        fn read_all(&mut self, cx: &Ctx) {
            let n = self.now.clone();
            cx.update(|s| (s.buttons, s.light, s.profile) = (n.buttons, n.light, n.profile));
        }
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            None
        }
        fn pump(&mut self, _cx: &Ctx) {}
        fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
            unreachable!()
        }
        fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
            self.wrote.lock().unwrap().0.push(new);
            cx.update(|s| s.buttons = Some(new));
            Ok(())
        }
        fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
            self.wrote.lock().unwrap().1.push(new.clone());
            cx.update(|s| s.light = Some(new.clone()));
            Ok(())
        }
    }

    /// Buttons and light as settings: only what the user changed, the rest as the mouse has it now.
    #[test]
    fn window_edit_keeps_other_buttons_and_light() {
        let light = |c: [&str; 2], effect, brightness| Light { colors: c.iter().map(|c| Some(c.to_string())).collect(), effect: Some(effect), brightness: Some(brightness), speed: Some(1) };
        let shown = crate::protocol::DEFAULT_BUTTONS;
        let mut held = shown;
        held[2] = [0x30, 0xE9, 0, 0]; // other software
        let (l_shown, l_held) = (light(["#000001", "#000002"], 1, 2), light(["#000001", "#0000ff"], 1, 3));
        let make = |now_profile| {
            let wrote = std::sync::Arc::new(Mutex::new((vec![], vec![])));
            let (mut w, _, events) = worker(Ok(None));
            w.cx.update(|s| (s.light, s.profile) = (Some(l_shown.clone()), Some(1)));
            let now = State { buttons: Some(held), light: Some(l_held.clone()), profile: Some(now_profile), ..Default::default() };
            w.drivers = vec![Box::new(Held { now, wrote: wrote.clone(), open: true, variants: [&driver::spirit::CAPS; 2] })];
            (w, wrote, events)
        };
        let (tx, rx) = mpsc::channel();
        let mut new = shown;
        new[4] = [0x21, 0x55, 0, 0];
        let want = std::array::from_fn(|i| if i == 4 { new[4] } else { held[i] });

        let (mut w, wrote, events) = make(1);
        w.handle(Cmd::ApplyButtons(new, None, tx.clone()));
        assert!(rx.recv().unwrap().is_ok());
        assert_eq!(wrote.lock().unwrap().0, [want]);
        w.handle(Cmd::ApplyLight(light(["#000001", "#000002"], 2, 2), Some(l_shown.clone()), tx.clone()));
        assert!(rx.recv().unwrap().is_ok());
        assert_eq!(wrote.lock().unwrap().1, [light(["#000001", "#0000ff"], 2, 3)]);
        // history holds what the mouse really had, one entry per change
        let had: Vec<_> = events.lock().unwrap().iter().filter_map(|e| if let Event::Wrote(_, b, l, _) = e { Some((*b, l.clone().unwrap())) } else { None }).collect();
        assert_eq!(had, [(held, l_held.clone()), (held, l_held.clone())]);

        // moved to another onboard profile meanwhile: nothing is written
        let (mut w, wrote, _) = make(2);
        w.handle(Cmd::ApplyButtons(new, None, tx));
        assert_eq!(rx.recv().unwrap().unwrap_err(), driver::OTHER_PROFILE);
        assert!(wrote.lock().unwrap().0.is_empty());
    }

    /// ATK mice without a light or a bottom button are told apart only once open: their caps count, not the family's.
    #[test]
    fn caps_come_from_the_opened_variant() {
        let full = driver::caps_of("atk-3395").unwrap();
        let less: &'static Caps = Box::leak(Box::new(Caps { onboard: driver::Onboard { lighting: None, remappable: &[1, 2, 3, 4], ..full.onboard.clone() }, ..full.clone() }));
        let (mut w, ..) = worker(Ok(None));
        w.active = None;
        w.drivers = vec![Box::new(Held { now: State::default(), wrote: Default::default(), open: false, variants: [full, less] })];
        assert!(w.connect_round(&[full.usb_ids[0]]).0);
        let c = w.state().caps.unwrap();
        assert!(full.onboard.lighting.is_some() && c.onboard.lighting.is_none());
        assert_eq!(c.onboard.remappable, [1, 2, 3, 4]);
    }

    /// The window changes one field; what other software changed on the mouse meanwhile is not written back.
    #[test]
    fn window_edit_keeps_what_changed_on_the_mouse() {
        let shown = Settings { extras: [("lod".to_string(), 1), ("sleep".to_string(), 5)].into(), ..crate::protocol::DEFAULT_SETTINGS };
        let mut now = shown.clone();
        now.scroll_reversed = !shown.scroll_reversed;
        (now.rate_idx, now.dpi[1], now.debounce_ms) = (2, 1000, 4);
        now.extras.insert("lod".into(), 2);
        let mut new = shown.clone();
        new.dpi[0] = 600;
        new.extras.insert("sleep".into(), 9);
        let mut want = now.clone();
        want.dpi[0] = 600;
        want.extras.insert("sleep".into(), 9);

        let (mut w, applied, events) = worker(Ok(Some(now.clone())));
        w.cx.update(|s| s.settings = Some(shown.clone()));
        let (tx, rx) = mpsc::channel();
        w.handle(Cmd::ApplySettings(new.clone(), None, tx.clone()));
        assert!(rx.recv().unwrap().is_ok());
        assert_eq!(*applied.lock().unwrap(), [want.clone()]);
        // one history entry, and it holds what the mouse really had
        let wrote = |ev: &Mutex<Vec<Event>>| ev.lock().unwrap().iter().filter_map(|e| if let Event::Wrote(s, ..) = e { Some(s.clone()) } else { None }).collect::<Vec<_>>();
        assert_eq!(wrote(&events), [now.clone()]);

        // State already shows the mouse's new values, the window's edit began before: its own base counts
        let (mut w, applied, _) = worker(Ok(None));
        w.cx.update(|s| s.settings = Some(now.clone()));
        w.handle(Cmd::ApplySettings(new.clone(), Some(shown.clone()), tx.clone()));
        assert_eq!(*applied.lock().unwrap(), [want]);

        // a preset is the whole setup: every value of it is written
        let (mut w, applied, _) = worker(Ok(Some(now.clone())));
        w.cx.update(|s| s.settings = Some(shown.clone()));
        w.handle(Cmd::ApplyAll(new.clone(), crate::protocol::DEFAULT_BUTTONS, None, None));
        assert_eq!(*applied.lock().unwrap(), [new]);

        // fewer stages while the mouse moved to a higher one
        let fewer = Settings { dpi_count: 2, active_stage: 1, ..shown.clone() };
        let from = Settings { active_stage: 1, ..shown.clone() };
        assert_eq!(rebase(&fewer, &from, &Settings { active_stage: 5, ..shown }).active_stage, 2);
    }

    /// Buttons stored in the profile: a preset still applies its settings and leaves them alone.
    #[test]
    fn a_preset_never_changes_stored_buttons() {
        let base = &driver::spirit::CAPS;
        let caps = Caps { buttons: true, onboard: driver::Onboard { buttons_on_save: true, save_permanent: true, ..base.onboard.clone() }, ..(*base).clone() };
        let (mut w, applied, _) = worker(Ok(Some(crate::protocol::DEFAULT_SETTINGS)));
        w.cx.update(|s| s.caps = Some(caps));
        let mut new = crate::protocol::DEFAULT_SETTINGS;
        new.scroll_reversed = !new.scroll_reversed;
        let mut b = crate::protocol::DEFAULT_BUTTONS;
        b[3] = [0; 4];
        let (tx, rx) = mpsc::channel();
        // the Fake driver has no apply_buttons of its own: a call would fail the command
        w.handle(Cmd::ApplyAll(new.clone(), b, None, Some(tx)));
        assert!(rx.recv().unwrap().is_ok());
        assert_eq!(*applied.lock().unwrap(), [new]);
    }

    /// Lights stored in the profile: a preset leaves them alone too, whatever it holds.
    #[test]
    fn a_preset_never_changes_stored_lights() {
        for on_save in [true, false] {
            let base = &driver::spirit::CAPS;
            let caps = Caps { onboard: driver::Onboard { light_on_save: on_save, save_permanent: true, ..base.onboard.clone() }, ..(*base).clone() };
            let (mut w, _, _) = worker(Ok(Some(crate::protocol::DEFAULT_SETTINGS)));
            w.cx.update(|s| (s.caps, s.light) = (Some(caps), Some(Light::default())));
            let (tx, rx) = mpsc::channel();
            let light = Light { effect: Some(1), ..Default::default() };
            w.handle(Cmd::ApplyAll(crate::protocol::DEFAULT_SETTINGS, crate::protocol::DEFAULT_BUTTONS, Some(light), Some(tx)));
            // the Fake driver has no lights: asked for them it refuses
            assert_eq!(rx.recv().unwrap().is_ok(), on_save);
        }
    }

    #[test]
    fn one_field_change_starts_from_the_mouse() {
        let stale = crate::protocol::DEFAULT_SETTINGS;
        let mut now = stale.clone();
        now.active_stage = if stale.active_stage == 1 { 2 } else { 1 };
        // the mouse is on another stage (DPI button): a rate change keeps it and the undo entry is the fresh base
        let (mut w, applied, events) = worker(Ok(Some(now.clone())));
        let rate = if stale.rate_idx == 1 { 2 } else { 1 };
        w.handle(Cmd::SetRate(rate, None));
        let got = applied.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].active_stage, now.active_stage);
        assert_eq!(got[0].rate_idx, rate);
        let wrote: Vec<_> = events.lock().unwrap().iter().filter_map(|e| if let Event::Wrote(s, ..) = e { Some(s.clone()) } else { None }).collect();
        assert_eq!(wrote, vec![now.clone()]);
        // picking the stage the mouse is already on writes nothing worth an undo entry
        let (mut w, _, events) = worker(Ok(Some(now.clone())));
        w.handle(Cmd::SetStage(now.active_stage));
        assert!(!events.lock().unwrap().iter().any(|e| matches!(e, Event::Wrote(..))));
        // re-read not answered: nothing is written, the error is shown
        let (mut w, applied, events) = worker(Err("Mouse tidak menjawab".into()));
        w.handle(Cmd::SetRate(rate, None));
        assert!(applied.lock().unwrap().is_empty());
        assert!(!events.lock().unwrap().iter().any(|e| matches!(e, Event::Wrote(..))));
        assert!(w.state().error.is_some());
        // drivers that hear their DPI button keep using State
        let (mut w, applied, _) = worker(Ok(None));
        w.handle(Cmd::SetRate(rate, None));
        assert_eq!(applied.lock().unwrap()[0].active_stage, stale.active_stage);
    }

    #[test]
    fn official_exe_name() {
        let c = &driver::spirit::CAPS;
        assert!(is_official_exe(c, "press play spirit gaming mouse.EXE"));
        assert!(!is_official_exe(c, "Press Play SPIRIT Gaming Mouse"));
    }

    #[test]
    fn rates_come_from_caps() {
        let mut st = State { caps: Some(driver::spirit::CAPS.clone()), ..Default::default() };
        assert_eq!(st.rate_idx_of(1000), Some(4));
        assert_eq!(st.rate_idx_of(8000), None);
        st.settings = Some(crate::protocol::DEFAULT_SETTINGS);
        assert_eq!(st.rate_hz(), Some(1000));
        st.caps = None;
        assert_eq!(st.rate_hz(), None);
    }

    #[test]
    fn official_app_blocks_only_mice_with_its_usb_ids() {
        use driver::{compx, logitech, spirit, yjx};
        let spirit_app: &[&Caps] = &[&spirit::CAPS];
        // Spirit, NOVA Ergo v2 and ATLAS Lite share A8A4/A8A5:2255
        assert!(blocked(spirit_app, &spirit::CAPS));
        assert!(blocked(spirit_app, &yjx::CAPS_NOVA));
        assert!(blocked(spirit_app, &yjx::CAPS_ATLAS));
        assert!(!blocked(spirit_app, &logitech::CAPS));
        assert!(!blocked(spirit_app, &compx::CAPS_AERO));
        // SPIRITProDSed.exe holds the Spirit Pro only
        let pro_app: &[&Caps] = &[&compx::CAPS_SPIRIT_PRO];
        assert!(blocked(pro_app, &compx::CAPS_SPIRIT_PRO));
        assert!(!blocked(pro_app, &compx::CAPS_AERO));
        assert!(!blocked(pro_app, &compx::CAPS_IRIS));
        assert!(!blocked(pro_app, &logitech::CAPS));
        assert!(!blocked(pro_app, &spirit::CAPS));
        assert!(!blocked(&[], &spirit::CAPS));
    }

    #[test]
    fn official_app_shown_only_when_its_mouse_is_plugged() {
        use driver::{compx, spirit};
        let all = driver::caps_all();
        let apps: &[&'static Caps] = &[&compx::CAPS_SPIRIT_PRO, &spirit::CAPS];
        // nothing of theirs plugged in (only a Logitech receiver)
        assert_eq!(plugged_app(apps, &all, &[(0x046D, 0xC52B)]), None);
        assert_eq!(plugged_app(apps, &all, &[]), None);
        // Spirit Pro dongle
        assert_eq!(plugged_app(apps, &all, &[(0x046D, 0xC52B), (0x3554, 0xF5D5)]).map(|c| c.id), Some("spirit-pro"));
        // a NOVA / ATLAS Lite dongle counts for the SPIRIT app (same ids)
        assert_eq!(plugged_app(apps, &all, &[(0xA8A5, 0x2255)]).map(|c| c.id), Some("spirit"));
        // an AERO is not held by SPIRITProDSed.exe
        assert_eq!(plugged_app(&[&compx::CAPS_SPIRIT_PRO], &all, &[(0x3554, 0xFB35)]), None);
    }

    /// AERO and Ignix Xtreme share 3554:FB35/FB36: no driver opens them, and the mouse is not shown as AERO (held by
    /// an official app) either. The Ignix Xtreme ids of its own belong to its driver alone.
    #[test]
    fn family_takes_only_unlisted_ids_of_its_vendors() {
        let listed = *driver::listed_ids().iter().next().unwrap();
        let fam = [(listed.0, 0xFF00)];
        assert!(!family_present(&[], &[(listed.0, 0xFFFE)])); // no family: own ids only
        assert!(!family_present(&fam, &[listed])); // a listed id stays with its own driver
        assert!(family_present(&fam, &[(listed.0, 0xFFFE)])); // a new id of the vendor is offered
        assert!(!family_present(&fam, &[(listed.0 ^ 0x0101, 0xFFFE)])); // another vendor is not
        for id in NEVER_OPENED {
            assert!(!driver::is_unlisted(*id) && !family_present(&[(id.0, 0xFF00)], &[*id]));
        }
    }

    #[test]
    fn shared_aero_ids_open_nothing() {
        use driver::{compx, vortex_xtreme};
        let all = driver::caps_all();
        for id in NEVER_OPENED {
            let claim: Vec<_> = all.iter().filter(|c| c.usb_ids.contains(id)).map(|c| c.id).collect();
            let want: &[&str] = if id.1 == 0xFB35 { &["aero", "redragon-m933"] } else { &["aero"] };
            assert_eq!(claim, want, "{id:04X?}");
            let apps: Vec<&'static Caps> = all.iter().copied().filter(|c| c.official_app.is_some()).collect();
            assert_eq!(plugged_app(&apps, &all, &[*id]), None);
        }
        let mut aero = compx::Compx::new(&compx::AERO);
        let (w, ..) = worker(Ok(None));
        assert!(matches!(aero.connect(&w.cx), driver::Connect::Absent));
        for g in [&vortex_xtreme::P3950, &vortex_xtreme::P3341] {
            let x = vortex_xtreme::Xtreme::new(g);
            let c = x.caps();
            assert!(!c.usb_ids.iter().any(|id| NEVER_OPENED.contains(id)));
            for id in c.usb_ids {
                let claim: Vec<_> = all.iter().filter(|o| o.usb_ids.contains(id)).map(|o| o.id).collect();
                assert!(claim.iter().all(|i| i.starts_with("vortex-ignix-xtreme") || *i == "attackshark-v2air" || *i == "scyrox"), "{id:04X?} {claim:?}");
                assert!(maybe_present(c, &[*id]));
            }
        }
    }

    #[test]
    fn plug_filter() {
        use driver::{compx, logitech, spirit};
        let present = [(0xA8A4, 0x2255)];
        assert!(maybe_present(&spirit::CAPS, &present));
        assert!(!maybe_present(&compx::CAPS_AERO, &present));
        assert!(!maybe_present(&compx::CAPS_AERO, &[]));
        // Logitech keeps its own PID tables: always asked
        assert!(maybe_present(&logitech::CAPS, &[]));
        // every unfiltered id is a real driver
        let all = driver::caps_all();
        assert!(UNFILTERED.iter().all(|u| all.iter().any(|c| c.id == *u)));
        assert!(BY_VID.iter().all(|(u, _)| all.iter().any(|c| c.id == *u)));
    }

    #[test]
    fn caps_switch_clears_readings() {
        use driver::{compx, spirit};
        let mut st = State {
            caps: Some(spirit::CAPS.clone()),
            settings: Some(crate::protocol::DEFAULT_SETTINGS),
            buttons: Some(crate::protocol::DEFAULT_BUTTONS),
            stored: Some(Default::default()),
            ..Default::default()
        };
        st.set_caps(&spirit::CAPS, Default::default()); // same mouse: kept, but its settings are read anew
        assert!(st.settings.is_none() && st.buttons.is_some());
        st.set_caps(&compx::CAPS_SPIRIT_PRO, Default::default()); // official app of another mouse took over
        assert!(st.settings.is_none() && st.buttons.is_none() && st.stored.is_none() && st.battery.is_none() && st.firmware.is_none());
        assert_eq!(st.caps.as_ref().map(|c| c.id), Some("spirit-pro"));
    }

    #[test]
    fn probe_until_answered_and_read() {
        let mut st = State { responding: false, ..Default::default() };
        assert!(needs_probe(&st));
        st.responding = true;
        assert!(needs_probe(&st)); // settings still missing
        st.settings = Some(crate::protocol::DEFAULT_SETTINGS);
        assert!(!needs_probe(&st));
        // an empty block taken for settings; one known value is enough
        let mut s = Settings { rate_idx: 0, dpi: [0; crate::protocol::STAGES], ..crate::protocol::DEFAULT_SETTINGS };
        st.settings = Some(s.clone());
        assert!(needs_probe(&st));
        s.dpi[1] = 800;
        st.settings = Some(s);
        assert!(!needs_probe(&st));
        st.responding = false; // asleep
        assert!(needs_probe(&st));
        // detected-only mouse: no settings to wait for
        let caps = Caps { settings: false, ..driver::spirit::CAPS.clone() };
        let st = State { responding: true, caps: Some(caps), ..Default::default() };
        assert!(!needs_probe(&st));
    }

    fn bat(percent: Option<u8>, charging: bool) -> Option<Battery> {
        Some(Battery { percent, charging, ..Battery::now() })
    }

    #[test]
    fn charging_from_flag_or_cable() {
        let mut st = State { battery: bat(Some(50), false), ..Default::default() };
        assert!(!st.charging());
        st.battery = bat(Some(50), true); // the mouse's own flag (dock)
        assert!(st.charging());
        // cable in, driver left the flag false (dell, logitech, ...): charging
        st.battery = bat(Some(50), false);
        st.cable = true;
        assert!(st.charging());
        // no battery reading, or a wired-only mouse: not charging
        st.battery = None;
        assert!(!st.charging());
        st.battery = bat(None, false);
        st.battery_none = true;
        assert!(!st.charging());
    }

    #[test]
    fn rate_ok_follows_limits() {
        let mut st = State { caps: Some(driver::spirit::CAPS.clone()), ..Default::default() };
        assert!(st.rate_ok(1000) && st.rate_ok(500));
        assert!(!st.rate_ok(8000)); // not one of its rates
        st.limits = Some(driver::Limits { rates_hz: Some(vec![1000]), ..Default::default() }); // cable: 1000 Hz only
        assert!(st.rate_ok(1000) && !st.rate_ok(500));
        st.limits = Some(driver::Limits { rates_hz: Some(vec![]), ..Default::default() });
        assert!(!st.rate_ok(1000));
        st.caps = None;
        st.limits = None;
        assert!(!st.rate_ok(1000));
    }

    #[test]
    fn reading_without_level_keeps_the_last() {
        let prev = Battery { percent: Some(64), charging: false, ..Battery::now() };
        assert_eq!(Battery { percent: None, charging: true, ..Battery::now() }.keep(Some(&prev)), Battery { percent: Some(64), charging: true, ..Battery::now() }.old());
        assert_eq!(Battery { percent: Some(70), charging: true, ..Battery::now() }.keep(Some(&prev)).percent, Some(70));
        assert_eq!(Battery { percent: None, charging: true, ..Battery::now() }.keep(None).percent, None);
    }

    /// Whatever a driver puts in State: an answer without a level keeps the known one as stale, with its age; a real one
    /// (even the same number) clears the mark; another mouse starts empty.
    #[test]
    fn stale_level_in_state() {
        let cx = Ctx { shared: Arc::new(Mutex::new(State { caps: Some(driver::spirit::CAPS.clone()), ..Default::default() })), on_event: Box::new(|_, _| {}) };
        let put = |percent| cx.update(|s| s.battery = Some(Battery { percent, ..Battery::now() }));
        let got = || cx.state().battery.map(|b| (b.percent, b.stale));
        put(None);
        assert_eq!(got(), Some((None, false)), "never known: nothing to be stale");
        cx.level_is_old();
        assert_eq!(got(), Some((None, false)));
        put(Some(80));
        let at = cx.state().battery.unwrap().at.0;
        put(None);
        put(None);
        assert_eq!(got(), Some((Some(80), true)));
        assert_eq!(cx.state().battery.unwrap().at.0, at);
        cx.update(|s| s.responding = true);
        assert_eq!(got(), Some((Some(80), true)), "an unrelated change");
        put(Some(80));
        assert_eq!(got(), Some((Some(80), false)));
        cx.level_is_old();
        assert_eq!(got(), Some((Some(80), true)));
        put(Some(20));
        assert_eq!(got(), Some((Some(20), false)), "a drop is shown at once");
        cx.update(|s| {
            s.caps = Some(driver::logitech::superlight_caps().clone());
            s.battery = Some(Battery::now());
        });
        assert_eq!(got(), Some((None, false)));
    }

    #[test]
    fn silent_battery_tick_means_asleep() {
        let st = State { responding: true, caps: Some(driver::spirit::CAPS.clone()), ..Default::default() };
        assert!(silent_means_asleep(&st));
        assert!(!silent_means_asleep(&State { battery_none: true, ..st.clone() })); // wired-only model
        assert!(!silent_means_asleep(&State { responding: false, ..st.clone() })); // already marked
        let detected = Caps { settings: false, ..driver::spirit::CAPS.clone() };
        assert!(!silent_means_asleep(&State { caps: Some(detected), ..st.clone() }));
        let no_battery = Caps { battery: false, ..driver::spirit::CAPS.clone() };
        assert!(!silent_means_asleep(&State { caps: Some(no_battery), ..st.clone() }));
    }

    /// A driver whose connect() follows a script: (error it puts in State or None, 0 = Absent / 1 = Ok / 2 = Failed).
    struct Scripted {
        script: std::collections::VecDeque<(Option<&'static str>, u8)>,
        open: bool,
    }

    impl Driver for Scripted {
        fn caps(&self) -> &'static Caps {
            &driver::spirit::CAPS
        }
        fn connect(&mut self, cx: &Ctx) -> driver::Connect {
            let (err, r) = self.script.pop_front().unwrap_or((None, 0));
            if let Some(e) = err {
                cx.update(|s| s.error = Some(e.into()));
            }
            match r {
                1 => {
                    self.open = true;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                    });
                    driver::Connect::Ok
                }
                2 => driver::Connect::Failed,
                _ => driver::Connect::Absent,
            }
        }
        fn is_open(&self) -> bool {
            self.open
        }
        fn release(&mut self) {
            self.open = false;
        }
        fn plug_changed(&mut self) -> bool {
            false
        }
        fn read_all(&mut self, _cx: &Ctx) {}
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            None
        }
        fn pump(&mut self, _cx: &Ctx) {}
        fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
            Ok(())
        }
    }

    fn scripted(drivers: Vec<Vec<(Option<&'static str>, u8)>>, st: State) -> Worker {
        let cx = Ctx { shared: Arc::new(Mutex::new(st)), on_event: Box::new(|_, _| {}) };
        let drivers = drivers.into_iter().map(|s| Box::new(Scripted { script: s.into(), open: false }) as Box<dyn Driver>).collect();
        Worker::new(mpsc::channel().1, cx, drivers, Default::default())
    }

    #[test]
    fn scan_error_follows_its_pid() {
        let here = [driver::spirit::CAPS.usb_ids[0]];
        let note = Some("receiver ada, mouse tidak menjawab");
        // seen, seen again, a round the driver skips (Dell's backoff): kept; then the PID is unplugged: the note goes
        let mut w = scripted(vec![vec![(note, 0), (note, 0), (None, 0)]], State::default());
        assert!(!w.connect_with(&here));
        assert_eq!(w.state().error.as_deref(), note);
        assert!(!w.connect_with(&here));
        assert_eq!(w.state().error.as_deref(), note);
        assert!(!w.connect_with(&here));
        assert_eq!(w.state().error.as_deref(), note);
        assert!(!w.connect_with(&[]));
        assert_eq!(w.state().error, None);
        // the mouse answers on a later round: the note does not stay over the connected mouse
        let mut w = scripted(vec![vec![(note, 0), (None, 1)]], State::default());
        assert!(!w.connect_with(&here));
        assert!(w.connect_with(&here));
        assert_eq!(w.state().error, None);
        // one driver's note, another driver opens its mouse in the same round
        let mut w = scripted(vec![vec![(note, 0)], vec![(None, 1)]], State::default());
        assert!(w.connect_with(&here));
        assert_eq!(w.state().error, None);
        // an error from elsewhere (a failed write) is not a scan error: it stays, unplugged or not
        let mut w = scripted(vec![vec![]], State { error: Some("tulis gagal".into()), ..Default::default() });
        assert!(!w.connect_with(&here));
        assert!(!w.connect_with(&[]));
        assert_eq!(w.state().error.as_deref(), Some("tulis gagal"));
        // a scan note replaced by another error is no longer cleared on unplug
        let mut w = scripted(vec![vec![(note, 0)]], State::default());
        assert!(!w.connect_with(&here));
        w.cx.update(|s| s.error = Some("tulis gagal".into()));
        assert!(!w.connect_with(&[]));
        assert_eq!(w.state().error.as_deref(), Some("tulis gagal"));
    }

    #[test]
    fn failed_reconnect_is_not_responding() {
        let here = [driver::spirit::CAPS.usb_ids[0]];
        let was = State { connected: true, responding: true, ..Default::default() };
        let mut w = scripted(vec![vec![(Some("buka gagal"), 2)]], was);
        assert!(!w.connect_with(&here));
        let st = w.state();
        assert!(st.connected && !st.responding);
        assert_eq!(st.error.as_deref(), Some("buka gagal"));
    }

    /// A mouse on a cable and a receiver, for `Settle`. It answers from `answers_from` tries on; a try that is not answered
    /// leaves a wait of its own, as Logitech's, Razer's and Dell's do.
    #[derive(Default)]
    struct Link {
        tries: usize,
        answers_from: usize,
        /// connect says Ok on a silent receiver (Spirit, Compx, YJX), else Absent and the wait.
        opens_silent: bool,
        waits: bool,
        forgot: usize,
        released: usize,
        /// The open mouse stopped answering.
        silent: bool,
        reads: usize,
        /// The receiver gives the last battery level by itself, linked to the mouse or not (YJX chips).
        battery_alone: bool,
        /// A press of the DPI button not heard yet; drivers take it for an answer.
        pressed: bool,
        /// The next full read panics.
        panics: bool,
        /// What the mouse holds: its first stage.
        dpi: u16,
    }

    /// (forgot, released, tries) from one lock: two `l.lock()` in one statement wait for each other for ever.
    fn counts(l: &Mutex<Link>) -> (usize, usize, usize) {
        let l = l.lock().unwrap();
        (l.forgot, l.released, l.tries)
    }

    struct Linked(Arc<Mutex<Link>>, bool);

    impl Driver for Linked {
        fn caps(&self) -> &'static Caps {
            &driver::spirit::CAPS
        }
        fn connect(&mut self, cx: &Ctx) -> driver::Connect {
            let mut l = self.0.lock().unwrap();
            if l.waits {
                return driver::Connect::Absent;
            }
            l.tries += 1;
            l.silent = l.tries < l.answers_from;
            if l.silent && !l.opens_silent {
                l.waits = true;
                return driver::Connect::Absent;
            }
            self.1 = true;
            let answers = !l.silent;
            cx.update(|s| (s.connected, s.responding) = (true, answers));
            driver::Connect::Ok
        }
        fn is_open(&self) -> bool {
            self.1
        }
        fn release(&mut self) {
            if std::mem::take(&mut self.1) {
                self.0.lock().unwrap().released += 1;
            }
        }
        fn forget_waits(&mut self) {
            let mut l = self.0.lock().unwrap();
            l.waits = false;
            l.forgot += 1;
        }
        fn plug_changed(&mut self) -> bool {
            false // blind to its cable, as hyperx.rs
        }
        fn read_all(&mut self, cx: &Ctx) {
            if std::mem::take(&mut self.0.lock().unwrap().panics) {
                // the worst place: with State locked
                cx.update(|_| panic!("balasan aneh"));
            }
            let mut l = self.0.lock().unwrap();
            l.reads += 1;
            let answers = !l.silent;
            cx.update(|s| {
                s.responding = answers;
                if answers {
                    s.settings = Some(crate::protocol::DEFAULT_SETTINGS);
                    s.settings.as_mut().unwrap().dpi[0] = l.dpi;
                    s.error = None;
                } else {
                    s.error = Some("setting kosong".into());
                }
            });
        }
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            let l = self.0.lock().unwrap();
            (l.battery_alone).then(|| Battery { percent: Some(80), ..Battery::now() })
        }
        fn pump(&mut self, cx: &Ctx) {
            if std::mem::take(&mut self.0.lock().unwrap().pressed) {
                cx.update(|s| s.responding = true);
            }
        }
        fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
            Ok(())
        }
    }

    const KEYBOARD: &str = r"\\?\hid#vid_1a2c&pid_0e24&mi_00#7&1#{0}";

    fn hid_path((v, p): (u16, u16)) -> String {
        format!(r"\\?\hid#vid_{v:04x}&pid_{p:04x}&mi_02#7&1#{{0}}")
    }

    fn linked(link: Link) -> (Worker, Arc<Mutex<Link>>) {
        let l = Arc::new(Mutex::new(link));
        let mut w = scripted(vec![], State::default());
        w.drivers = vec![Box::new(Linked(l.clone(), false))];
        (w, l)
    }

    /// What `run` does with the devices, once per second from `from` to `to`: no probe and no usual round. Returns the
    /// second the mouse first answered in.
    fn seconds(w: &mut Worker, t0: Instant, from: u64, to: u64, paths: &[String]) -> Option<u64> {
        let mut first = None;
        for n in from..=to {
            let now = t0 + Duration::from_secs(n);
            w.plugs(now, paths.to_vec());
            if w.active.is_none() && std::mem::take(&mut w.reconnect) {
                let ids: Vec<_> = paths.iter().filter_map(|p| crate::hid::path_ids(p)).collect();
                if w.connect_with(&ids) {
                    w.with(|d, cx| d.read_all(cx));
                }
                w.settle_later(now);
            } else {
                w.settle_tick(now);
            }
            if w.active.is_some() && w.state().responding {
                first = first.or(Some(n));
            }
        }
        first
    }

    /// Back from the cable to the receiver, whose mouse needs a few tries: read within seconds, whether the driver waits
    /// after a silent try (10 to 60 s) or opens the silent receiver.
    #[test]
    fn cable_to_receiver_is_read_within_seconds() {
        let ids = driver::spirit::CAPS.usb_ids;
        let (cable, both) = (vec![hid_path(ids[0])], vec![hid_path(ids[0]), hid_path(ids[1])]);
        for opens_silent in [false, true] {
            let (mut w, l) = linked(Link { answers_from: 4, opens_silent, ..Default::default() });
            let t0 = Instant::now();
            assert_eq!(seconds(&mut w, t0, 0, 1, &both), None, "the first look only remembers");
            let at = seconds(&mut w, t0, 2, 30, &cable).expect("never read");
            assert!((8..=12).contains(&at), "{at}");
            assert!(w.settle.is_none() && w.state().settings.is_some(), "read: the usual intervals are back");
            assert_eq!(counts(&l).2, 4);
        }
    }

    /// `seconds` with the regular looks of `run` too.
    fn minutes(w: &mut Worker, due: &mut Due, t0: Instant, from: u64, to: u64, paths: &[String]) {
        for n in from..=to {
            seconds(w, t0, n, n, paths);
            w.with(|d, cx| d.pump(cx));
            w.keep_up(t0 + Duration::from_secs(n), due);
        }
    }

    /// AJ199 Max, 2026-12-24: back from the cable the receiver gives an empty settings block for a while. What the
    /// mouse or the receiver says meanwhile (a battery level, the DPI button) is no reason to stop reading the settings:
    /// the old ones and the error stayed in the window until the app was started anew.
    #[test]
    fn a_sign_of_life_does_not_end_the_reading() {
        let ids = driver::spirit::CAPS.usb_ids;
        let (receiver, both) = (vec![hid_path(ids[1])], vec![hid_path(ids[0]), hid_path(ids[1])]);
        // linked again within the quick retries, and long after them (switched off meanwhile)
        for (back, pressed) in [(20, false), (20, true), (200, false), (200, true)] {
            let (mut w, l) = linked(Link { opens_silent: true, battery_alone: true, dpi: 800, ..Default::default() });
            let set = |answers_from, silent, dpi, pressed| {
                let mut l = l.lock().unwrap();
                (l.answers_from, l.silent, l.dpi, l.pressed) = (answers_from, silent, dpi, pressed);
            };
            let t0 = Instant::now();
            let mut due = Due { probe: t0, battery: t0 };
            minutes(&mut w, &mut due, t0, 0, 1, &both);
            assert!(w.connect_with(&ids[..1]));
            minutes(&mut w, &mut due, t0, 2, 10, &both);
            assert_eq!(w.state().settings.unwrap().dpi[0], 800);
            // the cable goes; its receiver is there, the mouse not yet
            set(usize::MAX, true, 800, false);
            minutes(&mut w, &mut due, t0, 11, back, &receiver);
            // the mouse is back, with another DPI
            set(0, false, 1600, pressed);
            minutes(&mut w, &mut due, t0, back + 1, back + 120, &receiver);
            let st = w.state();
            let got = (st.responding, st.error, st.settings.map(|s| s.dpi[0]));
            assert_eq!(got, (true, None, Some(1600)), "back after {back} s, button {pressed}");
        }
    }

    /// A read that failed while the mouse slept leaves no error behind once it is awake.
    #[test]
    fn an_error_from_its_sleep_goes_when_it_wakes() {
        let ids = driver::spirit::CAPS.usb_ids;
        let here = vec![hid_path(ids[1])];
        let (mut w, l) = linked(Link { battery_alone: true, dpi: 800, ..Default::default() });
        let t0 = Instant::now();
        let mut due = Due { probe: t0, battery: t0 };
        assert!(w.connect_with(&ids[1..2]));
        w.with(|d, cx| d.read_all(cx));
        minutes(&mut w, &mut due, t0, 0, 5, &here);
        l.lock().unwrap().silent = true;
        w.with(|d, cx| d.read_all(cx)); // "Coba lagi", an app rule
        assert!(w.quick && w.state().error.is_some() && !w.state().responding);
        l.lock().unwrap().silent = false;
        minutes(&mut w, &mut due, t0, 6, 20, &here);
        assert!(w.state().responding && w.state().error.is_none());
    }

    /// Settings that stay unread: the mouse is opened anew now and then. One that was read and sleeps is left alone.
    #[test]
    fn a_mouse_never_read_is_opened_anew() {
        let ids = driver::spirit::CAPS.usb_ids;
        let here = vec![hid_path(ids[1])];
        for read_once in [false, true] {
            let (mut w, l) = linked(Link { opens_silent: true, answers_from: if read_once { 0 } else { usize::MAX }, ..Default::default() });
            let t0 = Instant::now();
            let mut due = Due { probe: t0, battery: t0 };
            assert!(w.connect_with(&ids[1..2]));
            w.with(|d, cx| d.read_all(cx));
            l.lock().unwrap().silent = true;
            w.cx.update(|s| s.responding = false);
            minutes(&mut w, &mut due, t0, 0, 100, &here);
            let (_, released, tries) = counts(&l);
            assert_eq!((released, tries), if read_once { (0, 1) } else { (3, 4) }, "read once: {read_once}");
        }
    }

    /// A driver that panics does not end the worker: the mouse is opened and read again.
    #[test]
    fn a_panic_is_survived() {
        let ids = driver::spirit::CAPS.usb_ids;
        let (mut w, l) = linked(Link { dpi: 800, ..Default::default() });
        assert!(w.connect_with(&ids[..1]));
        l.lock().unwrap().panics = true;
        assert!(w.guarded(|w| w.with(|d, cx| d.read_all(cx))).is_none());
        assert!(w.active.is_none() && w.reconnect && !w.state().responding && counts(&l).1 == 1);
        assert_eq!(seconds(&mut w, Instant::now(), 0, 1, &[hid_path(ids[0])]), Some(0));
        assert_eq!(w.state().settings.unwrap().dpi[0], 800);
    }

    /// Any driver, also one that is blind to its cable: its device is let go once it is pulled out.
    #[test]
    fn a_pulled_device_is_let_go() {
        struct Holds(Option<crate::hid::Device>);
        impl Driver for Holds {
            fn caps(&self) -> &'static Caps {
                &driver::spirit::CAPS
            }
            fn connect(&mut self, cx: &Ctx) -> driver::Connect {
                self.0 = crate::hid::all_paths().first().and_then(|p| crate::hid::Device::open(p).ok());
                cx.update(|s| (s.connected, s.responding) = (self.0.is_some(), true));
                if self.0.is_some() { driver::Connect::Ok } else { driver::Connect::Absent }
            }
            fn is_open(&self) -> bool {
                self.0.is_some()
            }
            fn release(&mut self) {
                self.0 = None;
            }
            fn plug_changed(&mut self) -> bool {
                false
            }
            fn read_all(&mut self, _cx: &Ctx) {}
            fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
                None
            }
            fn pump(&mut self, _cx: &Ctx) {}
            fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
                Ok(())
            }
        }
        let ids = driver::spirit::CAPS.usb_ids;
        let c = crate::hid::Collection { page: 0xFF01, usage: 0x10, in_len: 65, out_len: 65, feature_len: 0 };
        let r = crate::replay::made(ids[0].0, ids[0].1, &[c], |_, _| vec![]);
        let mut w = scripted(vec![], State::default());
        w.drivers = vec![Box::new(Holds(None))];
        let cable = crate::hid::all_paths();
        let both = vec![cable[0].clone(), hid_path(ids[1])];
        w.plugs(Instant::now(), both.clone());
        assert!(w.connect_with(&ids[..1]) && crate::hid::is_open(&[&cable[0]]));
        // the receiver goes: the open cable stays
        w.plugs(Instant::now(), cable.clone());
        assert!(w.active.is_some());
        w.plugs(Instant::now(), both);
        w.plugs(Instant::now(), vec![hid_path(ids[1])]);
        assert!(w.active.is_none() && w.reconnect && !crate::hid::is_open(&[&cable[0]]));
        drop(r);
    }

    /// Waits go when a device of ours comes or goes, and only then.
    #[test]
    fn waits_are_forgotten_only_on_a_change() {
        let here = vec![hid_path(driver::spirit::CAPS.usb_ids[0])];
        let (mut w, l) = linked(Link { waits: true, answers_from: 1, ..Default::default() });
        let t0 = Instant::now();
        seconds(&mut w, t0, 0, 20, &here);
        assert_eq!(counts(&l), (0, 0, 0));
        seconds(&mut w, t0, 21, 40, &[here[0].clone(), KEYBOARD.into()]);
        assert!(counts(&l).0 == 0 && w.settle.is_none(), "a keyboard is not ours");
        // the same id on a second path (a mouse whose cable and receiver share one) counts too
        let more = vec![here[0].clone(), here[0].replace("mi_02", "mi_01")];
        assert_eq!(seconds(&mut w, t0, 41, 50, &more), Some(41));
        assert!(counts(&l).0 > 0);
    }

    /// The cable came in while the receiver is open: the mouse is silent there now, so it is opened again. One that keeps
    /// answering is never let go, and neither is a sleeping one while nothing is plugged in.
    #[test]
    fn a_silent_open_mouse_is_opened_again_after_a_change() {
        let ids = driver::spirit::CAPS.usb_ids;
        let (one, both) = (vec![hid_path(ids[0])], vec![hid_path(ids[0]), hid_path(ids[1])]);
        let open = || {
            let (mut w, l) = linked(Link::default());
            assert!(w.connect_with(&ids[..1]));
            w.with(|d, cx| d.read_all(cx));
            (w, l, Instant::now())
        };
        let (mut w, l, t0) = open();
        seconds(&mut w, t0, 0, 1, &one);
        l.lock().unwrap().silent = true;
        seconds(&mut w, t0, 2, 20, &both);
        let (_, released, tries) = counts(&l);
        assert_eq!((released, tries), (1, 2));
        assert!(w.state().responding && w.settle.is_none());

        let (mut w, l, t0) = open();
        seconds(&mut w, t0, 0, 1, &one);
        seconds(&mut w, t0, 2, 20, &both);
        seconds(&mut w, t0, 21, 40, &[both[0].clone(), both[1].clone(), KEYBOARD.into()]);
        assert_eq!(counts(&l).1, 0, "it answers");
        assert!(w.settle.is_none() && l.lock().unwrap().reads < 8);

        let (mut w, l, t0) = open();
        l.lock().unwrap().silent = true;
        w.cx.update(|s| s.responding = false);
        seconds(&mut w, t0, 0, 60, &one);
        seconds(&mut w, t0, 61, 80, &[one[0].clone(), KEYBOARD.into()]);
        assert_eq!(counts(&l), (0, 0, 1), "asleep, nothing of ours changed");
    }

    /// A mouse that never answers is asked quickly for `SETTLE_FOR` only.
    #[test]
    fn the_quick_retries_end() {
        let ids = driver::spirit::CAPS.usb_ids;
        let (mut w, l) = linked(Link { answers_from: usize::MAX, ..Default::default() });
        let t0 = Instant::now();
        seconds(&mut w, t0, 0, 1, &[hid_path(ids[0]), hid_path(ids[1])]);
        let one = [hid_path(ids[0])];
        seconds(&mut w, t0, 2, 50, &one);
        assert!(w.settle.is_none());
        let had = counts(&l);
        assert!((10..=20).contains(&had.2), "{had:?}");
        seconds(&mut w, t0, 51, 120, &one);
        assert_eq!(counts(&l), had);
    }

    /// Sets every reading in connect(), some with the very value the mouse before had; then answers `answer`.
    struct Fills(fn() -> driver::Connect, bool, State);

    impl Driver for Fills {
        fn caps(&self) -> &'static Caps {
            &driver::spirit::CAPS
        }
        fn connect(&mut self, cx: &Ctx) -> driver::Connect {
            let v = self.2.clone();
            cx.update(|s| (s.firmware, s.settings, s.buttons) = (v.firmware, v.settings, v.buttons));
            // a later step of the same connect finds what the first one set, and nothing of the other mouse
            cx.update(|s| {
                assert_eq!((s.firmware.is_some(), s.stored.is_some()), (self.2.firmware.is_some(), false));
                (s.stored, s.battery, s.light, s.profile) = (v.stored, v.battery, v.light, v.profile);
            });
            self.1 = matches!((self.0)(), driver::Connect::Ok);
            (self.0)()
        }
        fn is_open(&self) -> bool {
            self.1
        }
        fn release(&mut self) {}
        fn plug_changed(&mut self) -> bool {
            false
        }
        fn read_all(&mut self, _cx: &Ctx) {}
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            None
        }
        fn pump(&mut self, _cx: &Ctx) {}
        fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn empty_firmware_texts_and_zero_dpi_are_unknown() {
        let fw = |model: &str, max_dpi| Some(Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: model.into(), max_dpi });
        let caps = driver::spirit::CAPS.clone();
        let st = State { caps: Some(caps.clone()), firmware: fw("", 0), ..Default::default() };
        assert_eq!((st.model_name(), st.told_max_dpi()), (caps.name, None));
        assert_eq!(State { caps: None, ..st.clone() }.model_name(), "Mouse");
        assert_eq!(State { firmware: None, ..st.clone() }.told_max_dpi(), None);
        let st = State { firmware: fw("Spirit 3315", 16000), ..st };
        assert_eq!((st.model_name(), st.told_max_dpi()), ("Spirit 3315", Some(16000)));
    }

    #[test]
    fn readings_set_in_connect_stay_and_the_old_ones_go() {
        use crate::protocol::{DEFAULT_BUTTONS, DEFAULT_SETTINGS};
        let full = |name: &str| State {
            firmware: Some(Firmware { name: name.into(), receiver: String::new(), mouse: String::new(), model: name.into(), max_dpi: 1 }),
            settings: Some(DEFAULT_SETTINGS),
            buttons: Some(DEFAULT_BUTTONS),
            stored: Some(driver::Stored { rev: 1, name: name.into(), enabled: vec![true], gshift: DEFAULT_BUTTONS }),
            battery: bat(Some(61), false),
            light: Some(Default::default()),
            profile: Some(2),
            ..Default::default()
        };
        let shown = |s: &State| {
            let name = s.firmware.as_ref().map(|f| f.name.clone());
            let stored = s.stored.as_ref().map(|s| s.name.clone());
            (name, s.settings.clone(), s.buttons, stored, s.battery.clone(), s.light.clone(), s.profile)
        };
        let here = [driver::spirit::CAPS.usb_ids[0]];
        let other = || State { caps: Some(driver::compx::CAPS_SPIRIT_PRO.clone()), ..full("lama") };
        let run = |was: State, sets: State, answer: fn() -> driver::Connect| {
            let mut w = scripted(vec![], was);
            w.drivers.push(Box::new(Fills(answer, false, sets)));
            let ok = w.connect_with(&here);
            assert_eq!(ok, matches!(answer(), driver::Connect::Ok));
            w.state()
        };
        let ok = || driver::Connect::Ok;
        // another mouse before, and none yet (app start)
        for was in [other(), State::default()] {
            assert_eq!(shown(&run(was, full("baru"), ok)), shown(&full("baru")));
        }
        // it sets nothing: nothing of the other mouse stays
        assert_eq!(shown(&run(other(), State::default(), ok)), shown(&State::default()));
        // the same mouse again: what it does not set is kept, except the settings, which are read anew
        let same = || State { caps: Some(driver::spirit::CAPS.clone()), ..full("lama") };
        assert_eq!(shown(&run(same(), State::default(), ok)), shown(&State { settings: None, ..full("lama") }));
        assert_eq!(shown(&run(same(), full("baru"), ok)), shown(&full("baru")));
        // no mouse opened: as it was
        for answer in [(|| driver::Connect::Absent) as fn() -> _, || driver::Connect::Failed] {
            let st = run(other(), State::default(), answer);
            assert_eq!((shown(&st), st.caps.map(|c| c.id)), (shown(&full("lama")), Some(driver::compx::CAPS_SPIRIT_PRO.id)));
        }
        // the first sets everything and fails, the second opens and sets nothing
        let mut w = scripted(vec![], other());
        w.drivers.push(Box::new(Fills(|| driver::Connect::Failed, false, full("gagal"))));
        w.drivers.push(Box::new(Fills(ok, false, State::default())));
        assert!(w.connect_with(&here));
        assert_eq!(shown(&w.state()), shown(&State::default()));
    }

    #[test]
    fn a_round_is_kept_for_the_report() {
        let c = &driver::spirit::CAPS;
        let here = [c.usb_ids[0]];
        let last = |w: &Worker| -> Vec<(Tried, Option<String>)> { w.round.lock().unwrap().clone().unwrap().into_iter().map(|t| (t.result, t.error)).collect() };
        let e = |s: &str| Some(s.to_string());
        // failed with a reason, failed without one, absent with one
        let mut w = scripted(vec![vec![(Some("akses ditolak"), 2)], vec![(None, 2)], vec![(Some("tidur"), 0), (Some("tidur"), 0)]], State::default());
        assert!(w.round.lock().unwrap().is_none());
        assert!(!w.connect_with(&here));
        assert_eq!(last(&w), [(Tried::Failed, e("akses ditolak")), (Tried::Failed, None), (Tried::Absent, e("tidur"))]);
        // the next round replaces it; the same reason again is still that driver's
        assert!(!w.connect_with(&here));
        assert_eq!(last(&w), [(Tried::Absent, None), (Tried::Absent, None), (Tried::Absent, e("tidur"))]);
        // nothing plugged in: nothing was tried
        assert!(!w.connect_with(&[]));
        assert!(last(&w).is_empty());
        // an error from elsewhere is not a driver's reason
        let mut w = scripted(vec![vec![(None, 2)]], State { error: e("tulis gagal"), ..Default::default() });
        assert!(!w.connect_with(&here));
        assert_eq!(last(&w), [(Tried::Failed, None)]);
        // held by an official app: not asked, and named
        let mut w = scripted(vec![vec![(None, 1)]], State::default());
        w.apps = vec![c];
        assert!(!w.connect_with(&here));
        assert_eq!(last(&w), [(Tried::Blocked("SPIRIT"), None)]);
        assert!(!w.connect_with(&[]));
        assert!(last(&w).is_empty());
        // one opens: the later one is plugged in but not asked
        let mut w = scripted(vec![vec![(Some("x"), 2)], vec![(None, 1)], vec![(None, 1)]], State::default());
        assert!(w.connect_with(&here));
        assert_eq!(last(&w), [(Tried::Failed, e("x")), (Tried::Ok, None), (Tried::NotAsked, None)]);
    }
}
