// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/drivers/keychron/mouse-4k-hid.ts, src/drivers/keychron/mouse-8k-nordic-hid.ts, src/keychron/index.ts, src/orbital/index.ts
//! Keychron 4K mice and the Nordic 8K mice (G3 Air, LM7 Air), VID 0x3434, usage page 0xFF0A. Not tested on a real
//! mouse: `verified: false`. See docs/keychron-protocol.md.
//!
//! - 64 byte output and input reports (id 0), checksum in byte 63 = 0xA1 - sum; `0x40` in byte 0 routes to the mouse
//!   behind a receiver. A reply echoes bytes 0 (without 0x40) and 3.
//! - settings blocks: the reply bytes go back at the same offsets with only the offered settings changed.
//! - writes reach the mouse's memory only; flash (`0A`) is sent only by "Simpan permanen di mouse".
//!
//! Never sent: buttons, profile switch, sleep, sensor angle, 8000 Hz, pairing, reset, firmware.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x3434;
const PAGE: u16 = 0xFF0A;
const USAGE: u16 = 1;
const LEN: usize = 64;
type Frame = [u8; LEN];
type Cmd = [u8; 3];
const C_VERSION: Cmd = [0x00, 0x81, 0x00];
const C_STATUS: Cmd = [0x01, 0x81, 0x01];
const C_SENSOR: Cmd = [0x04, 0x81, 0x01];
const C_SET_4K: Cmd = [0x04, 0xB5, 0x02];
const C_SET_SENSOR: Cmd = [0x04, 0xBC, 0x02];
const C_SYSTEM: Cmd = [0x04, 0x83, 0x03];
const C_SET_SYSTEM: Cmd = [0x04, 0x98, 0x04];
const C_SAVE: Cmd = [0x0A, 0x81, 0x01];
const KC_STAGES: usize = 5;
const RATES: [u16; 5] = [125, 500, 1000, 2000, 4000];
const KEEP: u8 = 0;

const WIRED_4K: [u16; 6] = [0xD040, 0xD046, 0xD03C, 0xD037, 0xD041, 0xD045];
const WIRED_NORDIC: [u16; 2] = [0xD077, 0x2801];
const RECEIVER_NORDIC: [u16; 2] = [0xD05B, 0xD078];
const USB_IDS: [(u16, u16); 18] = [
    (VID, 0xD040), (VID, 0xD046), (VID, 0xD03C), (VID, 0xD037), (VID, 0xD041), (VID, 0xD045),
    (VID, 0xD077), (VID, 0x2801), (VID, 0xD05B), (VID, 0xD078),
    (VID, 0xD024), (VID, 0xD026), (VID, 0xD027), (VID, 0xD028), (VID, 0xD029), (VID, 0xD030), (VID, 0xD031), (VID, 0xD05A),
];

static LOD_4K: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static LOD_NORDIC: &[(u16, &str)] = &[(0, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];

const fn extras(lod: &'static [(u16, &'static str)]) -> [Extra; 4] {
    [
        Extra { key: "lod", label: "Lift-off distance", options: lod },
        Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
        Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
        Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    ]
}
static EXTRAS_4K: [Extra; 4] = extras(LOD_4K);
static EXTRAS_NORDIC: [Extra; 4] = extras(LOD_NORDIC);

