//! What a recording (rec.rs) may show of each driver's traffic. A recording is sent to us by the user, so macro contents,
//! profile names, serial numbers and unit ids never go into it. They sit inside raw frames, so every driver module has a
//! rule here that looks at each frame before it is written down.
//!
//! Fail closed: a module without a rule has every payload hidden, and `every_driver_has_a_rule` fails for it. While a
//! macro upload, a save to the mouse or a driver report runs (`rec::strict`), only frames marked `See::Safe` are shown.
//!
//! A new driver: read what its frames carry, then add its module below. Bytes nobody has explained are set to zero
//! (`blank`), with the checksum put right again, so the recording still plays (replay.rs).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum See {
    /// Nothing private in it (what was, has been set to zero).
    Show,
    /// As `Show`, also while a macro or a whole profile goes over.
    Safe,
    /// Only the first bytes; the rest is written as "[disembunyikan, N byte]".
    Head(usize),
    /// Not written down at all (a click).
    Drop,
}

/// What a rule remembers of one driver's traffic within a recording.
#[derive(Default)]
pub struct Memory {
    /// The latest request, report id first.
    last: Vec<u8>,
    /// A request went out and nothing came back yet.
    waiting: bool,
    /// The latest hidden request: a late answer to it may come after the next one.
    touched: Option<Instant>,
    /// Logitech: (device index, feature index) -> feature id, from the mouse's own answers.
    features: HashMap<(u8, u8), u16>,
    /// Logitech: sectors the profile directory lists, the sector size, and the sector being read (as it is).
    profiles: HashSet<u8>,
    sector_len: usize,
    sector: Vec<u8>,
    json: Json,
}

/// `out`: sent to the mouse. `b`: the report with its id first; the rule may set bytes to zero.
type Look = fn(&mut Memory, bool, &mut [u8]) -> See;

pub struct Rule {
    pub modules: &'static [&'static str],
    /// For the reader of the recording.
    pub hides: &'static str,
    look: Look,
}

const LATE: Duration = Duration::from_millis(1500);

/// The rule for `driver` (`Driver::type_name`, e.g. `wispmouse::driver::compx::Compx`).
pub fn rule(driver: &str) -> Option<&'static Rule> {
    let m = module(driver)?;
    RULES.iter().find(|r| r.modules.contains(&m))
}

/// The module of the innermost driver type: `..driver::budget::Engine<..driver::holtek::Venus>` is `holtek`.
fn module(driver: &str) -> Option<&str> {
    driver.rsplit_once("driver::")?.1.split("::").next()
}

/// What may be written down of `b`; private bytes in it are zero afterwards.
pub fn look(driver: &str, m: &mut Memory, out: bool, b: &mut [u8]) -> See {
    let Some(rule) = rule(driver) else { return See::Head(0) };
    let see = (rule.look)(m, out, b);
    if out {
        m.last = b.to_vec();
    }
    m.waiting = out;
    see
}

const NOTHING: &str = "tidak ada data pribadi di jalurnya";
const MACROS: &str = "isi dan nama macro";

