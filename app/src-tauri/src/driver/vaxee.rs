// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/vaxee/index.ts, src/drivers/vaxee/hid.ts
//! VAXEE mice (VID 0x3057) with the VAXEE Control Center v3.6 protocol (docs/vaxee-protocol.md). Not tested on a real
//! mouse (OpenMouse has no capture either), so `verified: false`.
//!
//! - transport: vendor collection, usage page 0xFF05 usage 1, FEATURE report 0x0E (63 bytes after the id).
//! - request `A5 <cmd> <1 read | 2 write> <len> <values..>`; reply read `A5 <cmd> 01 <len> <data..>`, write ack
//!   `A5 <cmd> 03 ..` (some firmware sends none; the read-back decides).
//! - identify (read-only): command 0x0A = the mouse's own product id (2 bytes LE).
//! - settings: DPI stage values (cmd 4), active stage (2), polling code (7), debounce index (5), LOD (9), tracking (8),
//!   trajectory (0x13); battery (0x0B steps of 5 %), charging (0x10).
//!
//! Sent: reads of those commands; writes of cmd 2, 4, 5, 7, 8, 9, 0x13 only. Never: DPI-stage enable (3), profile (0x14),
//! polling code 5 (8000 Hz) and nothing else. Every write is read back and the old value written again when it differs.
//! A VAXEE id in no list is taken through `family` only after the identify read answered.

use super::{check_settings, Caps, Connect, Ctx, Driver, DpiRange, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x3057;
const PAGE: u16 = 0xFF05;
const RID: u8 = 0x0E;
const SIZE: usize = 63;

const IDS: [u16; 18] = [
    0x1001, 0x1002, 0x1003, 0x1004, 0x1005, 0x1006, 0x1007, 0x1008, 0x1009, 0x1010, 0x1011, 0x1012, 0x1013, 0x0005, 0x2001, 0x1014, 0x2002,
    0x1015,
];
/// Receivers (dongles); the other ids are the mouse on its cable.
const RECEIVERS: [u16; 5] = [0x0005, 0x1001, 0x1002, 0x2001, 0x2002];
/// Ids that offer 2000 / 4000 Hz (OpenMouse `getSupportedPollingRates`).
const FAST: [u16; 3] = [0x1002, 0x2001, 0x2002];
/// Ids whose tracking command (8) is two bytes: [performance, motion sync].
const TWO_BYTE_TRACKING: [u16; 3] = [0x2002, 0x1014, 0x1015];

const NAMES: [(u16, &str); 13] = [
    (0x1003, "XE Wireless"),
    (0x1004, "NP-01S Wireless"),
    (0x1005, "AX Wireless"),
    (0x1006, "NP-01 Wireless"),
    (0x1007, "XE-S Wireless"),
    (0x1008, "XE-S-L Wireless"),
    (0x1009, "VAXEE x Ninjutso Sora"),
    (0x1010, "E1 Wireless"),
    (0x1011, "NP-01S V2 Wireless"),
    (0x1012, "XE V2 Wireless"),
    (0x1013, "NP-01S Ergo Wireless"),
    (0x1014, "NP-01S V3 Wireless"),
    (0x1015, "NP-01 Ergo Wireless"),
];

const C_FIRMWARE: u8 = 0x01;
const C_STAGE: u8 = 0x02;
const C_DPI: u8 = 0x04;
const C_DEBOUNCE: u8 = 0x05;
const C_POLL: u8 = 0x07;
const C_TRACK: u8 = 0x08;
const C_LOD: u8 = 0x09;
const C_MOUSE_PID: u8 = 0x0A;
const C_BATTERY: u8 = 0x0B;
const C_CHARGING: u8 = 0x10;
const C_TRAJ: u8 = 0x13;
/// Every command a write may carry.
const WRITABLE: [u8; 7] = [C_STAGE, C_DPI, C_DEBOUNCE, C_POLL, C_TRACK, C_LOD, C_TRAJ];

const STAGE_COUNT: u8 = 4;
const RATES: [u16; 4] = [500, 1000, 2000, 4000];
/// Debounce index 1..5 -> ms.
const DEBOUNCE: [u8; 5] = [2, 3, 4, 8, 0];
const KEEP: u8 = 0;

const LOD: &[(u16, &str)] = &[(1, "Rendah"), (2, "Tinggi")];
const TRAJ: &[(u16, &str)] = &[(0, "Smooth"), (1, "Stable")];
static EXTRAS: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "perf_mode", label: "Mode performa", options: TOGGLE },
    Extra { key: "trajectory", label: "Lintasan tracking", options: TRAJ },
];
static EXTRAS_BASIC: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

