// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/ajazz/aj200p.ts, src/ajazz/aj200p-products.ts, src/drivers/ajazz/aj200p-hid.ts
//! AJAZZ AJ200 / AJ200P "NL AI" mice, VID 0x363C. Not tested on a real mouse: `verified: false`.
//! See docs/aj200p-protocol.md.
//!
//! - collection: usage page 0xFFA0 usage 2. Request = output report 0x0B, 127 bytes `cmd, len, payload`; the answer is
//!   input report 0x0A / 0x0B `cmd, len, status, data` (status 0 = ok).
//! - identify (read-only): `13` info (54 data bytes).
//! - `17`/`18` settings block, `19`/`1A` DPI table. A write sends the block as read with only the offered bytes changed,
//!   then reads it back; a mismatch writes the old block again.
//!
//! Never sent: key map, profile change, lighting, stage count, sleep, macros, firmware.
//!
//! Polling per product and link is AJAZZ's own catalogue (2.2.5): PAW3311 stops at 1000 Hz; the others take 8000 Hz on
//! the cable, and over 2.4 GHz only the mice whose receiver the catalogue lists at 8000.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

const VID: u16 = 0x363C;
const PAGE: u16 = 0xFFA0;
const USAGE: u16 = 2;
const OUT_ID: u8 = 0x0B;
const BODY: usize = 127;
const C_INFO: u8 = 0x13;
const C_SETTINGS: u8 = 0x17;
const C_SET_SETTINGS: u8 = 0x18;
const C_DPI: u8 = 0x19;
const C_SET_DPI: u8 = 0x1A;
const WAIT: Duration = Duration::from_millis(2000);
const SETTLE: Duration = Duration::from_millis(250);
const RATE_HZ: [u16; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];
const RATE_CODE: [u8; 7] = [8, 4, 2, 1, 16, 32, 64];
const RATES_1K: [u16; 4] = [125, 250, 500, 1000];
/// The caps of every mouse but the PAW3311 ones: 8000 Hz on the cable (all) or over 2.4 GHz (see `Product::rates`).
const RATES: [u16; 7] = RATE_HZ;
const KEEP: u8 = 0;
// settings block offsets
const S_WIRELESS_RATE: usize = 0;
const S_WIRED_RATE: usize = 1;
const S_COUNT: usize = 2;
const S_ACTIVE: usize = 3;
const S_LOD: usize = 6;
const S_DEBOUNCE: usize = 7;
const S_MOTION: usize = 8;
const S_SNAP: usize = 10;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sensor {
    S3311,
    S3395,
    S3950,
    S3955,
}
use Sensor::{S3311, S3395, S3950, S3955};

/// Fastest 2.4 GHz polling in the catalogue.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Air {
    /// The sensor's default: 1000 Hz on the PAW3311, 4000 Hz on the others.
    Default,
    /// 125..8000 Hz.
    Fast,
    /// 250..8000 Hz.
    FastNo125,
}

struct Product {
    pid: u16,
    name: &'static str,
    sensor: Sensor,
    max_dpi: u16,
    flywheel: bool,
    air: Air,
}

impl Product {
    /// What the mouse takes over the link in use.
    fn rates(&self, wireless: bool) -> &'static [u16] {
        match (self.sensor, self.air) {
            (S3311, _) => &RATES_1K,
            _ if !wireless => &RATES,
            (_, Air::Default) => &RATES[..6],
            (_, Air::Fast) => &RATES,
            (_, Air::FastNo125) => &RATES[1..],
        }
    }
}

const fn p(pid: u16, name: &'static str, sensor: Sensor, max_dpi: u16, flywheel: bool) -> Product {
    Product { pid, name, sensor, max_dpi, flywheel, air: Air::Default }
}
const fn air(mut x: Product, air: Air) -> Product {
    x.air = air;
    x
}

