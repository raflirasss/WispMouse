// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/xiaomi/index.ts, src/drivers/xiaomi/hid.ts
//! Xiaomi Mi Gaming Mouse (wired 0x5009, wireless receiver 0x500B), VID 0x2717. Protocol from OpenMouse's port of the
//! third-party Qt app JUGGERNAUT13/XIAOMI_MI_GAMING_MOUSE_APP (docs/xiaomi-protocol.md); the wired id was tested on
//! hardware by that app's author, nothing here was tested on a real mouse, so `verified: false`.
//!
//! - transport: vendor collection (usage page 0xFF00, usage 2), numbered report 0x4D, 32 bytes. Every request and reply
//!   is `4D cmd ...`; the answer echoes the first two bytes. Writes are not answered, so every write is read back.
//! - identify (read-only): `4D C2` (DPI levels). The reply must echo `4D C2` and carry five levels that are multiples
//!   of 50 within 50..7200 (or 0 = empty), else the device is left alone.
//! - settings: five DPI levels (byte / 50, bytes 3..7) with the active one (byte 8); polling (byte 3 of `C4`: bit
//!   `1 << i` for 1000 / 500 / 250 / 125 Hz).
//!
//! Sent: `4D 90` battery read, `4D C2` / `C4` reads, `4D C1` DPI write (`levels x5, active, 0, 5`), `4D C3` polling write.
//! Never: lighting (`A1`), button bindings (`B1`), the macro channel (report 0x57), and anything else; (not offered yet:
//! buttons, lighting and macros). The mouse has no stored-settings command in the protocol, so there is no
//! `save_permanent`.
//! VID 0x2717 is Xiaomi's for every product: `family` claims only (0x2717, 0xFF00) with the 32-byte reports and the
//! strict `C2` answer above.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x2717;
const PAGE: u16 = 0xFF00;
const USAGE: u16 = 0x0002;
const HEADER: u8 = 0x4D;
const LEN: usize = 32;
const LEVELS: usize = 5;
const KEEP: u8 = 0;
const WAIT: Duration = Duration::from_millis(1500);
const SETTLE: Duration = Duration::from_millis(60);
/// Wire order: bit `1 << i`.
const WIRE_RATES: [u16; 4] = [1000, 500, 250, 125];
const RATES: [u16; 4] = [125, 250, 500, 1000];

/// (pid, model, wireless, verified)
const DEVICES: &[(u16, &str, bool, bool)] = &[(0x5009, "Mi Gaming Mouse", false, true), (0x500B, "Mi Gaming Mouse (wireless)", true, false)];
const USB_IDS: [(u16, u16); 2] = [(VID, 0x5009), (VID, 0x500B)];
const FAMILY: [(u16, u16); 1] = [(VID, PAGE)];

