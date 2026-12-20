//! Buttons and macros of the Ignix V2 mice: pure codec, no device I/O (device side: `vortex_ignix2`).
//!
//! Proven from the official web driver inputdrv.com/IGNIX ("IGNIX V2"), read as text, never run:
//! - button report (ID 8, 59 bytes, per profile, `setMouseKeys`): 18 records `[type, a, b]` from byte 3, 16-bit byte sum
//!   of 3..=56 at 57. The mouse's own buttons are records 0 left, 1 right, 2 middle, 3 back, 4 forward, 9 DPI (R1 V2: 3
//!   forward, 4 back); the others are kept as read.
//! - macro (ID 9, `sendMacroData`): 128 bytes in three packets, stored per button: the number in the packet is the record
//!   number + 1, and a macro button is `[18, play mode, record number + 1]`. Macros cannot be read back.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{ButtonAction, RAW_BUTTON};
use crate::protocol::{Button, MacroEvent, MacroKind, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

pub const ID_BUTTONS: u8 = 8;
pub const ID_MACRO: u8 = 9;
pub const BUTTONS_LEN: usize = 59;
/// Macros kept by the app; the mouse has one place per button.
pub const MACRO_SLOTS: usize = 10;
/// `MAX_USER_ACTIONS:40`; the mouse holds 50 entries (`MAX_DEVICE_ACTIONS`), a delay above 1270 ms takes one more.
pub const MACRO_MAX_EVENTS: usize = 40;
const MACRO_ENTRIES: usize = 50;
/// `MAX_DELAY:52270`.
pub const MACRO_MAX_DELAY: u16 = 52270;
/// Play mode next to `protocol::MACRO_MODE_*`: until any button is pressed ("Continuous Loop").
pub const MACRO_MODE_ANY: u8 = 4;

const OFF: u8 = 1;
const FIRE: u8 = 8;
const KEYBOARD: u8 = 17;
const MACRO: u8 = 18;

pub type Record = [u8; 3];

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The web driver's list. The fire key takes any interval of 1..255 ms there; "Easy Aim" is its sniper key.
pub static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Klik ganda", [RAW_BUTTON, 7, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 11, 0, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 12, 0, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Sniper", [RAW_BUTTON, 16, 0, 0]),
    action("Fire key", "Fire key (ditahan, 10 ms)", [RAW_BUTTON, FIRE, 0, 10]),
    action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, FIRE, 0, 20]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, FIRE, 0, 50]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, FIRE, 0, 100]),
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
];

/// Record types without parameters.
const PLAIN: [(u8, Button); 29] = [
    (OFF, [0, 0, 0, 0]),
    (2, [0x20, 1, 0, 0]),
    (3, [0x20, 2, 0, 0]),
    (4, [0x20, 4, 0, 0]),
    (5, [0x20, 8, 0, 0]),
    (6, [0x20, 16, 0, 0]),
    (9, [0x21, 0x38, 1, 0]),
    (10, [0x21, 0x38, 0xFF, 0]),
    (13, [0x21, 0x55, 0, 0]),
    (14, [0xF0, 1, 1, 0]),
    (15, [0xF0, 1, 2, 0]),
    (21, [0x30, 0x83, 1, 0]),
    (22, [0x30, 0xB6, 0, 0]),
    (23, [0x30, 0xB5, 0, 0]),
    (24, [0x30, 0xCD, 0, 0]),
    (25, [0x30, 0xB7, 0, 0]),
    (26, [0x30, 0xE2, 0, 0]),
    (27, [0x30, 0xE9, 0, 0]),
    (28, [0x30, 0xEA, 0, 0]),
    (29, [0x30, 0x92, 1, 0]),
    (30, [0x30, 0x8A, 1, 0]),
    (31, [0x30, 0x2A, 2, 0]),
    (32, [0x30, 0x25, 2, 0]),
    (33, [0x30, 0x24, 2, 0]),
    (34, [0x30, 0x26, 2, 0]),
    (35, [0x30, 0x94, 1, 0]),
    (36, [0x30, 0x27, 2, 0]),
    (37, [0x30, 0x23, 2, 0]),
    (38, [0x30, 0x21, 2, 0]),
];

/// Keyboard usages the web driver lists for a button or records in a macro (`oe`).
fn key_ok(u: u8) -> bool {
    matches!(u, 4..=49 | 51..=99 | 101 | 103..=115)
}

pub fn sum16(b: &[u8]) -> [u8; 2] {
    b.iter().fold(0u16, |a, &x| a.wrapping_add(x as u16)).to_be_bytes()
}

