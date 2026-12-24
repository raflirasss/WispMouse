// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/drivers/gwolves/xvi-hid.ts, src/drivers/gwolves/xvi-new-hid.ts, src/drivers/gwolves/products.ts, src/gwolves/index.ts
//! G-Wolves "XVI" generation (VID 0x33E4): the older XVI protocol (HTX Mini, Fenrir, HSK Pro, HT-S ACE, ...) and the
//! XVI-new one (HTM Plus, HSK Pro 2.0, HTXU, Fenrir Pro). Both use one unnumbered 64-byte feature report (id 0):
//! request, then poll GET until the reply echoes the command with status 0xA1. See docs/gwolves-protocol.md.
//!
//! Old: `frame [0,0,2,len,class,cmd,data..]` (DPI, firmware, sleep) and `legacy [0,len,cmd,wireless,data..]` (the rest).
//! New: every request is a frame `[0,0,2,len,class,cmd,profile?,data..]`, replies hold the value at byte 7.
//! Settings: DPI stage values (the stage count is the mouse's), polling 125..4000 Hz, lift-off, sleep, debounce (first
//! timing), Motion Sync, angle snapping; battery. Buttons are not ported. Hardware-verified by OpenMouse: Fenrir (3508 /
//! 3517), HTX Mini 2717, HSK Pro 5807, HT-S ACE 001A/00AA; every other id is recognition-grade (`verified: false` here).
//!
//! Left out on purpose: 8000 Hz (the polling list stops at 4000 on every model), the key table, the XVI:0 report-8
//! generation (HTX Ultra, magnetic HTS Plus Pro), no `family` (the collection is found by the shape of its report, and
//! nothing proven names a safe usage page for unlisted ids).

use std::collections::BTreeMap;

use super::budget::{gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x33E4;
const PACKET: usize = 64;
const STATUS_OK: u8 = 0xA1;
const STATUS_ASLEEP: u8 = 2;
const STATUS_RECEIVER_ONLY: u8 = 0xA0;
const PROFILE: u8 = 1;
const MAX_STAGES: usize = 7;
const SENDS: usize = 5;
const POLLS: usize = 30;

/// Hz -> polling code (8000 Hz = 128 is never written).
const CODES: [(u16, u8); 6] = [(125, 8), (250, 4), (500, 2), (1000, 1), (2000, 32), (4000, 64)];
const RATES_1K: [u16; 4] = [125, 250, 500, 1000];
const RATES_4K: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];

struct Product {
    pid: u16,
    model: &'static str,
    wireless: bool,
    new: bool,
    /// 30,000 DPI sensor with the 0.7 mm lift-off step.
    short: bool,
}

const fn p(pid: u16, model: &'static str, wireless: bool, new: bool, short: bool) -> Product {
    Product { pid, model, wireless, new, short }
}

static PRODUCTS: &[Product] = &[
    p(0x3808, "HTM Plus", false, true, true),
    p(0x3817, "HTM Plus", true, true, true),
    p(0x6808, "HSK Pro 2.0", false, true, true),
    p(0x6817, "HSK Pro 2.0", true, true, true),
    p(0x5608, "HTXU", false, true, true),
    p(0x5617, "HTXU", true, true, true),
    p(0x3608, "Fenrir Pro", false, true, true),
    p(0x3617, "Fenrir Pro", true, true, true),
    p(0x3908, "VUK", false, false, true),
    p(0x3917, "VUK", true, false, true),
    p(0x7904, "HT-S2", false, false, false),
    p(0x7913, "HT-S2", true, false, false),
    p(0x3708, "Fenir Max", false, false, true),
    p(0x3717, "Fenir Max", true, false, true),
    p(0x5308, "HTS Ultra", false, false, true),
    p(0x5317, "HTS Ultra", true, false, true),
    p(0x7704, "HTR", false, false, false),
    p(0x7713, "HTR", true, false, false),
    p(0x3508, "Fenrir", false, false, true),
    p(0x3517, "Fenrir", true, false, true),
    p(0x7908, "HT-S2 Pro", false, false, true),
    p(0x7917, "HT-S2 Pro", true, false, true),
    p(0x5808, "HSK Pro", false, false, false),
    p(0x5817, "HSK Pro", true, false, false),
    p(0x5807, "HSK Pro", true, false, false),
    p(0x2708, "HTX Mini", false, false, false),
    p(0x2717, "HTX Mini", true, false, false),
    p(0x7204, "HSK Lite", false, false, false),
    p(0x7203, "HSK Lite", true, false, false),
    p(0x5407, "HTS Plus", true, false, false),
    p(0x5707, "HTX", true, false, false),
    p(0x5907, "HSK Plus", true, false, false),
    p(0x5408, "HTS Plus", false, false, false),
    p(0x5417, "HTS Plus", true, false, false),
    p(0x5708, "HTX", false, false, false),
    p(0x5717, "HTX", true, false, false),
    p(0x5908, "HSK Plus", false, false, false),
    p(0x5917, "HSK Plus", true, false, false),
    p(0x7708, "HTR Pro", false, false, false),
    p(0x7717, "HTR Pro", true, false, false),
    p(0x5804, "HSK Pro ACE", false, false, false),
    p(0x5803, "HSK Pro ACE", true, false, false),
    p(0x5404, "HTS Plus ACE", false, false, false),
    p(0x5403, "HTS Plus ACE", true, false, false),
    p(0x5704, "HTX ACE", false, false, false),
    p(0x5703, "HTX ACE", true, false, false),
    p(0x5904, "HSK Plus ACE", false, false, false),
    p(0x5903, "HSK Plus ACE", true, false, false),
    p(0x001A, "HT-S ACE", false, false, false),
    p(0x00AA, "HT-S ACE", true, false, false),
];

