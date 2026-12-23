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
//! On a Fantech mouse Wispmouse writes only polling (125..1000 Hz), active stage and DPI records, each as the official
//! app's frame, and only after two reads of the image in the same apply agree. Never pairing, factory reset (0x09),
//! VID/PID or descriptor writes (0x0B/0x0C), update mode (0x0D), MTK mode (0x11) or long range (0x16). 2000 / 4000 Hz
//! only on a Helios II Pro whose handshake names a link that takes them (`link_max_hz`, from OpenMouse). The Aria E dongle (3554:F5D5) is the Press Play Spirit Pro dongle PID (compx.rs) and is not claimed.
//!
//! The Noir groups also have what Noir's own two packages write for these models (`Group::noir`): number of stages,
//! debounce, the sensor switches (M1 Nex only), DPI light, buttons, macros and the profile switch (0x0F).

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::compx::{all_slots, save_backup, DEB_KEEP};
use super::compx_brands::{self, req_battery, req_online, req_read, req_write, LEN, RID};
use super::compx_keys as keys;
use super::inno::req_check_psd;
use super::{
    check_settings, ButtonAction, Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Limits, Onboard, OTHER_PROFILE, RAW_BUTTON,
    TOGGLE,
};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{
    Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE,
};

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
const A_COUNT: usize = 2; // number of stages, written on the Noir mice only
const A_STAGE: usize = 4;
const A_DPI: usize = 0x0C;
const SLOTS: usize = 8;
const SHOWN: usize = 6;
/// Shown for a value Wispmouse cannot show (polling above 1000 Hz, stage 7/8, DPI outside the proven encoding);
/// in a request it means "keep what the mouse has".
const KEEP: u8 = 0;

// Noir M1 only: the fields Noir's app writes next to the ones above, each a [v, 0x55-v] pair of its own
const PROFILE_READ: u8 = 0x0E;
const PROFILE_SET: u8 = 0x0F;
const PROFILES: u8 = 4;
/// Config.ini `DPIMaxGrade 7`: the app sets 1..7 stages, so an eighth is never shown or written.
const NOIR_STAGES: usize = 7;
const A_COLOR: usize = 0x2C; // [r, g, b, check] per stage
const A_EFFECT: usize = 0x4C;
const A_BRIGHT: usize = 0x4E;
const A_SPEED: usize = 0x50;
const A_LIGHT_ON: usize = 0x52;
const A_DEBOUNCE: usize = 0xA9;
const DEBOUNCE_MAX: u8 = 20;
/// sensorPowerSavingMode: 0 low power, 1 high performance.
const A_SENSOR_MODE: usize = 0xB9;
/// (Settings.extras key, address), in CS_ProtocolDataCompareUpdate's order: silenceHeight (LOD), motionSyncEnable,
/// allLedOffTime, linearCorrection, rippleControl, moveOffLedEnable, sensorCustomSleepTimeEnable, sensorSleepTime,
/// sensorPowerSavingMode. Which of them a model has is in its caps.
const EXTRAS: [(&str, usize); 9] = [
    ("lod", 0x0A),
    ("motion_sync", 0xAB),
    ("light_off_time", 0xAD),
    ("angle_snap", 0xAF),
    ("ripple", 0xB1),
    ("light_off_moving", 0xB3),
    ("performance", 0xB5),
    ("performance_time", 0xB7),
    ("sensor_mode", A_SENSOR_MODE),
];
/// Brightness slider 1..10 (ValueConvert.DPIIndexToBrightness); the speed slider's 1..5 is stored as it is.
const BRIGHT: [u8; 10] = [16, 30, 60, 90, 128, 150, 180, 210, 230, 255];
const SPEED_MAX: u8 = 5;
/// The app gives every key its own macro, stored in the slot with the key's number: slots 0..5, and a button plays no
/// other slot here (whether the mouse would is not proven).
const MACRO_SLOTS: usize = 6;
const MACRO_END: usize = 0x300 + keys::MACRO_LEN * MACRO_SLOTS;
/// Status event bit: the mouse switched to another profile.
const EV_PROFILE: u8 = 0x04;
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
    /// `caps` of a mouse that says it has no onboard profiles; otherwise the same as `caps`.
    single: &'static Caps,
    /// Buttons, macros, light, profiles and the sensor fields its app has a control for (a Noir, or one Fantech model).
    full: bool,
    /// One model only (CID, MID): a Fantech model group, taken once the base group identified the mouse.
    only: Option<(u8, u8)>,
    /// The model groups of a Fantech base group.
    models: &'static [&'static Group],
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
    fantech(13, 6, "Fantech Blake S", Sensor::P3311, 12000),
    fantech(13, 7, "Fantech Kanata S", Sensor::P3311, 12000),
    fantech(13, 10, "Fantech Aria E", Sensor::P3311, 12000),
    fantech(13, 2, "Fantech Blake Wireless", Sensor::P3325, 10000),
    fantech(13, 3, "Fantech Crypto Wireless", Sensor::P3325, 10000),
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
        onboard: super::NO_ONBOARD,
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

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The app's button menu (key combinations and macros are chosen elsewhere). It has no profile switch (09) and no light
/// switch (08). A DPI lock (0A) holds the sensor's own code of the DPI, so the two models differ there; the M1 Lite menu
/// also lists 100 DPI, which its sensor table does not have.
static ACTIONS_M1NEX: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 3, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 3, 2, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Kunci DPI 200", [RAW_BUTTON, 0x0A, T3311[3], 0]),
    action("DPI", "Kunci DPI 300", [RAW_BUTTON, 0x0A, T3311[5], 0]),
    action("DPI", "Kunci DPI 400", [RAW_BUTTON, 0x0A, T3311[7], 0]),
    action("DPI", "Kunci DPI 500", [RAW_BUTTON, 0x0A, T3311[9], 0]),
    action("DPI", "Kunci DPI 600", [RAW_BUTTON, 0x0A, T3311[11], 0]),
    action("DPI", "Kunci DPI 700", [RAW_BUTTON, 0x0A, T3311[13], 0]),
    action("DPI", "Kunci DPI 800", [RAW_BUTTON, 0x0A, T3311[15], 0]),
    action("DPI", "Kunci DPI 900", [RAW_BUTTON, 0x0A, T3311[17], 0]),
    action("DPI", "Kunci DPI 1000", [RAW_BUTTON, 0x0A, T3311[19], 0]),
    action("DPI", "Kunci DPI 1100", [RAW_BUTTON, 0x0A, T3311[21], 0]),
    action("DPI", "Kunci DPI 1200", [RAW_BUTTON, 0x0A, T3311[23], 0]),
    // interval 10..255 ms, clicks 0..3 (0 = while held)
    action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, 50 ms)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, 50 ms)", [RAW_BUTTON, 4, 50, 3]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: maju", [0x30, 0x25, 2, 0]),
    action("Media", "Browser: berhenti", [0x30, 0x26, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Browser: favorit", [0x30, 0x2A, 2, 0]),
    action("Khusus", "Ganti polling rate", [RAW_BUTTON, 7, 0, 0]),
];
static ACTIONS_M1LITE: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 3, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 3, 2, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Kunci DPI 200", [RAW_BUTTON, 0x0A, T3325[0], 0]),
    action("DPI", "Kunci DPI 300", [RAW_BUTTON, 0x0A, T3325[1], 0]),
    action("DPI", "Kunci DPI 400", [RAW_BUTTON, 0x0A, T3325[2], 0]),
    action("DPI", "Kunci DPI 500", [RAW_BUTTON, 0x0A, T3325[3], 0]),
    action("DPI", "Kunci DPI 600", [RAW_BUTTON, 0x0A, T3325[4], 0]),
    action("DPI", "Kunci DPI 700", [RAW_BUTTON, 0x0A, T3325[5], 0]),
    action("DPI", "Kunci DPI 800", [RAW_BUTTON, 0x0A, T3325[6], 0]),
    action("DPI", "Kunci DPI 900", [RAW_BUTTON, 0x0A, T3325[7], 0]),
    action("DPI", "Kunci DPI 1000", [RAW_BUTTON, 0x0A, T3325[8], 0]),
    action("DPI", "Kunci DPI 1100", [RAW_BUTTON, 0x0A, T3325[9], 0]),
    action("DPI", "Kunci DPI 1200", [RAW_BUTTON, 0x0A, T3325[10], 0]),
    // interval 10..255 ms, clicks 0..3 (0 = while held)
    action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, 50 ms)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, 50 ms)", [RAW_BUTTON, 4, 50, 3]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: maju", [0x30, 0x25, 2, 0]),
    action("Media", "Browser: berhenti", [0x30, 0x26, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Browser: favorit", [0x30, 0x2A, 2, 0]),
    action("Khusus", "Ganti polling rate", [RAW_BUTTON, 7, 0, 0]),
];

const fn noir_onboard(button_actions: &'static [ButtonAction], profiles: u8) -> Onboard {
    Onboard {
        lighting: Some(Lighting {
            stage_colors: true,
            effects: &[(0, "Mati"), (1, "Menyala"), (2, "Berkedip")],
            brightness: (1, BRIGHT.len() as u8),
            speed: (1, SPEED_MAX),
        }),
        remappable: &[1, 2, 3, 4, 5],
        button_actions,
        macro_slots: MACRO_SLOTS as u8,
        macro_min_events: 2,
        macro_max_events: keys::MACRO_MAX_EVENTS as u8,
        macro_max_delay: u16::MAX,
        macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE, keys::MACRO_MODE_ANY],
        macro_max_count: 250,
        macro_readable: true,
        macro_slot_is_button: true,
        combo_max_keys: 3,
        stages_editable: true,
        profiles,
        ..super::NO_ONBOARD
    }
}

/// What the app offers on a PAW3311 (`SENSOR_*` lists of driver_sensor.h); a PAW3325 has none of it, and neither has
/// motion sync or a lift-off choice. 0xB5 / 0xB7 are labelled "Sleep Mode" in the M1 Nex app and "Peak Performance" in
/// the M1 Lite one; both describe it as "sensor is in maximum performance mode".
static EXTRAS_M1NEX: &[Extra] = &[
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
    Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
    Extra {
        key: "performance_time",
        label: "Durasi performa tinggi",
        options: &[
            (3, "30 dtk"), (6, "1 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt"), (120, "20 mnt"), (150, "25 mnt"),
            (180, "30 mnt"), (210, "35 mnt"), (240, "40 mnt"),
        ],
    },
];

/// Noir M1 Nex (Config.ini: M_PID F500, D_PID F501, ShowBatteryValue 1).
const fn m1nex(profiles: u8) -> Caps {
    Caps {
        official_app: Some("Noir"),
        max_stages: NOIR_STAGES as u8,
        debounce_max: DEBOUNCE_MAX,
        buttons: true,
        macros: true,
        extras: EXTRAS_M1NEX,
        onboard: noir_onboard(ACTIONS_M1NEX, profiles),
        ..caps("noir-m1nex", "Noir M1 Nex", &["Noir M1 Nex"], (50, 12000, 50), RANGES_M1NEX, &[(VID, 0xF500), (VID, 0xF501)])
    }
}
/// Noir M1 Lite (same ids; ShowBatteryValue 0: the official app shows no battery, so neither does Wispmouse and the
/// battery query is never sent).
const fn m1lite(profiles: u8) -> Caps {
    Caps {
        official_app: Some("Noir"),
        battery: false,
        max_stages: NOIR_STAGES as u8,
        debounce_max: DEBOUNCE_MAX,
        buttons: true,
        macros: true,
        onboard: noir_onboard(ACTIONS_M1LITE, profiles),
        ..caps("noir-m1lite", "Noir M1 Lite", &["Noir M1 Lite"], (200, 10000, 100), RANGES_M1LITE, &[(VID, 0xF500), (VID, 0xF501)])
    }
}
pub static CAPS_NOIR_M1NEX: Caps = m1nex(PROFILES);
static CAPS_NOIR_M1NEX_SINGLE: Caps = m1nex(0);
pub static CAPS_NOIR_M1LITE: Caps = m1lite(PROFILES);
static CAPS_NOIR_M1LITE_SINGLE: Caps = m1lite(0);

/// Dongle PIDs (Config.ini `ReceiverPID`); every other PID is a cable.
const RECEIVERS: &[(u16, u16)] = &[(VID, 0xF501), (VID, 0xF512), (VID, 0xF520), (VID, 0xF523), (VID, 0xF535), (VID, 0xF537)];

pub static FANTECH_3395: Group = Group {
    caps: &CAPS_3395,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_3395,
    full: false,
    only: None,
    models: MODELS_3395,
};
pub static FANTECH_3311: Group = Group {
    caps: &CAPS_3311,
    brand: Brand::Fantech,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_3311,
    full: false,
    only: None,
    models: MODELS_3311,
};
pub static FANTECH_3325: Group = Group {
    caps: &CAPS_3325,
    brand: Brand::Fantech,
    sensor: Sensor::P3325,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_3325,
    full: false,
    only: None,
    models: MODELS_3325,
};
pub static NOIR_M1NEX: Group = Group {
    caps: &CAPS_NOIR_M1NEX,
    brand: Brand::Noir,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: Some(EXT_M1NEX),
    single: &CAPS_NOIR_M1NEX_SINGLE,
    full: true,
    only: None,
    models: &[],
};
pub static NOIR_M1LITE: Group = Group {
    caps: &CAPS_NOIR_M1LITE,
    brand: Brand::Noir,
    sensor: Sensor::P3325,
    receivers: RECEIVERS,
    ext: Some(EXT_M1LITE),
    single: &CAPS_NOIR_M1LITE_SINGLE,
    full: true,
    only: None,
    models: &[],
};

// ---------- Fantech models: full settings ----------
const RANGES_ARIA2: &[DpiRange] = &[DpiRange { min: 50, max: 26000, step: 50 }];
// Each Fantech package (fantechworld.com, "Mouse Drive Beta") was read statically: its Config.ini, driver_sensor.h,
// language file and HIDUsb.dll. Every one writes the same flash fields as Noir's (CS_ProtocolDataCompareUpdate);
// the Blake S, Blake Wireless, Crypto Wireless, Helios II, Helios II Pro and Teevolution libraries are byte for byte
// Noir M1 Lite's. A DPI lock holds the sensor's code of the DPI it names; the menus of the newer builds also list 100.
// The PAW3311 and PAW3325 models have Noir's second DPIRange (Config.ini `DPIRange`; `DPIControl.ValueToDPI` is the same
// code in all their apps), so their groups carry `EXT_M1NEX` / `EXT_M1LITE`.
static ACTIONS_FT_3395_100: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 3, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 3, 2, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Kunci DPI 100", [RAW_BUTTON, 0x0A, 1, 0]),
    action("DPI", "Kunci DPI 200", [RAW_BUTTON, 0x0A, 3, 0]),
    action("DPI", "Kunci DPI 300", [RAW_BUTTON, 0x0A, 5, 0]),
    action("DPI", "Kunci DPI 400", [RAW_BUTTON, 0x0A, 7, 0]),
    action("DPI", "Kunci DPI 500", [RAW_BUTTON, 0x0A, 9, 0]),
    action("DPI", "Kunci DPI 600", [RAW_BUTTON, 0x0A, 11, 0]),
    action("DPI", "Kunci DPI 700", [RAW_BUTTON, 0x0A, 13, 0]),
    action("DPI", "Kunci DPI 800", [RAW_BUTTON, 0x0A, 15, 0]),
    action("DPI", "Kunci DPI 900", [RAW_BUTTON, 0x0A, 17, 0]),
    action("DPI", "Kunci DPI 1000", [RAW_BUTTON, 0x0A, 19, 0]),
    action("DPI", "Kunci DPI 1100", [RAW_BUTTON, 0x0A, 21, 0]),
    action("DPI", "Kunci DPI 1200", [RAW_BUTTON, 0x0A, 23, 0]),
    // interval 10..255 ms, clicks 0..3 (0 = while held)
