// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/motospeed/index.ts, src/drivers/motospeed/hid.ts
//! Motospeed X6 (VID 0x0BDA, the Realtek id: claimed only by PID FFE0 / FFF1 plus the 0xFFC1 collection).
//! Settings come back as input report 0xB4 after output report 0xB3 `06`; changes go out as 20-byte output report 0xB5.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/motospeed/index.ts, src/drivers/motospeed/hid.ts.
//! See docs/motospeed-redgear-protocol.md.

use std::collections::BTreeMap;

use super::budget::{self, gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Onboard};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x0BDA;
const IDS: &[(u16, u16)] = &[(VID, 0xFFE0), (VID, 0xFFF1)];
/// The mouse's polling table is [125, 500, 1000, 2000, 4000, 8000]; 8000 Hz is never offered or written.
const RATES: [u16; 5] = [125, 500, 1000, 2000, 4000];

fn allowed(x: &Xfer) -> bool {
    match x {
        Xfer::Output(0xB3, d) => d.len() == 63 && d[0] == 0x06 && d[1..].iter().all(|&b| b == 0),
        Xfer::Output(0xB5, d) if d.len() == 20 => match d[0] {
            0x40 => d[1] == 0xFF && d[3] == 0xFF && d[2] < 5 && (1..=5).contains(&d[14]) && d[15..].iter().all(|&b| b == 0)
                && (0..5).all(|n| { let v = u16::from_le_bytes([d[4 + 2 * n], d[5 + 2 * n]]); n >= d[14] as usize || (100..=26000).contains(&v) }),
            0x41 => d[1] == 0xFF && d[2] <= 4 && d[3] == 0xFF && d[4..] == POLL_TABLE,
            0x43 => d[1] <= 20 && d[2..].iter().all(|&b| b == 0),
            _ => false,
        },
        _ => false,
    }
}

const POLL_TABLE: [u8; 16] = [0x7D, 0x00, 0xF4, 0x01, 0xE8, 0x03, 0xD0, 0x07, 0xA0, 0x0F, 0x40, 0x1F, 0, 0, 0, 0];

