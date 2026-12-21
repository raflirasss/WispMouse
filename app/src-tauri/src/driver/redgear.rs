// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/redgear/index.ts, src/drivers/redgear/hid.ts
//! Redgear X13 Pro (VID 0x1B80, PID 0xB412, "MECHREV Gaming Mouse"), cable only. One 39-byte feature report 3 holds the DPI
//! index, the polling index and the lighting; a change reads the report fresh, edits one byte and sends it all back.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/redgear/index.ts, src/drivers/redgear/hid.ts.
//! See docs/motospeed-redgear-protocol.md.

use std::collections::BTreeMap;

use super::budget::{Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE};
use super::{Caps, Onboard};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x1B80;
const IDS: &[(u16, u16)] = &[(VID, 0xB412)];
const DPIS: [u16; 7] = [400, 800, 1200, 2400, 3200, 4000, 4800];
const RATES: [u16; 4] = [125, 250, 500, 1000];

fn allowed(x: &Xfer) -> bool {
    matches!(x, Xfer::Feature(3, d) if d.len() == 39 && d[0] <= 6 && d[1] <= 3)
}

pub static CAPS: Caps = Caps {
    id: "redgear-x13",
    name: "Redgear",
    models: &["Redgear X13 Pro"],
    verified: false,
    settings: true,
    dpi_min: 400,
    dpi_max: 4800,
    dpi_step: 400,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 1,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "Tutup app resmi Redgear dulu",
    official_exe: None,
    usb_ids: IDS,
};

fn path_ok(c: &crate::hid::Collection, _: bool) -> bool {
    c.feature_len == 40
}

pub static SPEC: Spec = Spec {
    brand: "Redgear",
    pages: &[(VID, 0xFF00, Some(1))],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok,
};

#[derive(Default)]
pub struct Redgear;

/// The 39-byte payload (the report id is stripped when it comes back).
fn get(l: &mut dyn Link) -> Result<Vec<u8>, String> {
    let r = l.get_feature(3)?;
    let p = match r.len() {
        40 if r[0] == 3 => r[1..].to_vec(),
        39 => r,
        _ => return Err("balasan report 3 tidak dikenal".into()),
    };
    if p[0] > 6 || p[1] > 3 {
        return Err("nilai DPI/polling tidak dikenal".into());
    }
    Ok(p)
}

impl Proto for Redgear {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || pid != 0xB412 {
            return None;
        }
        get(l).ok()?;
        Some(Ident { model: "Redgear X13 Pro".into(), caps: &CAPS, known: true, mode: MODE_CABLE, cable: true })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let p = get(l)?;
        let mut dpi = [0u16; STAGES];
        dpi[0] = DPIS[p[0] as usize];
        Ok(Settings { rate_idx: p[1] + 1, dpi_count: 1, active_stage: 1, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let mut p = get(l)?;
        if new.dpi[0] != cur.dpi[0] {
            p[0] = DPIS.iter().position(|&d| d == new.dpi[0]).ok_or("DPI harus 400/800/1200/2400/3200/4000/4800")? as u8;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            p[1] = new.rate_idx - 1;
        }
        l.send(&Xfer::Feature(3, p))
    }

    fn battery(&mut self, _: &mut dyn Link) -> Option<Battery> {
        None
    }
}

pub fn redgear() -> Engine<Redgear> {
    Engine::new(Redgear)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    const FIXTURE: [u8; 40] = [
        0x03, 0x05, 0x03, 0x31, 0x00, 0xFF, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00,
        0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00,
    ];

    fn sim(m: &Arc<Mutex<Vec<u8>>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let (a, b) = (m.clone(), m.clone());
        s.on_send = Box::new(move |x, _| {
            let mut m = a.lock().unwrap();
            m.splice(1.., x.data().iter().copied());
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().clone());
        s
    }

    #[test]
    fn reads_the_native_capture_and_changes_one_byte() {
        let m = Arc::new(Mutex::new(FIXTURE.to_vec()));
        let mut s = sim(&m);
        assert!(Redgear.identify(&mut s, VID, 0xB412, "", true).is_some());
        assert!(Redgear.identify(&mut s, VID, 0xB413, "", false).is_none());
        let mut e = redgear();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("x", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi[0], cur.rate_idx), (4000, 4));
        let mut new = cur.clone();
        new.dpi[0] = 2400;
        e.apply_settings(&cx, new).unwrap();
        let mut want = FIXTURE.to_vec();
        want[1] = 3;
        assert_eq!(*m.lock().unwrap(), want, "byte 2 (0x31) and the lighting stay as they were");
        let mut bad = cur;
        bad.dpi[0] = 1600;
        assert!(e.apply_settings(&cx, bad).is_err());
    }

    #[test]
    fn polling_index_and_a_stripped_reply() {
        let m = Arc::new(Mutex::new(FIXTURE.to_vec()));
        let mut e = redgear();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("x", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let mut s = e.fresh_settings(&cx).unwrap().unwrap();
        s.rate_idx = 1;
        e.apply_settings(&cx, s).unwrap();
        assert_eq!(m.lock().unwrap()[2], 0);
        assert!(CAPS.rates_hz.iter().all(|&r| r <= 1000));
        assert!(!allowed(&Xfer::Feature(4, vec![0; 39])), "buttons and macros live in report 4");
    }
}
