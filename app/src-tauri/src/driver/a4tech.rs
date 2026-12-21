// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/a4tech/index.ts, src/drivers/a4tech/a4tech-hid.ts
//! A4Tech Bloody R36 Ultra (09DA:FA38, 2.4 GHz WaveLink receiver; collection usage page 0xFF32, feature report 7).
//! Only the live sensitivity (CPI) and the 1000 / 2000 Hz polling code are touched, through opcode 0x0D, with the
//! level count echoed unchanged. The unit is checked by its family word 0x0438 before every exchange.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/a4tech/index.ts, src/drivers/a4tech/a4tech-hid.ts.
//! See docs/a4tech-aula590-amkette-protocol.md.
//!
//! Left out on purpose: opcodes 0x25 / 0x02 (unlock, memory), 0x2F (flash), 0x11 (brightness), the Bloody
//! W70 Max PIDs (a different protocol with flash programming) and any write whose count differs from the status.

use std::collections::BTreeMap;

use super::budget::{gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_DONGLE};
use super::{Caps, Onboard};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x09DA;
const IDS: &[(u16, u16)] = &[(VID, 0xFA38)];
const RATES: [u16; 2] = [1000, 2000];
const RATE_CODES: [u8; 2] = [0x01, 0x11];

pub static CAPS: Caps = Caps {
    id: "a4tech-bloody",
    name: "A4Tech Bloody",
    models: &["A4Tech Bloody R36 Ultra"],
    verified: false,
    settings: true,
    dpi_min: 100,
    dpi_max: 6000,
    dpi_step: 100,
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
    official_msg: "Tutup app Bloody dulu",
    official_exe: None,
    usb_ids: IDS,
};

fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(7, d) = x else { return false };
    if d.len() != 63 {
        return false;
    }
    match d[0] {
        // info, status request: read-only
        0x1F | 0x06 => d[1..].iter().all(|&b| b == 0),
        // status reporting on / off
        0x09 => d[1..7].iter().all(|&b| b == 0) && d[7] <= 1 && d[8..].iter().all(|&b| b == 0),
        // live sensitivity: only the preset the mouse already reports, linked scale, a CPI code, 1000/2000 Hz
        0x0D => d[1..6].iter().all(|&b| b == 0) && d[7] <= 4 && d[8] < 5 && d[9] == 0x40 && d[10] == 0x40 && matches!(d[12], 0x01 | 0x11) && d[13..].iter().all(|&b| b == 0),
        _ => false,
    }
}

fn path_ok(c: &crate::hid::Collection, _: bool) -> bool {
    c.feature_len == 64
}

