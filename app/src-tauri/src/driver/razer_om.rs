// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/razer/devices.ts, src/razer/codec.ts, src/drivers/razer/hid.ts,
// src/drivers/razer/viper-hid.ts, src/drivers/razer/viper-mini-hid.ts, src/drivers/razer/cobra-hid.ts
//! The Razer mice OpenMouse drives and razer.rs does not, and Razer mice no list has yet. Same 90-byte feature report
//! as razer.rs (frames and replies are its `frame` / `parse_reply`), but OpenMouse's commands and argument bytes, with
//! one fixed transaction id per product. See docs/razer-protocol.md.
//!
//! Read: firmware, DPI, DPI stages, polling (both commands), battery, sleep, low power limit, lift-off, scroll wheel,
//! light brightness, buttons. Written, only the field the user changed, read back and undone on a mismatch: those except
//! firmware and battery. Never firmware/DFU, pairing, serial, device mode or 8000 Hz.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::razer::{self, crc, frame, parse_battery, parse_reply, parse_stages, with_cable, Cmd, Reply, Stages, LEN};
use super::razer_keys::{self as keys, Record};
use super::{ButtonAction, Caps, Connect, Ctx, DpiRange, Driver, Extra, Limits, Onboard, CONFIG_DIR, NO_ONBOARD, TOGGLE, UNKNOWN_BUTTON};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Button, Firmware, Settings, DEFAULT_BUTTONS, DEFAULT_SETTINGS};

const VID: u16 = 0x1532;
const FEATURE_LEN: u16 = LEN as u16 + 1;
const T_1F: u8 = 0x1F;
const T_3F: u8 = 0x3F;
const T_FF: u8 = 0xFF;
/// The Viper V3 family takes a button write only under this id (under its own it answers "ok" and changes nothing).
const T_BUTTON: u8 = 0x10;
/// Never opened, listed or not: the HyperPolling dongle (razer.rs: not proven) and the Orochi V2 over Bluetooth.
const NEVER: [u16; 2] = [0x00B3, 0x0095];
/// Mouse Dock Pro: polls as fast as the mouse paired to it, told apart by which polling command answers.
const DOCK: u16 = 0x00A4;

// ---------------------------------------------------------------- commands (size, class, id)

const GET_DPI: Cmd = (7, 0x04, 0x85);
const GET_STAGES: Cmd = (0x26, 0x04, 0x86);
const SET_STAGES: Cmd = (0x26, 0x04, 0x06);
const GET_RATE: Cmd = (1, 0x00, 0x85);
const SET_RATE: Cmd = (1, 0x00, 0x05);
const GET_LOW: Cmd = (2, 0x07, 0x81);
const SET_LOW: Cmd = (2, 0x07, 0x01);
const GET_LIFT: Cmd = (5, 0x0B, 0x85);
const GET_WHEEL: Cmd = (2, 0x02, 0x94);
const SET_WHEEL: Cmd = (2, 0x02, 0x14);
const GET_REEL: Cmd = (2, 0x02, 0x97);
const SET_REEL: Cmd = (2, 0x02, 0x17);
/// Brightness of the extended matrix (Basilisk V3) and of the standard one (Diamondback Chroma).
const GET_GLOW: Cmd = (3, 0x0F, 0x84);
const SET_GLOW: Cmd = (3, 0x0F, 0x04);
const GET_GLOW_STD: Cmd = (3, 0x03, 0x83);
const SET_GLOW_STD: Cmd = (3, 0x03, 0x03);

/// Scroll wheel and logo of the Basilisk V3; the one backlight of the Diamondback.
const ZONES: [u8; 2] = [1, 4];
const BACKLIGHT: u8 = 5;

const RATES: [u16; 5] = [125, 500, 1000, 2000, 4000];
const RATES_1K: [u16; 3] = [125, 500, 1000];
const DPI_MIN: u16 = 100;
const DPI_STEP: u16 = 50;
/// DPI limit of a mouse no list has; raised to what the mouse already holds.
const UNKNOWN_DPI: u16 = 16000;

// ---------------------------------------------------------------- products

/// How one product is talked to.
#[derive(Clone, Copy, Debug)]
pub struct Spec {
    pub pid: u16,
    tid: u8,
    max_dpi: u16,
    /// Takes 2000 and 4000 Hz.
    fast: bool,
    /// Ask the extended polling command first (the other one is the fallback).
    ext: bool,
    /// The extended polling write is repeated (selector 1) under this transaction id.
    commit: Option<u8>,
    /// Storage byte of the DPI reads and of the DPI writes.
    get_store: u8,
    set_store: u8,
    /// Has a DPI stage table.
    table: bool,
}

const fn s(pid: u16, tid: u8, max_dpi: u16) -> Spec {
    Spec { pid, tid, max_dpi, fast: false, ext: false, commit: None, get_store: 1, set_store: 1, table: true }
}

impl Spec {
    const fn ext(mut self) -> Spec {
        self.ext = true;
        self
    }
    const fn fast(mut self) -> Spec {
        self.fast = true;
        self.ext = true;
        self
    }
    const fn commit(mut self) -> Spec {
        self.commit = Some(T_1F);
        self
    }
    const fn store(mut self, get: u8, set: u8) -> Spec {
        self.get_store = get;
        self.set_store = set;
        self
    }
    const fn no_table(mut self) -> Spec {
        self.table = false;
        self
    }
}

static WIRED: [Spec; 48] = [
    s(0x0015, T_FF, 8200), s(0x001F, T_FF, 8200), s(0x0020, T_FF, 1800), s(0x0024, T_FF, 8200), s(0x002E, T_FF, 8200),
    s(0x002F, T_FF, 8200), s(0x0032, T_FF, 8200), s(0x0034, T_FF, 8200), s(0x0036, T_FF, 8200), s(0x0037, T_FF, 6400),
    s(0x0038, T_FF, 1800), s(0x003E, T_FF, 16000), s(0x0040, T_FF, 8200), s(0x0041, T_FF, 16000), s(0x0042, T_FF, 1800),
    s(0x0043, T_FF, 16000), s(0x0044, T_FF, 16000), s(0x0046, T_FF, 16000), s(0x0048, T_FF, 8200), s(0x004F, T_FF, 2000),
    s(0x0050, T_3F, 16000), s(0x0053, T_FF, 16000), s(0x0054, T_FF, 3500), s(0x0059, T_3F, 16000), s(0x005B, T_FF, 5000),
    s(0x005C, T_3F, 16000), s(0x005E, T_FF, 2000), s(0x005F, T_FF, 2000), s(0x0060, T_3F, 16000), s(0x0064, T_3F, 16000),
    s(0x0065, T_3F, 6400), s(0x0067, T_FF, 16000), s(0x006A, T_FF, 7200), s(0x006B, T_FF, 7200), s(0x006C, T_1F, 16000),
    s(0x006E, T_3F, 6400), s(0x0071, T_3F, 6400), s(0x0098, T_3F, 6400),
    // Viper and Cobra: DPI read from the no-store byte, written to the store byte, no stage table
    s(0x0078, T_FF, 8500).store(0, 1).no_table(), s(0x00A3, T_FF, 8500).store(0, 1).no_table(),
    // DeathAdder V2: the no-store byte both ways
    s(0x0084, T_3F, 20000).store(0, 0),
    s(0x0085, T_1F, 20000), s(0x008C, T_3F, 8500), s(0x008D, T_1F, 20000), s(0x00A1, T_1F, 8500),
    s(0x0091, T_FF, 20000).fast(), s(0x0096, T_1F, 18000), s(0x00B2, T_1F, 30000).fast().commit(),
];
static WIRELESS: [Spec; 52] = [
    s(0x0025, T_FF, 8200), s(0x0039, T_FF, 8200), s(0x003F, T_FF, 16000), s(0x0045, T_FF, 16000), s(0x005A, T_3F, 16000),
    s(0x0062, T_1F, 7200), s(0x006F, T_3F, 16000), s(0x0070, T_3F, 16000), s(0x0072, T_3F, 16000), s(0x0073, T_3F, 16000),
    s(0x0077, T_1F, 16000), s(0x007A, T_3F, 20000), s(0x007B, T_3F, 20000).ext(), s(0x007C, T_3F, 20000),
    s(0x007D, T_3F, 20000), s(0x0080, T_1F, 16000), s(0x0083, T_FF, 16000), s(0x0086, T_1F, 20000), s(0x0088, T_1F, 20000),
    s(0x008F, T_1F, 20000), s(0x0090, T_1F, 20000), s(0x0094, T_1F, 18000), s(0x009A, T_1F, 12000), s(0x009C, T_1F, 14000),
    s(0x009E, T_1F, 30000), s(0x009F, T_1F, 30000).fast(), s(DOCK, T_1F, 30000).fast(), s(0x00A7, T_1F, 30000),
    s(0x00A8, T_1F, 30000).ext(), s(0x00AF, T_1F, 30000), s(0x00B0, T_1F, 30000).ext(), s(0x00B4, T_1F, 30000),
    s(0x00B6, T_1F, 30000), s(0x00B7, T_1F, 30000), s(0x00B9, T_1F, 18000), s(0x00C2, T_1F, 30000),
    s(0x00C3, T_1F, 30000).ext(), s(0x00C4, T_1F, 30000), s(0x00C5, T_1F, 30000), s(0x00C7, T_1F, 20000),
    s(0x00C8, T_1F, 20000), s(0x00D0, T_1F, 20000), s(0x00D1, T_1F, 20000), s(0x00D3, T_1F, 18000), s(0x00D4, T_1F, 18000),
    s(0x00DA, T_1F, 26000), s(0x00DB, T_1F, 26000).ext(), s(0x00DE, T_1F, 35000), s(0x00DF, T_1F, 35000),
    s(0x00E0, T_1F, 18000), s(0x00E7, T_1F, 50000), s(0x00E8, T_1F, 50000).ext(),
];

static LIFT: [Spec; 2] = [s(0x00A5, T_1F, 30000), s(0x00A6, T_1F, 30000).ext()];
static V3: [Spec; 3] = [s(0x00C0, T_1F, 35000), s(0x00C1, T_1F, 35000).fast().commit(), s(0x00B8, T_1F, 30000)];
static MINI: [Spec; 1] = [s(0x008A, T_FF, 8500).store(0, 1).no_table()];
static WHEEL_PRO: [Spec; 6] = [
    s(0x00AA, T_1F, 30000), s(0x00AB, T_1F, 30000), s(0x00CC, T_1F, 35000), s(0x00CD, T_1F, 35000), s(0x00D6, T_1F, 35000),
    s(0x00D7, T_1F, 35000),
];
static BASILISK_V3: [Spec; 2] = [s(0x0099, T_1F, 26000), s(0x00CB, T_1F, 35000)];
static DIAMONDBACK: [Spec; 1] = [s(0x004C, T_FF, 16000)];

/// The cable of the mouse called `name`, when one is plugged in and not marked as failed. It may belong to another group
/// than its receiver (some older mice are listed as two products, the cable one without a battery).
fn cable_of(name: &str, plugged: &[u16], failed: &[(u16, Option<Instant>)]) -> Option<u16> {
    let groups: [&[Spec]; 8] = [&WIRED, &WIRELESS, &LIFT, &V3, &MINI, &WHEEL_PRO, &BASILISK_V3, &DIAMONDBACK];
    let mut specs = groups.iter().flat_map(|g| g.iter());
    specs
        .find(|c| info(c.pid) == (name, false) && plugged.contains(&c.pid) && !failed.iter().any(|f| f.0 == c.pid))
        .map(|c| c.pid)
}

/// Mice OpenMouse has that razer.rs's detected-only list (openrazer's) does not: (PID, name, over a receiver).
const UNLISTED_NAMES: [(u16, &str, bool); 3] =
    [(DOCK, "Mouse Dock Pro", true), (0x00E7, "Naga V3 Pro", false), (0x00E8, "Naga V3 Pro", true)];

/// (name, reached over a receiver)
fn info(pid: u16) -> (&'static str, bool) {
    let listed = razer::OTHER_MICE.iter().find(|m| m.pid == pid).map(|m| (m.name, m.dongle));
    listed.or_else(|| UNLISTED_NAMES.iter().find(|n| n.0 == pid).map(|n| (n.1, n.2))).unwrap_or(("Razer", false))
}

// ---------------------------------------------------------------- settings beside DPI and polling

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Feat {
    Lift,
    Wheel,
    Accel,
    Reel,
    Sleep,
    LowPower,
    Glow,
    GlowStd,
}

/// The answers of one setting: (request args, reply).
type Raw = Vec<(Vec<u8>, Vec<u8>)>;

/// percent <-> byte, rounded
fn to_percent(raw: u8) -> u16 {
    (raw as u16 * 100 + 127) / 255
}
fn from_percent(p: u16) -> u8 {
    ((p.min(100) * 255 + 50) / 100) as u8
}

