// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/razer/devices.ts, src/razer/codec.ts, src/drivers/razer/hid.ts,
// src/drivers/razer/viper-hid.ts, src/drivers/razer/viper-mini-hid.ts, src/drivers/razer/cobra-hid.ts
// Two lift-off heights, rotation, sensitivity curve and 8000 Hz: OpenMouse-Project/mouse-protocol (AGPL-3.0) @da38edb:
// src/razer/codec.ts, src/razer/devices.ts, src/drivers/razer/hid.ts
//! The Razer mice OpenMouse drives and razer.rs does not, and Razer mice no list has yet. Same 90-byte feature report
//! as razer.rs (frames and replies are its `frame` / `parse_reply`), but OpenMouse's commands and argument bytes, with
//! one fixed transaction id per product. See docs/razer-protocol.md.
//!
//! Read: firmware, DPI, DPI stages, polling (both commands), battery, sleep, low power limit, lift-off, rotation,
//! sensitivity curve, receiver light, scroll wheel, light brightness, buttons. Written, only the field the user changed,
//! read back and undone on a mismatch: those except firmware and battery. Never firmware/DFU, pairing, serial or device
//! mode; 8000 Hz only on the receiver of the Viper V3 Pro.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::razer::{self, crc, err_text, frame, parse_battery, parse_stages, talk, with_cable, Cmd, Pace, Stages, XErr, ANGLE, ANGLE_OFF, LEN};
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
/// `[_, _, level, lift-off - 1, landing - 1]`: the level of the simple mode and the two heights of the other one.
const GET_LIFT: Cmd = (5, 0x0B, 0x85);
/// `[0, 4, lift-off - 1, landing - 1, 0..]`; refused (status 3) until that mode is switched on (`ARM`).
const SET_PAIR: Cmd = (10, 0x0B, 0x05);
/// Dynamic Sensitivity: `[1, on]`, and its curve `[1, 0 classic / 1 natural / 2 jump / 3 custom]`.
const GET_SENS: Cmd = (2, 0x0B, 0x90);
const SET_SENS: Cmd = (2, 0x0B, 0x10);
const GET_CURVE: Cmd = (2, 0x0B, 0x91);
const SET_CURVE: Cmd = (2, 0x0B, 0x11);
/// What the light of the receiver shows (openrazer, under `T_FF`).
const GET_DONGLE: Cmd = (1, 0x07, 0x90);
const SET_DONGLE: Cmd = (1, 0x07, 0x10);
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

