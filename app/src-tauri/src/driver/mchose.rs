// Ported from OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: src/mchose/index.ts, src/mchose/v3.ts, src/drivers/mchose/hid.ts, src/drivers/mchose/v3-hid.ts, src/drivers/mchose/l7-pro-plus.test.ts, captures/mchose-l7-pro-plus
//! MCHOSE mice, two unrelated protocols on the same vendor collection (0xFF01 / 0x0001):
//!
//! * `mchose` (A7 V2, A7 Ultra, L7): feature reports 0x11 (20 bytes) and 0x12 (64 bytes), every byte XOR 0xFF,
//!   settings read as one block (0x67). The L7 Pro+ / Ultra / Ultra+ are written with the single commands of the
//!   captures (0x40 DPI, 0x41 polling, 0x43 debounce); the others by echoing the block back with 0x57, as OpenMouse does.
//!   0x42 (lift-off) is used by both.
//! * `mchose-v3` (A7 V3 and siblings): 64-byte output report 0x4D with an XOR checksum, replies as input reports.
//!   Every write echoes the block just read with only the changed bytes patched.
//!
//! Never sent: reset (0x0B / 0x0105), profile switch, buttons, macros, names, light, firmware update (the 0xFF0B
//! collection is never opened). 8000 Hz (mchose only) goes over the cable and the 8K receiver 0x1020, not over 0x100B,
//! which nothing shows it on. Lift-off is left out where the sources disagree on its codes.
//! Left out: the first A5 (VID 0x2023; its feature report id cannot be read from here), the MagDock (not a mouse).

use super::budget::{gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Limits, Onboard};
use crate::protocol::{Battery, Firmware, Settings, STAGES};
use std::collections::BTreeMap;

pub const VID: u16 = 0x3837;
/// MCHOSE's older id ("RealTek"): only together with known PIDs.
const VID_RT: u16 = 0x5253;
const PAGE: u16 = 0xFF01;
/// DPI stages both protocols keep.
const N: usize = 6;

const fn caps(
    id: &'static str,
    models: &'static [&'static str],
    ids: &'static [(u16, u16)],
    dpi: (u16, u16),
    rates_hz: &'static [u16],
    extras: &'static [Extra],
) -> Caps {
    Caps {
        id,
        name: "MCHOSE",
        models,
        verified: false,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: 50,
        rates_hz,
        debounce_max: 20,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: N as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { stages_editable: true, ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: ids,
    }
}

const fn lod(options: &'static [(u16, &'static str)]) -> Extra {
    Extra { key: "lod", label: "Lift-off distance", options }
}

static LOD_12: [Extra; 1] = [lod(&[(1, "1 mm"), (2, "2 mm")])];
static LOD_3: [Extra; 1] = [lod(&[(0, "0.7 mm"), (1, "1 mm"), (2, "2 mm")])];
static LOD_5: [Extra; 1] = [lod(&[(0, "0.7 mm"), (1, "0.9 mm"), (2, "1.2 mm"), (3, "1.4 mm"), (4, "1.7 mm")])];

fn u16le(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}

/// `name` contains `model` and not a longer sibling of it ("A7 V3" is not "A7 V3 Ultra", "A7 Ultra" not "A7 Ultra(RE)").
fn names(name: &str, model: &str) -> bool {
    let (name, model) = (name.to_uppercase(), model.to_uppercase());
    name.find(&model).is_some_and(|i| {
        let rest = &name[i + model.len()..];
        let more = ["+", "(", "-X", " PRO", " ULTRA"].iter().any(|s| rest.starts_with(s));
        !more && !rest.starts_with(|c: char| c.is_ascii_alphanumeric())
    })
}

// ───────────────────────────── A7 V2 / L7 (inverted feature reports) ─────────────────────────────

const RY_SHORT: u8 = 0x11;
const RY_LONG: u8 = 0x12;
const RY_VERSION: u8 = 0x04;
const RY_BATTERY: u8 = 0x06;
const RY_DPI: u8 = 0x40;
const RY_POLL: u8 = 0x41;
const RY_PERF: u8 = 0x42;
const RY_DEBOUNCE: u8 = 0x43;
const RY_BLOCK_WRITE: u8 = 0x57;
const RY_BLOCK: u8 = 0x67;
/// Bytes of the 0x67 block.
const BLOCK: usize = 63;
const RY_DPI_TOP: u16 = 42000;

/// Block write: 125..8000. Single command 0x41: index 0 means "unchanged", so 125 Hz cannot be asked for.
const RATES_BLOCK: [u16; 6] = [125, 500, 1000, 2000, 4000, 8000];
const RATES_SINGLE: [u16; 5] = [500, 1000, 2000, 4000, 8000];
/// Hz of each polling index.
const RY_HZ: [u16; 6] = [125, 500, 1000, 2000, 4000, 8000];
/// The receiver of the family that is not the 8K one.
const RY_PLAIN_RECEIVER: u16 = 0x100B;

/// (VID, PID) of the receivers the whole family shares.
const RY_RECEIVERS: [(u16, u16); 3] = [(VID, 0x100B), (VID, 0x1020), (VID_RT, 0x1020)];
const RY_IDS: &[(u16, u16)] = &[
    (VID, 0x100B),
    (VID, 0x1020),
    (VID_RT, 0x1020),
    (VID, 0x4018),
    (VID, 0x4023),
    (VID, 0x4019),
    (VID, 0x4021),
    (VID, 0x4015),
    (VID, 0x4016),
    (VID_RT, 0x0011),
    (VID_RT, 0x1011),
    (VID_RT, 0x00B1),
];

const RY_MODELS: &[&str] = &[
    "MCHOSE A7 V2 Pro",
    "MCHOSE A7 V2 Pro+",
    "MCHOSE A7 V2 Ultra",
    "MCHOSE A7 V2 Ultra+",
    "MCHOSE A7 Ultra",
    "MCHOSE L7 Pro",
    "MCHOSE L7 Pro+",
    "MCHOSE L7 Ultra",
    "MCHOSE L7 Ultra+",
];

const fn ry(dpi_max: u16, rates: &'static [u16], extras: &'static [Extra]) -> Caps {
    caps("mchose", RY_MODELS, RY_IDS, (50, dpi_max), rates, extras)
}

static RY_CAPS: Caps = ry(26000, &RATES_BLOCK, &[]);
static RY_26_LOD: Caps = ry(26000, &RATES_BLOCK, &LOD_12);
static RY_42: Caps = ry(42000, &RATES_BLOCK, &LOD_3);
static RY_26_SINGLE: Caps = ry(26000, &RATES_SINGLE, &LOD_12);
static RY_42_SINGLE: Caps = ry(42000, &RATES_SINGLE, &LOD_3);

struct RyModel {
    name: &'static str,
    /// The mouse's own product id(s): reported by 0x06, and the USB id on the cable.
    pids: &'static [u16],
    caps: &'static Caps,
    /// Written with 0x40/0x41/0x43 (true) or the 0x57 block echo.
    single: bool,
}

