//! Buttons, macros and the profile switch of ATLAS 3315: pure codec, no device I/O.
//!
//! Proven from the official Press Play Hub driver `atlas-3315` (bundle read as text, see `atlas3315`):
//! - button report (ID 8, 59 bytes, per profile): 18 records `[type, a, b]` from byte 3, sum of 3..=56 at 57 (`$y`, `eb`).
//!   The Hub uses the eight records `jy=[0,1,2,3,4,9,16,17]`; the other ten are kept as read.
//! - macro slot (ID 9, shared by all profiles): 128 bytes sent as three reports (`ib`). The play mode is stored in the
//!   slot, not in the button, so one slot plays only one way.
//! - reading a macro slot: the Hub fetches three reports but only looks at the first (`rb`): the data starts at byte 3
//!   there (mode 3, loops 7, entry count 28). How reports two and three line up is not proven, so what a slot holds is
//!   compared only as far as the first report shows it (`shows`).
//! - profile switch (ID 12): `zy`.

use super::{ButtonAction, RAW_BUTTON};
use crate::protocol::{Button, MacroEvent, MacroKind, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

pub const ID_BUTTONS: u8 = 8;
pub const ID_MACRO: u8 = 9;
pub const ID_PROFILE: u8 = 12;
pub const BUTTONS_LEN: usize = 59;
/// Length asked for when reading a macro slot (three 64-byte reports).
pub const MACRO_READ_LEN: usize = 192;
pub const MACRO_SLOTS: usize = 10;
/// Entries of a slot: one per event, and one more for a delay above 127 ms.
pub const MACRO_MAX_EVENTS: usize = 50;
/// `My=25500`.
pub const MACRO_MAX_DELAY: u16 = 25500;
pub const PROFILES: u8 = 5;
/// Play mode of a macro button next to `protocol::MACRO_MODE_*`: until any button is pressed.
pub const MACRO_MODE_ANY: u8 = 4;

/// Record of each Wispmouse button (left, right, middle, back, forward, DPI, scroll up, scroll down).
const RECORDS: [usize; 8] = [0, 1, 2, 3, 4, 9, 16, 17];
const KEYBOARD: u8 = 17;
const MACRO: u8 = 18;
const MACRO_BUF: usize = 128;
/// Offset of the slot data in the first report read back.
const READ_AT: usize = 3;
const COUNT_AT: usize = 25;

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The Hub's presets (`_b`), except key combinations and macros, which are chosen elsewhere.
pub static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Klik ganda", [RAW_BUTTON, 7, 0, 0]),
    action("Mouse", "Fire key", [RAW_BUTTON, 8, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 11, 0, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 12, 0, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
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

/// Record types without parameters and the Wispmouse code of each.
const PLAIN: [(u8, Button); 31] = [
    (1, [0, 0, 0, 0]),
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
    // shown under their own record (`ACTIONS`)
    (7, [RAW_BUTTON, 7, 0, 0]),
    (8, [RAW_BUTTON, 8, 0, 0]),
];
const TILT: [u8; 2] = [11, 12];

fn sum16(b: &[u8]) -> [u8; 2] {
    b.iter().fold(0u16, |a, &x| a.wrapping_add(x as u16)).to_be_bytes()
}

/// The keys the Hub lists (`I`).
fn key_usage(u: u8) -> bool {
    matches!(u, 4..=49 | 51..=99 | 224..=231)
}

// ---------- buttons ----------

/// `$y`: the 59 bytes of a button report whose ID, length and sum fit.
pub fn parse_buttons(e: &[u8]) -> Result<Vec<u8>, String> {
    if e.len() < BUTTONS_LEN || e[0] != ID_BUTTONS {
        return Err("laporan tombol tidak valid".into());
    }
    if sum16(&e[3..57]) != e[57..59] {
        return Err("checksum laporan tombol salah".into());
    }
    Ok(e[..BUTTONS_LEN].to_vec())
}

fn record(raw: &[u8], i: usize) -> [u8; 3] {
    let a = 3 + 3 * RECORDS[i];
    [raw[a], raw[a + 1], raw[a + 2]]
}

/// Macro slots (0-based) the buttons play: their headers are needed to decode the buttons.
pub fn slots_used(raw: &[u8]) -> Vec<usize> {
    let mut s: Vec<usize> = (0..8).map(|i| record(raw, i)).filter(|r| r[0] == MACRO && (1..=MACRO_SLOTS as u8).contains(&r[2])).map(|r| r[2] as usize - 1).collect();
    s.sort();
    s.dedup();
    s
}

fn decode_record(r: [u8; 3], heads: &[Option<Head>; MACRO_SLOTS]) -> Button {
    let raw = [RAW_BUTTON, r[0], r[1], r[2]];
    match r {
        [0 | 1, _, _] => [0, 0, 0, 0],
        [KEYBOARD, mods, usage] if mods <= 0x0F && key_usage(usage) => [0x10, mods, usage, 0],
        // without the slot's header the play mode is unknown: shown as "Kustom"
        [MACRO, _, n] if (1..=MACRO_SLOTS as u8).contains(&n) => heads[n as usize - 1].map_or(raw, |h| {
            let (mode, count) = match h.mode {
                1 => (MACRO_MODE_ANY, 1),
                2 => (MACRO_MODE_HOLD, 1),
                _ => (MACRO_MODE_COUNT, h.loops),
            };
            [0x70, n - 1, count, mode]
        }),
        [t, 0, 0] => PLAIN.iter().find(|p| p.0 == t).map_or(raw, |p| p.1),
        _ => raw,
    }
}

/// The eight buttons of a button report; `heads`: what `head` gave for the slots in `slots_used`.
pub fn decode_buttons(raw: &[u8], heads: &[Option<Head>; MACRO_SLOTS]) -> [Button; 8] {
    std::array::from_fn(|i| decode_record(record(raw, i), heads))
}

fn encode_button(b: &Button) -> Result<[u8; 3], String> {
    if let Some(p) = PLAIN.iter().find(|p| p.1 == *b) {
        return Ok([p.0, 0, 0]);
    }
    match *b {
        [RAW_BUTTON, t, 0, 0] if TILT.contains(&t) => Ok([t, 0, 0]),
        [0x10, mods, usage, 0] if mods <= 0x0F && key_usage(usage) => Ok([KEYBOARD, mods, usage]),
        [0x10, ..] => Err("tombol keyboard tidak dikenal".into()),
        [0x70, slot, count, mode] if (slot as usize) < MACRO_SLOTS => {
            wire_mode(mode, count)?;
            Ok([MACRO, 0, slot + 1])
        }
        _ => Err("aksi tombol tidak didukung ATLAS 3315".into()),
    }
}

/// Play mode as stored in the slot (`Db={ONCE:0,UNTIL_ANY_KEY:1,WHILE_HELD:2}`). The Hub only plays a macro once.
pub fn wire_mode(mode: u8, count: u8) -> Result<u8, String> {
    match (mode, count) {
        (MACRO_MODE_COUNT, 1) => Ok(0),
        (MACRO_MODE_ANY, 1) => Ok(1),
        (MACRO_MODE_HOLD, 1) => Ok(2),
        _ => Err("pengulangan macro tidak didukung mouse ini".into()),
    }
}

/// `eb`: the report as read with the records of changed buttons replaced. None when nothing changes; Err when a changed
/// button is the left one or has no proven record.
pub fn build_buttons(raw: &[u8], cur: &[Button; 8], new: &[Button; 8], profile: u8) -> Result<Option<Vec<u8>>, String> {
    if new == cur {
        return Ok(None);
    }
    if new[0] != cur[0] {
        return Err("tombol kiri tidak boleh diubah".into());
    }
    let mut r = raw[..BUTTONS_LEN].to_vec();
    r[0] = ID_BUTTONS;
    r[1] = BUTTONS_LEN as u8;
    r[2] = profile.clamp(1, PROFILES);
    for i in (1..8).filter(|&i| new[i] != cur[i]) {
        let rec = encode_button(&new[i]).map_err(|e| format!("tombol {}: {e}", i + 1))?;
        let a = 3 + 3 * RECORDS[i];
        r[a..a + 3].copy_from_slice(&rec);
    }
    let s = sum16(&r[3..57]);
    r[57..59].copy_from_slice(&s);
    Ok(Some(r))
}

/// Whitelist for a button write: every record is the one in `base` (the report as read), or, for the seven buttons that
/// can be changed, one this codec writes.
pub fn buttons_allowed(f: &[u8], base: &[u8]) -> bool {
    f.len() == BUTTONS_LEN
        && base.len() >= BUTTONS_LEN
        && f[..2] == [ID_BUTTONS, BUTTONS_LEN as u8]
        && (1..=PROFILES).contains(&f[2])
        && sum16(&f[3..57]) == f[57..59]
        && (0..18).all(|k| {
            let (n, o) = (&f[3 + 3 * k..6 + 3 * k], &base[3 + 3 * k..6 + 3 * k]);
            n == o || k != 0 && RECORDS.contains(&k) && writable([n[0], n[1], n[2]])
        })
}

fn writable(r: [u8; 3]) -> bool {
    match r {
        [KEYBOARD, mods, usage] => mods <= 0x0F && key_usage(usage),
        [MACRO, 0, n] => (1..=MACRO_SLOTS as u8).contains(&n),
        [t, 0, 0] => TILT.contains(&t) || PLAIN.iter().any(|p| p.0 == t),
        _ => false,
    }
}

// ---------- macros ----------

/// What the first report of a macro slot says (`rb`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Head {
    /// 0 once (or `loops` times), 1 until any key, 2 while held.
    pub mode: u8,
    pub loops: u8,
}

/// None: no macro in the slot (`e[3]===255&&e[7]===255`, or no entries).
pub fn head(e: &[u8]) -> Option<Head> {
    if e.len() < 29 || e[0] != ID_MACRO || e[3] == 255 && e[7] == 255 || e[28] == 0 {
        return None;
    }
    Some(Head { mode: if e[3] <= 2 { e[3] } else { 0 }, loops: e[7].max(1) })
}

/// The 128 bytes of a slot (`ib`): mode 0, loops 4, entry count 25, entries `[0x80 = up | ms, code]` from 26, sum at 126.
/// A delay above 127 ms keeps its last two digits in the event and adds an entry `[n, 3]` = n x 100 ms.
pub fn macro_buf(events: &[MacroEvent], mode: u8) -> Result<[u8; MACRO_BUF], String> {
    if events.len() < 2 || !events.iter().any(|e| e.down) {
        return Err("macro harus berisi minimal satu tombol yang ditekan dan dilepas".into());
    }
    let mut entries: Vec<[u8; 2]> = Vec::new();
    for e in events {
        let code = match (e.kind, e.code) {
            (MacroKind::Key, c @ (4..=164 | 224..=231)) => c,
            (MacroKind::Mouse, 1) => 241,
            (MacroKind::Mouse, 2) => 242,
            (MacroKind::Mouse, 4) => 243,
            (MacroKind::Mouse, 8) => 245,
            (MacroKind::Mouse, 16) => 244,
            _ => return Err(format!("event macro {} tidak dikenal", e.code)),
        };
        if e.delay > MACRO_MAX_DELAY {
            return Err(format!("jeda macro maksimal {MACRO_MAX_DELAY} ms"));
        }
        let ms = e.delay.max(1);
        let up = if e.down { 0 } else { 0x80 };
        if ms <= 127 {
            entries.push([up | ms as u8, code]);
        } else {
            entries.push([up | (ms % 100).max(1) as u8, code]);
            entries.push([(ms / 100) as u8, 3]);
        }
    }
    if entries.len() > MACRO_MAX_EVENTS {
        return Err(format!("macro terlalu panjang untuk ATLAS 3315: maksimal {MACRO_MAX_EVENTS} event, jeda di atas 127 ms dihitung satu event lagi"));
    }
    let mut b = [0u8; MACRO_BUF];
    b[0] = mode.min(2);
    b[4] = 1;
    b[COUNT_AT] = entries.len() as u8;
    for (i, e) in entries.iter().enumerate() {
        b[26 + 2 * i..28 + 2 * i].copy_from_slice(e);
    }
    let s = sum16(&b[..126]);
    b[126..].copy_from_slice(&s);
    Ok(b)
}

/// An emptied slot, as the Hub sends it.
pub const EMPTY_MACRO: [u8; MACRO_BUF] = [0; MACRO_BUF];

/// The three reports that put `b` in `slot` (0-based).
pub fn macro_frames(slot: usize, b: &[u8; MACRO_BUF]) -> [[u8; 64]; 3] {
    std::array::from_fn(|k| {
        let mut f = [0u8; 64];
        let data = &b[k * 60..(k * 60 + 60).min(MACRO_BUF)];
        f[..4].copy_from_slice(&[ID_MACRO, data.len() as u8 + 4, slot as u8 + 1, k as u8]);
        f[4..4 + data.len()].copy_from_slice(data);
        f
    })
}

/// Whitelist for a macro write: the three reports together are one slot this codec builds.
pub fn macro_allowed(f: &[[u8; 64]; 3]) -> bool {
    let slot = f[0][2];
    let mut b = [0u8; MACRO_BUF];
    for (k, r) in f.iter().enumerate() {
        let n = (MACRO_BUF - 60 * k).min(60);
        if r[..4] != [ID_MACRO, n as u8 + 4, slot, k as u8] || r[4 + n..].iter().any(|&x| x != 0) {
            return false;
        }
        b[60 * k..60 * k + n].copy_from_slice(&r[4..4 + n]);
    }
    let n = b[COUNT_AT] as usize;
    let known = |e: &[u8]| matches!(e[1], 3..=164 | 224..=231 | 241..=245);
    (1..=MACRO_SLOTS as u8).contains(&slot)
        && (b == EMPTY_MACRO
            || b[0] <= 2
                && b[4] == 1
                && (2..=MACRO_MAX_EVENTS).contains(&n)
                && b[1..4] == [0; 3]
                && b[5..COUNT_AT].iter().chain(&b[26 + 2 * n..126]).all(|&x| x == 0)
                && b[26..26 + 2 * n].chunks_exact(2).all(known)
                && sum16(&b[..126]) == b[126..])
}

/// The first report read from a slot shows `b`, as far as it goes (`mode`: also the play mode and loops).
pub fn shows(e: &[u8], b: &[u8; MACRO_BUF], mode: bool) -> bool {
    let Some(seen) = head(e).and_then(|_| e.get(READ_AT..e.len().min(64))) else { return false };
    seen[COUNT_AT..] == b[COUNT_AT..seen.len()] && (!mode || seen[0] == b[0] && seen[4] == b[4])
}

/// All entries of `b` fit in the first report (64 bytes), so `shows` compares the whole macro.
pub fn fully_shown(b: &[u8; MACRO_BUF]) -> bool {
    READ_AT + 26 + 2 * b[COUNT_AT] as usize <= 64
}

// ---------- profile ----------

/// `zy(e,5)`: switch to onboard profile `p` (1-based) of five; 10 bytes through the dongle, 6 over the cable.
pub fn profile_frame(p: u8, dongle: bool) -> Vec<u8> {
    let n = if dongle { 10 } else { 6 };
    let p = p.clamp(1, PROFILES);
    let mut f = vec![0u8; n];
    f[..6].copy_from_slice(&[ID_PROFILE, n as u8, p, !p, PROFILES, !PROFILES]);
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::DEFAULT_BUTTONS;

    /// The Hub's factory button report (`Qy`).
    const QY: [u8; 59] = [
        8, 59, 1, 2, 0, 0, 3, 0, 0, 4, 0, 0, 5, 0, 0, 6, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 13, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0, 0,
        1, 0, 0, 1, 0, 0, 1, 0, 0, 9, 0, 0, 10, 0, 0, 0, 62,
    ];
    const NONE: [Option<Head>; MACRO_SLOTS] = [None; MACRO_SLOTS];

    fn ev(kind: MacroKind, code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind, code, down, delay }
    }

    /// The first report as the mouse gives it back: the slot data from byte 3.
    fn read_back(b: &[u8; MACRO_BUF]) -> Vec<u8> {
        let mut e = vec![ID_MACRO, 64, 1];
        e.extend(&b[..61]);
        e
    }

    #[test]
    fn factory_buttons() {
        let raw = parse_buttons(&QY).unwrap();
        assert_eq!(decode_buttons(&raw, &NONE), DEFAULT_BUTTONS);
        assert_eq!(build_buttons(&raw, &DEFAULT_BUTTONS, &DEFAULT_BUTTONS, 1).unwrap(), None);
        let mut bad = QY;
        bad[6] = 4;
        assert!(parse_buttons(&bad).is_err() && parse_buttons(&QY[..58]).is_err());
    }

    /// Bytes and sums worked out by hand from `eb`.
    #[test]
    fn button_writes() {
        let mut new = DEFAULT_BUTTONS;
        new[3] = [0x10, 1, 6, 0]; // back -> Ctrl+C: record 3 = 17 1 6
        new[5] = [0x70, 9, 1, MACRO_MODE_HOLD]; // DPI -> macro slot 10: record 9 = 18 0 10
        new[7] = [0x30, 0xEA, 0, 0]; // scroll down -> volume down: record 17 = 28
        let r = build_buttons(&QY, &DEFAULT_BUTTONS, &new, 4).unwrap().unwrap();
        let mut want = QY;
        want[2] = 4;
        want[12..15].copy_from_slice(&[17, 1, 6]);
        want[30..33].copy_from_slice(&[18, 0, 10]);
        want[54] = 28;
        // 62 - 5 + 24 - 13 + 28 - 10 + 28 = 114
        want[57..].copy_from_slice(&[0, 114]);
        assert_eq!(r, want);
        assert!(buttons_allowed(&r, &QY));
        assert_eq!(slots_used(&r), [9]);
        let mut heads = NONE;
        assert_eq!(decode_buttons(&r, &heads)[5], [RAW_BUTTON, 18, 0, 10], "play mode not read: Kustom");
        heads[9] = Some(Head { mode: 2, loops: 1 });
        assert_eq!(decode_buttons(&r, &heads), new);
        heads[9] = Some(Head { mode: 0, loops: 3 });
        assert_eq!(decode_buttons(&r, &heads)[5], [0x70, 9, 3, MACRO_MODE_COUNT]);
        heads[9] = Some(Head { mode: 1, loops: 1 });
        assert_eq!(decode_buttons(&r, &heads)[5], [0x70, 9, 1, MACRO_MODE_ANY]);
    }

    /// Every offered action has a record and reads back as itself; nothing else is accepted.
    #[test]
    fn actions_and_refusals() {
        for a in ACTIONS {
            let mut new = DEFAULT_BUTTONS;
            new[2] = a.code;
            if let Some(r) = build_buttons(&QY, &DEFAULT_BUTTONS, &new, 1).unwrap() {
                assert!(buttons_allowed(&r, &QY), "{}", a.label);
                assert_eq!(decode_buttons(&r, &NONE), new, "{}", a.label);
            }
        }
        let put = |i: usize, b: Button| {
            let mut new = DEFAULT_BUTTONS;
            new[i] = b;
            build_buttons(&QY, &DEFAULT_BUTTONS, &new, 1)
        };
        assert!(put(0, [0x20, 2, 0, 0]).is_err(), "left is locked");
        for bad in [
            [0x70, 10, 1, 2],
            [0x70, 0, 2, 0], // the Hub plays a macro once
            [0x70, 0, 1, 3],
            [0x10, 0x10, 4, 0],
            [0x10, 0, 3, 0],
            [RAW_BUTTON, 16, 0, 0],
            [RAW_BUTTON, 8, 1, 0],
            [0x30, 0x40, 0, 0],
        ] {
            assert!(put(2, bad).is_err(), "{bad:02X?}");
        }
        // an unknown record stays as it is while another button changes
        let mut raw = QY;
        raw[9..12].copy_from_slice(&[40, 1, 2]);
        let sum = sum16(&raw[3..57]);
        raw[57..].copy_from_slice(&sum);
        let cur = decode_buttons(&raw, &NONE);
        assert_eq!(cur[2], [RAW_BUTTON, 40, 1, 2]);
        let mut new = cur;
        new[1] = [0, 0, 0, 0];
        let r = build_buttons(&raw, &cur, &new, 1).unwrap().unwrap();
        assert!(r[9..12] == [40, 1, 2] && r[6] == 1 && buttons_allowed(&r, &raw));
        assert!(!buttons_allowed(&r, &QY), "not when the mouse did not hold it");
        assert!(buttons_allowed(&raw, &raw), "putting the old report back");
        let mut left = QY.to_vec();
        left[3] = 3;
        left[58] += 1;
        assert!(!buttons_allowed(&left, &QY));
        let mut hidden = QY.to_vec();
        hidden[18] = 2; // record 5 is not a button of the Hub
        hidden[58] += 1;
        assert!(!buttons_allowed(&hidden, &QY));
    }

    /// `ib` worked out by hand: Ctrl down 10 ms, C down 300 ms, C up 127 ms, Ctrl up 0 ms (stored as 1).
    #[test]
    fn macro_reports() {
        use MacroKind::*;
        let m = [ev(Key, 224, true, 10), ev(Key, 6, true, 350), ev(Key, 6, false, 127), ev(Key, 224, false, 0)];
        let b = macro_buf(&m, 2).unwrap();
        assert_eq!((b[0], b[4], b[25]), (2, 1, 5));
        assert_eq!(b[26..36], [10, 224, 50, 6, 3, 3, 0xFF, 6, 0x81, 224]);
        let sum: u32 = 2 + 1 + 5 + 10 + 224 + 50 + 6 + 3 + 3 + 255 + 6 + 129 + 224;
        assert_eq!(b[126..], (sum as u16).to_be_bytes());
        let f = macro_frames(6, &b);
        assert_eq!((f[0][..5].to_vec(), f[1][..4].to_vec(), f[2][..4].to_vec()), (vec![9, 64, 7, 0, 2], vec![9, 64, 7, 1], vec![9, 12, 7, 2]));
        assert_eq!(f[2][10..12], b[126..], "the sum is the last thing sent");
        assert!(macro_allowed(&f) && macro_allowed(&macro_frames(0, &EMPTY_MACRO)));
        for (r, i, v) in [(0, 2, 11), (0, 4, 3), (0, 8, 2), (1, 3, 2), (2, 20, 1), (0, 30, 9)] {
            let mut x = f;
            x[r][i] = v;
            assert!(!macro_allowed(&x), "{r} {i}");
        }
        let mouse: Vec<u8> = [1, 2, 4, 8, 16].iter().flat_map(|&c| macro_buf(&[ev(Mouse, c, true, 1), ev(Mouse, c, false, 1)], 0).unwrap()[26..28].to_vec()).collect();
        assert_eq!(mouse, [1, 241, 1, 242, 1, 243, 1, 245, 1, 244]);
        // limits: 50 entries, 25500 ms = [1] + [255, 3]
        let long: Vec<_> = (0..50).map(|i| ev(Key, 4, i % 2 == 0, 127)).collect();
        let full = macro_buf(&long, 1).unwrap();
        assert!(full[25] == 50 && full[124..126] == [0xFF, 4] && macro_allowed(&macro_frames(9, &full)));
        let mut over = long.clone();
        over[0].delay = 128;
        assert!(macro_buf(&over, 1).is_err(), "a long delay takes an entry of its own");
        let slow = macro_buf(&[ev(Key, 4, true, 25500), ev(Key, 4, false, 1)], 0).unwrap();
        assert_eq!(slow[26..32], [1, 4, 255, 3, 0x81, 4]);
        assert!(macro_allowed(&macro_frames(0, &slow)));
        for bad in [ev(Key, 4, true, 25501), ev(Key, 3, true, 1), ev(Key, 165, true, 1), ev(Mouse, 3, true, 1)] {
            assert!(macro_buf(&[bad, ev(Key, 4, false, 1)], 0).is_err(), "{bad:?}");
        }
        assert!(macro_buf(&m[..1], 0).is_err() && macro_buf(&m[2..], 0).is_err());
    }

    #[test]
    fn macro_headers() {
        let m = |n: u8| (0..n).map(|i| ev(MacroKind::Key, 4 + i / 2, i % 2 == 0, 5)).collect::<Vec<_>>();
        let b = macro_buf(&m(4), 2).unwrap();
        let e = read_back(&b);
        assert_eq!(head(&e), Some(Head { mode: 2, loops: 1 }));
        assert!(shows(&e, &b, true));
        let once = macro_buf(&m(4), 0).unwrap();
        assert!(shows(&e, &once, false) && !shows(&e, &once, true));
        assert!(!shows(&e, &macro_buf(&m(6), 2).unwrap(), false));
        assert_eq!(head(&[&[9, 64, 1][..], &[255; 61]].concat()), None);
        assert_eq!(head(&read_back(&EMPTY_MACRO)), None);
        assert_eq!(head(&e[..28]), None);
        // 17 entries fit in the first report
        assert!(fully_shown(&macro_buf(&m(17), 0).unwrap()) && !fully_shown(&macro_buf(&m(18), 0).unwrap()));
        let (a, mut c) = (macro_buf(&m(30), 0).unwrap(), m(30));
        c[29].delay = 9;
        assert!(shows(&read_back(&a), &macro_buf(&c, 0).unwrap(), true), "a later difference is not visible");
    }

    #[test]
    fn profile_frames() {
        assert_eq!(profile_frame(1, false), [12, 6, 1, 0xFE, 5, 0xFA]);
        assert_eq!(profile_frame(5, true), [12, 10, 5, 0xFA, 5, 0xFA, 0, 0, 0, 0]);
    }
}
