// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/rapoo/index.ts, src/rapoo/vt2.ts, src/drivers/rapoo/vt2-hid.ts
//! Rapoo VT2 (wired 0x4622, 2.4 GHz receiver 0x1422), VID 0x24AE, configured by Rapoo's AHUB web app. Protocol from
//! OpenMouse's port of it (docs/rapoo-protocol.md); OpenMouse tested a physical VT2 over the cable and the receiver.
//! Nothing here was tested on a real mouse, so `verified: false`.
//!
//! The VT9 Pro (0x1205 / 0x4405) is NOT in this driver: its answers travel through GET_REPORT(Input), which `hid.rs`
//! does not offer (it needs a `Device::get_input(id)` with `HidD_GetInputReport`); see docs/rapoo-protocol.md.
//!
//! - transport: vendor collection usage page 0xFF00, usage 2. A request is output report 0x06 (`link, cmd, len, addr u32
//!   LE, data`; link 0xFF wired / 0xA5 receiver; cmd 0xA4 read, 0xA5 write); the answer is feature report 0x08
//!   (`status, .., .., .., data`; status 1 = ok, 2 = busy, so it is read again after a pause).
//! - identify (read-only): the active profile register (0x010C, must be < 8) and a DPI table that decodes (seven stages
//!   of 50..26000, highest enabled stage, active stage inside it), else the device is left alone.
//! - registers of profile `p` (base = 0x400 * p): 0x880 polling code, 0x885 Motion Sync, 0x888 / 0x8C8 seven X / Y DPI
//!   words (+14 highest enabled stage, +16 active stage), 0x8C0 press debounce, 0x8C3 flags (bit 0 = angle snap OFF,
//!   bit 1 = ripple OFF), 0x8C4 signed sensor angle. Settings are written straight into the mouse's EEPROM by the
//!   protocol; there is no separate store command.
//!
//! Sent: register reads, and single writes of the registers above, each read back and rolled back. Never: the profile
//! register (0x010C), sleep, the stage count, buttons, macros, firmware, 8000 Hz (a mouse already at 8000 Hz keeps it).
//! VID 0x24AE is Rapoo's for every product: `family` claims only (0x24AE, 0xFF00) and only a collection of usage 2.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::Duration;

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x24AE;
const PAGE: u16 = 0xFF00;
const USAGE: u16 = 0x0002;
const OUT_ID: u8 = 0x06;
const IN_ID: u8 = 0x07;
const FEATURE_ID: u8 = 0x08;
const LINK_WIRED: u8 = 0xFF;
const LINK_RECEIVER: u8 = 0xA5;
const CMD_READ: u8 = 0xA4;
const CMD_WRITE: u8 = 0xA5;
const ACTIVE_PROFILE: u32 = 0x010C;
const PROFILES: u8 = 8;
const STRIDE: u32 = 0x400;
const R_PERF: u32 = 0x880;
const R_MOTION: u32 = 0x885;
const R_DPI_X: u32 = 0x888;
const R_ACTIVE: u32 = 0x898;
const R_TIMING: u32 = 0x8C0;
const R_FLAGS: u32 = 0x8C3;
const R_ANGLE: u32 = 0x8C4;
const R_DPI_Y: u32 = 0x8C8;
const STAGE_MAX: usize = 7;
const KEEP: u8 = 0;
const FLAG_SNAP_OFF: u8 = 1;
const FLAG_RIPPLE_OFF: u8 = 2;
const HEADER: usize = 7;
const TRIES: usize = 5;

/// code -> Hz (the vendor driver's table); the window list stops at 4000.
const CODE_HZ: [(u8, u16); 7] = [(0x08, 125), (0x04, 250), (0x02, 500), (0x01, 1000), (0x84, 2000), (0x82, 4000), (0x81, 8000)];
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const DEBOUNCE: [u8; 25] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 26, 28, 30, 32];

/// (pid, model, receiver)
const DEVICES: &[(u16, &str, bool)] = &[(0x4622, "Rapoo VT2", false), (0x1422, "Rapoo VT2", true)];
const USB_IDS: [(u16, u16); 2] = [(VID, 0x4622), (VID, 0x1422)];
const FAMILY: [(u16, u16); 1] = [(VID, PAGE)];

static EXTRAS: [Extra; 4] = [
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "angle_tune", label: "Angle tuning", options: &[] },
];

