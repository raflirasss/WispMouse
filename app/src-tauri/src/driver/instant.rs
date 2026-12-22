// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/instant/protocol.ts, src/drivers/instant/a825-hid.ts, docs/instant-a825.md
//! Instant Microelectronics A825 wired mice (Sades Kaze, EvoFox Phantom Air and other rebrands; VID 0x30FA,
//! collection 0xFF01:0x01, 8-byte feature report 7). See docs/instant-a825-protocol.md.
//!
//! Read-only: the only write proven to take effect goes to the mouse's stored configuration, which Wispmouse never does
//! on its own. It reads the DPI table (0x13, 0x15..0x17), active stage and stage mask (0x18, 0x19) and the polling
//! code (0x1E); no frame that stores anything is in the whitelist.

use std::collections::BTreeMap;

use super::budget::{Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE};
use super::{Caps, DpiRange, Onboard};
use crate::hid;
use crate::protocol::{Settings, STAGES};

pub const VID: u16 = 0x30FA;
const IDS: &[(u16, u16)] = &[(VID, 0x1440), (VID, 0x1E01), (VID, 0x7F7F)];
const RATES: [u16; 4] = [125, 250, 500, 1000];
const RATE_CODES: [u8; 4] = [0x07, 0x03, 0x01, 0x00];
/// DPI gears and their 5-bit codes (code 11 is skipped by the firmware).
const GEARS: [u16; 23] = [200, 400, 600, 800, 1000, 1200, 1400, 1600, 1800, 2000, 2400, 3200, 4000, 4800, 5600, 6400, 7200, 8000, 8800, 9600, 10400, 11200, 12800];
const DPI_RANGES: &[DpiRange] = &[
    DpiRange { min: 200, max: 2000, step: 200 },
    DpiRange { min: 2400, max: 11200, step: 800 },
    DpiRange { min: 12800, max: 12800, step: 800 },
];

const BLOCK: u8 = 0x18;
const COMMIT: u8 = 0x00;
const SELECT: u8 = 0x03;
const READ: u8 = 0x05;

const HIGH: u16 = 0x0013;
const LOW: u16 = 0x0015;
const ACTIVE: u16 = 0x0018;
const MASK: u16 = 0x0019;
const POLLING: u16 = 0x001E;

pub static CAPS: Caps = Caps {
    id: "instant",
    name: "Instant A825",
    models: &["Sades Kaze", "EvoFox Phantom Air", "Instant A825"],
    verified: false,
    settings: true,
    dpi_min: 200,
    dpi_max: 12800,
    dpi_step: 200,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: DPI_RANGES,
    max_stages: 6,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: Onboard { dpi_readonly: true, read_only: true, ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "Tutup app mouse dulu",
    official_exe: None,
    usb_ids: IDS,
};

fn frame(sub: u8, address: u16) -> Vec<u8> {
    let [lo, hi] = address.to_le_bytes();
    vec![BLOCK, sub, 0, lo, hi, 0, 0]
}

/// Only the three frames of a one-byte read: select (an empty, unfinished block frame), commit, read.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(7, d) = x else { return false };
    d.len() == 7 && d[0] == BLOCK && matches!(d[1], COMMIT | SELECT | READ) && d[2] == 0 && d[5] == 0 && d[6] == 0 && u16::from_le_bytes([d[3], d[4]]) < 0x40
}

fn send(l: &mut dyn Link, f: Vec<u8>) -> Result<(), String> {
    l.send(&Xfer::Feature(7, f))
}

fn read_byte(l: &mut dyn Link, address: u16) -> Result<u8, String> {
    send(l, frame(SELECT, address))?;
    send(l, frame(COMMIT, address))?;
    send(l, frame(READ, address))?;
    let reply = l.get_feature(7);
    send(l, frame(COMMIT, address))?;
    reply?.get(1).copied().ok_or_else(|| "mouse tidak menjawab".to_string())
}

/// The DPI records as stored: high bits, three low bytes, active stage byte, stage mask byte.
struct Table {
    high: u8,
    low: [u8; 3],
    active: u8,
    mask: u8,
}

fn read_table(l: &mut dyn Link) -> Result<Table, String> {
    Ok(Table {
        high: read_byte(l, HIGH)?,
        low: [read_byte(l, LOW)?, read_byte(l, LOW + 1)?, read_byte(l, LOW + 2)?],
        active: read_byte(l, ACTIVE)?,
        mask: read_byte(l, MASK)?,
    })
}

