// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/lamzu/atlantis.ts, src/drivers/lamzu-atlantis/hid.ts, src/scyrox/index.ts, src/drivers/scyrox/hid.ts, src/zaopin/index.ts, src/drivers/gravastar/{hid,products}.ts, src/pulsar/index.ts, src/drivers/pulsar/{pulsar-hid,model-names}.ts, src/teevolution/index.ts, src/drivers/teevolution/hid.ts, src/vgn/index.ts, src/drivers/vgn/hid.ts
//! The Compx "report 8" flash mice OpenMouse drives that no other Wispmouse file claims: Lamzu Atlantis, Scyrox, Zaopin,
//! GravaStar, Pulsar (report-8 receivers and Pulsar-vendor flash mice), Teevolution and the VGN Dragonfly F2.
//! Settings are fields in a flash image; each field carries a checksum byte. See docs/compx-openmouse-protocol.md.
//!
//! Wispmouse sends only: the identity handshake (0x01), host-control enter/leave (0x03, Pulsar family only), battery
//! (0x04), firmware (0x12), flash reads (0x08) and flash writes (0x07) of polling, stage count, active stage, lift-off,
//! DPI stages, debounce, motion sync, angle snapping, ripple, performance mode and sleep. Never factory reset (0x09),
//! pairing, dongle LEDs, profile select, button records or 8000 Hz.

use std::collections::BTreeMap;

