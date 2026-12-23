// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/endgame-gear/op1.ts, src/drivers/endgame/egg-op1-hid.ts
//! Endgame Gear K26/W26 platform (VID 0x3367): OP1 8K, XM2 8K, OP1 8K Purple Frost, OP1 8K v2 (+ RIN), XM2 8K v2,
//! EL1 (wired 8K) and OP1w 4K / XM2w 4K, v1 and v2 (cable and the shared 0x1970 dongle). Built from OpenMouse's
//! codec and driver, which follow the vendor tools and the USB captures of johanneszab/endgame-op1w; no mouse was
//! tested here, so `verified: false`. Evidence and left-out list: docs/endgame-protocol.md.
//!
//! - transport: FEATURE report 0xA1 (64 bytes, command / status) and 0xA0 (1041 bytes, the whole config). Windows
//!   buffers keep the report id in byte 0, so a buffer index is the config offset OpenMouse uses (`EGG_OFFSET`).
//! - read: command 0x12 (load), then GET 0xA1 or 0xA0 until a config with status 0x01 and sane values arrives.
//! - write, wired 8K: the whole config on 0xA0 with byte 1 = 0x11 (store), then poll 0xA1 for status 0x01.
//! - write, 4K (both generations): the firmware refuses the whole store (0x07); the vendor's block writes 0x14
//!   (sensor), 0x15 (power), 0x16 (buttons, two chunks) carry the changed fields (`eggBlockWrites`).
//! - 0x1970 dongle: command 0x0E (mouse info) names the paired mouse's VID/PID; nothing is written before it answers.
//! - settings: polling divider @21 (Hz = 8000 / divider; 0x80 on a 4K = 1000 Hz with power saving), filter flags
//!   @22 (bit 0 slam-click), LOD @25, angle snap @26, ripple @27 (EL1: bits 0..1, smoothing tuning), motion sync
//!   @28, stage count @30 (1..4), stages @51 + 5i `[split, xLo, xHi, yLo, yHi]`. The mouse does not report which
//!   stage is active, so `active_stage` is always 1 and never written.
//!
//! Sent: 0x12, 0x02 (firmware), 0x0E (mouse info), the store / block writes of the fields above with values the
//! official tools offer. Never: factory reset (0x13), firmware, glass mode, buttons,
//! SPDT / multiclick / handedness, angle tuning, LED, profiles.

use std::thread::sleep;
use std::time::Duration;

use super::{check_settings, Caps, Connect, Ctx, Driver, DpiRange, Extra, Onboard, TOGGLE};
use crate::hid;
use crate::protocol::{Firmware, Settings, DEFAULT_SETTINGS};

pub const VID: u16 = 0x3367;
pub const DONGLE: u16 = 0x1970;
const R_CONFIG: u8 = 0xA0;
const R_COMMAND: u8 = 0xA1;
const OP_FIRMWARE: u8 = 0x02;
const OP_MOUSE_INFO: u8 = 0x0E;
const OP_STORE: u8 = 0x11;
const OP_LOAD: u8 = 0x12;
const OP_SENSOR: u8 = 0x14;
const OP_POWER: u8 = 0x15;
const OP_BUTTONS: u8 = 0x16;
const STATUS_OK: u8 = 0x01;
const STATUS_BUSY: u8 = 0x03;
const CMD_LEN: usize = 64;
const MIN_CONFIG: usize = 131;

const O_DIVIDER: usize = 21;
const O_FILTER: usize = 22;
const O_LOD: usize = 25;
const O_SNAP: usize = 26;
const O_RIPPLE: usize = 27;
const O_SYNC: usize = 28;
const O_LEVELS: usize = 30;
const O_STAGES: usize = 51;
const O_GLASS: usize = 127;
/// Blob offsets sit 16 bytes into the buffer (`eggBlockWrites`).
const BLOB: usize = 16;
const KEEP: u8 = 0;
const POWER_SAVE: u8 = 0x80;
const SLAMCLICK: u8 = 0x01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    V1,
    V2,
    El1,
    W4kV1,
    W4kV2,
}

impl Kind {
    fn wireless(self) -> bool {
        matches!(self, Kind::W4kV1 | Kind::W4kV2)
    }
    fn min_dpi(self) -> u16 {
        match self {
            Kind::V1 | Kind::W4kV1 => 50,
            Kind::V2 | Kind::W4kV2 => 10,
            Kind::El1 => 1,
        }
    }
    /// `eggCpiStep`: v2 sensors take 10 up to 10000 and 50 above; EL1 every value; v1 50.
    fn dpi_ok(self, max: u16, v: u16) -> bool {
        if v < self.min_dpi() || v > max {
            return false;
        }
        match self {
            Kind::V1 | Kind::W4kV1 => v % 50 == 0,
            Kind::V2 | Kind::W4kV2 => v % if v <= 10_000 { 10 } else { 50 } == 0,
            Kind::El1 => true,
        }
    }
}

pub struct Model {
    pub pid: u16,
    pub name: &'static str,
    pub kind: Kind,
    pub max_dpi: u16,
    /// Glass mode exists (`lodGlass`): while it is on, LOD and polling belong to the firmware.
    pub glass: bool,
}

