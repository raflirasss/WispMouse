//! SteelSeries mice (VID 1038). One driver, one `Model` per protocol group.
//!
//! Every frame comes from the official SteelSeries GG 125.0.0 installer, read statically (never installed or run):
//! the engine's per-device definitions (`apps/engine/deviceSpecifications/*.edevice`, Lisp with byte-exact HID structs)
//! and the GG window code (`resources/app.asar`) for the Hz / DPI tables. rivalcfg agrees where it covers the same
//! mouse. Details and sources: docs/steelseries-protocol.md.
//!
//! - `Proto::Prime` (Prime, Prime+, Prime Rainbow Six, Prime Neo Noir; cable only): DPI 0xE1 / 0x61, polling 0xDD /
//!   0x5D, buttons 0xDB / 0x5B, wheel light brightness 0xDF / 0x5F; Prime+ also lift-off 0xE3 / 0x63 and 0xEB / 0x6B and
//!   the brightness of its screen 0xE7 / 0x67 (read / write).
//! - `Proto::Gen2` (Aerox 3 Wireless Gen 2, cable 1892 / dongle 1890): DPI + lift-off 0xAD, polling 0xAB, battery 0x92,
//!   buttons 0xAA, light 0xA3, power 0xA8, scroll jump 0x96, sensor 0x97; each write is the read without bit 7
//!   (| 0x40 through the dongle).
//! - `Proto::Battery` (Aerox 3/5/9 Wireless, Prime Wireless, Prime Mini Wireless): battery 0x92 only. GG has no read
//!   for their DPI or polling, so Wispmouse only shows them and their battery.
//! - `Proto::Detect`: every other SteelSeries mouse in GG. Shown as connected; nothing is sent.
//!
//! Report ID 0 on the vendor collection (usage page 0xFFC0, usage 1), 64-byte output reports zero-padded as GG's
//! `(chunk HIDIO 65 ...)`. Never sent: save_to_flash (0x11 / 0x59), firmware update, pairing, bootloader,
//! macros, light colours (no read exists), wireless stability (radio), factory reset. Without save_to_flash a change
//! lives until the mouse powers off, like GG's live deploy.
//!
//! Buttons are one table: it is read whole, the changed records are replaced and it is written back. A `Group` is one
//! command that holds one or more small settings (`Caps.extras`): read, patched, written, read back. What the mouse
//! held is saved to `mouse-backup` before the first of these writes and put back when a read-back differs. A value
//! outside GG's own list is left out of `Settings.extras` (the window shows "?") and its group is not written.
//!
//! DPI-button events come on GG's sync interface (0xFFC1), which we do not open, so State can be stale. A one-field
//! change (tray stage / polling, battery saver) starts from `fresh_settings`, a read of the mouse right before it;
//! every apply reads the mouse again and writes only the fields where the (full) request differs from that read; and
//! the settings are read again every REFRESH_EVERY (Gen 2: `refresh_model`; Prime, no battery: its battery tick).

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, ButtonAction, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, CONFIG_DIR, RAW_BUTTON, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Button, Firmware, Settings, DEFAULT_BUTTONS};

const VID: u16 = 0x1038;
const USAGE_PAGE: u16 = 0xFFC0;
const USAGE: u16 = 0x0001;
/// GG's "sync interface": the mouse reports here on its own (DPI button, battery). Only listened to, nothing is sent.
const SYNC_PAGE: u16 = 0xFFC1;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";
/// Dongle writes carry this "device identifier mask" (GG `(write-op op)` = op | 0x40 on every dongle file).
const DONGLE_MASK: u8 = 0x40;
const REPLY_WAIT: Duration = Duration::from_millis(600);
/// DPI-button changes arrive on GG's sync interface (0xFFC1), which we do not open, so the settings are read again
/// (the same proven read frames) at most this often: on the battery tick (Gen 2) or its no-battery stand-in (Prime).
const REFRESH_EVERY: Duration = Duration::from_secs(30);

// Prime (prime_base.edevice)
const P_READ_DPI: u8 = 0xE1;
const P_READ_RATE: u8 = 0xDD;
/// `save_to_flash` (prime_base): `00 59 00`, no reply; prime / prime_plus / prime_neo_noir wait 200 ms after a deploy.
const P_SAVE: [u8; 2] = [0x59, 0x00];
/// `save_to_flash` (aerox_3_wireless_gen2_shared): `00 11 00` ("0 = All profiles"), reply `00 11 err`; waits 100 ms.
/// Sent without the dongle bit, which is also how the dongle saves its own profile (`start_dongle_pairing`): so only on
/// the cable.
const G_SAVE: [u8; 2] = [0x11, 0x00];
const P_DPI: u8 = 0x61;
const P_RATE: u8 = 0x5D;
/// Prime DPI is stored in 50-DPI units, 1..=0x168 (GG frontend `resolution_scale_factor=50, max_resolution=360`).
const P_UNIT: u16 = 50;
const P_MAX: u16 = 0x168;

// Aerox 3 Wireless Gen 2 (aerox_3_wireless_gen2_shared.edevice)
const G_READ_DPI: u8 = 0xAD;
const G_READ_RATE: u8 = 0xAB;
const G_DPI: u8 = 0x2D;
const G_RATE: u8 = 0x2B;
const G_STAGE_LEN: usize = 5; // x u16, y u16, lift-off byte

/// Lift-off byte of a Gen 2 stage: 0 = low (1 mm), 1 = high (2 mm) (GG `lift_off_distance_in_mm: 0===x?1:2`).
const G_LOD_MAX: u8 = 1;
/// `read_wireless_stability`: read only (see `check_4000`).
const G_READ_STABILITY: u8 = 0x95;

// button tables: `key_mapping` = function byte + 4 key codes, the same in both definitions
const G_READ_BUTTONS: u8 = 0xAA;
const G_BUTTONS: u8 = 0x2A;
const G_RECORDS: usize = 8; // buttons 1..6, wheel up, wheel down
const P_READ_BUTTONS: u8 = 0xDB;
const P_BUTTONS: u8 = 0x5B;
const P_RECORDS: usize = 6; // buttons 1..5 and the DPI button under the mouse
const REC: usize = 5;

const F_OFF: u8 = 0x00;
const F_DPI: u8 = 0x30;
const F_WHEEL_UP: u8 = 0x31;
const F_WHEEL_DOWN: u8 = 0x32;
const F_KEYS: u8 = 0x51;
const F_MEDIA: u8 = 0x61;
/// The Prime's DPI button is "always written with CPI function" (GG `write_button_mappings`).
const P_DPI_RECORD: [u8; REC] = [F_DPI, 0, 0, 0, 0];

const BATTERY: u8 = 0x92;
/// Tunneled read the dongle could not get from the mouse (GG `readback_error_code`).
const NOT_REACHED: u8 = 0x40;

/// What the mouse speaks (decides every frame we may send).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Proto {
    Prime,
    Gen2,
    Battery,
    Detect,
}

/// One command of the mouse that holds one or more small settings (`Caps.extras`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Group {
    // Aerox 3 Wireless Gen 2
    /// `lighting_settings`: brightness, idle brightness, smart mode, reserved 0, dim timer u32 ms.
    Light,
    /// `high_efficiency_mode`: on, polling code, sleep timer u32 ms, automatic, battery level.
    Power,
    /// `scroll_jump`: on, time u16 ms.
    Scroll,
    /// `angle_snapping`: level.
    Snap,
    /// `mouse_rotation`: on, angle f32 degrees.
    Rotation,
    /// `acceleration`: on, 10 x [speed u16, multiplier * 100 u16].
    Accel,
    // Prime family
    /// `led_brightness`: u16 0..=256.
    WheelLight,
    // Prime+
    LiftOn,
    Lift,
    Oled,
}

/// One SteelSeries USB product: PID, dongle (true) or the mouse itself / its cable, name.
pub type Id = (u16, bool, &'static str);

pub struct Model {
    pub caps: &'static Caps,
    pub proto: Proto,
    pub ids: &'static [Id],
    /// GG `time-between-commands` (ms) for this model.
    gap_ms: u64,
    /// Commands behind `caps.extras` (the Gen 2's "lod" is in its DPI table instead).
    groups: &'static [Group],
}

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    settings: bool,
    dpi: (u16, u16, u16),
    rates_hz: &'static [u16],
    battery: bool,
    max_stages: u8,
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras: &[],
        reset: false,
        onboard: super::NO_ONBOARD,
        official_app: Some("SteelSeries GG"),
        official_msg: "App resmi mouse sedang terbuka",
        // GG's engine owns the mouse's HID interface; while it runs we stay off
        official_exe: Some("SteelSeriesEngine.exe"),
        usb_ids,
    }
}

const PRIME_IDS: &[Id] =
    &[(0x182E, false, "Prime"), (0x182A, false, "Prime Rainbow Six"), (0x1856, false, "Prime Neo Noir")];
const PRIME_PLUS_IDS: &[Id] = &[(0x182C, false, "Prime+")];
const GEN2_IDS: &[Id] = &[(0x1892, false, "Aerox 3 Wireless Gen 2"), (0x1890, true, "Aerox 3 Wireless Gen 2")];
const BATTERY_IDS: &[Id] = &[
    (0x183A, false, "Aerox 3 Wireless"),
    (0x1838, true, "Aerox 3 Wireless"),
    (0x187A, false, "Aerox 3 Wireless Dragon Lore"),
    (0x1878, true, "Aerox 3 Wireless Dragon Lore"),
    (0x1854, false, "Aerox 5 Wireless"),
    (0x1852, true, "Aerox 5 Wireless"),
    (0x185E, false, "Aerox 5 Wireless Destiny 2"),
    (0x185C, true, "Aerox 5 Wireless Destiny 2"),
    (0x1862, false, "Aerox 5 Wireless Diablo IV"),
    (0x1860, true, "Aerox 5 Wireless Diablo IV"),
    (0x185A, false, "Aerox 9 Wireless"),
    (0x1858, true, "Aerox 9 Wireless"),
    (0x1876, false, "Aerox 9 Wireless WOW"),
    (0x1874, true, "Aerox 9 Wireless WOW"),
    (0x1842, false, "Prime Wireless"),
    (0x1840, true, "Prime Wireless"),
    (0x184A, false, "Prime Mini Wireless"),
    (0x1848, true, "Prime Mini Wireless"),
];
/// Every other mouse GG knows (deviceSpecifications), bootloader and Bluetooth ids left out.
const DETECT_IDS: &[Id] = &[
    (0x0472, false, "Rival 150"),
    (0x0475, false, "Rival 160"),
    (0x1356, false, "Sensei Dark Edition"),
    (0x1358, false, "Sensei Dark Snake"),
    (0x1361, false, "Sensei"),
    (0x1362, false, "Diablo III Mouse"),
    (0x1369, false, "Sensei RAW"),
    (0x136B, false, "Sensei MLG"),
    (0x136D, false, "Guild Wars 2 Mouse"),
    (0x136F, false, "Call of Duty Black Ops II Mouse"),
    (0x137C, false, "Sensei Wireless"),
    (0x137E, true, "Sensei Wireless"),
    (0x1380, false, "World of Tanks Mouse"),
    (0x1384, false, "Rival"),
    (0x1386, false, "Sims 4 Mouse"),
    (0x1388, false, "Kinzu v3"),
    (0x1390, false, "Heroes of the Storm Mouse"),
    (0x1392, false, "Rival Dota 2"),
    (0x1394, false, "Rival 300 CS:GO"),
    (0x1700, false, "Rival 700"),
    (0x1702, false, "Rival 100"),
    (0x1704, false, "Rival 95 PC Bang"),
    (0x1706, false, "Rival 95"),
    (0x1707, false, "Rival 95 MSI"),
    (0x1708, false, "Rival 100 PC Bang"),
    (0x1709, false, "Rival 50 MSI"),
    (0x170A, false, "Rival 100 (Dell China)"),
    (0x170B, false, "Rival 100 Dota 2"),
    (0x170C, false, "Rival 100 Dota 2 (Lenovo)"),
    (0x170E, false, "Rival 500"),
    (0x1710, false, "Rival 300"),
    (0x1712, false, "Rival 300 Fallout 4"),
    (0x1714, false, "Predator Mouse"),
    (0x1716, false, "Rival 300 CS:GO Fade"),
    (0x1718, false, "Rival 300 HP Omen"),
    (0x171A, false, "Rival 300 CS:GO Hyper Beast"),
    (0x171C, false, "Rival 300 Evil Geniuses"),
    (0x171E, false, "Rival 310 Howl"),
    (0x1720, false, "Rival 310"),
    (0x1722, false, "Sensei 310"),
    (0x1724, false, "Rival 600"),
    (0x1726, true, "Rival 650 Wireless"),
    (0x1729, false, "Rival 110"),
    (0x172B, false, "Rival 650 Wireless"),
    (0x172E, false, "Rival 600 Dota 2"),
    (0x1730, false, "Rival 710"),
    (0x1736, false, "Rival 310 PUBG"),
    (0x1800, false, "Sensei RAW Optical RGB"),
    (0x1810, false, "Rival 300S"),
    (0x1814, false, "Rival 105"),
    (0x1816, false, "Rival 106"),
    (0x1824, false, "Rival 3"),
    (0x1826, false, "Sensei RAW Optical v2"),
    (0x1830, false, "Rival 3 Wireless"),
    (0x1832, false, "Sensei Ten"),
    (0x1834, false, "Sensei Ten CS:GO Neon Rider"),
    (0x1836, false, "Aerox 3"),
    (0x183C, false, "Rival 5"),
    (0x183E, false, "Rival 5 Destiny 2"),
    (0x184C, false, "Rival 3 NVIDIA Reflex"),
    (0x184D, false, "Prime Mini"),
    (0x1850, false, "Aerox 5"),
    (0x1870, false, "Rival 3 Gen 2"),
    (0x1872, false, "Rival 3 Wireless Gen 2"),
    (0x1880, true, "Sensei / Rival Pro"),
    (0x1882, true, "Sensei / Rival Pro"),
];

macro_rules! usb_ids {
    ($($pid:expr),* $(,)?) => { &[$((VID, $pid)),*] };
}

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// What GG offers for a six-button mouse (`sixButtonActions` + `mediaKeyActions`) that Wispmouse has a code for; single
/// keys and combinations are captured in the window.
static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
];
/// GG `mediaKeyActions`: mute, next, play/pause, previous, volume up, volume down. Nothing else is offered for 0x61.
const MEDIA: [u8; 6] = [0xE2, 0xB5, 0xCD, 0xB6, 0xE9, 0xEA];

/// GG: 1..5 stages, and at most 3 modifiers + 1 key in a button.
const ONBOARD: Onboard = Onboard { combo_max_keys: 4, stages_editable: true, settings_volatile: true, save_permanent: true, ..super::NO_ONBOARD };
/// The left button stays what it is (app rule). The Prime's wheel table has no read and its DPI button is fixed in GG.
const PRIME_ONBOARD: Onboard = Onboard { remappable: &[1, 2, 3, 4], button_actions: ACTIONS, ..ONBOARD };
const GEN2_ONBOARD: Onboard = Onboard { remappable: &[1, 2, 3, 4, 5, 6, 7], button_actions: ACTIONS, ..ONBOARD };

/// GG labels only the ends of this slider (Low .. High).
const LIFT: &[(u16, &str)] =
    &[(0, "1 (terendah)"), (1, "2"), (2, "3"), (3, "4"), (4, "5"), (5, "6"), (6, "7"), (7, "8 (tertinggi)")];
#[rustfmt::skip]
const PERCENT: &[(u16, &str)] = &[
    (0, "0%"), (10, "10%"), (20, "20%"), (30, "30%"), (40, "40%"), (50, "50%"), (60, "60%"), (70, "70%"), (80, "80%"),
    (90, "90%"), (100, "100%"),
];
const WHEEL_LIGHT: Extra = Extra {
    key: "light",
    label: "Kecerahan lampu",
    options: &[(0, "0%"), (64, "25%"), (128, "50%"), (192, "75%"), (256, "100%")],
};
static PRIME_EXTRAS: [Extra; 1] = [WHEEL_LIGHT];
static PRIME_PLUS_EXTRAS: [Extra; 4] = [
    Extra { key: "lod_custom", label: "Lift-off kustom", options: TOGGLE },
    Extra { key: "lod", label: "Lift-off distance", options: LIFT },
    WHEEL_LIGHT,
    Extra { key: "oled", label: "Kecerahan layar OLED", options: PERCENT },
];

