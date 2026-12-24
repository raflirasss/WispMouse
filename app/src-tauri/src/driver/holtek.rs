// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/redragon/{holtek,m612,m724,m808,m901,m908}.ts, src/utechsmart/venus.ts, src/fater/index.ts, src/drivers/redragon/hid.ts, src/drivers/utechsmart/hid.ts, src/drivers/fater/hid.ts
//! Holtek (VID 0x04D9) budget mice: Redragon M612 / M724 / M808 / M901 / M908 (RDCfg firmware), UtechSmart Venus
//! (FC55, same framing, longer reads) and the Fater MCR-9000B (detected only). All run on [`budget::Engine`].
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/redragon/{holtek,m612,m724,m808,m901,m908}.ts,
//! src/utechsmart/venus.ts, src/fater/index.ts, src/drivers/redragon/hid.ts, src/drivers/utechsmart/hid.ts,
//! src/drivers/fater/hid.ts. See docs/holtek-protocol.md.

use super::budget::{self, gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE};
use super::{Caps, DpiRange, Extra, Onboard};
use crate::protocol::{stages, Settings, STAGES};
use std::collections::BTreeMap;

pub const VID: u16 = 0x04D9;
const PAGE: u16 = 0xFFA0;
const RATES: [u16; 4] = [125, 250, 500, 1000];
/// Polling code on the wire = 1000 / Hz.
const RATE_CODES: [u8; 4] = [8, 4, 2, 1];
/// Profile base addresses (active stage byte; stage records follow at +2, 6 bytes each). The spacing is not even.
const BASES: [u16; 5] = [0x42, 0x102, 0x1B2, 0x262, 0x312];
const A_PROFILE: u16 = 0x2C;
const A_LIFTOFF: u16 = 0x2A;
const A_POLL: u16 = 0x32;
const COMMITS: [u8; 5] = [0x04, 0x01, 0x02, 0x08, 0x10];

// ---------- DPI codecs ----------

const M724_CODES: [u8; 61] = [
    4, 6, 9, 11, 13, 15, 18, 20, 22, 24, 27, 29, 31, 33, 36, 38, 40, 43, 45, 47, 49, 52, 54, 56, 58, 61, 63, 65, 67, 70, 72, 74,
    77, 79, 81, 83, 86, 88, 90, 92, 95, 97, 99, 102, 104, 106, 108, 111, 113, 115, 117, 120, 122, 124, 127, 129, 131, 133, 135,
    138, 140,
];

/// (code, range) of a DPI label of the "0xCFF" table: 200..6200 step 100 (range 0), 6400..12400 step 200 (range 1).
pub fn m724_encode(dpi: u16) -> Option<(u8, u8)> {
    match dpi {
        200..=6200 if dpi % 100 == 0 => Some((M724_CODES[(dpi / 100 - 2) as usize], 0)),
        6400..=12400 if dpi % 200 == 0 => Some((M724_CODES[(dpi / 200 - 2) as usize], 1)),
        _ => None,
    }
}

pub fn m724_decode(code: u8, range: u8) -> u16 {
    let scale = if range == 1 { 2 } else { 1 };
    match M724_CODES.iter().position(|&c| c == code) {
        Some(i) => (i as u16 + 2) * 100 * scale,
        None => ((code as f64 * scale as f64 * 400.0 / 9.0 / 10.0).round() as u16) * 10,
    }
}

/// The M612's 146 slider positions (vendor labels, 500..8000).
pub const M612_LABELS: [u16; 146] = [
    500, 570, 600, 640, 680, 700, 760, 800, 830, 870, 900, 950, 980, 1000, 1060, 1100, 1140, 1170, 1200, 1250, 1300, 1330, 1360,
    1400, 1440, 1480, 1500, 1550, 1600, 1630, 1670, 1700, 1740, 1780, 1800, 1860, 1900, 1930, 1970, 2000, 2050, 2090, 2100, 2160,
    2200, 2240, 2280, 2300, 2350, 2400, 2430, 2470, 2500, 2540, 2580, 2600, 2660, 2700, 2730, 2770, 2800, 2850, 2880, 2900, 2960,
    3000, 3040, 3070, 3100, 3150, 3200, 3230, 3260, 3300, 3340, 3380, 3400, 3450, 3500, 3530, 3570, 3600, 3640, 3680, 3700, 3760,
    3800, 3830, 3870, 3900, 3950, 3990, 4000, 4100, 4180, 4250, 4330, 4400, 4480, 4560, 4630, 4700, 4780, 4860, 4940, 5000, 5100,
    5160, 5240, 5300, 5400, 5470, 5540, 5600, 5700, 5770, 5850, 5900, 6000, 6080, 6150, 6230, 6300, 6380, 6460, 6530, 6600, 6680,
    6760, 6840, 6900, 7000, 7060, 7140, 7200, 7300, 7370, 7440, 7500, 7600, 7670, 7750, 7800, 7900, 7980, 8000,
];

pub fn m612_encode(dpi: u16) -> Option<(u8, u8)> {
    let p = M612_LABELS.iter().position(|&l| l == dpi)?;
    Some(if p <= 92 { (14 + p as u8, 0) } else { (p as u8 - 39, 1) })
}

