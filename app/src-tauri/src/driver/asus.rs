// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/asus/index.ts, src/asus/devices.ts, src/asus/omni.ts,
// src/drivers/asus/hid.ts (+ hid.test.ts vectors), docs/asus-harpe-ace-mini.md, docs/asus-gladius-ii-testing.md.
// OpenMouse ports the settings-block layout (field index and offset follow the DPI stage count) from libratbag's ASUS
// driver (src/asus.c, src/driver-asus.c), Copyright (C) 2021 Kyoken, kyoken@kyoken.ninja, MIT licence; its permission
// notice is kept in docs/asus-protocol.md.
//
//! ASUS ROG / TUF mice (VID 0B05). One driver, one `Model` per caps group.
//!
//! Every frame comes from OpenMouse (codec + tests + hardware notes); nothing was taken from Armoury Crate or Gear Link.
//! 64-byte reports with report ID 0 on the vendor collection (usage page 0xFF01, usage 1): `12 xx` reads, `51 31` settings,
//! `51 35` lift-off, `51 37` power page, `50 02` profile, `50 03` save. Every write is answered with its echo, then the value
//! is read back; a different value is written back to what the mouse held before. Writes are live only (OpenMouse's notes:
//! without `50 03` the value is "live but not stored"): the flash save `50 03` goes out only from the "Simpan permanen di
//! mouse" button (`save_to_mouse`), never from an apply, a profile switch or a rollback (`exchange` refuses it otherwise). A mouse paired to a ROG Omni receiver (0B05:1ACE) speaks the same frames on the report
//! id the receiver's pair list names, 63 data bytes.
//!
//! Never built or sent: factory reset (`50 04` + `51 36`), surface calibration (`51 35 01`), button remaps (`51 21`, no
//! read), lighting (`51 28` / `51 42`), receiver pairing / unpair / reboot (`a2` / `b0`), the polling booster, 2000 Hz and
//! up. Every frame passes `Model::allowed` (receiver: `omni_allowed`) right before it goes out. Details:
//! docs/asus-protocol.md.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x0B05;
const PAGE: u16 = 0xFF01;
const USAGE: u16 = 0x0001;
/// ROG Omni receiver: its own commands on usage page 0xFF02, report 1; shared with ASUS keyboards.
pub const OMNI_PID: u16 = 0x1ACE;
const OMNI_PAGE: u16 = 0xFF02;
const OMNI_REPORT: u8 = 1;
/// The pair list's report id for a mouse (`KIND_BY_REPORT_ID`: 2 keyboard, 3 mouse).
const OMNI_MOUSE_REPORT: u8 = 3;
const MODE_CABLE: &str = "Kabel USB";
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_OMNI: &str = "2.4 GHz (ROG Omni)";
/// OpenMouse `RESPONSE_TIMEOUT_MS`.
const REPLY_WAIT: Duration = Duration::from_millis(1000);
/// `FF AA` (asleep / waking up): sent once more after this (`ASUS_WAKE_RETRY_MS`).
const WAKE_RETRY: Duration = Duration::from_millis(40);
/// DPI-button changes are not parsed, so the settings are read again at most this often (battery tick).
const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// A receiver without one of our mice is asked again only after this, or when the plugged ids change.
const OMNI_RECHECK: Duration = Duration::from_secs(60);

/// Hz by wire index (`ASUS_POLLING_RATES`). Wispmouse offers 0..=3: 2000 Hz and up need the polling booster of a ROG 8K
/// receiver, which OpenMouse never had on hardware, and 8000 Hz is never offered.
const WIRE_HZ: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const RATES: &[u16] = &[125, 250, 500, 1000];
/// `ASUS_DEBOUNCE_MS`; wire value `ms / 4 - 1`.
const DEBOUNCE: &[u8] = &[12, 16, 20, 24, 28, 32];
/// Gear Link's power page: sleep codes 0..=4 = these minutes, 0xFF = never; battery warnings in %.
const SLEEP_MIN: [u8; 5] = [1, 2, 3, 5, 10];
const SLEEP_NEVER: u8 = 0xFF;
const WARNINGS: [u8; 6] = [0, 10, 20, 30, 40, 50];
/// Angle tuning range (Gear Link, signed degrees).
const ANGLE_MAX: i16 = 20;

pub const SAVE: [u8; 2] = [0x50, 0x03];
pub const READ_PROFILE: [u8; 2] = [0x12, 0x00];
pub const READ_BLOCK: [u8; 3] = [0x12, 0x04, 0x00];
pub const READ_XY: [u8; 3] = [0x12, 0x04, 0x02];
pub const READ_COLORS: [u8; 3] = [0x12, 0x04, 0x03];
pub const READ_LOD: [u8; 2] = [0x12, 0x06];
/// Battery and power page (`12 07`).
pub const READ_POWER: [u8; 2] = [0x12, 0x07];
/// Receiver pair list and firmware (report 1, read only).
pub const OMNI_PAIRS: [u8; 4] = [0xA0, 0x00, 0x00, 0x00];
pub const OMNI_FW: [u8; 4] = [0xA1, 0x01, 0x00, 0x00];

/// (PID, wireless, name).
pub type Id = (u16, bool, &'static str);

/// One caps group: the per-PID facts of `ASUS_MICE` that decide every frame.
pub struct Model {
    pub caps: &'static Caps,
    pub ids: &'static [Id],
    /// DPI stages in the settings block; also shifts the rate / debounce / snapping fields.
    pub stages: u8,
    /// Wire DPI is `dpi / step - 1`.
    pub step: u16,
    /// DPI is read from the `12 04 02` X/Y block.
    pub xy: bool,
    /// A DPI write carries the stage's indicator colour (read with `12 04 03` and sent back as it is).
    pub colors: bool,
    pub debounce: bool,
    pub lod: bool,
    pub battery: bool,
    /// Gear Link's power page (`51 37`): sleep, battery warning.
    pub power: bool,
    /// -20..20 degree angle tuning (`51 31 0b`).
    pub angle: bool,
    /// `12 00` bytes 14..16 hold the mouse firmware (BCD).
    pub firmware: bool,
    pub profiles: u8,
    /// Its wireless PIDs come through a ROG Omni receiver too (named by the pair list).
    pub omni: bool,
}

const LOD: &[(u16, &str)] = &[(0, "Rendah"), (1, "Tinggi")];
const SLEEP: &[(u16, &str)] = &[(1, "1 mnt"), (2, "2 mnt"), (3, "3 mnt"), (5, "5 mnt"), (10, "10 mnt"), (0, "Tidak pernah")];
const WARN: &[(u16, &str)] = &[(0, "Mati"), (10, "10%"), (20, "20%"), (30, "30%"), (40, "40%"), (50, "50%")];
const X_LOD: Extra = Extra { key: "lod", label: "Lift-off distance", options: LOD };
const X_SNAP: Extra = Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE };
static LOD_EXTRAS: [Extra; 2] = [X_LOD, X_SNAP];
static SNAP_EXTRAS: [Extra; 1] = [X_SNAP];
static MINI_EXTRAS: [Extra; 5] = [
    X_LOD,
    X_SNAP,
    // the shared slider goes to ±30; this mouse takes ±20 (checked in apply)
    Extra { key: "angle_tune", label: "Angle tune", options: &[] },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
    Extra { key: "low_battery", label: "Peringatan baterai lemah", options: WARN },
];

#[allow(clippy::too_many_arguments)]
const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    verified: bool,
    dpi: (u16, u16, u16),
    debounce: bool,
    battery: bool,
    stages: u8,
    extras: &'static [Extra],
    profiles: u8,
    usb_ids: &'static [(u16, u16)],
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
        rates_hz: RATES,
        debounce_max: if debounce { 32 } else { 0 },
        debounce_opts: if debounce { DEBOUNCE } else { &[] },
        dpi_ranges: &[],
        max_stages: stages,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras,
        reset: false,
        onboard: Onboard { profiles: if profiles > 1 { profiles } else { 0 }, save_permanent: true, ..super::NO_ONBOARD },
        // OpenMouse names Armoury Crate / Gear Link but no process name
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

macro_rules! usb_ids {
    ($($pid:expr),* $(,)?) => { &[$((VID, $pid)),*] };
}

pub static CAPS_GLADIUS2: Caps = caps(
    "asus-gladius2",
    "ASUS ROG Gladius II",
    &["ASUS ROG Gladius II"],
    true, // OpenMouse: verified on hardware (docs/asus-gladius-ii-testing.md)
    (100, 12000, 100),
    true,
    false,
    2,
    &LOD_EXTRAS,
    3,
    usb_ids!(0x1845),
);
pub static CAPS_TUF_M5: Caps = caps(
    "asus-tuf-m5",
    "ASUS TUF Gaming M5",
    &["ASUS TUF Gaming M5"],
    false,
    (100, 6200, 100),
    true,
    false,
    2,
    &SNAP_EXTRAS,
    3,
    usb_ids!(0x1898),
);
pub static CAPS_TUF_M3: Caps = caps(
    "asus-tuf-m3",
    "ASUS TUF Gaming M3",
    &["ASUS TUF Gaming M3"],
    false,
    (100, 7000, 100),
    true,
    false,
    4,
    &SNAP_EXTRAS,
    1,
    usb_ids!(0x1910),
);
pub static CAPS_STRIX_IMPACT3: Caps = caps(
    "asus-strix-impact3",
    "ASUS ROG Strix Impact III",
    &["ASUS ROG Strix Impact III"],
    false,
    (100, 12000, 50),
    false,
    false,
    4,
    &SNAP_EXTRAS,
    3,
    usb_ids!(0x1A88),
);
pub static CAPS_HARPE_ACE: Caps = caps(
    "asus-harpe-ace",
    "ASUS ROG Harpe Ace",
    &["ASUS ROG Harpe Ace Aim Lab Edition", "ASUS ROG Gladius III Wireless AimPoint"],
    false,
    (50, 36000, 50),
    true,
    true,
    4,
    &LOD_EXTRAS,
    5,
    usb_ids!(0x1A92, 0x1A94, 0x1A70, 0x1A72, OMNI_PID),
);
pub static CAPS_HARPE_ACE_MINI: Caps = caps(
    "asus-harpe-ace-mini",
    "ASUS ROG Harpe Ace Mini",
    &["ASUS ROG Harpe Ace Mini"],
    true, // OpenMouse: both PIDs verified on hardware (docs/asus-harpe-ace-mini.md)
    (50, 42000, 50),
    false, // no debounce control or read on this model
    true,
    4,
    &MINI_EXTRAS,
    5,
    usb_ids!(0x1B63, 0x1B65, OMNI_PID),
);

