// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/rawm/index.ts, src/drivers/rawm/hid.ts
//! RAWM (Blade 1, ML01, MH01, SL01, SH01, ES21, ER21 ... and their receivers), VID 0x1915, configured by the RAWM HUB
//! web app. Protocol from OpenMouse's port of it (docs/rawm-protocol.md); the ES21 Pro wired and the 0x232B receiver
//! were tested on hardware by OpenMouse, nothing here was tested on a real RAWM, so `verified: false`.
//!
//! - transport: vendor collection usage page 0xFF00 / usage 1, unnumbered 64-byte input and output reports.
//!   Event frame: `0x80 | len, payload..` (<= 63 bytes); through a receiver `0xC0 | channel(0), 0x80 | len, payload..`.
//! - identify (read-only): the status query (`01 0D 03 00 00 <unix time u64>`). The answer is a JSON identity record
//!   after the sync `FF FF FF FF` and a CMD_RESULT header; it must carry `cpi` and `cpi_l`, else the device is left alone.
//! - write: the complete `CONFIG_TYPE_MOUSE_PARAM` record (`03 00 15 ...`) rebuilt from the identity with the changed
//!   fields only, wrapped with a CRC when the device reports `crc`. Every write is read back and rolled back.
//!
//! Sent: the query, the mouse-param record. Never: the sleep command (not offered), firmware, pairing, factory reset,
//! 8000 Hz (a mouse already at 8000 Hz keeps it; the list stops at 4000), separate X/Y DPI (refused).
//! Family: VID 0x1915 is Nordic's and shared with Darmoshark (`darmoshark.rs`, page 0xFF0A): this driver claims only
//! (0x1915, 0xFF00) and only a device that answers the query with a RAWM identity.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x1915;
const PAGE: u16 = 0xFF00;
const USAGE: u16 = 0x01;
const KEEP: u8 = 0;
const SETTLE: Duration = Duration::from_millis(100);
const CHUNK_GAP: Duration = Duration::from_millis(25);
const QUERY_TIMEOUT: Duration = Duration::from_millis(1500);

/// (product id, model, receiver)
const DEVICES: &[(u16, &str, bool)] = &[
    (0x2328, "Blade 1", false),
    (0x2329, "ML01", false),
    (0x232A, "RAWM receiver", true),
    (0x232B, "RAWM 8K receiver", true),
    (0x232C, "MH01", false),
    (0x232D, "SL01", false),
    (0x232E, "SH01", false),
    (0x232F, "SH01", false),
    (0x2330, "SH01 Pro", false),
    (0x2331, "MH01 Pro", false),
    (0x2332, "SH01 Pro", false),
    (0x2333, "ES21", false),
    (0x2334, "ES21 Pro", false),
    (0x2335, "RAWM 8K receiver", true),
    (0x2336, "DH8 receiver", true),
    (0x2337, "ES21M", false),
    (0x2338, "ER21 Pro", false),
    (0x2339, "ER21M", false),
];

const USB_IDS: [(u16, u16); 18] = [
    (VID, 0x2328), (VID, 0x2329), (VID, 0x232A), (VID, 0x232B), (VID, 0x232C), (VID, 0x232D), (VID, 0x232E), (VID, 0x232F),
    (VID, 0x2330), (VID, 0x2331), (VID, 0x2332), (VID, 0x2333), (VID, 0x2334), (VID, 0x2335), (VID, 0x2336), (VID, 0x2337),
    (VID, 0x2338), (VID, 0x2339),
];
const FAMILY: [(u16, u16); 1] = [(VID, PAGE)];

/// Rates offered; 8000 Hz is never written.
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];