/// 100..26000 in 50 steps, the grid every model takes.
static RANGES: [DpiRange; 1] = [DpiRange { min: 100, max: 26000, step: 50 }];

const FAMILY: [(u16, u16); 1] = [(VID, PAGE)];
const MODE_CABLE: &str = "Kabel USB";
const MODE_DONGLE: &str = "Dongle 2.4 GHz";

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], verified: bool, rates: &'static [u16], extras: &'static [Extra]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified,
        settings: true,
        dpi_min: 100,
        dpi_max: 26000,
        dpi_step: 50,
        rates_hz: rates,
        debounce_max: 8,
        debounce_opts: &[0, 2, 3, 4, 8],
        dpi_ranges: &RANGES,
        max_stages: STAGE_COUNT,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: Some("VAXEE"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB,
    }
}

const fn ids() -> [(u16, u16); 18] {
    let mut o = [(VID, 0); 18];
    let mut i = 0;
    while i < 18 {
        o[i].1 = IDS[i];
        i += 1;
    }
    o
}
static USB: [(u16, u16); 18] = ids();

const MODELS: &[&str] = &[
    "VAXEE XE Wireless",
    "VAXEE NP-01S Wireless",
    "VAXEE AX Wireless",
    "VAXEE NP-01 Wireless",
    "VAXEE XE-S Wireless",
    "VAXEE XE-S-L Wireless",
    "VAXEE x Ninjutso Sora",
    "VAXEE E1 Wireless",
    "VAXEE NP-01S V2 Wireless",
    "VAXEE XE V2 Wireless",
    "VAXEE NP-01S Ergo Wireless",
    "VAXEE NP-01S V3 Wireless",
    "VAXEE NP-01 Ergo Wireless",
];
pub static CAPS: Caps = caps("vaxee", "VAXEE", MODELS, false, &RATES, &EXTRAS);
/// An unlisted VAXEE id that answered the identify read: only what every model takes.
pub static CAPS_BASIC: Caps = {
    let mut c = caps("vaxee-basic", "VAXEE (model belum dikenal)", &[], false, &[500, 1000], &EXTRAS_BASIC);
    // the sensor of an unknown model is not known: its DPI is shown and kept, never written
    c.onboard.dpi_readonly = true;
    c
};

// ---------- codec ----------

/// A request frame (63 bytes). Panics never: callers pass lengths the whitelist already checked.
pub fn request(cmd: u8, len: u8, values: &[u8], write: bool) -> [u8; SIZE] {
    let mut b = [0u8; SIZE];
    b[..4].copy_from_slice(&[0xA5, cmd, if write { 2 } else { 1 }, len]);
    for (i, v) in values.iter().take(SIZE - 4).enumerate() {
        b[4 + i] = *v;
    }
    b
}

/// The data of a read reply (report id first or not) for `cmd`, at least `min` bytes.
pub fn reply_data(r: &[u8], cmd: u8, min: usize) -> Option<Vec<u8>> {
    let o = usize::from(r.first() == Some(&RID));
    let b = r.get(o..)?;
    if b.len() < 4 || b[0] != 0xA5 || b[1] != cmd || b[2] != 0x01 {
        return None;
    }
    let len = b[3] as usize;
    (len >= min && b.len() >= 4 + len).then(|| b[4..4 + len].to_vec())
}

fn poll_hz(code: u8) -> Option<u16> {
    [None, Some(500), Some(1000), Some(2000), Some(4000), Some(8000)].get(code as usize).copied().flatten()
}

/// Polling code for `hz`; 8000 Hz is never produced.
fn poll_code(hz: u16) -> Option<u8> {
    RATES.iter().position(|&r| r == hz).map(|i| i as u8 + 1)
}

