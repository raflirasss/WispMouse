//! Press Play IRIS v2 NearLink (363C:EC05 cable, 363C:EC06 NearLink dongle).
//!
//! Protocol: proven from the official Press Play Hub web driver `iris-v2` (useDevices bundle, never run; specs in
//! docs/hub-specs). Nothing here was tried on a real mouse yet (`verified: false`).
//! - vendor collection on usage page 0xFFA0 (`gg=65440`), output report ID 11 with 63 data bytes:
//!   `0B op len payload[len] 00..`  (`function Ah(e,t=[]){..r=new Uint8Array(63);r[0]=e&255,r[1]=n.length&255;..}`)
//! - replies are input reports `op len status payload..` (`jh`: `{opcode:t[0],length:t[1],status:t[2],payload:t.subarray(3)}`),
//!   matched on the echoed opcode; `0x12 ..` frames are notifications (DPI button, battery, detached).
//! - settings are two blocks: a 30-byte config (RD_CFG 0x17 / WR_CFG 0x18) and a 48-byte DPI table of 8 stages
//!   (RD_DPI 0x19 / WR_DPI 0x1A). The Hub writes them read-modify-write and has no save command.
//!
//! - buttons are 6 records of 3 bytes (RD_BTN 0x15 / WR_BTN 0x16), always written together; a macro goes up in chunks
//!   of 10 events (MACRO 0x20) that the mouse acknowledges; the light is config bytes 27-29 plus RGB 0x28, its colour
//!   per DPI stage is in the DPI table.
//!
//! What we send is limited by `allowed()` and `IrisV2::permitted()`: the reads, and writes with values the Hub itself
//! offers; bytes and button records the app does not know go back exactly as they were just read. Never RESET (0x30),
//! DFU (0xEF), DPI_STAGE (0x22, second byte unknown), MACRO_RUN (0x21), combo keys (0x1D/0x1E, switched off in the Hub
//! for this mouse: `comboKey:!1`), SLEEP (0x14) or the unknown 0x1B/0x1C. No 8000 Hz: the mouse only has 125..1000 Hz.
//!
//! The Hub has no command that reads a macro back, so a macro counts as saved when the mouse acknowledges every chunk,
//! and the macro a slot held before cannot be backed up.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::compx_keys::MACRO_MODE_ANY;
use super::{check_settings, ButtonAction, Caps, Connect, Ctx, Driver, Extra, Lighting, Onboard, CONFIG_DIR, RAW_BUTTON, TOGGLE};
use crate::device::{Event, State};
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{
    Battery, Button, Firmware, Light, MacroEvent, MacroKind, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD,
    MACRO_MODE_TOGGLE,
};

const VID: u16 = 0x363C;
const PID_WIRED: u16 = 0xEC05;
const PID_DONGLE: u16 = 0xEC06;
const USAGE_PAGE: u16 = 0xFFA0;
const MODE_DONGLE: &str = "NearLink";
const MODE_CABLE: &str = "Kabel USB";

pub const RID: u8 = 11;
/// Report ID + 63 data bytes.
pub const LEN: usize = 64;
// opcodes (`Dh={NOTIFY:18,INFO:19,..,RD_CFG:23,WR_CFG:24,RD_DPI:25,WR_DPI:26,..,RESET:48,DFU:239}`)
const NOTIFY: u8 = 0x12;
const INFO: u8 = 0x13;
const RD_BTN: u8 = 0x15;
const WR_BTN: u8 = 0x16;
const RD_CFG: u8 = 0x17;
const WR_CFG: u8 = 0x18;
const RD_DPI: u8 = 0x19;
const WR_DPI: u8 = 0x1A;
const MACRO: u8 = 0x20;
const RGB: u8 = 0x28;
// notification codes in byte 2 (`Oh={DPI_STAGE:193,REPORT_RATE:194,POWER:196,SLEEP:198,DETACHED:199}`)
const N_STAGE: u8 = 0xC1;
const N_POWER: u8 = 0xC4;
const N_DETACHED: u8 = 0xC7;

/// Config block length: `Hh=({lcd:e=!1,ble250:t=!1}={})=>30+ +!!t+(e?2:0)`, both flags false for this mouse.
pub const CFG: usize = 30;
/// DPI table: 8 stages of [xLo, yLo, ext, R, G, B] (`zh`/`Bh`).
pub const TABLE: usize = 48;
const STAGES: usize = 8;
const KEYS: usize = 6;
/// Button block: 6 records of [type, p1, p2] (`$h*3`).
pub const BUTTONS: usize = 3 * KEYS;
/// Record index of the app's button slots (left, right, middle, back, forward, DPI); the mouse has the middle button
/// second: `Qh=[`left`,`middle`,`right`,`backward`,`forward`,`dpi`]`.
const ORDER: [usize; KEYS] = [0, 2, 1, 3, 4, 5];
const MACRO_SLOTS: usize = 8;
const MACRO_MAX_EVENTS: usize = 70;
/// Events per macro chunk (`r%10==0`).
const CHUNK: usize = 10;
/// `active_stage` of a stage the mouse has no slot for (a bad notification), and `rate_idx` of a polling code
/// the Hub does not know: nothing selected, the stored byte is kept unless the user picks one (as `compx_brands`).
const KEEP: u8 = 0;
/// A write or read-back that was not answered leaves State older than the mouse: it is read again this often.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const OFF: &str = "Mouse tidak terhubung ke dongle NearLink.";
/// A plugged-in id whose config collection (usage page 0xFFA0) is not there.
const NO_CONFIG: &str = "Mouse terdeteksi, tapi interface konfigurasinya tidak ditemukan (coba colok ulang)";

// config offsets (`R={REPORT_RATE:0,USB_REPORT_RATE:1,DPI_COUNT:2,DPI_STAGE:3,LOD:6,DEBOUNCE:7,MOTION_SYNC:8,
// LINEAR_CORRECTION:10,RIPPLE:11,PERFORMANCE_MODE:15,SLEEP_TIME:25,RGB_EFFECT:27,..}`); all other bytes are kept.
const C_RATE: usize = 0; // used while wireless
const C_USB_RATE: usize = 1; // used over the cable (`separateWiredRate:!0`)
const C_COUNT: usize = 2;
const C_STAGE: usize = 3; // 0-based
const C_LOD: usize = 6;
const C_DEBOUNCE: usize = 7;
const C_MOTION_SYNC: usize = 8;
const C_LINEAR: usize = 10;
const C_RIPPLE: usize = 11;
const C_PERF: usize = 15; // inverted: 0 = on (`performanceMode:t[R.PERFORMANCE_MODE]===0`)
const C_SLEEP: usize = 25;
const C_EFFECT: usize = 27;
const C_BRIGHT: usize = 28;
const C_SPEED: usize = 29;
/// The bytes a config write may change; every other one must go back as it was read.
const C_WRITABLE: [usize; 12] =
    [C_RATE, C_USB_RATE, C_STAGE, C_LOD, C_MOTION_SYNC, C_LINEAR, C_RIPPLE, C_PERF, C_SLEEP, C_EFFECT, C_BRIGHT, C_SPEED];

const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 26000; // `Fh=26e3`
const DPI_STEP: u16 = 50;

/// Hub timings: 100 ms after every send (`xg=100`), 80 ms between reads (`Sg=80`), 2 s reply timeout.
const AFTER_SEND: Duration = Duration::from_millis(100);
const BETWEEN_READS: Duration = Duration::from_millis(80);
const REPLY_TIMEOUT: Duration = Duration::from_millis(2000);
/// The Hub's 2 tries x 2 s for settings and the first read; the battery / wake-up probe tries once, briefly, so a
/// silent mouse does not block the worker for ~4.3 s each time.
const FULL: (u32, Duration) = (2, REPLY_TIMEOUT);
const QUICK: (u32, Duration) = (1, Duration::from_millis(400));
/// A macro chunk: sent once, `timeout:bg` with `bg=1e3`.
const MACRO_ACK: (u32, Duration) = (1, Duration::from_millis(1000));
/// Most queued input reports read in one go (pump / drain).
const MAX_QUEUED: usize = 64;
/// INFO payload bytes we use (p0..p16, `mg`).
const INFO_LEN: usize = 17;

/// (Settings.extras key, config offset) of `CAPS.extras`.
const EXTRAS: &[(&str, usize)] = &[
    ("lod", C_LOD),
    ("motion_sync", C_MOTION_SYNC),
    ("linear_correction", C_LINEAR),
    ("ripple", C_RIPPLE),
    ("performance", C_PERF),
    ("sleep", C_SLEEP),
];

// option lists of the Hub (`Wh` LOD, `Gh` ripple, `Kh` sleep in 10 s units)
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
const RIPPLE: &[(u16, &str)] = &[(2, "Otomatis"), (1, "Nyala"), (0, "Mati")];
const PERF: &[(u16, &str)] = &[(0, "Nyala"), (1, "Mati")];
const SLEEP: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (90, "15 mnt"), (180, "30 mnt")];

static EXTRAS_CAPS: [Extra; 6] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "linear_correction", label: "Koreksi linear", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: RIPPLE },
    Extra { key: "performance", label: "Mode performa tinggi", options: PERF },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
];

/// Light effects (`qh`). The Hub also lists 3 "Stream", but both models say `streamLightSupported:!1`: not offered.
const EFFECTS: &[(u8, &str)] = &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")];
/// Stored brightness (`Jh`) and speed (`Yh`) of level 1..=3 (Low, Medium, High).
const BRIGHT: [u8; 3] = [16, 128, 255];
const SPEED: [u8; 3] = [1, 3, 5];

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// Every choice of the Hub's button list (`Og`) except the single keys, which are captured in the window. The Hub has
/// no "disabled" and no fire key choice for this mouse.
static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, T_TILT, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, T_TILT, 2, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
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
];

pub static CAPS: Caps = Caps {
    id: "iris-v2",
    name: "IRIS v2",
    models: &["IRIS v2 NearLink"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    // `Uh=[{value:1,hz:1e3},{value:2,hz:500},{value:4,hz:250},{value:8,hz:125}]`: no 2000/4000/8000 Hz
    rates_hz: &[125, 250, 500, 1000],
    // the Hub's debounce option list is in a view we do not have, so debounce is shown but never written
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    // the DPI table holds 8 stages (count byte 1..8), and all of them are shown
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS_CAPS,
    reset: false,
    // `macro:{slots:8,maxEvents:70,maxDelay:65535,wheelSupported:!1}`, `profiles:0`; the Hub never binds a macro to more
    // than one run (`zg` writes 1 for everything that is not a loop)
    onboard: Onboard {
        lighting: Some(Lighting { stage_colors: true, effects: EFFECTS, brightness: (1, 3), speed: (1, 3) }),
        remappable: &[1, 2, 3, 4, 5],
        button_actions: ACTIONS,
        macro_slots: MACRO_SLOTS as u8,
        macro_min_events: 2,
        macro_max_events: MACRO_MAX_EVENTS as u8,
        macro_max_delay: u16::MAX,
        macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE, MACRO_MODE_ANY],
        macro_max_count: 1,
        macro_whole_pool: false,
        macro_readable: false,
        combo_max_keys: 1,
        profiles: 0,
        ..super::NO_ONBOARD
    },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    // `_g=[{vendorId:13884,productId:60421},{vendorId:13884,productId:60422}]`
    usb_ids: &[(VID, PID_WIRED), (VID, PID_DONGLE)],
};

// ---------- frames ----------

fn frame(op: u8, payload: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = op;
    f[2] = payload.len() as u8;
    f[3..3 + payload.len()].copy_from_slice(payload);
    f
}

pub fn req_info() -> [u8; LEN] {
    frame(INFO, &[])
}
pub fn req_read_cfg() -> [u8; LEN] {
    frame(RD_CFG, &[])
}
pub fn req_read_dpi() -> [u8; LEN] {
    frame(RD_DPI, &[])
}
pub fn req_write_dpi(table: &[u8; TABLE]) -> [u8; LEN] {
    frame(WR_DPI, table)
}
pub fn req_write_cfg(cfg: &[u8; CFG]) -> [u8; LEN] {
    frame(WR_CFG, cfg)
}

pub fn req_read_buttons() -> [u8; LEN] {
    frame(RD_BTN, &[])
}
pub fn req_write_buttons(records: &[u8; BUTTONS]) -> [u8; LEN] {
    frame(WR_BTN, records)
}
/// `writeRgb({effect:e,brightness:t,speed:n}){return this.send(Dh.RGB,[3,e,t,n])}`, with the bytes of `cfg`.
pub fn req_rgb(cfg: &[u8; CFG]) -> [u8; LEN] {
    frame(RGB, &[3, cfg[C_EFFECT], cfg[C_BRIGHT], cfg[C_SPEED]])
}

/// Polling code -> Hz (`Uh`).
fn rate_hz(code: u8) -> Option<u16> {
    matches!(code, 1 | 2 | 4 | 8).then(|| 1000 / code as u16)
}

