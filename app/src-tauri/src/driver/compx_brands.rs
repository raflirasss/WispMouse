//! ATK, VXE (VGN) and other mice on the same Compx/BK chip as the Press Play Spirit Pro (driver/compx.rs).
//! One driver, one `Group` per sensor class; the exact mouse is found from its CID/MID, like the official hub does.
//!
//! Protocol (docs/compx-brands-protocol.md), proven from the official ATK V HUB web configurator (hub.atk.pro, build
//! 3.2.36, the hub ATK and VXE both point to). Its bundle was saved as text and read, never run. The hub's Compx
//! controller (`solutionProvider: COMPX`) speaks exactly the Spirit Pro protocol:
//! - 17-byte output/input report ID 8 on a vendor collection of usage page 0xFF02, usage 2 (`config_channels`; the hub
//!   picks the device by its FF04 collection, which has no such report, and the browser sends to the one that does):
//!   `08 cmd 00 addrHi addrLo len data[10] ck`, ck = (0x55 - sum(bytes 0..15)) & 0xFF; replies echo cmd.
//! - settings in a flash image, each value stored as [v, 0x55 - v]; DPI records [x, y, flags, check].
//! - the mouse is identified by GetMouseCIDMID (0x10), looked up in the hub's own CID/MID table.
//!
//! Differences from the Press Play driver: 8 DPI slots, DPI encoding by sensor (PAW3950
//! Ultra: 10-DPI steps below 10000), LOD codes by sensor, 12 macros, and the hub writes whole blocks (10 bytes from
//! address 0, two DPI stages = 8 bytes, 10 bytes from 169, 6 bytes from 181, two stage colours = 8 bytes, 8 bytes of
//! DPI light from 76). Wispmouse writes the same blocks and keeps every byte it does not manage exactly as read.
//! Buttons, shortcuts and macros go out without any frame around them, as in the hub.
//!
//! Per mouse (CID/MID): no DPI light on `NO_LIGHT` mice, five buttons on `NO_BOTTOM_BUTTON` mice. Per connection: the
//! hub offers 2000/4000/8000 Hz by the connection type in the reply to cmd 0x01 (a 4-byte challenge), and so do we.
//!
//! What we send is limited by `allowed()`: online / battery / version / CID-MID / connection-type queries, profile
//! read and select, flash reads inside the settings image and the button / macro blocks, and flash writes of the hub's
//! blocks only. Never factory reset (0x09), pairing (0x05/0x06/0x13), driver status (0x02), DFU/upgrade (0x0D), long
//! range (0x16) or dongle LEDs (0x14/0x18). Before the first button, light or macro write the mouse's
//! original memory is saved to a file (`CompxBrand::backup`).
//!
//! Replies are matched on cmd only (the addr/len echo is not proven yet), so apply_settings reads the image twice
//! and writes nothing unless both reads agree. One-field changes start from a fresh read (`fresh_settings`); a
//! polling / profile status event re-reads the image; CID/MID is checked again before reads and writes, since a
//! receiver is shared by all four groups. apply_settings writes nothing on top of a State known to be stale (a
//! re-read pending or a status event not handled yet): it reads the image into State and asks to apply again.
//! An unreadable polling or stage (and 8000 Hz on a model that is in no list) or a DPI record that does not decode is shown as 0 (`KEEP`); 0 in a request keeps the
//! stored value, 1..n is an explicit pick (see `Group::patch`).
//!
//! PAW3955 Master mice (`ATK_3955`) have their DPI rows at 0x1B00 and a few settings of their own; both are appended to the
//! image (see `IMAGE3955`), so they are compared, written and read back like the rest.
//!
//! Not handled here (left for later, see the doc): mice with table-encoded DPI (PAW3311, PAW3315, PAW3395SE)
//! and the hub's second family on usage page FF05 ("BITMOUSE", other protocol).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::compx::{all_slots, save_backup};
use super::compx_keys as keys;
use super::{
    check_settings, ButtonAction, Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Limits, Onboard, OTHER_PROFILE,
    RAW_BUTTON, TOGGLE,
};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{
    Battery, Button, Firmware, Light, MacroEvent, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD,
    MACRO_MODE_TOGGLE,
};

const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

pub const RID: u8 = 8;
pub const LEN: usize = 17;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Unsolicited status event: byte 6 bit 0 = DPI stage changed, bit 1 = polling, bit 2 = profile, bit 3 = DPI
/// light, bit 6 = battery.
const STATUS: u8 = 0x0A;
/// STATUS bits that change settings (stage, polling, profile, light): while one is pending, State may be stale.
const CHANGED: u8 = 0x0F;
const CIDMID: u8 = 0x10;
/// The hub's "DownLoadData": 4 bytes of its choice; the reply gives CID, MID and the connection type.
const CONNECTION: u8 = 0x01;
const CHALLENGE: [u8; 8] = [0x35, 0x9C, 0x4E, 0xD1, 0, 0, 0, 0];
const PROFILE_READ: u8 = 0x0E;
const PROFILE_SET: u8 = 0x0F;
const PROFILES: u8 = 4;
const VERSION: u8 = 0x12;
/// Firmware of the receiver (the hub's `GetDongleVersion`).
const RX_VERSION: u8 = 0x1D;
/// The light of a receiver with one LED group (the hub's `singleRgb`: `Set4KRGBMode` / `Get4KRGBMode`).
const LED_SET: u8 = 0x14;
const LED_GET: u8 = 0x15;
/// The hub's "Ultra Long Range Mode" (`SetFarDistanceMode` / `GetFarDistanceMode`).
const FAR_SET: u8 = 0x16;
const FAR_GET: u8 = 0x17;
const CHUNK: usize = 10;
/// Bytes of the settings image we read: everything up to the sensor block (181..186) and the RF byte after it.
const IMAGE: usize = 190;
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
/// How long the image read by `fresh_settings` counts as apply_settings' first of its two reads.
const FRESH_TTL: Duration = Duration::from_secs(2);
/// A settings re-read (after a status event) that was not answered is tried again this often, with short tries.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Flash replies carry the request's addr/len back in bytes 3..5? Not proven on hardware yet (the hub matches on
/// cmd only). Once a read-only check confirms it, set this: a reply for another address is then never taken.
/// Until then apply_settings reads the image twice and writes nothing unless both reads agree.
const REPLY_ECHOES_ADDR: bool = false;

// flash addresses (ATK hub enum `Address`)
const A_RATE: usize = 0;
const A_COUNT: usize = 2; // "maxDpi": number of stages, only written on a PAW3955 Master
const A_STAGE: usize = 4;
const A_BHOP: usize = 6; // the hub's wheel anti-mistouch, ms / 10, 0 = off
const A_LOD: usize = 10; // "silentHeight"
const A_ANGLE: usize = 189; // sensor angle: [degrees (i8), check, on, check]
const A_DYNAMIC: usize = 6960; // dynamic sensitivity: [on, check, curve, check]
const A_CENTER: usize = 6984; // sensor centre point: [on, check, position, check]
/// Settings with a command of their own, no flash address: they get a number behind the flash.
const V_FAR: usize = 0x1_0000;
const V_LED: usize = 0x1_0001;
const A_DPI: usize = 12; // dpi1..dpi8, 4 bytes each
const A_DEBOUNCE: usize = 169; // "stabilizationTime"
const A_MOTION_SYNC: usize = 171;
const A_SLEEP: usize = 173; // "closeLedTime", seconds / 10
const A_ANGLE_SNAP: usize = 175; // "linearCorrection"
const A_RIPPLE: usize = 177;
const A_SENSOR_BLOCK: usize = 181; // sensorEnable, sensorTime, sensorModel
const A_SENSOR_MODE: usize = 185; // "sensorModel": 0 basic, 1 competitive, 2 MAX (PAW3955 Master with CID 1)
const A_COLOR: usize = 44; // dpi1Color..dpi8Color, [r, g, b, check] each, two at a time like the DPI
const A_EFFECT: usize = 76; // "dpiRGBLightingEffects": 1 steady, 2 breathing; [0, 0] while the light is off
const A_BRIGHT: usize = 78;
const A_SPEED: usize = 80;
const A_LIGHT_ON: usize = 82; // "dpiRGBEnable"
/// DPI slots in the image (the hub writes them two at a time at 12, 20, 28, 36).
const SLOTS: usize = crate::protocol::STAGES;
/// Stored brightness and speed of the hub's three levels.
const BRIGHT: [u8; 3] = [16, 128, 255];
const SPEED: [u8; 3] = [1, 3, 5];
/// `rate_idx` / `active_stage` of a stored value that cannot be shown: 8000 Hz on an unknown model, or a polling or stage
/// that cannot be read. parse() and read_stage() put it in State; in a request it means "keep what the mouse has"
/// (`Group::patch`).
const KEEP: u8 = 0;
/// Unknown model: block 0 would be written while it keeps the 8000 Hz code, which is never written there.
const POLL_HIGH: &str = "polling di mouse di atas 1000 Hz (diatur dari ATK HUB): pilih 125–1000 Hz dulu";
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

/// The only (address, length) blocks we write, exactly as the hub's SetEEPROM frames.
const BLOCKS: [(usize, usize); 13] = [
    (0, 10),
    (A_LOD, 2),
    (12, 8),
    (20, 8),
    (28, 8),
    (36, 8),
    (A_COLOR, 8),
    (52, 8),
    (60, 8),
    (68, 8),
    (A_EFFECT, 8),
    (A_DEBOUNCE, 10),
    (A_SENSOR_BLOCK, 6),
];

/// Debounce values the hub offers (ms); `no_zero_debounce` mice leave out 0.
const DEBOUNCE: &[u8] = &[0, 1, 2, 4, 8, 15, 20];

/// DPI encoding family, from the hub's per-sensor functions.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sensor {
    /// PAW3395 / PAW3395 Ultra: 100..30000, 50 steps.
    P3395,
    /// PAW3950 / PAW3950DM: 50..36000, 50 steps, 100 steps above 30000 (flags 0x11).
    P3950,
    /// CORE26K: 50..26000, 50 steps, no flags.
    Core26k,
    /// PAW3950 Ultra: 10..42000; 10 steps up to 10000, 50 up to 30000 (flags 0x22), 100 above (flags 0x33).
    P3950Ultra,
    /// PAW3955 Master: 8 rows of 6 bytes at 0x1B00 (`[x lo, x hi, y lo, y hi, flags, check]`, value - 1), 1..39999 in steps
    /// of 1, 40000..50000 in steps of 2 (stored halved, flags 0x11).
    /// ATK HUB 3.2.37 (`paw3955Dpi1..8`, `MousePaw3955DpiGear`, `kr()`) and OpenMouse (atk/index.ts, tested on its A9 Mini +) agree.
    P3955,
}

/// One mouse model of the hub's CID/MID table.
#[derive(Debug, PartialEq)]
pub struct Mouse {
    pub cid: u8,
    pub mid: u8,
    pub name: &'static str,
    pub sensor: Sensor,
    /// The hub hides the 0 ms debounce option for this mouse.
    pub no_zero_debounce: bool,
}

/// One driver instance: a set of mice with the same sensor class (so one `Caps`), on one brand's IDs.
pub struct Group {
    /// The caps of every mouse of the group, by what it lacks: [nothing, the bottom button, the light, both]. They
    /// differ in nothing else.
    variants: &'static [Caps; 4],
    /// = variants[0], shown while the mouse is not known.
    pub caps: &'static Caps,
    sensor: Sensor,
    usage_page: u16,
    usage: u16,
    /// Every (VID, PID) that may hold one of these mice (= caps.usb_ids).
    ids: &'static [(u16, u16)],
    /// The receivers (2.4 GHz dongles) among `ids`.
    receivers: &'static [(u16, u16)],
    mice: &'static [Mouse],
}

const SLEEP: &[(u16, &str)] = &[
    (3, "30 dtk"),
    (6, "1 mnt"),
    (12, "2 mnt"),
    (18, "3 mnt"),
    (30, "5 mnt"),
    (120, "20 mnt"),
    (150, "25 mnt"),
    (180, "30 mnt"),
];
const SENSOR_MODE: &[(u16, &str)] = &[(0, "Dasar"), (1, "Kompetitif")];
const LOD_12: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
const LOD_3950: &[(u16, &str)] = &[(3, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
/// PAW3950 Ultra LOD ("SilenceHeightUltimate"): code 1..11 = 0.7..1.7 mm.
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

/// (Settings.extras key, flash address) of every extra, all [value, check] pairs.
const EXTRAS: &[(&str, usize)] = &[
    ("lod", A_LOD),
    ("motion_sync", A_MOTION_SYNC),
    ("angle_snap", A_ANGLE_SNAP),
    ("ripple", A_RIPPLE),
    ("sensor_mode", A_SENSOR_MODE),
    ("sleep", A_SLEEP),
];

macro_rules! extras {
    ($lod:expr) => {
        [
            Extra { key: "lod", label: "Lift-off distance", options: $lod },
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sensor_mode", label: "Mode sensor", options: SENSOR_MODE },
            Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
        ]
    };
}
static EXTRAS_12: [Extra; 6] = extras!(LOD_12);
static EXTRAS_3950: [Extra; 6] = extras!(LOD_3950);
static EXTRAS_ULTRA: [Extra; 6] = extras!(LOD_ULTRA);
const SENSOR_MODE_MAX: &[(u16, &str)] = &[(0, "Dasar"), (1, "Kompetitif"), (2, "MAX")];
/// Everything a PAW3955 Master can have; `caps_3955` leaves out what the open one has not.
static EXTRAS_3955: [Extra; 12] = {
    let [lod, sync, snap, ripple, _, sleep] = extras!(LOD_ULTRA);
    [
        lod,
        sync,
        snap,
        ripple,
        Extra { key: "sensor_mode", label: "Mode sensor", options: SENSOR_MODE_MAX },
        sleep,
        Extra { key: FAR, label: "Mode jarak jauh", options: TOGGLE },
        Extra {
            key: LED,
            label: "Lampu receiver",
            options: &[(0, "Mati"), (1, "Polling rate"), (2, "Level baterai"), (3, "Baterai lemah")],
        },
        Extra { key: ANGLE, label: "Sudut sensor", options: &[] },
        Extra { key: CENTER, label: "Titik tengah sensor", options: &[] },
        Extra {
            key: DYNAMIC,
            label: "Sensitivitas dinamis",
            options: &[(0, "Mati"), (1, "Klasik"), (2, "Natural"), (3, "Lompat")],
        },
        Extra {
            key: BHOP,
            label: "Anti salah scroll",
            options: &[
                (0, "Mati"), (100, "100 ms"), (150, "150 ms"), (200, "200 ms"), (250, "250 ms"), (300, "300 ms"),
                (350, "350 ms"), (400, "400 ms"), (450, "450 ms"), (500, "500 ms"), (550, "550 ms"), (600, "600 ms"),
                (650, "650 ms"), (700, "700 ms"), (750, "750 ms"), (800, "800 ms"), (850, "850 ms"), (900, "900 ms"),
                (950, "950 ms"), (1000, "1000 ms"),
            ],
        },
    ]
};
const FAR: &str = "far_distance";
const LED: &str = "dongle_led";
const ANGLE: &str = "angle_tune"; // slider, 0 = off
const CENTER: &str = "sensor_center"; // slider, 0 = off
const DYNAMIC: &str = "dynamic_sens"; // 0 = off, else the hub's curve + 1 (its custom curve is not offered)
const BHOP: &str = "bhop"; // ms

const RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// For a model that is in no list.
const RATES_4K: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
/// Seen running at 8000 Hz on a real mouse (OpenMouse captures and notes): ATK A9 Ultimate and X1 PRO MAX. Whether the
/// other models would with a faster receiver is not known, so nothing is promised for them.
const SEEN_8K: [(u8, u8); 2] = [(1, 3), (2, 39)];

const LIGHT: Lighting =
    Lighting { stage_colors: true, effects: &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")], brightness: (1, 3), speed: (1, 3) };

/// One `Caps` per combination of light / bottom button (`Group::variants`).
macro_rules! variants {
    ($($arg:expr),+ $(,)?) => {
        [caps($($arg),+, true, true), caps($($arg),+, true, false), caps($($arg),+, false, true), caps($($arg),+, false, false)]
    };
}

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi: (u16, u16, u16),
    dpi_ranges: &'static [DpiRange],
    extras: &'static [Extra],
    usb_ids: &'static [(u16, u16)],
    light: bool,
    bottom_button: bool,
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
        // 2000 / 4000 / 8000 Hz only where the connection takes it (State.limits, from `max_hz`)
        rates_hz: &RATES,
        debounce_max: 20,
        // the hub's list; `no_zero_debounce` mice leave out 0 (State.limits once the mouse is identified)
        debounce_opts: DEBOUNCE,
        dpi_ranges,
        // DPI slots in the image (stage count 1..8 at address 2)
        max_stages: SLOTS as u8,
        scroll_reverse: false,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard {
            lighting: if light { Some(LIGHT) } else { None },
            remappable: if bottom_button { &[1, 2, 3, 4, 5] } else { &[1, 2, 3, 4] },
            button_actions: ACTIONS,
            macro_slots: MACRO_SLOTS as u8,
            macro_min_events: 2,
            macro_max_events: keys::MACRO_MAX_EVENTS as u8,
            macro_max_delay: u16::MAX,
            macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE, keys::MACRO_MODE_ANY],
            macro_max_count: REPEAT_MAX,
            macro_whole_pool: false,
            macro_readable: true,
            combo_max_keys: 3,
            profiles: PROFILES,
            ..super::NO_ONBOARD
        },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        // the ATK HUB desktop client's process name is not proven yet; the web hub needs no exe
        official_exe: None,
        usb_ids,
    }
}

pub static CAPS_ATK_3395: [Caps; 4] =
    variants!("atk-3395", "ATK / VXE (PAW3395)", NAMES_P3395, (100, 30000, 50), &[], &EXTRAS_12, USB_P3395);
pub static CAPS_ATK_3950: [Caps; 4] = variants!(
    "atk-3950",
    "ATK / VXE (PAW3950)",
    NAMES_P3950,
    (50, 36000, 50),
    &[DpiRange { min: 50, max: 30000, step: 50 }, DpiRange { min: 30100, max: 36000, step: 100 }],
    &EXTRAS_3950,
    USB_P3950,
);
pub static CAPS_ATK_26K: [Caps; 4] =
    variants!("atk-26k", "VXE (CORE26K)", NAMES_CORE26K, (50, 26000, 50), &[], &EXTRAS_12, USB_CORE26K);
pub static CAPS_ATK_3950U: [Caps; 4] = variants!(
    "atk-3950u",
    "ATK / VXE (PAW3950 Ultra)",
    NAMES_P3950ULTRA,
    (10, 42000, 10),
    &[
        DpiRange { min: 10, max: 10000, step: 10 },
        DpiRange { min: 10050, max: 30000, step: 50 },
        DpiRange { min: 30100, max: 42000, step: 100 },
    ],
    &EXTRAS_ULTRA,
    USB_P3950ULTRA,
);
/// The hub's limits for this sensor. Stage 40000 and up is stored halved, so only even values.
pub static CAPS_ATK_3955: [Caps; 4] = {
    const R: &[DpiRange] = &[DpiRange { min: 1, max: 39999, step: 1 }, DpiRange { min: 40000, max: 50000, step: 2 }];
    let [mut a, mut b, mut c, mut d] =
        variants!("atk-3955", "ATK (PAW3955 Master)", NAMES_P3955, (1, 50000, 1), R, &EXTRAS_3955, USB_P3955);
    a.onboard.stages_editable = true;
    b.onboard.stages_editable = true;
    c.onboard.stages_editable = true;
    d.onboard.stages_editable = true;
    [a, b, c, d]
};

/// The caps of one PAW3955 Master, made once: what the hub offers depends on the model, and the light on the receiver.
fn caps_3955(m: &Mouse, led: bool) -> &'static Caps {
    static MADE: Mutex<Vec<((u8, u8, bool), &'static Caps)>> = Mutex::new(Vec::new());
    let id = (m.cid, m.mid);
    let mut made = MADE.lock().unwrap();
    if let Some((_, c)) = made.iter().find(|(k, _)| *k == (m.cid, m.mid, led)) {
        return c;
    }
    let mut c = CAPS_ATK_3955[2 * NO_LIGHT.contains(&id) as usize + NO_BOTTOM_BUTTON.contains(&id) as usize].clone();
    let mag = [(2, 134), (2, 135)].contains(&id);
    let mut extras = EXTRAS_3955.to_vec();
    extras.retain(|x| match x.key {
        LED => led,
        // the hub offers these on CID 1 without looking at the firmware; on CID 2 it asks its server
        ANGLE | BHOP => m.cid == 1,
        DYNAMIC => !mag,
        // the four mice with the other centre record (x and y) are left out
        CENTER => !mag && !CENTER_XY.contains(&id),
        _ => true,
    });
    if m.cid != 1 {
        extras.iter_mut().filter(|x| x.key == "sensor_mode").for_each(|x| x.options = SENSOR_MODE);
    }
    c.extras = Box::leak(extras.into_boxed_slice());
    let c: &'static Caps = Box::leak(Box::new(c));
    made.push(((m.cid, m.mid, led), c));
    c
}
/// The ATK A9 Air + behind its 8K receiver, for the window's preview (`export_mock_caps`).
#[cfg(test)]
pub fn a9_air_plus_caps() -> &'static Caps {
    caps_3955_of(1, 54, true)
}
#[cfg(test)]
pub fn caps_3955_of(cid: u8, mid: u8, led: bool) -> &'static Caps {
    caps_3955(ATK_3955.mouse(cid, mid).unwrap(), led)
}
/// `SensorCenterPointV2` in the hub's list.
const CENTER_XY: &[(u8, u8)] = &[(1, 80), (1, 84), (1, 92), (1, 94)];
/// Receivers the hub marks `singleRgb`.
const LED_RECEIVERS: &[(u16, u16)] = &[
    (0x373B, 0x11CD), (0x373B, 0x11D8), (0x373B, 0x11D9), (0x373B, 0x11FD), (0x373B, 0x1278), (0x373B, 0x1279),
    (0x373B, 0x12CC), (0x373B, 0x12E9), (0x373B, 0x1303),
];

const fn atk(variants: &'static [Caps; 4], sensor: Sensor) -> Group {
    let caps = &variants[0];
    Group { variants, caps, sensor, usage_page: 0xFF04, usage: 2, ids: caps.usb_ids, receivers: ATK_RECEIVERS, mice: ATK_MICE }
}
pub static ATK_3395: Group = atk(&CAPS_ATK_3395, Sensor::P3395);
pub static ATK_3950: Group = atk(&CAPS_ATK_3950, Sensor::P3950);
pub static ATK_26K: Group = atk(&CAPS_ATK_26K, Sensor::Core26k);
pub static ATK_3950U: Group = atk(&CAPS_ATK_3950U, Sensor::P3950Ultra);
pub static ATK_3955: Group = atk(&CAPS_ATK_3955, Sensor::P3955);

/// `Driver::family`: ATK's vendor id on the Compx config page. BITMOUSE mice use FF05 (bitmouse.rs), never FF04.
static ATK_FAMILY: [(u16, u16); 1] = [(0x373B, 0xFF04)];

/// The ATK group that opens an ATK mouse whose CID/MID is in no list. Every group looks at unlisted ids (a listed
/// model on a new id belongs to its sensor's group); only this one takes an unlisted model.
fn is_home(g: &Group) -> bool {
    std::ptr::eq(g, &ATK_3395)
}

/// An ATK Compx mouse whose model is in no list: its CID is one of the hub's mouse CIDs, its MID is new.
fn unknown_atk(id: (u8, u8)) -> bool {
    ATK_MICE.iter().any(|m| m.cid == id.0) && !ATK_MICE.iter().any(|m| (m.cid, m.mid) == id)
}

/// The collections of one (VID, PID) that take this driver's frames: report 8 in and out, 17 bytes with its id.
/// The hub picks a device by its FF04 / 2 collection and then calls `sendReport(8)`; the browser finds the collection
/// that has report 8. Windows gives each collection its own path, so that choice is made here. On a real mouse
/// (OpenMouse captures/atk-a9-plus-nk @f9aa90b, cable and receiver) FF04 / 2 has only feature report 6, so every write to
/// it fails with code 1, and FF02 / 2 is there twice: report 8 (17 bytes) and report 0x13 (20 bytes).
fn config_channels(cols: Vec<(String, hid::Collection)>, page: u16, usage: u16) -> Vec<String> {
    if !cols.iter().any(|(_, c)| (c.page, c.usage) == (page, usage)) {
        return Vec::new(); // not a device the hub would take
    }
    cols.into_iter()
        .filter(|(_, c)| [page, REPORT_PAGE].contains(&c.page) && c.usage == usage && [c.in_len, c.out_len] == [LEN as u16; 2])
        .map(|(p, _)| p)
        .collect()
}
const REPORT_PAGE: u16 = 0xFF02;

/// The unlisted ids that may be spoken to: the vendor id also covers keyboards and headsets, so only a device with a
/// mouse collection gets a report.
fn mice_only(ids: Vec<u16>, is_mouse: impl Fn(u16) -> bool) -> Vec<u16> {
    ids.into_iter().filter(|&p| is_mouse(p)).collect()
}

/// (CID, MID, name) of ATK models in the hub's list whose sensor this codec does not have (PAW3311, PAW3395SE): they stay on the unknown-model path (`ATK_BASIC`, DPI read-only) and only show their real name here.
/// From ATK HUB 3.2.37 (static analysis of its public JS bundles, nothing executed). The sensor is in the comment.
const UNLISTED_NAMES: &[(u8, u8, &str)] = &[
    (2, 77, "ATK X1 SE NK"), // PAW3395SE
    (2, 79, "ATK U2 NK"), // PAW3395SE
    (2, 84, "ATK A9 NK"), // PAW3395SE
    (2, 88, "ATK A9 SE NK"), // PAW3311
    (2, 90, "ATK X1E"), // PAW3395SE
    (2, 92, "ATK U2 SE NK"), // PAW3311
    (2, 94, "DRAGONFLY F1 V2 NK"), // PAW3395SE
    (2, 95, "DRAGONFLY F1 V2 SE NK"), // PAW3311
    (2, 97, "ATK Y9 NK"), // PAW3395SE
    (2, 98, "ATK Y9 SE NK"), // PAW3311
    (2, 99, "ATK A9"), // PAW3395SE
    (2, 107, "ATK A9 X"), // PAW3395SE
    (2, 109, "ATK U2"), // PAW3395SE
    (2, 120, "ATK A9 NB"), // PAW3395SE
];

/// The stand-in `Mouse` of an unknown ATK model, made once per CID/MID (reconnects reuse it).
fn stand_in(cid: u8, mid: u8, sensor: Sensor) -> &'static Mouse {
    static MADE: Mutex<Vec<&'static Mouse>> = Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap();
    if let Some(m) = made.iter().find(|m| (m.cid, m.mid) == (cid, mid)) {
        return m;
    }
    let name = UNLISTED_NAMES.iter().find(|n| (n.0, n.1) == (cid, mid)).map_or(ATK_BASIC.name, |n| n.2);
    let m: &'static Mouse = Box::leak(Box::new(Mouse { cid, mid, name, sensor, no_zero_debounce: true }));
    made.push(m);
    m
}

/// Debounce every ATK mouse takes (`no_zero_debounce` mice have no 0 ms).
const DEBOUNCE_NO_ZERO: &[u8] = &[1, 2, 4, 8, 15, 20];

/// An ATK Compx mouse whose model is in no list (`model_known` false). Its sensor is not known, and the DPI record
/// is encoded per sensor (a PAW3950 Ultra reads the PAW3395's codes as a fifth of the DPI), so DPI and the
/// sensor-specific extras (LOD, sensor mode) are never written: only polling, debounce (without 0 ms) and the active
/// stage, which are the same on every sensor. DPI is shown as the PAW3395 / PAW3950 / CORE26K codec reads it.
/// No buttons, macros, light or profiles.
pub static ATK_BASIC: Caps = {
    let mut c = caps("atk-unknown", "ATK (model belum dikenal)", &[], (100, 30000, 50), &[], &[], &[], false, false);
    c.buttons = false;
    c.macros = false;
    c.rates_hz = &RATES_4K;
    c.debounce_opts = DEBOUNCE_NO_ZERO;
    c.onboard = Onboard { dpi_readonly: true, ..super::NO_ONBOARD };
    c
};

// ---------- frames ----------

fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

fn frame(cmd: u8, addr: u16, len: u8, data: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = cmd;
    f[3] = (addr >> 8) as u8;
    f[4] = addr as u8;
    f[5] = len;
    f[6..6 + data.len()].copy_from_slice(data);
    f[16] = check(&f[..16]);
    f
}

