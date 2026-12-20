//! Compx button, shortcut and macro records (Press Play Spirit Pro 3395): pure codec, no device I/O.
//!
//! Proven from two official sources that agree on every encoding below (docs/spiritpro-keys.md): the Press Play Hub
//! driver `spirit-pro-dsed` and the Windows app (SPIRITProDSed.exe / HIDUsb.dll, read statically).
//! - button record, `96 + 4*key`: `[type, p1, p2, ck]`
//! - shortcut block, `0x100 + 0x20*key`: `[n, n * [80|40 + kind, lo, hi], ck]` (the record is then `05 00 00`)
//! - macro block, `0x300 + 0x180*slot`: `[name len, name[30], n, n * [80|40 + kind, lo, hi, delay hi, delay lo], ck]`
//!
//! Every check byte is `0x55 - sum`. Event kinds: 0 modifier mask, 1 keyboard usage, 2 media usage, 4 mouse mask.
//!
//! Buttons use the app's own codes (`protocol::Button`); a record without one is `[RAW_BUTTON, type, p1, p2]`. The raw
//! ones in `ACTIONS` can be chosen; any other is shown as "Kustom" and never written. A block counts as known only when
//! encoding it again gives the same bytes.

use super::{ButtonAction, RAW_BUTTON};
use crate::protocol::{Button, MacroEvent, MacroKind, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};

pub const KEYS_ADDR: usize = 96;
/// Left, right, middle, back, forward, DPI. Left is locked.
pub const KEY_COUNT: usize = 6;
pub const KEYS_LEN: usize = 4 * KEY_COUNT;
/// Bytes to read of a shortcut block (6 events, the most it holds).
pub const SHORTCUT_LEN: usize = 20;
pub const MACRO_SLOTS: usize = 8;
pub const MACRO_LEN: usize = 384;
pub const MACRO_MAX_EVENTS: usize = 70;
/// Play mode of a macro button next to `protocol::MACRO_MODE_*`: until any button is pressed.
pub const MACRO_MODE_ANY: u8 = 4;

/// Flash address and data (at most 10 bytes, never across a 256-byte page): one FLASH_WRITE.
pub type Write = (usize, Vec<u8>);

const CHUNK: usize = 10;
const MACRO_HEAD: usize = 32; // name length, name, event count
const MACRO_COUNT: usize = 31;
const NAME_MAX: usize = 30;
const SHORTCUT: [u8; 3] = [5, 0, 0];
const DOWN: u8 = 0x80;
const UP: u8 = 0x40;
const MODIFIER: u8 = 0;
const KEY: u8 = 1;
const MEDIA: u8 = 2;
const MOUSE: u8 = 4;
/// Macro repeat byte: 1..=250 times, or one of these.
const REPEAT_MAX: u8 = 250;
const UNTIL_SAME_KEY: u8 = 0xFD;
const WHILE_HELD: u8 = 0xFE;
const UNTIL_ANY_KEY: u8 = 0xFF;

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// Every choice in the Hub's button list, in its order (keyboard combinations and macros are chosen elsewhere). The
/// Windows app has the same bytes; its DPI lock and its two light-strip switches are left out (the Hub has neither).
pub static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 3, 1, 0]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 3, 2, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    // interval in ms, clicks (0 = while held)
    action("Fire key", "Fire key (ditahan, 20 ms)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, 50 ms)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, 100 ms)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, 50 ms)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, 50 ms)", [RAW_BUTTON, 4, 50, 3]),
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
    action("Khusus", "Ganti polling rate", [RAW_BUTTON, 7, 0, 0]),
    action("Khusus", "Ganti profil", [RAW_BUTTON, 9, 0, 0]),
    action("Khusus", "Lampu DPI nyala/mati", [RAW_BUTTON, 8, 1, 0]),
    action("Khusus", "Semua lampu nyala/mati", [RAW_BUTTON, 8, 0, 0]),
];

fn offered(code: &Button) -> bool {
    ACTIONS.iter().any(|a| a.code == *code)
}

pub fn shortcut_addr(key: usize) -> usize {
    0x100 + 0x20 * key
}

pub fn macro_addr(slot: usize) -> usize {
    0x300 + MACRO_LEN * slot
}

fn check(b: &[u8]) -> u8 {
    b.iter().fold(0x55u8, |a, x| a.wrapping_sub(*x))
}

/// The writes that turn `old` (as read; may be shorter or empty) into `new`: 10-byte chunks, cut at pages like the Hub.
fn changed(addr: usize, old: &[u8], new: &[u8]) -> Vec<Write> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < new.len() {
        let a = addr + i;
        let n = CHUNK.min(new.len() - i).min(256 - (a & 0xFF));
        if old.get(i..i + n) != Some(&new[i..i + n]) {
            out.push((a, new[i..i + n].to_vec()));
        }
        i += n;
    }
    out
}

