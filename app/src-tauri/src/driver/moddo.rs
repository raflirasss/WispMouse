// Ported from OpenMouse (AGPL-3.0) @7f0c253: src/moddo/index.ts, src/drivers/moddo/hid.ts
//! moddoMOUSE (moddo.io), VID 0x2FE3: `2FE3:0001` 2.4 GHz dongle, `2FE3:0002` cable.
//! One packed feature report 0x02 holds polling, lift-off and DPI (read-modify-write, the unknown bytes are kept);
//! battery is feature report 0x04, firmware and the dongle flag feature report 0x03. See docs/moddo-protocol.md.
//!
//! The firmware applies a write fire-and-forget: a read-back right after can still show the old value, so `write`
//! settles and re-reads up to 5 times before the engine's own read-back decides.

use std::collections::BTreeMap;

use super::budget::{self, gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard};
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x2FE3;
const PID_DONGLE: u16 = 0x0001;
const PID_CABLE: u16 = 0x0002;
const IDS: &[(u16, u16)] = &[(VID, PID_DONGLE), (VID, PID_CABLE)];

const REP_CONFIG: u8 = 0x02;
const REP_FIRMWARE: u8 = 0x03;
const REP_BATTERY: u8 = 0x04;
const CONFIG_LEN: usize = 11;

/// 125 / 250 / 500 / 1000 Hz only.
const RATES: [u16; 4] = [125, 250, 500, 1000];
const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 26000;
const DPI_STEP: u16 = 50;
/// Lift-off 1 mm / 2 mm (the vendor page offers no third value).
const LIFT: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Jarak angkat (LOD)", options: LIFT }];

/// The packed config report, payload after the report id.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Config {
    polling: u16,
    lift: u8,
    dpi_x: u16,
    dpi_y: u16,
    /// invert/swap, angle (i16) and deep sleep: kept as read, never changed.
    rest: [u8; 4],
}

fn decode(p: &[u8]) -> Option<Config> {
    if p.len() < 7 {
        return None;
    }
    let u16le = |o: usize| u16::from_le_bytes([p[o], p[o + 1]]);
    let get = |o: usize| p.get(o).copied().unwrap_or(0);
    let c = Config { polling: u16le(0), lift: p[2], dpi_x: u16le(3), dpi_y: u16le(5), rest: [get(7), get(8), get(9), get(10)] };
    // zeroed (asleep / off) or out-of-range report = not ready
    if c.polling == 0 || c.dpi_x < DPI_MIN || c.dpi_x > DPI_MAX {
        return None;
    }
    Some(c)
}

fn encode(c: &Config) -> Vec<u8> {
    let mut b = Vec::with_capacity(CONFIG_LEN);
    b.extend_from_slice(&c.polling.to_le_bytes());
    b.push(c.lift);
    b.extend_from_slice(&c.dpi_x.to_le_bytes());
    b.extend_from_slice(&c.dpi_y.to_le_bytes());
    b.extend_from_slice(&c.rest);
    b
}

fn valid_dpi(d: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&d) && d % DPI_STEP == 0
}

/// Only the config report, with a polling rate, lift-off and DPI the vendor page offers. Nothing else is ever sent.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(REP_CONFIG, d) = x else { return false };
    if d.len() != CONFIG_LEN {
        return false;
    }
    let polling = u16::from_le_bytes([d[0], d[1]]);
    let (x, y) = (u16::from_le_bytes([d[3], d[4]]), u16::from_le_bytes([d[5], d[6]]));
    RATES.contains(&polling) && (1..=2).contains(&d[2]) && valid_dpi(x) && valid_dpi(y)
}

