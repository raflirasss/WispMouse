// Ported from OpenMouse (AGPL-3.0) @7f0c253: src/incott/index.ts, src/drivers/incott/hid.ts
//! Incott G23 V2 family (Ghero, G23, G24, G23V2, Zero 29, Zero 39), VID 0x093A: `093A:522C` 2.4 GHz dongle and
//! `093A:622C` cable. Everything is a request/reply pair of 8-byte feature reports on report id 0x09, on the
//! 0xFF05 vendor collection (the mouse has two of them; only one answers, the engine tries each).
//! Opcode `0x0N` sets, `0x8N` queries. The mouse latches one reply buffer, so a reply is trusted only when its command
//! (and sub-command / axis) echo matches. See docs/incott-protocol.md.
//!
//! Wispmouse sends only: polling (`09 01 <wire>`), a stage's DPI (`09 02 <stage> <lo> <hi> 00 00 00 00`), the DPI
//! cycle (`09 03 <count> <stage>`) and the read-only queries 0x81 / 0x82 / 0x83 / 0x8F. Buttons, macros, LED,
//! sleep, performance mode, debounce and the toggles are left out.
//!
//! Above 1000 Hz only through the 8 kHz receiver, which the identity reply names (byte 4 = 0x02).

use std::collections::BTreeMap;

use super::budget::{self, gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Limits, Onboard};
use crate::protocol::{Settings, STAGES};

pub const VID: u16 = 0x093A;
const PID_DONGLE: u16 = 0x522C;
const PID_WIRED: u16 = 0x622C;
const IDS: &[(u16, u16)] = &[(VID, PID_DONGLE), (VID, PID_WIRED)];

const REPORT: u8 = 0x09;
const CMD_POLL: u8 = 0x01;
const CMD_DPI: u8 = 0x02;
const CMD_CYCLE: u8 = 0x03;
const Q_POLL: u8 = 0x81;
const Q_DPI: u8 = 0x82;
const Q_CYCLE: u8 = 0x83;
const Q_IDENTITY: u8 = 0x8F;
const STAGE_COUNT: u8 = 6;

const DPI_MIN: u16 = 50;
const DPI_STEP: u16 = 50;
const DPI_MAX_3950: u16 = 45000;
const DPI_MAX_3395: u16 = 32000;

/// wire value -> Hz
const POLL_WIRE: [(u8, u16); 7] = [(3, 125), (2, 250), (1, 500), (0, 1000), (6, 2000), (5, 4000), (4, 8000)];
const RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// The cable and a receiver that is not the 8 kHz one.
const R_SLOW: [u16; 4] = [125, 250, 500, 1000];
const R_NEED_DONGLE: [u16; 3] = [2000, 4000, 8000];

fn wire_of(hz: u16) -> Option<u8> {
    POLL_WIRE.iter().find(|p| p.1 == hz).map(|p| p.0)
}

fn dpi_ok(d: u16, max: u16) -> bool {
    (DPI_MIN..=max).contains(&d) && d % DPI_STEP == 0
}

fn pl(v: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 8];
    p[..v.len()].copy_from_slice(v);
    p
}

fn req_dpi_set(stage: u8, dpi: u16) -> Vec<u8> {
    let wire = dpi / DPI_STEP - 1;
    pl(&[CMD_DPI, stage, wire as u8, (wire >> 8) as u8, 0, 0, 0, 0])
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(REPORT, d) = x else { return false };
    if d.len() != 8 {
        return false;
    }
    let zero = |from: usize| d[from..].iter().all(|&b| b == 0);
    match d[0] {
        CMD_POLL => POLL_WIRE.iter().any(|p| p.0 == d[1]) && zero(2),
        CMD_DPI => {
            let dpi = (u16::from_le_bytes([d[2], d[3]]) as u32 + 1) * DPI_STEP as u32;
            d[1] < STAGE_COUNT && dpi <= DPI_MAX_3950 as u32 && dpi_ok(dpi as u16, DPI_MAX_3950) && d[4..8] == [0, 0, 0, 0]
        }
        CMD_CYCLE => (1..=STAGE_COUNT).contains(&d[1]) && d[2] < d[1] && zero(3),
        Q_POLL | Q_CYCLE | Q_IDENTITY => zero(1),
        Q_DPI => d[1] < STAGE_COUNT && d[2] <= 2 && zero(3),
        _ => false,
    }
}

/// A reply the mouse gave for exactly this request.
fn matches(f: &[u8], cmd: u8, sub: Option<u8>, axis: Option<u8>) -> bool {
    f.len() >= 3 && f[0] == REPORT && f[1] == cmd && sub.is_none_or(|s| f[2] == s) && axis.is_none_or(|a| f.get(8) == Some(&a))
}

