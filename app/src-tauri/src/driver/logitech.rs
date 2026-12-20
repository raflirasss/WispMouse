//! Logitech mice over HID++ (VID 046D): Unifying / Lightspeed / Bolt receivers and wireless mice on their USB cable.
//!
//! Every frame comes from Logitech's own published HID++ documents (see docs/logitech-protocol.md): the HID++ 1.0
//! receiver spec, the HID++ 2.0 draft (with Logitech's own transaction log on a C52B receiver), and the feature PDFs
//! in Logitech's public "hidpp20 public" folder (0x0000, 0x0005, 0x2202, 0x8060, 0x8061). 0x2201 Adjustable DPI and
//! 0x1004 Unified Battery come from the official Logi Options+ agent (read statically, never run). 0x1001 Battery
//! Voltage is not used: its frame is known, but turning millivolts into a percentage needs per-mouse tables.
//!
//! Also from the Options+ agent: SmartShift (0x2110 / 0x2111), wheel direction (0x2121), angle snapping (0x2230),
//! onboard / host mode (0x8100 functions 1 and 2 only), haptics (0x19B0) and native button remapping (0x1B04).
//! What a mouse really has is asked from the mouse itself (`Can`), and its caps are built from that.
//!
//! Model: a Logitech mouse has one current DPI, not a stage list, so it is shown as 1 stage. The contents of onboard
//! profiles (DPI stages, macros, lighting) are not proven and never touched, nor are pairing and DFU.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{ButtonAction, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, CONFIG_DIR, RAW_BUTTON, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Button, Firmware, Settings, DEFAULT_BUTTONS};

const VID: u16 = 0x046D;
/// Our HID++ software id (1..15; 0 marks notifications). Replies echo it, so other software's traffic is ignored.
const SWID: u8 = 0x0A;
const SHORT: u8 = 0x10;
const LONG: u8 = 0x11;
const SHORT_LEN: usize = 7;
const LONG_LEN: usize = 20;
/// Device index of a corded device (and of the receiver itself).
const WIRED_IX: u8 = 0xFF;
/// HID++ 1.0 error sub id (`10 ix 8F subid addr err 00`).
const ERR_V1: u8 = 0x8F;
/// HID++ 2.0 error feature index (`11 ix FF fi fn|sw err ..`), as the Linux driver matches it.
const ERR_V2: u8 = 0xFF;
const REPLY_TIMEOUT: Duration = Duration::from_millis(800);
/// How long the reading of `fresh_settings` stands for the mouse in the apply_settings that follows it.
const FRESH: Duration = Duration::from_secs(1);
/// While a receiver has no mouse that answers, ping it again only this often.
const QUIET_RETRY: Duration = Duration::from_secs(10);

const F_NAME: u16 = 0x0005;
const F_BATTERY: u16 = 0x1000;
const F_DPI: u16 = 0x2202;
const F_RATE: u16 = 0x8060;
const F_RATE_EXT: u16 = 0x8061;
/// Older DPI feature (most MX / G mice); used when 0x2202 is absent.
const F_DPI_OLD: u16 = 0x2201;
/// Newer battery feature; used when 0x1000 is absent.
const F_BATTERY_UNIFIED: u16 = 0x1004;
/// Native button remapping.
const F_KEYS: u16 = 0x1B04;
/// SmartShift, and its newer version with tunable wheel force (used first when a mouse has both).
const F_SMART: u16 = 0x2110;
const F_SMART_FORCE: u16 = 0x2111;
const F_WHEEL: u16 = 0x2121;
const F_SNAP: u16 = 0x2230;
/// Onboard profiles: only the onboard / host mode switch.
const F_PROFILES: u16 = 0x8100;
const F_HAPTIC: u16 = 0x19B0;
/// Features this driver asks the device for (IRoot getFeature); nothing else is ever looked up.
const FEATURES: [u16; 14] = [
    F_NAME, F_BATTERY, F_DPI, F_RATE, F_RATE_EXT, F_DPI_OLD, F_BATTERY_UNIFIED, F_KEYS, F_SMART, F_SMART_FORCE, F_WHEEL,
    F_SNAP, F_PROFILES, F_HAPTIC,
];

/// Receivers (PIDs from the Linux receiver driver table, whose first version Logitech wrote).
const RECEIVERS: [(u16, &str); 12] = [
    (0xC52B, "Unifying"),
    (0xC532, "Unifying"),
    (0xC534, "Nano"),
    (0xC539, "Lightspeed"),
    (0xC53A, "Lightspeed"),
    (0xC53F, "Lightspeed"),
    (0xC541, "Lightspeed"),
    (0xC543, "Lightspeed"),
    (0xC545, "Lightspeed"),
    (0xC547, "Lightspeed"),
    (0xC54D, "Lightspeed"),
    (0xC548, "Bolt"),
];
/// Wireless mice plugged in with their USB cable (Linux hid-logitech-hidpp table, "... over USB").
const WIRED: [u16; 14] = [
    0xC081, 0xC082, 0xC086, 0xC087, 0xC088, 0xC08A, 0xC08D, 0xC090, 0xC091, 0xC094, 0xC095, 0xC098, 0xC09A, 0xC09B,
];
const MODE_CABLE: &str = "Kabel USB";

/// Report rates by 0x8061 code (0 = 125 Hz .. 5 = 4 kHz): `Settings.rate_idx` = code + 1. Code 6 (8 kHz) is never
/// offered or written (project rule); a mouse already at 8 kHz reads as rate 0 (unknown, kept).
const RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const MAX_RATE_CODE: u8 = 5;
/// `rate_idx` 0 in a request: leave the report rate as the mouse has it (the window shows an unknown rate as 0).
const KEEP: u8 = 0;
/// The mouse sent no answer at all (asleep, switched off, out of range of its receiver).
const ASLEEP_MSG: &str = "mouse tidak menjawab (tidur?)";

pub static CAPS: Caps = Caps {
    id: "logitech",
    name: "Logitech",
    models: &["Mouse Logitech (receiver Unifying / Lightspeed / Bolt)", "Mouse Logitech G / MX via kabel USB"],
    verified: false,
    settings: true,
    // Real limits come from the mouse (0x2202 DPI ranges -> Firmware.max_dpi); writes are checked against them.
    dpi_min: 100,
    dpi_max: 25600,
    dpi_step: 50,
    rates_hz: &RATES_HZ,
    debounce_max: 0,
    debounce_opts: &[],
    // per mouse: the ranges it reports go to State.limits (see `limits_of`)
    dpi_ranges: &[],
    max_stages: 1,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    // documented for the report rate, likely for the rest (docs/logitech-protocol.md)
    onboard: Onboard { settings_volatile: true, ..super::NO_ONBOARD },
    // HID++ is built for several programs at once (software id in every reply), so G HUB / Options+ need not be closed.
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[
        (VID, 0xC52B), (VID, 0xC532), (VID, 0xC534), (VID, 0xC539), (VID, 0xC53A), (VID, 0xC53F), (VID, 0xC541),
        (VID, 0xC543), (VID, 0xC545), (VID, 0xC547), (VID, 0xC54D), (VID, 0xC548), (VID, 0xC081), (VID, 0xC082),
        (VID, 0xC086), (VID, 0xC087), (VID, 0xC088), (VID, 0xC08A), (VID, 0xC08D), (VID, 0xC090), (VID, 0xC091),
        (VID, 0xC094), (VID, 0xC095), (VID, 0xC098), (VID, 0xC09A), (VID, 0xC09B),
    ],
};

// ---------------------------------------------------------------- frames (pure, tested)

/// Feature indexes of the device (0 = not present).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Feats {
    pub name: u8,
    pub battery: u8,
    pub dpi: u8,
    pub rate: u8,
    pub rate_ext: u8,
    pub dpi_old: u8,
    /// Feature version of 0x2201 (getFeature byte 2): Options+ sends the 3-byte SetSensorDPI only below version 2.
    pub dpi_old_version: u8,
    pub battery_unified: u8,
    pub keys: u8,
    pub smart: u8,
    pub smart_force: u8,
    pub wheel: u8,
    pub snap: u8,
    pub profiles: u8,
    pub haptic: u8,
}

impl Feats {
    fn slot(&mut self, id: u16) -> Option<&mut u8> {
        match id {
            F_NAME => Some(&mut self.name),
            F_BATTERY => Some(&mut self.battery),
            F_DPI => Some(&mut self.dpi),
            F_RATE => Some(&mut self.rate),
            F_RATE_EXT => Some(&mut self.rate_ext),
            F_DPI_OLD => Some(&mut self.dpi_old),
            F_BATTERY_UNIFIED => Some(&mut self.battery_unified),
            F_KEYS => Some(&mut self.keys),
            F_SMART => Some(&mut self.smart),
            F_SMART_FORCE => Some(&mut self.smart_force),
            F_WHEEL => Some(&mut self.wheel),
            F_SNAP => Some(&mut self.snap),
            F_PROFILES => Some(&mut self.profiles),
            F_HAPTIC => Some(&mut self.haptic),
            _ => None,
        }
    }
    fn is(&self, fi: u8, id: u16) -> bool {
        let idx = match id {
            F_NAME => self.name,
            F_BATTERY => self.battery,
            F_DPI => self.dpi,
            F_RATE => self.rate,
            F_RATE_EXT => self.rate_ext,
            F_DPI_OLD => self.dpi_old,
            F_BATTERY_UNIFIED => self.battery_unified,
            F_KEYS => self.keys,
            F_SMART => self.smart,
            F_SMART_FORCE => self.smart_force,
            F_WHEEL => self.wheel,
            F_SNAP => self.snap,
            F_PROFILES => self.profiles,
            F_HAPTIC => self.haptic,
            _ => 0,
        };
        fi != 0 && idx == fi
    }
}

/// HID++ 2.0 request: `[report id, device index, feature index, function << 4 | swid, params..]`, zero padded.
pub fn req(long: bool, ix: u8, fi: u8, func: u8, sw: u8, params: &[u8]) -> Vec<u8> {
    let long = long || params.len() > 3;
    let mut f = vec![0u8; if long { LONG_LEN } else { SHORT_LEN }];
    f[0] = if long { LONG } else { SHORT };
    f[1] = ix;
    f[2] = fi;
    f[3] = (func << 4) | (sw & 0x0F);
    f[4..4 + params.len()].copy_from_slice(params);
    f
}

/// Every frame this driver may send, checked right before each write. Only the functions taken from Logitech's
/// documents, only sensor 0, reserved bytes zero, values inside the documented ranges.
pub fn allowed(f: &[u8], ft: &Feats) -> bool {
    let len_ok = matches!((f.first(), f.len()), (Some(&SHORT), SHORT_LEN) | (Some(&LONG), LONG_LEN));
    if !len_ok || f[3] & 0x0F != SWID || !(f[1] == WIRED_IX || (1..=6).contains(&f[1])) {
        return false;
    }
    let (fi, func, p) = (f[2], f[3] >> 4, &f[4..]);
    let zero_from = |n: usize| p[n.min(p.len())..].iter().all(|&b| b == 0);
    if fi == 0 {
        // IRoot: getFeature(one of ours) / getProtocolVersion(0, 0, pingData)
        return match func {
            0 => FEATURES.contains(&u16::from_be_bytes([p[0], p[1]])) && zero_from(2),
            1 => p[0] == 0 && p[1] == 0 && zero_from(3),
            _ => false,
        };
    }
    if ft.is(fi, F_NAME) {
        // getDeviceNameCount / getDeviceName(charIndex) / getDeviceType
        return match func {
            0 | 2 => zero_from(0),
            1 => zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_BATTERY) {
        return func == 0 && zero_from(0); // GetBatteryLevelStatus
    }
    if ft.is(fi, F_DPI) {
        return match func {
            // getSensorCapabilities(0) / getSensorDpiParameters(0)
            1 | 5 => p[0] == 0 && zero_from(1),
            // getSensorDpiRanges(0, X, reqIdx)
            2 => p[0] == 0 && p[1] == 0 && p[2] < 8 && zero_from(3),
            // setSensorDpiParameters(0, dpiX, dpiY = 0 or dpiX, lod 0..3)
            6 => {
                let x = u16::from_be_bytes([p[1], p[2]]);
                let y = u16::from_be_bytes([p[3], p[4]]);
                p[0] == 0 && (1..=57343).contains(&x) && (y == 0 || y == x) && p[5] <= 3 && zero_from(6)
            }
            _ => false,
        };
    }
    if ft.is(fi, F_RATE) {
        // GetReportRateList / GetReportRate / SetReportRate(1, 2, 4 or 8 ms)
        return match func {
            0 | 1 => zero_from(0),
            2 => [1, 2, 4, 8].contains(&p[0]) && zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_RATE_EXT) {
        // getActualReportRateList / getReportRate(wired or wireless) / setReportRate(code 0..6)
        return match func {
            1 => zero_from(0),
            2 => p[0] <= 1 && zero_from(1),
            3 => p[0] <= MAX_RATE_CODE && zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_DPI_OLD) {
        // GetSensorDPIList(0) / GetSensorDPI(0) / SetSensorDPI(0, dpi) in its 3-byte form (feature version < 2)
        return match func {
            1 | 2 => p[0] == 0 && zero_from(1),
            3 => {
                let dpi = u16::from_be_bytes([p[1], p[2]]);
                ft.dpi_old_version < 2 && p[0] == 0 && (1..=57343).contains(&dpi) && zero_from(3)
            }
            _ => false,
        };
    }
    if ft.is(fi, F_BATTERY_UNIFIED) {
        return func == 1 && zero_from(0); // GetStatus
    }
    if ft.is(fi, F_KEYS) {
        return match func {
            0 => zero_from(0),              // getCount
            1 => p[0] < 64 && zero_from(1), // getCtrlIdInfo(index)
            2 => is_key(u16::from_be_bytes([p[0], p[1]])) && zero_from(2), // getCtrlIdReporting(cid)
            3 => key_write_ok(p),
            _ => false,
        };
    }
    if ft.is(fi, F_SMART) {
        return match func {
            0 => zero_from(0),
            1 => smart_ok(p[0], p[1]) && zero_from(2),
            _ => false,
        };
    }
    if ft.is(fi, F_SMART_FORCE) {
        return match func {
            0 | 1 => zero_from(0),
            2 => smart_ok(p[0], p[1]) && p[2] <= 100 && zero_from(3),
            _ => false,
        };
    }
    if ft.is(fi, F_WHEEL) {
        // GetWheelCapability / GetWheelMode / SetWheelMode(4 mode bits, then the priority and rate it reported)
        return match func {
            0 | 1 => zero_from(0),
            2 => p[0] & 0xF0 == 0 && zero_from(3),
            _ => false,
        };
    }
    if ft.is(fi, F_SNAP) {
        return match func {
            0 => zero_from(0),
            1 => p[0] <= 1 && zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_PROFILES) {
        // SetOnboardMode(1 = onboard, 2 = host) / GetOnboardMode; the functions that reach profile memory never
        return match func {
            1 => matches!(p[0], MODE_ONBOARD | MODE_HOST) && zero_from(1),
            2 => zero_from(0),
            _ => false,
        };
    }
    if ft.is(fi, F_HAPTIC) {
        return match func {
            0 | 1 => zero_from(0),
            2 => p[0] & 0xFC == 0 && p[1] <= 100 && zero_from(2),
            _ => false,
        };
    }
    false
}

// ---------------------------------------------------------------- mouse features besides DPI and rate (pure, tested)

/// 0x8100 mode values.
const MODE_ONBOARD: u8 = 1;
const MODE_HOST: u8 = 2;
/// SmartShift: auto-disengage 0xFF = off; 4 (100 %) .. 50 (0 %) = how fast the wheel must turn to spin freely.
const SMART_OFF: u8 = 0xFF;
const SMART_SPEED: std::ops::RangeInclusive<u8> = 4..=50;

/// Wheel mode 1 = free spin, 2 = ratchet. Anything else is never sent: both bytes are the mouse's own or a choice.
fn smart_ok(mode: u8, auto: u8) -> bool {
    matches!(mode, 1 | 2) && (auto == SMART_OFF || SMART_SPEED.contains(&auto))
}

/// Options+ shows the SmartShift speed as a sensitivity in percent: `speed = round(percent * -46 / 100) + 50`.
pub fn smart_percent(speed: u8) -> u16 {
    ((50 - speed.min(50) as u16) * 100 + 23) / 46
}

const X_MODE: &str = "wheel_mode";
const X_SMART: &str = "smartshift";
const X_FORCE: &str = "wheel_force";
const X_LOD: &str = "lod";
const X_SNAP: &str = "angle_snap";
const X_PROFILE: &str = "profile_mode";
const X_HAPTIC: &str = "haptic";
const X_HAPTIC_LEVEL: &str = "haptic_level";
/// Every extra this driver knows. All Logitech mice share one caps id, so a preset of another one may hold extras
/// this mouse lacks: those are skipped, anything else is refused.
const EXTRA_KEYS: [&str; 8] = [X_MODE, X_SMART, X_FORCE, X_LOD, X_SNAP, X_PROFILE, X_HAPTIC, X_HAPTIC_LEVEL];

/// A button of the mouse (0x1B04 control id), as getCtrlIdInfo describes it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ctl {
    pub cid: u16,
    pub group: u8,
    /// Groups whose functions this button can take (bit n = group n + 1).
    pub gmask: u8,
    pub raw_xy: bool,
}

/// getCtrlIdInfo payload: `[cid(2), task(2), flags, position, group, group mask, flags 2 (bit 0 = raw XY)]`.
pub fn parse_ctl(p: &[u8]) -> Option<Ctl> {
    (p.len() >= 9).then(|| Ctl { cid: u16::from_be_bytes([p[0], p[1]]), group: p[6], gmask: p[7], raw_xy: p[8] & 1 != 0 })
}

impl Ctl {
    /// May this button do what `to` does? By the mouse's own groups; its own function always.
    pub fn takes(&self, to: &Ctl) -> bool {
        self.cid == to.cid || ((1..=8).contains(&to.group) && self.gmask >> (to.group - 1) & 1 == 1)
    }
}

/// (window slot, control id) of the buttons that can be changed: middle, back, forward. Left and right stay as they
/// are, so the mouse always keeps both clicks.
const KEYS: [(usize, u16); 3] = [(2, 82), (3, 83), (4, 86)];
/// What a button can do: take the native function of another button. Ids as named in Options+ ("Left button" = 80 ...).
const TARGETS: [(u16, ButtonAction); 5] = [
    (80, ButtonAction { group: "Mouse", label: "Klik kiri", code: [0x20, 1, 0, 0] }),
    (81, ButtonAction { group: "Mouse", label: "Klik kanan", code: [0x20, 2, 0, 0] }),
    (82, ButtonAction { group: "Mouse", label: "Klik tengah", code: [0x20, 4, 0, 0] }),
    (83, ButtonAction { group: "Mouse", label: "Back", code: [0x20, 8, 0, 0] }),
    (86, ButtonAction { group: "Mouse", label: "Forward", code: [0x20, 16, 0, 0] }),
];
/// A button whose function could not be read, or that another program has taken over.
const UNREADABLE: Button = [RAW_BUTTON, 0xFF, 0xFF, 0xFF];

fn is_key(cid: u16) -> bool {
    KEYS.iter().any(|&(_, c)| c == cid)
}

/// setCtrlIdReporting as Options+ remaps natively: `[cid(2), 0x02 (+ 0x20 when the button has raw XY), target(2), 8]`.
pub fn key_write(c: &Ctl, target: u16) -> [u8; 6] {
    let ([ch, cl], [th, tl]) = (c.cid.to_be_bytes(), target.to_be_bytes());
    [ch, cl, if c.raw_xy { 0x22 } else { 0x02 }, th, tl, 0x08]
}

fn key_write_ok(p: &[u8]) -> bool {
    p.len() > 6
        && is_key(u16::from_be_bytes([p[0], p[1]]))
        && matches!(p[2], 0x02 | 0x22)
        && TARGETS.iter().any(|(c, _)| *c == u16::from_be_bytes([p[3], p[4]]))
        && p[5] == 0x08
        && p[6..].iter().all(|&b| b == 0)
}

/// getCtrlIdReporting payload `[cid(2), flags (bit 0 = diverted to a program), remapped to(2), ..]` -> button code.
pub fn key_code(p: &[u8]) -> Button {
    if p.len() < 5 || p[2] & 1 != 0 {
        return UNREADABLE;
    }
    let target = match [p[3], p[4]] {
        [0, 0] => [p[0], p[1]],
        t => t,
    };
    let known = TARGETS.iter().find(|(c, _)| c.to_be_bytes() == target);
    known.map_or([RAW_BUTTON, target[0], target[1], 0], |(_, a)| a.code)
}

/// One button to change: the function it gets and the one to put back when something fails.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KeyWrite {
    pub slot: usize,
    pub ctl: Ctl,
    pub to: u16,
    pub from: u16,
}

/// The remaps that turn `cur` into `new`. A button the window did not change (`shown`) is left alone.
pub fn key_plan(
    ctls: &[Ctl],
    keys: [u8; 3],
    new: &[Button; 8],
    cur: &[Button; 8],
    shown: Option<&[Button; 8]>,
) -> Result<Vec<KeyWrite>, String> {
    let target = |b: &Button| TARGETS.iter().position(|(_, a)| a.code == *b);
    let mut out = Vec::new();
    for (slot, b) in new.iter().enumerate() {
        if *b == cur[slot] || shown.is_some_and(|s| s[slot] == *b) {
            continue;
        }
        let Some(k) = KEYS.iter().position(|(s, _)| *s == slot) else {
            return Err("tombol itu tidak bisa diubah di mouse ini".into());
        };
        if keys[k] == 0 {
            continue; // another Logitech mouse's preset: this one lacks the button
        }
        let i = target(b).ok_or("aksi tombol tidak dikenal")?;
        if cur[slot] == UNREADABLE {
            return Err("tombol ini tidak terbaca atau sedang dipakai app resmi Logitech. Tutup app itu, lalu matikan dan nyalakan mouse.".into());
        }
        let ctl = ctls.iter().find(|c| c.cid == KEYS[k].1).filter(|_| keys[k] >> i & 1 == 1);
        let ctl = *ctl.ok_or("mouse ini tidak menerima fungsi itu untuk tombol tersebut")?;
        // a function this app cannot name is not written back: the button's own one is
        let from = target(&cur[slot]).map_or(ctl.cid, |i| TARGETS[i].0);
        out.push(KeyWrite { slot, ctl, to: TARGETS[i].0, from });
    }
    Ok(out)
}

/// What this mouse says it has, asked once per connection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Can {
    pub lod: bool,
    pub smart: bool,
    /// Tunable wheel force, with the mouse's default.
    pub force: Option<u8>,
    pub invert: bool,
    pub snap: bool,
    pub host_mode: bool,
    pub haptic: bool,
    /// Strengths 25 / 50 / 75 / 100 (the only list Options+ has).
    pub haptic_levels: bool,
    /// Per `KEYS` entry: which `TARGETS` it takes (bit i); 0 = the mouse lacks the button or it cannot change.
    pub keys: [u8; 3],
}

/// `Can.keys` from the controls the mouse listed. A button that only takes its own function has nothing to choose.
pub fn key_targets(ctls: &[Ctl]) -> [u8; 3] {
    let find = |cid: u16| ctls.iter().find(|c| c.cid == cid);
    KEYS.map(|(_, cid)| {
        let Some(me) = find(cid) else { return 0 };
        let bits = TARGETS.iter().enumerate().filter(|(_, (t, _))| find(*t).is_some_and(|to| me.takes(to)));
        let bits = bits.fold(0u8, |b, (i, _)| b | 1 << i);
        if bits.count_ones() > 1 { bits } else { 0 }
    })
}

fn leak<T>(v: Vec<T>) -> &'static [T] {
    Box::leak(v.into_boxed_slice())
}

