//! SPIRIT Pro 3950 / Smokey Black button map and macros: pure codec and the frames around them, no device I/O.
//! `spiritpro8k.rs` does the I/O.
//!
//! Proven from the Press Play Hub bundle (read as text): v1 = class `pC` (`oC`, `aC`, `iC`, `nC`, `eC`, presets `bC`),
//! v2 = class `xT` (`Fw`, `Pw`, `Bw`, `Rw`, `Iw`, presets `Kw`). Records and macro bytes are the same on both mice,
//! the frames around them are not.
//! - button map: 16 records of 4 bytes in one raw 64-byte reply (no header). Positions `POS` are the buttons; 12 and
//!   13 always hold `01 00 F9 01` / `01 00 F9 FF` (the Hub takes a reply without them for damaged).
//! - macro: `repeat u16, events.., 00 00`, at most 256 bytes. Event: `code, 80|delay` (down) / `code, delay` (up) with
//!   a delay of 1..127 ms, or `code, 80|0, delay u16 LE` for any other delay.
//!
//! Buttons use the app's own codes (`protocol::Button`). A record without one is `[RAW_BUTTON, b0, b1, b2]` when it
//! can be chosen (`ACTIONS`), else `[RAW_BUTTON, b0 | 80, b1, b2]`: shown as "Kustom" and never written.

use super::spiritpro8k::{ck, Frame, LEN};
use super::{ButtonAction, RAW_BUTTON};
use crate::protocol::{Button, MacroEvent, MacroKind, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};

// v1 / v2 commands. Never mixed: v1 0x02 is a factory reset, v1 has no 0x00 / 0x01 / 0x03 of ours.
pub const V1_GET_KEYS: u8 = 0xD0;
pub const V1_SET_KEYS: u8 = 0x09;
pub const V1_SET_KEY: u8 = 0x50;
pub const V1_GET_MACRO: u8 = 0x96;
pub const V1_SET_MACRO: u8 = 0x16;
pub const V2_GET_KEYS: u8 = 0x81;
pub const V2_SET_KEYS: u8 = 0x01;
pub const V2_SET_KEY: u8 = 0x00;
pub const V2_GET_MACRO: u8 = 0x83;
pub const V2_SET_MACRO: u8 = 0x03;

/// Wispmouse button slot (left, right, middle, back, forward, DPI, wheel up, wheel down) -> position in the map
/// (Hub `YS` / `Ow`, whose own order is left, middle, right, wheel up, wheel down, forward, back, DPI).
pub const POS: [usize; 8] = [0, 1, 2, 4, 3, 5, 14, 15];
/// The Hub's check on a map reply (`XS` / `Mw`).
const FIXED: [(usize, [u8; 4]); 2] = [(12, [1, 0, 0xF9, 1]), (13, [1, 0, 0xF9, 0xFF])];
/// Positions the v1 bulk write has no room for: the Hub sends zeros there.
const V1_GAP: std::ops::Range<usize> = 6..12;

pub const MACRO_SLOTS: usize = 8;
pub const MACRO_MIN_EVENTS: usize = 2;
pub const MACRO_MAX_EVENTS: usize = 63;
const MACRO_MAX: usize = 256;
/// Macro bytes per write frame.
const PART: usize = 56;

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// Every choice in the Hub's list, in its order, except the keyboard combinations: those are in the window's own
/// keyboard picker (`[0x10, mods, usage, 0]`).
pub static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("DPI", "Sniper (DPI sementara)", [RAW_BUTTON, 20, 200, 4]),
    action("Sistem", "Matikan PC", [RAW_BUTTON, 2, 0, 0x81]),
    action("Sistem", "Tidurkan PC", [RAW_BUTTON, 2, 0, 0x82]),
    action("Sistem", "Bangunkan PC", [RAW_BUTTON, 2, 0, 0x83]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Kecerahan layar +", [0x30, 0x6F, 0, 0]),
    action("Media", "Kecerahan layar −", [0x30, 0x70, 0, 0]),
];

fn offered(code: &Button) -> bool {
    ACTIONS.iter().any(|a| a.code == *code)
}

fn rec(map: &Frame, pos: usize) -> [u8; 4] {
    [map[4 * pos], map[4 * pos + 1], map[4 * pos + 2], map[4 * pos + 3]]
}

// ---------- buttons ----------

/// A whole, undamaged button map (Hub `ZS` / `Nw`).
pub fn map_ok(map: &Frame) -> bool {
    FIXED.iter().all(|&(p, r)| rec(map, p) == r)
}

