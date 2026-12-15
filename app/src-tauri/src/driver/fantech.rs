//! Fantech mice on the Compx chip (VID 0x3554), the ones the official Fantech "Mouse Drive Beta" software drives:
//! Aria II, Aria II Pro, Helios II, Helios II Pro (S), Teevolution Helios II Pro (PAW3395), Aria E, Blake S,
//! Kanata S (PAW3311), Blake Wireless and Crypto WGC3 (PAW3325). One `Group` per sensor class, like
//! `compx_brands`; the exact mouse is found from its CID/MID, like the official app does.
//!
//! Noir M1 Nex (PAW3311) and Noir M1 Lite (PAW3325) ship the same "Mouse Drive Beta" 1.0.0.4 app on the same
//! 3554:F500 / F501 ids (docs/noir-protocol.md, Noir's own Config.ini: Interfaceid 1, Deviceid 5, CID 22, MID 2 / 1,
//! same `driver_sensor.h` tables). They get their own groups (`noir-m1nex`, `noir-m1lite`) so the window shows them as
//! Noir; a group claims a mouse only on an exact CID/MID match of its own brand and sensor. Noir's own packages were
//! disassembled (docs/noir-protocol.md): the M1 Nex app ships HIDUsb "V11" (2024-01-04), the M1 Lite app "V10"
//! (2023-08-10), other builds than Fantech's V11 but with the same transport and frames: path needle
//! `vid_%ls&pid_%ls&mi_%02d&col%02d` with Config.ini Interfaceid 1 / Deviceid 5, one path for read and write,
//! 17-byte report ID 8 by WriteFile / ReadFile, ck = 0x55 - sum, the same online / battery / CheckPsd / read / write
//! frames and flash layout, CID parsed as decimal (22). Not tested on a real Noir mouse yet (`verified: false`).
//!
//! Proven from the official installers on fantechworld.com/pages/download-mice (static analysis only, see
//! docs/fantech-protocol.md): the .NET app "Mouse Drive Beta" 1.0.0.4 and its native HIDUsb.dll ("HIDUsbTest - V11").
//! - device: VID 0x3554, the HID path the app opens has `mi_01&col05`; 17-byte output/input report ID 8, sent with
//!   WriteFile / read with ReadFile: `08 cmd 00 addrHi addrLo len data[10] ck`, ck = 0x55 - sum(bytes 0..15).
//!   A reply is taken when its checksum is right and its cmd equals the request's (HIDUsb 0x1000A0C0).
//! - online `08 03` ([6] != 0), battery `08 04` ([6] level, [7] charging), CID/MID with the CheckPsd frame
//!   `08 01 00 00 00 08 r r r r` (= `inno::req_check_psd`), CID = [10], MID = [11].
//! - settings image 0..0xC0 read in 10-byte chunks (`08 08`); the app writes every changed field as its own frame
//!   (`08 07`, CS_ProtocolDataUpdate 0x10006D40): a [v, 0x55-v] pair (2 bytes) or a DPI record [x, y, flags, check]
//!   (4 bytes at 0x0C + 4n).
//! - DPI encoding: PAW3395 linear (code = dpi/50 - 1, above 26000 dpi/100 - 1 with flags 0x11, high code bits in
//!   flags); PAW3311 / PAW3325 from the official `driver_sensor.h` tables (`SENSOR_3311_DPI_*`, `SENSOR_3325_DPI_*`).
//!   Noir M1 Nex / M1 Lite also have Config.ini's upper DPIRange (10100..12000 by 100 flag 0x22, 5200..10000 by
//!   200 flag 0x11): Noir's DPIControl.ValueToDPI stores the table code of dpi / 2 with that flag (`DpiExt`).
//!
//! Wispmouse writes only polling (125..1000 Hz), active stage and DPI records, each as the official app's frame, and
//! only after two reads of the image in the same apply agree. Never pairing, factory reset (0x09), VID/PID or
//! descriptor writes (0x0B/0x0C), update mode (0x0D), config switch (0x0F), MTK mode (0x11), long range (0x16),
//! LEDs, buttons, macros, or a polling above 1000 Hz. The Aria E dongle (3554:F5D5) is the Press Play Spirit Pro
//! dongle PID (compx.rs) and is not claimed here.

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::compx_brands::{self, req_battery, req_online, req_read, req_write, LEN, RID};
use super::inno::req_check_psd;
use super::{check_settings, Caps, Connect, Ctx, DpiRange, Driver, Limits};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

const VID: u16 = 0x3554;
/// The official app's device needle: `vid_%ls&pid_%ls&mi_%02d&col%02d` with interface 1, collection 5.
const MI: &str = "mi_01";
const COL: &str = "&col05";

const CHECK_PSD: u8 = 0x01;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Unsolicited status event (UsbCommandID StatusChanged).
const STATUS: u8 = 0x0A;
const CHUNK: usize = 10;
/// The image the official app reads (ReadAllFlashData: 0..0xC0).
const IMAGE: usize = 0xC0;
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
const FRESH_TTL: Duration = Duration::from_secs(2);
const RESYNC_EVERY: Duration = Duration::from_secs(10);

// flash addresses (CS_ProtocolDataParser)
const A_RATE: usize = 0;
const A_COUNT: usize = 2; // number of stages, never written
const A_STAGE: usize = 4;
const A_DPI: usize = 0x0C;
const SLOTS: usize = 8;
const SHOWN: usize = 6;
/// Shown for a value Wispmouse cannot show (polling above 1000 Hz, stage 7/8, DPI outside the proven encoding);
/// in a request it means "keep what the mouse has".
const KEEP: u8 = 0;
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const OTHER_MOUSE: &str = "mouse lain terhubung lewat receiver ini, dikenali ulang";

/// DPI encoding of the sensor (Config.ini `Type`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sensor {
    /// PAW3395: linear, 50 steps up to 26000, 100 steps with flags 0x11 above.
    P3395,
    /// PAW3311: `SENSOR_3311_DPI_*` table, 50..10000 by 50.
    P3311,
    /// PAW3325: `SENSOR_3325_DPI_*` table, 200..5000 by 100.
    P3325,
}

/// `driver_sensor.h` SENSOR_3311_DPI_50 .. SENSOR_3311_DPI_10000 (same in every Fantech Compx installer).
const T3311: [u8; 200] = [
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0E, 0x0F, 0x10, 0x11, 0x12,
    0x13, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F, 0x20, 0x22, 0x23, 0x24, 0x25,
    0x26, 0x27, 0x29, 0x2A, 0x2B, 0x2C, 0x2D, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x36, 0x37, 0x38,
    0x39, 0x3A, 0x3B, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x4A, 0x4B,
    0x4C, 0x4D, 0x4E, 0x4F, 0x51, 0x52, 0x53, 0x54, 0x55, 0x57, 0x58, 0x59, 0x5A, 0x5B, 0x5C, 0x5E,
    0x5F, 0x60, 0x61, 0x62, 0x63, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6B, 0x6C, 0x6D, 0x6E, 0x6F, 0x70,
    0x72, 0x73, 0x74, 0x75, 0x76, 0x77, 0x79, 0x7A, 0x7B, 0x7C, 0x7D, 0x7F, 0x80, 0x81, 0x82, 0x83,
    0x84, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x8B, 0x8D, 0x8E, 0x8F, 0x90, 0x91, 0x93, 0x94, 0x95, 0x96,
    0x97, 0x98, 0x9A, 0x9B, 0x9C, 0x9D, 0x9E, 0x9F, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0xA7, 0xA8, 0xA9,
    0xAA, 0xAB, 0xAC, 0xAE, 0xAF, 0xB0, 0xB1, 0xB2, 0xB3, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBB, 0xBC,
    0xBD, 0xBE, 0xBF, 0xC0, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC9, 0xCA, 0xCB, 0xCC, 0xCD, 0xCF,
    0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xDB, 0xDD, 0xDE, 0xDF, 0xE0, 0xE1,
    0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xEA, 0xEB,
];
/// `driver_sensor.h` SENSOR_3325_DPI_200 .. SENSOR_3325_DPI_5000.
const T3325: [u8; 49] = [
    0x04, 0x06, 0x08, 0x0B, 0x0D, 0x0F, 0x12, 0x14, 0x16, 0x19, 0x1B, 0x1D, 0x20, 0x22, 0x24, 0x27,
    0x29, 0x2B, 0x2E, 0x30, 0x32, 0x34, 0x37, 0x39, 0x3B, 0x3E, 0x40, 0x42, 0x45, 0x47, 0x49, 0x4C,
    0x4E, 0x50, 0x53, 0x55, 0x57, 0x5A, 0x5C, 0x5E, 0x61, 0x63, 0x65, 0x68, 0x6A, 0x6C, 0x6F, 0x71,
    0x73,
];

fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

impl Sensor {
    /// (table, first DPI, step) of a table-encoded sensor.
    fn table(self) -> Option<(&'static [u8], u16, u16)> {
        match self {
            Sensor::P3395 => None,
            Sensor::P3311 => Some((&T3311, 50, 50)),
            Sensor::P3325 => Some((&T3325, 200, 100)),
        }
    }

    /// DPI record [x, y, flags, check] the official app builds (x = y), or None for a DPI it cannot encode.
    pub fn encode_dpi(self, dpi: u16) -> Option<[u8; 4]> {
        let (code, flags) = match self.table() {
            Some((t, first, step)) => {
                if dpi < first || (dpi - first) % step != 0 {
                    return None;
                }
                (*t.get(((dpi - first) / step) as usize)? as u16, 0u8)
            }
            None => {
                let (code, flags) = match dpi {
                    50..=26000 if dpi % 50 == 0 => (dpi / 50 - 1, 0u8),
                    26100..=32000 if dpi % 100 == 0 => (dpi / 100 - 1, 0x11),
                    _ => return None,
                };
                let hi = (code >> 8) as u8;
                (code & 0xFF, flags | hi << 2 | hi << 6)
            }
        };
        let x = code as u8;
        Some([x, x, flags, check(&[x, x, flags])])
    }

    /// DPI of a stored record, only when the official encoder gives back exactly these 4 bytes.
    pub fn decode_dpi(self, r: &[u8]) -> Option<u16> {
        let dpi = match self.table() {
            Some((t, first, step)) => first + step * t.iter().position(|&c| c == r[0])? as u16,
            None => {
                let code = r[0] as u32 | ((r[2] as u32 >> 2) & 3) << 8;
                let mult = if r[2] & 1 != 0 { 2 } else { 1 };
                u16::try_from((code + 1) * 50 * mult).ok()?
            }
        };
        (self.encode_dpi(dpi)? == r[..4]).then_some(dpi)
    }
}

/// Whose Config.ini a mouse comes from (`Company`): the group of the same brand and sensor claims it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brand {
    Fantech,
    /// Noir (noirgear.com), the same app and ids; one group per model.
    Noir,
}

/// One mouse of the official Config.ini files.
#[derive(Debug, PartialEq)]
pub struct Mouse {
    pub cid: u8,
    pub mid: u8,
    pub name: &'static str,
    pub brand: Brand,
    pub sensor: Sensor,
    /// Highest DPI the proven encoding reaches (26000 = flag 0x00 models, 32000 = DPIex 0x11 models; the Fantech
    /// PAW3311 / PAW3325 models stop at the tables' 10000 / 5000, the Noir ones go on with their `DpiExt`).
    pub max_dpi: u16,
}

/// Upper DPIRange of a table sensor (Config.ini `DPIRange` second triple and flag), as the official Noir app
/// encodes it (DPIControl.ValueToDPI): above the table, the record holds the table code of dpi / 2 with `flag` as
/// its third byte, `[code, code, flag, 0x55 - sum]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DpiExt {
    pub min: u16,
    pub max: u16,
    pub step: u16,
    pub flag: u8,
}

/// Noir M1 Nex: `DPIRange 50,10000,50,10100,12000,100,0x22`.
const EXT_M1NEX: DpiExt = DpiExt { min: 10100, max: 12000, step: 100, flag: 0x22 };
/// Noir M1 Lite: `DPIRange 200,5000,100,5200,10000,200,0x11`.
const EXT_M1LITE: DpiExt = DpiExt { min: 5200, max: 10000, step: 200, flag: 0x11 };

pub struct Group {
    pub caps: &'static Caps,
    brand: Brand,
    sensor: Sensor,
    receivers: &'static [(u16, u16)],
    /// The models' upper DPIRange (Noir only; the Fantech groups write the tables only).
    ext: Option<DpiExt>,
}

const fn fantech(cid: u8, mid: u8, name: &'static str, sensor: Sensor, max_dpi: u16) -> Mouse {
    Mouse { cid, mid, name, brand: Brand::Fantech, sensor, max_dpi }
}

/// Config.ini `Company`/`DriveName`, CID, MID, sensor `Type`, DPIRange of every Compx package of the
/// "Mouse Drive Beta" app (Fantech, Noir).
pub static MICE: &[Mouse] = &[
    fantech(13, 1, "Fantech Helios II Pro", Sensor::P3395, 32000),
    fantech(13, 4, "Fantech Helios II", Sensor::P3395, 32000),
    fantech(13, 5, "Fantech Helios II Pro S", Sensor::P3395, 32000),
    fantech(13, 8, "Fantech Aria II Pro", Sensor::P3395, 26000),
    fantech(13, 9, "Fantech Aria II", Sensor::P3395, 26000),
    fantech(14, 1, "Fantech Teevolution Helios II Pro", Sensor::P3395, 32000),
    fantech(13, 6, "Fantech Blake S", Sensor::P3311, 10000),
    fantech(13, 7, "Fantech Kanata S", Sensor::P3311, 10000),
    fantech(13, 10, "Fantech Aria E", Sensor::P3311, 10000),
    fantech(13, 2, "Fantech Blake Wireless", Sensor::P3325, 5000),
    fantech(13, 3, "Fantech Crypto Wireless", Sensor::P3325, 5000),
    // Noir Config.ini: DriveName "Noir M1 Nex" / "Noir M1 Lite", CID 22 (decimal, as Fantech's 13), sensor 3311 /
    // 3325. Their second DPIRange (10100..12000 flag 0x22, 5200..10000 flag 0x11) is `EXT_M1NEX` / `EXT_M1LITE`.
    Mouse { cid: 22, mid: 2, name: "Noir M1 Nex", brand: Brand::Noir, sensor: Sensor::P3311, max_dpi: 12000 },
    Mouse { cid: 22, mid: 1, name: "Noir M1 Lite", brand: Brand::Noir, sensor: Sensor::P3325, max_dpi: 10000 },
];

const RANGES_3395: &[DpiRange] = &[DpiRange { min: 50, max: 26000, step: 50 }, DpiRange { min: 26100, max: 32000, step: 100 }];
const RANGES_M1NEX: &[DpiRange] = &[
    DpiRange { min: 50, max: 10000, step: 50 },
    DpiRange { min: EXT_M1NEX.min, max: EXT_M1NEX.max, step: EXT_M1NEX.step },
];
const RANGES_M1LITE: &[DpiRange] = &[
    DpiRange { min: 200, max: 5000, step: 100 },
    DpiRange { min: EXT_M1LITE.min, max: EXT_M1LITE.max, step: EXT_M1LITE.step },
];

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi: (u16, u16, u16),
    dpi_ranges: &'static [DpiRange],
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
        // REPORT_RATE 1/2/4/8; 2000 / 4000 Hz (16 / 32) are shown as KEEP and never written
        rates_hz: &[125, 250, 500, 1000],
        // debounce is not written (the app's per-model option list is not proven)
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges,
        max_stages: SLOTS as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &[],
        reset: false,
        official_app: Some("Fantech"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: Some("Mouse Drive Beta.exe"),
        usb_ids,
    }
}

pub static CAPS_3395: Caps = caps(
    "fantech-3395",
    "Fantech (PAW3395)",
    &["Fantech Aria II", "Fantech Aria II Pro", "Fantech Helios II", "Fantech Helios II Pro", "Fantech Helios II Pro S", "Fantech Teevolution Helios II Pro"],
    (50, 32000, 50),
    RANGES_3395,
    &[
        (VID, 0xF511), (VID, 0xF5A5), (VID, 0xF521), (VID, 0xF536),
        (VID, 0xF512), (VID, 0xF523), (VID, 0xF520), (VID, 0xF535), (VID, 0xF537),
    ],
);
pub static CAPS_3311: Caps = caps(
    "fantech-3311",
    "Fantech (PAW3311)",
    &["Fantech Aria E (kabel)", "Fantech Blake S", "Fantech Kanata S"],
    (50, 10000, 50),
    &[],
    &[(VID, 0xF511), (VID, 0xF500), (VID, 0xF501)],
);
pub static CAPS_3325: Caps = caps(
    "fantech-3325",
    "Fantech (PAW3325)",
    &["Fantech Blake Wireless", "Fantech Crypto Wireless"],
    (200, 5000, 100),
    &[],
    &[(VID, 0xF500), (VID, 0xF501)],
);