/// The whitelist of every write frame: command, length and value ranges.
pub fn write_allowed(f: &[u8; SIZE]) -> bool {
    let (cmd, len, v) = (f[1], f[3], &f[4..]);
    f[0] == 0xA5
        && f[2] == 2
        && WRITABLE.contains(&cmd)
        && match cmd {
            C_STAGE => len == 1 && (1..=STAGE_COUNT).contains(&v[0]),
            C_DPI => {
                let d = v[1] as u16 | (v[2] as u16) << 8;
                len == 3 && (1..=STAGE_COUNT).contains(&v[0]) && RANGES[0].contains(d)
            }
            C_DEBOUNCE => len == 1 && (1..=5).contains(&v[0]),
            C_POLL => len == 1 && (1..=4).contains(&v[0]),
            C_TRACK => (len == 1 && (1..=4).contains(&v[0])) || (len == 2 && v[0] <= 1 && v[1] <= 1),
            C_LOD => len == 1 && (1..=2).contains(&v[0]),
            C_TRAJ => len == 1 && v[0] <= 1,
            _ => false,
        }
}

/// What the mouse holds, as the driver reads it.
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub stage: u8,
    pub dpi: [u16; 4],
    pub rate_hz: u16,
    pub lod: u8,
    pub debounce: Option<u8>,
    pub perf: Option<bool>,
    pub motion: Option<bool>,
    pub traj: Option<u8>,
}

impl Snap {
    pub fn settings(&self, rate_idx: u8) -> Settings {
        let mut dpi = [0u16; STAGES];
        dpi[..4].copy_from_slice(&self.dpi);
        let mut extras = std::collections::BTreeMap::new();
        extras.insert("lod".to_string(), self.lod as u16);
        if let Some(p) = self.perf {
            extras.insert("perf_mode".to_string(), p as u16);
        }
        if let Some(m) = self.motion {
            extras.insert("motion_sync".to_string(), m as u16);
        }
        if let Some(t) = self.traj {
            extras.insert("trajectory".to_string(), t as u16);
        }
        Settings {
            rate_idx,
            dpi_count: STAGE_COUNT,
            active_stage: self.stage,
            dpi,
            scroll_reversed: false,
            debounce_ms: self.debounce.unwrap_or(0),
            extras,
        }
    }
}

// ---------- driver ----------

pub struct Vaxee {
    dev: Option<hid::Device>,
    pid: u16,
    mouse_pid: u16,
    known: bool,
    basic: bool,
    two_byte: bool,
    plugged: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Vaxee {
    fn default() -> Self {
        Vaxee { dev: None, pid: 0, mouse_pid: 0, known: true, basic: false, two_byte: false, plugged: false, #[cfg(test)] sim: None }
    }
}

impl Vaxee {
    fn xfer(&mut self, req: &[u8; SIZE]) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.xfer(req));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.set_feature(RID, req)?;
        std::thread::sleep(std::time::Duration::from_millis(100));
        dev.get_feature(RID)
    }