const fn caps(name: &'static str, models: &'static [&'static str], extras: &'static [Extra]) -> Caps {
    Caps {
        id: "rapoo-vt2",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: 26000,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 32,
        debounce_opts: &DEBOUNCE,
        dpi_ranges: &[],
        max_stages: STAGE_MAX as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        // a model in no list has an unknown sensor: its DPI is shown, never written
        onboard: Onboard { dpi_readonly: models.is_empty(), ..super::NO_ONBOARD },
        official_app: Some("Rapoo AHUB"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps("Rapoo VT2", &["Rapoo VT2"], &EXTRAS);
/// A Rapoo mouse answering the VT2 register protocol whose id is in no list: DPI, polling and debounce only.
pub static CAPS_BASIC: Caps = caps("Rapoo (model belum dikenal)", &[], &[]);

// ---------- codec ----------

/// The report data of output 0x06 for a read of `len` bytes at `addr` (header only).
pub fn read_frame(link: u8, addr: u32, len: u8) -> Vec<u8> {
    let mut f = vec![link, CMD_READ, len];
    f.extend(addr.to_le_bytes());
    f
}

pub fn write_frame(link: u8, addr: u32, data: &[u8]) -> Vec<u8> {
    let mut f = vec![link, CMD_WRITE, data.len() as u8];
    f.extend(addr.to_le_bytes());
    f.extend_from_slice(data);
    f
}

/// Data of a feature-report-8 answer: status 1, then `len` bytes after the 4-byte header (a leading 0x08 is accepted).
pub fn feature_data(r: &[u8], len: usize) -> Option<Vec<u8>> {
    let r = if r.first() == Some(&FEATURE_ID) { &r[1..] } else { r };
    (r.first() == Some(&1) && r.len() >= 4 + len).then(|| r[4..4 + len].to_vec())
}

pub fn hz_of(code: u8) -> Option<u16> {
    CODE_HZ.iter().find(|c| c.0 == code).map(|c| c.1)
}

fn code_of(hz: u16) -> Option<u8> {
    CODE_HZ.iter().find(|c| c.1 == hz).map(|c| c.0)
}

/// Which registers a profile `p` may touch.
fn offsets(addr: u32) -> Option<(u8, u32)> {
    let p = (addr.checked_sub(R_PERF)? / STRIDE) as u8;
    (p < PROFILES).then(|| (p, addr - p as u32 * STRIDE))
}

/// What may be sent. Reads: the active-profile register and the settings registers of any profile (<= 17 bytes).
/// Writes: one polling code (never 8000 Hz unless `keep_8k`), Motion Sync 0/1, one DPI word of the seven X / Y stages
/// (50..26000, multiples of 50), the active stage (< 7), the press-debounce byte (an offered value), the flag byte
/// (only bits 0 and 1 differ from `flags`) and the angle byte (-30..30). The profile register is never written.
pub fn allowed(f: &[u8], keep_8k: bool, flags: u8) -> bool {
    if f.len() < HEADER || !(f[0] == LINK_WIRED || f[0] == LINK_RECEIVER) {
        return false;
    }
    let addr = u32::from_le_bytes([f[3], f[4], f[5], f[6]]);
    let n = f[2] as usize;
    match f[1] {
        CMD_READ => f.len() == HEADER && n >= 1 && n <= 17 && (addr == ACTIVE_PROFILE || offsets(addr).is_some_and(|(_, o)| (R_PERF..=R_DPI_Y + 14).contains(&o) && o + n as u32 <= R_DPI_Y + 16)),
        CMD_WRITE => {
            if f.len() != HEADER + n || n == 0 {
                return false;
            }
            let d = &f[HEADER..];
            let Some((_, o)) = offsets(addr) else { return false };
            let dpi_word = |base: u32| n == 2 && o >= base && o < base + 14 && (o - base) % 2 == 0 && {
                let v = d[0] as u16 | (d[1] as u16) << 8;
                (50..=26000).contains(&v) && v % 50 == 0
            };
            match o {
                R_PERF => n == 1 && code_of(hz_of(d[0]).unwrap_or(0)).is_some() && (hz_of(d[0]) != Some(8000) || keep_8k),
                R_MOTION => n == 1 && d[0] <= 1,
                R_ACTIVE => n == 1 && d[0] < STAGE_MAX as u8,
                R_TIMING => n == 1 && DEBOUNCE.contains(&d[0]),
                R_FLAGS => n == 1 && d[0] & !3 == flags & !3,
                R_ANGLE => n == 1 && (-30..=30).contains(&(d[0] as i8)),
                _ => dpi_word(R_DPI_X) || dpi_word(R_DPI_Y),
            }
        }
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Regs {
    pub profile: u8,
    pub perf: Vec<u8>,
    pub x: Vec<u8>,
    pub y: Vec<u8>,
    pub timing: Vec<u8>,
}

impl Regs {
    pub fn base(&self) -> u32 {
        self.profile as u32 * STRIDE
    }
    pub fn count(&self) -> usize {
        self.x[14] as usize + 1
    }
    pub fn active(&self) -> u8 {
        self.x[16]
    }
    pub fn hz(&self) -> Option<u16> {
        hz_of(self.perf[0])
    }
    fn word(b: &[u8], s: usize) -> u16 {
        b[s * 2] as u16 | (b[s * 2 + 1] as u16) << 8
    }
    pub fn stage(&self, s: usize) -> (u16, u16) {
        (Self::word(&self.x, s), Self::word(&self.y, s))
    }
}

/// `decodeRapooVt2Dpi` validation: the stage count and the active stage fit, every enabled DPI is 50..26000.
pub fn valid_dpi(x: &[u8], y: &[u8]) -> bool {
    if x.len() < 17 || y.len() < 14 {
        return false;
    }
    let count = x[14] as usize + 1;
    if count > STAGE_MAX || x[16] as usize >= count {
        return false;
    }
    (0..count).all(|s| [Regs::word(x, s), Regs::word(y, s)].iter().all(|d| (50..=26000).contains(d)))
}

pub fn parse_settings(r: &Regs, basic: bool) -> Settings {
    let mut dpi = [0u16; STAGES];
    for s in 0..r.count() {
        dpi[s] = r.stage(s).0;
    }
    let mut extras = BTreeMap::new();
    if !basic {
        extras.insert("motion_sync".to_string(), (r.perf.get(5).copied().unwrap_or(0) != 0) as u16);
        extras.insert("angle_snap".to_string(), (r.timing[3] & FLAG_SNAP_OFF == 0) as u16);
        extras.insert("ripple".to_string(), (r.timing[3] & FLAG_RIPPLE_OFF == 0) as u16);
        extras.insert("angle_tune".to_string(), r.timing[4] as i8 as i16 as u16);
    }
    Settings {
        rate_idx: r.hz().and_then(|h| RATES.iter().position(|&x| x == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: r.count() as u8,
        active_stage: r.active() + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: r.timing[0],
        extras,
    }
}

/// One register change: address, bytes now, bytes wanted.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub addr: u32,
    pub prev: Vec<u8>,
    pub next: Vec<u8>,
}

/// The register writes that turn `r` into `new`.
pub fn plan(r: &Regs, new: &Settings, basic: bool) -> Result<Vec<Change>, String> {
    let b = r.base();
    let mut out = Vec::new();
    let mut put = |addr: u32, prev: &[u8], next: Vec<u8>| {
        if prev != next.as_slice() {
            out.push(Change { addr, prev: prev.to_vec(), next });
        }
    };
    for s in 0..r.count() {
        let want = new.dpi[s];
        let (x, y) = r.stage(s);
        if !basic && (want != x || want != y) {
            let w = want.to_le_bytes().to_vec();
            put(b + R_DPI_X + s as u32 * 2, &r.x[s * 2..s * 2 + 2], w.clone());
            put(b + R_DPI_Y + s as u32 * 2, &r.y[s * 2..s * 2 + 2], w);
        }
    }
    if new.active_stage as usize > r.count() || new.active_stage == 0 {
        return Err("stage aktif tidak valid".into());
    }
    put(b + R_ACTIVE, &[r.active()], vec![new.active_stage - 1]);
    if new.rate_idx != KEEP {
        let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        put(b + R_PERF, &r.perf[..1], vec![code_of(hz).ok_or("polling rate tidak valid")?]);
    }
    put(b + R_TIMING, &r.timing[..1], vec![new.debounce_ms]);
    let mut flags = r.timing[3];
    for (k, v) in &new.extras {
        match (k.as_str(), basic) {
            ("motion_sync", false) => put(b + R_MOTION, &r.perf[5..6], vec![(*v != 0) as u8]),
            ("angle_snap", false) => flags = if *v != 0 { flags & !FLAG_SNAP_OFF } else { flags | FLAG_SNAP_OFF },
            ("ripple", false) => flags = if *v != 0 { flags & !FLAG_RIPPLE_OFF } else { flags | FLAG_RIPPLE_OFF },
            ("angle_tune", false) => put(b + R_ANGLE, &r.timing[4..5], vec![*v as i16 as i8 as u8]),
            _ => return Err(format!("setting {k} tidak dikenal")),
        }
    }
    put(b + R_FLAGS, &r.timing[3..4], vec![flags]);
    Ok(out)
}

// ---------- driver ----------

pub struct Rapoo {
    dev: Option<hid::Device>,
    pid: u16,
    link: u8,
    known: bool,
    keep_8k: bool,
    flags: u8,
    battery: Option<Battery>,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Rapoo {
    fn default() -> Self {
        Rapoo { dev: None, pid: 0, link: LINK_WIRED, known: true, keep_8k: false, flags: 0, battery: None, present: Vec::new(), #[cfg(test)] sim: None }
    }
}

impl Rapoo {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect();
        out.extend(super::unlisted(VID, PAGE));
        out
    }

    /// One request and its feature-report answer (retried while busy); `len` data bytes expected.
    fn exchange(&mut self, f: &[u8], len: usize) -> Result<Vec<u8>, String> {
        if !allowed(f, self.keep_8k, self.flags) {
            return Err("perintah Rapoo tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.exchange(f, len).ok_or_else(|| "Rapoo tidak menjawab".to_string());
        }
        let wireless = self.link == LINK_RECEIVER;
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.write_report(OUT_ID, f)?;
        for attempt in 0..TRIES {
            sleep(Duration::from_millis(if attempt > 0 { 100 } else if wireless { 10 } else { 1 }));
            if let Ok(r) = dev.get_feature(FEATURE_ID) {
                if let Some(d) = feature_data(&r, len) {
                    return Ok(d);
                }
            }
        }
        Err("Rapoo tidak mengembalikan feature report yang sah".into())
    }

    fn read(&mut self, addr: u32, len: usize) -> Result<Vec<u8>, String> {
        let f = read_frame(self.link, addr, len as u8);
        self.exchange(&f, len)
    }

    /// A write, checked by a read of the same register.
    fn write(&mut self, addr: u32, data: &[u8]) -> Result<(), String> {
        let f = write_frame(self.link, addr, data);
        self.exchange(&f, 0)?;
        if self.read(addr, data.len())? == data {
            Ok(())
        } else {
            Err(format!("tulis Rapoo tidak terverifikasi di 0x{addr:X}"))
        }
    }

    fn regs(&mut self) -> Result<Regs, String> {
        let profile = self.read(ACTIVE_PROFILE, 1)?[0];
        if profile >= PROFILES {
            return Err(format!("profil Rapoo tidak valid: {profile}"));
        }
        let b = profile as u32 * STRIDE;
        let perf = self.read(b + R_PERF, 6)?;
        let x = self.read(b + R_DPI_X, 17)?;
        let y = self.read(b + R_DPI_Y, 14)?;
        if !valid_dpi(&x, &y) {
            return Err("tabel DPI Rapoo tidak valid".into());
        }
        let timing = self.read(b + R_TIMING, 5)?;
        if self.read(ACTIVE_PROFILE, 1)?[0] != profile {
            return Err("profil Rapoo berganti saat dibaca".into());
        }
        self.keep_8k = hz_of(perf[0]) == Some(8000);
        self.flags = timing[3];
        Ok(Regs { profile, perf, x, y, timing })
    }

    fn publish(&self, cx: &Ctx, r: &Regs, ev: Event) {
        let set = parse_settings(r, !self.known);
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

    fn open(&mut self, pid: u16) -> Result<bool, String> {
        let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { return Ok(false) };
        let dev = hid::Device::open(&path).map_err(|e| format!("gagal membuka Rapoo: {e}"))?;
        self.dev = Some(dev);
        let def = DEVICES.iter().find(|d| d.0 == pid);
        self.pid = pid;
        self.known = def.is_some();
        self.link = if def.is_some_and(|d| d.2) { LINK_RECEIVER } else { LINK_WIRED };
        // read-only identify: the profile register and a decodable DPI table; an unknown id tries both links
        let links: Vec<u8> = if self.known { vec![self.link] } else { vec![LINK_WIRED, LINK_RECEIVER] };
        for l in links {
            self.link = l;
            if self.regs().is_ok() {
                return Ok(true);
            }
        }
        self.release();
        Ok(false)
    }
}

impl Driver for Rapoo {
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
                Ok(true) => {
                    self.present = present;
                    let (known, wireless) = (self.known, self.link == LINK_RECEIVER);
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = !wireless;
                        s.mode = Some(if wireless { "2.4 GHz".into() } else { "Kabel USB".into() });
                        s.error = None;
                        s.unknown_model = !known;
                        s.firmware = Some(Firmware { name: "Rapoo".into(), receiver: String::new(), mouse: String::new(), model: if known { "VT2".into() } else { "Rapoo".into() }, max_dpi: 26000 });
                    });
                    return Connect::Ok;
                }
                Ok(false) => {}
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
        match self.regs() {
            Ok(r) => {
                self.publish(cx, &r, Event::Changed);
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

    /// The percentage the mouse last sent in input report 0x07 (byte 7 of its data), seen in `pump`.
    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        self.battery.clone().map(|b| Battery { charging: false, ..b })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let r = self.regs().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &r, Event::Reread);
        Ok(Some(parse_settings(&r, !self.known)))
    }

    fn pump(&mut self, cx: &Ctx) {
        let Some(dev) = self.dev.as_mut() else { return };
        let mut buf = [0u8; 80];
        let mut got = None;
        while dev.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {
            if buf[0] == IN_ID && buf[8] <= 100 {
                got = Some(buf[8]);
            }
        }
        if let Some(p) = got {
            let b = Battery { percent: Some(p), ..Battery::now() };
            self.battery = Some(b.clone());
            cx.update(|s| s.battery = Some(Battery { charging: s.cable, ..b }));
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.regs().map_err(|e| format!("baca setting gagal: {e}"))?;
        let basic = !self.known;
        let shown = parse_settings(&cur, basic);
        let caps = self.caps();
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(caps, caps.dpi_max, &fix(new.clone()), &fix(shown))?;
        let changes = plan(&cur, &new, basic)?;
        if changes.is_empty() {
            self.publish(cx, &cur, Event::Changed);
            return Ok(());
        }
        let mut done: Vec<&Change> = Vec::new();
        let mut failed = None;
        for c in &changes {
            done.push(c);
            if let Err(e) = self.write(c.addr, &c.next) {
                failed = Some(e);
                break;
            }
            if offsets(c.addr).is_some_and(|(_, o)| o == R_FLAGS) {
                self.flags = c.next[0];
            }
        }
        if let Some(e) = failed {
            self.flags = cur.timing[3];
            for c in done.iter().rev() {
                if self.read(c.addr, c.prev.len()).is_ok_and(|now| now != c.prev) {
                    let _ = self.write(c.addr, &c.prev);
                }
            }
            if let Ok(r) = self.regs() {
                self.publish(cx, &r, Event::Changed);
            }
            return Err(format!("{e}; dikembalikan"));
        }
        let r = self.regs().map_err(|e| format!("read-back gagal: {e}"))?;
        self.publish(cx, &r, Event::Changed);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// A mouse with a register memory; `stuck` ignores writes.
    pub struct Sim {
        pub mem: HashMap<u32, u8>,
        pub stuck: bool,
        pub writes: Vec<(u32, Vec<u8>)>,
    }

    impl Sim {
        pub fn exchange(&mut self, f: &[u8], len: usize) -> Option<Vec<u8>> {
            let addr = u32::from_le_bytes([f[3], f[4], f[5], f[6]]);
            if f[1] == CMD_WRITE {
                self.writes.push((addr, f[HEADER..].to_vec()));
                if !self.stuck {
                    for (i, b) in f[HEADER..].iter().enumerate() {
                        self.mem.insert(addr + i as u32, *b);
                    }
                }
                return Some(vec![]);
            }
            Some((0..len as u32).map(|i| self.mem.get(&(addr + i)).copied().unwrap_or(0)).collect())
        }
        pub fn set(&mut self, addr: u32, d: &[u8]) {
            for (i, b) in d.iter().enumerate() {
                self.mem.insert(addr + i as u32, *b);
            }
        }
    }

    /// Profile 1 active: 1000 Hz, motion sync on, three stages 800/1600/3200, stage 2 active, debounce 4, angle 5.
    pub fn sim() -> Sim {
        let mut s = Sim { mem: HashMap::new(), stuck: false, writes: vec![] };
        s.set(ACTIVE_PROFILE, &[1]);
        let b = STRIDE;
        s.set(b + R_PERF, &[0x01, 0, 0x01, 0xFF, 0, 1]);
        let mut x = vec![0u8; 17];
        let mut y = vec![0u8; 14];
        for (i, d) in [800u16, 1600, 3200].iter().enumerate() {
            x[i * 2..i * 2 + 2].copy_from_slice(&d.to_le_bytes());
            y[i * 2..i * 2 + 2].copy_from_slice(&d.to_le_bytes());
        }
        x[14] = 2;
        x[16] = 1;
        s.set(b + R_DPI_X, &x);
        s.set(b + R_DPI_Y, &y);
        s.set(b + R_TIMING, &[4, 4, 120, 0, 5]);
        s
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver() -> Rapoo {
        Rapoo { link: LINK_RECEIVER, sim: Some(sim()), ..Default::default() }
    }

    #[test]
    fn frames_match_openmouse() {
        assert_eq!(read_frame(LINK_RECEIVER, 0x010C, 1), vec![0xA5, 0xA4, 1, 0x0C, 0x01, 0, 0]);
        assert_eq!(write_frame(LINK_WIRED, 0x0C80, &[0x02]), vec![0xFF, 0xA5, 1, 0x80, 0x0C, 0, 0, 2]);
        assert_eq!(feature_data(&[8, 1, 0, 0, 0, 9, 8], 2), Some(vec![9, 8]));
        assert_eq!(feature_data(&[1, 0, 0, 0, 9, 8], 2), Some(vec![9, 8]));
        assert_eq!(feature_data(&[8, 2, 0, 0, 0, 9, 8], 2), None);
        assert_eq!(feature_data(&[8, 1, 0, 0, 0, 9], 2), None);
        assert_eq!(hz_of(0x82), Some(4000));
        assert_eq!(hz_of(0x77), None);
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        let w = |a: u32, d: &[u8]| write_frame(LINK_WIRED, a, d);
        let (b, flags) = (0u32, 0u8);
        assert!(allowed(&read_frame(LINK_WIRED, ACTIVE_PROFILE, 1), false, flags));
        assert!(allowed(&read_frame(LINK_WIRED, b + R_DPI_X, 17), false, flags));
        assert!(!allowed(&read_frame(LINK_WIRED, 0x0000, 4), false, flags));
        assert!(allowed(&w(R_DPI_X + 4, &1600u16.to_le_bytes()), false, flags));
        assert!(allowed(&w(STRIDE * 3 + R_DPI_Y + 12, &26000u16.to_le_bytes()), false, flags));
        assert!(!allowed(&w(R_DPI_X + 14, &1600u16.to_le_bytes()), false, flags));
        assert!(!allowed(&w(R_DPI_X, &26050u16.to_le_bytes()), false, flags));
        assert!(!allowed(&w(R_DPI_X, &1625u16.to_le_bytes()), false, flags));
        // the profile register, the stage count byte, sleep, a polling code of 8000 Hz
        assert!(!allowed(&w(ACTIVE_PROFILE, &[2]), false, flags));
        assert!(!allowed(&w(R_DPI_X + 14, &[3]), false, flags));
        assert!(!allowed(&w(R_TIMING + 2, &[10]), false, flags));
        assert!(!allowed(&w(R_PERF, &[0x81]), false, flags));
        assert!(allowed(&w(R_PERF, &[0x81]), true, flags));
        assert!(allowed(&w(R_PERF, &[0x82]), false, flags));
        assert!(!allowed(&w(R_PERF, &[0x33]), false, flags));
        // debounce values the vendor table does not offer, flag bits other than 0 and 1, an angle beyond 30
        assert!(allowed(&w(R_TIMING, &[18]), false, flags));
        assert!(!allowed(&w(R_TIMING, &[17]), false, flags));
        assert!(allowed(&w(R_FLAGS, &[3]), false, 0));
        assert!(!allowed(&w(R_FLAGS, &[0x13]), false, 0));
        assert!(allowed(&w(R_ANGLE, &[0xE2]), false, flags));
        assert!(!allowed(&w(R_ANGLE, &[31]), false, flags));
        assert!(!allowed(&[0x00, CMD_READ, 1, 0, 0, 0, 0], false, 0));
    }

    #[test]
    fn an_unknown_model_keeps_its_dpi() {
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let mut d = driver();
        let r = d.regs().unwrap();
        let mut s = parse_settings(&r, true);
        s.dpi[0] = 1200;
        assert!(plan(&r, &s, true).unwrap().is_empty());
        assert!(!plan(&r, &s, false).unwrap().is_empty());
    }

    #[test]
    fn reads_settings_and_applies_changes() {
        let cx = ctx();
        let mut d = driver();
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.debounce_ms), (3, 2, 4, 4));
        assert_eq!((s.dpi[0], s.dpi[2]), (800, 3200));
        assert_eq!(s.extras["motion_sync"], 1);
        assert_eq!(s.extras["angle_snap"], 1);
        assert_eq!(s.extras["angle_tune"], 5);
        s.dpi[0] = 1200;
        s.active_stage = 3;
        s.rate_idx = 5;
        s.debounce_ms = 8;
        s.extras.insert("ripple".into(), 0);
        s.extras.insert("angle_snap".into(), 0);
        s.extras.insert("angle_tune".into(), (-7i16) as u16);
        s.extras.insert("motion_sync".into(), 0);
        d.apply_settings(&cx, s).unwrap();
        let sim = d.sim.as_ref().unwrap();
        let b = STRIDE;
        assert_eq!(sim.mem[&(b + R_DPI_X)], 1200u16.to_le_bytes()[0]);
        assert_eq!(sim.mem[&(b + R_DPI_Y)], 1200u16.to_le_bytes()[0]);
        assert_eq!((sim.mem[&(b + R_ACTIVE)], sim.mem[&(b + R_PERF)], sim.mem[&(b + R_TIMING)]), (2, 0x84, 8));
        assert_eq!(sim.mem[&(b + R_FLAGS)], 3);
        assert_eq!(sim.mem[&(b + R_ANGLE)] as i8, -7);
        assert_eq!(sim.mem[&(b + R_MOTION)], 0);
        // the profile register and the stage count were never written
        assert!(sim.writes.iter().all(|(a, _)| *a != ACTIVE_PROFILE && *a != b + R_DPI_X + 14));
        let st = cx.state().settings.unwrap();
        assert_eq!((st.dpi[0], st.active_stage, st.rate_idx, st.debounce_ms), (1200, 3, 5, 8));
        assert_eq!(st.extras["ripple"], 0);
        // nothing changed: nothing written
        let n = d.sim.as_ref().unwrap().writes.len();
        d.apply_settings(&cx, st).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().writes.len(), n);
    }

    #[test]
    fn failed_write_is_rolled_back() {
        let cx = ctx();
        let mut d = driver();
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 2400;
        d.sim.as_mut().unwrap().stuck = true;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("dikembalikan"));
        let sim = d.sim.as_ref().unwrap();
        assert_eq!(sim.mem[&(STRIDE + R_DPI_X + 2)], 1600u16.to_le_bytes()[0]);
    }

    #[test]
    fn a_mouse_at_8000_hz_keeps_it_and_bad_tables_are_refused() {
        let cx = ctx();
        let mut d = driver();
        d.sim.as_mut().unwrap().set(STRIDE + R_PERF, &[0x81]);
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!(s.rate_idx, KEEP);
        s.debounce_ms = 6;
        d.apply_settings(&cx, s).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().mem[&(STRIDE + R_PERF)], 0x81);
        // an invalid DPI table (stage count 9) is not a Rapoo
        d.sim.as_mut().unwrap().set(STRIDE + R_DPI_X + 14, &[8]);
        assert!(d.regs().is_err());
        let mut x = vec![0u8; 17];
        x[14] = 0;
        assert!(!valid_dpi(&x, &[0u8; 14]));
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS.verified && !CAPS_BASIC.buttons && !CAPS_BASIC.macros && CAPS_BASIC.extras.is_empty());
        assert!(!CAPS.rates_hz.contains(&8000) && CAPS.debounce_opts.contains(&32));
        assert_eq!(CAPS.usb_ids.len(), DEVICES.len());
        assert_eq!(Rapoo::default().family(), &[(0x24AE, 0xFF00)]);
    }
}