pub static SPEC: Spec = Spec {
    brand: "A4Tech",
    pages: &[(VID, 0xFF32, None)],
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
pub struct A4;

fn cmd(l: &mut dyn Link, op: u8, extra: &[(usize, u8)]) -> Result<(), String> {
    let mut d = vec![0u8; 63];
    d[0] = op;
    for &(i, v) in extra {
        d[i] = v;
    }
    l.send(&Xfer::Feature(7, d))
}

struct Status {
    count: u8,
    level: u8,
    code: u8,
    rate: u8,
}

fn status(l: &mut dyn Link) -> Result<Status, String> {
    l.drain()?;
    cmd(l, 0x09, &[(7, 1)])?;
    let mut res = Err("mouse tidak mengirim status".to_string());
    for _ in 0..4 {
        if let Err(e) = cmd(l, 0x06, &[]) {
            res = Err(e);
            break;
        }
        gap(150);
        // the status comes as an input report, the id may or may not be there
        if let Ok(r) = wait_for(l, 300, |r| r.len() >= 14 && r[0] == 7 && r[1] == 1) {
            if (1..=5).contains(&r[8]) && r[9] >= 1 && r[10] == 0x40 && r[11] == 0x40 {
                res = Ok(Status { count: r[8], level: r[9], code: r[12], rate: r[13] });
                break;
            }
        }
    }
    // status reporting is always switched off again
    let _ = cmd(l, 0x09, &[]);
    res
}

fn family(l: &mut dyn Link) -> Option<u8> {
    cmd(l, 0x1F, &[]).ok()?;
    gap(50);
    let r = l.get_feature(7).ok()?;
    let r = if r.len() == 63 { [&[7u8][..], &r].concat() } else { r };
    (r.len() >= 16 && r[0] == 7 && r[1] == 0x1F && (r[10] as u16 | (r[11] as u16) << 8) == 0x0438).then_some(r[12])
}

/// The nominal CPI of a code, rounded to the 100 step the UI offers.
fn code_cpi(code: u8) -> u16 {
    let nominal = (code as u32 + 1) * 44 - 22;
    ((nominal + 50) / 100 * 100) as u16
}

fn cpi_code(cpi: u16) -> Option<u8> {
    if !(100..=6000).contains(&cpi) || cpi % 100 != 0 {
        return None;
    }
    u8::try_from((cpi as u32 + 22) / 44 - 1).ok()
}

impl Proto for A4 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || pid != 0xFA38 {
            return None;
        }
        l.drain().ok()?;
        family(l)?;
        Some(Ident { model: "A4Tech Bloody R36 Ultra".into(), caps: &CAPS, known: true, mode: MODE_DONGLE, cable: false })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        family(l).ok_or("bukan keluarga R36 Ultra")?;
        let s = status(l)?;
        let rate_idx = RATE_CODES.iter().position(|&c| c == s.rate).map_or(KEEP, |i| i as u8 + 1);
        let mut dpi = [0u16; STAGES];
        dpi[0] = code_cpi(s.code);
        Ok(Settings { rate_idx, dpi_count: 1, active_stage: 1, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        family(l).ok_or("bukan keluarga R36 Ultra")?;
        let s = status(l)?;
        if s.level < 1 || s.level > s.count {
            return Err("level aktif di luar jumlah preset".into());
        }
        let code = if new.dpi[0] != cur.dpi[0] { cpi_code(new.dpi[0]).ok_or("CPI harus 100..6000 kelipatan 100")? } else { s.code };
        let rate = if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP { RATE_CODES[new.rate_idx as usize - 1] } else { s.rate };
        if !RATE_CODES.contains(&rate) {
            return Err("kode polling tidak dikenal".into());
        }
        cmd(l, 0x0D, &[(7, s.count), (8, s.level - 1), (9, 0x40), (10, 0x40), (11, code), (12, rate)])?;
        gap(150);
        Ok(())
    }

    fn battery(&mut self, _: &mut dyn Link) -> Option<Battery> {
        None
    }
}

pub fn a4tech() -> Engine<A4> {
    Engine::new(A4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct Dev {
        family: u16,
        st: [u8; 6], // count, level, sx, sy, code, rate
        on: bool,
        sent: Vec<u8>,
    }

    fn sim(d: &Arc<Mutex<Dev>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let (a, b) = (d.clone(), d.clone());
        s.on_send = Box::new(move |x, q| {
            let mut d = a.lock().unwrap();
            let p = x.data().to_vec();
            d.sent.push(p[0]);
            match p[0] {
                0x09 => d.on = p[7] == 1,
                0x06 if d.on => {
                    let mut r = vec![7, 1, 7, 1, 2, 0, 0x40, 0];
                    r.extend([d.st[0], d.st[1], d.st[2], d.st[3], d.st[4], d.st[5]]);
                    r.resize(64, 0);
                    q.push_back(r);
                }
                0x0D => {
                    // level is sent zero-based, the status shows it one-based
                    d.st = [p[7], p[8] + 1, p[9], p[10], p[11], p[12]];
                }
                _ => {}
            }
        });
        s.on_get = Box::new(move |_| {
            let d = b.lock().unwrap();
            let mut r = vec![7, 0x1F, 0, 0, 0, 0, 0, 0, 0, 0x22, d.family as u8, (d.family >> 8) as u8, 0x15];
            r.resize(64, 0);
            r
        });
        s
    }

    fn dev() -> Arc<Mutex<Dev>> {
        Arc::new(Mutex::new(Dev { family: 0x0438, st: [4, 4, 0x40, 0x40, 0x48, 0x11], on: false, sent: vec![] }))
    }

    #[test]
    fn cpi_codes_match_openmouse() {
        for (cpi, code) in [(800, 0x11), (1000, 0x16), (1200, 0x1A), (3200, 0x48)] {
            assert_eq!(cpi_code(cpi), Some(code), "{cpi}");
            assert_eq!(code_cpi(code), cpi, "round trip {cpi}");
        }
        assert_eq!(cpi_code(6100), None);
        assert_eq!(cpi_code(850), None);
    }

    #[test]
    fn whitelist_has_no_flash_unlock_or_brightness() {
        let f = |op: u8, set: &[(usize, u8)]| {
            let mut d = vec![0u8; 63];
            d[0] = op;
            for &(i, v) in set {
                d[i] = v;
            }
            Xfer::Feature(7, d)
        };
        for op in [0x25u8, 0x02, 0x2F, 0x11, 0x03, 0x20, 0x0A, 0x29] {
            assert!(!allowed(&f(op, &[])), "{op:02X}");
        }
        assert!(allowed(&f(0x0D, &[(7, 4), (8, 2), (9, 0x40), (10, 0x40), (11, 0x48), (12, 1)])));
        assert!(!allowed(&f(0x0D, &[(7, 4), (8, 2), (9, 0x40), (10, 0x40), (11, 0x48), (12, 2)])), "500 Hz code");
        assert!(!allowed(&f(0x0D, &[(7, 4), (8, 2), (9, 0x20), (10, 0x40), (11, 0x48), (12, 1)])), "scaled preset");
        assert!(allowed(&f(0x1F, &[])));
    }

    #[test]
    fn identify_refuses_another_family() {
        let d = dev();
        let mut s = sim(&d);
        assert!(A4.identify(&mut s, VID, 0xFA38, "", true).is_some());
        d.lock().unwrap().family = 0x0123;
        assert!(A4.identify(&mut s, VID, 0xFA38, "", true).is_none());
        assert!(A4.identify(&mut s, VID, 0x1865, "", true).is_none(), "Bloody W70 Max is another protocol");
        assert_eq!(d.lock().unwrap().sent.iter().filter(|&&c| c == 0x0D).count(), 0);
    }

    #[test]
    fn writes_sensitivity_and_rate_echoing_the_count() {
        let d = dev();
        let mut e = a4tech();
        e.sim = Some(sim(&d));
        e.set_ident(testkit::ident("a", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi[0], cur.rate_idx), (3200, 2));
        let mut new = cur.clone();
        new.dpi[0] = 1600;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(d.lock().unwrap().st, [4, 4, 0x40, 0x40, 0x23, 0x11]);
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.rate_idx = 1;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(d.lock().unwrap().st, [4, 4, 0x40, 0x40, 0x23, 0x01]);
        assert!(!d.lock().unwrap().on, "status reporting is switched off again");
    }

    #[test]
    fn a_status_that_does_not_parse_blocks_writes() {
        let d = dev();
        d.lock().unwrap().st[0] = 0x84;
        let mut e = a4tech();
        e.sim = Some(sim(&d));
        e.set_ident(testkit::ident("a", &CAPS, true));
        let (cx, _) = testkit::ctx();
        assert!(e.fresh_settings(&cx).is_err());
        assert!(!d.lock().unwrap().sent.contains(&0x0D));
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000));
    }
}