/// The caps of a mouse with `can`. Built once per different `can` and kept (a handful of mice at most).
pub fn caps_for(can: Can) -> &'static Caps {
    static MADE: std::sync::Mutex<Vec<(Can, &'static Caps)>> = std::sync::Mutex::new(Vec::new());
    if can == Can::default() {
        return &CAPS;
    }
    let mut made = MADE.lock().unwrap();
    if let Some((_, c)) = made.iter().find(|(k, _)| *k == can) {
        return c;
    }
    let mut extras: Vec<Extra> = Vec::new();
    let mut add = |on: bool, key: &'static str, label: &'static str, options: &'static [(u16, &'static str)]| {
        if on {
            extras.push(Extra { key, label, options });
        }
    };
    let percent = |v: u16| -> &'static str { Box::leak(format!("{v}%").into_boxed_str()) };
    add(can.lod, X_LOD, "Lift-off distance", &[(1, "Rendah"), (2, "Sedang"), (3, "Tinggi")]);
    add(can.snap, X_SNAP, "Angle snapping", TOGGLE);
    add(can.smart, X_MODE, "Mode roda scroll", &[(2, "Bergerigi"), (1, "Bebas")]);
    if can.smart {
        // every speed there is, named by the percentage Options+ shows for it
        let speeds = SMART_SPEED.rev().map(|s| (s as u16, percent(smart_percent(s))));
        add(true, X_SMART, "SmartShift", leak(std::iter::once((SMART_OFF as u16, "Mati")).chain(speeds).collect()));
    }
    if let Some(default) = can.force {
        let mut v: Vec<u16> = (1..=10).map(|i| i * 10).chain([default as u16]).filter(|v| (1..=100).contains(v)).collect();
        v.sort_unstable();
        v.dedup();
        add(true, X_FORCE, "Kekuatan gerigi", leak(v.into_iter().map(|v| (v, percent(v))).collect()));
    }
    add(can.haptic, X_HAPTIC, "Getaran", TOGGLE);
    add(can.haptic_levels, X_HAPTIC_LEVEL, "Kekuatan getaran", &[(25, "25%"), (50, "50%"), (75, "75%"), (100, "100%")]);
    add(can.host_mode, X_PROFILE, "Mode profil", &[(MODE_ONBOARD as u16, "Onboard"), (MODE_HOST as u16, "Dari PC")]);
    let slots: Vec<usize> = KEYS.iter().zip(can.keys).filter(|(_, b)| *b != 0).map(|((s, _), _)| *s).collect();
    let all = can.keys.iter().fold(0, |a, b| a | b);
    let actions = TARGETS.iter().enumerate().filter(|(i, _)| all >> i & 1 == 1).map(|(_, (_, a))| a.clone());
    let caps: &'static Caps = Box::leak(Box::new(Caps {
        scroll_reverse: can.invert,
        buttons: !slots.is_empty(),
        extras: leak(extras),
        onboard: Onboard {
            remappable: leak(slots),
            button_actions: leak(actions.collect()),
            no_key_combos: true,
            settings_volatile: true,
            ..super::NO_ONBOARD
        },
        ..CAPS.clone()
    }));
    made.push((can, caps));
    caps
}

/// 0x2121 mode bit: scroll direction inverted ("natural" in Options+).
const WHEEL_INVERT: u8 = 4;

/// SetWheelMode with only the direction changed; the other mode bits, priority and rate go back as they were read.
pub fn wheel_write(mode: [u8; 3], inverted: bool) -> [u8; 3] {
    [mode[0] & 0x0F & !WHEEL_INVERT | if inverted { WHEEL_INVERT } else { 0 }, mode[1], mode[2]]
}

/// The readings that are a choice of one of the caps' extras.
pub fn listed(c: &Caps, got: &[(&str, u16)]) -> BTreeMap<String, u16> {
    let ok = |(k, v): &&(&str, u16)| c.extras.iter().any(|x| x.key == *k && x.options.iter().any(|(w, _)| w == v));
    got.iter().filter(ok).map(|(k, v)| (k.to_string(), *v)).collect()
}

/// The extras to write: asked for in `new` and different from the mouse (`cur`). What the user did not touch already
/// holds the mouse's own value (`fresh_settings`, `device::rebase`); a preset asks for all of its values.
pub fn extra_changes(c: &Caps, new: &Settings, cur: &Settings) -> Result<Vec<(&'static str, u8)>, String> {
    let mut out = Vec::new();
    for (k, &v) in &new.extras {
        let Some(x) = c.extras.iter().find(|x| x.key == k) else {
            if EXTRA_KEYS.contains(&k.as_str()) {
                continue; // another Logitech mouse's preset
            }
            return Err(format!("setting {k} tidak dikenal"));
        };
        if cur.extras.get(k) == Some(&v) {
            continue;
        }
        let listed = x.options.iter().any(|(w, _)| *w == v);
        let v = u8::try_from(v).ok().filter(|_| listed).ok_or_else(|| format!("nilai {v} tidak valid untuk {}", x.label))?;
        out.push((x.key, v));
    }
    Ok(out)
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Ok(Vec<u8>),
    /// HID++ error code (1.0 or 2.0 numbering).
    Err(u8),
}

/// Is `r` the answer (or an error answer) to request `q`?
pub fn match_reply(q: &[u8], r: &[u8]) -> Option<Reply> {
    if r.len() < SHORT_LEN || r[1] != q[1] {
        return None;
    }
    if (r[0] == SHORT && r[2] == ERR_V1 || r[0] == LONG && r[2] == ERR_V2) && r[3] == q[2] && r[4] == q[3] {
        return Some(Reply::Err(r[5]));
    }
    ((r[0] == SHORT || r[0] == LONG) && r[2] == q[2] && r[3] == q[3]).then(|| Reply::Ok(r.to_vec()))
}

/// Battery from GetBatteryLevelStatus / its event: `[level %, next level, status]`. Level 0 = unknown.
pub fn parse_battery(p: &[u8]) -> Battery {
    let charging = matches!(p[2], 1 | 2 | 3 | 4);
    Battery { percent: (1..=100).contains(&p[0]).then_some(p[0]), charging }
}

/// One DPI range of the sensor: `lo..=hi` in `step`s (a single value has lo == hi).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DpiRange {
    pub lo: u16,
    pub hi: u16,
    pub step: u16,
}

/// getSensorDpiRanges payload, all chunks concatenated: values high byte first, `111x xxxx` = step to the next
/// value, `0x0000` = end of list. Returns None until the end marker has been seen.
pub fn parse_dpi_ranges(bytes: &[u8]) -> Option<Vec<DpiRange>> {
    let mut out: Vec<DpiRange> = Vec::new();
    let mut step: Option<u16> = None;
    for w in bytes.chunks_exact(2) {
        let v = u16::from_be_bytes([w[0], w[1]]);
        if v == 0 || v == 0xE000 {
            return Some(out);
        }
        if v & 0xE000 == 0xE000 {
            step = Some(v & 0x1FFF);
            continue;
        }
        match (step.take(), out.last()) {
            (Some(s), Some(prev)) => {
                let lo = prev.hi;
                out.push(DpiRange { lo, hi: v, step: s });
            }
            _ => out.push(DpiRange { lo: v, hi: v, step: 1 }),
        }
    }
    None
}

/// 0x2201 GetSensorDPIList reply payload: `[sensor echo, list..]`, same value / `0xE0 step` / value coding as
/// 0x2202, ended by 0x0000 or by the end of the payload (Options+ stops at either).
pub fn parse_dpi_list_2201(payload: &[u8]) -> Option<Vec<DpiRange>> {
    if payload.first() != Some(&0) {
        return None;
    }
    let mut bytes = payload[1..].to_vec();
    bytes.truncate(bytes.len() & !1);
    bytes.extend_from_slice(&[0, 0]);
    parse_dpi_ranges(&bytes).filter(|r| !r.is_empty())
}

/// 0x1004 GetStatus reply payload: `[state of charge %, level bitmap, charging status, external power, ..]`.
/// Only the percentage is decoded: Options+ names the ChargingStatus / ExternalPowerStatus fields, but which values
/// mean "charging" is not proven (docs/logitech-protocol.md), so they are not guessed. Charging comes from the
/// cable instead (`with_cable`): a Logitech wireless mouse on its USB cable shows up as its own wired PID.
pub fn parse_unified_battery(p: &[u8]) -> Battery {
    Battery { percent: (1..=100).contains(&p[0]).then_some(p[0]), charging: false }
}

/// A battery reading with the cable taken into account: a mouse on its USB cable is charging (0x1000 also says so,
/// 0x1004's own flag is not decoded).
pub fn with_cable(mut b: Battery, cable: bool) -> Battery {
    b.charging |= cable;
    b
}

/// Why connect() saw a Logitech device but found no mouse to use.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Miss {
    /// A known PID is plugged in, but it has no HID++ collection (yet).
    NoInterface,
    /// Its HID++ collections could not be opened.
    OpenFailed,
    /// Something answered, but no HID++ 2.0 mouse (a receiver with only a keyboard, an HID++ 1.0 device).
    NotAMouse,
    /// Nothing answered: the mouse sleeps, is switched off or out of range.
    Asleep,
}

/// State.error for a miss (`cable`: the device was a mouse on its cable, not a receiver).
pub fn miss_text(m: Miss, cable: bool) -> String {
    match (m, cable) {
        (Miss::NoInterface, _) => "Logitech terdeteksi, tapi interface HID++ tidak ditemukan".into(),
        (Miss::OpenFailed, _) => "receiver / mouse Logitech terdeteksi, tapi tidak bisa dibuka".into(),
        (Miss::NotAMouse, _) => "receiver Logitech ada, tapi tidak ada mouse HID++ 2.0 yang menjawab (hanya keyboard?)".into(),
        (Miss::Asleep, false) => format!("receiver ada, {ASLEEP_MSG}"),
        (Miss::Asleep, true) => format!("kabel Logitech ada, {ASLEEP_MSG}"),
    }
}

/// Logitech cables (wireless mice on their USB cable) plugged in now that connect() did not try: on the receiver,
/// one of these coming in means "reconnect, cable first" (charging, and the wired path).
pub fn new_cables(plugged: &[u16], tried: &[u16]) -> Vec<u16> {
    plugged.iter().copied().filter(|p| WIRED.contains(p) && !tried.contains(p)).collect()
}

pub fn dpi_ok(ranges: &[DpiRange], dpi: u16) -> bool {
    ranges.iter().any(|r| (r.lo..=r.hi).contains(&dpi) && (dpi - r.lo) % r.step.max(1) == 0)
}