const fn caps_for(id: &'static str, name: &'static str, models: &'static [&'static str], dpi_max: u16, list: &'static [Extra]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 100,
        dpi_max,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 20,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: KC_STAGES as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: list,
        reset: false,
        onboard: Onboard { stages_editable: true, settings_volatile: true, save_permanent: true, ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS_4K: Caps = caps_for("keychron-4k", "Keychron 4K", &["Keychron M2/M3/M4/M6 4K"], 26000, &EXTRAS_4K);
pub static CAPS_NORDIC: Caps = caps_for("keychron-nordic", "Keychron 8K Air", &["Keychron G3 Air, LM7 Air"], 30000, &EXTRAS_NORDIC);

fn word(b: &[u8], at: usize) -> u16 {
    b[at] as u16 | (b[at + 1] as u16) << 8
}

pub fn packet(cmd: Cmd, routed: bool) -> Frame {
    let mut f = [0u8; LEN];
    (f[0], f[2], f[3]) = (cmd[0], cmd[1], cmd[2]);
    finish(&mut f, routed);
    f
}

fn finish(f: &mut Frame, routed: bool) {
    if routed {
        f[0] |= 0x40;
    }
    let sum = f[..LEN - 1].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    f[LEN - 1] = 0xA1u8.wrapping_sub(sum);
}

fn reply_to(r: &[u8], cmd: Cmd) -> bool {
    r.len() >= LEN - 1 && r[0] & 0xBF == cmd[0] && r[3] == cmd[2]
}

/// Commands this driver may send, by their header.
pub fn allowed(f: &Frame) -> bool {
    let cmd = [f[0] & 0xBF, f[2], f[3]];
    let empty = f[1] == 0 && f[4..LEN - 1].iter().all(|&b| b == 0);
    match cmd {
        C_VERSION | C_STATUS | C_SENSOR | C_SYSTEM | C_SAVE => empty,
        C_SET_4K => f[1] == 0 && f[4] & !0xB1 == 0 && f[5] <= 5 && f[43] <= 2 && f[54] <= 20,
        C_SET_SENSOR => f[1] == 0 && f[11] <= 2 && (1..=0x1F).contains(&f[14]) && f[13] < 5,
        [0x04, 0x98 | 0xA0, 0x04] => f[1] == 0 && f[9] <= 20,
        _ => false,
    }
}

/// The reply blocks as read (without report id). `system` stays empty on the 4K mice.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Raw {
    pub sensor: Vec<u8>,
    pub system: Vec<u8>,
    /// Which of the two polling gear sets is this link's (Nordic).
    pub set: usize,
    pub separate: bool,
}

/// (level, count, table) offsets of polling gear set `set` in the Nordic system block.
const GEARS: [(usize, usize, usize); 2] = [(8, 20, 21), (28, 29, 30)];

fn gears(raw: &Raw) -> (usize, Vec<u16>) {
    let (level, mask, table) = GEARS[raw.set];
    let count = (raw.system[mask].count_ones() as usize).clamp(0, 6);
    let count = if count == 0 { 6 } else { count };
    // stored as rate index + 1; 0 and 1 both mean 125 Hz
    let hz = (0..count)
        .map(|i| [125u16, 500, 1000, 2000, 4000, 8000].get((raw.system[table + i] as usize).saturating_sub(1)).copied().unwrap_or(125))
        .collect();
    ((raw.system[level] as usize).min(count - 1), hz)
}

pub fn parse_settings(raw: &Raw, nordic: bool) -> Settings {
    let b = &raw.sensor;
    let mask = if nordic { b[14] } else { b[6] };
    let count = match mask.count_ones() as usize {
        0 => KC_STAGES,
        n => n.min(KC_STAGES),
    };
    let (dpi_at, active) = if nordic { (15, b[13]) } else { (8, b[7]) };
    let mut dpi = [0u16; STAGES];
    for i in 0..count.min(STAGES) {
        dpi[i] = word(b, dpi_at + i * 4);
    }
    let hz = if nordic {
        let (level, table) = gears(raw);
        table.get(level).copied()
    } else {
        // byte 5: rate index + 1, 0 and 1 mean 125 Hz
        RATES.get((b[5] as usize).saturating_sub(1)).copied()
    };
    let mut extras = BTreeMap::new();
    let (lod, snap, ripple, motion) =
        if nordic { (b[11], b[4] != 0, b[5] != 0, b[6] != 0) } else { (b[43], b[4] & 0x01 != 0, b[4] & 0x10 != 0, b[4] & 0x20 != 0) };
    if lod <= 2 && (nordic || lod >= 1) {
        extras.insert("lod".to_string(), lod as u16);
    }
    extras.insert("angle_snap".to_string(), snap as u16);
    extras.insert("ripple".to_string(), ripple as u16);
    extras.insert("motion_sync".to_string(), motion as u16);
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: active.min(count as u8 - 1) + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: if nordic { raw.system[9] } else { b[54] },
        extras,
    }
}

/// A write packet: the read block at its own offsets under the write header.
fn block(cmd: Cmd, from: &[u8], range: std::ops::Range<usize>) -> Frame {
    let mut f = [0u8; LEN];
    (f[0], f[2], f[3]) = (cmd[0], cmd[1], cmd[2]);
    f[range.clone()].copy_from_slice(&from[range]);
    f
}

