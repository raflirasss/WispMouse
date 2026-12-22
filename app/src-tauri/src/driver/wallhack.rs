// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/wallhack/index.ts, src/drivers/wallhack/mouse-hid.ts
//! WALLHACK M-001 mouse (3879:1110), collection 0xFF1C / usage 0x92, output + input report 4 (63 bytes). The keyboard
//! is not ported. Frames: `[0,0,cmd,len,addrLo,addrHi,0,data..]`; a reply repeats the command at byte 2 and carries
//! its value from byte 7. Settings are a flash "function area" read with A4 and written with A5 (no reply to wait for;
//! the engine reads back). See docs/wallhack-protocol.md. Not hardware-verified.
//!
//! OpenMouse only reads and writes the DPI record at address 77 (the first stage), so one DPI value is offered and it
//! is not written while another stage is active. Left out: debounce (address known, no vendor path), battery (reply
//! layout unproven), buttons, macros, lighting, curves, sensor angle, factory reset, pairing, above 4000 Hz.

use std::collections::BTreeMap;

use super::budget::{gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_DONGLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Settings, STAGES};

pub const VID: u16 = 0x3879;
pub const PID: u16 = 0x1110;
const IDS: &[(u16, u16)] = &[(VID, PID)];
const PAGE: u16 = 0xFF1C;
const USAGE: u16 = 0x92;
const RID: u8 = 4;
const LEN: usize = 63;
const READ: u8 = 0xA4;
const WRITE: u8 = 0xA5;
const VERSION: u8 = 0xBC;

const DPI_RANK: u8 = 12;
const DPI_BLOCK: u8 = 77;
const POLL: u8 = 104;
const SLEEP_TIME: u8 = 105;
const LOD: u8 = 110;
const ANGLE_SNAP: u8 = 111;
const RIPPLE: u8 = 112;
const MOTION: u8 = 113;
const SLEEP_OFF: u8 = 114;
const SCAN: u8 = 116;

/// (Hz, rank); ranks above 4000 Hz exist and are never written.
const RATES: [(u16, u8); 6] = [(125, 0), (250, 1), (500, 2), (1000, 3), (2000, 5), (4000, 9)];
const HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const LOD_OPTS: &[(u16, &str)] = &[(0, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
const SCAN_OPTS: &[(u16, &str)] = &[(0, "High"), (1, "Accel")];
const SLEEPS: &[(u16, &str)] =
    &[(0, "Mati"), (60, "1 menit"), (120, "2 menit"), (300, "5 menit"), (600, "10 menit"), (900, "15 menit"), (1800, "30 menit")];
static EXTRAS: [Extra; 6] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD_OPTS },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "scan_mode", label: "Mode scan sensor", options: SCAN_OPTS },
    Extra { key: "sleep", label: "Waktu tidur", options: SLEEPS },
];
static EX_BASIC: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD_OPTS }];

const fn caps(id: &'static str, extras: &'static [Extra]) -> Caps {
    Caps {
        id,
        name: "WALLHACK M-001",
        models: &["WALLHACK M-001"],
        verified: false,
        settings: true,
        dpi_min: 100,
        dpi_max: 30000,
        dpi_step: 1,
        rates_hz: &HZ,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 1,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}
pub static CAPS: Caps = caps("wallhack-m001", &EXTRAS);
/// An unlisted model: its sensor, so its DPI range, is not known.
static C_BASIC: Caps = Caps { onboard: Onboard { dpi_readonly: true, ..super::NO_ONBOARD }, ..caps("wallhack-basic", &EX_BASIC) };

pub fn frame(cmd: u8, n: u8, addr: u8, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; LEN];
    b[2..5].copy_from_slice(&[cmd, n, addr]);
    b[7..7 + data.len()].copy_from_slice(data);
    b
}

fn read_len(addr: u8) -> Option<u8> {
    match addr {
        DPI_RANK | POLL | LOD | ANGLE_SNAP | RIPPLE | MOTION | SLEEP_OFF | SCAN => Some(1),
        SLEEP_TIME => Some(2),
        DPI_BLOCK => Some(9),
        _ => None,
    }
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(RID, d) = x else { return false };
    if d.len() != LEN || d[0] != 0 || d[1] != 0 {
        return false;
    }
    let (cmd, n, addr, data) = (d[2], d[3], d[4], &d[7..]);
    if d[5] != 0 || d[6] != 0 {
        return false;
    }
    match cmd {
        VERSION => n == 0 && addr == 0 && data.iter().all(|&b| b == 0),
        READ => read_len(addr) == Some(n) && data.iter().all(|&b| b == 0),
        WRITE => {
            if data[n as usize..].iter().any(|&b| b != 0) || read_len(addr) != Some(n) {
                return false;
            }
            match addr {
                POLL => RATES.iter().any(|&(_, r)| r == data[0]),
                LOD => data[0] <= 2,
                ANGLE_SNAP | RIPPLE | MOTION | SLEEP_OFF | SCAN => data[0] <= 1,
                SLEEP_TIME => (60..=1800).contains(&u16::from_le_bytes([data[0], data[1]])),
                DPI_BLOCK => data[0] <= 1 && (100..=30000).contains(&u16::from_le_bytes([data[2], data[3]])),
                _ => false,
            }
        }
        _ => false,
    }
}

