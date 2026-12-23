// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/redragon/{m719-pro,m991,polaris}.ts, src/drivers/redragon/m719-pro-hid.ts
//! CompX "JM03 / OemDrv" family on VID 0x25A7 that Redragon uses: M719 RGB PRO, M991 (and M913, detected only) and the
//! AQIRYS Polaris. Commands go out as feature report 8 (collection 0xFF02), answers come back as input report 9
//! (collection 0xFF01). Every packet's 17 wire bytes sum to 0x55; every EEPROM record sums to 0x55 as well.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/redragon/{m719-pro,m991,polaris}.ts,
//! src/drivers/redragon/m719-pro-hid.ts. See docs/jm03-protocol.md.
//!
//! No family detection on purpose: the same VID carries the Inno X1 / Rexus protocol (FA7B / FA7C) and nothing proven
//! tells these ids apart from it by an unlisted PID.

use std::collections::BTreeMap;

use super::budget::{self, gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, DpiRange, Extra, Onboard};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x25A7;
const RATES: [u16; 4] = [125, 250, 500, 1000];
const RATE_CODES: [u8; 4] = [8, 4, 2, 1];

const IDS: &[(u16, u16)] = &[(VID, 0xFA7E), (VID, 0xFAB0), (VID, 0xFA07), (VID, 0xFA08), (VID, 0xFA0F), (VID, 0xFA0B), (VID, 0xFA0C)];

// ---------- packets ----------

/// The 16-byte payload of a packet with checksum for report id `rid`.
pub fn packet(rid: u8, cmd: u8, sub: u8, addr: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 16];
    p[0] = cmd;
    p[1] = sub;
    p[2] = (addr >> 8) as u8;
    p[3] = addr as u8;
    p[4] = data.len() as u8;
    p[5..5 + data.len()].copy_from_slice(data);
    p[15] = packet_sum(rid, &p);
    p
}

fn packet_sum(rid: u8, p: &[u8]) -> u8 {
    0x55u8.wrapping_sub(p[..15].iter().fold(rid, |a, &b| a.wrapping_add(b)))
}

/// A record `[v, 0x55 - v]` (a scalar) or a record whose bytes sum to 0x55.
fn scalar(v: u8) -> [u8; 2] {
    [v, 0x55u8.wrapping_sub(v)]
}

fn record_ok(r: &[u8]) -> bool {
    r.iter().fold(0u8, |a, &b| a.wrapping_add(b)) == 0x55
}

/// Writes this client may send: polling, active stage, lift-off and the DPI stage records. Stage count is not edited.
fn write_ok(addr: u16, len: usize) -> bool {
    let a = addr as usize;
    [(0x0000, 0x0002), (0x0004, 0x0006), (0x000a, 0x000c), (0x000c, 0x002c)].iter().any(|&(lo, hi)| a >= lo && a + len <= hi)
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(8, d) = x else { return false };
    if d.len() != 16 || d[15] != packet_sum(8, d) {
        return false;
    }
    let addr = (d[2] as u16) << 8 | d[3] as u16;
    let len = d[4] as usize;
    match d[0] {
        // handshake challenge (4 bytes), connect status, battery: no memory involved
        0x01 => d[1] == 0 && len == 4 && addr == 0,
        0x03 | 0x04 => d[1..15].iter().all(|&b| b == 0),
        // read: at most 10 bytes inside the 0x0000..0x0100 settings area
        0x08 => d[1] == 0 && (1..=10).contains(&len) && addr < 0x0100 && d[5..15].iter().all(|&b| b == 0),
        0x07 => d[1] == 0 && (1..=10).contains(&len) && write_ok(addr, len) && d[5 + len..15].iter().all(|&b| b == 0),
        // 02 (driver online), 05, 06, 09 (= restore factory defaults on the wire), 0a and the rest: never
        _ => false,
    }
}

