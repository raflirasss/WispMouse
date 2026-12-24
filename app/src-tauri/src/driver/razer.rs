//! Razer mice (VID 1532) on Razer's classic 90-byte feature-report protocol, cable and HyperSpeed dongle.
//!
//! Evidence (docs/razer-protocol.md): the official Razer Synapse Web configurators (synapse.razer.com/products/<pid>/,
//! WebHID, read statically, never run). Their device class `rzDevice25` is the default every Razer mouse there uses:
//! - control collection: Generic Desktop / Mouse (usage page 1, usage 2) with a 91-byte feature report, ID 0
//! - request = `sendFeatureReport(0, frame)`, wait 5 ms, `receiveFeatureReport(0)`; busy replies are read again
//! - frame (90 bytes): `status 0, transaction id, 0, 0, 0, data size, class, id, args[80], crc, 0`;
//!   crc = XOR of bytes 2..=87; transaction id counts 0..=30 and wraps
//! - reply: same transaction id / class / id; status 2 = ok, 1 = busy, 5 = not supported, 0/3/4 = send again
//! - commands: the `Cmd` constants below; button, lighting and macro records in razer_keys.rs
//!
//! Models in this file:
//! - [`PROVEN`] (DeathAdder V4 Pro, its Carbon Fiber edition, Viper V4 Pro, DeathAdder V4 HyperSpeed), [`VIPER_HS`]
//!   (Viper V4 HyperSpeed) and [`BASILISK`] (Basilisk V4 Pro): the six mice whose configurator was read. Each has
//!   exactly what its configurator offers: DPI stages, 125..8000 Hz (the two HyperSpeed mice 4000), sleep, low power limit, lift-off distance and
//!   buttons; the Basilisk also onboard profiles, lighting, macros and its scroll wheel.
//! - [`OTHER`]: every other Razer mouse, PIDs from openrazer (Linux) only. Detected only: nothing is sent to them, not
//!   even a firmware read (openrazer is a cross-check, not proof for a mouse).
//!
//! What we send to a proven mouse is limited by `allowed()`, per model. Never firmware/DFU, pairing, device-mode
//! changes, serial numbers, or creating, deleting and resetting onboard profiles (nor the macro "defrag", which
//! is a reset). Writes need a fresh GET_MODE answer that is not 3 (driver mode, which is how Synapse Web itself tells that
//! the desktop app is using the mouse), are read back, and are undone when they fail half way.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::razer_keys::{self as keys, Record};
use super::{Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Limits, Onboard, CONFIG_DIR, NO_ONBOARD, OTHER_PROFILE, TOGGLE, UNKNOWN_BUTTON};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS, DEFAULT_SETTINGS};

const VID: u16 = 0x1532;
pub const LEN: usize = 90;
/// Feature report length of the control collection, report ID byte included.
const FEATURE_LEN: u16 = LEN as u16 + 1;
const PAGE_DESKTOP: u16 = 0x01;
const USAGE_MOUSE: u16 = 0x02;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

/// The onboard profile of a mouse with one slot (Synapse Web always uses id 1 there).
const PROFILE: u8 = 1;
/// Battery id Synapse Web asks for (getBatteryLevel(0) / getChargingStatus(0)).
const BATTERY_ID: u8 = 0;
/// Device mode Synapse puts the mouse in while the desktop app drives it.
const DRIVER_MODE: u8 = 3;

/// Every "Synapse holds the mouse" message starts like this (read_all and the writes word the rest differently).
const HELD_PREFIX: &str = "Razer Synapse sedang memegang mouse ini (driver mode)";

const ST_OK: u8 = 2;
const ST_NOT_SUPPORTED: u8 = 5;
const ST_FAILED: u8 = 3;
const ST_TIMEOUT: u8 = 4;
/// Synapse Web's timing: 5 ms between write and read, 10 ms between reads (30 ms on the Basilisk), 10 reads; we resend
/// at most 3 times (10 times while writing macros, Synapse up to 40). See `talk`.
const OUT_IN: Duration = Duration::from_millis(5);
const BETWEEN_IN: Duration = Duration::from_millis(10);
const BETWEEN_IN_BASILISK: Duration = Duration::from_millis(30);
const RETRY_IN: usize = 10;
const RETRY_OUT: usize = 3;
const RETRY_OUT_MACRO: usize = 10;
/// A wired-only mouse has no battery reading, so the worker never calls refresh_model for it; read_battery re-reads
/// its DPI instead, at most this often (the worker's battery tick on a cable is 30 s).
const DPI_CHECK_EVERY: Duration = Duration::from_secs(25);
/// A cable without its control collection yet (caught while Windows was still adding it) is tried again after this,
/// not on every 4 s plug scan (each retry releases the dongle and reconnects).
const NO_PATH_RETRY: Duration = Duration::from_secs(45);

/// (data size, command class, command id), as Synapse Web declares them. The `SET_*` / macro commands with size 0 take
/// the size of their data (`sized`).
pub type Cmd = (u8, u8, u8);
pub const GET_FIRMWARE: Cmd = (2, 0x00, 0x81);
pub const GET_MODE: Cmd = (2, 0x00, 0x84);
pub const GET_RATE_HS: Cmd = (2, 0x00, 0xC0);
pub const SET_RATE_HS: Cmd = (2, 0x00, 0x40);
pub const SET_DPI: Cmd = (7, 0x04, 0x05);
pub const GET_STAGES: Cmd = (80, 0x04, 0x86);
pub const SET_STAGES: Cmd = (0, 0x04, 0x06);
pub const GET_BATTERY: Cmd = (2, 0x07, 0x80);
pub const GET_CHARGING: Cmd = (2, 0x07, 0x84);
pub const GET_SLEEP: Cmd = (2, 0x07, 0x83);
pub const SET_SLEEP: Cmd = (2, 0x07, 0x03);
pub const GET_LOW_POWER: Cmd = (1, 0x07, 0x81);
pub const SET_LOW_POWER: Cmd = (1, 0x07, 0x01);
pub const GET_LEDS: Cmd = (3, 0x07, 0x95);
pub const SET_LEDS: Cmd = (3, 0x07, 0x15);
pub const GET_DIMMING: Cmd = (3, 0x07, 0x93);
pub const SET_DIMMING: Cmd = (3, 0x07, 0x13);
pub const GET_TRACKING: Cmd = (3, 0x0B, 0x83);
pub const SET_TRACKING: Cmd = (3, 0x0B, 0x03);
pub const GET_LIFT: Cmd = (4, 0x0B, 0x8B);
pub const SET_LIFT: Cmd = (4, 0x0B, 0x0B);
pub const GET_ANGLE: Cmd = (3, 0x0B, 0x94);
pub const SET_ANGLE: Cmd = (3, 0x0B, 0x14);
pub const GET_WHEEL_MODE: Cmd = (2, 0x02, 0xB0);
pub const SET_WHEEL_MODE: Cmd = (2, 0x02, 0x30);
pub const GET_WHEEL_ACCEL: Cmd = (2, 0x02, 0x96);
pub const SET_WHEEL_ACCEL: Cmd = (2, 0x02, 0x16);
pub const GET_SMART_REEL: Cmd = (80, 0x02, 0x97);
pub const SET_SMART_REEL: Cmd = (80, 0x02, 0x17);
pub const GET_BUTTON: Cmd = (10, 0x02, 0x8C);
pub const SET_BUTTON: Cmd = (10, 0x02, 0x0C);
pub const GET_PROFILES: Cmd = (80, 0x05, 0x81);
pub const GET_PROFILE: Cmd = (1, 0x05, 0x84);
pub const SET_PROFILE: Cmd = (1, 0x05, 0x04);
pub const GET_REGIONS: Cmd = (80, 0x0F, 0x80);
pub const GET_EFFECT: Cmd = (80, 0x0F, 0x82);
pub const SET_EFFECT: Cmd = (0, 0x0F, 0x02);
pub const GET_BRIGHTNESS: Cmd = (3, 0x0F, 0x84);
pub const SET_BRIGHTNESS: Cmd = (3, 0x0F, 0x04);
pub const GET_MACRO_COUNT: Cmd = (2, 0x06, 0x80);
pub const GET_MACRO_IDS: Cmd = (0, 0x06, 0x8B);
pub const GET_MACRO_INFO: Cmd = (14, 0x06, 0x8E);
pub const GET_MACRO_SIZE: Cmd = (6, 0x06, 0x88);
pub const ALLOC_MACRO: Cmd = (6, 0x06, 0x08);
pub const DELETE_MACRO: Cmd = (2, 0x06, 0x03);
pub const GET_MACRO_DATA: Cmd = (0, 0x06, 0x89);
pub const SET_MACRO_DATA: Cmd = (0, 0x06, 0x09);
pub const GET_MACRO_NAME: Cmd = (0, 0x06, 0x8C);
pub const SET_MACRO_NAME: Cmd = (0, 0x06, 0x0C);

const fn sized(c: Cmd, n: usize) -> Cmd {
    (n as u8, c.1, c.2)
}

/// `Settings.rate_idx` = index + 1. Every one of the six configurators lists 125, 500, 1000, 2000, 4000 and 8000 Hz for
/// the cable and for its dongle (no 250 Hz; `isDongleHyperpollingDevice` is true for all of them).
const RATES_HZ: [u16; 6] = [125, 500, 1000, 2000, 4000, 8000];
const RATES_4K: [u16; 5] = [125, 500, 1000, 2000, 4000];
/// The two HyperSpeed mice stop at 4000: nothing shows that the receiver in their box really runs at 8000 Hz.
const NO_8K: [u16; 2] = [0xB005, 0xB007];
/// High-speed wire codes per rate (Synapse `Mt`: 8000 Hz 1, 4000 2, 2000 4, 1000 8, 500 16, 250 32, 125 64).
const RATE_CODE_HS: [u8; 6] = [64, 16, 8, 4, 2, 1];
const DPI_MIN: u16 = 100;
const MAX_STAGES: usize = 5;

pub struct Mouse {
    pub pid: u16,
    pub name: &'static str,
    /// HyperSpeed / wireless receiver (or dock) rather than the mouse's own USB cable.
    pub dongle: bool,
    /// Max DPI from Synapse Web's device info; 0 = not known (detected-only mice, nothing is written to them).
    pub max_dpi: u16,
}

const CABLE: bool = false;
const DONGLE: bool = true;

const fn m(pid: u16, name: &'static str, dongle: bool, max_dpi: u16) -> Mouse {
    Mouse { pid, name, dongle, max_dpi }
}

/// Configurators 190, 229, 239 and 45063 (the same features), cable / dongle PIDs and the max DPI of their DeviceInfo.
pub const PROVEN_MICE: [Mouse; 7] = [
    m(0x00BE, "DeathAdder V4 Pro", CABLE, 50000),
    m(0x00BF, "DeathAdder V4 Pro", DONGLE, 50000),
    m(0x00E5, "Viper V4 Pro", CABLE, 50000),
    m(0x00E6, "Viper V4 Pro", DONGLE, 50000),
    m(0x00EF, "DeathAdder V4 Pro Carbon Fiber Edition", CABLE, 50000),
    m(0x00F0, "DeathAdder V4 Pro Carbon Fiber Edition", DONGLE, 50000),
    m(0xB007, "DeathAdder V4 HyperSpeed", DONGLE, 50000),
];
/// Configurator 45061.
pub const VIPER_HS_MICE: [Mouse; 1] = [m(0xB005, "Viper V4 HyperSpeed", DONGLE, 33000)];
/// Configurator 226.
pub const BASILISK_MICE: [Mouse; 2] =
    [m(0x00E2, "Basilisk V4 Pro", CABLE, 50000), m(0x00E3, "Basilisk V4 Pro", DONGLE, 50000)];

/// Every other Razer mouse, from openrazer's mouse list (cross-check only): detected, never sent anything.
/// Left out entirely: 0x00B3 HyperPolling dongle (Razer's installer marks it as needing a routed transaction id, not
/// proven) and 0x0095 Orochi V2 Bluetooth.
pub const OTHER_MICE: [Mouse; 115] = [
    m(0x0013, "Orochi 2011", CABLE, 0),
    m(0x0015, "Naga", CABLE, 0),
    m(0x0016, "DeathAdder 3.5G", CABLE, 0),
    m(0x001F, "Naga Epic", CABLE, 0),
    m(0x0020, "Abyssus 1800", CABLE, 0),
    m(0x0024, "Mamba 2012", CABLE, 0),
    m(0x0025, "Mamba 2012", DONGLE, 0),
    m(0x0029, "DeathAdder 3.5G Black", CABLE, 0),
    m(0x002E, "Naga 2012", CABLE, 0),
    m(0x002F, "Imperator", CABLE, 0),
    m(0x0032, "Ouroboros", CABLE, 0),
    m(0x0034, "Taipan", CABLE, 0),
    m(0x0036, "Naga Hex Red", CABLE, 0),
    m(0x0037, "DeathAdder 2013", CABLE, 0),
    m(0x0038, "DeathAdder 1800", CABLE, 0),
    m(0x0039, "Orochi 2013", CABLE, 0),
    m(0x003E, "Naga Epic Chroma", CABLE, 0),
    m(0x003F, "Naga Epic Chroma Dock", DONGLE, 0),
    m(0x0040, "Naga 2014", CABLE, 0),
    m(0x0041, "Naga Hex", CABLE, 0),
    m(0x0042, "Abyssus", CABLE, 0),
    m(0x0043, "DeathAdder Chroma", CABLE, 0),
    m(0x0044, "Mamba", CABLE, 0),
    m(0x0045, "Mamba", DONGLE, 0),
    m(0x0046, "Mamba TE", CABLE, 0),
    m(0x0048, "Orochi Chroma", CABLE, 0),
    m(0x004C, "Diamondback Chroma", CABLE, 0),
    m(0x004F, "DeathAdder 2000", CABLE, 0),
    m(0x0050, "Naga Hex V2", CABLE, 0),
    m(0x0053, "Naga Chroma", CABLE, 0),
    m(0x0054, "DeathAdder 3500", CABLE, 0),
    m(0x0059, "Lancehead", CABLE, 0),
    m(0x005A, "Lancehead", DONGLE, 0),
    m(0x005B, "Abyssus V2", CABLE, 0),
    m(0x005C, "DeathAdder Elite", CABLE, 0),
    m(0x005E, "Abyssus 2000", CABLE, 0),
    m(0x005F, "DeathAdder 2000", CABLE, 0),
    m(0x0060, "Lancehead TE", CABLE, 0),
    m(0x0062, "Atheris", DONGLE, 0),
    m(0x0064, "Basilisk", CABLE, 0),
    m(0x0065, "Basilisk Essential", CABLE, 0),
    m(0x0067, "Naga Trinity", CABLE, 0),
    m(0x006A, "Abyssus Elite D.Va Edition", CABLE, 0),
    m(0x006B, "Abyssus Essential", CABLE, 0),
    m(0x006C, "Mamba Elite", CABLE, 0),
    m(0x006E, "DeathAdder Essential", CABLE, 0),
    m(0x006F, "Lancehead", DONGLE, 0),
    m(0x0070, "Lancehead", CABLE, 0),
    m(0x0071, "DeathAdder Essential White Edition", CABLE, 0),
    m(0x0072, "Mamba", DONGLE, 0),
    m(0x0073, "Mamba", CABLE, 0),
    m(0x0077, "Pro Click", DONGLE, 0),
    m(0x0078, "Viper", CABLE, 0),
    m(0x007A, "Viper Ultimate", CABLE, 0),
    m(0x007B, "Viper Ultimate", DONGLE, 0),
    m(0x007C, "DeathAdder V2 Pro", CABLE, 0),
    m(0x007D, "DeathAdder V2 Pro", DONGLE, 0),
    m(0x0080, "Pro Click", CABLE, 0),
    m(0x0083, "Basilisk X HyperSpeed", DONGLE, 0),
    m(0x0084, "DeathAdder V2", CABLE, 0),
    m(0x0085, "Basilisk V2", CABLE, 0),
    m(0x0086, "Basilisk Ultimate", CABLE, 0),
    m(0x0088, "Basilisk Ultimate", DONGLE, 0),
    m(0x008A, "Viper Mini", CABLE, 0),
    m(0x008C, "DeathAdder V2 Mini", CABLE, 0),
    m(0x008D, "Naga Left Handed 2020", CABLE, 0),
    m(0x008F, "Naga Pro", CABLE, 0),
    m(0x0090, "Naga Pro", DONGLE, 0),
    m(0x0091, "Viper 8K", CABLE, 0),
    m(0x0094, "Orochi V2", DONGLE, 0),
    m(0x0096, "Naga X", CABLE, 0),
    m(0x0098, "DeathAdder Essential 2021", CABLE, 0),
    m(0x0099, "Basilisk V3", CABLE, 0),
    m(0x009A, "Pro Click Mini", DONGLE, 0),
    m(0x009C, "DeathAdder V2 X HyperSpeed", DONGLE, 0),
    m(0x009E, "Viper Mini SE", CABLE, 0),
    m(0x009F, "Viper Mini SE", DONGLE, 0),
    m(0x00A1, "DeathAdder V2 Lite", CABLE, 0),
    m(0x00A3, "Cobra", CABLE, 0),
    m(0x00A5, "Viper V2 Pro", CABLE, 0),
    m(0x00A6, "Viper V2 Pro", DONGLE, 0),
    m(0x00A7, "Naga V2 Pro", CABLE, 0),
    m(0x00A8, "Naga V2 Pro", DONGLE, 0),
    m(0x00AA, "Basilisk V3 Pro", CABLE, 0),
    m(0x00AB, "Basilisk V3 Pro", DONGLE, 0),
    m(0x00AF, "Cobra Pro", CABLE, 0),
    m(0x00B0, "Cobra Pro", DONGLE, 0),
    m(0x00B2, "DeathAdder V3", CABLE, 0),
    m(0x00B4, "Naga V2 HyperSpeed", DONGLE, 0),
    m(0x00B6, "DeathAdder V3 Pro", CABLE, 0),
    m(0x00B7, "DeathAdder V3 Pro", DONGLE, 0),
    m(0x00B8, "Viper V3 HyperSpeed", DONGLE, 0),
    m(0x00B9, "Basilisk V3 X HyperSpeed", DONGLE, 0),
    m(0x00C0, "Viper V3 Pro", CABLE, 0),
    m(0x00C1, "Viper V3 Pro", DONGLE, 0),
    m(0x00C2, "DeathAdder V3 Pro", CABLE, 0),
    m(0x00C3, "DeathAdder V3 Pro", DONGLE, 0),
    m(0x00C4, "DeathAdder V3 HyperSpeed", CABLE, 0),
    m(0x00C5, "DeathAdder V3 HyperSpeed", DONGLE, 0),
    m(0x00C7, "Pro Click V2 Vertical Edition", CABLE, 0),
    m(0x00C8, "Pro Click V2 Vertical Edition", DONGLE, 0),
    m(0x00CB, "Basilisk V3 35K", CABLE, 0),
    m(0x00CC, "Basilisk V3 Pro 35K", CABLE, 0),
    m(0x00CD, "Basilisk V3 Pro 35K", DONGLE, 0),
    m(0x00D0, "Pro Click V2", CABLE, 0),
    m(0x00D1, "Pro Click V2", DONGLE, 0),
    m(0x00D3, "Basilisk Mobile", CABLE, 0),
    m(0x00D4, "Basilisk Mobile", DONGLE, 0),
    m(0x00D6, "Basilisk V3 Pro 35K Phantom Green Edition", CABLE, 0),
    m(0x00D7, "Basilisk V3 Pro 35K Phantom Green Edition", DONGLE, 0),
    m(0x00DA, "Cobra HyperSpeed", CABLE, 0),
    m(0x00DB, "Cobra HyperSpeed", DONGLE, 0),
    m(0x00DE, "Viper V3 Pro SE", CABLE, 0),
    m(0x00DF, "Viper V3 Pro SE", DONGLE, 0),
    m(0x00E0, "Orochi V2 2026", DONGLE, 0),
];

const fn usb_ids<const N: usize>(mice: &[Mouse; N]) -> [(u16, u16); N] {
    let mut out = [(0u16, 0u16); N];
    let mut i = 0;
    while i < N {
        out[i] = (VID, mice[i].pid);
        i += 1;
    }
    out
}

static PROVEN_IDS: [(u16, u16); PROVEN_MICE.len()] = usb_ids(&PROVEN_MICE);
static OTHER_IDS: [(u16, u16); OTHER_MICE.len()] = usb_ids(&OTHER_MICE);
static VIPER_HS_IDS: [(u16, u16); VIPER_HS_MICE.len()] = usb_ids(&VIPER_HS_MICE);
static BASILISK_IDS: [(u16, u16); BASILISK_MICE.len()] = usb_ids(&BASILISK_MICE);

// ---------------------------------------------------------------- settings beyond DPI and polling

/// One setting command of the mouse, with the `Extra`s it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Group {
    Sleep,
    LowPower,
    Lift,
    Angle,
    /// The three lights on the dongle.
    Leds,
    Dimming,
    WheelMode,
    WheelAccel,
    SmartReel,
}

/// Value of "angle_fix" (not the slider "angle" of other mice: this one can be off) when the angle correction is off (an angle is 0..44, or 212..255 for -44..-1).
pub const ANGLE_OFF: u16 = 256;
const LED_KEYS: [&str; 3] = ["led1", "led2", "led3"];

