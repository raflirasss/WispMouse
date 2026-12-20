//! Inno X1 buttons, shortcuts, macros and DPI light: pure codec, no device I/O.
//!
//! Proven from the official app (`OemDrv.exe`, read statically; addresses in docs/inno-protocol.md). The flash map is
//! the one of the Compx mice (`compx_keys`), but this app writes several things its own way, and only its way is used:
//! - button record, `0x60 + 4*key`: `[type, p1, p2, ck]`
//! - shortcut block, `0x100 + 0x20*key`: `[n, n * [80|40 + kind, lo, hi], ck]`; on release the modifiers go first
//! - macro block, `0x300 + 0x180*key`: `[name bytes, UTF-16LE name[30], n, n * [80|40 + kind, lo, hi, delay hi, delay lo], ck]`.
//!   The app keeps the macro of a button in the block with the button's own number, so a button takes no other slot here.
//! - DPI colour, `0x2C + 4*stage`: `[r, g, b, ck]`; DPI light, `0x4C`: effect, brightness and speed pairs in one write
//!
//! Every check byte is `0x55 - sum`. Blocks are written before the record that uses them, in 10-byte pieces.

pub use super::compx_keys::Write;
use super::{ButtonAction, RAW_BUTTON};
use crate::protocol::{Button, Light, MacroEvent, MacroKind, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

pub const KEYS_ADDR: usize = 0x60;
/// Left, right, middle, back, forward, DPI (Cfg.ini `KM=12` = 6 keys, `K1_1`..`K6_1`). Left is locked.
pub const KEY_COUNT: usize = 6;
pub const KEYS_LEN: usize = 4 * KEY_COUNT;
/// Bytes of a shortcut block the app reads (2 x 10), enough for the 6 events used here.
pub const SHORTCUT_LEN: usize = 20;
pub const MACRO_LEN: usize = 0x180;
/// `cmp edx,46h` in StMacro_To_HdMacro.
pub const MACRO_MAX_EVENTS: usize = 70;
/// Play mode of a macro button next to `protocol::MACRO_MODE_*`: until any button is pressed.
pub const MACRO_MODE_ANY: u8 = 4;
/// Bytes of a macro block up to its first event.
pub const MACRO_HEAD: usize = 32;

const CHUNK: usize = 10;
const MACRO_COUNT: usize = 31;
const SHORTCUT: [u8; 3] = [5, 0, 0];
const DOWN: u8 = 0x80;
const UP: u8 = 0x40;
const MODIFIER: u8 = 0;
const KEY: u8 = 1;
const MEDIA: u8 = 2;
const MOUSE: u8 = 4;
const WHILE_HELD: u8 = 0xFE;
const UNTIL_ANY_KEY: u8 = 0xFF;
/// Highest repeat count: below the two values above (and 0xFD, which this app does not write).
pub const REPEAT_MAX: u8 = 250;

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The app's key menu for this mouse (0x415500), except key combinations and macros, which are chosen elsewhere. It has
/// no scroll, double click or light switch entries. The fire key is a dialog there (speed 3..255, 0..3 times): its
/// default and a few round values. The DPI lock is the menu's own list.
pub static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    // stored as DPI / 50 - 1
    action("DPI", "Kunci DPI 100", [RAW_BUTTON, 0x0A, 1, 0]),
    action("DPI", "Kunci DPI 200", [RAW_BUTTON, 0x0A, 3, 0]),
    action("DPI", "Kunci DPI 300", [RAW_BUTTON, 0x0A, 5, 0]),
    action("DPI", "Kunci DPI 400", [RAW_BUTTON, 0x0A, 7, 0]),
    action("DPI", "Kunci DPI 500", [RAW_BUTTON, 0x0A, 9, 0]),
    action("DPI", "Kunci DPI 600", [RAW_BUTTON, 0x0A, 11, 0]),
    action("DPI", "Kunci DPI 700", [RAW_BUTTON, 0x0A, 13, 0]),
    action("DPI", "Kunci DPI 800", [RAW_BUTTON, 0x0A, 15, 0]),
    action("DPI", "Kunci DPI 900", [RAW_BUTTON, 0x0A, 17, 0]),
    action("DPI", "Kunci DPI 1000", [RAW_BUTTON, 0x0A, 19, 0]),
    action("DPI", "Kunci DPI 1100", [RAW_BUTTON, 0x0A, 21, 0]),
    // speed, times (0 = while held)
    action("Fire key", "Fire key (ditahan, kecepatan 20)", [RAW_BUTTON, 4, 20, 0]),
    action("Fire key", "Fire key (ditahan, kecepatan 50)", [RAW_BUTTON, 4, 50, 0]),
    action("Fire key", "Fire key (ditahan, kecepatan 100)", [RAW_BUTTON, 4, 100, 0]),
    action("Fire key", "Fire key (2×, kecepatan 50)", [RAW_BUTTON, 4, 50, 2]),
    action("Fire key", "Fire key (3×, kecepatan 10)", [RAW_BUTTON, 4, 10, 3]),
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
];

