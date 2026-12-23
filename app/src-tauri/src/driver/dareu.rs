// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/dareu/index.ts, src/drivers/dareu/hid.ts
//! Dareu "Jm" protocol (VID 0x260D): A950 PRO Mg and A950 Wing, cable or 2.4 GHz receiver.
//! 16-byte output report 8, answered by input report 8, all settings in a byte-addressed memory.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/dareu/index.ts, src/drivers/dareu/hid.ts.
//! See docs/dareu-protocol.md.

use std::collections::BTreeMap;

use super::budget::{self, gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Onboard};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x260D;
const IDS: &[(u16, u16)] = &[(VID, 0x1117), (VID, 0x1114), (VID, 0x1196), (VID, 0x1154)];
/// Polling id by Hz. 8000 Hz only on the A950 Wing (seen on the real mouse, cable and receiver).
const RATE_IDS: [(u16, u8); 7] = [(125, 8), (250, 4), (500, 2), (1000, 1), (2000, 16), (4000, 32), (8000, 64)];
const R_CABLE_PRO: [u16; 4] = [125, 250, 500, 1000];
const R_FAST: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const R_WING: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];

fn rate_id(hz: u16) -> Option<u8> {
    RATE_IDS.iter().find(|r| r.0 == hz).map(|r| r.1)
}

/// The vendor's checksum of a sum of bytes.
fn ck_of(sum: i32) -> u8 {
    (if sum < 55 { 85 - sum } else { 341 - sum }) as u8
}

fn packet(cmd: u8, addr: u16, len: u8, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 16];
    p[0] = cmd;
    p[2] = (addr >> 8) as u8;
    p[3] = addr as u8;
    p[4] = len;
    p[5..5 + data.len()].copy_from_slice(data);
    p[15] = pkt_sum(&p);
    p
}

fn pkt_sum(p: &[u8]) -> u8 {
    ck_of(8 + p[..15].iter().map(|&b| b as i32).sum::<i32>())
}

fn pair(v: u8) -> [u8; 2] {
    [v, ck_of(v as i32)]
}

fn rec(id: u16) -> [u8; 4] {
    let (a, b, c) = (id as u8, id as u8, (id >> 8) as u8);
    [a, b, c, ck_of(a as i32 + b as i32 + c as i32)]
}

/// DPI to the "legacy" id and back.
fn dpi_id(dpi: u16, max: u16) -> Option<u16> {
    if dpi < 100 || dpi > max || dpi % 50 != 0 {
        return None;
    }
    let i = dpi / 50 - 1;
    Some(if i < 256 { i } else if i < 512 { (i - 256) | 0x4400 } else { (i - 512) | 0x8800 })
}

fn id_dpi(id: u16, max: u16) -> Option<u16> {
    let i = match id >> 8 {
        0 => id,
        0x44 => 256 + (id & 0xff),
        0x88 => 512 + (id & 0xff),
        _ => return None,
    };
    let d = 50 * (i + 1);
    (d >= 100 && d <= max).then_some(d)
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(8, d) = x else { return false };
    if d.len() != 16 || d[15] != pkt_sum(d) || d[1] != 0 {
        return false;
    }
    let addr = (d[2] as u16) << 8 | d[3] as u16;
    let len = d[4] as usize;
    match d[0] {
        // check active, battery, device info, active profile: read-only
        0x03 | 0x04 | 0x0E => d[2..15].iter().all(|&b| b == 0),
        0x01 => d[4] == 8 && d[2..4] == [0, 0],
        0x08 => (1..=10).contains(&len) && addr < 0x00C0 && d[5..15].iter().all(|&b| b == 0),
        // writes: polling, stage count + active stage, DPI records. Nothing else (no buttons, no LED, no profile switch).
        0x07 => {
            (1..=10).contains(&len)
                && ((addr == 0 && len == 2) || (addr == 2 && len == 4) || (addr == 4 && len == 2) || (addr >= 12 && addr + len as u16 <= 32 && len == 4 && (addr - 12) % 4 == 0))
                && d[5 + len..15].iter().all(|&b| b == 0)
        }
        _ => false,
    }
}