pub const MODELS: &[Model] = &[
    Model { pid: 0x1964, name: "Endgame Gear OP1 8K", kind: Kind::V1, max_dpi: 26_000, glass: false },
    Model { pid: 0x1966, name: "Endgame Gear XM2 8K", kind: Kind::V1, max_dpi: 26_000, glass: false },
    Model { pid: 0x1976, name: "Endgame Gear OP1 8K Purple Frost", kind: Kind::V1, max_dpi: 30_000, glass: true },
    Model { pid: 0x1978, name: "Endgame Gear OP1 8K v2", kind: Kind::V2, max_dpi: 30_000, glass: true },
    Model { pid: 0x1980, name: "Endgame Gear XM2 8K v2", kind: Kind::V2, max_dpi: 30_000, glass: true },
    Model { pid: 0x1988, name: "Endgame Gear EL1", kind: Kind::El1, max_dpi: 40_000, glass: false },
    Model { pid: 0x1972, name: "Endgame Gear OP1w 4K", kind: Kind::W4kV1, max_dpi: 26_000, glass: false },
    Model { pid: 0x1968, name: "Endgame Gear XM2w 4K", kind: Kind::W4kV1, max_dpi: 26_000, glass: false },
    Model { pid: 0x1984, name: "Endgame Gear OP1w 4K v2", kind: Kind::W4kV2, max_dpi: 30_000, glass: true },
    Model { pid: 0x1982, name: "Endgame Gear XM2w 4K v2", kind: Kind::W4kV2, max_dpi: 30_000, glass: true },
];

fn model(pid: u16) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.pid == pid)
}

// ---------- caps ----------

/// Wired 8K: every 8000 / divider rate the tools list.
const RATES_8K: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// These two cannot run motion sync at 8000 Hz (`motionSyncAt8k` false in OpenMouse).
const NO_SYNC_AT_8K: [u16; 2] = [0x1964, 0x1966];
/// `EGG_4K_V1_POLLING_RATES` / `EGG_4K_POLLING_RATES` (125 = the v2's "Office Mode", divider 0x40).
const RATES_4K: [u16; 3] = [1000, 2000, 4000];
const RATES_4K_V2: [u16; 4] = [125, 1000, 2000, 4000];

const LOD_V1: &[(u16, &str)] = &[(0, "0.7 mm"), (1, "1 mm"), (2, "2 mm")];
const LOD_V2: &[(u16, &str)] = &[
    (0, "0.7 mm"),
    (1, "0.8 mm"),
    (2, "0.9 mm"),
    (3, "1.0 mm"),
    (4, "1.1 mm"),
    (5, "1.2 mm"),
    (6, "1.3 mm"),
    (7, "1.4 mm"),
    (8, "1.5 mm"),
    (9, "1.6 mm"),
    (10, "1.7 mm"),
];
/// EL1 Configuration Tool v1.01 (0x40f040) writes sensor register values.
const LOD_EL1: &[(u16, &str)] = &[(0xC2, "0.7 mm"), (0xC7, "1.0 mm"), (0xCE, "1.2 mm"), (0xD2, "1.5 mm"), (0xD9, "1.7 mm")];
/// The 4K v1 tool stores whole millimetres.
const LOD_4K: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];

macro_rules! extras {
    ($name:ident, $lod:expr) => {
        static $name: [Extra; 5] = [
            Extra { key: "lod", label: "Lift-off distance", options: $lod },
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "slamclick", label: "Filter slam-click", options: TOGGLE },
        ];
    };
}
extras!(EXTRAS_V1, LOD_V1);
extras!(EXTRAS_V2, LOD_V2);
extras!(EXTRAS_EL1, LOD_EL1);
extras!(EXTRAS_4K, LOD_4K);

static RANGES_V2: [DpiRange; 2] = [DpiRange { min: 10, max: 10_000, step: 10 }, DpiRange { min: 10_050, max: 30_000, step: 50 }];