// ---------- which macro is where ----------

/// What this app put in the mouse: the only record of it, kept in a file.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Store {
    /// App slot -> the macro last saved there.
    pub slots: BTreeMap<u8, Vec<MacroEvent>>,
    /// Record number -> the slot, repeat count and play mode its macro was written with.
    pub bound: BTreeMap<u8, Play>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Play {
    pub slot: u8,
    pub count: u8,
    pub mode: u8,
}

impl Store {
    /// The 128 bytes this app wrote for button record `k`.
    pub fn macro_of(&self, k: u8) -> Option<[u8; 128]> {
        let p = self.bound.get(&k)?;
        macro_buf(self.slots.get(&p.slot)?, p.mode, p.count).ok()
    }
}

/// `["531" Continuous Loop = 1, "532" Hold to Play = 2, "533" Loop Count = 0]`.
fn wire_mode(mode: u8, count: u8) -> Option<u8> {
    match mode {
        MACRO_MODE_COUNT if count >= 1 => Some(0),
        MACRO_MODE_ANY if count == 1 => Some(1),
        MACRO_MODE_HOLD if count == 1 => Some(2),
        _ => None,
    }
}

// ---------- buttons ----------

/// Record of window button `i` (0 left, 1 right, 2 middle, 3 back, 4 forward, 5 DPI); `swapped` = R1 V2.
pub fn record_of(i: usize, swapped: bool) -> usize {
    match i {
        3 | 4 if swapped => 7 - i,
        5 => 9,
        _ => i,
    }
}

pub fn record(raw: &[u8], k: usize) -> Record {
    [raw[3 + 3 * k], raw[4 + 3 * k], raw[5 + 3 * k]]
}

/// The window's code of record `k`; a macro this app did not put there, or anything without a name, is `RAW_BUTTON`.
pub fn decode(r: Record, k: usize, store: &Store) -> Button {
    let raw = [RAW_BUTTON, r[0], r[1], r[2]];
    match r {
        [KEYBOARD, mods, 0] if mods.count_ones() == 1 => [0x10, 0, 224 + mods.trailing_zeros() as u8, 0],
        [KEYBOARD, mods, key] if mods <= 0x0F && key_ok(key) => [0x10, mods, key, 0],
        [MACRO, wire, n] if n as usize == k + 1 => match store.bound.get(&(k as u8)) {
            Some(p) if wire_mode(p.mode, p.count) == Some(wire) && store.slots.contains_key(&p.slot) => [0x70, p.slot, p.count, p.mode],
            _ => raw,
        },
        [t, 0, 0] => PLAIN.iter().find(|p| p.0 == t).map_or(raw, |p| p.1),
        _ => raw,
    }
}

/// The record for a window action on record `k`; None for one the web driver does not have.
pub fn encode(b: &Button, k: usize) -> Option<Record> {
    if let Some(p) = PLAIN.iter().find(|p| p.1 == *b) {
        return Some([p.0, 0, 0]);
    }
    match *b {
        // a modifier alone is only a bit there (LCtrl `17, 1, 0`, RCtrl `17, 16, 0`)
        [0x10, 0, key @ 224..=231, 0] => Some([KEYBOARD, 1 << (key - 224), 0]),
        [0x10, mods, key, 0] if mods <= 0x0F && key_ok(key) => Some([KEYBOARD, mods, key]),
        [0x70, slot, count, mode] if (slot as usize) < MACRO_SLOTS => Some([MACRO, wire_mode(mode, count)?, k as u8 + 1]),
        [RAW_BUTTON, a, b1, b2] if ACTIONS.iter().any(|x| x.code == *b) => Some([a, b1, b2]),
        _ => None,
    }
}

/// `raw` with record `k` replaced, for `profile`.
pub fn build(raw: &[u8], profile: u8, records: &[(usize, Record)]) -> Vec<u8> {
    let mut r = raw[..BUTTONS_LEN].to_vec();
    (r[0], r[1], r[2]) = (ID_BUTTONS, BUTTONS_LEN as u8, profile);
    for (k, rec) in records {
        r[3 + 3 * k..6 + 3 * k].copy_from_slice(rec);
    }
    let s = sum16(&r[3..57]);
    r[57..].copy_from_slice(&s);
    r
}