const fn caps(name: &'static str, models: &'static [&'static str]) -> Caps {
    Caps {
        id: "xiaomi",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: 7200,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: LEVELS as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &[],
        reset: false,
        // a model in no list has an unknown sensor: its DPI is shown, never written
        onboard: Onboard { dpi_readonly: models.is_empty(), ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps("Xiaomi Mi Gaming Mouse", &["Xiaomi Mi Gaming Mouse"]);
/// A Xiaomi mouse answering the same DPI read whose id is in no list: DPI levels and polling only.
pub static CAPS_BASIC: Caps = caps("Xiaomi (model belum dikenal)", &[]);

// ---------- codec ----------

fn request(bytes: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[..bytes.len()].copy_from_slice(bytes);
    f
}

pub fn read_battery() -> [u8; LEN] {
    request(&[HEADER, 0x90])
}
pub fn read_dpi() -> [u8; LEN] {
    request(&[HEADER, 0xC2])
}
pub fn read_polling() -> [u8; LEN] {
    request(&[HEADER, 0xC4])
}
pub fn write_polling(hz: u16) -> Result<[u8; LEN], String> {
    let i = WIRE_RATES.iter().position(|&r| r == hz).ok_or("polling rate tidak didukung")?;
    Ok(request(&[HEADER, 0xC3, 1 << i]))
}
pub fn write_dpi(levels: &[u16; LEVELS], active: u8) -> Result<[u8; LEN], String> {
    if active as usize >= LEVELS || levels.iter().any(|&d| !(50..=7200).contains(&d) || d % 50 != 0) {
        return Err("DPI harus 50..7200 kelipatan 50".into());
    }
    let mut b = vec![HEADER, 0xC1];
    b.extend(levels.iter().map(|d| (d / 50) as u8));
    b.extend([active, 0x00, 0x05]);
    Ok(request(&b))
}

/// What may be sent: the three reads and the DPI / polling writes with valid values.
pub fn allowed(f: &[u8]) -> bool {
    if f.len() != LEN || f[0] != HEADER {
        return false;
    }
    let tail = |from: usize| f[from..].iter().all(|&b| b == 0);
    match f[1] {
        0x90 | 0xC2 | 0xC4 => tail(2),
        0xC3 => matches!(f[2], 1 | 2 | 4 | 8) && tail(3),
        0xC1 => f[2..7].iter().all(|&d| (1..=144).contains(&d)) && f[7] < LEVELS as u8 && f[8] == 0 && f[9] == 5 && tail(10),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dpi {
    pub levels: [u16; LEVELS],
    pub active: u8,
}

/// The reply of `C2`. None when it is not a `4D C2` answer, or when a level is empty or off the 50..7200 range: such a
/// reply (an echoed request, zeros) must never be shown as factory values that the next apply would write back.
pub fn decode_dpi(r: &[u8]) -> Option<Dpi> {
    if r.len() < 9 || r[0] != HEADER || r[1] != 0xC2 {
        return None;
    }
    let mut levels = [0u16; LEVELS];
    for (i, l) in levels.iter_mut().enumerate() {
        let d = r[3 + i] as u16 * 50;
        if !(50..=7200).contains(&d) || r[8] as usize >= LEVELS {
            return None;
        }
        *l = d;
    }
    Some(Dpi { levels, active: r[8] })
}

/// Raw check used to identify: every level byte is within 1..=144 and the active stage exists (zeros or an echoed
/// request do not pass).
fn plausible(r: &[u8]) -> bool {
    r.len() >= 9 && r[0] == HEADER && r[1] == 0xC2 && r[3..8].iter().all(|&b| (1..=144).contains(&b)) && (r[8] as usize) < LEVELS
}

pub fn decode_polling(r: &[u8]) -> Option<u16> {
    if r.len() < 4 || r[0] != HEADER || r[1] != 0xC4 || r[3].count_ones() != 1 {
        return None;
    }
    WIRE_RATES.get(r[3].trailing_zeros() as usize).copied()
}

pub fn decode_battery(r: &[u8]) -> Option<u8> {
    (r.len() >= 4 && r[0] == HEADER && r[1] == 0x90 && r[3] <= 100).then(|| r[3])
}

pub fn parse_settings(d: &Dpi, hz: Option<u16>) -> Settings {
    let mut dpi = [0u16; STAGES];
    dpi[..LEVELS].copy_from_slice(&d.levels);
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: LEVELS as u8,
        active_stage: d.active + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: BTreeMap::new(),
    }
}

// ---------- driver ----------

pub struct Xiaomi {
    dev: Option<hid::Device>,
    pid: u16,
    wireless: bool,
    known: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Xiaomi {
    fn default() -> Self {
        Xiaomi { dev: None, pid: 0, wireless: false, known: true, present: Vec::new(), #[cfg(test)] sim: None }
    }
}

impl Xiaomi {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect();
        out.extend(super::unlisted(VID, PAGE));
        out
    }

    /// The control collection: vendor page 0xFF00, usage 2, 32-byte reports in and out.
    fn control_path(pid: u16) -> Option<String> {
        hid::collections(VID, pid).into_iter().find(|(_, c)| c.page == PAGE && c.usage == USAGE && c.in_len == LEN as u16 && c.out_len == LEN as u16).map(|(p, _)| p)
    }

    fn send(&mut self, f: &[u8; LEN]) -> Result<(), String> {
        if !allowed(f) {
            return Err("perintah Xiaomi tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.write(f);
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.write_report(HEADER, &f[1..]).map(|_| ())
    }

    /// A read: the reply echoing the first two bytes.
    fn read(&mut self, f: &[u8; LEN]) -> Result<Vec<u8>, String> {
        if !allowed(f) {
            return Err("perintah Xiaomi tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f).ok_or_else(|| "Xiaomi tidak menjawab".to_string());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 80];
        while dev.read_timeout(&mut buf, 0)? > 0 {}
        dev.write_report(HEADER, &f[1..])?;
        let end = Instant::now() + WAIT;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            if n >= 4 && buf[0] == f[0] && buf[1] == f[1] {
                return Ok(buf[..n].to_vec());
            }
        }
        Err("Xiaomi tidak menjawab".into())
    }

    fn dpi(&mut self) -> Result<Dpi, String> {
        let r = self.read(&read_dpi())?;
        decode_dpi(&r).ok_or_else(|| "jawaban DPI tidak dikenal".into())
    }

    fn polling(&mut self) -> Result<u16, String> {
        let r = self.read(&read_polling())?;
        decode_polling(&r).ok_or_else(|| "jawaban polling tidak dikenal".into())
    }

    fn publish(&self, cx: &Ctx, d: &Dpi, hz: Option<u16>, ev: Event) {
        let set = parse_settings(d, hz);
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    fn open(&mut self, pid: u16) -> Result<bool, String> {
        let Some(path) = Self::control_path(pid) else { return Ok(false) };
        let dev = hid::Device::open(&path).map_err(|e| format!("gagal membuka Xiaomi: {e}"))?;
        self.dev = Some(dev);
        let def = DEVICES.iter().find(|d| d.0 == pid);
        (self.pid, self.known, self.wireless) = (pid, def.is_some(), def.is_some_and(|d| d.2));
        // read-only identify: the DPI read must answer as a Mi mouse does
        match self.read(&read_dpi()) {
            Ok(r) if plausible(&r) => Ok(true),
            _ => {
                self.release();
                Ok(false)
            }
        }
    }
}

impl Driver for Xiaomi {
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
                    let (known, wireless) = (self.known, self.wireless);
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = !wireless;
                        s.mode = Some(if wireless { "2.4 GHz".into() } else { "Kabel USB".into() });
                        s.battery_none = !wireless;
                        s.error = None;
                        s.unknown_model = !known;
                        s.firmware = Some(Firmware { name: "Xiaomi".into(), receiver: String::new(), mouse: String::new(), model: "Mi Gaming Mouse".into(), max_dpi: 7200 });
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
        match self.dpi().and_then(|d| Ok((d, self.polling()?))) {
            Ok((d, hz)) => {
                let b = self.read_battery(cx);
                cx.update(|s| {
                    if b.is_some() {
                        s.battery = b;
                    }
                });
                self.publish(cx, &d, Some(hz), Event::Changed);
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        if !self.wireless {
            return None;
        }
        let r = self.read(&read_battery()).ok()?;
        decode_battery(&r).map(|p| Battery { percent: Some(p), charging: false, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (d, hz) = self.dpi().and_then(|d| Ok((d, self.polling()?))).map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &d, Some(hz), Event::Reread);
        Ok(Some(parse_settings(&d, Some(hz))))
    }

    fn pump(&mut self, _cx: &Ctx) {
        if let Some(dev) = self.dev.as_mut() {
            let mut buf = [0u8; 80];
            while dev.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {}
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.dpi().map_err(|e| format!("baca setting gagal: {e}"))?;
        let hz = self.polling().map_err(|e| format!("baca setting gagal: {e}"))?;
        let shown = parse_settings(&cur, Some(hz));
        let caps = self.caps();
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(caps, caps.dpi_max, &fix(new.clone()), &fix(shown.clone()))?;
        let mut levels = cur.levels;
        if self.known {
            levels.copy_from_slice(&new.dpi[..LEVELS]);
        }
        let active = new.active_stage - 1;
        let want_hz = (new.rate_idx != KEEP).then(|| RATES[new.rate_idx as usize - 1]).filter(|&h| h != hz);
        if levels == cur.levels && active == cur.active && want_hz.is_none() {
            self.publish(cx, &cur, Some(hz), Event::Changed);
            return Ok(());
        }
        let dpi_frame = (levels != cur.levels || active != cur.active).then(|| write_dpi(&levels, active)).transpose()?;
        let rate_frame = want_hz.map(write_polling).transpose()?;
        if let Some(f) = &dpi_frame {
            self.send(f)?;
            sleep(SETTLE);
        }
        if let Some(f) = &rate_frame {
            self.send(f)?;
            sleep(SETTLE);
        }
        let got = self.dpi().and_then(|d| Ok((d, self.polling()?)));
        let ok = got.as_ref().is_ok_and(|(d, h)| d.levels == levels && d.active == active && *h == want_hz.unwrap_or(hz));
        if ok {
            let (d, h) = got.unwrap();
            self.publish(cx, &d, Some(h), Event::Changed);
            return Ok(());
        }
        // put the old values back
        if dpi_frame.is_some() {
            let _ = write_dpi(&cur.levels, cur.active).and_then(|f| self.send(&f));
        }
        if want_hz.is_some() {
            let _ = write_polling(hz).and_then(|f| self.send(&f));
        }
        sleep(SETTLE);
        if let Ok((d, h)) = self.dpi().and_then(|d| Ok((d, self.polling()?))) {
            self.publish(cx, &d, Some(h), Event::Changed);
        }
        Err(match got {
            Ok(_) => "mouse tidak menyimpan setting; dikembalikan".into(),
            Err(e) => format!("read-back gagal: {e}"),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A mouse holding DPI levels and polling; `stuck` ignores writes.
    pub struct Sim {
        pub dpi: Dpi,
        pub hz: u16,
        pub stuck: bool,
        pub sent: Vec<[u8; LEN]>,
    }

    impl Sim {
        pub fn write(&mut self, f: &[u8; LEN]) {
            self.sent.push(*f);
            if self.stuck {
                return;
            }
            match f[1] {
                0xC1 => {
                    for i in 0..LEVELS {
                        self.dpi.levels[i] = f[2 + i] as u16 * 50;
                    }
                    self.dpi.active = f[7];
                }
                0xC3 => self.hz = WIRE_RATES[f[2].trailing_zeros() as usize],
                _ => {}
            }
        }
        pub fn answer(&mut self, f: &[u8; LEN]) -> Option<Vec<u8>> {
            let mut r = vec![0u8; LEN];
            r[..2].copy_from_slice(&f[..2]);
            match f[1] {
                0x90 => r[3] = 64,
                0xC2 => {
                    for i in 0..LEVELS {
                        r[3 + i] = (self.dpi.levels[i] / 50) as u8;
                    }
                    r[8] = self.dpi.active;
                }
                0xC4 => r[3] = 1 << WIRE_RATES.iter().position(|&h| h == self.hz).unwrap(),
                _ => return None,
            }
            Some(r)
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver() -> Xiaomi {
        Xiaomi {
            wireless: true,
            sim: Some(Sim { dpi: Dpi { levels: [100, 800, 1600, 2400, 4800], active: 1 }, hz: 1000, stuck: false, sent: vec![] }),
            ..Default::default()
        }
    }

    #[test]
    fn frames_match_openmouse() {
        assert_eq!(read_battery()[..3], [0x4D, 0x90, 0]);
        assert_eq!(read_dpi()[..2], [0x4D, 0xC2]);
        assert_eq!(read_polling()[..2], [0x4D, 0xC4]);
        assert_eq!(write_polling(1000).unwrap()[..3], [0x4D, 0xC3, 1]);
        assert_eq!(write_polling(125).unwrap()[..3], [0x4D, 0xC3, 8]);
        assert!(write_polling(2000).is_err());
        let f = write_dpi(&[100, 800, 1600, 2400, 4800], 1).unwrap();
        assert_eq!(f[..10], [0x4D, 0xC1, 2, 16, 32, 48, 96, 1, 0, 5]);
        assert!(write_dpi(&[100, 800, 1600, 2400, 7250], 1).is_err());
        assert!(write_dpi(&[100, 800, 1600, 2400, 4800], 5).is_err());
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        for f in [read_battery(), read_dpi(), read_polling(), write_polling(500).unwrap(), write_dpi(&[100; 5], 0).unwrap()] {
            assert!(allowed(&f));
        }
        // lighting, button binding, macro channel, a polling byte with two bits, a wrong length
        assert!(!allowed(&request(&[HEADER, 0xA1, 0, 1, 1, 8, 8, 0, 255, 0])));
        assert!(!allowed(&request(&[HEADER, 0xB1, 0, 0, 1, 0, 0])));
        assert!(!allowed(&request(&[0x57, 0xF1, 0x0D])));
        assert!(!allowed(&request(&[HEADER, 0xC3, 3])));
        assert!(!allowed(&request(&[HEADER, 0xC1, 0, 16, 32, 48, 96, 1, 0, 5])));
        assert!(!allowed(&[HEADER; 8]));
    }

    #[test]
    fn decodes_replies() {
        let mut r = vec![0u8; LEN];
        r[..2].copy_from_slice(&[HEADER, 0xC2]);
        r[3..8].copy_from_slice(&[2, 16, 0, 48, 96]);
        r[8] = 9;
        // an empty level or an active stage that does not exist: not an answer to trust
        assert!(decode_dpi(&r).is_none() && !plausible(&r));
        r[5] = 32;
        assert!(decode_dpi(&r).is_none(), "active stage 9");
        r[8] = 4;
        assert_eq!(decode_dpi(&r).unwrap().levels, [100, 800, 1600, 2400, 4800]);
        assert!(plausible(&r));
        // an echoed request, or all zeros, is not a DPI answer
        assert!(!plausible(&[HEADER, 0xC2, 0, 0, 0, 0, 0, 0, 0]) && decode_dpi(&[HEADER, 0xC2, 0, 0, 0, 0, 0, 0, 0]).is_none());
        r[3] = 200;
        assert!(!plausible(&r));
        assert!(decode_dpi(&[0x4D, 0xC4, 0, 1, 0, 0, 0, 0, 0]).is_none());
        assert_eq!(decode_polling(&[HEADER, 0xC4, 0, 4]), Some(250));
        assert_eq!(decode_polling(&[HEADER, 0xC4, 0, 3]), None);
        assert_eq!(decode_battery(&[HEADER, 0x90, 0, 100]), Some(100));
        assert_eq!(decode_battery(&[HEADER, 0x90, 0, 101]), None);
    }

    #[test]
    fn apply_writes_reads_back_and_rolls_back() {
        let cx = ctx();
        let mut d = driver();
        d.read_all(&cx);
        assert_eq!(cx.state().battery.unwrap().percent, Some(64));
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.dpi[4]), (5, 2, 4, 4800));
        s.dpi[1] = 1200;
        s.active_stage = 3;
        s.rate_idx = 3;
        d.apply_settings(&cx, s.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!((sim.dpi.levels[1], sim.dpi.active, sim.hz), (1200, 2, 500));
        assert_eq!(sim.sent.len(), 2);
        // nothing changed: nothing sent
        let before = d.sim.as_ref().unwrap().sent.len();
        d.apply_settings(&cx, cx.state().settings.unwrap()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().sent.len(), before);
        // out of range is refused before sending
        s.dpi[0] = 7250;
        assert!(d.apply_settings(&cx, s.clone()).is_err());
        assert_eq!(d.sim.as_ref().unwrap().sent.len(), before);
        // a mouse that ignores writes: old values are written again
        d.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 400;
        assert!(d.apply_settings(&cx, s).is_err());
        assert!(d.sim.as_ref().unwrap().sent.len() > before + 1);
    }

    #[test]
    fn an_unknown_model_keeps_its_dpi() {
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let cx = ctx();
        let mut d = driver();
        d.known = false;
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 1200;
        s.rate_idx = 3;
        d.apply_settings(&cx, s).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!((sim.dpi.levels[1], sim.hz), (800, 500));
        assert!(sim.sent.iter().all(|f| f[1] != 0xC1));
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS.verified && !CAPS_BASIC.buttons && !CAPS_BASIC.macros && !CAPS.onboard.save_permanent);
        assert_eq!(CAPS.usb_ids.len(), DEVICES.len());
        assert_eq!(Xiaomi::default().family(), &[(0x2717, 0xFF00)]);
        assert!(CAPS.dpi_max == 7200 && !CAPS.rates_hz.contains(&8000));
    }
}