#[allow(clippy::too_many_arguments)]
const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi: (u16, u16, u16),
    ranges: &'static [DpiRange],
    rates: &'static [u16],
    extras: &'static [Extra],
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz: rates,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: ranges,
        max_stages: 4,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        // OpenMouse reads no battery on these, not even through the 4K dongle
        battery: false,
        extras,
        reset: false,
        onboard: Onboard { stages_editable: true, ..super::NO_ONBOARD },
        official_app: Some("Endgame Gear"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

const IDS_8K: [(u16, u16); 3] = [(VID, 0x1964), (VID, 0x1966), (VID, 0x1976)];
const IDS_8K_V2: [(u16, u16); 2] = [(VID, 0x1978), (VID, 0x1980)];
const IDS_EL1: [(u16, u16); 1] = [(VID, 0x1988)];
const IDS_4K: [(u16, u16); 3] = [(VID, 0x1972), (VID, 0x1968), (VID, DONGLE)];
const IDS_4K_V2: [(u16, u16); 3] = [(VID, 0x1984), (VID, 0x1982), (VID, DONGLE)];

pub static CAPS_8K: Caps = caps(
    "egg-8k",
    "Endgame Gear OP1 8K / XM2 8K",
    &["Endgame Gear OP1 8K", "Endgame Gear XM2 8K", "Endgame Gear OP1 8K Purple Frost"],
    (50, 30_000, 50),
    &[],
    &RATES_8K,
    &EXTRAS_V1,
    &IDS_8K,
);
pub static CAPS_8K_V2: Caps = caps(
    "egg-8k-v2",
    "Endgame Gear OP1 8K v2 / XM2 8K v2",
    &["Endgame Gear OP1 8K v2", "Endgame Gear OP1 8K v2 RIN", "Endgame Gear XM2 8K v2"],
    (10, 30_000, 10),
    &RANGES_V2,
    &RATES_8K,
    &EXTRAS_V2,
    &IDS_8K_V2,
);
pub static CAPS_EL1: Caps = caps("egg-el1", "Endgame Gear EL1", &["Endgame Gear EL1"], (1, 40_000, 1), &[], &RATES_8K, &EXTRAS_EL1, &IDS_EL1);
pub static CAPS_4K: Caps = caps(
    "egg-4k",
    "Endgame Gear OP1w 4K / XM2w 4K",
    &["Endgame Gear OP1w 4K", "Endgame Gear XM2w 4K"],
    (50, 26_000, 50),
    &[],
    &RATES_4K,
    &EXTRAS_4K,
    &IDS_4K,
);
pub static CAPS_4K_V2: Caps = caps(
    "egg-4k-v2",
    "Endgame Gear OP1w 4K v2 / XM2w 4K v2",
    &["Endgame Gear OP1w 4K v2", "Endgame Gear XM2w 4K v2"],
    (10, 30_000, 10),
    &RANGES_V2,
    &RATES_4K_V2,
    &EXTRAS_V2,
    &IDS_4K_V2,
);

pub struct Group {
    pub caps: &'static Caps,
    pub kind: Kind,
}

pub static EGG_8K: Group = Group { caps: &CAPS_8K, kind: Kind::V1 };
pub static EGG_8K_V2: Group = Group { caps: &CAPS_8K_V2, kind: Kind::V2 };
pub static EGG_EL1: Group = Group { caps: &CAPS_EL1, kind: Kind::El1 };
pub static EGG_4K: Group = Group { caps: &CAPS_4K, kind: Kind::W4kV1 };
pub static EGG_4K_V2: Group = Group { caps: &CAPS_4K_V2, kind: Kind::W4kV2 };

impl Group {
    fn lod(&self) -> &'static [(u16, &'static str)] {
        match self.kind {
            Kind::V1 => LOD_V1,
            Kind::V2 | Kind::W4kV2 => LOD_V2,
            Kind::El1 => LOD_EL1,
            Kind::W4kV1 => LOD_4K,
        }
    }

    fn rate_hz(&self, div: u8) -> Option<u16> {
        if self.kind.wireless() && div == POWER_SAVE {
            return Some(1000);
        }
        (div != 0 && 8000 % div as u16 == 0).then(|| 8000 / div as u16)
    }

    fn divider_ok(&self, div: u8) -> bool {
        div != 0 && self.caps.rates_hz.iter().any(|&r| 8000 / r == div as u16)
    }
}

// ---------- config ----------

fn u16le(b: &[u8], o: usize) -> u16 {
    b[o] as u16 | (b[o + 1] as u16) << 8
}

fn glass_on(m: &Model, cfg: &[u8]) -> bool {
    m.glass && cfg.get(O_GLASS).is_some_and(|&g| g != 0)
}

/// A config reply OpenMouse accepts (`isValidConfig`).
fn config_ok(m: &Model, cfg: &[u8]) -> bool {
    cfg.len() >= MIN_CONFIG
        && cfg[1] == STATUS_OK
        && (1..=4).contains(&cfg[O_LEVELS])
        && cfg[O_DIVIDER] != 0
        && m.kind.dpi_ok(m.max_dpi, u16le(cfg, O_STAGES + 1))
}

pub fn parse(g: &Group, m: &Model, cfg: &[u8]) -> Settings {
    let mut s = DEFAULT_SETTINGS;
    let levels = cfg[O_LEVELS].clamp(1, 4);
    s.dpi_count = levels;
    s.active_stage = 1;
    s.dpi = [0; crate::protocol::STAGES];
    for i in 0..4 {
        s.dpi[i] = u16le(cfg, O_STAGES + 5 * i + 1);
    }
    s.rate_idx = g.rate_hz(cfg[O_DIVIDER]).and_then(|hz| g.caps.rates_hz.iter().position(|&r| r == hz)).map_or(KEEP, |i| i as u8 + 1);
    s.debounce_ms = 0;
    s.scroll_reversed = false;
    s.extras.clear();
    if !glass_on(m, cfg) && g.lod().iter().any(|(v, _)| *v == cfg[O_LOD] as u16) {
        s.extras.insert("lod".into(), cfg[O_LOD] as u16);
    }
    s.extras.insert("motion_sync".into(), (cfg[O_SYNC] != 0) as u16);
    s.extras.insert("angle_snap".into(), (cfg[O_SNAP] != 0) as u16);
    let ripple = if g.kind == Kind::El1 { cfg[O_RIPPLE] & 3 == 1 } else { cfg[O_RIPPLE] != 0 };
    s.extras.insert("ripple".into(), ripple as u16);
    s.extras.insert("slamclick".into(), (cfg[O_FILTER] & SLAMCLICK != 0) as u16);
    s
}

