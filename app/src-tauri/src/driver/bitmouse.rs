// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/bitmouse/index.ts, src/drivers/atk/bitmouse-hid.ts
// (DPI grids of PAW3955 MASTER and CORE26K, reply checks from captures/vxe-r1-nk); see docs/bitmouse-protocol.md, Sources.
//! ATK mice on the hub's second protocol, "BITMOUSE" (newer Dragonfly A9 Plus / Pro Max / Ultimate / Mini / Air, ZERO,
//! F1 V3, X1, PHANTOM, Flux 9). One driver, one `Group` per sensor class; the exact mouse is found from its CID/MID.
//!
//! Protocol (docs/bitmouse-protocol.md), proven from the official ATK V HUB web configurator (hub.atk.pro, build
//! 3.2.37, chunk `filter-Bb91Xg54.js`, the hub's `solutionProvider: BITMOUSE` controller). The bundle was saved as text
//! and read, never run, and nothing was sent to a mouse while writing this driver.
//! - vendor collection usage page 0xFF05, usage 1, VID 0x373B; output report ID 8, 63 data bytes:
//!   `ck 72 paramLen sn target cmd cmdLen data...`, ck = sum(bytes 1..63) & 0xFF, sn 0, target 0 (cable or the
//!   receiver itself) / 1 (the mouse behind a receiver). The reply carries the cmd at byte 5, a status at byte 2
//!   (0 ok, 2 = not yet, 0xFF = error) and its data from byte 7.
//! - settings by command (one per setting), read back with GetCurrentMouseConfig (9) and GetAddressData (23).
//! - the mouse is identified by MouseCidMid (74, operate 0 = read), looked up in the hub's own BITMOUSE table. Its
//!   CID/MID numbers overlap the Compx ones (BITMOUSE 2,4 = A9 Plus NK, Compx 2,4 = F1 PRO MAX): only the usage page
//!   tells the families apart, so this driver opens FF05 collections only and never takes a Compx (FF04) mouse.
//!
//! What we send is limited by `allowed()`: reads (config, address data in the hub's own ranges, battery, charging,
//! version, device type, CID/MID read, feature bits, scroll-reverse read) and the hub's setters for polling (never the
//! 8000 Hz code), DPI stage, LOD, debounce, motion sync, angle snap, ripple, sleep, sensor angle, scroll reverse, DPI
//! light and button records. Never: Reset (19), SetSensorModel (31), SetPerformanceMode (37), CID/MID write (74
//! operate 1), anything from 128 up but the feature-bit read (177): dongle pairing / clear pairing (130/131), dongle
//! light, firmware image / update / recovery (128..133, 144/145), and no macro (6), profile (10), far distance (27),
//! BHOP (34), centre point, dynamic sensitivity, frame sync, turn-around or hall switch commands.
//!
//! Not handled here (see the doc): macros (one macro per button, write-only), onboard profiles (count not proven),
//! keyboard / media / fire-key button actions (their write and read layouts differ, only provable on a mouse), the
//! performance mode ("competitive firmware", 20K fps / 8K), and VXE-branded and unnamed BITMOUSE mice.

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, ButtonAction, Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Limits, Onboard, RAW_BUTTON, TOGGLE};
use crate::hid;
use crate::protocol::{Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS};

pub const VID: u16 = 0x373B;
pub const USAGE_PAGE: u16 = 0xFF05;
pub const USAGE: u16 = 1;
pub const RID: u8 = 8;
/// Frame length without the report ID (the hub's `SIZE`).
pub const LEN: usize = 63;
const CODE: u8 = 0x72;
/// First data byte (the hub's `baseOffset`).
const BASE: usize = 7;
/// Unsolicited report: byte 2 (after the report ID) = 0x73, byte 3 = type (1 DPI, 2 profile, 4 sleep, 5 wake).
const EVENT: u8 = 0x73;
const STATUS_BUSY: u8 = 2;
const STATUS_ERROR: u8 = 0xFF;
/// `target`: the receiver itself / the mouse behind it (cable: always 0).
const TO_DONGLE: u8 = 0;
const TO_MOUSE: u8 = 1;

// commands (the hub's enum `h`)
const SET_RATE: u8 = 1;
const SET_DPI: u8 = 2;
const SET_LOD: u8 = 3;
const SET_BUTTON: u8 = 5;
const GET_BATTERY: u8 = 7;
const GET_CONFIG: u8 = 9;
const SET_ANGLE_SNAP: u8 = 11;
const SET_RIPPLE: u8 = 12;
const SET_MOTION_SYNC: u8 = 13;
const GET_CHARGING: u8 = 15;
const SET_LIGHT: u8 = 20;
const SET_SLEEP: u8 = 21;
const SET_DEBOUNCE: u8 = 22;
const GET_ADDR: u8 = 23;
const GET_DEVICE_TYPE: u8 = 26;
const GET_VERSION: u8 = 28;
const SET_SENSOR_ANGLE: u8 = 33;
const SCROLL_REVERSE: u8 = 39;
const CIDMID: u8 = 74;
const GET_FEATURES: u8 = 177;
/// GetMouseFeatureSupport bit of the scroll direction command.
const FEATURE_SCROLL_REVERSE: u8 = 2;

// GetAddressData areas the hub reads
const A_DPI: u16 = 1; // 7 x 10 bytes: current stage, count, 8 x [x lo, x hi, y lo, y hi, b, g, r, 0]
const DPI_LEN: usize = 70;
const A_LIGHT: u16 = 76; // [mode, brightness, speed]
const A_KEYS: u16 = 82; // 3 x 10 bytes: 6 x [class, modifiers, mouse, key lo, key hi]
const KEYS_LEN: usize = 30;
const A_ANGLE: u16 = 2692; // [enabled, degrees as i8]
const CHUNK: usize = 10;

/// GetCurrentMouseConfig data offsets.
const C_RATE: usize = 2;
const C_LOD: usize = 5; // "offsetCalibration" = LOD code - 1
const C_MOTION_SYNC: usize = 6;
const C_ANGLE_SNAP: usize = 7; // "linearCorrection"
const C_RIPPLE: usize = 8;
const C_SLEEP: usize = 9; // u16 LE seconds
const C_DEBOUNCE: usize = 11; // "stabilizationTime"
const CONFIG_LEN: usize = 18;

pub const STAGES: usize = 8;
/// Button records (left, right, middle, back, forward, bottom) = Wispmouse slots 0..5.
const KEYS: usize = 6;
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
/// Pause between two writes (the hub waits 50 ms between its tasks, 20 ms between frames of one task).
const GAP: Duration = Duration::from_millis(20);
/// `rate_idx` / `active_stage` of a value that cannot be shown (8000 Hz set by the hub); in a request it keeps the mouse's.
const KEEP: u8 = 0;

