//! Razer button, lighting and macro records (Synapse Web's `rzDevice25`): pure codec, no device I/O.
//!
//! Evidence: docs/razer-protocol.md (Synapse Web configurators, read statically, never run).
//! - button record: `[function, data size, d0..d4]` (7 bytes, inside the single-button command)
//! - macro data: `01 key` down, `02 key` up, `08 mask` mouse buttons held, `11 ms` / `12 hi lo` delay
//! - macro name block: 250 bytes: GUID 16, item count u32 LE, name 100, extra 16, zeros
//!
//! Buttons use the app's own codes (`protocol::Button`). A record without one is `[RAW_BUTTON, function | 80, d0, d1]`:
//! shown as "Kustom", never written. The raw codes in `ACTIONS*` can be chosen.

use super::{ButtonAction, RAW_BUTTON};
use crate::protocol::{Button, MacroEvent, MacroKind, MACRO_MODE_COUNT};

/// `[function, data size, d0..d4]`
pub type Record = [u8; 7];

const OFF: u8 = 0;
const BUTTON: u8 = 1;
const KEY: u8 = 2;
/// Macro played `count` times.
const MACRO_COUNT: u8 = 3;
const DPI: u8 = 6;
const PROFILE: u8 = 7;
const MEDIA: u8 = 10;
const DOUBLE_CLICK: u8 = 11;
pub const WHEEL_MODE: u8 = 18;
const DPI_CLUTCH: u8 = 5;

/// Second byte of the app code of a DPI clutch (then the DPI, big endian); not a Razer function number.
const CLUTCH_CODE: u8 = 0x46;

pub const MACRO_SLOTS: usize = 8;
/// Synapse's macro panel for this mouse offers "once" and 1..=99 times. Its encoder also knows "while held" and "toggle",
/// but the panel does not offer them: such a button shows as raw and is never written.
pub const MACRO_MAX_COUNT: u8 = 99;
pub const MACRO_MIN_EVENTS: usize = 2;
pub const MACRO_MAX_EVENTS: usize = 200;
/// Macro ids are free 16-bit numbers (Synapse picks random ones); ours are fixed, one per slot.
pub const MACRO_ID: u16 = 0x5700;
pub const MACRO_NAME_LEN: usize = 250;
const NAME_AT: usize = 20;
const NAME_MAX: usize = 99; // the name field is 100 bytes, zero terminated

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The button choices of every proven model, then what only some have.
macro_rules! actions {
    ($($more:expr),* $(,)?) => {
        &[
            action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
            action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
            action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
            action("Mouse", "Back", [0x20, 8, 0, 0]),
            action("Mouse", "Forward", [0x20, 16, 0, 0]),
            action("Mouse", "Klik dua kali", [RAW_BUTTON, DOUBLE_CLICK, 1, 0]),
            action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
            action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
            action("Mouse", "Nonaktif", [0, 0, 0, 0]),
            action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
            action("DPI", "Ganti stage DPI (mundur)", [RAW_BUTTON, DPI, 7, 0]),
            action("DPI", "DPI +", [0xF0, 1, 1, 0]),
            action("DPI", "DPI −", [0xF0, 1, 2, 0]),
            action("DPI", "DPI 400 selama ditahan", clutch(400)),
            action("DPI", "DPI 800 selama ditahan", clutch(800)),
            action("DPI", "DPI 1600 selama ditahan", clutch(1600)),
            action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
            action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
            action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
            action("Media", "Mute", [0x30, 0xE2, 0, 0]),
            action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
            action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
            $($more),*
        ]
    };
}

