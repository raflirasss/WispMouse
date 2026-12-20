//! Press Play ICARUS V2 buttons and macros: pure codec and planning, no device I/O.
//!
//! Proven from the official Press Play Hub driver `icarus-v2` (useDevices-*.js, class `Fx`, read as text):
//! - button table: eight 4-byte records, read with 0x10 / 0x11, written whole with 0x12 (`dx`, `readAll`, `writeAll`)
//! - macro button: `60 slot 01 00` (`qx`), always played once (the Hub has no repeat modes for this mouse)
//! - macro pool: five zero bytes, then the macros with four zero bytes between them (`_x`), at most 59 bytes
//! - macro: `0A 00`, 8 bytes per key press, `83 01` (`hx`); press: `42 key 5E|4E 00 02 key gapLo gapHi` (`mx`)
//! - sent as two 0x31 packets: the slots the buttons use (`yx`), then the pool (`bx`). No reply, no read command.
//!
//! The pool has no slot numbers and the Hub leaves empty macros out of it, so with gaps between the slots its code does
//! not say which macro a button plays. This driver only writes the one layout where every reading gives the same
//! answer, one the Hub makes too: the pool holds exactly the macros on buttons, numbered 0, 1, 2 in pool order.
//!
//! The mouse cannot report its macros. What this app wrote is kept in a file ([`Store`]); a macro button that does not
//! match it was made elsewhere and shows as "Kustom".

use serde::{Deserialize, Serialize};

use super::{ButtonAction, RAW_BUTTON};
use crate::prefs::Macro;
use crate::protocol::{Button, MacroEvent, MacroKind, DEFAULT_BUTTONS, MACRO_MODE_COUNT};

pub const RECORDS: usize = 8;
pub const TABLE_LEN: usize = 4 * RECORDS;
pub type Record = [u8; 4];
pub type Table = [Record; RECORDS];

/// Window slots the user can change. The Hub locks the left button and hides the last three records.
pub const REMAPPABLE: &[usize] = &[1, 2, 3, 4];
/// The mouse's record for each window slot. The mouse keeps Forward before Back (`names:{3:Forward,4:Backward}`), the
/// window has Back first; its last three are scroll up, scroll down, DPI (`ux`), the window's are DPI, up, down.
const RECORD_OF: [usize; RECORDS] = [0, 1, 2, 4, 3, 7, 5, 6];

pub const MACRO_SLOTS: usize = 8;
/// Six key presses: one macro of that size takes 57 of the 59 pool bytes.
pub const MACRO_MAX_EVENTS: usize = 12;
pub const MACRO_MAX_DELAY: u16 = 10_000; // `fx=1e4`
pub const POOL_MAX: usize = 59;
/// Macro buttons that fit at once: 5 + 3 * 12 + 2 * 4 bytes.
pub const MAX_BOUND: usize = 3;

const MACRO: u8 = 0x60;
const POOL_HEAD: usize = 5;
const GAP: usize = 4;
const MACRO_START: [u8; 2] = [0x0A, 0x00];
const MACRO_END: [u8; 2] = [0x83, 0x01];
const PRESS: u8 = 0x42;
const MORE: u8 = 0x5E;
const LAST: u8 = 0x4E;
const MIN_GAP: u16 = 10;

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The Hub's whole list (`zx`). It has no keyboard keys for this mouse (`keyboardSupport:()=>null`).
pub static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Scroll kiri", [RAW_BUTTON, 0x10, 0, 0xFE]),
    action("Mouse", "Scroll kanan", [RAW_BUTTON, 0x10, 0, 2]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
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
];

// ---------- buttons ----------

/// The record of an action in [`ACTIONS`]; None for anything else (macros too, see [`plan`]).
pub fn encode(b: &Button) -> Option<Record> {
    if !ACTIONS.iter().any(|a| a.code == *b) {
        return None;
    }
    Some(match *b {
        [0x20, mask, ..] => [0x10, mask, 0, 0],
        [0x21, 0x55, ..] => [0x1F, 1, 0, 0],
        [0x21, 0x38, 1, _] => [0x10, 0x20, 0, 0],
        [0x21, 0x38, ..] => [0x10, 0x40, 0, 0],
        [RAW_BUTTON, t, _, tilt] => [t, 0, 0, tilt],
        media_or_off => media_or_off,
    })
}

