//! SteelSeries Rival 700 (1038:1700) and Rival 710 (1038:1730): wired, with a small screen and a vibration motor.
//!
//! Evidence (docs/steelseries-protocol.md, "Rival 700 / 710"): the mouse definition of SteelSeries GG 126.0.0
//! (`rival-700.edevice`, which `rival_710.edevice` includes), its light encoder and window code, read against the official
//! firmware 0.114. The two firmwares differ only in their USB id.
//!
//! No report IDs. Frame `cmd selector ..`; selector 0 = what the mouse runs now, 1 = its edit copy (written only to save
//! into a profile). Small frames go out as output report, tables as feature report. An answer never says what it answers,
//! so every answer must parse as what was asked, and one request is out at a time.
//! The mouse keeps 5 profiles, chosen in its own menu. No command tells which one it runs: that is found by the profile's
//! name (`Rival700::locate`). "Save" (`09`) only goes to the first one; the others are filled through the edit copy, as in GG.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::steelseries::{self, Record};
use super::{check_settings, Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Onboard, CONFIG_DIR, RAW_BUTTON};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, MacroEvent, MacroKind, Settings, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};

const VID: u16 = 0x1038;
/// (PID, model). Their bootloaders (1701, 1731) are other ids and never opened.
const IDS: [(u16, &str); 2] = [(0x1700, "Rival 700"), (0x1730, "Rival 710")];
const USAGE_PAGE: u16 = 0xFFC0;
const USAGE: u16 = 1;

// ---------- commands ----------

const LIVE: u8 = 0;
const COPY: u8 = 1;
// output report
const DPI: u8 = 0x03;
const RATE: u8 = 0x04;
/// Chooses the DPI level. GG only reads it (0x16); the write is from the firmware's own command table.
const SET_ACTIVE: u8 = 0x06;
/// GG `restart_lighting`, sent after it changed the light: the mouse plays its own light again.
const SHOW_LIGHT: u8 = 0x08;
const SAVE: u8 = 0x09;
const READ_FIRMWARE: u8 = 0x10;
const READ_DPI: u8 = 0x13;
const READ_RATE: u8 = 0x14;
const READ_ACTIVE: u8 = 0x16;
const WHEEL: u8 = 0x33;
const READ_WHEEL: u8 = 0x34;
const READ_SENSOR: u8 = 0x60;
/// The mouse runs this stored profile from now on. Not sent by GG: it is the firmware's own command, and what its menu
/// does. The menu does not learn of it, so after a power cycle the mouse is back on the profile chosen there.
const USE_PROFILE: u8 = 0x70;
/// Writes the edit copy into a stored profile (GG `write_onboard_profile_1` .. `_4`).
const STORE_PROFILE: u8 = 0x71;
/// Loads a stored profile into the edit copy; GG does this for every profile at each start.
const LOAD_PROFILE: u8 = 0x72;
const READ_NAME: u8 = 0x74;
const TRIGGERS: u8 = 0x90;
const RUMBLE: u8 = 0x92;
const READ_RUMBLE: u8 = 0x93;
// feature report
const LIGHT: u8 = 0x05;
const READ_LIGHT: u8 = 0x15;
const BUTTONS: u8 = 0x31;
const READ_BUTTONS: u8 = 0x32;
const MACROS: u8 = 0x80;
const READ_MACROS: u8 = 0x81;
/// The picture on the screen, shown at once and part of the profile.
const SCREEN: u8 = 0x51;
const READ_SCREEN: u8 = 0x54;

/// The sensor of both models (PMW3360 family). The mouse keeps the DPI once per sensor type; GG knows two more, which
/// count in steps of 50 and end at 8200 and 6400, far below what these mice are sold with.
const SENSOR: u8 = 0x42;
/// `dcpi`: the DPI of this level counts double.
const DOUBLE: u8 = 0xAA;
/// GG `max_resolution`: 100 + 100 * 119 = 12000 DPI.
const RES_MAX: u8 = 119;
const DPI_MAX: u16 = 16000;

/// GG `time-between-commands` is 2 ms; the mouse prepares an answer only after it handled the request.
const GAP: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 10 });
const REPLY_WAIT: Duration = Duration::from_millis(600);
/// GG `post-deploy-sleep-length`.
const SAVE_MS: u64 = 1000;
/// For a profile to be running after `USE_PROFILE`.
const USE_MS: u64 = 300;
/// The mouse's own menu can change everything, unseen.
const REFRESH_EVERY: Duration = Duration::from_secs(30);

const PROFILES: u8 = 5;
/// Pixels of the screen. Row by row, 8 pixels to a byte, the leftmost in the highest bit; 1 = lit.
const SCREEN_SIZE: (u16, u16) = (128, 36);
const SCREEN_LEN: usize = SCREEN_SIZE.0 as usize * SCREEN_SIZE.1 as usize / 8;

const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const FOREIGN: &str = "Ada tombol yang memakai macro dari aplikasi lain, dan macro itu akan hilang. Ganti dulu aksi tombol itu.";
/// The saved macros that buttons play, in the config folder: the mouse holds no names or slots.
const STORE_FILE: &str = "steelseries-rival700-macro.json";

// ---------- caps ----------

/// Records of the button table, then the two of the wheel.
const RECORDS: usize = 9;
const WHEEL_AT: usize = 7;
/// Window slot (left, right, middle, back, forward, DPI, wheel up, wheel down) -> record.
const RECORD_OF: [usize; 8] = [0, 1, 2, 3, 4, 6, 7, 8];
/// The third side button has no slot in the window; it is an extra.
const SIDE: usize = 5;
const SIDE_KEY: &str = "button6";
const RUMBLE_KEYS: [&str; 7] = ["rumble1", "rumble2", "rumble3", "rumble4", "rumble5", "rumble6", "rumble7"];

/// GG's list of vibrations (`rocVibration`), numbers of the motor chip's own effects.
#[rustfmt::skip]
const VIBRATION: &[(u16, &str)] = &[
    (0, "Mati"), (1, "Klik kuat"), (4, "Klik tajam"), (7, "Ketukan lembut"), (10, "Klik ganda"), (12, "Klik tiga kali"),
    (15, "Dengung 750 ms"), (24, "Detik tajam"), (27, "Klik ganda pendek"), (47, "Dengung"), (53, "Denyut kuat"),
];
/// Function, and for media keys the key above it.
#[rustfmt::skip]
const SIDE_ACTIONS: &[(u16, &str)] = &[
    (6, "Tombol mouse 6"), (0, "Nonaktif"), (1, "Klik kiri"), (2, "Klik kanan"), (3, "Klik tengah"), (4, "Back"), (5, "Forward"),
    (0x30, "Ganti stage DPI"), (0x31, "Scroll atas"), (0x32, "Scroll bawah"), (0xCD61, "Play / Pause"), (0xB561, "Lagu berikutnya"),
    (0xB661, "Lagu sebelumnya"), (0xE261, "Mute"), (0xE961, "Volume +"), (0xEA61, "Volume −"),
];
static EXTRAS: [Extra; 8] = [
    Extra { key: SIDE_KEY, label: "Tombol samping ke-3", options: SIDE_ACTIONS },
    Extra { key: RUMBLE_KEYS[0], label: "Getar klik kiri", options: VIBRATION },
    Extra { key: RUMBLE_KEYS[1], label: "Getar klik kanan", options: VIBRATION },
    Extra { key: RUMBLE_KEYS[2], label: "Getar klik tengah", options: VIBRATION },
    Extra { key: RUMBLE_KEYS[3], label: "Getar samping belakang", options: VIBRATION },
    Extra { key: RUMBLE_KEYS[4], label: "Getar samping depan", options: VIBRATION },
    Extra { key: RUMBLE_KEYS[5], label: "Getar samping ke-3", options: VIBRATION },
    Extra { key: RUMBLE_KEYS[6], label: "Getar tombol DPI", options: VIBRATION },
];

const FX_OFF: u8 = 0;
const FX_STATIC: u8 = 1;
const FX_BREATHE: u8 = 2;
const FX_SHIFT: u8 = 3;
const FX_REACT: u8 = 4;

const POOL: usize = 5120;
const CHUNK: usize = 512;
const MACRO_SLOTS: u8 = 10;
/// GG reads back macros of up to 250 events; each of the app's events takes one, and one more for its delay.
const MAX_EVENTS: u8 = 120;

pub static CAPS: Caps = Caps {
    id: "steelseries-rival700",
    name: "SteelSeries Rival 700 / 710",
    models: &["SteelSeries Rival 700", "SteelSeries Rival 710"],
    verified: false,
    settings: true,
    dpi_min: 100,
    dpi_max: DPI_MAX,
    dpi_step: 100,
    rates_hz: &[125, 250, 500, 1000],
    debounce_max: 0,
    debounce_opts: &[],
    // above 12000 the mouse doubles a lower value
    dpi_ranges: &[DpiRange { min: 100, max: 12000, step: 100 }, DpiRange { min: 12200, max: DPI_MAX, step: 200 }],
    max_stages: 2,
    scroll_reverse: false,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    battery: false,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard {
        lighting: Some(Lighting {
            stage_colors: false,
            effects: &[(FX_OFF, "Mati"), (FX_STATIC, "Statis"), (FX_BREATHE, "Napas"), (FX_SHIFT, "Pelangi"), (FX_REACT, "Reaktif")],
            brightness: (0, 0),
            speed: (1, 10),
        }),
        light_names: &["Logo", "Roda"],
        // the left button stays what it is (app rule)
        remappable: &[1, 2, 3, 4, 5, 6, 7],
        button_actions: steelseries::ACTIONS,
        combo_max_keys: 4,
        macro_slots: MACRO_SLOTS,
        macro_min_events: 2,
        macro_max_events: MAX_EVENTS,
        macro_max_delay: u16::MAX,
        macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE],
        macro_max_count: 255,
        macro_readable: true,
        macro_needs_button: true,
        // GG refuses a macro when all of them would fill the memory
        macro_budget: Some((POOL as u16 - 4, 8, 8)),
        // a wheel notch is no button that stays down
        wheel_no_hold: true,
        settings_volatile: true,
        save_permanent: true,
        profiles: PROFILES,
        screen: Some(SCREEN_SIZE),
        save_unknown_to_first: true,
        ..super::NO_ONBOARD
    },
    official_app: Some("SteelSeries GG"),
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: Some("SteelSeriesEngine.exe"),
    usb_ids: &[(VID, IDS[0].0), (VID, IDS[1].0)],
};

// ---------- DPI ----------

/// `resolution dcpi` -> DPI. GG `100 + resolution * 100`, doubled with dcpi; the firmware counts the same.
fn dpi_of(d: [u8; 2]) -> u16 {
    (100 + 100 * d[0] as u16) * if d[1] == DOUBLE { 2 } else { 1 }
}

fn dpi_bytes(dpi: u16) -> Option<[u8; 2]> {
    match dpi {
        100..=12000 if dpi % 100 == 0 => Some([(dpi / 100 - 1) as u8, 0]),
        12200..=DPI_MAX if dpi % 200 == 0 => Some([(dpi / 200 - 1) as u8, DOUBLE]),
        _ => None,
    }
}

// ---------- light ----------

/// Element (init colour 3, reaction colour 3, reaction time 2, effect index, mode) and the 151 bytes of its effect.
const ELEMENT: usize = 10;
const EFFECT: usize = 151;
const ZONE: usize = ELEMENT + EFFECT;
const MODE: usize = 9;
const MODE_EFFECT: u8 = 0;
const MODE_STEADY: u8 = 1;
const MODE_REACT: u8 = 8;
/// One round of the effect for speed 1..10, in ticks of 10 ms (GG takes 33..3000).
const TICKS: [u16; 10] = [3000, 2000, 1500, 1200, 1000, 800, 600, 450, 300, 200];
/// How long a click lights up for speed 1..10 (GG's field takes 0..2000).
const REACT_TIME: [u16; 10] = [2000, 1600, 1300, 1000, 800, 600, 450, 300, 200, 100];
const SPEED: u8 = 5;
const MIN_TICKS: u32 = 33;
/// Colour and where it stands in the round, in percent.
const RAINBOW: [([u8; 3], u32); 6] =
    [([255, 0, 0], 0), ([255, 255, 0], 17), ([0, 255, 0], 33), ([0, 255, 255], 50), ([0, 0, 255], 67), ([255, 0, 255], 83)];

type Rgb = [u8; 3];
/// A stop of an effect: its colour, and the ticks from it to the next one (the last one goes back to the first).
type Stop = (Rgb, u16);

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn rgb(b: &[u8]) -> Rgb {
    [b[0], b[1], b[2]]
}