/// GG sleep timer: 1..20 min.
#[rustfmt::skip]
const SLEEP: &[(u16, &str)] = &[
    (1, "1 mnt"), (2, "2 mnt"), (3, "3 mnt"), (4, "4 mnt"), (5, "5 mnt"), (6, "6 mnt"), (7, "7 mnt"), (8, "8 mnt"),
    (9, "9 mnt"), (10, "10 mnt"), (11, "11 mnt"), (12, "12 mnt"), (13, "13 mnt"), (14, "14 mnt"), (15, "15 mnt"), (16, "16 mnt"),
    (17, "17 mnt"), (18, "18 mnt"), (19, "19 mnt"), (20, "20 mnt"),
];
/// Dim timer in 30 s steps, 0..20 min (GG `Array(41).map(t => .5*t)` minutes, 0 = off).
#[rustfmt::skip]
const DIM: &[(u16, &str)] = &[
    (0, "Mati"), (1, "30 dtk"), (2, "1 mnt"), (3, "90 dtk"), (4, "2 mnt"), (5, "150 dtk"), (6, "3 mnt"), (7, "210 dtk"),
    (8, "4 mnt"), (9, "270 dtk"), (10, "5 mnt"), (11, "330 dtk"), (12, "6 mnt"), (13, "390 dtk"), (14, "7 mnt"), (15, "450 dtk"),
    (16, "8 mnt"), (17, "510 dtk"), (18, "9 mnt"), (19, "570 dtk"), (20, "10 mnt"), (21, "630 dtk"), (22, "11 mnt"), (23, "690 dtk"),
    (24, "12 mnt"), (25, "750 dtk"), (26, "13 mnt"), (27, "810 dtk"), (28, "14 mnt"), (29, "870 dtk"), (30, "15 mnt"), (31, "930 dtk"),
    (32, "16 mnt"), (33, "990 dtk"), (34, "17 mnt"), (35, "1050 dtk"), (36, "18 mnt"), (37, "1110 dtk"), (38, "19 mnt"), (39, "1170 dtk"),
    (40, "20 mnt"),
];
#[rustfmt::skip]
const LEVELS: &[(u16, &str)] = &[
    (0, "0"), (1, "1"), (2, "2"), (3, "3"), (4, "4"), (5, "5"), (6, "6"), (7, "7"),
    (8, "8"), (9, "9"), (10, "10"), (11, "11"), (12, "12"), (13, "13"), (14, "14"), (15, "15"),
];
#[rustfmt::skip]
const SNAP: &[(u16, &str)] = &[
    (0, "Mati"), (1, "1"), (2, "2"), (3, "3"), (4, "4"), (5, "5"), (6, "6"), (7, "7"), (8, "8"), (9, "9"), (10, "10"),
];
/// 0 = off, else the time in ms (GG 100..1500 in 100 ms steps).
#[rustfmt::skip]
const SCROLL_JUMP: &[(u16, &str)] = &[
    (0, "Mati"), (100, "100 ms"), (200, "200 ms"), (300, "300 ms"), (400, "400 ms"), (500, "500 ms"), (600, "600 ms"), (700, "700 ms"),
    (800, "800 ms"), (900, "900 ms"), (1000, "1000 ms"), (1100, "1100 ms"), (1200, "1200 ms"), (1300, "1300 ms"), (1400, "1400 ms"), (1500, "1500 ms"),
];
/// 0 = off, else the battery percentage (GG 5..20).
#[rustfmt::skip]
const AUTO_LOW: &[(u16, &str)] = &[
    (0, "Mati"), (5, "5%"), (6, "6%"), (7, "7%"), (8, "8%"), (9, "9%"), (10, "10%"), (11, "11%"),
    (12, "12%"), (13, "13%"), (14, "14%"), (15, "15%"), (16, "16%"), (17, "17%"), (18, "18%"), (19, "19%"),
    (20, "20%"),
];
static GEN2_EXTRAS: [Extra; 12] = [
    Extra { key: "lod", label: "Lift-off distance", options: &[(0, "1 mm"), (1, "2 mm")] },
    Extra { key: "angle_snap", label: "Angle snapping", options: SNAP },
    // GG takes -180..180 degrees and has a switch; 0 on the shared slider is "off"
    Extra { key: "angle_tune", label: "Angle tune", options: &[] },
    Extra { key: "accel", label: "Akselerasi", options: TOGGLE },
    Extra { key: "scroll_jump", label: "Cegah scroll tidak sengaja", options: SCROLL_JUMP },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
    Extra { key: "low_power", label: "Mode hemat daya", options: TOGGLE },
    Extra { key: "low_power_rate", label: "Polling saat hemat daya", options: &[(5, "125 Hz"), (4, "250 Hz"), (3, "500 Hz")] },
    Extra { key: "low_power_auto", label: "Hemat daya otomatis di baterai", options: AUTO_LOW },
    Extra { key: "light", label: "Kecerahan lampu", options: LEVELS },
    Extra { key: "light_dim", label: "Lampu redup setelah", options: DIM },
    Extra { key: "light_smart", label: "Lampu padam saat mouse bergerak", options: TOGGLE },
];

const PRIME_BASE: Caps = caps(
    "steelseries-prime",
    "SteelSeries Prime",
    &["SteelSeries Prime", "SteelSeries Prime Rainbow Six", "SteelSeries Prime Neo Noir"],
    true,
    (50, 18000, 50),
    &[125, 250, 500, 1000],
    false,
    // batch_resolution: 1..=5 stages
    5,
    usb_ids!(0x182E, 0x182A, 0x1856),
);
pub static CAPS_PRIME: Caps = Caps { buttons: true, extras: &PRIME_EXTRAS, onboard: PRIME_ONBOARD, ..PRIME_BASE };
/// The Prime+ adds lift-off and a screen; everything else is the Prime (`prime_plus` includes `prime_base`).
pub static CAPS_PRIME_PLUS: Caps = Caps {
    id: "steelseries-prime-plus",
    name: "SteelSeries Prime+",
    models: &["SteelSeries Prime+"],
    buttons: true,
    extras: &PRIME_PLUS_EXTRAS,
    onboard: PRIME_ONBOARD,
    usb_ids: usb_ids!(0x182C),
    ..PRIME_BASE
};
pub static CAPS_GEN2: Caps = Caps { buttons: true, extras: &GEN2_EXTRAS, onboard: GEN2_ONBOARD, ..GEN2_BASE };
const GEN2_BASE: Caps = caps(
    "steelseries-aerox3-gen2",
    "SteelSeries Aerox 3 Wireless Gen 2",
    &["SteelSeries Aerox 3 Wireless Gen 2"],
    true,
    (50, 26000, 50),
    // GG offers 125..4000 Hz through the dongle (125..1000 on the cable); nothing higher exists for this mouse
    &[125, 250, 500, 1000, 2000, 4000],
    true,
    // batch_xy_resolution: 1..=5 stages
    5,
    usb_ids!(0x1892, 0x1890),
);
pub static CAPS_BATTERY: Caps = caps(
    "steelseries-wireless",
    "SteelSeries Wireless",
    &["SteelSeries Aerox 3 / 5 / 9 Wireless (baterai)", "SteelSeries Prime Wireless / Prime Mini Wireless (baterai)"],
    false,
    (0, 0, 1),
    &[],
    true,
    0,
    usb_ids!(
        0x183A, 0x1838, 0x187A, 0x1878, 0x1854, 0x1852, 0x185E, 0x185C, 0x1862, 0x1860, 0x185A, 0x1858, 0x1876, 0x1874,
        0x1842, 0x1840, 0x184A, 0x1848
    ),
);
pub static CAPS_DETECT: Caps = caps(
    "steelseries",
    "SteelSeries",
    &["Mouse SteelSeries lain (Rival, Sensei, Aerox, Kinzu; terdeteksi saja)"],
    false,
    (0, 0, 1),
    &[],
    false,
    0,
    usb_ids!(
        0x0472, 0x0475, 0x1356, 0x1358, 0x1361, 0x1362, 0x1369, 0x136B, 0x136D, 0x136F, 0x137C, 0x137E, 0x1380, 0x1384,
        0x1386, 0x1388, 0x1390, 0x1392, 0x1394, 0x1700, 0x1702, 0x1704, 0x1706, 0x1707, 0x1708, 0x1709, 0x170A, 0x170B,
        0x170C, 0x170E, 0x1710, 0x1712, 0x1714, 0x1716, 0x1718, 0x171A, 0x171C, 0x171E, 0x1720, 0x1722, 0x1724, 0x1726,
        0x1729, 0x172B, 0x172E, 0x1730, 0x1736, 0x1800, 0x1810, 0x1814, 0x1816, 0x1824, 0x1826, 0x1830, 0x1832, 0x1834,
        0x1836, 0x183C, 0x183E, 0x184C, 0x184D, 0x1850, 0x1870, 0x1872, 0x1880, 0x1882
    ),
);

pub static PRIME: Model =
    Model { caps: &CAPS_PRIME, proto: Proto::Prime, ids: PRIME_IDS, gap_ms: 30, groups: &[Group::WheelLight] };
pub static PRIME_PLUS: Model = Model {
    caps: &CAPS_PRIME_PLUS,
    proto: Proto::Prime,
    ids: PRIME_PLUS_IDS,
    gap_ms: 30,
    groups: &[Group::WheelLight, Group::LiftOn, Group::Lift, Group::Oled],
};
pub static AEROX3_GEN2: Model = Model {
    caps: &CAPS_GEN2,
    proto: Proto::Gen2,
    ids: GEN2_IDS,
    gap_ms: 80,
    groups: &[Group::Light, Group::Power, Group::Scroll, Group::Snap, Group::Rotation, Group::Accel],
};
pub static WIRELESS: Model =
    Model { caps: &CAPS_BATTERY, proto: Proto::Battery, ids: BATTERY_IDS, gap_ms: 80, groups: &[] };
pub static OTHER: Model = Model { caps: &CAPS_DETECT, proto: Proto::Detect, ids: DETECT_IDS, gap_ms: 0, groups: &[] };

// ---------- frames (bytes after report ID 0; the HID layer pads to 64 with zeros) ----------

fn mask(dongle: bool) -> u8 {
    if dongle {
        DONGLE_MASK
    } else {
        0
    }
}

fn le(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}

fn u16_at(r: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([r[i], r[i + 1]])
}

/// Prime `batch_resolution`: count, active index (0-based), 5 x u16 LE in 50-DPI units.
pub fn prime_dpi(count: u8, active: u8, units: [u16; 5]) -> Vec<u8> {
    let mut f = vec![P_DPI, count, active];
    for u in units {
        f.extend_from_slice(&le(u));
    }
    f
}

/// Prime `polling_rate`: level 1..4 = 1000/500/250/125 Hz.
pub fn prime_rate(level: u8) -> Vec<u8> {
    vec![P_RATE, level]
}

/// Gen 2 `batch_xy_resolution`: count, index, 5 x [x u16, y u16, lift-off].
pub fn gen2_dpi(dongle: bool, count: u8, index: u8, stages: &[u8; 5 * G_STAGE_LEN]) -> Vec<u8> {
    let mut f = vec![G_DPI | mask(dongle), count, index];
    f.extend_from_slice(stages);
    f
}

/// Gen 2 `polling_rate`: wireless code 0..5, wired code 2..5 (0 = 4000 .. 5 = 125 Hz).
pub fn gen2_rate(dongle: bool, wireless: u8, wired: u8) -> Vec<u8> {
    vec![G_RATE | mask(dongle), wireless, wired]
}

/// Battery query: Gen 2 sends 0x92 as is; the older wireless family masks it through the dongle.
pub fn battery_req(proto: Proto, dongle: bool) -> Vec<u8> {
    match proto {
        Proto::Battery => vec![BATTERY | mask(dongle)],
        _ => vec![BATTERY],
    }
}

/// GG `polling_rate.level` (1..4) / Gen 2 rate code (0..5) <-> Hz.
fn prime_hz(level: u8) -> Option<u16> {
    [1000, 500, 250, 125].get((level as usize).wrapping_sub(1)).copied()
}
fn gen2_hz(code: u8) -> Option<u16> {
    [4000, 2000, 1000, 500, 250, 125].get(code as usize).copied()
}

fn gen2_dpi_ok(d: u16) -> bool {
    (50..=26000).contains(&d) && d % 50 == 0
}

const MINUTE: u32 = 60_000;
/// Accel: on + 10 pairs.
const ACCEL_LEN: usize = 1 + 10 * 4;

fn u32_at(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

impl Group {
    pub const ALL: [Group; 10] = [
        Group::Light,
        Group::Power,
        Group::Scroll,
        Group::Snap,
        Group::Rotation,
        Group::Accel,
        Group::WheelLight,
        Group::LiftOn,
        Group::Lift,
        Group::Oled,
    ];

    /// The read request (never masked: GG sends the Gen 2's reads as they are through the dongle too).
    pub fn read(self) -> &'static [u8] {
        match self {
            Group::Light => &[0xA3, 0],
            Group::Power => &[0xA8],
            Group::Scroll => &[0x96],
            Group::Snap => &[0x97, 2],
            Group::Rotation => &[0x97, 0],
            Group::Accel => &[0x97, 1],
            Group::WheelLight => &[0xDF],
            Group::LiftOn => &[0xEB],
            Group::Lift => &[0xE3],
            Group::Oled => &[0xE7],
        }
    }

    /// Data bytes of the reply, and of what `write` takes.
    pub fn size(self) -> usize {
        match self {
            Group::Light | Group::Power => 8,
            Group::Scroll => 3,
            Group::Snap | Group::LiftOn | Group::Lift | Group::Oled => 1,
            Group::Rotation => 5,
            Group::Accel => ACCEL_LEN,
            Group::WheelLight => 2,
        }
    }

    /// The data of a reply to `read`: `00 cmd data`, `00 97 type data`, or on a Prime `00 data` (no command echo).
    pub fn parse(self, r: &[u8]) -> Option<Vec<u8>> {
        let head: &[u8] = match self {
            Group::Light => &[0, 0xA3],
            Group::Power => &[0, 0xA8],
            Group::Scroll => &[0, 0x96],
            Group::Snap => &[0, 0x97, 2],
            Group::Rotation => &[0, 0x97, 0],
            Group::Accel => &[0, 0x97, 1],
            _ => &[0],
        };
        let (data, rest) = r.strip_prefix(head)?.split_at_checked(self.size())?;
        // a Prime reply has nothing that names it, so one that holds more than this setting is not taken
        (head.len() > 1 || (self.valid(data) && rest.iter().all(|&b| b == 0))).then(|| data.to_vec())
    }

    /// The write frame that stores `d` (as `parse` gave it, patched by `set`).
    pub fn write(self, dongle: bool, d: &[u8]) -> Vec<u8> {
        let m = mask(dongle);
        let mut f = match self {
            Group::Light => vec![0x23 | m],
            Group::Power => vec![0x28 | m],
            Group::Scroll => vec![0x16 | m],
            // `level` and `threshold_level` (constant 3) are u32 in the write, the reply has a one-byte level
            Group::Snap => return vec![0x17 | m, 2, d[0], 0, 0, 0, 3, 0, 0, 0],
            Group::Rotation => vec![0x17 | m, 0],
            Group::Accel => vec![0x17 | m, 1],
            Group::WheelLight => vec![0x5F],
            Group::LiftOn => vec![0x6B],
            Group::Lift => vec![0x63],
            Group::Oled => vec![0x67],
        };
        f.extend_from_slice(d);
        f
    }

    /// `f` is exactly `write` of data inside GG's ranges.
    fn writes(self, f: &[u8], dongle: bool) -> bool {
        let head = if matches!(self, Group::Snap | Group::Rotation | Group::Accel) { 2 } else { 1 };
        f.get(head..head + self.size()).is_some_and(|d| self.valid(d) && self.write(dongle, d) == f)
    }

    /// Every field is a value GG itself can write. Data that is not is neither shown nor written back.
    pub fn valid(self, d: &[u8]) -> bool {
        match self {
            Group::Light => d[0] <= 15 && d[1] <= 15 && d[2] <= 1 && d[3] == 0 && u32_at(d, 4) <= 20 * MINUTE,
            Group::Power => {
                d[0] <= 1
                    && (3..=5).contains(&d[1])
                    && (MINUTE..=20 * MINUTE).contains(&u32_at(d, 2))
                    && d[6] <= 1
                    && (5..=20).contains(&d[7])
            }
            Group::Scroll => d[0] <= 1 && (100..=1500).contains(&u16_at(d, 1)) && u16_at(d, 1) % 100 == 0,
            Group::Snap => d[0] <= 10,
            Group::Rotation => d[0] <= 1 && f32::from_bits(u32_at(d, 1)).abs() <= 180.0, // false for NaN
            // switched on, a multiplier of 0 would freeze the pointer
            Group::Accel => d[0] == 0 || (d[0] == 1 && d[1..].chunks(4).all(|p| u16_at(p, 2) > 0)),
            Group::WheelLight => u16_at(d, 0) <= 256,
            Group::LiftOn => d[0] <= 1,
            Group::Lift => d[0] <= 7,
            Group::Oled => d[0] <= 100,
        }
    }

    /// (key, value) of the settings in `d`; None = the mouse holds something the option list cannot show.
    fn get(self, d: &[u8]) -> Vec<(&'static str, Option<u16>)> {
        let some = |b: u8| Some(b as u16);
        match self {
            Group::Light => {
                let (dim, half) = (u32_at(d, 4), MINUTE / 2);
                vec![
                    ("light", some(d[0])),
                    ("light_smart", some(d[2])),
                    ("light_dim", (dim % half == 0).then_some((dim / half) as u16)),
                ]
            }
            Group::Power => {
                let t = u32_at(d, 2);
                vec![
                    ("low_power", some(d[0])),
                    ("low_power_rate", some(d[1])),
                    ("sleep", (t % MINUTE == 0).then_some((t / MINUTE) as u16)),
                    ("low_power_auto", some(if d[6] == 0 { 0 } else { d[7] })),
                ]
            }
            Group::Scroll => vec![("scroll_jump", Some(if d[0] == 0 { 0 } else { u16_at(d, 1) }))],
            Group::Snap => vec![("angle_snap", some(d[0]))],
            Group::Rotation => {
                let deg = f32::from_bits(u32_at(d, 1));
                let on = (deg.fract() == 0.0 && deg != 0.0).then_some(deg as i16 as u16);
                vec![("angle_tune", if d[0] == 0 { Some(0) } else { on })]
            }
            Group::Accel => vec![("accel", some(d[0]))],
            Group::WheelLight => vec![("light", Some(u16_at(d, 0)))],
            Group::LiftOn => vec![("lod_custom", some(d[0]))],
            Group::Lift => vec![("lod", some(d[0]))],
            Group::Oled => vec![("oled", some(d[0]))],
        }
    }

    /// Stores setting `key` = `v` (one of its options) in `d`; every other byte stays as read. "Off" of a setting with
    /// a switch of its own keeps the level / time / angle the mouse has.
    fn set(self, d: &mut [u8], key: &str, v: u16) {
        let b = v as u8;
        match (self, key) {
            (Group::Light, "light") => {
                d[0] = b;
                d[1] = b.div_ceil(2); // GG: idle_brightness = ceil(brightness / 2)
            }
            (Group::Light, "light_smart") => d[2] = b,
            (Group::Light, _) => d[4..8].copy_from_slice(&(v as u32 * (MINUTE / 2)).to_le_bytes()),
            (Group::Power, "low_power") => d[0] = b,
            (Group::Power, "low_power_rate") => d[1] = b,
            (Group::Power, "sleep") => d[2..6].copy_from_slice(&(v as u32 * MINUTE).to_le_bytes()),
            (Group::Power, _) => {
                d[6] = (v > 0) as u8;
                if v > 0 {
                    d[7] = b;
                }
            }
            (Group::Scroll, _) => {
                d[0] = (v > 0) as u8;
                if v > 0 {
                    d[1..3].copy_from_slice(&le(v));
                }
            }
            (Group::Rotation, _) => {
                d[0] = (v > 0) as u8;
                if v > 0 {
                    d[1..5].copy_from_slice(&(v as i16 as f32).to_le_bytes());
                }
            }
            (Group::WheelLight, _) => d.copy_from_slice(&le(v)),
            _ => d[0] = b,
        }
    }

    /// The group that holds setting `key` on a model with these groups.
    fn of(groups: &[Group], key: &str) -> Option<Group> {
        groups.iter().copied().find(|g| g.get(&vec![0; g.size()]).iter().any(|(k, _)| *k == key))
    }
}