/// Synapse's slider: 1..15 minutes. The wire value is in seconds.
const SLEEP: &[(u16, &str)] = &[
    (60, "1 menit"), (120, "2 menit"), (180, "3 menit"), (240, "4 menit"), (300, "5 menit"), (360, "6 menit"),
    (420, "7 menit"), (480, "8 menit"), (540, "9 menit"), (600, "10 menit"), (660, "11 menit"), (720, "12 menit"),
    (780, "13 menit"), (840, "14 menit"), (900, "15 menit"),
];
/// Percent, Synapse's slider: 5..100 by 5.
const LOW_POWER: &[(u16, &str)] = &[
    (5, "5%"), (10, "10%"), (15, "15%"), (20, "20%"), (25, "25%"), (30, "30%"), (35, "35%"), (40, "40%"), (45, "45%"),
    (50, "50%"), (55, "55%"), (60, "60%"), (65, "65%"), (70, "70%"), (75, "75%"), (80, "80%"), (85, "85%"), (90, "90%"),
    (95, "95%"), (100, "100%"),
];
const LOD: &[(u16, &str)] = &[(1, "Rendah"), (2, "Sedang"), (3, "Tinggi")];
const LED: &[(u16, &str)] = &[(0, "Mati"), (1, "Baterai"), (2, "Kualitas sinyal"), (3, "Polling rate"), (4, "Stage DPI")];
const DIMMING: &[(u16, &str)] = &[(0, "Mati"), (1, "50%"), (2, "25%")];
const WHEEL: &[(u16, &str)] = &[(0, "Bergerigi"), (1, "Bebas"), (2, "Bergerigi halus")];
/// -44..44 degrees as the mouse stores them (negative = value + 256).
pub const ANGLE: &[(u16, &str)] = &[
    (ANGLE_OFF, "Mati"),
    (212, "-44°"), (213, "-43°"), (214, "-42°"), (215, "-41°"), (216, "-40°"), (217, "-39°"), (218, "-38°"), (219, "-37°"),
    (220, "-36°"), (221, "-35°"), (222, "-34°"), (223, "-33°"), (224, "-32°"), (225, "-31°"), (226, "-30°"), (227, "-29°"),
    (228, "-28°"), (229, "-27°"), (230, "-26°"), (231, "-25°"), (232, "-24°"), (233, "-23°"), (234, "-22°"), (235, "-21°"),
    (236, "-20°"), (237, "-19°"), (238, "-18°"), (239, "-17°"), (240, "-16°"), (241, "-15°"), (242, "-14°"), (243, "-13°"),
    (244, "-12°"), (245, "-11°"), (246, "-10°"), (247, "-9°"), (248, "-8°"), (249, "-7°"), (250, "-6°"), (251, "-5°"),
    (252, "-4°"), (253, "-3°"), (254, "-2°"), (255, "-1°"), (0, "0°"), (1, "1°"), (2, "2°"), (3, "3°"), (4, "4°"), (5, "5°"),
    (6, "6°"), (7, "7°"), (8, "8°"), (9, "9°"), (10, "10°"), (11, "11°"), (12, "12°"), (13, "13°"), (14, "14°"), (15, "15°"),
    (16, "16°"), (17, "17°"), (18, "18°"), (19, "19°"), (20, "20°"), (21, "21°"), (22, "22°"), (23, "23°"), (24, "24°"),
    (25, "25°"), (26, "26°"), (27, "27°"), (28, "28°"), (29, "29°"), (30, "30°"), (31, "31°"), (32, "32°"), (33, "33°"),
    (34, "34°"), (35, "35°"), (36, "36°"), (37, "37°"), (38, "38°"), (39, "39°"), (40, "40°"), (41, "41°"), (42, "42°"),
    (43, "43°"), (44, "44°"),
];

const fn extra(key: &'static str, label: &'static str, options: &'static [(u16, &'static str)]) -> Extra {
    Extra { key, label, options }
}

const X_LOD: Extra = extra("lod", "Lift-off distance", LOD);
const X_SLEEP: Extra = extra("sleep", "Tidur setelah", SLEEP);
const X_LOW_POWER: Extra = extra("low_power", "Hemat daya saat baterai di bawah", LOW_POWER);
const X_LED1: Extra = extra("led1", "Lampu dongle 1", LED);
const X_LED2: Extra = extra("led2", "Lampu dongle 2", LED);
const X_LED3: Extra = extra("led3", "Lampu dongle 3", LED);

static EXTRAS: [Extra; 6] = [X_LOD, X_SLEEP, X_LOW_POWER, X_LED1, X_LED2, X_LED3];
static EXTRAS_VIPER_HS: [Extra; 4] = [X_LOD, extra("angle_fix", "Koreksi sudut", ANGLE), X_SLEEP, X_LOW_POWER];
static EXTRAS_BASILISK: [Extra; 7] = [
    X_LOD,
    extra("wheel_mode", "Mode roda scroll", WHEEL),
    extra("wheel_accel", "Akselerasi scroll", TOGGLE),
    extra("smart_reel", "Smart-Reel (roda bebas otomatis)", TOGGLE),
    X_SLEEP,
    X_LOW_POWER,
    extra("dimming", "Redupkan lampu otomatis", DIMMING),
];

// ---------------------------------------------------------------- models

/// Scroll up / down: Synapse does not offer "switch the wheel mode" there.
const WHEEL_IDS: [u8; 2] = [9, 10];

const ONBOARD: Onboard = Onboard {
    remappable: &[1, 2, 3, 4, 6, 7],
    button_actions: keys::ACTIONS,
    stages_editable: true,
    // no DPI button that can be changed
    button_labels: &["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "", "Scroll atas", "Scroll bawah"],
    ..NO_ONBOARD
};
const ONBOARD_BASILISK: Onboard = Onboard {
    lighting: Some(Lighting { stage_colors: false, effects: EFFECTS, brightness: (1, 100), speed: (1, 3) }),
    remappable: &[1, 2, 3, 4, 5, 6, 7],
    button_actions: keys::ACTIONS_BASILISK,
    macro_slots: keys::MACRO_SLOTS as u8,
    macro_min_events: keys::MACRO_MIN_EVENTS as u8,
    macro_max_events: keys::MACRO_MAX_EVENTS as u8,
    macro_max_delay: u16::MAX,
    macro_modes: &[0],
    macro_max_count: keys::MACRO_MAX_COUNT,
    macro_readable: true,
    stages_editable: true,
    button_labels: &["Kiri", "Kanan", "Tengah", "Belakang", "Depan", "Tombol jempol (paddle)", "Scroll atas", "Scroll bawah"],
    profiles: 5,
    ..NO_ONBOARD
};

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi_max: u16,
    extras: &'static [Extra],
    onboard: Onboard,
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max,
        dpi_step: 50,
        rates_hz: &RATES_HZ,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: MAX_STAGES as u8,
        scroll_reverse: false,
        buttons: true,
        macros: onboard.macro_slots > 0,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard,
        // Synapse is noticed through the device itself (driver mode), not by process name.
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

const CAPS_MODELS: &[&str] = &[
    "Razer DeathAdder V4 Pro",
    "Razer Viper V4 Pro",
    "Razer DeathAdder V4 Pro Carbon Fiber Edition",
    "Razer DeathAdder V4 HyperSpeed",
];
pub static CAPS: Caps = caps("razer", "Razer", CAPS_MODELS, 50000, &EXTRAS, ONBOARD, &PROVEN_IDS);
/// `CAPS` of the DeathAdder V4 HyperSpeed (`NO_8K`): the same but the polling list.
static CAPS_DA_HS: Caps = {
    let mut c = caps("razer", "Razer", CAPS_MODELS, 50000, &EXTRAS, ONBOARD, &PROVEN_IDS);
    c.rates_hz = &RATES_4K;
    c
};
pub static CAPS_VIPER_HS: Caps = {
    let mut c = caps("razer-viper-hs", "Razer Viper V4 HyperSpeed", &["Razer Viper V4 HyperSpeed"], 33000, &EXTRAS_VIPER_HS, ONBOARD, &VIPER_HS_IDS);
    c.rates_hz = &RATES_4K;
    c
};
pub static CAPS_BASILISK: Caps =
    caps("razer-basilisk", "Razer Basilisk V4 Pro", &["Razer Basilisk V4 Pro"], 50000, &EXTRAS_BASILISK, ONBOARD_BASILISK, &BASILISK_IDS);

pub static CAPS_OTHER: Caps = Caps {
    id: "razer-other",
    name: "Razer",
    models: &["Mouse Razer lain (DeathAdder, Viper, Basilisk, Naga, Cobra, Orochi, Pro Click; terdeteksi saja)"],
    verified: false,
    settings: false,
    dpi_min: 0,
    dpi_max: 0,
    dpi_step: 1,
    rates_hz: &[],
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    // detected only
    max_stages: 0,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: NO_ONBOARD,
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &OTHER_IDS,
};

/// One group of Razer mice: its caps, its PIDs, and what may be sent to it.
pub struct Model {
    pub caps: &'static Caps,
    pub mice: &'static [Mouse],
    /// The official configurator of these mice was read; false = detected only, nothing is sent.
    pub proven: bool,
    pub groups: &'static [Group],
    /// Razer button id per Wispmouse slot (left, right, middle, back, forward, extra, wheel up, wheel down); 0 = none.
    pub button_ids: [u8; 8],
    /// Every button id of the mouse, for the backup.
    pub all_buttons: &'static [u8],
    /// Onboard profiles, lighting and macros (Basilisk V4 Pro).
    pub full: bool,
}

pub static PROVEN: Model = Model {
    caps: &CAPS,
    mice: &PROVEN_MICE,
    proven: true,
    groups: &[Group::Lift, Group::Sleep, Group::LowPower, Group::Leds],
    button_ids: [1, 2, 3, 4, 5, 0, 9, 10],
    all_buttons: &[1, 2, 3, 4, 5, 9, 10],
    full: false,
};
pub static VIPER_HS: Model = Model {
    caps: &CAPS_VIPER_HS,
    mice: &VIPER_HS_MICE,
    groups: &[Group::Lift, Group::Angle, Group::Sleep, Group::LowPower],
    ..PROVEN_BASE
};
/// The Basilisk has 13 buttons and the window 8 slots: slot 5 is the thumb paddle (DPI clutch from the factory). The DPI
/// up / down, profile and wheel tilt buttons keep what Synapse gave them.
pub static BASILISK: Model = Model {
    caps: &CAPS_BASILISK,
    mice: &BASILISK_MICE,
    groups: &[Group::Lift, Group::WheelMode, Group::WheelAccel, Group::SmartReel, Group::Sleep, Group::LowPower, Group::Dimming],
    button_ids: [1, 2, 3, 4, 5, 15, 9, 10],
    all_buttons: &[1, 2, 3, 4, 5, 9, 10, 11, 12, 14, 15, 52, 53],
    full: true,
    ..PROVEN_BASE
};
pub static OTHER: Model = Model { caps: &CAPS_OTHER, mice: &OTHER_MICE, proven: false, groups: &[], button_ids: [0; 8], all_buttons: &[], full: false };

const PROVEN_BASE: Model = Model {
    caps: &CAPS,
    mice: &[],
    proven: true,
    groups: &[],
    button_ids: [1, 2, 3, 4, 5, 0, 9, 10],
    all_buttons: &[1, 2, 3, 4, 5, 9, 10],
    full: false,
};

// ---------------------------------------------------------------- frames (pure, tested)

pub fn crc(f: &[u8; LEN]) -> u8 {
    f[2..88].iter().fold(0, |a, &b| a ^ b)
}

/// Request frame as Synapse's `rzDevice25._createDataSend` builds it (args beyond the data size are dropped).
pub fn frame(tid: u8, cmd: Cmd, args: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[1] = tid;
    f[5] = cmd.0;
    f[6] = cmd.1;
    f[7] = cmd.2;
    let n = args.len().min(cmd.0 as usize).min(80);
    f[8..8 + n].copy_from_slice(&args[..n]);
    f[88] = crc(&f);
    f
}

/// What a frame is checked against besides its own bytes: the open mouse, and what it told us it has.
#[derive(Clone, Copy)]
pub struct Gate<'a> {
    pub model: &'static Model,
    pub max_dpi: u16,
    /// Active onboard profile: everything stored per profile goes there only.
    pub profile: u8,
    /// Profiles and lighting regions the mouse listed (Basilisk).
    pub profiles: &'a [u8],
    pub regions: &'a [u8],
    /// Puts back exactly what was read moments ago, when a change failed half way (`UNDO`).
    pub undo: Option<[u8; LEN]>,
    /// 8000 Hz may be set (every proven mouse but `NO_8K`).
    pub eight_k: bool,
}

/// Commands that may put back a value the app itself would not write (a Synapse macro on a button, asymmetric lift-off).
const UNDO: [Cmd; 12] = [
    SET_SLEEP, SET_LOW_POWER, SET_LEDS, SET_DIMMING, SET_TRACKING, SET_LIFT, SET_ANGLE, SET_WHEEL_MODE, SET_WHEEL_ACCEL,
    SET_SMART_REEL, SET_BUTTON, SET_EFFECT,
];

const SENSOR: [u8; 2] = [0, 4]; // class 0, sensor 4 (all six configurators)

/// Every frame this driver may send. Checked right before each write.
pub fn allowed(f: &[u8; LEN], g: &Gate) -> bool {
    let size = f[5] as usize;
    if !(g.model.proven && f[0] == 0 && f[1] <= 30 && f[2..5] == [0, 0, 0] && size <= 80 && f[88] == crc(f) && f[89] == 0) {
        return false;
    }
    let a = &f[8..88];
    let zero_from = |n: usize| a[n..].iter().all(|&b| b == 0);
    let word = |i: usize| u16::from_be_bytes([a[i], a[i + 1]]);
    let long = |i: usize| u32::from_be_bytes([a[i], a[i + 1], a[i + 2], a[i + 3]]);
    let cmd: Cmd = (f[5], f[6], f[7]);
    if g.undo.is_some_and(|u| u[2..88] == f[2..88]) && UNDO.iter().any(|u| (u.1, u.2) == (cmd.1, cmd.2)) {
        return true;
    }
    let full = g.model.full;
    let has = |x: Group| g.model.groups.contains(&x);
    let per_profile = a[0] == g.profile;
    let listed = |o: &[(u16, &str)], v: u16| o.iter().any(|(w, _)| *w == v);
    let dpi_ok = |i: usize| (DPI_MIN..=g.max_dpi).contains(&word(i));
    let ours = |id: u16| (keys::MACRO_ID..keys::MACRO_ID + keys::MACRO_SLOTS as u16).contains(&id);
    match cmd {
        GET_FIRMWARE | GET_MODE => zero_from(0),
        GET_RATE_HS | GET_STAGES => per_profile && zero_from(1),
        SET_RATE_HS => per_profile && RATE_CODE_HS.contains(&a[1]) && (a[1] != 1 || g.eight_k) && zero_from(2),
        GET_BATTERY | GET_CHARGING => a[0] == BATTERY_ID && zero_from(1),
        SET_DPI => per_profile && dpi_ok(1) && dpi_ok(3) && zero_from(5),
        (_, 0x04, 0x06) => {
            let n = a[2] as usize;
            per_profile
                && (1..=MAX_STAGES).contains(&n)
                && size == 3 + 7 * n
                && (1..=n).contains(&(a[1] as usize))
                && (0..n).all(|i| dpi_ok(4 + 7 * i) && dpi_ok(6 + 7 * i) && word(8 + 7 * i) == 0)
                && zero_from(size)
        }
        GET_SLEEP => has(Group::Sleep) && zero_from(0),
        SET_SLEEP => has(Group::Sleep) && listed(SLEEP, word(0)) && zero_from(2),
        GET_LOW_POWER => has(Group::LowPower) && zero_from(0),
        SET_LOW_POWER => has(Group::LowPower) && LOW_POWER.iter().any(|(p, _)| percent_raw(*p) == a[0]) && zero_from(1),
        GET_LEDS => has(Group::Leds) && zero_from(0),
        SET_LEDS => has(Group::Leds) && a[..3].iter().all(|&v| v <= 4) && zero_from(3),
        GET_TRACKING | GET_LIFT => has(Group::Lift) && a[..2] == SENSOR && zero_from(2),
        SET_TRACKING => has(Group::Lift) && a[..3] == [0, 4, 1] && zero_from(3),
        SET_LIFT => has(Group::Lift) && a[..3] == [0, 4, 1] && a[3] <= 2 && zero_from(4),
        GET_ANGLE => has(Group::Angle) && per_profile && zero_from(1),
        SET_ANGLE => has(Group::Angle) && per_profile && a[1] <= 1 && listed(ANGLE, a[2] as u16) && zero_from(3),
        GET_DIMMING => has(Group::Dimming) && per_profile && zero_from(1),
        SET_DIMMING => has(Group::Dimming) && per_profile && a[1] <= 1 && a[2] <= 2 && zero_from(3),
        GET_WHEEL_MODE => has(Group::WheelMode) && per_profile && zero_from(1),
        SET_WHEEL_MODE => has(Group::WheelMode) && per_profile && a[1] <= 2 && zero_from(2),
        GET_WHEEL_ACCEL => has(Group::WheelAccel) && per_profile && zero_from(1),
        SET_WHEEL_ACCEL => has(Group::WheelAccel) && per_profile && a[1] <= 1 && zero_from(2),
        GET_SMART_REEL => has(Group::SmartReel) && per_profile && zero_from(1),
        SET_SMART_REEL => has(Group::SmartReel) && per_profile && a[1] <= 1 && zero_from(2),
        GET_BUTTON => per_profile && g.model.all_buttons.contains(&a[1]) && zero_from(2),
        // never the left button (slot 0) nor the HyperShift layer (third byte 1)
        SET_BUTTON => {
            let acts = g.model.caps.onboard.button_actions;
            let r: Record = std::array::from_fn(|i| a[3 + i]);
            per_profile
                && a[1] != 0
                && g.model.button_ids[1..].contains(&a[1])
                && a[2] == 0
                && !(WHEEL_IDS.contains(&a[1]) && a[3] == keys::WHEEL_MODE)
                && keys::encode(&keys::decode(&r, acts), acts, full) == Ok(r)
                && zero_from(10)
        }
        GET_PROFILES | GET_PROFILE | GET_REGIONS | GET_MACRO_COUNT | GET_MACRO_INFO => full && zero_from(0),
        SET_PROFILE => full && g.profiles.contains(&a[0]) && zero_from(1),
        GET_EFFECT | GET_BRIGHTNESS => full && per_profile && zero_from(1),
        (_, 0x0F, 0x02) => {
            full && per_profile && g.regions.contains(&a[1]) && size >= 6 && effect_ok(&a[2..size]) && zero_from(size)
        }
        SET_BRIGHTNESS => full && per_profile && g.regions.contains(&a[1]) && zero_from(3),
        (_, 0x06, 0x8B) => full && (6..=68).contains(&size) && zero_from(2),
        GET_MACRO_SIZE => full && zero_from(2),
        ALLOC_MACRO => full && ours(word(0)) && (1..=5 * keys::MACRO_MAX_EVENTS as u32).contains(&long(2)) && zero_from(6),
        DELETE_MACRO => full && ours(word(0)) && zero_from(2),
        (_, 0x06, 0x89) => full && (1..=DATA_CHUNK).contains(&(a[6] as usize)) && size == 7 + a[6] as usize && zero_from(7),
        (_, 0x06, 0x09) => {
            full && ours(word(0)) && (1..=DATA_CHUNK).contains(&(a[6] as usize)) && size == 7 + a[6] as usize && zero_from(size)
        }
        (_, 0x06, 0x8C) => full && (7..=6 + NAME_CHUNK).contains(&size) && zero_from(4),
        (_, 0x06, 0x0C) => {
            full && ours(word(0))
                && word(4) as usize == keys::MACRO_NAME_LEN
                && (7..=6 + NAME_CHUNK).contains(&size)
                && word(2) as usize + size - 6 <= keys::MACRO_NAME_LEN
                && zero_from(size)
        }
        _ => false,
    }
}

/// Synapse's chunk sizes for macro data and the macro name block.
const DATA_CHUNK: usize = 72;
const NAME_CHUNK: usize = 64;

#[derive(Debug, PartialEq)]
pub enum Reply {
    /// Status ok: the reply's data bytes (`data size` of them).
    Ok(Vec<u8>),
    /// Our request, other status (busy, not supported, failed, timeout, new command).
    Status(u8),
    /// Not an answer to this request (other transaction id / command).
    Other,
}

/// `r` is the feature report as read (with or without its report ID byte in front).
pub fn parse_reply(q: &[u8; LEN], r: &[u8]) -> Reply {
    let r = if r.len() == LEN + 1 { &r[1..] } else { r };
    if r.len() < LEN || r[1] != q[1] || r[6] != q[6] || r[7] != q[7] {
        return Reply::Other;
    }
    if r[0] != ST_OK {
        return Reply::Status(r[0]);
    }
    let n = (r[5] as usize).min(80);
    Reply::Ok(r[8..8 + n].to_vec())
}

/// How long a mouse gets to answer: the wait before the first read, between reads, reads per send, sends.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    pub first: Duration,
    pub again: Duration,
    pub reads: usize,
    pub sends: usize,
}

/// The control collection as `talk` needs it.
pub trait Port {
    fn send(&mut self, q: &[u8; LEN]) -> Result<(), String>;
    fn answer(&mut self) -> Result<Vec<u8>, String>;
    fn wait(&mut self, d: Duration) {
        sleep(d);
    }
}

impl Port for hid::Device {
    fn send(&mut self, q: &[u8; LEN]) -> Result<(), String> {
        self.set_feature(0, q)
    }
    fn answer(&mut self) -> Result<Vec<u8>, String> {
        self.get_feature(0)
    }
}

/// Why a request has no data.
#[derive(Debug, PartialEq)]
pub enum Fault {
    Io(String),
    /// No answer to this request came back.
    Silent,
    NotSupported,
    /// The mouse refused a write (status 3).
    Failed,
}

/// One request and its answer. Until the mouse has answered, a read returns what was there before: the previous answer,
/// one meant for another program, or our own request still marked new or busy. A receiver passes the request on by radio
/// first, so that lasts up to 60 ms. All of these mean "not yet": read again. Sent again only when the reads run out, or
/// when the mouse says that the request failed or timed out.
pub fn talk(p: &mut impl Port, q: &[u8; LEN], pace: Pace) -> Result<Vec<u8>, Fault> {
    let write = q[7] & 0x80 == 0;
    let mut refused = false;
    for _ in 0..pace.sends {
        p.send(q).map_err(Fault::Io)?;
        refused = false;
        for i in 0..pace.reads {
            p.wait(if i == 0 { pace.first } else { pace.again });
            match parse_reply(q, &p.answer().map_err(Fault::Io)?) {
                Reply::Ok(d) => return Ok(d),
                Reply::Status(ST_NOT_SUPPORTED) => return Err(Fault::NotSupported),
                Reply::Status(s @ (ST_FAILED | ST_TIMEOUT)) => {
                    refused = write && s == ST_FAILED;
                    break;
                }
                Reply::Status(_) | Reply::Other => {}
            }
        }
    }
    Err(if refused { Fault::Failed } else { Fault::Silent })
}

/// One read request for the mouse report, as text: when which answer came. Of an answer to another request (another
/// program's) only the length and the header are shown (up to the command), no data. True = answered.
pub fn probe(p: &mut impl Port, q: &[u8; LEN]) -> Result<(bool, String), String> {
    p.send(q)?;
    let start = Instant::now();
    let mut seen: Vec<(String, u128)> = Vec::new();
    let mut ok = false;
    for _ in 0..25 {
        p.wait(Duration::from_millis(15));
        let raw = p.answer()?;
        let reply = parse_reply(q, &raw);
        let what = match &reply {
            Reply::Ok(d) => d.iter().take(24).map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "),
            Reply::Status(s) => format!("status {s}"),
            Reply::Other => {
                let head = if raw.len() == LEN + 1 { 9 } else { 8 };
                let head: Vec<String> = raw.iter().take(head).map(|b| format!("{b:02X}")).collect();
                format!("bukan jawaban ini, {} byte: {}", raw.len(), head.join(" "))
            }
        };
        if seen.last().is_none_or(|(w, _)| *w != what) {
            seen.push((what, start.elapsed().as_millis()));
        }
        ok = matches!(reply, Reply::Ok(_));
        if ok || matches!(reply, Reply::Status(ST_FAILED | ST_TIMEOUT | ST_NOT_SUPPORTED)) {
            break;
        }
    }
    let list: Vec<String> = seen.iter().map(|(w, ms)| format!("{w} ({ms} ms)")).collect();
    Ok((ok, format!("{:02X}/{:02X} id {:02X}: {}", q[6], q[7], q[1], list.join(", "))))
}

