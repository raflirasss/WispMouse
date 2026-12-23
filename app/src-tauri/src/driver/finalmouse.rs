// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/finalmouse/index.ts, src/drivers/finalmouse/hid.ts
//! Finalmouse UltralightX through its control dongle (VID 0x361D, PID 0x0100, usage page 0xFF00 / usage 1), and the
//! Starlight X (dongles 0x0300 / 0x0301, cable 0x0310 / 0x0311) as detected only. Protocol from OpenMouse's port of
//! Finalmouse's xpanel web app, whose ULX framing was checked against FinalmousePollingRateSwitcher (see
//! docs/finalmouse-protocol.md). Not tested on a real mouse: `verified: false`.
//!
//! - frame: OUTPUT report 4 (report 2 for the dongle query), 63 bytes `[2 + len, 0x80 | cmd, len, payload..]`; answers
//!   arrive as INPUT report 5 (mouse) / 3 (dongle) `[inner_len, cmd, len, payload..]`.
//! - status: commands 21 (lift-off query) and 96 (wake / send all) on report 4 and 10 (dongle info) on report 2, as
//!   xpanel sends them; the mouse answers DPI (3), polling (4), battery mV (5), firmware (11 / 12) and the rest.
//! - writes: DPI (16, u16 LE 50..26000), polling (17, u16 LE Hz), motion sync (18), lift-off (21, 1 or 2 mm). The mouse
//!   sends no acknowledgement, so every write is checked by a new status burst and put back when it differs.
//!
//! Never: 8000 Hz (the ladder stops at 4000), reboot (1), LPC reboot (8), pairing (40..42), FOTA / OTP, dongle LED and
//! tournament scroll (no read-back proven), anything Starlight X: its report ids are only inferred by OpenMouse.
//! No `family()`: the only ULX dongle id is listed, and newer Finalmouse ids speak the unproven Starlight X variant.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x361D;
const PID_ULX: u16 = 0x0100;
const PIDS_SLX: [u16; 4] = [0x0300, 0x0301, 0x0310, 0x0311];
const PAGE: u16 = 0xFF00;
const USAGE: u16 = 1;

const RID_DONGLE: u8 = 0x02;
const RID_DONGLE_IN: u8 = 0x03;
const RID_MAIN: u8 = 0x04;
const RID_MAIN_IN: u8 = 0x05;
const LEN: usize = 63;

const CMD_DONGLE_INFO: u8 = 10;
const CMD_DPI: u8 = 16;
const CMD_RATE: u8 = 17;
const CMD_MOTION_SYNC: u8 = 18;
const CMD_LOD: u8 = 21;
const CMD_WAKE_ALL: u8 = 96;

const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 26000;
/// xpanel's ULX ladder without 8000 Hz.
const RATES: [u16; 4] = [500, 1000, 2000, 4000];
const KEEP: u8 = 0;
const MODE_DONGLE: &str = "2.4 GHz";

const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS: [Extra; 2] =
    [Extra { key: "lod", label: "Lift-off distance", options: LOD }, Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE }];