const BASE: Model = Model {
    caps: &CAPS_GLADIUS2,
    ids: &[],
    stages: 2,
    step: 100,
    xy: false,
    colors: false,
    debounce: true,
    lod: false,
    battery: false,
    power: false,
    angle: false,
    firmware: false,
    profiles: 1,
    omni: false,
};

pub static GLADIUS2: Model =
    Model { caps: &CAPS_GLADIUS2, ids: &[(0x1845, false, "ROG Gladius II")], lod: true, profiles: 3, ..BASE };
pub static TUF_M5: Model = Model { caps: &CAPS_TUF_M5, ids: &[(0x1898, false, "TUF Gaming M5")], profiles: 3, ..BASE };
pub static TUF_M3: Model = Model { caps: &CAPS_TUF_M3, ids: &[(0x1910, false, "TUF Gaming M3")], stages: 4, ..BASE };
pub static STRIX_IMPACT3: Model = Model {
    caps: &CAPS_STRIX_IMPACT3,
    ids: &[(0x1A88, false, "ROG Strix Impact III")],
    stages: 4,
    step: 50,
    debounce: false,
    profiles: 3,
    ..BASE
};
pub static HARPE_ACE: Model = Model {
    caps: &CAPS_HARPE_ACE,
    ids: &[
        (0x1A92, false, "ROG Harpe Ace Aim Lab Edition"),
        (0x1A94, true, "ROG Harpe Ace Aim Lab Edition"),
        (0x1A70, false, "ROG Gladius III Wireless AimPoint"),
        (0x1A72, true, "ROG Gladius III Wireless AimPoint"),
    ],
    stages: 4,
    step: 50,
    xy: true,
    colors: true,
    lod: true,
    battery: true,
    profiles: 5,
    omni: true,
    ..BASE
};
pub static HARPE_ACE_MINI: Model = Model {
    caps: &CAPS_HARPE_ACE_MINI,
    ids: &[(0x1B63, false, "ROG Harpe Ace Mini"), (0x1B65, true, "ROG Harpe Ace Mini")],
    stages: 4,
    step: 50,
    xy: true,
    colors: true,
    debounce: false,
    lod: true,
    battery: true,
    power: true,
    angle: true,
    firmware: true,
    profiles: 5,
    omni: true,
    ..BASE
};

#[cfg(test)]
pub static MODELS: [&Model; 6] = [&GLADIUS2, &TUF_M5, &TUF_M3, &STRIX_IMPACT3, &HARPE_ACE, &HARPE_ACE_MINI];

// ---------- frames (bytes after the report ID; the HID layer pads with zeros) ----------

fn u16_at(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d[i], d[i + 1]])
}

/// Gear Link's power page as `51 37` writes it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Power {
    /// 0..=4 (`SLEEP_MIN`) or 0xFF (never).
    pub sleep: u8,
    pub warn: u8,
    /// 0 dry cells, 1 rechargeable: written back as read.
    pub btype: u8,
    /// Keep the LEDs on once charged: written back as read.
    pub charge: u8,
}

impl Model {
    fn field(&self, n: u8) -> u8 {
        self.stages + n
    }

    /// Offset of field `n` (0 rate, 1 debounce, 2 snapping, 3 angle) in the `12 04 00` reply.
    fn off(&self, n: usize) -> usize {
        4 + self.stages as usize * 2 + n * 2
    }

    fn dpi_ok(&self, d: u32) -> bool {
        d >= self.caps.dpi_min as u32 && d <= self.caps.dpi_max as u32 && d % self.step as u32 == 0
    }

    /// `51 31 <stage> 00 <dpi/step-1 LE16> [r g b]`.
    pub fn dpi_frame(&self, stage: usize, dpi: u16, color: [u8; 3]) -> Option<Vec<u8>> {
        if stage >= self.stages as usize || !self.dpi_ok(dpi as u32) {
            return None;
        }
        let e = (dpi / self.step - 1).to_le_bytes();
        let mut f = vec![0x51, 0x31, stage as u8, 0x00, e[0], e[1]];
        if self.colors {
            f.extend_from_slice(&color);
        }
        Some(f)
    }

    /// Active stage (0-based): `51 31 09 00 <stage+1>`.
    pub fn stage_frame(&self, stage: u8) -> Option<Vec<u8>> {
        (stage < self.stages).then(|| vec![0x51, 0x31, 0x09, 0x00, stage + 1])
    }

    /// Polling by wire index; only 125..1000 Hz.
    pub fn rate_frame(&self, wire: u8) -> Option<Vec<u8>> {
        (wire <= 3).then(|| vec![0x51, 0x31, self.field(0), 0x00, wire])
    }

    pub fn debounce_frame(&self, ms: u8) -> Option<Vec<u8>> {
        (self.debounce && DEBOUNCE.contains(&ms)).then(|| vec![0x51, 0x31, self.field(1), 0x00, ms / 4 - 1])
    }

    pub fn snap_frame(&self, on: u8) -> Option<Vec<u8>> {
        (on <= 1).then(|| vec![0x51, 0x31, self.field(2), 0x00, on])
    }

    /// Fixed selector 0x0b (it does not shift with the stage count), signed LE16 degrees.
    pub fn angle_frame(&self, deg: i16) -> Option<Vec<u8>> {
        let v = deg.to_le_bytes();
        (self.angle && deg.abs() <= ANGLE_MAX).then(|| vec![0x51, 0x31, 0x0B, 0x00, v[0], v[1]])
    }

    /// Lift-off 0 low / 1 high: `51 35 ff 00 ff <v>` (also resets the surface calibration, as in Gear Link).
    pub fn lod_frame(&self, high: u8) -> Option<Vec<u8>> {
        (self.lod && high <= 1).then(|| vec![0x51, 0x35, 0xFF, 0x00, 0xFF, high])
    }

    /// `51 37 00 00 <sleep> 00 <warning> <battery type> <charge effect>`.
    pub fn power_frame(&self, p: &Power) -> Option<Vec<u8>> {
        let ok = self.power
            && ((p.sleep as usize) < SLEEP_MIN.len() || p.sleep == SLEEP_NEVER)
            && WARNINGS.contains(&p.warn)
            && p.btype <= 1
            && p.charge <= 1;
        ok.then(|| vec![0x51, 0x37, 0x00, 0x00, p.sleep, 0x00, p.warn, p.btype, p.charge])
    }

    /// Onboard profile (0-based): `50 02 <index>`.
    pub fn profile_frame(&self, idx: u8) -> Option<Vec<u8>> {
        (self.profiles > 1 && idx < self.profiles).then(|| vec![0x50, 0x02, idx])
    }

    /// The only frames this driver sends to this model's mouse channel, checked right before each write: exactly what
    /// one of the builders above makes from in-range values, or one of this model's reads, or the save.
    pub fn allowed(&self, f: &[u8]) -> bool {
        let same = |b: Option<Vec<u8>>| b.as_deref() == Some(f);
        match f {
            [0x12, 0x00] | [0x12, 0x04, 0x00] | [0x50, 0x03] => true,
            [0x12, 0x04, 0x02] => self.xy,
            [0x12, 0x04, 0x03] => self.colors,
            [0x12, 0x06] => self.lod,
            [0x12, 0x07] => self.battery,
            [0x50, 0x02, i] => same(self.profile_frame(*i)),
            [0x51, 0x31, s, 0x00, rest @ ..] => {
                let s = *s;
                if s < self.stages {
                    let (Some(lo), Some(hi)) = (rest.first(), rest.get(1)) else { return false };
                    let dpi = (u16::from_le_bytes([*lo, *hi]) as u32 + 1) * self.step as u32;
                    let color = if self.colors && rest.len() == 5 { [rest[2], rest[3], rest[4]] } else { [0; 3] };
                    self.dpi_ok(dpi) && same(self.dpi_frame(s as usize, dpi as u16, color))
                } else if s == 0x09 {
                    rest.len() == 1 && rest[0] >= 1 && same(self.stage_frame(rest[0] - 1))
                } else if s == 0x0B {
                    rest.len() == 2 && same(self.angle_frame(i16::from_le_bytes([rest[0], rest[1]])))
                } else if rest.len() != 1 {
                    false
                } else if s == self.field(0) {
                    same(self.rate_frame(rest[0]))
                } else if s == self.field(1) {
                    rest[0] <= 7 && same(self.debounce_frame((rest[0] + 1) * 4))
                } else if s == self.field(2) {
                    same(self.snap_frame(rest[0]))
                } else {
                    false
                }
            }
            [0x51, 0x35, 0xFF, 0x00, 0xFF, v] => same(self.lod_frame(*v)),
            [0x51, 0x37, 0x00, 0x00, sl, 0x00, w, t, c] => {
                same(self.power_frame(&Power { sleep: *sl, warn: *w, btype: *t, charge: *c }))
            }
            _ => false,
        }
    }
}