/// `Settings.extras` of what was read: only values the setting's control can show.
fn extras_of(caps: &Caps, held: &BTreeMap<Group, Vec<u8>>, lod: Option<u8>) -> BTreeMap<String, u16> {
    let mut all: Vec<(&str, Option<u16>)> = held.iter().filter(|(g, d)| g.valid(d)).flat_map(|(g, d)| g.get(d)).collect();
    if let Some(l) = lod {
        all.push(("lod", Some(l as u16)));
    }
    all.into_iter()
        .filter_map(|(k, v)| {
            let x = caps.extras.iter().find(|x| x.key == k)?;
            v.filter(|v| x.accepts(*v)).map(|v| (k.to_string(), v))
        })
        .collect()
}

// ---------- buttons ----------

/// One `key_mapping`: function + 4 key codes.
pub type Record = [u8; REC];

/// GG `(values ..)` of `key_mapping.function` (0x62 and the Prime's macro 0x71 are kept when found, never made).
fn known_function(f: u8) -> bool {
    matches!(f, 0..=8 | 0x30..=0x34 | F_KEYS | F_MEDIA | 0x62 | 0x71)
}

fn is_modifier(k: u8) -> bool {
    (0xE0..=0xE7).contains(&k)
}

/// Keyboard usages a record can name besides the modifiers (GG's key map covers 0..231).
fn key_ok(k: u8) -> bool {
    (0x04..0xE0).contains(&k)
}

/// Record -> Wispmouse code. Like GG, the key codes count only for keys and media (it leaves old ones behind a mouse
/// function). Anything without a Wispmouse code becomes a raw record: shown as "Kustom" and left as it is.
pub fn decode(r: &Record) -> Button {
    let raw = [RAW_BUTTON, r[0], r[1], r[2]];
    match r[0] {
        F_OFF => [0, 0, 0, 0],
        1..=5 => [0x20, 1 << (r[0] - 1), 0, 0],
        F_DPI => [0x21, 0x55, 0, 0],
        F_WHEEL_UP => [0x21, 0x38, 1, 0],
        F_WHEEL_DOWN => [0x21, 0x38, 0xFF, 0],
        F_KEYS => {
            let mods = r[1..].iter().filter(|k| is_modifier(**k)).fold(0u8, |m, k| m | 1 << (k - 0xE0));
            let keys: Vec<u8> = r[1..].iter().copied().filter(|&k| k != 0 && !is_modifier(k)).collect();
            match keys[..] {
                [] if mods != 0 => [0x10, mods, 0, 0],
                [k] if key_ok(k) => [0x10, mods, k, 0],
                _ => raw,
            }
        }
        F_MEDIA if MEDIA.contains(&r[1]) && r[2..] == [0, 0, 0] => [0x30, r[1], 0, 0],
        _ => raw,
    }
}

/// Wispmouse code -> record, for the actions GG offers on these mice.
pub fn encode(b: &Button) -> Result<Record, String> {
    Ok(match *b {
        [0, 0, 0, 0] => [F_OFF, 0, 0, 0, 0],
        [0x20, m @ (1 | 2 | 4 | 8 | 16), 0, 0] => [m.trailing_zeros() as u8 + 1, 0, 0, 0, 0],
        [0x21, 0x55, 0, 0] => [F_DPI, 0, 0, 0, 0],
        [0x21, 0x38, 1, 0] => [F_WHEEL_UP, 0, 0, 0, 0],
        [0x21, 0x38, 0xFF, 0] => [F_WHEEL_DOWN, 0, 0, 0, 0],
        [0x30, u, 0, 0] if MEDIA.contains(&u) => [F_MEDIA, u, 0, 0, 0],
        [0x10, mods, key, 0] if (key == 0 && mods != 0) || key_ok(key) => {
            let mut keys: Vec<u8> = (0..8).filter(|i| mods >> i & 1 == 1).map(|i| 0xE0 + i).collect();
            // GG `NewerMaxKeyActionModifiers` = 3, then one key
            if keys.len() > 3 {
                return Err("Mouse ini menerima paling banyak 3 tombol modifier (Ctrl, Shift, Alt, Win).".into());
            }
            if key != 0 {
                keys.push(key);
            }
            keys.resize(4, 0);
            [F_KEYS, keys[0], keys[1], keys[2], keys[3]]
        }
        _ => return Err("aksi tombol tidak dikenal".into()),
    })
}

fn records_of(proto: Proto) -> usize {
    match proto {
        Proto::Gen2 => G_RECORDS,
        Proto::Prime => P_RECORDS,
        _ => 0,
    }
}

/// App button slots -> codes. The slot order is the record order (left, right, middle, back, forward, DPI, wheel up,
/// wheel down); the Prime's wheel cannot be read and shows its default.
pub fn decode_buttons(table: &[Record]) -> [Button; 8] {
    let mut b = DEFAULT_BUTTONS;
    for (slot, r) in b.iter_mut().zip(table) {
        *slot = decode(r);
    }
    b
}

/// The table with the changed slots replaced; a slot that asks for what it has keeps its record byte for byte.
pub fn patch_buttons(table: &[Record], remappable: &[usize], new: &[Button; 8]) -> Result<Vec<Record>, String> {
    let cur = decode_buttons(table);
    let mut out = table.to_vec();
    for (i, b) in new.iter().enumerate() {
        if *b == cur[i] {
            continue;
        }
        if i == 0 {
            return Err("tombol kiri tidak boleh diubah".into());
        }
        if !remappable.contains(&i) || i >= out.len() {
            return Err("Tombol ini tidak bisa diubah di mouse ini.".into());
        }
        out[i] = encode(b)?;
    }
    if !has_left_click(&out) {
        return Err("Harus ada satu tombol untuk klik kiri.".into());
    }
    Ok(out)
}

pub fn write_buttons(proto: Proto, dongle: bool, table: &[Record]) -> Vec<u8> {
    let mut f = vec![if proto == Proto::Prime { P_BUTTONS } else { G_BUTTONS | mask(dongle) }];
    f.extend(table.iter().flatten());
    f
}

fn records(d: &[u8]) -> Vec<Record> {
    d.chunks_exact(REC).map(|c| [c[0], c[1], c[2], c[3], c[4]]).collect()
}

fn has_left_click(t: &[Record]) -> bool {
    t.iter().any(|r| r[0] == 1)
}

/// A whole table with GG's functions only and, on a Prime, the DPI button as GG always writes it.
fn table_ok(proto: Proto, t: &[Record]) -> bool {
    t.len() == records_of(proto)
        && !t.is_empty()
        && t.iter().all(|r| known_function(r[0]))
        && (proto != Proto::Prime || t[P_RECORDS - 1] == P_DPI_RECORD)
}

/// `read_button_mappings` reply. Gen 2 (input report): `00 AA record x8`. Prime (feature report): `00 record x6`; GG's
/// definition gives no byte position for it, so the table is taken only when it passes `table_ok` there.
pub fn parse_buttons(proto: Proto, r: &[u8]) -> Option<Vec<Record>> {
    let d = match proto {
        Proto::Gen2 => r.strip_prefix(&[0, G_READ_BUTTONS])?,
        Proto::Prime => r.strip_prefix(&[0])?,
        _ => return None,
    };
    let t = records(d.get(..records_of(proto) * REC)?);
    table_ok(proto, &t).then_some(t)
}

impl Model {
    /// The only frames this driver sends to this model (checked right before each write).
    /// The one save-to-flash frame of this model on this path, and the wait after it (GG's `post-deploy-sleep-length`).
    /// Never in `allowed`: only `save_to_mouse` sends it.
    pub fn save_frame(&self, dongle: bool) -> Option<(&'static [u8], u64)> {
        match (self.proto, dongle) {
            (Proto::Prime, false) => Some((&P_SAVE, 200)),
            (Proto::Gen2, false) => Some((&G_SAVE, 100)),
            _ => None,
        }
    }

    pub fn allowed(&self, f: &[u8], dongle: bool) -> bool {
        let m = mask(dongle);
        let path_ok = !(dongle && self.proto == Proto::Prime); // a Prime has no dongle
        if path_ok && self.groups.iter().any(|g| f == g.read() || g.writes(f, dongle)) {
            return true;
        }
        match (self.proto, f) {
            (Proto::Prime, [P_READ_BUTTONS]) => !dongle,
            (Proto::Gen2, [G_READ_BUTTONS] | [G_READ_STABILITY]) => true,
            (Proto::Prime | Proto::Gen2, [cmd, rest @ ..]) if rest.len() == records_of(self.proto) * REC => {
                let t = records(rest);
                path_ok && *cmd == write_buttons(self.proto, dongle, &[])[0] && table_ok(self.proto, &t) && has_left_click(&t)
            }
            (Proto::Prime, [P_READ_DPI] | [P_READ_RATE]) => !dongle,
            (Proto::Prime, [P_RATE, level]) => !dongle && (1..=4).contains(level),
            (Proto::Prime, [P_DPI, count, active, rest @ ..]) if rest.len() == 10 => {
                let units: Vec<u16> = (0..5).map(|i| u16_at(rest, 2 * i)).collect();
                !dongle
                    && (1..=5).contains(count)
                    && active < count
                    && units.iter().all(|&u| u <= P_MAX)
                    && units[..*count as usize].iter().all(|&u| u >= 1)
            }
            (Proto::Gen2, [G_READ_DPI] | [G_READ_RATE] | [BATTERY]) => true,
            (Proto::Gen2, [cmd, wireless, wired]) if *cmd == G_RATE | m => *wireless <= 5 && (2..=5).contains(wired),
            (Proto::Gen2, [cmd, count, index, rest @ ..]) if *cmd == G_DPI | m && rest.len() == 5 * G_STAGE_LEN => {
                (1..=5).contains(count)
                    && index < count
                    && (0..*count as usize).all(|i| {
                        let s = &rest[i * G_STAGE_LEN..];
                        gen2_dpi_ok(u16_at(s, 0)) && gen2_dpi_ok(u16_at(s, 2))
                    })
            }
            (Proto::Battery, [cmd]) => *cmd == BATTERY | m,
            _ => false,
        }
    }
}

/// What a Prime holds: stage count, active index, 5 raw values (50-DPI units).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PrimeDpi {
    pub count: u8,
    pub active: u8,
    pub units: [u16; 5],
}

/// Prime `read_batch_resolution` reply: `00 count active u16 x5` (GG struct: no command echo).
pub fn parse_prime_dpi(r: &[u8]) -> Option<PrimeDpi> {
    if r.len() < 13 || r[0] != 0 {
        return None;
    }
    let (count, active) = (r[1], r[2]);
    let mut units = [0u16; 5];
    for (i, u) in units.iter_mut().enumerate() {
        *u = u16_at(r, 3 + 2 * i);
    }
    let ok = (1..=5).contains(&count)
        && active < count
        && units.iter().all(|&u| u <= P_MAX)
        && units[..count as usize].iter().all(|&u| u >= 1);
    ok.then_some(PrimeDpi { count, active, units })
}

/// Prime `read_polling_rate` reply: `00 level`.
pub fn parse_prime_rate(r: &[u8]) -> Option<u8> {
    (r.len() >= 2 && r[0] == 0 && prime_hz(r[1]).is_some()).then_some(r[1])
}

/// What a Gen 2 holds: count, index, the 25 raw stage bytes (kept so lift-off and unused stages are written back as read).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Gen2Dpi {
    pub count: u8,
    pub index: u8,
    pub stages: [u8; 5 * G_STAGE_LEN],
}

impl Gen2Dpi {
    fn x(&self, i: usize) -> u16 {
        u16_at(&self.stages, i * G_STAGE_LEN)
    }

    /// Lift-off of the used stages when it is the same known value in all of them.
    fn lod(&self) -> Option<u8> {
        let mut l = (0..self.count as usize).map(|i| self.stages[i * G_STAGE_LEN + 4]);
        let first = l.next()?;
        (first <= G_LOD_MAX && l.all(|v| v == first)).then_some(first)
    }
}

/// Gen 2 `read_batch_xy_resolution` reply: `00 AD count index [x y lod] x5`.
pub fn parse_gen2_dpi(r: &[u8]) -> Option<Gen2Dpi> {
    if r.len() < 4 + 5 * G_STAGE_LEN || r[0] != 0 || r[1] != G_READ_DPI {
        return None;
    }
    let (count, index) = (r[2], r[3]);
    let mut stages = [0u8; 5 * G_STAGE_LEN];
    stages.copy_from_slice(&r[4..4 + 5 * G_STAGE_LEN]);
    let d = Gen2Dpi { count, index, stages };
    let ok = (1..=5).contains(&count) && index < count && (0..count as usize).all(|i| gen2_dpi_ok(d.x(i)));
    ok.then_some(d)
}

/// Gen 2 `read_polling_rate` reply: `00 AB wireless wired`.
pub fn parse_gen2_rate(r: &[u8]) -> Option<(u8, u8)> {
    (r.len() >= 4 && r[0] == 0 && r[1] == G_READ_RATE && gen2_hz(r[2]).is_some() && (2..=5).contains(&r[3])).then_some((r[2], r[3]))
}

/// Battery replies. Gen 2: `00 92 status percent` (0xFF = error). Older wireless: `00 92|mask status`, status bit 7 =
/// charging, bits 0..6 = level 2..21 -> (level - 1) * 5 % (GG `send_battery_status`); 0x40 = dongle could not reach it.
pub fn parse_battery(proto: Proto, dongle: bool, r: &[u8]) -> Option<Battery> {
    if r.len() < 3 || r[0] != 0 {
        return None;
    }
    match proto {
        Proto::Gen2 if r.len() >= 4 && r[1] == BATTERY && r[2] != 0xFF && r[3] != 0xFF => {
            Some(Battery { percent: Some(r[3].min(100)), charging: r[2] != 0, ..Battery::now() })
        }
        Proto::Battery if r[1] == BATTERY | mask(dongle) => {
            // GG's levels are 2..21; 0 / 1 are no level (not a real 0 %)
            let level = (r[2] & 0x7F) as i16;
            let percent = (level >= 2).then(|| ((level - 1) * 5).clamp(0, 100) as u8);
            Some(Battery { percent, charging: r[2] & 0x80 != 0, ..Battery::now() })
        }
        _ => None,
    }
}

/// Why a plugged-in SteelSeries id of this model is not opened: no vendor collection 0xFFC0 / 1 on it.
fn no_config_note(name: &str, pids: &[u16]) -> String {
    let ids: Vec<String> = pids.iter().map(|p| format!("{VID:04X}:{p:04X}")).collect();
    format!("{name} terdeteksi ({}), tapi interface konfigurasinya tidak ditemukan", ids.join(", "))
}

/// Is this reply the answer to `f` (and not some other input report)?
///
/// Prime replies carry no command byte (no report IDs on that collection either), so its two reads are told apart by
/// their contents: a DPI reply always has a first stage >= 1 at bytes 3..5, which a zero-padded polling reply
/// (`00 level 00 ..`) never has. A DPI reply with 1..4 stages would also pass the polling parser, so a polling read
/// takes only a reply that is not a valid DPI reply. A real polling reply with garbage that reads as DPI is refused
/// too: the read then fails ("mouse tidak menjawab") and nothing is written.
fn answers(proto: Proto, f: &[u8], r: &[u8]) -> bool {
    if let Some(g) = Group::ALL.iter().find(|g| g.read() == f) {
        return g.parse(r).is_some();
    }
    match (proto, f[0]) {
        (Proto::Prime, P_READ_DPI) => parse_prime_dpi(r).is_some(),
        (Proto::Prime, P_READ_RATE) => parse_prime_rate(r).is_some() && parse_prime_dpi(r).is_none(),
        // the Prime's writes have no reply
        (Proto::Prime, _) => false,
        (Proto::Battery, _) => r.len() > 1 && (r[1] == f[0] || r[1] == NOT_REACHED),
        _ => r.len() > 1 && r[1] == f[0],
    }
}