/// Keyboard record (Hub `OC`): modifiers (1 Ctrl, 2 Shift, 4 Alt, 8 Win) then the key, at most three.
fn combo(mods: u8, usage: u8) -> Result<[u8; 4], String> {
    if mods > 0x0F || !(4..=231).contains(&usage) || (224..228).contains(&usage) && mods & 1 << (usage - 224) != 0 {
        return Err("tombol keyboard tidak dikenal".into());
    }
    let mut k: Vec<u8> = (0..4).filter(|i| mods & 1 << i != 0).map(|i| 224 + i).collect();
    k.push(usage);
    match k[..] {
        [a] => Ok([0, 0, a, 0]),
        [a, b] => Ok([0, 0, a, b]),
        [a, b, c] => Ok([0, a, b, c]),
        _ => Err("kombinasi tombol maksimal 3 tombol".into()),
    }
}

fn decode_combo(r: &[u8; 4]) -> Option<Button> {
    let k: Vec<u8> = r[1..].iter().copied().filter(|&k| k != 0).collect();
    let (&usage, held) = k.split_last()?;
    let mut mods = 0;
    for m in held {
        mods |= 1 << m.checked_sub(224).filter(|b| *b < 4)?;
    }
    (combo(mods, usage).ok()? == *r).then_some([0x10, mods, usage, 0])
}

fn decode_record(r: &[u8; 4]) -> Button {
    let known = match *r {
        [0, 0, 0, 0] => Some([0, 0, 0, 0]),
        [0, ..] => decode_combo(r),
        [1, 0, b @ 0xF0..=0xF4, 0] => Some([0x20, 1 << (b - 0xF0), 0, 0]),
        [1, 0, 0xF5, d @ (1 | 0xFF)] => Some([0x21, 0x38, d, 0]),
        [20, 0, 0, 0] => Some([0x21, 0x55, 0, 0]),
        [20, 0, d @ 1..=2, 0] => Some([0xF0, 1, d, 0]),
        [3, 0, lo, hi] => Some([0x30, lo, hi, 0]).filter(offered),
        [9, m @ 0..=2, slot, 0] if (slot as usize) < MACRO_SLOTS => {
            Some([0x70, slot, 1, [MACRO_MODE_COUNT, MACRO_MODE_TOGGLE, MACRO_MODE_HOLD][m as usize]])
        }
        _ => Some([RAW_BUTTON, r[0], r[1], r[2]]).filter(|b| offered(b) && encode(b).as_ref() == Ok(r)),
    };
    known.unwrap_or([RAW_BUTTON, r[0] | 0x80, r[1], r[2]])
}

fn encode(b: &Button) -> Result<[u8; 4], String> {
    Ok(match *b {
        [0, 0, 0, 0] => [0; 4],
        [0x10, mods, usage, 0] => combo(mods, usage)?,
        [0x20, m @ (1 | 2 | 4 | 8 | 16), 0, 0] => [1, 0, 0xF0 + m.trailing_zeros() as u8, 0],
        [0x21, 0x38, d @ (1 | 0xFF), 0] => [1, 0, 0xF5, d],
        [0x21, 0x55, 0, 0] => [20, 0, 0, 0],
        [0xF0, 1, d @ 1..=2, 0] => [20, 0, d, 0],
        [0x30, lo, hi, 0] if offered(b) => [3, 0, lo, hi],
        // the fourth byte of every offered raw record is 0
        [RAW_BUTTON, a, c, d] if offered(b) => [a, c, d, 0],
        [0x70, slot, count, mode] => {
            if slot as usize >= MACRO_SLOTS {
                return Err(format!("mouse ini hanya punya {MACRO_SLOTS} slot macro"));
            }
            match (mode, count) {
                (MACRO_MODE_COUNT, 1) => [9, 0, slot, 0],
                (MACRO_MODE_TOGGLE, 1) => [9, 1, slot, 0],
                (MACRO_MODE_HOLD, 1) => [9, 2, slot, 0],
                _ => return Err("mouse ini hanya bisa memutar macro sekali, toggle, atau selama ditahan".into()),
            }
        }
        _ => return Err("aksi tombol tidak dikenal".into()),
    })
}

pub fn decode(map: &Frame) -> [Button; 8] {
    POS.map(|p| decode_record(&rec(map, p)))
}

