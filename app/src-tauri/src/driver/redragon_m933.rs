// Ported from OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: src/redragon/m933-ult.ts, src/drivers/redragon/m933-ult-hid.ts, src/lamzu/atlantis.ts, src/drivers/lamzu-atlantis/hid.ts
//! Redragon M933-ULT: CompX report-8 flash protocol with the OM76 sensor's DPI bands, on the shared Compx vendor id.
//!
//! Only the 2.4 GHz receiver 3554:FB35 is opened, and only after cmd 0x01 answers CID 0x17 / MID 0x2F. The ids are also
//! the Vortex Ignix Xtreme's and the Press Play AERO's, and the cable (3554:FB36) does not answer cmd 0x01, so nothing
//! proven tells what is on it: it is never claimed. Settings: polling to 4000 Hz (never 8000), 5 DPI stages, active
//! stage, lift-off, debounce, motion sync, angle snapping, ripple, sensor performance, sleep. No buttons, macros,
//! profiles, pairing or reset.

use super::budget::{self, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_DONGLE};
use super::{Caps, DpiRange, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Firmware, Settings};

pub const VID: u16 = 0x3554;
pub const PID_RECEIVER: u16 = 0xFB35;
const CID: u8 = 0x17;
const MID: u8 = 0x2F;

const RID: u8 = 8;
const IDENTIFY: u8 = 0x01;
const BATTERY: u8 = 0x04;
const WRITE: u8 = 0x07;
const READ: u8 = 0x08;
const VERSION: u8 = 0x12;
/// The configurator's handshake key.
const HELLO: [u8; 8] = [0x4F, 0x4D, 0x53, 0x01, 0, 0, 0, 0];

const A_RATE: u16 = 0;
const A_COUNT: u16 = 2;
const A_STAGE: u16 = 4;
const A_LOD: u16 = 10;
const A_DPI: u16 = 12;
const A_DEBOUNCE: u16 = 169;
const STAGES: usize = 5;
const DEBOUNCE_MAX: u8 = 15;
/// (extras key, address) of the one-byte fields; the first five are inside the 169..179 block with the debounce.
const PAIRS: &[(&str, u16)] =
    &[("motion_sync", 171), ("sleep", 173), ("angle_snap", 175), ("ripple", 177), ("lod", A_LOD), ("performance", 185)];
static RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const RATE_CODES: [u8; 6] = [8, 4, 2, 1, 16, 32];

/// Sleep in steps of 10 s: the configurator's list and the 3 minutes seen on hardware.
const SLEEP: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (30, "5 mnt"), (60, "10 mnt"), (180, "30 mnt")];
static EXTRAS: [Extra; 6] = [
    Extra { key: "lod", label: "Lift-off distance", options: &[(1, "1 mm"), (2, "2 mm")] },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
];
static RANGES: [DpiRange; 3] = [
    DpiRange { min: 10, max: 10000, step: 10 },
    DpiRange { min: 10100, max: 30000, step: 100 },
    DpiRange { min: 30200, max: 45000, step: 200 },
];
const IDS: &[(u16, u16)] = &[(VID, PID_RECEIVER)];

pub static CAPS: Caps = Caps {
    id: "redragon-m933",
    name: "Redragon M933-ULT",
    models: &["Redragon M933-ULT"],
    verified: false,
    settings: true,
    dpi_min: 10,
    dpi_max: 45000,
    dpi_step: 10,
    rates_hz: &RATES_HZ,
    debounce_max: DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &RANGES,
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: IDS,
};

pub(super) fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(RID, |a, x| a.wrapping_add(*x)))
}

/// The 16 bytes after the report id.
pub(super) fn frame(cmd: u8, addr: u16, len: u8, data: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; 16];
    f[0] = cmd;
    f[2..4].copy_from_slice(&addr.to_be_bytes());
    f[4] = len;
    f[5..5 + data.len()].copy_from_slice(data);
    f[15] = check(&f[..15]);
    f
}

/// A value with its check byte, as every flash field is stored.
pub(super) fn sealed(v: &[u8]) -> Vec<u8> {
    let mut out = v.to_vec();
    out.push(0x55u8.wrapping_sub(v.iter().fold(0u8, |a, x| a.wrapping_add(*x))));
    out
}

