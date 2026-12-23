// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/ajazz/index.ts, src/drivers/ajazz/hid.ts
//! AJAZZ NJ07 / NJ08 (also MC and MC PRO), cable VID 0xA8A4, receiver 0xA8A5, product ids 0x2157..0x2178. Not tested
//! on a real mouse: `verified: false`. See docs/ajazz-nj-protocol.md.
//!
//! These share the vendor ids and usage page of the Press Play Spirit, but not its product id (0x2255): only the six
//! ids below are ever opened.
//!
//! - collection: usage page 0xFF01 usage 0x10, output and input report 0xF0, 63 bytes; a reply starts with its command.
//! - `0E` reads the config, `0F` writes it (the read block at the same offsets), `30` battery.
//!
//! Never sent: button map, lighting, sleep timer, firmware, pairing, reset.

use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Limits, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID_CABLE: u16 = 0xA8A4;
const VID_DONGLE: u16 = 0xA8A5;
const PAGE: u16 = 0xFF01;
const USAGE: u16 = 0x10;
const REPORT: u8 = 0xF0;
const LEN: usize = 63;
type Frame = [u8; LEN];
const GET_CONFIG: u8 = 0x0E;
const SET_CONFIG: u8 = 0x0F;
const GET_BATTERY: u8 = 0x30;
const AJ_STAGES: usize = 6;
/// Polling codes 0..3; on the wire the config holds code + 1.
const CODE_HZ: [u16; 4] = [125, 250, 500, 1000];
const RATES: [u16; 3] = [125, 500, 1000];
const KEEP: u8 = 0;

const MODELS: [(u16, &str, u16); 6] = [
    (0x2157, "AJAZZ NJ07", 12800),
    (0x2158, "AJAZZ NJ08", 12800),
    (0x2167, "AJAZZ NJ07 MC", 24000),
    (0x2168, "AJAZZ NJ08 MC", 24000),
    (0x2177, "AJAZZ NJ07 MC PRO", 24000),
    (0x2178, "AJAZZ NJ08 MC PRO", 24000),
];
const USB_IDS: [(u16, u16); 12] = [
    (VID_CABLE, 0x2157), (VID_CABLE, 0x2158), (VID_CABLE, 0x2167), (VID_CABLE, 0x2168), (VID_CABLE, 0x2177), (VID_CABLE, 0x2178),
    (VID_DONGLE, 0x2157), (VID_DONGLE, 0x2158), (VID_DONGLE, 0x2167), (VID_DONGLE, 0x2168), (VID_DONGLE, 0x2177), (VID_DONGLE, 0x2178),
];