/// Polling: Wispmouse rates and their wire codes (hub enum `ne`: 1000=0, 500=1, 250=2, 125=3, 8000=4, 4000=5, 2000=6).
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const RATE_CODES: [u8; 6] = [3, 2, 1, 0, 6, 5];
const RATE_8000: u8 = 4;
const DEBOUNCE: &[u8] = &[0, 1, 2, 4, 8, 15, 20];
const SLEEP: &[(u16, &str)] = &[
    (30, "30 dtk"),
    (60, "1 mnt"),
    (120, "2 mnt"),
    (180, "3 mnt"),
    (300, "5 mnt"),
    (1200, "20 mnt"),
    (1500, "25 mnt"),
    (1800, "30 mnt"),
];
const LOD_12: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
const LOD_3950: &[(u16, &str)] = &[(3, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
/// PAW3950 Ultra / PAW3955 MASTER ("SilenceHeightUltimate"): code 1..11 = 0.7..1.7 mm.
const LOD_ULTRA: &[(u16, &str)] = &[
    (1, "0,7 mm"),
    (2, "0,8 mm"),
    (3, "0,9 mm"),
    (4, "1,0 mm"),
    (5, "1,1 mm"),
    (6, "1,2 mm"),
    (7, "1,3 mm"),
    (8, "1,4 mm"),
    (9, "1,5 mm"),
    (10, "1,6 mm"),
    (11, "1,7 mm"),
];
const ANGLE: &str = "angle_tune";
const ANGLE_MAX: i8 = 30;
/// (extras key, SetXxx command, GetCurrentMouseConfig offset) of the on/off settings.
const TOGGLES: [(&str, u8, usize); 3] =
    [("motion_sync", SET_MOTION_SYNC, C_MOTION_SYNC), ("angle_snap", SET_ANGLE_SNAP, C_ANGLE_SNAP), ("ripple", SET_RIPPLE, C_RIPPLE)];

// DPI light: wire values of the hub's three-step lists
const LIGHT_MODES: [u8; 3] = [0, 1, 2]; // off, breathing, steady
const BRIGHT: [u8; 3] = [85, 170, 255];
const SPEED: [u8; 3] = [10, 15, 20];
const LIGHT: Lighting =
    Lighting { stage_colors: true, effects: &[(0, "Mati"), (2, "Menyala"), (1, "Bernapas")], brightness: (1, 3), speed: (1, 3) };

const MODE_CABLE: &str = "Kabel USB";
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_NEARLINK: &str = "NearLink";

/// DPI / LOD family of a mouse, from the hub's per-sensor table (`mouse-skins` chunk, `L`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sensor {
    P3311,
    P3315,
    P3395Se,
    Core26k,
    P3395Ultra,
    P3950Dm,
    P3950Ultra,
    P3955,
}

/// One mouse of the hub's BITMOUSE table (ATK and VXE).
#[derive(Debug, PartialEq)]
pub struct Mouse {
    /// Its own (cable) product ID.
    pub pid: u16,
    pub cid: u8,
    pub mid: u32,
    pub name: &'static str,
    pub sensor: Sensor,
    /// `deviceFeatures.DpiRgb` is not false: DPI light and stage colours.
    pub light: bool,
    /// `deviceFeatures.SensorAngle` is not false.
    pub angle: bool,
    /// `deviceFeatures.BottomButton` is not false (sixth button under the wheel / on the base).
    pub bottom: bool,
    /// `noZeroKeyDebounce`: the hub leaves out 0 ms.
    pub no_zero_debounce: bool,
    /// `deviceFeatures.KeyDebounceDelay` is not false.
    pub debounce: bool,
}

#[allow(clippy::too_many_arguments)]
const fn m(pid: u16, cid: u8, mid: u32, name: &'static str, sensor: Sensor, light: bool, angle: bool, bottom: bool, no_zero_debounce: bool, debounce: bool) -> Mouse {
    Mouse { pid, cid, mid, name, sensor, light, angle, bottom, no_zero_debounce, debounce }
}

/// Every ATK and VXE mouse of the hub's BITMOUSE list: (cable PID, CID, MID, name, sensor, light, angle, bottom button,
/// no 0 ms debounce, debounce).
pub static MICE: &[Mouse] = &[
    m(0x1222, 2, 2, "ATK A9 SE NK", Sensor::P3311, false, false, true, true, true),
    m(0x130F, 2, 32, "ATK A9 SE 3.0 NK", Sensor::P3315, false, false, true, true, true),
    m(0x134D, 2, 39, "ATK A9 SE 3.0 NK", Sensor::P3315, false, false, true, true, true),
    m(0x1223, 2, 3, "ATK A9 2.0 NK", Sensor::P3395Se, false, false, true, true, true),
    m(0x1299, 2, 16, "ATK X1 SE Nearlink", Sensor::P3395Se, true, false, true, true, true),
    m(0x1224, 2, 4, "ATK A9 Plus NK", Sensor::P3395Ultra, false, true, true, false, true),
    m(0x11DB, 2, 1, "ATK A9 Pro Max 2.0 NK", Sensor::P3395Ultra, false, true, true, true, true),
    m(0x1301, 2, 27, "ATK A9 Pro Max 2.0 NK", Sensor::P3950Dm, false, true, true, true, true),
    m(0x1300, 2, 26, "ATK A9 Plus NK", Sensor::P3950Dm, false, true, true, true, true),
    m(0x1154, 1, 1, "ATK ZERO", Sensor::P3950Ultra, false, true, false, false, true),
    m(0x1211, 1, 2, "ATK A9 Ultimate 3.0", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1268, 1, 16, "ATK A9 Mini", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x123A, 1, 3, "ATK Ghost Ultimate", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1263, 2, 13, "ATK A9 Plus NK", Sensor::P3950Ultra, false, true, true, true, true),
    m(0x1264, 2, 14, "ATK A9 Pro Max 2.0 NK", Sensor::P3950Ultra, false, true, true, true, true),
    m(0x12D0, 2, 20, "ATK A9 NB ULTRA", Sensor::P3950Ultra, true, true, true, false, true),
    m(0x128F, 1, 7, "ATK A9 ULTRA MAX 2.0", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x12E3, 2, 25, "ATK U2 Plus NK", Sensor::P3950Ultra, true, true, true, true, true),
    m(0x1307, 1, 19, "ATK F1 V3 ULTRA MAX", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1314, 1, 22, "ATK A9 Ultimate", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1337, 2, 34, "ATK A9 Plus 3.0 NK", Sensor::P3950Ultra, false, true, true, true, true),
    m(0x134F, 2, 40, "ATK A9 Plus 3.0 NK", Sensor::P3950Ultra, false, true, true, true, true),
    m(0x1338, 2, 35, "ATK A9 Pro Max 3.0 NK", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1350, 2, 41, "ATK A9 Pro Max 3.0 NK", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1343, 1, 26, "ATK A9 Air", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1344, 1, 27, "ATK F1 V3 ULTIMATE", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x129E, 1, 8, "ATK ZERO +", Sensor::P3955, false, true, false, false, true),
    m(0x129E, 8, 1, "ATK ZERO +", Sensor::P3955, false, true, false, false, true),
    m(0x1287, 1, 9, "ATK A9 Ultimate +", Sensor::P3955, false, true, true, false, true),
    m(0x12F1, 1, 15, "ATK A9 Ultimate +", Sensor::P3955, false, true, true, false, true),
    m(0x1288, 1, 6, "ATK A9 Air +", Sensor::P3955, false, true, true, false, true),
    m(0x12CE, 1, 10, "ATK PHANTOM ULTIMATE", Sensor::P3955, false, true, false, false, true),
    m(0x1312, 1, 21, "ATK PHANTOM ULTIMATE", Sensor::P3955, false, true, false, false, true),
    m(0x137E, 1, 36, "ATK PHANTOM ULTIMATE", Sensor::P3955, false, true, false, false, true),
    m(0x12D9, 1, 12, "ATK X1 ULTIMATE 2.0+", Sensor::P3955, false, true, false, false, true),
    m(0x12DE, 1, 13, "ATK X1 Ultra Max 2.0 + Tri-Mode", Sensor::P3955, false, true, false, false, true),
    m(0x12EC, 1, 14, "ATK X1 Air+", Sensor::P3955, false, true, false, false, true),
    m(0x1304, 1, 17, "ATK F1 V3 ULTIMATE+", Sensor::P3955, false, true, false, false, true),
    m(0x1308, 1, 18, "ATK F1 V3 ULTIMATE+", Sensor::P3955, false, true, false, false, true),
    m(0x1345, 1, 28, "ATK F1 V3 ULTIMATE+", Sensor::P3955, false, true, false, false, true),
    m(0x1251, 1, 4, "ATK A9 Mini +", Sensor::P3955, false, true, true, false, true),
    m(0x1331, 1, 24, "ATK ZERO + GENGAR EDITION", Sensor::P3955, false, true, false, false, true),
    m(0x1372, 1, 35, "ATK Flux 9", Sensor::P3955, false, true, true, false, false),
    m(0x1387, 1, 42, "ATK Flux 9 EX", Sensor::P3955, false, true, true, false, false),
    m(0x1305, 2, 29, "ATK A9 3.0 NK", Sensor::Core26k, false, false, true, true, true),
    m(0x134E, 2, 38, "ATK A9 3.0 NK", Sensor::Core26k, false, false, true, true, true),
    m(0x130E, 2, 33, "ATK X1 SE NK", Sensor::Core26k, false, false, true, true, true),
    m(0x1376, 2, 50, "ATK X1 V3 SE NK", Sensor::Core26k, true, false, true, true, true),
    // VXE (ATK's second brand) and the hub's unnamed models (also in OpenMouse f9aa90b BITMOUSE_PRODUCTS)
    m(0x1213, 2, 5, "VXE V3 NK", Sensor::P3311, false, false, true, true, true),
    m(0x1214, 2, 6, "VXE V3 PRO NK", Sensor::P3395Se, false, false, true, true, true),
    m(0x1215, 2, 7, "VXE V3 Plus", Sensor::P3395Ultra, false, false, true, true, true),
    m(0x124C, 2, 8, "VXE R1 NK", Sensor::P3395Se, true, false, true, true, true),
    m(0x124D, 2, 9, "VXE R1 S NK", Sensor::P3311, true, false, true, true, true),
    m(0x127B, 2, 15, "VXE V3 PRO Max", Sensor::Core26k, false, false, true, true, true),
    m(0x129A, 2, 17, "VXE R1 PRO MAX 2.0 NK", Sensor::P3950Ultra, true, false, true, true, true),
    m(0x12A3, 2, 18, "ATK (tanpa nama, 12A3)", Sensor::P3950Ultra, true, true, true, false, true),
    m(0x12B1, 2, 19, "VXE R2 SE NK", Sensor::P3315, true, false, true, false, true),
    m(0x12D2, 2, 21, "VXE V3 NK", Sensor::P3315, false, false, true, true, true),
    m(0x12D8, 1, 11, "ATK (tanpa nama, 12D8)", Sensor::P3955, false, true, false, false, true),
    m(0x12DC, 2, 22, "VXE R1 SE+", Sensor::Core26k, true, false, true, true, true),
    m(0x12E1, 2, 23, "ATK (tanpa nama, 12E1)", Sensor::P3950Ultra, true, true, true, false, true),
    m(0x1306, 2, 30, "VXE V3 PRO NK", Sensor::Core26k, false, false, true, true, true),
    m(0x130B, 1, 20, "ATK (tanpa nama, 130B)", Sensor::P3955, false, true, false, false, true),
    m(0x1310, 2, 31, "VXE R1 S NK", Sensor::P3315, true, false, true, true, true),
    m(0x1311, 2, 28, "VXE R1 NK", Sensor::Core26k, true, false, true, true, true),
    m(0x1324, 1, 23, "ATK (tanpa nama, 1324)", Sensor::P3955, false, true, true, false, true),
    m(0x1325, 1, 29, "ATK (tanpa nama, 1325)", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1326, 1, 25, "ATK (tanpa nama, 1326)", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x133C, 5, 3, "ATK (tanpa nama, 133C)", Sensor::P3955, false, true, true, false, true),
    m(0x133D, 2, 36, "ATK (tanpa nama, 133D)", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x134C, 2, 37, "ATK (tanpa nama, 134C)", Sensor::P3950Ultra, false, true, true, false, true),
    m(0x1357, 1, 30, "ATK (tanpa nama, 1357)", Sensor::P3955, false, true, true, false, true),
    m(0x135A, 1, 31, "ATK (tanpa nama, 135A)", Sensor::P3955, false, true, true, false, true),
    m(0x135B, 2, 44, "VXE R1 S NK", Sensor::P3315, true, false, true, true, true),
    m(0x135C, 2, 43, "VXE R1 NK", Sensor::Core26k, false, false, true, true, true),
    m(0x135D, 2, 45, "VXE V3 NK", Sensor::P3315, false, false, true, true, true),
    m(0x135E, 2, 46, "VXE V3 Pro NK", Sensor::Core26k, false, false, true, true, true),
    m(0x1366, 2, 48, "VXE V3 Silent NK", Sensor::P3315, false, false, true, true, true),
    m(0x1367, 2, 49, "VXE V3 Pro Silent NK", Sensor::Core26k, false, false, true, true, true),
    m(0x1368, 2, 42, "VXE R1 SE+", Sensor::Core26k, false, false, true, true, true),
    m(0x1369, 2, 47, "ATK (tanpa nama, 1369)", Sensor::Core26k, true, false, true, true, true),
    m(0x1371, 1, 33, "ATK (tanpa nama, 1371)", Sensor::P3955, false, true, true, false, true),
    m(0x1374, 1, 34, "ATK (tanpa nama, 1374)", Sensor::P3955, false, true, true, false, true),
    m(0x1385, 1, 38, "ATK (tanpa nama, 1385)", Sensor::P3955, false, true, true, false, true),
];

/// The hub's BITMOUSE receivers (`receiver: true`): (PID, hub name, NearLink). Shared by every BITMOUSE mouse; the
/// "8k" ones are listed, but polling stays at 4000 Hz or below.
pub static DONGLES: &[(u16, &str, bool)] = &[
    (0x1155, "Wireless mouse 8k dongle-L1", false),
    (0x11DC, "NK mouse 8K NANO dongle", true),
    (0x1216, "NK mouse NANO dongle", true),
    (0x124F, "Wireless mouse 8k dongle-L0", false),
    (0x1290, "Wireless mouse 8k dongle-M1", false),
    (0x1291, "Wireless mouse 8k NANO dongle-M1", false),
    (0x12D1, "Wireless mouse -8K TOWER dongle", true),
    (0x12CD, "Wireless mouse 8k NANO dongle-M1", false),
    (0x1315, "Wireless mouse 8k NANO dongle-M1", false),
    (0x12AF, "Wireless mouse 8k NANO dongle-L", false),
    (0x12F5, "Wireless mouse 8k dongle-M1", false),
    (0x12EA, "Wireless mouse 8k dongle-G", false),
    (0x1332, "Wireless mouse 8k dongle-G", false),
    (0x1302, "Wireless mouse 8k dongle-O", false),
    (0x1375, "Wireless mouse 8k dongle-O", false),
    (0x133E, "Wireless mouse 8k NANO dongle-A1", false),
    (0x133F, "NK mouse NANO dongle", true),
    (0x1346, "Wireless mouse 8k dongle-M2", false),
    (0x1347, "Wireless mouse 8k NANO dongle-M1", false),
    (0x1348, "Wireless mouse 8k NANO dongle-M1", false),
    (0x134B, "Wireless mouse 8k dongle", false),
];

fn is_dongle(pid: u16) -> bool {
    DONGLES.iter().any(|d| d.0 == pid)
}

/// The cable PIDs of a group, then every receiver.
macro_rules! ids {
    ($($p:expr),* $(,)?) => {
        &[
            $((VID, $p),)*
            (VID, 0x1155), (VID, 0x11DC), (VID, 0x1216), (VID, 0x124F), (VID, 0x1290), (VID, 0x1291), (VID, 0x12D1),
            (VID, 0x12CD), (VID, 0x1315), (VID, 0x12AF), (VID, 0x12F5), (VID, 0x12EA), (VID, 0x1332), (VID, 0x1302),
            (VID, 0x1375), (VID, 0x133E), (VID, 0x133F), (VID, 0x1346), (VID, 0x1347), (VID, 0x1348), (VID, 0x134B),
        ]
    };
}

macro_rules! extras {
    ($($lod:expr)?; $($angle:ident)?) => {
        [
            $(Extra { key: "lod", label: "Lift-off distance", options: $lod },)?
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
            $(Extra { key: $angle, label: "Sudut sensor", options: &[] },)?
        ]
    };
}
static EXTRAS_NO_LOD: [Extra; 4] = extras!(; );
static EXTRAS_12: [Extra; 5] = extras!(LOD_12; );
static EXTRAS_12_ANGLE: [Extra; 6] = extras!(LOD_12; ANGLE);
static EXTRAS_3950: [Extra; 6] = extras!(LOD_3950; ANGLE);
static EXTRAS_ULTRA: [Extra; 6] = extras!(LOD_ULTRA; ANGLE);
static EXTRAS_3950_PLAIN: [Extra; 5] = extras!(LOD_3950; );
static EXTRAS_ULTRA_PLAIN: [Extra; 5] = extras!(LOD_ULTRA; );

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The hub's button choices that this driver writes (classes whose record it can check after writing).
const ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 15, 0, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 16, 0, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
];

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi: (u16, u16, u16),
    dpi_ranges: &'static [DpiRange],
    extras: &'static [Extra],
    usb_ids: &'static [(u16, u16)],
    light: bool,
    scroll: bool,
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
        // 2000 / 4000 Hz only where the connection takes it (State.limits from the device type); 8000 never
        rates_hz: &RATES,
        debounce_max: 20,
        // the hub's list; `no_zero_debounce` mice leave out 0 (State.limits)
        debounce_opts: DEBOUNCE,
        dpi_ranges,
        // 8 stage records; a stage with DPI 0 is not used (the hub deletes a stage by writing 0)
        max_stages: STAGES as u8,
        // only where the mouse's feature bits have the command (GetMouseFeatureSupport bit 2): `Bitmouse::caps` picks
        // the variant without it once a mouse without the bit is connected
        scroll_reverse: scroll,
        buttons: true,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard {
            lighting: if light { Some(LIGHT) } else { None },
            remappable: &[1, 2, 3, 4, 5],
            button_actions: ACTIONS,
            stages_editable: true,
            ..super::NO_ONBOARD
        },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        // the ATK HUB desktop client's process name is not proven; the web hub needs no exe
        official_exe: None,
        usb_ids,
    }
}

/// One driver instance: the mice of one sensor class.
pub struct Group {
    /// Caps without / with the DPI light (only a few mice have it); shown while no mouse is known (scroll direction
    /// offered, as most of these mice have it).
    pub caps: &'static Caps,
    lit: &'static Caps,
    /// The same for a mouse without the scroll-direction command.
    flat: &'static Caps,
    lit_flat: &'static Caps,
    /// The four above (same order: plain, lit, flat, lit_flat) without the sensor angle, for a mouse without it.
    no_angle: [&'static Caps; 4],
    pub sensor: Sensor,
}

impl Group {
    pub fn mouse(&self, cid: u8, mid: u32) -> Option<&'static Mouse> {
        MICE.iter().find(|m| m.cid == cid && m.mid == mid && m.sensor == self.sensor)
    }
    fn has(&self, key: &str) -> bool {
        self.caps.extras.iter().any(|x| x.key == key)
    }
    fn extra(&self, key: &str) -> Option<&'static Extra> {
        self.caps.extras.iter().find(|x| x.key == key)
    }
}

macro_rules! group {
    ($caps:ident, $lit:ident, $grp:ident, $sensor:expr, $id:expr, $name:expr, $models:expr, $dpi:expr, $ranges:expr, $extras:expr, $plain:expr, $usb:expr) => {
        pub static $caps: Caps = caps($id, $name, $models, $dpi, $ranges, $extras, $usb, false, true);
        static $lit: Caps = caps($id, $name, $models, $dpi, $ranges, $extras, $usb, true, true);
        pub static $grp: Group = Group {
            caps: &$caps,
            lit: &$lit,
            flat: &caps($id, $name, $models, $dpi, $ranges, $extras, $usb, false, false),
            lit_flat: &caps($id, $name, $models, $dpi, $ranges, $extras, $usb, true, false),
            no_angle: [
                &caps($id, $name, $models, $dpi, $ranges, $plain, $usb, false, true),
                &caps($id, $name, $models, $dpi, $ranges, $plain, $usb, true, true),
                &caps($id, $name, $models, $dpi, $ranges, $plain, $usb, false, false),
                &caps($id, $name, $models, $dpi, $ranges, $plain, $usb, true, false),
            ],
            sensor: $sensor,
        };
    };
}

