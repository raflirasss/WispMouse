// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/bytech/index.ts, src/drivers/bytech/hid.ts
//! Bytech / IPI Float 88 ("PIAO", VID 0x372E, PID 1014 receiver / 1015 cable; collection 0xFF00:0x01, feature report 3).
//! Recognised and shown with its battery only: the OpenMouse driver has no hardware notes or captures, never reads its
//! writes back and has a known bug that drops edits to inactive DPI stages.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/bytech/index.ts, src/drivers/bytech/hid.ts.
//! See docs/bytech-protocol.md.
//!
//! Unlike OpenMouse (which accepts any 0x372E device with this collection) only the two PIDs are claimed.
//! The two requests are SET_FEATURE queries (the read path of this protocol is a feature write): the sensor query
//! `E9 50 00 0A 4F 40` and the basic info `22 50 00 02 4F 81`. Nothing else is whitelisted.

use super::budget::{self, detect_caps, gap, Engine, Ident, Link, Proto, Spec, Xfer, MODE_CABLE, MODE_DONGLE};
use super::Caps;
use crate::protocol::{Battery, Settings};

pub const VID: u16 = 0x372E;
const IDS: &[(u16, u16)] = &[(VID, 0x1014), (VID, 0x1015)];

pub static CAPS: Caps = detect_caps("bytech", "Bytech", &["IPI Float 88"], true, IDS);

fn frame(cmd: u8, addr: u8) -> Vec<u8> {
    let mut d = vec![0u8; 63];
    d[1] = 0x50;
    d[3] = cmd;
    d[4] = 0x4F;
    d[5] = addr;
    d[0] = d[1..].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    d
}

fn allowed(x: &Xfer) -> bool {
    matches!(x, Xfer::Feature(3, d) if *d == frame(0x0A, 0x40) || *d == frame(0x02, 0x81))
}

pub static SPEC: Spec = Spec {
    brand: "Bytech",
    pages: &[(VID, 0xFF00, Some(1))],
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
pub struct Bytech;

/// SET the query, wait, GET; the reply must echo the command at [3] (after dropping a leading report id).
fn ask(l: &mut dyn Link, cmd: u8, addr: u8) -> Option<Vec<u8>> {
    for _ in 0..6 {
        l.send(&Xfer::Feature(3, frame(cmd, addr))).ok()?;
        gap(30);
        let r = l.get_feature(3).ok()?;
        let r = if r.len() == 64 && r[0] == 3 { r[1..].to_vec() } else { r };
        if r.len() >= 15 && r[3] == cmd {
            return Some(r);
        }
        gap(40);
    }
    None
}

impl Proto for Bytech {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || !matches!(pid, 0x1014 | 0x1015) {
            return None;
        }
        l.drain().ok()?;
        ask(l, 0x0A, 0x40)?;
        let (mode, cable) = if pid == 0x1014 { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: "IPI Float 88".into(), caps: &CAPS, known: true, mode, cable })
    }

    fn read(&mut self, _: &mut dyn Link) -> Result<Settings, String> {
        Err("tidak ada setting yang bisa dibaca".into())
    }

    fn write(&mut self, _: &mut dyn Link, _: &Settings, _: &Settings) -> Result<(), String> {
        Err("hanya dikenali".into())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = ask(l, 0x02, 0x81)?;
        match r[5] {
            0xE4 => Some(Battery { percent: Some(100), charging: false, ..Battery::now() }),
            p if p <= 100 => Some(Battery { percent: Some(p).filter(|&p| p > 0), charging: false, ..Battery::now() }),
            _ => None,
        }
    }
}

pub fn bytech() -> Engine<Bytech> {
    Engine::new(Bytech)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn frames_match_openmouse() {
        assert_eq!(&frame(0x0A, 0x40)[..6], &[0xE9, 0x50, 0x00, 0x0A, 0x4F, 0x40]);
        assert_eq!(&frame(0x02, 0x81)[..6], &[0x22, 0x50, 0x00, 0x02, 0x4F, 0x81]);
    }

    fn sim(batt: u8) -> budget::Sim {
        let last = Arc::new(Mutex::new(vec![0u8; 63]));
        let mut s = budget::Sim::new(allowed);
        let (a, b) = (last.clone(), last);
        s.on_send = Box::new(move |x, _| {
            let d = x.data();
            let mut r = vec![0u8; 63];
            r[3] = d[3];
            r[5] = batt;
            *a.lock().unwrap() = r;
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().clone());
        s
    }

    #[test]
    fn identifies_only_its_two_pids_and_reads_the_battery() {
        let mut s = sim(0xE4);
        assert!(Bytech.identify(&mut s, VID, 0x1014, "", true).is_some());
        assert!(Bytech.identify(&mut s, VID, 0x1016, "", true).is_none());
        assert!(Bytech.identify(&mut s, VID, 0x1014, "", false).is_none());
        assert_eq!(Bytech.battery(&mut s).unwrap().percent, Some(100));
        let mut s = sim(73);
        assert_eq!(Bytech.battery(&mut s).unwrap().percent, Some(73));
        let mut s = sim(150);
        assert!(Bytech.battery(&mut s).is_none());
        assert!(!allowed(&Xfer::Feature(3, frame(0x31, 0x35))), "writes are not whitelisted");
    }
}