pub static CAPS: Caps = Caps {
    id: "ajazz-nj",
    name: "AJAZZ NJ07 / NJ08",
    models: &["AJAZZ NJ07, NJ08 (MC, MC PRO)"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 24000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: AJ_STAGES as u8,
    scroll_reverse: true,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &USB_IDS,
};

pub fn request(command: u8) -> Frame {
    let mut f = [0u8; LEN];
    let head: &[u8] = match command {
        GET_CONFIG => &[GET_CONFIG, 1, 0x0B, 0x2E],
        _ => &[GET_BATTERY, 1],
    };
    f[..head.len()].copy_from_slice(head);
    f
}

/// A config reply that can be trusted: blank and half-filled ones are refused, never written back.
pub fn valid(r: &[u8]) -> bool {
    r.len() >= 54
        && r[0] == GET_CONFIG
        && (1..=4).contains(&r[9])
        && (1..=AJ_STAGES as u8).contains(&r[10])
        && (1..=r[10]).contains(&r[11])
        && (0..r[10] as usize).all(|i| (50..=24000).contains(&word(r, 12 + i * 2)))
}

fn word(b: &[u8], at: usize) -> u16 {
    b[at] as u16 | (b[at + 1] as u16) << 8
}

pub fn parse_settings(r: &[u8]) -> Settings {
    let count = r[10] as usize;
    let mut dpi = [0u16; STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(count.min(STAGES)) {
        *d = word(r, 12 + i * 2);
    }
    let hz = CODE_HZ[r[9] as usize - 1];
    Settings {
        rate_idx: RATES.iter().position(|&x| x == hz).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: r[11],
        dpi,
        scroll_reversed: r[47] == 1,
        debounce_ms: 0,
        extras: Default::default(),
    }
}

/// The write that turns the config `r` into `new`, or None when nothing changes.
pub fn plan(r: &[u8], cur: &Settings, new: &Settings) -> Result<Option<Frame>, String> {
    let mut f = [0u8; LEN];
    (f[0], f[1], f[2], f[3]) = (SET_CONFIG, 1, 0x0A, 0x2F);
    f[8..54].copy_from_slice(&r[8..54]);
    let before = f;
    for i in 0..cur.dpi_count as usize {
        if new.dpi[i] != cur.dpi[i] {
            f[12 + i * 2..14 + i * 2].copy_from_slice(&new.dpi[i].to_le_bytes());
        }
    }
    if new.active_stage != cur.active_stage {
        f[11] = new.active_stage;
    }
    if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
        let hz = RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        f[9] = CODE_HZ.iter().position(|h| h == hz).ok_or("polling rate tidak valid")? as u8 + 1;
    }
    if new.scroll_reversed != cur.scroll_reversed {
        f[47] = new.scroll_reversed as u8;
    }
    Ok((f != before).then_some(f))
}

/// Reads, and a config write that differs from the read block only in polling, stages, stage DPI and scroll.
pub fn allowed(f: &Frame, last: Option<&[u8]>) -> bool {
    match f[0] {
        GET_CONFIG | GET_BATTERY => *f == request(f[0]),
        SET_CONFIG => last.is_some_and(|r| {
            f[1..8] == [1, 0x0A, 0x2F, 0, 0, 0, 0]
                && f[54..].iter().all(|&b| b == 0)
                && (8..54).all(|i| match i {
                    9 => (1..=4).contains(&f[i]),
                    11 => (1..=r[10]).contains(&f[i]),
                    12..=23 => true,
                    47 => f[i] == r[i] || f[i] <= 1,
                    _ => f[i] == r[i],
                })
        }),
        _ => false,
    }
}

/// The error after a failed apply: says whether a fresh read shows the old values again.
fn not_saved(failed: Option<String>, restored: bool) -> String {
    let why = failed.unwrap_or_else(|| "mouse tidak menyimpan setting".into());
    let state = if restored { "setting lama sudah dikembalikan" } else { "setting lama TIDAK bisa dipastikan kembali, cek setting mouse" };
    format!("{why}; {state}")
}

#[derive(Default)]
pub struct AjazzNj {
    dev: Option<hid::Device>,
    last: Option<Vec<u8>>,
    model: Option<(u16, &'static str, u16)>,
    present: Vec<(u16, u16)>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl AjazzNj {
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).copied().collect()
    }

    fn send(&mut self, f: &Frame, reply: bool) -> Result<Vec<u8>, String> {
        if !allowed(f, self.last.as_deref()) {
            return Err("perintah AJAZZ tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.exchange(f));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.write_report(REPORT, f)?;
        if !reply {
            std::thread::sleep(Duration::from_millis(250));
            return Ok(Vec::new());
        }
        let end = Instant::now() + Duration::from_millis(800);
        let mut buf = [0u8; 128];
        while Instant::now() < end {
            let n = dev.read_timeout(&mut buf, 100)?;
            if n > 2 && buf[0] == REPORT && buf[1] == f[0] {
                return Ok(buf[1..n].to_vec());
            }
        }
        Err("mouse tidak menjawab (tidur?)".into())
    }

    fn read_config(&mut self) -> Result<Vec<u8>, String> {
        for _ in 0..3 {
            if let Ok(r) = self.send(&request(GET_CONFIG), true) {
                if valid(&r) {
                    self.last = Some(r.clone());
                    return Ok(r);
                }
            }
        }
        Err("config mouse tidak terbaca".into())
    }

    fn publish(&self, cx: &Ctx, r: &[u8], ev: Event) {
        let set = parse_settings(r);
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(Limits::default());
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }
}

impl Driver for AjazzNj {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &(vid, pid) in &present {
            let Some(path) = hid::find_collection(vid, pid, None, PAGE, Some(USAGE)) else { continue };
            let Ok(dev) = hid::Device::open(&path) else { continue };
            (self.dev, self.last) = (Some(dev), None);
            if self.read_config().is_err() {
                self.release();
                continue;
            }
            self.present = present;
            self.model = MODELS.iter().find(|m| m.0 == pid).copied();
            let (_, name, max) = self.model.unwrap_or((0, CAPS.name, 12800));
            let cable = vid == VID_CABLE;
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = cable;
                s.mode = Some(if cable { "Kabel USB".into() } else { "2.4 GHz".into() });
                s.error = None;
                s.unknown_model = false;
                s.firmware = Some(Firmware { name: name.into(), receiver: String::new(), mouse: String::new(), model: name.into(), max_dpi: max });
            });
            return Connect::Ok;
        }
        Connect::Absent
    }

    fn is_open(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.last = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_config() {
            Ok(r) => {
                self.publish(cx, &r, Event::Changed);
                let b = self.read_battery(cx);
                cx.update(|s| {
                    if b.is_some() {
                        s.battery = b;
                    }
                });
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let r = self.send(&request(GET_BATTERY), true).ok()?;
        (r.len() >= 9 && r[0] == GET_BATTERY).then(|| Battery { percent: Some(r[7].min(100)), charging: r[8] != 0, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let r = self.read_config().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &r, Event::Reread);
        Ok(Some(parse_settings(&r)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let old = self.read_config().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse_settings(&old);
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        let max = self.model.map_or(12800, |m| m.2);
        check_settings(&CAPS, max, &fix(new.clone()), &fix(cur.clone()))?;
        if new.dpi_count != cur.dpi_count {
            return Err("jumlah tahap DPI mouse ini tetap".into());
        }
        let Some(f) = plan(&old, &cur, &new)? else {
            self.publish(cx, &old, Event::Changed);
            return Ok(());
        };
        let sent = self.send(&f, false);
        let got = self.read_config();
        if let (Ok(()), Ok(g)) = (sent.as_ref().map(|_| ()), got.as_ref()) {
            if g[8..54] == f[8..54] {
                self.publish(cx, g, Event::Changed);
                return Ok(());
            }
        }
        // put the old config back
        let mut back = f;
        back[8..54].copy_from_slice(&old[8..54]);
        // the whitelist compares with the block read before the change
        self.last = Some(old.clone());
        let _ = self.send(&back, false);
        let after = self.read_config();
        if let Ok(r) = &after {
            self.publish(cx, r, Event::Changed);
        }
        Err(not_saved(sent.err(), after.is_ok_and(|r| r[8..54] == old[8..54])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        pub config: Vec<u8>,
        pub stuck: bool,
        /// Every config read fails once something was written.
        pub blind: bool,
        pub writes: usize,
    }

    impl Sim {
        pub fn exchange(&mut self, f: &Frame) -> Vec<u8> {
            self.writes += (f[0] == SET_CONFIG) as usize;
            match f[0] {
                GET_CONFIG if self.blind && self.writes > 0 => return Vec::new(),
                GET_CONFIG => return self.config.clone(),
                SET_CONFIG if !self.stuck => self.config[8..54].copy_from_slice(&f[8..54]),
                GET_BATTERY => return vec![GET_BATTERY, 0, 0, 0, 0, 0, 0, 80, 1],
                _ => {}
            }
            Vec::new()
        }
    }

    fn config() -> Vec<u8> {
        let mut r = vec![0u8; LEN];
        (r[0], r[9], r[10], r[11], r[50], r[53]) = (GET_CONFIG, 4, 6, 3, 8, 0x10);
        for (i, d) in [800u16, 1600, 2400, 3200, 5000, 12000].iter().enumerate() {
            r[12 + i * 2..14 + i * 2].copy_from_slice(&d.to_le_bytes());
        }
        r
    }

    #[test]
    fn whitelist() {
        let r = config();
        let cur = parse_settings(&r);
        let mut new = cur.clone();
        new.rate_idx = 1;
        let mut f = plan(&r, &cur, &new).unwrap().unwrap();
        assert!(allowed(&f, Some(&r)) && !allowed(&f, None));
        f[50] = 0;
        assert!(!allowed(&f, Some(&r)));
        let mut keys = request(GET_CONFIG);
        keys[0] = 0x09;
        assert!(!allowed(&keys, Some(&r)));
        let mut blank = r.clone();
        blank[12..16].fill(0);
        assert!(!valid(&blank));
    }

    #[test]
    fn applies_and_rolls_back() {
        let cx = Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = AjazzNj { sim: Some(Sim { config: config(), stuck: false, blind: false, writes: 0 }), model: Some(MODELS[2]), ..Default::default() };
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (6, 3, 3));
        assert_eq!(cx.state().battery.unwrap().percent, Some(80));
        s.dpi[2] = 2000;
        s.scroll_reversed = true;
        d.apply_settings(&cx, s.clone()).unwrap();
        let c = &d.sim.as_ref().unwrap().config;
        assert_eq!((word(c, 16), c[47], c[50], c[53]), (2000, 1, 8, 0x10));
        d.sim.as_mut().unwrap().stuck = true;
        s.active_stage = 1;
        assert!(d.apply_settings(&cx, s).is_err());
    }

    #[test]
    fn a_failed_read_back_still_rolls_back_and_says_so() {
        let cx = Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = AjazzNj { sim: Some(Sim { config: config(), stuck: false, blind: true, writes: 0 }), model: Some(MODELS[2]), ..Default::default() };
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 900;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
        let sim = d.sim.as_ref().unwrap();
        assert_eq!((sim.writes, &sim.config), (2, &config()));
    }
}