// ---------- shortcuts ----------

/// (down, kind, value)
type Event = (bool, u8, u16);

fn shortcut_block(ev: &[Event]) -> Vec<u8> {
    let mut b = vec![ev.len() as u8];
    for &(down, kind, v) in ev {
        b.extend([if down { DOWN } else { UP } | kind, v as u8, (v >> 8) as u8]);
    }
    b.push(check(&b));
    b
}

/// Every key pressed in order, then released in reverse order.
fn press_release(keys: &[(u8, u16)]) -> Vec<u8> {
    let down = keys.iter().map(|&(k, v)| (true, k, v));
    let up = keys.iter().rev().map(|&(k, v)| (false, k, v));
    shortcut_block(&down.chain(up).collect::<Vec<_>>())
}

/// Modifiers (1 Ctrl, 2 Shift, 4 Alt, 8 Win) and a HID keyboard usage, at most three keys.
fn combo_block(mods: u8, usage: u8) -> Result<Vec<u8>, String> {
    if mods > 0x0F || !(4..=231).contains(&usage) {
        return Err("tombol keyboard tidak dikenal".into());
    }
    let (mask, key) = if usage >= 224 { (mods | 1 << (usage - 224), None) } else { (mods, Some(usage)) };
    let mut keys: Vec<(u8, u16)> = (0..8).map(|i| 1u8 << i).filter(|m| mask & m != 0).map(|m| (MODIFIER, m as u16)).collect();
    keys.extend(key.map(|k| (KEY, k as u16)));
    if keys.len() > 3 {
        return Err("kombinasi tombol maksimal 3 tombol".into());
    }
    Ok(press_release(&keys))
}

fn media_block(usage: u16) -> Result<Vec<u8>, String> {
    if !offered(&[0x30, usage as u8, (usage >> 8) as u8, 0]) {
        return Err("tombol media tidak dikenal".into());
    }
    Ok(press_release(&[(MEDIA, usage)]))
}

/// The app's code for a shortcut block, or None when it is not one this codec writes itself.
fn decode_shortcut(b: &[u8]) -> Option<Button> {
    let n = *b.first()? as usize;
    if !(2..=6).contains(&n) {
        return None;
    }
    let b = b.get(..3 * n + 2)?;
    let pressed: Vec<(u8, u16)> =
        b[1..].chunks_exact(3).take(n / 2).map(|e| (e[0] & 0x0F, e[1] as u16 | (e[2] as u16) << 8)).collect();
    let (button, again) = if let [(MEDIA, usage)] = pressed[..] {
        ([0x30, usage as u8, (usage >> 8) as u8, 0], media_block(usage))
    } else {
        let mut mask = 0u8;
        let mut key = 0u8;
        for &(kind, v) in &pressed {
            match kind {
                MODIFIER => mask |= v as u8,
                KEY => key = v as u8,
                _ => return None,
            }
        }
        if key == 0 && mask != 0 {
            // modifiers only: the highest one is "the key"
            let top = 7 - mask.leading_zeros() as u8;
            mask &= !(1 << top);
            key = 224 + top;
        }
        ([0x10, mask, key, 0], combo_block(mask, key))
    };
    (again.ok()? == b).then_some(button)
}

// ---------- buttons ----------

/// Keys whose record points at a shortcut block: read `SHORTCUT_LEN` bytes at `shortcut_addr(key)` for these.
pub fn needs_shortcut(keys: &[u8]) -> Vec<usize> {
    keys.chunks_exact(4).take(KEY_COUNT).enumerate().filter(|(_, r)| r[..3] == SHORTCUT).map(|(i, _)| i).collect()
}

fn decode_record(r: &[u8], shortcut: &[u8]) -> Button {
    if r[3] != check(&r[..3]) {
        // types end at 0x0B: with the top bit set, a damaged record never looks like an action that can be chosen
        return [RAW_BUTTON, r[0] | 0x80, r[1], r[2]];
    }
    let known = match [r[0], r[1], r[2]] {
        [0, 0, 0] => Some([0, 0, 0, 0]),
        [1, m, 0] if [1, 2, 4, 8, 16].contains(&m) => Some([0x20, m, 0, 0]),
        [2, 1, 0] => Some([0x21, 0x55, 0, 0]),
        [2, d @ 2..=3, 0] => Some([0xF0, 1, d - 1, 0]),
        [0x0B, 1, 0] => Some([0x21, 0x38, 1, 0]),
        [0x0B, 2, 0] => Some([0x21, 0x38, 0xFF, 0]),
        SHORTCUT => decode_shortcut(shortcut),
        [6, slot, rep] if (slot as usize) < MACRO_SLOTS => match rep {
            1..=REPEAT_MAX => Some([0x70, slot, rep, MACRO_MODE_COUNT]),
            WHILE_HELD => Some([0x70, slot, 1, MACRO_MODE_HOLD]),
            UNTIL_SAME_KEY => Some([0x70, slot, 1, MACRO_MODE_TOGGLE]),
            UNTIL_ANY_KEY => Some([0x70, slot, 1, MACRO_MODE_ANY]),
            _ => None,
        },
        _ => None,
    };
    known.unwrap_or([RAW_BUTTON, r[0], r[1], r[2]])
}