const fn caps(models: &'static [&'static str], verified: bool, battery: bool) -> Caps {
    Caps {
        id: "motospeed",
        name: "Motospeed",
        models,
        verified,
        settings: true,
        dpi_min: 100,
        dpi_max: 26000,
        dpi_step: 100,
        rates_hz: &RATES,
        debounce_max: 20,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 5,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras: &[],
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps(&["Motospeed X6"], false, true);
static C_WIRELESS: Caps = caps(&["Motospeed X6"], false, true);
static C_WIRED: Caps = caps(&["Motospeed X6"], false, false);

pub static SPEC: Spec = Spec {
    brand: "Motospeed",
    pages: &[(VID, 0xFFC1, None)],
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
pub struct Motospeed {
    wireless: bool,
}

/// The raw settings reply (without the report id), at least 20 bytes.
fn raw(l: &mut dyn Link) -> Result<Vec<u8>, String> {
    l.drain()?;
    l.send(&Xfer::Output(0xB3, {
        let mut v = vec![0u8; 63];
        v[0] = 6;
        v
    }))?;
    let r = wait_for(l, 2000, |r| r.len() >= 21 && r[0] == 0xB4 && r[1] == 0x06)?;
    Ok(r[1..].to_vec())
}

impl Proto for Motospeed {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || !matches!(pid, 0xFFE0 | 0xFFF1) {
            return None;
        }
        self.wireless = pid == 0xFFE0;
        let d = raw(l).ok()?;
        decode(&d).ok()?;
        let (caps, mode, cable) = if self.wireless { (&C_WIRELESS, MODE_DONGLE, false) } else { (&C_WIRED, MODE_CABLE, true) };
        Some(Ident { model: "Motospeed X6".into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        decode(&raw(l)?)
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let d = raw(l)?;
        decode(&d)?;
        let dpi_changed = new.dpi != cur.dpi || new.active_stage != cur.active_stage;
        if dpi_changed {
            let mut v = vec![0u8; 20];
            v[0] = 0x40;
            v[1] = 0xFF;
            v[2] = new.active_stage - 1;
            v[3] = 0xFF;
            v[4..14].copy_from_slice(&d[5..15]); // slots the mouse does not use stay as they were
            for n in 0..cur.dpi_count as usize {
                v[4 + 2 * n..6 + 2 * n].copy_from_slice(&new.dpi[n].to_le_bytes());
            }
            v[14] = cur.dpi_count;
            l.send(&Xfer::Output(0xB5, v))?;
            gap(100);
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let mut v = vec![0u8; 20];
            v[0] = 0x41;
            v[1] = 0xFF;
            v[2] = new.rate_idx - 1;
            v[3] = 0xFF;
            v[4..].copy_from_slice(&POLL_TABLE);
            l.send(&Xfer::Output(0xB5, v))?;
            gap(100);
        }
        if new.debounce_ms != cur.debounce_ms {
            let mut v = vec![0u8; 20];
            v[0] = 0x43;
            v[1] = new.debounce_ms.min(20);
            l.send(&Xfer::Output(0xB5, v))?;
            gap(100);
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if !self.wireless {
            return None;
        }
        let d = raw(l).ok()?;
        let p = d[19] & 0x7F;
        (p <= 100).then(|| Battery { percent: Some(p).filter(|&p| p > 0), charging: d[19] & 0x80 != 0, ..Battery::now() })
    }
}

fn decode(d: &[u8]) -> Result<Settings, String> {
    if d.len() < 20 || d[0] != 6 {
        return Err("balasan setting tidak dikenal".into());
    }
    let count = d[16] as usize;
    let active = d[4] as usize;
    if !(1..=5).contains(&count) || active >= count {
        return Err("jumlah stage tidak dikenal".into());
    }
    let mut dpi = [0u16; STAGES];
    for n in 0..count {
        dpi[n] = u16::from_le_bytes([d[5 + 2 * n], d[6 + 2 * n]]);
        if !(100..=26000).contains(&dpi[n]) {
            return Err("DPI di luar batas".into());
        }
    }
    // the polling index sits in the high nibble; 8000 Hz (index 5) and anything else is shown as "unchanged"
    let rate_idx = match d[2] >> 4 {
        i @ 0..=4 => i + 1,
        _ => KEEP,
    };
    if d[17] > 20 {
        return Err("debounce di luar batas".into());
    }
    Ok(Settings { rate_idx, dpi_count: count as u8, active_stage: active as u8 + 1, dpi, scroll_reversed: false, debounce_ms: d[17], extras: BTreeMap::new() })
}

pub fn motospeed() -> Engine<Motospeed> {
    Engine::new(Motospeed::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    const CAPTURE: [u8; 20] = [0x06, 0x00, 0x22, 0x22, 0x02, 0x90, 0x01, 0x20, 0x03, 0xB0, 0x04, 0x80, 0x0C, 0xC0, 0x12, 0x0D, 0x05, 0x05, 0x01, 0x2E];

    #[test]
    fn captured_reply_decodes() {
        let s = decode(&CAPTURE).unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (3, 5, 3, 5));
        assert_eq!(&s.dpi[..5], &[400, 800, 1200, 3200, 4800]);
        // 8000 Hz is only ever shown as unchanged
        let mut d = CAPTURE;
        d[2] = 0x55;
        assert_eq!(decode(&d).unwrap().rate_idx, KEEP);
        d[2] = 0x22;
        d[16] = 6;
        assert!(decode(&d).is_err());
    }

    #[test]
    fn whitelist_matches_the_vendor_commands() {
        let ok = |v: Vec<u8>| allowed(&Xfer::Output(0xB5, v));
        let mut dpi = vec![0x40, 0xFF, 2, 0xFF, 0x90, 1, 0x20, 3, 0x40, 6, 0x80, 0x0C, 0xC0, 0x12, 5];
        dpi.resize(20, 0);
        assert!(ok(dpi.clone()));
        dpi[2] = 5;
        assert!(!ok(dpi));
        let mut p = vec![0x41, 0xFF, 5, 0xFF];
        p.extend(POLL_TABLE);
        assert!(!ok(p.clone()), "index 5 is 8000 Hz");
        p[2] = 4;
        assert!(ok(p));
        assert!(!ok({ let mut v = vec![0x42, 1, 1, 1, 2, 0, 1, 1]; v.resize(20, 0); v }), "general settings are not written");
        assert!(!ok({ let mut v = vec![0x0A, 1, 2]; v.resize(20, 0); v }), "sleep is not written");
        assert!(!allowed(&Xfer::Output(0xB3, { let mut v = vec![0x52; 1]; v.resize(63, 0); v })), "button remap");
        assert!(allowed(&Xfer::Output(0xB3, { let mut v = vec![6]; v.resize(63, 0); v })));
    }

    fn sim(m: &Arc<Mutex<Vec<u8>>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let mut m = a.lock().unwrap();
            let d = x.data().to_vec();
            match (x.id(), d[0]) {
                (0xB3, 6) => {
                    // a battery packet comes first and is ignored
                    q.push_back(vec![0xB4, 0x52, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
                    let mut r = vec![0xB4];
                    r.extend(m.iter());
                    q.push_back(r);
                }
                (0xB5, 0x40) => {
                    m[4] = d[2];
                    m[5..15].copy_from_slice(&d[4..14]);
                    m[16] = d[14];
                }
                (0xB5, 0x41) => m[2] = (d[2] << 4) | d[2],
                (0xB5, 0x43) => m[17] = d[1],
                _ => {}
            }
        });
        s
    }

    #[test]
    fn identify_and_write_round_trip() {
        let m = Arc::new(Mutex::new(CAPTURE.to_vec()));
        let mut s = sim(&m);
        let id = Motospeed::default().identify(&mut s, VID, 0xFFE0, "", true).unwrap();
        assert!(id.caps.battery && !id.cable);
        assert!(Motospeed::default().identify(&mut s, VID, 0x1234, "", false).is_none());
        let mut e = motospeed();
        e.sim = Some(sim(&m));
        e.proto = Motospeed { wireless: true };
        e.set_ident(testkit::ident("x", &C_WIRELESS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[2] = 1600;
        new.active_stage = 1;
        new.rate_idx = 5;
        new.debounce_ms = 7;
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(&m[5..15], &[0x90, 0x01, 0x20, 0x03, 0x40, 0x06, 0x80, 0x0C, 0xC0, 0x12]);
        assert_eq!((m[4], m[2] >> 4, m[17], m[16]), (0, 4, 7, 5));
        assert_eq!(m[19], 0x2E, "nothing else changed");
    }

    #[test]
    fn battery_is_wireless_only() {
        let m = Arc::new(Mutex::new(CAPTURE.to_vec()));
        let mut s = sim(&m);
        let mut p = Motospeed { wireless: true };
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(46));
        p.wireless = false;
        assert!(p.battery(&mut s).is_none());
        assert!(C_WIRELESS.rates_hz.iter().all(|&r| r < 8000));
    }
}