pub static ACTIONS: &[ButtonAction] = actions![];
/// Basilisk V4 Pro: tilt wheel, wheel modes and onboard profiles on top.
pub static ACTIONS_BASILISK: &[ButtonAction] = actions![
    action("Khusus", "Scroll kiri", [RAW_BUTTON, BUTTON, 104, 0]),
    action("Khusus", "Scroll kanan", [RAW_BUTTON, BUTTON, 105, 0]),
    action("Khusus", "Ganti mode roda", [RAW_BUTTON, WHEEL_MODE, 1, 0]),
    action("Khusus", "Profil berikutnya", [RAW_BUTTON, PROFILE, 4, 0]),
    action("Khusus", "Profil sebelumnya", [RAW_BUTTON, PROFILE, 5, 0]),
];

const fn clutch(dpi: u16) -> Button {
    [RAW_BUTTON, CLUTCH_CODE, (dpi >> 8) as u8, dpi as u8]
}

// ---------------------------------------------------------------- buttons

/// Wispmouse mouse mask -> Razer button id.
const MOUSE: [(u8, u8); 5] = [(1, 1), (2, 2), (4, 3), (8, 4), (16, 5)];
const WHEEL_UP: u8 = 9;
const WHEEL_DOWN: u8 = 10;

fn rec(function: u8, data: &[u8]) -> Record {
    let mut r = [0; 7];
    r[0] = function;
    r[1] = data.len() as u8;
    r[2..2 + data.len()].copy_from_slice(data);
    r
}

/// The app's code for a record. `actions` = what this mouse offers.
pub fn decode(r: &Record, actions: &[ButtonAction]) -> Button {
    let n = r[1] as usize;
    let known = r[2..].get(..n).and_then(|d| match (r[0], d) {
        (OFF, []) => Some([0, 0, 0, 0]),
        (BUTTON, [WHEEL_UP]) => Some([0x21, 0x38, 1, 0]),
        (BUTTON, [WHEEL_DOWN]) => Some([0x21, 0x38, 0xFF, 0]),
        (BUTTON, [id]) => match MOUSE.iter().find(|(_, i)| i == id) {
            Some((m, _)) => Some([0x20, *m, 0, 0]),
            None => Some([RAW_BUTTON, BUTTON, *id, 0]),
        },
        // a modifier alone is the modifier byte without a key
        (KEY, [m, 0]) if m.count_ones() == 1 => Some([0x10, 0, 224 + m.trailing_zeros() as u8, 0]),
        (KEY, [m @ 0..=0x0F, k @ 4..=223]) => Some([0x10, *m, *k, 0]),
        (MACRO_COUNT, [hi, lo, c @ 1..=MACRO_MAX_COUNT]) => macro_slot(*hi, *lo).map(|s| [0x70, s, *c, MACRO_MODE_COUNT]),
        (DPI, [6]) => Some([0x21, 0x55, 0, 0]),
        (DPI, [d @ 1..=2]) => Some([0xF0, 1, *d, 0]),
        (DPI, [7]) => Some([RAW_BUTTON, DPI, 7, 0]),
        (DPI, [DPI_CLUTCH, xh, xl, yh, yl]) if xh == yh && xl == yl => Some([RAW_BUTTON, CLUTCH_CODE, *xh, *xl]),
        (MEDIA, [hi, lo]) => Some([0x30, *lo, *hi, 0]),
        (f @ (PROFILE | DOUBLE_CLICK | WHEEL_MODE), [v]) => Some([RAW_BUTTON, f, *v, 0]),
        _ => None,
    });
    let offered = |b: &Button| matches!(b[0], 0x10 | 0x70) || actions.iter().any(|a| a.code == *b);
    known.filter(offered).unwrap_or([RAW_BUTTON, r[0] | 0x80, r[2], r[3]])
}

