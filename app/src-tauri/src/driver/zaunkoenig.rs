// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/zaunkoenig/index.ts, src/drivers/zaunkoenig/hid.ts
//! Zaunkoenig M3K / M2K (wired, VID 0x0483 STMicroelectronics, PID 0xA462 / 0xA3CF), configured in the browser by
//! the public Zaunkoenfigurator. Protocol from OpenMouse's port of that page (docs/zaunkoenig-protocol.md); not tested
//! on a real mouse, so both models are `verified: false`.
//!
//! - transport: vendor collection on usage page 0xFF00 that carries FEATURE reports 2 and 3.
//! - identify (read-only): feature report 2 = firmware string; it must contain "parawizard new v0.8" (the page's own
//!   minimum), else the mouse is left alone.
//! - settings: one 16-bit little-endian word in feature report 3: bits 0..8 DPI / step - 1, 9..10 LOD, 11..12 polling
//!   interval code (0 = 8000, 1 = 4000, 2 = 2000, 3 = 1000 Hz), 13 USB High-speed, 14 angle snapping, 15 primary
//!   button right. A write is `[lo, hi, 0, 0]`; the second word 0x0000 = apply (0xFFFF would be factory reset).
//!
//! Sent: GET feature 2 / 3, SET feature 3 with control word 0. Never: the factory-reset sentinel, 8000 Hz, a switch of
//! the USB speed (the mouse re-enumerates; at Full-speed only 1000 Hz is offered), the primary-button bit (kept as read).
//! VID 0x0483 is STMicroelectronics' and used by many unrelated devices, so there is no `family()`: only the two ids.

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x0483;
const PID_M3K: u16 = 0xA462;
const PID_M2K: u16 = 0xA3CF;
const PAGE: u16 = 0xFF00;
const RID_VERSION: u8 = 2;
const RID_CONFIG: u8 = 3;
const FIRMWARE_MARKER: &str = "parawizard new v0.8";
const MODE_CABLE: &str = "Kabel USB";

/// The polling rates offered (8000 Hz never), in `rate_idx` order.
const RATES: [u16; 3] = [1000, 2000, 4000];
/// Interval code -> Hz (the word's bits 11..12).
const CODE_HZ: [u16; 4] = [8000, 4000, 2000, 1000];

const BIT_HIGH_SPEED: u16 = 0x2000;
const BIT_ANGLE_SNAP: u16 = 0x4000;
const BIT_PRIMARY_RIGHT: u16 = 0x8000;

const KEEP: u8 = 0;

/// One model: DPI step and limit, LOD choices and how they are coded.
pub struct Model {
    caps: &'static Caps,
    pid: u16,
    name: &'static str,
    step: u16,
    max: u16,
    /// LOD millimetres the model takes.
    lods: &'static [u16],
    /// The raw LOD code is mm - 1 on the M3K and mm on the M2K.
    lod_offset: u16,
}

const LOD_M3K: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm"), (3, "3 mm")];
const LOD_M2K: &[(u16, &str)] = &[(2, "2 mm"), (3, "3 mm")];
static EXTRAS_M3K: [Extra; 2] =
    [Extra { key: "lod", label: "Lift-off distance", options: LOD_M3K }, Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE }];
static EXTRAS_M2K: [Extra; 2] =
    [Extra { key: "lod", label: "Lift-off distance", options: LOD_M2K }, Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE }];

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], step: u16, max: u16, extras: &'static [Extra], usb: &'static [(u16, u16)]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: step,
        dpi_max: max,
        dpi_step: step,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        // one DPI value, no stages
        max_stages: 1,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        // the configurator is a web page: nothing to wait for on the PC
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: usb,
    }
}

pub static CAPS_M3K: Caps = caps("zaunkoenig-m3k", "Zaunkoenig M3K", &["Zaunkoenig M3K"], 50, 20000, &EXTRAS_M3K, &[(VID, PID_M3K)]);
pub static CAPS_M2K: Caps = caps("zaunkoenig-m2k", "Zaunkoenig M2K", &["Zaunkoenig M2K"], 100, 12000, &EXTRAS_M2K, &[(VID, PID_M2K)]);

