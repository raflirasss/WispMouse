//! HID worker: one thread owns the device, serializes every request, listens for DPI-button
//! notifications and polls the battery now and then. Everything mouse-specific is in driver/.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::driver::{self, Caps, Connect, Ctx, Driver};
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings};

const RECONNECT_EVERY: Duration = Duration::from_secs(3);
const BATTERY_EVERY: Duration = Duration::from_secs(90);
/// While charging the level is polled more often, so "full" is noticed quickly.
const BATTERY_EVERY_CHARGING: Duration = Duration::from_secs(30);
const APP_CHECK_EVERY: Duration = Duration::from_secs(15);
/// Re-probe interval while the dongle is there but the mouse does not answer.
const PROBE_EVERY: Duration = Duration::from_secs(10);
const SCAN_EVERY: Duration = Duration::from_secs(4);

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
    /// The mouse came in by its protocol family and its model is not in the driver's list: only basic settings.
    pub unknown_model: bool,
}

impl State {
    /// Polling rates of the mouse (empty when unknown or not adjustable).
    pub fn rates(&self) -> &'static [u16] {
        self.caps.as_ref().map(|c| c.rates_hz).unwrap_or(&[])
    }
    /// Current polling rate in Hz (`rate_idx` is a 1-based index into the mouse's rate list).
    pub fn rate_hz(&self) -> Option<u16> {
        let s = self.settings.as_ref()?;
        self.rates().get(s.rate_idx.wrapping_sub(1) as usize).copied()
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
    /// Name to show for the mouse: the model when known, else the driver's generic name.
    pub fn model_name(&self) -> &str {
        match (&self.firmware, &self.caps) {
            (Some(f), _) => f.model.as_str(),
            (None, Some(c)) => c.name,
            (None, None) => "Mouse",
        }
    }
    /// Switch to `caps`; the readings of another mouse are dropped, they do not belong to this one.
    fn set_caps(&mut self, caps: &Caps) {
        if self.caps.as_ref().map(|c| c.id) != Some(caps.id) {
            self.firmware = None;
            self.settings = None;
            self.buttons = None;
            self.battery = None;
            self.light = None;
            self.profile = None;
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
}

type Reply = mpsc::Sender<Result<State, String>>;

pub enum Cmd {
    Refresh(Reply),
    /// "Simpan permanen di mouse": the user's button only. Changes no setting, so no undo entry.
    SaveToMouse(Reply),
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
    /// The command, only while the mouse is on the onboard profile it was made for (`Handle::call_on`).
    OnProfile(u8, Box<Cmd>, Reply),
}

/// How long a command may take.
pub const CALL: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Cmd>,
    pub state: Arc<Mutex<State>>,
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
    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
    pub fn snapshot(&self) -> State {
        self.state.lock().unwrap().clone()
    }
}

pub fn spawn(on_event: impl Fn(&State, Event) + Send + 'static) -> Handle {
    let (tx, rx) = mpsc::channel();
    let state = Arc::new(Mutex::new(State::default()));
    let shared = state.clone();
    std::thread::Builder::new()
        .name("hid".into())
        .spawn(move || {
            Worker { rx, cx: Ctx { shared, on_event: Box::new(on_event) }, drivers: driver::all(), active: None, apps: Vec::new(), quick: false, scan_error: None }.run()
        })
        .expect("spawn hid thread");
    Handle { tx, state }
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
}

impl Worker {
    fn run(mut self) {
        let mut next_connect = Instant::now();
        let mut next_battery = Instant::now() + self.battery_interval();
        let mut next_app_check = Instant::now();
        let mut next_scan = Instant::now() + SCAN_EVERY;
        let mut next_probe = Instant::now() + PROBE_EVERY;
        loop {
            let now = Instant::now();
            // plugging / unplugging the cable or dongle: reconnect so the best path and the charging flag follow
            if now >= next_scan {
                next_scan = now + SCAN_EVERY;
                if let Some(d) = self.drv() {
                    if d.plug_changed() {
                        self.release();
                        next_connect = now;
                    }
                }
            }
            if now >= next_app_check {
                next_app_check = now + APP_CHECK_EVERY;
                self.check_official_apps();
            }
            // mice an official app holds are skipped inside connect(); every other mouse still connects
            if self.active.is_none() && now >= next_connect {
                next_connect = now + RECONNECT_EVERY;
                if self.connect() {
                    self.with(|d, cx| d.read_all(cx));
                    next_battery = Instant::now() + self.battery_interval();
                }
            }
            match self.rx.recv_timeout(Duration::from_millis(60)) {
                Ok(cmd) => self.handle(cmd),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            self.with(|d, cx| d.pump(cx));
            // mouse went quiet (asleep / out of range) or its settings are still missing: a check every 10 s notices it
            // waking, instead of waiting up to 90 s for the battery tick. Nothing extra runs while it answers.
            if self.active.is_some() && Instant::now() >= next_probe {
                next_probe = Instant::now() + PROBE_EVERY;
                let st = self.state();
                if !st.responding && self.quick {
                    // its battery read answers: one short try (a full read of a sleeping mouse blocks for seconds)
                    if let Some(b) = self.with(|d, cx| d.read_battery(cx)).flatten() {
                        self.cx.update(|s| {
                            s.battery = Some(keep_percent(b, s.battery.as_ref()));
                            s.responding = true;
                        });
                        next_battery = Instant::now(); // full tick now: re-reads settings / model if still missing
                    }
                } else if needs_probe(&st) {
                    // no battery reading from this mouse (yet): a full read, which marks it responding when it answers
                    self.with(|d, cx| d.read_all(cx));
                    next_battery = Instant::now() + self.battery_interval();
                }
            }
            if self.active.is_some() && Instant::now() >= next_battery {
                next_battery = Instant::now() + self.battery_interval();
                // a sleeping mouse simply does not answer; retry the full read when it wakes
                if self.state().settings.is_none() {
                    self.with(|d, cx| d.read_all(cx));
                } else {
                    match self.with(|d, cx| d.read_battery(cx)) {
                        Some(Some(b)) => {
                            self.quick = true;
                            self.cx.update(|s| {
                                s.battery = Some(keep_percent(b, s.battery.as_ref()));
                                s.responding = true;
                            });
                            self.with(|d, cx| d.refresh_model(cx));
                        }
                        // no answer from a mouse whose battery read answered before: it went to sleep / out of range
                        Some(None) if self.quick && silent_means_asleep(&self.state()) => {
                            self.cx.update(|s| s.responding = false);
                        }
                        _ => {}
                    }
                }
            }
        }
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
        let r = f(&mut self.drivers[i], &self.cx);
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
        self.connect_with(&crate::hid::present_ids())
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
        for i in 0..self.drivers.len() {
            let c = self.drivers[i].caps();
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
            match self.drivers[i].connect(&self.cx) {
                Connect::Ok => {
                    self.active = Some(i);
                    self.quick = false;
                    // asked again: a driver may know only now which variant it opened (no light, fewer buttons)
                    let c = self.drivers[i].caps();
                    let unknown = !self.drivers[i].model_known();
                    self.cx.update(|s| {
                        s.set_caps(c);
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
        if let Some(d) = self.drv() {
            d.release();
        }
        self.active = None;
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
                s.set_caps(c);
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
        self.handle_cmd(cmd);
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

    fn handle_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Refresh(reply) => {
                self.with(|d, cx| d.read_all(cx));
                let _ = reply.send(Ok(self.state()));
            }
            Cmd::Report(reply) => {
                let r = self.guard().and_then(|_| {
                    self.with(|d, cx| d.diagnose(cx)).flatten().ok_or_else(|| "Laporan ini hanya untuk mouse Logitech.".to_string())
                });
                let _ = reply.send(r);
            }
            Cmd::SaveToMouse(reply) => {
                let r = self.guard().and_then(|_| {
                    if !self.state().caps.is_some_and(|c| c.onboard.save_permanent) {
                        return Err("Mouse ini tidak punya simpan permanen.".to_string());
                    }
                    self.with(|d, cx| d.save_to_mouse(cx)).unwrap_or_else(|| Err(not_connected()))
                });
                let _ = reply.send(r.map(|_| self.state()));
            }
            Cmd::ApplySettings(s, from, reply) => {
                let from = from.or_else(|| self.state().settings);
                let r = self.change_settings(|now| *now = rebase(&s, from.as_ref().unwrap_or(now), now)).map(|_| self.state());
                let _ = reply.send(r);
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
                let _ = reply.send(r);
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
                let _ = reply.send(r);
            }
            Cmd::SetProfile(n, reply) => {
                let r = self.guard().and_then(|_| {
                    if !(1..=self.profiles()).contains(&n) {
                        return Err("Profil tidak ada di mouse ini.".into());
                    }
                    self.with(|d, cx| d.set_profile(cx, n)).unwrap_or(Err(not_connected()))
                });
                let _ = reply.send(r.map(|_| self.state()));
            }
            Cmd::ApplyAll(s, b, light, reply) => {
                let r = self
                    .apply_settings(s)
                    .and_then(|_| {
                        let remap = self.state().caps.is_some_and(|c| c.buttons);
                        if !remap || self.state().buttons == Some(b) { Ok(()) } else { self.apply_buttons(b) }
                    })
                    .and_then(|_| match light {
                        Some(l) if self.state().light.is_some_and(|cur| cur != l) => self.apply_light(&l),
                        _ => Ok(()),
                    })
                    .map(|_| self.state());
                if let Some(reply) = reply {
                    let _ = reply.send(r);
                }
            }
            // One field changes: start from what the mouse has now (drivers that miss the DPI button re-read it in
            // fresh_settings), so a stage the user picked on the mouse is not written back.
            Cmd::SetStage(stage) => {
                let _ = self.change_settings(|s| s.active_stage = stage);
            }
            Cmd::SetRate(idx, reply) => {
                let r = self.change_settings(|s| s.rate_idx = idx).map(|_| self.state());
                if let Some(reply) = reply {
                    let _ = reply.send(r);
                }
            }
            Cmd::OnProfile(_, cmd, _) => self.handle_cmd(*cmd), // unwrapped in handle
            Cmd::UploadMacro(slots, keep, reply) => {
                let r = self.guard().and_then(|_| self.with(|d, cx| d.upload_macro(cx, &slots, &keep)).unwrap_or(Err(not_connected())));
                let _ = reply.send(r.map(|_| self.state()));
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

/// A reading without a level (charging over the cable, a level byte the driver cannot use) keeps the last known
/// level: the tray number stays and "full" can still fire. A new mouse starts empty (`State::set_caps`).
fn keep_percent(mut b: Battery, prev: Option<&Battery>) -> Battery {
    if b.percent.is_none() {
        b.percent = prev.and_then(|p| p.percent);
    }
    b
}

/// No battery reading on the tick means the mouse stopped answering, for a mouse with a battery and settings (a
/// wired-only model, or a detected-only one, has nothing to read). The worker asks this only after the same
/// connection gave a reading (`Worker::quick`): drivers that never read the battery on some path (cable) return None
/// while the mouse is awake. Drivers that set `responding` themselves (spirit, logitech) are unaffected.
fn silent_means_asleep(st: &State) -> bool {
    st.responding && !st.battery_none && st.caps.as_ref().is_some_and(|c| c.battery && c.settings)
}

/// The probe does a full read while the mouse does not answer or its settings are still unknown
/// (never for a detected-only mouse, which has no settings to read).
fn needs_probe(st: &State) -> bool {
    !st.responding || (st.settings.is_none() && st.caps.as_ref().is_none_or(|c| c.settings))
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

/// In-process snapshot of the process list (no tasklist.exe launch every 15 s). Returns the caps of every
/// driver whose official app is running.
fn official_apps_running() -> Vec<&'static Caps> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let all = driver::caps_all();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Vec::new();
        }
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found: Vec<&'static Caps> = Vec::new();
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            let name = String::from_utf16_lossy(&e.szExeFile[..len]);
            for c in all.iter().copied().filter(|c| is_official_exe(c, &name)) {
                if !found.iter().any(|f| f.id == c.id) {
                    found.push(c);
                }
            }
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
        found
    }
}

fn is_official_exe(c: &Caps, name: &str) -> bool {
    c.official_exe.is_some_and(|exe| name.eq_ignore_ascii_case(exe))
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let w = Worker {
            rx: mpsc::channel().1,
            cx,
            drivers: vec![Box::new(Fake { fresh, applied: applied.clone() })],
            active: Some(0),
            apps: Vec::new(),
            quick: false,
            scan_error: None,
        };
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
            ..Default::default()
        };
        st.set_caps(&spirit::CAPS); // same mouse: kept
        assert!(st.settings.is_some() && st.buttons.is_some());
        st.set_caps(&compx::CAPS_SPIRIT_PRO); // official app of another mouse took over
        assert!(st.settings.is_none() && st.buttons.is_none() && st.battery.is_none() && st.firmware.is_none());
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
        st.responding = false; // asleep
        assert!(needs_probe(&st));
        // detected-only mouse: no settings to wait for
        let caps = Caps { settings: false, ..driver::spirit::CAPS.clone() };
        let st = State { responding: true, caps: Some(caps), ..Default::default() };
        assert!(!needs_probe(&st));
    }

    fn bat(percent: Option<u8>, charging: bool) -> Option<Battery> {
        Some(Battery { percent, charging })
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
        let prev = Battery { percent: Some(64), charging: false };
        assert_eq!(keep_percent(Battery { percent: None, charging: true }, Some(&prev)), Battery { percent: Some(64), charging: true });
        assert_eq!(keep_percent(Battery { percent: Some(70), charging: true }, Some(&prev)).percent, Some(70));
        assert_eq!(keep_percent(Battery { percent: None, charging: true }, None).percent, None);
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
        Worker {
            rx: mpsc::channel().1,
            cx: Ctx { shared: Arc::new(Mutex::new(st)), on_event: Box::new(|_, _| {}) },
            drivers: drivers.into_iter().map(|s| Box::new(Scripted { script: s.into(), open: false }) as Box<dyn Driver>).collect(),
            active: None,
            apps: Vec::new(),
            quick: false,
            scan_error: None,
        }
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
}