fn write_ok(addr: u16, d: &[u8]) -> bool {
    let n = d.len();
    if n < 2 || sealed(&d[..n - 1]) != d {
        return false;
    }
    let v = d[0];
    match (addr, n) {
        (A_RATE, 2) => RATE_CODES.contains(&v),
        (A_STAGE, 2) => (v as usize) < STAGES,
        (A_LOD, 2) => v == 1 || v == 2,
        (A_DEBOUNCE, 2) => v <= DEBOUNCE_MAX,
        (173, 2) => SLEEP.iter().any(|s| s.0 == v as u16),
        (171 | 175 | 177 | 185, 2) => v <= 1,
        (_, 4) => (A_DPI..A_DPI + 4 * STAGES as u16).contains(&addr) && (addr - A_DPI) % 4 == 0 && decode_dpi(d).is_some(),
        _ => false,
    }
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(RID, f) = x else { return false };
    if f.len() != 16 || f[1] != 0 || f[15] != check(&f[..15]) {
        return false;
    }
    let (addr, len) = (u16::from_be_bytes([f[2], f[3]]), f[4] as usize);
    let zero_from = |i: usize| f[i..15].iter().all(|&b| b == 0);
    match f[0] {
        IDENTIFY => addr == 0 && len == 8 && f[5..13] == HELLO && zero_from(13),
        BATTERY | VERSION => addr == 0 && len == 0 && zero_from(5),
        READ => (1..=10).contains(&len) && (addr as usize) + len <= 187 && zero_from(5),
        WRITE => len <= 10 && zero_from(5 + len) && write_ok(addr, &f[5..5 + len]),
        _ => false,
    }
}

/// OM76 record `[x, y, flags, check]`: each nibble of `flags` is (two high bits, band).
fn decode_dpi(r: &[u8]) -> Option<u16> {
    if r.len() < 4 || sealed(&r[..3]) != r[..4] {
        return None;
    }
    let axis = |low: u8, nibble: u8| -> Option<u16> {
        let raw = ((nibble >> 2) as u16) << 8 | low as u16;
        match nibble & 3 {
            0 if raw <= 999 => Some((raw + 1) * 10),
            2 if (101..=300).contains(&raw) => Some(raw * 100),
            3 if (151..=225).contains(&raw) => Some(raw * 200),
            _ => None,
        }
    };
    let x = axis(r[0], r[2] & 0x0F)?;
    axis(r[1], r[2] >> 4)?;
    Some(x)
}

/// x = y, `dpi` already checked against `RANGES`.
fn encode_dpi(dpi: u16) -> Vec<u8> {
    let (raw, band) = match dpi {
        0..=10000 => (dpi / 10 - 1, 0),
        10001..=30000 => (dpi / 100, 2),
        _ => (dpi / 200, 3),
    };
    let nibble = ((raw >> 8) as u8) << 2 | band;
    sealed(&[raw as u8, raw as u8, nibble | nibble << 4])
}

/// The 17-byte reply to `f`.
pub(super) fn ask(l: &mut dyn Link, f: Vec<u8>) -> Result<Vec<u8>, String> {
    let (cmd, a, b) = (f[0], f[2], f[3]);
    l.drain()?;
    l.send(&Xfer::Output(RID, f))?;
    let r = budget::wait_for(l, 500, |r| {
        r.len() >= 17 && r[0] == RID && r[1] == cmd && r[16] == check(&r[1..16]) && (!matches!(cmd, READ | WRITE) || r[3..5] == [a, b])
    })?;
    if r[2] != 0 {
        return Err(format!("mouse menolak perintah 0x{cmd:02X}"));
    }
    Ok(r)
}

/// The paired mouse is the M933-ULT (asked before every read and write: a receiver can be paired again).
fn is_m933(l: &mut dyn Link) -> bool {
    ask(l, frame(IDENTIFY, 0, 8, &HELLO)).is_ok_and(|r| r[10] == CID && r[11] == MID)
}

fn flash(l: &mut dyn Link, addr: u16, len: u8) -> Result<Vec<u8>, String> {
    Ok(ask(l, frame(READ, addr, len, &[]))?[6..6 + len as usize].to_vec())
}

fn put(l: &mut dyn Link, addr: u16, data: &[u8]) -> Result<(), String> {
    ask(l, frame(WRITE, addr, data.len() as u8, data)).map(|_| ())
}

fn field(b: &[u8], at: usize) -> Result<u8, String> {
    let p = &b[at..at + 2];
    (sealed(&p[..1]) == p).then_some(p[0]).ok_or_else(|| "isi memori mouse tidak valid".into())
}