/// The map with the buttons of `new` that differ from it written in. The left button stays.
pub fn patch(map: &Frame, new: &[Button; 8]) -> Result<Frame, String> {
    let cur = decode(map);
    let mut out = *map;
    for i in (0..8).filter(|&i| new[i] != cur[i]) {
        if i == 0 {
            return Err("tombol kiri tidak boleh diubah".into());
        }
        if i >= 6 && new[i][0] == 0x70 && new[i][3] == MACRO_MODE_HOLD {
            return Err("macro selama ditahan tidak bisa dipasang di scroll".into());
        }
        let r = encode(&new[i]).map_err(|e| format!("tombol {}: {e}", i + 1))?;
        out[4 * POS[i]..4 * POS[i] + 4].copy_from_slice(&r);
    }
    Ok(out)
}

/// The v1 bulk write carries no records for `V1_GAP`: it would clear them, so a mouse that holds something there is
/// left alone.
pub fn v1_writable(map: &Frame) -> bool {
    V1_GAP.clone().all(|p| rec(map, p) == [0; 4])
}

fn sealed(mut f: Frame) -> Frame {
    f[7] = ck(&f);
    f
}

/// The two frames that write the whole map (v1 `oC`, v2 `Fw`), then one frame per macro button (v1 `aC`, v2 `Pw`):
/// the Hub sends those records again on their own.
pub fn map_frames(v2: bool, map: &Frame, profile: u8) -> Vec<Frame> {
    let (mut a, mut b) = ([0u8; LEN], [0u8; LEN]);
    if v2 {
        a[..3].copy_from_slice(&[V2_SET_KEYS, profile, 0]);
        b[..3].copy_from_slice(&[V2_SET_KEYS, profile, 1]);
        a[8..].copy_from_slice(&map[..PART]);
    } else {
        a[..3].copy_from_slice(&[V1_SET_KEYS, profile, 64]);
        b[..5].copy_from_slice(&[V1_SET_KEYS, profile, 64, 0, 1]);
        a[8..32].copy_from_slice(&map[..24]);
        a[56..].copy_from_slice(&map[48..PART]);
    }
    b[8..16].copy_from_slice(&map[PART..]);
    let mut out = vec![sealed(a), sealed(b)];
    for p in &POS[1..] {
        let p = *p;
        let r = rec(map, p);
        if decode_record(&r)[0] == 0x70 {
            let mut f = [0u8; LEN];
            if v2 {
                f[..2].copy_from_slice(&[V2_SET_KEY, p as u8]);
            } else {
                f[..3].copy_from_slice(&[V1_SET_KEY, profile, p as u8]);
            }
            f[8..12].copy_from_slice(&r);
            out.push(sealed(f));
        }
    }
    out
}

/// Whitelist for `map_frames`: `base` is the map the mouse returned. Only the buttons (not the left one) may differ
/// from it, and only as records this codec writes.
pub fn map_frame_ok(v2: bool, f: &Frame, base: &Frame) -> bool {
    if !map_ok(base) || f[1] > 7 {
        return false;
    }
    let second = if v2 { f[2] == 1 } else { f[4] == 1 };
    let mut map = *base;
    if second {
        map[PART..].copy_from_slice(&f[8..16]);
    } else {
        map[..24].copy_from_slice(&f[8..32]);
        if v2 {
            map[24..48].copy_from_slice(&f[32..56]);
        }
        map[48..PART].copy_from_slice(&f[56..]);
    }
    let ok = |p: usize| {
        let r = rec(&map, p);
        let write = POS[1..].contains(&p) && encode(&decode_record(&r)).as_ref() == Ok(&r);
        r == rec(base, p) || write
    };
    // rebuilding the frame checks every other byte (header, gap, padding, checksum)
    let same = map_frames(v2, &map, f[1])[second as usize] == *f;
    same && (v2 || v1_writable(base)) && (0..16).all(ok)
}

/// Whitelist for the one-record frames: a macro record on a button, never the left one.
pub fn key_frame_ok(v2: bool, f: &Frame) -> bool {
    let (p, body) = if v2 { (f[1], 2) } else { (f[2], 3) };
    let r = [f[8], f[9], f[10], f[11]];
    (v2 || f[1] < 8)
        && POS[1..].contains(&(p as usize))
        && r[0] == 9
        && decode_record(&r)[0] == 0x70
        && f[body..7].iter().chain(&f[12..]).all(|&b| b == 0)
        && f[7] == ck(f)
}

// ---------- macros ----------