pub static RULES: &[Rule] = &[
    // ports that only touch sensor, polling, battery, light or a settings block without names, macros or unit ids
    Rule {
        modules: &[
            "ajazz_nj", "angrymiao", "asus", "bitmouse", "coolermaster", "coolermaster_mm712", "darmoshark", "endgame_we",
            "finalmouse", "gearhub", "glorious_sinowealth", "keychron", "keychron_hs", "keychron_nape", "microsoft",
            "rapoo", "rapoo_vt9", "roccat_kone_xp", "steelseries", "vaxee", "xiaomi", "zaunkoenig", "a4tech", "amkette",
            "aula590", "bytech", "dareu", "delux", "eightbitdo", "glorious_classic", "glorious_core2",
            "glorious_o2", "gwolves_hs", "gwolves_xvi", "hecate", "holtek", "incott", "instant", "mchose", "moddo",
            "motospeed", "orbital", "pulsar", "redgear", "wallhack", "wlmouse_4k", "wlmouse_v2", "xctech", "xvi",
        ],
        hides: NOTHING,
        look: |_, _, _| See::Show,
    },
    Rule { modules: &["compx", "fantech", "inno", "rexus", "vortex_xtreme"], hides: "isi dan nama macro, nomor unik mouse", look: flash17::<{ usize::MAX }> },
    // the same frames without macros; the answer to their fixed challenge is needed to play the recording
    Rule {
        modules: &["compx_om", "hitscan", "attackshark_v2air", "redragon_m933", "jm03"],
        hides: "nomor unik mouse",
        look: |_, out, b| {
            if !out && b.len() >= 17 && matches!(b[..2], [8 | 9, 1]) {
                blank_sealed(b, 13..16);
            }
            See::Show
        },
    },
    // the PAW3955 DPI rows lie behind the macros
    Rule { modules: &["compx_brands"], hides: "isi dan nama macro, nomor unik mouse", look: flash17::<6911> },
    // `00 55 0D ..`: macro memory, write only
    Rule { modules: &["spirit", "yjx", "noir", "ajazz_yjx"], hides: MACROS, look: |_, _, b| at_is(b, 2, &[0x0D], 5) },
    Rule { modules: &["atlas3315", "vortex_ignix2"], hides: MACROS, look: |_, _, b| at_is(b, 0, &[9], 4) },
    Rule { modules: &["irisv2"], hides: MACROS, look: |_, _, b| at_is(b, 1, &[0x20], 4) },
    Rule { modules: &["icarus"], hides: MACROS, look: |_, _, b| at_is(b, 1, &[0x31], 4) },
    // class 6: macro names and events
    Rule { modules: &["razer", "razer_om"], hides: MACROS, look: |_, _, b| at_is(b, 7, &[6], 9) },
    // page 4: macro slots; an answer repeats page and command
    Rule { modules: &["vortex_x3pro"], hides: MACROS, look: |_, _, b| at_is(b, 5, &[4], 9) },
    Rule { modules: &["spiritpro8k"], hides: MACROS, look: spiritpro8k },
    // 80 / 81: macro memory, 73 / 74: profile names, 50 / 51 / 54: the picture on the screen
    Rule {
        modules: &["steelseries_rival700"],
        hides: "isi macro, nama profil, gambar layar",
        look: |m, out, b| by_request(m, out, b, &[0x80, 0x81, 0x73, 0x74, 0x50, 0x51, 0x54], &[]),
    },
    Rule { modules: &["logitech"], hides: "nama profil, isi macro, nomor unit", look: logitech },
    // a click would come on the same collection as the answers
    Rule {
        modules: &["corsair"],
        hides: "klik mouse",
        look: |m, out, b| if out || (m.waiting && b.get(3) == Some(&0)) || b.first() != Some(&0) { See::Show } else { See::Drop },
    },
    Rule {
        modules: &["dell"],
        hides: "byte tak dikenal di data perangkat yang dipasangkan",
        look: |_, _, b| {
            if b.get(1) == Some(&3) {
                blank(b, 5..8);
                blank(b, 0x11..usize::MAX);
            }
            See::Show
        },
    },
    Rule { modules: &["rawm"], hides: "isi JSON yang tidak dikenal, jam komputer", look: rawm },
    Rule { modules: &["angrymiao_am35"], hides: "alamat perangkat yang dipasangkan", look: am35 },
    Rule {
        modules: &["aj200p"],
        hides: "byte tak dikenal di info mouse",
        look: |_, out, b| {
            if !out && b.get(1) == Some(&0x13) {
                blank(b, 4..17);
                blank(b, 22..usize::MAX);
            }
            See::Show
        },
    },
    Rule {
        modules: &["huawei"],
        hides: "byte tak dikenal di info mouse",
        look: |_, out, b| {
            if !out && b.get(1..3) == Some(&[0xC0, 0]) {
                blank(b, 29..usize::MAX);
            }
            See::Show
        },
    },
    Rule {
        modules: &["hyperx"],
        hides: "byte tak dikenal di info mouse",
        look: |_, out, b| {
            if !out && b.get(1) == Some(&0x50) {
                blank(b, 13..21);
            }
            See::Show
        },
    },
    Rule {
        modules: &["hyperx_universal"],
        hides: "byte tak dikenal di info mouse",
        look: |_, out, b| {
            if !out && b.get(..2) == Some(&[0x11, 1]) {
                blank(b, 2..31);
                blank(b, 49..usize::MAX);
            }
            See::Show
        },
    },
    Rule {
        modules: &["roccat"],
        hides: "byte tak dikenal di info mouse",
        look: |_, out, b| {
            // the report may or may not have its id 0 in front
            let at = (b.first() == Some(&0)) as usize;
            if !out && b.get(at..at + 2) == Some(&[0x90, 0]) {
                for r in [7..10, 32..41, 42..usize::MAX - 1] {
                    blank(b, r.start + at..r.end + at);
                }
            }
            See::Show
        },
    },
    // configuration blocks: what lies behind the known fields is not explained
    Rule {
        modules: &["endgame_op1"],
        hides: "bagian konfigurasi yang tidak dikenal",
        look: |_, _, b| {
            if b.len() > 131 {
                blank(b, 131..usize::MAX);
            }
            See::Show
        },
    },
    Rule {
        modules: &["endgame_ot"],
        hides: "nama profil dan isi tombol",
        look: |_, _, b| {
            // blocks 1 and 2 of a profile: keyboard, name
            if matches!(b.get(1), Some(21 | 52)) && matches!(b.get(3), Some(1 | 2)) {
                blank(b, 7..usize::MAX);
            }
            See::Show
        },
    },
    Rule {
        modules: &["glorious_model_i"],
        hides: "bagian profil yang tidak dikenal",
        look: |_, _, b| {
            if b.len() > 192 {
                blank(b, 192..usize::MAX);
            }
            See::Show
        },
    },
    Rule {
        modules: &["thermaltake"],
        hides: "bagian profil yang tidak dikenal",
        look: |_, _, b| {
            const DATA: std::ops::Range<usize> = 4..2052;
            let sum = |b: &[u8]| b[DATA].iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_neg();
            if b.len() >= DATA.end {
                let ok = sum(b) == b[3];
                blank(b, 20..usize::MAX);
                if ok {
                    b[3] = sum(b);
                }
            }
            See::Show
        },
    },
    Rule {
        modules: &["ninjutso"],
        hides: "bagian pengaturan yang tidak dikenal",
        look: |_, out, b| {
            // the whole settings block, 16-bit sum little-endian behind it
            let (end, at) = if b.len() > 100 { (701, 702) } else { (71, 72) };
            if !out && b.first() == Some(&4) && b.len() >= at + 2 {
                let sum = |b: &[u8]| b[..end].iter().map(|&x| x as u32).sum::<u32>() as u16;
                let ok = sum(b).to_le_bytes() == b[at..at + 2];
                blank(b, 35..end);
                if ok {
                    let s = sum(b).to_le_bytes();
                    b[at..at + 2].copy_from_slice(&s);
                }
            }
            See::Show
        },
    },
    Rule {
        modules: &["sinowealth"],
        hides: "bagian pengaturan yang tidak dikenal",
        look: |_, _, b| {
            // report 9: 8-bit sum of all that follows it
            let sum = |b: &[u8]| b[2..].iter().fold(0u8, |a, x| a.wrapping_add(*x));
            if b.first() == Some(&9) && b.len() > 408 {
                let ok = sum(b) == b[1];
                blank(b, 51..usize::MAX);
                if ok {
                    b[1] = sum(b);
                }
            }
            See::Show
        },
    },
];