// PAW3955 goes to 80000 DPI; the window's numbers are 16 bit, so it is capped at 65000.
static PRODUCTS: [Product; 22] = [
    p(0xED03, "AJAZZ AJ200 NL AI MC", S3311, 24000, false),
    p(0xED05, "AJAZZ AJ200 NL AI MC", S3311, 24000, false),
    p(0xED06, "AJAZZ AJ200P NL AI MC", S3311, 26000, false),
    p(0xED00, "AJAZZ AJ200P NL AI MC", S3311, 26000, false),
    p(0xED07, "AJAZZ AJ200 NL AI PRO+", S3395, 32000, false),
    p(0xED08, "AJAZZ AJ200 NL AI PRO+", S3395, 32000, false),
    p(0xFC08, "AJAZZ AJ200 NL AI PRO+", S3395, 32000, false),
    p(0xED09, "AJAZZ AJ200P NL AI ULTRA", S3950, 42000, false),
    p(0xED0A, "AJAZZ AJ200P NL AI ULTRA", S3950, 42000, false),
    p(0xFC0A, "AJAZZ AJ200P NL AI ULTRA", S3950, 42000, false),
    air(p(0xED0B, "AJAZZ AJ200P NL AI ULTRA+", S3950, 42000, true), Air::FastNo125),
    air(p(0xED0C, "AJAZZ AJ200P NL AI ULTRA+", S3950, 42000, true), Air::FastNo125),
    air(p(0xFC0C, "AJAZZ AJ200P NL AI ULTRA+", S3950, 42000, true), Air::FastNo125),
    p(0xED1D, "AJAZZ AJ200P NL AI ULTRA-3955", S3955, 65000, false),
    p(0xED1E, "AJAZZ AJ200P NL AI ULTRA-3955", S3955, 65000, false),
    air(p(0xFC1E, "AJAZZ AJ200P NL AI ULTRA", S3955, 65000, false), Air::Fast),
    air(p(0xED1B, "AJAZZ AJ200P AI MASTER", S3955, 65000, true), Air::Fast),
    air(p(0xED1C, "AJAZZ AJ200P AI MASTER", S3955, 65000, true), Air::Fast),
    air(p(0xFC1C, "AJAZZ AJ200P AI MASTER", S3955, 65000, true), Air::Fast),
    air(p(0xED25, "AJAZZ AJ200P NL AI S ULTRA", S3955, 65000, false), Air::Fast),
    air(p(0xED26, "AJAZZ AJ200P NL AI S ULTRA", S3955, 65000, false), Air::Fast),
    air(p(0xFC26, "AJAZZ AJ200P NL AI S ULTRA", S3955, 65000, false), Air::Fast),
];

const USB_IDS: [(u16, u16); 22] = [
    (VID, 0xED03), (VID, 0xED05), (VID, 0xED06), (VID, 0xED00), (VID, 0xED07), (VID, 0xED08), (VID, 0xFC08), (VID, 0xED09),
    (VID, 0xED0A), (VID, 0xFC0A), (VID, 0xED0B), (VID, 0xED0C), (VID, 0xFC0C), (VID, 0xED1D), (VID, 0xED1E), (VID, 0xFC1E),
    (VID, 0xED1B), (VID, 0xED1C), (VID, 0xFC1C), (VID, 0xED25), (VID, 0xED26), (VID, 0xFC26),
];

static LOD2: &[(u16, &str)] = &[(1, "Sedang"), (2, "Tinggi")];
static LOD3: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static EXTRAS_A: [Extra; 2] = [Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE }, Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE }];
static EXTRAS_B: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD2 },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
];
static EXTRAS_C: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD3 },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
];

