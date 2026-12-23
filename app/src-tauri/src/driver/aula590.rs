// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/aula/sc590-pro.ts, src/drivers/aula/sc590-pro-hid.ts
//! AULA SC590 Pro (VID 0xB6A4, PID 4000 cable / 4001 receiver; top-level collection 0xFF01:0x01, feature report 6).
//! 40-byte frames; polling (opcode 3) and the PAW3311 DPI block (opcode 6) are read back after every write.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/aula/sc590-pro.ts, src/drivers/aula/sc590-pro-hid.ts.
//! See docs/a4tech-aula590-amkette-protocol.md.
//!
//! Only the sensor chip 8 (PAW3311) is accepted; any other chip is left alone.

use std::collections::BTreeMap;

use super::budget::{gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Onboard};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0xB6A4;
const IDS: &[(u16, u16)] = &[(VID, 0x4000), (VID, 0x4001)];
const RATES: [u16; 4] = [125, 250, 500, 1000];
const RATE_CODES: [u8; 4] = [8, 4, 2, 1];

#[rustfmt::skip]
const CODES: [u8; 120] = [
    0, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 22, 23,
    24, 25, 26, 27, 29, 30, 31, 32, 33, 35, 37, 38, 39, 40, 41, 42, 44, 45, 46, 47,
    48, 50, 51, 52, 53, 54, 56, 57, 58, 59, 60, 62, 63, 64, 65, 66, 68, 69, 70, 71,
    72, 74, 75, 76, 77, 78, 80, 81, 82, 83, 84, 86, 87, 88, 89, 90, 92, 93, 94, 95,
    96, 98, 99, 100, 101, 102, 104, 105, 106, 107, 108, 110, 111, 112, 113, 114, 116, 117, 118, 119,
    120, 122, 123, 124, 125, 126, 128, 129, 130, 131, 132, 134, 135, 136, 137, 138, 140, 141, 142, 143,
];

/// Stage 6 (index 5) counts in steps of 200 up to 20000; the others in steps of 100 up to 12000.
fn step(stage: usize) -> u16 {
    if stage == 5 { 200 } else { 100 }
}

fn limit(stage: usize) -> u16 {
    if stage == 5 { 20000 } else { 12000 }
}

fn encode(stage: usize, dpi: u16) -> Option<u16> {
    let st = step(stage);
    if dpi < st || dpi > limit(stage) || dpi % st != 0 {
        return None;
    }
    CODES.get((dpi / st - 1) as usize).map(|&c| c as u16)
}

fn decode(stage: usize, code: u16) -> Option<u16> {
    let i = CODES.iter().position(|&c| c as u16 == code)?;
    let d = (i as u16 + 1) * step(stage);
    (d <= limit(stage)).then_some(d)
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(6, d) = x else { return false };
    if d.len() != 40 || d[0] != 0 || d[1] != 0 || d[4..7] != [0, 0, 0] {
        return false;
    }
    let len = d[7] as usize;
    let body_zero = |from: usize| d[8 + from..].iter().all(|&b| b == 0);
    match d[2] {
        0x81 => len == 3 && body_zero(0),
        0x83 => len == 1 && body_zero(0),
        0x86 => len == 20 && body_zero(0),
        // polling: the four rates only
        0x03 => len == 1 && RATE_CODES.contains(&d[8]) && body_zero(1),
        // the DPI block: a full mask, active stage inside it, every code from the table
        0x06 => {
            len == 20
                && (d[8] as u32 + 1).is_power_of_two()
                && d[8] != 0
                && d[9] >= 1
                && (d[9] as u32) <= (d[8] as u32 + 1).trailing_zeros()
                && body_zero(20)
                && (0..8).all(|n| (d[8 + 2 + 2 * n + 1] == 0) && (d[8 + 2 + 2 * n] as usize <= 143))
        }
        _ => false,
    }
}

fn path_ok(c: &crate::hid::Collection, _: bool) -> bool {
    c.feature_len == 41
}