/// The mouse's DPI ranges as the window's `driver::DpiRange`s: sorted, non-overlapping, each value of the mouse's
/// list exactly once. The HID++ list shares the joint value between neighbours (`100, E001, 1000, E064, 32000` =
/// 100..1000 by 1 and 1000..32000 by 100), so a range that starts on the previous one's last value starts one step on.
pub fn ui_ranges(ranges: &[DpiRange]) -> Vec<super::DpiRange> {
    let mut out: Vec<super::DpiRange> = Vec::new();
    for r in ranges {
        let step = r.step.max(1);
        let mut min = r.lo;
        if let Some(prev) = out.last() {
            if min <= prev.max {
                // first value of this range above the previous range
                let skip = (prev.max - min) / step + 1;
                match skip.checked_mul(step).and_then(|n| min.checked_add(n)) {
                    Some(m) => min = m,
                    None => continue,
                }
            }
        }
        if min > r.hi {
            continue;
        }
        let max = r.hi - (r.hi - min) % step;
        out.push(super::DpiRange { min, max, step: if min == max { 1 } else { step } });
    }
    out
}

/// What this connection takes, for State.limits: the rate indexes read from the mouse as Hz, and its DPI ranges.
/// An empty rate list (no report-rate feature) is published as such: `validate` then refuses every rate change.
pub fn limits_of(rates: &[u8], ranges: &[DpiRange]) -> Limits {
    let rates_hz = rates.iter().filter_map(|&i| RATES_HZ.get((i as usize).wrapping_sub(1)).copied()).collect();
    let dpi = ui_ranges(ranges);
    Limits { rates_hz: Some(rates_hz), dpi_ranges: (!dpi.is_empty()).then_some(dpi), ..Default::default() }
}

/// 0x8060 SetReportRate value (ms) for a rate index, if 0x8060 can express it.
pub fn rate_ms(rate_idx: u8) -> Option<u8> {
    match rate_idx {
        1 => Some(8),
        2 => Some(4),
        3 => Some(2),
        4 => Some(1),
        _ => None,
    }
}

/// 0x8060 GetReportRate (ms) -> rate index.
pub fn rate_idx_from_ms(ms: u8) -> u8 {
    (1..=4).find(|&i| rate_ms(i) == Some(ms)).unwrap_or(0)
}

/// 0x8060 GetReportRateList bitmap (bit n = n+1 ms) -> rate indexes.
pub fn rates_from_ms_list(bits: u8) -> Vec<u8> {
    (1..=4).filter(|&i| rate_ms(i).is_some_and(|ms| bits & (1 << (ms - 1)) != 0)).collect()
}

/// 0x8061 report rate bitmap (bit n = code n) -> rate indexes.
pub fn rates_from_ext_list(bits: u16) -> Vec<u8> {
    (0..=MAX_RATE_CODE).filter(|c| bits & (1 << c) != 0).map(|c| c + 1).collect()
}

// ---------------------------------------------------------------- I/O

#[derive(Debug)]
enum XErr {
    Io(String),
    NoReply,
    Hidpp(u8),
    Refused,
}

/// One Logitech USB device that has HID++ collections.
struct Found {
    pid: u16,
    /// Receiver kind ("Unifying", ...); None for a mouse on its cable.
    receiver: Option<&'static str>,
    short: Option<String>,
    long: Option<String>,
}

/// HID++ short and long collections of `pid`: the legacy scheme (page FF00, usage 1 / 2) or the modern one
/// (page FF43, usage 0xNN01 / 0xNN02, NN = bitmap of the report types the device has).
fn collections(pid: u16) -> (Option<String>, Option<String>) {
    let find = |kind: u16, nns: [u16; 4]| {
        hid::find_collection(VID, pid, None, 0xFF00, Some(kind))
            .or_else(|| nns.iter().find_map(|nn| hid::find_collection(VID, pid, None, 0xFF43, Some(nn << 8 | kind))))
    };
    (find(1, [0x01, 0x03, 0x05, 0x07]), find(2, [0x02, 0x03, 0x06, 0x07]))
}