fn txn(l: &mut dyn Link, p: Vec<u8>) -> Result<Vec<u8>, String> {
    l.drain()?;
    let (cmd, addr) = (p[0], p[2..5].to_vec());
    l.send(&Xfer::Output(8, p))?;
    // events (reply[1] == 10) and other commands' answers are skipped
    let r = wait_for(l, 800, |r| r.len() >= 17 && r[0] == 8 && r[1] != 10 && r[1] == cmd && (cmd != 8 || r[3..6] == addr[..]))?;
    Ok(r[1..17].to_vec())
}

fn read_mem(l: &mut dyn Link, addr: u16, len: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    while out.len() < len {
        let n = (len - out.len()).min(10);
        let r = txn(l, packet(8, addr + out.len() as u16, n as u8, &[]))?;
        out.extend_from_slice(&r[5..5 + n]);
    }
    Ok(out)
}

fn write_mem(l: &mut dyn Link, addr: u16, data: &[u8]) -> Result<(), String> {
    txn(l, packet(7, addr, data.len() as u8, data))?;
    gap(10);
    if read_mem(l, addr, data.len())? != data {
        return Err("mouse tidak menyimpan nilai (dibaca ulang berbeda)".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
const fn caps(models: &'static [&'static str], verified: bool, rates: &'static [u16], max: u16, battery: bool) -> Caps {
    Caps {
        id: "dareu",
        name: "Dareu",
        models,
        verified,
        settings: true,
        dpi_min: 100,
        dpi_max: max,
        dpi_step: 50,
        rates_hz: rates,
        debounce_max: 0,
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

pub static CAPS: Caps = caps(&["Dareu A950 PRO Mg", "Dareu A950 Wing"], false, &R_WING, 30000, true);
static C_PRO_CABLE: Caps = caps(&["Dareu A950 PRO Mg"], false, &R_CABLE_PRO, 26000, false);
static C_PRO_RX: Caps = caps(&["Dareu A950 PRO Mg"], true, &R_FAST, 26000, true);
static C_WING_CABLE: Caps = caps(&["Dareu A950 Wing"], true, &R_WING, 30000, false);
static C_WING_RX: Caps = caps(&["Dareu A950 Wing"], true, &R_WING, 30000, true);

pub static SPEC: Spec = Spec {
    brand: "Dareu",
    pages: &[(VID, 0xFF02, Some(2))],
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
pub struct Dareu {
    wing: bool,
    receiver: bool,
}

impl Dareu {
    fn max(&self) -> u16 {
        if self.wing { 30000 } else { 26000 }
    }
    fn online(&self, l: &mut dyn Link) -> Result<(), String> {
        let r = txn(l, packet(3, 0, 0, &[]))?;
        if r[5] == 1 { Ok(()) } else { Err("mouse mati/tidur atau belum terhubung".into()) }
    }
}

impl Proto for Dareu {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        (self.wing, self.receiver) = match pid {
            0x1117 => (false, false),
            0x1114 => (false, true),
            0x1196 => (true, false),
            0x1154 => (true, true),
            _ => return None,
        };
        l.drain().ok()?;
        self.online(l).ok()?;
        if pid == 0x1154 {
            // a shared receiver: the paired mouse must be CID 10 / MID 13
            let r = txn(l, packet(1, 0, 8, &[])).ok()?;
            if r[0] != 1 || r[1] != 0 || r[4] != 8 || r[9] != 10 || r[10] != 13 {
                return None;
            }
        }
        let (name, caps) = match (self.wing, self.receiver) {
            (false, false) => ("Dareu A950 PRO Mg", &C_PRO_CABLE),
            (false, true) => ("Dareu A950 PRO Mg", &C_PRO_RX),
            (true, false) => ("Dareu A950 Wing", &C_WING_CABLE),
            (true, true) => ("Dareu A950 Wing", &C_WING_RX),
        };
        let (mode, cable) = if self.receiver { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: name.into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        self.online(l)?;
        let valid = |p: &[u8]| p[1] == ck_of(p[0] as i32);
        let p = read_mem(l, 0, 2)?;
        if !valid(&p) {
            return Err("checksum polling salah".into());
        }
        let rate_idx = RATE_IDS.iter().filter(|r| r.0 <= *caps_rates(self).last().unwrap()).position(|r| r.1 == p[0]).map_or(KEEP, |i| i as u8 + 1);
        let h = read_mem(l, 2, 4)?;
        if !valid(&h[..2]) || !valid(&h[2..]) {
            return Err("checksum stage salah".into());
        }
        let (count, active) = (h[0] as usize, h[2] as usize);
        if !(1..=5).contains(&count) || active >= count {
            return Err("jumlah stage tidak dikenal".into());
        }
        let recs = read_mem(l, 12, 4 * count)?;
        let mut dpi = [0u16; STAGES];
        for (n, r) in recs.chunks(4).enumerate() {
            if r[3] != ck_of(r[0] as i32 + r[1] as i32 + r[2] as i32) {
                return Err("checksum DPI salah".into());
            }
            dpi[n] = id_dpi(r[0] as u16 | (r[2] as u16) << 8, self.max()).ok_or("kode DPI tidak dikenal")?;
        }
        Ok(Settings { rate_idx, dpi_count: count as u8, active_stage: active as u8 + 1, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        self.online(l)?;
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                let id = dpi_id(new.dpi[n], self.max()).ok_or_else(|| format!("DPI {} di luar batas", new.dpi[n]))?;
                write_mem(l, 12 + 4 * n as u16, &rec(id))?;
            }
        }
        if new.active_stage != cur.active_stage {
            write_mem(l, 4, &pair(new.active_stage - 1))?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = *caps_rates(self).get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            write_mem(l, 0, &pair(rate_id(hz).ok_or("polling tidak diizinkan")?))?;
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if !self.receiver {
            return None;
        }
        self.online(l).ok()?;
        let r = txn(l, packet(4, 0, 0, &[])).ok()?;
        let pct = r[5];
        (pct <= 100).then(|| Battery { percent: Some(pct).filter(|&p| p > 0), charging: matches!(r[6], 1 | 2), ..Battery::now() })
    }
}

fn caps_rates(d: &Dareu) -> &'static [u16] {
    match (d.wing, d.receiver) {
        (true, _) => &R_WING,
        (false, true) => &R_FAST,
        (false, false) => &R_CABLE_PRO,
    }
}

pub fn dareu() -> Engine<Dareu> {
    Engine::new(Dareu::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    #[test]
    fn checksums_match_openmouse() {
        assert_eq!(packet(3, 0, 0, &[])[15], 0x4A);
        assert_eq!(packet(4, 0, 0, &[])[15], 0x49);
        assert_eq!(packet(1, 0, 8, &[])[15], 0x44);
        assert_eq!(pair(100), [100, 241]);
        assert_eq!(ck_of(1), 84);
        assert_eq!(packet(8, 0, 2, &[]).to_vec(), [8, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x43]);
        // 1800 DPI into stage 2
        assert_eq!(rec(dpi_id(1800, 30000).unwrap()), [35, 35, 0, 15]);
        assert_eq!(packet(7, 0x14, 4, &[35, 35, 0, 15])[15], 0xD9);
        assert_eq!(packet(7, 0, 2, &pair(32))[15], 0xEF);
        assert_eq!(dpi_id(30000, 30000), Some(0x8857));
        assert_eq!(id_dpi(0x8857, 30000), Some(30000));
        assert_eq!(id_dpi(0x4500, 30000), None);
        assert_eq!(dpi_id(1825, 30000), None);
    }

    #[test]
    fn whitelist_is_polling_stages_and_dpi_only() {
        let o = |p: Vec<u8>| Xfer::Output(8, p);
        assert!(allowed(&o(packet(7, 0, 2, &pair(1)))));
        assert!(allowed(&o(packet(7, 12, 4, &rec(35)))));
        assert!(!allowed(&o(packet(7, 96, 4, &[1, 1, 0, 0]))), "buttons");
        assert!(!allowed(&o(packet(7, 76, 2, &pair(1)))), "LED");
        assert!(!allowed(&o(packet(7, 0x1B00, 4, &rec(1)))), "extended area");
        assert!(!allowed(&o(packet(15, 0, 0x81, &[2]))), "profile switch");
        assert!(!allowed(&o(packet(18, 0, 0, &[]))));
        assert!(!allowed(&Xfer::Feature(8, packet(3, 0, 0, &[]))));
    }

    struct Mouse {
        mem: Vec<u8>,
        cid: u8,
        online: bool,
        wrote: Vec<u16>,
    }

    fn sim(m: &Arc<Mutex<Mouse>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let mut m = a.lock().unwrap();
            let p = x.data().to_vec();
            let addr = (p[2] as usize) << 8 | p[3] as usize;
            let mut r = vec![0u8; 16];
            r[0] = p[0];
            r[2] = p[2];
            r[3] = p[3];
            r[4] = p[4];
            match p[0] {
                3 => r[5] = m.online as u8,
                4 => {
                    r[5] = 87;
                    r[6] = 1;
                }
                1 => {
                    r[4] = 8;
                    r[9] = m.cid;
                    r[10] = 13;
                }
                7 => {
                    let n = p[4] as usize;
                    m.mem[addr..addr + n].copy_from_slice(&p[5..5 + n]);
                    m.wrote.push(addr as u16);
                }
                8 => {
                    let n = p[4] as usize;
                    r[5..5 + n].copy_from_slice(&m.mem[addr..addr + n]);
                }
                _ => {}
            }
            // events are interleaved and must be ignored
            q.push_back({
                let mut e = vec![8u8; 17];
                e[1] = 10;
                e
            });
            let mut w = vec![8];
            w.extend(r);
            q.push_back(w);
        });
        s
    }

    fn mouse() -> Arc<Mutex<Mouse>> {
        let mut mem = vec![0u8; 0x100];
        mem[0..2].copy_from_slice(&pair(1));
        mem[2..4].copy_from_slice(&pair(3));
        mem[4..6].copy_from_slice(&pair(1));
        for (n, d) in [800u16, 1600, 3200].into_iter().enumerate() {
            mem[12 + 4 * n..16 + 4 * n].copy_from_slice(&rec(dpi_id(d, 30000).unwrap()));
        }
        Arc::new(Mutex::new(Mouse { mem, cid: 10, online: true, wrote: vec![] }))
    }

    #[test]
    fn identify_checks_the_paired_mouse() {
        let m = mouse();
        let mut s = sim(&m);
        let id = Dareu::default().identify(&mut s, VID, 0x1154, "", true).unwrap();
        assert_eq!(id.model, "Dareu A950 Wing");
        assert!(id.caps.battery);
        m.lock().unwrap().cid = 11;
        assert!(Dareu::default().identify(&mut s, VID, 0x1154, "", true).is_none(), "another mouse on the receiver");
        m.lock().unwrap().cid = 10;
        m.lock().unwrap().online = false;
        assert!(Dareu::default().identify(&mut s, VID, 0x1154, "", true).is_none());
        assert!(Dareu::default().identify(&mut s, VID, 0x1234, "", false).is_none());
    }

    #[test]
    fn reads_and_writes_with_read_back() {
        let m = mouse();
        let mut e = dareu();
        e.sim = Some(sim(&m));
        e.proto = Dareu { wing: true, receiver: true };
        e.set_ident(testkit::ident("w", &C_WING_RX, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.dpi_count, cur.active_stage), (4, 3, 2));
        assert_eq!(&cur.dpi[..3], &[800, 1600, 3200]);
        let mut new = cur.clone();
        new.dpi[1] = 1800;
        new.rate_idx = 7;
        new.active_stage = 3;
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(&m.mem[16..20], &[35, 35, 0, 15]);
        assert_eq!(&m.mem[0..2], &pair(64));
        assert_eq!(&m.mem[4..6], &pair(2));
        assert_eq!(m.wrote, vec![16, 4, 0]);
    }

    #[test]
    fn cable_pro_mg_stops_at_1000_hz_and_refuses_odd_dpi() {
        let m = mouse();
        let mut e = dareu();
        e.sim = Some(sim(&m));
        e.proto = Dareu { wing: false, receiver: false };
        e.set_ident(testkit::ident("p", &C_PRO_CABLE, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut bad = cur.clone();
        bad.dpi[0] = 27000;
        assert!(e.apply_settings(&cx, bad).is_err());
        assert!(m.lock().unwrap().wrote.is_empty());
        assert!(C_PRO_CABLE.rates_hz.iter().all(|&r| r <= 1000));
        assert!(C_PRO_RX.rates_hz.iter().all(|&r| r < 8000), "8000 Hz was seen on the Wing only");
    }

    #[test]
    fn battery_only_on_receivers() {
        let m = mouse();
        let mut s = sim(&m);
        let mut p = Dareu { wing: true, receiver: true };
        let b = p.battery(&mut s).unwrap();
        assert_eq!((b.percent, b.charging), (Some(87), true));
        p.receiver = false;
        assert!(p.battery(&mut s).is_none());
    }
}