use super::budget::{self, gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::compx::DEB_KEEP;
use super::{Caps, DpiRange, Extra, Onboard};
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x3554;
pub const VID_PULSAR: u16 = 0x3710;
const PAGE: u16 = 0xFF02;
const REPORT: u8 = 0x08;
const LEN: usize = 16;
const CHUNK: usize = 10;

const HANDSHAKE: u8 = 0x01;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const WRITE: u8 = 0x07;
const READ: u8 = 0x08;
const VERSION: u8 = 0x12;
/// Opaque key bytes of the handshake; the mouse answers CID / MID / type whatever they are.
const KEY: [u8; 4] = [0x4F, 0x4D, 0x53, 0x01];

const F_RATE: u16 = 0;
const F_COUNT: u16 = 2;
const F_ACTIVE: u16 = 4;
const F_LOD: u16 = 10;
const F_DPI: u16 = 12;
const F_DEBOUNCE: u16 = 169;
const F_MOTION: u16 = 171;
const F_SLEEP: u16 = 173;
const F_ANGLE: u16 = 175;
const F_RIPPLE: u16 = 177;
const F_PERF: u16 = 181;
const F_SLEEP2: u16 = 183;
const F_END: u16 = 186;
/// 3955-sensor firmware keeps its six-byte stage records here.
const F_3955: u16 = 6912;

const CID_ZAOPIN: u8 = 7;
const CID_LAMZU: u8 = 0x0B;
const CID_TEEVOLUTION: u8 = 14;
const CID_GRAVASTAR: u8 = 18;
const CID_SCYROX: u8 = 0x3E;

// ---------- frames ----------

fn frame(cmd: u8, addr: u16, len: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[0] = cmd;
    p[2..4].copy_from_slice(&addr.to_be_bytes());
    p[4] = len;
    p[5..5 + data.len()].copy_from_slice(data);
    p[LEN - 1] = checksum(&p[..LEN - 1]);
    p
}

fn checksum(body: &[u8]) -> u8 {
    0x55u8.wrapping_sub(body.iter().fold(REPORT, |a, &b| a.wrapping_add(b)))
}

fn sealed(field: &[u8]) -> bool {
    field.iter().fold(0u8, |a, &b| a.wrapping_add(b)) == 0x55
}

/// `values` followed by the byte that makes the field sum to 0x55.
fn seal(values: &[u8]) -> Vec<u8> {
    let mut v = values.to_vec();
    v.push(0x55u8.wrapping_sub(values.iter().fold(0u8, |a, &b| a.wrapping_add(b))));
    v
}

/// Which flash writes may leave the app: address, then the value rules of that field.
fn write_ok(addr: u16, d: &[u8], max_stages: u8) -> bool {
    if !sealed(d) {
        return false;
    }
    let byte = |ok: fn(u8) -> bool| d.len() == 2 && ok(d[0]);
    match addr {
        F_RATE => byte(|v| matches!(v, 0x08 | 0x04 | 0x02 | 0x01 | 0x10 | 0x20)),
        F_COUNT => d.len() == 2 && (1..=max_stages).contains(&d[0]),
        F_ACTIVE => d.len() == 2 && d[0] < max_stages,
        F_LOD => byte(|v| (1..=5).contains(&v)),
        F_DEBOUNCE => byte(|v| v <= 30),
        F_MOTION | F_ANGLE | F_RIPPLE | F_PERF => byte(|v| v <= 1),
        F_SLEEP | F_SLEEP2 => byte(|v| (1..=180).contains(&v)),
        a if (F_DPI..F_DPI + 32).contains(&a) => (a - F_DPI) % 4 == 0 && d.len() == 4,
        a if (F_3955..F_3955 + 48).contains(&a) => (a - F_3955) % 6 == 0 && d.len() == 6,
        _ => false,
    }
}

fn allowed(x: &Xfer) -> bool {
    allowed_n::<8>(x)
}

/// The whitelist of a brand whose mice have at most `MAX` DPI stages.
fn allowed_n<const MAX: u8>(x: &Xfer) -> bool {
    let Xfer::Output(REPORT, d) = x else { return false };
    if d.len() != LEN || d[LEN - 1] != checksum(&d[..LEN - 1]) || d[1] != 0 {
        return false;
    }
    let addr = u16::from_be_bytes([d[2], d[3]]);
    let len = d[4] as usize;
    let zero = |from: usize| d[from..LEN - 1].iter().all(|&b| b == 0);
    match d[0] {
        HANDSHAKE => addr == 0 && len == 8 && d[5..9] == KEY && zero(9),
        ONLINE => addr == 0 && len == 0 && d[5] <= 1 && zero(6),
        BATTERY | VERSION => addr == 0 && len == 0 && zero(5),
        READ => {
            let end = addr as usize + len;
            (1..=CHUNK).contains(&len) && zero(5) && (end <= F_END as usize || (addr >= F_3955 && end <= F_3955 as usize + 48))
        }
        WRITE => (1..=CHUNK).contains(&len) && zero(5 + len) && write_ok(addr, &d[5..5 + len], MAX),
        _ => false,
    }
}

/// Sends a request and waits for its reply. Flash replies echo the address, so a late reply to an earlier request is
/// not taken for this one. Returns the 16-byte body.
fn ask(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    let (cmd, addr) = (req[0], [req[2], req[3]]);
    let flash = cmd == READ || cmd == WRITE;
    let x = Xfer::Output(REPORT, req);
    let mut last = String::new();
    for _ in 0..3 {
        l.drain()?;
        l.send(&x)?;
        let got = wait_for(l, 600, |r| {
            r.len() > LEN && r[0] == REPORT && r[1] == cmd && r[LEN] == checksum(&r[1..LEN]) && (!flash || r[3..5] == addr)
        });
        match got {
            Ok(r) if r[2] != 0 => return Err(format!("mouse menolak perintah 0x{cmd:02X} (status {})", r[2])),
            Ok(r) => return Ok(r[1..=LEN].to_vec()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn read_flash(l: &mut dyn Link, addr: u16, len: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let n = (len - out.len()).min(CHUNK);
        let r = ask(l, frame(READ, addr + out.len() as u16, n as u8, &[]))?;
        out.extend_from_slice(&r[5..5 + n]);
    }
    Ok(out)
}

fn write_flash(l: &mut dyn Link, addr: u16, data: &[u8]) -> Result<(), String> {
    ask(l, frame(WRITE, addr, data.len() as u8, data)).map(|_| ())
}

/// Pulsar's host-control mode: `on` also tells whether the mouse is awake.
fn online(l: &mut dyn Link, on: bool) -> Result<(), String> {
    for _ in 0..20 {
        let r = ask(l, frame(ONLINE, 0, 0, &[on as u8]))?;
        if r[9] != 1 {
            return if on && r[5] != 1 { Err("mouse tidur atau di luar jangkauan, gerakkan lalu coba lagi".into()) } else { Ok(()) };
        }
        gap(10);
    }
    Err("receiver sibuk".into())
}

/// (CID, MID, type) of the mouse; None when it does not answer or names none.
fn handshake(l: &mut dyn Link) -> Option<(u8, u8, u8)> {
    let r = ask(l, frame(HANDSHAKE, 0, 8, &KEY)).ok()?;
    (r[9] != 0).then_some((r[9], r[10], r[11]))
}

/// The polling ceiling the handshake's type names (8000 Hz exists but is never offered).
fn type_max_hz(t: u8) -> u16 {
    match t {
        1 | 3 | 5 => 4000,
        4 => 2000,
        _ => 1000,
    }
}

// ---------- DPI records ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Enc {
    /// 50 DPI per step, 30100 and up doubled (flag 0x11).
    #[default]
    Fifty,
    /// Pulsar-vendor mice: 10 per step up to 10000, then 50, then 100.
    Pulsar,
    /// Six-byte records of the 3955 sensor.
    S3955,
}

impl Enc {
    fn at(self, stage: usize) -> (u16, usize) {
        match self {
            Enc::S3955 => (F_3955 + 6 * stage as u16, 6),
            _ => (F_DPI + 4 * stage as u16, 4),
        }
    }

    /// X of the stage; None = the record's checksum is wrong.
    fn decode(self, d: &[u8]) -> Option<u16> {
        if !sealed(d) {
            return None;
        }
        let mult = |f: u8| (if f & 1 != 0 { 2u32 } else { 1 }) * (if f & 2 != 0 { 2 } else { 1 });
        let v = match self {
            Enc::Fifty => (d[0] as u32 + (((d[2] >> 2) & 3) as u32 * 256) + 1) * 50 * mult(d[2]),
            Enc::Pulsar => {
                let mut v = (d[0] as u32 + (((d[2] >> 2) & 3) as u32 * 256) + 1) * 10;
                if d[2] & 2 != 0 {
                    v = v * 5 + 10000;
                }
                if d[2] & 1 != 0 {
                    v *= 2;
                }
                v
            }
            Enc::S3955 => ((((d[4] >> 2) & 3) as u32 * 65536) + d[1] as u32 * 256 + d[0] as u32 + 1) * mult(d[4]),
        };
        u16::try_from(v).ok()
    }

    fn encode(self, dpi: u16) -> Vec<u8> {
        match self {
            Enc::Fifty => {
                let ex = if dpi >= 30100 { 0x11u8 } else { 0 };
                let raw = (if ex == 0 { dpi } else { dpi / 2 }) / 50 - 1;
                let hi = (raw >> 8) as u8;
                seal(&[raw as u8, raw as u8, (hi << 2) | (hi << 6) | ex])
            }
            Enc::Pulsar => {
                let (raw, ex) = if dpi >= 30100 {
                    ((dpi / 2 - 10050) / 50, 0x33u8)
                } else if dpi >= 10050 {
                    ((dpi - 10050) / 50, 0x22)
                } else {
                    (dpi / 10 - 1, 0)
                };
                let hi = (raw >> 8) as u8;
                seal(&[raw as u8, raw as u8, (hi << 2) | (hi << 6) | ex])
            }
            Enc::S3955 => {
                let ex = if dpi >= 42002 { 0x11u8 } else { 0 };
                let v = (if ex == 0 { dpi } else { dpi / 2 }) - 1;
                let [lo, hi] = v.to_le_bytes();
                seal(&[lo, hi, lo, hi, ex])
            }
        }
    }
}

// ---------- caps ----------

const RATES_1K: &[u16] = &[125, 250, 500, 1000];
const RATES_2K: &[u16] = &[125, 250, 500, 1000, 2000];
const RATES_4K: &[u16] = &[125, 250, 500, 1000, 2000, 4000];

fn rates_of(max: u16) -> &'static [u16] {
    match max {
        4000.. => RATES_4K,
        2000.. => RATES_2K,
        _ => RATES_1K,
    }
}

const fn r(min: u16, max: u16, step: u16) -> DpiRange {
    DpiRange { min, max, step }
}
const D_26K: &[DpiRange] = &[r(50, 26000, 50)];
const D_30K: &[DpiRange] = &[r(50, 30000, 50)];
const D_32K: &[DpiRange] = &[r(50, 30000, 50), r(30100, 32000, 100)];
const D_42K: &[DpiRange] = &[r(50, 30000, 50), r(30100, 42000, 100)];
const D_50K: &[DpiRange] = &[r(50, 42000, 50), r(42100, 50000, 100)];
const D_PULSAR: &[DpiRange] = &[r(10, 10000, 10), r(10050, 30000, 50), r(30100, 32000, 100)];

const ON_OFF: &[(u16, &str)] = &[(0, "Mati"), (1, "Nyala")];
/// Lift-off byte of the sensors with two heights, with three, and Scyrox V8S's five.
const LOD_2: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(1, "1 mm"), (2, "2 mm")] };
const LOD_3: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(3, "0.7 mm"), (1, "1 mm"), (2, "2 mm")] };
const LOD_5: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(1, "0.7 mm"), (2, "0.9 mm"), (3, "1.2 mm"), (4, "1.4 mm"), (5, "1.6 mm")] };
const MOTION: Extra = Extra { key: "motion_sync", label: "Motion sync", options: ON_OFF };
const ANGLE: Extra = Extra { key: "angle_snap", label: "Angle snapping", options: ON_OFF };
const RIPPLE: Extra = Extra { key: "ripple", label: "Ripple control", options: ON_OFF };
const PERF: Extra = Extra { key: "performance", label: "Mode performa", options: ON_OFF };
/// Sleep byte in units of 10 seconds.
const SLEEP_LAMZU: Extra = Extra { key: "sleep", label: "Waktu tidur", options: &[(1, "10 detik"), (3, "30 detik"), (6, "1 menit"), (30, "5 menit"), (60, "10 menit"), (180, "30 menit")] };
const SLEEP_PULSAR: Extra = Extra { key: "sleep", label: "Waktu tidur", options: &[(1, "10 detik"), (3, "30 detik"), (6, "1 menit"), (12, "2 menit"), (30, "5 menit"), (60, "10 menit"), (180, "30 menit")] };
const SLEEP_GRAVA: Extra = Extra { key: "sleep", label: "Waktu tidur", options: &[(1, "10 detik"), (3, "30 detik"), (6, "1 menit"), (12, "2 menit"), (18, "3 menit"), (30, "5 menit"), (60, "10 menit"), (90, "15 menit")] };