pub fn m612_decode(code: u8, range: u8) -> u16 {
    let pos = match range {
        0 => code as i32 - 14,
        1 => code as i32 + 39,
        _ => -1,
    };
    let ok = if range == 0 { pos < 93 } else { pos >= 93 };
    if ok && (0..146).contains(&pos) {
        return M612_LABELS[pos as usize];
    }
    let scale = if range == 1 { 2.0 } else { 1.0 };
    ((code as f64 * scale * 4000.0 / 106.0 / 10.0).round() as u16) * 10
}

/// Venus: the 0xCFF table plus 12600..16200 step 300 (range 4 = x3) and 16400.
pub fn venus_encode(dpi: u16) -> Option<(u8, u8)> {
    match dpi {
        200..=12400 => m724_encode(dpi),
        16400 => Some((124, 4)),
        12600..=16200 if dpi % 300 == 0 => m724_encode(dpi / 3).map(|(c, _)| (c, 4)),
        _ => None,
    }
}

pub fn venus_decode(code: u8, range: u8) -> u16 {
    if code == 124 && range == 4 {
        return 16400;
    }
    let scale = match range {
        1 => 2,
        4 => 3,
        _ => 1,
    };
    match M724_CODES.iter().position(|&c| c == code) {
        Some(i) => (i as u16 + 2) * 100 * scale,
        None => ((code as f64 * scale as f64 * 400.0 / 9.0 / 10.0).round() as u16) * 10,
    }
}

// ---------- caps ----------

const RANGES_6200: &[DpiRange] = &[DpiRange { min: 200, max: 6200, step: 100 }];
const RANGES_12400: &[DpiRange] = &[DpiRange { min: 200, max: 6200, step: 100 }, DpiRange { min: 6400, max: 12400, step: 200 }];
const RANGES_VENUS: &[DpiRange] = &[
    DpiRange { min: 200, max: 6200, step: 100 },
    DpiRange { min: 6400, max: 12400, step: 200 },
    DpiRange { min: 12600, max: 16200, step: 300 },
    DpiRange { min: 16400, max: 16400, step: 1 },
];
const LIFTOFF: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static EXTRAS_LOD: [Extra; 1] = [Extra { key: "lod", label: "Jarak angkat (LOD)", options: LIFTOFF }];

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    verified: bool,
    dpi: (u16, u16, u16),
    ranges: &'static [DpiRange],
    stages_n: u8,
    extras: &'static [Extra],
    ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: ranges,
        max_stages: stages_n,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: ids,
    }
}

const IDS: &[(u16, u16)] = &[(VID, 0xFC4D), (VID, 0xFC5E), (VID, 0xFC5F), (VID, 0xFC61), (VID, 0xFC7A)];
pub static CAPS: Caps = caps(
    "redragon-holtek",
    "Redragon (Holtek)",
    &["Redragon M724", "Redragon M901 Perdition", "Redragon M908 Impact", "Redragon M808 Storm", "Redragon M612 Predator"],
    true,
    (200, 12400, 100),
    RANGES_12400,
    5,
    &EXTRAS_LOD,
    IDS,
);
static C724: Caps = caps("redragon-holtek", "Redragon (Holtek)", &["Redragon M724"], true, (200, 12400, 100), RANGES_12400, 5, &EXTRAS_LOD, IDS);
static C9XX: Caps = caps("redragon-holtek", "Redragon (Holtek)", &["Redragon M901 / M908"], true, (200, 12400, 100), RANGES_12400, 5, &[], IDS);
static C808: Caps = caps("redragon-holtek", "Redragon (Holtek)", &["Redragon M808"], true, (200, 6200, 100), RANGES_6200, 5, &[], IDS);
static C612: Caps = caps("redragon-holtek", "Redragon (Holtek)", &["Redragon M612"], true, (500, 8000, 10), &[], 5, &[], IDS);
/// An unlisted Holtek mouse of the 0x60 reply family (M808 / M901 / M908 share the codec): DPI up to the smallest max.
static CBASIC: Caps = caps("redragon-holtek", "Redragon (Holtek)", &["Holtek (model belum dikenal)"], false, (200, 6200, 100), RANGES_6200, 5, &[], IDS);

#[derive(Clone, Copy, PartialEq)]
enum Codec {
    M724,
    M612,
}

struct Model {
    pid: u16,
    name: &'static str,
    base: u8,
    codec: Codec,
    caps: &'static Caps,
}

static MODELS: [Model; 5] = [
    Model { pid: 0xFC7A, name: "Redragon M724", base: 0x32, codec: Codec::M724, caps: &C724 },
    Model { pid: 0xFC61, name: "Redragon M612 Predator", base: 0x32, codec: Codec::M612, caps: &C612 },
    Model { pid: 0xFC5E, name: "Redragon M901 Perdition", base: 0x60, codec: Codec::M724, caps: &C9XX },
    Model { pid: 0xFC4D, name: "Redragon M908 Impact", base: 0x60, codec: Codec::M724, caps: &C9XX },
    Model { pid: 0xFC5F, name: "Redragon M808 Storm", base: 0x60, codec: Codec::M724, caps: &C808 },
];

// ---------- frames ----------

fn pad(mut v: Vec<u8>) -> Vec<u8> {
    v.resize(15, 0);
    v
}

pub fn read_frame(addr: u16, len: u8) -> Vec<u8> {
    pad(vec![0xF2, addr as u8, (addr >> 8) as u8, len])
}