action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, 50 ms)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, 50 ms)", [RAW_BUTTON, 4, 50, 3]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: maju", [0x30, 0x25, 2, 0]),
    action("Media", "Browser: berhenti", [0x30, 0x26, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Browser: favorit", [0x30, 0x2A, 2, 0]),
    action("Khusus", "Ganti polling rate", [RAW_BUTTON, 7, 0, 0]),
];
static ACTIONS_FT_3395: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 3, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 3, 2, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Kunci DPI 200", [RAW_BUTTON, 0x0A, 3, 0]),
    action("DPI", "Kunci DPI 300", [RAW_BUTTON, 0x0A, 5, 0]),
    action("DPI", "Kunci DPI 400", [RAW_BUTTON, 0x0A, 7, 0]),
    action("DPI", "Kunci DPI 500", [RAW_BUTTON, 0x0A, 9, 0]),
    action("DPI", "Kunci DPI 600", [RAW_BUTTON, 0x0A, 11, 0]),
    action("DPI", "Kunci DPI 700", [RAW_BUTTON, 0x0A, 13, 0]),
    action("DPI", "Kunci DPI 800", [RAW_BUTTON, 0x0A, 15, 0]),
    action("DPI", "Kunci DPI 900", [RAW_BUTTON, 0x0A, 17, 0]),
    action("DPI", "Kunci DPI 1000", [RAW_BUTTON, 0x0A, 19, 0]),
    action("DPI", "Kunci DPI 1100", [RAW_BUTTON, 0x0A, 21, 0]),
    action("DPI", "Kunci DPI 1200", [RAW_BUTTON, 0x0A, 23, 0]),
    // interval 10..255 ms, clicks 0..3 (0 = while held)
action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, 50 ms)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, 50 ms)", [RAW_BUTTON, 4, 50, 3]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: maju", [0x30, 0x25, 2, 0]),
    action("Media", "Browser: berhenti", [0x30, 0x26, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Browser: favorit", [0x30, 0x2A, 2, 0]),
    action("Khusus", "Ganti polling rate", [RAW_BUTTON, 7, 0, 0]),
];
static ACTIONS_FT_3311_100: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 3, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 3, 2, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Kunci DPI 100", [RAW_BUTTON, 0x0A, T3311[1], 0]),
    action("DPI", "Kunci DPI 200", [RAW_BUTTON, 0x0A, T3311[3], 0]),
    action("DPI", "Kunci DPI 300", [RAW_BUTTON, 0x0A, T3311[5], 0]),
    action("DPI", "Kunci DPI 400", [RAW_BUTTON, 0x0A, T3311[7], 0]),
    action("DPI", "Kunci DPI 500", [RAW_BUTTON, 0x0A, T3311[9], 0]),
    action("DPI", "Kunci DPI 600", [RAW_BUTTON, 0x0A, T3311[11], 0]),
    action("DPI", "Kunci DPI 700", [RAW_BUTTON, 0x0A, T3311[13], 0]),
    action("DPI", "Kunci DPI 800", [RAW_BUTTON, 0x0A, T3311[15], 0]),
    action("DPI", "Kunci DPI 900", [RAW_BUTTON, 0x0A, T3311[17], 0]),
    action("DPI", "Kunci DPI 1000", [RAW_BUTTON, 0x0A, T3311[19], 0]),
    action("DPI", "Kunci DPI 1100", [RAW_BUTTON, 0x0A, T3311[21], 0]),
    action("DPI", "Kunci DPI 1200", [RAW_BUTTON, 0x0A, T3311[23], 0]),
    // interval 10..255 ms, clicks 0..3 (0 = while held)
action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, 50 ms)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, 50 ms)", [RAW_BUTTON, 4, 50, 3]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: maju", [0x30, 0x25, 2, 0]),
    action("Media", "Browser: berhenti", [0x30, 0x26, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Browser: favorit", [0x30, 0x2A, 2, 0]),
    action("Khusus", "Ganti polling rate", [RAW_BUTTON, 7, 0, 0]),
];

/// Lift-off distance on a PAW3395 (`customComboBox_LOD`; the app drops 0.7 mm for any sensor but a 3950).
const LOD_3395: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
/// `customComboBox_FullPerformance` of the newer builds (1.0.0.42 / 1.0.0.43 / 1.2.0.43).
const PERF_NEW: &[(u16, &str)] = &[(3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt")];
/// The same list in the 1.0.0.4 builds (Helios II, Helios II Pro, Teevolution), as Noir M1 Nex's.
const PERF_OLD: &[(u16, &str)] = &[
    (3, "30 dtk"), (6, "1 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt"), (120, "20 mnt"), (150, "25 mnt"),
    (180, "30 mnt"), (210, "35 mnt"), (240, "40 mnt"),
];
/// Blake S: its list holds one time only.
const PERF_BLAKE_S: &[(u16, &str)] = &[(6, "1 mnt")];

/// `customComboBox_PowerSaveTime` (MouseConfig.allLedOffTime), in 10 s units; the same list in every Fantech build.
const LIGHT_OFF: &[(u16, &str)] = &[
    (1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt"), (120, "20 mnt"),
    (150, "25 mnt"), (180, "30 mnt"), (210, "35 mnt"), (240, "40 mnt"),
];
/// Light page (`DisplayLight 1`; with 0 the app removes the page, and only the newer builds put the timer on the
/// settings page instead, `CustomSetting.UpdateUI` → `UC_Light`).
const X_LIGHT_OFF_TIME: Extra = Extra { key: "light_off_time", label: "Lampu mati setelah diam", options: LIGHT_OFF };
const X_LIGHT_OFF_MOVING: Extra = Extra { key: "light_off_moving", label: "Lampu mati saat bergerak", options: TOGGLE };

/// The `_3In1` sensor page (Config.ini `XIn1 3`) with what driver_sensor.h gives the sensor: PAW3395 everything,
/// PAW3311 no LOD and no motion sync. The PAW3325 models use the `_2In1` page, which has none of these.
macro_rules! sensor_page {
    (3395, $perf:expr) => {
        &[
            Extra { key: "lod", label: "Lift-off distance", options: LOD_3395 },
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
            Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
            Extra { key: "performance_time", label: "Durasi performa tinggi", options: $perf },
        ]
    };
    (3311, $perf:expr $(, $x:expr)*) => {
        &[
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
            Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
            Extra { key: "performance_time", label: "Durasi performa tinggi", options: $perf },
            $($x,)*
        ]
    };
}

/// A Fantech model's caps: `base` with the model's name, stages (`DPIMaxGrade`), battery (`ShowBatteryValue`), DPI
/// light (`SensorUI[2]`: 0 = stage colours only), button menu and sensor page.
const fn fantech_full(
    base: &'static Caps,
    name: &'static str,
    models: &'static [&'static str],
    stages: u8,
    battery: bool,
    effects: bool,
    actions: &'static [ButtonAction],
    extras: &'static [Extra],
    dpi_ranges: &'static [DpiRange],
    profiles: u8,
) -> Caps {
    let mut onboard = noir_onboard(actions, profiles);
    if !effects {
        onboard.lighting = Some(Lighting { stage_colors: true, effects: &[], brightness: (0, 0), speed: (0, 0) });
    }
    Caps {
        name,
        models,
        max_stages: stages,
        battery,
        debounce_max: DEBOUNCE_MAX,
        buttons: true,
        macros: true,
        extras,
        // the upper end of the model's DPIRange (Config.ini)
        dpi_max: if dpi_ranges.is_empty() { base.dpi_max } else { dpi_ranges[dpi_ranges.len() - 1].max },
        dpi_ranges,
        onboard,
        ..*base
    }
}
/// The ids OpenMouse (AGPL-3.0, fantech/index.ts @f9aa90b) lists the Helios II Pro's 2000 / 4000 Hz on.
const FAST_PIDS: [u16; 2] = [0xF521, 0xF523];
const RATES_4K: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];

/// Fastest polling of a link, from the type byte of the CheckPsd reply (OpenMouse pulsar-hid.ts readDeviceInfo).
fn link_max_hz(t: u8) -> u16 {
    match t {
        1 | 3 | 5 => 4000,
        4 => 2000,
        _ => 1000,
    }
}

const fn with_4k(c: Caps) -> Caps {
    Caps { rates_hz: &RATES_4K, ..c }
}

static CAPS_FT_HELIOS2PRO: Caps = with_4k(fantech_full(&CAPS_3395, "Fantech Helios II Pro", &["Fantech Helios II Pro"], 4, false, true, ACTIONS_FT_3395, sensor_page!(3395, PERF_OLD), RANGES_3395, PROFILES));
static CAPS_FT_HELIOS2PRO_SINGLE: Caps = with_4k(fantech_full(&CAPS_3395, "Fantech Helios II Pro", &["Fantech Helios II Pro"], 4, false, true, ACTIONS_FT_3395, sensor_page!(3395, PERF_OLD), RANGES_3395, 0));
static FT_HELIOS2PRO: Group = Group {
    caps: &CAPS_FT_HELIOS2PRO,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FT_HELIOS2PRO_SINGLE,
    full: true,
    only: Some((13, 1)),
    models: &[],
};
static CAPS_FT_TEEVOLUTION: Caps = fantech_full(&CAPS_3395, "Fantech Teevolution Helios II Pro", &["Fantech Teevolution Helios II Pro"], 4, false, true, ACTIONS_FT_3395, sensor_page!(3395, PERF_OLD), RANGES_3395, PROFILES);
static CAPS_FT_TEEVOLUTION_SINGLE: Caps = fantech_full(&CAPS_3395, "Fantech Teevolution Helios II Pro", &["Fantech Teevolution Helios II Pro"], 4, false, true, ACTIONS_FT_3395, sensor_page!(3395, PERF_OLD), RANGES_3395, 0);
static FT_TEEVOLUTION: Group = Group {
    caps: &CAPS_FT_TEEVOLUTION,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FT_TEEVOLUTION_SINGLE,
    full: true,
    only: Some((14, 1)),
    models: &[],
};
static CAPS_FT_HELIOS2: Caps = fantech_full(&CAPS_3395, "Fantech Helios II", &["Fantech Helios II"], 4, false, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_OLD), RANGES_3395, PROFILES);
static CAPS_FT_HELIOS2_SINGLE: Caps = fantech_full(&CAPS_3395, "Fantech Helios II", &["Fantech Helios II"], 4, false, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_OLD), RANGES_3395, 0);
static FT_HELIOS2: Group = Group {
    caps: &CAPS_FT_HELIOS2,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FT_HELIOS2_SINGLE,
    full: true,
    only: Some((13, 4)),
    models: &[],
};
static CAPS_FT_HELIOS2PROS: Caps = fantech_full(&CAPS_3395, "Fantech Helios II Pro S", &["Fantech Helios II Pro S"], 4, false, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_NEW), RANGES_3395, PROFILES);
static CAPS_FT_HELIOS2PROS_SINGLE: Caps = fantech_full(&CAPS_3395, "Fantech Helios II Pro S", &["Fantech Helios II Pro S"], 4, false, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_NEW), RANGES_3395, 0);
static FT_HELIOS2PROS: Group = Group {
    caps: &CAPS_FT_HELIOS2PROS,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FT_HELIOS2PROS_SINGLE,
    full: true,
    only: Some((13, 5)),
    models: &[],
};
static CAPS_FT_ARIA2PRO: Caps = fantech_full(&CAPS_3395, "Fantech Aria II Pro", &["Fantech Aria II Pro"], 4, true, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_NEW), RANGES_ARIA2, PROFILES);
static CAPS_FT_ARIA2PRO_SINGLE: Caps = fantech_full(&CAPS_3395, "Fantech Aria II Pro", &["Fantech Aria II Pro"], 4, true, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_NEW), RANGES_ARIA2, 0);
static FT_ARIA2PRO: Group = Group {
    caps: &CAPS_FT_ARIA2PRO,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FT_ARIA2PRO_SINGLE,
    full: true,
    only: Some((13, 8)),
    models: &[],
};
static CAPS_FT_ARIA2: Caps = fantech_full(&CAPS_3395, "Fantech Aria II", &["Fantech Aria II"], 4, true, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_NEW), RANGES_ARIA2, PROFILES);
static CAPS_FT_ARIA2_SINGLE: Caps = fantech_full(&CAPS_3395, "Fantech Aria II", &["Fantech Aria II"], 4, true, true, ACTIONS_FT_3395_100, sensor_page!(3395, PERF_NEW), RANGES_ARIA2, 0);
static FT_ARIA2: Group = Group {
    caps: &CAPS_FT_ARIA2,
    brand: Brand::Fantech,
    sensor: Sensor::P3395,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FT_ARIA2_SINGLE,
    full: true,
    only: Some((13, 9)),
    models: &[],
};
static CAPS_FT_BLAKES: Caps = fantech_full(&CAPS_3311, "Fantech Blake S", &["Fantech Blake S"], 7, true, true, ACTIONS_M1NEX, sensor_page!(3311, PERF_BLAKE_S), RANGES_M1NEX, PROFILES);
static CAPS_FT_BLAKES_SINGLE: Caps = fantech_full(&CAPS_3311, "Fantech Blake S", &["Fantech Blake S"], 7, true, true, ACTIONS_M1NEX, sensor_page!(3311, PERF_BLAKE_S), RANGES_M1NEX, 0);
static FT_BLAKES: Group = Group {
    caps: &CAPS_FT_BLAKES,
    brand: Brand::Fantech,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: Some(EXT_M1NEX),
    single: &CAPS_FT_BLAKES_SINGLE,
    full: true,
    only: Some((13, 6)),
    models: &[],
};
static CAPS_FT_KANATAS: Caps = fantech_full(&CAPS_3311, "Fantech Kanata S", &["Fantech Kanata S"], 5, true, true, ACTIONS_FT_3311_100, sensor_page!(3311, PERF_NEW, X_LIGHT_OFF_TIME, X_LIGHT_OFF_MOVING), RANGES_M1NEX, PROFILES);
static CAPS_FT_KANATAS_SINGLE: Caps = fantech_full(&CAPS_3311, "Fantech Kanata S", &["Fantech Kanata S"], 5, true, true, ACTIONS_FT_3311_100, sensor_page!(3311, PERF_NEW, X_LIGHT_OFF_TIME, X_LIGHT_OFF_MOVING), RANGES_M1NEX, 0);
static FT_KANATAS: Group = Group {
    caps: &CAPS_FT_KANATAS,
    brand: Brand::Fantech,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: Some(EXT_M1NEX),
    single: &CAPS_FT_KANATAS_SINGLE,
    full: true,
    only: Some((13, 7)),
    models: &[],
};
static CAPS_FT_ARIAE: Caps = fantech_full(&CAPS_3311, "Fantech Aria E", &["Fantech Aria E (kabel)"], 4, true, true, ACTIONS_FT_3311_100, sensor_page!(3311, PERF_NEW, X_LIGHT_OFF_TIME), RANGES_M1NEX, PROFILES);
static CAPS_FT_ARIAE_SINGLE: Caps = fantech_full(&CAPS_3311, "Fantech Aria E", &["Fantech Aria E (kabel)"], 4, true, true, ACTIONS_FT_3311_100, sensor_page!(3311, PERF_NEW, X_LIGHT_OFF_TIME), RANGES_M1NEX, 0);
static FT_ARIAE: Group = Group {
    caps: &CAPS_FT_ARIAE,
    brand: Brand::Fantech,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: Some(EXT_M1NEX),
    single: &CAPS_FT_ARIAE_SINGLE,
    full: true,
    only: Some((13, 10)),
    models: &[],
};
static CAPS_FT_BLAKEW: Caps = fantech_full(&CAPS_3325, "Fantech Blake Wireless", &["Fantech Blake Wireless"], 7, false, true, ACTIONS_M1LITE, &[], RANGES_M1LITE, PROFILES);
static CAPS_FT_BLAKEW_SINGLE: Caps = fantech_full(&CAPS_3325, "Fantech Blake Wireless", &["Fantech Blake Wireless"], 7, false, true, ACTIONS_M1LITE, &[], RANGES_M1LITE, 0);
static FT_BLAKEW: Group = Group {
    caps: &CAPS_FT_BLAKEW,
    brand: Brand::Fantech,
    sensor: Sensor::P3325,
    receivers: RECEIVERS,
    ext: Some(EXT_M1LITE),
    single: &CAPS_FT_BLAKEW_SINGLE,
    full: true,
    only: Some((13, 2)),
    models: &[],
};
static CAPS_FT_CRYPTOW: Caps = fantech_full(&CAPS_3325, "Fantech Crypto Wireless", &["Fantech Crypto Wireless"], 5, false, false, ACTIONS_M1LITE, &[X_LIGHT_OFF_TIME, X_LIGHT_OFF_MOVING], RANGES_M1LITE, PROFILES);
static CAPS_FT_CRYPTOW_SINGLE: Caps = fantech_full(&CAPS_3325, "Fantech Crypto Wireless", &["Fantech Crypto Wireless"], 5, false, false, ACTIONS_M1LITE, &[X_LIGHT_OFF_TIME, X_LIGHT_OFF_MOVING], RANGES_M1LITE, 0);
static FT_CRYPTOW: Group = Group {
    caps: &CAPS_FT_CRYPTOW,
    brand: Brand::Fantech,
    sensor: Sensor::P3325,
    receivers: RECEIVERS,
    ext: Some(EXT_M1LITE),
    single: &CAPS_FT_CRYPTOW_SINGLE,
    full: true,
    only: Some((13, 3)),
    models: &[],
};
// ---------- family: models on USB ids no driver lists ----------
// Config collection: usage page 0xFF02, usage 2, report 8 (Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253:
// src/lamzu/atlantis.ts LAMZU_ATLANTIS_USAGE_PAGE / LAMZU_ATLANTIS_USAGE, src/drivers/lamzu-atlantis/hid.ts
// hasConfigCollection, which src/drivers/noir/m1-nex-hid.ts uses on a Noir M1-NEX read on hardware). The Fantech
// models run the same HIDUsb library. A mouse there is identified by ONLINE + CHECK_PSD (read-only, the official
// app's first requests); only the Fantech CIDs (13, 14) and Noir's (22) are taken, every other CID is left alone.
const FAMILY_PAGE: u16 = 0xFF02;
static FAMILY: [(u16, u16); 1] = [(VID, FAMILY_PAGE)];
const FANTECH_CIDS: [u8; 2] = [13, 14];
const NOIR_CID: u8 = 22;