/// Noir M1 Nex (Config.ini: M_PID F500, D_PID F501, ShowBatteryValue 1).
pub static CAPS_NOIR_M1NEX: Caps = Caps {
    official_app: Some("Noir"),
    ..caps("noir-m1nex", "Noir M1 Nex", &["Noir M1 Nex"], (50, 12000, 50), RANGES_M1NEX, &[(VID, 0xF500), (VID, 0xF501)])
};
/// Noir M1 Lite (same ids; ShowBatteryValue 0: the official app shows no battery, so neither does Wispmouse and the
/// battery query is never sent).
pub static CAPS_NOIR_M1LITE: Caps = Caps {
    official_app: Some("Noir"),
    battery: false,
    ..caps("noir-m1lite", "Noir M1 Lite", &["Noir M1 Lite"], (200, 10000, 100), RANGES_M1LITE, &[(VID, 0xF500), (VID, 0xF501)])
};

/// Dongle PIDs (Config.ini `ReceiverPID`); every other PID is a cable.
const RECEIVERS: &[(u16, u16)] = &[(VID, 0xF501), (VID, 0xF512), (VID, 0xF520), (VID, 0xF523), (VID, 0xF535), (VID, 0xF537)];

pub static FANTECH_3395: Group = Group { caps: &CAPS_3395, brand: Brand::Fantech, sensor: Sensor::P3395, receivers: RECEIVERS, ext: None };
pub static FANTECH_3311: Group = Group { caps: &CAPS_3311, brand: Brand::Fantech, sensor: Sensor::P3311, receivers: RECEIVERS, ext: None };
pub static FANTECH_3325: Group = Group { caps: &CAPS_3325, brand: Brand::Fantech, sensor: Sensor::P3325, receivers: RECEIVERS, ext: None };
pub static NOIR_M1NEX: Group =
    Group { caps: &CAPS_NOIR_M1NEX, brand: Brand::Noir, sensor: Sensor::P3311, receivers: RECEIVERS, ext: Some(EXT_M1NEX) };
pub static NOIR_M1LITE: Group =
    Group { caps: &CAPS_NOIR_M1LITE, brand: Brand::Noir, sensor: Sensor::P3325, receivers: RECEIVERS, ext: Some(EXT_M1LITE) };

// ---------- frames ----------

fn pair(img: &[u8], a: usize) -> Option<u8> {
    (img[a + 1] == check(&img[a..a + 1])).then_some(img[a])
}

fn put_pair(img: &mut [u8], a: usize, v: u8) {
    img[a] = v;
    img[a + 1] = check(&[v]);
}

fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.len() >= LEN && r[0] == RID && r[1] == cmd && r[16] == check(&r[..16])
}

/// REPORT_RATE code -> 1-based index into [125, 250, 500, 1000].
fn rate_idx(code: u8) -> Option<u8> {
    match code {
        8 => Some(1),
        4 => Some(2),
        2 => Some(3),
        1 => Some(4),
        _ => None,
    }
}

/// The DPI record address of slot `n`.
fn dpi_addr(n: usize) -> usize {
    A_DPI + 4 * n
}

/// The only frames this driver sends.
pub fn allowed(f: &[u8; LEN]) -> bool {
    if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) {
        return false;
    }
    let addr = (f[3] as usize) << 8 | f[4] as usize;
    let len = f[5] as usize;
    let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
    let d = &f[6..16];
    match f[1] {
        ONLINE | BATTERY => addr == 0 && len == 0 && zero(6..16),
        // CheckPsd: 4 challenge bytes 1..100, as the official app's rand() % 100 + 1
        CHECK_PSD => addr == 0 && len == 8 && d[..4].iter().all(|b| (1..=100).contains(b)) && zero(10..16),
        FLASH_READ => (1..=CHUNK).contains(&len) && addr + len <= IMAGE && zero(6..16),
        FLASH_WRITE => {
            if !zero(6 + len.min(CHUNK)..16) {
                return false;
            }
            match (addr, len) {
                // polling 125..1000 Hz only
                (A_RATE, 2) => d[1] == check(&d[..1]) && rate_idx(d[0]).is_some(),
                (A_STAGE, 2) => d[1] == check(&d[..1]) && (d[0] as usize) < SLOTS,
                // one DPI record of the 8 slots, x = y as the app writes it, with its own check byte
                (a, 4) if (A_DPI..dpi_addr(SLOTS)).contains(&a) && (a - A_DPI) % 4 == 0 => {
                    d[0] == d[1] && d[3] == check(&d[..3])
                }
                _ => false,
            }
        }
        _ => false,
    }
}

impl Group {
    fn mouse(&self, cid: u8, mid: u8) -> Option<&'static Mouse> {
        MICE.iter().find(|m| m.cid == cid && m.mid == mid && m.brand == self.brand && m.sensor == self.sensor)
    }

    /// DPI record the official app builds for this group's models: the sensor's own encoding, and in the upper
    /// DPIRange (`ext`) the table code of dpi / 2 with the range's flag. None for a DPI it cannot encode.
    pub fn encode_dpi(&self, dpi: u16) -> Option<[u8; 4]> {
        match self.ext {
            Some(e) if (e.min..=e.max).contains(&dpi) => {
                if (dpi - e.min) % e.step != 0 || dpi % 2 != 0 {
                    return None;
                }
                let x = self.sensor.encode_dpi(dpi / 2)?[0];
                Some([x, x, e.flag, check(&[x, x, e.flag])])
            }
            _ => self.sensor.encode_dpi(dpi),
        }
    }

    /// DPI of a stored record, only when `encode_dpi` gives back exactly these 4 bytes.
    pub fn decode_dpi(&self, r: &[u8]) -> Option<u16> {
        if let Some(dpi) = self.sensor.decode_dpi(r) {
            return Some(dpi);
        }
        let e = self.ext?;
        let (t, first, step) = self.sensor.table()?;
        if r[2] != e.flag {
            return None;
        }
        let dpi = 2 * (first + step * t.iter().position(|&c| c == r[0])? as u16);
        (self.encode_dpi(dpi)? == r[..4]).then_some(dpi)
    }

    /// `allowed`, and a DPI record only as `encode_dpi` builds it for this group.
    pub fn allows(&self, f: &[u8; LEN]) -> bool {
        allowed(f) && (f[1] != FLASH_WRITE || f[5] != 4 || self.decode_dpi(&f[6..10]).is_some())
    }

    /// Settings shown in the window. A polling, stage or DPI that cannot be shown is `KEEP` (0).
    pub fn parse(&self, img: &[u8]) -> Settings {
        let count = pair(img, A_COUNT).filter(|c| (1..=SLOTS as u8).contains(c)).unwrap_or(SHOWN as u8);
        let dpi_count = count.min(SHOWN as u8);
        let mut dpi = [0u16; 6];
        for (n, d) in dpi.iter_mut().enumerate() {
            let a = dpi_addr(n);
            *d = self.decode_dpi(&img[a..a + 4]).unwrap_or(KEEP as u16);
        }
        Settings {
            rate_idx: pair(img, A_RATE).and_then(rate_idx).unwrap_or(KEEP),
            dpi_count,
            active_stage: pair(img, A_STAGE).filter(|&v| v < dpi_count).map_or(KEEP, |v| v + 1),
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: Default::default(),
        }
    }

    /// `img` with `new` written in; only fields that differ from what `img` holds are touched. 0 (`KEEP`) in
    /// polling, stage or a DPI keeps the stored value.
    pub fn patch(&self, img: &[u8], new: &Settings, mouse: &Mouse) -> Result<Vec<u8>, String> {
        let cur = self.parse(img);
        let mut out = img.to_vec();
        for n in 0..SHOWN {
            let d = new.dpi[n];
            if d == KEEP as u16 || d == cur.dpi[n] {
                continue;
            }
            let rec = self
                .encode_dpi(d)
                .filter(|_| d <= mouse.max_dpi)
                .ok_or_else(|| format!("DPI {d} tidak didukung mouse ini"))?;
            let a = dpi_addr(n);
            out[a..a + 4].copy_from_slice(&rec);
        }
        if new.rate_idx != KEEP {
            let hz = *self.caps.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            let code = (1000 / hz) as u8;
            if pair(img, A_RATE) != Some(code) {
                put_pair(&mut out, A_RATE, code);
            }
        }
        if new.active_stage != KEEP {
            if !(1..=cur.dpi_count).contains(&new.active_stage) {
                return Err(format!("stage aktif harus 1..{}", cur.dpi_count));
            }
            if pair(img, A_STAGE) != Some(new.active_stage - 1) {
                put_pair(&mut out, A_STAGE, new.active_stage - 1);
            }
        }
        for (a, bytes) in self.diff(img, &out) {
            if !self.allows(&req_write(a, &bytes)) {
                return Err("data setting dari mouse tidak valid (coba lagi, atau cabut salah satu: kabel/dongle)".into());
            }
        }
        Ok(out)
    }

    /// Changed fields as (address, bytes), one frame each, like CS_ProtocolDataUpdate.
    pub fn diff(&self, old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let fields = [(A_RATE, 2), (A_STAGE, 2)].into_iter().chain((0..SHOWN).map(|n| (dpi_addr(n), 4)));
        fields.filter(|&(a, n)| old[a..a + n] != new[a..a + n]).map(|(a, n)| (a, new[a..a + n].to_vec())).collect()
    }

    /// DPI steps of the identified mouse (Aria II / Aria II Pro stop at 26000).
    pub fn limits(&self, mouse: &Mouse) -> Option<Limits> {
        (self.sensor == Sensor::P3395 && mouse.max_dpi == 26000)
            .then(|| Limits { dpi_ranges: Some(vec![RANGES_3395[0]]), ..Limits::default() })
    }

    /// Battery reply (CS_GetBatteryLevel): [6] level, [7] 1 = charging.
    pub fn parse_battery(r: &[u8]) -> Battery {
        Battery { percent: (r[6] <= 100).then_some(r[6]), charging: r[7] == 1 }
    }
}