fn offered(code: &Button) -> bool {
    ACTIONS.iter().any(|a| a.code == *code)
}

/// The keyboard usages of the app's key table (0x5B3F88), modifiers (224..231) apart.
fn key_usage(u: u8) -> bool {
    matches!(u, 4..=49 | 51..=99 | 101)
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

/// `new` in the app's 10-byte pieces (counted from `addr`), without those `old` (may be short) already holds.
fn pieces(addr: usize, old: &[u8], new: &[u8]) -> Vec<Write> {
    new.chunks(CHUNK)
        .enumerate()
        .filter(|(i, c)| old.get(i * CHUNK..i * CHUNK + c.len()) != Some(*c))
        .map(|(i, c)| (addr + i * CHUNK, c.to_vec()))
        .collect()
}

// ---------- shortcuts ----------

fn block(events: &[(u8, u8, u16)]) -> Vec<u8> {
    let mut b = vec![events.len() as u8];
    for &(dir, kind, v) in events {
        b.extend([dir | kind, v as u8, (v >> 8) as u8]);
    }
    b.push(check(&b));
    b
}

/// 0x410E20: modifiers down (lowest bit first), key down, modifiers up in the same order, key up.
fn combo_block(mods: u8, usage: u8) -> Result<Vec<u8>, String> {
    let (mask, key) = match usage {
        224..=227 => (mods | 1 << (usage - 224), None),
        228..=231 => return Err("modifier kanan tidak didukung mouse ini, pakai yang kiri".into()),
        u if key_usage(u) => (mods, Some(u as u16)),
        _ => return Err("tombol keyboard tidak dikenal".into()),
    };
    if mask > 0x0F {
        return Err("tombol keyboard tidak dikenal".into());
    }
    let held: Vec<u16> = (0..4).map(|i| 1u16 << i).filter(|m| mask as u16 & m != 0).collect();
    if held.len() + key.iter().len() > 3 {
        return Err("kombinasi tombol maksimal 3 tombol".into());
    }
    let mut ev = Vec::new();
    for dir in [DOWN, UP] {
        ev.extend(held.iter().map(|&m| (dir, MODIFIER, m)));
        ev.extend(key.map(|k| (dir, KEY, k)));
    }
    Ok(block(&ev))
}

fn media_block(usage: u16) -> Result<Vec<u8>, String> {
    if !offered(&[0x30, usage as u8, (usage >> 8) as u8, 0]) {
        return Err("tombol media tidak dikenal".into());
    }
    Ok(block(&[(DOWN, MEDIA, usage), (UP, MEDIA, usage)]))
}

/// The app's code for a shortcut block, or None when it is not one this codec writes itself.
fn decode_shortcut(b: &[u8]) -> Option<Button> {
    let n = *b.first()? as usize;
    if !(2..=6).contains(&n) {
        return None;
    }
    let b = b.get(..3 * n + 2)?;
    let pressed: Vec<(u8, u16)> =
        b[1..].chunks_exact(3).take(n / 2).map(|e| (e[0] & 0x0F, u16::from_le_bytes([e[1], e[2]]))).collect();
    let (button, again) = if let [(MEDIA, usage)] = pressed[..] {
        ([0x30, usage as u8, (usage >> 8) as u8, 0], media_block(usage))
    } else {
        let (mut mask, mut key) = (0u8, 0u8);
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

fn decode_record(key: usize, r: &[u8], shortcut: &[u8]) -> Button {
    if r[3] != check(&r[..3]) {
        // with the top bit set a damaged record never looks like an action that can be chosen
        return [RAW_BUTTON, r[0] | 0x80, r[1], r[2]];
    }
    let known = match [r[0], r[1], r[2]] {
        [0, 0, 0] => Some([0, 0, 0, 0]),
        [1, m, 0] if [1, 2, 4, 8, 16].contains(&m) => Some([0x20, m, 0, 0]),
        [2, 1, 0] => Some([0x21, 0x55, 0, 0]),
        [2, d @ 2..=3, 0] => Some([0xF0, 1, d - 1, 0]),
        SHORTCUT => decode_shortcut(shortcut),
        [6, slot, rep] if slot as usize == key => match rep {
            1..=REPEAT_MAX => Some([0x70, slot, rep, MACRO_MODE_COUNT]),
            WHILE_HELD => Some([0x70, slot, 1, MACRO_MODE_HOLD]),
            UNTIL_ANY_KEY => Some([0x70, slot, 1, MACRO_MODE_ANY]),
            _ => None,
        },
        _ => None,
    };
    known.unwrap_or([RAW_BUTTON, r[0], r[1], r[2]])
}

/// The six buttons from the records at `KEYS_ADDR` and the shortcut blocks (leave empty what was not read).
pub fn decode_buttons(keys: &[u8], shortcuts: &[Vec<u8>; KEY_COUNT]) -> [Button; KEY_COUNT] {
    std::array::from_fn(|i| keys.get(4 * i..4 * i + 4).map_or([RAW_BUTTON, 0x80, 0, 0], |r| decode_record(i, r, &shortcuts[i])))
}

/// Record bytes and, for keyboard and media keys, the shortcut block (0x410B80).
fn encode_button(key: usize, b: &Button) -> Result<([u8; 4], Option<Vec<u8>>), String> {
    let mut shortcut = None;
    let rec = match *b {
        [0, 0, 0, 0] => [0, 0, 0],
        [0x20, m, 0, 0] if [1, 2, 4, 8, 16].contains(&m) => [1, m, 0],
        [0x21, 0x55, 0, 0] => [2, 1, 0],
        [0xF0, 1, d @ 1..=2, 0] => [2, d + 1, 0],
        [RAW_BUTTON, t, p1, p2] if offered(b) => [t, p1, p2],
        [0x30, lo, hi, 0] => {
            shortcut = Some(media_block(u16::from_le_bytes([lo, hi]))?);
            SHORTCUT
        }
        [0x10, mods, usage, 0] => {
            shortcut = Some(combo_block(mods, usage)?);
            SHORTCUT
        }
        [0x70, slot, count, mode] => {
            if slot as usize != key {
                return Err(format!("di Inno X1 macro untuk tombol ini harus disimpan di slot {}", key + 1));
            }
            match (mode, count) {
                (MACRO_MODE_COUNT, 1..=REPEAT_MAX) => [6, slot, count],
                (MACRO_MODE_HOLD, 1) => [6, slot, WHILE_HELD],
                (MACRO_MODE_ANY, 1) => [6, slot, UNTIL_ANY_KEY],
                _ => return Err("pengulangan macro tidak didukung mouse ini".into()),
            }
        }
        _ => return Err("aksi tombol tidak didukung Inno X1".into()),
    };
    Ok(([rec[0], rec[1], rec[2], check(&rec)], shortcut))
}

/// Writes for the buttons of `new` that differ from what the mouse holds: the shortcut blocks, then the records (the
/// app's order). Err (nothing to write) when a changed button is the left one or has no proven encoding.
pub fn button_writes(keys: &[u8], shortcuts: &[Vec<u8>; KEY_COUNT], new: &[Button; KEY_COUNT]) -> Result<Vec<Write>, String> {
    if keys.len() < KEYS_LEN {
        return Err("data tombol belum terbaca".into());
    }
    let cur = decode_buttons(keys, shortcuts);
    let (mut records, mut out) = (Vec::new(), Vec::new());
    for i in (0..KEY_COUNT).filter(|&i| new[i] != cur[i]) {
        if i == 0 {
            return Err("tombol kiri tidak boleh diubah".into());
        }
        let (rec, shortcut) = encode_button(i, &new[i]).map_err(|e| format!("tombol {}: {e}", i + 1))?;
        if let Some(b) = shortcut {
            out.extend(pieces(shortcut_addr(i), &shortcuts[i], &b));
        }
        records.extend(pieces(KEYS_ADDR + 4 * i, &keys[4 * i..4 * i + 4], &rec));
    }
    out.extend(records);
    Ok(out)
}

// ---------- macros ----------

#[derive(Debug, PartialEq)]
pub enum MacroBlock {
    /// Never written: the app takes a name that starts with 00 00 or FF FF as "no macro" (0x40FDB0).
    Empty,
    Known(Vec<MacroEvent>),
    /// A bad check byte, or events the app cannot show or write.
    Unknown,
}

/// The macro block (0x411350 and 0x4117ED): name length in bytes and the UTF-16LE name, at most 15 characters, the event
/// count at 31, the events, the check byte over the count and the events, then 3 zeros when they fit.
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
    for c in name.chars() {
        let mut u = [0u16; 2];
        let u = c.encode_utf16(&mut u);
        // whole characters only: a surrogate pair is never cut in half
        if b.len() + 2 * u.len() > MACRO_COUNT {
            break;
        }
        b.extend(u.iter().flat_map(|u| u.to_le_bytes()));
    }
    b[0] = b.len() as u8 - 1;
    b.resize(MACRO_COUNT, 0);
    b.push(events.len() as u8);
    for e in events {
        let (kind, v) = match (e.kind, e.code) {
            (MacroKind::Key, 231) => return Err("tombol Win kanan tidak didukung di macro mouse ini, pakai yang kiri".into()),
            (MacroKind::Key, c @ 224..=230) => (MODIFIER, 1 << (c - 224)),
            (MacroKind::Key, c) if key_usage(c) => (KEY, c),
            (MacroKind::Mouse, c @ (1 | 2 | 4 | 8 | 16)) => (MOUSE, c),
            _ => return Err(format!("event macro {} tidak dikenal", e.code)),
        };
        b.extend([if e.down { DOWN } else { UP } | kind, v, 0, (e.delay >> 8) as u8, e.delay as u8]);
    }
    b.push(check(&b[MACRO_COUNT..]));
    if b.len() <= 0x17D {
        b.extend([0; 3]);
    }
    Ok(b)
}

/// Length of the block up to its check byte, from its first 32 bytes; 0 when there is no macro.
pub fn macro_read_len(head: &[u8]) -> usize {
    match (head.first(), head.get(MACRO_COUNT)) {
        (Some(1..=30), Some(&n @ 1..=70)) => MACRO_HEAD + 5 * n as usize + 1,
        _ => 0,
    }
}

/// `b`: at least `macro_read_len` bytes (or the 32-byte head when that is 0).
pub fn decode_macro(b: &[u8]) -> MacroBlock {
    if matches!(b, [0, 0, ..] | [0xFF, 0xFF, ..]) {
        return MacroBlock::Empty;
    }
    let len = macro_read_len(b);
    if len == 0 || b.len() < len || b[len - 1] != check(&b[MACRO_COUNT..len - 1]) {
        return MacroBlock::Unknown;
    }
    let event = |e: &[u8]| {
        let (kind, code) = match e[0] & 0x3F {
            MODIFIER if e[1].is_power_of_two() => (MacroKind::Key, 224 + e[1].trailing_zeros() as u8),
            KEY => (MacroKind::Key, e[1]),
            MOUSE => (MacroKind::Mouse, e[1]),
            _ => return None,
        };
        Some(MacroEvent { kind, code, down: e[0] & DOWN != 0, delay: u16::from_be_bytes([e[3], e[4]]) })
    };
    let events: Option<Vec<MacroEvent>> = b[MACRO_HEAD..len - 1].chunks_exact(5).map(event).collect();
    events.map_or(MacroBlock::Unknown, MacroBlock::Known)
}

/// Writes that put this macro in `slot`; `old` is what was read there (may be short: then everything is written).
pub fn macro_writes(slot: usize, old: &[u8], name: &str, events: &[MacroEvent]) -> Result<Vec<Write>, String> {
    if !(1..KEY_COUNT).contains(&slot) {
        return Err(format!("di Inno X1 nomor slot macro = nomor tombol: pakai slot 2..{KEY_COUNT}"));
    }
    Ok(pieces(macro_addr(slot), old, &encode_macro(name, events)?))
}

// ---------- DPI light ----------

const A_COLOR: usize = 0x2C;
/// Effect, brightness and speed, each `[v, 0x55 - v]`: the app writes the three together (0x411CDC).
const A_EFFECT: usize = 0x4C;
/// DPI stages the window shows.
const STAGES: usize = 6;
/// Stored brightness of level 1..=10 (table 0x5DE5B8).
const BRIGHT: [u8; 10] = [0x10, 0x1E, 0x3C, 0x5A, 0x80, 0x96, 0xB4, 0xD2, 0xE6, 0xFF];
pub const SPEED_MAX: u8 = 5;

fn pair(img: &[u8], a: usize) -> Option<u8> {
    let p = img.get(a..a + 2)?;
    (p[1] == check(&p[..1])).then_some(p[0])
}

/// The DPI light in the settings image; what does not check out is None.
pub fn parse_light(img: &[u8]) -> Light {
    let color = |n: usize| {
        let r = img.get(A_COLOR + 4 * n..A_COLOR + 4 * n + 4)?;
        (r[3] == check(&r[..3])).then(|| format!("#{:02x}{:02x}{:02x}", r[0], r[1], r[2]))
    };
    Light {
        colors: (0..STAGES).map(color).collect(),
        effect: pair(img, A_EFFECT).filter(|e| *e <= 2),
        // a value outside the table: the app shows level 1, here the nearest level
        brightness: pair(img, A_EFFECT + 2).and_then(|v| (1..=10u8).min_by_key(|&l| BRIGHT[l as usize - 1].abs_diff(v))),
        speed: pair(img, A_EFFECT + 4).filter(|v| (1..=SPEED_MAX).contains(v)),
    }
}

fn rgb(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let n = u32::from_str_radix(h, 16).ok()?;
    Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
}

/// Writes for the parts of `new` that differ from `img`. Like the app: "off" writes only the effect, any other change of
/// effect, brightness or speed writes all three. While the light is off its brightness and speed stay as they are.
pub fn light_writes(img: &[u8], new: &Light) -> Result<Vec<Write>, String> {
    let cur = parse_light(img);
    let mut out = Vec::new();
    if new.colors.len() > STAGES {
        return Err(format!("warna lampu maksimal {STAGES} stage"));
    }
    for (n, c) in new.colors.iter().enumerate() {
        let Some(c) = c else { continue };
        let c = rgb(c).ok_or_else(|| format!("warna {c} tidak valid"))?;
        let a = A_COLOR + 4 * n;
        out.extend(pieces(a, img.get(a..a + 4).unwrap_or(&[]), &[c[0], c[1], c[2], check(&c)]));
    }
    let outside = |v: Option<u8>, lo: u8, hi: u8| v.is_some_and(|v| !(lo..=hi).contains(&v));
    if outside(new.effect, 0, 2) || outside(new.brightness, 1, 10) || outside(new.speed, 1, SPEED_MAX) {
        return Err("pengaturan lampu tidak valid".into());
    }
    let picked = |new: Option<u8>, cur: Option<u8>| new.is_some() && new != cur;
    let effect = new.effect.or(cur.effect);
    if effect == Some(0) {
        if cur.effect != effect {
            out.push((A_EFFECT, vec![0, 0x55]));
        }
        return Ok(out);
    }
    if picked(new.effect, cur.effect) || picked(new.brightness, cur.brightness) || picked(new.speed, cur.speed) {
        let effect = effect.ok_or("efek lampu di mouse tidak terbaca; pilih efeknya dulu")?;
        // the stored brightness stays when its level is the asked one
        let light = match new.brightness {
            Some(b) if new.brightness != cur.brightness => BRIGHT[b as usize - 1],
            _ => pair(img, A_EFFECT + 2).ok_or("kecerahan lampu di mouse tidak terbaca; pilih dulu")?,
        };
        let speed = new.speed.or(cur.speed).ok_or("kecepatan lampu di mouse tidak terbaca; pilih dulu")?;
        out.push((A_EFFECT, [effect, light, speed].iter().flat_map(|&v| [v, check(&[v])]).collect()));
    }
    Ok(out)
}

// ---------- whitelist ----------

/// For the driver's whitelist: a write this codec can produce. Records and light are checked completely; of shortcut and
/// macro blocks only the place is (a piece cannot be checked by itself). Never the left button.
pub fn write_allowed(addr: usize, data: &[u8]) -> bool {
    if data.is_empty() || data.len() > CHUNK {
        return false;
    }
    if (KEYS_ADDR + 4..KEYS_ADDR + KEYS_LEN).contains(&addr) {
        let key = (addr - KEYS_ADDR) / 4;
        return addr % 4 == 0
            && data.len() == 4
            && data[3] == check(&data[..3])
            && (data[..3] == SHORTCUT || encode_button(key, &decode_record(key, data, &[])).is_ok());
    }
    if (shortcut_addr(1)..shortcut_addr(KEY_COUNT)).contains(&addr) {
        let at = addr % 0x20;
        return at % CHUNK == 0 && at + data.len() <= SHORTCUT_LEN;
    }
    if (macro_addr(1)..macro_addr(KEY_COUNT)).contains(&addr) {
        let at = (addr - macro_addr(0)) % MACRO_LEN;
        return at % CHUNK == 0 && at + data.len() <= MACRO_LEN;
    }
    if (A_COLOR..A_COLOR + 4 * STAGES).contains(&addr) {
        return (addr - A_COLOR) % 4 == 0 && data.len() == 4 && data[3] == check(&data[..3]);
    }
    if addr == A_EFFECT {
        let v = |i: usize| pair(data, 2 * i);
        return match data.len() {
            2 => v(0) == Some(0),
            6 => matches!(v(0), Some(1..=2)) && v(1).is_some() && matches!(v(2), Some(1..=SPEED_MAX)),
            _ => false,
        };
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected bytes were worked out by hand from the disassembly (0x410B80, 0x410E20, 0x411350, 0x4117ED, 0x411CDC),
    // not from this code.

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }
    const NONE: [Vec<u8>; KEY_COUNT] = [const { Vec::new() }; KEY_COUNT];
    /// Cfg.ini K1_1..K6_1 encoded by the app: left 101, right 201, middle 401, back 801, forward 1001, DPI loop 102.
    const FACTORY: &str = "01 01 00 53 01 02 00 52 01 04 00 50 01 08 00 4C 01 10 00 44 02 01 00 52";
    const DEFAULTS: [Button; KEY_COUNT] =
        [[0x20, 1, 0, 0], [0x20, 2, 0, 0], [0x20, 4, 0, 0], [0x20, 8, 0, 0], [0x20, 16, 0, 0], [0x21, 0x55, 0, 0]];

    fn writes(key: usize, b: Button) -> Result<Vec<Write>, String> {
        let mut new = DEFAULTS;
        new[key] = b;
        let w = button_writes(&hex(FACTORY), &NONE, &new)?;
        // what the mouse holds afterwards reads back as the same button
        let (mut keys, mut sc) = (hex(FACTORY), vec![0u8; 0x20]);
        for (a, d) in &w {
            assert!(write_allowed(*a, d), "{a:X} {d:02X?}");
            if *a < 0x100 {
                keys[a - KEYS_ADDR..a - KEYS_ADDR + d.len()].copy_from_slice(d);
            } else {
                sc[a % 0x20..a % 0x20 + d.len()].copy_from_slice(d);
            }
        }
        let mut blocks = NONE;
        blocks[key] = sc;
        assert_eq!(decode_buttons(&keys, &blocks), new);
        Ok(w)
    }

    #[test]
    fn factory_and_records() {
        assert_eq!(decode_buttons(&hex(FACTORY), &NONE), DEFAULTS);
        assert!(button_writes(&hex(FACTORY), &NONE, &DEFAULTS).unwrap().is_empty());
        for (b, want) in [
            ([0, 0, 0, 0], "00 00 00 55"),
            ([0xF0, 1, 1, 0], "02 02 00 51"),
            ([0xF0, 1, 2, 0], "02 03 00 50"),
            ([RAW_BUTTON, 7, 0, 0], "07 00 00 4E"),
            ([RAW_BUTTON, 9, 0, 0], "09 00 00 4C"),
            ([RAW_BUTTON, 4, 10, 3], "04 0A 03 44"),
            ([RAW_BUTTON, 0x0A, 15, 0], "0A 0F 00 3C"), // DPI lock 800
            ([0x70, 3, 5, MACRO_MODE_COUNT], "06 03 05 47"),
            ([0x70, 3, 1, MACRO_MODE_HOLD], "06 03 FE 4E"),
            ([0x70, 3, 1, MACRO_MODE_ANY], "06 03 FF 4D"),
        ] {
            assert_eq!(writes(3, b).unwrap(), vec![(0x6C, hex(want))], "{b:02X?}");
        }
        for a in ACTIONS {
            assert!(writes(2, a.code).is_ok(), "{}", a.label);
        }
    }

    #[test]
    fn shortcuts_release_modifiers_first() {
        // Ctrl+Shift+A: 6 events, modifiers up before the key (the Press Play app does it the other way round)
        assert_eq!(
            writes(4, [0x10, 3, 4, 0]).unwrap(),
            vec![
                (0x180, hex("06 80 01 00 80 02 00 81 04 00")),
                (0x18A, hex("40 01 00 40 02 00 41 04 00 FF")),
                (0x70, hex("05 00 00 50")),
            ]
        );
        assert_eq!(writes(1, [0x30, 0xE9, 0, 0]).unwrap(), vec![(0x120, hex("02 82 E9 00 42 E9 00 BD")), (0x64, hex("05 00 00 50"))]);
        assert_eq!(writes(1, [0x10, 0, 227, 0]).unwrap()[0], (0x120, hex("02 80 08 00 40 08 00 83")), "Win alone");
        for bad in [[0x10, 7, 4, 0], [0x10, 0, 228, 0], [0x10, 0, 50, 0], [0x10, 0, 3, 0], [0x10, 0x10, 4, 0], [0x30, 0x40, 0, 0]] {
            assert!(writes(1, bad).is_err(), "{bad:02X?}");
        }
        // the Press Play order is not this app's: shown as "Kustom", never rewritten
        let mut sc = NONE;
        sc[1] = hex("04 80 01 00 81 04 00 41 04 00 40 01 00 C5");
        let mut k = hex(FACTORY);
        k[4..8].copy_from_slice(&hex("05 00 00 50"));
        assert_eq!(decode_buttons(&k, &sc)[1], [RAW_BUTTON, 5, 0, 0]);
    }

    #[test]
    fn refused_buttons() {
        assert!(button_writes(&hex(FACTORY), &NONE, &[[0x20, 2, 0, 0]; KEY_COUNT]).is_err(), "left is locked");
        let e = writes(3, [0x70, 2, 1, MACRO_MODE_HOLD]).unwrap_err();
        assert!(e.contains("slot 4"), "{e}");
        for bad in [
            [0x70, 3, 0, MACRO_MODE_COUNT],
            [0x70, 3, 251, MACRO_MODE_COUNT],
            [0x70, 3, 1, 3],    // until pressed again: this app has no such mode
            [0x21, 0x38, 1, 0], // scroll is not in its menu
            [RAW_BUTTON, 8, 0, 0],
            [RAW_BUTTON, 4, 50, 4],
            [RAW_BUTTON, 0x0A, 2, 0],
        ] {
            assert!(writes(3, bad).is_err(), "{bad:02X?}");
        }
        // a record of another app or a damaged one is kept when it is not the button that changes
        let mut k = hex(FACTORY);
        k[8..12].copy_from_slice(&hex("0B 01 00 49"));
        k[12..16].copy_from_slice(&hex("01 08 00 00"));
        let cur = decode_buttons(&k, &NONE);
        assert_eq!((cur[2], cur[3]), ([RAW_BUTTON, 0x0B, 1, 0], [RAW_BUTTON, 0x81, 8, 0]));
        let mut new = cur;
        new[1] = [0, 0, 0, 0];
        assert_eq!(button_writes(&k, &NONE, &new).unwrap(), vec![(0x64, hex("00 00 00 55"))]);
        new[4] = cur[2];
        assert!(button_writes(&k, &NONE, &new).is_err(), "an unknown record is never copied");
        assert!(button_writes(&k[..20], &NONE, &cur).is_err());
    }

    fn ev(kind: MacroKind, code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind, code, down, delay }
    }

    #[test]
    fn macro_blocks() {
        use MacroKind::*;
        let m = [ev(Key, 224, true, 10), ev(Key, 6, true, 300), ev(Key, 6, false, 10), ev(Key, 224, false, 0)];
        let b = encode_macro(" Copy ", &m).unwrap();
        let mut want = hex("08 43 00 6F 00 70 00 79 00");
        want.resize(31, 0);
        // count and events add up to 0x1D5, so the check byte is 55 - D5 = 80
        want.extend(hex("04 80 01 00 00 0A 81 06 00 01 2C 41 06 00 00 0A 40 01 00 00 00 80 00 00 00"));
        assert_eq!(b, want);
        assert_eq!(macro_read_len(&b), 53);
        assert_eq!(decode_macro(&b), MacroBlock::Known(m.to_vec()));
        assert_eq!(decode_macro(&[0; 32]), MacroBlock::Empty);
        assert_eq!(decode_macro(&[0xFF; 32]), MacroBlock::Empty);
        let mut bad = b.clone();
        bad[40] ^= 1;
        assert_eq!(decode_macro(&bad), MacroBlock::Unknown);
        // the largest macro: 70 events, 383 bytes, no zeros after it, and still inside its own block
        let name = "nama yang sangat panjang sekali";
        let long: Vec<_> = (0..70).map(|i| ev(Mouse, 1, i % 2 == 0, u16::MAX)).collect();
        let b = encode_macro(name, &long).unwrap();
        assert_eq!((b.len(), b[0], b[31]), (383, 30, 70));
        assert_eq!(decode_macro(&b), MacroBlock::Known(long.clone()));
        let w = macro_writes(5, &[], name, &long).unwrap();
        assert_eq!((w.len(), w[0].0, w[38].0, w[38].1.len()), (39, 0xA80, 0xA80 + 380, 3));
        assert!(w.iter().all(|(a, d)| write_allowed(*a, d)));
        assert!(macro_writes(5, &b, name, &long).unwrap().is_empty(), "same content: no write");
        for slot in [0, 6] {
            assert!(macro_writes(slot, &[], "x", &m).is_err());
        }
        let mut more = long.clone();
        more.push(m[0]);
        assert!(encode_macro("x", &more).is_err() && encode_macro("x", &m[..1]).is_err());
        assert!(encode_macro("x", &[m[2], m[3]]).is_err(), "nothing pressed");
        assert!(encode_macro("x", &[ev(Key, 231, true, 0), m[3]]).is_err() && encode_macro("x", &[ev(Mouse, 3, true, 0), m[3]]).is_err());
        assert_eq!(encode_macro("aaaaaaaaaaaaaa😀", &m).unwrap()[0], 28, "a surrogate pair is never cut in half");
    }

    #[test]
    fn light() {
        let mut img = vec![0xFFu8; 190];
        for (n, c) in ["FF 00 00 56", "00 00 FF 56", "00 FF 00 56", "FF FF 00 57", "00 FF FF 57"].iter().enumerate() {
            img[A_COLOR + 4 * n..A_COLOR + 4 * n + 4].copy_from_slice(&hex(c));
        }
        // DpiLEDMode=0x030500: off, brightness 5 (0x80), speed 3
        img[0x4C..0x52].copy_from_slice(&hex("00 55 80 D5 03 52"));
        let l = parse_light(&img);
        assert_eq!((l.effect, l.brightness, l.speed), (Some(0), Some(5), Some(3)));
        assert_eq!((l.colors.len(), l.colors[0].as_deref(), l.colors[5].as_deref()), (6, Some("#ff0000"), None));
        assert!(light_writes(&img, &l).unwrap().is_empty());
        assert!(light_writes(&img, &Light::default()).unwrap().is_empty());
        let w = |n: Light| {
            let w = light_writes(&img, &n).unwrap();
            assert!(w.iter().all(|(a, d)| write_allowed(*a, d)), "{w:02X?}");
            w
        };
        assert_eq!(w(Light { effect: Some(2), ..Default::default() }), vec![(0x4C, hex("02 53 80 D5 03 52"))]);
        assert_eq!(
            w(Light { effect: Some(1), brightness: Some(10), speed: Some(1), ..Default::default() }),
            vec![(0x4C, hex("01 54 FF 56 01 54"))]
        );
        assert!(w(Light { brightness: Some(9), ..Default::default() }).is_empty(), "nothing to set while off");
        assert_eq!(w(Light { colors: vec![None, Some("#0102ff".into())], ..Default::default() }), vec![(0x30, hex("01 02 FF 53"))]);
        img[0x4C..0x4E].copy_from_slice(&hex("02 53"));
        assert_eq!(light_writes(&img, &Light { effect: Some(0), ..Default::default() }).unwrap(), vec![(0x4C, hex("00 55"))]);
        for bad in [
            Light { effect: Some(3), ..Default::default() },
            Light { brightness: Some(11), ..Default::default() },
            Light { speed: Some(6), ..Default::default() },
            Light { colors: vec![Some("red".into())], ..Default::default() },
            Light { colors: vec![None; 7], ..Default::default() },
        ] {
            assert!(light_writes(&img, &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn whitelist_is_narrow() {
        for (a, d) in [
            (0x60, "01 02 00 52"), // the left button
            (0x78, "01 02 00 52"), // a 7th key
            (0x64, "01 02 00 53"), // bad check
            (0x65, "01 02 00 52"),
            (0x64, "0B 01 00 49"),              // scroll
            (0x64, "06 02 01 4C"),              // another key's macro slot
            (0x100, "02 82 E9 00 42 E9 00 BD"), // left shortcut
            (0x1C0, "02"),                      // key 6
            (0x134, "00"),                      // past the 20 bytes
            (0x300, "00"),                      // left macro
            (0x484, "00 00 00 00"),             // off the 10-byte grid
            (0xC00, "00"),                      // slot 6
            (0x44, "FF 00 00 56"),              // colour of stage 7
            (0x4C, "01 54"),                    // half of the light
            (0x4C, "03 52 80 D5 03 52"),
            (0x52, "01 54"),
            (0x54, "FF 00 00 56"),
            (0x58, "00 55"),
            (0xA0, "01 54"),
        ] {
            assert!(!write_allowed(a, &hex(d)), "{a:X} {d}");
        }
        assert!(!write_allowed(0x480, &[]) && !write_allowed(0x480, &[0; 11]));
        assert!(write_allowed(0x480 + 380, &[0; 4]) && !write_allowed(0x480 + 380, &[0; 5]), "never into the next block");
    }
}