/// Caps of a Fantech or Noir mouse whose CID/MID is in no Config.ini read: polling and the active stage only. Its DPI
/// encoding depends on a sensor that is not known, so DPI is shown as unknown and never written; no stage count,
/// debounce, extras, buttons, macros, light or profiles.
const fn basic_caps(id: &'static str, name: &'static str) -> Caps {
    let mut c = caps(id, name, &[], (50, 5000, 50), &[], &[]);
    // DPI is never written: the window locks it and presets keep the mouse's own
    c.onboard.dpi_readonly = true;
    c
}
static CAPS_FANTECH_BASIC: Caps = basic_caps("fantech-basic", "Fantech (model belum dikenal)");
static CAPS_NOIR_BASIC: Caps = basic_caps("noir-basic", "Noir (model belum dikenal)");
pub static FANTECH_BASIC: Group = Group {
    caps: &CAPS_FANTECH_BASIC,
    brand: Brand::Fantech,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_FANTECH_BASIC,
    full: false,
    only: None,
    models: &[],
};
pub static NOIR_BASIC: Group = Group {
    caps: &CAPS_NOIR_BASIC,
    brand: Brand::Noir,
    sensor: Sensor::P3311,
    receivers: RECEIVERS,
    ext: None,
    single: &CAPS_NOIR_BASIC,
    full: false,
    only: None,
    models: &[],
};

// ---------- other brands on the same report-8 transport ----------
// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/zaopin/index.ts, src/drivers/zaopin/hid.ts,
// src/drivers/gravastar/hid.ts, products.ts, src/scyrox/index.ts, src/drivers/scyrox/hid.ts, src/teevolution/index.ts,
// src/drivers/teevolution/hid.ts. Only what their code shows to be the same bytes as here: CID/MID by CheckPsd,
// polling 125..1000, active stage and the 4-byte DPI records at 0x0C, up to 26000 (linear, flags only the high bits).

/// A brand's ids, CID and MIDs (empty = any MID), and the group that drives it.
struct Guest {
    pids: &'static [u16],
    cid: u8,
    mids: &'static [u8],
    group: &'static Group,
}

const fn guest_caps(id: &'static str, name: &'static str) -> Caps {
    Caps { max_stages: SHOWN as u8, ..caps(id, name, &[], (50, 26000, 50), RANGES_GUEST, &[]) }
}
const RANGES_GUEST: &[DpiRange] = &[DpiRange { min: 50, max: 26000, step: 50 }];
const fn guest_group(caps: &'static Caps, receivers: &'static [(u16, u16)]) -> Group {
    Group { caps, brand: Brand::Fantech, sensor: Sensor::P3395, receivers, ext: None, single: caps, full: false, only: None, models: &[] }
}

static CAPS_ZAOPIN: Caps = guest_caps("zaopin", "Zaopin");
static CAPS_GRAVASTAR: Caps = guest_caps("gravastar", "GravaStar");
static CAPS_SCYROX: Caps = guest_caps("scyrox-v8", "Scyrox V8 / V6");
static CAPS_TEEVOLUTION: Caps = guest_caps("teevolution", "Teevolution");
static ZAOPIN: Group = guest_group(&CAPS_ZAOPIN, &[(VID, 0xF524), (VID, 0xF527)]);
static GRAVASTAR: Group = guest_group(&CAPS_GRAVASTAR, &[(VID, 0xF54B), (VID, 0xF575), (VID, 0xF548), (VID, 0xF577)]);
static SCYROX: Group = guest_group(&CAPS_SCYROX, &[(VID, 0xF5F7)]);
static TEEVOLUTION: Group = guest_group(&CAPS_TEEVOLUTION, RECEIVERS);

static GUESTS: [Guest; 4] = [
    // MID 9 (Z11, PAW3311 table) is left out, as in OpenMouse
    Guest { pids: &[0xF524, 0xF526, 0xF527], cid: 7, mids: &[1, 2, 3, 4, 5, 6, 11], group: &ZAOPIN },
    Guest { pids: &[0xF54B, 0xF575, 0xF548, 0xF577, 0xF576, 0xF549], cid: 18, mids: &[1, 2, 3, 4, 5], group: &GRAVASTAR },
    // V8 and V6 only: the V8S keeps its stages elsewhere (and F515/F517 belong to another driver)
    Guest { pids: &[0xF5F6, 0xF5F7], cid: 0x3E, mids: &[1, 10, 11, 2, 12, 13], group: &SCYROX },
    Guest { pids: &[0xF520, 0xF523, 0xF5BB, 0xF522], cid: 14, mids: &[], group: &TEEVOLUTION },
];

fn guest(pid: u16, cid: u8, mid: u8) -> Option<&'static Group> {
    GUESTS.iter().find(|g| g.cid == cid && g.pids.contains(&pid) && (g.mids.is_empty() || g.mids.contains(&mid))).map(|g| g.group)
}