const RATES_8K: [u16; 6] = [125, 500, 1000, 2000, 4000, 8000];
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
    /// And 8000 Hz.
    top: bool,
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
    Spec { pid, tid, max_dpi, fast: false, top: false, ext: false, commit: None, get_store: 1, set_store: 1, table: true }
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
    const fn top(mut self) -> Spec {
        self.top = true;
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
static V3: [Spec; 2] = [s(0x00C0, T_1F, 35000), s(0x00C1, T_1F, 35000).fast().top().commit()];
static V3_HS: [Spec; 1] = [s(0x00B8, T_1F, 30000)];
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
    let groups: [&[Spec]; 9] = [&WIRED, &WIRELESS, &LIFT, &V3, &V3_HS, &MINI, &WHEEL_PRO, &BASILISK_V3, &DIAMONDBACK];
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
    /// Lift, or a lift-off and a landing height of their own.
    Lift2,
    /// The sensor turned by some degrees.
    Turn,
    /// Dynamic Sensitivity.
    Curve,
    /// The light of the receiver.
    Dongle,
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

/// "lod" value of the mode with two heights.
const TWO: u16 = 4;
/// Makes the mouse take `SET_PAIR`.
const ARM: [u8; 4] = [0, 4, 4, 1];

/// The two heights (lift-off, landing) in Synapse's numbers. Landing is always the lower one: the mouse stores another
/// pair without a word, but Synapse cannot even show it.
fn pair_of(a: &[u8]) -> Option<(u16, u16)> {
    let (up, down) = (*a.get(3)? as u16 + 1, *a.get(4)? as u16 + 1);
    ((2..=26).contains(&up) && down < up).then_some((up, down))
}

/// What a request for the lift-off settings `[lod, lift_off, landing]` comes to. The heights count only in their mode, and
/// landing gives way, as Synapse's slider does.
fn settle_lift(want: &mut [Option<u16>], cur: &[Option<u16>]) {
    if want[0] != Some(TWO) {
        want[1..].copy_from_slice(&cur[1..]);
        return;
    }
    let up = want[1].unwrap_or(2);
    want[1] = Some(up);
    want[2] = Some(want[2].unwrap_or(1).min(up - 1));
}

/// Writes for `[lod, lift_off, landing]` and those that undo them. Writing a level is what leaves the mode with two heights.
fn lift_change(want: &[Option<u16>], raw: &Raw, two: bool) -> (Vec<(Cmd, Vec<u8>)>, Vec<(Cmd, Vec<u8>)>) {
    let a = &raw[0].1;
    let level = |v: u8| (razer::SET_LIFT, vec![0, 4, 1, v]);
    let pair = |(up, down): (u16, u16)| {
        vec![(razer::SET_LIFT, ARM.to_vec()), (SET_PAIR, vec![0, 4, up as u8 - 1, down as u8 - 1, 0, 0, 0, 0, 0, 0])]
    };
    let old_pair = pair_of(a).map(pair).unwrap_or_default();
    match want {
        [Some(TWO), Some(up), Some(down)] => {
            let mut undo = old_pair;
            if !two {
                undo.push(level(a[2]));
            }
            (pair((*up, *down)), undo)
        }
        [Some(v), ..] => (vec![level(v.saturating_sub(1) as u8)], if two { old_pair } else { vec![level(a[2])] }),
        _ => (vec![], vec![]),
    }
}

impl Feat {
    /// The settings it holds, in the order of `parse`.
    fn keys(self) -> &'static [&'static str] {
        match self {
            Feat::Lift => &["lod"],
            Feat::Lift2 => &["lod", "lift_off", "landing"],
            Feat::Turn => &["angle_fix"],
            Feat::Curve => &["dynamic_sens"],
            Feat::Dongle => &["rx_light"],
            Feat::Wheel => &["wheel_mode"],
            Feat::Accel => &["wheel_accel"],
            Feat::Reel => &["smart_reel"],
            Feat::Sleep => &["sleep"],
            Feat::LowPower => &["low_power"],
            Feat::Glow | Feat::GlowStd => &["glow"],
        }
    }

    fn tid(self, spec: &Spec) -> u8 {
        if self == Feat::Dongle { T_FF } else { spec.tid }
    }

    /// (command, args, shortest reply)
    fn reads(self) -> Vec<(Cmd, Vec<u8>, usize)> {
        match self {
            Feat::Lift => vec![(GET_LIFT, vec![], 3)],
            Feat::Lift2 => vec![(GET_LIFT, vec![], 5)],
            Feat::Turn => vec![(razer::GET_ANGLE, vec![1], 3)],
            Feat::Curve => vec![(GET_SENS, vec![1], 2), (GET_CURVE, vec![1], 2)],
            Feat::Dongle => vec![(GET_DONGLE, vec![], 1)],
            Feat::Wheel => vec![(GET_WHEEL, vec![1], 2)],
            Feat::Accel => vec![(razer::GET_WHEEL_ACCEL, vec![1], 2)],
            Feat::Reel => vec![(GET_REEL, vec![1], 2)],
            Feat::Sleep => vec![(razer::GET_SLEEP, vec![], 2)],
            Feat::LowPower => vec![(GET_LOW, vec![], 1)],
            Feat::Glow => ZONES.iter().map(|&z| (GET_GLOW, vec![1, z], 3)).collect(),
            Feat::GlowStd => vec![(GET_GLOW_STD, vec![1, BACKLIGHT], 3)],
        }
    }

    /// The value of each key; None = a state with no name here (two zones at different brightness). `two`: `Held::two`.
    fn parse(self, r: &Raw, two: bool) -> Vec<Option<u16>> {
        if self != Feat::Lift2 {
            return vec![self.parse_one(r)];
        }
        let pair = pair_of(&r[0].1);
        vec![if two { Some(TWO) } else { Feat::Lift.parse_one(r) }, pair.map(|p| p.0), pair.map(|p| p.1)]
    }

    fn parse_one(self, r: &Raw) -> Option<u16> {
        let a = &r.first()?.1;
        match self {
            Feat::Lift | Feat::Lift2 => (a[2] <= 2).then(|| a[2] as u16 + 1),
            Feat::Turn => match a[1] {
                0 => Some(ANGLE_OFF),
                1 => Some(a[2] as u16),
                _ => None,
            },
            Feat::Curve => match (a[1], r.get(1)?.1[1]) {
                (0, _) => Some(0),
                (1, c @ 0..=2) => Some(c as u16 + 1),
                _ => None,
            },
            Feat::Dongle => Some(a[0] as u16),
            Feat::Wheel => Some(a[1] as u16),
            Feat::Accel | Feat::Reel => Some((a[1] != 0) as u16),
            Feat::Sleep => Some(u16::from_be_bytes([a[0], a[1]])),
            Feat::LowPower => Some(to_percent(a[0])),
            Feat::Glow | Feat::GlowStd => r.iter().all(|(_, b)| b[2] == a[2]).then(|| to_percent(a[2])),
        }
    }

    /// The commands that set `v` (`Lift2`: `lift_change`).
    fn writes(self, v: u16, r: &Raw) -> Vec<(Cmd, Vec<u8>)> {
        match self {
            Feat::Lift | Feat::Lift2 => vec![(razer::SET_LIFT, vec![0, 4, 1, v.saturating_sub(1) as u8])],
            // off keeps the stored angle
            Feat::Turn if v == ANGLE_OFF => vec![(razer::SET_ANGLE, vec![1, 0, r[0].1[2]])],
            Feat::Turn => vec![(razer::SET_ANGLE, vec![1, 1, v as u8])],
            // off keeps the stored curve; on: the curve first
            Feat::Curve if v == 0 => vec![(SET_SENS, vec![1, 0])],
            Feat::Curve => vec![(SET_CURVE, vec![1, v as u8 - 1]), (SET_SENS, vec![1, 1])],
            Feat::Dongle => vec![(SET_DONGLE, vec![v as u8])],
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
            Feat::Lift | Feat::Lift2 => vec![(razer::SET_LIFT, vec![0, 4, 1, a[2]])],
            Feat::Turn => vec![(razer::SET_ANGLE, vec![1, a[1], a[2]])],
            Feat::Curve => {
                let curve = r.get(1).map(|(_, c)| (SET_CURVE, vec![1, c[1]]));
                curve.into_iter().chain([(SET_SENS, vec![1, a[1]])]).collect()
            }
            Feat::Dongle => vec![(SET_DONGLE, vec![a[0]])],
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
    /// Every button takes every action.
    free: bool,
}

/// Viper V3 Pro / HyperSpeed: Razer calls all eight controls programmable. The records are the ones Synapse Web writes to
/// the V4 mice with the same buttons; pressed and confirmed on a V3 Pro so far: mouse buttons, wheel, DPI button and off.
static BUTTONS_V3: Buttons =
    Buttons { ids: [1, 2, 3, 4, 5, 0x60, 9, 10], read_tid: None, write_tid: T_BUTTON, actions: keys::ACTIONS, free: true };
static BUTTONS_MINI: Buttons =
    Buttons { ids: [1, 2, 3, 4, 5, 0x60, 0, 0], read_tid: Some(T_1F), write_tid: T_1F, actions: &ACTIONS_MINI, free: false };

impl Buttons {
    /// The record for `b`, when these mice take it.
    fn record(&self, b: &Button) -> Result<Record, String> {
        if self.free {
            return keys::encode(b, self.actions, false);
        }
        if b[0] == 0x10 {
            if b[1] == 0 && b[2] >= 224 {
                return Err("kombinasi yang isinya hanya Ctrl/Shift/Alt/Win tidak didukung mouse ini".into());
            }
            return keys::encode(b, self.actions, false);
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
/// `X_LOD` with the mode of two heights, which are the two sliders after it (the window shows them only in that mode).
const X_LOD2: Extra = extra("lod", "Lift-off distance", &[(1, "Rendah"), (2, "Sedang"), (3, "Tinggi"), (TWO, "Asimetris")]);
const X_UP: Extra = extra("lift_off", "Tinggi saat diangkat", &[]);
const X_DOWN: Extra = extra("landing", "Tinggi saat ditaruh", &[]);
const X_TURN: Extra = extra("angle_fix", "Koreksi sudut", ANGLE);
const X_CURVE: Extra = extra("dynamic_sens", "Sensitivitas dinamis", &[(0, "Mati"), (1, "Klasik"), (2, "Natural"), (3, "Lompat")]);
const X_DONGLE: Extra = extra("rx_light", "Lampu receiver", &[(1, "Status koneksi"), (2, "Level baterai"), (3, "Baterai lemah")]);
const X_SLEEP: Extra = extra("sleep", "Tidur setelah", SLEEP);
const X_LOW: Extra = extra("low_power", "Hemat daya saat baterai di bawah", LOW_POWER);
const X_WHEEL: Extra = extra("wheel_mode", "Mode roda scroll", WHEEL);
const X_ACCEL: Extra = extra("wheel_accel", "Akselerasi scroll", TOGGLE);
const X_REEL: Extra = extra("smart_reel", "Smart-Reel (roda bebas otomatis)", TOGGLE);
const X_GLOW: Extra = extra("glow", "Kecerahan lampu", GLOW);

static EX_POWER: [Extra; 2] = [X_SLEEP, X_LOW];
static EX_LIFT: [Extra; 3] = [X_LOD, X_SLEEP, X_LOW];
static EX_LIFT2: [Extra; 5] = [X_LOD2, X_UP, X_DOWN, X_SLEEP, X_LOW];
static EX_V3: [Extra; 8] = [X_LOD2, X_UP, X_DOWN, X_TURN, X_CURVE, X_SLEEP, X_LOW, X_DONGLE];
static EX_WHEEL: [Extra; 5] = [X_WHEEL, X_ACCEL, X_REEL, X_SLEEP, X_LOW];
static EX_BASILISK_V3: [Extra; 4] = [X_WHEEL, X_ACCEL, X_REEL, X_GLOW];
static EX_GLOW: [Extra; 1] = [X_GLOW];

const ONBOARD_V3: Onboard = Onboard {
    remappable: &[1, 2, 3, 4, 5, 6, 7],
    button_actions: keys::ACTIONS,
    button_labels: &["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "Tombol DPI", "Scroll atas", "Scroll bawah"],
    stages_editable: true,
    ..NO_ONBOARD
};
const ONBOARD_STAGES: Onboard = Onboard { stages_editable: true, ..NO_ONBOARD };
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
static V3_IDS: [(u16, u16); 2] = ids(&V3);
static V3_HS_IDS: [(u16, u16); 1] = ids(&V3_HS);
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
    caps("razer-viper-v2-pro", &["Razer Viper V2 Pro"], 30000, &RATES_1K, true, &EX_LIFT2, ONBOARD_STAGES, &LIFT_IDS);
pub static CAPS_V3: Caps =
    caps("razer-viper-v3", &["Razer Viper V3 Pro"], 35000, &RATES_8K, true, &EX_V3, ONBOARD_V3, &V3_IDS);
pub static CAPS_V3_HS: Caps =
    caps("razer-viper-v3-hs", &["Razer Viper V3 HyperSpeed"], 30000, &RATES_1K, true, &EX_LIFT, ONBOARD_V3, &V3_HS_IDS);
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
pub static VIPER_V2_PRO: Model = model(&CAPS_LIFT, &LIFT, &[Feat::Lift2, Feat::Sleep, Feat::LowPower]);
pub static VIPER_V3: Model = Model {
    buttons: Some(&BUTTONS_V3),
    ..model(&CAPS_V3, &V3, &[Feat::Lift2, Feat::Turn, Feat::Curve, Feat::Sleep, Feat::LowPower, Feat::Dongle])
};
pub static VIPER_V3_HS: Model =
    Model { buttons: Some(&BUTTONS_V3), ..model(&CAPS_V3_HS, &V3_HS, &[Feat::Lift, Feat::Sleep, Feat::LowPower]) };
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
    /// The mouse uses the two heights, not the level (`Feat::Lift2`).
    two: bool,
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
        for (&key, v) in f.keys().iter().zip(f.parse(raw, h.two)) {
            if let Some(v) = v.filter(|v| c.extras.iter().any(|x| x.key == key && x.accepts(*v))) {
                extras.insert(key.to_string(), v);
            }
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

/// Rates this product may be set to (the start of its caps' list). The legacy polling command (`ext` false) stops at
/// 1000 Hz, which is how the dock says its mouse does too.
fn rates_of(c: &Caps, spec: &Spec, ext: Option<bool>) -> &'static [u16] {
    let n = match ext {
        Some(false) => 3,
        _ if spec.top => 6,
        _ if spec.fast => 5,
        _ => 3,
    };
    &c.rates_hz[..n]
}

/// Decides what to write: only what `new` changes from `h`, the answers read just before.
fn plan(c: &Caps, spec: &Spec, max_dpi: u16, new: &Settings, h: &Held) -> Result<Vec<Step>, String> {
    let cur = settings_of(c, h);
    if new.dpi_count != cur.dpi_count && !(h.table.is_some() && c.takes_stages(new.dpi_count)) {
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
            // more or fewer stages: the ids go on counting from the first one
            let (had, first) = (table.list.len(), table.list[0].0);
            want.list = (0..new.dpi_count as usize)
                .map(|i| table.list.get(i).copied().unwrap_or((first.wrapping_add(i as u8), 0, 0)))
                .collect();
            for (i, st) in want.list.iter_mut().enumerate() {
                if new.dpi[i] != cur.dpi[i] || i >= had {
                    check(i, new.dpi[i])?;
                    (st.1, st.2) = (new.dpi[i], new.dpi[i]);
                }
            }
            if want != *table {
                let at = want.active as usize - 1;
                let (mut write, mut undo) = (Vec::new(), Vec::new());
                // the DPI in use changes only when the active stage or its value does
                if want.active != table.active || table.list.get(at) != Some(&want.list[at]) {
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
        // an old rate we do not write is not put back
        let undo = if rates_of(c, spec, Some(ext)).contains(&hz_of(ext, old)) { rate_write(spec, ext, old) } else { vec![] };
        steps.push(Step { write: rate_write(spec, ext, code), undo });
        hz = target;
    }

    for (k, v) in &new.extras {
        let Some(x) = c.extras.iter().find(|x| x.key == k) else { return Err(format!("setting {k} tidak dikenal")) };
        if !x.accepts(*v) {
            return Err(format!("nilai {v} tidak valid untuk {}", x.label));
        }
        if !h.feats.iter().any(|(f, _)| f.keys().contains(&k.as_str())) {
            // over the cable there is no receiver to ask: a preset keeps its value for later
            if Feat::Dongle.keys().contains(&k.as_str()) {
                continue;
            }
            return Err(format!("{} tidak terbaca dari mouse ini", x.label));
        }
    }
    for (f, raw) in &h.feats {
        let now = f.parse(raw, h.two);
        let mut want: Vec<_> = f.keys().iter().zip(&now).map(|(k, v)| new.extras.get(*k).copied().or(*v)).collect();
        if *f == Feat::Lift2 && want != now {
            settle_lift(&mut want, &now);
        }
        let Some(v) = want[0].filter(|_| want != now) else { continue };
        if *f == Feat::LowPower && hz > 1000 {
            return Err("hemat daya hanya bisa diatur di polling rate 1000 Hz ke bawah".into());
        }
        let (write, undo) = if *f == Feat::Lift2 { lift_change(&want, raw, h.two) } else { (f.writes(v, raw), f.restore(raw)) };
        let tid = |w: Vec<(Cmd, Vec<u8>)>| w.into_iter().map(|(c, a)| (c, a, f.tid(spec))).collect::<Vec<Write>>();
        steps.push(Step { write: tid(write), undo: tid(undo) });
    }
    Ok(steps)
}

// ---------------------------------------------------------------- whitelist

/// Commands that may put back a value the app itself would not write. Not polling: an old rate is only put back when it
/// is one the app writes, so those undo frames go through the normal rules below.
const UNDO: [Cmd; 15] = [
    razer::SET_DPI, SET_STAGES, razer::SET_SLEEP, SET_LOW, razer::SET_LIFT, SET_WHEEL, razer::SET_WHEEL_ACCEL, SET_REEL,
    SET_GLOW, SET_GLOW_STD, razer::SET_BUTTON, razer::SET_ANGLE, SET_SENS, SET_CURVE, SET_DONGLE,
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
    let lift = has(Feat::Lift) || has(Feat::Lift2);
    let receiver = tid == T_FF && has(Feat::Dongle) && info(spec.pid).1;
    if undo.as_ref() == Some(f) && UNDO.contains(&cmd) {
        return match cmd {
            razer::SET_BUTTON => m.buttons.is_some_and(|b| tid == b.write_tid),
            SET_DONGLE => receiver,
            _ => own,
        };
    }
    let dpi = |v: u16| (DPI_MIN..=max_dpi).contains(&v);
    let code_ok = |ext: bool, code: u8| {
        let hz = hz_of(ext, code);
        let list: &[u16] = match ext {
            true if spec.top => &RATES_8K,
            true if spec.fast => &RATES,
            _ => &RATES_1K,
        };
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
            return tid == b.write_tid && a[0] == 1 && a[1] != 1 && control(a[1]) && a[2] == 0 && b.record(&code) == Ok(rec);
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
        GET_LIFT => own && lift && zero(0),
        razer::GET_LIFT => own && has(Feat::Lift2) && a[..4] == [0, 4, 0, 0],
        razer::SET_LIFT => {
            own && match a[..3] {
                [0, 4, 1] => lift && a[3] <= 2,
                [0, 4, 4] => has(Feat::Lift2) && a[3] <= 1,
                _ => false,
            }
        }
        SET_PAIR => own && has(Feat::Lift2) && a[..2] == [0, 4] && (1..=25).contains(&a[2]) && a[3] < a[2] && zero(4),
        razer::SET_TRACKING => own && has(Feat::Lift2) && a[..3] == [0, 4, 1],
        razer::GET_ANGLE => own && has(Feat::Turn) && a[..3] == [1, 0, 0],
        razer::SET_ANGLE => own && has(Feat::Turn) && a[0] == 1 && a[1] <= 1 && X_TURN.accepts(a[2] as u16),
        GET_SENS | GET_CURVE => own && has(Feat::Curve) && a[..2] == [1, 0],
        SET_SENS => own && has(Feat::Curve) && a[0] == 1 && a[1] <= 1,
        SET_CURVE => own && has(Feat::Curve) && a[0] == 1 && a[1] <= 2,
        GET_DONGLE => receiver && a[0] == 0,
        SET_DONGLE => receiver && X_DONGLE.accepts(a[0] as u16),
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

/// How long openrazer waits for an answer of each product; its receivers pass a request on by radio first. The other
/// listed ones have a cable and answer at once (0.6 ms there).
const MS_32: [u16; 44] = [
    0x006F, 0x0070, 0x0072, 0x0073, 0x0077, 0x0080, 0x0083, 0x0086, 0x0088, 0x0090, 0x009A, 0x009C, 0x00A5, 0x00A6, 0x00A7,
    0x00A8, 0x00AA, 0x00AB, 0x00AF, 0x00B0, 0x00B4, 0x00B6, 0x00B7, 0x00B9, 0x00BE, 0x00BF, 0x00C0, 0x00C2, 0x00C3, 0x00C4,
    0x00C5, 0x00C7, 0x00C8, 0x00CC, 0x00CD, 0x00D0, 0x00D1, 0x00D3, 0x00D4, 0x00D6, 0x00D7, 0x00DA, 0x00DB, 0x00DE,
];
/// With the ones openrazer does not have: the dock, 00E7 and 00E8.
const MS_60: [u16; 14] =
    [0x007A, 0x007B, 0x007C, 0x007D, 0x009E, 0x009F, DOCK, 0x00B8, 0x00C1, 0x00DF, 0x00E5, 0x00E6, 0x00E7, 0x00E8];
const MS_400: [u16; 4] = [0x0062, 0x0094, 0x0095, 0x00E0];
/// A receiver that changes its polling rate drops the radio link for a moment.
const SETTLE: Duration = Duration::from_millis(150);

/// `listed` false: a product no list has may be a receiver, so it gets the longer wait.
fn pace_of(pid: u16, listed: bool) -> Pace {
    let (first, sends) = match pid {
        _ if !listed || MS_60.contains(&pid) => (60, 3),
        _ if MS_32.contains(&pid) => (32, 3),
        _ if MS_400.contains(&pid) => (400, 2),
        _ => (20, 3),
    };
    Pace { first: Duration::from_millis(first), again: Duration::from_millis(20), reads: 10, sends }
}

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
    /// The mode with two heights, as this driver last wrote it (None = not yet).
    two: Option<bool>,
    /// Settings that gave no answer when everything was read: a write does not fail on them.
    absent: Vec<Feat>,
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
            two: None,
            absent: Vec::new(),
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
            return Ok(talk(s, q, Pace { sends: 1, reads: 1, ..pace_of(spec.pid, true) })?);
        }
        let mut pace = pace_of(spec.pid, !self.model.unknown);
        if self.probing {
            pace.sends = 1;
        }
        let dev = self.dev.as_mut().ok_or_else(|| XErr::Io("tidak terhubung".into()))?;
        let d = talk(dev, q, pace)?;
        if self.dongle && [razer::SET_RATE_HS, SET_RATE].iter().any(|c| (q[6], q[7]) == (c.1, c.2)) {
            sleep(SETTLE);
        }
        Ok(d)
    }

    /// One request/answer under `tid`. An I/O error drops the device (the worker reconnects).
    fn call_as(&mut self, cx: &Ctx, cmd: Cmd, args: &[u8], tid: u8) -> Result<Vec<u8>, XErr> {
        let res = self.exchange(&frame(tid, cmd, args));
        match cmd {
            SET_PAIR if res.is_ok() => self.two = Some(true),
            razer::SET_LIFT if res.is_ok() && args[2] == 1 => self.two = Some(false),
            _ => {}
        }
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

    /// Everything, read again before each change. `strict`: a setting that gives no answer fails the read (apply),
    /// unless it never did (`absent`); else it is left out (display).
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
        let mut absent = Vec::new();
        for &f in self.model.feats {
            if f == Feat::Dongle && !self.dongle {
                continue;
            }
            let must = strict && !self.absent.contains(&f);
            let tid = self.spec.map_or(T_1F, |s| f.tid(&s));
            let mut got: Raw = Vec::new();
            for (cmd, args, min) in f.reads() {
                match self.call_as(cx, cmd, &args, tid) {
                    Ok(d) if d.len() >= min => got.push((args, d)),
                    Err(XErr::NotSupported) => {}
                    Err(e @ XErr::Io(_)) => return Err(e),
                    _ if must => return Err(XErr::NoReply),
                    _ => {}
                }
            }
            if got.is_empty() {
                absent.push(f);
            } else {
                feats.push((f, got));
            }
        }
        if !strict {
            self.absent = absent;
        }
        let two = feats.iter().any(|(f, _)| *f == Feat::Lift2) && self.reads_two(cx);
        Ok(Held { dpi, table, rate, feats, two })
    }

    /// Is the lift-off in the mode with two heights? What this driver wrote counts; before that the sensor setting the V4
    /// mice tell the mode with (`[0, 4, mode, level]`), where nothing but that mode is believed.
    fn reads_two(&mut self, cx: &Ctx) -> bool {
        self.two.unwrap_or_else(|| self.read(cx, razer::GET_LIFT, &[0, 4], 4).is_ok_and(|d| d[2] == TWO as u8))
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
            let mut r = self.call_as(cx, *cmd, args, *tid);
            if *cmd == SET_PAIR {
                // one unit of the V3 Pro did not take the pair after `ARM`: OpenMouse's two other ways to switch it on
                let other: [&[(Cmd, &[u8])]; 2] =
                    [&[(razer::SET_LIFT, &[0, 4, 4, 0])], &[(razer::SET_TRACKING, &[0, 4, 1]), (razer::SET_LIFT, &ARM)]];
                for arm in other {
                    if !matches!(r, Err(XErr::Failed)) {
                        break;
                    }
                    for (c, a) in arm {
                        let _ = self.call_as(cx, *c, a, *tid);
                    }
                    r = self.call_as(cx, *cmd, args, *tid);
                }
            }
            r.map_err(|e| err_text(e, "tulis ke mouse"))?;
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

    /// Every read this mouse is asked, answered or not; a silent mouse is also asked for its firmware under the other ids.
    fn diagnose(&mut self, cx: &Ctx) -> Option<String> {
        let spec = self.spec?;
        let first = pace_of(spec.pid, !self.model.unknown).first.as_millis();
        let mut out = format!(
            "Razer {} ({:04X}), {}, id {:02X}, tunggu {first} ms, interface kontrol: {}\n",
            self.name, spec.pid, if self.dongle { MODE_DONGLE } else { MODE_CABLE }, spec.tid, control_paths(spec.pid).len()
        );
        out += &razer::apps_line();
        let own = |(cmd, args): (Cmd, Vec<u8>)| frame(spec.tid, cmd, &args);
        let mut rest: Vec<[u8; LEN]> = [
            (razer::GET_MODE, vec![]),
            (GET_DPI, vec![spec.get_store]),
            (GET_STAGES, vec![spec.get_store]),
            (razer::GET_RATE_HS, vec![0]),
            (GET_RATE, vec![]),
            (razer::GET_BATTERY, vec![]),
            (razer::GET_CHARGING, vec![]),
            (razer::GET_LIFT, vec![0, 4]),
        ]
        .into_iter()
        .map(own)
        .collect();
        rest.extend(self.model.feats.iter().flat_map(|f| f.reads().into_iter().map(|(cmd, args, _)| frame(f.tid(&spec), cmd, &args))));
        if let Some(b) = self.model.buttons {
            let tid = b.read_tid.unwrap_or(spec.tid);
            rest.extend(b.ids.iter().filter(|id| **id != 0).map(|id| frame(tid, razer::GET_BUTTON, &[1, *id, 0])));
        }
        let max = self.max_dpi().max(self.seen_max);
        rest.retain(|q| allowed(q, self.model, &spec, max, None));
        let firmware = |tid| frame(tid, razer::GET_FIRMWARE, &[]);
        let other: Vec<_> = [T_1F, T_FF, T_3F].into_iter().filter(|t| *t != spec.tid).map(firmware).collect();
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return Some(out + &razer::probe_all(s, firmware(spec.tid), &rest, &other).0);
        }
        let dev = self.dev.as_mut()?;
        let (text, gone) = razer::probe_all(dev, firmware(spec.tid), &rest, &other);
        out += &text;
        if gone {
            self.release();
            cx.update(|s| (s.connected, s.responding) = (false, false));
        }
        Some(out)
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
            let rec = b.record(code).map_err(|e| format!("tombol {}: {e}", slot + 1))?;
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
        /// The two heights as sent, whether `SET_PAIR` is taken now, and the `SET_LIFT` value that switches it on.
        pair: (u8, u8),
        armed: bool,
        arm: u8,
        /// What `razer::GET_LIFT` tells.
        sensor: Option<[u8; 2]>,
        /// rotation, curve and receiver light as stored
        turn: Option<[u8; 2]>,
        curve: Option<[u8; 2]>,
        led: Option<u8>,
        /// Commands that get no answer.
        mute: Vec<(u8, u8)>,
        /// The answer to the last request.
        reply: Vec<u8>,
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
            if !self.tids.contains(&tid) || self.mute.contains(&(class, id)) {
                return vec![0; LEN];
            }
            let mut failed = false;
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
                (0x0B, 0x85) => self.lift.map(|l| d[2..].copy_from_slice(&[l, self.pair.0, self.pair.1])).is_some(),
                (0x0B, 0x8B) => self.sensor.map(|s| d[2..4].copy_from_slice(&s)).is_some(),
                (0x0B, 0x03) => true,
                (0x0B, 0x0B) => {
                    if a[2] == 4 {
                        self.armed = a[3] == self.arm;
                    } else if keep {
                        (self.lift, self.armed) = (Some(a[3]), false);
                    }
                    true
                }
                (0x0B, 0x05) => {
                    failed = !self.armed;
                    if keep && self.armed {
                        self.pair = (a[2], a[3]);
                    }
                    true
                }
                (0x0B, 0x94) => self.turn.map(|t| d[1..3].copy_from_slice(&t)).is_some(),
                (0x0B, 0x14) => {
                    self.turn = Some([a[1], a[2]]);
                    true
                }
                (0x0B, 0x90 | 0x91) => self.curve.map(|c| d[1] = c[(id - 0x90) as usize]).is_some(),
                (0x0B, 0x10 | 0x11) => self.curve.as_mut().map(|c| c[(id - 0x10) as usize] = a[1]).is_some(),
                (7, 0x90) => self.led.map(|l| d[0] = l).is_some(),
                (7, 0x10) => self.led.as_mut().map(|l| *l = a[0]).is_some(),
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
            r[0] = match ok {
                _ if failed => 3,
                true => 2,
                false => 5,
            };
            (r[1], r[5], r[6], r[7]) = (tid, d.len() as u8, class, id);
            r[8..8 + d.len()].copy_from_slice(&d);
            r[88] = crc(&r);
            r.to_vec()
        }
    }

    impl razer::Port for Sim {
        fn send(&mut self, q: &[u8; LEN]) -> Result<(), String> {
            self.reply = self.answer(q);
            Ok(())
        }
        fn answer(&mut self) -> Result<Vec<u8>, String> {
            Ok(self.reply.clone())
        }
        fn wait(&mut self, _: Duration) {}
    }

    fn cx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_: &crate::device::State, _: Event| {}) }
    }

    /// Every group with listed ids (not `UNKNOWN`).
    static MODELS: [&Model; 9] = [
        &WIRED_MICE, &WIRELESS_MICE, &VIPER_V2_PRO, &VIPER_V3, &VIPER_V3_HS, &VIPER_MINI, &BASILISK_PRO, &BASILISK_V3_MICE,
        &DIAMONDBACK_MICE,
    ];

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
            // 8000 Hz: the receiver of the Viper V3 Pro only
            assert!(!m.caps.verified && (m.caps.rates_hz.contains(&8000)) == m.specs.iter().any(|s| s.top));
            assert!(m.specs.iter().all(|s| !s.top || s.pid == 0x00C1));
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
        // Viper V3 Pro dongle: extended command, repeated as commit; up to 8000 Hz
        let mut s = mouse(T_1F);
        (s.legacy, s.ext) = (None, Some(8));
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, s);
        assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap(), RATES_8K);
        let mut new = settings(&cx);
        for (idx, code) in [(5, 2), (6, 1)] {
            sim(&mut d).log.clear();
            new.rate_idx = idx;
            d.apply_settings(&cx, new.clone()).unwrap();
            assert_eq!(writes(&mut d), [(T_1F, 0, 0x40, vec![0, code]), (T_1F, 0, 0x40, vec![1, code])]);
            assert_eq!(settings(&cx).rate_idx, idx);
        }

        // its cable stops at 1000 Hz, the others with the extended command at 4000
        let (_, cx) = open(&VIPER_V3, 0x00C0, mouse(T_1F));
        assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap(), RATES_1K);
        let mut s = mouse(T_1F);
        (s.legacy, s.ext) = (None, Some(8));
        let (_, cx) = open(&WIRELESS_MICE, 0x009F, s);
        assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap(), RATES);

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
    fn other_commands_are_refused() {
        let spec = V3[1];
        let ok = |cmd: Cmd, args: &[u8]| allowed(&frame(spec.tid, cmd, args), &VIPER_V3, &spec, spec.max_dpi, None);
        assert!(ok(razer::SET_RATE_HS, &[0, 2]) && ok(razer::SET_RATE_HS, &[1, 1]));
        // 8000 Hz on its cable and on another receiver
        for (m, s) in [(&VIPER_V3, V3[0]), (&WIRELESS_MICE, *WIRELESS.iter().find(|s| s.pid == 0x009F).unwrap())] {
            let f = frame(s.tid, razer::SET_RATE_HS, &[0, 1]);
            assert!(!allowed(&f, m, &s, s.max_dpi, None) && !allowed(&f, m, &s, s.max_dpi, Some(f)));
        }
        // the receiver light under its own id only, and never pairing (07 0x)
        let led = |s: &Spec, tid, cmd, v| allowed(&frame(tid, cmd, &[v]), &VIPER_V3, s, s.max_dpi, None);
        assert!(led(&spec, T_FF, SET_DONGLE, 3) && !led(&spec, T_1F, SET_DONGLE, 3) && !led(&spec, T_FF, SET_DONGLE, 4));
        assert!(!led(&V3[0], T_FF, SET_DONGLE, 1) && !led(&spec, T_FF, SET_LOW, 77));
        // the sensor settings: nothing but the forms Razer's own software sends
        for bad in [[0, 4, 1, 3], [0, 4, 4, 2], [0, 4, 6, 0], [1, 4, 1, 0]] {
            assert!(!ok(razer::SET_LIFT, &bad), "{bad:?}");
        }
        for bad in [[0, 4, 5, 5], [0, 4, 26, 1], [0, 4, 0, 0], [0, 3, 5, 1]] {
            assert!(!ok(SET_PAIR, &[&bad[..], &[0; 6]].concat()), "{bad:?}");
        }
        assert!(ok(SET_PAIR, &[0, 4, 25, 24, 0, 0, 0, 0, 0, 0]));
        assert!(ok(razer::SET_ANGLE, &[1, 1, 212]) && !ok(razer::SET_ANGLE, &[1, 1, 45]) && !ok(razer::SET_ANGLE, &[1, 2, 0]));
        assert!(!ok(SET_CURVE, &[1, 3]) && !ok(SET_SENS, &[0, 1]));
        assert!(!ok(SET_RATE, &[0]));
        assert!(!ok((2, 0x00, 0x04), &[3, 0])); // device mode
        assert!(!ok((0x16, 0x00, 0x82), &[])); // serial
        assert!(!ok((2, 0x00, 0x05), &[1, 0]));
        assert!(!ok(razer::SET_DPI, &[1, 0x9C, 0x40, 0x9C, 0x40, 0, 0])); // 40000 on a 35000 sensor
        // an undo never writes a rate the app itself would not, nor a command no one here sends
        let undo = |f: [u8; LEN]| allowed(&f, &VIPER_V3, &spec, spec.max_dpi, Some(f));
        assert!(!undo(frame(spec.tid, razer::SET_RATE_HS, &[0, 3])));
        assert!(undo(frame(spec.tid, razer::SET_RATE_HS, &[0, 8])));
        assert!(undo(frame(T_FF, SET_DONGLE, &[0])) && !undo(frame(T_1F, SET_DONGLE, &[0])));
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

    /// A Viper V3 Pro on its receiver: everything it can hold, in the simple lift-off mode with an old pair (26/25).
    fn v3_pro() -> Sim {
        let mut s = mouse(T_1F);
        s.tids.extend([T_BUTTON, T_FF]);
        (s.legacy, s.ext, s.lift, s.pair, s.arm) = (None, Some(8), Some(0), (25, 24), 1);
        (s.sensor, s.turn, s.curve, s.led) = (Some([1, 0]), Some([0, 5]), Some([0, 1]), Some(1));
        s
    }

    fn change(d: &mut RazerOm, cx: &Ctx, list: &[(&str, u16)]) -> Result<Vec<(u8, u8, u8, Vec<u8>)>, String> {
        sim(d).log.clear();
        let mut new = settings(cx);
        new.extras.extend(list.iter().map(|(k, v)| (k.to_string(), *v)));
        d.apply_settings(cx, new)?;
        Ok(writes(d))
    }

    #[test]
    fn two_lift_off_heights() {
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, v3_pro());
        let x = settings(&cx).extras;
        assert_eq!((x["lod"], x["lift_off"], x["landing"]), (1, 26, 25));
        let arm = |v| (T_1F, 0x0B, 0x0B, vec![0, 4, 4, v]);
        let pair = |up, down| (T_1F, 0x0B, 5, vec![0, 4, up, down, 0, 0, 0, 0, 0, 0]);
        // in the simple mode the heights mean nothing (a preset brings its own along)
        assert_eq!(change(&mut d, &cx, &[("lift_off", 5), ("landing", 2)]).unwrap(), []);
        // on: what the user set, landing below lift-off
        assert_eq!(change(&mut d, &cx, &[("lod", 4), ("lift_off", 10), ("landing", 25)]).unwrap(), [arm(1), pair(9, 8)]);
        let x = settings(&cx).extras;
        assert_eq!((x["lod"], x["lift_off"], x["landing"]), (4, 10, 9));
        assert_eq!(change(&mut d, &cx, &[("landing", 3)]).unwrap(), [arm(1), pair(9, 2)]);
        assert_eq!(change(&mut d, &cx, &[("sleep", 600)]).unwrap().len(), 1, "the pair is left alone");
        // back: a level
        assert_eq!(change(&mut d, &cx, &[("lod", 2)]).unwrap(), [(T_1F, 0x0B, 0x0B, vec![0, 4, 1, 1])]);
        assert_eq!(settings(&cx).extras["lod"], 2);

        // the unit that wants the other form first
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, Sim { arm: 0, ..v3_pro() });
        assert_eq!(change(&mut d, &cx, &[("lod", 4), ("lift_off", 3), ("landing", 1)]).unwrap(), [arm(1), pair(2, 0), arm(0), pair(2, 0)]);
        assert_eq!(settings(&cx).extras["lod"], 4);

        // one that takes neither: back to the level it was on
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, Sim { arm: 9, ..v3_pro() });
        assert!(change(&mut d, &cx, &[("lod", 4), ("lift_off", 3)]).is_err());
        assert_eq!((settings(&cx).extras["lod"], sim(&mut d).lift, sim(&mut d).pair), (1, Some(0), (25, 24)));

        // the mode the mouse was found in; a pair Synapse cannot show is not shown nor written along with something else
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, Sim { sensor: Some([4, 1]), pair: (1, 25), ..v3_pro() });
        let x = settings(&cx).extras;
        assert_eq!((x["lod"], x.get("lift_off"), x.get("landing")), (4, None, None));
        assert_eq!(change(&mut d, &cx, &[("sleep", 600)]).unwrap().len(), 1);
        assert_eq!(change(&mut d, &cx, &[("lift_off", 6)]).unwrap(), [arm(1), pair(5, 0)]);
    }

    #[test]
    fn rotation_curve_and_receiver_light() {
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, v3_pro());
        let x = settings(&cx).extras;
        assert_eq!((x["angle_fix"], x["dynamic_sens"], x["rx_light"]), (ANGLE_OFF, 0, 1));
        let turn = |a: &[u8]| (T_1F, 0x0B, 0x14, a.to_vec());
        assert_eq!(change(&mut d, &cx, &[("angle_fix", 246)]).unwrap(), [turn(&[1, 1, 246])]);
        assert_eq!(change(&mut d, &cx, &[("angle_fix", ANGLE_OFF)]).unwrap(), [turn(&[1, 0, 246])], "off keeps the angle");
        let w = change(&mut d, &cx, &[("dynamic_sens", 3)]).unwrap();
        assert_eq!(w, [(T_1F, 0x0B, 0x11, vec![1, 2]), (T_1F, 0x0B, 0x10, vec![1, 1])]);
        assert_eq!(change(&mut d, &cx, &[("dynamic_sens", 0)]).unwrap(), [(T_1F, 0x0B, 0x10, vec![1, 0])]);
        assert_eq!(change(&mut d, &cx, &[("rx_light", 3)]).unwrap(), [(T_FF, 7, 0x10, vec![3])]);

        // a curve the user drew in Synapse has no name here, and stays when something else changes
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, Sim { curve: Some([1, 3]), ..v3_pro() });
        assert!(!settings(&cx).extras.contains_key("dynamic_sens"));
        assert_eq!(change(&mut d, &cx, &[("sleep", 600)]).unwrap().len(), 1);

        // over the cable there is no receiver: not asked, and a preset with its light still applies
        let (mut d, cx) = open(&VIPER_V3, 0x00C0, Sim { ext: None, legacy: Some(1), ..v3_pro() });
        assert!(!settings(&cx).extras.contains_key("rx_light"));
        assert_eq!(change(&mut d, &cx, &[("rx_light", 3), ("sleep", 600)]).unwrap(), [(T_1F, 7, 3, vec![2, 88])]);
        assert!(sim(&mut d).log.iter().all(|f| (f[6], f[7]) != (7, 0x90)));
    }

    /// Older firmware has no rotation nor curve. No answer to those must not stop the rest from being changed.
    #[test]
    fn a_setting_without_an_answer_does_not_block_the_others() {
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, Sim { mute: vec![(0x0B, 0x94), (0x0B, 0x90), (0x0B, 0x91)], ..v3_pro() });
        let x = settings(&cx).extras;
        assert!(!x.contains_key("angle_fix") && !x.contains_key("dynamic_sens") && x["sleep"] == 300);
        assert_eq!(change(&mut d, &cx, &[("sleep", 600)]).unwrap().len(), 1);
        assert!(change(&mut d, &cx, &[("angle_fix", 5)]).unwrap_err().contains("tidak terbaca"));
        // but one that did answer has to answer again
        sim(&mut d).mute.push((7, 0x83));
        assert!(change(&mut d, &cx, &[("low_power", 50)]).is_err() && writes(&mut d).is_empty());
    }

    #[test]
    fn stages_are_added_and_removed() {
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, v3_pro());
        let mut new = settings(&cx);
        (new.dpi_count, new.dpi[3], new.dpi[4]) = (5, 3200, 6400);
        d.apply_settings(&cx, new.clone()).unwrap();
        let w = writes(&mut d);
        assert_eq!((w.len(), w[0].2, &w[0].3[..3]), (1, 6, &[1, 2, 5][..]), "the DPI in use stays");
        assert_eq!(w[0].3[24..38], [3, 0x0C, 0x80, 0x0C, 0x80, 0, 0, 4, 0x19, 0x00, 0x19, 0x00, 0, 0]);
        assert_eq!(settings(&cx).dpi[..5], [400, 800, 1600, 3200, 6400]);
        (new.dpi_count, new.active_stage, new.dpi) = (1, 1, crate::protocol::stages([400]));
        d.apply_settings(&cx, new.clone()).unwrap();
        assert_eq!((settings(&cx).dpi_count, sim(&mut d).dpi), (1, Some((400, 400))));
        for (n, dpi) in [(0, [400, 400]), (6, [400, 400]), (2, [400, 425])] {
            let bad = Settings { dpi_count: n, dpi: crate::protocol::stages(dpi), ..new.clone() };
            assert!(d.apply_settings(&cx, bad).is_err(), "{n}");
        }
        // not kept: the old table goes back
        sim(&mut d).ignore = vec![(4, 6)];
        (new.dpi_count, new.dpi[1]) = (2, 900);
        assert!(d.apply_settings(&cx, new).is_err());
        assert_eq!(settings(&cx).dpi_count, 1);
    }

    #[test]
    fn the_report_only_reads() {
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, v3_pro());
        let text = d.diagnose(&cx).unwrap();
        assert!(text.starts_with("Razer Viper V3 Pro (00C1), 2.4 GHz, id 1F, tunggu 60 ms"), "{text}");
        for line in ["00/81 id 1F: 01 07", "0B/8B id 1F: 00 04 01 00", "0B/94 id 1F: 01 00 05", "07/90 id FF: 01", "02/8C id 1F: status 5"] {
            assert!(text.contains(line), "{line}\n{text}");
        }
        assert!(writes(&mut d).is_empty() && text.len() < 4000);
        // a silent mouse: its firmware under every id, nothing else
        let (mut d, cx) = open(&VIPER_V3, 0x00C1, v3_pro());
        sim(&mut d).tids = vec![T_FF];
        let text = d.diagnose(&cx).unwrap();
        assert!(text.contains("00/81 id 1F: bukan jawaban ini") && text.contains("00/81 id FF: 01 07"), "{text}");
        assert_eq!(sim(&mut d).log.len(), 4);
    }

    /// The waits of openrazer; every product has one, and only the receivers are slow.
    #[test]
    fn waits_per_product() {
        let first = |pid, listed| pace_of(pid, listed).first.as_millis();
        assert_eq!((first(0x00C1, true), first(0x00C0, true), first(0x0084, true), first(0x0123, false)), (60, 32, 20, 60));
        for m in MODELS {
            for s in m.specs.iter().filter(|s| info(s.pid).1 && s.tid == T_1F) {
                assert!(first(s.pid, true) >= 32, "{:04X}", s.pid);
            }
        }
        let lists = [&MS_32[..], &MS_60, &MS_400].concat();
        assert_eq!(lists.iter().collect::<std::collections::BTreeSet<_>>().len(), lists.len(), "listed twice");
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
        for (id, rec) in [(1, [1, 1, 1]), (2, [1, 1, 2]), (3, [1, 1, 3]), (4, [1, 1, 4]), (5, [1, 1, 5]), (0x60, [6, 1, 6]), (9, [1, 1, 9]), (10, [1, 1, 10])] {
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

        // the middle button, a key alone and with Ctrl, a wheel and the DPI button with another job
        for (slot, code, rec) in [
            (2, BACK, [1, 1, 4, 0]),
            (1, [0x10, 0, 4, 0], [2, 2, 0, 4]),
            (3, [0x10, 1, 6, 0], [2, 2, 1, 6]),
            (6, FORWARD, [1, 1, 5, 0]),
            (5, MIDDLE, [1, 1, 3, 0]),
        ] {
            sim(&mut d).log.clear();
            new[slot] = code;
            d.apply_buttons(&cx, new).unwrap();
            let w = writes(&mut d);
            assert_eq!((w.len(), &w[0].3[3..7]), (1, &rec[..]), "slot {slot}");
            assert_eq!(cx.state().buttons.unwrap(), new);
        }

        // the left button stays, and an action no one knows is not sent
        for (slot, code) in [(0, RIGHT), (1, [0x77, 1, 2, 3])] {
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
        assert_eq!(writes(&mut d).last().unwrap().3, [1, 2, 0, 2, 2, 0, 4, 0, 0, 0]);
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

    /// Plugged in as Windows shows it: the control collection is the mouse one, which is only open to feature reports.
    fn plug(pid: u16, mut s: Sim) -> crate::replay::Replay {
        use crate::replay::{col, feature_mouse};
        feature_mouse(VID, pid, "Razer", &[col(1, 2, 9, 0, FEATURE_LEN), col(1, 6, 16, 0, 0)], move |f| {
            if let Some(q) = f {
                s.reply = s.answer(q.try_into().unwrap());
            }
            s.reply.clone()
        })
    }

    /// Up to 1.0.11 every answer lost its last byte on Windows, so a Viper V3 Pro that answered at once was "asleep".
    #[test]
    fn answers_through_windows() {
        let _m = plug(0x00C1, v3_pro());
        let (was, now) = crate::replay::whole_app(|s| (s.dpi[1], s.rate_idx) = (900, 1));
        let s = was.settings.unwrap();
        assert_eq!((&s.dpi[..3], s.active_stage, was.battery.and_then(|b| b.percent)), (&[400, 800, 1600][..], 2, Some(50)));
        assert_eq!((was.unknown_model, was.cable), (false, false));
        let s = now.settings.unwrap();
        assert_eq!((s.dpi[1], s.rate_idx), (900, 1));
    }

    /// One mouse of every group, with every command answered that it could be asked for.
    #[test]
    fn every_group_answers_through_windows() {
        for m in MODELS {
            let pid = m.specs[0].pid;
            let mut s = v3_pro();
            (s.tids, s.legacy) = ((0..=255).collect(), Some(1));
            let _m = plug(pid, s);
            let (was, now) = crate::replay::whole_app(|s| s.dpi[0] = 900);
            // without a stage list it is the DPI in use
            let dpi = was.settings.unwrap().dpi[0];
            assert!(matches!(dpi, 400 | 800) && !was.unknown_model, "{pid:04X}: {dpi}");
            assert_eq!(now.settings.unwrap().dpi[0], 900, "{pid:04X}");
        }
    }
}