pub fn req_online() -> [u8; LEN] {
    frame(ONLINE, 0, 0, &[])
}
pub fn req_battery() -> [u8; LEN] {
    frame(BATTERY, 0, 0, &[])
}
pub fn req_version() -> [u8; LEN] {
    frame(VERSION, 0, 0, &[])
}
pub fn req_cidmid() -> [u8; LEN] {
    frame(CIDMID, 0, 0, &[])
}
pub fn req_read(addr: usize, len: usize) -> [u8; LEN] {
    frame(FLASH_READ, addr as u16, len as u8, &[])
}
fn req_connection() -> [u8; LEN] {
    frame(CONNECTION, 0, 8, &CHALLENGE)
}
fn req_profile() -> [u8; LEN] {
    frame(PROFILE_READ, 0, 0, &[])
}
/// `n` is 1-based.
fn req_set_profile(n: u8) -> [u8; LEN] {
    frame(PROFILE_SET, 0, 1, &[n - 1])
}
pub fn req_write(addr: usize, data: &[u8]) -> [u8; LEN] {
    frame(FLASH_WRITE, addr as u16, data.len() as u8, data)
}

/// The frame that puts `data` at `addr`, which can be one of the settings with their own command.
fn write_frame(addr: usize, data: &[u8]) -> [u8; LEN] {
    match addr {
        V_FAR => frame(FAR_SET, 0, CHUNK as u8, &data[..1]),
        V_LED => frame(LED_SET, 0, CHUNK as u8, &data[..1]),
        _ => req_write(addr, data),
    }
}

fn pair(img: &[u8], a: usize) -> Option<u8> {
    (img[a + 1] == check(&img[a..a + 1])).then_some(img[a])
}

fn put_pair(img: &mut [u8], a: usize, v: u8) {
    img[a] = v;
    img[a + 1] = check(&[v]);
}

/// A valid reply to `cmd`.
fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.len() >= LEN && r[0] == RID && r[1] == cmd && r[16] == check(&r[..16])
}

/// `r` answers request `f`: same cmd, valid check, and (once `echo` is proven) the same flash address and length.
fn answers(f: &[u8; LEN], r: &[u8], echo: bool) -> bool {
    is_reply(r, f[1]) && (!echo || !matches!(f[1], FLASH_READ | FLASH_WRITE) || r[3..6] == f[3..6])
}

/// Sleep codes ("closeLedTime", seconds / 10) the hub offers.
fn sleep_ok(code: u8) -> bool {
    SLEEP.iter().any(|&(c, _)| c == code as u16)
}

/// The only frames this driver sends (any group: the blocks are the same for every Compx mouse of the hub).
pub fn allowed(f: &[u8; LEN]) -> bool {
    if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) {
        return false;
    }
    let addr = (f[3] as usize) << 8 | f[4] as usize;
    let len = f[5] as usize;
    let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
    let d = &f[6..16];
    let ok_pair = |i: usize| d[i + 1] == check(&d[i..i + 1]);
    match f[1] {
        ONLINE | BATTERY | VERSION | CIDMID | PROFILE_READ | RX_VERSION | FAR_GET | LED_GET => addr == 0 && len == 0 && zero(6..16),
        CONNECTION => addr == 0 && len == 8 && zero(10..16),
        // long range off / on; receiver light off, polling, battery, low battery
        FAR_SET => addr == 0 && len == CHUNK && d[0] <= 1 && zero(7..16),
        LED_SET => addr == 0 && len == CHUNK && d[0] <= 3 && zero(7..16),
        PROFILE_SET => addr == 0 && len == 1 && d[0] < PROFILES && zero(7..16),
        FLASH_READ => {
            let shortcuts = keys::shortcut_addr(0)..=keys::shortcut_addr(keys::KEY_COUNT);
            let macros = keys::macro_addr(0)..=keys::macro_addr(MACRO_SLOTS);
            let rows = A_DPI3955..=A_DPI3955 + SLOTS * ROW3955;
            let own = [A_ANGLE..=A_ANGLE + 4, A_DYNAMIC..=A_DYNAMIC + 4, A_CENTER..=A_CENTER + 4];
            (1..=CHUNK).contains(&len)
                && zero(6..16)
                && [0..=IMAGE, shortcuts, macros, rows].iter().chain(&own).any(|r| r.contains(&addr) && r.contains(&(addr + len)))
        }
        // one PAW3955 Master DPI row, exactly as the hub makes it for x = y
        FLASH_WRITE if (A_DPI3955..A_DPI3955 + SLOTS * ROW3955).contains(&addr) => {
            (addr - A_DPI3955) % ROW3955 == 0
                && len == ROW3955
                && zero(12..16)
                && matches!(read_row_3955(&d[..6]), Row::Ok(v) if row_3955(v) == d[..6])
        }
        // sensor angle -30..30, dynamic sensitivity curve 0..2, centre point 0..200: off or on, with their checks
        FLASH_WRITE if [A_ANGLE, A_DYNAMIC, A_CENTER].contains(&addr) => {
            let (on, v) = if addr == A_ANGLE { (d[2], d[0]) } else { (d[0], d[2]) };
            let value = match addr {
                A_ANGLE => (-30..=30).contains(&(v as i8)),
                A_DYNAMIC => v <= 3,
                _ => v <= 200,
            };
            len == 4 && zero(10..16) && ok_pair(0) && ok_pair(2) && on <= 1 && value
        }
        // buttons, shortcuts, macros
        FLASH_WRITE if (keys::KEYS_ADDR..A_DEBOUNCE).contains(&addr) || addr >= keys::shortcut_addr(0) => {
            len <= CHUNK && zero(6 + len..16) && key_write_ok(addr, &d[..len])
        }
        FLASH_WRITE => {
            if !BLOCKS.contains(&(addr, len)) || !zero(6 + len..16) {
                return false;
            }
            match addr {
                // polling 125..8000 Hz (the link and the model are checked in apply_settings), stage count 1..8, stage below the count; 6..9 as read
                A_RATE => {
                    [0, 2, 4].iter().all(|&i| ok_pair(i))
                        && rate_idx(d[0]).is_some()
                        && (1..=SLOTS as u8).contains(&d[2])
                        && d[4] < d[2]
                }
                A_LOD => ok_pair(0) && (1..=11).contains(&d[0]),
                // debounce and sleep from the hub's lists, toggles 0/1
                A_DEBOUNCE => {
                    [0, 2, 4, 6, 8].iter().all(|&i| ok_pair(i))
                        && DEBOUNCE.contains(&d[0])
                        && d[2] <= 1
                        && sleep_ok(d[4])
                        && d[6] <= 1
                        && d[8] <= 1
                }
                // sensor sleep enable / time as read (valid pairs), sensor mode 0..2 (2 only where the caps offer it)
                A_SENSOR_BLOCK => [0, 2, 4].iter().all(|&i| ok_pair(i)) && d[4] <= 2,
                // on with an effect, or off with none ([0, 0], as the hub stores it); levels as read or the hub's
                A_EFFECT => {
                    [2, 4, 6].iter().all(|&i| ok_pair(i))
                        && (d[6] == 1 && ok_pair(0) && (1..=2).contains(&d[0]) || d[6] == 0 && d[..2] == [0, 0])
                }
                // two DPI or colour records, each with its own check byte
                _ => [0, 4].iter().all(|&i| d[i + 3] == check(&d[i..i + 3])),
            }
        }
        _ => false,
    }
}

impl Sensor {
    fn dpi_ok(self, dpi: u16) -> bool {
        match self {
            Sensor::P3395 => (100..=30000).contains(&dpi) && dpi % 50 == 0,
            Sensor::P3950 => (50..=36000).contains(&dpi) && dpi % if dpi > 30000 { 100 } else { 50 } == 0,
            Sensor::Core26k => (50..=26000).contains(&dpi) && dpi % 50 == 0,
            Sensor::P3955 => (1..40000).contains(&dpi) || (40000..=50000).contains(&dpi) && dpi % 2 == 0,
            Sensor::P3950Ultra => {
                let step = match dpi {
                    0..=10000 => 10,
                    10001..=30000 => 50,
                    _ => 100,
                };
                (10..=42000).contains(&dpi) && dpi % step == 0
            }
        }
    }

    /// Why `dpi` is refused, with the valid steps (the window translates these texts).
    fn dpi_error(self, dpi: u16) -> String {
        match self {
            Sensor::P3950 => format!("DPI {dpi} tidak didukung: di atas 30000 harus kelipatan 100"),
            Sensor::P3950Ultra => {
                format!("DPI {dpi} tidak didukung: sampai 10000 kelipatan 10, sampai 30000 kelipatan 50, di atasnya kelipatan 100")
            }
            Sensor::P3955 => format!("DPI {dpi} tidak didukung: 1–50000, mulai 40000 kelipatan 2"),
            Sensor::P3395 | Sensor::Core26k => format!("DPI {dpi} tidak didukung mouse ini"),
        }
    }

    /// DPI record [x, y, flags, check] with x = y, as the hub's per-sensor encoders build it.
    pub fn encode_dpi(self, dpi: u16) -> [u8; 4] {
        let (code, flags) = match self {
            Sensor::P3395 | Sensor::P3950 if dpi > 30000 => (dpi / 100 - 1, 0x11),
            Sensor::P3395 | Sensor::P3950 | Sensor::Core26k => (dpi / 50 - 1, 0),
            Sensor::P3950Ultra if dpi <= 10000 => (dpi / 10 - 1, 0),
            Sensor::P3950Ultra if dpi <= 30000 => ((dpi - 10050) / 50, 0x22),
            Sensor::P3950Ultra => ((dpi / 2 - 10050) / 50, 0x33),
            // never used: this sensor has 6-byte rows (`row_3955`)
            Sensor::P3955 => (0, 0),
        };
        let lo = code as u8;
        let hi = ((code >> 8) & 3) as u8;
        let b2 = flags | hi << 6 | hi << 2;
        [lo, lo, b2, check(&[lo, lo, b2])]
    }

    /// X DPI of a record, with the hub's per-sensor decoders. None for a bad check or a value out of range.
    pub fn decode_dpi(self, r: &[u8]) -> Option<u16> {
        if r[3] != check(&r[..3]) {
            return None;
        }
        let ex = r[2] as u32;
        let code = r[0] as u32 | ((ex >> 2) & 3) << 8;
        let dbl = if ex & 1 != 0 { 2 } else { 1 };
        let dpi = match self {
            Sensor::P3395 | Sensor::P3950 => (code + 1) * 50 * dbl,
            Sensor::Core26k => (code + 1) * if ex & 2 != 0 { 100 } else { 50 } * dbl,
            Sensor::P3950Ultra if ex & 2 != 0 => (code * 50 + 10050) * dbl,
            Sensor::P3950Ultra => (code + 1) * 10 * dbl,
            Sensor::P3955 => return None,
        };
        let dpi = u16::try_from(dpi).ok()?;
        self.dpi_ok(dpi).then_some(dpi)
    }
}

/// Where the PAW3955 Master's DPI rows are, and how many bytes one takes.
const A_DPI3955: usize = 0x1B00;
const ROW3955: usize = 6;
/// An image of a PAW3955 Master has its 8 rows appended after the usual `IMAGE` bytes, then the settings of its own.
/// A row that was not answered is all FF; a setting that was not answered (or that this mouse has not) is all 0, which
/// never has a valid check.
const X_ANGLE: usize = IMAGE + SLOTS * ROW3955;
const X_DYNAMIC: usize = X_ANGLE + 4;
const X_CENTER: usize = X_DYNAMIC + 4;
const X_FAR: usize = X_CENTER + 4;
const X_LED: usize = X_FAR + 2;
const IMAGE3955: usize = X_LED + 2;
/// (extra, where it is written, bytes there, place in the image). The two commands are kept as [value, check] pairs.
const OWN: [(&str, usize, usize, usize); 5] = [
    (ANGLE, A_ANGLE, 4, X_ANGLE),
    (DYNAMIC, A_DYNAMIC, 4, X_DYNAMIC),
    (CENTER, A_CENTER, 4, X_CENTER),
    (FAR, V_FAR, 2, X_FAR),
    (LED, V_LED, 2, X_LED),
];

/// One DPI row (x = y), as the hub's `MousePaw3955DpiGear.create` builds it.
pub fn row_3955(dpi: u16) -> [u8; ROW3955] {
    let (base, flags) = if dpi < 40000 { (dpi.max(1) - 1, 0) } else { (dpi / 2 - 1, 0x11) };
    let (lo, hi) = (base as u8, (base >> 8) as u8);
    [lo, hi, lo, hi, flags, check(&[lo, hi, lo, hi, flags])]
}

/// What a DPI row says. The hub only warns about a wrong check byte and lets X and Y differ, so both are shown too.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Row {
    Ok(u16),
    BadCheck(u16),
    /// X, Y
    Differ(u16, u32),
    /// Not a DPI this sensor has.
    Range(u32),
    /// All FF or all 0: nothing is stored there, or it was not answered.
    Empty,
}

pub fn read_row_3955(r: &[u8]) -> Row {
    if r.len() < ROW3955 || [0, 0xFF].iter().any(|v| r[..ROW3955].iter().all(|b| b == v)) {
        return Row::Empty;
    }
    let axis = |lo: u8, hi: u8, doubled: bool| (u32::from(lo) | u32::from(hi) << 8) + 1 << u32::from(doubled);
    let (x, y) = (axis(r[0], r[1], r[4] & 1 != 0), axis(r[2], r[3], r[4] & 0x10 != 0));
    match u16::try_from(x) {
        Ok(x) if Sensor::P3955.dpi_ok(x) => match (r[5] == check(&r[..5]), x as u32 == y) {
            (false, _) => Row::BadCheck(x),
            (_, false) => Row::Differ(x, y),
            _ => Row::Ok(x),
        },
        _ => Row::Range(x),
    }
}

/// The DPI shown for a row (its X), None when there is none.
pub fn decode_row_3955(r: &[u8]) -> Option<u16> {
    match read_row_3955(r) {
        Row::Ok(x) | Row::BadCheck(x) | Row::Differ(x, _) => Some(x),
        Row::Range(_) | Row::Empty => None,
    }
}

/// The settings of a PAW3955 Master's own, where the mouse gave a valid value.
fn own_3955(img: &[u8]) -> Vec<(&'static str, u16)> {
    let (at, two) = (|a| pair(img, a), |a| pair(img, a).zip(pair(img, a + 2)));
    let angle = two(X_ANGLE).and_then(|(v, on)| match on {
        0 => Some(0),
        1 => Some(v as i8 as i16 as u16),
        _ => None,
    });
    let dynamic = two(X_DYNAMIC).and_then(|(on, curve)| match (on, curve) {
        (0, _) => Some(0),
        (1, 0..=2) => Some(curve as u16 + 1),
        _ => None,
    });
    let center = two(X_CENTER).and_then(|(on, p)| match (on, p) {
        (0, _) => Some(0),
        (1, 0..=100) => Some(p as u16),
        (1, 101..=200) => Some((100 - p as i16) as u16),
        _ => None,
    });
    let all = [(ANGLE, angle), (DYNAMIC, dynamic), (CENTER, center), (FAR, at(X_FAR).map(u16::from)), (LED, at(X_LED).map(u16::from)), (BHOP, at(A_BHOP).map(|v| v as u16 * 10))];
    all.into_iter().filter_map(|(k, v)| Some((k, v?))).collect()
}

/// `img` with the own setting `k` at `v` (already one of its choices).
fn put_own(img: &mut [u8], k: &str, v: u16) {
    match k {
        ANGLE => {
            put_pair(img, X_ANGLE, v as i16 as i8 as u8);
            put_pair(img, X_ANGLE + 2, (v != 0) as u8);
            img[A_ANGLE] = img[X_ANGLE]; // also the last byte of the usual image
        }
        // off keeps the curve / position, as the hub does
        DYNAMIC => {
            put_pair(img, X_DYNAMIC, (v != 0) as u8);
            if v != 0 {
                put_pair(img, X_DYNAMIC + 2, v as u8 - 1);
            }
        }
        CENTER => {
            put_pair(img, X_CENTER, (v != 0) as u8);
            if v != 0 {
                let p = v as i16;
                put_pair(img, X_CENTER + 2, if p > 0 { p } else { 100 - p } as u8);
            }
        }
        FAR => put_pair(img, X_FAR, v as u8),
        LED => put_pair(img, X_LED, v as u8),
        _ => put_pair(img, A_BHOP, (v / 10) as u8),
    }
}

impl Group {
    fn extra_valid(&self, key: &str, v: u8) -> bool {
        self.caps.extras.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
    }

    fn mouse(&self, cid: u8, mid: u8) -> Option<&'static Mouse> {
        self.mice.iter().find(|m| m.cid == cid && m.mid == mid && m.sensor == self.sensor)
    }

    /// Settings shown in the window from the image. Extras with an invalid stored value are left out, so nothing is
    /// selected and nothing is written for them. A polling, stage or DPI record that cannot be shown is `KEEP` (0):
    /// nothing selected, and kept as read unless a value is picked. An unreadable debounce is `DEB_KEEP` (255; 0 ms is a
    /// real value), only written when a value is picked.
    #[cfg(test)]
    pub fn parse(&self, img: &[u8]) -> Settings {
        self.parse_for(img, self.sensor)
    }

    /// `parse` for the sensor of the open mouse (an unlisted model can have another one than its group).
    pub fn parse_for(&self, img: &[u8], s: Sensor) -> Settings {
        let dpi_count = pair(img, A_COUNT).filter(|c| (1..=SLOTS as u8).contains(c)).unwrap_or(SLOTS as u8);
        let mut dpi = [0u16; SLOTS];
        for (n, d) in dpi.iter_mut().enumerate() {
            // a record that does not decode is KEEP (0): nothing shown, kept as read unless a DPI is typed
            *d = if s == Sensor::P3955 {
                let a = IMAGE + ROW3955 * n;
                img.get(a..a + ROW3955).and_then(decode_row_3955).unwrap_or(KEEP as u16)
            } else {
                let a = A_DPI + 4 * n;
                s.decode_dpi(&img[a..a + 4]).unwrap_or(KEEP as u16)
            };
        }
        let mut extras: BTreeMap<String, u16> = EXTRAS
            .iter()
            .filter_map(|&(k, a)| pair(img, a).filter(|&v| self.extra_valid(k, v)).map(|v| (k.to_string(), v as u16)))
            .collect();
        if s == Sensor::P3955 && img.len() >= IMAGE3955 {
            let own = own_3955(img).into_iter().filter(|(k, v)| self.caps.extras.iter().any(|x| x.key == *k && x.accepts(*v)));
            extras.extend(own.map(|(k, v)| (k.to_string(), v)));
        }
        Settings {
            rate_idx: pair(img, A_RATE).and_then(rate_idx).unwrap_or(KEEP),
            dpi_count,
            active_stage: pair(img, A_STAGE).filter(|&v| v < dpi_count).map_or(KEEP, |v| v + 1),
            dpi,
            scroll_reversed: false,
            debounce_ms: pair(img, A_DEBOUNCE).filter(|&v| v <= 20).unwrap_or(super::compx::DEB_KEEP),
            extras,
        }
    }

    /// `img` with `new` written in: only fields that differ from what `img` shows are touched.
    ///
    /// Polling and stage are compared with the STORED values, not with what is shown, since a stored value that cannot
    /// be shown is `KEEP` = 0 there.
    /// - `rate_idx` 0 keeps the stored code exactly as read; 1..7 is a pick, written when its code differs from the
    ///   stored one. What the connection takes is checked in apply_settings.
    /// - `active_stage` 0 keeps the stored stage; 1..dpi_count is a pick, written when it differs from the stored one.
    pub fn patch(&self, img: &[u8], new: &Settings, mouse: &Mouse) -> Result<Vec<u8>, String> {
        let sensor = mouse.sensor;
        let cur = self.parse_for(img, sensor);
        let mut out = img.to_vec();
        for n in 0..SLOTS {
            if new.dpi[n] != KEEP as u16 && new.dpi[n] != cur.dpi[n] {
                if !sensor.dpi_ok(new.dpi[n]) {
                    return Err(sensor.dpi_error(new.dpi[n]));
                }
                if sensor == Sensor::P3955 {
                    let a = IMAGE + ROW3955 * n;
                    // not one row answered: there may be no rows at all
                    if img.get(IMAGE..X_ANGLE).is_none_or(|r| r.iter().all(|&b| b == 0xFF)) {
                        return Err("DPI mouse ini belum terbaca".into());
                    }
                    let row = &mut out[a..a + ROW3955];
                    row.copy_from_slice(&row_3955(new.dpi[n]));
                    continue;
                }
                let a = A_DPI + 4 * n;
                out[a..a + 4].copy_from_slice(&sensor.encode_dpi(new.dpi[n]));
            }
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != super::compx::DEB_KEEP {
            let list = debounce_list(mouse);
            if !list.contains(&new.debounce_ms) {
                return Err(format!("debounce harus salah satu dari {list:?} ms"));
            }
            put_pair(&mut out, A_DEBOUNCE, new.debounce_ms);
        }
        for &(k, a) in EXTRAS {
            if let Some(&v) = new.extras.get(k) {
                if cur.extras.get(k) != Some(&v) {
                    let Some(b) = u8::try_from(v).ok().filter(|&b| self.extra_valid(k, b)) else {
                        let label = self.caps.extras.iter().find(|x| x.key == k).map_or(k, |x| x.label);
                        return Err(if k == "lod" { "LOD tidak valid".into() } else { format!("nilai {v} tidak valid untuk {label}") });
                    };
                    put_pair(&mut out, a, b);
                    // the hub also gives this sensor the same sleep time, switched on
                    if k == "sleep" && sensor == Sensor::P3955 && pair(img, A_SENSOR_MODE).is_some() {
                        put_pair(&mut out, A_SENSOR_BLOCK, 1);
                        put_pair(&mut out, A_SENSOR_BLOCK + 2, b);
                    }
                }
            }
        }
        if sensor == Sensor::P3955 && img.len() >= IMAGE3955 {
            let held = own_3955(img);
            for x in self.caps.extras.iter().filter(|x| x.key == BHOP || OWN.iter().any(|o| o.0 == x.key)) {
                let Some(&v) = new.extras.get(x.key).filter(|v| cur.extras.get(x.key) != Some(v)) else { continue };
                if !x.accepts(v) {
                    return Err(format!("nilai {v} tidak valid untuk {}", x.label));
                }
                // no valid value in the mouse: its firmware may not have this setting (the hub hides it then)
                let unread = match x.key {
                    ANGLE => pair(img, X_ANGLE).is_none(),
                    DYNAMIC => pair(img, X_DYNAMIC).is_none(),
                    CENTER => pair(img, X_CENTER).is_none(),
                    k => !held.iter().any(|(h, _)| *h == k),
                };
                if unread {
                    return Err(format!("{} tidak terbaca di mouse ini", x.label));
                }
                put_own(&mut out, x.key, v);
            }
        }
        // block 0: polling and stage, 0 = keep as stored, any other value = an explicit pick
        if new.rate_idx != KEEP {
            let hz = *self.caps.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            let code = rate_code(hz);
            if pair(img, A_RATE) != Some(code) {
                put_pair(&mut out, A_RATE, code);
            }
        }
        let count = if self.caps.onboard.stages_editable { new.dpi_count } else { cur.dpi_count };
        if count != cur.dpi_count {
            if !(1..=SLOTS as u8).contains(&count) {
                return Err(format!("jumlah stage DPI harus 1..{SLOTS}"));
            }
            // a stage that comes into use needs a DPI the mouse can read
            let first = cur.dpi_count.min(count) as usize;
            if let Some(n) = (first..count as usize).find(|&n| new.dpi[n] == KEEP as u16 && cur.dpi[n] == KEEP as u16) {
                return Err(format!("DPI stage {} tidak terbaca di mouse: pilih DPI-nya dulu", n + 1));
            }
            // an unknown active stage could be one that goes away
            if new.active_stage == KEEP {
                return Err(format!("stage aktif harus 1..{count}"));
            }
            put_pair(&mut out, A_COUNT, count);
        }
        if new.active_stage != KEEP {
            if !(1..=count).contains(&new.active_stage) {
                return Err(format!("stage aktif harus 1..{count}"));
            }
            if pair(img, A_STAGE) != Some(new.active_stage - 1) {
                put_pair(&mut out, A_STAGE, new.active_stage - 1);
            }
        }
        // every block about to be written must pass the whitelist: say why here instead of a raw frame error
        for (a, bytes) in self.diff(img, &out) {
            if allowed(&write_frame(a, &bytes)) {
                continue;
            }
            return Err(match a {
                A_DEBOUNCE if !pair(&out, A_DEBOUNCE).is_some_and(|v| DEBOUNCE.contains(&v)) => {
                    format!("debounce harus salah satu dari {DEBOUNCE:?} ms")
                }
                A_DEBOUNCE if !pair(&out, A_SLEEP).is_some_and(sleep_ok) => {
                    "waktu tidur di mouse tidak dikenal: pilih waktu tidur dulu".into()
                }
                _ => "data setting dari mouse tidak valid (coba lagi, atau cabut salah satu: kabel/dongle)".into(),
            });
        }
        Ok(out)
    }

    /// The changed blocks as (address, new bytes), one SetEEPROM each, like the hub.
    pub fn diff(&self, old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let mut out: Vec<(usize, Vec<u8>)> = BLOCKS
            .iter()
            .filter(|&&(a, n)| old[a..a + n] != new[a..a + n])
            .map(|&(a, n)| (a, new[a..a + n].to_vec()))
            .collect();
        // PAW3955 Master: the rows appended to the image live at 0x1B00, one write each
        if old.len() >= IMAGE3955 && new.len() >= IMAGE3955 {
            for n in 0..SLOTS {
                let o = IMAGE + ROW3955 * n;
                if old[o..o + ROW3955] != new[o..o + ROW3955] {
                    out.push((A_DPI3955 + ROW3955 * n, new[o..o + ROW3955].to_vec()));
                }
            }
            for (_, a, n, o) in OWN {
                if old[o..o + n] != new[o..o + n] {
                    out.push((a, new[o..o + n].to_vec()));
                }
            }
        }
        out
    }

    /// What the identified mouse takes beyond its caps: no 0 ms debounce on `no_zero_debounce` mice, and polling up to
    /// `max_hz` (the connection).
    pub fn limits(mouse: &Mouse, max_hz: u16) -> Option<Limits> {
        Some(Limits {
            rates_hz: Some(RATES.into_iter().filter(|&hz| hz <= max_hz).collect()),
            debounce_opts: mouse.no_zero_debounce.then(|| debounce_list(mouse)),
            rates_need_dongle: (max_hz < 8000 && SEEN_8K.contains(&(mouse.cid, mouse.mid)))
                .then(|| RATES.into_iter().filter(|&hz| hz > max_hz).collect()),
            ..Limits::default()
        })
    }

    /// The DPI light in the image; a value the hub does not know is None.
    pub fn parse_light(img: &[u8]) -> Light {
        let level = |a: usize, t: &[u8; 3]| pair(img, a).and_then(|v| t.iter().position(|&x| x == v)).map(|i| i as u8 + 1);
        Light {
            colors: (0..SLOTS)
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
            brightness: level(A_BRIGHT, &BRIGHT),
            speed: level(A_SPEED, &SPEED),
        }
    }

    /// `img` with the parts of `new` that differ from what it shows. The hub writes the four light values as one block.
    pub fn patch_light(&self, img: &[u8], new: &Light) -> Result<Vec<u8>, String> {
        let cur = Self::parse_light(img);
        let mut out = img.to_vec();
        if new.colors.len() > SLOTS {
            return Err(format!("warna lampu maksimal {SLOTS} stage"));
        }
        for (n, c) in new.colors.iter().enumerate() {
            let Some(c) = c else { continue };
            let hex = c.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
            let v = hex.and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| format!("warna {c} tidak valid"))?;
            let [_, r, g, b] = v.to_be_bytes();
            out[A_COLOR + 4 * n..A_COLOR + 4 * n + 4].copy_from_slice(&[r, g, b, check(&[r, g, b])]);
        }
        for (name, want, cur, a, levels) in
            [("kecerahan", new.brightness, cur.brightness, A_BRIGHT, BRIGHT), ("kecepatan", new.speed, cur.speed, A_SPEED, SPEED)]
        {
            let Some(l) = want.filter(|_| want != cur) else { continue };
            let v = levels.get((l as usize).wrapping_sub(1)).ok_or_else(|| format!("{name} lampu harus 1..3"))?;
            put_pair(&mut out, a, *v);
        }
        match new.effect {
            Some(e) if Some(e) == cur.effect => {}
            Some(0) => put_pair(&mut out, A_LIGHT_ON, 0),
            Some(e @ 1..=2) => {
                put_pair(&mut out, A_EFFECT, e);
                put_pair(&mut out, A_LIGHT_ON, 1);
            }
            Some(e) => return Err(format!("efek lampu {e} tidak dikenal")),
            None => {}
        }
        let block = A_EFFECT..A_EFFECT + 8;
        if out[block.clone()] != img[block] && pair(&out, A_LIGHT_ON) == Some(0) {
            // off: the hub stores no effect
            out[A_EFFECT..A_EFFECT + 2].copy_from_slice(&[0, 0]);
        }
        if self.diff(img, &out).iter().any(|(a, b)| !allowed(&write_frame(*a, b))) {
            return Err("Pilih efek, kecerahan, dan kecepatan lampu dulu: yang tersimpan di mouse tidak dikenal.".into());
        }
        Ok(out)
    }

    /// Battery reply: [6] percent, [7] 1 = charging (hub: `batteryLevel`, `batteryCharge`).
    pub fn parse_battery(r: &[u8]) -> Battery {
        Battery { percent: (r[6] <= 100).then_some(r[6]), charging: r[7] == 1, ..Battery::now() }
    }
}