pub static M3K: Model = Model { caps: &CAPS_M3K, pid: PID_M3K, name: "Zaunkoenig M3K", step: 50, max: 20000, lods: &[1, 2, 3], lod_offset: 1 };
pub static M2K: Model = Model { caps: &CAPS_M2K, pid: PID_M2K, name: "Zaunkoenig M2K", step: 100, max: 12000, lods: &[2, 3], lod_offset: 0 };

/// The decoded config word.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Word(pub u16);

impl Word {
    fn high_speed(self) -> bool {
        self.0 & BIT_HIGH_SPEED != 0
    }
    fn code(self) -> usize {
        ((self.0 >> 11) & 3) as usize
    }
    /// Effective polling: Full-speed always reports at 1000 Hz.
    fn hz(self) -> u16 {
        if self.high_speed() { CODE_HZ[self.code()] } else { 1000 }
    }
}

impl Model {
    fn dpi(&self, w: Word) -> u16 {
        ((w.0 & 0x01FF) + 1) * self.step
    }
    fn lod(&self, w: Word) -> Option<u16> {
        let mm = ((w.0 >> 9) & 3) + self.lod_offset;
        self.lods.contains(&mm).then_some(mm)
    }
    /// A word this model reports and takes: DPI in range, a known LOD.
    fn valid(&self, w: Word) -> bool {
        self.dpi(w) <= self.max && self.lod(w).is_some()
    }

    pub fn parse(&self, w: Word) -> Settings {
        let mut dpi = [0u16; STAGES];
        dpi[0] = self.dpi(w);
        let mut extras = std::collections::BTreeMap::new();
        if let Some(l) = self.lod(w) {
            extras.insert("lod".to_string(), l);
        }
        extras.insert("angle_snap".to_string(), (w.0 & BIT_ANGLE_SNAP != 0) as u16);
        Settings {
            rate_idx: RATES.iter().position(|&r| r == w.hz()).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: 1,
            active_stage: 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras,
        }
    }

    /// The word for `new`, starting from the mouse's `cur`: USB speed and primary button are kept, rate 0 keeps the
    /// interval bits. Refuses what the mouse at this USB speed cannot take.
    pub fn patch(&self, cur: Word, new: &Settings) -> Result<Word, String> {
        let dpi = new.dpi[0];
        if dpi < self.step || dpi > self.max || dpi % self.step != 0 {
            return Err(format!("DPI harus {}..{} kelipatan {}", self.step, self.max, self.step));
        }
        let mut w = cur.0 & !0x01FF;
        w |= dpi / self.step - 1;
        if let Some(&mm) = new.extras.get("lod") {
            if !self.lods.contains(&mm) {
                return Err("lift-off distance tidak didukung".into());
            }
            w = (w & !(3 << 9)) | ((mm - self.lod_offset) << 9);
        }
        match new.extras.get("angle_snap") {
            Some(1) => w |= BIT_ANGLE_SNAP,
            Some(0) => w &= !BIT_ANGLE_SNAP,
            Some(_) => return Err("nilai angle snapping tidak valid".into()),
            None => {}
        }
        if new.rate_idx != KEEP {
            let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            if !cur.high_speed() {
                // the interval bits are kept: Full-speed reports at 1000 Hz whatever they say
                if hz != 1000 {
                    return Err("Mouse memakai USB Full-speed: hanya 1000 Hz. Ganti ke High-speed di Zaunkoenfigurator dulu.".into());
                }
            } else {
                let code = CODE_HZ.iter().position(|&c| c == hz).ok_or("polling rate tidak valid")? as u16;
                w = (w & !(3 << 11)) | (code << 11);
            }
        }
        let w = Word(w);
        if !self.allowed(cur, w) {
            return Err("setting itu tidak boleh dikirim ke mouse".into());
        }
        Ok(w)
    }