const X_LAMZU: &[Extra] = &[LOD_2, MOTION, ANGLE, RIPPLE, PERF, SLEEP_LAMZU];
const X_V8S: &[Extra] = &[LOD_5, MOTION, ANGLE, RIPPLE, PERF, SLEEP_LAMZU];
const X_V8: &[Extra] = &[LOD_3, MOTION, ANGLE, RIPPLE, PERF, SLEEP_LAMZU];
const X_V8_UNNAMED: &[Extra] = &[MOTION, ANGLE, RIPPLE, PERF, SLEEP_LAMZU];
const X_ZAOPIN_3395: &[Extra] = &[LOD_2, MOTION, ANGLE, RIPPLE];
const X_ZAOPIN_3950: &[Extra] = &[LOD_3, MOTION, ANGLE, RIPPLE];
const X_GRAVA_3395: &[Extra] = &[LOD_2, MOTION, ANGLE, RIPPLE, PERF, SLEEP_GRAVA];
const X_GRAVA_3950: &[Extra] = &[LOD_3, MOTION, ANGLE, RIPPLE, PERF, SLEEP_GRAVA];
const X_NORDIC: &[Extra] = &[LOD_2, MOTION, ANGLE, RIPPLE, PERF, SLEEP_PULSAR];
const X_STOPS3: &[Extra] = &[LOD_3, MOTION, ANGLE, RIPPLE, PERF, SLEEP_PULSAR];
const X_BASIC: &[Extra] = &[LOD_3];

/// What tells one kind of mouse from another once identified.
#[derive(Clone, Copy, Debug, Default)]
struct Kind {
    enc: Enc,
    dpi: &'static [DpiRange],
    max_hz: u16,
    debounce: u8,
    extras: &'static [Extra],
    /// The stage count may be written (else it stays as the mouse has it).
    count: bool,
    /// Most DPI stages the model has.
    stages: u8,
    /// DPI is shown but never written (a model that is not listed).
    dpi_readonly: bool,
    /// Flash is read and written inside Pulsar's host-control mode.
    host: bool,
    /// Sleep lives at 173 and is copied to 183 (Pulsar, Scyrox), at 183 alone (Pulsar Nordic), or at 173 alone.
    sleep: Sleep,
    /// Rate bytes of Lamzu's wired family: nothing above 1000 Hz (0x10 also reads as 1000).
    wired_rates: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Sleep {
    #[default]
    One,
    Both,
    Second,
}

const fn kind(enc: Enc, dpi: &'static [DpiRange], max_hz: u16, debounce: u8, extras: &'static [Extra]) -> Kind {
    Kind { enc, dpi, max_hz, debounce, extras, count: false, stages: 8, dpi_readonly: false, host: false, sleep: Sleep::One, wired_rates: false }
}

const fn upto(mut k: Kind, stages: u8) -> Kind {
    k.stages = stages;
    k
}

const fn fixed_dpi(mut k: Kind) -> Kind {
    k.dpi_readonly = true;
    k
}

const fn make_caps(id: &'static str, name: &'static str, models: &'static [&'static str], k: Kind, rates: &'static [u16], ids: &'static [(u16, u16)]) -> Caps {
    let mut onboard = Onboard { ..super::NO_ONBOARD };
    onboard.stages_editable = k.count;
    onboard.dpi_readonly = k.dpi_readonly;
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: k.dpi[0].min,
        dpi_max: k.dpi[k.dpi.len() - 1].max,
        dpi_step: k.dpi[0].step,
        rates_hz: rates,
        debounce_max: k.debounce,
        debounce_opts: &[],
        dpi_ranges: k.dpi,
        max_stages: k.stages,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: k.extras,
        reset: false,
        onboard,
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: ids,
    }
}

/// One `&'static Caps` per (kind, polling ceiling) that was asked for; the kinds are few and fixed.
fn leak_caps(base: &'static Caps, k: Kind) -> &'static Caps {
    use std::sync::Mutex;
    static MADE: Mutex<Vec<&'static Caps>> = Mutex::new(Vec::new());
    let c = make_caps(base.id, base.name, base.models, k, rates_of(k.max_hz), base.usb_ids);
    let same = |a: &&'static Caps| {
        a.id == c.id && a.rates_hz == c.rates_hz && a.dpi_ranges == c.dpi_ranges && a.extras == c.extras
            && a.debounce_max == c.debounce_max && a.onboard.stages_editable == c.onboard.stages_editable
            && a.max_stages == c.max_stages && a.onboard.dpi_readonly == c.onboard.dpi_readonly
    };
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(a) = made.iter().copied().find(same) {
        return a;
    }
    let a: &'static Caps = Box::leak(Box::new(c));
    made.push(a);
    a
}

// ---------- brands ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brand {
    Lamzu,
    Scyrox,
    Zaopin,
    GravaStar,
    Pulsar,
    Teevolution,
    Vgn,
}