/// Debounce values `mouse` takes: the hub's list, without 0 on `no_zero_debounce` mice.
fn debounce_list(mouse: &Mouse) -> Vec<u8> {
    DEBOUNCE.iter().copied().filter(|&v| !(mouse.no_zero_debounce && v == 0)).collect()
}

/// Polling code -> 1-based index into `RATES`.
fn rate_idx(code: u8) -> Option<u8> {
    RATES.iter().position(|&hz| rate_code(hz) == code).map(|i| i as u8 + 1)
}

/// 1000 / 500 / 250 / 125 Hz = 1 / 2 / 4 / 8, 2000 / 4000 / 8000 Hz = 16 / 32 / 64.
fn rate_code(hz: u16) -> u8 {
    if hz > 1000 {
        (hz / 125) as u8
    } else {
        (1000 / hz) as u8
    }
}

/// Fastest polling the hub offers on a connection (its type in the reply to `CONNECTION`): the 8K
/// receiver and the 8K cable take 8000, the 4K receiver 4000, the 2K receiver 2000, everything else 1000.
fn max_hz(connection: u8) -> u16 {
    match connection {
        3 | 5 => 8000,
        1 => 4000,
        4 => 2000,
        _ => 1000,
    }
}

/// `new` for `check_settings`, which wants a polling, a stage and DPIs: a `KEEP` (0) field keeps the stored value,
/// so a valid value stands in for it, only for the check (`Group::patch` validates what it writes).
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

/// Config collection of a plugged-in id was not found.
pub(crate) const NO_CONFIG: &str = "Mouse terdeteksi, tapi interface konfigurasinya tidak ditemukan (coba colok ulang)";
/// The mouse behind a plugged-in id did not answer the online / CID-MID query.
pub(crate) const NO_ANSWER: &str = "Mouse terdeteksi, tapi tidak menjawab (tidur? gerakkan mouse-nya)";

/// Windows did not take the requests, so the mouse was never asked.
const SEND_REFUSED: &str = "Mouse terdeteksi, tapi perintah ke mouse ini gagal dikirim";

/// Why a plugged-in id of this family gave no mouse, for `State.error` (instead of a silent "not connected").
/// `paths` = config collections found, `answers` = CID/MID each opened one gave (None = no answer), `known` = a
/// CID/MID some group of the family takes. None when a group of the family takes an answering mouse: that group
/// connects it, so this one must not report an error for it.
pub(crate) fn connect_note(paths: usize, answers: &[Option<(u8, u8)>], known: impl Fn((u8, u8)) -> bool) -> Option<String> {
    if paths == 0 {
        return Some(NO_CONFIG.into());
    }
    if answers.iter().flatten().any(|&id| known(id)) {
        return None;
    }
    match answers.iter().flatten().next() {
        Some((c, m)) => Some(format!("Mouse terdeteksi, tapi model CID {c}/MID {m} belum didukung Wispmouse")),
        None => Some(NO_ANSWER.into()),
    }
}

/// The connected mouse `me` is on a cable (charging): a cable id of the group is plugged in that did not answer as
/// another mouse (the receivers are shared by every ATK mouse, and so may a cable PID). `seen` = (cable id, CID/MID
/// its path answered, None = no answer). Same rule as `fantech::on_cable`.
fn on_cable(present: &[(u16, u16)], receivers: &[(u16, u16)], seen: &[((u16, u16), Option<(u8, u8)>)], me: (u8, u8)) -> bool {
    present.iter().filter(|id| !receivers.contains(id)).any(|id| {
        let answers: Vec<_> = seen.iter().filter(|(s, _)| s == id).map(|(_, a)| *a).collect();
        answers.is_empty() || answers.iter().any(|a| a.is_none_or(|a| a == me))
    })
}

/// Last CID/MID answer per HID path, so the other groups' drivers do not ask the same mouse again right away.
/// `None` = the mouse did not answer (asleep behind its dongle).
static IDENT: Mutex<Vec<(String, Option<(u8, u8)>, Instant)>> = Mutex::new(Vec::new());
const IDENT_TTL: Duration = Duration::from_secs(5);
/// Why the last identify of a path got no CID/MID: what the mouse sent instead (empty = nothing at all).
static PROBES: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// The note for "an id is plugged in, its collection opened, but no CID/MID came back". Silence keeps the sleep hint;
/// anything else that was received (another frame, a wrong checksum, a send error) is shown, so it is not blamed on sleep.
pub(crate) fn no_answer_note(probes: &[String]) -> String {
    let got: Vec<&String> = probes.iter().filter(|p| p.contains("bukan jawaban") || p.contains("checksum beda") || p.contains("kirim gagal")).collect();
    if got.is_empty() {
        return NO_ANSWER.into();
    }
    // nothing came back at all: the requests never reached the mouse, so its reply is not to blame
    let refused = got.iter().all(|p| p.contains("kirim gagal") && !p.contains("bukan jawaban") && !p.contains("checksum beda"));
    let what = if refused { SEND_REFUSED } else { "Mouse terdeteksi dan dibuka, tetapi balasan modelnya tidak dikenali Wispmouse" };
    format!("{what} ({})", got.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" | "))
}

// ---------- buttons and macros ----------
// Records, shortcut blocks and macro blocks sit where compx_keys.rs has them, and a macro's events are the same bytes.
// Other than there: 12 macros, "disable" is 01 00 00, a profile can be picked directly, keys are released in the order
// they were pressed, and a macro block starts with fixed bytes instead of a name (the hub skips them when reading).

const MACRO_SLOTS: usize = 12;
const REPEAT_MAX: u8 = 250;
const SHORTCUT: [u8; 3] = [5, 0, 0];
const SHORTCUT_LEN: usize = 2 * CHUNK;
const MACRO_COUNT: usize = 31; // event count, after the fixed bytes

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// Every choice in the hub's button list for this family (key combinations and macros are chosen elsewhere).
const ACTIONS: &[ButtonAction] = &[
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
    // interval in ms (3..255), clicks (1..3, 0 = while held)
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
    action("Media", "Kecerahan layar +", [0x30, 0x6F, 0, 0]),
    action("Media", "Kecerahan layar −", [0x30, 0x70, 0, 0]),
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
    action("Khusus", "Ganti profil", [RAW_BUTTON, 9, 0xFF, 0]),
    action("Khusus", "Profil 1", [RAW_BUTTON, 9, 0xA1, 0]),
    action("Khusus", "Profil 2", [RAW_BUTTON, 9, 0xA2, 0]),
    action("Khusus", "Profil 3", [RAW_BUTTON, 9, 0xA3, 0]),
    action("Khusus", "Profil 4", [RAW_BUTTON, 9, 0xA4, 0]),
];

fn offered(code: &Button) -> bool {
    ACTIONS.iter().any(|a| a.code == *code)
}

/// Every key (type 0 modifier mask, 1 keyboard, 2 media; 16-bit value) pressed, then released in the same order: the
/// hub's block, event count first, zeros up to whole frames.
fn press_release(ks: &[(u8, u16)]) -> Vec<u8> {
    let mut b = vec![2 * ks.len() as u8];
    for flag in [0x80, 0x40] {
        for &(kind, v) in ks {
            b.extend([flag | kind, v as u8, (v >> 8) as u8]);
        }
    }
    b.push(check(&b));
    b.resize(b.len().next_multiple_of(CHUNK), 0);
    b
}

/// Modifiers (a HID mask) and a HID keyboard usage, at most three keys (the hub reads no more than 6 events).
fn combo(mods: u8, usage: u8) -> Result<Vec<u8>, String> {
    if mods > 0x0F || !(4..=231).contains(&usage) {
        return Err("tombol keyboard tidak dikenal".into());
    }
    let (mask, key) = if usage >= 224 { (mods | 1 << (usage - 224), None) } else { (mods, Some(usage)) };
    let mut ks: Vec<(u8, u16)> = (0..8).map(|i| 1u16 << i).filter(|m| mask as u16 & m != 0).map(|m| (0, m)).collect();
    ks.extend(key.map(|k| (1, k as u16)));
    if ks.len() > 3 {
        return Err("kombinasi tombol maksimal 3 tombol".into());
    }
    Ok(press_release(&ks))
}

/// The app's code for a shortcut block; None when it is not one the hub's button list makes.
fn decode_shortcut(b: &[u8]) -> Option<Button> {
    let n = *b.first()? as usize;
    if !matches!(n, 2 | 4 | 6) {
        return None;
    }
    let ks: Vec<(u8, u16)> =
        b.get(1..1 + 3 * n / 2)?.chunks_exact(3).map(|e| (e[0] & 0x0F, e[1] as u16 | (e[2] as u16) << 8)).collect();
    let code = if let [(2, v)] = ks[..] {
        [0x30, v as u8, (v >> 8) as u8, 0]
    } else {
        let mut mask = ks.iter().filter(|k| k.0 == 0).fold(0u8, |a, k| a | k.1 as u8);
        let usage = match ks.iter().find(|k| k.0 == 1) {
            Some(k) => k.1 as u8,
            None => {
                // modifiers only: the highest one is "the key"
                let top = mask.checked_ilog2()? as u8;
                mask &= !(1 << top);
                224 + top
            }
        };
        [0x10, mask, usage, 0]
    };
    let again = encode_button(&code).ok()?.1?;
    (b.get(..3 * n + 2) == again.get(..3 * n + 2)).then_some(code)
}

/// The button of a record (with its shortcut block, when the record points at one).
fn decode_record(rec: &[u8], shortcut: &[u8]) -> Button {
    if rec[3] != check(&rec[..3]) {
        // with the top bit set a damaged record never looks like an action that can be chosen
        return [RAW_BUTTON, rec[0] | 0x80, rec[1], rec[2]];
    }
    let v = [rec[0], rec[1], rec[2]];
    let known = match v {
        [0, 0, 0] => Some([0, 0, 0, 0]),
        SHORTCUT => decode_shortcut(shortcut),
        [6, slot, n] if (slot as usize) < MACRO_SLOTS => match n {
            1..=REPEAT_MAX => Some([0x70, slot, n, MACRO_MODE_COUNT]),
            0xFE => Some([0x70, slot, 1, MACRO_MODE_HOLD]),
            0xFD => Some([0x70, slot, 1, MACRO_MODE_TOGGLE]),
            0xFF => Some([0x70, slot, 1, keys::MACRO_MODE_ANY]),
            _ => None,
        },
        _ => ACTIONS.iter().map(|a| a.code).find(|c| encode_button(c).is_ok_and(|(r, _)| r[..3] == v)),
    };
    known.unwrap_or([RAW_BUTTON, v[0], v[1], v[2]])
}

/// Record, and the shortcut block for keyboard and media keys.
fn encode_button(b: &Button) -> Result<([u8; 4], Option<Vec<u8>>), String> {
    let mut block = None;
    let v = match *b {
        [0, 0, 0, 0] => [1, 0, 0],
        [0x20, m, 0, 0] if offered(b) => [1, m, 0],
        [0x21, 0x55, 0, 0] => [2, 1, 0],
        [0xF0, 1, d @ 1..=2, 0] => [2, d + 1, 0],
        [0x21, 0x38, 1, 0] => [11, 1, 0],
        [0x21, 0x38, 0xFF, 0] => [11, 2, 0],
        [RAW_BUTTON, t, p1, p2] if offered(b) => [t, p1, p2],
        [0x30, lo, hi, 0] if offered(b) => {
            block = Some(press_release(&[(2, lo as u16 | (hi as u16) << 8)]));
            SHORTCUT
        }
        [0x10, mods, usage, 0] => {
            block = Some(combo(mods, usage)?);
            SHORTCUT
        }
        [0x70, slot, ..] if slot as usize >= MACRO_SLOTS => return Err(format!("mouse ini hanya punya {MACRO_SLOTS} slot macro")),
        [0x70, slot, n @ 1..=REPEAT_MAX, MACRO_MODE_COUNT] => [6, slot, n],
        [0x70, slot, 1, MACRO_MODE_HOLD] => [6, slot, 0xFE],
        [0x70, slot, 1, MACRO_MODE_TOGGLE] => [6, slot, 0xFD],
        [0x70, slot, 1, keys::MACRO_MODE_ANY] => [6, slot, 0xFF],
        [0x70, ..] => return Err(format!("pengulangan macro harus 1..{REPEAT_MAX} kali")),
        _ => return Err("aksi tombol tidak dikenal".into()),
    };
    Ok(([v[0], v[1], v[2], check(&v)], block))
}

fn decode_buttons(records: &[u8], shortcuts: &[Vec<u8>; keys::KEY_COUNT]) -> [Button; keys::KEY_COUNT] {
    std::array::from_fn(|i| decode_record(&records[4 * i..4 * i + 4], &shortcuts[i]))
}

/// The frames (10 bytes each, from `addr`) of `new` that `old` does not hold already.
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

/// Writes for the buttons of `new` that differ: the shortcut block first, then the record, the hub's order. Err (nothing
/// to write) for the left button or an action without a proven encoding.
fn button_writes(
    records: &[u8],
    shortcuts: &[Vec<u8>; keys::KEY_COUNT],
    new: &[Button; keys::KEY_COUNT],
) -> Result<Vec<keys::Write>, String> {
    let cur = decode_buttons(records, shortcuts);
    let mut out = Vec::new();
    for i in (0..keys::KEY_COUNT).filter(|&i| new[i] != cur[i]) {
        if i == 0 {
            return Err("tombol kiri tidak boleh diubah".into());
        }
        let (rec, block) = encode_button(&new[i]).map_err(|e| format!("tombol {}: {e}", i + 1))?;
        if let Some(b) = block {
            out.extend(pieces(keys::shortcut_addr(i), &shortcuts[i], &b));
        }
        out.extend(pieces(keys::KEYS_ADDR + 4 * i, &records[4 * i..4 * i + 4], &rec));
    }
    Ok(out)
}

/// The hub's macro block: fixed bytes, event count, events of at least 1 ms, check, zeros up to whole frames (inside the
/// slot: the hub's last frame of a 70-event macro runs into the next one).
fn encode_macro(events: &[MacroEvent]) -> Result<Vec<u8>, String> {
    let mut events = events.to_vec();
    for e in &mut events {
        e.delay = e.delay.max(1);
    }
    let body = keys::encode_macro("", &events)?;
    let mut b = vec![8, 2, 2, 2, 2, 2, 2, 2, 2];
    b.resize(MACRO_COUNT, 0xFF);
    b.extend_from_slice(&body[MACRO_COUNT..]);
    b.resize(b.len().next_multiple_of(CHUNK).min(keys::MACRO_LEN), 0);
    Ok(b)
}

/// Whitelist for writes to the buttons (never the left one), shortcuts and macros: whole frames where the hub puts them.
fn key_write_ok(addr: usize, d: &[u8]) -> bool {
    if (keys::KEYS_ADDR + 4..keys::KEYS_ADDR + keys::KEYS_LEN).contains(&addr) {
        return addr % 4 == 0
            && d.len() == 4
            && d[3] == check(&d[..3])
            && (d[..3] == SHORTCUT || encode_button(&decode_record(d, &[])).is_ok_and(|(r, _)| r[..] == *d));
    }
    if (keys::shortcut_addr(1)..keys::shortcut_addr(keys::KEY_COUNT)).contains(&addr) {
        return matches!(addr % 0x20, 0 | CHUNK) && d.len() == CHUNK;
    }
    if (keys::macro_addr(0)..keys::macro_addr(MACRO_SLOTS)).contains(&addr) {
        let at = (addr - keys::macro_addr(0)) % keys::MACRO_LEN;
        return at % CHUNK == 0 && d.len() == CHUNK.min(keys::MACRO_LEN - at);
    }
    false
}

// ---------- driver ----------