    /// Whitelist for a SET feature 3: control word 0 (never the reset sentinel), a word this model takes, the same
    /// USB speed and primary button as the mouse has, and never the 8000 Hz interval code on High-speed unless the
    /// mouse already runs it (`cur`).
    fn allowed(&self, cur: Word, w: Word) -> bool {
        let same = BIT_HIGH_SPEED | BIT_PRIMARY_RIGHT;
        let eight_k = w.high_speed() && w.code() == 0 && !(cur.high_speed() && cur.code() == 0);
        self.valid(w) && w.0 & same == cur.0 & same && !eight_k
    }

    fn limits(&self, w: Word) -> Limits {
        Limits { rates_hz: (!w.high_speed()).then(|| vec![1000]), ..Default::default() }
    }
}

/// The 4-byte payload of SET feature 3: the word, then control word 0 (apply).
pub fn payload(w: Word) -> [u8; 4] {
    [w.0 as u8, (w.0 >> 8) as u8, 0, 0]
}

/// The firmware string of a GET feature 2 reply (report id first).
pub fn decode_version(r: &[u8]) -> String {
    let b = r.get(1..).unwrap_or(&[]);
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).trim().to_string()
}

/// The word of a GET feature 3 reply (report id first).
pub fn decode_word(r: &[u8]) -> Option<Word> {
    (r.len() >= 3 && r[0] == RID_CONFIG).then(|| Word(r[1] as u16 | (r[2] as u16) << 8))
}

fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    s
}

// ---------- driver ----------