pub fn write_frame(addr: u16, data: &[u8]) -> Vec<u8> {
    let mut v = vec![0xF3, addr as u8, (addr >> 8) as u8, data.len() as u8, 0, 0, 0];
    v.extend_from_slice(data);
    pad(v)
}

fn session(open: bool) -> Vec<u8> {
    pad(vec![0xF5, !open as u8])
}

fn commit(code: u8) -> Vec<u8> {
    pad(vec![0xF1, 0x02, code])
}

fn in_ranges(addr: u16, len: u16, ranges: &[(u16, u16)]) -> bool {
    ranges.iter().any(|&(a, b)| addr >= a && addr + len <= b)
}

/// Writes the Redragon client may send: lift-off, polling, and the active stage / stage records of each profile.
fn write_ok(addr: u16, len: u8) -> bool {
    let mut ok = vec![(A_LIFTOFF, A_LIFTOFF + 2), (A_POLL, A_POLL + 10)];
    ok.extend(BASES.iter().map(|&b| (b, b + 2 + 30)));
    (1..=8).contains(&len) && in_ranges(addr, len as u16, &ok)
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(2, d) = x else { return false };
    if d.len() != 15 {
        return false;
    }
    let zero = |from: usize| d[from..].iter().all(|&b| b == 0);
    let addr = d[1] as u16 | (d[2] as u16) << 8;
    match d[0] {
        0xF2 => (1..=8).contains(&d[3]) && zero(4),
        0xF3 => d[4..7].iter().all(|&b| b == 0) && d[3] as usize <= 8 && write_ok(addr, d[3]) && d[7 + d[3] as usize..].iter().all(|&b| b == 0),
        0xF5 => d[1] <= 1 && zero(2),
        // never `F1 00 00` (a reset in the vendor tool)
        0xF1 => d[1] == 2 && COMMITS.contains(&d[2]) && zero(3),
        _ => false,
    }
}

/// The data of a read answer, or why it does not fit. `body` has the report id stripped.
fn decode_read(r: &[u8], addr: u16, len: u8, id: u8, base: Option<u8>) -> Result<Vec<u8>, String> {
    let b = if r.len() >= 2 && r[0] == id && r[1] == 8 { &r[1..] } else { r };
    let n = len as usize;
    let hi = (addr >> 8) as u8;
    let base_ok = base.is_none_or(|bs| b.len() > 2 && b[2] == bs.wrapping_add(hi));
    if b.len() < 7 + n || b[0] != 8 || b[1] != addr as u8 || !base_ok || b[3] != len || b[5] != 0xFA || b[6] != 0xFA {
        return Err("balasan baca tidak cocok".into());
    }
    Ok(b[7..7 + n].to_vec())
}

fn rd(l: &mut dyn Link, addr: u16, len: u8, base: u8) -> Result<Vec<u8>, String> {
    l.send(&Xfer::Feature(2, read_frame(addr, len)))?;
    gap(30);
    let r = l.get_feature(2)?;
    decode_read(&r, addr, len, 2, Some(base))
}

/// One write the way RDCfg does it: session open, the write, the commit block, session close, read back.
fn wr(l: &mut dyn Link, addr: u16, data: &[u8], base: u8) -> Result<(), String> {
    l.send(&Xfer::Feature(2, session(true)))?;
    gap(30);
    let res = (|| {
        l.send(&Xfer::Feature(2, write_frame(addr, data)))?;
        gap(30);
        for c in COMMITS {
            l.send(&Xfer::Feature(2, commit(c)))?;
            gap(30);
        }
        Ok::<(), String>(())
    })();
    // the session must be closed even when a frame failed: left open it hangs the interface until replug
    let close = l.send(&Xfer::Feature(2, session(false)));
    gap(30);
    res?;
    close?;
    let back = rd(l, addr, data.len() as u8, base)?;
    if back != data {
        return Err("mouse tidak menyimpan nilai (dibaca ulang berbeda)".into());
    }
    Ok(())
}

// ---------- Redragon ----------