const IDS_LAMZU: &[(u16, u16)] = &[(VID, 0xF50F), (VID, 0xF50D), (VID, 0xF510)];
const IDS_SCYROX: &[(u16, u16)] = &[(VID, 0xF515), (VID, 0xF517), (VID, 0xF5F6), (VID, 0xF5F7)];
const IDS_ZAOPIN: &[(u16, u16)] = &[(VID, 0xF524), (VID, 0xF526), (VID, 0xF527)];
const IDS_GRAVA: &[(u16, u16)] = &[(VID, 0xF54B), (VID, 0xF575), (VID, 0xF548), (VID, 0xF577), (VID, 0xF576), (VID, 0xF549)];
const IDS_PULSAR: &[(u16, u16)] = &[(VID, 0xF507), (VID, 0xF508), (VID, 0xF509)];
const IDS_TEE: &[(u16, u16)] = &[(VID, 0xF520), (VID, 0xF523), (VID, 0xF5BB), (VID, 0xF522)];
const IDS_VGN: &[(u16, u16)] = &[(VID, 0xFB56), (VID, 0xFB57)];

static C_LAMZU: Caps = make_caps("lamzu-atlantis", "Lamzu Atlantis", &["Lamzu Atlantis OG V2", "Lamzu Atlantis Mini", "Lamzu Thorn", "Lamzu Maya", "Lamzu Paro"], kind(Enc::Fifty, D_26K, 1000, 15, X_LAMZU), RATES_4K, IDS_LAMZU);
static C_SCYROX: Caps = make_caps("scyrox", "Scyrox", &["Scyrox V8", "Scyrox V8S", "Scyrox V6"], upto(kind(Enc::Fifty, D_30K, 1000, 15, X_V8_UNNAMED), 5), RATES_4K, IDS_SCYROX);
static C_ZAOPIN: Caps = make_caps("zaopin", "Zaopin", &["Zaopin Z1 PRO", "Zaopin Z2", "Zaopin Z2 mini", "Zaopin Z1 PRO MAX", "Zaopin Z2 MAX", "Zaopin Z2 mini MAX"], kind(Enc::Fifty, D_26K, 1000, 20, X_ZAOPIN_3395), RATES_4K, IDS_ZAOPIN);
static C_GRAVA: Caps = make_caps("gravastar", "GravaStar", &["GravaStar Mercury (Compx)"], kind(Enc::Fifty, D_26K, 1000, 15, X_GRAVA_3395), RATES_4K, IDS_GRAVA);
static C_PULSAR: Caps = make_caps("pulsar-compx", "Pulsar", &["Pulsar Xlite", "Pulsar X2", "Pulsar X2A", "Pulsar X2V2", "Pulsar X2H", "Pulsar X2 CrazyLight"], kind(Enc::Fifty, D_26K, 1000, 15, X_NORDIC), RATES_4K, IDS_PULSAR);
static C_TEE: Caps = make_caps("teevolution", "Teevolution", &["Teevolution Terra Pro"], upto(kind(Enc::Fifty, D_42K, 1000, 20, X_STOPS3), 4), RATES_4K, IDS_TEE);
static C_VGN: Caps = make_caps("vgn-f2", "VGN Dragonfly", &["VGN Dragonfly F2 Master+"], kind(Enc::Fifty, D_26K, 4000, 30, X_STOPS3), RATES_4K, IDS_VGN);
/// A Pulsar-vendor flash mouse (any product id on 0x3710 that answers the handshake): basic settings only.
static C_PULSAR_BASIC: Caps = make_caps("pulsar-flash", "Pulsar (model belum dikenal)", &[], fixed_dpi(kind(Enc::Pulsar, D_PULSAR, 1000, 15, X_BASIC)), RATES_4K, &[]);

const fn spec(brand: &'static str, caps: &'static Caps) -> Spec {
    Spec { brand, pages: &[(VID, PAGE, Some(2))], caps, basic: None, family: &[], allowed, shared: false, reply: None, rx_feature: &[], path_ok: budget::any_path }
}

static S_LAMZU: Spec = spec("Lamzu", &C_LAMZU);
static S_SCYROX: Spec = Spec { allowed: allowed_n::<5>, ..spec("Scyrox", &C_SCYROX) };
static S_ZAOPIN: Spec = spec("Zaopin", &C_ZAOPIN);
static S_GRAVA: Spec = spec("GravaStar", &C_GRAVA);
static S_TEE: Spec = Spec { allowed: allowed_n::<4>, ..spec("Teevolution", &C_TEE) };
static S_VGN: Spec = spec("VGN", &C_VGN);
static S_PULSAR: Spec = Spec {
    pages: &[(VID, PAGE, Some(2)), (VID_PULSAR, PAGE, None)],
    basic: Some(&C_PULSAR_BASIC),
    family: &[(VID_PULSAR, PAGE)],
    ..spec("Pulsar", &C_PULSAR)
};

pub struct Compx {
    brand: Option<Brand>,
    kind: Kind,
}

/// One engine per brand, in registration order.
pub fn driver(brand: Brand) -> Engine<Compx> {
    Engine::new(Compx { brand: Some(brand), kind: Kind::default() })
}

fn zaopin_model(mid: u8) -> Option<(&'static str, bool)> {
    Some(match mid {
        1 => ("Zaopin Z1 PRO", false),
        2 | 11 => ("Zaopin Z2", false),
        3 => ("Zaopin Z2 mini", false),
        4 => ("Zaopin Z1 PRO MAX", true),
        5 => ("Zaopin Z2 MAX", true),
        6 => ("Zaopin Z2 mini MAX", true),
        _ => return None,
    })
}

fn zaopin_kind(mid: u8, t: u8) -> Option<(String, Kind)> {
    let (name, big) = zaopin_model(mid)?;
    let (dpi, x) = if big { (D_30K, X_ZAOPIN_3950) } else { (D_26K, X_ZAOPIN_3395) };
    let mut k = kind(Enc::Fifty, dpi, type_max_hz(t), 20, x);
    k.count = true;
    Some((name.into(), k))
}

fn lamzu_model(mid: u8) -> Option<&'static str> {
    Some(match mid {
        1 => "Atlantis OG V2",
        2 => "Atlantis Mini",
        3 => "Thorn",
        4 => "Maya",
        5 => "Paro",
        9 => "Atlantis Nordic-R'lyeh",
        _ => return None,
    })
}