/// Sends the query and reads feature report 9 until its echo fits (the reply buffer is shared and may be stale).
fn ask(l: &mut dyn Link, req: Vec<u8>, sub: Option<u8>, axis: Option<u8>) -> Result<Vec<u8>, String> {
    let cmd = req[0];
    l.send(&Xfer::Feature(REPORT, req))?;
    for _ in 0..6 {
        gap(15);
        let r = l.get_feature(REPORT)?;
        if matches(&r, cmd, sub, axis) {
            return Ok(r);
        }
    }
    Err("mouse tidak menjawab".into())
}

struct Identity {
    model: &'static str,
    paw3950: bool,
    /// Connected through the 8 kHz receiver.
    fast: bool,
}

fn model_of(code: u8) -> Option<&'static str> {
    Some(match code {
        0x01 => "Ghero",
        0x02 => "G23",
        0x03 => "G24",
        0x06 => "Zero 29",
        0x08 | 0x0E => "G23V2",
        0x09 => "Zero 39",
        _ => return None,
    })
}

fn decode_identity(f: &[u8]) -> Option<Identity> {
    if f.len() < 7 || f[0] != REPORT || f[1] != Q_IDENTITY || f[2] != 0x01 {
        return None;
    }
    // the sensor slot moves with the receiver: either one saying 0xF1 means PAW3950
    Some(Identity { model: model_of(f[3])?, paw3950: f[5] == 0xF1 || f[6] == 0xF1, fast: f[4] == 0x02 })
}

