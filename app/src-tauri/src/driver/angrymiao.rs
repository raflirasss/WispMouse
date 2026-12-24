// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/angry-miao/am30.ts, src/angry-miao/shared.ts, src/drivers/angry-miao/am30-hid.ts
//! Angry Miao Infinity .100 (AM30), VID 0x3151: cable 0x402A, receiver 0x5007. Not tested on a real mouse:
//! `verified: false`. See docs/angrymiao-protocol.md.
//!
//! - collection: usage page 0xFFFF usage 2, feature report 0, 64 bytes, byte 7 = 255 - sum(bytes 0..7).
//! - receiver relay: `F6 05`, poll `F7` until byte 5 = 1, `FE 40`, request, poll until byte 0 = 1, `FC`, read.
//! - identity (read-only): `8F` must answer device id 2222. Anything else is left to GearHub (same ids) untouched.
//! - `D3`/`53` options block, `D4`/`54` DPI table (8 stages), `D6` battery.
//!
//! Never sent: key matrix, lighting, profile change, turbo mode, sleep timers, stage count, firmware.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::Duration;

use super::gearhub::frame;
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x3151;
const PAGE: u16 = 0xFFFF;
const USAGE: u16 = 2;
const LEN: usize = 64;
type Frame = [u8; LEN];
pub const DEVICE_ID: u32 = 2222;

const C_ID: u8 = 0x8F;
const C_GET_OPT: u8 = 0xD3;
const C_SET_OPT: u8 = 0x53;
const C_GET_DPI: u8 = 0xD4;
const C_SET_DPI: u8 = 0x54;
const C_BATTERY: u8 = 0xD6;
const D_SELECT: u8 = 0xF6;
const D_STATUS: u8 = 0xF7;
const D_READ: u8 = 0xFC;
const D_LENGTH: u8 = 0xFE;

const O_RATE: usize = 9;
const O_DEBOUNCE: usize = 10;
const O_FLAGS: usize = 12;
const FLAG_RIPPLE: u8 = 1;
const O_LOD: usize = 52;
const O_SNAP: usize = 53;
const O_DEBOUNCE_RF: usize = 61;
const O_DEBOUNCE_BT: usize = 62;
const O_MOTION: usize = 63;
const DPI_X: usize = 8;
const DPI_Y: usize = 24;
const DPI_RGB: usize = 40;

const CODE_HZ: [(u8, u16); 7] = [(8, 125), (4, 250), (2, 500), (1, 1000), (132, 2000), (130, 4000), (129, 8000)];
const RATES: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const KEEP: u8 = 0;
/// The window's debounce values; the raw byte for each depends on the polling rate.
const GEARS_MS: [u8; 7] = [30, 25, 20, 15, 10, 5, 0];
const OFFERED_MS: [u8; 7] = [0, 5, 10, 15, 20, 25, 30];
const RAW_LOW: [u8; 7] = [10, 8, 6, 4, 3, 2, 0];
const RAW_2K: [u8; 7] = [20, 16, 12, 8, 4, 2, 0];
const RAW_4K: [u8; 7] = [39, 31, 23, 15, 7, 3, 0];
const RAW_8K: [u8; 7] = [79, 63, 47, 31, 15, 7, 0];

const USB_IDS: [(u16, u16); 2] = [(VID, 0x402A), (VID, 0x5007)];
static LOD: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static EXTRAS: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
];

pub static CAPS: Caps = Caps {
    id: "angry-miao-am30",
    name: "Angry Miao Infinity .100",
    models: &["Angry Miao Infinity .100 (AM30)"],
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
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &USB_IDS,
};

/// OpenMouse's product name filter: /angry\s*miao|\bAM\s+INFINITY\b/i.
pub(crate) fn named(product: &str) -> bool {
    let p = product.to_ascii_uppercase();
    p.replace(' ', "").contains("ANGRYMIAO") || p.contains("AM INFINITY")
}

fn raw_list(hz: u16) -> &'static [u8; 7] {
    match hz {
        2000 => &RAW_2K,
        4000 => &RAW_4K,
        8000 => &RAW_8K,
        _ => &RAW_LOW,
    }
}

/// The step whose raw value is nearest.
fn gear(hz: u16, raw: u8) -> usize {
    let list = raw_list(hz);
    (0..7).min_by_key(|&i| list[i].abs_diff(raw)).unwrap_or(0)
}

fn hz_of(code: u8) -> Option<u16> {
    CODE_HZ.iter().find(|c| c.0 == code).map(|c| c.1)
}