/// The reads of the mouse report: `alive` (twice, the first request may only wake the mouse), then `rest`; a mouse that
/// stays silent is asked `other` instead. True = the connection broke.
pub fn probe_all(p: &mut impl Port, alive: [u8; LEN], rest: &[[u8; LEN]], other: &[[u8; LEN]]) -> (String, bool) {
    let mut out = String::new();
    let mut ask = |q: &[u8; LEN]| match probe(p, q) {
        Ok((ok, line)) => {
            out += &format!("{line}\n");
            Some(ok)
        }
        Err(e) => {
            out += &format!("gagal: {e}\n");
            None
        }
    };
    let up = ask(&alive).and_then(|ok| if ok { Some(true) } else { ask(&alive) });
    let gone = up.is_none_or(|up| if up { rest } else { other }.iter().any(|q| ask(q).is_none()));
    (out, gone)
}

/// Razer's own programs that run now, for the mouse report: they can hold the mouse.
pub fn apps_line() -> String {
    let apps: Vec<String> = crate::winutil::processes().into_iter().filter(|n| n.to_lowercase().contains("razer")).collect();
    format!("Program Razer yang jalan: {}\n", if apps.is_empty() { "tidak ada".into() } else { apps.join(", ") })
}

/// Battery reply `[battery id, level 0..255]` (Synapse: level * 100 / 255; only 255 = no reading, 0 is a real 0 %)
/// and charging reply `[battery id, status]` (1 = charging, 4 = fast charging).
pub fn parse_battery(level: &[u8], charging: Option<&[u8]>) -> Battery {
    let raw = level.get(1).copied().unwrap_or(255);
    let percent = (raw != 255).then_some((raw as u16 * 100 / 255) as u8);
    let charging = charging.and_then(|c| c.get(1)).is_some_and(|s| matches!(s, 1 | 4));
    Battery { percent, charging, ..Battery::now() }
}

/// High-speed wire code -> rate index (0 = not one of ours, e.g. 250 Hz).
pub fn rate_idx(code: u8) -> u8 {
    RATE_CODE_HS.iter().position(|&c| c == code).map_or(0, |i| i as u8 + 1)
}

/// Percent -> the byte of the low power limit (Synapse: ceil(p / 100 * 255)).
fn percent_raw(p: u16) -> u8 {
    (p as u32 * 255).div_ceil(100).min(255) as u8
}

/// The DPI stages of one profile: `[profile, active, count, count * (id, X, Y, Z)]`, big endian.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stages {
    /// 1-based position of the active stage.
    pub active: u8,
    /// (id, X, Y)
    pub list: Vec<(u8, u16, u16)>,
}

pub fn parse_stages(d: &[u8]) -> Option<Stages> {
    let n = *d.get(2)? as usize;
    let list = d.get(3..3 + 7 * n)?;
    let be = |s: &[u8], i: usize| u16::from_be_bytes([s[i], s[i + 1]]);
    let s = Stages { active: d[1], list: list.chunks_exact(7).map(|s| (s[0], be(s, 1), be(s, 3))).collect() };
    ((1..=MAX_STAGES).contains(&n) && (1..=n).contains(&(s.active as usize))).then_some(s)
}

/// A command with its arguments, ready for `frame`.
pub type Write = (Cmd, Vec<u8>);

/// Synapse's order: the active DPI first, then the stage table (Z always 0).
fn stage_writes(profile: u8, s: &Stages) -> Vec<Write> {
    let (_, x, y) = s.list[s.active as usize - 1];
    let mut live = vec![profile];
    live.extend([x, y, 0].iter().flat_map(|v| v.to_be_bytes()));
    let mut table = vec![profile, s.active, s.list.len() as u8];
    for (id, x, y) in &s.list {
        table.push(*id);
        table.extend([*x, *y, 0].iter().flat_map(|v| v.to_be_bytes()));
    }
    vec![(SET_DPI, live), (sized(SET_STAGES, table.len()), table)]
}

// ---------------------------------------------------------------- settings groups (pure, tested)

impl Group {
    /// The reads of this setting and the shortest answer to each.
    fn reads(self, p: u8) -> Vec<(Write, usize)> {
        let s = SENSOR.to_vec();
        match self {
            Group::Sleep => vec![((GET_SLEEP, vec![]), 2)],
            Group::LowPower => vec![((GET_LOW_POWER, vec![]), 1)],
            Group::Lift => vec![((GET_TRACKING, s.clone()), 3), ((GET_LIFT, s), 4)],
            Group::Angle => vec![((GET_ANGLE, vec![p]), 3)],
            Group::Leds => vec![((GET_LEDS, vec![]), 3)],
            Group::Dimming => vec![((GET_DIMMING, vec![p]), 3)],
            Group::WheelMode => vec![((GET_WHEEL_MODE, vec![p]), 2)],
            Group::WheelAccel => vec![((GET_WHEEL_ACCEL, vec![p]), 2)],
            Group::SmartReel => vec![((GET_SMART_REEL, vec![p]), 2)],
        }
    }

    fn keys(self) -> &'static [&'static str] {
        match self {
            Group::Sleep => &["sleep"],
            Group::LowPower => &["low_power"],
            Group::Lift => &["lod"],
            Group::Angle => &["angle_fix"],
            Group::Leds => &LED_KEYS,
            Group::Dimming => &["dimming"],
            Group::WheelMode => &["wheel_mode"],
            Group::WheelAccel => &["wheel_accel"],
            Group::SmartReel => &["smart_reel"],
        }
    }

    /// The values the answers hold; a state this app has no name for gives None.
    fn parse(self, r: &[Vec<u8>]) -> Vec<Option<u16>> {
        let a = &r[0];
        match self {
            Group::Sleep => vec![Some(u16::from_be_bytes([a[0], a[1]]))],
            Group::LowPower => vec![Some(a[0] as u16 * 100 / 255)],
            // smart tracking on, symmetric mode (1), distance 0..2
            Group::Lift => vec![(a[2] == 1 && r[1][2] == 1).then_some(r[1][3] as u16 + 1)],
            Group::Angle => vec![match a[1] {
                0 => Some(ANGLE_OFF),
                1 => Some(a[2] as u16),
                _ => None,
            }],
            Group::Leds => a[..3].iter().map(|&v| Some(v as u16)).collect(),
            Group::Dimming => vec![match (a[1], a[2]) {
                (0, _) => Some(0),
                (1, m @ 0..=1) => Some(m as u16 + 1),
                _ => None,
            }],
            Group::WheelMode | Group::WheelAccel | Group::SmartReel => vec![Some(a[1] as u16)],
        }
    }

    /// The writes for `v` (one value per key; None = as the mouse has it), from the answers read just before.
    fn writes(self, p: u8, v: &[Option<u16>], r: &[Vec<u8>]) -> Vec<Write> {
        let a = &r[0];
        let one = v[0].unwrap_or(0);
        match self {
            Group::Sleep => vec![(SET_SLEEP, one.to_be_bytes().to_vec())],
            Group::LowPower => vec![(SET_LOW_POWER, vec![percent_raw(one)])],
            Group::Lift => {
                let mut w = vec![(SET_LIFT, vec![SENSOR[0], SENSOR[1], 1, one as u8 - 1])];
                if a[2] != 1 {
                    w.insert(0, (SET_TRACKING, vec![SENSOR[0], SENSOR[1], 1]));
                }
                w
            }
            // off keeps the stored angle
            Group::Angle if one == ANGLE_OFF => vec![(SET_ANGLE, vec![p, 0, a[2]])],
            Group::Angle => vec![(SET_ANGLE, vec![p, 1, one as u8])],
            Group::Leds => vec![(SET_LEDS, (0..3).map(|i| v[i].map_or(a[i], |x| x as u8)).collect())],
            // off keeps the stored level
            Group::Dimming if one == 0 => vec![(SET_DIMMING, vec![p, 0, a[2]])],
            Group::Dimming => vec![(SET_DIMMING, vec![p, 1, one as u8 - 1])],
            Group::WheelMode => vec![(SET_WHEEL_MODE, vec![p, one as u8])],
            Group::WheelAccel => vec![(SET_WHEEL_ACCEL, vec![p, one as u8])],
            Group::SmartReel => vec![(SET_SMART_REEL, vec![p, one as u8])],
        }
    }

    /// The writes that put the answers back.
    fn restore(self, r: &[Vec<u8>]) -> Vec<Write> {
        let set = match self {
            Group::Sleep => SET_SLEEP,
            Group::LowPower => SET_LOW_POWER,
            Group::Lift => return vec![(SET_LIFT, r[1][..4].to_vec()), (SET_TRACKING, r[0][..3].to_vec())],
            Group::Angle => SET_ANGLE,
            Group::Leds => SET_LEDS,
            Group::Dimming => SET_DIMMING,
            Group::WheelMode => SET_WHEEL_MODE,
            Group::WheelAccel => SET_WHEEL_ACCEL,
            Group::SmartReel => return vec![(SET_SMART_REEL, r[0][..2].to_vec())],
        };
        vec![(set, r[0][..set.0 as usize].to_vec())]
    }
}

/// What the mouse answered in one go. A setting it did not answer (not supported, cable) is missing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    pub stages: Stages,
    /// Polling wire code; None = the mouse has no high-speed polling command.
    pub rate: Option<u8>,
    pub groups: Vec<(Group, Vec<Vec<u8>>)>,
}

/// The shared model of what the mouse holds. A value that is not one of the choices is left out ("?" in the window,
/// never written back).
pub fn settings_of(c: &Caps, h: &Held) -> Settings {
    let mut dpi = DEFAULT_SETTINGS.dpi;
    dpi.fill(0);
    for (d, (_, x, _)) in dpi.iter_mut().zip(&h.stages.list) {
        *d = *x;
    }
    let mut extras = BTreeMap::new();
    for (g, r) in &h.groups {
        for (k, v) in g.keys().iter().zip(g.parse(r)) {
            let listed = |v: &u16| c.extras.iter().any(|x| x.key == *k && x.accepts(*v));
            if let Some(v) = v.filter(listed) {
                extras.insert(k.to_string(), v);
            }
        }
    }
    Settings {
        rate_idx: h.rate.map(rate_idx).filter(|&i| i as usize <= c.rates_hz.len()).unwrap_or(KEEP),
        dpi_count: h.stages.list.len() as u8,
        active_stage: h.stages.active,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras,
    }
}

/// One change: what to send, and what puts the old value back.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub write: Vec<Write>,
    pub undo: Vec<Write>,
}

/// Decides what to write. `new` is a full target (window Apply, preset, undo, per-app profile, or the worker's
/// one-field change built on fresh_settings) and is written as given; `h` is what the mouse said in this same apply.
/// A setting is written only when `new` differs from the mouse: one that is equal is neither checked nor written (so a
/// 250 Hz rate or an off-step DPI left by Synapse does not block changing another one). `rate_idx` 0 in `new` is `KEEP`
/// (the window shows an unknown rate as 0), and an extra missing in `new` is left as it is.
pub fn plan(c: &Caps, max_dpi: u16, profile: u8, new: &Settings, h: &Held) -> Result<Vec<Step>, String> {
    let cur = settings_of(c, h);
    let count = new.dpi_count as usize;
    if !(1..=MAX_STAGES).contains(&count) {
        return Err(format!("jumlah stage DPI harus 1..{MAX_STAGES}"));
    }
    if new.active_stage < 1 || new.active_stage > new.dpi_count {
        return Err(format!("stage aktif harus 1..{}", new.dpi_count));
    }
    if new.scroll_reversed != cur.scroll_reversed {
        return Err("setting itu belum didukung untuk Razer".into());
    }
    if new.debounce_ms > c.debounce_max && new.debounce_ms != cur.debounce_ms {
        return Err(format!("debounce maksimal {} ms", c.debounce_max));
    }
    let mut steps = Vec::new();

    let mut want = h.stages.clone();
    want.active = new.active_stage;
    if count != want.list.len() {
        // Synapse numbers the stages it keeps from 0 again; a stage that is added (0 here) must bring its own DPI
        want.list.resize(count, (0, 0, 0));
        want.list.iter_mut().enumerate().for_each(|(i, s)| s.0 = i as u8);
    }
    for (i, s) in want.list.iter_mut().enumerate() {
        let d = new.dpi[i];
        if d != cur.dpi[i] || s.1 == 0 {
            if d < c.dpi_min || d > max_dpi || d % c.dpi_step != 0 {
                return Err(format!("DPI stage {} harus {}..{} kelipatan {}", i + 1, c.dpi_min, max_dpi, c.dpi_step));
            }
            (s.1, s.2) = (d, d);
        }
    }
    if want != h.stages {
        steps.push(Step { write: stage_writes(profile, &want), undo: stage_writes(profile, &h.stages) });
    }

    let r = new.rate_idx;
    if r != KEEP && r != cur.rate_idx {
        let code = *RATE_CODE_HS.get(r as usize - 1).filter(|_| r as usize <= c.rates_hz.len()).ok_or("polling rate tidak valid")?;
        let old = h.rate.ok_or("polling rate itu tidak didukung mouse ini")?;
        let undo = if RATE_CODE_HS.contains(&old) { vec![(SET_RATE_HS, vec![profile, old])] } else { vec![] };
        steps.push(Step { write: vec![(SET_RATE_HS, vec![profile, code])], undo });
    }

    for (k, v) in &new.extras {
        let Some(x) = c.extras.iter().find(|x| x.key == k) else { return Err(format!("setting {k} tidak dikenal")) };
        if !x.accepts(*v) {
            return Err(format!("nilai {v} tidak valid untuk {}", x.label));
        }
        // the dongle's lights do not exist on the cable: a preset made on the dongle still applies there
        let there = h.groups.iter().any(|(g, _)| g.keys().contains(&x.key));
        if !there && !LED_KEYS.contains(&x.key) {
            return Err(format!("{} tidak terbaca dari mouse ini", x.label));
        }
    }
    for (g, raw) in &h.groups {
        let want: Vec<Option<u16>> = g.keys().iter().map(|k| new.extras.get(*k).copied()).collect();
        let differs = g.keys().iter().zip(&want).any(|(k, v)| v.is_some() && *v != cur.extras.get(*k).copied());
        if differs {
            steps.push(Step { write: g.writes(profile, &want, raw), undo: g.restore(raw) });
        }
    }
    Ok(steps)
}

// ---------------------------------------------------------------- lighting (pure, tested)

const FX_STATIC: u8 = 1;
const FX_BREATHING: u8 = 2;
const FX_SPECTRUM: u8 = 3;
const FX_WAVE: u8 = 4;
const FX_REACTIVE: u8 = 5;
/// `Light.effect` values that are Synapse's breathing with two / random colours.
const BREATHING_2: u8 = 6;
const BREATHING_RANDOM: u8 = 7;
/// Off is brightness 0, as Synapse does it: the effect stays stored.
const EFFECTS: &[(u8, &str)] = &[
    (0, "Mati"),
    (FX_STATIC, "Statis"),
    (FX_BREATHING, "Breathing"),
    (BREATHING_2, "Breathing 2 warna"),
    (BREATHING_RANDOM, "Breathing warna acak"),
    (FX_SPECTRUM, "Spectrum"),
    (FX_WAVE, "Gelombang"),
    (FX_REACTIVE, "Reaktif"),
];
/// Synapse's default colour and wave speed.
const DEFAULT_COLOR: [u8; 3] = [0, 255, 0];
const WAVE_RATE: u8 = 33;
const REACTIVE_RATE: u8 = 2;

/// Effect bytes (`effect, flags, rate, colour count, colours`) in a form the configurator of the Basilisk writes.
fn effect_ok(e: &[u8]) -> bool {
    e.len() >= 4
        && e.len() == 4 + 3 * e[3] as usize
        && match [e[0], e[1], e[2], e[3]] {
            [FX_STATIC, 0, 0, 1] | [FX_BREATHING, 0, 0, 0..=2] | [FX_SPECTRUM, 0, 0, 0] => true,
            [FX_WAVE, 1..=2, WAVE_RATE, 0] | [FX_REACTIVE, 0, 1..=3, 1] => true,
            _ => false,
        }
}

fn color_text(c: &[u8]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn parse_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii())?;
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// What the lighting answers hold: `effect` = effect, flags, rate, count, colours; `bright` 0..255.
#[derive(Clone, Debug, PartialEq)]
pub struct HeldLight {
    pub effect: Vec<u8>,
    pub bright: u8,
}

impl HeldLight {
    /// From the effect and brightness answers (`[profile, region, ...]`).
    pub fn parse(effect: &[u8], bright: &[u8]) -> Option<HeldLight> {
        let n = *effect.get(5)? as usize;
        Some(HeldLight { effect: effect.get(2..6 + 3 * n)?.to_vec(), bright: *bright.get(2)? })
    }
}

pub fn light_of(h: &HeldLight) -> Light {
    let e = &h.effect;
    let mut colors: Vec<Option<String>> = e[4..].chunks_exact(3).take(2).map(|c| Some(color_text(c))).collect();
    if colors.is_empty() {
        colors.push(None);
    }
    let effect = match (e[0], e[3]) {
        _ if h.bright == 0 => Some(0),
        (FX_BREATHING, 0) => Some(BREATHING_RANDOM),
        (FX_BREATHING, 2) => Some(BREATHING_2),
        (f @ FX_STATIC..=FX_REACTIVE, _) => Some(f),
        _ => None,
    };
    Light {
        colors,
        effect,
        // Synapse: ceil(raw / 255 * 100)
        brightness: (h.bright > 0).then(|| (h.bright as u32 * 100).div_ceil(255) as u8),
        // the mouse stores how long a click glows (1 short .. 3 long)
        speed: (e[0] == FX_REACTIVE && (1..=3).contains(&e[2])).then(|| 4 - e[2]),
    }
}

/// `h` with the parts of `new` that differ from what it shows.
pub fn plan_light(h: &HeldLight, new: &Light) -> Result<HeldLight, String> {
    let cur = light_of(h);
    if new.brightness.is_some_and(|b| !(1..=100).contains(&b)) {
        return Err("kecerahan lampu harus 1..100".into());
    }
    if new.speed.is_some_and(|s| !(1..=3).contains(&s)) {
        return Err("kecepatan lampu harus 1..3".into());
    }
    let mut want = h.clone();
    // Synapse: floor(percent / 100 * 255)
    let raw = |p: u8| (p as u32 * 255 / 100) as u8;
    match (new.effect, new.brightness) {
        (Some(0), _) => {
            want.bright = 0;
            return Ok(want); // the stored effect stays
        }
        (None, _) if h.bright == 0 => {}
        (Some(_), b) if h.bright == 0 => want.bright = raw(b.unwrap_or(100)),
        (_, Some(b)) if Some(b) != cur.brightness => want.bright = raw(b),
        _ => {}
    }
    // the effect behind "off" is known too: picking it again only turns the light back on
    let stored = light_of(&HeldLight { bright: 255, ..h.clone() });
    let fx = new.effect.or(stored.effect);
    if fx == stored.effect && new.colors == stored.colors && (new.speed.is_none() || new.speed == stored.speed) {
        return Ok(want);
    }
    let Some(fx) = fx else { return Ok(want) }; // an effect this app does not know stays as it is
    let color = |i: usize| match new.colors.get(i) {
        Some(Some(c)) => parse_color(c).ok_or_else(|| format!("warna {c} tidak valid")),
        _ => Ok(h.effect.get(4 + 3 * i..7 + 3 * i).map_or(DEFAULT_COLOR, |c| [c[0], c[1], c[2]])),
    };
    let one = |f: u8, rate: u8| color(0).map(|c| [&[f, 0, rate, 1], &c[..]].concat());
    want.effect = match fx {
        FX_STATIC => one(FX_STATIC, 0)?,
        FX_BREATHING => one(FX_BREATHING, 0)?,
        BREATHING_2 => [&[FX_BREATHING, 0, 0, 2], &color(0)?[..], &color(1)?[..]].concat(),
        BREATHING_RANDOM => vec![FX_BREATHING, 0, 0, 0],
        FX_SPECTRUM => vec![FX_SPECTRUM, 0, 0, 0],
        // the direction and speed of a wave that already runs are kept
        FX_WAVE if h.effect[0] == FX_WAVE => h.effect.clone(),
        FX_WAVE => vec![FX_WAVE, 1, WAVE_RATE, 0],
        FX_REACTIVE => {
            let old = if h.effect[0] == FX_REACTIVE { h.effect[2].clamp(1, 3) } else { REACTIVE_RATE };
            one(FX_REACTIVE, new.speed.map_or(old, |s| 4 - s))?
        }
        e => return Err(format!("efek lampu {e} tidak dikenal")),
    };
    Ok(want)
}

/// A dongle is left for the cable only when the cable of the same mouse is in and connect() could open it.
pub fn cable_came_in(mice: &[Mouse], on: &Mouse, plugged: &[u16], failed: &[u16]) -> bool {
    on.dongle
        && mice.iter().any(|c| !c.dongle && c.name == on.name && plugged.contains(&c.pid) && !failed.contains(&c.pid))
}

/// `rate_idx` 0 in a request: leave the rate as the mouse has it.
const KEEP: u8 = 0;
/// A proven mouse that sends no answer at all (asleep, out of range of its dongle).
const ASLEEP_MSG: &str = "mouse tidak menjawab (tidur?)";
/// A proven PID is plugged in but has no mouse collection with the 91-byte feature report (connect() cannot talk to it).
const NO_PATH_MSG: &str = "mouse Razer terdeteksi, tapi interface 91 byte tidak ditemukan";

/// Battery reading with the cable taken into account: a mouse on its own USB cable is charging, also when the
/// charging-status read did not answer.
pub fn with_cable(mut b: Battery, cable: bool) -> Battery {
    b.charging |= cable;
    b
}

/// connect() found proven PIDs but opened none: (true = `Connect::Failed`, else `Absent`; the line for State.error).
/// An open error fails with its text; a PID without its 91-byte control collection (e.g. a HyperSpeed dongle B005 /
/// B007 that Windows lists differently) is Absent, so the other drivers still look, but says why instead of a silent
/// "not connected".
fn connect_note(open_err: Option<String>, no_path: bool) -> (bool, Option<String>) {
    match open_err {
        Some(e) => (true, Some(format!("mouse Razer tidak bisa dibuka: {e}"))),
        None => (false, no_path.then(|| NO_PATH_MSG.to_string())),
    }
}

fn is_held_msg(e: Option<&str>) -> bool {
    e.is_some_and(|e| e.starts_with(HELD_PREFIX))
}

/// read_all's error line. `held`: Some = GET_MODE answered (driver mode or not), None = unknown, which keeps a
/// "Synapse holds it" message that is already shown.
/// `asleep`: the DPI read got no answer at all (a sleeping / out-of-range mouse), not a refusal.
fn read_error(held: Option<bool>, dpi_ok: bool, asleep: bool, prev: Option<String>) -> Option<String> {
    match held {
        Some(true) => Some(format!("{HELD_PREFIX}: tutup Synapse untuk mengubah setting")),
        None if is_held_msg(prev.as_deref()) => prev,
        _ if dpi_ok => None,
        _ if asleep => Some(ASLEEP_MSG.into()),
        _ => Some("stage DPI mouse ini belum bisa dibaca (perintah 04 86 tidak dijawab)".into()),
    }
}

