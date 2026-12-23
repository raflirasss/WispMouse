// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/drivers/keychron/mouse-8k-hid.ts, src/drivers/keychron/launcher-mouse.ts, src/drivers/keychron/mouse-1k-hid.ts, src/keychron/index.ts
//! Keychron mice that speak the Keychron Launcher protocol (VID 0x3434, usage page 0xFFC1). Not tested on a real
//! mouse: `verified: false`. See docs/keychron-protocol.md.
//!
//! - status: output report 0xB3 `[06]` -> input report 0xB4.
//! - settings: output report 0xB5 (20 bytes) -> input report 0xB6. Writes: `40` DPI, `41` polling, `42` sensor,
//!   `43` debounce. A refused write answers `[E4, code, cmd]`.
//!
//! M series 1K mice (no 0xFFC1 collection): feature report 0x51, 20 bytes, usage page 0x8C; same packets.
//!
//! Never sent: buttons, lighting, profile, sleep, angle, separate X/Y DPI, rewritten polling gears, pairing, reset,
//! firmware, 8000 Hz.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x3434;
const PAGE: u16 = 0xFFC1;
const USAGE: u16 = 1;
const R_CMD: u8 = 0xB3;
const R_CMD_IN: u8 = 0xB4;
const R_SET: u8 = 0xB5;
const R_SET_IN: u8 = 0xB6;
const PAGE_1K: u16 = 0x8C;
const R_1K: u8 = 0x51;
const ACK: u8 = 0xE4;
const S_IDENTITY_1K: u8 = 0x06;
const S_STATUS_1K: u8 = 0x07;
const S_VERSION: u8 = 0x02;
const S_CONNECTED: u8 = 0x03;
const C_STATUS: u8 = 0x06;
const W_DPI: u8 = 0x40;
const W_POLL: u8 = 0x41;
const W_SENSOR: u8 = 0x42;
const W_DEBOUNCE: u8 = 0x43;
const KC_STAGES: usize = 5;
const GEARS: usize = 6;
/// Polling codes as the mouse numbers them.
const CODE_HZ: [u16; 6] = [125, 500, 1000, 2000, 4000, 8000];
const RATES: [u16; 5] = [125, 500, 1000, 2000, 4000];
const KEEP: u8 = 0;

pub struct Model {
    pid: u16,
    name: &'static str,
    min: u16,
    max: u16,
    sensor: bool,
    /// Bit n set = lift-off code n exists on this model.
    lod: u8,
}

const fn m(pid: u16, name: &'static str, min: u16, max: u16, sensor: bool, lod: u8) -> Model {
    Model { pid, name, min, max, sensor, lod }
}

