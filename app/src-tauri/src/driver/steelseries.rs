//! SteelSeries mice (VID 1038). One driver, one `Model` per protocol group.
//!
//! Every frame comes from the official SteelSeries GG 125.0.0 installer, read statically (never installed or run):
//! the engine's per-device definitions (`apps/engine/deviceSpecifications/*.edevice`, Lisp with byte-exact HID structs)
//! and the GG window code (`resources/app.asar`) for the Hz / DPI tables. rivalcfg agrees where it covers the same
//! mouse. Details and sources: docs/steelseries-protocol.md.
//!
//! - `Proto::Prime` (Prime, Prime+, Prime Rainbow Six, Prime Neo Noir; cable only): read DPI 0xE1, read polling 0xDD,
//!   write DPI 0x61, write polling 0x5D.
//! - `Proto::Gen2` (Aerox 3 Wireless Gen 2, cable 1892 / dongle 1890): read DPI 0xAD, polling 0xAB, battery 0x92;
//!   write DPI 0x2D, polling 0x2B (| 0x40 through the dongle).
//! - `Proto::Battery` (Aerox 3/5/9 Wireless, Prime Wireless, Prime Mini Wireless): battery 0x92 only. GG has no read
//!   for their DPI or polling, so Wispmouse only shows them and their battery.
//! - `Proto::Detect`: every other SteelSeries mouse in GG. Shown as connected; nothing is sent.
//!
//! Report ID 0 on the vendor collection (usage page 0xFFC0, usage 1), 64-byte output reports zero-padded as GG's
//! `(chunk HIDIO 65 ...)`. Never sent: save_to_flash (0x11 / 0x59), firmware update, pairing, bootloader, buttons,
//! macros, lighting, reset. Without save_to_flash a change lives until the mouse powers off, like GG's live deploy.
//!
//! DPI-button events come on GG's sync interface (0xFFC1), which we do not open, so State can be stale. A one-field
//! change (tray stage / polling, battery saver) starts from `fresh_settings`, a read of the mouse right before it;
//! every apply reads the mouse again and writes only the fields where the (full) request differs from that read; and
//! the settings are read again every REFRESH_EVERY (Gen 2: `refresh_model`; Prime, no battery: its battery tick).

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Limits};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x1038;
const USAGE_PAGE: u16 = 0xFFC0;
const USAGE: u16 = 0x0001;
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

/// One SteelSeries USB product: PID, dongle (true) or the mouse itself / its cable, name.
pub type Id = (u16, bool, &'static str);

pub struct Model {
    pub caps: &'static Caps,
    pub proto: Proto,
    pub ids: &'static [Id],
    /// GG `time-between-commands` (ms) for this group.
    gap_ms: u64,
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
        official_app: Some("SteelSeries GG"),
        official_msg: "App resmi mouse sedang terbuka",
        // GG's engine owns the mouse's HID interface; while it runs we stay off
        official_exe: Some("SteelSeriesEngine.exe"),
        usb_ids,
    }
}

const PRIME_IDS: &[Id] =
    &[(0x182E, false, "Prime"), (0x182C, false, "Prime+"), (0x182A, false, "Prime Rainbow Six"), (0x1856, false, "Prime Neo Noir")];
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