/// Sets the bytes of `r` that exist to zero.
fn blank(b: &mut [u8], r: std::ops::Range<usize>) {
    let end = r.end.min(b.len());
    b[r.start.min(end)..end].fill(0);
}

/// Hidden behind the first `head` bytes when byte `at` is one of `cmds`.
fn at_is(b: &[u8], at: usize, cmds: &[u8], head: usize) -> See {
    if b.get(at).is_some_and(|c| cmds.contains(c)) { See::Head(head) } else { See::Show }
}

/// `blank` in a 17-byte frame whose last byte is 0x55 - sum: a right checksum stays right.
fn blank_sealed(b: &mut [u8], r: std::ops::Range<usize>) {
    let sum = |b: &[u8]| b[..16].iter().fold(0x55u8, |a, x| a.wrapping_sub(*x));
    let ok = sum(b) == b[16];
    blank(b, r);
    if ok {
        b[16] = sum(b);
    }
}

/// `08 cmd st addrHi addrLo len data[10] ck`, ck = 0x55 - sum. Macros (with their names) fill the flash from 0x300 up;
/// what lies from `TOP` on is a setting again.
fn flash17<const TOP: usize>(m: &mut Memory, out: bool, b: &mut [u8]) -> See {
    const LEN: usize = 17;
    let flash = |f: &[u8]| f.len() >= LEN && matches!(f[1], 7 | 8);
    let addr = |f: &[u8]| (f[3] as usize) << 8 | f[4] as usize;
    let private = |f: &[u8]| flash(f) && (0x300..TOP).contains(&(addr(f) + (f[5] as usize).max(1) - 1));
    if b.len() < LEN || b[0] != 8 {
        return See::Head(2);
    }
    match b[1] {
        3 | 4 => return See::Safe,
        7 | 8 if out => {
            if private(b) {
                m.touched = Some(Instant::now());
                return See::Head(6);
            }
        }
        7 | 8 => {
            // an answer that does not repeat the address of the latest request may belong to an earlier one
            let echo = flash(&m.last) && m.last[1] == b[1] && addr(&m.last) == addr(b);
            if private(b) || !echo && (private(&m.last) || m.touched.is_some_and(|t| t.elapsed() < LATE)) {
                return See::Head(6);
            }
        }
        // who are you: a random challenge out; CID / MID and the connection back, then a number of this one mouse
        1 => {
            blank_sealed(b, 6..10);
            if !out {
                blank_sealed(b, 13..16);
            }
        }
        0x10 if !out => blank_sealed(b, 8..16),
        _ => {}
    }
    See::Show
}

