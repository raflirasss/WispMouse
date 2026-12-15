//! Razer mice (VID 1532) on Razer's classic 90-byte feature-report protocol, cable and HyperSpeed dongle.
//!
//! Evidence (docs/razer-protocol.md): the official Razer Synapse Web configurators (synapse.razer.com/products/<pid>/,
//! WebHID, read statically, never run). Their device class `rzDevice25` is the default every Razer mouse there uses:
//! - control collection: Generic Desktop / Mouse (usage page 1, usage 2) with a 91-byte feature report, ID 0
//! - request = `sendFeatureReport(0, frame)`, wait 5 ms, `receiveFeatureReport(0)`; busy replies are read again
//! - frame (90 bytes): `status 0, transaction id, 0, 0, 0, data size, class, id, args[80], crc, 0`;
//!   crc = XOR of bytes 2..=87; transaction id counts 0..=30 and wraps
//! - reply: same transaction id / class / id; status 2 = ok, 1 = busy, 5 = not supported, 0/3/4 = send again
//! - commands (size, class, id): firmware (2,00,81), device mode (2,00,84), high-speed polling (2,00,C0 / 2,00,40),
//!   DPI (7,04,85 / 7,04,05), battery (2,07,80), charging (2,07,84)
//!
//! Two models share this file:
//! - [`PROVEN`]: the six mice whose Synapse Web configurator was read (DeathAdder V4 Pro, Viper V4 Pro, Basilisk V4 Pro,
//!   DeathAdder V4 Pro Carbon Fiber, DeathAdder V4 HyperSpeed, Viper V4 HyperSpeed) and their cable/dongle PIDs.
//! - [`OTHER`]: every other Razer mouse, PIDs from openrazer (Linux) only. Detected only: nothing is sent to them, not
//!   even a firmware read (openrazer is a cross-check, not proof for a mouse).
//!
//! mod.rs registers `Razer::new(&PROVEN)` right after Logitech and `Razer::new(&OTHER)` as the very last driver.
//!
//! What we send to a proven mouse is limited by `allowed_for()`: those reads, the active DPI of profile 1 (X = Y, up to
//! the model's own max) and the high-speed polling rate 125..1000 Hz (never 8000 Hz). Never firmware/DFU, pairing,
//! device-mode changes, onboard profiles, macros, lighting or serial numbers. Writes need a fresh GET_MODE answer that
//! is not 3 (driver mode, which is how Synapse Web itself tells that the desktop app is using the mouse).

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{Caps, Connect, Ctx, DpiRange, Driver, Limits};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x1532;
pub const LEN: usize = 90;
/// Feature report length of the control collection, report ID byte included.
const FEATURE_LEN: u16 = LEN as u16 + 1;
const PAGE_DESKTOP: u16 = 0x01;
const USAGE_MOUSE: u16 = 0x02;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

/// Onboard profile 1: always there (Synapse's reset keeps only profile 1; openrazer's VARSTORE is 1 too).
const PROFILE: u8 = 1;
/// Battery id Synapse Web asks for (getBatteryLevel(0) / getChargingStatus(0)).
const BATTERY_ID: u8 = 0;
/// Device mode Synapse puts the mouse in while the desktop app drives it.
const DRIVER_MODE: u8 = 3;

/// Every "Synapse holds the mouse" message starts like this (read_all and apply_settings word the rest differently).
const HELD_PREFIX: &str = "Razer Synapse sedang memegang mouse ini (driver mode)";

const ST_BUSY: u8 = 1;
const ST_OK: u8 = 2;
const ST_NOT_SUPPORTED: u8 = 5;
/// Synapse Web's timing: 5 ms between write and read, 10 ms between reads, 10 reads; we resend at most 3 times.
const OUT_IN: Duration = Duration::from_millis(5);
const BETWEEN_IN: Duration = Duration::from_millis(10);
const RETRY_IN: usize = 10;
const RETRY_OUT: usize = 3;
/// A wired-only mouse has no battery reading, so the worker never calls refresh_model for it; read_battery re-reads
/// its DPI instead, at most this often (the worker's battery tick on a cable is 30 s).
const DPI_CHECK_EVERY: Duration = Duration::from_secs(25);
/// A cable without its control collection yet (caught while Windows was still adding it) is tried again after this,
/// not on every 4 s plug scan (each retry releases the dongle and reconnects).
const NO_PATH_RETRY: Duration = Duration::from_secs(45);

/// (data size, command class, command id), as Synapse Web declares them.
pub type Cmd = (u8, u8, u8);
pub const GET_FIRMWARE: Cmd = (2, 0x00, 0x81);
pub const GET_MODE: Cmd = (2, 0x00, 0x84);
pub const GET_RATE_HS: Cmd = (2, 0x00, 0xC0);
pub const SET_RATE_HS: Cmd = (2, 0x00, 0x40);
pub const GET_DPI: Cmd = (7, 0x04, 0x85);
pub const SET_DPI: Cmd = (7, 0x04, 0x05);
pub const GET_BATTERY: Cmd = (2, 0x07, 0x80);
pub const GET_CHARGING: Cmd = (2, 0x07, 0x84);