/// The six buttons from the records at `KEYS_ADDR` and the shortcut blocks (leave empty what was not read).
pub fn decode_buttons(keys: &[u8], shortcuts: &[Vec<u8>; KEY_COUNT]) -> [Button; KEY_COUNT] {
    std::array::from_fn(|i| keys.get(4 * i..4 * i + 4).map_or([RAW_BUTTON, 0x80, 0, 0], |r| decode_record(r, &shortcuts[i])))
}

/// Record bytes and, for keyboard and media keys, the shortcut block.
fn encode_button(b: &Button) -> Result<([u8; 4], Option<Vec<u8>>), String> {
    let mut block = None;
    let rec = match *b {
        [0, 0, 0, 0] => [0, 0, 0],
        [0x20, m, 0, 0] if [1, 2, 4, 8, 16].contains(&m) => [1, m, 0],
        [0x21, 0x55, 0, 0] => [2, 1, 0],
        [0xF0, 1, d @ 1..=2, 0] => [2, d + 1, 0],
        [0x21, 0x38, 1, 0] => [0x0B, 1, 0],
        [0x21, 0x38, 0xFF, 0] => [0x0B, 2, 0],
        [RAW_BUTTON, t, p1, p2] if offered(b) => [t, p1, p2],
        [0x30, lo, hi, 0] => {
            block = Some(media_block(lo as u16 | (hi as u16) << 8)?);
            SHORTCUT
        }
        [0x10, mods, usage, 0] => {
            block = Some(combo_block(mods, usage)?);
            SHORTCUT
        }
        [0x70, slot, count, mode] => {
            if slot as usize >= MACRO_SLOTS {
                return Err(format!("mouse ini hanya punya {MACRO_SLOTS} slot macro"));
            }
            match (mode, count) {
                (MACRO_MODE_COUNT, 1..=REPEAT_MAX) => [6, slot, count],
                (MACRO_MODE_HOLD, 1) => [6, slot, WHILE_HELD],
                (MACRO_MODE_TOGGLE, 1) => [6, slot, UNTIL_SAME_KEY],
                (MACRO_MODE_ANY, 1) => [6, slot, UNTIL_ANY_KEY],
                _ => return Err(format!("pengulangan macro harus 1..{REPEAT_MAX} kali")),
            }
        }
        _ => return Err("aksi tombol tidak dikenal".into()),
    };
    Ok(([rec[0], rec[1], rec[2], check(&rec)], block))
}

/// Writes for the buttons of `new` that differ from what the mouse holds: records first, then shortcut blocks, the
/// Hub's order. Err (nothing to write) when a changed button is the left one or has no proven encoding.
/// Write the macro a button plays (`macro_writes`) before the button.
pub fn button_writes(keys: &[u8], shortcuts: &[Vec<u8>; KEY_COUNT], new: &[Button; KEY_COUNT]) -> Result<Vec<Write>, String> {
    if keys.len() < KEYS_LEN {
        return Err("data tombol belum terbaca".into());
    }
    let cur = decode_buttons(keys, shortcuts);
    let mut records = Vec::new();
    let mut blocks = Vec::new();
    for i in (0..KEY_COUNT).filter(|&i| new[i] != cur[i]) {
        if i == 0 {
            return Err("tombol kiri tidak boleh diubah".into());
        }
        let (rec, block) = encode_button(&new[i]).map_err(|e| format!("tombol {}: {e}", i + 1))?;
        records.extend(changed(KEYS_ADDR + 4 * i, &keys[4 * i..4 * i + 4], &rec));
        if let Some(b) = block {
            blocks.extend(changed(shortcut_addr(i), &shortcuts[i], &b));
        }
    }
    records.extend(blocks);
    Ok(records)
}

// ---------- macros ----------

