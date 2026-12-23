//! Press Play mice on the Compx "flash config" protocol: SPIRIT Pro 3395 Tanjiro (3554:F57D/F5D5), IRIS
//! (3554:F59A/F53C) and AERO (3554:FB36/FB35). One driver, one `Model` per mouse.
//!
//! Protocol (docs/spiritpro-protocol.md): proven from the official Press Play Hub web drivers `spirit-pro-dsed`,
//! `iris` and `aero`, and for the Spirit Pro also from the official Windows app's HID library (HIDUsb.dll in
//! SPIRITProDSed v1.0.1.3, disassembled statically, never run). They agree byte for byte:
//! - vendor collection on usage page 0xFF02 (Spirit Pro: MI_01); 17-byte output/input report ID 8:
//!   `08 cmd 00 addrHi addrLo len data[10] ck`, ck = (0x55 - sum(bytes 0..15)) & 0xFF; replies echo cmd.
//! - settings live in a flash image; each value is stored as [v, 0x55 - v] (DPI: 3 bytes + check).
//!   A setting is changed by writing its field again (FLASH_WRITE 0x07); there is no separate save command.
//!
//! What we send is limited by `allowed()`: online/battery/version queries, flash reads inside the config image and the
//! button/macro blocks, and flash writes only to the setting fields of that model. Buttons and macros (compx_keys.rs; the
//! Hub's code for them is the same in all three drivers, docs/spiritpro-keys.md), the DPI light (Spirit Pro, IRIS) and
//! the profile switch (0x0F, Spirit Pro) go out in the frames and order of the Hub; before the first such write the
//! mouse's original memory is saved to a file (`Compx::backup`). Never factory reset (0x09),
//! pairing, DFU, VID/PID or serial writes, long-range radio mode, or 8000 Hz polling.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::compx_keys as keys;
use super::{check_settings, ButtonAction, Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Limits, Onboard, OTHER_PROFILE, CONFIG_DIR, RAW_BUTTON, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS};

const VID: u16 = 0x3554;
const USAGE_PAGE: u16 = 0xFF02;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

pub const RID: u8 = 8;
pub const LEN: usize = 17;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Unsolicited status event from the mouse: byte 6 bit 0 = DPI stage changed, 1 = polling, 3 = DPI light, 5 = LED bar,
/// 6 = battery (bit 2 is also answered with a re-read by the Windows app).
const STATUS: u8 = 0x0A;
const VERSION: u8 = 0x12;
// The Hub sends HELLO and SOFTWARE(1) before macros and SOFTWARE(0) after them.
const HELLO: u8 = 0x01;
const SOFTWARE: u8 = 0x02;
// Spirit Pro only
const PROFILE_READ: u8 = 0x0E;
const PROFILE_SET: u8 = 0x0F;
/// The Hub's fixed HELLO bytes (a device-info question; the Windows app sends random ones).
const HELLO_DATA: [u8; 8] = [87, 148, 182, 250, 32, 3, 2, 0];
const PROFILES: u8 = 4;
const CHUNK: usize = 10;
/// (tries, ms per try): the official software's 3 x 1 s for settings and the first read; one short try for the
/// battery / wake-up probe and status follow-ups, so a silent mouse does not block the worker for ~3.4 s each time.
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
/// `rate_idx` / `active_stage` / a DPI of a stored value that cannot be shown (8000 Hz or another unknown polling
/// code, a stage beyond the count, a DPI record that does not decode): nothing selected in the window; in a request
/// it means "keep what the mouse has" (`Model::patch`), as in `compx_brands`.
const KEEP: u8 = 0;
/// Debounce that cannot be read (UI convention with the window): 255 = "unknown, keep as is"; 0 ms is a real value.
/// Shown as "? ms", sent back as is, and never written.
pub const DEB_KEEP: u8 = u8::MAX;
/// A write or read-back that was not answered leaves State older than the mouse: it is read again this often.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

// flash addresses shared by all three models (each a [value, check] pair unless noted)
const A_RATE: usize = 0;
const A_COUNT: usize = 2;
const A_STAGE: usize = 4;
const A_LOD: usize = 10;
const A_DPI: usize = 12; // n x [lo, lo, flags, check]
const A_DEBOUNCE: usize = 169;
const A_MOTION_SYNC: usize = 171;
const A_SLEEP: usize = 173;
const A_ANGLE_SNAP: usize = 175;
const A_RIPPLE: usize = 177;
const A_PERF: usize = 181;
const A_PERF_TIME: usize = 183;
const A_SENSOR: usize = 185;
// the DPI light (Spirit Pro, IRIS)
const A_COLOR: usize = 44; // n x [r, g, b, check]
const A_EFFECT: usize = 76;
const A_BRIGHT: usize = 78;
const A_SPEED: usize = 80;
const A_LIGHT_ON: usize = 82;
/// Stored brightness of level 1..=10.
const BRIGHT: [u8; 10] = [16, 30, 60, 90, 128, 150, 180, 210, 230, 255];
// AERO only
const A_ANGLE: usize = 189; // degrees, i8
const A_ANGLE_ON: usize = 191; // 0 = the angle does not count
const A_KILL: usize = 225;
const A_WHEEL_DEBOUNCE: usize = 227;
const A_RELEASE_DEBOUNCE: usize = 229;
/// Settings.extras key of the sensor angle, a slider (`driver::SLIDERS`): its value is the i16 bits (-30 = 65506).
const ANGLE: &str = "angle_tune";
const ANGLE_MAX: i8 = 30;

/// Battery millivolts -> percent tables of the official software (21 points, 0..100 %).
const MV_SPIRIT_PRO: [u16; 21] =
    [3050, 3170, 3230, 3300, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980, 4000, 4020, 4040, 4060, 4080, 4110];
const MV_IRIS: [u16; 21] =
    [3050, 3420, 3480, 3540, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980, 4000, 4020, 4040, 4060, 4080, 4110];

/// Everything that differs between the mice of this family.
pub struct Model {
    pub caps: &'static Caps,
    pid_wired: u16,
    pid_dongle: u16,
    /// Interface number of the config collection, when the official software names it.
    mi: Option<u8>,
    /// Bytes of the config image we read (and the only area we read).
    image: usize,
    /// DPI stage slots in the image; the active count is stored at address 2 when `count_stored`.
    slots: usize,
    count_stored: bool,
    /// The Hub's factory DPI table. No longer shown for an unreadable record (that is KEEP now); kept for the
    /// tests' sample images and as a reference.
    #[cfg_attr(not(test), allow(dead_code))]
    default_dpi: [u16; 6],
    /// The Hub's default debounce (reference only: an unreadable debounce is DEB_KEEP, not this).
    #[allow(dead_code)]
    default_debounce: u8,
    /// Above this DPI the stage is stored in 100-DPI units (flags 0x11) and must be a multiple of `big_step`.
    big: Option<(u16, u16)>,
    battery_mv: &'static [u16; 21],
    /// (Settings.extras key, flash address) of `caps.extras`, all [value, check] pairs.
    extras: &'static [(&'static str, usize)],
    /// Another make's mouse uses the same USB ids, and nothing proves which one is plugged in: never opened, not one
    /// frame sent. The AERO: the Vortex Ignix Xtreme is also 3554:FB35/FB36 (CID 0x7C, Vortex hub cfg.json); the Press
    /// Play Hub opens the AERO by VID/PID alone, so no AERO CID/MID, product name or usage page is known to tell them apart.
    shared_ids: bool,
}