/// The config with `new` written in; only the fields `new` changes against `cur`.
fn patch(g: &Group, m: &Model, cfg: &[u8], cur: &Settings, new: &Settings) -> Result<Vec<u8>, String> {
    let mut out = cfg.to_vec();
    let glass = glass_on(m, cfg);
    if new.dpi_count != cur.dpi_count {
        out[O_LEVELS] = new.dpi_count;
    }
    for i in 0..new.dpi_count as usize {
        let o = O_STAGES + 5 * i;
        if new.dpi[i] != u16le(cfg, o + 1) || u16le(cfg, o + 1) != u16le(cfg, o + 3) {
            if new.dpi[i] == cur.dpi[i] && i < cur.dpi_count as usize {
                continue; // a split X/Y stage the user did not touch stays as the mouse has it
            }
            if !m.kind.dpi_ok(m.max_dpi, new.dpi[i]) {
                return Err(format!("DPI {} tidak didukung {}", new.dpi[i], m.name));
            }
            let v = new.dpi[i];
            out[o..o + 5].copy_from_slice(&[0, v as u8, (v >> 8) as u8, v as u8, (v >> 8) as u8]);
        }
    }
    if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
        if glass {
            return Err("Glass Mode aktif: polling rate diatur firmware".into());
        }
        let hz = g.caps.rates_hz[new.rate_idx as usize - 1];
        out[O_DIVIDER] = (8000 / hz) as u8;
    }
    let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
    if let Some(v) = changed("lod") {
        if glass {
            return Err("Glass Mode aktif: lift-off distance diatur firmware".into());
        }
        out[O_LOD] = v as u8;
    }
    if let Some(v) = changed("motion_sync") {
        out[O_SYNC] = v as u8;
    }
    if NO_SYNC_AT_8K.contains(&m.pid) && out[O_DIVIDER] == 1 && out[O_SYNC] != 0 && (out[O_DIVIDER], out[O_SYNC]) != (cfg[O_DIVIDER], cfg[O_SYNC]) {
        return Err("Motion sync tidak bisa jalan di 8000 Hz pada mouse ini. Matikan motion sync dulu, atau pilih polling lain.".into());
    }
    if let Some(v) = changed("angle_snap") {
        out[O_SNAP] = v as u8;
    }
    if let Some(v) = changed("ripple") {
        out[O_RIPPLE] = if g.kind == Kind::El1 { (cfg[O_RIPPLE] & !3) | v as u8 } else { v as u8 };
    }
    if let Some(v) = changed("slamclick") {
        out[O_FILTER] = if v == 1 { cfg[O_FILTER] | SLAMCLICK } else { cfg[O_FILTER] & !SLAMCLICK };
    }
    Ok(out)
}

