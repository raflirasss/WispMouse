//! Noir (noirgear.com) mice. Proven from the official Noir software only (noirgear.com/pages/software, mouse
//! category, read statically, never installed or run; see docs/noir-protocol.md).
//!
//! - Noir E1 / Noir S1 ([`NoirYjx`], `noir-yjx`, settings): the official web configurator noirgear.yjx2012.com
//!   (WebHID, chunk 515 + detail page). YJX chip, wired VID 0xA8A4 / 2.4 GHz VID 0xA8A5, vendor collection usage
//!   page 0xFF01 usage 0x10, told apart by the HID product name ("NOIR E1" / "NOIR S1", the configurator's
//!   `productName.includes(id)`). 64-byte output report ID 0, replies are input reports starting `AA <cmd>`:
//!   - read settings `55 0E A5 0B 30 01 01 01` (getMouseConfigInfo), reply `AA 0E ..`: light 9, rate code 10
//!     (1..4 = 125/250/500/1000 Hz), stage count 11, active stage 12 (1-based), 6 x DPI u16 LE at 13, scroll 48,
//!     LOD 49, sensor flags 50, debounce 51, sleep 52, high speed 53, wake/move-light 54.
//!   - write settings `55 0F AE 0A 2F 01 01 01 00` + the same fields at the same offsets, every other byte 0
//!     (setMouseConfigData). The configurator always writes this whole frame, built from its last read.
//!   - battery `55 30 A5 0B 2E 01 01 01`, reply `AA 30`: level 8, charging 9. Version `55 03`, reply digits 23..25.
//!   - the mouse reports a DPI-button press as `AA FA` with [8] = 0x10, stage [9], rate code [10].
//!   - buttons `55 08 A5 0B 2C` / `55 09 A5 22 2C 00 00 00` + 10 records of 4 bytes at 8 (getMouseKeys / setMouseKeys),
//!     macros `55 0D` in chunks of 56 and the commit `55 10 A5 22 00 00 00 05` (setMacro). No checksum on the buttons.
//!   Wispmouse changes only what the E1/S1 page offers: DPI of the active stages, active stage, polling (only
//!   over 2.4 GHz: the page shows a fixed "1000" over the cable), scroll direction, buttons and macros. LOD, debounce,
//!   sleep, lights and the rest go back exactly as read. Never lights (0x21: the page has no control for them) or pairing.
//!   `ajazz_yjx.rs` (AJAZZ, same chip) shares the frame helpers marked `pub(super)`.
//! - Noir M2, M2 Pro, M2 Mg ([`NoirDetected`], `noir-other`, detected only): their own VID/PIDs, protocols not
//!   proven yet. Nothing is opened or sent.
//!
//! Not claimed here (their IDs belong to other drivers, see the hand-over notes): Noir M1 (25A7:FA7B/FA7C, the
//! OemDrv/JM03 app, `inno.rs`), Noir M1 Lite / M1-NEX (3554:F500/F501, "Mouse Drive Beta", `fantech.rs`) and
//! Noir M2-NEX (A8A4/A8A5:2255 MI_02, the Spirit / NOVA / ATLAS ids).

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, ButtonAction, Caps, Connect, Ctx, Driver, Limits, Onboard, CONFIG_DIR, RAW_BUTTON};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{self, Battery, Button, Firmware, MacroEvent, MacroKind, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

pub(super) const MODE_DONGLE: &str = "2.4 GHz";
pub(super) const MODE_CABLE: &str = "Kabel USB";

// ---------- Noir E1 / S1 (YJX web configurator) ----------

/// The configurator's mouse VIDs: 43172 (cable, `getConnectMode` "有线连接") and 43173 (2.4G).
pub(super) const VID_CABLE: u16 = 0xA8A4;
pub(super) const VID_DONGLE: u16 = 0xA8A5;
/// `requestDevice({filters:[{usagePage:65281,usage:16}]})`
pub(super) const USAGE_PAGE: u16 = 0xFF01;
pub(super) const USAGE: u16 = 0x10;
/// The configurator never filters on a PID. 0x2255 is the PID of the same vendor's other Noir mouse on these VIDs
/// (M2-NEX app XML) and of every YJX mouse Wispmouse knows; it only decides when connect() is tried (device.rs
/// `maybe_present`). The product name decides which mouse it is.
const PID_GUESS: u16 = 0x2255;

pub(super) const LEN: usize = 64;
pub type Frame = [u8; LEN];

pub(super) const FW: u8 = 0x03;
pub(super) const RD_BTN: u8 = 0x08;
pub(super) const WR_BTN: u8 = 0x09;
pub(super) const MACRO_WR: u8 = 0x0D;
pub(super) const MACRO_COMMIT: u8 = 0x10;
pub(super) const RD_SET: u8 = 0x0E;
pub(super) const WR_SET: u8 = 0x0F;
pub(super) const BATTERY: u8 = 0x30;
pub(super) const NOTIFY: u8 = 0xFA;

// reply / write offsets (the write frame uses the reply's offsets, see `base_write`)
pub(super) const O_LIGHT: usize = 9;
pub(super) const O_RATE: usize = 10;
pub(super) const O_COUNT: usize = 11;
pub(super) const O_STAGE: usize = 12;
pub(super) const O_DPI: usize = 13;
pub(super) const O_SCROLL: usize = 48;
pub(super) const O_DEBOUNCE: usize = 51;
const O_WAKE: usize = 54;
/// Bytes setMouseConfigData fills from the read config; every other byte of the frame is 0.
const COPIED: [std::ops::RangeInclusive<usize>; 2] = [O_LIGHT..=O_DPI + 11, O_SCROLL..=O_WAKE];

/// `validateDpiValue`: what the configurator accepts when reading.
pub(super) const READ_DPI: (u16, u16) = (50, 50000);
/// The page's slider/input: min 200, max 12000, step 50 (config `dpiConfig`, `step:50`).
const DPI_MIN: u16 = 200;
const DPI_MAX: u16 = 12000;
const DPI_STEP: u16 = 50;
pub(super) const STAGES: usize = 6;
/// Rate code (`report_rate + 1`) -> index into [125, 250, 500, 1000]: the page's `{label:"125",value:0} ..`.
pub(super) const RATES: &[u16] = &[125, 250, 500, 1000];

/// readP gives up after 500 ms (`Promise.race(.., setTimeout(.., 500))`).
pub(super) const REPLY_TIMEOUT: Duration = Duration::from_millis(500);
pub(super) const READ_TRIES: usize = 2;
/// Pause between a write and its read-back.
pub(super) const WRITE_PAUSE: Duration = Duration::from_millis(100);
pub(super) const MAX_DRAIN: usize = 64;

/// (product-name needle, model name): the configurator's model list (`id` / `displayName`).
const MODELS: &[(&str, &str)] = &[("NOIR E1", "Noir E1"), ("NOIR S1", "Noir S1")];

// ---------- buttons and macros ----------

pub(super) const BUTTONS: usize = 6;
pub(super) type Records = [Button; BUTTONS];
/// `DefaultProfile.mouseKeys`: left, right, middle, back, forward, DPI. The page shows these for a blank record.
pub(super) const STOCK: Records = [DEFAULT_BUTTONS[0], DEFAULT_BUTTONS[1], DEFAULT_BUTTONS[2], DEFAULT_BUTTONS[3], DEFAULT_BUTTONS[4], DPI_CYCLE];
/// Records 7..10 of every setMouseKeys frame.
const BTN_TAIL: [Button; 4] = [[0x21, 0x38, 1, 0], [0x21, 0x38, 0xFF, 0], [0x21, 0xAA, 0, 0], [0x21, 0x61, 0, 0]];
const BTN_HEAD: [u8; 8] = [0x55, WR_BTN, 0xA5, 0x22, 0x2C, 0, 0, 0];
pub(super) const DPI_BUTTON: usize = 5;
pub(super) const DPI_CYCLE: Button = [0x21, 0x55, 0, 0];
/// The page's other name for it ("dpiSwitch").
pub(super) const DPI_SWITCH: Button = [0xF0, 1, 3, 0];
/// "forbidden" (type 32, code 0); Wispmouse's code is all zeros, which this mouse uses for a blank record.
pub(super) const DISABLED: Button = [0x20, 0, 0, 0];

/// Wispmouse play mode: until any button is pressed (compx_keys::MACRO_MODE_ANY).
pub(super) const MACRO_MODE_ANY: u8 = 4;
/// (Wispmouse mode, wire `type`): onceMacro 0, cycleWhileHolding 2, loopOtherKeysPressed 3. "Until the same key" (4) is
/// offered only from firmware 2.0.0 (`hasMacroType4`), newer than any E1/S1 firmware the page knows (1.5.0).
const MACRO_MODES: [(u8, u8); 3] = [(MACRO_MODE_COUNT, 0), (MACRO_MODE_HOLD, 2), (MACRO_MODE_ANY, 3)];
/// The page makes up to 32 macros; Wispmouse keeps ten per mouse.
pub(super) const MACRO_SLOTS: usize = protocol::MACRO_SLOTS;
pub(super) const MACRO_EVENTS: usize = protocol::MACRO_MAX_EVENTS;
/// The page's longest delay.
pub(super) const MACRO_DELAY: u16 = 16000;
const MACRO_CHUNK: usize = 56;
/// Directory (32 offsets) and the empty macro; events start here.
const MACRO_START: usize = 68;
/// setMacro's offset is `2048 * t + ..` with t always 0: one bank. The page checks no size, we stay inside the bank.
const MACRO_BANK: usize = 2048;
const MACRO_END: [u8; 8] = [0x55, MACRO_COMMIT, 0xA5, 0x22, 0, 0, 0, 5];

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

// The page's key lists (chunk 515 module 5608, "systemKey" and "Other"), in Wispmouse codes. Its keyboard keys and
// shortcuts are built by the window (`keyboard_ok`).
pub(super) static ACTIONS: [ButtonAction; 31] = [
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", DPI_CYCLE),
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
    action("Media", "Kecerahan layar +", [0x30, 0x6F, 0, 0]),
    action("Media", "Kecerahan layar −", [0x30, 0x70, 0, 0]),
];

const ONBOARD: Onboard = Onboard {
    // left is locked by the page (`leftBtnNoChange`); the DPI button is the S1's only (`patch_buttons`)
    remappable: &[1, 2, 3, 4, DPI_BUTTON],
    button_actions: &ACTIONS,
    macro_slots: MACRO_SLOTS as u8,
    macro_max_events: MACRO_EVENTS as u8,
    macro_max_delay: MACRO_DELAY,
    macro_modes: &[MACRO_MODES[0].0, MACRO_MODES[1].0, MACRO_MODES[2].0],
    macro_max_count: 1,
    macro_whole_pool: true,
    ..super::NO_ONBOARD
};

pub static CAPS_YJX: Caps = Caps {
    id: "noir-yjx",
    name: "Noir",
    models: &["Noir E1", "Noir S1"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    rates_hz: RATES,
    // the E1/S1 page has no debounce control: the byte is kept as read
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: STAGES as u8,
    scroll_reverse: true,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    onboard: ONBOARD,
    // the official configurator is a web page: no process to watch
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[(VID_CABLE, PID_GUESS), (VID_DONGLE, PID_GUESS)],
};

/// Model name of a HID product string, case-insensitive (`e.productName.includes(t.id)`).
pub fn model_of(product: &str) -> Option<&'static str> {
    let p = product.to_uppercase();
    MODELS.iter().find(|(needle, _)| p.contains(needle)).map(|(_, name)| *name)
}

pub(super) fn frame(head: &[u8]) -> Frame {
    let mut f = [0u8; LEN];
    f[..head.len()].copy_from_slice(head);
    f
}

/// getMouseConfigInfo: `e[1..=10] = 85,14,165,11,48,1,1,1,0,0`.
pub fn req_settings() -> Frame {
    frame(&[0x55, RD_SET, 0xA5, 0x0B, 0x30, 0x01, 0x01, 0x01])
}

/// getBatteryInfo: `e[1..=10] = 85,48,165,11,46,1,1,1,0,0`.
pub fn req_battery() -> Frame {
    frame(&[0x55, BATTERY, 0xA5, 0x0B, 0x2E, 0x01, 0x01, 0x01])
}

/// getVersionInfo: `e[1]=85, e[2]=3`.
pub fn req_firmware() -> Frame {
    frame(&[0x55, FW])
}

/// getMouseKeys: `e[1..=10] = 85,8,165,11,44,0,0,0,0,0`.
pub fn req_buttons() -> Frame {
    frame(&[0x55, RD_BTN, 0xA5, 0x0B, 0x2C])
}

/// setMouseKeys: the six records and four constant ones.
fn req_write_buttons(b: &Records) -> Frame {
    let mut f = frame(&BTN_HEAD);
    f[8..32].copy_from_slice(b.as_flattened());
    f[32..48].copy_from_slice(BTN_TAIL.as_flattened());
    f
}

pub(super) fn record(f: &[u8], i: usize) -> Button {
    std::array::from_fn(|k| f[8 + 4 * i + k])
}

/// The six records of a getMouseKeys reply. Like the page, type 0 or 255 is a blank record: the stock button. A reply
/// with nothing in it is no table.
pub(super) fn button_records(r: &[u8]) -> Result<Records, String> {
    if r.len() != LEN || r[0] != 0xAA || r[1] != RD_BTN {
        return Err("bukan balasan tombol".into());
    }
    if r[8..32].iter().all(|&b| b == 0) {
        return Err("mouse belum mengirim tombol (tabel kosong)".into());
    }
    Ok(std::array::from_fn(|i| if [0, 0xFF].contains(&r[8 + 4 * i]) { STOCK[i] } else { record(r, i) }))
}

/// A key of the page's keyboard list, alone or with Ctrl 1, Shift 2, Alt 4, Win 8 as in its shortcuts.
pub(super) fn keyboard_ok(mods: u8, key: u8) -> bool {
    mods <= 0x0F && matches!(key, 4..=49 | 51..=69 | 71..=99 | 224..=231)
}

/// This mouse's record for a Wispmouse button code; None when the page has no such choice.
fn encode_button(b: Button) -> Option<Button> {
    match b {
        [0x70, slot, 1, mode] if (slot as usize) < MACRO_SLOTS => MACRO_MODES.iter().find(|m| m.0 == mode).map(|m| [0x70, slot, 0, m.1]),
        [0x10, mods, key, 0] => keyboard_ok(mods, key).then_some(b),
        [0, 0, 0, 0] => Some(DISABLED),
        _ => ACTIONS.iter().any(|a| a.code == b).then_some(b),
    }
}

/// Wispmouse code of record `r`; one the app cannot name is `[RAW_BUTTON, first three bytes]`.
fn decode_button(r: Button) -> Button {
    let code = match r {
        DPI_SWITCH => return DPI_CYCLE,
        DISABLED => [0; 4],
        [0x70, slot, 0, wire] => [0x70, slot, 1, MACRO_MODES.iter().find(|m| m.1 == wire).map_or(0xFF, |m| m.0)],
        r => r,
    };
    if encode_button(code) == Some(r) {
        code
    } else {
        [RAW_BUTTON, r[0], r[1], r[2]]
    }
}

/// The records in the window's eight slots; the wheel has none here, so it shows the stock ones.
fn shown_buttons(b: &Records) -> [Button; 8] {
    std::array::from_fn(|i| b.get(i).map_or(DEFAULT_BUTTONS[i], |r| decode_button(*r)))
}

/// `cur` (as read) with the buttons of `new` that differ; every other record stays byte for byte. `dpi_button`: the page
/// lets the user change it (S1; the E1's `keysLayout` has five buttons).
fn patch_buttons(cur: &Records, new: &[Button; 8], dpi_button: bool) -> Result<Records, String> {
    let shown = shown_buttons(cur);
    let mut out = *cur;
    for i in (0..8).filter(|&i| new[i] != shown[i] && new[i] != super::UNKNOWN_BUTTON) {
        if i == DPI_BUTTON && !dpi_button {
            return Err("Tombol DPI Noir E1 tidak bisa diatur, sama seperti di app resminya.".into());
        }
        if !ONBOARD.remappable.contains(&i) {
            return Err(format!("tombol {} tidak boleh diubah", i + 1));
        }
        out[i] = encode_button(new[i]).ok_or_else(|| format!("aksi tombol {} tidak dikenal", i + 1))?;
    }
    Ok(out)
}

/// `f` writes the table read last with only remappable buttons changed, each to a choice of the page.
fn buttons_write_ok(old: &Records, f: &Frame) -> bool {
    let new: Records = std::array::from_fn(|i| record(f, i));
    *f == req_write_buttons(&new)
        && (0..BUTTONS).all(|i| new[i] == old[i] || ONBOARD.remappable.contains(&i) && decode_button(new[i])[0] != RAW_BUTTON)
}

/// One event as setMacro writes it: delay u16 (0 becomes 2), kind 1 modifier / 2 key / 3 mouse | down 0x40 | last 0x80,
/// code (a modifier as its bit).
fn macro_event(e: &MacroEvent, last: bool) -> Option<[u8; 4]> {
    let (kind, code) = match e.kind {
        MacroKind::Key if (224..=231).contains(&e.code) => (1, 1 << (e.code & 15)),
        // the usages of the page's key table (`Vd`)
        MacroKind::Key if matches!(e.code, 4..=49 | 51..=99 | 101 | 103..=115 | 117 | 135 | 137 | 168..=170) => (2, e.code),
        MacroKind::Mouse if [1, 2, 4, 8, 16].contains(&e.code) => (3, e.code),
        _ => return None,
    };
    let [lo, hi] = if e.delay == 0 { 2 } else { e.delay }.to_le_bytes();
    (e.delay <= MACRO_DELAY).then_some([lo, hi, kind | (e.down as u8) << 6 | (last as u8) << 7, code])
}

/// setMacro's memory image: 32 offsets, the empty macro at 64 (`00 00 80 00`), the events. Every one of the ten slots
/// is in the list, an empty one as a macro without actions.
pub(super) fn macro_pool(slots: &[Vec<MacroEvent>]) -> Result<Vec<u8>, String> {
    if slots.len() > MACRO_SLOTS {
        return Err(format!("maksimal {MACRO_SLOTS} slot macro"));
    }
    let mut pool = vec![0u8; MACRO_START];
    pool[66] = 0x80;
    for slot in 0..MACRO_SLOTS {
        let ev = slots.get(slot).map_or(&[][..], |v| v);
        if ev.len() > MACRO_EVENTS {
            return Err(format!("macro {} punya {} event, maksimal {MACRO_EVENTS}", slot + 1, ev.len()));
        }
        let at = if ev.is_empty() { 64 } else { pool.len() as u16 };
        pool[2 * slot..2 * slot + 2].copy_from_slice(&at.to_le_bytes());
        for (i, e) in ev.iter().enumerate() {
            let b = macro_event(e, i + 1 == ev.len()).ok_or_else(|| format!("macro {} berisi tombol atau jeda yang tidak didukung mouse ini", slot + 1))?;
            pool.extend_from_slice(&b);
        }
    }
    if pool.len() > MACRO_BANK {
        return Err("memori macro penuh".into());
    }
    Ok(pool)
}

/// setMacro: `55 0D 00 ck len offLo offHi 00 data`, ck = sum from `len` on, then the commit.
pub(super) fn req_macros(pool: &[u8]) -> Vec<Frame> {
    let mut out = Vec::new();
    for (i, c) in pool.chunks(MACRO_CHUNK).enumerate() {
        let off = (i * MACRO_CHUNK).to_le_bytes();
        let mut f = frame(&[0x55, MACRO_WR, 0, 0, c.len() as u8, off[0], off[1], 0]);
        f[8..8 + c.len()].copy_from_slice(c);
        f[3] = macro_sum(&f);
        out.push(f);
    }
    out.push(frame(&MACRO_END));
    out
}

fn macro_sum(f: &Frame) -> u8 {
    f[4..].iter().fold(0, |a, b| a.wrapping_add(*b))
}

/// The write frame setMouseConfigData builds from the config getMouseConfigInfo parsed out of `reply`, unchanged:
/// header `55 0F AE 0A 2F 01 01 01 00`, then the reply bytes 9..=24 and 48..=54 at the same offsets
/// (`t[k+1] = e.<field>` with `e.<field> = reply[k]`, the +1 being the report ID), every other byte 0.
pub fn base_write(reply: &Frame) -> Frame {
    let mut f = frame(&[0x55, WR_SET, 0xAE, 0x0A, 0x2F, 0x01, 0x01, 0x01, 0x00]);
    for r in COPIED {
        for k in r {
            f[k] = reply[k];
        }
    }
    f
}

pub(super) fn dpi_at(f: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([f[O_DPI + 2 * i], f[O_DPI + 2 * i + 1]])
}

/// A DPI the page can set (and Wispmouse may write as a new value).
fn dpi_shown(v: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&v) && v % DPI_STEP == 0
}