/// Feature report 0: `00 cmd ..`. An answer does not say what it answers, so the latest request decides.
fn spiritpro8k(m: &mut Memory, out: bool, b: &mut [u8]) -> See {
    by_request(m, out, b, &[0x96, 0x16, 0x83, 0x03], &[0xF6, 0xF7, 0xFC])
}

/// `00 cmd ..` with answers that do not repeat it. `between`: frames that do not end the request before them.
fn by_request(m: &mut Memory, out: bool, b: &[u8], hide: &[u8], between: &[u8]) -> See {
    if out {
        let see = at_is(b, 1, hide, 2);
        match see {
            See::Head(_) => m.touched = Some(Instant::now()),
            _ if !b.get(1).is_some_and(|c| between.contains(c)) => m.touched = None,
            _ => {}
        }
        return see;
    }
    if m.touched.is_some() { See::Head(0) } else { See::Show }
}

/// `06 len device 05 5B len len cmd cmd payload`: the device lists hold ten bytes per device, its address among them.
fn am35(m: &mut Memory, out: bool, b: &mut [u8]) -> See {
    let cmd = |b: &[u8]| (matches!(b.get(3), Some(0x05 | 0x15)) && b.len() > 9).then(|| u16::from_le_bytes([b[7], b[8]]));
    let list = |c: Option<u16>| matches!(c, Some(0x2C94 | 0x2C96));
    if out {
        return See::Show;
    }
    if list(cmd(b)) {
        // the driver looks at the first byte and at byte 7 of each entry
        for i in 10..b.len() {
            if (i - 10) % 10 != 6 {
                b[i] = 0;
            }
        }
        return See::Show;
    }
    if list(cmd(&m.last)) { See::Head(3) } else { See::Show } // the rest of a long list
}

/// Where RAWM's identity JSON stands between two reports.
#[derive(Default)]
struct Json {
    depth: u32,
    text: bool,
    escape: bool,
    value: bool,
    key: Vec<u8>,
}

/// `00 [C0|channel] 80|len data`: the answer is a JSON record with short keys. The values of keys we do not read could be
/// anything, so their characters are replaced (still valid JSON).
fn rawm(m: &mut Memory, out: bool, b: &mut [u8]) -> See {
    const KNOWN: [&str; 26] = [
        "revision", "r", "battery", "chr", "cpi", "polling", "cpi_l", "pm", "dn", "lod", "kd", "ms", "at", "as", "rctrl", "wired",
        "sst", "gm", "light", "cpi_l_c", "ob", "top", "bl", "atp", "ocs", "crc",
    ];
    let mut at = (b.first() == Some(&0)) as usize;
    if b.get(at).is_some_and(|x| x & 0xC0 == 0xC0) {
        at += 1;
    }
    let Some(len) = b.get(at).filter(|&&x| x & 0xC0 == 0x80).map(|x| (x & 0x3F) as usize) else { return See::Head(2) };
    let end = (at + 1 + len).min(b.len());
    blank(b, end..usize::MAX);
    let data = &mut b[at + 1..end];
    if out {
        m.json = Json::default();
        if data.len() == 13 && data[..3] == [1, 13, 3] {
            data[5..].fill(0); // the status query carries the time
        }
        return See::Show;
    }
    let j = &mut m.json;
    for c in data {
        let hide = j.depth > 0 && j.value && !KNOWN.iter().any(|k| k.as_bytes() == j.key);
        if j.text {
            match *c {
                b'"' if !j.escape => j.text = false,
                x => {
                    j.escape = x == b'\\' && !j.escape;
                    if !j.value {
                        j.key.push(x);
                    } else if hide {
                        *c = b'x';
                    }
                }
            }
            continue;
        }
        match *c {
            b'"' => j.text = true,
            b'{' | b'[' => {
                // in front of the record: a binary header, no brackets but by chance
                j.depth += 1;
                if j.depth == 1 {
                    j.key.clear();
                }
            }
            b'}' | b']' => {
                j.depth = j.depth.saturating_sub(1);
                if j.depth == 0 {
                    *j = Json::default();
                }
            }
            b':' if j.depth == 1 => j.value = true,
            b',' if j.depth == 1 => (j.value, j.key) = (false, Vec::new()),
            b'0'..=b'9' if hide => *c = b'1',
            _ => {}
        }
    }
    See::Show
}