pub static CAPS_PRIME: Caps = caps(
    "steelseries-prime",
    "SteelSeries Prime",
    &["SteelSeries Prime", "SteelSeries Prime+", "SteelSeries Prime Rainbow Six", "SteelSeries Prime Neo Noir"],
    true,
    (50, 18000, 50),
    &[125, 250, 500, 1000],
    false,
    // batch_resolution: 1..=5 stages
    5,
    usb_ids!(0x182E, 0x182C, 0x182A, 0x1856),
);
pub static CAPS_GEN2: Caps = caps(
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

pub static PRIME: Model = Model { caps: &CAPS_PRIME, proto: Proto::Prime, ids: PRIME_IDS, gap_ms: 30 };
pub static AEROX3_GEN2: Model = Model { caps: &CAPS_GEN2, proto: Proto::Gen2, ids: GEN2_IDS, gap_ms: 80 };
pub static WIRELESS: Model = Model { caps: &CAPS_BATTERY, proto: Proto::Battery, ids: BATTERY_IDS, gap_ms: 80 };
pub static OTHER: Model = Model { caps: &CAPS_DETECT, proto: Proto::Detect, ids: DETECT_IDS, gap_ms: 0 };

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

impl Model {
    /// The only frames this driver sends to this model (checked right before each write).
    pub fn allowed(&self, f: &[u8], dongle: bool) -> bool {
        let m = mask(dongle);
        match (self.proto, f) {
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
            Some(Battery { percent: Some(r[3].min(100)), charging: r[2] != 0 })
        }
        Proto::Battery if r[1] == BATTERY | mask(dongle) => {
            // GG's levels are 2..21; 0 / 1 are no level (not a real 0 %)
            let level = (r[2] & 0x7F) as i16;
            let percent = (level >= 2).then(|| ((level - 1) * 5).clamp(0, 100) as u8);
            Some(Battery { percent, charging: r[2] & 0x80 != 0 })
        }
        _ => None,
    }
}

/// The event for a settings re-read that found `new` where State showed `old`: the DPI button changed the stage (its
/// own events come on an interface we do not open), so it is a DPI-button event like the drivers that hear it.
fn reread_event(old: Option<&Settings>, new: &Settings) -> Event {
    match old {
        Some(o) if o.active_stage != new.active_stage && (1..=new.dpi_count).contains(&new.active_stage) => {
            Event::DpiButton(new.active_stage)
        }
        _ => Event::Changed,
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

// ---------- settings <-> mouse ----------

fn settings_prime(d: &PrimeDpi, level: u8) -> Settings {
    let mut dpi = [0u16; 6];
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
    let mut dpi = [0u16; 6];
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

/// Frames that turn `cur` into `new` on a Prime (only what changed). `rate_idx` was checked by `check_settings`.
pub fn plan_prime(d: &PrimeDpi, cur: &Settings, new: &Settings) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    if new.dpi != cur.dpi || new.active_stage != cur.active_stage {
        let mut units = d.units;
        for i in 0..d.count as usize {
            if new.dpi[i] != cur.dpi[i] {
                units[i] = new.dpi[i] / P_UNIT;
            }
        }
        out.push(prime_dpi(d.count, new.active_stage - 1, units));
    }
    if new.rate_idx != cur.rate_idx {
        out.push(prime_rate(5 - new.rate_idx));
    }
    out
}

/// Frames that turn `cur` into `new` on a Gen 2. Changed stages get x = y = the new DPI (lift-off kept); untouched
/// stages are written back byte for byte, as read.
pub fn plan_gen2(d: &Gen2Dpi, rate: (u8, u8), dongle: bool, cur: &Settings, new: &Settings) -> Result<Vec<Vec<u8>>, String> {
    let mut out = Vec::new();
    if new.dpi != cur.dpi || new.active_stage != cur.active_stage {
        let mut stages = d.stages;
        for i in 0..d.count as usize {
            if new.dpi[i] != cur.dpi[i] {
                let v = le(new.dpi[i]);
                stages[i * G_STAGE_LEN..i * G_STAGE_LEN + 4].copy_from_slice(&[v[0], v[1], v[0], v[1]]);
            }
        }
        out.push(gen2_dpi(dongle, d.count, new.active_stage - 1, &stages));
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
    /// Detected-only / opened: the PID in use and whether it is a dongle.
    pid: Option<u16>,
    dongle: bool,
    /// Model PIDs plugged in when we connected.
    present: Vec<u16>,
    /// Earliest time of the next settings re-read (`refresh_settings`).
    next_refresh: Instant,
    /// The State.error this driver set while not connected, cleared again when its ids are gone.
    note: Option<String>,
}

impl SteelSeries {
    pub fn new(model: &'static Model) -> Self {
        SteelSeries { model, dev: None, pid: None, dongle: false, present: Vec::new(), next_refresh: Instant::now(), note: None }
    }

    /// This model's PIDs that are plugged in (one path listing; nothing is opened).
    fn scan(&self) -> Vec<u16> {
        let plugged = hid::pids_of(VID);
        self.model.ids.iter().map(|i| i.0).filter(|p| plugged.contains(p)).collect()
    }

    /// Sends one whitelisted frame and, when `want_reply`, waits for the reply that answers it.
    fn xfer(&mut self, f: &[u8], want_reply: bool, tries: u32) -> Result<Vec<u8>, String> {
        if !self.model.allowed(f, self.dongle) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.model.caps.name));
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

    /// Settings as the mouse holds them now (None for models without readable settings).
    fn read_settings(&mut self) -> Result<Option<Settings>, String> {
        Ok(match self.model.proto {
            Proto::Prime => {
                let (d, l) = self.read_prime()?;
                Some(settings_prime(&d, l))
            }
            Proto::Gen2 => {
                let (d, r) = self.read_gen2()?;
                Some(settings_gen2(&d, r, self.dongle))
            }
            _ => None,
        })
    }

    /// Reads DPI / stage / polling again (only the proven read frames) and puts them in State when they changed, so a
    /// DPI-button press shows up and later requests start from it. At most every REFRESH_EVERY; a failed read changes
    /// nothing.
    fn refresh_settings(&mut self, cx: &Ctx) {
        if Instant::now() < self.next_refresh {
            return;
        }
        self.reread(cx);
    }

    /// One settings read now (Prime / Gen 2 with the device open; nothing is sent otherwise), put in State when it
    /// differs. None when there is nothing to read or the read failed (State is left as it was).
    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if self.dev.is_none() || !matches!(self.model.proto, Proto::Prime | Proto::Gen2) {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let Ok(Some(set)) = self.read_settings() else { return None };
        let old = cx.state().settings;
        if old.as_ref() != Some(&set) {
            let s = set.clone();
            cx.update_event(|st| st.settings = Some(s), reread_event(old.as_ref(), &set));
        }
        Some(set)
    }

    fn battery(&mut self, cx: &Ctx, tries: u32) -> Option<Battery> {
        if !self.model.caps.battery || self.dev.is_none() {
            return None;
        }
        let f = battery_req(self.model.proto, self.dongle);
        let r = self.xfer(&f, true, tries).ok()?;
        let mut b = parse_battery(self.model.proto, self.dongle, &r)?;
        let st = cx.state();
        b.charging |= st.cable;
        if b.percent.is_none() {
            // the mouse answered without a level: keep the last known one
            b.percent = st.battery.and_then(|p| p.percent);
        }
        Some(b)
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
                    Ok(d) => self.dev = Some(d),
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
        let set = self.read_settings();
        cx.update(|s| {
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
    /// models have no settings read and send nothing; a failed read gives None (the worker falls back to State).
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if self.dev.is_none() || !matches!(self.model.proto, Proto::Prime | Proto::Gen2) {
            return Ok(None);
        }
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// Nothing to handle: DPI-button and battery events arrive on GG's separate sync interface (0xFFC1), which we do
    /// not open. Draining our own interface notices an unplugged mouse.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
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
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        let frames = match m.proto {
            Proto::Prime => {
                let (d, l) = self.read_prime().map_err(|e| format!("baca setting gagal: {e}"))?;
                let cur = settings_prime(&d, l);
                check_settings(m.caps, m.caps.dpi_max, &new, &cur)?;
                plan_prime(&d, &cur, &new)
            }
            Proto::Gen2 => {
                let (d, r) = self.read_gen2().map_err(|e| format!("baca setting gagal: {e}"))?;
                let cur = settings_gen2(&d, r, self.dongle);
                check_settings(m.caps, m.caps.dpi_max, &new, &cur)?;
                plan_gen2(&d, r, self.dongle, &cur, &new)?
            }
            _ => return Err("Mouse SteelSeries ini belum mendukung atur DPI/polling di Wispmouse.".into()),
        };
        for f in &frames {
            // GG reads the Gen 2's reply to these writes and ignores the Prime's; the read-back below decides
            self.xfer(f, false, 1).map_err(|e| format!("tulis setting gagal: {e}"))?;
            if m.proto == Proto::Gen2 && f[0] & !DONGLE_MASK == G_RATE {
                sleep(Duration::from_millis(300)); // GG: "sleep 300ms for device to take effect"
            }
        }
        let after = self.read_settings().map_err(|e| format!("read-back gagal: {e}"))?;
        let ok = after.as_ref().is_some_and(|a| read_back_ok(a, &new));
        self.next_refresh = Instant::now() + REFRESH_EVERY; // just read back
        cx.update(|s| {
            if after.is_some() {
                s.settings = after;
            }
            s.responding = true;
            s.error = None;
        });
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
            for m in [&PRIME, &AEROX3_GEN2, &WIRELESS, &OTHER] {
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
        assert_eq!((s.dpi_count, s.active_stage, s.dpi, s.rate_idx), (3, 2, [400, 800, 1600, 0, 0, 0], 4));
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
        assert_eq!(parse_battery(Proto::Gen2, true, &[0, 0x92, 1, 77]), Some(Battery { percent: Some(77), charging: true }));
        assert_eq!(parse_battery(Proto::Gen2, true, &[0, 0x92, 0xFF, 0xFF]), None);
        // older wireless: status 0x95 = charging, level 21 -> 100 %; 0x0B -> 50 %; 0x40 = mouse not reached
        assert_eq!(parse_battery(Proto::Battery, true, &[0, 0xD2, 0x95]), Some(Battery { percent: Some(100), charging: true }));
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x0B]), Some(Battery { percent: Some(50), charging: false }));
        assert_eq!(parse_battery(Proto::Battery, true, &[0, 0x40, 0x0B]), None);
        // audit B (steelseries 452): level 0 / 1 is no level, not 0 %; level 2 is the lowest real one (5 %)
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x00]), Some(Battery { percent: None, charging: false }));
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x81]), Some(Battery { percent: None, charging: true }));
        assert_eq!(parse_battery(Proto::Battery, false, &[0, 0x92, 0x02]), Some(Battery { percent: Some(5), charging: false }));
    }

    /// Audit B (steelseries): a stage change found by the settings re-read is a DPI-button event; anything else
    /// (first read, a DPI value or polling change, a stage outside the count) stays a plain change.
    #[test]
    fn reread_raises_dpi_button() {
        let s = |stage: u8, d0: u16, rate: u8| Settings {
            rate_idx: rate,
            dpi_count: 3,
            active_stage: stage,
            dpi: [d0, 1600, 3200, 0, 0, 0],
            scroll_reversed: false,
            debounce_ms: 0,
            extras: BTreeMap::new(),
        };
        assert!(matches!(reread_event(Some(&s(1, 800, 4)), &s(2, 800, 4)), Event::DpiButton(2)));
        assert!(matches!(reread_event(None, &s(2, 800, 4)), Event::Changed));
        assert!(matches!(reread_event(Some(&s(1, 800, 4)), &s(1, 900, 4)), Event::Changed));
        assert!(matches!(reread_event(Some(&s(1, 800, 4)), &s(1, 800, 3)), Event::Changed));
        assert!(matches!(reread_event(Some(&s(1, 800, 4)), &s(5, 800, 4)), Event::Changed));
        let n = no_config_note("Aerox 3 Wireless Gen 2", &[0x1838]);
        assert!(n.contains("(1038:1838)") && n.contains("tidak ditemukan"), "{n}");
    }

    #[test]
    fn ids_are_consistent() {
        let all = [&PRIME, &AEROX3_GEN2, &WIRELESS, &OTHER];
        let mut seen = Vec::new();
        for m in all {
            let from_ids: Vec<(u16, u16)> = m.ids.iter().map(|i| (VID, i.0)).collect();
            assert_eq!(m.caps.usb_ids, &from_ids[..], "{}", m.caps.id);
            for i in m.ids {
                assert!(!seen.contains(&i.0), "PID {:04X} twice", i.0);
                seen.push(i.0);
            }
            assert!(!m.caps.buttons && !m.caps.macros && !m.caps.onboard_autoclick && !m.caps.reset && !m.caps.verified);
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
}