/// The record for a code, only when this mouse offers it.
pub fn encode(b: &Button, actions: &[ButtonAction], macros: bool) -> Result<Record, String> {
    let offered = actions.iter().any(|a| a.code == *b);
    Ok(match *b {
        [0x10, 0, k @ 224..=231, 0] => rec(KEY, &[1 << (k - 224), 0]),
        [0x10, _, 224..=231, 0] => return Err("kombinasi yang isinya hanya Ctrl/Shift/Alt/Win tidak didukung mouse ini".into()),
        [0x10, m @ 0..=0x0F, k @ 4..=223, 0] => rec(KEY, &[m, k]),
        [0x70, slot, count, mode] if macros => {
            if slot as usize >= MACRO_SLOTS {
                return Err(format!("mouse ini hanya dipakai dengan {MACRO_SLOTS} slot macro"));
            }
            let [hi, lo] = (MACRO_ID + slot as u16).to_be_bytes();
            match (mode, count) {
                (MACRO_MODE_COUNT, 1..=MACRO_MAX_COUNT) => rec(MACRO_COUNT, &[hi, lo, count]),
                _ => return Err("pengulangan macro tidak valid".into()),
            }
        }
        _ if !offered => return Err("aksi tombol tidak dikenal".into()),
        [0, 0, 0, 0] => rec(OFF, &[]),
        [0x20, m, 0, 0] => {
            let id = MOUSE.iter().find(|(x, _)| *x == m).ok_or("tombol mouse tidak dikenal")?.1;
            rec(BUTTON, &[id])
        }
        [0x21, 0x38, 1, 0] => rec(BUTTON, &[WHEEL_UP]),
        [0x21, 0x38, 0xFF, 0] => rec(BUTTON, &[WHEEL_DOWN]),
        [0x21, 0x55, 0, 0] => rec(DPI, &[6]),
        [0xF0, 1, d, 0] => rec(DPI, &[d]),
        [0x30, lo, hi, 0] => rec(MEDIA, &[hi, lo]),
        [RAW_BUTTON, CLUTCH_CODE, hi, lo] => rec(DPI, &[DPI_CLUTCH, hi, lo, hi, lo]),
        [RAW_BUTTON, f, v, 0] => rec(f, &[v]),
        _ => return Err("aksi tombol tidak dikenal".into()),
    })
}

fn macro_slot(hi: u8, lo: u8) -> Option<u8> {
    let s = u16::from_be_bytes([hi, lo]).checked_sub(MACRO_ID)?;
    ((s as usize) < MACRO_SLOTS).then_some(s as u8)
}

// ---------------------------------------------------------------- macros

const KEY_DOWN: u8 = 1;
const KEY_UP: u8 = 2;
const MOUSE_MASK: u8 = 8;
const DELAY_1: u8 = 0x11;
const DELAY_2: u8 = 0x12;

/// Data bytes and item count (a delay is its own item). The mouse item carries every button held after it.
pub fn encode_macro(events: &[MacroEvent]) -> Result<(Vec<u8>, u32), String> {
    if !(MACRO_MIN_EVENTS..=MACRO_MAX_EVENTS).contains(&events.len()) {
        return Err(format!("macro harus {MACRO_MIN_EVENTS}..{MACRO_MAX_EVENTS} event, ini {}", events.len()));
    }
    if !events.iter().any(|e| e.down) {
        return Err("macro tidak punya tombol yang ditekan".into());
    }
    let (mut out, mut items, mut held) = (Vec::new(), 0, 0u8);
    for e in events {
        if !crate::protocol::macro_event_ok(e) {
            return Err("macro berisi tombol yang tidak dikenal".into());
        }
        match e.kind {
            MacroKind::Key => out.extend([if e.down { KEY_DOWN } else { KEY_UP }, e.code]),
            MacroKind::Mouse => {
                held = if e.down { held | e.code } else { held & !e.code };
                out.extend([MOUSE_MASK, held]);
            }
        }
        items += 1;
        match e.delay {
            0 => continue,
            d @ 1..=255 => out.extend([DELAY_1, d as u8]),
            d => {
                let [hi, lo] = d.to_be_bytes();
                out.extend([DELAY_2, hi, lo]);
            }
        }
        items += 1;
    }
    Ok((out, items))
}

/// The GUID bytes of our macro in `slot`; a macro with another GUID is not ours.
pub fn guid(slot: u8) -> [u8; 16] {
    let mut g = *b"WispmouseMacro\0\0";
    g[15] = slot + 1;
    g
}