pub static SPEC: Spec = Spec {
    brand: "Redragon",
    pages: &[(VID, PAGE, Some(1))],
    caps: &CAPS,
    basic: Some(&CBASIC),
    family: &[(VID, PAGE)],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

pub struct Redragon {
    model: Option<&'static Model>,
    base: u8,
    profile: usize,
}

impl Default for Redragon {
    fn default() -> Self {
        Redragon { model: None, base: 0x60, profile: 0 }
    }
}

impl Redragon {
    fn codec(&self) -> Codec {
        self.model.map_or(Codec::M724, |m| m.codec)
    }
    fn enc(&self, dpi: u16) -> Option<(u8, u8)> {
        match self.codec() {
            Codec::M724 => m724_encode(dpi),
            Codec::M612 => m612_encode(dpi),
        }
    }
    fn dec(&self, c: u8, r: u8) -> u16 {
        match self.codec() {
            Codec::M724 => m724_decode(c, r),
            Codec::M612 => m612_decode(c, r),
        }
    }
    fn has_liftoff(&self) -> bool {
        self.model.is_some_and(|m| m.pid == 0xFC7A)
    }
}

impl Proto for Redragon {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        let model = MODELS.iter().find(|m| m.pid == pid);
        if listed && model.is_none() {
            return None;
        }
        // read-only: the active profile (1 byte); its answer header tells the two reply families apart
        l.drain().ok()?;
        l.send(&Xfer::Feature(2, read_frame(A_PROFILE, 1))).ok()?;
        gap(30);
        let r = l.get_feature(2).ok()?;
        let b = if r.len() >= 2 && r[0] == 2 && r[1] == 8 { &r[1..] } else { &r[..] };
        if b.len() < 8 || b[0] != 8 || b[1] != A_PROFILE as u8 || b[3] != 1 || b[5] != 0xFA || b[6] != 0xFA || b[7] >= 5 {
            return None;
        }
        let base = b[2];
        match model {
            Some(m) if m.base == base => {
                self.model = Some(m);
                self.base = base;
                Some(Ident { model: m.name.into(), caps: m.caps, known: true, mode: MODE_CABLE, cable: true })
            }
            Some(_) => None,
            // a new model: only the 0x60 family shares one DPI codec
            None if base == 0x60 && !listed => {
                self.model = None;
                self.base = base;
                Some(Ident { model: "Holtek (model belum dikenal)".into(), caps: &CBASIC, known: false, mode: MODE_CABLE, cable: true })
            }
            None => None,
        }
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        l.drain()?;
        let bs = self.base;
        let p = rd(l, A_PROFILE, 1, bs)?[0] as usize;
        if p >= 5 {
            return Err("profil tidak dikenal".into());
        }
        self.profile = p;
        let b = BASES[p];
        let active = rd(l, b, 1, bs)?[0] as usize;
        if active >= 5 {
            return Err("stage aktif tidak dikenal".into());
        }
        let mut dpi = [0u16; 5];
        for (n, d) in dpi.iter_mut().enumerate() {
            let s = rd(l, b + 2 + 6 * n as u16, 5, bs)?;
            *d = self.dec(s[1], s[2]);
        }
        let code = rd(l, A_POLL + 2 * p as u16, 1, bs)?[0];
        let rate_idx = RATE_CODES.iter().position(|&c| c == code).map_or(KEEP, |i| i as u8 + 1);
        let mut extras = BTreeMap::new();
        if self.has_liftoff() {
            let v = rd(l, A_LIFTOFF, 1, bs)?[0];
            if v <= 2 {
                extras.insert("lod".to_string(), v as u16);
            }
        }
        Ok(Settings { rate_idx, dpi_count: 5, active_stage: active as u8 + 1, dpi: stages(dpi), scroll_reversed: false, debounce_ms: 0, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let (bs, p) = (self.base, self.profile);
        let b = BASES[p];
        l.drain()?;
        for n in 0..5 {
            if new.dpi[n] != cur.dpi[n] {
                let (c, r) = self.enc(new.dpi[n]).ok_or_else(|| format!("DPI {} tidak ada di tabel mouse ini", new.dpi[n]))?;
                let addr = b + 2 + 6 * n as u16;
                let slot = rd(l, addr, 5, bs)?;
                wr(l, addr, &[slot[0], c, r, c, r], bs)?;
            }
        }
        if new.active_stage != cur.active_stage {
            wr(l, b, &[new.active_stage - 1], bs)?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let addr = A_POLL + 2 * p as u16;
            let old = rd(l, addr, 2, bs)?;
            wr(l, addr, &[RATE_CODES[new.rate_idx as usize - 1], old[1]], bs)?;
        }
        if let (Some(&v), true) = (new.extras.get("lod"), self.has_liftoff()) {
            if cur.extras.get("lod") != Some(&v) {
                let old = rd(l, A_LIFTOFF, 2, bs)?;
                wr(l, A_LIFTOFF, &[v as u8, old[1]], bs)?;
            }
        }
        Ok(())
    }
}

pub fn redragon() -> Engine<Redragon> {
    Engine::new(Redragon::default())
}

// ---------- UtechSmart Venus ----------

const V_BASES: [u16; 5] = [0x40, 0x100, 0x1B0, 0x260, 0x310];
static CVENUS: Caps = caps(
    "utechsmart-venus",
    "UtechSmart Venus",
    &["UtechSmart Venus MMO"],
    false,
    (200, 16400, 100),
    RANGES_VENUS,
    8,
    &[],
    &[(VID, 0xFC55)],
);

fn venus_write_ok(addr: u16, len: u8) -> bool {
    let mut ok = vec![(A_POLL, A_POLL + 10)];
    // header byte 2 (current stage) is never written here; stage records only
    ok.extend(V_BASES.iter().map(|&b| (b + 4, b + 4 + 6 * 10)));
    (1..=8).contains(&len) && in_ranges(addr, len as u16, &ok)
}

fn venus_allowed(x: &Xfer) -> bool {
    let Xfer::Feature(2, d) = x else { return false };
    if d.len() != 15 {
        return false;
    }
    let addr = d[1] as u16 | (d[2] as u16) << 8;
    match d[0] {
        0xF2 => (1..=56).contains(&d[3]) && d[4..].iter().all(|&b| b == 0),
        0xF3 => d[4..7].iter().all(|&b| b == 0) && d[3] as usize <= 8 && venus_write_ok(addr, d[3]) && d[7 + d[3] as usize..].iter().all(|&b| b == 0),
        0xF5 => d[1] <= 1 && d[2..].iter().all(|&b| b == 0),
        // only the polling apply; `F1 00 00` is a reset and never sent
        0xF1 => d[1] == 2 && d[2] == 8 && d[3..].iter().all(|&b| b == 0),
        _ => false,
    }
}

pub static VENUS_SPEC: Spec = Spec {
    brand: "UtechSmart",
    pages: &[(VID, PAGE, Some(1))],
    caps: &CVENUS,
    basic: None,
    family: &[],
    allowed: venus_allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Venus {
    profile: usize,
    count: usize,
}

/// Venus read: 8 bytes or less answer on report 2, longer ones on report 3 (64 bytes).
fn venus_rd(l: &mut dyn Link, addr: u16, len: u8) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let (mut a, mut left) = (addr, len);
    while left > 0 {
        let n = left.min(56);
        l.send(&Xfer::Feature(2, read_frame(a, n)))?;
        gap(8);
        let id = if n > 8 { 3 } else { 2 };
        let r = l.get_feature(id)?;
        let b = if r.len() >= 2 && r[0] == id && r[1] == 8 { &r[1..] } else { &r[..] };
        // the echoed low address byte is unreliable on this firmware; the length and the FA FA marks are checked
        let ok = b.len() >= 7 + n as usize && b[0] == 8 && b[2] == 0x60u8.wrapping_add((a >> 8) as u8) && b[3] == n && b[5] == 0xFA && b[6] == 0xFA;
        if !ok {
            return Err("balasan baca Venus tidak cocok".into());
        }
        out.extend_from_slice(&b[7..7 + n as usize]);
        a += n as u16;
        left -= n;
    }
    Ok(out)
}

impl Proto for Venus {
    fn spec(&self) -> &'static Spec {
        &VENUS_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, _listed: bool) -> Option<Ident> {
        if pid != 0xFC55 {
            return None;
        }
        l.drain().ok()?;
        let p = venus_rd(l, A_PROFILE, 1).ok()?[0];
        (p < 5).then(|| Ident { model: "UtechSmart Venus MMO".into(), caps: &CVENUS, known: true, mode: MODE_CABLE, cable: true })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        l.drain()?;
        let p = venus_rd(l, A_PROFILE, 1)?[0] as usize;
        if p >= 5 {
            return Err("profil tidak dikenal".into());
        }
        self.profile = p;
        let b = V_BASES[p];
        let head = venus_rd(l, b, 4)?;
        let count = head[0] as usize;
        if !(1..=10).contains(&count) {
            return Err("jumlah stage tidak dikenal".into());
        }
        let shown = count.min(STAGES);
        self.count = shown;
        let recs = venus_rd(l, b + 4, (6 * shown) as u8)?;
        let mut dpi = [0u16; STAGES];
        for n in 0..shown {
            dpi[n] = venus_decode(recs[6 * n + 1], recs[6 * n + 2]);
        }
        let word = venus_rd(l, A_POLL + 2 * p as u16, 2)?;
        let rate_idx = RATE_CODES.iter().position(|&c| c == word[0]).map_or(KEEP, |i| i as u8 + 1);
        let active = (head[2] as usize).min(shown - 1) as u8 + 1;
        Ok(Settings { rate_idx, dpi_count: shown as u8, active_stage: active, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let p = self.profile;
        if new.active_stage != cur.active_stage || new.dpi_count != cur.dpi_count {
            return Err("Venus: stage aktif dan jumlah stage belum bisa diubah".into());
        }
        l.drain()?;
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                let (c, r) = venus_encode(new.dpi[n]).ok_or_else(|| format!("DPI {} tidak ada di tabel Venus", new.dpi[n]))?;
                let addr = V_BASES[p] + 4 + 6 * n as u16 + 1;
                // a bare F3 (no session, no commit), exactly as the official software does for DPI
                l.send(&Xfer::Feature(2, write_frame(addr, &[c, r])))?;
                gap(8);
                if venus_rd(l, addr, 2)? != [c, r] {
                    return Err("Venus tidak menyimpan DPI (dibaca ulang berbeda)".into());
                }
            }
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let addr = A_POLL + 2 * p as u16;
            let old = venus_rd(l, addr, 2)?;
            let data = [RATE_CODES[new.rate_idx as usize - 1], old[1]];
            l.send(&Xfer::Feature(2, session(true)))?;
            gap(100);
            let res = (|| {
                l.send(&Xfer::Feature(2, write_frame(addr, &data)))?;
                gap(8);
                l.send(&Xfer::Feature(2, commit(8)))?;
                gap(100);
                Ok::<(), String>(())
            })();
            let close = l.send(&Xfer::Feature(2, session(false)));
            gap(100);
            res?;
            close?;
            if venus_rd(l, addr, 2)? != data {
                return Err("Venus tidak menyimpan polling (dibaca ulang berbeda)".into());
            }
        }
        Ok(())
    }
}

pub fn venus() -> Engine<Venus> {
    Engine::new(Venus::default())
}

// ---------- Fater MCR-9000B (detected only) ----------

static CFATER: Caps = Caps {
    settings: false,
    dpi_min: 0,
    dpi_max: 0,
    dpi_step: 1,
    rates_hz: &[],
    max_stages: 0,
    ..caps("fater", "Fater", &["Fater MCR-9000B (terdeteksi saja)"], false, (0, 0, 1), &[], 0, &[], &[(VID, 0xA09F)])
};

fn fater_sum(d: &[u8]) -> u8 {
    0xFFu8.wrapping_sub(d[..7].iter().fold(0u8, |a, &b| a.wrapping_add(b)))
}

fn fater_allowed(x: &Xfer) -> bool {
    // only the two GET frames of the official flow: polling divider and active profile
    matches!(x, Xfer::Feature(0, d) if d.len() == 8 && matches!(d[0], 0x83 | 0x84) && d[1..7].iter().all(|&b| b == 0) && d[7] == fater_sum(d))
}

pub static FATER_SPEC: Spec = Spec {
    brand: "Fater",
    pages: &[(VID, 0xFF00, None)],
    caps: &CFATER,
    basic: None,
    family: &[],
    allowed: fater_allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Fater;

impl Proto for Fater {
    fn spec(&self) -> &'static Spec {
        &FATER_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, _listed: bool) -> Option<Ident> {
        if pid != 0xA09F {
            return None;
        }
        let mut d = vec![0x83, 0, 0, 0, 0, 0, 0, 0];
        d[7] = fater_sum(&d);
        l.send(&Xfer::Feature(0, d)).ok()?;
        gap(10);
        let r = l.get_feature(0).ok()?;
        let b = if r.len() > 8 { &r[1..] } else { &r[..] };
        (b.first() == Some(&0x83)).then(|| Ident { model: "Fater MCR-9000B".into(), caps: &CFATER, known: true, mode: MODE_CABLE, cable: true })
    }

    fn read(&mut self, _l: &mut dyn Link) -> Result<Settings, String> {
        Err("Fater: terdeteksi saja".into())
    }

    fn write(&mut self, _l: &mut dyn Link, _cur: &Settings, _new: &Settings) -> Result<(), String> {
        Err("Fater: terdeteksi saja".into())
    }
}

pub fn fater() -> Engine<Fater> {
    Engine::new(Fater)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::{Connect, Driver};
    use std::sync::{Arc, Mutex};

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    #[test]
    fn frames_match_openmouse_tests() {
        let mut w = vec![2];
        w.extend(write_frame(0x44, &[0x01, 0x0e, 0x00, 0x0e, 0x00]));
        assert_eq!(w, hex("02 f3 44 00 05 00 00 00 01 0e 00 0e 00 00 00 00"));
        let mut w = vec![2];
        w.extend(write_frame(0x32, &[0x08, 0x00, 0x02, 0x00, 0x02, 0x00]));
        assert_eq!(w, hex("02 f3 32 00 06 00 00 00 08 00 02 00 02 00 00 00"));
        let mut r = vec![2];
        r.extend(read_frame(0x104, 5));
        assert_eq!(r, hex("02 f2 04 01 05 00 00 00 00 00 00 00 00 00 00 00"));
        let mut c = vec![2];
        c.extend(commit(0x08));
        assert_eq!(c, hex("02 f1 02 08 00 00 00 00 00 00 00 00 00 00 00 00"));
    }

    #[test]
    fn read_answers_check_the_base() {
        let a = hex("02 08 04 33 05 00 fa fa 01 0e 00 0e 00");
        assert_eq!(decode_read(&a, 0x104, 5, 2, Some(0x32)).unwrap(), hex("01 0e 00 0e 00"));
        assert_eq!(decode_read(&a[1..], 0x104, 5, 2, Some(0x32)).unwrap(), hex("01 0e 00 0e 00"));
        assert!(decode_read(&a, 0x004, 5, 2, Some(0x32)).is_err());
        assert!(decode_read(&a, 0x104, 6, 2, Some(0x32)).is_err());
        let b = hex("02 08 32 60 02 00 fa fa 02 00");
        assert_eq!(decode_read(&b, 0x32, 2, 2, Some(0x60)).unwrap(), vec![2, 0]);
        assert!(decode_read(&b, 0x32, 2, 2, Some(0x32)).is_err());
    }

    #[test]
    fn dpi_tables_match_openmouse() {
        for (dpi, c, r) in [(1200, 0x1b, 0), (2400, 0x36, 0), (3500, 0x4f, 0), (5500, 0x7c, 0), (12400, 0x8c, 1), (800, 0x12, 0), (1600, 0x24, 0), (6200, 0x8c, 0), (6400, 0x48, 1)] {
            assert_eq!(m724_encode(dpi), Some((c, r)), "{dpi}");
            assert_eq!(m724_decode(c, r), dpi);
        }
        assert_eq!(m724_encode(1250), None);
        assert_eq!(m724_decode(0x80, 0), 5690);
        for (p, c, r, l) in [(0, 0x0e, 0, 500), (1, 0x0f, 0, 570), (13, 0x1b, 0, 1000), (92, 0x6a, 0, 4000), (93, 0x36, 1, 4100), (120, 0x51, 1, 6150), (145, 0x6a, 1, 8000)] {
            assert_eq!(M612_LABELS[p], l);
            assert_eq!(m612_encode(l), Some((c, r)));
            assert_eq!(m612_decode(c, r), l);
        }
        assert_eq!(m612_decode(0x0a, 0), 380);
        assert_eq!(m612_decode(0x20, 1), 2420);
        for (c, r, l) in [(0x09, 0, 400), (0x5c, 1, 8200), (0x71, 1, 10000), (0x6a, 4, 14100), (0x7c, 4, 16400)] {
            assert_eq!(venus_decode(c, r), l);
        }
        assert_eq!(venus_encode(8200), Some((0x5c, 1)));
        assert_eq!(venus_encode(14100), Some((0x6a, 4)));
        assert_eq!(venus_encode(16400), Some((124, 4)));
        assert_eq!(venus_encode(12750), None);
        assert_eq!(M724_CODES.len(), 61);
        assert_eq!(M612_LABELS.len(), 146);
    }

    #[test]
    fn whitelist_never_resets_or_strays() {
        let f = |d: Vec<u8>| Xfer::Feature(2, d);
        assert!(allowed(&f(read_frame(0x2C, 1))));
        assert!(allowed(&f(write_frame(0x44, &[1, 2, 3, 4, 5]))));
        assert!(allowed(&f(commit(0x10))));
        assert!(!allowed(&f(pad(vec![0xF1, 0x00, 0x00]))), "F1 00 00 is a reset");
        assert!(!allowed(&f(write_frame(0x2C, &[1]))), "profile is not written");
        assert!(!allowed(&f(write_frame(0x80, &[1]))), "buttons are not written");
        assert!(!allowed(&f(write_frame(0x446, &[1]))), "lighting is not written");
        assert!(!allowed(&f(pad(vec![0x02, 1]))));
        assert!(!venus_allowed(&f(pad(vec![0xF1, 0x02, 0x04]))));
        assert!(venus_allowed(&f(commit(8))));
        assert!(!venus_allowed(&f(write_frame(V_BASES[0] + 2, &[1]))), "Venus current stage is not written");
        assert!(venus_allowed(&f(write_frame(V_BASES[1] + 4 + 1, &[0x5c, 1]))));
        assert!(fater_allowed(&Xfer::Feature(0, hex("83 00 00 00 00 00 00 7c"))));
        assert!(fater_allowed(&Xfer::Feature(0, hex("84 00 00 00 00 00 00 7b"))));
        assert!(!fater_allowed(&Xfer::Feature(0, hex("03 00 02 00 00 00 00 fa"))));
    }

    /// A memory the simulated mouse answers from.
    struct Mem {
        bytes: Vec<u8>,
        pending: Vec<u8>,
        base: u8,
        open: bool,
        log: Vec<Vec<u8>>,
    }

    fn put(m: &mut Mem, addr: usize, d: &[u8]) {
        m.bytes[addr..addr + d.len()].copy_from_slice(d);
    }

    fn mem(base: u8) -> Arc<Mutex<Mem>> {
        let mut m = Mem { bytes: vec![0; 0x800], pending: vec![], base, open: false, log: vec![] };
        put(&mut m, 0x2C, &[1, 0]);
        // profile 1 (index 1): active stage 2, stages 800/1200/2400/3200/5000, 1000 Hz
        put(&mut m, 0x102, &[2]);
        for (n, dpi) in [800u16, 1200, 2400, 3200, 5000].into_iter().enumerate() {
            let (c, r) = m724_encode(dpi).unwrap();
            put(&mut m, 0x104 + 6 * n, &[1, c, r, c, r]);
        }
        put(&mut m, 0x34, &[1, 0]);
        put(&mut m, 0x2A, &[1, 0]);
        Arc::new(Mutex::new(m))
    }

    fn sim(m: &Arc<Mutex<Mem>>, ok: fn(&Xfer) -> bool, venus: bool) -> budget::Sim {
        let mut s = budget::Sim::new(ok);
        let (a, b) = (m.clone(), m.clone());
        s.on_send = Box::new(move |x, _| {
            let mut m = a.lock().unwrap();
            let d = x.data().to_vec();
            m.log.push(d.clone());
            let addr = d[1] as usize | (d[2] as usize) << 8;
            match d[0] {
                0xF5 => m.open = d[1] == 0,
                0xF3 => {
                    if venus || m.open {
                        let n = d[3] as usize;
                        put(&mut m, addr, &d[7..7 + n]);
                    }
                }
                0xF2 => {
                    let n = d[3] as usize;
                    let base = if venus { 0x60 } else { m.base };
                    let mut r = vec![0x02, 0x08, d[1], base + d[2], d[3], 0, 0xFA, 0xFA];
                    r.extend_from_slice(&m.bytes[addr..addr + n]);
                    if venus && n > 8 {
                        r[0] = 3;
                    }
                    m.pending = r;
                }
                _ => {}
            }
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().pending.clone());
        s
    }

    fn engine(base: u8, pid: u16) -> (Engine<Redragon>, Arc<Mutex<Mem>>) {
        let m = mem(base);
        let mut e = redragon();
        e.sim = Some(sim(&m, allowed, false));
        let model = MODELS.iter().find(|x| x.pid == pid);
        if let Some(model) = model {
            e.proto.model = Some(model);
        }
        e.proto.base = base;
        e.set_ident(testkit::ident("t", model.map_or(&CBASIC, |m| m.caps), model.is_some()));
        (e, m)
    }

    #[test]
    fn identify_tells_the_reply_families_apart() {
        let m = mem(0x32);
        let mut s = sim(&m, allowed, false);
        let mut r = Redragon::default();
        let id = r.identify(&mut s, VID, 0xFC7A, "", true).unwrap();
        assert!(id.known && id.caps.extras.len() == 1);
        // a 0x32 answer from a mouse listed as 0x60 family is refused
        let mut r = Redragon::default();
        assert!(r.identify(&mut s, VID, 0xFC5E, "", true).is_none());
        // an unlisted id on the 0x32 family (M612 / M724 codecs differ): not claimed
        let mut r = Redragon::default();
        assert!(r.identify(&mut s, VID, 0xFFEE, "", false).is_none());
        // an unlisted id on the 0x60 family: basic
        let m = mem(0x60);
        let mut s = sim(&m, allowed, false);
        let id = r.identify(&mut s, VID, 0xFFEE, "", false).unwrap();
        assert!(!id.known);
        budget::assert_basic(id.caps);
        assert_eq!(id.caps.dpi_max, 6200);
        assert_eq!(s.sent.len(), 1, "only one read-only request");
        assert_eq!(s.sent[0].data()[0], 0xF2);
    }

    #[test]
    fn reads_and_writes_with_read_back() {
        let (mut e, m) = engine(0x60, 0xFC5E);
        let (cx, st) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.active_stage, cur.dpi_count), (4, 3, 5));
        assert_eq!(&cur.dpi[..5], &[800, 1200, 2400, 3200, 5000]);
        let mut new = cur.clone();
        new.dpi[1] = 1600;
        new.active_stage = 2;
        new.rate_idx = 3;
        e.apply_settings(&cx, new).unwrap();
        let got = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((got.dpi[1], got.active_stage, got.rate_idx), (1600, 2, 3));
        let m = m.lock().unwrap();
        assert_eq!(&m.bytes[0x34..0x36], &[2, 0]);
        // every write sat inside an open session and was followed by the commit block
        let log = &m.log;
        let i = log.iter().position(|d| d[0] == 0xF3).unwrap();
        assert_eq!(log[i - 1][0], 0xF5);
        assert_eq!(log[i + 1][..3], [0xF1, 2, 4]);
        assert!(!m.open);
        assert!(log.iter().all(|d| !(d[0] == 0xF1 && d[1] == 0)));
    }

    #[test]
    fn refuses_a_dpi_the_table_lacks_and_writes_nothing() {
        let (mut e, m) = engine(0x60, 0xFC5E);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur;
        new.dpi[0] = 850;
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(m.lock().unwrap().log.iter().all(|d| d[0] != 0xF3));
    }

    #[test]
    fn unknown_family_model_is_basic() {
        let (e, _) = engine(0x60, 0xFFEE);
        assert!(!e.model_known());
        budget::assert_basic(e.caps());
        let _ = Connect::Absent;
    }

    #[test]
    fn venus_reads_and_writes_dpi_bare() {
        let m = mem(0x60);
        {
            let mut mm = m.lock().unwrap();
            put(&mut mm, 0x2C, &[1, 0]);
            put(&mut mm, 0x100, &[5, 0, 1, 0]);
            for (n, dpi) in [800u16, 1200, 2400, 3200, 5000].into_iter().enumerate() {
                let (c, r) = venus_encode(dpi).unwrap();
                put(&mut mm, 0x104 + 6 * n, &[1, c, r, 0, 0, 0]);
            }
            put(&mut mm, 0x34, &[1, 0x7e]);
        }
        let mut e = venus();
        e.sim = Some(sim(&m, venus_allowed, true));
        e.set_ident(testkit::ident("v", &CVENUS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.active_stage, cur.rate_idx), (2, 4));
        assert_eq!(&cur.dpi[..5], &[800, 1200, 2400, 3200, 5000]);
        let mut new = cur.clone();
        new.dpi[0] = 8200;
        new.rate_idx = 1;
        e.apply_settings(&cx, new.clone()).unwrap();
        let mm = m.lock().unwrap();
        assert_eq!(&mm.bytes[0x105..0x107], &[0x5c, 1]);
        assert_eq!(&mm.bytes[0x34..0x36], &[8, 0x7e]);
        // the DPI write was bare (no session before it), the polling one bracketed
        let i = mm.log.iter().position(|d| d[0] == 0xF3).unwrap();
        assert_ne!(mm.log[i - 1][0], 0xF5);
        drop(mm);
        let mut bad = new;
        bad.active_stage = 1;
        assert!(e.apply_settings(&cx, bad).is_err());
    }

    #[test]
    fn caps_are_consistent() {
        for c in [&CAPS, &C724, &C9XX, &C808, &C612, &CBASIC, &CVENUS] {
            assert!(c.rates_hz.iter().all(|&r| r <= 1000));
            for r in c.dpi_ranges {
                assert!(r.min >= c.dpi_min && r.max <= c.dpi_max, "{}", c.id);
            }
        }
        assert!(!CFATER.settings);
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn fater_answers_through_windows() {
        let mut reply = vec![0u8; 8];
        let _m = crate::replay::feature_mouse(VID, 0xA09F, "", &[crate::replay::col(0xFF00, 1, 0, 0, 9)], move |f| {
            if let Some(f) = f {
                reply = f.to_vec();
            }
            reply.clone()
        });
        let mut b = crate::device::Bench::new();
        assert!(b.connect(), "{:?}", b.state());
        assert_eq!(b.state().firmware.map(|f| f.name).as_deref(), Some("Fater MCR-9000B"));
    }
}