fn word(b: &[u8], at: usize) -> u16 {
    b[at] as u16 | (b[at + 1] as u16) << 8
}

#[derive(Clone, PartialEq, Debug)]
pub struct Raw {
    pub opt: Frame,
    pub dpi: Frame,
}

/// Reads, and writes that differ from what the mouse returned only in the offered settings.
pub fn allowed(f: &Frame, raw: Option<&Raw>) -> bool {
    let tail = |from: usize| (from..LEN).all(|i| i == 7 || f[i] == 0);
    if frame_with_checksum(f) != *f {
        return false;
    }
    match f[0] {
        C_ID | C_GET_OPT | C_GET_DPI | C_BATTERY | D_STATUS | D_READ => tail(1),
        D_SELECT => matches!(f[1], 0 | 5) && tail(2),
        D_LENGTH => f[1] == 0x40 && tail(2),
        C_SET_OPT => raw.is_some_and(|r| {
            f[1..7] == [0; 6]
                && (8..LEN).all(|i| {
                    let (new, old) = (f[i], r.opt[i]);
                    new == old
                        || match i {
                            O_RATE => hz_of(new).is_some(),
                            O_DEBOUNCE | O_DEBOUNCE_RF => new <= 79,
                            O_DEBOUNCE_BT => new <= 10,
                            O_FLAGS => (new ^ old) & !FLAG_RIPPLE == 0,
                            O_LOD => new <= 2,
                            O_SNAP | O_MOTION => new <= 1,
                            _ => false,
                        }
                })
        }),
        C_SET_DPI => raw.is_some_and(|r| {
            f[1] == 0
                && f[3] == r.dpi[3]
                && f[2] < r.dpi[3].min(8)
                && f[4..7] == [0; 3]
                && f[DPI_RGB..] == r.dpi[DPI_RGB..]
                && (0..8).all(|i| {
                    [DPI_X, DPI_Y].iter().all(|&o| {
                        let (new, old) = (word(f, o + i * 2), word(&r.dpi, o + i * 2));
                        new == old || ((50..=30000).contains(&new) && new % 50 == 0)
                    })
                })
        }),
        _ => false,
    }
}

fn frame_with_checksum(f: &Frame) -> Frame {
    let mut g = *f;
    g[7] = 255 - g[..7].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    g
}

pub fn parse_settings(raw: &Raw) -> Settings {
    let o = &raw.opt;
    let count = (raw.dpi[3] as usize).min(8).min(STAGES);
    let mut dpi = [0u16; STAGES];
    for i in 0..count {
        dpi[i] = word(&raw.dpi, DPI_X + i * 2);
    }
    let hz = hz_of(o[O_RATE]);
    let mut extras = BTreeMap::new();
    if o[O_LOD] <= 2 {
        extras.insert("lod".to_string(), o[O_LOD] as u16);
    }
    extras.insert("motion_sync".to_string(), (o[O_MOTION] == 1) as u16);
    extras.insert("angle_snap".to_string(), (o[O_SNAP] == 1) as u16);
    extras.insert("ripple".to_string(), (o[O_FLAGS] & FLAG_RIPPLE != 0) as u16);
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: raw.dpi[2].min(count.saturating_sub(1) as u8) + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: GEARS_MS[gear(hz.unwrap_or(1000), o[O_DEBOUNCE])],
        extras,
    }
}