fn ask(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    let (cmd, addr) = (req[2], req[4]);
    l.drain()?;
    l.send(&Xfer::Output(RID, req))?;
    let strip = |r: &[u8]| if r.len() == LEN + 1 && r[0] == RID { r[1..].to_vec() } else { r.to_vec() };
    let r = wait_for(l, 1000, |r| {
        let r = strip(r);
        r.len() >= 16 && r[2] == cmd && (cmd != READ || r[4] == addr)
    })?;
    Ok(strip(&r))
}

fn area(l: &mut dyn Link, addr: u8) -> Result<Vec<u8>, String> {
    let n = read_len(addr).ok_or("alamat tidak dikenal")?;
    Ok(ask(l, frame(READ, n, addr, &[]))?[7..7 + n as usize].to_vec())
}

fn byte(l: &mut dyn Link, addr: u8) -> Result<u8, String> {
    Ok(area(l, addr)?[0])
}

fn put(l: &mut dyn Link, addr: u8, data: &[u8]) -> Result<(), String> {
    l.send(&Xfer::Output(RID, frame(WRITE, data.len() as u8, addr, data)))?;
    gap(30);
    Ok(())
}

pub static SPEC: Spec = Spec {
    brand: "WALLHACK",
    pages: &[(VID, PAGE, Some(USAGE))],
    caps: &CAPS,
    basic: Some(&C_BASIC),
    family: &[(VID, PAGE)],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: super::budget::any_path,
};

#[derive(Default)]
pub struct Wallhack {
    basic: bool,
}