const LOD: &[(u16, &str)] = &[(1, "Rendah"), (2, "Tinggi")];
static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "angle_tune", label: "Angle tuning", options: &[] },
];
static EXTRAS_BASIC: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const fn caps(name: &'static str, models: &'static [&'static str], extras: &'static [Extra], dpi_max: u16) -> Caps {
    Caps {
        id: "rawm",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 20,
        debounce_opts: &[],
        dpi_ranges: &[],
        // the current DPI only: the stage list is read but never rewritten (OpenMouse only sets the current value)
        max_stages: 1,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        // a model in no list has an unknown sensor: its DPI is shown, never written
        onboard: Onboard { dpi_readonly: models.is_empty(), ..super::NO_ONBOARD },
        official_app: Some("RAWM HUB"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps(
    "RAWM",
    &["RAWM Blade 1", "RAWM ML01", "RAWM MH01 / MH01 Pro", "RAWM SL01", "RAWM SH01 / SH01 Pro", "RAWM ES21 / ES21 Pro / ES21M", "RAWM ER21 Pro / ER21M"],
    &EXTRAS,
    42000,
);
/// A RAWM-protocol mouse whose USB id is in no list: DPI, polling, LOD and debounce within the safe limits only.
pub static CAPS_BASIC: Caps = caps("RAWM (model belum dikenal)", &[], &EXTRAS_BASIC, 8000);

fn definition(pid: u16) -> Option<(&'static str, bool)> {
    DEVICES.iter().find(|d| d.0 == pid).map(|d| (d.1, d.2))
}

// ---------- codec ----------

/// The identity record of the status query (RAWM HUB's JSON, short keys).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Identity {
    pub revision: Option<String>,
    pub battery: Option<u32>,
    pub charging: Option<bool>,
    pub dpi: Option<u32>,
    pub polling: Option<u32>,
    pub dpi_levels: Option<Vec<u32>>,
    pub power_mode: Option<u32>,
    pub device_name: Option<String>,
    pub lod: Option<u32>,
    pub key_delay: Option<Vec<u32>>,
    pub motion_sync: Option<bool>,
    pub angle_tuning: Option<i32>,
    pub angle_snapping: Option<bool>,
    pub ripple: Option<bool>,
    pub wired: Option<bool>,
    pub sensor: Option<String>,
    pub glass_enabled: Option<u32>,
    pub light: Option<u32>,
    pub colors: Option<Vec<u32>>,
    pub onboard: Option<u32>,
    pub tx_power: Option<u32>,
    pub battery_levels: Option<Vec<u32>>,
    pub auto_tx: Option<u32>,
    pub onboard_status: Option<Vec<u32>>,
    pub crc: bool,
}

fn num(v: &serde_json::Value, k: &str) -> Option<u32> {
    v.get(k)?.as_u64().map(|n| n as u32)
}
fn flag(v: &serde_json::Value, k: &str) -> Option<bool> {
    num(v, k).map(|n| n != 0)
}
fn text(v: &serde_json::Value, k: &str) -> Option<String> {
    v.get(k)?.as_str().map(str::to_string)
}
fn list(v: &serde_json::Value, k: &str) -> Option<Vec<u32>> {
    Some(v.get(k)?.as_array()?.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect())
}
fn signed(b: u32) -> i32 {
    let b = (b & 0xFF) as i32;
    if b >= 0x80 { b - 0x100 } else { b }
}

/// `parseRawmIdentity`. None when the text is no JSON object.
pub fn parse_identity(json: &str) -> Option<Identity> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v.as_object()?;
    let glass = v.get("gm");
    Some(Identity {
        revision: text(&v, "revision").or_else(|| text(&v, "r")),
        battery: num(&v, "battery"),
        charging: flag(&v, "chr"),
        dpi: num(&v, "cpi"),
        polling: num(&v, "polling"),
        dpi_levels: list(&v, "cpi_l"),
        power_mode: num(&v, "pm"),
        device_name: text(&v, "dn"),
        lod: num(&v, "lod"),
        key_delay: list(&v, "kd"),
        motion_sync: flag(&v, "ms"),
        angle_tuning: num(&v, "at").map(signed),
        angle_snapping: flag(&v, "as"),
        ripple: flag(&v, "rctrl"),
        wired: flag(&v, "wired"),
        sensor: text(&v, "sst"),
        glass_enabled: match glass {
            Some(g) if g.is_array() => g.get(1).and_then(|x| x.as_u64()).map(|n| n as u32),
            Some(_) => Some(1),
            None => None,
        },
        light: num(&v, "light"),
        colors: list(&v, "cpi_l_c"),
        onboard: num(&v, "ob"),
        tx_power: num(&v, "top"),
        battery_levels: list(&v, "bl"),
        auto_tx: num(&v, "atp"),
        onboard_status: list(&v, "ocs"),
        crc: flag(&v, "crc").unwrap_or(false),
    })
}

/// `rawmCrc16`.
pub fn crc16(bytes: &[u8]) -> u16 {
    let mut crc: u32 = 0xFFFF;
    for &b in bytes {
        crc = ((crc >> 8) | (crc << 8)) & 0xFFFF;
        crc ^= b as u32;
        crc ^= (crc & 0xFF) >> 4;
        crc ^= (crc << 12) & 0xFFFF;
        crc ^= ((crc & 0xFF) << 5) & 0xFFFF;
    }
    (crc & 0xFFFF) as u16
}

fn finish(mut base: Vec<u8>, crc: bool) -> Vec<u8> {
    let len = base.len();
    base[0] = (((len >> 4) & 0xF0) as u8) | (base[0] & 0x0F);
    base[1] = (len & 0xFF) as u8;
    if !crc {
        return base;
    }
    let c = crc16(&base);
    let total = len + 5;
    let mut w = vec![(((total >> 4) & 0xF0) as u8) | 0x03, (total & 0xFF) as u8, 0x24, c as u8, (c >> 8) as u8];
    w.extend_from_slice(&base);
    w
}

/// The `CONFIG_TYPE_MOUSE_PARAM` record RAWM HUB sends (`buildRawmMouseParams`); refuses when the identity lacks a field.
pub fn build_params(id: &Identity) -> Result<Vec<u8>, String> {
    let need = |o: Option<u32>, n: &str| o.ok_or_else(|| format!("RAWM tidak melaporkan {n}; tulis sebagian ditolak"));
    let dpi = need(id.dpi, "DPI")?;
    let polling = need(id.polling, "polling rate")?;
    let light = need(id.light, "lampu")?;
    let levels = id.dpi_levels.clone().ok_or("RAWM tidak melaporkan stage DPI; tulis sebagian ditolak")?;
    let colors = id.colors.clone().ok_or("RAWM tidak melaporkan warna stage; tulis sebagian ditolak")?;
    let delay = id.key_delay.clone().ok_or("RAWM tidak melaporkan debounce tombol; tulis sebagian ditolak")?;
    // the rest of the record is written back as the mouse reported it, never with invented defaults
    let bl = id.battery_levels.clone().ok_or("RAWM tidak melaporkan level baterai; tulis sebagian ditolak")?;
    let ocs = id.onboard_status.clone().ok_or("RAWM tidak melaporkan status onboard; tulis sebagian ditolak")?;
    let onboard = need(id.onboard, "mode onboard")?;
    let power_mode = need(id.power_mode, "mode daya")?;
    let tx_power = need(id.tx_power, "daya TX")?;
    let auto_tx = need(id.auto_tx, "auto TX")?;
    let glass = need(id.glass_enabled, "mode glass")?;
    let lod = need(id.lod, "lift-off distance")?;
    let ms = id.motion_sync.ok_or("RAWM tidak melaporkan Motion Sync; tulis sebagian ditolak")?;
    let at = id.angle_tuning.ok_or("RAWM tidak melaporkan angle tuning; tulis sebagian ditolak")?;
    let snap = id.angle_snapping.ok_or("RAWM tidak melaporkan angle snapping; tulis sebagian ditolak")?;
    let rip = id.ripple.ok_or("RAWM tidak melaporkan ripple control; tulis sebagian ditolak")?;

    let mut b: Vec<u8> = vec![0x03, 0, 0x15];
    let wide_dpi = dpi & 0xFFFF_0000 != 0;
    if wide_dpi {
        b.extend([0, 0]);
    } else {
        b.extend([dpi as u8, (dpi >> 8) as u8]);
    }
    b.extend([polling as u8, (polling >> 8) as u8, light as u8]);
    let wide_levels = levels.iter().any(|v| v & 0xFFFF_0000 != 0);
    if wide_levels {
        b.push(0);
    } else {
        b.push(levels.len() as u8);
        for v in &levels {
            b.extend([*v as u8, (*v >> 8) as u8]);
        }
    }
    b.extend([onboard as u8, power_mode as u8]);
    if wide_dpi {
        b.extend(dpi.to_le_bytes());
    } else {
        b.extend([0, 0, 0, 0]);
    }
    if wide_levels {
        b.push(levels.len() as u8);
        for v in &levels {
            b.extend(v.to_le_bytes());
        }
    } else {
        b.push(0);
    }
    b.push(lod as u8);
    b.push(delay.len() as u8);
    b.extend(delay.iter().map(|d| *d as u8));
    b.extend([ms as u8, at as u8, snap as u8, rip as u8]);
    b.push(colors.len() as u8);
    b.extend(colors.iter().map(|c| (*c & 7) as u8));
    b.push(tx_power as u8);
    b.push(bl.len() as u8);
    for v in &bl {
        b.extend([*v as u8, (*v >> 8) as u8]);
    }
    b.push(auto_tx as u8);
    b.push(ocs.len() as u8);
    b.extend(ocs.iter().map(|v| *v as u8));
    b.push(glass as u8);
    Ok(finish(b, id.crc))
}

/// The 13-byte status query (`buildRawmQuery`).
pub fn build_query(unix: u64) -> Vec<u8> {
    let mut p = vec![0u8; 13];
    p[0] = 1;
    p[1] = 13;
    p[2] = 3;
    p[5..13].copy_from_slice(&unix.to_le_bytes());
    p
}

/// One 64-byte frame around `payload` (`frameRawmEvent`); `channel` Some = through a receiver.
pub fn frame_event(payload: &[u8], channel: Option<u8>) -> Result<[u8; 64], String> {
    let max = if channel.is_some() { 62 } else { 63 };
    if payload.len() > max {
        return Err("payload RAWM melebihi satu report".into());
    }
    let mut f = [0u8; 64];
    match channel {
        None => {
            f[0] = 0x80 | payload.len() as u8;
            f[1..1 + payload.len()].copy_from_slice(payload);
        }
        Some(c) => {
            f[0] = 0xC0 | (c & 0x3F);
            f[1] = 0x80 | payload.len() as u8;
            f[2..2 + payload.len()].copy_from_slice(payload);
        }
    }
    Ok(f)
}

pub fn frame_events(payload: &[u8], channel: Option<u8>) -> Result<Vec<[u8; 64]>, String> {
    let max = if channel.is_some() { 62 } else { 63 };
    payload.chunks(max).map(|c| frame_event(c, channel)).collect()
}

/// `rawmEventPayload`: the payload of an input report, None when it is not an event (or another channel).
pub fn event_payload(r: &[u8], channel: Option<u8>) -> Option<Vec<u8>> {
    if r.len() < 2 {
        return None;
    }
    let mut off = 0;
    if r[0] & 0xC0 == 0xC0 {
        if channel.is_some_and(|c| r[0] & 0x3F != c) {
            return None;
        }
        off = 1;
    }
    if r[off] & 0xC0 != 0x80 {
        return None;
    }
    let len = (r[off] & 0x3F) as usize;
    r.get(off + 1..off + 1 + len).map(<[u8]>::to_vec)
}

/// `parseRawmQueryResult`: the identity in a stream of event payloads, after `FF FF FF FF` and a CMD_RESULT (2) header.
pub fn parse_query_result(s: &[u8]) -> Option<Identity> {
    let mut i = 0;
    while i + 4 <= s.len() {
        if s[i..i + 4] != [0xFF; 4] {
            i += 1;
            continue;
        }
        let start = i + 4;
        i += 1;
        if s.len() < start + 2 || s[start] & 0x0F != 0x02 {
            continue;
        }
        let len = (((s[start] & 0xF0) as usize) << 4) | s[start + 1] as usize;
        if len < 2 || s.len() < start + len {
            continue;
        }
        let mut body = &s[start + 2..start + len];
        if body.last() == Some(&0) {
            body = &body[..body.len() - 1];
        }
        if let Some(id) = std::str::from_utf8(body).ok().and_then(parse_identity) {
            return Some(id);
        }
    }
    None
}

/// What this driver may send: the status query, or a mouse-param record (plain or CRC-wrapped, with a correct length
/// and CRC). Checked on the whole payload before it is cut into frames.
pub fn allowed(p: &[u8]) -> bool {
    if p.len() == 13 {
        return p[..3] == [1, 13, 3] && p[3] == 0 && p[4] == 0;
    }
    let plain = |q: &[u8]| q.len() > 3 && q[0] & 0x0F == 3 && q[2] == 0x15 && ((((q[0] & 0xF0) as usize) << 4) | q[1] as usize) == q.len();
    if plain(p) {
        return true;
    }
    p.len() > 8
        && p[0] & 0x0F == 3
        && p[2] == 0x24
        && ((((p[0] & 0xF0) as usize) << 4) | p[1] as usize) == p.len()
        && plain(&p[5..])
        && crc16(&p[5..]) == (p[3] as u16 | (p[4] as u16) << 8)
}

fn polling_idx(hz: u32) -> u8 {
    RATES.iter().position(|&r| r as u32 == hz).map_or(KEEP, |i| i as u8 + 1)
}

/// Settings of an identity.
pub fn parse_settings(id: &Identity, basic: bool) -> Settings {
    let mut dpi = [0u16; STAGES];
    let cur = id.dpi.map(|d| d & 0xFFFF).filter(|&d| d > 0).or_else(|| id.dpi_levels.as_ref()?.iter().copied().find(|&v| v > 0).map(|v| v & 0xFFFF));
    dpi[0] = cur.unwrap_or(0) as u16;
    let mut extras = BTreeMap::new();
    if let Some(l) = id.lod {
        extras.insert("lod".to_string(), if l <= 1 { 1 } else { 2 });
    }
    if !basic {
        for (k, v) in [("motion_sync", id.motion_sync), ("angle_snap", id.angle_snapping), ("ripple", id.ripple)] {
            if let Some(v) = v {
                extras.insert(k.to_string(), v as u16);
            }
        }
        if let Some(a) = id.angle_tuning {
            extras.insert("angle_tune".to_string(), a as i16 as u16);
        }
    }
    Settings {
        rate_idx: id.polling.map_or(KEEP, polling_idx),
        dpi_count: 1,
        active_stage: 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: id.key_delay.as_ref().and_then(|d| d.first()).map_or(0, |&d| d.min(255) as u8),
        extras,
    }
}

/// `cur` with `new` applied: only fields that differ from what `cur` shows are touched.
pub fn patch(cur: &Identity, new: &Settings, basic: bool) -> Result<Identity, String> {
    let shown = parse_settings(cur, basic);
    let mut id = cur.clone();
    let want = new.dpi[0];
    // an unknown model: DPI is kept as the mouse has it
    if want != shown.dpi[0] && !basic {
        if cur.dpi.is_some_and(|d| d > 0xFFFF) {
            return Err("mouse memakai DPI X/Y terpisah; tidak diubah dari sini".into());
        }
        if want < 50 || want % 50 != 0 || want > if basic { 8000 } else { 42000 } {
            return Err("DPI di luar batas mouse ini".into());
        }
        id.dpi = Some(want as u32);
    }
    if new.rate_idx != KEEP && new.rate_idx != shown.rate_idx {
        let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        id.polling = Some(hz as u32);
    }
    if new.debounce_ms != shown.debounce_ms {
        if new.debounce_ms > 20 {
            return Err("debounce maksimal 20 ms".into());
        }
        let n = cur.key_delay.as_ref().map_or(0, Vec::len);
        id.key_delay = Some(vec![new.debounce_ms as u32; n]);
    }
    for (k, v) in &new.extras {
        if shown.extras.get(k) == Some(v) {
            continue;
        }
        match (k.as_str(), basic) {
            ("lod", _) => id.lod = Some(*v as u32),
            ("motion_sync", false) => id.motion_sync = Some(*v != 0),
            ("angle_snap", false) => id.angle_snapping = Some(*v != 0),
            ("ripple", false) => id.ripple = Some(*v != 0),
            ("angle_tune", false) => id.angle_tuning = Some(*v as i16 as i32),
            _ => return Err(format!("setting {k} tidak dikenal")),
        }
    }
    Ok(id)
}

// ---------- driver ----------

pub struct Rawm {
    dev: Option<hid::Device>,
    pid: u16,
    channel: Option<u8>,
    known: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Rawm {
    fn default() -> Self {
        Rawm {
            dev: None,
            pid: 0,
            channel: None,
            known: true,
            present: Vec::new(),
            #[cfg(test)]
            sim: None,
        }
    }
}

impl Rawm {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect();
        out.extend(super::unlisted_mice(VID, PAGE));
        out
    }

    fn basic(&self) -> bool {
        !self.known
    }

    /// Sends one whitelisted payload (cut into frames).
    fn send(&mut self, payload: &[u8]) -> Result<(), String> {
        if !allowed(payload) {
            return Err("perintah RAWM tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.command(payload);
            return Ok(());
        }
        let frames = frame_events(payload, self.channel)?;
        let n = frames.len();
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        for (i, f) in frames.iter().enumerate() {
            dev.write_report(0, f)?;
            if i + 1 < n {
                sleep(CHUNK_GAP);
            }
        }
        Ok(())
    }

    /// The status query and its answer.
    fn query(&mut self) -> Result<Identity, String> {
        let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.identity();
        }
        let q = build_query(unix);
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 80];
        while dev.read_timeout(&mut buf, 0)? > 0 {}
        if !allowed(&q) {
            return Err("query tidak ada di whitelist".into());
        }
        dev.write_report(0, &frame_event(&q, self.channel)?)?;
        let end = Instant::now() + QUERY_TIMEOUT;
        let mut stream: Vec<u8> = Vec::new();
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            let r = if n > 64 { &buf[n - 64..n] } else { &buf[..n] };
            if let Some(p) = event_payload(r, self.channel) {
                stream.extend(p);
                if let Some(id) = parse_query_result(&stream) {
                    return Ok(id);
                }
            }
        }
        Err("RAWM tidak menjawab query status".into())
    }

    fn publish(&self, cx: &Ctx, id: &Identity, ev: Event) {
        let set = parse_settings(id, self.basic());
        let wireless = id.wired == Some(false) || self.channel.is_some();
        let battery = id.battery.filter(|&b| b <= 100).map(|b| Battery { percent: Some(b as u8), charging: id.charging == Some(true), ..Battery::now() });
        let limits = Limits::default();
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(limits);
                s.responding = true;
                s.error = None;
                s.cable = !wireless;
                if battery.is_some() {
                    s.battery = battery;
                }
            },
            ev,
        );
    }

    /// Writes the patched identity, reads it back and puts the old record back when the mouse shows something else.
    fn write_identity(&mut self, cx: &Ctx, cur: &Identity, want: &Identity) -> Result<(), String> {
        let rec = build_params(want)?;
        self.send(&rec)?;
        sleep(SETTLE);
        let got = self.query();
        let basic = self.basic();
        let expect = parse_settings(want, basic);
        match got {
            Ok(id) if parse_settings(&id, basic) == expect => {
                self.publish(cx, &id, Event::Changed);
                Ok(())
            }
            other => {
                let back = build_params(cur).and_then(|r| self.send(&r));
                sleep(SETTLE);
                if let Ok(id) = self.query() {
                    self.publish(cx, &id, Event::Changed);
                }
                Err(match (other, back) {
                    (Ok(_), Ok(())) => "mouse tidak menyimpan setting; dikembalikan".into(),
                    (Ok(_), Err(e)) => format!("mouse tidak menyimpan setting dan pengembalian gagal: {e}"),
                    (Err(e), _) => format!("read-back gagal: {e}"),
                })
            }
        }
    }

    /// Opens collection of `pid` and identifies it with the read-only query.
    fn open(&mut self, pid: u16) -> Result<Option<Identity>, String> {
        let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { return Ok(None) };
        let dev = hid::Device::open(&path).map_err(|e| format!("gagal membuka RAWM: {e}"))?;
        if dev.caps.out_len < 64 || dev.caps.in_len < 64 {
            return Ok(None);
        }
        self.dev = Some(dev);
        self.pid = pid;
        let listed = definition(pid);
        let order: Vec<Option<u8>> = match listed {
            Some((_, true)) => vec![Some(0)],
            Some((_, false)) => vec![None],
            None => vec![None, Some(0)],
        };
        for ch in order {
            self.channel = ch;
            if let Ok(id) = self.query() {
                if id.dpi.is_some() && id.dpi_levels.is_some() {
                    self.known = listed.is_some();
                    return Ok(Some(id));
                }
            }
        }
        self.release();
        Ok(None)
    }
}