static RY_TABLE: [RyModel; 9] = [
    RyModel { name: "A7 V2 Pro", pids: &[0x4018], caps: &RY_26_LOD, single: false },
    RyModel { name: "A7 V2 Pro+", pids: &[0x4023], caps: &RY_CAPS, single: false },
    RyModel { name: "A7 V2 Ultra", pids: &[0x4019], caps: &RY_42, single: false },
    RyModel { name: "A7 V2 Ultra+", pids: &[0x4021], caps: &RY_42, single: false },
    RyModel { name: "A7 Ultra", pids: &[0x1011, 0x0011], caps: &RY_42, single: false },
    RyModel { name: "L7 Pro", pids: &[0x00B0], caps: &RY_CAPS, single: false },
    RyModel { name: "L7 Pro+", pids: &[0x4015], caps: &RY_26_SINGLE, single: true },
    RyModel { name: "L7 Ultra", pids: &[0x00B1], caps: &RY_42_SINGLE, single: true },
    RyModel { name: "L7 Ultra+", pids: &[0x4016], caps: &RY_42_SINGLE, single: true },
];

/// The report body: the command and its arguments inverted, every unused position inverted too (logical 0).
fn ry_frame(id: u8, tokens: &[u8]) -> Xfer {
    let len = if id == RY_SHORT { 20 } else { 64 };
    Xfer::Feature(id, (0..len).map(|i| tokens.get(i).copied().unwrap_or(0) ^ 0xFF).collect())
}

fn ry_allowed(x: &Xfer) -> bool {
    let Xfer::Feature(id, d) = x else { return false };
    let t: Vec<u8> = d.iter().map(|b| b ^ 0xFF).collect();
    let zero = |from: usize| t[from..].iter().all(|&b| b == 0);
    let dpi = |o: usize| (0..N).all(|i| (50..=RY_DPI_TOP).contains(&u16le(&t, o + i * 2)));
    match (*id, d.len()) {
        (RY_SHORT, 20) => match t[0] {
            RY_VERSION | RY_BATTERY => zero(1),
            // one link at a time
            RY_POLL => zero(3) && (t[1] == 0) != (t[2] == 0) && t[1] <= 5 && t[2] <= 5,
            RY_DEBOUNCE => t[1] <= 20 && zero(2),
            // lift-off alone: every toggle and the mode stay "unchanged"
            RY_PERF => t[1] <= 2 && zero(2),
            _ => false,
        },
        (RY_LONG, 64) => match t[0] {
            RY_BLOCK => zero(1),
            RY_DPI => {
                let count = t[16];
                (1..=N as u8).contains(&count) && t[1] < count && t[2] < count && t[17] == 0xFF && dpi(4) && dpi(18) && zero(30)
            }
            RY_BLOCK_WRITE => {
                // t[1..] is the block: profile, two link bytes, reserved, stages, count, sensor, debounce
                t[1] < 3 && t[2] >> 4 <= 5 && t[3] >> 4 <= 5 && t[17] <= N as u8 && t[19] <= 20 && dpi(5)
            }
            _ => false,
        },
        _ => false,
    }
}

/// Sends a read and polls until the same plausible answer arrives twice (the mouse has one reply buffer).
fn ry_read(l: &mut dyn Link, cmd: u8, ok: impl Fn(&[u8]) -> bool, meaningful: usize) -> Result<Vec<u8>, String> {
    let id = if cmd == RY_BLOCK { RY_LONG } else { RY_SHORT };
    let mut previous: Option<Vec<u8>> = None;
    for _ in 0..20 {
        l.send(&ry_frame(id, &[cmd]))?;
        gap(90);
        let Ok(raw) = l.get_feature(id) else { continue };
        if raw.len() < 2 + meaningful || raw[0] != id || raw[1] ^ 0xFF != cmd {
            continue;
        }
        let p: Vec<u8> = raw[2..].iter().map(|b| b ^ 0xFF).collect();
        if !ok(&p) {
            continue;
        }
        if previous.as_ref().is_some_and(|q| q[..meaningful] == p[..meaningful]) {
            return Ok(p);
        }
        previous = Some(p);
    }
    Err("mouse tidak menjawab".into())
}

fn ry_block(l: &mut dyn Link) -> Result<Vec<u8>, String> {
    let mut p = ry_read(l, RY_BLOCK, |p| (50..=50000).contains(&u16le(p, 4)), BLOCK)?;
    p.truncate(BLOCK);
    Ok(p)
}

/// 0x06 with a plausible identity: (mouse product id, percent, charging).
fn ry_info(l: &mut dyn Link) -> Option<(u16, u8, bool)> {
    let p = ry_read(l, RY_BATTERY, |p| [VID, VID_RT].contains(&u16le(p, 0)) && u16le(p, 2) != 0 && p[9] <= 100, 11).ok()?;
    Some((u16le(&p, 2), p[9], p[10] != 0))
}

#[derive(Default)]
pub struct Ry {
    model: Option<&'static RyModel>,
    wireless: bool,
    /// On the receiver that is not the 8K one.
    plain: bool,
}

impl Ry {
    /// Offset of the link's rate/stage byte in the block.
    fn link(&self) -> usize {
        if self.wireless { 2 } else { 1 }
    }

    /// Writes back what the block `b` (read before the change) held, then reads to prove it.
    fn restore(&self, l: &mut dyn Link, b: &[u8], c: &Changed) -> Result<(), String> {
        let single = self.model.is_some_and(|m| m.single);
        if single {
            if c.table {
                let table = |o: usize| (0..N).map(|i| u16le(b, o + i * 2)).collect::<Vec<_>>();
                let t = ry_dpi_tokens(b, b[1] & 0x0F, b[2] & 0x0F, &table(4), &table(51), b[16]);
                l.send(&ry_frame(RY_LONG, &t))?;
                gap(400);
            }
            if c.rate {
                let code = b[self.link()] >> 4;
                let t = if self.wireless { [RY_POLL, 0, code] } else { [RY_POLL, code, 0] };
                l.send(&ry_frame(RY_SHORT, &t))?;
                gap(400);
            }
            if c.debounce {
                l.send(&ry_frame(RY_SHORT, &[RY_DEBOUNCE, b[18]]))?;
                gap(400);
            }
        } else if c.table || c.rate || c.debounce {
            let mut t = vec![RY_BLOCK_WRITE];
            t.extend(b);
            l.send(&ry_frame(RY_LONG, &t))?;
            gap(400);
        }
        if c.lod {
            l.send(&ry_frame(RY_SHORT, &[RY_PERF, b[17] & 3]))?;
            gap(2000);
        }
        let a = ry_block(l)?;
        let same = |r: std::ops::Range<usize>| a[r.clone()] == b[r];
        if same(1..3) && same(4..19) && same(51..63) { Ok(()) } else { Err("dibaca ulang berbeda".into()) }
    }