impl Proto for Wallhack {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, _pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        // read-only: the version command must answer, and the DPI record must make sense
        ask(l, frame(VERSION, 0, 0, &[])).ok()?;
        let d = area(l, DPI_BLOCK).ok()?;
        if !(100..=30000).contains(&u16::from_le_bytes([d[2], d[3]])) {
            return None;
        }
        self.basic = !listed;
        let caps = if listed { &CAPS } else { &C_BASIC };
        Some(Ident { model: "WALLHACK M-001".into(), caps, known: listed, mode: MODE_DONGLE, cable: false })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let rec = area(l, DPI_BLOCK)?;
        let rank = byte(l, POLL)?;
        let mut ex = BTreeMap::new();
        let lod = byte(l, LOD)?;
        if lod <= 2 {
            ex.insert("lod".to_string(), lod as u16);
        }
        if !self.basic {
            for (key, addr) in [("motion_sync", MOTION), ("angle_snap", ANGLE_SNAP), ("ripple", RIPPLE), ("scan_mode", SCAN)] {
                if let Ok(v) = byte(l, addr) {
                    if v <= 1 {
                        ex.insert(key.to_string(), v as u16);
                    }
                }
            }
            if let (Ok(off), Ok(t)) = (byte(l, SLEEP_OFF), area(l, SLEEP_TIME)) {
                let secs = if off == 1 { 0 } else { u16::from_le_bytes([t[0], t[1]]) };
                if SLEEPS.iter().any(|&(s, _)| s == secs) {
                    ex.insert("sleep".to_string(), secs);
                }
            }
        }
        let mut dpi = [0u16; STAGES];
        dpi[0] = u16::from_le_bytes([rec[2], rec[3]]);
        let hz = RATES.iter().find(|&&(_, r)| r == rank).map(|&(h, _)| h);
        Ok(Settings {
            rate_idx: hz.and_then(|h| HZ.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: 1,
            active_stage: 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: ex,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if new.dpi_count != cur.dpi_count || new.active_stage != cur.active_stage {
            return Err("hanya satu nilai DPI yang tersedia".into());
        }
        if new.dpi[0] != cur.dpi[0] {
            if self.basic {
                return Err("DPI model ini hanya bisa dibaca".into());
            }
            if byte(l, DPI_RANK)? != 0 {
                return Err("pindah ke stage DPI pertama dulu (tombol DPI): hanya stage itu yang bisa diubah".into());
            }
            if !(100..=30000).contains(&new.dpi[0]) {
                return Err("DPI harus 100..30000".into());
            }
            let mut rec = area(l, DPI_BLOCK)?;
            rec[2..4].copy_from_slice(&new.dpi[0].to_le_bytes());
            put(l, DPI_BLOCK, &rec)?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let &(_, rank) = RATES.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            put(l, POLL, &[rank])?;
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        for (key, addr) in [("lod", LOD), ("motion_sync", MOTION), ("angle_snap", ANGLE_SNAP), ("ripple", RIPPLE), ("scan_mode", SCAN)] {
            if let Some(v) = changed(key) {
                put(l, addr, &[v as u8])?;
            }
        }
        if let Some(v) = changed("sleep") {
            put(l, SLEEP_OFF, &[(v == 0) as u8])?;
            if v != 0 {
                put(l, SLEEP_TIME, &v.to_le_bytes())?;
            }
        }
        Ok(())
    }
}

pub fn wallhack() -> Engine<Wallhack> {
    Engine::new(Wallhack::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct M {
        mem: [u8; 256],
        stuck: bool,
        writes: Vec<u8>,
    }

    fn model() -> M {
        let mut mem = [0u8; 256];
        mem[DPI_BLOCK as usize..DPI_BLOCK as usize + 9].copy_from_slice(&[1, 0, 0x40, 0x06, 0x90, 1, 0xFF, 0xFF, 0]);
        mem[POLL as usize] = 3;
        mem[LOD as usize] = 1;
        mem[SLEEP_TIME as usize..SLEEP_TIME as usize + 2].copy_from_slice(&300u16.to_le_bytes());
        M { mem, stuck: false, writes: vec![] }
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let d = x.data();
            let (cmd, n, addr) = (d[2], d[3] as usize, d[4] as usize);
            let mut m = a.lock().unwrap();
            let mut r = vec![0u8; LEN];
            r[2..5].copy_from_slice(&d[2..5]);
            match cmd {
                READ => r[7..7 + n].copy_from_slice(&m.mem[addr..addr + n]),
                WRITE => {
                    m.writes.push(addr as u8);
                    if !m.stuck {
                        m.mem[addr..addr + n].copy_from_slice(&d[7..7 + n]);
                    }
                    return;
                }
                _ => {}
            }
            let mut with_id = vec![RID];
            with_id.extend(r);
            q.push_back(with_id);
        });
        s
    }

    fn engine(m: &Arc<Mutex<M>>) -> Engine<Wallhack> {
        let mut e = wallhack();
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("w", &CAPS, true));
        e
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        let ok = |f: Vec<u8>| allowed(&Xfer::Output(RID, f));
        assert!(ok(frame(READ, 9, DPI_BLOCK, &[])) && ok(frame(WRITE, 1, POLL, &[9])));
        assert!(!ok(frame(WRITE, 1, POLL, &[17]))); // 8000 Hz
        assert!(!ok(frame(0xAB, 0, 0, &[]))); // factory reset
        assert!(!ok(frame(0xAE, 0, 0, &[]))); // pair
        assert!(!ok(frame(WRITE, 1, 0, &[1]))); // profile index
        assert!(!ok(frame(WRITE, 9, DPI_BLOCK, &[1, 0, 10, 0, 0, 0, 0, 0, 0])));
        assert!(!allowed(&Xfer::Feature(RID, frame(READ, 1, LOD, &[]))));
    }

    #[test]
    fn reads_and_writes_keeping_the_rest_of_the_record() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi[0], cur.rate_idx, cur.extras["lod"], cur.extras["sleep"]), (1600, 4, 1, 300));
        let mut new = cur.clone();
        new.dpi[0] = 800;
        new.rate_idx = 6;
        new.extras.insert("sleep".into(), 0);
        new.extras.insert("motion_sync".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        let b = DPI_BLOCK as usize;
        assert_eq!(&m.mem[b..b + 9], &[1, 0, 0x20, 0x03, 0x90, 1, 0xFF, 0xFF, 0]);
        assert_eq!((m.mem[POLL as usize], m.mem[MOTION as usize], m.mem[SLEEP_OFF as usize]), (9, 1, 1));
    }

    #[test]
    fn dpi_is_not_written_while_another_stage_is_active_and_a_stuck_mouse_errors() {
        let m = Arc::new(Mutex::new(model()));
        m.lock().unwrap().mem[DPI_RANK as usize] = 2;
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 900;
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(m.lock().unwrap().writes.is_empty());
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.rate_idx = 1;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn identify_gives_unlisted_ids_basic_caps() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = Wallhack::default();
        assert!(p.identify(&mut s, VID, PID, "", true).unwrap().known);
        let id = p.identify(&mut s, VID, 0x1111, "", false).unwrap();
        assert!(!id.known);
        budget::assert_basic(id.caps);
    }

    #[test]
    fn unlisted_model_never_writes_dpi() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        e.proto.basic = true;
        e.set_ident(testkit::ident("w", &C_BASIC, false));
        assert!(C_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 900;
        assert!(e.apply_settings(&cx, new).unwrap_err().contains("hanya bisa dibaca"));
        assert!(m.lock().unwrap().writes.is_empty());
    }
}