impl Driver for Rawm {
    fn caps(&self) -> &'static Caps {
        if self.known { &CAPS } else { &CAPS_BASIC }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let mut last = None;
        for &pid in &present {
            match self.open(pid) {
                Ok(Some(id)) => {
                    self.present = present;
                    let name = definition(pid).map_or("RAWM", |d| d.0);
                    let fw = [id.revision.clone(), id.sensor.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ");
                    let model = id.device_name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| name.to_string());
                    let max = if self.known { 42000 } else { 8000 };
                    let wireless = id.wired == Some(false) || self.channel.is_some();
                    let unknown = !self.known;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = !wireless;
                        s.mode = Some(if self.channel.is_some() { "Receiver 2.4 GHz".into() } else if wireless { "Nirkabel".into() } else { "Kabel USB".into() });
                        s.error = None;
                        s.unknown_model = unknown;
                        s.firmware = Some(Firmware { name: name.into(), receiver: String::new(), mouse: fw, model, max_dpi: max });
                    });
                    return Connect::Ok;
                }
                Ok(None) => {}
                Err(e) => last = Some(e),
            }
        }
        match last {
            Some(why) => {
                cx.update(|s| s.error = Some(why));
                Connect::Failed
            }
            None => Connect::Absent,
        }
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
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.query() {
            Ok(id) => self.publish(cx, &id, Event::Changed),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let id = self.query().ok()?;
        id.battery.filter(|&b| b <= 100).map(|b| Battery { percent: Some(b as u8), charging: id.charging == Some(true), ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let id = self.query().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &id, Event::Reread);
        Ok(Some(parse_settings(&id, self.basic())))
    }

    fn pump(&mut self, _cx: &Ctx) {
        if let Some(dev) = self.dev.as_mut() {
            let mut buf = [0u8; 80];
            while dev.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {}
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.query().map_err(|e| format!("baca setting gagal: {e}"))?;
        let basic = self.basic();
        let shown = parse_settings(&cur, basic);
        let caps = self.caps();
        let mut chk = new.clone();
        let mut chk_cur = shown.clone();
        if chk.rate_idx == KEEP {
            chk.rate_idx = 1;
        }
        if chk_cur.rate_idx == KEEP {
            chk_cur.rate_idx = 1;
        }
        check_settings(caps, caps.dpi_max, &chk, &chk_cur)?;
        let want = patch(&cur, &new, basic)?;
        if want == cur {
            self.publish(cx, &cur, Event::Changed);
            return Ok(());
        }
        self.write_identity(cx, &cur, &want)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A mouse that holds an identity, applies mouse-param records (plain, non-wide) and may ignore them.
    pub struct Sim {
        pub id: Identity,
        pub stuck: bool,
        pub sent: Vec<Vec<u8>>,
    }

    impl Sim {
        pub fn identity(&self) -> Result<Identity, String> {
            Ok(self.id.clone())
        }
        pub fn command(&mut self, p: &[u8]) {
            self.sent.push(p.to_vec());
            if self.stuck || p.len() < 13 || p[2] != 0x15 {
                return;
            }
            let n = p[8] as usize;
            let mut o = 9 + 2 * n + 2 + 4 + 1;
            self.id.dpi = Some(p[3] as u32 | (p[4] as u32) << 8);
            self.id.polling = Some(p[5] as u32 | (p[6] as u32) << 8);
            self.id.lod = Some(p[o] as u32);
            o += 1;
            let k = p[o] as usize;
            self.id.key_delay = Some(p[o + 1..o + 1 + k].iter().map(|&b| b as u32).collect());
            o += 1 + k;
            self.id.motion_sync = Some(p[o] != 0);
            self.id.angle_tuning = Some(signed(p[o + 1] as u32));
            self.id.angle_snapping = Some(p[o + 2] != 0);
            self.id.ripple = Some(p[o + 3] != 0);
        }
    }

    pub fn sample() -> Identity {
        parse_identity(
            r#"{"revision":"G-1.3.1","battery":80,"chr":0,"cpi":800,"polling":1000,"cpi_l":[400,800,1600,3200],"pm":2,"dn":"ES21Pro","lod":1,"kd":[2,2,2,2],"ms":0,"at":0,"as":0,"rctrl":0,"wired":1,"sst":"PAW3950","light":48,"cpi_l_c":[1,2,3,4],"ob":0,"top":255,"bl":[4100,4000,3950,3900,3850,3800,3750,3700,3500,3300,3100],"atp":1,"ocs":[132,130,131,129],"gm":[0,0],"crc":0}"#,
        )
        .unwrap()
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver(id: Identity) -> Rawm {
        Rawm { sim: Some(Sim { id, stuck: false, sent: vec![] }), ..Default::default() }
    }

    #[test]
    fn framing_matches_openmouse() {
        let f = frame_event(&[1, 2, 3], None).unwrap();
        assert_eq!(f[..4], [0x83, 1, 2, 3]);
        let f = frame_event(&[1, 2, 3], Some(0)).unwrap();
        assert_eq!(f[..5], [0xC0, 0x83, 1, 2, 3]);
        assert!(frame_event(&[0; 64], None).is_err());
        assert_eq!(frame_events(&[7; 130], None).unwrap().len(), 3);
        assert_eq!(event_payload(&frame_event(&[9, 8], Some(0)).unwrap(), Some(0)).unwrap(), vec![9, 8]);
        assert_eq!(event_payload(&frame_event(&[9, 8], Some(1)).unwrap(), Some(0)), None);
        let q = build_query(0x0102);
        assert_eq!(q[..7], [1, 13, 3, 0, 0, 2, 1]);
    }

    #[test]
    fn parses_identity_stream() {
        let json = br#"{"cpi":800,"cpi_l":[400],"dn":"X"}"#;
        let mut s = vec![0xFF; 4];
        let len = json.len() + 2;
        s.extend([((len >> 4) & 0xF0) as u8 | 2, (len & 0xFF) as u8]);
        s.extend(json);
        // telemetry junk in front
        let mut stream = vec![0xFF, 0xFF, 0xFF, 0xFF, 0x50, 0x01];
        stream.extend(s);
        let id = parse_query_result(&stream).unwrap();
        assert_eq!(id.dpi, Some(800));
        assert_eq!(id.device_name.as_deref(), Some("X"));
    }

    #[test]
    fn params_record_and_crc() {
        let id = sample();
        let r = build_params(&id).unwrap();
        assert_eq!(r[..3], [3, r.len() as u8, 0x15]);
        assert_eq!(r[3..5], [0x20, 0x03]); // 800
        assert!(allowed(&r));
        // CRC wrapped
        let mut c = id.clone();
        c.crc = true;
        let w = build_params(&c).unwrap();
        assert_eq!(w[2], 0x24);
        assert!(allowed(&w));
        assert_eq!(crc16(&w[5..]), w[3] as u16 | (w[4] as u16) << 8);
        let mut bad = w.clone();
        bad[3] ^= 1;
        assert!(!allowed(&bad));
        // a field the mouse did not report refuses the write
        let mut p = id.clone();
        p.lod = None;
        assert!(build_params(&p).is_err());
        // nor is any of the rest of the record filled in with a made-up value
        let clear: [fn(&mut Identity); 8] = [
            |i| i.power_mode = None,
            |i| i.onboard = None,
            |i| i.light = None,
            |i| i.battery_levels = None,
            |i| i.tx_power = None,
            |i| i.auto_tx = None,
            |i| i.onboard_status = None,
            |i| i.glass_enabled = None,
        ];
        for f in clear {
            let mut p = id.clone();
            f(&mut p);
            assert!(build_params(&p).unwrap_err().contains("tulis sebagian ditolak"));
        }
        // sleep command and anything else is not on the list
        assert!(!allowed(&[3, 5, 0x21, 60, 0]));
        assert!(!allowed(&[0x80, 0x01, 0x02]));
    }

    #[test]
    fn patch_changes_only_what_differs() {
        let cur = sample();
        let mut s = parse_settings(&cur, false);
        assert_eq!(s.dpi[0], 800);
        assert_eq!(s.rate_idx, 4);
        assert_eq!(s.debounce_ms, 2);
        assert_eq!(patch(&cur, &s, false).unwrap(), cur);
        s.dpi[0] = 1600;
        s.rate_idx = 5;
        s.extras.insert("lod".into(), 2);
        s.extras.insert("angle_tune".into(), -5i16 as u16);
        let n = patch(&cur, &s, false).unwrap();
        assert_eq!((n.dpi, n.polling, n.lod, n.angle_tuning), (Some(1600), Some(2000), Some(2), Some(-5)));
        // 8000 Hz is never offered: a mouse at 8000 keeps it
        let mut hi = cur.clone();
        hi.polling = Some(8000);
        let shown = parse_settings(&hi, false);
        assert_eq!(shown.rate_idx, KEEP);
        assert_eq!(patch(&hi, &shown, false).unwrap().polling, Some(8000));
        // basic: no motion sync, DPI capped at 8000
        let mut b = parse_settings(&cur, true);
        assert!(!b.extras.contains_key("motion_sync"));
        b.dpi[0] = 9000;
        assert_eq!(patch(&cur, &b, true).unwrap().dpi, cur.dpi, "an unknown model keeps its DPI");
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let mut b = parse_settings(&cur, true);
        b.extras.insert("ripple".into(), 1);
        assert!(patch(&cur, &b, true).is_err());
        // separate X/Y DPI is not edited
        let mut wide = cur.clone();
        wide.dpi = Some(800 | 1600 << 16);
        let mut s = parse_settings(&wide, false);
        s.dpi[0] = 1600;
        assert!(patch(&wide, &s, false).is_err());
    }

    #[test]
    fn apply_writes_reads_back_and_rolls_back() {
        let cx = ctx();
        let mut d = driver(sample());
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 1600;
        s.debounce_ms = 4;
        d.apply_settings(&cx, s.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!(sim.sent.len(), 1);
        assert_eq!((sim.id.dpi, sim.id.key_delay.clone()), (Some(1600), Some(vec![4; 4])));
        assert_eq!(cx.state().settings.unwrap().dpi[0], 1600);
        // a mouse that ignores the write: the old record goes back
        d.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 3200;
        assert!(d.apply_settings(&cx, s).is_err());
        assert_eq!(d.sim.as_ref().unwrap().sent.len(), 3);
        // out-of-range values are refused before anything is sent
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 43000;
        assert!(d.apply_settings(&cx, s).is_err());
        assert_eq!(d.sim.as_ref().unwrap().sent.len(), 3);
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS.verified && !CAPS_BASIC.verified);
        assert!(!CAPS.rates_hz.contains(&8000));
        assert!(!CAPS_BASIC.onboard.save_permanent && !CAPS_BASIC.buttons && !CAPS_BASIC.macros && CAPS_BASIC.onboard.lighting.is_none());
        assert_eq!(CAPS.usb_ids.len(), DEVICES.len());
        for (pid, _, _) in DEVICES {
            assert!(CAPS.usb_ids.contains(&(VID, *pid)));
        }
        assert_eq!(Rawm::default().family(), &[(0x1915, 0xFF00)]);
    }
}
