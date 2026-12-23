// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/drivers/keychron/nape-hid.ts, src/keychron/index.ts
//! Keychron Nape Pro, VID 0x3434: cable 0x0440, receivers 0xD026 / 0xD029, raw HID usage page 0xFF60 usage 0x61.
//! Not tested on a real device: `verified: false`. See docs/keychron-protocol.md.
//!
//! - 32 byte reports (id 0). `A7 <cmd>`: 33/34 active DPI stage, 36/35 stage DPI (5 stages, 50..4000), 13/14
//!   polling, 49 battery. Writes are not answered; each is read back.
//! - a receiver is used only if it answers the stage and DPI reads the way a Nape Pro does.
//!
//! Never sent: keymap, layers, orientation, sleep, 8000 Hz, pairing, reset, firmware.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Limits, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x3434;
const PAGE: u16 = 0xFF60;
const USAGE: u16 = 0x61;
const LEN: usize = 32;
type Frame = [u8; LEN];
const MISC: u8 = 0xA7;
const GET_POLL: u8 = 13;
const SET_POLL: u8 = 14;
const GET_STAGE: u8 = 33;
const SET_STAGE: u8 = 34;
const SET_DPI: u8 = 35;
const GET_DPI: u8 = 36;
const GET_BATTERY: u8 = 49;
const NP_STAGES: usize = 5;
/// Polling codes as the device numbers them.
const CODE_HZ: [u16; 7] = [8000, 4000, 2000, 1000, 500, 250, 125];
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const KEEP: u8 = 0;
const USB_IDS: [(u16, u16); 3] = [(VID, 0x0440), (VID, 0xD026), (VID, 0xD029)];