pub static CAPS_ULX: Caps = Caps {
    id: "finalmouse-ulx",
    name: "Finalmouse UltralightX",
    models: &["Finalmouse UltralightX"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: 1,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 1,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    // xpanel is a web page: nothing to wait for on the PC
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[(VID, PID_ULX)],
};

pub static CAPS_SLX: Caps = Caps {
    id: "finalmouse-slx",
    name: "Finalmouse Starlight X",
    models: &["Finalmouse Starlight X (terdeteksi saja)"],
    verified: false,
    settings: false,
    dpi_min: 0,
    dpi_max: 0,
    dpi_step: 1,
    rates_hz: &[],
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 0,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: super::NO_ONBOARD,
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    // nothing is ever sent
    official_exe: None,
    usb_ids: &[(VID, 0x0300), (VID, 0x0301), (VID, 0x0310), (VID, 0x0311)],
};

/// xpanel's frame for `cmd` (report id not included).
pub fn frame(cmd: u8, payload: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = 2 + payload.len() as u8;
    f[1] = 0x80 | cmd;
    f[2] = payload.len() as u8;
    f[3..3 + payload.len()].copy_from_slice(payload);
    f
}

/// The only frames that go out: the three status queries and the four proven setting writes with valid values.
pub fn allowed(rid: u8, f: &[u8; LEN]) -> bool {
    let len = f[2] as usize;
    if f[0] as usize != 2 + len || f[1] & 0x80 == 0 || len > LEN - 3 || f[3 + len..].iter().any(|&b| b != 0) {
        return false;
    }
    let p = &f[3..3 + len];
    let u16le = |p: &[u8]| p[0] as u16 | (p[1] as u16) << 8;
    match (rid, f[1] & 0x7F, len) {
        (RID_DONGLE, CMD_DONGLE_INFO, 0) => true,
        (RID_MAIN, CMD_LOD | CMD_WAKE_ALL, 0) => true,
        (RID_MAIN, CMD_DPI, 2) => (DPI_MIN..=DPI_MAX).contains(&u16le(p)),
        (RID_MAIN, CMD_RATE, 2) => RATES.contains(&u16le(p)),
        (RID_MAIN, CMD_MOTION_SYNC, 1) => p[0] <= 1,
        (RID_MAIN, CMD_LOD, 1) => matches!(p[0], 1 | 2),
        _ => false,
    }
}

/// What one status burst told.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Telemetry {
    pub dpi: Option<u16>,
    pub hz: Option<u16>,
    pub millivolts: Option<u16>,
    pub soc: Option<u8>,
    pub charging: Option<u8>,
    pub lod: Option<u8>,
    pub motion_sync: Option<bool>,
    pub fw_mouse: Option<String>,
    pub fw_rf: Option<String>,
    pub fw_usb: Option<String>,
}

fn ascii(p: &[u8], len: usize) -> String {
    let n = len.saturating_sub(1).min(p.len());
    String::from_utf8_lossy(&p[..n]).trim_end_matches(['\0', ' ']).to_string()
}

impl Telemetry {
    /// One input report (report id first), decoded as OpenMouse's `decodeFinalmouseReport` does for the ULX.
    pub fn feed(&mut self, r: &[u8]) {
        let (Some(&rid), Some(data)) = (r.first(), r.get(1..)) else { return };
        if (rid != RID_MAIN_IN && rid != RID_DONGLE_IN) || data.len() < 3 {
            return;
        }
        let inner = (data[0] as usize).min(data.len() - 1);
        let body = &data[1..1 + inner];
        if body.len() < 2 {
            return;
        }
        let cmd = body[0];
        let plen = (body[1] as usize).min(body.len() - 2);
        let p = &body[2..2 + plen];
        let u16le = || (p.len() >= 2).then(|| p[0] as u16 | (p[1] as u16) << 8);
        if rid == RID_DONGLE_IN {
            if cmd == CMD_DONGLE_INFO {
                self.fw_usb = Some(ascii(p, plen));
            }
            return;
        }
        match cmd {
            3 => self.dpi = u16le().or(self.dpi),
            4 => self.hz = u16le().or(self.hz),
            5 => self.millivolts = u16le().or(self.millivolts),
            11 => self.fw_rf = Some(ascii(p, plen)),
            12 => self.fw_mouse = Some(ascii(p, plen)),
            18 if !p.is_empty() => self.motion_sync = Some(p[0] == 1),
            21 if !p.is_empty() => self.lod = Some(p[0]),
            37 if !p.is_empty() => self.charging = Some(p[0]),
            38 if p.len() >= 3 => {
                self.soc = Some(p[0]);
                self.millivolts = Some(p[1] as u16 | (p[2] as u16) << 8);
            }
            _ => {}
        }
    }