/// Whitelist for a button write: every record is the one in `base` (as read) or, on the buttons `free`, one of the
/// web driver's own.
pub fn buttons_allowed(f: &[u8], base: &[u8], free: &[usize]) -> bool {
    f.len() == BUTTONS_LEN
        && base.len() >= BUTTONS_LEN
        && f[..2] == [ID_BUTTONS, BUTTONS_LEN as u8]
        && (1..=5).contains(&f[2])
        && sum16(&f[3..57]) == f[57..]
        && (0..18).all(|k| record(f, k) == record(base, k) || free.contains(&k) && writable(record(f, k), k))
}

fn writable(r: Record, k: usize) -> bool {
    match r {
        [KEYBOARD, mods, 0] => mods.count_ones() == 1,
        [KEYBOARD, mods, key] => mods <= 0x0F && key_ok(key),
        [MACRO, wire, n] => wire <= 2 && n as usize == k + 1,
        [FIRE, 0, ms] => ms > 0,
        [t, 0, 0] => matches!(t, 7 | 11 | 12 | 16) || PLAIN.iter().any(|p| p.0 == t),
        _ => false,
    }
}

// ---------- macros ----------

/// The 128 bytes of a macro (`sendMacroData`, converter `B`): play mode 0, colour 1..=3 (always FF 00 00), repeat count 4,
/// entry count 24..=25, entries `[0x80 = up | delay / 10 ms, code]` from 26, sum at 126. A delay above 1270 ms keeps
/// the rest below 200 ms in the event and adds an entry `[n, 3]` = n x 200 ms.
pub fn macro_buf(events: &[MacroEvent], mode: u8, count: u8) -> Result<[u8; 128], String> {
    let wire = wire_mode(mode, count).ok_or("pengulangan macro tidak didukung mouse ini")?;
    if events.len() < 2 || !events.iter().any(|e| e.down) {
        return Err("macro harus berisi minimal satu tombol yang ditekan dan dilepas".into());
    }
    let mut entries: Vec<[u8; 2]> = Vec::new();
    for e in events {
        let code = match (e.kind, e.code) {
            (MacroKind::Key, c) if key_ok(c) || (224..=231).contains(&c) => c,
            // `{0:241,1:243,2:242,3:244,4:245}`, buttons numbered as in a browser: 1 middle, 2 right, 3 back, 4 forward
            (MacroKind::Mouse, 1) => 241,
            (MacroKind::Mouse, 2) => 242,
            (MacroKind::Mouse, 4) => 243,
            (MacroKind::Mouse, 8) => 244,
            (MacroKind::Mouse, 16) => 245,
            _ => return Err(format!("tombol {} di macro tidak didukung mouse ini", e.code)),
        };
        if e.delay > MACRO_MAX_DELAY {
            return Err(format!("jeda macro maksimal {MACRO_MAX_DELAY} ms"));
        }
        let ms = e.delay.max(10);
        let (blocks, rest) = if ms > 1270 { ((ms / 200).min(255), ms - 200 * (ms / 200).min(255)) } else { (0, ms) };
        let d = ((rest + 5) / 10).min(127) as u8;
        entries.push([if e.down { d } else { 0x80 | d }, code]);
        if blocks > 0 {
            entries.push([blocks as u8, 3]);
        }
    }
    if entries.len() > MACRO_ENTRIES {
        return Err(format!("macro terlalu panjang: maksimal {MACRO_ENTRIES} event, jeda di atas 1270 ms dihitung satu event lagi"));
    }
    let mut b = [0u8; 128];
    // `parseInt(\"00\",16)||255`: the colour #000000 is sent as FF 00 00
    (b[0], b[1], b[4], b[25]) = (wire, 0xFF, count, entries.len() as u8);
    for (i, e) in entries.iter().enumerate() {
        b[26 + 2 * i..28 + 2 * i].copy_from_slice(e);
    }
    let s = sum16(&b[..126]);
    b[126..].copy_from_slice(&s);
    Ok(b)
}

/// The three packets that put `b` on button record `k`.
pub fn macro_frames(k: usize, b: &[u8; 128]) -> [[u8; 64]; 3] {
    std::array::from_fn(|i| {
        let mut f = [0u8; 64];
        let data = &b[60 * i..(60 * i + 60).min(128)];
        f[..4].copy_from_slice(&[ID_MACRO, data.len() as u8 + 4, k as u8 + 1, i as u8]);
        f[4..4 + data.len()].copy_from_slice(data);
        f
    })
}