#[allow(clippy::too_many_arguments)]
const fn caps(models: &'static [&'static str], battery: bool) -> Caps {
    Caps {
        id: "aula-sc590",
        name: "AULA",
        models,
        verified: false,
        settings: true,
        dpi_min: 100,
        dpi_max: 20000,
        dpi_step: 100,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras: &[],
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "Tutup app resmi AULA dulu",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps(&["AULA SC590 Pro"], true);

pub static SPEC: Spec = Spec {
    brand: "AULA",
    pages: &[(VID, 0xFF01, Some(1))],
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
pub struct Sc590 {
    seq: u8,
    receiver: bool,
    stage_count_cache: u8,
}

impl Sc590 {
    /// One exchange: SET, wait, GET; the reply must repeat the 8 header bytes.
    fn xchg(&mut self, l: &mut dyn Link, op: u8, len: u8, data: &[u8], wait: u64) -> Result<Vec<u8>, String> {
        let tries = if self.receiver && data.is_empty() { 3 } else { 1 };
        let mut err = "mouse tidak menjawab".to_string();
        for _ in 0..tries {
            self.seq = self.seq.wrapping_add(1);
            let mut d = vec![0u8; 40];
            d[2] = op;
            d[3] = self.seq;
            d[7] = len;
            d[8..8 + data.len()].copy_from_slice(data);
            let head = d[..8].to_vec();
            l.send(&Xfer::Feature(6, d))?;
            gap(wait);
            let r = l.get_feature(6)?;
            let r = if r.len() == 41 && r[0] == 6 { r[1..].to_vec() } else { r };
            if r.len() >= 8 + len as usize && r[..8] == head[..] {
                return Ok(r[8..8 + len as usize].to_vec());
            }
            err = "balasan tidak cocok dengan permintaan".into();
        }
        Err(err)
    }

    fn rd(&mut self, l: &mut dyn Link, op: u8, len: u8) -> Result<Vec<u8>, String> {
        self.xchg(l, op, len, &[], 180)
    }
}

impl Proto for Sc590 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || !matches!(pid, 0x4000 | 0x4001) {
            return None;
        }
        self.receiver = pid == 0x4001;
        l.drain().ok()?;
        let st = self.rd(l, 0x81, 3).ok()?;
        // only the PAW3311 (chip 8) has a known DPI table
        if st[2] != 8 {
            return None;
        }
        let (mode, cable) = if self.receiver { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: "AULA SC590 Pro".into(), caps: &CAPS, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let st = self.rd(l, 0x81, 3)?;
        if st[2] != 8 {
            return Err("sensor ini tidak dikenal".into());
        }
        let p = self.rd(l, 0x83, 1)?[0];
        let rate_idx = RATE_CODES.iter().position(|&c| c == p).ok_or("kode polling tidak dikenal")? as u8 + 1;
        let b = self.rd(l, 0x86, 20)?;
        let (count, active) = block(&b)?;
        self.stage_count_cache = count as u8;
        let mut dpi = [0u16; STAGES];
        for n in 0..count {
            dpi[n] = decode(n, b[2 + 2 * n] as u16 | (b[3 + 2 * n] as u16) << 8).ok_or("nilai DPI tidak dikenal")?;
        }
        Ok(Settings { rate_idx, dpi_count: count as u8, active_stage: active as u8, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let code = RATE_CODES[new.rate_idx as usize - 1];
            self.xchg(l, 0x03, 1, &[code], 240).map(|_| ())?;
        }
        let dpi_edit = new.dpi != cur.dpi || new.active_stage != cur.active_stage;
        if dpi_edit {
            let mut b = self.rd(l, 0x86, 20)?;
            let (count, _) = block(&b)?;
            for n in 0..count {
                if new.dpi[n] != cur.dpi[n] {
                    let c = encode(n, new.dpi[n]).ok_or_else(|| format!("DPI {} tidak valid untuk stage {}", new.dpi[n], n + 1))?;
                    b[2 + 2 * n..4 + 2 * n].copy_from_slice(&c.to_le_bytes());
                }
            }
            if new.active_stage != cur.active_stage {
                b[1] = new.active_stage;
            }
            self.xchg(l, 0x06, 20, &b, 240)?;
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let st = self.rd(l, 0x81, 3).ok()?;
        let p = st[1] & 0x7F;
        (p <= 100).then(|| Battery { percent: Some(p).filter(|&p| p > 0), charging: false, ..Battery::now() })
    }
}

/// Stage count and the 1-based active stage of a DPI block.
fn block(b: &[u8]) -> Result<(usize, usize), String> {
    if b.len() < 20 || b[0] == 0 || (b[0] as u32 + 1).count_ones() != 1 {
        return Err("blok DPI tidak dikenal".into());
    }
    let count = (b[0] as u32 + 1).trailing_zeros() as usize;
    let active = b[1] as usize;
    if count > 8 || !(1..=count).contains(&active) {
        return Err("stage aktif di luar jumlah".into());
    }
    Ok((count, active))
}

pub fn aula590() -> Engine<Sc590> {
    Engine::new(Sc590::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    const CAPTURED: [u8; 20] = [0x3F, 0x03, 0x09, 0, 0x12, 0, 0x26, 0, 0x45, 0, 0x4C, 0, 0x77, 0, 0x2F, 0, 0x8F, 0, 0, 0x04];

    struct Dev {
        block: Vec<u8>,
        poll: u8,
        chip: u8,
        last: Vec<u8>,
        wrote: Vec<u8>,
    }

    fn sim(d: &Arc<Mutex<Dev>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let (a, b) = (d.clone(), d.clone());
        s.on_send = Box::new(move |x, _| {
            let mut d = a.lock().unwrap();
            let p = x.data().to_vec();
            let len = p[7] as usize;
            let mut data = match p[2] {
                0x81 => vec![0, 0xD6, d.chip],
                0x83 => vec![d.poll],
                0x86 => d.block.clone(),
                0x03 => {
                    d.poll = p[8];
                    d.wrote.push(0x03);
                    vec![]
                }
                0x06 => {
                    d.block = p[8..28].to_vec();
                    d.wrote.push(0x06);
                    vec![]
                }
                _ => vec![],
            };
            data.resize(len, 0);
            let mut r = vec![6];
            r.extend(&p[..8]);
            r.extend(data);
            r.resize(41, 0);
            d.last = r;
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().last.clone());
        s
    }

    fn dev() -> Arc<Mutex<Dev>> {
        Arc::new(Mutex::new(Dev { block: CAPTURED.to_vec(), poll: 1, chip: 8, last: vec![], wrote: vec![] }))
    }

    #[test]
    fn dpi_codes_match_the_capture() {
        assert_eq!(CODES.len(), 120);
        let b = CAPTURED;
        let dpis: Vec<u16> = (0..6).map(|n| decode(n, b[2 + 2 * n] as u16 | (b[3 + 2 * n] as u16) << 8).unwrap()).collect();
        assert_eq!(dpis, vec![800, 1600, 3200, 5800, 6400, 20000]);
        assert_eq!(encode(0, 3300), Some(0x27));
        assert_eq!(encode(5, 7600), Some(0x2D));
        assert_eq!(encode(5, 8500), None);
        assert_eq!(encode(0, 12200), None);
        assert_eq!(encode(5, 20200), None);
        assert_eq!(decode(5, 143), None, "code 143 is 28800 on stage 6");
    }

    #[test]
    fn whitelist_is_polling_and_the_block() {
        let f = |op: u8, len: u8, data: &[u8]| {
            let mut d = vec![0u8; 40];
            d[2] = op;
            d[7] = len;
            d[8..8 + data.len()].copy_from_slice(data);
            Xfer::Feature(6, d)
        };
        assert!(allowed(&f(0x81, 3, &[])));
        assert!(allowed(&f(0x03, 1, &[2])));
        assert!(!allowed(&f(0x03, 1, &[3])));
        assert!(allowed(&f(0x06, 20, &CAPTURED)));
        let mut bad = CAPTURED;
        bad[6] = 200;
        assert!(!allowed(&f(0x06, 20, &bad)));
        let mut bad = CAPTURED;
        bad[0] = 0x05;
        assert!(!allowed(&f(0x06, 20, &bad)), "mask must be 2^n - 1");
        for op in [0x01u8, 0x02, 0x04, 0x05, 0x07, 0x0F, 0x82, 0x84] {
            assert!(!allowed(&f(op, 1, &[0])), "{op:02X}");
        }
    }

    #[test]
    fn identify_needs_the_paw3311() {
        let d = dev();
        let mut s = sim(&d);
        let id = Sc590::default().identify(&mut s, VID, 0x4001, "", true).unwrap();
        assert!(!id.cable);
        d.lock().unwrap().chip = 3;
        assert!(Sc590::default().identify(&mut s, VID, 0x4000, "", true).is_none());
        assert!(Sc590::default().identify(&mut s, VID, 0x4002, "", true).is_none());
    }

    #[test]
    fn reads_and_writes_with_read_back() {
        let d = dev();
        let mut e = aula590();
        e.sim = Some(sim(&d));
        e.set_ident(testkit::ident("a", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.dpi_count, cur.active_stage), (4, 6, 3));
        assert_eq!(&cur.dpi[..6], &[800, 1600, 3200, 5800, 6400, 20000]);
        let mut new = cur.clone();
        new.rate_idx = 3;
        new.dpi[2] = 3300;
        new.active_stage = 2;
        e.apply_settings(&cx, new).unwrap();
        let d = d.lock().unwrap();
        assert_eq!(d.poll, 2);
        let mut want = CAPTURED;
        want[6] = 0x27;
        want[1] = 2;
        assert_eq!(d.block, want.to_vec());
        assert_eq!(d.wrote, vec![0x03, 0x06]);
    }

    #[test]
    fn an_unknown_code_blocks_the_write() {
        let d = dev();
        d.lock().unwrap().block[6] = 1; // code 1 is not in the table
        let mut e = aula590();
        e.sim = Some(sim(&d));
        e.set_ident(testkit::ident("a", &CAPS, true));
        let (cx, _) = testkit::ctx();
        assert!(e.fresh_settings(&cx).is_err());
        assert!(d.lock().unwrap().wrote.is_empty());
    }

    #[test]
    fn battery_from_status() {
        let d = dev();
        let mut s = sim(&d);
        assert_eq!(Sc590::default().battery(&mut s).unwrap().percent, Some(86));
    }
}