const fn caps(extras: &'static [Extra], dpi_min: u16, dpi_max: u16, dpi_step: u16, rates: &'static [u16]) -> Caps {
    Caps {
        id: "ajazz-aj200p",
        name: "AJAZZ AJ200P",
        models: &["AJAZZ AJ200 / AJ200P NL AI"],
        verified: false,
        settings: true,
        dpi_min,
        dpi_max,
        dpi_step,
        rates_hz: rates,
        debounce_max: 20,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps(&EXTRAS_C, 50, 42000, 50, &RATES);
static CAPS_3311: Caps = caps(&EXTRAS_A, 50, 26000, 50, &RATES_1K);
static CAPS_3395: Caps = caps(&EXTRAS_B, 50, 32000, 50, &RATES);
static CAPS_3955: Caps = caps(&EXTRAS_C, 1, 65000, 1, &RATES);

// ---------- codec ----------

/// The 127-byte report body of `cmd`.
pub fn request(cmd: u8, payload: &[u8]) -> [u8; BODY] {
    let mut b = [0u8; BODY];
    b[0] = cmd;
    b[1] = payload.len() as u8;
    b[2..2 + payload.len()].copy_from_slice(payload);
    b
}

/// Data of a reply to `cmd`: status 0, `len - 1` bytes (the DPI table: `len` bytes) from byte 3.
pub fn reply_data(cmd: u8, body: &[u8]) -> Option<Vec<u8>> {
    if body.len() < 3 || body[0] != cmd || body[2] != 0 {
        return None;
    }
    let len = if cmd == C_DPI { body[1] as usize } else { (body[1] as usize).checked_sub(1)? };
    let lens: &[usize] = match cmd {
        C_INFO => &[54],
        C_SETTINGS => &[30, 31, 38, 39],
        C_DPI => &[48, 64],
        _ => return Some(Vec::new()),
    };
    (lens.contains(&len) && body.len() >= 3 + len).then(|| body[3..3 + len].to_vec())
}

fn hz_of(code: u8) -> Option<u16> {
    RATE_CODE.iter().position(|&c| c == code).map(|i| RATE_HZ[i])
}

fn stride(table: &[u8]) -> usize {
    table.len() / 8
}

/// (x, y) DPI of stage `s`.
pub fn stage(table: &[u8], s: usize) -> (u32, u32) {
    let o = s * stride(table);
    if stride(table) == 6 {
        let hi = table[o + 2] as u32;
        (((table[o] as u32 + ((hi >> 6) << 8)) + 1) * 50, ((table[o + 1] as u32 + (((hi >> 2) & 3) << 8)) + 1) * 50)
    } else {
        let h = table[o] as u32;
        (((h & 15) << 16) | table[o + 1] as u32 | (table[o + 2] as u32) << 8, ((h >> 4) << 16) | table[o + 3] as u32 | (table[o + 4] as u32) << 8)
    }
}

/// Stage `s` set to `dpi` on both axes; the colour bytes stay.
pub fn patch_stage(table: &mut [u8], s: usize, dpi: u16) -> Result<(), String> {
    let o = s * stride(table);
    let d = dpi as u32;
    if stride(table) == 6 {
        if d % 50 != 0 || !(50..=51200).contains(&d) {
            return Err("DPI harus kelipatan 50".into());
        }
        let c = d / 50 - 1;
        table[o] = c as u8;
        table[o + 1] = c as u8;
        table[o + 2] = (table[o + 2] & 0x33) | ((c >> 8) << 6) as u8 | ((c >> 8) << 2) as u8;
    } else {
        let hi = (d >> 16) as u8;
        table[o] = hi << 4 | hi;
        for k in [o + 1, o + 3] {
            table[k] = d as u8;
            table[k + 1] = (d >> 8) as u8;
        }
    }
    Ok(())
}

/// What may be sent: the reads, and a settings / DPI block that differs from the one read only in offered bytes.
/// A new polling must be in the product's list for that link (`wired`, `air`).
pub fn allowed(f: &[u8; BODY], rates: (&[u16], &[u16]), settings: Option<&[u8]>, dpi: Option<&[u8]>) -> bool {
    let len = f[1] as usize;
    if len + 2 > BODY || f[2 + len..].iter().any(|&b| b != 0) {
        return false;
    }
    let data = &f[2..2 + len];
    match f[0] {
        C_INFO | C_SETTINGS | C_DPI => len == 0,
        C_SET_SETTINGS => settings.is_some_and(|old| {
            old.len() == len
                && (0..len).all(|i| {
                    data[i] == old[i]
                        || match i {
                            S_WIRED_RATE => hz_of(data[i]).is_some_and(|h| rates.0.contains(&h)),
                            S_WIRELESS_RATE => hz_of(data[i]).is_some_and(|h| rates.1.contains(&h)),
                            S_ACTIVE => data[i] < old[S_COUNT],
                            S_LOD => data[i] <= 2,
                            S_DEBOUNCE => data[i] <= 20,
                            S_MOTION | S_SNAP => data[i] <= 1,
                            _ => false,
                        }
                })
        }),
        // every stage either keeps its bytes or gets the same value on both axes; colours never change
        C_SET_DPI => dpi.is_some_and(|old| {
            old.len() == len
                && (0..8).all(|s| {
                    let st = stride(old);
                    let r = s * st..(s + 1) * st;
                    data[r.clone()] == old[r.clone()] || {
                        let (x, y) = stage(data, s);
                        x == y && x >= 1 && x <= 65000 && data[r.end - 3..r.end] == old[r.end - 3..r.end]
                    }
                })
        }),
        _ => false,
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Raw {
    pub profile: u8,
    pub settings: Vec<u8>,
    pub dpi: Vec<u8>,
}

/// Window settings; `wireless` picks the rate byte.
pub fn parse_settings(raw: &Raw, wireless: bool, lod: bool) -> Settings {
    let s = &raw.settings;
    let count = (s[S_COUNT] as usize).min(STAGES);
    let mut dpi = [0u16; STAGES];
    for i in 0..count {
        dpi[i] = stage(&raw.dpi, i).0.min(u16::MAX as u32) as u16;
    }
    let mut extras = BTreeMap::new();
    if lod && s[S_LOD] <= 2 {
        extras.insert("lod".to_string(), s[S_LOD] as u16);
    }
    extras.insert("motion_sync".to_string(), (s[S_MOTION] == 1) as u16);
    extras.insert("angle_snap".to_string(), (s[S_SNAP] == 1) as u16);
    let hz = hz_of(s[if wireless { S_WIRELESS_RATE } else { S_WIRED_RATE }]);
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: count as u8,
        active_stage: s[S_ACTIVE] + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: s[S_DEBOUNCE],
        extras,
    }
}

/// The error after a failed apply: says whether a fresh read shows the old values again.
fn not_saved(failed: Option<String>, restored: bool) -> String {
    let why = failed.unwrap_or_else(|| "mouse tidak menyimpan setting".into());
    let state = if restored { "setting lama sudah dikembalikan" } else { "setting lama TIDAK bisa dipastikan kembali, cek setting mouse" };
    format!("{why}; {state}")
}

// ---------- driver ----------

pub struct Aj200p {
    dev: Option<hid::Device>,
    product: &'static Product,
    wireless: bool,
    battery: Option<u8>,
    charging: bool,
    raw: Option<Raw>,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Aj200p {
    fn default() -> Self {
        Aj200p { dev: None, product: &PRODUCTS[0], wireless: false, battery: None, charging: false, raw: None, present: Vec::new(), #[cfg(test)] sim: None }
    }
}

impl Aj200p {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect()
    }

    /// One request and the data of its reply.
    fn exchange(&mut self, cmd: u8, payload: &[u8]) -> Result<Vec<u8>, String> {
        let f = request(cmd, payload);
        let (settings, dpi) = self.raw.as_ref().map_or((None, None), |r| (Some(r.settings.clone()), Some(r.dpi.clone())));
        let rates = (self.product.rates(false), self.product.rates(true));
        if !allowed(&f, rates, settings.as_deref(), dpi.as_deref()) {
            return Err("perintah AJ200P tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.exchange(&f).ok_or_else(|| "tidak dijawab".to_string());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 160];
        while dev.read_timeout(&mut buf, 0)? > 0 {}
        dev.write_report(OUT_ID, &f)?;
        let end = Instant::now() + WAIT;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            if n >= 4 && matches!(buf[0], 0x0A | 0x0B) && buf[1] == cmd {
                return reply_data(cmd, &buf[1..n]).ok_or_else(|| format!("perintah 0x{cmd:02X} ditolak mouse"));
            }
        }
        Err("AJ200P tidak menjawab (bangunkan mouse)".into())
    }

    fn info(&mut self) -> Result<u8, String> {
        let d = self.exchange(C_INFO, &[])?;
        if d.len() != 54 || d[17] > 4 {
            return Err("identitas AJ200P tidak dikenal".into());
        }
        self.wireless = d[16] == 1;
        self.battery = (d[14] <= 100).then_some(d[14]);
        self.charging = !self.wireless && d[13] == 1 && d[14] < 100;
        Ok(d[17])
    }

    fn read_raw(&mut self) -> Result<Raw, String> {
        let profile = self.info()?;
        let settings = self.exchange(C_SETTINGS, &[])?;
        // 30 bytes, one more with the BLE setting, eight more with a flywheel
        let want = 30 + usize::from(self.product.sensor != S3311) + if self.product.flywheel { 8 } else { 0 };
        if settings.len() != want || !(1..=8).contains(&settings[S_COUNT]) || settings[S_ACTIVE] >= settings[S_COUNT] {
            return Err("blok setting AJ200P tidak dikenal".into());
        }
        let dpi = self.exchange(C_DPI, &[])?;
        if dpi.len() != if self.product.sensor == S3955 { 64 } else { 48 } {
            return Err("tabel DPI AJ200P tidak dikenal".into());
        }
        if self.info()? != profile {
            return Err("profil mouse berganti saat dibaca".into());
        }
        let raw = Raw { profile, settings, dpi };
        self.raw = Some(raw.clone());
        Ok(raw)
    }

    fn settings_of(&self, raw: &Raw) -> Settings {
        parse_settings(raw, self.wireless, self.product.sensor != S3311)
    }

    fn publish(&self, cx: &Ctx, raw: &Raw, ev: Event) {
        let set = self.settings_of(raw);
        let limits = Limits { rates_hz: Some(self.product.rates(self.wireless).to_vec()), ..Default::default() };
        let (battery, charging) = (self.battery, self.charging);
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(limits);
                if battery.is_some() {
                    s.battery = Some(Battery { percent: battery, charging, ..Battery::now() });
                }
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    fn write_block(&mut self, cmd: u8, data: &[u8]) -> Result<(), String> {
        self.exchange(cmd, data)?;
        #[cfg(test)]
        if self.sim.is_some() {
            return Ok(());
        }
        sleep(SETTLE);
        Ok(())
    }
}

impl Driver for Aj200p {
    fn caps(&self) -> &'static Caps {
        match self.product.sensor {
            _ if self.dev.is_none() => &CAPS,
            S3311 => &CAPS_3311,
            S3395 => &CAPS_3395,
            S3950 => &CAPS,
            S3955 => &CAPS_3955,
        }
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        let mut last = None;
        for &pid in &present {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            let Some(product) = PRODUCTS.iter().find(|p| p.pid == pid) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    (self.dev, self.product, self.raw) = (Some(d), product, None);
                    match self.info() {
                        Ok(_) => {
                            self.present = present;
                            let wireless = self.wireless;
                            cx.update(|s| {
                                s.connected = true;
                                s.responding = true;
                                s.cable = !wireless;
                                s.mode = Some(if wireless { "2.4 GHz".into() } else { "Kabel USB".into() });
                                s.error = None;
                                s.unknown_model = false;
                                s.firmware = Some(Firmware { name: product.name.into(), receiver: String::new(), mouse: String::new(), model: product.name.into(), max_dpi: product.max_dpi });
                            });
                            return Connect::Ok;
                        }
                        Err(e) => {
                            self.release();
                            last = Some(e);
                        }
                    }
                }
                Err(e) => last = Some(format!("gagal membuka AJ200P: {e}")),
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
        self.raw = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_raw() {
            Ok(raw) => self.publish(cx, &raw, Event::Changed),
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        self.info().ok()?;
        self.battery.map(|p| Battery { percent: Some(p), charging: self.charging, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &raw, Event::Reread);
        Ok(Some(self.settings_of(&raw)))
    }

    fn pump(&mut self, _cx: &Ctx) {
        if let Some(dev) = self.dev.as_mut() {
            let mut buf = [0u8; 160];
            while dev.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {}
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let raw = self.read_raw().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = self.settings_of(&raw);
        let caps = self.caps();
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(caps, self.product.max_dpi, &fix(new.clone()), &fix(cur.clone()))?;
        let mut settings = raw.settings.clone();
        let mut dpi = raw.dpi.clone();
        for i in 0..cur.dpi_count as usize {
            if new.dpi[i] != cur.dpi[i] {
                patch_stage(&mut dpi, i, new.dpi[i])?;
            }
        }
        settings[S_ACTIVE] = new.active_stage - 1;
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = RATES[new.rate_idx as usize - 1];
            if !self.product.rates(self.wireless).contains(&hz) {
                return Err(format!("polling {hz} Hz tidak didukung receiver atau kabel ini"));
            }
            let code = RATE_CODE[RATE_HZ.iter().position(|&h| h == hz).ok_or("polling rate tidak valid")?];
            settings[if self.wireless { S_WIRELESS_RATE } else { S_WIRED_RATE }] = code;
        }
        settings[S_DEBOUNCE] = new.debounce_ms;
        for (k, v) in &new.extras {
            let at = match k.as_str() {
                "lod" => S_LOD,
                "motion_sync" => S_MOTION,
                "angle_snap" => S_SNAP,
                _ => return Err(format!("setting {k} tidak dikenal")),
            };
            if cur.extras.get(k) != Some(v) {
                settings[at] = *v as u8;
            }
        }
        let mut writes: Vec<(u8, &Vec<u8>, &Vec<u8>)> = Vec::new();
        if dpi != raw.dpi {
            writes.push((C_SET_DPI, &dpi, &raw.dpi));
        }
        if settings != raw.settings {
            writes.push((C_SET_SETTINGS, &settings, &raw.settings));
        }
        let mut failed = None;
        for (cmd, next, _) in &writes {
            if let Err(e) = self.write_block(*cmd, next) {
                failed = Some(e);
                break;
            }
        }
        let got = self.read_raw();
        let ok = failed.is_none() && got.as_ref().is_ok_and(|g| g.profile == raw.profile && g.settings == settings && g.dpi == dpi);
        if ok {
            self.publish(cx, got.as_ref().unwrap(), Event::Changed);
            return Ok(());
        }
        // put the old blocks back, unless the mouse says another profile is active now
        let now_profile = got.as_ref().map(|g| g.profile).ok().or_else(|| self.info().ok());
        if now_profile.is_none_or(|p| p == raw.profile) {
            // the whitelist compares with the last read; for the old DPI table (a stage may have X other than Y) that
            // is the one read before the write
            if let Some(r) = self.raw.as_mut() {
                r.dpi = raw.dpi.clone();
            }
            for (cmd, _, old) in &writes {
                let _ = self.write_block(*cmd, old);
            }
        }
        let after = self.read_raw();
        if let Ok(r) = &after {
            self.publish(cx, r, Event::Changed);
        }
        Err(not_saved(failed, after.is_ok_and(|r| r.profile == raw.profile && r.settings == raw.settings && r.dpi == raw.dpi)))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub struct Sim {
        pub settings: Vec<u8>,
        pub dpi: Vec<u8>,
        pub stuck: bool,
        /// Ignores this command.
        pub deaf: Option<u8>,
        /// Every read fails once something was written.
        pub blind: bool,
        pub writes: Vec<u8>,
    }

    impl Sim {
        pub fn exchange(&mut self, f: &[u8; BODY]) -> Option<Vec<u8>> {
            let data = f[2..2 + f[1] as usize].to_vec();
            if self.blind && !self.writes.is_empty() && matches!(f[0], C_INFO | C_SETTINGS | C_DPI) {
                return None;
            }
            Some(match f[0] {
                C_INFO => {
                    let mut d = vec![0u8; 54];
                    (d[14], d[16]) = (70, 1);
                    d
                }
                C_SETTINGS => self.settings.clone(),
                C_DPI => self.dpi.clone(),
                c => {
                    self.writes.push(c);
                    if !self.stuck && self.deaf != Some(c) {
                        if c == C_SET_DPI {
                            self.dpi = data;
                        } else {
                            self.settings = data;
                        }
                    }
                    vec![]
                }
            })
        }
    }

    const R4: (&[u16], &[u16]) = (&RATES, &RATE_HZ_4K);
    const RATE_HZ_4K: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];

    fn sim(len: usize) -> Sim {
        let mut settings = vec![0u8; if len == 48 { 31 } else { 39 }];
        (settings[0], settings[1], settings[S_COUNT], settings[S_ACTIVE], settings[S_DEBOUNCE], settings[S_LOD]) = (1, 1, 3, 1, 4, 1);
        let mut dpi = vec![0u8; len];
        for i in 0..8 {
            patch_stage(&mut dpi, i, 800 * (i as u16 + 1)).unwrap();
            dpi[(i + 1) * (len / 8) - 1] = 0xAB;
        }
        Sim { settings, dpi, stuck: false, deaf: None, blind: false, writes: vec![] }
    }

    fn driver(pid: u16) -> Aj200p {
        let product = PRODUCTS.iter().find(|p| p.pid == pid).unwrap();
        Aj200p { product, sim: Some(sim(if product.sensor == S3955 { 64 } else { 48 })), ..Default::default() }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    #[test]
    fn frames_and_replies() {
        assert_eq!(request(C_INFO, &[])[..3], [0x13, 0, 0]);
        let mut body = [0u8; 127];
        (body[0], body[1]) = (C_DPI, 48);
        assert_eq!(reply_data(C_DPI, &body).unwrap().len(), 48);
        body[2] = 1;
        assert!(reply_data(C_DPI, &body).is_none());
        let mut s = [0u8; 127];
        (s[0], s[1]) = (C_SETTINGS, 32);
        assert_eq!(reply_data(C_SETTINGS, &s).unwrap().len(), 31);
    }

    #[test]
    fn dpi_both_layouts_keep_colours() {
        for len in [48, 64] {
            let mut t = vec![0u8; len];
            let st = len / 8;
            t[st - 1] = 0x77;
            patch_stage(&mut t, 0, 26000).unwrap();
            assert_eq!(stage(&t, 0), (26000, 26000));
            assert_eq!(t[st - 1], 0x77);
        }
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        let s = sim(48);
        assert!(!allowed(&request(0x16, &[0; 21]), R4, Some(&s.settings), Some(&s.dpi)));
        assert!(!allowed(&request(0x21, &[1]), R4, None, None));
        assert!(!allowed(&request(C_SET_SETTINGS, &s.settings), R4, None, None));
        let mut fast = s.settings.clone();
        fast[S_WIRELESS_RATE] = 64;
        assert!(!allowed(&request(C_SET_SETTINGS, &fast), R4, Some(&s.settings), None), "8000 Hz over a 4K link");
        assert!(allowed(&request(C_SET_SETTINGS, &fast), (&RATES, &RATES), Some(&s.settings), None));
        fast[S_WIRELESS_RATE] = 1;
        fast[S_WIRED_RATE] = 64;
        assert!(allowed(&request(C_SET_SETTINGS, &fast), R4, Some(&s.settings), None));
        assert!(!allowed(&request(C_SET_SETTINGS, &fast), (&RATES_1K, &RATES_1K), Some(&s.settings), None));
        let mut count = s.settings.clone();
        count[S_COUNT] = 4;
        assert!(!allowed(&request(C_SET_SETTINGS, &count), R4, Some(&s.settings), None));
        let mut colour = s.dpi.clone();
        colour[5] = 1;
        assert!(!allowed(&request(C_SET_DPI, &colour), R4, None, Some(&s.dpi)));
    }

    #[test]
    fn reads_applies_and_rolls_back() {
        let cx = ctx();
        for pid in [0xED0A, 0xED1C] {
            let mut d = driver(pid);
            if pid == 0xED1C {
                d.sim.as_mut().unwrap().settings.resize(39, 0);
            }
            if pid == 0xED0A {
                d.sim.as_mut().unwrap().settings.resize(31, 0);
            }
            d.read_all(&cx);
            let mut s = cx.state().settings.unwrap();
            assert_eq!((s.dpi_count, s.active_stage, s.dpi[2]), (3, 2, 2400));
            assert_eq!(cx.state().battery.unwrap().percent, Some(70));
            s.dpi[0] = 1600;
            s.active_stage = 3;
            s.rate_idx = 6;
            s.debounce_ms = 2;
            s.extras.insert("angle_snap".into(), 1);
            d.apply_settings(&cx, s.clone()).unwrap();
            let sim = d.sim.as_ref().unwrap();
            assert_eq!(stage(&sim.dpi, 0), (1600, 1600));
            assert_eq!((sim.settings[0], sim.settings[1], sim.settings[S_ACTIVE], sim.settings[S_SNAP]), (32, 1, 2, 1));
            d.sim.as_mut().unwrap().stuck = true;
            s.debounce_ms = 9;
            assert!(d.apply_settings(&cx, s).is_err());
        }
    }

    /// AJAZZ's catalogue (OpenMouse aj200p-products.ts).
    #[test]
    fn rates_per_product_and_link() {
        for p in &PRODUCTS {
            let (cable, air) = (p.rates(false), p.rates(true));
            match p.pid {
                0xED03 | 0xED05 | 0xED06 | 0xED00 => assert_eq!((cable, air), (&RATES_1K[..], &RATES_1K[..])),
                0xED0B | 0xED0C | 0xFC0C => assert_eq!((cable, air), (&RATE_HZ[..], &[250, 500, 1000, 2000, 4000, 8000][..])),
                0xFC1E | 0xED1B | 0xED1C | 0xFC1C | 0xED25 | 0xED26 | 0xFC26 => assert_eq!((cable, air), (&RATE_HZ[..], &RATE_HZ[..])),
                _ => assert_eq!((cable, air), (&RATE_HZ[..], &RATE_HZ_4K[..]), "{:04X}", p.pid),
            }
        }
    }

    #[test]
    fn eight_k_only_where_the_receiver_takes_it() {
        let cx = ctx();
        for (pid, len, ok) in [(0xED0A, 31, false), (0xED1C, 39, true)] {
            let mut d = driver(pid);
            d.sim.as_mut().unwrap().settings.resize(len, 0);
            d.read_all(&cx);
            assert_eq!(cx.state().limits.unwrap().rates_hz.unwrap().contains(&8000), ok);
            let mut s = cx.state().settings.unwrap();
            s.rate_idx = 7;
            assert_eq!(d.apply_settings(&cx, s).is_ok(), ok);
            assert_eq!(d.sim.as_ref().unwrap().settings[S_WIRELESS_RATE], if ok { 64 } else { 1 });
        }
    }

    #[test]
    fn caps_and_ids_agree() {
        let listed = PRODUCTS.iter().map(|p| p.pid).collect::<Vec<_>>();
        assert_eq!(listed, USB_IDS.iter().map(|i| i.1).collect::<Vec<_>>());
        assert!(!CAPS.verified && !CAPS_3311.rates_hz.contains(&2000));
    }

    /// Stage 1 has another DPI on Y than on X: a failed change puts both back after the new table was read.
    #[test]
    fn a_separate_y_dpi_is_put_back() {
        for (pid, len, y) in [(0xED0A, 31, 1), (0xED1C, 39, 3)] {
            let cx = ctx();
            let mut d = driver(pid);
            let sim = d.sim.as_mut().unwrap();
            sim.settings.resize(len, 0);
            sim.dpi[y] ^= 0x04;
            sim.deaf = Some(C_SET_SETTINGS);
            let old = sim.dpi.clone();
            assert_ne!(stage(&old, 0).0, stage(&old, 0).1);
            d.read_all(&cx);
            let mut s = cx.state().settings.unwrap();
            s.dpi[0] = 1600;
            s.debounce_ms = 9;
            let e = d.apply_settings(&cx, s).unwrap_err();
            assert!(e.contains("sudah dikembalikan"), "{e}");
            let sim = d.sim.as_ref().unwrap();
            assert_eq!(sim.writes.iter().filter(|&&c| c == C_SET_DPI).count(), 2);
            assert_eq!(sim.dpi, old);
        }
    }

    #[test]
    fn a_failed_read_back_still_rolls_back_and_says_so() {
        let cx = ctx();
        let mut d = driver(0xED0A);
        d.sim.as_mut().unwrap().settings.resize(31, 0);
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[0] = 1600;
        d.sim.as_mut().unwrap().stuck = true;
        assert!(d.apply_settings(&cx, s.clone()).unwrap_err().contains("sudah dikembalikan"));
        let sim = d.sim.as_mut().unwrap();
        (sim.stuck, sim.blind) = (false, true);
        sim.writes.clear();
        let old = sim.dpi.clone();
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("TIDAK"));
        assert_eq!(d.sim.as_ref().unwrap().dpi, old);
    }
}
