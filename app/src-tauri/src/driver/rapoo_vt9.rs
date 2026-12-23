// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/rapoo/index.ts, src/drivers/rapoo/hid.ts
//! Rapoo VT9 Pro, VID 0x24AE: receiver 0x1205, cable 0x4405. Read only, as upstream: nothing is written to the
//! mouse's registers. Not tested on a real mouse: `verified: false`. See docs/rapoo-vt9-protocol.md.
//!
//! - collection: usage page 0xFF00 usage 0x0E, output report 0xBA (31 bytes); the answer is fetched with
//!   GET_REPORT(Input) 0xBA. An answer counts only after a "busy" one, so a stale reply is not taken.
//! - frame: `A5` connection, command (`A4` read, `AA` battery), length, address u32 LE, data.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{Caps, Connect, Ctx, Driver, Limits, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x24AE;
const PAGE: u16 = 0xFF00;
const USAGE: u16 = 0x0E;
const REPORT: u8 = 0xBA;
const LEN: usize = 31;
const CONNECTION: u8 = 0xA5;
const C_READ: u8 = 0xA4;
const C_BATTERY: u8 = 0xAA;
const A_PERFORMANCE: u16 = 0x880;
const A_DPI: u16 = 0x888;
const A_STAGE: u16 = 0x898;
const A_TIMING: u16 = 0x8C0;
const RP_STAGES: usize = 7;
const CODE_HZ: [(u8, u16); 7] = [(8, 125), (4, 250), (2, 500), (1, 1000), (0x84, 2000), (0x82, 4000), (0x81, 8000)];
const DEBOUNCE_MS: [u8; 7] = [1, 2, 4, 8, 16, 24, 32];
const RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const USB_IDS: [(u16, u16); 2] = [(VID, 0x1205), (VID, 0x4405)];

pub static CAPS: Caps = Caps {
    id: "rapoo-vt9",
    name: "Rapoo VT9 Pro",
    models: &["Rapoo VT9 Pro (hanya baca)"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 30000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: 32,
    debounce_opts: &DEBOUNCE_MS,
    dpi_ranges: &[],
    max_stages: RP_STAGES as u8,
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
};

/// A read request. Only the four blocks above and the battery query are ever built.
pub fn request(command: u8, address: u16, length: u8) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    (f[0], f[1], f[2]) = (CONNECTION, command, length);
    f[3..5].copy_from_slice(&address.to_le_bytes());
    f
}

pub fn allowed(f: &[u8; LEN]) -> bool {
    let addr = u16::from_le_bytes([f[3], f[4]]);
    f[0] == CONNECTION
        && f[5..].iter().all(|&b| b == 0)
        && match f[1] {
            C_READ => matches!((addr, f[2]), (A_PERFORMANCE | A_STAGE | A_TIMING, 4) | (A_DPI, 16)),
            C_BATTERY => addr == 0 && f[2] == 0,
            _ => false,
        }
}

/// The answer without its report id: status, marker, two bytes, payload.
fn strip(r: &[u8]) -> &[u8] {
    r.strip_prefix(&[REPORT]).unwrap_or(r)
}

#[derive(Default, Clone, PartialEq, Debug)]
pub struct Blocks {
    pub performance: [u8; 4],
    pub dpi: [u8; 16],
    pub stage: u8,
    pub timing: [u8; 4],
}

pub fn parse_settings(b: &Blocks, wireless: bool) -> Settings {
    let count = (b.dpi[14] as usize + 1).min(RP_STAGES).min(STAGES);
    let mut dpi = [0u16; STAGES];
    for i in 0..count {
        dpi[i] = u16::from_le_bytes([b.dpi[i * 2], b.dpi[i * 2 + 1]]);
    }
    let code = b.performance[if wireless { 0 } else { 2 }];
    let hz = CODE_HZ.iter().find(|c| c.0 == code).map(|c| c.1);
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(0, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: b.stage.min(count as u8 - 1) + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: DEBOUNCE_MS.get(b.timing[0] as usize).copied().unwrap_or(0),
        extras: Default::default(),
    }
}

#[derive(Default)]
pub struct RapooVt9 {
    dev: Option<hid::Device>,
    wireless: bool,
    present: Vec<u16>,
}