/// A stage DPI a write frame may carry: what the configurator itself writes back after reading it
/// (`validateDpiValue`, 50..50000). A value outside the page's 200..12000 by 50 only gets here kept as read
/// (`only_fields_changed` refuses it as a new value).
fn dpi_storable(v: u16) -> bool {
    (READ_DPI.0..=READ_DPI.1).contains(&v)
}

/// `new` for `check_settings`, which wants every DPI of the used stages in range: a 0 (KEEP, a stored DPI the page
/// could not set) keeps the stored value, so a valid value stands in for it, only for the check (`patch` writes
/// nothing for it).
fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    for d in s.dpi.iter_mut() {
        if *d == 0 {
            *d = DPI_MIN;
        }
    }
    s
}

/// The only frames sent to an E1 / S1.
pub fn allowed(f: &Frame) -> bool {
    if [req_settings(), req_battery(), req_firmware(), req_buttons(), frame(&MACRO_END)].contains(f) {
        return true;
    }
    if f[..8] == BTN_HEAD {
        // the six records are checked against the table read before (`buttons_write_ok`)
        return f[32..48] == *BTN_TAIL.as_flattened() && f[48..].iter().all(|&b| b == 0);
    }
    if f[..3] == [0x55, MACRO_WR, 0] {
        let (len, off) = (f[4] as usize, u16::from_le_bytes([f[5], f[6]]) as usize);
        return (1..=MACRO_CHUNK).contains(&len)
            && off % MACRO_CHUNK == 0
            && off + len <= MACRO_BANK
            && f[3] == macro_sum(f)
            && f[7] == 0
            && f[8 + len..].iter().all(|&b| b == 0);
    }
    let head = [0x55, WR_SET, 0xAE, 0x0A, 0x2F, 0x01, 0x01, 0x01, 0x00];
    if f[..9] != head {
        return false;
    }
    let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
    let count = f[O_COUNT] as usize;
    zero(O_DPI + 12..O_SCROLL)
        && zero(O_WAKE + 1..LEN)
        && (1..=RATES.len() as u8).contains(&f[O_RATE])
        && (1..=STAGES).contains(&count)
        && (1..=count as u8).contains(&f[O_STAGE])
        && (0..count).all(|i| dpi_storable(dpi_at(f, i)))
        && f[O_SCROLL] <= 1
}