const fn caps(id: &'static str, name: &'static str, max: u16) -> Caps {
    Caps {
        id,
        name,
        models: &["Incott Ghero", "Incott G23", "Incott G24", "Incott G23V2", "Incott Zero 29", "Incott Zero 39"],
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max: max,
        dpi_step: DPI_STEP,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: STAGE_COUNT,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras: &[],
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps("incott", "Incott", DPI_MAX_3950);
static C_3395: Caps = caps("incott", "Incott", DPI_MAX_3395);

pub static SPEC: Spec = Spec {
    brand: "Incott",
    pages: &[(VID, 0xFF05, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Incott {
    wired: bool,
    fast: bool,
    max: u16,
}

impl Incott {
    fn max(&self) -> u16 {
        if self.max == 0 { DPI_MAX_3950 } else { self.max }
    }
}

impl Proto for Incott {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        self.wired = pid == PID_WIRED;
        // the identity query (`09 8f 00`), read-only; this collection must echo it
        let f = ask(l, pl(&[Q_IDENTITY, 0]), None, None).ok()?;
        let id = decode_identity(&f)?;
        self.max = if id.paw3950 { DPI_MAX_3950 } else { DPI_MAX_3395 };
        self.fast = !self.wired && id.fast;
        let caps: &'static Caps = if id.paw3950 { &CAPS } else { &C_3395 };
        let (mode, cable) = if self.wired { (MODE_CABLE, true) } else { (MODE_DONGLE, false) };
        let name = format!("Incott {}{}", id.model, if id.paw3950 { " Pro" } else { "" });
        Some(Ident { model: name, caps, known: true, mode, cable })
    }

    fn limits(&self) -> Option<Limits> {
        Some(if self.fast {
            Limits { rates_hz: Some(RATES.to_vec()), ..Default::default() }
        } else {
            Limits { rates_hz: Some(R_SLOW.to_vec()), rates_need_dongle: Some(R_NEED_DONGLE.to_vec()), ..Default::default() }
        })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let f = ask(l, pl(&[Q_CYCLE]), None, None)?;
        let (count, active) = (f[2], f[3]);
        if !(1..=STAGE_COUNT).contains(&count) || active >= count {
            return Err("siklus DPI tidak dikenal".into());
        }
        let mut dpi = [0u16; STAGES];
        for s in 0..count {
            // X axis of the stage (axis byte 1), echoed at byte 8
            let f = ask(l, pl(&[Q_DPI, s, 1]), Some(s), Some(1))?;
            let d = (u16::from_le_bytes([f[3], f[4]]) as u32 + 1) * DPI_STEP as u32;
            if d < DPI_MIN as u32 || d > DPI_MAX_3950 as u32 {
                return Err("nilai DPI tidak dikenal".into());
            }
            dpi[s as usize] = d as u16;
        }
        let f = ask(l, pl(&[Q_POLL]), None, None)?;
        let hz = POLL_WIRE.iter().find(|p| p.0 == f[2]).map(|p| p.1);
        let rate_idx = hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1);
        Ok(Settings { rate_idx, dpi_count: count, active_stage: active + 1, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                if !dpi_ok(new.dpi[n], self.max()) {
                    return Err(format!("DPI {} di luar batas", new.dpi[n]));
                }
                l.send(&Xfer::Feature(REPORT, req_dpi_set(n as u8, new.dpi[n])))?;
                gap(30);
            }
        }
        if new.active_stage != cur.active_stage {
            l.send(&Xfer::Feature(REPORT, pl(&[CMD_CYCLE, cur.dpi_count, new.active_stage - 1])))?;
            gap(30);
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            if hz > 1000 && !self.fast {
                return Err("polling di atas 1000 Hz butuh receiver 8K".into());
            }
            l.send(&Xfer::Feature(REPORT, pl(&[CMD_POLL, wire_of(hz).ok_or("polling tidak diizinkan")?])))?;
            gap(30);
        }
        Ok(())
    }
}

pub fn incott() -> Engine<Incott> {
    Engine::new(Incott::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    #[test]
    fn frames_match_openmouse() {
        assert_eq!(req_dpi_set(2, 25000), [0x02, 2, 0xF3, 0x01, 0, 0, 0, 0]);
        assert_eq!(wire_of(1000), Some(0));
        assert_eq!(wire_of(125), Some(3));
        assert_eq!(wire_of(8000), Some(4));
        // 1600 -> wire 0x1f (OpenMouse capture: 400/800/1600/2400/3200/6400 = 0x07/0x0f/0x1f/0x2f/0x3f/0x7f)
        assert_eq!(&req_dpi_set(0, 1600)[2..4], &[0x1f, 0]);
        assert_eq!(&req_dpi_set(0, 400)[2..4], &[0x07, 0]);
        assert_eq!(&req_dpi_set(0, 6400)[2..4], &[0x7f, 0]);
    }

    #[test]
    fn identity_decodes_the_captures() {
        let f = [9, 0x8f, 1, 0x0e, 2, 0xf0, 0xf1, 0, 0xff];
        let i = decode_identity(&f).unwrap();
        assert_eq!((i.model, i.paw3950), ("G23V2", true));
        // cable only: the 0xF1 sits one byte earlier
        let i = decode_identity(&[9, 0x8f, 1, 0x0e, 0, 0xf1, 0, 0, 0]).unwrap();
        assert!(i.paw3950);
        assert!(!decode_identity(&[9, 0x8f, 1, 0x02, 0, 0xf0, 0, 0, 0]).unwrap().paw3950);
        assert!(decode_identity(&[9, 0x8f, 2, 0x0e, 0, 0, 0, 0, 0]).is_none(), "guard");
        assert!(decode_identity(&[9, 0x8f, 1, 0x7f, 0, 0, 0, 0, 0]).is_none(), "unknown model");
        assert!(decode_identity(&[9, 0x8e, 1, 0x0e, 0, 0, 0, 0, 0]).is_none());
    }

    #[test]
    fn whitelist_is_polling_dpi_cycle_and_the_four_queries() {
        let f = |d: Vec<u8>| Xfer::Feature(9, d);
        assert!(allowed(&f(pl(&[1, 0]))));
        assert!(allowed(&f(pl(&[1, 4]))) && !allowed(&f(pl(&[1, 7]))));
        assert!(allowed(&f(req_dpi_set(5, 45000))));
        assert!(!allowed(&f(req_dpi_set(6, 800))));
        assert!(!allowed(&f(pl(&[2, 0, 0xff, 0xff, 0, 0, 0, 0]))), "above 45000");
        assert!(!allowed(&f(pl(&[2, 0, 0x1f, 0, 0, 0, 0, 1]))), "axis byte is not written");
        assert!(allowed(&f(pl(&[3, 4, 3]))));
        assert!(!allowed(&f(pl(&[3, 4, 4]))));
        for q in [Q_POLL, Q_CYCLE, Q_IDENTITY] {
            assert!(allowed(&f(pl(&[q]))));
        }
        assert!(allowed(&f(pl(&[Q_DPI, 3, 1]))));
        // buttons, macros, LED, sensor, timing, receiver LED, battery, profile
        for c in [0x04u8, 0x05, 0x06, 0x07, 0x08, 0x8e, 0x86, 0x89, 0x09] {
            assert!(!allowed(&f(pl(&[c, 1, 1]))), "{c:#x}");
        }
        assert!(!allowed(&Xfer::Output(9, pl(&[1, 0]))));
    }

    struct M {
        count: u8,
        active: u8,
        x: [u16; 6],
        poll: u8,
        latched: Vec<u8>,
        sets: Vec<Vec<u8>>,
        stale: bool,
        /// Identity byte 4.
        rx: u8,
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, _| {
            let mut m = a.lock().unwrap();
            let d = x.data().to_vec();
            let mut r = vec![9u8, d[0], d[1], 0, 0, 0, 0, 0, 0];
            match d[0] {
                CMD_POLL => {
                    m.poll = d[1];
                    m.sets.push(d);
                    return;
                }
                CMD_DPI => {
                    let w = u16::from_le_bytes([d[2], d[3]]);
                    m.x[d[1] as usize] = (w + 1) * 50;
                    m.sets.push(d);
                    return;
                }
                CMD_CYCLE => {
                    m.count = d[1];
                    m.active = d[2];
                    m.sets.push(d);
                    return;
                }
                Q_POLL => r[2] = m.poll,
                Q_CYCLE => {
                    r[2] = m.count;
                    r[3] = m.active;
                }
                Q_DPI => {
                    let w = m.x[d[1] as usize] / 50 - 1;
                    r[3] = w as u8;
                    r[4] = (w >> 8) as u8;
                    r[8] = d[2];
                }
                Q_IDENTITY => r = vec![9, 0x8f, 1, 0x0e, m.rx, 0xf0, 0xf1, 0, 0xff],
                _ => {}
            }
            m.latched = r;
        });
        let b = m.clone();
        s.on_get = Box::new(move |_| {
            let mut m = b.lock().unwrap();
            if m.stale {
                // the first read after a request still shows the previous reply
                m.stale = false;
                return vec![9, 0x85, 0, 0, 0, 0, 0, 0, 0];
            }
            m.latched.clone()
        });
        s
    }

    fn mouse() -> Arc<Mutex<M>> {
        Arc::new(Mutex::new(M { count: 6, active: 1, x: [400, 800, 1600, 2400, 3200, 6400], poll: 0, latched: vec![], sets: vec![], stale: false, rx: 2 }))
    }

    #[test]
    fn identify_picks_caps_by_sensor_and_link() {
        let m = mouse();
        let mut s = sim(&m);
        let mut p = Incott::default();
        let id = p.identify(&mut s, VID, PID_WIRED, "", true).unwrap();
        assert_eq!(id.model, "Incott G23V2 Pro");
        assert!(id.cable && id.caps.dpi_max == 45000);
        let slow = Limits { rates_hz: Some(R_SLOW.to_vec()), rates_need_dongle: Some(vec![2000, 4000, 8000]), ..Default::default() };
        assert_eq!(p.limits(), Some(slow.clone()), "the cable, whatever byte 4 says");
        let id = p.identify(&mut s, VID, PID_DONGLE, "", true).unwrap();
        assert!(!id.cable);
        assert_eq!(p.limits().unwrap().rates_hz, Some(RATES.to_vec()));
        // a receiver that does not say it is the 8 kHz one
        m.lock().unwrap().rx = 0;
        p.identify(&mut s, VID, PID_DONGLE, "", true).unwrap();
        assert_eq!(p.limits(), Some(slow));
        assert!(p.identify(&mut s, VID, 0x1234, "", false).is_none());
    }

    #[test]
    fn reads_and_writes_without_touching_other_stages() {
        let m = mouse();
        let mut e = incott();
        e.sim = Some(sim(&m));
        e.proto = Incott { wired: false, fast: true, max: 45000 };
        e.set_ident(testkit::ident("g", &CAPS, true));
        let (cx, _) = testkit::ctx();
        m.lock().unwrap().stale = true;
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx), (6, 2, 4));
        assert_eq!(&cur.dpi[..6], &[400, 800, 1600, 2400, 3200, 6400]);
        let mut new = cur.clone();
        new.dpi[2] = 25000;
        new.active_stage = 3;
        new.rate_idx = 7; // 8000 Hz
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.x, [400, 800, 25000, 2400, 3200, 6400]);
        assert_eq!((m.count, m.active, m.poll), (6, 2, 4));
        assert_eq!(m.sets.len(), 3);
    }

    #[test]
    fn a_dpi_over_the_sensor_limit_is_refused() {
        let m = mouse();
        let mut e = incott();
        e.sim = Some(sim(&m));
        e.proto = Incott { wired: true, fast: false, max: 32000 };
        e.set_ident(testkit::ident("g", &C_3395, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 40000;
        assert!(e.apply_settings(&cx, new).is_err());
        let mut new = cur.clone();
        new.rate_idx = 5; // 2000 Hz: not over the cable
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(m.lock().unwrap().sets.is_empty());
    }
}