const fn all_ids() -> [(u16, u16); 50] {
    let mut o = [(VID, 0u16); 50];
    let mut i = 0;
    while i < 50 {
        o[i].1 = PRODUCTS[i].pid;
        i += 1;
    }
    o
}
static IDS: [(u16, u16); 50] = all_ids();

fn product(pid: u16) -> Option<&'static Product> {
    PRODUCTS.iter().find(|p| p.pid == pid)
}

/// Polling ceiling of a product: wired and the 1K receivers (low byte 03 / AA) stop at 1000 Hz; every faster one is
/// limited to 4000 Hz here (8000 Hz is never offered).
fn fast(p: &Product) -> bool {
    p.new || (p.wireless && !matches!(p.pid & 0xFF, 0x03 | 0xAA))
}

// ---------- caps ----------

const LOD_2: &[(u16, &str)] = &[(10, "1 mm"), (20, "2 mm")];
const LOD_3: &[(u16, &str)] = &[(7, "0.7 mm"), (10, "1 mm"), (20, "2 mm")];
const SLEEP: &[(u16, &str)] = &[(30, "30 detik"), (60, "1 menit"), (120, "2 menit"), (180, "3 menit"), (300, "5 menit"), (600, "10 menit")];
static EX_2: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD_2 },
    Extra { key: "sleep", label: "Waktu tidur", options: SLEEP },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
];
static EX_3: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD_3 },
    Extra { key: "sleep", label: "Waktu tidur", options: SLEEP },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
];

const MODELS: &[&str] = &[
    "G-Wolves HTM Plus",
    "G-Wolves HSK Pro 2.0",
    "G-Wolves HTXU",
    "G-Wolves Fenrir Pro",
    "G-Wolves VUK",
    "G-Wolves HT-S2",
    "G-Wolves Fenir Max",
    "G-Wolves HTS Ultra",
    "G-Wolves HTR",
    "G-Wolves Fenrir",
    "G-Wolves HT-S2 Pro",
    "G-Wolves HSK Pro",
    "G-Wolves HTX Mini",
    "G-Wolves HSK Lite",
    "G-Wolves HTS Plus",
    "G-Wolves HTX",
    "G-Wolves HSK Plus",
    "G-Wolves HTR Pro",
    "G-Wolves HSK Pro ACE",
    "G-Wolves HTS Plus ACE",
    "G-Wolves HTX ACE",
    "G-Wolves HSK Plus ACE",
    "G-Wolves HT-S ACE",
];

const fn caps(rates: &'static [u16], extras: &'static [Extra], dpi_max: u16, debounce_max: u8, battery: bool) -> Caps {
    Caps {
        id: "gwolves-xvi",
        name: "G-Wolves",
        models: MODELS,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max,
        dpi_step: 50,
        rates_hz: rates,
        debounce_max,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: MAX_STAGES as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &IDS,
    }
}

// (rates, lod options, battery) for the old generation (26000 DPI, debounce 0..80); the new one is always 4K / 3 LOD
// steps / 30000 DPI / debounce 0..50.
pub static CAPS: Caps = caps(&RATES_1K, &EX_2, 26000, 80, true);
static C_1K_2_CABLE: Caps = caps(&RATES_1K, &EX_2, 26000, 80, false);
static C_1K_3: Caps = caps(&RATES_1K, &EX_3, 26000, 80, true);
static C_1K_3_CABLE: Caps = caps(&RATES_1K, &EX_3, 26000, 80, false);
static C_4K_2: Caps = caps(&RATES_4K, &EX_2, 26000, 80, true);
static C_4K_3: Caps = caps(&RATES_4K, &EX_3, 26000, 80, true);
static C_NEW: Caps = caps(&RATES_4K, &EX_3, 30000, 50, true);
static C_NEW_CABLE: Caps = caps(&RATES_4K, &EX_3, 30000, 50, false);