impl Table {
    fn count(&self) -> u8 {
        (8 - (self.mask & 0x3F).leading_zeros() as u8).max(1)
    }

    fn dpi(&self, stage: usize) -> u16 {
        let packed = self.low[stage / 2];
        let nibble = if stage % 2 == 0 { packed >> 4 } else { packed & 0x0F };
        let code = ((self.high >> stage) & 1) << 4 | nibble;
        match code {
            1..=10 => GEARS[code as usize - 1],
            12..=24 => GEARS[code as usize - 2],
            _ => 0,
        }
    }
}

fn path_ok(c: &hid::Collection, _: bool) -> bool {
    c.feature_len >= 8
}

static SPEC: Spec = Spec {
    brand: "Instant A825",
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
pub struct Instant;

pub fn instant() -> Engine<Instant> {
    Engine::new(Instant)
}

impl Proto for Instant {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        // the stored image of an A825 starts with 0x5A
        if !listed || vid != VID || read_byte(l, 0).ok()? != 0x5A {
            return None;
        }
        let model = if pid == 0x1440 { "Sades Kaze (Instant A825)" } else { "Instant A825" };
        Some(Ident { model: model.into(), caps: &CAPS, known: true, mode: MODE_CABLE, cable: true })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let t = read_table(l)?;
        let count = t.count().min(6);
        let mut dpi = [0u16; STAGES];
        for (i, d) in dpi.iter_mut().enumerate().take(6) {
            *d = t.dpi(i);
        }
        let code = read_byte(l, POLLING)?;
        let rate_idx = RATE_CODES.iter().position(|&c| c == code).map_or(KEEP, |i| i as u8 + 1);
        let active_stage = (t.active & 0x07).min(count - 1) + 1;
        Ok(Settings { rate_idx, dpi_count: count, active_stage, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, _l: &mut dyn Link, _cur: &Settings, _new: &Settings) -> Result<(), String> {
        Err("mouse ini hanya bisa dibaca: setiap tulisan tersimpan permanen".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{testkit, Sim};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    fn mouse() -> Sim {
        let mut bytes = [0u8; 64];
        // the start of the stored image of the tested unit
        bytes[..2].copy_from_slice(&[0x5A, 0x03]);
        bytes[0x13..0x1F].copy_from_slice(&[0, 0, 0x24, 0x68, 0xAC, 0xE1, 0x3F, 0, 0, 0, 0, 0]);
        let asked = Arc::new(Mutex::new(0usize));
        let a = asked.clone();
        let mut sim = Sim::new(allowed);
        sim.on_send = Box::new(move |x, _| {
            if x.data()[1] == READ {
                *a.lock().unwrap() = x.data()[3] as usize;
            }
        });
        sim.on_get = Box::new(move |_| {
            let mut r = vec![0u8; 8];
            (r[0], r[1]) = (7, bytes[*asked.lock().unwrap()]);
            r
        });
        sim
    }

    #[test]
    fn whitelist_has_no_frame_that_stores_anything() {
        assert!(allowed(&Xfer::Feature(7, frame(SELECT, POLLING))));
        // block finish, save mode and a data byte
        assert!(!allowed(&Xfer::Feature(7, frame(0x09, POLLING))));
        assert!(!allowed(&Xfer::Feature(7, frame(0x10, 0))));
        assert!(!allowed(&Xfer::Feature(7, vec![BLOCK, SELECT, 0, 0x1E, 0, 3, 0])));
    }

    #[test]
    fn reads_the_stored_image_and_refuses_every_write() {
        let mut sim = mouse();
        let mut e = instant();
        let id = e.proto.identify(&mut sim, VID, 0x1440, "USB GAMING MOUSE", true).unwrap();
        assert!(id.caps.onboard.read_only && id.caps.onboard.dpi_readonly && !id.caps.onboard.stages_editable);
        e.set_ident(id);
        e.sim = Some(sim);
        let (cx, _) = testkit::ctx();
        let s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage), (4, 6, 2));
        assert_eq!(&s.dpi[..6], &[400, 800, 1200, 1600, 2000, 2400]);
        let mut new = s.clone();
        new.rate_idx = 1;
        assert!(e.apply_settings(&cx, new).unwrap_err().contains("hanya bisa dibaca"));
    }
}