    fn settings(&self, b: &[u8]) -> Result<Settings, String> {
        let m = self.model.ok_or("model belum dikenali")?;
        let byte = b[self.link()];
        let (rate, stage) = (byte >> 4, byte & 0x0F);
        if stage as usize >= N {
            return Err("stage DPI aktif tidak masuk akal".into());
        }
        // older firmware can sit on a stage past its count: then all six are live
        let count = if (1..=N as u8).contains(&b[16]) && stage < b[16] { b[16] } else { N as u8 };
        let mut dpi = [0u16; STAGES];
        for (i, d) in dpi.iter_mut().take(N).enumerate() {
            *d = u16le(b, 4 + i * 2);
        }
        let hz = RY_HZ.get(rate as usize);
        let mut extras = BTreeMap::new();
        let code = (b[17] & 3) as u16;
        if m.caps.extras.iter().any(|e| e.accepts(code)) {
            extras.insert("lod".to_string(), code);
        }
        Ok(Settings {
            rate_idx: hz.and_then(|hz| m.caps.rates_hz.iter().position(|r| r == hz)).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: count,
            active_stage: stage + 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: b[18],
            extras,
        })
    }
}

/// The 0x40 command: both links' stages, the reserved byte, X table, count, 0xFF, Y table.
fn ry_dpi_tokens(block: &[u8], wired: u8, wireless: u8, x: &[u16], y: &[u16], count: u8) -> Vec<u8> {
    let mut t = vec![RY_DPI, wired, wireless, block[3]];
    t.extend(x.iter().flat_map(|v| v.to_le_bytes()));
    t.extend([count, 0xFF]);
    t.extend(y.iter().flat_map(|v| v.to_le_bytes()));
    t
}

/// The requested values are what the mouse holds now.
fn ry_matches(new: &Settings, got: &Settings, lod: Option<u16>) -> bool {
    let n = new.dpi_count as usize;
    got.dpi_count == new.dpi_count
        && got.active_stage == new.active_stage
        && got.dpi[..n] == new.dpi[..n]
        && (new.rate_idx == KEEP || got.rate_idx == new.rate_idx)
        && got.debounce_ms == new.debounce_ms
        && lod.is_none_or(|v| got.extras.get("lod") == Some(&v))
}

/// What a write touched.
struct Changed {
    table: bool,
    rate: bool,
    debounce: bool,
    lod: bool,
}

static RY_SPEC: Spec = Spec {
    brand: "MCHOSE",
    pages: &[(VID, PAGE, Some(1)), (VID_RT, PAGE, Some(1))],
    caps: &RY_CAPS,
    basic: None,
    family: &[],
    allowed: ry_allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: |c, _| c.feature_len >= 21,
};