static MODELS: [Model; 57] = [
    m(0xD033, "Keychron M3", 100, 26000, true, 0b0110),
    m(0xD035, "Keychron M1", 100, 26000, true, 0b0110),
    m(0xD036, "Keychron M3 Mini", 100, 26000, true, 0b0110),
    m(0xD03B, "Keychron M2", 100, 26000, true, 0b0110),
    m(0xD03D, "Keychron M2 Mini", 100, 26000, true, 0b0110),
    m(0xD03F, "Keychron M6", 100, 26000, true, 0b0110),
    m(0xD043, "Keychron M4", 100, 26000, true, 0b0110),
    m(0xD044, "Keychron M7", 100, 26000, true, 0b0110),
    m(0xD048, "Keychron M5 8K", 50, 30000, true, 0b1110),
    m(0xD049, "Keychron M6 8K", 50, 30000, true, 0b1110),
    m(0xD04A, "Keychron M3 KM", 50, 26000, true, 0b0110),
    m(0xD04C, "Keychron M3 Combo", 50, 12000, false, 0b0000),
    m(0xD04D, "Keychron M2 Mini Combo", 50, 26000, true, 0b0110),
    m(0xD04E, "Keychron M3 Combo", 50, 12000, false, 0b0000),
    m(0xD04F, "Keychron M3 Mini", 50, 12000, false, 0b0000),
    m(0xD050, "Keychron M3 8K", 50, 30000, true, 0b1110),
    m(0xD051, "Keychron M3 Mini 8K", 50, 30000, true, 0b1110),
    m(0xD052, "Keychron M2 8K", 50, 30000, true, 0b1110),
    m(0xD053, "Keychron M4 8K", 50, 30000, true, 0b1110),
    m(0xD054, "Keychron M1 8K", 50, 30000, true, 0b1110),
    m(0xD055, "Keychron M2 Mini 8K", 50, 30000, true, 0b1110),
    m(0xD056, "Keychron M7 8K", 50, 30000, true, 0b1110),
    m(0xD058, "Keychron BM22", 100, 2400, false, 0b0000),
    m(0xD059, "Keychron M1", 100, 26000, true, 0b0110),
    m(0xD060, "Keychron M6", 100, 26000, true, 0b1110),
    m(0xD061, "Keychron BM24", 100, 2400, false, 0b0000),
    m(0xD062, "Keychron BM25", 100, 2400, false, 0b0000),
    m(0xD063, "Keychron BM26", 100, 2400, false, 0b0000),
    m(0xD064, "Keychron M6", 50, 12000, false, 0b0000),
    m(0xD067, "Keychron M6 SE", 50, 12000, false, 0b0000),
    m(0xD068, "Keychron M5", 50, 12000, false, 0b0000),
    m(0xD069, "Keychron M7", 50, 12000, false, 0b0000),
    m(0xD06B, "Keychron LM7", 50, 26000, true, 0b0110),
    m(0xD06C, "Keychron LM7 Ultra", 50, 30000, true, 0b1110),
    m(0xD06D, "Keychron G4", 50, 30000, true, 0b1110),
    m(0xD06E, "Keychron G3", 50, 30000, true, 0b1110),
    m(0xD06F, "Keychron G5", 50, 30000, true, 0b1110),
    m(0xD070, "Keychron BM27", 100, 2400, false, 0b0000),
    m(0xD073, "Keychron M5 SE", 100, 2400, false, 0b0000),
    m(0xD074, "Keychron G3 HE", 50, 30000, true, 0b1110),
    m(0xD075, "Keychron M8", 50, 30000, true, 0b1110),
    m(0xD076, "Keychron M3 V2", 50, 26000, true, 0b0110),
    m(0xD079, "Keychron BM28", 100, 2400, false, 0b0000),
    m(0xD080, "Keychron G4 HE", 50, 30000, true, 0b1110),
    m(0xD082, "Keychron BM28 8K", 50, 6000, false, 0b0000),
    m(0xD083, "Keychron G3 HE", 50, 40000, true, 0b0000),
    m(0xD084, "Keychron T1 HE", 100, 2400, false, 0b0000),
    m(0xD086, "Keychron G6 HE 8K", 50, 40000, true, 0b0000),
    m(0xD087, "Keychron G5 HE", 50, 40000, true, 0b1110),
    m(0xD08A, "Keychron M6 HE 8K", 50, 30000, true, 0b1110),
    m(0xD08C, "Keychron G10 HE", 50, 30000, true, 0b1110),
    m(0xD091, "Keychron M8 HE", 50, 30000, true, 0b1110),
    m(0xD092, "Keychron G9 HE 8K", 50, 30000, true, 0b1110),
    m(0xD09D, "Keychron G6 HE 8K", 50, 40000, true, 0b0000),
    m(0xD0A2, "Keychron G6 HE 8K", 50, 40000, true, 0b0000),
    m(0xD0A3, "Keychron G3 HE", 50, 40000, true, 0b0000),
    m(0xD085, "JamesDonkey RSR7 Ultra+", 50, 30000, true, 0b1110),
];