/// The stops of an effect, as GG reads them back; None when it is empty or not GG's form.
fn stops(e: &[u8]) -> Option<Vec<Stop>> {
    let n = u16_at(e, 146) as usize;
    if !(1..=16).contains(&n) {
        return None;
    }
    let mut c: [i32; 3] = std::array::from_fn(|k| (u16_at(e, 128 + 2 * k) / 16) as i32);
    let mut out = Vec::new();
    for i in 0..n {
        let s = &e[8 * i..8 * i + 8];
        let ticks = u16_at(s, 4);
        if s[6] as usize != (i + 1) % n || ticks == 0 {
            return None;
        }
        out.push((c.map(|v| v.clamp(0, 255) as u8), ticks));
        c = std::array::from_fn(|k| (c[k] + s[k] as i8 as i32 * ticks as i32 / 16).clamp(0, 255));
    }
    Some(out)
}

/// GG `get-colorshift-effect-bytes` / `get-breathe-effect-bytes` (they differ only in their stops). `old`: the effect it
/// replaces, whose wave fields stay.
fn effect(list: &[Stop], old: &[u8]) -> Vec<u8> {
    let mut e = vec![0u8; EFFECT];
    for (i, &(from, ticks)) in list.iter().enumerate() {
        let to = list[(i + 1) % list.len()].0;
        let s = &mut e[8 * i..8 * i + 8];
        for k in 0..3 {
            s[k] = (16 * (to[k] as i32 - from[k] as i32) / ticks as i32) as i8 as u8;
        }
        s[4..6].copy_from_slice(&ticks.to_le_bytes());
        s[6] = ((i + 1) % list.len()) as u8;
    }
    for k in 0..3 {
        e[128 + 2 * k..130 + 2 * k].copy_from_slice(&(list[0].0[k] as u16 * 16).to_le_bytes());
    }
    e[134] = 0xFF;
    if stops(old).is_some() {
        e[136..146].copy_from_slice(&old[136..146]);
        e[150] = old[150];
    } else {
        e[144] = 100; // how far a wave runs per tick; without x and y scale there is no wave
    }
    e[146..148].copy_from_slice(&(list.len() as u16).to_le_bytes());
    let total: u32 = list.iter().map(|s| s.1 as u32).sum();
    e[148..150].copy_from_slice(&(total as u16).to_le_bytes());
    e
}

fn round(list: &[Stop]) -> u32 {
    list.iter().map(|s| s.1 as u32).sum()
}

/// The same stops in a round of `total` ticks.
fn timed(list: &[Stop], total: u16) -> Vec<Stop> {
    let was = round(list).max(1);
    list.iter().map(|&(c, t)| (c, (t as u32 * total as u32 / was).max(MIN_TICKS) as u16)).collect()
}

fn rainbow(total: u16) -> Vec<Stop> {
    let end = |i: usize| RAINBOW.get(i + 1).map_or(100, |s| s.1);
    RAINBOW.iter().enumerate().map(|(i, &(c, at))| (c, (total as u32 * (end(i) - at) / 100).max(MIN_TICKS) as u16)).collect()
}

/// Each colour goes to black and back. The steps are whole sixteenths per tick, so a long one ends a little above it.
fn breathes(list: &[Stop]) -> bool {
    let dark = |i: usize| list[i].0.iter().all(|&v| v as u16 <= list[i - 1].1 / 16 + 1);
    list.len() % 2 == 0 && (1..list.len()).step_by(2).all(dark)
}

/// `rainbow` as it reads back: a little off, and further off after every change of speed if it were taken as it is.
fn ours(list: &[Stop]) -> bool {
    let close = |(s, r): (&Stop, &(Rgb, u32))| (0..3).all(|k| s.0[k].abs_diff(r.0[k]) as u16 <= s.1 / 8);
    list.len() == RAINBOW.len() && list.iter().zip(&RAINBOW).all(close)
}

fn nearest(table: &[u16; 10], v: u32) -> u8 {
    (0..10).min_by_key(|&i| (table[i] as u32).abs_diff(v)).unwrap_or(0) as u8 + 1
}

/// One lit part as the window shows it; None = not one of the effects offered here.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Shown {
    effect: Option<u8>,
    color: Option<Rgb>,
    speed: Option<u8>,
}

fn shown(z: &[u8]) -> Shown {
    let (init, react) = (rgb(z), rgb(&z[3..]));
    let some = |c: Rgb| Some(c).filter(|c| *c != [0; 3]);
    let (effect, color, speed) = match z[MODE] {
        // what it was before: `zone` keeps it in the reaction colour, which a steady light does not use
        MODE_STEADY if init == [0; 3] => (FX_OFF, some(react), None),
        MODE_STEADY => (FX_STATIC, Some(init), None),
        MODE_REACT => (FX_REACT, Some(react), Some(nearest(&REACT_TIME, u16_at(z, 6) as u32))),
        MODE_EFFECT => match stops(&z[ELEMENT..]) {
            Some(s) if breathes(&s) => (FX_BREATHE, Some(s[0].0), Some(nearest(&TICKS, round(&s)))),
            Some(s) => (FX_SHIFT, some(init).or(Some(s[0].0)), Some(nearest(&TICKS, round(&s)))),
            None if z[ELEMENT..].iter().all(|&b| b == 0) => (FX_OFF, some(init), None),
            None => return Shown::default(),
        },
        _ => return Shown::default(),
    };
    Shown { effect: Some(effect), color, speed }
}

/// Zone `i` with another effect, colour or speed. What `to` leaves open and what does not belong to the effect stays.
fn zone(z: &[u8], i: u8, to: Shown) -> Result<Vec<u8>, String> {
    let was = shown(z);
    let mut n = z.to_vec();
    let Some(fx) = to.effect.or(was.effect) else { return Err("Pilih efek lampu dulu: yang tersimpan di mouse tidak dikenal.".into()) };
    let known = to.color.or(was.color);
    let color = known.unwrap_or([255; 3]);
    let speed = to.speed.or(was.speed).unwrap_or(SPEED).clamp(1, 10) as usize - 1;
    // an effect that comes back keeps its own time, unless a speed was picked
    let new_speed = to.speed.is_some() && (to.speed != was.speed || was.effect != Some(fx));
    match fx {
        FX_OFF => {
            n[..3].fill(0);
            n[3..6].copy_from_slice(&known.unwrap_or_default());
            n[MODE] = MODE_STEADY;
        }
        FX_STATIC => {
            n[..3].copy_from_slice(&color);
            n[MODE] = MODE_STEADY;
        }
        FX_REACT => {
            if was.effect != Some(FX_REACT) {
                n[..3].fill(0); // dark until a click
            }
            n[3..6].copy_from_slice(&color);
            if new_speed || u16_at(z, 6) == 0 {
                n[6..8].copy_from_slice(&REACT_TIME[speed].to_le_bytes());
            }
            n[MODE] = MODE_REACT;
        }
        FX_BREATHE | FX_SHIFT => {
            let breathe = fx == FX_BREATHE;
            let own = stops(&z[ELEMENT..]).filter(|s| breathes(s) == breathe);
            let same_color = own.as_ref().is_some_and(|s| !breathe || s[0].0 == color);
            if own.is_none() || new_speed || !same_color {
                let mut list = match own {
                    Some(s) if new_speed => timed(&s, TICKS[speed]),
                    Some(s) => s,
                    None if breathe => vec![(color, TICKS[speed] / 2), ([0; 3], TICKS[speed] / 2)],
                    None => rainbow(TICKS[speed]),
                };
                if breathe {
                    // reads back slightly above black, and one colour is all the window has
                    list[0].0 = color;
                    list.iter_mut().skip(1).step_by(2).for_each(|s| s.0 = [0; 3]);
                } else if ours(&list) {
                    list.iter_mut().zip(&RAINBOW).for_each(|(s, r)| s.0 = r.0);
                }
                n.truncate(ELEMENT);
                n.extend(effect(&list, &z[ELEMENT..]));
            }
            n[..3].copy_from_slice(&color);
            n[8] = i; // GG: logo = effect 0, wheel = effect 1
            n[MODE] = MODE_EFFECT;
        }
        _ => return Err("efek lampu tidak dikenal".into()),
    }
    Ok(n)
}

fn zone_ok(z: &[u8]) -> bool {
    z.len() == ZONE && z[8] <= 0x11 && matches!(z[MODE], 0 | 1 | 2 | 4 | 8 | 16) && u16_at(z, ELEMENT + 146) <= 16
}

fn hex_color(c: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn color_of(s: &str) -> Result<Rgb, String> {
    let n = s.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok());
    let [_, r, g, b] = n.ok_or_else(|| format!("warna {s} tidak valid"))?.to_be_bytes();
    Ok([r, g, b])
}

// ---------- macros ----------

const F_MACRO: u8 = 0x71;
const HEAD: usize = 8;
const MAGIC: u8 = 0x77;
const ONCE: u8 = 1;
const TIMES: u8 = 2;
const HELD: u8 = 3;
const TOGGLED: u8 = 4;

/// GG's 4-byte events: mouse button, key (page 1 = keyboard) and wait. The wait after the last event comes before a repeat.
fn event_bytes(events: &[MacroEvent]) -> Result<Vec<u8>, String> {
    if !events.iter().any(|e| e.down) {
        return Err("macro tidak punya tombol yang ditekan".into());
    }
    let mut out = Vec::new();
    for e in events {
        out.extend(match e.kind {
            MacroKind::Mouse => [0, e.code, 0, e.down as u8],
            MacroKind::Key => [2, e.code, 1, e.down as u8],
        });
        if e.delay > 0 {
            let [lo, hi] = e.delay.to_le_bytes();
            out.extend([4, 0, lo, hi]);
        }
    }
    Ok(out)
}

/// A whole macro. After the event count: plays on press (1), times, and GG's 15 ms between two rounds.
fn macro_bytes(events: &[u8], count: u8, mode: u8) -> Result<Vec<u8>, String> {
    let kind = match (mode, count) {
        (MACRO_MODE_COUNT, 1) => ONCE,
        (MACRO_MODE_COUNT, 2..) => TIMES,
        (MACRO_MODE_HOLD, 1) => HELD,
        (MACRO_MODE_TOGGLE, 1) => TOGGLED,
        _ => return Err("aksi tombol tidak dikenal".into()),
    };
    let [lo, hi] = ((events.len() / 4) as u16).to_le_bytes();
    Ok([&[MAGIC, kind, lo, hi, 1, count, 15, 0], events].concat())
}

/// The macro a button record points to.
fn macro_at<'a>(pool: &'a [u8], r: &Record) -> Option<&'a [u8]> {
    let at = u16::from_le_bytes([r[3], r[4]]) as usize * 4;
    let h = pool.get(at..at + HEAD)?;
    let ok = r[0] == F_MACRO && h[0] == MAGIC && (1..=6).contains(&h[1]);
    pool.get(at..at + HEAD + 4 * u16_at(h, 2) as usize).filter(|_| ok)
}