/// A settings reply the configurator would use: `AA 0E`, not a placeholder (DPI 1 bytes all 0 or all 0xFF, which
/// it replaces by defaults), and values Wispmouse can write back unchanged.
pub fn check_reply(r: &[u8]) -> Result<Frame, String> {
    if r.len() != LEN || r[0] != 0xAA || r[1] != RD_SET {
        return Err("bukan balasan setting".into());
    }
    let mut f = [0u8; LEN];
    f.copy_from_slice(r);
    if f[O_DPI..O_DPI + 3].iter().all(|&b| b == 0) || f[O_DPI..O_DPI + 3].iter().all(|&b| b == 0xFF) {
        return Err("mouse belum siap, gerakkan sebentar (setting masih kosong)".into());
    }
    let count = f[O_COUNT] as usize;
    if !(1..=RATES.len() as u8).contains(&f[O_RATE])
        || !(1..=STAGES).contains(&count)
        || !(1..=count as u8).contains(&f[O_STAGE])
        || !(0..STAGES).all(|i| (READ_DPI.0..=READ_DPI.1).contains(&dpi_at(&f, i)))
    {
        return Err(format!("isi setting tidak dikenal ({:02X?})", &f[O_RATE..O_DPI]));
    }
    Ok(f)
}

/// Settings shown for a checked reply. A DPI the page could not set (outside 200..12000 by 50) is 0 = keep.
pub fn parse(r: &Frame) -> Settings {
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(STAGES) {
        let v = dpi_at(r, i);
        *d = if dpi_shown(v) { v } else { 0 };
    }
    Settings {
        rate_idx: r[O_RATE],
        dpi_count: r[O_COUNT],
        active_stage: r[O_STAGE],
        dpi,
        scroll_reversed: r[O_SCROLL] == 1,
        debounce_ms: r[O_DEBOUNCE],
        extras: Default::default(),
    }
}

/// The write frame for `new`, from the checked reply `r`: only fields that differ from what `r` shows change.
/// `cable`: the page offers no polling choice over the cable, so the rate stays as read there.
pub fn patch(r: &Frame, new: &Settings, cable: bool) -> Result<Frame, String> {
    let cur = parse(r);
    let mut f = base_write(r);
    if new.dpi_count != cur.dpi_count {
        return Err("jumlah stage DPI tidak bisa diubah dari sini".into());
    }
    if new.debounce_ms != cur.debounce_ms || !new.extras.is_empty() {
        return Err("setting ini tidak ada di app resmi Noir E1/S1".into());
    }
    if new.rate_idx != cur.rate_idx {
        if cable {
            return Err("polling hanya bisa diubah lewat 2.4 GHz (app resmi: kabel = 1000 Hz)".into());
        }
        if !(1..=RATES.len() as u8).contains(&new.rate_idx) {
            return Err("polling rate tidak valid".into());
        }
        f[O_RATE] = new.rate_idx;
    }
    if new.active_stage != cur.active_stage {
        if !(1..=cur.dpi_count).contains(&new.active_stage) {
            return Err(format!("stage aktif harus 1..{}", cur.dpi_count));
        }
        f[O_STAGE] = new.active_stage;
    }
    for i in 0..STAGES {
        let (n, c) = (new.dpi[i], cur.dpi[i]);
        if n == c || n == 0 {
            continue;
        }
        if i >= cur.dpi_count as usize {
            return Err(format!("DPI stage {} tidak dipakai mouse", i + 1));
        }
        if !dpi_shown(n) {
            return Err(format!("DPI {n} tidak didukung mouse ini"));
        }
        f[O_DPI + 2 * i..O_DPI + 2 * i + 2].copy_from_slice(&n.to_le_bytes());
    }
    if new.scroll_reversed != cur.scroll_reversed {
        f[O_SCROLL] = new.scroll_reversed as u8;
    }
    Ok(f)
}

/// `f` differs from the unchanged write frame of the last read only in the fields the page lets the user change
/// (rate, active stage, DPI of the active stages, scroll), and a changed DPI is one the page can set.
pub fn only_fields_changed(last: &Frame, f: &Frame) -> bool {
    let base = base_write(last);
    let count = last[O_COUNT] as usize;
    let field = |k: usize| k == O_RATE || k == O_STAGE || k == O_SCROLL || (O_DPI..O_DPI + 2 * count).contains(&k);
    (0..LEN).all(|k| f[k] == base[k] || field(k))
        && (0..count).all(|i| dpi_at(f, i) == dpi_at(last, i) || dpi_shown(dpi_at(f, i)))
}

/// Both write guards: the whitelist and "the last read with only the user fields changed". Checked in `send`, and
/// in `apply_settings` before `send`, so a refused frame is an error, not a dropped connection.
fn write_ok(last: Option<&Frame>, f: &Frame) -> Result<(), String> {
    if !allowed(f) {
        return Err(format!("frame {:02X?} tidak ada di whitelist Noir", &f[..12]));
    }
    if f[1] == WR_SET && !last.is_some_and(|l| only_fields_changed(l, f)) {
        return Err("frame tulis tidak cocok dengan bacaan terakhir".into());
    }
    Ok(())
}

/// A DPI-button notification noted before a settings reply is older than that reply: the reply's stage and rate
/// replace it (the event still fires), so State never goes back to the older stage after the read.
pub(super) fn supersede(notified: &mut Option<(u8, u8)>, read: &Settings) {
    if notified.is_some() {
        *notified = Some((read.active_stage, read.rate_idx));
    }
}

/// (VID, PID, dongle) of every plugged-in interface on the YJX VIDs, cable first, from one listing.
fn yjx_ids(present: &[(u16, u16)]) -> Vec<(u16, u16, bool)> {
    [(VID_CABLE, false), (VID_DONGLE, true)]
        .into_iter()
        .flat_map(|(vid, dongle)| present.iter().filter(move |(v, _)| *v == vid).map(move |&(v, p)| (v, p, dongle)))
        .collect()
}

/// `AA 30`: battery level [8] (0 = unknown, as the YJX Hub drivers treat it), charging [9].
pub fn parse_battery(r: &[u8]) -> Option<Battery> {
    if r.len() < 10 || r[0] != 0xAA || r[1] != BATTERY || r[8] > 100 {
        return None;
    }
    Some(Battery { percent: (r[8] >= 1).then_some(r[8]), charging: r[9] == 1, ..Battery::now() })
}

/// `AA FA` with [8] = 0xD0: the YJX chip's battery note, [9] percent 1..100, [10] = 1 while charging (captured on
/// the user's Spirit, same chip and frame: protocol.rs `Notify::Battery`; sent when the mouse goes on / off a dock).
pub fn parse_battery_note(r: &[u8]) -> Option<Battery> {
    if r.len() < 11 || r[0] != 0xAA || r[1] != NOTIFY || r[8] != 0xD0 || !(1..=100).contains(&r[9]) {
        return None;
    }
    Some(Battery { percent: Some(r[9]), charging: r[10] == 1, ..Battery::now() })
}

/// A battery reading as shown: the cable (or the dock note) means charging, an unknown level keeps the last known
/// one. None when the level is unknown and nothing says charging (no reading worth showing).
pub(super) fn battery_shown(mut b: Battery, cable: bool, dock: bool, prev: Option<&Battery>) -> Option<Battery> {
    b.charging |= cable || dock;
    if b.percent.is_none() && !b.charging {
        return None;
    }
    Some(b.keep(prev))
}

/// A DPI-button stage the window can show: inside the mouse's stage count when the settings are known.
pub(super) fn stage_fits(stage: u8, set: Option<&Settings>) -> bool {
    stage >= 1 && set.is_none_or(|s| stage <= s.dpi_count)
}

/// `AA FA` with [8] = 0x10: the stage the DPI button picked (1-based, `o[9]-1` + 1) and the rate code.
pub fn parse_notify(r: &[u8]) -> Option<(u8, u8)> {
    if r.len() < 11 || r[0] != 0xAA || r[1] != NOTIFY || r[8] != 0x10 {
        return None;
    }
    (1..=STAGES as u8).contains(&r[9]).then_some((r[9], r[10]))
}