#[derive(Debug, PartialEq)]
pub enum MacroBlock {
    /// Never written (erased flash).
    Empty,
    Known { name: String, events: Vec<MacroEvent> },
    /// A bad check byte, or events the app cannot show or write (then it must not be overwritten unasked).
    Unknown,
}

/// The macro block bytes (5n + 33, at most 383). Delays may be anything a `MacroEvent` holds (0..65535 ms).
pub fn encode_macro(name: &str, events: &[MacroEvent]) -> Result<Vec<u8>, String> {
    if !(2..=MACRO_MAX_EVENTS).contains(&events.len()) {
        return Err(format!("macro harus 2..{MACRO_MAX_EVENTS} event, ini {}", events.len()));
    }
    if !events.iter().any(|e| e.down) {
        return Err("macro tidak punya tombol yang ditekan".into());
    }
    let name = name.trim();
    let name = if name.is_empty() { "macro" } else { name };
    let mut b = vec![0];
    b.extend(name.chars().take(NAME_MAX).map(|c| if (' '..='~').contains(&c) { c as u8 } else { b'?' }));
    b[0] = b.len() as u8 - 1;
    b.resize(MACRO_COUNT, 0xFF);
    b.push(events.len() as u8);
    for e in events {
        let (kind, v) = match (e.kind, e.code) {
            (MacroKind::Key, c @ 4..=223) => (KEY, c),
            (MacroKind::Key, c @ 224..=231) => (MODIFIER, 1 << (c - 224)),
            (MacroKind::Mouse, c @ (1 | 2 | 4 | 8 | 16)) => (MOUSE, c),
            _ => return Err(format!("event macro {} tidak dikenal", e.code)),
        };
        b.extend([if e.down { DOWN } else { UP } | kind, v, 0, (e.delay >> 8) as u8, e.delay as u8]);
    }
    b.push(check(&b[MACRO_COUNT..]));
    Ok(b)
}

/// Length of the block, from its first 32 bytes; 0 when there is no macro.
pub fn macro_read_len(head: &[u8]) -> usize {
    match (head.first(), head.get(MACRO_COUNT)) {
        (Some(1..=30), Some(&n @ 2..=70)) => MACRO_HEAD + 5 * n as usize + 1,
        _ => 0,
    }
}

/// `block`: at least `macro_read_len` bytes (or the 32-byte head when that is 0).
pub fn decode_macro(block: &[u8]) -> MacroBlock {
    if block.len() >= 4 && block[..4] == [0xFF; 4] {
        return MacroBlock::Empty;
    }
    let len = macro_read_len(block);
    if len == 0 || block.len() < len {
        return MacroBlock::Unknown;
    }
    let name: String =
        block[1..1 + block[0] as usize].iter().map(|&c| if (b' '..=b'~').contains(&c) { c as char } else { '?' }).collect();
    let events: Option<Vec<MacroEvent>> = block[MACRO_HEAD..len - 1]
        .chunks_exact(5)
        .map(|e| {
            let (kind, code) = match e[0] & 0x3F {
                MODIFIER if e[1].is_power_of_two() => (MacroKind::Key, 224 + e[1].trailing_zeros() as u8),
                KEY => (MacroKind::Key, e[1]),
                MOUSE => (MacroKind::Mouse, e[1]),
                _ => return None,
            };
            Some(MacroEvent { kind, code, down: e[0] & DOWN != 0, delay: u16::from_be_bytes([e[3], e[4]]) })
        })
        .collect();
    match events {
        Some(events) if encode_macro(&name, &events).is_ok_and(|b| b[MACRO_COUNT..] == block[MACRO_COUNT..len]) => {
            MacroBlock::Known { name, events }
        }
        _ => MacroBlock::Unknown,
    }
}

/// Writes that put this macro in `slot`; `old` is what was read there (may be short: then everything is written).
pub fn macro_writes(slot: usize, old: &[u8], name: &str, events: &[MacroEvent]) -> Result<Vec<Write>, String> {
    if slot >= MACRO_SLOTS {
        return Err(format!("mouse ini hanya punya {MACRO_SLOTS} slot macro"));
    }
    Ok(changed(macro_addr(slot), old, &encode_macro(name, events)?))
}

// ---------- whitelist ----------

