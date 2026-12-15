//! ATK, VXE (VGN) and other mice on the same Compx/BK chip as the Press Play Spirit Pro (driver/compx.rs).
//! One driver, one `Group` per sensor class; the exact mouse is found from its CID/MID, like the official hub does.
//!
//! Protocol (docs/compx-brands-protocol.md), proven from the official ATK V HUB web configurator (hub.atk.pro, build
//! 3.2.36, the hub ATK and VXE both point to). Its bundle was saved as text and read, never run. The hub's Compx
//! controller (`solutionProvider: COMPX`) speaks exactly the Spirit Pro protocol:
//! - vendor collection usage page 0xFF04, usage 2; 17-byte output/input report ID 8:
//!   `08 cmd 00 addrHi addrLo len data[10] ck`, ck = (0x55 - sum(bytes 0..15)) & 0xFF; replies echo cmd.
//! - settings in a flash image, each value stored as [v, 0x55 - v]; DPI records [x, y, flags, check].
//! - the mouse is identified by GetMouseCIDMID (0x10), looked up in the hub's own CID/MID table.
//!
//! Differences from the Press Play driver: usage page FF04 (not FF02), up to 8 DPI slots, DPI encoding by sensor
//! (PAW3950 Ultra: 10-DPI steps below 10000), LOD codes by sensor, and the hub writes whole blocks (10 bytes from
//! address 0, two DPI stages = 8 bytes, 10 bytes from 169, 6 bytes from 181). Wispmouse writes the same blocks and
//! keeps every byte it does not manage exactly as read.
//!
//! What we send is limited by `allowed()`: online / battery / version / CID-MID queries, flash reads inside the
//! settings image, and flash writes of those blocks only. Never factory reset (0x09), pairing (0x05/0x06/0x13),
//! DownLoadData (0x01), DFU/upgrade (0x0D), profile select (0x0F), long range (0x16), dongle LEDs (0x14/0x18),
//! buttons/macros/shortcuts, or any polling rate above 1000 Hz (the hub only offers 2K-8K after a connection-type
//! query, cmd 0x01, that we do not send).
//!
//! Replies are matched on cmd only (the addr/len echo is not proven yet), so apply_settings reads the image twice
//! and writes nothing unless both reads agree. One-field changes start from a fresh read (`fresh_settings`); a
//! polling / profile status event re-reads the image; CID/MID is checked again before reads and writes, since a
//! receiver is shared by all four groups. apply_settings writes nothing on top of a State known to be stale (a
//! re-read pending or a status event not handled yet): it reads the image into State and asks to apply again.
//! A polling above 1000 Hz, a stage beyond the 6 shown or a DPI record that does not decode is shown as 0 (`KEEP`);
//! 0 in a request keeps the
//! stored value, 1..n is an explicit pick (see `Group::patch`).
//!
//! Not handled here (left for later, see the doc): mice with table-encoded DPI (PAW3311, PAW3315, PAW3395SE),
//! PAW3955 MASTER (other DPI area), and the hub's second family on usage page FF05 ("BITMOUSE", other protocol).

use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, DpiRange, Driver, Extra, Limits, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