/// The whitelist for config writes: `new` differs from the read `base` only in proven fields, with offered values.
pub fn diff_ok(g: &Group, m: &Model, base: &[u8], new: &[u8]) -> bool {
    if base.len() != new.len() || new.len() < MIN_CONFIG {
        return false;
    }
    let bool_ok = |v: u8| v <= 1;
    for (i, (&a, &b)) in base.iter().zip(new.iter()).enumerate() {
        if a == b {
            continue;
        }
        let ok = match i {
            O_DIVIDER => g.divider_ok(b),
            O_FILTER => a ^ b == SLAMCLICK,
            O_LOD => g.lod().iter().any(|(v, _)| *v == b as u16),
            O_SNAP | O_SYNC => bool_ok(b),
            O_RIPPLE if g.kind == Kind::El1 => (a ^ b) & !3 == 0 && b & 3 <= 1,
            O_RIPPLE => bool_ok(b),
            O_LEVELS => (1..=4).contains(&b),
            o if (O_STAGES..O_STAGES + 20).contains(&o) => true, // checked per stage below
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    (0..4).all(|s| {
        let o = O_STAGES + 5 * s;
        base[o..o + 5] == new[o..o + 5] || (new[o] == 0 && u16le(new, o + 1) == u16le(new, o + 3) && m.kind.dpi_ok(m.max_dpi, u16le(new, o + 1)))
    })
}

/// The vendor's 4K block writes (`eggBlockWrites`): (command, declared length, chunk, payload).
pub fn block_writes(cfg: &[u8], glass: bool) -> Vec<(u8, u8, u8, Vec<u8>)> {
    let at = |o: usize| cfg[BLOB + o];
    let mut sensor = vec![at(0x07), at(0x08), at(0x09), at(0x0A), at(0x0B), at(0x01), at(0x0E), at(0x0D)];
    sensor.extend_from_slice(&cfg[BLOB + 0x23..BLOB + 0x37]);
    let mut power = vec![at(0x0C), at(0x05), at(0x06), at(0x04)];
    power.extend((0..5).map(|b| at(0x3D + b * 7)));
    power.push(at(0x03));
    if glass {
        power.push(at(0x6F));
    }
    let buttons = &cfg[BLOB + 0x37..BLOB + 0x6F];
    vec![
        (OP_SENSOR, 28, 0, sensor),
        (OP_POWER, 10, 0, power),
        (OP_BUTTONS, 28, 1, buttons[..28].to_vec()),
        (OP_BUTTONS, 28, 2, buttons[28..].to_vec()),
    ]
}

/// A 0xA1 command buffer (without the report id): op, header, payload at offset 15.
pub fn command(op: u8, header: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut c = vec![0u8; CMD_LEN - 1];
    c[0] = op;
    c[1..1 + header.len()].copy_from_slice(header);
    c[15..15 + payload.len()].copy_from_slice(payload);
    c
}

/// The whitelist for plain commands: load, firmware and mouse info, all other bytes zero.
pub fn plain_ok(c: &[u8]) -> bool {
    matches!(c.first(), Some(&(OP_LOAD | OP_FIRMWARE | OP_MOUSE_INFO))) && c[1..].iter().all(|&b| b == 0)
}

/// `eggFormatFirmwareVersion`: BCD patch / major bytes.
pub fn firmware_version(b: &[u8]) -> Option<String> {
    let bcd = |v: u8| (v >> 4 <= 9 && v & 15 <= 9).then(|| (v >> 4) * 10 + (v & 15));
    for o in [17usize, 16, 18, 2, 4, 6] {
        let (Some(&p), Some(&j)) = (b.get(o), b.get(o + 1)) else { continue };
        if let (Some(p), Some(j)) = (bcd(p), bcd(j)) {
            if j > 0 {
                return Some(format!("V{j}.{p:02}"));
            }
        }
    }
    None
}

// ---------- driver ----------

pub struct EggOp1 {
    group: &'static Group,
    dev: Option<hid::Device>,
    present: Vec<(u16, u16)>,
    model: Option<&'static Model>,
    dongle: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl EggOp1 {
    pub fn new(group: &'static Group) -> Self {
        EggOp1 {
            group,
            dev: None,
            present: Vec::new(),
            model: None,
            dongle: false,
            #[cfg(test)]
            sim: None,
        }
    }

    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        self.group.caps.usb_ids.iter().copied().filter(|id| ids.contains(id)).collect()
    }

    fn pause(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    fn set(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.set(id, data);
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(id, data)
    }

    fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.get(id));
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(id)
    }

    fn send_plain(&mut self, op: u8) -> Result<(), String> {
        let c = command(op, &[], &[]);
        if !plain_ok(&c) {
            return Err(format!("perintah {op:02X} tidak ada di whitelist Endgame Gear"));
        }
        self.set(R_COMMAND, &c)
    }

    /// `pollCommandOk`: status 0x01 = done, 0x03 = busy, anything else after two tries = refused.
    fn poll_ok(&mut self, tries: u32) -> bool {
        let mut back = 60;
        for n in 0..tries {
            let s = self.get(R_COMMAND).ok().and_then(|r| r.get(1).copied());
            if s == Some(STATUS_OK) {
                return true;
            }
            if s != Some(STATUS_BUSY) && n > 1 {
                return false;
            }
            self.pause(back);
            back = (back * 2).min(400);
        }
        false
    }

    fn read_config(&mut self) -> Result<Vec<u8>, String> {
        let m = self.model.ok_or("model mouse belum dikenali")?;
        for _ in 0..3 {
            self.send_plain(OP_LOAD)?;
            self.pause(80);
            let mut back = 60;
            for _ in 0..6 {
                for id in [R_COMMAND, R_CONFIG] {
                    if let Ok(mut c) = self.get(id) {
                        if config_ok(m, &c) {
                            c[0] = R_CONFIG;
                            return Ok(c);
                        }
                    }
                }
                self.pause(back);
                back = (back * 2).min(400);
            }
        }
        Err("mouse tidak mengirim konfigurasi".into())
    }

    fn firmware(&mut self) -> Option<String> {
        self.send_plain(OP_FIRMWARE).ok()?;
        self.pause(50);
        let mut best = None;
        for n in 0..5 {
            let r = self.get(R_COMMAND).ok()?;
            let v = firmware_version(&r);
            if v.is_some() {
                best = v.clone();
            }
            if r.get(1) == Some(&STATUS_OK) && v.is_some() {
                return v;
            }
            self.pause(50 * (n + 1));
        }
        best
    }

    /// `identifyPairedMouse`: the paired mouse's PID through the 0x1970 dongle; None while it does not answer.
    fn paired_pid(&mut self) -> Option<u16> {
        self.send_plain(OP_MOUSE_INFO).ok()?;
        self.pause(150);
        for n in 0..3 {
            let r = self.get(R_COMMAND).ok()?;
            if r.len() >= 20 && r[1] == STATUS_OK && u16le(&r, 16) == VID {
                return Some(u16le(&r, 18));
            }
            if r.get(1) != Some(&STATUS_BUSY) && r.get(1) != Some(&STATUS_OK) {
                return None;
            }
            self.pause(200 * (n + 1));
        }
        None
    }

    /// Writes `new` (checked against `base` by the whitelist) the way this model takes it.
    fn store(&mut self, base: &[u8], new: &[u8], undo: bool) -> Result<(), String> {
        let m = self.model.ok_or("model mouse belum dikenali")?;
        if !undo && !diff_ok(self.group, m, base, new) {
            return Err("perubahan konfigurasi tidak ada di whitelist Endgame Gear".into());
        }
        if m.kind.wireless() {
            let glass = m.glass;
            let old = block_writes(base, glass);
            let writes = block_writes(new, glass);
            let changed: Vec<u8> = writes.iter().zip(&old).filter(|(w, o)| w.3 != o.3).map(|(w, _)| w.0).collect();
            for (op, len, chunk, payload) in writes.into_iter().filter(|w| changed.contains(&w.0)) {
                let c = command(op, &[0x0F, len, 0, 0, chunk], &payload);
                self.set(R_COMMAND, &c)?;
                self.pause(150);
                if !self.poll_ok(8) {
                    return Err("mouse tidak mengonfirmasi penulisan".into());
                }
            }
            return Ok(());
        }
        let mut frame = new[1..].to_vec();
        frame[0] = OP_STORE;
        self.set(R_CONFIG, &frame)?;
        self.pause(300);
        if self.poll_ok(8) {
            Ok(())
        } else {
            Err("mouse tidak mengonfirmasi penulisan".into())
        }
    }

    fn publish(&self, cx: &Ctx, s: Settings) {
        cx.update(|st| {
            st.settings = Some(s);
            st.responding = true;
            st.error = None;
        });
    }

    fn read_settings(&mut self) -> Result<(Vec<u8>, Settings), String> {
        let m = self.model.ok_or("model mouse belum dikenali")?;
        let cfg = self.read_config()?;
        let s = parse(self.group, m, &cfg);
        Ok((cfg, s))
    }

    /// Opens the first collection of `pid` with a 64-byte-or-larger feature report that answers like an OP1-8K mouse
    /// of this group. Some(Err) = present but could not be opened.
    fn open(&mut self, pid: u16) -> Option<Result<(), String>> {
        let mut why = None;
        for (path, c) in hid::collections(VID, pid) {
            if c.feature_len < CMD_LEN as u16 {
                continue;
            }
            match hid::Device::open_shared(&path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    why = Some(Err(format!("gagal membuka device: {e}")));
                    continue;
                }
            }
            if self.identify(pid) {
                return Some(Ok(()));
            }
            self.dev = None;
            self.model = None;
        }
        why
    }

    /// The model behind `pid` belongs to this group and its config reads back as one.
    fn identify(&mut self, pid: u16) -> bool {
        self.dongle = pid == DONGLE;
        let id = if self.dongle { self.paired_pid() } else { Some(pid) };
        let Some(m) = id.and_then(model).filter(|m| m.kind == self.group.kind) else { return false };
        self.model = Some(m);
        self.read_config().is_ok()
    }
}