const SLEEP_SPIRIT_PRO: &[(u16, &str)] = &[
    (1, "10 dtk"),
    (3, "30 dtk"),
    (6, "1 mnt"),
    (30, "5 mnt"),
    (60, "10 mnt"),
    (90, "15 mnt"),
    (120, "20 mnt"),
    (180, "30 mnt"),
    (240, "40 mnt"),
];
const PERF_TIME: &[(u16, &str)] = &[(3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt")];
const TIMES_AERO: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt")];

const SENSOR_EXTRAS: &[(&str, usize)] = &[
    ("lod", A_LOD),
    ("motion_sync", A_MOTION_SYNC),
    ("angle_snap", A_ANGLE_SNAP),
    ("ripple", A_RIPPLE),
    ("sensor_mode", A_SENSOR),
    ("performance", A_PERF),
    ("performance_time", A_PERF_TIME),
    ("sleep", A_SLEEP),
];
const AERO_EXTRAS: &[(&str, usize)] = &[
    ("lod", A_LOD),
    ("motion_sync", A_MOTION_SYNC),
    ("angle_snap", A_ANGLE_SNAP),
    ("ripple", A_RIPPLE),
    ("sensor_mode", A_SENSOR),
    ("performance", A_PERF),
    ("performance_time", A_PERF_TIME),
    ("sleep", A_SLEEP),
    ("kill_mode", A_KILL),
    ("wheel_debounce", A_WHEEL_DEBOUNCE),
    ("release_debounce", A_RELEASE_DEBOUNCE),
];

macro_rules! sensor_extras {
    ($lod:expr, $perf:expr, $sleep:expr) => {
        [
            Extra { key: "lod", label: "Lift-off distance", options: $lod },
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
            Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
            Extra { key: "performance_time", label: "Durasi performa tinggi", options: $perf },
            Extra { key: "sleep", label: "Tidur setelah", options: $sleep },
        ]
    };
}

const LOD_12: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS_SENSOR: [Extra; 8] = sensor_extras!(LOD_12, PERF_TIME, SLEEP_SPIRIT_PRO);
static EXTRAS_AERO: [Extra; 12] = {
    let [a, b, c, d, e, f, g, h] = sensor_extras!(&[(3, "0,7 mm"), (1, "1 mm"), (2, "2 mm")], TIMES_AERO, TIMES_AERO);
    [
        a,
        b,
        c,
        d,
        e,
        f,
        g,
        h,
        Extra { key: "kill_mode", label: "Kill mode", options: TOGGLE },
        Extra {
            key: "wheel_debounce",
            label: "Debounce scroll",
            options: &[
                (10, "10 ms"),
                (20, "20 ms"),
                (30, "30 ms"),
                (40, "40 ms"),
                (50, "50 ms"),
                (60, "60 ms"),
                (70, "70 ms"),
                (80, "80 ms"),
                (90, "90 ms"),
                (100, "100 ms"),
            ],
        },
        Extra { key: "release_debounce", label: "Debounce lepas", options: RELEASE_MS },
        Extra { key: ANGLE, label: "Sudut sensor", options: &[] },
    ]
};
const RELEASE_MS: &[(u16, &str)] = &[
    (0, "0 ms"), (1, "1 ms"), (2, "2 ms"), (3, "3 ms"), (4, "4 ms"), (5, "5 ms"), (6, "6 ms"), (7, "7 ms"),
    (8, "8 ms"), (9, "9 ms"), (10, "10 ms"), (11, "11 ms"), (12, "12 ms"), (13, "13 ms"), (14, "14 ms"), (15, "15 ms"),
    (16, "16 ms"), (17, "17 ms"), (18, "18 ms"), (19, "19 ms"), (20, "20 ms"), (21, "21 ms"), (22, "22 ms"), (23, "23 ms"),
    (24, "24 ms"), (25, "25 ms"), (26, "26 ms"), (27, "27 ms"), (28, "28 ms"), (29, "29 ms"), (30, "30 ms"),
];

/// What the three have in common.
const ONBOARD: Onboard = Onboard {
    lighting: None,
    remappable: &[1, 2, 3, 4, 5],
    button_actions: keys::ACTIONS,
    macro_slots: keys::MACRO_SLOTS as u8,
    macro_min_events: 2,
    macro_max_events: keys::MACRO_MAX_EVENTS as u8,
    macro_max_delay: u16::MAX,
    macro_modes: &[0, 2, 3, 4],
    macro_max_count: 250,
    macro_whole_pool: false,
    profiles: 0,
    macro_readable: true,
    combo_max_keys: 3,
    ..super::NO_ONBOARD
};

const fn caps(
    id: &'static str,
    name: &'static str,
    dpi: (u16, u16, u16),
    rates_hz: &'static [u16],
    debounce_max: u8,
    extras: &'static [Extra],
    official: Option<(&'static str, &'static str, &'static str)>,
    usb_ids: &'static [(u16, u16)],
    onboard: Onboard,
) -> Caps {
    Caps {
        id,
        name,
        models: &[],
        verified: false,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz,
        debounce_max,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 6,
        scroll_reverse: false,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard,
        official_app: match official {
            Some((app, _, _)) => Some(app),
            None => None,
        },
        official_msg: match official {
            Some((_, msg, _)) => msg,
            None => "App resmi mouse sedang terbuka",
        },
        official_exe: match official {
            Some((_, _, exe)) => Some(exe),
            None => None,
        },
        usb_ids,
    }
}

const LIGHT: Lighting =
    Lighting { stage_colors: true, effects: &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")], brightness: (1, 10), speed: (1, 5) };

/// The Hub's button list of the IRIS: the Spirit Pro's without the profile switch.
static ACTIONS_IRIS: [ButtonAction; 39] = {
    const NONE: ButtonAction = ButtonAction { group: "", label: "", code: [0; 4] };
    let mut out = [NONE; 39];
    let (mut i, mut n) = (0, 0);
    while i < keys::ACTIONS.len() {
        let a = &keys::ACTIONS[i];
        if !(a.code[0] == RAW_BUTTON && a.code[1] == 9) {
            out[n] = ButtonAction { group: a.group, label: a.label, code: a.code };
            n += 1;
        }
        i += 1;
    }
    out
};
/// The AERO's: also without the two light switches. Those three are the last ones.
static ACTIONS_AERO: &[ButtonAction] = keys::ACTIONS.split_at(37).0;

pub static CAPS_SPIRIT_PRO: Caps = Caps {
    models: &["Spirit Pro 3395 Tanjiro"],
    // one step (50) over the whole range: never stored in 100-DPI units; 6 slots, always all active
    max_stages: 6,
    // the official app has 2000-8000 Hz buttons for 4K/8K receivers; the stock dongle and the Hub stop at 1000
    ..caps(
        "spirit-pro",
        "Spirit Pro",
        (50, 26000, 50),
        &[125, 250, 500, 1000],
        15,
        &EXTRAS_SENSOR,
        Some(("SPIRIT Pro", "App SPIRIT Pro resmi sedang terbuka", "SPIRITProDSed.exe")),
        &[(VID, 0xF57D), (VID, 0xF5D5)],
        Onboard { lighting: Some(LIGHT), profiles: PROFILES, ..ONBOARD },
    )
};
pub static CAPS_IRIS: Caps = Caps {
    models: &["IRIS"],
    // above 4000 stored in 100-DPI units and only on 200 steps (`Model::big`)
    dpi_ranges: &[DpiRange { min: 100, max: 4000, step: 100 }, DpiRange { min: 4200, max: 32000, step: 200 }],
    max_stages: 5,
    ..caps("iris", "IRIS", (100, 32000, 100), &[125, 250, 500, 1000], 20, &EXTRAS_SENSOR, None, &[(VID, 0xF59A), (VID, 0xF53C)], Onboard { lighting: Some(LIGHT), button_actions: &ACTIONS_IRIS, stages_editable: true, ..ONBOARD })
};
pub static CAPS_AERO: Caps = Caps {
    models: &["AERO"],
    // above 30000 stored in 100-DPI units (`Model::big`)
    dpi_ranges: &[DpiRange { min: 50, max: 30000, step: 50 }, DpiRange { min: 30100, max: 40000, step: 100 }],
    max_stages: 6,
    // 8000 Hz is offered by the Hub but never sent from Wispmouse
    ..caps(
        "aero",
        "AERO",
        (50, 40000, 50),
        &[125, 250, 500, 1000, 2000, 4000],
        30,
        &EXTRAS_AERO,
        None,
        &[(VID, 0xFB36), (VID, 0xFB35)],
        // no lighting: the Hub has no light settings for the AERO
        Onboard { button_actions: ACTIONS_AERO, stages_editable: true, ..ONBOARD },
    )
};

pub static SPIRIT_PRO: Model = Model {
    caps: &CAPS_SPIRIT_PRO,
    pid_wired: 0xF57D,
    pid_dongle: 0xF5D5,
    mi: Some(1),
    image: 192,
    slots: 6,
    count_stored: false,
    default_dpi: [400, 800, 1600, 3200, 6400, 26000],
    default_debounce: 10,
    big: None,
    battery_mv: &MV_SPIRIT_PRO,
    extras: SENSOR_EXTRAS,
    shared_ids: false,
};
pub static IRIS: Model = Model {
    caps: &CAPS_IRIS,
    pid_wired: 0xF59A,
    pid_dongle: 0xF53C,
    mi: None,
    image: 192,
    slots: 5,
    count_stored: true,
    default_dpi: [400, 800, 1600, 3200, 6400, 0],
    default_debounce: 8,
    big: Some((4000, 200)),
    battery_mv: &MV_IRIS,
    extras: SENSOR_EXTRAS,
    shared_ids: false,
};
pub static AERO: Model = Model {
    caps: &CAPS_AERO,
    pid_wired: 0xFB36,
    pid_dongle: 0xFB35,
    mi: None,
    image: 256,
    slots: 6,
    count_stored: true,
    default_dpi: [400, 800, 1600, 3200, 6400, 26000],
    default_debounce: 0,
    big: Some((30000, 100)),
    battery_mv: &MV_SPIRIT_PRO,
    extras: AERO_EXTRAS,
    shared_ids: true,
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

/// Online query, all zero as the official Windows app sends it (the Hub sets byte 5 bit 7 on the Spirit Pro dongle;
/// HIDUsb.dll never does, so we keep the plainer frame).
pub fn req_online() -> [u8; LEN] {
    frame(ONLINE, 0, 0, &[])
}
pub fn req_battery() -> [u8; LEN] {
    frame(BATTERY, 0, 0, &[])
}
pub fn req_version() -> [u8; LEN] {
    frame(VERSION, 0, 0, &[])
}
pub fn req_read(addr: usize, len: usize) -> [u8; LEN] {
    frame(FLASH_READ, addr as u16, len as u8, &[])
}
pub fn req_write(addr: usize, data: &[u8]) -> [u8; LEN] {
    frame(FLASH_WRITE, addr as u16, data.len() as u8, data)
}
fn req_profile() -> [u8; LEN] {
    frame(PROFILE_READ, 0, 0, &[])
}
/// Onboard profile, 1-based.
fn req_set_profile(n: u8) -> [u8; LEN] {
    frame(PROFILE_SET, 0, 1, &[n - 1])
}
fn req_hello() -> [u8; LEN] {
    frame(HELLO, 0, 8, &HELLO_DATA)
}
fn req_software(on: bool) -> [u8; LEN] {
    frame(SOFTWARE, 0, 1, &[on as u8])
}

/// "#rrggbb" of a colour record.
fn color_text(r: &[u8]) -> Option<String> {
    (r[3] == check(&r[..3])).then(|| format!("#{:02x}{:02x}{:02x}", r[0], r[1], r[2]))
}

fn parse_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// The level whose stored value is nearest (the first of two, like the Hub).
fn bright_level(v: u8) -> u8 {
    (0..BRIGHT.len()).min_by_key(|&i| BRIGHT[i].abs_diff(v)).map_or(1, |i| i as u8 + 1)
}

impl Model {
    fn has_light(&self) -> bool {
        self.caps.onboard.lighting.is_some()
    }

    fn has_profiles(&self) -> bool {
        self.caps.onboard.profiles > 0
    }

    fn has_angle(&self) -> bool {
        self.caps.extras.iter().any(|x| x.key == ANGLE)
    }

    /// (address, length) of every field we may write: value + check, so the mouse never holds half a field.
    fn fields(&self) -> Vec<(usize, usize)> {
        let mut f: Vec<(usize, usize)> = [A_RATE, A_STAGE, A_DEBOUNCE].iter().map(|&a| (a, 2)).collect();
        f.extend(self.extras.iter().map(|&(_, a)| (a, 2)));
        f.extend((0..self.slots).map(|n| (A_DPI + 4 * n, 4)));
        if self.caps.onboard.stages_editable {
            f.push((A_COUNT, 2));
        }
        if self.has_angle() {
            f.extend([(A_ANGLE, 2), (A_ANGLE_ON, 2)]);
        }
        f.extend(self.light_fields());
        f.sort();
        f
    }

    fn light_fields(&self) -> Vec<(usize, usize)> {
        if !self.has_light() {
            return Vec::new();
        }
        let colors = (0..self.slots).map(|n| (A_COLOR + 4 * n, 4));
        colors.chain([A_EFFECT, A_BRIGHT, A_SPEED, A_LIGHT_ON].map(|a| (a, 2))).collect()
    }

    /// A DPI light write: one whole field with its check byte and a value the Hub writes there.
    fn light_write_ok(&self, addr: usize, data: &[u8]) -> bool {
        if !self.light_fields().contains(&(addr, data.len())) || data[data.len() - 1] != check(&data[..data.len() - 1]) {
            return false;
        }
        match addr {
            A_EFFECT => (1..=2).contains(&data[0]),
            A_BRIGHT => BRIGHT.contains(&data[0]),
            A_SPEED => (1..=5).contains(&data[0]),
            A_LIGHT_ON => data[0] <= 1,
            _ => true, // a colour
        }
    }

    /// A button, shortcut or macro write. A record of the mouse's own only when this model offers it.
    fn key_write_ok(&self, addr: usize, data: &[u8]) -> bool {
        let has = |list: &[ButtonAction]| data.len() == 4 && list.iter().any(|a| a.code == [RAW_BUTTON, data[0], data[1], data[2]]);
        let record = (keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN).contains(&addr);
        keys::write_allowed(addr, data) && (!record || !has(keys::ACTIONS) || has(self.caps.onboard.button_actions))
    }

    /// Flash we may read: the config image and the shortcut and macro blocks.
    fn readable(&self, addr: usize, len: usize) -> bool {
        let end = addr + len;
        let within = |from: usize, to: usize| addr >= from && end <= to;
        end <= self.image
            || within(keys::shortcut_addr(0), keys::shortcut_addr(keys::KEY_COUNT))
            || within(keys::macro_addr(0), keys::macro_addr(keys::MACRO_SLOTS))
    }

    fn writable(&self, a: usize) -> bool {
        self.fields().iter().any(|&(s, n)| (s..s + n).contains(&a))
    }

    /// The only frames this driver sends to this model.
    pub fn allowed(&self, f: &[u8; LEN]) -> bool {
        if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) {
            return false;
        }
        let addr = (f[3] as usize) << 8 | f[4] as usize;
        let len = f[5] as usize;
        let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
        match f[1] {
            ONLINE | BATTERY | VERSION => addr == 0 && len == 0 && zero(6..16),
            FLASH_READ => (1..=CHUNK).contains(&len) && self.readable(addr, len) && zero(6..16),
            PROFILE_READ => self.has_profiles() && addr == 0 && len == 0 && zero(6..16),
            PROFILE_SET => self.has_profiles() && addr == 0 && len == 1 && f[6] < PROFILES && zero(7..16),
            HELLO => *f == req_hello(),
            SOFTWARE => addr == 0 && len == 1 && f[6] <= 1 && zero(7..16),
            // DPI light, buttons, shortcuts, macros: checked as whole records, not byte by byte
            FLASH_WRITE if (1..=CHUNK).contains(&len) && ((A_COLOR..A_DEBOUNCE).contains(&addr) || addr >= self.image) => {
                zero(6 + len..16) && (self.light_write_ok(addr, &f[6..6 + len]) || self.key_write_ok(addr, &f[6..6 + len]))
            }
            FLASH_WRITE => {
                (1..=CHUNK).contains(&len)
                    && (addr..addr + len).all(|a| self.writable(a))
                    && zero(6 + len..16)
                    // the polling byte only ever gets a rate this model offers (never 8000 Hz, code 64)
                    && (addr != A_RATE || self.rate_idx(f[6]).is_some())
                    // the stage count only as a whole, valid pair
                    && (addr >= A_COUNT + 2 || addr + len <= A_COUNT
                        || addr == A_COUNT && len == 2 && (1..=self.slots as u8).contains(&f[6]) && f[7] == check(&f[6..7]))
            }
            _ => false,
        }
    }

    fn dpi_ok(&self, dpi: u16) -> bool {
        let c = self.caps;
        let step = match self.big {
            Some((above, step)) if dpi > above => step,
            _ => c.dpi_step,
        };
        (c.dpi_min..=c.dpi_max).contains(&dpi) && dpi % step == 0
    }

    pub fn encode_dpi(&self, dpi: u16) -> [u8; 4] {
        let big = self.big.is_some_and(|(above, _)| dpi > above);
        let code = dpi / if big { 100 } else { 50 } - 1;
        let lo = code as u8;
        let hi = ((code >> 8) & 3) as u8;
        let b2 = if big { 0x11 } else { 0 } | hi << 6 | hi << 2;
        [lo, lo, b2, check(&[lo, lo, b2])]
    }

    fn decode_dpi(&self, r: &[u8]) -> Option<u16> {
        if r[3] != check(&r[..3]) || r[2] & 0x22 != 0 {
            return None;
        }
        let unit = match r[2] & 0x11 {
            0 => 50,
            0x11 if self.big.is_some() => 100,
            _ => return None,
        };
        let code = r[0] as u32 | (((r[2] >> 2) & 3) as u32) << 8;
        let dpi = u16::try_from((code + 1) * unit).ok()?;
        (self.caps.dpi_min..=self.caps.dpi_max).contains(&dpi).then_some(dpi)
    }

    fn extra_valid(&self, key: &str, v: u8) -> bool {
        self.caps.extras.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
    }

    fn rate_idx(&self, code: u8) -> Option<u8> {
        let hz = match code {
            1 | 2 | 4 | 8 => 1000 / code as u16,
            16 | 32 => code as u16 * 125,
            _ => return None,
        };
        self.caps.rates_hz.iter().position(|&r| r == hz).map(|i| i as u8 + 1)
    }

    fn rate_code(&self, idx: u8) -> u8 {
        let hz = self.caps.rates_hz[idx as usize - 1];
        if hz <= 1000 {
            (1000 / hz) as u8
        } else {
            (hz / 125) as u8
        }
    }

    /// Settings shown in the window from the config image. Extras with an invalid stored value are left out, so
    /// nothing is selected and nothing is written for them. A polling (8000 Hz, unknown code), stage or DPI record
    /// that cannot be shown is `KEEP` (0): nothing selected, kept as read unless a value is picked (the Hub would
    /// show its defaults there, e.g. 1000 Hz for an AERO at 8000 Hz, which then reads as a no-op pick). An
    /// unreadable debounce is `DEB_KEEP` (255; 0 ms is a real value on the AERO), only written when a value is picked.
    pub fn parse(&self, img: &[u8]) -> Settings {
        let slots = self.slots as u8;
        let dpi_count = if self.count_stored { pair(img, A_COUNT).filter(|c| (1..=slots).contains(c)).unwrap_or(slots) } else { slots };
        let mut dpi = [0u16; crate::protocol::STAGES];
        for (n, d) in dpi.iter_mut().enumerate().take(self.slots) {
            let a = A_DPI + 4 * n;
            *d = self.decode_dpi(&img[a..a + 4]).unwrap_or(KEEP as u16);
        }
        let mut extras: std::collections::BTreeMap<String, u16> = self
            .extras
            .iter()
            .filter_map(|&(k, a)| pair(img, a).filter(|&v| self.extra_valid(k, v)).map(|v| (k.to_string(), v as u16)))
            .collect();
        if let Some(v) = self.angle(img) {
            extras.insert(ANGLE.into(), v as i8 as i16 as u16);
        }
        Settings {
            rate_idx: pair(img, A_RATE).and_then(|c| self.rate_idx(c)).unwrap_or(KEEP),
            dpi_count,
            active_stage: pair(img, A_STAGE).filter(|&s| s < dpi_count).map_or(KEEP, |s| s + 1),
            dpi,
            scroll_reversed: false,
            debounce_ms: pair(img, A_DEBOUNCE).filter(|&v| v <= self.caps.debounce_max).unwrap_or(DEB_KEEP),
            extras,
        }
    }

    /// The sensor angle as its stored byte; a switched-off angle is 0, one that cannot be shown None.
    fn angle(&self, img: &[u8]) -> Option<u8> {
        if !self.has_angle() {
            return None;
        }
        match (pair(img, A_ANGLE_ON), pair(img, A_ANGLE)) {
            (Some(0), Some(_)) => Some(0),
            (Some(1), Some(v)) if (-ANGLE_MAX..=ANGLE_MAX).contains(&(v as i8)) => Some(v),
            _ => None,
        }
    }

    /// `img` with `new` written in: only fields that differ from what `img` shows are touched. `KEEP` (0) in the
    /// polling, the stage or a DPI keeps the stored value; polling and stage picks are compared with the STORED
    /// value (which may be one that cannot be shown). The polling rate is stored on the dongle only (the official
    /// software leaves it alone over the cable, fixed at 1000 Hz): over the cable it is always kept, so a preset or
    /// a saved setting still applies its other fields there.
    pub fn patch(&self, img: &[u8], new: &Settings, dongle: bool) -> Result<Vec<u8>, String> {
        let cur = self.parse(img);
        let mut out = img.to_vec();
        if new.rate_idx != KEEP && dongle {
            if self.caps.rates_hz.get(new.rate_idx as usize - 1).is_none() {
                return Err("polling rate tidak valid".into());
            }
            let code = self.rate_code(new.rate_idx);
            if pair(img, A_RATE) != Some(code) {
                put_pair(&mut out, A_RATE, code);
            }
        }
        let count = if self.caps.onboard.stages_editable { new.dpi_count } else { cur.dpi_count };
        if count != cur.dpi_count {
            if !(1..=self.slots as u8).contains(&count) {
                return Err(format!("jumlah stage DPI harus 1..{}", self.slots));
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
        for n in 0..self.slots {
            if new.dpi[n] != KEEP as u16 && new.dpi[n] != cur.dpi[n] {
                if !self.dpi_ok(new.dpi[n]) {
                    let (above, step) = self.big.unwrap_or((0, 0));
                    return Err(format!("DPI {} tidak didukung: di atas {above} harus kelipatan {step}", new.dpi[n]));
                }
                let a = A_DPI + 4 * n;
                out[a..a + 4].copy_from_slice(&self.encode_dpi(new.dpi[n]));
            }
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            put_pair(&mut out, A_DEBOUNCE, new.debounce_ms);
        }
        for &(k, a) in self.extras {
            if let Some(&v) = new.extras.get(k) {
                if cur.extras.get(k) != Some(&v) {
                    put_pair(&mut out, a, v as u8);
                }
            }
        }
        if let Some(&v) = new.extras.get(ANGLE).filter(|v| self.has_angle() && cur.extras.get(ANGLE) != Some(v)) {
            put_pair(&mut out, A_ANGLE, v as i16 as i8 as u8);
            put_pair(&mut out, A_ANGLE_ON, (v != 0) as u8);
        }
        Ok(out)
    }

    /// The DPI light in the image; a record that does not check out is None.
    pub fn parse_light(&self, img: &[u8]) -> Option<Light> {
        self.has_light().then(|| Light {
            colors: (0..self.slots).map(|n| color_text(&img[A_COLOR + 4 * n..A_COLOR + 4 * n + 4])).collect(),
            effect: match (pair(img, A_LIGHT_ON), pair(img, A_EFFECT)) {
                (Some(0), _) => Some(0),
                (Some(_), Some(e @ 1..=2)) => Some(e),
                _ => None,
            },
            brightness: pair(img, A_BRIGHT).map(bright_level),
            speed: pair(img, A_SPEED).filter(|v| (1..=5).contains(v)),
        })
    }

    /// `img` with the parts of `new` that differ from what it shows, as the Hub stores them: "off" only clears the
    /// on flag (the effect stays stored), and a brightness is kept when its level is already the asked one.
    pub fn patch_light(&self, img: &[u8], new: &Light) -> Result<Vec<u8>, String> {
        let cur = self.parse_light(img).ok_or("Mouse ini belum mendukung atur lampu.")?;
        let mut out = img.to_vec();
        if new.colors.len() > self.slots {
            return Err(format!("warna lampu maksimal {} stage", self.slots));
        }
        for (n, c) in new.colors.iter().enumerate() {
            let Some(c) = c else { continue };
            let rgb = parse_color(c).ok_or_else(|| format!("warna {c} tidak valid"))?;
            let a = A_COLOR + 4 * n;
            out[a..a + 3].copy_from_slice(&rgb);
            out[a + 3] = check(&rgb);
        }
        if new.effect != cur.effect {
            match new.effect {
                None => {}
                Some(0) => put_pair(&mut out, A_LIGHT_ON, 0),
                Some(e @ 1..=2) => {
                    put_pair(&mut out, A_EFFECT, e);
                    put_pair(&mut out, A_LIGHT_ON, 1);
                }
                Some(e) => return Err(format!("efek lampu {e} tidak dikenal")),
            }
        }
        if let Some(b) = new.brightness {
            let v = BRIGHT.get((b as usize).wrapping_sub(1)).ok_or("kecerahan lampu harus 1..10")?;
            if new.brightness != cur.brightness {
                put_pair(&mut out, A_BRIGHT, *v);
            }
        }
        if let Some(s) = new.speed {
            if !(1..=5).contains(&s) {
                return Err("kecepatan lampu harus 1..5".into());
            }
            if new.speed != cur.speed {
                put_pair(&mut out, A_SPEED, s);
            }
        }
        Ok(out)
    }

    /// The changed fields as (address, new bytes), one write each, like the official ProtocolDataUpdate.
    pub fn diff(&self, old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
        let mut w: Vec<(usize, Vec<u8>)> = self
            .fields()
            .into_iter()
            .filter(|&(a, n)| old[a..a + n] != new[a..a + n])
            .map(|(a, n)| (a, new[a..a + n].to_vec()))
            .collect();
        // fewer stages: the active stage first, so the mouse is never on one that is gone
        w.sort_by_key(|&(a, _)| a == A_COUNT && new[a] < old[a]);
        w
    }

    /// What this mouse takes now beyond its caps: over the cable the polling rate is never written (`patch` keeps
    /// it), so the only rate offered is the one the image shows, or none when it cannot be shown (KEEP). Through the
    /// dongle: the caps.
    pub fn limits(&self, set: &Settings, dongle: bool) -> Option<Limits> {
        if dongle {
            return None;
        }
        let shown = (set.rate_idx as usize).checked_sub(1).and_then(|i| self.caps.rates_hz.get(i));
        Some(Limits { rates_hz: Some(shown.into_iter().copied().collect()), ..Limits::default() })
    }

    fn battery_from_mv(&self, mv: u16) -> u8 {
        let t = self.battery_mv;
        if mv <= t[0] {
            return 0;
        }
        match t.iter().position(|&x| mv <= x) {
            None => 100,
            Some(i) => {
                let (lo, hi) = (t[i - 1] as f32, t[i] as f32);
                let x = (i - 1) as f32 + (mv as f32 - lo) / (hi - lo);
                (x / (t.len() - 1) as f32 * 100.0).round() as u8
            }
        }
    }

    /// Battery reply: [6] percent (0..100, else from the millivolts in [8..9], big-endian), [7] bit 0 charging.
    /// No percent and 0 mV is no reading at all (not an empty battery): percent None.
    pub fn parse_battery(&self, r: &[u8]) -> Battery {
        let mv = (r[8] as u16) << 8 | r[9] as u16;
        let percent = if r[6] <= 100 { Some(r[6]) } else { (mv != 0).then(|| self.battery_from_mv(mv)) };
        Battery { percent, charging: r[7] & 1 == 1, ..Battery::now() }
    }
}

/// `new` for `check_settings`, which wants a polling, a stage and DPIs: a `KEEP` (0) field keeps the stored value,
/// so a valid value stands in for it, only for the check (`Model::patch` validates what it writes).
fn for_check(new: &Settings, c: &Caps) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut().take(s.dpi_count as usize) {
        if *d == KEEP as u16 {
            *d = c.dpi_min;
        }
    }
    s
}

/// The stage read after a status event differs from the one State shows (only then the stage popup is shown;
/// a battery / other event re-reads an unchanged stage).
fn stage_moved(cur: Option<&Settings>, stage: u8) -> bool {
    cur.is_none_or(|s| s.active_stage != stage)
}

/// Why a plugged-in id gave no config collection, for `State.error` (no other driver claims these ids; the Aria E
/// dongle shares F5D5 but no driver supports it, so the note is right for it too).
fn connect_note(found: bool) -> Option<String> {
    (!found).then(|| super::compx_brands::NO_CONFIG.to_string())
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

// ---------- driver ----------

pub struct Compx {
    model: &'static Model,
    dev: Option<hid::Device>,
    dongle: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Bits of status events (08 0A, byte 6) seen and not handled yet: bit 0 DPI stage, bit 6 battery.
    status: u8,
    /// A write or read-back was not answered: State may be older than the mouse; read it again from then on.
    resync: Option<Instant>,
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

impl Compx {
    pub fn new(model: &'static Model) -> Self {
        Compx { model, dev: None, dongle: false, present: (false, false), status: 0, resync: None, keys: Vec::new(), saved: Vec::new(), macros: Vec::new(), undo_frame: None, bat_raw: None, #[cfg(test)] sim: None }
    }

    fn scan(&self) -> (bool, bool) {
        (hid::present(VID, self.model.pid_dongle), hid::present(VID, self.model.pid_wired))
    }

    /// Sends one whitelisted frame and waits for its reply (3 tries, 1 s each, like the official software).
    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        self.xfer_with(f, FULL)
    }

    /// `xfer` with `(tries, ms)` per try.
    fn xfer_with(&mut self, f: &[u8; LEN], (tries, ms): (u32, u64)) -> Result<[u8; LEN], String> {
        if !self.model.allowed(f) && self.undo_frame.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.model.caps.name));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        // drop what is already queued (status bits kept): a reply that came after a short try gave up must not
        // answer this request (replies only echo cmd, so a late stage read would look like any flash read)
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
            dev.write_report(RID, &f[1..])?;
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                // a late reply to an earlier read must not answer this one (the Windows app checks the address too)
                let late = f[1] == FLASH_READ && r.len() >= LEN && r[3..5] != f[3..5] && r[3..5] != [0, 0];
                if is_reply(r, f[1]) && !late {
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&r[..LEN]);
                    return Ok(out);
                }
                if is_reply(r, STATUS) {
                    self.status |= r[6];
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn read_image(&mut self) -> Result<Vec<u8>, String> {
        self.read_image_with(FULL)
    }

    fn read_image_with(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let size = self.model.image;
        let mut img = vec![0u8; size];
        for a in (0..size).step_by(CHUNK) {
            let len = CHUNK.min(size - a);
            let r = self.xfer_with(&req_read(a, len), t)?;
            img[a..a + len].copy_from_slice(&r[6..6 + len]);
        }
        Ok(img)
    }

    /// Flash bytes at `addr`, in pieces that stay inside a 256-byte page (like the Hub).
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
        if !self.model.has_profiles() {
            return None;
        }
        let r = self.xfer_with(&req_profile(), t).ok()?;
        (r[6] < PROFILES).then_some(r[6] + 1)
    }

    /// The shortcut blocks of the keys whose record points at one.
    fn read_shortcuts(&mut self, records: &[u8]) -> Result<[Vec<u8>; keys::KEY_COUNT], String> {
        let mut out: [Vec<u8>; keys::KEY_COUNT] = Default::default();
        for k in keys::needs_shortcut(records) {
            out[k] = self.read_flash(keys::shortcut_addr(k), keys::SHORTCUT_LEN)?;
        }
        Ok(out)
    }

    /// Buttons from the image, when the records changed since they were last decoded (None = State has them). A
    /// shortcut that cannot be read makes a re-read pending.
    fn sync_buttons(&mut self, img: &[u8]) -> Option<[Button; 8]> {
        let records = img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN].to_vec();
        if records == self.keys {
            return None;
        }
        let Ok(shortcuts) = self.read_shortcuts(&records) else {
            self.keys.clear();
            self.resync = Some(Instant::now() + RESYNC_EVERY);
            return None;
        };
        let b = all_slots(&keys::decode_buttons(&records, &shortcuts));
        self.keys = records;
        Some(b)
    }

    /// Before anything is built on State: the mouse must still be on the profile State shows.
    fn same_profile(&mut self, cx: &Ctx) -> Result<(), String> {
        let shown = cx.state().profile;
        // it did not say which one is active: ask again, short (if it still does not, the Hub goes on too)
        match self.read_profile(if shown.is_some() { FULL } else { QUICK }) {
            Some(p) if Some(p) != shown => {
                self.read_all(cx);
                Err(OTHER_PROFILE.into())
            }
            _ => Ok(()),
        }
    }

    /// The image to change: right profile, and State not older than the mouse (else State is set from it and the user
    /// applies again).
    fn fresh_image(&mut self, cx: &Ctx) -> Result<Vec<u8>, String> {
        self.same_profile(cx)?;
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        if self.resync.is_some() {
            self.set_settings(cx, &img);
            return Err(STALE.into());
        }
        Ok(img)
    }

    /// Write the fields that differ between `img` and `want`, read the image back into State and compare.
    fn write_image(&mut self, cx: &Ctx, img: &[u8], want: &[u8]) -> Result<(), String> {
        self.write_fields(self.model.diff(img, want))?;
        let after = self.read_image().map_err(|e| {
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
    /// first time since it was opened. Files are never replaced, and the same content is not saved twice. No file, no
    /// write.
    fn backup(&mut self, cx: &Ctx, macros: bool) -> Result<(), String> {
        let shown = cx.state().profile;
        if self.saved.contains(&(macros, shown)) {
            return Ok(());
        }
        let areas = if macros {
            vec![(keys::macro_addr(0), keys::MACRO_LEN * keys::MACRO_SLOTS)]
        } else {
            vec![(0, self.model.image), (keys::shortcut_addr(0), 0x20 * keys::KEY_COUNT)]
        };
        let mut flash = Vec::new();
        for (a, n) in areas {
            flash.push((a, self.read_flash(a, n).map_err(backup_failed)?));
        }
        if macros {
            self.macros = flash[0].1.clone();
        }
        save_backup(self.model.caps.id, shown, macros, &flash)?;
        self.saved.push((macros, shown));
        Ok(())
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

    /// `f` between the frames the Hub sends around macro writes.
    fn macro_session(&mut self, f: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        self.xfer(&req_hello())?;
        sleep(Duration::from_millis(30));
        let r = self.xfer(&req_software(true)).and_then(|_| {
            sleep(Duration::from_millis(30));
            f(self)
        });
        if r.is_ok() {
            let _ = self.xfer_with(&req_online(), QUICK);
            let _ = self.xfer_with(&req_battery(), QUICK);
        }
        let _ = self.xfer(&req_software(false));
        sleep(Duration::from_millis(30));
        r
    }

    /// After a write that failed half way: put the old bytes back, so no button is left pointing at a broken shortcut
    /// or macro (the Hub rolls its buttons back the same way). Best effort: a mouse that stopped answering keeps what
    /// it has, and State is read again later.
    fn roll_back(&mut self, old: Vec<keys::Write>) {
        for (a, d) in old {
            let f = req_write(a, &d);
            // a button record the app cannot name is put back too, exactly as it was read a moment ago
            let record = d.len() == 4 && a % 4 == 0 && (keys::KEYS_ADDR + 4..keys::KEYS_ADDR + keys::KEYS_LEN).contains(&a);
            self.undo_frame = record.then_some(f);
            let ok = self.xfer(&f).is_ok();
            self.undo_frame = None;
            if !ok && !self.landed(a, &d) {
                return;
            }
            sleep(Duration::from_millis(40));
        }
    }

    /// Whether the mouse holds `data` at `addr`. Asked after a write without a reply: on a wireless link the reply alone
    /// can get lost. A mouse that does not answer this either did not take the write as far as we know.
    fn landed(&mut self, addr: usize, data: &[u8]) -> bool {
        match self.read_flash(addr, data.len()) {
            Ok(b) if b == data => true,
            Ok(_) => {
                sleep(Duration::from_millis(300));
                self.read_flash(addr, data.len()).is_ok_and(|b| b == data)
            }
            Err(_) => false,
        }
    }

    /// The written pieces, read back.
    fn verify(&mut self, writes: &[keys::Write]) -> Result<(), String> {
        for (a, d) in writes {
            let mut b = self.read_flash(*a, d.len());
            if b.as_ref() != Ok(d) {
                // the Hub gives the mouse 300 ms more before it calls it a failure
                sleep(Duration::from_millis(300));
                b = self.read_flash(*a, d.len());
            }
            if b.map_err(|e| format!("read-back gagal: {e}"))? != *d {
                return Err("read-back tidak cocok dengan yang ditulis".into());
            }
        }
        Ok(())
    }

    /// The whole macro block in `slot` (its 32-byte head when it holds none).
    fn read_macro(&mut self, slot: usize) -> Result<Vec<u8>, String> {
        let mut b = self.read_flash(keys::macro_addr(slot), 32)?;
        let len = keys::macro_read_len(&b);
        if len > b.len() {
            b.extend(self.read_flash(keys::macro_addr(slot) + b.len(), len - b.len())?);
        }
        Ok(b)
    }

    /// The mouse behind the dongle answers (not asleep / out of range). Over the cable it always does.
    fn online(&mut self, t: (u32, u64)) -> bool {
        self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] > 0)
    }

    /// Battery with `t` tries; through the dongle only after the mouse is online, as the Hub does.
    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        if self.dongle && !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
        self.bat_raw = super::battery_raw(&r);
        let mut b = self.model.parse_battery(&r);
        let st = cx.state();
        b.charging |= st.cable;
        // no level in this answer: the last known one stays
        Some(b.keep(st.battery.as_ref()))
    }

    /// The changed fields, one write each. A write that is not answered may leave the fields before it written
    /// while State still shows the old ones: a re-read is made pending, so the next apply_settings reads the mouse
    /// into State first instead of writing on top of it, and pump reads it again (as `fantech::write_fields`).
    fn write_fields(&mut self, fields: Vec<(usize, Vec<u8>)>) -> Result<(), String> {
        for (addr, bytes) in fields {
            if let Err(e) = self.xfer(&req_write(addr, &bytes)) {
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

    /// State from a fresh image (with its polling limits over the cable).
    fn set_settings(&mut self, cx: &Ctx, img: &[u8]) {
        let set = self.model.parse(img);
        let limits = self.model.limits(&set, self.dongle);
        let light = self.model.parse_light(img);
        self.resync = None;
        let buttons = self.sync_buttons(img);
        cx.update(|s| {
            s.limits = limits;
            s.settings = Some(set);
            s.light = light;
            if buttons.is_some() {
                s.buttons = buttons;
            }
            s.responding = true;
        });
    }

    /// A pending re-read (an unanswered write / read-back) when it is due: short tries, then again after
    /// RESYNC_EVERY.
    fn resync_due(&mut self, cx: &Ctx) {
        if !self.resync.is_some_and(|t| Instant::now() >= t) {
            return;
        }
        match self.read_image_with(QUICK) {
            Ok(img) => self.set_settings(cx, &img),
            Err(_) => self.resync = Some(Instant::now() + RESYNC_EVERY),
        }
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn read_stage(&mut self, cx: &Ctx) {
        let Ok(r) = self.xfer_with(&req_read(A_STAGE, 2), QUICK) else { return };
        let count = cx.state().settings.map_or(self.model.slots as u8, |s| s.dpi_count);
        let Some(s) = pair(&r[6..8], 0).filter(|&s| s < count) else { return };
        let stage = s + 1;
        // any status event re-reads the stage (like the Hub); only a stage that moved shows the stage popup
        if !stage_moved(cx.state().settings.as_ref(), stage) {
            cx.update(|st| st.responding = true);
            return;
        }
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

impl Driver for Compx {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        if self.model.shared_ids {
            return Connect::Absent; // left to the other make's driver; see `Model::shared_ids`
        }
        let (dongle, cable) = self.scan();
        if !dongle && !cable {
            return Connect::Absent;
        }
        // cable first: it reaches the mouse directly even while the dongle is plugged in
        let mut last_err = None;
        for (pid, is_dongle) in [(self.model.pid_wired, false), (self.model.pid_dongle, true)] {
            let Some(path) = hid::find_collection(VID, pid, self.model.mi, USAGE_PAGE, None) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.dongle = is_dongle;
                    self.present = (dongle, cable);
                    self.status = 0;
                    self.resync = None;
                    self.saved.clear(); // it may be another mouse of the same model
                    cx.update(|s| {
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
        match last_err {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                Connect::Failed
            }
            None => {
                // the id is plugged in but its config collection is not there: say so instead of a silent absence
                if let Some(note) = connect_note(false) {
                    cx.update(|s| s.error = Some(note));
                }
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn diagnose(&mut self, cx: &Ctx) -> Option<String> {
        self.is_open().then(|| super::battery_note(self.bat_raw.as_ref(), true, cx))
    }

    fn release(&mut self) {
        self.bat_raw = None;
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if self.dongle && !self.online(FULL) {
            cx.update(|s| s.responding = false);
            return;
        }
        let version = self.xfer(&req_version()).ok().map(|r| (r[6] as u16) << 8 | r[7] as u16);
        let bat = self.battery(cx, FULL);
        let profile = self.read_profile((3, 400));
        self.keys.clear();
        let img = match self.read_image() {
            Ok(i) => i,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        let set = self.model.parse(&img);
        let limits = self.model.limits(&set, self.dongle);
        let caps = self.model.caps;
        let light = self.model.parse_light(&img);
        self.resync = None;
        let buttons = self.sync_buttons(&img);
        cx.update(|s| {
            s.limits = limits;
            s.light = light;
            s.profile = profile;
            if caps.buttons {
                s.buttons = buttons;
            }
            if let Some(v) = version {
                s.firmware = Some(Firmware {
                    name: format!("{} v{:X}.{:02X}", caps.name, v >> 8, v & 0xFF),
                    receiver: String::new(),
                    mouse: format!("{v:04X}"),
                    model: caps.models[0].into(),
                    max_dpi: caps.dpi_max,
                });
            }
            if bat.is_some() {
                s.battery = bat;
            }
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
    }

    /// Battery / wake-up tick: one short try (an offline mouse on the dongle gives None).
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.battery(cx, QUICK)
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
        // the Hub re-reads the stage on any status event; the official app looks at the bits
        if status != 0 && status & 0x41 != 0x40 {
            // the button may have switched the onboard profile: everything else changes with it
            let shown = cx.state().profile;
            if self.read_profile(QUICK).is_some_and(|p| Some(p) != shown) {
                self.read_all(cx);
            } else {
                self.read_stage(cx);
            }
        }
        // a button changed the polling, the light or another setting on the mouse: read the image again
        if status & 0x2E != 0 && self.resync.is_none() {
            self.resync = Some(Instant::now());
        }
        if status & 0x40 != 0 {
            if let Some(b) = self.read_battery(cx) {
                cx.update(|s| s.battery = Some(b));
            }
        }
        self.resync_due(cx);
    }

    /// The caller keeps what the user did not touch as read here, so a State that was stale is simply replaced.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.same_profile(cx)?;
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.set_settings(cx, &img);
        Ok(Some(self.model.parse(&img)))
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        // always start from what the mouse holds now; `new` was built from State, which may be older than the mouse
        // after an unanswered write (then nothing is written on top of it)
        let img = self.fresh_image(cx)?;
        let cur = m.parse(&img);
        check_settings(m.caps, m.caps.dpi_max, &for_check(&new, m.caps), &cur)?;
        let want = m.patch(&img, &new, self.dongle)?;
        self.write_image(cx, &img, &want)
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let img = self.fresh_image(cx)?;
        let want = self.model.patch_light(&img, new)?;
        if want != img {
            self.backup(cx, false)?;
        }
        self.write_image(cx, &img, &want)
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if new[keys::KEY_COUNT..] != DEFAULT_BUTTONS[keys::KEY_COUNT..] {
            return Err("tombol scroll tidak boleh diubah".into());
        }
        let img = self.fresh_image(cx)?;
        let records = &img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN];
        let shortcuts = self.read_shortcuts(records).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let cur = keys::decode_buttons(records, &shortcuts);
        let want: [Button; keys::KEY_COUNT] = std::array::from_fn(|i| new[i]);
        // an action of another model (a preset): refused before anything is written
        if want.iter().zip(&cur).any(|(b, c)| b != c && self.model.caps.unknown_button(b)) {
            return Err("Mouse ini tidak punya aksi tombol itu.".into());
        }
        let writes = keys::button_writes(records, &shortcuts, &want)?;
        let mut play = false;
        for (b, _) in want.iter().zip(&cur).filter(|(b, c)| b[0] == 0x70 && b != c) {
            play = true;
            let block = self.read_macro(b[1] as usize).map_err(|e| format!("baca macro gagal: {e}"))?;
            if !matches!(keys::decode_macro(&block), keys::MacroBlock::Known { .. }) {
                return Err("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.".into());
            }
        }
        if !writes.is_empty() {
            self.backup(cx, false)?;
        }
        // from here State may be older than the mouse until it is read again
        let write = |d: &mut Self| d.write_fields(writes.clone());
        let mut r = if play { self.macro_session(write) } else { write(self) };
        if r.is_ok() {
            r = self.verify(&writes);
        }
        if r.is_err() {
            // what each piece held before; a shortcut block that was not in use was not read and stays
            let old = writes.iter().filter_map(|(a, d)| {
                let b = if *a < img.len() {
                    img.get(*a..a + d.len())
                } else {
                    shortcuts[(a - keys::shortcut_addr(0)) / 0x20].get(a % 0x20..a % 0x20 + d.len())
                };
                b.map(|b| (*a, b.to_vec()))
            });
            self.roll_back(old.collect());
        }
        self.keys.clear();
        match self.read_image() {
            Ok(after) => self.set_settings(cx, &after),
            Err(e) => {
                self.resync = Some(Instant::now());
                r = r.and(Err(format!("read-back gagal: {e}")));
            }
        }
        r
    }

    /// The Hub's order: each slot is compared first and only written when it differs. A slot without a macro here is
    /// left as the mouse has it.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        self.same_profile(cx)?;
        let (mut writes, mut before) = (Vec::new(), Vec::new());
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            // refuse a bad macro before anything is read or written
            let len = keys::encode_macro(&m.name, &m.events)?.len();
            if slot >= keys::MACRO_SLOTS {
                return Err(format!("maksimal {} macro", keys::MACRO_SLOTS));
            }
            let old = self.read_flash(keys::macro_addr(slot), len).map_err(|e| format!("baca macro gagal: {e}"))?;
            let w = keys::macro_writes(slot, &old, &m.name, &m.events)?;
            if !w.is_empty() && keep.contains(&(slot as u8)) {
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            before.extend(w.iter().map(|(a, d)| (*a, old[a - keys::macro_addr(slot)..][..d.len()].to_vec())));
            writes.extend(w);
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.check_macros(&before);
        self.backup(cx, true)?;
        // read back after the session, as the Hub does
        let r = self.macro_session(|d| d.write_fields(writes.clone())).and_then(|_| self.verify(&writes));
        if r.is_err() {
            let _ = self.macro_session(|d| {
                d.roll_back(before);
                Ok(())
            });
        } else {
            self.wrote_macros(&writes);
        }
        r.map_err(|e| format!("simpan macro gagal: {e}"))
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !self.model.has_profiles() || !(1..=PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let sent = self.xfer(&req_set_profile(n));
        sleep(Duration::from_millis(300));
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

fn backup_failed(e: String) -> String {
    format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}")
}

/// Writes `flash` (address, bytes) to a new file in `mouse-backup`, unless a file for this mouse and profile already
/// holds the same. Files are never replaced.
pub(super) fn save_backup(mouse: &str, profile: Option<u8>, macros: bool, flash: &[(usize, Vec<u8>)]) -> Result<(), String> {
    let dir = CONFIG_DIR.get().ok_or_else(|| backup_failed("folder config tidak ada".into()))?.join("mouse-backup");
    let profile = profile.map_or("x".to_string(), |p| p.to_string());
    let name = format!("{mouse}-profil{profile}-{}-", if macros { "macro" } else { "setting" });
    let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
    let flash: serde_json::Map<_, _> = flash.iter().map(|(a, b)| (format!("{a:04X}"), hex(b).into())).collect();
    let flash = serde_json::Value::from(flash);
    let same = |p: std::path::PathBuf| {
        let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        old.is_some_and(|o| o["flash"] == flash)
    };
    let had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
    if had.filter(|e| e.file_name().to_string_lossy().starts_with(&name)).any(|e| same(e.path())) {
        return Ok(());
    }
    let now = crate::history::now();
    let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
    let file = serde_json::json!({ "mouse": mouse, "profile": profile, "time": now, "flash": flash });
    std::fs::create_dir_all(&dir).map_err(|e| backup_failed(e.to_string()))?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| backup_failed(e.to_string()))
}

/// The six buttons in the window's eight slots; the wheel is not configurable here, so it shows the stock layout.
pub(super) fn all_slots(b: &[Button; keys::KEY_COUNT]) -> [Button; 8] {
    std::array::from_fn(|i| b.get(i).copied().unwrap_or(DEFAULT_BUTTONS[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Frames byte for byte as the official software builds them (Hub examples, recomputed against HIDUsb.dll).
    #[test]
    fn frames_match_official() {
        let m = &SPIRIT_PRO;
        assert_eq!(hex(&req_online()), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_version()), "08 12 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&req_read(0, 10)), "08 08 00 00 00 0A 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&req_read(4, 2)), "08 08 00 00 04 02 00 00 00 00 00 00 00 00 00 00 3F");
        // DPI stage 1 = 800, stage 2 = 800, polling 1000 Hz
        assert_eq!(hex(&req_write(12, &m.encode_dpi(800))), "08 07 00 00 0C 04 0F 0F 00 37 00 00 00 00 00 00 E1");
        assert_eq!(hex(&req_write(16, &m.encode_dpi(800))), "08 07 00 00 10 04 0F 0F 00 37 00 00 00 00 00 00 DD");
        assert_eq!(hex(&req_write(0, &[1, 0x54])), "08 07 00 00 00 02 01 54 00 00 00 00 00 00 00 00 EF");
    }

    /// DPI records from the Hub drivers' own examples.
    #[test]
    fn dpi_encoding() {
        let cases: &[(&Model, u16, [u8; 4])] = &[
            (&SPIRIT_PRO, 50, [0x00, 0x00, 0x00, 0x55]),
            (&SPIRIT_PRO, 400, [0x07, 0x07, 0x00, 0x47]),
            (&SPIRIT_PRO, 12800, [0xFF, 0xFF, 0x00, 0x57]),
            (&SPIRIT_PRO, 12850, [0x00, 0x00, 0x44, 0x11]),
            (&SPIRIT_PRO, 26000, [0x07, 0x07, 0x88, 0xBF]),
            (&IRIS, 100, [0x01, 0x01, 0x00, 0x53]),
            (&IRIS, 4000, [0x4F, 0x4F, 0x00, 0xB7]),
            (&IRIS, 4200, [0x29, 0x29, 0x11, 0xF2]),
            (&IRIS, 6400, [0x3F, 0x3F, 0x11, 0xC6]),
            (&IRIS, 12800, [0x7F, 0x7F, 0x11, 0x46]),
            (&IRIS, 26000, [0x03, 0x03, 0x55, 0xFA]),
            (&IRIS, 32000, [0x3F, 0x3F, 0x55, 0x82]),
            (&AERO, 26000, [0x07, 0x07, 0x88, 0xBF]),
            (&AERO, 30000, [0x57, 0x57, 0x88, 0x1F]),
            (&AERO, 30100, [0x2C, 0x2C, 0x55, 0xA8]),
        ];
        for &(m, dpi, bytes) in cases {
            assert_eq!(m.encode_dpi(dpi), bytes, "{} {dpi}", m.caps.id);
            assert_eq!(m.decode_dpi(&bytes), Some(dpi), "{} {dpi}", m.caps.id);
        }
        assert!(!IRIS.dpi_ok(4300) && IRIS.dpi_ok(4400) && !AERO.dpi_ok(30150));
    }

    #[test]
    fn whitelist() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            // never: factory reset, pairing, DFU, VID/PID, config/profile commands, handshake, long range
            for cmd in [0x00, 0x01, 0x02, 0x05, 0x09, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x11, 0x14, 0x16, 0x1A, 0x1F, 0xF0] {
                if m.has_profiles() && cmd == PROFILE_READ {
                    continue; // a question, Spirit Pro only
                }
                assert!(!m.allowed(&frame(cmd, 0, 0, &[])), "{} cmd {cmd:02X}", m.caps.id);
            }
            // no unknown bytes (a count no model has, 6, 8, 179), no left button, no 8000 Hz byte through a non-rate field
            for bad in [req_write(2, &[7, 0x4E]), req_write(96, &[1, 1, 0, 0x53]), req_write(179, &[0, 0x55]), req_write(256, &[0])] {
                assert!(!m.allowed(&bad), "{}", m.caps.id);
            }
            assert!(!m.allowed(&req_read(m.image - 2, 4)));
            let mut bad = req_battery();
            bad[16] ^= 1;
            assert!(!m.allowed(&bad));
            assert!(m.allowed(&req_write(169, &[8, 0x4D])));
        }
        assert!(!SPIRIT_PRO.allowed(&frame(ONLINE, 0, 0x80, &[])), "online with flags is not sent");
        // AERO's kill mode / wheel debounce are its own
        assert!(AERO.allowed(&req_write(225, &[1, 0x54])) && !SPIRIT_PRO.allowed(&req_write(225, &[1, 0x54])));
        // 5 DPI slots on the IRIS: no 6th
        assert!(!IRIS.allowed(&req_write(32, &[7, 7, 0, 0x47])) && SPIRIT_PRO.allowed(&req_write(32, &[7, 7, 0, 0x47])));
    }

    /// Profile and macro session frames, byte for byte as the Hub's nE, eD, tD, OE and o(76..82) build them.
    #[test]
    fn onboard_frames_match_hub() {
        assert_eq!(hex(&req_profile()), "08 0E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3F");
        assert_eq!(hex(&req_set_profile(1)), "08 0F 00 00 00 01 00 00 00 00 00 00 00 00 00 00 3D");
        assert_eq!(hex(&req_set_profile(4)), "08 0F 00 00 00 01 03 00 00 00 00 00 00 00 00 00 3A");
        assert_eq!(hex(&req_hello()), "08 01 00 00 00 08 57 94 B6 FA 20 03 02 00 00 00 84");
        assert_eq!(hex(&req_software(true)), "08 02 00 00 00 01 01 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_software(false)), "08 02 00 00 00 01 00 00 00 00 00 00 00 00 00 00 4A");
        let ok = [req_profile(), req_set_profile(1), req_set_profile(4), req_hello(), req_software(true), req_software(false)];
        for (i, f) in ok.iter().enumerate() {
            assert!(SPIRIT_PRO.allowed(f));
            // no profiles on the other two; the macro session is the same
            assert_eq!((IRIS.allowed(f), AERO.allowed(f)), (i > 2, i > 2), "{}", hex(f));
        }
        for bad in [
            frame(PROFILE_SET, 0, 1, &[4]),
            frame(PROFILE_SET, 0, 0, &[]),
            frame(PROFILE_SET, 0, 2, &[0, 1]),
            frame(PROFILE_SET, 1, 1, &[0]),
            frame(SOFTWARE, 0, 1, &[2]),
            frame(HELLO, 0, 8, &[0; 8]),
        ] {
            assert!(!SPIRIT_PRO.allowed(&bad), "{}", hex(&bad));
        }
    }

    #[test]
    fn onboard_whitelist() {
        let m = &SPIRIT_PRO;
        let rec = |v: &[u8]| [v, &[check(v)]].concat();
        for (a, d) in [(44, rec(&[255, 128, 0])), (64, rec(&[255, 0, 255])), (76, rec(&[2])), (78, rec(&[128])), (80, rec(&[5])), (82, rec(&[0]))] {
            assert!(m.allowed(&req_write(a, &d)), "{a}");
            assert!(!AERO.allowed(&req_write(a, &d)), "{a}: no light settings");
            assert_eq!(IRIS.allowed(&req_write(a, &d)), a != 64, "{a}: the IRIS has 5 stages");
        }
        for (a, d) in [
            (44, vec![255, 128, 0, 0]),      // check byte
            (45, rec(&[255, 128, 0])),       // not a field start
            (68, rec(&[1, 2, 3])),           // colour 7
            (44, vec![255]),
            (76, rec(&[0])),                 // the Hub clears the on flag instead
            (76, rec(&[3])),
            (78, rec(&[127])),
            (80, rec(&[6])),
            (82, rec(&[2])),
            (84, rec(&[0])),
            (76, [rec(&[1]), rec(&[128])].concat()),
            (96, rec(&[1, 2, 0])),           // the left button
            (160, rec(&[1])),                // LED bar
            (192, vec![0]),
            (0xF00, vec![0]),
        ] {
            assert!(!m.allowed(&req_write(a, &d)), "{a:X} {d:02X?}");
        }
        // a button action only where the Hub offers it for that mouse
        for (d, ok) in [
            ([1, 8, 0], [true, true, true]),
            ([4, 50, 3], [true, true, true]),
            ([7, 0, 0], [true, true, true]),
            ([8, 0, 0], [true, true, false]),
            ([8, 1, 0], [true, true, false]),
            ([9, 0, 0], [true, false, false]),
            ([10, 7, 0], [false, false, false]),
        ] {
            assert_eq!([m, &IRIS, &AERO].map(|m| m.allowed(&req_write(100, &rec(&d)))), ok, "{d:?}");
        }
        for m in [m, &IRIS, &AERO] {
            assert!(m.allowed(&req_write(0x120, &[2, 0x82])) && !m.allowed(&req_write(0x1C0, &[2, 0x82])));
        }
        // reads: image, shortcut blocks, macro blocks, nothing after them
        assert!(m.allowed(&req_read(0x100, 10)) && m.allowed(&req_read(0x300, 10)) && m.allowed(&req_read(0xEF6, 10)));
        assert!(!m.allowed(&req_read(0xEF7, 10)) && !m.allowed(&req_read(0x1C0, 1)) && !m.allowed(&req_read(0xBC, 10)));
        for m in [m, &IRIS, &AERO] {
            for f in keys::macro_writes(7, &[], "x", &macro_of(70)).unwrap() {
                assert!(m.allowed(&req_write(f.0, &f.1)) && m.allowed(&req_read(f.0, f.1.len())));
            }
        }
    }

    fn macro_of(n: usize) -> Vec<crate::protocol::MacroEvent> {
        (0..n).map(|i| crate::protocol::MacroEvent { kind: crate::protocol::MacroKind::Key, code: 4, down: i % 2 == 0, delay: 1 }).collect()
    }

    #[test]
    fn light_read_and_write() {
        let m = &SPIRIT_PRO;
        let mut img = image(m);
        assert_eq!(m.parse_light(&img), Some(Light { colors: vec![None; 6], ..Light::default() }), "nothing readable");
        assert_eq!(IRIS.parse_light(&image(&IRIS)), Some(Light { colors: vec![None; 5], ..Light::default() }));
        assert_eq!(AERO.parse_light(&image(&AERO)), None);
        for n in 0..6 {
            let c = [255, 128, n as u8];
            img[A_COLOR + 4 * n..A_COLOR + 4 * n + 3].copy_from_slice(&c);
            img[A_COLOR + 4 * n + 3] = check(&c);
        }
        for (a, v) in [(A_EFFECT, 2), (A_BRIGHT, 130), (A_SPEED, 3), (A_LIGHT_ON, 1)] {
            put_pair(&mut img, a, v);
        }
        let l = m.parse_light(&img).unwrap();
        assert_eq!((l.colors[1].as_deref(), l.effect, l.brightness, l.speed), (Some("#ff8001"), Some(2), Some(5), Some(3)));
        assert_eq!(m.patch_light(&img, &l).unwrap(), img, "the same light writes nothing (130 stays 130)");
        assert_eq!(m.patch_light(&img, &Light::default()).unwrap(), img, "unknown fields are kept");
        let runs = |n: &Light| {
            let r = m.diff(&img, &m.patch_light(&img, n).unwrap());
            assert!(r.iter().all(|(a, b)| m.allowed(&req_write(*a, b))));
            r
        };
        assert_eq!(runs(&Light { effect: Some(0), ..l.clone() }), vec![(82, vec![0, 0x55])], "off keeps the effect");
        assert_eq!(runs(&Light { effect: Some(1), ..l.clone() }), vec![(76, vec![1, 0x54])]);
        let mut n = l.clone();
        n.colors[5] = Some("#00FF7f".into());
        (n.brightness, n.speed) = (Some(10), Some(1));
        assert_eq!(runs(&n), vec![(64, vec![0, 255, 127, 0xD7]), (78, vec![255, 0x56]), (80, vec![1, 0x54])]);
        // off, then on with the stored effect
        let mut off = img.clone();
        put_pair(&mut off, A_LIGHT_ON, 0);
        assert_eq!(m.parse_light(&off).unwrap().effect, Some(0));
        assert_eq!(m.diff(&off, &m.patch_light(&off, &l).unwrap()), vec![(82, vec![1, 0x54])]);
        for bad in [
            Light { effect: Some(3), ..l.clone() },
            Light { brightness: Some(0), ..l.clone() },
            Light { brightness: Some(11), ..l.clone() },
            Light { speed: Some(6), ..l.clone() },
            Light { colors: vec![Some("ff0000".into())], ..l.clone() },
            Light { colors: vec![Some("#ff00é".into())], ..l.clone() },
            Light { colors: vec![None; 7], ..l.clone() },
        ] {
            assert!(m.patch_light(&img, &bad).is_err(), "{bad:?}");
        }
        // settings never touch the light or the buttons
        let mut s = m.parse(&img);
        s.dpi[0] = 1200;
        assert_eq!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).len(), 1);
        for (i, v) in BRIGHT.iter().enumerate() {
            assert_eq!(bright_level(*v), i as u8 + 1);
        }
        assert_eq!((bright_level(0), bright_level(23), bright_level(139)), (1, 1, 5), "a tie goes to the lower level, as TE");
    }

    #[test]
    fn onboard_caps_are_consistent() {
        for c in super::super::caps_all() {
            let o = &c.onboard;
            assert!(o.button_actions.is_empty() || c.buttons, "{}", c.id);
            assert!(o.remappable.iter().all(|&i| (1..8).contains(&i)), "{}: left stays", c.id);
            assert_ne!(o.profiles, 1, "{}", c.id);
            assert_eq!(!o.remappable.is_empty(), c.buttons, "{}", c.id);
            assert_eq!(o.macro_slots > 0, c.macros, "{}", c.id);
        }
    }

    /// What the Hub offers per mouse: lights, profiles and button list.
    #[test]
    fn onboard_caps() {
        let caps = [&CAPS_SPIRIT_PRO, &CAPS_IRIS, &CAPS_AERO];
        assert_eq!(caps.map(|c| c.onboard.button_actions.len()), [40, 39, 37]);
        assert_eq!(caps.map(|c| (c.onboard.lighting.is_some(), c.onboard.profiles)), [(true, 4), (true, 0), (false, 0)]);
        let left_out = |c: &Caps| -> Vec<_> {
            keys::ACTIONS.iter().filter(|a| !c.onboard.button_actions.contains(a)).map(|a| a.code).collect()
        };
        assert_eq!(left_out(&CAPS_IRIS), [[0xC0, 9, 0, 0]]);
        assert_eq!(left_out(&CAPS_AERO), [[0xC0, 9, 0, 0], [0xC0, 8, 1, 0], [0xC0, 8, 0, 0]]);
    }

    /// The Hub's writeDpiStage / _writeAll: the count is the pair at 2, IRIS 1..5 and AERO 1..6.
    #[test]
    fn stage_count() {
        for (m, max) in [(&IRIS, 5u8), (&AERO, 6)] {
            let img = image(m);
            let cur = m.parse(&img);
            assert_eq!((cur.dpi_count, cur.active_stage, m.caps.max_stages), (max, 3, max));
            let apply = |img: &[u8], n: &Settings| {
                check_settings(m.caps, m.caps.dpi_max, &for_check(n, m.caps), &m.parse(img))?;
                let out = m.patch(img, n, true)?;
                let w = m.diff(img, &out);
                assert!(w.iter().all(|(a, d)| m.allowed(&req_write(*a, d))));
                Ok::<_, String>((out, w))
            };
            // two stages: the active one moves first, the DPI of the others stays in the mouse
            let mut n = cur.clone();
            (n.dpi_count, n.active_stage) = (2, 2);
            let (two, w) = apply(&img, &n).unwrap();
            assert_eq!(w, [(4, vec![1, 0x54]), (2, vec![2, 0x53])]);
            assert_eq!((m.parse(&two).dpi_count, m.parse(&two).active_stage, m.parse(&two).dpi), (2, 2, cur.dpi));
            // more again: 0 keeps the DPI the mouse has, another one is written
            let mut n = m.parse(&two);
            (n.dpi_count, n.active_stage, n.dpi[2], n.dpi[3]) = (4, 4, 0, 1000);
            let (four, w) = apply(&two, &n).unwrap();
            assert_eq!(w, [(2, vec![4, 0x51]), (4, vec![3, 0x52]), (24, m.encode_dpi(1000).to_vec())]);
            assert_eq!((m.parse(&four).dpi[2], m.parse(&four).dpi[3]), (cur.dpi[2], 1000));
            // refused: no stage, too many, an active stage that goes away or is not known, a new stage without a DPI
            for (count, active) in [(0, 1), (max + 1, 1), (2, 3), (2, KEEP)] {
                let n = Settings { dpi_count: count, active_stage: active, ..cur.clone() };
                assert!(apply(&img, &n).is_err(), "{count} {active}");
            }
            let mut blank = two.clone();
            blank[A_DPI + 8..A_DPI + 12].fill(0xFF);
            let mut n = m.parse(&blank);
            assert_eq!(n.dpi[2], KEEP as u16);
            n.dpi_count = 3;
            assert!(apply(&blank, &n).unwrap_err().contains("tidak terbaca"));
            n.dpi[2] = 1600;
            assert_eq!(m.parse(&apply(&blank, &n).unwrap().0).dpi[2], 1600);
            // an unreadable count is shown as all stages and stays until it is changed
            let mut odd = img.clone();
            odd[A_COUNT] = 9;
            let o = m.parse(&odd);
            assert_eq!(o.dpi_count, max);
            assert!(apply(&odd, &o).unwrap().1.is_empty());
            // only the whole pair, only 1..max
            assert!((1..=max).all(|c| m.allowed(&req_write(2, &[c, 0x55 - c]))));
            for bad in [&[0, 0x55][..], &[max + 1, 0x54 - max], &[2, 0x54], &[2], &[2, 0x53, 1, 0x54]] {
                assert!(!m.allowed(&req_write(2, bad)), "{bad:?}");
            }
            assert!(!m.allowed(&req_write(0, &[1, 0x54, 2, 0x53])) && !m.allowed(&req_write(3, &[0x53])));
        }
        assert!(!CAPS_SPIRIT_PRO.onboard.stages_editable && !SPIRIT_PRO.allowed(&req_write(2, &[3, 0x52])));
        let cur = SPIRIT_PRO.parse(&image(&SPIRIT_PRO));
        let n = Settings { dpi_count: 3, ..cur.clone() };
        assert!(check_settings(&CAPS_SPIRIT_PRO, CAPS_SPIRIT_PRO.dpi_max, &n, &cur).is_err());
    }

    /// The Hub's MO: the angle as i8 at 189, 191 = on unless it is 0; release debounce at 229.
    #[test]
    fn aero_angle_and_release_debounce() {
        let m = &AERO;
        let img = image(m);
        let s = m.parse(&img);
        assert!(!s.extras.contains_key(ANGLE) && !s.extras.contains_key("release_debounce"), "not readable, not shown");
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty());
        let set = |img: &[u8], key: &str, v: u16| {
            let cur = m.parse(img);
            let mut n = cur.clone();
            n.extras.insert(key.into(), v);
            check_settings(m.caps, m.caps.dpi_max, &for_check(&n, m.caps), &cur).unwrap();
            let out = m.patch(img, &n, true).unwrap();
            let w = m.diff(img, &out);
            assert!(w.iter().all(|(a, d)| m.allowed(&req_write(*a, d))));
            assert_eq!(m.parse(&out).extras[key], v);
            (out, w)
        };
        let (on, w) = set(&img, ANGLE, -30i16 as u16);
        assert_eq!(w, [(189, vec![0xE2, 0x73]), (191, vec![1, 0x54])], "-30 degrees");
        assert_eq!(set(&on, ANGLE, 30).1, [(189, vec![30, 0x37])]);
        let (off, w) = set(&on, ANGLE, 0);
        assert_eq!(w, [(189, vec![0, 0x55]), (191, vec![0, 0x55])]);
        assert_eq!(set(&off, "release_debounce", 30).1, [(229, vec![30, 0x37])]);
        // switched off with an angle still stored: 0, and nothing is written for it
        let mut kept = on.clone();
        put_pair(&mut kept, A_ANGLE_ON, 0);
        let s = m.parse(&kept);
        assert_eq!(s.extras[ANGLE], 0);
        assert!(m.diff(&kept, &m.patch(&kept, &s, true).unwrap()).is_empty());
        // out of range is not shown
        put_pair(&mut kept, A_ANGLE, 31);
        put_pair(&mut kept, A_ANGLE_ON, 1);
        assert!(!m.parse(&kept).extras.contains_key(ANGLE));
        // a slider: -30..30 and nothing else (226 was the old way to say -30)
        let x = EXTRAS_AERO.iter().find(|x| x.key == ANGLE).unwrap();
        assert!((-30..=30).all(|v: i16| x.accepts(v as u16)));
        assert!([-31i16, 31, 226, i16::MIN].iter().all(|&v| !x.accepts(v as u16)));
        assert!((-30..=30).all(|v: i16| m.parse(&set(&img, ANGLE, v as u16).0).extras[ANGLE] as i16 == v));
        assert_eq!(RELEASE_MS.iter().map(|o| o.0).collect::<Vec<_>>(), (0..=30).collect::<Vec<_>>());
        assert!(!SPIRIT_PRO.allowed(&req_write(189, &[0, 0x55])) && !IRIS.allowed(&req_write(189, &[0, 0x55])));
    }

    /// A mouse in memory: one flash per profile.
    pub struct Sim {
        flash: Vec<Vec<u8>>,
        profile: usize,
        log: Vec<[u8; LEN]>,
        /// Flash writes left before it stops answering.
        writes_left: usize,
        /// This write from now is not answered, the ones after it are.
        skip: Option<usize>,
        /// This flash write from now is done, but its reply is lost.
        lost: Option<usize>,
    }

    impl Sim {
        fn new(m: &Model) -> Sim {
            let mut img = image(m);
            for (i, rec) in [[1, 1, 0], [1, 2, 0], [1, 4, 0], [1, 8, 0], [1, 16, 0], [2, 1, 0]].iter().enumerate() {
                img[96 + 4 * i..99 + 4 * i].copy_from_slice(rec);
                img[99 + 4 * i] = check(rec);
            }
            for n in 0..6 {
                img[A_COLOR + 4 * n..A_COLOR + 4 * n + 4].copy_from_slice(&[255, 0, 0, check(&[255])]);
            }
            for (a, v) in [(A_EFFECT, 2), (A_BRIGHT, 128), (A_SPEED, 3), (A_LIGHT_ON, 1)] {
                put_pair(&mut img, a, v);
            }
            img.resize(0xF00, 0xFF);
            let mut flash = vec![img; m.caps.onboard.profiles.max(1) as usize];
            if let Some(p2) = flash.get_mut(1) {
                put_pair(p2, A_STAGE, 0); // profile 2 is on stage 1
            }
            Sim { flash, profile: 0, log: vec![], writes_left: usize::MAX, skip: None, lost: None }
        }

        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            self.log.push(*f);
            let mut r = *f;
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            let flash = &mut self.flash[self.profile];
            match f[1] {
                FLASH_READ => r[6..6 + n].copy_from_slice(&flash[a..a + n]),
                FLASH_WRITE => {
                    match self.skip {
                        Some(0) => {
                            self.skip = None;
                            return Err("mouse tidak menjawab".into());
                        }
                        Some(n) => self.skip = Some(n - 1),
                        None => {}
                    }
                    self.writes_left = self.writes_left.checked_sub(1).ok_or("mouse tidak menjawab")?;
                    flash[a..a + n].copy_from_slice(&f[6..6 + n]);
                    let left = self.lost.take();
                    if left == Some(0) {
                        return Err("mouse tidak menjawab".into());
                    }
                    self.lost = left.map(|n| n - 1);
                }
                PROFILE_READ => r[6] = self.profile as u8,
                PROFILE_SET => self.profile = f[6] as usize,
                ONLINE => r[6] = 1,
                _ => {}
            }
            r[16] = check(&r[..16]);
            Ok(r)
        }

        /// Commands sent since the last call, without reads.
        fn sent(&mut self) -> Vec<(u8, usize)> {
            let v = self.log.iter().filter(|f| ![FLASH_READ, PROFILE_READ].contains(&f[1])).map(|f| (f[1], (f[3] as usize) << 8 | f[4] as usize)).collect();
            self.log.clear();
            v
        }
    }

    /// The backup folder is shared by the tests that write: one at a time.
    static BACKUPS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 3554:FB35/FB36 is also the Ignix Xtreme: the AERO driver leaves it alone and sends nothing, the others still open.
    #[test]
    fn aero_ids_are_left_alone() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Compx::new(&AERO);
        assert!(matches!(d.connect(&cx), Connect::Absent));
        assert!(d.dev.is_none() && !cx.state().connected && cx.state().error.is_none());
        assert!(!SPIRIT_PRO.shared_ids && !IRIS.shared_ids);
        assert_eq!(AERO.caps.usb_ids, [(VID, 0xFB36), (VID, 0xFB35)]);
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

    /// Another program changed settings while the window showed the old ones: a change of one setting leaves those alone.
    #[test]
    fn one_change_keeps_the_others() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            let id = m.caps.id;
            let (mut d, cx) = sim(m);
            d.dongle = true;
            let window = cx.state().settings.unwrap();
            let mut want = window.clone();
            {
                let f = &mut d.sim.as_mut().unwrap().flash[0];
                for (a, v) in [(A_RATE, 2), (A_STAGE, 0), (A_LOD, 2), (A_MOTION_SYNC, 0)] {
                    put_pair(f, a, v);
                }
                f[A_DPI + 4..A_DPI + 8].copy_from_slice(&m.encode_dpi(1200));
            }
            (want.rate_idx, want.active_stage, want.dpi[1]) = (3, 1, 1200);
            want.extras.extend([("lod".to_string(), 2), ("motion_sync".to_string(), 0)]);
            let now = d.fresh_settings(&cx).unwrap().unwrap();
            assert_eq!(now, want, "{id}");
            assert_eq!(cx.state().settings, Some(now.clone()), "{id}: the window sees them too");
            // what device.rs builds: only the debounce is the user's
            assert_ne!(window.debounce_ms, 5);
            d.apply_settings(&cx, Settings { debounce_ms: 5, ..now }).unwrap();
            want.debounce_ms = 5;
            assert_eq!(cx.state().settings, Some(want), "{id}");
            let w: Vec<_> = d.sim.as_mut().unwrap().log.drain(..).filter(|f| f[1] == FLASH_WRITE).map(|f| (f[4], f[6])).collect();
            assert_eq!(w, [(A_DEBOUNCE as u8, 5)], "{id}: nothing else is written");
        }
        // stale State is replaced by the fresh read, no second try needed
        let (mut d, cx) = sim(&SPIRIT_PRO);
        d.resync = Some(Instant::now());
        let now = d.fresh_settings(&cx).unwrap().unwrap();
        assert!(d.resync.is_none());
        d.apply_settings(&cx, now.clone()).unwrap();
        // switched to another profile: refused, State shows that profile
        d.sim.as_mut().unwrap().profile = 1;
        assert_eq!(d.fresh_settings(&cx).unwrap_err(), OTHER_PROFILE);
        assert_eq!(cx.state().profile, Some(2));
        // no answer: an error, never made-up values
        d.sim = None;
        assert!(d.fresh_settings(&cx).is_err());
        assert!(d.resync.is_none());
    }

    /// Every byte of every macro is saved before the first one is replaced, and the copy can be written back as it was.
    #[test]
    fn macros_can_be_put_back() {
        let _one = BACKUPS.lock().unwrap_or_else(|e| e.into_inner());
        let all: Vec<u8> = (0..8).flat_map(foreign).collect();
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            let (mut d, cx) = sim(m);
            let dir = CONFIG_DIR.get().unwrap().join("mouse-backup");
            let name = format!("{}-profil{}-macro-", m.caps.id, if m.has_profiles() { "1" } else { "x" });
            let files = || -> Vec<_> {
                let all = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path());
                all.filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&name)).collect()
            };
            files().iter().for_each(|f| std::fs::remove_file(f).unwrap());
            let (from, to) = (keys::macro_addr(0), keys::macro_addr(keys::MACRO_SLOTS));
            d.sim.as_mut().unwrap().flash[0][from..to].copy_from_slice(&all);
            let mac = |n| [None, Some(Macro { name: "Baru".into(), events: macro_of(n) })];
            d.upload_macro(&cx, &mac(70), &[]).unwrap();
            assert_eq!(files().len(), 1);
            assert!(saved_macros(&files()[0]) == all);
            // our own macro edited: no new copy. Changed by another program since: one more, with that macro
            d.upload_macro(&cx, &mac(10), &[]).unwrap();
            assert_eq!(files().len(), 1);
            let at = keys::macro_addr(1);
            d.sim.as_mut().unwrap().flash[0][at..at + keys::MACRO_LEN].copy_from_slice(&foreign(9));
            d.upload_macro(&cx, &mac(20), &[]).unwrap();
            assert_eq!(files().len(), 2);
            assert!(files().iter().any(|f| saved_macros(f)[keys::MACRO_LEN..2 * keys::MACRO_LEN] == foreign(9)));
            // the first copy goes back with frames the whitelist takes, and is what the mouse had
            let first = files().into_iter().map(|f| saved_macros(&f)).find(|b| *b == all).unwrap();
            let mut a = from;
            while a < to {
                let n = CHUNK.min(256 - (a & 0xFF)).min(keys::MACRO_LEN - (a - from) % keys::MACRO_LEN);
                d.xfer(&req_write(a, &first[a - from..][..n])).unwrap();
                a += n;
            }
            assert!(d.read_flash(from, to - from).unwrap() == all);
        }
    }

    fn sim(m: &'static Model) -> (Compx, Ctx) {
        let dir = std::env::temp_dir().join(format!("wisp-compx-{}", std::process::id()));
        let _ = CONFIG_DIR.set(dir);
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Compx::new(m);
        d.sim = Some(Sim::new(m));
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        (d, cx)
    }

    /// The whole path on a simulated mouse: read, back up, write in the Hub's order, read back into State.
    #[test]
    fn simulated_mouse() {
        let _one = BACKUPS.lock().unwrap_or_else(|e| e.into_inner());
        let (mut d, cx) = sim(&SPIRIT_PRO);
        let _ = std::fs::remove_dir_all(CONFIG_DIR.get().unwrap());
        macro_rules! sent { () => { d.sim.as_mut().unwrap().sent() } }
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.settings.as_ref().unwrap().active_stage), (Some(1), Some(DEFAULT_BUTTONS), 3));

        // light: one field, State follows, the original is on disk
        let l = Light { effect: Some(0), ..st.light.clone().unwrap() };
        d.apply_light(&cx, &l).unwrap();
        assert_eq!(sent!(), [(FLASH_WRITE, 82)]);
        assert_eq!(cx.state().light, Some(l.clone()));
        let backup = CONFIG_DIR.get().unwrap().join("mouse-backup").read_dir().unwrap().next().unwrap().unwrap().path();
        let first = std::fs::read_to_string(&backup).unwrap();
        let j: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(&j["flash"]["0000"].as_str().unwrap()[164..168], "0154", "the light was still on in the copy");
        d.apply_light(&cx, &l).unwrap();
        assert!(sent!().is_empty(), "nothing to change, nothing written");

        // a macro button needs its macro in the mouse first
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x70, 2, 1, 2];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        assert!(sent!().is_empty());
        let m = Macro { name: "Uji".into(), events: macro_of(4) };
        d.upload_macro(&cx, &[None, None, Some(m.clone())], &[]).unwrap();
        let s = sent!();
        assert_eq!((s[0].0, s[1].0, s.last().unwrap().0), (HELLO, SOFTWARE, SOFTWARE));
        assert!(s[2..s.len() - 3].iter().all(|&(c, a)| c == FLASH_WRITE && (0x600..0x600 + 53).contains(&a)), "{s:X?}");
        d.upload_macro(&cx, &[None, None, Some(m)], &[]).unwrap();
        assert!(sent!().is_empty(), "already there");
        b[4] = [0x10, 1, 6, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(sent!(), [(HELLO, 0), (SOFTWARE, 0), (FLASH_WRITE, 108), (FLASH_WRITE, 112), (FLASH_WRITE, 0x180), (FLASH_WRITE, 0x18A), (ONLINE, 0), (BATTERY, 0), (SOFTWARE, 0)]);
        assert_eq!(cx.state().buttons, Some(b));
        // another shortcut on the same button: its record does not change, State still follows
        b[4] = [0x10, 1, 0x19, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        sent!();
        // left button and wheel stay
        for i in [0, 6] {
            let mut bad = b;
            bad[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, bad).is_err(), "{i}");
        }
        assert!(sent!().is_empty());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), first, "the first copy is never replaced");

        // profile 2: everything is read again
        d.set_profile(&cx, 2).unwrap();
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.settings.unwrap().active_stage), (Some(2), Some(DEFAULT_BUTTONS), 1));
        assert!(d.set_profile(&cx, 5).is_err());
        // switched on the mouse itself: nothing is written on top, State is the new profile
        d.sim.as_mut().unwrap().profile = 0;
        sent!();
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 1200;
        assert_eq!(d.apply_settings(&cx, s).unwrap_err(), OTHER_PROFILE);
        assert!(sent!().iter().all(|(c, _)| *c != FLASH_WRITE));
        assert_eq!((cx.state().profile, cx.state().buttons), (Some(1), Some(b)));

        // only the reply of a write is lost: the read-back shows it landed, and the rest is written too
        let shortcut = [b[0], [0x10, 1, 5, 0], b[2], b[3], b[4], b[5], b[6], b[7]];
        for lost in 0..3 {
            for want in [shortcut, b] {
                d.sim.as_mut().unwrap().lost = Some(lost);
                d.apply_buttons(&cx, want).unwrap();
                assert_eq!((cx.state().buttons, d.resync), (Some(want), None), "{lost}");
            }
        }
        let mac = |n| [None, None, None, Some(Macro { name: "Hilang".into(), events: macro_of(n) })];
        for lost in 0..4u8 {
            d.sim.as_mut().unwrap().lost = Some(lost as usize);
            d.upload_macro(&cx, &mac(10 + 10 * lost as usize), &[]).unwrap();
            assert_eq!((d.sim.as_ref().unwrap().lost, d.resync), (None, None));
            d.upload_macro(&cx, &mac(10 + 10 * lost as usize), &[3]).unwrap(); // all of it is there
        }
        // a write that is lost, and then the reply of one that puts the old bytes back
        let old = d.sim.as_ref().unwrap().flash[0].clone();
        for lost in 3..5 {
            (d.sim.as_mut().unwrap().skip, d.sim.as_mut().unwrap().lost) = (Some(3), Some(lost));
            assert!(d.upload_macro(&cx, &mac(70), &[]).is_err());
            assert_eq!(d.sim.as_ref().unwrap().lost, None);
            assert!(d.sim.as_ref().unwrap().flash[0] == old, "{lost}");
            d.resync = None;
        }

        // a write that fails half way is put back: buttons with their shortcut, and a macro that a button plays
        d.sim.as_mut().unwrap().skip = Some(1);
        let mut half = b;
        half[1] = [0x10, 2, 9, 0];
        assert!(d.apply_buttons(&cx, half).is_err());
        assert_eq!(cx.state().buttons, Some(b));
        d.resync = None;
        let old = d.sim.as_ref().unwrap().flash[0].clone();
        d.sim.as_mut().unwrap().skip = Some(3);
        assert!(d.upload_macro(&cx, &[None, None, Some(Macro { name: "Lain".into(), events: macro_of(6) })], &[]).is_err());
        assert!(d.sim.as_ref().unwrap().flash[0] == old, "the old macro is back");
        assert_eq!(sent!().last(), Some(&(SOFTWARE, 0)));
        d.resync = None;

        // a record the app cannot name (DPI lock) comes back too
        let lock = [0x0A, 15, 0, check(&[0x0A, 15])];
        d.sim.as_mut().unwrap().flash[0][100..104].copy_from_slice(&lock);
        d.read_all(&cx);
        assert_eq!(cx.state().buttons.unwrap()[1], [0xC0, 0x0A, 15, 0]);
        d.sim.as_mut().unwrap().skip = Some(1);
        let mut half = cx.state().buttons.unwrap();
        half[1] = [0x10, 2, 9, 0];
        assert!(d.apply_buttons(&cx, half).is_err());
        assert_eq!(d.sim.as_ref().unwrap().flash[0][100..104], lock);
        assert!(!SPIRIT_PRO.allowed(&req_write(100, &lock)));
        d.sim.as_mut().unwrap().flash[0][100..104].copy_from_slice(&[1, 2, 0, 0x52]);
        d.read_all(&cx);
        // a slot another button plays is not replaced without saving the macros
        let other = [None, None, Some(Macro { name: "Lain".into(), events: macro_of(6) })];
        assert!(d.upload_macro(&cx, &other, &[2]).unwrap_err().contains("tombol lain"));
        // the mouse did not say its profile once: it is asked again before anything is written
        cx.update(|s| s.profile = None);
        let set = cx.state().settings.unwrap();
        assert_eq!(d.apply_settings(&cx, set).unwrap_err(), OTHER_PROFILE);
        assert_eq!(cx.state().profile, Some(1));
        sent!();

        // a write that stops half way: an error, and State shows what the mouse really has
        let mut b2 = b;
        (b2[1], b2[2]) = ([0, 0, 0, 0], [0, 0, 0, 0]);
        d.sim.as_mut().unwrap().writes_left = 1;
        assert!(d.apply_buttons(&cx, b2).is_err());
        let now = cx.state().buttons.unwrap();
        assert_eq!((now[1], now[2]), ([0, 0, 0, 0], b[2]));
        assert!(sent!().iter().all(|(c, _)| ![0x05, 0x09, 0x0B, 0x0D, 0x16].contains(c)));
        let _ = std::fs::remove_dir_all(CONFIG_DIR.get().unwrap());
    }

    /// The same path on an IRIS and an AERO: one memory, no profile frames, only their own button actions.
    #[test]
    fn simulated_iris_and_aero() {
        let _one = BACKUPS.lock().unwrap_or_else(|e| e.into_inner());
        for m in [&IRIS, &AERO] {
            let (mut d, cx) = sim(m);
            let id = m.caps.id;
            macro_rules! sent { () => { d.sim.as_mut().unwrap().sent() } }
            let st = cx.state();
            assert_eq!((st.profile, st.buttons, st.light.is_some()), (None, Some(DEFAULT_BUTTONS), m.has_light()), "{id}");

            let mac = Macro { name: "Uji".into(), events: macro_of(70) };
            let slots: Vec<_> = (0..8).map(|i| (i == 7).then(|| mac.clone())).collect();
            d.upload_macro(&cx, &slots, &[]).unwrap();
            let s = sent!();
            assert_eq!((s[0].0, s[1].0, s.last().unwrap().0), (HELLO, SOFTWARE, SOFTWARE), "{id}");
            let image = keys::encode_macro("Uji", &mac.events).unwrap();
            assert_eq!(d.sim.as_ref().unwrap().flash[0][0xD80..0xD80 + 383], image[..], "{id}");
            let mut nine = slots.clone();
            nine.push(Some(mac));
            assert!(d.upload_macro(&cx, &nine, &[]).is_err());

            let mut b = DEFAULT_BUTTONS;
            (b[1], b[3], b[5]) = ([0x70, 7, 3, 0], [0x10, 1, 6, 0], [0xC0, 7, 0, 0]);
            d.apply_buttons(&cx, b).unwrap();
            assert_eq!(cx.state().buttons, Some(b), "{id}");
            let f = &d.sim.as_ref().unwrap().flash[0];
            assert_eq!(f[100..120], [6, 7, 3, 0x45, 1, 4, 0, 0x50, 5, 0, 0, 0x50, 1, 16, 0, 0x44, 7, 0, 0, 0x4E]);
            assert_eq!(f[0x160..0x16E], [4, 0x80, 1, 0, 0x81, 6, 0, 0x41, 6, 0, 0x40, 1, 0, 0xC1]);
            sent!();

            // an action only another mouse has is refused before anything is written
            let mut other = b;
            (other[2], other[4]) = ([0, 0, 0, 0], [0xC0, 9, 0, 0]);
            assert!(d.apply_buttons(&cx, other).unwrap_err().contains("tidak punya"));
            assert!(sent!().is_empty(), "{id}");
            // already on the mouse it is shown as it is and kept
            d.sim.as_mut().unwrap().flash[0][112..116].copy_from_slice(&[9, 0, 0, 0x4C]);
            d.read_all(&cx);
            let mut kept = cx.state().buttons.unwrap();
            assert_eq!(kept[4], [0xC0, 9, 0, 0]);
            assert!(m.caps.unknown_button(&kept[4]));
            kept[2] = [0, 0, 0, 0];
            d.apply_buttons(&cx, kept).unwrap();
            assert_eq!(cx.state().buttons, Some(kept));

            let light = cx.state().light.unwrap_or_default();
            let r = d.apply_light(&cx, &Light { effect: Some(1), brightness: Some(10), ..light });
            assert_eq!((r.is_ok(), cx.state().light.is_some()), (m.has_light(), m.has_light()), "{id}");
            assert!(d.set_profile(&cx, 1).is_err());
            let log = std::mem::take(&mut d.sim.as_mut().unwrap().log);
            assert!(log.iter().all(|f| ![PROFILE_READ, PROFILE_SET].contains(&f[1]) && m.allowed(f)), "{id}");
        }
        let _ = std::fs::remove_dir_all(CONFIG_DIR.get().unwrap());
    }

    fn image(m: &Model) -> Vec<u8> {
        let mut img = vec![0xFFu8; m.image];
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, m.slots as u8);
        put_pair(&mut img, A_STAGE, 2);
        put_pair(&mut img, A_LOD, 1);
        for n in 0..m.slots {
            img[A_DPI + 4 * n..A_DPI + 4 * n + 4].copy_from_slice(&m.encode_dpi(m.default_dpi[n]));
        }
        put_pair(&mut img, A_DEBOUNCE, 8);
        put_pair(&mut img, A_MOTION_SYNC, 1);
        put_pair(&mut img, A_SLEEP, 6);
        img
    }

    #[test]
    fn read_modify_write() {
        let m = &SPIRIT_PRO;
        let img = image(m);
        let s = m.parse(&img);
        assert_eq!((s.rate_idx, s.active_stage, s.dpi, s.debounce_ms), (4, 3, crate::protocol::stages(m.default_dpi), 8));
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("sleep"), Some(&6));
        assert!(!s.extras.contains_key("ripple"), "invalid stored value is left out");
        // unchanged settings write nothing
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty());
        // stage 2 -> 1600 and LOD 2 mm: exactly those fields
        let mut n = s.clone();
        n.dpi[1] = 1600;
        n.extras.insert("lod".into(), 2);
        let runs = m.diff(&img, &m.patch(&img, &n, true).unwrap());
        assert_eq!(runs, vec![(10, vec![2, 0x53]), (16, vec![0x1F, 0x1F, 0x00, 0x17])]);
        for (a, b) in &runs {
            assert!(m.allowed(&req_write(*a, b)));
        }
        // polling only through the dongle; over the cable it is kept (a preset's other fields still apply)
        let mut r = s.clone();
        r.rate_idx = 2;
        assert!(m.diff(&img, &m.patch(&img, &r, false).unwrap()).is_empty());
        r.dpi[1] = 1600;
        assert_eq!(m.diff(&img, &m.patch(&img, &r, false).unwrap()), vec![(16, vec![0x1F, 0x1F, 0x00, 0x17])]);
        r.dpi[1] = s.dpi[1];
        assert_eq!(m.diff(&img, &m.patch(&img, &r, true).unwrap()), vec![(0, vec![4, 0x51])]);
    }

    #[test]
    fn other_models() {
        // IRIS: 5 stages, count from the image
        let img = image(&IRIS);
        let s = IRIS.parse(&img);
        assert_eq!((s.dpi_count, s.dpi[4], s.dpi[5]), (5, 6400, 0));
        // AERO: 2000/4000 Hz exist (codes 16/32), 8000 never
        let a = image(&AERO);
        let mut s = AERO.parse(&a);
        s.rate_idx = 6;
        assert_eq!(AERO.diff(&a, &AERO.patch(&a, &s, true).unwrap()), vec![(0, vec![32, 0x35])]);
        assert!(!CAPS_AERO.rates_hz.contains(&8000));
        let mut eight = a.clone();
        put_pair(&mut eight, A_RATE, 64);
        // 8000 Hz is KEEP (not a 1000 Hz stand-in): nothing selected, the byte stays unless a rate is picked
        let e = AERO.parse(&eight);
        assert_eq!(e.rate_idx, KEEP, "8000 Hz is not shown as 1000");
        assert!(check_settings(AERO.caps, AERO.caps.dpi_max, &for_check(&e, AERO.caps), &e).is_ok());
        assert!(AERO.diff(&eight, &AERO.patch(&eight, &e, true).unwrap()).is_empty());
        let mut d = e.clone();
        d.dpi[0] = 1600;
        let runs = AERO.diff(&eight, &AERO.patch(&eight, &d, true).unwrap());
        assert!(runs.iter().all(|(a, _)| *a != A_RATE), "a DPI change keeps 8000 Hz as stored");
        // picking 1000 Hz over a stored 8000 Hz is a real change (was a silent no-op)
        d.rate_idx = 4;
        assert!(AERO.diff(&eight, &AERO.patch(&eight, &d, true).unwrap()).contains(&(A_RATE, vec![1, 0x54])));
        // the whitelist never lets 8000 Hz (or any unknown code) into the polling byte
        assert!(!AERO.allowed(&req_write(A_RATE, &[64, check(&[64])])));
        assert!(!SPIRIT_PRO.allowed(&req_write(A_RATE, &[16, check(&[16])])), "2000 Hz is AERO only");
        assert!(AERO.allowed(&req_write(A_RATE, &[32, check(&[32])])));
    }

    /// A stage or DPI record that cannot be shown is KEEP (no fake default), kept unless picked.
    #[test]
    fn unreadable_debounce_is_deb_keep() {
        let m = &SPIRIT_PRO;
        let mut img = image(m);
        img[A_DEBOUNCE + 1] ^= 1; // broken check byte
        let s = m.parse(&img);
        assert_eq!(s.debounce_ms, DEB_KEEP);
        assert!(check_settings(m.caps, m.caps.dpi_max, &for_check(&s, m.caps), &s).is_ok());
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty(), "255 writes nothing");
        let mut n = s.clone();
        n.debounce_ms = 0; // 0 ms is a real pick and is written
        assert!(!m.diff(&img, &m.patch(&img, &n, true).unwrap()).is_empty());
    }

    #[test]
    fn unreadable_fields_are_keep() {
        let m = &SPIRIT_PRO;
        let mut img = image(m);
        img[A_STAGE + 1] ^= 1; // broken check byte
        img[A_DPI + 3] ^= 1;
        let s = m.parse(&img);
        assert_eq!((s.active_stage, s.dpi[0], s.dpi[1]), (KEEP, KEEP as u16, 800));
        assert!(check_settings(m.caps, m.caps.dpi_max, &for_check(&s, m.caps), &s).is_ok());
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty(), "KEEP writes nothing");
        let mut n = s.clone();
        n.active_stage = 1;
        n.dpi[0] = 400;
        let runs = m.diff(&img, &m.patch(&img, &n, true).unwrap());
        assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), vec![A_STAGE, A_DPI]);
        n.active_stage = 7;
        assert!(m.patch(&img, &n, true).is_err());
    }

    /// Only a stage that moved gives the stage popup (a battery / other status event re-reads the same stage).
    #[test]
    fn stage_popup_only_on_change() {
        let s = SPIRIT_PRO.parse(&image(&SPIRIT_PRO));
        assert!(!stage_moved(Some(&s), s.active_stage));
        assert!(stage_moved(Some(&s), 1));
        assert!(stage_moved(None, 1));
    }

    /// An unanswered write marks State stale; the re-read waits RESYNC_EVERY when it is not answered.
    #[test]
    fn failed_write_marks_state_stale() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Compx::new(&SPIRIT_PRO);
        let r = d.write_fields(vec![(A_RATE, vec![8, check(&[8])]), (A_STAGE, vec![1, check(&[1])])]);
        assert!(r.is_err_and(|e| e.starts_with("tulis setting gagal")));
        assert!(d.resync.is_some());
        assert!(d.write_fields(Vec::new()).is_ok());
        d.resync_due(&cx); // no device: not answered
        assert!(d.resync.is_some_and(|t| t > Instant::now() + RESYNC_EVERY - Duration::from_secs(1)));
        assert!(cx.state().settings.is_none());
        assert_eq!(connect_note(true), None);
        assert!(connect_note(false).is_some_and(|n| n.contains("interface konfigurasi")));
    }

    #[test]
    fn battery() {
        let mut r = [0u8; LEN];
        r[6] = 73;
        r[7] = 1;
        assert_eq!(SPIRIT_PRO.parse_battery(&r), Battery { percent: Some(73), charging: true, ..Battery::now() });
        r[6] = 0xFF;
        r[8] = 0x0F; // 4000 mV = point 15 of 20
        r[9] = 0xA0;
        assert_eq!(SPIRIT_PRO.parse_battery(&r).percent, Some(75));
        // no percent and 0 mV: no reading, not 0 %
        r[8] = 0;
        r[9] = 0;
        assert_eq!(SPIRIT_PRO.parse_battery(&r), Battery { percent: None, charging: true, ..Battery::now() });
        assert_eq!(SPIRIT_PRO.battery_from_mv(3000), 0);
        assert_eq!(IRIS.battery_from_mv(4200), 100);
    }

    /// caps.dpi_ranges offer exactly what the encoder takes: every DPI the window may offer round-trips, every
    /// other value is refused by both the caps check and the driver.
    #[test]
    fn dpi_ranges_match_encoder() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            let c = m.caps;
            for r in c.dpi_ranges {
                assert_eq!(r.min % r.step, 0, "{} range min on its step", c.id);
            }
            if let (Some(f), Some(l)) = (c.dpi_ranges.first(), c.dpi_ranges.last()) {
                assert_eq!((f.min, l.max), (c.dpi_min, c.dpi_max), "{}", c.id);
                assert!(c.dpi_ranges.windows(2).all(|w| w[0].max < w[1].min), "{} sorted", c.id);
            }
            let mut n = 0;
            for v in 0..=u16::MAX {
                let ok = super::super::dpi_valid(c, c.dpi_ranges, c.dpi_max, v);
                assert_eq!(ok, m.dpi_ok(v), "{} {v}", c.id);
                if ok {
                    n += 1;
                    assert_eq!(m.decode_dpi(&m.encode_dpi(v)), Some(v), "{} {v}", c.id);
                }
            }
            assert!(n > 100, "{}", c.id);
        }
        // the boundaries the window must never offer
        for (m, bad) in [
            (&SPIRIT_PRO, &[0u16, 25, 75, 26050][..]),
            (&IRIS, &[50, 150, 4100, 4300, 31900, 32200][..]),
            (&AERO, &[0, 25, 30050, 30150, 39950, 40100][..]),
        ] {
            for &v in bad {
                assert!(!super::super::dpi_valid(m.caps, m.caps.dpi_ranges, m.caps.dpi_max, v), "{} {v}", m.caps.id);
                assert!(!m.dpi_ok(v), "{} {v}", m.caps.id);
            }
        }
        for (m, good) in [(&IRIS, &[100u16, 4000, 4200, 32000][..]), (&AERO, &[50, 30000, 30100, 40000][..])] {
            for &v in good {
                assert!(m.dpi_ok(v), "{} {v}", m.caps.id);
            }
        }
    }

    #[test]
    fn stages_and_debounce() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            assert_eq!(m.caps.max_stages as usize, m.slots, "{}", m.caps.id);
            assert!(m.caps.debounce_opts.is_empty(), "{}: any 0..=max", m.caps.id);
            // every debounce 0..=max goes through the caps check and the patch
            let img = image(m);
            let cur = m.parse(&img);
            for d in 0..=m.caps.debounce_max {
                let mut n = cur.clone();
                n.debounce_ms = d;
                check_settings(m.caps, m.caps.dpi_max, &n, &cur).unwrap();
                let out = m.patch(&img, &n, true).unwrap();
                assert_eq!(pair(&out, A_DEBOUNCE), Some(d));
            }
            let mut n = cur.clone();
            n.debounce_ms = m.caps.debounce_max + 1;
            assert!(check_settings(m.caps, m.caps.dpi_max, &n, &cur).is_err());
        }
        assert_eq!((CAPS_SPIRIT_PRO.max_stages, CAPS_IRIS.max_stages, CAPS_AERO.max_stages), (6, 5, 6));
    }

    /// Over the cable the only polling offered is the stored one (patch keeps it whatever is asked); the dongle
    /// takes caps. A stored rate that cannot be shown offers none over the cable.
    #[test]
    fn cable_limits_polling() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            let mut img = image(m);
            put_pair(&mut img, A_RATE, 2); // 500 Hz stored
            let s = m.parse(&img);
            assert_eq!(m.limits(&s, true), None);
            let lim = m.limits(&s, false).unwrap();
            assert_eq!(lim.rates_hz, Some(vec![500]), "{}", m.caps.id);
            assert_eq!((lim.dpi_ranges, lim.debounce_opts), (None, None));
            for (i, hz) in m.caps.rates_hz.iter().enumerate() {
                let mut n = s.clone();
                n.rate_idx = i as u8 + 1;
                let out = m.patch(&img, &n, false).unwrap();
                assert_eq!(pair(&out, A_RATE), Some(2), "{} {hz}: kept over the cable", m.caps.id);
                assert!(m.patch(&img, &n, true).is_ok());
            }
            put_pair(&mut img, A_RATE, 64);
            let k = m.parse(&img);
            assert_eq!(m.limits(&k, false).unwrap().rates_hz, Some(vec![]), "{}", m.caps.id);
        }
    }

    #[test]
    fn quick_probe_timing() {
        // battery / wake-up probe and status follow-ups: one short try; settings and the first read keep 3 x 1 s
        assert_eq!(QUICK.0, 1);
        assert!((300..=500).contains(&QUICK.1));
        assert_eq!(FULL, (3, 1000));
    }
}