pub static CAPS: Caps = Caps {
    id: "keychron-nape",
    name: "Keychron Nape Pro",
    models: &["Keychron Nape Pro"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 4000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: NP_STAGES as u8,
    scroll_reverse: false,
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

pub fn frame(cmd: u8, args: &[u8]) -> Frame {
    let mut f = [0u8; LEN];
    (f[0], f[1]) = (MISC, cmd);
    f[2..2 + args.len()].copy_from_slice(args);
    f
}

pub fn allowed(f: &Frame) -> bool {
    let tail = |from: usize| f[from..].iter().all(|&b| b == 0);
    f[0] == MISC
        && match f[1] {
            GET_POLL | GET_STAGE | GET_BATTERY => tail(2),
            GET_DPI => f[2] < NP_STAGES as u8 && tail(3),
            SET_STAGE => f[2] < NP_STAGES as u8 && tail(3),
            SET_DPI => {
                let dpi = f[3] as u16 | (f[4] as u16) << 8;
                f[2] < NP_STAGES as u8 && (50..=4000).contains(&dpi) && dpi % 50 == 0 && tail(5)
            }
            // code 0 is 8000 Hz
            SET_POLL => (1..7).contains(&f[2]) && f[2] == f[3] && tail(4),
            _ => false,
        }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct State {
    pub stage: u8,
    pub dpi: [u16; NP_STAGES],
    /// (supported bit mask by code, current code); None when the firmware does not say.
    pub poll: Option<(u8, u8)>,
}

fn rates(s: &State) -> Vec<u16> {
    let Some((mask, code)) = s.poll else { return Vec::new() };
    let mut out: Vec<u16> = (1..7).filter(|i| mask >> i & 1 != 0).map(|i| CODE_HZ[i]).collect();
    if out.is_empty() {
        out.extend(CODE_HZ.get(code as usize).filter(|&&h| h < 8000));
    }
    out.sort_unstable();
    out
}

pub fn parse_settings(s: &State) -> Settings {
    let mut dpi = [0u16; STAGES];
    dpi[..NP_STAGES].copy_from_slice(&s.dpi);
    let hz = s.poll.and_then(|p| CODE_HZ.get(p.1 as usize)).copied();
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: NP_STAGES as u8,
        active_stage: s.stage + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: Default::default(),
    }
}

fn plan(cur: &Settings, new: &Settings) -> Result<Vec<Frame>, String> {
    let mut out = Vec::new();
    for i in 0..NP_STAGES {
        if new.dpi[i] != cur.dpi[i] {
            let [lo, hi] = new.dpi[i].to_le_bytes();
            out.push(frame(SET_DPI, &[i as u8, lo, hi]));
        }
    }
    // the active stage is selected again so that a new value of it takes effect
    let stage = new.active_stage - 1;
    if new.active_stage != cur.active_stage || new.dpi[stage as usize] != cur.dpi[stage as usize] {
        out.push(frame(SET_STAGE, &[stage]));
    }
    if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
        let hz = RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        let code = CODE_HZ.iter().position(|h| h == hz).ok_or("polling rate tidak valid")? as u8;
        out.push(frame(SET_POLL, &[code, code]));
    }
    Ok(out)
}

/// The error after a failed apply: says whether a fresh read shows the old values again.
fn not_saved(failed: Option<String>, restored: bool) -> String {
    let why = failed.unwrap_or_else(|| "mouse tidak menyimpan setting".into());
    let state = if restored { "setting lama sudah dikembalikan" } else { "setting lama TIDAK bisa dipastikan kembali, cek setting mouse" };
    format!("{why}; {state}")
}

#[derive(Default)]
pub struct KeychronNape {
    dev: Option<hid::Device>,
    wireless: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl KeychronNape {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect()
    }

    /// Send one frame; `reply` waits for the report that echoes its two first bytes.
    fn send(&mut self, f: &Frame, reply: bool) -> Result<Vec<u8>, String> {
        if !allowed(f) {
            return Err("perintah Nape tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.exchange(f));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.write_report(0, f)?;
        if !reply {
            sleep(Duration::from_millis(40));
            return Ok(Vec::new());
        }
        let end = Instant::now() + Duration::from_millis(1200);
        let mut buf = [0u8; 64];
        while Instant::now() < end {
            let n = dev.read_timeout(&mut buf, 100)?;
            if n >= 8 && buf[1] == f[0] && buf[2] == f[1] {
                return Ok(buf[1..n].to_vec());
            }
        }
        Err(format!("perintah 0x{:02X} tidak dijawab", f[1]))
    }

    fn stage(&mut self) -> Result<u8, String> {
        let r = self.send(&frame(GET_STAGE, &[]), true)?;
        if r[2] >= NP_STAGES as u8 {
            return Err("tahap DPI tidak valid".into());
        }
        Ok(r[2])
    }

    fn read_state(&mut self) -> Result<State, String> {
        let mut s = State { stage: self.stage()?, ..Default::default() };
        for i in 0..NP_STAGES {
            let r = self.send(&frame(GET_DPI, &[i as u8]), true)?;
            s.dpi[i] = r[2] as u16 | (r[3] as u16) << 8;
            if !(50..=4000).contains(&s.dpi[i]) || s.dpi[i] % 50 != 0 {
                return Err(format!("DPI {} di luar rentang Nape Pro", s.dpi[i]));
            }
        }
        // an all-zero answer means a firmware without the polling command
        s.poll = self.send(&frame(GET_POLL, &[]), true).ok().filter(|r| r[2..].iter().any(|&b| b != 0)).map(|r| (r[5], r[6]));
        Ok(s)
    }

    fn publish(&self, cx: &Ctx, s: &State, ev: Event) {
        let set = parse_settings(s);
        let limits = Limits { rates_hz: Some(rates(s)), ..Default::default() };
        cx.update_event(
            |st| {
                st.settings = Some(set);
                st.limits = Some(limits);
                st.responding = true;
                st.error = None;
            },
            ev,
        );
    }
}

impl Driver for KeychronNape {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &pid in &present {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            let Ok(dev) = hid::Device::open(&path) else { continue };
            (self.dev, self.wireless) = (Some(dev), pid != 0x0440);
            if self.read_state().is_err() {
                self.release();
                continue;
            }
            self.present = present;
            let wireless = self.wireless;
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = !wireless;
                s.mode = Some(if wireless { "2.4 GHz".into() } else { "Kabel USB".into() });
                s.error = None;
                s.unknown_model = false;
                s.firmware = Some(Firmware { name: CAPS.name.into(), receiver: String::new(), mouse: String::new(), model: "Nape Pro".into(), max_dpi: CAPS.dpi_max });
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
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_state() {
            Ok(s) => {
                self.publish(cx, &s, Event::Changed);
                let b = self.read_battery(cx);
                cx.update(|st| {
                    if b.is_some() {
                        st.battery = b;
                    }
                });
            }
            Err(e) => cx.update(|st| {
                st.responding = false;
                st.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let r = self.send(&frame(GET_BATTERY, &[]), true).ok()?;
        (r[2] <= 100).then(|| Battery { percent: Some(r[2]), charging: r[3] == 1, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let s = self.read_state().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &s, Event::Reread);
        Ok(Some(parse_settings(&s)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let old = self.read_state().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse_settings(&old);
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(&CAPS, CAPS.dpi_max, &fix(new.clone()), &fix(cur.clone()))?;
        if new.dpi_count != cur.dpi_count {
            return Err("jumlah tahap DPI mouse ini tetap".into());
        }
        let frames = plan(&cur, &new)?;
        let mut failed = None;
        for f in &frames {
            if let Err(e) = self.send(f, false) {
                failed = Some(e);
                break;
            }
        }
        let got = self.read_state();
        let ok = failed.is_none()
            && got.as_ref().is_ok_and(|g| {
                let now = parse_settings(g);
                let mut want = new.clone();
                if want.rate_idx == KEEP {
                    want.rate_idx = now.rate_idx;
                }
                frames.is_empty() || now == want
            });
        if ok {
            self.publish(cx, got.as_ref().unwrap(), Event::Changed);
            return Ok(());
        }
        // write the old values back
        if let Ok(back) = plan(&new, &cur) {
            for f in &back {
                let _ = self.send(f, false);
            }
        }
        let after = self.read_state();
        if let Ok(s) = &after {
            self.publish(cx, s, Event::Changed);
        }
        Err(not_saved(failed, after.is_ok_and(|s| parse_settings(&s) == cur)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        pub state: State,
        pub stuck: bool,
        /// Every stage read fails once something was written.
        pub blind: bool,
        pub writes: usize,
    }

    impl Sim {
        pub fn exchange(&mut self, f: &Frame) -> Vec<u8> {
            let mut r = f.to_vec();
            self.writes += matches!(f[1], SET_STAGE | SET_DPI | SET_POLL) as usize;
            let s = &mut self.state;
            match f[1] {
                GET_STAGE if self.blind && self.writes > 0 => r[2] = 0xFF,
                GET_STAGE => r[2] = s.stage,
                GET_DPI => r[2..4].copy_from_slice(&s.dpi[f[2] as usize].to_le_bytes()),
                GET_POLL => (r[5], r[6]) = s.poll.unwrap(),
                GET_BATTERY => (r[2], r[3]) = (60, 1),
                _ if self.stuck => {}
                SET_STAGE => s.stage = f[2],
                SET_DPI => s.dpi[f[2] as usize] = f[3] as u16 | (f[4] as u16) << 8,
                SET_POLL => s.poll = s.poll.map(|p| (p.0, f[2])),
                _ => {}
            }
            r
        }
    }

    #[test]
    fn whitelist() {
        assert!(!allowed(&frame(SET_POLL, &[0, 0])));
        assert!(!allowed(&frame(45, &[0])));
        assert!(!allowed(&frame(52, &[1])));
        assert!(!allowed(&frame(SET_DPI, &[0, 0, 0x20])));
    }

    #[test]
    fn applies_and_rolls_back() {
        let cx = Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let state = State { stage: 1, dpi: [400, 800, 1600, 2000, 4000], poll: Some((0b1001010, 3)) };
        let mut d = KeychronNape { sim: Some(Sim { state, stuck: false, blind: false, writes: 0 }), ..Default::default() };
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.active_stage, s.dpi[1], s.rate_idx), (2, 800, 4));
        s.dpi[1] = 900;
        s.rate_idx = 1;
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().state.poll, Some((0b1001010, 6)));
        d.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 500;
        assert!(d.apply_settings(&cx, s).is_err());
    }

    #[test]
    fn a_failed_read_back_still_rolls_back_and_says_so() {
        let cx = Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let state = State { stage: 1, dpi: [400, 800, 1600, 2000, 4000], poll: Some((0b1001010, 3)) };
        let mut d = KeychronNape { sim: Some(Sim { state: state.clone(), stuck: false, blind: true, writes: 0 }), ..Default::default() };
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 500;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
        assert_eq!(d.sim.as_ref().unwrap().state, state);
    }
}