/// The receiver's own channel takes only its two reads: pair list and firmware. Pairing, unpair and reboot never.
pub fn omni_allowed(f: &[u8]) -> bool {
    f == OMNI_PAIRS || f == OMNI_FW
}

// ---------- replies (the bytes after the report ID) ----------

/// `FF AA`: asleep, out of range, or refused.
fn is_busy(r: &[u8]) -> bool {
    r.len() >= 2 && r[0] == 0xFF && r[1] == 0xAA
}

/// Bytes of the request a reply echoes (OpenMouse `matchLength`).
fn match_len(f: &[u8]) -> usize {
    match f {
        [0x12, 0x03 | 0x06 | 0x07, ..] | [0x50, 0x03, ..] | [0x51, 0x35, 0xFF, ..] | [0xA0 | 0xA1, ..] => 2,
        _ => 3,
    }
}

/// `r` is the reply to `f`: it echoes the first bytes of the (zero padded) request.
fn answers(f: &[u8], r: &[u8]) -> bool {
    let n = match_len(f);
    r.len() >= n && (0..n).all(|i| r[i] == f.get(i).copied().unwrap_or(0))
}

/// What the settings block holds besides the stage table.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// DPI per stage (empty for X/Y models, whose table here is not used).
    pub dpi: Vec<u16>,
    /// Wire polling index (low three bits, no booster).
    pub rate: u8,
    pub debounce: Option<u8>,
    pub snap: u8,
    pub angle: Option<i16>,
}

/// `12 04 00`: stages at 4 + 2i, then rate, debounce, snapping (and angle) every two bytes.
pub fn parse_block(m: &Model, d: &[u8]) -> Option<Block> {
    let need = if m.angle { m.off(3) + 2 } else { m.off(2) + 1 };
    if d.len() < need || d[..3] != READ_BLOCK {
        return None;
    }
    let rate = d[m.off(0)] & 0x07;
    if rate as usize >= WIRE_HZ.len() {
        return None;
    }
    let mut dpi = Vec::new();
    if !m.xy {
        for i in 0..m.stages as usize {
            let v = (u16_at(d, 4 + i * 2) as u32 + 1) * m.step as u32;
            if !m.dpi_ok(v) {
                return None;
            }
            dpi.push(v as u16);
        }
    }
    let raw = d[m.off(1)];
    Some(Block {
        dpi,
        rate,
        debounce: (m.debounce && (2..=7).contains(&raw)).then(|| raw * 4 + 4),
        snap: d[m.off(2)],
        angle: m.angle.then(|| i16::from_le_bytes([d[m.off(3)], d[m.off(3) + 1]])),
    })
}

/// `12 04 02`: X at 4 + 4i (Y follows it).
pub fn parse_xy(m: &Model, d: &[u8]) -> Option<Vec<u16>> {
    if d.len() < 4 + m.stages as usize * 4 || d[..3] != READ_XY {
        return None;
    }
    (0..m.stages as usize)
        .map(|i| {
            let v = (u16_at(d, 4 + i * 4) as u32 + 1) * m.step as u32;
            m.dpi_ok(v).then_some(v as u16)
        })
        .collect()
}

/// `12 04 03`: one RGB per stage at 4 + 3i.
pub fn parse_colors(m: &Model, d: &[u8]) -> Option<Vec<[u8; 3]>> {
    if d.len() < 4 + m.stages as usize * 3 || d[..3] != READ_COLORS {
        return None;
    }
    Some((0..m.stages as usize).map(|i| [d[4 + i * 3], d[5 + i * 3], d[6 + i * 3]]).collect())
}

/// `12 00`: profile index (byte 10), active stage 1-based (byte 11), mouse firmware (bytes 14..16, BCD, where known).
pub fn parse_profile(m: &Model, d: &[u8]) -> Option<(u8, u8, Option<String>)> {
    if d.len() < 12 || d[..3] != [0x12, 0x00, 0x00] || !(1..=m.stages).contains(&d[11]) {
        return None;
    }
    Some((d[10], d[11] - 1, if m.firmware { parse_firmware(d) } else { None }))
}

/// `15 00 01` at bytes 14..16 is 1.00.15; non-BCD or all-zero bytes mean no version there.
pub fn parse_firmware(d: &[u8]) -> Option<String> {
    let bcd = |v: u8| v >> 4 <= 9 && v & 0x0F <= 9;
    let v = d.get(14..17)?;
    (v.iter().all(|&b| bcd(b)) && v != [0, 0, 0]).then(|| format!("{:x}.{:02x}.{:02x}", v[2], v[1], v[0]))
}

/// `12 06`: lift-off at byte 7, 0 low / 1 high.
pub fn parse_lod(d: &[u8]) -> Option<u8> {
    (d.len() >= 8 && d[..2] == READ_LOD && d[7] <= 1).then_some(d[7])
}

/// `12 07`: percent (4), sleep (5), warning (6), charging (9), battery type (10), charge effect (11).
pub fn parse_power(d: &[u8]) -> Option<Power> {
    if d.len() < 12 || d[..2] != READ_POWER || !((d[5] as usize) < SLEEP_MIN.len() || d[5] == SLEEP_NEVER) {
        return None;
    }
    Some(Power { sleep: d[5], warn: d[6], btype: d[10], charge: (d[11] == 1) as u8 })
}

/// `12 07`: battery percent and charging; 0 % is what a sleeping mouse answers (no level).
pub fn parse_battery(d: &[u8]) -> Option<Battery> {
    (d.len() >= 10 && d[..2] == READ_POWER)
        .then(|| Battery { percent: (d[4] > 0).then(|| d[4].min(100)), charging: d[9] > 0, ..Battery::now() })
}

/// Receiver pair list `a0 00 <count LE16> [pid LE16, report, notify] ...`: (pid, report).
pub fn parse_pairs(d: &[u8]) -> Option<Vec<(u16, u8)>> {
    if d.len() < 4 || d[0] != 0xA0 || d[1] != 0x00 {
        return None;
    }
    let count = u16_at(d, 2) as usize;
    Some((0..count).take_while(|i| 8 + i * 4 <= d.len()).map(|i| (u16_at(d, 4 + i * 4), d[6 + i * 4])).collect())
}

/// Receiver firmware `a1 01 00 00 <patch> <minor> <major>`, printed as ASUS does (hex).
pub fn parse_omni_fw(d: &[u8]) -> Option<String> {
    (d.len() >= 8 && d[0] == 0xA1 && d[1] == 0x01).then(|| format!("{:x}.{:02x}.{:02x}", d[6], d[5], d[4]))
}

/// The paired mouse this model drives: a slot on the mouse report id whose PID is one of the model's wireless ids.
pub fn omni_mouse(m: &Model, slots: &[(u16, u8)]) -> Option<(u16, u8)> {
    m.omni.then(|| slots.iter().copied().find(|&(pid, rep)| rep == OMNI_MOUSE_REPORT && m.ids.iter().any(|i| i.0 == pid && i.1)))?
}

/// Everything the mouse holds that Wispmouse shows or writes, from one round of reads.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub dpi: Vec<u16>,
    pub colors: Vec<[u8; 3]>,
    pub stage: u8,
    pub rate: u8,
    pub debounce: Option<u8>,
    pub snap: u8,
    pub angle: Option<i16>,
    pub profile: u8,
    pub firmware: Option<String>,
    pub lod: Option<u8>,
    pub power: Option<Power>,
}

/// Settings as the window sees them. A value outside what Wispmouse offers is left out of `extras` ("?" in the window,
/// never written back); a polling rate it does not offer is `rate_idx` 0 (kept as the mouse has it).
pub fn settings_of(m: &Model, h: &Held) -> Settings {
    let mut dpi = [0u16; STAGES];
    for (i, v) in h.dpi.iter().enumerate().take(STAGES) {
        dpi[i] = *v;
    }
    let hz = WIRE_HZ[h.rate as usize];
    let mut extras = BTreeMap::new();
    let mut put = |k: &str, v: Option<u16>| {
        if let Some(v) = v {
            extras.insert(k.to_string(), v);
        }
    };
    if m.lod {
        put("lod", h.lod.map(u16::from));
    }
    put("angle_snap", (h.snap <= 1).then_some(h.snap as u16));
    if m.angle {
        put("angle_tune", h.angle.filter(|a| a.abs() <= ANGLE_MAX).map(|a| a as u16));
    }
    if let (true, Some(p)) = (m.power, h.power) {
        put("sleep", if p.sleep == SLEEP_NEVER { Some(0) } else { SLEEP_MIN.get(p.sleep as usize).map(|v| *v as u16) });
        put("low_battery", WARNINGS.contains(&p.warn).then_some(p.warn as u16));
    }
    Settings {
        rate_idx: RATES.iter().position(|&r| r == hz).map_or(0, |i| i as u8 + 1),
        dpi_count: m.stages,
        active_stage: h.stage + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: h.debounce.unwrap_or(0),
        extras,
    }
}

/// One change, written, read back, and put back when the mouse holds something else afterwards.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Dpi(usize, u16),
    Stage(u8),
    Rate(u8),
    Debounce(u8),
    Snap(u8),
    Angle(i16),
    Lod(u8),
    Power(Power),
}