/// `new` for `check_settings`: a `KEEP` field keeps the stored value, so a valid value stands in for the check.
fn for_check(new: &Settings, c: &Caps) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut() {
        if *d == KEEP as u16 {
            *d = c.dpi_min;
        }
    }
    s
}

/// The config collection of a (VID, PID): the path the official app opens (`mi_01&col05`), with 17-byte reports.
/// The collection's usage page is not in the official code, so the vendor pages are listed (nothing is sent).
fn config_paths(vid: u16, pid: u16) -> Vec<String> {
    (0xFF00..=0xFF0F)
        .flat_map(|page| hid::find_named(vid, pid, page, None))
        .map(|(p, _)| p)
        .filter(|p| {
            let l = p.to_lowercase();
            l.contains(MI) && l.contains(COL)
        })
        .filter(|p| hid::collection(p).is_some_and(|c| c.in_len as usize == LEN && c.out_len as usize == LEN))
        .collect()
}

/// The connected mouse `me` is on a cable (charging): a cable PID of the group is plugged in that did not answer
/// as another mouse. F500 / F511 are shared by several models, so a cable holding e.g. an Aria E must not mark the
/// Aria II on its dongle as charging. `seen` = (cable id, CID/MID its path answered, None = no answer).
fn on_cable(present: &[(u16, u16)], receivers: &[(u16, u16)], seen: &[((u16, u16), Option<(u8, u8)>)], me: (u8, u8)) -> bool {
    present.iter().filter(|id| !receivers.contains(id)).any(|id| {
        let answers: Vec<_> = seen.iter().filter(|(s, _)| s == id).map(|(_, a)| *a).collect();
        answers.is_empty() || answers.iter().any(|a| a.is_none_or(|a| a == me))
    })
}

/// Last CID/MID answer per HID path, shared by the three groups. `None` = no answer.
static IDENT: Mutex<Vec<(String, Option<(u8, u8)>, Instant)>> = Mutex::new(Vec::new());
const IDENT_TTL: Duration = Duration::from_secs(5);

// ---------- driver ----------

pub struct Fantech {
    group: &'static Group,
    dev: Option<hid::Device>,
    path: String,
    present: Vec<(u16, u16)>,
    mouse: Option<&'static Mouse>,
    status: u8,
    fresh: Option<(Vec<u8>, Instant)>,
    resync: Option<Instant>,
    seed: u32,
}