pub struct M933;

static SPEC: Spec = Spec {
    brand: "Redragon",
    pages: &[(VID, 0xFF02, Some(2))],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

impl Proto for M933 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, _listed: bool) -> Option<Ident> {
        if (vid, pid) != (VID, PID_RECEIVER) || !is_m933(l) {
            return None;
        }
        Some(Ident { model: "Redragon M933-ULT".into(), caps: &CAPS, known: true, mode: MODE_DONGLE, cable: false })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        if !is_m933(l) {
            return Err("mouse tidak menjawab (tidur?)".into());
        }
        let head = flash(l, A_RATE, 6)?;
        let count = field(&head, A_COUNT as usize)?;
        let active = field(&head, A_STAGE as usize)?;
        if !(1..=STAGES as u8).contains(&count) || active >= count {
            return Err("stage DPI di mouse tidak valid".into());
        }
        let mut rows = flash(l, A_DPI, 10)?;
        rows.extend(flash(l, A_DPI + 10, 10)?);
        let mut dpi = [0u16; 8];
        for (n, d) in dpi.iter_mut().enumerate().take(STAGES) {
            match decode_dpi(&rows[4 * n..4 * n + 4]) {
                Some(v) => *d = v,
                None if n >= count as usize => {}
                None => return Err(format!("DPI stage {} tidak bisa dibaca", n + 1)),
            }
        }
        let block = flash(l, A_DEBOUNCE, 10)?;
        let mut extras = std::collections::BTreeMap::new();
        for &(key, addr) in PAIRS {
            let v = if (A_DEBOUNCE..A_DEBOUNCE + 10).contains(&addr) {
                field(&block, (addr - A_DEBOUNCE) as usize)
            } else {
                field(&flash(l, addr, 2)?, 0)
            };
            let Ok(v) = v else { continue };
            if EXTRAS.iter().any(|x| x.key == key && x.options.iter().any(|o| o.0 == v as u16)) {
                extras.insert(key.to_string(), v as u16);
            }
        }
        let rate = field(&head, A_RATE as usize)?;
        Ok(Settings {
            dpi,
            dpi_count: count,
            active_stage: active + 1,
            rate_idx: RATE_CODES.iter().position(|&c| c == rate).map_or(KEEP, |i| i as u8 + 1),
            scroll_reversed: false,
            debounce_ms: field(&block, 0)?,
            extras,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if !is_m933(l) {
            return Err("mouse tidak menjawab (tidur?)".into());
        }
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
            let code = RATE_CODES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            put(l, A_RATE, &sealed(&[*code]))?;
        }
        for n in 0..new.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                put(l, A_DPI + 4 * n as u16, &encode_dpi(new.dpi[n]))?;
            }
        }
        if new.active_stage != cur.active_stage {
            put(l, A_STAGE, &sealed(&[new.active_stage - 1]))?;
        }
        if new.debounce_ms != cur.debounce_ms {
            put(l, A_DEBOUNCE, &sealed(&[new.debounce_ms]))?;
        }
        for &(key, addr) in PAIRS {
            match new.extras.get(key) {
                Some(&v) if cur.extras.get(key) != Some(&v) => put(l, addr, &sealed(&[v as u8]))?,
                _ => {}
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = ask(l, frame(BATTERY, 0, 0, &[])).ok()?;
        (r[6] <= 100).then(|| Battery { percent: Some(r[6]), charging: r[7] == 1 })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = ask(l, frame(VERSION, 0, 0, &[])).ok()?;
        Some(Firmware {
            name: "Redragon M933-ULT".into(),
            receiver: String::new(),
            mouse: format!("{}.{:02x}", r[6], r[7]),
            model: "Redragon M933-ULT".into(),
            max_dpi: CAPS.dpi_max,
        })
    }
}