/// Answer to the 01 challenge: bytes 5..9 of the reply.
pub fn handshake_answer(key: u8, c: [u8; 4]) -> [u8; 4] {
    [
        key.wrapping_add(c[1]).wrapping_add(c[0]),
        c[2].wrapping_add(c[1].wrapping_shl(1)),
        c[3].wrapping_add(c[2].wrapping_mul(3)),
        c[0].wrapping_add(c[3].wrapping_shl(2)),
    ]
}

const CHALLENGE: [u8; 4] = [0x17, 0x2a, 0x3d, 0x50];

fn reply_ok(r: &[u8]) -> bool {
    r.len() >= 17 && r[0] == 9 && r[1..17].iter().fold(0u8, |a, &b| a.wrapping_add(b)).wrapping_add(9) == 0x55
}

/// Sends one packet and waits for its answer (payload without the id). A busy write (status 1) is repeated.
fn txn(l: &mut dyn Link, cmd: u8, addr: u16, data: &[u8]) -> Result<Vec<u8>, String> {
    let busy_tries = if cmd == 0x07 { 4 } else { 1 };
    for attempt in 0..busy_tries {
        l.drain()?;
        l.send(&Xfer::Feature(8, packet(8, cmd, 0, addr, data)))?;
        let r = wait_for(l, 900, |r| {
            reply_ok(r) && r[1] == cmd && (!matches!(cmd, 7 | 8) || (r[3] as u16) << 8 | r[4] as u16 == addr)
        })?;
        let p = r[1..17].to_vec();
        if cmd == 0x07 {
            match p[1] {
                0 => {}
                1 => {
                    gap(15 * (attempt + 1));
                    continue;
                }
                s => return Err(format!("mouse menolak tulis (status {s})")),
            }
        }
        return Ok(p);
    }
    Err("mouse sibuk".into())
}

fn read_mem(l: &mut dyn Link, addr: u16, len: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let n = (len - out.len()).min(8);
        let a = addr + out.len() as u16;
        // a read carries its length in byte 4 and no data
        l.drain()?;
        let mut pk = packet(8, 0x08, 0, a, &[]);
        pk[4] = n as u8;
        pk[15] = packet_sum(8, &pk);
        l.send(&Xfer::Feature(8, pk))?;
        let r = wait_for(l, 900, |r| reply_ok(r) && r[1] == 0x08 && (r[3] as u16) << 8 | r[4] as u16 == a)?;
        if r[2] != 0 || (r[5] as usize) < n {
            return Err("balasan baca tidak cocok".into());
        }
        out.extend_from_slice(&r[6..6 + n]);
    }
    Ok(out)
}

fn write_mem(l: &mut dyn Link, addr: u16, data: &[u8]) -> Result<(), String> {
    txn(l, 0x07, addr, data)?;
    gap(15);
    if read_mem(l, addr, data.len())? != data {
        return Err("mouse tidak menyimpan nilai (dibaca ulang berbeda)".into());
    }
    Ok(())
}

// ---------- DPI codecs ----------

const M719_CODES: [u8; 49] = [
    0x04, 0x06, 0x08, 0x0b, 0x0d, 0x0f, 0x12, 0x14, 0x16, 0x19, 0x1b, 0x1d, 0x20, 0x22, 0x24, 0x27, 0x29, 0x2b, 0x2e, 0x30, 0x32, 0x34, 0x37,
    0x39, 0x3b, 0x3e, 0x40, 0x42, 0x45, 0x47, 0x49, 0x4c, 0x4e, 0x50, 0x53, 0x55, 0x57, 0x5a, 0x5c, 0x5e, 0x61, 0x63, 0x65, 0x68, 0x6a, 0x6c, 0x6f,
    0x71, 0x73,
];