impl RapooVt9 {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect()
    }

    /// Send a request and poll for its answer: `accept` says whether an OK answer is the wanted one.
    fn exchange(&mut self, f: &[u8; LEN], accept: impl Fn(&[u8]) -> bool, need_busy: bool) -> Option<Vec<u8>> {
        if !allowed(f) {
            return None;
        }
        let dev = self.dev.as_mut()?;
        for attempt in 0..4 {
            if attempt > 0 {
                sleep(Duration::from_millis(50));
            }
            if dev.write_report(REPORT, f).is_err() {
                continue;
            }
            let sent = Instant::now();
            let mut busy = !need_busy;
            while sent.elapsed() < Duration::from_millis(120) {
                if let Ok(r) = dev.get_input(REPORT) {
                    let a = strip(&r);
                    if a.len() >= 4 {
                        if need_busy && a[0] != 1 {
                            busy = true;
                        } else if busy && accept(a) {
                            return Some(a.to_vec());
                        }
                    }
                }
                sleep(Duration::from_millis(2));
            }
        }
        None
    }

    fn block<const N: usize>(&mut self, address: u16) -> Result<[u8; N], String> {
        let f = request(C_READ, address, N as u8);
        let a = self.exchange(&f, |a| a[0] == 1 && a.len() >= 4 + N, true).ok_or("mouse tidak menjawab (tidur?)")?;
        let mut out = [0u8; N];
        out.copy_from_slice(&a[4..4 + N]);
        Ok(out)
    }

    fn read_blocks(&mut self) -> Result<Blocks, String> {
        Ok(Blocks {
            performance: self.block(A_PERFORMANCE)?,
            dpi: self.block(A_DPI)?,
            stage: self.block::<4>(A_STAGE)?[0],
            timing: self.block(A_TIMING)?,
        })
    }

    fn publish(&self, cx: &Ctx, b: &Blocks, ev: Event) {
        let set = parse_settings(b, self.wireless);
        // read only: the window offers no other value than the one the mouse holds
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

impl Driver for RapooVt9 {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &pid in &present {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            let Ok(dev) = hid::Device::open(&path) else { continue };
            (self.dev, self.wireless, self.present) = (Some(dev), pid == 0x1205, present);
            let wireless = self.wireless;
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = !wireless;
                s.mode = Some(if wireless { "2.4 GHz".into() } else { "Kabel USB".into() });
                s.error = None;
                s.unknown_model = false;
                s.firmware = Some(Firmware { name: CAPS.name.into(), receiver: String::new(), mouse: String::new(), model: "VT9 Pro".into(), max_dpi: CAPS.dpi_max });
            });
            return Connect::Ok;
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
        match self.read_blocks() {
            Ok(b) => {
                self.publish(cx, &b, Event::Changed);
                let battery = self.read_battery(cx);
                cx.update(|s| {
                    if battery.is_some() {
                        s.battery = battery;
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
        let f = request(C_BATTERY, 0, 0);
        let a = self.exchange(&f, |a| matches!(a[1], 1 | 2) && a[2] <= 100, false)?;
        Some(Battery { percent: Some(a[2]), charging: a[1] == 2, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let b = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &b, Event::Reread);
        Ok(Some(parse_settings(&b, self.wireless)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Err("Rapoo VT9 Pro hanya bisa dibaca".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reads_are_built() {
        assert!(allowed(&request(C_READ, A_DPI, 16)) && allowed(&request(C_BATTERY, 0, 0)));
        assert!(!allowed(&request(0xA5, A_DPI, 16)) && !allowed(&request(C_READ, 0x884, 16)));
        let f = request(C_READ, A_TIMING, 4);
        assert_eq!(&f[..7], &[0xA5, 0xA4, 4, 0xC0, 0x08, 0, 0]);
    }

    #[test]
    fn parses_blocks() {
        let mut b = Blocks { performance: [1, 0, 0x84, 0], stage: 1, timing: [2, 2, 5, 0], ..Default::default() };
        b.dpi[..4].copy_from_slice(&[0x90, 0x01, 0x20, 0x03]);
        b.dpi[14] = 1;
        let s = parse_settings(&b, true);
        assert_eq!((s.dpi_count, s.active_stage, s.dpi[1], s.rate_idx, s.debounce_ms), (2, 2, 800, 4, 4));
        assert_eq!(parse_settings(&b, false).rate_idx, 5);
    }
}