/// For the driver's whitelist: a write this codec can produce. Records are checked completely; of shortcut and macro
/// blocks only the place is (a chunk cannot be checked by itself). Never the left button.
pub fn write_allowed(addr: usize, data: &[u8]) -> bool {
    let end = addr + data.len();
    if data.is_empty() || data.len() > CHUNK || addr >> 8 != (end - 1) >> 8 {
        return false;
    }
    let keys = KEYS_ADDR + 4..KEYS_ADDR + KEYS_LEN;
    if keys.contains(&addr) {
        return addr % 4 == 0
            && data.len() == 4
            && data[3] == check(&data[..3])
            && (data[..3] == SHORTCUT || encode_button(&decode_record(data, &[])).is_ok());
    }
    if (shortcut_addr(1)..shortcut_addr(KEY_COUNT)).contains(&addr) {
        let at = addr % 0x20;
        return at % CHUNK == 0 && at + data.len() <= SHORTCUT_LEN;
    }
    if (macro_addr(0)..macro_addr(MACRO_SLOTS)).contains(&addr) {
        return (addr - macro_addr(0)) / MACRO_LEN == (end - 1 - macro_addr(0)) / MACRO_LEN;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected bytes come from a line-by-line port of the Hub's functions (gE, zE, NE, AE, QE, $E), not from this code.

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }
    const NONE: [Vec<u8>; 6] = [const { Vec::new() }; 6];
    /// Factory records (Hub `hE`), the same order as protocol::DEFAULT_BUTTONS.
    const FACTORY: &str = "01 01 00 53 01 02 00 52 01 04 00 50 01 08 00 4C 01 10 00 44 02 01 00 52";

    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Key, code, down, delay }
    }
    fn mouse(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Mouse, code, down, delay }
    }
    /// What the mouse holds after `w`.
    fn apply(keys: &mut [u8], sc: &mut [Vec<u8>; 6], w: &[Write]) {
        for (a, d) in w {
            assert!(write_allowed(*a, d), "{a:X}");
            if *a < 0x100 {
                keys[a - KEYS_ADDR..a - KEYS_ADDR + d.len()].copy_from_slice(d);
            } else {
                let b = &mut sc[(a - 0x100) / 0x20];
                b.resize(SHORTCUT_LEN, 0xFF);
                b[a % 0x20..a % 0x20 + d.len()].copy_from_slice(d);
            }
        }
    }

    #[test]
    fn factory_buttons() {
        let b = decode_buttons(&hex(FACTORY), &NONE);
        assert_eq!(b[..], crate::protocol::DEFAULT_BUTTONS[..6]);
        assert!(button_writes(&hex(FACTORY), &NONE, &b).unwrap().is_empty());
        assert!(needs_shortcut(&hex(FACTORY)).is_empty());
    }

    #[test]
    fn records_match_hub() {
        for (b, rec) in [
            ([0x20, 0x02, 0, 0], "01 02 00 52"),
            ([0x20, 0x08, 0, 0], "01 08 00 4C"),
            ([0x20, 0x10, 0, 0], "01 10 00 44"),
            ([0x21, 0x55, 0, 0], "02 01 00 52"),
            ([0xF0, 1, 1, 0], "02 02 00 51"),
            ([0xF0, 1, 2, 0], "02 03 00 50"),
            ([0, 0, 0, 0], "00 00 00 55"),
            ([0x70, 0, 1, 0], "06 00 01 4E"),
            ([0x70, 7, 250, 0], "06 07 FA 4E"),
            ([0x70, 3, 1, 2], "06 03 FE 4E"),
            ([0x70, 2, 1, 3], "06 02 FD 50"),
            ([0x70, 5, 1, 4], "06 05 FF 4B"),
            ([0x21, 0x38, 1, 0], "0B 01 00 49"),
            ([0x21, 0x38, 0xFF, 0], "0B 02 00 48"),
            ([0xC0, 3, 1, 0], "03 01 00 51"),
            ([0xC0, 3, 2, 0], "03 02 00 50"),
            ([0xC0, 4, 20, 0], "04 14 00 3D"),
            ([0xC0, 4, 50, 3], "04 32 03 1C"),
            ([0xC0, 7, 0, 0], "07 00 00 4E"),
            ([0xC0, 8, 0, 0], "08 00 00 4D"),
            ([0xC0, 8, 1, 0], "08 01 00 4C"),
            ([0xC0, 9, 0, 0], "09 00 00 4C"),
        ] {
            assert_eq!(encode_button(&b).unwrap(), (hex(rec).try_into().unwrap(), None), "{b:02X?}");
            assert_eq!(decode_record(&hex(rec), &[]), b);
        }
    }

    #[test]
    fn shortcuts_match_hub() {
        for (b, block) in [
            ([0x30, 0xE9, 0, 0], "02 82 E9 00 42 E9 00 BD"),
            ([0x30, 0xE2, 0, 0], "02 82 E2 00 42 E2 00 CB"),
            ([0x30, 0xCD, 0, 0], "02 82 CD 00 42 CD 00 F5"),
            ([0x30, 0x83, 1, 0], "02 82 83 01 42 83 01 87"),
            ([0x10, 1, 4, 0], "04 80 01 00 81 04 00 41 04 00 40 01 00 C5"), // also the exe's own Ctrl+A
            ([0x10, 0, 4, 0], "02 81 04 00 41 04 00 89"),
            ([0x10, 3, 0x29, 0], "06 80 01 00 80 02 00 81 29 00 41 29 00 40 02 00 40 01 00 B5"),
            ([0x10, 8, 7, 0], "04 80 08 00 81 07 00 41 07 00 40 08 00 B1"),
            ([0x10, 0, 224, 0], "02 80 01 00 40 01 00 91"),
            ([0x10, 0, 231, 0], "02 80 80 00 40 80 00 93"),
            ([0x10, 1, 225, 0], "04 80 01 00 80 02 00 40 02 00 40 01 00 CB"),
        ] {
            assert_eq!(encode_button(&b).unwrap(), (hex("05 00 00 50").try_into().unwrap(), Some(hex(block))), "{b:02X?}");
            let mut read = hex(block);
            read.resize(SHORTCUT_LEN, 0xFF);
            assert_eq!(decode_shortcut(&read), Some(b));
        }
        assert!(encode_button(&[0x10, 7, 4, 0]).is_err(), "4 keys");
        for bad in [[0x10, 0, 0, 0], [0x10, 0, 3, 0], [0x10, 0, 232, 0], [0x10, 0x10, 4, 0], [0x30, 1, 0, 0]] {
            assert!(encode_button(&bad).is_err(), "{bad:02X?}");
        }
    }

    #[test]
    fn every_action_round_trips() {
        assert_eq!(ACTIONS.len(), 40);
        let mut all: Vec<Button> = ACTIONS.iter().map(|a| a.code).collect();
        all.extend((0..=0x0F).flat_map(|m: u8| (4..224).map(move |k| [0x10, m, k, 0])).filter(|b| b[1].count_ones() < 3));
        all.extend((0..8).flat_map(|s| (1..=250).map(move |n| [0x70, s, n, 0])));
        all.extend((0..8).flat_map(|s| [2, 3, 4].map(|mode| [0x70, s, 1, mode])));
        for b in all {
            let (mut keys, mut sc) = (hex(FACTORY), NONE);
            let mut new = decode_buttons(&keys, &sc);
            new[4] = b;
            let w = button_writes(&keys, &sc, &new).unwrap();
            apply(&mut keys, &mut sc, &w);
            assert_eq!(decode_buttons(&keys, &sc), new);
            assert!(button_writes(&keys, &sc, &new).unwrap().is_empty());
        }
    }

    #[test]
    fn only_changes_are_written() {
        let (mut keys, mut sc) = (hex(FACTORY), NONE);
        let mut new = decode_buttons(&keys, &sc);
        new[3] = [0x10, 1, 6, 0]; // back = Ctrl+C
        new[5] = [0x30, 0xE9, 0, 0]; // DPI = volume up
        let w = button_writes(&keys, &sc, &new).unwrap();
        assert_eq!(w.iter().map(|(a, d)| (*a, d.len())).collect::<Vec<_>>(), [(108, 4), (116, 4), (0x160, 10), (0x16A, 4), (0x1A0, 8)]);
        apply(&mut keys, &mut sc, &w);
        assert_eq!(needs_shortcut(&keys), [3, 5]);
        // another letter: the record stays, only the chunks that differ go out
        new[3] = [0x10, 1, 0x19, 0];
        let w = button_writes(&keys, &sc, &new).unwrap();
        assert_eq!(w.iter().map(|(a, _)| *a).collect::<Vec<_>>(), [0x160, 0x16A]);
        // a shortcut block that was not read is written whole
        let w = button_writes(&hex(FACTORY), &NONE, &{
            let mut n = decode_buttons(&hex(FACTORY), &NONE);
            n[1] = [0x30, 0xCD, 0, 0];
            n
        })
        .unwrap();
        assert_eq!(w, [(100, hex("05 00 00 50")), (0x120, hex("02 82 CD 00 42 CD 00 F5"))]);
    }

    #[test]
    fn unknown_records_are_kept() {
        // DPI lock, light strip, fire key with other values, macro slot 8, bad check bytes, shortcut that was not read
        for (rec, shown) in [
            ("0A 07 00 44", [0xC0, 0x0A, 7, 0]),
            ("08 03 00 4A", [0xC0, 8, 3, 0]),
            ("04 33 02 1C", [0xC0, 4, 0x33, 2]),
            ("06 08 01 46", [0xC0, 6, 8, 1]),
            ("01 02 00 00", [0xC0, 0x81, 2, 0]),
            ("09 00 00 00", [0xC0, 0x89, 0, 0]),
            ("05 00 00 50", [0xC0, 5, 0, 0]),
        ] {
            let mut keys = hex(FACTORY);
            keys[8..12].copy_from_slice(&hex(rec));
            let mut new = decode_buttons(&keys, &NONE);
            assert_eq!(new[2], shown);
            assert!(button_writes(&keys, &NONE, &new).unwrap().is_empty());
            // another button can still be changed, and the unknown one is left alone
            new[1] = [0, 0, 0, 0];
            assert_eq!(button_writes(&keys, &NONE, &new).unwrap(), [(100, hex("00 00 00 55"))]);
            // it cannot be put on another button
            new[3] = shown;
            assert!(button_writes(&keys, &NONE, &new).is_err());
        }
        // the official exe's faulty "F" combo (press 09, release 29), a bad check byte, a press without release
        for b in ["04 80 01 00 81 09 00 41 29 00 40 01 00 96", "02 81 04 00 41 04 00 88", "02 81 04 00 81 04 00 49", "00 FF", "", "02 81"] {
            assert_eq!(decode_shortcut(&hex(b)), None, "{b}");
        }
    }

    #[test]
    fn refused_buttons() {
        let keys = hex(FACTORY);
        let with = |i: usize, b: Button| {
            let mut n = decode_buttons(&keys, &NONE);
            n[i] = b;
            button_writes(&keys, &NONE, &n)
        };
        assert!(with(0, [0x20, 2, 0, 0]).is_err(), "left is locked");
        for b in [[0x70, 8, 1, 0], [0x70, 9, 1, 3], [0x70, 0, 0, 0], [0x70, 0, 251, 0], [0x70, 0, 2, 2], [0x70, 0, 1, 1], [0x70, 0, 2, 4], [0x21, 0x38, 2, 0], [0xC0, 0x0A, 7, 0]] {
            assert!(with(1, b).is_err(), "{b:02X?}");
        }
        assert!(button_writes(&keys[..20], &NONE, &decode_buttons(&keys, &NONE)).is_err());
    }

    #[test]
    fn macros_match_hub() {
        let copy = [key(224, true, 10), key(6, true, 20), key(6, false, 10), key(224, false, 0)];
        let image = hex(
            "04 43 6F 70 79 FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF FF 04 \
             80 01 00 00 0A 81 06 00 00 14 41 06 00 00 0A 40 01 00 00 00 99",
        );
        assert_eq!(encode_macro("Copy", &copy).unwrap(), image);
        assert_eq!(macro_read_len(&image[..32]), 53);
        assert_eq!(decode_macro(&image), MacroBlock::Known { name: "Copy".into(), events: copy.to_vec() });
        let w = macro_writes(0, &[], "Copy", &copy).unwrap();
        assert_eq!(w.iter().map(|(a, d)| (*a, d.len())).collect::<Vec<_>>(), [(0x300, 10), (0x30A, 10), (0x314, 10), (0x31E, 10), (0x328, 10), (0x332, 3)]);
        assert!(macro_writes(0, &image, "Copy", &copy).unwrap().is_empty());
        let click = encode_macro("Klik", &[mouse(1, true, 255), mouse(1, false, 255)]).unwrap();
        assert_eq!(click[31..], hex("02 84 01 00 00 FF 44 01 00 00 FF 8B"));
        // names: trimmed, 30 characters, other letters become '?', empty becomes "macro"
        let tap = [key(4, true, 0), key(4, false, 0)];
        assert_eq!(encode_macro("  Café ", &tap).unwrap()[..8], hex("04 43 61 66 3F FF FF FF"));
        assert_eq!(encode_macro(" ", &tap).unwrap()[..6], *b"\x05macro");
    }

    #[test]
    fn macro_limits() {
        // 70 events in the last slot: 383 bytes, FNV-1a of the Hub's image
        let ev: Vec<MacroEvent> = (0..70u8).map(|i| key(4 + i / 2, i % 2 == 0, i as u16 + 1)).collect();
        let name = "n".repeat(40);
        let b = encode_macro(&name, &ev).unwrap();
        let fnv = b.iter().fold(0x811C_9DC5u32, |h, &x| (h ^ x as u32).wrapping_mul(0x0100_0193));
        assert_eq!((b.len(), fnv), (383, 0x3247_8340));
        assert_eq!(decode_macro(&b), MacroBlock::Known { name: "n".repeat(30), events: ev.clone() });
        let w = macro_writes(7, &[], &name, &ev).unwrap();
        let short: Vec<_> = w.iter().filter(|(_, d)| d.len() != 10).map(|(a, d)| (*a, d.len())).collect();
        assert_eq!((w.len(), short), (39, vec![(0xDF8, 8), (0xEFA, 5)]), "cut at the page, as the Hub does");
        assert!(w.iter().all(|(a, d)| write_allowed(*a, d)));
        assert_eq!(w.concat_data(), b);

        assert!(macro_writes(8, &[], "x", &ev).is_err());
        assert!(encode_macro("x", &[ev.clone(), vec![key(4, true, 0)]].concat()).is_err(), "71 events");
        assert!(encode_macro("x", &ev[..1]).is_err());
        assert!(encode_macro("x", &[key(4, false, 0), key(5, false, 0)]).is_err(), "nothing pressed");
        for bad in [key(3, true, 0), key(232, true, 0), mouse(3, true, 0), mouse(32, true, 0)] {
            assert!(encode_macro("x", &[bad, bad]).is_err());
        }
        // the longest delay the flash format holds (65535 ms)
        let slow = vec![mouse(16, true, 65535), mouse(16, false, 256)];
        let max = encode_macro("Max", &slow).unwrap();
        assert_eq!(max[31..], hex("02 84 10 00 FF FF 44 10 00 01 00 6C"));
        assert_eq!(decode_macro(&max), MacroBlock::Known { name: "Max".into(), events: slow });
    }

    #[test]
    fn unknown_macros() {
        assert_eq!(decode_macro(&[0xFF; 32]), MacroBlock::Empty);
        assert_eq!(macro_read_len(&[0xFF; 32]), 0);
        let good = encode_macro("a", &[key(4, true, 1), key(4, false, 1)]).unwrap();
        let mut bad = good.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(decode_macro(&bad), MacroBlock::Unknown, "check byte");
        assert_eq!(decode_macro(&good[..good.len() - 1]), MacroBlock::Unknown, "cut off");
        assert_eq!(decode_macro(&[]), MacroBlock::Unknown);
        assert_eq!(decode_macro(&[0; 32]), MacroBlock::Unknown);
        // a media event (kind 2) and a two-modifier mask are not ours
        for (kind, v) in [(MEDIA, 0xE9), (MODIFIER, 3), (KEY, 2)] {
            let mut b = good.clone();
            (b[32], b[33], b[37], b[38]) = (DOWN | kind, v, UP | kind, v);
            *b.last_mut().unwrap() = check(&b[31..42]);
            assert_eq!(decode_macro(&b), MacroBlock::Unknown, "{kind} {v:02X}");
        }
    }

    #[test]
    fn whitelist() {
        for rec in ["05 00 00 50", "02 01 00 52", "09 00 00 4C", "06 07 FF 49"] {
            assert!(write_allowed(100, &hex(rec)) && write_allowed(116, &hex(rec)), "{rec}");
        }
        for (a, d) in [
            (96, "01 02 00 52"),              // left
            (101, "01 02 00 52"),             // not a record start
            (100, "01 02 00 53"),             // check byte
            (100, "0A 07 00 44"),             // DPI lock
            (100, "08 03 00 4A"),             // light strip
            (100, "06 08 01 46"),             // macro slot 9
            (100, "01 02"),                   // half a record
            (120, "01 02 00 52"),             // key 7
            (0, "01 54"),                     // settings are the driver's own
            (0x100, "02 81 04"),              // left
            (0x1C0, "02 81 04"),              // key 7
            (0x13A, "00 00 00"),              // after the block
            (0x2FF, "00"),
            (0xF00, "00"),                    // slot 9
            (0x3FC, "00 00 00 00 00"),        // across a page
            (0x47E, "00 00 00 00"),           // into the next slot
            (0x300, "00 00 00 00 00 00 00 00 00 00 00"),
            (0x300, ""),
        ] {
            assert!(!write_allowed(a, &hex(d)), "{a:X} {d}");
        }
    }

    trait ConcatData {
        fn concat_data(&self) -> Vec<u8>;
    }
    impl ConcatData for Vec<Write> {
        fn concat_data(&self) -> Vec<u8> {
            self.iter().flat_map(|(_, d)| d.clone()).collect()
        }
    }

    /// The window leaves the limit to the mouse: more than three keys is refused here.
    #[test]
    fn four_key_combo_is_refused() {
        assert!(combo_block(0b0011, 4).is_ok() && combo_block(0b0111, 0xE2).is_ok());
        for (mods, key) in [(0b0111, 4), (0b1111, 4), (0b0111, 0xE3), (0b1111, 0xE4)] {
            assert_eq!(combo_block(mods, key).unwrap_err(), "kombinasi tombol maksimal 3 tombol");
        }
    }
}