/// Puts the macros of `table` into a copy of `pool`, one after the other, and points the records at them. `new`: record ->
/// another macro than it has now.
fn lay_out(table: &mut [Record; RECORDS], pool: &[u8], new: &BTreeMap<usize, Vec<u8>>) -> Result<Vec<u8>, String> {
    let mut all = Vec::new();
    for (i, r) in table.iter().enumerate() {
        match new.get(&i) {
            Some(m) => all.push((i, m.clone())),
            None if r[0] == F_MACRO => all.push((i, macro_at(pool, r).ok_or(FOREIGN)?.to_vec())),
            None => {}
        }
    }
    if all.iter().map(|(_, m)| m.len()).sum::<usize>() >= POOL {
        return Err("memori macro penuh".into());
    }
    let mut out = pool.to_vec();
    let mut at = 0;
    for (i, m) in all {
        out[at..at + m.len()].copy_from_slice(&m);
        let [lo, hi] = ((at / 4) as u16).to_le_bytes();
        table[i] = [F_MACRO, 0, 0, lo, hi];
        at += m.len();
    }
    Ok(out)
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct Store {
    /// What each macro slot of the app last put in the mouse.
    slots: Vec<Option<Vec<MacroEvent>>>,
}

impl Store {
    fn events(&self, slot: usize) -> Option<Vec<u8>> {
        event_bytes(self.slots.get(slot)?.as_ref()?).ok()
    }

    /// The window's code of a macro in the mouse; one that is not from here is shown as "Kustom".
    fn code(&self, m: Option<&[u8]>) -> Button {
        let find = || {
            let m = m?;
            let (count, mode) = match (m[1], m[5]) {
                (ONCE, _) => (1, MACRO_MODE_COUNT),
                (TIMES, n @ 2..) => (n, MACRO_MODE_COUNT),
                (HELD, _) => (1, MACRO_MODE_HOLD),
                (TOGGLED, _) => (1, MACRO_MODE_TOGGLE),
                _ => return None,
            };
            let slot = (0..self.slots.len()).find(|&s| m[4] == 1 && self.events(s).is_some_and(|e| e == m[HEAD..]))?;
            Some([0x70, slot as u8, count, mode])
        };
        find().unwrap_or([RAW_BUTTON, F_MACRO, 0, 0])
    }
}

// ---------- what the mouse holds ----------

type Name = [u8; 24];

#[derive(Clone, Debug, PartialEq)]
struct Held {
    /// The name of the profile, only to tell the profiles apart (`Rival700::locate`): never shown or written.
    name: Option<Name>,
    rate: u8,
    active: u8,
    dpi: [[u8; 2]; 2],
    /// Button table and wheel table.
    table: [Record; RECORDS],
    /// None in the next three: not read, or not in a form GG makes; then not offered and never written.
    rumble: Option<[u8; 7]>,
    light: Option<[Vec<u8>; 2]>,
    pool: Option<Vec<u8>>,
}

impl Held {
    /// `want` is in here, whichever level is active. What `want` does not know was not written.
    fn holds(&self, want: &Held) -> bool {
        fn has<T: PartialEq>(now: &Option<T>, want: &Option<T>) -> bool {
            want.is_none() || now == want
        }
        (self.rate, self.dpi, self.table) == (want.rate, want.dpi, want.table)
            && has(&self.rumble, &want.rumble)
            && has(&self.light, &want.light)
            && has(&self.pool, &want.pool)
    }

    /// The same profile content. The active level and macros that no button plays do not count.
    fn like(&self, o: &Held) -> bool {
        let plain = |h: &Held| Held { active: 0, pool: None, ..h.clone() };
        plain(self) == plain(o) && self.macros() == o.macros()
    }

    /// The macro of each record, wherever it lies in the memory.
    fn macros(&self) -> Vec<Option<&[u8]>> {
        let pool = self.pool.as_deref().unwrap_or(&[]);
        self.table.iter().map(|r| macro_at(pool, r)).collect()
    }

    fn has_macro(&self) -> bool {
        self.table.iter().any(|r| r[0] == F_MACRO)
    }

    fn settings(&self) -> Settings {
        let mut dpi = [0; 8];
        dpi[..2].copy_from_slice(&self.dpi.map(dpi_of));
        let side = self.table[SIDE];
        // like GG: key codes count only for keys
        let side = if side[0] == 0x61 { u16::from_le_bytes([side[0], side[1]]) } else { side[0] as u16 };
        let rumble = self.rumble.iter().flatten().map(|&f| f as u16);
        let all = [(SIDE_KEY, side)].into_iter().chain(RUMBLE_KEYS.into_iter().zip(rumble));
        let offered = |k: &str, v: u16| EXTRAS.iter().any(|x| x.key == k && x.accepts(v));
        Settings {
            rate_idx: 5 - self.rate,
            dpi_count: 2,
            active_stage: self.active,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: all.filter(|(k, v)| offered(k, *v)).map(|(k, v)| (k.to_string(), v)).collect(),
        }
    }

    fn buttons(&self, store: &Store) -> [Button; 8] {
        let pool = self.pool.as_deref().unwrap_or(&[]);
        RECORD_OF.map(|i| match &self.table[i] {
            r if r[0] == F_MACRO => store.code(macro_at(pool, r)),
            r => steelseries::decode(r),
        })
    }

    fn light(&self) -> Option<Light> {
        let [a, b] = self.light.as_ref()?.each_ref().map(|z| shown(z));
        Some(Light {
            colors: [a, b].map(|s| s.color.map(hex_color)).to_vec(),
            effect: a.effect.filter(|_| a.effect == b.effect),
            brightness: None,
            speed: a.speed.filter(|_| a.speed == b.speed),
        })
    }
}

fn function_ok(f: u8) -> bool {
    matches!(f, 0..=7 | 0x30..=0x32 | 0x50 | 0x51 | 0x61 | F_MACRO)
}

fn records<const N: usize>(b: &[u8]) -> Option<[Record; N]> {
    let r: [Record; N] = std::array::from_fn(|i| std::array::from_fn(|k| b.get(5 * i + k).copied().unwrap_or(0xFF)));
    r.iter().all(|r| function_ok(r[0])).then_some(r)
}

// answers, without the zero in front
fn parse_dpi(d: &[u8]) -> Option<[u8; 2]> {
    matches!(d, [0..=RES_MAX, 0 | DOUBLE, ..]).then(|| [d[0], d[1]])
}
fn parse_rate(d: &[u8]) -> Option<u8> {
    d.first().copied().filter(|l| (1..=4).contains(l))
}
fn parse_active(d: &[u8]) -> Option<u8> {
    d.first().copied().filter(|l| (1..=2).contains(l))
}
fn parse_name(d: &[u8]) -> Option<Name> {
    d.get(..24)?.try_into().ok()
}
fn parse_buttons(d: &[u8]) -> Option<[Record; WHEEL_AT]> {
    records(d.get(..35)?).filter(|t| t.iter().any(|r| r[0] == 1))
}
fn parse_rumble(d: &[u8]) -> Option<[u8; 7]> {
    let d = d.get(..28)?;
    d.chunks_exact(4).all(|e| matches!(e, [0, 0..=123, 0, 0])).then(|| std::array::from_fn(|i| d[4 * i + 1]))
}
fn parse_zone(d: &[u8]) -> Option<Vec<u8>> {
    d.get(..ZONE).filter(|z| zone_ok(z)).map(<[u8]>::to_vec)
}

// ---------- frames ----------

#[derive(Clone, Copy, Debug, PartialEq)]
enum Via {
    Out,
    Feature,
}

/// The only frames this driver sends, checked right before each write. `saving`: inside `save_to_mouse`, the only place
/// that writes the edit copy or a stored profile.
fn allowed(via: Via, f: &[u8], saving: bool) -> bool {
    let to = |side: u8| side == LIVE || (side == COPY && saving);
    match (via, f) {
        (Via::Out, [READ_SENSOR | READ_FIRMWARE | READ_ACTIVE, 0]) => true,
        (Via::Out, [READ_RATE | READ_WHEEL | READ_RUMBLE | READ_NAME, LIVE | COPY]) => true,
        (Via::Out, [READ_DPI, LIVE | COPY, 1 | 2, SENSOR]) => true,
        (Via::Out, [DPI, side, 1 | 2, 0..=RES_MAX, 0 | DOUBLE, SENSOR]) => to(*side),
        (Via::Out, [SET_ACTIVE, 0, 1 | 2] | [SHOW_LIGHT, 0]) => true,
        (Via::Out, [RATE, side, 1..=4]) => to(*side),
        (Via::Out, [WHEEL, side, r @ ..]) => to(*side) && r.len() == 10 && records::<2>(r).is_some(),
        (Via::Out, [RUMBLE, side, r @ ..]) => to(*side) && r.len() == 28 && parse_rumble(r).is_some(),
        (Via::Out, [TRIGGERS, side, 0xFF, 0xFF]) => to(*side),
        (Via::Out, [LOAD_PROFILE | USE_PROFILE, n]) => *n < PROFILES,
        // the first profile is written from what runs, the others from the edit copy
        (Via::Out, [SAVE, 0]) => saving,
        (Via::Out, [STORE_PROFILE, n]) => saving && (1..PROFILES).contains(n),
        (Via::Feature, [READ_BUTTONS | READ_SCREEN, LIVE | COPY]) => true,
        (Via::Feature, [READ_LIGHT, LIVE | COPY, 0 | 1]) => true,
        (Via::Feature, [READ_MACROS, LIVE | COPY, 0..=9]) => true,
        (Via::Feature, [BUTTONS, side, r @ ..]) => to(*side) && r.len() == 35 && parse_buttons(r).is_some(),
        (Via::Feature, [LIGHT, side, 0 | 1, z @ ..]) => to(*side) && zone_ok(z),
        (Via::Feature, [MACROS, side, 0..=9, d @ ..]) => to(*side) && d.len() == CHUNK,
        (Via::Feature, [SCREEN, side, d @ ..]) => to(*side) && d.len() == SCREEN_LEN,
        _ => false,
    }
}

/// Which macros to read along with the rest: they are 10 of its 20 reports.
#[derive(Clone, Copy, PartialEq)]
enum Pool {
    /// When a button plays one, and the tables are not the ones known already.
    IfChanged,
    /// When a button plays one.
    IfUsed,
    Always,
}

pub struct Rival700 {
    dev: Option<hid::Device>,
    pid: Option<u16>,
    /// Our PIDs plugged in when we connected.
    present: Vec<u16>,
    /// (major, minor), asked once per connection together with the sensor.
    firmware: Option<(u8, u8)>,
    held: Option<Held>,
    /// The stored profile the mouse runs, from 0; None = not found out.
    profile: Option<u8>,
    /// What runs is not in that profile, so it is gone when another one is loaded.
    unsaved: bool,
    store: Option<Store>,
    next_refresh: Instant,
    /// A level the mouse reported while an answer was awaited.
    pressed: Option<u8>,
    /// The State.error this driver set while not connected, cleared again when its ids are gone.
    note: Option<String>,
    /// What the mouse held was saved to `mouse-backup` since it was opened.
    saved: bool,
    /// Set only inside `save_to_mouse`.
    saving: bool,
}

impl Default for Rival700 {
    fn default() -> Self {
        Rival700 {
            dev: None,
            pid: None,
            present: Vec::new(),
            firmware: None,
            held: None,
            profile: None,
            unsaved: false,
            store: None,
            next_refresh: Instant::now(),
            pressed: None,
            note: None,
            saved: false,
            saving: false,
        }
    }
}

/// What the mouse sends by itself, without the zero in front: `AA 55 F0 level` for its DPI button.
fn own_report(d: &[u8]) -> bool {
    d.starts_with(&[0xAA, 0x55])
}

fn pressed(d: &[u8]) -> Option<u8> {
    matches!(d, [0xAA, 0x55, 0xF0, 1 | 2, ..]).then(|| d[3])
}

impl Rival700 {
    fn scan(&self) -> Vec<u16> {
        let plugged = hid::pids_of(VID);
        IDS.iter().map(|i| i.0).filter(|p| plugged.contains(p)).collect()
    }

    fn settle(&self, ms: u64) {
        if !cfg!(test) {
            sleep(Duration::from_millis(ms));
        }
    }

    /// Reads input reports until `take` accepts one or `wait` is over. The mouse's own reports are kept for `pump`.
    fn listen<T>(&mut self, wait: Duration, take: impl Fn(&[u8]) -> Option<T>) -> Result<Option<T>, String> {
        let mut buf = [0u8; 65];
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let n = self.dev.as_mut().ok_or("device belum dibuka")?.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n < 2 {
                return Ok(None);
            }
            let d = &buf[1..n];
            if own_report(d) {
                self.pressed = pressed(d).or(self.pressed);
            } else if let Some(v) = take(d) {
                return Ok(Some(v));
            }
        }
    }

    fn send(&mut self, via: Via, f: &[u8]) -> Result<(), String> {
        if !allowed(via, f, self.saving) {
            return Err(format!("frame {:02X?} tidak ada di whitelist {}", &f[..f.len().min(8)], CAPS.name));
        }
        sleep(GAP);
        // nothing that came before this frame is taken as its answer
        self.listen(Duration::ZERO, |_| None::<()>)?;
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        match via {
            Via::Out => dev.write_report(0, f).map(|_| ()),
            Via::Feature => dev.set_feature(0, f),
        }
    }

    fn ask<T>(&mut self, f: &[u8], parse: impl Fn(&[u8]) -> Option<T>) -> Result<T, String> {
        for attempt in 0..2 {
            self.send(Via::Out, f)?;
            if let Some(v) = self.listen(REPLY_WAIT, &parse)? {
                if attempt > 0 {
                    // two went out: the other answer must not end up as the next one
                    self.listen(REPLY_WAIT, |_| None::<()>)?;
                }
                return Ok(v);
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// The request goes out as the feature report, the answer is the same report.
    fn fetch<T>(&mut self, f: &[u8], parse: impl Fn(&[u8]) -> Option<T>) -> Result<T, String> {
        for _ in 0..2 {
            self.send(Via::Feature, f)?;
            sleep(GAP);
            let r = self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(0)?;
            if let Some(v) = r.get(1..).and_then(&parse) {
                return Ok(v);
            }
        }
        Err("balasan mouse tidak dikenal".into())
    }

    /// Everything Wispmouse shows but the picture, from the running settings or the edit copy (`side`).
    fn read(&mut self, side: u8, pool: Pool) -> Result<Held, String> {
        // first the ones an empty answer cannot pass
        let rate = self.ask(&[READ_RATE, side], parse_rate)?;
        let active = self.ask(&[READ_ACTIVE, 0], parse_active)?;
        let buttons = self.fetch(&[READ_BUTTONS, side], parse_buttons)?;
        let dpi = [self.ask(&[READ_DPI, side, 1, SENSOR], parse_dpi)?, self.ask(&[READ_DPI, side, 2, SENSOR], parse_dpi)?];
        let wheel: [Record; 2] = self.ask(&[READ_WHEEL, side], |d| records(d.get(..10)?))?;
        let mut table = [[0; 5]; RECORDS];
        table[..WHEEL_AT].copy_from_slice(&buttons);
        table[WHEEL_AT..].copy_from_slice(&wheel);
        let rumble = self.ask(&[READ_RUMBLE, side], parse_rumble).ok();
        let light = match (self.fetch(&[READ_LIGHT, side, 0], parse_zone), self.fetch(&[READ_LIGHT, side, 1], parse_zone)) {
            (Ok(logo), Ok(wheel)) => Some([logo, wheel]),
            _ => None,
        };
        let name = self.ask(&[READ_NAME, side], parse_name).ok();
        let mut h = Held { name, rate, active, dpi, table, rumble, light, pool: None };
        let known = self.held.as_ref().filter(|k| pool == Pool::IfChanged && k.table == table).and_then(|k| k.pool.clone());
        h.pool = match known {
            Some(p) => Some(p),
            None if pool == Pool::Always || h.has_macro() => Some(self.read_pool(side)?),
            None => None,
        };
        Ok(h)
    }

    fn read_pool(&mut self, side: u8) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(POOL);
        for i in 0..(POOL / CHUNK) as u8 {
            out.extend(self.fetch(&[READ_MACROS, side, i], |d| d.get(..CHUNK).map(<[u8]>::to_vec))?);
        }
        Ok(out)
    }

    fn read_screen(&mut self, side: u8) -> Result<Vec<u8>, String> {
        self.fetch(&[READ_SCREEN, side], |d| d.get(..SCREEN_LEN).map(<[u8]>::to_vec))
    }

    /// Puts stored profile `n` (from 0) into the edit copy. What the mouse runs does not change.
    fn load(&mut self, n: u8) -> Result<(), String> {
        self.send(Via::Out, &[LOAD_PROFILE, n])?;
        self.settle(20);
        Ok(())
    }

    /// Stored profile `n` holds what the mouse runs (`h`), the picture included.
    fn stored_is(&mut self, n: u8, h: &Held) -> Result<bool, String> {
        self.load(n)?;
        Ok(self.read(COPY, Pool::IfUsed)?.like(h) && self.read_screen(COPY)? == self.read_screen(LIVE)?)
    }

    /// Finds out which stored profile `h`, what the mouse runs, came from. The mouse does not tell, but a profile brings
    /// its name along. Where several have that name, the content decides. An answer that is missing changes nothing.
    fn locate(&mut self, h: &Held) {
        match self.candidates(h) {
            Ok((_, saved)) if saved.len() == 1 => (self.profile, self.unsaved) = (Some(saved[0]), false),
            // several are the same, or none is: then it was changed since it was loaded
            Ok((named, saved)) => {
                let any = if saved.is_empty() { &named } else { &saved };
                self.profile = if let [one] = any[..] { Some(one) } else { self.profile.filter(|p| any.contains(p)) };
                self.unsaved = saved.is_empty();
            }
            Err(_) => self.unsaved = true,
        }
    }

    /// The stored profiles with the name of `h`, and those of them that also hold what it holds.
    fn candidates(&mut self, h: &Held) -> Result<(Vec<u8>, Vec<u8>), String> {
        let name = h.name.ok_or("nama profil tidak terbaca")?;
        let (mut named, mut saved) = (Vec::new(), Vec::new());
        for n in 0..PROFILES {
            self.load(n)?;
            if self.ask(&[READ_NAME, COPY], parse_name)? == name {
                named.push(n);
                if self.stored_is(n, h)? {
                    saved.push(n);
                }
            }
        }
        Ok((named, saved))
    }

    fn identify(&mut self) -> Result<(u8, u8), String> {
        if let Some(v) = self.firmware {
            return Ok(v);
        }
        let sensor = self.ask(&[READ_SENSOR, 0], |d| d.first().copied().filter(|s| !matches!(s, 0 | 0xFF)))?;
        if sensor != SENSOR {
            return Err(format!("sensor mouse ini ({sensor:02X}) belum dikenal Wispmouse"));
        }
        let v = self.ask(&[READ_FIRMWARE, 0], |d| d.get(..2).map(|v| (v[1], v[0])))?;
        self.firmware = Some(v);
        Ok(v)
    }

    /// `held` in State.
    fn show(&mut self, cx: &Ctx, ev: Event) {
        self.store();
        let (Some(h), Some(store)) = (&self.held, &self.store) else { return };
        let (set, buttons, light) = (h.settings(), h.buttons(store), h.light());
        let (profile, unsaved) = (self.profile.map(|p| p + 1), self.unsaved);
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.buttons = Some(buttons);
                s.light = light;
                s.profile = profile;
                s.unsaved = unsaved;
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    /// Reads again and shows what changed; the user did not change it just now, so no popup.
    fn reread(&mut self, cx: &Ctx, pool: Pool) -> Result<Held, String> {
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let h = self.read(LIVE, pool)?;
        if self.held.as_ref() != Some(&h) {
            if !self.held.as_ref().is_some_and(|was| was.like(&h)) {
                self.locate(&h);
            }
            self.held = Some(h.clone());
            self.show(cx, Event::Reread);
        }
        Ok(h)
    }

    /// Sends what differs between `from` (what `side` has) and `to`.
    fn put(&mut self, side: u8, from: &Held, to: &Held) -> Result<(), String> {
        if let (Some(a), Some(b)) = (&from.pool, &to.pool) {
            for (i, (a, b)) in a.chunks(CHUNK).zip(b.chunks(CHUNK)).enumerate().filter(|(_, (a, b))| a != b) {
                debug_assert_eq!(a.len(), CHUNK);
                self.send(Via::Feature, &[&[MACROS, side, i as u8], b].concat())?;
            }
        }
        if from.table[..WHEEL_AT] != to.table[..WHEEL_AT] {
            self.send(Via::Feature, &[&[BUTTONS, side], to.table[..WHEEL_AT].concat().as_slice()].concat())?;
        }
        if from.table[WHEEL_AT..] != to.table[WHEEL_AT..] {
            self.send(Via::Out, &[&[WHEEL, side], to.table[WHEEL_AT..].concat().as_slice()].concat())?;
        }
        if let Some(r) = to.rumble.filter(|_| from.rumble != to.rumble) {
            self.send(Via::Out, &[&[RUMBLE, side], r.map(|f| [0, f, 0, 0]).concat().as_slice()].concat())?;
        }
        if from.rate != to.rate {
            self.send(Via::Out, &[RATE, side, to.rate])?;
        }
        // there is one active level, not one per profile
        let level_moves = side == LIVE && from.active != to.active;
        if level_moves {
            self.send(Via::Out, &[SET_ACTIVE, 0, to.active])?;
        }
        for (i, d) in to.dpi.iter().enumerate() {
            let level = i as u8 + 1;
            // the sensor takes a level's DPI when it is written, so a level just chosen is written too
            if from.dpi[i] != *d || (level_moves && to.active == level) {
                self.send(Via::Out, &[DPI, side, level, d[0], d[1], SENSOR])?;
            }
        }
        if let Some(b) = to.light.as_ref().filter(|b| from.light.as_ref() != Some(b)) {
            for i in (0..2).filter(|&i| from.light.as_ref().is_none_or(|a| a[i] != b[i])) {
                self.send(Via::Feature, &[&[LIGHT, side, i as u8], b[i].as_slice()].concat())?;
            }
            if b.iter().any(|z| z[MODE] == MODE_REACT) {
                self.send(Via::Out, &[TRIGGERS, side, 0xFF, 0xFF])?;
            }
            if side == LIVE {
                self.send(Via::Out, &[SHOW_LIGHT, 0])?;
            }
        }
        Ok(())
    }

    /// Changes the mouse from `held` to `to`: backup, write, read back. When it does not hold `to` then, the old
    /// content goes back.
    fn change(&mut self, cx: &Ctx, to: Held) -> Result<(), String> {
        let old = self.held.clone().ok_or("Belum ada data dari mouse.")?;
        if to == old {
            return Ok(());
        }
        self.backup()?;
        let pool = if to.pool.is_some() { Pool::Always } else { Pool::IfUsed };
        // the DPI button may be pressed at any time
        let done = |n: &Result<Held, String>| n.as_ref().is_ok_and(|n| n.holds(&to) && (to.active == old.active || n.active == to.active));
        let wrote = self.put(LIVE, &old, &to);
        let mut now = self.read(LIVE, pool);
        if wrote.is_ok() && !done(&now) {
            self.settle(300);
            now = self.read(LIVE, pool); // once more before calling it failed
        }
        let ok = wrote.is_ok() && done(&now);
        let mut holds = now.clone().ok();
        if !ok {
            let has = now.as_ref().unwrap_or(&to).clone();
            if self.put(LIVE, &has, &old).is_ok() {
                holds = self.read(LIVE, pool).ok().or(holds);
            }
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        if let Some(h) = holds {
            self.unsaved |= !h.like(&old);
            self.held = Some(h);
            self.show(cx, Event::Changed);
        }
        match (wrote, now) {
            _ if ok => Ok(()),
            (Err(e), _) => Err(format!("tulis setting gagal: {e}")),
            (_, Err(e)) => Err(format!("read-back gagal: {e}")),
            _ => Err("read-back tidak cocok dengan yang ditulis".into()),
        }
    }

    // ---------- files ----------

    fn write_file(path: PathBuf, text: &str) -> Result<(), String> {
        let tmp = path.with_extension("tmp");
        std::fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
    }

    fn store(&mut self) -> &Store {
        self.store.get_or_insert_with(|| {
            let file = CONFIG_DIR.get().and_then(|d| std::fs::read_to_string(d.join(STORE_FILE)).ok());
            file.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        })
    }

    fn set_store(&mut self, new: Store) -> Result<(), String> {
        if *self.store() != new {
            let fail = |e: String| format!("gagal menyimpan catatan macro: {e}");
            let dir = CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?;
            let json = serde_json::to_string(&new).map_err(|e| fail(e.to_string()))?;
            Self::write_file(dir.join(STORE_FILE), &json).map_err(fail)?;
            self.store = Some(new);
        }
        Ok(())
    }

    /// Saves what the mouse runs once per connection and profile, before the first write. Nothing is written to the mouse
    /// when this fails.
    fn backup(&mut self) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let Some(h) = self.held.clone() else { return Err("Belum ada data dari mouse.".into()) };
        let screen = self.read_screen(LIVE).ok();
        Self::back_up(&h, screen.as_deref(), &self.profile.map_or("x".into(), |p| (p + 1).to_string()))?;
        self.saved = true;
        Ok(())
    }

    /// The same content is not saved twice.
    fn back_up(h: &Held, screen: Option<&[u8]>, profile: &str) -> Result<(), String> {
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let mut blocks = serde_json::Map::new();
        let mut add = |k: &str, b: &[u8]| blocks.insert(k.into(), hex(b).into());
        add("dpi", &h.dpi.concat());
        add("rate", &[h.rate]);
        add("buttons", &h.table[..WHEEL_AT].concat());
        add("wheel", &h.table[WHEEL_AT..].concat());
        if let Some(r) = &h.rumble {
            add("rumble", r);
        }
        if let Some([logo, wheel]) = &h.light {
            add("light_logo", logo);
            add("light_wheel", wheel);
        }
        if let Some(p) = &h.pool {
            add("macros", p);
        }
        if let Some(d) = screen {
            add("screen", d);
        }
        let blocks = serde_json::Value::Object(blocks);
        let dir = CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let name = format!("{}-profil{profile}-setting-", CAPS.id);
        let same = |p: PathBuf| {
            let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            old.is_some_and(|o| o["blocks"] == blocks)
        };
        let had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        if !had.filter(|e| e.file_name().to_string_lossy().starts_with(&name)).any(|e| same(e.path())) {
            let now = crate::history::now();
            let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
            let file = serde_json::json!({ "mouse": CAPS.id, "profile": profile, "time": now, "blocks": blocks });
            Self::write_file(path, &file.to_string()).map_err(fail)?;
        }
        Ok(())
    }
}

impl Driver for Rival700 {
    fn caps(&self) -> &'static Caps {
        &CAPS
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
        let mut failed = None;
        for (pid, name) in IDS.into_iter().filter(|i| present.contains(&i.0)) {
            let Some(path) = hid::find_collection(VID, pid, None, USAGE_PAGE, Some(USAGE)) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    failed = Some(e);
                    continue;
                }
            }
            (self.pid, self.present, self.note) = (Some(pid), present, None);
            (self.firmware, self.held, self.pressed, self.saved) = (None, None, None, false);
            (self.profile, self.unsaved) = (None, false);
            self.next_refresh = Instant::now() + REFRESH_EVERY;
            let name = format!("SteelSeries {name}");
            cx.update(|s| {
                s.limits = None;
                s.battery_none = true;
                s.connected = true;
                s.responding = false;
                s.cable = true;
                s.mode = Some("Kabel USB".into());
                s.error = None;
                s.firmware = Some(Firmware { name: name.clone(), receiver: String::new(), mouse: String::new(), model: name, max_dpi: DPI_MAX });
            });
            return Connect::Ok;
        }
        if let Some(e) = failed {
            cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
            return Connect::Failed;
        }
        let why = steelseries::no_config_note(CAPS.name, &present);
        self.note = Some(why.clone());
        cx.update(|s| s.error = Some(why));
        Connect::Absent
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.pid = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        match self.identify().and_then(|v| Ok((v, self.read(LIVE, Pool::IfUsed)?))) {
            Ok(((major, minor), h)) => {
                if !self.held.as_ref().is_some_and(|was| was.like(&h)) {
                    self.locate(&h);
                }
                self.held = Some(h);
                Ctx::quietly(|| {
                    cx.update(|s| {
                        if let Some(f) = &mut s.firmware {
                            f.mouse = format!("{major}.{minor}");
                        }
                    })
                });
                self.show(cx, Event::Changed);
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    /// There is no battery; its tick is where the timed re-read runs.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.is_open() && self.held.is_some() && Instant::now() >= self.next_refresh {
            let _ = self.reread(cx, Pool::IfChanged);
        }
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let before = self.profile;
        let h = self.reread(cx, Pool::IfChanged).map_err(|_| "Mouse tidak menjawab; tidak ada yang ditulis")?;
        // another one chosen in the mouse's menu: the change was made for the profile before
        if before.is_some() && self.profile != before {
            return Err(super::OTHER_PROFILE.into());
        }
        Ok(Some(h.settings()))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        let mut level = self.pressed.take();
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    let d = &buf[1..n.max(1)];
                    level = pressed(d).or(level);
                    if own_report(d) {
                        self.next_refresh = Instant::now(); // its menu may have loaded another profile
                    }
                }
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
        if let (Some(l), Some(h)) = (level, self.held.as_mut().filter(|h| level != Some(h.active))) {
            h.active = l;
            self.show(cx, Event::DpiButton(l));
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let old = self.reread(cx, Pool::IfChanged).map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = old.settings();
        // a level set elsewhere to something this app does not offer stays, and does not block the rest
        let (mut a, mut b) = (new.clone(), cur.clone());
        for i in (0..2).filter(|&i| new.dpi[i] == cur.dpi[i]) {
            (a.dpi[i], b.dpi[i]) = (CAPS.dpi_min, CAPS.dpi_min);
        }
        check_settings(&CAPS, DPI_MAX, &a, &b)?;
        let mut to = old;
        to.rate = 5 - new.rate_idx;
        to.active = new.active_stage;
        for i in (0..2).filter(|&i| new.dpi[i] != cur.dpi[i]) {
            to.dpi[i] = dpi_bytes(new.dpi[i]).ok_or_else(|| format!("DPI {} tidak didukung mouse ini", new.dpi[i]))?;
        }
        for (k, &v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(v)) {
            match (RUMBLE_KEYS.iter().position(|r| r == k), &mut to.rumble) {
                (Some(i), Some(r)) => r[i] = v as u8,
                (Some(_), None) => return Err("Isi setting ini di mouse tidak dikenal, jadi tidak diubah.".into()),
                (None, _) => to.table[SIDE] = [v as u8, (v >> 8) as u8, 0, 0, 0],
            }
        }
        self.change(cx, to)
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let said = cx.state().buttons;
        let old = self.reread(cx, Pool::IfUsed).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let store = self.store().clone();
        let cur = old.buttons(&store);
        if said != Some(cur) {
            return Err(STALE.into()); // the window (and `new`) started from something else
        }
        let mut to = old;
        let mut macros = BTreeMap::new();
        for slot in (0..8).filter(|&s| new[s] != cur[s]) {
            if slot == 0 {
                return Err("tombol kiri tidak boleh diubah".into());
            }
            let i = RECORD_OF[slot];
            if let [0x70, s, count, mode] = new[slot] {
                let events = store.events(s as usize).ok_or("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.")?;
                if i >= WHEEL_AT && mode == MACRO_MODE_HOLD {
                    return Err("macro selama ditahan tidak bisa dipasang di scroll".into());
                }
                macros.insert(i, macro_bytes(&events, count, mode)?);
            } else {
                to.table[i] = steelseries::encode(&new[slot])?;
            }
        }
        if !macros.is_empty() {
            let pool = match to.pool.take() {
                Some(p) => p,
                None => self.read_pool(LIVE).map_err(|e| format!("baca macro gagal: {e}"))?,
            };
            if let Some(h) = &mut self.held {
                h.pool = Some(pool.clone());
            }
            to.pool = Some(lay_out(&mut to.table, &pool, &macros)?);
        }
        self.change(cx, to)
    }

    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        let old = self.reread(cx, Pool::IfUsed).map_err(|e| format!("baca macro gagal: {e}"))?;
        let store = self.store().clone();
        let mut new = store.clone();
        let mut macros = BTreeMap::new();
        for (s, m) in slots.iter().enumerate().filter_map(|(s, m)| Some((s, m.as_ref()?))) {
            if s >= MACRO_SLOTS as usize {
                return Err(format!("maksimal {MACRO_SLOTS} macro"));
            }
            let events = event_bytes(&m.events)?;
            new.slots.resize(new.slots.len().max(s + 1), None);
            new.slots[s] = Some(m.events.clone());
            if store.events(s).as_ref() == Some(&events) {
                continue;
            }
            // the buttons that play this slot get the new macro, in the way they play it now
            for (i, r) in old.table.iter().enumerate().filter(|(_, r)| r[0] == F_MACRO) {
                if let [0x70, slot, count, mode] = store.code(macro_at(old.pool.as_deref().unwrap_or(&[]), r)) {
                    if slot as usize == s {
                        if keep.contains(&slot) {
                            return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", s + 1));
                        }
                        macros.insert(i, macro_bytes(&events, count, mode)?);
                    }
                }
            }
        }
        let mut to = old;
        if let (Some(pool), false) = (to.pool.take(), macros.is_empty()) {
            to.pool = Some(lay_out(&mut to.table, &pool, &macros)?);
        } else {
            return self.set_store(new);
        }
        // first the note: without it the macros in the mouse would no longer be known as ours
        self.set_store(new)?;
        let r = self.change(cx, to);
        if r.is_err() {
            self.set_store(store)?;
            self.show(cx, Event::Changed);
        }
        r
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let mut to = self.reread(cx, Pool::IfChanged).map_err(|e| format!("baca lampu gagal: {e}"))?;
        let cur = to.light();
        let (Some(zones), Some(cur)) = (&mut to.light, cur) else { return Err("Lampu mouse ini belum terbaca.".into()) };
        for (i, z) in zones.iter_mut().enumerate() {
            let was = shown(z);
            let color = new.colors.get(i).and_then(|c| c.as_deref()).map(color_of).transpose()?;
            let want = Shown {
                effect: new.effect.filter(|_| new.effect != cur.effect).or(was.effect),
                color: color.or(was.color),
                speed: new.speed.filter(|_| new.speed != cur.speed).or(was.speed),
            };
            if want != was {
                *z = zone(z, i as u8, want)?;
            }
        }
        self.change(cx, to)
    }

    /// Onboard profile `n` (from 1). What was changed since the last save stays behind (`State.unsaved`; the window asks).
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=PROFILES).contains(&n) {
            return Err("Profil tidak ada di mouse ini.".into());
        }
        if !self.is_open() {
            return Err("Mouse tidak terhubung.".into());
        }
        let to = n - 1;
        self.reread(cx, Pool::IfUsed).map_err(|e| format!("ganti profil gagal: {e}"))?;
        if self.unsaved {
            self.backup()?;
        }
        let want = self.load(to).and_then(|_| self.read(COPY, Pool::IfUsed)).map_err(|e| format!("ganti profil gagal: {e}"))?;
        let mut why = "mouse tetap di profil yang lama".to_string();
        for _ in 0..2 {
            let now = self.send(Via::Out, &[USE_PROFILE, to]).and_then(|_| {
                self.settle(USE_MS);
                self.read(LIVE, Pool::IfUsed)
            });
            match now {
                Ok(h) if h.like(&want) => {
                    self.held = Some(h);
                    // the next write starts from another content, so it gets its own backup
                    (self.profile, self.unsaved, self.saved) = (Some(to), false, false);
                    self.show(cx, Event::Changed);
                    return Ok(());
                }
                Ok(_) => {}
                Err(e) => why = e,
            }
        }
        let _ = self.reread(cx, Pool::IfUsed);
        Err(format!("ganti profil gagal: {why}"))
    }

    fn screen(&mut self, _cx: &Ctx) -> Result<Vec<u8>, String> {
        if !self.is_open() {
            return Err("Mouse tidak terhubung.".into());
        }
        self.read_screen(LIVE).map_err(|e| format!("baca gambar layar gagal: {e}"))
    }

    fn set_screen(&mut self, cx: &Ctx, new: &[u8]) -> Result<(), String> {
        if new.len() != SCREEN_LEN {
            return Err("Ukuran gambar tidak cocok dengan layar mouse.".into());
        }
        let old = self.screen(cx)?;
        if old == new {
            return Ok(());
        }
        self.backup()?;
        let wrote = self.send(Via::Feature, &[&[SCREEN, LIVE], new].concat()).and_then(|_| self.read_screen(LIVE));
        let why = match wrote {
            Ok(now) if now == new => {
                self.unsaved = true;
                self.show(cx, Event::Reread);
                return Ok(());
            }
            Ok(_) => "read-back tidak cocok dengan yang ditulis".into(),
            Err(e) => e,
        };
        let _ = self.send(Via::Feature, &[&[SCREEN, LIVE], old.as_slice()].concat());
        Err(format!("gambar layar gagal ditulis: {why}"))
    }

    /// "Simpan permanen di mouse" (beta): what the mouse runs goes into its profile, or into the first one when that is not
    /// known (GG's `save_to_flash` knows only the first). The mouse is read again first; when it holds anything other than
    /// what the window shows, nothing is saved.
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        if !self.is_open() {
            return Err("Mouse tidak terhubung.".into());
        }
        let said = cx.state();
        let h = self.reread(cx, Pool::IfUsed).map_err(|e| format!("baca mouse gagal, tidak ada yang disimpan: {e}"))?;
        let store = self.store().clone();
        let profile = self.profile.map(|p| p + 1);
        if said.settings != Some(h.settings()) || said.buttons != Some(h.buttons(&store)) || said.light != h.light() || said.profile != profile {
            return Err("Isi mouse beda dengan yang tampil, jadi belum disimpan. Cek lagi lalu simpan.".into());
        }
        self.saved = false; // a copy of exactly what is saved, even if one was made earlier
        self.backup()?;
        let to = self.profile.unwrap_or(0);
        self.saving = true;
        let r = self.save(to, &h);
        self.saving = false;
        r?;
        (self.profile, self.unsaved) = (Some(to), false);
        self.show(cx, Event::Reread);
        Ok(())
    }
}