// ---------------------------------------------------------------- I/O

#[derive(Debug)]
pub enum XErr {
    Io(String),
    NoReply,
    NotSupported,
    /// The mouse answered that the write failed.
    Failed,
    Refused,
}

impl From<Fault> for XErr {
    fn from(f: Fault) -> XErr {
        match f {
            Fault::Io(e) => XErr::Io(e),
            Fault::Silent => XErr::NoReply,
            Fault::NotSupported => XErr::NotSupported,
            Fault::Failed => XErr::Failed,
        }
    }
}

pub fn err_text(e: XErr, what: &str) -> String {
    match e {
        XErr::NoReply => format!("{what}: mouse tidak merespon (sleep / jauh dari dongle?)"),
        XErr::NotSupported => format!("{what}: tidak didukung mouse ini"),
        XErr::Failed => format!("{what}: ditolak mouse"),
        XErr::Refused => format!("{what}: perintah tidak ada di whitelist"),
        XErr::Io(m) => format!("{what}: {m}"),
    }
}

/// State.limits of a proven mouse: its own DPI max (Synapse DeviceInfo) on the caps' min/step, the same values
/// `plan` accepts. Rates stay the caps' list (cable and dongle offer the same). None = model max not known.
pub fn limits_for(c: &Caps, m: &Mouse) -> Option<Limits> {
    (m.max_dpi > 0).then(|| Limits {
        rates_hz: None,
        dpi_ranges: Some(vec![DpiRange { min: c.dpi_min, max: m.max_dpi - m.max_dpi % c.dpi_step, step: c.dpi_step }]),
        ..Default::default()
    })
}

/// Writes only when GET_MODE answered just before and the mode is not driver mode.
fn mode_allows_write(mode: Result<u8, XErr>) -> Result<(), String> {
    match mode {
        Ok(DRIVER_MODE) => Err(format!("{HELD_PREFIX}: tutup Synapse dulu")),
        Ok(_) => Ok(()),
        Err(e) => Err(format!("{}; tidak ada yang ditulis", err_text(e, "baca device mode"))),
    }
}

/// A cable connect() could not use. `until`: None = until it is pulled out (open / I/O error), Some = until then
/// (no control collection yet, see NO_PATH_RETRY).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Failed {
    pid: u16,
    until: Option<Instant>,
}

/// Drops failures of cables that were pulled out, and timed ones that expired.
fn prune_failed(failed: &mut Vec<Failed>, plugged: &[u16], now: Instant) {
    failed.retain(|f| plugged.contains(&f.pid) && f.until.is_none_or(|t| now < t));
}

fn due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|t| now.duration_since(t) >= DPI_CHECK_EVERY)
}

/// Control collection of `pid`: the mouse collection with the 91-byte feature report. Lists and queries only.
fn config_path(pid: u16) -> Option<String> {
    hid::find_named(VID, pid, PAGE_DESKTOP, Some(USAGE_MOUSE))
        .into_iter()
        .map(|(p, _)| p)
        .find(|p| hid::collection(p).is_some_and(|c| c.feature_len == FEATURE_LEN))
}

const NO_BUTTONS: &str = "Mouse Razer ini belum mendukung atur tombol di Wispmouse (terdeteksi saja).";
const NO_PROFILE: &str = "Profil itu belum ada di mouse. Buat dulu di Razer Synapse.";
const MISMATCH: &str = "read-back tidak cocok dengan yang ditulis";

/// The mouse's own DPI button sends input report 5 `02 xx xx yy yy` (OpenMouse mouse-protocol 66fa8b8, AGPL-3.0, measured on
/// a DeathAdder V2 Pro receiver). Only the signal is used: the stage is then read back as on every other DPI check.
fn is_dpi_report(r: &[u8]) -> bool {
    r.len() >= 4 && r[0] == 0x05 && r[1] == 0x02
}

/// Collections of `pid` that can be read for that report (Windows keeps the mouse and keyboard ones to itself). Read only,
/// nothing is ever written to them.
fn dpi_listeners(pid: u16) -> Vec<hid::Device> {
    hid::collections(VID, pid)
        .into_iter()
        .filter(|(_, c)| c.in_len > 0 && !(c.page == PAGE_DESKTOP && matches!(c.usage, USAGE_MOUSE | 0x06)))
        .filter_map(|(path, _)| hid::Device::open(&path).ok())
        .collect()
}

pub struct Razer {
    model: &'static Model,
    dev: Option<hid::Device>,
    /// See `dpi_listeners` (proven mice only).
    listeners: Vec<hid::Device>,
    /// The mouse in use (set while open; a detected-only mouse has no device).
    mouse: Option<&'static Mouse>,
    tid: u8,
    /// The mouse said battery commands are not supported (wired-only mouse).
    no_battery: bool,
    /// Cable PIDs connect() could not use: they do not count as "the cable came in" while we are on the dongle.
    failed: Vec<Failed>,
    /// Last DPI re-read of a wired-only mouse (see DPI_CHECK_EVERY).
    last_dpi_check: Option<Instant>,
    /// Active onboard profile id, and the ids the mouse listed (always 1 on a mouse with one slot).
    profile: u8,
    profiles: Vec<u8>,
    /// Lighting regions the mouse listed (Basilisk).
    regions: Vec<u8>,
    /// Profiles whose original buttons and light are on disk (`backup`).
    saved: Vec<u8>,
    /// The one frame `allowed` lets through besides the whitelist, see `Gate::undo`.
    undo: Option<[u8; LEN]>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Razer {
    fn default() -> Self {
        Razer::new(&PROVEN)
    }
}

impl Razer {
    pub fn new(model: &'static Model) -> Self {
        Razer {
            model,
            dev: None,
            listeners: Vec::new(),
            mouse: None,
            tid: 0,
            no_battery: false,
            failed: Vec::new(),
            last_dpi_check: None,
            profile: PROFILE,
            profiles: vec![PROFILE],
            regions: Vec::new(),
            saved: Vec::new(),
            undo: None,
            #[cfg(test)]
            sim: None,
        }
    }

    fn next_tid(&mut self) -> u8 {
        if self.tid > 30 {
            self.tid = 0;
        }
        let t = self.tid;
        self.tid += 1;
        t
    }

    fn eight_k(&self) -> bool {
        self.mouse.is_some_and(|m| !NO_8K.contains(&m.pid))
    }

    fn max_dpi(&self) -> u16 {
        match self.mouse {
            Some(m) if m.max_dpi > 0 => m.max_dpi,
            _ => self.model.caps.dpi_max,
        }
    }

    fn allowed(&self, q: &[u8; LEN]) -> bool {
        let g = Gate {
            model: self.model,
            max_dpi: self.max_dpi(),
            profile: self.profile,
            profiles: &self.profiles,
            regions: &self.regions,
            undo: self.undo,
            eight_k: self.eight_k(),
        };
        allowed(q, &g)
    }

    /// There is a mouse to talk to.
    fn live(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    /// One request/answer, Synapse style. An I/O error drops the device (the worker reconnects).
    fn call(&mut self, cx: &Ctx, cmd: Cmd, args: &[u8]) -> Result<Vec<u8>, XErr> {
        let q = frame(self.next_tid(), cmd, args);
        let res = self.exchange(&q);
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

    fn exchange(&mut self, q: &[u8; LEN]) -> Result<Vec<u8>, XErr> {
        // detected-only mice get nothing; proven ones only whitelisted frames
        if !self.allowed(q) {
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
        let dev = self.dev.as_mut().ok_or_else(|| XErr::Io("tidak terhubung".into()))?;
        let is_macro = q[6] == SET_MACRO_DATA.1;
        let pace = Pace {
            first: OUT_IN,
            again: if self.model.full && !is_macro { BETWEEN_IN_BASILISK } else { BETWEEN_IN },
            reads: RETRY_IN,
            sends: if is_macro { RETRY_OUT_MACRO } else { RETRY_OUT },
        };
        Ok(talk(dev, q, pace)?)
    }

    /// `call` with a shortest answer; a shorter one counts as no answer.
    fn read(&mut self, cx: &Ctx, cmd: Cmd, args: &[u8], min: usize) -> Result<Vec<u8>, XErr> {
        self.call(cx, cmd, args).and_then(|d| if d.len() >= min { Ok(d) } else { Err(XErr::NoReply) })
    }

    fn read_firmware(&mut self, cx: &Ctx) -> Option<String> {
        let d = self.call(cx, GET_FIRMWARE, &[]).ok()?;
        (d.len() >= 2).then(|| format!("{}.{}", d[0], d[1]))
    }

    fn read_mode(&mut self, cx: &Ctx) -> Result<u8, XErr> {
        self.read(cx, GET_MODE, &[], 1).map(|d| d[0])
    }

    fn read_stages(&mut self, cx: &Ctx) -> Result<Stages, XErr> {
        let d = self.call(cx, GET_STAGES, &[self.profile])?;
        parse_stages(&d).ok_or(XErr::NoReply)
    }

    /// Stages, polling rate and every setting of this model. Nothing is cached between applies: every apply decides
    /// from its own read. `strict`: a setting that gives no answer fails the read (apply); else it is left out (display).
    fn read_held(&mut self, cx: &Ctx, strict: bool) -> Result<Held, XErr> {
        let stages = self.read_stages(cx)?;
        let rate = match self.read(cx, GET_RATE_HS, &[self.profile], 2) {
            Ok(d) => Some(d[1]),
            Err(XErr::NotSupported) => None,
            Err(e) if strict => return Err(e),
            Err(_) => None,
        };
        let mut groups = Vec::new();
        let cable = self.mouse.is_some_and(|m| !m.dongle);
        for &g in self.model.groups {
            if g == Group::Leds && cable {
                continue; // the lights are on the dongle
            }
            let mut got = Vec::new();
            for ((cmd, args), min) in g.reads(self.profile) {
                match self.call(cx, cmd, &args) {
                    Ok(d) if d.len() >= min => got.push(d),
                    Ok(_) | Err(XErr::NotSupported) => break,
                    Err(e @ XErr::Io(_)) => return Err(e),
                    Err(e) if strict => return Err(e),
                    Err(_) => break,
                }
            }
            if got.len() == g.reads(self.profile).len() {
                groups.push((g, got));
            }
        }
        Ok(Held { stages, rate, groups })
    }

    /// Battery level + charging. Status 5 = wired-only mouse, not asked again.
    fn battery(&mut self, cx: &Ctx) -> Option<Battery> {
        match self.call(cx, GET_BATTERY, &[BATTERY_ID]) {
            Ok(level) => {
                let charging = self.call(cx, GET_CHARGING, &[BATTERY_ID]).ok();
                let cable = self.mouse.is_some_and(|m| !m.dongle);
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

    /// The DPI button changes the stage on the mouse, and the profile button of the Basilisk the profile (input events
    /// are not read yet): read them again. True = answered.
    fn refresh_stage(&mut self, cx: &Ctx) -> bool {
        self.last_dpi_check = Some(Instant::now());
        if self.model.full {
            match self.read(cx, GET_PROFILE, &[], 1) {
                Ok(d) if d[0] != self.profile => {
                    self.read_all(cx);
                    return self.is_open();
                }
                Ok(_) => {}
                Err(_) => return false,
            }
        }
        let Ok(st) = self.read_stages(cx) else { return false };
        let Some(old) = cx.state().settings else { return true };
        let mut new = old.clone();
        new.active_stage = st.active;
        new.dpi_count = st.list.len() as u8;
        for (i, d) in new.dpi.iter_mut().enumerate() {
            *d = st.list.get(i).map_or(0, |s| s.1);
        }
        if new != old {
            let live = |s: &Settings| (s.active_stage, s.dpi[crate::device::State::stage_index(s)]);
            let ev = if live(&new) != live(&old) { Event::DpiButton(st.active) } else { Event::Changed };
            cx.update_event(|s| s.settings = Some(new), ev);
        }
        true
    }

    /// `until`: Some = the failure expires then (no control collection yet), None = until the cable is pulled out.
    fn remember_failed(&mut self, m: &Mouse, until: Option<Instant>) {
        if m.dongle {
            return;
        }
        match self.failed.iter_mut().find(|f| f.pid == m.pid) {
            Some(f) => f.until = until,
            None => self.failed.push(Failed { pid: m.pid, until }),
        }
    }

    /// Profile list and active profile of the Basilisk. False = it did not say.
    fn read_profiles(&mut self, cx: &Ctx) -> bool {
        if !self.model.full {
            return true;
        }
        let ids = match self.read(cx, GET_PROFILES, &[], 2) {
            Ok(d) => d[1..].iter().take(d[0] as usize).copied().filter(|&p| p > 0).collect::<Vec<u8>>(),
            Err(_) => return false,
        };
        match self.read(cx, GET_PROFILE, &[], 1) {
            Ok(d) if ids.contains(&d[0]) => {
                (self.profile, self.profiles) = (d[0], ids);
                true
            }
            _ => false,
        }
    }

    /// Before anything is built on State: the mouse must still be on the profile State shows.
    fn same_profile(&mut self, cx: &Ctx) -> Result<(), String> {
        if !self.model.full {
            return Ok(());
        }
        let now = self.read(cx, GET_PROFILE, &[], 1).map_err(|e| err_text(e, "baca profil"))?[0];
        let shown = cx.state().profile.and_then(|p| self.profiles.get(p as usize - 1).copied());
        if shown == Some(now) && now == self.profile {
            return Ok(());
        }
        self.read_all(cx);
        Err(OTHER_PROFILE.into())
    }

    fn read_record(&mut self, cx: &Ctx, id: u8) -> Result<Record, XErr> {
        let d = self.read(cx, GET_BUTTON, &[self.profile, id, 0], 10)?;
        if d[..3] != [self.profile, id, 0] {
            return Err(XErr::NoReply);
        }
        Ok(std::array::from_fn(|i| d[3 + i]))
    }

    /// The buttons in the window's slots; a slot this mouse does not have shows the stock action.
    fn read_buttons(&mut self, cx: &Ctx) -> [Button; 8] {
        let acts = self.model.caps.onboard.button_actions;
        let mut out = DEFAULT_BUTTONS;
        let mut silent = false;
        for (slot, &id) in self.model.button_ids.iter().enumerate().filter(|(_, id)| **id != 0) {
            let r = if silent { Err(XErr::NoReply) } else { self.read_record(cx, id) };
            silent = matches!(r, Err(XErr::NoReply | XErr::Io(_)));
            out[slot] = r.map_or(UNKNOWN_BUTTON, |r| keys::decode(&r, acts));
        }
        out
    }

    fn read_light(&mut self, cx: &Ctx) -> Result<HeldLight, XErr> {
        let e = self.read(cx, GET_EFFECT, &[self.profile, 0], 6)?;
        let b = self.read(cx, GET_BRIGHTNESS, &[self.profile, 0], 3)?;
        HeldLight::parse(&e, &b).ok_or(XErr::NoReply)
    }

    /// Sends `w` in order, stops at the first one that fails.
    fn send(&mut self, cx: &Ctx, w: &[Write]) -> Result<(), String> {
        for (cmd, args) in w {
            self.call(cx, *cmd, args).map_err(|e| err_text(e, "tulis ke mouse"))?;
        }
        Ok(())
    }

    /// Puts back what was read before a change that failed. Best effort: a mouse that stopped answering keeps what it has.
    fn roll_back(&mut self, cx: &Ctx, w: &[Write]) {
        for (cmd, args) in w {
            self.undo = Some(frame(0, *cmd, args));
            let r = self.call(cx, *cmd, args);
            self.undo = None;
            if matches!(r, Err(XErr::NoReply | XErr::Io(_))) {
                return;
            }
        }
    }

    /// No frame outside the whitelist is found out half way.
    fn check_writes(&self, w: &[Write]) -> Result<(), String> {
        match w.iter().all(|(cmd, args)| self.allowed(&frame(0, *cmd, args))) {
            true => Ok(()),
            false => Err(err_text(XErr::Refused, "tulis ke mouse")),
        }
    }

    /// Saves the buttons and light of the active profile before Wispmouse changes them for the first time since the
    /// mouse was opened. Files are never replaced, and the same content is not saved twice. No file, no write.
    fn backup(&mut self, cx: &Ctx) -> Result<(), String> {
        if self.saved.contains(&self.profile) {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let dir = CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let mut data = serde_json::Map::new();
        for &id in self.model.all_buttons {
            let r = self.read_record(cx, id).map_err(|e| fail(err_text(e, "baca tombol")))?;
            data.insert(format!("button-{id}"), hex(&r).into());
        }
        if self.model.full {
            let l = self.read_light(cx).map_err(|e| fail(err_text(e, "baca lampu")))?;
            data.insert("effect".into(), hex(&l.effect).into());
            data.insert("brightness".into(), hex(&[l.bright]).into());
        }
        let data = serde_json::Value::from(data);
        let name = format!("{}-{:04X}-profil{}-", self.model.caps.id, self.mouse.map_or(0, |m| m.pid), self.profile);
        let same = |p: std::path::PathBuf| {
            let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            old.is_some_and(|o| o["data"] == data)
        };
        let mut had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        if !had.any(|e| e.file_name().to_string_lossy().starts_with(&name) && same(e.path())) {
            let now = crate::history::now();
            let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
            let file = serde_json::json!({ "mouse": self.model.caps.id, "profile": self.profile, "time": now, "data": data });
            std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))?;
        }
        self.saved.push(self.profile);
        Ok(())
    }

    // ---------- macros (Basilisk) ----------

    fn macro_ids(&mut self, cx: &Ctx) -> Result<Vec<u16>, XErr> {
        let d = self.read(cx, GET_MACRO_COUNT, &[], 2)?;
        let total = u16::from_be_bytes([d[0], d[1]]) as usize;
        let mut ids = Vec::new();
        while ids.len() < total {
            let n = (total - ids.len()).min(32);
            let off = (ids.len() as u16).to_be_bytes();
            // the answer repeats the offset, then a size, then the ids
            let d = self.read(cx, sized(GET_MACRO_IDS, 2 * n + 4), &off, 2 * n + 4)?;
            ids.extend(d[4..4 + 2 * n].chunks_exact(2).map(|b| u16::from_be_bytes([b[0], b[1]])));
        }
        Ok(ids)
    }

    fn macro_name(&mut self, cx: &Ctx, id: u16) -> Result<Vec<u8>, XErr> {
        let mut out = Vec::new();
        while out.len() < keys::MACRO_NAME_LEN {
            let n = (keys::MACRO_NAME_LEN - out.len()).min(NAME_CHUNK);
            let args = [id.to_be_bytes(), (out.len() as u16).to_be_bytes()].concat();
            let d = self.read(cx, sized(GET_MACRO_NAME, n + 6), &args, n + 6)?;
            out.extend(&d[6..6 + n]);
        }
        Ok(out)
    }

    fn macro_data(&mut self, cx: &Ctx, id: u16) -> Result<Vec<u8>, XErr> {
        let d = self.read(cx, GET_MACRO_SIZE, &id.to_be_bytes(), 6)?;
        let size = u32::from_be_bytes([d[2], d[3], d[4], d[5]]) as usize;
        if size > 5 * keys::MACRO_MAX_EVENTS {
            return Err(XErr::Refused); // not one of ours
        }
        let mut out = Vec::new();
        while out.len() < size {
            let n = (size - out.len()).min(DATA_CHUNK);
            let args = [&id.to_be_bytes()[..], &(out.len() as u32).to_be_bytes(), &[n as u8]].concat();
            let d = self.read(cx, sized(GET_MACRO_DATA, n + 7), &args, n + 7)?;
            out.extend(&d[7..7 + n]);
        }
        Ok(out)
    }

    /// Name block and data of our macro in `slot`; None = the slot is empty.
    fn our_macro(&mut self, cx: &Ctx, ids: &[u16], slot: u8) -> Result<Option<(Vec<u8>, Vec<u8>)>, String> {
        let id = keys::MACRO_ID + slot as u16;
        if !ids.contains(&id) {
            return Ok(None);
        }
        let name = self.macro_name(cx, id).map_err(|e| err_text(e, "baca macro"))?;
        if name[..16] != keys::guid(slot) {
            return Err(format!("Slot macro {} di mouse dipakai macro buatan aplikasi lain.", slot + 1));
        }
        Ok(Some((name, self.macro_data(cx, id).map_err(|e| err_text(e, "baca macro"))?)))
    }

    /// Synapse's order: allocate, name block, data.
    fn add_macro(&mut self, cx: &Ctx, slot: u8, name: &[u8], data: &[u8]) -> Result<(), String> {
        let id = (keys::MACRO_ID + slot as u16).to_be_bytes();
        let mut w = vec![(ALLOC_MACRO, [&id[..], &(data.len() as u32).to_be_bytes()].concat())];
        for (i, c) in name.chunks(NAME_CHUNK).enumerate() {
            let head = [id, ((i * NAME_CHUNK) as u16).to_be_bytes(), (name.len() as u16).to_be_bytes()].concat();
            w.push((sized(SET_MACRO_NAME, 6 + c.len()), [&head, c].concat()));
        }
        for (i, c) in data.chunks(DATA_CHUNK).enumerate() {
            let head = [&id[..], &((i * DATA_CHUNK) as u32).to_be_bytes(), &[c.len() as u8]].concat();
            w.push((sized(SET_MACRO_DATA, 7 + c.len()), [&head, c].concat()));
        }
        self.send(cx, &w)
    }

    fn replace_macro(&mut self, cx: &Ctx, slot: u8, had: bool, name: &[u8], data: &[u8]) -> Result<(), String> {
        if had {
            self.send(cx, &[(DELETE_MACRO, (keys::MACRO_ID + slot as u16).to_be_bytes().to_vec())])?;
        }
        self.add_macro(cx, slot, name, data)?;
        let ids = self.macro_ids(cx).map_err(|e| err_text(e, "read-back macro"))?;
        match self.our_macro(cx, &ids, slot)? {
            Some((n, d)) if n == name && d == data => Ok(()),
            _ => Err(MISMATCH.into()),
        }
    }
}

impl Driver for Razer {
    fn caps(&self) -> &'static Caps {
        if self.mouse.is_some_and(|m| m.pid == 0xB007) { &CAPS_DA_HS } else { self.model.caps }
    }

    /// Cable before dongle (Synapse Web ignores the dongle while the cable is in). The control collection is a
    /// mouse collection Windows keeps for itself, so it is opened for feature reports only. A detected-only mouse is
    /// not opened at all.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let plugged = hid::pids_of(VID);
        prune_failed(&mut self.failed, &plugged, Instant::now());
        let mut found: Vec<&'static Mouse> = self.model.mice.iter().filter(|m| plugged.contains(&m.pid)).collect();
        if found.is_empty() {
            return Connect::Absent;
        }
        found.sort_by_key(|m| m.dongle);
        if !self.model.proven {
            let m = found[0];
            *self = Razer { mouse: Some(m), ..Razer::new(self.model) };
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = !m.dongle;
                s.mode = Some(if m.dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                s.error = None;
            });
            return Connect::Ok;
        }
        let mut last_err = None;
        let mut no_path = false;
        for m in found {
            let Some(path) = config_path(m.pid) else {
                no_path = true;
                // caught halfway through being plugged in (Windows adds the 91-byte collection a moment later):
                // try this cable again after a while instead of never
                self.remember_failed(m, Some(Instant::now() + NO_PATH_RETRY));
                continue;
            };
            let dev = match hid::Device::open_shared(&path) {
                Ok(d) => d,
                Err(e) => {
                    self.remember_failed(m, None);
                    last_err = Some(e);
                    continue;
                }
            };
            let failed = std::mem::take(&mut self.failed);
            *self = Razer { dev: Some(dev), listeners: dpi_listeners(m.pid), mouse: Some(m), failed, ..Razer::new(self.model) };
            // a dongle whose mouse sleeps still counts as connected; the worker probes until it answers
            let answered = match self.call(cx, GET_FIRMWARE, &[]) {
                Ok(_) => true,
                Err(XErr::Io(e)) => {
                    self.remember_failed(m, None);
                    last_err = Some(e);
                    continue;
                }
                Err(_) => false,
            };
            let limits = limits_for(self.model.caps, m);
            cx.update(|s| {
                s.connected = true;
                s.responding = answered;
                s.cable = !m.dongle;
                s.mode = Some(if m.dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                s.error = None;
                if s.limits != limits {
                    s.limits = limits;
                }
            });
            return Connect::Ok;
        }
        let (failed, note) = connect_note(last_err, no_path);
        if note.is_some() && cx.state().error != note {
            cx.update(|s| s.error = note);
        }
        if failed { Connect::Failed } else { Connect::Absent }
    }

    fn forget_waits(&mut self) {
        self.failed.clear();
    }

    fn is_open(&self) -> bool {
        self.mouse.is_some()
    }

    fn diagnose(&mut self, cx: &Ctx) -> Option<String> {
        let m = self.mouse?;
        let p = self.profile;
        let mut list = vec![
            (GET_FIRMWARE, vec![]),
            (GET_MODE, vec![]),
            (GET_STAGES, vec![p]),
            (GET_RATE_HS, vec![p]),
            (GET_BATTERY, vec![BATTERY_ID]),
            (GET_CHARGING, vec![BATTERY_ID]),
        ];
        list.extend(self.model.groups.iter().flat_map(|g| g.reads(p).into_iter().map(|(w, _)| w)));
        let mut rest: Vec<_> = list.into_iter().map(|(cmd, args)| frame(self.next_tid(), cmd, &args)).collect();
        rest.retain(|q| self.allowed(q));
        let mut out = format!("Razer {:04X}, {}, profil {p}\n{}", m.pid, if m.dongle { MODE_DONGLE } else { MODE_CABLE }, apps_line());
        let (Some(dev), false) = (self.dev.as_mut(), rest.is_empty()) else { return Some(out) };
        let (text, gone) = probe_all(dev, rest[0], &rest[1..], &[]);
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
        self.mouse = None;
    }

    /// Our PID left, or the cable of this same mouse came in while we are on its dongle (and it can be opened).
    fn plug_changed(&mut self) -> bool {
        let Some(m) = self.mouse else { return false };
        let p = hid::pids_of(VID);
        // a cable that was pulled out may open next time it comes in; one without its collection yet, after a while
        prune_failed(&mut self.failed, &p, Instant::now());
        let failed: Vec<u16> = self.failed.iter().map(|f| f.pid).collect();
        !p.contains(&m.pid) || cable_came_in(self.model.mice, m, &p, &failed)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let Some(m) = self.mouse else { return };
        let model = format!("Razer {}", m.name);
        let receiver = if m.dongle { MODE_DONGLE.into() } else { String::new() };
        if !self.model.proven {
            // nothing is sent: the mouse is shown (name, cable/dongle) and caps.settings = false hides the controls
            cx.update(|s| {
                s.firmware =
                    Some(Firmware { name: model.clone(), receiver, mouse: String::new(), model, max_dpi: 0 });
                s.responding = true;
                s.error = None;
            });
            return;
        }
        let fw = self.read_firmware(cx);
        let held = match self.read_mode(cx) {
            Ok(mode) => Some(mode == DRIVER_MODE),
            Err(_) => None,
        };
        // everything below is stored per profile: without knowing the active one nothing is read
        let got = if self.read_profiles(cx) { self.read_held(cx, false) } else { Err(XErr::NoReply) };
        let asleep = matches!(got, Err(XErr::NoReply)) && fw.is_none();
        let got = got.ok();
        let buttons = got.is_some().then(|| self.read_buttons(cx));
        let light = if got.is_some() && self.model.full {
            if let Ok(d) = self.call(cx, GET_REGIONS, &[]) {
                self.regions = d.chunks_exact(5).map(|r| r[0]).collect();
            }
            self.read_light(cx).ok().map(|l| light_of(&l))
        } else {
            None
        };
        let bat = if self.no_battery { None } else { self.battery(cx) };
        if !self.is_open() {
            return; // the device went away on the way (call() already said so in State)
        }
        let max_dpi = self.max_dpi();
        let ok = got.is_some();
        let profile = self.model.full.then(|| self.profiles.iter().position(|p| *p == self.profile)).flatten();
        let set = got.map(|h| settings_of(self.caps(), &h));
        cx.update(|s| {
            s.firmware = Some(Firmware { name: model.clone(), receiver, mouse: fw.unwrap_or_default(), model, max_dpi });
            if bat.is_some() {
                s.battery = bat;
            }
            if ok {
                s.settings = set;
                s.buttons = buttons;
                s.light = light;
                s.profile = profile.map(|i| i as u8 + 1);
            }
            s.responding = ok || (s.responding && !asleep);
            s.error = read_error(held, ok, asleep, s.error.take());
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.model.proven || !self.live() {
            return None;
        }
        if self.no_battery {
            // wired-only mouse: no battery reading, so the worker never calls refresh_model; the DPI re-read happens
            // here (it is also the wake-up check), and a firmware read between re-reads
            let up = if due(self.last_dpi_check, Instant::now()) {
                self.refresh_stage(cx)
            } else {
                self.call(cx, GET_FIRMWARE, &[]).is_ok()
            };
            if up != cx.state().responding {
                cx.update(|s| s.responding = up);
            }
            return None;
        }
        self.battery(cx)
    }

    /// Battery tick: the DPI button changes the stage on the mouse, so read it again (input events are not read yet).
    fn refresh_model(&mut self, cx: &Ctx) {
        if self.model.proven && self.live() {
            self.refresh_stage(cx);
        }
    }

    /// Proven mouse only: the DPI button changes the stage on the mouse unheard, so a tray stage/polling change or the
    /// battery saver starts from a fresh read. The detected-only model sends nothing and returns None.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.model.proven || !self.live() {
            return Ok(None);
        }
        self.same_profile(cx)?;
        self.last_dpi_check = Some(Instant::now());
        let h = self.read_held(cx, true).map_err(|_| "Mouse tidak menjawab; tidak ada yang ditulis".to_string())?;
        let fresh = settings_of(self.caps(), &h);
        let old = cx.state().settings;
        if old.as_ref() != Some(&fresh) {
            let live = |s: &Settings| (s.active_stage, s.dpi[crate::device::State::stage_index(s)]);
            let moved = old.is_some_and(|s| live(&s) != live(&fresh));
            let ev = if moved { Event::DpiButton(fresh.active_stage) } else { Event::Changed };
            cx.update_event(|s| s.settings = Some(fresh.clone()), ev);
        }
        Ok(Some(fresh))
    }

    /// DPI button pressed on the mouse: show the new stage at once instead of on the next battery tick.
    fn pump(&mut self, cx: &Ctx) {
        let mut pressed = false;
        let mut buf = [0u8; 1025];
        self.listeners.retain_mut(|d| {
            // a few per turn at most; a collection that errors is dropped (unplug is noticed by plug_changed)
            for _ in 0..8 {
                match d.read_timeout(&mut buf, 0) {
                    Ok(0) => break,
                    Ok(n) => pressed |= is_dpi_report(&buf[..n]),
                    Err(_) => return false,
                }
            }
            true
        });
        if pressed && self.model.proven && self.live() {
            self.refresh_stage(cx);
        }
    }

    /// Every setting only when `new` differs from the read of this same apply (never from an older State snapshot) and
    /// only after that read answered; then read back. Refused while Synapse holds the mouse or its mode is unknown.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        if !self.model.proven {
            return Err("Mouse Razer ini belum mendukung atur DPI/polling di Wispmouse (terdeteksi saja).".into());
        }
        self.same_profile(cx)?;
        let c = self.caps();
        let h = self.read_held(cx, true).map_err(|e| format!("{}; tidak ada yang ditulis", err_text(e, "baca setting")))?;
        let hz = (new.rate_idx as usize).checked_sub(1).and_then(|i| c.rates_hz.get(i));
        if hz == Some(&8000) && !self.eight_k() && h.rate != Some(1) {
            return Err("polling 8000 Hz tidak didukung receiver ini".into());
        }
        let steps = plan(c, self.max_dpi(), self.profile, &new, &h)?;
        if steps.is_empty() {
            // the mouse already has the target: show what it has
            cx.update(|s| {
                s.settings = Some(settings_of(c, &h));
                s.responding = true;
                if !is_held_msg(s.error.as_deref()) {
                    s.error = None;
                }
            });
            return Ok(());
        }
        for s in &steps {
            self.check_writes(&s.write)?;
        }
        mode_allows_write(self.read_mode(cx))?;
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
                Ok(a) if plan(c, self.max_dpi(), self.profile, &new, a) == Ok(vec![]) => Ok(()),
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
        if let Ok(a) = after {
            cx.update(|s| {
                s.settings = Some(settings_of(c, &a));
                s.responding = true;
                s.error = None;
            });
        }
        r
    }

    /// Each changed button is one record, as Synapse writes it; all read back. The left button stays as it is.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if !self.model.proven {
            return Err(NO_BUTTONS.into());
        }
        self.same_profile(cx)?;
        let o = &self.model.caps.onboard;
        let (mut write, mut undo, mut want) = (Vec::new(), Vec::new(), Vec::new());
        // UNKNOWN_BUTTON = not known in that setup: the button stays as the mouse has it
        for (slot, b) in new.iter().enumerate().filter(|(_, b)| **b != UNKNOWN_BUTTON) {
            let id = self.model.button_ids[slot];
            if id == 0 {
                if *b != DEFAULT_BUTTONS[slot] {
                    return Err(format!("mouse ini tidak punya tombol {}", slot + 1));
                }
                continue;
            }
            let old = self.read_record(cx, id).map_err(|e| err_text(e, "baca tombol"))?;
            if keys::decode(&old, o.button_actions) == *b {
                continue;
            }
            if !o.remappable.contains(&slot) {
                return Err("tombol kiri tidak boleh diubah".into());
            }
            let rec = keys::encode(b, o.button_actions, self.model.full).map_err(|e| format!("tombol {}: {e}", slot + 1))?;
            if WHEEL_IDS.contains(&id) && rec[0] == keys::WHEEL_MODE {
                return Err(format!("tombol {}: ganti mode roda tidak bisa dipasang di scroll", slot + 1));
            }
            let args = |r: &Record| [&[self.profile, id, 0], &r[..]].concat();
            write.push((SET_BUTTON, args(&rec)));
            undo.push((SET_BUTTON, args(&old)));
            want.push((id, rec, b));
        }
        if want.iter().any(|(_, _, b)| b[0] == 0x70) {
            let ids = self.macro_ids(cx).map_err(|e| err_text(e, "baca macro"))?;
            for (_, _, b) in want.iter().filter(|(_, _, b)| b[0] == 0x70) {
                if self.our_macro(cx, &ids, b[1])?.is_none() {
                    return Err("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.".into());
                }
            }
        }
        if write.is_empty() {
            let b = self.read_buttons(cx);
            cx.update(|s| s.buttons = Some(b));
            return Ok(());
        }
        self.check_writes(&write)?;
        self.backup(cx)?;
        mode_allows_write(self.read_mode(cx))?;
        let mut r = self.send(cx, &write);
        for (id, rec, _) in &want {
            r = r.and_then(|_| match self.read_record(cx, *id) {
                Ok(b) if b == *rec => Ok(()),
                Ok(_) => Err(MISMATCH.into()),
                Err(e) => Err(err_text(e, "read-back tombol")),
            });
        }
        if r.is_err() && self.is_open() {
            self.roll_back(cx, &undo);
        }
        if self.is_open() {
            let b = self.read_buttons(cx);
            cx.update(|s| s.buttons = Some(b));
        }
        r
    }