impl Feat {
    fn key(self) -> &'static str {
        match self {
            Feat::Lift => "lod",
            Feat::Wheel => "wheel_mode",
            Feat::Accel => "wheel_accel",
            Feat::Reel => "smart_reel",
            Feat::Sleep => "sleep",
            Feat::LowPower => "low_power",
            Feat::Glow | Feat::GlowStd => "glow",
        }
    }

    /// (command, args, shortest reply)
    fn reads(self) -> Vec<(Cmd, Vec<u8>, usize)> {
        match self {
            Feat::Lift => vec![(GET_LIFT, vec![], 3)],
            Feat::Wheel => vec![(GET_WHEEL, vec![1], 2)],
            Feat::Accel => vec![(razer::GET_WHEEL_ACCEL, vec![1], 2)],
            Feat::Reel => vec![(GET_REEL, vec![1], 2)],
            Feat::Sleep => vec![(razer::GET_SLEEP, vec![], 2)],
            Feat::LowPower => vec![(GET_LOW, vec![], 1)],
            Feat::Glow => ZONES.iter().map(|&z| (GET_GLOW, vec![1, z], 3)).collect(),
            Feat::GlowStd => vec![(GET_GLOW_STD, vec![1, BACKLIGHT], 3)],
        }
    }

    /// The value the answers hold; None = a state with no name here (two zones at different brightness).
    fn parse(self, r: &Raw) -> Option<u16> {
        let a = &r.first()?.1;
        match self {
            Feat::Lift => (a[2] <= 2).then(|| a[2] as u16 + 1),
            Feat::Wheel => Some(a[1] as u16),
            Feat::Accel | Feat::Reel => Some((a[1] != 0) as u16),
            Feat::Sleep => Some(u16::from_be_bytes([a[0], a[1]])),
            Feat::LowPower => Some(to_percent(a[0])),
            Feat::Glow | Feat::GlowStd => r.iter().all(|(_, b)| b[2] == a[2]).then(|| to_percent(a[2])),
        }
    }

    /// The commands that set `v`, one per answer read.
    fn writes(self, v: u16, r: &Raw) -> Vec<(Cmd, Vec<u8>)> {
        match self {
            Feat::Lift => vec![(razer::SET_LIFT, vec![0, 4, 1, v.saturating_sub(1) as u8])],
            Feat::Wheel => vec![(SET_WHEEL, vec![1, v as u8])],
            Feat::Accel => vec![(razer::SET_WHEEL_ACCEL, vec![1, v as u8])],
            Feat::Reel => vec![(SET_REEL, vec![1, v as u8])],
            Feat::Sleep => vec![(razer::SET_SLEEP, v.to_be_bytes().to_vec())],
            Feat::LowPower => vec![(SET_LOW, vec![from_percent(v), 0])],
            Feat::Glow => r.iter().map(|(a, _)| (SET_GLOW, vec![1, a[1], from_percent(v)])).collect(),
            Feat::GlowStd => vec![(SET_GLOW_STD, vec![1, BACKLIGHT, from_percent(v)])],
        }
    }

    /// The commands that put the answers back.
    fn restore(self, r: &Raw) -> Vec<(Cmd, Vec<u8>)> {
        let a = &r[0].1;
        match self {
            Feat::Lift => vec![(razer::SET_LIFT, vec![0, 4, 1, a[2]])],
            Feat::Wheel => vec![(SET_WHEEL, vec![1, a[1]])],
            Feat::Accel => vec![(razer::SET_WHEEL_ACCEL, vec![1, a[1]])],
            Feat::Reel => vec![(SET_REEL, vec![1, a[1]])],
            Feat::Sleep => vec![(razer::SET_SLEEP, a[..2].to_vec())],
            Feat::LowPower => vec![(SET_LOW, vec![a[0], 0])],
            Feat::Glow => r.iter().map(|(q, b)| (SET_GLOW, vec![1, q[1], b[2]])).collect(),
            Feat::GlowStd => vec![(SET_GLOW_STD, vec![1, BACKLIGHT, a[2]])],
        }
    }
}

// ---------------------------------------------------------------- buttons

const LEFT: Button = [0x20, 1, 0, 0];
const RIGHT: Button = [0x20, 2, 0, 0];
const MIDDLE: Button = [0x20, 4, 0, 0];
const BACK: Button = [0x20, 8, 0, 0];
const FORWARD: Button = [0x20, 16, 0, 0];
const WHEEL_UP: Button = [0x21, 0x38, 1, 0];
const WHEEL_DOWN: Button = [0x21, 0x38, 0xFF, 0];
const DPI_CYCLE: Button = [0x21, 0x55, 0, 0];
const OFF: Button = [0, 0, 0, 0];

const fn a(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// Viper V3: what OpenMouse wrote and confirmed on it.
static ACTIONS_V3: [ButtonAction; 8] = [
    a("Mouse", "Klik kiri", LEFT),
    a("Mouse", "Klik kanan", RIGHT),
    a("Mouse", "Back", BACK),
    a("Mouse", "Forward", FORWARD),
    a("Mouse", "Scroll atas", WHEEL_UP),
    a("Mouse", "Scroll bawah", WHEEL_DOWN),
    a("Mouse", "Nonaktif", OFF),
    a("DPI", "Ganti stage DPI", DPI_CYCLE),
];
static ACTIONS_MINI: [ButtonAction; 6] = [
    a("Mouse", "Klik kiri", LEFT),
    a("Mouse", "Klik kanan", RIGHT),
    a("Mouse", "Klik tengah", MIDDLE),
    a("Mouse", "Back", BACK),
    a("Mouse", "Forward", FORWARD),
    a("Mouse", "Nonaktif", OFF),
];

/// What can be remapped on one model.
pub struct Buttons {
    /// Razer control id per Wispmouse slot (left, right, middle, back, forward, DPI, wheel up, wheel down); 0 = none.
    ids: [u8; 8],
    /// Transaction id of the reads (None = the product's) and of the writes.
    read_tid: Option<u8>,
    write_tid: u8,
    actions: &'static [ButtonAction],
    /// Takes keyboard keys.
    keys: bool,
}

/// Viper V3 Pro / HyperSpeed: the middle button's write was never confirmed by pressing it, so it is left alone.
static BUTTONS_V3: Buttons =
    Buttons { ids: [1, 2, 0, 4, 5, 0x60, 9, 10], read_tid: None, write_tid: T_BUTTON, actions: &ACTIONS_V3, keys: false };
static BUTTONS_MINI: Buttons =
    Buttons { ids: [1, 2, 3, 4, 5, 0x60, 0, 0], read_tid: Some(T_1F), write_tid: T_1F, actions: &ACTIONS_MINI, keys: true };

impl Buttons {
    /// The record for `b` on control `id`, when that control takes it.
    fn record(&self, id: u8, b: &Button) -> Result<Record, String> {
        if b[0] == 0x10 {
            if !self.keys {
                return Err("aksi tombol tidak dikenal".into());
            }
            if b[1] == 0 && b[2] >= 224 {
                return Err("kombinasi yang isinya hanya Ctrl/Shift/Alt/Win tidak didukung mouse ini".into());
            }
            return keys::encode(b, self.actions, false);
        }
        // the wheel and the DPI button of the V3 only switch between their own job and off
        let fits = match (id, self.keys) {
            (9, _) => [WHEEL_UP, OFF].contains(b),
            (10, _) => [WHEEL_DOWN, OFF].contains(b),
            (0x60, false) => [DPI_CYCLE, OFF].contains(b),
            _ => ![WHEEL_UP, WHEEL_DOWN, DPI_CYCLE].contains(b),
        };
        if !fits {
            return Err("aksi ini tidak bisa dipasang di tombol itu".into());
        }
        keys::encode(b, self.actions, false)
    }
}

// ---------------------------------------------------------------- caps

const fn extra(key: &'static str, label: &'static str, options: &'static [(u16, &'static str)]) -> Extra {
    Extra { key, label, options }
}

const SLEEP: &[(u16, &str)] = &[
    (60, "1 menit"), (120, "2 menit"), (180, "3 menit"), (240, "4 menit"), (300, "5 menit"), (360, "6 menit"),
    (420, "7 menit"), (480, "8 menit"), (540, "9 menit"), (600, "10 menit"), (660, "11 menit"), (720, "12 menit"),
    (780, "13 menit"), (840, "14 menit"), (900, "15 menit"),
];
const LOW_POWER: &[(u16, &str)] = &[
    (5, "5%"), (10, "10%"), (15, "15%"), (20, "20%"), (25, "25%"), (30, "30%"), (35, "35%"), (40, "40%"), (45, "45%"),
    (50, "50%"), (55, "55%"), (60, "60%"), (65, "65%"), (70, "70%"), (75, "75%"), (80, "80%"), (85, "85%"), (90, "90%"),
    (95, "95%"), (100, "100%"),
];
const LOD: &[(u16, &str)] = &[(1, "Rendah"), (2, "Sedang"), (3, "Tinggi")];
const WHEEL: &[(u16, &str)] = &[(0, "Bergerigi"), (1, "Bebas")];
const GLOW: &[(u16, &str)] = &[(0, "Mati"), (25, "25%"), (50, "50%"), (75, "75%"), (100, "100%")];

const X_LOD: Extra = extra("lod", "Lift-off distance", LOD);
const X_SLEEP: Extra = extra("sleep", "Tidur setelah", SLEEP);
const X_LOW: Extra = extra("low_power", "Hemat daya saat baterai di bawah", LOW_POWER);
const X_WHEEL: Extra = extra("wheel_mode", "Mode roda scroll", WHEEL);
const X_ACCEL: Extra = extra("wheel_accel", "Akselerasi scroll", TOGGLE);
const X_REEL: Extra = extra("smart_reel", "Smart-Reel (roda bebas otomatis)", TOGGLE);
const X_GLOW: Extra = extra("glow", "Kecerahan lampu", GLOW);

static EX_POWER: [Extra; 2] = [X_SLEEP, X_LOW];
static EX_LIFT: [Extra; 3] = [X_LOD, X_SLEEP, X_LOW];
static EX_WHEEL: [Extra; 5] = [X_WHEEL, X_ACCEL, X_REEL, X_SLEEP, X_LOW];
static EX_BASILISK_V3: [Extra; 4] = [X_WHEEL, X_ACCEL, X_REEL, X_GLOW];
static EX_GLOW: [Extra; 1] = [X_GLOW];