static USB_IDS: [(u16, u16); 65] = [
    (VID, 0xD033),
    (VID, 0xD035),
    (VID, 0xD036),
    (VID, 0xD03B),
    (VID, 0xD03D),
    (VID, 0xD03F),
    (VID, 0xD043),
    (VID, 0xD044),
    (VID, 0xD048),
    (VID, 0xD049),
    (VID, 0xD04A),
    (VID, 0xD04C),
    (VID, 0xD04D),
    (VID, 0xD04E),
    (VID, 0xD04F),
    (VID, 0xD050),
    (VID, 0xD051),
    (VID, 0xD052),
    (VID, 0xD053),
    (VID, 0xD054),
    (VID, 0xD055),
    (VID, 0xD056),
    (VID, 0xD058),
    (VID, 0xD059),
    (VID, 0xD060),
    (VID, 0xD061),
    (VID, 0xD062),
    (VID, 0xD063),
    (VID, 0xD064),
    (VID, 0xD067),
    (VID, 0xD068),
    (VID, 0xD069),
    (VID, 0xD06B),
    (VID, 0xD06C),
    (VID, 0xD06D),
    (VID, 0xD06E),
    (VID, 0xD06F),
    (VID, 0xD070),
    (VID, 0xD073),
    (VID, 0xD074),
    (VID, 0xD075),
    (VID, 0xD076),
    (VID, 0xD079),
    (VID, 0xD080),
    (VID, 0xD082),
    (VID, 0xD083),
    (VID, 0xD084),
    (VID, 0xD086),
    (VID, 0xD087),
    (VID, 0xD08A),
    (VID, 0xD08C),
    (VID, 0xD091),
    (VID, 0xD092),
    (VID, 0xD09D),
    (VID, 0xD0A2),
    (VID, 0xD0A3),
    (VID, 0xD085),
    (VID, 0xD024),
    (VID, 0xD026),
    (VID, 0xD027),
    (VID, 0xD028),
    (VID, 0xD029),
    (VID, 0xD030),
    (VID, 0xD031),
    (VID, 0xD05A),
];

static LOD: &[(u16, &str)] = &[(3, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
static EXTRAS: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
];

const fn caps_for(dpi_readonly: bool) -> Caps {
    Caps {
    id: "keychron",
    name: "Keychron",
    models: &["Keychron M1–M8, G1–G10, LM7 (Keychron Launcher)"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 40000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: 20,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: KC_STAGES as u8,
    scroll_reverse: true,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { dpi_readonly, stages_editable: true, ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &USB_IDS,
}
}

pub static CAPS: Caps = caps_for(false);
/// Separate X/Y DPI firmware: the DPI table is not the one this driver writes.
pub static CAPS_DPI_RO: Caps = caps_for(true);

fn model_of(pid: u16) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.pid == pid)
}

fn word(b: &[u8], at: usize) -> u16 {
    b[at] as u16 | (b[at + 1] as u16) << 8
}

/// The status reply (without its report id) and what the version reply said.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Status {
    pub bytes: Vec<u8>,
    /// 0 cable, 1 receiver, 2 Bluetooth.
    pub mode: u8,
    pub flags: [u8; 4],
}

impl Status {
    fn level(&self) -> u8 {
        self.bytes[2 + self.mode.min(2) as usize]
    }
    fn stage(&self) -> u8 {
        self.level() & 0x0F
    }
    fn gear(&self) -> usize {
        (self.level() >> 4) as usize
    }
    fn count(&self) -> usize {
        match self.bytes[16] as usize {
            0 => KC_STAGES,
            n => n.min(KC_STAGES),
        }
    }
    fn table(&self) -> &[u8] {
        let n = match self.bytes[49] as usize {
            0 => GEARS,
            n => n.min(GEARS),
        };
        &self.bytes[43..43 + n]
    }
    fn hz(&self) -> Option<u16> {
        self.table().get(self.gear()).and_then(|&c| CODE_HZ.get(c as usize)).copied()
    }
    /// Separate X/Y DPI firmware keeps its table elsewhere: DPI is then read-only.
    fn separate_dpi(&self) -> bool {
        self.flags[2] & 0x01 != 0
    }
    fn separate_polling(&self) -> bool {
        self.flags[2] & 0x02 != 0
    }
    fn lod_level(&self) -> bool {
        self.flags[3] & 0x10 != 0
    }
}