/// The window's code of a record. One without a name becomes `[RAW_BUTTON, ..]`, which is shown but never written.
pub fn decode(r: &Record) -> Button {
    if let Some(a) = ACTIONS.iter().find(|a| encode(&a.code) == Some(*r)) {
        return a.code;
    }
    let raw = [RAW_BUTTON, r[0], r[1], r[2]];
    // the fourth byte does not fit: keep such a record apart from the two tilt actions
    if ACTIONS.iter().any(|a| a.code == raw) { [RAW_BUTTON, 0xFF, r[1], r[2]] } else { raw }
}

/// The table in a reply; None when it is too short (the Hub then guesses "left click", we do not).
pub fn parse_table(payload: &[u8]) -> Option<Table> {
    let p = payload.get(..TABLE_LEN)?;
    Some(std::array::from_fn(|i| [p[4 * i], p[4 * i + 1], p[4 * i + 2], p[4 * i + 3]]))
}

pub fn table_bytes(t: &Table) -> [u8; TABLE_LEN] {
    std::array::from_fn(|i| t[i / 4][i % 4])
}

/// The window's eight buttons.
pub fn window(t: &Table, store: &Store) -> [Button; RECORDS] {
    let ours = store.matches(t);
    std::array::from_fn(|i| match store.bound.iter().find(|b| ours && b.button == i) {
        Some(b) => [0x70, b.slot, 1, MACRO_MODE_COUNT],
        None => decode(&t[RECORD_OF[i]]),
    })
}

/// `new` may replace the table `old` that is in the mouse: only changeable buttons differ, and only in proven records.
pub fn table_ok(old: &Table, new: &Table) -> bool {
    (0..RECORDS).all(|i| {
        let (o, n) = (old[RECORD_OF[i]], new[RECORD_OF[i]]);
        o == n || REMAPPABLE.contains(&i) && (encode(&decode(&n)) == Some(n) || is_macro(&n))
    })
}

fn is_macro(r: &Record) -> bool {
    matches!(*r, [MACRO, w, 1, 0] if (w as usize) < MAX_BOUND)
}

// ---------- macros ----------

/// (key, ms until the next key) for each press.
pub type Presses = Vec<(u8, u16)>;

/// The presses of a macro, as `gx` folds them: the delays after "down" and "up" become one gap, the last gap is 10 ms.
/// The Hub does the same to a macro that holds one key while pressing another, which changes what it types; that is
/// refused here.
pub fn presses(name: &str, events: &[MacroEvent]) -> Result<Presses, String> {
    if events.is_empty() || events.len() > MACRO_MAX_EVENTS {
        return Err(format!("macro \"{name}\" harus berisi 2–{MACRO_MAX_EVENTS} event"));
    }
    if events.iter().any(|e| e.kind != MacroKind::Key || !(4..=231).contains(&e.code)) {
        return Err(format!("macro \"{name}\": mouse ini hanya bisa memutar tombol keyboard"));
    }
    let mut out = Vec::new();
    for pair in events.chunks(2) {
        match pair {
            [d, u] if d.down && !u.down && d.code == u.code => {
                if d.delay > MACRO_MAX_DELAY || u.delay > MACRO_MAX_DELAY {
                    return Err(format!("jeda di macro \"{name}\" maksimal {MACRO_MAX_DELAY} ms"));
                }
                out.push((d.code, (d.delay + u.delay).max(MIN_GAP)));
            }
            _ => return Err(format!("macro \"{name}\": mouse ini menekan tombol satu per satu, jadi tiap tombol harus dilepas dulu sebelum tombol berikutnya")),
        }
    }
    if let Some(last) = out.last_mut() {
        last.1 = MIN_GAP;
    }
    Ok(out)
}

fn pool_bytes(macros: &[Presses]) -> Vec<u8> {
    let mut b = vec![0u8; POOL_HEAD];
    for (i, m) in macros.iter().enumerate() {
        if i > 0 {
            b.extend([0u8; GAP]);
        }
        b.extend(MACRO_START);
        for (n, &(key, gap)) in m.iter().enumerate() {
            let tag = if n + 1 == m.len() { LAST } else { MORE };
            b.extend([PRESS, key, tag, 0, 2, key, gap as u8, (gap >> 8) as u8]);
        }
        b.extend(MACRO_END);
    }
    b
}

