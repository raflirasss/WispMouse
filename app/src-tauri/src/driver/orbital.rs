// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/orbital/index.ts, src/drivers/orbital/hid.ts, src/drivers/orbital/host-protocol.js
//! Orbital Ghost / Pathfinder V2 ("dms_v2") and Pathfinder V1 ("dms"), VID 0x1915, collection 0xFF0A / usage 1:
//! unnumbered 64-byte output and input reports. `[0]` class (bit 0x40 = relay to the paired mouse), `[2]` command,
//! `[3]` sub-command (echoed), `[63]` = 0xA1 - sum(0..63). See docs/orbital-protocol.md. Not hardware-verified.
//!
//! The "save settings" command (class 10) is a flash write and is not sent: settings stay until the mouse is power
//! cycled (`settings_volatile`). Left out: save, profiles, factory reset, angle tuning, DPI colours (kept), 8000 Hz.

use std::collections::BTreeMap;

use super::budget::{wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x1915;
const IDS: &[(u16, u16)] = &[(VID, 0x080C), (VID, 0x080B), (VID, 0x0747), (VID, 0x0746)];
const PAGE: u16 = 0xFF0A;
const LEN: usize = 64;
const ROUTE: u8 = 0x40;

const HZ_V2: [u16; 5] = [125, 500, 1000, 2000, 4000];
const HZ_V1: [u16; 3] = [125, 500, 1000];
const LOD_OPTS: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
const SLEEPS: &[(u16, &str)] = &[(60, "1 menit"), (120, "2 menit"), (300, "5 menit"), (600, "10 menit"), (900, "15 menit")];
static EXTRAS: [Extra; 6] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD_OPTS },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "perf_mode", label: "Mode performa", options: TOGGLE },
    Extra { key: "sleep", label: "Waktu tidur", options: SLEEPS },
];