/// HID++: `10|11 device feature function|sw data`. Feature indexes differ per mouse, so they are learned from its
/// answers to getFeature; an index nobody explained stays hidden.
fn logitech(m: &mut Memory, out: bool, b: &mut [u8]) -> See {
    const PROFILE_NAME: std::ops::Range<usize> = 0xA0..0xD0;
    if b.len() < 7 {
        return See::Head(1);
    }
    let (ix, fi, func) = (b[1], b[2], b[3] >> 4);
    if !out && matches!(fi, 0x8F | 0xFF) {
        return See::Safe; // an error: codes only
    }
    let asked = m.last.len() >= 7 && m.last[1] == ix && m.last[2] == fi && m.last[3] == b[3];
    if fi == 0 {
        match func {
            0 if !out && asked && b[4] != 0 => {
                m.features.insert((ix, b[4]), u16::from_be_bytes([m.last[4], m.last[5]]));
            }
            1 => b[6] = 0, // ping: a counter, sent back as it came
            _ => {}
        }
        return See::Safe;
    }
    match m.features.get(&(ix, fi)) {
        None => See::Head(4),
        Some(0x0003) => {
            if !out {
                blank(b, 5..9);
            }
            See::Show
        }
        Some(0x8100) => match (func, out) {
            (7, _) => See::Head(4),
            (5, false) => {
                if !asked || b.len() < 20 {
                    return See::Head(4);
                }
                let (sector, from) = (m.last[5], u16::from_be_bytes([m.last[6], m.last[7]]) as usize);
                if sector == 0 {
                    // the directory: [sector, enabled] of every profile
                    m.profiles.extend(b[4..20].chunks_exact(4).filter(|e| e[0] == 0 && e[1] != 0).map(|e| e[1]));
                    return See::Show;
                }
                if !m.profiles.contains(&sector) {
                    return See::Head(4); // a macro
                }
                if from == 0 {
                    m.sector.clear();
                }
                let len = m.sector_len;
                let whole = m.sector.len() >= from; // no gap before this piece
                if whole {
                    m.sector.truncate(from);
                    m.sector.extend_from_slice(&b[4..20]);
                }
                for i in from..from + 16 {
                    if PROFILE_NAME.contains(&i) {
                        b[4 + i - from] = 0;
                    }
                }
                // the last two bytes are a CRC over the name too: made to fit the zeros
                if len >= 2 && from + 16 == len {
                    let ok = whole && crc16(&m.sector[..len - 2]).to_be_bytes() == m.sector[len - 2..];
                    let mut shown = std::mem::take(&mut m.sector);
                    blank(&mut shown, PROFILE_NAME);
                    let crc = if ok { crc16(&shown[..len - 2]).to_be_bytes() } else { [0, 0] };
                    b[18..20].copy_from_slice(&crc);
                }
                See::Show
            }
            (f, _) => {
                if f == 0 && !out {
                    m.sector_len = u16::from_be_bytes([b[11.min(b.len() - 2)], b[12.min(b.len() - 1)]]) as usize;
                }
                See::Safe
            }
        },
        Some(_) => See::Show,
    }
}

/// CRC-16/CCITT-FALSE.
fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0xFFFF, |crc, &x| (0..8).fold(crc ^ (x as u16) << 8, |c, _| if c & 0x8000 != 0 { c << 1 ^ 0x1021 } else { c << 1 }))
}