    /// Effect, then brightness, to every lighting region the mouse listed, as Synapse does it.
    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        if !self.model.full {
            return Err("Mouse ini tidak punya lampu yang bisa diatur.".into());
        }
        self.same_profile(cx)?;
        let h = self.read_light(cx).map_err(|e| err_text(e, "baca lampu"))?;
        let want = plan_light(&h, new)?;
        let effect = |e: &[u8]| -> Vec<Write> {
            self.regions.iter().map(|r| (sized(SET_EFFECT, 2 + e.len()), [&[self.profile, *r], e].concat())).collect()
        };
        let bright = |b: u8| -> Vec<Write> { self.regions.iter().map(|r| (SET_BRIGHTNESS, vec![self.profile, *r, b])).collect() };
        let (mut write, mut undo) = (Vec::new(), Vec::new());
        if want.effect != h.effect {
            write.extend(effect(&want.effect));
            undo.extend(effect(&h.effect));
        }
        if want.bright != h.bright {
            write.extend(bright(want.bright));
            undo.extend(bright(h.bright));
        }
        if want != h && write.is_empty() {
            return Err("mouse tidak menyebut bagian lampu yang bisa diatur".into());
        }
        let mut r = Ok(());
        let mut after = h.clone();
        if !write.is_empty() {
            self.check_writes(&write)?;
            self.backup(cx)?;
            mode_allows_write(self.read_mode(cx))?;
            r = self.send(cx, &write);
            if r.is_ok() {
                r = match self.read_light(cx) {
                    Ok(l) if l == want => {
                        after = l;
                        Ok(())
                    }
                    Ok(_) => Err(MISMATCH.into()),
                    Err(e) => Err(err_text(e, "read-back lampu")),
                };
            }
            if r.is_err() && self.is_open() {
                self.roll_back(cx, &undo);
                if let Ok(l) = self.read_light(cx) {
                    after = l;
                }
            }
        }
        if self.is_open() {
            cx.update(|s| s.light = Some(light_of(&after)));
        }
        r
    }

    /// Macros live in one memory for every profile, under ids of our own (`keys::MACRO_ID`) and with our GUID, so a
    /// macro made by Synapse is never touched. A slot is only written when it differs: as Synapse does it, the old one is
    /// deleted and the new one added. Memory freed that way comes back only with Synapse's "defrag", which resets the
    /// mouse, so a full memory is an error here.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        if !self.model.full {
            return Err("Mouse ini belum mendukung macro.".into());
        }
        // refuse a bad macro before anything is read or written
        let mut jobs = Vec::new();
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            if slot >= keys::MACRO_SLOTS {
                return Err(format!("maksimal {} macro", keys::MACRO_SLOTS));
            }
            let (data, items) = keys::encode_macro(&m.events)?;
            jobs.push((slot as u8, keys::name_block(keys::guid(slot as u8), items, &m.name), data));
        }
        if jobs.is_empty() {
            return Ok(());
        }
        let ids = self.macro_ids(cx).map_err(|e| err_text(e, "baca macro"))?;
        let mut todo = Vec::new();
        for (slot, name, data) in jobs {
            let old = self.our_macro(cx, &ids, slot)?;
            if old.as_ref().is_some_and(|(n, d)| *n == name && *d == data) {
                continue;
            }
            if old.is_some() && keep.contains(&slot) {
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            todo.push((slot, name, data, old));
        }
        if todo.is_empty() {
            return Ok(());
        }
        let need: u32 = todo.iter().map(|(_, _, d, _)| keys::memory(d.len())).sum();
        let info = self.read(cx, GET_MACRO_INFO, &[], 14).map_err(|e| err_text(e, "baca memori macro"))?;
        let free = u32::from_be_bytes([info[6], info[7], info[8], info[9]]);
        if need > free {
            return Err(format!("Memori macro di mouse penuh (perlu {need} byte, sisa {free}). Rapikan lewat Razer Synapse."));
        }
        mode_allows_write(self.read_mode(cx))?;
        for (slot, name, data, old) in &todo {
            let Err(e) = self.replace_macro(cx, *slot, old.is_some(), name, data) else { continue };
            if self.is_open() {
                // no half macro stays behind, and the one it replaced comes back
                let there = self.macro_ids(cx).is_ok_and(|ids| ids.contains(&(keys::MACRO_ID + *slot as u16)));
                if there {
                    let _ = self.send(cx, &[(DELETE_MACRO, (keys::MACRO_ID + *slot as u16).to_be_bytes().to_vec())]);
                }
                if let Some((n, d)) = old {
                    let _ = self.add_macro(cx, *slot, n, d);
                }
            }
            return Err(format!("simpan macro gagal: {e}"));
        }
        Ok(())
    }

    /// `n` = position in the list the mouse gave. Profiles are never created or deleted here.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !self.model.full {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        if !self.read_profiles(cx) {
            return Err("Mouse tidak menyebut daftar profilnya.".into());
        }
        let id = *(n as usize).checked_sub(1).and_then(|i| self.profiles.get(i)).ok_or(NO_PROFILE)?;
        mode_allows_write(self.read_mode(cx))?;
        let sent = self.send(cx, &[(SET_PROFILE, vec![id])]);
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match self.profile == id {
            true => Ok(()),
            false => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        let mut d = Razer::default();
        d.failed = vec![Failed { pid: 0x00BE, until: None }, Failed { pid: 0x00BF, until: Some(Instant::now() + NO_PATH_RETRY) }];
        d.forget_waits();
        assert!(d.failed.is_empty());
    }
    use std::sync::{Arc, Mutex};

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    fn cx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_: &crate::device::State, _: Event| {}) }
    }

    fn gate(model: &'static Model) -> Gate<'static> {
        Gate { model, max_dpi: model.mice[0].max_dpi, profile: 1, profiles: &[1, 2, 4], regions: &[1, 10], undo: None, eight_k: !NO_8K.contains(&model.mice[0].pid) }
    }

    /// First 10 bytes + crc of frames built the way Synapse Web's rzDevice25 builds them (`_createDataSend`:
    /// header, args up to the data size, crc = XOR of bytes 2..=87 at byte 88); openrazer's frames are identical
    /// apart from the transaction id (which the crc does not cover).
    #[test]
    fn frames_match_synapse() {
        let cases: [(Cmd, &[u8], &str, u8); 21] = [
            (GET_FIRMWARE, &[], "00 00 00 00 00 02 00 81 00 00", 0x83),
            (GET_MODE, &[], "00 00 00 00 00 02 00 84 00 00", 0x86),
            (GET_RATE_HS, &[1], "00 00 00 00 00 02 00 C0 01 00", 0xC3),
            (SET_RATE_HS, &[1, 8], "00 00 00 00 00 02 00 40 01 08", 0x4B),
            (SET_RATE_HS, &[1, 2], "00 00 00 00 00 02 00 40 01 02", 0x41), // 4000 Hz
            (SET_DPI, &[1, 0x06, 0x40, 0x06, 0x40, 0, 0], "00 00 00 00 00 07 04 05 01 06", 0x07),
            (GET_STAGES, &[1], "00 00 00 00 00 50 04 86 01 00", 0xD3),
            (GET_BATTERY, &[0], "00 00 00 00 00 02 07 80 00 00", 0x85),
            (GET_CHARGING, &[0], "00 00 00 00 00 02 07 84 00 00", 0x81),
            (GET_SLEEP, &[], "00 00 00 00 00 02 07 83 00 00", 0x86),
            (SET_SLEEP, &[0x03, 0x84], "00 00 00 00 00 02 07 03 03 84", 0x81), // 15 minutes
            (GET_LOW_POWER, &[], "00 00 00 00 00 01 07 81 00 00", 0x87),
            (SET_LOW_POWER, &[77], "00 00 00 00 00 01 07 01 4D 00", 0x4A), // 30 %
            (SET_LEDS, &[2, 1, 3], "00 00 00 00 00 03 07 15 02 01", 0x11),
            (SET_TRACKING, &[0, 4, 1], "00 00 00 00 00 03 0B 03 00 04", 0x0E),
            (SET_LIFT, &[0, 4, 1, 2], "00 00 00 00 00 04 0B 0B 00 04", 0x03),
            (GET_ANGLE, &[1], "00 00 00 00 00 03 0B 94 01 00", 0x9D),
            (GET_BUTTON, &[1, 4, 0], "00 00 00 00 00 0A 02 8C 01 04", 0x81),
            (GET_PROFILES, &[], "00 00 00 00 00 50 05 81 00 00", 0xD4),
            (SET_PROFILE, &[4], "00 00 00 00 00 01 05 04 04 00", 0x04),
            (SET_BRIGHTNESS, &[1, 10, 127], "00 00 00 00 00 03 0F 04 01 0A", 0x7C),
        ];
        for (cmd, args, head, ck) in cases {
            let f = frame(0, cmd, args);
            assert_eq!(f[..10].to_vec(), hex(head), "{cmd:02X?}");
            assert_eq!((f[88], f[89]), (ck, 0), "{cmd:02X?}");
            assert!([&PROVEN, &VIPER_HS, &BASILISK].iter().any(|m| allowed(&f, &gate(m))), "{cmd:02X?}");
            assert!(!allowed(&f, &gate(&OTHER)));
        }
        // args beyond the data size are not copied (Synapse copies at most `size` bytes)
        assert_eq!(frame(0, GET_FIRMWARE, &[9, 9, 9])[8..11], [9, 9, 0]);
    }

    /// Synapse's defaults, active stage 3: `setDpiLevel`, then the table with size 7 * 5 + 3.
    #[test]
    fn stage_frames() {
        let s = Stages { active: 3, list: vec![(0, 400, 400), (1, 800, 800), (2, 1600, 1600), (3, 3200, 3200), (4, 6400, 50000)] };
        let w = stage_writes(1, &s);
        assert_eq!(w[0], (SET_DPI, vec![1, 6, 0x40, 6, 0x40, 0, 0]));
        assert_eq!(w[1].0, (38, 4, 6));
        assert_eq!(
            w[1].1,
            hex("01 03 05  00 01 90 01 90 00 00  01 03 20 03 20 00 00  02 06 40 06 40 00 00  03 0C 80 0C 80 00 00  04 19 00 C3 50 00 00")
        );
        assert_eq!(parse_stages(&w[1].1), Some(s));
        assert!(w.iter().all(|(c, a)| allowed(&frame(0, *c, a), &gate(&PROVEN))));
        // cut short, no stage, an active stage that is not there, six stages
        for bad in ["01 03 05 00", "01 01 00", "01 02 01 00 01 90 01 90 00 00", "01 00 01 00 01 90 01 90 00 00"] {
            assert_eq!(parse_stages(&hex(bad)), None, "{bad}");
        }
        let mut six = vec![1, 1, 6];
        six.resize(45, 1);
        assert_eq!(parse_stages(&six), None);
    }

    #[test]
    fn transaction_id_wraps_like_synapse() {
        let mut r = Razer::default();
        let ids: Vec<u8> = (0..33).map(|_| r.next_tid()).collect();
        assert_eq!(&ids[..31], &(0..=30).collect::<Vec<u8>>()[..]);
        assert_eq!(&ids[31..], &[0, 1]);
    }

    #[test]
    fn whitelist() {
        let ok = |m: &'static Model, c: Cmd, a: &[u8]| allowed(&frame(1, c, a), &gate(m));
        let p = |c: Cmd, a: &[u8]| ok(&PROVEN, c, a);
        let b = |c: Cmd, a: &[u8]| ok(&BASILISK, c, a);
        // other profiles / battery ids, stray bytes, wrong crc, high transaction ids: never
        assert!(p(GET_STAGES, &[1]) && !p(GET_STAGES, &[0]) && !p(GET_STAGES, &[2]) && !p(GET_BATTERY, &[1]));
        let mut f = frame(0, GET_FIRMWARE, &[]);
        f[20] = 1;
        assert!(!allowed(&f, &gate(&PROVEN)));
        f[88] = crc(&f);
        assert!(!allowed(&f, &gate(&PROVEN)));
        let mut f = frame(0, GET_FIRMWARE, &[]);
        f[88] ^= 1;
        assert!(!allowed(&f, &gate(&PROVEN)));
        assert!(!allowed(&frame(31, GET_FIRMWARE, &[]), &gate(&PROVEN)));
        // DPI: 100..=the model's max, Z 0
        let dpi = |m: &'static Model, x: u16, y: u16, z: u8| {
            let ([a, b], [c, d]) = (x.to_be_bytes(), y.to_be_bytes());
            let live = ok(m, SET_DPI, &[1, a, b, c, d, 0, z]);
            assert_eq!(live, ok(m, sized(SET_STAGES, 10), &[1, 1, 1, 0, a, b, c, d, 0, z]));
            live
        };
        assert!(dpi(&PROVEN, 50000, 100, 0) && !dpi(&PROVEN, 50001, 50001, 0) && !dpi(&PROVEN, 99, 99, 0) && !dpi(&PROVEN, 800, 800, 1));
        assert!(dpi(&VIPER_HS, 33000, 33000, 0) && !dpi(&VIPER_HS, 33001, 33001, 0));
        let st = |n: usize, active: u8, count: u8| {
            let mut a = vec![1, active, count];
            (0..n).for_each(|i| a.extend([i as u8, 3, 32, 3, 32, 0, 0]));
            p(sized(SET_STAGES, a.len()), &a)
        };
        assert!(st(5, 5, 5) && st(1, 1, 1));
        assert!(!st(6, 1, 6) && !st(0, 0, 0) && !st(5, 0, 5) && !st(5, 6, 5) && !st(4, 1, 5) && !st(5, 1, 4));
        // polling: 125, 500, 1000, 2000, 4000, 8000 (code 1, not on the HyperSpeed mice); never 250 (not listed by Synapse)
        for c in 0..=255 {
            assert_eq!(p(SET_RATE_HS, &[1, c]), [64, 16, 8, 4, 2, 1].contains(&c), "{c}");
            assert_eq!(ok(&VIPER_HS, SET_RATE_HS, &[1, c]), [64, 16, 8, 4, 2].contains(&c), "{c}");
        }
        // settings: exactly Synapse's ranges
        for s in 0..=1000u16 {
            assert_eq!(p(SET_SLEEP, &s.to_be_bytes()), (60..=900).contains(&s) && s % 60 == 0, "{s}");
        }
        for v in 0..=255u8 {
            assert_eq!(p(SET_LOW_POWER, &[v]), (1..=20).any(|i| (i * 5 * 255u32).div_ceil(100) == v as u32), "{v}");
            assert_eq!(ok(&VIPER_HS, SET_ANGLE, &[1, 1, v]), v <= 44 || v >= 212, "{v}");
        }
        assert!(!p(SET_ANGLE, &[1, 1, 5]) && !b(SET_ANGLE, &[1, 1, 5]) && !ok(&VIPER_HS, SET_LEDS, &[0, 0, 0]) && !b(SET_LEDS, &[0, 0, 0]));
        assert!(p(SET_LEDS, &[4, 4, 4]) && !p(SET_LEDS, &[5, 0, 0]));
        // lift-off: smart tracking on, symmetric, 0..2; never the asymmetric mode or its table
        assert!(!p(SET_LIFT, &[0, 4, 1, 3]) && !p(SET_LIFT, &[0, 4, 4, 1]) && !p(SET_LIFT, &[1, 4, 1, 1]) && !p(SET_TRACKING, &[0, 4, 0]));
        assert!(!p((10, 0x0B, 0x05), &[0, 4, 12, 11]));
        // Basilisk only
        let basilisk: [(Cmd, &[u8]); 8] = [
            (SET_WHEEL_MODE, &[1, 2]),
            (SET_WHEEL_ACCEL, &[1, 1]),
            (SET_SMART_REEL, &[1, 1]),
            (SET_DIMMING, &[1, 1, 1]),
            (SET_PROFILE, &[2]),
            (SET_BRIGHTNESS, &[1, 1, 255]),
            (sized(SET_EFFECT, 9), &[1, 10, 1, 0, 0, 1, 9, 9, 9]),
            (GET_MACRO_INFO, &[]),
        ];
        for (c, a) in basilisk {
            assert!(b(c, a) && !p(c, a) && !ok(&VIPER_HS, c, a), "{c:02X?}");
        }
        assert!(!b(SET_WHEEL_MODE, &[1, 3]) && !b(SET_WHEEL_ACCEL, &[1, 2]) && !b(SET_DIMMING, &[1, 2, 0]) && !b(SET_WHEEL_MODE, &[2, 1]));
        // only profiles and regions the mouse listed
        assert!(b(SET_PROFILE, &[4]) && !b(SET_PROFILE, &[3]) && !b(SET_PROFILE, &[0]));
        assert!(!b(SET_BRIGHTNESS, &[1, 2, 255]) && !b(sized(SET_EFFECT, 9), &[1, 2, 1, 0, 0, 1, 9, 9, 9]) && !b(SET_BRIGHTNESS, &[2, 1, 255]));
        // everything else: mode set, serial, reset, classic polling, profile create / delete / reset, ...
        for c in [
            (2, 0x00, 0x04), (22, 0x00, 0x02), (22, 0x00, 0x82), (1, 0x00, 0x0B), (1, 0x00, 0x05), (1, 0x00, 0x85), (1, 0x05, 0x02),
            (1, 0x05, 0x03), (1, 0x05, 0x0B), (0, 0x06, 0x0A), (3, 0x00, 0x41), (80, 0x05, 0x08),
        ] {
            for a in [[0, 0, 0], [1, 0, 0], [3, 0, 0], [1, 1, 1]] {
                assert!(!b(c, &a) && !p(c, &a), "{c:02X?}");
            }
        }
    }

    #[test]
    fn whitelist_buttons_effects_macros() {
        let b = |c: Cmd, a: &[u8]| allowed(&frame(1, c, a), &gate(&BASILISK));
        let p = |c: Cmd, a: &[u8]| allowed(&frame(1, c, a), &gate(&PROVEN));
        let btn = |id: u8, hs: u8, r: &[u8]| [&[1, id, hs], r].concat();
        assert!(p(SET_BUTTON, &btn(4, 0, &[1, 1, 2])) && p(SET_BUTTON, &btn(10, 0, &[0])));
        assert!(b(SET_BUTTON, &btn(15, 0, &[6, 5, 5, 3, 32, 3, 32])));
        // left button, HyperShift layer, buttons without a slot, another profile
        assert!(!p(SET_BUTTON, &btn(1, 0, &[1, 1, 2])) && !p(SET_BUTTON, &btn(4, 1, &[1, 1, 2])) && !p(SET_BUTTON, &btn(15, 0, &[1, 1, 2])));
        assert!(!b(SET_BUTTON, &btn(14, 0, &[1, 1, 2])) && !p(SET_BUTTON, &btn(0, 0, &[1, 1, 2])) && !p(SET_BUTTON, &[2, 4, 0, 1, 1, 2]));
        // records the app does not write: HyperShift, Synapse's macro, macros on a mouse without them, stray data
        assert!(!b(SET_BUTTON, &btn(4, 0, &[12, 1, 1])) && !b(SET_BUTTON, &btn(4, 0, &[3, 3, 1, 2, 1])));
        assert!(b(SET_BUTTON, &btn(4, 0, &[3, 3, 0x57, 2, 9])) && !p(SET_BUTTON, &btn(4, 0, &[3, 3, 0x57, 2, 9])));
        assert!(!p(SET_BUTTON, &btn(4, 0, &[1, 1, 2, 7])));
        // macros: only N times, up to 99; "switch the wheel mode" not on the wheel itself
        assert!(b(SET_BUTTON, &btn(4, 0, &[3, 3, 0x57, 2, 99])) && !b(SET_BUTTON, &btn(4, 0, &[3, 3, 0x57, 2, 100])));
        assert!(!b(SET_BUTTON, &btn(4, 0, &[4, 2, 0x57, 2])) && !b(SET_BUTTON, &btn(4, 0, &[5, 2, 0x57, 2])));
        assert!(b(SET_BUTTON, &btn(5, 0, &[18, 1, 1])) && !b(SET_BUTTON, &btn(9, 0, &[18, 1, 1])) && !b(SET_BUTTON, &btn(10, 0, &[18, 1, 1])));
        // undo lets exactly the frame through that was read before, and only for settings, buttons and effects
        let g = Gate { undo: Some(frame(0, SET_BUTTON, &btn(4, 0, &[3, 3, 1, 2, 1]))), ..gate(&BASILISK) };
        assert!(allowed(&frame(9, SET_BUTTON, &btn(4, 0, &[3, 3, 1, 2, 1])), &g));
        assert!(!allowed(&frame(9, SET_BUTTON, &btn(4, 0, &[3, 3, 1, 2, 2])), &g));
        let never: [(Cmd, &[u8]); 4] = [(SET_RATE_HS, &[1, 32]), (DELETE_MACRO, &[0, 1]), ((1, 5, 3), &[2]), ((2, 0, 4), &[3, 0])];
        for (c, a) in never {
            assert!(!allowed(&frame(0, c, a), &Gate { undo: Some(frame(0, c, a)), ..gate(&BASILISK) }), "{c:02X?}");
        }
        // effects: only the forms Synapse writes for this mouse
        let fx = |e: &[u8]| b(sized(SET_EFFECT, 2 + e.len()), &[&[1, 1], e].concat());
        assert!(fx(&[2, 0, 0, 0]) && fx(&[2, 0, 0, 2, 1, 2, 3, 4, 5, 6]) && fx(&[4, 1, 33, 0]) && fx(&[5, 0, 3, 1, 1, 2, 3]));
        assert!(!fx(&[1, 0, 0, 0]) && !fx(&[2, 0, 0, 3, 1, 2, 3, 4, 5, 6, 7, 8, 9]) && !fx(&[4, 1, 99, 0]));
        assert!(!fx(&[5, 0, 4, 1, 1, 2, 3]) && !fx(&[8, 0, 0, 0]));
        // macros: only our ids are written or deleted; sizes and offsets stay inside the blocks
        assert!(b(DELETE_MACRO, &[0x57, 7]) && !b(DELETE_MACRO, &[0x57, 8]) && !b(DELETE_MACRO, &[0, 1]) && !p(DELETE_MACRO, &[0x57, 0]));
        assert!(b(ALLOC_MACRO, &[0x57, 0, 0, 0, 3, 0xE8]) && !b(ALLOC_MACRO, &[0x57, 0, 0, 0, 3, 0xE9]) && !b(ALLOC_MACRO, &[0x57, 0, 0, 0, 0, 0]));
        assert!(b(sized(SET_MACRO_NAME, 64), &[0x57, 0, 0, 192, 0, 250, 1]) && !b(sized(SET_MACRO_NAME, 65), &[0x57, 0, 0, 192, 0, 250, 1]));
        assert!(b(sized(SET_MACRO_DATA, 9), &[0x57, 0, 0, 0, 0, 0, 2, 1, 4]) && !b(sized(SET_MACRO_DATA, 10), &[0x57, 0, 0, 0, 0, 0, 2, 1, 4]));
        assert!(!b(sized(SET_MACRO_DATA, 9), &[1, 0, 0, 0, 0, 0, 2, 1, 4]) && b(sized(GET_MACRO_DATA, 79), &[1, 0, 0, 0, 0, 0, 72]));
        assert!(!b(sized(GET_MACRO_DATA, 80), &[1, 0, 0, 0, 0, 0, 73]));
    }

    #[test]
    fn replies() {
        let q = frame(7, GET_STAGES, &[1]);
        // status 2, same tid / class / id, data size 10
        let mut r = vec![0u8; LEN + 1];
        r[1..9].copy_from_slice(&[2, 7, 0, 0, 0, 10, 4, 0x86]);
        r[9..19].copy_from_slice(&[1, 1, 1, 0, 0x06, 0x40, 0x03, 0x20, 0, 0]);
        let Reply::Ok(d) = parse_reply(&q, &r) else { panic!() };
        assert_eq!(parse_stages(&d).unwrap().list, [(0, 1600, 800)]);
        // without the report ID byte too
        assert!(matches!(parse_reply(&q, &r[1..]), Reply::Ok(_)));
        // busy / not supported; other tid or command is not ours
        r[1] = 1;
        assert_eq!(parse_reply(&q, &r), Reply::Status(1));
        r[1] = 5;
        assert_eq!(parse_reply(&q, &r), Reply::Status(5));
        r[1] = 2;
        r[2] = 8;
        assert_eq!(parse_reply(&q, &r), Reply::Other);
        r[2] = 7;
        r[8] = 0x05;
        assert_eq!(parse_reply(&q, &r), Reply::Other);
        assert_eq!(parse_reply(&q, &r[..20]), Reply::Other);
        // battery: level / 255 * 100 floored; only 255 = no reading; charging 1 / 4
        assert_eq!(parse_battery(&[0, 128], Some(&[0, 1])), Battery { percent: Some(50), charging: true, ..Battery::now() });
        assert_eq!(parse_battery(&[0, 255], Some(&[0, 0])), Battery { percent: None, charging: false, ..Battery::now() });
        assert_eq!(parse_battery(&[0, 254], Some(&[0, 5])), Battery { percent: Some(99), charging: false, ..Battery::now() });
        assert_eq!(parse_battery(&[0, 200], None), Battery { percent: Some(78), charging: false, ..Battery::now() });
        assert!(parse_battery(&[0, 10], Some(&[0, 4])).charging);
        // an empty battery is 0 %, not "no reading"
        assert_eq!(parse_battery(&[0, 0], None).percent, Some(0));
        assert_eq!(parse_battery(&[0, 2], None).percent, Some(0));
        assert_eq!(parse_battery(&[0], None).percent, None);
        // rate codes
        assert_eq!([64, 16, 8, 4, 2, 1].map(rate_idx), [1, 2, 3, 4, 5, 6]);
        assert_eq!([32, 0].map(rate_idx), [0; 2]); // 250 Hz: shown as unknown
        for (hz, code) in RATES_HZ.iter().zip(RATE_CODE_HS) {
            assert_eq!(*hz as u32 * code as u32, 8000);
        }
    }

    #[test]
    fn writes_need_a_mode_answer() {
        // writes only after GET_MODE answered with a mode other than driver mode
        assert!(mode_allows_write(Ok(0)).is_ok());
        assert!(mode_allows_write(Ok(DRIVER_MODE)).is_err());
        assert!(mode_allows_write(Err(XErr::NoReply)).is_err());
        assert!(mode_allows_write(Err(XErr::NotSupported)).is_err());
    }

    #[test]
    fn held_message_survives_an_unknown_mode() {
        let held = read_error(Some(true), true, false, None);
        assert!(is_held_msg(held.as_deref()));
        // mode not read: the held message stays, nothing else is invented
        assert_eq!(read_error(None, true, false, held.clone()), held);
        assert_eq!(read_error(None, true, false, None), None);
        assert_eq!(read_error(None, true, false, Some("koneksi terputus: x".into())), None);
        // apply's own wording counts as held too
        let apply = mode_allows_write(Ok(DRIVER_MODE)).unwrap_err();
        assert_eq!(read_error(None, true, false, Some(apply.clone())), Some(apply));
        // mode answered "not held": cleared
        assert_eq!(read_error(Some(false), true, false, held), None);
        assert!(read_error(Some(false), false, false, None).is_some_and(|e| e.contains("04 86")));
    }

    /// A mouse that does not answer at all reads as asleep, not as "04 86 not answered"; a held message still wins.
    #[test]
    fn an_answer_that_is_not_ready_is_read_again() {
        /// Gives these reports in turn (the last one for good) and counts what is asked of it.
        struct Slow(Vec<Vec<u8>>, usize, usize, Duration);
        impl Port for Slow {
            fn send(&mut self, _: &[u8; LEN]) -> Result<(), String> {
                self.1 += 1;
                Ok(())
            }
            fn answer(&mut self) -> Result<Vec<u8>, String> {
                self.2 += 1;
                Ok(if self.0.len() > 1 { self.0.remove(0) } else { self.0[0].clone() })
            }
            fn wait(&mut self, d: Duration) {
                self.3 += d;
            }
        }
        let ms = Duration::from_millis;
        let pace = Pace { first: ms(60), again: ms(20), reads: 10, sends: 3 };
        let (q, other) = (frame(0x1F, GET_FIRMWARE, &[]), frame(0x1F, GET_MODE, &[]));
        let with = |q: &[u8; LEN], status: u8| {
            let mut r = q.to_vec();
            r[0] = status;
            r
        };
        let run = |q: &[u8; LEN], list: Vec<Vec<u8>>| {
            let mut p = Slow(list, 0, 0, Duration::ZERO);
            let r = talk(&mut p, q, pace);
            (r, p.1, p.2, p.3)
        };
        // the previous answer, our request still new, then busy: one request, four reads
        assert_eq!(run(&q, vec![with(&other, 2), with(&q, 0), with(&q, 1), with(&q, 2)]), (Ok(vec![0, 0]), 1, 4, ms(120)));
        // the radio link timed out: asked again
        assert_eq!(run(&q, vec![with(&q, 4), with(&q, 2)]), (Ok(vec![0, 0]), 2, 2, ms(120)));
        assert_eq!(run(&q, vec![with(&q, 5)]), (Err(Fault::NotSupported), 1, 1, ms(60)));
        // nothing at all, and a read that fails, are no answer; a write that keeps failing was refused
        assert_eq!(run(&q, vec![vec![0; LEN]]), (Err(Fault::Silent), 3, 30, ms(720)));
        assert_eq!(run(&q, vec![with(&q, 3)]).0, Err(Fault::Silent));
        let w = frame(0x1F, SET_LIFT, &[0, 4, 1, 1]);
        assert_eq!(run(&w, vec![with(&w, 3)]), (Err(Fault::Failed), 3, 3, ms(180)));

        // the report shows the bytes of the answer, and nothing of another program's
        let mut full = with(&q, 2);
        (full[8], full[9]) = (1, 14);
        let mut theirs = with(&other, 2);
        theirs[8] = 0xAB;
        let (ok, text) = probe(&mut Slow(vec![theirs, full], 0, 0, Duration::ZERO), &q).unwrap();
        assert!(ok && text.starts_with("00/81 id 1F: bukan jawaban ini, 90 byte: 02 1F 00 00 00 ") && text.contains("01 0E") && !text.contains("AB"), "{text}");
    }

    #[test]
    fn no_answer_reads_as_asleep() {
        assert_eq!(read_error(None, false, true, None).as_deref(), Some(ASLEEP_MSG));
        assert_eq!(read_error(Some(false), false, true, None).as_deref(), Some(ASLEEP_MSG));
        let held = read_error(Some(true), false, true, None);
        assert!(is_held_msg(held.as_deref()));
        assert_eq!(read_error(None, false, true, held.clone()), held);
        // answered but refused / unparsable: the old wording
        assert!(read_error(Some(false), false, false, None).is_some_and(|e| e.contains("04 86")));
    }

    /// GET_CHARGING not answered while on the cable: still charging (the cable is in). On the dongle the reply decides.
    #[test]
    fn cable_means_charging() {
        let level = [BATTERY_ID, 128];
        assert!(with_cable(parse_battery(&level, None), true).charging);
        assert!(!with_cable(parse_battery(&level, None), false).charging);
        assert!(with_cable(parse_battery(&level, Some(&[BATTERY_ID, 1])), false).charging);
        assert_eq!(with_cable(parse_battery(&level, None), true).percent, parse_battery(&level, None).percent);
    }

    /// A proven PID that could not be used is never silent.
    #[test]
    fn dpi_button_report() {
        assert!(is_dpi_report(&[5, 2, 0x06, 0x40, 0x06, 0x40]));
        assert!(!is_dpi_report(&[5, 9, 3, 0])); // wake
        assert!(!is_dpi_report(&[1, 2, 0x06, 0x40]));
        assert!(!is_dpi_report(&[5, 2]));
    }

    #[test]
    fn connect_failure_says_why() {
        assert_eq!(connect_note(None, true), (false, Some(NO_PATH_MSG.to_string())));
        assert!(NO_PATH_MSG.contains("91 byte"));
        let (failed, note) = connect_note(Some("akses ditolak".into()), true);
        assert!(failed && note.is_some_and(|n| n.contains("akses ditolak")));
        // nothing of ours plugged in at all is never reached with neither set; no note then
        assert_eq!(connect_note(None, false), (false, None));
    }

    fn held(dpi: &[u16], active: u8, code: u8) -> Held {
        let list = dpi.iter().enumerate().map(|(i, d)| (i as u8, *d, *d)).collect();
        let groups = vec![
            (Group::Lift, vec![vec![0, 4, 1], vec![0, 4, 1, 1]]),
            (Group::Sleep, vec![vec![1, 44]]),
            (Group::LowPower, vec![vec![77]]),
            (Group::Leds, vec![vec![2, 1, 3]]),
        ];
        Held { stages: Stages { active, list }, rate: Some(code), groups }
    }

    fn writes(new: &Settings, h: &Held) -> Result<Vec<Write>, String> {
        plan(&CAPS, 50000, 1, new, h).map(|s| s.into_iter().flat_map(|s| s.write).collect())
    }

    #[test]
    fn settings_from_the_mouse() {
        let s = settings_of(&CAPS, &held(&[400, 800, 1600], 2, 2));
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, &s.dpi[..4]), (5, 3, 2, &[400, 800, 1600, 0][..]));
        let x: Vec<(&str, u16)> = s.extras.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(x, [("led1", 2), ("led2", 1), ("led3", 3), ("lod", 2), ("low_power", 30), ("sleep", 300)]);
        // every low power step survives the round trip through the byte
        for (p, _) in LOW_POWER {
            assert_eq!(Group::LowPower.parse(&[vec![percent_raw(*p)]]), [Some(*p)]);
        }
        // values the app has no choice for are left out: 90 s, asymmetric lift-off, smart tracking off
        let mut h = held(&[800], 1, 32);
        h.groups = vec![(Group::Sleep, vec![vec![0, 90]]), (Group::Lift, vec![vec![0, 4, 1], vec![0, 4, 4, 1]])];
        assert!(settings_of(&CAPS, &h).extras.is_empty());
        assert_eq!(settings_of(&CAPS, &h).rate_idx, 0);
        assert_eq!(Group::Lift.parse(&[vec![0, 4, 0], vec![0, 4, 1, 1]]), [None]);
        let angle = |a: &[u8]| Group::Angle.parse(&[a.to_vec()])[0];
        assert_eq!([angle(&[1, 0, 9]), angle(&[1, 1, 212]), angle(&[1, 1, 44])], [Some(ANGLE_OFF), Some(212), Some(44)]);
    }

    #[test]
    fn plan_writes_only_what_changed() {
        let h = held(&[400, 800, 1600], 2, 8);
        let s = settings_of(&CAPS, &h);
        assert_eq!(writes(&s, &h), Ok(vec![]));
        // one stage: live DPI first, then the whole table
        let mut n = s.clone();
        n.dpi[0] = 450;
        let w = writes(&n, &h).unwrap();
        assert_eq!(w[0], (SET_DPI, vec![1, 3, 32, 3, 32, 0, 0]));
        assert_eq!(w[1], ((24, 4, 6), hex("01 02 03 00 01 C2 01 C2 00 00 01 03 20 03 20 00 00 02 06 40 06 40 00 00")));
        assert_eq!(w.len(), 2);
        // another stage
        let mut n = s.clone();
        n.active_stage = 3;
        assert_eq!(writes(&n, &h).unwrap()[0], (SET_DPI, vec![1, 6, 64, 6, 64, 0, 0]));
        // polling and extras
        let mut n = s.clone();
        n.rate_idx = 5;
        n.extras.extend([("sleep".to_string(), 900), ("low_power".to_string(), 100), ("lod".to_string(), 3), ("led2".to_string(), 0)]);
        let want = [
            (SET_RATE_HS, vec![1, 2]),
            (SET_LIFT, vec![0, 4, 1, 2]),
            (SET_SLEEP, vec![3, 0x84]),
            (SET_LOW_POWER, vec![255]),
            (SET_LEDS, vec![2, 0, 3]),
        ];
        assert_eq!(writes(&n, &h).unwrap(), want);
        // what the mouse has but the app cannot name stays: 250 Hz, off-step stage, X != Y, missing extras
        let mut h = held(&[1234, 800], 2, 32);
        h.stages.list[0].2 = 900;
        let mut n = settings_of(&CAPS, &h);
        assert_eq!(n.rate_idx, KEEP);
        n.extras.clear();
        n.dpi[1] = 1600;
        let w = writes(&n, &h).unwrap();
        assert_eq!(w[1].1, hex("01 02 02 00 04 D2 03 84 00 00 01 06 40 06 40 00 00"));
        assert_eq!(w.len(), 2);
        // a rate is written over 250 Hz, but 250 Hz is never put back
        n.rate_idx = 1;
        let steps = plan(&CAPS, 50000, 1, &n, &h).unwrap();
        assert_eq!(steps[1], Step { write: vec![(SET_RATE_HS, vec![1, 64])], undo: vec![] });
    }

    /// Synapse's "number of stages": the table is written again with the stages that stay, numbered from 0.
    #[test]
    fn stage_count() {
        let mut h = held(&[400, 800, 1600], 3, 8);
        h.stages.list.iter_mut().for_each(|s| s.0 += 1); // a mouse that numbers from 1
        let mut n = settings_of(&CAPS, &h);
        n.dpi_count = 4;
        n.dpi[3] = 3200;
        let w = writes(&n, &h).unwrap();
        assert_eq!(w[1], ((31, 4, 6), hex("01 03 04 00 01 90 01 90 00 00 01 03 20 03 20 00 00 02 06 40 06 40 00 00 03 0C 80 0C 80 00 00")));
        (n.dpi_count, n.active_stage) = (1, 1);
        let w = writes(&n, &h).unwrap();
        assert_eq!(w, [(SET_DPI, vec![1, 1, 0x90, 1, 0x90, 0, 0]), ((10, 4, 6), hex("01 01 01 00 01 90 01 90 00 00"))]);
        n.active_stage = 2;
        assert!(writes(&n, &h).is_err());
        n.dpi_count = 5;
        n.dpi[3..5].copy_from_slice(&[3200, 50050]);
        assert!(writes(&n, &h).is_err());
    }

    #[test]
    fn plan_refuses() {
        let h = held(&[400, 800], 1, 8);
        let s = settings_of(&CAPS, &h);
        let bad = |f: &dyn Fn(&mut Settings)| {
            let mut n = s.clone();
            f(&mut n);
            assert!(plan(&CAPS, 33000, 1, &n, &h).is_err());
        };
        bad(&|n| n.dpi_count = 0);
        bad(&|n| n.dpi_count = 6);
        bad(&|n| n.dpi_count = 3); // the added stage has no DPI
        bad(&|n| n.active_stage = 0);
        bad(&|n| n.active_stage = 3);
        bad(&|n| n.dpi[1] = 825);
        bad(&|n| n.dpi[1] = 50);
        bad(&|n| n.dpi[1] = 33050);
        bad(&|n| n.rate_idx = 7);
        bad(&|n| n.scroll_reversed = true);
        bad(&|n| n.debounce_ms = 4);
        bad(&|n| n.extras.extend([("sleep".to_string(), 90)]));
        bad(&|n| n.extras.extend([("angle_fix".to_string(), 1)])); // not this model
        // a mouse without the polling command, and a setting that was not read
        let mut n = s.clone();
        n.rate_idx = 1;
        assert!(writes(&n, &Held { rate: None, ..h.clone() }).is_err());
        let mut cut = h.clone();
        cut.groups.retain(|(g, _)| *g != Group::Sleep);
        assert!(writes(&s, &cut).is_err());
        // the dongle lights of a preset are ignored on the cable
        let mut cable = h.clone();
        cable.groups.retain(|(g, _)| *g != Group::Leds);
        assert_eq!(writes(&s, &cable), Ok(vec![]));
        // per-model max
        let mut n = s.clone();
        n.dpi[1] = 33050;
        assert!(plan(&CAPS, 50000, 1, &n, &h).is_ok());
    }

    #[test]
    fn group_writes() {
        let w = |g: Group, v: u16, r: &[u8]| g.writes(2, &[Some(v)], &[r.to_vec()]);
        assert_eq!(w(Group::Angle, 250, &[2, 0, 9]), [(SET_ANGLE, vec![2, 1, 250])]);
        assert_eq!(w(Group::Angle, ANGLE_OFF, &[2, 1, 9]), [(SET_ANGLE, vec![2, 0, 9])]);
        assert_eq!(w(Group::Dimming, 2, &[2, 0, 0]), [(SET_DIMMING, vec![2, 1, 1])]);
        assert_eq!(w(Group::Dimming, 0, &[2, 1, 1]), [(SET_DIMMING, vec![2, 0, 1])]);
        assert_eq!(w(Group::WheelMode, 1, &[2, 0]), [(SET_WHEEL_MODE, vec![2, 1])]);
        assert_eq!(w(Group::WheelAccel, 1, &[2, 0]), [(SET_WHEEL_ACCEL, vec![2, 1])]);
        assert_eq!(w(Group::SmartReel, 1, &[2, 0]), [(SET_SMART_REEL, vec![2, 1])]);
        // from the asymmetric mode with smart tracking off, and back
        let r = [vec![0, 4, 0], vec![0, 4, 4, 1]];
        assert_eq!(Group::Lift.writes(1, &[Some(1)], &r), [(SET_TRACKING, vec![0, 4, 1]), (SET_LIFT, vec![0, 4, 1, 0])]);
        assert_eq!(Group::Lift.restore(&r), [(SET_LIFT, vec![0, 4, 4, 1]), (SET_TRACKING, vec![0, 4, 0])]);
    }

    #[test]
    fn lighting() {
        let h = |e: &[u8], b: u8| HeldLight { effect: e.to_vec(), bright: b };
        let red = h(&[1, 0, 0, 1, 255, 0, 0], 255);
        assert_eq!(HeldLight::parse(&[1, 0, 1, 0, 0, 1, 255, 0, 0, 7], &[1, 0, 255]), Some(red.clone()));
        assert_eq!(HeldLight::parse(&[1, 0, 1, 0, 0, 2, 255, 0, 0], &[1, 0, 255]), None);
        let l = light_of(&red);
        assert_eq!(l, Light { colors: vec![Some("#ff0000".into())], effect: Some(1), brightness: Some(100), speed: None });
        assert_eq!(plan_light(&red, &l), Ok(red.clone()));
        // every brightness level survives the round trip (floor when written, ceil when read)
        for p in 1..=100 {
            let w = plan_light(&red, &Light { brightness: Some(p), ..l.clone() }).unwrap();
            assert_eq!((w.bright as u32, light_of(&w).brightness), (p as u32 * 255 / 100, Some(p)));
        }
        let fx = |e: u8, c: &[&str], s: Option<u8>| {
            let colors = c.iter().map(|c| Some(c.to_string())).collect();
            plan_light(&red, &Light { effect: Some(e), colors, speed: s, ..l.clone() }).unwrap().effect
        };
        assert_eq!(fx(1, &["#0102FF"], None), [1, 0, 0, 1, 1, 2, 255]);
        assert_eq!(fx(2, &["#010203"], None), [2, 0, 0, 1, 1, 2, 3]);
        assert_eq!(fx(BREATHING_2, &["#010203"], None), [2, 0, 0, 2, 1, 2, 3, 0, 255, 0]); // Synapse's default green
        assert_eq!(fx(BREATHING_2, &["#010203", "#040506"], None), [2, 0, 0, 2, 1, 2, 3, 4, 5, 6]);
        assert_eq!(fx(BREATHING_RANDOM, &["#010203"], None), [2, 0, 0, 0]);
        assert_eq!(fx(3, &["#010203"], None), [3, 0, 0, 0]);
        assert_eq!(fx(4, &["#010203"], Some(1)), [4, 1, 33, 0]);
        assert_eq!(fx(5, &["#010203"], None), [5, 0, 2, 1, 1, 2, 3]);
        assert_eq!(fx(5, &["#010203"], Some(3)), [5, 0, 1, 1, 1, 2, 3]); // fastest = shortest
        for (e, _) in EFFECTS.iter().skip(1) {
            let b = fx(*e, &["#010203", "#040506"], None);
            assert!(effect_ok(&b), "{e}");
            assert_eq!(light_of(&h(&b, 1)).effect, Some(*e));
        }
        // off = brightness 0, the effect stays; on again = full unless a level is given
        let off = plan_light(&red, &Light { effect: Some(0), ..l.clone() }).unwrap();
        assert_eq!(off, h(&red.effect, 0));
        let shown = light_of(&off);
        assert_eq!((shown.effect, shown.brightness), (Some(0), None));
        assert_eq!(plan_light(&off, &shown), Ok(off.clone()));
        assert_eq!(plan_light(&off, &Light { effect: Some(1), ..shown.clone() }), Ok(red.clone()));
        assert_eq!(plan_light(&off, &Light { effect: Some(1), brightness: Some(50), ..shown }).unwrap().bright, 127);
        // an effect the app has no name for stays when only the brightness changes; None keeps everything
        let odd = h(&[8, 1, 40, 0], 255);
        assert_eq!(plan_light(&odd, &Light { brightness: Some(50), ..light_of(&odd) }), Ok(h(&odd.effect, 127)));
        assert_eq!(plan_light(&odd, &Light::default()).unwrap().effect, odd.effect);
        for bad in [
            Light { brightness: Some(0), ..l.clone() },
            Light { brightness: Some(101), ..l.clone() },
            Light { speed: Some(4), ..l.clone() },
            Light { effect: Some(8), ..l.clone() },
            Light { colors: vec![Some("red".into())], ..l.clone() },
        ] {
            assert!(plan_light(&red, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn no_collection_failure_expires() {
        let now = Instant::now();
        let timed = Failed { pid: 0x00BE, until: Some(now + NO_PATH_RETRY) };
        let held = Failed { pid: 0x00E5, until: None };
        let mut f = vec![timed, held];
        // both cables still in, before the retry time: both stay failed
        prune_failed(&mut f, &[0x00BF, 0x00BE, 0x00E5], now + Duration::from_secs(4));
        assert_eq!(f, vec![timed, held]);
        // after the retry time only the "no collection yet" one is tried again; open errors wait for unplugging
        prune_failed(&mut f, &[0x00BF, 0x00BE, 0x00E5], now + NO_PATH_RETRY);
        assert_eq!(f, vec![held]);
        prune_failed(&mut f, &[0x00BF], now + NO_PATH_RETRY);
        assert!(f.is_empty());
        // remembering again re-arms (or switches) the entry instead of adding a second one
        let mut r = Razer::default();
        let cable = PROVEN_MICE.iter().find(|m| m.pid == 0x00BE).unwrap();
        let dongle = PROVEN_MICE.iter().find(|m| m.pid == 0x00BF).unwrap();
        r.remember_failed(cable, Some(now));
        r.remember_failed(cable, None);
        r.remember_failed(dongle, None);
        assert_eq!(r.failed, vec![Failed { pid: 0x00BE, until: None }]);
    }

    #[test]
    fn cable_only_of_the_same_mouse() {
        let dongle = PROVEN_MICE.iter().find(|m| m.pid == 0x00BF).unwrap();
        let cable = PROVEN_MICE.iter().find(|m| m.pid == 0x00BE).unwrap();
        // the DeathAdder V4 Pro cable comes in: switch
        assert!(cable_came_in(&PROVEN_MICE, dongle, &[0x00BF, 0x00BE], &[]));
        // another Razer mouse on a cable, or one we could not open: stay on the dongle
        assert!(!cable_came_in(&PROVEN_MICE, dongle, &[0x00BF, 0x00E5], &[]));
        assert!(!cable_came_in(&PROVEN_MICE, dongle, &[0x00BF, 0x00BE], &[0x00BE]));
        assert!(!cable_came_in(&PROVEN_MICE, dongle, &[0x00BF], &[]));
        // already on the cable
        assert!(!cable_came_in(&PROVEN_MICE, cable, &[0x00BF, 0x00BE], &[]));
    }

    #[test]
    fn wired_dpi_check_is_rate_limited() {
        let now = Instant::now();
        assert!(due(None, now));
        assert!(!due(Some(now), now));
        assert!(due(Some(now), now + DPI_CHECK_EVERY));
    }


    #[derive(Clone)]
    struct Slot {
        stages: Vec<u8>,
        rate: u8,
        buttons: BTreeMap<u8, Record>,
        effect: BTreeMap<u8, Vec<u8>>,
        bright: BTreeMap<u8, u8>,
        /// Small settings stored per profile, by (class, get id), without the profile byte.
        small: BTreeMap<(u8, u8), Vec<u8>>,
    }

    /// A Razer mouse in memory. Answers like the real one: the data of a get, the echo of a set.
    pub struct Sim {
        slots: BTreeMap<u8, Slot>,
        active: u8,
        mode: u8,
        /// Small settings that are not stored per profile.
        small: BTreeMap<(u8, u8), Vec<u8>>,
        macros: BTreeMap<u16, (Vec<u8>, Vec<u8>)>,
        free: u32,
        unsupported: Vec<(u8, u8)>,
        /// Reads that get no answer.
        silent: Vec<(u8, u8)>,
        log: Vec<[u8; LEN]>,
        /// This write from now is not answered (and not stored), the ones after it are.
        skip: Option<usize>,
        /// The mouse accepts this command without keeping it.
        ignores: Option<(u8, u8)>,
    }

    const REGIONS: [u8; 2] = [1, 10];
    /// Largest DPI any Razer configurator accepts.
    const DPI_ANY_MAX: u16 = 50000;

    impl Sim {
        fn new(m: &Model) -> Sim {
            let list = [400, 800, 1600, 3200, 6400].iter().enumerate().map(|(i, d)| (i as u8, *d, *d)).collect();
            let stages = stage_writes(1, &Stages { active: 3, list })[1].1.clone();
            let rec = |r: &[u8]| -> Record { std::array::from_fn(|i| r.get(i).copied().unwrap_or(0)) };
            let mut buttons: BTreeMap<u8, Record> = [1, 2, 3, 4, 5, 9, 10].iter().map(|&i| (i, rec(&[1, 1, i]))).collect();
            if m.full {
                let more: [(u8, &[u8]); 6] = [
                    (11, &[6, 1, 1]), (12, &[6, 1, 2]), (14, &[7, 1, 4]), (15, &[6, 5, 5, 3, 32, 3, 32]), (52, &[1, 1, 104]), (53, &[1, 1, 105]),
                ];
                buttons.extend(more.iter().map(|(i, r)| (*i, rec(r))));
            }
            let slot = Slot {
                stages,
                rate: 8,
                buttons,
                effect: REGIONS.iter().map(|r| (*r, vec![3, 0, 0, 0])).collect(),
                bright: REGIONS.iter().map(|r| (*r, 255)).collect(),
                small: [
                    ((2, 0xB0), vec![0]), ((2, 0x96), vec![0]), ((2, 0x97), vec![1]), ((7, 0x93), vec![0, 2]), ((0x0B, 0x94), vec![0, 0]),
                ]
                .into(),
            };
            let ids: &[u8] = if m.full { &[1, 2, 4] } else { &[1] };
            Sim {
                slots: ids.iter().map(|i| (*i, slot.clone())).collect(),
                active: ids[0],
                mode: 0,
                small: [
                    ((7, 0x83), vec![1, 44]), ((7, 0x81), vec![77]), ((7, 0x95), vec![2, 1, 3]), ((0x0B, 0x83), vec![0, 4, 1]),
                    ((0x0B, 0x8B), vec![0, 4, 1, 1]),
                ]
                .into(),
                macros: [(0x1234, (vec![7; 250], vec![1, 4, 2, 4]))].into(),
                free: 4096,
                unsupported: vec![],
                silent: vec![],
                log: vec![],
                skip: None,
                ignores: None,
            }
        }

        pub fn answer(&mut self, q: &[u8; LEN]) -> [u8; LEN] {
            let (class, id, size) = (q[6], q[7], q[5] as usize);
            let mut r = *q;
            let set = id < 0x80;
            if self.unsupported.contains(&(class, id)) {
                r[0] = ST_NOT_SUPPORTED;
                return r;
            }
            if self.silent.contains(&(class, id)) {
                return r;
            }
            if set {
                self.log.push(*q);
                match self.skip {
                    Some(0) => {
                        self.skip = None;
                        return r; // status 0: no answer
                    }
                    Some(n) => self.skip = Some(n - 1),
                    None => {}
                }
            }
            r[0] = ST_OK;
            if set && self.ignores == Some((class, id)) {
                return r;
            }
            let out = self.data(class, id, size, &q[8..88]);
            r[5] = out.len() as u8;
            r[8..88].fill(0);
            r[8..8 + out.len()].copy_from_slice(&out);
            r
        }

        fn data(&mut self, class: u8, id: u8, size: usize, a: &[u8]) -> Vec<u8> {
            let word = |i: usize| u16::from_be_bytes([a[i], a[i + 1]]);
            let mid = word(0);
            let echo = a[..size].to_vec();
            let ids: Vec<u8> = self.slots.keys().copied().collect();
            let total = self.macros.len() as u16;
            match (class, id) {
                (0, 0x81) => return vec![1, 2],
                (0, 0x84) => return vec![self.mode, 0],
                (7, 0x80) => return vec![0, 200],
                (7, 0x84) => return vec![0, 0],
                (5, 0x81) => return [&[ids.len() as u8], &ids[..]].concat(),
                (5, 0x84) => return vec![self.active],
                (5, 0x04) => self.active = a[0],
                (0x0F, 0x80) => return REGIONS.iter().flat_map(|r| [*r, 1, 2, 1, 1]).collect(),
                (6, 0x80) => return total.to_be_bytes().to_vec(),
                (6, 0x8B) => {
                    let some = self.macros.keys().skip(mid as usize).take((size - 4) / 2).flat_map(|i| i.to_be_bytes());
                    return a[..4].iter().copied().chain(some).collect();
                }
                (6, 0x8E) => return [&[0, 9][..], &65536u32.to_be_bytes(), &self.free.to_be_bytes(), &[0; 4]].concat(),
                (6, 0x88) => return [&a[..2], &(self.macros[&mid].1.len() as u32).to_be_bytes()].concat(),
                (6, 0x03) => assert!(self.macros.remove(&mid).is_some()),
                (6, 0x08) => {
                    self.free -= keys::memory(word(4) as usize);
                    assert!(self.macros.insert(mid, (vec![0; 250], vec![0; word(4) as usize])).is_none());
                }
                (6, 0x8C) => return [&a[..6], &self.macros[&mid].0[word(2) as usize..][..size - 6]].concat(),
                (6, 0x0C) => self.macros.get_mut(&mid).unwrap().0[word(2) as usize..][..size - 6].copy_from_slice(&a[6..size]),
                (6, 0x89) => return [&a[..7], &self.macros[&mid].1[word(4) as usize..][..size - 7]].concat(),
                (6, 0x09) => self.macros.get_mut(&mid).unwrap().1[word(4) as usize..][..size - 7].copy_from_slice(&a[7..size]),
                _ => return self.per_profile(class, id, size, a),
            }
            echo
        }

        fn per_profile(&mut self, class: u8, id: u8, size: usize, a: &[u8]) -> Vec<u8> {
            let echo = a[..size].to_vec();
            let get = (class, id | 0x80);
            if let Some(v) = self.small.get_mut(&get) {
                if id < 0x80 {
                    *v = echo;
                }
                return v.clone();
            }
            let s = self.slots.get_mut(&a[0]).expect("a profile the mouse has");
            if let Some(v) = s.small.get_mut(&get) {
                if id < 0x80 {
                    *v = a[1..1 + v.len()].to_vec();
                }
                return [&a[..1], &v[..]].concat();
            }
            match (class, id) {
                (0, 0xC0) => return vec![a[0], s.rate],
                (0, 0x40) => s.rate = a[1],
                (4, 0x86) => return s.stages.clone(),
                (4, 0x06) => s.stages = echo.clone(),
                (4, 0x05) => {}
                (2, 0x8C) => return [&a[..3], &s.buttons[&a[1]][..]].concat(),
                (2, 0x0C) => drop(s.buttons.insert(a[1], std::array::from_fn(|i| a[3 + i]))),
                (0x0F, 0x82) => return [&a[..2], &s.effect[&REGIONS[0]][..]].concat(),
                (0x0F, 0x02) => drop(s.effect.insert(a[1], a[2..size].to_vec())),
                (0x0F, 0x84) => return vec![a[0], a[1], s.bright[&REGIONS[0]]],
                (0x0F, 0x04) => drop(s.bright.insert(a[1], a[2])),
                _ => panic!("{class:02X} {id:02X}"),
            }
            echo
        }

        /// (class, id, first two argument bytes) of the writes since the last call.
        fn sent(&mut self) -> Vec<(u8, u8, [u8; 2])> {
            std::mem::take(&mut self.log).iter().map(|f| (f[6], f[7], [f[8], f[9]])).collect()
        }
    }

    fn open(m: &'static Model) -> (Razer, Ctx) {
        let dir = std::env::temp_dir().join(format!("wisp-razer-{}", std::process::id()));
        let _ = CONFIG_DIR.set(dir);
        let cx = cx();
        let mut d = Razer::new(m);
        d.mouse = m.mice.iter().find(|m| m.dongle);
        d.sim = Some(Sim::new(m));
        d.read_all(&cx);
        assert!(sim(&mut d).sent().is_empty(), "reading writes nothing");
        (d, cx)
    }

    fn sim(d: &mut Razer) -> &mut Sim {
        d.sim.as_mut().unwrap()
    }

    fn extras(s: &mut Settings, x: &[(&str, u16)]) {
        s.extras.extend(x.iter().map(|(k, v)| (k.to_string(), *v)));
    }

    #[test]
    fn simulated_standard_mouse() {
        let (mut d, cx) = open(&PROVEN);
        let st = cx.state();
        let s = st.settings.clone().unwrap();
        assert!(st.responding && st.error.is_none());
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.dpi[2]), (5, 3, 3, 1600));
        assert_eq!((st.buttons, st.profile, st.light.is_none()), (Some(DEFAULT_BUTTONS), None, true));
        crate::driver::check_settings(&CAPS, 50000, &s, &s).unwrap();

        // everything in one apply
        let mut n = s.clone();
        (n.active_stage, n.dpi[0], n.rate_idx) = (1, 50000, 5);
        extras(&mut n, &[("sleep", 60), ("lod", 1), ("low_power", 5), ("led1", 4)]);
        d.apply_settings(&cx, n.clone()).unwrap();
        assert_eq!(cx.state().settings, Some(n.clone()));
        let order = [(4, 5, [1, 0xC3]), (4, 6, [1, 1]), (0, 0x40, [1, 2]), (0x0B, 0x0B, [0, 4]), (7, 3, [0, 60]), (7, 1, [13, 0]), (7, 0x15, [4, 1])];
        assert_eq!(sim(&mut d).sent(), order);
        d.apply_settings(&cx, n.clone()).unwrap();
        assert!(sim(&mut d).sent().is_empty());

        // a write that is not answered: what was already written goes back
        sim(&mut d).skip = Some(3);
        assert!(d.apply_settings(&cx, s.clone()).is_err());
        assert_eq!(cx.state().settings, Some(n.clone()));
        // the mouse says ok but keeps the old value
        sim(&mut d).ignores = Some((7, 3));
        assert!(d.apply_settings(&cx, s.clone()).unwrap_err().contains("read-back"));
        assert_eq!(cx.state().settings, Some(n.clone()));
        sim(&mut d).ignores = None;

        // Synapse holds the mouse
        sim(&mut d).sent();
        sim(&mut d).mode = DRIVER_MODE;
        assert!(d.apply_settings(&cx, s.clone()).unwrap_err().starts_with(HELD_PREFIX));
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x20, 2, 0, 0];
        assert!(d.apply_buttons(&cx, b).unwrap_err().starts_with(HELD_PREFIX));
        assert!(sim(&mut d).sent().is_empty());
        sim(&mut d).mode = 0;
        // a read without an answer (stages, polling, one setting, the mode) refuses the whole apply
        for q in [(4, 0x86), (0, 0xC0), (7, 0x83), (0x0B, 0x8B), (0, 0x84)] {
            sim(&mut d).silent = vec![q];
            assert!(d.apply_settings(&cx, s.clone()).is_err(), "{q:02X?}");
            assert!(sim(&mut d).sent().is_empty(), "{q:02X?}");
        }
        sim(&mut d).silent.clear();

        // the DPI button
        sim(&mut d).slots.get_mut(&1).unwrap().stages[1] = 2;
        assert!(d.refresh_stage(&cx));
        assert_eq!(cx.state().settings.unwrap().active_stage, 2);
        assert_eq!(d.fresh_settings(&cx).unwrap().unwrap().active_stage, 2);

        // a setting the firmware does not know is left out, the rest works; no macros, light or profiles here
        sim(&mut d).unsupported = vec![(7, 0x95), (0x0B, 0x8B)];
        d.read_all(&cx);
        let x = cx.state().settings.unwrap().extras;
        assert_eq!(x.keys().collect::<Vec<_>>(), ["low_power", "sleep"]);
        assert!(d.set_profile(&cx, 1).is_err() && d.apply_light(&cx, &Light::default()).is_err() && d.upload_macro(&cx, &[], &[]).is_err());
    }

    #[test]
    fn dongle_lights_are_not_asked_on_the_cable() {
        let (mut d, cx) = open(&PROVEN);
        assert!(cx.state().settings.unwrap().extras.contains_key("led1"));
        d.mouse = PROVEN_MICE.iter().find(|m| !m.dongle);
        d.read_all(&cx);
        assert!(!cx.state().settings.unwrap().extras.contains_key("led1"));
    }

    #[test]
    fn simulated_viper_angle() {
        let (mut d, cx) = open(&VIPER_HS);
        let mut s = cx.state().settings.unwrap();
        assert_eq!(s.extras["angle_fix"], ANGLE_OFF);
        extras(&mut s, &[("angle_fix", 212)]);
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!(sim(&mut d).slots[&1].small[&(0x0B, 0x94)], [1, 212]);
        s.dpi[4] = 33050;
        assert!(d.apply_settings(&cx, s).is_err());
    }

    #[test]
    fn simulated_buttons() {
        let (mut d, cx) = open(&PROVEN);
        let dir = CONFIG_DIR.get().unwrap().join("mouse-backup");
        let mine = || {
            let all = std::fs::read_dir(&dir).into_iter().flatten().flatten();
            all.filter(|e| e.file_name().to_string_lossy().starts_with("razer-00BF-")).count()
        };
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x10, 1, 6, 0]; // Ctrl+C
        b[7] = [0, 0, 0, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        assert_eq!(sim(&mut d).sent(), [(2, 0x0C, [1, 4]), (2, 0x0C, [1, 10])]);
        assert_eq!(sim(&mut d).slots[&1].buttons[&4], [2, 2, 1, 6, 0, 0, 0]);
        assert!(mine() >= 1);
        // refused before anything is sent: left button, a button the mouse does not have, an action it does not have
        for (slot, code) in [(0, [0x20, 2, 0, 0]), (5, [0x20, 2, 0, 0]), (3, [0x70, 0, 1, 0]), (3, [0xC0, 0x8C, 1, 0])] {
            let mut n = b;
            n[slot] = code;
            assert!(d.apply_buttons(&cx, n).is_err(), "{slot}");
        }
        // a slot nothing is known about stays as it is
        d.apply_buttons(&cx, [UNKNOWN_BUTTON; 8]).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        assert!(sim(&mut d).sent().is_empty());
        // a Synapse record shows as raw, stays when another button changes, and comes back when a write fails
        let odd = [12, 1, 1, 0, 0, 0, 0];
        sim(&mut d).slots.get_mut(&1).unwrap().buttons.insert(5, odd);
        d.read_all(&cx);
        let mut n = cx.state().buttons.unwrap();
        assert_eq!(n[4], [0xC0, 0x8C, 1, 0]);
        n[3] = [0x20, 8, 0, 0];
        d.apply_buttons(&cx, n).unwrap();
        assert_eq!(sim(&mut d).slots[&1].buttons[&5], odd);
        let before = sim(&mut d).slots[&1].buttons.clone();
        (n[4], n[7]) = ([0x20, 1, 0, 0], [0x20, 4, 0, 0]);
        sim(&mut d).skip = Some(1);
        assert!(d.apply_buttons(&cx, n).is_err());
        assert_eq!(sim(&mut d).slots[&1].buttons, before);
        assert_eq!(cx.state().buttons.unwrap()[4], [0xC0, 0x8C, 1, 0]);
    }

    #[test]
    fn simulated_basilisk_profiles_and_light() {
        let (mut d, cx) = open(&BASILISK);
        let st = cx.state();
        assert_eq!((st.profile, st.buttons.unwrap()[5]), (Some(1), [0xC0, 0x46, 3, 32]));
        assert_eq!(st.settings.as_ref().unwrap().extras["smart_reel"], 1);
        let l = st.light.unwrap();
        assert_eq!((l.effect, l.brightness), (Some(FX_SPECTRUM), Some(100)));

        // light: every region of the active profile
        let n = Light { effect: Some(FX_STATIC), colors: vec![Some("#102030".into())], brightness: Some(50), speed: None };
        d.apply_light(&cx, &n).unwrap();
        assert_eq!(cx.state().light, Some(n.clone()));
        assert_eq!(sim(&mut d).sent(), [(15, 2, [1, 1]), (15, 2, [1, 10]), (15, 4, [1, 1]), (15, 4, [1, 10])]);
        sim(&mut d).skip = Some(2);
        assert!(d.apply_light(&cx, &Light { effect: Some(FX_WAVE), brightness: Some(1), ..n.clone() }).is_err());
        assert_eq!(cx.state().light, Some(n));
        assert_eq!(sim(&mut d).slots[&1].effect[&10], [1, 0, 0, 1, 0x10, 0x20, 0x30]);

        // position 3 is profile id 4; there is no fourth one
        d.set_profile(&cx, 3).unwrap();
        assert_eq!((cx.state().profile, d.profile), (Some(3), 4));
        assert_eq!(cx.state().light.unwrap().effect, Some(FX_SPECTRUM));
        assert_eq!(d.set_profile(&cx, 4).unwrap_err(), NO_PROFILE);
        sim(&mut d).sent();
        let mut s = cx.state().settings.unwrap();
        extras(&mut s, &[("wheel_mode", 1), ("dimming", 1), ("wheel_accel", 1), ("smart_reel", 0)]);
        d.apply_settings(&cx, s.clone()).unwrap();
        let sent = sim(&mut d).sent();
        assert!(sent.len() == 4 && sent.iter().all(|w| w.2[0] == 4), "{sent:?}");
        assert_eq!(sim(&mut d).slots[&1].small[&(2, 0xB0)], [0]);

        // the profile button on the mouse: nothing meant for one profile goes into another
        sim(&mut d).active = 2;
        s.dpi[0] = 500;
        assert_eq!(d.apply_settings(&cx, s).unwrap_err(), OTHER_PROFILE);
        assert!(sim(&mut d).sent().is_empty());
        assert_eq!(cx.state().profile, Some(2));
        sim(&mut d).active = 1;
        d.refresh_model(&cx);
        assert_eq!(cx.state().profile, Some(1));
    }

    #[test]
    fn simulated_macros() {
        use crate::protocol::{MacroEvent, MacroKind};
        let (mut d, cx) = open(&BASILISK);
        let of = |n: usize| {
            let e = |down| MacroEvent { kind: MacroKind::Key, code: 4, down, delay: 300 };
            Some(Macro { name: format!("m{n}"), events: (0..n).map(|i| e(i % 2 == 0)).collect() })
        };
        let synapse = sim(&mut d).macros[&0x1234].clone();
        let mut b = cx.state().buttons.unwrap();
        let mut w = b;
        w[6] = [0xC0, 18, 1, 0];
        assert!(d.apply_buttons(&cx, w).unwrap_err().contains("scroll"));
        b[4] = [0x70, 1, 3, 0];
        assert!(d.apply_buttons(&cx, b).is_err(), "slot 2 is empty");
        d.upload_macro(&cx, &[None, of(100)], &[]).unwrap();
        let (name, data) = sim(&mut d).macros[&0x5701].clone();
        assert_eq!((&name[16..22], data.len()), (&[200, 0, 0, 0, b'm', b'1'][..], 500));
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(sim(&mut d).slots[&1].buttons[&5], [3, 3, 0x57, 1, 3, 0, 0]);
        // the same again: nothing sent; another one in a slot a button plays: only without `keep`
        sim(&mut d).sent();
        d.upload_macro(&cx, &[None, of(100)], &[1]).unwrap();
        assert!(d.upload_macro(&cx, &[None, of(2)], &[1]).is_err());
        assert!(sim(&mut d).sent().is_empty());
        // cut off in the middle: the old macro is back
        sim(&mut d).skip = Some(3);
        assert!(d.upload_macro(&cx, &[None, of(2)], &[]).is_err());
        assert_eq!(sim(&mut d).macros[&0x5701], (name, data));
        d.upload_macro(&cx, &[None, of(2)], &[]).unwrap();
        assert_eq!(sim(&mut d).macros[&0x5701].1, [1, 4, 0x12, 1, 44, 2, 4, 0x12, 1, 44]);
        // full memory, too many slots, an id of ours that holds someone else's macro
        sim(&mut d).free = 511;
        sim(&mut d).sent();
        assert!(d.upload_macro(&cx, &[of(2)], &[]).unwrap_err().contains("penuh"));
        sim(&mut d).free = 4096;
        assert!(d.upload_macro(&cx, &vec![of(2); 9], &[]).is_err());
        sim(&mut d).macros.insert(0x5700, (vec![9; 250], vec![1, 4]));
        assert!(d.upload_macro(&cx, &[of(2)], &[]).is_err());
        assert!(sim(&mut d).sent().is_empty());
        assert_eq!(sim(&mut d).macros[&0x1234], synapse);
        // more macros than one id list holds
        sim(&mut d).macros.extend((1..=70).map(|i| (i, (vec![7; 250], vec![1, 4]))));
        d.upload_macro(&cx, &[None, None, of(2)], &[]).unwrap();
    }

    #[test]
    fn detected_only_sends_nothing() {
        let cx = cx();
        let mut r = Razer::new(&OTHER);
        // refused before the device is even looked at
        assert!(matches!(r.exchange(&frame(0, GET_FIRMWARE, &[])), Err(XErr::Refused)));
        r.mouse = OTHER.mice.first();
        assert!(r.read_battery(&cx).is_none());
        r.refresh_model(&cx);
        assert_eq!(r.fresh_settings(&cx), Ok(None));
        assert!(r.apply_settings(&cx, DEFAULT_SETTINGS).is_err() && r.apply_buttons(&cx, DEFAULT_BUTTONS).is_err());
        r.read_all(&cx);
        let s = cx.state();
        assert!(s.responding && s.settings.is_none() && s.battery.is_none());
        assert_eq!(s.firmware.map(|f| f.model), Some(format!("Razer {}", OTHER.mice[0].name)));
        assert!(r.is_open());
        assert!(!CAPS_OTHER.settings && !CAPS_OTHER.battery && CAPS_OTHER.rates_hz.is_empty());
    }

    #[test]
    fn proven_without_device_writes_nothing() {
        let cx = cx();
        let mut r = Razer::default();
        r.mouse = PROVEN.mice.first();
        // no device: no fresh read (the worker uses State) and State is left alone
        assert_eq!(r.fresh_settings(&cx), Ok(None));
        assert!(cx.state().settings.is_none());
        // the first read fails (no device), so nothing else is sent and the apply fails
        assert!(r.apply_settings(&cx, DEFAULT_SETTINGS).is_err());
        assert!(!r.is_open());
    }

    fn groups() -> [(&'static Model, &'static [Mouse]); 4] {
        [(&PROVEN, &PROVEN_MICE), (&VIPER_HS, &VIPER_HS_MICE), (&BASILISK, &BASILISK_MICE), (&OTHER, &OTHER_MICE)]
    }

    #[test]
    fn pid_tables() {
        let mut pids: Vec<u16> = groups().iter().flat_map(|(_, m)| m.iter().map(|m| m.pid)).collect();
        let n = pids.len();
        pids.sort();
        pids.dedup();
        assert_eq!((pids.len(), n), (125, 125), "duplicate PID (or one in two models)");
        // Synapse Web: DeathAdder V4 Pro 190 / dongle 191, Viper V4 Pro 229 / 230, Basilisk V4 Pro 226 / 227,
        // DeathAdder V4 Pro Carbon Fiber 239 / 240, Viper V4 HyperSpeed 45061, DeathAdder V4 HyperSpeed 45063
        let proven = [
            (190, false), (191, true), (229, false), (230, true), (226, false), (227, true), (239, false), (240, true), (45061, true), (45063, true),
        ];
        let all: Vec<&Mouse> = groups()[..3].iter().flat_map(|(_, m)| m.iter()).collect();
        assert_eq!(all.len(), proven.len());
        for (pid, dongle) in proven {
            let m = all.iter().find(|m| m.pid == pid).unwrap();
            assert_eq!(m.dongle, dongle, "{pid}");
            assert_eq!(m.max_dpi, if pid == 45061 { 33000 } else { 50000 }, "{pid}");
        }
        assert!(OTHER_MICE.iter().all(|m| m.max_dpi == 0));
        // usb_ids: exactly each model's own PIDs, no HyperPolling dongle
        for (m, mice) in groups() {
            let ids: Vec<(u16, u16)> = mice.iter().map(|m| (VID, m.pid)).collect();
            assert_eq!(m.caps.usb_ids, &ids[..], "{}", m.caps.id);
            assert_eq!(m.proven, m.caps.settings);
            assert!(!m.caps.verified);
        }
        assert!(pids.iter().all(|&p| p != 0x00B3 && p != 0x0095));
    }

    #[test]
    fn caps_match_the_models() {
        for m in [&PROVEN, &VIPER_HS, &BASILISK] {
            let c = m.caps;
            assert_eq!((c.rates_hz, c.max_stages), (if std::ptr::eq(m, &VIPER_HS) { &RATES_4K[..] } else { &RATES_HZ[..] }, 5));
            // every extra is written by exactly one group, and the other way round
            let mut keys: Vec<&str> = m.groups.iter().flat_map(|g| g.keys()).copied().collect();
            let mut x: Vec<&str> = c.extras.iter().map(|x| x.key).collect();
            keys.sort();
            x.sort();
            assert_eq!(keys, x, "{}", c.id);
            // the left button is locked, every other slot with a button can be changed
            let slots: Vec<usize> = (1..8).filter(|&i| m.button_ids[i] != 0).collect();
            assert_eq!(c.onboard.remappable, slots, "{}", c.id);
            // a slot has a name exactly when the mouse has that button
            let named: Vec<bool> = c.onboard.button_labels.iter().map(|l| !l.is_empty()).collect();
            assert_eq!(named, m.button_ids.map(|i| i != 0), "{}", c.id);
            assert!(c.extras.iter().all(|x| crate::driver::slider(x.key).is_none()), "{}: key of a shared slider", c.id);
            assert!(m.button_ids.iter().all(|i| *i == 0 || m.all_buttons.contains(i)));
            assert_eq!((c.macros, c.onboard.profiles > 0, c.onboard.lighting.is_some()), (m.full, m.full, m.full));
            // every choice of every extra makes frames the whitelist takes
            for g in m.groups {
                for k in g.keys() {
                    for (v, _) in c.extras.iter().find(|x| x.key == *k).unwrap().options {
                        let want: Vec<_> = g.keys().iter().map(|o| (o == k).then_some(*v)).collect();
                        let raw = vec![vec![1, 0, 0, 0], vec![1, 0, 0, 0]];
                        for (cmd, args) in g.writes(1, &want, &raw) {
                            assert!(allowed(&frame(0, cmd, &args), &gate(m)), "{k} {v}");
                        }
                    }
                }
            }
        }
        assert!(CAPS_OTHER.onboard == NO_ONBOARD && CAPS_OTHER.max_stages == 0);
        assert_eq!(ANGLE.len(), 90);
        for (v, label) in &ANGLE[1..] {
            let deg = if *v > 44 { *v as i32 - 256 } else { *v as i32 };
            assert_eq!(*label, format!("{deg}°"));
        }
    }

    /// The DeathAdder V4 HyperSpeed shares everything with the other mice of its group but 8000 Hz.
    #[test]
    fn deathadder_hyperspeed_has_no_8000_hz() {
        let mut d = Razer::new(&PROVEN);
        for m in &PROVEN_MICE {
            d.mouse = Some(m);
            let c = d.caps();
            assert_eq!((c.id, c.rates_hz.contains(&8000)), ("razer", m.pid != 0xB007), "{}", m.name);
            assert_eq!(d.eight_k(), m.pid != 0xB007);
            assert_eq!((c.dpi_max, c.extras.len(), c.models, c.usb_ids), (CAPS.dpi_max, CAPS.extras.len(), CAPS.models, CAPS.usb_ids));
        }
    }

    /// Per-model limits hold exactly the DPI values plan() takes for that model.
    #[test]
    fn model_limits_match_plan() {
        for (model, mice) in &groups()[..3] {
            for m in mice.iter() {
                let c = model.caps;
                let l = limits_for(c, m).expect("proven mice have a max");
                assert_eq!(l.rates_hz, None);
                let r = l.dpi_ranges.unwrap();
                assert_eq!(r.len(), 1);
                let h = Held { groups: vec![], ..held(&[800], 1, 8) };
                let mut s = settings_of(c, &h);
                for v in (0..=DPI_ANY_MAX + 100).step_by(10) {
                    s.dpi[0] = v;
                    let ok = v == 800 || plan(c, m.max_dpi, 1, &s, &h).is_ok();
                    assert_eq!(r[0].contains(v), ok, "{} dpi {v}", m.name);
                }
                assert!(r[0].contains(m.max_dpi) && !r[0].contains(m.max_dpi + 50) && !r[0].contains(50));
            }
        }
        assert!(OTHER_MICE.iter().all(|m| limits_for(&CAPS_OTHER, m).is_none()));
    }

    /// Behind the code that talks to Windows (see `razer_om`).
    #[test]
    fn answers_through_windows() {
        use crate::replay::{col, feature_mouse, whole_app};
        for m in [&PROVEN, &VIPER_HS, &BASILISK] {
            for mouse in m.mice {
                let (mut s, mut reply) = (Sim::new(m), [0u8; LEN]);
                let _m = feature_mouse(VID, mouse.pid, "Razer", &[col(1, 2, 9, 0, FEATURE_LEN), col(1, 6, 16, 0, 0)], move |f| {
                    if let Some(q) = f {
                        reply = s.answer(q.try_into().unwrap());
                    }
                    reply.to_vec()
                });
                let (was, now) = whole_app(|s| s.dpi[0] = 900);
                assert_eq!((was.settings.unwrap().dpi[0], was.buttons.is_some()), (400, true), "{:04X}", mouse.pid);
                assert_eq!(now.settings.unwrap().dpi[0], 900, "{:04X}", mouse.pid);
            }
        }
    }
}