impl Proto for Ry {
    fn spec(&self) -> &'static Spec {
        &RY_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        if !listed || !RY_IDS.contains(&(vid, pid)) {
            return None;
        }
        let model = match ry_info(l) {
            Some((mouse, ..)) => RY_TABLE.iter().find(|m| m.pids.contains(&mouse))?,
            // some receivers answer 0x06 with zeros: the product string names the model
            None => RY_TABLE.iter().find(|m| names(name, m.name))?,
        };
        self.wireless = RY_RECEIVERS.contains(&(vid, pid));
        self.plain = pid == RY_PLAIN_RECEIVER;
        self.model = Some(model);
        ry_block(l).ok()?;
        let (mode, cable) = if self.wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: format!("MCHOSE {}", model.name), caps: model.caps, known: true, mode, cable })
    }

    fn limits(&self) -> Option<Limits> {
        let rates = self.model?.caps.rates_hz;
        Some(if self.plain {
            let now = rates.iter().copied().filter(|&r| r < 8000).collect();
            Limits { rates_hz: Some(now), rates_need_dongle: Some(vec![8000]), ..Default::default() }
        } else {
            Limits { rates_hz: Some(rates.to_vec()), ..Default::default() }
        })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let b = ry_block(l)?;
        self.settings(&b)
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let m = self.model.ok_or("model belum dikenali")?;
        let b = ry_block(l)?;
        let n = new.dpi_count as usize;
        let table = new.dpi_count != cur.dpi_count || (0..n).any(|i| new.dpi[i] != cur.dpi[i]);
        let stage = new.active_stage != cur.active_stage;
        let rate = new.rate_idx != cur.rate_idx && new.rate_idx != KEEP;
        let debounce = new.debounce_ms != cur.debounce_ms;
        let hz = rate.then(|| m.caps.rates_hz.get(new.rate_idx as usize - 1).copied().ok_or("polling di luar batas")).transpose()?;
        if self.plain && hz == Some(8000) {
            return Err("polling 8000 Hz butuh receiver 8K".into());
        }
        let code = hz.map(|hz| RY_HZ.iter().position(|&r| r == hz).unwrap_or(0) as u8);

        // the stored X table with the changed stages
        let mut x: Vec<u16> = (0..N).map(|i| u16le(&b, 4 + i * 2)).collect();
        for i in 0..n {
            if new.dpi[i] != cur.dpi[i] {
                x[i] = new.dpi[i];
            }
        }
        let count = if new.dpi_count != cur.dpi_count { new.dpi_count } else { b[16] };
        let mine = if stage { new.active_stage - 1 } else { b[self.link()] & 0x0F };

        let lod = new.extras.get("lod").copied().filter(|v| cur.extras.get("lod") != Some(v));
        let sent: Result<(), String> = (|| {
            if m.single {
                if table || stage {
                    // a Y value that follows X keeps following it
                    let y: Vec<u16> = (0..N)
                        .map(|i| {
                            let y = u16le(&b, 51 + i * 2);
                            if y == u16le(&b, 4 + i * 2) { x[i] } else { y }
                        })
                        .collect();
                    let other = (b[3 - self.link()] & 0x0F).min(count.saturating_sub(1));
                    let (wired, wireless) = if self.wireless { (other, mine) } else { (mine, other) };
                    l.send(&ry_frame(RY_LONG, &ry_dpi_tokens(&b, wired, wireless, &x, &y, count)))?;
                    gap(400);
                }
                if let Some(code) = code {
                    let t = if self.wireless { [RY_POLL, 0, code] } else { [RY_POLL, code, 0] };
                    l.send(&ry_frame(RY_SHORT, &t))?;
                    gap(400);
                }
                if debounce {
                    l.send(&ry_frame(RY_SHORT, &[RY_DEBOUNCE, new.debounce_ms]))?;
                    gap(400);
                }
            } else if table || stage || rate || debounce {
                let mut t = vec![RY_BLOCK_WRITE];
                t.extend(&b);
                let link = 1 + self.link();
                t[link] = (code.unwrap_or(t[link] >> 4) << 4) | mine;
                for i in 0..N {
                    t[1 + 4 + i * 2..1 + 6 + i * 2].copy_from_slice(&x[i].to_le_bytes());
                }
                t[1 + 16] = count;
                if debounce {
                    t[1 + 18] = new.debounce_ms;
                }
                l.send(&ry_frame(RY_LONG, &t))?;
                gap(400);
            }
            if let Some(v) = lod {
                l.send(&ry_frame(RY_SHORT, &[RY_PERF, v as u8]))?;
                gap(2000);
            }
            Ok(())
        })();
        let wrong = match sent.and_then(|_| ry_block(l)) {
            Ok(a) => match self.settings(&a) {
                Ok(got) if ry_matches(new, &got, lod) => return Ok(()),
                _ => "dibaca ulang berbeda".to_string(),
            },
            Err(e) => e,
        };
        let changed = Changed { table: table || stage, rate, debounce, lod: lod.is_some() };
        match self.restore(l, &b, &changed) {
            Ok(()) => Err(format!("tulis setting gagal: {wrong}; dikembalikan")),
            Err(e) => Err(format!("tulis setting gagal: {wrong}; pengembalian gagal: {e}")),
        }
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let (_, percent, charging) = ry_info(l)?;
        Some(Battery { percent: Some(percent).filter(|&p| p > 0), charging, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let ok = |p: &[u8]| (1..=16).contains(&p[0]) && p[1..1 + p[0] as usize].iter().all(u8::is_ascii_graphic);
        let p = ry_read(l, RY_VERSION, ok, 2).ok()?;
        let v = String::from_utf8_lossy(&p[1..1 + p[0] as usize]).into_owned();
        let m = self.model?;
        let (receiver, mouse) = if self.wireless { (v, String::new()) } else { (String::new(), v) };
        Some(Firmware { name: format!("MCHOSE {}", m.name), receiver, mouse, model: m.name.into(), max_dpi: m.caps.dpi_max })
    }
}

pub fn mchose() -> Engine<Ry> {
    Engine::new(Ry::default())
}

// ───────────────────────────── A7 V3 generation (output report 0x4D) ─────────────────────────────

const RID: u8 = 0x4D;
const BODY: usize = 63;
const C_SETTINGS: u16 = 0x0002;
const C_DPI: u16 = 0x0003;
const C_LOD: u16 = 0x0009;
const C_INFO: u16 = 0x0900;
const C_VERSION: u16 = 0x0901;

const V3_RATES: [u16; 5] = [125, 500, 1000, 2000, 4000];
const V3_RATES_1K: [u16; 3] = [125, 500, 1000];
/// Wire code of each rate (code 1 is never written, 6 would be 8000 Hz).
const V3_CODES: [u8; 5] = [0, 2, 3, 4, 5];

/// Receivers 0x1014 / 0x1018 (8K) / 0x1016 (1K).
const V3_LINKS: [u16; 3] = [0x1014, 0x1018, 0x1016];
/// Receivers only the official app names (V7 Pro / G3, K5 V2): only used to pick the wireless rate byte.
const V3_MORE_LINKS: [u16; 2] = [0x101C, 0x101D];
/// The MagDock: same vendor, not a mouse.
const DOCK: u16 = 0x1012;

const V3_IDS: &[(u16, u16)] = &[
    (VID, 0x1014),
    (VID, 0x1018),
    (VID, 0x1016),
    (VID, 0x4035),
    (VID, 0x4026),
    (VID, 0x4034),
    (VID, 0x4027),
    (VID, 0x4028),
    (VID, 0x4030),
    (VID, 0x4031),
    (VID, 0x4032),
    (VID, 0x4033),
    (VID, 0x4037),
    (VID, 0x4038),
    (VID, 0x4036),
    (VID, 0x402A),
    (VID, 0x4029),
];

const V3_NAMES: &[&str] = &[
    "MCHOSE A5 V3 Pro",
    "MCHOSE A5 V3 Ultra+",
    "MCHOSE K7 V2 Pro+",
    "MCHOSE K7 V2 Ultra+",
    "MCHOSE A7 V3",
    "MCHOSE A7 V3 Pro",
    "MCHOSE A7 V3 Pro+",
    "MCHOSE A7 V3 Ultra+",
    "MCHOSE K5 Pro",
    "MCHOSE K5 Ultra",
    "MCHOSE R7 Ultra",
    "MCHOSE V7",
    "MCHOSE G3 V3",
];

/// Read-only: no write of this protocol was ever tried on a mouse, and only part of a write could be read back.
const fn v3(dpi_max: u16, rates: &'static [u16], extras: &'static [Extra]) -> Caps {
    let mut c = caps("mchose-v3", V3_NAMES, V3_IDS, (200, dpi_max), rates, extras);
    c.onboard = Onboard { dpi_readonly: true, read_only: true, ..super::NO_ONBOARD };
    c
}

static V3_CAPS: Caps = v3(26000, &V3_RATES, &[]);
static V3_42: Caps = v3(42000, &V3_RATES, &LOD_3);
static V3_42_PLAIN: Caps = v3(42000, &V3_RATES, &[]);
static V3_50: Caps = v3(50000, &V3_RATES, &LOD_5);
static V3_V7: Caps = v3(26000, &V3_RATES_1K, &[]);
static V3_G3: Caps = v3(12000, &V3_RATES_1K, &[]);
/// A model not in the list: the smallest range of the family.
static V3_BASIC: Caps = v3(12000, &V3_RATES_1K, &[]);

struct V3Model {
    name: &'static str,
    pid: u16,
    caps: &'static Caps,
}

static V3_TABLE: [V3Model; 14] = [
    V3Model { name: "A5 V3 Pro", pid: 0x4035, caps: &V3_CAPS },
    V3Model { name: "A5 V3 Ultra+", pid: 0x4026, caps: &V3_42 },
    V3Model { name: "A5 V3 Ultra+ (3955)", pid: 0x4034, caps: &V3_50 },
    V3Model { name: "K7 V2 Pro+", pid: 0x4027, caps: &V3_42 },
    V3Model { name: "K7 V2 Ultra+", pid: 0x4028, caps: &V3_50 },
    V3Model { name: "A7 V3", pid: 0x4030, caps: &V3_CAPS },
    V3Model { name: "A7 V3 Pro", pid: 0x4031, caps: &V3_42 },
    V3Model { name: "A7 V3 Pro+", pid: 0x4032, caps: &V3_42 },
    V3Model { name: "A7 V3 Ultra+", pid: 0x4033, caps: &V3_50 },
    V3Model { name: "K5 Pro", pid: 0x4037, caps: &V3_CAPS },
    V3Model { name: "K5 Ultra", pid: 0x4038, caps: &V3_50 },
    V3Model { name: "R7 Ultra", pid: 0x4036, caps: &V3_50 },
    V3Model { name: "V7", pid: 0x402A, caps: &V3_V7 },
    V3Model { name: "G3 V3", pid: 0x4029, caps: &V3_G3 },
];

/// The product string first: 0x0900 does not report a reliable model id (an A7 V3 Ultra+ says 0x4026).
/// Returns (name, caps); None = not in the list.
fn v3_model(name: &str, reported: u16) -> Option<(&'static str, &'static Caps)> {
    if let Some(m) = V3_TABLE.iter().filter(|m| names(name, m.name)).max_by_key(|m| m.name.len()) {
        return Some((m.name, m.caps));
    }
    // a name that says which model it is, just not one listed here, is not overruled by the id
    let other = ["A5 ", "A7 ", "K5 ", "K7 ", "R7 ", "V7", "G3 "].iter().any(|s| name.to_uppercase().contains(s));
    if other {
        return None;
    }
    let m = V3_TABLE.iter().find(|m| m.pid == reported)?;
    // 0x4026 by id alone may be the 50000 DPI five-step A7 V3 Ultra+: no lift-off
    Some((m.name, if reported == 0x4026 { &V3_42_PLAIN } else { m.caps }))
}

fn v3_frame(cmd: u16, data: &[u8]) -> Xfer {
    let mut b = vec![0u8; BODY];
    b[0] = 1;
    b[1] = 1;
    b[2] = data.len() as u8;
    b[3..5].copy_from_slice(&cmd.to_le_bytes());
    b[7..7 + data.len()].copy_from_slice(data);
    b[7 + data.len()] = b[1..7 + data.len()].iter().fold(0, |a, &x| a ^ x);
    Xfer::Output(RID, b)
}

fn v3_allowed(x: &Xfer) -> bool {
    let Xfer::Output(RID, b) = x else { return false };
    if b.len() != BODY || b[2] as usize > BODY - 8 {
        return false;
    }
    let cmd = u16::from_le_bytes([b[3], b[4]]);
    let d = &b[7..7 + b[2] as usize];
    if *x != v3_frame(cmd, d) {
        return false;
    }
    match cmd {
        C_INFO | C_SETTINGS => d.is_empty(),
        C_VERSION => d == [0],
        C_DPI => d.len() == 2 && d[0] < 3 && d[1] == 0,
        C_LOD => d.len() == 1 && d[0] < 3,
        _ => false,
    }
}

/// The data of a reply to `cmd` in an input report (id first). Some(Err) = the firmware refused.
fn v3_reply(r: &[u8], cmd: u16) -> Option<Result<Vec<u8>, ()>> {
    let b = r.strip_prefix(&[RID])?;
    if b.len() < 8 {
        return None;
    }
    let got = u16::from_le_bytes([b[3], b[4]]);
    if got == 0 && b[1] == 0 && b[2] == 0 {
        return Some(Err(()));
    }
    let end = 7 + b[2] as usize;
    if got != cmd || end > b.len() {
        return None;
    }
    if b[1] == 1 && b.get(end) != Some(&b[1..end].iter().fold(0, |a, &x| a ^ x)) {
        return None;
    }
    Some(Ok(b[7..end].to_vec()))
}

fn v3_send(l: &mut dyn Link, cmd: u16, data: &[u8]) -> Result<Vec<u8>, String> {
    for _ in 0..2 {
        l.drain()?;
        l.send(&v3_frame(cmd, data))?;
        // many replies come almost exactly 1 s late
        let Ok(r) = wait_for(l, 1500, |r| v3_reply(r, cmd).is_some()) else { continue };
        match v3_reply(&r, cmd) {
            Some(Ok(p)) if p == [0xFF] => gap(30), // "ask again": the mouse is not reachable yet
            Some(Ok(p)) => return Ok(p),
            _ => return Err(format!("mouse menolak perintah {cmd:04X}")),
        }
    }
    Err("mouse tidak menjawab".into())
}

fn v3_settings(l: &mut dyn Link) -> Result<Vec<u8>, String> {
    let s = v3_send(l, C_SETTINGS, &[])?;
    if s.len() < 9 || s[0] >= 3 {
        return Err("setting mouse tidak masuk akal".into());
    }
    Ok(s)
}

/// The X table: [profile, axis, count, active, hasY, 6 x u16].
fn v3_table(l: &mut dyn Link, profile: u8) -> Result<Vec<u8>, String> {
    let t = v3_send(l, C_DPI, &[profile, 0])?;
    if t.len() < 5 + N * 2 || t[0] != profile || t[1] != 0 || !(1..=N as u8).contains(&t[2]) || t[3] >= t[2] {
        return Err("tabel DPI tidak masuk akal".into());
    }
    Ok(t)
}

/// 0x0900: (reported product id, connected, charging, percent).
fn v3_info(l: &mut dyn Link) -> Option<(u16, bool, bool, u8)> {
    let p = v3_send(l, C_INFO, &[]).ok()?;
    (p.len() >= 14 && u16le(&p, 0) == VID && p[12] <= 100).then(|| (u16le(&p, 2), p[10] != 0, p[11] != 0, p[12]))
}

fn has_mouse_collection(vid: u16, pid: u16) -> bool {
    let cols: Vec<_> = crate::hid::collections(vid, pid).into_iter().map(|(_, c)| c).collect();
    super::mouse_like(&cols)
}

pub struct V3 {
    caps: &'static Caps,
    wireless: bool,
    model: &'static str,
    /// An unlisted id is only spoken to when it is a mouse (the vendor id also covers keyboards and audio).
    is_mouse: fn(u16, u16) -> bool,
}

impl Default for V3 {
    fn default() -> Self {
        V3 { caps: &V3_CAPS, wireless: false, model: "", is_mouse: has_mouse_collection }
    }
}

impl V3 {
    fn five_step(&self) -> bool {
        self.caps.extras.iter().any(|e| e.options.len() == 5)
    }
}

static V3_SPEC: Spec = Spec {
    brand: "MCHOSE",
    pages: &[(VID, PAGE, Some(1))],
    caps: &V3_CAPS,
    basic: Some(&V3_BASIC),
    family: &[(VID, PAGE)],
    allowed: v3_allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: |c, _| c.out_len as usize == BODY + 1 && c.in_len as usize >= BODY + 1,
};

impl Proto for V3 {
    fn spec(&self) -> &'static Spec {
        &V3_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        if vid != VID || pid == DOCK || RY_IDS.contains(&(vid, pid)) || (!listed && !(self.is_mouse)(vid, pid)) {
            return None;
        }
        let (reported, connected, ..) = v3_info(l)?;
        if !connected {
            return None;
        }
        let settings = v3_settings(l).ok()?;
        v3_table(l, settings[0]).ok()?;
        let found = v3_model(name, reported);
        let (model, caps) = found.unwrap_or(("(model belum dikenal)", &V3_BASIC));
        self.caps = caps;
        self.model = model;
        self.wireless = V3_LINKS.contains(&pid) || V3_MORE_LINKS.contains(&pid);
        let (mode, cable) = if self.wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: format!("MCHOSE {model}"), caps, known: found.is_some(), mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let s = v3_settings(l)?;
        let t = v3_table(l, s[0])?;
        let mut dpi = [0u16; STAGES];
        for (i, d) in dpi.iter_mut().take(N).enumerate() {
            *d = u16le(&t, 5 + i * 2);
        }
        let code = s[if self.wireless { 2 } else { 1 }] >> 4;
        let rate = V3_CODES.iter().position(|&c| c == code).filter(|&i| i < self.caps.rates_hz.len());
        let mut extras = BTreeMap::new();
        if !self.caps.extras.is_empty() {
            let v = if self.five_step() {
                *v3_send(l, C_LOD, &[s[0]])?.first().ok_or("lift-off tidak terbaca")? as u16
            } else {
                ((s[5] >> 5) & 3) as u16
            };
            if self.caps.extras[0].accepts(v) {
                extras.insert("lod".to_string(), v);
            }
        }
        Ok(Settings {
            rate_idx: rate.map_or(KEEP, |i| i as u8 + 1),
            dpi_count: t[2],
            active_stage: t[3] + 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: s[7],
            extras,
        })
    }

    fn write(&mut self, _l: &mut dyn Link, _cur: &Settings, _new: &Settings) -> Result<(), String> {
        Err("Mouse ini hanya bisa dibaca".into())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let (_, connected, charging, percent) = v3_info(l)?;
        connected.then(|| Battery { percent: Some(percent).filter(|&p| p > 0), charging, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let p = v3_send(l, C_VERSION, &[0]).ok()?;
        let hex = format!("{:02x}{:02x}", p.first()?, p.get(1)?);
        Some(Firmware {
            name: format!("MCHOSE {}", self.model),
            receiver: String::new(),
            mouse: hex.trim_start_matches('0').to_string(),
            model: self.model.into(),
            max_dpi: self.caps.dpi_max,
        })
    }
}

pub fn mchose_v3() -> Engine<V3> {
    Engine::new(V3::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    /// `head` as captured, padded to `len` with the inverted zero.
    fn wire(head: &str, len: usize) -> Vec<u8> {
        let mut v = hex(head);
        v.resize(len, 0xFF);
        v
    }

    /// The 0x67 block of the L7 Pro+ capture 00-connect (logical bytes).
    fn block() -> Vec<u8> {
        let mut b = vec![0u8; BLOCK];
        let head = hex("00 20 20 00 20 03 20 03 40 06 80 0c 00 19 90 65 01 81 00 02");
        b[..head.len()].copy_from_slice(&head);
        for i in 0..N {
            b[51 + i * 2..53 + i * 2].copy_from_slice(&hex("20 03 20 03 40 06 80 0c 00 19 90 65")[i * 2..i * 2 + 2]);
        }
        b
    }

    struct RySim {
        block: Vec<u8>,
        mouse: u16,
        stuck: bool,
        /// A write command the mouse ignores.
        deaf: u8,
        /// Writes taken before the mouse stops taking any.
        left: usize,
        last: u8,
    }

    fn ry_sim(m: &Arc<Mutex<RySim>>) -> budget::Sim {
        let mut s = budget::Sim::new(ry_allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, _| {
            let t: Vec<u8> = x.data().iter().map(|b| b ^ 0xFF).collect();
            let mut m = a.lock().unwrap();
            m.last = t[0];
            if m.stuck || t[0] == m.deaf {
                return;
            }
            if [RY_BLOCK_WRITE, RY_DPI, RY_POLL, RY_DEBOUNCE, RY_PERF].contains(&t[0]) {
                if m.left == 0 {
                    return;
                }
                m.left -= 1;
            }
            let link = |m: &mut RySim, o: usize, rate: u8| m.block[o] = (m.block[o] & 0x0F) | rate << 4;
            match t[0] {
                RY_BLOCK_WRITE => m.block.copy_from_slice(&t[1..64]),
                RY_DPI => {
                    m.block[1] = (m.block[1] & 0xF0) | t[1];
                    m.block[2] = (m.block[2] & 0xF0) | t[2];
                    m.block[4..16].copy_from_slice(&t[4..16]);
                    m.block[16] = t[16];
                    m.block[51..63].copy_from_slice(&t[18..30]);
                }
                RY_POLL if t[1] != 0 => link(&mut m, 1, t[1]),
                RY_POLL => link(&mut m, 2, t[2]),
                RY_DEBOUNCE => m.block[18] = t[1],
                RY_PERF => m.block[17] = (m.block[17] & !3) | t[1],
                _ => {}
            }
        });
        let a = m.clone();
        s.on_get = Box::new(move |id| {
            let m = a.lock().unwrap();
            let p = match m.last {
                RY_BLOCK => m.block.clone(),
                RY_BATTERY => {
                    let mut p = vec![0u8; 19];
                    if m.mouse != 0 {
                        p[..4].copy_from_slice(&hex("37 38 00 00"));
                        p[2..4].copy_from_slice(&m.mouse.to_le_bytes());
                        (p[9], p[10]) = (57, 1);
                    }
                    p
                }
                RY_VERSION => {
                    let mut p = vec![0u8; 19];
                    p[..9].copy_from_slice(b"\x085.32.5.0");
                    p
                }
                _ => vec![0; 19],
            };
            let mut r = vec![id, m.last ^ 0xFF];
            r.extend(p.iter().map(|b| b ^ 0xFF));
            r
        });
        s
    }

    fn ry_engine(mouse: u16, vid: u16, pid: u16, name: &str) -> (Engine<Ry>, Arc<Mutex<RySim>>) {
        let m = Arc::new(Mutex::new(RySim { block: block(), mouse, stuck: false, deaf: 0, left: usize::MAX, last: 0 }));
        let mut e = mchose();
        let mut s = ry_sim(&m);
        let id = e.proto.identify(&mut s, vid, pid, name, true).unwrap();
        e.sim = Some(s);
        e.set_ident(id);
        (e, m)
    }

    fn writes(e: &Engine<Ry>) -> Vec<Vec<u8>> {
        let sent = &e.sim.as_ref().unwrap().sent;
        sent.iter().map(|x| x.data().to_vec()).filter(|d| ![RY_BLOCK, RY_BATTERY, RY_VERSION].contains(&(d[0] ^ 0xFF))).collect()
    }

    /// Frames of the vendor driver, byte for byte as captured (raw, inverted).
    #[test]
    fn ry_frames_match_the_l7_pro_plus_captures() {
        let x = |id, t: &[u8]| ry_frame(id, t).data().to_vec();
        assert_eq!(x(RY_SHORT, &[RY_BATTERY]), wire("f9", 20));
        assert_eq!(x(RY_LONG, &[RY_BLOCK]), wire("98", 64));
        assert_eq!(x(RY_SHORT, &[RY_POLL, 2, 0]), wire("be fd", 20)); // 09-polling-1000
        assert_eq!(x(RY_SHORT, &[RY_POLL, 0, 4]), wire("be ff fb", 20)); // 19-wireless-4000hz
        assert_eq!(x(RY_SHORT, &[RY_POLL, 5, 0]), wire("be fa", 20)); // 11-polling-8000
        assert_eq!(x(RY_SHORT, &[RY_POLL, 0, 5]), wire("be ff fa", 20)); // 20-wireless-8000hz
        assert_eq!(x(RY_SHORT, &[RY_DEBOUNCE, 1]), wire("bc fe", 20)); // 14-debounce-1ms
        assert_eq!(x(RY_SHORT, &[RY_PERF, 2]), wire("bd fd", 20)); // 12-lod-2mm
        // 21-2stage-1600dpi, first write
        let t = [800u16, 800, 1600, 3200, 6400, 26000];
        assert_eq!(
            x(RY_LONG, &ry_dpi_tokens(&block(), 0, 0, &t, &t, 2)),
            wire("bf ff ff ff df fc df fc bf f9 7f f3 ff e6 6f 9a fd 00 df fc df fc bf f9 7f f3 ff e6 6f 9a", 64)
        );
    }

    #[test]
    fn ry_whitelist_refuses_the_rest() {
        let ok = |id, t: &[u8]| ry_allowed(&ry_frame(id, t));
        assert!(ok(RY_SHORT, &[RY_POLL, 4, 0]));
        assert!(ok(RY_SHORT, &[RY_POLL, 5, 0]) && !ok(RY_SHORT, &[RY_POLL, 6, 0]));
        assert!(!ok(RY_SHORT, &[RY_POLL, 0, 0]));
        assert!(!ok(RY_SHORT, &[0x0B, 0xAA, 0])); // reset
        assert!(!ok(RY_SHORT, &[0x58, 1])); // profile
        assert!(!ok(RY_SHORT, &[0x0A, 1, 5])); // sleep
        assert!(!ok(RY_SHORT, &[RY_PERF, 1, 1])); // toggles stay untouched
        assert!(!ok(RY_LONG, &[0x52, 0, 0, 1]));
        assert!(!ok(RY_LONG, &[0x55]));
        assert!(!ry_allowed(&Xfer::Feature(0x2A, vec![0; 20])));
        assert!(!ry_allowed(&Xfer::Output(0x2D, vec![0; 20])));
    }

    #[test]
    fn ry_single_commands_on_an_l7_pro_plus() {
        let (mut e, m) = ry_engine(0x4015, VID, 0x4015, "x");
        let (cx, st) = testkit::ctx();
        e.read_all(&cx);
        let cur = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx, cur.debounce_ms, cur.extras["lod"]), (1, 1, 2, 0, 1));
        assert_eq!(cur.dpi[..6], [800, 800, 1600, 3200, 6400, 26000]);
        assert_eq!(st.lock().unwrap().battery.as_ref().unwrap().percent, Some(57));
        assert_eq!(st.lock().unwrap().firmware.as_ref().unwrap().mouse, "5.32.5.0");
        let mut new = cur.clone();
        new.dpi_count = 3;
        new.active_stage = 2;
        new.dpi[1] = 2400;
        new.rate_idx = 4;
        new.debounce_ms = 4;
        new.extras.insert("lod".into(), 2);
        e.apply_settings(&cx, new).unwrap();
        let sent: Vec<u8> = writes(&e).iter().map(|d| d[0] ^ 0xFF).collect();
        assert_eq!(sent, [RY_DPI, RY_POLL, RY_DEBOUNCE, RY_PERF]);
        let b = m.lock().unwrap().block.clone();
        assert_eq!((b[1], b[2], u16le(&b, 6), u16le(&b, 53)), (0x41, 0x20, 2400, 2400));
    }

    #[test]
    fn ry_block_echo_changes_only_what_was_asked() {
        let (mut e, m) = ry_engine(0x4021, VID, 0x100B, "x");
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let before = m.lock().unwrap().block.clone();
        let mut new = cur.clone();
        new.rate_idx = 2;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(writes(&e).len(), 1);
        let after = m.lock().unwrap().block.clone();
        let changed: Vec<usize> = (0..BLOCK).filter(|&i| before[i] != after[i]).collect();
        assert_eq!((changed, after[2]), (vec![2], 0x10));
    }

    #[test]
    fn ry_8000_hz_on_the_cable_and_the_8k_receiver() {
        for (mouse, vid, pid, at) in [(0x4015, VID, 0x4015, 1), (0x4015, VID_RT, 0x1020, 2), (0x4021, VID, 0x1020, 2), (0x4021, VID, 0x100B, 2), (0x4015, VID, 0x100B, 2)] {
            let (mut e, m) = ry_engine(mouse, vid, pid, "x");
            let (cx, st) = testkit::ctx();
            e.read_all(&cx);
            let ok = pid != 0x100B;
            let l = st.lock().unwrap().limits.clone().unwrap();
            assert_eq!((l.rates_hz.unwrap().contains(&8000), l.rates_need_dongle), (ok, (!ok).then(|| vec![8000])));
            let before = m.lock().unwrap().block[at];
            let mut new = st.lock().unwrap().settings.clone().unwrap();
            new.rate_idx = e.caps().rates_hz.iter().position(|&r| r == 8000).unwrap() as u8 + 1;
            assert_eq!(e.apply_settings(&cx, new).is_ok(), ok);
            assert_eq!(m.lock().unwrap().block[at] >> 4, if ok { 5 } else { before >> 4 });
        }
    }

    #[test]
    fn ry_refused_write_is_an_error() {
        let (mut e, m) = ry_engine(0x4015, VID_RT, 0x1020, "x");
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.debounce_ms = 6;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn ry_models_by_id_or_name() {
        let (e, _) = ry_engine(0x00B1, VID_RT, 0x1020, "x");
        assert_eq!((e.caps().dpi_max, e.caps().rates_hz), (42000, &RATES_SINGLE[..]));
        // an empty 0x06: only the product string is left
        let (e, _) = ry_engine(0, VID_RT, 0x1020, "MCHOSE A7 Ultra");
        assert_eq!(e.caps().rates_hz, &RATES_BLOCK[..]);
        let m = Arc::new(Mutex::new(RySim { block: block(), mouse: 0, stuck: false, deaf: 0, left: usize::MAX, last: 0 }));
        for name in ["USB Receiver", "MCHOSE A7 Ultra(RE)"] {
            assert!(Ry::default().identify(&mut ry_sim(&m), VID_RT, 0x1020, name, true).is_none());
        }
        m.lock().unwrap().mouse = 0x4110;
        assert!(Ry::default().identify(&mut ry_sim(&m), VID_RT, 0x1020, "MCHOSE A7 Ultra", true).is_none());
        assert!(Ry::default().identify(&mut ry_sim(&m), VID, 0x4030, "", true).is_none());
    }

    struct V3Sim {
        settings: Vec<u8>,
        table: Vec<u8>,
        lod: u8,
        reported: u16,
    }

    fn v3_world() -> V3Sim {
        let mut table = hex("00 00 04 01 00");
        for d in [400u16, 800, 1600, 3200, 6400, 26000] {
            table.extend(d.to_le_bytes());
        }
        V3Sim { settings: hex("00 31 31 0a 00 45 00 08 08 08 08 08 08 08 08 08 08 08 08"), table, lod: 2, reported: 0x4026 }
    }

    fn reply(cmd: u16, data: &[u8]) -> Vec<u8> {
        let Xfer::Output(id, b) = v3_frame(cmd, data) else { unreachable!() };
        let mut r = vec![id];
        r.extend(b);
        r
    }

    fn v3_sim(m: &Arc<Mutex<V3Sim>>) -> budget::Sim {
        let mut s = budget::Sim::new(v3_allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let b = x.data();
            let cmd = u16::from_le_bytes([b[3], b[4]]);
            let m = a.lock().unwrap();
            let data = match cmd {
                C_INFO => {
                    let mut p = hex("37 38 00 00 03 01 00 04 20 00 01 00 57 00");
                    p[2..4].copy_from_slice(&m.reported.to_le_bytes());
                    p
                }
                C_SETTINGS => m.settings.clone(),
                C_DPI => m.table.clone(),
                C_LOD => vec![m.lod],
                C_VERSION => vec![0, 0x0C],
                _ => return,
            };
            q.push_back(reply(cmd, &data));
        });
        s
    }

    fn v3_engine(m: &Arc<Mutex<V3Sim>>, pid: u16, name: &str) -> Engine<V3> {
        let mut e = mchose_v3();
        let mut s = v3_sim(m);
        let id = e.proto.identify(&mut s, VID, pid, name, true).unwrap();
        e.sim = Some(s);
        e.set_ident(id);
        e
    }

    /// The frames of OpenMouse's v3.test.ts.
    #[test]
    fn v3_frames() {
        let f = v3_frame(C_INFO, &[]);
        assert_eq!(f.data()[..8], [1, 1, 0, 0, 9, 0, 0, 0x08]);
        assert_eq!(f.data().len(), BODY);
        let mut r = reply(C_LOD, &[3]);
        assert_eq!(v3_reply(&r, C_LOD), Some(Ok(vec![3])));
        assert_eq!(v3_reply(&r, C_SETTINGS), None);
        r[9] ^= 0xFF;
        assert_eq!(v3_reply(&r, C_LOD), None);
        r[2] = 0; // no checksum claimed
        assert_eq!(v3_reply(&r, C_LOD), Some(Ok(vec![3])));
        assert_eq!(v3_reply(&reply(0, &[])[..], C_LOD), None);
    }

    #[test]
    fn v3_whitelist_refuses_the_rest() {
        let ok = |c, d: &[u8]| v3_allowed(&v3_frame(c, d));
        for c in [0x0101, 0x0105, 0x0906, 0x0910, 0x090B, 0x09F0, 0x09F5, 0x09A0, 0x010A, 0x010B, 0x0104] {
            assert!(!ok(c, &[0, 0]), "{c:04X}");
        }
        // no write of this protocol leaves the app
        for c in [0x0102, 0x0103, 0x0109] {
            assert!(!ok(c, &[0, 0]) && !ok(c, &v3_world().settings), "{c:04X}");
        }
        let mut f = v3_frame(C_SETTINGS, &[]);
        if let Xfer::Output(_, b) = &mut f {
            b[20] = 1;
        }
        assert!(!v3_allowed(&f));
    }

    #[test]
    fn v3_is_read_only() {
        let m = Arc::new(Mutex::new(v3_world()));
        let mut e = v3_engine(&m, 0x1014, "MCHOSE A7 V3 Ultra+");
        let c = e.caps();
        assert!(c.onboard.read_only && c.onboard.dpi_readonly && !c.buttons && !c.macros && !c.reset);
        assert!(!c.onboard.save_permanent && c.dpi_max == 50000);
        let (cx, st) = testkit::ctx();
        e.read_all(&cx);
        let cur = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx, cur.debounce_ms, cur.extras["lod"]), (4, 2, 3, 8, 2));
        assert_eq!(st.lock().unwrap().battery.as_ref().unwrap().percent, Some(87));
        assert_eq!(st.lock().unwrap().firmware.as_ref().unwrap().mouse, "c");
        let mut new = cur.clone();
        new.debounce_ms = 3;
        assert!(e.apply_settings(&cx, new).is_err());
        let sent = &e.sim.as_ref().unwrap().sent;
        assert!(sent.iter().all(|x| [C_INFO, C_SETTINGS, C_DPI, C_LOD, C_VERSION].contains(&u16::from_le_bytes([x.data()[3], x.data()[4]]))));
    }

    /// A model not in the list: DPI read-only and refused (all of this protocol is read-only). The other protocol has
    /// no unknown-model path at all: a model it does not know is not opened.
    #[test]
    fn unknown_models_cannot_write_dpi() {
        assert!(V3_BASIC.onboard.dpi_readonly && V3_BASIC.onboard.read_only);
        let m = Arc::new(Mutex::new(RySim { block: block(), mouse: 0x4099, stuck: false, deaf: 0, left: 0, last: 0 }));
        let mut s = ry_sim(&m);
        assert!(mchose().proto.identify(&mut s, VID, 0x4015, "x", true).is_none());
        assert!(mchose().proto.identify(&mut s, VID, 0x4099, "x", false).is_none());
    }

    #[test]
    fn ry_failed_write_is_rolled_back_and_reported() {
        for (mouse, pid) in [(0x4015, 0x4015), (0x4021, 0x100B)] {
            let (mut e, m) = ry_engine(mouse, VID, pid, "x");
            let (cx, _) = testkit::ctx();
            let cur = e.fresh_settings(&cx).unwrap().unwrap();
            let before = m.lock().unwrap().block.clone();
            let mut new = cur.clone();
            new.debounce_ms = 6;
            new.extras.insert("lod".into(), 2);
            // lift-off is ignored: the rest has to come back
            m.lock().unwrap().deaf = RY_PERF;
            let err = e.apply_settings(&cx, new.clone()).unwrap_err();
            assert!(err.contains("dikembalikan"), "{err}");
            assert_eq!(m.lock().unwrap().block, before);
            // the mouse takes the change but nothing after it: said in the error
            (m.lock().unwrap().left, m.lock().unwrap().deaf) = (1, 0);
            let err = e.apply_settings(&cx, new).unwrap_err();
            assert!(err.contains("pengembalian gagal"), "{err}");
        }
    }

    #[test]
    fn v3_models_and_family() {
        assert_eq!(v3_model("MCHOSE A7 V3 Pro+", 0).unwrap().0, "A7 V3 Pro+");
        assert_eq!(v3_model("A5 V3 Ultra+ (3955)", 0).unwrap().1.dpi_max, 50000);
        assert!(v3_model("MCHOSE A7 V3 Ultra", 0x4030).is_none());
        assert!(v3_model("MCHOSE V7 Pro", 0x402A).is_none());
        let by_id = v3_model("Receiver", 0x4026).unwrap().1;
        assert!(by_id.dpi_max == 42000 && by_id.extras.is_empty());

        let m = Arc::new(Mutex::new(v3_world()));
        m.lock().unwrap().reported = 0x4042;
        let mut p = V3 { is_mouse: |_, _| true, ..V3::default() };
        let id = p.identify(&mut v3_sim(&m), VID, 0x403D, "MCHOSE A7 V3 Ultra", false).unwrap();
        assert!(!id.known);
        budget::assert_basic(id.caps);
        // not a mouse, the dock, an id of the other protocol: nothing is sent
        let mut s = v3_sim(&m);
        assert!(p.identify(&mut s, VID, DOCK, "", false).is_none());
        assert!(p.identify(&mut s, VID, 0x4015, "", false).is_none());
        p.is_mouse = |_, _| false;
        assert!(p.identify(&mut s, VID, 0x403D, "", false).is_none());
        assert!(s.sent.is_empty());
        assert_eq!(mchose_v3().family(), [(VID, PAGE)]);
        assert!(mchose().family().is_empty());
    }
}