pub struct Zaunkoenig {
    model: &'static Model,
    dev: Option<hid::Device>,
    plugged: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Zaunkoenig {
    pub fn new(model: &'static Model) -> Self {
        Zaunkoenig {
            model,
            dev: None,
            plugged: false,
            #[cfg(test)]
            sim: None,
        }
    }

    fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.get(id));
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(id)
    }

    /// The only write: SET feature 3 with a whitelisted word.
    fn set(&mut self, cur: Word, w: Word) -> Result<(), String> {
        if !self.model.allowed(cur, w) {
            return Err(format!("word {:04X} tidak ada di whitelist {}", w.0, self.model.name));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.set(&payload(w));
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(RID_CONFIG, &payload(w))
    }

    fn read_word(&mut self) -> Result<Word, String> {
        let w = decode_word(&self.get(RID_CONFIG)?).ok_or("jawaban config tidak dikenal")?;
        if !self.model.valid(w) {
            return Err(format!("config {:04X} tidak dikenal", w.0));
        }
        Ok(w)
    }

    fn publish(&self, cx: &Ctx, w: Word, ev: Event) {
        let set = self.model.parse(w);
        let limits = self.model.limits(w);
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

    fn present(&self) -> bool {
        hid::present(VID, self.model.pid)
    }
}

impl Driver for Zaunkoenig {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        if !self.present() {
            return Connect::Absent;
        }
        let Some(path) = hid::find_collection(VID, self.model.pid, None, PAGE, None) else { return Connect::Absent };
        let dev = match hid::Device::open_shared(&path) {
            Ok(d) => d,
            Err(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka {}: {e}", self.model.name)));
                return Connect::Failed;
            }
        };
        // reports 2 and 3 carry at least the firmware string and the 2-byte word
        if dev.caps.feature_len < 3 {
            return Connect::Absent;
        }
        self.dev = Some(dev);
        // read-only identify: the firmware string the configurator itself checks
        let fw = match self.get(RID_VERSION) {
            Ok(r) => decode_version(&r),
            Err(_) => {
                self.release();
                return Connect::Absent;
            }
        };
        if !fw.contains(FIRMWARE_MARKER) {
            self.release();
            cx.update(|s| s.error = Some(format!("Firmware {} tidak didukung ({fw}); butuh parawizard new v0.8.", self.model.name)));
            return Connect::Failed;
        }
        self.plugged = true;
        let name = self.model.name;
        let max_dpi = self.model.max;
        cx.update(|s| {
            s.connected = true;
            s.responding = false;
            s.cable = true;
            s.mode = Some(MODE_CABLE.into());
            s.battery_none = true;
            s.error = None;
            s.firmware = Some(Firmware { name: name.into(), receiver: String::new(), mouse: fw, model: name.into(), max_dpi });
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.plugged = false;
    }

    fn plug_changed(&mut self) -> bool {
        self.plugged != self.present()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_word() {
            Ok(w) => self.publish(cx, w, Event::Changed),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let w = self.read_word().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, w, Event::Reread);
        Ok(Some(self.model.parse(w)))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    /// Reads the word, writes the changed one once, reads it back; a different read-back writes the old word again.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.read_word().map_err(|e| format!("baca setting gagal: {e}"))?;
        let caps = self.model.caps;
        check_settings(caps, self.model.max, &for_check(&new), &for_check(&self.model.parse(cur)))?;
        let want = self.model.patch(cur, &new)?;
        if want == cur {
            self.publish(cx, cur, Event::Changed);
            return Ok(());
        }
        self.set(cur, want)?;
        let got = self.read_word();
        match got {
            Ok(w) if w == want => {
                self.publish(cx, w, Event::Changed);
                Ok(())
            }
            other => {
                // put back what the mouse had, then show what it holds now
                let _ = self.set(cur, cur);
                if let Ok(w) = self.read_word() {
                    self.publish(cx, w, Event::Changed);
                }
                Err(match other {
                    Ok(w) => format!("mouse tidak menyimpan setting (terbaca {:04X}); dikembalikan", w.0),
                    Err(e) => format!("read-back gagal: {e}"),
                })
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A mouse that answers feature 2 / 3 and keeps the last word written; `stuck` ignores writes.
    pub struct Sim {
        pub word: u16,
        pub fw: &'static str,
        pub stuck: bool,
        pub sent: Vec<[u8; 4]>,
    }

    impl Sim {
        pub fn get(&mut self, id: u8) -> Vec<u8> {
            if id == RID_VERSION {
                let mut v = vec![RID_VERSION];
                v.extend(self.fw.bytes());
                v.push(0);
                v
            } else {
                vec![RID_CONFIG, self.word as u8, (self.word >> 8) as u8, 0, 0]
            }
        }
        pub fn set(&mut self, p: &[u8; 4]) {
            self.sent.push(*p);
            if !self.stuck {
                self.word = p[0] as u16 | (p[1] as u16) << 8;
            }
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn sim_driver(model: &'static Model, word: u16) -> Zaunkoenig {
        let mut z = Zaunkoenig::new(model);
        z.sim = Some(Sim { word, fw: "parawizard new v0.8.2", stuck: false, sent: Vec::new() });
        z
    }

    /// OpenMouse protocol.test.ts: the M3K factory word 0x220F = High-speed, 8 kHz, 2 mm, 800 DPI, left primary.
    #[test]
    fn decodes_factory_word() {
        let w = decode_word(&[3, 0x0F, 0x22, 0, 0]).unwrap();
        assert_eq!(w, Word(0x220F));
        let s = M3K.parse(w);
        assert_eq!(s.dpi[0], 800);
        assert_eq!(s.extras["lod"], 2);
        assert_eq!(s.extras["angle_snap"], 0);
        assert!(w.high_speed());
        assert_eq!(w.hz(), 8000);
        // 8000 Hz is not offered: rate_idx 0 keeps it
        assert_eq!(s.rate_idx, KEEP);
        // M2K: [3, 0x0F, 0x84] = 1600 DPI, LOD 2 mm, primary right
        let w = decode_word(&[3, 0x0F, 0x84]).unwrap();
        let s = M2K.parse(w);
        assert_eq!(s.dpi[0], 1600);
        assert_eq!(s.extras["lod"], 2);
        assert!(w.0 & BIT_PRIMARY_RIGHT != 0);
    }

    /// The OpenMouse round trip: High-speed, 2000 Hz, 3 mm, angle snap on, right primary, 20000 DPI.
    #[test]
    fn patch_matches_openmouse_encoder() {
        // start from high speed, right primary, anything else
        let cur = Word(BIT_HIGH_SPEED | BIT_PRIMARY_RIGHT | 0x000F);
        let mut s = M3K.parse(cur);
        s.dpi[0] = 20000;
        s.rate_idx = 2; // 2000 Hz
        s.extras.insert("lod".into(), 3);
        s.extras.insert("angle_snap".into(), 1);
        let w = M3K.patch(cur, &s).unwrap();
        // encoder: (20000/50 - 1) | (3-1)<<9 | 2<<11 | HS | snap | right
        assert_eq!(w.0, 399 | 2 << 9 | 2 << 11 | 0x2000 | 0x4000 | 0x8000);
        assert_eq!(payload(w), [w.0 as u8, (w.0 >> 8) as u8, 0, 0]);
        assert_eq!(M3K.parse(w).dpi[0], 20000);
        assert_eq!(w.hz(), 2000);
        // the firmware string gate
        assert_eq!(decode_version(&[2, b'p', b'a', b'r', b'a', b'w', b'i', b'z', b'a', b'r', b'd', 0, 0x20]), "parawizard");
    }

    #[test]
    fn refuses_what_is_not_proven() {
        let cur = Word(0x220F);
        let s = M3K.parse(cur);
        // M2K: no 1 mm, 100 DPI steps
        let mut m2 = M2K.parse(Word(0x840F));
        m2.extras.insert("lod".into(), 1);
        assert!(M2K.patch(Word(0x840F), &m2).is_err());
        let mut m2 = M2K.parse(Word(0x840F));
        m2.dpi[0] = 150;
        assert!(M2K.patch(Word(0x840F), &m2).is_err());
        // never the reset sentinel, never a USB speed or primary-button flip, never a new 8000 Hz
        assert!(!M3K.allowed(cur, Word(cur.0 ^ BIT_HIGH_SPEED)));
        assert!(!M3K.allowed(cur, Word(cur.0 ^ BIT_PRIMARY_RIGHT)));
        let at_1k = Word((cur.0 & !(3 << 11)) | 3 << 11);
        assert!(!M3K.allowed(at_1k, Word(at_1k.0 & !(3 << 11))));
        assert!(M3K.allowed(cur, cur));
        // Full-speed: only 1000 Hz, interval bits kept
        let full = Word(0x020F);
        let mut f = M3K.parse(full);
        assert_eq!(f.rate_idx, 1);
        assert_eq!(M3K.limits(full).rates_hz, Some(vec![1000]));
        f.rate_idx = 3;
        assert!(M3K.patch(full, &f).is_err());
        f.rate_idx = 1;
        assert_eq!(M3K.patch(full, &f).unwrap(), full);
        let mut keep = s.clone();
        keep.rate_idx = KEEP;
        assert_eq!(M3K.patch(cur, &keep).unwrap(), cur);
    }

    #[test]
    fn apply_writes_reads_back_and_rolls_back() {
        let cx = ctx();
        let mut z = sim_driver(&M3K, 0x220F);
        z.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        assert_eq!(s.dpi[0], 800);
        s.dpi[0] = 1600;
        s.rate_idx = 3; // 4000 Hz
        z.apply_settings(&cx, s.clone()).unwrap();
        let sim = z.sim.as_ref().unwrap();
        assert_eq!(sim.sent.len(), 1);
        assert_eq!(sim.sent[0][2..], [0, 0]);
        let w = Word(sim.word);
        assert_eq!(M3K.dpi(w), 1600);
        assert_eq!(w.hz(), 4000);
        assert_eq!(cx.state().settings.unwrap().dpi[0], 1600);
        // a mouse that keeps its old word: the old word goes back and the change fails
        z.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 3200;
        assert!(z.apply_settings(&cx, s).is_err());
        let sim = z.sim.as_ref().unwrap();
        assert_eq!(sim.sent.len(), 3);
        assert_eq!(sim.sent[2], payload(w));
    }

    #[test]
    fn caps_are_consistent() {
        for c in [&CAPS_M3K, &CAPS_M2K] {
            assert!(!c.verified && c.settings && !c.rates_hz.contains(&8000));
            assert_eq!(c.onboard.lighting, None);
        }
        assert_eq!(CAPS_M3K.usb_ids, &[(0x0483, 0xA462)]);
        assert_eq!(CAPS_M2K.usb_ids, &[(0x0483, 0xA3CF)]);
    }
}