const fn caps(id: &'static str, name: &'static str, verified: bool, settings: bool, battery: bool) -> Caps {
    Caps {
        id,
        name,
        models: &["moddoMOUSE"],
        verified,
        settings,
        dpi_min: DPI_MIN,
        dpi_max: DPI_MAX,
        dpi_step: DPI_STEP,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 1,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras: &EXTRAS,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps("moddo", "moddoMOUSE", false, true, true);
static C_CABLE: Caps = caps("moddo", "moddoMOUSE", false, true, false);
/// A moddoMOUSE on an id nobody lists: the same settings, nothing more.
static C_BASIC: Caps = caps("moddo", "moddoMOUSE (model belum dikenal)", false, true, true);

pub static SPEC: Spec = Spec {
    brand: "moddoMOUSE",
    // vendor page 0xFF, usage 1 (older firmware: usage 2)
    pages: &[(VID, 0x00FF, Some(1)), (VID, 0x00FF, Some(2))],
    caps: &CAPS,
    basic: Some(&C_BASIC),
    family: &[(VID, 0x00FF)],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Moddo {
    dongle: bool,
}

fn payload(r: &[u8]) -> &[u8] {
    r.get(1..).unwrap_or(&[])
}

fn read_cfg(l: &mut dyn Link) -> Result<Config, String> {
    let r = l.get_feature(REP_CONFIG)?;
    decode(payload(&r)).ok_or_else(|| "setting moddoMOUSE belum siap (bangunkan mouse)".to_string())
}

/// (dongle version, mouse version); None = all zero.
fn versions(p: &[u8]) -> Option<(Option<String>, Option<String>)> {
    if p.len() < 8 {
        return None;
    }
    let v = |o: usize| (p[o..o + 4] != [0, 0, 0, 0]).then(|| format!("{}.{}.{}", p[o], p[o + 1], p[o + 2]));
    Some((v(0), v(4)))
}

impl Proto for Moddo {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        // Read-only: the config report must hold a sane config. An unlisted id must also say "moddo" in its name.
        if !listed && !name.to_ascii_lowercase().contains("moddo") {
            return None;
        }
        read_cfg(l).ok()?;
        let fw = l.get_feature(REP_FIRMWARE).ok().and_then(|r| versions(payload(&r)));
        self.dongle = match pid {
            PID_DONGLE => true,
            PID_CABLE => false,
            _ => fw.as_ref().is_some_and(|f| f.0.is_some()),
        };
        let caps: &'static Caps = if !listed {
            &C_BASIC
        } else if self.dongle {
            &CAPS
        } else {
            &C_CABLE
        };
        let (mode, cable) = if self.dongle { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: "moddoMOUSE".into(), caps, known: listed, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let c = read_cfg(l)?;
        let rate_idx = RATES.iter().position(|&r| r == c.polling).map_or(KEEP, |i| i as u8 + 1);
        let mut dpi = [0u16; STAGES];
        dpi[0] = c.dpi_x;
        let mut extras = BTreeMap::new();
        if (1..=2).contains(&c.lift) {
            extras.insert("lod".to_string(), c.lift as u16);
        }
        Ok(Settings { rate_idx, dpi_count: 1, active_stage: 1, dpi, scroll_reversed: false, debounce_ms: 0, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let mut want = read_cfg(l)?;
        if new.dpi[0] != cur.dpi[0] {
            want.dpi_x = new.dpi[0];
            want.dpi_y = new.dpi[0];
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            want.polling = *RATES.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
        }
        if let Some(&v) = new.extras.get("lod") {
            if cur.extras.get("lod") != Some(&v) {
                want.lift = v as u8;
            }
        }
        let now = read_cfg(l)?;
        if now == want {
            return Ok(());
        }
        l.send(&Xfer::Feature(REP_CONFIG, encode(&want)))?;
        for _ in 0..5 {
            gap(60);
            if read_cfg(l)? == want {
                return Ok(());
            }
        }
        Err("mouse tidak menyimpan setting (dibaca ulang berbeda)".into())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = l.get_feature(REP_BATTERY).ok()?;
        let p = payload(&r);
        if p.len() < 4 || p[3] & 1 == 0 {
            return None; // no cell present (cable)
        }
        Some(Battery { percent: Some(p[0]).filter(|&v| v <= 100 && v > 0), charging: p[2] == 0x44, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = l.get_feature(REP_FIRMWARE).ok()?;
        let (dongle, mouse) = versions(payload(&r))?;
        Some(Firmware {
            name: "moddoMOUSE".into(),
            receiver: dongle.unwrap_or_default(),
            mouse: mouse.unwrap_or_default(),
            model: "moddoMOUSE".into(),
            max_dpi: DPI_MAX,
        })
    }
}

pub fn moddo() -> Engine<Moddo> {
    Engine::new(Moddo::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    // OpenMouse protocol.test.ts vector
    const VECTOR: [u8; 11] = [0xe8, 0x03, 0x01, 0x40, 0x06, 0x20, 0x03, 0x00, 0xfb, 0xff, 0x1e];

    #[test]
    fn config_matches_openmouse_vector() {
        let c = Config { polling: 1000, lift: 1, dpi_x: 1600, dpi_y: 800, rest: [0, 0xfb, 0xff, 0x1e] };
        assert_eq!(encode(&c), VECTOR);
        assert_eq!(decode(&VECTOR), Some(c));
        assert!(decode(&[0; 11]).is_none());
        assert!(decode(&VECTOR[..5]).is_none());
        let mut bad = VECTOR;
        bad[3] = 0;
        bad[4] = 0;
        assert!(decode(&bad).is_none());
    }

    #[test]
    fn whitelist_is_the_config_report_only() {
        assert!(allowed(&Xfer::Feature(2, VECTOR.to_vec())));
        let mut odd = VECTOR;
        odd[0] = 0xD0; // 2000 Hz
        odd[1] = 0x07;
        assert!(!allowed(&Xfer::Feature(2, odd.to_vec())));
        let mut lift = VECTOR;
        lift[2] = 0;
        assert!(!allowed(&Xfer::Feature(2, lift.to_vec())));
        let mut dpi = VECTOR;
        dpi[3] = 0x41; // 1601
        assert!(!allowed(&Xfer::Feature(2, dpi.to_vec())));
        assert!(!allowed(&Xfer::Feature(3, VECTOR.to_vec())));
        assert!(!allowed(&Xfer::Output(2, VECTOR.to_vec())));
        assert!(!allowed(&Xfer::Feature(2, VECTOR[..10].to_vec())));
    }

    struct M {
        cfg: Vec<u8>,
        fw: Vec<u8>,
        bat: Vec<u8>,
        lag: u8,
        shown: Vec<u8>,
        writes: usize,
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, _| {
            let mut m = a.lock().unwrap();
            m.cfg = x.data().to_vec();
            m.writes += 1;
        });
        let b = m.clone();
        s.on_get = Box::new(move |id| {
            let mut m = b.lock().unwrap();
            let mut r = vec![id];
            match id {
                2 => {
                    // a write shows up only after `lag` reads (fire-and-forget)
                    if m.lag > 0 && m.shown != m.cfg {
                        m.lag -= 1;
                    } else {
                        m.shown = m.cfg.clone();
                    }
                    r.extend(m.shown.clone());
                }
                3 => r.extend(m.fw.clone()),
                4 => r.extend(m.bat.clone()),
                _ => {}
            }
            r
        });
        s
    }

    fn mouse(lag: u8) -> Arc<Mutex<M>> {
        Arc::new(Mutex::new(M { cfg: VECTOR.to_vec(), fw: vec![1, 2, 3, 4, 5, 6, 7, 8], bat: vec![80, 0, 0x45, 1], lag, shown: VECTOR.to_vec(), writes: 0 }))
    }

    #[test]
    fn identify_and_battery() {
        let m = mouse(0);
        let mut s = sim(&m);
        let mut p = Moddo::default();
        let id = p.identify(&mut s, VID, PID_DONGLE, "", true).unwrap();
        assert!(id.known && id.caps.battery && !id.cable);
        let id = p.identify(&mut s, VID, PID_CABLE, "", true).unwrap();
        assert!(id.cable && !id.caps.battery);
        // unlisted id: needs the name, and gets basic caps
        assert!(p.identify(&mut s, VID, 0x0009, "Some Mouse", false).is_none());
        let id = p.identify(&mut s, VID, 0x0009, "moddoMOUSE", false).unwrap();
        assert!(!id.known);
        budget::assert_basic(id.caps);
        let b = p.battery(&mut s).unwrap();
        assert_eq!((b.percent, b.charging), (Some(80), false));
        m.lock().unwrap().bat = vec![90, 0, 0x44, 0];
        assert!(p.battery(&mut s).is_none(), "no cell");
        // a sleeping mouse answers zeros: not identified
        m.lock().unwrap().cfg = vec![0; 11];
        m.lock().unwrap().shown = vec![0; 11];
        assert!(p.identify(&mut s, VID, PID_DONGLE, "", true).is_none());
        let f = Moddo::default().firmware(&mut s).unwrap();
        assert_eq!((f.receiver.as_str(), f.mouse.as_str()), ("1.2.3", "5.6.7"));
    }

    #[test]
    fn writes_settle_and_keep_unknown_bytes() {
        let m = mouse(2);
        let mut e = moddo();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("m", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.dpi[0], cur.dpi_count, cur.extras["lod"]), (4, 1600, 1, 1));
        let mut new = cur.clone();
        new.dpi[0] = 3200;
        new.rate_idx = 2;
        new.extras.insert("lod".into(), 2);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.writes, 1);
        assert_eq!(m.cfg, [0xfa, 0x00, 0x02, 0x80, 0x0c, 0x80, 0x0c, 0x00, 0xfb, 0xff, 0x1e]);
    }

    #[test]
    fn refused_values_are_not_sent() {
        let m = mouse(0);
        let mut e = moddo();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("m", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut bad = cur.clone();
        bad.dpi[0] = 26050;
        assert!(e.apply_settings(&cx, bad).is_err());
        let mut bad = cur.clone();
        bad.extras.insert("lod".into(), 0);
        assert!(e.apply_settings(&cx, bad).is_err());
        assert_eq!(m.lock().unwrap().writes, 0);
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000));
    }

    #[test]
    fn a_mouse_that_ignores_the_write_is_rolled_back() {
        let m = mouse(0);
        let mut e = moddo();
        let mut s = sim(&m);
        // stuck mouse: remembers writes but never shows them
        let a = m.clone();
        s.on_get = Box::new(move |id| {
            let m = a.lock().unwrap();
            let mut r = vec![id];
            r.extend(if id == 2 { VECTOR.to_vec() } else { vec![0; 8] });
            let _ = &m;
            r
        });
        e.sim = Some(s);
        e.set_ident(testkit::ident("m", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 2000;
        assert!(e.apply_settings(&cx, new).is_err());
    }
}