group!(CAPS_3311, LIT_3311, B3311, Sensor::P3311, "bitmouse-3311", "ATK (BITMOUSE, PAW3311)", &["ATK A9 SE NK", "VXE V3 NK", "VXE R1 S NK"],
    (200, 15000, 100), &[], &EXTRAS_NO_LOD, &EXTRAS_NO_LOD, ids!(0x1222, 0x1213, 0x124D));
group!(CAPS_3315, LIT_3315, B3315, Sensor::P3315, "bitmouse-3315", "ATK (BITMOUSE, PAW3315)", &["ATK A9 SE 3.0 NK", "VXE R2 SE NK", "VXE V3 NK", "VXE R1 S NK", "VXE V3 Silent NK"],
    (200, 16000, 100), &[], &EXTRAS_NO_LOD, &EXTRAS_NO_LOD, ids!(0x130F, 0x134D, 0x12B1, 0x12D2, 0x1310, 0x135B, 0x135D, 0x1366));
group!(CAPS_3395SE, LIT_3395SE, B3395SE, Sensor::P3395Se, "bitmouse-3395se", "ATK (BITMOUSE, PAW3395SE)",
    &["ATK A9 2.0 NK", "ATK X1 SE Nearlink", "VXE V3 PRO NK", "VXE R1 NK"], (200, 18000, 50), &[], &EXTRAS_12, &EXTRAS_12, ids!(0x1223, 0x1299, 0x1214, 0x124C));
group!(CAPS_26K, LIT_26K, B26K, Sensor::Core26k, "bitmouse-26k", "ATK (BITMOUSE, CORE26K)",
    &["ATK A9 3.0 NK", "ATK X1 SE NK", "ATK X1 V3 SE NK", "VXE V3 PRO Max", "VXE R1 SE+", "VXE V3 PRO NK", "VXE R1 NK", "VXE V3 Pro NK", "VXE V3 Pro Silent NK"], (50, 26000, 50),
    // hub 3.2.37: step 50 to 26000; OpenMouse: 100 above 10000. The common grid.
    &[DpiRange { min: 50, max: 9950, step: 50 }, DpiRange { min: 10000, max: 26000, step: 100 }],
    &EXTRAS_12, &EXTRAS_12,
    ids!(0x1305, 0x134E, 0x130E, 0x1376, 0x127B, 0x12DC, 0x1306, 0x1311, 0x135C, 0x135E, 0x1367, 0x1368, 0x1369));
group!(CAPS_3395U, LIT_3395U, B3395U, Sensor::P3395Ultra, "bitmouse-3395u", "ATK (BITMOUSE, PAW3395 Ultra)",
    &["ATK A9 Plus NK", "ATK A9 Pro Max 2.0 NK", "VXE V3 Plus"], (100, 30000, 50), &[], &EXTRAS_12_ANGLE, &EXTRAS_12, ids!(0x1224, 0x11DB, 0x1215));
group!(CAPS_3950DM, LIT_3950DM, B3950DM, Sensor::P3950Dm, "bitmouse-3950dm", "ATK (BITMOUSE, PAW3950DM)",
    &["ATK A9 Plus NK", "ATK A9 Pro Max 2.0 NK"], (50, 36000, 50), &[], &EXTRAS_3950, &EXTRAS_3950_PLAIN, ids!(0x1301, 0x1300));
group!(CAPS_3950U, LIT_3950U, B3950U, Sensor::P3950Ultra, "bitmouse-3950u", "ATK (BITMOUSE, PAW3950 Ultra)",
    &[
        "ATK ZERO", "ATK A9 Ultimate 3.0", "ATK A9 Mini", "ATK Ghost Ultimate", "ATK A9 Plus NK", "ATK A9 Pro Max 2.0 NK",
        "ATK A9 NB ULTRA", "ATK A9 ULTRA MAX 2.0", "ATK U2 Plus NK", "ATK F1 V3 ULTRA MAX", "ATK A9 Ultimate",
        "ATK A9 Plus 3.0 NK", "ATK A9 Pro Max 3.0 NK", "ATK A9 Air", "ATK F1 V3 ULTIMATE", "VXE R1 PRO MAX 2.0 NK"
    ],
    (10, 42000, 10),
    &[
        DpiRange { min: 10, max: 9990, step: 10 },
        DpiRange { min: 10000, max: 29950, step: 50 },
        DpiRange { min: 30000, max: 42000, step: 100 },
    ],
    &EXTRAS_ULTRA, &EXTRAS_ULTRA_PLAIN,
    ids!(0x1154, 0x1211, 0x1268, 0x123A, 0x1263, 0x1264, 0x12D0, 0x128F, 0x12E3, 0x1307, 0x1314, 0x1337, 0x134F, 0x1338,
        0x1350, 0x1343, 0x1344, 0x129A, 0x12A3, 0x12E1, 0x1325, 0x1326, 0x133D, 0x134C));
group!(CAPS_3955, LIT_3955, B3955, Sensor::P3955, "bitmouse-3955", "ATK (BITMOUSE, PAW3955 MASTER)",
    &[
        "ATK ZERO +", "ATK A9 Ultimate +", "ATK A9 Air +", "ATK PHANTOM ULTIMATE", "ATK X1 ULTIMATE 2.0+",
        "ATK X1 Ultra Max 2.0 + Tri-Mode", "ATK X1 Air+", "ATK F1 V3 ULTIMATE+", "ATK A9 Mini +", "ATK ZERO + GENGAR EDITION",
        "ATK Flux 9", "ATK Flux 9 EX",
    ],
    (10, 50000, 10),
    // hub 3.2.37: 1..39999 step 1, then step 2; OpenMouse: 10..9990 step 10, 50 to 40000, 100 above. The common grid.
    &[
        DpiRange { min: 10, max: 9990, step: 10 },
        DpiRange { min: 10000, max: 39950, step: 50 },
        DpiRange { min: 40000, max: 50000, step: 100 },
    ],
    &EXTRAS_ULTRA, &EXTRAS_ULTRA_PLAIN,
    ids!(0x129E, 0x1287, 0x12F1, 0x1288, 0x12CE, 0x1312, 0x137E, 0x12D9, 0x12DE, 0x12EC, 0x1304, 0x1308, 0x1345, 0x1251,
        0x1331, 0x1372, 0x1387, 0x12D8, 0x130B, 0x1324, 0x133C, 0x1357, 0x135A, 0x1371, 0x1374, 0x1385));

/// Every group, for lookups across the family.
static GROUP_LIST: [&Group; 8] = [&B3311, &B3315, &B3395SE, &B26K, &B3395U, &B3950DM, &B3950U, &B3955];

/// `Driver::family`: ATK's vendor id on the BITMOUSE usage page. Compx-protocol ATK mice (FF02 / FF04) have no FF05
/// collection, so they are never opened here.
static FAMILY: [(u16, u16); 1] = [(VID, USAGE_PAGE)];

/// The group that takes a BITMOUSE mouse whose CID/MID is in no group (one claim instead of eight).
fn is_home(g: &Group) -> bool {
    std::ptr::eq(g, &B3950U)
}

/// CIDs of the hub's BITMOUSE list (all mice: ATK 1 and 2, VXE 2 and 5, ZERO + 8). An unknown model is opened only
/// with one of them, so an ATK device of another kind on the same usage page is never written to.
const MOUSE_CIDS: [u8; 4] = [1, 2, 5, 8];

/// Whether group `g` opens a mouse that answered `id`: `Some(Some(model))` for its own model, `Some(None)` for a
/// model in no list (the home group only, mouse CIDs only), `None` when another group or nothing takes it.
pub fn takes(g: &Group, id: (u8, u32)) -> Option<Option<&'static Mouse>> {
    if let Some(m) = g.mouse(id.0, id.1) {
        return Some(Some(m));
    }
    let known = MICE.iter().any(|m| (m.cid, m.mid) == id);
    (!known && is_home(g) && MOUSE_CIDS.contains(&id.0)).then_some(None)
}

/// 1000 Hz and below: every BITMOUSE connection takes them (2000 / 4000 Hz only on some).
const RATES_1K: [u16; 4] = [125, 250, 500, 1000];
/// The debounce values every mouse of the hub's list takes (`noZeroKeyDebounce` mice have no 0 ms).
const DEBOUNCE_NO_ZERO: &[u8] = &[1, 2, 4, 8, 15, 20];

/// A BITMOUSE mouse whose model is in no list (`model_known` false): only what every mouse of the family takes.
/// DPI 200..15000 in steps of 100 (the PAW3311's range, on every sensor's grid), 8 stage slots, polling up to
/// 1000 Hz, debounce without 0 ms. No LOD (the PAW3311 / PAW3315 mice have none), no toggles, sleep, sensor angle,
/// scroll direction, buttons or light.
pub static BASIC: Caps = Caps {
    id: "bitmouse-unknown",
    name: "ATK (BITMOUSE, model belum dikenal)",
    models: &[],
    verified: false,
    settings: true,
    dpi_min: 200,
    dpi_max: 15000,
    dpi_step: 100,
    rates_hz: &RATES_1K,
    debounce_max: 20,
    debounce_opts: DEBOUNCE_NO_ZERO,
    dpi_ranges: &[],
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    onboard: Onboard { stages_editable: true, ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[],
};

// ---------- frames ----------

pub type Frame = [u8; LEN];

fn checksum(f: &Frame) -> u8 {
    f[1..].iter().fold(0u8, |a, b| a.wrapping_add(*b))
}

/// One request exactly as the hub builds it: (cmd, paramLen, cmdLen) and the data from byte 7.
pub fn frame(cmd: u8, param_len: u8, cmd_len: u8, target: u8, data: &[u8]) -> Frame {
    let mut f = [0u8; LEN];
    f[1] = CODE;
    f[2] = param_len;
    f[4] = target;
    f[5] = cmd;
    f[6] = cmd_len;
    f[BASE..BASE + data.len()].copy_from_slice(data);
    f[0] = checksum(&f);
    f
}

pub fn req_config(t: u8) -> Frame {
    frame(GET_CONFIG, 20, 18, t, &[])
}
pub fn req_addr(t: u8, addr: u16, len: u8) -> Frame {
    let a = addr.to_le_bytes();
    frame(GET_ADDR, 10, 13, t, &[a[0], a[1], len])
}
pub fn req_battery(t: u8) -> Frame {
    frame(GET_BATTERY, 2, 1, t, &[])
}
pub fn req_charging(t: u8) -> Frame {
    frame(GET_CHARGING, 2, 1, t, &[])
}
pub fn req_version(t: u8) -> Frame {
    frame(GET_VERSION, 5, 3, t, &[])
}
/// Always to the receiver (or the cable mouse): the hub marks it `dongleInstructions`.
pub fn req_device_type() -> Frame {
    frame(GET_DEVICE_TYPE, 2, 1, TO_DONGLE, &[])
}
/// operate 0 = read. Operate 1 (the hub's "model correction") is never built.
pub fn req_cidmid(t: u8) -> Frame {
    frame(CIDMID, 8, 6, t, &[0])
}
pub fn req_features(t: u8) -> Frame {
    frame(GET_FEATURES, 3, 1, t, &[])
}
pub fn req_scroll(t: u8) -> Frame {
    frame(SCROLL_REVERSE, 4, 2, t, &[0])
}
pub fn set_scroll(t: u8, on: bool) -> Frame {
    frame(SCROLL_REVERSE, 4, 2, t, &[1, on as u8])
}
pub fn set_rate(t: u8, code: u8) -> Frame {
    frame(SET_RATE, 3, 1, t, &[code])
}
/// One DPI stage: index, X, Y, colour [r, g, b] (sent b, g, r, 0), and whether it becomes the current stage.
pub fn set_dpi(t: u8, idx: u8, x: u16, y: u16, rgb: [u8; 3], current: bool) -> Frame {
    let (x, y) = (x.to_le_bytes(), y.to_le_bytes());
    frame(SET_DPI, 12, 10, t, &[idx, x[0], x[1], y[0], y[1], rgb[2], rgb[1], rgb[0], 0, current as u8])
}
/// LOD code (1..): height 0, offset = code - 1.
pub fn set_lod(t: u8, code: u8) -> Frame {
    frame(SET_LOD, 4, 2, t, &[0, code - 1])
}
pub fn set_debounce(t: u8, ms: u8) -> Frame {
    frame(SET_DEBOUNCE, 3, 1, t, &[ms])
}
pub fn set_toggle(t: u8, cmd: u8, on: bool) -> Frame {
    frame(cmd, 3, 1, t, &[on as u8])
}
pub fn set_sleep(t: u8, secs: u16) -> Frame {
    let s = secs.to_le_bytes();
    frame(SET_SLEEP, 5, 2, t, &[s[0], s[1]])
}
pub fn set_angle(t: u8, deg: i8) -> Frame {
    frame(SET_SENSOR_ANGLE, 4, 2, t, &[(deg != 0) as u8, deg as u8])
}
pub fn set_light(t: u8, mode: u8, bright: u8, speed: u8) -> Frame {
    frame(SET_LIGHT, 6, 3, t, &[mode, bright, speed])
}
/// Button `idx` (0 left .. 5 bottom) with the 4 bytes after it (`encode_button`).
pub fn set_button(t: u8, idx: u8, b: [u8; 4]) -> Frame {
    frame(SET_BUTTON, 8, 5, t, &[idx, b[0], b[1], b[2], b[3]])
}

/// The GetAddressData reads the hub makes: DPI (7 x 10 from 1), keys (3 x 10 from 82), light, sensor angle.
fn addr_ok(addr: u16, len: u8) -> bool {
    let len = len as usize;
    (len == CHUNK && (A_DPI..A_DPI + DPI_LEN as u16).step_by(CHUNK).any(|a| a == addr))
        || (len == CHUNK && (A_KEYS..A_KEYS + KEYS_LEN as u16).step_by(CHUNK).any(|a| a == addr))
        || (addr == A_LIGHT && len == 3)
        || (addr == A_ANGLE && len == 2)
}

/// Mouse button classes `set_button` may carry: Mouse (1, value 0..4), DPI cycle / + / − (10..12), scroll up / down /
/// left / right (13..16), off (255).
fn button_ok(b: &[u8]) -> bool {
    match b {
        [1, 0, v, 0] => *v <= 4,
        [c, 0, 0, 0] => matches!(c, 10..=16 | 255),
        _ => false,
    }
}

/// The only frames ever written: well-formed, and one of the hub's requests with values in the hub's ranges.
pub fn allowed(f: &Frame) -> bool {
    if f[0] != checksum(f) || f[1] != CODE || f[3] != 0 || f[4] > TO_MOUSE {
        return false;
    }
    let (cmd, pl, cl) = (f[5], f[2], f[6]);
    let d = &f[BASE..];
    // bytes the request uses; every byte after them must be 0
    let used = match (cmd, pl, cl) {
        (GET_CONFIG, 20, 18) | (GET_BATTERY, 2, 1) | (GET_CHARGING, 2, 1) | (GET_VERSION, 5, 3) | (GET_FEATURES, 3, 1) => 0,
        (GET_DEVICE_TYPE, 2, 1) if f[4] == TO_DONGLE => 0,
        (GET_ADDR, 10, 13) if addr_ok(u16::from_le_bytes([d[0], d[1]]), d[2]) => 3,
        (CIDMID, 8, 6) if d[0] == 0 => 1,
        (SCROLL_REVERSE, 4, 2) if d[0] == 0 => 1,
        (SCROLL_REVERSE, 4, 2) if d[0] == 1 && d[1] <= 1 => 2,
        (SET_RATE, 3, 1) if RATE_CODES.contains(&d[0]) && d[0] != RATE_8000 => 1,
        (SET_DPI, 12, 10)
            if (d[0] as usize) < STAGES
                && u16::from_le_bytes([d[1], d[2]]) <= 50000
                && u16::from_le_bytes([d[3], d[4]]) <= 50000
                && d[8] == 0
                && d[9] <= 1 =>
        {
            10
        }
        (SET_LOD, 4, 2) if d[0] == 0 && d[1] <= 10 => 2,
        (SET_DEBOUNCE, 3, 1) if DEBOUNCE.contains(&d[0]) => 1,
        (SET_MOTION_SYNC | SET_ANGLE_SNAP | SET_RIPPLE, 3, 1) if d[0] <= 1 => 1,
        (SET_SLEEP, 5, 2) if SLEEP.iter().any(|s| s.0 == u16::from_le_bytes([d[0], d[1]])) => 2,
        (SET_SENSOR_ANGLE, 4, 2) if d[0] <= 1 && (-ANGLE_MAX..=ANGLE_MAX).contains(&(d[1] as i8)) && (d[0] == 1 || d[1] == 0) => 2,
        (SET_LIGHT, 6, 3) if LIGHT_MODES.contains(&d[0]) && BRIGHT.contains(&d[1]) && SPEED.contains(&d[2]) => 3,
        (SET_BUTTON, 8, 5) if (d[0] as usize) < KEYS && button_ok(&d[1..5]) => 5,
        _ => return false,
    };
    d[used..].iter().all(|&b| b == 0)
}

// ---------- decoding ----------

/// DPI area (address 1, 70 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct Dpi {
    /// Current stage, 0-based.
    pub current: u8,
    /// The firmware's stage count byte (the hub does not use it for BITMOUSE: it counts the stages with DPI > 0).
    pub count_byte: u8,
    /// (x, y, [r, g, b]) per stage.
    pub stages: [(u16, u16, [u8; 3]); STAGES],
}