impl Rival700 {
    /// Writes `h`, what the mouse runs, into stored profile `to`. That has no answer, so the profile is read back.
    fn save(&mut self, to: u8, h: &Held) -> Result<(), String> {
        let safe = |e: String| format!("simpan permanen gagal, tidak ada yang disimpan: {e}");
        let pool = if h.pool.is_some() { Pool::Always } else { Pool::IfUsed };
        self.load(to).map_err(safe)?;
        let old = self.read(COPY, pool).map_err(safe)?;
        let old_screen = self.read_screen(COPY).map_err(safe)?;
        Self::back_up(&old, Some(&old_screen), &(to + 1).to_string())?;
        if to == 0 {
            self.send(Via::Out, &[SAVE, 0]).map_err(safe)?;
        } else {
            // the edit copy holds that profile: its name stays, the rest becomes what the mouse runs
            self.fill_copy(&old, &old_screen, h).map_err(safe)?;
            self.send(Via::Out, &[STORE_PROFILE, to]).map_err(safe)?;
        }
        let mut why = "isi yang tersimpan beda".to_string();
        for _ in 0..2 {
            self.settle(SAVE_MS);
            match self.stored_is(to, h) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(e) => why = e,
            }
        }
        Err(format!("simpan permanen gagal: {why}"))
    }

    fn fill_copy(&mut self, old: &Held, old_screen: &[u8], h: &Held) -> Result<(), String> {
        self.put(COPY, old, h)?;
        let screen = self.read_screen(LIVE)?;
        if screen != old_screen {
            self.send(Via::Feature, &[&[SCREEN, COPY], screen.as_slice()].concat())?;
        }
        if self.read(COPY, Pool::IfUsed)?.like(h) && self.read_screen(COPY)? == screen { Ok(()) } else { Err("isi yang disiapkan beda".into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{Bench, Cmd, State};
    use crate::protocol::DEFAULT_BUTTONS;
    use crate::replay::{self, Replay};
    use std::sync::{Arc, Mutex};

    /// A profile in the memory of the mouse.
    #[derive(Clone, PartialEq, Debug)]
    struct Set {
        name: Name,
        rate: u8,
        dpi: [[u8; 2]; 2],
        buttons: Vec<u8>,
        wheel: Vec<u8>,
        rumble: Vec<u8>,
        light: [Vec<u8>; 2],
        pool: Vec<u8>,
        screen: Vec<u8>,
    }

    fn named(s: &str) -> Name {
        std::array::from_fn(|i| s.as_bytes().get(i).copied().unwrap_or(0))
    }

    /// The mouse on the other end of the cable, as its firmware handles the frames.
    struct Sim {
        live: Set,
        copy: Set,
        flash: [Set; PROFILES as usize],
        active: u8,
        sensor: u8,
        /// The answer buffer: what an answer does not fill is left from the one before.
        out: Vec<u8>,
        /// Commands it takes without doing anything.
        deaf: Vec<u8>,
        /// The same for the edit copy.
        copy_deaf: Vec<u8>,
        /// Answers with this byte only.
        blank: Option<u8>,
        /// Every frame, without the zeros at its end.
        got: Vec<Vec<u8>>,
    }

    fn gradient() -> Vec<u8> {
        let e = effect(&[([255, 0, 0], 400), ([0, 0, 255], 600)], &[0; EFFECT]);
        [&[255, 0, 0, 0, 0, 0, 0, 0, 0, MODE_EFFECT], e.as_slice()].concat()
    }

    impl Sim {
        fn new() -> Sim {
            let mut wheel_light = vec![0u8; ZONE];
            wheel_light[..10].copy_from_slice(&[0, 0, 255, 0, 0, 0, 0, 0, 1, MODE_STEADY]);
            let mut pool = vec![0xFFu8; POOL];
            pool[..16].fill(0);
            let set = Set {
                name: named("Config 1"),
                rate: 1,
                dpi: [[7, 0], [15, 0]],
                buttons: [1, 2, 3, 4, 5, 6, 0x30].iter().flat_map(|&f| [f, 0, 0, 0, 0]).collect(),
                wheel: vec![0x31, 0, 0, 0, 0, 0x32, 0, 0, 0, 0],
                rumble: vec![0; 28],
                light: [gradient(), wheel_light],
                pool,
                screen: (0..SCREEN_LEN).map(|i| i as u8).collect(),
            };
            // the others differ in the first DPI too: 1000, 1200, ..
            let flash = std::array::from_fn(|i| Set { name: named(&format!("Config {}", i + 1)), dpi: [[7 + 2 * i as u8, 0], [15, 0]], ..set.clone() });
            Sim { live: set.clone(), copy: set, flash, active: 1, sensor: SENSOR, out: vec![0xEE; 578], deaf: vec![], copy_deaf: vec![], blank: None, got: vec![] }
        }

        /// None = no answer (a write).
        fn take(&mut self, f: &[u8]) -> Option<Vec<u8>> {
            self.got.push(f[..f.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1).max(2)].to_vec());
            let deaf = self.deaf.contains(&f[0]) || (f[1] == COPY && self.copy_deaf.contains(&f[0]));
            let mut skip = Set { ..self.live.clone() };
            let set = if deaf { &mut skip } else if f[1] == 0 { &mut self.live } else { &mut self.copy };
            let n = f.get(2).copied().unwrap_or(0) as usize;
            let answer = match f[0] {
                READ_SENSOR => vec![self.sensor],
                READ_FIRMWARE => vec![114, 0],
                READ_ACTIVE => vec![self.active],
                READ_RATE => vec![set.rate],
                READ_DPI => set.dpi[n - 1].to_vec(),
                READ_WHEEL => set.wheel.clone(),
                READ_RUMBLE => set.rumble.clone(),
                READ_BUTTONS => set.buttons.clone(),
                READ_LIGHT => set.light[n].clone(),
                READ_MACROS => set.pool[CHUNK * n..][..CHUNK].to_vec(),
                READ_NAME => set.name.to_vec(),
                READ_SCREEN => set.screen.clone(),
                cmd => {
                    match cmd {
                        RATE => set.rate = f[2],
                        DPI => set.dpi[n - 1] = [f[3], f[4]],
                        WHEEL => set.wheel = f[2..12].to_vec(),
                        RUMBLE => set.rumble = f[2..30].to_vec(),
                        BUTTONS => set.buttons = f[2..37].to_vec(),
                        LIGHT => set.light[n] = f[3..3 + ZONE].to_vec(),
                        MACROS => set.pool[CHUNK * n..][..CHUNK].copy_from_slice(&f[3..3 + CHUNK]),
                        SET_ACTIVE if !deaf => self.active = f[2],
                        SCREEN => set.screen = f[2..2 + SCREEN_LEN].to_vec(),
                        SAVE if !deaf => self.flash[0] = self.live.clone(),
                        LOAD_PROFILE if !deaf => self.copy = self.flash[f[1] as usize].clone(),
                        USE_PROFILE if !deaf => self.live = self.flash[f[1] as usize].clone(),
                        STORE_PROFILE if !deaf => self.flash[f[1] as usize] = self.copy.clone(),
                        SHOW_LIGHT | TRIGGERS => {}
                        _ if deaf => {}
                        c => panic!("{c:02X} is no command of this driver"),
                    }
                    return None;
                }
            };
            match self.blank {
                Some(b) => self.out.fill(b),
                None => self.out[..answer.len()].copy_from_slice(&answer),
            }
            Some(self.out.clone())
        }
    }

    type Mouse = Arc<Mutex<Sim>>;

    fn plug(pid: u16, sim: Sim) -> (Replay, Mouse) {
        let m = Arc::new(Mutex::new(sim));
        let sim = m.clone();
        let cols = [replay::col(USAGE_PAGE, USAGE, 33, 33, 579), replay::col(1, 2, 9, 0, 0)];
        let r = replay::made(VID, pid, &cols, move |k, f| {
            assert_eq!((k, f[0]), (0, 0));
            assert!(matches!(f.len(), 33 | 579));
            let answer = sim.lock().unwrap().take(&f[1..]);
            // an answer is the same kind of report as its request
            answer.into_iter().map(|a| [&[0], &a[..f.len() - 1]].concat()).collect()
        });
        (r, m)
    }

    fn start(sim: Sim) -> (Replay, Mouse, Bench) {
        let (r, m) = plug(0x1730, sim);
        let mut b = Bench::new();
        assert!(b.connect(), "{:?}", b.state());
        m.lock().unwrap().got.clear();
        (r, m, b)
    }

    /// What was written since the last call, without the reads. `LOAD_PROFILE` is one: it only fills the edit copy.
    fn writes(m: &Mouse) -> Vec<Vec<u8>> {
        let reads = [LOAD_PROFILE, READ_NAME, READ_SCREEN, READ_SENSOR, READ_FIRMWARE, READ_ACTIVE, READ_RATE, READ_DPI, READ_WHEEL, READ_RUMBLE, READ_BUTTONS, READ_LIGHT, READ_MACROS];
        std::mem::take(&mut m.lock().unwrap().got).into_iter().filter(|f| !reads.contains(&f[0])).collect()
    }

    fn set(b: &mut Bench, f: impl FnOnce(&mut Settings)) -> Result<State, String> {
        let mut s = b.state().settings.unwrap();
        f(&mut s);
        b.command(|r| Cmd::ApplySettings(s, None, r))
    }

    fn bind(b: &mut Bench, slot: usize, to: Button) -> Result<State, String> {
        let mut all = b.state().buttons.unwrap();
        all[slot] = to;
        b.command(|r| Cmd::ApplyButtons(all, None, r))
    }

    fn light(b: &mut Bench, f: impl FnOnce(&mut Light)) -> Result<State, String> {
        let mut l = b.state().light.unwrap();
        f(&mut l);
        b.command(|r| Cmd::ApplyLight(l, None, r))
    }

    fn upload(b: &mut Bench, slot: usize, code: u8, keep: &[u8]) -> Result<State, String> {
        let mut all = vec![None; slot + 1];
        all[slot] = Some(Macro { name: "uji".into(), events: typed(code) });
        b.command(|r| Cmd::UploadMacro(all, keep.to_vec(), r))
    }

    fn typed(code: u8) -> Vec<MacroEvent> {
        [(true, 20), (false, 0)].map(|(down, delay)| MacroEvent { kind: MacroKind::Key, code, down, delay }).to_vec()
    }

    #[test]
    fn answers_through_windows() {
        for (pid, name) in IDS {
            let (_r, m) = plug(pid, Sim::new());
            let (was, now) = replay::whole_app(|s| (s.dpi[0], s.rate_idx) = (1600, 3));
            let s = was.settings.unwrap();
            assert_eq!((s.dpi[..2].to_vec(), s.dpi_count, s.active_stage, s.rate_idx), (vec![800, 1600], 2, 1, 4));
            assert!(was.battery_none && was.cable && was.battery.is_none());
            let f = was.firmware.unwrap();
            assert_eq!((f.mouse.as_str(), f.model), ("0.114", format!("SteelSeries {name}")));
            assert_eq!(was.buttons, Some(DEFAULT_BUTTONS));
            let s = now.settings.unwrap();
            assert_eq!((s.dpi[0], s.rate_idx), (1600, 3));
            assert_eq!(writes(&m), [vec![RATE, 0, 2], vec![DPI, 0, 1, 15, 0, SENSOR]]);
        }
    }

    #[test]
    fn connecting_only_reads() {
        let (_r, m) = plug(0x1730, Sim::new());
        let mut b = Bench::new();
        assert!(b.connect());
        b.wait(90);
        assert!(!m.lock().unwrap().got.is_empty());
        assert_eq!(writes(&m), Vec::<Vec<u8>>::new());
    }

    /// An empty answer is not taken for settings.
    #[test]
    fn empty_answers_are_refused() {
        for blank in [0, 0xFF] {
            let (_r, m) = plug(0x1730, Sim { blank: Some(blank), ..Sim::new() });
            let mut b = Bench::new();
            b.connect();
            let st = b.state();
            assert!(st.connected && !st.responding && st.error.is_some() && st.settings.is_none(), "{st:?}");
            // it answers again: no restart needed
            m.lock().unwrap().blank = None;
            let st = b.command(Cmd::Refresh).unwrap();
            assert!(st.responding && st.error.is_none() && st.settings.is_some());
        }
        // another sensor counts its DPI in another way
        let (_r, _m) = plug(0x1730, Sim { sensor: 0x33, ..Sim::new() });
        let mut b = Bench::new();
        b.connect();
        assert!(b.state().error.unwrap().contains("33"));
    }

    #[test]
    fn dpi_values_are_those_of_gg() {
        for (dpi, b) in [(100, [0, 0]), (800, [7, 0]), (12000, [119, 0]), (12200, [60, DOUBLE]), (16000, [79, DOUBLE])] {
            assert_eq!(dpi_bytes(dpi), Some(b));
            assert_eq!(dpi_of(b), dpi);
        }
        let cur = Held { name: None, rate: 1, active: 1, dpi: [[7, 0]; 2], table: [[0; 5]; RECORDS], rumble: None, light: None, pool: None }.settings();
        for v in 0..=DPI_MAX + 200 {
            let mut n = cur.clone();
            n.dpi[0] = v;
            let ok = check_settings(&CAPS, DPI_MAX, &n, &cur).is_ok();
            let wire = dpi_bytes(v).is_some_and(|b| allowed(Via::Out, &[DPI, 0, 1, b[0], b[1], SENSOR], false));
            assert_eq!(ok, wire, "{v}");
        }
    }

    #[test]
    fn a_chosen_level_gets_its_dpi() {
        let (_r, m, mut b) = start(Sim::new());
        let st = set(&mut b, |s| s.active_stage = 2).unwrap();
        assert_eq!(st.settings.unwrap().active_stage, 2);
        assert_eq!(writes(&m), [vec![SET_ACTIVE, 0, 2], vec![DPI, 0, 2, 15, 0, SENSOR]]);
    }

    #[test]
    fn vibration_and_the_third_side_button() {
        let (_r, m, mut b) = start(Sim::new());
        let s = b.state().settings.unwrap();
        assert_eq!((s.extras[SIDE_KEY], s.extras["rumble1"], s.extras.len()), (6, 0, 8));
        set(&mut b, |s| {
            s.extras.insert("rumble1".into(), 1);
            s.extras.insert("rumble7".into(), 47);
            s.extras.insert(SIDE_KEY.into(), 0xCD61);
        })
        .unwrap();
        let w = writes(&m);
        assert_eq!(w[0], [&[BUTTONS, 0], &[1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 4, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0x61, 0xCD, 0, 0, 0, 0x30][..]].concat());
        assert_eq!(w[1], [&[RUMBLE, 0, 0, 1], &[0; 23][..], &[47]].concat());
        assert_eq!(w.len(), 2);
        assert_eq!(b.state().settings.unwrap().extras[SIDE_KEY], 0xCD61);
        assert!(set(&mut b, |s| _ = s.extras.insert("rumble1".into(), 2)).is_err());
    }

    /// A function the window has no name for: not offered, and it stays.
    #[test]
    fn an_unknown_side_button_stays() {
        let mut sim = Sim::new();
        sim.live.buttons[25..30].copy_from_slice(&[0x51, 4, 0, 0, 0]);
        let (_r, m, mut b) = start(sim);
        assert!(!b.state().settings.unwrap().extras.contains_key(SIDE_KEY));
        bind(&mut b, 3, DEFAULT_BUTTONS[4]).unwrap();
        assert_eq!(m.lock().unwrap().live.buttons[25..30], [0x51, 4, 0, 0, 0]);
    }

    #[test]
    fn buttons_and_wheel() {
        let (_r, m, mut b) = start(Sim::new());
        assert!(bind(&mut b, 0, DEFAULT_BUTTONS[1]).is_err());
        assert_eq!(writes(&m), Vec::<Vec<u8>>::new());
        // the back button does what forward does, wheel up what wheel down does
        let st = bind(&mut b, 3, DEFAULT_BUTTONS[4]).unwrap();
        assert_eq!(st.buttons.unwrap()[3], DEFAULT_BUTTONS[4]);
        bind(&mut b, 6, DEFAULT_BUTTONS[7]).unwrap();
        let w = writes(&m);
        assert_eq!(w[0], [&[BUTTONS, 0], &[1, 0, 0, 0, 0, 2, 0, 0, 0, 0, 3, 0, 0, 0, 0, 5, 0, 0, 0, 0, 5, 0, 0, 0, 0, 6, 0, 0, 0, 0, 0x30][..]].concat());
        assert_eq!(w[1], [WHEEL, 0, 0x32, 0, 0, 0, 0, 0x32]);
        assert_eq!(w.len(), 2);
    }

    #[test]
    fn a_write_that_did_not_arrive_is_taken_back() {
        let (_r, m, mut b) = start(Sim { deaf: vec![RATE], ..Sim::new() });
        let e = set(&mut b, |s| (s.dpi[0], s.rate_idx) = (400, 1)).unwrap_err();
        assert!(e.contains("read-back"), "{e}");
        let st = b.state();
        assert_eq!((st.settings.unwrap().dpi[0], m.lock().unwrap().live.dpi[0]), (800, [7, 0]));
        assert!(st.responding, "{:?}", st.error);
    }

    /// GG `get-scaled-uint8`: 16 * difference / ticks, cut off, in two's complement.
    #[test]
    fn effects_are_those_of_gg() {
        let e = effect(&[([255, 0, 0], 100), ([0, 0, 0], 100)], &[0; EFFECT]);
        assert_eq!(e[..16], [0xD8, 0, 0, 0, 100, 0, 1, 0, 40, 0, 0, 0, 100, 0, 0, 0]);
        assert!(e[16..128].iter().all(|&b| b == 0));
        assert_eq!(e[128..136], [0xF0, 0x0F, 0, 0, 0, 0, 0xFF, 0]);
        assert_eq!(e[146..151], [2, 0, 200, 0, 0]);
        let list = stops(&e).unwrap();
        assert!(breathes(&list) && round(&list) == 200);
        for t in TICKS {
            assert!(breathes(&stops(&effect(&[([255, 9, 90], t / 2), ([0; 3], t / 2)], &e)).unwrap()), "{t}");
            let r = stops(&effect(&rainbow(t), &e)).unwrap();
            assert!(ours(&r) && !breathes(&r), "{t}: {r:?}");
            assert_eq!(TICKS[nearest(&TICKS, round(&r)) as usize - 1], t);
            assert!(r.iter().all(|s| s.1 as u32 >= MIN_TICKS));
        }
        assert!(stops(&[0; EFFECT]).is_none() && stops(&[0xFF; EFFECT]).is_none());
    }

    #[test]
    fn light_effects() {
        let (_r, m, mut b) = start(Sim::new());
        let l = b.state().light.unwrap();
        assert_eq!((l.effect, l.colors), (None, vec![Some("#ff0000".into()), Some("#0000ff".into())])); // a gradient and a steady one
        let old = m.lock().unwrap().live.light.clone();

        // steady: only the element changes, the gradient stays in the mouse
        let l = light(&mut b, |l| (l.effect, l.colors[0]) = (Some(FX_STATIC), Some("#102030".into()))).unwrap().light.unwrap();
        assert_eq!((l.effect, l.colors[0].as_deref()), (Some(FX_STATIC), Some("#102030")));
        let w = writes(&m);
        assert_eq!(w[0][..13], [LIGHT, 0, 0, 0x10, 0x20, 0x30, 0, 0, 0, 0, 0, 0, MODE_STEADY]);
        assert_eq!((w[1].clone(), w.len()), (vec![SHOW_LIGHT, 0], 2)); // the wheel was steady already
        assert_eq!(m.lock().unwrap().live.light[0][ELEMENT..], old[0][ELEMENT..]);

        // off and on again keeps the colour
        light(&mut b, |l| l.effect = Some(FX_OFF)).unwrap();
        assert_eq!(m.lock().unwrap().live.light[1][..10], [0, 0, 0, 0, 0, 255, 0, 0, 1, MODE_STEADY]);
        let l = light(&mut b, |l| l.effect = Some(FX_STATIC)).unwrap().light.unwrap();
        assert_eq!(l.colors, [Some("#102030".into()), Some("#0000ff".into())]);

        // the gradient of GG comes back on the logo, the wheel gets the rainbow
        writes(&m);
        let l = light(&mut b, |l| l.effect = Some(FX_SHIFT)).unwrap().light.unwrap();
        assert_eq!(l.effect, Some(FX_SHIFT));
        assert_eq!(m.lock().unwrap().live.light[0][ELEMENT..], old[0][ELEMENT..]);
        assert!(ours(&stops(&m.lock().unwrap().live.light[1][ELEMENT..]).unwrap()));

        let l = light(&mut b, |l| (l.effect, l.speed) = (Some(FX_BREATHE), Some(10))).unwrap().light.unwrap();
        assert_eq!((l.effect, l.speed, l.colors[0].as_deref()), (Some(FX_BREATHE), Some(10), Some("#102030")));
        writes(&m);
        let l = light(&mut b, |l| (l.effect, l.speed) = (Some(FX_REACT), Some(9))).unwrap().light.unwrap();
        assert_eq!((l.effect, l.speed), (Some(FX_REACT), Some(9)));
        let w = writes(&m);
        assert_eq!(w[0][..13], [LIGHT, 0, 0, 0, 0, 0, 0x10, 0x20, 0x30, 200, 0, 0, MODE_REACT]);
        assert_eq!(w[2..], [vec![TRIGGERS, 0, 0xFF, 0xFF], vec![SHOW_LIGHT, 0]]);

        // every effect in every speed reads back as what was picked
        for fx in [FX_BREATHE, FX_SHIFT, FX_REACT] {
            for speed in 1..=10 {
                let l = light(&mut b, |l| (l.effect, l.speed) = (Some(fx), Some(speed))).unwrap().light.unwrap();
                assert_eq!((l.effect, l.speed), (Some(fx), Some(speed)));
            }
        }
        assert!(light(&mut b, |l| l.colors[0] = Some("merah".into())).is_err());
    }

    #[test]
    fn macro_bytes_are_those_of_gg() {
        let e = event_bytes(&typed(4)).unwrap();
        assert_eq!(e, [2, 4, 1, 1, 4, 0, 20, 0, 2, 4, 1, 0]);
        assert_eq!(macro_bytes(&e, 1, MACRO_MODE_COUNT).unwrap()[..HEAD], [MAGIC, ONCE, 3, 0, 1, 1, 15, 0]);
        assert_eq!(macro_bytes(&e, 5, MACRO_MODE_COUNT).unwrap()[..HEAD], [MAGIC, TIMES, 3, 0, 1, 5, 15, 0]);
        assert_eq!(macro_bytes(&e, 1, MACRO_MODE_HOLD).unwrap()[1], HELD);
        assert_eq!(macro_bytes(&e, 1, MACRO_MODE_TOGGLE).unwrap()[1], TOGGLED);
        assert!(macro_bytes(&e, 0, MACRO_MODE_COUNT).is_err());
        let click = MacroEvent { kind: MacroKind::Mouse, code: 1, down: true, delay: 0 };
        assert_eq!(event_bytes(&[click, MacroEvent { down: false, ..click }]).unwrap(), [0, 1, 0, 1, 0, 1, 0, 0]);
        assert!(event_bytes(&[MacroEvent { down: false, ..click }]).is_err());
        // ten of the longest macro the window lets through fit
        assert!((HEAD + 8 * MAX_EVENTS as usize) * 5 < POOL);
    }

    #[test]
    fn macros_on_buttons() {
        // the DPI button plays a macro of another app, not at the start of the memory
        let theirs = [&[MAGIC, ONCE, 2, 0, 1, 1, 15, 0][..], &[0, 2, 0, 1, 0, 2, 0, 0]].concat();
        let mut sim = Sim::new();
        sim.live.pool[2000..2016].copy_from_slice(&theirs);
        sim.live.buttons[30..35].copy_from_slice(&[F_MACRO, 0, 0, 0xF4, 1]);
        let (_r, m, mut b) = start(sim);
        assert_eq!(b.state().buttons.unwrap()[5], [RAW_BUTTON, F_MACRO, 0, 0]);
        assert!(bind(&mut b, 3, [0x70, 2, 1, 0]).is_err()); // nothing saved in it yet

        upload(&mut b, 2, 4, &[]).unwrap();
        assert_eq!(writes(&m), Vec::<Vec<u8>>::new()); // in the mouse with the first button that plays it
        for to in [[0x70, 2, 3, MACRO_MODE_COUNT], [0x70, 2, 1, MACRO_MODE_TOGGLE]] {
            assert_eq!(bind(&mut b, 3, to).unwrap().buttons.unwrap()[3], to);
        }
        let ours = macro_bytes(&event_bytes(&typed(4)).unwrap(), 1, MACRO_MODE_TOGGLE).unwrap();
        {
            let s = &m.lock().unwrap().live;
            assert_eq!(s.pool[..36], [&ours[..], &theirs].concat());
            assert_eq!((&s.buttons[15..20], &s.buttons[30..35]), (&[F_MACRO, 0, 0, 0, 0][..], &[F_MACRO, 0, 0, 5, 0][..]));
        }
        assert!(bind(&mut b, 6, [0x70, 2, 1, MACRO_MODE_HOLD]).is_err());

        // new content in the slot goes to the button; not while another button needs the old one
        assert!(upload(&mut b, 2, 5, &[2]).unwrap_err().contains("tombol lain"));
        writes(&m);
        let st = upload(&mut b, 2, 5, &[]).unwrap();
        assert_eq!(st.buttons.unwrap()[3], [0x70, 2, 1, MACRO_MODE_TOGGLE]);
        let w = writes(&m);
        assert_eq!((w.len(), &w[0][..3], w[0][12]), (1, &[MACROS, 0, 0][..], 5)); // the piece that changed
        // after a new start the button is still known
        let mut b = Bench::new();
        assert!(b.connect());
        assert_eq!(b.state().buttons.unwrap()[3], [0x70, 2, 1, MACRO_MODE_TOGGLE]);

        // the mouse did not take the memory: everything as before, the note too
        m.lock().unwrap().deaf = vec![MACROS];
        assert!(upload(&mut b, 2, 6, &[]).is_err());
        assert_eq!(b.state().buttons.unwrap()[3], [0x70, 2, 1, MACRO_MODE_TOGGLE]);
        m.lock().unwrap().deaf.clear();
        assert_eq!(bind(&mut b, 3, DEFAULT_BUTTONS[3]).unwrap().buttons.unwrap()[3], DEFAULT_BUTTONS[3]);
    }

    #[test]
    fn the_macro_memory_has_an_end() {
        let mut table = [[0; 5]; RECORDS];
        let long = macro_bytes(&[0; 2544], 1, MACRO_MODE_COUNT).unwrap();
        let pool = lay_out(&mut table, &[0; POOL], &[(1, long.clone())].into()).unwrap();
        assert!(lay_out(&mut table.clone(), &pool, &[(3, long.clone())].into()).is_ok());
        assert!(lay_out(&mut table, &pool, &[(3, [&long[..], &[0; 16]].concat())].into()).unwrap_err().contains("penuh"));
        // a record that points at no macro: what the button does would be lost
        assert_eq!(lay_out(&mut [[F_MACRO, 0, 0, 9, 9]; RECORDS], &pool, &[(3, long)].into()), Err(FOREIGN.into()));
    }

    #[test]
    fn the_dpi_button_is_heard() {
        let (r, m) = plug(0x1730, Sim::new());
        let mut d = Rival700::default();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let h = heard.clone();
        let cx = Ctx {
            shared: Default::default(),
            on_event: Box::new(move |_, e| {
                if let Event::DpiButton(l) = e {
                    h.lock().unwrap().push(l);
                }
            }),
        };
        assert!(matches!(d.connect(&cx), Connect::Ok));
        d.read_all(&cx);
        // while an answer is awaited, too: it is neither the answer nor lost
        let one = |d: &[u8]| pressed(d);
        assert_eq!((one(&[0xAA, 0x55, 0xF0, 2, 0]), one(&[0xAA, 0x55, 0xFF, 2]), one(&[0xAA, 0x55, 0xF0, 3])), (Some(2), None, None));
        m.lock().unwrap().active = 2;
        d.pressed = Some(2);
        d.pump(&cx);
        d.pump(&cx);
        assert_eq!((heard.lock().unwrap().clone(), cx.state().settings.unwrap().active_stage), (vec![2], 2));
        drop(r);
    }

    #[test]
    fn saving_for_good() {
        let (_r, m, mut b) = start(Sim::new());
        set(&mut b, |s| s.dpi[1] = 3200).unwrap();
        let stored = |m: &Mouse| {
            let s = m.lock().unwrap();
            s.flash[0] == s.live
        };
        assert!(!stored(&m));
        writes(&m);
        b.command(|r| Cmd::SaveToMouse(None, None, None, r)).unwrap();
        assert_eq!(writes(&m), [[SAVE, 0]]);
        assert!(stored(&m));
        // changed in the mouse's own menu: not saved unseen
        m.lock().unwrap().live.dpi[1] = [3, 0];
        assert!(b.command(|r| Cmd::SaveToMouse(None, None, None, r)).unwrap_err().contains("belum disimpan"));
        assert_eq!(writes(&m), Vec::<Vec<u8>>::new());
        // a save that did not happen is told
        m.lock().unwrap().deaf = vec![SAVE];
        assert!(b.command(|r| Cmd::SaveToMouse(None, None, None, r)).unwrap_err().contains("simpan permanen gagal"));
    }

    fn switch(b: &mut Bench, n: u8) -> Result<State, String> {
        b.command(|r| Cmd::SetProfile(n, r))
    }

    fn save(b: &mut Bench) -> Result<State, String> {
        b.command(|r| Cmd::SaveToMouse(None, None, None, r))
    }

    /// Which profile it runs, and whether everything in it is saved.
    fn at(b: &Bench) -> (Option<u8>, bool) {
        (b.state().profile, !b.state().unsaved)
    }

    #[test]
    fn the_profile_in_use_is_found_by_its_name() {
        let mut sim = Sim::new();
        sim.live = sim.flash[2].clone();
        let (_r, m, mut b) = start(sim);
        assert_eq!(at(&b), (Some(3), true));
        // another one chosen in the mouse's menu
        let other = m.lock().unwrap().flash[4].clone();
        m.lock().unwrap().live = other;
        b.command(Cmd::Refresh).unwrap();
        assert_eq!((at(&b), b.state().settings.unwrap().dpi[0]), ((Some(5), true), 1600));
        // a change that is not saved: still that profile, also after a new start
        set(&mut b, |s| s.dpi[1] = 3200).unwrap();
        assert_eq!(at(&b), (Some(5), false));
        let mut b = Bench::new();
        assert!(b.connect());
        assert_eq!(at(&b), (Some(5), false));
        assert!(writes(&m).iter().all(|f| f[0] == DPI));
    }

    #[test]
    fn profiles_with_the_same_name() {
        let same = |live: usize| {
            let mut sim = Sim::new();
            sim.flash.iter_mut().for_each(|s| s.name = named("CS2"));
            sim.live = sim.flash[live].clone();
            sim
        };
        // the content decides
        let (r, m, mut b) = start(same(3));
        assert_eq!(at(&b), (Some(4), true));
        set(&mut b, |s| s.rate_idx = 1).unwrap();
        assert_eq!(at(&b), (Some(4), false));
        // after a new start nothing tells them apart
        let mut b = Bench::new();
        assert!(b.connect());
        assert_eq!(at(&b), (None, false));
        // then it is saved where GG saves it
        writes(&m);
        assert_eq!(save(&mut b).unwrap().profile, Some(1));
        assert_eq!(writes(&m), [[SAVE, 0]]);
        drop(r);
        // twice the same profile
        let mut sim = same(3);
        sim.flash[1] = sim.flash[3].clone();
        assert_eq!(at(&start(sim).2), (None, true));
    }

    #[test]
    fn switching_profiles() {
        let (_r, m, mut b) = start(Sim::new());
        assert_eq!(at(&b), (Some(1), true));
        let st = switch(&mut b, 4).unwrap();
        assert_eq!((st.profile, st.unsaved, st.settings.unwrap().dpi[0]), (Some(4), false, 1400));
        assert_eq!(writes(&m), [[USE_PROFILE, 3]]);
        assert!(switch(&mut b, 0).is_err() && switch(&mut b, 6).is_err());
        // what is not saved goes; to the same profile, too
        set(&mut b, |s| s.dpi[0] = 5000).unwrap();
        assert_eq!(switch(&mut b, 4).unwrap().settings.unwrap().dpi[0], 1400);
        // the mouse did not follow
        m.lock().unwrap().deaf = vec![USE_PROFILE];
        assert!(switch(&mut b, 2).unwrap_err().contains("ganti profil gagal"));
        assert_eq!((at(&b), b.state().settings.unwrap().dpi[0]), ((Some(4), true), 1400));
    }

    #[test]
    fn a_change_does_not_end_up_in_another_profile() {
        let (_r, m, mut b) = start(Sim::new());
        let other = m.lock().unwrap().flash[1].clone();
        m.lock().unwrap().live = other.clone(); // the mouse's own menu, just now
        assert_eq!(set(&mut b, |s| s.dpi[1] = 3200).unwrap_err(), super::super::OTHER_PROFILE);
        assert_eq!((writes(&m), &m.lock().unwrap().live), (vec![], &other));
        assert_eq!(at(&b), (Some(2), true));
        set(&mut b, |s| s.dpi[1] = 3200).unwrap();
    }

    #[test]
    fn saving_into_another_profile() {
        let mut sim = Sim::new();
        sim.live = sim.flash[2].clone();
        let (_r, m, mut b) = start(sim);
        let before = m.lock().unwrap().flash.clone();
        set(&mut b, |s| (s.dpi[0], s.rate_idx, s.active_stage) = (6000, 2, 2)).unwrap();
        upload(&mut b, 0, 4, &[]).unwrap();
        bind(&mut b, 3, [0x70, 0, 1, MACRO_MODE_COUNT]).unwrap();
        bind(&mut b, 6, DEFAULT_BUTTONS[7]).unwrap();
        light(&mut b, |l| (l.effect, l.speed) = (Some(FX_REACT), Some(9))).unwrap();
        b.command(|r| Cmd::SetScreen(vec![0x55; SCREEN_LEN], r)).unwrap();
        assert_eq!((at(&b), &m.lock().unwrap().flash), ((Some(3), false), &before));
        writes(&m);
        assert_eq!(save(&mut b).map(|s| (s.profile, s.unsaved)), Ok((Some(3), false)));
        let w = writes(&m);
        assert_eq!(w.last(), Some(&vec![STORE_PROFILE, 2]));
        // only the edit copy is filled, and the level is not part of a profile
        assert!(w[..w.len() - 1].iter().all(|f| f[1] == COPY && f[0] != SET_ACTIVE && f[0] != SHOW_LIGHT), "{w:02X?}");
        let s = m.lock().unwrap();
        assert_eq!(s.flash[2], s.live);
        assert_eq!(s.flash[2].name, named("Config 3"));
        for n in [0, 1, 3, 4] {
            assert_eq!(s.flash[n], before[n]);
        }
    }

    #[test]
    fn a_failed_save_is_told() {
        let mut sim = Sim::new();
        sim.live = sim.flash[2].clone();
        let (_r, m, mut b) = start(sim);
        set(&mut b, |s| s.dpi[0] = 6000).unwrap();
        let before = m.lock().unwrap().flash.clone();
        m.lock().unwrap().deaf = vec![STORE_PROFILE];
        assert!(save(&mut b).unwrap_err().contains("simpan permanen gagal"));
        assert_eq!(at(&b), (Some(3), false));
        // the edit copy did not take a value: that profile is not touched
        m.lock().unwrap().deaf = vec![];
        writes(&m);
        m.lock().unwrap().copy_deaf = vec![DPI];
        assert!(save(&mut b).unwrap_err().contains("tidak ada yang disimpan"));
        assert!(writes(&m).iter().all(|f| f[0] != STORE_PROFILE));
        assert_eq!(m.lock().unwrap().flash, before);
    }

    #[test]
    fn the_picture_on_the_screen() {
        let (_r, m, mut b) = start(Sim::new());
        let read = |b: &mut Bench| b.ask(Cmd::Screen).unwrap();
        let first = m.lock().unwrap().live.screen.clone();
        assert_eq!(read(&mut b), first);
        assert_eq!(writes(&m), Vec::<Vec<u8>>::new());
        let mut new = vec![0; SCREEN_LEN];
        (new[0], new[SCREEN_LEN - 1]) = (0x80, 1); // the first and the last pixel
        let show = |b: &mut Bench, d: &[u8]| b.command(|r| Cmd::SetScreen(d.to_vec(), r));
        assert!(show(&mut b, &new).unwrap().unsaved);
        let w = writes(&m);
        assert_eq!((w.len(), w[0].len(), &w[0][..3]), (1, 578, &[SCREEN, LIVE, 0x80][..]));
        assert_eq!(read(&mut b), new);
        show(&mut b, &new).unwrap(); // nothing to do
        assert!(show(&mut b, &new[1..]).is_err());
        assert_eq!(writes(&m), Vec::<Vec<u8>>::new());
        // saved with the first profile
        assert!(!save(&mut b).unwrap().unsaved);
        assert_eq!(m.lock().unwrap().flash[0].screen, new);
        // each profile has its own
        switch(&mut b, 2).unwrap();
        assert_eq!(read(&mut b), first);
        m.lock().unwrap().deaf = vec![SCREEN];
        assert!(show(&mut b, &new).unwrap_err().contains("gambar layar gagal"));
        assert_eq!(at(&b), (Some(2), true));
    }

    #[test]
    fn only_these_frames() {
        for save in [false, true] {
            // firmware, bootloader, test and factory commands, a profile's name, a picture that is only shown
            for c in [0x01, 0x02, 0x07, 0x0B, 0x0F, 0x11, 0x12, 0x17, 0x1A, 0x1B, 0x1C, 0x1F, 0x40, 0x50, 0x52, 0x53, 0x58, 0x59, 0x61, 0x62, 0x73, 0x8E, 0x8F, 0x94, 0x95, 0xF0, 0xFF] {
                for via in [Via::Out, Via::Feature] {
                    assert!((0..=40).all(|n| !allowed(via, &[&[c], &vec![0u8; n][..]].concat(), save)), "{c:02X}");
                }
            }
            for n in 0..=255 {
                assert_eq!(allowed(Via::Out, &[SAVE, n], save), save && n == 0);
                assert_eq!(allowed(Via::Out, &[STORE_PROFILE, n], save), save && (1..=4).contains(&n));
                assert!([LOAD_PROFILE, USE_PROFILE].iter().all(|&c| allowed(Via::Out, &[c, n], save) == (n <= 4)));
                // the edit copy only for a save
                assert_eq!(allowed(Via::Out, &[RATE, n, 1], save), n == LIVE || (save && n == COPY));
                assert_eq!(allowed(Via::Feature, &[&[SCREEN, n], &[0; SCREEN_LEN][..]].concat(), save), n == LIVE || (save && n == COPY));
            }
            assert!(!allowed(Via::Feature, &[&[SCREEN, 0], &[0; SCREEN_LEN - 1][..]].concat(), save));
            // never a table without a left button, no other values
            assert!(!allowed(Via::Out, &[RATE, 0, 0], save) && !allowed(Via::Out, &[RATE, 0, 5], save));
            assert!(!allowed(Via::Out, &[DPI, 0, 1, 120, 0, SENSOR], save) && !allowed(Via::Out, &[DPI, 0, 3, 1, 0, SENSOR], save));
            assert!(!allowed(Via::Feature, &[&[BUTTONS, 0], &[2, 0, 0, 0, 0].repeat(7)[..]].concat(), save));
            assert!(!allowed(Via::Feature, &[&[MACROS, 0, 10], &[0; CHUNK][..]].concat(), save));
            assert!(!allowed(Via::Feature, &[&[LIGHT, 0, 0], &[0xFF; ZONE][..]].concat(), save));
        }
    }
}