const ONBOARD_V3: Onboard = Onboard {
    remappable: &[1, 3, 4, 5, 6, 7],
    button_actions: &ACTIONS_V3,
    button_labels: &["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "Tombol DPI", "Scroll atas", "Scroll bawah"],
    no_key_combos: true,
    ..NO_ONBOARD
};
const ONBOARD_MINI: Onboard = Onboard {
    remappable: &[1, 2, 3, 4, 5],
    button_actions: &ACTIONS_MINI,
    button_labels: &["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "Tombol DPI", "Scroll atas", "Scroll bawah"],
    ..NO_ONBOARD
};

const fn ids<const N: usize>(list: &[Spec; N]) -> [(u16, u16); N] {
    let mut out = [(VID, 0); N];
    let mut i = 0;
    while i < N {
        out[i].1 = list[i].pid;
        i += 1;
    }
    out
}

static WIRED_IDS: [(u16, u16); 48] = ids(&WIRED);
static WIRELESS_IDS: [(u16, u16); 52] = ids(&WIRELESS);
static LIFT_IDS: [(u16, u16); 2] = ids(&LIFT);
static V3_IDS: [(u16, u16); 3] = ids(&V3);
static MINI_IDS: [(u16, u16); 1] = ids(&MINI);
static WHEEL_IDS: [(u16, u16); 6] = ids(&WHEEL_PRO);
static BASILISK_V3_IDS: [(u16, u16); 2] = ids(&BASILISK_V3);
static DIAMONDBACK_IDS: [(u16, u16); 1] = ids(&DIAMONDBACK);

#[allow(clippy::too_many_arguments)]
const fn caps(
    id: &'static str,
    models: &'static [&'static str],
    dpi_max: u16,
    rates_hz: &'static [u16],
    battery: bool,
    extras: &'static [Extra],
    onboard: Onboard,
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name: "Razer",
        models,
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max,
        dpi_step: DPI_STEP,
        rates_hz,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 5,
        scroll_reverse: false,
        buttons: !onboard.remappable.is_empty(),
        macros: false,
        onboard_autoclick: false,
        battery,
        extras,
        reset: false,
        onboard,
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

pub static CAPS_WIRED: Caps = caps(
    "razer-om-wired",
    &[
        "Razer Naga", "Razer Naga Epic", "Razer Naga 2012", "Razer Naga 2014", "Razer Naga Hex", "Razer Naga Hex V2",
        "Razer Naga Chroma", "Razer Naga Trinity", "Razer Naga X", "Razer Naga Left Handed 2020", "Razer DeathAdder 2000",
        "Razer DeathAdder 2013", "Razer DeathAdder 1800", "Razer DeathAdder 3500", "Razer DeathAdder Chroma",
        "Razer DeathAdder Elite", "Razer DeathAdder Essential", "Razer DeathAdder V2", "Razer DeathAdder V2 Mini",
        "Razer DeathAdder V2 Lite", "Razer DeathAdder V3", "Razer Viper", "Razer Viper 8K", "Razer Cobra", "Razer Basilisk",
        "Razer Basilisk Essential", "Razer Basilisk V2", "Razer Abyssus", "Razer Abyssus V2", "Razer Abyssus 1800",
        "Razer Abyssus 2000", "Razer Abyssus Essential", "Razer Mamba Elite", "Razer Lancehead TE", "Razer Lancehead", "Razer Orochi Chroma", "Razer Naga Epic Chroma", "Razer Abyssus Elite D.Va",
        "Razer Imperator", "Razer Ouroboros", "Razer Taipan", "Razer Mamba", "Razer Mamba 2012", "Razer Mamba TE",
    ],
    30000,
    &RATES,
    false,
    &[],
    NO_ONBOARD,
    &WIRED_IDS,
);
pub static CAPS_WIRELESS: Caps = caps(
    "razer-om",
    &[
        "Razer Viper Ultimate", "Razer Viper V3 Pro SE", "Razer Viper Mini SE", "Razer DeathAdder V2 Pro",
        "Razer DeathAdder V3 Pro", "Razer DeathAdder V3 HyperSpeed", "Razer DeathAdder V2 X HyperSpeed",
        "Razer Basilisk Ultimate", "Razer Basilisk X HyperSpeed", "Razer Basilisk V3 X HyperSpeed",
        "Razer Basilisk Mobile", "Razer Naga Pro", "Razer Naga V2 Pro", "Razer Naga V2 HyperSpeed", "Razer Naga V3 Pro",
        "Razer Cobra Pro", "Razer Cobra HyperSpeed", "Razer Orochi V2", "Razer Pro Click", "Razer Pro Click Mini",
        "Razer Pro Click V2", "Razer Atheris", "Razer Lancehead", "Razer Mamba", "Razer Orochi 2013",
        "Razer Mouse Dock Pro", "Razer Orochi V2 2026", "Razer Pro Click V2 Vertical", "Razer Mamba 2012",
        "Razer Naga Epic Chroma Dock",
    ],
    50000,
    &RATES,
    true,
    &EX_POWER,
    NO_ONBOARD,
    &WIRELESS_IDS,
);
pub static CAPS_LIFT: Caps =
    caps("razer-viper-v2-pro", &["Razer Viper V2 Pro"], 30000, &RATES_1K, true, &EX_LIFT, NO_ONBOARD, &LIFT_IDS);
pub static CAPS_V3: Caps = caps(
    "razer-viper-v3",
    &["Razer Viper V3 Pro", "Razer Viper V3 HyperSpeed"],
    35000,
    &RATES,
    true,
    &EX_LIFT,
    ONBOARD_V3,
    &V3_IDS,
);
pub static CAPS_MINI: Caps = {
    let mut c = caps("razer-viper-mini", &["Razer Viper Mini"], 8500, &RATES_1K, false, &[], ONBOARD_MINI, &MINI_IDS);
    // no stage table
    c.max_stages = 1;
    c
};
pub static CAPS_WHEEL: Caps = caps(
    "razer-basilisk-pro",
    &["Razer Basilisk V3 Pro", "Razer Basilisk V3 Pro 35K"],
    35000,
    &RATES_1K,
    true,
    &EX_WHEEL,
    NO_ONBOARD,
    &WHEEL_IDS,
);
pub static CAPS_BASILISK_V3: Caps = caps(
    "razer-basilisk-v3",
    &["Razer Basilisk V3", "Razer Basilisk V3 35K"],
    35000,
    &RATES_1K,
    false,
    &EX_BASILISK_V3,
    NO_ONBOARD,
    &BASILISK_V3_IDS,
);
pub static CAPS_DIAMONDBACK: Caps =
    caps("razer-diamondback", &["Razer Diamondback Chroma"], 16000, &RATES_1K, false, &EX_GLOW, NO_ONBOARD, &DIAMONDBACK_IDS);
/// A Razer mouse no list has: DPI, polling up to 1000 Hz and the battery reading.
pub static CAPS_UNKNOWN: Caps = {
    let mut c = caps(
        "razer-unknown",
        &["Mouse Razer lain (model belum dikenal)"],
        UNKNOWN_DPI,
        &RATES_1K,
        true,
        &[],
        NO_ONBOARD,
        &[],
    );
    c.name = "Razer (model belum dikenal)";
    c
};

/// One group of mice with the same features.
pub struct Model {
    pub caps: &'static Caps,
    specs: &'static [Spec],
    feats: &'static [Feat],
    buttons: Option<&'static Buttons>,
    /// Takes the Razer mice no driver lists (`Driver::family`).
    unknown: bool,
}

const fn model(caps: &'static Caps, specs: &'static [Spec], feats: &'static [Feat]) -> Model {
    Model { caps, specs, feats, buttons: None, unknown: false }
}

pub static WIRED_MICE: Model = model(&CAPS_WIRED, &WIRED, &[]);
pub static WIRELESS_MICE: Model = model(&CAPS_WIRELESS, &WIRELESS, &[Feat::Sleep, Feat::LowPower]);
pub static VIPER_V2_PRO: Model = model(&CAPS_LIFT, &LIFT, &[Feat::Lift, Feat::Sleep, Feat::LowPower]);
pub static VIPER_V3: Model =
    Model { buttons: Some(&BUTTONS_V3), ..model(&CAPS_V3, &V3, &[Feat::Lift, Feat::Sleep, Feat::LowPower]) };
pub static VIPER_MINI: Model = Model { buttons: Some(&BUTTONS_MINI), ..model(&CAPS_MINI, &MINI, &[]) };
pub static BASILISK_PRO: Model =
    model(&CAPS_WHEEL, &WHEEL_PRO, &[Feat::Wheel, Feat::Accel, Feat::Reel, Feat::Sleep, Feat::LowPower]);
pub static BASILISK_V3_MICE: Model = model(&CAPS_BASILISK_V3, &BASILISK_V3, &[Feat::Wheel, Feat::Accel, Feat::Reel, Feat::Glow]);
pub static DIAMONDBACK_MICE: Model = model(&CAPS_DIAMONDBACK, &DIAMONDBACK, &[Feat::GlowStd]);
pub static UNKNOWN: Model = Model { unknown: true, ..model(&CAPS_UNKNOWN, &[], &[]) };

// ---------------------------------------------------------------- settings (pure)

/// What the mouse answered in one go.
#[derive(Clone, Debug, Default, PartialEq)]
struct Held {
    /// The DPI in use (X, Y).
    dpi: (u16, u16),
    table: Option<Stages>,
    /// (extended command, wire code)
    rate: Option<(bool, u8)>,
    feats: Vec<(Feat, Raw)>,
}

fn hz_of(ext: bool, code: u8) -> u16 {
    if code == 0 {
        0
    } else {
        (if ext { 8000 } else { 1000 }) / code as u16
    }
}

fn settings_of(c: &Caps, h: &Held) -> Settings {
    let mut dpi = DEFAULT_SETTINGS.dpi;
    dpi.fill(0);
    let (count, active) = match &h.table {
        Some(t) => {
            for (d, (_, x, _)) in dpi.iter_mut().zip(&t.list) {
                *d = *x;
            }
            (t.list.len() as u8, t.active)
        }
        None => {
            dpi[0] = h.dpi.0;
            (1, 1)
        }
    };
    let mut extras = BTreeMap::new();
    for (f, raw) in &h.feats {
        let listed = |v: &u16| c.extras.iter().any(|x| x.key == f.key() && x.accepts(*v));
        if let Some(v) = f.parse(raw).filter(listed) {
            extras.insert(f.key().to_string(), v);
        }
    }
    let hz = h.rate.map_or(0, |(ext, code)| hz_of(ext, code));
    Settings {
        rate_idx: c.rates_hz.iter().position(|&r| r == hz).map_or(0, |i| i as u8 + 1),
        dpi_count: count,
        active_stage: active,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras,
    }
}

/// A command with its arguments and transaction id.
type Write = (Cmd, Vec<u8>, u8);

/// One change: what to send, and what puts the old value back.
#[derive(Clone, Debug, PartialEq)]
struct Step {
    write: Vec<Write>,
    undo: Vec<Write>,
}

fn dpi_write(spec: &Spec, x: u16, y: u16) -> Write {
    let mut args = vec![spec.set_store];
    args.extend([x, y, 0].iter().flat_map(|v| v.to_be_bytes()));
    (razer::SET_DPI, args, spec.tid)
}

fn table_write(spec: &Spec, t: &Stages) -> Write {
    let mut args = vec![spec.set_store, t.active, t.list.len() as u8];
    for (id, x, y) in &t.list {
        args.push(*id);
        args.extend([*x, *y, 0].iter().flat_map(|v| v.to_be_bytes()));
    }
    (SET_STAGES, args, spec.tid)
}

fn rate_write(spec: &Spec, ext: bool, code: u8) -> Vec<Write> {
    if !ext {
        return vec![(SET_RATE, vec![code], spec.tid)];
    }
    let mut w = vec![(razer::SET_RATE_HS, vec![0, code], spec.tid)];
    w.extend(spec.commit.map(|tid| (razer::SET_RATE_HS, vec![1, code], tid)));
    w
}

/// Rates this product may be set to. The legacy polling command (`ext` false) stops at 1000 Hz, which is how the dock
/// says its mouse does too.
fn rates_of(c: &Caps, spec: &Spec, ext: Option<bool>) -> &'static [u16] {
    let fast = spec.fast && ext != Some(false);
    if fast { c.rates_hz } else { &c.rates_hz[..3] }
}

/// Decides what to write: only what `new` changes from `h`, the answers read just before.
fn plan(c: &Caps, spec: &Spec, max_dpi: u16, new: &Settings, h: &Held) -> Result<Vec<Step>, String> {
    let cur = settings_of(c, h);
    if new.dpi_count != cur.dpi_count {
        return Err("jumlah stage DPI tidak boleh diubah".into());
    }
    if new.active_stage < 1 || new.active_stage > new.dpi_count {
        return Err(format!("stage aktif harus 1..{}", new.dpi_count));
    }
    if new.scroll_reversed != cur.scroll_reversed {
        return Err("setting itu belum didukung untuk Razer".into());
    }
    if new.debounce_ms != cur.debounce_ms {
        return Err(format!("debounce maksimal {} ms", c.debounce_max));
    }
    let check = |i: usize, d: u16| {
        if d < c.dpi_min || d > max_dpi || d % c.dpi_step != 0 {
            return Err(format!("DPI stage {} harus {}..{} kelipatan {}", i + 1, c.dpi_min, max_dpi, c.dpi_step));
        }
        Ok(())
    };
    let mut steps = Vec::new();
    match &h.table {
        Some(table) => {
            let mut want = table.clone();
            want.active = new.active_stage;
            for (i, st) in want.list.iter_mut().enumerate() {
                if new.dpi[i] != cur.dpi[i] {
                    check(i, new.dpi[i])?;
                    (st.1, st.2) = (new.dpi[i], new.dpi[i]);
                }
            }
            if want != *table {
                let at = want.active as usize - 1;
                let (mut write, mut undo) = (Vec::new(), Vec::new());
                // the DPI in use changes only when the active stage or its value does
                if want.active != table.active || want.list[at] != table.list[at] {
                    write.push(dpi_write(spec, want.list[at].1, want.list[at].2));
                    undo.push(dpi_write(spec, h.dpi.0, h.dpi.1));
                }
                write.push(table_write(spec, &want));
                undo.push(table_write(spec, table));
                steps.push(Step { write, undo });
            }
        }
        None => {
            if new.dpi[0] != cur.dpi[0] {
                check(0, new.dpi[0])?;
                steps.push(Step { write: vec![dpi_write(spec, new.dpi[0], new.dpi[0])], undo: vec![dpi_write(spec, h.dpi.0, h.dpi.1)] });
            }
        }
    }

    let mut hz = h.rate.map_or(0, |(ext, code)| hz_of(ext, code));
    if new.rate_idx != 0 && new.rate_idx != cur.rate_idx {
        let target = *c.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        let (ext, old) = h.rate.ok_or("polling rate itu tidak didukung mouse ini")?;
        if !rates_of(c, spec, Some(ext)).contains(&target) {
            return Err("polling rate itu tidak didukung mouse ini".into());
        }
        let code = ((if ext { 8000 } else { 1000 }) / target) as u8;
        // an old rate we do not write (8000 Hz) is not put back
        let undo = if rates_of(c, spec, Some(ext)).contains(&hz_of(ext, old)) { rate_write(spec, ext, old) } else { vec![] };
        steps.push(Step { write: rate_write(spec, ext, code), undo });
        hz = target;
    }

    for (k, v) in &new.extras {
        let Some(x) = c.extras.iter().find(|x| x.key == k) else { return Err(format!("setting {k} tidak dikenal")) };
        if !x.accepts(*v) {
            return Err(format!("nilai {v} tidak valid untuk {}", x.label));
        }
        if !h.feats.iter().any(|(f, _)| f.key() == k) {
            return Err(format!("{} tidak terbaca dari mouse ini", x.label));
        }
    }
    for (f, raw) in &h.feats {
        let Some(&v) = new.extras.get(f.key()) else { continue };
        if cur.extras.get(f.key()) == Some(&v) {
            continue;
        }
        if *f == Feat::LowPower && hz > 1000 {
            return Err("hemat daya hanya bisa diatur di polling rate 1000 Hz ke bawah".into());
        }
        let tid = |w: Vec<(Cmd, Vec<u8>)>| w.into_iter().map(|(c, a)| (c, a, spec.tid)).collect::<Vec<Write>>();
        steps.push(Step { write: tid(f.writes(v, raw)), undo: tid(f.restore(raw)) });
    }
    Ok(steps)
}

// ---------------------------------------------------------------- whitelist

/// Commands that may put back a value the app itself would not write. Not polling: an old rate is only put back when it
/// is one the app writes, so those undo frames go through the normal rules below.
const UNDO: [Cmd; 11] = [
    razer::SET_DPI, SET_STAGES, razer::SET_SLEEP, SET_LOW, razer::SET_LIFT, SET_WHEEL, razer::SET_WHEEL_ACCEL, SET_REEL,
    SET_GLOW, SET_GLOW_STD, razer::SET_BUTTON,
];

/// Every frame this driver may send. `max_dpi`: the product's limit, or a higher DPI the mouse already holds.
/// `undo`: the one frame that puts back what was just read.
pub fn allowed(f: &[u8; LEN], m: &Model, spec: &Spec, max_dpi: u16, undo: Option<[u8; LEN]>) -> bool {
    let size = f[5] as usize;
    if !(f[0] == 0 && f[2..5] == [0, 0, 0] && size <= 80 && f[88] == crc(f) && f[89] == 0) {
        return false;
    }
    let a = &f[8..88];
    if a[size..].iter().any(|&b| b != 0) {
        return false;
    }
    let (tid, cmd) = (f[1], (f[5], f[6], f[7]));
    let zero = |from: usize| a[from..size].iter().all(|&b| b == 0);
    let be = |i: usize| u16::from_be_bytes([a[i], a[i + 1]]);
    let has = |x: Feat| m.feats.contains(&x);
    let own = tid == spec.tid;
    if undo.as_ref() == Some(f) && UNDO.contains(&cmd) {
        return own || m.buttons.is_some_and(|b| cmd == razer::SET_BUTTON && tid == b.write_tid);
    }
    let dpi = |v: u16| (DPI_MIN..=max_dpi).contains(&v);
    let code_ok = |ext: bool, code: u8| {
        let hz = hz_of(ext, code);
        let list: &[u16] = if spec.fast && ext { &RATES } else { &RATES_1K };
        list.contains(&hz) && code as u16 * hz == if ext { 8000 } else { 1000 }
    };
    if let Some(b) = m.buttons {
        let control = |id: u8| id != 0 && b.ids.contains(&id);
        if cmd == razer::GET_BUTTON {
            return tid == b.read_tid.unwrap_or(spec.tid) && a[0] == 1 && control(a[1]) && zero(2);
        }
        if cmd == razer::SET_BUTTON {
            // never the left button; the record must be one this control takes
            let rec: Record = std::array::from_fn(|i| a[3 + i]);
            let code = keys::decode(&rec, b.actions);
            return tid == b.write_tid && a[0] == 1 && a[1] != 1 && control(a[1]) && a[2] == 0 && b.record(a[1], &code) == Ok(rec);
        }
    }
    match cmd {
        razer::GET_FIRMWARE | razer::GET_MODE => own && zero(0),
        razer::GET_BATTERY | razer::GET_CHARGING => own && m.caps.battery && zero(0),
        GET_DPI => own && a[0] == spec.get_store && zero(1),
        GET_STAGES => own && spec.table && a[0] == spec.get_store && zero(1),
        razer::SET_DPI => own && a[0] == spec.set_store && dpi(be(1)) && dpi(be(3)) && zero(5),
        SET_STAGES => {
            let n = a[2] as usize;
            own && spec.table
                && a[0] == spec.set_store
                && (1..=5).contains(&n)
                && (1..=n).contains(&(a[1] as usize))
                && (0..n).all(|i| dpi(be(4 + 7 * i)) && dpi(be(6 + 7 * i)) && be(8 + 7 * i) == 0)
                && zero(3 + 7 * n)
        }
        GET_RATE | razer::GET_RATE_HS => own && zero(0),
        SET_RATE => own && code_ok(false, a[0]),
        razer::SET_RATE_HS => match a[0] {
            0 => own && code_ok(true, a[1]),
            1 => spec.commit == Some(tid) && code_ok(true, a[1]),
            _ => false,
        },
        GET_LIFT => own && has(Feat::Lift) && zero(0),
        razer::SET_LIFT => own && has(Feat::Lift) && a[..3] == [0, 4, 1] && a[3] <= 2,
        GET_WHEEL | razer::GET_WHEEL_ACCEL | GET_REEL => own && has(Feat::Wheel) && a[..2] == [1, 0],
        SET_WHEEL | razer::SET_WHEEL_ACCEL | SET_REEL => own && has(Feat::Wheel) && a[0] == 1 && a[1] <= 1,
        razer::GET_SLEEP => own && has(Feat::Sleep) && zero(0),
        razer::SET_SLEEP => own && has(Feat::Sleep) && X_SLEEP.accepts(be(0)),
        GET_LOW => own && has(Feat::LowPower) && zero(0),
        SET_LOW => own && has(Feat::LowPower) && LOW_POWER.iter().any(|(p, _)| from_percent(*p) == a[0]) && a[1] == 0,
        GET_GLOW => own && has(Feat::Glow) && a[0] == 1 && ZONES.contains(&a[1]) && a[2] == 0,
        SET_GLOW => own && has(Feat::Glow) && a[0] == 1 && ZONES.contains(&a[1]),
        GET_GLOW_STD => own && has(Feat::GlowStd) && a[..3] == [1, BACKLIGHT, 0],
        SET_GLOW_STD => own && has(Feat::GlowStd) && a[..2] == [1, BACKLIGHT],
        _ => false,
    }
}

// ---------------------------------------------------------------- I/O

const OUT_IN: Duration = Duration::from_millis(20);
const BETWEEN_IN: Duration = Duration::from_millis(20);
const RETRY_IN: usize = 10;
const RETRY_OUT: usize = 3;
const DPI_CHECK_EVERY: Duration = Duration::from_secs(25);
const NO_PATH_RETRY: Duration = Duration::from_secs(45);
/// An id that did not answer like a mouse is asked again after this long.
const FAMILY_RETRY: Duration = Duration::from_secs(60);
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";
const DRIVER_MODE: u8 = 3;
const HELD_PREFIX: &str = "Razer Synapse sedang memegang mouse ini (driver mode)";
const ASLEEP_MSG: &str = "mouse tidak menjawab (tidur?)";
const NO_PATH_MSG: &str = "mouse Razer terdeteksi, tapi interface 91 byte tidak ditemukan";
const NO_BUTTONS: &str = "Mouse ini belum mendukung atur tombol.";
const MISMATCH: &str = "read-back tidak cocok dengan yang ditulis";
const ST_BUSY: u8 = 1;
const ST_NOT_SUPPORTED: u8 = 5;

#[derive(Debug)]
enum XErr {
    Io(String),
    NoReply,
    NotSupported,
    Refused,
}

fn err_text(e: XErr, what: &str) -> String {
    match e {
        XErr::NoReply => format!("{what}: mouse tidak merespon (sleep / jauh dari dongle?)"),
        XErr::NotSupported => format!("{what}: tidak didukung mouse ini"),
        XErr::Refused => format!("{what}: perintah tidak ada di whitelist"),
        XErr::Io(m) => format!("{what}: {m}"),
    }
}

/// Collections of `pid` with the 91-byte feature report: the mouse collection first, then vendor ones (where older
/// mice keep it). Lists and queries only.
fn control_paths(pid: u16) -> Vec<String> {
    let mut c: Vec<_> = hid::collections(VID, pid)
        .into_iter()
        .filter(|(_, c)| c.feature_len == FEATURE_LEN && ((c.page == 1 && c.usage == 2) || c.page >= 0xFF00))
        .collect();
    c.sort_by_key(|(_, c)| c.page);
    c.into_iter().map(|(p, _)| p).collect()
}

/// The collections the DPI button's input report (5, `02 ..`) can be read from. Read only.
fn dpi_listeners(pid: u16) -> Vec<hid::Device> {
    hid::collections(VID, pid)
        .into_iter()
        .filter(|(_, c)| c.in_len > 0 && !(c.page == 1 && matches!(c.usage, 2 | 6)))
        .filter_map(|(path, _)| hid::Device::open(&path).ok())
        .collect()
}

pub struct RazerOm {
    model: &'static Model,
    dev: Option<hid::Device>,
    listeners: Vec<hid::Device>,
    /// The product in use (set while open).
    spec: Option<Spec>,
    name: String,
    dongle: bool,
    /// The highest DPI the mouse said it holds (see `allowed`).
    seen_max: u16,
    /// The polling command that answered (true = extended).
    ext: Option<bool>,
    no_battery: bool,
    /// Cables that could not be opened: they do not count as "the cable came in". None = until pulled out.
    failed: Vec<(u16, Option<Instant>)>,
    /// Unlisted ids that did not answer like a mouse, and until when they are left alone.
    skipped: Vec<(u16, Instant)>,
    /// One send per request (identifying an unlisted id).
    probing: bool,
    last_dpi_check: Option<Instant>,
    /// The buttons were saved to disk since the mouse was opened.
    saved: bool,
    undo: Option<[u8; LEN]>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl RazerOm {
    pub fn new(model: &'static Model) -> Self {
        RazerOm {
            model,
            dev: None,
            listeners: Vec::new(),
            spec: None,
            name: String::new(),
            dongle: false,
            seen_max: 0,
            ext: None,
            no_battery: false,
            failed: Vec::new(),
            skipped: Vec::new(),
            probing: false,
            last_dpi_check: None,
            saved: false,
            undo: None,
            #[cfg(test)]
            sim: None,
        }
    }

    fn live(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return self.spec.is_some();
        }
        self.dev.is_some()
    }

    fn tid(&self) -> u8 {
        self.spec.map_or(T_1F, |s| s.tid)
    }

    fn max_dpi(&self) -> u16 {
        let own = self.spec.map_or(self.model.caps.dpi_max, |s| s.max_dpi);
        // a mouse no list has: what it already holds is within its sensor
        if self.model.unknown { own.max(self.seen_max) } else { own }
    }

    fn exchange(&mut self, q: &[u8; LEN]) -> Result<Vec<u8>, XErr> {
        let spec = self.spec.ok_or_else(|| XErr::Io("tidak terhubung".into()))?;
        if !allowed(q, self.model, &spec, self.max_dpi().max(self.seen_max), self.undo) {
            return Err(XErr::Refused);
        }
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return match parse_reply(q, &s.answer(q)) {
                Reply::Ok(d) => Ok(d),
                Reply::Status(ST_NOT_SUPPORTED) => Err(XErr::NotSupported),
                _ => Err(XErr::NoReply),
            };
        }
        let tries = if self.probing { 1 } else { RETRY_OUT };
        let dev = self.dev.as_mut().ok_or_else(|| XErr::Io("tidak terhubung".into()))?;
        for _ in 0..tries {
            dev.set_feature(0, q).map_err(XErr::Io)?;
            sleep(OUT_IN);
            for i in 0..RETRY_IN {
                if i > 0 {
                    sleep(BETWEEN_IN);
                }
                match parse_reply(q, &dev.get_feature(0).map_err(XErr::Io)?) {
                    Reply::Ok(d) => return Ok(d),
                    Reply::Status(ST_BUSY) => continue,
                    Reply::Status(ST_NOT_SUPPORTED) => return Err(XErr::NotSupported),
                    Reply::Status(_) | Reply::Other => break,
                }
            }
        }
        Err(XErr::NoReply)
    }

    /// One request/answer under `tid`. An I/O error drops the device (the worker reconnects).
    fn call_as(&mut self, cx: &Ctx, cmd: Cmd, args: &[u8], tid: u8) -> Result<Vec<u8>, XErr> {
        let res = self.exchange(&frame(tid, cmd, args));
        if let Err(XErr::Io(e)) = &res {
            self.release();
            // identifying an unlisted id: nothing was connected yet
            if self.probing {
                return res;
            }
            cx.update(|s| {
                s.connected = false;
                s.responding = false;
                s.error = Some(format!("koneksi terputus: {e}"));
            });
        }
        res
    }

    /// `call_as` the product's id, with a shortest answer.
    fn read(&mut self, cx: &Ctx, cmd: Cmd, args: &[u8], min: usize) -> Result<Vec<u8>, XErr> {
        let tid = self.tid();
        self.call_as(cx, cmd, args, tid).and_then(|d| if d.len() >= min { Ok(d) } else { Err(XErr::NoReply) })
    }

    fn read_dpi(&mut self, cx: &Ctx) -> Result<(u16, u16), XErr> {
        let store = self.spec.map_or(1, |s| s.get_store);
        let d = self.read(cx, GET_DPI, &[store], 5)?;
        let dpi = (u16::from_be_bytes([d[1], d[2]]), u16::from_be_bytes([d[3], d[4]]));
        if dpi.0 == 0 || dpi.1 == 0 {
            return Err(XErr::NoReply);
        }
        self.seen_max = self.seen_max.max(dpi.0).max(dpi.1);
        Ok(dpi)
    }

    /// The stage table; None = the mouse has none (or an unusable one: DPI is then handled as a single value).
    fn read_table(&mut self, cx: &Ctx) -> Result<Option<Stages>, XErr> {
        let Some(spec) = self.spec.filter(|s| s.table) else { return Ok(None) };
        match self.read(cx, GET_STAGES, &[spec.get_store], 10) {
            Ok(d) => {
                let t = parse_stages(&d).filter(|t| t.list.iter().all(|s| s.1 > 0 && s.2 > 0));
                for s in t.iter().flat_map(|t| &t.list) {
                    self.seen_max = self.seen_max.max(s.1).max(s.2);
                }
                Ok(t)
            }
            Err(XErr::NotSupported) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The polling rate through the command this product is asked first, else the other one.
    fn read_rate(&mut self, cx: &Ctx) -> Result<Option<(bool, u8)>, XErr> {
        let first = self.ext.unwrap_or_else(|| self.spec.is_some_and(|s| s.ext));
        let mut silent = false;
        for ext in [first, !first] {
            let r = if ext {
                self.read(cx, razer::GET_RATE_HS, &[0], 2).map(|d| d[1])
            } else {
                self.read(cx, GET_RATE, &[], 1).map(|d| d[0])
            };
            match r {
                Ok(code) if code > 0 => {
                    // a command that only timed out is asked first again next time
                    if !silent {
                        self.ext = Some(ext);
                    }
                    return Ok(Some((ext, code)));
                }
                Ok(_) | Err(XErr::NotSupported) => {}
                Err(e @ XErr::Io(_)) => return Err(e),
                Err(_) => silent = true,
            }
        }
        if silent { Err(XErr::NoReply) } else { Ok(None) }
    }

    /// Everything, read again before each change. `strict`: a setting that gives no answer fails the read (apply);
    /// else it is left out (display).
    fn read_held(&mut self, cx: &Ctx, strict: bool) -> Result<Held, XErr> {
        let dpi = self.read_dpi(cx)?;
        let table = match self.read_table(cx) {
            Ok(t) => t,
            Err(e @ XErr::Io(_)) => return Err(e),
            Err(e) if strict => return Err(e),
            Err(_) => None,
        };
        let rate = match self.read_rate(cx) {
            Ok(r) => r,
            Err(e @ XErr::Io(_)) => return Err(e),
            Err(e) if strict => return Err(e),
            Err(_) => None,
        };
        let mut feats = Vec::new();
        for &f in self.model.feats {
            let mut got: Raw = Vec::new();
            for (cmd, args, min) in f.reads() {
                match self.read(cx, cmd, &args, min) {
                    Ok(d) => got.push((args, d)),
                    Err(XErr::NotSupported) => {}
                    Err(e @ XErr::Io(_)) => return Err(e),
                    Err(e) if strict => return Err(e),
                    Err(_) => {}
                }
            }
            if !got.is_empty() {
                feats.push((f, got));
            }
        }
        Ok(Held { dpi, table, rate, feats })
    }

    fn battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.model.caps.battery || self.no_battery {
            return None;
        }
        match self.read(cx, razer::GET_BATTERY, &[], 2) {
            Ok(level) => {
                let charging = self.read(cx, razer::GET_CHARGING, &[], 2).ok();
                let cable = !self.dongle && !self.model.unknown;
                Some(with_cable(parse_battery(&level, charging.as_deref()), cable))
            }
            Err(XErr::NotSupported) => {
                self.no_battery = true;
                if !cx.state().battery_none {
                    cx.update(|s| s.battery_none = true);
                }
                None
            }
            Err(_) => {
                if cx.state().responding {
                    cx.update(|s| s.responding = false);
                }
                None
            }
        }
    }

    /// The DPI button changes the stage on the mouse: read DPI again. True = answered.
    fn refresh_stage(&mut self, cx: &Ctx) -> bool {
        self.last_dpi_check = Some(Instant::now());
        let Ok(dpi) = self.read_dpi(cx) else { return false };
        let Ok(table) = self.read_table(cx) else { return false };
        let Some(old) = cx.state().settings else { return true };
        let now = settings_of(self.model.caps, &Held { dpi, table, ..Held::default() });
        let mut new = old.clone();
        (new.active_stage, new.dpi_count, new.dpi) = (now.active_stage, now.dpi_count, now.dpi);
        if new != old {
            let live = |s: &Settings| (s.active_stage, s.dpi[crate::device::State::stage_index(s)]);
            let ev = if live(&new) != live(&old) { Event::DpiButton(new.active_stage) } else { Event::Changed };
            cx.update_event(|s| s.settings = Some(new), ev);
        }
        true
    }

    fn read_record(&mut self, cx: &Ctx, b: &Buttons, id: u8) -> Result<Record, XErr> {
        let tid = b.read_tid.unwrap_or_else(|| self.tid());
        let d = self.call_as(cx, razer::GET_BUTTON, &[1, id, 0], tid)?;
        if d.len() < 10 || d[1] != id {
            return Err(XErr::NoReply);
        }
        Ok(std::array::from_fn(|i| d[3 + i]))
    }

    /// The buttons in the window's slots; a slot with no control shows the stock action.
    fn read_buttons(&mut self, cx: &Ctx, b: &'static Buttons) -> [Button; 8] {
        let mut out = DEFAULT_BUTTONS;
        let mut silent = false;
        for (slot, &id) in b.ids.iter().enumerate().filter(|(_, id)| **id != 0) {
            let r = if silent { Err(XErr::NoReply) } else { self.read_record(cx, b, id) };
            silent = matches!(r, Err(XErr::NoReply | XErr::Io(_)));
            out[slot] = r.map_or(UNKNOWN_BUTTON, |r| keys::decode(&r, b.actions));
        }
        out
    }

    fn send(&mut self, cx: &Ctx, w: &[Write]) -> Result<(), String> {
        for (cmd, args, tid) in w {
            self.call_as(cx, *cmd, args, *tid).map_err(|e| err_text(e, "tulis ke mouse"))?;
        }
        Ok(())
    }

    /// Puts back what was read before a change that failed. Best effort: the caller reads whether it worked.
    fn roll_back(&mut self, cx: &Ctx, w: &[Write]) {
        for (cmd, args, tid) in w {
            self.undo = Some(frame(*tid, *cmd, args));
            let r = self.call_as(cx, *cmd, args, *tid);
            self.undo = None;
            if matches!(r, Err(XErr::NoReply | XErr::Io(_))) {
                return;
            }
        }
    }

    /// No frame outside the whitelist is found out half way.
    fn check_writes(&self, w: &[Write]) -> Result<(), String> {
        let Some(spec) = self.spec else { return Err("Mouse tidak terhubung.".into()) };
        let max = self.max_dpi().max(self.seen_max);
        match w.iter().all(|(cmd, args, tid)| allowed(&frame(*tid, *cmd, args), self.model, &spec, max, None)) {
            true => Ok(()),
            false => Err(err_text(XErr::Refused, "tulis ke mouse")),
        }
    }

    /// Nothing is written while Synapse holds the mouse. A mouse that does not tell its mode (older ones) is written.
    fn not_held(&mut self, cx: &Ctx) -> Result<(), String> {
        match self.read(cx, razer::GET_MODE, &[], 1) {
            Ok(d) if d[0] == DRIVER_MODE => Err(format!("{HELD_PREFIX}: tutup Synapse dulu")),
            Err(e @ XErr::Io(_)) => Err(err_text(e, "baca device mode")),
            _ => Ok(()),
        }
    }

    /// Saves the buttons before the first change since the mouse was opened. No file, no write.
    fn backup(&mut self, cx: &Ctx, b: &'static Buttons) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let dir = CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let mut data = serde_json::Map::new();
        for &id in b.ids.iter().filter(|&&id| id != 0) {
            let r = self.read_record(cx, b, id).map_err(|e| fail(err_text(e, "baca tombol")))?;
            data.insert(format!("button-{id}"), r.iter().map(|b| format!("{b:02X}")).collect::<String>().into());
        }
        let pid = self.spec.map_or(0, |s| s.pid);
        let now = crate::history::now();
        let name = |i: u64| dir.join(format!("{}-{pid:04X}-{}.json", self.model.caps.id, now + i));
        let path = (0..).map(name).find(|p| !p.exists()).unwrap_or_default();
        let file = serde_json::json!({ "mouse": self.model.caps.id, "time": now, "data": data });
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))?;
        self.saved = true;
        Ok(())
    }

    /// Forgets the open mouse, keeping what was learned about cables and unlisted ids.
    fn reset(&mut self) {
        let (failed, skipped) = (std::mem::take(&mut self.failed), std::mem::take(&mut self.skipped));
        #[cfg(test)]
        let sim = self.sim.take();
        *self = RazerOm { failed, skipped, ..RazerOm::new(self.model) };
        #[cfg(test)]
        {
            self.sim = sim;
        }
    }

    /// Is the unlisted `pid` behind the open collection a mouse of this protocol? Asked with reads only: firmware under
    /// each transaction id, then the DPI (which keyboards do not have). Sets `spec` when it is.
    fn identify(&mut self, cx: &Ctx, pid: u16) -> bool {
        self.probing = true;
        for tid in [T_1F, T_FF, T_3F] {
            self.spec = Some(Spec { fast: false, ..s(pid, tid, UNKNOWN_DPI) });
            if self.read(cx, razer::GET_FIRMWARE, &[], 2).is_err() {
                continue;
            }
            if self.read_dpi(cx).is_ok_and(|(x, y)| (DPI_MIN..=50000).contains(&x) && (DPI_MIN..=50000).contains(&y)) {
                self.probing = false;
                return true;
            }
            break;
        }
        self.probing = false;
        self.spec = None;
        self.seen_max = 0;
        false
    }

    fn connected(&mut self, cx: &Ctx, answered: bool) {
        let Some(spec) = self.spec else { return };
        let (dongle, battery) = (self.dongle, self.model.caps.battery);
        let limits = Some(self.limits(&spec));
        cx.update(|s| {
            s.connected = true;
            s.responding = answered;
            s.cable = !dongle && !self.model.unknown;
            s.mode = Some(if dongle { MODE_DONGLE } else { MODE_CABLE }.into());
            s.error = None;
            s.battery_none = !battery;
            if s.limits != limits {
                s.limits = limits;
            }
        });
    }

    fn limits(&self, spec: &Spec) -> Limits {
        let max = self.max_dpi();
        Limits {
            rates_hz: Some(rates_of(self.model.caps, spec, self.ext).to_vec()),
            dpi_ranges: Some(vec![DpiRange { min: DPI_MIN, max: max - max % DPI_STEP, step: DPI_STEP }]),
            ..Default::default()
        }
    }

    fn remember_failed(&mut self, pid: u16, until: Option<Instant>) {
        if !info(pid).1 {
            self.failed.retain(|f| f.0 != pid);
            self.failed.push((pid, until));
        }
    }

    fn prune_failed(&mut self, plugged: &[u16]) {
        let now = Instant::now();
        self.failed.retain(|(pid, until)| plugged.contains(pid) && until.is_none_or(|t| now < t));
    }

    /// An unlisted Razer id with a mouse collection that answers like a mouse.
    fn connect_unknown(&mut self, cx: &Ctx) -> Connect {
        let now = Instant::now();
        self.skipped.retain(|(_, until)| now < *until);
        for pid in super::unlisted_mice(VID, 1) {
            if NEVER.contains(&pid) || self.skipped.iter().any(|s| s.0 == pid) {
                continue;
            }
            for path in control_paths(pid) {
                let Ok(dev) = hid::Device::open_shared(&path) else { continue };
                let product = hid::product_string(&path).unwrap_or_default();
                self.reset();
                self.dev = Some(dev);
                if !self.identify(cx, pid) {
                    self.dev = None;
                    continue;
                }
                let upper = product.to_uppercase();
                self.dongle = upper.contains("DONGLE") || upper.contains("RECEIVER");
                self.name = match product.strip_prefix("Razer ") {
                    Some(n) => n.to_string(),
                    None if product.is_empty() => "(model belum dikenal)".into(),
                    None => product,
                };
                self.listeners = dpi_listeners(pid);
                self.connected(cx, true);
                return Connect::Ok;
            }
            self.skipped.push((pid, now + FAMILY_RETRY));
        }
        Connect::Absent
    }
}