/// The two 64-byte reports that put `macros` in the mouse for buttons 0, 1, .. of the pool.
pub fn macro_frames(macros: &[Presses]) -> Result<[[u8; 64]; 2], String> {
    let pool = pool_bytes(macros);
    if macros.is_empty() || macros.len() > MAX_BOUND || pool.len() > POOL_MAX {
        return Err("Memori macro mouse ini kecil: untuk semua tombol bersama muat 6 ketukan dalam 1 macro, 5 dalam 2 \
                    macro, atau 4 dalam 3 macro. Kurangi isi macro atau lepas macro dari tombol lain."
            .into());
    }
    let mut arm = [0u8; 64];
    arm[..7].copy_from_slice(&[6, 0x31, POOL_MAX as u8, 0, 0, 0x40, 0]);
    for i in 0..macros.len() {
        arm[7 + 2 * i] = MACRO + 0x10 * i as u8;
    }
    let mut data = [0u8; 64];
    data[..4].copy_from_slice(&[6, 0x31, pool.len() as u8, POOL_MAX as u8]);
    data[5..5 + pool.len()].copy_from_slice(&pool);
    Ok([arm, data])
}

/// The macros in a pool packet, when it is one [`macro_frames`] makes.
fn parse_pool(f: &[u8; 64]) -> Option<Vec<Presses>> {
    let pool = f.get(5..5 + f[2] as usize)?;
    let mut macros = Vec::new();
    let mut rest = pool.get(POOL_HEAD..)?;
    loop {
        rest = rest.strip_prefix(&MACRO_START)?;
        let mut m = Presses::new();
        while let [PRESS, key, _, _, _, _, lo, hi, tail @ ..] = rest {
            if !(4..=231).contains(key) {
                return None;
            }
            m.push((*key, u16::from_le_bytes([*lo, *hi])));
            rest = tail;
        }
        if m.is_empty() {
            return None;
        }
        macros.push(m);
        rest = rest.strip_prefix(&MACRO_END)?;
        if rest.is_empty() {
            return Some(macros);
        }
        rest = rest.strip_prefix(&[0; GAP])?;
    }
}

pub fn macro_frame_ok(f: &[u8; 64]) -> bool {
    let arm = (1..=MAX_BOUND).any(|n| macro_frames(&vec![vec![(4, MIN_GAP)]; n]).is_ok_and(|x| x[0] == *f));
    arm || parse_pool(f).is_some_and(|m| macro_frames(&m).is_ok_and(|x| x[1] == *f))
}

// ---------- what this app put in the mouse ----------

/// One macro button: window button, saved slot, and the macro as it was written.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Bound {
    pub button: usize,
    pub slot: u8,
    pub presses: Presses,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Store {
    /// The macros the user saved, index = slot. Only those on a button are in the mouse.
    pub saved: Vec<Option<Macro>>,
    /// In pool order: entry `i` is macro `i` in the mouse.
    pub bound: Vec<Bound>,
}