/// The frames that turn what was read into `new`.
fn plan(raw: &Raw, cur: &Settings, new: &Settings) -> Result<Vec<Frame>, String> {
    let mut out = Vec::new();
    let mut t = raw.dpi;
    for i in 0..cur.dpi_count as usize {
        if new.dpi[i] != cur.dpi[i] {
            for o in [DPI_X, DPI_Y] {
                t[o + i * 2..o + i * 2 + 2].copy_from_slice(&new.dpi[i].to_le_bytes());
            }
        }
    }
    t[2] = if new.active_stage != cur.active_stage { new.active_stage - 1 } else { t[2] };
    if t != raw.dpi {
        t[0] = C_SET_DPI;
        t[1] = 0;
        t[4..8].fill(0);
        out.push(frame(&t));
    }
    let mut b = raw.opt;
    let old_hz = hz_of(raw.opt[O_RATE]).unwrap_or(1000);
    let mut hz = old_hz;
    if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
        hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        b[O_RATE] = CODE_HZ.iter().find(|c| c.1 == hz).map_or(1, |c| c.0);
    }
    // raw debounce bytes are per rate, so a rate change rewrites them for the step the mouse holds
    if hz != old_hz || new.debounce_ms != cur.debounce_ms {
        let g = if new.debounce_ms != cur.debounce_ms { GEARS_MS.iter().position(|&m| m == new.debounce_ms).ok_or("debounce tidak tersedia")? } else { gear(old_hz, raw.opt[O_DEBOUNCE]) };
        b[O_DEBOUNCE] = raw_list(hz)[g];
        b[O_DEBOUNCE_RF] = raw_list(hz)[g];
        b[O_DEBOUNCE_BT] = RAW_LOW[g];
    }
    for (k, v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(*v)) {
        match k.as_str() {
            "lod" => b[O_LOD] = *v as u8,
            "motion_sync" => b[O_MOTION] = *v as u8,
            "angle_snap" => b[O_SNAP] = *v as u8,
            "ripple" => b[O_FLAGS] = if *v != 0 { b[O_FLAGS] | FLAG_RIPPLE } else { b[O_FLAGS] & !FLAG_RIPPLE },
            _ => return Err(format!("setting {k} tidak dikenal")),
        }
    }
    if b != raw.opt {
        b[..8].fill(0);
        b[0] = C_SET_OPT;
        out.push(frame(&b));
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
pub struct AngryMiao {
    dev: Option<hid::Device>,
    receiver: bool,
    raw: Option<Raw>,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl AngryMiao {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect()
    }

    fn put(&mut self, f: &Frame) -> Result<(), String> {
        if !allowed(f, self.raw.as_ref()) {
            return Err("perintah Angry Miao tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.write(f);
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(0, f)
    }

    fn get(&mut self) -> Result<Frame, String> {
        let r = self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(0)?;
        if r.len() < LEN + 1 {
            return Err("jawaban terlalu pendek".into());
        }
        let mut out = [0u8; LEN];
        out.copy_from_slice(&r[1..=LEN]);
        Ok(out)
    }

    fn wait(&mut self, byte: usize) -> Result<(), String> {
        for _ in 0..8 {
            sleep(Duration::from_millis(100));
            self.put(&frame(&[D_STATUS]))?;
            sleep(Duration::from_millis(10));
            if self.get()?[byte] == 1 {
                return Ok(());
            }
        }
        Err("receiver 2.4 GHz tidak siap".into())
    }

    fn prepare(&mut self) -> Result<(), String> {
        self.put(&frame(&[D_SELECT, 5]))?;
        sleep(Duration::from_millis(50));
        self.wait(5)?;
        self.put(&frame(&[D_LENGTH, 0x40]))?;
        sleep(Duration::from_millis(10));
        Ok(())
    }

    /// A read request and its reply.
    fn ask(&mut self, cmd: u8) -> Result<Frame, String> {
        let f = frame(&[cmd]);
        #[cfg(test)]
        if let Some(sim) = self.sim.as_ref() {
            return sim.answer(cmd).ok_or_else(|| "tidak dijawab".to_string());
        }
        if self.receiver {
            self.prepare()?;
            self.put(&f)?;
            self.wait(0)?;
            self.put(&frame(&[D_READ]))?;
        } else {
            self.put(&f)?;
        }
        sleep(Duration::from_millis(20));
        let r = self.get()?;
        if r == f || r.iter().all(|&b| b == 0) || r[0] != cmd {
            return Err(format!("perintah 0x{cmd:02X} tidak dijawab"));
        }
        Ok(r)
    }

    fn write(&mut self, f: &Frame) -> Result<(), String> {
        #[cfg(test)]
        if self.sim.is_some() {
            return self.put(f);
        }
        if self.receiver {
            self.prepare()?;
        }
        self.put(f)?;
        sleep(Duration::from_millis(60));
        Ok(())
    }

    fn read_raw(&mut self) -> Result<Raw, String> {
        let opt = self.ask(C_GET_OPT)?;
        let dpi = self.ask(C_GET_DPI)?;
        if dpi[3] == 0 || dpi[3] > 8 {
            return Err("tabel DPI tidak valid".into());
        }
        let raw = Raw { opt, dpi };
        self.raw = Some(raw.clone());
        Ok(raw)
    }

    fn is_am30(&mut self) -> bool {
        self.ask(C_ID).is_ok_and(|r| u32::from_le_bytes([r[1], r[2], r[3], r[4]]) == DEVICE_ID)
    }

    fn publish(&self, cx: &Ctx, raw: &Raw, ev: Event) {
        let set = parse_settings(raw);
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

impl Driver for AngryMiao {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        for &pid in &present {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            // the receiver id is shared with other brands, so the name must say Angry Miao before anything is sent
            if !named(&hid::product_string(&path).unwrap_or_default()) {
                continue;
            }
            let Ok(dev) = hid::Device::open(&path) else { continue };
            (self.dev, self.receiver, self.raw) = (Some(dev), pid == 0x5007, None);
            if !self.is_am30() {
                self.release();
                continue;
            }
            self.present = present;
            let receiver = self.receiver;
            cx.update(|s| {
                s.connected = true;
                s.responding = true;
                s.cable = !receiver;
                s.mode = Some(if receiver { "2.4 GHz".into() } else { "Kabel USB".into() });
                s.error = None;
                s.unknown_model = false;
                s.firmware = Some(Firmware { name: CAPS.name.into(), receiver: String::new(), mouse: String::new(), model: "Infinity .100".into(), max_dpi: CAPS.dpi_max });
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
        self.raw = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_raw() {
            Ok(raw) => {
                self.publish(cx, &raw, Event::Changed);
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
        let r = self.ask(C_BATTERY).ok()?;
        (r[2] != 0 && r[3] <= 100).then(|| Battery { percent: Some(r[3]), charging: r[1] == 1, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &raw, Event::Reread);
        Ok(Some(parse_settings(&raw)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse_settings(&raw);
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(&CAPS, CAPS.dpi_max, &fix(new.clone()), &fix(cur.clone()))?;
        let frames = plan(&raw, &cur, &new)?;
        if frames.is_empty() {
            self.publish(cx, &raw, Event::Changed);
            return Ok(());
        }
        let mut failed = None;
        for f in &frames {
            if let Err(e) = self.write(f) {
                failed = Some(e);
                break;
            }
        }
        let got = self.read_raw();
        // every byte sent must be what the mouse now holds
        let ok = failed.is_none()
            && got.as_ref().is_ok_and(|g| frames.iter().all(|f| if f[0] == C_SET_OPT { g.opt[8..] == f[8..] } else { g.dpi[2..4] == f[2..4] && g.dpi[8..] == f[8..] }));
        if ok {
            self.publish(cx, got.as_ref().unwrap(), Event::Changed);
            return Ok(());
        }
        // put the old blocks back
        for f in &frames {
            let mut b = if f[0] == C_SET_OPT { raw.opt } else { raw.dpi };
            b[0] = f[0];
            if f[0] == C_SET_OPT {
                b[..8].fill(0);
                b[0] = C_SET_OPT;
            } else {
                b[1] = 0;
                b[4..8].fill(0);
            }
            let _ = self.write(&frame(&b));
        }
        let after = self.read_raw();
        if let Ok(r) = &after {
            self.publish(cx, r, Event::Changed);
        }
        Err(not_saved(failed, after.is_ok_and(|r| parse_settings(&r) == cur)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        pub raw: Raw,
        pub id: u32,
        pub stuck: bool,
        /// Every read fails once something was written.
        pub blind: bool,
        pub sent: usize,
    }

    impl Sim {
        pub fn answer(&self, cmd: u8) -> Option<Frame> {
            if self.blind && self.sent > 0 {
                return None;
            }
            let mut r = match cmd {
                C_GET_OPT => self.raw.opt,
                C_GET_DPI => self.raw.dpi,
                C_ID => {
                    let mut r = [0u8; LEN];
                    r[1..5].copy_from_slice(&self.id.to_le_bytes());
                    r
                }
                C_BATTERY => {
                    let mut r = [0u8; LEN];
                    (r[2], r[3]) = (1, 55);
                    r
                }
                _ => return None,
            };
            r[0] = cmd;
            Some(r)
        }
        pub fn write(&mut self, f: &Frame) {
            self.sent += 1;
            if self.stuck {
                return;
            }
            if f[0] == C_SET_OPT {
                self.raw.opt[8..].copy_from_slice(&f[8..]);
            } else if f[0] == C_SET_DPI {
                self.raw.dpi[2] = f[2];
                self.raw.dpi[8..].copy_from_slice(&f[8..]);
            }
        }
    }

    fn driver() -> AngryMiao {
        let mut opt = [0u8; LEN];
        (opt[O_RATE], opt[O_DEBOUNCE], opt[O_DEBOUNCE_RF], opt[O_DEBOUNCE_BT], opt[O_LOD], opt[30]) = (1, 4, 4, 4, 1, 0x5A);
        let mut dpi = [0u8; LEN];
        (dpi[2], dpi[3]) = (1, 4);
        for (i, d) in [800u16, 1600, 3200, 6400].iter().enumerate() {
            for o in [DPI_X, DPI_Y] {
                dpi[o + i * 2..o + i * 2 + 2].copy_from_slice(&d.to_le_bytes());
            }
            dpi[DPI_RGB + i * 3] = 0xEE;
        }
        AngryMiao { sim: Some(Sim { raw: Raw { opt, dpi }, id: DEVICE_ID, stuck: false, blind: false, sent: 0 }), ..Default::default() }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    #[test]
    fn product_name_filter() {
        assert!(named("Angry Miao Infinity") && named("AM INFINITY .100"));
        assert!(!named("2.4G Wireless Receiver") && !named(""));
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        let raw = driver().sim.unwrap().raw;
        assert!(!allowed(&frame(&[0x50, 0, 0]), Some(&raw)));
        assert!(!allowed(&frame(&[0x62, 1]), Some(&raw)));
        assert!(!allowed(&frame(&[0x05, 1]), Some(&raw)));
        let mut b = raw.opt;
        b[0] = C_SET_OPT;
        assert!(allowed(&frame(&b), Some(&raw)));
        b[30] = 1;
        assert!(!allowed(&frame(&b), Some(&raw)));
        b[30] = 0x5A;
        b[O_RATE] = 129;
        assert!(allowed(&frame(&b), Some(&raw)));
        b[O_RATE] = 128;
        assert!(!allowed(&frame(&b), Some(&raw)));
    }

    #[test]
    fn reads_applies_and_rolls_back() {
        let cx = ctx();
        let mut d = driver();
        assert!(d.is_am30());
        d.sim.as_mut().unwrap().id = 1851;
        assert!(!d.is_am30());
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.debounce_ms, s.rate_idx), (4, 2, 15, 4));
        assert_eq!(cx.state().battery.unwrap().percent, Some(55));
        s.dpi[0] = 1000;
        s.active_stage = 3;
        s.rate_idx = 6;
        s.extras.insert("motion_sync".into(), 1);
        d.apply_settings(&cx, s.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        // 4000 Hz rewrites the debounce bytes for the same step
        assert_eq!((sim.raw.opt[O_RATE], sim.raw.opt[O_DEBOUNCE], sim.raw.opt[O_DEBOUNCE_BT], sim.raw.opt[O_MOTION]), (130, 15, 4, 1));
        assert_eq!((word(&sim.raw.dpi, DPI_Y), sim.raw.dpi[2], sim.raw.dpi[DPI_RGB], sim.raw.opt[30]), (1000, 2, 0xEE, 0x5A));
        // and 8000 Hz (OpenMouse: seen on the real mouse), its own table again
        s.rate_idx = 7;
        d.apply_settings(&cx, s.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!((sim.raw.opt[O_RATE], sim.raw.opt[O_DEBOUNCE], sim.raw.opt[O_DEBOUNCE_RF], sim.raw.opt[O_DEBOUNCE_BT]), (129, 31, 31, 4));
        let n = sim.sent;
        d.apply_settings(&cx, cx.state().settings.unwrap()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().sent, n);
        d.sim.as_mut().unwrap().stuck = true;
        s.debounce_ms = 0;
        assert!(d.apply_settings(&cx, s).is_err());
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
        (sim.stuck, sim.blind, sim.sent) = (false, true, 0);
        // the first read of apply must work: the mouse goes quiet after the first write
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
        assert_eq!(word(&d.sim.as_ref().unwrap().raw.dpi, DPI_X), 800);
    }

    /// Behind the code that talks to Windows (see `gearhub`).
    #[test]
    fn answers_through_windows() {
        use crate::driver::gearhub::tests::line;
        use crate::replay::{col, feature_mouse, whole_app};
        for (pid, receiver) in [(0x402A, false), (0x5007, true)] {
            let mut s = driver().sim.take().unwrap();
            let mouse = move |f: &Frame| {
                let a = s.answer(f[0]);
                if a.is_none() {
                    s.write(f);
                }
                a
            };
            let _m = feature_mouse(VID, pid, "Angry Miao Infinity", &[col(PAGE, USAGE, 0, 0, 65)], line(receiver, mouse));
            let (was, now) = whole_app(|s| s.dpi[0] = 900);
            assert_eq!((was.settings.unwrap().dpi[0], was.firmware.unwrap().model.as_str()), (800, "Infinity .100"));
            assert_eq!(now.settings.unwrap().dpi[0], 900, "{pid:04X}");
        }
    }
}