pub const RID: u8 = 8;
pub const LEN: usize = 17;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Unsolicited status event: byte 6 bit 0 = DPI stage changed, bit 1 = polling, bit 2 = profile, bit 6 = battery.
const STATUS: u8 = 0x0A;
/// STATUS bits that change settings (stage, polling, profile): while one is pending, State may be stale.
const CHANGED: u8 = 0x07;
const CIDMID: u8 = 0x10;
const VERSION: u8 = 0x12;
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
const A_COUNT: usize = 2; // "maxDpi": number of stages, never written by us
const A_STAGE: usize = 4;
const A_LOD: usize = 10; // "silentHeight"
const A_DPI: usize = 12; // dpi1..dpi8, 4 bytes each
const A_DEBOUNCE: usize = 169; // "stabilizationTime"
const A_MOTION_SYNC: usize = 171;
const A_SLEEP: usize = 173; // "closeLedTime", seconds / 10
const A_ANGLE_SNAP: usize = 175; // "linearCorrection"
const A_RIPPLE: usize = 177;
const A_SENSOR_BLOCK: usize = 181; // sensorEnable, sensorTime, sensorModel
const A_SENSOR_MODE: usize = 185; // "sensorModel": 0 basic, 1 competitive firmware
/// DPI slots in the image (the hub writes them two at a time at 12, 20, 28, 36).
const SLOTS: usize = 8;
/// Stages Wispmouse shows and may write (Settings holds 6); slots 7 and 8 are never touched.
const SHOWN: usize = 6;
/// `rate_idx` / `active_stage` of a stored value that cannot be shown: a polling code other than 125..1000 Hz
/// (the hub set 2K/4K/8K) or a stage beyond the shown ones (7 or 8) / an unreadable byte. parse() and read_stage()
/// put it in State; in a request it means "keep what the mouse has" (`Group::patch`).
const KEEP: u8 = 0;
/// Block 0 would be written while it keeps a 2K/4K/8K polling code, which is never written back.
const POLL_HIGH: &str = "polling di mouse di atas 1000 Hz (diatur dari ATK HUB): pilih 125–1000 Hz dulu";
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

/// The only (address, length) blocks we write, exactly as the hub's SetEEPROM frames.
const BLOCKS: [(usize, usize); 7] = [(0, 10), (A_LOD, 2), (12, 8), (20, 8), (28, 8), (A_DEBOUNCE, 10), (A_SENSOR_BLOCK, 6)];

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

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi: (u16, u16, u16),
    dpi_ranges: &'static [DpiRange],
    extras: &'static [Extra],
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
        // 2000-8000 Hz only after a connection-type query we do not send; 8000 never
        rates_hz: &[125, 250, 500, 1000],
        debounce_max: 20,
        // the hub's list; `no_zero_debounce` mice leave out 0 (State.limits once the mouse is identified)
        debounce_opts: DEBOUNCE,
        dpi_ranges,
        // DPI slots in the image (stage count 1..8 at address 2); the window shows the first 6
        max_stages: SLOTS as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        // the ATK HUB desktop client's process name is not proven yet; the web hub needs no exe
        official_exe: None,
        usb_ids,
    }
}

pub static CAPS_ATK_3395: Caps =
    caps("atk-3395", "ATK / VXE (PAW3395)", NAMES_P3395, (100, 30000, 50), &[], &EXTRAS_12, USB_P3395);
pub static CAPS_ATK_3950: Caps = caps(
    "atk-3950",
    "ATK / VXE (PAW3950)",
    NAMES_P3950,
    (50, 36000, 50),
    &[DpiRange { min: 50, max: 30000, step: 50 }, DpiRange { min: 30100, max: 36000, step: 100 }],
    &EXTRAS_3950,
    USB_P3950,
);
pub static CAPS_ATK_26K: Caps =
    caps("atk-26k", "VXE (CORE26K)", NAMES_CORE26K, (50, 26000, 50), &[], &EXTRAS_12, USB_CORE26K);