    pub fn settings(&self) -> Option<Settings> {
        let mut dpi = [0u16; STAGES];
        dpi[0] = self.dpi?;
        let mut extras = std::collections::BTreeMap::new();
        if let Some(l) = self.lod.filter(|l| matches!(l, 1 | 2)) {
            extras.insert("lod".to_string(), l as u16);
        }
        if let Some(m) = self.motion_sync {
            extras.insert("motion_sync".to_string(), m as u16);
        }
        Some(Settings {
            rate_idx: self.hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: 1,
            active_stage: 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras,
        })
    }

    pub fn battery(&self) -> Option<Battery> {
        let percent = self.soc.filter(|&s| s <= 100).or_else(|| self.millivolts.map(battery_percent));
        if percent.is_none() && self.charging.is_none() {
            return None;
        }
        Some(Battery { percent, charging: self.charging == Some(1), ..Battery::now() })
    }
}

/// xpanel's ULX voltage curve.
pub fn battery_percent(mv: u16) -> u8 {
    const V: [f64; 7] = [3.0, 3.62, 3.66, 3.74, 3.88, 4.17, 4.38];
    const P: [f64; 7] = [0.2, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0];
    let v = mv as f64 / 1000.0;
    if mv == 0 || v <= V[0] {
        return 0;
    }
    if v >= V[6] {
        return 100;
    }
    for i in 0..6 {
        if v >= V[i] && v <= V[i + 1] {
            return (P[i] + (P[i + 1] - P[i]) * (v - V[i]) / (V[i + 1] - V[i])).round() as u8;
        }
    }
    0
}

/// The writes that turn `cur` into `new` (only what changed), each a (report id, frame).
fn writes(cur: &Telemetry, new: &Settings) -> Result<Vec<(u8, [u8; LEN])>, String> {
    let mut out = Vec::new();
    let dpi = new.dpi[0];
    if Some(dpi) != cur.dpi {
        out.push((RID_MAIN, frame(CMD_DPI, &dpi.to_le_bytes())));
    }
    if new.rate_idx != KEEP {
        let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        if Some(hz) != cur.hz {
            out.push((RID_MAIN, frame(CMD_RATE, &hz.to_le_bytes())));
        }
    }
    if let Some(&l) = new.extras.get("lod") {
        if cur.lod.is_none() {
            return Err("lift-off distance belum terbaca dari mouse".into());
        }
        if Some(l as u8) != cur.lod {
            out.push((RID_MAIN, frame(CMD_LOD, &[l as u8])));
        }
    }
    if let Some(&m) = new.extras.get("motion_sync") {
        // without a reading there is no read-back for it
        let Some(now) = cur.motion_sync else { return Err("motion sync belum terbaca dari mouse".into()) };
        if (m == 1) != now {
            out.push((RID_MAIN, frame(CMD_MOTION_SYNC, &[m as u8])));
        }
    }
    if let Some((rid, f)) = out.iter().find(|(r, f)| !allowed(*r, f)) {
        return Err(format!("frame {:02X?} (report {rid}) tidak ada di whitelist", &f[..6]));
    }
    Ok(out)
}

/// The value of one written field in a burst, to compare.
fn field(t: &Telemetry, cmd: u8) -> Option<u16> {
    match cmd {
        CMD_DPI => t.dpi,
        CMD_RATE => t.hz,
        CMD_LOD => t.lod.map(u16::from),
        CMD_MOTION_SYNC => t.motion_sync.map(u16::from),
        _ => None,
    }
}

/// The frames that put each field of `todo` back to its value in `cur` (only whitelisted ones).
fn undo(cur: &Telemetry, todo: &[(u8, [u8; LEN])]) -> Vec<(u8, [u8; LEN])> {
    todo.iter()
        .filter_map(|(rid, f)| {
            let cmd = f[1] & 0x7F;
            let v = field(cur, cmd)?;
            let back = match cmd {
                CMD_DPI | CMD_RATE => frame(cmd, &v.to_le_bytes()),
                _ => frame(cmd, &[v as u8]),
            };
            allowed(*rid, &back).then_some((*rid, back))
        })
        .collect()
}