/// One input-report read: fills the buffer, returns its length, 0 when nothing came within the milliseconds given.
type ReadFn<'a> = dyn FnMut(&mut [u8], i32) -> Result<usize, String> + 'a;

/// Reads input reports until one answers `f` or `wait` runs out. Reports that do not answer it (a late reply to an
/// earlier frame, anything else) are skipped, never taken.
fn wait_reply(read: &mut ReadFn, proto: Proto, f: &[u8], wait: Duration) -> Result<Option<Vec<u8>>, String> {
    let mut buf = [0u8; 65];
    let end = Instant::now() + wait;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let n = read(&mut buf, left.as_millis() as i32)?;
        if n == 0 {
            break;
        }
        if answers(proto, f, &buf[..n]) {
            return Ok(Some(buf[..n].to_vec()));
        }
    }
    Ok(None)
}

/// Throws input reports away: everything already waiting, plus (with `wait` > 0) what arrives within `wait`.
fn drain(read: &mut ReadFn, wait: Duration) -> Result<(), String> {
    let mut buf = [0u8; 65];
    let end = Instant::now() + wait;
    for _ in 0..256 {
        let left = end.saturating_duration_since(Instant::now());
        if read(&mut buf, left.as_millis() as i32)? == 0 {
            break;
        }
    }
    Ok(())
}

/// The read-back holds what was asked for: stage count, active stage, polling and the DPI of every used stage (slots
/// past `dpi_count` are not on the mouse and are not compared).
pub fn read_back_ok(after: &Settings, want: &Settings) -> bool {
    let n = (want.dpi_count as usize).min(want.dpi.len());
    after.dpi_count == want.dpi_count
        && after.active_stage == want.active_stage
        && after.rate_idx == want.rate_idx
        && after.dpi[..n] == want.dpi[..n]
}

const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

// ---------- settings <-> mouse ----------

fn settings_prime(d: &PrimeDpi, level: u8) -> Settings {
    let mut dpi = [0u16; crate::protocol::STAGES];
    for i in 0..d.count as usize {
        dpi[i] = d.units[i] * P_UNIT;
    }
    Settings {
        rate_idx: 5 - level, // [125, 250, 500, 1000] <- level 4..1
        dpi_count: d.count,
        active_stage: d.active + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: BTreeMap::new(),
    }
}

fn settings_gen2(d: &Gen2Dpi, rate: (u8, u8), dongle: bool) -> Settings {
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, v) in dpi.iter_mut().enumerate().take(d.count as usize) {
        *v = d.x(i);
    }
    let code = if dongle { rate.0 } else { rate.1 };
    Settings {
        rate_idx: 6 - code, // [125 .. 4000] <- code 5..0
        dpi_count: d.count,
        active_stage: d.index + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: BTreeMap::new(),
    }
}

/// `new` with a DPI for every stage it uses: a stage that was not in use and comes without one (0) gets what the mouse
/// still holds for it, else the DPI of the last stage in use.
fn fill_stages(cur: &Settings, new: &mut Settings, stored: impl Fn(usize) -> u16, ok: impl Fn(u16) -> bool) {
    let last = cur.dpi[(cur.dpi_count as usize).clamp(1, cur.dpi.len()) - 1];
    for i in cur.dpi_count as usize..(new.dpi_count as usize).min(5) {
        if new.dpi[i] == 0 {
            new.dpi[i] = if ok(stored(i)) { stored(i) } else { last };
        }
    }
}

/// Some stage of `new` differs from `cur` (slots no one uses do not count), or their number or the active one.
fn stages_differ(cur: &Settings, new: &Settings) -> bool {
    let n = new.dpi_count as usize;
    new.dpi_count != cur.dpi_count || new.active_stage != cur.active_stage || new.dpi[..n] != cur.dpi[..n]
}

/// Frames that turn `cur` into `new` on a Prime (only what changed). `rate_idx` was checked by `check_settings`.
pub fn plan_prime(d: &PrimeDpi, cur: &Settings, new: &Settings) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if stages_differ(cur, new) {
        let mut units = d.units;
        for i in 0..new.dpi_count as usize {
            if new.dpi[i] != cur.dpi[i] {
                units[i] = new.dpi[i] / P_UNIT;
            }
        }
        out.push(prime_dpi(new.dpi_count, new.active_stage - 1, units));
    }
    if new.rate_idx != cur.rate_idx {
        out.push(prime_rate(5 - new.rate_idx));
    }
    out
}

/// Frames that turn `cur` into `new` on a Gen 2. Changed stages get x = y = the new DPI (lift-off kept); untouched
/// stages are written back byte for byte, as read. A new lift-off goes to every used stage.
pub fn plan_gen2(d: &Gen2Dpi, rate: (u8, u8), dongle: bool, cur: &Settings, new: &Settings) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    let lod = new.extras.get("lod").filter(|v| cur.extras.get("lod") != Some(v)).map(|v| *v as u8);
    if stages_differ(cur, new) || lod.is_some() {
        let mut stages = d.stages;
        for i in 0..new.dpi_count as usize {
            let last = d.stages[(d.count as usize - 1) * G_STAGE_LEN + 4];
            if let Some(l) = lod.or((i >= d.count as usize).then_some(last)) {
                stages[i * G_STAGE_LEN + 4] = l; // a stage taken into use gets the lift-off of the last one
            }
            if new.dpi[i] != cur.dpi[i] {
                let v = le(new.dpi[i]);
                stages[i * G_STAGE_LEN..i * G_STAGE_LEN + 4].copy_from_slice(&[v[0], v[1], v[0], v[1]]);
            }
        }
        out.push(gen2_dpi(dongle, new.dpi_count, new.active_stage - 1, &stages));
    }
    if new.rate_idx != cur.rate_idx {
        let code = 6 - new.rate_idx;
        let (wireless, wired) = if dongle {
            (code, rate.1)
        } else {
            if code < 2 {
                return Err("Lewat kabel polling mouse ini maksimal 1000 Hz. 2000/4000 Hz hanya lewat dongle.".into());
            }
            (rate.0, code)
        };
        out.push(gen2_rate(dongle, wireless, wired));
    }
    Ok(out)
}

/// Gen 2 polling on its cable: wired codes 2..=5 only (`plan_gen2` refuses 2000 / 4000 Hz there).
const GEN2_CABLE_HZ: [u16; 4] = [125, 250, 500, 1000];

/// State.limits of the connection: an Aerox 3 Wireless Gen 2 on its cable takes 125..1000 Hz (2000 / 4000 Hz only
/// through the dongle). Everything else takes what its caps say.
pub fn limits_for(proto: Proto, dongle: bool) -> Option<Limits> {
    (proto == Proto::Gen2 && !dongle).then(|| Limits { rates_hz: Some(GEN2_CABLE_HZ.to_vec()), ..Default::default() })
}

// ---------- driver ----------

pub struct SteelSeries {
    model: &'static Model,
    dev: Option<hid::Device>,
    /// The sync interface (SYNC_PAGE), when it could be opened: read only.
    sync: Option<hid::Device>,
    /// Detected-only / opened: the PID in use and whether it is a dongle.
    pid: Option<u16>,
    dongle: bool,
    /// Model PIDs plugged in when we connected.
    present: Vec<u16>,
    /// Earliest time of the next settings re-read (`refresh_settings`).
    next_refresh: Instant,
    /// The State.error this driver set while not connected, cleared again when its ids are gone.
    note: Option<String>,
    /// The groups as last read. Only Wispmouse changes them (GG is closed while we are open), so the quick DPI / polling
    /// re-reads reuse them; a group the mouse did not answer is missing here.
    held: BTreeMap<Group, Vec<u8>>,
    /// The button table as last read.
    table: Option<Vec<Record>>,
    /// What the mouse held was saved to `mouse-backup` since it was opened.
    saved: bool,
    /// Set only inside `save_to_mouse`: the save frame passes the whitelist then.
    saving: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl SteelSeries {
    pub fn new(model: &'static Model) -> Self {
        SteelSeries {
            model,
            dev: None,
            sync: None,
            pid: None,
            dongle: false,
            present: Vec::new(),
            next_refresh: Instant::now(),
            note: None,
            held: BTreeMap::new(),
            table: None,
            saved: false,
            saving: false,
            #[cfg(test)]
            sim: None,
        }
    }

    /// The mouse's HID handle is open (or a test stands in for it).
    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    /// This model's PIDs that are plugged in (one path listing; nothing is opened).
    fn scan(&self) -> Vec<u16> {
        let plugged = hid::pids_of(VID);
        self.model.ids.iter().map(|i| i.0).filter(|p| plugged.contains(p)).collect()
    }

    /// Sends one whitelisted frame and, when `want_reply`, waits for the reply that answers it.
    fn xfer(&mut self, f: &[u8], want_reply: bool, tries: u32) -> Result<Vec<u8>, String> {
        let save = self.saving && self.model.save_frame(self.dongle).is_some_and(|(s, _)| s == f);
        if !save && !self.model.allowed(f, self.dongle) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.model.caps.name));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.xfer(f, want_reply);
        }
        let proto = self.model.proto;
        let gap = Duration::from_millis(self.model.gap_ms);
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        for attempt in 0..tries.max(1) {
            sleep(gap);
            // right before the write: nothing that came before this frame (a late reply, the gap) is taken as its reply
            drain(&mut |b, ms| dev.read_timeout(b, ms), Duration::ZERO)?;
            dev.write_report(0, f)?;
            if !want_reply {
                return Ok(Vec::new());
            }
            if let Some(r) = wait_reply(&mut |b, ms| dev.read_timeout(b, ms), proto, f, REPLY_WAIT)? {
                if attempt > 0 {
                    // the frame went out more than once: the other reply may still come, let it go now and not into
                    // the next read
                    drain(&mut |b, ms| dev.read_timeout(b, ms), REPLY_WAIT)?;
                }
                return Ok(r);
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// Everything readable, as `read_all` reads it: settings with the extras, and the buttons (None = not readable).
    fn read_everything(&mut self) -> Result<(Settings, Option<[Button; 8]>), String> {
        let mut set = self.read_settings()?.ok_or("Mouse ini tidak punya setting yang bisa dibaca.")?;
        self.read_groups(true);
        self.table = self.read_table().ok();
        let lod = set.extras.get("lod").map(|l| *l as u8).filter(|_| self.model.proto == Proto::Gen2);
        set.extras = extras_of(self.model.caps, &self.held, lod);
        Ok((set, self.table.as_deref().map(decode_buttons)))
    }

    fn read_prime(&mut self) -> Result<(PrimeDpi, u8), String> {
        let d = self.xfer(&[P_READ_DPI], true, 2).and_then(|r| parse_prime_dpi(&r).ok_or("balasan DPI tidak dikenal".into()))?;
        let l = self.xfer(&[P_READ_RATE], true, 2).and_then(|r| parse_prime_rate(&r).ok_or("balasan polling tidak dikenal".into()))?;
        Ok((d, l))
    }

    fn read_gen2(&mut self) -> Result<(Gen2Dpi, (u8, u8)), String> {
        let d = self.xfer(&[G_READ_DPI], true, 2).and_then(|r| parse_gen2_dpi(&r).ok_or("balasan DPI tidak dikenal".into()))?;
        let rate =
            self.xfer(&[G_READ_RATE], true, 2).and_then(|r| parse_gen2_rate(&r).ok_or("balasan polling tidak dikenal".into()))?;
        Ok((d, rate))
    }

    /// Settings as the mouse holds them now (None for models without readable settings); the groups as last read.
    fn read_settings(&mut self) -> Result<Option<Settings>, String> {
        Ok(match self.model.proto {
            Proto::Prime => {
                let (d, l) = self.read_prime()?;
                Some(self.with_prime(&d, l))
            }
            Proto::Gen2 => {
                let (d, r) = self.read_gen2()?;
                Some(self.with_gen2(&d, r))
            }
            _ => None,
        })
    }

    fn with_prime(&self, d: &PrimeDpi, level: u8) -> Settings {
        Settings { extras: extras_of(self.model.caps, &self.held, None), ..settings_prime(d, level) }
    }

    fn with_gen2(&self, d: &Gen2Dpi, rate: (u8, u8)) -> Settings {
        Settings { extras: extras_of(self.model.caps, &self.held, d.lod()), ..settings_gen2(d, rate, self.dongle) }
    }

    fn read_group(&mut self, g: Group, tries: u32) -> Result<Vec<u8>, String> {
        let r = self.xfer(g.read(), true, tries)?;
        g.parse(&r).ok_or_else(|| "balasan setting tidak dikenal".into())
    }

    /// Reads the groups again: all of the model's (`all`, right after connecting), else those that answered before.
    /// One that does not answer is simply not known ("?" in the window).
    fn read_groups(&mut self, all: bool) {
        let groups: Vec<Group> = self.model.groups.iter().copied().filter(|g| all || self.held.contains_key(g)).collect();
        for g in groups {
            match self.read_group(g, 1) {
                Ok(d) => {
                    self.held.insert(g, d);
                }
                Err(_) => {
                    self.held.remove(&g);
                    if self.model.proto == Proto::Prime {
                        // its replies do not say what they answer: let a late one go before the next read
                        if let Some(dev) = self.dev.as_mut() {
                            let _ = drain(&mut |b, ms| dev.read_timeout(b, ms), REPLY_WAIT);
                        }
                    }
                }
            }
        }
    }

    /// The button table now, or why it cannot be used.
    fn read_table(&mut self) -> Result<Vec<Record>, String> {
        let proto = self.model.proto;
        let r = match proto {
            Proto::Gen2 => self.xfer(&[G_READ_BUTTONS], true, 2)?,
            Proto::Prime => self.feature(&[P_READ_BUTTONS])?,
            _ => return Err("Mouse ini belum mendukung atur tombol.".into()),
        };
        parse_buttons(proto, &r).ok_or_else(|| "isi tombol di mouse tidak dikenal".into())
    }

    fn write_table(&mut self, t: &[Record]) -> Result<Vec<Record>, String> {
        self.xfer(&write_buttons(self.model.proto, self.dongle, t), false, 1)?;
        self.read_table()
    }

    /// GG `(read-chunk HIDFEATURE 643 ..)`: the request goes out as a feature report, the answer is the same report.
    fn feature(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if !self.model.allowed(f, self.dongle) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.model.caps.name));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.xfer(f, true);
        }
        let gap = Duration::from_millis(self.model.gap_ms);
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        sleep(gap);
        dev.set_feature(0, f)?;
        sleep(gap);
        dev.get_feature(0)
    }

    /// Saves what the mouse holds (buttons and groups) once per connection, before the first write to either. The same
    /// content is not saved twice. Nothing is written to the mouse when this fails.
    fn backup(&mut self) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let config = CONFIG_DIR.get();
        #[cfg(test)]
        let config = self.sim.as_ref().map(|s| &s.dir).or(config);
        let dir = config.ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let mut blocks = serde_json::Map::new();
        if let Some(t) = &self.table {
            blocks.insert("buttons".into(), hex(&t.concat()).into());
        }
        for (g, d) in &self.held {
            blocks.insert(format!("{g:?}").to_lowercase(), hex(d).into());
        }
        let blocks = serde_json::Value::Object(blocks);
        let id = self.model.caps.id;
        let name = format!("{id}-profilx-setting-");
        let same = |p: std::path::PathBuf| {
            let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            old.is_some_and(|o| o["blocks"] == blocks)
        };
        let had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        if !had.filter(|e| e.file_name().to_string_lossy().starts_with(&name)).any(|e| same(e.path())) {
            let now = crate::history::now();
            let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
            let file = serde_json::json!({ "mouse": id, "profile": "x", "time": now, "blocks": blocks });
            std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))?;
        }
        self.saved = true;
        Ok(())
    }

    /// Writes the settings of `new` that differ from `cur` and live in a group: read the group, change only those
    /// fields, write, read back. A group that does not hold what was written is put back.
    fn apply_groups(&mut self, cur: &Settings, new: &Settings) -> Result<(), String> {
        let mut todo: BTreeMap<Group, Vec<(&str, u16)>> = BTreeMap::new();
        for (k, v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(v)) {
            // "lod" of the Gen 2 is in its DPI table (`plan_gen2`)
            if let Some(g) = Group::of(self.model.groups, k) {
                todo.entry(g).or_default().push((k, *v));
            }
        }
        for (g, changes) in todo {
            let old = self.read_group(g, 2).map_err(|e| format!("baca setting gagal: {e}"))?;
            self.held.insert(g, old.clone());
            if !g.valid(&old) {
                return Err("Isi setting ini di mouse tidak dikenal, jadi tidak diubah.".into());
            }
            let mut want = old.clone();
            for (k, v) in changes {
                g.set(&mut want, k, v);
            }
            if want == old {
                continue;
            }
            if !g.valid(&want) {
                return Err(match g {
                    Group::Accel => "Kurva akselerasi di mouse masih kosong. Atur dulu di SteelSeries GG.",
                    _ => "setting ini tidak valid untuk mouse",
                }
                .into());
            }
            self.backup()?;
            let mut now = self.write_group(g, &want);
            if now.as_ref() != Ok(&want) {
                now = self.read_group(g, 2); // once more before calling it failed
            }
            if now.as_ref() == Ok(&want) {
                self.held.insert(g, want);
                continue;
            }
            if let Ok(d) = self.write_group(g, &old) {
                self.held.insert(g, d);
            }
            return Err(match now {
                Ok(_) => "read-back tidak cocok dengan yang ditulis".into(),
                Err(e) => format!("read-back gagal: {e}"),
            });
        }
        Ok(())
    }

    fn write_group(&mut self, g: Group, d: &[u8]) -> Result<Vec<u8>, String> {
        self.xfer(&g.write(self.dongle, d), false, 1).map_err(|e| format!("tulis setting gagal: {e}"))?;
        if g == Group::Power {
            self.settle(400); // GG: "sleep 400ms for device to take effect"
        }
        self.read_group(g, 2)
    }

    /// GG greys out 4000 Hz while the Gen 2's wireless stability (redundancy) mode is on: it is not written then.
    fn check_4000(&mut self) -> Result<(), String> {
        match self.xfer(&[G_READ_STABILITY], true, 2)?[..] {
            [_, _, 0, ..] => Ok(()),
            _ => Err("4000 Hz tidak bisa dipakai selama mode stabilitas wireless di mouse menyala. Matikan dulu di SteelSeries GG.".into()),
        }
    }

    /// Drains the sync interface: true when the mouse reported its DPI or polling there. Only the report's command byte
    /// (after report ID 0) is looked at: Prime E1 / DD, Gen 2 AD / AB (through the dongle without its 0x40 bit), the same bytes as the proven
    /// reads; what follows is not parsed, the settings are read with those reads instead.
    fn sync_said_settings(&mut self) -> bool {
        let cmds: &[u8] = match self.model.proto {
            Proto::Prime => &[P_READ_DPI, P_READ_RATE],
            Proto::Gen2 => &[G_READ_DPI, G_READ_RATE],
            _ => return false,
        };
        let mut hit = false;
        let mut buf = [0u8; 65];
        for _ in 0..64 {
            #[cfg(test)]
            let n = match self.sim.as_mut().and_then(|s| s.sync.pop_front()) {
                Some(r) => {
                    buf[..r.len()].copy_from_slice(&r);
                    r.len()
                }
                None => 0,
            };
            #[cfg(not(test))]
            let n = match self.sync.as_mut().map(|d| d.read_timeout(&mut buf, 0)) {
                Some(Ok(n)) => n,
                Some(Err(_)) => {
                    self.sync = None; // the main interface notices an unplugged mouse
                    0
                }
                None => 0,
            };
            if n == 0 {
                break;
            }
            let cmd = if self.model.proto == Proto::Gen2 && self.dongle { buf[1] & !DONGLE_MASK } else { buf[1] };
            hit |= n > 1 && cmds.contains(&cmd);
        }
        hit
    }

    fn settle(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    /// Reads DPI / stage / polling again (only the proven read frames) and puts them in State when they changed, so a
    /// DPI-button press shows up and later requests start from it. At most every REFRESH_EVERY; a failed read changes
    /// nothing.
    fn refresh_settings(&mut self, cx: &Ctx) {
        if Instant::now() < self.next_refresh || !self.opened() {
            return;
        }
        self.read_groups(false);
        self.reread(cx);
    }

    /// One settings read now (Prime / Gen 2 with the device open; nothing is sent otherwise), put in State when it
    /// differs. None when there is nothing to read or the read failed (State is left as it was).
    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        self.reread_as(cx, false)
    }

    /// `button`: the mouse just reported a DPI / polling change on its sync interface, so a new stage is the DPI button
    /// and pops up now; any other change found (and every change of the timed re-read) is quiet.
    fn reread_as(&mut self, cx: &Ctx, button: bool) -> Option<Settings> {
        if !self.opened() || !matches!(self.model.proto, Proto::Prime | Proto::Gen2) {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let Ok(Some(set)) = self.read_settings() else { return None };
        let old = cx.state().settings;
        if old.as_ref() != Some(&set) {
            let s = set.clone();
            let ev = match old {
                Some(o) if button && o.active_stage != set.active_stage && (1..=set.dpi_count).contains(&set.active_stage) => {
                    Event::DpiButton(set.active_stage)
                }
                // no popup: not changed by the user just now, or found late
                _ => Event::Reread,
            };
            cx.update_event(|st| st.settings = Some(s), ev);
        }
        Some(set)
    }

    fn battery(&mut self, cx: &Ctx, tries: u32) -> Option<Battery> {
        if !self.model.caps.battery || !self.opened() {
            return None;
        }
        let f = battery_req(self.model.proto, self.dongle);
        let r = self.xfer(&f, true, tries).ok()?;
        let mut b = parse_battery(self.model.proto, self.dongle, &r)?;
        let st = cx.state();
        b.charging |= st.cable;
        // no level in this answer: the last known one stays
        Some(b.keep(st.battery.as_ref()))
    }
}