pub fn parse_settings(s: &Status, model: Option<&Model>) -> Settings {
    let b = &s.bytes;
    let count = s.count().min(STAGES);
    let mut dpi = [0u16; STAGES];
    for i in 0..count {
        dpi[i] = word(b, 5 + i * 2);
    }
    let mut extras = BTreeMap::new();
    if let Some(m) = model.filter(|m| m.sensor) {
        let lod = b[15] & 0x03;
        if !s.lod_level() && m.lod & (1 << lod) != 0 {
            extras.insert("lod".to_string(), lod as u16);
        }
        extras.insert("ripple".to_string(), (b[15] & 0x04 != 0) as u16);
        extras.insert("angle_snap".to_string(), (b[15] & 0x08 != 0) as u16);
        extras.insert("motion_sync".to_string(), (b[15] & 0x10 != 0) as u16);
    }
    Settings {
        rate_idx: s.hz().and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: s.stage().min(count as u8 - 1) + 1,
        dpi,
        scroll_reversed: b[15] & 0x40 != 0,
        debounce_ms: b[17],
        extras,
    }
}

/// Rates the mouse's gears already hold.
fn rates(s: &Status) -> Vec<u16> {
    if s.separate_polling() {
        return s.hz().into_iter().filter(|h| *h < 8000).collect();
    }
    let mut out: Vec<u16> = s.table().iter().filter_map(|&c| CODE_HZ.get(c as usize)).copied().filter(|&h| h < 8000).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The writes that turn `s` into `new`: (opcode packet of 20 bytes).
fn plan(s: &Status, cur: &Settings, new: &Settings) -> Result<Vec<[u8; 20]>, String> {
    let mut out = Vec::new();
    let b = &s.bytes;
    let count = cur.dpi_count as usize;
    if new.dpi[..count] != cur.dpi[..count] || new.active_stage != cur.active_stage || new.dpi_count != cur.dpi_count {
        if s.separate_dpi() {
            return Err("DPI mouse ini tidak bisa diubah".into());
        }
        let mut p = [0u8; 20];
        p[0] = W_DPI;
        p[1..4].fill(new.active_stage - 1);
        p[4..14].copy_from_slice(&b[5..15]);
        for i in 0..(new.dpi_count as usize).min(KC_STAGES) {
            p[4 + i * 2..6 + i * 2].copy_from_slice(&new.dpi[i].to_le_bytes());
        }
        p[14] = new.dpi_count;
        out.push(p);
    }
    if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
        let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        let table = s.table();
        let gear = table.iter().position(|&c| CODE_HZ.get(c as usize) == Some(&hz)).filter(|_| !s.separate_polling());
        let gear = gear.ok_or("polling rate tidak ada di mouse ini")? as u8;
        let mut p = [0u8; 20];
        (p[0], p[1], p[2], p[9]) = (W_POLL, gear, gear, table.len() as u8);
        p[3..3 + table.len()].copy_from_slice(table);
        out.push(p);
    }
    let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(*v)).copied();
    let sensor = ["lod", "motion_sync", "angle_snap", "ripple"].iter().any(|k| changed(k).is_some());
    if sensor || new.scroll_reversed != cur.scroll_reversed {
        // one packet carries every sensor option, so the current ones go back unchanged
        let on = |k: &str, bit: u8| changed(k).map_or(b[15] & bit != 0, |v| v != 0);
        let flag = |v: bool| if v { 1 } else { 2 };
        let mut p = [0u8; 20];
        p[0] = W_SENSOR;
        let level = s.lod_level();
        p[1] = if level { 0 } else { changed("lod").map_or(b[15] & 0x03, |v| v as u8) };
        p[2] = flag(on("ripple", 0x04));
        p[3] = flag(on("angle_snap", 0x08));
        p[4] = flag(on("motion_sync", 0x10));
        p[6] = if new.scroll_reversed { 2 } else { 1 };
        p[8] = if b[52] & 1 != 0 { 2 } else { 1 };
        p[11] = if level { b[61] & 0x0F } else { 0 };
        out.push(p);
    }
    if new.debounce_ms != cur.debounce_ms {
        let mut p = [0u8; 20];
        (p[0], p[1]) = (W_DEBOUNCE, new.debounce_ms);
        out.push(p);
    }
    Ok(out)
}