/// The macro bytes (Hub `nC` / `Rw` with repeat 1).
pub fn encode_macro(events: &[MacroEvent]) -> Result<Vec<u8>, String> {
    if !(MACRO_MIN_EVENTS..=MACRO_MAX_EVENTS).contains(&events.len()) {
        return Err(format!("macro harus {MACRO_MIN_EVENTS}..{MACRO_MAX_EVENTS} event, ini {}", events.len()));
    }
    if !events.iter().any(|e| e.down) {
        return Err("macro tidak punya tombol yang ditekan".into());
    }
    let mut b = vec![1, 0];
    for e in events {
        let code = match (e.kind, e.code) {
            (MacroKind::Key, c @ 4..=231) => c,
            (MacroKind::Mouse, c @ (1 | 2 | 4 | 8 | 16)) => 0xF0 + c.trailing_zeros() as u8,
            _ => return Err(format!("event macro {} tidak dikenal", e.code)),
        };
        let down = if e.down { 0x80 } else { 0 };
        match e.delay {
            d @ 1..=127 => b.extend([code, down | d as u8]),
            d => b.extend([code, down, d as u8, (d >> 8) as u8]),
        }
    }
    // the mouse stops at 00 00; the padding of the last frame gives it, except when the macro fills that frame
    if b.len() % PART == 0 {
        b.extend([0, 0]);
    }
    Ok(b)
}

/// Where the events end (the place of `00 00`), as the Hub's `eC` / `Iw` walks them; None = not in these bytes yet.
fn macro_end(b: &[u8]) -> Option<usize> {
    let mut r = 2;
    loop {
        match *b.get(r..r + 2)? {
            [0, 0] => return Some(r),
            [0xF9, 0] => r += 6,
            [0xF9, _] => r += 4,
            [_, d] => r += if d & 0x7F != 0 { 2 } else { 4 },
            _ => return None,
        }
    }
}

/// No more of this slot has to be read: its macro ends in `b`, or it was never written (erased memory).
pub fn macro_read(b: &[u8]) -> bool {
    b.len() >= MACRO_MAX || b.len() >= 4 && b[..4] == [0xFF; 4] || macro_end(b).is_some()
}

/// The slot holds at least one event.
pub fn has_macro(b: &[u8]) -> bool {
    b.len() >= 4 && b[..4] != [0xFF; 4] && macro_end(b) != Some(2)
}

/// `b` (as read) holds exactly the macro `want`.
pub fn holds(b: &[u8], want: &[u8]) -> bool {
    let end = macro_end(want).unwrap_or(want.len());
    b.starts_with(&want[..end]) && (end == MACRO_MAX || macro_end(b) == Some(end))
}

/// The frames that write `data` to `slot` (v1 `iC`, v2 `Bw`): 56 bytes each, `last` set on the final one.
pub fn macro_frames(v2: bool, slot: u8, data: &[u8]) -> Vec<Frame> {
    let parts = data.len().div_ceil(PART);
    let frame = |(n, part): (usize, &[u8])| {
        let mut f = [0u8; LEN];
        f[..5].copy_from_slice(&[if v2 { V2_SET_MACRO } else { V1_SET_MACRO }, slot, n as u8, PART as u8, (n + 1 == parts) as u8]);
        f[8..8 + part.len()].copy_from_slice(part);
        sealed(f)
    };
    data.chunks(PART).enumerate().map(frame).collect()
}