pub struct CompxBrand {
    group: &'static Group,
    dev: Option<hid::Device>,
    /// HID path of the open collection (its IDENT cache key).
    path: String,
    dongle: bool,
    /// Which of our (VID, PID)s were plugged in when opened.
    present: Vec<(u16, u16)>,
    mouse: Option<&'static Mouse>,
    /// The open mouse answered with an ATK CID and a MID in no list: `ATK_BASIC` caps, `mouse` is a stand-in.
    unknown: bool,
    /// The open receiver has a light the hub sets with a plain mode (`LED_RECEIVERS`).
    led: bool,
    /// Image addresses of a PAW3955 Master that were not answered since the last `read_all`: not asked again until then.
    mute: Vec<usize>,
    status: u8,
    /// What came back (or failed) in the last `xfer_with` that got no matching reply: shown when no mouse answers.
    rx: Vec<String>,
    /// Image read by `fresh_settings` and when: apply_settings compares its own read with it.
    fresh: Option<(Vec<u8>, Instant)>,
    /// A settings re-read after a status event was not answered: State may be stale, try again from then on.
    resync: Option<Instant>,
    /// Fastest polling of the connection (`max_hz`), 1000 while it did not say.
    max_hz: u16,
    /// Button records State.buttons was decoded from; empty = decode again.
    keys: Vec<u8>,
    /// Memory already saved since the mouse was opened: (macros, profile). See `backup`.
    saved: Vec<(bool, Option<u8>)>,
    /// The macro memory as last saved or written here; empty = not known. What differs was put there by another program.
    macros: Vec<u8>,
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
    /// None = the buttons did not change, State has them.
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

/// Another mouse answers on the open path (paired to the same receiver): it is identified again.
const OTHER_MOUSE: &str = "mouse lain terhubung lewat receiver ini, dikenali ulang";

impl CompxBrand {
    pub fn new(group: &'static Group) -> Self {
        CompxBrand {
            group,
            dev: None,
            path: String::new(),
            dongle: false,
            present: Vec::new(),
            mouse: None,
            unknown: false,
            led: false,
            mute: Vec::new(),
            status: 0,
            rx: Vec::new(),
            fresh: None,
            resync: None,
            max_hz: 1000,
            keys: Vec::new(),
            saved: Vec::new(),
            macros: Vec::new(),
            undo_frame: None,
            bat_raw: None,
            #[cfg(test)]
            sim: None,
        }
    }

    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        let mut out: Vec<(u16, u16)> = self.group.ids.iter().copied().filter(|id| ids.contains(id)).collect();
        // the ATK groups only (ids/receivers of VID 0x373B live in them)
        for &(vid, page) in &ATK_FAMILY {
            let found = mice_only(super::unlisted(vid, page), |p| {
                super::mouse_like(&hid::collections(vid, p).into_iter().map(|(_, c)| c).collect::<Vec<_>>())
            });
            out.extend(found.into_iter().map(|p| (vid, p)));
        }
        out
    }

    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        self.xfer_with(f, FULL)
    }

    /// Sends one whitelisted frame and waits for its reply (`tries` x `ms`).
    fn xfer_with(&mut self, f: &[u8; LEN], (tries, ms): (u32, u64)) -> Result<[u8; LEN], String> {
        if !allowed(f) && self.undo_frame.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.group.caps.name));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        self.rx.clear();
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        // drop what is already queued (status bits kept): a late reply to an earlier request must not answer this one
        for _ in 0..64 {
            let n = dev.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if is_reply(&buf[..n], STATUS) {
                self.status |= buf[6];
            }
        }
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            sleep(Duration::from_millis(8));
            if let Err(e) = dev.write_report(RID, &f[1..]) {
                self.rx.push(format!("kirim gagal: {e}"));
                return Err(e);
            }
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                if answers(f, r, REPLY_ECHOES_ADDR) {
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&r[..LEN]);
                    return Ok(out);
                }
                if is_reply(r, STATUS) {
                    self.status |= r[6];
                } else if self.rx.len() < 3 {
                    // something came back that is no answer to this request: kept for the "not recognised" note
                    let n = r.len().min(10);
                    let why = if r.get(1) == Some(&f[1]) && r.len() >= LEN { "checksum beda" } else { "bukan jawaban" };
                    self.rx.push(format!("{why}: {}", r[..n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// The mouse answers (the hub asks this for every connection; [6] == 1 = online).
    fn online(&mut self, t: (u32, u64)) -> bool {
        // a mouse on its own cable is the device itself: there is no receiver link to ask about
        !self.dongle || self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] == 1)
    }

    /// What the last request got back, for a note: nothing, something that is no answer, or a send error.
    fn rx_note(&self) -> String {
        if self.rx.is_empty() { "tanpa balasan".into() } else { self.rx.join("; ") }
    }

    /// CID/MID of the open mouse, from the cache or asked (after the online check, as the hub does).
    fn identify(&mut self, path: &str, receiver: bool) -> Option<(u8, u8)> {
        let now = Instant::now();
        {
            let mut c = IDENT.lock().unwrap();
            c.retain(|(_, _, t)| now.duration_since(*t) < IDENT_TTL);
            if let Some((_, id, _)) = c.iter().find(|(p, _, _)| p == path) {
                return *id;
            }
        }
        // The online query only decides for a receiver that answers it: "no mouse behind me" (reply says 0) stops
        // here, so a receiver does not hand out a mouse it no longer has. A cable, a receiver id that is in no list or
        // a reply that is not understood go on to the (read-only) CID/MID query, as OpenMouse does.
        let mut probe = Vec::new();
        let mut go = true;
        if receiver {
            match self.xfer_with(&req_online(), QUICK) {
                Ok(r) => {
                    go = r[6] == 1;
                    probe.push(format!("online={}", r[6]));
                }
                Err(_) => probe.push(format!("online: {}", self.rx_note())),
            }
        }
        let mut id = None;
        if go {
            let ask = (2, 600);
            match self.xfer_with(&req_cidmid(), ask) {
                Ok(r) => id = Some((r[6], r[7])),
                Err(_) => probe.push(format!("CID/MID: {}", self.rx_note())),
            }
        }
        {
            let mut p = PROBES.lock().unwrap();
            p.retain(|(k, _)| k != path);
            if id.is_none() {
                p.push((path.to_string(), probe.join(", ")));
            }
        }
        IDENT.lock().unwrap().push((path.to_string(), id, now));
        id
    }

    /// The mouse answering on the open path is still the one connect() identified (receivers are shared by every
    /// group, so another mouse can be paired to the same one). None = no answer. Another mouse releases the device
    /// and clears its cache entry, so connect() identifies it again before anything is read or written.
    fn same_mouse(&mut self, t: (u32, u64)) -> Option<bool> {
        let m = self.mouse?;
        let r = self.xfer_with(&req_cidmid(), t).ok()?;
        let same = (r[6], r[7]) == (m.cid, m.mid);
        if !same {
            IDENT.lock().unwrap().retain(|(p, _, _)| *p != self.path);
            self.release();
        }
        Some(same)
    }

    fn read_image(&mut self) -> Result<Vec<u8>, String> {
        self.read_image_with(FULL)
    }

    fn read_image_with(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let mut img = vec![0u8; IMAGE];
        for a in (0..IMAGE).step_by(CHUNK) {
            let len = CHUNK.min(IMAGE - a);
            let r = self.xfer_with(&req_read(a, len), t)?;
            img[a..a + len].copy_from_slice(&r[6..6 + len]);
        }
        if self.mouse.is_some_and(|m| m.sensor == Sensor::P3955) {
            self.read_own(&mut img)?;
        }
        Ok(img)
    }

    /// The part of the image only a PAW3955 Master has. Read as the hub does: one row, 6 bytes, per request. What is not
    /// answered stays empty and is not asked again until `read_all`; the rest of the mouse works without it.
    fn read_own(&mut self, img: &mut Vec<u8>) -> Result<(), String> {
        const TRY: (u32, u64) = (3, 400);
        img.resize(X_ANGLE, 0xFF);
        img.resize(IMAGE3955, 0);
        let before = self.mute.len();
        for n in 0..SLOTS {
            let a = A_DPI3955 + ROW3955 * n;
            // two silent rows: there are none here
            if self.mute.contains(&a) || self.mute.iter().filter(|a| (A_DPI3955..A_DYNAMIC).contains(a)).count() > 1 {
                continue;
            }
            match self.xfer_with(&req_read(a, ROW3955), TRY) {
                Ok(r) => img[IMAGE + ROW3955 * n..][..ROW3955].copy_from_slice(&r[6..6 + ROW3955]),
                Err(_) => self.mute.push(a),
            }
        }
        let caps = self.caps();
        for (key, a, n, o) in OWN {
            if self.mute.contains(&a) || !caps.extras.iter().any(|x| x.key == key) {
                continue;
            }
            match self.read_own_at(a, n, TRY) {
                Ok(b) => img[o..o + n].copy_from_slice(&b),
                Err(_) => self.mute.push(a),
            }
        }
        // a mouse that answers nothing any more went away, which is no empty setting
        if self.mute.len() > before {
            if let Err(e) = self.xfer(&req_read(A_RATE, 2)) {
                self.mute.truncate(before);
                return Err(e);
            }
        }
        Ok(())
    }

    /// `n` bytes at `a`; the two settings with a command of their own come as a [value, check] pair.
    fn read_own_at(&mut self, a: usize, n: usize, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let f = match a {
            V_FAR => frame(FAR_GET, 0, 0, &[]),
            V_LED => frame(LED_GET, 0, 0, &[]),
            _ => req_read(a, n),
        };
        let r = self.xfer_with(&f, t)?;
        if a < V_FAR {
            return Ok(r[6..6 + n].to_vec());
        }
        // the command's status: 0 = done, 255 = not supported
        if r[2] != 0 {
            return Err(format!("ditolak (kode {})", r[2]));
        }
        Ok(vec![r[6], check(&r[6..7])])
    }

    /// Never across a 256-byte page: the hub does not mind, the Press Play one for the same chip avoids it, and a read that
    /// wrapped would spoil a backup without a sign.
    fn read_flash(&mut self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let a = addr + out.len();
            let n = CHUNK.min(len - out.len()).min(256 - (a & 0xFF));
            let r = self.xfer(&req_read(a, n))?;
            out.extend_from_slice(&r[6..6 + n]);
        }
        Ok(out)
    }

    /// Active onboard profile, 1-based; None when the mouse does not say.
    fn read_profile(&mut self, t: (u32, u64)) -> Option<u8> {
        let r = self.xfer_with(&req_profile(), t).ok()?;
        (r[6] < PROFILES).then_some(r[6] + 1)
    }

    /// The shortcut blocks of the buttons whose record points at one.
    fn read_shortcuts(&mut self, records: &[u8]) -> Result<[Vec<u8>; keys::KEY_COUNT], String> {
        let mut out: [Vec<u8>; keys::KEY_COUNT] = Default::default();
        for k in keys::needs_shortcut(records) {
            out[k] = self.read_flash(keys::shortcut_addr(k), SHORTCUT_LEN)?;
        }
        Ok(out)
    }

    /// What State shows of `img`, which makes State current. The buttons are decoded again when their records changed; a
    /// shortcut that cannot be read makes a re-read pending.
    /// `Group::parse_for`, with a polling this model does not list (8000 Hz on an unknown one) as `KEEP`.
    fn settings_in(&self, img: &[u8], sensor: Sensor) -> Settings {
        let mut s = self.group.parse_for(img, sensor);
        if s.rate_idx as usize > self.caps().rates_hz.len() {
            s.rate_idx = KEEP;
        }
        // the group's list holds what any of its mice has
        if sensor == Sensor::P3955 {
            let caps = self.caps();
            s.extras.retain(|k, v| caps.extras.iter().any(|x| x.key == k && x.accepts(*v)));
        }
        s
    }

    fn shown(&mut self, img: &[u8]) -> Shown {
        self.resync = None;
        let records = img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN].to_vec();
        let mut buttons = None;
        if records != self.keys {
            match self.read_shortcuts(&records) {
                Ok(sc) => {
                    buttons = Some(all_slots(&decode_buttons(&records, &sc)));
                    self.keys = records;
                }
                Err(_) => {
                    self.keys.clear();
                    self.resync = Some(Instant::now() + RESYNC_EVERY);
                }
            }
        }
        let light = self.caps().onboard.lighting.is_some().then(|| Group::parse_light(img));
        let sensor = self.mouse.map_or(self.group.sensor, |m| m.sensor);
        Shown { set: self.settings_in(img, sensor), light, buttons }
    }

    /// Reads the image State is about to be set from. Settings status events that came before the read are in it,
    /// so their bits are cleared first; one that arrives during the read stays pending. A failed read leaves them.
    fn read_for_state(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let bits = self.status & CHANGED;
        self.status &= !CHANGED;
        let r = self.read_image_with(t);
        if r.is_err() {
            self.status |= bits;
        }
        r
    }

    /// State may be older than the mouse: a re-read is pending, or a stage / polling / profile event has not been
    /// handled yet. A request built from it must not be written.
    fn stale(&self) -> bool {
        self.resync.is_some() || self.status & CHANGED != 0
    }

    /// After `stale()`: the image is read into State, and only then are the pending flags cleared. Returns the
    /// error apply_settings gives (the user checks the new values and applies again).
    fn catch_up(&mut self, cx: &Ctx) -> String {
        let img = match self.read_for_state(FULL) {
            Ok(i) => i,
            Err(e) => return format!("baca setting gagal: {e}"),
        };
        let new = self.shown(&img);
        cx.update(|st| new.put(st));
        STALE.into()
    }

    /// The image a change is built on: the same mouse, on the profile State shows. When State is known to be stale
    /// nothing may be written on top of it (it is read again and the user applies again). Two reads must agree: replies
    /// echo only cmd, so a late one (or the ATK HUB web page reading the same mouse) could put another address's bytes
    /// into a block that is written back.
    fn fresh_image(&mut self, cx: &Ctx) -> Result<Vec<u8>, String> {
        // the image fresh_settings just read (State was set from it, a one-field change was built from it)
        let fresh = self.fresh.take().filter(|(_, t)| t.elapsed() < FRESH_TTL).map(|(i, _)| i);
        self.right_mouse(cx)?;
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        let again = match fresh {
            Some(i) => i,
            None => self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?,
        };
        // a status event that arrived during the reads (xfer_with keeps its bits): the mouse changed meanwhile
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        if again != img {
            return Err("setting mouse berubah saat dibaca (ATK HUB web terbuka?), coba lagi".into());
        }
        Ok(img)
    }

    /// Before anything is built on State: still the identified mouse, and on the profile State shows.
    fn right_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        match self.same_mouse(FULL) {
            Some(true) => {}
            Some(false) => return Err(OTHER_MOUSE.into()),
            None => return Err("mouse tidak menjawab".into()),
        }
        let shown = cx.state().profile;
        match self.read_profile(if shown.is_some() { FULL } else { QUICK }) {
            Some(p) if Some(p) != shown => {
                self.read_all(cx);
                Err(OTHER_PROFILE.into())
            }
            _ => Ok(()),
        }
    }

    /// Write the blocks that differ between `img` and `want`, read the image back into State and compare.
    /// After a write that stopped half way: every changed block goes back to `img` (also the ones never reached) and
    /// the image is read to prove it. The text is appended to the error.
    fn undo_blocks(&mut self, img: &[u8], want: &[u8]) -> String {
        let mut failed = None;
        for block in self.group.diff(want, img) {
            if let Err(e) = self.write_blocks(vec![block]) {
                failed = Some(e);
            }
        }
        self.resync = Some(Instant::now());
        match self.read_for_state(FULL) {
            Ok(a) if a == img => ", dikembalikan".into(),
            Ok(_) => format!(", pengembalian gagal: {}", failed.unwrap_or_else(|| "dibaca ulang berbeda".into())),
            Err(e) => format!(", pengembalian gagal: {e}"),
        }
    }

    fn write_image(&mut self, cx: &Ctx, img: &[u8], want: &[u8]) -> Result<(), String> {
        if let Err(e) = self.write_blocks(self.group.diff(img, want)) {
            let note = self.undo_blocks(img, want);
            return Err(format!("{e}{note}"));
        }
        let after = self.read_for_state(FULL).map_err(|e| {
            // blocks were written but State still shows the old values: re-read it before the next apply
            self.resync = Some(Instant::now());
            format!("read-back gagal: {e}")
        })?;
        let ok = after == want;
        let new = self.shown(&after);
        cx.update(|s| {
            new.put(s);
            s.error = None;
        });
        if ok {
            return Ok(());
        }
        // not what was written: put the blocks that were written back as they were (the same whitelist applies)
        let note = if self.group.diff(want, img).is_empty() { String::new() } else { self.undo_blocks(img, want) };
        self.resync = Some(Instant::now());
        Err(format!("read-back tidak cocok dengan yang ditulis{note}"))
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
        if macros {
            self.macros = flash[0].1.clone();
        }
        save_backup(&format!("{}-{}-{}", self.group.caps.id, m.cid, m.mid), shown, macros, &flash)?;
        self.saved.push((macros, shown));
        Ok(())
    }

    /// Whether the mouse holds `data` at `addr`. Asked after a write without a reply: on a wireless link the reply alone
    /// can get lost. A mouse that does not answer this either did not take the write as far as we know.
    fn landed(&mut self, addr: usize, data: &[u8]) -> bool {
        if addr >= V_FAR {
            return self.read_own_at(addr, 2, FULL).is_ok_and(|b| b == data);
        }
        match self.read_flash(addr, data.len()) {
            Ok(b) if b == data => true,
            Ok(_) => {
                sleep(Duration::from_millis(300));
                self.read_flash(addr, data.len()).is_ok_and(|b| b == data)
            }
            Err(_) => false,
        }
    }

    /// Takes the old macros off the "already saved" list when one of them is not what was last saved or written here (the
    /// official app changed it since), so that `backup` saves them again.
    fn check_macros(&mut self, before: &[keys::Write]) {
        let known = |(a, d): &keys::Write| {
            let at = a - keys::macro_addr(0);
            self.macros.get(at..at + d.len()) == Some(&d[..])
        };
        if !before.iter().all(known) {
            self.saved.retain(|(macros, _)| !macros);
        }
    }

    /// Keeps `macros` in step with what was written.
    fn wrote_macros(&mut self, writes: &[keys::Write]) {
        for (a, d) in writes {
            let at = a - keys::macro_addr(0);
            if let Some(b) = self.macros.get_mut(at..at + d.len()) {
                b.copy_from_slice(d);
            }
        }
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

    /// After button or macro writes that failed half way: the old bytes back, last one first, so no button is left
    /// pointing at a broken shortcut or macro. Best effort: a mouse that stopped answering keeps what it has.
    fn roll_back(&mut self, old: &[keys::Write]) {
        for (a, d) in old.iter().rev() {
            let f = req_write(*a, d);
            // a button record the app cannot name is put back too, exactly as it was read a moment ago
            let record = d.len() == 4 && (keys::KEYS_ADDR + 4..keys::KEYS_ADDR + keys::KEYS_LEN).contains(a);
            self.undo_frame = record.then_some(f);
            let ok = self.xfer(&f).is_ok();
            self.undo_frame = None;
            if !ok && !self.landed(*a, d) {
                return;
            }
            sleep(Duration::from_millis(40));
        }
    }

    /// The changed blocks, one SetEEPROM each. A write that is not answered may leave the blocks before it written
    /// while State still shows the old ones: a re-read is made pending (as `fantech::write_fields`), so the next
    /// apply_settings reads the mouse into State first instead of writing on top of it, and pump reads it again.
    fn write_blocks(&mut self, blocks: Vec<(usize, Vec<u8>)>) -> Result<(), String> {
        for (addr, bytes) in blocks {
            if let Err(e) = self.xfer(&write_frame(addr, &bytes)) {
                if self.landed(addr, &bytes) {
                    continue;
                }
                self.resync = Some(Instant::now());
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    /// Firmware of the receiver, as the mouse's is shown.
    fn receiver_version(&mut self) -> Option<String> {
        let r = self.xfer_with(&frame(RX_VERSION, 0, 0, &[]), QUICK).ok().filter(|r| r[2] == 0)?;
        Some(format!("{:02X}{:02X}", r[6], r[7]))
    }

    /// "Bacaan driver" of the report: what the mouse answers to reads. The unique number in the CID/MID reply, macros and
    /// their names are left out; nothing is written.
    fn report(&mut self, cx: &Ctx) -> String {
        let bytes = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
        let m = self.mouse;
        let mut out = vec![format!(
            "ATK Compx, Wispmouse {} (hanya membaca, tidak mengubah apa pun). Grup {}, {}",
            env!("CARGO_PKG_VERSION"),
            self.caps().id,
            if self.unknown { "model belum dikenal" } else { m.map_or("-", |m| m.name) },
        )];
        out.push(super::battery_note(self.bat_raw.as_ref(), false, cx));
        if !self.online(FULL) {
            out.push("Mouse tidak menjawab (tidur atau di luar jangkauan), laporan berhenti di sini.".into());
            return out.join("\n");
        }
        // (what, request, bytes of the answer that are shown)
        let asks: [(&str, [u8; LEN], std::ops::Range<usize>); 7] = [
            ("CID/MID", req_cidmid(), 6..8),
            ("Koneksi (CID, MID, jenis)", req_connection(), 10..13),
            ("Firmware mouse (versi, versi, fitur)", req_version(), 6..9),
            ("Firmware receiver", frame(RX_VERSION, 0, 0, &[]), 6..8),
            ("Profil aktif (0 = pertama)", req_profile(), 6..7),
            ("Mode jarak jauh", frame(FAR_GET, 0, 0, &[]), 6..7),
            ("Mode lampu receiver", frame(LED_GET, 0, 0, &[]), 6..7),
        ];
        for (what, f, show) in asks {
            if !self.dongle && matches!(f[1], RX_VERSION | LED_GET) || !self.led && f[1] == LED_GET {
                continue;
            }
            out.push(match self.xfer(&f) {
                Ok(r) if r[2] != 0 => format!("{what}: ditolak (kode {})", r[2]),
                Ok(r) => format!("{what}: {}", bytes(&r[show])),
                Err(e) => format!("{what}: {e}"),
            });
        }
        out.push("Setting 0..189:".into());
        for a in (0..IMAGE).step_by(CHUNK) {
            out.push(match self.xfer(&req_read(a, CHUNK)) {
                Ok(r) => format!("  {a:3}: {}", bytes(&r[6..6 + CHUNK])),
                Err(e) => format!("  {a:3}: {e}"),
            });
        }
        out.push("Baris DPI 0x1B00:".into());
        let mut silent = 0;
        for n in 0..SLOTS {
            // no rows here: one line says so
            if silent == 2 {
                out.push(format!("  stage {} dan seterusnya: tidak ditanya", n + 1));
                break;
            }
            out.push(match self.xfer(&req_read(A_DPI3955 + ROW3955 * n, ROW3955)) {
                Ok(r) => {
                    let row = &r[6..6 + ROW3955];
                    let why = match read_row_3955(row) {
                        Row::Ok(x) => format!("{x} DPI, ok"),
                        Row::BadCheck(x) => format!("{x} DPI, cek salah (harusnya {:02X})", check(&row[..5])),
                        Row::Differ(x, y) => format!("X {x}, Y {y} DPI, berbeda"),
                        Row::Range(x) => format!("{x} DPI, di luar batas"),
                        Row::Empty => "kosong".into(),
                    };
                    format!("  stage {}: {} = {why}", n + 1, bytes(row))
                }
                Err(e) => {
                    silent += 1;
                    format!("  stage {}: {e}", n + 1)
                }
            });
        }
        for (what, a) in [("Sudut sensor", A_ANGLE), ("Sensitivitas dinamis", A_DYNAMIC), ("Titik tengah sensor", A_CENTER)] {
            out.push(match self.xfer(&req_read(a, 4)) {
                Ok(r) => format!("{what} ({a}): {}", bytes(&r[6..10])),
                Err(e) => format!("{what} ({a}): {e}"),
            });
        }
        out.join("\n")
    }

    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        if !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
        self.bat_raw = super::battery_raw(&r);
        let mut b = Group::parse_battery(&r);
        b.charging |= cx.state().cable;
        Some(b)
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    /// Settings read again into State (polling / profile changed on the mouse, or an earlier re-read was not
    /// answered). `stage_event`: the DPI button moved too, so the stage popup is shown for a shown stage.
    fn resync(&mut self, cx: &Ctx, t: (u32, u64), stage_event: bool) {
        let img = match self.read_image_with(t) {
            Ok(i) => i,
            Err(_) => {
                self.resync = Some(Instant::now() + RESYNC_EVERY);
                return;
            }
        };
        let new = self.shown(&img);
        // a stage that cannot be shown (KEEP) gets no stage popup
        let stage = new.set.active_stage;
        let ev = if stage_event && stage != KEEP { Event::DpiButton(stage) } else { Event::Changed };
        cx.update_event(|st| new.put(st), ev);
    }

    fn read_stage(&mut self, cx: &Ctx) {
        let Some(s) = self.xfer_with(&req_read(A_STAGE, 2), QUICK).ok().and_then(|r| pair(&r[6..8], 0)) else {
            // not answered: State may hold an old stage now, so the settings are read again until they are current
            self.resync = Some(Instant::now());
            return;
        };
        let count = cx.state().settings.map_or(SLOTS as u8, |s| s.dpi_count);
        if s >= count {
            // not one of its stages: State shows what parse shows for it (KEEP), no stage popup
            cx.update(|st| {
                if let Some(set) = st.settings.as_mut() {
                    set.active_stage = KEEP;
                }
                st.responding = true;
            });
            return;
        }
        let stage = s + 1;
        cx.update_event(
            |st| {
                if let Some(set) = st.settings.as_mut() {
                    set.active_stage = stage;
                }
                st.responding = true;
            },
            Event::DpiButton(stage),
        );
    }
}

impl Driver for CompxBrand {
    /// The group's caps without what the connected mouse does not have.
    fn caps(&self) -> &'static Caps {
        if self.unknown {
            return &ATK_BASIC;
        }
        if let Some(m) = self.mouse.filter(|m| m.sensor == Sensor::P3955) {
            return caps_3955(m, self.led);
        }
        let lacks = |l: &[(u8, u8)]| self.mouse.is_some_and(|m| l.contains(&(m.cid, m.mid))) as usize;
        &self.group.variants[2 * lacks(NO_LIGHT) + lacks(NO_BOTTOM_BUTTON)]
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let g = self.group;
        // wired PIDs first: the cable reaches the mouse directly even while a dongle is plugged in
        let mut order = present.clone();
        order.sort_by_key(|id| g.receivers.contains(id));
        let mut last_err = None;
        // config collections found, and the CID/MID each cable path answered with (None = no answer)
        let mut tried: Vec<String> = Vec::new();
        let mut answers = Vec::new();
        let mut seen = Vec::new();
        for (vid, pid) in order {
            // every config collection of this (VID, PID): two receivers with the same PID can be plugged in at once,
            // and the first may hold a sleeping mouse while the second one's mouse answers
            for path in config_channels(hid::collections(vid, pid), g.usage_page, g.usage) {
                tried.push(path.clone());
                match hid::Device::open(&path) {
                    Ok(d) => {
                        self.dev = Some(d);
                        self.path = path.clone();
                        let id = self.identify(&path, g.receivers.contains(&(vid, pid)));
                        answers.push(id);
                        if !g.receivers.contains(&(vid, pid)) {
                            seen.push(((vid, pid), id));
                        }
                        // a mouse of another sensor class (or one we do not know) is left to the other drivers
                        let unknown = is_home(g) && id.is_some_and(unknown_atk);
                        let mouse = match id.and_then(|(c, m)| g.mouse(c, m)) {
                            Some(m) => m,
                            None if unknown => {
                                let (cid, mid) = id.unwrap_or_default();
                                // a stand-in: CID/MID for `same_mouse`, no 0 ms debounce; its sensor is never used to
                                // write (apply_settings keeps the DPI records and extras as the mouse has them)
                                stand_in(cid, mid, g.sensor)
                            }
                            None => {
                                self.release();
                                continue;
                            }
                        };
                        self.unknown = unknown;
                        let is_dongle = g.receivers.contains(&(vid, pid));
                        // a cable holding another mouse (cable ids are shared too) does not charge this one
                        let cable = on_cable(&present, g.receivers, &seen, (mouse.cid, mouse.mid));
                        self.mouse = Some(mouse);
                        self.dongle = is_dongle;
                        self.led = LED_RECEIVERS.contains(&(vid, pid));
                        self.mute.clear();
                        self.present = present;
                        self.status = 0;
                        self.fresh = None;
                        self.resync = None;
                        self.max_hz = 1000;
                        self.keys.clear();
                        self.saved.clear();
                        let limits = Group::limits(mouse, self.max_hz);
                        cx.update(|s| {
                            s.limits = limits;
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
                // an id is plugged in but no mouse connected: say why, unless another ATK group takes the mouse
                let known = |(c, m): (u8, u8)| ATK_MICE.iter().any(|x| (x.cid, x.mid) == (c, m));
                let probes: Vec<String> = PROBES.lock().unwrap().iter().filter(|(k, _)| tried.contains(k)).map(|(_, p)| p.clone()).collect();
                if let Some(note) = connect_note(tried.len(), &answers, known).map(|n| if n == NO_ANSWER { no_answer_note(&probes) } else { n }) {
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

    fn family(&self) -> &'static [(u16, u16)] {
        &ATK_FAMILY
    }

    fn model_known(&self) -> bool {
        !self.unknown
    }

    fn diagnose(&mut self, cx: &Ctx) -> Option<String> {
        self.is_open().then(|| self.report(cx))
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
        // back online (or the probe): still the same mouse behind this receiver?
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
        self.mute.clear();
        let version = self.xfer(&req_version()).ok().map(|r| (r[6] as u16) << 8 | r[7] as u16);
        let receiver = if self.dongle && self.mouse.is_some_and(|m| m.sensor == Sensor::P3955) { self.receiver_version() } else { None };
        // 2000 / 4000 / 8000 Hz only when the connection says it takes them
        if let Ok(r) = self.xfer_with(&req_connection(), QUICK) {
            self.max_hz = max_hz(r[12]).min(if self.unknown { 4000 } else { 8000 });
        }
        let limits = self.mouse.and_then(|m| Group::limits(m, self.max_hz));
        let bat = self.battery(cx, FULL);
        let profile = self.read_profile(FULL);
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
        let caps = self.group.caps;
        let model = self.mouse.map_or(caps.name, |m| m.name);
        cx.update(|s| {
            if let Some(v) = version {
                s.firmware = Some(Firmware {
                    // the hub shows the version as hex bytes "major.minor"
                    name: format!("{model} v{:X}.{:02X}", v >> 8, v & 0xFF),
                    receiver: receiver.unwrap_or_default(),
                    mouse: format!("{v:04X}"),
                    model: model.into(),
                    max_dpi: caps.dpi_max,
                });
            }
            if bat.is_some() {
                s.battery = bat;
            }
            s.limits = limits;
            s.profile = profile;
            new.put(s);
            s.error = None;
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.battery(cx, QUICK)
    }

    /// Battery tick while the mouse answers: one short CID/MID check, so a mouse swapped behind the same receiver
    /// (without unplugging it) is identified again instead of being read with the first mouse's encoding.
    fn refresh_model(&mut self, cx: &Ctx) {
        if self.same_mouse(QUICK) == Some(false) {
            cx.update(|s| {
                s.responding = false;
                s.error = Some(OTHER_MOUSE.into());
            });
        }
    }

    /// One-field changes (tray stage / polling, battery saver) start from the mouse, not from State: a polling or
    /// profile change on the mouse, or a stage re-read that was not answered, would otherwise be written back.
    /// State is set from this image, so pending status events before it are handled (not stale for apply_settings).
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let img = self.read_for_state(FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        let new = self.shown(&img);
        self.fresh = Some((img, Instant::now()));
        let set = new.set.clone();
        cx.update(|s| new.put(s));
        Ok(Some(set))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) if is_reply(&buf[..n], STATUS) => self.status |= buf[6],
                Ok(_) => {}
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        let status = std::mem::take(&mut self.status);
        if status & 0x04 != 0 {
            // another profile: everything differs, and State has to show which one
            self.read_all(cx);
        } else if status & 0x0A != 0 {
            // polling (bit 1) or DPI light (bit 3) changed on the mouse: read the settings again
            self.resync(cx, FULL, status & 0x01 != 0);
        } else if status & 0x01 != 0 {
            self.read_stage(cx);
        } else if self.resync.is_some_and(|t| Instant::now() >= t) {
            self.resync(cx, QUICK, false);
        }
        if status & 0x40 != 0 {
            if let Some(b) = self.read_battery(cx) {
                cx.update(|s| s.battery = Some(b));
            }
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let g = self.group;
        let mouse = self.mouse.ok_or("model mouse belum dikenali")?;
        let img = self.fresh_image(cx)?;
        let cur = self.settings_in(&img, mouse.sensor);
        let mut new = new;
        if self.unknown {
            // sensor not known: the sensor extras stay as the mouse has them, and so do the DPI records
            new.dpi = cur.dpi;
            new.extras.clear();
        }
        let caps = self.caps();
        // a preset saved through a receiver with a light, applied over the cable: the light is not there to be set
        new.extras.retain(|k, _| k != LED || caps.extras.iter().any(|x| x.key == LED));
        check_settings(caps, caps.dpi_max, &for_check(&new, caps), &cur)?;
        let hz = (new.rate_idx as usize).checked_sub(1).map_or(0, |i| RATES[i]);
        if hz > self.max_hz && new.rate_idx != cur.rate_idx {
            return Err(format!("polling {hz} Hz tidak didukung receiver atau kabel ini"));
        }
        let want = g.patch(&img, &new, mouse)?;
        let block0 = A_RATE..A_RATE + 10;
        if self.unknown && pair(&want, A_RATE) == Some(64) && want[block0.clone()] != img[block0] {
            return Err(POLL_HIGH.into());
        }
        self.write_image(cx, &img, &want)
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        if self.caps().onboard.lighting.is_none() {
            return Err("Mouse ini belum mendukung atur lampu.".into());
        }
        let img = self.fresh_image(cx)?;
        let want = self.group.patch_light(&img, new)?;
        if want != img {
            self.backup(cx, false)?;
        }
        self.write_image(cx, &img, &want)
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if self.unknown {
            return Err("Model mouse belum dikenal: tombol belum bisa diatur.".into());
        }
        if new[keys::KEY_COUNT..] != DEFAULT_BUTTONS[keys::KEY_COUNT..] {
            return Err("tombol scroll tidak boleh diubah".into());
        }
        let img = self.fresh_image(cx)?;
        let records = &img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN];
        let shortcuts = self.read_shortcuts(records).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let cur = decode_buttons(records, &shortcuts);
        let want: [Button; keys::KEY_COUNT] = std::array::from_fn(|i| new[i]);
        let can = self.caps().onboard.remappable;
        if let Some(i) = (1..keys::KEY_COUNT).find(|i| want[*i] != cur[*i] && !can.contains(i)) {
            return Err(format!("mouse ini tidak punya tombol {}", i + 1));
        }
        let writes = button_writes(records, &shortcuts, &want)?;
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
        let mut r = self.write_blocks(writes.clone()).and_then(|_| self.verify(&writes));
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
            Ok(after) => {
                let new = self.shown(&after);
                cx.update(|s| new.put(s));
            }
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
        if self.unknown {
            return Err("Model mouse belum dikenal: macro belum bisa diatur.".into());
        }
        self.right_mouse(cx)?;
        let (mut writes, mut before) = (Vec::new(), Vec::new());
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            if slot >= MACRO_SLOTS {
                return Err(format!("maksimal {MACRO_SLOTS} macro"));
            }
            // refuse a bad macro before anything is read or written
            let new = encode_macro(&m.events)?;
            let a = keys::macro_addr(slot);
            let old = self.read_flash(a, new.len()).map_err(|e| format!("baca macro gagal: {e}"))?;
            let w = pieces(a, &old, &new);
            if !w.is_empty() && keep.contains(&(slot as u8)) {
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            before.extend(w.iter().map(|(p, d)| (*p, old[p - a..][..d.len()].to_vec())));
            writes.extend(w);
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.check_macros(&before);
        self.backup(cx, true)?;
        let r = self.write_blocks(writes.clone()).and_then(|_| self.verify(&writes));
        if r.is_err() {
            self.roll_back(&before);
        } else {
            self.wrote_macros(&writes);
        }
        r.map_err(|e| format!("simpan macro gagal: {e}"))
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if self.unknown || !(1..=PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let sent = self.xfer(&req_set_profile(n));
        // the hub waits 500 ms before it reads everything again
        sleep(Duration::from_millis(500));
        let now = self.read_profile(FULL);
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match now {
            Some(p) if p == n => Ok(()),
            Some(p) => Err(format!("Mouse tetap di profil {p}.")),
            None => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

// ---------- tables (generated from the hub's filter list, see docs/compx-brands-protocol.md) ----------

/// (CID, MID) of the mice the hub shows no DPI light for (`dpiRgb: false`).
const NO_LIGHT: &[(u8, u8)] = &[
    (1, 3), (1, 4), (1, 5), (1, 6), (1, 7), (1, 8), (1, 12), (1, 13), (1, 15), (1, 21), (1, 27), (1, 28),
    (1, 33), (1, 37), (1, 38), (1, 85), (2, 42), (2, 45), (2, 50), (2, 83), (2, 85), (2, 87), (2, 108),
    (2, 115),
    // PAW3955 Master
    (1, 31), (1, 39), (1, 40), (1, 47), (1, 52), (1, 53), (1, 54), (1, 55), (1, 58), (1, 59),
    (1, 60), (1, 62), (1, 63), (1, 64), (1, 66), (1, 71), (1, 75), (1, 80), (1, 84), (1, 88),
    (1, 90), (1, 91), (1, 92), (1, 94), (1, 95), (2, 129), (2, 134), (2, 135),
];

/// (CID, MID) of the mice without the sixth (bottom) button (`bottomButton: false`).
const NO_BOTTOM_BUTTON: &[(u8, u8)] = &[
    (1, 4), (1, 7), (1, 8), (1, 9), (1, 10), (1, 13), (1, 22), (1, 26), (1, 85), (2, 42), (2, 45), (2, 46),
    (2, 47), (2, 49), (2, 50), (2, 54), (2, 55), (2, 56), (2, 133),
    // PAW3955 Master
    (1, 30), (1, 42), (1, 45), (1, 46), (1, 47), (1, 55), (1, 58), (1, 59), (1, 60), (1, 61),
    (1, 62), (1, 63), (1, 64), (1, 76), (1, 90), (1, 95),
];

/// (CID, MID) -> mouse, from the ATK hub table `CompxFiltersCustomMap` (last entry wins, as in the hub).
pub static ATK_MICE: &[Mouse] = &[
    // PAW3955 Master; the hub has no name for the ones called after their sensor
    Mouse { cid: 1, mid: 30, name: "ATK PHANTOM EXTREME", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 31, name: "ATK A9 Mini +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 39, name: "ATK A9 Ultimate +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 40, name: "ATK A9 Air +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 42, name: "ATK X1 Air +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 45, name: "ATK X1 EXTREME 2.0 +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 46, name: "ATK X1 Ultimate 2.0 +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 47, name: "ATK ZERO EX +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 48, name: "ATK Ghost EXTREME +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 49, name: "ATK Ghost Ultimate +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 50, name: "ATK U2 Ultimate 2.0 +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 51, name: "ATK U2 Mini 2.0 +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 52, name: "ATK A9 Mini +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 53, name: "ATK A9 Ultimate +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 54, name: "ATK A9 Air +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 55, name: "ATK PHANTOM ULTIMATE", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 58, name: "ATK F1 V3 EXTREME +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 59, name: "ATK F1 Ultimate 2.0 +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 60, name: "ATK F1 V3 LEVIATAN +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 61, name: "ATK X1 Air +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 62, name: "ATK F1 V3 ULTIMATE +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 63, name: "ATK F1 V3 ULTIMATE +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 64, name: "ATK F1 V3 ULTIMATE +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 66, name: "ATK Y9 Ultimate +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 67, name: "ATK Z1 Ultimate 2.0 +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 71, name: "ATK A9 Wireless Charging", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 75, name: "ATK A9 Ultimate Silent", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 76, name: "ATK X1 Ultimate 2.0 Silent", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 80, name: "ATK ARC 01 ULTIMATE+", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 84, name: "ATK (PAW3955 Master)", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 86, name: "ATK (PAW3955 Master)", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 88, name: "ATK (PAW3955 Master)", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 90, name: "ATK F1 V3 PIKACHU Edition", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 91, name: "ATK A9 Mini SPRIGATITO Edition", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 92, name: "ATK (PAW3955 Master)", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 94, name: "ATK (PAW3955 Master)", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 1, mid: 95, name: "ATK (PAW3955 Master)", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 2, mid: 129, name: "ATK A9 NB ULTRA +", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 2, mid: 134, name: "ATK A9 MAG", sensor: Sensor::P3955, no_zero_debounce: false },
    Mouse { cid: 2, mid: 135, name: "ATK X1 MAG", sensor: Sensor::P3955, no_zero_debounce: false },
    // the other sensors
    Mouse { cid: 1, mid: 2, name: "ATK Duckbill Ultra", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 3, name: "ATK A9 Ultimate", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 4, name: "ATK ZERO EX", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 5, name: "ATK Y9 Ultimate", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 6, name: "ATK A9 ULTRA MAX 2.0", sensor: Sensor::P3395, no_zero_debounce: true },
    Mouse { cid: 1, mid: 7, name: "ATK F1 EXTREME 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 8, name: "ATK F1 Ultimate 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 9, name: "ATK X1 EXTREME 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 10, name: "ATK X1 Ultimate 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 11, name: "ATK X1 Ultra Max 2.0", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 1, mid: 12, name: "ATK F1 Ultra Max 2.0", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 1, mid: 13, name: "ATK F1 LEVIATAN 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 15, name: "ATK A9 Ultra Max 2.0 Tri-Mode", sensor: Sensor::P3395, no_zero_debounce: true },
    Mouse { cid: 1, mid: 16, name: "ATK U2 Ultimate 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 17, name: "ATK U2 Mini 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 18, name: "ATK U2 Ultra Max 2.0", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 1, mid: 19, name: "ATK Z1 Ultimate 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 20, name: "VXE R1 Ultra", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 1, mid: 21, name: "ATK A9 Air", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 22, name: "ATK X1 EXTREME GT", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 23, name: "ATK Ghost EXTREME", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 24, name: "ATK Ghost Ultimate", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 25, name: "ATK Duckbill EXTREME", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 26, name: "ATK ZERO", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 27, name: "ATK A9 Mini", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 28, name: "ATK A9 Mini", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 32, name: "ATK X1 Ultra Max 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 33, name: "ATK F1 Ultra Max 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 37, name: "ATK A9 Ultra Max 2.0 Tri-Mode", sensor: Sensor::P3950Ultra, no_zero_debounce: true },
    Mouse { cid: 1, mid: 38, name: "ATK A9 ULTRA MAX 2.0", sensor: Sensor::P3950Ultra, no_zero_debounce: true },
    Mouse { cid: 1, mid: 85, name: "ATK F1 V3 ULTIMATE", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 1, mid: 87, name: "ATK X1 Ultra Max 2.0", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 1, name: "ATK Dragonfly F1 PRO", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 2, name: "ATK Dragonfly F1 PRO", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 3, name: "ATK Dragonfly F1 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 4, name: "ATK Dragonfly F1 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 5, name: "ATK Dragonfly F1 MOBA", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 6, name: "ATK Dragonfly F1 MOBA", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 7, name: "VXE R1 PRO", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 8, name: "VXE R1 PRO", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 11, name: "VXE R1", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 12, name: "VXE R1", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 19, name: "ATK Dragonfly F1S", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 20, name: "ATK Dragonfly Dragonfly F1S", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 27, name: "VXE R1 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 28, name: "VXE R1 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 33, name: "ATK Dragonfly F1 MOBA", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 34, name: "VXE R1 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 36, name: "ATK F1 PRO", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 37, name: "ATK F1 PRO MAX", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 38, name: "ATK X1 PRO", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 39, name: "ATK X1 PRO MAX", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 40, name: "ATK Z1 PRO", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 41, name: "ATK Z1 PRO MAX", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 42, name: "ATK F1 Ultimate", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 43, name: "ATK X1 Ultra", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 44, name: "ATK FIERCE X", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 45, name: "ATK F1 Ultra", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 46, name: "ATK X1 Ultimate", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 47, name: "MAD R MAJOR", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 48, name: "ATK Dragonfly F1 PRO MAX Elden", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 49, name: "MAD R", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 50, name: "ATK F1 EXTREME", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 52, name: "ATK Dragonfly F1 PRO MAX JOJO", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 53, name: "ATK Z1 Ultra", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 54, name: "MAD R+", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 55, name: "MAD R MAJOR+", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 56, name: "ATK F1 LEVIATAN", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 64, name: "ATK U2 MINI", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 65, name: "ATK U2 Ultimate", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 66, name: "ATK U2 Ultra", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 70, name: "ATK X1 EXTREME", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 76, name: "ATK X1 S NK", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 78, name: "ATK U2 Plus NK", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 83, name: "ATK A9 Plus NK", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 85, name: "ATK A9 Pro Max", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 87, name: "ATK A9 Ultra", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 89, name: "ATK X1 Lite", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 93, name: "DRAGONFLY F1 V2 Plus NK", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 96, name: "ATK Y9 Plus NK", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 100, name: "ATK U2 Pro Max", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 104, name: "ATK Dragonfly F1 PRO", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 105, name: "ATK Dragonfly F1 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 106, name: "ATK Dragonfly F1 MOBA", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 108, name: "ATK Y9 PRO MAX", sensor: Sensor::P3950, no_zero_debounce: false },
    Mouse { cid: 2, mid: 110, name: "DRAGONFLY F1 V2 PRO MAX", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 114, name: "VXE R1 Ultra", sensor: Sensor::P3395, no_zero_debounce: false },
    Mouse { cid: 2, mid: 115, name: "ATK A9 NB ULTRA", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 124, name: "ATK U2 Plus NK", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 125, name: "VXE R1 PRO", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 126, name: "VXE R1 PRO MAX", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 127, name: "VXE R1", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 128, name: "ATK U2 Pro Max", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 131, name: "Flow 7", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 132, name: "ATK X1 S NK", sensor: Sensor::P3950Ultra, no_zero_debounce: true },
    Mouse { cid: 2, mid: 133, name: "MAD R+", sensor: Sensor::P3950Ultra, no_zero_debounce: false },
    Mouse { cid: 2, mid: 136, name: "VXE R1SE+", sensor: Sensor::Core26k, no_zero_debounce: false },
    Mouse { cid: 2, mid: 137, name: "VXE R1SE+ Silent", sensor: Sensor::Core26k, no_zero_debounce: false },
];
/// Receivers (dongles) of the ATK hub `CompxDongleFilters`, usage page 0xFF04: any of these mice behind them.
const ATK_RECEIVERS: &[(u16, u16)] = &[
    (0x3554, 0xF503), (0x3554, 0xF505), (0x3554, 0xF50B), (0x3554, 0xF58A), (0x3554, 0xF58D), (0x3554, 0xF58E),
    (0x3554, 0xFB12), (0x373B, 0x101A), (0x373B, 0x101B), (0x373B, 0x1031), (0x373B, 0x1040), (0x373B, 0x104D),
    (0x373B, 0x1067), (0x373B, 0x1068), (0x373B, 0x1069), (0x373B, 0x106A), (0x373B, 0x1085), (0x373B, 0x10C9),
    (0x373B, 0x10CA), (0x373B, 0x10CB), (0x373B, 0x10CC), (0x373B, 0x111A), (0x373B, 0x111B), (0x373B, 0x1159),
    (0x373B, 0x115E), (0x373B, 0x11A7), (0x373B, 0x11A9), (0x373B, 0x11B3), (0x373B, 0x11C8), (0x373B, 0x11CD),
    (0x373B, 0x11CE), (0x373B, 0x11D8), (0x373B, 0x11D9), (0x373B, 0x11F4), (0x373B, 0x11FD), (0x373B, 0x11FE),
    (0x373B, 0x1246), (0x373B, 0x1278), (0x373B, 0x1279), (0x373B, 0x127A), (0x373B, 0x12CC), (0x373B, 0x12DA),
    (0x373B, 0x12E9), (0x373B, 0x1303), (0x373B, 0x1342),
];
const NAMES_P3395: &[&str] = &[
    "ATK A9 Plus NK", "ATK A9 Pro Max", "ATK A9 ULTRA MAX 2.0", "ATK A9 Ultra Max 2.0 Tri-Mode",
    "ATK Dragonfly Dragonfly F1S", "ATK Dragonfly F1 MOBA", "ATK Dragonfly F1 PRO", "ATK Dragonfly F1 PRO MAX",
    "ATK Dragonfly F1 PRO MAX Elden", "ATK Dragonfly F1 PRO MAX JOJO", "ATK Dragonfly F1S", "ATK F1 Ultra Max 2.0",
    "ATK U2 Plus NK", "ATK U2 Pro Max", "ATK U2 Ultra Max 2.0", "ATK X1 Lite",
    "ATK X1 S NK", "ATK X1 Ultra Max 2.0", "ATK Y9 Plus NK", "DRAGONFLY F1 V2 PRO MAX",
    "DRAGONFLY F1 V2 Plus NK", "MAD R", "MAD R+", "VXE R1",
    "VXE R1 PRO", "VXE R1 PRO MAX", "VXE R1 Ultra",
];
const NAMES_P3950: &[&str] = &[
    "ATK F1 PRO", "ATK F1 PRO MAX", "ATK U2 MINI", "ATK U2 Ultra",
    "ATK X1 PRO", "ATK X1 PRO MAX", "ATK X1 Ultra Max 2.0", "ATK Y9 PRO MAX",
    "ATK Z1 PRO", "ATK Z1 PRO MAX", "MAD R MAJOR", "MAD R MAJOR+",
];
const NAMES_CORE26K: &[&str] = &[
    "VXE R1SE+", "VXE R1SE+ Silent",
];
const NAMES_P3950ULTRA: &[&str] = &[
    "ATK A9 Air", "ATK A9 Mini", "ATK A9 NB ULTRA", "ATK A9 ULTRA MAX 2.0",
    "ATK A9 Ultimate", "ATK A9 Ultra", "ATK A9 Ultra Max 2.0 Tri-Mode", "ATK Duckbill EXTREME",
    "ATK Duckbill Ultra", "ATK F1 EXTREME", "ATK F1 EXTREME 2.0", "ATK F1 LEVIATAN",
    "ATK F1 LEVIATAN 2.0", "ATK F1 Ultimate", "ATK F1 Ultimate 2.0", "ATK F1 Ultra",
    "ATK F1 Ultra Max 2.0", "ATK F1 V3 ULTIMATE", "ATK FIERCE X", "ATK Ghost EXTREME",
    "ATK Ghost Ultimate", "ATK U2 Mini 2.0", "ATK U2 Plus NK", "ATK U2 Pro Max",
    "ATK U2 Ultimate", "ATK U2 Ultimate 2.0", "ATK X1 EXTREME", "ATK X1 EXTREME 2.0",
    "ATK X1 EXTREME GT", "ATK X1 S NK", "ATK X1 Ultimate", "ATK X1 Ultimate 2.0",
    "ATK X1 Ultra", "ATK X1 Ultra Max 2.0", "ATK Y9 Ultimate", "ATK Z1 Ultimate 2.0",
    "ATK Z1 Ultra", "ATK ZERO", "ATK ZERO EX", "Flow 7",
    "MAD R+", "VXE R1", "VXE R1 PRO", "VXE R1 PRO MAX",
];
/// Wired PIDs of the P3395 mice, then every ATK Compx receiver (a receiver can hold any of these mice).
const USB_P3395: &[(u16, u16)] = &[
    (0x3554, 0xF502), (0x3554, 0xF506), (0x3554, 0xF50A), (0x3554, 0xF58C), (0x3554, 0xF58F), (0x373B, 0x103F),
    (0x373B, 0x104B), (0x373B, 0x1106), (0x373B, 0x110D), (0x373B, 0x1115), (0x373B, 0x1117), (0x373B, 0x113E),
    (0x373B, 0x114A), (0x373B, 0x1158), (0x373B, 0x115B), (0x373B, 0x11AB), (0x373B, 0x11D2), (0x373B, 0x11DD),
    (0x373B, 0x11EC), (0x373B, 0x11ED), (0x373B, 0x11F2), (0x373B, 0x11F7), (0x373B, 0x11F9), (0x3554, 0xF503),
    (0x3554, 0xF505), (0x3554, 0xF50B), (0x3554, 0xF58A), (0x3554, 0xF58D), (0x3554, 0xF58E), (0x3554, 0xFB12),
    (0x373B, 0x101A), (0x373B, 0x101B), (0x373B, 0x1031), (0x373B, 0x1040), (0x373B, 0x104D), (0x373B, 0x1067),
    (0x373B, 0x1068), (0x373B, 0x1069), (0x373B, 0x106A), (0x373B, 0x1085), (0x373B, 0x10C9), (0x373B, 0x10CA),
    (0x373B, 0x10CB), (0x373B, 0x10CC), (0x373B, 0x111A), (0x373B, 0x111B), (0x373B, 0x1159), (0x373B, 0x115E),
    (0x373B, 0x11A7), (0x373B, 0x11A9), (0x373B, 0x11B3), (0x373B, 0x11C8), (0x373B, 0x11CD), (0x373B, 0x11CE),
    (0x373B, 0x11D8), (0x373B, 0x11D9), (0x373B, 0x11F4), (0x373B, 0x11FD), (0x373B, 0x11FE), (0x373B, 0x1246),
    (0x373B, 0x1278), (0x373B, 0x1279), (0x373B, 0x127A), (0x373B, 0x12CC), (0x373B, 0x12DA), (0x373B, 0x12E9),
    (0x373B, 0x1303), (0x373B, 0x1342),
];
/// Wired PIDs of the P3950 mice, then every ATK Compx receiver (a receiver can hold any of these mice).
const USB_P3950: &[(u16, u16)] = &[
    (0x373B, 0x1014), (0x373B, 0x1015), (0x373B, 0x1016), (0x373B, 0x1017), (0x373B, 0x1018), (0x373B, 0x1019),
    (0x373B, 0x103E), (0x373B, 0x104C), (0x373B, 0x1086), (0x373B, 0x10AC), (0x373B, 0x10FD), (0x373B, 0x12FF),
    (0x3554, 0xF503), (0x3554, 0xF505), (0x3554, 0xF50B), (0x3554, 0xF58A), (0x3554, 0xF58D), (0x3554, 0xF58E),
    (0x3554, 0xFB12), (0x373B, 0x101A), (0x373B, 0x101B), (0x373B, 0x1031), (0x373B, 0x1040), (0x373B, 0x104D),
    (0x373B, 0x1067), (0x373B, 0x1068), (0x373B, 0x1069), (0x373B, 0x106A), (0x373B, 0x1085), (0x373B, 0x10C9),
    (0x373B, 0x10CA), (0x373B, 0x10CB), (0x373B, 0x10CC), (0x373B, 0x111A), (0x373B, 0x111B), (0x373B, 0x1159),
    (0x373B, 0x115E), (0x373B, 0x11A7), (0x373B, 0x11A9), (0x373B, 0x11B3), (0x373B, 0x11C8), (0x373B, 0x11CD),
    (0x373B, 0x11CE), (0x373B, 0x11D8), (0x373B, 0x11D9), (0x373B, 0x11F4), (0x373B, 0x11FD), (0x373B, 0x11FE),
    (0x373B, 0x1246), (0x373B, 0x1278), (0x373B, 0x1279), (0x373B, 0x127A), (0x373B, 0x12CC), (0x373B, 0x12DA),
    (0x373B, 0x12E9), (0x373B, 0x1303), (0x373B, 0x1342),
];
/// Wired PIDs of the Core26k mice, then every ATK Compx receiver (a receiver can hold any of these mice).
const USB_CORE26K: &[(u16, u16)] = &[
    (0x373B, 0x1358), (0x373B, 0x1359), (0x3554, 0xF503), (0x3554, 0xF505), (0x3554, 0xF50B), (0x3554, 0xF58A),
    (0x3554, 0xF58D), (0x3554, 0xF58E), (0x3554, 0xFB12), (0x373B, 0x101A), (0x373B, 0x101B), (0x373B, 0x1031),
    (0x373B, 0x1040), (0x373B, 0x104D), (0x373B, 0x1067), (0x373B, 0x1068), (0x373B, 0x1069), (0x373B, 0x106A),
    (0x373B, 0x1085), (0x373B, 0x10C9), (0x373B, 0x10CA), (0x373B, 0x10CB), (0x373B, 0x10CC), (0x373B, 0x111A),
    (0x373B, 0x111B), (0x373B, 0x1159), (0x373B, 0x115E), (0x373B, 0x11A7), (0x373B, 0x11A9), (0x373B, 0x11B3),
    (0x373B, 0x11C8), (0x373B, 0x11CD), (0x373B, 0x11CE), (0x373B, 0x11D8), (0x373B, 0x11D9), (0x373B, 0x11F4),
    (0x373B, 0x11FD), (0x373B, 0x11FE), (0x373B, 0x1246), (0x373B, 0x1278), (0x373B, 0x1279), (0x373B, 0x127A),
    (0x373B, 0x12CC), (0x373B, 0x12DA), (0x373B, 0x12E9), (0x373B, 0x1303), (0x373B, 0x1342),
];
/// Wired PIDs of the P3950Ultra mice, then every ATK Compx receiver (a receiver can hold any of these mice).
const USB_P3950ULTRA: &[(u16, u16)] = &[
    (0x373B, 0x102E), (0x373B, 0x102F), (0x373B, 0x1030), (0x373B, 0x103C), (0x373B, 0x103D), (0x373B, 0x1045),
    (0x373B, 0x104A), (0x373B, 0x105B), (0x373B, 0x1087), (0x373B, 0x10E9), (0x373B, 0x1119), (0x373B, 0x11A6),
    (0x373B, 0x11B6), (0x373B, 0x11CC), (0x373B, 0x11CF), (0x373B, 0x11E3), (0x373B, 0x11E4), (0x373B, 0x11E5),
    (0x373B, 0x11E7), (0x373B, 0x11F0), (0x373B, 0x11F3), (0x373B, 0x11F5), (0x373B, 0x11F6), (0x373B, 0x1201),
    (0x373B, 0x120A), (0x373B, 0x120B), (0x373B, 0x120D), (0x373B, 0x120E), (0x373B, 0x1230), (0x373B, 0x124E),
    (0x373B, 0x1256), (0x373B, 0x125A), (0x373B, 0x126C), (0x373B, 0x126D), (0x373B, 0x126E), (0x373B, 0x126F),
    (0x373B, 0x1270), (0x373B, 0x1271), (0x373B, 0x1272), (0x373B, 0x1273), (0x373B, 0x1274), (0x373B, 0x12D7),
    (0x373B, 0x12FA), (0x373B, 0x131A), (0x373B, 0x132B), (0x3554, 0xF503), (0x3554, 0xF505), (0x3554, 0xF50B),
    (0x3554, 0xF58A), (0x3554, 0xF58D), (0x3554, 0xF58E), (0x3554, 0xFB12), (0x373B, 0x101A), (0x373B, 0x101B),
    (0x373B, 0x1031), (0x373B, 0x1040), (0x373B, 0x104D), (0x373B, 0x1067), (0x373B, 0x1068), (0x373B, 0x1069),
    (0x373B, 0x106A), (0x373B, 0x1085), (0x373B, 0x10C9), (0x373B, 0x10CA), (0x373B, 0x10CB), (0x373B, 0x10CC),
    (0x373B, 0x111A), (0x373B, 0x111B), (0x373B, 0x1159), (0x373B, 0x115E), (0x373B, 0x11A7), (0x373B, 0x11A9),
    (0x373B, 0x11B3), (0x373B, 0x11C8), (0x373B, 0x11CD), (0x373B, 0x11CE), (0x373B, 0x11D8), (0x373B, 0x11D9),
    (0x373B, 0x11F4), (0x373B, 0x11FD), (0x373B, 0x11FE), (0x373B, 0x1246), (0x373B, 0x1278), (0x373B, 0x1279),
    (0x373B, 0x127A), (0x373B, 0x12CC), (0x373B, 0x12DA), (0x373B, 0x12E9), (0x373B, 0x1303), (0x373B, 0x1342),
];

const NAMES_P3955: &[&str] = &[
    "ATK A9 Air +", "ATK A9 MAG", "ATK A9 Mini +", "ATK A9 Mini SPRIGATITO Edition",
    "ATK A9 NB ULTRA +", "ATK A9 Ultimate +", "ATK A9 Ultimate Silent", "ATK A9 Wireless Charging",
    "ATK ARC 01 ULTIMATE+", "ATK F1 Ultimate 2.0 +", "ATK F1 V3 EXTREME +", "ATK F1 V3 LEVIATAN +",
    "ATK F1 V3 PIKACHU Edition", "ATK F1 V3 ULTIMATE +", "ATK Ghost EXTREME +", "ATK Ghost Ultimate +",
    "ATK PHANTOM EXTREME", "ATK PHANTOM ULTIMATE", "ATK U2 Mini 2.0 +", "ATK U2 Ultimate 2.0 +",
    "ATK X1 Air +", "ATK X1 EXTREME 2.0 +", "ATK X1 MAG", "ATK X1 Ultimate 2.0 +",
    "ATK X1 Ultimate 2.0 Silent", "ATK Y9 Ultimate +", "ATK Z1 Ultimate 2.0 +", "ATK ZERO EX +",
];
/// Wired PIDs of the P3955 mice, then every ATK Compx receiver (a receiver can hold any of these mice).
const USB_P3955: &[(u16, u16)] = &[
    (0x373B, 0x1266), (0x373B, 0x1269), (0x373B, 0x127C), (0x373B, 0x127E), (0x373B, 0x127F), (0x373B, 0x1285),
    (0x373B, 0x1286), (0x373B, 0x1289), (0x373B, 0x128A), (0x373B, 0x128B), (0x373B, 0x128C), (0x373B, 0x128D),
    (0x373B, 0x128E), (0x373B, 0x1292), (0x373B, 0x1293), (0x373B, 0x1296), (0x373B, 0x129B), (0x373B, 0x129C),
    (0x373B, 0x129D), (0x373B, 0x12A2), (0x373B, 0x12A7), (0x373B, 0x12A8), (0x373B, 0x12A9), (0x373B, 0x12AB),
    (0x373B, 0x12AF), (0x373B, 0x12B0), (0x373B, 0x12B3), (0x373B, 0x12B4), (0x373B, 0x12C6), (0x373B, 0x12F7),
    (0x373B, 0x12F9), (0x373B, 0x12FB), (0x373B, 0x1316), (0x373B, 0x132A), (0x373B, 0x133B), (0x373B, 0x1340),
    (0x373B, 0x1341), (0x373B, 0x1363), (0x373B, 0x1388), (0x373B, 0x1391), (0x3554, 0xF503), (0x3554, 0xF505),
    (0x3554, 0xF50B), (0x3554, 0xF58A), (0x3554, 0xF58D), (0x3554, 0xF58E), (0x3554, 0xFB12), (0x373B, 0x101A),
    (0x373B, 0x101B), (0x373B, 0x1031), (0x373B, 0x1040), (0x373B, 0x104D), (0x373B, 0x1067), (0x373B, 0x1068),
    (0x373B, 0x1069), (0x373B, 0x106A), (0x373B, 0x1085), (0x373B, 0x10C9), (0x373B, 0x10CA), (0x373B, 0x10CB),
    (0x373B, 0x10CC), (0x373B, 0x111A), (0x373B, 0x111B), (0x373B, 0x1159), (0x373B, 0x115E), (0x373B, 0x11A7),
    (0x373B, 0x11A9), (0x373B, 0x11B3), (0x373B, 0x11C8), (0x373B, 0x11CD), (0x373B, 0x11CE), (0x373B, 0x11D8),
    (0x373B, 0x11D9), (0x373B, 0x11F4), (0x373B, 0x11FD), (0x373B, 0x11FE), (0x373B, 0x1246), (0x373B, 0x1278),
    (0x373B, 0x1279), (0x373B, 0x127A), (0x373B, 0x12CC), (0x373B, 0x12DA), (0x373B, 0x12E9), (0x373B, 0x1303),
    (0x373B, 0x1342),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        IDENT.lock().unwrap().push(("forget-waits-test".into(), None, Instant::now()));
        CompxBrand::new(&ATK_3395).forget_waits();
        assert!(!IDENT.lock().unwrap().iter().any(|e| e.0 == "forget-waits-test"));
    }

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Frames byte for byte as the hub builds them: 16 bytes after report ID 8, ck = 85 - sum([8, bytes 0..14]).
    /// Expected bytes were recomputed with a line-by-line copy of the hub's JS, not with this code.
    #[test]
    fn frames_match_hub() {
        assert_eq!(hex(&req_cidmid()), "08 10 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3D");
        assert_eq!(hex(&req_online()), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_version()), "08 12 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&req_read(0, 10)), "08 08 00 00 00 0A 00 00 00 00 00 00 00 00 00 00 3B");
        // SetEEPROM 0..9: 1000 Hz, 4 stages, stage 2, bhop 0, button mode 0
        assert_eq!(
            hex(&req_write(0, &[1, 0x54, 4, 0x51, 1, 0x54, 0, 0x55, 0, 0x55])),
            "08 07 00 00 00 0A 01 54 04 51 01 54 00 55 00 55 93"
        );
        // stages 1+2 = 800 / 1600 on a PAW3395 (8 bytes at dpi1)
        let s = Sensor::P3395;
        let mut d = s.encode_dpi(800).to_vec();
        d.extend(s.encode_dpi(1600));
        assert_eq!(hex(&req_write(12, &d)), "08 07 00 00 0C 08 0F 0F 00 37 1F 1F 00 17 00 00 88");
        // 169..178: debounce 8, motion sync on, sleep 60 s, angle snap off, ripple on
        assert_eq!(
            hex(&req_write(169, &[8, 0x4D, 1, 0x54, 6, 0x4F, 0, 0x55, 1, 0x54])),
            "08 07 00 00 A9 0A 08 4D 01 54 06 4F 00 55 01 54 EA"
        );
        assert_eq!(hex(&req_connection()), "08 01 00 00 00 08 35 9C 4E D1 00 00 00 00 00 00 54");
        assert_eq!(hex(&req_profile()), "08 0E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3F");
        assert_eq!(hex(&req_set_profile(3)), "08 0F 00 00 00 01 02 00 00 00 00 00 00 00 00 00 3B");
        for f in [req_connection(), req_profile(), req_set_profile(1), req_set_profile(4)] {
            assert!(allowed(&f), "{}", hex(&f));
        }
        assert!(!allowed(&req_set_profile(5)) && !allowed(&frame(CONNECTION, 0, 0, &[])));
    }

    fn sent(w: &[keys::Write]) -> Vec<String> {
        let f: Vec<_> = w.iter().map(|(a, d)| req_write(*a, d)).collect();
        assert!(f.iter().all(allowed));
        f.iter().map(|f| hex(f)).collect()
    }

    /// Button frames from a line-by-line copy of the hub's setKey / setShortcutAction, in its order.
    #[test]
    fn button_frames_match_hub() {
        let records: Vec<u8> = STOCK.iter().flat_map(|v| [v[0], v[1], v[2], check(v)]).collect();
        let none: [Vec<u8>; 6] = Default::default();
        let stock = decode_buttons(&records, &none);
        assert_eq!(stock[..], DEFAULT_BUTTONS[..6]);
        let cases: &[(usize, Button, &[&str])] = &[
            (3, [RAW_BUTTON, 9, 0xA1, 0], &["08 07 00 00 6C 04 09 A1 00 AB 00 00 00 00 00 00 81"]),
            (4, [RAW_BUTTON, 9, 0xFF, 0], &["08 07 00 00 70 04 09 FF 00 4D 00 00 00 00 00 00 7D"]),
            (1, [0, 0, 0, 0], &["08 07 00 00 64 04 01 00 00 54 00 00 00 00 00 00 89"]),
            (5, [0x70, 11, 3, MACRO_MODE_COUNT], &["08 07 00 00 74 04 06 0B 03 41 00 00 00 00 00 00 79"]),
            (3, [0x70, 2, 1, MACRO_MODE_HOLD], &["08 07 00 00 6C 04 06 02 FE 4F 00 00 00 00 00 00 81"]),
            (2, [RAW_BUTTON, 4, 50, 3], &["08 07 00 00 68 04 04 32 03 1C 00 00 00 00 00 00 85"]),
            // Ctrl + Shift + A
            (4, [0x10, 3, 4, 0], &[
                "08 07 00 01 80 0A 06 80 01 00 80 02 00 81 04 00 2D",
                "08 07 00 01 8A 0A 40 01 00 40 02 00 41 04 00 FF EA",
                "08 07 00 00 70 04 05 00 00 50 00 00 00 00 00 00 7D",
            ]),
            // F5, screen brightness down
            (3, [0x10, 0, 62, 0], &["08 07 00 01 60 0A 02 81 3E 00 41 3E 00 15 00 00 86", "08 07 00 00 6C 04 05 00 00 50 00 00 00 00 00 00 81"]),
            (1, [0x30, 112, 0, 0], &["08 07 00 01 20 0A 02 82 70 00 42 70 00 AF 00 00 C6", "08 07 00 00 64 04 05 00 00 50 00 00 00 00 00 00 89"]),
        ];
        for (i, code, frames) in cases {
            let mut new = stock;
            new[*i] = *code;
            let w = button_writes(&records, &none, &new).unwrap();
            assert_eq!(&sent(&w), frames, "{code:X?}");
        }
        // every action round-trips, and nothing is written for what is already there
        for a in ACTIONS.iter().map(|a| a.code).chain([[0x10, 0, 224, 0], [0x10, 1, 225, 0], [0x10, 12, 5, 0]]) {
            let (rec, block) = encode_button(&a).unwrap();
            assert_eq!(decode_record(&rec, &block.clone().unwrap_or_default()), a, "{a:X?}");
            assert!(key_write_ok(100, &rec), "{a:X?}");
        }
        // refused: the left button, four keys, slot 13, 251 times, actions of other mice (polling switch, DPI light)
        for (i, bad) in [
            (0, [0x20, 2, 0, 0]),
            (1, [0x10, 7, 4, 0]),
            (1, [0x70, 12, 1, 0]),
            (1, [0x70, 0, 251, 0]),
            (1, [RAW_BUTTON, 7, 0, 0]),
            (1, [RAW_BUTTON, 8, 1, 0]),
            (1, [RAW_BUTTON, 4, 2, 9]),
        ] {
            let mut new = stock;
            new[i] = bad;
            assert!(button_writes(&records, &none, &new).is_err(), "{bad:X?}");
        }
        // unknown records are shown as they are, and never look like a choice
        assert_eq!(decode_record(&[10, 15, 0, check(&[10, 15])], &[]), [RAW_BUTTON, 10, 15, 0]);
        assert_eq!(decode_record(&[1, 2, 0, 0], &[]), [RAW_BUTTON, 0x81, 2, 0]);
        assert!(!key_write_ok(100, &[10, 15, 0, check(&[10, 15])]) && !key_write_ok(100, &[7, 0, 0, check(&[7])]));
        // a shortcut the list does not make (released in reverse, 8 events, broken check)
        let mut odd = press_release(&[(0, 1), (1, 4)]);
        odd.swap(8, 11);
        assert_eq!(decode_record(&[5, 0, 0, 0x50], &odd), [RAW_BUTTON, 5, 0, 0]);
        assert_eq!(decode_record(&[5, 0, 0, 0x50], &[8; 20]), [RAW_BUTTON, 5, 0, 0]);
        assert_eq!(decode_record(&[5, 0, 0, 0x50], &[]), [RAW_BUTTON, 5, 0, 0]);
    }

    /// Macro frames from a line-by-line copy of the hub's setMacro: A down 20 ms, up 300 ms, left click.
    #[test]
    fn macro_frames_match_hub() {
        use crate::protocol::MacroKind::{Key, Mouse};
        let ev = |kind, code, down, delay| MacroEvent { kind, code, down, delay };
        let m = [ev(Key, 4, true, 20), ev(Key, 4, false, 300), ev(Mouse, 1, true, 0), ev(Mouse, 1, false, 0)];
        let b = encode_macro(&m).unwrap();
        assert_eq!(
            sent(&pieces(keys::macro_addr(8), &[], &b)),
            [
                "08 07 00 0F 00 0A 08 02 02 02 02 02 02 02 02 FF 16",
                "08 07 00 0F 0A 0A FF FF FF FF FF FF FF FF FF FF 2D",
                "08 07 00 0F 14 0A FF FF FF FF FF FF FF FF FF FF 23",
                "08 07 00 0F 1E 0A FF 04 81 04 00 00 14 41 04 00 2E",
                "08 07 00 0F 28 0A 01 2C 84 01 00 00 01 44 01 00 0D",
                "08 07 00 0F 32 0A 00 01 7A 00 00 00 00 00 00 00 80",
            ]
        );
        assert!(pieces(keys::macro_addr(8), &b, &b).is_empty());
        assert_eq!(keys::macro_read_len(&b), 32 + 4 * 5 + 1);
        assert!(matches!(keys::decode_macro(&b), keys::MacroBlock::Known { .. }));
        // 70 events end inside the slot, also the last one
        let long: Vec<MacroEvent> = (0..70u8).map(|i| ev(Key, 4, i % 2 == 0, 10)).collect();
        let b = encode_macro(&long).unwrap();
        assert_eq!(b.len(), keys::MACRO_LEN);
        let w = pieces(keys::macro_addr(11), &[], &b);
        sent(&w);
        assert_eq!(w.last().map(|(a, d)| a + d.len()), Some(keys::macro_addr(12)));
        assert!(encode_macro(&[&long[..], &m].concat()).is_err() && encode_macro(&long[..1]).is_err());
    }

    /// Light and colour frames from a line-by-line copy of the hub's Jt / qt classes.
    #[test]
    fn light_frames_match_hub() {
        let g = &ATK_3395;
        let img = image(g.sensor);
        let l = Group::parse_light(&img);
        assert_eq!((l.effect, l.brightness, l.speed, l.colors.len()), (Some(1), Some(2), Some(2), 8));
        assert_eq!(l.colors[0].as_deref(), Some("#ff0000"));
        assert!(g.diff(&img, &g.patch_light(&img, &l).unwrap()).is_empty());
        let frames = |l: &Light| sent(&g.diff(&img, &g.patch_light(&img, l).unwrap()));
        let on = Light { effect: Some(2), brightness: Some(3), speed: Some(3), ..l.clone() };
        assert_eq!(frames(&on), ["08 07 00 00 4C 08 02 53 FF 56 05 50 01 54 00 00 9E"]);
        let off = Light { effect: Some(0), brightness: Some(1), speed: Some(1), ..l.clone() };
        assert_eq!(frames(&off), ["08 07 00 00 4C 08 00 00 10 45 01 54 00 55 00 00 F3"]);
        let mut c = l.clone();
        (c.colors[2], c.colors[3]) = (Some("#ff8000".into()), Some("#0000FF".into()));
        assert_eq!(frames(&c), ["08 07 00 00 34 08 FF 80 00 D6 00 00 FF 56 00 00 60"]);
        // off and on again
        let dark = g.patch_light(&img, &off).unwrap();
        assert_eq!(Group::parse_light(&dark).effect, Some(0));
        assert!(g.diff(&dark, &g.patch_light(&dark, &Group::parse_light(&dark)).unwrap()).is_empty());
        assert_eq!(Group::parse_light(&g.patch_light(&dark, &on).unwrap()), on);
        for bad in [
            Light { effect: Some(3), ..l.clone() },
            Light { brightness: Some(4), ..l.clone() },
            Light { speed: Some(0), ..l.clone() },
            Light { colors: vec![Some("ff0000".into())], ..l.clone() },
            Light { colors: vec![None; 9], ..l.clone() },
        ] {
            assert!(g.patch_light(&img, &bad).is_err(), "{bad:?}");
        }
        // a level the hub does not have is not shown and goes back as read; a broken one is never written back
        let mut odd = img.clone();
        put_pair(&mut odd, A_SPEED, 4);
        let o = Group::parse_light(&odd);
        assert_eq!(o.speed, None);
        assert_eq!(pair(&g.patch_light(&odd, &Light { effect: Some(2), ..o }).unwrap(), A_SPEED), Some(4));
        odd[A_SPEED + 1] ^= 1;
        assert!(g.patch_light(&odd, &Light { effect: Some(2), ..Group::parse_light(&odd) }).is_err());
    }

    /// What each mouse lacks, from the hub's table, and the polling of each connection type.
    #[test]
    fn per_mouse_and_connection() {
        let caps_of = |g: &'static Group, c, m| {
            let mut d = CompxBrand::new(g);
            d.mouse = Some(g.mouse(c, m).unwrap());
            d.caps()
        };
        // VXE R1 PRO: light, six buttons. ATK A9 Ultimate: no light. ATK Z1 PRO MAX..: no bottom button. ZERO EX: neither
        for (g, c, m, light, buttons) in [(&ATK_3395, 2, 7, true, 5), (&ATK_3950U, 1, 3, false, 5), (&ATK_3950U, 1, 4, false, 4)] {
            let k = caps_of(g, c, m);
            assert_eq!((k.onboard.lighting.is_some(), k.onboard.remappable.len()), (light, buttons), "{c},{m}");
            assert_eq!(k.id, g.caps.id);
        }
        let (c, m) = NO_BOTTOM_BUTTON.iter().find(|id| !NO_LIGHT.contains(id)).copied().unwrap();
        let g = [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U, &ATK_3955].into_iter().find(|g| g.mouse(c, m).is_some()).unwrap();
        let k = caps_of(g, c, m);
        assert_eq!((k.onboard.lighting.is_some(), k.onboard.remappable.len()), (true, 4));
        for (l, n) in [(NO_LIGHT, 24 + 28), (NO_BOTTOM_BUTTON, 19 + 16)] {
            assert_eq!(l.len(), n);
            assert!(l.iter().all(|id| ATK_MICE.iter().any(|m| (m.cid, m.mid) == *id)));
        }
        assert!(std::ptr::eq(CompxBrand::new(&ATK_3395).caps(), ATK_3395.caps));

        // 0 / 2 / 6 / 7 = 1K receiver, 1K / 2K / 4K cable: the hub offers nothing above 1000 Hz there
        let hz: Vec<u16> = (0..=9).map(max_hz).collect();
        assert_eq!(hz, [1000, 4000, 1000, 8000, 2000, 8000, 1000, 1000, 1000, 1000]);
        let m = mouse(&ATK_3395);
        assert_eq!(Group::limits(m, 2000).unwrap().rates_hz, Some(vec![125, 250, 500, 1000, 2000]));
        assert_eq!(RATES.map(rate_code), [8, 4, 2, 1, 16, 32, 64]);
        // the two mice seen at 8000 Hz say what a faster receiver would add; for the others that is not known
        let need = |g: &Group, id: (u8, u8), hz| Group::limits(g.mouse(id.0, id.1).unwrap(), hz).unwrap().rates_need_dongle;
        assert_eq!(need(&ATK_3950U, (1, 3), 1000), Some(vec![2000, 4000, 8000]));
        assert_eq!(need(&ATK_3950, (2, 39), 4000), Some(vec![8000]));
        assert_eq!((need(&ATK_3950, (2, 39), 8000), need(&ATK_3395, (2, 7), 1000)), (None, None));
    }

    /// DPI records from the hub's encoders (Ua = PAW3395/3950, Oa = CORE26K, Ia = PAW3950 Ultra).
    #[test]
    fn dpi_encoding() {
        use Sensor::*;
        let cases: &[(Sensor, u16, [u8; 4])] = &[
            (P3395, 100, [0x01, 0x01, 0x00, 0x53]),
            (P3395, 400, [0x07, 0x07, 0x00, 0x47]),
            (P3395, 12800, [0xFF, 0xFF, 0x00, 0x57]),
            (P3395, 12850, [0x00, 0x00, 0x44, 0x11]),
            (P3395, 26000, [0x07, 0x07, 0x88, 0xBF]),
            (P3395, 30000, [0x57, 0x57, 0x88, 0x1F]),
            (P3950, 30100, [0x2C, 0x2C, 0x55, 0xA8]),
            (P3950, 36000, [0x67, 0x67, 0x55, 0x32]),
            (Core26k, 50, [0x00, 0x00, 0x00, 0x55]),
            (Core26k, 26000, [0x07, 0x07, 0x88, 0xBF]),
            (P3950Ultra, 10, [0x00, 0x00, 0x00, 0x55]),
            (P3950Ultra, 400, [0x27, 0x27, 0x00, 0x07]),
            (P3950Ultra, 800, [0x4F, 0x4F, 0x00, 0xB7]),
            (P3950Ultra, 10000, [0xE7, 0xE7, 0xCC, 0xBB]),
            (P3950Ultra, 10050, [0x00, 0x00, 0x22, 0x33]),
            (P3950Ultra, 26000, [0x3F, 0x3F, 0x66, 0x71]),
            (P3950Ultra, 30000, [0x8F, 0x8F, 0x66, 0xD1]),
            (P3950Ultra, 30100, [0x64, 0x64, 0x33, 0x5A]),
            (P3950Ultra, 42000, [0xDB, 0xDB, 0x33, 0x6C]),
        ];
        for &(s, dpi, bytes) in cases {
            assert_eq!(s.encode_dpi(dpi), bytes, "{s:?} {dpi}");
            assert_eq!(s.decode_dpi(&bytes), Some(dpi), "{s:?} {dpi}");
        }
        assert!(!P3395.dpi_ok(30100) && !P3395.dpi_ok(50) && P3950.dpi_ok(50));
        assert!(!P3950.dpi_ok(30050) && P3950.dpi_ok(30100) && !P3950.dpi_ok(36100));
        assert!(P3950Ultra.dpi_ok(9990) && !P3950Ultra.dpi_ok(10010) && P3950Ultra.dpi_ok(10050));
        assert!(!P3950Ultra.dpi_ok(30150) && P3950Ultra.dpi_ok(30200) && !P3950Ultra.dpi_ok(42100));
        // a record with a bad check byte is not trusted
        assert_eq!(P3395.decode_dpi(&[0x0F, 0x0F, 0x00, 0x38]), None);
    }

    #[test]
    fn whitelist() {
        // never: driver status, pairing, factory reset, DFU, full RGB dongle light, upgrade
        for cmd in [0x00, 0x02, 0x05, 0x06, 0x09, 0x0B, 0x0C, 0x0D, 0x11, 0x13, 0x18, 0x19, 0x5A, 0x5B] {
            assert!(!allowed(&frame(cmd, 0, 0, &[])), "cmd {cmd:02X}");
            assert!(!allowed(&frame(cmd, 0, 1, &[1])), "cmd {cmd:02X}");
            assert!(!allowed(&frame(cmd, 0, 10, &[1])), "cmd {cmd:02X}");
        }
        // 8000 Hz; an unknown code is refused
        assert!(!allowed(&req_write(0, &[128, 0xD5, 4, 0x51, 1, 0x54, 0, 0x55, 0, 0x55])));
        assert!(allowed(&req_write(0, &[64, 0x15, 4, 0x51, 1, 0x54, 0, 0x55, 0, 0x55])));
        assert_eq!(
            hex(&req_write(0, &[32, 0x35, 8, 0x4D, 7, 0x4E, 0, 0x55, 0, 0x55])),
            "08 07 00 00 00 0A 20 35 08 4D 07 4E 00 55 00 55 93"
        );
        assert!(allowed(&req_write(0, &[32, 0x35, 8, 0x4D, 7, 0x4E, 0, 0x55, 0, 0x55])));
        assert!(allowed(&req_write(0, &[8, 0x4D, 4, 0x51, 1, 0x54, 0, 0, 0, 0])), "bytes 6..9 go back as read");
        // only whole hub blocks: no single field, never the left button (96) or its shortcut (256), no decoration light
        // (160), RF time (187), half an angle (189), turn-around (195), wheel debounce (227), no macro 13 or PAW3955 area (6912)
        for bad in [
            req_write(0, &[1, 0x54]),
            req_write(169, &[8, 0x4D]),
            req_write(36, &[7, 7, 0, 0x46, 7, 7, 0, 0x47]),
            req_write(44, &[0, 0, 0, 0x54, 0, 0, 0, 0x55]),
            req_write(44, &[0, 0, 0, 0x55]),
            req_write(76, &[0, 0x55, 16, 0x45, 1, 0x54, 1, 0x54]),
            req_write(76, &[3, 0x52, 16, 0x45, 1, 0x54, 1, 0x54]),
            req_write(82, &[1, 0x54]),
            req_write(96, &[1, 1, 0, 0x53, 1, 2, 0, 0x52]),
            req_write(96, &[1, 2, 0, 0x52]),
            req_write(100, &[1, 2, 0, 0x53]),
            req_write(101, &[1, 2, 0, 0x52]),
            req_write(120, &[1, 2, 0, 0x52]),
            req_write(160, &[0, 0, 0, 0, 0, 0, 0x55]),
            req_write(187, &[1, 0x54]),
            req_write(189, &[5, 0x50]),
            req_write(195, &[0; 5]),
            req_write(227, &[10, 0x4B]),
            req_write(256, &[0; 10]),
            req_write(0x121, &[0; 10]),
            req_write(0x120, &[0; 9]),
            req_write(0x134, &[0; 10]),
            req_write(0x1C0, &[0; 10]),
            req_write(0x2F6, &[0; 10]),
            req_write(0x305, &[0; 10]),
            req_write(0x300 + 380, &[0; 10]),
            req_write(keys::macro_addr(12), &[0; 10]),
            req_write(6912, &[0; 6]),
        ] {
            assert!(!allowed(&bad), "{}", hex(&bad));
        }
        let mut long = req_write(0x120, &[0; 10]);
        long[5] = 200;
        long[16] = check(&long[..16]);
        assert!(!allowed(&long), "a length that does not fit the frame");
        assert!(allowed(&req_read(0x100, 10)) && allowed(&req_read(keys::macro_addr(12) - 4, 4)));
        for (a, n) in [(188, 4), (190, 4), (0xF8, 10), (0x1BA, 10), (0x2FA, 10), (keys::macro_addr(12) - 4, 10), (6912 + 8 * ROW3955, 6), (6911, 2)] {
            assert!(!allowed(&req_read(a, n)), "{a:X}");
        }
        assert!(allowed(&req_read(180, 10)) && !allowed(&req_read(185, 10)) && !allowed(&req_read(0, 11)));
        // block content: bad pairs, debounce over 20, sensor mode 3 are refused (2 is the caps' to offer)
        assert!(!allowed(&req_write(169, &[8, 0x4E, 1, 0x54, 6, 0x4F, 0, 0x55, 1, 0x54])));
        assert!(!allowed(&req_write(169, &[30, 0x37, 1, 0x54, 6, 0x4F, 0, 0x55, 1, 0x54])));
        assert!(!allowed(&req_write(181, &[0, 0x55, 6, 0x4F, 3, 0x52])) && allowed(&req_write(181, &[0, 0x55, 6, 0x4F, 2, 0x53])));
        assert!(allowed(&req_write(181, &[0, 0x55, 6, 0x4F, 1, 0x54])));
        assert!(!allowed(&req_write(10, &[12, 0x49])) && allowed(&req_write(10, &[3, 0x52])));
        // block 0: the stage must be below the stage count
        assert!(allowed(&req_write(0, &[1, 0x54, 4, 0x51, 3, 0x52, 0, 0, 0, 0])));
        assert!(!allowed(&req_write(0, &[1, 0x54, 4, 0x51, 4, 0x51, 0, 0, 0, 0])));
        assert!(!allowed(&req_write(0, &[1, 0x54, 4, 0x51, 7, 0x4E, 0, 0, 0, 0])));
        assert!(!allowed(&req_write(0, &[1, 0x54, 9, 0x4C, 1, 0x54, 0, 0, 0, 0])));
        // 169 block: debounce and sleep only from the hub's lists
        for (deb, sl, ok) in [(0, 6, true), (20, 180, true), (3, 6, false), (5, 6, false), (8, 0, false), (8, 0xFF, false), (8, 7, false)] {
            let b = [deb, 0x55u8.wrapping_sub(deb), 1, 0x54, sl, 0x55u8.wrapping_sub(sl), 0, 0x55, 1, 0x54];
            assert_eq!(allowed(&req_write(169, &b)), ok, "debounce {deb} sleep {sl}");
        }
        // 181 block: sensor sleep enable / time must be valid pairs too
        assert!(!allowed(&req_write(181, &[0, 0x54, 6, 0x4F, 1, 0x54])));
        assert!(!allowed(&req_write(181, &[0, 0x55, 6, 0x4E, 1, 0x54])));
        let mut bad = req_battery();
        bad[16] ^= 1;
        assert!(!allowed(&bad));
    }

    /// Button records of a mouse as it comes: left, right, middle, back, forward, DPI.
    const STOCK: [[u8; 3]; 6] = [[1, 1, 0], [1, 2, 0], [1, 4, 0], [1, 8, 0], [1, 16, 0], [2, 1, 0]];

    fn image(s: Sensor) -> Vec<u8> {
        let mut img = vec![0xFFu8; IMAGE];
        for (i, v) in STOCK.iter().enumerate() {
            img[96 + 4 * i..100 + 4 * i].copy_from_slice(&[v[0], v[1], v[2], check(v)]);
        }
        for n in 0..8 {
            img[A_COLOR + 4 * n..A_COLOR + 4 * n + 4].copy_from_slice(&[255, 0, 0, check(&[255])]);
        }
        for (a, v) in [(A_EFFECT, 1), (A_BRIGHT, 128), (A_SPEED, 3), (A_LIGHT_ON, 1)] {
            put_pair(&mut img, a, v);
        }
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, 4);
        put_pair(&mut img, A_STAGE, 1);
        img[6..10].copy_from_slice(&[0, 0, 0x81, 0xD4]); // bhop / button mode bytes: must survive untouched
        put_pair(&mut img, A_LOD, 1);
        for (n, dpi) in [400, 800, 1600, 3200, 6400, 12800, 400, 800].into_iter().enumerate() {
            img[A_DPI + 4 * n..A_DPI + 4 * n + 4].copy_from_slice(&s.encode_dpi(dpi));
        }
        put_pair(&mut img, A_DEBOUNCE, 8);
        put_pair(&mut img, A_MOTION_SYNC, 1);
        put_pair(&mut img, A_SLEEP, 6);
        put_pair(&mut img, A_ANGLE_SNAP, 0);
        put_pair(&mut img, A_RIPPLE, 0);
        put_pair(&mut img, 181, 0);
        put_pair(&mut img, 183, 6);
        put_pair(&mut img, A_SENSOR_MODE, 0);
        img
    }

    fn mouse(g: &Group) -> &'static Mouse {
        g.mice.iter().find(|m| m.sensor == g.sensor).unwrap()
    }

    #[test]
    fn read_modify_write() {
        let g = &ATK_3395;
        let m = mouse(g);
        let img = image(g.sensor);
        let s = g.parse(&img);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 4, 2, 8));
        assert_eq!(s.dpi, [400, 800, 1600, 3200, 6400, 12800, 400, 800]);
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("sleep"), Some(&6));
        assert!(g.diff(&img, &g.patch(&img, &s, m).unwrap()).is_empty(), "nothing changed, nothing written");
        // stage 2 -> 1600 and 500 Hz: the DPI pair block (neighbour as read) and block 0 (bytes 6..9 as read)
        let mut n = s.clone();
        n.dpi[1] = 1600;
        n.rate_idx = 3;
        let runs = g.diff(&img, &g.patch(&img, &n, m).unwrap());
        assert_eq!(
            runs,
            vec![
                (0, vec![2, 0x53, 4, 0x51, 1, 0x54, 0, 0, 0x81, 0xD4]),
                (12, vec![0x07, 0x07, 0x00, 0x47, 0x1F, 0x1F, 0x00, 0x17])
            ]
        );
        for (a, b) in &runs {
            assert!(allowed(&req_write(*a, b)), "{a}");
        }
        // function block: ripple on -> the whole 169..178 block, other values as read
        let mut r = s.clone();
        r.extras.insert("ripple".into(), 1);
        assert_eq!(g.diff(&img, &g.patch(&img, &r, m).unwrap()), vec![(169, vec![8, 0x4D, 1, 0x54, 6, 0x4F, 0, 0x55, 1, 0x54])]);
        // sensor mode: the 181..186 block
        let mut sm = s.clone();
        sm.extras.insert("sensor_mode".into(), 1);
        assert_eq!(g.diff(&img, &g.patch(&img, &sm, m).unwrap()), vec![(181, vec![0, 0x55, 6, 0x4F, 1, 0x54])]);
        // debounce must be one of the hub's values
        let mut d = s.clone();
        d.debounce_ms = 3;
        assert!(g.patch(&img, &d, m).is_err());
        d.debounce_ms = 15;
        assert_eq!(g.diff(&img, &g.patch(&img, &d, m).unwrap())[0].1[..2], [15, 0x46]);
    }

    /// caps.dpi_ranges offer exactly what each sensor's encoder takes: every value round-trips, everything else is
    /// refused by the caps check and by the driver.
    #[test]
    fn dpi_ranges_match_encoder() {
        for g in [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U, &ATK_3955] {
            let c = g.caps;
            for r in c.dpi_ranges {
                assert_eq!(r.min % r.step, 0, "{} range min on its step", c.id);
            }
            if let (Some(f), Some(l)) = (c.dpi_ranges.first(), c.dpi_ranges.last()) {
                assert_eq!((f.min, l.max), (c.dpi_min, c.dpi_max), "{}", c.id);
                assert!(c.dpi_ranges.windows(2).all(|w| w[0].max < w[1].min), "{} sorted", c.id);
            }
            for v in 0..=u16::MAX {
                let ok = super::super::dpi_valid(c, c.dpi_ranges, c.dpi_max, v);
                assert_eq!(ok, g.sensor.dpi_ok(v), "{} {v}", c.id);
                if ok {
                    let back = if g.sensor == Sensor::P3955 { decode_row_3955(&row_3955(v)) } else { g.sensor.decode_dpi(&g.sensor.encode_dpi(v)) };
                    assert_eq!(back, Some(v), "{} {v}", c.id);
                }
            }
        }
        for (g, bad, good) in [
            (&ATK_3395, &[0u16, 50, 125, 30050, 30100][..], &[100u16, 150, 30000][..]),
            (&ATK_3950, &[0, 25, 30050, 30150, 35950, 36100][..], &[50, 30000, 30100, 36000][..]),
            (&ATK_26K, &[0, 25, 26050][..], &[50, 26000][..]),
            (&ATK_3950U, &[0, 5, 10010, 10020, 10040, 30050, 30150, 42100][..], &[10, 10000, 10050, 30000, 30100, 42000][..]),
            (&ATK_3955, &[0, 40001, 49999, 50001, 50002][..], &[1, 805, 1601, 39999, 40000, 50000][..]),
        ] {
            for &v in bad {
                assert!(!super::super::dpi_valid(g.caps, g.caps.dpi_ranges, g.caps.dpi_max, v), "{} {v}", g.caps.id);
                assert!(!g.sensor.dpi_ok(v), "{} {v}", g.caps.id);
            }
            for &v in good {
                assert!(g.sensor.dpi_ok(v), "{} {v}", g.caps.id);
            }
        }
    }

    /// Every debounce in caps.debounce_opts passes the caps check, the patch and the whitelist; `no_zero_debounce`
    /// mice get the list without 0 in State.limits, and the patch refuses 0 for them.
    #[test]
    fn debounce_opts_and_limits() {
        for g in [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U] {
            assert_eq!(g.caps.debounce_opts, &[0, 1, 2, 4, 8, 15, 20]);
            assert_eq!(g.caps.max_stages, 8);
            let img = image(g.sensor);
            let cur = g.parse(&img);
            for m in g.mice.iter().filter(|m| m.sensor == g.sensor) {
                let lim = Group::limits(m, 1000).unwrap();
                assert_eq!(lim.rates_hz.as_deref(), Some(&RATES[..4]));
                assert!(lim.dpi_ranges.is_none());
                let opts: Vec<u8> = match &lim.debounce_opts {
                    Some(l) => {
                        assert!(m.no_zero_debounce);
                        l.clone()
                    }
                    None => {
                        assert!(!m.no_zero_debounce);
                        g.caps.debounce_opts.to_vec()
                    }
                };
                assert_eq!(opts.contains(&0), !m.no_zero_debounce, "{}", m.name);
                for d in 0..=g.caps.debounce_max {
                    let mut n = cur.clone();
                    n.debounce_ms = d;
                    let caps_ok = check_settings(g.caps, g.caps.dpi_max, &for_check(&n, g.caps), &cur).is_ok();
                    assert_eq!(caps_ok, g.caps.debounce_opts.contains(&d) || d == cur.debounce_ms, "{d}");
                    let patched = g.patch(&img, &n, m);
                    assert_eq!(patched.is_ok(), opts.contains(&d) || d == cur.debounce_ms, "{} {d}", m.name);
                    if let Ok(out) = patched {
                        for (a, b) in g.diff(&img, &out) {
                            assert!(allowed(&req_write(a, &b)), "{} {d}", m.name);
                        }
                    }
                }
            }
        }
        assert!(ATK_MICE.iter().any(|m| m.no_zero_debounce));
    }

    #[test]
    fn sensors_and_lod() {
        // PAW3950 Ultra: 10-DPI steps and LOD codes 1..11
        let g = &ATK_3950U;
        let m = mouse(g);
        let img = image(g.sensor);
        let mut s = g.parse(&img);
        s.dpi[0] = 1230;
        s.extras.insert("lod".into(), 11);
        let runs = g.diff(&img, &g.patch(&img, &s, m).unwrap());
        assert_eq!(runs[0], (10, vec![11, 0x4A]));
        assert_eq!(runs[1].1[..4], Sensor::P3950Ultra.encode_dpi(1230));
        // PAW3395 has no 0.7 mm (code 3); PAW3950 has
        let g3 = &ATK_3395;
        let mut l = g3.parse(&image(g3.sensor));
        l.extras.insert("lod".into(), 3);
        assert!(g3.patch(&image(g3.sensor), &l, mouse(g3)).is_err());
        assert!(CAPS_ATK_3950[0].extras[0].options.iter().any(|(v, _)| *v == 3));
    }

    /// 2000 / 4000 / 8000 Hz are rates like the others.
    #[test]
    fn polling_above_1000() {
        let g = &ATK_3395;
        let m = mouse(g);
        for (code, idx) in [(16u8, 5u8), (32, 6), (64, 7)] {
            let mut img = image(g.sensor);
            put_pair(&mut img, A_RATE, code);
            let mut s = g.parse(&img);
            assert_eq!(s.rate_idx, idx);
            s.active_stage = 3;
            let runs = g.diff(&img, &g.patch(&img, &s, m).unwrap());
            assert_eq!(runs, vec![(0, vec![code, 0x55 - code, 4, 0x51, 2, 0x53, 0, 0, 0x81, 0xD4])]);
        }
        // an unreadable polling pair is KEEP; picking a rate rewrites it
        let mut img = image(g.sensor);
        img[A_RATE + 1] ^= 1;
        let mut s = g.parse(&img);
        assert_eq!(s.rate_idx, KEEP);
        s.rate_idx = 2;
        assert_eq!(g.patch(&img, &s, m).unwrap()[..2], [4, 0x51]);
    }

    /// A model that is in no list, left at 8000 Hz by the hub: no rate is shown, that code is never written, not even as
    /// part of a stage change, and picking another rate works.
    #[test]
    fn unknown_model_at_8000_hz() {
        let (mut d, cx) = sim(&ATK_3395, (2, 7), 5);
        d.mouse = Some(Box::leak(Box::new(Mouse { cid: 2, mid: 250, name: ATK_BASIC.name, sensor: Sensor::P3395, no_zero_debounce: true })));
        d.unknown = true;
        d.sim.as_mut().unwrap().id = (2, 250);
        put_pair(&mut d.sim.as_mut().unwrap().flash[0], A_RATE, 64);
        d.read_all(&cx);
        written(&mut d);
        let st = cx.state();
        assert_eq!(st.limits.unwrap().rates_hz, Some(RATES_4K.to_vec()));
        let s = st.settings.unwrap();
        assert_eq!((s.rate_idx, s.active_stage), (KEEP, 2));
        let mut t = s.clone();
        t.active_stage = 3;
        assert_eq!(d.apply_settings(&cx, t.clone()).unwrap_err(), POLL_HIGH);
        t.rate_idx = 7;
        assert!(d.apply_settings(&cx, t.clone()).is_err());
        assert!(written(&mut d).is_empty());
        t.rate_idx = 4;
        d.apply_settings(&cx, t).unwrap();
        assert_eq!(written(&mut d), [0]);
        assert_eq!(d.sim.as_ref().unwrap().flash[0][A_RATE], 1);
    }

    /// All eight stages are shown, picked and written; the stage count is only read.
    #[test]
    fn eight_stages() {
        let g = &ATK_3395;
        let m = mouse(g);
        let mut img = image(g.sensor);
        put_pair(&mut img, A_COUNT, 8);
        put_pair(&mut img, A_STAGE, 6);
        let s = g.parse(&img);
        assert_eq!((s.dpi_count, s.active_stage, s.dpi[6], s.dpi[7]), (8, 7, 400, 800));
        assert!(g.diff(&img, &g.patch(&img, &s, m).unwrap()).is_empty());
        let mut n = s.clone();
        n.active_stage = 8;
        n.dpi[7] = 1600;
        let runs = g.diff(&img, &g.patch(&img, &n, m).unwrap());
        assert_eq!(
            runs,
            vec![
                (0, vec![1, 0x54, 8, 0x4D, 7, 0x4E, 0, 0, 0x81, 0xD4]),
                (36, vec![0x07, 0x07, 0x00, 0x47, 0x1F, 0x1F, 0x00, 0x17])
            ]
        );
        assert!(runs.iter().all(|(a, b)| allowed(&req_write(*a, b))));
        assert!(check_settings(g.caps, g.caps.dpi_max, &for_check(&n, g.caps), &s).is_ok());
        n.active_stage = 9;
        assert_eq!(g.patch(&img, &n, m).unwrap_err(), "stage aktif harus 1..8");
        // the stored stage is not below the count: shown as none, kept unless picked
        put_pair(&mut img, A_COUNT, 4);
        let s = g.parse(&img);
        assert_eq!((s.dpi_count, s.active_stage), (4, KEEP));
        let mut p = s.clone();
        p.dpi[2] = 1650;
        assert!(g.diff(&img, &g.patch(&img, &p, m).unwrap()).iter().all(|(a, _)| *a != 0));
        p.active_stage = 3;
        assert_eq!(g.patch(&img, &p, m).unwrap()[4..6], [2, 0x53]);
    }

    /// A mouse in memory: four profiles of flash, the hub's queries, and writes that can fail.
    pub struct Sim {
        flash: Vec<Vec<u8>>,
        profile: usize,
        id: (u8, u8),
        connection: u8,
        log: Vec<[u8; LEN]>,
        /// This flash write from now is not answered, the ones after it are.
        skip: Option<usize>,
        /// This flash write from now is done, but its reply is lost.
        lost: Option<usize>,
        /// Long range and receiver light.
        far: u8,
        led: u8,
        /// Requests that are never answered: flash address of a read, or a command.
        deaf: Vec<(u8, usize)>,
    }

    impl Sim {
        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            self.log.push(*f);
            let mut r = *f;
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            if self.deaf.contains(&(f[1], a)) {
                return Err("mouse tidak menjawab".into());
            }
            let flash = &mut self.flash[self.profile];
            match f[1] {
                VERSION => r[6..9].copy_from_slice(&[5, 0x20, 0]),
                RX_VERSION => r[6..8].copy_from_slice(&[5, 1]),
                FAR_GET => r[6] = self.far,
                FAR_SET => self.far = f[6],
                LED_GET => r[6] = self.led,
                LED_SET => self.led = f[6],
                FLASH_READ => r[6..6 + n].copy_from_slice(&flash[a..a + n]),
                FLASH_WRITE => {
                    let left = self.skip.take();
                    if left == Some(0) {
                        return Err("mouse tidak menjawab".into());
                    }
                    self.skip = left.map(|n| n - 1);
                    flash[a..a + n].copy_from_slice(&f[6..6 + n]);
                    let left = self.lost.take();
                    if left == Some(0) {
                        return Err("mouse tidak menjawab".into());
                    }
                    self.lost = left.map(|n| n - 1);
                }
                PROFILE_READ => r[6] = self.profile as u8,
                PROFILE_SET => self.profile = f[6] as usize,
                CIDMID => (r[6], r[7]) = self.id,
                CONNECTION => (r[10], r[11], r[12]) = (self.id.0, self.id.1, self.connection),
                ONLINE => r[6] = 1,
                _ => {}
            }
            r[16] = check(&r[..16]);
            Ok(r)
        }
    }

    /// What only a PAW3955 Master stores: 8 rows, angle, dynamic sensitivity, centre point (all off).
    fn own_flash(flash: &mut Vec<u8>) {
        flash.resize(7000, 0xFF);
        for (n, dpi) in [400, 800, 1600, 3200, 6400, 12800, 40000, 50000].into_iter().enumerate() {
            flash[A_DPI3955 + ROW3955 * n..][..ROW3955].copy_from_slice(&row_3955(dpi));
        }
        for a in [A_ANGLE, A_DYNAMIC, A_CENTER, A_BHOP - 2] {
            if a != A_BHOP - 2 {
                put_pair(flash, a, 0);
            }
            put_pair(flash, a + 2, 0);
        }
    }

    /// `g`'s mouse `id` on `connection`, read into State.
    fn sim(g: &'static Group, id: (u8, u8), connection: u8) -> (CompxBrand, Ctx) {
        let _ = super::super::CONFIG_DIR.set(std::env::temp_dir().join(format!("wisp-compx-{}", std::process::id())));
        let cx = Ctx { shared: std::sync::Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut img = image(g.sensor);
        img.resize(keys::macro_addr(MACRO_SLOTS), 0xFF);
        if g.sensor == Sensor::P3955 {
            own_flash(&mut img);
        }
        let mut flash = vec![img; 4];
        put_pair(&mut flash[1], A_STAGE, 0); // profile 2 is on stage 1
        let mut d = CompxBrand::new(g);
        d.mouse = g.mouse(id.0, id.1);
        d.sim = Some(Sim { flash, profile: 0, id, connection, log: vec![], skip: None, lost: None, far: 0, led: 0, deaf: vec![] });
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        (d, cx)
    }

    /// Addresses written since the last call; nothing but the hub's commands was sent.
    fn written(d: &mut CompxBrand) -> Vec<usize> {
        let log = std::mem::take(&mut d.sim.as_mut().unwrap().log);
        assert!(log.iter().all(|f| [ONLINE, BATTERY, FLASH_WRITE, FLASH_READ, CIDMID, VERSION, CONNECTION, PROFILE_READ, PROFILE_SET, RX_VERSION, FAR_GET, FAR_SET, LED_GET, LED_SET].contains(&f[1])));
        log.iter().filter(|f| f[1] == FLASH_WRITE).map(|f| (f[3] as usize) << 8 | f[4] as usize).collect()
    }

    fn backups(name: &str) -> Vec<std::path::PathBuf> {
        let dir = super::super::CONFIG_DIR.get().unwrap().join("mouse-backup");
        let all = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        all.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(name)).collect()
    }

    /// ATK HUB models with a sensor the codec lacks get their name only: no row in `ATK_MICE`, still `ATK_BASIC` caps.
    #[test]
    fn unlisted_sensor_models_show_name_only() {
        for &(c, m, n) in UNLISTED_NAMES {
            assert!(!ATK_MICE.iter().any(|x| (x.cid, x.mid) == (c, m)), "{n} must stay out of ATK_MICE");
            assert!(unknown_atk((c, m)), "{n}");
            let s = stand_in(c, m, Sensor::P3395);
            assert_eq!((s.cid, s.mid, s.name, s.no_zero_debounce), (c, m, n, true));
        }
        for (i, a) in UNLISTED_NAMES.iter().enumerate() {
            assert!(!UNLISTED_NAMES[i + 1..].iter().any(|b| (b.0, b.1) == (a.0, a.1)), "{}", a.2);
        }
        assert_eq!(stand_in(2, 88, Sensor::P3395).name, "ATK A9 SE NK");
        assert_eq!(stand_in(2, 250, Sensor::P3395).name, ATK_BASIC.name);
    }

    #[test]
    fn unlisted_ids_without_a_mouse_collection_are_left_alone() {
        assert_eq!(mice_only(vec![0x1111, 0x2222, 0x3333], |p| p == 0x2222), [0x2222]);
    }

    #[test]
    fn half_written_change_is_rolled_back() {
        let (mut d, cx) = sim(&ATK_3395, (2, 7), 0);
        let before = d.sim.as_ref().unwrap().flash[0].clone();
        let mut new = cx.state().settings.unwrap();
        (new.rate_idx, new.debounce_ms) = (2, 15);
        // the first block is written, the second is not answered
        d.sim.as_mut().unwrap().skip = Some(1);
        let err = d.apply_settings(&cx, new).unwrap_err();
        assert!(err.contains("dikembalikan"), "{err}");
        assert_eq!(d.sim.as_ref().unwrap().flash[0], before);
    }

    /// An ATK mouse with a known CID but a MID in no list: the PAW3395 group alone takes it, with `ATK_BASIC` caps.
    /// Polling, debounce and the stage are written; the DPI records and extras never are; buttons and macros refused.
    #[test]
    fn unknown_atk_model_gets_basic_settings() {
        let new_id = (2, 250);
        assert!(unknown_atk(new_id) && !unknown_atk((2, 7)) && !unknown_atk((99, 1)), "only ATK CIDs, only new MIDs");
        assert!(ATK_MICE.iter().all(|m| m.mid != 250 || m.cid != 2));
        let home = CompxBrand::new(&ATK_3395);
        assert_eq!(home.family(), &ATK_FAMILY[..]);
        // a listed model on a new id goes to its sensor's group, so each of them looks too
        assert!([&ATK_3950, &ATK_26K, &ATK_3950U, &ATK_3955].iter().all(|g| CompxBrand::new(g).family() == &ATK_FAMILY[..]));

        let _ = super::super::CONFIG_DIR.set(std::env::temp_dir().join(format!("wisp-compx-{}", std::process::id())));
        let cx = Ctx { shared: std::sync::Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut img = image(Sensor::P3395);
        img.resize(keys::macro_addr(MACRO_SLOTS), 0xFF);
        let mut d = CompxBrand::new(&ATK_3395);
        d.mouse = Some(Box::leak(Box::new(Mouse { cid: 2, mid: 250, name: ATK_BASIC.name, sensor: Sensor::P3395, no_zero_debounce: true })));
        d.unknown = true;
        d.sim = Some(Sim { flash: vec![img; 4], profile: 0, id: new_id, connection: 5, log: vec![], skip: None, lost: None, far: 0, led: 0, deaf: vec![] });
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        assert!(std::ptr::eq(d.caps(), &ATK_BASIC) && !d.model_known());
        assert!(!ATK_BASIC.buttons && !ATK_BASIC.macros && ATK_BASIC.extras.is_empty() && !ATK_BASIC.debounce_opts.contains(&0));
        assert!(ATK_BASIC.onboard.lighting.is_none() && ATK_BASIC.onboard.profiles == 0);

        let st = cx.state();
        let mut s = st.settings.clone().unwrap();
        let dpi_before = s.dpi;
        let (rate, deb) = (if s.rate_idx == 2 { 3 } else { 2 }, if s.debounce_ms == 2 { 4 } else { 2 });
        s.rate_idx = rate;
        s.debounce_ms = deb;
        s.dpi[0] = if s.dpi[0] == 800 { 1600 } else { 800 }; // asked, but never written
        if let Some(k) = s.extras.keys().next().cloned() {
            s.extras.insert(k, 1);
        }
        d.apply_settings(&cx, s).unwrap();
        let w = written(&mut d);
        assert!(!w.is_empty() && w.iter().all(|&a| a == A_RATE || a == A_DEBOUNCE), "only polling / debounce: {w:?}");
        let after = cx.state().settings.unwrap();
        assert_eq!((after.rate_idx, after.debounce_ms, after.dpi), (rate, deb, dpi_before));

        assert!(d.apply_buttons(&cx, DEFAULT_BUTTONS).unwrap_err().contains("belum dikenal"));
        assert!(d.upload_macro(&cx, &[], &[]).unwrap_err().contains("belum dikenal"));
        assert!(d.set_profile(&cx, 2).is_err());
        assert!(written(&mut d).is_empty());
    }

    /// The whole path on a simulated VXE R1 PRO (CID/MID 2,7) behind an 8K receiver.
    #[test]
    fn simulated_mouse() {
        let (mut d, cx) = sim(&ATK_3395, (2, 7), 5);
        for f in backups("atk-3395-2-7-") {
            let _ = std::fs::remove_file(f);
        }
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.settings.as_ref().unwrap().active_stage), (Some(1), Some(DEFAULT_BUTTONS), 2));
        assert_eq!(st.limits.unwrap().rates_hz, Some(RATES.to_vec()));

        // settings: 4000 Hz
        let mut s = st.settings.unwrap();
        s.rate_idx = 6;
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!((written(&mut d), cx.state().settings.unwrap().rate_idx), (vec![0], 6));
        s.rate_idx = 7;
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!((written(&mut d), d.sim.as_ref().unwrap().flash[0][A_RATE]), (vec![0], 64));
        s.rate_idx = 6;
        d.apply_settings(&cx, s.clone()).unwrap();
        written(&mut d);
        assert!(backups("atk-3395-2-7-").is_empty(), "settings need no copy");

        // light: one block, the original is on disk once
        let l = Light { effect: Some(0), ..st.light.unwrap() };
        d.apply_light(&cx, &l).unwrap();
        assert_eq!((written(&mut d), cx.state().light), (vec![76], Some(l.clone())));
        let copy = backups("atk-3395-2-7-profil1-setting-");
        let text = std::fs::read_to_string(&copy[0]).unwrap();
        let j: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(&j["flash"]["0000"].as_str().unwrap()[2 * 76..2 * 84], "015480D503520154");
        d.apply_light(&cx, &l).unwrap();
        assert!(written(&mut d).is_empty());

        // a macro button needs its macro in the mouse first; slot 12 is the last one
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x70, 11, 1, MACRO_MODE_HOLD];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        let ev = |down| MacroEvent { kind: crate::protocol::MacroKind::Key, code: 4, down, delay: 20 };
        let mac = |n: usize| Some(Macro { name: "Uji".into(), events: [ev(true), ev(false)].repeat(n) });
        let slots = |n| [vec![None; 11], vec![mac(n)]].concat();
        d.upload_macro(&cx, &slots(2), &[]).unwrap();
        let a = keys::macro_addr(11);
        // frames 2 and 3 are all FF, which is what the empty slot already holds
        assert_eq!(written(&mut d), [a, a + 30, a + 40, a + 50]);
        d.upload_macro(&cx, &slots(2), &[11]).unwrap();
        assert!(written(&mut d).is_empty(), "already there");
        assert!(d.upload_macro(&cx, &slots(3), &[11]).unwrap_err().contains("tombol lain"));
        assert!(d.upload_macro(&cx, &[slots(2), vec![mac(2)]].concat(), &[]).is_err(), "13 macros");
        b[4] = [0x10, 1, 6, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(written(&mut d), [108, 0x180, 0x18A, 112]);
        assert_eq!(cx.state().buttons, Some(b));
        // another shortcut on the same button: its record stays, State still follows
        b[4] = [0x10, 1, 0x19, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert!(!written(&mut d).contains(&112));
        assert_eq!(cx.state().buttons, Some(b));
        for i in [0, 6] {
            let mut bad = b;
            bad[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, bad).is_err(), "{i}");
        }
        assert_eq!(backups("atk-3395-2-7-profil1-setting-"), copy);
        assert_eq!(std::fs::read_to_string(&copy[0]).unwrap(), text);
        assert_eq!(backups("atk-3395-2-7-profil1-macro-").len(), 1);

        // only the reply of a write is lost: the read-back shows it landed, and the rest is written too
        for lost in 0..2 {
            for code in [[0x10, 1, 5, 0], b[2]] {
                let mut want = b;
                (want[2], want[5]) = (code, if code == b[2] { b[5] } else { [0, 0, 0, 0] });
                d.sim.as_mut().unwrap().lost = Some(lost);
                d.apply_buttons(&cx, want).unwrap();
                assert_eq!((cx.state().buttons, d.sim.as_ref().unwrap().lost, d.resync), (Some(want), None, None), "{lost}");
            }
        }
        for lost in 0..3 {
            d.sim.as_mut().unwrap().lost = Some(lost);
            d.upload_macro(&cx, &slots(6 + lost), &[]).unwrap();
            assert_eq!((d.sim.as_ref().unwrap().lost, d.resync), (None, None));
            d.upload_macro(&cx, &slots(6 + lost), &[11]).unwrap(); // all of it is there
        }
        // a write that is lost, and then the reply of one that puts the old bytes back
        let old = d.sim.as_ref().unwrap().flash[0].clone();
        for lost in 2..4 {
            (d.sim.as_mut().unwrap().skip, d.sim.as_mut().unwrap().lost) = (Some(2), Some(lost));
            assert!(d.upload_macro(&cx, &slots(20), &[]).is_err());
            assert_eq!(d.sim.as_ref().unwrap().lost, None);
            assert!(d.sim.as_ref().unwrap().flash[0] == old, "{lost}");
            d.resync = None;
        }

        // writes that fail half way are put back: a new shortcut and its record, and a macro
        let old = d.sim.as_ref().unwrap().flash[0].clone();
        let mut half = b;
        half[4] = [0x10, 2, 9, 0];
        half[5] = [RAW_BUTTON, 9, 0xFF, 0];
        d.sim.as_mut().unwrap().skip = Some(2);
        assert!(d.apply_buttons(&cx, half).is_err());
        assert!(d.sim.as_ref().unwrap().flash[0] == old);
        assert_eq!(cx.state().buttons, Some(b));
        d.sim.as_mut().unwrap().skip = Some(2);
        assert!(d.upload_macro(&cx, &slots(20), &[]).is_err());
        assert!(d.sim.as_ref().unwrap().flash[0] == old);
        d.resync = None;
        // ... and so is a record the app cannot name
        let lock = [10, 15, 0, check(&[10, 15])];
        d.sim.as_mut().unwrap().flash[0][100..104].copy_from_slice(&lock);
        d.read_all(&cx);
        let mut half = cx.state().buttons.unwrap();
        assert_eq!(half[1], [RAW_BUTTON, 10, 15, 0]);
        (half[1], half[2]) = ([0, 0, 0, 0], [0, 0, 0, 0]);
        d.sim.as_mut().unwrap().skip = Some(1);
        assert!(d.apply_buttons(&cx, half).is_err());
        assert_eq!(d.sim.as_ref().unwrap().flash[0][100..104], lock);
        d.resync = None;
        written(&mut d);

        // profile 2: everything is read again; switched on the mouse itself, nothing is written on top
        d.set_profile(&cx, 2).unwrap();
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.settings.clone().unwrap().active_stage), (Some(2), Some(DEFAULT_BUTTONS), 1));
        assert!(d.set_profile(&cx, 5).is_err());
        d.sim.as_mut().unwrap().profile = 0;
        assert_eq!(d.apply_settings(&cx, st.settings.unwrap()).unwrap_err(), OTHER_PROFILE);
        assert_eq!(d.apply_buttons(&cx, DEFAULT_BUTTONS).map(|_| cx.state().profile), Ok(Some(1)));
        d.set_profile(&cx, 2).unwrap();
        d.sim.as_mut().unwrap().profile = 0;
        assert_eq!(d.upload_macro(&cx, &slots(5), &[]).unwrap_err(), OTHER_PROFILE);
        written(&mut d);
        // another mouse behind the same receiver: nothing is written
        d.sim.as_mut().unwrap().id = (1, 2);
        assert_eq!(d.upload_macro(&cx, &slots(5), &[]).unwrap_err(), OTHER_MOUSE);
        assert!(written(&mut d).is_empty());
    }

    /// Macros only the official app makes (wheel events), up to the last byte of the slot.
    fn foreign(slot: u8) -> Vec<u8> {
        let mut b = vec![3, b'X', b'Y', b'0' + slot];
        b.resize(31, 0xFF);
        b.push(70);
        for i in 0..70u8 {
            b.extend([if i % 2 == 0 { 0x86 } else { 0x46 }, slot, i, 1, i]);
        }
        b.push(check(&b[31..]));
        b.resize(keys::MACRO_LEN, 0xA0 + slot);
        b
    }

    fn saved_macros(file: &std::path::Path) -> Vec<u8> {
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
        let hex = j["flash"]["0300"].as_str().unwrap();
        (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    /// Every byte of every macro is saved before the first one is replaced, and the copy can be written back as it was.
    #[test]
    fn macros_can_be_put_back() {
        let (mut d, cx) = sim(&ATK_3395, (1, 11), 0);
        let files = || backups("atk-3395-1-11-profil1-macro-");
        files().iter().for_each(|f| std::fs::remove_file(f).unwrap());
        let all: Vec<u8> = (0..12).flat_map(foreign).collect();
        let (from, to) = (keys::macro_addr(0), keys::macro_addr(MACRO_SLOTS));
        d.sim.as_mut().unwrap().flash[0][from..to].copy_from_slice(&all);
        let ev = |down| MacroEvent { kind: crate::protocol::MacroKind::Key, code: 4, down, delay: 20 };
        let mac = |n: usize| [None, Some(Macro { name: "Baru".into(), events: [ev(true), ev(false)].repeat(n) })];
        d.upload_macro(&cx, &mac(35), &[]).unwrap();
        assert_eq!(files().len(), 1);
        assert!(saved_macros(&files()[0]) == all);
        // our own macro edited: no new copy. Changed by another program since: one more, with that macro
        d.upload_macro(&cx, &mac(5), &[]).unwrap();
        assert_eq!(files().len(), 1);
        let at = keys::macro_addr(1);
        d.sim.as_mut().unwrap().flash[0][at..at + keys::MACRO_LEN].copy_from_slice(&foreign(13));
        d.upload_macro(&cx, &mac(10), &[]).unwrap();
        assert_eq!(files().len(), 2);
        assert!(files().iter().any(|f| saved_macros(f)[keys::MACRO_LEN..2 * keys::MACRO_LEN] == foreign(13)));
        // the first copy goes back with frames the whitelist takes, and is what the mouse had
        for slot in 0..MACRO_SLOTS {
            let w = pieces(keys::macro_addr(slot), &[], &all[slot * keys::MACRO_LEN..][..keys::MACRO_LEN]);
            d.write_blocks(w).unwrap();
        }
        assert!(d.read_flash(from, to - from).unwrap() == all);
        // no read crosses a 256-byte page
        let log = &d.sim.as_ref().unwrap().log;
        assert!(log.iter().filter(|f| f[1] == FLASH_READ && f[3] >= 3).all(|f| f[4] as usize + f[5] as usize <= 256));
    }

    /// ATK ZERO EX (1,4) on a 1K cable: no light, five buttons, no 2000 / 4000 Hz.
    #[test]
    fn simulated_mouse_without_extras() {
        let (mut d, cx) = sim(&ATK_3950U, (1, 4), 2);
        let st = cx.state();
        assert_eq!((st.light, st.limits.unwrap().rates_hz), (None, Some(RATES[..4].to_vec())));
        assert!(d.apply_light(&cx, &Light { colors: vec![], effect: Some(0), brightness: None, speed: None }).is_err());
        let mut b = st.buttons.unwrap();
        b[5] = [0, 0, 0, 0];
        assert_eq!(d.apply_buttons(&cx, b).unwrap_err(), "mouse ini tidak punya tombol 6");
        let mut s = st.settings.unwrap();
        s.rate_idx = 5;
        assert_eq!(d.apply_settings(&cx, s.clone()).unwrap_err(), "polling 2000 Hz tidak didukung receiver atau kabel ini");
        assert!(written(&mut d).is_empty());
        // the rate a faster receiver left in the mouse is kept when something else changes
        put_pair(&mut d.sim.as_mut().unwrap().flash[0], A_RATE, 16);
        s.rate_idx = 5;
        s.active_stage = 1;
        d.read_all(&cx);
        d.apply_settings(&cx, s).unwrap();
        assert_eq!(written(&mut d), [0]);
    }

    /// apply_settings' stale guard: pending flags are cleared only once State has been read again.
    #[test]
    fn stale_state() {
        use std::sync::Arc;
        let mut d = CompxBrand::new(&ATK_3395);
        assert!(!d.stale());
        d.status = 0x40; // battery only
        assert!(!d.stale());
        for bit in [0x01u8, 0x02, 0x04, 0x08] {
            d.status = 0x40 | bit;
            assert!(d.stale(), "status bit {bit:#X}");
        }
        d.status = 0;
        d.resync = Some(Instant::now());
        assert!(d.stale());
        // the re-read fails (no device): State untouched, the flags stay pending, the read error is returned
        d.status = 0x41;
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let cx = Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) };
        assert_eq!(d.catch_up(&cx), "baca setting gagal: device belum dibuka");
        assert!(d.resync.is_some() && d.status == 0x41);
        assert!(shared.lock().unwrap().settings.is_none());
        assert!(d.read_for_state(FULL).is_err() && d.status == 0x41);
        assert_eq!(STALE, "Setting di mouse baru berubah; cek lagi lalu terapkan.");
    }

    /// Error texts the window translates (i18n-en.ts PATTERNS), and values the whitelist would refuse.
    #[test]
    fn patch_errors() {
        let g = &ATK_3950U;
        let img = image(g.sensor);
        let mut s = g.parse(&img);
        s.dpi[0] = 10010;
        assert_eq!(
            g.patch(&img, &s, mouse(g)).unwrap_err(),
            "DPI 10010 tidak didukung: sampai 10000 kelipatan 10, sampai 30000 kelipatan 50, di atasnya kelipatan 100"
        );
        assert_eq!(Sensor::P3950.dpi_error(30050), "DPI 30050 tidak didukung: di atas 30000 harus kelipatan 100");
        // debounce list as {:?}: without 0 on mice the hub hides it for
        let g3 = &ATK_3395;
        let img3 = image(g3.sensor);
        let mut d = g3.parse(&img3);
        d.debounce_ms = 3;
        let full = ATK_MICE.iter().find(|m| !m.no_zero_debounce && m.sensor == Sensor::P3395).unwrap();
        assert_eq!(g3.patch(&img3, &d, full).unwrap_err(), "debounce harus salah satu dari [0, 1, 2, 4, 8, 15, 20] ms");
        let nz = ATK_MICE.iter().find(|m| m.no_zero_debounce && m.sensor == Sensor::P3395).unwrap();
        d.debounce_ms = 0;
        assert_eq!(g3.patch(&img3, &d, nz).unwrap_err(), "debounce harus salah satu dari [1, 2, 4, 8, 15, 20] ms");
        // an extra value outside its options
        let mut x = g3.parse(&img3);
        x.extras.insert("motion_sync".into(), 2);
        assert_eq!(g3.patch(&img3, &x, mouse(g3)).unwrap_err(), "nilai 2 tidak valid untuk Motion sync");
        // a sleep code the hub does not offer is kept as read, so the 169 block cannot be written: said clearly
        let mut odd = image(g3.sensor);
        put_pair(&mut odd, A_SLEEP, 0);
        let mut r = g3.parse(&odd);
        assert!(!r.extras.contains_key("sleep"));
        r.extras.insert("ripple".into(), 1);
        assert_eq!(g3.patch(&odd, &r, mouse(g3)).unwrap_err(), "waktu tidur di mouse tidak dikenal: pilih waktu tidur dulu");
        r.extras.insert("sleep".into(), 30);
        assert!(g3.patch(&odd, &r, mouse(g3)).is_ok());
        // a broken stage-count pair: block 0 is not written
        let mut bad = image(g3.sensor);
        bad[A_COUNT + 1] ^= 1;
        let mut b = g3.parse(&bad);
        b.rate_idx = 1;
        assert!(g3.patch(&bad, &b, mouse(g3)).unwrap_err().starts_with("data setting dari mouse tidak valid"));
    }

    /// Replies echo cmd; until the addr/len echo is proven on hardware, only cmd and check are matched.
    #[test]
    fn reply_matching() {
        let f = req_read(180, 10);
        let mut r = frame(FLASH_READ, 170, 10, &[1, 0x54, 6, 0x4F, 0, 0x55, 0, 0x55, 0, 0x55]);
        assert!(answers(&f, &r, false) && !answers(&f, &r, true), "another address");
        r = frame(FLASH_READ, 180, 10, &[0; 10]);
        assert!(answers(&f, &r, true));
        r = frame(FLASH_READ, 180, 2, &[0; 10]);
        assert!(!answers(&f, &r, true), "another length");
        // non-flash replies carry no address
        let mut v = frame(VERSION, 0, 0, &[1, 2]);
        v[3] = 9;
        v[16] = check(&v[..16]);
        assert!(answers(&req_version(), &v, true));
        assert!(!answers(&req_version(), &r, false), "another cmd");
        assert!(!REPLY_ECHOES_ADDR, "set only after a read-only hardware check");
    }

    #[test]
    fn tables() {
        // CID/MID unique, every mouse reachable through its group, no Press Play IDs taken over
        for (i, a) in ATK_MICE.iter().enumerate() {
            assert!(!ATK_MICE[i + 1..].iter().any(|b| (b.cid, b.mid) == (a.cid, a.mid)), "{}", a.name);
        }
        for g in [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U, &ATK_3955] {
            assert!(g.mice.iter().any(|m| m.sensor == g.sensor));
            assert!(g.caps.models.len() > 1 || g.sensor == Sensor::Core26k);
            assert!(!g.caps.verified && g.caps.rates_hz.contains(&8000) && !ATK_BASIC.rates_hz.contains(&8000));
            for r in g.receivers {
                assert!(g.ids.contains(r));
            }
            for pp in [(0x3554, 0xF57D), (0x3554, 0xF5D5), (0x3554, 0xF59A), (0x3554, 0xF53C), (0x3554, 0xFB36), (0x3554, 0xFB35)] {
                assert!(!g.ids.contains(&pp));
            }
        }
        // VXE R1 PRO (CID/MID 2,7): PAW3395 group only
        let r1 = ATK_MICE.iter().find(|m| (m.cid, m.mid) == (2, 7)).unwrap();
        assert_eq!((r1.name, r1.sensor), ("VXE R1 PRO", Sensor::P3395));
        assert!(ATK_3395.mouse(2, 7).is_some() && ATK_3950U.mouse(2, 7).is_none());
        // unknown / table-encoded sensors are not taken (e.g. VXE R1SE, PAW3395SE)
        assert!([&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U].iter().all(|g| g.mouse(2, 29).is_none()));
    }

    #[test]
    fn battery() {
        let mut r = [0u8; LEN];
        r[6] = 73;
        r[7] = 1;
        assert_eq!(Group::parse_battery(&r), Battery { percent: Some(73), charging: true, ..Battery::now() });
        r[6] = 0xFF;
        r[7] = 0;
        assert_eq!(Group::parse_battery(&r), Battery { percent: None, charging: false, ..Battery::now() });
    }

    /// A DPI record that does not decode is KEEP (no 800 stand-in): nothing shown, kept unless a DPI is typed.
    #[test]
    fn unreadable_dpi_is_keep() {
        for g in [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U] {
            let m = mouse(g);
            let mut img = image(g.sensor);
            img[A_DPI + 3] ^= 1; // broken check byte of stage 1
            let s = g.parse(&img);
            assert_eq!((s.dpi[0], s.dpi[1]), (KEEP as u16, 800), "{}", g.caps.id);
            assert!(check_settings(g.caps, g.caps.dpi_max, &for_check(&s, g.caps), &s).is_ok(), "{}", g.caps.id);
            assert!(g.diff(&img, &g.patch(&img, &s, m).unwrap()).is_empty(), "{}: KEEP writes nothing", g.caps.id);
            let mut n = s.clone();
            n.dpi[0] = 1600;
            let runs = g.diff(&img, &g.patch(&img, &n, m).unwrap());
            assert_eq!(runs.len(), 1, "{}", g.caps.id);
            assert!(allowed(&req_write(runs[0].0, &runs[0].1)));
        }
    }

    /// Why a plugged-in id gave no mouse: no collection, no answer, an unknown CID/MID; nothing when another
    /// group of the family takes the mouse that answered.
    #[test]
    fn connect_notes() {
        let known = |(c, m): (u8, u8)| ATK_MICE.iter().any(|x| (x.cid, x.mid) == (c, m));
        assert_eq!(connect_note(0, &[], known).as_deref(), Some(NO_CONFIG));
        assert_eq!(connect_note(2, &[None, None], known).as_deref(), Some(NO_ANSWER));
        let n = connect_note(1, &[Some((2, 29))], known).unwrap();
        assert!(n.contains("CID 2/MID 29") && n.contains("belum didukung"), "{n}");
        // a known ATK mouse of another sensor class: its own group connects it, so no error from this one
        assert_eq!(connect_note(1, &[Some((2, 7))], known), None);
        assert_eq!(connect_note(2, &[None, Some((1, 2))], known), None);
    }

    /// A cable is asked for its CID/MID straight away; a receiver is asked "online" first, and only a receiver that
    /// says "no mouse" (0) stops there.
    #[test]
    fn identify_asks_online_only_of_a_receiver() {
        let (mut d, _cx) = sim(&ATK_3395, (2, 7), 0);
        let cmds = |d: &mut CompxBrand| std::mem::take(&mut d.sim.as_mut().unwrap().log).iter().map(|f| f[1]).collect::<Vec<_>>();
        assert_eq!(d.identify("cable", false), Some((2, 7)));
        assert_eq!(cmds(&mut d), [CIDMID]);
        IDENT.lock().unwrap().clear();
        assert_eq!(d.identify("dongle", true), Some((2, 7)));
        assert_eq!(cmds(&mut d), [ONLINE, CIDMID]);
        assert!(!d.online(QUICK) || !d.dongle, "a cable-open mouse needs no online answer");
    }

    /// Silence keeps the sleep hint; a reply that is no answer, or a send error, is shown instead of blamed on sleep.
    #[test]
    fn no_answer_note_tells_silence_from_a_reply() {
        assert_eq!(no_answer_note(&[]), NO_ANSWER);
        assert_eq!(no_answer_note(&["online=0".into(), "CID/MID: tanpa balasan".into()]), NO_ANSWER);
        let n = no_answer_note(&["CID/MID: bukan jawaban: 09 10 00".into()]);
        assert!(n.contains("balasan modelnya tidak dikenali") && n.contains("09 10 00") && !n.contains("tidur"), "{n}");
        let n = no_answer_note(&["CID/MID: checksum beda: 08 10".into()]);
        assert!(n.contains("checksum beda"), "{n}");
        // refused by Windows: the mouse never replied, so its reply is not blamed (the text a user saw in 1.0.6)
        let n = no_answer_note(&["online: kirim gagal: menulis ke device gagal (kode 1), CID/MID: kirim gagal: menulis ke device gagal (kode 1)".into()]);
        assert!(n.starts_with(SEND_REFUSED) && n.contains("kode 1") && !n.contains("balasan"), "{n}");
        let n = no_answer_note(&["CID/MID: kirim gagal: x".into(), "CID/MID: bukan jawaban: 09".into()]);
        assert!(n.contains("balasan modelnya tidak dikenali"), "{n}");
    }

    /// The collections of a real ATK A9 Plus NK and its receiver, and what it answered (OpenMouse
    /// captures/atk-a9-plus-nk/wired-1.30.json and receiver-1.30.json @f9aa90b). Lengths: payload + the report id.
    #[test]
    fn a9_plus_frames_go_to_the_collection_with_report_8() {
        let col = |page, usage, in_len, out_len, feature_len| hid::Collection { page, usage, in_len, out_len, feature_len };
        let at = |n: &str, c| (n.to_string(), c);
        let real = vec![at("consumer", col(0x0C, 1, 3, 0, 0)), at("r13", col(0xFF02, 2, 20, 20, 0)), at("r08", col(0xFF02, 2, 17, 17, 0)), at("ff04", col(0xFF04, 2, 0, 0, 65))];
        let g = &ATK_3395;
        assert_eq!(config_channels(real.clone(), g.usage_page, g.usage), ["r08"]);
        // no FF04: not one of the hub's devices (3554 ids are shared with other brands); BITMOUSE's FF05 is not ours
        assert!(config_channels(real[..3].to_vec(), g.usage_page, g.usage).is_empty());
        assert!(config_channels(vec![at("bit", col(0xFF05, 1, 64, 64, 0))], g.usage_page, g.usage).is_empty());
        // a device with the report on FF04 itself is taken as before
        assert_eq!(config_channels(vec![at("own", col(0xFF04, 2, 17, 17, 0))], g.usage_page, g.usage), ["own"]);

        let hex = |s: &str| -> [u8; LEN] { s.split(' ').map(|b| u8::from_str_radix(b, 16).unwrap()).collect::<Vec<_>>().try_into().unwrap() };
        let (ask, reply) = (hex("08 10 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3d"), hex("08 10 00 00 00 02 02 53 00 00 00 00 00 00 00 00 e6"));
        assert_eq!(req_cidmid(), ask);
        assert!(answers(&ask, &reply, true));
        assert_eq!(g.mouse(reply[6], reply[7]).unwrap().name, "ATK A9 Plus NK");
        for (f, r) in [
            ("08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49", "08 04 00 00 00 02 64 00 10 9a 00 00 00 00 00 00 39"),
            ("08 08 00 00 00 06 00 00 00 00 00 00 00 00 00 00 3f", "08 08 00 00 00 06 01 54 01 54 00 55 00 00 00 00 40"),
            ("08 08 00 00 a9 0a 00 00 00 00 00 00 00 00 00 00 92", "08 08 00 00 a9 0a 02 53 00 55 0c 49 00 55 00 55 e9"),
        ] {
            let (f, r) = (hex(f), hex(r));
            assert!(allowed(&f) && answers(&f, &r, true));
        }
    }

    /// PAW3955 Master (ATK A9 Air + and the other "+" models): the DPI rows are at 0x1B00, 6 bytes each. The codec is the
    /// one of ATK HUB 3.2.37 and OpenMouse; 800 DPI is OpenMouse's worked example.
    #[test]
    fn paw3955_row_codec_and_whitelist() {
        assert_eq!(row_3955(800), [0x1F, 0x03, 0x1F, 0x03, 0x00, 0x11], "OpenMouse atk/protocol.test.ts");
        assert_eq!(row_3955(40000), [0x1F, 0x4E, 0x1F, 0x4E, 0x11, check(&[0x1F, 0x4E, 0x1F, 0x4E, 0x11])], "halved from 40000 up");
        for dpi in [1, 50, 805, 39999, 40000, 50000] {
            assert_eq!(read_row_3955(&row_3955(dpi)), Row::Ok(dpi));
        }
        // the hub only warns about a wrong check, and X and Y can differ: X is shown
        let mut asym = row_3955(800);
        asym[2] = 0x3F;
        asym[5] = check(&asym[..5]);
        assert_eq!((read_row_3955(&asym), decode_row_3955(&asym)), (Row::Differ(800, 832), Some(800)));
        let mut bad = row_3955(800);
        bad[5] ^= 1;
        assert_eq!((read_row_3955(&bad), decode_row_3955(&bad)), (Row::BadCheck(800), Some(800)));
        // nothing there, or no DPI of this sensor
        for r in [[0u8; 6], [0xFF; 6]] {
            assert_eq!((read_row_3955(&r), decode_row_3955(&r)), (Row::Empty, None));
        }
        let mut far = [0xFF, 0xFF, 0xFF, 0xFF, 0x11, 0];
        far[5] = check(&far[..5]);
        assert_eq!((read_row_3955(&far), decode_row_3955(&far)), (Row::Range(131072), None));

        // the whitelist takes one clean row of the 8, and nothing else around it
        assert!(allowed(&req_write(A_DPI3955, &row_3955(800))));
        assert!(allowed(&req_write(A_DPI3955 + 7 * ROW3955, &row_3955(50000))));
        assert!(!allowed(&req_write(A_DPI3955 + 3, &row_3955(800))), "not on a row");
        assert!(!allowed(&req_write(A_DPI3955 + 8 * ROW3955, &row_3955(800))), "past the 8th row");
        assert!(!allowed(&req_write(A_DPI3955, &asym)) && !allowed(&req_write(A_DPI3955, &bad)) && !allowed(&req_write(A_DPI3955, &far)));
        let mut flags = row_3955(800);
        flags[4] = 0x11;
        flags[5] = check(&flags[..5]);
        assert!(!allowed(&req_write(A_DPI3955, &flags)), "1600 is not stored halved");
        assert!(!allowed(&req_write(A_DPI3955, &row_3955(800)[..4])));
        assert!(allowed(&req_read(A_DPI3955, 6)) && allowed(&req_read(A_DPI3955 + 42, 6)));
    }

    /// The commands and records only this sensor has: exact hub frames, valid values only.
    #[test]
    fn paw3955_own_settings_whitelist() {
        assert_eq!(hex(&write_frame(V_FAR, &[1, 0x54])), "08 16 00 00 00 0A 01 00 00 00 00 00 00 00 00 00 2C");
        assert_eq!(hex(&write_frame(V_LED, &[2, 0x53])), "08 14 00 00 00 0A 02 00 00 00 00 00 00 00 00 00 2D");
        for cmd in [RX_VERSION, FAR_GET, LED_GET] {
            assert!(allowed(&frame(cmd, 0, 0, &[])) && !allowed(&frame(cmd, 0, 1, &[1])) && !allowed(&frame(cmd, 1, 0, &[])));
        }
        for (cmd, max) in [(FAR_SET, 1), (LED_SET, 3)] {
            for v in 0..=255u8 {
                assert_eq!(allowed(&frame(cmd, 0, 10, &[v])), v <= max, "{cmd:02X} {v}");
            }
            assert!(!allowed(&frame(cmd, 0, 1, &[1])) && !allowed(&frame(cmd, 0, 10, &[1, 1])) && !allowed(&frame(cmd, 5, 10, &[1])));
        }
        let rec = |a: u8, b: u8| [a, check(&[a]), b, check(&[b])];
        for (a, good, bad) in [
            (A_ANGLE, &[(0, 0), (30, 1), (226, 1)][..], &[(31, 1), (225, 1), (5, 2)][..]),
            (A_DYNAMIC, &[(0, 0), (1, 2), (0, 3)][..], &[(2, 0), (1, 4)][..]),
            (A_CENTER, &[(0, 0), (1, 100), (1, 200)][..], &[(1, 201), (2, 0)][..]),
        ] {
            assert!(allowed(&req_read(a, 4)));
            for &(x, y) in good {
                assert!(allowed(&req_write(a, &rec(x, y))), "{a} {x} {y}");
            }
            for &(x, y) in bad {
                assert!(!allowed(&req_write(a, &rec(x, y))), "{a} {x} {y}");
            }
            assert!(!allowed(&req_write(a, &[0, 0, 0, 0x55])) && !allowed(&req_write(a, &[0, 0x55])));
        }
        // the points of the custom curve and the other centre record are never written
        assert!(!allowed(&req_write(6964, &[0, 100, 0, check(&[100])])) && !allowed(&req_write(6992, &[0, 0x55, 0, 0, 0x55])));
    }

    /// What each PAW3955 Master offers: the hub's table and conditions.
    #[test]
    fn paw3955_caps_per_model() {
        let of = |c, m, led| caps_3955(ATK_3955.mouse(c, m).unwrap(), led);
        let keys = |c: &Caps| c.extras.iter().map(|x| x.key).collect::<Vec<_>>();
        assert_eq!(ATK_MICE.iter().filter(|m| m.sensor == Sensor::P3955).count(), 40);
        for id in [(1, 40), (1, 54)] {
            let c = of(id.0, id.1, true);
            assert_eq!(ATK_3955.mouse(id.0, id.1).unwrap().name, "ATK A9 Air +");
            assert_eq!((c.id, c.dpi_min, c.dpi_max, c.max_stages, c.verified), ("atk-3955", 1, 50000, 8, false));
            assert!(c.onboard.stages_editable && !c.onboard.dpi_readonly && c.buttons && c.macros && c.debounce_opts.contains(&0));
            assert_eq!((c.onboard.remappable, c.onboard.profiles, c.onboard.lighting.is_none()), (&[1usize, 2, 3, 4, 5][..], 4, true));
            assert_eq!(keys(c), ["lod", "motion_sync", "angle_snap", "ripple", "sensor_mode", "sleep", FAR, LED, ANGLE, CENTER, DYNAMIC, BHOP]);
            assert_eq!(c.extras[4].options.len(), 3);
            assert!(std::ptr::eq(c, of(id.0, id.1, true)), "made once");
        }
        assert!(!keys(of(1, 54, false)).contains(&LED), "cable, or a receiver without that light");
        // no bottom button but a DPI light; the other centre record; CID 2 has no MAX, angle or bhop
        let c = of(1, 46, false);
        assert_eq!((c.onboard.remappable.len(), c.onboard.lighting.is_some()), (4, true));
        assert!(!keys(of(1, 80, false)).contains(&CENTER));
        let nb = of(2, 129, false);
        assert!(!keys(nb).contains(&ANGLE) && !keys(nb).contains(&BHOP) && keys(nb).contains(&CENTER));
        assert_eq!(nb.extras.iter().find(|x| x.key == "sensor_mode").unwrap().options.len(), 2);
        assert_eq!(keys(of(2, 134, false)), ["lod", "motion_sync", "angle_snap", "ripple", "sensor_mode", "sleep", FAR]);
        // the lights are on listed receivers
        assert!(LED_RECEIVERS.iter().all(|r| ATK_RECEIVERS.contains(r)) && LED_RECEIVERS.contains(&(0x373B, 0x1278)));
        assert!(NAMES_P3955.iter().all(|n| ATK_MICE.iter().any(|m| m.name == *n && m.sensor == Sensor::P3955)));
    }

    /// The report from a real ATK A9 Air + behind a 373B:1278 receiver: battery, polling 1000, debounce 1, motion sync on,
    /// sleep code 6, sensor mode 0, ONE stage whose old record says 1800. Its row was refused; every reason for that now
    /// still leaves the mouse known, with the stage shown when it holds a DPI.
    #[test]
    fn paw3955_a9_air_plus_from_the_report() {
        let odd = |f: fn(&mut [u8; 6])| {
            let mut r = row_3955(1800);
            f(&mut r);
            r
        };
        let cases = [
            (row_3955(1800), 1800),
            (row_3955(1805), 1805),
            (odd(|r| r[5] ^= 0x10), 1800),
            (odd(|r| { r[2] += 1; r[5] = check(&r[..5]) }), 1800),
            ([0xFF; 6], KEEP as u16),
            ([0; 6], KEEP as u16),
        ];
        for (row, shown) in cases {
            let (mut d, cx) = sim(&ATK_3955, (1, 54), 3);
            (d.dongle, d.led) = (true, true);
            for flash in &mut d.sim.as_mut().unwrap().flash {
                put_pair(flash, A_COUNT, 1);
                put_pair(flash, A_STAGE, 0);
                put_pair(flash, A_DEBOUNCE, 1);
                for n in 0..SLOTS {
                    flash[A_DPI + 4 * n..][..4].copy_from_slice(&Sensor::P3395.encode_dpi(if n == 0 { 1800 } else { 3200 }));
                }
                flash[A_DPI3955..][..6].copy_from_slice(&row);
            }
            d.read_all(&cx);
            let st = cx.state();
            let s = st.settings.clone().unwrap();
            assert!(d.model_known() && d.caps().id == "atk-3955");
            assert_eq!((s.dpi_count, s.active_stage, s.dpi[0], s.rate_idx, s.debounce_ms), (1, 1, shown, 4, 1), "{row:02X?}");
            assert_eq!((s.extras["motion_sync"], s.extras["sleep"], s.extras["sensor_mode"], s.extras[FAR], s.extras[LED]), (1, 6, 0, 0, 0));
            let fw = st.firmware.unwrap();
            assert_eq!((fw.model.as_str(), fw.mouse.as_str(), fw.receiver.as_str()), ("ATK A9 Air +", "0520", "0501"));
            assert_eq!(st.limits.unwrap().rates_hz.unwrap().last(), Some(&8000));
            // another setting changes: the odd row is not touched
            written(&mut d);
            let mut n = s.clone();
            n.debounce_ms = 0;
            d.apply_settings(&cx, n).unwrap();
            assert_eq!(written(&mut d), [A_DEBOUNCE]);
            assert_eq!(d.sim.as_ref().unwrap().flash[0][A_DPI3955..][..6], row);
            // picking a DPI writes one clean row
            let mut n = cx.state().settings.unwrap();
            n.dpi[0] = 2001;
            d.apply_settings(&cx, n).unwrap();
            assert_eq!(written(&mut d), [A_DPI3955]);
            assert_eq!(d.sim.as_ref().unwrap().flash[0][A_DPI3955..][..6], row_3955(2001));
            assert_eq!(cx.state().settings.unwrap().dpi[0], 2001);
        }
    }

    /// Every own setting goes out in its own write and comes back; stages can be added; nothing refused is written.
    #[test]
    fn paw3955_settings_round_trip() {
        let (mut d, cx) = sim(&ATK_3955, (1, 54), 3);
        (d.dongle, d.led) = (true, true);
        d.read_all(&cx);
        written(&mut d);
        let set = |d: &mut CompxBrand, k: &str, v: u16| {
            let mut n = cx.state().settings.unwrap();
            n.extras.insert(k.into(), v);
            let r = d.apply_settings(&cx, n);
            r.map(|_| (cx.state().settings.unwrap().extras[k], written(d)))
        };
        for (k, v, at) in [
            ("sensor_mode", 2, &[A_SENSOR_BLOCK][..]),
            ("sleep", 30, &[A_DEBOUNCE, A_SENSOR_BLOCK][..]),
            ("lod", 11, &[A_LOD][..]),
            (ANGLE, -30i16 as u16, &[A_ANGLE][..]),
            (ANGLE, 0, &[A_ANGLE][..]),
            (CENTER, -100i16 as u16, &[A_CENTER][..]),
            (CENTER, 40, &[A_CENTER][..]),
            (DYNAMIC, 3, &[A_DYNAMIC][..]),
            (DYNAMIC, 0, &[A_DYNAMIC][..]),
            (BHOP, 250, &[A_RATE][..]),
            // no flash write: a command of its own
            (FAR, 1, &[][..]),
            (LED, 3, &[][..]),
        ] {
            assert_eq!(set(&mut d, k, v).unwrap(), (v, at.to_vec()), "{k} {v}");
        }
        let sim = d.sim.as_ref().unwrap();
        assert_eq!((sim.far, sim.led), (1, 3));
        let f = &sim.flash[0];
        assert_eq!(f[A_SENSOR_BLOCK..][..6], [1, 0x54, 30, check(&[30]), 2, 0x53]);
        assert_eq!((f[A_BHOP], f[A_CENTER + 2], f[A_DYNAMIC + 2]), (25, 40, 2), "off keeps the curve");
        for (k, v) in [(ANGLE, 31), (CENTER, 101), (DYNAMIC, 4), (BHOP, 110), (FAR, 2), (LED, 4), ("sensor_mode", 3)] {
            assert!(set(&mut d, k, v).is_err() && written(&mut d).is_empty(), "{k} {v}");
        }
        // a fifth stage, picked, then only two
        let mut n = cx.state().settings.unwrap();
        (n.dpi_count, n.active_stage, n.dpi[4]) = (5, 5, 50000);
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(written(&mut d), [A_RATE, A_DPI3955 + 4 * ROW3955]);
        let mut n = cx.state().settings.unwrap();
        assert_eq!((n.dpi_count, n.active_stage, n.dpi[4]), (5, 5, 50000));
        (n.dpi_count, n.active_stage) = (2, 3);
        assert!(d.apply_settings(&cx, n.clone()).is_err() && written(&mut d).is_empty(), "stage 3 of 2");
        n.active_stage = 1;
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(cx.state().settings.unwrap().dpi_count, 2);
        // the light of a receiver is not there over the cable: a preset that holds it still applies
        d.led = false;
        d.read_all(&cx);
        written(&mut d);
        let mut n = cx.state().settings.unwrap();
        assert!(!n.extras.contains_key(LED));
        n.extras.insert(LED.into(), 1);
        n.debounce_ms = 2;
        d.apply_settings(&cx, n).unwrap();
        assert_eq!((written(&mut d), d.sim.as_ref().unwrap().led), (vec![A_DEBOUNCE], 3));
    }

    /// Rows or settings that are not answered, or hold no valid value, cost only themselves.
    #[test]
    fn paw3955_missing_parts() {
        let (mut d, cx) = sim(&ATK_3955, (1, 40), 3);
        let s = d.sim.as_mut().unwrap();
        s.deaf = vec![(FLASH_READ, A_DPI3955 + ROW3955), (FAR_GET, 0)];
        s.flash[0][A_CENTER..][..4].fill(0xFF);
        d.read_all(&cx);
        written(&mut d);
        let set = cx.state().settings.unwrap();
        assert_eq!(set.dpi[..4], [400, KEEP as u16, 1600, 3200]);
        assert!(!set.extras.contains_key(FAR) && !set.extras.contains_key(CENTER) && set.extras.contains_key(ANGLE));
        let mut n = set.clone();
        n.dpi[2] = 1700;
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(written(&mut d), [A_DPI3955 + 2 * ROW3955]);
        for (k, v) in [(FAR, 1), (CENTER, 5)] {
            let mut n = cx.state().settings.unwrap();
            n.extras.insert(k.into(), v);
            assert!(d.apply_settings(&cx, n).unwrap_err().contains("tidak terbaca") && written(&mut d).is_empty(), "{k}");
        }
        // no rows at all: no DPI shown, and none can be written
        d.sim.as_mut().unwrap().deaf = (0..SLOTS).map(|n| (FLASH_READ, A_DPI3955 + ROW3955 * n)).collect();
        d.read_all(&cx);
        assert_eq!(d.sim.as_ref().unwrap().log.iter().filter(|f| f[1] == FLASH_READ && f[3] == 0x1B).count(), 2 + 2, "two rows asked, then the curve and the centre point");
        written(&mut d);
        let mut n = cx.state().settings.unwrap();
        assert_eq!(n.dpi, [KEEP as u16; SLOTS]);
        n.dpi[0] = 800;
        assert_eq!(d.apply_settings(&cx, n).unwrap_err(), "DPI mouse ini belum terbaca");
        assert!(written(&mut d).is_empty());
    }

    /// "Bacaan driver": reads only, a verdict per row, and never the unique number of the mouse.
    #[test]
    fn paw3955_report() {
        let (mut d, cx) = sim(&ATK_3955, (1, 54), 3);
        (d.dongle, d.led) = (true, true);
        d.read_all(&cx);
        let s = d.sim.as_mut().unwrap();
        s.log.clear();
        s.far = 1;
        s.flash[0][A_DPI3955 + 5] ^= 1;
        s.flash[0][A_DPI3955 + ROW3955..][..ROW3955].fill(0xFF);
        s.deaf = vec![(FLASH_READ, A_DPI3955 + 2 * ROW3955)];
        let t = d.report(&cx);
        for line in [
            "ATK A9 Air +",
            "Balasan baterai mentah (0 detik lalu): ",
            "mungkin mV (belum terbukti)",
            "CID/MID: 01 36",
            "Koneksi (CID, MID, jenis): 01 36 03",
            "Firmware mouse (versi, versi, fitur): 05 20 00",
            "Firmware receiver: 05 01",
            "Mode jarak jauh: 01",
            "Mode lampu receiver: 00",
            "stage 2: FF FF FF FF FF FF = kosong",
            "stage 3: mouse tidak menjawab",
            "3200 DPI, ok",
        ] {
            assert!(t.contains(line), "{line}\n{t}");
        }
        assert!(t.contains("stage 1: 8F 01 8F 01 00") && t.contains("400 DPI, cek salah"), "{t}");
        let log = &d.sim.as_ref().unwrap().log;
        assert!(log.iter().all(|f| [ONLINE, CIDMID, CONNECTION, VERSION, RX_VERSION, PROFILE_READ, FAR_GET, LED_GET, FLASH_READ].contains(&f[1])));
        assert!(log.iter().all(|f| f[1] != FLASH_READ || f[3] == 0 || f[3] == 0x1B), "no macros");
        assert!(CompxBrand::new(&ATK_3955).diagnose(&cx).is_none(), "nothing open");
    }

    /// Cable flag: only a cable id that did not answer as another mouse charges this one.
    #[test]
    fn cable_of_this_mouse_only() {
        let (cable, rx) = ((0x3554, 0xF503), (0x3554, 0xF502));
        let recv: &[(u16, u16)] = &[rx];
        let me = (1, 2);
        assert!(!on_cable(&[rx], recv, &[], me), "dongle only");
        assert!(on_cable(&[cable, rx], recv, &[], me), "a cable no path was asked on");
        assert!(on_cable(&[cable, rx], recv, &[(cable, Some(me))], me));
        assert!(on_cable(&[cable, rx], recv, &[(cable, None)], me), "asleep on the cable still charges");
        assert!(!on_cable(&[cable, rx], recv, &[(cable, Some((1, 3)))], me), "another mouse on the cable");
    }

    /// An unanswered block write marks State stale (the next apply reads first, pump re-reads).
    #[test]
    fn failed_write_marks_state_stale() {
        let mut d = CompxBrand::new(&ATK_3395);
        assert!(!d.stale());
        let r = d.write_blocks(vec![(A_LOD, vec![2, check(&[2])])]);
        assert!(r.is_err_and(|e| e.starts_with("tulis setting gagal")));
        assert!(d.resync.is_some() && d.stale());
        assert!(d.write_blocks(Vec::new()).is_ok());
    }
}
