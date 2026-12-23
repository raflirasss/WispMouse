// Ported from OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: src/drivers/attackshark/compx-hid.ts, src/drivers/scyrox/hid.ts, src/scyrox/index.ts, src/drivers/lamzu-atlantis/hid.ts, src/lamzu/atlantis.ts
//! Attack Shark V2 Air (PAW3955): CompX report-8 flash protocol, 3554:F515 cable / 3554:F517 receiver.
//!
//! The ids are also the Vortex Ignix Xtreme's: a mouse is opened only when cmd 0x01 answers CID 0x7C / MID 0x13
//! (seen on both paths). Settings: polling to 4000 Hz (never 8000), 5 DPI stages (6-byte records at flash 6912),
//! active stage, lift-off, debounce, motion sync, angle snapping, ripple, competitive mode, LP / HP sensor mode and
//! the receiver's three lights (receiver only), 20K FPS, sleep, DPI light. No long range, pairing, reset, buttons,
//! macros or profiles.

use super::budget::{self, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::redragon_m933::{ask, check, frame, sealed};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Firmware, Settings};

pub const VID: u16 = 0x3554;
pub const PID_CABLE: u16 = 0xF515;
pub const PID_RECEIVER: u16 = 0xF517;
const CID: u8 = 0x7C;
const MID: u8 = 0x13;

const RID: u8 = 8;
const IDENTIFY: u8 = 0x01;
const BATTERY: u8 = 0x04;
const WRITE: u8 = 0x07;
const READ: u8 = 0x08;
const VERSION: u8 = 0x12;
const LED_SET: u8 = 0x2C;
const LED_GET: u8 = 0x2D;
const HELLO: [u8; 8] = [0x4F, 0x4D, 0x53, 0x01, 0, 0, 0, 0];

const A_RATE: u16 = 0;
const A_COUNT: u16 = 2;
const A_STAGE: u16 = 4;
const A_LOD: u16 = 10;
const A_LIGHT_MODE: u16 = 0x4C;
const A_LIGHT_BRIGHT: u16 = 0x4E;
const A_LIGHT_SPEED: u16 = 0x50;
const A_LIGHT_ON: u16 = 0x52;
const A_DEBOUNCE: u16 = 169;
const A_SLEEP: u16 = 173;
const A_PERF_TIME: u16 = 183;
const A_SENSOR: u16 = 185;
const A_FPS20K: u16 = 225;
const A_DPI: u16 = 6912;
const ROW: u16 = 6;
const STAGES: usize = 5;
const DEBOUNCE_MAX: u8 = 15;
/// From here the record stores half the value (band flag 1).
const HALVED: u16 = 42002;
/// (extras key, address) of the one-byte fields written as they are.
const PAIRS: &[(&str, u16)] = &[
    ("lod", A_LOD),
    ("motion_sync", 171),
    ("angle_snap", 175),
    ("ripple", 177),
    ("performance", 181),
    ("sensor_mode", A_SENSOR),
    ("fps20k", A_FPS20K),
    ("sleep", A_SLEEP),
    ("light_brightness", A_LIGHT_BRIGHT),
    ("light_speed", A_LIGHT_SPEED),
];
const LED_KEYS: [&str; 3] = ["rx_led1", "rx_led2", "rx_led3"];
/// DPI light brightness 1..10 as stored.
const BRIGHT: [u8; 10] = [0x10, 0x1E, 0x3C, 0x5A, 0x80, 0x96, 0xB4, 0xD2, 0xE6, 0xFF];
static RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const RATE_CODES: [u8; 6] = [8, 4, 2, 1, 16, 32];

const SLEEP: &[(u16, &str)] = &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (30, "5 mnt"), (60, "10 mnt"), (180, "30 mnt")];
const RX_LED: &[(u16, &str)] = &[(0, "Mati"), (1, "Kualitas koneksi"), (2, "Baterai"), (3, "Polling rate")];
const LEVELS: &[(u16, &str)] =
    &[(1, "1"), (2, "2"), (3, "3"), (4, "4"), (5, "5"), (6, "6"), (7, "7"), (8, "8"), (9, "9"), (10, "10")];