/// One DPI stage as the Hub encodes it (`Lh`): code = dpi/50 - 1, low bytes for X and Y, bits 8+ of X in ext
/// bits 6-7 and of Y in ext bits 2-3. `dpiEx:(r&3840)>>8<<6|(i&3840)>>8<<2`
pub fn encode_stage(x: u16, y: u16) -> [u8; 3] {
    let (rx, ry) = (x / DPI_STEP - 1, y / DPI_STEP - 1);
    [rx as u8, ry as u8, ((((rx & 0xF00) >> 8) << 6) | (((ry & 0xF00) >> 8) << 2)) as u8]
}

/// (X, Y) of a stage exactly as stored (`Rh`: `i=n>>6<<8|e,a=(n&15)>>2<<8|t;return{x:(i+1)*r,y:(a+1)*r}`).
fn decode_raw(s: &[u8]) -> (u32, u32) {
    let x = ((s[2] as u32 >> 6) << 8 | s[0] as u32) + 1;
    let y = (((s[2] as u32 & 15) >> 2) << 8 | s[1] as u32) + 1;
    (x * DPI_STEP as u32, y * DPI_STEP as u32)
}

/// Stored (X, Y) when the stage is exactly what `encode_stage` would write: no stray ext bits, inside 50..26000.
pub fn decode_stage(s: &[u8]) -> Option<(u16, u16)> {
    let (x, y) = decode_raw(s);
    let ok = |d: u32| (DPI_MIN as u32..=DPI_MAX as u32).contains(&d);
    (s[2] & 0x33 == 0 && ok(x) && ok(y)).then_some((x as u16, y as u16))
}

/// What the Hub shows for a stage (`Ih=e=>Math.max(50,Math.min(Fh,Math.round(e/50)*50))` on the X value).
fn shown_dpi(s: &[u8]) -> u16 {
    decode_raw(s).0.clamp(DPI_MIN as u32, DPI_MAX as u32) as u16
}

/// Config sanity of the Hub (`wg(e){return e.dpiCount>=1&&e.dpiCount<=8&&e.dpiStage<e.dpiCount&&e.debounce<=100}`).
pub fn cfg_sane(c: &[u8]) -> bool {
    (1..=8).contains(&c[C_COUNT]) && c[C_STAGE] < c[C_COUNT] && c[C_DEBOUNCE] <= 100
}

fn option_ok(key: &str, v: u8) -> bool {
    CAPS.extras.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
}

// ---------- buttons ----------

// record types (`Eg={MOUSE:1,DPI:2,WHEEL_TILT:3,..,MACRO:6,..,WHEEL:9,MEDIA:10,KEYBOARD:11}`)
const T_MOUSE: u8 = 1;
const T_DPI: u8 = 2;
const T_TILT: u8 = 3;
const T_MACRO: u8 = 6;
const T_WHEEL: u8 = 9;
const T_MEDIA: u8 = 10;
const T_KEY: u8 = 11;
// macro play byte (`Fg={ONCE:1,HOLD:250,UNTIL_SAME_KEY:251,UNTIL_ANY_KEY:252}`)
const ONCE: u8 = 1;
const HOLD: u8 = 250;
const UNTIL_SAME_KEY: u8 = 251;
const UNTIL_ANY_KEY: u8 = 252;
/// Third byte of a key record, and kind of a macro event, for the modifiers 224..231.
const MODIFIER: u8 = 8;

fn offered(b: &Button) -> bool {
    ACTIONS.iter().any(|a| a.code == *b)
}

/// The record of an action, or why this mouse cannot have it.
fn encode_button(b: &Button) -> Result<[u8; 3], String> {
    Ok(match *b {
        [0x20, m, 0, 0] if offered(b) => [T_MOUSE, m, 0],
        [0x21, 0x55, 0, 0] => [T_DPI, 1, 0],
        [0xF0, 1, d @ 1..=2, 0] => [T_DPI, d + 1, 0],
        [0x21, 0x38, 1, 0] => [T_WHEEL, 1, 0],
        [0x21, 0x38, 0xFF, 0] => [T_WHEEL, 2, 0],
        [RAW_BUTTON, t, p1, p2] if offered(b) => [t, p1, p2],
        [0x30, lo, hi, 0] if offered(b) => [T_MEDIA, lo, hi],
        [0x10, 0, u, 0] => match u {
            // the Hub's list: no Enter of the numpad (88), no 50, no right Win (231)
            4..=49 | 51..=87 | 89..=99 => [T_KEY, u, 0],
            224..=230 => [T_KEY, u, MODIFIER],
            _ => return Err("tombol keyboard ini tidak didukung mouse".into()),
        },
        [0x10, _, _, 0] => return Err("mouse ini hanya menerima satu tombol keyboard, bukan kombinasi".into()),
        [0x70, slot, _, _] if slot as usize >= MACRO_SLOTS => {
            return Err(format!("mouse ini hanya punya {MACRO_SLOTS} slot macro"))
        }
        [0x70, slot, 1, MACRO_MODE_COUNT] => [T_MACRO, slot, ONCE],
        [0x70, slot, 1, MACRO_MODE_HOLD] => [T_MACRO, slot, HOLD],
        [0x70, slot, 1, MACRO_MODE_TOGGLE] => [T_MACRO, slot, UNTIL_SAME_KEY],
        [0x70, slot, 1, MACRO_MODE_ANY] => [T_MACRO, slot, UNTIL_ANY_KEY],
        [0x70, ..] => return Err("macro di mouse ini hanya bisa sekali jalan atau diulang terus".into()),
        _ => return Err("aksi tombol tidak dikenal".into()),
    })
}

/// The app's code of a record. One it would not write itself is `[RAW_BUTTON, type, p1, p2]`.
fn decode_record(r: [u8; 3]) -> Button {
    let raw = [RAW_BUTTON, r[0], r[1], r[2]];
    let b = match r {
        [T_MOUSE, m, 0] => [0x20, m, 0, 0],
        [T_DPI, 1, 0] => [0x21, 0x55, 0, 0],
        [T_DPI, d @ 2..=3, 0] => [0xF0, 1, d - 1, 0],
        [T_WHEEL, 1, 0] => [0x21, 0x38, 1, 0],
        [T_WHEEL, 2, 0] => [0x21, 0x38, 0xFF, 0],
        [T_MEDIA, lo, hi] => [0x30, lo, hi, 0],
        [T_KEY, u, _] => [0x10, 0, u, 0],
        [T_MACRO, slot, ONCE] => [0x70, slot, 1, MACRO_MODE_COUNT],
        [T_MACRO, slot, HOLD] => [0x70, slot, 1, MACRO_MODE_HOLD],
        [T_MACRO, slot, UNTIL_SAME_KEY] => [0x70, slot, 1, MACRO_MODE_TOGGLE],
        [T_MACRO, slot, UNTIL_ANY_KEY] => [0x70, slot, 1, MACRO_MODE_ANY],
        _ => raw,
    };
    if encode_button(&b) == Ok(r) {
        b
    } else {
        raw
    }
}

fn record(records: &[u8], k: usize) -> [u8; 3] {
    [records[3 * k], records[3 * k + 1], records[3 * k + 2]]
}

/// The window's eight slots; the wheel cannot be set on this mouse and shows the stock layout.
fn decode_buttons(records: &[u8; BUTTONS]) -> [Button; 8] {
    std::array::from_fn(|i| ORDER.get(i).map_or(DEFAULT_BUTTONS[i], |&k| decode_record(record(records, k))))
}

/// `records` with the buttons of `new` that differ from what they show; every other record stays byte for byte.
fn patch_buttons(records: &[u8; BUTTONS], new: &[Button; 8]) -> Result<[u8; BUTTONS], String> {
    let cur = decode_buttons(records);
    let mut out = *records;
    for i in (0..new.len()).filter(|&i| new[i] != cur[i]) {
        if i == 0 {
            return Err("tombol kiri tidak boleh diubah".into());
        }
        let k = *ORDER.get(i).ok_or("tombol scroll tidak boleh diubah")?;
        let r = encode_button(&new[i]).map_err(|e| format!("tombol {}: {e}", i + 1))?;
        out[3 * k..3 * k + 3].copy_from_slice(&r);
    }
    Ok(out)
}

/// A button write on a mouse that holds `held`: each record is the one it already has there or one the Hub offers, and
/// the left button never changes.
fn buttons_ok(new: &[u8], held: &[u8; BUTTONS]) -> bool {
    let known = |k: usize| record(new, k) == record(held, k) || encode_button(&decode_record(record(new, k))).is_ok();
    new.len() == BUTTONS && new[..3] == held[..3] && (1..KEYS).all(known)
}

// ---------- macros ----------

/// `[state, code, kind, delayLo, delayHi]` (`cg`): state 1 down / 2 up; kind 4 mouse mask, 8 modifier, 0 key (`sg`).
fn macro_record(e: &MacroEvent) -> Result<[u8; 5], String> {
    let kind = match (e.kind, e.code) {
        (MacroKind::Mouse, 1 | 2 | 4 | 8 | 16) => 4,
        (MacroKind::Key, 224..=231) => MODIFIER,
        (MacroKind::Key, 4..=223) => 0,
        _ => return Err(format!("event macro {} tidak dikenal", e.code)),
    };
    let [lo, hi] = e.delay.to_le_bytes();
    Ok([if e.down { 1 } else { 2 }, e.code, kind, lo, hi])
}

/// The frames of one macro (`lg`): `[slot, chunk, count, count * record]`, 10 records per chunk.
pub fn macro_frames(slot: usize, events: &[MacroEvent]) -> Result<Vec<[u8; LEN]>, String> {
    if slot >= MACRO_SLOTS {
        return Err(format!("maksimal {MACRO_SLOTS} macro"));
    }
    if !(2..=MACRO_MAX_EVENTS).contains(&events.len()) {
        return Err(format!("macro harus 2..{MACRO_MAX_EVENTS} event, ini {}", events.len()));
    }
    if !events.iter().any(|e| e.down) {
        return Err("macro tidak punya tombol yang ditekan".into());
    }
    let records = events.iter().map(macro_record).collect::<Result<Vec<_>, _>>()?;
    let chunk = |(i, c): (usize, &[[u8; 5]])| {
        let mut p = vec![slot as u8, i as u8, c.len() as u8];
        p.extend(c.concat());
        frame(MACRO, &p)
    };
    Ok(records.chunks(CHUNK).enumerate().map(chunk).collect())
}

fn macro_chunk_ok(p: &[u8]) -> bool {
    let [slot, chunk, count, records @ ..] = p else { return false };
    (*slot as usize) < MACRO_SLOTS
        && (*chunk as usize) < MACRO_MAX_EVENTS / CHUNK
        && (1..=CHUNK).contains(&(*count as usize))
        && records.len() == 5 * *count as usize
        && records.chunks(5).all(|r| {
            matches!(r[0], 1 | 2) && matches!((r[2], r[1]), (4, 1 | 2 | 4 | 8 | 16) | (MODIFIER, 224..=231) | (0, 4..=223))
        })
}

// ---------- light ----------

/// Level 1.. of a stored value; None for one the Hub does not offer.
fn level(values: &[u8], v: u8) -> Option<u8> {
    values.iter().position(|&x| x == v).map(|i| i as u8 + 1)
}

/// The light as the window shows it: a colour for each of the `stages` shown, None for a value the Hub does not offer.
fn parse_light(cfg: &[u8; CFG], table: &[u8; TABLE], stages: u8) -> Light {
    let colors = table.chunks(6).take(stages as usize).map(|s| Some(format!("#{:02x}{:02x}{:02x}", s[3], s[4], s[5]))).collect();
    Light {
        colors,
        effect: EFFECTS.iter().map(|e| e.0).find(|&e| e == cfg[C_EFFECT]),
        brightness: level(&BRIGHT, cfg[C_BRIGHT]),
        speed: level(&SPEED, cfg[C_SPEED]),
    }
}