impl Step {
    /// The frame that sets this step's value; `undo` = the frame that sets what `h` holds.
    fn frame(self, m: &Model, h: &Held, undo: bool) -> Option<Vec<u8>> {
        match self {
            Step::Dpi(i, v) => m.dpi_frame(i, if undo { *h.dpi.get(i)? } else { v }, h.colors.get(i).copied().unwrap_or([0; 3])),
            Step::Stage(s) => m.stage_frame(if undo { h.stage } else { s }),
            Step::Rate(r) => m.rate_frame(if undo { h.rate } else { r }),
            Step::Debounce(d) => m.debounce_frame(if undo { h.debounce? } else { d }),
            Step::Snap(s) => m.snap_frame(if undo { h.snap } else { s }),
            Step::Angle(a) => m.angle_frame(if undo { h.angle? } else { a }),
            Step::Lod(l) => m.lod_frame(if undo { h.lod? } else { l }),
            Step::Power(p) => m.power_frame(&if undo { h.power? } else { p }),
        }
    }

    fn holds(self, h: &Held) -> bool {
        match self {
            Step::Dpi(i, v) => h.dpi.get(i) == Some(&v),
            Step::Stage(s) => h.stage == s,
            Step::Rate(r) => h.rate == r,
            Step::Debounce(d) => h.debounce == Some(d),
            Step::Snap(s) => h.snap == s,
            Step::Angle(a) => h.angle == Some(a),
            Step::Lod(l) => h.lod == Some(l),
            // battery type is not compared: the mouse may answer 0 for a rechargeable pack (OpenMouse)
            Step::Power(p) => h.power.is_some_and(|q| q.sleep == p.sleep && q.warn == p.warn && q.charge == p.charge),
        }
    }
}

/// What to write to turn `cur` into `new` (only what changed), in this order.
fn plan(m: &Model, h: &Held, cur: &Settings, new: &Settings) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    for i in 0..m.stages as usize {
        if new.dpi[i] != cur.dpi[i] {
            out.push(Step::Dpi(i, new.dpi[i]));
        }
    }
    if new.active_stage != cur.active_stage {
        out.push(Step::Stage(new.active_stage - 1));
    }
    if new.rate_idx != cur.rate_idx && new.rate_idx != 0 {
        let hz = RATES[new.rate_idx as usize - 1];
        out.push(Step::Rate(WIRE_HZ.iter().position(|&r| r == hz).unwrap_or(0) as u8));
    }
    if m.debounce && new.debounce_ms != cur.debounce_ms {
        out.push(Step::Debounce(new.debounce_ms));
    }
    let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(*v)).copied();
    if let Some(v) = changed("lod") {
        out.push(Step::Lod(v as u8));
    }
    if let Some(v) = changed("angle_snap") {
        out.push(Step::Snap(v as u8));
    }
    if let Some(v) = changed("angle_tune") {
        let a = v as i16;
        if a.abs() > ANGLE_MAX {
            return Err(format!("angle tune mouse ini hanya -{ANGLE_MAX}..{ANGLE_MAX}°"));
        }
        out.push(Step::Angle(a));
    }
    let (sleep_v, warn_v) = (changed("sleep"), changed("low_battery"));
    if sleep_v.is_some() || warn_v.is_some() {
        let mut p = h.power.ok_or("Isi setting daya di mouse tidak dikenal, jadi tidak diubah.")?;
        if let Some(v) = sleep_v {
            p.sleep = if v == 0 { SLEEP_NEVER } else { SLEEP_MIN.iter().position(|&s| s as u16 == v).ok_or("waktu tidur tidak valid")? as u8 };
        }
        if let Some(v) = warn_v {
            p.warn = v as u8;
        }
        out.push(Step::Power(p));
    }
    Ok(out)
}

// ---------- driver ----------

/// An open HID collection and the report id the mouse is spoken to on.
struct Link {
    dev: hid::Device,
    report: u8,
}

impl Link {
    /// Writes `f` on the link's report and waits for the input report on the same id that answers it (or `FF AA`).
    /// Reports already waiting are dropped first, so a late reply to an earlier frame is never taken.
    fn send(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        let mut buf = [0u8; 65];
        for _ in 0..256 {
            if self.dev.read_timeout(&mut buf, 0)? == 0 {
                break;
            }
        }
        self.dev.write_report(self.report, f)?;
        let end = Instant::now() + REPLY_WAIT;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = self.dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            if n < 3 || buf[0] != self.report {
                continue;
            }
            let d = &buf[1..n];
            if is_busy(d) || answers(f, d) {
                return Ok(d.to_vec());
            }
        }
        Err("mouse tidak menjawab".into())
    }
}

pub struct Asus {
    model: &'static Model,
    link: Option<Link>,
    pid: Option<u16>,
    wireless: bool,
    /// Model PIDs (and the Omni receiver) plugged in when we connected.
    present: Vec<u16>,
    next_refresh: Instant,
    /// Plugged VID 0B05 PIDs and time when the Omni receiver last held none of this model's mice.
    omni_miss: Option<(Vec<u16>, Instant)>,
    /// Set only inside `save_to_mouse`: the save frame passes `exchange` then.
    saving: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Asus {
    pub fn new(model: &'static Model) -> Self {
        Asus {
            model,
            link: None,
            pid: None,
            wireless: false,
            present: Vec::new(),
            next_refresh: Instant::now(),
            omni_miss: None,
            saving: false,
            #[cfg(test)]
            sim: None,
        }
    }

    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.link.is_some()
    }

    /// This model's PIDs that are plugged in, plus the Omni receiver for models that pair with it (a path listing only).
    fn scan(&self) -> Vec<u16> {
        let plugged = hid::pids_of(VID);
        let mut out: Vec<u16> = self.model.ids.iter().map(|i| i.0).filter(|p| plugged.contains(p)).collect();
        if self.model.omni && plugged.contains(&OMNI_PID) {
            out.push(OMNI_PID);
        }
        out
    }

    fn pause(&self, d: Duration) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(d);
    }

    /// Sends one whitelisted frame and returns the reply that echoes it. `FF AA` is sent once more after a short wait
    /// (the first frame after an idle spell is often answered so while the mouse wakes up); a second one is a refusal.
    fn exchange(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if f == SAVE && !self.saving {
            return Err("simpan permanen hanya lewat tombol Simpan permanen di mouse".into());
        }
        if !self.model.allowed(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.model.caps.name));
        }
        let mut tries = 0;
        loop {
            #[cfg(test)]
            let r = match &mut self.sim {
                Some(s) => s.reply(f)?,
                None => self.link.as_mut().ok_or("device belum dibuka")?.send(f)?,
            };
            #[cfg(not(test))]
            let r = self.link.as_mut().ok_or("device belum dibuka")?.send(f)?;
            if is_busy(&r) {
                tries += 1;
                if tries < 2 {
                    self.pause(WAKE_RETRY);
                    continue;
                }
                return Err("mouse sedang tidur atau menolak perintah".into());
            }
            return if answers(f, &r) { Ok(r) } else { Err("balasan mouse tidak dikenal".into()) };
        }
    }

    /// One round of reads: settings block, X/Y and colours where the model has them, profile, lift-off, power page.
    fn read_held(&mut self) -> Result<Held, String> {
        let m = self.model;
        let bad = |what: &str| format!("balasan {what} tidak dikenal");
        let block = parse_block(m, &self.exchange(&READ_BLOCK)?).ok_or_else(|| bad("setting"))?;
        let dpi = if m.xy { parse_xy(m, &self.exchange(&READ_XY)?).ok_or_else(|| bad("DPI"))? } else { block.dpi.clone() };
        let colors = if m.colors { parse_colors(m, &self.exchange(&READ_COLORS)?).ok_or_else(|| bad("warna DPI"))? } else { Vec::new() };
        let (profile, stage, firmware) = parse_profile(m, &self.exchange(&READ_PROFILE)?).ok_or_else(|| bad("profil"))?;
        let lod = if m.lod { Some(parse_lod(&self.exchange(&READ_LOD)?).ok_or_else(|| bad("lift-off"))?) } else { None };
        // the power page is optional: a value outside Gear Link's lists only hides those two settings
        let power = if m.power { parse_power(&self.exchange(&READ_POWER)?) } else { None };
        Ok(Held {
            dpi,
            colors,
            stage,
            rate: block.rate,
            debounce: block.debounce,
            snap: block.snap,
            angle: block.angle,
            profile,
            firmware,
            lod,
            power,
        })
    }

    /// Writes one step (live, no save), reads back; on anything but the value asked for, writes back what the mouse held.
    fn write_step(&mut self, s: Step, h: &Held) -> Result<Held, String> {
        let m = self.model;
        let (Some(w), Some(undo)) = (s.frame(m, h, false), s.frame(m, h, true)) else {
            return Err("nilai ini (atau nilai lama di mouse) tidak didukung, jadi tidak diubah".into());
        };
        if !m.allowed(&w) || !m.allowed(&undo) {
            return Err("nilai ini (atau nilai lama di mouse) di luar jangkauan, jadi tidak diubah".into());
        }
        let r = self.exchange(&w).and_then(|_| self.read_held());
        match r {
            Ok(n) if s.holds(&n) => Ok(n),
            other => {
                let _ = self.exchange(&undo);
                Err(match other {
                    Ok(_) => "read-back tidak cocok dengan yang ditulis".into(),
                    Err(e) => format!("tulis setting gagal: {e}"),
                })
            }
        }
    }

    /// Writes what the mouse holds to `mouse-backup` before it is saved to flash; nothing is saved when this fails.
    fn backup(&self, h: &Held) -> Result<(), String> {
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        #[cfg(test)]
        if self.sim.is_some() {
            return Ok(());
        }
        let dir = super::CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        let path = dir.join(format!("{}-{}.txt", self.model.caps.id, crate::history::now()));
        std::fs::write(path, format!("{h:#?}")).map_err(|e| fail(e.to_string()))
    }

    fn battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.model.battery || !self.opened() {
            return None;
        }
        let mut b = parse_battery(&self.exchange(&READ_POWER).ok()?)?;
        let st = cx.state();
        b.charging |= st.cable;
        // no level in this answer: the last known one stays
        Some(b.keep(st.battery.as_ref()))
    }

    /// Puts `h` in State (settings, profile, mouse firmware).
    fn show(&self, cx: &Ctx, h: &Held, ev: Event) {
        let m = self.model;
        let set = settings_of(m, h);
        let profile = (m.profiles > 1).then_some(h.profile + 1);
        let fw = h.firmware.clone();
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.profile = profile;
                if let (Some(v), Some(f)) = (fw, s.firmware.as_mut()) {
                    f.mouse = v;
                }
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    /// Reads the settings again (the DPI button is not heard) and puts them in State when they changed.
    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if !self.opened() {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let h = self.read_held().ok()?;
        let set = settings_of(self.model, &h);
        let st = cx.state();
        if st.settings.as_ref() != Some(&set) || st.profile != (self.model.profiles > 1).then_some(h.profile + 1) {
            self.show(cx, &h, Event::Reread);
        }
        Some(set)
    }

    fn refresh_settings(&mut self, cx: &Ctx) {
        if Instant::now() >= self.next_refresh {
            self.reread(cx);
        }
    }

    /// The ROG Omni receiver: read its pair list (read only); when it holds one of this model's mice, find the
    /// collection that carries the mouse's report id by asking it `12 00` (read only). None = not ours, all released.
    fn open_omni(&mut self) -> Option<(u16, Option<String>)> {
        let cols = hid::collections(VID, OMNI_PID);
        let on = |page: u16| cols.iter().filter(move |(_, c)| c.page == page && c.usage == USAGE).map(|(p, _)| p.clone());
        let mut found = None;
        for path in on(OMNI_PAGE) {
            let Ok(dev) = hid::Device::open(&path) else { continue };
            let mut ctrl = Link { dev, report: OMNI_REPORT };
            let Some(slots) = omni_read(&mut ctrl, &OMNI_PAIRS).and_then(|r| parse_pairs(&r)) else { continue };
            let fw = omni_read(&mut ctrl, &OMNI_FW).and_then(|r| parse_omni_fw(&r));
            found = Some((slots, fw));
            break;
        }
        let (slots, fw) = found?;
        let (pid, report) = omni_mouse(self.model, &slots)?;
        // the receiver's notes put the paired mouse on 0xFF02; OpenMouse's test receiver on 0xFF01: try both, read only
        for path in on(OMNI_PAGE).chain(on(PAGE)) {
            let Ok(dev) = hid::Device::open(&path) else { continue };
            self.link = Some(Link { dev, report });
            if self.exchange(&READ_PROFILE).ok().and_then(|r| parse_profile(self.model, &r)).is_some() {
                return Some((pid, fw));
            }
            self.link = None;
        }
        None
    }
}