fn caps_of(p: &Product) -> &'static Caps {
    match (p.new, fast(p), p.short, p.wireless) {
        (true, _, _, true) => &C_NEW,
        (true, _, _, false) => &C_NEW_CABLE,
        (false, false, false, true) => &CAPS,
        (false, false, false, false) => &C_1K_2_CABLE,
        (false, false, true, true) => &C_1K_3,
        (false, false, true, false) => &C_1K_3_CABLE,
        (false, true, false, _) => &C_4K_2,
        (false, true, true, _) => &C_4K_3,
    }
}

// ---------- frames ----------

/// `[0,0,2,len,class,cmd,data..]`
pub fn frame(len: u8, class: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; PACKET];
    b[2..6].copy_from_slice(&[2, len, class, cmd]);
    b[6..6 + data.len()].copy_from_slice(data);
    b
}

/// `[0,len,cmd,wireless,data..]`
pub fn legacy(len: u8, cmd: u8, wireless: bool, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; PACKET];
    b[1..4].copy_from_slice(&[len, cmd, wireless as u8]);
    b[4..4 + data.len()].copy_from_slice(data);
    b
}

fn code_ok(c: u8) -> bool {
    CODES.iter().any(|&(_, v)| v == c)
}

fn dpi_ok(d: u16) -> bool {
    (50..=30000).contains(&d) && d % 50 == 0
}

fn frame_ok(len: u8, class: u8, cmd: u8, d: &[u8]) -> bool {
    let zero = |from: usize| d[from..].iter().all(|&b| b == 0);
    match (len, class, cmd) {
        // reads
        (16, 0, 0x81) | (2, 0, 0x83) => zero(0),
        (10, 1, 0x81) => d[0] == PROFILE && d[1] == MAX_STAGES as u8 && zero(2),
        (2, 1, 0x82) | (2, 1, 0x80) | (2, 1, 0x88) | (2, 1, 0x89) | (2, 1, 0x84) | (5, 0, 0x88) => d[0] == PROFILE && zero(1),
        (3, 0, 0x87) => d[0] <= 1 && zero(1),
        // writes
        (30, 1, 0x01) => {
            let n = d[1] as usize;
            d[0] == PROFILE
                && (1..=MAX_STAGES).contains(&n)
                && (0..n * 2).all(|i| dpi_ok(u16::from_be_bytes([d[2 + i * 2], d[3 + i * 2]])))
                && zero(2 + n * 4)
        }
        (3, 0, 0x07) => {
            let s = |a: usize| u16::from_be_bytes([d[a], d[a + 1]]);
            ((30..=600).contains(&s(0)) && zero(2)) || (d[0] == PROFILE && (30..=600).contains(&s(1)) && zero(3))
        }
        (2, 1, 0x02) => d[0] == PROFILE && (1..=MAX_STAGES as u8).contains(&d[1]) && zero(2),
        (2, 1, 0x00) => d[0] == PROFILE && code_ok(d[1]) && zero(2),
        (2, 1, 0x08) => d[0] == PROFILE && matches!(d[1], 135 | 1 | 2) && zero(2),
        (2, 1, 0x09) | (2, 1, 0x04) => d[0] == PROFILE && d[1] <= 1 && zero(2),
        (5, 0, 0x08) => d[0] == PROFILE && d[2..5].iter().all(|&t| t <= 50) && zero(5),
        _ => false,
    }
}

fn legacy_ok(len: u8, cmd: u8, d: &[u8]) -> bool {
    // d = bytes from index 4; byte 3 is the wireless flag, checked by the caller
    let zero = |from: usize| d[from..].iter().all(|&b| b == 0);
    match (len, cmd) {
        (2, 0x8F) | (2, 0x82) | (1, 0x86) | (5, 0x85) | (1, 0x91) | (1, 0x87) => zero(0),
        (2, 0x02) => code_ok(d[0]) && zero(1),
        (1, 0x06) => matches!(d[0], 7 | 1 | 2) && zero(1),
        (5, 0x05) => d[..4].iter().all(|&t| t <= 80) && zero(4),
        (1, 0x11) | (1, 0x07) => d[0] <= 1 && zero(1),
        _ => false,
    }
}

/// Every report this protocol may send: the listed read and write frames with values in range, nothing else.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(0, d) = x else { return false };
    if d.len() != PACKET || d[0] != 0 {
        return false;
    }
    if d[1] == 0 {
        d[2] == 2 && frame_ok(d[3], d[4], d[5], &d[6..])
    } else {
        d[3] <= 1 && legacy_ok(d[1], d[2], &d[4..])
    }
}