/// A `Mouse` for an unknown CID/MID (kept for the run: a few bytes per model ever seen).
fn unknown_mouse(cid: u8, mid: u8, g: &'static Group) -> &'static Mouse {
    static SEEN: Mutex<Vec<&'static Mouse>> = Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap();
    if let Some(m) = seen.iter().find(|m| (m.cid, m.mid) == (cid, mid)) {
        return m;
    }
    let max_dpi = if g.guest() { g.caps.dpi_max } else { 0 };
    let m: &'static Mouse =
        Box::leak(Box::new(Mouse { cid, mid, name: g.caps.name, brand: g.brand, sensor: g.sensor, max_dpi }));
    seen.push(m);
    m
}

/// Caps of every Fantech model group (taken once CID/MID is known), for the mock export: (model name, caps with
/// profiles). The same model without profiles differs only in `onboard.profiles` (0).
// used by the export_mock_caps test only, so a normal build does not call it
#[cfg_attr(not(test), allow(dead_code))]
pub fn model_caps() -> Vec<(&'static str, &'static Caps)> {
    [MODELS_3395, MODELS_3311, MODELS_3325].iter().flat_map(|m| m.iter()).map(|g| (g.caps.name, g.caps)).collect()
}
static MODELS_3395: &[&Group] = &[&FT_HELIOS2PRO, &FT_TEEVOLUTION, &FT_HELIOS2, &FT_HELIOS2PROS, &FT_ARIA2PRO, &FT_ARIA2];
static MODELS_3311: &[&Group] = &[&FT_BLAKES, &FT_KANATAS, &FT_ARIAE];
static MODELS_3325: &[&Group] = &[&FT_BLAKEW, &FT_CRYPTOW];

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

/// REPORT_RATE code -> 1-based index into `RATES_4K`.
fn rate_idx(code: u8) -> Option<u8> {
    match code {
        8 => Some(1),
        4 => Some(2),
        2 => Some(3),
        1 => Some(4),
        16 => Some(5),
        32 => Some(6),
        _ => None,
    }
}

/// The DPI record address of slot `n`.
fn dpi_addr(n: usize) -> usize {
    A_DPI + 4 * n
}

/// Noir's profile query, or the switch to profile `n` (0-based): `08 0F 00 00 00 01 n` (UsbServer_SetCurrentConfig).
fn req_profile(set: Option<u8>) -> [u8; LEN] {
    let mut f = req_online();
    f[1] = if set.is_some() { PROFILE_SET } else { PROFILE_READ };
    if let Some(n) = set {
        (f[5], f[6]) = (1, n);
    }
    f[16] = check(&f[..16]);
    f
}

/// The only frames this driver sends to every mouse; a Noir group adds `Group::noir_allows`.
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
                (A_RATE, 2) => d[1] == check(&d[..1]) && rate_idx(d[0]).is_some_and(|i| i <= 4),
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
        MICE.iter()
            .find(|m| m.cid == cid && m.mid == mid && m.brand == self.brand && m.sensor == self.sensor)
            .filter(|m| self.only.is_none_or(|o| o == (m.cid, m.mid)))
    }

    /// The group that drives `mouse`: its own model group when this base group has one.
    fn model(&'static self, mouse: &Mouse) -> &'static Group {
        self.models.iter().copied().find(|g| g.only == Some((mouse.cid, mouse.mid))).unwrap_or(self)
    }

    /// DPI record the official app builds for this group's models: the sensor's own encoding, and in the upper
    /// DPIRange (`ext`) the table code of dpi / 2 with the range's flag. None for a DPI it cannot encode.
    pub fn encode_dpi(&self, dpi: u16) -> Option<[u8; 4]> {
        if self.basic() {
            return None;
        }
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
        if self.basic() {
            return None;
        }
        // a guest's flag bits 0 / 4 mean another range on its sensor: unknown here, never reinterpreted
        if self.guest() && r.get(2).is_some_and(|f| f & 0x33 != 0) {
            return None;
        }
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
        (allowed(f) && (f[1] != FLASH_WRITE || f[5] != 4 || self.decode_dpi(&f[6..10]).is_some()))
            || (self.full() && self.noir_allows(f))
            || [16, 32].iter().any(|&c| self.four_k() && *f == req_write(A_RATE, &[c, check(&[c])]))
    }

    fn four_k(&self) -> bool {
        self.caps.rates_hz.len() > 4
    }

    /// A Fantech / Noir mouse of an unknown model (`FANTECH_BASIC` / `NOIR_BASIC`).
    fn guest(&self) -> bool {
        GUESTS.iter().any(|g| std::ptr::eq(self, g.group))
    }

    fn basic(&self) -> bool {
        std::ptr::eq(self, &FANTECH_BASIC) || std::ptr::eq(self, &NOIR_BASIC)
    }

    /// A mouse whose package writes more than polling, stage and DPI (Noir, or an identified Fantech model).
    fn full(&self) -> bool {
        self.full
    }

    /// Stages shown and written: the model's `DPIMaxGrade`.
    fn stages(&self) -> usize {
        if self.full() {
            self.caps.max_stages as usize
        } else {
            SHOWN
        }
    }

    /// The model's app has the DPI light effect, brightness and speed (Config.ini `SensorUI[2]`).
    fn light_effects(&self) -> bool {
        self.caps.onboard.lighting.as_ref().is_some_and(|l| !l.effects.is_empty())
    }

    fn extra_ok(&self, key: &str, v: u16) -> bool {
        self.caps.extras.iter().any(|x| x.key == key && x.accepts(v))
    }

    /// What Noir's app sends beyond `allowed`: the profile query and switch, reads of the shortcuts and macros, and the
    /// fields it has a control for on this model, with the values that control can take.
    fn noir_allows(&self, f: &[u8; LEN]) -> bool {
        let (addr, len) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
        if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) || len > CHUNK {
            return false;
        }
        let end = addr + len;
        if f[1] == FLASH_READ {
            let inside = |a: usize, b: usize| addr >= a && end <= b;
            return len > 0
                && f[6..16].iter().all(|&b| b == 0)
                && (inside(keys::shortcut_addr(0), keys::shortcut_addr(keys::KEY_COUNT)) || inside(keys::macro_addr(0), MACRO_END));
        }
        let d = &f[6..6 + len];
        if f[6 + len..16].iter().any(|&b| b != 0) {
            return false;
        }
        match f[1] {
            PROFILE_READ => addr == 0 && len == 0,
            PROFILE_SET => addr == 0 && len == 1 && d[0] < PROFILES,
            FLASH_WRITE if addr < IMAGE && len == 2 => {
                d[1] == check(&d[..1])
                    && match addr {
                        A_COUNT => (1..=self.stages() as u8).contains(&d[0]),
                        A_EFFECT => self.light_effects() && matches!(d[0], 1 | 2),
                        A_BRIGHT => self.light_effects() && BRIGHT.contains(&d[0]),
                        A_SPEED => self.light_effects() && (1..=SPEED_MAX).contains(&d[0]),
                        A_LIGHT_ON => self.light_effects() && d[0] <= 1,
                        A_DEBOUNCE => d[0] <= DEBOUNCE_MAX,
                        _ => EXTRAS.iter().any(|&(k, a)| a == addr && self.extra_ok(k, d[0] as u16)),
                    }
            }
            // a stage colour, or a button record (never the left button)
            FLASH_WRITE if addr < IMAGE && len == 4 && addr % 4 == 0 && d[3] == check(&d[..3]) => {
                (A_COLOR..A_COLOR + 4 * NOIR_STAGES).contains(&addr)
                    || ((keys::KEYS_ADDR + 4..keys::KEYS_ADDR + keys::KEYS_LEN).contains(&addr) && self.record_ok((addr - keys::KEYS_ADDR) / 4, d))
            }
            // shortcut and macro blocks: 10-byte frames from the start of the block, as the app cuts them. One frame
            // cannot be checked by itself, only its place is.
            FLASH_WRITE if (keys::shortcut_addr(1)..keys::shortcut_addr(keys::KEY_COUNT)).contains(&addr) => {
                let at = addr % 0x20;
                len > 0 && at % CHUNK == 0 && at + len <= keys::SHORTCUT_LEN
            }
            FLASH_WRITE if (keys::macro_addr(0)..MACRO_END).contains(&addr) => {
                let at = (addr - keys::macro_addr(0)) % keys::MACRO_LEN;
                len > 0 && at % CHUNK == 0 && at + len <= keys::MACRO_LEN
            }
            _ => false,
        }
    }

    fn offered(&self, b: &Button) -> bool {
        self.caps.onboard.button_actions.iter().any(|a| a.code == *b)
    }

    /// A record the app can make for button `key` on this model.
    fn record_ok(&self, key: usize, rec: &[u8]) -> bool {
        let mut all = [0u8; keys::KEYS_LEN];
        all[4 * key..4 * key + 4].copy_from_slice(rec);
        let b = Self::decode_buttons(&all, &Default::default())[key];
        rec[..3] == [5, 0, 0] || b[0] != RAW_BUTTON || self.offered(&b)
    }

    /// The six buttons. A macro in a slot other than the button's own is shown as the record it is.
    fn decode_buttons(records: &[u8], shortcuts: &[Vec<u8>; keys::KEY_COUNT]) -> [Button; keys::KEY_COUNT] {
        let mut out = keys::decode_buttons(records, shortcuts);
        for (i, (b, r)) in out.iter_mut().zip(records.chunks_exact(4)).enumerate() {
            if b[0] == 0x70 && b[1] as usize != i {
                *b = [RAW_BUTTON, r[0], r[1], r[2]];
            }
        }
        out
    }

    /// Writes for the buttons of `new` that differ: every record, then the shortcut blocks (the app's order). Err
    /// (nothing to write) for the left button or an action this model's app does not offer.
    fn button_writes(
        &self,
        records: &[u8],
        shortcuts: &[Vec<u8>; keys::KEY_COUNT],
        new: &[Button; keys::KEY_COUNT],
    ) -> Result<Vec<keys::Write>, String> {
        let cur = Self::decode_buttons(records, shortcuts);
        let held = keys::decode_buttons(records, shortcuts);
        let mut out = Vec::new();
        for i in (0..keys::KEY_COUNT).filter(|&i| new[i] != cur[i]) {
            if i == 0 {
                return Err("tombol kiri tidak boleh diubah".into());
            }
            match new[i] {
                [0x70, slot, ..] if slot as usize != i => {
                    return Err(format!("Di mouse ini macro untuk tombol {} harus disimpan di slot {}.", i + 1, i + 1));
                }
                b if b[0] == RAW_BUTTON && !self.offered(&b) => return Err(format!("tombol {}: aksi tombol tidak dikenal", i + 1)),
                // DPI lock: not in the shared codec
                [RAW_BUTTON, 0x0A, p1, p2] => {
                    out.push((keys::KEYS_ADDR + 4 * i, vec![0x0A, p1, p2, check(&[0x0A, p1, p2])]));
                }
                b => {
                    let mut one = held;
                    one[i] = b;
                    out.extend(keys::button_writes(records, shortcuts, &one)?);
                }
            }
        }
        out.sort_by_key(|(a, _)| *a >= keys::shortcut_addr(0));
        Ok(out)
    }

    /// The DPI light in the image; a value the app does not write is None.
    fn parse_light(img: &[u8]) -> Light {
        Light {
            colors: (0..NOIR_STAGES)
                .map(|n| {
                    let c = &img[A_COLOR + 4 * n..A_COLOR + 4 * n + 4];
                    (c[3] == check(&c[..3])).then(|| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
                })
                .collect(),
            effect: match (pair(img, A_LIGHT_ON), pair(img, A_EFFECT)) {
                (Some(0), _) => Some(0),
                (Some(1), Some(e @ 1..=2)) => Some(e),
                _ => None,
            },
            brightness: pair(img, A_BRIGHT).and_then(|v| BRIGHT.iter().position(|&b| b == v)).map(|i| i as u8 + 1),
            speed: pair(img, A_SPEED).filter(|v| (1..=SPEED_MAX).contains(v)),
        }
    }

    /// `img` with the parts of `new` that differ from what it shows. Off only clears the switch, like the app.
    fn patch_light(img: &[u8], new: &Light) -> Result<Vec<u8>, String> {
        let cur = Self::parse_light(img);
        let mut out = img.to_vec();
        if new.colors.len() > NOIR_STAGES {
            return Err(format!("warna lampu maksimal {NOIR_STAGES} stage"));
        }
        for (n, c) in new.colors.iter().enumerate() {
            let Some(c) = c else { continue };
            let hex = c.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            let v = hex.and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| format!("warna {c} tidak valid"))?;
            let [_, r, g, b] = v.to_be_bytes();
            out[A_COLOR + 4 * n..A_COLOR + 4 * n + 4].copy_from_slice(&[r, g, b, check(&[r, g, b])]);
        }
        if let Some(l) = new.brightness.filter(|_| new.brightness != cur.brightness) {
            let v = BRIGHT.get((l as usize).wrapping_sub(1)).ok_or_else(|| format!("kecerahan lampu harus 1..{}", BRIGHT.len()))?;
            put_pair(&mut out, A_BRIGHT, *v);
        }
        if let Some(v) = new.speed.filter(|_| new.speed != cur.speed) {
            if !(1..=SPEED_MAX).contains(&v) {
                return Err(format!("kecepatan lampu harus 1..{SPEED_MAX}"));
            }
            put_pair(&mut out, A_SPEED, v);
        }
        match new.effect.filter(|_| new.effect != cur.effect) {
            None => {}
            Some(0) => put_pair(&mut out, A_LIGHT_ON, 0),
            Some(e @ 1..=2) => {
                put_pair(&mut out, A_EFFECT, e);
                put_pair(&mut out, A_LIGHT_ON, 1);
            }
            Some(e) => return Err(format!("efek lampu {e} tidak dikenal")),
        }
        Ok(out)
    }

    /// Settings shown in the window. A polling, stage or DPI that cannot be shown is `KEEP` (0).
    pub fn parse(&self, img: &[u8]) -> Settings {
        let count = pair(img, A_COUNT).filter(|c| (1..=SLOTS as u8).contains(c)).unwrap_or(SHOWN as u8);
        let dpi_count = count.min(self.stages() as u8);
        let mut dpi = [0u16; crate::protocol::STAGES];
        for (n, d) in dpi.iter_mut().enumerate().take(self.stages()) {
            let a = dpi_addr(n);
            *d = self.decode_dpi(&img[a..a + 4]).unwrap_or(KEEP as u16);
        }
        Settings {
            rate_idx: pair(img, A_RATE).and_then(rate_idx).filter(|&i| i as usize <= self.caps.rates_hz.len()).unwrap_or(KEEP),
            dpi_count,
            active_stage: pair(img, A_STAGE).filter(|&v| v < dpi_count).map_or(KEEP, |v| v + 1),
            dpi,
            scroll_reversed: false,
            debounce_ms: if self.full() { pair(img, A_DEBOUNCE).filter(|&v| v <= DEBOUNCE_MAX).unwrap_or(DEB_KEEP) } else { 0 },
            extras: EXTRAS
                .iter()
                .filter_map(|&(k, a)| pair(img, a).map(u16::from).filter(|&v| self.extra_ok(k, v)).map(|v| (k.to_string(), v)))
                .collect(),
        }
    }

    /// `img` with `new` written in; only fields that differ from what `img` holds are touched. 0 (`KEEP`) in
    /// polling, stage or a DPI keeps the stored value.
    pub fn patch(&self, img: &[u8], new: &Settings, mouse: &Mouse) -> Result<Vec<u8>, String> {
        let cur = self.parse(img);
        let mut out = img.to_vec();
        for n in 0..self.stages() {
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
            let code = if hz > 1000 { (hz / 125) as u8 } else { (1000 / hz) as u8 };
            if pair(img, A_RATE) != Some(code) {
                put_pair(&mut out, A_RATE, code);
            }
        }
        let mut count = cur.dpi_count;
        if self.full() && new.dpi_count != count {
            count = new.dpi_count;
            if !(1..=self.stages() as u8).contains(&count) {
                return Err(format!("jumlah stage DPI harus 1..{}", self.stages()));
            }
            // a stage that comes into use must hold a DPI of this sensor
            if (0..count as usize).any(|n| self.decode_dpi(&out[dpi_addr(n)..dpi_addr(n) + 4]).is_none()) {
                return Err("DPI 0 tidak didukung mouse ini".into());
            }
            put_pair(&mut out, A_COUNT, count);
            // never leave the mouse on a stage it no longer has
            if new.active_stage == KEEP && pair(img, A_STAGE).is_none_or(|s| s >= count) {
                put_pair(&mut out, A_STAGE, count - 1);
            }
        }
        if new.active_stage != KEEP {
            if !(1..=count).contains(&new.active_stage) {
                return Err(format!("stage aktif harus 1..{count}"));
            }
            if pair(img, A_STAGE) != Some(new.active_stage - 1) {
                put_pair(&mut out, A_STAGE, new.active_stage - 1);
            }
        }
        if self.full() {
            if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
                if new.debounce_ms > DEBOUNCE_MAX {
                    return Err(format!("debounce maksimal {DEBOUNCE_MAX} ms"));
                }
                put_pair(&mut out, A_DEBOUNCE, new.debounce_ms);
            }
            for (k, a) in EXTRAS {
                let Some(&v) = new.extras.get(k).filter(|v| cur.extras.get(k) != Some(*v)) else { continue };
                if !self.extra_ok(k, v) {
                    let label = self.caps.extras.iter().find(|x| x.key == k).map_or(k, |x| x.label);
                    return Err(format!("nilai {v} tidak valid untuk {label}"));
                }
                put_pair(&mut out, a, v as u8);
            }
        }
        for (a, bytes) in self.diff(img, &out) {
            if !self.allows(&req_write(a, &bytes)) {
                return Err("data setting dari mouse tidak valid (coba lagi, atau cabut salah satu: kabel/dongle)".into());
            }
        }
        Ok(out)
    }

    /// Changed fields as (address, bytes), one frame each, in CS_ProtocolDataUpdate's order: settings, DPI, light.
    pub fn diff(&self, old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let mut fields = vec![(A_RATE, 2), (A_STAGE, 2)];
        if self.full() {
            fields.insert(1, (A_COUNT, 2));
            fields.push((A_DEBOUNCE, 2));
            fields.extend(EXTRAS.map(|(_, a)| (a, 2)));
        }
        fields.extend((0..self.stages()).map(|n| (dpi_addr(n), 4)));
        if self.full() {
            fields.extend((0..NOIR_STAGES).map(|n| (A_COLOR + 4 * n, 4)));
            fields.extend([A_EFFECT, A_BRIGHT, A_SPEED, A_LIGHT_ON].map(|a| (a, 2)));
        }
        // the settings pairs go out by address, as the library compares them
        let settings = fields.iter().take_while(|&&(_, n)| n == 2).count();
        fields[..settings].sort_by_key(|&(a, _)| a);
        fields.into_iter().filter(|&(a, n)| old[a..a + n] != new[a..a + n]).map(|(a, n)| (a, new[a..a + n].to_vec())).collect()
    }

    /// DPI steps of the identified mouse (Aria II / Aria II Pro stop at 26000), and what its link takes of its rates.
    pub fn limits(&self, mouse: &Mouse, max_hz: u16) -> Option<Limits> {
        if self.four_k() {
            let (now, more): (Vec<u16>, Vec<u16>) = RATES_4K.iter().partition(|&&r| r <= max_hz);
            return Some(Limits { rates_hz: Some(now), rates_need_dongle: Some(more), ..Limits::default() });
        }
        (self.sensor == Sensor::P3395 && mouse.max_dpi == 26000)
            .then(|| Limits { dpi_ranges: Some(vec![RANGES_3395[0]]), ..Limits::default() })
    }

    /// Battery reply (CS_GetBatteryLevel): [6] level, [7] 1 = charging.
    pub fn parse_battery(r: &[u8]) -> Battery {
        Battery { percent: (r[6] <= 100).then_some(r[6]), charging: r[7] == 1, ..Battery::now() }
    }
}