impl Driver for EggOp1 {
    fn caps(&self) -> &'static Caps {
        self.group.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let mut present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        // the cable reaches the mouse directly even while the dongle is plugged in
        present.sort_by_key(|id| id.1 == DONGLE);
        let mut last = None;
        for &(_, pid) in &present.clone() {
            match self.open(pid) {
                Some(Ok(())) => {
                    let m = self.model.expect("identified");
                    self.present = present;
                    let fw = self.firmware().unwrap_or_default();
                    let dongle = self.dongle;
                    let wired = !m.kind.wireless();
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = !dongle;
                        s.mode = Some(if dongle { "2.4G" } else { "USB" }.into());
                        s.error = None;
                        s.battery_none = wired;
                        s.firmware = Some(Firmware { name: m.name.into(), receiver: String::new(), mouse: fw, model: m.name.into(), max_dpi: m.max_dpi });
                    });
                    return Connect::Ok;
                }
                Some(Err(e)) => last = Some(e),
                None => {}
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
            return self.model.is_some();
        }
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.model = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_settings() {
            Ok((_, s)) => self.publish(cx, s),
            Err(e) => cx.update(|st| {
                st.responding = false;
                st.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<crate::protocol::Battery> {
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (_, s) = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, s.clone());
        Ok(Some(s))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model.ok_or("model mouse belum dikenali")?;
        let (cfg, cur) = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        let fix = |s: &Settings| {
            let mut c = s.clone();
            if c.rate_idx == KEEP {
                c.rate_idx = 1;
            }
            // the active stage is not known to the mouse's config: whatever the window sends is accepted, not written
            c.active_stage = 1;
            c
        };
        check_settings(self.group.caps, m.max_dpi, &fix(&new), &fix(&cur))?;
        let want = patch(self.group, m, &cfg, &cur, &new)?;
        if want == cfg {
            return Ok(());
        }
        let sent = self.store(&cfg, &want, false);
        let back = self.read_config();
        let ok = sent.is_ok() && back.as_ref().is_ok_and(|b| b[2..] == want[2..]);
        if !ok {
            // roll back to what was read, the same way it was written
            let now = back.clone().unwrap_or_else(|_| want.clone());
            let _ = self.store(&now, &cfg, true);
        }
        if let Ok((_, s)) = self.read_settings() {
            self.publish(cx, s);
        }
        sent?;
        back.map_err(|e| format!("baca ulang setting gagal: {e}"))?;
        if !ok {
            return Err("mouse tidak menyimpan setting (dibaca ulang berbeda); dikembalikan".into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::device::State;
    use std::sync::{Arc, Mutex};

    /// Config blob of a cabled OP1w 4K v2 (firmware V1.07) from OpenMouse's egg-op1-hid.test.ts: 1000 Hz, LOD 1.7 mm,
    /// one 1600 CPI stage.
    pub const REPORTED_BLOB: [u8; 111] = [
        0x00, 0x00, 0x00, 0x03, 0x01, 0x08, 0x21, 0x00, 0x01, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x01, 0xff, 0xff, 0x00, 0x01, 0x01, 0x00,
        0x00, 0xff, 0x01, 0x02, 0xff, 0x00, 0x00, 0x01, 0x03, 0x00, 0xff, 0x00, 0x01, 0x04, 0x00, 0x40, 0x06, 0x40, 0x06, 0x00, 0x20,
        0x03, 0x20, 0x03, 0x00, 0x40, 0x06, 0x40, 0x06, 0x00, 0x80, 0x0c, 0x80, 0x0c, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00,
        0x02, 0x00, 0x00, 0x00, 0x00, 0xf0, 0x00, 0x04, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00, 0x08, 0x00,
        0x08, 0x00, 0x00, 0x00, 0x00, 0x08, 0x09, 0xf1, 0x00, 0x00, 0x00, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x08, 0x01,
        0xff, 0x00, 0x00, 0x00, 0x00, 0x08,
    ];

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
    }

    /// An OP1 mouse after OpenMouse's `fake4kV2`: wired 8K mice take the whole store, 4K mice refuse it (0x07) and
    /// apply the block writes with the layout of re/PROTOCOL.md section 4, written out independently.
    pub struct Sim {
        pub blob: Vec<u8>,
        pub four_k: bool,
        /// The mouse ignores writes (keeps its config) but acknowledges them.
        pub keep: bool,
        pub paired: Option<u16>,
        pub reply: Vec<u8>,
        pub writes: Vec<String>,
        pub stores: u32,
    }

    impl Sim {
        pub fn new(four_k: bool) -> Self {
            let mut blob = vec![0u8; 1025];
            blob[..REPORTED_BLOB.len()].copy_from_slice(&REPORTED_BLOB);
            Sim { blob, four_k, keep: false, paired: None, reply: vec![R_COMMAND; 64], writes: Vec::new(), stores: 0 }
        }

        fn answer(&mut self, status: u8, extra: &[(usize, u8)]) {
            self.reply = vec![0u8; 64];
            self.reply[0] = R_COMMAND;
            self.reply[1] = status;
            for &(i, v) in extra {
                self.reply[i] = v;
            }
        }

        pub fn set(&mut self, id: u8, b: &[u8]) {
            if id == R_CONFIG {
                self.stores += 1;
                if self.four_k {
                    return self.answer(0x07, &[]);
                }
                assert_eq!(b[0], OP_STORE);
                if !self.keep {
                    // buffer index = blob offset + 16; b has no report id
                    self.blob.copy_from_slice(&b[BLOB - 1..BLOB - 1 + 1025]);
                }
                return self.answer(STATUS_OK, &[]);
            }
            let (op, chunk, p) = (b[0], b[5], &b[15..]);
            match op {
                OP_LOAD => return self.answer(STATUS_OK, &[]),
                OP_FIRMWARE => return self.answer(STATUS_OK, &[(17, 0x07), (18, 0x01)]),
                OP_MOUSE_INFO => {
                    return match self.paired {
                        None => self.answer(0x08, &[]),
                        Some(pid) => self.answer(STATUS_OK, &[(16, 0x67), (17, 0x33), (18, pid as u8), (19, (pid >> 8) as u8)]),
                    }
                }
                _ => {}
            }
            self.writes.push(format!("{} | {}", hex(&b[..6]), hex(&p[..if op == OP_POWER { 11 } else { 28 }])));
            if !self.keep {
                match op {
                    OP_SENSOR => {
                        for (i, o) in [0x07, 0x08, 0x09, 0x0a, 0x0b, 0x01, 0x0e, 0x0d].iter().enumerate() {
                            self.blob[*o] = p[i];
                        }
                        self.blob[0x23..0x37].copy_from_slice(&p[8..28]);
                    }
                    OP_POWER => {
                        for (i, o) in [0x0c, 0x05, 0x06, 0x04, 0x3d, 0x44, 0x4b, 0x52, 0x59, 0x03, 0x6f].iter().enumerate() {
                            self.blob[*o] = p[i];
                        }
                    }
                    OP_BUTTONS => self.blob[0x37 + (chunk as usize - 1) * 28..][..28].copy_from_slice(&p[..28]),
                    _ => panic!("unexpected command {op:02X}"),
                }
            }
            self.answer(STATUS_OK, &[]);
        }

        pub fn get(&mut self, id: u8) -> Vec<u8> {
            if id == R_COMMAND {
                return self.reply.clone();
            }
            let mut c = vec![0u8; 1041];
            c[0] = R_CONFIG;
            c[1] = STATUS_OK;
            c[BLOB..BLOB + 1025].copy_from_slice(&self.blob);
            c
        }
    }

    fn ctx() -> (Ctx, Arc<Mutex<State>>) {
        let shared = Arc::new(Mutex::new(State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    fn driver(g: &'static Group, pid: u16, sim: Sim) -> EggOp1 {
        let mut d = EggOp1::new(g);
        d.sim = Some(sim);
        assert!(d.identify(pid), "identify {pid:04X}");
        d
    }

    /// Byte for byte the vendor's 1000 -> 2000 Hz block (OpenMouse capture 07) and its DPI 800 sensor block.
    #[test]
    fn block_writes_match_vendor_capture() {
        let (cx, st) = ctx();
        let mut d = driver(&EGG_4K_V2, 0x1984, Sim::new(true));
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.dpi[0]), (2, 1, 1600));
        assert_eq!(s.extras["lod"], 10, "1.7 mm");
        let mut new = s.clone();
        new.rate_idx = 3;
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().writes, vec!["15 0f 0a 00 00 00 | 00 04 21 01 f0 f0 08 08 08 03 00"]);
        d.sim.as_mut().unwrap().writes.clear();
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.dpi[0] = 800;
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(
            d.sim.as_ref().unwrap().writes,
            vec!["14 0f 1c 00 00 00 | 00 01 0a 00 00 00 01 00 00 20 03 20 03 00 20 03 20 03 00 40 06 40 06 00 80 0c 80 0c"]
        );
        assert_eq!(d.sim.as_ref().unwrap().stores, 0, "never the whole-blob store on a 4K");
        assert_eq!(st.lock().unwrap().settings.as_ref().unwrap().dpi[0], 800);
    }

    #[test]
    fn dongle_waits_for_the_paired_mouse() {
        let mut d = EggOp1::new(&EGG_4K_V2);
        d.sim = Some(Sim::new(true));
        assert!(!d.identify(DONGLE), "asleep: nothing claimed");
        d.sim.as_mut().unwrap().paired = Some(0x1972);
        assert!(!d.identify(DONGLE), "a v1 belongs to the other group");
        let mut v1 = EggOp1::new(&EGG_4K);
        let mut sim = Sim::new(true);
        sim.paired = Some(0x1972);
        sim.blob[0x09] = 2;
        v1.sim = Some(sim);
        assert!(v1.identify(DONGLE));
        assert_eq!(v1.model.unwrap().name, "Endgame Gear OP1w 4K");
        let (cx, st) = ctx();
        v1.read_all(&cx);
        assert_eq!(st.lock().unwrap().settings.as_ref().unwrap().extras["lod"], 2);
        // the v1 power block carries no glass byte (10 bytes)
        let cfg = v1.sim.as_mut().unwrap().get(R_CONFIG);
        assert_eq!(block_writes(&cfg, false)[1].3.len(), 10);
    }

    #[test]
    fn wired_store_and_rollback() {
        let (cx, st) = ctx();
        let mut sim = Sim::new(false);
        sim.blob[0x05] = 1; // 8000 Hz
        sim.blob[O_SYNC - BLOB] = 0;
        let mut d = driver(&EGG_8K, 0x1964, sim);
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!(s.rate_idx, 7);
        // no motion sync at 8000 Hz on this one
        let mut new = s.clone();
        new.extras.insert("motion_sync".into(), 1);
        assert!(d.apply_settings(&cx, new).unwrap_err().contains("8000"));
        assert_eq!(d.sim.as_ref().unwrap().stores, 0);
        let mut new = s.clone();
        new.rate_idx = 6;
        new.dpi_count = 2;
        new.dpi[1] = 3200;
        new.extras.insert("motion_sync".into(), 1);
        new.extras.insert("slamclick".into(), 0);
        new.extras.insert("lod".into(), 2);
        d.apply_settings(&cx, new).unwrap();
        let b = &d.sim.as_ref().unwrap().blob;
        assert_eq!((b[O_LEVELS - BLOB], b[O_SYNC - BLOB], b[O_FILTER - BLOB] & 1, b[O_LOD - BLOB]), (2, 1, 0, 2));
        assert_eq!(b[O_DIVIDER - BLOB], 2);
        assert_eq!(d.sim.as_ref().unwrap().stores, 1);
        // now motion sync is on: 8000 Hz is refused until it is off
        let mut fast = st.lock().unwrap().settings.clone().unwrap();
        fast.rate_idx = 7;
        assert!(d.apply_settings(&cx, fast.clone()).is_err());
        fast.extras.insert("motion_sync".into(), 0);
        d.apply_settings(&cx, fast).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().blob[O_DIVIDER - BLOB], 1);
        // a mouse that keeps its old config: the write is reported, State shows what the mouse has
        d.sim.as_mut().unwrap().keep = true;
        let mut again = st.lock().unwrap().settings.clone().unwrap();
        again.rate_idx = 4;
        assert!(d.apply_settings(&cx, again).is_err());
        assert_eq!(st.lock().unwrap().settings.as_ref().unwrap().rate_idx, 7);
    }

    #[test]
    fn whitelist_and_ranges() {
        assert!(plain_ok(&command(OP_LOAD, &[], &[])));
        assert!(plain_ok(&command(OP_MOUSE_INFO, &[], &[])));
        for op in [0x13u8, OP_STORE, 0x01, 0x03, 0x20] {
            assert!(!plain_ok(&command(op, &[], &[])), "{op:02X}");
        }
        let m = model(0x1978).unwrap();
        let mut base = Sim::new(false).get(R_CONFIG);
        base[O_GLASS] = 0;
        let mut n = base.clone();
        n[O_DIVIDER] = 1; // 8000 Hz
        assert!(diff_ok(&EGG_8K_V2, m, &base, &n) && !diff_ok(&EGG_4K_V2, m, &base, &n));
        n[O_DIVIDER] = 2; // 4000 Hz
        assert!(diff_ok(&EGG_8K_V2, m, &base, &n));
        n[O_GLASS] = 1;
        assert!(!diff_ok(&EGG_8K_V2, m, &base, &n), "glass mode is never written");
        let mut r = base.clone();
        r[0x42] ^= 1; // a button byte
        assert!(!diff_ok(&EGG_8K_V2, m, &base, &r));
        assert!(Kind::V2.dpi_ok(30_000, 1_610) && !Kind::V2.dpi_ok(30_000, 1_605));
        assert!(Kind::V2.dpi_ok(30_000, 10_050) && !Kind::V2.dpi_ok(30_000, 10_020));
        assert!(Kind::El1.dpi_ok(40_000, 1_603) && !Kind::El1.dpi_ok(40_000, 40_001));
        assert!(!Kind::V1.dpi_ok(26_000, 30_000));
        for c in [&CAPS_8K, &CAPS_8K_V2, &CAPS_EL1, &CAPS_4K, &CAPS_4K_V2] {
            assert_eq!(c.rates_hz.contains(&8000), c.id.contains("8k") || c.id == "egg-el1", "{}", c.id);
            assert!(!c.verified && !c.buttons && !c.onboard.save_permanent);
        }
        assert_eq!(firmware_version(&[0u8; 20]), None);
        let mut v = [0u8; 20];
        (v[17], v[18]) = (0x37, 0x01);
        assert_eq!(firmware_version(&v).as_deref(), Some("V1.37"));
    }

    #[test]
    fn el1_lod_and_smoothing_bits() {
        let (cx, st) = ctx();
        let mut sim = Sim::new(false);
        sim.blob[0x09] = 0xC7;
        sim.blob[0x0b] = 0xA6; // smoothing "Force Off" (bits 10) with CPI downshift bits 01
        sim.blob[0x23 + 1] = 0x40;
        let mut d = driver(&EGG_EL1, 0x1988, sim);
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.extras["lod"], s.extras["ripple"]), (0xC7, 0));
        let mut new = s.clone();
        new.extras.insert("ripple".into(), 1);
        new.extras.insert("lod".into(), 0xD9);
        new.dpi[0] = 1603;
        d.apply_settings(&cx, new).unwrap();
        let b = &d.sim.as_ref().unwrap().blob;
        assert_eq!((b[0x0b], b[0x09]), (0xA5, 0xD9), "only the ripple bits change");
        assert_eq!(u16le(b, 0x24), 1603);
    }
}