// ---------- transport ----------

/// The reply with its report id dropped, so reply[k] lines up with request[k].
fn normalize(r: &[u8]) -> Vec<u8> {
    if r.len() > PACKET || r.first() == Some(&0) { r[1..].to_vec() } else { r.to_vec() }
}

fn transact(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    let echo_at = if req[1] == 0 { 5 } else { 2 };
    let mut receiver_only = false;
    for _ in 0..SENDS {
        l.send(&Xfer::Feature(0, req.clone()))?;
        for _ in 0..POLLS {
            gap(20);
            let r = normalize(&l.get_feature(0)?);
            if r.len() < PACKET || r[echo_at] != req[echo_at] {
                continue;
            }
            receiver_only = r[0] == STATUS_RECEIVER_ONLY;
            match r[0] {
                STATUS_OK => return Ok(r),
                STATUS_ASLEEP => return Err("mouse tidur atau di luar jangkauan: gerakkan dulu".into()),
                s if s > STATUS_OK => break,
                _ => {}
            }
        }
    }
    Err(if receiver_only { "mouse tidur atau di luar jangkauan: gerakkan dulu".into() } else { format!("mouse tidak menjawab perintah {:02X}", req[echo_at]) })
}

// ---------- protocol ----------

pub static SPEC: Spec = Spec {
    brand: "G-Wolves",
    pages: &[(VID, 0xFF00, None), (VID, 0xFF01, None), (VID, 0xFF02, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    // the config collection carries one unnumbered 64-byte feature report (65 bytes with the id)
    path_ok: |c, _| c.feature_len == 65,
};

#[derive(Default)]
pub struct GWolves {
    new: bool,
    wireless: bool,
    short: bool,
}

fn rate_hz(code: u8, wireless: bool) -> Option<u16> {
    // 64 over the cable reads as 1 kHz; 16 on the new protocol too
    let code = if (!wireless && code == 64) || code == 16 { 1 } else { code };
    CODES.iter().find(|&&(_, c)| c == code).map(|&(h, _)| h)
}

fn lod_value(raw: u8, new: bool) -> Option<u16> {
    if new {
        let mm = if raw >= 128 { (raw & 0x7F) as u16 } else { raw as u16 * 10 };
        matches!(mm, 7 | 10 | 20).then_some(mm)
    } else {
        match raw {
            7 => Some(7),
            1 => Some(10),
            2 => Some(20),
            _ => None,
        }
    }
}

fn lod_raw(v: u16, new: bool) -> Option<u8> {
    match (v, new) {
        (7, true) => Some(135),
        (7, false) => Some(7),
        (10, _) => Some(1),
        (20, _) => Some(2),
        _ => None,
    }
}

impl GWolves {
    fn lg(&self, len: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
        legacy(len, cmd, self.wireless, data)
    }

    /// `[2,len,class,cmd,profile?,data..]` for the new protocol.
    fn nf(len: u8, class: u8, cmd: u8, data: &[u8]) -> Vec<u8> {
        let mut d = vec![PROFILE];
        d.extend_from_slice(data);
        frame(len, class, cmd, &d)
    }

    fn stages(&self, l: &mut dyn Link) -> Result<(Vec<(u16, u16)>, u8), String> {
        let t = transact(l, frame(10, 1, 0x81, &[PROFILE, MAX_STAGES as u8]))?;
        let n = (t[7] as usize).min(MAX_STAGES);
        let word = |i: usize| u16::from_be_bytes([t[i], t[i + 1]]);
        let st: Vec<(u16, u16)> = (0..n).map(|s| (word(8 + s * 4), word(10 + s * 4))).collect();
        let a = transact(l, frame(2, 1, 0x82, &[PROFILE]))?[7];
        Ok((st, a.clamp(1, n.max(1) as u8)))
    }

    fn write_stages(&self, l: &mut dyn Link, st: &[(u16, u16)]) -> Result<(), String> {
        let mut d = vec![PROFILE, st.len() as u8];
        for (x, y) in st {
            d.extend_from_slice(&x.to_be_bytes());
            d.extend_from_slice(&y.to_be_bytes());
        }
        transact(l, frame(30, 1, 0x01, &d)).map(|_| ())
    }

    fn sleep(&self, l: &mut dyn Link) -> Result<Option<u16>, String> {
        let r = if self.new { transact(l, Self::nf(3, 0, 0x87, &[]))? } else { transact(l, frame(3, 0, 0x87, &[0]))? };
        let o = if self.new { 7 } else { 6 };
        let s = u16::from_be_bytes([r[o], r[o + 1]]);
        Ok((!matches!(s, 0 | 0xFF00 | 0xFFFF) && SLEEP.iter().any(|&(v, _)| v == s)).then_some(s))
    }

    fn debounce(&self, l: &mut dyn Link) -> Result<(u8, Vec<u8>), String> {
        if self.new {
            let r = transact(l, Self::nf(5, 0, 0x88, &[]))?;
            Ok((r[7], r[8..11].to_vec()))
        } else {
            let r = transact(l, self.lg(5, 0x85, &[]))?;
            Ok((0, r[4..8].to_vec()))
        }
    }

    fn flag(&self, l: &mut dyn Link, old_cmd: u8, new_cmd: u8) -> Result<bool, String> {
        if self.new {
            Ok(transact(l, Self::nf(2, 1, new_cmd, &[]))?[7] == 1)
        } else {
            Ok(transact(l, self.lg(1, old_cmd, &[]))?[4] == 1)
        }
    }

    fn set_flag(&self, l: &mut dyn Link, old_cmd: u8, new_cmd: u8, on: bool) -> Result<(), String> {
        let r = if self.new { Self::nf(2, 1, new_cmd, &[on as u8]) } else { self.lg(1, old_cmd, &[on as u8]) };
        transact(l, r).map(|_| ())
    }
}

impl Proto for GWolves {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        let pr = product(pid).filter(|_| listed)?;
        self.new = pr.new;
        self.wireless = pr.wireless;
        self.short = pr.short;
        // read-only: the firmware frame must be answered
        let fw = transact(l, frame(16, 0, 0x81, &[])).ok()?;
        if pr.new && fw[5] != 0x81 {
            return None;
        }
        let (mode, cable) = if pr.wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: format!("G-Wolves {}", pr.model), caps: caps_of(pr), known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let (st, active) = self.stages(l)?;
        if st.is_empty() {
            return Err("mouse tidak melaporkan stage DPI".into());
        }
        let rate = if self.new { transact(l, Self::nf(2, 1, 0x80, &[]))?[7] } else { transact(l, self.lg(2, 0x82, &[]))?[4] };
        let hz = rate_hz(rate, self.wireless);
        let mut ex = BTreeMap::new();
        let lod = if self.new { transact(l, Self::nf(2, 1, 0x88, &[]))?[7] } else { transact(l, self.lg(1, 0x86, &[]))?[4] };
        if let Some(v) = lod_value(lod, self.new).filter(|&v| self.short || self.new || v != 7) {
            ex.insert("lod".to_string(), v);
        }
        if let Ok(Some(s)) = self.sleep(l) {
            ex.insert("sleep".to_string(), s);
        }
        if let Ok(m) = self.flag(l, 0x91, 0x89) {
            ex.insert("motion_sync".to_string(), m as u16);
        }
        if let Ok(a) = self.flag(l, 0x87, 0x84) {
            ex.insert("angle_snap".to_string(), a as u16);
        }
        let debounce = self.debounce(l).ok().map_or(0, |(_, t)| t[0]);
        let mut dpi = [0u16; STAGES];
        for (i, s) in st.iter().take(STAGES).enumerate() {
            dpi[i] = s.0;
        }
        let rates: &[u16] = &RATES_4K;
        Ok(Settings {
            rate_idx: hz.and_then(|h| rates.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: st.len().min(STAGES) as u8,
            active_stage: active,
            dpi,
            scroll_reversed: false,
            debounce_ms: debounce,
            extras: ex,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let dpi_max: u16 = if self.new { 30000 } else { 26000 };
        let n = cur.dpi_count as usize;
        if (0..n).any(|i| new.dpi[i] != cur.dpi[i]) {
            let (mut st, _) = self.stages(l)?;
            if st.len() != n {
                return Err("jumlah stage DPI berubah di mouse; baca ulang".into());
            }
            for i in 0..n {
                if new.dpi[i] != cur.dpi[i] {
                    if !dpi_ok(new.dpi[i]) || new.dpi[i] > dpi_max {
                        return Err(format!("DPI harus 50..{dpi_max} kelipatan 50"));
                    }
                    // a stage whose Y equals its X keeps them equal; a split stage keeps its Y
                    let (x, y) = st[i];
                    st[i] = (new.dpi[i], if x == y { new.dpi[i] } else { y });
                }
            }
            self.write_stages(l, &st)?;
        }
        if new.active_stage != cur.active_stage {
            if !self.new {
                return Err("pindah stage aktif belum didukung di protokol XVI lama".into());
            }
            transact(l, Self::nf(2, 1, 0x02, &[new.active_stage]))?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = *RATES_4K.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            let code = CODES.iter().find(|&&(h, _)| h == hz).map(|&(_, c)| c).ok_or("polling tidak valid")?;
            let r = if self.new { Self::nf(2, 1, 0x00, &[code]) } else { self.lg(2, 0x02, &[code]) };
            transact(l, r)?;
        }
        if new.debounce_ms != cur.debounce_ms {
            let (sel, mut t) = self.debounce(l)?;
            t[0] = new.debounce_ms;
            let r = if self.new {
                let mut d = vec![sel];
                d.extend_from_slice(&t);
                Self::nf(5, 0, 0x08, &d)
            } else {
                self.lg(5, 0x05, &t)
            };
            transact(l, r)?;
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        if let Some(v) = changed("lod") {
            let raw = lod_raw(v, self.new).ok_or("lift-off tidak valid")?;
            let r = if self.new { Self::nf(2, 1, 0x08, &[raw]) } else { self.lg(1, 0x06, &[raw]) };
            transact(l, r)?;
        }
        if let Some(v) = changed("sleep") {
            let b = v.to_be_bytes();
            let r = if self.new { Self::nf(3, 0, 0x07, &b) } else { frame(3, 0, 0x07, &b) };
            transact(l, r)?;
        }
        if let Some(v) = changed("motion_sync") {
            self.set_flag(l, 0x11, 0x09, v == 1)?;
        }
        if let Some(v) = changed("angle_snap") {
            self.set_flag(l, 0x07, 0x04, v == 1)?;
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if !self.wireless {
            return None;
        }
        let (charging, pct) = if self.new {
            let r = transact(l, frame(2, 0, 0x83, &[])).ok()?;
            (r[6] == 1, r[7])
        } else {
            let r = transact(l, self.lg(2, 0x8F, &[])).ok()?;
            (r[4] == 1, r[5])
        };
        (pct <= 100).then_some(Battery { percent: Some(pct).filter(|&p| p > 0), charging, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = transact(l, frame(16, 0, 0x81, &[])).ok()?;
        Some(Firmware { name: "G-Wolves".into(), receiver: String::new(), mouse: format!("{}.{}.{}.{}", r[6], r[7], r[8], r[9]), model: String::new(), max_dpi: 0 })
    }
}

pub fn gwolves() -> Engine<GWolves> {
    Engine::new(GWolves::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    /// One XVI mouse (old or new layout): answers every whitelisted read, keeps every whitelisted write.
    struct M {
        new: bool,
        stages: Vec<(u16, u16)>,
        active: u8,
        rate: u8,
        lod: u8,
        sleep: u16,
        timings: [u8; 4],
        motion: bool,
        angle: bool,
        stuck: bool,
        writes: Vec<Vec<u8>>,
    }

    fn mouse(new: bool) -> M {
        M {
            new,
            stages: vec![(800, 800), (1600, 1600), (3200, 3200)],
            active: 2,
            rate: 1,
            lod: if new { 1 } else { 1 },
            sleep: 60,
            timings: [3, 3, 3, 3],
            motion: false,
            angle: true,
            stuck: false,
            writes: vec![],
        }
    }

    fn answer(m: &mut M, d: &[u8]) -> Vec<u8> {
        let mut r = d.to_vec();
        r[0] = STATUS_OK;
        if d[1] == 0 {
            let (len, class, cmd) = (d[3], d[4], d[5]);
            let data = &d[6..];
            let np = if m.new && !(class == 0 && matches!(cmd, 0x81 | 0x83)) { 1 } else { 0 };
            match (len, class, cmd) {
                (16, 0, 0x81) => r[6..10].copy_from_slice(&[1, 2, 3, 4]),
                (2, 0, 0x83) => {
                    r[6] = 0;
                    r[7] = 83;
                }
                (10, 1, 0x81) => {
                    r[7] = m.stages.len() as u8;
                    for (i, (x, y)) in m.stages.iter().enumerate() {
                        r[8 + i * 4..10 + i * 4].copy_from_slice(&x.to_be_bytes());
                        r[10 + i * 4..12 + i * 4].copy_from_slice(&y.to_be_bytes());
                    }
                }
                (2, 1, 0x82) => r[7] = m.active,
                (2, 1, 0x80) => r[7] = m.rate,
                (2, 1, 0x88) => r[7] = m.lod,
                (2, 1, 0x89) => r[7] = m.motion as u8,
                (2, 1, 0x84) => r[7] = m.angle as u8,
                (3, 0, 0x87) => {
                    let o = if m.new { 7 } else { 6 };
                    r[o..o + 2].copy_from_slice(&m.sleep.to_be_bytes());
                }
                (5, 0, 0x88) => {
                    r[7] = 0;
                    r[8..11].copy_from_slice(&m.timings[..3]);
                }
                _ => {
                    m.writes.push(d.to_vec());
                    if !m.stuck {
                        match (len, class, cmd) {
                            (30, 1, 0x01) => {
                                let n = data[1] as usize;
                                m.stages = (0..n).map(|i| (u16::from_be_bytes([data[2 + i * 4], data[3 + i * 4]]), u16::from_be_bytes([data[4 + i * 4], data[5 + i * 4]]))).collect();
                            }
                            (2, 1, 0x02) => m.active = data[1],
                            (2, 1, 0x00) => m.rate = data[1],
                            (2, 1, 0x08) => m.lod = data[1],
                            (2, 1, 0x09) => m.motion = data[1] == 1,
                            (2, 1, 0x04) => m.angle = data[1] == 1,
                            (3, 0, 0x07) => m.sleep = if np == 1 { u16::from_be_bytes([data[1], data[2]]) } else { u16::from_be_bytes([data[0], data[1]]) },
                            (5, 0, 0x08) => m.timings[..3].copy_from_slice(&data[2..5]),
                            _ => panic!("unexpected frame {d:02X?}"),
                        }
                    }
                }
            }
        } else {
            let (len, cmd, data) = (d[1], d[2], &d[4..]);
            match (len, cmd) {
                (2, 0x8F) => {
                    r[4] = 0;
                    r[5] = 83;
                }
                (2, 0x82) => r[4] = m.rate,
                (1, 0x86) => r[4] = m.lod,
                (5, 0x85) => r[4..8].copy_from_slice(&m.timings),
                (1, 0x91) => r[4] = m.motion as u8,
                (1, 0x87) => r[4] = m.angle as u8,
                _ => {
                    m.writes.push(d.to_vec());
                    if !m.stuck {
                        match (len, cmd) {
                            (2, 0x02) => m.rate = data[0],
                            (1, 0x06) => m.lod = data[0],
                            (5, 0x05) => m.timings.copy_from_slice(&data[..4]),
                            (1, 0x11) => m.motion = data[0] == 1,
                            (1, 0x07) => m.angle = data[0] == 1,
                            _ => panic!("unexpected legacy {d:02X?}"),
                        }
                    }
                }
            }
        }
        let mut out = vec![0u8]; // report id first, like the host returns it
        out.extend(r);
        out
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        let last = Arc::new(Mutex::new(vec![0u8; 65]));
        let l2 = last.clone();
        s.on_send = Box::new(move |x, _| {
            *l2.lock().unwrap() = answer(&mut a.lock().unwrap(), x.data());
        });
        s.on_get = Box::new(move |_| last.lock().unwrap().clone());
        s
    }

    fn engine(m: &Arc<Mutex<M>>, wireless: bool) -> Engine<GWolves> {
        let new = m.lock().unwrap().new;
        let mut e = gwolves();
        e.proto.new = new;
        e.proto.wireless = wireless;
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("g", if new { &C_NEW } else { &C_4K_3 }, true));
        e
    }

    #[test]
    fn frames_have_the_two_layouts() {
        let f = frame(10, 1, 0x81, &[1, 7]);
        assert_eq!(&f[..9], &[0, 0, 2, 10, 1, 0x81, 1, 7, 0]);
        let g = legacy(2, 0x82, true, &[]);
        assert_eq!(&g[..5], &[0, 2, 0x82, 1, 0]);
        assert!(allowed(&Xfer::Feature(0, f)) && allowed(&Xfer::Feature(0, g)));
        assert_eq!(normalize(&[0, 0xA1, 5]), vec![0xA1, 5]);
        assert_eq!(normalize(&vec![0xA1; 64]).len(), 64);
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        let ok = |v: Vec<u8>| allowed(&Xfer::Feature(0, v));
        assert!(ok(legacy(2, 0x02, false, &[64])));
        assert!(!ok(legacy(2, 0x02, false, &[128]))); // 8000 Hz
        assert!(!ok(frame(2, 1, 0x00, &[1, 128])));
        assert!(!ok(legacy(1, 0x06, false, &[3])));
        assert!(!ok(legacy(5, 0x05, false, &[81, 0, 0, 0])));
        assert!(!ok(frame(30, 1, 0x01, &[1, 1, 0, 25, 0, 25]))); // 25 DPI
        assert!(ok(frame(30, 1, 0x01, &[1, 1, 0x01, 0x90, 0x01, 0x90])));
        assert!(!ok(frame(30, 1, 0x01, &[1, 8, 0, 0]))); // 8 stages
        assert!(!ok(frame(3, 0, 0x07, &[0, 10]))); // 10 s sleep
        assert!(!ok(frame(16, 0, 0xFF, &[])));
        assert!(!ok(frame(4, 1, 0x0F, &[1]))); // nothing like a reset
        assert!(!allowed(&Xfer::Output(0, frame(16, 0, 0x81, &[]))));
        assert!(!allowed(&Xfer::Feature(1, frame(16, 0, 0x81, &[]))));
    }

    #[test]
    fn old_protocol_reads_and_writes() {
        let m = Arc::new(Mutex::new(mouse(false)));
        let mut e = engine(&m, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx, cur.debounce_ms), (3, 2, 4, 3));
        assert_eq!(cur.dpi[..3], [800, 1600, 3200]);
        assert_eq!((cur.extras["lod"], cur.extras["sleep"], cur.extras["angle_snap"], cur.extras["motion_sync"]), (10, 60, 1, 0));
        let mut new = cur.clone();
        new.dpi[1] = 1700;
        new.rate_idx = 6; // 4000 Hz
        new.debounce_ms = 8;
        new.extras.insert("lod".into(), 20);
        new.extras.insert("sleep".into(), 300);
        new.extras.insert("motion_sync".into(), 1);
        new.extras.insert("angle_snap".into(), 0);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.stages, vec![(800, 800), (1700, 1700), (3200, 3200)]);
        assert_eq!((m.rate, m.lod, m.sleep, m.timings, m.motion, m.angle), (64, 2, 300, [8, 3, 3, 3], true, false));
    }

    #[test]
    fn old_protocol_cannot_change_the_active_stage_and_rolls_back() {
        let m = Arc::new(Mutex::new(mouse(false)));
        let mut e = engine(&m, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.active_stage = 3;
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(m.lock().unwrap().writes.is_empty());
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.dpi[0] = 1000;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn a_split_stage_keeps_its_y() {
        let m = Arc::new(Mutex::new(mouse(false)));
        m.lock().unwrap().stages[0] = (800, 400);
        let mut e = engine(&m, false);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 1200;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(m.lock().unwrap().stages[0], (1200, 400));
    }

    #[test]
    fn new_protocol_reads_and_writes() {
        let m = Arc::new(Mutex::new(mouse(true)));
        {
            let mut mm = m.lock().unwrap();
            mm.lod = 135; // 0.7 mm
            mm.rate = 16; // reads as 1 kHz
        }
        let mut e = engine(&m, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.extras["lod"], cur.extras["sleep"]), (4, 7, 60));
        let mut new = cur.clone();
        new.active_stage = 3;
        new.rate_idx = 5;
        new.extras.insert("lod".into(), 20);
        new.extras.insert("sleep".into(), 120);
        new.debounce_ms = 5;
        new.dpi[2] = 30000;
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!((m.active, m.rate, m.lod, m.sleep, m.timings[0], m.stages[2]), (3, 32, 2, 120, 5, (30000, 30000)));
    }

    #[test]
    fn identify_picks_the_caps_of_the_id() {
        let m = Arc::new(Mutex::new(mouse(false)));
        let mut s = sim(&m);
        let mut p = GWolves::default();
        let id = p.identify(&mut s, VID, 0x2717, "", true).unwrap();
        assert!(!id.cable && id.caps.rates_hz.contains(&4000) && id.caps.battery && id.model == "G-Wolves HTX Mini");
        let id = p.identify(&mut s, VID, 0x2708, "", true).unwrap();
        assert!(id.cable && !id.caps.battery && id.caps.rates_hz == RATES_1K);
        let id = p.identify(&mut s, VID, 0x5803, "", true).unwrap(); // 1K ACE receiver
        assert_eq!(id.caps.rates_hz, RATES_1K);
        let id = p.identify(&mut s, VID, 0x3517, "", true).unwrap(); // Fenrir: 0.7 mm step
        assert!(id.caps.extras[0].options.len() == 3);
        assert!(p.identify(&mut s, VID, 0x9999, "", false).is_none());
        for c in [&CAPS, &C_1K_2_CABLE, &C_1K_3, &C_1K_3_CABLE, &C_4K_2, &C_4K_3, &C_NEW, &C_NEW_CABLE] {
            assert!(!c.verified && c.settings && c.rates_hz.iter().all(|&r| r < 8000) && !c.onboard.save_permanent);
            assert!(c.onboard.lighting.is_none() && !c.buttons && !c.macros);
        }
        assert_eq!(IDS.len(), PRODUCTS.len());
        assert_eq!(p.battery(&mut s).map(|b| b.percent), Some(Some(83)));
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        for p in [PRODUCTS.iter().find(|p| p.new), PRODUCTS.iter().find(|p| !p.new)].map(Option::unwrap) {
            let _m = sim(&Arc::new(Mutex::new(mouse(p.new)))).plug(VID, p.pid, crate::replay::col(0xFF01, 1, 0, 0, 65));
            let (was, now) = crate::replay::whole_app(|s| s.dpi[0] = 900);
            assert_eq!((was.settings.unwrap().dpi[0], was.unknown_model), (800, false), "{:04X}", p.pid);
            assert_eq!(now.settings.unwrap().dpi[0], 900, "{:04X}", p.pid);
        }
    }
}