/// Logitech devices with HID++ collections, cable first, and whether any known PID is plugged in at all. Only paths
/// are listed and queried; nothing is sent.
fn scan() -> (Vec<Found>, bool) {
    // one enumeration for all Logitech PIDs instead of one per known PID
    let plugged = hid::pids_of(VID);
    let all = WIRED.iter().map(|&p| (p, None)).chain(RECEIVERS.iter().map(|&(p, k)| (p, Some(k))));
    let known: Vec<(u16, Option<&'static str>)> = all.filter(|(pid, _)| plugged.contains(pid)).collect();
    let found = known
        .iter()
        .filter_map(|&(pid, receiver)| {
            let (short, long) = collections(pid);
            (short.is_some() || long.is_some()).then_some(Found { pid, receiver, short, long })
        })
        .collect();
    (found, !known.is_empty())
}

/// A known cable PID has its HID++ collections now (Windows adds them a moment after the PID appears).
fn has_collections(pid: u16) -> bool {
    let (short, long) = collections(pid);
    short.is_some() || long.is_some()
}

#[derive(Default)]
pub struct Logitech {
    short: Option<hid::Device>,
    long: Option<hid::Device>,
    pid: u16,
    /// Device index of the mouse (0xFF on the cable, 1..6 behind a receiver).
    ix: u8,
    receiver: Option<&'static str>,
    feats: Feats,
    /// From getSensorCapabilities: Y resolution can be set separately.
    dpi_y: bool,
    dpi_ranges: Vec<DpiRange>,
    /// Rate indexes the current connection supports.
    rates: Vec<u8>,
    ping: u8,
    /// No mouse answered on the present receivers: don't ping them again before this.
    quiet_until: Option<Instant>,
    /// Why the last connect found no mouse (repeated while quiet_until runs), and whether it was a cable.
    miss: Option<(Miss, bool)>,
    /// Cable PIDs connect() tried (see `new_cables`).
    wired_tried: Vec<u16>,
    /// Some call since the flag was cleared got no answer at all.
    no_reply: bool,
    /// During a full read (`read_all`): the mouse left a request and the ping after it unanswered, so it sleeps and
    /// the rest is not asked (each would wait REPLY_TIMEOUT).
    full_read: bool,
    silent: bool,
    /// A request went unanswered or the link changed since the last full read: the mouse may have been switched off
    /// and lost settings (docs/logitech-protocol.md), so they are read again once it answers.
    slept: bool,
    /// The last wheel direction read on this connection, kept in `Settings` while it cannot be read.
    scroll: bool,
    /// What `fresh_settings` just read.
    fresh: Option<(Instant, Settings)>,
    /// A 0x1004 battery event came in: read GetStatus again in pump (the event layout itself is not proven).
    battery_event: bool,
    /// What the mouse has (None = not asked yet, or it did not answer) and the caps that follow from it.
    can: Option<Can>,
    caps: Option<&'static Caps>,
    /// Every control the mouse listed, for remapping.
    ctls: Vec<Ctl>,
    /// The button functions this mouse had before our first change are kept in a file.
    saved: bool,
    /// Simulated mouse that answers instead of the HID devices.
    #[cfg(test)]
    fake: Option<tests::Fake>,
}

impl Logitech {
    fn open(&self) -> bool {
        self.short.is_some() || self.long.is_some()
    }

    /// Send one whitelisted request and wait for its reply; notifications seen meanwhile are handled.
    fn call(&mut self, cx: &Ctx, fi: u8, func: u8, params: &[u8]) -> Result<Vec<u8>, XErr> {
        if self.full_read && self.silent {
            return Err(XErr::NoReply);
        }
        let q = req(self.short.is_none(), self.ix, fi, func, SWID, params);
        let (res, seen) = self.exchange(&q);
        for r in seen {
            self.on_input(cx, &r);
        }
        if matches!(res, Err(XErr::NoReply)) {
            self.no_reply = true;
            self.slept = true;
            if self.full_read {
                // one lost answer is not sleep: ask once more with a ping
                self.full_read = false;
                self.silent = self.ping(cx).is_none();
                self.full_read = true;
            }
        }
        if let Err(XErr::Io(e)) = &res {
            self.release();
            cx.update(|s| {
                s.connected = false;
                s.responding = false;
                s.error = Some(format!("koneksi terputus: {e}"));
            });
        }
        res
    }

    fn exchange(&mut self, q: &[u8]) -> (Result<Vec<u8>, XErr>, Vec<Vec<u8>>) {
        let mut seen = Vec::new();
        if !allowed(q, &self.feats) {
            return (Err(XErr::Refused), seen);
        }
        #[cfg(test)]
        if let Some(fake) = self.fake.as_mut() {
            return (fake.answer(q), seen);
        }
        // stale input first
        for dev in [self.short.as_mut(), self.long.as_mut()].into_iter().flatten() {
            if let Err(e) = drain(dev, &mut seen) {
                return (Err(XErr::Io(e)), seen);
            }
        }
        let dev = if q[0] == SHORT { self.short.as_mut() } else { self.long.as_mut() };
        let Some(dev) = dev else { return (Err(XErr::Io("tidak terhubung".into())), seen) };
        if let Err(e) = dev.write_report(q[0], &q[1..]) {
            return (Err(XErr::Io(e)), seen);
        }
        // the reply may come on either collection (a short request often gets a long reply)
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let mut buf = [0u8; 65];
        while Instant::now() < deadline {
            for dev in [self.short.as_mut(), self.long.as_mut()].into_iter().flatten() {
                match dev.read_timeout(&mut buf, 4) {
                    Ok(0) => {}
                    Ok(n) => match match_reply(q, &buf[..n]) {
                        Some(Reply::Ok(r)) => return (Ok(r), seen),
                        Some(Reply::Err(code)) => return (Err(XErr::Hidpp(code)), seen),
                        None => seen.push(buf[..n].to_vec()),
                    },
                    Err(e) => return (Err(XErr::Io(e)), seen),
                }
            }
        }
        (Err(XErr::NoReply), seen)
    }

    /// getProtocolVersion with fresh ping data: protocol number (>= 2 means HID++ 2.0).
    fn ping(&mut self, cx: &Ctx) -> Option<u8> {
        self.ping = self.ping.wrapping_add(1).max(1);
        let data = self.ping;
        let r = self.call(cx, 0, 1, &[0, 0, data]).ok()?;
        (r[6] == data).then_some(r[4])
    }

    /// Feature indexes of the mouse at `self.ix`, then whether it is a mouse (getDeviceType 3 = mouse, 5 = trackball).
    fn probe(&mut self, cx: &Ctx) -> bool {
        self.feats = Feats::default();
        for id in FEATURES {
            let Ok(r) = self.call(cx, 0, 0, &id.to_be_bytes()) else { continue };
            if let Some(slot) = self.feats.slot(id) {
                *slot = r[4];
            }
            if id == F_DPI_OLD {
                self.feats.dpi_old_version = r[6];
            }
        }
        if self.feats.name != 0 {
            let fi = self.feats.name;
            return self.call(cx, fi, 2, &[]).is_ok_and(|r| matches!(r[4], 3 | 5));
        }
        self.feats.dpi != 0 || self.feats.dpi_old != 0
    }

    fn read_name(&mut self, cx: &Ctx) -> Option<String> {
        let fi = self.feats.name;
        if fi == 0 {
            return None;
        }
        let count = self.call(cx, fi, 0, &[]).ok()?[4] as usize;
        let mut name = Vec::new();
        while name.len() < count.min(64) {
            let r = self.call(cx, fi, 1, &[name.len() as u8]).ok()?;
            let chunk = &r[4..];
            let take = chunk.len().min(count - name.len());
            if take == 0 {
                break;
            }
            name.extend_from_slice(&chunk[..take]);
        }
        let s: String = name.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { ' ' }).collect();
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    /// Sensor 0: capabilities and DPI ranges (static), cached for validation.
    fn read_dpi_caps(&mut self, cx: &Ctx) {
        if !self.dpi_ranges.is_empty() {
            return;
        }
        let fi = self.feats.dpi;
        if fi == 0 {
            // 0x2201 GetSensorDPIList(0)
            let old = self.feats.dpi_old;
            if old != 0 {
                if let Some(ranges) = self.call(cx, old, 1, &[0]).ok().and_then(|r| parse_dpi_list_2201(&r[4..])) {
                    self.dpi_ranges = ranges;
                }
            }
            return;
        }
        if let Ok(r) = self.call(cx, fi, 1, &[0]) {
            self.dpi_y = r[6] & 1 != 0;
        }
        let mut bytes = Vec::new();
        for i in 0..8u8 {
            let Ok(r) = self.call(cx, fi, 2, &[0, 0, i]) else { return };
            bytes.extend_from_slice(&r[7..r.len().min(LONG_LEN)]);
            if let Some(ranges) = parse_dpi_ranges(&bytes) {
                self.dpi_ranges = ranges;
                return;
            }
        }
    }

    /// (dpi X, lod) of sensor 0. With 0x2201 (GetSensorDPI: `[sensor, dpi MSB, dpi LSB, default..]`) lod is 0.
    fn read_dpi(&mut self, cx: &Ctx) -> Option<(u16, u8)> {
        let fi = self.feats.dpi;
        if fi == 0 {
            let old = self.feats.dpi_old;
            if old == 0 {
                return None;
            }
            let r = self.call(cx, old, 2, &[0]).ok()?;
            return (r[4] == 0).then(|| (u16::from_be_bytes([r[5], r[6]]), 0));
        }
        let r = self.call(cx, fi, 5, &[0]).ok()?;
        Some((u16::from_be_bytes([r[5], r[6]]), r[13]))
    }

    fn conn_type(&self) -> u8 {
        if self.receiver.is_some() { 1 } else { 0 }
    }

    /// Current rate index (0 = unknown) and the supported ones.
    fn read_rate(&mut self, cx: &Ctx) -> (u8, Vec<u8>) {
        if self.feats.rate_ext != 0 {
            let fi = self.feats.rate_ext;
            let list = self.call(cx, fi, 1, &[]).map(|r| rates_from_ext_list(u16::from_be_bytes([r[4], r[5]])));
            let cur = self.call(cx, fi, 2, &[self.conn_type()]).map(|r| if r[4] <= MAX_RATE_CODE { r[4] + 1 } else { 0 });
            return (cur.unwrap_or(0), list.unwrap_or_default());
        }
        if self.feats.rate != 0 {
            let fi = self.feats.rate;
            let list = self.call(cx, fi, 0, &[]).map(|r| rates_from_ms_list(r[4]));
            let cur = self.call(cx, fi, 1, &[]).map(|r| rate_idx_from_ms(r[4]));
            return (cur.unwrap_or(0), list.unwrap_or_default());
        }
        (0, Vec::new())
    }

    /// Reply payload of a read, at least `n` bytes long. Ok(None) = the mouse refused it; Err = no answer.
    fn ask(&mut self, cx: &Ctx, fi: u8, func: u8, params: &[u8], n: usize) -> Result<Option<Vec<u8>>, XErr> {
        match self.call(cx, fi, func, params) {
            Ok(r) if r.len() >= 4 + n => Ok(Some(r[4..].to_vec())),
            Ok(_) | Err(XErr::Hidpp(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Ask once per connection what this mouse has, and show its caps. Unanswered: asked again at the next read.
    fn read_can(&mut self, cx: &Ctx) {
        if self.can.is_none() {
            if let Ok(can) = self.ask_can(cx) {
                self.can = Some(can);
                self.caps = Some(caps_for(can));
            }
        }
    }

    fn publish_caps(&self, cx: &Ctx) {
        if cx.state().caps.as_ref() != Some(self.caps()) {
            let caps = self.caps().clone();
            cx.update(|s| s.caps = Some(caps));
        }
    }

    fn ask_can(&mut self, cx: &Ctx) -> Result<Can, XErr> {
        let ft = self.feats;
        let smart = ft.smart != 0 || ft.smart_force != 0;
        let mut can = Can { smart, snap: ft.snap != 0, host_mode: ft.profiles != 0, ..Default::default() };
        if ft.dpi != 0 {
            // getSensorCapabilities flags bit 1 = LOD supported
            can.lod = self.ask(cx, ft.dpi, 1, &[0], 3)?.is_some_and(|p| p[2] & 2 != 0);
        }
        if ft.smart_force != 0 {
            // [bit 0 = tunable force, default auto-disengage, default force, max force]
            can.force = self.ask(cx, ft.smart_force, 0, &[], 4)?.filter(|p| p[0] & 1 != 0).map(|p| p[2]);
        }
        if ft.wheel != 0 {
            // GetWheelCapability flags bit 3 = direction can be inverted
            can.invert = self.ask(cx, ft.wheel, 0, &[], 2)?.is_some_and(|p| p[1] & 8 != 0);
        }
        if ft.haptic != 0 {
            let p = self.ask(cx, ft.haptic, 0, &[], 3)?;
            can.haptic = p.is_some();
            can.haptic_levels = p.is_some_and(|p| p[2] == 1);
        }
        self.ctls.clear();
        if ft.keys != 0 {
            let count = self.ask(cx, ft.keys, 0, &[], 1)?.map_or(0, |p| p[0]).min(64);
            for i in 0..count {
                let ctl = self.ask(cx, ft.keys, 1, &[i], 9)?.and_then(|p| parse_ctl(&p));
                self.ctls.extend(ctl);
            }
            can.keys = key_targets(&self.ctls);
        }
        Ok(can)
    }

    /// Wheel mode, auto-disengage and force. 0x2110 has no force: 0.
    fn read_smart(&mut self, cx: &Ctx) -> Option<[u8; 3]> {
        let ft = self.feats;
        if ft.smart_force != 0 {
            return self.ask(cx, ft.smart_force, 1, &[], 3).ok()?.map(|p| [p[0], p[1], p[2]]);
        }
        self.ask(cx, ft.smart, 0, &[], 2).ok()?.map(|p| [p[0], p[1], 0])
    }

    /// GetWheelMode: `[bit 0 diverted, bit 1 high resolution, bit 2 inverted, bit 3 analytics; priority; rate]`.
    fn read_wheel(&mut self, cx: &Ctx) -> Option<[u8; 3]> {
        self.ask(cx, self.feats.wheel, 1, &[], 3).ok()?.map(|p| [p[0], p[1], p[2]])
    }

    /// getHapticConfig: `[bit 0 on, bit 1 power save; level]`.
    fn read_haptic(&mut self, cx: &Ctx) -> Option<[u8; 2]> {
        self.ask(cx, self.feats.haptic, 1, &[], 2).ok()?.map(|p| [p[0], p[1]])
    }

    /// The extras this mouse has. A value that could not be read, or that is none of the choices, is left out: the
    /// window shows "?" and nothing is written for it until the user picks one.
    fn read_extras(&mut self, cx: &Ctx, lod: u8) -> BTreeMap<String, u16> {
        let (ft, can) = (self.feats, self.can.unwrap_or_default());
        let mut got: Vec<(&str, u16)> = vec![(X_LOD, lod as u16)];
        if can.smart {
            if let Some([mode, auto, force]) = self.read_smart(cx) {
                got.extend([(X_MODE, mode as u16), (X_SMART, auto as u16), (X_FORCE, force as u16)]);
            }
        }
        if can.snap {
            if let Ok(Some(p)) = self.ask(cx, ft.snap, 0, &[], 1) {
                got.push((X_SNAP, p[0] as u16));
            }
        }
        if can.host_mode {
            if let Ok(Some(p)) = self.ask(cx, ft.profiles, 2, &[], 1) {
                got.push((X_PROFILE, p[0] as u16));
            }
        }
        if can.haptic {
            if let Some([flags, level]) = self.read_haptic(cx) {
                got.extend([(X_HAPTIC, (flags & 1) as u16), (X_HAPTIC_LEVEL, level as u16)]);
            }
        }
        listed(self.caps(), &got)
    }

    /// getCtrlIdReporting of one of `KEYS`; the echoed control id must be the one asked for.
    fn read_key(&mut self, cx: &Ctx, cid: u16) -> Option<Vec<u8>> {
        let p = self.ask(cx, self.feats.keys, 2, &cid.to_be_bytes(), 6).ok()??;
        (p[..2] == cid.to_be_bytes()).then(|| p[..6].to_vec())
    }

    /// The mouse's buttons as window codes; what cannot be read is "?" and stays as it is.
    fn read_buttons(&mut self, cx: &Ctx) -> [Button; 8] {
        let mut out = DEFAULT_BUTTONS;
        for (slot, cid) in KEYS {
            if self.caps().onboard.remappable.contains(&slot) {
                out[slot] = self.read_key(cx, cid).map_or(UNREADABLE, |p| key_code(&p));
            }
        }
        out
    }

    /// Keeps what the buttons did before this app's first change to them (one file per different state).
    fn backup(&mut self, cx: &Ctx) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let dir = CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let mut keys = serde_json::Map::new();
        for (slot, cid) in KEYS {
            if self.caps().onboard.remappable.contains(&slot) {
                let p = self.read_key(cx, cid).ok_or_else(|| fail("baca tombol gagal".into()))?;
                keys.insert(cid.to_string(), p.iter().map(|b| format!("{b:02X}")).collect::<String>().into());
            }
        }
        let keys = serde_json::Value::from(keys);
        let model = serde_json::Value::from(cx.state().firmware.map(|f| f.model).unwrap_or_default());
        let same = |p: std::path::PathBuf| {
            let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            old.is_some_and(|o| o["keys"] == keys && o["model"] == model)
        };
        let name = "logitech-tombol-";
        let mut had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        if !had.any(|e| e.file_name().to_string_lossy().starts_with(name) && same(e.path())) {
            let now = crate::history::now();
            let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
            let file = serde_json::json!({ "mouse": CAPS.id, "model": model, "time": now, "keys": keys });
            std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))?;
        }
        self.saved = true;
        Ok(())
    }

    /// Write what differs. `want` holds only the extras to change (see `extra_changes`).
    fn write_settings(&mut self, cx: &Ctx, new: &Settings, cur: &Settings, want: &[(&'static str, u8)]) -> Result<(), String> {
        let ft = self.feats;
        let get = |k: &str| want.iter().find(|(x, _)| *x == k).map(|(_, v)| *v);
        // host mode first (DPI, LOD and rate are refused in onboard mode), onboard mode last
        let mode = get(X_PROFILE);
        if mode == Some(MODE_HOST) {
            self.call(cx, ft.profiles, 1, &[MODE_HOST]).map_err(|e| Self::err_text(e, "ganti mode profil"))?;
        }
        if new.dpi[0] != cur.dpi[0] || get(X_LOD).is_some() {
            let (dpi, lod) = self.read_dpi(cx).ok_or("baca DPI gagal")?;
            let dpi = if new.dpi[0] != cur.dpi[0] { new.dpi[0] } else { dpi };
            let [hi, lo] = dpi.to_be_bytes();
            if ft.dpi != 0 {
                let [yh, yl] = if self.dpi_y { [hi, lo] } else { [0, 0] };
                let lod = get(X_LOD).unwrap_or(lod);
                self.call(cx, ft.dpi, 6, &[0, hi, lo, yh, yl, lod]).map_err(|e| Self::err_text(e, "tulis DPI"))?;
            } else if ft.dpi_old_version < 2 {
                self.call(cx, ft.dpi_old, 3, &[0, hi, lo]).map_err(|e| Self::err_text(e, "tulis DPI"))?;
            } else {
                return Err("tulis DPI: versi fitur 0x2201 mouse ini belum didukung".into());
            }
        }
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
            if ft.rate_ext != 0 {
                self.call(cx, ft.rate_ext, 3, &[new.rate_idx - 1]).map_err(|e| Self::err_text(e, "tulis polling"))?;
            } else {
                let ms = rate_ms(new.rate_idx).ok_or("polling rate itu tidak didukung")?;
                self.call(cx, ft.rate, 2, &[ms]).map_err(|e| Self::err_text(e, "tulis polling"))?;
            }
        }
        if new.scroll_reversed != cur.scroll_reversed {
            let w = wheel_write(self.read_wheel(cx).ok_or("baca arah scroll gagal")?, new.scroll_reversed);
            self.call(cx, ft.wheel, 2, &w).map_err(|e| Self::err_text(e, "tulis arah scroll"))?;
        }
        if [X_MODE, X_SMART, X_FORCE].iter().any(|k| get(k).is_some()) {
            let [m, a, f] = self.read_smart(cx).ok_or("baca SmartShift gagal")?;
            let p = [get(X_MODE).unwrap_or(m), get(X_SMART).unwrap_or(a), get(X_FORCE).unwrap_or(f)];
            let (fi, func, n) = if ft.smart_force != 0 { (ft.smart_force, 2, 3) } else { (ft.smart, 1, 2) };
            self.call(cx, fi, func, &p[..n]).map_err(|e| Self::err_text(e, "tulis SmartShift"))?;
        }
        if let Some(on) = get(X_SNAP) {
            self.call(cx, ft.snap, 1, &[on]).map_err(|e| Self::err_text(e, "tulis angle snapping"))?;
        }
        if get(X_HAPTIC).is_some() || get(X_HAPTIC_LEVEL).is_some() {
            let [flags, level] = self.read_haptic(cx).ok_or("baca getaran gagal")?;
            let p = [flags & 2 | get(X_HAPTIC).unwrap_or(flags & 1), get(X_HAPTIC_LEVEL).unwrap_or(level)];
            self.call(cx, ft.haptic, 2, &p).map_err(|e| Self::err_text(e, "tulis getaran"))?;
        }
        if mode == Some(MODE_ONBOARD) {
            self.call(cx, ft.profiles, 1, &[MODE_ONBOARD]).map_err(|e| Self::err_text(e, "ganti mode profil"))?;
        }
        Ok(())
    }

    /// The settings as the mouse has them now, or why they cannot be read.
    fn read_now(&mut self, cx: &Ctx) -> Result<Settings, String> {
        self.no_reply = false;
        match self.read_settings(cx) {
            Some(s) => Ok(s),
            None if self.no_reply => Err(format!("baca setting: {ASLEEP_MSG}; tidak ada yang ditulis")),
            None => Err("baca setting: DPI mouse ini belum bisa dibaca".into()),
        }
    }

    /// `f` as a full read: it stops at the first silence (see `silent`). Returns whether the mouse went silent.
    fn full<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> (T, bool) {
        (self.no_reply, self.full_read, self.silent) = (false, true, false);
        let r = f(self);
        let asleep = self.silent;
        (self.full_read, self.silent) = (false, false);
        self.slept = asleep;
        (r, asleep)
    }

    /// Settings and buttons again after the mouse was gone: State shows what it has now, nothing is written. Falling
    /// asleep again keeps State as it was; a mouse that refuses is not asked again until the next wake.
    fn reread(&mut self, cx: &Ctx) {
        let ((set, buttons), asleep) = self.full(|d| {
            let set = d.read_settings(cx);
            let buttons = set.is_some().then(|| d.read_buttons(cx));
            (set, buttons)
        });
        if asleep {
            return cx.update(|s| s.responding = false);
        }
        if set.is_none() {
            return;
        }
        self.publish_limits(cx);
        let st = cx.state();
        let was_asleep = st.error.as_deref() == Some(ASLEEP_MSG);
        if st.settings != set || st.buttons != buttons || was_asleep {
            let show = |s: &mut crate::device::State| {
                (s.settings, s.buttons) = (set, buttons);
                if was_asleep {
                    s.error = None;
                }
            };
            cx.update_event(show, Event::Reread);
        }
    }

    fn read_settings(&mut self, cx: &Ctx) -> Option<Settings> {
        self.read_dpi_caps(cx);
        let (dpi, lod) = self.read_dpi(cx)?;
        self.read_can(cx);
        let (rate_idx, rates) = self.read_rate(cx);
        let mut d = [0u16; crate::protocol::STAGES];
        d[0] = dpi;
        let can = self.can.unwrap_or_default();
        let wheel = if can.invert { self.read_wheel(cx) } else { None };
        let extras = self.read_extras(cx, lod);
        if self.silent {
            return None; // fell asleep halfway: what is missing is not "off" or "none"
        }
        self.rates = rates;
        // `Settings` cannot say "unknown": a direction that was not read is taken out of the caps until it is
        self.caps = Some(caps_for(Can { invert: wheel.is_some(), ..can }));
        self.publish_caps(cx);
        self.scroll = wheel.map_or(self.scroll, |w| w[0] & WHEEL_INVERT != 0);
        let scroll_reversed = self.scroll;
        Some(Settings { rate_idx, dpi_count: 1, active_stage: 1, dpi: d, scroll_reversed, debounce_ms: 0, extras })
    }

    /// Notifications: battery / DPI / report-rate events of our mouse, receiver connect (0x41) and disconnect (0x40).
    fn on_input(&mut self, cx: &Ctx, r: &[u8]) {
        if r.len() < SHORT_LEN || r[1] != self.ix {
            return;
        }
        if r[0] == SHORT && (r[2] == 0x40 || r[2] == 0x41) {
            // 0x41 r1 bit 6 = link not established (out of range / asleep)
            let up = r[2] == 0x41 && r[4] & 0x40 == 0;
            self.slept = true; // also when the link is up again before anything noticed it was gone
            if up != cx.state().responding {
                cx.update(|s| s.responding = up);
            }
            return;
        }
        if r[3] & 0x0F != 0 {
            return; // a reply to some software, not an event
        }
        let fi = r[2];
        if self.feats.is(fi, F_BATTERY_UNIFIED) && self.feats.battery == 0 {
            // 0x1004 battery event: its payload layout is not proven, so it only triggers a proven GetStatus read
            self.battery_event = true;
            return;
        }
        if r[3] >> 4 != 0 {
            return; // only event 0 of the other features is used
        }
        if self.feats.is(fi, F_BATTERY) {
            let b = with_cable(parse_battery(&r[4..]), self.receiver.is_none());
            cx.update(|s| {
                s.battery = Some(b);
                s.responding = true;
            });
        } else if self.feats.is(fi, F_DPI) && r.len() >= 7 && r[4] == 0 {
            let dpi = u16::from_be_bytes([r[5], r[6]]);
            cx.update_event(
                |s| {
                    if let Some(st) = s.settings.as_mut() {
                        st.dpi[0] = dpi;
                    }
                    s.responding = true;
                },
                Event::DpiButton(1),
            );
        } else if self.feats.is(fi, F_RATE_EXT) && r.len() >= 6 && r[4] == self.conn_type() && r[5] <= 6 {
            let idx = if r[5] <= MAX_RATE_CODE { r[5] + 1 } else { 0 };
            cx.update(|s| {
                if let Some(st) = s.settings.as_mut() {
                    st.rate_idx = idx;
                }
            });
        }
    }

    /// Puts the rates / DPI ranges read from this mouse in State.limits (only when they changed).
    fn publish_limits(&self, cx: &Ctx) {
        let l = limits_of(&self.rates, &self.dpi_ranges);
        if cx.state().limits.as_ref() != Some(&l) {
            cx.update(|s| s.limits = Some(l));
        }
    }

    /// connect() found a Logitech device but no mouse: say why in State.error. If this driver's mouse was the one
    /// shown (receiver still in, mouse asleep), stay "connected, not responding" (`Failed`) instead of a false
    /// "Mouse terputus"; otherwise `Absent`, so the worker and the other drivers carry on as before.
    fn missed(&self, cx: &Ctx, m: Miss, cable: bool) -> Connect {
        let st = cx.state();
        let ours = keep_connected(st.connected, st.caps.as_ref().map(|c| c.id));
        let text = miss_text(m, cable);
        if st.error.as_deref() != Some(text.as_str()) || (ours && st.responding) {
            cx.update(|s| {
                s.error = Some(text);
                if ours {
                    s.responding = false;
                }
            });
        }
        if ours { Connect::Failed } else { Connect::Absent }
    }

    fn err_text(e: XErr, what: &str) -> String {
        match e {
            XErr::NoReply => format!("{what}: mouse tidak merespon (sleep / jauh dari receiver?)"),
            XErr::Hidpp(5) => format!("{what}: ditolak mouse (mode onboard aktif? pilih Mode profil \"Dari PC\" dulu)"),
            XErr::Hidpp(c) => format!("{what}: mouse menolak (kode HID++ {c})"),
            XErr::Refused => format!("{what}: perintah tidak ada di whitelist"),
            XErr::Io(m) => format!("{what}: {m}"),
        }
    }

    fn validate(&self, new: &Settings, cur: &Settings) -> Result<(), String> {
        if new.dpi_count != 1 || new.active_stage != 1 {
            return Err("mouse Logitech hanya punya 1 DPI aktif".into());
        }
        if new.dpi[0] != cur.dpi[0] && !dpi_ok(&self.dpi_ranges, new.dpi[0]) {
            return Err(format!("DPI {} tidak didukung mouse ini", new.dpi[0]));
        }
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx && !self.rates.contains(&new.rate_idx) {
            return Err("polling rate itu tidak didukung koneksi ini".into());
        }
        if new.scroll_reversed != cur.scroll_reversed && !self.caps().scroll_reverse {
            let unread = self.can.is_some_and(|c| c.invert);
            return Err(if unread { "arah scroll tidak terbaca dari mouse; tidak ada yang ditulis" } else { "setting itu belum didukung untuk Logitech" }.into());
        }
        if new.debounce_ms != cur.debounce_ms {
            return Err("setting itu belum didukung untuk Logitech".into());
        }
        Ok(())
    }
}

/// A miss keeps the "connected" state only when the Logitech mouse is the one State shows as connected.
pub fn keep_connected(connected: bool, caps_id: Option<&str>) -> bool {
    connected && caps_id == Some(CAPS.id)
}

/// read_all's error line: None when the settings were read; a mouse that sent no answer at all is asleep, not
/// missing a feature.
pub fn read_error(ok: bool, asleep: bool, has_dpi: bool) -> Option<String> {
    match (ok, asleep, has_dpi) {
        (true, _, _) => None,
        (false, true, _) => Some(ASLEEP_MSG.into()),
        (false, false, false) => Some("DPI mouse ini belum bisa dibaca (butuh fitur HID++ 0x2201 / 0x2202)".into()),
        (false, false, true) => Some("DPI mouse ini belum bisa dibaca (mouse menolak permintaannya)".into()),
    }
}

/// Read everything already waiting on `dev` into `out`.
fn drain(dev: &mut hid::Device, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
    let mut buf = [0u8; 65];
    loop {
        match dev.read_timeout(&mut buf, 0)? {
            0 => return Ok(()),
            n => out.push(buf[..n].to_vec()),
        }
    }
}

impl Driver for Logitech {
    fn caps(&self) -> &'static Caps {
        self.caps.unwrap_or(&CAPS)
    }

    /// Cable first, then receivers. Behind a receiver, device indexes 1..6 are pinged (Logitech's own tool does the
    /// same); the first HID++ 2.0 device that says it is a mouse is used. A receiver whose mouse sleeps is pinged
    /// again after QUIET_RETRY; meanwhile State.error says why (see `missed`).
    fn connect(&mut self, cx: &Ctx) -> Connect {
        if self.quiet_until.is_some_and(|t| Instant::now() < t) {
            return match self.miss {
                Some((m, cable)) => self.missed(cx, m, cable),
                None => Connect::Absent,
            };
        }
        let (found, known) = scan();
        if found.is_empty() {
            self.miss = None;
            return if known { self.missed(cx, Miss::NoInterface, false) } else { Connect::Absent };
        }
        self.wired_tried = found.iter().filter(|f| f.receiver.is_none()).map(|f| f.pid).collect();
        // the most telling reason over every device tried (a sleeping mouse beats a keyboard-only receiver)
        let mut miss: Option<(Miss, bool)> = None;
        let mut note = |m: Miss, cable: bool| {
            if miss.is_none_or(|(old, _)| m > old) {
                miss = Some((m, cable));
            }
        };
        for f in found {
            let open = |p: &Option<String>| p.as_deref().and_then(|p| hid::Device::open(p).ok());
            self.short = open(&f.short);
            self.long = open(&f.long);
            if !self.open() {
                note(Miss::OpenFailed, f.receiver.is_none());
                continue;
            }
            let mut answered = false;
            self.pid = f.pid;
            self.receiver = f.receiver;
            self.dpi_ranges.clear();
            self.rates.clear();
            (self.can, self.caps, self.saved) = (None, None, false);
            (self.scroll, self.fresh) = (false, None);
            let indexes: Vec<u8> = if f.receiver.is_some() { (1..=6).collect() } else { vec![WIRED_IX] };
            for ix in indexes {
                self.ix = ix;
                self.feats = Feats::default();
                let proto = self.ping(cx);
                answered |= proto.is_some();
                if proto.is_some_and(|p| p >= 2) && self.probe(cx) {
                    self.quiet_until = None;
                    self.miss = None;
                    let mode = f.receiver.unwrap_or(MODE_CABLE);
                    // a mouse on its cable without 0x1000 / 0x1004 has no battery reading at all
                    let no_battery = f.receiver.is_none() && self.feats.battery == 0 && self.feats.battery_unified == 0;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = f.receiver.is_none();
                        s.mode = Some(mode.into());
                        s.error = None;
                        s.battery_none = no_battery;
                    });
                    return Connect::Ok;
                }
                if !self.open() {
                    break; // I/O error: device gone
                }
            }
            note(if answered { Miss::NotAMouse } else { Miss::Asleep }, f.receiver.is_none());
            self.release();
        }
        self.quiet_until = Some(Instant::now() + QUIET_RETRY);
        self.miss = miss;
        match miss {
            Some((m, cable)) => self.missed(cx, m, cable),
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.open()
    }

    fn release(&mut self) {
        self.short = None;
        self.long = None;
        self.feats = Feats::default();
    }

    /// Our PID left, or (while on the receiver) the USB cable of a Logitech mouse came in: reconnect, cable first, so
    /// the wired path and the charging flag follow. A cable already tried at connect does not count again until it is
    /// pulled out, and one whose HID++ collections Windows has not added yet counts once they are there.
    fn plug_changed(&mut self) -> bool {
        let plugged = hid::pids_of(VID);
        if !plugged.contains(&self.pid) {
            return true;
        }
        self.wired_tried.retain(|p| plugged.contains(p));
        self.receiver.is_some() && new_cables(&plugged, &self.wired_tried).into_iter().any(has_collections)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let woke = self.slept && cx.state().settings.is_some();
        let ((name, bat, set, buttons), asleep) = self.full(|d| {
            let name = d.read_name(cx);
            let bat = d.read_battery(cx);
            let set = d.read_settings(cx);
            // without remapping this is the stock layout, as for every other mouse like that
            let buttons = set.is_some().then(|| d.read_buttons(cx));
            (name, bat, set, buttons)
        });
        // fell asleep before the end: State keeps what it had, all of it is read again when the mouse wakes
        let set = set.filter(|_| !asleep);
        let max_dpi = self.dpi_ranges.iter().map(|r| r.hi).max().unwrap_or(CAPS.dpi_max);
        if set.is_some() {
            self.publish_limits(cx);
        }
        let receiver = self.receiver.unwrap_or("").to_string();
        let ok = set.is_some();
        let has_dpi = self.feats.dpi != 0 || self.feats.dpi_old != 0;
        let show = |s: &mut crate::device::State| {
            if let Some(n) = name {
                s.firmware = Some(Firmware { name: n.clone(), receiver, mouse: String::new(), model: n, max_dpi });
            }
            if bat.is_some() {
                s.battery = bat;
            }
            if set.is_some() {
                s.settings = set;
                s.buttons = buttons;
            }
            s.responding = ok || (s.responding && !asleep);
            s.error = read_error(ok, asleep, has_dpi);
        };
        // after a wake nobody changed anything just now: no popup for what differs
        cx.update_event(show, if woke { Event::Reread } else { Event::Changed });
    }

    /// 0x1000 or 0x1004 battery; mice with neither only get a ping, so a waking mouse is still noticed.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let (fi, func, unified) = match (self.feats.battery, self.feats.battery_unified) {
            (0, 0) => {
                let up = self.ping(cx).is_some();
                if up != cx.state().responding {
                    cx.update(|s| s.responding = up);
                }
                if up && self.slept && !self.full_read && cx.state().settings.is_some() {
                    self.reread(cx);
                }
                return None;
            }
            (0, u) => (u, 1, true),
            (b, _) => (b, 0, false),
        };
        let cable = self.receiver.is_none();
        match self.call(cx, fi, func, &[]) {
            Ok(r) => {
                self.battery_event = false;
                let b = if unified { parse_unified_battery(&r[4..]) } else { parse_battery(&r[4..]) };
                Some(with_cable(b, cable))
            }
            Err(_) => {
                if cx.state().responding {
                    cx.update(|s| s.responding = false);
                }
                None
            }
        }
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut inputs = Vec::new();
        let failed = [self.short.as_mut(), self.long.as_mut()].into_iter().flatten().find_map(|dev| drain(dev, &mut inputs).err());
        if let Some(e) = failed {
            self.release();
            cx.update(|s| {
                s.connected = false;
                s.responding = false;
                s.error = Some(format!("koneksi terputus: {e}"));
            });
            return;
        }
        for r in inputs {
            self.on_input(cx, &r);
        }
        // a 0x1004 battery event: read the status again through the proven GetStatus
        if self.battery_event && self.open() {
            if let Some(b) = self.read_battery(cx) {
                cx.update(|s| {
                    s.battery = Some(b);
                    s.responding = true;
                });
            }
            self.battery_event = false;
        }
    }

    /// Before a change from the window or the tray: what the mouse has now, shown and then used as the start of the
    /// change. Nothing is written when it cannot be read.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.fresh = None;
        let now = self.read_now(cx)?;
        self.publish_limits(cx);
        if cx.state().settings.as_ref() != Some(&now) {
            let s = now.clone();
            cx.update_event(|st| st.settings = Some(s), Event::Reread);
        }
        self.fresh = Some((Instant::now(), now.clone()));
        Ok(Some(now))
    }

    /// Battery tick while the mouse answers: after a sleep or a lost link the settings are read again, once.
    fn refresh_model(&mut self, cx: &Ctx) {
        if self.slept {
            self.reread(cx);
        }
    }

    /// Host-mode DPI (0x2202 setSensorDpiParameters, else 0x2201 SetSensorDPI), report rate (0x8061 / 0x8060
    /// setReportRate), wheel direction and the extras, then read back. State always ends up with what the mouse has.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        // right after fresh_settings: `new` was built on that reading, so compare with that same one. A second read could
        // differ (DPI button, a direction that is readable again) and would make untouched fields look changed.
        let fresh = self.fresh.take().filter(|(at, _)| at.elapsed() < FRESH).map(|(_, s)| s);
        let cur = match fresh {
            Some(s) => s,
            None => self.read_now(cx)?,
        };
        self.validate(&new, &cur)?;
        let want = extra_changes(self.caps(), &new, &cur)?;
        let wrote = self.write_settings(cx, &new, &cur, &want);
        let Some(after) = self.read_settings(cx) else { return wrote.and(Err("read-back gagal".into())) };
        self.publish_limits(cx);
        cx.update(|s| {
            s.settings = Some(after.clone());
            s.responding = true;
            s.error = None;
        });
        wrote?;
        // back in onboard mode the profile's own DPI, LOD and rate count, not the ones just written
        let onboard = want.contains(&(X_PROFILE, MODE_ONBOARD));
        let host_differs = (new.dpi[0] != cur.dpi[0] && after.dpi[0] != new.dpi[0])
            || (new.rate_idx != KEEP && new.rate_idx != cur.rate_idx && after.rate_idx != new.rate_idx);
        let differs = |(k, v): &(&str, u8)| !(onboard && *k == X_LOD) && after.extras.get(*k) != Some(&(*v as u16));
        let wheel_unread = !self.caps().scroll_reverse;
        let wheel_differs = new.scroll_reversed != cur.scroll_reversed && (wheel_unread || after.scroll_reversed != new.scroll_reversed);
        if (host_differs && !onboard) || wheel_differs || want.iter().any(differs) {
            return Err("read-back tidak cocok dengan yang ditulis".into());
        }
        Ok(())
    }

    /// Native remap (0x1B04) with the frame Options+ uses: what the buttons did is kept in a file first, and put back
    /// when a write or the read-back fails.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        self.no_reply = false;
        self.read_can(cx);
        self.publish_caps(cx);
        if !self.caps().buttons {
            return Err("Mouse ini belum mendukung atur tombol.".into());
        }
        let cur = self.read_buttons(cx);
        if self.no_reply {
            return Err(format!("baca tombol: {ASLEEP_MSG}; tidak ada yang ditulis"));
        }
        let plan = key_plan(&self.ctls, self.can.unwrap_or_default().keys, &new, &cur, cx.state().buttons.as_ref())?;
        if !plan.is_empty() {
            self.backup(cx)?;
        }
        let fi = self.feats.keys;
        let write = |d: &mut Self, w: &KeyWrite, to: u16| d.call(cx, fi, 3, &key_write(&w.ctl, to)).map(|_| ());
        let mut r = plan.iter().try_for_each(|w| write(self, w, w.to)).map_err(|e| Self::err_text(e, "tulis tombol"));
        let mut after = self.read_buttons(cx);
        if r.is_ok() && plan.iter().any(|w| after[w.slot] != new[w.slot]) {
            r = Err("read-back tidak cocok dengan yang ditulis".into());
        }
        if r.is_err() {
            for w in &plan {
                let _ = write(self, w, w.from);
            }
            after = self.read_buttons(cx);
        }
        cx.update(|s| s.buttons = Some(after));
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    /// Frames from Logitech's own transaction log on a C52B receiver (HID++ 2.0 draft 2012-06-04, last pages).
    #[test]
    fn frames_match_logitech_log() {
        // ping device 2 with sw id 0: "10 02 00 10 00 00 AA"
        assert_eq!(req(false, 0x02, 0, 1, 0, &[0, 0, 0xAA]), hex("10 02 00 10 00 00 AA"));
        // GetProtocolVersion, sw id E: "10 02 00 1E 00 00 AA" -> "11 02 00 1E 02 00 AA 00.."
        let q = req(false, 0x02, 0, 1, 0xE, &[0, 0, 0xAA]);
        assert_eq!(q, hex("10 02 00 1E 00 00 AA"));
        let r = hex("11 02 00 1E 02 00 AA 00 00 00 00 00 00 00 00 00 00 00 00 00");
        assert_eq!(match_reply(&q, &r), Some(Reply::Ok(r.clone())));
        // GetFeature(0x0003), sw id E: "10 02 00 0E 00 03 00" -> "11 02 00 0E 03 00 .."
        let q = req(false, 0x02, 0, 0, 0xE, &[0x00, 0x03]);
        assert_eq!(q, hex("10 02 00 0E 00 03 00"));
        assert!(matches!(match_reply(&q, &hex("11 02 00 0E 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00")), Some(Reply::Ok(_))));
        // empty slot: "10 01 8F 00 10 09 00" answers the ping to device 1 with error 9
        let q = req(false, 0x01, 0, 1, 0, &[0, 0, 0xAA]);
        assert_eq!(match_reply(&q, &hex("10 01 8F 00 10 09 00")), Some(Reply::Err(9)));
        // another device's answer is not ours
        assert_eq!(match_reply(&q, &hex("10 03 8F 00 10 09 00")), None);
    }

    fn feats() -> Feats {
        Feats { name: 2, battery: 3, dpi: 4, rate: 0, rate_ext: 5, ..Default::default() }
    }

    /// Layouts read from the official Logi Options+ agent (logioptionsplus_agent.exe, devio::Feature2201AdjustableDPI
    /// and devio::Feature1004UnifiedBattery: function index in edx, parameter / reply bytes as the code builds and
    /// reads them; see docs/logitech-protocol.md for the addresses).
    #[test]
    fn options_plus_frames() {
        let ft = Feats { dpi_old: 7, battery_unified: 8, ..Default::default() };
        // 0x2201 GetSensorDPIList(0) = fn 1, GetSensorDPI(0) = fn 2, SetSensorDPI(0, 1600) = fn 3 [0, 06, 40]
        let list = req(false, 1, 7, 1, SWID, &[0]);
        let get = req(false, 1, 7, 2, SWID, &[0]);
        let set = req(false, 1, 7, 3, SWID, &[0, 0x06, 0x40]);
        assert_eq!(list, hex("10 01 07 1A 00 00 00"));
        assert_eq!(get, hex("10 01 07 2A 00 00 00"));
        assert_eq!(set, hex("10 01 07 3A 00 06 40"));
        assert!(allowed(&list, &ft) && allowed(&get, &ft) && allowed(&set, &ft));
        // the 3-byte SetSensorDPI is only what Options+ sends below feature version 2; sensor 1, dpi 0 never
        assert!(!allowed(&set, &Feats { dpi_old_version: 2, ..ft }));
        assert!(!allowed(&req(false, 1, 7, 2, SWID, &[1]), &ft));
        assert!(!allowed(&req(false, 1, 7, 3, SWID, &[0, 0, 0]), &ft));
        assert!(!allowed(&req(false, 1, 7, 0, SWID, &[]), &ft));
        assert!(!allowed(&req(true, 1, 7, 3, SWID, &[0, 0x06, 0x40, 1]), &ft)); // the 4-byte (dpiLevel) form
        // GetSensorDPI reply: [sensor, dpi MSB, dpi LSB, default MSB, default LSB]
        let r = hex("11 01 07 2A 00 06 40 03 20 00 00 00 00 00 00 00 00 00 00 00");
        assert_eq!(match_reply(&get, &r), Some(Reply::Ok(r.clone())));
        assert_eq!(u16::from_be_bytes([r[5], r[6]]), 1600);
        // GetSensorDPIList payload: sensor echo, 200, step 0xE032 (50), 4000, end
        let ranges = parse_dpi_list_2201(&hex("00 00 C8 E0 32 0F A0 00 00 00 00 00 00 00 00 00")).unwrap();
        assert_eq!(ranges.last(), Some(&DpiRange { lo: 200, hi: 4000, step: 50 }));
        assert!(dpi_ok(&ranges, 1600) && !dpi_ok(&ranges, 1625) && !dpi_ok(&ranges, 4050));
        // a list that fills the payload without a 0x0000 also ends there; a wrong sensor echo is refused
        assert!(parse_dpi_list_2201(&hex("00 01 90 03 20 06 40 0C 80 19 00 32 00 64 00 7D")).is_some());
        assert_eq!(parse_dpi_list_2201(&hex("01 00 C8 00 00")), None);
        // 0x1004 GetStatus = fn 1, no parameters; reply [soc %, level bits, charging status, external power, ..]
        let st = req(false, 1, 8, 1, SWID, &[]);
        assert_eq!(st, hex("10 01 08 1A 00 00 00"));
        assert!(allowed(&st, &ft));
        assert!(!allowed(&req(false, 1, 8, 0, SWID, &[]), &ft)); // capabilities: not needed
        assert!(!allowed(&req(false, 1, 8, 2, SWID, &[]), &ft));
        assert_eq!(parse_unified_battery(&[73, 0x04, 0, 0]), Battery { percent: Some(73), charging: false });
        assert_eq!(parse_unified_battery(&[0, 0x02, 0, 0]), Battery { percent: None, charging: false });
    }

    #[test]
    fn whitelist() {
        let ft = feats();
        let ok = |f: Vec<u8>| allowed(&f, &ft);
        // IRoot: our features only, ping with any data
        assert!(ok(req(false, 1, 0, 0, SWID, &F_DPI.to_be_bytes())));
        assert!(!ok(req(false, 1, 0, 0, SWID, &0x00D0u16.to_be_bytes()))); // DFU: never
        assert!(!ok(req(false, 1, 0, 0, SWID, &0x1814u16.to_be_bytes()))); // host switching: never
        assert!(ok(req(false, 1, 0, 1, SWID, &[0, 0, 0x5A])));
        assert!(!ok(req(false, 1, 0, 2, SWID, &[])));
        // other software id, device index 0 / 7, wrong length
        assert!(!ok(req(false, 1, 0, 1, 0x0E, &[0, 0, 1])));
        assert!(!ok(req(false, 0, 0, 1, SWID, &[0, 0, 1])));
        assert!(!ok(req(false, 7, 0, 1, SWID, &[0, 0, 1])));
        assert!(!ok(hex("10 01 00 1A 00 00")));
        // name / battery reads
        assert!(ok(req(false, 1, 2, 1, SWID, &[16])));
        assert!(!ok(req(false, 1, 2, 3, SWID, &[])));
        assert!(ok(req(false, 1, 3, 0, SWID, &[])));
        assert!(!ok(req(false, 1, 3, 1, SWID, &[])));
        // DPI: reads of sensor 0, set with sane values only, nothing else (calibration, LED)
        assert!(ok(req(false, 1, 4, 5, SWID, &[0])));
        assert!(!ok(req(false, 1, 4, 5, SWID, &[1])));
        assert!(ok(req(false, 1, 4, 2, SWID, &[0, 0, 1])));
        assert!(ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0, 0, 2])));
        assert!(ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0x06, 0x40, 0])));
        assert!(!ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0x03, 0x20, 0])));
        assert!(!ok(req(true, 1, 4, 6, SWID, &[0, 0, 0, 0, 0, 0])));
        assert!(!ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0, 0, 4])));
        assert!(!ok(req(true, 1, 4, 9, SWID, &[0, 0, 0])));
        // 0x8061: set codes 0..6 only; 0x8060 absent here so its index is unknown
        assert!(ok(req(false, 1, 5, 3, SWID, &[3])));
        assert!(!ok(req(false, 1, 5, 3, SWID, &[7])));
        assert!(ok(req(false, 1, 5, 2, SWID, &[1])));
        assert!(!ok(req(false, 1, 6, 0, SWID, &[])));
        let ft2 = Feats { rate: 6, ..ft };
        assert!(allowed(&req(false, 1, 6, 2, SWID, &[1]), &ft2));
        assert!(!allowed(&req(false, 1, 6, 2, SWID, &[3]), &ft2));
    }

    /// Byte layout of the official feature documents.
    #[test]
    fn documented_layouts() {
        // 0x2202 setSensorDpiParameters(sensor 0, 1600, Y 0, lod 2): 0 | 06 40 | 00 00 | 02, long because 6 params
        let f = req(false, 0xFF, 4, 6, SWID, &[0, 0x06, 0x40, 0, 0, 2]);
        assert_eq!(f, hex("11 FF 04 6A 00 06 40 00 00 02 00 00 00 00 00 00 00 00 00 00"));
        // 0x8061 setReportRate(3 = 1 kHz), 0x8060 SetReportRate(1 ms)
        assert_eq!(req(false, 1, 5, 3, SWID, &[3]), hex("10 01 05 3A 03 00 00"));
        assert_eq!(req(false, 1, 6, 2, SWID, &[1]), hex("10 01 06 2A 01 00 00"));
        // 0x8061 example "supports 2KHz and 1KHz, it returns 0x0018"
        assert_eq!(rates_from_ext_list(0x0018), vec![4, 5]);
        // 0x8060 bit0 = 1 ms ... bit7 = 8 ms
        assert_eq!(rates_from_ms_list(0b1000_1011), vec![1, 2, 3, 4]);
        assert_eq!(rate_idx_from_ms(8), 1);
        assert_eq!(rate_idx_from_ms(3), 0);
        // 0x1000: level %, next level, status (1 = recharging)
        assert_eq!(parse_battery(&[50, 30, 0]), Battery { percent: Some(50), charging: false });
        assert_eq!(parse_battery(&[0, 0, 1]), Battery { percent: None, charging: true });
    }

    /// The three examples of getSensorDpiRanges in the 0x2202 document.
    #[test]
    fn dpi_ranges_from_doc() {
        let pws = parse_dpi_ranges(&hex("01 90 03 20 04 B0 00 00")).unwrap();
        assert_eq!(pws.len(), 3);
        assert!(dpi_ok(&pws, 800) && !dpi_ok(&pws, 1000));
        let gaming = parse_dpi_ranges(&hex("00 64 E0 01 03 E8 E0 64 7D 00 00 00")).unwrap();
        assert_eq!(gaming, vec![
            DpiRange { lo: 100, hi: 100, step: 1 },
            DpiRange { lo: 100, hi: 1000, step: 1 },
            DpiRange { lo: 1000, hi: 32000, step: 100 },
        ]);
        assert!(dpi_ok(&gaming, 101) && dpi_ok(&gaming, 1600) && !dpi_ok(&gaming, 1650) && !dpi_ok(&gaming, 32100));
        // split over two answers: payload bytes 3..15 of request 0, then of request 1
        let r0 = hex("00 64 E0 01 00 C8 E0 02 01 F4 E0 05 03");
        let r1 = hex("E8 E0 0A 07 D0 E0 14 13 88 00 00 00 00");
        assert_eq!(parse_dpi_ranges(&r0), None);
        let all = parse_dpi_ranges(&[r0, r1].concat()).unwrap();
        assert_eq!(all.iter().map(|r| r.hi).max(), Some(5000));
        assert!(dpi_ok(&all, 1990) && !dpi_ok(&all, 1995));
    }

    /// State.limits accepts exactly what `validate` accepts: every DPI value of the ranges, nothing else.
    #[test]
    fn limits_match_validation() {
        let lists = [
            parse_dpi_ranges(&hex("01 90 03 20 04 B0 00 00")).unwrap(),
            parse_dpi_ranges(&hex("00 64 E0 01 03 E8 E0 64 7D 00 00 00")).unwrap(),
            parse_dpi_ranges(&hex("00 64 E0 01 00 C8 E0 02 01 F4 E0 05 03 E8 E0 0A 07 D0 E0 14 13 88 00 00")).unwrap(),
            parse_dpi_list_2201(&hex("00 00 C8 E0 32 0F A0 00 00")).unwrap(),
            // a range whose end is off its step: the last value is the last step
            vec![DpiRange { lo: 100, hi: 100, step: 1 }, DpiRange { lo: 100, hi: 1030, step: 50 }],
        ];
        for ranges in &lists {
            let ui = ui_ranges(ranges);
            for w in ui.windows(2) {
                assert!(w[0].max < w[1].min, "{ui:?} sorted, not overlapping");
            }
            for r in &ui {
                assert!(r.min <= r.max && (r.max - r.min) % r.step == 0);
            }
            for v in 0..=33000u16 {
                assert_eq!(ui.iter().any(|r| r.contains(v)), dpi_ok(ranges, v), "dpi {v} in {ranges:?}");
            }
        }
        let gaming = ui_ranges(&lists[1]);
        assert_eq!(gaming, vec![
            crate::driver::DpiRange { min: 100, max: 100, step: 1 },
            crate::driver::DpiRange { min: 101, max: 1000, step: 1 },
            crate::driver::DpiRange { min: 1100, max: 32000, step: 100 },
        ]);
        assert_eq!(ui_ranges(&lists[4]).last().unwrap().max, 1000);
        // boundaries refused by both
        assert!(!dpi_ok(&lists[1], 99) && !dpi_ok(&lists[1], 1050) && !dpi_ok(&lists[1], 32100));
        assert!(!dpi_ok(&lists[3], 150) && !dpi_ok(&lists[3], 4050));
    }

    #[test]
    fn limits_rates_in_hz() {
        // 0x8061 "2 kHz and 1 kHz"; 0x8060 125..1000; nothing read = no rate change possible
        let l = limits_of(&rates_from_ext_list(0x0018), &[]);
        assert_eq!(l.rates_hz, Some(vec![1000, 2000]));
        assert_eq!(l.dpi_ranges, None);
        assert_eq!(limits_of(&rates_from_ms_list(0b1000_1011), &[]).rates_hz, Some(vec![125, 250, 500, 1000]));
        assert_eq!(limits_of(&rates_from_ext_list(0x003F), &[]).rates_hz, Some(RATES_HZ.to_vec()));
        assert_eq!(limits_of(&[], &[]).rates_hz, Some(vec![]));
        // every Hz published is one of the caps' rates, at the index validate() takes
        for i in rates_from_ext_list(0x007F) {
            assert_eq!(CAPS.rates_hz[i as usize - 1], RATES_HZ[i as usize - 1]);
        }
        assert_eq!(CAPS.max_stages, 1);
    }

    fn set(dpi: u16, rate_idx: u8) -> Settings {
        let mut d = [0u16; crate::protocol::STAGES];
        d[0] = dpi;
        Settings { rate_idx, dpi_count: 1, active_stage: 1, dpi: d, scroll_reversed: false, debounce_ms: 0, extras: Default::default() }
    }

    fn cx() -> Ctx {
        use std::sync::{Arc, Mutex};
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_: &crate::device::State, _: Event| {}) }
    }

    /// rate_idx 0 (KEEP) leaves the rate alone: a DPI-only change is not refused, also with no rate list at all.
    #[test]
    fn rate_keep_on_apply() {
        let ranges = vec![DpiRange { lo: 100, hi: 25600, step: 50 }];
        let lg = Logitech { dpi_ranges: ranges.clone(), rates: vec![1, 2, 3, 4], ..Default::default() };
        assert!(lg.validate(&set(1600, KEEP), &set(800, 4)).is_ok());
        assert!(lg.validate(&set(1600, KEEP), &set(800, 0)).is_ok());
        let none = Logitech { dpi_ranges: ranges, rates: vec![], ..Default::default() };
        assert!(none.validate(&set(1600, KEEP), &set(800, 4)).is_ok());
        // an explicit rate is still checked against what the connection supports
        assert!(lg.validate(&set(800, 6), &set(800, 4)).is_err());
        assert!(none.validate(&set(800, 3), &set(800, 4)).is_err());
        assert!(lg.validate(&set(800, 3), &set(800, 4)).is_ok());
        // DPI still checked
        assert!(lg.validate(&set(1620, KEEP), &set(800, 4)).is_err());
    }

    /// 0x1004: percent decoded, its charging values are not (unproven); the cable makes it charging.
    #[test]
    fn unified_battery_charging_from_cable() {
        let b = parse_unified_battery(&[73, 0x04, 1, 1]);
        assert_eq!(b, Battery { percent: Some(73), charging: false });
        assert_eq!(with_cable(b.clone(), true), Battery { percent: Some(73), charging: true });
        assert_eq!(with_cable(b, false).charging, false);
        // 0x1000 keeps its own documented status, the cable only adds to it
        assert!(with_cable(parse_battery(&[50, 30, 1]), false).charging);
        assert!(with_cable(parse_battery(&[50, 30, 0]), true).charging);
    }

    /// A 0x1004 event (any function, software id 0) only flags a re-read; replies of other software are ignored.
    #[test]
    fn unified_battery_event_triggers_a_read() {
        let c = cx();
        let mut lg = Logitech { ix: 1, feats: Feats { battery_unified: 8, ..Default::default() }, ..Default::default() };
        lg.on_input(&c, &hex("11 01 08 00 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(lg.battery_event);
        lg.battery_event = false;
        lg.on_input(&c, &hex("11 01 08 1B 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(!lg.battery_event, "a reply to another program's request (swid B)");
        lg.on_input(&c, &hex("11 02 08 00 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(!lg.battery_event, "another device index");
        // with 0x1000 present, 0x1004 is not the battery in use
        let mut both = Logitech { ix: 1, feats: Feats { battery: 5, battery_unified: 8, ..Default::default() }, ..Default::default() };
        both.on_input(&c, &hex("11 01 08 00 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(!both.battery_event);
        // 0x1000 event on the cable: charging from the cable even when the status byte says discharging
        let mut wired = Logitech { ix: WIRED_IX, feats: Feats { battery: 5, ..Default::default() }, ..Default::default() };
        wired.on_input(&c, &hex("10 FF 05 00 3C 00 00"));
        assert_eq!(c.state().battery, Some(Battery { percent: Some(60), charging: true }));
    }

    /// Receiver present but nothing to use: a reason in State.error; "connected" is kept only for our own mouse.
    #[test]
    fn connect_miss_says_why() {
        assert_eq!(miss_text(Miss::Asleep, false), "receiver ada, mouse tidak menjawab (tidur?)");
        assert!(miss_text(Miss::Asleep, true).contains("tidak menjawab"));
        assert!(miss_text(Miss::NoInterface, false).contains("interface HID++"));
        assert!(miss_text(Miss::NotAMouse, false).contains("keyboard"));
        // the most telling reason wins over the others
        assert!(Miss::Asleep > Miss::NotAMouse && Miss::NotAMouse > Miss::OpenFailed && Miss::OpenFailed > Miss::NoInterface);
        assert!(keep_connected(true, Some("logitech")));
        assert!(!keep_connected(true, Some("spirit")));
        assert!(!keep_connected(false, Some("logitech")));
        assert!(!keep_connected(true, None));

        // ours and shown connected: Failed (stays connected, not responding, no "Mouse terputus"); reason set
        let c = cx();
        c.update(|s| {
            s.connected = true;
            s.responding = true;
            s.caps = Some(CAPS.clone());
        });
        let lg = Logitech::default();
        assert!(matches!(lg.missed(&c, Miss::Asleep, false), Connect::Failed));
        let st = c.state();
        assert!(st.connected && !st.responding);
        assert_eq!(st.error.as_deref(), Some("receiver ada, mouse tidak menjawab (tidur?)"));
        // nothing of ours shown: Absent, but still not silent
        let c = cx();
        assert!(matches!(lg.missed(&c, Miss::NotAMouse, false), Connect::Absent));
        assert!(c.state().error.is_some_and(|e| e.contains("keyboard")));
    }

    /// While on the receiver, a Logitech cable coming in is noticed; one already tried at connect is not (no loop).
    #[test]
    fn cable_coming_in_on_receiver() {
        assert_eq!(new_cables(&[0xC539, 0xC088], &[]), vec![0xC088]);
        assert!(new_cables(&[0xC539, 0xC088], &[0xC088]).is_empty());
        assert!(new_cables(&[0xC539, 0xC077], &[]).is_empty(), "not a known cable PID");
        assert!(new_cables(&[0xC539], &[]).is_empty());
    }

    /// A mouse that sends no answer reads as asleep, not as missing a DPI feature.
    #[test]
    fn no_answer_reads_as_asleep() {
        assert_eq!(read_error(true, false, true), None);
        assert_eq!(read_error(false, true, true).as_deref(), Some(ASLEEP_MSG));
        assert_eq!(read_error(false, true, false).as_deref(), Some(ASLEEP_MSG));
        assert!(read_error(false, false, false).is_some_and(|e| e.contains("0x2201")));
        assert!(read_error(false, false, true).is_some_and(|e| !e.contains("0x2201")));
    }

    const MX: Feats = Feats {
        name: 2, battery: 3, dpi: 4, rate: 0, rate_ext: 5, dpi_old: 0, dpi_old_version: 0, battery_unified: 0, keys: 6, smart: 7,
        smart_force: 8, wheel: 9, snap: 10, profiles: 11, haptic: 12,
    };

    /// Frames of the Options+ agent for the features added from it (addresses in docs/logitech-protocol.md).
    #[test]
    fn options_plus_feature_frames() {
        let ok = |f: &[u8]| allowed(f, &MX);
        let long = |fi: u8, func: u8, p: &[u8]| req(true, 1, fi, func, SWID, p);
        let short = |fi: u8, func: u8, p: &[u8]| req(false, 1, fi, func, SWID, p);
        // 0x2110 set [mode, auto-disengage]; 0x2111 the same plus force
        assert_eq!(short(7, 1, &[2, 0xFF]), hex("10 01 07 1A 02 FF 00"));
        assert_eq!(short(8, 2, &[2, 16, 50]), hex("10 01 08 2A 02 10 32"));
        for (m, a, good) in [(1, 4, true), (2, 50, true), (2, 255, true), (0, 50, false), (3, 50, false), (2, 0, false), (2, 3, false), (2, 51, false)] {
            assert_eq!(ok(&short(7, 1, &[m, a])), good, "{m} {a}");
            assert_eq!(ok(&short(8, 2, &[m, a, 50])), good, "{m} {a}");
        }
        assert!(ok(&short(8, 2, &[2, 16, 100])) && !ok(&short(8, 2, &[2, 16, 101])) && !ok(&short(7, 1, &[2, 16, 1])));
        assert!(ok(&short(7, 0, &[])) && ok(&short(8, 0, &[])) && ok(&short(8, 1, &[])) && !ok(&short(7, 2, &[])) && !ok(&short(8, 3, &[])));
        // 0x2121: only the direction bit changes, the rest goes back as read
        assert_eq!(wheel_write([0b1010, 1, 2], true), [0b1110, 1, 2]);
        assert_eq!(wheel_write([0b0111, 0, 3], false), [0b0011, 0, 3]);
        assert_eq!(wheel_write([0xF4, 0, 0], false), [0, 0, 0]);
        assert_eq!(short(9, 2, &wheel_write([2, 0, 0], true)), hex("10 01 09 2A 06 00 00"));
        assert!(ok(&short(9, 2, &[0x0F, 1, 2])) && !ok(&short(9, 2, &[0x10, 0, 0])) && !ok(&short(9, 3, &[])));
        // 0x2230, 0x19B0
        assert!(ok(&short(10, 1, &[1])) && !ok(&short(10, 1, &[2])) && !ok(&short(10, 2, &[])));
        assert!(ok(&short(12, 2, &[3, 100])) && !ok(&short(12, 2, &[4, 100])) && !ok(&short(12, 2, &[1, 101])) && !ok(&short(12, 3, &[])));
        // 0x8100: the mode switch and nothing that reaches profile memory (3 = active profile, 5..10 = memory, macro)
        assert_eq!(short(11, 1, &[2]), hex("10 01 0B 1A 02 00 00"));
        assert!(ok(&short(11, 1, &[1])) && ok(&short(11, 1, &[2])) && ok(&short(11, 2, &[])));
        assert!(!ok(&short(11, 1, &[0])) && !ok(&short(11, 1, &[3])));
        for func in [0, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15] {
            assert!(!ok(&short(11, func, &[])) && !ok(&long(11, func, &[0, 1])), "0x8100 fn {func}");
        }
        // an absent feature (index 0) is the root feature, never a setting
        assert!(!allowed(&short(0, 2, &[2, 16]), &Feats::default()));
    }

    /// 0x1B04 remap frame, for the three buttons and the five targets only.
    #[test]
    fn remap_frames() {
        let ok = |p: &[u8]| allowed(&req(true, 1, 6, 3, SWID, p), &MX);
        let back = Ctl { cid: 83, group: 2, gmask: 3, raw_xy: true };
        assert_eq!(req(false, 1, 6, 3, SWID, &key_write(&back, 82)), hex("11 01 06 3A 00 53 22 00 52 08 00 00 00 00 00 00 00 00 00 00"));
        assert_eq!(key_write(&Ctl { raw_xy: false, ..back }, 83), [0, 0x53, 0x02, 0, 0x53, 8]);
        for (_, cid) in KEYS {
            for (to, _) in &TARGETS {
                for raw_xy in [true, false] {
                    assert!(ok(&key_write(&Ctl { cid, raw_xy, ..back }, *to)));
                }
            }
        }
        assert!(!ok(&[0, 80, 2, 0, 82, 8]) && !ok(&[0, 81, 2, 0, 82, 8]), "left and right are never changed");
        assert!(!ok(&[0, 83, 3, 0, 83, 8]), "no divert");
        assert!(!ok(&[0, 83, 2, 0, 253, 8]) && !ok(&[0, 83, 2, 0, 0, 8]) && !ok(&[0, 83, 2, 0, 82, 0]) && !ok(&[0, 83, 2, 0, 82, 8, 1]));
        assert!(!allowed(&req(false, 1, 6, 5, SWID, &[]), &MX) && !allowed(&req(false, 1, 6, 4, SWID, &[]), &MX));
        // reading: no remap, remapped, a target without a name, diverted to a program
        assert_eq!(key_code(&[0, 83, 0, 0, 0, 0]), DEFAULT_BUTTONS[3]);
        assert_eq!(key_code(&[0, 83, 0, 0, 83, 0]), DEFAULT_BUTTONS[3]);
        assert_eq!(key_code(&[0, 83, 0, 0, 80, 0]), [0x20, 1, 0, 0]);
        assert_eq!(key_code(&[0, 83, 0, 0, 0xC4, 0]), [0xC0, 0, 0xC4, 0]);
        assert_eq!(key_code(&[0, 83, 1, 0, 0, 0]), UNREADABLE);
        // the stock layout is what the window shows for an untouched button
        for (slot, cid) in KEYS {
            assert_eq!(key_code(&[0, cid as u8, 0, 0, 0, 0]), DEFAULT_BUTTONS[slot]);
        }
    }

    #[test]
    fn button_choices_follow_the_mouse() {
        let c = |cid, group, gmask| Ctl { cid, group, gmask, raw_xy: false };
        // left/right in group 1 (fixed), the others in group 2 and taking groups 1 and 2
        let mouse = [c(80, 1, 0), c(81, 1, 0), c(82, 2, 3), c(83, 2, 3), c(86, 2, 2)];
        assert_eq!(key_targets(&mouse), [0b11111, 0b11111, 0b11100]);
        assert_eq!(key_targets(&mouse[..4]), [0b01111, 0b01111, 0]);
        assert_eq!(key_targets(&[c(82, 2, 0), c(83, 2, 0)]), [0, 0, 0], "only its own function: nothing to choose");
        assert_eq!(key_targets(&[]), [0, 0, 0]);
        assert_eq!(parse_ctl(&hex("00 53 00 3C 31 00 02 03 01 00")), Some(Ctl { cid: 83, group: 2, gmask: 3, raw_xy: true }));
        assert_eq!(parse_ctl(&[0, 83, 0]), None);

        let keys = key_targets(&mouse);
        let cur = DEFAULT_BUTTONS;
        let mut new = cur;
        new[3] = [0x20, 1, 0, 0];
        let w = key_plan(&mouse, keys, &new, &cur, Some(&cur)).unwrap();
        assert_eq!((w.len(), w[0].slot, w[0].to, w[0].from), (1, 3, 80, 83));
        new[4] = [0x20, 1, 0, 0];
        assert!(key_plan(&mouse, keys, &new, &cur, Some(&cur)).is_err(), "forward does not take group 1");
        for (slot, b) in [(0, [0x20, 2, 0, 0]), (1, [0x20, 1, 0, 0]), (5, [0x20, 1, 0, 0]), (3, [0x70, 0, 0, 0]), (3, [0xC0, 0, 9, 0])] {
            let mut n = cur;
            n[slot] = b;
            assert!(key_plan(&mouse, keys, &n, &cur, Some(&cur)).is_err(), "slot {slot} {b:?}");
        }
        // taken over by Options+: not written; unless nothing was changed
        let mut held = cur;
        held[3] = UNREADABLE;
        assert!(key_plan(&mouse, keys, &cur, &held, Some(&held)).is_err());
        assert!(key_plan(&mouse, keys, &held, &held, Some(&held)).unwrap().is_empty());
        // a button this mouse lacks (preset of another Logitech mouse) is skipped
        assert!(key_plan(&mouse[..4], key_targets(&mouse[..4]), &{ let mut n = cur; n[4] = [0x20, 1, 0, 0]; n }, &cur, Some(&cur)).unwrap().is_empty());
    }

    /// SmartShift percentages as Options+ computes them: trunc(round(percent * -46 / 100) + 50).
    #[test]
    fn smartshift_percent() {
        for s in SMART_SPEED {
            let p = smart_percent(s);
            assert_eq!((p as f64 * -46.0 / 100.0).round() + 50.0, s as f64, "{p}%");
        }
        assert_eq!((smart_percent(50), smart_percent(27), smart_percent(4)), (0, 50, 100));
    }

    #[test]
    fn caps_follow_the_mouse() {
        assert!(std::ptr::eq(caps_for(Can::default()), &CAPS));
        let can = Can { lod: true, smart: true, force: Some(45), invert: true, snap: true, host_mode: true, haptic: true, haptic_levels: true, keys: [0b11111, 0, 0b10100] };
        let c = caps_for(can);
        assert!(std::ptr::eq(c, caps_for(can)), "built once");
        assert_eq!((c.id, c.scroll_reverse, c.buttons, c.verified, c.macros), ("logitech", true, true, false, false));
        assert_eq!(c.onboard.remappable, &[2, 4]);
        assert_eq!(c.onboard.button_actions.len(), 5);
        assert_eq!(c.extras.len(), EXTRA_KEYS.len());
        assert!(c.extras.iter().all(|x| EXTRA_KEYS.contains(&x.key) && !x.options.is_empty()));
        let opts = |k: &str| c.extras.iter().find(|x| x.key == k).unwrap().options;
        assert_eq!((opts(X_SMART).len(), opts(X_SMART)[0], opts(X_SMART)[1], opts(X_SMART)[47]), (48, (255, "Mati"), (50, "0%"), (4, "100%")));
        assert_eq!(opts(X_FORCE).iter().map(|o| o.0).collect::<Vec<_>>(), [10, 20, 30, 40, 45, 50, 60, 70, 80, 90, 100]);
        // every choice passes the whitelist
        for (v, _) in opts(X_SMART) {
            assert!(allowed(&req(false, 1, 7, 1, SWID, &[2, *v as u8]), &MX));
        }
        assert!(!caps_for(Can { snap: true, ..Default::default() }).buttons);
        // readings: values that are no choice are left out ("?"), and so are extras the mouse lacks
        let got = listed(c, &[(X_LOD, 2), (X_SMART, 2), (X_MODE, 2), (X_SNAP, 7), ("x", 1)]);
        assert_eq!(got.into_iter().collect::<Vec<_>>(), [(X_LOD.to_string(), 2), (X_MODE.to_string(), 2)]);
    }

    /// A mouse with every feature, answering as the official code expects it to.
    pub struct Fake {
        dpi: [u8; 2],
        lod: u8,
        rate: u8,
        smart: [u8; 3],
        wheel: [u8; 3],
        snap: u8,
        mode: u8,
        haptic: [u8; 2],
        /// remap target by KEYS index
        keys: [u8; 3],
        /// refuse remaps of this control
        stuck: u8,
        asleep: bool,
        /// this (feature index, function) is refused / never answered
        refuse: Option<(u8, u8)>,
        mute: Option<(u8, u8)>,
        /// answers left before it falls asleep
        left: usize,
        asked: usize,
        writes: Vec<String>,
    }

    impl Fake {
        fn new() -> Self {
            Fake { dpi: [0x03, 0x20], lod: 2, rate: 3, smart: [2, 16, 50], wheel: [2, 0, 0], snap: 0, mode: MODE_HOST, haptic: [3, 50], keys: [0; 3], stuck: 0, asleep: false, refuse: None, mute: None, left: usize::MAX, asked: 0, writes: vec![] }
        }
        pub(super) fn answer(&mut self, q: &[u8]) -> Result<Vec<u8>, XErr> {
            let (fi, func, p) = (q[2], q[3] >> 4, &q[4..]);
            self.asked += 1;
            if self.asleep || self.left == 0 || self.mute == Some((fi, func)) {
                return Err(XErr::NoReply);
            }
            self.left -= 1;
            if self.refuse == Some((fi, func)) {
                return Err(XErr::Hidpp(2));
            }
            // parameter bytes of each write; the padding after them must be zero
            let writes = [((4, 6), 6), ((5, 3), 1), ((6, 3), 6), ((7, 1), 2), ((8, 2), 3), ((9, 2), 3), ((10, 1), 1), ((11, 1), 1), ((12, 2), 2)];
            if let Some((_, n)) = writes.iter().find(|(k, _)| *k == (fi, func)) {
                assert!(p[*n..].iter().all(|b| *b == 0), "{q:02X?}");
                self.writes.push(q[2..4 + n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "));
            }
            let key = |cid: u8| KEYS.iter().position(|k| k.1 == cid as u16).unwrap();
            let out: Vec<u8> = match (fi, func) {
                (0, 1) => vec![4, 0, p[2]],
                (3, 0) => vec![80, 50, 0],
                (4, 1) => vec![0, 0, 0b10],
                (4, 2) => hex("00 00 00 00 64 E0 32 64 00 00 00"),
                (4, 5) => vec![0, self.dpi[0], self.dpi[1], 0, 0, 0, 0, 0, 0, self.lod],
                (4, 6) | (5, 3) if self.mode == MODE_ONBOARD => return Err(XErr::Hidpp(5)),
                (4, 6) => {
                    (self.dpi, self.lod) = ([p[1], p[2]], p[5]);
                    p[..6].to_vec()
                }
                (5, 1) => vec![0, 0x0F],
                (5, 2) => vec![self.rate],
                (5, 3) => {
                    self.rate = p[0];
                    vec![]
                }
                (6, 0) => vec![5],
                (6, 1) => {
                    let (cid, group, mask) = [(80, 1, 0), (81, 1, 0), (82, 2, 3), (83, 2, 3), (86, 2, 3)][p[0] as usize];
                    vec![0, cid, 0, 0, 0, 0, group, mask, (cid == 83) as u8]
                }
                (6, 2) => vec![0, p[1], 0, 0, self.keys[key(p[1])], 0],
                (6, 3) if p[1] == self.stuck => return Err(XErr::Hidpp(2)),
                (6, 3) => {
                    self.keys[key(p[1])] = p[4];
                    p[..6].to_vec()
                }
                (8, 0) => vec![1, 16, 50, 100],
                (8, 1) => self.smart.to_vec(),
                (8, 2) => {
                    self.smart = [p[0], p[1], p[2]];
                    p[..3].to_vec()
                }
                (9, 0) => vec![8, 0b01100, 24, 38],
                (9, 1) => self.wheel.to_vec(),
                (9, 2) => {
                    self.wheel = [p[0], p[1], p[2]];
                    p[..3].to_vec()
                }
                (10, 0) => vec![self.snap],
                (10, 1) => {
                    self.snap = p[0];
                    vec![p[0]]
                }
                (11, 1) => {
                    self.mode = p[0];
                    vec![]
                }
                (11, 2) => vec![self.mode],
                (12, 0) => vec![0, 0b11, 1],
                (12, 1) => self.haptic.to_vec(),
                (12, 2) => {
                    self.haptic = [p[0], p[1]];
                    p[..2].to_vec()
                }
                _ => return Err(XErr::Hidpp(7)),
            };
            let mut r = vec![0u8; LONG_LEN];
            r[..4].copy_from_slice(&[LONG, q[1], fi, q[3]]);
            r[4..4 + out.len()].copy_from_slice(&out);
            Ok(r)
        }
    }

    fn mouse() -> (Logitech, Ctx) {
        let mut lg = Logitech { ix: 1, receiver: Some("Bolt"), feats: MX, fake: Some(Fake::new()), ..Default::default() };
        let c = cx();
        lg.read_all(&c);
        (lg, c)
    }
    /// A change from the window or the tray, as the worker does it: from what the mouse has now.
    fn edit(lg: &mut Logitech, c: &Ctx, f: impl FnOnce(&mut Settings)) -> Result<(), String> {
        let mut n = lg.fresh_settings(c)?.unwrap();
        f(&mut n);
        lg.apply_settings(c, n)
    }
    fn writes(lg: &mut Logitech) -> Vec<String> {
        std::mem::take(&mut lg.fake.as_mut().unwrap().writes)
    }

    #[test]
    fn simulated_mouse_settings() {
        let (mut lg, c) = mouse();
        let st = c.state();
        let s = st.settings.clone().unwrap();
        assert_eq!(st.error, None);
        assert_eq!(st.caps.as_ref(), Some(lg.caps()));
        assert_eq!((s.dpi[0], s.rate_idx, s.scroll_reversed), (800, 4, false));
        let want = [(X_SNAP, 0), (X_HAPTIC, 1), (X_HAPTIC_LEVEL, 50), (X_LOD, 2), (X_PROFILE, 2), (X_SMART, 16), (X_FORCE, 50), (X_MODE, 2)];
        assert_eq!(s.extras, want.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        assert_eq!(st.buttons, Some(DEFAULT_BUTTONS));
        assert!(writes(&mut lg).is_empty(), "reading writes nothing");

        // nothing changed: nothing sent
        lg.apply_settings(&c, s.clone()).unwrap();
        assert!(writes(&mut lg).is_empty());
        // one field each; the bytes next to it go back as they were
        let change = |lg: &mut Logitech, k: &str, v: u16| {
            let mut n = c.state().settings.unwrap();
            n.extras.insert(k.into(), v);
            lg.apply_settings(&c, n).map(|_| writes(lg))
        };
        assert_eq!(change(&mut lg, X_SMART, 255).unwrap(), ["08 2A 02 FF 32"]);
        assert_eq!(change(&mut lg, X_MODE, 1).unwrap(), ["08 2A 01 FF 32"]);
        assert_eq!(change(&mut lg, X_FORCE, 100).unwrap(), ["08 2A 01 FF 64"]);
        assert_eq!(change(&mut lg, X_LOD, 1).unwrap(), ["04 6A 00 03 20 00 00 01"]);
        assert_eq!(change(&mut lg, X_SNAP, 1).unwrap(), ["0A 1A 01"]);
        assert_eq!(change(&mut lg, X_HAPTIC, 0).unwrap(), ["0C 2A 02 32"], "power save kept");
        assert_eq!(change(&mut lg, X_HAPTIC_LEVEL, 100).unwrap(), ["0C 2A 02 64"]);
        assert!(change(&mut lg, X_SMART, 3).is_err() && change(&mut lg, "motion_sync", 1).is_err());
        assert!(writes(&mut lg).is_empty());
        let mut n = c.state().settings.unwrap();
        n.scroll_reversed = true;
        lg.apply_settings(&c, n).unwrap();
        assert_eq!(writes(&mut lg), ["09 2A 06 00 00"], "high resolution kept");
        assert!(c.state().settings.unwrap().scroll_reversed);
    }

    #[test]
    fn simulated_mouse_modes_and_stale_values() {
        let (mut lg, c) = mouse();
        let mut n = c.state().settings.unwrap();
        n.extras.insert(X_PROFILE.into(), 1);
        lg.apply_settings(&c, n.clone()).unwrap();
        assert_eq!(writes(&mut lg), ["0B 1A 01"]);
        // onboard mode refuses the DPI and says what to do; State still shows the mouse
        n.dpi[0] = 1600;
        assert!(lg.apply_settings(&c, n.clone()).unwrap_err().contains("Mode profil"));
        assert_eq!(c.state().settings.unwrap().dpi[0], 800);
        writes(&mut lg);
        // host mode goes first
        n.extras.insert(X_PROFILE.into(), 2);
        lg.apply_settings(&c, n).unwrap();
        assert_eq!(writes(&mut lg), ["0B 1A 02", "04 6A 00 06 40 00 00 02"]);
        // the wheel button changed the mode meanwhile: a DPI change does not put the old one back
        lg.fake.as_mut().unwrap().smart[0] = 1;
        assert_eq!(c.state().settings.unwrap().extras[X_MODE], 2);
        edit(&mut lg, &c, |s| s.dpi[0] = 1200).unwrap();
        assert_eq!(writes(&mut lg), ["04 6A 00 04 B0 00 00 02"]);
        assert_eq!(c.state().settings.unwrap().extras[X_MODE], 1);
    }

    #[test]
    fn simulated_mouse_buttons() {
        let dir = std::env::temp_dir().join(format!("wispmouse-logitech-{}", std::process::id()));
        let _ = CONFIG_DIR.set(dir);
        let backups = || {
            let d = std::fs::read_dir(CONFIG_DIR.get().unwrap().join("mouse-backup"));
            let files = d.into_iter().flatten().flatten().map(|e| e.path());
            files.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("logitech-tombol-")).collect::<Vec<_>>()
        };
        let (mut lg, c) = mouse();
        let mut n = c.state().buttons.unwrap();
        lg.apply_buttons(&c, n).unwrap();
        assert!(writes(&mut lg).is_empty() && backups().is_empty(), "nothing to do");
        n[3] = [0x20, 4, 0, 0];
        lg.apply_buttons(&c, n).unwrap();
        assert_eq!(writes(&mut lg), ["06 3A 00 53 22 00 52 08"]);
        assert_eq!(c.state().buttons, Some(n));
        assert_eq!(backups().len(), 1);
        let file: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&backups()[0]).unwrap()).unwrap();
        assert_eq!(file["keys"]["83"], "005300000000");
        // the second of two writes is refused: the first one is undone
        lg.fake.as_mut().unwrap().stuck = 86;
        let mut two = n;
        (two[2], two[4]) = ([0x20, 8, 0, 0], [0x20, 8, 0, 0]);
        assert!(lg.apply_buttons(&c, two).is_err());
        assert_eq!(c.state().buttons, Some(n));
        assert_eq!(lg.fake.as_ref().unwrap().keys[0], 82);
        // asleep: nothing sent, State keeps what was shown
        writes(&mut lg);
        lg.fake.as_mut().unwrap().asleep = true;
        assert!(lg.apply_buttons(&c, DEFAULT_BUTTONS).unwrap_err().contains(ASLEEP_MSG));
        assert!(writes(&mut lg).is_empty());
        assert_eq!(c.state().buttons, Some(n));
        for f in backups() {
            let _ = std::fs::remove_file(f);
        }
    }

    /// A mouse with none of the new features looks and works as before.
    #[test]
    fn simulated_plain_mouse() {
        let feats = Feats { name: 2, battery: 3, dpi: 4, rate_ext: 5, ..Default::default() };
        let mut lg = Logitech { ix: 1, feats, fake: Some(Fake::new()), ..Default::default() };
        let c = cx();
        lg.read_all(&c);
        let caps = c.state().caps.unwrap();
        assert!(!caps.buttons && !caps.scroll_reverse);
        assert_eq!(caps.extras.iter().map(|x| x.key).collect::<Vec<_>>(), [X_LOD]);
        assert_eq!(c.state().buttons, Some(DEFAULT_BUTTONS));
        assert!(lg.apply_buttons(&c, DEFAULT_BUTTONS).is_err());
        let mut n = c.state().settings.unwrap();
        n.scroll_reversed = true;
        assert!(lg.apply_settings(&c, n).is_err());
        // a preset of an MX mouse: its SmartShift is skipped, the DPI applies
        let mut n = c.state().settings.unwrap();
        n.extras.insert(X_SMART.into(), 30);
        n.dpi[0] = 1600;
        lg.apply_settings(&c, n).unwrap();
        assert_eq!(writes(&mut lg), ["04 6A 00 06 40 00 00 02"]);
    }

    /// The wheel direction cannot be read: no control for it, and a DPI change does not write it.
    #[test]
    fn unread_scroll_is_never_written() {
        for fail in ["refused", "unanswered"] {
            let (mut lg, c) = mouse();
            assert!(c.state().caps.unwrap().scroll_reverse);
            let f = lg.fake.as_mut().unwrap();
            f.wheel[0] |= WHEEL_INVERT; // really inverted
            if fail == "refused" {
                f.refuse = Some((9, 1));
            } else {
                f.mute = Some((9, 1));
            }
            lg.read_all(&c);
            let st = c.state();
            assert!(st.responding && st.error.is_none(), "{fail}: the mouse itself answers");
            assert!(!st.caps.as_ref().unwrap().scroll_reverse, "{fail}: not shown as Normal");
            edit(&mut lg, &c, |s| s.dpi[0] = 1600).unwrap();
            assert_eq!(writes(&mut lg), ["04 6A 00 06 40 00 00 02"], "{fail}");
            // asked for anyway (a preset): refused, and nothing else of it is written either
            let mut n = c.state().settings.unwrap();
            (n.scroll_reversed, n.dpi[0]) = (true, 800);
            assert!(lg.apply_settings(&c, n).unwrap_err().contains("arah scroll"));
            assert!(writes(&mut lg).is_empty());
            // readable again, right in the next change: shown as it is, still not written
            let f = lg.fake.as_mut().unwrap();
            (f.refuse, f.mute) = (None, None);
            edit(&mut lg, &c, |s| s.dpi[0] = 1200).unwrap();
            assert_eq!(writes(&mut lg), ["04 6A 00 04 B0 00 00 02"]);
            let st = c.state();
            assert!(st.caps.unwrap().scroll_reverse && st.settings.unwrap().scroll_reversed);
        }
        // readable again between the fresh read and the write: still untouched, so not written
        let (mut lg, c) = mouse();
        lg.fake.as_mut().unwrap().wheel[0] |= WHEEL_INVERT;
        lg.fake.as_mut().unwrap().refuse = Some((9, 1));
        let mut n = lg.fresh_settings(&c).unwrap().unwrap();
        lg.fake.as_mut().unwrap().refuse = None;
        n.dpi[0] = 1600;
        lg.apply_settings(&c, n).unwrap();
        assert_eq!(writes(&mut lg), ["04 6A 00 06 40 00 00 02"]);
        // unreadable later on: the direction last read stays in Settings, so an undo entry made then does not flip it
        assert!(c.state().settings.unwrap().scroll_reversed);
        lg.fake.as_mut().unwrap().refuse = Some((9, 1));
        assert!(lg.fresh_settings(&c).unwrap().unwrap().scroll_reversed);
        // written, but the read-back fails: not reported as done
        let (mut lg, c) = mouse();
        lg.fake.as_mut().unwrap().wheel[0] |= WHEEL_INVERT;
        lg.read_all(&c);
        let mut n = c.state().settings.unwrap();
        n.scroll_reversed = false;
        let cur = lg.read_settings(&c).unwrap();
        lg.write_settings(&c, &n, &cur, &[]).unwrap();
        lg.fake.as_mut().unwrap().refuse = Some((9, 1));
        assert!(lg.read_settings(&c).is_some() && !lg.caps().scroll_reverse);
    }

    /// The DPI button or another program changed something since the window showed it: a change of another field
    /// leaves it alone, and the window shows the new value afterwards.
    #[test]
    fn changes_from_elsewhere_stay() {
        type Edit = fn(&mut Settings);
        let edits: [(Edit, &str); 4] = [
            (|s| s.dpi[0] = 1600, "04 6A 00 06 40 00 00 02"),
            (|s| s.rate_idx = 2, "05 3A 01"),
            (|s| s.scroll_reversed = true, "09 2A 06 00 00"),
            (|s| { s.extras.insert(X_SNAP.into(), 1); }, "0A 1A 01"),
        ];
        for (i, (change, frame)) in edits.iter().enumerate() {
            let (mut lg, c) = mouse();
            let f = lg.fake.as_mut().unwrap();
            // everything but the edited field changes behind the window's back
            if i != 0 {
                f.dpi = [0x04, 0xB0];
            }
            if i != 1 {
                f.rate = 2;
            }
            if i != 2 {
                f.wheel[0] |= WHEEL_INVERT;
            }
            edit(&mut lg, &c, change).unwrap();
            assert_eq!(writes(&mut lg), [*frame]);
            let s = c.state().settings.unwrap();
            assert_eq!(s.dpi[0], if i == 0 { 1600 } else { 1200 });
            assert_eq!(s.rate_idx, if i == 1 { 2 } else { 3 });
            assert!(s.scroll_reversed);
        }
        // a preset asks for all its values, also those the window already showed
        let (mut lg, c) = mouse();
        let preset = c.state().settings.unwrap();
        let f = lg.fake.as_mut().unwrap();
        (f.dpi, f.rate, f.snap) = ([0x04, 0xB0], 2, 1);
        f.wheel[0] |= WHEEL_INVERT;
        lg.apply_settings(&c, preset.clone()).unwrap();
        assert_eq!(writes(&mut lg), ["04 6A 00 03 20 00 00 02", "05 3A 03", "09 2A 02 00 00", "0A 1A 00"]);
        assert_eq!(c.state().settings, Some(preset));
    }

    fn cx_events() -> (Ctx, std::sync::Arc<std::sync::Mutex<Vec<Event>>>) {
        use std::sync::{Arc, Mutex};
        let ev = Arc::new(Mutex::new(Vec::new()));
        let out = ev.clone();
        (Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(move |_, e| out.lock().unwrap().push(e)) }, ev)
    }

    #[test]
    fn fresh_settings_reads_the_mouse() {
        let (mut lg, _) = mouse();
        let (c, ev) = cx_events();
        lg.read_all(&c);
        ev.lock().unwrap().clear();
        assert_eq!(lg.fresh_settings(&c).unwrap(), c.state().settings);
        assert!(ev.lock().unwrap().is_empty(), "nothing new: no event");
        lg.fake.as_mut().unwrap().dpi = [0x04, 0xB0];
        assert_eq!(lg.fresh_settings(&c).unwrap().unwrap().dpi[0], 1200);
        assert_eq!(c.state().settings.unwrap().dpi[0], 1200);
        assert!(matches!(ev.lock().unwrap()[..], [Event::Reread]));
        // no answer, or refused: an error, never made-up values; State stays
        for asleep in [true, false] {
            let f = lg.fake.as_mut().unwrap();
            (f.asleep, f.refuse) = (asleep, Some((4, 5)));
            assert_eq!(lg.fresh_settings(&c).unwrap_err().contains(ASLEEP_MSG), asleep);
            assert_eq!(c.state().settings.unwrap().dpi[0], 1200);
        }
        // an old reading does not stand for the mouse any more
        lg.fake.as_mut().unwrap().refuse = None;
        let mut n = lg.fresh_settings(&c).unwrap().unwrap();
        lg.fresh.as_mut().unwrap().0 -= FRESH;
        lg.fake.as_mut().unwrap().dpi = [0x06, 0x40];
        n.dpi[0] = 1200;
        lg.apply_settings(&c, n).unwrap();
        assert_eq!(writes(&mut lg), ["04 6A 00 04 B0 00 00 02"]);
    }

    /// The worker's battery tick after a sleep: the settings are read again once, shown without a popup, not written.
    #[test]
    fn settings_are_read_again_once_after_a_wake() {
        let (mut lg, _) = mouse();
        let (c, ev) = cx_events();
        lg.read_all(&c);
        let asked = |lg: &mut Logitech| std::mem::take(&mut lg.fake.as_mut().unwrap().asked);
        // what the worker does on its tick
        let tick = |lg: &mut Logitech| {
            if lg.read_battery(&c).is_some() {
                lg.refresh_model(&c);
            }
        };
        asked(&mut lg);
        tick(&mut lg);
        assert_eq!(asked(&mut lg), 1, "awake all along: only the battery");

        lg.fake.as_mut().unwrap().asleep = true;
        tick(&mut lg);
        assert!(!c.state().responding);
        assert_eq!(asked(&mut lg), 1);
        // switched on again with its own defaults
        let f = lg.fake.as_mut().unwrap();
        (f.asleep, f.dpi, f.smart, f.keys) = (false, [0x03, 0xE8], [1, 255, 50], [0, 82, 0]);
        ev.lock().unwrap().clear();
        tick(&mut lg);
        let st = c.state();
        let s = st.settings.unwrap();
        assert_eq!((s.dpi[0], s.extras[X_SMART], st.buttons.unwrap()[3]), (1000, 255, [0x20, 4, 0, 0]));
        assert_eq!(ev.lock().unwrap().iter().filter(|e| matches!(e, Event::Reread)).count(), 1);
        assert!(!ev.lock().unwrap().iter().any(|e| matches!(e, Event::DpiButton(_) | Event::Wrote(..))));
        asked(&mut lg);
        tick(&mut lg);
        assert_eq!(asked(&mut lg), 1, "once per wake");

        // the receiver says the link is back before anything noticed it was gone
        lg.on_input(&c, &hex("10 01 41 04 02 00 00"));
        tick(&mut lg);
        assert!(asked(&mut lg) > 5);
        tick(&mut lg);
        assert_eq!(asked(&mut lg), 1);

        // asleep again in the middle: State stays, and the next wake reads again
        lg.on_input(&c, &hex("10 01 41 04 02 00 00"));
        let before = c.state();
        let f = lg.fake.as_mut().unwrap();
        (f.left, f.dpi) = (6, [0x06, 0x40]);
        tick(&mut lg);
        let st = c.state();
        assert!(!st.responding);
        assert_eq!((st.settings, st.buttons, st.caps), (before.settings, before.buttons, before.caps));
        lg.fake.as_mut().unwrap().left = usize::MAX;
        tick(&mut lg);
        assert_eq!(c.state().settings.unwrap().dpi[0], 1600);

        // one request the mouse never answers does not cause a re-read on every tick
        lg.fake.as_mut().unwrap().mute = Some((10, 0));
        lg.on_input(&c, &hex("10 01 41 04 02 00 00"));
        tick(&mut lg);
        asked(&mut lg);
        tick(&mut lg);
        assert_eq!(asked(&mut lg), 1);
        assert!(writes(&mut lg).is_empty(), "reading only");
    }

    /// Without a battery feature the tick is only a ping; the re-read runs from there.
    #[test]
    fn wake_without_a_battery_feature() {
        let mut lg = Logitech { ix: 1, feats: Feats { battery: 0, ..MX }, fake: Some(Fake::new()), ..Default::default() };
        let c = cx();
        lg.read_all(&c);
        lg.fake.as_mut().unwrap().asleep = true;
        assert!(lg.read_battery(&c).is_none() && !c.state().responding);
        let f = lg.fake.as_mut().unwrap();
        (f.asleep, f.dpi, f.asked) = (false, [0x03, 0xE8], 0);
        assert!(lg.read_battery(&c).is_none() && c.state().responding);
        assert_eq!(c.state().settings.unwrap().dpi[0], 1000);
        lg.fake.as_mut().unwrap().asked = 0;
        lg.read_battery(&c);
        assert_eq!(lg.fake.as_ref().unwrap().asked, 1);
    }

    /// A full read gives up after one unanswered request and one ping, wherever the mouse falls asleep, and keeps
    /// what was shown. A mouse that only ignores one request is read to the end.
    #[test]
    fn full_read_stops_when_the_mouse_sleeps() {
        let (mut lg, c) = mouse();
        let before = c.state();
        lg.fake.as_mut().unwrap().asked = 0;
        lg.read_all(&c);
        let full = lg.fake.as_ref().unwrap().asked;
        for awake in 0..full {
            let f = lg.fake.as_mut().unwrap();
            (f.left, f.asked) = (awake, 0);
            (f.dpi, f.wheel[0]) = ([0x04, 0xB0], 6);
            lg.read_all(&c);
            assert_eq!(lg.fake.as_ref().unwrap().asked, awake + 2, "asleep after {awake}");
            let st = c.state();
            assert!(!st.responding && st.error.as_deref() == Some(ASLEEP_MSG));
            assert_eq!((&st.settings, &st.buttons, &st.caps), (&before.settings, &before.buttons, &before.caps), "asleep after {awake}");
        }
        // awake again: everything is read, the changed values show
        lg.fake.as_mut().unwrap().left = usize::MAX;
        lg.read_all(&c);
        let st = c.state();
        assert!(st.responding && st.error.is_none());
        assert_eq!((st.settings.as_ref().unwrap().dpi[0], st.settings.unwrap().scroll_reversed), (1200, true));
        // angle snapping alone gets no answer: "?" for it, the rest is there
        lg.fake.as_mut().unwrap().mute = Some((10, 0));
        lg.read_all(&c);
        let st = c.state();
        assert!(st.responding && st.error.is_none());
        let s = st.settings.unwrap();
        assert!(!s.extras.contains_key(X_SNAP) && s.extras.contains_key(X_HAPTIC));
        assert!(writes(&mut lg).is_empty());
    }
}