/// The block read before writing, as a write of the same kind as `sent`.
fn old_block(raw: &Raw, nordic: bool, sent: &Frame) -> Frame {
    if !nordic {
        let mut f = block(C_SET_4K, &raw.sensor, 4..55);
        f[4] &= 0xB1;
        (f[50], f[51]) = (raw.sensor[52], raw.sensor[53]);
        return f;
    }
    if sent[1..4] != [0, C_SET_SENSOR[1], C_SET_SENSOR[2]] {
        let mut s = block(C_SET_SYSTEM, &raw.system, 4..if raw.separate { 36 } else { 27 });
        if raw.separate {
            s[2] = 0x80 | 32;
        }
        return s;
    }
    block(C_SET_SENSOR, &raw.sensor, 4..58)
}

/// The frames (not yet checksummed) that turn `raw` into `new`.
fn plan(raw: &Raw, nordic: bool, cur: &Settings, new: &Settings) -> Result<Vec<Frame>, String> {
    let mut out = Vec::new();
    let count = new.dpi_count as usize;
    let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(*v)).copied();
    let flag = |k: &str, now: bool| changed(k).map_or(now, |v| v != 0);
    let rate = (new.rate_idx != cur.rate_idx && new.rate_idx != KEEP)
        .then(|| RATES.get(new.rate_idx as usize - 1).copied().ok_or("polling rate tidak valid"))
        .transpose()?;
    let mut f = if nordic { block(C_SET_SENSOR, &raw.sensor, 4..58) } else { block(C_SET_4K, &raw.sensor, 4..55) };
    let before = f;
    let dpi_at = if nordic { 15 } else { 8 };
    for i in 0..count.min(KC_STAGES) {
        if new.dpi[i] != cur.dpi[i] {
            for axis in [0, 2] {
                f[dpi_at + i * 4 + axis..dpi_at + i * 4 + axis + 2].copy_from_slice(&new.dpi[i].to_le_bytes());
            }
        }
    }
    if new.dpi_count != cur.dpi_count {
        f[if nordic { 14 } else { 6 }] = (1u8 << count) - 1;
    }
    if new.active_stage != cur.active_stage {
        f[if nordic { 13 } else { 7 }] = new.active_stage - 1;
    }
    let (snap, ripple, motion) = (cur.extras["angle_snap"] != 0, cur.extras["ripple"] != 0, cur.extras["motion_sync"] != 0);
    if nordic {
        for (k, at, now) in [("angle_snap", 4, snap), ("ripple", 5, ripple), ("motion_sync", 6, motion)] {
            if changed(k).is_some() {
                f[at] = flag(k, now) as u8;
            }
        }
        if let Some(v) = changed("lod") {
            f[11] = v as u8;
        }
    } else {
        for (k, bit, now) in [("angle_snap", 0x01, snap), ("ripple", 0x10, ripple), ("motion_sync", 0x20, motion)] {
            f[4] = if flag(k, now) { f[4] | bit } else { f[4] & !bit };
        }
        f[4] &= 0xB1;
        if let Some(v) = changed("lod") {
            f[43] = v as u8;
        }
        if let Some(hz) = rate {
            let i = RATES.iter().position(|&r| r == hz).unwrap_or(2) as u8;
            f[5] = if i > 0 { i + 1 } else { 0 };
        }
        if new.debounce_ms != cur.debounce_ms {
            f[54] = new.debounce_ms;
        }
        // the sleep timer is written to both links from the value the mouse holds
        f[50] = raw.sensor[52];
        f[51] = raw.sensor[53];
    }
    let mut compare = before;
    if !nordic {
        (compare[4], compare[50], compare[51]) = (compare[4] & 0xB1, raw.sensor[52], raw.sensor[53]);
    }
    if f != compare {
        out.push(f);
    }
    if nordic && (rate.is_some() || new.debounce_ms != cur.debounce_ms) {
        let mut s = block(C_SET_SYSTEM, &raw.system, 4..if raw.separate { 36 } else { 27 });
        if raw.separate {
            s[2] = 0x80 | 32;
        }
        s[9] = new.debounce_ms;
        if let Some(hz) = rate {
            let (level, table) = gears(raw);
            let (level_at, _, table_at) = GEARS[raw.set];
            match table.iter().position(|&h| h == hz) {
                Some(g) => s[level_at] = g as u8,
                None => s[table_at + level] = [125u16, 500, 1000, 2000, 4000].iter().position(|&h| h == hz).ok_or("polling rate tidak valid")? as u8 + 1,
            }
        }
        out.push(s);
    }
    Ok(out)
}