static EXTRAS: [Extra; 14] = [
    Extra { key: "lod", label: "Lift-off distance", options: &[(1, "0,7 mm"), (2, "0,9 mm"), (3, "1,2 mm"), (4, "1,4 mm"), (5, "1,6 mm")] },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "performance", label: "Mode kompetitif", options: TOGGLE },
    Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
    Extra { key: "fps20k", label: "Pemindaian 20K FPS", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
    Extra { key: "light_mode", label: "Lampu DPI", options: &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")] },
    Extra { key: "light_brightness", label: "Kecerahan lampu DPI", options: LEVELS },
    Extra { key: "light_speed", label: "Kecepatan lampu DPI", options: LEVELS.split_at(5).0 },
    Extra { key: "rx_led1", label: "Lampu receiver 1", options: RX_LED },
    Extra { key: "rx_led2", label: "Lampu receiver 2", options: RX_LED },
    Extra { key: "rx_led3", label: "Lampu receiver 3", options: RX_LED },
];
const IDS: &[(u16, u16)] = &[(VID, PID_CABLE), (VID, PID_RECEIVER)];

pub static CAPS: Caps = Caps {
    id: "attackshark-v2air",
    name: "Attack Shark V2 Air",
    models: &["Attack Shark V2 Air"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 60000,
    dpi_step: 2,
    rates_hz: &RATES_HZ,
    debounce_max: DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &[],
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

/// `[xLo, xHi, yLo, yHi, flags, check]`, value = dpi / multiplier - 1; each flags nibble is (two high bits, band).
fn decode_dpi(r: &[u8]) -> Option<u16> {
    if r.len() < 6 || sealed(&r[..5]) != r[..6] {
        return None;
    }
    let mult = 1u32 << (r[4] & 1) << ((r[4] >> 1) & 1);
    let v = ((((r[4] >> 2) & 3) as u32) << 16 | (r[1] as u32) << 8 | r[0] as u32) + 1;
    u16::try_from(v * mult).ok().filter(|d| (50..=CAPS.dpi_max).contains(d))
}

fn encode_dpi(dpi: u16) -> Vec<u8> {
    let (mult, band) = if dpi >= HALVED { (2, 1u8) } else { (1, 0) };
    let v = dpi / mult - 1;
    let [lo, hi] = v.to_le_bytes();
    sealed(&[lo, hi, lo, hi, band | band << 4])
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
        (A_LOD, 2) => (1..=5).contains(&v),
        (A_DEBOUNCE, 2) => v <= DEBOUNCE_MAX,
        (A_SLEEP | A_PERF_TIME, 2) => SLEEP.iter().any(|s| s.0 == v as u16),
        (171 | 175 | 177 | 181 | A_SENSOR | A_FPS20K | A_LIGHT_ON, 2) => v <= 1,
        (A_LIGHT_MODE, 2) => v == 1 || v == 2,
        (A_LIGHT_BRIGHT, 2) => BRIGHT.contains(&v),
        (A_LIGHT_SPEED, 2) => (1..=5).contains(&v),
        (_, 6) => (A_DPI..A_DPI + ROW * STAGES as u16).contains(&addr) && (addr - A_DPI) % ROW == 0 && decode_dpi(d).is_some(),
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
        BATTERY | VERSION | LED_GET => addr == 0 && len == 0 && zero_from(5),
        LED_SET => addr == 0 && len == 10 && f[5..8].iter().all(|&m| m <= 3) && zero_from(8),
        READ => {
            let end = addr as usize + len;
            let inside = |a: u16, b: u16| addr >= a && end <= b as usize;
            (1..=10).contains(&len) && zero_from(5) && (inside(0, 187) || inside(A_FPS20K, A_FPS20K + 2) || inside(A_DPI, A_DPI + ROW * STAGES as u16))
        }
        WRITE => len <= 10 && zero_from(5 + len) && write_ok(addr, &f[5..5 + len]),
        _ => false,
    }
}

fn is_v2air(l: &mut dyn Link) -> bool {
    ask(l, frame(IDENTIFY, 0, 8, &HELLO)).is_ok_and(|r| r[10] == CID && r[11] == MID)
}

fn flash(l: &mut dyn Link, addr: u16, len: u8) -> Result<Vec<u8>, String> {
    Ok(ask(l, frame(READ, addr, len, &[]))?[6..6 + len as usize].to_vec())
}

fn put(l: &mut dyn Link, addr: u16, data: &[u8]) -> Result<(), String> {
    ask(l, frame(WRITE, addr, data.len() as u8, data)).map(|_| ())
}

/// The value of a sealed one-byte field at `at` of `b`.
fn field(b: &[u8], at: usize) -> Option<u8> {
    let p = b.get(at..at + 2)?;
    (sealed(&p[..1]) == p).then_some(p[0])
}

fn rx_leds(l: &mut dyn Link) -> Option<[u8; 3]> {
    let r = ask(l, frame(LED_GET, 0, 0, &[])).ok()?;
    let m = [r[6], r[7], r[8]];
    m.iter().all(|&v| v <= 3).then_some(m)
}

#[derive(Default)]
pub struct V2Air {
    receiver: bool,
}

static SPEC: Spec = Spec {
    brand: "Attack Shark",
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

impl Proto for V2Air {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, _listed: bool) -> Option<Ident> {
        if vid != VID || (pid != PID_CABLE && pid != PID_RECEIVER) || !is_v2air(l) {
            return None;
        }
        self.receiver = pid == PID_RECEIVER;
        let mode = if self.receiver { MODE_DONGLE } else { MODE_CABLE };
        Some(Ident { model: "Attack Shark V2 Air".into(), caps: &CAPS, known: true, mode, cable: !self.receiver })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        if !is_v2air(l) {
            return Err("mouse tidak menjawab (tidur?)".into());
        }
        let bad = || String::from("isi memori mouse tidak valid");
        let head = flash(l, A_RATE, 6)?;
        let count = field(&head, A_COUNT as usize).ok_or_else(bad)?;
        let active = field(&head, A_STAGE as usize).ok_or_else(bad)?;
        if !(1..=STAGES as u8).contains(&count) || active >= count {
            return Err("stage DPI di mouse tidak valid".into());
        }
        let mut rows = Vec::new();
        for n in 0..3 {
            rows.extend(flash(l, A_DPI + 10 * n, 10)?);
        }
        let mut dpi = [0u16; 8];
        for (n, d) in dpi.iter_mut().enumerate().take(count as usize) {
            *d = decode_dpi(&rows[6 * n..6 * n + 6]).ok_or_else(|| format!("DPI stage {} tidak bisa dibaca", n + 1))?;
        }
        let block = flash(l, A_DEBOUNCE, 10)?;
        let mut values = std::collections::BTreeMap::new();
        for &(key, addr) in PAIRS {
            // the sensor mode is locked over the cable
            if key == "sensor_mode" && !self.receiver {
                continue;
            }
            let v = if (A_DEBOUNCE..A_DEBOUNCE + 10).contains(&addr) {
                field(&block, (addr - A_DEBOUNCE) as usize)
            } else {
                field(&flash(l, addr, 2)?, 0)
            };
            let Some(v) = v else { continue };
            let v = match key {
                "light_brightness" => match BRIGHT.iter().position(|&b| b == v) {
                    Some(i) => i as u16 + 1,
                    None => continue,
                },
                _ => v as u16,
            };
            values.insert(key, v);
        }
        if let (Some(mode), Some(on)) = (field(&flash(l, A_LIGHT_MODE, 2)?, 0), field(&flash(l, A_LIGHT_ON, 2)?, 0)) {
            values.insert("light_mode", if on == 0 { 0 } else { mode as u16 });
        }
        if self.receiver {
            if let Some(m) = rx_leds(l) {
                for (key, v) in LED_KEYS.iter().zip(m) {
                    values.insert(key, v as u16);
                }
            }
        }
        let extras = values
            .into_iter()
            .filter(|(k, v)| CAPS.extras.iter().any(|x| x.key == *k && x.options.iter().any(|o| o.0 == *v)))
            .map(|(k, v)| (k.to_string(), v))
            .collect();
        let rate = field(&head, A_RATE as usize).ok_or_else(bad)?;
        Ok(Settings {
            dpi,
            dpi_count: count,
            active_stage: active + 1,
            rate_idx: RATE_CODES.iter().position(|&c| c == rate).map_or(KEEP, |i| i as u8 + 1),
            scroll_reversed: false,
            debounce_ms: field(&block, 0).ok_or_else(bad)?,
            extras,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if !is_v2air(l) {
            return Err("mouse tidak menjawab (tidur?)".into());
        }
        let changed = |k: &str| new.extras.get(k).copied().filter(|v| cur.extras.get(k) != Some(v));
        let rate = if new.rate_idx == KEEP { cur.rate_idx } else { new.rate_idx };
        // HP is what the mouse runs at 2000 Hz and up, so only LP is refused there (and a restore to 4000 Hz passes)
        if changed("sensor_mode").is_some_and(|v| !self.receiver || (rate >= 5 && v != 1)) {
            return Err("mode sensor terkunci (kabel, atau 2000 Hz ke atas)".into());
        }
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
            let code = RATE_CODES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            put(l, A_RATE, &sealed(&[*code]))?;
        }
        for n in 0..new.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                put(l, A_DPI + ROW * n as u16, &encode_dpi(new.dpi[n]))?;
            }
        }
        if new.active_stage != cur.active_stage {
            put(l, A_STAGE, &sealed(&[new.active_stage - 1]))?;
        }
        if new.debounce_ms != cur.debounce_ms {
            put(l, A_DEBOUNCE, &sealed(&[new.debounce_ms]))?;
        }
        for &(key, addr) in PAIRS {
            let Some(v) = changed(key) else { continue };
            let byte = if key == "light_brightness" { *BRIGHT.get(v as usize - 1).ok_or("kecerahan tidak valid")? } else { v as u8 };
            put(l, addr, &sealed(&[byte]))?;
            // the configurator writes the sleep time to both addresses
            if addr == A_SLEEP {
                put(l, A_PERF_TIME, &sealed(&[byte]))?;
            }
        }
        if let Some(mode) = changed("light_mode") {
            if mode != 0 {
                put(l, A_LIGHT_MODE, &sealed(&[mode as u8]))?;
            }
            put(l, A_LIGHT_ON, &sealed(&[u8::from(mode != 0)]))?;
        }
        if self.receiver && LED_KEYS.iter().any(|k| changed(k).is_some()) {
            let mut m = [0u8; 10];
            for (i, k) in LED_KEYS.iter().enumerate() {
                m[i] = *new.extras.get(*k).or_else(|| cur.extras.get(*k)).ok_or("lampu receiver belum terbaca")? as u8;
            }
            ask(l, frame(LED_SET, 0, 10, &m))?;
            // the receiver takes a moment to answer with the new values
            for _ in 0..3 {
                if rx_leds(l) == Some([m[0], m[1], m[2]]) {
                    break;
                }
                budget::gap(50);
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = ask(l, frame(BATTERY, 0, 0, &[])).ok()?;
        (r[6] <= 100).then(|| Battery { percent: Some(r[6]), charging: r[7] == 1, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = ask(l, frame(VERSION, 0, 0, &[])).ok()?;
        Some(Firmware {
            name: "Attack Shark V2 Air".into(),
            receiver: String::new(),
            mouse: format!("{}.{:02x}", r[6], r[7]),
            model: "Attack Shark V2 Air".into(),
            max_dpi: CAPS.dpi_max,
        })
    }
}

pub fn v2air() -> Engine<V2Air> {
    Engine::new(V2Air::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{testkit, Sim};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct Mouse {
        flash: Vec<u8>,
        leds: [u8; 3],
        writes: usize,
        deaf: std::ops::Range<usize>,
    }

    fn sim(cid: u8, mid: u8) -> (Sim, Arc<Mutex<Mouse>>) {
        let mut flash = vec![0u8; 7000];
        let mut set = |a: u16, v: &[u8]| {
            let a = a as usize;
            flash[a..a + v.len()].copy_from_slice(v);
        };
        for (a, v) in [(0, 1), (2, 5), (4, 1), (10, 2), (A_LIGHT_MODE, 1), (A_LIGHT_BRIGHT, 0x80), (A_LIGHT_SPEED, 3), (A_LIGHT_ON, 1),
            (169, 8), (171, 1), (A_SLEEP, 6), (175, 0), (177, 0), (181, 0), (A_PERF_TIME, 6), (A_SENSOR, 1), (A_FPS20K, 0)]
        {
            set(a, &sealed(&[v]));
        }
        for (n, d) in [400u16, 800, 1600, 3200, 42000].iter().enumerate() {
            set(A_DPI + ROW * n as u16, &encode_dpi(*d));
        }
        let mouse = Arc::new(Mutex::new(Mouse { flash, leds: [1, 2, 3], writes: 0, deaf: 0..0 }));
        let (m, mut s) = (mouse.clone(), Sim::new(allowed));
        s.on_send = Box::new(move |x, q| {
            let f = x.data();
            let (addr, len) = (u16::from_be_bytes([f[2], f[3]]) as usize, f[4] as usize);
            let mut r = [0u8; 17];
            r[0] = RID;
            r[1] = f[0];
            r[3..6].copy_from_slice(&f[2..5]);
            let mut m = m.lock().unwrap();
            match f[0] {
                IDENTIFY => (r[10], r[11]) = (cid, mid),
                BATTERY => (r[6], r[7]) = (60, 1),
                VERSION => (r[6], r[7]) = (5, 0x22),
                LED_GET => r[6..9].copy_from_slice(&m.leds),
                LED_SET => m.leds.copy_from_slice(&f[5..8]),
                READ => r[6..6 + len].copy_from_slice(&m.flash[addr..addr + len]),
                WRITE => {
                    m.writes += 1;
                    if !m.deaf.contains(&(m.writes - 1)) {
                        m.flash[addr..addr + len].copy_from_slice(&f[5..5 + len]);
                    }
                }
                _ => return,
            }
            r[16] = check(&r[1..16]);
            q.push_back(r.to_vec());
        });
        (s, mouse)
    }

    /// The configurator writes 1600 DPI as `3f 06 3f 06 00 cb` (OpenMouse's note on the 3955 records).
    #[test]
    fn dpi_records() {
        assert_eq!(encode_dpi(1600), [0x3F, 0x06, 0x3F, 0x06, 0x00, 0xCB]);
        for d in [50, 1600, 42000, 42002, 60000] {
            assert_eq!(decode_dpi(&encode_dpi(d)), Some(d), "{d}");
        }
    }

    #[test]
    fn only_cid_7c_mid_13_is_opened() {
        for pid in [PID_CABLE, PID_RECEIVER] {
            let (mut s, _) = sim(CID, MID);
            assert!(V2Air::default().identify(&mut s, VID, pid, "", true).is_some());
        }
        // Ignix Xtreme on the same ids
        for mid in [6, 7, 8, 9, 25] {
            let (mut s, _) = sim(CID, mid);
            assert!(V2Air::default().identify(&mut s, VID, PID_RECEIVER, "", true).is_none());
            assert!(s.sent.iter().all(|x| x.data()[0] == IDENTIFY));
        }
    }

    #[test]
    fn settings_are_read_and_written() {
        let (mut s, mouse) = sim(CID, MID);
        let mut p = V2Air::default();
        p.identify(&mut s, VID, PID_RECEIVER, "", true).unwrap();
        let mut e = Engine::new(p);
        e.sim = Some(s);
        e.set_ident(testkit::ident("Attack Shark V2 Air", &CAPS, true));
        let (cx, st) = testkit::ctx();
        e.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!(new.dpi[..5], [400, 800, 1600, 3200, 42000]);
        assert_eq!((new.active_stage, new.rate_idx, new.debounce_ms), (2, 4, 8));
        assert_eq!((new.extras["light_brightness"], new.extras["light_mode"], new.extras["rx_led3"]), (5, 1, 3));
        new.dpi[0] = 60000;
        new.rate_idx = 6;
        new.extras.insert("sleep".into(), 30);
        new.extras.insert("light_mode".into(), 0);
        new.extras.insert("light_brightness".into(), 10);
        new.extras.insert("rx_led1".into(), 0);
        new.extras.insert("fps20k".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        let m = mouse.lock().unwrap();
        assert_eq!((m.flash[0], m.flash[A_SLEEP as usize], m.flash[A_PERF_TIME as usize], m.flash[A_LIGHT_ON as usize]), (32, 30, 30, 0));
        assert_eq!((m.flash[A_LIGHT_BRIGHT as usize], m.flash[A_FPS20K as usize], m.leds), (0xFF, 1, [0, 2, 3]));
        assert_eq!(decode_dpi(&m.flash[6912..6918]), Some(60000));
    }

    #[test]
    fn whitelist_and_caps() {
        assert!(!allowed(&Xfer::Output(8, frame(0x09, 0, 0, &[])))); // factory reset
        assert!(!allowed(&Xfer::Output(8, frame(0x16, 0, 10, &[1])))); // long range
        assert!(!allowed(&Xfer::Output(8, frame(WRITE, 0, 2, &sealed(&[64]))))); // 8000 Hz
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000) && !CAPS.verified && !CAPS.buttons);
    }

    fn engine() -> (Engine<V2Air>, Arc<Mutex<Mouse>>) {
        let (mut s, mouse) = sim(CID, MID);
        let mut p = V2Air::default();
        p.identify(&mut s, VID, PID_RECEIVER, "", true).unwrap();
        let mut e = Engine::new(p);
        e.sim = Some(s);
        e.set_ident(testkit::ident("Attack Shark V2 Air", &CAPS, true));
        (e, mouse)
    }

    #[test]
    fn a_restore_to_4000_hz_and_hp_mode_is_not_refused() {
        let (mut e, mouse) = engine();
        mouse.lock().unwrap().flash[0..2].copy_from_slice(&sealed(&[32]));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.extras["sensor_mode"]), (6, 1));
        // the third write (the sensor mode) is lost: rate and debounce have to go back to 4000 Hz / 8 ms
        mouse.lock().unwrap().deaf = 2..3;
        let mut new = cur.clone();
        new.rate_idx = 4;
        new.debounce_ms = 2;
        new.extras.insert("sensor_mode".into(), 0);
        let err = e.apply_settings(&cx, new).unwrap_err();
        assert!(err.contains("dikembalikan"), "{err}");
        let m = mouse.lock().unwrap();
        assert_eq!((m.flash[0], m.flash[A_DEBOUNCE as usize], m.flash[A_SENSOR as usize]), (32, 8, 1));
    }
}