pub fn m933() -> Engine<M933> {
    Engine::new(M933)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{testkit, Sim};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    /// A receiver with a flash image: (cid, mid) answered, every write applied.
    fn sim(cid: u8, mid: u8) -> (Sim, Arc<Mutex<[u8; 192]>>) {
        let mut img = [0u8; 192];
        let mut set = |a: usize, v: &[u8]| {
            let s = sealed(v);
            img[a..a + s.len()].copy_from_slice(&s);
        };
        for (a, v) in [(0, 1), (2, 5), (4, 1), (10, 1), (169, 8), (171, 1), (173, 18), (175, 0), (177, 0), (185, 1)] {
            set(a, &[v]);
        }
        for (n, d) in [400u16, 800, 1600, 3200, 26000].iter().enumerate() {
            img[12 + 4 * n..16 + 4 * n].copy_from_slice(&encode_dpi(*d));
        }
        let img = Arc::new(Mutex::new(img));
        let (flash, mut s) = (img.clone(), Sim::new(allowed));
        s.on_send = Box::new(move |x, q| {
            let f = x.data();
            let (addr, len) = (u16::from_be_bytes([f[2], f[3]]) as usize, f[4] as usize);
            let mut r = [0u8; 17];
            r[0] = RID;
            r[1] = f[0];
            r[3..6].copy_from_slice(&f[2..5]);
            let mut m = flash.lock().unwrap();
            match f[0] {
                IDENTIFY => (r[10], r[11]) = (cid, mid),
                BATTERY => (r[6], r[7]) = (60, 0),
                VERSION => (r[6], r[7]) = (2, 0x11),
                READ => r[6..6 + len].copy_from_slice(&m[addr..addr + len]),
                WRITE => m[addr..addr + len].copy_from_slice(&f[5..5 + len]),
                _ => return,
            }
            r[16] = check(&r[1..16]);
            q.push_back(r.to_vec());
        });
        (s, img)
    }

    /// Records from the hardware round trips in docs/redragon-m933-ult.md (OpenMouse).
    #[test]
    fn dpi_records_match_the_captures() {
        for (dpi, r) in [
            (10, [0x00u8, 0x00, 0x00, 0x55]),
            (3200, [0x3F, 0x3F, 0x44, 0x93]),
            (10000, [0xE7, 0xE7, 0xCC, 0xBB]),
            (10100, [0x65, 0x65, 0x22, 0x69]),
            (30000, [0x2C, 0x2C, 0x66, 0x97]),
            (30200, [0x97, 0x97, 0x33, 0xF4]),
            (45000, [0xE1, 0xE1, 0x33, 0x60]),
        ] {
            assert_eq!(encode_dpi(dpi), r, "{dpi}");
            assert_eq!(decode_dpi(&r), Some(dpi));
        }
    }

    #[test]
    fn only_cid_17_mid_2f_on_the_receiver_is_opened() {
        let (mut s, _) = sim(CID, MID);
        assert!(M933.identify(&mut s, VID, PID_RECEIVER, "", true).is_some());
        // the cable is never asked
        let sent = s.sent.len();
        assert!(M933.identify(&mut s, VID, 0xFB36, "", true).is_none());
        assert_eq!(s.sent.len(), sent);
        // Ignix Xtreme on the same ids
        let (mut s, _) = sim(0x7C, 6);
        assert!(M933.identify(&mut s, VID, PID_RECEIVER, "", true).is_none());
        assert!(s.sent.iter().all(|x| x.data()[0] == IDENTIFY));
    }

    #[test]
    fn settings_are_read_and_written() {
        let (s, img) = sim(CID, MID);
        let mut e = m933();
        e.sim = Some(s);
        e.set_ident(testkit::ident("Redragon M933-ULT", &CAPS, true));
        let (cx, st) = testkit::ctx();
        e.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((new.dpi[..5].to_vec(), new.active_stage, new.rate_idx, new.debounce_ms), (vec![400, 800, 1600, 3200, 26000], 2, 4, 8));
        assert_eq!(new.extras.get("sleep"), Some(&18));
        new.dpi[1] = 45000;
        new.active_stage = 3;
        new.rate_idx = 6;
        new.debounce_ms = 10;
        new.extras.insert("lod".into(), 2);
        e.apply_settings(&cx, new).unwrap();
        let m = img.lock().unwrap();
        assert_eq!((m[0], m[4], m[10], m[169]), (32, 2, 2, 10));
        assert_eq!(&m[16..20], &[0xE1, 0xE1, 0x33, 0x60]);
    }

    #[test]
    fn whitelist_and_caps() {
        assert!(!allowed(&Xfer::Output(8, frame(0x09, 0, 0, &[])))); // factory reset
        assert!(!allowed(&Xfer::Output(8, frame(WRITE, 0, 2, &sealed(&[64]))))); // 8000 Hz
        assert!(!allowed(&Xfer::Output(8, frame(WRITE, A_COUNT, 2, &sealed(&[3])))));
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000) && !CAPS.verified && !CAPS.buttons);
    }
}