/// `Settings.rate_idx` = index + 1. The six proven mice all poll through the high-speed command (Synapse Web:
/// `highSpeedPollingRate: true`, `pollingRate: false`). Which of its rates each model offers was not recorded in the
/// analysis, so this stops at 1000 Hz, the rate every one of them has; 2000/4000 Hz wait for that list, 8000 Hz is out.
const RATES_HZ: [u16; 4] = [125, 250, 500, 1000];
/// High-speed wire codes per rate (Synapse `Mt`: 8000 Hz 1, 4000 2, 2000 4, 1000 8, 500 16, 250 32, 125 64).
const RATE_CODE_HS: [u8; 4] = [64, 32, 16, 8];
/// Largest DPI any Razer configurator accepts; each model is held to its own max on top of this.
const DPI_ANY_MAX: u16 = 50000;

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

/// The six Synapse Web models (configurators 190, 229, 226, 239, 45063, 45061) with their cable/dongle PIDs and the
/// max DPI of their DeviceInfo.
pub const PROVEN_MICE: [Mouse; 10] = [
    m(0x00BE, "DeathAdder V4 Pro", CABLE, 50000),
    m(0x00BF, "DeathAdder V4 Pro", DONGLE, 50000),
    m(0x00E2, "Basilisk V4 Pro", CABLE, 50000),
    m(0x00E3, "Basilisk V4 Pro", DONGLE, 50000),
    m(0x00E5, "Viper V4 Pro", CABLE, 50000),
    m(0x00E6, "Viper V4 Pro", DONGLE, 50000),
    m(0x00EF, "DeathAdder V4 Pro Carbon Fiber Edition", CABLE, 50000),
    m(0x00F0, "DeathAdder V4 Pro Carbon Fiber Edition", DONGLE, 50000),
    m(0xB005, "Viper V4 HyperSpeed", DONGLE, 33000),
    m(0xB007, "DeathAdder V4 HyperSpeed", DONGLE, 50000),
];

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

pub static CAPS: Caps = Caps {
    id: "razer",
    name: "Razer",
    models: &[
        "Razer DeathAdder V4 Pro",
        "Razer Viper V4 Pro",
        "Razer Basilisk V4 Pro",
        "Razer DeathAdder V4 Pro Carbon Fiber Edition",
        "Razer DeathAdder V4 HyperSpeed",
        "Razer Viper V4 HyperSpeed",
    ],
    verified: false,
    settings: true,
    dpi_min: 100,
    // the lowest model max (Viper V4 HyperSpeed); each model's own max is in State.firmware.max_dpi once read
    dpi_max: 33000,
    dpi_step: 50,
    rates_hz: &RATES_HZ,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    // one active DPI (profile 1)
    max_stages: 1,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    // Synapse is noticed through the device itself (driver mode), not by process name.
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &PROVEN_IDS,
};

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
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &OTHER_IDS,
};

/// One group of Razer mice: its caps, its PIDs, and whether any command may be sent to it.
pub struct Model {
    pub caps: &'static Caps,
    pub mice: &'static [Mouse],
    /// The official configurator of these mice was read; false = detected only, nothing is sent.
    pub proven: bool,
}

pub static PROVEN: Model = Model { caps: &CAPS, mice: &PROVEN_MICE, proven: true };
pub static OTHER: Model = Model { caps: &CAPS_OTHER, mice: &OTHER_MICE, proven: false };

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
    let n = args.len().min(cmd.0 as usize);
    f[8..8 + n].copy_from_slice(&args[..n]);
    f[88] = crc(&f);
    f
}

fn dpi_in_range(d: u16) -> bool {
    (100..=DPI_ANY_MAX).contains(&d)
}

/// Every frame this driver may send to a proven mouse (any model).
pub fn allowed(f: &[u8; LEN]) -> bool {
    let header = f[0] == 0 && f[1] <= 30 && f[2..5] == [0, 0, 0] && f[88] == crc(f) && f[89] == 0;
    if !header {
        return false;
    }
    let a = &f[8..88];
    let zero_from = |n: usize| a[n..].iter().all(|&b| b == 0);
    let word = |i: usize| u16::from_be_bytes([a[i], a[i + 1]]);
    let cmd = (f[5], f[6], f[7]);
    match cmd {
        GET_FIRMWARE | GET_MODE => zero_from(0),
        GET_RATE_HS | GET_DPI => a[0] == PROFILE && zero_from(1),
        GET_BATTERY | GET_CHARGING => a[0] == BATTERY_ID && zero_from(1),
        // profile 1, X = Y, Z 0
        SET_DPI => a[0] == PROFILE && dpi_in_range(word(1)) && word(3) == word(1) && zero_from(5),
        SET_RATE_HS => a[0] == PROFILE && RATE_CODE_HS.contains(&a[1]) && zero_from(2),
        _ => false,
    }
}

/// [`allowed`] for one model: a DPI write must also stay within that model's max. Checked right before each write.
pub fn allowed_for(f: &[u8; LEN], max_dpi: u16) -> bool {
    allowed(f) && ((f[5], f[6], f[7]) != SET_DPI || u16::from_be_bytes([f[9], f[10]]) <= max_dpi)
}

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

/// Get DPI reply `[profile, X hi, X lo, Y hi, Y lo, Z hi, Z lo]` -> (X, Y).
pub fn parse_dpi(d: &[u8]) -> Option<(u16, u16)> {
    (d.len() >= 5).then(|| (u16::from_be_bytes([d[1], d[2]]), u16::from_be_bytes([d[3], d[4]])))
}