fn parse_color(c: &str) -> Option<[u8; 3]> {
    let h = c.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

fn light_ok(effect: u8, bright: u8, speed: u8) -> bool {
    EFFECTS.iter().any(|e| e.0 == effect) && BRIGHT.contains(&bright) && SPEED.contains(&speed)
}

/// Config and DPI table with the light `new` in them; None in `new` keeps what is stored.
fn patch_light(cfg: &[u8; CFG], table: &[u8; TABLE], stages: u8, new: &Light) -> Result<([u8; CFG], [u8; TABLE]), String> {
    let (mut c, mut t) = (*cfg, *table);
    if new.colors.len() > stages as usize {
        return Err(format!("warna lampu maksimal {stages} stage"));
    }
    for (n, color) in new.colors.iter().enumerate() {
        let Some(color) = color else { continue };
        let rgb = parse_color(color).ok_or_else(|| format!("warna {color} tidak valid"))?;
        t[n * 6 + 3..n * 6 + 6].copy_from_slice(&rgb);
    }
    if let Some(e) = new.effect {
        c[C_EFFECT] = EFFECTS.iter().map(|x| x.0).find(|&x| x == e).ok_or_else(|| format!("efek lampu {e} tidak dikenal"))?;
    }
    let stored = |values: &[u8; 3], l: u8| values.get((l as usize).wrapping_sub(1)).copied();
    if let Some(l) = new.brightness {
        c[C_BRIGHT] = stored(&BRIGHT, l).ok_or("kecerahan lampu harus 1..3")?;
    }
    if let Some(l) = new.speed {
        c[C_SPEED] = stored(&SPEED, l).ok_or("kecepatan lampu harus 1..3")?;
    }
    // the light command carries all three: one the Hub does not offer is never sent again, so it has to be picked
    if c != *cfg && !light_ok(c[C_EFFECT], c[C_BRIGHT], c[C_SPEED]) {
        return Err("Pilih efek, kecerahan, dan kecepatan lampu dulu: yang tersimpan di mouse tidak dikenal.".into());
    }
    Ok((c, t))
}

/// A config write on a mouse that holds `held`: only bytes we map change, and the light only to values the Hub offers.
fn cfg_ok(new: &[u8], held: &[u8; CFG]) -> bool {
    let kept = (0..CFG).filter(|o| !C_WRITABLE.contains(o)).all(|o| new[o] == held[o]);
    kept && (new[C_EFFECT..] == held[C_EFFECT..] || light_ok(new[C_EFFECT], new[C_BRIGHT], new[C_SPEED]))
}

// ---------- whitelist ----------

/// The only frames this driver sends, next to WR_BTN (see `IrisV2::permitted`).
/// - reads: INFO / RD_BTN / RD_CFG / RD_DPI with no payload (`this.request(Dh.INFO)` etc. in `readAll`);
/// - WR_DPI: the full 8-stage table (`writeDpiTable(e){return this.send(Dh.WR_DPI,Bh(e))}`), every stage encoded
///   like `Lh` would (in range, no stray bits);
/// - WR_CFG: the 30-byte config (`writeConfig(e){return this.send(Dh.WR_CFG,Zh(e,..))}`) with only rates/values
///   the Hub offers in the fields it maps and passing the Hub's own sanity check;
/// - MACRO: one chunk of a macro in slot 1..8 with events `sg` can produce;
/// - RGB: `[3, effect, brightness, speed]` with values the Hub offers.
pub fn allowed(f: &[u8; LEN]) -> bool {
    if f[0] != RID {
        return false;
    }
    let len = f[2] as usize;
    if len > LEN - 3 || f[3 + len..].iter().any(|&b| b != 0) {
        return false;
    }
    let p = &f[3..3 + len];
    match f[1] {
        INFO | RD_BTN | RD_CFG | RD_DPI => len == 0,
        MACRO => macro_chunk_ok(p),
        RGB => len == 4 && p[0] == 3 && light_ok(p[1], p[2], p[3]),
        WR_DPI => len == TABLE && p.chunks(6).all(|s| decode_stage(s).is_some()),
        WR_CFG => {
            len == CFG
                && cfg_sane(p)
                && rate_hz(p[C_RATE]).is_some()
                && rate_hz(p[C_USB_RATE]).is_some()
                && EXTRAS.iter().all(|&(k, a)| option_ok(k, p[a]))
        }
        _ => false,
    }
}

/// INFO reply payload (`mg`): p0 mode, p7/p8 receiver fw, p9/p10 mouse fw, p13 charging, p14 battery %,
/// p16 == 1 wireless connected.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub wireless: bool,
    pub battery: Battery,
    pub receiver: String,
    pub mouse: String,
}

/// Firmware text like the Hub (`pg=(e,t)=>({text:\`${t}.${e>>4&15}.${e&15}\`})`).
fn fw_text(lo: u8, hi: u8) -> String {
    format!("{hi}.{}.{}", lo >> 4, lo & 15)
}

/// `n=t[14],r=t[16]===1; battery:{percent:n,charging:r||n>=100?!1:t[13]===1}`. `cable`: the cable is plugged in.
/// The Hub's rule hides charging at 100 % and while wireless; a plugged cable charges anyway (so "full" and
/// "unplug" fire at 100 % on the cable): charging = the Hub's flag or the cable. 0 % is no reading (percent None).
pub fn parse_info(p: &[u8], cable: bool) -> Info {
    let wireless = p[16] == 1;
    let pct = p[14];
    Info {
        wireless,
        battery: Battery {
            percent: (1..=100).contains(&pct).then_some(pct),
            charging: (!(wireless || pct >= 100) && p[13] == 1) || cable,
            ..Battery::now()
        },
        receiver: fw_text(p[7], p[8]),
        mouse: fw_text(p[9], p[10]),
    }
}

/// Settings in the window from the config and DPI table. The stored stage count stays as it is (never written by us).
pub fn parse(cfg: &[u8; CFG], table: &[u8; TABLE], wireless: bool) -> Settings {
    let dpi_count = cfg[C_COUNT].clamp(1, STAGES as u8);
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (n, d) in dpi.iter_mut().enumerate().take(dpi_count as usize) {
        *d = shown_dpi(&table[n * 6..n * 6 + 3]);
    }
    let code = cfg[if wireless { C_RATE } else { C_USB_RATE }];
    // an unknown code is KEEP (the Hub would show its default 1000 Hz, a pick of which would then be a no-op);
    // it is only written if the user picks a rate
    let rate_idx = rate_hz(code).and_then(|hz| CAPS.rates_hz.iter().position(|&r| r == hz)).map_or(KEEP, |i| i as u8 + 1);
    let extras = EXTRAS
        .iter()
        .filter(|&&(k, a)| option_ok(k, cfg[a]))
        .map(|&(k, a)| (k.to_string(), cfg[a] as u16))
        .collect();
    Settings {
        rate_idx,
        dpi_count,
        // `cfg_sane` refuses a stored stage beyond the count; KEEP would leave it as it is
        active_stage: if cfg[C_STAGE] < dpi_count { cfg[C_STAGE] + 1 } else { KEEP },
        dpi,
        scroll_reversed: false,
        debounce_ms: cfg[C_DEBOUNCE],
        extras,
    }
}

/// Config and DPI table with `new` written in; only what differs from `parse(cfg, table)` is touched, every other
/// byte is kept from the read. A changed stage gets the new X; Y follows when X and Y were equal, else Y is kept
/// (the Hub's instant DPI keeps Y: `{...e,dpi:t.value,dpiY:r.dpiY?.[n]??t.value}`).
pub fn patch(
    cfg: &[u8; CFG],
    table: &[u8; TABLE],
    wireless: bool,
    new: &Settings,
) -> Result<([u8; CFG], [u8; TABLE]), String> {
    let cur = parse(cfg, table, wireless);
    let (mut c, mut t) = (*cfg, *table);
    // rate: 0 (KEEP) keeps the stored byte; 1..4 is a pick, compared with the STORED code (which may be unknown)
    if new.rate_idx != KEEP {
        let hz = *CAPS.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        // wireless -> reportRate, cable -> usbReportRate (`n_=(e,t)=>{e.wirelessConnected?e.reportRate=t:e.usbReportRate=t}`)
        c[if wireless { C_RATE } else { C_USB_RATE }] = (1000 / hz) as u8;
    }
    // stage: 0 (KEEP) keeps the stored byte; 1..count is a pick, compared with the STORED stage
    if new.active_stage != KEEP {
        if !(1..=cur.dpi_count).contains(&new.active_stage) {
            return Err(format!("stage aktif harus 1..{}", cur.dpi_count));
        }
        if cfg[C_STAGE] != new.active_stage - 1 {
            c[C_STAGE] = new.active_stage - 1;
        }
    }
    for n in 0..cur.dpi_count as usize {
        if new.dpi[n] == cur.dpi[n] {
            continue;
        }
        let d = new.dpi[n];
        if !(DPI_MIN..=DPI_MAX).contains(&d) || d % DPI_STEP != 0 {
            return Err(format!("DPI stage {} harus {DPI_MIN}..{DPI_MAX} kelipatan {DPI_STEP}", n + 1));
        }
        let s = &mut t[n * 6..n * 6 + 3];
        let (x, y) = decode_raw(s);
        let y = if x == y { d } else { y.clamp(DPI_MIN as u32, DPI_MAX as u32) as u16 };
        s.copy_from_slice(&encode_stage(d, y));
    }
    if new.debounce_ms != cur.debounce_ms {
        return Err("Debounce mouse ini belum bisa diubah dari Wispmouse.".into());
    }
    for &(k, a) in EXTRAS {
        if let Some(&v) = new.extras.get(k) {
            if cur.extras.get(k) != Some(&v) {
                if v > 255 || !option_ok(k, v as u8) {
                    return Err(format!("nilai {v} tidak valid untuk {k}"));
                }
                c[a] = v as u8;
            }
        }
    }
    Ok((c, t))
}

/// `new` for `check_settings`, which wants a stage 1..count and a rate: `KEEP` (0) keeps the stored value, so a
/// valid one stands in for it, only for the check (`patch` handles KEEP itself).
fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    s
}

/// The two write frames of an apply (the Hub's `writeStages`: WR_DPI, then WR_CFG). Both are checked against the
/// whitelist before either is sent, so a refused config never leaves the DPI table written on its own.
pub fn write_frames(cfg: &[u8; CFG], table: &[u8; TABLE]) -> Result<[[u8; LEN]; 2], String> {
    let frames = [req_write_dpi(table), req_write_cfg(cfg)];
    match frames.iter().find(|f| !allowed(f)) {
        Some(f) => Err(format!("frame {:02X?} tidak ada di whitelist IRIS v2", &f[..3])),
        None => Ok(frames),
    }
}

/// The bytes the read-back must show after a write: the fields we may change, and the DPI bytes of every stage
/// (like the Hub's `Vh`, which compares bytes [i*6], [i*6+1], [i*6+2]).
fn same_settings(a: (&[u8; CFG], &[u8; TABLE]), b: (&[u8; CFG], &[u8; TABLE])) -> bool {
    let fields = [C_RATE, C_USB_RATE, C_COUNT, C_STAGE, C_DEBOUNCE];
    fields.iter().chain(EXTRAS.iter().map(|(_, o)| o)).all(|&o| a.0[o] == b.0[o])
        && (0..STAGES).all(|n| a.1[n * 6..n * 6 + 3] == b.1[n * 6..n * 6 + 3])
}

/// A notification frame (`0x12`, code in byte 2, `hg`).
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// 0-based stage (`case Oh.DPI_STAGE:return{kind:\`dpiStage\`,stage:t[0]}`)
    Stage(u8),
    /// `case Oh.POWER:return{kind:\`power\`,percent:t[0],charging:!t[1]&&!!t[2]}`
    Power(Battery),
    /// The mouse left the dongle (`case Oh.DETACHED`), the Hub drops the connection on any such frame.
    Detached,
}

pub fn parse_note(d: &[u8]) -> Option<Note> {
    if d.len() < 6 || d[0] != NOTIFY {
        return None;
    }
    match d[2] {
        N_STAGE => Some(Note::Stage(d[3])),
        // 0 % is no reading (percent None), as in `parse_info`
        N_POWER => Some(Note::Power(Battery { percent: (1..=100).contains(&d[3]).then_some(d[3]), charging: d[4] == 0 && d[5] != 0, ..Battery::now() })),
        N_DETACHED => Some(Note::Detached),
        _ => None,
    }
}

// ---------- driver ----------

/// What the mouse holds, as just read.
#[derive(Clone)]
struct Held {
    wireless: bool,
    cfg: [u8; CFG],
    table: [u8; TABLE],
    records: [u8; BUTTONS],
}

impl Held {
    /// State from it; true when that changed the buttons or the light the window showed.
    fn show(&self, s: &mut State) -> bool {
        let set = parse(&self.cfg, &self.table, self.wireless);
        let light = Some(parse_light(&self.cfg, &self.table, set.dpi_count));
        let buttons = Some(decode_buttons(&self.records));
        let changed = s.light != light || s.buttons != buttons;
        s.settings = Some(set);
        s.light = light;
        s.buttons = buttons;
        s.responding = true;
        changed
    }
}

/// Waits; not in tests, where the mouse is in memory.
fn pause(d: Duration) {
    if !cfg!(test) {
        sleep(d);
    }
}