/// getVersionInfo: digits at 23, 24, 25 (anything else = 0).
pub fn parse_version(r: &[u8]) -> Option<String> {
    if r.len() < 26 || r[0] != 0xAA || r[1] != FW {
        return None;
    }
    let d = |b: u8| if b.is_ascii_digit() { b as char } else { '0' };
    Some(format!("{}.{}.{}", d(r[23]), d(r[24]), d(r[25])))
}

/// Windows input reports start with the report ID (0 here); strip it.
pub(super) fn strip(r: &[u8]) -> &[u8] {
    if r.len() == LEN + 1 && r[0] == 0 {
        &r[1..]
    } else {
        r
    }
}

struct Path {
    path: String,
    model: &'static str,
    dongle: bool,
}

/// Every E1 / S1 config collection plugged in, cable first. Lists and queries only. Runs every connect round (the
/// driver is unfiltered in device.rs): with nothing on A8A4/A8A5 it costs one path listing, no device query.
fn scan() -> Vec<Path> {
    let mut out = Vec::new();
    for (vid, pid, dongle) in yjx_ids(&hid::present_ids()) {
        for (path, name) in hid::find_named(vid, pid, USAGE_PAGE, Some(USAGE)) {
            if let Some(model) = model_of(&name) {
                out.push(Path { path, model, dongle });
            }
        }
    }
    out
}

fn presence(paths: &[Path]) -> (bool, bool) {
    (paths.iter().any(|p| p.dongle), paths.iter().any(|p| !p.dongle))
}