pub fn macro_frame_ok(f: &Frame) -> bool {
    (f[1] as usize) < MACRO_SLOTS
        && (f[2] as usize) < MACRO_MAX.div_ceil(PART)
        && f[3] as usize == PART
        && f[4] <= 1
        && f[5..7] == [0, 0]
        && f[7] == ck(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected bytes come from running a line-by-line Python port of the Hub's functions (bC, OC, oC, aC, iC, nC and
    // Kw, iT, Fw, Pw, Bw, Rw), not from this code.

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Factory map of the Smokey Black (Hub `Jw`); the 3950 has zeros at position 6 (Hub `hC`).
    pub fn factory(v2: bool) -> Frame {
        let mut m = [0u8; LEN];
        let r: [[u8; 4]; 7] =
            [[1, 0, 240, 0], [1, 0, 241, 0], [1, 0, 242, 0], [1, 0, 244, 0], [1, 0, 243, 0], [20, 0, 0, 0], [10, 5, 0, 0]];
        for (p, r) in r.iter().enumerate().take(if v2 { 7 } else { 6 }) {
            m[4 * p..4 * p + 4].copy_from_slice(r);
        }
        for (p, r) in [(12, [1, 0, 249, 1]), (13, [1, 0, 249, 255]), (14, [1, 0, 245, 1]), (15, [1, 0, 245, 255])] {
            m[4 * p..4 * p + 4].copy_from_slice(&r);
        }
        m
    }

    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Key, code, down, delay }
    }
    fn mouse(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Mouse, code, down, delay }
    }

    /// Back = Ctrl+Shift+A, forward = macro 6 while held, wheel up = volume up, on profile 4.
    #[test]
    fn map_frames_match_hub() {
        let tail = |n: usize| " 00".repeat(n);
        let expect = |v2: bool| -> [String; 3] {
            if v2 {
                [
                    format!("01 03 00 00 00 00 00 FB 01 00 F0 00 01 00 F1 00 01 00 F2 00 09 02 05 00 00 E0 E1 04 14 00 00 00 0A 05{} 01 00 F9 01 01 00 F9 FF", tail(22)),
                    format!("01 03 01 00 00 00 00 FA 03 00 E9 00 01 00 F5 FF{}", tail(48)),
                    format!("00 03 00 00 00 00 00 FC 09 02 05 00{}", tail(52)),
                ]
            } else {
                [
                    format!("09 03 40 00 00 00 00 B3 01 00 F0 00 01 00 F1 00 01 00 F2 00 09 02 05 00 00 E0 E1 04 14 00 00 00{} 01 00 F9 01 01 00 F9 FF", tail(24)),
                    format!("09 03 40 00 01 00 00 B2 03 00 E9 00 01 00 F5 FF{}", tail(48)),
                    format!("50 03 03 00 00 00 00 A9 09 02 05 00{}", tail(52)),
                ]
            }
        };
        for v2 in [false, true] {
            let map = factory(v2);
            assert_eq!(decode(&map), crate::protocol::DEFAULT_BUTTONS);
            let mut b = decode(&map);
            b[3] = [0x10, 3, 4, 0];
            b[4] = [0x70, 5, 1, MACRO_MODE_HOLD];
            b[6] = [0x30, 0xE9, 0, 0];
            let want = patch(&map, &b).unwrap();
            assert_eq!(decode(&want), b);
            let f = map_frames(v2, &want, 3);
            assert_eq!(f.iter().map(|f| hex(f)).collect::<Vec<_>>(), expect(v2));
            assert!(map_frame_ok(v2, &f[0], &map) && map_frame_ok(v2, &f[1], &map) && key_frame_ok(v2, &f[2]));
            assert!(!map_frame_ok(!v2, &f[0], &map));
            // one changed byte anywhere is refused, except where it makes another record the mouse takes
            for n in 0..2 {
                for i in (1..LEN).filter(|i| !(8..32).contains(i) && *i != 1) {
                    let mut x = f[n];
                    x[i] ^= 0x40;
                    if i != 7 {
                        x[7] = ck(&x);
                    }
                    assert!(!map_frame_ok(v2, &x, &map), "frame {n} byte {i}");
                }
            }
            let mut left = f[0];
            left[10] = 0xF1;
            assert!(!map_frame_ok(v2, &left, &map), "left button");
            let mut p9 = map_frames(v2, &want, 8)[0];
            p9[7] = ck(&p9);
            assert!(!map_frame_ok(v2, &p9, &map));
        }
    }

    #[test]
    fn buttons_round_trip() {
        let map = factory(true);
        for i in 1..8 {
            for a in ACTIONS {
                let mut b = decode(&map);
                b[i] = a.code;
                let m = patch(&map, &b).unwrap();
                assert_eq!(decode(&m)[i], a.code, "{}", a.label);
            }
        }
        // Hub presets: Win+L, Ctrl+C
        assert_eq!(combo(8, 15).unwrap(), [0, 0, 227, 15]);
        assert_eq!(combo(1, 6).unwrap(), [0, 0, 224, 6]);
        assert_eq!(combo(0, 4).unwrap(), [0, 0, 4, 0]);
        assert!(combo(7, 4).is_err() && combo(0, 3).is_err() && combo(16, 4).is_err());
        let mut b = decode(&map);
        for bad in [[0x20, 3, 0, 0], [0x70, 8, 1, 0], [0x70, 0, 2, 0], [0x70, 0, 1, 4], [RAW_BUTTON, 2, 0, 0x84], [0x30, 1, 0, 0]] {
            b[1] = bad;
            assert!(patch(&map, &b).is_err(), "{bad:?}");
        }
        b = decode(&map);
        b[0] = [0x20, 2, 0, 0];
        assert!(patch(&map, &b).is_err());
        b = decode(&map);
        b[7] = [0x70, 0, 1, MACRO_MODE_HOLD];
        assert!(patch(&map, &b).is_err(), "not offered on the wheel");
        // a record this codec does not know is shown, kept when left alone, never written anew
        let mut odd = map;
        odd[4..8].copy_from_slice(&[7, 1, 2, 3]);
        let mut b = decode(&odd);
        assert_eq!(b[1], [RAW_BUTTON, 0x87, 1, 2]);
        b[2] = [0, 0, 0, 0];
        let m = patch(&odd, &b).unwrap();
        assert_eq!(m[4..8], [7, 1, 2, 3]);
        assert!(map_frame_ok(true, &map_frames(true, &m, 0)[0], &odd));
        assert!(!map_frame_ok(true, &map_frames(true, &m, 0)[0], &map));
        assert!(!map_ok(&[0; LEN]) && map_ok(&map) && v1_writable(&factory(false)) && !v1_writable(&map));
    }

    #[test]
    fn macros_match_hub() {
        let ev = [key(4, true, 50), key(4, false, 0), key(224, true, 127), key(224, false, 128), mouse(1, true, 1), mouse(1, false, 65535)];
        let d = encode_macro(&ev).unwrap();
        assert_eq!(hex(&d), "01 00 04 B2 04 00 00 00 E0 FF E0 00 80 00 F0 81 F0 00 FF FF");
        for (v2, h) in [(false, "16 07 00 38 01 00 00 A9"), (true, "03 07 00 38 01 00 00 BC")] {
            let f = macro_frames(v2, 7, &d);
            assert_eq!(f.len(), 1);
            assert_eq!(hex(&f[0]), format!("{h} {}{}", hex(&d), " 00".repeat(36)));
            assert!(macro_frame_ok(&f[0]));
        }
        // the longest one: 63 events with 4 bytes each
        let ev: Vec<_> = (0..63).map(|i| key(4 + i / 2, i % 2 == 0, 300)).collect();
        let d = encode_macro(&ev).unwrap();
        let f = macro_frames(false, 2, &d);
        assert_eq!((d.len(), f.len()), (254, 5));
        assert!(hex(&f[0]).starts_with("16 02 00 38 00 00 00 AF 01 00 04 80 2C 01 04 00 2C 01 05 80 2C 01"));
        assert!(hex(&f[4]).starts_with("16 02 04 38 01 00 00 AA 2C 01 20 80 2C 01 20 00 2C 01 21 80"));
        assert!(f.iter().all(macro_frame_ok));
        let mut more = ev.clone();
        more.push(key(4, false, 1));
        assert!(encode_macro(&more).is_err() && encode_macro(&ev[..1]).is_err());
        assert!(encode_macro(&[key(3, true, 1), key(3, false, 1)]).is_err() && encode_macro(&[mouse(3, true, 1), mouse(3, false, 1)]).is_err());
        for (i, v) in [(1, 8u8), (2, 5), (3, 57), (4, 2), (5, 1)] {
            let mut x = f[0];
            x[i] = v;
            x[7] = ck(&x);
            assert!(!macro_frame_ok(&x), "byte {i}");
        }
    }

    #[test]
    fn macro_memory() {
        let d = encode_macro(&[key(4, true, 300), key(4, false, 5)]).unwrap();
        let mut mem = vec![0xFF; 64];
        assert!(macro_read(&mem) && !has_macro(&mem) && !holds(&mem, &d));
        mem = vec![0; 64];
        assert!(macro_read(&mem) && !has_macro(&mem));
        mem[..d.len()].copy_from_slice(&d);
        assert!(macro_read(&mem) && has_macro(&mem) && holds(&mem, &d));
        mem[d.len()] = 5; // one more event: another macro
        assert!(!holds(&mem, &d));
        // a macro that fills the last frame gets its own end
        let ev: Vec<_> = (0..27).map(|i| key(4, i % 2 == 0, 5)).collect();
        assert_eq!(encode_macro(&ev).unwrap().len(), 58);
        let long = encode_macro(&(0..63).map(|i| key(4, i % 2 == 0, 300)).collect::<Vec<_>>()).unwrap();
        let mut mem = long.clone();
        mem.resize(256, 0);
        assert!(!macro_read(&mem[..192]) && macro_read(&mem) && holds(&mem, &long));
        assert!(!holds(&mem, &d));
    }
}