/// The only packets this driver sends.
pub fn allowed(id: u8, p: &[u8]) -> bool {
    match (id, p.first()) {
        (R_CMD, Some(&C_STATUS)) => p[1..].iter().all(|&b| b == 0),
        (R_SET, Some(&(S_VERSION | S_CONNECTED | S_IDENTITY_1K | S_STATUS_1K))) => p.len() == 20,
        (R_SET, Some(&W_DPI)) => {
            p.len() == 20
                && p[1] < KC_STAGES as u8
                && p[1] == p[2]
                && p[1] == p[3]
                && (1..=KC_STAGES as u8).contains(&p[14])
                && p[15..].iter().all(|&b| b == 0)
        }
        (R_SET, Some(&W_POLL)) => p.len() == 20 && p[1] == p[2] && p[1] < GEARS as u8 && p[10..].iter().all(|&b| b == 0),
        (R_SET, Some(&W_SENSOR)) => p.len() == 20 && p[1] <= 3 && p[2..=4].iter().all(|&b| b == 1 || b == 2) && p[12..].iter().all(|&b| b == 0),
        (R_SET, Some(&W_DEBOUNCE)) => p.len() == 20 && p[1] <= 20 && p[2..].iter().all(|&b| b == 0),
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
pub struct Keychron {
    dev: Option<hid::Device>,
    pid: u16,
    model: Option<&'static Model>,
    dpi_ro: bool,
    one_k: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Keychron {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect()
    }

    /// Send one packet and return the reply that answers it, without its report id.
    fn exchange(&mut self, id: u8, packet: &[u8]) -> Result<Vec<u8>, String> {
        if !allowed(id, packet) {
            return Err("perintah Keychron tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.exchange(id, packet);
        }
        let one_k = self.one_k;
        let receiver = model_of(self.pid).is_none();
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        if one_k {
            // the reply to a feature report is fetched with a feature read; a receiver needs time
            dev.set_feature(R_1K, packet)?;
            if matches!(packet[0], W_DPI..=W_DEBOUNCE) {
                std::thread::sleep(Duration::from_millis(100));
                return Ok(vec![packet[0], 0, 0, 0]);
            }
            std::thread::sleep(Duration::from_millis(if receiver { 200 } else { 10 }));
            for _ in 0..5 {
                let r = dev.get_feature(R_1K)?;
                if r.len() > 17 && r[1] == packet[0] {
                    return Ok(r[1..].to_vec());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            return Err(format!("perintah 0x{:02X} tidak dijawab", packet[0]));
        }
        let reply_id = if id == R_CMD { R_CMD_IN } else { R_SET_IN };
        dev.write_report(id, packet)?;
        let end = Instant::now() + Duration::from_millis(1200);
        let mut buf = [0u8; 128];
        while Instant::now() < end {
            let n = dev.read_timeout(&mut buf, 100)?;
            if n < 4 || buf[0] != reply_id {
                continue;
            }
            let r = &buf[1..n];
            if r[0] == packet[0] || (id == R_SET && r[0] == ACK && r[2] == packet[0]) {
                return Ok(r.to_vec());
            }
        }
        Err(format!("perintah 0x{:02X} tidak dijawab", packet[0]))
    }

    fn command(&mut self, cmd: u8) -> Result<Vec<u8>, String> {
        let mut p = [0u8; 63];
        p[0] = cmd;
        self.exchange(R_CMD, &p)
    }

    fn settings_query(&mut self, cmd: u8, arg: u8) -> Result<Vec<u8>, String> {
        let mut p = [0u8; 20];
        (p[0], p[1]) = (cmd, arg);
        self.exchange(R_SET, &p)
    }

    fn read_status(&mut self) -> Result<Status, String> {
        if self.one_k {
            return self.read_status_1k();
        }
        let receiver = model_of(self.pid).is_none();
        let version = self.settings_query(S_VERSION, receiver as u8).ok().filter(|v| v.len() >= 16);
        let bytes = self.command(C_STATUS)?;
        if bytes.len() < 62 || bytes[0] != C_STATUS {
            return Err("laporan status tidak valid".into());
        }
        let mut s = Status { mode: receiver as u8, flags: [bytes[26], bytes[53], bytes[60], 0], bytes };
        if let Some(v) = version {
            s.mode = v[9] & 0x07;
            if word(&v, 1) >= 6 {
                s.flags = [v[11], v[12], v[13], v[15]];
            }
        }
        Ok(s)
    }

    /// The 1K status in the launcher's layout: the same offsets, with its three fixed polling gears.
    fn read_status_1k(&mut self) -> Result<Status, String> {
        let id = self.settings_query(S_IDENTITY_1K, 0)?;
        let st = self.settings_query(S_STATUS_1K, 0)?;
        if st.len() < 18 || st[0] != S_STATUS_1K || id.len() < 12 {
            return Err("laporan status tidak valid".into());
        }
        let mut bytes = vec![0u8; 63];
        bytes[..18].copy_from_slice(&st[..18]);
        bytes[43..46].copy_from_slice(&[0, 1, 2]);
        bytes[49] = 3;
        bytes[19] = (id[10].min(100)) | if id[11] & 3 == 1 { 0x80 } else { 0 };
        Ok(Status { bytes, mode: id[9] & 0x07, flags: [0; 4] })
    }

    /// The mouse behind a receiver, when the receiver names it.
    fn connected_model(&mut self) -> Option<&'static Model> {
        let r = self.settings_query(S_CONNECTED, 0).ok()?;
        (0..(r.get(1).copied().unwrap_or(0) as usize))
            .map(|i| 2 + i * 5)
            .take_while(|&at| at + 4 < r.len())
            .find(|&at| r[at + 4] == 1)
            .and_then(|at| model_of(word(&r, at + 2)))
    }

    /// Which mouse this is and what it holds. A receiver must name a listed mouse before anything else is asked;
    /// an empty status is refused.
    fn identify(&mut self) -> Option<Status> {
        self.model = match model_of(self.pid) {
            Some(m) => Some(m),
            None => Some(self.connected_model()?),
        };
        let s = self.read_status().ok()?;
        s.bytes[1..43].iter().any(|&b| b != 0).then_some(s)
    }

    /// The 1K packets leave the max-speed and gear-count bytes empty.
    fn writes(&self, mut packets: Vec<[u8; 20]>) -> Vec<[u8; 20]> {
        for p in packets.iter_mut().filter(|_| self.one_k) {
            match p[0] {
                W_SENSOR => p[8] = 0,
                W_POLL => p[9] = 0,
                _ => {}
            }
        }
        packets
    }

    fn publish(&self, cx: &Ctx, s: &Status, ev: Event) {
        let set = parse_settings(s, self.model);
        let limits = Limits { rates_hz: Some(rates(s)), ..Default::default() };
        let battery = Battery { percent: Some(s.bytes[19] & 0x7F).filter(|&p| p <= 100), charging: s.bytes[19] & 0x80 != 0, ..Battery::now() };
        cx.update_event(
            |st| {
                st.settings = Some(set);
                st.limits = Some(limits);
                st.battery = Some(battery);
                st.responding = true;
                st.error = None;
            },
            ev,
        );
    }
}

impl Driver for Keychron {
    fn caps(&self) -> &'static Caps {
        if self.dpi_ro || (self.is_open() && self.model.is_none()) {
            return &CAPS_DPI_RO;
        }
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &pid in &present {
            let launcher = hid::find_collection(VID, pid, None, PAGE, Some(USAGE));
            self.one_k = launcher.is_none();
            let Some(path) = launcher.or_else(|| hid::find_collection(VID, pid, None, PAGE_1K, Some(USAGE))) else { continue };
            let Ok(dev) = hid::Device::open(&path) else { continue };
            (self.dev, self.pid) = (Some(dev), pid);
            let Some(status) = self.identify() else {
                self.release();
                continue;
            };
            self.present = present;
            self.dpi_ro = status.separate_dpi();
            let (model, mode) = (self.model, status.mode);
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = mode == 0;
                s.mode = Some(match mode {
                    0 => "Kabel USB".into(),
                    2 => "Bluetooth".into(),
                    _ => "2.4 GHz".into(),
                });
                s.error = None;
                s.unknown_model = model.is_none();
                s.firmware = Some(Firmware {
                    name: model.map_or("Keychron", |m| m.name).into(),
                    receiver: String::new(),
                    mouse: String::new(),
                    model: model.map_or("", |m| m.name).into(),
                    max_dpi: model.map_or(26000, |m| m.max),
                });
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
        self.model = None;
        self.dpi_ro = false;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn model_known(&self) -> bool {
        self.model.is_some()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_status() {
            Ok(s) => self.publish(cx, &s, Event::Changed),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let s = self.read_status().ok()?;
        Some(Battery { percent: Some(s.bytes[19] & 0x7F).filter(|&p| p <= 100), charging: s.bytes[19] & 0x80 != 0, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let s = self.read_status().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &s, Event::Reread);
        Ok(Some(parse_settings(&s, self.model)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let old = self.read_status().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse_settings(&old, self.model);
        if self.model.is_none() && (new.dpi != cur.dpi || new.dpi_count != cur.dpi_count) {
            return Err("DPI model yang belum dikenal hanya bisa dibaca".into());
        }
        let max = self.model.map_or(26000, |m| m.max);
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(&CAPS, max, &fix(new.clone()), &fix(cur.clone()))?;
        let min = self.model.map_or(100, |m| m.min);
        if new.dpi[..new.dpi_count as usize].iter().any(|&d| d < min) && new.dpi != cur.dpi {
            return Err(format!("DPI minimal {min}"));
        }
        let packets = self.writes(plan(&old, &cur, &new)?);
        let mut failed = None;
        for p in &packets {
            match self.exchange(R_SET, p) {
                Ok(r) if r[0] == ACK && r[1] != 0 => failed = Some(format!("mouse menolak setting (kode {})", r[1])),
                Ok(_) => {}
                Err(e) => failed = Some(e),
            }
            if failed.is_some() {
                break;
            }
        }
        let got = self.read_status();
        // every changed value must read back
        let ok = failed.is_none()
            && got.as_ref().is_ok_and(|g| {
                let now = parse_settings(g, self.model);
                let mut want = new.clone();
                if want.rate_idx == KEEP {
                    want.rate_idx = now.rate_idx;
                }
                packets.is_empty() || now == want
            });
        if ok {
            self.publish(cx, got.as_ref().unwrap(), Event::Changed);
            return Ok(());
        }
        // write the old values back, from the status read before writing
        let mut want = new.clone();
        want.extras = cur.extras.clone();
        want.extras.extend(new.extras.clone());
        if let Ok(back) = plan(&old, &want, &cur) {
            for p in &self.writes(back) {
                let _ = self.exchange(R_SET, p);
            }
        }
        let after = self.read_status();
        if let Ok(s) = &after {
            self.publish(cx, s, Event::Changed);
        }
        Err(not_saved(failed, after.is_ok_and(|s| parse_settings(&s, self.model) == cur)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        status: Vec<u8>,
        stuck: bool,
        /// Every status read fails once something was written.
        blind: bool,
        writes: Vec<u8>,
    }

    impl Sim {
        pub fn exchange(&mut self, id: u8, p: &[u8]) -> Result<Vec<u8>, String> {
            if id == R_CMD {
                if self.blind && !self.writes.is_empty() {
                    return Err("tidak dijawab".into());
                }
                return Ok(self.status.clone());
            }
            if p[0] == S_VERSION {
                return Err("tidak dijawab".into());
            }
            self.writes.push(p[0]);
            if !self.stuck {
                let s = &mut self.status;
                match p[0] {
                    W_DPI => {
                        s[2] = (s[2] & 0xF0) | p[1];
                        s[5..15].copy_from_slice(&p[4..14]);
                        s[16] = p[14];
                    }
                    W_POLL => s[2] = (s[2] & 0x0F) | (p[1] << 4),
                    W_SENSOR => {
                        let bit = |v: u8, b: u8| if v == 1 { b } else { 0 };
                        s[15] = p[1] | bit(p[2], 4) | bit(p[3], 8) | bit(p[4], 16) | if p[6] == 2 { 64 } else { 0 };
                    }
                    W_DEBOUNCE => s[17] = p[1],
                    _ => {}
                }
            }
            Ok(vec![p[0], 0, 0, 0])
        }
    }

    fn driver() -> Keychron {
        let mut s = vec![0u8; 63];
        s[0] = C_STATUS;
        s[2] = 0x21;
        for (i, d) in [400u16, 800, 1600, 3200, 6400].iter().enumerate() {
            s[5 + i * 2..7 + i * 2].copy_from_slice(&d.to_le_bytes());
        }
        (s[15], s[16], s[17], s[19]) = (0x01, 4, 4, 80);
        s[43..48].copy_from_slice(&[0, 1, 2, 3, 4]);
        s[49] = 5;
        Keychron { pid: 0xD048, model: model_of(0xD048), sim: Some(Sim { status: s, stuck: false, blind: false, writes: Vec::new() }), ..Default::default() }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        let mut p = [0u8; 20];
        for op in [0x0A, 0x0E, 0x24, 0x48, 0x4A, 0x52, 0x05] {
            p[0] = op;
            assert!(!allowed(R_SET, &p));
            assert!(!allowed(R_CMD, &p));
        }
    }

    #[test]
    fn reads_applies_and_rolls_back() {
        let cx = ctx();
        let mut d = driver();
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.debounce_ms, s.extras["lod"]), (4, 2, 3, 4, 1));
        s.dpi[0] = 1000;
        s.active_stage = 3;
        s.rate_idx = 5;
        s.debounce_ms = 8;
        s.extras.insert("motion_sync".into(), 1);
        d.apply_settings(&cx, s.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!(sim.writes, [W_DPI, W_POLL, W_SENSOR, W_DEBOUNCE]);
        assert_eq!((word(&sim.status, 5), sim.status[2], sim.status[13]), (1000, 0x42, 0x00));
        d.sim.as_mut().unwrap().stuck = true;
        s.debounce_ms = 2;
        assert!(d.apply_settings(&cx, s).is_err());
    }

    #[test]
    fn a_receiver_that_names_no_mouse_is_left_alone() {
        let mut d = driver();
        (d.pid, d.model) = (0xD030, None);
        assert!(model_of(d.pid).is_none() && d.identify().is_none());
        // only the question who is connected was sent
        assert_eq!(d.sim.as_ref().unwrap().writes, [S_CONNECTED]);
        let mut d = driver();
        d.sim.as_mut().unwrap().status[1..].fill(0);
        assert!(d.identify().is_none());
        assert!(driver().identify().is_some());
    }

    #[test]
    fn dpi_without_a_named_model_is_refused() {
        let cx = ctx();
        let mut d = driver();
        d.model = None;
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 1000;
        assert!(d.apply_settings(&cx, s).is_err());
        assert!(d.sim.as_ref().unwrap().writes.is_empty());
        assert!(d.caps().onboard.dpi_readonly);
    }

    #[test]
    fn a_failed_read_back_still_rolls_back_and_says_so() {
        let cx = ctx();
        let mut d = driver();
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 1000;
        d.sim.as_mut().unwrap().stuck = true;
        assert!(d.apply_settings(&cx, s.clone()).unwrap_err().contains("sudah dikembalikan"));
        let sim = d.sim.as_mut().unwrap();
        (sim.stuck, sim.blind) = (false, true);
        sim.writes.clear();
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
        assert_eq!(word(&d.sim.as_ref().unwrap().status, 5), 400);
    }
}
