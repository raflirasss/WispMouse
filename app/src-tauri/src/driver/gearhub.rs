// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/gearhub/index.ts, src/gearhub/ry6601.ts, src/drivers/gearhub/hid.ts, src/drivers/gearhub/ry6601-hid.ts
//! GearHub-firmware mice, VID 0x3151 (AJAZZ AJ159 Apex / AJ179 PRO, Lingbao M5 Pro, Attack Shark R2 / R3 / X3 Pro,
//! XINMENG M3). Not tested on a real mouse: `verified: false`. See docs/gearhub-protocol.md.
//!
//! - collection: usage page 0xFFFF usage 2, feature report 0 of 64 bytes; byte 7 = 255 - sum(bytes 0..7).
//! - two command sets on the same transport: V5 (PIDs 0x402D, 0x5007 receivers, 0x4026 cable) and RY6601
//!   (0x5043 cable, 0x5045 receiver). Receivers relay: `F6 05`, poll `F7`, request, `FC`, read.
//! - identity (read-only): `8F` answers the model's device id. An unknown id on RY6601 is read-only; on V5 it gets
//!   DPI, polling and debounce only.
//! - 3151:4026 / 402D are also the Press Play SPIRIT Pro 3950 (spiritpro8k.rs): a product named "SPIRIT" is never
//!   opened here.
//!
//! Never sent: key matrix writes, sleep, profile change, pairing, reset, firmware. 8000 Hz only for the
//! model and receiver pairs of `Model::fast`.
//! Bluetooth ids (0x402C, 0x503C) use report 6 and are not handled.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::Duration;

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x3151;
const PAGE: u16 = 0xFFFF;
const USAGE: u16 = 0x0002;
const LEN: usize = 64;
type Frame = [u8; LEN];

const C_ID: u8 = 0x8F;
// V5
const C_GET_OPT0: u8 = 0xD3;
const C_SET_OPT0: u8 = 0x53;
const C_GET_DPI: u8 = 0xD4;
const C_SET_DPI: u8 = 0x54;
// RY6601
const R_GET_PARAMS: u8 = 0x9F;
const R_GET_DPI: u8 = 0x90;
const R_SET_DEBOUNCE: u8 = 0x04;
const R_SET_RATE: u8 = 0x08;
const R_SET_DPI: u8 = 0x10;
const R_SET_SNAP: u8 = 0x12;
const R_SET_RIPPLE: u8 = 0x13;
// receiver
const D_SELECT: u8 = 0xF6;
const D_STATUS: u8 = 0xF7;
const D_READ: u8 = 0xFC;
const TARGET_MOUSE: u8 = 0x05;

// OPT0 offsets (V5) and ALL_PARAMS offsets (RY6601)
const O_RATE: usize = 9;
const O_DEBOUNCE: usize = 10;
const O_FLAGS: usize = 12;
const FLAG_RIPPLE: u8 = 1 << 2;
const O_LOD: usize = 52;
const O_SNAP: usize = 53;
const P_PROFILE: usize = 8;
const P_DEBOUNCE: usize = 9;
const P_RATE: usize = 15;
const P_SNAP: usize = 17;
const P_RIPPLE: usize = 18;
const DPI_X: usize = 8;
const DPI_Y: usize = 24;
const DPI_RGB: usize = 40;
const SLOTS: usize = 8;

const CODE_HZ: [(u8, u16); 7] = [(8, 125), (4, 250), (2, 500), (1, 1000), (132, 2000), (130, 4000), (129, 8000)];
const RATES_8K: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const RATES_1K: [u16; 4] = [125, 250, 500, 1000];
const KEEP: u8 = 0;

struct Model {
    id: u32,
    name: &'static str,
    ry: bool,
    max_dpi: u16,
    /// Lift-off choices (0 = none).
    lod: u8,
    /// The stage count the mouse reports is its capacity; a stage of 0 DPI is switched off.
    capacity: bool,
    /// The receiver 8000 Hz is proven on.
    fast: Option<u16>,
}

const fn m(id: u32, name: &'static str, ry: bool, max_dpi: u16, lod: u8, capacity: bool) -> Model {
    Model { id, name, ry, max_dpi, lod, capacity, fast: None }
}
/// 8000 Hz: written and read back on a real AJ179 PRO and R2, read on a real AJ159 Apex (OpenMouse docs and captures).
const fn fast(mut x: Model, pid: u16) -> Model {
    x.fast = Some(pid);
    x
}

static MODELS: [Model; 12] = [
    fast(m(1755, "AJAZZ AJ159 Apex", false, 42000, 3, true), 0x5007),
    fast(m(1851, "AJAZZ AJ179 PRO", false, 26000, 2, true), 0x402D),
    m(2285, "Lingbao M5 Pro", false, 26000, 2, false),
    fast(m(1893, "Attack Shark R2", false, 42000, 3, false), 0x402D),
    m(3009, "Attack Shark R2", false, 42000, 3, false),
    m(1643, "Attack Shark R3", false, 26000, 2, false),
    m(3485, "Attack Shark R3", false, 26000, 2, false),
    m(3309, "Attack Shark R3 (PAW3950)", false, 42000, 3, false),
    m(3310, "Attack Shark R3 (PAW3950)", false, 42000, 3, false),
    m(1660, "Attack Shark X3 Pro", false, 26000, 2, false),
    m(3854, "XINMENG M3", true, 24000, 0, true),
    // placeholder for an unknown RY6601 device (never matched by id)
    m(0, "RY6601", true, 24000, 0, true),
];
static UNKNOWN_V5: Model = m(0, "GearHub V5", false, 26000, 0, true);