impl Store {
    /// The mouse's macro buttons are exactly the ones written from here. One that differs means another app wrote the
    /// pool, so nothing in it is known any more.
    fn matches(&self, t: &Table) -> bool {
        let ours = self.bound.iter().enumerate().all(|(w, b)| REMAPPABLE.contains(&b.button) && t[RECORD_OF[b.button]] == [MACRO, w as u8, 1, 0]);
        ours && t.iter().filter(|r| r[0] == MACRO).count() == self.bound.len()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub table: Table,
    pub bound: Vec<Bound>,
    /// The macro packets to send after the table; None = the pool stays as it is.
    pub macros: Option<[[u8; 64]; 2]>,
}

/// What to write so the mouse, now holding `t`, gets the window's buttons `new`.
pub fn plan(t: &Table, store: &Store, new: &[Button; RECORDS]) -> Result<Plan, String> {
    let cur = window(t, store);
    if t[RECORD_OF[0]] != [0x10, 1, 0, 0] {
        return Err("Tabel tombol mouse tidak seperti yang dikenal (tombol kiri bukan klik kiri), jadi tidak diubah.".into());
    }
    let mut table = *t;
    let mut bound = Vec::new();
    for i in 0..RECORDS {
        let (was, want) = (cur[i], new[i]);
        if !REMAPPABLE.contains(&i) {
            // a stored setup from before buttons could be read has the stock layout here: the mouse keeps its own
            if want != was && want != DEFAULT_BUTTONS[i] {
                return Err(format!("tombol {} tidak boleh diubah", i + 1));
            }
            continue;
        }
        if let [0x70, slot, count, mode] = want {
            let presses = match store.bound.iter().find(|b| want == was && b.button == i) {
                Some(b) => b.presses.clone(),
                None if (count, mode) != (1, MACRO_MODE_COUNT) => return Err("Mouse ini hanya bisa memutar macro sekali per klik.".into()),
                None => match store.saved.get(slot as usize) {
                    Some(Some(m)) => presses(&m.name, &m.events)?,
                    _ => return Err("Slot macro itu kosong. Simpan macro ke mouse dulu.".into()),
                },
            };
            table[RECORD_OF[i]] = [MACRO, bound.len() as u8, 1, 0];
            bound.push(Bound { button: i, slot, presses });
        } else if want != was {
            table[RECORD_OF[i]] = encode(&want).ok_or_else(|| {
                if want[0] == 0x10 { "Mouse ini tidak bisa memasang tombol keyboard; pakai macro.".into() } else { format!("aksi tombol {} tidak dikenal", i + 1) }
            })?;
        }
    }
    let known: &[Bound] = if store.matches(t) { &store.bound } else { &[] };
    if bound.is_empty() || bound == known {
        return Ok(Plan { table, bound, macros: None });
    }
    // writing the pool replaces every macro in the mouse
    if table.iter().filter(|r| r[0] == MACRO).count() != bound.len() {
        return Err("Ada tombol yang memakai macro dari aplikasi lain, dan macro itu akan hilang. Ganti dulu aksi tombol itu.".into());
    }
    let macros = macro_frames(&bound.iter().map(|b| b.presses.clone()).collect::<Vec<_>>())?;
    Ok(Plan { table, bound, macros: Some(macros) })
}

/// After the user saved `slots`: the new store, and the packets when macros are on buttons. Those go out even when they
/// look unchanged: another app may have replaced them unseen. A slot that was emptied stays in the mouse until its
/// button is changed.
pub fn plan_save(t: &Table, store: &Store, slots: &[Option<Macro>]) -> Result<(Store, Option<[[u8; 64]; 2]>), String> {
    if slots.iter().skip(MACRO_SLOTS).any(|m| m.is_some()) {
        return Err(format!("maksimal {MACRO_SLOTS} macro"));
    }
    let mut folded = Vec::new();
    for m in slots {
        folded.push(m.as_ref().map(|m| presses(&m.name, &m.events)).transpose()?);
    }
    let mut new = Store { saved: slots.to_vec(), bound: if store.matches(t) { store.bound.clone() } else { vec![] } };
    for b in &mut new.bound {
        if let Some(Some(p)) = folded.get(b.slot as usize) {
            b.presses = p.clone();
        }
    }
    let macros = if new.bound.is_empty() { None } else { Some(macro_frames(&new.bound.iter().map(|b| b.presses.clone()).collect::<Vec<_>>())?) };
    Ok((new, macros))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ux`, the Hub's default table.
    pub const STOCK: Table =
        [[16, 1, 0, 0], [16, 2, 0, 0], [16, 4, 0, 0], [16, 16, 0, 0], [16, 8, 0, 0], [16, 32, 0, 0], [16, 64, 0, 0], [31, 1, 0, 0]];

    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Key, code, down, delay }
    }
    /// `n` presses of keys a, b, c, .. with 20 ms down and 30 ms up.
    fn taps(name: &str, n: u8) -> Option<Macro> {
        Some(Macro { name: name.into(), events: (0..n).flat_map(|i| [key(4 + i, true, 20), key(4 + i, false, 30)]).collect() })
    }
    fn hex(b: &[u8]) -> String {
        b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }
    fn bind(i: usize, slot: u8) -> [Button; 8] {
        let mut b = DEFAULT_BUTTONS;
        b[i] = [0x70, slot, 1, 0];
        b
    }

    #[test]
    fn stock_table_is_the_window_default() {
        assert_eq!(window(&STOCK, &Store::default()), DEFAULT_BUTTONS);
        assert_eq!(parse_table(&table_bytes(&STOCK)), Some(STOCK));
        assert_eq!(parse_table(&[16; 31]), None);
    }

    /// Records of the Hub's `zx`, by its labels.
    #[test]
    fn records_match_hub() {
        let hub: [(&str, Record); 21] = [
            ("Klik kiri", [16, 1, 0, 0]),
            ("Klik kanan", [16, 2, 0, 0]),
            ("Klik tengah", [16, 4, 0, 0]),
            ("Forward", [16, 16, 0, 0]),
            ("Back", [16, 8, 0, 0]),
            ("Ganti stage DPI", [31, 1, 0, 0]),
            ("Scroll atas", [16, 32, 0, 0]),
            ("Scroll bawah", [16, 64, 0, 0]),
            ("Scroll kiri", [16, 0, 0, 254]),
            ("Scroll kanan", [16, 0, 0, 2]),
            ("Volume +", [48, 233, 0, 0]),
            ("Volume −", [48, 234, 0, 0]),
            ("Mute", [48, 226, 0, 0]),
            ("Pemutar media", [48, 131, 1, 0]),
            ("Play / Pause", [48, 205, 0, 0]),
            ("Lagu sebelumnya", [48, 182, 0, 0]),
            ("Lagu berikutnya", [48, 181, 0, 0]),
            ("Stop", [48, 183, 0, 0]),
            ("Kalkulator", [48, 146, 1, 0]),
            ("Email", [48, 138, 1, 0]),
            ("Nonaktif", [0, 0, 0, 0]),
        ];
        assert_eq!(ACTIONS.len(), hub.len());
        for (label, rec) in hub {
            let a = ACTIONS.iter().find(|a| a.label == label).unwrap();
            assert_eq!(encode(&a.code), Some(rec), "{label}");
            assert_eq!(decode(&rec), a.code, "{label}");
        }
    }

    /// Back and Forward are the other way round in the mouse.
    #[test]
    fn side_buttons_are_not_swapped() {
        let mut new = DEFAULT_BUTTONS;
        new[3] = [0x30, 0xE9, 0, 0]; // the window's back button
        let p = plan(&STOCK, &Store::default(), &new).unwrap();
        let mut want = STOCK;
        want[4] = [48, 233, 0, 0];
        assert_eq!((p.table, p.macros), (want, None));
        assert_eq!(window(&p.table, &Store::default()), new);
        assert!(table_ok(&STOCK, &p.table));
    }

    #[test]
    fn unknown_records_are_kept() {
        let mut t = STOCK;
        t[4] = [0x11, 1, 6, 0]; // a keyboard record, which the Hub cannot make either
        t[5] = [9, 9, 9, 9];
        let cur = window(&t, &Store::default());
        assert_eq!((cur[3], cur[6]), ([RAW_BUTTON, 0x11, 1, 6], [RAW_BUTTON, 9, 9, 9]));
        let mut new = cur;
        new[1] = [0, 0, 0, 0];
        let p = plan(&t, &Store::default(), &new).unwrap();
        assert_eq!((p.table[1], p.table[4], p.table[5]), ([0; 4], t[4], t[5]));
        assert!(table_ok(&t, &p.table));
        // it cannot be put on another button
        new[2] = cur[3];
        assert!(plan(&t, &Store::default(), &new).is_err());
        // never mistaken for a tilt action
        assert_eq!(decode(&[16, 0, 254, 0]), [RAW_BUTTON, 0xFF, 0, 254]);
    }

    #[test]
    fn refused_buttons() {
        for (i, b) in [(0, [0x20, 2, 0, 0]), (5, [0, 0, 0, 0]), (7, [0x20, 1, 0, 0]), (1, [0x10, 1, 6, 0]), (1, [0xF0, 1, 1, 0]), (2, [0x70, 0, 1, 0])] {
            let mut new = DEFAULT_BUTTONS;
            new[i] = b;
            assert!(plan(&STOCK, &Store::default(), &new).is_err(), "{i} {b:?}");
        }
        // a table that does not start with a left click is not one we understand
        let mut t = STOCK;
        t[0] = [0; 4];
        assert!(plan(&t, &Store::default(), &window(&t, &Store::default())).is_err());
    }

    /// Computed by hand from `mx` / `hx` / `_x` / `yx` / `bx`: A (4) then B (5), 20 + 30 ms between them.
    #[test]
    fn macro_packets_match_hub() {
        let m = taps("ab", 2).unwrap();
        let p = presses(&m.name, &m.events).unwrap();
        assert_eq!(p, [(4, 50), (5, 10)]);
        let [arm, data] = macro_frames(&[p]).unwrap();
        assert_eq!(hex(&arm[..9]), "06 31 3B 00 00 40 00 60 00");
        assert!(arm[9..].iter().all(|&b| b == 0));
        assert_eq!(
            hex(&data[..30]),
            "06 31 19 3B 00 00 00 00 00 00 0A 00 42 04 5E 00 02 04 32 00 42 05 4E 00 02 05 0A 00 83 01"
        );
        assert!(data[30..].iter().all(|&b| b == 0));
        // two macros: four zero bytes between them, slots 0x60 and 0x70
        let [arm, data] = macro_frames(&[vec![(4, 10)], vec![(5, 10)]]).unwrap();
        assert_eq!(hex(&arm[5..12]), "40 00 60 00 70 00 00");
        assert_eq!(hex(&data[2..38]), "21 3B 00 00 00 00 00 00 0A 00 42 04 4E 00 02 04 0A 00 83 01 00 00 00 00 0A 00 42 05 4E 00 02 05 0A 00 83 01");
    }

    #[test]
    fn macro_limits() {
        // 6 / 5 / 4 presses in 1 / 2 / 3 macros fill the pool, one more does not fit
        let m = |n: usize| vec![(4u8, 10u16); n];
        assert_eq!(pool_bytes(&[m(6)]).len(), 57);
        for (ok, full) in [(vec![m(6)], vec![m(7)]), (vec![m(3), m(2)], vec![m(3), m(3)]), (vec![m(2), m(1), m(1)], vec![m(2), m(2), m(1)])] {
            assert!(macro_frames(&ok).is_ok_and(|f| macro_frame_ok(&f[0]) && macro_frame_ok(&f[1])), "{}", ok.len());
            assert!(macro_frames(&full).is_err(), "{}", full.len());
        }
        assert!(macro_frames(&vec![m(1); 4]).is_err());
        // longest gap: 2 x 10 s
        let long = [key(4, true, 10_000), key(4, false, 10_000), key(5, true, 0), key(5, false, 0)];
        assert_eq!(presses("x", &long).unwrap(), [(4, 20_000), (5, 10)]);
        assert!(presses("x", &[key(4, true, 10_001), key(4, false, 0)]).is_err());
        assert!(presses("x", &taps("x", 7).unwrap().events).is_err());
        assert!(presses("x", &[]).is_err());
    }

    #[test]
    fn macros_the_mouse_would_change_are_refused() {
        // Ctrl + C: the Hub would type Ctrl, then C
        let combo = [key(224, true, 10), key(6, true, 10), key(6, false, 10), key(224, false, 10)];
        assert!(presses("x", &combo).unwrap_err().contains("satu per satu"));
        assert!(presses("x", &[key(4, true, 10)]).is_err());
        let click = [true, false].map(|down| MacroEvent { kind: MacroKind::Mouse, code: 1, down, delay: 10 });
        assert!(presses("x", &click).unwrap_err().contains("keyboard"));
    }

    /// Saved slots 2 and 7 on two buttons become macros 0 and 1 of the pool, and read back as slots 2 and 7.
    #[test]
    fn bound_macros_are_numbered_in_pool_order() {
        let mut store = Store::default();
        let mut slots = vec![None; 8];
        (slots[1], slots[2], slots[7]) = (taps("unused", 6), taps("c", 1), taps("h", 2));
        let (s, sent) = plan_save(&STOCK, &store, &slots).unwrap();
        assert!(sent.is_none() && s.bound.is_empty(), "nothing is on a button yet");
        store = s;

        let mut new = bind(4, 7);
        new[2] = [0x70, 2, 1, 0];
        let p = plan(&STOCK, &store, &new).unwrap();
        assert_eq!((p.table[2], p.table[3]), ([0x60, 0, 1, 0], [0x60, 1, 1, 0]));
        assert_eq!(p.macros, Some(macro_frames(&[vec![(4, 10)], vec![(4, 50), (5, 10)]]).unwrap()));
        assert!(table_ok(&STOCK, &p.table));
        store.bound = p.bound;
        assert_eq!(window(&p.table, &store), new);

        // another change leaves the pool alone
        let mut other = new;
        other[1] = [0, 0, 0, 0];
        assert_eq!(plan(&p.table, &store, &other).unwrap().macros, None);
        // taking one off renumbers the other and writes the pool again
        let q = plan(&p.table, &store, &bind(4, 7)).unwrap();
        assert_eq!((q.table[2], q.table[3]), ([16, 4, 0, 0], [0x60, 0, 1, 0]));
        assert_eq!(q.macros, Some(macro_frames(&[vec![(4, 50), (5, 10)]]).unwrap()));
        // taking the last one off writes no pool (the Hub has no packet for an empty one)
        store.bound = q.bound;
        let last = plan(&q.table, &store, &DEFAULT_BUTTONS).unwrap();
        assert_eq!((last.table, last.bound, last.macros), (STOCK, vec![], None));

        // saving writes the macros that are on buttons, and an emptied one as it was
        slots[1] = None;
        assert_eq!(plan_save(&q.table, &store, &slots).unwrap().1, q.macros);
        slots[7] = taps("h", 3);
        let (s, sent) = plan_save(&q.table, &store, &slots).unwrap();
        assert_eq!(sent, Some(macro_frames(&[s.bound[0].presses.clone()]).unwrap()));
        assert_eq!(s.bound[0].presses.len(), 3);
        slots[7] = None;
        let (s, sent) = plan_save(&q.table, &s, &slots).unwrap();
        assert!(sent.is_some() && s.bound[0].presses.len() == 3);
    }

    #[test]
    fn macros_from_elsewhere_are_unknown_and_not_lost() {
        let mut t = STOCK;
        t[1] = [0x60, 0, 1, 0];
        let store = Store { saved: vec![taps("a", 1)], bound: vec![] };
        let cur = window(&t, &store);
        assert_eq!(cur[1], [RAW_BUTTON, 0x60, 0, 1]);
        // other buttons still change
        let mut new = cur;
        new[2] = [0, 0, 0, 0];
        assert_eq!(plan(&t, &store, &new).unwrap().macros, None);
        // a macro of ours would wipe it
        new[2] = [0x70, 0, 1, 0];
        assert!(plan(&t, &store, &new).unwrap_err().contains("aplikasi lain"));
        // unless that button is changed too
        new[1] = [0x20, 2, 0, 0];
        assert!(plan(&t, &store, &new).unwrap().macros.is_some());

        // one extra macro button: the pool is not the one we wrote
        let ours = Store { bound: vec![Bound { button: 2, slot: 0, presses: vec![(4, 10)] }], ..store };
        t[2] = [0x60, 0, 1, 0];
        assert_eq!(window(&t, &ours)[2], [RAW_BUTTON, 0x60, 0, 1]);
        assert!(plan_save(&t, &ours, &[taps("b", 2)]).unwrap().1.is_none());
    }

    #[test]
    fn whitelist() {
        let [arm, data] = macro_frames(&[vec![(4, 50), (5, 10)]]).unwrap();
        assert!(macro_frame_ok(&arm) && macro_frame_ok(&data));
        for (f, at, v) in [(arm, 7, 0x61), (arm, 9, 0x80), (arm, 2, 0x3A), (arm, 63, 1), (data, 4, 1), (data, 2, 24), (data, 12, 0x43), (data, 13, 3), (data, 14, 0x4E), (data, 17, 5), (data, 63, 1)] {
            let mut bad = f;
            bad[at] = v;
            assert!(!macro_frame_ok(&bad), "byte {at} = {v:02X}");
        }
        assert!(!macro_frame_ok(&[0; 64]));
        // button table: locked records, unproven records, macro numbers the pool never has
        for (i, rec) in [(0, [16, 2, 0, 0]), (5, [0, 0, 0, 0]), (7, [16, 1, 0, 0]), (1, [17, 0, 4, 0]), (1, [0x60, 3, 1, 0]), (1, [0x60, 0, 2, 0]), (1, [16, 3, 0, 0])] {
            let mut t = STOCK;
            t[i] = rec;
            assert!(!table_ok(&STOCK, &t), "{i} {rec:?}");
            assert!(table_ok(&t, &t));
        }
    }
}