/// Battery reply `[battery id, level 0..255]` (Synapse: level * 100 / 255; only 255 = no reading, 0 is a real 0 %)
/// and charging reply `[battery id, status]` (1 = charging, 4 = fast charging).
pub fn parse_battery(level: &[u8], charging: Option<&[u8]>) -> Battery {
    let raw = level.get(1).copied().unwrap_or(255);
    let percent = (raw != 255).then_some((raw as u16 * 100 / 255) as u8);
    let charging = charging.and_then(|c| c.get(1)).is_some_and(|s| matches!(s, 1 | 4));
    Battery { percent, charging }
}

/// High-speed wire code -> rate index (0 = not one of ours, e.g. 8000 / 4000 / 2000 Hz).
pub fn rate_idx(code: u8) -> u8 {
    RATE_CODE_HS.iter().position(|&c| c == code).map_or(0, |i| i as u8 + 1)
}

/// What the mouse holds, in the shared model: one active DPI, rate index (0 = unknown / not adjustable).
pub fn settings_of(dpi: u16, rate_idx: u8) -> Settings {
    let mut d = [0u16; 6];
    d[0] = dpi;
    Settings {
        rate_idx,
        dpi_count: 1,
        active_stage: 1,
        dpi: d,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: Default::default(),
    }
}

/// What one apply writes: `None` = leave that setting as the mouse has it.
#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub dpi: Option<u16>,
    pub rate_idx: Option<u8>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.dpi.is_none() && self.rate_idx.is_none()
    }
}

/// Decides what to write. `new` is a full target (window Apply, preset, undo, per-app profile, or the worker's
/// one-field change built on fresh_settings) and is written as given; `cur` is what the mouse said in this same apply.
/// A setting is written only when `new` differs from `cur`: a setting equal to `cur` is neither checked nor written
/// (so an 8000 Hz / unknown rate or an off-step DPI left by Synapse does not block changing the other one).
/// `rate_idx` 0 in `new` is `KEEP` (the window shows an unknown rate as 0): the rate is left as the mouse has it.
/// `rate_ok` = the rate read of this apply answered (a mouse without the high-speed polling command gets no rate write).
pub fn plan(c: &Caps, max_dpi: u16, new: &Settings, cur: &Settings, rate_ok: bool) -> Result<Plan, String> {
    if new.dpi_count != 1 || new.active_stage != 1 {
        return Err("mouse Razer diatur lewat 1 DPI aktif".into());
    }
    if new.scroll_reversed != cur.scroll_reversed {
        return Err("setting itu belum didukung untuk Razer".into());
    }
    // as check_settings: debounce and extras only as far as the caps have them (Razer: none)
    if new.debounce_ms > c.debounce_max && new.debounce_ms != cur.debounce_ms {
        return Err(format!("debounce maksimal {} ms", c.debounce_max));
    }
    for (k, v) in &new.extras {
        let Some(x) = c.extras.iter().find(|x| x.key == k) else { return Err(format!("setting {k} tidak dikenal")) };
        if !x.options.iter().any(|(w, _)| w == v) {
            return Err(format!("nilai {v} tidak valid untuk {}", x.label));
        }
    }
    let mut p = Plan::default();
    let d = new.dpi[0];
    if d != cur.dpi[0] {
        if d < c.dpi_min || d > max_dpi || d % c.dpi_step != 0 {
            return Err(format!("DPI stage 1 harus {}..{} kelipatan {}", c.dpi_min, max_dpi, c.dpi_step));
        }
        p.dpi = Some(d);
    }
    let r = new.rate_idx;
    if r != KEEP && r != cur.rate_idx {
        if !(1..=c.rates_hz.len() as u8).contains(&r) {
            return Err("polling rate tidak valid".into());
        }
        if !rate_ok {
            return Err("polling rate itu tidak didukung mouse ini".into());
        }
        p.rate_idx = Some(r);
    }
    Ok(p)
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
        _ => Some("DPI mouse ini belum bisa dibaca (perintah 04 85 tidak dijawab)".into()),
    }
}

// ---------------------------------------------------------------- I/O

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

/// State.limits of a proven mouse: its own DPI max (Synapse DeviceInfo) on the caps' min/step, the same values
/// `plan` accepts. Rates stay the caps' list (every proven model has 125..1000 Hz). None = model max not known.
pub fn limits_for(c: &Caps, m: &Mouse) -> Option<Limits> {
    (m.max_dpi > 0).then(|| Limits {
        rates_hz: None,
        dpi_ranges: Some(vec![DpiRange { min: c.dpi_min, max: m.max_dpi - m.max_dpi % c.dpi_step, step: c.dpi_step }]),
        debounce_opts: None,
    })
}

/// apply: writes only when GET_MODE answered in this apply and the mode is not driver mode.
fn mode_allows_write(mode: Result<u8, XErr>) -> Result<(), String> {
    match mode {
        Ok(DRIVER_MODE) => Err(format!("{HELD_PREFIX}: tutup Synapse dulu")),
        Ok(_) => Ok(()),
        Err(e) => Err(format!("{}; tidak ada yang ditulis", err_text(e, "baca device mode"))),
    }
}