    /// A read with up to 3 tries (a receiver can answer the previous request).
    fn read(&mut self, cmd: u8, min: usize) -> Result<Vec<u8>, String> {
        let req = request(cmd, min as u8, &[], false);
        for _ in 0..3 {
            if let Ok(r) = self.xfer(&req) {
                if let Some(d) = reply_data(&r, cmd, min) {
                    return Ok(d);
                }
            }
            #[cfg(not(test))]
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        Err(format!("tidak ada jawaban untuk perintah {cmd:02X}"))
    }

    /// A read with an argument (DPI stage).
    fn read_arg(&mut self, cmd: u8, len: u8, arg: u8, min: usize) -> Result<Vec<u8>, String> {
        let req = request(cmd, len, &[arg], false);
        for _ in 0..3 {
            if let Ok(r) = self.xfer(&req) {
                if let Some(d) = reply_data(&r, cmd, min) {
                    if d[0] == arg {
                        return Ok(d);
                    }
                }
            }
            #[cfg(not(test))]
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        Err("tidak ada jawaban DPI".into())
    }

    fn write(&mut self, cmd: u8, values: &[u8]) -> Result<(), String> {
        let req = request(cmd, values.len() as u8, values, true);
        if !write_allowed(&req) {
            return Err(format!("frame {cmd:02X} tidak ada di whitelist VAXEE"));
        }
        self.xfer(&req).map(|_| ())
    }

    fn read_tracking(&mut self) -> Result<(bool, bool), String> {
        if self.two_byte {
            let d = self.read(C_TRACK, 2)?;
            if d[0] > 1 || d[1] > 1 {
                return Err("tracking tidak dikenal".into());
            }
            Ok((d[0] == 1, d[1] == 1))
        } else {
            let c = self.read(C_TRACK, 1)?[0];
            if !(1..=4).contains(&c) {
                return Err("tracking tidak dikenal".into());
            }
            Ok((c == 1 || c == 3, c == 3 || c == 4))
        }
    }

    fn write_tracking(&mut self, perf: bool, motion: bool) -> Result<(), String> {
        if self.two_byte {
            self.write(C_TRACK, &[perf as u8, motion as u8])
        } else {
            self.write(C_TRACK, &[(if perf { 1 } else { 2 }) + if motion { 2 } else { 0 }])
        }
    }

    fn snap(&mut self) -> Result<Snap, String> {
        let stage = self.read(C_STAGE, 1)?[0];
        if !(1..=STAGE_COUNT).contains(&stage) {
            return Err(format!("stage DPI {stage} tidak valid"));
        }
        let mut dpi = [0u16; 4];
        for (i, d) in dpi.iter_mut().enumerate() {
            let r = self.read_arg(C_DPI, 3, i as u8 + 1, 3)?;
            *d = r[1] as u16 | (r[2] as u16) << 8;
        }
        let code = self.read(C_POLL, 1)?[0];
        let rate_hz = poll_hz(code).ok_or("kode polling tidak dikenal")?;
        let lod = self.read(C_LOD, 1)?[0];
        if !(1..=2).contains(&lod) {
            return Err(format!("kode LOD {lod} tidak valid"));
        }
        let debounce = self.read(C_DEBOUNCE, 1).ok().and_then(|d| DEBOUNCE.get((d[0] as usize).wrapping_sub(1)).copied());
        let tracking = if self.basic { None } else { self.read_tracking().ok() };
        let traj = if self.basic { None } else { self.read(C_TRAJ, 1).ok().map(|d| d[0]).filter(|&t| t <= 1) };
        Ok(Snap { stage, dpi, rate_hz, lod, debounce, perf: tracking.map(|t| t.0), motion: tracking.map(|t| t.1), traj })
    }

    fn rate_idx(&self, hz: u16) -> u8 {
        self.rates().iter().position(|&r| r == hz).map_or(KEEP, |i| i as u8 + 1)
    }

    fn rates(&self) -> &'static [u16] {
        if self.basic { &[500, 1000] } else { &RATES }
    }

    /// What this id takes: 2000/4000 Hz only on the fast receivers.
    fn limits(&self) -> Limits {
        let fast = FAST.contains(&self.pid) || FAST.contains(&self.mouse_pid);
        Limits { rates_hz: (!fast && !self.basic).then(|| vec![500, 1000]), ..Default::default() }
    }

    fn publish(&self, cx: &Ctx, snap: &Snap, ev: Event) {
        let set = snap.settings(self.rate_idx(snap.rate_hz));
        let limits = self.limits();
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(limits);
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    fn present(&self) -> bool {
        self.pid != 0 && hid::present(VID, self.pid)
    }

    /// Open `pid`, identify the mouse. Err = not a VAXEE control collection / did not answer.
    fn open(&mut self, pid: u16) -> Result<(), String> {
        let path = hid::find_collection(VID, pid, None, PAGE, Some(1)).ok_or("tidak ada collection")?;
        let dev = hid::Device::open_shared(&path)?;
        if dev.caps.feature_len < 5 {
            return Err("report fitur terlalu pendek".into());
        }
        self.dev = Some(dev);
        self.pid = pid;
        self.two_byte = TWO_BYTE_TRACKING.contains(&pid);
        Ok(())
    }

    /// The mouse's own product id, read-only.
    fn identify(&mut self) -> Result<u16, String> {
        let d = self.read(C_MOUSE_PID, 2)?;
        Ok(d[0] as u16 | (d[1] as u16) << 8)
    }

    fn candidates(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = IDS.iter().copied().filter(|&p| ids.contains(&(VID, p))).collect();
        out.extend(super::unlisted(VID, PAGE));
        out
    }
}

impl Driver for Vaxee {
    fn caps(&self) -> &'static Caps {
        if self.basic { &CAPS_BASIC } else { &CAPS }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        for pid in self.candidates() {
            let listed = IDS.contains(&pid);
            if self.open(pid).is_err() {
                self.release();
                continue;
            }
            let mouse = match self.identify() {
                Ok(m) => m,
                // a listed id may be a receiver whose mouse sleeps; an unlisted one must answer
                Err(_) if listed => 0,
                Err(_) => {
                    self.release();
                    continue;
                }
            };
            self.mouse_pid = mouse;
            self.known = listed;
            self.basic = !listed;
            self.plugged = true;
            let receiver = RECEIVERS.contains(&pid);
            let name = NAMES.iter().find(|(p, _)| *p == mouse).map_or("VAXEE", |(_, n)| n);
            let model = if name == "VAXEE" { name.to_string() } else { format!("VAXEE {name}") };
            let fw = self.read(C_FIRMWARE, 2).map(|d| format!("{:x}", d[0] as u16 | (d[1] as u16) << 8)).unwrap_or_default();
            let max = 26000;
            cx.update(|s| {
                s.connected = true;
                s.responding = mouse != 0;
                s.cable = !receiver;
                s.mode = Some(if receiver { MODE_DONGLE } else { MODE_CABLE }.into());
                s.battery_none = false;
                s.error = None;
                s.firmware = Some(Firmware { name: model.clone(), receiver: String::new(), mouse: fw, model, max_dpi: max });
            });
            return Connect::Ok;
        }
        Connect::Absent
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
        match self.snap() {
            Ok(s) => self.publish(cx, &s, Event::Changed),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn refresh_model(&mut self, _cx: &Ctx) {}

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let steps = self.read(C_BATTERY, 1).ok()?[0];
        let charging = self.read(C_CHARGING, 1).ok().is_some_and(|d| d[0] != 0);
        Some(Battery { percent: (steps <= 20).then_some(steps * 5).filter(|&p| p > 0), charging, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let s = self.snap().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &s, Event::Reread);
        Ok(Some(s.settings(self.rate_idx(s.rate_hz))))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    /// Writes only what differs from the mouse's own values, each followed by a read-back; a mismatch writes the old
    /// value again and fails.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.snap().map_err(|e| format!("baca setting gagal: {e}"))?;
        let mut new = new;
        if self.basic {
            new.dpi[..4].copy_from_slice(&cur.dpi);
        }
        // every verified write is journalled: a later failure puts the earlier ones back too
        let mut undo: Vec<Undo> = Vec::new();
        let r = self.apply_steps(&cur, &new, &mut undo);
        if r.is_err() {
            for u in undo.into_iter().rev() {
                let _ = match u {
                    Undo::Raw(cmd, b) => self.write(cmd, &b),
                    Undo::Tracking(p, m) => self.write_tracking(p, m),
                };
            }
        }
        r?;
        let after = self.snap().map_err(|e| format!("read-back gagal: {e}"))?;
        self.publish(cx, &after, Event::Changed);
        Ok(())
    }
}

/// How to put one verified write back.
enum Undo {
    Raw(u8, Vec<u8>),
    Tracking(bool, bool),
}

impl Vaxee {
    /// The writes of one apply, each followed by a read-back (a failing one puts its own value back).
    fn apply_steps(&mut self, cur: &Snap, new: &Settings, undo: &mut Vec<Undo>) -> Result<(), String> {
        let new = new.clone();
        let cur_set = cur.settings(self.rate_idx(cur.rate_hz));
        let mut chk = new.clone();
        if chk.rate_idx == KEEP {
            chk.rate_idx = 1;
        }
        let mut chk_cur = cur_set.clone();
        if chk_cur.rate_idx == KEEP {
            chk_cur.rate_idx = 1;
        }
        // extras this mouse did not report are not ours to write
        chk.extras.retain(|k, _| cur_set.extras.contains_key(k));
        check_settings(self.caps(), 26000, &chk, &chk_cur)?;
        let rate = if new.rate_idx == KEEP { None } else { Some(*self.rates().get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?) };
        if let Some(hz) = rate {
            if !self.limits().rates_hz.is_none_or(|r| r.contains(&hz)) {
                return Err("polling itu tidak didukung koneksi ini".into());
            }
            if hz > 1000 && cur.perf == Some(false) {
                return Err("Mode standar VAXEE dibatasi 1000 Hz. Nyalakan mode performa dulu.".into());
            }
        }
        // 1. DPI stage values
        for i in 0..4 {
            if new.dpi[i] != cur.dpi[i] {
                let d = new.dpi[i];
                self.write(C_DPI, &[i as u8 + 1, d as u8, (d >> 8) as u8])?;
                // the sensor takes a new value only when the active stage is selected again (as the official app does)
                let reselected = self.read(C_STAGE, 1)?[0] == i as u8 + 1;
                if reselected {
                    self.write(C_STAGE, &[i as u8 + 1])?;
                }
                let got = self.read_arg(C_DPI, 3, i as u8 + 1, 3)?;
                if got[1] as u16 | (got[2] as u16) << 8 != d {
                    let o = cur.dpi[i];
                    let _ = self.write(C_DPI, &[i as u8 + 1, o as u8, (o >> 8) as u8]);
                    return Err("mouse tidak menyimpan DPI; dikembalikan".into());
                }
                let o = cur.dpi[i];
                if reselected {
                    undo.push(Undo::Raw(C_STAGE, vec![i as u8 + 1]));
                }
                undo.push(Undo::Raw(C_DPI, vec![i as u8 + 1, o as u8, (o >> 8) as u8]));
            }
        }
        if new.active_stage != cur.stage {
            self.write(C_STAGE, &[new.active_stage])?;
            if self.read(C_STAGE, 1)?[0] != new.active_stage {
                let _ = self.write(C_STAGE, &[cur.stage]);
                return Err("mouse tidak berpindah stage; dikembalikan".into());
            }
            undo.push(Undo::Raw(C_STAGE, vec![cur.stage]));
        }
        // 2. tracking mode first (it gates > 1000 Hz), then polling
        let want_perf = new.extras.get("perf_mode").map(|v| *v == 1).or(cur.perf);
        let want_motion = new.extras.get("motion_sync").map(|v| *v == 1).or(cur.motion);
        if (want_perf != cur.perf || want_motion != cur.motion) && cur.perf.is_some() {
            let (p, m) = (want_perf.unwrap_or(true), want_motion.unwrap_or(false));
            if !p && cur.rate_hz > 1000 && rate.is_none_or(|h| h > 1000) {
                return Err("Mode standar dibatasi 1000 Hz: turunkan polling dulu.".into());
            }
            if !p && !RECEIVERS.contains(&self.pid) {
                return Err("Mode standar tidak ada lewat kabel USB.".into());
            }
            self.write_tracking(p, m)?;
            if self.read_tracking()? != (p, m) {
                let _ = self.write_tracking(cur.perf.unwrap_or(true), cur.motion.unwrap_or(false));
                return Err("mouse tidak menyimpan mode tracking; dikembalikan".into());
            }
            undo.push(Undo::Tracking(cur.perf.unwrap_or(true), cur.motion.unwrap_or(false)));
        }
        if let Some(hz) = rate {
            if hz != cur.rate_hz {
                let code = poll_code(hz).ok_or("polling rate tidak valid")?;
                self.write(C_POLL, &[code])?;
                if poll_hz(self.read(C_POLL, 1)?[0]) != Some(hz) {
                    if let Some(old) = poll_code(cur.rate_hz) {
                        let _ = self.write(C_POLL, &[old]);
                    }
                    return Err("mouse tidak menyimpan polling; dikembalikan".into());
                }
                if let Some(old) = poll_code(cur.rate_hz) {
                    undo.push(Undo::Raw(C_POLL, vec![old]));
                }
            }
        }
        if new.debounce_ms != cur_set.debounce_ms && cur.debounce.is_some() {
            let idx = DEBOUNCE.iter().position(|&d| d == new.debounce_ms).ok_or("debounce tidak valid")? as u8 + 1;
            self.write(C_DEBOUNCE, &[idx])?;
            if self.read(C_DEBOUNCE, 1)?[0] != idx {
                let old = DEBOUNCE.iter().position(|&d| Some(d) == cur.debounce).map_or(1, |i| i as u8 + 1);
                let _ = self.write(C_DEBOUNCE, &[old]);
                return Err("mouse tidak menyimpan debounce; dikembalikan".into());
            }
            let old = DEBOUNCE.iter().position(|&d| Some(d) == cur.debounce).map_or(1, |i| i as u8 + 1);
            undo.push(Undo::Raw(C_DEBOUNCE, vec![old]));
        }
        if let Some(&l) = new.extras.get("lod") {
            if l as u8 != cur.lod {
                self.write(C_LOD, &[l as u8])?;
                if self.read(C_LOD, 1)?[0] != l as u8 {
                    let _ = self.write(C_LOD, &[cur.lod]);
                    return Err("mouse tidak menyimpan LOD; dikembalikan".into());
                }
                undo.push(Undo::Raw(C_LOD, vec![cur.lod]));
            }
        }
        if let (Some(&t), Some(old)) = (new.extras.get("trajectory"), cur.traj) {
            if t as u8 != old {
                self.write(C_TRAJ, &[t as u8])?;
                if self.read(C_TRAJ, 1)?[0] != t as u8 {
                    let _ = self.write(C_TRAJ, &[old]);
                    return Err("mouse tidak menyimpan trajectory; dikembalikan".into());
                }
                undo.push(Undo::Raw(C_TRAJ, vec![old]));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    /// A VAXEE mouse: registers by command; a write stores the payload, a read returns it. `stuck` ignores writes.
    pub struct Sim {
        pub reg: BTreeMap<u8, Vec<u8>>,
        pub stuck: bool,
        /// Writes to this command are echoed but not stored.
        pub stuck_cmd: Option<u8>,
        pub writes: Vec<[u8; SIZE]>,
    }

    impl Sim {
        pub fn new() -> Sim {
            let mut reg = BTreeMap::new();
            reg.insert(C_MOUSE_PID, vec![0x14, 0x10]);
            reg.insert(C_STAGE, vec![2]);
            for s in 1..=4u8 {
                let d: u16 = 400 * s as u16;
                reg.insert(0x80 + s, vec![s, d as u8, (d >> 8) as u8]);
            }
            reg.insert(C_POLL, vec![2]);
            reg.insert(C_LOD, vec![1]);
            reg.insert(C_DEBOUNCE, vec![1]);
            reg.insert(C_TRACK, vec![1, 0]);
            reg.insert(C_TRAJ, vec![0]);
            reg.insert(C_BATTERY, vec![16]);
            reg.insert(C_CHARGING, vec![0]);
            Sim { reg, stuck: false, stuck_cmd: None, writes: vec![] }
        }
        pub fn xfer(&mut self, r: &[u8; SIZE]) -> Vec<u8> {
            let (cmd, len) = (r[1], r[3] as usize);
            let key = if cmd == C_DPI { 0x80 + r[4] } else { cmd };
            if r[2] == 2 {
                assert!(write_allowed(r), "frame outside the whitelist: {:02X?}", &r[..8]);
                self.writes.push(*r);
                if !self.stuck && self.stuck_cmd != Some(cmd) {
                    self.reg.insert(key, r[4..4 + len].to_vec());
                }
                let mut a = vec![RID, 0xA5, cmd, 3, 1, 1];
                a.resize(64, 0);
                return a;
            }
            let data = self.reg.get(&key).cloned().unwrap_or_default();
            let mut a = vec![RID, 0xA5, cmd, 1, data.len() as u8];
            a.extend(&data);
            a.resize(64, 0);
            a
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn drv(pid: u16) -> Vaxee {
        Vaxee { pid, two_byte: TWO_BYTE_TRACKING.contains(&pid), sim: Some(Sim::new()), ..Default::default() }
    }

    #[test]
    fn frames_match_openmouse() {
        let r = request(C_DPI, 3, &[2, 0x20, 0x03], true);
        assert_eq!(&r[..7], &[0xA5, 0x04, 2, 3, 2, 0x20, 0x03]);
        assert_eq!(r.len(), 63);
        let rep = [RID, 0xA5, 0x04, 1, 3, 2, 0x20, 0x03];
        assert_eq!(reply_data(&rep, C_DPI, 3).unwrap(), vec![2, 0x20, 0x03]);
        // without the report id (other hosts), and an ack is not a read reply
        assert!(reply_data(&rep[1..], C_DPI, 3).is_some());
        assert!(reply_data(&[RID, 0xA5, 0x04, 3, 1, 1], C_DPI, 1).is_none());
        assert_eq!(poll_hz(5), Some(8000));
        assert_eq!(poll_code(4000), Some(4));
        assert_eq!(poll_code(8000), None);
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        assert!(write_allowed(&request(C_POLL, 1, &[4], true)));
        assert!(!write_allowed(&request(C_POLL, 1, &[5], true))); // 8000 Hz
        assert!(!write_allowed(&request(0x03, 1, &[1], true))); // DPI stage enable
        assert!(!write_allowed(&request(0x14, 1, &[1], true))); // profile
        assert!(!write_allowed(&request(C_DPI, 3, &[1, 75, 0], true))); // 75 DPI is off the 50 grid? 75 % 50 != 0
        assert!(write_allowed(&request(C_DPI, 3, &[1, 0x20, 0x03], true)));
        assert!(!write_allowed(&request(C_DPI, 3, &[5, 0x20, 0x03], true)));
        assert!(!write_allowed(&request(C_LOD, 1, &[3], true)));
        assert!(!write_allowed(&request(C_MOUSE_PID, 2, &[1, 1], true)));
    }

    #[test]
    fn reads_and_applies_with_read_back() {
        let cx = ctx();
        let mut v = drv(0x2001);
        v.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!(s.dpi[..4], [400, 800, 1200, 1600]);
        assert_eq!(s.active_stage, 2);
        s.dpi[1] = 1600;
        s.extras.insert("lod".into(), 2);
        v.apply_settings(&cx, s.clone()).unwrap();
        let sim = v.sim.as_ref().unwrap();
        // DPI write, stage re-select (it is the active stage), LOD write
        assert_eq!(sim.writes.iter().map(|w| w[1]).collect::<Vec<_>>(), vec![C_DPI, C_STAGE, C_LOD]);
        assert_eq!(cx.state().settings.unwrap().dpi[1], 1600);
        // nothing changed: no write at all
        let n = v.sim.as_ref().unwrap().writes.len();
        v.apply_settings(&cx, cx.state().settings.unwrap()).unwrap();
        assert_eq!(v.sim.as_ref().unwrap().writes.len(), n);
    }

    #[test]
    fn rolls_back_when_the_mouse_keeps_its_value() {
        let cx = ctx();
        let mut v = drv(0x2001);
        v.read_all(&cx);
        v.sim.as_mut().unwrap().stuck = true;
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 3200;
        assert!(v.apply_settings(&cx, s).is_err());
        // the old value was written back
        let last = v.sim.as_ref().unwrap().writes.last().unwrap();
        assert_eq!(&last[4..7], &[1, 0x90, 0x01]);
    }

    #[test]
    fn polling_rules() {
        let cx = ctx();
        // wired id: only 500/1000
        let mut v = drv(0x1003);
        v.read_all(&cx);
        assert_eq!(cx.state().limits.unwrap().rates_hz, Some(vec![500, 1000]));
        let mut s = cx.state().settings.unwrap();
        s.rate_idx = 4;
        assert!(v.apply_settings(&cx, s).is_err());
        // fast receiver in performance mode: 4000 Hz is fine, never 8000
        let mut v = drv(0x2001);
        v.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.rate_idx = 4;
        v.apply_settings(&cx, s).unwrap();
        assert_eq!(v.sim.as_ref().unwrap().reg[&C_POLL], vec![4]);
        // standard mode caps at 1000 Hz
        let mut v = drv(0x2001);
        v.sim.as_mut().unwrap().reg.insert(C_TRACK, vec![2]);
        v.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.rate_idx = 3;
        assert!(v.apply_settings(&cx, s).is_err());
    }

    #[test]
    fn unknown_model_keeps_its_dpi() {
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let cx = ctx();
        let mut v = drv(0x2001);
        v.basic = true;
        v.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 1600;
        s.extras.insert("lod".into(), 2);
        v.apply_settings(&cx, s).unwrap();
        assert!(v.sim.as_ref().unwrap().writes.iter().all(|w| w[1] != C_DPI));
        assert_eq!(cx.state().settings.unwrap().dpi[1], 800);
    }

    #[test]
    fn a_later_failure_puts_earlier_writes_back() {
        let cx = ctx();
        let mut v = drv(0x2001);
        v.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 1600;
        s.extras.insert("lod".into(), 2);
        // the LOD register ignores writes: the DPI written before it must come back
        v.sim.as_mut().unwrap().stuck_cmd = Some(C_LOD);
        assert!(v.apply_settings(&cx, s).is_err());
        let sim = v.sim.as_ref().unwrap();
        assert_eq!(sim.reg[&0x82], vec![2, 0x20, 0x03]);
    }

    #[test]
    fn identify_and_caps() {
        let mut v = drv(0x1003);
        assert_eq!(v.identify().unwrap(), 0x1014);
        assert!(v.model_known());
        v.basic = true;
        assert!(!CAPS_BASIC.rates_hz.contains(&1000) || CAPS_BASIC.rates_hz == [500, 1000]);
        assert_eq!(v.caps().id, "vaxee-basic");
        for c in [&CAPS, &CAPS_BASIC] {
            assert!(!c.verified && c.settings && !c.rates_hz.contains(&8000) && !c.onboard.save_permanent);
            assert!(!c.onboard.buttons_on_pc && c.onboard.lighting.is_none());
        }
        assert_eq!(CAPS.usb_ids.len(), 18);
        assert_eq!(FAMILY, [(0x3057, 0xFF05)]);
        let b = v.read(C_BATTERY, 1).unwrap();
        assert_eq!(b[0], 16);
    }
}