/// What `new` asked for is what the mouse reports now.
fn matches(t: &Telemetry, new: &Settings) -> bool {
    t.dpi == Some(new.dpi[0])
        && (new.rate_idx == KEEP || t.hz == RATES.get(new.rate_idx as usize - 1).copied())
        && new.extras.get("lod").is_none_or(|&l| t.lod == Some(l as u8))
        && new.extras.get("motion_sync").is_none_or(|&m| t.motion_sync == Some(m == 1))
}

fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    s
}

// ---------- UltralightX driver ----------

pub struct Finalmouse {
    dev: Option<hid::Device>,
    plugged: bool,
    last: Telemetry,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Finalmouse {
    fn default() -> Self {
        Finalmouse {
            dev: None,
            plugged: false,
            last: Telemetry::default(),
            #[cfg(test)]
            sim: None,
        }
    }
}

impl Finalmouse {
    fn send(&mut self, rid: u8, f: &[u8; LEN]) -> Result<(), String> {
        if !allowed(rid, f) {
            return Err(format!("frame {:02X?} (report {rid}) tidak ada di whitelist", &f[..6]));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.take(rid, f);
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.write_report(rid, f).map(|_| ())
    }

    fn recv(&mut self, buf: &mut [u8], ms: i32) -> Result<usize, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.next(buf));
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.read_timeout(buf, ms)
    }