/// Whitelist for a macro: the three packets are one macro as `macro_buf` builds it, for one of the buttons `free`.
pub fn macro_allowed(f: &[[u8; 64]; 3], free: &[usize]) -> bool {
    let k = f[0][2] as usize;
    let mut b = [0u8; 128];
    for (i, r) in f.iter().enumerate() {
        let n = (128 - 60 * i).min(60);
        b[60 * i..60 * i + n].copy_from_slice(&r[4..4 + n]);
    }
    let n = b[25] as usize;
    k > 0
        && free.contains(&(k - 1))
        && *f == macro_frames(k - 1, &b)
        && b[0] <= 2
        && b[1..4] == [0xFF, 0, 0]
        && b[4] >= 1
        && (2..=MACRO_ENTRIES).contains(&n)
        && b[5..25].iter().chain(&b[26 + 2 * n..126]).all(|&x| x == 0)
        && b[26..26 + 2 * n].chunks(2).all(|e| e[1] == 3 || key_ok(e[1]) || matches!(e[1], 224..=231 | 241..=245))
        && sum16(&b[..126]) == b[126..]
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn ev(kind: MacroKind, code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind, code, down, delay }
    }
    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        ev(MacroKind::Key, code, down, delay)
    }

    #[test]
    fn records() {
        let s = Store::default();
        for (b, want) in [
            ([0x20, 1, 0, 0], [2, 0, 0]),
            ([0x20, 8, 0, 0], [5, 0, 0]),
            ([0x20, 16, 0, 0], [6, 0, 0]),
            ([0x21, 0x55, 0, 0], [13, 0, 0]),
            ([0, 0, 0, 0], [1, 0, 0]),
            ([0x30, 0x21, 2, 0], [38, 0, 0]),
            ([RAW_BUTTON, 8, 0, 10], [8, 0, 10]),
            ([RAW_BUTTON, 16, 0, 0], [16, 0, 0]),
            ([0x10, 0x09, 4, 0], [17, 9, 4]),      // Ctrl + Win + A
            ([0x10, 0, 224, 0], [17, 1, 0]),       // LCtrl alone
            ([0x10, 0, 228, 0], [17, 16, 0]),      // RCtrl alone
        ] {
            assert_eq!(encode(&b, 3), Some(want));
            assert_eq!(decode(want, 3, &s), b);
        }
        for a in ACTIONS {
            let r = encode(&a.code, 2).unwrap();
            assert_eq!(decode(r, 2, &s), a.code, "{}", a.label);
            assert!(writable(r, 2), "{}", a.label);
        }
        for b in [[0x10, 0x10, 4, 0], [0x10, 0, 50, 0], [0x10, 1, 224, 0], [0xF0, 2, 1, 0], [RAW_BUTTON, 60, 0, 0], [RAW_BUTTON, 8, 0, 0], [0x70, 10, 1, 0], [0x70, 0, 2, 2], [0x70, 0, 0, 0], [0x70, 0, 1, 3]] {
            assert_eq!(encode(&b, 2), None, "{b:?}");
        }
        assert_eq!(decode([60, 0, 0], 8, &s), [RAW_BUTTON, 60, 0, 0]);
        // R1 V2 has forward on record 3 and back on 4
        assert_eq!(std::array::from_fn::<_, 6, _>(|i| record_of(i, false)), [0, 1, 2, 3, 4, 9]);
        assert_eq!(std::array::from_fn::<_, 5, _>(|i| record_of(i, true)), [0, 1, 2, 4, 3]);
    }

    #[test]
    fn macro_buttons_need_the_store() {
        let mut s = Store::default();
        s.slots.insert(6, vec![]);
        s.bound.insert(4, Play { slot: 6, count: 3, mode: MACRO_MODE_COUNT });
        assert_eq!(encode(&[0x70, 6, 3, 0], 4), Some([18, 0, 5]));
        assert_eq!(encode(&[0x70, 6, 1, MACRO_MODE_ANY], 9), Some([18, 1, 10]));
        assert_eq!(decode([18, 0, 5], 4, &s), [0x70, 6, 3, 0]);
        // another play mode, another place, another button: not what this app wrote
        assert_eq!(decode([18, 2, 5], 4, &s), [RAW_BUTTON, 18, 2, 5]);
        assert_eq!(decode([18, 0, 4], 4, &s), [RAW_BUTTON, 18, 0, 4]);
        assert_eq!(decode([18, 0, 4], 3, &s), [RAW_BUTTON, 18, 0, 4]);
    }

    /// Computed by hand from `sendMacroData` and converter `B`.
    #[test]
    fn macro_bytes() {
        let b = macro_buf(&[key(224, true, 10), key(6, true, 1300), key(6, false, 95), ev(MacroKind::Mouse, 8, true, 0), ev(MacroKind::Mouse, 8, false, 1270)], MACRO_MODE_COUNT, 7).unwrap();
        assert_eq!(b[..5], [0, 0xFF, 0, 0, 7]);
        assert_eq!(b[24..40], [0, 6, 1, 224, 10, 6, 6, 3, 0x8A, 6, 1, 244, 0xFF, 244, 0, 0]);
        // FF + 7 + 6 + (1+224)+(10+6)+(6+3)+(138+6)+(1+244)+(255+244)
        assert_eq!(u16::from_be_bytes([b[126], b[127]]), 255 + 7 + 6 + 225 + 16 + 9 + 144 + 245 + 499);
        let f = macro_frames(3, &b);
        assert_eq!((f[0][..6].to_vec(), &f[1][..4], &f[2][..4]), (vec![9, 64, 4, 0, 0, 0xFF], &[9, 64, 4, 1][..], &[9, 12, 4, 2][..]));
        assert_eq!(f[2][10..12], b[126..]);
        assert!(f[2][12..].iter().all(|&x| x == 0));
        assert!(macro_allowed(&f, &[1, 3]) && !macro_allowed(&f, &[1, 2]));
        // the longest delay: 255 x 200 + 1270
        let l = macro_buf(&[key(4, true, MACRO_MAX_DELAY), key(4, false, 10)], MACRO_MODE_HOLD, 1).unwrap();
        assert_eq!((l[0], &l[26..32]), (2, &[127, 4, 255, 3, 0x81, 4][..]));

        let full: Vec<_> = (0..25).flat_map(|_| [key(4, true, 10), key(4, false, 10)]).collect();
        let m = macro_buf(&full, MACRO_MODE_ANY, 1).unwrap();
        assert!(macro_allowed(&macro_frames(9, &m), &[9]));
        assert_eq!(m[25], 50);
        let mut long = full.clone();
        long[0].delay = 1280;
        assert!(macro_buf(&long, 0, 1).is_err());
        for (e, mode, n) in [(vec![], 0, 1), (vec![key(4, true, 1)], 0, 1), (vec![key(50, true, 1), key(50, false, 1)], 0, 1), (full.clone(), 3, 1), (full.clone(), 2, 2), (full, 0, 0)] {
            assert!(macro_buf(&e, mode, n).is_err());
        }
        // a packet changed on the way, a foreign code, another macro's packet
        let mut x = f;
        x[1][63] = 1;
        assert!(!macro_allowed(&x, &[3]));
        let mut x = f;
        x[0][4] = 3;
        assert!(!macro_allowed(&x, &[3]));
        let mut x = f;
        x[1][2] = 5;
        assert!(!macro_allowed(&x, &[3]));
        assert!(!macro_allowed(&[[0; 64]; 3], &[0, 3]));
    }

    #[test]
    fn button_whitelist() {
        // the factory table of the F1 V2 (`M[173]`)
        let mut raw = vec![0u8; BUTTONS_LEN];
        for k in 0..18 {
            raw[3 + 3 * k] = [2, 3, 4, 5, 6, 1, 1, 1, 60, 13, 1, 1, 1, 1, 1, 1, 9, 10][k];
        }
        let raw = build(&raw, 2, &[]);
        assert_eq!((&raw[..3], &raw[57..]), (&[8, 59, 2][..], &[0, 2 + 3 + 4 + 5 + 6 + 60 + 13 + 9 + 10 + 9][..]));
        let free = [1, 2, 3, 4, 9];
        let w = build(&raw, 2, &[(1, [17, 1, 6]), (9, [18, 2, 10])]);
        assert_eq!((record(&w, 1), record(&w, 8)), ([17, 1, 6], [60, 0, 0]));
        assert!(buttons_allowed(&w, &raw, &free));
        for (k, r) in [(0, [3, 0, 0]), (5, [3, 0, 0]), (1, [60, 0, 0]), (1, [17, 0, 0]), (1, [18, 0, 3]), (1, [8, 0, 0]), (1, [19, 0, 0]), (1, [2, 1, 0])] {
            assert!(!buttons_allowed(&build(&raw, 2, &[(k, r)]), &raw, &free), "{k} {r:?}");
        }
        let mut bad = w.clone();
        bad[58] ^= 1;
        assert!(!buttons_allowed(&bad, &raw, &free));
        let mut bad = w;
        bad[2] = 6;
        assert!(!buttons_allowed(&bad, &raw, &free));
    }
}