#[derive(Default)]
pub struct IrisV2 {
    dev: Option<hid::Device>,
    dongle: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Notifications that came in while waiting for a reply.
    notes: Vec<Note>,
    /// A write or read-back was not answered: State may be older than the mouse; read it again from then on.
    resync: Option<Instant>,
    /// Config and button blocks as last read: what a write must leave alone.
    held_cfg: Option<[u8; CFG]>,
    held_buttons: Option<[u8; BUTTONS]>,
    /// The one frame `write_held` may send next to the whitelist to undo a write: a block exactly as the mouse had it.
    undo_frame: Option<[u8; LEN]>,
    /// What the mouse held was saved since it was opened.
    saved: bool,
    /// Macro events the mouse took per slot since it was opened (empty = not known; it has no macro read command).
    sent: [Vec<MacroEvent>; MACRO_SLOTS],
    /// A mouse in memory instead of a device, so the whole write order can be tested.
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

/// A battery reading with the cable folded into charging and, when it has no percent, the last known one kept.
fn with_state(mut b: Battery, st: &crate::device::State) -> Battery {
    b.charging |= st.cable;
    b.keep(st.battery.as_ref())
}

fn scan() -> (bool, bool) {
    (hid::present(VID, PID_DONGLE), hid::present(VID, PID_WIRED))
}

impl IrisV2 {
    /// Reads what is already queued (no waiting): notifications are kept, stale replies dropped. The Hub only
    /// matches replies to a request that is pending (`Fd.handle`), so an old reply must not answer a new request.
    fn drain(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 128];
        for _ in 0..MAX_QUEUED {
            let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
            let n = dev.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if let Some(note) = parse_note(&buf[1..n.max(1)]) {
                self.notes.push(note);
            }
        }
        Ok(())
    }