/// (pid, receiver, RY6601, polling ceiling)
const DEVICES: &[(u16, bool, bool, u16)] =
    &[(0x402D, true, false, 4000), (0x5007, true, false, 4000), (0x4026, false, false, 1000), (0x5043, false, true, 1000), (0x5045, true, true, 1000)];
const USB_IDS: [(u16, u16); 5] = [(VID, 0x402D), (VID, 0x5007), (VID, 0x4026), (VID, 0x5043), (VID, 0x5045)];
const FAMILY: [(u16, u16); 1] = [(VID, PAGE)];

static LOD3: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static LOD2: &[(u16, &str)] = &[(0, "Rendah"), (1, "Tinggi")];
static EXTRAS_3: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD3 },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
];
static EXTRAS_2: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD2 },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
];
static EXTRAS_RY: [Extra; 2] =
    [Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE }, Extra { key: "ripple", label: "Ripple control", options: TOGGLE }];

const MODEL_NAMES: &[&str] = &["AJAZZ AJ159 Apex", "AJAZZ AJ179 PRO", "Lingbao M5 Pro", "Attack Shark R2", "Attack Shark R3", "Attack Shark X3 Pro", "XINMENG M3"];

const fn caps(name: &'static str, models: &'static [&'static str], extras: &'static [Extra], max_dpi: u16, debounce_max: u8, rates: &'static [u16]) -> Caps {
    Caps {
        id: "gearhub",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: max_dpi,
        dpi_step: 50,
        rates_hz: rates,
        debounce_max,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: SLOTS as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps("GearHub", MODEL_NAMES, &EXTRAS_3, 42000, 10, &RATES);
static CAPS_LOD2: Caps = caps("GearHub", &[], &EXTRAS_2, 42000, 10, &RATES);
static CAPS_8K: Caps = caps("GearHub", &[], &EXTRAS_3, 42000, 10, &RATES_8K);
static CAPS_8K_LOD2: Caps = caps("GearHub", &[], &EXTRAS_2, 42000, 10, &RATES_8K);
static CAPS_RY: Caps = caps("XINMENG M3", &[], &EXTRAS_RY, 24000, 10, &RATES_1K);
/// An unknown V5 model: DPI is shown, never written.
static CAPS_BASIC: Caps = {
    let mut c = caps("GearHub (model belum dikenal)", &[], &[], 26000, 10, &RATES);
    c.onboard.dpi_readonly = true;
    c
};
/// An unknown RY6601 model: read only, see `apply_settings`.
static CAPS_BASIC_RY: Caps = {
    let mut c = caps("GearHub (model belum dikenal)", &[], &[], 26000, 10, &RATES);
    c.onboard.dpi_readonly = true;
    c.onboard.read_only = true;
    c
};

// ---------- codec ----------

/// A frame of `bytes`, with the checksum written to byte 7.
pub fn frame(bytes: &[u8]) -> Frame {
    let mut f = [0u8; LEN];
    f[..bytes.len()].copy_from_slice(bytes);
    f[7] = 255 - f[..7].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    f
}

fn hz_of(code: u8) -> Option<u16> {
    CODE_HZ.iter().find(|c| c.0 == code).map(|c| c.1)
}

fn code_of(hz: u16) -> u8 {
    CODE_HZ.iter().find(|c| c.1 == hz).map_or(1, |c| c.0)
}

fn word(b: &[u8], at: usize) -> u16 {
    b[at] as u16 | (b[at + 1] as u16) << 8
}

/// What the mouse said, as raw replies.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    /// OPT0 (V5) or ALL_PARAMS (RY6601).
    pub params: Frame,
    pub dpi: Frame,
}

impl Raw {
    fn count(&self) -> usize {
        (self.dpi[3] as usize).min(SLOTS)
    }
    fn active(&self) -> usize {
        self.dpi[2] as usize
    }
    fn stage(&self, i: usize) -> (u16, u16) {
        (word(&self.dpi, DPI_X + i * 2), word(&self.dpi, DPI_Y + i * 2))
    }
    /// Wire slots the window shows.
    fn visible(&self, capacity: bool) -> Vec<usize> {
        let all: Vec<usize> = (0..self.count()).collect();
        if !capacity {
            return all;
        }
        let on: Vec<usize> = all.iter().copied().filter(|&i| self.stage(i) != (0, 0)).collect();
        if on.is_empty() {
            all
        } else {
            on
        }
    }
}

/// The whitelist: reads, and writes that differ from what the mouse returned (`raw`) only in the offered settings.
/// `eight_k`: this model takes 8000 Hz on this receiver.
pub fn allowed(f: &Frame, ry: bool, eight_k: bool, raw: Option<&Raw>) -> bool {
    if *f != {
        let mut g = *f;
        g[7] = 255 - g[..7].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        g
    } {
        return false;
    }
    let tail = |from: usize| f[from..].iter().enumerate().all(|(i, &b)| b == 0 || from + i == 7);
    let dpi_ok = |r: &Raw| {
        let n = r.count();
        f[3] == r.dpi[3]
            && (f[2] as usize) < n
            && (0..SLOTS).all(|i| {
                [DPI_X, DPI_Y].iter().all(|&o| {
                    let (new, old) = (word(f, o + i * 2), word(&r.dpi, o + i * 2));
                    new == old || (i < n && old != 0 && (50..=42000).contains(&new) && new % 50 == 0)
                })
            })
            && f[DPI_RGB..DPI_RGB + SLOTS * 3] == r.dpi[DPI_RGB..DPI_RGB + SLOTS * 3]
            && f[4..7] == [0, 0, 0]
    };
    let rate_ok = |code: u8| matches!(code, 1 | 2 | 4 | 8 | 130 | 132) || (eight_k && code == 129);
    match f[0] {
        D_STATUS | D_READ | C_ID => tail(1),
        D_SELECT => f[1] == TARGET_MOUSE && tail(2),
        C_GET_OPT0 if !ry => tail(1),
        C_GET_DPI if !ry => f[1] == 0 && tail(2),
        R_GET_PARAMS if ry => tail(1),
        R_GET_DPI if ry => f[1] < 8 && tail(2),
        C_SET_OPT0 if !ry => raw.is_some_and(|r| {
            (8..LEN).all(|i| match i {
                O_RATE => f[i] == r.params[i] || rate_ok(f[i]),
                O_DEBOUNCE => f[i] == r.params[i] || f[i] <= 10,
                O_FLAGS => (f[i] ^ r.params[i]) & !FLAG_RIPPLE == 0,
                17 => f[i] == 255,
                18 => f[i] == 8,
                O_LOD => f[i] == r.params[i] || f[i] <= 2,
                O_SNAP => f[i] == r.params[i] || f[i] <= 1,
                _ => f[i] == r.params[i],
            }) && f[1..7] == [0; 6]
        }),
        C_SET_DPI if !ry => f[1] == 0 && raw.is_some_and(dpi_ok),
        R_SET_DPI if ry => raw.is_some_and(|r| f[1] == r.params[P_PROFILE] && dpi_ok(r)),
        R_SET_RATE if ry => matches!(f[1], 1 | 2 | 4 | 8) && tail(2),
        R_SET_DEBOUNCE if ry => (1..=10).contains(&f[1]) && tail(2),
        R_SET_SNAP | R_SET_RIPPLE if ry => f[1] <= 1 && tail(2),
        _ => false,
    }
}

/// Window settings from the replies; `rates` is the list the window index refers to.
fn parse_settings(model: &Model, raw: &Raw, rates: &[u16], basic: bool) -> Settings {
    let p = &raw.params;
    let (rate, debounce) = if model.ry { (p[P_RATE], p[P_DEBOUNCE]) } else { (p[O_RATE], p[O_DEBOUNCE]) };
    let visible = raw.visible(model.capacity);
    let mut dpi = [0u16; STAGES];
    for (n, &i) in visible.iter().enumerate().take(STAGES) {
        dpi[n] = raw.stage(i).0;
    }
    let mut extras = BTreeMap::new();
    if !basic {
        if model.ry {
            extras.insert("angle_snap".to_string(), (p[P_SNAP] == 1) as u16);
            extras.insert("ripple".to_string(), (p[P_RIPPLE] == 1) as u16);
        } else {
            if model.lod > 0 && p[O_LOD] < model.lod {
                extras.insert("lod".to_string(), p[O_LOD] as u16);
            }
            extras.insert("angle_snap".to_string(), (p[O_SNAP] != 0) as u16);
            extras.insert("ripple".to_string(), (p[O_FLAGS] & FLAG_RIPPLE != 0) as u16);
        }
    }
    Settings {
        rate_idx: hz_of(rate).and_then(|h| rates.iter().position(|&x| x == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: visible.len() as u8,
        active_stage: visible.iter().position(|&i| i == raw.active()).map_or(1, |i| i as u8 + 1),
        dpi,
        scroll_reversed: false,
        debounce_ms: debounce,
        extras,
    }
}

/// The write frames that turn what was read (`raw`, shown as `cur`) into `new`.
fn plan(model: &Model, raw: &Raw, cur: &Settings, new: &Settings, rates: &[u16]) -> Result<Vec<Frame>, String> {
    let mut out = Vec::new();
    let visible = raw.visible(model.capacity);
    let mut table = raw.dpi;
    let mut dpi_changed = false;
    for (n, &i) in visible.iter().enumerate() {
        if new.dpi[n] != cur.dpi[n] {
            for o in [DPI_X, DPI_Y] {
                table[o + i * 2..o + i * 2 + 2].copy_from_slice(&new.dpi[n].to_le_bytes());
            }
            dpi_changed = true;
        }
    }
    if new.active_stage != cur.active_stage {
        table[2] = *visible.get((new.active_stage as usize).wrapping_sub(1)).ok_or("stage aktif tidak valid")? as u8;
        dpi_changed = true;
    }
    if dpi_changed {
        let mut b = table;
        b[0] = if model.ry { R_SET_DPI } else { C_SET_DPI };
        b[1] = if model.ry { raw.params[P_PROFILE] } else { 0 };
        b[3] = raw.dpi[3];
        b[4..8].fill(0);
        out.push(frame(&b));
    }
    let hz = if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
        Some(*rates.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?)
    } else {
        None
    };
    let debounce = (new.debounce_ms != cur.debounce_ms).then_some(new.debounce_ms);
    let changed = |k: &str| new.extras.get(k).copied().filter(|v| cur.extras.get(k) != Some(v));
    if model.ry {
        if let Some(h) = hz {
            out.push(frame(&[R_SET_RATE, code_of(h)]));
        }
        if let Some(d) = debounce {
            out.push(frame(&[R_SET_DEBOUNCE, d]));
        }
        if let Some(v) = changed("angle_snap") {
            out.push(frame(&[R_SET_SNAP, v as u8]));
        }
        if let Some(v) = changed("ripple") {
            out.push(frame(&[R_SET_RIPPLE, v as u8]));
        }
    } else {
        let mut b = raw.params;
        if let Some(h) = hz {
            b[O_RATE] = code_of(h);
        }
        if let Some(d) = debounce {
            b[O_DEBOUNCE] = d;
        }
        if let Some(v) = changed("lod") {
            b[O_LOD] = v as u8;
        }
        if let Some(v) = changed("angle_snap") {
            b[O_SNAP] = v as u8;
        }
        if let Some(v) = changed("ripple") {
            b[O_FLAGS] = if v != 0 { b[O_FLAGS] | FLAG_RIPPLE } else { b[O_FLAGS] & !FLAG_RIPPLE };
        }
        if b != raw.params {
            b[..8].fill(0);
            b[0] = C_SET_OPT0;
            b[17] = 255;
            b[18] = 8;
            out.push(frame(&b));
        }
    }
    Ok(out)
}

/// The error after a failed apply: says whether a fresh read shows the old values again.
fn not_saved(failed: Option<String>, restored: bool) -> String {
    let why = failed.unwrap_or_else(|| "mouse tidak menyimpan setting".into());
    let state = if restored { "setting lama sudah dikembalikan" } else { "setting lama TIDAK bisa dipastikan kembali, cek setting mouse" };
    format!("{why}; {state}")
}

// ---------- driver ----------

/// 3151:4026 / 402D are also the INNO X3 / X2 and the SPIRIT Pro 8K (see spiritpro8k.rs).
const SHARED_WITH_INNO: [u16; 2] = [0x4026, 0x402D];

/// May a frame go to this product? The name decides: no SPIRIT, no Angry Miao (angrymiao.rs), and on the shared ids
/// a name that can be read and is not an INNO.
fn claimable(pid: u16, name: Option<&str>) -> bool {
    let n = name.unwrap_or("").trim().to_ascii_uppercase();
    if n.contains("SPIRIT") || super::angrymiao::named(&n) {
        return false;
    }
    !SHARED_WITH_INNO.contains(&pid) || (!n.is_empty() && !n.contains("INNO"))
}

/// On the shared ids only a model of the table is taken.
fn accepts(pid: u16, id: u32, ry: bool) -> bool {
    !SHARED_WITH_INNO.contains(&pid) || MODELS.iter().any(|m| m.id != 0 && m.id == id && m.ry == ry)
}

pub struct GearHub {
    dev: Option<hid::Device>,
    receiver: bool,
    ry: bool,
    pid: u16,
    ceiling: u16,
    model: &'static Model,
    known: bool,
    raw: Option<Raw>,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for GearHub {
    fn default() -> Self {
        GearHub { dev: None, receiver: false, ry: false, pid: 0, ceiling: 4000, model: &UNKNOWN_V5, known: false, raw: None, present: Vec::new(), #[cfg(test)] sim: None }
    }
}

impl GearHub {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect();
        // an unlisted id is probed only when it has a mouse collection
        out.extend(super::unlisted_mice(VID, PAGE));
        out
    }

    fn put(&mut self, f: &Frame) -> Result<(), String> {
        if !allowed(f, self.ry, self.ceiling == 8000, self.raw.as_ref()) {
            return Err("perintah GearHub tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.write(f);
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(0, f)
    }

    fn get(&mut self) -> Result<Frame, String> {
        let r = self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(0)?;
        if r.len() < LEN + 1 {
            return Err("jawaban GearHub terlalu pendek".into());
        }
        let mut out = [0u8; LEN];
        out.copy_from_slice(&r[1..=LEN]);
        Ok(out)
    }

    /// The receiver's own status: bytes are canRead, keyboard %, mouse %, keyboard offline, mouse offline, canSend.
    fn status(&mut self) -> Result<Frame, String> {
        self.put(&frame(&[D_STATUS]))?;
        sleep(Duration::from_millis(10));
        self.get()
    }

    fn wait(&mut self, byte: usize) -> Result<(), String> {
        for _ in 0..8 {
            sleep(Duration::from_millis(100));
            if self.status()?[byte] == 1 {
                return Ok(());
            }
        }
        Err("receiver 2.4 GHz tidak siap".into())
    }

    fn select(&mut self) -> Result<(), String> {
        self.put(&frame(&[D_SELECT, TARGET_MOUSE]))?;
        sleep(Duration::from_millis(50));
        self.wait(5)
    }

    /// A read request and its reply (byte 0 echoes the command).
    fn ask(&mut self, bytes: &[u8]) -> Result<Frame, String> {
        let f = frame(bytes);
        #[cfg(test)]
        if let Some(sim) = self.sim.as_ref() {
            if !allowed(&f, self.ry, self.ceiling == 8000, None) {
                return Err("perintah GearHub tidak ada di whitelist".into());
            }
            return sim.answer(&f).ok_or_else(|| "tidak dijawab".to_string());
        }
        if self.receiver {
            self.select()?;
            self.put(&f)?;
            self.wait(0)?;
            self.put(&frame(&[D_READ]))?;
        } else {
            self.put(&f)?;
        }
        sleep(Duration::from_millis(20));
        let r = self.get()?;
        if r == f || r.iter().all(|&b| b == 0) || r[0] != bytes[0] {
            return Err(format!("perintah 0x{:02X} tidak dijawab", bytes[0]));
        }
        Ok(r)
    }

    fn write(&mut self, f: &Frame) -> Result<(), String> {
        #[cfg(test)]
        if self.sim.is_some() {
            return self.put(f);
        }
        if self.receiver {
            self.select()?;
        }
        self.put(f)?;
        sleep(Duration::from_millis(80));
        Ok(())
    }

    fn read_raw(&mut self) -> Result<Raw, String> {
        let params = self.ask(&[if self.ry { R_GET_PARAMS } else { C_GET_OPT0 }])?;
        let dpi = if self.ry { self.ask(&[R_GET_DPI, params[P_PROFILE] & 7])? } else { self.ask(&[C_GET_DPI, 0])? };
        if dpi[3] == 0 || dpi[3] as usize > SLOTS || dpi[2] >= dpi[3] {
            return Err("tabel DPI GearHub tidak valid".into());
        }
        let raw = Raw { params, dpi };
        self.raw = Some(raw.clone());
        Ok(raw)
    }

    fn device_id(&mut self) -> Result<u32, String> {
        let r = self.ask(&[C_ID])?;
        Ok(u32::from_le_bytes([r[1], r[2], r[3], r[4]]))
    }

    fn set_model(&mut self, id: u32) {
        let found = MODELS.iter().find(|m| m.id != 0 && m.id == id && m.ry == self.ry);
        self.known = found.is_some();
        self.model = found.unwrap_or(if self.ry { &MODELS[11] } else { &UNKNOWN_V5 });
        if self.model.fast == Some(self.pid) {
            self.ceiling = 8000;
        }
    }

    fn rates(&self) -> Vec<u16> {
        RATES_8K.iter().copied().filter(|&h| h <= self.ceiling).collect()
    }

    fn limits(&self) -> Limits {
        let more: Vec<u16> = self.caps().rates_hz.iter().copied().filter(|&h| h > self.ceiling).collect();
        Limits { rates_hz: Some(self.rates()), rates_need_dongle: (self.known && !more.is_empty()).then_some(more), ..Limits::default() }
    }

    /// The window index counts the caps list, which for RY6601 is the 1000 Hz one (a prefix of the full list).
    fn settings_of(&self, raw: &Raw) -> Settings {
        parse_settings(self.model, raw, &self.rates(), !self.known)
    }

    fn publish(&self, cx: &Ctx, raw: &Raw, ev: Event) {
        let set = self.settings_of(raw);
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

    fn open(&mut self, pid: u16) -> Result<bool, String> {
        let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { return Ok(false) };
        // shared ids: anything that is not ours gets no frame
        if !claimable(pid, hid::product_string(&path).as_deref()) {
            return Ok(false);
        }
        let def = DEVICES.iter().find(|d| d.0 == pid).copied();
        let Some((_, receiver, ry, ceiling)) = def else { return Ok(false) };
        self.dev = Some(hid::Device::open(&path).map_err(|e| format!("gagal membuka GearHub: {e}"))?);
        (self.receiver, self.ry, self.pid, self.ceiling, self.raw) = (receiver, ry, pid, ceiling, None);
        if receiver {
            let st = self.status();
            if !st.as_ref().is_ok_and(|s| s[4] == 0) {
                self.release();
                return Err("mouse tidak terhubung ke receiver (tidur atau mati)".into());
            }
        }
        match self.device_id() {
            // device id 2222 is the Angry Miao Infinity .100 (angrymiao.rs, same receiver id)
            Ok(id) if id != 0 && id != super::angrymiao::DEVICE_ID && accepts(pid, id, ry) => {
                self.set_model(id);
                Ok(true)
            }
            _ => {
                self.release();
                Ok(false)
            }
        }
    }
}

impl Driver for GearHub {
    fn caps(&self) -> &'static Caps {
        if !self.known {
            if self.dev.is_some() && self.ry {
                &CAPS_BASIC_RY
            } else if self.dev.is_some() {
                &CAPS_BASIC
            } else {
                &CAPS
            }
        } else if self.model.ry {
            &CAPS_RY
        } else {
            match (self.model.fast.is_some(), self.model.lod == 2) {
                (true, true) => &CAPS_8K_LOD2,
                (true, false) => &CAPS_8K,
                (false, true) => &CAPS_LOD2,
                (false, false) => &CAPS,
            }
        }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let mut last = None;
        for &pid in &present {
            match self.open(pid) {
                Ok(true) => {
                    self.present = present;
                    let (known, receiver, model, ry) = (self.known, self.receiver, self.model, self.ry);
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = !receiver;
                        s.mode = Some(if receiver { "2.4 GHz".into() } else { "Kabel USB".into() });
                        s.battery_none = !receiver;
                        s.error = None;
                        s.unknown_model = !known;
                        let name = if ry && !known { "RY6601" } else { model.name };
                        s.firmware = Some(Firmware { name: name.into(), receiver: String::new(), mouse: String::new(), model: name.into(), max_dpi: model.max_dpi });
                    });
                    return Connect::Ok;
                }
                Ok(false) => {}
                Err(e) => last = Some(e),
            }
        }
        match last {
            Some(why) => {
                cx.update(|s| s.error = Some(why));
                Connect::Failed
            }
            None => Connect::Absent,
        }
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
        self.raw = None;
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
        if !self.receiver || self.dev.is_none() {
            return None;
        }
        let s = self.status().ok()?;
        (s[4] == 0 && (1..=100).contains(&s[2])).then(|| Battery { percent: Some(s[2]), charging: false, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &raw, Event::Reread);
        Ok(Some(self.settings_of(&raw)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        if self.ry && !self.known {
            return Err("model RY6601 ini belum dikenal: hanya bisa dibaca".into());
        }
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = self.settings_of(&raw);
        if !self.known && (new.dpi != cur.dpi || new.dpi_count != cur.dpi_count) {
            return Err("DPI model yang belum dikenal hanya bisa dibaca".into());
        }
        let caps = self.caps();
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(caps, self.model.max_dpi, &fix(new.clone()), &fix(cur.clone()))?;
        let frames = plan(self.model, &raw, &cur, &new, &self.rates())?;
        if frames.is_empty() {
            self.publish(cx, &raw, Event::Changed);
            return Ok(());
        }
        let mut failed = None;
        for f in &frames {
            if let Err(e) = self.write(f) {
                failed = Some(e);
                break;
            }
        }
        let got = self.read_raw();
        let shown = got.as_ref().ok().map(|r| self.settings_of(r));
        // a value the window cannot express stays KEEP in both
        let ok = failed.is_none()
            && shown.as_ref().is_some_and(|s| {
                (new.rate_idx == KEEP || s.rate_idx == new.rate_idx)
                    && s.debounce_ms == new.debounce_ms
                    && s.active_stage == new.active_stage
                    && s.dpi == new.dpi
                    && new.extras.iter().all(|(k, v)| s.extras.get(k) == Some(v))
            });
        if ok {
            self.publish(cx, got.as_ref().unwrap(), Event::Changed);
            return Ok(());
        }
        // put the old values back, from the block read before writing
        let mut want = new.clone();
        want.extras = cur.extras.clone();
        want.extras.extend(new.extras.clone());
        let mut undo = plan(self.model, &raw, &want, &cur, &self.rates()).unwrap_or_default();
        // the V5 settings block is planned by difference from what was read, so it is put back whole
        if let Some(sent) = frames.iter().find(|f| f[0] == C_SET_OPT0) {
            let mut b = raw.params;
            b[..8].fill(0);
            b[0] = C_SET_OPT0;
            (b[17], b[18]) = (sent[17], sent[18]);
            undo.push(frame(&b));
        }
        // so is the DPI table: a stage may have had another DPI on Y than on X, which `Settings` cannot say
        if let Some(sent) = frames.iter().find(|f| matches!(f[0], C_SET_DPI | R_SET_DPI)) {
            undo.retain(|f| f[0] != sent[0]);
            let mut b = raw.dpi;
            (b[0], b[1]) = (sent[0], sent[1]);
            b[4..8].fill(0);
            undo.push(frame(&b));
            // the whitelist compares with the last read; for this table that is the one read before the write
            if let Some(r) = self.raw.as_mut() {
                r.dpi = raw.dpi;
            }
        }
        for f in &undo {
            let _ = self.write(f);
        }
        let after = self.read_raw();
        if let Ok(r) = &after {
            self.publish(cx, r, Event::Changed);
        }
        let table = |r: &Raw| (r.dpi[2], r.dpi[3], r.dpi[8..].to_vec());
        let restored = after.is_ok_and(|r| self.settings_of(&r) == cur && table(&r) == table(&raw));
        Err(not_saved(failed, restored))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        pub raw: Raw,
        pub id: u32,
        /// Ignores this command.
        pub stuck: Option<u8>,
        /// Every read fails once something was written.
        pub blind: bool,
        pub sent: Vec<Frame>,
    }

    impl Sim {
        pub fn answer(&self, f: &Frame) -> Option<Frame> {
            if self.blind && !self.sent.is_empty() {
                return None;
            }
            let mut r = match f[0] {
                C_GET_OPT0 | R_GET_PARAMS => self.raw.params,
                C_GET_DPI | R_GET_DPI => self.raw.dpi,
                C_ID => {
                    let mut r = [0u8; LEN];
                    r[1..5].copy_from_slice(&self.id.to_le_bytes());
                    r
                }
                _ => return None,
            };
            r[0] = f[0];
            Some(r)
        }
        pub fn write(&mut self, f: &Frame) {
            self.sent.push(*f);
            if self.stuck == Some(f[0]) {
                return;
            }
            let p = &mut self.raw.params;
            match f[0] {
                C_SET_OPT0 => p[8..].copy_from_slice(&f[8..]),
                C_SET_DPI | R_SET_DPI => {
                    self.raw.dpi[2] = f[2];
                    self.raw.dpi[8..].copy_from_slice(&f[8..]);
                }
                R_SET_RATE => p[P_RATE] = f[1],
                R_SET_DEBOUNCE => p[P_DEBOUNCE] = f[1],
                R_SET_SNAP => p[P_SNAP] = f[1],
                R_SET_RIPPLE => p[P_RIPPLE] = f[1],
                _ => {}
            }
        }
    }

    fn raw(ry: bool) -> Raw {
        let mut params = [0u8; LEN];
        if ry {
            params[P_RATE] = 1;
            params[P_DEBOUNCE] = 4;
        } else {
            params[O_RATE] = 1;
            params[O_DEBOUNCE] = 4;
            params[O_LOD] = 1;
            params[30] = 0x5A;
        }
        let mut dpi = [0u8; LEN];
        (dpi[2], dpi[3]) = (2, 8);
        for (i, d) in [800u16, 0, 1600, 3200].iter().enumerate() {
            for o in [DPI_X, DPI_Y] {
                dpi[o + i * 2..o + i * 2 + 2].copy_from_slice(&d.to_le_bytes());
            }
            dpi[DPI_RGB + i * 3] = 0xEE;
        }
        Raw { params, dpi }
    }

    fn driver(id: u32, ry: bool) -> GearHub {
        let mut d = GearHub { ry, sim: Some(Sim { raw: raw(ry), id, stuck: None, blind: false, sent: vec![] }), ..Default::default() };
        let got = d.device_id().unwrap();
        d.set_model(got);
        d
    }

    #[test]
    fn eight_k_per_model_and_receiver() {
        for (id, pid, ceiling, max) in [(1851, 0x402D, 4000, 8000), (1893, 0x402D, 4000, 8000), (1755, 0x5007, 4000, 8000), (1851, 0x5007, 4000, 4000), (1851, 0x4026, 1000, 1000), (3009, 0x402D, 4000, 4000), (2285, 0x402D, 4000, 4000)] {
            let cx = ctx();
            let mut d = driver(id, false);
            (d.pid, d.ceiling) = (pid, ceiling);
            d.set_model(id);
            // no empty DPI slot: only some models have those
            let t = &mut d.sim.as_mut().unwrap().raw.dpi;
            for o in [DPI_X, DPI_Y] {
                (0..8).for_each(|i| t[o + i * 2..o + i * 2 + 2].copy_from_slice(&(800 + 400 * i as u16).to_le_bytes()));
            }
            d.read_all(&cx);
            let l = cx.state().limits.unwrap();
            assert_eq!(l.rates_hz.unwrap().last(), Some(&max));
            let more: Vec<u16> = d.caps().rates_hz.iter().copied().filter(|&r| r > max).collect();
            assert_eq!(l.rates_need_dongle.unwrap_or_default(), more);
            let mut s = cx.state().settings.unwrap();
            s.rate_idx = 7;
            let r = d.apply_settings(&cx, s);
            assert_eq!(r.is_ok(), max == 8000, "{id} {pid:04X} {r:?}");
            assert_eq!(d.sim.as_ref().unwrap().raw.params[O_RATE], if max == 8000 { 129 } else { 1 });
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    #[test]
    fn frames_and_checksum() {
        assert_eq!(frame(&[C_ID])[..8], [0x8F, 0, 0, 0, 0, 0, 0, 0x70]);
        assert_eq!(frame(&[D_SELECT, TARGET_MOUSE])[..8], [0xF6, 5, 0, 0, 0, 0, 0, 0x04]);
        assert!(allowed(&frame(&[C_ID]), false, false, None));
        let mut bad = frame(&[C_ID]);
        bad[7] = 0;
        assert!(!allowed(&bad, false, false, None));
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        let r = raw(false);
        // key matrix, RY commands on V5, blind block writes
        assert!(!allowed(&frame(&[0x50, 0, 0]), false, false, Some(&r)));
        assert!(!allowed(&frame(&[R_SET_RATE, 1]), false, false, Some(&r)));
        assert!(!allowed(&frame(&[C_SET_DPI, 0, 0, 8]), false, false, None));
        assert!(!allowed(&frame(&[R_SET_RATE, 129]), true, false, None));
        assert!(!allowed(&frame(&[0x06, 1]), true, false, None));
        // an OPT0 block may not change a byte the window does not offer, nor set 8000 Hz
        let mut b = r.params;
        (b[0], b[17], b[18]) = (C_SET_OPT0, 255, 8);
        assert!(allowed(&frame(&b), false, false, Some(&r)));
        let mut other = b;
        other[30] = 1;
        assert!(!allowed(&frame(&other), false, false, Some(&r)));
        let mut fast = b;
        fast[O_RATE] = 129;
        assert!(!allowed(&frame(&fast), false, false, Some(&r)));
        assert!(allowed(&frame(&fast), false, true, Some(&r)));
    }

    #[test]
    fn v5_reads_applies_and_keeps_the_rest() {
        let cx = ctx();
        let mut d = driver(1851, false);
        assert_eq!(d.caps().extras.len(), 3);
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        // the empty slot is hidden; wire slot 2 is the second visible one
        assert_eq!((s.dpi_count, s.active_stage, s.dpi[0], s.dpi[1], s.dpi[2]), (3, 2, 800, 1600, 3200));
        s.dpi[1] = 2000;
        s.active_stage = 3;
        s.rate_idx = 6;
        s.debounce_ms = 8;
        s.extras.insert("lod".into(), 0);
        s.extras.insert("ripple".into(), 1);
        d.apply_settings(&cx, s).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!(word(&sim.raw.dpi, DPI_X + 4), 2000);
        assert_eq!(sim.raw.dpi[2], 3);
        assert_eq!((sim.raw.params[O_RATE], sim.raw.params[O_DEBOUNCE], sim.raw.params[O_LOD]), (130, 8, 0));
        assert_eq!(sim.raw.params[O_FLAGS], FLAG_RIPPLE);
        assert_eq!(sim.raw.params[30], 0x5A);
        assert_eq!(sim.raw.dpi[DPI_RGB], 0xEE);
        let n = sim.sent.len();
        d.apply_settings(&cx, cx.state().settings.unwrap()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().sent.len(), n);
    }

    #[test]
    fn ry6601_applies_and_rolls_back() {
        let cx = ctx();
        let mut d = driver(3854, true);
        d.ceiling = 1000;
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.rate_idx = 3;
        s.extras.insert("angle_snap".into(), 1);
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!((d.sim.as_ref().unwrap().raw.params[P_RATE], d.sim.as_ref().unwrap().raw.params[P_SNAP]), (2, 1));
        d.sim.as_mut().unwrap().stuck = Some(R_SET_DEBOUNCE);
        s.rate_idx = 2;
        s.debounce_ms = 6;
        assert!(d.apply_settings(&cx, s).is_err());
        assert_eq!(d.sim.as_ref().unwrap().raw.params[P_RATE], 2);
    }

    #[test]
    fn unknown_models_are_limited() {
        let cx = ctx();
        let mut ry = driver(999, true);
        assert!(!ry.model_known());
        ry.read_all(&cx);
        let s = cx.state().settings.unwrap();
        assert!(ry.apply_settings(&cx, s).is_err());
        assert!(ry.sim.as_ref().unwrap().sent.is_empty());
        let mut v5 = driver(999, false);
        v5.read_all(&cx);
        assert!(cx.state().settings.unwrap().extras.is_empty());
        assert!(!v5.model_known());
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS.verified && !CAPS.buttons && !CAPS.macros);
        assert_eq!(CAPS.usb_ids.len(), DEVICES.len());
        assert!(!CAPS.rates_hz.contains(&8000));
        assert!(MODELS[11].id == 0 && MODELS[11].ry);
        assert!(CAPS_BASIC_RY.onboard.read_only && CAPS_BASIC_RY.onboard.dpi_readonly && !CAPS_BASIC.onboard.read_only);
        assert!(CAPS_BASIC.onboard.dpi_readonly);
    }

    #[test]
    fn shared_ids_need_a_name_that_is_not_inno_or_spirit_and_a_known_model() {
        for pid in SHARED_WITH_INNO {
            for name in [None, Some(""), Some("INNO X3"), Some("Inno X2M"), Some("INNO SPIRIT"), Some("SPIRIT Pro 3950"), Some("spirit pro 8k")] {
                assert!(!claimable(pid, name), "{name:?}");
            }
            assert!(claimable(pid, Some("2.4G Wireless Mouse")));
            assert!(accepts(pid, 1851, false) && !accepts(pid, 999, false) && !accepts(pid, 1851, true));
        }
        assert!(accepts(0x5007, 999, false));
    }

    #[test]
    fn angry_miao_products_are_left_to_their_driver() {
        for name in ["Angry Miao Infinity", "AM INFINITY .100"] {
            assert!(!claimable(0x5007, Some(name)), "{name}");
        }
        assert!(claimable(0x5007, None));
    }

    #[test]
    fn unlisted_ids_need_a_mouse_collection() {
        let c = |page, usage| hid::Collection { page, usage, in_len: 0, out_len: 0, feature_len: 65 };
        assert!(!super::super::mouse_like(&[c(1, 6), c(PAGE, USAGE)]));
        assert!(super::super::mouse_like(&[c(1, 2), c(PAGE, USAGE)]));
    }

    #[test]
    fn unknown_v5_dpi_is_refused() {
        let cx = ctx();
        let mut d = driver(999, false);
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 900;
        assert!(d.apply_settings(&cx, s).is_err());
        assert!(d.sim.as_ref().unwrap().sent.is_empty());
    }

    /// Stage 1 has X 800 and Y 1625: a failed change puts both back, also after the new table was read.
    #[test]
    fn a_separate_y_dpi_is_put_back() {
        for (id, ry, stuck) in [(1851, false, C_SET_OPT0), (MODELS.iter().find(|m| m.ry && m.id != 0).unwrap().id, true, R_SET_DEBOUNCE)] {
            let cx = ctx();
            let mut d = driver(id, ry);
            d.sim.as_mut().unwrap().raw.dpi[DPI_Y..DPI_Y + 2].copy_from_slice(&1625u16.to_le_bytes());
            d.read_all(&cx);
            let old = d.sim.as_ref().unwrap().raw.dpi;
            let mut s = cx.state().settings.unwrap();
            s.dpi[0] = 1000;
            s.debounce_ms = 8;
            d.sim.as_mut().unwrap().stuck = Some(stuck);
            let e = d.apply_settings(&cx, s).unwrap_err();
            assert!(e.contains("sudah dikembalikan"), "{e}");
            let sim = d.sim.as_ref().unwrap();
            assert!(sim.sent.iter().any(|f| word(f, DPI_X) == 1000 && word(f, DPI_Y) == 1000));
            assert_eq!(sim.raw.dpi[8..], old[8..]);
        }
    }

    #[test]
    fn a_failed_read_back_still_rolls_back_and_says_so() {
        let cx = ctx();
        let mut d = driver(1851, false);
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 2000;
        s.debounce_ms = 8;
        d.sim.as_mut().unwrap().stuck = Some(C_SET_DPI);
        assert!(d.apply_settings(&cx, s.clone()).unwrap_err().contains("sudah dikembalikan"));
        let sim = d.sim.as_mut().unwrap();
        (sim.stuck, sim.blind) = (None, true);
        sim.sent.clear();
        let old = sim.raw.clone();
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
        let now = &d.sim.as_ref().unwrap().raw;
        assert_eq!((now.dpi, now.params[O_DEBOUNCE]), (old.dpi, old.params[O_DEBOUNCE]));
    }

    /// The way to the mouse: its cable, or the receiver, which has a status, picks the mouse and hands its answer over.
    pub fn line(receiver: bool, mut mouse: impl FnMut(&Frame) -> Option<Frame>) -> impl FnMut(Option<&[u8]>) -> Vec<u8> {
        let (mut reply, mut waiting) = ([0u8; LEN], [0u8; LEN]);
        move |f| {
            let Some(f) = f else { return reply.to_vec() };
            let f: Frame = f.try_into().unwrap();
            match f[0] {
                D_STATUS if receiver => reply = frame(&[1, 0, 55, 0, 0, 1]),
                D_READ if receiver => reply = waiting,
                D_SELECT | 0xFE if receiver => {}
                _ => {
                    let r = mouse(&f).unwrap_or([0; LEN]);
                    *(if receiver { &mut waiting } else { &mut reply }) = r;
                }
            }
            Vec::new()
        }
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        use crate::replay::{col, feature_mouse, whole_app};
        for (pid, receiver, ry, id) in [(0x4026, false, false, 1851), (0x402D, true, false, 1851), (0x5043, false, true, 3854), (0x5045, true, true, 3854)] {
            let mut s = Sim { raw: raw(ry), id, stuck: None, blind: false, sent: vec![] };
            let mouse = move |f: &Frame| {
                let a = s.answer(f);
                if a.is_none() {
                    s.write(f);
                }
                a
            };
            let _m = feature_mouse(VID, pid, "Wireless Receiver", &[col(1, 2, 8, 0, 0), col(PAGE, USAGE, 0, 0, 65)], line(receiver, mouse));
            let (was, now) = whole_app(|s| s.dpi[0] = 900);
            assert_eq!((was.settings.unwrap().dpi[0], was.unknown_model), (800, false), "{pid:04X}");
            assert_eq!(now.settings.unwrap().dpi[0], 900, "{pid:04X}");
        }
    }
}