const NORDIC: [&str; 21] = [
    "Xlite Wireless", "Xlite Mini Wireless", "X2 Mini Wireless", "X2 Wireless", "X2 Mini Bruce Lee", "X2 Bruce Lee",
    "Xlite V3", "X2A Wireless", "X2A Mini Wireless", "X2V2 Wireless", "X2V2 Mini Wireless", "X2H Wireless",
    "X2H Mini Wireless", "Xlite V3 Mini", "Xlite V3 Large", "Xlite V3 Custom Optical", "Xlite V3 Custom Mech",
    "X2 Custom Optical", "X2 Custom Mech", "X2 Custom Optical", "X2 Custom Mech",
];

impl Compx {
    fn brand(&self) -> Brand {
        self.brand.unwrap_or(Brand::Lamzu)
    }

    /// Model name and kind of the mouse on `vid:pid`, from its handshake (when it gave one). None = not ours.
    fn choose(&self, vid: u16, pid: u16, name: &str, hs: Option<(u8, u8, u8)>) -> Option<(String, Kind)> {
        let cid = hs.map(|h| h.0);
        match self.brand() {
            Brand::Lamzu => {
                if !matches!(cid, None | Some(CID_LAMZU)) {
                    return None;
                }
                let four_k = pid == 0xF510;
                let mut k = kind(Enc::Fifty, D_26K, if four_k { 4000 } else { 1000 }, 15, X_LAMZU);
                (k.count, k.wired_rates) = (true, !four_k);
                let named = hs.and_then(|h| lamzu_model(h.1)).map(|m| format!("Lamzu {m}"));
                let cable = (!name.is_empty() && pid == 0xF50F).then(|| name.to_string());
                Some((named.or(cable).unwrap_or_else(|| "Lamzu Atlantis".into()), k))
            }
            Brand::Zaopin => {
                let (c, mid, t) = hs?;
                if c != CID_ZAOPIN {
                    return None;
                }
                zaopin_kind(mid, t)
            }
            Brand::Scyrox => {
                if !matches!(cid, None | Some(CID_SCYROX)) {
                    return None;
                }
                let dongle = matches!(pid, 0xF517 | 0xF5F7);
                let (label, mut k) = if matches!(pid, 0xF515 | 0xF517) {
                    // the same ids are Vortex's Ignix Xtreme: only a mouse that names itself Scyrox is taken
                    cid?;
                    ("Scyrox V8S".to_string(), kind(Enc::S3955, D_50K, 4000, 15, X_V8S))
                } else {
                    // type 3 is a cable that takes more than 1000 Hz (Scyrox's own type table)
                    let max = if dongle || hs.is_some_and(|h| h.2 == 3) { 4000 } else { 1000 };
                    // V8 and V6 share the ids; the lift-off table and the long debounce only once the mouse is named
                    match hs.map(|h| h.1) {
                        Some(mid) => (format!("Scyrox V8/V6 (MID {mid})"), kind(Enc::Fifty, D_30K, max, 30, X_V8)),
                        None => ("Scyrox V8".to_string(), kind(Enc::Fifty, D_30K, max, 15, X_V8_UNNAMED)),
                    }
                };
                (k.count, k.sleep, k.stages) = (true, Sleep::Both, 5);
                Some((label, k))
            }
            Brand::GravaStar => {
                let (c, mid, t) = hs?;
                if c != CID_GRAVASTAR || !(1..=5).contains(&mid) {
                    return None;
                }
                let (dpi, x) = if mid >= 3 { (D_32K, X_GRAVA_3950) } else { (D_26K, X_GRAVA_3395) };
                let mut k = kind(Enc::Fifty, dpi, type_max_hz(t), 15, x);
                k.host = true;
                Some((if name.is_empty() { "GravaStar Mouse".into() } else { name.into() }, k))
            }
            Brand::Teevolution => {
                let (c, mid, t) = hs?;
                // MID 1 is Fantech's Teevolution Helios II Pro, which fantech.rs drives
                // Fantech sells on the same ids and CID under its own name (OpenMouse isFantechCompxReceiver)
                let shared = matches!(pid, 0xF520 | 0xF523);
                if c != CID_TEEVOLUTION || (shared && (mid == 1 || name.to_ascii_lowercase().starts_with("fantech"))) {
                    return None;
                }
                let mut k = kind(Enc::Fifty, D_42K, type_max_hz(t), 20, X_STOPS3);
                (k.host, k.count, k.stages) = (true, true, 4);
                Some(("Teevolution Terra Pro".into(), k))
            }
            Brand::Vgn => {
                let k = kind(Enc::Fifty, D_26K, 4000, 30, X_STOPS3);
                Some(("VGN Dragonfly F2 Master+".into(), k))
            }
            Brand::Pulsar => {
                let (c, mid, t) = hs?;
                if vid == VID_PULSAR {
                    let mut k = kind(Enc::Pulsar, D_PULSAR, type_max_hz(t), 15, X_BASIC);
                    (k.host, k.dpi_readonly) = (true, true);
                    return Some((format!("Pulsar (CID {c:02X} MID {mid:02X})"), k));
                }
                if c != 6 {
                    return None;
                }
                let mut k = kind(Enc::Fifty, D_26K, type_max_hz(t), 15, X_NORDIC);
                (k.host, k.sleep) = (true, Sleep::Second);
                let model = NORDIC.get((mid as usize).wrapping_sub(1)).map_or("Mouse", |m| *m);
                Some((format!("Pulsar {model}"), k))
            }
        }
    }

    fn rate_code(&self, hz: u16) -> u8 {
        match hz {
            125 => 0x08,
            250 => 0x04,
            500 => 0x02,
            1000 => 0x01,
            2000 => 0x10,
            _ => 0x20,
        }
    }

    fn rate_hz(&self, code: u8) -> Option<u16> {
        match code {
            0x08 => Some(125),
            0x04 => Some(250),
            0x02 => Some(500),
            0x01 => Some(1000),
            // the byte the 4K receiver left behind: the cable runs 1000 Hz
            0x10 | 0x20 | 0x40 if self.kind.wired_rates => Some(1000),
            0x10 => Some(2000),
            0x20 => Some(4000),
            _ => None,
        }
    }

    /// `f` inside host-control mode where the family needs it; the mode is left whatever `f` returns.
    fn session<T>(&self, l: &mut dyn Link, f: impl FnOnce(&mut dyn Link) -> Result<T, String>) -> Result<T, String> {
        if !self.kind.host {
            return f(l);
        }
        let r = online(l, true).and_then(|()| f(l));
        let _ = online(l, false);
        r
    }