    /// Sends one whitelisted frame and waits for the reply with the same opcode.
    /// Returns the reply data without the report ID ([op, len, status, payload..]) and how many bytes came in.
    /// `(tries, timeout)`: FULL for the Hub's waits, QUICK for the battery probe.
    fn request_with(&mut self, f: &[u8; LEN], (tries, wait): (u32, Duration)) -> Result<([u8; LEN - 1], usize), String> {
        #[cfg(test)]
        if self.sim.is_some() {
            self.send(f)?;
            return self.sim.as_mut().and_then(|s| s.reply.take()).map(|r| (r, LEN - 1)).ok_or("mouse tidak menjawab".into());
        }
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120)); // `P=async(e,t=2,n=120)=>..`
            }
            self.drain()?;
            self.send(f)?;
            let end = Instant::now() + wait;
            let mut buf = [0u8; 128];
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                // input report: ID byte first (its value is not checked, like the Hub), then the data
                let d = &buf[1..n.max(1)];
                if let Some(note) = parse_note(d) {
                    self.notes.push(note);
                } else if d.first() == Some(&f[1]) {
                    let got = d.len().min(LEN - 1);
                    let mut out = [0u8; LEN - 1];
                    out[..got].copy_from_slice(&d[..got]);
                    return Ok((out, got));
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// The whitelist for the mouse as it was last read: `allowed`, plus the bytes a config or button write must keep.
    fn permitted(&self, f: &[u8; LEN]) -> bool {
        if self.undo_frame.as_ref() == Some(f) {
            return true;
        }
        match f[1] {
            WR_BTN => {
                let shape = f[0] == RID && f[2] as usize == BUTTONS && f[3 + BUTTONS..].iter().all(|&b| b == 0);
                shape && self.held_buttons.is_some_and(|h| buttons_ok(&f[3..3 + BUTTONS], &h))
            }
            WR_CFG => allowed(f) && self.held_cfg.is_some_and(|h| cfg_ok(&f[3..3 + CFG], &h)),
            _ => allowed(f),
        }
    }

    /// Sends one whitelisted frame without waiting for a reply (the Hub's `send`), then the Hub's 100 ms pause.
    fn send(&mut self, f: &[u8; LEN]) -> Result<(), String> {
        if !self.permitted(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist IRIS v2", &f[..3]));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.take(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.write_report(RID, &f[1..])?;
        sleep(AFTER_SEND);
        Ok(())
    }

    /// A request whose reply must hold at least `need` payload bytes (a short report would read as zeros).
    fn request_payload(&mut self, f: &[u8; LEN], need: usize) -> Result<[u8; LEN - 1], String> {
        self.request_payload_with(f, need, FULL)
    }

    fn request_payload_with(&mut self, f: &[u8; LEN], need: usize, t: (u32, Duration)) -> Result<[u8; LEN - 1], String> {
        let (r, got) = self.request_with(f, t)?;
        if got < 3 + need {
            return Err(format!("jawaban mouse terlalu pendek ({got} byte)"));
        }
        Ok(r)
    }

    fn read_info(&mut self, cx: &Ctx, t: (u32, Duration)) -> Result<Info, String> {
        let r = self.request_payload_with(&req_info(), INFO_LEN, t)?;
        // p16 (talking through the dongle) is re-read before every write: it picks the rate byte
        let st = cx.state();
        let mut info = parse_info(&r[3..], st.cable);
        info.battery = with_state(info.battery, &st);
        Ok(info)
    }

    /// A pending re-read (after an unanswered write / read-back) when due; again after RESYNC_EVERY if not answered.
    fn resync_due(&mut self, cx: &Ctx) {
        if !self.resync.is_some_and(|t| Instant::now() >= t) {
            return;
        }
        let read = self.read_info(cx, QUICK).and_then(|i| self.read_held(i.wireless));
        match read {
            Ok(h) if !self.dongle || h.wireless => {
                // read by itself, not changed by the user just now: no popup
                cx.update_event(
                    |s| {
                        h.show(s);
                    },
                    Event::Reread,
                );
                self.resync = None;
            }
            _ => self.resync = Some(Instant::now() + RESYNC_EVERY),
        }
    }

    fn read_buttons(&mut self) -> Result<[u8; BUTTONS], String> {
        let r = self.request_payload(&req_read_buttons(), BUTTONS)?;
        let mut b = [0u8; BUTTONS];
        b.copy_from_slice(&r[3..3 + BUTTONS]);
        self.held_buttons = Some(b);
        Ok(b)
    }

    /// Buttons, config and DPI table, in the order of `readAll`.
    fn read_held(&mut self, wireless: bool) -> Result<Held, String> {
        pause(BETWEEN_READS);
        let records = self.read_buttons()?;
        pause(BETWEEN_READS);
        let (cfg, table) = self.read_blocks()?;
        Ok(Held { wireless, cfg, table, records })
    }

    /// The mouse as it is now, for a write of light, buttons or macros. When it is not what the window shows (changed
    /// in the Hub, or State is older after an unanswered write), State is set from it and the user applies again.
    fn fresh(&mut self, cx: &Ctx) -> Result<Held, String> {
        let info = self.read_info(cx, FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        if self.dongle && !info.wireless {
            return Err(OFF.into());
        }
        let held = self.read_held(info.wireless).map_err(|e| format!("baca setting gagal: {e}"))?;
        let mut changed = false;
        cx.update(|s| changed = held.show(s));
        if self.resync.take().is_some() || changed {
            return Err(STALE.into());
        }
        Ok(held)
    }

    /// Saves what the mouse holds before the first write of light, buttons or macros since it was opened. Files are
    /// never replaced, and the same content is not saved twice. No file, no write. Macros cannot be read, so they are
    /// not in it.
    fn backup(&mut self, held: &Held) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let config = CONFIG_DIR.get();
        #[cfg(test)]
        let config = self.sim.as_ref().map(|s| &s.dir).or(config);
        let dir = config.ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let blocks = serde_json::json!({ "config": hex(&held.cfg), "dpi": hex(&held.table), "buttons": hex(&held.records) });
        let name = format!("{}-profilx-setting-", CAPS.id);
        let same = |p: std::path::PathBuf| {
            let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            old.is_some_and(|o| o["blocks"] == blocks)
        };
        let had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        if !had.filter(|e| e.file_name().to_string_lossy().starts_with(&name)).any(|e| same(e.path())) {
            let now = crate::history::now();
            let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
            let file = serde_json::json!({ "mouse": CAPS.id, "profile": "x", "time": now, "blocks": blocks });
            std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
            let tmp = path.with_extension("tmp");
            std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))?;
        }
        self.saved = true;
        Ok(())
    }

    /// Saves what the mouse holds, sends `frames` (all checked before the first one goes out) and reads back, once more
    /// after 300 ms, until it is `done`. When that fails the `old` blocks are put back, best effort: a mouse that
    /// stopped answering keeps what it has. State is always what was read last.
    fn write_held(
        &mut self,
        cx: &Ctx,
        held: &Held,
        frames: &[[u8; LEN]],
        old: &[[u8; LEN]],
        done: impl Fn(&Held) -> bool,
    ) -> Result<(), String> {
        if let Some(f) = frames.iter().find(|f| !self.permitted(f)) {
            return Err(format!("frame {:02X?} tidak ada di whitelist IRIS v2", &f[..3]));
        }
        self.backup(held)?;
        let mut r = frames.iter().try_for_each(|f| {
            self.send(f)?;
            pause(AFTER_SEND);
            Ok(())
        });
        r = r.map_err(|e: String| format!("tulis setting gagal: {e}"));
        let mut after = self.read_held(held.wireless);
        if r.is_ok() && !after.as_ref().is_ok_and(&done) {
            pause(Duration::from_millis(300));
            after = self.read_held(held.wireless);
        }
        r = r.and(match &after {
            Ok(h) if done(h) => Ok(()),
            Ok(_) => Err("read-back tidak cocok dengan yang ditulis".into()),
            Err(e) => Err(format!("read-back gagal: {e}")),
        });
        if r.is_err() {
            for f in old {
                self.undo_frame = Some(*f);
                let ok = self.send(f).is_ok();
                self.undo_frame = None;
                if !ok {
                    break;
                }
                pause(AFTER_SEND);
            }
            after = self.read_held(held.wireless);
        }
        match after {
            Ok(h) => cx.update(|s| {
                h.show(s);
                s.error = None;
            }),
            Err(_) => self.resync = Some(Instant::now()),
        }
        self.handle_notes(cx);
        r
    }

    /// Config and DPI table, as `readAll` reads them (RD_CFG with the sanity check, then RD_DPI).
    fn read_blocks(&mut self) -> Result<([u8; CFG], [u8; TABLE]), String> {
        let mut cfg = [0u8; CFG];
        let mut ok = false;
        for _ in 0..2 {
            let r = self.request_payload(&req_read_cfg(), CFG)?;
            cfg.copy_from_slice(&r[3..3 + CFG]);
            if cfg_sane(&cfg) {
                ok = true;
                break;
            }
            pause(Duration::from_millis(120));
        }
        if !ok {
            return Err("blok setting dari mouse tidak masuk akal".into());
        }
        self.held_cfg = Some(cfg);
        pause(BETWEEN_READS);
        let r = self.request_payload(&req_read_dpi(), TABLE)?;
        let mut table = [0u8; TABLE];
        table.copy_from_slice(&r[3..3 + TABLE]);
        Ok((cfg, table))
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn handle_notes(&mut self, cx: &Ctx) {
        for note in std::mem::take(&mut self.notes) {
            match note {
                Note::Stage(s) => {
                    let Some(count) = cx.state().settings.map(|s| s.dpi_count) else { continue };
                    let stage = s.saturating_add(1);
                    if stage > count {
                        // a stage the mouse does not use: nothing selected (KEEP), no popup
                        cx.update(|st| {
                            if let Some(set) = st.settings.as_mut() {
                                set.active_stage = KEEP;
                            }
                            st.responding = true;
                        });
                        continue;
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
                Note::Power(b) => cx.update(|s| s.battery = Some(with_state(b, s))),
                Note::Detached => cx.update(|s| s.responding = false),
            }
        }
    }
}

impl Driver for IrisV2 {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = scan();
        if !dongle && !cable {
            return Connect::Absent;
        }
        // cable first: it reaches the mouse directly even while the dongle is plugged in
        let mut last_err = None;
        for (pid, is_dongle) in [(PID_WIRED, false), (PID_DONGLE, true)] {
            let Some(path) = hid::find_collection(VID, pid, None, USAGE_PAGE, None) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.dongle = is_dongle;
                    self.present = (dongle, cable);
                    self.notes.clear();
                    self.resync = None;
                    self.held_cfg = None;
                    self.held_buttons = None;
                    self.saved = false;
                    self.sent = Default::default();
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
                // the id is plugged in (no other driver has VID 363C) but its config collection is not there
                cx.update(|s| s.error = Some(NO_CONFIG.into()));
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        let info = match self.read_info(cx, FULL) {
            Ok(i) => i,
            Err(_) => {
                cx.update(|s| s.responding = false);
                return;
            }
        };
        // through the dongle with the mouse off / asleep: nothing more to read
        if self.dongle && !info.wireless {
            cx.update(|s| s.responding = false);
            return;
        }
        let held = match self.read_held(info.wireless) {
            Ok(h) => h,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        let dongle = self.dongle;
        cx.update(|s| {
            s.firmware = Some(Firmware {
                name: format!("IRIS v2 NearLink v{}", info.mouse),
                receiver: if dongle { info.receiver.clone() } else { String::new() },
                mouse: info.mouse.clone(),
                model: CAPS.models[0].into(),
                max_dpi: DPI_MAX,
            });
            s.battery = Some(info.battery.clone());
            held.show(s);
            s.error = None;
        });
        self.resync = None;
    }

    /// Battery / wake-up tick: one short try.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let info = self.read_info(cx, QUICK).ok()?;
        (!self.dongle || info.wireless).then_some(info.battery)
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 128];
        // bounded, so a device that never stops sending cannot keep the worker here
        for _ in 0..MAX_QUEUED {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(note) = parse_note(&buf[1..n.max(1)]) {
                        self.notes.push(note);
                    }
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        self.handle_notes(cx);
        self.resync_due(cx);
    }

    /// What the mouse has now, before a change from the window: the DPI button, the Hub or a write that was not answered
    /// may have left State older. Buttons and light are only shown again after such a write; otherwise their own apply
    /// must still notice that they changed (`fresh`).
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let fail = |e: String| format!("baca setting gagal, tidak ada yang ditulis: {e}");
        let info = self.read_info(cx, FULL).map_err(fail)?;
        if self.dongle && !info.wireless {
            return Err(OFF.into());
        }
        pause(BETWEEN_READS);
        let (cfg, table) = self.read_blocks().map_err(fail)?;
        let mut held = None;
        if self.resync.is_some() {
            pause(BETWEEN_READS);
            let records = self.read_buttons().map_err(fail)?;
            held = Some(Held { wireless: info.wireless, cfg, table, records });
            self.resync = None;
        }
        cx.update_event(
            |s| {
                match &held {
                    Some(h) => {
                        h.show(s);
                    }
                    None => s.settings = Some(parse(&cfg, &table, info.wireless)),
                }
                s.responding = true;
            },
            Event::Reread,
        );
        // a DPI button pressed while reading is newer than the config block
        self.handle_notes(cx);
        Ok(cx.state().settings)
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        // always start from what the mouse holds now (and which rate byte is in use)
        let info = self.read_info(cx, FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        if self.dongle && !info.wireless {
            return Err(OFF.into());
        }
        pause(BETWEEN_READS);
        let (cfg, table) = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse(&cfg, &table, info.wireless);
        // `new` was built from State: after an unanswered write it may be older than the mouse, so nothing is
        // written on top of it; State is set from this read and the user applies again
        if self.resync.is_some() {
            // buttons and light too: the unanswered write may have been one of those
            pause(BETWEEN_READS);
            let records = self.read_buttons().map_err(|e| format!("baca setting gagal: {e}"))?;
            cx.update(|s| {
                Held { wireless: info.wireless, cfg, table, records }.show(s);
            });
            self.resync = None;
            return Err(STALE.into());
        }
        check_settings(&CAPS, DPI_MAX, &for_check(&new), &cur)?;
        let (want_cfg, want_table) = patch(&cfg, &table, info.wireless, &new)?;
        if want_cfg == cfg && want_table == table {
            cx.update(|s| s.settings = Some(cur));
            return Ok(());
        }
        // both frames pass the whitelist before either is sent (a refused WR_CFG must not follow a sent WR_DPI)
        let [wr_dpi, wr_cfg] = write_frames(&want_cfg, &want_table).map_err(|e| format!("tulis setting gagal: {e}"))?;
        // the Hub's writeStages: WR_DPI, extra 100 ms, WR_CFG, read back; 2 attempts. A send or read-back that
        // fails after WR_DPI may leave a partial write: State is marked for a re-read before the error goes out.
        let mut last = (cfg, table);
        let mut ok = false;
        for _ in 0..2 {
            let r = (|| -> Result<([u8; CFG], [u8; TABLE]), String> {
                self.send(&wr_dpi).map_err(|e| format!("tulis setting gagal: {e}"))?;
                pause(AFTER_SEND);
                self.send(&wr_cfg).map_err(|e| format!("tulis setting gagal: {e}"))?;
                self.read_blocks().map_err(|e| format!("read-back gagal: {e}"))
            })();
            last = r.inspect_err(|_| self.resync = Some(Instant::now()))?;
            if same_settings((&last.0, &last.1), (&want_cfg, &want_table)) {
                ok = true;
                break;
            }
        }
        let set = parse(&last.0, &last.1, info.wireless);
        cx.update(|s| {
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        self.handle_notes(cx);
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }

    /// The Hub's order: DPI table (the colours), config, RGB; only what changes.
    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let held = self.fresh(cx)?;
        let stages = parse(&held.cfg, &held.table, held.wireless).dpi_count;
        let (cfg, table) = patch_light(&held.cfg, &held.table, stages, new)?;
        let (mut frames, mut old) = (Vec::new(), Vec::new());
        if table != held.table {
            frames.push(req_write_dpi(&table));
            old.push(req_write_dpi(&held.table));
        }
        if cfg != held.cfg {
            frames.extend([req_write_cfg(&cfg), req_rgb(&cfg)]);
            old.push(req_write_cfg(&held.cfg));
            // an effect the Hub does not offer comes back with the config alone
            old.extend(Some(req_rgb(&held.cfg)).filter(allowed));
        }
        if frames.is_empty() {
            return Ok(());
        }
        self.write_held(cx, &held, &frames, &old, |h| h.table == table && h.cfg[C_EFFECT..] == cfg[C_EFFECT..])
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let held = self.fresh(cx)?;
        let records = patch_buttons(&held.records, &new)?;
        if records == held.records {
            return Ok(());
        }
        // a macro button needs a macro in the mouse: one sent since it was opened, or one a button plays already
        let cur = decode_buttons(&held.records);
        let plays = |slot: u8| cur.iter().any(|b| b[0] == 0x70 && b[1] == slot);
        if new.iter().any(|b| b[0] == 0x70 && !plays(b[1]) && self.sent[b[1] as usize].is_empty()) {
            return Err("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.".into());
        }
        self.write_held(cx, &held, &[req_write_buttons(&records)], &[req_write_buttons(&held.records)], |h| h.records == records)
    }

    /// Every given slot is written, as in the Hub: what a slot holds cannot be read. One in `keep` is never written:
    /// it is fine when this very macro was sent to it since the mouse was opened, else nothing is written at all.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        let mut todo = Vec::new();
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            // refuse a bad macro before anything is read or written
            let frames = macro_frames(slot, &m.events)?;
            if !keep.contains(&(slot as u8)) {
                todo.push((slot, &m.events, frames));
            } else if self.sent[slot] != m.events {
                return Err(format!(
                    "Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.",
                    slot + 1
                ));
            }
        }
        if todo.is_empty() {
            return Ok(());
        }
        let held = self.fresh(cx)?;
        self.backup(&held)?;
        for (slot, events, frames) in todo {
            self.sent[slot].clear();
            for f in &frames {
                // no answer is only a warning in the Hub; here the macro then does not count as saved
                let (r, _) = self.request_with(f, MACRO_ACK).map_err(|e| format!("simpan macro gagal: {e}"))?;
                if r[2] != 0 {
                    return Err(format!("simpan macro gagal: mouse menolak macro {}", slot + 1));
                }
            }
            self.sent[slot] = events.clone();
        }
        pause(AFTER_SEND);
        self.handle_notes(cx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Hub defaults (`i_=[400,800,1200,1600,2400,3200,5e3,8e3]`, colours `a_`) as the table `Bh` builds.
    fn default_table() -> [u8; TABLE] {
        let dpi = [400, 800, 1200, 1600, 2400, 3200, 5000, 8000];
        let rgb = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [0, 255, 255], [255, 0, 255], [255, 165, 0], [128, 0, 128]];
        let mut t = [0u8; TABLE];
        for n in 0..STAGES {
            t[n * 6..n * 6 + 3].copy_from_slice(&encode_stage(dpi[n], dpi[n]));
            t[n * 6 + 3..n * 6 + 6].copy_from_slice(&rgb[n]);
        }
        t
    }

    /// A config with odd values in every byte the Hub does not map (they must survive every write).
    fn sample_cfg() -> [u8; CFG] {
        let mut c = [0u8; CFG];
        c.copy_from_slice(&[
            1, 1, 8, 2, 0xAA, 0xBB, 1, 8, 1, 0xCC, 1, 2, 0xD1, 0xD2, 0xD3, 0, 0xE0, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6,
            0xE7, 0xE8, 12, 0xF0, 1, 128, 3,
        ]);
        c
    }

    /// Frames byte for byte as the Hub builds them (`Ah` + `sendReport(11,..)`), recomputed by hand from `Ah`,
    /// `Lh`/`Bh` and `Xh`/`Zh`.
    #[test]
    fn frames_match_official() {
        let zeros = |f: &[u8; LEN], from: usize| f[from..].iter().all(|&b| b == 0);
        for (f, h) in [(req_info(), "0B 13 00"), (req_read_cfg(), "0B 17 00"), (req_read_dpi(), "0B 19 00")] {
            assert_eq!(hex(&f[..3]), h);
            assert!(zeros(&f, 3) && allowed(&f));
        }
        // WR_DPI with the Hub's default stages: `writeDpiTable(e){return this.send(Dh.WR_DPI,Bh(e))}`
        let f = req_write_dpi(&default_table());
        assert_eq!(
            hex(&f[..51]),
            "0B 1A 30 07 07 00 FF 00 00 0F 0F 00 00 FF 00 17 17 00 00 00 FF 1F 1F 00 FF FF 00 2F 2F 00 00 FF FF \
             3F 3F 00 FF 00 FF 63 63 00 FF A5 00 9F 9F 00 80 00 80"
        );
        assert!(zeros(&f, 51) && allowed(&f));
        // WR_CFG: `Zh(Xh(raw))` gives raw back, LOD 2 changes byte 6 only
        let mut c = sample_cfg();
        c[C_LOD] = 2;
        let f = req_write_cfg(&c);
        assert_eq!(
            hex(&f[..33]),
            "0B 18 1E 01 01 08 02 AA BB 02 08 01 CC 01 02 D1 D2 D3 00 E0 E1 E2 E3 E4 E5 E6 E7 E8 0C F0 01 80 03"
        );
        assert!(zeros(&f, 33) && allowed(&f));
    }

    /// `Lh` examples (recomputed): 800 -> 0F 0F 00, 12850 -> 00 00 44, 26000 -> 07 07 88.
    #[test]
    fn dpi_encoding() {
        let cases: &[(u16, u16, [u8; 3])] = &[
            (50, 50, [0x00, 0x00, 0x00]),
            (400, 400, [0x07, 0x07, 0x00]),
            (800, 800, [0x0F, 0x0F, 0x00]),
            (12800, 12800, [0xFF, 0xFF, 0x00]),
            (12850, 12850, [0x00, 0x00, 0x44]),
            (26000, 26000, [0x07, 0x07, 0x88]),
            (1600, 800, [0x1F, 0x0F, 0x00]),
            (26000, 400, [0x07, 0x07, 0x80]),
        ];
        for &(x, y, b) in cases {
            assert_eq!(encode_stage(x, y), b, "{x}/{y}");
            assert_eq!(decode_stage(&b), Some((x, y)), "{x}/{y}");
        }
        // stray ext bits or above 26000: not something the Hub would write
        assert_eq!(decode_stage(&[0x07, 0x07, 0x89]), None);
        assert_eq!(decode_stage(&[0x08, 0x08, 0x88]), None);
        assert_eq!(decode_stage(&[0xFF, 0xFF, 0xFF]), None);
    }

    #[test]
    fn whitelist() {
        // never: RESET (0B 30 01 FF), DFU, DPI_STAGE, combo, sleep, macro run, unknown opcodes; WR_BTN, MACRO and RGB
        // not without their data
        for op in [0x12, 0x14, 0x16, 0x1B, 0x1C, 0x1D, 0x1E, 0x20, 0x21, 0x22, 0x28, 0x30, 0xEF, 0x00, 0xFF] {
            assert!(!allowed(&frame(op, &[])), "op {op:02X}");
        }
        assert!(!allowed(&frame(0x30, &[0xFF])));
        assert!(!allowed(&frame(0x22, &[1, 0])));
        // reads carry no payload, padding stays zero, report ID 11 only
        assert!(!allowed(&frame(INFO, &[0])));
        let mut f = req_info();
        f[63] = 1;
        assert!(!allowed(&f));
        let mut f = req_info();
        f[0] = 8;
        assert!(!allowed(&f));
        // WR_CFG: only the Hub's rates (no 0, 2000/4000/8000-style codes), sane count/stage/debounce, option values
        let good = sample_cfg();
        assert!(allowed(&req_write_cfg(&good)));
        let bad = |o: usize, v: u8| {
            let mut c = good;
            c[o] = v;
            !allowed(&req_write_cfg(&c))
        };
        for v in [0, 3, 16, 32, 64, 0x80] {
            assert!(bad(C_RATE, v) && bad(C_USB_RATE, v), "rate code {v}");
        }
        assert!(bad(C_COUNT, 0) && bad(C_COUNT, 9) && bad(C_STAGE, 8) && bad(C_DEBOUNCE, 101));
        assert!(bad(C_LOD, 3) && bad(C_MOTION_SYNC, 2) && bad(C_RIPPLE, 3) && bad(C_PERF, 2) && bad(C_SLEEP, 2));
        assert!(!allowed(&frame(WR_CFG, &good[..29])));
        // WR_DPI: all 8 stages valid, full length
        let mut t = default_table();
        assert!(allowed(&req_write_dpi(&t)));
        t[7 * 6..7 * 6 + 3].copy_from_slice(&[0x08, 0x08, 0x88]); // 26050
        assert!(!allowed(&req_write_dpi(&t)));
        assert!(!allowed(&frame(WR_DPI, &default_table()[..42])));
    }

    #[test]
    fn read_modify_write() {
        let (cfg, table) = (sample_cfg(), default_table());
        // over the cable: usbReportRate (byte 1); 8 stages, stage byte 2 -> stage 3
        let s = parse(&cfg, &table, false);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 8, 3, 8));
        assert_eq!(s.dpi, [400, 800, 1200, 1600, 2400, 3200, 5000, 8000]);
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("performance"), Some(&0), "wire 0 = performance mode on");
        assert_eq!(s.extras.get("sleep"), Some(&12));
        // unchanged settings write nothing
        assert_eq!(patch(&cfg, &table, false, &s).unwrap(), (cfg, table));
        // stage 2 -> 1600 (X = Y, so both), performance off, stage 1: only those bytes
        let mut n = s.clone();
        n.dpi[1] = 1600;
        n.active_stage = 1;
        n.extras.insert("performance".into(), 1);
        let (c, t) = patch(&cfg, &table, false, &n).unwrap();
        assert_eq!(
            hex(&req_write_cfg(&c)[..33]),
            "0B 18 1E 01 01 08 00 AA BB 01 08 01 CC 01 02 D1 D2 D3 01 E0 E1 E2 E3 E4 E5 E6 E7 E8 0C F0 01 80 03"
        );
        assert_eq!(hex(&t[6..12]), "1F 1F 00 00 FF 00");
        assert_eq!(t[..6], table[..6]);
        assert_eq!(t[12..], table[12..], "stages 3-8 untouched");
        assert!(allowed(&req_write_cfg(&c)) && allowed(&req_write_dpi(&t)));
        // X != Y: only X changes, Y kept like the Hub's instant DPI
        let mut xy = table;
        xy[0..3].copy_from_slice(&encode_stage(400, 800));
        let mut m = parse(&cfg, &xy, false);
        m.dpi[0] = 1600;
        assert_eq!(patch(&cfg, &xy, false, &m).unwrap().1[0..3], encode_stage(1600, 800));
        // polling: cable -> byte 1, wireless -> byte 0 (125 Hz = 8, 500 Hz = 2)
        let mut r = s.clone();
        r.rate_idx = 1;
        assert_eq!(hex(&req_write_cfg(&patch(&cfg, &table, false, &r).unwrap().0)[3..6]), "01 08 08");
        r.rate_idx = 3;
        assert_eq!(hex(&req_write_cfg(&patch(&cfg, &table, true, &r).unwrap().0)[3..6]), "02 01 08");
        // debounce is never written
        let mut d = s.clone();
        d.debounce_ms = 4;
        assert!(patch(&cfg, &table, false, &d).is_err());
    }

    #[test]
    fn fewer_stages_and_odd_values() {
        let mut cfg = sample_cfg();
        cfg[C_COUNT] = 4;
        cfg[C_STAGE] = 3;
        cfg[C_USB_RATE] = 0x40; // unknown code
        cfg[C_RIPPLE] = 7; // not a Hub option
        let s = parse(&cfg, &default_table(), false);
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (4, 4, KEEP), "an unknown rate code is KEEP");
        assert_eq!(s.dpi, crate::protocol::stages([400, 800, 1200, 1600, 0, 0]));
        assert!(!s.extras.contains_key("ripple"), "invalid stored value is left out, never written");
        // stage 8 of 8
        let mut c8 = sample_cfg();
        c8[C_STAGE] = 7;
        let s8 = parse(&c8, &default_table(), false);
        assert_eq!(s8.active_stage, 8);
        assert_eq!(patch(&c8, &default_table(), false, &s8).unwrap().0, c8);
    }

    /// Stages 7 and 8 are read, picked and changed like the others; KEEP leaves the stored stage alone.
    #[test]
    fn stages_7_and_8() {
        let table = default_table();
        for stored in [6u8, 7] {
            let mut cfg = sample_cfg();
            cfg[C_STAGE] = stored;
            let s = parse(&cfg, &table, false);
            assert_eq!((s.dpi_count, s.active_stage), (8, stored + 1));
            assert_eq!(patch(&cfg, &table, false, &s).unwrap(), (cfg, table));
            let mut d = s.clone();
            d.active_stage = KEEP;
            assert!(check_settings(&CAPS, DPI_MAX, &for_check(&d), &s).is_ok());
            assert!(check_settings(&CAPS, DPI_MAX, &d, &s).is_err(), "check_settings itself rejects 0");
            d.dpi[stored as usize] = 450;
            let (c, t) = patch(&cfg, &table, false, &d).unwrap();
            assert_eq!(c, cfg);
            let a = stored as usize * 6;
            assert_eq!((&t[..a], &t[a..a + 3], &t[a + 3..]), (&table[..a], &[8u8, 8, 0][..], &table[a + 3..]));
            assert!(allowed(&req_write_cfg(&c)) && allowed(&req_write_dpi(&t)));
            let mut p = s.clone();
            p.active_stage = 6;
            let mut want = cfg;
            want[C_STAGE] = 5;
            assert_eq!(patch(&cfg, &table, false, &p).unwrap(), (want, table));
            p.active_stage = 9;
            assert!(patch(&cfg, &table, false, &p).is_err());
        }
    }

    #[test]
    fn info_and_notes() {
        // INFO payload: p7/p8 receiver, p9/p10 mouse, p13 charging, p14 %, p16 wireless
        let mut p = [0u8; 60];
        p[7] = 0x0D;
        p[8] = 1;
        p[9] = 0x12;
        p[10] = 2;
        p[13] = 1;
        p[14] = 73;
        let i = parse_info(&p, false);
        assert_eq!((i.receiver.as_str(), i.mouse.as_str(), i.wireless), ("1.0.13", "2.1.2", false));
        assert_eq!(i.battery, Battery { percent: Some(73), charging: true, ..Battery::now() });
        p[16] = 1; // wireless: the Hub's flag is forced false
        assert_eq!(parse_info(&p, false).battery, Battery { percent: Some(73), charging: false, ..Battery::now() });
        p[16] = 0;
        p[14] = 100;
        assert!(!parse_info(&p, false).battery.charging);
        // on the cable it charges whatever the flag says, also at 100 % (so "full" / "unplug" can fire)
        assert_eq!(parse_info(&p, true).battery, Battery { percent: Some(100), charging: true, ..Battery::now() });
        p[13] = 0;
        assert!(parse_info(&p, true).battery.charging && !parse_info(&p, false).battery.charging);
        // 0 % is no reading
        p[14] = 0;
        assert_eq!(parse_info(&p, false).battery.percent, None);
        assert_eq!(parse_note(&[NOTIFY, 3, 0xC4, 0, 0, 1, 0, 0]), Some(Note::Power(Battery { percent: None, charging: true, ..Battery::now() })));
        // notifications
        let n = |code: u8, a: u8, b: u8, c: u8| [NOTIFY, 3, code, a, b, c, 0, 0];
        assert_eq!(parse_note(&n(0xC1, 2, 0, 0)), Some(Note::Stage(2)));
        assert_eq!(parse_note(&n(0xC4, 55, 0, 1)), Some(Note::Power(Battery { percent: Some(55), charging: true, ..Battery::now() })));
        assert_eq!(parse_note(&n(0xC4, 55, 1, 1)), Some(Note::Power(Battery { percent: Some(55), charging: false, ..Battery::now() })));
        assert_eq!(parse_note(&n(0xC7, 0, 0, 0)), Some(Note::Detached));
        assert_eq!(parse_note(&n(0xC2, 1, 0, 0)), None);
        assert_eq!(parse_note(&[INFO, 0, 0, 0, 0, 0]), None);
    }

    /// Notifications into State: stage clamps to the shown stages (a bogus 255 must not overflow), detach = not responding.
    #[test]
    fn notes_into_state() {
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let cx = Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) };
        let mut d = IrisV2::default();
        // no settings read yet: a stage note is ignored
        d.notes.push(Note::Stage(1));
        d.handle_notes(&cx);
        assert!(shared.lock().unwrap().settings.is_none());
        shared.lock().unwrap().settings = Some(parse(&sample_cfg(), &default_table(), false));
        // a stage the mouse does not have: KEEP
        for (s, want) in [(0u8, 1u8), (4, 5), (6, 7), (7, 8), (8, KEEP), (255, KEEP)] {
            d.notes.push(Note::Stage(s));
            d.handle_notes(&cx);
            assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, want, "note stage {s}");
        }
        assert!(shared.lock().unwrap().responding);
        d.notes.push(Note::Detached);
        d.handle_notes(&cx);
        assert!(!shared.lock().unwrap().responding);
    }

    /// A DPI-button note for a stage beyond the count sets KEEP without a stage popup; a used stage still pops up.
    #[test]
    fn stage_note_beyond_count() {
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let popups = Arc::new(Mutex::new(Vec::new()));
        let seen = popups.clone();
        let cx = Ctx {
            shared: shared.clone(),
            on_event: Box::new(move |_, e| {
                if let Event::DpiButton(n) = e {
                    seen.lock().unwrap().push(n);
                }
            }),
        };
        let mut cfg = sample_cfg();
        (cfg[C_COUNT], cfg[C_STAGE]) = (6, 0);
        shared.lock().unwrap().settings = Some(parse(&cfg, &default_table(), false));
        let mut d = IrisV2::default();
        d.notes.push(Note::Stage(7));
        d.handle_notes(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, KEEP);
        assert!(popups.lock().unwrap().is_empty());
        d.notes.push(Note::Stage(2));
        d.handle_notes(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, 3);
        assert_eq!(*popups.lock().unwrap(), vec![3]);
    }

    #[test]
    fn caps_are_safe() {
        assert!(!CAPS.verified && CAPS.settings && CAPS.battery && !CAPS.reset);
        let o = &CAPS.onboard;
        assert_eq!((o.macro_slots, o.macro_max_events, o.macro_max_count, o.profiles), (8, 70, 1, 0));
        assert!(!o.remappable.contains(&0), "the left button stays");
        assert!(CAPS.rates_hz.iter().all(|&r| r <= 1000));
        assert_eq!(CAPS.usb_ids, &[(0x363C, 0xEC05), (0x363C, 0xEC06)]);
    }

    #[test]
    fn quick_probe_timing() {
        // battery / wake-up probe: one short try; settings and the first read keep the Hub's 2 x 2 s
        assert_eq!(QUICK.0, 1);
        assert!(QUICK.1 >= Duration::from_millis(300) && QUICK.1 <= Duration::from_millis(500));
        assert_eq!(FULL, (2, Duration::from_millis(2000)));
    }

    /// An unknown polling code is KEEP: nothing selected, the stored byte kept unless a rate is picked; a pick is
    /// compared with the stored byte, so 1000 Hz over an unknown code is written.
    #[test]
    fn unknown_rate_is_keep() {
        let mut cfg = sample_cfg();
        let table = default_table();
        cfg[C_USB_RATE] = 0x40;
        let s = parse(&cfg, &table, false);
        assert_eq!(s.rate_idx, KEEP);
        assert!(check_settings(&CAPS, DPI_MAX, &for_check(&s), &s).is_ok());
        let (c, t) = patch(&cfg, &table, false, &s).unwrap();
        assert_eq!((c, t), (cfg, table), "KEEP writes nothing");
        let mut d = s.clone();
        d.dpi[0] = 1600;
        let (c, _) = patch(&cfg, &table, false, &d).unwrap();
        assert_eq!(c[C_USB_RATE], 0x40, "a DPI change keeps the unknown rate byte");
        // the config frame with that byte is refused, so neither frame goes out
        assert!(write_frames(&c, &table).is_err());
        d.rate_idx = 4;
        let (c, t) = patch(&cfg, &table, false, &d).unwrap();
        assert_eq!(c[C_USB_RATE], 1);
        assert!(write_frames(&c, &t).is_ok());
    }

    /// Both write frames are checked before either is sent: a config the whitelist refuses stops the DPI table too.
    #[test]
    fn write_frames_checked_together() {
        let cfg = sample_cfg();
        let table = default_table();
        let [dpi, c] = write_frames(&cfg, &table).unwrap();
        assert_eq!((dpi[1], c[1]), (WR_DPI, WR_CFG));
        let mut bad_cfg = cfg;
        bad_cfg[C_STAGE] = 9; // fails the Hub's sanity check
        assert!(write_frames(&bad_cfg, &table).is_err());
        let mut bad_table = table;
        bad_table[2] = 0x33; // stray ext bits
        assert!(write_frames(&cfg, &bad_table).is_err());
    }

    /// The cable charges and a reading without a percent keeps the last one (State and POWER notes).
    #[test]
    fn battery_with_state() {
        let mut st = crate::device::State { cable: true, ..Default::default() };
        st.battery = Some(Battery { percent: Some(64), charging: false, ..Battery::now() });
        assert_eq!(with_state(Battery { percent: None, charging: false, ..Battery::now() }, &st), Battery { percent: Some(64), charging: true, ..Battery::now() }.old());
        st.cable = false;
        assert_eq!(with_state(Battery { percent: Some(80), charging: false, ..Battery::now() }, &st), Battery { percent: Some(80), charging: false, ..Battery::now() });
    }

    /// A pending re-read (after an unanswered write) waits until due and backs off when not answered; apply_settings
    /// does not write on top of a stale State.
    #[test]
    fn resync_backs_off() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = IrisV2::default();
        d.resync = Some(Instant::now());
        d.resync_due(&cx); // no device: not answered
        assert!(d.resync.is_some_and(|t| t > Instant::now() + RESYNC_EVERY - Duration::from_secs(1)));
        assert!(cx.state().settings.is_none());
    }

    // ---------- buttons, macros, light ----------

    /// The Hub's stock buttons (`eg=[[1,1,0],[1,4,0],[1,2,0],[1,8,0],[1,16,0],[2,1,0]]`: left, middle, right, ..).
    const STOCK: [u8; BUTTONS] = [1, 1, 0, 1, 4, 0, 1, 2, 0, 1, 8, 0, 1, 16, 0, 2, 1, 0];

    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Key, code, down, delay }
    }
    fn click(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Mouse, code, down, delay }
    }
    fn events(n: usize) -> Vec<MacroEvent> {
        (0..n).map(|i| key(4 + (i / 2) as u8, i % 2 == 0, 65535)).collect()
    }

    /// Button frame worked out by hand from `ng` (records flattened) and `Ah`.
    #[test]
    fn button_frames_match_official() {
        assert_eq!(decode_buttons(&STOCK), DEFAULT_BUTTONS);
        let mut b = DEFAULT_BUTTONS;
        b[1] = [0x70, 7, 1, MACRO_MODE_ANY];
        b[2] = [0x30, 0xE9, 0, 0];
        b[3] = [0x10, 0, 224, 0];
        b[4] = [0x10, 0, 4, 0];
        b[5] = [RAW_BUTTON, 3, 2, 0];
        let rec = patch_buttons(&STOCK, &b).unwrap();
        let f = req_write_buttons(&rec);
        assert_eq!(hex(&f[..21]), "0B 16 12 01 01 00 0A E9 00 06 07 FC 0B E0 08 0B 04 00 03 02 00");
        assert!(f[21..].iter().all(|&x| x == 0));
        assert_eq!(decode_buttons(&rec), b);
        assert_eq!(hex(&req_read_buttons()[..4]), "0B 15 00 00");
        // macro loops (`Fg`)
        for (mode, v) in [(MACRO_MODE_COUNT, 1), (MACRO_MODE_HOLD, 250), (MACRO_MODE_TOGGLE, 251), (MACRO_MODE_ANY, 252)] {
            assert_eq!(encode_button(&[0x70, 2, 1, mode]), Ok([6, 2, v]));
            assert_eq!(decode_record([6, 2, v]), [0x70, 2, 1, mode]);
        }
    }

    /// Every choice and every single key goes there and back; what the Hub does not offer is refused or shown raw.
    #[test]
    fn button_choices() {
        for a in ACTIONS {
            let r = encode_button(&a.code).unwrap_or_else(|e| panic!("{}: {e}", a.label));
            assert_eq!(decode_record(r), a.code, "{}", a.label);
        }
        assert_eq!(ACTIONS.len(), 32, "5 mouse, 4 wheel, 3 DPI, 20 media");
        let keys = (0..=255u8).filter(|&u| encode_button(&[0x10, 0, u, 0]).is_ok()).count();
        assert_eq!(keys, 94 + 7, "the Hub's 94 keys and 7 modifiers");
        for bad in [
            [0x10, 0, 50, 0],
            [0x10, 0, 88, 0],
            [0x10, 0, 100, 0],
            [0x10, 0, 231, 0],
            [0x10, 1, 6, 0], // a combination
            [0, 0, 0, 0],
            [0x20, 3, 0, 0],
            [0x30, 1, 0, 0],
            [0x70, 8, 1, 0],
            [0x70, 0, 2, 0], // twice
            [RAW_BUTTON, 4, 50, 2],
            [RAW_BUTTON, 8, 1, 0],
        ] {
            assert!(encode_button(&bad).is_err(), "{bad:02X?}");
        }
        for r in [[0, 0, 0], [4, 50, 2], [5, 0, 0], [6, 0, 3], [6, 9, 1], [8, 1, 0], [11, 4, 8], [11, 224, 0], [11, 88, 0], [10, 1, 0], [0xFF; 3]] {
            assert_eq!(decode_record(r), [RAW_BUTTON, r[0], r[1], r[2]], "{r:?}");
        }
    }

    /// An unknown record stays byte for byte, and only where it was.
    #[test]
    fn button_whitelist() {
        let mut held = STOCK;
        held[9..12].copy_from_slice(&[4, 50, 2]); // back = fire key, not one of our choices
        let mut b = decode_buttons(&held);
        assert_eq!(b[3], [RAW_BUTTON, 4, 50, 2]);
        b[4] = [0x21, 0x55, 0, 0];
        let want = patch_buttons(&held, &b).unwrap();
        assert_eq!(want[9..15], [4, 50, 2, 2, 1, 0]);
        let mut d = IrisV2 { held_buttons: Some(held), ..Default::default() };
        assert!(d.permitted(&req_write_buttons(&want)));
        let mut moved = want;
        moved[12..15].copy_from_slice(&[4, 50, 2]);
        assert!(!d.permitted(&req_write_buttons(&moved)), "the same record on another button");
        let mut left = want;
        left[1] = 2;
        assert!(!d.permitted(&req_write_buttons(&left)), "left button");
        assert!(!d.permitted(&frame(WR_BTN, &want[..15])));
        assert!(!d.permitted(&frame(WR_BTN, &[want.as_slice(), &[0]].concat())));
        d.held_buttons = None;
        assert!(!d.permitted(&req_write_buttons(&want)), "not before the buttons were read");
        // left and wheel
        for i in [0, 6, 7] {
            let mut x = DEFAULT_BUTTONS;
            x[i] = [0x20, 2, 0, 0];
            assert!(patch_buttons(&STOCK, &x).is_err(), "{i}");
        }
    }

    /// Macro frames worked out by hand from `sg`, `cg` and `lg`.
    #[test]
    fn macro_frames_match_official() {
        let ev = [
            key(224, true, 10),
            key(6, true, 300),
            key(6, false, 0),
            key(224, false, 65535),
            click(16, true, 50),
            click(16, false, 1),
        ];
        let f = macro_frames(2, &ev).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(
            hex(&f[0][..36]),
            "0B 20 21 02 00 06 01 E0 08 0A 00 01 06 00 2C 01 02 06 00 00 00 02 E0 08 FF FF 01 10 04 32 00 02 10 04 01 00"
        );
        assert!(f[0][36..].iter().all(|&b| b == 0));
        // the most it takes: 70 events in slot 8 = 7 chunks of 10, 53 payload bytes each
        let f = macro_frames(7, &events(70)).unwrap();
        assert_eq!(f.len(), 7);
        assert_eq!(hex(&f[6][..16]), "0B 20 35 07 06 0A 01 22 00 FF FF 02 22 00 FF FF");
        assert!(f.iter().all(|f| f[2] == 53 && allowed(f)));
        // 11 events: 10 and 1
        let f = macro_frames(0, &events(11)).unwrap();
        assert_eq!((f.len(), hex(&f[1][..12])), (2, "0B 20 08 00 01 01 01 09 00 FF FF 00".to_string()));
        assert!(macro_frames(7, &events(71)).is_err() && macro_frames(8, &events(2)).is_err() && macro_frames(0, &events(1)).is_err());
        assert!(macro_frames(0, &[key(3, true, 0), key(3, false, 0)]).is_err());
        assert!(macro_frames(0, &[click(3, true, 0), click(3, false, 0)]).is_err());
        assert!(macro_frames(0, &[key(4, false, 0), key(4, false, 0)]).is_err(), "nothing pressed");
        // whitelist
        let ok = [0, 0, 1, 1, 4, 0, 0, 0];
        assert!(allowed(&frame(MACRO, &ok)));
        for (i, v) in [(0, 8), (1, 7), (2, 0), (2, 2), (3, 0), (3, 3), (4, 3), (4, 224), (5, 1), (5, 4), (5, 8)] {
            let mut p = ok;
            p[i] = v;
            if (i, v) != (5, 4) {
                assert!(!allowed(&frame(MACRO, &p)), "{p:?}");
            } else {
                assert!(allowed(&frame(MACRO, &p)), "mouse mask 4");
            }
        }
        assert!(!allowed(&frame(MACRO, &ok[..7])));
    }

    #[test]
    fn light_codec() {
        let (cfg, table) = (sample_cfg(), default_table());
        let l = parse_light(&cfg, &table, 6);
        assert_eq!((l.effect, l.brightness, l.speed, l.colors.len()), (Some(1), Some(2), Some(2), 6));
        assert_eq!(l.colors[3].as_deref(), Some("#ffff00"));
        assert_eq!(patch_light(&cfg, &table, 6, &l).unwrap(), (cfg, table), "nothing changed");
        assert_eq!(patch_light(&cfg, &table, 6, &Light::default()).unwrap(), (cfg, table), "None keeps");
        let mut n = l.clone();
        n.colors = vec![None, Some("#12abEF".into())];
        (n.effect, n.brightness, n.speed) = (Some(2), Some(3), Some(3));
        let (c, t) = patch_light(&cfg, &table, 6, &n).unwrap();
        assert_eq!(hex(&t[6..12]), "0F 0F 00 12 AB EF");
        assert_eq!((&t[..6], &t[12..]), (&table[..6], &table[12..]));
        assert_eq!((&c[..27], &c[27..]), (&cfg[..27], &[2u8, 255, 5][..]));
        // `[3,e,t,n]`
        let f = req_rgb(&c);
        assert_eq!(hex(&f[..8]), "0B 28 04 03 02 FF 05 00");
        assert!(allowed(&f));
        for bad in [[3, 3, 128, 3], [3, 1, 100, 3], [3, 1, 128, 2], [1, 1, 128, 3]] {
            assert!(!allowed(&frame(RGB, &bad)), "{bad:?}");
        }
        assert!(!allowed(&frame(RGB, &[3, 1, 128])));
        // bad values
        for (e, b, s) in [(3, 1, 1), (1, 0, 1), (1, 4, 1), (1, 1, 0), (1, 1, 4)] {
            let x = Light { effect: Some(e), brightness: Some(b), speed: Some(s), ..Default::default() };
            assert!(patch_light(&cfg, &table, 6, &x).is_err(), "{e} {b} {s}");
        }
        for c in ["12abef", "#12abe", "#12abeg", "#+2abef"] {
            assert!(patch_light(&cfg, &table, 6, &Light { colors: vec![Some(c.into())], ..Default::default() }).is_err(), "{c}");
        }
        assert!(patch_light(&cfg, &table, 4, &Light { colors: vec![None; 5], ..Default::default() }).is_err());
        // Stream and an odd brightness in the mouse: shown as unknown, kept, and not sent again
        let mut odd = cfg;
        odd[C_EFFECT] = 3;
        odd[C_BRIGHT] = 100;
        let l = parse_light(&odd, &table, 6);
        assert_eq!((l.effect, l.brightness, l.speed), (None, None, Some(2)));
        assert_eq!(patch_light(&odd, &table, 6, &l).unwrap().0, odd);
        assert!(patch_light(&odd, &table, 6, &Light { speed: Some(1), ..Default::default() }).is_err());
        assert!(patch_light(&odd, &table, 6, &Light { effect: Some(1), brightness: Some(1), ..Default::default() }).is_ok());
    }

    /// A config write must carry the bytes we do not map exactly as they were read.
    #[test]
    fn config_whitelist_keeps_unknown_bytes() {
        let held = sample_cfg();
        let d = IrisV2 { held_cfg: Some(held), ..Default::default() };
        assert!(d.permitted(&req_write_cfg(&held)));
        for o in 0..CFG {
            let mut c = held;
            c[o] ^= 0x40;
            assert!(!d.permitted(&req_write_cfg(&c)), "byte {o}");
        }
        assert!(!IrisV2::default().permitted(&req_write_cfg(&held)), "not before the config was read");
    }

    /// An IRIS v2 in memory.
    pub struct Sim {
        pub dir: std::path::PathBuf,
        pub reply: Option<[u8; LEN - 1]>,
        info: [u8; 20],
        cfg: [u8; CFG],
        table: [u8; TABLE],
        records: [u8; BUTTONS],
        log: Vec<[u8; LEN]>,
        /// Button writes are lost (once / always).
        lose: usize,
        /// Writes left before it stops answering.
        left: usize,
        /// Status of the macro acknowledgement; None = no answer.
        ack: Option<u8>,
    }

    impl Sim {
        pub fn take(&mut self, f: &[u8; LEN]) -> Result<(), String> {
            self.reply = None;
            let p = &f[3..3 + f[2] as usize];
            let mut answer = |status: u8, b: &[u8]| {
                let mut r = [0u8; LEN - 1];
                (r[0], r[1], r[2]) = (f[1], b.len() as u8, status);
                r[3..3 + b.len()].copy_from_slice(b);
                self.reply = Some(r);
            };
            if self.left == 0 {
                return if matches!(f[1], INFO | RD_BTN | RD_CFG | RD_DPI) { Ok(()) } else { Err("perangkat tidak menerima".into()) };
            }
            match f[1] {
                INFO => answer(0, &self.info),
                RD_BTN => answer(0, &self.records),
                RD_CFG => answer(0, &self.cfg),
                RD_DPI => answer(0, &self.table),
                op => {
                    self.log.push(*f);
                    self.left -= 1;
                    match op {
                        WR_BTN if self.lose > 0 => self.lose -= 1,
                        WR_BTN => self.records.copy_from_slice(p),
                        WR_CFG => self.cfg.copy_from_slice(p),
                        WR_DPI => self.table.copy_from_slice(p),
                        MACRO => {
                            if let Some(s) = self.ack {
                                answer(s, &[]);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(())
        }

        fn sent(&mut self) -> Vec<u8> {
            std::mem::take(&mut self.log).iter().map(|f| f[1]).collect()
        }
    }

    fn sim(name: &str) -> (IrisV2, Ctx) {
        let dir = std::env::temp_dir().join(format!("wisp-irisv2-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut info = [0u8; 20];
        info[14] = 80;
        let sim = Sim {
            dir,
            reply: None,
            info,
            cfg: sample_cfg(),
            table: default_table(),
            records: STOCK,
            log: vec![],
            lose: 0,
            left: usize::MAX,
            ack: Some(0),
        };
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = IrisV2 { sim: Some(sim), ..Default::default() };
        d.read_all(&cx);
        (d, cx)
    }

    fn backups(d: &IrisV2) -> Vec<std::path::PathBuf> {
        let dir = d.sim.as_ref().unwrap().dir.join("mouse-backup");
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect()
    }

    /// The whole path on a simulated mouse: read, back up, write in the Hub's order, read back into State.
    #[test]
    fn simulated_mouse() {
        let (mut d, cx) = sim("all");
        macro_rules! sent { () => { d.sim.as_mut().unwrap().sent() } }
        let st = cx.state();
        assert_eq!(st.buttons, Some(DEFAULT_BUTTONS));
        assert_eq!(st.light.as_ref().unwrap().colors.len(), st.settings.as_ref().unwrap().dpi_count as usize);
        assert!(sent!().is_empty() && backups(&d).is_empty(), "reading writes nothing");

        // one colour: only the DPI table; the original is on disk
        let mut l = st.light.clone().unwrap();
        d.apply_light(&cx, &l).unwrap();
        assert!(sent!().is_empty() && backups(&d).is_empty(), "nothing to change");
        l.colors[0] = Some("#010203".into());
        d.apply_light(&cx, &l).unwrap();
        assert_eq!(sent!(), [WR_DPI]);
        assert_eq!(cx.state().light, Some(l.clone()));
        let file = backups(&d);
        assert_eq!(file.len(), 1);
        let first = std::fs::read_to_string(&file[0]).unwrap();
        let j: serde_json::Value = serde_json::from_str(&first).unwrap();
        assert_eq!(&j["blocks"]["dpi"].as_str().unwrap()[..12], "070700FF0000", "the old colour");
        assert_eq!(j["blocks"]["buttons"], "010100010400010200010800011000020100");
        // colour, effect and speed: DPI table, config, RGB
        l.colors[1] = Some("#aabbcc".into());
        l.effect = Some(2);
        l.speed = Some(3);
        d.apply_light(&cx, &l).unwrap();
        assert_eq!(sent!(), [WR_DPI, WR_CFG, RGB]);
        assert_eq!(cx.state().light, Some(l));

        // a macro button needs its macro in the mouse first
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x70, 2, 1, MACRO_MODE_HOLD];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        let m = Macro { name: "Uji".into(), events: events(12) };
        d.upload_macro(&cx, &[None, None, Some(m.clone())], &[]).unwrap();
        assert_eq!(sent!(), [MACRO, MACRO]);
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(sent!(), [WR_BTN]);
        assert_eq!(cx.state().buttons, Some(b));
        assert_eq!(d.sim.as_ref().unwrap().records[9..12], [6, 2, 250]);
        // the slot is in use: the same macro is fine, another one is not written
        d.upload_macro(&cx, &[None, None, Some(m.clone())], &[2]).unwrap();
        let other = Macro { name: "Lain".into(), events: events(4) };
        assert!(d.upload_macro(&cx, &[None, None, Some(other.clone())], &[2]).is_err());
        assert!(sent!().is_empty());
        // unless the user saves it
        d.upload_macro(&cx, &[None, None, Some(other)], &[]).unwrap();
        assert_eq!(sent!(), [MACRO]);
        assert_eq!((backups(&d), std::fs::read_to_string(&file[0]).unwrap()), (file, first), "one copy, never replaced");
        let _ = std::fs::remove_dir_all(&d.sim.as_ref().unwrap().dir);
    }

    /// Changed behind the window's back (the Hub): nothing is written, State shows the mouse.
    #[test]
    fn changed_elsewhere() {
        let (mut d, cx) = sim("else");
        let mut b = DEFAULT_BUTTONS;
        b[4] = [0x10, 0, 4, 0];
        d.sim.as_mut().unwrap().records[9..12].copy_from_slice(&[4, 50, 2]);
        assert_eq!(d.apply_buttons(&cx, b), Err(STALE.into()));
        assert_eq!(cx.state().buttons.unwrap()[3], [RAW_BUTTON, 4, 50, 2]);
        assert!(d.sim.as_mut().unwrap().sent().is_empty() && backups(&d).is_empty());
        b[3] = [RAW_BUTTON, 4, 50, 2];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().records[9..15], [4, 50, 2, 11, 4, 0]);
        let _ = std::fs::remove_dir_all(&d.sim.as_ref().unwrap().dir);
    }

    /// A change from the window starts from the mouse: stage, polling and DPI changed elsewhere are not written back.
    #[test]
    fn fresh_settings_from_the_mouse() {
        let (mut d, mut cx) = sim("fresh");
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        cx.on_event = Box::new(move |_, e| log.lock().unwrap().push(matches!(e, Event::Reread)));
        let shown = cx.state();
        let old = shown.settings.clone().unwrap();
        {
            let m = d.sim.as_mut().unwrap();
            m.cfg[C_STAGE] = 0;
            m.table[..3].copy_from_slice(&encode_stage(2400, 2400));
            m.table[3] = 9; // a colour
            m.records[9..12].copy_from_slice(&[4, 50, 2]);
        }
        let mut now = d.fresh_settings(&cx).unwrap().unwrap();
        assert!(old.active_stage != 1 && old.dpi[0] != 2400);
        assert_eq!((now.active_stage, now.dpi[0]), (1, 2400));
        assert_eq!(cx.state().settings, Some(now.clone()));
        assert_eq!(*seen.lock().unwrap(), [true], "no popup for it");
        assert!(d.sim.as_mut().unwrap().sent().is_empty(), "only reads");
        // buttons and light stay as shown: their own apply finds the change and refuses
        assert_eq!((cx.state().buttons, cx.state().light), (shown.buttons, shown.light));
        assert_eq!(d.apply_buttons(&cx, DEFAULT_BUTTONS), Err(STALE.into()));

        // one field on top of it: the rest of the mouse is untouched
        let (cfg, table) = (d.sim.as_ref().unwrap().cfg, d.sim.as_ref().unwrap().table);
        now.dpi[1] = 3200;
        d.apply_settings(&cx, now).unwrap();
        let m = d.sim.as_ref().unwrap();
        assert_eq!(m.cfg, cfg);
        assert_eq!((&m.table[..6], &m.table[12..]), (&table[..6], &table[12..]));
        assert_eq!(shown_dpi(&m.table[6..9]), 3200);

        // after a write that was not answered: everything is read, then the change goes through
        d.resync = Some(Instant::now());
        d.sim.as_mut().unwrap().records[9..12].copy_from_slice(&[1, 8, 0]);
        let mut now = d.fresh_settings(&cx).unwrap().unwrap();
        assert!(d.resync.is_none());
        assert_eq!(cx.state().buttons, Some(DEFAULT_BUTTONS));
        now.dpi[1] = 1600;
        d.apply_settings(&cx, now).unwrap();

        // a press heard while reading is newer than the config block
        d.notes.push(Note::Stage(1));
        assert_eq!(d.fresh_settings(&cx).unwrap().unwrap().active_stage, 2);

        // not answered: an error, no made-up values, State as it was
        let before = cx.state().settings;
        d.sim.as_mut().unwrap().sent();
        d.sim.as_mut().unwrap().left = 0;
        assert!(d.fresh_settings(&cx).unwrap_err().contains("tidak ada yang ditulis"));
        assert_eq!(cx.state().settings, before);
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        let _ = std::fs::remove_dir_all(&d.sim.as_ref().unwrap().dir);
    }

    #[test]
    fn failed_writes() {
        // lost: an error, State is what the mouse has, the old records are sent again
        let (mut d, cx) = sim("fail");
        let mut b = DEFAULT_BUTTONS;
        b[4] = [0x10, 0, 4, 0];
        d.sim.as_mut().unwrap().lose = 1;
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("read-back"));
        assert_eq!((d.sim.as_mut().unwrap().sent(), cx.state().buttons), (vec![WR_BTN, WR_BTN], Some(DEFAULT_BUTTONS)));
        assert!(d.undo_frame.is_none() && d.resync.is_none());
        // gone between the DPI table and the config: State is read again before anything else is written
        let l = Light { colors: vec![Some("#010203".into())], effect: Some(0), ..Default::default() };
        d.sim.as_mut().unwrap().left = 1;
        assert!(d.apply_light(&cx, &l).is_err());
        assert!(d.resync.is_some());
        d.sim.as_mut().unwrap().left = usize::MAX;
        d.sim.as_mut().unwrap().sent();
        assert_eq!(d.apply_light(&cx, &l), Err(STALE.into()));
        assert_eq!(cx.state().light.unwrap().colors[0].as_deref(), Some("#010203"));
        d.apply_light(&cx, &l).unwrap();
        assert_eq!(d.sim.as_mut().unwrap().sent(), [WR_CFG, RGB]);
        // a light the Hub does not offer comes back as it was when a write fails
        let mut odd = sample_cfg();
        odd[C_EFFECT] = 3;
        d.sim.as_mut().unwrap().cfg = odd;
        d.read_all(&cx);
        let held = d.fresh(&cx).unwrap();
        let mut c = odd;
        c[C_EFFECT] = 1;
        let r = d.write_held(&cx, &held, &[req_write_cfg(&c)], &[req_write_cfg(&odd)], |_| false);
        assert!(r.is_err());
        assert_eq!(d.sim.as_ref().unwrap().cfg, odd);
        // a macro the mouse refuses or does not acknowledge is not saved, and no button may play it
        let m = [Some(Macro { name: "x".into(), events: events(2) })];
        for ack in [Some(1), None] {
            d.sim.as_mut().unwrap().ack = ack;
            assert!(d.upload_macro(&cx, &m, &[]).unwrap_err().contains("simpan macro gagal"));
            b = DEFAULT_BUTTONS;
            b[3] = [0x70, 0, 1, 0];
            assert!(d.apply_buttons(&cx, b).is_err());
        }
        let _ = std::fs::remove_dir_all(&d.sim.as_ref().unwrap().dir);
    }

    /// No folder to save the original in: nothing is written.
    #[test]
    fn no_backup_no_write() {
        let (mut d, cx) = sim("nobackup");
        let dir = d.sim.as_ref().unwrap().dir.clone();
        std::fs::write(&dir, "a file, not a folder").unwrap();
        let mut b = DEFAULT_BUTTONS;
        b[4] = [0x10, 0, 4, 0];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("cadangan"));
        let m = [Some(Macro { name: "x".into(), events: events(2) })];
        assert!(d.upload_macro(&cx, &m, &[]).unwrap_err().contains("cadangan"));
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        let _ = std::fs::remove_file(&dir);
    }
}