/// The 250-byte name block.
pub fn name_block(guid: [u8; 16], items: u32, name: &str) -> Vec<u8> {
    let name = name.trim();
    let mut n = if name.is_empty() { "macro".to_string() } else { name.to_string() };
    while n.len() > NAME_MAX {
        n.pop();
    }
    let mut b = guid.to_vec();
    b.extend(items.to_le_bytes());
    b.extend(n.as_bytes());
    b.resize(MACRO_NAME_LEN, 0);
    debug_assert!(NAME_AT + n.len() < MACRO_NAME_LEN);
    b
}

/// Macro memory one macro takes: its data plus the name block, in 256-byte pages.
pub fn memory(data_len: usize) -> u32 {
    (data_len as u32 + 256).div_ceil(256) * 256
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_both_ways() {
        // (app code, Synapse Web's function bytes)
        let cases: [(Button, &[u8]); 23] = [
            ([0, 0, 0, 0], &[0, 0]),
            ([0x20, 1, 0, 0], &[1, 1, 1]),
            ([0x20, 4, 0, 0], &[1, 1, 3]),
            ([0x20, 8, 0, 0], &[1, 1, 4]),
            ([0x20, 16, 0, 0], &[1, 1, 5]),
            ([0x21, 0x38, 1, 0], &[1, 1, 9]),
            ([0x21, 0x38, 0xFF, 0], &[1, 1, 10]),
            ([0x10, 0x05, 4, 0], &[2, 2, 5, 4]),         // Ctrl+Alt+A
            ([0x10, 0, 225, 0], &[2, 2, 2, 0]),          // left Shift alone
            ([0x10, 0, 231, 0], &[2, 2, 0x80, 0]),       // right Win alone
            ([0x21, 0x55, 0, 0], &[6, 1, 6]),
            ([0xC0, 6, 7, 0], &[6, 1, 7]),
            ([0xF0, 1, 1, 0], &[6, 1, 1]),
            ([0xF0, 1, 2, 0], &[6, 1, 2]),
            ([0xC0, 0x46, 0x03, 0x20], &[6, 5, 5, 3, 0x20, 3, 0x20]), // clutch 800
            ([0x30, 0xE9, 0, 0], &[10, 2, 0, 233]),
            ([0x30, 0xCD, 0, 0], &[10, 2, 0, 205]),
            ([0xC0, 11, 1, 0], &[11, 1, 1]),
            ([0xC0, 1, 104, 0], &[1, 1, 104]),
            ([0xC0, 18, 1, 0], &[18, 1, 1]),
            ([0xC0, 7, 4, 0], &[7, 1, 4]),
            ([0x70, 2, 5, 0], &[3, 3, 0x57, 2, 5]),
            ([0x70, 7, 99, 0], &[3, 3, 0x57, 7, 99]),
        ];
        for (code, bytes) in cases {
            let mut r = [0u8; 7];
            r[..bytes.len()].copy_from_slice(bytes);
            assert_eq!(encode(&code, ACTIONS_BASILISK, true), Ok(r), "{code:02X?}");
            assert_eq!(decode(&r, ACTIONS_BASILISK), code, "{code:02X?}");
        }
        for list in [ACTIONS, ACTIONS_BASILISK] {
            for a in list {
                let r = encode(&a.code, list, false).unwrap();
                assert_eq!(decode(&r, list), a.code, "{}", a.label);
            }
            let mut codes: Vec<_> = list.iter().map(|a| a.code).collect();
            codes.sort();
            codes.dedup();
            assert_eq!(codes.len(), list.len());
        }
    }

    #[test]
    fn unknown_buttons_are_shown_and_refused() {
        // macro of Synapse, turbo, HyperShift, a clutch value that is not listed, right Ctrl + key, a damaged size
        for r in [[3, 3, 0x12, 0x34, 1, 0, 0], [13, 4, 0, 4, 0, 142, 0], [12, 1, 1, 0, 0, 0, 0], [6, 5, 5, 1, 0, 1, 0],
            [2, 2, 0x10, 4, 0, 0, 0], [1, 9, 1, 0, 0, 0, 0], [2, 2, 3, 0, 0, 0, 0], [3, 3, 0x57, 0, 0, 0, 0]] {
            let b = decode(&r, ACTIONS_BASILISK);
            assert_eq!((b[0], b[1]), (RAW_BUTTON, r[0] | 0x80), "{r:?}");
            assert!(encode(&b, ACTIONS_BASILISK, true).is_err(), "{r:?}");
        }
        // what only the Basilisk has is raw on the others
        assert_eq!(decode(&[18, 1, 1, 0, 0, 0, 0], ACTIONS), [RAW_BUTTON, 18 | 0x80, 1, 0]);
        assert!(encode(&[RAW_BUTTON, 1, 104, 0], ACTIONS, false).is_err());
        assert!(encode(&[0x70, 0, 1, 0], ACTIONS, false).is_err());
        for b in [super::super::UNKNOWN_BUTTON, [0x70, 8, 1, 0], [0x70, 0, 0, 0], [0x70, 0, 100, 0], [0x70, 0, 1, 2], [0x70, 0, 1, 3], [0x70, 0, 1, 4], [0x10, 1, 225, 0], [0x10, 0x10, 4, 0],
            [0x10, 0, 3, 0], [0x10, 0, 232, 0], [0x30, 0xB8, 0, 0], [0x20, 3, 0, 0]] {
            assert!(encode(&b, ACTIONS_BASILISK, true).is_err(), "{b:02X?}");
        }
    }

    fn ev(kind: MacroKind, code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind, code, down, delay }
    }

    #[test]
    fn macro_bytes() {
        use MacroKind::*;
        let e = [ev(Key, 4, true, 20), ev(Mouse, 1, true, 0), ev(Mouse, 2, true, 256), ev(Mouse, 1, false, 255), ev(Mouse, 2, false, 65535), ev(Key, 4, false, 0)];
        let (b, items) = encode_macro(&e).unwrap();
        assert_eq!(b, [1, 4, 0x11, 20, 8, 1, 8, 3, 0x12, 1, 0, 8, 2, 0x11, 255, 8, 0, 0x12, 255, 255, 2, 4]);
        assert_eq!(items, 10);
        assert!(encode_macro(&e[..1]).is_err());
        assert!(encode_macro(&[e[5], e[5]]).is_err()); // nothing pressed
        assert!(encode_macro(&[ev(Key, 3, true, 0), e[5]]).is_err());
        let long = vec![ev(Key, 4, true, 65535); MACRO_MAX_EVENTS];
        assert_eq!(encode_macro(&long).unwrap().0.len(), 5 * MACRO_MAX_EVENTS);
        assert!(encode_macro(&vec![long[0]; MACRO_MAX_EVENTS + 1]).is_err());
    }

    #[test]
    fn macro_name_and_memory() {
        let b = name_block(guid(3), 0x0102, " Combo ");
        assert_eq!(b.len(), 250);
        assert_eq!(&b[..16], b"WispmouseMacro\0\x04");
        assert_eq!(b[16..20], [2, 1, 0, 0]);
        assert_eq!(&b[20..26], b"Combo\0");
        assert!(b[26..].iter().all(|&x| x == 0));
        // 100-byte field, always zero terminated, never cut inside a character
        let b = name_block(guid(0), 1, &"é".repeat(80));
        assert_eq!(std::str::from_utf8(&b[20..118]).unwrap().chars().count(), 49);
        assert_eq!(b[118..], [0; 132]);
        assert_eq!(&name_block(guid(0), 1, "")[20..26], b"macro\0");
        // Synapse: ceil((size + 256) / 256) * 256
        assert_eq!((memory(1), memory(256), memory(257)), (512, 512, 768));
    }
}