/// The 10-byte frames of `new` (from `addr`, the last one as long as what is left) that `old` does not hold already.
/// Noir's library does not cut them at 256-byte pages.
fn pieces(addr: usize, old: &[u8], new: &[u8]) -> Vec<keys::Write> {
    let mut out = Vec::new();
    for (i, c) in new.chunks(CHUNK).enumerate() {
        let at = i * CHUNK;
        if old.get(at..at + c.len()) != Some(c) {
            out.push((addr + at, c.to_vec()));
        }
    }
    out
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
    /// The registered group; `group` becomes the identified mouse's model group.
    base: &'static Group,
    group: &'static Group,
    dev: Option<hid::Device>,
    path: String,
    present: Vec<(u16, u16)>,
    mouse: Option<&'static Mouse>,
    status: u8,
    fresh: Option<(Vec<u8>, Instant)>,
    resync: Option<Instant>,
    seed: u32,
    /// Opened through a receiver, not a cable.
    dongle: bool,
    /// Fastest polling of the link in use.
    max_hz: u16,
    /// The mouse said it has no onboard profiles (Noir).
    single: bool,
    /// Button records State.buttons was decoded from (Noir); empty = decode again.
    keys: Vec<u8>,
    /// Memory already saved since the mouse was opened: (macros, profile). See `backup`.
    saved: Vec<(bool, Option<u8>)>,
    /// The one frame `roll_back` may send next to the whitelist: a button record exactly as the mouse had it.
    undo_frame: Option<[u8; LEN]>,
    /// The last battery answer, for the report.
    bat_raw: Option<super::BatteryRaw>,
    /// A mouse in memory instead of a device, so the whole write order can be tested.
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

/// What State shows of an image.
struct Shown {
    set: Settings,
    light: Option<Light>,
    /// None = the buttons did not change, State has them (or the mouse is a Fantech: not read).
    buttons: Option<[Button; 8]>,
}

impl Shown {
    fn put(self, s: &mut crate::device::State) {
        s.settings = Some(self.set);
        s.light = self.light;
        if self.buttons.is_some() {
            s.buttons = self.buttons;
        }
        s.responding = true;
    }
}

/// The pending bits of a status event: 1 = read the image again, and on a Noir whether the profile changed.
fn event(noir: bool, r: &[u8]) -> u8 {
    1 | if noir { r[6] & EV_PROFILE } else { 0 }
}

impl Fantech {
    pub fn new(group: &'static Group) -> Self {
        Fantech {
            base: group,
            group,
            dev: None,
            path: String::new(),
            present: Vec::new(),
            mouse: None,
            status: 0,
            fresh: None,
            resync: None,
            seed: 0x1234_5678,
            dongle: false,
            max_hz: 1000,
            single: false,
            keys: Vec::new(),
            saved: Vec::new(),
            undo_frame: None,
            bat_raw: None,
            #[cfg(test)]
            sim: None,
        }
    }

    /// Own ids plugged in, then the family's unlisted ids (config collection on `FAMILY_PAGE`).
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        let mut out: Vec<(u16, u16)> = self.base.caps.usb_ids.iter().copied().filter(|id| ids.contains(id)).collect();
        out.extend(super::unlisted(VID, FAMILY_PAGE).into_iter().map(|pid| (VID, pid)));
        out
    }

    /// The basic group this registered group takes an unknown CID/MID into: the Fantech CIDs go to the PAW3395 group
    /// (the first one registered), Noir's to the M1-NEX group. None = leave it to the others.
    fn unknown_group(&self, pid: u16, cid: u8, mid: u8) -> Option<&'static Group> {
        if MICE.iter().any(|m| (m.cid, m.mid) == (cid, mid)) {
            return None;
        }
        if std::ptr::eq(self.base, &FANTECH_3395) {
            if let Some(g) = guest(pid, cid, mid) {
                return Some(g);
            }
        }
        if std::ptr::eq(self.base, &FANTECH_3395) && FANTECH_CIDS.contains(&cid) {
            Some(&FANTECH_BASIC)
        } else if std::ptr::eq(self.base, &NOIR_M1NEX) && cid == NOIR_CID {
            Some(&NOIR_BASIC)
        } else {
            None
        }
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
        if !self.group.allows(f) && self.undo_frame.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.group.caps.name));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        let noir = self.group.full();
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        for _ in 0..64 {
            let n = dev.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if is_reply(&buf[..n], STATUS) {
                self.status |= event(noir, &buf);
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
                    self.status |= event(noir, r);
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

    /// Fastest polling of the link in use, for the group that has more than 1000 Hz.
    fn ask_max_hz(&mut self, pid: u16) -> u16 {
        if !self.group.four_k() || !FAST_PIDS.contains(&pid) {
            return 1000;
        }
        let c = self.challenge();
        self.xfer_with(&req_check_psd(c), QUICK).map_or(1000, |r| link_max_hz(r[12]))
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
        let new = self.shown(img);
        cx.update(|st| new.put(st));
    }

    fn read_flash(&mut self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let n = CHUNK.min(len - out.len());
            let r = self.xfer(&req_read(addr + out.len(), n))?;
            out.extend_from_slice(&r[6..6 + n]);
        }
        Ok(out)
    }

    /// Active onboard profile of a Noir, 1-based. Ok(None) = it has none: the app shows its four profiles only when the
    /// reply carries data ([5] = its length).
    /// The active profile, None when the mouse has none: a reply with status (byte 2) other than 0 is a refusal. The
    /// Noir M1-NEX answers 0x0E with status 1 (OpenMouse mouse-protocol @7f0c253, src/drivers/noir/m1-nex-hid.ts,
    /// read on that mouse; status byte per src/lamzu/atlantis.ts `lamzuAtlantisDecodeReply`).
    fn read_profile(&mut self, t: (u32, u64)) -> Result<Option<u8>, String> {
        let r = self.xfer_with(&req_profile(None), t)?;
        Ok((r[2] == 0 && r[5] > 0 && r[6] < PROFILES).then_some(r[6] + 1))
    }

    /// The shortcut blocks of the buttons whose record points at one.
    fn read_shortcuts(&mut self, records: &[u8]) -> Result<[Vec<u8>; keys::KEY_COUNT], String> {
        let mut out: [Vec<u8>; keys::KEY_COUNT] = Default::default();
        for k in keys::needs_shortcut(records) {
            out[k] = self.read_flash(keys::shortcut_addr(k), keys::SHORTCUT_LEN)?;
        }
        Ok(out)
    }

    /// What State shows of `img`, which makes State current. A Noir's buttons are decoded again when their records
    /// changed; a shortcut that cannot be read makes a re-read pending.
    fn shown(&mut self, img: &[u8]) -> Shown {
        self.resync = None;
        let set = self.group.parse(img);
        if !self.group.full() {
            return Shown { set, light: None, buttons: None };
        }
        let records = img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN].to_vec();
        let mut buttons = None;
        if records != self.keys {
            match self.read_shortcuts(&records) {
                Ok(sc) => {
                    buttons = Some(all_slots(&Group::decode_buttons(&records, &sc)));
                    self.keys = records;
                }
                Err(_) => {
                    self.keys.clear();
                    self.resync = Some(Instant::now() + RESYNC_EVERY);
                }
            }
        }
        Shown { set, light: Some(Group::parse_light(img)), buttons }
    }

    /// Before anything is built on State: still the identified mouse, and (Noir) on the profile State shows.
    fn right_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        match self.same_mouse(FULL) {
            Some(true) => {}
            Some(false) => return Err(OTHER_MOUSE.into()),
            None => return Err("mouse tidak menjawab".into()),
        }
        if !self.group.full() {
            return Ok(());
        }
        let shown = cx.state().profile;
        match self.read_profile(if shown.is_some() { FULL } else { QUICK }) {
            Ok(p) if p == shown => Ok(()),
            Ok(_) => {
                self.read_all(cx);
                Err(OTHER_PROFILE.into())
            }
            Err(e) if shown.is_some() => Err(e),
            // it did not answer this when State was read either
            Err(_) => Ok(()),
        }
    }

    /// The image a change is built on: the right mouse, State current, and two reads that agree (replies echo only
    /// cmd, so a late one could put another address's bytes into what is written back).
    fn fresh_image(&mut self, cx: &Ctx) -> Result<Vec<u8>, String> {
        let fresh = self.fresh.take().filter(|(_, t)| t.elapsed() < FRESH_TTL).map(|(i, _)| i);
        self.right_mouse(cx)?;
        if self.stale() {
            return Err(self.catch_up(cx));
        }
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
        Ok(img)
    }

    /// Writes the fields that differ, reads the image back into State and compares.
    fn write_image(&mut self, cx: &Ctx, img: &[u8], want: &[u8]) -> Result<(), String> {
        self.write_fields(self.group.diff(img, want))?;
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

    /// Saves what the mouse holds before Wispmouse changes its light, buttons (`macros` false) or macros (true) for the
    /// first time since it was opened. No file, no write.
    fn backup(&mut self, cx: &Ctx, macros: bool) -> Result<(), String> {
        let shown = cx.state().profile;
        if self.saved.contains(&(macros, shown)) {
            return Ok(());
        }
        let m = self.mouse.ok_or("model mouse belum dikenali")?;
        let areas = if macros {
            vec![(keys::macro_addr(0), keys::MACRO_LEN * MACRO_SLOTS)]
        } else {
            vec![(0, IMAGE), (keys::shortcut_addr(0), 0x20 * keys::KEY_COUNT)]
        };
        let mut flash = Vec::new();
        for (a, n) in areas {
            let b = self.read_flash(a, n);
            flash.push((a, b.map_err(|e| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}"))?));
        }
        let name = format!("{}-{}-{}", self.group.caps.id, m.cid, m.mid);
        // a simulated mouse keeps its copy itself: the folder on disk is shared with other tests, which empty it
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.backups.push((name, shown, macros, flash));
            self.saved.push((macros, shown));
            return Ok(());
        }
        save_backup(&name, shown, macros, &flash)?;
        self.saved.push((macros, shown));
        Ok(())
    }

    /// The written pieces, read back.
    fn verify(&mut self, writes: &[keys::Write]) -> Result<(), String> {
        for (a, d) in writes {
            let mut b = self.read_flash(*a, d.len());
            if b.as_ref() != Ok(d) {
                sleep(Duration::from_millis(300));
                b = self.read_flash(*a, d.len());
            }
            if b.map_err(|e| format!("read-back gagal: {e}"))? != *d {
                return Err("read-back tidak cocok dengan yang ditulis".into());
            }
        }
        Ok(())
    }

    /// After writes that failed half way: the old bytes back, last one first. Best effort: a mouse that stopped
    /// answering keeps what it has.
    fn roll_back(&mut self, old: &[keys::Write]) {
        for (a, d) in old.iter().rev() {
            let f = req_write(*a, d);
            // a button record the app cannot name is put back too, exactly as it was read a moment ago
            let record = d.len() == 4 && (keys::KEYS_ADDR + 4..keys::KEYS_ADDR + keys::KEYS_LEN).contains(a);
            self.undo_frame = record.then_some(f);
            let ok = self.xfer(&f).is_ok();
            self.undo_frame = None;
            if !ok {
                return;
            }
            sleep(Duration::from_millis(40));
        }
    }

    fn catch_up(&mut self, cx: &Ctx) -> String {
        if self.status & EV_PROFILE != 0 {
            // another profile: everything differs, and State has to show which one
            self.status = 0;
            self.read_all(cx);
            return OTHER_PROFILE.into();
        }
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
        if self.status & EV_PROFILE != 0 {
            self.status = 0;
            return self.read_all(cx);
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
        let new = self.shown(&img);
        let stage = new.set.active_stage;
        let only_stage = before.as_ref().is_some_and(|b| {
            let mut b = b.clone();
            b.active_stage = stage;
            b == new.set && stage != KEEP
        });
        let ev = if only_stage && before.is_some_and(|b| b.active_stage != stage) { Event::DpiButton(stage) } else { Event::Changed };
        cx.update_event(|st| new.put(st), ev);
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
        self.bat_raw = super::battery_raw(&r);
        let mut b = Group::parse_battery(&r);
        b.charging |= cx.state().cable;
        Some(b)
    }
}

impl Driver for Fantech {
    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        !self.group.basic()
    }

    fn caps(&self) -> &'static Caps {
        if self.single {
            self.group.single
        } else {
            self.group.caps
        }
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let g = self.base;
        let mut order = present.clone();
        order.sort_by_key(|id| g.receivers.contains(id));
        let mut last_err = None;
        // CID/MID each cable path answered with: a cable holding another mouse does not charge this one
        let mut seen = Vec::new();
        // config collections found and the CID/MID every opened one answered with, for the error when none connects
        let mut paths = 0;
        let mut answers = Vec::new();
        for (vid, pid) in order {
            // an id of the family only on its config page
            let listed = g.caps.usb_ids.contains(&(vid, pid));
            let cands: Vec<String> = if listed {
                config_paths(vid, pid)
            } else {
                hid::find_named(vid, pid, FAMILY_PAGE, Some(2))
                    .into_iter()
                    .map(|(p, _)| p)
                    .filter(|p| hid::collection(p).is_some_and(|c| c.in_len as usize == LEN && c.out_len as usize == LEN))
                    .collect()
            };
            for path in cands {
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
                        let known = id.and_then(|(c, m)| g.mouse(c, m));
                        let basic = id.filter(|_| known.is_none()).and_then(|(c, m)| self.unknown_group(pid, c, m).map(|b| (c, m, b)));
                        let Some(mouse) = known.or(basic.map(|(c, m, b)| unknown_mouse(c, m, b))) else {
                            self.release();
                            continue;
                        };
                        let is_dongle = g.receivers.contains(&(vid, pid));
                        let cable = on_cable(&present, g.receivers, &seen, (mouse.cid, mouse.mid));
                        self.mouse = Some(mouse);
                        self.group = basic.map_or_else(|| g.model(mouse), |(_, _, b)| b);
                        self.dongle = is_dongle;
                        self.single = false;
                        self.keys.clear();
                        self.saved.clear();
                        self.present = present;
                        self.status = 0;
                        self.fresh = None;
                        self.resync = None;
                        self.max_hz = self.ask_max_hz(pid);
                        let limits = self.group.limits(mouse, self.max_hz);
                        let battery_none = !self.group.caps.battery;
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

    fn forget_waits(&mut self) {
        IDENT.lock().unwrap().clear();
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn diagnose(&mut self, cx: &Ctx) -> Option<String> {
        (self.is_open() && self.group.caps.battery).then(|| super::battery_note(self.bat_raw.as_ref(), false, cx))
    }

    fn release(&mut self) {
        self.bat_raw = None;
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
        let profile = if self.group.full() { self.read_profile(FULL).unwrap_or(None) } else { None };
        self.single = self.group.full() && profile.is_none();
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
        self.keys.clear();
        let new = self.shown(&img);
        // with or without profiles: known only now, after the worker took the caps
        let caps = self.group.full().then(|| self.caps().clone());
        let model = self.mouse.map_or(self.group.caps.name, |m| m.name);
        let max_dpi = self.mouse.map_or(self.group.caps.dpi_max, |m| m.max_dpi);
        cx.update(|s| {
            s.firmware =
                Some(Firmware { name: model.into(), receiver: String::new(), mouse: String::new(), model: model.into(), max_dpi });
            if bat.is_some() {
                s.battery = bat;
            }
            if caps.is_some() {
                s.caps = caps;
                s.profile = profile;
            }
            new.put(s);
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
                Ok(n) if is_reply(&buf[..n], STATUS) => self.status |= event(self.group.full(), &buf),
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
        let img = self.fresh_image(cx)?;
        let cur = g.parse(&img);
        check_settings(g.caps, mouse.max_dpi, &for_check(&new, g.caps), &for_check(&cur, g.caps))?;
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx && g.caps.rates_hz.get(new.rate_idx as usize - 1).is_some_and(|&h| h > self.max_hz) {
            return Err("polling ini tidak didukung receiver atau kabel yang terpasang".into());
        }
        let want = g.patch(&img, &new, mouse)?;
        let mode = |i: &[u8]| i[A_SENSOR_MODE..A_SENSOR_MODE + 2].to_vec();
        if g.full() && mode(&want) != mode(&img) && (!self.dongle || pair(&img, A_RATE).is_none_or(|r| r >= 16)) {
            // the app locks this choice (it shows "Corded") on a cable and above 1000 Hz
            return Err("Mode sensor hanya bisa diubah lewat dongle, di polling sampai 1000 Hz.".into());
        }
        self.write_image(cx, &img, &want)
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        if !self.group.full() {
            return Err("Mouse ini belum mendukung atur lampu.".into());
        }
        let img = self.fresh_image(cx)?;
        // a model with stage colours only: the effect fields are not its app's to write
        let colors_only = Light { colors: new.colors.clone(), effect: None, brightness: None, speed: None };
        let new = if self.group.light_effects() { new } else { &colors_only };
        let want = Group::patch_light(&img, new)?;
        if want == img {
            return Ok(());
        }
        self.backup(cx, false)?;
        let r = self.write_image(cx, &img, &want);
        if r.is_err() {
            self.roll_back(&self.group.diff(&want, &img));
            self.resync = Some(Instant::now());
        }
        r
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if !self.group.full() {
            return Err("Mouse ini belum mendukung atur tombol.".into());
        }
        if new[keys::KEY_COUNT..] != DEFAULT_BUTTONS[keys::KEY_COUNT..] {
            return Err("tombol scroll tidak boleh diubah".into());
        }
        let img = self.fresh_image(cx)?;
        let records = &img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN];
        let shortcuts = self.read_shortcuts(records).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let cur = Group::decode_buttons(records, &shortcuts);
        let want: [Button; keys::KEY_COUNT] = std::array::from_fn(|i| new[i]);
        let writes = self.group.button_writes(records, &shortcuts, &want)?;
        for (b, _) in want.iter().zip(&cur).filter(|(b, c)| b[0] == 0x70 && b != c) {
            let a = keys::macro_addr(b[1] as usize);
            let mut block = self.read_flash(a, 32).map_err(|e| format!("baca macro gagal: {e}"))?;
            let len = keys::macro_read_len(&block);
            if len > 0 {
                block.extend(self.read_flash(a + 32, len - 32).map_err(|e| format!("baca macro gagal: {e}"))?);
            }
            if !matches!(keys::decode_macro(&block), keys::MacroBlock::Known { .. }) {
                return Err("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.".into());
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.backup(cx, false)?;
        // from here State may be older than the mouse until it is read again
        let mut r = self.write_fields(writes.clone()).and_then(|_| self.verify(&writes));
        if r.is_err() {
            // what each piece held before; a shortcut block that was not in use was not read and stays
            let mut old = Vec::new();
            for (a, d) in &writes {
                let (held, at) = match a.checked_sub(keys::shortcut_addr(0)) {
                    Some(o) => (&shortcuts[o / 0x20][..], o % 0x20),
                    None => (&img[..], *a),
                };
                old.extend(held.get(at..at + d.len()).map(|b| (*a, b.to_vec())));
            }
            self.roll_back(&old);
        }
        self.keys.clear();
        match self.read_for_state(FULL) {
            Ok(after) => self.set_settings(cx, &after),
            Err(e) => {
                self.resync = Some(Instant::now());
                r = r.and(Err(format!("read-back gagal: {e}")));
            }
        }
        r
    }

    /// Each slot is compared first and only the frames that differ are written. A slot without a macro here is left as
    /// the mouse has it.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        if !self.group.full() {
            return Err("Mouse ini belum mendukung macro.".into());
        }
        self.right_mouse(cx)?;
        let (mut writes, mut before) = (Vec::new(), Vec::new());
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            if slot >= MACRO_SLOTS {
                return Err(format!("maksimal {MACRO_SLOTS} macro"));
            }
            // refuse a bad macro before anything is written
            let new = keys::encode_macro(&m.name, &m.events)?;
            let a = keys::macro_addr(slot);
            let old = self.read_flash(a, new.len()).map_err(|e| format!("baca macro gagal: {e}"))?;
            let w = pieces(a, &old, &new);
            if !w.is_empty() && keep.contains(&(slot as u8)) {
                if old[31..] == new[31..] {
                    continue; // only the name differs: it plays the same
                }
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            before.extend(w.iter().map(|(p, d)| (*p, old[p - a..][..d.len()].to_vec())));
            writes.extend(w);
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.backup(cx, true)?;
        let r = self.write_fields(writes.clone()).and_then(|_| self.verify(&writes));
        if r.is_err() {
            self.roll_back(&before);
        }
        r.map_err(|e| format!("simpan macro gagal: {e}"))
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !self.group.full() || self.single || !(1..=PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        self.right_mouse(cx)?;
        let sent = self.xfer(&req_profile(Some(n - 1)));
        sleep(Duration::from_millis(500));
        let now = self.read_profile(FULL);
        self.read_all(cx);
        // a lost reply over the dongle is no failure: the profile the mouse is on now decides
        match now {
            Ok(Some(p)) if p == n => Ok(()),
            Ok(Some(p)) => Err(format!("Mouse tetap di profil {p}.")),
            _ => Err(sent.err().map_or("Mouse tidak mengonfirmasi ganti profil.".into(), |e| format!("ganti profil gagal: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        IDENT.lock().unwrap().push(("forget-waits-test".into(), None, Instant::now()));
        Fantech::new(&FANTECH_3395).forget_waits();
        assert!(!IDENT.lock().unwrap().iter().any(|e| e.0 == "forget-waits-test"));
    }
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
        assert_eq!(cur.dpi, crate::protocol::stages([400, 800, 1600, 3200, 4000, 5000]));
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
        assert!(g.limits(aria2, 1000).is_some() && g.limits(g.mouse(13, 1).unwrap(), 1000).is_none());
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
            // the model's own group reaches the top of its DPIRange; the base group only its table
            let g = g.model(m);
            assert!(m.max_dpi == g.caps.dpi_max && g.encode_dpi(m.max_dpi).is_some(), "{}", m.name);
        }
        // the upper range of the PAW3311 / PAW3325 models, as Noir's: 12000 = code of 6000 with 0x22, 10000 = 5000 with 0x11
        let (b, c) = (FANTECH_3311.model(&MICE[6]), FANTECH_3325.model(&MICE[10]));
        assert_eq!((MICE[6].name, MICE[10].name), ("Fantech Blake S", "Fantech Crypto Wireless"));
        assert_eq!(b.encode_dpi(12000), NOIR_M1NEX.encode_dpi(12000));
        assert_eq!(c.encode_dpi(10000), NOIR_M1LITE.encode_dpi(10000));
        assert_eq!(b.encode_dpi(12000).unwrap()[2], 0x22);
        assert!(b.encode_dpi(10150).is_none() && FANTECH_3311.encode_dpi(12000).is_none());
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
            assert_eq!(c.rates_hz, CAPS_3311.rates_hz);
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
        assert_eq!(cur.dpi, crate::protocol::stages([400, 800, 1600, 3200, KEEP as u16, 11000]));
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
        assert_eq!(new.dpi, crate::protocol::stages([400, 800, 1600, 3200, 4000, 5000]));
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

    // ---------- Noir M1: the rest of its app's settings ----------

    /// A Noir mouse in memory: four profiles of flash, and writes that can fail.
    pub struct Sim {
        flash: Vec<Vec<u8>>,
        profile: usize,
        /// Its 0x0E reply carries data.
        profiles: bool,
        id: (u8, u8),
        log: Vec<[u8; LEN]>,
        /// This flash write from now is not answered, the ones after it are.
        skip: Option<usize>,
        /// What `Fantech::backup` saved: (mouse, profile, macros, areas).
        pub backups: Vec<(String, Option<u8>, bool, Vec<(usize, Vec<u8>)>)>,
    }

    impl Sim {
        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            self.log.push(*f);
            let mut r = *f;
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            let flash = &mut self.flash[self.profile];
            match f[1] {
                FLASH_READ => r[6..6 + n].copy_from_slice(&flash[a..a + n]),
                FLASH_WRITE => {
                    let left = self.skip.take();
                    if left == Some(0) {
                        return Err("mouse tidak menjawab".into());
                    }
                    self.skip = left.map(|n| n - 1);
                    flash[a..a + n].copy_from_slice(&f[6..6 + n]);
                }
                PROFILE_READ if self.profiles => (r[5], r[6]) = (1, self.profile as u8),
                // as the M1-NEX: refused with status 1 (a length and profile byte that must not be trusted)
                PROFILE_READ => (r[2], r[5], r[6]) = (1, 1, 0),
                PROFILE_SET => self.profile = f[6] as usize,
                CHECK_PSD => (r[10], r[11]) = self.id,
                ONLINE => r[6] = 1,
                _ => {}
            }
            r[16] = check(&r[..16]);
            Ok(r)
        }
    }

    /// What a Noir holds from the factory: Config.ini's defaults, key records in KeyNumber order.
    fn noir_image(g: &Group) -> Vec<u8> {
        let mut img = vec![0xFFu8; MACRO_END];
        img[..IMAGE].copy_from_slice(&image(g.sensor));
        img[dpi_addr(6)..dpi_addr(6) + 4].copy_from_slice(&g.encode_dpi(g.caps.dpi_max).unwrap());
        for (a, v) in [(A_EFFECT, 1), (A_BRIGHT, 90), (A_SPEED, 3), (A_LIGHT_ON, 1), (A_DEBOUNCE, 8)] {
            put_pair(&mut img, a, v);
        }
        for (_, a) in EXTRAS {
            put_pair(&mut img, a, if a == 0xB7 { 6 } else { 0 });
        }
        for n in 0..NOIR_STAGES {
            img[A_COLOR + 4 * n..A_COLOR + 4 * n + 4].copy_from_slice(&[0xFF, 0, n as u8, check(&[0xFF, 0, n as u8])]);
        }
        let keys = [0x01, 0x01, 0x00, 0x53, 0x01, 0x02, 0x00, 0x52, 0x01, 0x04, 0x00, 0x50, 0x01, 0x08, 0x00, 0x4C, 0x01, 0x10, 0x00, 0x44, 0x02, 0x01, 0x00, 0x52];
        img[0x60..0x78].copy_from_slice(&keys);
        img
    }

    fn noir(g: &'static Group, dongle: bool, profiles: bool) -> (Fantech, Ctx) {
        let cx = ctx();
        let mut flash = vec![noir_image(g); 4];
        put_pair(&mut flash[1], A_STAGE, 0); // profile 2 is on stage 1
        let mut d = Fantech::new(g);
        let id = if g.sensor == Sensor::P3311 { (22, 2) } else { (22, 1) };
        d.mouse = g.mouse(id.0, id.1);
        d.dongle = dongle;
        d.sim = Some(Sim { flash, profile: 0, profiles, id, log: vec![], skip: None, backups: vec![] });
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        (d, cx)
    }

    /// The flash writes since the last call, as (address, data).
    fn written(d: &mut Fantech) -> Vec<(usize, Vec<u8>)> {
        let log = std::mem::take(&mut d.sim.as_mut().unwrap().log);
        let known = [ONLINE, BATTERY, FLASH_WRITE, FLASH_READ, CHECK_PSD, PROFILE_READ, PROFILE_SET];
        assert!(log.iter().all(|f| known.contains(&f[1])));
        let w = log.iter().filter(|f| f[1] == FLASH_WRITE);
        w.map(|f| ((f[3] as usize) << 8 | f[4] as usize, f[6..6 + f[5] as usize].to_vec())).collect()
    }
    fn at(d: &mut Fantech) -> Vec<usize> {
        written(d).into_iter().map(|(a, _)| a).collect()
    }
    fn flash(d: &Fantech) -> Vec<u8> {
        d.sim.as_ref().unwrap().flash[0].clone()
    }
    /// The copies saved so far: (mouse, profile, macros, areas).
    fn backups(d: &Fantech) -> Vec<(String, Option<u8>, bool, Vec<(usize, Vec<u8>)>)> {
        d.sim.as_ref().unwrap().backups.clone()
    }
    fn key_event(down: bool) -> crate::protocol::MacroEvent {
        crate::protocol::MacroEvent { kind: crate::protocol::MacroKind::Key, code: 4, down, delay: 300 }
    }
    fn a_macro(pairs: usize) -> Option<Macro> {
        Some(Macro { name: "Uji".into(), events: [key_event(true), key_event(false)].repeat(pairs) })
    }

    /// Expected frames were computed from the rules in Noir's HIDUsb.dll with a separate script.
    #[test]
    fn noir_frames() {
        let nex = &NOIR_M1NEX;
        for (f, want) in [
            (req_profile(None), "08 0E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3F"),
            (req_profile(Some(0)), "08 0F 00 00 00 01 00 00 00 00 00 00 00 00 00 00 3D"),
            (req_profile(Some(3)), "08 0F 00 00 00 01 03 00 00 00 00 00 00 00 00 00 3A"),
            (req_write(A_COUNT, &[7, 0x4E]), "08 07 00 00 02 02 07 4E 00 00 00 00 00 00 00 00 ED"),
            (req_write(A_DEBOUNCE, &[20, 0x41]), "08 07 00 00 A9 02 14 41 00 00 00 00 00 00 00 00 46"),
            (req_write(0xB7, &[240, 0x65]), "08 07 00 00 B7 02 F0 65 00 00 00 00 00 00 00 00 38"),
            (req_write(A_COLOR + 24, &[0x12, 0x34, 0x56, 0xB9]), "08 07 00 00 44 04 12 34 56 B9 00 00 00 00 00 00 A9"),
        ] {
            assert_eq!(hex(&f), want);
            assert!(nex.allows(&f), "{want}");
            assert!(!FANTECH_3311.allows(&f), "a Fantech mouse never gets {want}");
        }
        assert_eq!(hex(&[check(&[0x12, 0x34, 0x56])]), "B9");
    }

    #[test]
    fn noir_whitelist() {
        let (nex, lite) = (&NOIR_M1NEX, &NOIR_M1LITE);
        let p = |a: usize, v: u8| req_write(a, &[v, check(&[v])]);
        // values at both ends of every control, and the first ones outside it
        for (a, ok, bad) in [
            (A_RATE, &[1, 2, 4, 8][..], &[0, 16, 32, 64][..]),
            (A_COUNT, &[1, 7], &[0, 8, 255]),
            (A_EFFECT, &[1, 2], &[0, 3]),
            (A_BRIGHT, &[16, 255], &[0, 10, 254]),
            (A_SPEED, &[1, 5], &[0, 6]),
            (A_LIGHT_ON, &[0, 1], &[2]),
            (A_DEBOUNCE, &[0, 20], &[21, 255]),
        ] {
            for g in [nex, lite] {
                assert!(ok.iter().all(|&v| g.allows(&p(a, v))), "{a:X}");
                assert!(!bad.iter().any(|&v| g.allows(&p(a, v))), "{a:X}");
            }
        }
        // sensor switches: the M1 Nex only
        for (a, ok, bad) in [(0xAF, &[0, 1][..], 2), (0xB1, &[0, 1], 2), (0xB5, &[0, 1], 2), (0xB7, &[3, 240], 4), (0xB9, &[0, 1], 2)] {
            assert!(ok.iter().all(|&v| nex.allows(&p(a, v)) && !lite.allows(&p(a, v))), "{a:X}");
            assert!(!nex.allows(&p(a, bad)), "{a:X}");
        }
        // lift-off, motion sync, light-off time, move-off light: no control in either app
        for a in [6, 8, 0x0A, 0xA0, 0xA7, 0xAB, 0xAD, 0xB3] {
            assert!(![nex, lite].iter().any(|g| g.allows(&p(a, 1))), "{a:X}");
        }
        // buttons: never the left one, no light or profile switch, only DPI locks of this sensor, macro slots 0..5
        let rec = |v: [u8; 3]| [v[0], v[1], v[2], check(&v)];
        let k = |i: usize, v: [u8; 3]| req_write(0x60 + 4 * i, &rec(v));
        assert!(!nex.allows(&k(0, [1, 1, 0])) && !nex.allows(&k(6, [1, 1, 0])));
        for v in [[1, 2, 0], [0, 0, 0], [2, 3, 0], [3, 1, 0], [4, 50, 3], [5, 0, 0], [7, 0, 0], [0x0B, 2, 0]] {
            assert!(nex.allows(&k(5, v)) && lite.allows(&k(1, v)), "{v:?}");
        }
        // a macro only from the slot with the button's number
        for (key, slot) in (1..6).flat_map(|k| (0..8).map(move |s| (k, s))) {
            for n in [1, 250, 0xFD, 0xFE, 0xFF] {
                assert_eq!(nex.allows(&k(key, [6, slot, n])), key == slot as usize, "{key} {slot} {n}");
            }
        }
        for v in [[8, 0, 0], [8, 1, 0], [9, 0, 0], [6, 6, 1], [6, 0, 0], [0x0A, 0, 0], [4, 1, 0], [0x0C, 0, 0]] {
            assert!(!nex.allows(&k(5, v)), "{v:?}");
        }
        assert!(nex.allows(&k(5, [0x0A, T3311[23], 0])) && !lite.allows(&k(5, [0x0A, T3311[23], 0])));
        // shortcut and macro frames only where the app puts them
        let z = [0u8; 10];
        for (a, n, ok) in [
            (0x100, 10, false), (0x120, 8, true), (0x12A, 10, true), (0x12A, 4, true), (0x134, 1, false), (0x121, 8, false), (0x1C0, 8, false),
            (0x300, 10, true), (0x3FA, 10, true), (0x301, 10, false), (0x47C, 4, true), (0x47C, 5, false), (0xBFC, 4, true), (0xC00, 10, false),
        ] {
            assert_eq!(nex.allows(&req_write(a, &z[..n])), ok, "{a:X} {n}");
        }
        for (a, n, ok) in [(0xBE, 3, false), (0x100, 10, true), (0x1BA, 6, true), (0x1BA, 10, false), (0x300, 10, true), (0xBF6, 10, true), (0xBF7, 10, false)] {
            assert_eq!(nex.allows(&req_read(a, n)), ok, "{a:X} {n}");
        }
        assert!(!nex.allows(&req_profile(Some(4))));
        for cmd in [0x02, 0x05, 0x06, 0x09, 0x0B, 0x0C, 0x0D, 0x10, 0x11, 0x12, 0x14, 0x16, 0xF0, 0xF1] {
            let mut f = req_online();
            f[1] = cmd;
            f[16] = check(&f[..16]);
            assert!(!nex.allows(&f) && !lite.allows(&f), "cmd {cmd:02X}");
        }
    }

    #[test]
    fn noir_caps() {
        for (c, one) in [(&CAPS_NOIR_M1NEX, &CAPS_NOIR_M1NEX_SINGLE), (&CAPS_NOIR_M1LITE, &CAPS_NOIR_M1LITE_SINGLE)] {
            assert_eq!((c.onboard.profiles, one.onboard.profiles), (4, 0));
            let mut same = one.clone();
            same.onboard.profiles = 4;
            assert_eq!(format!("{same:?}"), format!("{c:?}"), "they differ in the profiles only");
            assert!(c.buttons && c.macros && c.max_stages == 7 && c.debounce_max == 20 && c.onboard.macro_slots == 6);
            // every offered action has a record the whitelist takes, and reads back as itself
            let g = if c.id == "noir-m1nex" { &NOIR_M1NEX } else { &NOIR_M1LITE };
            let img = noir_image(g);
            for a in c.onboard.button_actions {
                let held = Group::decode_buttons(&img[0x60..0x78], &Default::default());
                let mut n = held;
                n[1] = a.code;
                let w = g.button_writes(&img[0x60..0x78], &Default::default(), &n).unwrap();
                assert!(w.iter().all(|(a, d)| g.allows(&req_write(*a, d))), "{}", a.label);
                let mut after = img.clone();
                for (a, d) in &w {
                    after[*a..a + d.len()].copy_from_slice(d);
                }
                let mut sc: [Vec<u8>; 6] = Default::default();
                sc[1] = after[0x120..0x134].to_vec();
                assert_eq!(Group::decode_buttons(&after[0x60..0x78], &sc)[1], a.code, "{}", a.label);
            }
            assert_eq!(c.onboard.button_actions.iter().filter(|a| a.label.starts_with("Kunci DPI")).count(), 11);
        }
        // DPI lock: the sensor code of that DPI (SENSOR_3311_DPI_800 = 0x12, SENSOR_3325_DPI_800 = 0x12; 1200 = 0x1C / 0x1B)
        let lock = |c: &Caps, l: &str| c.onboard.button_actions.iter().find(|a| a.label == l).unwrap().code[2];
        for (c, s) in [(&CAPS_NOIR_M1NEX, Sensor::P3311), (&CAPS_NOIR_M1LITE, Sensor::P3325)] {
            for d in (200..=1200).step_by(100) {
                assert_eq!(lock(c, &format!("Kunci DPI {d}")), s.encode_dpi(d).unwrap()[0]);
            }
        }
        assert_eq!(CAPS_NOIR_M1NEX.extras.len(), 5);
        assert!(CAPS_NOIR_M1LITE.extras.is_empty());
        // the Fantech mice got nothing
        for c in [&CAPS_3395, &CAPS_3311, &CAPS_3325] {
            assert!(!c.buttons && !c.macros && c.extras.is_empty() && c.debounce_max == 0 && c.onboard == crate::driver::NO_ONBOARD);
        }
    }

    /// Settings on a simulated M1 Nex behind its dongle: each field is the app's own frame, in its order.
    #[test]
    fn noir_settings() {
        let (mut d, cx) = noir(&NOIR_M1NEX, true, true);
        let st = cx.state();
        let s = st.settings.clone().unwrap();
        assert_eq!((st.profile, st.buttons, st.caps.unwrap().onboard.profiles), (Some(1), Some(DEFAULT_BUTTONS), 4));
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms, s.dpi[6], s.dpi[7]), (4, 6, 2, 8, 12000, 0));
        assert_eq!(s.extras.get("performance_time"), Some(&6));
        // unchanged: nothing is written
        d.apply_settings(&cx, s.clone()).unwrap();
        assert!(written(&mut d).is_empty());
        let mut n = s.clone();
        (n.dpi_count, n.active_stage, n.debounce_ms, n.dpi[6]) = (7, 7, 0, 11000);
        for (k, v) in [("angle_snap", 1), ("ripple", 1), ("performance", 1), ("performance_time", 240), ("sensor_mode", 1)] {
            n.extras.insert(k.into(), v);
        }
        d.apply_settings(&cx, n.clone()).unwrap();
        let rec = NOIR_M1NEX.encode_dpi(11000).unwrap().to_vec();
        assert_eq!(
            written(&mut d),
            [
                (2, vec![7, 0x4E]), (4, vec![6, 0x4F]), (0xA9, vec![0, 0x55]), (0xAF, vec![1, 0x54]), (0xB1, vec![1, 0x54]),
                (0xB5, vec![1, 0x54]), (0xB7, vec![240, 0x65]), (0xB9, vec![1, 0x54]), (0x24, rec),
            ]
        );
        assert_eq!(cx.state().settings.unwrap(), n);
        assert!(backups(&d).is_empty(), "settings need no copy");
        // fewer stages while the active one is kept: the mouse is never left on a stage it does not have
        let mut f = n.clone();
        (f.dpi_count, f.active_stage) = (3, 3);
        d.apply_settings(&cx, f.clone()).unwrap();
        assert_eq!(at(&mut d), [2, 4]);
        let mut k = cx.state().settings.unwrap();
        (k.dpi_count, k.active_stage) = (2, KEEP);
        let m = NOIR_M1NEX.mouse(22, 2).unwrap();
        let img = flash(&d)[..IMAGE].to_vec();
        assert_eq!(NOIR_M1NEX.patch(&img, &k, m).unwrap()[2..6], [2, 0x53, 1, 0x54]);
        // refused: 8 stages, a stage past the count, a value that is not offered
        for bad in [(8, 1), (0, 1), (3, 4)] {
            (f.dpi_count, f.active_stage) = bad;
            assert!(d.apply_settings(&cx, f.clone()).is_err(), "{bad:?}");
        }
        let mut t = cx.state().settings.unwrap();
        t.extras.insert("performance_time".into(), 5);
        assert!(d.apply_settings(&cx, t).is_err());
        let mut t = cx.state().settings.unwrap();
        t.debounce_ms = 21;
        assert!(d.apply_settings(&cx, t).is_err());
        assert!(written(&mut d).is_empty());
    }

    /// The sensor mode is locked on a cable and above 1000 Hz, like in the app; the rest still works there.
    #[test]
    fn noir_sensor_mode_lock() {
        for (dongle, rate) in [(false, 1), (true, 16)] {
            let (mut d, cx) = noir(&NOIR_M1NEX, dongle, true);
            put_pair(&mut d.sim.as_mut().unwrap().flash[0], A_RATE, rate);
            d.read_all(&cx);
            let s = cx.state().settings.unwrap();
            let mut n = s.clone();
            n.extras.insert("sensor_mode".into(), 1);
            assert!(d.apply_settings(&cx, n).unwrap_err().starts_with("Mode sensor hanya bisa"));
            assert!(written(&mut d).is_empty());
            let mut n = s.clone();
            n.extras.insert("ripple".into(), 1);
            d.apply_settings(&cx, n).unwrap();
            assert_eq!(at(&mut d), [0xB1]);
        }
    }

    /// Values the app does not write are kept as they are and shown as unknown.
    #[test]
    fn noir_unknown_values_stay() {
        let g = &NOIR_M1NEX;
        let mut img = noir_image(g)[..IMAGE].to_vec();
        for (a, v) in [(A_COUNT, 8), (A_STAGE, 7), (A_DEBOUNCE, 40), (0xB7, 5), (A_BRIGHT, 77), (A_SPEED, 9), (A_EFFECT, 4)] {
            put_pair(&mut img, a, v);
        }
        img[A_COLOR + 3] ^= 1;
        let s = g.parse(&img);
        assert_eq!((s.dpi_count, s.active_stage, s.debounce_ms, s.extras.get("performance_time")), (7, KEEP, DEB_KEEP, None));
        let l = Group::parse_light(&img);
        assert_eq!((l.colors[0].clone(), l.effect, l.brightness, l.speed), (None, None, None, None));
        assert_eq!(Group::patch_light(&img, &l).unwrap(), img);
        let mut n = s.clone();
        n.dpi[0] = 450;
        let want = g.patch(&img, &n, g.mouse(22, 2).unwrap()).unwrap();
        assert_eq!(g.diff(&img, &want).iter().map(|w| w.0).collect::<Vec<_>>(), [0x0C]);
    }

    #[test]
    fn noir_light() {
        let (mut d, cx) = noir(&NOIR_M1LITE, true, true);
        let l = cx.state().light.unwrap();
        assert_eq!((l.colors.len(), l.effect, l.brightness, l.speed), (7, Some(1), Some(4), Some(3)));
        let mut n = l.clone();
        n.colors[6] = Some("#123456".into());
        (n.effect, n.brightness, n.speed) = (Some(2), Some(10), Some(5));
        d.apply_light(&cx, &n).unwrap();
        assert_eq!(
            written(&mut d),
            [(0x44, vec![0x12, 0x34, 0x56, 0xB9]), (0x4C, vec![2, 0x53]), (0x4E, vec![255, 0x56]), (0x50, vec![5, 0x50])]
        );
        assert_eq!(cx.state().light, Some(n.clone()));
        // the original, light still steady at brightness 4, was saved once before the first write
        let b = backups(&d);
        assert_eq!(b.iter().map(|x| (x.0.as_str(), x.1, x.2)).collect::<Vec<_>>(), [("noir-m1lite-22-1", Some(1), false)]);
        assert_eq!(b[0].3.iter().map(|(a, d)| (*a, d.len())).collect::<Vec<_>>(), [(0, IMAGE), (0x100, 0xC0)]);
        assert_eq!(b[0].3[0].1[A_EFFECT..A_LIGHT_ON + 2], [1, 0x54, 90, 0xFB, 3, 0x52, 1, 0x54]);
        // off only clears the switch
        n.effect = Some(0);
        d.apply_light(&cx, &n).unwrap();
        assert_eq!(written(&mut d), [(0x52, vec![0, 0x55])]);
        // half way: put back
        let old = flash(&d);
        let mut h = n.clone();
        (h.effect, h.brightness) = (Some(1), Some(1));
        d.sim.as_mut().unwrap().skip = Some(2);
        assert!(d.apply_light(&cx, &h).is_err());
        assert!(flash(&d) == old && d.stale());
        for bad in [(Some(3), None, None), (None, Some(11), None), (None, None, Some(6)), (None, Some(0), None)] {
            let l = Light { colors: vec![], effect: bad.0, brightness: bad.1, speed: bad.2 };
            assert!(Group::patch_light(&old, &l).is_err(), "{bad:?}");
        }
        assert!(Group::patch_light(&old, &Light { colors: vec![Some("#12".into())], effect: None, brightness: None, speed: None }).is_err());
        assert!(Fantech::new(&FANTECH_3311).apply_light(&cx, &n).is_err());
    }

    /// A Fantech model identified through its base group, on a simulated mouse.
    fn fantech_model(base: &'static Group, cid: u8, mid: u8) -> (Fantech, Ctx) {
        let cx = ctx();
        let mouse = base.mouse(cid, mid).unwrap();
        let g = base.model(mouse);
        let mut img = noir_image(g);
        put_pair(&mut img, 0x0A, 1);
        let mut d = Fantech::new(base);
        (d.mouse, d.group, d.dongle) = (Some(mouse), g, true);
        d.sim = Some(Sim { flash: vec![img; 4], profile: 0, profiles: true, id: (cid, mid), log: vec![], skip: None, backups: vec![] });
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        (d, cx)
    }

    /// Every Fantech mouse gets its own model group, with the values of its package's Config.ini, and keeps the
    /// registered driver's id and USB ids.
    /// Another brand's mouse is taken only on its own id, CID and MID; it gets polling, stage and DPI up to 26000.
    #[test]
    fn guest_brands() {
        for (pid, cid, mid, name) in [(0xF526, 7, 1, "Zaopin"), (0xF54B, 18, 3, "GravaStar"), (0xF5F7, 0x3E, 10, "Scyrox V8 / V6"), (0xF5BB, 14, 2, "Teevolution")] {
            assert_eq!(guest(pid, cid, mid).map(|g| g.caps.name), Some(name));
        }
        // Z11, the V8S, another brand's CID, an id of another driver
        for (pid, cid, mid) in [(0xF526, 7, 9), (0xF5F7, 0x3E, 5), (0xF526, 18, 1), (0xF515, 0x3E, 1), (0xF511, 14, 2)] {
            assert!(guest(pid, cid, mid).is_none(), "{pid:X} {cid} {mid}");
        }
        let d = Fantech::new(&FANTECH_3395);
        assert_eq!(d.unknown_group(0xF524, 7, 1).map(|g| g.caps.id), Some("zaopin"));
        // Fantech's own Teevolution Helios II Pro (CID 14, MID 1) stays a Fantech model
        assert!(d.unknown_group(0xF520, 14, 1).is_none());
        assert!(Fantech::new(&FANTECH_3311).unknown_group(0xF524, 7, 1).is_none());
        let g = guest(0xF526, 7, 4).unwrap();
        for dpi in [50u16, 800, 12800, 26000] {
            let r = g.encode_dpi(dpi).unwrap();
            assert_eq!(g.decode_dpi(&r), Some(dpi));
            assert!(g.allows(&req_write(A_DPI, &r)), "{dpi}");
        }
        // a PAW3950 record above 30000 (flags 0x11) is unknown, not read as something else, and never written
        let high = [0x57, 0x57, 0x55, check(&[0x57, 0x57, 0x55])];
        assert_eq!(g.decode_dpi(&high), None);
        assert!(!g.allows(&req_write(A_DPI, &high)));
        let m = unknown_mouse(7, 4, g);
        assert_eq!(m.max_dpi, 26000);
        assert!(!g.allows(&req_write(A_COUNT, &[3, 0x52])) && !g.allows(&req_write(A_DEBOUNCE, &[4, 0x51])));
        assert!(!g.allows(&req_write(A_RATE, &[0x40, 0x15])), "never 8000 Hz");
    }

    #[test]
    fn fantech_model_groups() {
        // (name, DPIMaxGrade, ShowBatteryValue, SensorUI[2], DPI lock 100 in the menu, sensor page extras)
        let want = [
            ("Fantech Helios II Pro", 4, false, true, false, 7),
            ("Fantech Teevolution Helios II Pro", 4, false, true, false, 7),
            ("Fantech Helios II", 4, false, true, true, 7),
            ("Fantech Helios II Pro S", 4, false, true, true, 7),
            ("Fantech Aria II Pro", 4, true, true, true, 7),
            ("Fantech Aria II", 4, true, true, true, 7),
            ("Fantech Blake S", 7, true, true, false, 5),
            ("Fantech Kanata S", 5, true, true, true, 7),
            ("Fantech Aria E", 4, true, true, true, 6),
            ("Fantech Blake Wireless", 7, false, true, false, 0),
            ("Fantech Crypto Wireless", 5, false, false, false, 2),
        ];
        let fantech: Vec<&Mouse> = MICE.iter().filter(|m| m.brand == Brand::Fantech).collect();
        assert_eq!(fantech.len(), want.len());
        for m in &fantech {
            let w = *want.iter().find(|w| w.0 == m.name).unwrap();
            let base = [&FANTECH_3395, &FANTECH_3311, &FANTECH_3325].into_iter().find(|g| g.sensor == m.sensor).unwrap();
            let g = base.model(m);
            assert_eq!((g.only, g.full, g.caps.id, g.caps.usb_ids), (Some((m.cid, m.mid)), true, base.caps.id, base.caps.usb_ids));
            assert_eq!(g.mouse(m.cid, m.mid), Some(*m));
            assert!(fantech.iter().filter(|o| o.mid != m.mid || o.cid != m.cid).all(|o| g.mouse(o.cid, o.mid).is_none()));
            let c = g.caps;
            assert_eq!(c.name, m.name);
            let fx = c.onboard.lighting.as_ref().unwrap().effects.len();
            assert_eq!((c.max_stages, c.battery, fx > 0, c.extras.len()), (w.1, w.2, w.3, w.5), "{}", m.name);
            assert_eq!((c.onboard.profiles, g.single.onboard.profiles, c.onboard.macro_slot_is_button), (PROFILES, 0, true));
            // a DPI lock holds the sensor's code of the DPI it names
            let locks: Vec<u16> = c
                .onboard
                .button_actions
                .iter()
                .filter(|a| a.code[..2] == [RAW_BUTTON, 0x0A])
                .map(|a| {
                    let dpi: u16 = a.label.trim_start_matches("Kunci DPI ").parse().unwrap();
                    assert_eq!(a.code[2], g.sensor.encode_dpi(dpi).unwrap()[0], "{} {dpi}", m.name);
                    dpi
                })
                .collect();
            assert_eq!(locks.first() == Some(&100), w.4 && g.sensor != Sensor::P3325, "{}", m.name);
            assert_eq!(locks.last(), Some(&1200));
        }
        // the base groups stay as they were (polling, stage and DPI only)
        assert!(!FANTECH_3395.full && FANTECH_3395.caps.extras.is_empty() && !FANTECH_3395.caps.buttons);
    }

    /// A preset or history entry is matched by driver id, so it can move between the models of one Fantech group: a
    /// button code, an extra value and a light effect must mean the same on every model of that id. A value one model
    /// does not offer is refused by the other (`offered`, `Extra::accepts`), never read as something else.
    #[test]
    fn fantech_models_share_meanings() {
        for base in [&FANTECH_3395, &FANTECH_3311, &FANTECH_3325] {
            for a in base.models {
                for b in base.models {
                    let (ca, cb) = (a.caps, b.caps);
                    assert_eq!(ca.id, cb.id);
                    for x in ca.onboard.button_actions {
                        if let Some(y) = cb.onboard.button_actions.iter().find(|y| y.code == x.code) {
                            assert_eq!(x.label, y.label, "{} / {}: {:?}", ca.name, cb.name, x.code);
                        } else {
                            assert!(!b.offered(&x.code) && b.record_ok(1, &x.code[..]) == (x.code[0] != RAW_BUTTON));
                        }
                    }
                    for x in ca.extras {
                        let Some(y) = cb.extras.iter().find(|y| y.key == x.key) else {
                            // not on this model: its address is never written for it
                            let addr = EXTRAS.iter().find(|e| e.0 == x.key).unwrap().1;
                            assert!(x.options.iter().all(|&(v, _)| !b.allows(&req_write(addr, &[v as u8, check(&[v as u8])]))));
                            continue;
                        };
                        assert_eq!(x.label, y.label);
                        for (v, label) in x.options {
                            match y.options.iter().find(|o| o.0 == *v) {
                                Some(o) => assert_eq!(o.1, *label, "{} {v}", x.key),
                                None => assert!(!y.accepts(*v), "{} {v}", x.key),
                            }
                        }
                    }
                    let (la, lb) = (ca.onboard.lighting.as_ref().unwrap(), cb.onboard.lighting.as_ref().unwrap());
                    for e in la.effects {
                        assert!(lb.effects.is_empty() || lb.effects.contains(e));
                    }
                }
            }
        }
        let all = model_caps();
        assert_eq!(all.len(), 11);
        assert!(all.iter().all(|(n, c)| c.id.starts_with("fantech-") && c.name == *n && c.onboard.profiles == PROFILES));
    }

    /// OpenMouse: Helios II Pro (F521 / F523), its rates cut by the link type of the handshake.
    #[test]
    fn helios_pro_polling_follows_the_link() {
        assert_eq!([0, 1, 2, 3, 4, 5, 0xFF].map(link_max_hz), [1000, 4000, 1000, 4000, 2000, 4000, 1000]);
        let (mut d, cx) = fantech_model(&FANTECH_3395, 13, 1);
        assert_eq!(d.ask_max_hz(0xF520), 1000, "not in the source's list");
        let l = d.group.limits(d.mouse.unwrap(), 2000).unwrap();
        assert_eq!((l.rates_hz.unwrap().last(), l.rates_need_dongle), (Some(&2000), Some(vec![4000])));
        let mut s = cx.state().settings.unwrap();
        s.rate_idx = 6;
        assert!(d.apply_settings(&cx, s.clone()).is_err());
        assert!(written(&mut d).is_empty());
        d.max_hz = 4000;
        d.apply_settings(&cx, s).unwrap();
        assert_eq!(written(&mut d), [(A_RATE, vec![32, check(&[32])])]);
        assert_eq!(cx.state().rate_hz(), Some(4000));
        // the other models keep 1000, and nobody writes 8000
        assert!(!FT_HELIOS2.allows(&req_write(A_RATE, &[32, check(&[32])])));
        assert!(!FT_HELIOS2PRO.allows(&req_write(A_RATE, &[64, check(&[64])])));
    }

    #[test]
    fn fantech_model_settings() {
        let (mut d, cx) = fantech_model(&FANTECH_3395, 13, 5);
        let st = cx.state();
        assert_eq!(st.caps.as_ref().map(|c| c.name), Some("Fantech Helios II Pro S"));
        let s = st.settings.unwrap();
        assert_eq!((s.dpi_count, s.extras.get("lod"), s.extras.get("motion_sync")), (4, Some(&1), Some(&0)));
        assert!(st.battery.is_none(), "its app shows no battery: never asked");
        d.apply_settings(&cx, s.clone()).unwrap();
        assert!(written(&mut d).is_empty());
        let mut n = s.clone();
        n.dpi_count = 3;
        for (k, v) in [("lod", 2), ("motion_sync", 1), ("performance_time", 12)] {
            n.extras.insert(k.into(), v);
        }
        d.apply_settings(&cx, n.clone()).unwrap();
        assert_eq!(written(&mut d), [(2, vec![3, 0x52]), (0x0A, vec![2, 0x53]), (0xAB, vec![1, 0x54]), (0xB7, vec![12, 0x49])]);
        // refused: 0.7 mm (the app drops it), motion sync 2, a time of the older builds, a fifth stage
        for (k, v) in [("lod", 3), ("motion_sync", 2), ("performance_time", 240)] {
            let mut t = cx.state().settings.unwrap();
            t.extras.insert(k.into(), v);
            assert!(d.apply_settings(&cx, t).is_err(), "{k} {v}");
        }
        let mut t = cx.state().settings.unwrap();
        t.dpi_count = 5;
        assert!(d.apply_settings(&cx, t).is_err());
        assert!(written(&mut d).is_empty());
        let g = d.group;
        assert!(g.allows(&req_write(0x0A, &[1, 0x54])) && !g.allows(&req_write(0x0A, &[3, 0x52])));
        assert!(!g.allows(&req_write(A_COUNT, &[5, 0x50])) && g.allows(&req_write(A_COUNT, &[4, 0x51])));
        // the older builds keep their own list
        let (mut o, ocx) = fantech_model(&FANTECH_3395, 13, 1);
        let mut t = ocx.state().settings.unwrap();
        t.extras.insert("performance_time".into(), 240);
        o.apply_settings(&ocx, t).unwrap();
        assert_eq!(written(&mut o), [(0xB7, vec![240, 0x65])]);
        // a PAW3311 model has no LOD or motion sync, a PAW3325 one no sensor page at all
        for (base, mid, n) in [(&FANTECH_3311, 6, 5), (&FANTECH_3325, 2, 0)] {
            let (mut m, mcx) = fantech_model(base, 13, mid);
            let s = mcx.state().settings.unwrap();
            assert_eq!(s.extras.len(), n);
            let mut t = s.clone();
            t.extras.insert("lod".into(), 2);
            t.extras.insert("motion_sync".into(), 1);
            assert!(m.apply_settings(&mcx, t).is_err() || written(&mut m).is_empty());
            assert!(!m.group.allows(&req_write(0x0A, &[2, 0x53])) && !m.group.allows(&req_write(0xAB, &[1, 0x54])));
        }
    }

    /// The light-off timer (0xAD) and "light off while moving" (0xB3) only where the model's app has the control:
    /// Kanata S and Crypto Wireless (light page), Aria E (timer on the settings page); Blake S has neither.
    #[test]
    fn fantech_model_light_timers() {
        for (base, mid, moving) in [(&FANTECH_3311, 7, true), (&FANTECH_3325, 3, true), (&FANTECH_3311, 10, false)] {
            let (mut d, cx) = fantech_model(base, 13, mid);
            let mut n = cx.state().settings.unwrap();
            n.extras.insert("light_off_time".into(), 30);
            if moving {
                n.extras.insert("light_off_moving".into(), 1);
            }
            d.apply_settings(&cx, n).unwrap();
            let want = if moving { vec![(0xAD, vec![30, 0x37]), (0xB3, vec![1, 0x54])] } else { vec![(0xAD, vec![30, 0x37])] };
            assert_eq!(written(&mut d), want, "{mid}");
            for (k, v) in [("light_off_time", 2), ("light_off_time", 250)] {
                let mut t = cx.state().settings.unwrap();
                t.extras.insert(k.into(), v);
                assert!(d.apply_settings(&cx, t).is_err(), "{mid} {k} {v}");
            }
            assert_eq!(d.group.allows(&req_write(0xB3, &[1, 0x54])), moving);
        }
        let (mut b, bcx) = fantech_model(&FANTECH_3311, 13, 6);
        let mut t = bcx.state().settings.unwrap();
        t.extras.insert("light_off_time".into(), 30);
        t.extras.insert("light_off_moving".into(), 1);
        let _ = b.apply_settings(&bcx, t);
        assert!(written(&mut b).is_empty());
        assert!(!b.group.allows(&req_write(0xAD, &[30, 0x37])) && !b.group.allows(&req_write(0xB3, &[1, 0x54])));
    }

    #[test]
    fn fantech_model_buttons_and_light() {
        let (mut d, cx) = fantech_model(&FANTECH_3395, 13, 5);
        let mut b = cx.state().buttons.unwrap();
        b[2] = [RAW_BUTTON, 0x0A, 1, 0]; // DPI lock 100
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(written(&mut d), [(0x68, vec![0x0A, 1, 0, check(&[0x0A, 1, 0])])]);
        // the Helios II Pro menu starts at 200
        let (mut o, ocx) = fantech_model(&FANTECH_3395, 13, 1);
        let mut b = ocx.state().buttons.unwrap();
        b[2] = [RAW_BUTTON, 0x0A, 1, 0];
        assert!(o.apply_buttons(&ocx, b).is_err());
        // Crypto Wireless: stage colours only
        let (mut c, ccx) = fantech_model(&FANTECH_3325, 13, 3);
        let mut l = ccx.state().light.unwrap();
        l.colors[0] = Some("#102030".into());
        (l.effect, l.brightness, l.speed) = (Some(2), Some(10), Some(5));
        c.apply_light(&ccx, &l).unwrap();
        assert_eq!(written(&mut c), [(A_COLOR, vec![0x10, 0x20, 0x30, check(&[0x10, 0x20, 0x30])])]);
        assert!(!c.group.allows(&req_write(A_EFFECT, &[2, 0x53])) && d.group.allows(&req_write(A_EFFECT, &[2, 0x53])));
    }

    #[test]
    fn noir_buttons_and_macros() {
        let (mut d, cx) = noir(&NOIR_M1NEX, true, true);
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x70, 5, 1, MACRO_MODE_HOLD];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("slot 4"));
        b[3] = DEFAULT_BUTTONS[3];
        b[5] = [0x70, 5, 1, MACRO_MODE_HOLD];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        assert!(written(&mut d).is_empty());
        // slot 5 is the last one; frames start at the block and are not cut at the page (0xAFA crosses into 0xB00)
        let slots = |n| [vec![None; 5], vec![a_macro(n)]].concat();
        d.upload_macro(&cx, &slots(35), &[]).unwrap();
        let w = written(&mut d);
        assert_eq!((w.len(), w[0].0, w.last().unwrap()), (37, 0xA80, &(0xA80 + 380, w.last().unwrap().1.clone())));
        assert!(w.iter().any(|(a, d)| (*a, d.len()) == (0xAF8, 10)));
        assert_eq!(w.last().unwrap().1.len(), 3); // 5 * 70 + 33 = 383 bytes
        assert!(w.iter().all(|(a, d)| a + d.len() <= MACRO_END));
        // name length, name, 0xFF; count; down A 300 ms = 81 04 00 01 2C
        assert_eq!(hex(&flash(&d)[0xA80..0xA85]), "03 55 6A 69 FF");
        assert_eq!(hex(&flash(&d)[0xA9F..0xAAA]), "46 81 04 00 01 2C 41 04 00 01 2C");
        d.upload_macro(&cx, &slots(35), &[5]).unwrap();
        assert!(written(&mut d).is_empty(), "already there");
        assert!(d.upload_macro(&cx, &slots(3), &[5]).unwrap_err().contains("tombol lain"));
        assert!(d.upload_macro(&cx, &slots(36), &[]).is_err(), "72 events");
        assert!(d.upload_macro(&cx, &[slots(1), vec![a_macro(1)]].concat(), &[]).is_err(), "7 macros");

        // records first, then the shortcut block: Ctrl+C = 80 01 00, 81 06 00, 41 06 00, 40 01 00
        b[4] = [0x10, 1, 6, 0];
        b[3] = CAPS_NOIR_M1NEX.onboard.button_actions.iter().find(|a| a.label == "Kunci DPI 800").unwrap().code;
        d.apply_buttons(&cx, b).unwrap();
        let w = written(&mut d);
        assert_eq!(w.iter().map(|(a, d)| format!("{a:X} {}", hex(d))).collect::<Vec<_>>(), [
            "6C 0A 12 00 39",
            "70 05 00 00 50",
            "74 06 05 FE 4C",
            "180 04 80 01 00 81 06 00 41 06 00",
            "18A 40 01 00 C1",
        ]);
        assert_eq!(cx.state().buttons, Some(b));
        // macros, then buttons: one copy each, taken before their first write
        let copies = backups(&d);
        assert_eq!(copies.iter().map(|x| (x.0.as_str(), x.1, x.2)).collect::<Vec<_>>(), [("noir-m1nex-22-2", Some(1), true), ("noir-m1nex-22-2", Some(1), false)]);
        assert_eq!((copies[0].3[0].0, copies[0].3[0].1.len()), (0x300, 6 * 0x180));
        assert!(copies[0].3[0].1.iter().all(|&x| x == 0xFF), "the slots were empty");
        assert_eq!(copies[1].3[0].1[0x60..0x78], noir_image(&NOIR_M1NEX)[0x60..0x78]);
        // the left button, the wheel and actions the app does not have
        for (i, code) in [(0, [0x20, 2, 0, 0]), (6, [0x20, 2, 0, 0]), (1, [RAW_BUTTON, 8, 1, 0]), (1, [RAW_BUTTON, 9, 0, 0]), (1, [0x70, 6, 1, 0]), (1, [RAW_BUTTON, 0x0A, 0xFE, 0])] {
            let mut bad = b;
            bad[i] = code;
            assert!(d.apply_buttons(&cx, bad).is_err(), "{i} {code:?}");
        }
        assert!(written(&mut d).is_empty());

        // a write that fails half way is put back, also a record the app cannot name and a macro
        let odd = [9, 0, 0, check(&[9, 0, 0])];
        d.sim.as_mut().unwrap().flash[0][0x64..0x68].copy_from_slice(&odd);
        d.read_all(&cx);
        let old = flash(&d);
        let mut half = cx.state().buttons.unwrap();
        assert_eq!(half[1], [RAW_BUTTON, 9, 0, 0]);
        (half[1], half[2]) = ([0, 0, 0, 0], [0x10, 2, 9, 0]);
        d.sim.as_mut().unwrap().skip = Some(2);
        assert!(d.apply_buttons(&cx, half).is_err());
        assert!(flash(&d)[..0x78] == old[..0x78]);
        d.resync = None;
        // the count and the end differ: two frames, the second one is not answered
        d.sim.as_mut().unwrap().skip = Some(1);
        assert!(d.upload_macro(&cx, &slots(2), &[]).is_err());
        assert!(flash(&d)[0x300..] == old[0x300..]);
        assert!(Fantech::new(&FANTECH_3311).apply_buttons(&cx, DEFAULT_BUTTONS).is_err());
        assert!(Fantech::new(&FANTECH_3311).upload_macro(&cx, &slots(1), &[]).is_err());
    }

    #[test]
    fn noir_profiles() {
        let (mut d, cx) = noir(&NOIR_M1NEX, true, true);
        d.set_profile(&cx, 2).unwrap();
        let st = cx.state();
        assert_eq!((st.profile, st.settings.clone().unwrap().active_stage), (Some(2), 1));
        assert!(d.set_profile(&cx, 5).is_err() && d.set_profile(&cx, 0).is_err());
        // switched on the mouse itself: nothing is written on top
        d.sim.as_mut().unwrap().profile = 0;
        written(&mut d);
        assert_eq!(d.apply_settings(&cx, st.settings.clone().unwrap()).unwrap_err(), OTHER_PROFILE);
        assert_eq!(cx.state().profile, Some(1));
        // its status event (bit 2) reads the new profile into State
        d.sim.as_mut().unwrap().profile = 1;
        let mut ev = [0u8; LEN];
        ev[6] = 4;
        d.status |= event(true, &ev);
        d.reread(&cx);
        assert_eq!((cx.state().profile, d.status), (Some(2), 0));
        assert_eq!((event(true, &[0; LEN]), event(false, &ev)), (1, 1));
        // another mouse behind the same receiver
        d.sim.as_mut().unwrap().id = (22, 1);
        assert_eq!(d.apply_buttons(&cx, DEFAULT_BUTTONS).unwrap_err(), OTHER_MOUSE);
        assert!(written(&mut d).is_empty());

        // a mouse whose reply carries no data has no profiles: the window is told so, everything else works
        let (mut d, cx) = noir(&NOIR_M1NEX, true, false);
        let st = cx.state();
        assert_eq!((st.profile, st.caps.unwrap().onboard.profiles, d.caps().onboard.profiles), (None, 0, 0));
        assert!(d.set_profile(&cx, 1).is_err());
        let mut s = st.settings.unwrap();
        s.debounce_ms = 4;
        d.apply_settings(&cx, s).unwrap();
        assert_eq!(written(&mut d), [(0xA9, vec![4, 0x51])]);
    }

    /// Unknown Fantech / Noir models never get DPI written: the caps say so, so the window and presets leave it alone.
    #[test]
    fn basic_caps_lock_the_dpi() {
        assert!(CAPS_FANTECH_BASIC.onboard.dpi_readonly && CAPS_NOIR_BASIC.onboard.dpi_readonly);
        assert!(!FANTECH_3395.caps.onboard.dpi_readonly);
    }
}