    /// xpanel's status burst; waits up to 1 s for DPI and polling, then until the reports stop (at most 0.5 s more).
    fn burst(&mut self) -> Result<Telemetry, String> {
        let mut buf = [0u8; 65];
        while self.recv(&mut buf, 0)? > 0 {}
        self.send(RID_MAIN, &frame(CMD_LOD, &[]))?;
        self.send(RID_MAIN, &frame(CMD_WAKE_ALL, &[]))?;
        self.send(RID_DONGLE, &frame(CMD_DONGLE_INFO, &[]))?;
        let mut t = Telemetry::default();
        let first = Instant::now() + Duration::from_millis(1000);
        while t.dpi.is_none() || t.hz.is_none() {
            let Some(left) = first.checked_duration_since(Instant::now()) else { break };
            let n = self.recv(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            t.feed(&buf[..n]);
        }
        let settle = Instant::now() + Duration::from_millis(500);
        while Instant::now() < settle {
            let n = self.recv(&mut buf, 75)?;
            if n == 0 {
                break;
            }
            t.feed(&buf[..n]);
        }
        if t.dpi.is_none() || t.hz.is_none() {
            return Err("mouse tidak menjawab (nyalakan mouse, tutup xpanel)".into());
        }
        Ok(t)
    }

    fn publish(&mut self, cx: &Ctx, t: Telemetry, ev: Event) {
        let set = t.settings();
        let bat = t.battery();
        let fw = t.fw_mouse.clone().unwrap_or_default();
        let rx = [t.fw_rf.clone(), t.fw_usb.clone()].into_iter().flatten().collect::<Vec<_>>().join(" / ");
        self.last = t;
        cx.update_event(
            |s| {
                s.settings = set;
                if bat.is_some() {
                    s.battery = bat;
                }
                if let Some(f) = s.firmware.as_mut() {
                    f.mouse = fw;
                    f.receiver = rx;
                }
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    fn present(&self) -> bool {
        hid::present(VID, PID_ULX)
    }
}

impl Driver for Finalmouse {
    fn caps(&self) -> &'static Caps {
        &CAPS_ULX
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        if !self.present() {
            return Connect::Absent;
        }
        let Some(path) = hid::find_collection(VID, PID_ULX, None, PAGE, Some(USAGE)) else { return Connect::Absent };
        let dev = match hid::Device::open(&path) {
            Ok(d) => d,
            Err(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka dongle Finalmouse: {e}")));
                return Connect::Failed;
            }
        };
        if (dev.caps.out_len as usize) < LEN + 1 {
            return Connect::Absent;
        }
        self.dev = Some(dev);
        self.plugged = true;
        self.last = Telemetry::default();
        cx.update(|s| {
            s.connected = true;
            s.responding = false;
            s.cable = false;
            s.mode = Some(MODE_DONGLE.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: CAPS_ULX.name.into(),
                receiver: String::new(),
                mouse: String::new(),
                model: CAPS_ULX.name.into(),
                max_dpi: DPI_MAX,
            });
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.plugged = false;
    }

    fn plug_changed(&mut self) -> bool {
        self.plugged != self.present()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.burst() {
            Ok(t) => self.publish(cx, t, Event::Changed),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(e);
            }),
        }
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let t = self.burst().ok()?;
        let bat = t.battery();
        // the burst also tells DPI / polling changed elsewhere
        if t.settings() != self.last.settings() {
            self.publish(cx, t, Event::Reread);
        }
        bat
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let t = self.burst()?;
        let set = t.settings();
        self.publish(cx, t, Event::Reread);
        Ok(set)
    }

    fn pump(&mut self, _cx: &Ctx) {}

    /// Sends only the changed fields, then checks them with a new burst; on a mismatch the old values go back.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.burst()?;
        let cur_set = cur.settings().ok_or("setting belum terbaca")?;
        check_settings(&CAPS_ULX, DPI_MAX, &for_check(&new), &for_check(&cur_set))?;
        let todo = writes(&cur, &new)?;
        if todo.is_empty() {
            self.publish(cx, cur, Event::Changed);
            return Ok(());
        }
        let mut sent = Ok(());
        for (rid, f) in &todo {
            sent = self.send(*rid, f);
            if sent.is_err() {
                break;
            }
            sleep(Duration::from_millis(20));
        }
        let after = self.burst();
        if sent.is_ok() && after.as_ref().is_ok_and(|t| matches(t, &new)) {
            self.publish(cx, after.unwrap(), Event::Changed);
            return Ok(());
        }
        // put back what was there, for each field that was sent and no longer reads as before
        for (rid, f) in undo(&cur, &todo) {
            let still = after.as_ref().is_ok_and(|t| field(t, f[1] & 0x7F) == field(&cur, f[1] & 0x7F));
            if !still {
                let _ = self.send(rid, &f);
                sleep(Duration::from_millis(20));
            }
        }
        if let Ok(t) = self.burst() {
            self.publish(cx, t, Event::Changed);
        }
        Err(match (sent, after) {
            (Err(e), _) => format!("kirim setting gagal: {e}"),
            (_, Err(e)) => format!("read-back gagal: {e}"),
            _ => "mouse tidak menyimpan setting; dikembalikan".into(),
        })
    }
}

// ---------- Starlight X: detected only ----------

fn slx_plugged() -> Option<u16> {
    let pids = hid::pids_of(VID);
    PIDS_SLX.iter().copied().find(|p| pids.contains(p))
}

/// Starlight X dongle or cable: no handle is opened, no byte is sent.
#[derive(Default)]
pub struct FinalmouseSlx {
    pid: Option<u16>,
}

impl Driver for FinalmouseSlx {
    fn caps(&self) -> &'static Caps {
        &CAPS_SLX
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let Some(pid) = slx_plugged() else { return Connect::Absent };
        self.pid = Some(pid);
        let cable = pid >= 0x0310;
        cx.update(|s| {
            s.connected = true;
            s.responding = true;
            s.cable = cable;
            s.mode = Some(if cable { "Kabel USB" } else { MODE_DONGLE }.into());
            s.error = None;
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.pid = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.pid.is_some() && slx_plugged() != self.pid
    }

    fn read_all(&mut self, cx: &Ctx) {
        cx.update(|s| {
            s.firmware = Some(Firmware { name: CAPS_SLX.name.into(), receiver: String::new(), mouse: String::new(), model: CAPS_SLX.name.into(), max_dpi: 0 });
            s.responding = true;
            s.error = None;
        });
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Err("Finalmouse Starlight X belum bisa diatur di Wispmouse (terdeteksi saja).".into())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// A ULX that answers each burst with DPI, polling, battery, LOD and motion sync, and applies the writes it gets
    /// (unless `stuck`).
    pub struct Sim {
        pub dpi: u16,
        pub hz: u16,
        pub lod: u8,
        pub sync: u8,
        pub stuck: bool,
        pub sent: Vec<(u8, [u8; LEN])>,
        queue: VecDeque<Vec<u8>>,
    }

    fn input(cmd: u8, p: &[u8]) -> Vec<u8> {
        let mut v = vec![RID_MAIN_IN, 2 + p.len() as u8, cmd, p.len() as u8];
        v.extend_from_slice(p);
        v
    }

    impl Sim {
        pub fn new() -> Self {
            Sim { dpi: 1600, hz: 8000, lod: 1, sync: 0, stuck: false, sent: Vec::new(), queue: VecDeque::new() }
        }
        pub fn take(&mut self, rid: u8, f: &[u8; LEN]) {
            self.sent.push((rid, *f));
            let p = &f[3..3 + f[2] as usize];
            match (rid, f[1] & 0x7F, p.len()) {
                (RID_MAIN, CMD_LOD, 0) => self.queue.push_back(input(21, &[self.lod])),
                (RID_MAIN, CMD_WAKE_ALL, 0) => {
                    self.queue.push_back(input(3, &self.dpi.to_le_bytes()));
                    self.queue.push_back(input(4, &self.hz.to_le_bytes()));
                    self.queue.push_back(input(5, &3880u16.to_le_bytes()));
                    self.queue.push_back(input(18, &[self.sync]));
                    self.queue.push_back(input(12, b"1.2.3\0"));
                }
                (RID_DONGLE, CMD_DONGLE_INFO, 0) => self.queue.push_back(vec![RID_DONGLE_IN, 8, CMD_DONGLE_INFO, 6, b'2', b'.', b'0', b'.', b'1', 0]),
                _ if self.stuck => {}
                (RID_MAIN, CMD_DPI, 2) => self.dpi = p[0] as u16 | (p[1] as u16) << 8,
                (RID_MAIN, CMD_RATE, 2) => self.hz = p[0] as u16 | (p[1] as u16) << 8,
                (RID_MAIN, CMD_MOTION_SYNC, 1) => self.sync = p[0],
                (RID_MAIN, CMD_LOD, 1) => self.lod = p[0],
                _ => {}
            }
        }
        pub fn next(&mut self, buf: &mut [u8]) -> usize {
            let Some(r) = self.queue.pop_front() else { return 0 };
            buf[..r.len()].copy_from_slice(&r);
            r.len()
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn sim_driver() -> Finalmouse {
        let mut f = Finalmouse::default();
        f.sim = Some(Sim::new());
        f.plugged = true;
        f
    }

    /// OpenMouse protocol.test.ts: framing and the ULX setting writes.
    #[test]
    fn frames_match_openmouse() {
        assert_eq!(frame(17, &[0x40, 0x1F])[..6], [4, 0x91, 2, 0x40, 0x1F, 0]);
        assert_eq!(frame(CMD_DPI, &1600u16.to_le_bytes())[..5], [4, 0x90, 2, 0x40, 0x06]);
        assert_eq!(frame(CMD_MOTION_SYNC, &[1])[..5], [3, 0x92, 1, 1, 0]);
        assert_eq!(frame(CMD_WAKE_ALL, &[])[..3], [2, 0xE0, 0]);
        assert_eq!(frame(CMD_DPI, &[]).len(), 63);
    }

    #[test]
    fn whitelist() {
        assert!(allowed(RID_MAIN, &frame(CMD_DPI, &1600u16.to_le_bytes())));
        assert!(allowed(RID_MAIN, &frame(CMD_RATE, &4000u16.to_le_bytes())));
        assert!(allowed(RID_MAIN, &frame(CMD_LOD, &[2])));
        assert!(allowed(RID_MAIN, &frame(CMD_LOD, &[])));
        assert!(allowed(RID_DONGLE, &frame(CMD_DONGLE_INFO, &[])));
        // 8000 Hz, reboot, pairing, dongle LED, a DPI out of range, the wrong report
        assert!(!allowed(RID_MAIN, &frame(CMD_RATE, &8000u16.to_le_bytes())));
        assert!(!allowed(RID_DONGLE, &frame(1, &[])));
        assert!(!allowed(RID_MAIN, &frame(8, &[])));
        assert!(!allowed(RID_MAIN, &frame(41, b"pair\x01\x02\x03\x04")));
        assert!(!allowed(RID_MAIN, &frame(42, b"gone")));
        assert!(!allowed(RID_MAIN, &frame(20, &[1])));
        assert!(!allowed(RID_MAIN, &frame(CMD_DPI, &26001u16.to_le_bytes())));
        assert!(!allowed(RID_MAIN, &frame(CMD_LOD, &[3])));
        assert!(!allowed(RID_DONGLE, &frame(CMD_DPI, &1600u16.to_le_bytes())));
        let mut junk = frame(CMD_LOD, &[1]);
        junk[10] = 1;
        assert!(!allowed(RID_MAIN, &junk));
    }

    /// OpenMouse protocol.test.ts decode cases and the xpanel battery curve points.
    #[test]
    fn decodes_reports() {
        let mut t = Telemetry::default();
        t.feed(&input(3, &[0x40, 0x06]));
        t.feed(&input(4, &[0x40, 0x1F]));
        t.feed(&input(18, &[1]));
        t.feed(&input(21, &[2]));
        t.feed(&input(12, &[49, 46, 50, 46, 51, 0]));
        assert_eq!((t.dpi, t.hz, t.motion_sync, t.lod), (Some(1600), Some(8000), Some(true), Some(2)));
        assert_eq!(t.fw_mouse.as_deref(), Some("1.2.3"));
        let s = t.settings().unwrap();
        assert_eq!(s.rate_idx, KEEP);
        assert_eq!(s.extras["lod"], 2);
        assert_eq!(battery_percent(3000), 0);
        assert_eq!(battery_percent(3880), 50);
        assert_eq!(battery_percent(4276), 88);
        assert_eq!(battery_percent(4380), 100);
    }

    #[test]
    fn apply_checks_by_burst_and_rolls_back() {
        let cx = ctx();
        let mut f = sim_driver();
        cx.update(|s| s.firmware = Some(Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: String::new(), max_dpi: DPI_MAX }));
        f.read_all(&cx);
        let st = cx.state();
        assert_eq!(st.battery.as_ref().unwrap().percent, Some(50));
        assert_eq!(st.firmware.as_ref().unwrap().mouse, "1.2.3");
        let mut s = st.settings.unwrap();
        assert_eq!(s.dpi[0], 1600);
        s.dpi[0] = 800;
        s.rate_idx = 4; // 4000 Hz
        s.extras.insert("motion_sync".into(), 1);
        f.apply_settings(&cx, s.clone()).unwrap();
        let sim = f.sim.as_ref().unwrap();
        assert_eq!((sim.dpi, sim.hz, sim.sync), (800, 4000, 1));
        assert!(sim.sent.iter().all(|(r, fr)| allowed(*r, fr)));
        // a mouse that ignores writes: the change fails and the old values are sent back
        f.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 3200;
        assert!(f.apply_settings(&cx, s).is_err());
        let sim = f.sim.as_ref().unwrap();
        let dpi_writes: Vec<u16> =
            sim.sent.iter().filter(|(r, fr)| *r == RID_MAIN && fr[1] & 0x7F == CMD_DPI).map(|(_, fr)| fr[3] as u16 | (fr[4] as u16) << 8).collect();
        assert_eq!(dpi_writes, vec![800, 3200]);
        assert_eq!(cx.state().settings.unwrap().dpi[0], 800);
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS_ULX.rates_hz.contains(&8000));
        assert!(!CAPS_ULX.verified && !CAPS_SLX.settings);
        assert!(CAPS_SLX.usb_ids.iter().all(|id| !CAPS_ULX.usb_ids.contains(id)));
    }
}