pub static CAPS_ATK_3950U: Caps = caps(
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

const fn atk(caps: &'static Caps, sensor: Sensor) -> Group {
    Group { caps, sensor, usage_page: 0xFF04, usage: 2, ids: caps.usb_ids, receivers: ATK_RECEIVERS, mice: ATK_MICE }
}
pub static ATK_3395: Group = atk(&CAPS_ATK_3395, Sensor::P3395);
pub static ATK_3950: Group = atk(&CAPS_ATK_3950, Sensor::P3950);
pub static ATK_26K: Group = atk(&CAPS_ATK_26K, Sensor::Core26k);
pub static ATK_3950U: Group = atk(&CAPS_ATK_3950U, Sensor::P3950Ultra);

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
pub fn req_write(addr: usize, data: &[u8]) -> [u8; LEN] {
    frame(FLASH_WRITE, addr as u16, data.len() as u8, data)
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
        ONLINE | BATTERY | VERSION | CIDMID => addr == 0 && len == 0 && zero(6..16),
        FLASH_READ => (1..=CHUNK).contains(&len) && addr + len <= IMAGE && zero(6..16),
        FLASH_WRITE => {
            if !BLOCKS.contains(&(addr, len)) || !zero(6 + len..16) {
                return false;
            }
            match addr {
                // polling 125..1000 Hz only (codes 8/4/2/1), stage count 1..8, stage below the count; 6..9 as read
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
                // sensor sleep enable / time as read (valid pairs), sensor mode 0/1
                A_SENSOR_BLOCK => [0, 2, 4].iter().all(|&i| ok_pair(i)) && d[4] <= 1,
                // two DPI records, each with its own check byte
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
        };
        let dpi = u16::try_from(dpi).ok()?;
        self.dpi_ok(dpi).then_some(dpi)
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
    pub fn parse(&self, img: &[u8]) -> Settings {
        let s = self.sensor;
        let count = pair(img, A_COUNT).filter(|c| (1..=SLOTS as u8).contains(c)).unwrap_or(SHOWN as u8);
        let dpi_count = count.min(SHOWN as u8);
        let mut dpi = [0u16; 6];
        for (n, d) in dpi.iter_mut().enumerate() {
            let a = A_DPI + 4 * n;
            // a record that does not decode is KEEP (0): nothing shown, kept as read unless a DPI is typed
            *d = s.decode_dpi(&img[a..a + 4]).unwrap_or(KEEP as u16);
        }
        let extras = EXTRAS
            .iter()
            .filter_map(|&(k, a)| pair(img, a).filter(|&v| self.extra_valid(k, v)).map(|v| (k.to_string(), v as u16)))
            .collect();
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
    /// Polling and stage are compared with the STORED values, not with what is shown, since two stored values
    /// cannot be shown (parse gives `KEEP` = 0 for them): a polling code above 1000 Hz (2K/4K/8K, set by the hub)
    /// and a stage beyond the 6 shown (7 or 8).
    /// - `rate_idx` 0 keeps the stored code exactly as read; 1..4 is a pick, written when its code differs from the
    ///   stored one (1000 Hz on a 4K mouse writes code 1).
    /// - `active_stage` 0 keeps the stored stage; 1..dpi_count is a pick, written when it differs from the stored one.
    /// - block 0 (polling + stage) is refused when it has to be written while its polling code is above 1000 Hz and
    ///   the request keeps it: that code may never be written back (the whitelist forbids it too).
    pub fn patch(&self, img: &[u8], new: &Settings, mouse: &Mouse) -> Result<Vec<u8>, String> {
        let cur = self.parse(img);
        let mut out = img.to_vec();
        for n in 0..SHOWN {
            if new.dpi[n] != KEEP as u16 && new.dpi[n] != cur.dpi[n] {
                if !self.sensor.dpi_ok(new.dpi[n]) {
                    return Err(self.sensor.dpi_error(new.dpi[n]));
                }
                let a = A_DPI + 4 * n;
                out[a..a + 4].copy_from_slice(&self.sensor.encode_dpi(new.dpi[n]));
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
                }
            }
        }
        // block 0: polling and stage, 0 = keep as stored, any other value = an explicit pick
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
        let high = matches!(pair(&out, A_RATE), Some(16 | 32 | 64));
        if high && out[A_RATE..A_RATE + 10] != img[A_RATE..A_RATE + 10] {
            return Err(POLL_HIGH.into());
        }
        // every block about to be written must pass the whitelist: say why here instead of a raw frame error
        for (a, bytes) in self.diff(img, &out) {
            if allowed(&req_write(a, &bytes)) {
                continue;
            }
            return Err(match a {
                A_RATE if pair(&out, A_RATE).is_some_and(|c| rate_idx(c).is_none()) => POLL_HIGH.into(),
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
        BLOCKS
            .iter()
            .filter(|&&(a, n)| old[a..a + n] != new[a..a + n])
            .map(|&(a, n)| (a, new[a..a + n].to_vec()))
            .collect()
    }

    /// What the identified mouse takes beyond its caps: no 0 ms debounce on `no_zero_debounce` mice.
    pub fn limits(mouse: &Mouse) -> Option<Limits> {
        mouse.no_zero_debounce.then(|| Limits { debounce_opts: Some(debounce_list(mouse)), ..Limits::default() })
    }

    /// Battery reply: [6] percent, [7] 1 = charging (hub: `batteryLevel`, `batteryCharge`).
    pub fn parse_battery(r: &[u8]) -> Battery {
        Battery { percent: (r[6] <= 100).then_some(r[6]), charging: r[7] == 1 }
    }
}

/// Debounce values `mouse` takes: the hub's list, without 0 on `no_zero_debounce` mice.
fn debounce_list(mouse: &Mouse) -> Vec<u8> {
    DEBOUNCE.iter().copied().filter(|&v| !(mouse.no_zero_debounce && v == 0)).collect()
}

/// Polling code -> 1-based index into [125, 250, 500, 1000]. 2000+ Hz codes are not shown (parse gives `KEEP`)
/// and never written; `Group::patch` replaces them only when 125-1000 Hz is picked.
fn rate_idx(code: u8) -> Option<u8> {
    match code {
        8 => Some(1),
        4 => Some(2),
        2 => Some(3),
        1 => Some(4),
        _ => None,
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
    status: u8,
    /// Image read by `fresh_settings` and when: apply_settings compares its own read with it.
    fresh: Option<(Vec<u8>, Instant)>,
    /// A settings re-read after a status event was not answered: State may be stale, try again from then on.
    resync: Option<Instant>,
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
            status: 0,
            fresh: None,
            resync: None,
        }
    }

    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        self.group.ids.iter().copied().filter(|id| ids.contains(id)).collect()
    }

    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        self.xfer_with(f, FULL)
    }

    /// Sends one whitelisted frame and waits for its reply (`tries` x `ms`).
    fn xfer_with(&mut self, f: &[u8; LEN], (tries, ms): (u32, u64)) -> Result<[u8; LEN], String> {
        if !allowed(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.group.caps.name));
        }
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
            dev.write_report(RID, &f[1..])?;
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
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// The mouse answers (the hub asks this for every connection; [6] == 1 = online).
    fn online(&mut self, t: (u32, u64)) -> bool {
        self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] == 1)
    }

    /// CID/MID of the open mouse, from the cache or asked (after the online check, as the hub does).
    fn identify(&mut self, path: &str) -> Option<(u8, u8)> {
        let now = Instant::now();
        {
            let mut c = IDENT.lock().unwrap();
            c.retain(|(_, _, t)| now.duration_since(*t) < IDENT_TTL);
            if let Some((_, id, _)) = c.iter().find(|(p, _, _)| p == path) {
                return *id;
            }
        }
        let id = if self.online(QUICK) { self.xfer_with(&req_cidmid(), QUICK).ok().map(|r| (r[6], r[7])) } else { None };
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
        Ok(img)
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
        let set = self.group.parse(&img);
        cx.update_event(
            |st| {
                st.settings = Some(set);
                st.responding = true;
            },
            Event::Changed,
        );
        self.resync = None;
        STALE.into()
    }

    /// The changed blocks, one SetEEPROM each. A write that is not answered may leave the blocks before it written
    /// while State still shows the old ones: a re-read is made pending (as `fantech::write_fields`), so the next
    /// apply_settings reads the mouse into State first instead of writing on top of it, and pump reads it again.
    fn write_blocks(&mut self, blocks: Vec<(usize, Vec<u8>)>) -> Result<(), String> {
        for (addr, bytes) in blocks {
            if let Err(e) = self.xfer(&req_write(addr, &bytes)) {
                self.resync = Some(Instant::now());
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        if !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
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
        self.resync = None;
        let set = self.group.parse(&img);
        // a stage beyond the shown ones (KEEP) gets no stage popup
        let ev = if stage_event && set.active_stage != KEEP { Event::DpiButton(set.active_stage) } else { Event::Changed };
        cx.update_event(
            |st| {
                st.settings = Some(set);
                st.responding = true;
            },
            ev,
        );
    }

    fn read_stage(&mut self, cx: &Ctx) {
        let Some(s) = self.xfer_with(&req_read(A_STAGE, 2), QUICK).ok().and_then(|r| pair(&r[6..8], 0)) else {
            // not answered: State may hold an old stage now, so the settings are read again until they are current
            self.resync = Some(Instant::now());
            return;
        };
        let count = cx.state().settings.map_or(SHOWN as u8, |s| s.dpi_count);
        if s >= count {
            // a stage beyond the shown ones (7 or 8): State shows what parse shows for it (KEEP), no stage popup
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
    fn caps(&self) -> &'static Caps {
        self.group.caps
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
        let mut paths = 0;
        let mut answers = Vec::new();
        let mut seen = Vec::new();
        for (vid, pid) in order {
            // every FF04 collection of this (VID, PID): two receivers with the same PID can be plugged in at once,
            // and the first may hold a sleeping mouse while the second one's mouse answers
            for (path, _) in hid::find_named(vid, pid, g.usage_page, Some(g.usage)) {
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
                        // a mouse of another sensor class (or one we do not know) is left to the other drivers
                        let Some(mouse) = id.and_then(|(c, m)| g.mouse(c, m)) else {
                            self.release();
                            continue;
                        };
                        let is_dongle = g.receivers.contains(&(vid, pid));
                        // a cable holding another mouse (cable ids are shared too) does not charge this one
                        let cable = on_cable(&present, g.receivers, &seen, (mouse.cid, mouse.mid));
                        self.mouse = Some(mouse);
                        self.dongle = is_dongle;
                        self.present = present;
                        self.status = 0;
                        self.fresh = None;
                        self.resync = None;
                        let limits = Group::limits(mouse);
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
                if let Some(note) = connect_note(paths, &answers, known) {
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
        let version = self.xfer(&req_version()).ok().map(|r| (r[6] as u16) << 8 | r[7] as u16);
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
        let caps = self.group.caps;
        let model = self.mouse.map_or(caps.name, |m| m.name);
        cx.update(|s| {
            if let Some(v) = version {
                s.firmware = Some(Firmware {
                    // the hub shows the version as hex bytes "major.minor"
                    name: format!("{model} v{:X}.{:02X}", v >> 8, v & 0xFF),
                    receiver: String::new(),
                    mouse: format!("{v:04X}"),
                    model: model.into(),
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
        let set = self.group.parse(&img);
        self.fresh = Some((img, Instant::now()));
        let shown = set.clone();
        cx.update(|s| {
            s.settings = Some(shown);
            s.responding = true;
        });
        self.resync = None;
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
        if status & 0x06 != 0 {
            // polling (bit 1) or profile (bit 2) changed on the mouse: any field may differ, read them all again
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
        // the image fresh_settings just read (State was set from it, a one-field change was built from it)
        let fresh = self.fresh.take().filter(|(_, t)| t.elapsed() < FRESH_TTL).map(|(i, _)| i);
        match self.same_mouse(FULL) {
            Some(true) => {}
            Some(false) => return Err(OTHER_MOUSE.into()),
            None => return Err("mouse tidak menjawab".into()),
        }
        // `new` was built from State: when State is known to be stale, nothing is written on top of it
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        // Replies echo only cmd: a late reply (or the ATK HUB web page reading the same mouse) could put another
        // address's bytes into a block that is written back. Two reads must agree before anything is written.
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
        let cur = g.parse(&img);
        check_settings(g.caps, g.caps.dpi_max, &for_check(&new, g.caps), &cur)?;
        let want = g.patch(&img, &new, mouse)?;
        self.write_blocks(g.diff(&img, &want))?;
        let after = self.read_for_state(FULL).map_err(|e| {
            // blocks were written but State still shows the old values: re-read it before the next apply
            self.resync = Some(Instant::now());
            format!("read-back gagal: {e}")
        })?;
        let ok = after == want;
        let set = g.parse(&after);
        cx.update(|s| {
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        self.resync = None;
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }
}

// ---------- tables (generated from the hub's filter list, see docs/compx-brands-protocol.md) ----------

/// (CID, MID) -> mouse, from the ATK hub table `CompxFiltersCustomMap` (last entry wins, as in the hub).
pub static ATK_MICE: &[Mouse] = &[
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

#[cfg(test)]
mod tests {
    use super::*;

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
        // never: DownLoadData, driver status, pairing, factory reset, DFU, profiles, 4K RGB, long range, dongle LEDs
        for cmd in [0x00, 0x01, 0x02, 0x05, 0x06, 0x09, 0x0D, 0x0E, 0x0F, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1D] {
            assert!(!allowed(&frame(cmd, 0, 0, &[])), "cmd {cmd:02X}");
        }
        // 2000 / 4000 / 8000 Hz codes are never written
        for code in [16u8, 32, 64] {
            assert!(!allowed(&req_write(0, &[code, 0x55 - code, 4, 0x51, 1, 0x54, 0, 0x55, 0, 0x55])));
        }
        assert!(allowed(&req_write(0, &[8, 0x4D, 4, 0x51, 1, 0x54, 0, 0, 0, 0])), "bytes 6..9 go back as read");
        // only whole hub blocks: no single field, no button / colour / shortcut / macro areas, no 3rd/4th pair of 8
        for bad in [
            req_write(0, &[1, 0x54]),
            req_write(169, &[8, 0x4D]),
            req_write(36, &[7, 7, 0, 0x47, 7, 7, 0, 0x47]),
            req_write(44, &[0, 0, 0, 0x55, 0, 0, 0, 0x55]),
            req_write(96, &[1, 1, 0, 0x53, 1, 2, 0, 0x52]),
            req_write(187, &[1, 0x54]),
            req_write(227, &[10, 0x4B]),
            req_write(256, &[0]),
        ] {
            assert!(!allowed(&bad), "{}", hex(&bad));
        }
        assert!(allowed(&req_read(180, 10)) && !allowed(&req_read(185, 10)) && !allowed(&req_read(0, 11)));
        // block content: bad pairs, debounce over 20, sensor mode 2 (gated by the hub) are refused
        assert!(!allowed(&req_write(169, &[8, 0x4E, 1, 0x54, 6, 0x4F, 0, 0x55, 1, 0x54])));
        assert!(!allowed(&req_write(169, &[30, 0x37, 1, 0x54, 6, 0x4F, 0, 0x55, 1, 0x54])));
        assert!(!allowed(&req_write(181, &[0, 0x55, 6, 0x4F, 2, 0x53])));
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

    fn image(s: Sensor) -> Vec<u8> {
        let mut img = vec![0xFFu8; IMAGE];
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
        assert_eq!(s.dpi, [400, 800, 1600, 3200, 6400, 12800]);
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
        for g in [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U] {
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
                    assert_eq!(g.sensor.decode_dpi(&g.sensor.encode_dpi(v)), Some(v), "{} {v}", c.id);
                }
            }
        }
        for (g, bad, good) in [
            (&ATK_3395, &[0u16, 50, 125, 30050, 30100][..], &[100u16, 150, 30000][..]),
            (&ATK_3950, &[0, 25, 30050, 30150, 35950, 36100][..], &[50, 30000, 30100, 36000][..]),
            (&ATK_26K, &[0, 25, 26050][..], &[50, 26000][..]),
            (&ATK_3950U, &[0, 5, 10010, 10020, 10040, 30050, 30150, 42100][..], &[10, 10000, 10050, 30000, 30100, 42000][..]),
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
                let lim = Group::limits(m);
                let opts: Vec<u8> = match &lim {
                    Some(l) => {
                        assert!(m.no_zero_debounce && l.rates_hz.is_none() && l.dpi_ranges.is_none());
                        l.debounce_opts.clone().unwrap()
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
        assert!(CAPS_ATK_3950.extras[0].options.iter().any(|(v, _)| *v == 3));
        // 8 stages stored: 6 shown, slots 7 and 8 never written
        let mut eight = image(Sensor::P3395);
        put_pair(&mut eight, A_COUNT, 8);
        put_pair(&mut eight, A_STAGE, 7);
        let p = ATK_3395.parse(&eight);
        assert_eq!((p.dpi_count, p.active_stage), (6, KEEP));
        for (a, _) in ATK_3395.diff(&eight, &ATK_3395.patch(&eight, &p, mouse(&ATK_3395)).unwrap()) {
            assert!(a < 36, "slots 7/8 are never written");
        }
    }

    /// The hub set 2000/4000/8000 Hz (codes 16/32/64): shown as KEEP (no rate selected), never written back;
    /// 1..4 is always an explicit pick, compared with the stored code.
    #[test]
    fn polling_above_1000() {
        let g = &ATK_3395;
        let m = mouse(g);
        for code in [16u8, 32, 64] {
            let mut img = image(g.sensor);
            put_pair(&mut img, A_RATE, code);
            let s = g.parse(&img);
            assert_eq!((s.rate_idx, s.active_stage), (KEEP, 2));
            // an apply that changes nothing keeps the polling the hub set: nothing written
            assert!(g.diff(&img, &g.patch(&img, &s, m).unwrap()).is_empty());
            // tray SetStage on the stage the mouse is on (fresh base: rate_idx KEEP): no polling change, no write
            let mut t = s.clone();
            t.active_stage = 2;
            assert!(g.diff(&img, &g.patch(&img, &t, m).unwrap()).is_empty());
            // tray SetRate(4) = 1000 Hz picked on a 4K mouse: code 1 is written, stage and bytes 6..9 as read
            let mut k = s.clone();
            k.rate_idx = 4;
            let runs = g.diff(&img, &g.patch(&img, &k, m).unwrap());
            assert_eq!(runs, vec![(0, vec![1, 0x54, 4, 0x51, 1, 0x54, 0, 0, 0x81, 0xD4])]);
            assert!(allowed(&req_write(0, &runs[0].1)));
            // 500 Hz: code 2
            let mut r = s.clone();
            r.rate_idx = 3;
            assert_eq!(g.patch(&img, &r, m).unwrap()[..2], [2, 0x53]);
            // a stage change (window, or tray SetStage(3)) keeping the polling would write block 0 with the 2K+
            // code: refused with a clear message, nothing written
            let mut st = s.clone();
            st.active_stage = 3;
            assert_eq!(g.patch(&img, &st, m).unwrap_err(), POLL_HIGH);
            // stage and a supported polling together: fine
            st.rate_idx = 2;
            assert_eq!(g.patch(&img, &st, m).unwrap()[..6], [4, 0x51, 4, 0x51, 2, 0x53]);
            // a DPI-only change writes only its DPI pair block (12..19), never block 0: allowed, polling kept as read
            let mut d = s.clone();
            d.dpi[0] = 450;
            let out = g.patch(&img, &d, m).unwrap();
            let runs = g.diff(&img, &out);
            assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), vec![12]);
            assert_eq!(pair(&out, A_RATE), Some(code));
            // ... but a DPI change together with a stage change needs block 0: refused as a whole
            d.active_stage = 1;
            assert_eq!(g.patch(&img, &d, m).unwrap_err(), POLL_HIGH);
            // the other blocks (function block, sensor block) never touch block 0 either
            let mut f = s.clone();
            f.extras.insert("ripple".into(), 1);
            f.extras.insert("sensor_mode".into(), 1);
            let runs = g.diff(&img, &g.patch(&img, &f, m).unwrap());
            assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), vec![A_DEBOUNCE, A_SENSOR_BLOCK]);
            // check_settings (mod.rs) wants 1..4 / 1..n; KEEP gets a stand-in for the check only
            assert!(check_settings(g.caps, g.caps.dpi_max, &s, &s).is_err());
            assert!(check_settings(g.caps, g.caps.dpi_max, &for_check(&d, g.caps), &s).is_ok());
            assert_eq!(for_check(&k, g.caps).rate_idx, 4, "an explicit pick is checked as it is");
        }
        // an unreadable polling pair is KEEP too; picking a rate rewrites it
        let mut img = image(g.sensor);
        img[A_RATE + 1] ^= 1;
        let mut s = g.parse(&img);
        assert_eq!(s.rate_idx, KEEP);
        s.rate_idx = 2;
        assert_eq!(g.patch(&img, &s, m).unwrap()[..2], [4, 0x51]);
    }

    /// The mouse is on stage 7 or 8 (count 7/8, 6 shown): shown as KEEP (no stage selected), kept unless picked.
    #[test]
    fn stage_beyond_shown() {
        let g = &ATK_3395;
        let m = mouse(g);
        let mut img = image(g.sensor);
        put_pair(&mut img, A_COUNT, 8);
        put_pair(&mut img, A_STAGE, 6);
        let s = g.parse(&img);
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (6, KEEP, 4));
        // an apply that changes nothing keeps stage 7: nothing written
        assert!(g.diff(&img, &g.patch(&img, &s, m).unwrap()).is_empty());
        // tray SetStage(1) / a pick of stage 1 in the window: explicitly written
        let mut one = s.clone();
        one.active_stage = 1;
        let runs = g.diff(&img, &g.patch(&img, &one, m).unwrap());
        assert_eq!(runs, vec![(0, vec![1, 0x54, 8, 0x4D, 0, 0x55, 0, 0, 0x81, 0xD4])]);
        // another stage: written
        let mut p = s.clone();
        p.active_stage = 3;
        assert_eq!(g.patch(&img, &p, m).unwrap()[4..6], [2, 0x53]);
        // stage 7 itself cannot be picked (6 shown)
        p.active_stage = 7;
        assert_eq!(g.patch(&img, &p, m).unwrap_err(), "stage aktif harus 1..6");
        // a polling change (tray SetRate, built from the fresh read) keeps stage 7 as read; the block passes
        let mut r = s.clone();
        r.rate_idx = 2;
        let runs = g.diff(&img, &g.patch(&img, &r, m).unwrap());
        assert_eq!(runs, vec![(0, vec![4, 0x51, 8, 0x4D, 6, 0x4F, 0, 0, 0x81, 0xD4])]);
        assert!(allowed(&req_write(0, &runs[0].1)));
        // tray SetRate on the polling it already has: nothing written
        r.rate_idx = 4;
        assert!(g.diff(&img, &g.patch(&img, &r, m).unwrap()).is_empty());
        // a DPI change does not touch the stage either
        let mut d = s.clone();
        d.dpi[2] = 1650;
        assert!(g.diff(&img, &g.patch(&img, &d, m).unwrap()).iter().all(|(a, _)| *a != 0));
        assert!(check_settings(g.caps, g.caps.dpi_max, &for_check(&d, g.caps), &s).is_ok());
    }

    /// apply_settings' stale guard: pending flags are cleared only once State has been read again.
    #[test]
    fn stale_state() {
        use std::sync::Arc;
        let mut d = CompxBrand::new(&ATK_3395);
        assert!(!d.stale());
        d.status = 0x40; // battery only
        assert!(!d.stale());
        for bit in [0x01u8, 0x02, 0x04] {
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
        for g in [&ATK_3395, &ATK_3950, &ATK_26K, &ATK_3950U] {
            assert!(g.mice.iter().any(|m| m.sensor == g.sensor));
            assert!(g.caps.models.len() > 1 || g.sensor == Sensor::Core26k);
            assert!(!g.caps.verified && !g.caps.rates_hz.contains(&8000) && !g.caps.rates_hz.contains(&2000));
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
        assert_eq!(Group::parse_battery(&r), Battery { percent: Some(73), charging: true });
        r[6] = 0xFF;
        r[7] = 0;
        assert_eq!(Group::parse_battery(&r), Battery { percent: None, charging: false });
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