/// The error after a failed apply: says whether a fresh read shows the old values again.
fn not_saved(failed: Option<String>, restored: bool) -> String {
    let why = failed.unwrap_or_else(|| "mouse tidak menyimpan setting".into());
    let state = if restored { "setting lama sudah dikembalikan" } else { "setting lama TIDAK bisa dipastikan kembali, cek setting mouse" };
    format!("{why}; {state}")
}

#[derive(Default)]
pub struct KeychronHs {
    dev: Option<hid::Device>,
    receiver: bool,
    nordic: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl KeychronHs {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect()
    }

    /// Send one finished frame and wait for the reply that echoes it.
    fn exchange(&mut self, f: &Frame) -> Result<Vec<u8>, String> {
        if !allowed(f) {
            return Err("perintah Keychron tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.exchange(f);
        }
        let cmd = [f[0] & 0xBF, f[2], f[3]];
        let resends = if f[0] & 0x40 != 0 { 3 } else { 0 };
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        for _ in 0..=resends {
            dev.write_report(0, f)?;
            let end = Instant::now() + Duration::from_millis(1000);
            let mut buf = [0u8; 128];
            while Instant::now() < end {
                let n = dev.read_timeout(&mut buf, 100)?;
                if n > 1 && reply_to(&buf[1..n], cmd) {
                    return Ok(buf[1..n].to_vec());
                }
            }
        }
        Err(format!("perintah 0x{:02X} tidak dijawab", cmd[0]))
    }

    fn ask(&mut self, cmd: Cmd) -> Result<Vec<u8>, String> {
        self.exchange(&packet(cmd, self.receiver))
    }

    fn read_raw(&mut self) -> Result<Raw, String> {
        let sensor = self.ask(C_SENSOR)?;
        if !self.nordic {
            return Ok(Raw { sensor, ..Default::default() });
        }
        let v = self.ask(C_VERSION)?;
        // separate gear sets per link from firmware 1.6.0
        let separate = (v[9], v[8] >> 4, v[8] & 0x0F) >= (1, 6, 0);
        let system = self.ask(C_SYSTEM)?;
        Ok(Raw { sensor, system, set: (self.receiver && separate) as usize, separate })
    }

    fn publish(&self, cx: &Ctx, raw: &Raw, ev: Event) {
        let set = parse_settings(raw, self.nordic);
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(Limits::default());
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    /// Read-only: which protocol answers on this product id.
    fn identify(&mut self, pid: u16) -> Result<(), String> {
        let wired_4k = WIRED_4K.contains(&pid);
        self.nordic = WIRED_NORDIC.contains(&pid) || RECEIVER_NORDIC.contains(&pid);
        self.receiver = !wired_4k && !WIRED_NORDIC.contains(&pid);
        if RECEIVER_NORDIC.contains(&pid) {
            // the receiver itself names the vendor of the paired mouse
            let r = self.exchange(&packet(C_STATUS, false))?;
            if !matches!(word(&r, 6), 0x3434 | 0x362D) {
                return Err("receiver ini tidak punya mouse Keychron 8K".into());
            }
        } else if self.receiver {
            let r = self.exchange(&packet(C_STATUS, false))?;
            // an empty status: no mouse behind the receiver
            if r[4..LEN - 1].iter().all(|&b| b == 0) {
                return Err("receiver ini tidak punya mouse".into());
            }
            if matches!((r[6], r[7]), (0x34, 0x34) | (0x2D, 0x36)) {
                return Err("receiver memakai protokol 8K yang belum dikenal".into());
            }
        }
        let raw = self.read_raw()?;
        let empty = |b: &[u8]| b.get(4..LEN - 1).is_none_or(|b| b.iter().all(|&x| x == 0));
        if raw.sensor.len() < LEN - 1 || empty(&raw.sensor) || (self.nordic && raw.system.len() < LEN - 1) {
            return Err("jawaban setting tidak valid".into());
        }
        Ok(())
    }
}

impl Driver for KeychronHs {
    fn caps(&self) -> &'static Caps {
        if self.nordic {
            return &CAPS_NORDIC;
        }
        &CAPS_4K
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &pid in &present {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            let Ok(dev) = hid::Device::open(&path) else { continue };
            self.dev = Some(dev);
            if self.identify(pid).is_err() {
                self.release();
                continue;
            }
            self.present = present;
            let (receiver, caps) = (self.receiver, self.caps());
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = !receiver;
                s.mode = Some(if receiver { "2.4 GHz".into() } else { "Kabel USB".into() });
                s.error = None;
                s.unknown_model = false;
                s.firmware = Some(Firmware { name: caps.name.into(), receiver: String::new(), mouse: String::new(), model: caps.name.into(), max_dpi: caps.dpi_max });
            });
            return Connect::Ok;
        }
        Connect::Absent
    }

    fn is_open(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_raw() {
            Ok(raw) => {
                self.publish(cx, &raw, Event::Changed);
                let b = self.read_battery(cx);
                cx.update(|s| {
                    if b.is_some() {
                        s.battery = b;
                    }
                });
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let r = self.ask(C_STATUS).ok()?;
        let (state, percent) = if self.nordic { (r[10], r[11]) } else { (r[5], r[6]) };
        let charging = if self.nordic { state == 1 } else { state == 1 || state == 3 };
        (percent <= 100).then(|| Battery { percent: Some(percent), charging, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &raw, Event::Reread);
        Ok(Some(parse_settings(&raw, self.nordic)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let old = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse_settings(&old, self.nordic);
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        let caps = self.caps();
        check_settings(caps, caps.dpi_max, &fix(new.clone()), &fix(cur.clone()))?;
        let frames = plan(&old, self.nordic, &cur, &new)?;
        let mut failed = None;
        for f in &frames {
            let mut f = *f;
            finish(&mut f, self.receiver);
            if let Err(e) = self.exchange(&f) {
                failed = Some(e);
                break;
            }
        }
        let got = self.read_raw();
        let ok = failed.is_none()
            && got.as_ref().is_ok_and(|g| {
                let now = parse_settings(g, self.nordic);
                let mut want = new.clone();
                if want.rate_idx == KEEP {
                    want.rate_idx = now.rate_idx;
                }
                frames.is_empty() || now == want
            });
        if ok {
            self.publish(cx, got.as_ref().unwrap(), Event::Changed);
            return Ok(());
        }
        // write the old blocks back, built from what was read before writing
        for f in &frames {
            let mut back = old_block(&old, self.nordic, f);
            finish(&mut back, self.receiver);
            let _ = self.exchange(&back);
        }
        let after = self.read_raw();
        if let Ok(r) = &after {
            self.publish(cx, r, Event::Changed);
        }
        Err(not_saved(failed, after.is_ok_and(|r| parse_settings(&r, self.nordic) == cur)))
    }

    /// The settings are read before the save command and compared after it.
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        let before = self.read_raw().map_err(|e| format!("tidak disimpan, baca setting gagal: {e}"))?;
        let want = parse_settings(&before, self.nordic);
        self.ask(C_SAVE)?;
        let after = self.read_raw().map_err(|e| format!("perintah simpan terkirim, tapi setting tidak bisa dibaca ulang: {e}"))?;
        self.publish(cx, &after, Event::Changed);
        if parse_settings(&after, self.nordic) != want {
            return Err("setting mouse berubah setelah disimpan, cek setting mouse".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        pub sensor: Vec<u8>,
        pub system: Vec<u8>,
        pub stuck: bool,
        /// Every sensor read fails once something was written.
        pub blind: bool,
        /// The save command changes a setting.
        pub save_breaks: bool,
        pub writes: Vec<u8>,
    }

    impl Sim {
        pub fn exchange(&mut self, f: &Frame) -> Result<Vec<u8>, String> {
            let cmd = [f[0] & 0xBF, f[2], f[3]];
            let mut r = vec![0u8; LEN];
            match cmd {
                C_SENSOR if self.blind && !self.writes.is_empty() => return Err("tidak dijawab".into()),
                C_SENSOR => r = self.sensor.clone(),
                C_SYSTEM => r = self.system.clone(),
                C_VERSION => (r[9], r[8]) = (1, 0x60),
                C_STATUS => (r[5], r[6], r[10], r[11]) = (1, 70, 1, 70),
                _ => {
                    self.writes.push(cmd[1]);
                    if !self.stuck {
                        match cmd[1] {
                            0xB5 => self.sensor[4..55].copy_from_slice(&f[4..55]),
                            0xBC => self.sensor[4..58].copy_from_slice(&f[4..58]),
                            0x81 if self.save_breaks => self.sensor[11] ^= 3,
                            0x81 => {}
                            _ => self.system[4..36].copy_from_slice(&f[4..36]),
                        }
                    }
                }
            }
            (r[0], r[3]) = (cmd[0], cmd[2]);
            Ok(r)
        }
    }

    fn driver(nordic: bool) -> KeychronHs {
        let mut sensor = vec![0u8; LEN];
        let mut system = vec![0u8; LEN];
        let dpi_at = if nordic { 15 } else { 8 };
        for i in 0..5usize {
            let d = 400u16 << i;
            sensor[dpi_at + i * 4..dpi_at + i * 4 + 2].copy_from_slice(&d.to_le_bytes());
            sensor[dpi_at + i * 4 + 2..dpi_at + i * 4 + 4].copy_from_slice(&d.to_le_bytes());
        }
        if nordic {
            (sensor[11], sensor[13], sensor[14], sensor[43]) = (1, 1, 0x0F, 0xEE);
            (system[9], system[8], system[20]) = (4, 2, 0x3F);
            system[21..27].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
            system[28..36].copy_from_slice(&[2, 0x3F, 1, 2, 3, 4, 5, 6]);
        } else {
            (sensor[5], sensor[6], sensor[7], sensor[43], sensor[52], sensor[54]) = (3, 0x0F, 1, 1, 60, 4);
        }
        KeychronHs { nordic, sim: Some(Sim { sensor, system, stuck: false, blind: false, save_breaks: false, writes: Vec::new() }), ..Default::default() }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    #[test]
    fn frames_and_whitelist() {
        let f = packet(C_STATUS, true);
        assert_eq!((f[0], f[2], f[3]), (0x41, 0x81, 0x01));
        assert_eq!(f.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0xA1);
        for cmd in [[0x02, 0x82, 0x02], [0x03, 0x85, 0x04], [0x03, 0x81, 0x01]] {
            assert!(!allowed(&packet(cmd, false)));
        }
    }

    #[test]
    fn both_families_apply_and_roll_back() {
        for nordic in [false, true] {
            let cx = ctx();
            let mut d = driver(nordic);
            d.read_all(&cx);
            let mut s = cx.state().settings.unwrap();
            assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.debounce_ms, s.extras["lod"]), (4, 2, 3, 4, 1));
            s.dpi[0] = 1000;
            s.rate_idx = 5;
            s.debounce_ms = 8;
            s.extras.insert("motion_sync".into(), 1);
            d.apply_settings(&cx, s.clone()).unwrap();
            let sim = d.sim.as_ref().unwrap();
            assert_eq!(sim.writes, if nordic { vec![0xBC, 0xA0] } else { vec![0xB5] });
            s.debounce_ms = 2;
            d.sim.as_mut().unwrap().stuck = true;
            assert!(d.apply_settings(&cx, s).is_err());
        }
    }

    #[test]
    fn an_empty_receiver_is_left_alone() {
        let mut d = driver(false);
        d.sim.as_mut().unwrap().sensor[4..].fill(0);
        assert!(d.identify(WIRED_4K[0]).is_err());
        assert!(driver(false).identify(WIRED_4K[0]).is_ok());
    }

    #[test]
    fn a_failed_read_back_still_rolls_back_and_says_so() {
        for nordic in [false, true] {
            let cx = ctx();
            let mut d = driver(nordic);
            d.read_all(&cx);
            let mut s = cx.state().settings.unwrap();
            s.dpi[0] = 1000;
            s.debounce_ms = 8;
            d.sim.as_mut().unwrap().stuck = true;
            assert!(d.apply_settings(&cx, s.clone()).unwrap_err().contains("sudah dikembalikan"));
            let sim = d.sim.as_mut().unwrap();
            (sim.stuck, sim.blind) = (false, true);
            sim.writes.clear();
            let old = (sim.sensor[4..50].to_vec(), sim.system[4..36].to_vec(), sim.sensor[54]);
            assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
            let sim = d.sim.as_ref().unwrap();
            assert_eq!((sim.sensor[4..50].to_vec(), sim.system[4..36].to_vec(), sim.sensor[54]), old);
        }
    }

    #[test]
    fn save_reads_again() {
        let cx = ctx();
        let mut d = driver(true);
        d.save_to_mouse(&cx).unwrap();
        d.sim.as_mut().unwrap().save_breaks = true;
        assert!(d.save_to_mouse(&cx).is_err());
    }
}
