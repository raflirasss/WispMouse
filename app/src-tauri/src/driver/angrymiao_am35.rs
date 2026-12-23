// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/angry-miao/am35.ts, src/angry-miao/shared.ts, src/drivers/angry-miao/am35-hid.ts
//! Angry Miao AM35 (Infinity .97) and AM30 R2 (Infinity .100R2), Airoha RACE protocol. Read only, as upstream
//! until a real mouse confirms it: no setting is ever written. `verified: false`. See docs/angrymiao-protocol.md.
//!
//! - ids: VID 0x0E8D 0x0880 / 0x0703 / 0x0881 / 0x0704, VID 0x35A1 0x0035. 0x0E8D is the chip maker's vendor id, so a
//!   device is taken only when it answers the RACE DPI table.
//! - transport: feature report 0x14 (61 bytes), else output 0x06 with input 0x07. Report = length, device id
//!   (0 = local, 0x80 = the mouse behind a receiver), RACE frame `05 5A len cmd data`, split every 59 bytes.
//! - through a receiver: read its mode, send the vendor app's link-type selection, then check it lists a mouse.

use std::time::{Duration, Instant};

use super::{Caps, Connect, Ctx, Driver, Limits, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x0E8D;
const VID_ALT: u16 = 0x35A1;
const R_FEATURE: u8 = 0x14;
const R_OUT: u8 = 0x06;
const R_IN: u8 = 0x07;
const SIZE: usize = 61;
const CHUNK: usize = 59;
const LOCAL: u8 = 0;
const REMOTE: u8 = 0x80;
const GET_DONGLE_MODE: u16 = 0x2C83;
const SET_LINK_TYPE: u16 = 0x2CB2;
const GET_DEVICES: u16 = 0x2C94;
const GET_PAIRED: u16 = 0x2C96;
const GET_RATE: u16 = 0x3011;
const GET_DPI: u16 = 0x30C5;
const GET_BATTERY: u16 = 0x30CF;
const GET_DEBOUNCE: u16 = 0x30E9;
const RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
/// Debounce steps in ms and the raw byte of each at 125..1000, 2000, 4000 and 8000 Hz.
const GEARS_MS: [u8; 7] = [30, 25, 20, 15, 10, 5, 0];
const RAW: [[u8; 7]; 4] = [[10, 8, 6, 4, 3, 2, 0], [20, 16, 12, 8, 4, 2, 0], [39, 31, 23, 15, 7, 3, 0], [79, 63, 47, 31, 15, 7, 0]];
const OFFERED_MS: [u8; 7] = [0, 5, 10, 15, 20, 25, 30];
const USB_IDS: [(u16, u16); 5] = [(VID, 0x0880), (VID, 0x0703), (VID, 0x0881), (VID, 0x0704), (VID_ALT, 0x0035)];

const fn caps_for(id: &'static str, name: &'static str, models: &'static [&'static str]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: 30000,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 30,
        debounce_opts: &OFFERED_MS,
        dpi_ranges: &[],
        max_stages: 8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &[],
        reset: false,
        onboard: Onboard { dpi_readonly: true, read_only: true, ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS_AM35: Caps = caps_for("angry-miao-am35", "Angry Miao Infinity .97", &["Angry Miao Infinity .97 (hanya baca)"]);
pub static CAPS_R2: Caps = caps_for("angry-miao-am30r2", "Angry Miao Infinity .100R2", &["Angry Miao Infinity .100R2 (hanya baca)"]);

/// The commands this driver sends, each with its exact payload.
pub fn allowed(command: u16, payload: &[u8]) -> bool {
    match command {
        GET_DONGLE_MODE => payload == [18, 0],
        SET_LINK_TYPE => payload == [6],
        GET_DEVICES | GET_PAIRED | GET_RATE | GET_DPI | GET_BATTERY | GET_DEBOUNCE => payload.is_empty(),
        _ => false,
    }
}

pub fn reports(device: u8, command: u16, payload: &[u8]) -> Vec<[u8; SIZE]> {
    let len = payload.len() as u16 + 2;
    let mut frame = vec![0x05, 0x5A, len as u8, (len >> 8) as u8, command as u8, (command >> 8) as u8];
    frame.extend_from_slice(payload);
    frame
        .chunks(CHUNK)
        .map(|c| {
            let mut r = [0u8; SIZE];
            (r[0], r[1]) = (c.len() as u8, device);
            r[2..2 + c.len()].copy_from_slice(c);
            r
        })
        .collect()
}

/// The payload of the frame at the start of `b`, if it is whole and answers `command`.
fn frames(mut b: &[u8], command: u16) -> Option<Vec<u8>> {
    while b.len() >= 6 && matches!(b[0], 0x05 | 0x15) {
        let total = (b[2] as usize | (b[3] as usize) << 8) + 4;
        if b.len() < total || total < 6 {
            break;
        }
        let payload = &b[6..total];
        // a one-byte 00 answer to GET_VERSION is only an acknowledgement
        if u16::from_le_bytes([b[4], b[5]]) == command {
            return Some(payload.to_vec());
        }
        b = &b[total..];
    }
    None
}

/// Collects report bodies (length, device, data) until the wanted frame is whole.
#[derive(Default)]
pub struct Join(Vec<u8>);

impl Join {
    pub fn push(&mut self, body: &[u8], command: u16) -> Option<Vec<u8>> {
        let n = (*body.first()? as usize).min(body.len().saturating_sub(2));
        let chunk = body.get(2..2 + n)?;
        if let Some(p) = frames(chunk, command) {
            return Some(p);
        }
        if !self.0.is_empty() || matches!(chunk.first(), Some(0x05 | 0x15)) {
            self.0.extend_from_slice(chunk);
            if let Some(p) = frames(&self.0, command) {
                self.0.clear();
                return Some(p);
            }
        }
        None
    }
}

fn gear(hz: u16, raw: u8) -> usize {
    let list = &RAW[match hz {
        2000 => 1,
        4000 => 2,
        8000 => 3,
        _ => 0,
    }];
    (0..7).min_by_key(|&i| list[i].abs_diff(raw)).unwrap_or(0)
}

/// `dpi` = GET_DPI payload (status, count, active, x table, y table, colours), `rate` and `debounce` likewise.
pub fn parse_settings(dpi: &[u8], rate: &[u8], debounce: &[u8]) -> Option<Settings> {
    if dpi.len() < 3 || dpi[0] != 0 {
        return None;
    }
    let count = dpi[1] as usize;
    if count == 0 || count > 8 || dpi.len() < 3 + count * 2 {
        return None;
    }
    let mut table = [0u16; STAGES];
    for (i, d) in table.iter_mut().enumerate().take(count) {
        *d = u16::from_le_bytes([dpi[3 + i * 2], dpi[4 + i * 2]]);
    }
    let hz = if rate.len() >= 3 && rate[0] == 0 { u16::from_le_bytes([rate[1], rate[2]]) } else { 0 };
    Some(Settings {
        rate_idx: RATES.iter().position(|&r| r == hz).map_or(0, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: dpi[2].min(count as u8 - 1) + 1,
        dpi: table,
        scroll_reversed: false,
        debounce_ms: debounce.get(1).map_or(0, |&raw| GEARS_MS[gear(if hz == 0 { 1000 } else { hz }, raw)]),
        extras: Default::default(),
    })
}

fn is_mouse(cols: &[(String, hid::Collection)]) -> bool {
    super::mouse_like(&cols.iter().map(|c| c.1).collect::<Vec<_>>())
}

#[derive(Default)]
pub struct Am35 {
    dev: Option<hid::Device>,
    feature: bool,
    /// Behind a receiver.
    wireless: bool,
    r2: bool,
    target: u8,
    present: Vec<(u16, u16)>,
}

impl Am35 {
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).copied().collect()
    }

    /// One command; the reply payload.
    fn send(&mut self, device: u8, command: u16, payload: &[u8]) -> Result<Vec<u8>, String> {
        if !allowed(command, payload) {
            return Err("perintah AM35 tidak ada di whitelist".into());
        }
        let feature = self.feature;
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        for r in reports(device, command, payload) {
            if feature {
                dev.set_feature(R_FEATURE, &r)?;
            } else {
                dev.write_report(R_OUT, &r)?;
            }
        }
        let end = Instant::now() + Duration::from_millis(if device == REMOTE { 3000 } else { 1200 });
        let mut join = Join::default();
        let mut buf = [0u8; 128];
        while Instant::now() < end {
            if feature {
                let r = dev.get_feature(R_FEATURE);
                if let Some(p) = r.ok().and_then(|r| r.get(1..).and_then(|body| join.push(body, command))) {
                    return Ok(p);
                }
                std::thread::sleep(Duration::from_millis(20));
            } else {
                let n = dev.read_timeout(&mut buf, 100)?;
                if n > 3 && buf[0] == R_IN {
                    if let Some(p) = join.push(&buf[1..n], command) {
                        return Ok(p);
                    }
                }
            }
        }
        Err(format!("perintah 0x{command:04X} tidak dijawab"))
    }

    /// Receiver: find the mouse behind it, the way the vendor app connects.
    fn link(&mut self) -> Result<(), String> {
        self.target = LOCAL;
        if !self.wireless || !self.feature {
            return Ok(());
        }
        self.send(LOCAL, GET_DONGLE_MODE, &[18, 0])?;
        self.send(LOCAL, SET_LINK_TYPE, &[6])?;
        // payload: status, then 10 bytes a device with its id at offset 7
        let listed = |p: Vec<u8>| p.first() == Some(&0) && (1..).step_by(10).take_while(|at| at + 9 < p.len()).any(|at| p[at + 7] > 0);
        let any = self.send(LOCAL, GET_DEVICES, &[]).is_ok_and(listed) || self.send(LOCAL, GET_PAIRED, &[]).is_ok_and(listed);
        if !any {
            return Err("receiver tidak punya mouse".into());
        }
        self.target = REMOTE;
        Ok(())
    }

    fn read_state(&mut self) -> Result<Settings, String> {
        let t = self.target;
        let dpi = self.send(t, GET_DPI, &[])?;
        let rate = self.send(t, GET_RATE, &[]).unwrap_or_default();
        let debounce = self.send(t, GET_DEBOUNCE, &[]).unwrap_or_default();
        parse_settings(&dpi, &rate, &debounce).ok_or_else(|| "tabel DPI tidak valid".into())
    }

    fn publish(&self, cx: &Ctx, set: Settings, ev: Event) {
        let rate = RATES.get((set.rate_idx as usize).wrapping_sub(1)).copied();
        let limits = Limits { rates_hz: Some(rate.into_iter().collect()), debounce_opts: Some(vec![set.debounce_ms]), ..Default::default() };
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(limits);
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }
}

impl Driver for Am35 {
    fn caps(&self) -> &'static Caps {
        if self.r2 {
            return &CAPS_R2;
        }
        &CAPS_AM35
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &(vid, pid) in &present {
            let cols = hid::collections(vid, pid);
            // 0x0E8D is the chip maker's vendor id: no report goes to something that is not a mouse
            if !is_mouse(&cols) {
                continue;
            }
            for (path, c) in cols {
                let feature = c.feature_len as usize > SIZE;
                if c.page < 0xFF00 || !(feature || (c.out_len as usize > SIZE && c.in_len as usize > SIZE)) {
                    continue;
                }
                let Ok(dev) = hid::Device::open(&path) else { continue };
                let name = hid::product_string(&path).unwrap_or_default().to_ascii_lowercase();
                let receiver = matches!(pid, 0x0703 | 0x0704) || ["dongle", "receiver", "2.4"].iter().any(|k| name.contains(k));
                (self.dev, self.feature, self.wireless, self.r2) = (Some(dev), feature, receiver, matches!(pid, 0x0881 | 0x0704));
                if self.link().is_err() || self.read_state().is_err() {
                    self.release();
                    continue;
                }
                self.present = present;
                let (wireless, caps) = (self.wireless, self.caps());
                cx.update(|s| {
                    s.connected = true;
                    s.responding = true;
                    s.cable = !wireless;
                    s.mode = Some(if wireless { "2.4 GHz".into() } else { "Kabel USB".into() });
                    s.error = None;
                    s.unknown_model = false;
                    s.firmware = Some(Firmware { name: caps.name.into(), receiver: String::new(), mouse: String::new(), model: caps.name.into(), max_dpi: caps.dpi_max });
                });
                return Connect::Ok;
            }
        }
        Connect::Absent
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_state() {
            Ok(set) => {
                self.publish(cx, set, Event::Changed);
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
        let p = self.send(self.target, GET_BATTERY, &[]).ok()?;
        battery(&p)
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let set = self.read_state().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, set.clone(), Event::Reread);
        Ok(Some(set))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Err("mouse ini hanya bisa dibaca".into())
    }
}

/// GET_BATTERY payload: status, charging, percent (7+ bytes) or percent as u16 at 1.
fn battery(p: &[u8]) -> Option<Battery> {
    if p.len() < 3 || p[0] != 0 {
        return None;
    }
    let word = u16::from_le_bytes([p[1], p[2]]);
    let percent = if p.len() >= 7 && p[2] <= 100 { p[2] } else if word <= 100 { word as u8 } else { return None };
    Some(Battery { percent: Some(percent), charging: p.len() >= 5 && p[1] != 0, ..Battery::now() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_has_no_setting_write() {
        for c in [0x300D, 0x3010, 0x3012, 0x30C2, 0x30C4, 0x30C7, 0x30CC, 0x30D2, 0x30E8, 0x0A0C] {
            assert!(!allowed(c, &[]) && !allowed(c, &[0]));
        }
    }

    #[test]
    fn frames_split_and_join() {
        let r = reports(REMOTE, GET_DPI, &[]);
        assert_eq!(&r[0][..8], &[6, 0x80, 0x05, 0x5A, 2, 0, 0xC5, 0x30]);
        // a 59 byte payload arrives in two reports
        let mut payload = vec![0u8, 4, 1];
        for d in [400u16, 800, 1600, 3200] {
            payload.extend_from_slice(&d.to_le_bytes());
        }
        payload.resize(59, 0);
        let mut frame = vec![0x05, 0x5B, 61, 0, 0xC5, 0x30];
        frame[1] = 0x5B;
        frame.extend_from_slice(&payload);
        let mut join = Join::default();
        let body = |c: &[u8]| [&[c.len() as u8, 0x80][..], c].concat();
        assert!(join.push(&body(&frame[..59]), GET_DPI).is_none());
        let got = join.push(&body(&frame[59..]), GET_DPI).unwrap();
        let s = parse_settings(&got, &[0, 0xD0, 0x07], &[0, 8, 8, 4]).unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.dpi[1], s.rate_idx, s.debounce_ms), (4, 2, 800, 5, 15));
        assert_eq!(battery(&[0, 1, 55, 0, 0, 0, 0]).unwrap().percent, Some(55));
    }

    #[test]
    fn nothing_is_sent_without_a_mouse_collection() {
        let c = |page, usage| (String::new(), hid::Collection { page, usage, in_len: 0, out_len: 0, feature_len: 62 });
        assert!(!is_mouse(&[c(0xFF00, 1), c(1, 6)]));
        assert!(is_mouse(&[c(0xFF00, 1), c(1, 2)]));
    }
}