impl Dpi {
    pub fn parse(b: &[u8]) -> Dpi {
        let mut stages = [(0, 0, [0; 3]); STAGES];
        for (i, s) in stages.iter_mut().enumerate() {
            let o = 2 + i * 8;
            *s = (u16::from_le_bytes([b[o], b[o + 1]]), u16::from_le_bytes([b[o + 2], b[o + 3]]), [b[o + 6], b[o + 5], b[o + 4]]);
        }
        Dpi { current: b[0], count_byte: b[1], stages }
    }
    /// Stages in use: the leading ones with X and Y above 0 (the hub's list shows those, and compacts on delete).
    pub fn count(&self) -> usize {
        self.stages.iter().take_while(|s| s.0 > 0 && s.1 > 0).count()
    }
}

fn rate_idx(code: u8) -> u8 {
    RATE_CODES.iter().position(|&c| c == code).map_or(KEEP, |i| i as u8 + 1)
}

/// What the mouse holds, as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub cfg: [u8; CONFIG_LEN],
    pub dpi: Dpi,
    /// [enabled, degrees]; None = not read (the mouse has no sensor angle).
    pub angle: Option<[u8; 2]>,
    /// None = the mouse has no scroll-direction command.
    pub scroll: Option<bool>,
}

/// Settings shown for a snapshot.
pub fn shown(g: &Group, s: &Snap) -> Result<Settings, String> {
    let n = s.dpi.count();
    if n == 0 {
        return Err("DPI stage di mouse tidak terbaca".into());
    }
    let mut dpi = [0u16; crate::protocol::STAGES];
    for i in 0..n {
        dpi[i] = s.dpi.stages[i].0;
    }
    let c = &s.cfg;
    let mut extras = std::collections::BTreeMap::new();
    if let Some(x) = g.extra("lod") {
        let code = c[C_LOD] as u16 + 1;
        if x.accepts(code) {
            extras.insert("lod".to_string(), code);
        }
    }
    for (k, _, at) in TOGGLES {
        if c[at] <= 1 {
            extras.insert(k.to_string(), c[at] as u16);
        }
    }
    let secs = u16::from_le_bytes([c[C_SLEEP], c[C_SLEEP + 1]]);
    if SLEEP.iter().any(|x| x.0 == secs) {
        extras.insert("sleep".to_string(), secs);
    }
    if let (true, Some([on, deg])) = (g.has(ANGLE), s.angle) {
        let deg = deg as i8;
        if on == 0 {
            extras.insert(ANGLE.to_string(), 0);
        } else if on == 1 && (-ANGLE_MAX..=ANGLE_MAX).contains(&deg) {
            extras.insert(ANGLE.to_string(), deg as i16 as u16);
        }
    }
    let cur = s.dpi.current as usize;
    Ok(Settings {
        rate_idx: rate_idx(c[C_RATE]),
        dpi_count: n as u8,
        active_stage: if cur < n { cur as u8 + 1 } else { KEEP },
        dpi,
        scroll_reversed: s.scroll.unwrap_or(false),
        debounce_ms: c[C_DEBOUNCE],
        extras,
    })
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.strip_prefix('#')?;
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// The DPI light of `light` ([mode, brightness, speed] at 76) and the stage colours.
pub fn shown_light(light: &[u8; 3], dpi: &Dpi) -> Light {
    let level = |list: &[u8; 3], v: u8| list.iter().position(|&x| x == v).map(|i| i as u8 + 1);
    Light {
        colors: (0..dpi.count()).map(|i| Some(hex(dpi.stages[i].2))).collect(),
        effect: LIGHT_MODES.contains(&light[0]).then_some(light[0]),
        brightness: level(&BRIGHT, light[1]),
        speed: level(&SPEED, light[2]),
    }
}

/// A button record [class, modifiers, mouse, key lo, key hi] as a Wispmouse button. Class 0 ("none") is the slot's
/// own default, as the hub shows it. Records it cannot name keep their bytes as a raw code (shown, never written).
pub fn decode_button(slot: usize, r: &[u8]) -> Button {
    match r[0] {
        0 => DEFAULT_BUTTONS[slot],
        1 if r[2] <= 4 => [0x20, 1 << r[2], 0, 0],
        10 => [0x21, 0x55, 0, 0],
        11 => [0xF0, 1, 1, 0],
        12 => [0xF0, 1, 2, 0],
        13 => [0x21, 0x38, 1, 0],
        14 => [0x21, 0x38, 0xFF, 0],
        15 | 16 => [RAW_BUTTON, r[0], 0, 0],
        255 => [0, 0, 0, 0],
        c => [RAW_BUTTON, c, r[1], r[2]],
    }
}

/// The 4 bytes `set_button` sends for a Wispmouse button (the hub's `SetButtonKey.key` setter).
pub fn encode_button(b: &Button) -> Result<[u8; 4], String> {
    Ok(match *b {
        [0x20, bit, 0, 0] if bit.is_power_of_two() && bit <= 16 => [1, 0, bit.trailing_zeros() as u8, 0],
        [0x21, 0x55, 0, 0] => [10, 0, 0, 0],
        [0xF0, 1, 1, 0] => [11, 0, 0, 0],
        [0xF0, 1, 2, 0] => [12, 0, 0, 0],
        [0x21, 0x38, 1, 0] => [13, 0, 0, 0],
        [0x21, 0x38, 0xFF, 0] => [14, 0, 0, 0],
        [RAW_BUTTON, c @ (15 | 16), 0, 0] => [c, 0, 0, 0],
        [0, 0, 0, 0] => [255, 0, 0, 0],
        _ => return Err("aksi tombol ini belum didukung untuk mouse ATK ini".into()),
    })
}

fn decode_buttons(keys: &[u8]) -> [Button; 8] {
    let mut b = DEFAULT_BUTTONS;
    for (i, slot) in b.iter_mut().enumerate().take(KEYS) {
        *slot = decode_button(i, &keys[i * 5..i * 5 + 5]);
    }
    b
}

/// Polling the connection takes, from GetDeviceType (hub enum `te`) the way the hub's rate list does: 2000 Hz on
/// dongle2K, 2000 / 4000 Hz on dongle4K, dongle8K and wired8K (8000 never), else up to 1000 Hz.
pub fn max_hz(device_type: u8) -> u16 {
    match device_type {
        4 => 2000,
        1 | 3 | 5 => 4000,
        _ => 1000,
    }
}

/// A MouseCidMid reply in BITMOUSE form (code 0x72, command 74, length 6, operate 0 echoed, CID above 0): (CID, MID).
pub fn fits_ident(r: &[u8]) -> Option<(u8, u32)> {
    (r.len() >= BASE + 6 && r[1] == CODE && r[5] == CIDMID && r[6] == 6 && r[BASE] == 0 && r[BASE + 1] > 0)
        .then(|| (r[BASE + 1], u32::from_le_bytes([r[BASE + 2], r[BASE + 3], r[BASE + 4], r[BASE + 5]])))
}

/// GetDeviceType (hub enum `te`): wired1K 2, wired8K 3, wired2K 6, wired4K 7; the rest are receivers.
pub fn is_wired(device_type: u8) -> bool {
    matches!(device_type, 2 | 3 | 6 | 7)
}

/// `new` with "keep" values made checkable (`check_settings` takes 1..n only).
fn for_check(new: &Settings) -> Settings {
    let mut c = new.clone();
    if c.rate_idx == KEEP {
        c.rate_idx = 1;
    }
    if c.active_stage == KEEP {
        c.active_stage = 1;
    }
    c
}

// ---------- driver ----------

/// Last CID/MID answer per HID path, so the other groups do not ask the same mouse again right away.
static IDENT: Mutex<Vec<(String, Option<(u8, u32)>, Instant)>> = Mutex::new(Vec::new());
const IDENT_TTL: Duration = Duration::from_secs(5);

const NO_CONFIG: &str = "Mouse ATK terdeteksi, tapi interface konfigurasinya tidak ditemukan (coba colok ulang)";
const NO_ANSWER: &str = "Mouse ATK terdeteksi, tapi tidak menjawab (tidur? gerakkan mouse-nya)";
const NEW_RECEIVER: &str = "Receiver ATK baru (BITMOUSE) terdeteksi, belum dikenal Wispmouse; pakai kabel USB dulu";
const OTHER_MOUSE: &str = "mouse lain terhubung lewat receiver ini, dikenali ulang";

pub struct Bitmouse {
    group: &'static Group,
    dev: Option<hid::Device>,
    path: String,
    dongle: bool,
    present: Vec<(u16, u16)>,
    mouse: Option<&'static Mouse>,
    /// CID/MID of the open mouse (known or not).
    id: (u8, u32),
    /// The open mouse answered as BITMOUSE but its CID/MID is in no list: `BASIC` caps.
    unknown: bool,
    max_hz: u16,
    /// The mouse has the scroll-direction command (feature bit).
    scroll: bool,
    /// An event said the settings changed on the mouse: read them again.
    resync: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Bitmouse {
    pub fn new(group: &'static Group) -> Self {
        Bitmouse {
            group,
            dev: None,
            path: String::new(),
            dongle: false,
            present: Vec::new(),
            mouse: None,
            id: (0, 0),
            unknown: false,
            max_hz: 1000,
            scroll: false,
            resync: false,
            #[cfg(test)]
            sim: None,
        }
    }

    fn target(&self) -> u8 {
        if self.dongle { TO_MOUSE } else { TO_DONGLE }
    }

    /// The group's plugged-in ids, then ATK ids with a BITMOUSE collection that no driver lists (`family`).
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        let mut out: Vec<(u16, u16)> = self.group.caps.usb_ids.iter().copied().filter(|id| ids.contains(id)).collect();
        out.extend(super::unlisted(VID, USAGE_PAGE).into_iter().map(|p| (VID, p)));
        out
    }

    fn note_report(&mut self, r: &[u8]) {
        if r.len() > 3 && r[2] == EVENT {
            if matches!(r[3], 1 | 2 | 5) {
                self.resync = true;
            }
        } else if r.len() > 5 && r[5] == SET_DPI {
            // the mouse's own DPI button
            self.resync = true;
        }
    }

    /// Sends one whitelisted frame and waits for its reply (byte 0 = report ID, so reply bytes line up with the frame).
    fn xfer_with(&mut self, f: &Frame, (tries, ms): (u32, u64)) -> Result<Vec<u8>, String> {
        if !allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist BITMOUSE", &f[..BASE + 4]));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        let mut buf = [0u8; 65];
        let mut queued = Vec::new();
        {
            let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
            for _ in 0..64 {
                let n = dev.read_timeout(&mut buf, 0)?;
                if n == 0 {
                    break;
                }
                queued.push(buf[..n].to_vec());
            }
        }
        for r in queued {
            self.note_report(&r);
        }
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            self.dev.as_mut().ok_or("device belum dibuka")?.write_report(RID, f)?;
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = self.dev.as_mut().ok_or("device belum dibuka")?.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = buf[..n].to_vec();
                if n >= BASE + 1 && r[2] != EVENT && r[5] == f[5] {
                    match r[2] {
                        STATUS_BUSY => continue,
                        STATUS_ERROR => return Err(format!("mouse menolak perintah {}", f[5])),
                        _ => return Ok(r),
                    }
                }
                self.note_report(&r);
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn xfer(&mut self, f: &Frame) -> Result<Vec<u8>, String> {
        self.xfer_with(f, FULL)
    }

    /// MouseCidMid read (the hub's and OpenMouse's first request). Only a BITMOUSE answer counts: code 0x72, length 6,
    /// operate 0 echoed, CID above 0 (VXE R1 NK traces: `72 00 .. 00 4a 06 00 02 08 00 00 00`).
    fn ident(&mut self, quick: bool) -> Option<(u8, u32)> {
        let r = self.xfer_with(&req_cidmid(self.target()), if quick { QUICK } else { FULL }).ok()?;
        fits_ident(&r)
    }

    /// CID/MID of the mouse on the open path, shared with the other groups for a few seconds.
    fn ident_cached(&mut self) -> Option<(u8, u32)> {
        let now = Instant::now();
        {
            let mut c = IDENT.lock().unwrap();
            c.retain(|e| now.duration_since(e.2) < IDENT_TTL);
            if let Some(e) = c.iter().find(|e| e.0 == self.path) {
                return e.1;
            }
        }
        let id = self.ident(true);
        IDENT.lock().unwrap().push((self.path.clone(), id, now));
        id
    }

    fn read_addr(&mut self, addr: u16, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        let mut a = addr;
        while out.len() < len {
            let n = (len - out.len()).min(CHUNK);
            let r = self.xfer(&req_addr(self.target(), a, n as u8))?;
            // the reply echoes address and length (VXE R1 NK traces), then the data
            if r.len() < BASE + 3 + n || r[BASE..BASE + 2] != a.to_le_bytes() || r[BASE + 2] as usize != n {
                return Err(format!("balasan alamat {a} tidak lengkap"));
            }
            out.extend_from_slice(&r[BASE + 3..BASE + 3 + n]);
            a += n as u16;
        }
        Ok(out)
    }

    fn read_snap(&mut self) -> Result<Snap, String> {
        let r = self.xfer(&req_config(self.target()))?;
        if r.len() < BASE + CONFIG_LEN {
            return Err("balasan setting tidak lengkap".into());
        }
        let mut cfg = [0u8; CONFIG_LEN];
        cfg.copy_from_slice(&r[BASE..BASE + CONFIG_LEN]);
        let dpi = Dpi::parse(&self.read_addr(A_DPI, DPI_LEN)?);
        let angle = match self.mouse.filter(|m| m.angle && self.group.has(ANGLE)) {
            Some(_) => {
                let a = self.read_addr(A_ANGLE, 2)?;
                Some([a[0], a[1]])
            }
            None => None,
        };
        let scroll = if self.scroll {
            let r = self.xfer(&req_scroll(self.target()))?;
            Some(r.get(BASE + 1).copied().unwrap_or(0) == 1)
        } else {
            None
        };
        self.resync = false;
        Ok(Snap { cfg, dpi, angle, scroll })
    }

    fn read_light(&mut self) -> Result<[u8; 3], String> {
        let l = self.read_addr(A_LIGHT, 3)?;
        Ok([l[0], l[1], l[2]])
    }

    /// GetMouseFeatureSupport bit 2; false when not answered (the hub then hides the control too).
    fn read_scroll_bit(&mut self) -> bool {
        self.xfer_with(&req_features(self.target()), QUICK).ok().is_some_and(|r| r.get(BASE).is_some_and(|b| b & FEATURE_SCROLL_REVERSE != 0))
    }

    fn has_light(&self) -> bool {
        self.mouse.is_some_and(|m| m.light)
    }

    /// Settings (and light) of the mouse into State.
    fn read_into_state(&mut self, cx: &Ctx) -> Result<(Snap, Settings), String> {
        let snap = self.read_snap()?;
        let mut set = shown(self.group, &snap)?;
        if self.unknown {
            set.extras.clear(); // BASIC has none
        }
        let light = if self.has_light() { Some(shown_light(&self.read_light()?, &snap.dpi)) } else { None };
        let s2 = set.clone();
        cx.update(|s| {
            s.settings = Some(s2);
            s.light = light;
            s.responding = true;
        });
        Ok((snap, set))
    }

    fn battery(&mut self) -> Option<Battery> {
        let t = self.target();
        let r = self.xfer_with(&req_battery(t), QUICK).ok()?;
        let pct = *r.get(BASE)?;
        let charging = self.xfer_with(&req_charging(t), QUICK).ok().and_then(|r| r.get(BASE).copied()) == Some(1);
        Some(Battery { percent: (1..=100).contains(&pct).then_some(pct), charging, ..Battery::now() })
    }

    fn limits(&self) -> Option<Limits> {
        let m = self.mouse?;
        let rates = RATES.iter().copied().filter(|&r| r <= self.max_hz).collect();
        let deb = DEBOUNCE.iter().copied().filter(|&d| !(m.no_zero_debounce && d == 0)).collect();
        Some(Limits {
            rates_need_dongle: None,
            rates_hz: Some(rates),
            dpi_ranges: None,
            debounce_opts: Some(deb),
            remappable: (!m.bottom).then(|| vec![1, 2, 3, 4]),
        })
    }

    fn send_all(&mut self, frames: &[Frame]) -> Result<(), String> {
        for f in frames {
            self.xfer(f)?;
            sleep(GAP);
        }
        Ok(())
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    /// The writes that take the mouse from `snap` to `new` (already checked against caps).
    fn plan(&self, snap: &Snap, cur: &Settings, new: &Settings) -> Result<Vec<Frame>, String> {
        let t = self.target();
        // an unknown model: debounce without 0 ms, no sensor angle (BASIC)
        let (debounce, no_zero, angle) = match self.mouse {
            Some(m) => (m.debounce, m.no_zero_debounce, m.angle),
            None if self.unknown => (true, true, false),
            None => return Err("model mouse belum dikenali".into()),
        };
        let mut out = Vec::new();
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
            let i = new.rate_idx as usize - 1;
            if RATES[i] > self.max_hz {
                return Err(format!("polling {} Hz tidak didukung receiver atau kabel ini", RATES[i]));
            }
            out.push(set_rate(t, RATE_CODES[i]));
        }
        // DPI: the hub's delete / add path writes every stage (unused ones as 0) with "current" off, then the current
        // stage with it on; picking a stage alone is one frame with it on.
        let n = new.dpi_count as usize;
        let active = match new.active_stage {
            KEEP => (snap.dpi.current as usize).min(n - 1),
            a => a as usize - 1,
        };
        let want: Vec<(u16, u16, [u8; 3])> = (0..STAGES)
            .map(|i| {
                let (x, y, rgb) = snap.dpi.stages[i];
                if i >= n {
                    (0, 0, rgb)
                } else if new.dpi[i] == x && y > 0 {
                    (x, y, rgb)
                } else {
                    (new.dpi[i], new.dpi[i], rgb)
                }
            })
            .collect();
        let differs = (0..STAGES).any(|i| (want[i].0, want[i].1) != (snap.dpi.stages[i].0, snap.dpi.stages[i].1));
        if differs {
            for (i, w) in want.iter().enumerate() {
                out.push(set_dpi(t, i as u8, w.0, w.1, w.2, false));
            }
        }
        if differs || active != snap.dpi.current as usize {
            let w = want[active];
            out.push(set_dpi(t, active as u8, w.0, w.1, w.2, true));
        }
        if new.debounce_ms != cur.debounce_ms {
            if !debounce {
                return Err("mouse ini tidak punya pengaturan debounce".into());
            }
            if no_zero && new.debounce_ms == 0 {
                return Err("debounce 0 ms tidak didukung mouse ini".into());
            }
            out.push(set_debounce(t, new.debounce_ms));
        }
        // a mouse without the command keeps its direction (a preset's value is skipped, like a missing extra)
        if self.scroll && new.scroll_reversed != cur.scroll_reversed {
            out.push(set_scroll(t, new.scroll_reversed));
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        if let Some(v) = changed("lod") {
            out.push(set_lod(t, v as u8));
        }
        for (k, cmd, _) in TOGGLES {
            if let Some(v) = changed(k) {
                out.push(set_toggle(t, cmd, v == 1));
            }
        }
        if let Some(v) = changed("sleep") {
            out.push(set_sleep(t, v));
        }
        if let Some(v) = changed(ANGLE) {
            if !angle || snap.angle.is_none() {
                return Err("mouse ini tidak punya pengaturan sudut sensor".into());
            }
            out.push(set_angle(t, v as i16 as i8));
        }
        Ok(out)
    }
}

impl Bitmouse {
    /// Writes `old` back after a write that did not read back as sent, and checks it.
    fn roll_back(&mut self, cx: &Ctx, old: &Settings) -> Result<(), String> {
        let (snap, now) = self.read_into_state(cx)?;
        let frames = self.plan(&snap, &now, old)?;
        let sent = self.send_all(&frames);
        let (_, got) = self.read_into_state(cx)?;
        sent?;
        if matches(old, &got, self.scroll) { Ok(()) } else { Err("dibaca ulang berbeda".into()) }
    }
}

/// What a read-back must show after `new` was written: every field the request set.
fn matches(new: &Settings, got: &Settings, scroll: bool) -> bool {
    let n = new.dpi_count as usize;
    (new.rate_idx == KEEP || new.rate_idx == got.rate_idx)
        && got.dpi_count == new.dpi_count
        && got.dpi[..n] == new.dpi[..n]
        && (new.active_stage == KEEP || new.active_stage == got.active_stage)
        && new.debounce_ms == got.debounce_ms
        && (!scroll || new.scroll_reversed == got.scroll_reversed)
        && new.extras.iter().all(|(k, v)| got.extras.get(k) == Some(v))
}

impl Driver for Bitmouse {
    /// The group's caps for the connected mouse: DPI light or not, scroll direction or not (feature bit, read in
    /// `connect`). Before a mouse is known: the default caps (no light, scroll direction offered).
    fn caps(&self) -> &'static Caps {
        if self.unknown {
            return &BASIC;
        }
        let g = self.group;
        let flat = self.mouse.is_some() && !self.scroll;
        if self.mouse.is_some_and(|m| !m.angle) {
            return g.no_angle[self.has_light() as usize + 2 * flat as usize];
        }
        match (self.has_light(), flat) {
            (false, false) => g.caps,
            (true, false) => g.lit,
            (false, true) => g.flat,
            (true, true) => g.lit_flat,
        }
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let mut order = present.clone();
        // cables first: they reach the mouse directly even while a receiver is plugged in
        order.sort_by_key(|id| is_dongle(id.1));
        let (mut paths, mut answers, mut last_err, mut new_receiver) = (0, Vec::new(), None, false);
        for (vid, pid) in order {
            // an id no driver lists (`family`): opened as a cable, and only the identify request goes out until the
            // answer is a BITMOUSE mouse's
            let listed = self.group.caps.usb_ids.contains(&(vid, pid));
            for (path, _) in hid::find_named(vid, pid, USAGE_PAGE, Some(USAGE)) {
                match hid::Device::open(&path) {
                    Ok(d) => {
                        self.dev = Some(d);
                        self.path = path.clone();
                        self.dongle = is_dongle(pid);
                        let id = self.ident_cached();
                        if listed {
                            paths += 1;
                            answers.push(id);
                        }
                        let Some((id, mouse)) = id.and_then(|id| takes(self.group, id).map(|m| (id, m))) else {
                            self.release();
                            continue;
                        };
                        // a new receiver would need target 1: left out (GetDeviceType is a read)
                        if !listed && !self.xfer_with(&req_device_type(), QUICK).is_ok_and(|r| is_wired(r[BASE])) {
                            new_receiver = true;
                            self.release();
                            continue;
                        }
                        self.mouse = mouse;
                        self.id = id;
                        self.unknown = mouse.is_none();
                        self.present = present.clone();
                        self.max_hz = 1000;
                        self.resync = false;
                        // the feature bits decide `caps().scroll_reverse`, which the worker reads right after connect
                        // (an unknown model gets no scroll direction: not asked)
                        self.scroll = !self.unknown && self.read_scroll_bit();
                        let dongle = self.dongle;
                        let nearlink = DONGLES.iter().any(|d| d.0 == pid && d.2);
                        let cable = !dongle || mouse.is_some_and(|m| present.contains(&(VID, m.pid)));
                        let limits = self.limits();
                        cx.update(|s| {
                            s.limits = limits;
                            s.connected = true;
                            s.responding = false;
                            s.cable = cable;
                            s.mode = Some(if !dongle { MODE_CABLE } else if nearlink { MODE_NEARLINK } else { MODE_DONGLE }.into());
                            s.error = None;
                        });
                        return Connect::Ok;
                    }
                    Err(e) if listed => last_err = Some(e),
                    Err(_) => {}
                }
            }
        }
        if let Some(e) = last_err {
            cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
            return Connect::Failed;
        }
        let listed_here = present.iter().any(|id| self.group.caps.usb_ids.contains(id));
        let note = if new_receiver {
            Some(NEW_RECEIVER.to_string())
        } else if !listed_here {
            None // only ids of other devices: say nothing
        } else if paths == 0 {
            Some(NO_CONFIG.to_string())
        } else if answers.iter().flatten().any(|&id| GROUP_LIST.iter().any(|g| takes(g, id).is_some())) {
            None // another BITMOUSE group (or the unknown-model one) takes it
        } else {
            match answers.iter().flatten().next() {
                Some((c, m)) => Some(format!("Perangkat ATK terdeteksi, tapi CID {c}/MID {m} bukan mouse yang dikenal Wispmouse")),
                None => Some(NO_ANSWER.to_string()),
            }
        };
        if let Some(n) = note {
            cx.update(|s| s.error = Some(n));
        }
        Connect::Absent
    }

    fn forget_waits(&mut self) {
        IDENT.lock().unwrap().clear();
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        !self.unknown
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if self.mouse.is_none() && !self.unknown {
            return;
        }
        match self.ident(false) {
            Some(id) if id == self.id => {}
            Some(_) => return self.drop_device(cx, OTHER_MOUSE.into()),
            None => return cx.update(|s| s.responding = false),
        }
        let t = self.target();
        let version = self.xfer(&req_version(t)).ok().and_then(|r| r.get(BASE..BASE + 3).map(|v| format!("{}.{}.{}", v[0], v[1], v[2])));
        if let Ok(r) = self.xfer_with(&req_device_type(), QUICK) {
            self.max_hz = max_hz(r[BASE]);
        }
        self.scroll = !self.unknown && self.read_scroll_bit();
        let bat = self.battery();
        // an unknown model's button table is not read (BASIC has no buttons)
        let keys = if self.unknown { None } else { self.read_addr(A_KEYS, KEYS_LEN).ok().map(|k| decode_buttons(&k)) };
        if let Err(e) = self.read_into_state(cx) {
            return cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            });
        }
        let limits = self.limits();
        let caps = self.caps();
        let model = match self.mouse {
            Some(m) => m.name.to_string(),
            None => format!("ATK (CID {}/MID {})", self.id.0, self.id.1),
        };
        cx.update(|s| {
            if let Some(v) = &version {
                s.firmware = Some(Firmware {
                    name: format!("{model} v{v}"),
                    receiver: String::new(),
                    mouse: v.clone(),
                    model: model.clone(),
                    max_dpi: caps.dpi_max,
                });
            }
            if bat.is_some() {
                s.battery = bat;
            }
            if keys.is_some() {
                s.buttons = keys;
            }
            s.limits = limits;
            s.error = None;
        });
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        self.battery()
    }

    fn refresh_model(&mut self, cx: &Ctx) {
        if self.mouse.is_none() && !self.unknown {
            return;
        }
        if let Some(id) = self.ident(true) {
            if id != self.id {
                self.drop_device(cx, OTHER_MOUSE.into());
            }
        }
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.read_into_state(cx).map(|(_, s)| Some(s)).map_err(|e| format!("baca setting gagal: {e}"))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        let mut asleep = false;
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    if n > 3 && buf[2] == EVENT && buf[3] == 4 {
                        asleep = true;
                    }
                    let r = buf[..n].to_vec();
                    self.note_report(&r);
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        if asleep && !self.resync {
            cx.update(|s| s.responding = false);
        } else if self.resync {
            if self.read_into_state(cx).is_err() {
                // try again on the next pump
                self.resync = true;
            }
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        if self.mouse.is_none() && !self.unknown {
            return Err("model mouse belum dikenali".into());
        }
        if self.unknown {
            new.extras.clear(); // BASIC has none: a preset's extras are skipped
        } else if self.mouse.is_some_and(|m| !m.angle) {
            new.extras.remove(ANGLE);
        }
        let (snap, cur) = self.read_into_state(cx).map_err(|e| format!("baca setting gagal: {e}"))?;
        check_settings(self.caps(), self.caps().dpi_max, &for_check(&new), &for_check(&cur))?;
        let frames = self.plan(&snap, &cur, &new)?;
        if frames.is_empty() {
            return Ok(());
        }
        let sent = self.send_all(&frames);
        let (_, got) = self.read_into_state(cx).map_err(|e| format!("baca ulang setting gagal: {e}"))?;
        if sent.is_ok() && matches(&new, &got, self.scroll) {
            return Ok(());
        }
        let why = sent.err().unwrap_or_else(|| "mouse tidak menyimpan semua setting (dibaca ulang berbeda)".into());
        if !self.unknown {
            return Err(why);
        }
        // a model in no list: put back what it had
        match self.roll_back(cx, &cur) {
            Ok(()) => Err(format!("{why}; setting lama dikembalikan")),
            Err(e) => Err(format!("{why}; mengembalikan setting lama gagal: {e}")),
        }
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        if !self.has_light() {
            return Err("Mouse ini belum mendukung atur lampu.".into());
        }
        let t = self.target();
        let snap = self.read_snap()?;
        let cur = self.read_light()?;
        let pick = |list: &[u8; 3], lvl: Option<u8>, old: u8| -> Result<u8, String> {
            match lvl {
                None if list.contains(&old) => Ok(old),
                None => Err("lampu di mouse tidak terbaca; pilih semua nilainya".into()),
                Some(l @ 1..=3) => Ok(list[l as usize - 1]),
                Some(_) => Err("level lampu harus 1..3".into()),
            }
        };
        let mode = match new.effect {
            None if LIGHT_MODES.contains(&cur[0]) => cur[0],
            Some(e) if LIGHT_MODES.contains(&e) => e,
            _ => return Err("efek lampu tidak valid".into()),
        };
        let want = [mode, pick(&BRIGHT, new.brightness, cur[1])?, pick(&SPEED, new.speed, cur[2])?];
        let mut frames = Vec::new();
        if want != cur {
            frames.push(set_light(t, want[0], want[1], want[2]));
        }
        let mut colors = Vec::new();
        for (i, c) in new.colors.iter().enumerate().take(snap.dpi.count()) {
            let Some(c) = c else { continue };
            let rgb = parse_hex(c).ok_or_else(|| format!("warna {c} tidak valid"))?;
            let (x, y, old) = snap.dpi.stages[i];
            if rgb != old {
                frames.push(set_dpi(t, i as u8, x, y, rgb, i == snap.dpi.current as usize));
                colors.push((i, rgb));
            }
        }
        let sent = self.send_all(&frames);
        let snap2 = self.read_snap()?;
        let got = self.read_light()?;
        let light = shown_light(&got, &snap2.dpi);
        cx.update(|s| s.light = Some(light));
        sent?;
        if got != want || colors.iter().any(|(i, c)| snap2.dpi.stages[*i].2 != *c) {
            return Err("mouse tidak menyimpan lampu (dibaca ulang berbeda)".into());
        }
        Ok(())
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if self.mouse.is_none() {
            return Err("Tombol model mouse ini belum dikenal, jadi tidak diubah.".into());
        }
        let t = self.target();
        let cur = decode_buttons(&self.read_addr(A_KEYS, KEYS_LEN)?);
        let remap: Vec<usize> = match self.limits().and_then(|l| l.remappable) {
            Some(r) => r,
            None => self.caps().onboard.remappable.to_vec(),
        };
        let mut frames = Vec::new();
        for i in 0..8 {
            if new[i] == cur[i] {
                continue;
            }
            if !remap.contains(&i) {
                return Err(format!("tombol {} tidak boleh diubah", i + 1));
            }
            frames.push(set_button(t, i as u8, encode_button(&new[i])?));
        }
        let sent = self.send_all(&frames);
        let got = decode_buttons(&self.read_addr(A_KEYS, KEYS_LEN)?);
        cx.update(|s| s.buttons = Some(got));
        sent?;
        if got != new {
            return Err("mouse tidak menyimpan tombol (dibaca ulang berbeda)".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        IDENT.lock().unwrap().push(("forget-waits-test".into(), None, Instant::now()));
        Bitmouse::new(&B3311).forget_waits();
        assert!(!IDENT.lock().unwrap().iter().any(|e| e.0 == "forget-waits-test"));
    }
    use crate::device::State;
    use std::sync::Arc;

    const UNNAMED: &str = "ATK (tanpa nama";

    /// A BITMOUSE mouse in memory: answers frames the way the hub reads them.
    pub struct Sim {
        pub cfg: [u8; CONFIG_LEN],
        pub mem: Vec<u8>,
        pub sent: Vec<Frame>,
        pub cidmid: (u8, u32),
        pub scroll: bool,
        /// Set commands the mouse answers but does not keep.
        pub ignore: Vec<u8>,
    }

    impl Sim {
        pub fn new() -> Sim {
            let mut mem = vec![0u8; 2700];
            // stage 2 of 4 current, 400/800/1600/3200, colours
            mem[1] = 1;
            mem[2] = 4;
            for (i, d) in [400u16, 800, 1600, 3200].iter().enumerate() {
                let o = 1 + 2 + i * 8;
                mem[o..o + 2].copy_from_slice(&d.to_le_bytes());
                mem[o + 2..o + 4].copy_from_slice(&d.to_le_bytes());
                mem[o + 4..o + 7].copy_from_slice(&[0x10, 0x20, 0x30 + i as u8]); // b, g, r
            }
            mem[76..79].copy_from_slice(&[2, 170, 15]);
            for (i, r) in [[1u8, 0, 0, 0, 0], [1, 0, 1, 0, 0], [1, 0, 2, 0, 0], [1, 0, 3, 0, 0], [1, 0, 4, 0, 0], [10, 0, 0, 0, 0]].iter().enumerate() {
                mem[82 + i * 5..87 + i * 5].copy_from_slice(r);
            }
            let mut cfg = [0u8; CONFIG_LEN];
            cfg[C_RATE] = 0; // 1000 Hz
            cfg[C_LOD] = 0; // 1 mm
            cfg[C_SLEEP..C_SLEEP + 2].copy_from_slice(&60u16.to_le_bytes());
            cfg[C_DEBOUNCE] = 4;
            Sim { cfg, mem, sent: Vec::new(), cidmid: (2, 4), scroll: false, ignore: Vec::new() }
        }

        pub fn answer(&mut self, f: &Frame) -> Result<Vec<u8>, String> {
            assert!(allowed(f), "not allowed: {f:02X?}");
            self.sent.push(*f);
            let d = &f[BASE..];
            let mut r = vec![0u8; 64];
            r[0] = RID;
            r[1] = CODE;
            r[5] = f[5];
            r[6] = f[6]; // the request's command length, echoed (VXE R1 NK traces)
            if self.ignore.contains(&f[5]) {
                return Ok(r);
            }
            match f[5] {
                GET_CONFIG => r[BASE..BASE + CONFIG_LEN].copy_from_slice(&self.cfg),
                GET_ADDR => {
                    let (a, n) = (u16::from_le_bytes([d[0], d[1]]) as usize, d[2] as usize);
                    r[BASE..BASE + 3].copy_from_slice(&d[..3]);
                    r[BASE + 3..BASE + 3 + n].copy_from_slice(&self.mem[a..a + n]);
                }
                CIDMID => {
                    r[BASE + 1] = self.cidmid.0;
                    r[BASE + 2..BASE + 6].copy_from_slice(&self.cidmid.1.to_le_bytes());
                }
                GET_BATTERY => r[BASE] = 77,
                GET_VERSION => r[BASE..BASE + 3].copy_from_slice(&[1, 2, 3]),
                GET_DEVICE_TYPE => r[BASE] = 1, // dongle4K
                GET_FEATURES => r[BASE] = if self.scroll { FEATURE_SCROLL_REVERSE } else { 0 },
                SCROLL_REVERSE => {
                    if d[0] == 1 {
                        self.cfg[17] = d[1]; // kept aside, read back below
                    }
                    r[BASE + 1] = self.cfg[17];
                }
                SET_RATE => self.cfg[C_RATE] = d[0],
                SET_LOD => self.cfg[C_LOD] = d[1],
                SET_DEBOUNCE => self.cfg[C_DEBOUNCE] = d[0],
                SET_MOTION_SYNC => self.cfg[C_MOTION_SYNC] = d[0],
                SET_ANGLE_SNAP => self.cfg[C_ANGLE_SNAP] = d[0],
                SET_RIPPLE => self.cfg[C_RIPPLE] = d[0],
                SET_SLEEP => self.cfg[C_SLEEP..C_SLEEP + 2].copy_from_slice(&d[..2]),
                SET_SENSOR_ANGLE => self.mem[A_ANGLE as usize..A_ANGLE as usize + 2].copy_from_slice(&d[..2]),
                SET_LIGHT => self.mem[76..79].copy_from_slice(&d[..3]),
                SET_DPI => {
                    let o = 1 + 2 + d[0] as usize * 8;
                    self.mem[o..o + 8].copy_from_slice(&d[1..9]);
                    if d[9] == 1 {
                        self.mem[1] = d[0];
                    }
                }
                SET_BUTTON => {
                    let o = 82 + d[0] as usize * 5;
                    let rec = if d[1] == 1 { [1, 0, d[3], 0, 0] } else { [d[1], 0, 0, 0, 0] };
                    self.mem[o..o + 5].copy_from_slice(&rec);
                }
                _ => {}
            }
            Ok(r)
        }
    }

    fn ctx() -> (Ctx, Arc<Mutex<State>>) {
        let shared = Arc::new(Mutex::new(State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    fn driver(g: &'static Group, cid: u8, mid: u32, dongle: bool) -> Bitmouse {
        let mut d = Bitmouse::new(g);
        let mut sim = Sim::new();
        sim.cidmid = (cid, mid);
        d.sim = Some(sim);
        d.mouse = g.mouse(cid, mid);
        d.id = (cid, mid);
        d.unknown = takes(g, (cid, mid)) == Some(None);
        d.dongle = dongle;
        d
    }

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    /// Requests and replies from OpenMouse `captures/vxe-r1-nk` (VXE R1 NK, mouse fw 1.0.12, receiver fw 1.0.20, the
    /// only BITMOUSE hardware traces there): report id 08, then the 63 report bytes; the rest of each frame is zeros.
    #[test]
    fn frames_match_the_vxe_r1_nk_captures() {
        let req = |s: &str| {
            let b = hex(s);
            assert_eq!(b[0], RID);
            let mut f = [0u8; LEN];
            f[..b.len() - 1].copy_from_slice(&b[1..]);
            f
        };
        let cases: [(&str, Frame); 18] = [
            // cable, target 0
            ("08 ca 72 08 00 00 4a 06 00", req_cidmid(TO_DONGLE)),
            ("08 8f 72 02 00 00 1a 01", req_device_type()),
            ("08 96 72 05 00 00 1c 03", req_version(TO_DONGLE)),
            ("08 7c 72 02 00 00 07 01", req_battery(TO_DONGLE)),
            ("08 84 72 02 00 00 0f 01", req_charging(TO_DONGLE)),
            ("08 a1 72 14 00 00 09 12", req_config(TO_DONGLE)),
            ("08 ab 72 0a 00 00 17 0d 01 00 0a", req_addr(TO_DONGLE, 1, 10)),
            ("08 c9 72 0a 00 00 17 0d 1f 00 0a", req_addr(TO_DONGLE, 31, 10)),
            ("08 e7 72 0a 00 00 17 0d 3d 00 0a", req_addr(TO_DONGLE, 61, 10)),
            ("08 ef 72 0a 00 00 17 0d 4c 00 03", req_addr(TO_DONGLE, A_LIGHT, 3)),
            ("08 fc 72 0a 00 00 17 0d 52 00 0a", req_addr(TO_DONGLE, A_KEYS, 10)),
            ("08 10 72 0a 00 00 17 0d 66 00 0a", req_addr(TO_DONGLE, 102, 10)),
            // through the NearLink receiver 1216: the mouse on target 1
            ("08 cb 72 08 00 01 4a 06 00", req_cidmid(TO_MOUSE)),
            ("08 97 72 05 00 01 1c 03", req_version(TO_MOUSE)),
            ("08 7d 72 02 00 01 07 01", req_battery(TO_MOUSE)),
            ("08 a2 72 14 00 01 09 12", req_config(TO_MOUSE)),
            ("08 ac 72 0a 00 01 17 0d 01 00 0a", req_addr(TO_MOUSE, 1, 10)),
            ("08 fd 72 0a 00 01 17 0d 52 00 0a", req_addr(TO_MOUSE, A_KEYS, 10)),
        ];
        for (cap, mine) in cases {
            assert_eq!(req(cap), mine, "{cap}");
            assert!(allowed(&mine), "{cap}");
        }
        // identify replies (cable and receiver): CID/MID 2,8; a reply with another command, length or CID 0 is no answer
        for r in ["08 72 00 3b 00 4a 06 00 02 08 00 00 00 00", "08 72 00 0a 00 4a 06 00 02 08 00 00 00 00"] {
            assert_eq!(fits_ident(&hex(r)), Some((2, 8)));
        }
        assert_eq!(fits_ident(&hex("08 72 00 3b 00 4a 06 00 00 00 00 00 00 00")), None);
        assert_eq!(fits_ident(&hex("08 72 00 3b 00 4a 05 00 02 08 00 00 00 00")), None);
        assert_eq!(fits_ident(&hex("08 72 00 3b 00 89 06 00 02 08 00 00 00 00")), None);
        // the cable's device type 2 = wired1K
        assert!(is_wired(hex("08 72 00 3b 00 1a 01 02")[BASE]));
        // config block: rate code 1 (500 Hz), LOD offset 1, motion sync on, sleep 300 s, debounce 4 ms
        let cfg = hex("08 72 00 3b 00 09 12 00 00 01 00 00 01 01 00 00 2c 01 04 00 00 00 00 00 00");
        assert_eq!((cfg[BASE + C_RATE], cfg[BASE + C_LOD], cfg[BASE + C_MOTION_SYNC]), (1, 1, 1));
        assert_eq!((u16::from_le_bytes([cfg[BASE + C_SLEEP], cfg[BASE + C_SLEEP + 1]]), cfg[BASE + C_DEBOUNCE]), (300, 4));
        // DPI block: current 2, 8 slots, stage 1 400 x 400 red; stage 4 (index 3) x 3150, y 3200
        let mut dpi = Vec::new();
        for r in [
            "08 72 00 3b 00 17 0d 01 00 0a 02 08 90 01 90 01 00 00 ff 00",
            "08 72 00 3b 00 17 0d 0b 00 0a 20 03 20 03 00 ff 00 00 40 06",
            "08 72 00 3b 00 17 0d 15 00 0a 40 06 ff 00 00 00 4e 0c 80 0c",
            "08 72 00 3b 00 17 0d 1f 00 0a ff 00 ff 00 00 00 00 00 00 00",
            "08 72 00 3b 00 17 0d 29 00 0a 00 00 00 00 00 00 00 00 00 00",
            "08 72 00 3b 00 17 0d 33 00 0a 00 00 00 00 00 00 00 00 00 00",
            "08 72 00 3b 00 17 0d 3d 00 0a 00 00 00 00 00 00 01 00 00 01",
        ] {
            dpi.extend_from_slice(&hex(r)[BASE + 3..BASE + 13]);
        }
        let d = Dpi::parse(&dpi);
        assert_eq!((d.current, d.count_byte, d.count()), (2, 8, 4));
        assert_eq!(d.stages[0], (400, 400, [255, 0, 0]));
        assert_eq!((d.stages[3].0, d.stages[3].1), (3150, 3200));
    }

    /// The hub's VXE and unnamed mice, and the A9 Plus 3.0 NK behind the NANO receiver 1216 (CID/MID 2,34).
    #[test]
    fn vxe_and_new_mice_are_claimed() {
        for (pid, cid, mid, g) in [(0x124C, 2, 8, &B3395SE), (0x1311, 2, 28, &B26K), (0x12D2, 2, 21, &B3315), (0x129A, 2, 17, &B3950U), (0x133C, 5, 3, &B3955), (0x1369, 2, 47, &B26K)] {
            assert!(g.caps.usb_ids.contains(&(VID, pid)), "{pid:04X}");
            assert_eq!(takes(g, (cid, mid)).flatten().map(|m| m.pid), Some(pid));
        }
        assert!(B3950U.caps.usb_ids.contains(&(VID, 0x1216)));
        assert_eq!(takes(&B3950U, (2, 34)).flatten().map(|m| m.pid), Some(0x1337));
    }

    /// VXE V3 Plus (2,7) has no sensor angle: not offered, and a preset that holds one still applies.
    #[test]
    fn mouse_without_sensor_angle_skips_it() {
        let (cx, shared) = ctx();
        let mut d = driver(&B3395U, 2, 7, false);
        assert!(d.caps().extras.iter().all(|x| x.key != ANGLE));
        d.read_all(&cx);
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        new.extras.insert(ANGLE.into(), 5);
        new.dpi[0] = 500;
        d.apply_settings(&cx, new).unwrap();
        assert!(!d.sim.as_ref().unwrap().sent.iter().any(|f| f[5] == SET_SENSOR_ANGLE));
        assert!(driver(&B3395U, 2, 4, false).caps().extras.iter().any(|x| x.key == ANGLE));
    }

    /// A mouse of the family whose CID/MID is in no list: the home group alone opens it, with BASIC caps.
    #[test]
    fn unknown_model_gets_basic_caps() {
        // (2,90) is in no list; a CID that no mouse uses is not opened at all
        for g in GROUP_LIST {
            assert_eq!(takes(g, (2, 90)), if is_home(g) { Some(None) } else { None }, "{}", g.caps.id);
            assert_eq!(takes(g, (3, 1)), None);
            assert_eq!(takes(g, (2, 4)).is_some(), g.sensor == Sensor::P3395Ultra);
        }
        let (cx, shared) = ctx();
        let mut d = driver(&B3950U, 2, 90, false);
        assert!(!d.model_known());
        assert!(std::ptr::eq(d.caps(), &BASIC));
        assert_eq!(d.family(), &[(VID, USAGE_PAGE)]);
        d.read_all(&cx);
        let st = shared.lock().unwrap().clone();
        let set = st.settings.clone().unwrap();
        assert!(set.extras.is_empty());
        assert!(st.buttons.is_none());
        assert!(st.firmware.unwrap().model.contains("CID 2/MID 90"));
        // no button table, scroll or angle read; nothing but reads so far
        let sent = &d.sim.as_ref().unwrap().sent;
        assert!(sent.iter().all(|f| matches!(f[5], CIDMID | GET_VERSION | GET_DEVICE_TYPE | GET_BATTERY | GET_CHARGING | GET_CONFIG | GET_ADDR)));
        assert!(!sent.iter().any(|f| f[5] == GET_ADDR && f[BASE] == A_KEYS as u8));
        // DPI, polling and debounce go through; a preset's extras are skipped
        let mut new = set.clone();
        new.dpi[0] = 1200;
        new.rate_idx = 2;
        new.debounce_ms = 8;
        new.extras.insert("motion_sync".into(), 1);
        d.apply_settings(&cx, new).unwrap();
        let got = shared.lock().unwrap().settings.clone().unwrap();
        assert_eq!((got.dpi[0], got.rate_idx, got.debounce_ms), (1200, 2, 8));
        assert!(!d.sim.as_ref().unwrap().sent.iter().any(|f| f[5] == SET_MOTION_SYNC));
        // outside the family's common range: refused before anything is sent
        let bads: [fn(&mut Settings); 4] = [|s| s.dpi[0] = 16000, |s| s.dpi[0] = 1250, |s| s.rate_idx = 5, |s| s.debounce_ms = 0];
        for bad in bads {
            let mut new = got.clone();
            bad(&mut new);
            let n = d.sim.as_ref().unwrap().sent.len();
            assert!(d.apply_settings(&cx, new).is_err());
            assert!(d.sim.as_ref().unwrap().sent[n..].iter().all(|f| f[5] == GET_CONFIG || f[5] == GET_ADDR));
        }
        assert!(d.apply_buttons(&cx, crate::protocol::DEFAULT_BUTTONS).is_err());
    }

    /// An unknown model that does not keep a write gets its old settings back.
    #[test]
    fn unknown_model_write_is_rolled_back() {
        let (cx, shared) = ctx();
        let mut d = driver(&B3950U, 2, 90, false);
        d.read_all(&cx);
        let old = shared.lock().unwrap().settings.clone().unwrap();
        d.sim.as_mut().unwrap().ignore = vec![SET_DEBOUNCE];
        let mut new = old.clone();
        new.dpi[1] = 1000;
        new.debounce_ms = 2;
        let e = d.apply_settings(&cx, new).unwrap_err();
        assert!(e.contains("dikembalikan"), "{e}");
        let now = shared.lock().unwrap().settings.clone().unwrap();
        assert_eq!(now.dpi, old.dpi);
        assert_eq!(now.debounce_ms, old.debounce_ms);
        // a known model reports the difference without writing anything back
        let mut k = driver(&B3395U, 2, 4, false);
        k.read_all(&cx);
        k.sim.as_mut().unwrap().ignore = vec![SET_DEBOUNCE];
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        new.dpi[1] = 1000;
        new.debounce_ms = 2;
        assert!(!k.apply_settings(&cx, new).unwrap_err().contains("dikembalikan"));
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().dpi[1], 1000);
    }

    #[test]
    fn frames_match_the_hub() {
        // GetCurrentMouseConfig on a cable: paramLen 20, cmdLen 18, checksum = sum of bytes 1..
        let f = req_config(TO_DONGLE);
        assert_eq!(&f[..8], &[0xA1, 0x72, 20, 0, 0, 9, 18, 0]);
        assert!(f[8..].iter().all(|&b| b == 0));
        // the same through a receiver: target 1 (the mouse), checksum + 1
        assert_eq!(&req_config(TO_MOUSE)[..5], &[0xA2, 0x72, 20, 0, 1]);
        // SetDpi stage 1, 800 x 800, red, current: colour goes b, g, r, 0
        let f = set_dpi(TO_DONGLE, 1, 800, 800, [255, 0, 0], true);
        assert_eq!(&f[1..17], &[0x72, 12, 0, 0, 2, 10, 1, 0x20, 0x03, 0x20, 0x03, 0, 0, 255, 0, 1]);
        assert_eq!(f[0], checksum(&f));
        // GetAddressData: paramLen 10, cmdLen 13, address LE, length
        assert_eq!(&req_addr(TO_DONGLE, A_ANGLE, 2)[1..10], &[0x72, 10, 0, 0, 23, 13, 0x84, 0x0A, 2]);
        // LOD 0.7 mm on a PAW3950DM (code 3): height 0, offset 2
        assert_eq!(&set_lod(TO_DONGLE, 3)[5..9], &[3, 2, 0, 2]);
        // sensor angle -15: enabled, two's complement
        assert_eq!(&set_angle(TO_DONGLE, -15)[5..9], &[33, 2, 1, 0xF1]);
        assert_eq!(&set_angle(TO_DONGLE, 0)[7..9], &[0, 0]);
        // sleep 30 min as seconds LE
        assert_eq!(&set_sleep(TO_DONGLE, 1800)[5..9], &[21, 2, 0x08, 0x07]);
        // back button as "forward" (mouse value 4) on slot 3: [idx, class 1, 0, value, 0]
        assert_eq!(&set_button(TO_DONGLE, 3, encode_button(&[0x20, 16, 0, 0]).unwrap())[5..12], &[5, 5, 3, 1, 0, 4, 0]);
        // CID/MID read is operate 0
        assert_eq!(&req_cidmid(TO_MOUSE)[2..8], &[8, 0, 1, 74, 6, 0]);
    }

    #[test]
    fn whitelist_refuses_what_is_never_sent() {
        let never = [
            frame(19, 2, 1, 0, &[]),           // Reset
            frame(31, 3, 1, 0, &[1]),          // SetSensorModel
            frame(37, 5, 3, 0, &[1, 2, 0]),    // SetPerformanceMode
            frame(CIDMID, 7, 5, 0, &[1, 2, 4]), // CID/MID write
            frame(130, 3, 0, 0, &[]),          // dongle pair / START_UPDATE
            frame(131, 3, 0, 0, &[]),          // clear pairing / WRITE_IMAGE
            frame(128, 3, 1, 0, &[]),
            frame(133, 3, 1, 0, &[]),
            frame(144, 3, 1, 0, &[]),
            frame(137, 8, 6, 0, &[0]),
            frame(6, 14, 11, 0, &[0]),         // macro
            frame(10, 3, 1, 0, &[1]),          // profile
            set_rate(0, RATE_8000),
            frame(GET_ADDR, 10, 13, 0, &[0, 0x10, 10]), // an address the hub does not read
            frame(SET_DPI, 12, 10, 0, &[8, 0x20, 3, 0x20, 3, 0, 0, 0, 0, 1]), // stage 9
            frame(SET_BUTTON, 8, 5, 0, &[1, 3, 0, 4, 0]), // keyboard key
            frame(SET_LIGHT, 6, 3, 0, &[3, 85, 10]),
            frame(SET_SLEEP, 5, 2, 0, &[1, 0]),
            frame(SET_SENSOR_ANGLE, 4, 2, 0, &[1, 31]),
            frame(GET_DEVICE_TYPE, 2, 1, TO_MOUSE, &[]),
        ];
        for f in never {
            assert!(!allowed(&f), "{f:02X?}");
        }
        let mut bad = req_config(0);
        bad[0] ^= 1;
        assert!(!allowed(&bad));
        let mut trailing = set_rate(0, 0);
        trailing[20] = 1;
        assert!(!allowed(&trailing));
        for f in [req_config(1), req_addr(1, 61, 10), req_addr(1, 102, 10), req_addr(1, A_LIGHT, 3), req_battery(1), req_charging(1),
            req_version(1), req_device_type(), req_cidmid(1), req_features(1), req_scroll(1), set_scroll(1, true), set_rate(1, 5),
            set_rate(1, 6), set_dpi(1, 7, 50000, 50000, [1, 2, 3], false), set_lod(1, 11), set_debounce(1, 20), set_sleep(1, 30),
            set_toggle(1, SET_RIPPLE, true), set_angle(1, 30), set_light(1, 1, 255, 20), set_button(1, 5, [255, 0, 0, 0])]
        {
            assert!(allowed(&f), "{f:02X?}");
        }
    }

    #[test]
    fn mice_are_claimed_by_cid_mid_within_their_sensor() {
        // BITMOUSE 2,4 = A9 Plus NK (Compx 2,4 is another mouse: only FF05 collections are opened)
        assert_eq!(B3395U.mouse(2, 4).unwrap().name, "ATK A9 Plus NK");
        assert!(B3950U.mouse(2, 4).is_none());
        assert_eq!(B3950DM.mouse(2, 26).unwrap().pid, 0x1300);
        assert_eq!(B3950U.mouse(2, 34).unwrap().pid, 0x1337);
        assert_eq!(B3950U.mouse(2, 40).unwrap().pid, 0x134F);
        for m in MICE {
            let g = GROUP_LIST.iter().filter(|g| g.mouse(m.cid, m.mid).is_some()).count();
            assert_eq!(g, 1, "{}", m.name);
            let grp = GROUP_LIST.iter().find(|g| g.sensor == m.sensor).unwrap();
            assert!(grp.caps.usb_ids.contains(&(VID, m.pid)), "{}", m.name);
            // the hub's unnamed mice are not listed as models
            assert!(m.name.starts_with(UNNAMED) || grp.caps.models.contains(&m.name), "{}", m.name);
        }
        for g in GROUP_LIST {
            for d in DONGLES {
                assert!(g.caps.usb_ids.contains(&(VID, d.0)));
            }
            assert!(!g.caps.rates_hz.contains(&8000));
            assert!(!g.caps.verified && !g.caps.onboard.save_permanent && !g.caps.onboard.buttons_on_pc);
        }
        // the friend's A9 Plus NK, every PID
        for p in [0x1224, 0x1300, 0x1263, 0x1337, 0x134F] {
            assert!(GROUP_LIST.iter().any(|g| g.caps.usb_ids.contains(&(VID, p))), "{p:04X}");
        }
    }

    #[test]
    fn reads_the_mouse() {
        let (cx, shared) = ctx();
        let mut d = driver(&B3395U, 2, 4, true);
        d.read_all(&cx);
        let s = shared.lock().unwrap().clone();
        let set = s.settings.unwrap();
        assert_eq!(set.dpi_count, 4);
        assert_eq!(&set.dpi[..5], &[400, 800, 1600, 3200, 0]);
        assert_eq!(set.active_stage, 2);
        assert_eq!(set.rate_idx, 4);
        assert_eq!(set.debounce_ms, 4);
        assert_eq!(set.extras.get("lod"), Some(&1));
        assert_eq!(set.extras.get("sleep"), Some(&60));
        assert_eq!(set.extras.get(ANGLE), Some(&0));
        assert_eq!(s.buttons.unwrap(), DEFAULT_BUTTONS);
        assert_eq!(s.battery.unwrap().percent, Some(77));
        assert_eq!(s.limits.unwrap().rates_hz.unwrap(), vec![125, 250, 500, 1000, 2000, 4000]);
        assert_eq!(s.firmware.unwrap().model, "ATK A9 Plus NK");
        assert!(s.light.is_none(), "A9 Plus NK has no DPI light");
        // every frame went to the mouse behind the receiver, the device type to the receiver itself
        let sent = &d.sim.as_ref().unwrap().sent;
        assert!(sent.iter().all(|f| f[4] == if f[5] == GET_DEVICE_TYPE { 0 } else { 1 }));
    }

    #[test]
    fn hz_8000_is_shown_as_keep_and_never_written() {
        let mut snap = Snap { cfg: [0; CONFIG_LEN], dpi: Dpi::parse(&Sim::new().mem[1..71]), angle: None, scroll: None };
        snap.cfg[C_RATE] = RATE_8000;
        assert_eq!(shown(&B3395U, &snap).unwrap().rate_idx, KEEP);
        assert_eq!(max_hz(5), 4000); // dongle8K
        assert_eq!(max_hz(3), 4000); // wired8K
        assert_eq!(max_hz(4), 2000);
        assert_eq!(max_hz(6), 1000); // wired2K: the hub offers no more
    }

    #[test]
    fn applies_and_reads_back() {
        let (cx, shared) = ctx();
        let mut d = driver(&B3395U, 2, 4, false);
        d.read_all(&cx);
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        // drop stage 4, change stage 1, pick stage 3, 2000 Hz, LOD 2 mm, debounce 8, angle -10, sleep 5 min
        new.dpi_count = 3;
        new.dpi[0] = 500;
        new.dpi[3] = 0;
        new.active_stage = 3;
        new.rate_idx = 5;
        new.debounce_ms = 8;
        new.extras.insert("lod".into(), 2);
        new.extras.insert(ANGLE.into(), (-10i16) as u16);
        new.extras.insert("sleep".into(), 300);
        d.sim.as_mut().unwrap().sent.clear();
        d.apply_settings(&cx, new.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        let dpi_frames: Vec<_> = sim.sent.iter().filter(|f| f[5] == SET_DPI).collect();
        assert_eq!(dpi_frames.len(), 9, "8 stages with current off, then the current one");
        assert!(dpi_frames[..8].iter().all(|f| f[BASE + 9] == 0));
        assert_eq!((dpi_frames[8][BASE], dpi_frames[8][BASE + 9]), (2, 1));
        assert_eq!(&dpi_frames[3][BASE + 1..BASE + 5], &[0, 0, 0, 0], "stage 4 deleted as 0");
        // colour of stage 1 kept: b, g, r as read
        assert_eq!(&dpi_frames[0][BASE + 5..BASE + 8], &[0x10, 0x20, 0x30]);
        let got = shared.lock().unwrap().settings.clone().unwrap();
        assert!(matches(&new, &got, d.scroll), "{got:?}");
        // nothing to do: nothing sent
        d.sim.as_mut().unwrap().sent.clear();
        d.apply_settings(&cx, got).unwrap();
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|f| !matches!(f[5], SET_DPI | SET_RATE | SET_LOD)));
    }

    #[test]
    fn refuses_what_the_connection_or_mouse_lacks() {
        let (cx, shared) = ctx();
        let mut d = driver(&B3395U, 2, 4, true);
        d.read_all(&cx);
        d.max_hz = 1000;
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        new.rate_idx = 6;
        assert!(d.apply_settings(&cx, new).unwrap_err().contains("4000"));
        // A9 Pro Max 2.0 NK (2,1): no 0 ms debounce
        let mut d = driver(&B3395U, 2, 1, true);
        d.read_all(&cx);
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        new.debounce_ms = 0;
        assert!(d.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn scroll_follows_the_feature_bit() {
        let (cx, shared) = ctx();
        // no mouse yet (mock caps, supported list): the default caps offer the scroll direction
        let d = Bitmouse::new(&B3395U);
        assert!(d.caps().scroll_reverse && B3395U.caps.scroll_reverse);
        // a mouse without feature bit 2: caps without it, and a preset carrying it still applies the rest
        let mut d = driver(&B3395U, 2, 4, true);
        d.scroll = d.read_scroll_bit();
        assert!(!d.caps().scroll_reverse);
        d.read_all(&cx);
        assert!(!d.caps().scroll_reverse);
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        new.scroll_reversed = true;
        new.dpi[0] = 450;
        d.sim.as_mut().unwrap().sent.clear();
        d.apply_settings(&cx, new).unwrap();
        let sent = &d.sim.as_ref().unwrap().sent;
        assert!(sent.iter().all(|f| !(f[5] == SCROLL_REVERSE && f[BASE] == 1)), "no scroll write");
        let got = shared.lock().unwrap().settings.clone().unwrap();
        assert_eq!((got.dpi[0], got.scroll_reversed), (450, false));
        // with the bit: caps offer it and it is written and read back
        let mut d = driver(&B3950U, 2, 20, true);
        d.sim.as_mut().unwrap().scroll = true;
        d.scroll = d.read_scroll_bit();
        assert!(d.caps().scroll_reverse && d.caps().onboard.lighting.is_some());
        d.read_all(&cx);
        let mut new = shared.lock().unwrap().settings.clone().unwrap();
        new.scroll_reversed = true;
        d.apply_settings(&cx, new).unwrap();
        assert!(shared.lock().unwrap().settings.clone().unwrap().scroll_reversed);
        // light and scroll variants differ only in those two fields
        for g in GROUP_LIST {
            for c in [g.lit, g.flat, g.lit_flat] {
                assert_eq!(c.id, g.caps.id);
                assert_eq!(c.usb_ids, g.caps.usb_ids);
            }
            assert!(!g.flat.scroll_reverse && !g.lit_flat.scroll_reverse && g.lit.scroll_reverse);
        }
    }

    #[test]
    fn buttons_round_trip() {
        for slot in 0..6 {
            for a in ACTIONS {
                let e = encode_button(&a.code).unwrap();
                let rec = if e[0] == 1 { [1, 0, e[2], 0, 0] } else { [e[0], 0, 0, 0, 0] };
                assert_eq!(decode_button(slot, &rec), a.code, "{}", a.label);
            }
        }
        // a keyboard record is shown raw and never written
        let k = decode_button(1, &[3, 2, 0, 4, 0]);
        assert_eq!(k[0], RAW_BUTTON);
        assert!(encode_button(&k).is_err());
        let (cx, shared) = ctx();
        let mut d = driver(&B3950U, 1, 1, false); // ATK ZERO: no bottom button
        d.read_all(&cx);
        let mut b = shared.lock().unwrap().buttons.unwrap();
        b[3] = [0x20, 16, 0, 0];
        b[4] = [0, 0, 0, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(shared.lock().unwrap().buttons.unwrap(), b);
        b[5] = [0x20, 4, 0, 0];
        assert!(d.apply_buttons(&cx, b).is_err(), "bottom button of a mouse without one");
        let mut b = shared.lock().unwrap().buttons.unwrap();
        b[0] = [0x20, 2, 0, 0];
        assert!(d.apply_buttons(&cx, b).is_err(), "left click stays");
    }

    #[test]
    fn light_and_stage_colours() {
        let (cx, shared) = ctx();
        let mut d = driver(&B3950U, 2, 20, true); // A9 NB ULTRA has the light
        assert!(d.caps().onboard.lighting.is_some());
        d.read_all(&cx);
        let l = shared.lock().unwrap().light.clone().unwrap();
        assert_eq!((l.effect, l.brightness, l.speed), (Some(2), Some(2), Some(2)));
        assert_eq!(l.colors[0].as_deref(), Some("#302010"));
        let new = Light { colors: vec![None, Some("#00ff00".into())], effect: Some(1), brightness: Some(3), speed: None };
        d.apply_light(&cx, &new).unwrap();
        let l = shared.lock().unwrap().light.clone().unwrap();
        assert_eq!((l.effect, l.brightness, l.speed), (Some(1), Some(3), Some(2)));
        assert_eq!(l.colors[1].as_deref(), Some("#00ff00"));
        let d2 = driver(&B3950U, 2, 13, true); // A9 Plus NK 3950 Ultra: none
        assert!(d2.caps().onboard.lighting.is_none());
    }

    #[test]
    fn stage_count_is_the_leading_used_stages() {
        let mut b = Sim::new().mem[1..71].to_vec();
        assert_eq!(Dpi::parse(&b).count(), 4);
        b[2 + 8 * 6] = 0x40; // a stray value after a gap is not a stage
        b[2 + 8 * 6 + 2] = 0x40;
        assert_eq!(Dpi::parse(&b).count(), 4);
    }
}