/// Noir E1 / S1.
#[derive(Default)]
pub struct NoirYjx {
    dev: Option<hid::Device>,
    model: &'static str,
    dongle: bool,
    present: (bool, bool),
    /// Last checked settings reply (a write must be it with only the user fields changed).
    last: Option<Frame>,
    /// Button table as read last (a button write must be it with only remappable buttons changed).
    last_buttons: Option<Records>,
    /// This mouse's original settings and buttons are saved (`backup`).
    saved: bool,
    /// DPI button press not handled yet: (stage, rate code).
    notified: Option<(u8, u8)>,
    /// Battery reading the mouse sent on its own (`AA 30` or the D0 note), not handled yet.
    bat_note: Option<Battery>,
    /// The last D0 battery note said "charging" (dock: the polled `AA 30` may not say so).
    dock_charging: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl NoirYjx {
    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn note(&mut self, r: &[u8]) {
        if let Some(n) = parse_notify(r) {
            self.notified = Some(n);
        } else if let Some(b) = parse_battery_note(r) {
            self.dock_charging = b.charging;
            self.bat_note = Some(b);
        }
    }

    /// Sends one whitelisted frame (stale input drained first).
    fn send(&mut self, f: &Frame) -> Result<(), String> {
        write_ok(self.last.as_ref(), f)?;
        if f[1] == WR_BTN && !self.last_buttons.is_some_and(|old| buttons_write_ok(&old, f)) {
            return Err("tabel tombol tidak cocok dengan bacaan terakhir".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.take(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; LEN + 1];
        let mut seen = Vec::new();
        for _ in 0..MAX_DRAIN {
            match dev.read_timeout(&mut buf, 0) {
                Ok(n) if n > 0 => seen.push(strip(&buf[..n]).to_vec()),
                _ => break,
            }
        }
        let res = dev.write_report(0, f).map(|_| ());
        for r in seen {
            self.note(&r);
        }
        res
    }

    /// Sends `f` and waits for `AA <cmd>`; notifications never count as the reply.
    fn request(&mut self, f: &Frame, wait: Duration) -> Result<Vec<u8>, String> {
        self.send(f)?;
        self.reply(f[1], wait)
    }

    /// Waits for `AA <cmd>`.
    fn reply(&mut self, cmd: u8, wait: Duration) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.reply.take().filter(|r| r[1] == cmd).map(|r| r.to_vec()).ok_or("mouse tidak merespon".into());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; LEN + 1];
        let mut seen = Vec::new();
        let end = Instant::now() + wait;
        let mut out = Err("mouse tidak merespon (sleep / jauh dari dongle?)".to_string());
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = match dev.read_timeout(&mut buf, left.as_millis().max(1) as i32) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    out = Err(e);
                    break;
                }
            };
            let r = strip(&buf[..n]);
            if r.len() >= 2 && r[0] == 0xAA && r[1] == cmd && r[1] != NOTIFY {
                out = Ok(r.to_vec());
                break;
            }
            seen.push(r.to_vec());
        }
        for r in seen {
            self.note(&r);
        }
        out
    }

    fn read_settings(&mut self, tries: usize) -> Result<(Frame, Settings), String> {
        let mut last = String::new();
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            match self.request(&req_settings(), REPLY_TIMEOUT).and_then(|r| check_reply(&r)) {
                Ok(f) => {
                    let set = parse(&f);
                    self.last = Some(f);
                    supersede(&mut self.notified, &set);
                    return Ok((f, set));
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn read_buttons(&mut self) -> Result<Records, String> {
        let mut last = String::new();
        for attempt in 0..READ_TRIES {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            match self.request(&req_buttons(), REPLY_TIMEOUT).and_then(|r| button_records(&r)) {
                Ok(b) => {
                    self.last_buttons = Some(b);
                    return Ok(b);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// setMouseKeys and the table read back. `old`: the table as read before this change.
    fn write_buttons(&mut self, old: &Records, new: &Records) -> Result<Records, String> {
        self.last_buttons = Some(*old);
        self.send(&req_write_buttons(new))?;
        sleep(WRITE_PAUSE);
        self.read_buttons().map_err(|e| format!("read-back tombol gagal: {e}"))
    }

    /// Saves the settings and the button table before Wispmouse changes a button for the first time since the mouse was
    /// opened. No file, no write. The macro memory has no proven read, so there is no copy of it.
    fn backup(&mut self, settings: &Frame, buttons: &Records) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let dir = CONFIG_DIR.get().map(|d| d.join("mouse-backup"));
        #[cfg(test)]
        let dir = self.sim.as_ref().map(|s| s.dir.clone()).or(dir);
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let data = serde_json::json!({ "settings": hex(settings), "buttons-1": hex(buttons.as_flattened()) });
        super::yjx::save_copy(dir, CAPS_YJX.id, "x", data)?;
        self.saved = true;
        Ok(())
    }

    /// Over the cable the page shows only the stored rate (no choice): the window gets just that one.
    /// The E1 has no DPI button to change.
    fn limits(&self, set: &Settings) -> Option<Limits> {
        let hz = (set.rate_idx as usize).checked_sub(1).and_then(|i| RATES.get(i));
        let l = Limits {
            rates_hz: hz.filter(|_| !self.dongle).map(|&hz| vec![hz]),
            remappable: (self.model == MODELS[0].1).then(|| vec![1, 2, 3, 4]),
            ..Default::default()
        };
        (l != Limits::default()).then_some(l)
    }

    fn show(&self, cx: &Ctx, set: Settings) {
        let limits = self.limits(&set);
        cx.update(|s| {
            s.limits = limits;
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
    }

    fn battery(&mut self, cx: &Ctx, wait: Duration) -> Option<Battery> {
        let r = self.request(&req_battery(), wait).ok()?;
        let st = cx.state();
        let shown = battery_shown(parse_battery(&r)?, st.cable, self.dock_charging, st.battery.as_ref());
        if shown.is_none() {
            cx.level_is_old();
        }
        shown
    }

    fn emit_stage(&mut self, cx: &Ctx) {
        if let Some(raw) = self.bat_note.take() {
            let st = cx.state();
            if let Some(b) = battery_shown(raw, st.cable, self.dock_charging, st.battery.as_ref()) {
                cx.update(|s| s.battery = Some(b));
            }
        }
        if let Some((stage, rate)) = self.notified.take() {
            // a stage above the mouse's count: State is updated (rate), but there is no stage to pop up
            let ev = if stage_fits(stage, cx.state().settings.as_ref()) { Event::DpiButton(stage) } else { Event::Changed };
            cx.update_event(
                |s| {
                    if let Some(set) = s.settings.as_mut() {
                        if stage <= set.dpi_count {
                            set.active_stage = stage;
                        }
                        if (1..=RATES.len() as u8).contains(&rate) {
                            set.rate_idx = rate;
                        }
                    }
                    s.responding = true;
                },
                ev,
            );
            // what the mouse holds changed: the next write must start from a new read
            self.last = None;
        }
    }
}

impl Driver for NoirYjx {
    fn caps(&self) -> &'static Caps {
        &CAPS_YJX
    }

    /// Cable first. A path that opens but gives no valid settings is skipped, except the last one (a sleeping
    /// mouse behind its dongle still shows as connected).
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let paths = scan();
        if paths.is_empty() {
            return Connect::Absent;
        }
        let present = presence(&paths);
        let n = paths.len();
        let mut last_err = None;
        for (i, p) in paths.into_iter().enumerate() {
            let d = match hid::Device::open(&p.path) {
                Ok(d) => d,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            self.dev = Some(d);
            self.model = p.model;
            self.dongle = p.dongle;
            if i + 1 < n && self.read_settings(1).is_err() {
                self.dev = None;
                continue;
            }
            self.present = present;
            cx.update(|s| {
                s.connected = true;
                s.responding = false;
                // plugged in by cable (charging), also when the dongle path is the one that answered
                s.cable = present.1;
                s.mode = Some(if p.dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                s.error = None;
            });
            return Connect::Ok;
        }
        match last_err {
            Some(e) => cx.update(|s| s.error = Some(format!("gagal membuka device: {e}"))),
            None => cx.update(|s| s.error = Some("mouse tidak merespon".into())),
        }
        Connect::Failed
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.last = None;
        self.last_buttons = None;
        self.saved = false;
        self.notified = None;
        self.bat_note = None;
        self.dock_charging = false;
    }

    fn plug_changed(&mut self) -> bool {
        presence(&scan()) != self.present
    }

    /// The configurator's order on connect: battery, settings, version.
    fn read_all(&mut self, cx: &Ctx) {
        let bat = self.battery(cx, REPLY_TIMEOUT);
        let set = self.read_settings(READ_TRIES);
        let version = self.request(&req_firmware(), REPLY_TIMEOUT).ok().and_then(|r| parse_version(&r));
        // a silent mouse is not asked again; an unanswered read keeps the buttons shown
        let buttons = if set.is_ok() { self.read_buttons().ok() } else { None };
        let model = self.model.to_string();
        let receiver = if self.dongle { MODE_DONGLE.to_string() } else { String::new() };
        let fw = Firmware { name: model.clone(), receiver, mouse: version.unwrap_or_default(), model, max_dpi: DPI_MAX };
        match set {
            Ok((_, set)) => self.show(cx, set),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
        cx.update(|s| {
            s.firmware = Some(fw);
            if bat.is_some() {
                s.battery = bat;
            }
            if let Some(b) = &buttons {
                s.buttons = Some(shown_buttons(b));
            }
        });
        self.emit_stage(cx);
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.battery(cx, REPLY_TIMEOUT)
    }

    /// The DPI button is heard (`AA FA`), but the settings are read again before a tray change anyway.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (_, set) = self.read_settings(READ_TRIES).map_err(|e| format!("baca setting gagal: {e}"))?;
        self.show(cx, set.clone());
        Ok(Some(set))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; LEN + 1];
        for _ in 0..MAX_DRAIN {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    let r = strip(&buf[..n]).to_vec();
                    if let Some(b) = parse_battery(&r) {
                        self.bat_note = Some(b);
                    }
                    self.note(&r);
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        self.emit_stage(cx);
    }

    /// setMouseConfigData: a read in this apply (never an older one: light mode and the rest can change on the
    /// mouse without an event Wispmouse handles, and the whole frame is written back), the frame built from it with
    /// only the changed fields, then a read-back.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let (r, cur) = self.read_settings(READ_TRIES).map_err(|e| format!("baca setting gagal: {e}"))?;
        check_settings(&CAPS_YJX, DPI_MAX, &for_check(&new), &cur)?;
        let want = patch(&r, &new, !self.dongle)?;
        if want == base_write(&r) {
            return Ok(());
        }
        // refused before anything is written: an error, not a dropped connection
        write_ok(Some(&r), &want)?;
        if let Err(e) = self.send(&want) {
            self.drop_device(cx, format!("koneksi terputus: {e}"));
            return Err(format!("tulis setting gagal: {e}"));
        }
        sleep(WRITE_PAUSE);
        let (after_raw, after) = self.read_settings(READ_TRIES).map_err(|e| format!("read-back gagal: {e}"))?;
        let ok = base_write(&after_raw) == want;
        self.show(cx, after);
        self.emit_stage(cx);
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }

    /// setMouseKeys on a fresh read, then a read-back. When that is not what was written, the old table goes back.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let (settings, _) = self.read_settings(READ_TRIES).map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = self.read_buttons().map_err(|e| format!("baca tombol gagal: {e}"))?;
        let want = patch_buttons(&cur, &new, self.model == MODELS[1].1)?;
        let mut now = Some(cur);
        let mut res = Ok(());
        if want != cur {
            self.backup(&settings, &cur)?;
            match self.write_buttons(&cur, &want) {
                Ok(after) if after == want => now = Some(after),
                first => {
                    now = self.write_buttons(&cur, &cur).ok().or(first.as_ref().ok().copied());
                    res = Err(first.err().unwrap_or("read-back tidak cocok dengan yang ditulis".into()));
                }
            }
        }
        cx.update(|s| {
            if let Some(b) = &now {
                s.buttons = Some(shown_buttons(b));
            }
            s.error = None;
        });
        self.emit_stage(cx);
        res
    }

    /// setMacro: the whole memory in chunks, then the commit. Like the page, each frame waits for an answer at most
    /// 500 ms; a mouse that does answer gets a lost frame again (`protocol::send_macro`). Nothing can be read back; a
    /// settings read after it shows the mouse still listens.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], _keep: &[u8]) -> Result<(), String> {
        let slots: Vec<_> = slots.iter().map(|m| m.as_ref().map(|m| m.events.clone()).unwrap_or_default()).collect();
        let frames = req_macros(&macro_pool(&slots)?);
        self.read_settings(READ_TRIES).map_err(|e| format!("baca setting gagal: {e}"))?;
        let sent = protocol::send_macro(&frames, false, |f, _| {
            if let Err(e) = self.send(f) {
                self.drop_device(cx, format!("koneksi terputus: {e}"));
                return Err(format!("upload macro: {e}"));
            }
            Ok(self.reply(f[1], REPLY_TIMEOUT).is_ok())
        });
        let r = self.read_settings(READ_TRIES);
        self.emit_stage(cx);
        sent?;
        r.map(|_| ()).map_err(|e| format!("macro mungkin belum tersimpan, simpan lagi: {e}"))
    }
}

// ---------- Noir M2 / M2 Pro / M2 Mg (detected only) ----------
//
// - Noir M2: native MFC app "GamingMouse_MDZ" (`Noir M2 Driver V1.1.11.exe`, Inno Setup 6). After HidD_GetAttributes
//   it compares VID 0x04F3 with PID 0x026E and 0x026F (0x430069.., five call sites); which PID is the dongle is not
//   shown. Protocol (HidD_SetFeature / GetFeature, report lengths 32 / 10) not analysed.
// - Noir M2 Pro / M2 Mg: .NET `DriverCore.exe` ("XviFWProtocol", HidSharp feature reports), model table
//   `Config/xvi_models.xlsx`: M2 Pro wired 2023:F036, wireless 2023:F038; M2 Mg wired 373E:0005, wireless
//   373E:0006, MI_02. The bootloader PIDs in the same table (F035/F037, B005/B006) are left out on purpose.

/// One detectable mouse interface; `dongle` None = not known which side it is.
struct Seen {
    vid: u16,
    pid: u16,
    name: &'static str,
    dongle: Option<bool>,
}

/// In order of preference: cables first.
const SEEN: [Seen; 6] = [
    Seen { vid: 0x2023, pid: 0xF036, name: "Noir M2 Pro", dongle: Some(false) },
    Seen { vid: 0x373E, pid: 0x0005, name: "Noir M2 Mg", dongle: Some(false) },
    Seen { vid: 0x04F3, pid: 0x026E, name: "Noir M2", dongle: None },
    Seen { vid: 0x04F3, pid: 0x026F, name: "Noir M2", dongle: None },
    Seen { vid: 0x2023, pid: 0xF038, name: "Noir M2 Pro", dongle: Some(true) },
    Seen { vid: 0x373E, pid: 0x0006, name: "Noir M2 Mg", dongle: Some(true) },
];

pub static CAPS_OTHER: Caps = Caps {
    id: "noir-other",
    name: "Noir",
    models: &["Noir M2 (terdeteksi saja)", "Noir M2 Pro (terdeteksi saja)", "Noir M2 Mg (terdeteksi saja)"],
    verified: false,
    settings: false,
    dpi_min: 0,
    dpi_max: 0,
    dpi_step: 1,
    rates_hz: &[],
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 0,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: super::NO_ONBOARD,
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    // nothing is ever sent, so the official apps need no guard
    official_exe: None,
    usb_ids: &[(0x2023, 0xF036), (0x373E, 0x0005), (0x04F3, 0x026E), (0x04F3, 0x026F), (0x2023, 0xF038), (0x373E, 0x0006)],
};

fn pick(plugged: &[(u16, u16)]) -> Option<&'static Seen> {
    SEEN.iter().find(|m| plugged.contains(&(m.vid, m.pid)))
}

fn plugged_now() -> Vec<(u16, u16)> {
    let mut vids: Vec<u16> = SEEN.iter().map(|m| m.vid).collect();
    vids.sort();
    vids.dedup();
    vids.into_iter().flat_map(|v| hid::pids_of(v).into_iter().map(move |p| (v, p))).collect()
}

/// Detected-only Noir mice: no HID handle is opened, no byte is sent.
#[derive(Default)]
pub struct NoirDetected {
    mouse: Option<&'static Seen>,
}

impl Driver for NoirDetected {
    fn caps(&self) -> &'static Caps {
        &CAPS_OTHER
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let Some(m) = pick(&plugged_now()) else { return Connect::Absent };
        self.mouse = Some(m);
        cx.update(|s| {
            s.connected = true;
            s.responding = true;
            s.cable = m.dongle == Some(false);
            s.mode = m.dongle.map(|d| if d { MODE_DONGLE } else { MODE_CABLE }.to_string());
            s.error = None;
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.mouse.is_some()
    }

    fn release(&mut self) {
        self.mouse = None;
    }

    fn plug_changed(&mut self) -> bool {
        let Some(m) = self.mouse else { return false };
        pick(&plugged_now()).map(|n| (n.vid, n.pid)) != Some((m.vid, m.pid))
    }

    fn read_all(&mut self, cx: &Ctx) {
        let Some(m) = self.mouse else { return };
        let model = m.name.to_string();
        let receiver = if m.dongle == Some(true) { MODE_DONGLE.into() } else { String::new() };
        cx.update(|s| {
            s.firmware = Some(Firmware { name: model.clone(), receiver, mouse: String::new(), model, max_dpi: 0 });
            s.responding = true;
            s.error = None;
        });
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Err("Mouse Noir ini belum bisa diatur di Wispmouse (terdeteksi saja).".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        let mut n = f.len();
        while n > 4 && f[n - 1] == 0 {
            n -= 1;
        }
        f[..n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }
    fn bytes(s: &str) -> Frame {
        let v: Vec<u8> = s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
        let mut f = [0u8; LEN];
        f[..v.len()].copy_from_slice(&v);
        f
    }

    /// A settings reply (report ID stripped): light 1, rate code 3 (500 Hz), 6 stages, stage 2,
    /// DPI 800/1600/2400/3200/5000/12000, odd bytes in the unused area (25, 30, 40, 55, 63) the configurator
    /// never writes back, scroll 0, LOD 1, sensor 0x35, debounce 8, sleep 10, high speed 0, wake/move 0x11.
    const REPLY: &str = "AA 0E A5 0B 30 01 01 01 00 01 03 06 02 20 03 40 06 60 09 80 0C 88 13 E0 2E 11 00 00 00 00 22 00 00 00 00 00 00 00 00 00 33 00 00 00 00 00 00 00 00 01 35 08 0A 00 11 44 00 00 00 00 00 00 00 5A";

    /// Request frames byte for byte as the configurator builds them (`e[1..]`, report ID 0 stripped).
    #[test]
    fn frames_match_official() {
        assert_eq!(hex(&req_settings()), "55 0E A5 0B 30 01 01 01");
        assert_eq!(hex(&req_battery()), "55 30 A5 0B 2E 01 01 01");
        assert_eq!(hex(&req_firmware()), "55 03 00 00");
    }

    /// Write frames as setMouseConfigData builds them from getMouseConfigInfo's parse of REPLY: computed with a
    /// Node transcription of the configurator's own functions (s, l, u, validateDpiValue, getMouseConfigInfo,
    /// setMouseConfigData), see docs/noir-protocol.md.
    #[test]
    fn writes_match_official() {
        let r = check_reply(&bytes(REPLY)).unwrap();
        let same = "55 0F AE 0A 2F 01 01 01 00 01 03 06 02 20 03 40 06 60 09 80 0C 88 13 E0 2E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 35 08 0A 00 11";
        assert_eq!(hex(&base_write(&r)), same);
        let s = parse(&r);
        assert_eq!(hex(&patch(&r, &s, false).unwrap()), same);
        // dpi2 1700, stage 1, 125 Hz, scroll reversed ({...c, dpi2_value:1700, dpi_index:0, report_rate:0, scroll_flag:1})
        let mut n = s.clone();
        n.dpi[1] = 1700;
        n.active_stage = 1;
        n.rate_idx = 1;
        n.scroll_reversed = true;
        let w = patch(&r, &n, false).unwrap();
        assert_eq!(
            hex(&w),
            "55 0F AE 0A 2F 01 01 01 00 01 01 06 01 20 03 A4 06 60 09 80 0C 88 13 E0 2E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 01 35 08 0A 00 11"
        );
        assert!(allowed(&w) && only_fields_changed(&r, &w));
        // dpi6 10050, stage 6
        let mut n2 = s.clone();
        n2.dpi[5] = 10050;
        n2.active_stage = 6;
        assert_eq!(
            hex(&patch(&r, &n2, false).unwrap()),
            "55 0F AE 0A 2F 01 01 01 00 01 03 06 06 20 03 40 06 60 09 80 0C 88 13 42 27 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 35 08 0A 00 11"
        );
    }

    #[test]
    fn replies() {
        let r = check_reply(&bytes(REPLY)).unwrap();
        let s = parse(&r);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.scroll_reversed, s.debounce_ms), (3, 6, 2, false, 8));
        assert_eq!(s.dpi, crate::protocol::stages([800, 1600, 2400, 3200, 5000, 12000]));
        // not a settings reply / placeholder blocks the configurator replaces by defaults
        let mut bad = bytes(REPLY);
        bad[1] = 0x30;
        assert!(check_reply(&bad).is_err());
        for fill in [0x00, 0xFF] {
            let mut p = bytes(REPLY);
            p[O_DPI..O_DPI + 3].fill(fill);
            assert!(check_reply(&p).is_err());
        }
        // values that could not be written back unchanged
        for (k, v) in [(O_RATE, 0), (O_RATE, 5), (O_COUNT, 0), (O_COUNT, 7), (O_STAGE, 0), (O_STAGE, 7)] {
            let mut p = bytes(REPLY);
            p[k] = v;
            assert!(check_reply(&p).is_err(), "{k} = {v}");
        }
        let mut p = bytes(REPLY);
        p[O_DPI + 2..O_DPI + 4].copy_from_slice(&40u16.to_le_bytes());
        assert!(check_reply(&p).is_err(), "below validateDpiValue's 50");
        // a DPI the page could not set (100, or not a multiple of 50) is shown as 0 = keep, and kept
        let mut p = bytes(REPLY);
        p[O_DPI + 4..O_DPI + 6].copy_from_slice(&1234u16.to_le_bytes());
        let r2 = check_reply(&p).unwrap();
        let s2 = parse(&r2);
        assert_eq!(s2.dpi[2], 0);
        let mut n = s2.clone();
        n.dpi[0] = 900;
        let w = patch(&r2, &n, false).unwrap();
        assert_eq!(dpi_at(&w, 2), 1234);
        // kept as read, like the configurator writes it back: whitelisted and matching the read
        assert!(allowed(&w) && only_fields_changed(&r2, &w));
        // check_settings takes the 0 through for_check (it rejects the raw 0 itself)
        check_settings(&CAPS_YJX, DPI_MAX, &for_check(&n), &s2).unwrap();
        assert!(check_settings(&CAPS_YJX, DPI_MAX, &n, &s2).is_err());
        // short / foreign replies
        assert!(check_reply(&bytes(REPLY)[..20]).is_err());
        assert_eq!(parse_battery(&bytes("AA 30 A5 0B 2E 01 01 01 57 01")), Some(Battery { percent: Some(87), charging: true, ..Battery::now() }));
        assert_eq!(parse_battery(&bytes("AA 30 A5 0B 2E 01 01 01 C8 00")), None);
        assert_eq!(parse_notify(&bytes("AA FA 00 00 00 00 00 00 10 03 04")), Some((3, 4)));
        assert_eq!(parse_notify(&bytes("AA FA 00 00 00 00 00 00 11 03 04")), None);
        let mut v = bytes("AA 03");
        v[23..26].copy_from_slice(b"12x");
        assert_eq!(parse_version(&v).as_deref(), Some("1.2.0"));
    }

    #[test]
    fn whitelist() {
        assert!(allowed(&req_settings()) && allowed(&req_battery()) && allowed(&req_firmware()));
        let r = check_reply(&bytes(REPLY)).unwrap();
        assert!(allowed(&base_write(&r)));
        // never: lights, malformed frames, anything else (configurator frames with other commands)
        for head in [
            &[0x55, 0x08, 0xA5, 0x0B, 0x2C, 1][..],
            &[0x55, 0x09, 0xA5, 0x22, 0x2C, 0, 0, 0, 0, 0x20][..], // setMouseKeys without its constant records
            &[0x55, 0x10, 0xA5, 0x22][..],                   // the Spirit's macro commit
            &[0x55, 0x0D, 0x00, 0x00, 0x04][..],             // macro chunk with a wrong check byte
            &[0x55, 0x21, 0x00, 0x00, 0x03][..],             // setLightMode
            &[0x55, 0x0E, 0xA5, 0x0B, 0x30, 0x01, 0x01, 0x02][..],
            &[0x55, 0x03, 0x01][..],
        ] {
            assert!(!allowed(&frame(head)), "{head:02X?}");
        }
        let check = |f: fn(&mut Frame)| {
            let mut w = base_write(&r);
            f(&mut w);
            allowed(&w)
        };
        assert!(!check(|w| w[O_RATE] = 5), "no 2000 Hz or higher");
        assert!(!check(|w| w[O_RATE] = 0));
        assert!(!check(|w| w[O_STAGE] = 7));
        assert!(!check(|w| w[O_COUNT] = 0));
        assert!(!check(|w| w[O_SCROLL] = 2));
        assert!(!check(|w| w[30] = 1), "bytes the configurator leaves 0");
        assert!(!check(|w| w[60] = 1));
        assert!(!check(|w| w[3] = 0x0B), "header");
        // DPI: the whitelist takes validateDpiValue's 50..50000 (a stored value written back as read); a new value
        // must also be one the page can set (only_fields_changed)
        assert!(!check(|w| w[O_DPI..O_DPI + 2].copy_from_slice(&50001u16.to_le_bytes())));
        assert!(!check(|w| w[O_DPI..O_DPI + 2].copy_from_slice(&49u16.to_le_bytes())));
        for v in [12050u16, 150] {
            let mut w = base_write(&r);
            w[O_DPI..O_DPI + 2].copy_from_slice(&v.to_le_bytes());
            assert!(allowed(&w) && !only_fields_changed(&r, &w), "{v}");
        }
        let mut w = base_write(&r);
        w[O_DPI..O_DPI + 2].copy_from_slice(&200u16.to_le_bytes());
        assert!(allowed(&w) && only_fields_changed(&r, &w));
        // a frame that changes something outside the user fields does not match the last read
        let mut w = base_write(&r);
        w[O_DEBOUNCE] = 4;
        assert!(allowed(&w) && !only_fields_changed(&r, &w));
        let mut w = base_write(&r);
        w[O_LIGHT] = 0;
        assert!(!only_fields_changed(&r, &w));
    }

    #[test]
    fn patch_rules() {
        let r = check_reply(&bytes(REPLY)).unwrap();
        let s = parse(&r);
        // polling: not over the cable (the page shows a fixed 1000 there)
        let mut n = s.clone();
        n.rate_idx = 4;
        assert!(patch(&r, &n, true).is_err());
        assert_eq!(patch(&r, &n, false).unwrap()[O_RATE], 4);
        // nothing the E1/S1 page does not offer
        let mut d = s.clone();
        d.debounce_ms = 4;
        assert!(patch(&r, &d, false).is_err());
        let mut c = s.clone();
        c.dpi_count = 4;
        assert!(patch(&r, &c, false).is_err());
        let mut x = s.clone();
        x.extras.insert("lod".into(), 2);
        assert!(patch(&r, &x, false).is_err());
        // DPI outside the page's 200..12000 by 50
        for v in [150, 12050, 1625] {
            let mut p = s.clone();
            p.dpi[0] = v;
            assert!(patch(&r, &p, false).is_err(), "{v}");
        }
        // a stage the mouse does not use (4 stages) cannot be set
        let mut p4 = bytes(REPLY);
        p4[O_COUNT] = 4;
        let r4 = check_reply(&p4).unwrap();
        let mut s4 = parse(&r4);
        s4.dpi[5] = 1000;
        assert!(patch(&r4, &s4, false).is_err());
        // the cable sees only its stored rate
        let mut y = NoirYjx::default();
        assert_eq!(y.limits(&s).and_then(|l| l.rates_hz), Some(vec![500]));
        y.dongle = true;
        assert_eq!(y.limits(&s), None);
        y.model = MODELS[0].1;
        assert_eq!(y.limits(&s).and_then(|l| l.remappable), Some(vec![1, 2, 3, 4]), "E1: no DPI button");
        y.model = MODELS[1].1;
        assert_eq!(y.limits(&s), None);
        // check_settings accepts what parse shows
        check_settings(&CAPS_YJX, DPI_MAX, &s, &s).unwrap();
    }

    /// Review fixes: KEEP DPI end to end, the send guards, notifications older than a read, the scan listing.
    #[test]
    fn keep_dpi_and_guards() {
        // stage 1 stored at 100 (below the page's 200), stage 4 at 16000 (above its 12000): shown as 0 = keep
        let mut p = bytes(REPLY);
        p[O_DPI..O_DPI + 2].copy_from_slice(&100u16.to_le_bytes());
        p[O_DPI + 6..O_DPI + 8].copy_from_slice(&16000u16.to_le_bytes());
        let r = check_reply(&p).unwrap();
        let s = parse(&r);
        assert_eq!((s.dpi[0], s.dpi[3]), (0, 0));
        // a polling change on that mouse: checked, patched, whitelisted, stored DPIs untouched
        let mut n = s.clone();
        n.rate_idx = 4;
        check_settings(&CAPS_YJX, DPI_MAX, &for_check(&n), &s).unwrap();
        let w = patch(&r, &n, false).unwrap();
        assert_eq!((dpi_at(&w, 0), dpi_at(&w, 3), w[O_RATE]), (100, 16000, 4));
        assert!(write_ok(Some(&r), &w).is_ok());
        // an explicit pick replaces a kept value
        let mut n = s.clone();
        n.dpi[0] = 400;
        assert_eq!(dpi_at(&patch(&r, &n, false).unwrap(), 0), 400);
        // a frame that sets a DPI the page cannot set as a new value is refused, even inside 50..50000
        for v in [1234u16, 100, 16000] {
            let mut f = base_write(&bytes_checked(REPLY));
            f[O_DPI..O_DPI + 2].copy_from_slice(&v.to_le_bytes());
            assert!(allowed(&f), "{v} is in validateDpiValue's range");
            assert!(write_ok(Some(&bytes_checked(REPLY)), &f).is_err(), "{v} as a new value");
        }
        // outside validateDpiValue's range: never, kept or not
        let mut f = base_write(&r);
        f[O_DPI..O_DPI + 2].copy_from_slice(&40u16.to_le_bytes());
        assert!(!allowed(&f));
        // a write needs a read to compare with
        assert!(write_ok(None, &base_write(&r)).is_err());
        assert!(write_ok(None, &req_settings()).is_ok());
        assert!(write_ok(Some(&r), &frame(&[0x55, 0x21])).is_err());
    }

    fn bytes_checked(s: &str) -> Frame {
        check_reply(&bytes(s)).unwrap()
    }

    /// A DPI-button press noted before a settings reply never puts its older stage over that reply in State.
    #[test]
    fn notification_older_than_read() {
        let s = parse(&bytes_checked(REPLY)); // stage 2, rate code 3
        let mut n = Some((5, 1));
        supersede(&mut n, &s);
        assert_eq!(n, Some((2, 3)), "event still fires, with the read's values");
        let mut none = None;
        supersede(&mut none, &s);
        assert_eq!(none, None, "no event made up");
        // emit_stage then shows the read's stage, not the button's
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State { settings: Some(s.clone()), ..Default::default() }));
        let cx = Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) };
        let mut y = NoirYjx { notified: n, ..Default::default() };
        y.emit_stage(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, 2);
    }

    /// apply_settings never writes from an older read: without an answer to its own read nothing is sent, and the
    /// device is not dropped for it.
    #[test]
    fn apply_reads_first() {
        use std::sync::{Arc, Mutex};
        let r = bytes_checked(REPLY);
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let cx = Ctx { shared, on_event: Box::new(|_, _| {}) };
        let mut y = NoirYjx { last: Some(r), dongle: true, ..Default::default() };
        let mut n = parse(&r);
        n.rate_idx = 4;
        let e = y.apply_settings(&cx, n).unwrap_err();
        assert!(e.starts_with("baca setting gagal"), "{e}");
    }

    /// Audit B (noir 330-335): 0 % is unknown, the cable and the D0 dock note mean charging, an unknown level keeps the
    /// last known one.
    #[test]
    fn battery_rules() {
        let bat = |p: Option<u8>, c: bool| Battery { percent: p, charging: c, ..Battery::now() };
        assert_eq!(parse_battery(&bytes("AA 30 A5 0B 2E 01 01 01 00 00")), Some(bat(None, false)));
        // reply says not charging, but the cable is in
        assert_eq!(battery_shown(bat(Some(64), false), true, false, None), Some(bat(Some(64), true)));
        assert_eq!(battery_shown(bat(Some(64), false), false, true, None), Some(bat(Some(64), true)), "dock note");
        assert_eq!(battery_shown(bat(Some(64), false), false, false, None), Some(bat(Some(64), false)));
        // unknown level: kept from before while charging, dropped otherwise
        assert_eq!(battery_shown(bat(None, false), true, false, Some(&bat(Some(70), false))), Some(bat(Some(70), true).old()));
        assert_eq!(battery_shown(bat(None, false), false, false, Some(&bat(Some(70), false))), None);
        // the D0 note (frame as captured on the Spirit, same chip)
        let note = bytes("AA FA A5 58 38 00 00 00 D0 4F 01");
        assert_eq!(parse_battery_note(&note), Some(bat(Some(79), true)));
        assert_eq!(parse_notify(&note), None);
        let mut y = NoirYjx::default();
        y.note(&note);
        assert!(y.dock_charging && y.bat_note == Some(bat(Some(79), true)));
        // emit_stage puts it in State
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let cx = Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) };
        y.emit_stage(&cx);
        assert_eq!(shared.lock().unwrap().battery, Some(bat(Some(79), true)));
    }

    /// Audit B (noir 505): a DPI-button note for a stage above the mouse's count is no stage popup.
    #[test]
    fn stage_note_above_count() {
        use std::sync::{Arc, Mutex};
        let mut s = parse(&bytes_checked(REPLY));
        s.dpi_count = 4;
        s.active_stage = 2;
        let shared = Arc::new(Mutex::new(crate::device::State { settings: Some(s), ..Default::default() }));
        let pops = Arc::new(Mutex::new(Vec::new()));
        let seen = pops.clone();
        let cx = Ctx {
            shared: shared.clone(),
            on_event: Box::new(move |_, e| {
                if let Event::DpiButton(n) = e {
                    seen.lock().unwrap().push(n);
                }
            }),
        };
        let mut y = NoirYjx { notified: Some((6, 4)), ..Default::default() };
        y.emit_stage(&cx);
        assert!(pops.lock().unwrap().is_empty());
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, 2, "stage not changed");
        y.notified = Some((3, 4));
        y.emit_stage(&cx);
        assert_eq!(*pops.lock().unwrap(), vec![3]);
        assert!(stage_fits(6, None) && !stage_fits(0, None));
    }

    /// The scan lists paths once: nothing on the YJX VIDs = no per-PID listing, no device query.
    #[test]
    fn scan_ids() {
        assert!(yjx_ids(&[(0x046D, 0xC52B), (0x3554, 0xF500)]).is_empty());
        assert_eq!(
            yjx_ids(&[(0xA8A5, 0x2255), (0x046D, 0xC52B), (0xA8A4, 0x2255), (0xA8A4, 0x1234)]),
            vec![(0xA8A4, 0x2255, false), (0xA8A4, 0x1234, false), (0xA8A5, 0x2255, true)]
        );
    }

    #[test]
    fn names() {
        assert_eq!(model_of("NOIR E1"), Some("Noir E1"));
        assert_eq!(model_of("Noir S1 2.4G"), Some("Noir S1"));
        assert_eq!(model_of("USB Receiver"), None);
        assert_eq!(model_of("SPIRIT"), None);
        assert_eq!(model_of("ATLAS Lite"), None);
    }

    #[test]
    fn detected_only() {
        assert!(!CAPS_OTHER.settings && CAPS_OTHER.max_stages == 0);
        assert_eq!(CAPS_OTHER.usb_ids.len(), SEEN.len());
        for m in &SEEN {
            assert!(CAPS_OTHER.usb_ids.contains(&(m.vid, m.pid)));
        }
        // bootloader PIDs of the model table are never listed
        for bl in [(0x2023, 0xF035), (0x2023, 0xF037), (0x373E, 0xB005), (0x373E, 0xB006)] {
            assert!(!CAPS_OTHER.usb_ids.contains(&bl));
        }
        // cable first when both are plugged in
        assert_eq!(pick(&[(0x2023, 0xF038), (0x2023, 0xF036)]).map(|m| m.pid), Some(0xF036));
        assert_eq!(pick(&[(0x04F3, 0x026F)]).map(|m| m.name), Some("Noir M2"));
        assert!(pick(&[(0x2023, 0xF035)]).is_none());
    }

    /// A Noir E1 / S1 in memory.
    pub struct Sim {
        settings: Frame,
        buttons: [Button; 10],
        pub reply: Option<Frame>,
        pub dir: std::path::PathBuf,
        writes: Vec<Frame>,
        /// The next button write is stored wrong.
        garble: bool,
        /// Stops answering after this many writes.
        writes_left: usize,
    }

    impl Sim {
        pub fn take(&mut self, f: &Frame) -> Result<(), String> {
            self.reply = None;
            let write = [WR_SET, WR_BTN, MACRO_WR, MACRO_COMMIT].contains(&f[1]);
            if write {
                self.writes.push(*f);
                self.writes_left = self.writes_left.saturating_sub(1);
            }
            if self.writes_left == 0 {
                return Ok(());
            }
            match f[1] {
                RD_SET => self.reply = Some(self.settings),
                RD_BTN => {
                    let mut r = frame(&[0xAA, RD_BTN, 0xA5, 0x0B, 0x2C]);
                    r[8..48].copy_from_slice(self.buttons.as_flattened());
                    self.reply = Some(r);
                }
                WR_BTN => {
                    self.buttons = std::array::from_fn(|i| record(f, i));
                    if std::mem::take(&mut self.garble) {
                        self.buttons[2] = [1, 2, 3, 4];
                    }
                }
                MACRO_WR | MACRO_COMMIT => {
                    self.reply = Some(*f);
                    self.reply.as_mut().unwrap()[0] = 0xAA;
                }
                _ => {}
            }
            Ok(())
        }
    }

    fn sim(model: &'static str) -> (NoirYjx, Ctx) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wisp-noir-{}-{n}", std::process::id()));
        let mut buttons = [[0u8; 4]; 10];
        buttons[..6].copy_from_slice(&STOCK);
        buttons[4] = [0xFF; 4]; // blank from the factory
        let s = Sim { settings: bytes(REPLY), buttons, reply: None, dir, writes: vec![], garble: false, writes_left: usize::MAX };
        let mut y = NoirYjx { model, dongle: true, sim: Some(s), ..Default::default() };
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        y.read_all(&cx);
        (y, cx)
    }

    /// setMouseKeys' frame, computed with a transcription of the configurator's function.
    #[test]
    fn button_frames_match_official() {
        assert_eq!(hex(&req_buttons()), "55 08 A5 0B 2C");
        let mut b = DEFAULT_BUTTONS;
        (b[1], b[2], b[3], b[4]) = ([0x70, 9, 1, MACRO_MODE_ANY], [0; 4], [0x10, 3, 41, 0], [0x30, 0xE9, 0, 0]);
        let want = patch_buttons(&STOCK, &b, false).unwrap();
        let f = req_write_buttons(&want);
        assert_eq!(
            hex(&f),
            "55 09 A5 22 2C 00 00 00 20 01 00 00 70 09 00 03 20 00 00 00 10 03 29 00 30 E9 00 00 21 55 00 00 21 38 01 00 21 38 FF 00 21 AA 00 00 21 61"
        );
        assert!(allowed(&f) && buttons_write_ok(&STOCK, &f));
        assert_eq!(shown_buttons(&want), b);
        for k in [32, 40, 48, 63] {
            let mut bad = f;
            bad[k] ^= 1;
            assert!(!allowed(&bad), "{k}");
        }
        // left never changes, and no record the page cannot make
        for (i, v) in [(0, [0x20, 2, 0, 0]), (3, [0x20, 3, 0, 0]), (3, [0x70, 0, 0, 4]), (3, [0x10, 0, 70, 0])] {
            let mut x = STOCK;
            x[i] = v;
            assert!(!buttons_write_ok(&STOCK, &req_write_buttons(&x)), "{v:02X?}");
        }
    }

    #[test]
    fn button_codes() {
        for a in &ACTIONS {
            let r = encode_button(a.code).unwrap();
            assert_ne!(r[0], 0, "type 0 is a blank record");
            assert_eq!(decode_button(r), a.code, "{}", a.label);
        }
        for (mode, wire) in [(0, 0), (2, 2), (4, 3)] {
            assert_eq!(encode_button([0x70, 2, 1, mode]), Some([0x70, 2, 0, wire]));
            assert_eq!(decode_button([0x70, 2, 0, wire]), [0x70, 2, 1, mode]);
        }
        for bad in [[0x70, 2, 1, 3], [0x70, 10, 1, 0], [0x70, 2, 2, 0], [RAW_BUTTON, 1, 2, 3], [0x10, 16, 4, 0], [0x10, 0, 50, 0]] {
            assert_eq!(encode_button(bad), None, "{bad:02X?}");
        }
        assert_eq!(decode_button([0x70, 2, 0, 4]), [RAW_BUTTON, 0x70, 2, 0]);

        // unknown records and "dpiSwitch" stay byte for byte, an unread entry is no change
        let mut cur = STOCK;
        (cur[2], cur[5]) = ([0x21, 0xAA, 0, 7], DPI_SWITCH);
        let mut new = shown_buttons(&cur);
        assert_eq!((new[2], new[5]), ([RAW_BUTTON, 0x21, 0xAA, 0], DPI_CYCLE));
        new[1] = [0; 4];
        new[3] = [RAW_BUTTON, 0xFF, 0xFF, 0xFF];
        let want = patch_buttons(&cur, &new, true).unwrap();
        assert_eq!(want, [cur[0], DISABLED, cur[2], cur[3], cur[4], cur[5]]);
        for (i, b) in [(0, [0x20, 2, 0, 0]), (6, [0; 4]), (1, [RAW_BUTTON, 1, 2, 3])] {
            let mut x = shown_buttons(&cur);
            x[i] = b;
            assert!(patch_buttons(&cur, &x, true).is_err(), "{i}");
        }
        // the DPI button: S1 only
        let mut x = shown_buttons(&STOCK);
        x[5] = [0xF0, 1, 1, 0];
        assert!(patch_buttons(&STOCK, &x, false).is_err());
        assert_eq!(patch_buttons(&STOCK, &x, true).unwrap()[5], [0xF0, 1, 1, 0]);

        assert!(button_records(&frame(&[0xAA, RD_BTN])).is_err(), "empty table");
        assert!(button_records(&bytes(REPLY)).is_err());
    }

    /// setMacro's frames, computed with a transcription of the configurator's function.
    #[test]
    fn macro_frames_match_official() {
        let k = |code, down, delay| MacroEvent { kind: MacroKind::Key, code, down, delay };
        let m = |code, down, delay| MacroEvent { kind: MacroKind::Mouse, code, down, delay };
        let slots = [
            vec![k(228, true, 0), k(4, true, 300), k(4, false, 16000), k(228, false, 7)],
            vec![],
            vec![m(1, true, 20), m(1, false, 30)],
        ];
        let f = req_macros(&macro_pool(&slots).unwrap());
        assert_eq!(
            f.iter().map(|f| hex(f)).collect::<Vec<_>>(),
            [
                "55 0D 00 D0 38 00 00 00 44 00 40 00 54 00 40 00 40 00 40 00 40 00 40 00 40 00 40",
                "55 0D 00 F8 24 38 00 00 00 00 00 00 00 00 00 00 00 00 80 00 02 00 41 10 2C 01 42 04 80 3E 02 04 07 00 81 10 14 00 43 01 1E 00 83 01",
                "55 10 A5 22 00 00 00 05",
            ]
        );
        // the most that fits: 495 events
        let long = |n: usize| (0..n).map(|i| k(29, i % 2 == 0, MACRO_DELAY)).collect::<Vec<_>>();
        let mut big = vec![vec![]; 10];
        (big[0], big[1], big[9]) = (long(200), long(200), long(95));
        let f = req_macros(&macro_pool(&big).unwrap());
        assert_eq!(f.len(), 38);
        assert_eq!(&hex(&f[0])[..83], "55 0D 00 2D 38 00 00 00 44 00 64 03 40 00 40 00 40 00 40 00 40 00 40 00 40 00 84 06");
        assert_eq!(hex(&f[36]), "55 0D 00 6F 20 E0 07 00 80 3E 02 1D 80 3E 42 1D 80 3E 02 1D 80 3E 42 1D 80 3E 02 1D 80 3E 42 1D 80 3E 02 1D 80 3E C2 1D");
        assert!(f.iter().all(allowed));
        big[9] = long(96);
        assert!(macro_pool(&big).is_err(), "one event over the bank");
        for bad in [vec![long(201)], vec![vec![]; 11], vec![vec![k(29, true, MACRO_DELAY + 1)]], vec![vec![k(50, true, 1)]], vec![vec![m(3, true, 1)]]] {
            assert!(macro_pool(&bad).is_err());
        }
        // a chunk off the grid, past the bank, or with a wrong check byte
        for (k, v) in [(5, 0x18), (6, 8), (3, 0)] {
            let mut bad = f[0];
            bad[k] = v;
            if k != 3 {
                bad[3] = 0;
                bad[3] = macro_sum(&bad);
            }
            assert!(!allowed(&bad), "{k}");
        }
    }

    #[test]
    fn simulated_buttons() {
        let (mut y, cx) = sim("Noir S1");
        macro_rules! s { () => { y.sim.as_mut().unwrap() } }
        macro_rules! cmds { () => { std::mem::take(&mut s!().writes).iter().map(|f| f[1]).collect::<Vec<u8>>() } }
        let mut b = cx.state().buttons.unwrap();
        assert_eq!(b, DEFAULT_BUTTONS);
        y.apply_buttons(&cx, b).unwrap();
        assert!(cmds!().is_empty(), "nothing to change, nothing written");
        (b[3], b[5]) = ([0x70, 1, 1, MACRO_MODE_HOLD], [0xF0, 1, 2, 0]);
        y.apply_buttons(&cx, b).unwrap();
        assert_eq!((cmds!(), cx.state().buttons), (vec![WR_BTN], Some(b)));
        assert_eq!(s!().buttons[3], [0x70, 1, 0, 2]);
        // the original is on disk
        let dir = s!().dir.clone();
        let copies = || std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect::<Vec<_>>();
        assert_eq!(copies().len(), 1);
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&copies()[0]).unwrap()).unwrap();
        assert_eq!((&j["data"]["buttons-1"].as_str().unwrap()[24..32], j["data"]["settings"].as_str().unwrap().len()), ("20080000", 128));
        // stored wrong: the old table goes back
        s!().garble = true;
        let mut c = b;
        c[1] = [0; 4];
        assert!(y.apply_buttons(&cx, c).is_err());
        assert_eq!((cmds!(), cx.state().buttons), (vec![WR_BTN, WR_BTN], Some(b)));
        assert_eq!((s!().buttons[2], copies().len()), (STOCK[2], 1));
        // without a read table nothing is sent
        y.last_buttons = None;
        assert!(y.send(&req_write_buttons(&STOCK)).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        let (mut y, cx) = sim("Noir E1");
        assert!(y.apply_buttons(&cx, b).unwrap_err().contains("Tombol DPI"));
        assert!(y.sim.as_ref().unwrap().writes.is_empty());
    }

    #[test]
    fn simulated_macros() {
        let (mut y, cx) = sim("Noir S1");
        let events = (0..200).map(|i| MacroEvent { kind: MacroKind::Key, code: 4, down: i % 2 == 0, delay: 5 }).collect();
        let mut slots = vec![None; 10];
        slots[9] = Some(Macro { name: "Uji".into(), events });
        y.upload_macro(&cx, &slots, &[]).unwrap();
        let w = std::mem::take(&mut y.sim.as_mut().unwrap().writes);
        assert_eq!((w.len(), w[16][1]), (17, MACRO_COMMIT)); // 868 bytes = 16 chunks
        y.sim.as_mut().unwrap().writes_left = 3;
        assert!(y.upload_macro(&cx, &slots, &[]).unwrap_err().contains("belum tersimpan"));
        slots.push(None);
        assert!(y.upload_macro(&cx, &slots, &[]).is_err());
    }

    /// No Noir id is claimed by another driver's caps, except the YJX PID guess (told apart by product name).
    #[test]
    fn no_clashes() {
        for c in super::super::caps_all() {
            if c.id.starts_with("noir") {
                continue;
            }
            for id in CAPS_OTHER.usb_ids {
                assert!(!c.usb_ids.contains(id), "{} also lists {id:04X?}", c.id);
            }
        }
    }
}