impl Fantech {
    pub fn new(group: &'static Group) -> Self {
        Fantech { group, dev: None, path: String::new(), present: Vec::new(), mouse: None, status: 0, fresh: None, resync: None, seed: 0x1234_5678 }
    }

    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        self.group.caps.usb_ids.iter().copied().filter(|id| ids.contains(id)).collect()
    }

    /// 4 bytes 1..100, like the official app's rand() % 100 + 1.
    fn challenge(&mut self) -> [u8; 4] {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let mut x = self.seed ^ t ^ 0x9E37_79B9;
        let mut out = [0u8; 4];
        for b in out.iter_mut() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = (x % 100) as u8 + 1;
        }
        self.seed = x;
        out
    }

    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        self.xfer_with(f, FULL)
    }

    /// Sends one whitelisted frame and waits for its reply (`tries` x `ms`), like HIDUsb's transfer.
    fn xfer_with(&mut self, f: &[u8; LEN], (tries, ms): (u32, u64)) -> Result<[u8; LEN], String> {
        if !self.group.allows(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.group.caps.name));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        for _ in 0..64 {
            let n = dev.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if is_reply(&buf[..n], STATUS) {
                self.status |= 1;
            }
        }
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(100));
            }
            dev.write_report(RID, &f[1..])?;
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                if is_reply(r, f[1]) {
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&r[..LEN]);
                    return Ok(out);
                }
                if is_reply(r, STATUS) {
                    self.status |= 1;
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn online(&mut self, t: (u32, u64)) -> bool {
        self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] != 0)
    }

    fn ask_cidmid(&mut self, t: (u32, u64)) -> Option<(u8, u8)> {
        let c = self.challenge();
        self.xfer_with(&req_check_psd(c), t).ok().map(|r| (r[10], r[11])).filter(|&id| id != (0, 0))
    }

    fn identify(&mut self, path: &str) -> Option<(u8, u8)> {
        let now = Instant::now();
        {
            let mut c = IDENT.lock().unwrap();
            c.retain(|(_, _, t)| now.duration_since(*t) < IDENT_TTL);
            if let Some((_, id, _)) = c.iter().find(|(p, _, _)| p == path) {
                return *id;
            }
        }
        let id = if self.online(QUICK) { self.ask_cidmid(QUICK) } else { None };
        IDENT.lock().unwrap().push((path.to_string(), id, now));
        id
    }

    /// Still the mouse connect() identified? None = no answer. Another mouse releases the device.
    fn same_mouse(&mut self, t: (u32, u64)) -> Option<bool> {
        let m = self.mouse?;
        let id = self.ask_cidmid(t)?;
        let same = id == (m.cid, m.mid);
        if !same {
            IDENT.lock().unwrap().retain(|(p, _, _)| *p != self.path);
            self.release();
        }
        Some(same)
    }

    fn read_image(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let mut img = vec![0u8; IMAGE];
        for a in (0..IMAGE).step_by(CHUNK) {
            let len = CHUNK.min(IMAGE - a);
            let r = self.xfer_with(&req_read(a, len), t)?;
            img[a..a + len].copy_from_slice(&r[6..6 + len]);
        }
        Ok(img)
    }

    /// Reads the image State is set from; a status event before the read is in it.
    fn read_for_state(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let bits = std::mem::take(&mut self.status);
        let r = self.read_image(t);
        if r.is_err() {
            self.status |= bits;
        }
        r
    }

    fn stale(&self) -> bool {
        self.resync.is_some() || self.status != 0
    }

    fn set_settings(&mut self, cx: &Ctx, img: &[u8]) {
        let set = self.group.parse(img);
        cx.update(|st| {
            st.settings = Some(set);
            st.responding = true;
        });
        self.resync = None;
    }

    fn catch_up(&mut self, cx: &Ctx) -> String {
        match self.read_for_state(FULL) {
            Ok(img) => {
                self.set_settings(cx, &img);
                STALE.into()
            }
            Err(e) => format!("baca setting gagal: {e}"),
        }
    }

    /// The changed fields, one frame each. A write that is not answered may leave the fields before it written
    /// while State still shows the old ones: a re-read is made pending, so apply_settings writes nothing on top of
    /// that State (it reads the mouse into State first) and pump reads it again.
    fn write_fields(&mut self, fields: Vec<(usize, Vec<u8>)>) -> Result<(), String> {
        for (addr, bytes) in fields {
            if let Err(e) = self.xfer(&req_write(addr, &bytes)) {
                self.resync = Some(Instant::now());
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    /// After a status event, or when an unanswered re-read is due again: the image is read into State; the stage
    /// popup shows when only the stage moved. The pending bits are cleared BEFORE the read (one that arrives during
    /// it stays pending). A read that is not answered is retried after RESYNC_EVERY with short tries, while
    /// `resync` keeps State marked stale for apply_settings, instead of a full 3-try read on every worker tick.
    fn reread(&mut self, cx: &Ctx) {
        let due = self.resync.is_some_and(|t| Instant::now() >= t);
        if self.status == 0 && !due {
            return;
        }
        let t = if self.status != 0 { FULL } else { QUICK };
        self.status = 0;
        let before = cx.state().settings;
        let img = match self.read_image(t) {
            Ok(i) => i,
            Err(_) => {
                self.resync = Some(Instant::now() + RESYNC_EVERY);
                return;
            }
        };
        let set = self.group.parse(&img);
        self.resync = None;
        let only_stage = before.as_ref().is_some_and(|b| {
            let mut b = b.clone();
            b.active_stage = set.active_stage;
            b == set && set.active_stage != KEEP
        });
        let ev = if only_stage && before.is_some_and(|b| b.active_stage != set.active_stage) {
            Event::DpiButton(set.active_stage)
        } else {
            Event::Changed
        };
        cx.update_event(
            |st| {
                st.settings = Some(set);
                st.responding = true;
            },
            ev,
        );
        if let Some(b) = self.read_battery(cx) {
            cx.update(|s| s.battery = Some(b));
        }
    }

    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        // a model whose official app shows no battery (Noir M1 Lite): never asked
        if !self.group.caps.battery || !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
        let mut b = Group::parse_battery(&r);
        b.charging |= cx.state().cable;
        Some(b)
    }
}

impl Driver for Fantech {
    fn caps(&self) -> &'static Caps {
        self.group.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let g = self.group;
        let mut order = present.clone();
        order.sort_by_key(|id| g.receivers.contains(id));
        let mut last_err = None;
        // CID/MID each cable path answered with: a cable holding another mouse does not charge this one
        let mut seen = Vec::new();
        // config collections found and the CID/MID every opened one answered with, for the error when none connects
        let mut paths = 0;
        let mut answers = Vec::new();
        for (vid, pid) in order {
            for path in config_paths(vid, pid) {
                paths += 1;
                match hid::Device::open(&path) {
                    Ok(d) => {
                        self.dev = Some(d);
                        self.path = path.clone();
                        let id = self.identify(&path);
                        answers.push(id);
                        if !g.receivers.contains(&(vid, pid)) {
                            seen.push(((vid, pid), id));
                        }
                        // another sensor class (or an unknown CID/MID) is left to the other groups
                        let Some(mouse) = id.and_then(|(c, m)| g.mouse(c, m)) else {
                            self.release();
                            continue;
                        };
                        let is_dongle = g.receivers.contains(&(vid, pid));
                        let cable = on_cable(&present, g.receivers, &seen, (mouse.cid, mouse.mid));
                        self.mouse = Some(mouse);
                        self.present = present;
                        self.status = 0;
                        self.fresh = None;
                        self.resync = None;
                        let limits = g.limits(mouse);
                        let battery_none = !g.caps.battery;
                        cx.update(|s| {
                            s.limits = limits;
                            s.battery_none = battery_none;
                            s.connected = true;
                            s.responding = false;
                            s.cable = cable;
                            s.mode = Some(if is_dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                            s.error = None;
                        });
                        return Connect::Ok;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
        }
        match last_err {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                Connect::Failed
            }
            None => {
                // an id is plugged in but no mouse connected: say why, unless another group of this file (Fantech or
                // Noir, same app and ids) takes the mouse
                let known = |(c, m): (u8, u8)| MICE.iter().any(|x| (x.cid, x.mid) == (c, m));
                if let Some(note) = compx_brands::connect_note(paths, &answers, known) {
                    cx.update(|s| s.error = Some(note));
                }
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.fresh = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if !self.online(FULL) {
            cx.update(|s| s.responding = false);
            return;
        }
        match self.same_mouse(FULL) {
            Some(true) => {}
            Some(false) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(OTHER_MOUSE.into());
                });
                return;
            }
            None => {
                cx.update(|s| s.responding = false);
                return;
            }
        }
        let bat = self.battery(cx, FULL);
        let img = match self.read_for_state(FULL) {
            Ok(i) => i,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        self.resync = None;
        let set = self.group.parse(&img);
        let model = self.mouse.map_or(self.group.caps.name, |m| m.name);
        let max_dpi = self.mouse.map_or(self.group.caps.dpi_max, |m| m.max_dpi);
        cx.update(|s| {
            s.firmware =
                Some(Firmware { name: model.into(), receiver: String::new(), mouse: String::new(), model: model.into(), max_dpi });
            if bat.is_some() {
                s.battery = bat;
            }
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.battery(cx, QUICK)
    }

    fn refresh_model(&mut self, cx: &Ctx) {
        if self.same_mouse(QUICK) == Some(false) {
            cx.update(|s| {
                s.responding = false;
                s.error = Some(OTHER_MOUSE.into());
            });
        }
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let img = self.read_for_state(FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        let set = self.group.parse(&img);
        self.set_settings(cx, &img);
        self.fresh = Some((img, Instant::now()));
        Ok(Some(set))
    }

    /// A status event (stage / polling / battery changed on the mouse; the bits are not proven one by one) reads
    /// the image again; the stage popup shows when only the stage moved.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) if is_reply(&buf[..n], STATUS) => self.status |= 1,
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
        self.reread(cx);
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let g = self.group;
        let mouse = self.mouse.ok_or("model mouse belum dikenali")?;
        let fresh = self.fresh.take().filter(|(_, t)| t.elapsed() < FRESH_TTL).map(|(i, _)| i);
        match self.same_mouse(FULL) {
            Some(true) => {}
            Some(false) => return Err(OTHER_MOUSE.into()),
            None => return Err("mouse tidak menjawab".into()),
        }
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        // replies echo only cmd: two reads must agree before anything is written
        let img = self.read_image(FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        let again = match fresh {
            Some(i) => i,
            None => self.read_image(FULL).map_err(|e| format!("baca setting gagal: {e}"))?,
        };
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        if again != img {
            return Err("setting mouse berubah saat dibaca (app resmi terbuka?), coba lagi".into());
        }
        let cur = g.parse(&img);
        check_settings(g.caps, mouse.max_dpi, &for_check(&new, g.caps), &for_check(&cur, g.caps))?;
        let want = g.patch(&img, &new, mouse)?;
        self.write_fields(g.diff(&img, &want))?;
        let after = self.read_for_state(FULL).map_err(|e| {
            self.resync = Some(Instant::now());
            format!("read-back gagal: {e}")
        })?;
        let ok = after == want;
        self.set_settings(cx, &after);
        cx.update(|s| s.error = None);
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::compx_brands;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Frames byte for byte as HIDUsb.dll builds them (ck = 0x55 - sum of the 16 bytes); expected bytes were
    /// computed separately from the disassembly's rule, not with this code.
    #[test]
    fn frames_match_official() {
        assert_eq!(hex(&req_online()), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_check_psd([1, 2, 3, 4])), "08 01 00 00 00 08 01 02 03 04 00 00 00 00 00 00 3A");
        assert_eq!(hex(&req_read(0, 10)), "08 08 00 00 00 0A 00 00 00 00 00 00 00 00 00 00 3B");
        // ReadAllFlashData's last chunk: 2 bytes at 0xBE
        assert_eq!(hex(&req_read(0xBE, 2)), "08 08 00 00 BE 02 00 00 00 00 00 00 00 00 00 00 85");
        assert_eq!(hex(&req_write(0, &[1, 0x54])), "08 07 00 00 00 02 01 54 00 00 00 00 00 00 00 00 EF");
        assert_eq!(hex(&req_write(4, &[1, 0x54])), "08 07 00 00 04 02 01 54 00 00 00 00 00 00 00 00 EB");
        let rec = Sensor::P3395.encode_dpi(800).unwrap();
        assert_eq!(hex(&req_write(0x0C, &rec)), "08 07 00 00 0C 04 0F 0F 00 37 00 00 00 00 00 00 E1");
    }

    #[test]
    fn whitelist() {
        for f in [req_online(), req_battery(), req_check_psd([1, 2, 3, 100]), req_read(0, 10), req_read(0xBE, 2)] {
            assert!(allowed(&f), "{}", hex(&f));
        }
        let rec = Sensor::P3395.encode_dpi(1600).unwrap();
        for n in 0..SLOTS {
            assert!(allowed(&req_write(dpi_addr(n), &rec)));
        }
        assert!(allowed(&req_write(A_RATE, &[8, check(&[8])])));
        // refused: 2000 / 4000 Hz, reads past the image, check_psd challenge 0, other commands and addresses
        assert!(!allowed(&req_write(A_RATE, &[16, check(&[16])])));
        assert!(!allowed(&req_write(A_RATE, &[32, check(&[32])])));
        assert!(!allowed(&req_read(0xBE, 3)));
        assert!(!allowed(&req_check_psd([0, 1, 1, 1])));
        assert!(!allowed(&req_write(A_COUNT, &[6, check(&[6])])));
        assert!(!allowed(&req_write(0xA9, &[8, check(&[8])])));
        assert!(!allowed(&req_write(dpi_addr(SLOTS), &rec)));
        assert!(!allowed(&req_write(0, &[1, 0x54, 6, 0x4F])));
        let mut bad = rec;
        bad[3] ^= 1;
        assert!(!allowed(&req_write(A_DPI, &bad)));
        for cmd in [0x02, 0x05, 0x06, 0x09, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12, 0x16, 0xF0, 0xF1] {
            let mut f = req_online();
            f[1] = cmd;
            f[16] = check(&f[..16]);
            assert!(!allowed(&f), "cmd {cmd:02X}");
        }
    }

    /// PAW3395 up to 26000 is the same encoding as the ATK hub's (compx_brands); above it the official app uses
    /// /100 with flags 0x11 (DPIex), where compx_brands keeps /50 up to 30000.
    #[test]
    fn dpi_3395() {
        for dpi in (100..=26000).step_by(50) {
            assert_eq!(Sensor::P3395.encode_dpi(dpi), Some(compx_brands::Sensor::P3395.encode_dpi(dpi)), "{dpi}");
        }
        assert_eq!(hex(&Sensor::P3395.encode_dpi(26000).unwrap()), "07 07 88 BF");
        assert_eq!(hex(&Sensor::P3395.encode_dpi(32000).unwrap()), "3F 3F 55 82");
        assert_eq!(hex(&Sensor::P3395.encode_dpi(50).unwrap()), "00 00 00 55");
        for dpi in (50..=26000).step_by(50).chain((26100..=32000).step_by(100)) {
            let r = Sensor::P3395.encode_dpi(dpi).unwrap();
            assert_eq!(Sensor::P3395.decode_dpi(&r), Some(dpi));
        }
        assert_eq!(Sensor::P3395.encode_dpi(26050), None);
        assert_eq!(Sensor::P3395.encode_dpi(32100), None);
        assert_eq!(Sensor::P3395.encode_dpi(75), None);
    }

    #[test]
    fn dpi_tables() {
        assert_eq!(hex(&Sensor::P3311.encode_dpi(800).unwrap()), "12 12 00 31");
        assert_eq!(Sensor::P3311.encode_dpi(50).unwrap()[0], 0x01);
        assert_eq!(Sensor::P3311.encode_dpi(10000).unwrap()[0], 0xEB);
        assert_eq!(Sensor::P3325.encode_dpi(200).unwrap()[0], 0x04);
        assert_eq!(Sensor::P3325.encode_dpi(5000).unwrap()[0], 0x73);
        assert_eq!(Sensor::P3311.encode_dpi(10100), None);
        assert_eq!(Sensor::P3325.encode_dpi(100), None);
        assert_eq!(Sensor::P3325.encode_dpi(250), None);
        for (s, first, step, n) in [(Sensor::P3311, 50u16, 50u16, 200u16), (Sensor::P3325, 200, 100, 49)] {
            for k in 0..n {
                let dpi = first + k * step;
                let r = s.encode_dpi(dpi).unwrap();
                assert_eq!(s.decode_dpi(&r), Some(dpi));
            }
        }
        // a record with flags (the 0x22 / 0x11 high ranges) is not decoded: shown as KEEP, never rewritten
        let mut r = Sensor::P3311.encode_dpi(800).unwrap();
        r[2] = 0x22;
        r[3] = check(&r[..3]);
        assert_eq!(Sensor::P3311.decode_dpi(&r), None);
    }

    fn image(sensor: Sensor) -> Vec<u8> {
        let mut img = vec![0u8; IMAGE];
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, 6);
        put_pair(&mut img, A_STAGE, 1);
        for (n, d) in [400u16, 800, 1600, 3200, 4000, 5000].iter().enumerate() {
            let a = dpi_addr(n);
            img[a..a + 4].copy_from_slice(&sensor.encode_dpi(*d).unwrap());
        }
        img
    }

    #[test]
    fn parse_patch_diff() {
        let g = &FANTECH_3395;
        let aria2 = g.mouse(13, 9).unwrap();
        let img = image(Sensor::P3395);
        let cur = g.parse(&img);
        assert_eq!((cur.rate_idx, cur.dpi_count, cur.active_stage), (4, 6, 2));
        assert_eq!(cur.dpi, [400, 800, 1600, 3200, 4000, 5000]);
        let mut new = cur.clone();
        new.dpi[2] = 1650;
        new.rate_idx = 1;
        let want = g.patch(&img, &new, aria2).unwrap();
        let d = g.diff(&img, &want);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0], (A_RATE, vec![8, check(&[8])]));
        assert_eq!(d[1].0, dpi_addr(2));
        // Aria II stops at 26000, Helios II Pro goes to 32000
        new.dpi[2] = 32000;
        assert!(g.patch(&img, &new, aria2).is_err());
        assert!(g.patch(&img, &new, g.mouse(13, 1).unwrap()).is_ok());
        assert!(g.limits(aria2).is_some() && g.limits(g.mouse(13, 1).unwrap()).is_none());
    }

    #[test]
    fn keep_values_stay() {
        let g = &FANTECH_3395;
        let m = g.mouse(13, 1).unwrap();
        let mut img = image(Sensor::P3395);
        put_pair(&mut img, A_RATE, 32); // 4000 Hz set by the official app
        let a = dpi_addr(0);
        img[a + 2] = 0x22; // a record outside the proven encoding
        img[a + 3] = check(&img[a..a + 3]);
        let cur = g.parse(&img);
        assert_eq!((cur.rate_idx, cur.dpi[0]), (KEEP, KEEP as u16));
        // unchanged request: nothing written
        assert_eq!(g.patch(&img, &cur, m).unwrap(), img);
        assert!(check_settings(g.caps, m.max_dpi, &for_check(&cur, g.caps), &for_check(&cur, g.caps)).is_ok());
        // a stage change keeps the 4000 Hz code and the unknown record as read
        let mut new = cur.clone();
        new.active_stage = 3;
        let want = g.patch(&img, &new, m).unwrap();
        assert_eq!(g.diff(&img, &want), vec![(A_STAGE, vec![2, check(&[2])])]);
    }

    fn ctx() -> Ctx {
        Ctx { shared: std::sync::Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    /// A status event whose re-read is not answered: the bits are cleared and the retry waits RESYNC_EVERY (short
    /// tries), instead of a full 3-try read on every 60 ms worker tick. State stays stale for apply_settings.
    #[test]
    fn unanswered_reread_backs_off() {
        let cx = ctx();
        let mut d = Fantech::new(&FANTECH_3395);
        d.status = 1;
        d.reread(&cx); // no device: the read fails at once
        assert_eq!(d.status, 0);
        let t = d.resync.expect("retry pending");
        assert!(t > Instant::now() + RESYNC_EVERY - Duration::from_secs(1));
        assert!(d.stale(), "apply_settings must not write on top of this State");
        // next worker ticks: nothing is tried until the retry is due
        d.reread(&cx);
        d.reread(&cx);
        assert_eq!(d.resync, Some(t));
        // due: one short retry, then the next one is scheduled again
        d.resync = Some(Instant::now());
        d.reread(&cx);
        assert!(d.resync.is_some_and(|n| n > Instant::now()) && d.status == 0);
        assert!(cx.state().settings.is_none());
    }

    /// A write that is not answered (mouse gone mid-apply, earlier fields possibly written): State is marked
    /// stale, so the next apply reads the mouse first instead of writing a request built from the old State.
    #[test]
    fn failed_write_marks_state_stale() {
        let mut d = Fantech::new(&FANTECH_3395);
        assert!(!d.stale());
        let r = d.write_fields(vec![(A_RATE, vec![8, check(&[8])]), (A_STAGE, vec![1, check(&[1])])]);
        assert!(r.is_err_and(|e| e.starts_with("tulis setting gagal")));
        assert!(d.resync.is_some() && d.stale());
        assert!(d.write_fields(Vec::new()).is_ok());
    }

    /// Cable flag (charging): only a cable that did not answer as another mouse counts.
    #[test]
    fn cable_of_this_mouse_only() {
        let (f511, f512, f500) = ((VID, 0xF511), (VID, 0xF512), (VID, 0xF500));
        let aria2 = (13, 9);
        // Aria E on the F511 cable, Aria II on its F512 dongle: the Aria II is not charging
        assert!(!on_cable(&[f511, f512], RECEIVERS, &[(f511, Some((13, 10)))], aria2));
        // the Aria II itself on the cable, or a cable path that did not answer / was not opened: charging
        assert!(on_cable(&[f511, f512], RECEIVERS, &[(f511, Some(aria2))], aria2));
        assert!(on_cable(&[f511, f512], RECEIVERS, &[(f511, None)], aria2));
        assert!(on_cable(&[f511], RECEIVERS, &[], aria2));
        // dongle only: no cable
        assert!(!on_cable(&[f512], RECEIVERS, &[], aria2));
        // two paths behind one cable PID, one of them this mouse
        assert!(on_cable(&[f500], RECEIVERS, &[(f500, Some((13, 2))), (f500, Some((13, 6)))], (13, 6)));
    }

    #[test]
    fn models_and_ids() {
        // every model has one entry, in the group of its sensor
        for m in MICE {
            assert_eq!(MICE.iter().filter(|o| (o.cid, o.mid) == (m.cid, m.mid)).count(), 1);
            assert!(m.max_dpi >= 5000);
        }
        // the Aria E dongle F5D5 is Press Play's Spirit Pro dongle (compx.rs): never claimed here
        for c in [&CAPS_3395, &CAPS_3311, &CAPS_3325, &CAPS_NOIR_M1NEX, &CAPS_NOIR_M1LITE] {
            assert!(!c.usb_ids.contains(&(VID, 0xF5D5)));
            assert!(c.id.starts_with("fantech") || c.id.starts_with("noir-"), "main.ts groups the brand by id");
            assert_eq!(c.official_exe, Some("Mouse Drive Beta.exe"), "{}: same official app", c.id);
            assert!(c.settings && !c.verified && c.rates_hz.iter().all(|&r| r <= 1000));
            // no PID owned by the Press Play / ATK drivers
            for (_, pid) in c.usb_ids {
                assert!(!matches!(*pid, 0xF502 | 0xF503 | 0xF505 | 0xF506 | 0xF50A | 0xF50B | 0xF53C | 0xF57D | 0xF58A
                    | 0xF58C | 0xF58D | 0xF58E | 0xF58F | 0xF59A | 0xF5D5 | 0xFB12 | 0xFB35 | 0xFB36));
            }
        }
        assert!(FANTECH_3311.mouse(13, 10).is_some() && FANTECH_3395.mouse(13, 10).is_none());
        assert!(FANTECH_3325.mouse(13, 3).is_some());
    }

    /// Silent connect: an answering mouse no Fantech group knows gets a reason; one of another Fantech group
    /// (shared F511 / F500 / F501) does not, since that group connects it.
    #[test]
    fn connect_notes() {
        let known = |(c, m): (u8, u8)| MICE.iter().any(|x| (x.cid, x.mid) == (c, m));
        assert!(compx_brands::connect_note(1, &[Some((13, 3))], known).is_none(), "Fantech 3325 mouse");
        assert!(compx_brands::connect_note(1, &[Some((99, 1))], known).is_some_and(|n| n.contains("CID 99/MID 1")));
        assert!(compx_brands::connect_note(1, &[None], known).is_some_and(|n| n.contains("tidak menjawab")));
        assert!(compx_brands::connect_note(0, &[], known).is_some_and(|n| n.contains("interface konfigurasi")));
        // Noir M1 Nex / M1 Lite answer on F500/F501 too: every group leaves them without "belum didukung"
        assert!(compx_brands::connect_note(1, &[Some((22, 2))], known).is_none(), "Noir M1 Nex");
        assert!(compx_brands::connect_note(1, &[Some((22, 1))], known).is_none(), "Noir M1 Lite");
        assert!(compx_brands::connect_note(1, &[Some((22, 3))], known).is_some_and(|n| n.contains("CID 22/MID 3")));
    }

    const GROUPS: [&Group; 5] = [&FANTECH_3395, &FANTECH_3311, &FANTECH_3325, &NOIR_M1NEX, &NOIR_M1LITE];

    /// Every CID/MID is claimed by exactly one group, so the shared F500/F501/F511 ids keep each mouse in its own
    /// group: a Noir is never opened as a Fantech and the other way round.
    #[test]
    fn one_group_per_mouse() {
        for m in MICE {
            let owners: Vec<_> = GROUPS.iter().filter(|g| g.mouse(m.cid, m.mid).is_some()).map(|g| g.caps.id).collect();
            assert_eq!(owners.len(), 1, "{} claimed by {owners:?}", m.name);
            let g = GROUPS.iter().find(|g| g.mouse(m.cid, m.mid).is_some()).unwrap();
            // the group's id prefix is the mouse's brand (main.ts BRANDS), and the model is in its supported list
            let prefix = if m.brand == Brand::Noir { "noir-" } else { "fantech-" };
            assert!(g.caps.id.starts_with(prefix) && m.name.starts_with(&g.caps.name[..4]), "{}", m.name);
            assert!(m.max_dpi <= g.caps.dpi_max && g.encode_dpi(m.max_dpi).is_some(), "{}", m.name);
        }
        // unknown ids, and a Noir id with another MID, are claimed by nobody
        for id in [(22, 3), (22, 0), (13, 0), (99, 1)] {
            assert!(GROUPS.iter().all(|g| g.mouse(id.0, id.1).is_none()), "{id:?}");
        }
    }

    #[test]
    fn noir_m1() {
        let nex = NOIR_M1NEX.mouse(22, 2).expect("Noir M1 Nex");
        let lite = NOIR_M1LITE.mouse(22, 1).expect("Noir M1 Lite");
        assert_eq!((nex.name, nex.sensor, nex.max_dpi), ("Noir M1 Nex", Sensor::P3311, 12000));
        assert_eq!((lite.name, lite.sensor, lite.max_dpi), ("Noir M1 Lite", Sensor::P3325, 10000));
        // not in the Fantech groups of the same sensor, and the Noir groups take no Fantech mouse
        assert!(FANTECH_3311.mouse(22, 2).is_none() && FANTECH_3325.mouse(22, 1).is_none());
        assert!(NOIR_M1NEX.mouse(13, 6).is_none() && NOIR_M1NEX.mouse(22, 1).is_none());
        assert!(NOIR_M1LITE.mouse(13, 2).is_none() && NOIR_M1LITE.mouse(22, 2).is_none());
        // caps: own ids, Noir names, same ids and app as the Fantech F500/F501 mice, both official DPIRanges
        let (cn, cl) = (&CAPS_NOIR_M1NEX, &CAPS_NOIR_M1LITE);
        assert_eq!((cn.id, cn.name, cn.models), ("noir-m1nex", "Noir M1 Nex", &["Noir M1 Nex"][..]));
        assert_eq!((cl.id, cl.name, cl.models), ("noir-m1lite", "Noir M1 Lite", &["Noir M1 Lite"][..]));
        assert_eq!((cn.dpi_min, cn.dpi_max, cn.dpi_step), (50, 12000, 50));
        assert_eq!((cl.dpi_min, cl.dpi_max, cl.dpi_step), (200, 10000, 100));
        let r = |c: &Caps| c.dpi_ranges.iter().map(|r| (r.min, r.max, r.step)).collect::<Vec<_>>();
        assert_eq!(r(cn), [(50, 10000, 50), (10100, 12000, 100)]);
        assert_eq!(r(cl), [(200, 5000, 100), (5200, 10000, 200)]);
        assert_eq!((cn.dpi_max, cl.dpi_max), (nex.max_dpi, lite.max_dpi));
        for c in [cn, cl] {
            assert_eq!(c.usb_ids, &[(VID, 0xF500), (VID, 0xF501)]);
            assert!(c.settings && !c.verified && c.official_app == Some("Noir"));
            assert_eq!(c.official_exe, CAPS_3311.official_exe);
            assert!(c.debounce_max == 0 && c.rates_hz == CAPS_3311.rates_hz);
        }
        // ShowBatteryValue: M1 Nex 1, M1 Lite 0
        assert!(cn.battery && !cl.battery);
        // registered in driver::all(): in the supported list as Noir, settings, not verified
        let sup = crate::driver::supported();
        for (name, id) in [("Noir M1 Nex", "noir-m1nex"), ("Noir M1 Lite", "noir-m1lite")] {
            let rows: Vec<_> = sup.iter().filter(|s| s.name == name).collect();
            assert!(rows.len() == 1 && rows[0].driver == id && rows[0].settings && !rows[0].verified, "{name}");
        }
        // the Fantech groups of the same sensors keep the tables only
        assert_eq!(FANTECH_3311.encode_dpi(10100), None);
        assert_eq!(FANTECH_3325.encode_dpi(5200), None);
        assert!(FANTECH_3311.ext.is_none() && FANTECH_3325.ext.is_none() && FANTECH_3395.ext.is_none());
    }

    /// Upper DPIRange as Noir's DPIControl.ValueToDPI builds it: table code of dpi / 2, flag = Config.ini DPIex,
    /// check = 0x55 - sum of the 3 bytes (HIDUsb 0x10005A2F), written as one 4-byte record (`08 07`, 0x100053A0).
    #[test]
    fn noir_upper_dpi() {
        // Nex 12000 = SENSOR_3311_DPI_6000 (0x8D) + 0x22; Lite 10000 = SENSOR_3325_DPI_5000 (0x73) + 0x11
        assert_eq!(hex(&NOIR_M1NEX.encode_dpi(12000).unwrap()), "8D 8D 22 19");
        assert_eq!(NOIR_M1NEX.encode_dpi(12000).unwrap()[0], Sensor::P3311.encode_dpi(6000).unwrap()[0]);
        assert_eq!(hex(&NOIR_M1LITE.encode_dpi(10000).unwrap()), "73 73 11 5E");
        assert_eq!(NOIR_M1LITE.encode_dpi(10000).unwrap()[0], Sensor::P3325.encode_dpi(5000).unwrap()[0]);
        assert_eq!(hex(&req_write(0x0C, &NOIR_M1NEX.encode_dpi(12000).unwrap())), "08 07 00 00 0C 04 8D 8D 22 19 00 00 00 00 00 00 E1");
        // first step of each upper range: 10100 = SENSOR_3311_DPI_5050, 5200 = SENSOR_3325_DPI_2600
        assert_eq!(NOIR_M1NEX.encode_dpi(10100).unwrap()[..3], [T3311[100], T3311[100], 0x22]);
        assert_eq!(NOIR_M1LITE.encode_dpi(5200).unwrap()[..3], [T3325[24], T3325[24], 0x11]);
        // the table range stays the sensor's own record (flag 0)
        assert_eq!(NOIR_M1NEX.encode_dpi(10000), Sensor::P3311.encode_dpi(10000));
        assert_eq!(NOIR_M1LITE.encode_dpi(5000), Sensor::P3325.encode_dpi(5000));
        // round trip over every offered value, and the whitelist takes exactly these records
        for (g, c) in [(&NOIR_M1NEX, &CAPS_NOIR_M1NEX), (&NOIR_M1LITE, &CAPS_NOIR_M1LITE)] {
            let mut n = 0;
            for dpi in c.dpi_min..=c.dpi_max {
                let ok = c.dpi_ranges.iter().any(|r| r.contains(dpi));
                assert_eq!(g.encode_dpi(dpi).is_some(), ok, "{} {dpi}", c.id);
                if let Some(r) = g.encode_dpi(dpi) {
                    assert_eq!(g.decode_dpi(&r), Some(dpi), "{} {dpi}", c.id);
                    assert!(g.allows(&req_write(dpi_addr(0), &r)));
                    n += 1;
                }
            }
            assert_eq!(n, if c.id == "noir-m1nex" { 200 + 20 } else { 49 + 25 });
        }
        // off-step, above the max, odd: refused
        for d in [10150, 12100, 13000, 10050] {
            assert_eq!(NOIR_M1NEX.encode_dpi(d), None, "{d}");
        }
        for d in [5300, 10200, 10100] {
            assert_eq!(NOIR_M1LITE.encode_dpi(d), None, "{d}");
        }
        // anything the encoder does not build reads back as KEEP and is refused by the group whitelist:
        // the other model's flag, a flagged code below the upper range, a bad check byte
        let wrong_flag = { let x = T3311[119]; [x, x, 0x11, check(&[x, x, 0x11])] };
        let below = { let x = T3311[19]; [x, x, 0x22, check(&[x, x, 0x22])] }; // 2 * 1000 = 2000
        let mut bad_ck = NOIR_M1NEX.encode_dpi(12000).unwrap();
        bad_ck[3] ^= 1;
        for r in [wrong_flag, below, bad_ck] {
            assert_eq!(NOIR_M1NEX.decode_dpi(&r), None, "{}", hex(&r));
            assert!(!NOIR_M1NEX.allows(&req_write(dpi_addr(0), &r)), "{}", hex(&r));
        }
        // a Fantech group does not read or write a Noir upper record
        let up = NOIR_M1NEX.encode_dpi(12000).unwrap();
        assert_eq!(FANTECH_3311.decode_dpi(&up), None);
        assert!(!FANTECH_3311.allows(&req_write(dpi_addr(0), &up)));
        // parse / patch: a stored upper record shows its DPI, writing one sends exactly that record
        let nex = NOIR_M1NEX.mouse(22, 2).unwrap();
        let cn = &CAPS_NOIR_M1NEX;
        let mut img = image(Sensor::P3311);
        img[dpi_addr(5)..dpi_addr(5) + 4].copy_from_slice(&NOIR_M1NEX.encode_dpi(11000).unwrap());
        img[dpi_addr(4)..dpi_addr(4) + 4].copy_from_slice(&below);
        let cur = NOIR_M1NEX.parse(&img);
        assert_eq!(cur.dpi, [400, 800, 1600, 3200, KEEP as u16, 11000]);
        assert_eq!(FANTECH_3311.parse(&img).dpi[5], KEEP as u16);
        let mut new = cur.clone();
        new.dpi[0] = 12000;
        let want = NOIR_M1NEX.patch(&img, &new, nex).unwrap();
        assert_eq!(NOIR_M1NEX.diff(&img, &want), vec![(dpi_addr(0), up.to_vec())]);
        assert!(check_settings(cn, nex.max_dpi, &for_check(&new, cn), &for_check(&cur, cn)).is_ok());
        // above the max / off-step: refused by the check and by patch
        for d in [12100, 12050, 10150] {
            new.dpi[0] = d;
            assert!(NOIR_M1NEX.patch(&img, &new, nex).is_err(), "{d}");
            assert!(check_settings(cn, nex.max_dpi, &for_check(&new, cn), &for_check(&cur, cn)).is_err(), "{d}");
        }
        let lite = NOIR_M1LITE.mouse(22, 1).unwrap();
        let img = image(Sensor::P3325);
        let mut new = NOIR_M1LITE.parse(&img);
        assert_eq!(new.dpi, [400, 800, 1600, 3200, 4000, 5000]);
        new.dpi[5] = 10000;
        let want = NOIR_M1LITE.patch(&img, &new, lite).unwrap();
        assert_eq!(NOIR_M1LITE.diff(&img, &want), vec![(dpi_addr(5), NOIR_M1LITE.encode_dpi(10000).unwrap().to_vec())]);
        assert_eq!(NOIR_M1LITE.parse(&want).dpi[5], 10000);
        for d in [10200, 5300] {
            new.dpi[5] = d;
            assert!(NOIR_M1LITE.patch(&img, &new, lite).is_err(), "{d}");
        }
    }

    /// Noir M1 Lite has no battery readout: the query is never sent and connect marks State `battery_none`.
    #[test]
    fn noir_m1lite_never_asks_battery() {
        let cx = ctx();
        let mut d = Fantech::new(&NOIR_M1LITE);
        // returns before any send (no device is open here, so nothing could be sent anyway)
        assert!(d.battery(&cx, QUICK).is_none());
        assert!(d.read_battery(&cx).is_none());
        assert!(!CAPS_NOIR_M1LITE.battery && CAPS_NOIR_M1NEX.battery);
    }
}