/// One read on the receiver's own channel (`omni_allowed` only).
fn omni_read(ctrl: &mut Link, f: &[u8]) -> Option<Vec<u8>> {
    omni_allowed(f).then(|| ctrl.send(f).ok()).flatten()
}

impl Driver for Asus {
    /// "Simpan permanen di mouse": reads the mouse again, refuses when it holds something else than State shows, keeps a
    /// copy of what it holds, then sends the one save frame `50 03` (the only place it is ever sent).
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        if !self.opened() {
            return Err("Mouse tidak terhubung.".into());
        }
        let m = self.model;
        let h = self.read_held().map_err(|e| format!("baca mouse gagal, tidak ada yang disimpan: {e}"))?;
        let st = cx.state();
        if st.settings.as_ref() != Some(&settings_of(m, &h)) || (m.profiles > 1 && st.profile != Some(h.profile + 1)) {
            self.show(cx, &h, Event::Reread);
            return Err("Isi mouse beda dengan yang tampil, jadi belum disimpan. Cek lagi lalu simpan.".into());
        }
        self.backup(&h)?;
        self.saving = true;
        let r = self.exchange(&SAVE);
        self.saving = false;
        r.map_err(|e| format!("simpan permanen gagal: {e}"))?;
        Ok(())
    }

    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let m = self.model;
        let mut order: Vec<Id> = m.ids.iter().copied().filter(|i| present.contains(&i.0)).collect();
        order.sort_by_key(|i| i.1); // the cable first
        let mut last_err = None;
        let mut opened = None;
        for (pid, wireless, name) in order {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            match hid::Device::open(&path) {
                Ok(dev) => {
                    self.link = Some(Link { dev, report: 0 });
                    opened = Some((pid, wireless, name, if wireless { MODE_DONGLE } else { MODE_CABLE }, None));
                    break;
                }
                Err(e) => last_err = Some(e),
            }
        }
        if opened.is_none() && present.contains(&OMNI_PID) {
            let plugged = hid::pids_of(VID);
            let fresh = self.omni_miss.as_ref().is_none_or(|(p, t)| *p != plugged || t.elapsed() >= OMNI_RECHECK);
            if fresh {
                match self.open_omni() {
                    Some((pid, fw)) => {
                        self.omni_miss = None;
                        let name = m.ids.iter().find(|i| i.0 == pid).map_or(m.caps.name, |i| i.2);
                        opened = Some((pid, true, name, MODE_OMNI, fw));
                    }
                    None => self.omni_miss = Some((plugged, Instant::now())),
                }
            }
        }
        let Some((pid, wireless, name, mode, receiver)) = opened else {
            self.link = None;
            return match last_err {
                Some(e) => {
                    cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                    Connect::Failed
                }
                None => Connect::Absent,
            };
        };
        self.pid = Some(pid);
        self.wireless = wireless;
        self.present = present;
        self.next_refresh = Instant::now() + REFRESH_EVERY; // read_all reads them right after connecting
        let caps = m.caps;
        cx.update(|s| {
            s.battery_none = !m.battery;
            s.connected = true;
            s.responding = false;
            s.cable = !wireless;
            s.mode = Some(mode.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: format!("ASUS {name}"),
                receiver: receiver.map(|r| format!("ROG Omni {r}")).unwrap_or_default(),
                mouse: format!("{pid:04X}"),
                model: format!("ASUS {name}"),
                max_dpi: caps.dpi_max,
            });
        });
        Connect::Ok
    }

    fn forget_waits(&mut self) {
        self.omni_miss = None;
    }

    fn is_open(&self) -> bool {
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.link = None;
        self.pid = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        let bat = self.battery(cx);
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        match self.read_held() {
            Ok(h) => {
                if bat.is_some() {
                    cx.update(|s| s.battery = bat);
                }
                self.show(cx, &h, Event::Changed);
            }
            Err(e) => cx.update(|s| {
                if bat.is_some() {
                    s.battery = bat;
                }
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    /// Battery tick: also the settings re-read (the wired models have no battery, but the tick still comes).
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.refresh_settings(cx);
        self.battery(cx)
    }

    fn refresh_model(&mut self, cx: &Ctx) {
        self.refresh_settings(cx);
    }

    /// The DPI button is not heard: read the mouse now and start a one-field change from that.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// Nothing the mouse sends on its own is parsed; draining notices an unplugged mouse.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        for _ in 0..256 {
            let Some(link) = self.link.as_mut() else { return };
            match link.dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    self.release();
                    cx.update(|s| {
                        s.responding = false;
                        s.error = Some(format!("koneksi terputus: {e}"));
                    });
                    return;
                }
            }
        }
    }

    /// Reads the mouse, then writes only what differs from that read, one value at a time (write live, read back,
    /// put back on a mismatch; nothing is saved to flash).
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        let held = self.read_held().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings_of(m, &held);
        // rate_idx 0: the mouse runs a rate Wispmouse does not offer and the request keeps it
        let mut chk = new.clone();
        if new.rate_idx == 0 && cur.rate_idx == 0 {
            chk.rate_idx = 1;
        }
        check_settings(m.caps, m.caps.dpi_max, &chk, &cur)?;
        let steps = plan(m, &held, &cur, &new)?;
        let mut h = held;
        let mut res = Ok(());
        for s in steps {
            match self.write_step(s, &h) {
                Ok(n) => h = n,
                Err(e) => {
                    res = Err(e);
                    break;
                }
            }
        }
        // State shows the mouse as it is now
        match self.read_held() {
            Ok(n) => self.show(cx, &n, Event::Changed),
            Err(_) => self.show(cx, &h, Event::Changed),
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        res
    }

    /// `50 02 <n-1>` (live, no save), read back the profile; then everything is read again.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        let m = self.model;
        let Some(f) = n.checked_sub(1).and_then(|i| m.profile_frame(i)) else {
            return Err(format!("profil harus 1..{}", m.profiles));
        };
        let old = self.read_held().map_err(|e| format!("baca profil gagal: {e}"))?;
        let r = self.exchange(&f).and_then(|_| self.read_held());
        let res = match r {
            Ok(h) if h.profile == n - 1 => Ok(()),
            other => {
                if let Some(u) = m.profile_frame(old.profile) {
                    let _ = self.exchange(&u);
                }
                Err(match other {
                    Ok(_) => "mouse tidak pindah profil".into(),
                    Err(e) => format!("ganti profil gagal: {e}"),
                })
            }
        };
        self.read_all(cx);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        let mut d = Asus::new(&GLADIUS2);
        d.omni_miss = Some((vec![OMNI_PID], Instant::now()));
        d.forget_waits();
        assert!(d.omni_miss.is_none());
    }
    use std::sync::{Arc, Mutex};

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// A packet as OpenMouse's tests write it (`packet("12 04 00 ...")`), zero padded to 64.
    fn packet(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
        v.resize(64, 0);
        v
    }

    /// Request vectors of hid.test.ts "builds the Gladius II requests confirmed on hardware" and the 4-stage, angle,
    /// lift-off and power vectors.
    #[test]
    fn frames_match_openmouse() {
        let g = &GLADIUS2;
        assert_eq!(hex(&g.dpi_frame(0, 1600, [0; 3]).unwrap()), "51 31 00 00 0F 00");
        assert_eq!(hex(&g.dpi_frame(1, 12000, [0; 3]).unwrap()), "51 31 01 00 77 00");
        assert_eq!(hex(&g.stage_frame(1).unwrap()), "51 31 09 00 02");
        assert_eq!(hex(&g.rate_frame(0).unwrap()), "51 31 02 00 00");
        assert_eq!(hex(&g.rate_frame(2).unwrap()), "51 31 02 00 02");
        assert_eq!(hex(&g.rate_frame(3).unwrap()), "51 31 02 00 03");
        assert_eq!(hex(&g.profile_frame(0).unwrap()), "50 02 00");
        assert_eq!(hex(&g.profile_frame(2).unwrap()), "50 02 02");
        assert_eq!(hex(&g.snap_frame(1).unwrap()), "51 31 04 00 01");
        assert_eq!(hex(&g.snap_frame(0).unwrap()), "51 31 04 00 00");
        assert_eq!(hex(&g.debounce_frame(12).unwrap()), "51 31 03 00 02");
        assert_eq!(hex(&g.debounce_frame(32).unwrap()), "51 31 03 00 07");
        assert_eq!(hex(&g.lod_frame(0).unwrap()), "51 35 FF 00 FF 00");
        assert_eq!(hex(&g.lod_frame(1).unwrap()), "51 35 FF 00 FF 01");
        assert_eq!(hex(&SAVE), "50 03");
        assert_eq!(hex(&READ_BLOCK), "12 04 00");
        assert_eq!(hex(&READ_PROFILE), "12 00");
        // "rejects values outside a model's range"
        assert_eq!(g.dpi_frame(0, 1650, [0; 3]), None);
        assert_eq!(g.dpi_frame(2, 1600, [0; 3]), None);
        assert_eq!(g.profile_frame(3), None);
        assert_eq!(g.debounce_frame(10), None);
        // "four-stage models shift rate, debounce and snapping to fields 4-6"
        let t = &TUF_M3;
        assert_eq!(hex(&t.dpi_frame(3, 7000, [0; 3]).unwrap()), "51 31 03 00 45 00");
        assert_eq!(hex(&t.rate_frame(3).unwrap()), "51 31 04 00 03");
        assert_eq!(hex(&t.debounce_frame(12).unwrap()), "51 31 05 00 02");
        assert_eq!(hex(&t.snap_frame(1).unwrap()), "51 31 06 00 01");
        // "builds the captured angle tuning requests"
        let mini = &HARPE_ACE_MINI;
        assert_eq!(hex(&mini.angle_frame(-20).unwrap()), "51 31 0B 00 EC FF");
        assert_eq!(hex(&mini.angle_frame(20).unwrap()), "51 31 0B 00 14 00");
        assert_eq!(mini.angle_frame(21), None);
        // "builds the captured power configuration request"
        let p = |sleep, warn, btype, charge| Power { sleep, warn, btype, charge };
        assert_eq!(hex(&mini.power_frame(&p(2, 20, 0, 1)).unwrap()), "51 37 00 00 02 00 14 00 01");
        assert_eq!(hex(&mini.power_frame(&p(0xFF, 0, 1, 0)).unwrap()), "51 37 00 00 FF 00 00 01 00");
        assert_eq!(mini.power_frame(&p(5, 10, 0, 1)), None); // 4 minutes has no code
        assert_eq!(mini.power_frame(&p(2, 15, 0, 1)), None);
        // the Harpe Ace's DPI write carries the stage colour ("resends the stage colour")
        assert_eq!(hex(&HARPE_ACE.dpi_frame(0, 800, [0x11, 0x22, 0x33]).unwrap()), "51 31 00 00 0F 00 11 22 33");
        assert_eq!(hex(&mini.dpi_frame(3, 42000, [0; 3]).unwrap()), "51 31 03 00 47 03 00 00 00");
        // receiver reads ("builds receiver commands as 63-byte reports")
        assert_eq!(hex(&OMNI_PAIRS), "A0 00 00 00");
        assert_eq!(hex(&OMNI_FW), "A1 01 00 00");
    }

    #[test]
    fn replies_parse_like_openmouse() {
        // "decodes verified Gladius II settings capture"
        let b = parse_block(&GLADIUS2, &packet("12 04 00 00  0E 00  0B 00  03 00  07 00  00 00")).unwrap();
        assert_eq!(b, Block { dpi: vec![1500, 1200], rate: 3, debounce: Some(32), snap: 0, angle: None });
        // "decodes verified Gladius II profile capture"
        assert_eq!(parse_profile(&GLADIUS2, &packet("12 00 00 00  30 31 39 35  03 06  00  01  0E 00")), Some((0, 0, None)));
        // "decodes the Harpe Ace Mini mouse firmware from the profile capture"
        let p = parse_profile(&HARPE_ACE_MINI, &packet("12 00 00 00  08 00  07 00  05 07  00 03  FF FF  15 00 01"));
        assert_eq!(p, Some((0, 2, Some("1.00.15".into()))));
        // "ignores profile replies without a BCD firmware field"
        assert_eq!(parse_firmware(&packet("12 00 00 00  08 00  07 00  05 07  00 03  FF FF  00 00 00")), None);
        assert_eq!(parse_firmware(&packet("12 00 00 00  08 00  07 00  05 07  00 03  FF FF  FF 00 01")), None);
        // "decodes a four-stage block with a polling-booster nibble" (no booster: low bits)
        let b = parse_block(&STRIX_IMPACT3, &packet("12 04 00 00  0F 00  1F 00  3B 00  77 00  13 00  00 00  01 00")).unwrap();
        assert_eq!(b, Block { dpi: vec![800, 1600, 3000, 6000], rate: 3, debounce: None, snap: 1, angle: None });
        // "reads X from the X/Y DPI block"
        let xy = parse_xy(&HARPE_ACE, &packet("12 04 02 00  07 00 09 00  0F 00 0F 00  CF 02 00 00  00 00 00 00"));
        assert_eq!(xy, Some(vec![400, 800, 36000, 50]));
        // "decodes the Mini angle tuning from the settings block" / "reports no debounce time"
        let neg = parse_block(&HARPE_ACE_MINI, &packet("12 04 00 00 ff ff ff ff ff ff ff ff 03 00 02 00 00 00 ec ff")).unwrap();
        assert_eq!((neg.angle, neg.debounce, neg.rate), (Some(-20), None, 3));
        let pos = parse_block(&HARPE_ACE_MINI, &packet("12 04 00 00 ff ff ff ff ff ff ff ff 03 00 02 00 00 00 14 00")).unwrap();
        assert_eq!(pos.angle, Some(20));
        // "decodes the power page block from 12 07"
        let mut r = packet("12 07 00 00 64 04 1e 04 10 01 01 00");
        assert_eq!(parse_power(&r), Some(Power { sleep: 4, warn: 30, btype: 1, charge: 0 }));
        assert_eq!(parse_battery(&r), Some(Battery { percent: Some(100), charging: true, ..Battery::now() }));
        r[5] = 0xFF;
        assert_eq!(parse_power(&r).unwrap().sleep, SLEEP_NEVER);
        r[5] = 9;
        assert_eq!(parse_power(&r), None);
        r[4] = 0; // asleep: no level
        assert_eq!(parse_battery(&r).unwrap().percent, None);
        assert_eq!(parse_lod(&packet("12 06 00 00 00 00 00 01")), Some(1));
        assert_eq!(parse_lod(&packet("12 06 00 00 00 00 00 02")), None);
        // wrong command echo / stage out of range
        assert_eq!(parse_block(&GLADIUS2, &packet("12 04 02 00 0E 00 0B 00 03 00 07 00")), None);
        assert_eq!(parse_profile(&GLADIUS2, &packet("12 00 00 00 0 0 0 0 0 0 00 03")), None);
        // replies are matched on their echo; FF AA is a refusal
        assert!(answers(&READ_BLOCK, &packet("12 04 00 00 01")) && !answers(&READ_BLOCK, &packet("12 04 02 00")));
        assert!(answers(&READ_POWER, &packet("12 07 05")) && answers(&SAVE, &packet("50 03 01")));
        assert!(is_busy(&packet("FF AA")));
    }

    #[test]
    fn omni_pair_list_identify() {
        // "decodes the receiver pair list and firmware": keyboard on report 2, Harpe Ace on report 3
        let r = packet("A0 00 02 00  85 1A 02 04  94 1A 03 05");
        let slots = parse_pairs(&r[..63]).unwrap();
        assert_eq!(slots, vec![(0x1A85, 2), (0x1A94, 3)]);
        assert_eq!(parse_pairs(&packet("A0 00 00 00")), Some(vec![]));
        assert_eq!(parse_pairs(&packet("A1 00")), None);
        assert_eq!(parse_omni_fw(&packet("A1 01 00 00  04 00 07 00")), Some("7.00.04".into()));
        // accepted only by the model of the paired mouse, and only on the mouse report id
        assert_eq!(omni_mouse(&HARPE_ACE, &slots), Some((0x1A94, 3)));
        assert_eq!(omni_mouse(&HARPE_ACE_MINI, &slots), None);
        assert_eq!(omni_mouse(&HARPE_ACE_MINI, &[(0x1A85, 2), (0x1B65, 3)]), Some((0x1B65, 3)));
        // a keyboard-only receiver, a wired PID, or a mouse id on a keyboard report: rejected
        assert_eq!(omni_mouse(&HARPE_ACE_MINI, &[(0x1A85, 2)]), None);
        assert_eq!(omni_mouse(&HARPE_ACE_MINI, &[(0x1B63, 3)]), None);
        assert_eq!(omni_mouse(&HARPE_ACE_MINI, &[(0x1B65, 2)]), None);
        assert_eq!(omni_mouse(&GLADIUS2, &[(0x1845, 3)]), None);
        // the receiver channel takes only these two reads
        assert!(omni_allowed(&OMNI_PAIRS) && omni_allowed(&OMNI_FW));
    }

    /// Factory reset, calibration, buttons, lighting, receiver pairing / unpair / reboot, 2000 Hz and up, out-of-range
    /// values: never pass.
    #[test]
    fn whitelist_refuses_forbidden_frames() {
        for m in MODELS {
            for f in [
                &[0x50, 0x04][..],                                         // factory reset ("reset all profiles")
                &[0x51, 0x36, 0x00, 0x00, 0x01],                           // preset surface (factory reset sequence)
                &[0x51, 0x35, 0x01, 0x00, 0xFF],                           // surface calibration
                &[0x51, 0x21, 0x00, 0x00, 0xF1, 0x01, 0xE3, 0x01],         // button remap (no read)
                &[0x51, 0x28, 0x00, 0x00, 0x00, 0x64, 0xFF, 0x00, 0x00],   // lighting
                &[0x51, 0x42, 0x00, 0x00, 0x01],                           // lighting sync
                &[0xA2, 0x00, 0x00, 0x00, 0x01],                           // Omni pairing mode
                &[0xA2, 0x01, 0x00, 0x00, 0x05, 0x0B, 0x94, 0x1A],         // Omni unpair
                &[0xB0, 0x00, 0x00, 0x00, 0x72, 0x65, 0x73, 0x65, 0x74],   // Omni reboot
                &[0x7D, 0x20, 0x02],                                       // booster read (not used)
                &[0x12, 0x12, 0x02],                                       // serial read (not used)
                &[0x51, 0x31, m.field(0), 0x00, 4],                        // 2000 Hz
                &[0x51, 0x31, m.field(0), 0x00, 5],                        // 4000 Hz
                &[0x51, 0x31, m.field(0), 0x00, 6],                        // 8000 Hz
                &[0x51, 0x31, 0x09, 0x00, 0],                              // stage 0
                &[0x51, 0x31, 0x09, 0x00, m.stages + 1],                   // stage past the table
                &[0x51, 0x31, m.stages, 0x00, 0xFF, 0xFF],                 // DPI table past the stages
                &[0x51, 0x31, 0x00, 0x00, 0xFF, 0xFF],                     // DPI far above the model
                &[0x51, 0x31, m.field(2), 0x00, 2],                        // snapping 2
                &[0x51, 0x31, 0x0B, 0x00, 0x15, 0x00],                     // angle 21
                &[0x51, 0x35, 0xFF, 0x00, 0xFF, 0x02],                     // lift-off 2
                &[0x50, 0x02, m.profiles],                                 // profile past the last
                &[0x51, 0x37, 0x00, 0x00, 0x05, 0x00, 0x0A, 0x00, 0x01],  // sleep code 5
                &[0x50, 0x03, 0x01],                                       // save with extra bytes
                &[],
            ] {
                assert!(!m.allowed(f), "{} {}", m.caps.id, hex(f));
                assert!(!omni_allowed(f), "{}", hex(f));
            }
        }
        // per model: debounce only where it exists, angle / power only on the Mini, profiles only where there are several
        assert!(GLADIUS2.allowed(&[0x51, 0x31, 0x03, 0x00, 0x07]) && !HARPE_ACE_MINI.allowed(&[0x51, 0x31, 0x05, 0x00, 0x02]));
        assert!(HARPE_ACE_MINI.allowed(&[0x51, 0x31, 0x0B, 0x00, 0xEC, 0xFF]) && !HARPE_ACE.allowed(&[0x51, 0x31, 0x0B, 0x00, 0x00, 0x00]));
        assert!(!HARPE_ACE.allowed(&[0x51, 0x37, 0x00, 0x00, 0x02, 0x00, 0x14, 0x00, 0x01]));
        assert!(!TUF_M3.allowed(&[0x50, 0x02, 0x00]) && HARPE_ACE.allowed(&[0x50, 0x02, 0x04]));
        assert!(!STRIX_IMPACT3.allowed(&[0x51, 0x35, 0xFF, 0x00, 0xFF, 0x01]) && !TUF_M5.allowed(&READ_LOD));
        assert!(!GLADIUS2.allowed(&READ_XY) && !GLADIUS2.allowed(&READ_POWER) && HARPE_ACE.allowed(&READ_COLORS));
        // every builder output passes its own whitelist
        for m in MODELS {
            for f in [m.stage_frame(0), m.rate_frame(3), m.snap_frame(1), m.dpi_frame(0, m.caps.dpi_max, [1, 2, 3])] {
                assert!(m.allowed(&f.unwrap()), "{}", m.caps.id);
            }
        }
    }

    /// The driver itself refuses to send a factory reset: nothing reaches the mouse.
    #[test]
    fn factory_reset_never_reaches_the_mouse() {
        let (mut d, _cx) = sim_mouse(&HARPE_ACE_MINI);
        sent(&mut d);
        for f in [&[0x50, 0x04][..], &[0x51, 0x36, 0x00, 0x00, 0x01]] {
            assert!(d.exchange(f).unwrap_err().contains("whitelist"));
        }
        assert!(sent(&mut d).is_empty());
    }

    #[test]
    fn caps_are_consistent() {
        let mut seen = std::collections::BTreeSet::new();
        for m in MODELS {
            let c = m.caps;
            assert!(c.rates_hz.iter().all(|&r| r < 8000) && c.rates_hz == RATES, "{}", c.id);
            assert_eq!(c.max_stages, m.stages);
            assert_eq!(c.dpi_step, m.step);
            assert_eq!(c.battery, m.battery);
            assert_eq!(c.debounce_max > 0, m.debounce);
            assert!(!c.buttons && !c.macros && c.onboard.lighting.is_none() && c.onboard.save_permanent);
            assert_eq!(c.onboard.profiles, if m.profiles > 1 { m.profiles } else { 0 });
            assert_eq!(c.extras.iter().any(|x| x.key == "lod"), m.lod);
            assert_eq!(c.extras.iter().any(|x| x.key == "angle_tune"), m.angle);
            assert_eq!(c.extras.iter().any(|x| x.key == "sleep"), m.power);
            assert_eq!(c.official_msg, "App resmi mouse sedang terbuka");
            for (pid, _, _) in m.ids {
                assert!(c.usb_ids.contains(&(VID, *pid)));
                assert!(seen.insert(*pid), "{pid:04X} in two models");
            }
            // only the receiver is listed besides the model's own ids
            assert_eq!(c.usb_ids.len(), m.ids.len() + m.omni as usize);
            assert_eq!(c.usb_ids.contains(&(VID, OMNI_PID)), m.omni);
            assert!(Asus::new(m).family().is_empty());
        }
        assert!(CAPS_GLADIUS2.verified && CAPS_HARPE_ACE_MINI.verified && !CAPS_HARPE_ACE.verified && !CAPS_TUF_M5.verified);
    }

    // ---------- a mouse in memory ----------

    /// Firmware stand-in after OpenMouse's `FakeAsusMouse`: keeps the settings block in the model's own layout.
    pub struct Sim {
        m: &'static Model,
        /// Wire DPI per stage (`(v + 1) * step`).
        pub dpi: Vec<u16>,
        pub colors: Vec<[u8; 3]>,
        /// Rate index, debounce, snapping.
        pub fields: [u8; 3],
        pub angle: i16,
        pub profile: u8,
        /// 1-based.
        pub stage: u8,
        pub lod: u8,
        pub battery: u8,
        pub power: [u8; 4],
        pub sent: Vec<Vec<u8>>,
        /// The next N writes are echoed but change nothing.
        pub deaf: u32,
        /// The next N frames are answered `FF AA`.
        pub sleepy: u32,
    }

    impl Sim {
        pub fn reply(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
            self.sent.push(f.to_vec());
            let mut r = vec![0u8; 64];
            if self.sleepy > 0 {
                self.sleepy -= 1;
                r[..2].copy_from_slice(&[0xFF, 0xAA]);
                return Ok(r);
            }
            let mut p = [0u8; 64];
            p[..f.len()].copy_from_slice(f);
            r[..3].copy_from_slice(&p[..3]);
            let (m, st) = (self.m, self.m.stages as usize);
            let write = p[0] == 0x51 || p[..2] == [0x50, 0x02];
            if write && self.deaf > 0 {
                self.deaf -= 1;
                return Ok(r);
            }
            match (p[0], p[1], p[2]) {
                (0x12, 0x04, 0x00) => {
                    if !m.xy {
                        self.dpi.iter().enumerate().for_each(|(i, v)| r[4 + i * 2..6 + i * 2].copy_from_slice(&v.to_le_bytes()));
                    } else {
                        r[4..4 + st * 2].fill(0xFF); // OpenMouse: left blank on X/Y models
                    }
                    self.fields.iter().enumerate().for_each(|(n, v)| r[4 + st * 2 + n * 2] = *v);
                    if m.angle {
                        r[4 + st * 2 + 6..4 + st * 2 + 8].copy_from_slice(&self.angle.to_le_bytes());
                    }
                }
                (0x12, 0x04, 0x02) => self.dpi.iter().enumerate().for_each(|(i, v)| {
                    let b = v.to_le_bytes();
                    r[4 + i * 4..8 + i * 4].copy_from_slice(&[b[0], b[1], b[0], b[1]]);
                }),
                (0x12, 0x04, 0x03) => self.colors.iter().enumerate().for_each(|(i, c)| r[4 + i * 3..7 + i * 3].copy_from_slice(c)),
                (0x12, 0x00, _) => {
                    r[10] = self.profile;
                    r[11] = self.stage;
                    if m.firmware {
                        r[14..17].copy_from_slice(&[0x15, 0x00, 0x01]);
                    }
                }
                (0x12, 0x06, _) => r[7] = self.lod,
                (0x12, 0x07, _) => {
                    r[4] = self.battery;
                    r[5] = self.power[0];
                    r[6] = self.power[1];
                    r[7..9].copy_from_slice(&4100u16.to_le_bytes());
                    r[10] = self.power[2];
                    r[11] = self.power[3];
                }
                (0x51, 0x31, s) => {
                    let s = s as usize;
                    if s < st {
                        self.dpi[s] = u16::from_le_bytes([p[4], p[5]]);
                        if m.colors {
                            self.colors[s] = [p[6], p[7], p[8]];
                        }
                    } else if s == 0x09 {
                        self.stage = p[4];
                    } else if s == 0x0B {
                        self.angle = i16::from_le_bytes([p[4], p[5]]);
                    } else {
                        self.fields[s - st] = p[4];
                    }
                }
                (0x51, 0x35, _) => self.lod = p[5],
                (0x51, 0x37, _) => self.power = [p[4], p[6], p[7], p[8]],
                (0x50, 0x02, _) => self.profile = p[2],
                _ => {}
            }
            Ok(r)
        }
    }

    fn sim_mouse(m: &'static Model) -> (Asus, Ctx) {
        let mut d = Asus::new(m);
        d.sim = Some(Sim {
            m,
            dpi: (0..m.stages as u16).map(|i| (i + 1) * 400 / m.step - 1).collect(),
            colors: vec![[0x11, 0x22, 0x33]; m.stages as usize],
            fields: [3, if m.debounce { 7 } else { 0 }, 0],
            angle: 0,
            profile: 0,
            stage: 1,
            lod: 0,
            battery: 80,
            power: [2, 10, 0, 1],
            sent: Vec::new(),
            deaf: 0,
            sleepy: 0,
        });
        let cx = Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) };
        cx.update(|s| {
            s.firmware =
                Some(Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: String::new(), max_dpi: 0 })
        });
        d.read_all(&cx);
        (d, cx)
    }

    fn sim(d: &mut Asus) -> &mut Sim {
        d.sim.as_mut().unwrap()
    }

    fn sent(d: &mut Asus) -> Vec<String> {
        std::mem::take(&mut sim(d).sent).iter().map(|f| hex(f)).collect()
    }

    #[test]
    fn reads_the_mouse() {
        let (mut d, cx) = sim_mouse(&HARPE_ACE_MINI);
        let st = cx.state();
        let s = st.settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, &s.dpi[..4]), (4, 1, &[400, 800, 1200, 1600][..]));
        assert_eq!(s.rate_idx, 4); // 1000 Hz
        let x = |k: &str| s.extras.get(k).copied();
        assert_eq!((x("lod"), x("angle_snap"), x("angle_tune"), x("sleep"), x("low_battery")), (Some(0), Some(0), Some(0), Some(3), Some(10)));
        assert_eq!(st.battery, Some(Battery { percent: Some(80), charging: false, ..Battery::now() }));
        assert_eq!((st.profile, st.firmware.unwrap().mouse.as_str()), (Some(1), "1.00.15"));
        assert_eq!(sent(&mut d), ["12 07", "12 04 00", "12 04 02", "12 04 03", "12 00", "12 06", "12 07"]);
        // a rate outside Wispmouse's list is shown as 0 and kept
        sim(&mut d).fields[0] = 6;
        assert_eq!(d.fresh_settings(&cx).unwrap().unwrap().rate_idx, 0);
        let (_, cx) = sim_mouse(&GLADIUS2);
        let s = cx.state().settings.unwrap();
        assert_eq!((&s.dpi[..2], s.debounce_ms, cx.state().profile), (&[400, 800][..], 32, Some(1)));
    }

    #[test]
    fn apply_writes_live_and_reads_back() {
        let (mut d, cx) = sim_mouse(&HARPE_ACE_MINI);
        sent(&mut d);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 1600;
        s.active_stage = 2;
        s.rate_idx = 2; // 250 Hz
        s.extras.insert("lod".into(), 1);
        s.extras.insert("angle_tune".into(), -5i16 as u16);
        s.extras.insert("sleep".into(), 0);
        s.extras.insert("low_battery".into(), 30);
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!(cx.state().settings.unwrap(), s);
        let w: Vec<String> = sent(&mut d).into_iter().filter(|f| !f.starts_with("12")).collect();
        assert_eq!(
            w,
            [
                "51 31 01 00 1F 00 11 22 33", // stage colour sent back as read
                "51 31 09 00 02",
                "51 31 04 00 01",
                "51 35 FF 00 FF 01",
                "51 31 0B 00 FB FF",
                "51 37 00 00 FF 00 1E 00 01", // battery type and charge effect kept as read
            ]
        );
        // nothing changed: nothing written
        d.apply_settings(&cx, s).unwrap();
        assert!(sent(&mut d).iter().all(|f| f.starts_with("12")));
    }

    #[test]
    fn failed_write_is_put_back() {
        let (mut d, cx) = sim_mouse(&GLADIUS2);
        sent(&mut d);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 1600;
        s.debounce_ms = 12;
        sim(&mut d).deaf = 1; // the DPI write is echoed but not taken
        let e = d.apply_settings(&cx, s).unwrap_err();
        assert!(e.contains("read-back"), "{e}");
        let w: Vec<String> = sent(&mut d).into_iter().filter(|f| !f.starts_with("12")).collect();
        // the old value goes back (no flash write); nothing after the failed step is written
        assert_eq!(w, ["51 31 00 00 0F 00", "51 31 00 00 03 00"]); // rolled back live, no SAVE
        assert_eq!(cx.state().settings.unwrap().dpi[0], 400);
        assert_eq!(sim(&mut d).fields[1], 7);
        // a value the mouse cannot take is refused before anything is sent
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 12100;
        assert!(d.apply_settings(&cx, s).is_err());
        let mut s = cx.state().settings.unwrap();
        s.debounce_ms = 10;
        assert!(d.apply_settings(&cx, s).is_err());
        let (mut d, cx) = sim_mouse(&HARPE_ACE_MINI);
        let mut s = cx.state().settings.unwrap();
        s.extras.insert("angle_tune".into(), 25);
        sent(&mut d);
        assert!(d.apply_settings(&cx, s).is_err());
        assert!(sent(&mut d).iter().all(|f| f.starts_with("12")));
    }

    /// The flash save `50 03` goes out only from `save_to_mouse`: never from an apply, a profile switch or a rollback.
    #[test]
    fn save_only_from_the_button() {
        let (mut d, cx) = sim_mouse(&HARPE_ACE);
        sent(&mut d);
        assert!(d.exchange(&SAVE).is_err(), "no save outside save_to_mouse");
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 800;
        d.apply_settings(&cx, s).unwrap();
        d.set_profile(&cx, 2).unwrap();
        sim(&mut d).deaf = 1;
        assert!(d.set_profile(&cx, 1).is_err()); // failed switch, rolled back
        assert!(sent(&mut d).iter().all(|f| f != "50 03"), "apply, switch and rollback stay live");
        // the button: State matches the mouse, then exactly one SAVE
        d.read_all(&cx);
        sent(&mut d);
        d.save_to_mouse(&cx).unwrap();
        assert_eq!(sent(&mut d).iter().filter(|f| *f == "50 03").count(), 1);
        assert!(!d.saving);
        // State differs from the mouse: nothing is saved
        cx.update(|st| st.settings.as_mut().unwrap().dpi[0] = 1234);
        sent(&mut d);
        assert!(d.save_to_mouse(&cx).is_err());
        assert!(sent(&mut d).iter().all(|f| f != "50 03"));
    }

    #[test]
    fn profile_switch_and_wake_retry() {
        let (mut d, cx) = sim_mouse(&HARPE_ACE);
        d.set_profile(&cx, 3).unwrap();
        assert_eq!(cx.state().profile, Some(3));
        assert!(sent(&mut d).iter().any(|f| f == "50 02 02"));
        assert!(d.set_profile(&cx, 6).is_err() && d.set_profile(&cx, 0).is_err());
        // a deaf switch goes back to the profile it was on
        sim(&mut d).deaf = 1;
        assert!(d.set_profile(&cx, 1).is_err());
        assert_eq!(sim(&mut d).profile, 2);
        // FF AA once: sent again; twice: refused
        sim(&mut d).sleepy = 1;
        assert!(d.exchange(&READ_PROFILE).is_ok());
        sim(&mut d).sleepy = 2;
        assert!(d.exchange(&READ_PROFILE).unwrap_err().contains("tidur"));
        // models with one profile have no switch
        let (mut d, cx) = sim_mouse(&TUF_M3);
        assert!(d.set_profile(&cx, 1).is_err());
        assert_eq!(cx.state().profile, None);
    }
}