/// apply: the rate read of this apply. Ok(Some) = answered, Ok(None) = the mouse has no high-speed polling command
/// (no rate write, DPI still allowed), Err = no answer: nothing is written at all.
fn rate_read(r: Result<u8, XErr>) -> Result<Option<u8>, String> {
    match r {
        Ok(i) => Ok(Some(i)),
        Err(XErr::NotSupported) => Ok(None),
        Err(e) => Err(format!("{}; tidak ada yang ditulis", err_text(e, "baca polling"))),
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

pub struct Razer {
    model: &'static Model,
    dev: Option<hid::Device>,
    /// The mouse in use (set while open; a detected-only mouse has no device).
    mouse: Option<&'static Mouse>,
    tid: u8,
    /// The mouse said battery commands are not supported (wired-only mouse).
    no_battery: bool,
    /// Cable PIDs connect() could not use: they do not count as "the cable came in" while we are on the dongle.
    failed: Vec<Failed>,
    /// Last DPI re-read of a wired-only mouse (see DPI_CHECK_EVERY).
    last_dpi_check: Option<Instant>,
}

impl Default for Razer {
    /// The proven model. mod.rs registers `Razer::new(&PROVEN)` right after Logitech and `Razer::new(&OTHER)` as the
    /// very last driver (detected-only, so it never hides a mouse another driver can set).
    fn default() -> Self {
        Razer::new(&PROVEN)
    }
}

impl Razer {
    pub fn new(model: &'static Model) -> Self {
        Razer { model, dev: None, mouse: None, tid: 0, no_battery: false, failed: Vec::new(), last_dpi_check: None }
    }

    fn next_tid(&mut self) -> u8 {
        if self.tid > 30 {
            self.tid = 0;
        }
        let t = self.tid;
        self.tid += 1;
        t
    }

    fn max_dpi(&self) -> u16 {
        match self.mouse {
            Some(m) if m.max_dpi > 0 => m.max_dpi,
            _ => self.model.caps.dpi_max,
        }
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
        // detected-only mice get nothing; proven ones only whitelisted frames within their own DPI max
        if !self.model.proven || !allowed_for(q, self.max_dpi()) {
            return Err(XErr::Refused);
        }
        let dev = self.dev.as_mut().ok_or_else(|| XErr::Io("tidak terhubung".into()))?;
        for _ in 0..RETRY_OUT {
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
                    // new command / failed / timeout / someone else's answer: send again
                    Reply::Status(_) | Reply::Other => break,
                }
            }
        }
        Err(XErr::NoReply)
    }

    fn read_firmware(&mut self, cx: &Ctx) -> Option<String> {
        let d = self.call(cx, GET_FIRMWARE, &[]).ok()?;
        (d.len() >= 2).then(|| format!("{}.{}", d[0], d[1]))
    }

    fn read_mode(&mut self, cx: &Ctx) -> Result<u8, XErr> {
        let d = self.call(cx, GET_MODE, &[])?;
        d.first().copied().ok_or(XErr::NoReply)
    }

    fn read_dpi(&mut self, cx: &Ctx) -> Result<u16, XErr> {
        let d = self.call(cx, GET_DPI, &[PROFILE])?;
        parse_dpi(&d).map(|(x, _)| x).ok_or(XErr::NoReply)
    }

    /// Current rate index (0 = not one of ours, e.g. 8000 Hz set by Synapse). Nothing is cached between applies:
    /// every apply decides from its own read.
    fn read_rate(&mut self, cx: &Ctx) -> Result<u8, XErr> {
        let d = self.call(cx, GET_RATE_HS, &[PROFILE])?;
        d.get(1).map(|&c| rate_idx(c)).ok_or(XErr::NoReply)
    }

    /// Read-back of the rate, skipped (unknown, 0) for a mouse without the high-speed polling command.
    fn read_rate_if(&mut self, cx: &Ctx, has_rate: bool) -> Result<u8, XErr> {
        if has_rate {
            self.read_rate(cx)
        } else {
            Ok(0)
        }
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

    /// The DPI button changes the DPI on the mouse (input events are not read yet): read it again. True = answered.
    fn refresh_dpi(&mut self, cx: &Ctx) -> bool {
        self.last_dpi_check = Some(Instant::now());
        let Ok(dpi) = self.read_dpi(cx) else { return false };
        if cx.state().settings.is_some_and(|s| s.dpi[0] != dpi) {
            cx.update_event(
                |s| {
                    if let Some(st) = s.settings.as_mut() {
                        st.dpi[0] = dpi;
                    }
                },
                Event::DpiButton(1),
            );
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

    /// Mouse read for a one-field change: DPI and rate (whitelisted reads only), put in State when the mouse differs.
    /// None when a read did not answer (the worker then uses State).
    fn read_fresh(&mut self, cx: &Ctx) -> Option<Settings> {
        self.last_dpi_check = Some(Instant::now());
        let dpi = self.read_dpi(cx).ok()?;
        // status 5 = no high-speed polling command: rate unknown (0), as read_all shows it
        let rate = rate_read(self.read_rate(cx)).ok()?.unwrap_or(0);
        let fresh = settings_of(dpi, rate);
        let old = cx.state().settings;
        if old.as_ref() != Some(&fresh) {
            let dpi_moved = old.is_some_and(|s| s.dpi[0] != dpi);
            let ev = if dpi_moved { Event::DpiButton(1) } else { Event::Changed };
            cx.update_event(|s| s.settings = Some(fresh.clone()), ev);
        }
        Some(fresh)
    }
}

impl Driver for Razer {
    fn caps(&self) -> &'static Caps {
        self.model.caps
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
            *self = Razer { dev: Some(dev), mouse: Some(m), failed, ..Razer::new(self.model) };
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

    fn is_open(&self) -> bool {
        self.mouse.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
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
        let dpi = self.read_dpi(cx);
        let asleep = matches!(dpi, Err(XErr::NoReply));
        // for the display: a rate that could not be read shows as unknown (0)
        let set = match dpi {
            Ok(d) => Some(settings_of(d, self.read_rate(cx).unwrap_or(0))),
            Err(_) => None,
        };
        let bat = if self.no_battery { None } else { self.battery(cx) };
        if !self.is_open() {
            return; // the device went away on the way (call() already said so in State)
        }
        let max_dpi = self.max_dpi();
        let ok = set.is_some();
        cx.update(|s| {
            s.firmware = Some(Firmware { name: model.clone(), receiver, mouse: fw.unwrap_or_default(), model, max_dpi });
            if bat.is_some() {
                s.battery = bat;
            }
            if set.is_some() {
                s.settings = set;
            }
            s.responding = ok || (s.responding && !asleep);
            s.error = read_error(held, ok, asleep, s.error.take());
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.model.proven || self.dev.is_none() {
            return None;
        }
        if self.no_battery {
            // wired-only mouse: no battery reading, so the worker never calls refresh_model; the DPI re-read happens
            // here (it is also the wake-up check), and a firmware read between re-reads
            let up = if due(self.last_dpi_check, Instant::now()) {
                self.refresh_dpi(cx)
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

    /// Battery tick: the DPI button changes the DPI on the mouse, so read it again (input events are not read yet).
    fn refresh_model(&mut self, cx: &Ctx) {
        if self.model.proven && self.dev.is_some() {
            self.refresh_dpi(cx);
        }
    }

    /// Proven mouse only: the DPI button changes the DPI on the mouse unheard, so a tray stage/polling change or the
    /// battery saver starts from a fresh read. The detected-only model sends nothing and returns None.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.model.proven || self.dev.is_none() {
            return Ok(None);
        }
        self.read_fresh(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    fn pump(&mut self, _cx: &Ctx) {}

    /// Active DPI of profile 1 (X = Y) and the polling rate, each only when `new` differs from the read of this same
    /// apply (never from an older State snapshot) and only after that read answered; then read back. Refused while
    /// Synapse holds the mouse or its mode is unknown.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        if !self.model.proven {
            return Err("Mouse Razer ini belum mendukung atur DPI/polling di Wispmouse (terdeteksi saja).".into());
        }
        let dpi = self.read_dpi(cx).map_err(|e| err_text(e, "baca DPI"))?;
        let rate = rate_read(self.read_rate(cx))?;
        let cur = settings_of(dpi, rate.unwrap_or(0));
        let p = plan(self.model.caps, self.max_dpi(), &new, &cur, rate.is_some())?;
        if p.is_empty() {
            // the mouse already has the target: show what it has
            cx.update(|s| {
                s.settings = Some(cur);
                s.responding = true;
                if !is_held_msg(s.error.as_deref()) {
                    s.error = None;
                }
            });
            return Ok(());
        }
        mode_allows_write(self.read_mode(cx))?;
        if let Some(d) = p.dpi {
            let [hi, lo] = d.to_be_bytes();
            self.call(cx, SET_DPI, &[PROFILE, hi, lo, hi, lo, 0, 0]).map_err(|e| err_text(e, "tulis DPI"))?;
        }
        if let Some(r) = p.rate_idx {
            let code = RATE_CODE_HS[r as usize - 1];
            self.call(cx, SET_RATE_HS, &[PROFILE, code]).map_err(|e| err_text(e, "tulis polling"))?;
        }
        let after_dpi = self.read_dpi(cx).map_err(|e| err_text(e, "read-back DPI"))?;
        let after_rate = match self.read_rate_if(cx, rate.is_some()) {
            Ok(r) => r,
            // a rate we did not write keeps the value read before the writes
            Err(_) if p.rate_idx.is_none() => cur.rate_idx,
            Err(e) => return Err(err_text(e, "read-back polling")),
        };
        let after = settings_of(after_dpi, after_rate);
        cx.update(|s| {
            s.settings = Some(after);
            s.responding = true;
            s.error = None;
        });
        if p.dpi.is_some_and(|d| d != after_dpi) || p.rate_idx.is_some_and(|r| r != after_rate) {
            return Err("read-back tidak cocok dengan yang ditulis".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    fn cx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_: &crate::device::State, _: Event| {}) }
    }

    /// First 10 bytes + crc of frames built the way Synapse Web's rzDevice25 builds them (`_createDataSend`:
    /// header, args up to the data size, crc = XOR of bytes 2..=87 at byte 88); openrazer's frames are identical
    /// apart from the transaction id (which the crc does not cover).
    #[test]
    fn frames_match_synapse() {
        let cases: [(Cmd, &[u8], &str, u8); 8] = [
            (GET_FIRMWARE, &[], "00 00 00 00 00 02 00 81 00 00", 0x83),
            (GET_MODE, &[], "00 00 00 00 00 02 00 84 00 00", 0x86),
            (GET_RATE_HS, &[1], "00 00 00 00 00 02 00 C0 01 00", 0xC3),
            (SET_RATE_HS, &[1, 8], "00 00 00 00 00 02 00 40 01 08", 0x4B),
            (GET_DPI, &[1], "00 00 00 00 00 07 04 85 01 00", 0x87),
            (SET_DPI, &[1, 0x06, 0x40, 0x06, 0x40, 0, 0], "00 00 00 00 00 07 04 05 01 06", 0x07),
            (GET_BATTERY, &[0], "00 00 00 00 00 02 07 80 00 00", 0x85),
            (GET_CHARGING, &[0], "00 00 00 00 00 02 07 84 00 00", 0x81),
        ];
        for (cmd, args, head, ck) in cases {
            let f = frame(0, cmd, args);
            assert_eq!(f[..10].to_vec(), hex(head), "{cmd:?}");
            assert_eq!((f[88], f[89]), (ck, 0), "{cmd:?}");
            assert!(allowed(&f), "{cmd:?}");
        }
        // SET_DPI 1600: profile, X hi/lo, Y hi/lo, Z 0 0
        assert_eq!(frame(5, SET_DPI, &[1, 0x06, 0x40, 0x06, 0x40, 0, 0])[8..16], [1, 6, 0x40, 6, 0x40, 0, 0, 0]);
        // args beyond the data size are not copied (Synapse copies at most `size` bytes)
        assert_eq!(frame(0, GET_FIRMWARE, &[9, 9, 9])[8..11], [9, 9, 0]);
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
        // reads with other profiles / battery ids, stray bytes, wrong crc, high transaction ids: never
        assert!(!allowed(&frame(0, GET_DPI, &[0])));
        assert!(!allowed(&frame(0, GET_BATTERY, &[1])));
        let mut f = frame(0, GET_FIRMWARE, &[]);
        f[20] = 1;
        assert!(!allowed(&f));
        f[88] = crc(&f);
        assert!(!allowed(&f));
        let mut f = frame(0, GET_FIRMWARE, &[]);
        f[88] ^= 1;
        assert!(!allowed(&f));
        assert!(!allowed(&frame(31, GET_FIRMWARE, &[])));
        // DPI: X = Y, 100..=50000, profile 1
        assert!(allowed(&frame(1, SET_DPI, &[1, 0xC3, 0x50, 0xC3, 0x50, 0, 0]))); // 50000
        assert!(!allowed(&frame(1, SET_DPI, &[1, 0xC3, 0x51, 0xC3, 0x51, 0, 0])));
        assert!(!allowed(&frame(1, SET_DPI, &[1, 0, 50, 0, 50, 0, 0])));
        assert!(!allowed(&frame(1, SET_DPI, &[1, 6, 0x40, 3, 0x20, 0, 0])));
        assert!(!allowed(&frame(1, SET_DPI, &[2, 6, 0x40, 6, 0x40, 0, 0])));
        assert!(!allowed(&frame(1, SET_DPI, &[1, 6, 0x40, 6, 0x40, 0, 1])));
        // per model: the Viper V4 HyperSpeed stops at 33000
        let dpi = |d: u16| frame(1, SET_DPI, &[1, (d >> 8) as u8, d as u8, (d >> 8) as u8, d as u8, 0, 0]);
        assert!(allowed_for(&dpi(33000), 33000) && !allowed_for(&dpi(33050), 33000) && allowed_for(&dpi(33050), 50000));
        assert!(allowed_for(&frame(1, GET_DPI, &[1]), 100));
        // polling: high-speed 125..1000 only; never 8000 (code 1), nor 4000 / 2000 (not listed per model)
        for c in [8, 16, 32, 64] {
            assert!(allowed(&frame(1, SET_RATE_HS, &[1, c])));
        }
        for c in [0, 1, 2, 4, 3, 128] {
            assert!(!allowed(&frame(1, SET_RATE_HS, &[1, c])), "{c}");
        }
        assert!(!allowed(&frame(1, SET_RATE_HS, &[0, 8])));
        // classic polling is not used by Synapse Web for these mice: refused
        assert!(!allowed(&frame(1, (1, 0x00, 0x85), &[])));
        assert!(!allowed(&frame(1, (1, 0x00, 0x05), &[1])));
        // everything else: device mode set (00 04), serial (00 02), reset, profiles, lighting
        for cmd in [(2, 0x00, 0x04), (22, 0x00, 0x02), (1, 0x00, 0x0B), (80, 0x04, 0x06), (3, 0x0F, 0x02)] {
            assert!(!allowed(&frame(1, cmd, &[3, 0])), "{cmd:?}");
        }
    }

    #[test]
    fn replies() {
        let q = frame(7, GET_DPI, &[1]);
        // status 2, same tid / class / id, data size 7: [profile, X, Y, Z]
        let mut r = vec![0u8; LEN + 1];
        r[1..9].copy_from_slice(&[2, 7, 0, 0, 0, 7, 4, 0x85]);
        r[9..16].copy_from_slice(&[1, 0x06, 0x40, 0x03, 0x20, 0, 0]);
        let Reply::Ok(d) = parse_reply(&q, &r) else { panic!() };
        assert_eq!(parse_dpi(&d), Some((1600, 800)));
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
        assert_eq!(parse_battery(&[0, 128], Some(&[0, 1])), Battery { percent: Some(50), charging: true });
        assert_eq!(parse_battery(&[0, 255], Some(&[0, 0])), Battery { percent: None, charging: false });
        assert_eq!(parse_battery(&[0, 254], Some(&[0, 5])), Battery { percent: Some(99), charging: false });
        assert_eq!(parse_battery(&[0, 200], None), Battery { percent: Some(78), charging: false });
        assert!(parse_battery(&[0, 10], Some(&[0, 4])).charging);
        // an empty battery is 0 %, not "no reading"
        assert_eq!(parse_battery(&[0, 0], None).percent, Some(0));
        assert_eq!(parse_battery(&[0, 2], None).percent, Some(0));
        assert_eq!(parse_battery(&[0], None).percent, None);
        // rate codes
        assert_eq!(rate_idx(8), 4); // 1000 Hz
        assert_eq!(rate_idx(64), 1); // 125 Hz
        assert_eq!(rate_idx(2), 0); // 4000 Hz: not offered, shown as unknown
        assert_eq!(rate_idx(1), 0); // 8000 Hz
        assert_eq!(rate_idx(0), 0);
    }

    #[test]
    fn apply_needs_its_own_rate_and_mode_reads() {
        // a rate read without an answer refuses the whole apply (even a DPI-only change); "not supported" only
        // rules out a rate write
        assert!(rate_read(Err(XErr::NoReply)).is_err());
        assert!(rate_read(Err(XErr::Io("x".into()))).is_err());
        assert!(rate_read(Err(XErr::Refused)).is_err());
        assert_eq!(rate_read(Err(XErr::NotSupported)), Ok(None));
        assert_eq!(rate_read(Ok(4)), Ok(Some(4)));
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
        assert!(read_error(Some(false), false, false, None).is_some_and(|e| e.contains("04 85")));
    }

    /// A mouse that does not answer at all reads as asleep, not as "04 85 not answered"; a held message still wins.
    #[test]
    fn no_answer_reads_as_asleep() {
        assert_eq!(read_error(None, false, true, None).as_deref(), Some(ASLEEP_MSG));
        assert_eq!(read_error(Some(false), false, true, None).as_deref(), Some(ASLEEP_MSG));
        let held = read_error(Some(true), false, true, None);
        assert!(is_held_msg(held.as_deref()));
        assert_eq!(read_error(None, false, true, held.clone()), held);
        // answered but refused / unparsable: the old wording
        assert!(read_error(Some(false), false, false, None).is_some_and(|e| e.contains("04 85")));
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
    fn connect_failure_says_why() {
        assert_eq!(connect_note(None, true), (false, Some(NO_PATH_MSG.to_string())));
        assert!(NO_PATH_MSG.contains("91 byte"));
        let (failed, note) = connect_note(Some("akses ditolak".into()), true);
        assert!(failed && note.is_some_and(|n| n.contains("akses ditolak")));
        // nothing of ours plugged in at all is never reached with neither set; no note then
        assert_eq!(connect_note(None, false), (false, None));
    }

    fn st(dpi: u16, rate: u8) -> Settings {
        settings_of(dpi, rate)
    }

    #[test]
    fn plan_checks_only_what_changed() {
        let c = &CAPS;
        // unknown rate (8000 Hz from Synapse, 4000 Hz, ...) does not block a DPI change, and is not written
        let p = plan(c, 50000, &st(1600, 0), &st(800, 0), true).unwrap();
        assert_eq!(p, Plan { dpi: Some(1600), rate_idx: None });
        // an off-step DPI left by Synapse does not block a rate change, and is not written
        let p = plan(c, 50000, &st(1234, 4), &st(1234, 2), true).unwrap();
        assert_eq!(p, Plan { dpi: None, rate_idx: Some(4) });
        // a changed DPI is still checked: step, range, the model's own max
        assert!(plan(c, 50000, &st(1234, 4), &st(800, 4), true).is_err());
        assert!(plan(c, 50000, &st(50, 4), &st(800, 4), true).is_err());
        assert!(plan(c, 33000, &st(33050, 4), &st(800, 4), true).is_err());
        assert!(plan(c, 50000, &st(33050, 4), &st(800, 4), true).is_ok());
        // a changed rate: index range, and only when the rate read answered
        assert!(plan(c, 50000, &st(800, 5), &st(800, 4), true).is_err());
        // rate 0 = KEEP: a DPI-only change from a window / preset that shows the rate as unknown is not refused
        assert_eq!(plan(c, 50000, &st(800, 0), &st(800, 4), true), Ok(Plan::default()));
        assert_eq!(plan(c, 50000, &st(1600, KEEP), &st(800, 4), true), Ok(Plan { dpi: Some(1600), rate_idx: None }));
        assert_eq!(plan(c, 50000, &st(1600, KEEP), &st(800, 0), false), Ok(Plan { dpi: Some(1600), rate_idx: None }));
        assert!(plan(c, 50000, &st(800, 2), &st(800, 0), false).is_err());
        assert_eq!(plan(c, 50000, &st(1600, 0), &st(800, 0), false).unwrap().dpi, Some(1600));
        // stages, scroll, debounce, extras: refused as before
        let mut n = st(800, 4);
        n.dpi_count = 2;
        assert!(plan(c, 50000, &n, &st(800, 4), true).is_err());
        let mut n = st(800, 4);
        n.scroll_reversed = true;
        assert!(plan(c, 50000, &n, &st(800, 4), true).is_err());
        let mut n = st(800, 4);
        n.debounce_ms = 4;
        assert!(plan(c, 50000, &n, &st(800, 4), true).is_err());
        let mut n = st(800, 4);
        n.extras.insert("lod".into(), 1);
        assert!(plan(c, 50000, &n, &st(800, 4), true).is_err());
        // what the mouse already has: nothing to write
        assert_eq!(plan(c, 50000, &st(800, 4), &st(800, 4), true), Ok(Plan::default()));
        assert_eq!(plan(c, 50000, &st(1600, 3), &st(800, 4), true), Ok(Plan { dpi: Some(1600), rate_idx: Some(3) }));
    }

    #[test]
    fn plan_writes_a_full_target_as_given() {
        let c = &CAPS;
        // preset / undo / profile restore / reset: the target's DPI is written even when only it differs from the
        // mouse, whatever State said before (a DPI button press or a background refresh does not hide it)
        assert_eq!(plan(c, 50000, &st(800, 4), &st(1600, 4), true).unwrap(), Plan { dpi: Some(800), rate_idx: None });
        assert_eq!(plan(c, 50000, &st(800, 2), &st(1600, 4), true).unwrap(), Plan { dpi: Some(800), rate_idx: Some(2) });
        // tray polling change built on a fresh read (DPI 1600 from the DPI button): the DPI is left alone
        assert_eq!(plan(c, 50000, &st(1600, 2), &st(1600, 4), true).unwrap(), Plan { dpi: None, rate_idx: Some(2) });
        // the target is what the mouse has: nothing to write
        assert!(plan(c, 50000, &st(1600, 4), &st(1600, 4), true).unwrap().is_empty());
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
        assert!(r.apply_settings(&cx, st(800, 4)).is_err());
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
        // the DPI read fails (no device), so nothing else is sent and the apply fails
        assert!(r.apply_settings(&cx, st(1600, 4)).is_err());
        assert!(!r.is_open());
    }

    #[test]
    fn pid_tables() {
        let mut pids: Vec<u16> = PROVEN_MICE.iter().chain(OTHER_MICE.iter()).map(|m| m.pid).collect();
        let n = pids.len();
        pids.sort();
        pids.dedup();
        assert_eq!(pids.len(), n, "duplicate PID (or one in both models)");
        assert_eq!(n, 125);
        // Synapse Web: DeathAdder V4 Pro 190 / dongle 191, Viper V4 Pro 229 / 230, Basilisk V4 Pro 226 / 227,
        // DeathAdder V4 Pro Carbon Fiber 239 / 240, Viper V4 HyperSpeed 45061, DeathAdder V4 HyperSpeed 45063
        let proven = [(190, false), (191, true), (229, false), (230, true), (226, false), (227, true), (239, false), (240, true), (45061, true), (45063, true)];
        assert_eq!(PROVEN_MICE.len(), proven.len());
        for (pid, dongle) in proven {
            let m = PROVEN_MICE.iter().find(|m| m.pid == pid).unwrap();
            assert_eq!(m.dongle, dongle, "{pid}");
            assert!(m.max_dpi > 0 && m.max_dpi <= DPI_ANY_MAX, "{pid}");
        }
        assert_eq!(PROVEN_MICE.iter().find(|m| m.pid == 0xB005).map(|m| m.max_dpi), Some(33000));
        assert!(OTHER_MICE.iter().all(|m| m.max_dpi == 0));
        // usb_ids: exactly each model's own PIDs, no overlap, no HyperPolling dongle
        for (caps, mice) in [(&CAPS, &PROVEN_MICE[..]), (&CAPS_OTHER, &OTHER_MICE[..])] {
            let ids: Vec<(u16, u16)> = mice.iter().map(|m| (VID, m.pid)).collect();
            assert_eq!(caps.usb_ids, &ids[..], "{}", caps.id);
        }
        assert!(!CAPS.usb_ids.iter().any(|id| CAPS_OTHER.usb_ids.contains(id)));
        assert!(pids.iter().all(|&p| p != 0x00B3 && p != 0x0095));
        assert!(CAPS.usb_ids.contains(&(0x1532, 0x00BF)) && CAPS_OTHER.usb_ids.contains(&(0x1532, 0x007C)));
        assert!(!CAPS.rates_hz.contains(&8000) && *CAPS.rates_hz.last().unwrap() == 1000);
        assert_eq!(CAPS.rates_hz.len(), RATE_CODE_HS.len());
        assert!(std::ptr::eq(PROVEN.caps, &CAPS) && std::ptr::eq(OTHER.caps, &CAPS_OTHER) && PROVEN.proven && !OTHER.proven);
    }

    /// Per-model limits hold exactly the DPI values plan() takes for that model.
    #[test]
    fn model_limits_match_plan() {
        for m in &PROVEN_MICE {
            let l = limits_for(&CAPS, m).expect("proven mice have a max");
            assert_eq!(l.rates_hz, None);
            let r = l.dpi_ranges.unwrap();
            assert_eq!(r.len(), 1);
            let cur = settings_of(800, 4);
            for v in (0..=DPI_ANY_MAX + 100).step_by(10) {
                let new = settings_of(v, 4);
                let ok = v == 800 || plan(&CAPS, m.max_dpi, &new, &cur, true).is_ok();
                assert_eq!(r[0].contains(v), ok, "{} dpi {v}", m.name);
            }
            assert!(r[0].contains(m.max_dpi) && !r[0].contains(m.max_dpi + 50) && !r[0].contains(50));
        }
        assert!(OTHER_MICE.iter().all(|m| limits_for(&CAPS_OTHER, m).is_none()));
        assert_eq!((CAPS.max_stages, CAPS_OTHER.max_stages), (1, 0));
    }
}