const POLARIS_TABLE: [(u16, u8); 55] = [
    (100, 0x00), (200, 0x02), (300, 0x03), (400, 0x04), (500, 0x05), (600, 0x06), (700, 0x07), (800, 0x09), (900, 0x0a), (1000, 0x0b),
    (1100, 0x0c), (1200, 0x0d), (1300, 0x0e), (1400, 0x10), (1500, 0x11), (1600, 0x12), (1700, 0x13), (1800, 0x14), (1900, 0x16),
    (2000, 0x17), (2100, 0x18), (2200, 0x19), (2300, 0x1a), (2400, 0x1b), (2500, 0x1d), (2600, 0x1e), (2700, 0x1f), (2800, 0x20),
    (2900, 0x21), (3000, 0x23), (3200, 0x26), (3600, 0x2a), (4000, 0x2f), (4800, 0x39), (5000, 0x3b), (5500, 0x41), (6000, 0x47),
    (6400, 0x4c), (6600, 0x4f), (7000, 0x53), (7200, 0x56), (7300, 0x57), (7400, 0x58), (7500, 0x59), (8000, 0x5f), (8500, 0x65),
    (9000, 0x6b), (9600, 0x73), (10000, 0x77), (11000, 0x83), (12000, 0x8f), (13000, 0x9b), (14000, 0xa7), (15000, 0xb3), (16000, 0xbd)
];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Codec {
    M719,
    M991,
    Polaris,
}

/// `[x, y, hi, checksum]` of a stage, or None when the DPI is not one the mouse takes.
pub fn encode(codec: Codec, dpi: u16) -> Option<[u8; 4]> {
    let (code, hi) = match codec {
        Codec::M719 => {
            let (half, hi) = match dpi {
                200..=5000 if dpi % 100 == 0 => (dpi, 0),
                5200..=10000 if dpi % 200 == 0 => (dpi / 2, 1),
                _ => return None,
            };
            (M719_CODES[(half / 100 - 2) as usize], hi)
        }
        Codec::M991 => match dpi {
            100..=10000 if dpi % 50 == 0 => ((dpi / 50 - 1) as u8, 0),
            10100..=19000 if dpi % 100 == 0 => ((dpi / 100 - 1) as u8, 1),
            _ => return None,
        },
        Codec::Polaris => (POLARIS_TABLE.iter().find(|(d, _)| *d == dpi)?.1, 0),
    };
    Some([code, code, hi, 0x55u8.wrapping_sub(code).wrapping_sub(code).wrapping_sub(hi)])
}

pub fn decode(codec: Codec, r: &[u8]) -> u16 {
    let (b0, hi) = (r[0], r[2]);
    match codec {
        Codec::M719 => {
            let i = M719_CODES.iter().enumerate().min_by_key(|(_, &c)| (c as i16 - b0 as i16).abs()).map_or(0, |(i, _)| i);
            (i as u16 + 2) * 100 * if hi != 0 { 2 } else { 1 }
        }
        Codec::M991 => (b0 as u16 + 1) * if hi != 0 { 100 } else { 50 },
        Codec::Polaris => POLARIS_TABLE.iter().min_by_key(|(_, c)| (*c as i16 - b0 as i16).abs()).map_or(0, |(d, _)| *d),
    }
}

// ---------- caps ----------

static RANGES_M719: [DpiRange; 2] = [DpiRange { min: 200, max: 5000, step: 100 }, DpiRange { min: 5200, max: 10000, step: 200 }];
static RANGES_M991: [DpiRange; 2] = [DpiRange { min: 100, max: 10000, step: 50 }, DpiRange { min: 10100, max: 19000, step: 100 }];
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS_LOD: [Extra; 1] = [Extra { key: "lod", label: "Jarak angkat (LOD)", options: LOD }];