    fn extra_address(&self, key: &str) -> Option<u16> {
        Some(match key {
            "lod" => F_LOD,
            "motion_sync" => F_MOTION,
            "angle_snap" => F_ANGLE,
            "ripple" => F_RIPPLE,
            "performance" => F_PERF,
            "sleep" if self.kind.sleep == Sleep::Second => F_SLEEP2,
            "sleep" => F_SLEEP,
            _ => return None,
        })
    }

    fn read_settings(&self, l: &mut dyn Link, caps_rates: &[u16]) -> Result<Settings, String> {
        let head = read_flash(l, 0, 12)?;
        let field = |v: &[u8], at: usize| sealed(&v[at..at + 2]).then(|| v[at]);
        let count = match field(&head, F_COUNT as usize) {
            Some(n @ 1..=8) => n.min(self.kind.stages),
            _ if self.kind.count => return Err("jumlah stage DPI mouse tidak terbaca".into()),
            _ => 4,
        };
        let active = field(&head, F_ACTIVE as usize).ok_or("stage aktif mouse tidak terbaca")?.min(count - 1);
        let mut dpi = [0u16; STAGES];
        for (i, d) in dpi.iter_mut().enumerate().take(count as usize) {
            let (addr, len) = self.kind.enc.at(i);
            let rec = read_flash(l, addr, len)?;
            *d = self.kind.enc.decode(&rec).ok_or_else(|| format!("DPI stage {} dari mouse rusak", i + 1))?;
        }
        let tail = read_flash(l, F_DEBOUNCE, (F_END - F_DEBOUNCE) as usize)?;
        let tail_at = |addr: u16| field(&tail, (addr - F_DEBOUNCE) as usize);
        let mut extras = BTreeMap::new();
        for x in self.kind.extras {
            let Some(addr) = self.extra_address(x.key) else { continue };
            let v = if addr == F_LOD { field(&head, F_LOD as usize) } else { tail_at(addr) };
            // a field the firmware does not seal, or a value the window has no name for, is left alone
            if let Some(v) = v.filter(|&v| x.options.iter().any(|o| o.0 == v as u16)) {
                extras.insert(x.key.to_string(), v as u16);
            }
        }
        let hz = field(&head, F_RATE as usize).and_then(|c| self.rate_hz(c));
        let rate_idx = hz.and_then(|h| caps_rates.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1);
        Ok(Settings {
            rate_idx,
            dpi_count: count,
            active_stage: active + 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: tail_at(F_DEBOUNCE).unwrap_or(DEB_KEEP),
            extras,
        })
    }

    fn write_settings(&self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let n = new.dpi_count as usize;
        if self.kind.dpi_readonly && (new.dpi_count != cur.dpi_count || new.dpi[..n] != cur.dpi[..n]) {
            return Err("DPI model ini hanya bisa dibaca".into());
        }
        if new.dpi_count != cur.dpi_count && new.dpi_count > self.kind.stages {
            return Err(format!("mouse ini paling banyak {} stage DPI", self.kind.stages));
        }
        if new.dpi_count != cur.dpi_count {
            if !self.kind.count {
                return Err("jumlah stage DPI tidak bisa diubah di mouse ini".into());
            }
            write_flash(l, F_COUNT, &seal(&[new.dpi_count]))?;
        }
        for i in 0..new.dpi_count as usize {
            if i >= cur.dpi_count as usize || new.dpi[i] != cur.dpi[i] {
                // a stage that was hidden may already hold the value
                if i >= cur.dpi_count as usize && new.dpi[i] == 0 {
                    continue;
                }
                write_flash(l, self.kind.enc.at(i).0, &self.kind.enc.encode(new.dpi[i]))?;
            }
        }
        if new.active_stage != cur.active_stage {
            write_flash(l, F_ACTIVE, &seal(&[new.active_stage - 1]))?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = *rates_of(self.kind.max_hz).get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            write_flash(l, F_RATE, &seal(&[self.rate_code(hz)]))?;
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            write_flash(l, F_DEBOUNCE, &seal(&[new.debounce_ms]))?;
        }
        for (k, &v) in &new.extras {
            if cur.extras.get(k) == Some(&v) {
                continue;
            }
            let Some(addr) = self.extra_address(k) else { continue };
            write_flash(l, addr, &seal(&[v as u8]))?;
            if k == "sleep" && self.kind.sleep == Sleep::Both {
                write_flash(l, F_SLEEP2, &seal(&[v as u8]))?;
            }
        }
        Ok(())
    }
}