impl Driver for SteelSeries {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            if let Some(n) = self.note.take() {
                cx.update(|s| {
                    if s.error.as_ref() == Some(&n) {
                        s.error = None;
                    }
                });
            }
            return Connect::Absent;
        }
        let cable = present.iter().any(|p| self.model.ids.iter().any(|i| i.0 == *p && !i.1));
        // the mouse on its cable first: it is reached directly even while the dongle is plugged in
        let mut order: Vec<Id> = self.model.ids.iter().copied().filter(|i| present.contains(&i.0)).collect();
        order.sort_by_key(|i| i.1);
        let mut last_err = None;
        for (pid, dongle, name) in order {
            if self.model.proto != Proto::Detect {
                let Some(path) = hid::find_collection(VID, pid, None, USAGE_PAGE, Some(USAGE)) else { continue };
                match hid::Device::open(&path) {
                    Ok(d) => {
                        self.dev = Some(d);
                        // optional: without it the DPI button shows up on the timed re-read, without a popup
                        self.sync = hid::find_collection(VID, pid, None, SYNC_PAGE, None).and_then(|p| hid::Device::open(&p).ok());
                    }
                    Err(e) => {
                        last_err = Some(e);
                        continue;
                    }
                }
            }
            self.pid = Some(pid);
            self.dongle = dongle;
            self.note = None;
            self.present = present;
            self.held.clear();
            self.table = None;
            self.saved = false;
            self.next_refresh = Instant::now() + REFRESH_EVERY; // read_all reads them right after connecting
            let caps = self.model.caps;
            let limits = limits_for(self.model.proto, dongle);
            // the Prime is a wired mouse without any battery
            let battery_none = self.model.proto == Proto::Prime;
            cx.update(|s| {
                if s.limits != limits {
                    s.limits = limits;
                }
                s.battery_none = battery_none;
                s.connected = true;
                s.responding = false;
                s.cable = cable;
                s.mode = Some(if dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                s.error = None;
                s.firmware = Some(Firmware {
                    name: format!("SteelSeries {name}"),
                    receiver: String::new(),
                    mouse: format!("{pid:04X}"),
                    model: format!("SteelSeries {name}"),
                    max_dpi: caps.dpi_max,
                });
            });
            return Connect::Ok;
        }
        match last_err {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                Connect::Failed
            }
            None => {
                // a PID of this model (no other model's or driver's: `ids_are_consistent`) is plugged in but has no
                // vendor collection: say so instead of a silent "not connected"
                let why = no_config_note(self.model.caps.name, &present);
                self.note = Some(why.clone());
                cx.update(|s| s.error = Some(why));
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.sync = None;
        self.pid = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if self.model.proto == Proto::Detect {
            // nothing is sent: the mouse is shown (name, cable/dongle) and caps.settings = false hides the controls
            cx.update(|s| {
                s.responding = true;
                s.error = None;
            });
            return;
        }
        let bat = self.battery(cx, 2);
        let mut set = self.read_settings();
        let mut buttons = None;
        if let Ok(Some(st)) = &mut set {
            // the mouse answers: now the rest, which an older firmware may not have
            self.read_groups(true);
            self.table = self.read_table().ok();
            buttons = self.table.as_deref().map(decode_buttons);
            let lod = st.extras.get("lod").map(|l| *l as u8).filter(|_| self.model.proto == Proto::Gen2);
            st.extras = extras_of(self.model.caps, &self.held, lod);
        }
        cx.update(|s| {
            if set.is_ok() {
                s.buttons = buttons;
            }
            if bat.is_some() {
                s.battery = bat.clone();
            }
            match set {
                Ok(Some(set)) => {
                    s.settings = Some(set);
                    s.responding = true;
                    s.error = None;
                }
                // battery-only models answer through their battery read
                Ok(None) => s.responding = bat.is_some(),
                Err(e) => {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            }
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.model.proto == Proto::Prime {
            // no battery, so the worker never calls refresh_model for it: its battery tick (only while the settings
            // are known) is where the Prime's settings re-read runs. Still None: there is no battery to show.
            self.refresh_settings(cx);
            return None;
        }
        self.battery(cx, 1)
    }

    /// Battery tick while the mouse answers (Gen 2): the DPI button may have changed the stage, read the settings again.
    fn refresh_model(&mut self, cx: &Ctx) {
        self.refresh_settings(cx);
    }

    /// Before a one-field change: the DPI button may have changed the stage since the last read (its events are not
    /// heard), so read the mouse now with the same proven read frames and start from that. Battery-only and detect-only
    /// models have no settings read and send nothing (None: the worker uses State); a failed read is an error.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() || !matches!(self.model.proto, Proto::Prime | Proto::Gen2) {
            return Ok(None);
        }
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// "Simpan permanen di mouse" (beta), GG's `save_to_flash` after a deploy. The mouse is read again first: when it
    /// holds anything other than what the window shows, nothing is saved and State shows the mouse. What it holds is
    /// backed up, then the one save frame goes out (Gen 2: its reply must say no error).
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        let Some((frame, wait)) = self.model.save_frame(self.dongle) else {
            return Err(if self.model.proto == Proto::Gen2 {
                "Simpan permanen hanya lewat kabel USB untuk mouse ini. Colok kabelnya, lalu coba lagi.".into()
            } else {
                "Mouse ini tidak punya simpan permanen.".into()
            });
        };
        if !self.opened() {
            return Err("Mouse tidak terhubung.".into());
        }
        let (set, buttons) = self.read_everything().map_err(|e| format!("baca mouse gagal, tidak ada yang disimpan: {e}"))?;
        let st = cx.state();
        if st.settings.as_ref() != Some(&set) || st.buttons != buttons {
            cx.update(|s| {
                s.settings = Some(set);
                s.buttons = buttons;
            });
            return Err("Isi mouse beda dengan yang tampil, jadi belum disimpan. Cek lagi lalu simpan.".into());
        }
        self.saved = false; // a copy of exactly what is saved, even if one was made earlier
        self.backup()?;
        self.saving = true;
        let r = self.xfer(frame, self.model.proto == Proto::Gen2, 1);
        self.saving = false;
        let r = r.map_err(|e| format!("simpan permanen gagal: {e}"))?;
        self.settle(wait);
        match (self.model.proto, r.get(2)) {
            (Proto::Gen2, Some(0)) | (Proto::Prime, _) => Ok(()),
            (_, e) => Err(format!("mouse menolak simpan permanen (kode {e:?})")),
        }
    }

    /// Nothing to handle: DPI-button and battery events arrive on GG's separate sync interface (0xFFC1), which we do
    /// not open. Draining our own interface notices an unplugged mouse.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        if self.sync_said_settings() {
            self.reread_as(cx, true);
        }
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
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

    /// `new` is a full target (one-field changes were built from `fresh_settings`): read the mouse, then write only
    /// the fields where `new` differs from that read, and read back.
    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        let m = self.model;
        let (frames, cur) = match m.proto {
            Proto::Prime => {
                let (d, l) = self.read_prime().map_err(|e| format!("baca setting gagal: {e}"))?;
                let cur = self.with_prime(&d, l);
                fill_stages(&cur, &mut new, |i| d.units[i] * P_UNIT, |v| v > 0);
                check_settings(m.caps, m.caps.dpi_max, &new, &cur)?;
                (plan_prime(&d, &cur, &new), cur)
            }
            Proto::Gen2 => {
                let (d, r) = self.read_gen2().map_err(|e| format!("baca setting gagal: {e}"))?;
                let cur = self.with_gen2(&d, r);
                fill_stages(&cur, &mut new, |i| d.x(i), gen2_dpi_ok);
                check_settings(m.caps, m.caps.dpi_max, &new, &cur)?;
                let frames = plan_gen2(&d, r, self.dongle, &cur, &new)?;
                if frames.iter().any(|f| f[0] & !DONGLE_MASK == G_RATE && f[1] == 0 && f[1] != r.0) {
                    self.check_4000()?;
                }
                (frames, cur)
            }
            _ => return Err("Mouse SteelSeries ini belum mendukung atur DPI/polling di Wispmouse.".into()),
        };
        for f in &frames {
            // GG reads the Gen 2's reply to these writes and ignores the Prime's; the read-back below decides
            self.xfer(f, false, 1).map_err(|e| format!("tulis setting gagal: {e}"))?;
            if m.proto == Proto::Gen2 && f[0] & !DONGLE_MASK == G_RATE {
                self.settle(300); // GG: "sleep 300ms for device to take effect"
            }
        }
        let groups = self.apply_groups(&cur, &new);
        let after = self.read_settings().map_err(|e| format!("read-back gagal: {e}"))?;
        let stored = |a: &Settings| new.extras.iter().all(|(k, v)| cur.extras.get(k) == Some(v) || a.extras.get(k) == Some(v));
        // low-power mode has its own polling: while it is being changed the mouse may report that one
        let power = ["low_power", "low_power_rate", "low_power_auto"].iter().any(|k| cur.extras.get(*k) != new.extras.get(*k));
        let mut want = new.clone();
        if let (Some(a), true) = (&after, power && new.rate_idx == cur.rate_idx) {
            want.rate_idx = a.rate_idx;
        }
        let ok = after.as_ref().is_some_and(|a| read_back_ok(a, &want) && stored(a));
        self.next_refresh = Instant::now() + REFRESH_EVERY; // just read back
        cx.update(|s| {
            if after.is_some() {
                s.settings = after;
            }
            s.responding = true;
            s.error = None;
        });
        groups?;
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }

    /// The whole table is read, the changed slots replaced, written and read back; on a mismatch the old one goes back.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let old = self.read_table().map_err(|e| format!("baca tombol gagal: {e}"))?;
        self.table = Some(old.clone());
        let held = decode_buttons(&old);
        if cx.state().buttons != Some(held) {
            // the window (and `new`) started from something else
            cx.update(|s| s.buttons = Some(held));
            return Err(STALE.into());
        }
        let want = patch_buttons(&old, self.model.caps.onboard.remappable, &new)?;
        if want == old {
            return Ok(());
        }
        self.backup()?;
        let mut now = self.write_table(&want);
        if now.as_ref() != Ok(&want) {
            self.settle(300);
            now = self.read_table(); // once more before calling it failed
        }
        let done = now.as_ref() == Ok(&want);
        let holds = if done { Ok(want) } else { self.write_table(&old).or_else(|_| self.read_table()) };
        if let Ok(t) = holds {
            cx.update(|s| s.buttons = Some(decode_buttons(&t)));
            self.table = Some(t);
        }
        match now {
            Ok(_) if done => Ok(()),
            Ok(_) => Err("read-back tidak cocok dengan yang ditulis".into()),
            Err(e) => Err(format!("tulis tombol gagal: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Frames byte for byte as GG's structs lay them out (prime_base / aerox_3_wireless_gen2_shared .edevice), and as
    /// rivalcfg's Prime tests send them (`61 01 00 02 00`, `5D 01..04`).
    #[test]
    fn frames_match_gg() {
        assert_eq!(hex(&prime_dpi(1, 0, [2, 0, 0, 0, 0])), "61 01 00 02 00 00 00 00 00 00 00 00 00");
        assert_eq!(hex(&prime_dpi(4, 0, [10, 50, 221, 360, 0])), "61 04 00 0A 00 32 00 DD 00 68 01 00 00");
        assert_eq!(hex(&prime_rate(1)), "5D 01");
        assert_eq!(hex(&prime_rate(4)), "5D 04");
        let mut st = [0u8; 25];
        st[..5].copy_from_slice(&[0x20, 0x03, 0x20, 0x03, 0x00]); // 800 x 800, lift-off 0
        st[5..10].copy_from_slice(&[0x40, 0x06, 0x40, 0x06, 0x00]); // 1600
        assert_eq!(
            hex(&gen2_dpi(false, 2, 1, &st)),
            "2D 02 01 20 03 20 03 00 40 06 40 06 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00"
        );
        assert_eq!(hex(&gen2_dpi(true, 2, 1, &st)[..3]), "6D 02 01");
        assert_eq!(hex(&gen2_rate(false, 2, 2)), "2B 02 02");
        assert_eq!(hex(&gen2_rate(true, 0, 2)), "6B 00 02");
        assert_eq!(hex(&battery_req(Proto::Gen2, true)), "92");
        assert_eq!(hex(&battery_req(Proto::Battery, true)), "D2");
        assert_eq!(hex(&battery_req(Proto::Battery, false)), "92");
    }

    #[test]
    fn whitelist() {
        // reads and the setting writes only; never save (0x11/0x59), firmware, pairing, buttons, lighting
        for cmd in [0x11u8, 0x51, 0x59, 0x90, 0x10, 0x21, 0x2A, 0x2C, 0xBB, 0xBC, 0x9B, 0x00, 0xFF] {
            for m in [&PRIME, &PRIME_PLUS, &AEROX3_GEN2, &WIRELESS, &OTHER] {
                for dongle in [false, true] {
                    assert!(!m.allowed(&[cmd], dongle), "{} {cmd:02X}", m.caps.id);
                    assert!(!m.allowed(&[cmd, 0], dongle), "{} {cmd:02X}", m.caps.id);
                }
            }
        }
        assert!(PRIME.allowed(&prime_rate(1), false) && !PRIME.allowed(&prime_rate(0), false) && !PRIME.allowed(&prime_rate(5), false));
        assert!(PRIME.allowed(&[P_READ_DPI], false) && !PRIME.allowed(&[P_READ_DPI], true));
        assert!(PRIME.allowed(&prime_dpi(2, 1, [8, 16, 0, 0, 0]), false));
        assert!(!PRIME.allowed(&prime_dpi(2, 2, [8, 16, 0, 0, 0]), false), "active stage beyond count");
        assert!(!PRIME.allowed(&prime_dpi(2, 0, [8, 0, 0, 0, 0]), false), "used stage at 0");
        assert!(!PRIME.allowed(&prime_dpi(1, 0, [0x169, 0, 0, 0, 0]), false), "above 18000");
        // Gen 2: no rate code outside GG's lists (no 8000 Hz), dongle mask must match the path
        assert!(AEROX3_GEN2.allowed(&gen2_rate(true, 0, 2), true));
        assert!(!AEROX3_GEN2.allowed(&gen2_rate(true, 6, 2), true));
        assert!(!AEROX3_GEN2.allowed(&gen2_rate(false, 0, 1), false), "wired 2000 Hz does not exist");
        assert!(!AEROX3_GEN2.allowed(&gen2_rate(false, 0, 2), true), "cable frame through the dongle");
        let mut st = [0u8; 25];
        st[..4].copy_from_slice(&[0x20, 0x03, 0x20, 0x03]);
        assert!(AEROX3_GEN2.allowed(&gen2_dpi(true, 1, 0, &st), true));
        st[0] = 0x21; // 801 DPI
        assert!(!AEROX3_GEN2.allowed(&gen2_dpi(true, 1, 0, &st), true));
        // battery-only and detect-only models send nothing else
        assert!(WIRELESS.allowed(&[0xD2], true) && !WIRELESS.allowed(&[0x92], true) && !WIRELESS.allowed(&[G_READ_DPI], false));
        assert!(!OTHER.allowed(&[0x92], false));
    }

    #[test]
    fn prime_read_modify_write() {
        // reply 00 count active u16 x5: 400 / 800 / 1600, stage 2 active
        let r = [0, 3, 1, 8, 0, 16, 0, 32, 0, 0, 0, 0, 0];
        let d = parse_prime_dpi(&r).unwrap();
        let s = settings_prime(&d, parse_prime_rate(&[0, 1]).unwrap());
        assert_eq!((s.dpi_count, s.active_stage, s.dpi, s.rate_idx), (3, 2, crate::protocol::stages([400, 800, 1600]), 4));
        assert!(plan_prime(&d, &s, &s).is_empty());
        let mut n = s.clone();
        n.dpi[2] = 18000;
        n.rate_idx = 1;
        let f = plan_prime(&d, &s, &n);
        assert_eq!(f.iter().map(|f| hex(f)).collect::<Vec<_>>(), ["61 03 01 08 00 10 00 68 01 00 00 00 00", "5D 04"]);
        assert!(f.iter().all(|f| PRIME.allowed(f, false)));
        // a reply that echoes a command byte or is out of range is not taken as settings
        assert!(parse_prime_dpi(&[0, 0xE1, 3, 8, 0, 16, 0, 32, 0, 0, 0, 0, 0]).is_none());
        assert!(parse_prime_rate(&[0, 0xDD]).is_none());
    }

    #[test]
    fn gen2_read_modify_write() {
        let mut r = vec![0u8, 0xAD, 2, 0];
        r.extend_from_slice(&[0x20, 0x03, 0x58, 0x02, 0x00]); // 800 x 600 (independent x/y), lift-off 0
        r.extend_from_slice(&[0x40, 0x06, 0x40, 0x06, 0x01]); // 1600, lift-off 1
        r.extend_from_slice(&[0u8; 15]);
        let d = parse_gen2_dpi(&r).unwrap();
        let rate = parse_gen2_rate(&[0, 0xAB, 0, 2]).unwrap(); // 4000 Hz wireless, 1000 Hz wired
        let s = settings_gen2(&d, rate, true);
        assert_eq!((s.dpi[0], s.dpi[1], s.active_stage, s.rate_idx), (800, 1600, 1, 6));
        assert_eq!(settings_gen2(&d, rate, false).rate_idx, 4);
        // stage 2 -> 3200: stage 1 (x != y) and both lift-off bytes stay as read
        let mut n = s.clone();
        n.dpi[1] = 3200;
        let f = plan_gen2(&d, rate, true, &s, &n).unwrap();
        assert_eq!(
            hex(&f[0]),
            "6D 02 00 20 03 58 02 00 80 0C 80 0C 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00"
        );
        assert!(AEROX3_GEN2.allowed(&f[0], true));
        // polling: the dongle changes only the wireless rate, the cable only the wired one and never above 1000 Hz
        let mut p = s.clone();
        p.rate_idx = 5; // 2000
        assert_eq!(hex(&plan_gen2(&d, rate, true, &s, &p).unwrap()[0]), "6B 01 02");
        let c = settings_gen2(&d, rate, false);
        let mut p = c.clone();
        p.rate_idx = 1; // 125
        assert_eq!(hex(&plan_gen2(&d, rate, false, &c, &p).unwrap()[0]), "2B 00 05");
        p.rate_idx = 5;
        assert!(plan_gen2(&d, rate, false, &c, &p).is_err());
        assert!(!CAPS_GEN2.rates_hz.contains(&8000));
    }

    /// The DPI button moved the Prime from stage 1 to stage 3 behind our back (State still says 1). SetRate starts
    /// from the fresh read (`fresh_settings`), so only the polling is written, not stage 1 back.
    #[test]
    fn one_field_change_from_fresh_read() {
        let r = [0, 3, 2, 8, 0, 16, 0, 32, 0, 0, 0, 0, 0]; // mouse now: stage 3 active
        let d = parse_prime_dpi(&r).unwrap();
        let cur = settings_prime(&d, 1); // 1000 Hz; what fresh_settings returns
        // SetRate(1) = 125 Hz, built from the fresh read
        let mut new = cur.clone();
        new.rate_idx = 1;
        assert_eq!(plan_prime(&d, &cur, &new).iter().map(|f| hex(f)).collect::<Vec<_>>(), ["5D 04"]);
        // SetStage(2): only the stage, DPI and rate stay as the mouse has them
        let mut new = cur.clone();
        new.active_stage = 2;
        assert_eq!(plan_prime(&d, &cur, &new).iter().map(|f| hex(f)).collect::<Vec<_>>(), ["61 03 01 08 00 10 00 20 00 00 00 00 00"]);
        // nothing asked for: nothing sent
        assert!(plan_prime(&d, &cur, &cur).is_empty());
    }

    /// A full target (preset, undo, profile and its restore, reset) is written as given, even where the mouse moved
    /// since State was read: undo back to stage 1 / 125 Hz while the DPI button left the mouse on stage 3.
    #[test]
    fn full_target_is_written_as_given() {
        let r = [0, 3, 2, 8, 0, 16, 0, 32, 0, 0, 0, 0, 0];
        let d = parse_prime_dpi(&r).unwrap();
        let cur = settings_prime(&d, 1);
        let mut target = cur.clone();
        target.active_stage = 1;
        target.rate_idx = 1;
        target.dpi[0] = 450;
        assert!(check_settings(&CAPS_PRIME, CAPS_PRIME.dpi_max, &target, &cur).is_ok());
        let f = plan_prime(&d, &cur, &target);
        assert_eq!(f.iter().map(|f| hex(f)).collect::<Vec<_>>(), ["61 03 00 09 00 10 00 20 00 00 00 00 00", "5D 04"]);
        assert!(f.iter().all(|f| PRIME.allowed(f, false)));
        // the read-back is compared with the request itself
        let mut after = target.clone();
        assert!(read_back_ok(&after, &target));
        after.dpi[3] = 999; // past dpi_count: not on the mouse, not compared
        assert!(read_back_ok(&after, &target));
        after.active_stage = 3;
        assert!(!read_back_ok(&after, &target));
        assert!(!read_back_ok(&cur, &target));
    }

    #[test]
    fn full_target_gen2() {
        let mut r = vec![0u8, 0xAD, 2, 1]; // stage 2 active on the mouse
        r.extend_from_slice(&[0x20, 0x03, 0x20, 0x03, 0x00]);
        r.extend_from_slice(&[0x40, 0x06, 0x40, 0x06, 0x00]);
        r.extend_from_slice(&[0u8; 15]);
        let d = parse_gen2_dpi(&r).unwrap();
        let rate = (2, 2);
        let cur = settings_gen2(&d, rate, true);
        // one field (SetRate 4000 Hz) from the fresh read: the polling only
        let mut new = cur.clone();
        new.rate_idx = 6;
        assert_eq!(plan_gen2(&d, rate, true, &cur, &new).unwrap().iter().map(|f| hex(f)).collect::<Vec<_>>(), ["6B 00 02"]);
        // a full target with stage 1: the stage is written as given
        new.active_stage = 1;
        let f = plan_gen2(&d, rate, true, &cur, &new).unwrap();
        assert_eq!(f.len(), 2);
        assert_eq!(&hex(&f[0])[..11], "6D 02 00 20");
        assert!(f.iter().all(|f| AEROX3_GEN2.allowed(f, true)));
    }

    /// Battery-only / detect-only models (and a closed device) have no settings read: fresh_settings sends nothing
    /// and gives None, so the worker uses State.
    #[test]
    fn fresh_settings_without_read() {
        use std::sync::{Arc, Mutex};
        let cx = Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) };
        for m in [&WIRELESS, &OTHER, &PRIME, &AEROX3_GEN2] {
            let mut d = SteelSeries::new(m);
            assert_eq!(d.fresh_settings(&cx), Ok(None));
        }
        assert!(cx.state().settings.is_none());
    }

    /// Prime replies have no command byte: a late DPI reply must not be taken as the polling reply (it parses as one
    /// whenever the mouse has 1..4 stages), and a polling reply never as the DPI reply.
    #[test]
    fn prime_replies_are_matched_by_content() {
        let mut dpi_reply = vec![0u8, 3, 0, 8, 0, 16, 0, 32, 0, 0, 0, 0, 0];
        dpi_reply.resize(64, 0);
        let mut rate_reply = vec![0u8, 2];
        rate_reply.resize(64, 0);
        assert!(parse_prime_rate(&dpi_reply).is_some(), "the trap: a DPI reply reads as polling level 3");
        assert!(answers(Proto::Prime, &[P_READ_DPI], &dpi_reply));
        assert!(!answers(Proto::Prime, &[P_READ_RATE], &dpi_reply));
        assert!(answers(Proto::Prime, &[P_READ_RATE], &rate_reply));
        assert!(!answers(Proto::Prime, &[P_READ_DPI], &rate_reply));
        // anything else with byte 0 == 0 is not a reply
        assert!(!answers(Proto::Prime, &[P_READ_DPI], &[0u8; 64]));
        assert!(!answers(Proto::Prime, &[P_READ_RATE], &[0u8; 64]));
        assert!(!answers(Proto::Prime, &prime_rate(1), &rate_reply));

        // the reply loop skips what does not answer and keeps waiting for what does
        let fake = |q: &mut std::collections::VecDeque<Vec<u8>>, b: &mut [u8]| -> Result<usize, String> {
            Ok(q.pop_front().map_or(0, |r| {
                b[..r.len()].copy_from_slice(&r);
                r.len()
            }))
        };
        let mut q: std::collections::VecDeque<Vec<u8>> = [dpi_reply.clone(), vec![0u8; 64], rate_reply.clone()].into();
        let got = wait_reply(&mut |b, _| fake(&mut q, b), Proto::Prime, &[P_READ_RATE], REPLY_WAIT).unwrap();
        assert_eq!(got, Some(rate_reply.clone()));
        // only a late DPI reply: no answer, not a wrong one
        let mut q: std::collections::VecDeque<Vec<u8>> = [dpi_reply.clone()].into();
        assert_eq!(wait_reply(&mut |b, _| fake(&mut q, b), Proto::Prime, &[P_READ_RATE], REPLY_WAIT).unwrap(), None);
        // drain empties what is waiting
        let mut q: std::collections::VecDeque<Vec<u8>> = [dpi_reply.clone(), rate_reply.clone()].into();
        drain(&mut |b, _| fake(&mut q, b), Duration::ZERO).unwrap();
        assert!(q.is_empty());
    }

    #[test]
    fn battery() {
        assert_eq!(parse_battery(Proto::Gen2, true, &[0, 0x92, 1, 77]), Some(Battery { percent: Some(77), charging: true, ..Battery::now() }));
        assert_eq!(parse_battery(Proto::Gen2, true, &[0, 0x92, 0xFF, 0xFF]), None);
        // older wireless: status 0x95 = charging, level 21 -> 100 %; 0x0B -> 50 %; 0x40 = mouse not reached
        assert_eq!(parse_battery(Proto::Battery, true, &[0, 0xD2, 0x95]), Some(Battery { percent: Some(100), charging: true, ..Battery::now() }));
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x0B]), Some(Battery { percent: Some(50), charging: false, ..Battery::now() }));
        assert_eq!(parse_battery(Proto::Battery, true, &[0, 0x40, 0x0B]), None);
        // audit B (steelseries 452): level 0 / 1 is no level, not 0 %; level 2 is the lowest real one (5 %)
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x00]), Some(Battery { percent: None, charging: false, ..Battery::now() }));
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x81]), Some(Battery { percent: None, charging: true, ..Battery::now() }));
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x02]), Some(Battery { percent: Some(5), charging: false, ..Battery::now() }));
    }

    /// What the battery tick reads by itself is an Event::Reread (no popup, no history), only when something changed.
    #[test]
    fn battery_tick_reread_is_quiet() {
        use std::sync::{Arc, Mutex};
        for (model, dongle) in [(&PRIME, false), (&AEROX3_GEN2, true)] {
            let (mut d, mut cx) = sim_mouse(model, dongle);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = seen.clone();
            cx.on_event = Box::new(move |_, e| log.lock().unwrap().push(matches!(e, Event::Reread)));
            let tick = |d: &mut SteelSeries| {
                d.next_refresh = Instant::now();
                if model.proto == Proto::Prime { assert!(d.read_battery(&cx).is_none()) } else { d.refresh_model(&cx) }
            };
            tick(&mut d);
            assert!(seen.lock().unwrap().is_empty(), "nothing changed");
            d.sim.as_mut().unwrap().dpi[1] = 1; // the DPI button: stage 2
            tick(&mut d);
            assert_eq!(cx.state().settings.unwrap().active_stage, 2, "{}", model.caps.id);
            assert_eq!(*seen.lock().unwrap(), [true]);
            // the same for the read before a change from the window
            d.sim.as_mut().unwrap().dpi[1] = 0;
            assert_eq!(d.fresh_settings(&cx).unwrap().unwrap().active_stage, 1);
            assert_eq!(*seen.lock().unwrap(), [true, true]);
        }
    }

    /// The DPI button reported on the sync interface pops up right away; a report of anything else, or one found by
    /// the timed re-read, does not.
    #[test]
    fn dpi_button_pops_up_at_once() {
        use std::sync::{Arc, Mutex};
        for (model, dongle, cmd) in [(&PRIME, false, 0xE1u8), (&AEROX3_GEN2, true, 0xAD | 0x40)] {
            let (mut d, mut cx) = sim_mouse(model, dongle);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = seen.clone();
            cx.on_event = Box::new(move |_, e| {
                log.lock().unwrap().push(match e {
                    Event::DpiButton(n) => n,
                    Event::Reread => 0,
                    _ => 99,
                })
            });
            d.sim.as_mut().unwrap().dpi[1] = 1; // stage 2
            d.sim.as_mut().unwrap().sync.push_back(vec![0, 0x92, 1, 50]); // battery: not a DPI report
            d.pump(&cx);
            assert!(seen.lock().unwrap().is_empty(), "{}", model.caps.id);
            d.sim.as_mut().unwrap().sync.push_back(vec![0, cmd, 1]);
            d.pump(&cx);
            assert_eq!(*seen.lock().unwrap(), [2], "{}", model.caps.id);
            assert_eq!(cx.state().settings.unwrap().active_stage, 2);
            // a report with nothing new: no popup
            d.sim.as_mut().unwrap().sync.push_back(vec![0, cmd, 1]);
            d.pump(&cx);
            assert_eq!(*seen.lock().unwrap(), [2]);
        }
    }

    /// "Simpan permanen di mouse": the one GG frame per model, only from save_to_mouse, only when the mouse holds what
    /// the window shows, after a backup; never through the Gen 2's dongle.
    #[test]
    fn save_to_mouse() {
        for (model, frame) in [(&PRIME, "59 00"), (&PRIME_PLUS, "59 00"), (&AEROX3_GEN2, "11 00")] {
            let (mut d, cx) = sim_mouse(model, false);
            let dir = d.sim.as_ref().unwrap().dir.join("mouse-backup");
            assert!(model.caps.onboard.save_permanent);
            // never through the whitelist of the other paths
            assert!(!model.allowed(&[0x59, 0], false) && !model.allowed(&[0x11, 0], false) && !model.allowed(&[0x51, 0], true));
            assert!(d.xfer(&[0x59, 0], false, 1).is_err() && d.xfer(&[0x11, 0], true, 1).is_err());
            assert_eq!(d.save_to_mouse(&cx), Ok(()), "{}", model.caps.id);
            assert_eq!(sent(&mut d), [frame]);
            assert_eq!(d.sim.as_ref().unwrap().flash, 1);
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "a backup first");
            assert!(!d.saving);
            // changed behind the window's back: State shows the mouse, nothing saved
            d.sim.as_mut().unwrap().dpi[1] = 1;
            assert!(d.save_to_mouse(&cx).unwrap_err().contains("beda"));
            assert!(sent(&mut d).is_empty());
            assert_eq!(cx.state().settings.unwrap().active_stage, 2);
            assert_eq!(d.save_to_mouse(&cx), Ok(()));
            assert_eq!(sent(&mut d), [frame]);
        }
        // a Gen 2 that answers with an error code
        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, false);
        d.sim.as_mut().unwrap().flash_err = 3;
        assert!(d.save_to_mouse(&cx).unwrap_err().contains("kode"));
        // the Gen 2 through its dongle, and the mice without the command: nothing is sent
        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, true);
        assert!(d.save_to_mouse(&cx).unwrap_err().contains("kabel"));
        assert!(sent(&mut d).is_empty() && d.sim.as_ref().unwrap().flash == 0);
        for m in [&WIRELESS, &OTHER] {
            assert!(!m.caps.onboard.save_permanent && m.save_frame(false).is_none() && m.save_frame(true).is_none());
        }
        assert!(PRIME.save_frame(true).is_none());
    }

    #[test]
    fn no_config_note_names_the_id() {
        let n = no_config_note("Aerox 3 Wireless Gen 2", &[0x1838]);
        assert!(n.contains("(1038:1838)") && n.contains("tidak ditemukan"), "{n}");
    }

    #[test]
    fn ids_are_consistent() {
        let all = [&PRIME, &PRIME_PLUS, &AEROX3_GEN2, &WIRELESS, &OTHER];
        let mut seen = Vec::new();
        for m in all {
            let from_ids: Vec<(u16, u16)> = m.ids.iter().map(|i| (VID, i.0)).collect();
            assert_eq!(m.caps.usb_ids, &from_ids[..], "{}", m.caps.id);
            for i in m.ids {
                assert!(!seen.contains(&i.0), "PID {:04X} twice", i.0);
                seen.push(i.0);
            }
            assert_eq!(m.caps.buttons, matches!(m.proto, Proto::Prime | Proto::Gen2));
            assert!(!m.caps.macros && !m.caps.onboard_autoclick && !m.caps.reset && !m.caps.verified);
        }
        assert!(OTHER.ids.contains(&(0x1824, false, "Rival 3")));
    }

    /// Caps DPI / stages agree with the whitelist and the planners: every value check_settings lets through is
    /// written and allowed, the boundaries are refused by both.
    #[test]
    fn caps_match_whitelist() {
        let r = [0, 5, 0, 8, 0, 16, 0, 32, 0, 64, 0, 0x68, 0x01]; // 5 stages (the most a Prime holds)
        let d = parse_prime_dpi(&r).unwrap();
        let cur = settings_prime(&d, 1);
        assert_eq!(cur.dpi_count, CAPS_PRIME.max_stages);
        for v in 0..=CAPS_PRIME.dpi_max + 100 {
            let mut n = cur.clone();
            n.dpi[0] = v;
            let caps_ok = check_settings(&CAPS_PRIME, CAPS_PRIME.dpi_max, &n, &cur).is_ok();
            let wire_ok = caps_ok && plan_prime(&d, &cur, &n).iter().all(|f| PRIME.allowed(f, false));
            assert_eq!(caps_ok, v != 0 && v % 50 == 0 && v <= 18000, "prime {v}");
            assert_eq!(caps_ok, wire_ok, "prime {v}");
        }
        assert!(parse_prime_dpi(&[0, 6, 0, 8, 0, 16, 0, 32, 0, 64, 0, 1, 0]).is_none()); // no 6th stage

        let mut g = vec![0u8, 0xAD, 5, 0];
        for _ in 0..5 {
            g.extend_from_slice(&[0x20, 0x03, 0x20, 0x03, 0x00]);
        }
        let d = parse_gen2_dpi(&g).unwrap();
        let rate = (0, 2);
        let cur = settings_gen2(&d, rate, true);
        assert_eq!(cur.dpi_count, CAPS_GEN2.max_stages);
        for v in 0..=CAPS_GEN2.dpi_max + 100 {
            let mut n = cur.clone();
            n.dpi[4] = v;
            let caps_ok = check_settings(&CAPS_GEN2, CAPS_GEN2.dpi_max, &n, &cur).is_ok();
            let wire_ok = caps_ok && plan_gen2(&d, rate, true, &cur, &n).unwrap().iter().all(|f| AEROX3_GEN2.allowed(f, true));
            assert_eq!(caps_ok, v != 0 && v % 50 == 0 && v <= 26000, "gen2 {v}");
            assert_eq!(caps_ok, wire_ok, "gen2 {v}");
        }
        assert_eq!((CAPS_BATTERY.max_stages, CAPS_DETECT.max_stages), (0, 0));
    }

    /// Gen 2 on its cable: State.limits lists exactly the rates plan_gen2 writes there; the dongle takes all caps rates.
    #[test]
    fn gen2_cable_limits() {
        let mut g = vec![0u8, 0xAD, 1, 0, 0x20, 0x03, 0x20, 0x03, 0x00];
        g.extend_from_slice(&[0u8; 20]);
        let d = parse_gen2_dpi(&g).unwrap();
        let rate = (0, 2);
        let hz = limits_for(Proto::Gen2, false).unwrap().rates_hz.unwrap();
        assert_eq!(hz, [125, 250, 500, 1000]);
        for dongle in [false, true] {
            let cur = settings_gen2(&d, rate, dongle);
            for (i, f) in CAPS_GEN2.rates_hz.iter().enumerate() {
                let mut n = cur.clone();
                n.rate_idx = i as u8 + 1;
                let ok = plan_gen2(&d, rate, dongle, &cur, &n).is_ok_and(|fs| fs.iter().all(|f| AEROX3_GEN2.allowed(f, dongle)));
                assert_eq!(ok, dongle || hz.contains(f), "{f} Hz dongle {dongle}");
            }
        }
        assert_eq!(limits_for(Proto::Gen2, true), None);
        assert_eq!(limits_for(Proto::Prime, false), None);
        assert!(hz.iter().all(|h| CAPS_GEN2.rates_hz.contains(h)));
    }

    // ---------- buttons and groups ----------

    /// A mouse in memory: answers the read frames and stores the writes, as GG's structs lay them out.
    pub struct Sim {
        pub dir: std::path::PathBuf,
        gen2: bool,
        dongle: bool,
        dpi: Vec<u8>,
        rate: Vec<u8>,
        buttons: Vec<u8>,
        groups: BTreeMap<Group, Vec<u8>>,
        stability: u8,
        sent: Vec<Vec<u8>>,
        /// The next N writes are accepted but change nothing.
        deaf: u32,
        /// Reports waiting on the sync interface.
        pub sync: std::collections::VecDeque<Vec<u8>>,
        /// Save-to-flash frames taken, and the error code a Gen 2 answers them with.
        pub flash: u32,
        pub flash_err: u8,
    }

    impl Sim {
        pub fn xfer(&mut self, f: &[u8], want_reply: bool) -> Result<Vec<u8>, String> {
            let cmd = if self.gen2 && self.dongle && f[0] & 0x80 == 0 { f[0] & !DONGLE_MASK } else { f[0] };
            let reply = |head: &[u8], d: &[u8]| {
                let mut r = [head, d].concat();
                r.resize(64, 0);
                Ok(r)
            };
            if f == G_SAVE && self.gen2 || f == P_SAVE && !self.gen2 {
                self.sent.push(f.to_vec());
                self.flash += 1;
                return if want_reply { reply(&[0, f[0], self.flash_err], &[]) } else { Ok(Vec::new()) };
            }
            if want_reply {
                if let Some((g, d)) = self.groups.iter().find(|(g, _)| g.read() == f) {
                    let head: &[u8] = match (self.gen2, f) {
                        (false, _) => &[0],
                        (true, [0x97, t]) => &[0, 0x97, *t],
                        _ => &[0, f[0]],
                    };
                    let r: Result<Vec<u8>, String> = reply(head, d);
                    assert_eq!(g.parse(r.as_ref().unwrap()).as_ref(), Some(d));
                    return r;
                }
                return match f[0] {
                    G_READ_DPI | G_READ_RATE | G_READ_BUTTONS | G_READ_STABILITY if self.gen2 => {
                        let d = match f[0] {
                            G_READ_DPI => self.dpi.clone(),
                            G_READ_RATE => self.rate.clone(),
                            G_READ_BUTTONS => self.buttons.clone(),
                            _ => vec![self.stability, 0],
                        };
                        reply(&[0, f[0]], &d)
                    }
                    P_READ_DPI if !self.gen2 => reply(&[0], &self.dpi),
                    P_READ_RATE if !self.gen2 => reply(&[0], &self.rate),
                    P_READ_BUTTONS if !self.gen2 => {
                        let mut r = [&[0u8], &self.buttons[..]].concat();
                        r.resize(643, 0); // `(chunk HIDFEATURE 643 ..)`
                        Ok(r)
                    }
                    _ => Err("mouse tidak menjawab".into()),
                };
            }
            self.sent.push(f.to_vec());
            if self.deaf > 0 {
                self.deaf -= 1;
                return Ok(Vec::new());
            }
            match cmd {
                G_DPI | P_DPI => self.dpi = f[1..].to_vec(),
                G_RATE | P_RATE => self.rate = f[1..].to_vec(),
                G_BUTTONS | P_BUTTONS => self.buttons = f[1..].to_vec(),
                _ => {
                    let g = *self.groups.keys().find(|g| g.writes(f, self.dongle)).expect("unknown write");
                    let head = if f[0] & !DONGLE_MASK == 0x17 { 2 } else { 1 };
                    self.groups.insert(g, f[head..head + g.size()].to_vec());
                }
            }
            Ok(Vec::new())
        }
    }

    impl Drop for Sim {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    const ROW: fn(u8) -> [u8; 5] = |f| [f, 0, 0, 0, 0];

    fn sim_mouse(model: &'static Model, dongle: bool) -> (SteelSeries, Ctx) {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::{Arc, Mutex};
        static N: AtomicU32 = AtomicU32::new(0);
        let gen2 = model.proto == Proto::Gen2;
        let dir = std::env::temp_dir().join(format!("wisp-ss-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let mut groups = BTreeMap::new();
        for g in model.groups {
            let d: Vec<u8> = match g {
                Group::Light => vec![15, 8, 0, 0, 0x30, 0x75, 0, 0], // dims after 30 s
                Group::Power => vec![0, 5, 0xE0, 0x93, 0x04, 0, 0, 20], // sleeps after 5 min
                Group::Scroll => vec![0, 200, 0],
                Group::Snap => vec![0],
                Group::Rotation => vec![0, 0, 0, 0, 0],
                Group::Accel => [vec![0], [10, 0, 100, 0].repeat(10)].concat(),
                Group::WheelLight => vec![0, 1],
                Group::LiftOn => vec![0],
                Group::Lift => vec![3],
                Group::Oled => vec![50],
            };
            groups.insert(*g, d);
        }
        let dpi = if gen2 {
            let mut d = vec![2, 0, 0x20, 0x03, 0x20, 0x03, 0, 0x40, 0x06, 0x40, 0x06, 0];
            d.resize(27, 0);
            d
        } else {
            vec![2, 0, 16, 0, 32, 0, 0, 0, 0, 0, 0, 0]
        };
        let funcs: &[u8] = if gen2 { &[1, 2, 3, 4, 5, 0x30, 0x31, 0x32] } else { &[1, 2, 3, 4, 5, 0x30] };
        let mut d = SteelSeries::new(model);
        d.dongle = dongle;
        d.sim = Some(Sim {
            dir,
            gen2,
            dongle,
            dpi,
            rate: if gen2 { vec![2, 2] } else { vec![1] },
            buttons: funcs.iter().flat_map(|f| ROW(*f)).collect(),
            groups,
            stability: 0,
            sent: Vec::new(),
            deaf: 0,
            sync: Default::default(),
            flash: 0,
            flash_err: 0,
        });
        let cx = Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) };
        d.read_all(&cx);
        (d, cx)
    }

    fn sent(d: &mut SteelSeries) -> Vec<String> {
        std::mem::take(&mut d.sim.as_mut().unwrap().sent).iter().map(|f| hex(f)).collect()
    }

    fn set(d: &mut SteelSeries, cx: &Ctx, changes: &[(&str, u16)]) -> Result<(), String> {
        let mut s = cx.state().settings.unwrap();
        for (k, v) in changes {
            s.extras.insert(k.to_string(), *v);
        }
        d.apply_settings(cx, s)
    }

    /// Records as GG builds them: `code` + `keycodes` of `mouseButton`, `mediaKeyActions` ([usage,0,0,0]) and a
    /// keystroke (modifiers first, then the key).
    #[test]
    fn button_records_match_gg() {
        for (code, rec) in [
            ([0x20u8, 1, 0, 0], [1u8, 0, 0, 0, 0]),
            ([0x20, 2, 0, 0], [2, 0, 0, 0, 0]),
            ([0x20, 4, 0, 0], [3, 0, 0, 0, 0]),
            ([0x20, 8, 0, 0], [4, 0, 0, 0, 0]),
            ([0x20, 16, 0, 0], [5, 0, 0, 0, 0]),
            ([0x21, 0x55, 0, 0], [48, 0, 0, 0, 0]),
            ([0x21, 0x38, 1, 0], [49, 0, 0, 0, 0]),
            ([0x21, 0x38, 0xFF, 0], [50, 0, 0, 0, 0]),
            ([0, 0, 0, 0], [0, 0, 0, 0, 0]),
            ([0x30, 0xE2, 0, 0], [97, 226, 0, 0, 0]),
            ([0x30, 0xE9, 0, 0], [97, 233, 0, 0, 0]),
            ([0x10, 0, 4, 0], [81, 4, 0, 0, 0]),
            ([0x10, 1, 6, 0], [81, 0xE0, 6, 0, 0]),               // Ctrl+C
            ([0x10, 7, 0x4C, 0], [81, 0xE0, 0xE1, 0xE2, 0x4C]),   // Ctrl+Shift+Alt+Del
            ([0x10, 8, 0, 0], [81, 0xE3, 0, 0, 0]),               // Win alone
        ] {
            assert_eq!(encode(&code), Ok(rec), "{code:02X?}");
            assert_eq!(decode(&rec), code, "{rec:02X?}");
        }
        for a in ACTIONS {
            assert_eq!(decode(&encode(&a.code).unwrap()), a.code, "{}", a.label);
        }
        // no Wispmouse code: shown raw, never made up
        for rec in [[6, 0, 0, 0, 0], [0x33, 0, 0, 0, 0], [0x71, 0, 0, 0, 0], [81, 4, 5, 0, 0], [97, 0x83, 1, 0, 0], [81, 0, 0, 0, 0]] {
            assert_eq!(decode(&rec), [RAW_BUTTON, rec[0], rec[1], rec[2]]);
            assert!(encode(&decode(&rec)).is_err());
        }
        assert!(encode(&[0x10, 0x0F, 4, 0]).is_err(), "4 modifiers");
        assert!(encode(&[0x70, 0, 0, 0]).is_err(), "macro");
        assert!(encode(&[0x30, 0x83, 1, 0]).is_err(), "media player is not in GG's list");
        assert!(encode(&[0xF0, 1, 1, 0]).is_err(), "DPI +");
        // old key codes behind a mouse function are GG's habit, not another action
        assert_eq!(decode(&[4, 0xE0, 6, 0, 0]), [0x20, 8, 0, 0]);
    }

    #[test]
    fn button_tables() {
        let g: Vec<Record> = [1, 2, 3, 4, 5, 0x30, 0x31, 0x32].map(ROW).to_vec();
        assert_eq!(decode_buttons(&g), DEFAULT_BUTTONS);
        let mut new = DEFAULT_BUTTONS;
        new[3] = [0x10, 1, 6, 0];
        new[7] = [0x30, 0xEA, 0, 0];
        let t = patch_buttons(&g, GEN2_ONBOARD.remappable, &new).unwrap();
        let f = write_buttons(Proto::Gen2, true, &t);
        assert_eq!(
            hex(&f),
            "6A 01 00 00 00 00 02 00 00 00 00 03 00 00 00 00 51 E0 06 00 00 05 00 00 00 00 30 00 00 00 00 31 00 00 00 00 61 EA 00 00 00"
        );
        assert!(AEROX3_GEN2.allowed(&f, true) && !AEROX3_GEN2.allowed(&f, false) && !PRIME.allowed(&f, false));
        assert_eq!(write_buttons(Proto::Gen2, false, &t)[0], 0x2A);
        // Prime: 5 buttons + the fixed DPI button; the wheel and the DPI button cannot be changed
        let p: Vec<Record> = [1, 2, 3, 4, 5, 0x30].map(ROW).to_vec();
        new[7] = DEFAULT_BUTTONS[7];
        let t = patch_buttons(&p, PRIME_ONBOARD.remappable, &new).unwrap();
        let f = write_buttons(Proto::Prime, false, &t);
        assert_eq!(hex(&f), "5B 01 00 00 00 00 02 00 00 00 00 03 00 00 00 00 51 E0 06 00 00 05 00 00 00 00 30 00 00 00 00");
        assert!(PRIME.allowed(&f, false) && PRIME_PLUS.allowed(&f, false) && !PRIME.allowed(&f, true));
        for slot in [0, 5, 6, 7] {
            let mut n = DEFAULT_BUTTONS;
            n[slot] = [0x20, 4, 0, 0];
            assert!(patch_buttons(&p, PRIME_ONBOARD.remappable, &n).is_err(), "slot {slot}");
        }
        let mut bad = f.clone();
        bad[26] = 0; // DPI button not as GG writes it
        assert!(!PRIME.allowed(&bad, false));
        let mut bad = write_buttons(Proto::Gen2, false, &g);
        assert!(AEROX3_GEN2.allowed(&bad, false));
        bad[1] = 2; // no left click left
        assert!(!AEROX3_GEN2.allowed(&bad, false));
        bad[1] = 0x99; // not a function of GG
        assert!(!AEROX3_GEN2.allowed(&bad, false));
        // swapped for the left hand: right stays the only left click
        let mut l = g.clone();
        (l[0], l[1]) = (ROW(2), ROW(1));
        let mut n = decode_buttons(&l);
        n[1] = [0x20, 4, 0, 0];
        assert!(patch_buttons(&l, GEN2_ONBOARD.remappable, &n).is_err());
    }

    /// The Prime's table is taken only at the one position where every record fits.
    #[test]
    fn prime_buttons_are_checked() {
        let t: Vec<u8> = [1, 2, 3, 4, 5, 0x30].iter().flat_map(|f| ROW(*f)).collect();
        let pad = |v: Vec<u8>| {
            let mut v = v;
            v.resize(643, 0);
            v
        };
        assert!(parse_buttons(Proto::Prime, &pad([&[0u8][..], &t].concat())).is_some());
        assert!(parse_buttons(Proto::Prime, &pad([&[0u8, 0xDB][..], &t].concat())).is_none(), "command echo");
        assert!(parse_buttons(Proto::Prime, &pad([&[0u8, 0][..], &t].concat())).is_none(), "one byte later");
        assert!(parse_buttons(Proto::Prime, &pad(t.clone())).is_none(), "no report id");
        assert!(parse_buttons(Proto::Prime, &[0u8; 643]).is_none());
        assert!(parse_buttons(Proto::Prime, &[0u8; 20]).is_none());
    }

    /// Write frames of every group, byte for byte as GG's structs.
    #[test]
    fn group_frames_match_gg() {
        let f = |g: Group, d: &[u8], dongle: bool| hex(&g.write(dongle, d));
        // lighting_settings: brightness 10, idle 5, smart on, reserved 0, 90 s = 90000 = 0x00015F90
        assert_eq!(f(Group::Light, &[10, 5, 1, 0, 0x90, 0x5F, 1, 0], false), "23 0A 05 01 00 90 5F 01 00");
        // high_efficiency_mode: on, 250 Hz, 20 min = 1200000 = 0x00124F80, automatic at 20 %
        assert_eq!(f(Group::Power, &[1, 4, 0x80, 0x4F, 0x12, 0, 1, 20], true), "68 01 04 80 4F 12 00 01 14");
        assert_eq!(f(Group::Scroll, &[1, 0xDC, 5], true), "56 01 DC 05"); // 1500 ms
        assert_eq!(f(Group::Snap, &[10], false), "17 02 0A 00 00 00 03 00 00 00");
        assert_eq!(f(Group::Rotation, &[1, 0, 0, 0xF0, 0xC1], true), "57 00 01 00 00 F0 C1"); // -30.0
        assert_eq!(&f(Group::Accel, &[vec![1], [10, 0, 100, 0].repeat(10)].concat(), false)[..20], "17 01 01 0A 00 64 00");
        assert_eq!(f(Group::WheelLight, &[0, 1], false), "5F 00 01"); // 256
        assert_eq!(f(Group::Lift, &[7], false), "63 07");
        assert_eq!(f(Group::LiftOn, &[1], false), "6B 01");
        assert_eq!(f(Group::Oled, &[100], false), "67 64");
        let reads: Vec<String> = Group::ALL.iter().map(|g| hex(g.read())).collect();
        assert_eq!(reads, ["A3 00", "A8", "96", "97 02", "97 00", "97 01", "DF", "EB", "E3", "E7"]);

        // each model sends only its own groups, masked for its path, inside GG's ranges
        assert!(AEROX3_GEN2.allowed(&Group::Snap.write(true, &[10]), true));
        assert!(!AEROX3_GEN2.allowed(&Group::Snap.write(false, &[10]), true));
        assert!(!AEROX3_GEN2.allowed(&Group::Snap.write(true, &[11]), true));
        assert!(!AEROX3_GEN2.allowed(&Group::Lift.write(false, &[1]), false));
        assert!(PRIME_PLUS.allowed(&Group::Lift.write(false, &[7]), false) && !PRIME_PLUS.allowed(&Group::Lift.write(false, &[8]), false));
        assert!(!PRIME.allowed(&Group::Lift.write(false, &[1]), false) && !PRIME.allowed(Group::Oled.read(), false));
        assert!(!PRIME.allowed(&Group::WheelLight.write(false, &[1, 1]), false), "257");
        assert!(!AEROX3_GEN2.allowed(&Group::Power.write(true, &[1, 2, 0x80, 0x4F, 0x12, 0, 1, 20]), true), "1000 Hz");
        assert!(!AEROX3_GEN2.allowed(&Group::Power.write(true, &[1, 4, 0x81, 0x4F, 0x12, 0, 1, 20]), true), "over 20 min");
        assert!(!AEROX3_GEN2.allowed(&Group::Rotation.write(true, &[1, 0, 0, 0xC0, 0x7F]), true), "NaN");
        assert!(!AEROX3_GEN2.allowed(&[0x15, 1, 0], false), "wireless stability is radio");
        assert!(!AEROX3_GEN2.allowed(&[0x23, 10, 5, 1, 1, 0, 0, 0, 0], false), "reserved byte");
        for m in [&WIRELESS, &OTHER] {
            assert!(Group::ALL.iter().all(|g| !m.allowed(g.read(), false)));
        }
    }

    /// Every option of every extra is stored by its group, read back as that option, and passes the whitelist.
    #[test]
    fn every_option_round_trips() {
        for (m, dongle) in [(&PRIME, false), (&PRIME_PLUS, false), (&AEROX3_GEN2, false), (&AEROX3_GEN2, true)] {
            let (d, cx) = sim_mouse(m, dongle);
            let keys: Vec<String> = cx.state().settings.unwrap().extras.into_keys().collect();
            let mut want: Vec<&str> = m.caps.extras.iter().map(|x| x.key).collect();
            want.sort();
            assert_eq!(keys, want, "{}: every extra is read", m.caps.id);
            for x in m.caps.extras {
                let Some(g) = Group::of(m.groups, x.key) else {
                    assert_eq!((m.proto, x.key), (Proto::Gen2, "lod"));
                    continue;
                };
                let slider: Vec<(u16, &str)> = match super::super::slider(x.key).filter(|_| x.options.is_empty()) {
                    Some(r) => (r.min..=r.max).map(|v| (v as u16, "slider")).collect(),
                    None => Vec::new(),
                };
                assert!(!slider.is_empty() || !x.options.is_empty(), "{}", x.key);
                for (v, label) in x.options.iter().chain(&slider) {
                    let mut data = d.held[&g].clone();
                    g.set(&mut data, x.key, *v);
                    assert!(m.allowed(&g.write(dongle, &data), dongle), "{} {label}", x.key);
                    let held = BTreeMap::from([(g, data)]);
                    assert_eq!(extras_of(m.caps, &held, None).get(x.key), Some(v), "{} {label}", x.key);
                }
            }
        }
    }

    #[test]
    fn gen2_extras_are_written() {
        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, true);
        assert_eq!(cx.state().buttons, Some(DEFAULT_BUTTONS));
        let e = cx.state().settings.unwrap().extras;
        assert_eq!((e["sleep"], e["light"], e["light_dim"], e["low_power_auto"], e["lod"]), (5, 15, 1, 0, 0));
        // nothing changed: nothing sent
        assert_eq!(set(&mut d, &cx, &[]), Ok(()));
        assert!(sent(&mut d).is_empty());
        // two settings of one command go out in one frame, the rest of it as read
        assert_eq!(set(&mut d, &cx, &[("sleep", 20), ("low_power_auto", 10)]), Ok(()));
        assert_eq!(sent(&mut d), ["68 00 05 80 4F 12 00 01 0A"]);
        // automatic off keeps the level
        assert_eq!(set(&mut d, &cx, &[("low_power_auto", 0)]), Ok(()));
        assert_eq!(sent(&mut d), ["68 00 05 80 4F 12 00 00 0A"]);
        assert_eq!(set(&mut d, &cx, &[("light", 5)]), Ok(()));
        assert_eq!(sent(&mut d), ["63 05 03 00 00 30 75 00 00"]);
        assert_eq!(set(&mut d, &cx, &[("angle_tune", -30i16 as u16)]), Ok(()));
        assert_eq!(sent(&mut d), ["57 00 01 00 00 F0 C1"]);
        assert_eq!(set(&mut d, &cx, &[("angle_tune", 0)]), Ok(()));
        assert_eq!(sent(&mut d), ["57 00 00 00 00 F0 C1"]);
        // lift-off: both used stages, the DPI and the unused stages as read
        assert_eq!(set(&mut d, &cx, &[("lod", 1)]), Ok(()));
        assert_eq!(sent(&mut d), ["6D 02 00 20 03 20 03 01 40 06 40 06 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00"]);
        assert_eq!(cx.state().settings.unwrap().extras["lod"], 1);
        // a value that is not an option is refused before anything is sent
        assert!(set(&mut d, &cx, &[("sleep", 21)]).is_err() && sent(&mut d).is_empty());
        // one backup of what the mouse held before the first write
        let dir = d.sim.as_ref().unwrap().dir.join("mouse-backup");
        let files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1);
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(files[0].path()).unwrap()).unwrap();
        assert_eq!(j["blocks"]["power"], "0005E093040000" .to_string() + "14");
        assert!(j["blocks"]["buttons"].as_str().unwrap().starts_with("0100000000020000"));
    }

    /// Stages with different lift-off, a half angle, a curve of zeros: shown as unknown, left as they are.
    #[test]
    fn gen2_unknown_values_stay() {
        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, false);
        let s = d.sim.as_mut().unwrap();
        s.dpi[11] = 1; // stage 2 high, stage 1 low
        s.groups.insert(Group::Rotation, [&[1u8][..], &12.5f32.to_le_bytes()].concat());
        s.groups.insert(Group::Accel, vec![0; ACCEL_LEN]);
        s.groups.insert(Group::Scroll, vec![1, 33, 0]); // 33 ms: not GG's
        d.read_all(&cx);
        let st = cx.state().settings.unwrap();
        assert!(["lod", "angle_tune", "scroll_jump"].iter().all(|k| !st.extras.contains_key(*k)), "{:?}", st.extras);
        // a stage change keeps both lift-off bytes
        let mut n = st.clone();
        n.active_stage = 2;
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(&sent(&mut d)[0][..38], "2D 02 01 20 03 20 03 00 40 06 40 06 01");
        assert!(set(&mut d, &cx, &[("accel", 1)]).unwrap_err().contains("Kurva akselerasi"));
        assert!(set(&mut d, &cx, &[("scroll_jump", 200)]).unwrap_err().contains("tidak dikenal"));
        assert!(sent(&mut d).is_empty());
        // the user picks an angle: now it is written
        assert_eq!(set(&mut d, &cx, &[("angle_tune", 5)]), Ok(()));
        assert_eq!(sent(&mut d), ["17 00 01 00 00 A0 40"]);
    }

    #[test]
    fn gen2_4000_hz_needs_stability_off() {
        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, true);
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 6;
        d.sim.as_mut().unwrap().stability = 1;
        assert!(d.apply_settings(&cx, n.clone()).unwrap_err().contains("4000 Hz"));
        assert!(sent(&mut d).is_empty());
        d.sim.as_mut().unwrap().stability = 0;
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(sent(&mut d), ["6B 00 02"]);
    }

    #[test]
    fn failed_writes_are_put_back() {
        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, true);
        d.sim.as_mut().unwrap().deaf = 1; // the first write is lost
        assert!(set(&mut d, &cx, &[("angle_snap", 4)]).is_err());
        assert_eq!(sent(&mut d), ["57 02 04 00 00 00 03 00 00 00", "57 02 00 00 00 00 03 00 00 00"]);
        assert_eq!(cx.state().settings.unwrap().extras["angle_snap"], 0);
        let mut b = DEFAULT_BUTTONS;
        b[4] = [0, 0, 0, 0];
        d.sim.as_mut().unwrap().deaf = 1;
        assert!(d.apply_buttons(&cx, b).is_err());
        assert_eq!(sent(&mut d).len(), 2);
        assert_eq!(cx.state().buttons, Some(DEFAULT_BUTTONS));
    }

    #[test]
    fn buttons_are_written() {
        for (m, dongle, cmd) in [(&AEROX3_GEN2, true, "6A"), (&AEROX3_GEN2, false, "2A"), (&PRIME, false, "5B"), (&PRIME_PLUS, false, "5B")] {
            let (mut d, cx) = sim_mouse(m, dongle);
            let mut b = cx.state().buttons.unwrap();
            assert_eq!(b, DEFAULT_BUTTONS);
            assert_eq!(d.apply_buttons(&cx, b), Ok(()));
            assert!(sent(&mut d).is_empty());
            b[4] = [0x30, 0xCD, 0, 0];
            assert_eq!(d.apply_buttons(&cx, b), Ok(()));
            let f = sent(&mut d);
            assert_eq!((f.len(), &f[0][..2]), (1, cmd));
            assert_eq!(&f[0][63..77], "61 CD 00 00 00");
            assert_eq!(cx.state().buttons, Some(b));
            // the mouse holds something else than the window shows: nothing is written, State follows the mouse
            d.sim.as_mut().unwrap().buttons[5] = 3;
            assert_eq!(d.apply_buttons(&cx, DEFAULT_BUTTONS), Err(STALE.into()));
            assert!(sent(&mut d).is_empty());
            assert_eq!(cx.state().buttons.unwrap()[1], [0x20, 4, 0, 0]);
        }
    }

    #[test]
    fn prime_plus_extras() {
        let (mut d, cx) = sim_mouse(&PRIME_PLUS, false);
        let e = cx.state().settings.unwrap().extras;
        assert_eq!((e["lod"], e["lod_custom"], e["light"], e["oled"]), (3, 0, 256, 50));
        assert_eq!(set(&mut d, &cx, &[("lod", 7), ("lod_custom", 1), ("light", 64), ("oled", 0)]), Ok(()));
        assert_eq!(sent(&mut d), ["5F 40 00", "6B 01", "63 07", "67 00"]);
        // a mouse that does not answer a group: that setting is unknown, the others stay
        d.sim.as_mut().unwrap().groups.remove(&Group::Oled);
        d.read_all(&cx);
        let e = cx.state().settings.unwrap().extras;
        assert!(!e.contains_key("oled") && e["lod"] == 7);
        // Prime replies carry no command: one that cannot be this setting is not taken
        assert!(Group::Lift.parse(&[0, 8, 0, 0]).is_none() && Group::Lift.parse(&[0, 2, 0, 8]).is_none());
        assert!(Group::WheelLight.parse(&[0, 3, 1, 8, 0, 16]).is_none(), "a DPI reply");
    }

    /// The number of stages is written; a stage taken into use keeps what the mouse still holds for it.
    #[test]
    fn stage_count_is_written() {
        let (mut d, cx) = sim_mouse(&PRIME, false);
        let mut n = cx.state().settings.unwrap();
        (n.dpi_count, n.active_stage, n.dpi[2], n.dpi[3]) = (4, 4, 3200, 0); // the 4th was never set: as the 2nd (1600)
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(sent(&mut d), ["61 04 03 10 00 20 00 40 00 20 00 00 00"]);
        let mut n = cx.state().settings.unwrap();
        assert_eq!((n.dpi_count, n.dpi), (4, crate::protocol::stages([800, 1600, 3200, 1600])));
        (n.dpi_count, n.active_stage) = (1, 1);
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        assert_eq!(sent(&mut d), ["61 01 00 10 00 20 00 40 00 20 00 00 00"]);
        (n.dpi_count, n.dpi) = (3, crate::protocol::stages([800]));
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        assert_eq!(cx.state().settings.unwrap().dpi, crate::protocol::stages([800, 1600, 3200]));
        sent(&mut d);
        n.dpi_count = 6;
        assert!(d.apply_settings(&cx, n).is_err() && sent(&mut d).is_empty());

        let (mut d, cx) = sim_mouse(&AEROX3_GEN2, true);
        assert_eq!(set(&mut d, &cx, &[("lod", 1)]), Ok(()));
        sent(&mut d);
        let mut n = cx.state().settings.unwrap();
        (n.dpi_count, n.dpi[2]) = (3, 3200);
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(sent(&mut d), ["6D 03 00 20 03 20 03 01 40 06 40 06 01 80 0C 80 0C 01 00 00 00 00 00 00 00 00 00 00"]);
        assert_eq!(cx.state().settings.unwrap().extras["lod"], 1);
    }

    /// The button table is a feature report without an ID, the only one of the Prime: behind the code that talks to Windows.
    #[test]
    fn prime_answers_through_windows() {
        for m in [&PRIME, &PRIME_PLUS] {
            let mut s = sim_mouse(m, false).0.sim.take().unwrap();
            let cols = [crate::replay::col(USAGE_PAGE, USAGE, 65, 65, 643)];
            let _m = crate::replay::made(VID, m.ids[0].0, &cols, move |_, f| {
                assert_eq!(f[0], 0);
                let end = f.iter().rposition(|&b| b != 0).unwrap();
                let f = &f[1..=end];
                let read = matches!(f, [P_READ_DPI | P_READ_RATE | P_READ_BUTTONS]) || s.groups.keys().any(|g| g.read() == f);
                // its answers have the zero in front already
                match s.xfer(f, read) {
                    Ok(r) if read => vec![r],
                    _ => vec![],
                }
            });
            let mut b = crate::device::Bench::new();
            assert!(b.connect(), "{:?}", b.state());
            let st = b.state();
            assert!(st.buttons.is_some() && st.settings.is_some() && st.error.is_none(), "{st:?}");
        }
    }
}