#[allow(clippy::too_many_arguments)]
const fn caps(models: &'static [&'static str], verified: bool, settings: bool, dpi: (u16, u16, u16), ranges: &'static [DpiRange], n: u8, extras: &'static [Extra], battery: bool) -> Caps {
    Caps {
        id: "redragon-jm03",
        name: "Redragon (CompX)",
        models,
        verified,
        settings,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz: if settings { &RATES } else { &[] },
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: ranges,
        max_stages: n,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps(
    &["Redragon M719 RGB PRO", "Redragon M991", "Redragon M913 Impact Elite (terdeteksi saja)", "AQIRYS Polaris"],
    false,
    true,
    (100, 19000, 50),
    &[],
    7,
    &[],
    true,
);
static C_M719_W: Caps = caps(&["Redragon M719 RGB PRO"], true, true, (200, 10000, 100), &RANGES_M719, 5, &[], true);
static C_M719_C: Caps = caps(&["Redragon M719 RGB PRO"], true, true, (200, 10000, 100), &RANGES_M719, 5, &[], false);
static C_M991_W: Caps = caps(&["Redragon M991"], false, true, (100, 19000, 50), &RANGES_M991, 5, &[], true);
static C_M991_C: Caps = caps(&["Redragon M991"], false, true, (100, 19000, 50), &RANGES_M991, 5, &[], false);
static C_POL_W: Caps = caps(&["AQIRYS Polaris"], false, true, (100, 16000, 100), &[], 7, &EXTRAS_LOD, true);
static C_POL_C: Caps = caps(&["AQIRYS Polaris"], false, true, (100, 16000, 100), &[], 7, &EXTRAS_LOD, false);
/// The M913's DPI hi byte and its "commit" packet are unproven (the M913 has no capture): detected only.
static C_M913: Caps = caps(&["Redragon M913 Impact Elite (terdeteksi saja)"], false, false, (0, 0, 1), &[], 0, &[], false);

pub static SPEC: Spec = Spec {
    brand: "Redragon",
    pages: &[(VID, 0xFF02, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: Some((0xFF01, None)),
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Model {
    M719,
    M991,
    M913,
    Polaris,
}

pub struct Jm03 {
    model: Model,
    wireless: bool,
}

impl Default for Jm03 {
    fn default() -> Self {
        Jm03 { model: Model::M719, wireless: false }
    }
}

impl Jm03 {
    fn codec(&self) -> Codec {
        match self.model {
            Model::M719 => Codec::M719,
            Model::M991 | Model::M913 => Codec::M991,
            Model::Polaris => Codec::Polaris,
        }
    }
    fn max_stages(&self) -> usize {
        if self.model == Model::Polaris { 7 } else { 5 }
    }
    fn key(&self) -> u8 {
        if self.model == Model::Polaris { 7 } else { 5 }
    }
    /// A receiver answers only while its mouse is awake and linked.
    fn online(&self, l: &mut dyn Link) -> Result<(), String> {
        if !self.wireless {
            return Ok(());
        }
        let p = txn(l, 0x03, 0, &[])?;
        let online = if p[4] == 1 { p[5] != 0 } else { p[5] != 0 || p[4] != 0 };
        if p[1] == 0 && online { Ok(()) } else { Err("mouse mati atau tidur; gerakkan mouse".into()) }
    }
}

impl Proto for Jm03 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        let low = name.to_lowercase();
        let (model, wired) = match pid {
            0xFA7E => (Model::M719, false),
            0xFAB0 => (Model::M719, true),
            0xFA07 | 0xFA08 => (if low.contains("m913") || low.contains("impact elite") { Model::M913 } else { Model::M991 }, pid == 0xFA08),
            0xFA0F | 0xFA0B => (Model::Polaris, false),
            0xFA0C => (Model::Polaris, true),
            _ => return None,
        };
        self.model = model;
        self.wireless = !wired;
        l.drain().ok()?;
        // read-only: connect status (receiver), then the challenge, whose answer proves the protocol and the OEM key
        self.online(l).ok()?;
        let p = txn(l, 0x01, 0, &CHALLENGE).ok()?;
        // 01 is sent as a 4-byte write-less challenge: the data sits in bytes 5..9
        if p[1] != 0 || p[5..9] != handshake_answer(self.key(), CHALLENGE) {
            return None;
        }
        let (name, caps): (&str, &'static Caps) = match (model, wired) {
            (Model::M719, false) => ("Redragon M719 RGB PRO", &C_M719_W),
            (Model::M719, true) => ("Redragon M719 RGB PRO", &C_M719_C),
            (Model::M991, false) => ("Redragon M991", &C_M991_W),
            (Model::M991, true) => ("Redragon M991", &C_M991_C),
            (Model::Polaris, false) => ("AQIRYS Polaris", &C_POL_W),
            (Model::Polaris, true) => ("AQIRYS Polaris", &C_POL_C),
            (Model::M913, _) => ("Redragon M913 Impact Elite", &C_M913),
        };
        let (mode, cable) = if wired { (MODE_CABLE, true) } else { (MODE_DONGLE, false) };
        Some(Ident { model: name.into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        if self.model == Model::M913 {
            return Err("M913: terdeteksi saja".into());
        }
        self.online(l)?;
        let sc = |l: &mut dyn Link, a: u16| -> Result<u8, String> {
            let b = read_mem(l, a, 2)?;
            if b[0].wrapping_add(b[1]) != 0x55 {
                return Err("checksum catatan salah".into());
            }
            Ok(b[0])
        };
        let poll = sc(l, 0x0000)?;
        let rate_idx = RATE_CODES.iter().position(|&c| c == poll).map_or(KEEP, |i| i as u8 + 1);
        let count = sc(l, 0x0002)? as usize;
        if !(1..=self.max_stages()).contains(&count) {
            return Err("jumlah stage tidak dikenal".into());
        }
        let active = ((sc(l, 0x0004)? & 0x0f) as usize).min(self.max_stages() - 1).min(count - 1);
        let recs = read_mem(l, 0x000c, 4 * count)?;
        let mut dpi = [0u16; STAGES];
        for (n, r) in recs.chunks(4).enumerate() {
            if !record_ok(r) {
                return Err("checksum stage DPI salah".into());
            }
            dpi[n] = decode(self.codec(), r);
        }
        let mut extras = BTreeMap::new();
        if self.model == Model::Polaris {
            let v = sc(l, 0x000a)?;
            if (1..=2).contains(&v) {
                extras.insert("lod".to_string(), v as u16);
            }
        }
        Ok(Settings { rate_idx, dpi_count: count as u8, active_stage: active as u8 + 1, dpi, scroll_reversed: false, debounce_ms: 0, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        self.online(l)?;
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                let rec = encode(self.codec(), new.dpi[n]).ok_or_else(|| format!("DPI {} tidak ada di tabel mouse ini", new.dpi[n]))?;
                write_mem(l, 0x000c + 4 * n as u16, &rec)?;
            }
        }
        if new.active_stage != cur.active_stage {
            write_mem(l, 0x0004, &scalar(new.active_stage - 1))?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            write_mem(l, 0x0000, &scalar(RATE_CODES[new.rate_idx as usize - 1]))?;
        }
        if let (Some(&v), Model::Polaris) = (new.extras.get("lod"), self.model) {
            if cur.extras.get("lod") != Some(&v) {
                write_mem(l, 0x000a, &scalar(v as u8))?;
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if !self.wireless {
            return None;
        }
        self.online(l).ok()?;
        let p = txn(l, 0x04, 0, &[]).ok()?;
        let level = p[5] & 0x7f;
        if level > 10 || (level == 0 && p[6] == 0 && p[4] == 0) {
            return None;
        }
        Some(Battery { percent: Some(level * 10).filter(|&p| p > 0), charging: p[5] & 0x80 != 0 || p[6] != 0, ..Battery::now() })
    }
}

pub fn jm03() -> Engine<Jm03> {
    Engine::new(Jm03::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    fn wire(p: &[u8]) -> Vec<u8> {
        let mut v = vec![8];
        v.extend_from_slice(p);
        v
    }

    #[test]
    fn packets_match_captures() {
        // captured polaris.test.ts:41-42
        assert_eq!(wire(&packet(8, 0x08, 0, 0, &[]).iter().enumerate().map(|(i, &b)| if i == 4 { 10 } else { b }).collect::<Vec<_>>())[1..6], [8, 0, 0, 0, 10]);
        let mut r = packet(8, 0x08, 0, 0, &[]);
        r[4] = 10;
        r[15] = packet_sum(8, &r);
        assert_eq!(r[15], 0x3b);
        let w = packet(8, 0x07, 0, 0, &scalar(2));
        assert_eq!(&w[..8], &[7, 0, 0, 0, 2, 2, 0x53, 0]);
        assert_eq!(w[15], 0xef);
        // handshake, captured
        let h = packet(8, 0x01, 0, 0, &[0x0f, 0x48, 0x24, 0x36]);
        assert_eq!(h[15], 0x97);
        assert_eq!(handshake_answer(5, [0x10, 0x20, 0x30, 0x40]), [0x35, 0x70, 0xd0, 0x10]);
        assert_eq!(handshake_answer(7, [0x0f, 0x48, 0x24, 0x36]), [0x5e, 0xb4, 0xa2, 0xe7]);
        assert_eq!(packet(8, 0x03, 0, 0, &[])[15], 0x4a);
        assert_eq!(packet(8, 0x04, 0, 0, &[])[15], 0x49);
    }

    #[test]
    fn dpi_codecs_match_openmouse() {
        for (dpi, rec) in [(100, [0x01, 0x01, 0x00, 0x53]), (1000, [0x13, 0x13, 0x00, 0x2f]), (10000, [0xc7, 0xc7, 0x00, 0xc7]), (10100, [0x64, 0x64, 0x01, 0x8c]), (19000, [0xbd, 0xbd, 0x01, 0xda])] {
            assert_eq!(encode(Codec::M991, dpi), Some(rec), "{dpi}");
            assert_eq!(decode(Codec::M991, &rec), dpi);
        }
        assert_eq!(decode(Codec::M991, &[0x17, 0x17, 0, 0x27]), 1200);
        for (dpi, rec) in [(800, [0x12, 0x12, 0x00, 0x31]), (5200, [0x3b, 0x3b, 0x01, 0xde])] {
            assert_eq!(encode(Codec::M719, dpi), Some(rec), "{dpi}");
            assert_eq!(decode(Codec::M719, &rec), dpi);
        }
        for (dpi, rec) in [(400, [0x04, 0x04, 0x00, 0x4d]), (800, [0x09, 0x09, 0x00, 0x43]), (1600, [0x12, 0x12, 0x00, 0x31]), (3200, [0x26, 0x26, 0x00, 0x09]), (8000, [0x5f, 0x5f, 0x00, 0x97]), (10000, [0x77, 0x77, 0x00, 0x67]), (16000, [0xbd, 0xbd, 0x00, 0xdb]), (1000, [0x0b, 0x0b, 0x00, 0x3f]), (6000, [0x47, 0x47, 0x00, 0xc7])] {
            assert_eq!(encode(Codec::Polaris, dpi), Some(rec), "{dpi}");
            assert_eq!(decode(Codec::Polaris, &rec), dpi);
        }
        assert_eq!(encode(Codec::M719, 5100), None);
        assert_eq!(encode(Codec::Polaris, 3300), None);
        assert_eq!(encode(Codec::M991, 10050), None);
        assert!(record_ok(&encode(Codec::M719, 3300).unwrap()));
    }

    #[test]
    fn whitelist_blocks_restore_defaults_and_strays() {
        let f = |c: u8, a: u16, d: &[u8]| Xfer::Feature(8, packet(8, c, 0, a, d));
        assert!(allowed(&f(0x07, 0x000c, &[1, 1, 0, 0x53])));
        assert!(allowed(&f(0x07, 0x0000, &scalar(1))));
        assert!(allowed(&f(0x03, 0, &[])));
        assert!(!allowed(&f(0x09, 0, &[])), "09 restores factory defaults");
        assert!(!allowed(&f(0x02, 0, &[0])), "driver online is not needed");
        assert!(!allowed(&f(0x07, 0x0002, &scalar(3))), "stage count is not edited");
        assert!(!allowed(&f(0x07, 0x0060, &[0; 4])), "buttons are not written");
        assert!(!allowed(&f(0x07, 0x00a0, &[0; 7])), "lighting is not written");
        let mut bad = packet(8, 0x03, 0, 0, &[]);
        bad[15] ^= 1;
        assert!(!allowed(&Xfer::Feature(8, bad)));
    }

    struct Mouse {
        mem: Vec<u8>,
        key: u8,
        online: bool,
        wrote: Vec<u16>,
        sent: Vec<u8>,
    }

    fn reply(m: &Mouse, p: &[u8]) -> Option<Vec<u8>> {
        let cmd = p[0];
        let mut r = vec![0u8; 16];
        r[0] = cmd;
        r[2] = p[2];
        r[3] = p[3];
        let addr = (p[2] as usize) << 8 | p[3] as usize;
        match cmd {
            0x03 => {
                r[4] = 1;
                r[5] = m.online as u8;
            }
            0x01 => {
                r[4] = 4;
                r[5..9].copy_from_slice(&handshake_answer(m.key, [p[5], p[6], p[7], p[8]]));
            }
            0x04 => {
                r[4] = 2;
                r[5] = 7;
            }
            0x08 => {
                let n = p[4] as usize;
                r[4] = p[4];
                r[5..5 + n].copy_from_slice(&m.mem[addr..addr + n]);
                // the real mouse answers `[08, 00, hi, lo, len, data]`
            }
            0x07 => r[4] = p[4],
            _ => return None,
        }
        // reply layout: [cmd, status, addrHi, addrLo, len, data...]
        let mut out = vec![0u8; 16];
        out[0] = r[0];
        out[1] = 0;
        out[2] = p[2];
        out[3] = p[3];
        out[4] = r[4];
        match cmd {
            0x08 => out[5..15].copy_from_slice(&r[5..15]),
            0x03 | 0x01 | 0x04 => out[5..15].copy_from_slice(&r[5..15]),
            _ => {}
        }
        out[15] = packet_sum(9, &out);
        let mut w = vec![9];
        w.extend(out);
        Some(w)
    }

    fn sim(m: &Arc<Mutex<Mouse>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let mut m = a.lock().unwrap();
            let p = x.data().to_vec();
            m.sent.push(p[0]);
            if p[0] == 0x07 {
                let addr = (p[2] as usize) << 8 | p[3] as usize;
                let n = p[4] as usize;
                m.mem[addr..addr + n].copy_from_slice(&p[5..5 + n]);
                m.wrote.push(addr as u16);
            }
            if let Some(r) = reply(&m, &p) {
                q.push_back(r);
            }
        });
        s
    }

    fn mouse(key: u8, codec: Codec) -> Arc<Mutex<Mouse>> {
        let mut mem = vec![0u8; 0x100];
        mem[0..2].copy_from_slice(&scalar(1));
        mem[2..4].copy_from_slice(&scalar(5));
        mem[4..6].copy_from_slice(&scalar(2));
        mem[10..12].copy_from_slice(&scalar(2));
        for (n, d) in [800u16, 1200, 1600, 2400, 3200].into_iter().enumerate() {
            mem[12 + 4 * n..16 + 4 * n].copy_from_slice(&encode(codec, d).unwrap());
        }
        Arc::new(Mutex::new(Mouse { mem, key, online: true, wrote: vec![], sent: vec![] }))
    }

    #[test]
    fn identify_verifies_the_key_and_only_reads() {
        let m = mouse(5, Codec::M991);
        let mut s = sim(&m);
        let id = Jm03::default().identify(&mut s, VID, 0xFA08, "", true).unwrap();
        assert_eq!(id.model, "Redragon M991");
        assert!(id.cable && !id.caps.battery);
        assert_eq!(m.lock().unwrap().sent, vec![0x01], "cable: only the challenge");
        // a receiver asks the connect status first
        let m = mouse(5, Codec::M991);
        let mut s = sim(&m);
        let id = Jm03::default().identify(&mut s, VID, 0xFA07, "Compx 2.4G Wireless Receiver", true).unwrap();
        assert!(!id.cable && id.caps.battery);
        assert_eq!(m.lock().unwrap().sent, vec![0x03, 0x01]);
        // the M913 is told by name and is detected only
        let id = Jm03::default().identify(&mut s, VID, 0xFA07, "Redragon M913 Impact Elite", true).unwrap();
        assert!(!id.caps.settings);
        // the wrong key: not this protocol
        let m = mouse(7, Codec::M991);
        let mut s = sim(&m);
        assert!(Jm03::default().identify(&mut s, VID, 0xFA08, "", true).is_none());
        // a mouse that is off is not guessed
        let m = mouse(5, Codec::M991);
        m.lock().unwrap().online = false;
        let mut s = sim(&m);
        assert!(Jm03::default().identify(&mut s, VID, 0xFA07, "", true).is_none());
        // unlisted ids are never claimed
        assert!(Jm03::default().identify(&mut s, VID, 0xFA7B, "", false).is_none());
    }

    fn engine(model: Model, codec: Codec, wireless: bool) -> (Engine<Jm03>, Arc<Mutex<Mouse>>) {
        let m = mouse(if model == Model::Polaris { 7 } else { 5 }, codec);
        let mut e = jm03();
        e.sim = Some(sim(&m));
        e.proto = Jm03 { model, wireless };
        let c: &'static Caps = match model {
            Model::M719 => &C_M719_C,
            Model::M991 => &C_M991_C,
            _ => &C_POL_C,
        };
        e.set_ident(testkit::ident("t", c, true));
        (e, m)
    }

    #[test]
    fn reads_and_writes_with_read_back() {
        let (mut e, m) = engine(Model::M991, Codec::M991, false);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.dpi_count, cur.active_stage), (4, 5, 3));
        assert_eq!(&cur.dpi[..5], &[800, 1200, 1600, 2400, 3200]);
        let mut new = cur.clone();
        new.dpi[1] = 12500;
        new.rate_idx = 2;
        new.active_stage = 1;
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.wrote, vec![0x10, 0x04, 0x00]);
        assert_eq!(&m.mem[16..20], &encode(Codec::M991, 12500).unwrap());
        assert_eq!(&m.mem[0..2], &scalar(4));
    }

    #[test]
    fn refuses_a_dpi_off_the_table_and_polaris_lod_round_trips() {
        let (mut e, m) = engine(Model::Polaris, Codec::Polaris, false);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(cur.extras.get("lod"), Some(&2));
        let mut bad = cur.clone();
        bad.dpi[0] = 3300;
        assert!(e.apply_settings(&cx, bad).is_err());
        assert!(m.lock().unwrap().wrote.is_empty());
        let mut new = cur;
        new.extras.insert("lod".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(&m.lock().unwrap().mem[10..12], &scalar(1));
    }

    #[test]
    fn a_receiver_that_is_off_blocks_everything() {
        let (mut e, m) = engine(Model::M719, Codec::M719, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        m.lock().unwrap().online = false;
        let mut new = cur;
        new.rate_idx = 1;
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(m.lock().unwrap().wrote.is_empty());
    }

    #[test]
    fn battery_in_ten_percent_steps() {
        let m = mouse(5, Codec::M719);
        let mut s = sim(&m);
        let mut p = Jm03 { model: Model::M719, wireless: true };
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(70));
        p.wireless = false;
        assert!(p.battery(&mut s).is_none());
    }

    #[test]
    fn caps_are_consistent() {
        for c in [&CAPS, &C_M719_W, &C_M719_C, &C_M991_W, &C_M991_C, &C_POL_W, &C_POL_C, &C_M913] {
            assert!(c.rates_hz.iter().all(|&r| r <= 1000));
            assert_eq!(c.usb_ids, IDS);
            for r in c.dpi_ranges {
                assert!(r.min >= c.dpi_min && r.max <= c.dpi_max);
            }
        }
        assert!(!C_M913.settings && C_M719_W.verified && !C_M991_W.verified);
    }
}