impl Proto for Compx {
    fn spec(&self) -> &'static Spec {
        match self.brand() {
            Brand::Lamzu => &S_LAMZU,
            Brand::Scyrox => &S_SCYROX,
            Brand::Zaopin => &S_ZAOPIN,
            Brand::GravaStar => &S_GRAVA,
            Brand::Pulsar => &S_PULSAR,
            Brand::Teevolution => &S_TEE,
            Brand::Vgn => &S_VGN,
        }
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        let spec = self.spec();
        if !listed && !(self.brand() == Brand::Pulsar && vid == VID_PULSAR) {
            return None;
        }
        // VGN's own software never sends the handshake to these mice
        let hs = if self.brand() == Brand::Vgn { None } else { handshake(l) };
        let (model, k) = self.choose(vid, pid, name, hs)?;
        self.kind = k;
        // read only: the mouse must answer a flash read with a sealed field before anything else is done with it
        let probe = self.session(l, |l| read_flash(l, F_RATE, 2)).ok()?;
        if !sealed(&probe) {
            return None;
        }
        let known = vid != VID_PULSAR;
        let base = if known { spec.caps } else { spec.basic? };
        let cable = matches!(pid, 0xF50F | 0xF515 | 0xF5F6 | 0xF526 | 0xF576 | 0xF549 | 0xF507 | 0xFB57)
            || matches!(hs, Some((_, _, 2 | 3)));
        let mode = if cable { MODE_CABLE } else { MODE_DONGLE };
        Some(Ident { model, caps: leak_caps(base, k), known, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let me = Compx { brand: self.brand, kind: self.kind };
        me.session(l, |l| me.read_settings(l, rates_of(me.kind.max_hz)))
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        self.session(l, |l| self.write_settings(l, cur, new))
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = self.session(l, |l| ask(l, frame(BATTERY, 0, 0, &[]))).ok()?;
        Some(Battery { percent: (r[5] <= 100).then_some(r[5]), charging: r[6] == 1, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = ask(l, frame(VERSION, 0, 0, &[])).ok()?;
        let v = format!("v{}.{:02x}", r[5], r[6]);
        Some(Firmware { name: String::new(), receiver: String::new(), mouse: v, model: String::new(), max_dpi: self.kind.dpi.last().map_or(0, |r| r.max) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{assert_basic, testkit, Sim};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    type Flash = Arc<Mutex<Vec<u8>>>;

    fn reply(d: &[u8], payload: &[u8]) -> Vec<u8> {
        let mut body = d.to_vec();
        body[5..5 + payload.len()].copy_from_slice(payload);
        body[LEN - 1] = checksum(&body[..LEN - 1]);
        [vec![REPORT], body].concat()
    }

    /// A mouse that answers from a flash image with 4 stages of 400/800/1600/3200 and 1000 Hz.
    fn mouse(enc: Enc, hs: Option<(u8, u8, u8)>) -> (Sim, Flash) {
        let mut f = vec![0u8; 8192];
        let put = |f: &mut Vec<u8>, at: u16, v: &[u8]| f[at as usize..at as usize + v.len()].copy_from_slice(v);
        put(&mut f, F_RATE, &seal(&[1]));
        put(&mut f, F_COUNT, &seal(&[4]));
        put(&mut f, F_ACTIVE, &seal(&[1]));
        put(&mut f, F_LOD, &seal(&[1]));
        for (i, d) in [400, 800, 1600, 3200].into_iter().enumerate() {
            put(&mut f, enc.at(i).0, &enc.encode(d));
        }
        put(&mut f, F_DEBOUNCE, &seal(&[4]));
        for a in [F_MOTION, F_ANGLE, F_RIPPLE, F_PERF] {
            put(&mut f, a, &seal(&[0]));
        }
        put(&mut f, F_SLEEP, &seal(&[6]));
        put(&mut f, F_SLEEP2, &seal(&[6]));
        let flash: Flash = Arc::new(Mutex::new(f));
        let mem = flash.clone();
        let mut sim = Sim::new(allowed);
        sim.on_send = Box::new(move |x, q| {
            let d = x.data();
            let addr = u16::from_be_bytes([d[2], d[3]]) as usize;
            let len = d[4] as usize;
            let mut f = mem.lock().unwrap();
            let payload = match d[0] {
                HANDSHAKE => match hs {
                    Some((c, m, t)) => vec![0, 0, 0, 0, c, m, t],
                    None => return,
                },
                ONLINE => vec![1, 0, 0, 0, 0],
                BATTERY => vec![80, 1, 0x0F, 0xA0],
                VERSION => vec![5, 0x12],
                READ => f[addr..addr + len].to_vec(),
                WRITE => {
                    f[addr..addr + len].copy_from_slice(&d[5..5 + len]);
                    d[5..5 + len].to_vec()
                }
                c => panic!("command {c:02X}"),
            };
            q.push_back(reply(d, &payload));
        });
        (sim, flash)
    }

    fn open(brand: Brand, vid: u16, pid: u16, enc: Enc, hs: Option<(u8, u8, u8)>) -> (Engine<Compx>, Flash, Ident) {
        let mut e = driver(brand);
        let (mut sim, flash) = mouse(enc, hs);
        let id = e.proto.identify(&mut sim, vid, pid, "", true).expect("identified");
        e.set_ident(id.clone());
        e.sim = Some(sim);
        (e, flash, id)
    }

    #[test]
    fn frames_match_the_source_checksum() {
        let f = frame(READ, F_DPI, 4, &[]);
        assert_eq!(f.iter().fold(REPORT, |a, &b| a.wrapping_add(b)), 0x55);
        assert!(allowed(&Xfer::Output(REPORT, f)));
    }

    #[test]
    fn dpi_records_round_trip() {
        for (enc, list) in [
            (Enc::Fifty, &[50, 800, 12800, 26000, 30000, 32000, 42000][..]),
            (Enc::Pulsar, &[10, 800, 10000, 10050, 30000, 30100, 32000][..]),
            (Enc::S3955, &[50, 1600, 42000, 42100, 50000][..]),
        ] {
            for &d in list {
                assert_eq!(enc.decode(&enc.encode(d)), Some(d), "{enc:?} {d}");
            }
        }
        // src/pulsar/index.ts: a CrazyLight's 800 DPI is raw 79, flags 0
        assert_eq!(Enc::Pulsar.encode(800)[..3], [79, 79, 0]);
        // src/lamzu/atlantis.ts: 1600 DPI on the 3955 is 3f 06 3f 06 00 cb
        assert_eq!(Enc::S3955.encode(1600), [0x3F, 0x06, 0x3F, 0x06, 0x00, 0xCB]);
    }

    #[test]
    fn never_sends_reset_pairing_or_8000_hz() {
        for cmd in [0x02, 0x05, 0x06, 0x09, 0x0D, 0x0F, 0x14, 0x16] {
            assert!(!allowed(&Xfer::Output(REPORT, frame(cmd, 0, 0, &[]))), "{cmd:02X}");
        }
        assert!(!allowed(&Xfer::Output(REPORT, frame(WRITE, F_RATE, 2, &seal(&[0x40])))));
        assert!(!allowed(&Xfer::Output(REPORT, frame(WRITE, F_RATE, 2, &seal(&[0x80])))));
        assert!(!allowed(&Xfer::Output(REPORT, frame(WRITE, 96, 4, &seal(&[1, 1, 0])))));
        assert!(!allowed(&Xfer::Output(REPORT, frame(READ, 7000, 10, &[]))));
    }

    #[test]
    fn reads_and_writes_a_lamzu() {
        let (mut e, flash, id) = open(Brand::Lamzu, VID, 0xF510, Enc::Fifty, Some((CID_LAMZU, 4, 1)));
        assert_eq!(id.model, "Lamzu Maya");
        assert_eq!(id.caps.rates_hz, RATES_4K);
        let (cx, state) = testkit::ctx();
        e.read_all(&cx);
        let s = state.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, &s.dpi[..4]), (4, 4, 2, &[400, 800, 1600, 3200][..]));
        assert_eq!((s.debounce_ms, s.extras["lod"], s.extras["sleep"]), (4, 1, 6));
        assert_eq!(e.read_battery(&cx), Some(Battery { percent: Some(80), charging: true, ..Battery::now() }));
        let mut new = s.clone();
        new.dpi[1] = 900;
        new.rate_idx = 6;
        new.active_stage = 3;
        new.debounce_ms = 8;
        new.extras.insert("motion_sync".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        let f = flash.lock().unwrap();
        assert_eq!(&f[16..20], &Enc::Fifty.encode(900)[..]);
        assert_eq!(&f[0..2], &seal(&[0x20])[..]);
        assert_eq!(&f[171..173], &[1, 0x54]);
        // a Lamzu never gets the Pulsar host-control command
        assert!(!e.sim.as_ref().unwrap().sent.iter().any(|x| x.data()[0] == ONLINE));
    }

    #[test]
    fn pulsar_family_wraps_in_host_control_and_is_basic() {
        let (mut e, _, id) = open(Brand::Pulsar, VID_PULSAR, 0x1234, Enc::Pulsar, Some((0x57, 1, 5)));
        assert!(!id.known);
        assert_basic(id.caps);
        let (cx, _) = testkit::ctx();
        let s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(&s.dpi[..2], &[400, 800]);
        let sent = &e.sim.as_ref().unwrap().sent;
        assert!(sent.iter().any(|x| x.data()[0] == ONLINE && x.data()[5] == 1));
        assert_eq!(sent.last().map(|x| (x.data()[0], x.data()[5])), Some((ONLINE, 0)));
    }

    #[test]
    fn scyrox_v8s_uses_its_own_records_and_leaves_the_vortex_mouse_alone() {
        let (mut e, flash, _) = open(Brand::Scyrox, VID, 0xF517, Enc::S3955, Some((CID_SCYROX, 1, 5)));
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.dpi[0] = 45000;
        new.extras.insert("sleep".into(), 30);
        e.apply_settings(&cx, new).unwrap();
        let f = flash.lock().unwrap();
        assert_eq!(&f[F_3955 as usize..][..6], &Enc::S3955.encode(45000)[..]);
        assert_eq!((f[173], f[183]), (30, 30));
        drop(f);
        for hs in [Some((0x7C, 6, 1)), None] {
            let (mut sim, _) = mouse(Enc::Fifty, hs);
            assert!(driver(Brand::Scyrox).proto.identify(&mut sim, VID, 0xF515, "", true).is_none());
        }
    }

    #[test]
    fn shared_ids_are_told_apart_by_the_handshake() {
        let try_one = |brand, pid, hs| {
            let (mut sim, _) = mouse(Enc::Fifty, hs);
            driver(brand).proto.identify(&mut sim, VID, pid, "", true).map(|i| i.model)
        };
        // Fantech's Teevolution Helios II Pro stays with fantech.rs
        assert_eq!(try_one(Brand::Teevolution, 0xF520, Some((14, 1, 1))), None);
        assert!(try_one(Brand::Teevolution, 0xF520, Some((14, 2, 1))).is_some());
        assert_eq!(try_one(Brand::Lamzu, 0xF50F, Some((CID_ZAOPIN, 1, 2))), None);
        assert_eq!(try_one(Brand::Zaopin, 0xF524, Some((CID_ZAOPIN, 9, 0))), None);
        assert_eq!(try_one(Brand::Zaopin, 0xF524, Some((CID_ZAOPIN, 4, 1))).as_deref(), Some("Zaopin Z1 PRO MAX"));
        assert_eq!(try_one(Brand::GravaStar, 0xF549, Some((18, 3, 2))).as_deref(), Some("GravaStar Mouse"));
        assert_eq!(try_one(Brand::Pulsar, 0xF508, Some((6, 0x0D, 0))).as_deref(), Some("Pulsar X2H Mini Wireless"));
        assert_eq!(try_one(Brand::Vgn, 0xFB56, None).as_deref(), Some("VGN Dragonfly F2 Master+"));
    }

    #[test]
    fn a_refused_write_is_rolled_back() {
        let (mut e, flash, _) = open(Brand::Vgn, VID, 0xFB57, Enc::Fifty, None);
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.dpi[0] = 500;
        new.dpi_count = 5;
        assert!(e.apply_settings(&cx, new).is_err());
        assert_eq!(&flash.lock().unwrap()[12..16], &Enc::Fifty.encode(400)[..]);
    }

    #[test]
    fn stage_maximum_is_per_brand() {
        for (brand, pid, cid, max) in [(Brand::Scyrox, 0xF517, CID_SCYROX, 5), (Brand::Teevolution, 0xF522, CID_TEEVOLUTION, 4), (Brand::Zaopin, 0xF524, CID_ZAOPIN, 8)] {
            let enc = if brand == Brand::Scyrox { Enc::S3955 } else { Enc::Fifty };
            let (e, _, id) = open(brand, VID, pid, enc, Some((cid, 2, 1)));
            assert_eq!((id.caps.max_stages, e.proto.spec().caps.max_stages <= 8), (max, true));
            let x = Xfer::Output(REPORT, frame(WRITE, F_COUNT, 2, &seal(&[max + 1])));
            assert!(!(e.proto.spec().allowed)(&x), "{brand:?}");
        }
    }

    #[test]
    fn an_unlisted_model_never_gets_its_dpi_written() {
        let (mut e, flash, id) = open(Brand::Pulsar, VID_PULSAR, 0x1234, Enc::Pulsar, Some((0x57, 1, 5)));
        assert!(id.caps.onboard.dpi_readonly);
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.dpi[0] = 500;
        assert!(e.apply_settings(&cx, new).unwrap_err().contains("hanya bisa dibaca"));
        assert_eq!(&flash.lock().unwrap()[12..16], &Enc::Pulsar.encode(400)[..]);
    }

    #[test]
    fn a_fantech_named_mouse_is_not_taken_as_teevolution() {
        for pid in [0xF520, 0xF523] {
            let (mut sim, _) = mouse(Enc::Fifty, Some((14, 2, 1)));
            assert!(driver(Brand::Teevolution).proto.identify(&mut sim, VID, pid, "Fantech Helios II PRO", true).is_none());
        }
    }

    #[test]
    fn a_failed_read_back_rolls_back_and_says_so() {
        let (mut e, flash, _) = open(Brand::Vgn, VID, 0xFB57, Enc::Fifty, None);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 500;
        // the mouse stores nothing and reports success
        e.sim.as_mut().unwrap().on_send = {
            let mut inner = std::mem::replace(&mut e.sim.as_mut().unwrap().on_send, Box::new(|_, _| {}));
            Box::new(move |x, q| {
                if x.data()[0] == WRITE {
                    q.push_back(reply(x.data(), &x.data()[5..5 + x.data()[4] as usize]));
                } else {
                    inner(x, q)
                }
            })
        };
        let err = e.apply_settings(&cx, new).unwrap_err();
        assert!(err.contains("tidak menyimpan") && err.contains("dikembalikan") && !err.contains("gagal"), "{err}");
        assert_eq!(&flash.lock().unwrap()[12..16], &Enc::Fifty.encode(400)[..]);
    }
}