const fn caps(rates: &'static [u16]) -> Caps {
    Caps {
        id: "orbital",
        name: "Orbital",
        models: &["Orbital Ghost / Pathfinder V2", "Orbital Pathfinder V1"],
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: 30000,
        dpi_step: 50,
        rates_hz: rates,
        debounce_max: 30,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 5,
        scroll_reverse: true,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &EXTRAS,
        reset: false,
        onboard: Onboard { stages_editable: true, settings_volatile: true, ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}
pub static CAPS: Caps = caps(&HZ_V2);
static C_V1: Caps = caps(&HZ_V1);

fn checksum(b: &[u8]) -> u8 {
    0xA1u8.wrapping_sub(b[..LEN - 1].iter().fold(0u8, |a, &x| a.wrapping_add(x)))
}

/// A packet with `pairs` of (offset, value), relayed through the receiver when `route`, checksummed.
fn packet(pairs: &[(usize, u8)], data: &[(usize, &[u8])], route: bool) -> Vec<u8> {
    let mut b = vec![0u8; LEN];
    for &(o, v) in pairs {
        b[o] = v;
    }
    for &(o, d) in data {
        b[o..o + d.len()].copy_from_slice(d);
    }
    if route {
        b[0] |= ROUTE;
    }
    b[LEN - 1] = checksum(&b);
    b
}

fn rate_byte_ok(r: u8) -> bool {
    matches!(r, 0 | 2..=5)
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(0, d) = x else { return false };
    if d.len() != LEN || d[1] != 0 || d[LEN - 1] != checksum(d) {
        return false;
    }
    match (d[0] & !ROUTE, d[2], d[3]) {
        // handshake / power, and the settings reads
        (1, 129, 1) | (4, 129, 1) | (4, 131, 3) => d[4..LEN - 1].iter().all(|&b| b == 0),
        (4, 188, 2) => d[11] <= 2 && d[13] < 5 && d[4..11].iter().all(|&b| b <= 1),
        (4, 144, 4) => rate_byte_ok(d[8]) && d[9] <= 30,
        (4, 181, 2) => rate_byte_ok(d[5]) && d[7] < 5 && d[43] <= 2 && d[54] <= 30,
        (4, 132, 4) => rate_byte_ok(d[4]),
        (4, 132, 10) => d[5] <= 2,
        (4, 134, 14) => d[8] <= 30,
        _ => false,
    }
}

fn transact(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    let (class, sub) = (req[0] & !ROUTE, req[3]);
    l.drain()?;
    l.send(&Xfer::Output(0, req))?;
    let strip = |r: &[u8]| if r.len() == LEN + 1 && r[0] == 0 { r[1..].to_vec() } else { r.to_vec() };
    let r = wait_for(l, 1800, |r| {
        let r = strip(r);
        r.len() >= LEN && r[0] & !ROUTE == class && (class == 1 || r[3] == sub)
    })?;
    Ok(strip(&r))
}

/// Everything the settings blocks hold, so a write changes only what was asked.
struct Raw {
    flags: [u8; 7], // snap, ripple, motion, overclock, perf, liftdown, glass
    lod: u8,
    angle: u8,
    active: u8,
    enabled: u8,
    dpi: [(u16, u16); 5],
    colors: [u8; 15],
    sleep: u16,
    /// The mouse's second sleep value, written back unless the sleep time changes.
    sleep2: u16,
    rate: u8, // the byte on the wire: 0 or index + 1
    debounce: u8,
    wheel_reverse: u8,
    /// quick response, three wake flags (v2 system bytes 6..10), ir/left/right/rf/ble (11..16)
    system: [u8; 16],
}

fn word(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub static SPEC: Spec = Spec {
    brand: "Orbital",
    pages: &[(VID, PAGE, Some(1))],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: super::budget::any_path,
};

#[derive(Default)]
pub struct Orbital {
    v1: bool,
    receiver: bool,
}

impl Orbital {
    fn ask(&self, l: &mut dyn Link, pairs: &[(usize, u8)], data: &[(usize, &[u8])]) -> Result<Vec<u8>, String> {
        transact(l, packet(pairs, data, self.receiver))
    }

    fn raw(&self, l: &mut dyn Link) -> Result<Raw, String> {
        let s = self.ask(l, &[(0, 4), (2, 129), (3, 1)], &[])?;
        let mut dpi = [(0, 0); 5];
        // an empty or zeroed body is not settings: nothing may be written back from it
        let sane = |mask: u8, at: usize| {
            let n = mask.count_ones() as usize;
            (1..=5).contains(&n) && (0..n).all(|i| (50..=30000).contains(&word(&s, at + i * 4)))
        };
        if !(if self.v1 { sane(s[6], 8) } else { sane(s[14], 15) }) {
            return Err("balasan pengaturan Orbital tidak masuk akal".into());
        }
        if self.v1 {
            let f = s[4];
            for (i, d) in dpi.iter_mut().enumerate() {
                *d = (word(&s, 8 + i * 4), word(&s, 10 + i * 4));
            }
            let bit = |n: u8| (f >> n) & 1;
            return Ok(Raw {
                flags: [bit(0), bit(4), bit(5), bit(6), bit(1), 0, 0],
                lod: s[43],
                angle: s[44],
                active: s[7].min(4),
                enabled: (s[6].count_ones() as u8).clamp(1, 5),
                dpi,
                colors: [0; 15],
                sleep: word(&s, 52),
                sleep2: word(&s, 50),
                rate: s[5],
                debounce: s[54],
                wheel_reverse: bit(7),
                system: [0; 16],
            });
        }
        let y = self.ask(l, &[(0, 4), (2, 131), (3, 3)], &[])?;
        let (d, y) = (&s[4..], &y[4..]);
        if y[..16].iter().all(|&b| b == 0) {
            return Err("balasan sistem Orbital kosong".into());
        }
        for (i, p) in dpi.iter_mut().enumerate() {
            *p = (word(d, 11 + i * 4), word(d, 13 + i * 4));
        }
        Ok(Raw {
            flags: [d[0], d[1], d[2], d[3], d[4], d[5], d[6]],
            lod: d[7],
            angle: d[8],
            active: d[9].min(4),
            enabled: (d[10].count_ones() as u8).clamp(1, 5),
            dpi,
            colors: d[39..54].try_into().unwrap(),
            sleep: word(y, 0),
            sleep2: word(y, 2),
            rate: y[4],
            debounce: y[5],
            wheel_reverse: y[10],
            system: y[..16].try_into().unwrap(),
        })
    }

    fn write_v2(&self, l: &mut dyn Link, r: &Raw, sensor: bool, system: bool) -> Result<(), String> {
        let mut dpi = [0u8; 20];
        for (i, &(x, y)) in r.dpi.iter().enumerate() {
            dpi[i * 4..i * 4 + 2].copy_from_slice(&x.to_le_bytes());
            dpi[i * 4 + 2..i * 4 + 4].copy_from_slice(&y.to_le_bytes());
        }
        if sensor {
            let f = r.flags.map(|v| (v != 0) as u8);
            let mid = [r.lod.min(2), r.angle, r.active, (1u8 << r.enabled) - 1];
            self.ask(l, &[(0, 4), (2, 188), (3, 2)], &[(4, &f), (11, &mid), (15, &dpi), (43, &r.colors)])?;
        }
        if system {
            let y = &r.system;
            let s = r.sleep.to_le_bytes();
            let t = r.sleep2.to_le_bytes();
            let body = [s[0], s[1], t[0], t[1], r.rate, r.debounce, y[6], y[7], y[8], y[9], r.wheel_reverse, y[11], y[12], y[13], y[14], y[15]];
            self.ask(l, &[(0, 4), (2, 144), (3, 4)], &[(4, &body)])?;
        }
        Ok(())
    }

    fn write_v1(&self, l: &mut dyn Link, r: &Raw) -> Result<(), String> {
        let [snap, ripple, motion, over, perf, ..] = r.flags.map(|v| (v != 0) as u8);
        let flags = snap | perf << 1 | ripple << 4 | motion << 5 | over << 6 | ((r.wheel_reverse != 0) as u8) << 7;
        let mut dpi = [0u8; 20];
        for (i, &(x, y)) in r.dpi.iter().enumerate() {
            dpi[i * 4..i * 4 + 2].copy_from_slice(&x.to_le_bytes());
            dpi[i * 4 + 2..i * 4 + 4].copy_from_slice(&y.to_le_bytes());
        }
        let s = r.sleep.to_le_bytes();
        let head = [flags, r.rate, (1u8 << r.enabled) - 1, r.active];
        let tail = [r.lod.min(2), r.angle];
        let t = r.sleep2.to_le_bytes();
        let sleeps = [t[0], t[1], s[0], s[1], r.debounce];
        self.ask(l, &[(0, 4), (2, 181), (3, 2)], &[(4, &head), (8, &dpi), (43, &tail), (50, &sleeps[..4]), (54, &sleeps[4..])])?;
        self.ask(l, &[(0, 4), (2, 132), (3, 4), (4, r.rate)], &[])?;
        self.ask(l, &[(0, 4), (2, 132), (3, 10), (4, flags), (5, r.lod.min(2)), (6, r.angle)], &[])?;
        self.ask(l, &[(0, 4), (2, 134), (3, 14)], &[(4, &sleeps)])?;
        Ok(())
    }
}

impl Proto for Orbital {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || !IDS.contains(&(vid, pid)) {
            return None;
        }
        self.v1 = matches!(pid, 0x0747 | 0x0746);
        self.receiver = matches!(pid, 0x080B | 0x0746);
        // read-only handshake, addressed to the receiver itself
        let h = transact(l, packet(&[(0, 1), (2, 129), (3, 1)], &[], false)).ok()?;
        if self.receiver && !self.v1 && (word(&h, 6), word(&h, 8)) != (VID, 0x080C) {
            return None;
        }
        self.raw(l).ok()?;
        let (model, caps) = if self.v1 { ("Orbital Pathfinder V1", &C_V1) } else { ("Orbital Ghost / Pathfinder V2", &CAPS) };
        let (mode, cable) = if self.receiver { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: model.into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let r = self.raw(l)?;
        let index = if r.rate > 1 { r.rate - 1 } else { 0 } as usize;
        let max = if self.v1 { HZ_V1.len() } else { HZ_V2.len() };
        let mut ex = BTreeMap::new();
        if r.lod <= 2 {
            ex.insert("lod".to_string(), r.lod as u16);
        }
        for (key, i) in [("angle_snap", 0), ("ripple", 1), ("motion_sync", 2), ("perf_mode", 4)] {
            ex.insert(key.to_string(), (r.flags[i] != 0) as u16);
        }
        if SLEEPS.iter().any(|&(s, _)| s == r.sleep) {
            ex.insert("sleep".to_string(), r.sleep);
        }
        let mut dpi = [0u16; STAGES];
        for i in 0..r.enabled as usize {
            dpi[i] = r.dpi[i].0;
        }
        Ok(Settings {
            rate_idx: if index < max { index as u8 + 1 } else { KEEP },
            dpi_count: r.enabled,
            active_stage: r.active.min(r.enabled - 1) + 1,
            dpi,
            scroll_reversed: r.wheel_reverse != 0,
            debounce_ms: r.debounce,
            extras: ex,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let mut r = self.raw(l)?;
        let (mut sensor, mut system) = (false, false);
        let count = new.dpi_count;
        if !(1..=5).contains(&count) {
            return Err("jumlah stage DPI harus 1..5".into());
        }
        if count != cur.dpi_count {
            r.enabled = count;
            r.active = r.active.min(count - 1);
            sensor = true;
        }
        for i in 0..count as usize {
            if new.dpi[i] != cur.dpi[i] || (i >= cur.dpi_count as usize && new.dpi[i] != r.dpi[i].0) {
                let d = new.dpi[i];
                if !(50..=30000).contains(&d) || d % 50 != 0 {
                    return Err("DPI harus 50..30000 kelipatan 50".into());
                }
                let (x, y) = r.dpi[i];
                r.dpi[i] = (d, if x == y { d } else { y });
                sensor = true;
            }
        }
        if new.active_stage != cur.active_stage {
            r.active = new.active_stage.clamp(1, count) - 1;
            sensor = true;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let max = if self.v1 { HZ_V1.len() } else { HZ_V2.len() };
            if new.rate_idx as usize > max {
                return Err("polling di luar batas".into());
            }
            r.rate = if new.rate_idx == 1 { 0 } else { new.rate_idx };
            system = true;
        }
        if new.debounce_ms != cur.debounce_ms {
            if new.debounce_ms > 30 {
                return Err("debounce harus 0..30 ms".into());
            }
            r.debounce = new.debounce_ms;
            system = true;
        }
        if new.scroll_reversed != cur.scroll_reversed {
            r.wheel_reverse = new.scroll_reversed as u8;
            system = true;
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        if let Some(v) = changed("lod") {
            r.lod = v.min(2) as u8;
            sensor = true;
        }
        for (key, i) in [("angle_snap", 0), ("ripple", 1), ("motion_sync", 2), ("perf_mode", 4)] {
            if let Some(v) = changed(key) {
                r.flags[i] = (v == 1) as u8;
                sensor = true;
            }
        }
        if let Some(v) = changed("sleep") {
            r.sleep = v;
            r.sleep2 = v;
            system = true;
        }
        if !(sensor || system) {
            return Ok(());
        }
        // a block carries the polling byte back: never rewrite 8000 Hz
        if (system || self.v1) && !rate_byte_ok(r.rate) {
            return Err("turunkan polling di bawah 8000 Hz dulu".into());
        }
        if self.v1 { self.write_v1(l, &r) } else { self.write_v2(l, &r, sensor, system) }
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if !self.receiver {
            return None;
        }
        let r = self.ask(l, &[(0, 1), (2, 129), (3, 1)], &[]).ok()?;
        let (s, p) = if self.v1 { (5, 6) } else { (10, 11) };
        let charging = r[s] == 1 || (self.v1 && r[s] == 3);
        Some(Battery { percent: Some(r[p].min(100)).filter(|&v| v > 0), charging, ..Battery::now() })
    }
}

pub fn orbital() -> Engine<Orbital> {
    Engine::new(Orbital::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct M {
        sensor: [u8; 60],
        system: [u8; 16],
        stuck: bool,
        writes: Vec<u8>,
    }

    fn model() -> M {
        let mut sensor = [0u8; 60];
        sensor[7] = 1; // lod
        sensor[9] = 1; // active
        sensor[10] = 0b111;
        for (i, d) in [400u16, 800, 1600, 3200, 4800].iter().enumerate() {
            sensor[11 + i * 4..13 + i * 4].copy_from_slice(&d.to_le_bytes());
            sensor[13 + i * 4..15 + i * 4].copy_from_slice(&d.to_le_bytes());
        }
        sensor[39..54].copy_from_slice(&[7; 15]);
        let mut system = [0u8; 16];
        system[..2].copy_from_slice(&300u16.to_le_bytes());
        system[4] = 3; // 1000 Hz
        system[5] = 4;
        system[14] = 9;
        M { sensor, system, stuck: false, writes: vec![] }
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let d = x.data();
            let mut m = a.lock().unwrap();
            let mut r = vec![0u8; LEN];
            r[0] = d[0];
            r[2] = d[2];
            r[3] = d[3];
            match (d[0] & !ROUTE, d[2], d[3]) {
                (1, 129, 1) => {
                    r[6..8].copy_from_slice(&VID.to_le_bytes());
                    r[8..10].copy_from_slice(&0x080Cu16.to_le_bytes());
                    r[10] = 1;
                    r[11] = 64;
                }
                (4, 129, 1) => r[4..64].copy_from_slice(&m.sensor),
                (4, 131, 3) => r[4..20].copy_from_slice(&m.system),
                (4, 188, 2) => {
                    m.writes.push(188);
                    if !m.stuck {
                        // flags 0..7, lod, angle, active, mask, stages, colours
                        m.sensor[..7].copy_from_slice(&d[4..11]);
                        m.sensor[7..11].copy_from_slice(&d[11..15]);
                        m.sensor[11..31].copy_from_slice(&d[15..35]);
                        m.sensor[39..54].copy_from_slice(&d[43..58]);
                    }
                }
                (4, 144, 4) => {
                    m.writes.push(144);
                    if !m.stuck {
                        m.system[..16].copy_from_slice(&[d[4], d[5], d[6], d[7], d[8], d[9], d[10], d[11], d[12], d[13], d[14], d[15], d[16], d[17], d[18], d[19]]);
                    }
                }
                other => panic!("{other:?}"),
            }
            let mut with_id = vec![0];
            with_id.extend(r);
            q.push_back(with_id);
        });
        s
    }

    fn engine(m: &Arc<Mutex<M>>) -> Engine<Orbital> {
        let mut e = orbital();
        e.proto.receiver = true;
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("o", &CAPS, true));
        e
    }

    #[test]
    fn packets_are_routed_then_checksummed() {
        let p = packet(&[], &[], true);
        assert_eq!((p[0], p[63]), (0x40, 0x61));
        assert!(allowed(&Xfer::Output(0, packet(&[(0, 4), (2, 129), (3, 1)], &[], true))));
    }

    #[test]
    fn whitelist_refuses_save_reset_profile_and_8000() {
        let ok = |p: &[(usize, u8)]| allowed(&Xfer::Output(0, packet(p, &[], false)));
        assert!(!ok(&[(0, 10), (2, 129), (3, 1)])); // save to flash
        assert!(!ok(&[(0, 9), (2, 129), (3, 255)])); // factory reset
        assert!(!ok(&[(0, 2), (2, 130), (3, 2)])); // profile
        assert!(!ok(&[(0, 4), (2, 132), (3, 4), (4, 6)])); // 8000 Hz
        assert!(ok(&[(0, 4), (2, 132), (3, 4), (4, 5)]));
    }

    #[test]
    fn reads_and_writes_keeping_colours_and_system_bytes() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx, cur.debounce_ms), (3, 2, 3, 4));
        assert_eq!(cur.dpi[..3], [400, 800, 1600]);
        let mut new = cur.clone();
        new.dpi[0] = 500;
        new.rate_idx = 5;
        new.scroll_reversed = true;
        new.extras.insert("motion_sync".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.writes, vec![188, 144]);
        assert_eq!(&m.sensor[11..15], &[0xF4, 1, 0xF4, 1]);
        assert_eq!((m.sensor[2], m.sensor[39], m.system[4], m.system[10], m.system[14]), (1, 7, 5, 1, 9));
    }

    #[test]
    fn a_mouse_that_ignores_the_write_is_an_error() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.dpi[1] = 900;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn identify_checks_the_paired_mouse() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = Orbital::default();
        let id = p.identify(&mut s, VID, 0x080B, "", true).unwrap();
        assert!(!id.cable && id.caps.rates_hz.len() == 5);
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(64));
        assert!(p.identify(&mut s, VID, 0x9999, "", false).is_none());
        assert!(!CAPS.verified && !CAPS.onboard.save_permanent && CAPS.rates_hz.iter().all(|&r| r < 8000));
    }

    #[test]
    fn the_second_sleep_value_survives_other_writes() {
        let m = Arc::new(Mutex::new(model()));
        m.lock().unwrap().system[2..4].copy_from_slice(&900u16.to_le_bytes());
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.debounce_ms = 8;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(word(&m.lock().unwrap().system, 2), 900);
    }

    #[test]
    fn zeroed_replies_are_not_settings() {
        for zero_system in [false, true] {
            let m = Arc::new(Mutex::new(model()));
            {
                let mut m = m.lock().unwrap();
                if zero_system {
                    m.system = [0; 16];
                } else {
                    m.sensor = [0; 60];
                }
            }
            let mut p = Orbital::default();
            assert!(p.identify(&mut sim(&m), VID, 0x080B, "", true).is_none());
        }
    }
}