impl Driver for RazerOm {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn family(&self) -> &'static [(u16, u16)] {
        if self.model.unknown { &[(VID, 1)] } else { &[] }
    }

    fn model_known(&self) -> bool {
        !self.model.unknown
    }

    /// Cable before dongle. Of the collections with the 91-byte report, the first that answers is used; a dongle whose
    /// mouse sleeps still counts as connected.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        if self.model.unknown {
            return self.connect_unknown(cx);
        }
        let plugged = hid::pids_of(VID);
        self.prune_failed(&plugged);
        let mut found: Vec<Spec> = self.model.specs.iter().filter(|s| plugged.contains(&s.pid)).copied().collect();
        if found.is_empty() {
            return Connect::Absent;
        }
        found.sort_by_key(|s| info(s.pid).1);
        let (mut last_err, mut no_path) = (None, false);
        'mice: for spec in found {
            let paths = control_paths(spec.pid);
            if paths.is_empty() {
                no_path = true;
                self.remember_failed(spec.pid, Some(Instant::now() + NO_PATH_RETRY));
                continue;
            }
            let mut silent = None;
            for path in paths {
                let dev = match hid::Device::open_shared(&path) {
                    Ok(d) => d,
                    Err(e) => {
                        last_err = Some(e);
                        continue;
                    }
                };
                self.reset();
                (self.dev, self.spec) = (Some(dev), Some(spec));
                match self.read(cx, razer::GET_FIRMWARE, &[], 2) {
                    Ok(_) => {
                        (self.name, self.dongle) = (info(spec.pid).0.into(), info(spec.pid).1);
                        self.listeners = dpi_listeners(spec.pid);
                        self.connected(cx, true);
                        return Connect::Ok;
                    }
                    Err(XErr::Io(e)) => last_err = Some(e),
                    Err(_) => silent = silent.or(Some(path)),
                }
            }
            if let Some(path) = silent {
                let Ok(dev) = hid::Device::open_shared(&path) else { continue 'mice };
                self.reset();
                (self.dev, self.spec) = (Some(dev), Some(spec));
                (self.name, self.dongle) = (info(spec.pid).0.into(), info(spec.pid).1);
                self.listeners = dpi_listeners(spec.pid);
                self.connected(cx, false);
                return Connect::Ok;
            }
            self.remember_failed(spec.pid, None);
        }
        self.reset();
        let note = match &last_err {
            Some(e) => Some(format!("mouse Razer tidak bisa dibuka: {e}")),
            None => no_path.then(|| NO_PATH_MSG.to_string()),
        };
        if note.is_some() && cx.state().error != note {
            cx.update(|s| s.error = note);
        }
        if last_err.is_some() { Connect::Failed } else { Connect::Absent }
    }

    fn forget_waits(&mut self) {
        self.failed.clear();
        self.skipped.clear();
    }

    fn is_open(&self) -> bool {
        self.spec.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.listeners.clear();
        self.spec = None;
    }

    fn plug_changed(&mut self) -> bool {
        let Some(spec) = self.spec else { return false };
        let p = hid::pids_of(VID);
        self.prune_failed(&p);
        let cable = if self.dongle { cable_of(info(spec.pid).0, &p, &self.failed) } else { None };
        // a cable another group takes: ask to switch once, it stays marked until it is pulled out
        if let Some(pid) = cable.filter(|pid| !self.model.specs.iter().any(|s| s.pid == *pid)) {
            self.failed.push((pid, None));
        }
        !p.contains(&spec.pid) || cable.is_some()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if !self.live() {
            return;
        }
        let model = format!("Razer {}", self.name);
        let receiver = if self.dongle { MODE_DONGLE.into() } else { String::new() };
        let fw = self.read(cx, razer::GET_FIRMWARE, &[], 2);
        if matches!(fw, Err(XErr::NoReply)) {
            // asleep: one silent request is enough, everything else would only wait too
            let max_dpi = self.max_dpi();
            cx.update(|s| {
                s.firmware = Some(Firmware { name: model.clone(), receiver, mouse: String::new(), model, max_dpi });
                s.responding = false;
                s.error = Some(ASLEEP_MSG.into());
            });
            return;
        }
        let fw = fw.map(|d| format!("{}.{}", d[0], d[1])).unwrap_or_default();
        let held_by_app = matches!(self.read(cx, razer::GET_MODE, &[], 1), Ok(d) if d[0] == DRIVER_MODE);
        let got = self.read_held(cx, false);
        let asleep = matches!(got, Err(XErr::NoReply));
        let got = got.ok();
        let buttons = self.model.buttons.filter(|_| got.is_some()).map(|b| self.read_buttons(cx, b));
        let bat = self.battery(cx);
        let Some(spec) = self.spec else { return };
        let (max_dpi, limits) = (self.max_dpi(), Some(self.limits(&spec)));
        let set = got.as_ref().map(|h| settings_of(self.model.caps, h));
        cx.update(|s| {
            s.firmware = Some(Firmware { name: model.clone(), receiver, mouse: fw, model, max_dpi });
            s.limits = limits;
            if bat.is_some() {
                s.battery = bat;
            }
            s.responding = set.is_some();
            s.error = match () {
                _ if held_by_app => Some(format!("{HELD_PREFIX}: tutup Synapse untuk mengubah setting")),
                _ if set.is_some() => None,
                _ if asleep => Some(ASLEEP_MSG.into()),
                _ => Some("tidak ada setting yang bisa dibaca".into()),
            };
            if set.is_some() {
                s.settings = set;
                s.buttons = buttons;
            }
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.live() {
            return None;
        }
        if !self.model.caps.battery || self.no_battery {
            // no battery to ask: a DPI re-read now and then, a firmware read between, as the wake-up check
            let up = if self.last_dpi_check.is_none_or(|t| t.elapsed() >= DPI_CHECK_EVERY) {
                self.refresh_stage(cx)
            } else {
                self.read(cx, razer::GET_FIRMWARE, &[], 2).is_ok()
            };
            if self.live() && up != cx.state().responding {
                cx.update(|s| s.responding = up);
            }
            return None;
        }
        self.battery(cx)
    }

    fn refresh_model(&mut self, cx: &Ctx) {
        if self.live() {
            self.refresh_stage(cx);
        }
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.live() {
            return Ok(None);
        }
        self.last_dpi_check = Some(Instant::now());
        let h = self.read_held(cx, true).map_err(|_| "Mouse tidak menjawab; tidak ada yang ditulis".to_string())?;
        let fresh = settings_of(self.model.caps, &h);
        let old = cx.state().settings;
        if old.as_ref() != Some(&fresh) {
            let live = |s: &Settings| (s.active_stage, s.dpi[crate::device::State::stage_index(s)]);
            let moved = old.is_some_and(|s| live(&s) != live(&fresh));
            let ev = if moved { Event::DpiButton(fresh.active_stage) } else { Event::Changed };
            cx.update_event(|s| s.settings = Some(fresh.clone()), ev);
        }
        Ok(Some(fresh))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut pressed = false;
        let mut buf = [0u8; 1025];
        self.listeners.retain_mut(|d| {
            for _ in 0..8 {
                match d.read_timeout(&mut buf, 0) {
                    Ok(0) => break,
                    Ok(n) => pressed |= n >= 4 && buf[..2] == [0x05, 0x02],
                    Err(_) => return false,
                }
            }
            true
        });
        if pressed && self.live() {
            self.refresh_stage(cx);
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let c = self.model.caps;
        let Some(spec) = self.spec else { return Err("Mouse tidak terhubung.".into()) };
        let h = self.read_held(cx, true).map_err(|e| format!("{}; tidak ada yang ditulis", err_text(e, "baca setting")))?;
        let max = self.max_dpi();
        let steps = plan(c, &spec, max, &new, &h)?;
        let show = |h: &Held| {
            let set = settings_of(c, h);
            cx.update(|s| {
                s.settings = Some(set);
                s.responding = true;
                if !s.error.as_deref().is_some_and(|e| e.starts_with(HELD_PREFIX)) {
                    s.error = None;
                }
            });
        };
        if steps.is_empty() {
            show(&h);
            return Ok(());
        }
        for s in &steps {
            self.check_writes(&s.write)?;
        }
        self.not_held(cx)?;
        let mut r = Ok(());
        let mut sent = 0;
        for s in &steps {
            sent += 1;
            r = self.send(cx, &s.write);
            if r.is_err() {
                break;
            }
        }
        let mut after = self.read_held(cx, true).map_err(|e| err_text(e, "read-back"));
        if r.is_ok() {
            r = match &after {
                // nothing left to write = everything arrived
                Ok(a) if plan(c, &spec, max, &new, a) == Ok(vec![]) => Ok(()),
                Ok(_) => Err(MISMATCH.into()),
                Err(e) => Err(e.clone()),
            };
        }
        if r.is_err() && self.is_open() {
            for s in steps[..sent].iter().rev() {
                self.roll_back(cx, &s.undo);
            }
            after = self.read_held(cx, true).map_err(|e| err_text(e, "read-back"));
        }
        r = r.map_err(|e| super::after_rollback(e, after.as_ref() == Ok(&h)));
        if let Ok(a) = after {
            show(&a);
        }
        r
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let Some(b) = self.model.buttons else { return Err(NO_BUTTONS.into()) };
        if !self.live() {
            return Err("Mouse tidak terhubung.".into());
        }
        let remappable = self.model.caps.onboard.remappable;
        let (mut write, mut undo, mut want) = (Vec::new(), Vec::new(), Vec::new());
        for (slot, code) in new.iter().enumerate().filter(|(_, c)| **c != UNKNOWN_BUTTON) {
            let id = b.ids[slot];
            if id == 0 {
                if *code != DEFAULT_BUTTONS[slot] {
                    return Err(format!("mouse ini tidak punya tombol {}", slot + 1));
                }
                continue;
            }
            let old = self.read_record(cx, b, id).map_err(|e| err_text(e, "baca tombol"))?;
            if keys::decode(&old, b.actions) == *code {
                continue;
            }
            if !remappable.contains(&slot) {
                return Err("tombol kiri tidak boleh diubah".into());
            }
            let rec = b.record(id, code).map_err(|e| format!("tombol {}: {e}", slot + 1))?;
            let args = |r: &Record| [&[1, id, 0], &r[..]].concat();
            write.push((razer::SET_BUTTON, args(&rec), b.write_tid));
            undo.push((razer::SET_BUTTON, args(&old), b.write_tid));
            want.push((id, rec));
        }
        if write.is_empty() {
            let now = self.read_buttons(cx, b);
            cx.update(|s| s.buttons = Some(now));
            return Ok(());
        }
        self.check_writes(&write)?;
        self.backup(cx, b)?;
        self.not_held(cx)?;
        let mut r = self.send(cx, &write);
        for (id, rec) in &want {
            r = r.and_then(|_| match self.read_record(cx, b, *id) {
                Ok(got) if got == *rec => Ok(()),
                Ok(_) => Err(MISMATCH.into()),
                Err(e) => Err(err_text(e, "read-back tombol")),
            });
        }
        if r.is_err() && self.is_open() {
            self.roll_back(cx, &undo);
        }
        if let Err(e) = r {
            let back = self.is_open() && undo.iter().all(|(_, a, _)| self.read_record(cx, b, a[1]).is_ok_and(|now| now[..] == a[3..]));
            r = Err(super::after_rollback(e, back));
        }
        if self.is_open() {
            let now = self.read_buttons(cx, b);
            cx.update(|s| s.buttons = Some(now));
        }
        r
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        let mut d = RazerOm::new(&UNKNOWN);
        (d.failed, d.skipped) = (vec![(0x00A5, None)], vec![(0x0FFF, Instant::now() + FAMILY_RETRY)]);
        d.forget_waits();
        assert!(d.failed.is_empty() && d.skipped.is_empty());
    }
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// A mouse in memory: answers only under its transaction ids, refuses what it does not have.
    #[derive(Default)]
    pub struct Sim {
        tids: Vec<u8>,
        mode: u8,
        dpi: Option<(u16, u16)>,
        stages: Option<(u8, Vec<(u8, u16, u16)>)>,
        legacy: Option<u8>,
        ext: Option<u8>,
        battery: Option<u8>,
        sleep: Option<u16>,
        low: Option<u8>,
        lift: Option<u8>,
        /// wheel mode, acceleration, smart reel
        wheel: Option<[u8; 3]>,
        glow: HashMap<u8, u8>,
        buttons: HashMap<u8, [u8; 7]>,
        /// writes that are answered "ok" and not kept
        ignore: Vec<(u8, u8)>,
        log: Vec<[u8; LEN]>,
    }

    impl Sim {
        pub fn answer(&mut self, q: &[u8; LEN]) -> Vec<u8> {
            self.log.push(*q);
            let (tid, size, class, id) = (q[1], q[5] as usize, q[6], q[7]);
            if !self.tids.contains(&tid) {
                return vec![0; LEN];
            }
            let a = q[8..88].to_vec();
            let mut d = a[..size].to_vec();
            let keep = !self.ignore.contains(&(class, id));
            let be = |i: usize| u16::from_be_bytes([a[i], a[i + 1]]);
            let ok = match (class, id) {
                (0, 0x81) => {
                    d = vec![1, 7];
                    true
                }
                (0, 0x84) => {
                    d = vec![self.mode, 0];
                    true
                }
                (4, 0x85) => self.dpi.map(|(x, y)| d[1..5].copy_from_slice(&[x.to_be_bytes(), y.to_be_bytes()].concat())).is_some(),
                (4, 0x05) => {
                    if keep {
                        self.dpi = Some((be(1), be(3)));
                    }
                    true
                }
                (4, 0x86) => self
                    .stages
                    .as_ref()
                    .map(|(active, list)| {
                        (d[1], d[2]) = (*active, list.len() as u8);
                        for (i, (n, x, y)) in list.iter().enumerate() {
                            d[3 + 7 * i] = *n;
                            d[4 + 7 * i..8 + 7 * i].copy_from_slice(&[x.to_be_bytes(), y.to_be_bytes()].concat());
                        }
                    })
                    .is_some(),
                (4, 0x06) => {
                    if keep {
                        let list = (0..a[2] as usize).map(|i| (a[3 + 7 * i], be(4 + 7 * i), be(6 + 7 * i))).collect();
                        self.stages = Some((a[1], list));
                    }
                    true
                }
                (0, 0x85) => self.legacy.map(|c| d[0] = c).is_some(),
                (0, 0x05) => {
                    if keep {
                        self.legacy = Some(a[0]);
                    }
                    true
                }
                (0, 0xC0) => self.ext.map(|c| d[1] = c).is_some(),
                (0, 0x40) => {
                    if keep && a[0] == 0 {
                        self.ext = Some(a[1]);
                    }
                    true
                }
                (7, 0x80) => self.battery.map(|b| d[1] = b).is_some(),
                (7, 0x84) => true,
                (7, 0x83) => self.sleep.map(|s| d.copy_from_slice(&s.to_be_bytes())).is_some(),
                (7, 0x03) => {
                    if keep {
                        self.sleep = Some(be(0));
                    }
                    true
                }
                (7, 0x81) => self.low.map(|l| d[0] = l).is_some(),
                (7, 0x01) => {
                    if keep {
                        self.low = Some(a[0]);
                    }
                    true
                }
                (0x0B, 0x85) => self.lift.map(|l| d[2] = l).is_some(),
                (0x0B, 0x0B) => {
                    if keep {
                        self.lift = Some(a[3]);
                    }
                    true
                }
                (2, 0x94 | 0x96 | 0x97) => {
                    let k = [0x94, 0x96, 0x97].iter().position(|&x| x == id).unwrap();
                    self.wheel.map(|w| d[1] = w[k]).is_some()
                }
                (2, 0x14 | 0x16 | 0x17) => {
                    let k = [0x14, 0x16, 0x17].iter().position(|&x| x == id).unwrap();
                    if let Some(w) = self.wheel.as_mut().filter(|_| keep) {
                        w[k] = a[1];
                    }
                    true
                }
                (0x0F, 0x84) | (3, 0x83) => self.glow.get(&a[1]).map(|&v| d[2] = v).is_some(),
                (0x0F, 0x04) | (3, 0x03) => {
                    if keep {
                        self.glow.insert(a[1], a[2]);
                    }
                    true
                }
                (2, 0x8C) => self.buttons.get(&a[1]).map(|r| d[3..10].copy_from_slice(r)).is_some(),
                (2, 0x0C) => {
                    if keep {
                        self.buttons.insert(a[1], std::array::from_fn(|i| a[3 + i]));
                    }
                    true
                }
                _ => false,
            };
            let mut r = [0u8; LEN];
            r[0] = if ok { 2 } else { ST_NOT_SUPPORTED };
            (r[1], r[5], r[6], r[7]) = (tid, d.len() as u8, class, id);
            r[8..8 + d.len()].copy_from_slice(&d);
            r[88] = crc(&r);
            r.to_vec()
        }
    }

    fn cx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_: &crate::device::State, _: Event| {}) }
    }

    /// Every group with listed ids (not `UNKNOWN`).
    static MODELS: [&Model; 8] =
        [&WIRED_MICE, &WIRELESS_MICE, &VIPER_V2_PRO, &VIPER_V3, &VIPER_MINI, &BASILISK_PRO, &BASILISK_V3_MICE, &DIAMONDBACK_MICE];

    /// A wireless mouse with three stages, 1000 Hz (legacy command) and a battery.
    fn mouse(tid: u8) -> Sim {
        Sim {
            tids: vec![tid],
            dpi: Some((800, 800)),
            stages: Some((2, vec![(0, 400, 400), (1, 800, 800), (2, 1600, 1600)])),
            legacy: Some(1),
            battery: Some(128),
            sleep: Some(300),
            low: Some(77),
            ..Sim::default()
        }
    }

    fn open(model: &'static Model, pid: u16, sim: Sim) -> (RazerOm, Ctx) {
        let (mut d, cx) = (RazerOm::new(model), cx());
        d.sim = Some(sim);
        d.spec = model.specs.iter().find(|s| s.pid == pid).copied();
        assert!(d.spec.is_some(), "{pid:04X}");
        (d.name, d.dongle) = (info(pid).0.into(), info(pid).1);
        d.connected(&cx, true);
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        (d, cx)
    }

    fn sim(d: &mut RazerOm) -> &mut Sim {
        d.sim.as_mut().unwrap()
    }

    /// (transaction id, class, id, args) of every write sent.
    fn writes(d: &mut RazerOm) -> Vec<(u8, u8, u8, Vec<u8>)> {
        let sent = sim(d).log.iter().filter(|f| f[7] & 0x80 == 0);
        sent.map(|f| (f[1], f[6], f[7], f[8..8 + f[5] as usize].to_vec())).collect()
    }

    fn settings(cx: &Ctx) -> Settings {
        cx.state().settings.unwrap()
    }

    #[test]
    fn every_openmouse_mouse_is_in_one_group() {
        let mut seen = std::collections::BTreeSet::new();
        for m in MODELS {
            assert_eq!(m.specs.len(), m.caps.usb_ids.len());
            for (s, id) in m.specs.iter().zip(m.caps.usb_ids) {
                assert_eq!(*id, (VID, s.pid));
                assert!(seen.insert(s.pid), "{:04X} twice", s.pid);
                assert_ne!(info(s.pid).0, "Razer", "{:04X} has no name", s.pid);
                assert!(!NEVER.contains(&s.pid));
            }
            assert!(!m.caps.verified && m.caps.rates_hz.iter().all(|&r| r <= 4000));
        }
        // openrazer's list minus the three that predate the 90-byte report
        for m in razer::OTHER_MICE {
            assert_eq!(seen.contains(&m.pid), ![0x0013, 0x0016, 0x0029].contains(&m.pid), "{:04X}", m.pid);
        }
        for m in razer::PROVEN_MICE.iter().chain(&razer::VIPER_HS_MICE).chain(&razer::BASILISK_MICE) {
            assert!(!seen.contains(&m.pid), "{:04X} belongs to razer.rs", m.pid);
        }
        assert!(CAPS_UNKNOWN.usb_ids.is_empty());
    }

    #[test]
    fn a_cable_is_found_in_any_group() {
        // Mamba 2012: receiver 0025 is a wireless product, its cable 0024 a wired one
        assert!(info(0x0025).1 && info(0x0024) == (info(0x0025).0, false));
        assert_eq!(cable_of(info(0x0025).0, &[0x0025, 0x0024], &[]), Some(0x0024));
        assert_eq!(cable_of(info(0x0025).0, &[0x0025, 0x0024], &[(0x0024, None)]), None);
        assert_eq!(cable_of(info(0x00C1).0, &[0x00C1, 0x00C0], &[]), Some(0x00C0));
        assert_eq!(cable_of(info(0x00C1).0, &[0x00C1, 0x0024], &[]), None);
    }

    #[test]
    fn only_the_edited_stage_changes_and_is_read_back() {
        let (mut d, cx) = open(&WIRELESS_MICE, 0x00C3, mouse(T_1F));
        let cur = settings(&cx);
        assert_eq!((cur.dpi_count, cur.active_stage, &cur.dpi[..4]), (3, 2, &[400, 800, 1600, 0][..]));
        assert_eq!((cur.rate_idx, cur.extras["sleep"], cur.extras["low_power"]), (3, 300, 30));
        assert_eq!(cx.state().battery.unwrap().percent, Some(50));

        // another stage: the table only, with the others as they were
        let mut new = cur.clone();
        new.dpi[2] = 3200;
        d.apply_settings(&cx, new.clone()).unwrap();
        let w = writes(&mut d);
        assert_eq!(w.len(), 1);
        assert_eq!((w[0].0, w[0].1, w[0].2, w[0].3.len()), (T_1F, 4, 6, 0x26));
        assert_eq!(w[0].3[..10], [1, 2, 3, 0, 0x01, 0x90, 0x01, 0x90, 0, 0]);
        assert_eq!(settings(&cx).dpi[..3], [400, 800, 3200]);

        // another active stage: the DPI in use, then the table
        sim(&mut d).log.clear();
        new.active_stage = 1;
        d.apply_settings(&cx, new.clone()).unwrap();
        let w = writes(&mut d);
        assert_eq!(w.iter().map(|w| w.2).collect::<Vec<_>>(), [5, 6]);
        assert_eq!(w[0].3, [1, 0x01, 0x90, 0x01, 0x90, 0, 0]);
        assert_eq!(sim(&mut d).dpi, Some((400, 400)));

        // nothing changed, nothing written; an odd or too high value and a stage count are refused
        sim(&mut d).log.clear();
        d.apply_settings(&cx, new.clone()).unwrap();
        for bad in [Settings { dpi_count: 2, ..new.clone() }, Settings { dpi: crate::protocol::stages([425, 800, 3200]), ..new.clone() }, Settings { dpi: crate::protocol::stages([30050, 800, 3200]), ..new }] {
            assert!(d.apply_settings(&cx, bad).is_err());
        }
        assert!(writes(&mut d).is_empty());
    }

    #[test]
    fn polling_by_product() {
        // Viper V3 Pro dongle: extended command, repeated as commit; up to 4000 Hz
        let mut s = mouse(T_1F);
        (s.legacy, s.ext) = (None, Some(8));
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, s);
        assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap(), RATES);
        let mut new = settings(&cx);
        new.rate_idx = 5;
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(writes(&mut d), [(T_1F, 0, 0x40, vec![0, 2]), (T_1F, 0, 0x40, vec![1, 2])]);
        assert_eq!(settings(&cx).rate_idx, 5);

        // a 1000 Hz mouse with the legacy command
        let (mut d, cx) = open(&WIRELESS_MICE, 0x00C4, mouse(T_1F));
        assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap(), RATES_1K);
        let mut new = settings(&cx);
        new.rate_idx = 4;
        assert!(d.apply_settings(&cx, new.clone()).is_err());
        assert!(writes(&mut d).is_empty());
        new.rate_idx = 2;
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(writes(&mut d), [(T_1F, 0, 5, vec![2])]);

        // the dock polls as fast as its mouse: legacy answer = 1000 Hz at most
        let (_, cx) = open(&WIRELESS_MICE, DOCK, mouse(T_1F));
        assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap(), RATES_1K);
    }

    #[test]
    fn a_value_the_mouse_did_not_keep_is_rolled_back() {
        let mut s = mouse(T_1F);
        s.ignore = vec![(7, 0x03)];
        let (mut d, cx) = open(&WIRELESS_MICE, 0x00C3, s);
        let mut new = settings(&cx);
        new.dpi[1] = 1200;
        new.extras.insert("sleep".into(), 600);
        assert_eq!(d.apply_settings(&cx, new), Err(format!("{MISMATCH}, dikembalikan")));
        assert_eq!(sim(&mut d).dpi, Some((800, 800)));
        assert_eq!(sim(&mut d).stages.as_ref().unwrap().1[1], (1, 800, 800));
        assert_eq!(settings(&cx).dpi[1], 800);
    }

    #[test]
    fn polling_is_put_back_too() {
        let mut s = mouse(T_1F);
        s.ignore = vec![(7, 0x03)];
        let (mut d, cx) = open(&WIRELESS_MICE, 0x00C4, s);
        let old = settings(&cx);
        assert_ne!(old.rate_idx, 2);
        let mut new = old.clone();
        new.rate_idx = 2;
        new.extras.insert("sleep".into(), 600);
        assert_eq!(d.apply_settings(&cx, new), Err(format!("{MISMATCH}, dikembalikan")));
        assert_eq!(writes(&mut d).iter().filter(|w| (w.1, w.2) == (0, 5)).count(), 2);
        assert_eq!(settings(&cx).rate_idx, old.rate_idx);
    }

    #[test]
    fn nothing_is_written_while_synapse_holds_the_mouse() {
        let mut s = mouse(T_1F);
        s.mode = DRIVER_MODE;
        let (mut d, cx) = open(&WIRELESS_MICE, 0x00C3, s);
        assert!(cx.state().error.unwrap().starts_with(HELD_PREFIX));
        let mut new = settings(&cx);
        new.dpi[0] = 500;
        assert!(d.apply_settings(&cx, new).is_err());
        assert!(writes(&mut d).is_empty());
    }

    #[test]
    fn a_sleeping_mouse_is_asked_once() {
        let (mut d, cx) = (RazerOm::new(&WIRELESS_MICE), cx());
        d.sim = Some(Sim::default());
        d.spec = WIRELESS.iter().find(|s| s.pid == 0x00C3).copied();
        d.read_all(&cx);
        assert_eq!(sim(&mut d).log.len(), 1);
        assert_eq!((cx.state().responding, cx.state().error.as_deref()), (false, Some(ASLEEP_MSG)));
    }

    #[test]
    fn older_mice_use_their_own_dpi_store() {
        for (model, pid, tid, get, set) in [(&WIRED_MICE, 0x0078, T_FF, 0, 1), (&WIRED_MICE, 0x0084, T_3F, 0, 0)] {
            let mut s = mouse(tid);
            (s.stages, s.battery) = (None, None);
            let (mut d, cx) = open(model, pid, s);
            let mut new = settings(&cx);
            assert_eq!((new.dpi_count, new.dpi[0]), (1, 800));
            assert!(cx.state().battery_none && new.extras.is_empty());
            new.dpi[0] = 1800;
            d.apply_settings(&cx, new).unwrap();
            assert_eq!(writes(&mut d), [(tid, 4, 5, vec![set, 0x07, 0x08, 0x07, 0x08, 0, 0])]);
            assert!(sim(&mut d).log.iter().filter(|f| (f[6], f[7]) == (4, 0x85)).all(|f| f[8] == get));
            assert!(sim(&mut d).log.iter().all(|f| f[6] != 7), "no battery command on a wired mouse");
        }
    }

    #[test]
    fn eight_thousand_hz_and_other_commands_are_refused() {
        let spec = V3[1];
        let ok = |cmd: Cmd, args: &[u8]| allowed(&frame(spec.tid, cmd, args), &VIPER_V3, &spec, spec.max_dpi, None);
        assert!(ok(razer::SET_RATE_HS, &[0, 2]));
        assert!(!ok(razer::SET_RATE_HS, &[0, 1]));
        assert!(!ok(SET_RATE, &[0]));
        assert!(!ok((2, 0x00, 0x04), &[3, 0])); // device mode
        assert!(!ok((0x16, 0x00, 0x82), &[])); // serial
        assert!(!ok((2, 0x00, 0x05), &[1, 0]));
        assert!(!ok(razer::SET_DPI, &[1, 0x9C, 0x40, 0x9C, 0x40, 0, 0])); // 40000 on a 35000 sensor
        // an undo never writes a rate the app itself would not, nor a command no one here sends
        let undo = |f: [u8; LEN]| allowed(&f, &VIPER_V3, &spec, spec.max_dpi, Some(f));
        assert!(!undo(frame(spec.tid, razer::SET_RATE_HS, &[0, 1])));
        assert!(undo(frame(spec.tid, razer::SET_RATE_HS, &[0, 8])));
        assert!(!undo(frame(spec.tid, (2, 0x00, 0x04), &[3, 0])));
        // lift-off and buttons stay with the mice that have them
        let wired = WIRED[0];
        for (cmd, args) in [(razer::SET_LIFT, &[0, 4, 1, 1][..]), (razer::SET_BUTTON, &[1, 2, 0, 0, 0, 0, 0, 0, 0, 0]), (razer::GET_BATTERY, &[])] {
            assert!(!allowed(&frame(wired.tid, cmd, args), &WIRED_MICE, &wired, wired.max_dpi, None));
        }
    }

    #[test]
    fn lift_off_and_low_power() {
        let mut s = mouse(T_1F);
        (s.legacy, s.ext, s.lift) = (None, Some(8), Some(1));
        let (mut d, cx) = open(&VIPER_V2_PRO, 0x00A6, s);
        let mut new = settings(&cx);
        assert_eq!(new.extras["lod"], 2);
        new.extras.insert("lod".into(), 3);
        new.extras.insert("low_power".into(), 50);
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(writes(&mut d), [(T_1F, 0x0B, 0x0B, vec![0, 4, 1, 2]), (T_1F, 7, 1, vec![128, 0])]);

        // above 1000 Hz the mouse has no low power limit
        let mut s = mouse(T_1F);
        (s.legacy, s.ext) = (None, Some(4));
        let (mut d, cx) = open(&WIRELESS_MICE, 0x009F, s);
        let mut new = settings(&cx);
        new.extras.insert("low_power".into(), 50);
        assert!(d.apply_settings(&cx, new.clone()).is_err());
        assert!(writes(&mut d).is_empty());
        new.rate_idx = 3;
        d.apply_settings(&cx, new).unwrap();
    }

    #[test]
    fn scroll_wheel_and_light_of_the_basilisk_v3() {
        let mut s = mouse(T_1F);
        (s.battery, s.wheel, s.glow) = (None, Some([0, 0, 1]), HashMap::from([(1, 255), (4, 64)]));
        let (mut d, cx) = open(&BASILISK_V3_MICE, 0x0099, s);
        let mut new = settings(&cx);
        assert_eq!((new.extras["wheel_mode"], new.extras["wheel_accel"], new.extras["smart_reel"]), (0, 0, 1));
        assert!(!new.extras.contains_key("glow"), "two zones at different brightness");
        new.extras.insert("wheel_mode".into(), 1);
        new.extras.insert("glow".into(), 50);
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(
            writes(&mut d),
            [(T_1F, 2, 0x14, vec![1, 1]), (T_1F, 0x0F, 4, vec![1, 1, 128]), (T_1F, 0x0F, 4, vec![1, 4, 128])]
        );
        assert_eq!(settings(&cx).extras["glow"], 50);

        let mut s = mouse(T_FF);
        (s.battery, s.glow) = (None, HashMap::from([(BACKLIGHT, 0)]));
        let (mut d, cx) = open(&DIAMONDBACK_MICE, 0x004C, s);
        let mut new = settings(&cx);
        new.extras.insert("glow".into(), 100);
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(writes(&mut d), [(T_FF, 3, 3, vec![1, BACKLIGHT, 255])]);
    }

    fn config_dir() {
        let _ = CONFIG_DIR.set(std::env::temp_dir().join("wispmouse-razer-om-test"));
    }

    #[test]
    fn viper_v3_buttons() {
        config_dir();
        let mut s = mouse(T_1F);
        s.tids.push(T_BUTTON);
        for (id, rec) in [(1, [1, 1, 1]), (2, [1, 1, 2]), (4, [1, 1, 4]), (5, [1, 1, 5]), (0x60, [6, 1, 6]), (9, [1, 1, 9]), (10, [1, 1, 10])] {
            s.buttons.insert(id, [rec[0], rec[1], rec[2], 0, 0, 0, 0]);
        }
        let (mut d, cx) = open(&VIPER_V3, 0x00C0, s);
        let cur = cx.state().buttons.unwrap();
        assert_eq!(cur, [LEFT, RIGHT, MIDDLE, BACK, FORWARD, DPI_CYCLE, WHEEL_UP, WHEEL_DOWN]);

        let mut new = cur;
        (new[3], new[6]) = (LEFT, OFF);
        d.apply_buttons(&cx, new).unwrap();
        let w = writes(&mut d);
        assert_eq!(w, [(T_BUTTON, 2, 0x0C, vec![1, 4, 0, 1, 1, 1, 0, 0, 0, 0]), (T_BUTTON, 2, 0x0C, vec![1, 9, 0, 0, 0, 0, 0, 0, 0, 0])]);
        assert_eq!(cx.state().buttons.unwrap(), new);

        // left button, the unmapped middle one, a key, another action on the wheel: nothing is sent
        for (slot, code) in [(0, RIGHT), (2, BACK), (1, [0x10, 0, 4, 0]), (6, BACK), (5, LEFT)] {
            sim(&mut d).log.clear();
            let mut bad = new;
            bad[slot] = code;
            assert!(d.apply_buttons(&cx, bad).is_err(), "slot {slot}");
            assert!(writes(&mut d).is_empty());
        }

        // not kept: the old record goes back
        sim(&mut d).log.clear();
        sim(&mut d).ignore = vec![(2, 0x0C)];
        let mut other = new;
        other[1] = BACK;
        assert_eq!(d.apply_buttons(&cx, other), Err(format!("{MISMATCH}, dikembalikan")));
        assert_eq!(writes(&mut d).last().unwrap().3, [1, 2, 0, 1, 1, 2, 0, 0, 0, 0]);
    }

    #[test]
    fn viper_mini_takes_keys_under_its_own_id() {
        config_dir();
        let mut s = mouse(T_FF);
        (s.stages, s.battery) = (None, None);
        s.tids.push(T_1F);
        for id in [1, 2, 3, 4, 5] {
            s.buttons.insert(id, [1, 1, id, 0, 0, 0, 0]);
        }
        s.buttons.insert(0x60, [6, 1, 6, 0, 0, 0, 0]);
        let (mut d, cx) = open(&VIPER_MINI, 0x008A, s);
        let mut new = cx.state().buttons.unwrap();
        assert_eq!(new[..5], [LEFT, RIGHT, MIDDLE, BACK, FORWARD]);
        new[3] = [0x10, 1, 6, 0]; // Ctrl+C
        d.apply_buttons(&cx, new).unwrap();
        assert_eq!(writes(&mut d), [(T_1F, 2, 0x0C, vec![1, 4, 0, 2, 2, 1, 6, 0, 0, 0])]);
        new[4] = [0x10, 0, 224, 0];
        assert!(d.apply_buttons(&cx, new).is_err());
    }

    #[test]
    fn a_mouse_no_list_has_is_identified_with_reads_only() {
        let (mut d, cx) = (RazerOm::new(&UNKNOWN), cx());
        assert!(!d.model_known() && d.family() == [(VID, 1)] && WIRED_MICE.caps.id != d.caps().id);
        let mut s = mouse(T_FF);
        (s.dpi, s.stages, s.battery) = (Some((26000, 26000)), None, None);
        d.sim = Some(s);
        assert!(d.identify(&cx, 0x0123));
        assert_eq!(d.spec.unwrap().tid, T_FF);
        assert!(writes(&mut d).is_empty());
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!(st.limits.unwrap().dpi_ranges.unwrap()[0].max, 26000);
        assert!(st.buttons.is_none() && st.battery_none);
        let mut new = st.settings.unwrap();
        assert!(new.extras.is_empty());
        new.dpi[0] = 1600;
        sim(&mut d).log.clear();
        d.apply_settings(&cx, new).unwrap();
        assert_eq!(writes(&mut d), [(T_FF, 4, 5, vec![1, 0x06, 0x40, 0x06, 0x40, 0, 0])]);
        assert_eq!(d.apply_buttons(&cx, DEFAULT_BUTTONS), Err(NO_BUTTONS.to_string()));

        // a keyboard answers the firmware read but has no DPI
        let mut d = RazerOm::new(&UNKNOWN);
        d.sim = Some(Sim { tids: vec![T_1F], ..Sim::default() });
        assert!(!d.identify(&cx, 0x0200) && d.spec.is_none());
        assert!(writes(&mut d).is_empty());
    }
}