/// Bytes of `request` that are different every time and come back in the answer: (in the request, in the answer).
#[cfg(test)]
pub fn echoed(driver: &str, request: &[u8]) -> Option<(usize, usize)> {
    (module(driver) == Some("logitech") && request.len() > 6 && request[2] == 0 && request[3] >> 4 == 1).then_some((6, 6))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ATK: &str = "wispmouse::driver::compx_brands::CompxBrand";
    const LOGI: &str = "wispmouse::driver::logitech::Logitech";

    fn see(driver: &str, m: &mut Memory, out: bool, b: &[u8]) -> (See, Vec<u8>) {
        let mut b = b.to_vec();
        (look(driver, m, out, &mut b), b)
    }

    #[test]
    fn every_driver_has_a_rule() {
        for d in super::super::all() {
            assert!(rule(d.type_name()).is_some(), "{} ({}) belum ada di driver/privacy.rs", d.caps().id, d.type_name());
        }
        // one rule per module, and a driver without one shows nothing
        let mut names: Vec<_> = RULES.iter().flat_map(|r| r.modules).collect();
        let n = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), n);
        assert_eq!(see("wispmouse::driver::new_brand::New", &mut Memory::default(), true, &[1, 2, 3]).0, See::Head(0));
        assert_eq!(module("a::driver::budget::Engine<a::driver::holtek::Venus>"), Some("holtek"));
    }

    fn compx(cmd: u8, addr: usize, data: &[u8]) -> Vec<u8> {
        let mut f = vec![8, cmd, 0, (addr >> 8) as u8, addr as u8, data.len() as u8];
        f.extend(data);
        f.resize(16, 0);
        f.push(f.iter().fold(0x55u8, |a, b| a.wrapping_sub(*b)));
        f
    }

    #[test]
    fn compx_macros_and_the_unique_number_are_hidden() {
        for driver in [ATK, "wispmouse::driver::rexus::Rexus", "wispmouse::driver::inno::Inno"] {
            let m = &mut Memory::default();
            assert_eq!(see(driver, m, true, &compx(8, 0x0C, &[0; 4])).0, See::Show);
            assert_eq!(see(driver, m, false, &compx(8, 0x0C, &[31, 31, 0, 23])).0, See::Show);
            // a piece that only ends in the macro memory too
            for a in [0x300, 0x2FA, 0x47A, 0x1400] {
                assert_eq!(see(driver, m, true, &compx(8, a, &[0; 10])).0, See::Head(6), "{a:x}");
                assert_eq!(see(driver, m, false, &compx(8, a, b"SecretName")).0, See::Head(6), "{a:x}");
                assert_eq!(see(driver, m, true, &compx(7, a, b"SecretName")).0, See::Head(6), "{a:x}");
            }
            // a late macro answer without an address, after the next request
            see(driver, m, true, &compx(8, 0x0C, &[0; 4]));
            assert_eq!(see(driver, m, false, &compx(8, 0, b"SecretName")).0, See::Head(6));
        }
        let m = &mut Memory::default();
        assert_eq!(see(ATK, m, false, &compx(0x10, 0, &[2, 83, 1, 2, 3, 4, 5, 6])), (See::Show, compx(0x10, 0, &[2, 83, 0, 0, 0, 0, 0, 0])));
        // the 3955 DPI rows behind the macros
        assert_eq!(see(ATK, m, true, &compx(8, 6912, &[0; 6])).0, See::Show);
        // the connection type (it says which polling rates there are) stays
        assert_eq!(see(ATK, m, false, &compx(1, 0, &[9, 9, 9, 9, 2, 83, 4, 1, 2, 3])).1, compx(1, 0, &[0, 0, 0, 0, 2, 83, 4, 0, 0, 0]));
        assert_eq!(see("x::driver::jm03::T", m, false, &compx(1, 0, &[9, 8, 7, 6, 2, 83, 4, 1, 2, 3])).1, compx(1, 0, &[9, 8, 7, 6, 2, 83, 4, 0, 0, 0]));
        // the challenge is random
        assert_eq!(see(ATK, m, true, &compx(1, 0, &[9, 8, 7, 6, 0, 0, 0, 0])).1, compx(1, 0, &[0; 8]));
    }

    #[test]
    fn rawm_shows_only_known_json_values() {
        let (d, m) = ("x::driver::rawm::Rawm", &mut Memory::default());
        let q = see(d, m, true, &[0, 0x8D, 1, 13, 3, 0, 0, 9, 9, 9, 9, 9, 9, 9, 9, 0]).1;
        assert_eq!(q, [0, 0x8D, 1, 13, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let json = br#"{"battery":80,"sn":"A1\"B2C3","dn":"ES21Pro","uid":[12,"zz"],"cpi":800}"#;
        let mut got = Vec::new();
        for c in json.chunks(9) {
            let mut f = vec![0, 0x80 | c.len() as u8];
            f.extend(c);
            f.resize(65, 7); // what lies behind the payload is left over from before
            let (s, b) = see(d, m, false, &f);
            assert_eq!((s, b[2 + c.len()..].iter().all(|&x| x == 0)), (See::Show, true));
            got.extend(&b[2..2 + c.len()]);
        }
        assert_eq!(String::from_utf8(got).unwrap(), r#"{"battery":80,"sn":"xxxxxxxx","dn":"ES21Pro","uid":[11,"xx"],"cpi":800}"#);
    }

    fn hidpp(fi: u8, func: u8, data: &[u8]) -> Vec<u8> {
        let mut f = vec![0x11, 1, fi, func << 4 | 0xA];
        f.extend(data);
        f.resize(20, 0);
        f
    }

    #[test]
    fn logitech_names_macros_and_unit_ids_are_hidden() {
        let m = &mut Memory::default();
        let mut ask = |q: Vec<u8>, a: Vec<u8>| {
            see(LOGI, m, true, &q);
            see(LOGI, m, false, &a)
        };
        // not learned yet
        assert_eq!(ask(hidpp(9, 5, &[]), hidpp(9, 5, b"Secret")).0, See::Head(4));
        for (id, at) in [(0x0003u16, 2u8), (0x8100, 9), (0x2202, 7)] {
            assert_eq!(ask(hidpp(0, 0, &id.to_be_bytes()), hidpp(0, 0, &[at, 0, 1])).0, See::Safe);
        }
        let (s, b) = ask(hidpp(2, 0, &[]), hidpp(2, 0, &[3, 0xDE, 0xAD, 0xBE, 0xEF, 0, 6, 0x40, 0x93]));
        assert_eq!((s, &b[4..13]), (See::Show, &[3u8, 0, 0, 0, 0, 0, 6, 0x40, 0x93][..]));

        // a profile sector of 256 bytes with a name, its CRC, and a macro sector
        let mut sector = vec![7u8; 254];
        sector[0xA0..0xA0 + 12].copy_from_slice(b"R\0a\0h\0a\0s\0i\0");
        sector.extend(crc16(&sector).to_be_bytes());
        ask(hidpp(9, 0, &[]), hidpp(9, 0, &[1, 4, 1, 5, 1, 11, 16, 1, 0]));
        assert_eq!(ask(hidpp(9, 5, &[0, 0, 0, 0]), hidpp(9, 5, &[0, 1, 1, 0, 0xFF, 0xFF, 0, 0])).0, See::Show);
        let mut got: Vec<u8> = Vec::new();
        for at in (0..256usize).step_by(16) {
            let [hi, lo] = (at as u16).to_be_bytes();
            let (s, b) = ask(hidpp(9, 5, &[0, 1, hi, lo]), hidpp(9, 5, &sector[at..at + 16]));
            assert_eq!(s, See::Show);
            got.extend(&b[4..20]);
            assert_eq!(ask(hidpp(9, 5, &[0, 6, hi, lo]), hidpp(9, 5, &sector[at..at + 16])).0, See::Head(4), "macro sector");
        }
        assert!(got[0xA0..0xD0].iter().all(|&b| b == 0));
        assert_eq!(got[..0xA0], sector[..0xA0]);
        assert_ne!(got[254..], sector[254..], "the CRC knows the name");
        // writes to the memory never show
        assert_eq!(ask(hidpp(9, 7, b"Rahasia"), hidpp(9, 7, &[])).0, See::Head(4));
    }

    #[test]
    fn logitech_profile_still_reads_with_the_name_gone() {
        let m = &mut Memory { features: [((1, 9), 0x8100)].into(), profiles: [1].into(), sector_len: 256, ..Default::default() };
        let mut sector = vec![7u8; 254];
        sector.extend(crc16(&sector).to_be_bytes());
        let mut got = Vec::new();
        for at in (0..256usize).step_by(16) {
            see(LOGI, m, true, &hidpp(9, 5, &[0, 1, 0, at as u8]));
            got.extend(&see(LOGI, m, false, &hidpp(9, 5, &sector[at..at + 16])).1[4..20]);
        }
        assert!(super::super::logitech::crc_ok(&got));
    }

    #[test]
    fn other_macro_memories_are_hidden() {
        let hidden = |module: &str, out: bool, b: &[u8]| {
            let mut m = Memory::default();
            matches!(see(&format!("x::driver::{module}::T"), &mut m, out, b).0, See::Head(_))
        };
        let razer = |class: u8, cmd: u8| {
            let mut f = vec![0u8; 91];
            (f[2], f[6], f[7], f[8]) = (0x1F, 80, class, cmd);
            f
        };
        assert!(hidden("razer", true, &razer(6, 0x0C)) && hidden("razer", false, &razer(6, 0x8C)) && !hidden("razer", false, &razer(4, 0x86)));
        for (m, b, plain) in [
            ("spirit", &[0u8, 0x55, 0x0D, 0, 0, 9, 9, 9][..], &[0u8, 0x55, 0x0E, 0, 0][..]),
            ("noir", &[0, 0x55, 0x0D, 0, 0, 9], &[0, 0x55, 0x08, 0, 0]),
            ("ajazz_yjx", &[0, 0x55, 0x0D, 0, 0, 9], &[0, 0x55, 0x08, 0, 0]),
            ("atlas3315", &[9, 4, 1, 0, 9, 9], &[8, 59, 1, 0]),
            ("vortex_ignix2", &[9, 4, 1, 0, 9, 9], &[8, 59, 1, 0]),
            ("irisv2", &[0, 0x20, 9, 1, 9], &[0, 0x13, 9, 1]),
            ("icarus", &[6, 0x31, 9, 1, 9], &[6, 0x12, 9, 1]),
            ("vortex_x3pro", &[0, 0, 0, 2, 60, 4, 0x83, 0, 1, 9], &[0, 0, 0, 2, 60, 1, 0x81, 0, 1, 9]),
        ] {
            assert!(hidden(m, true, b) && hidden(m, false, b) && !hidden(m, true, plain) && !hidden(m, false, plain), "{m}");
        }
        // Spirit Pro 8K: the answer is known by its request, through the frames in between
        let (d, m) = ("x::driver::spiritpro8k::SpiritPro8k", &mut Memory::default());
        for (out, b, want) in [
            (true, [0, 0x83, 1], See::Head(2)), (true, [0, 0xFC, 0], See::Show), (false, [0, 7, 7], See::Head(0)),
            (true, [0, 0x9F, 1], See::Show), (false, [0, 7, 7], See::Show),
        ] {
            assert_eq!(see(d, m, out, &b).0, want);
        }
        let (d, m) = ("x::driver::steelseries_rival700::Rival700", &mut Memory::default());
        for (out, b, want) in [
            (true, [0, 0x81, 0], See::Head(2)), (false, [0, 0x77, 1], See::Head(0)),
            (true, [0, 0x32, 0], See::Show), (false, [0, 1, 0], See::Show), (true, [0, 0x80, 0], See::Head(2)),
            (true, [0, 0x54, 0], See::Head(2)), (false, [0, 0xFF, 1], See::Head(0)), (true, [0, 0x51, 0], See::Head(2)),
        ] {
            assert_eq!(see(d, m, out, &b).0, want);
        }
        // Corsair: a click without a request leaves no line
        let (d, m) = ("x::driver::corsair::Corsair", &mut Memory::default());
        see(d, m, true, &[0, 8, 2, 1]);
        assert_eq!(see(d, m, false, &[0, 0, 2, 0, 5]).0, See::Show);
        assert_eq!(see(d, m, false, &[0, 0, 2, 1, 0]).0, See::Drop);
    }

    #[test]
    fn blanked_blocks_keep_a_right_checksum() {
        let mut b = vec![9u8; 2053];
        (b[0], b[3]) = (5, b[4..2052].iter().fold(0u8, |a, x| a.wrapping_add(*x)).wrapping_neg());
        let (_, b) = see("x::driver::thermaltake::T", &mut Memory::default(), false, &b);
        assert!(b[20..].iter().all(|&x| x == 0) && b[4..20] == [9; 16]);
        assert_eq!(b[3], super::super::thermaltake::checksum(&b[4..2052]));

        let mut b = vec![4u8; 704];
        let s = (b[..701].iter().map(|&x| x as u32).sum::<u32>() as u16).to_le_bytes();
        b[702..704].copy_from_slice(&s);
        let (_, b) = see("x::driver::ninjutso::T", &mut Memory::default(), false, &b);
        assert_eq!((b[..701].iter().map(|&x| x as u32).sum::<u32>() as u16).to_le_bytes(), b[702..704]);
        assert_eq!(b[36], 0);
    }
}
