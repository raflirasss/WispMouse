// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/microsoft/index.ts, src/drivers/microsoft/hid.ts,
// src/drivers/microsoft/hid.test.ts, docs/intellimouse-limitation.md
//! Microsoft Pro IntelliMouse (045E:082A) and Classic IntelliMouse (045E:0823), wired only.
//!
//! One property protocol (docs/microsoft-protocol.md):
//! - write: feature report 0x24 `[property, len, data...]`, zero-padded (Pro 73 bytes, Classic 32, report ID included);
//! - read: feature report 0x24 `[read property, 0x01]`, then the answer is input report 0x27
//!   `[0x27, property, 0, len, data...]` (Classic: one more 0 byte before the data).
//!
//! On Windows the answer cannot be read with ReadFile: the Classic sits on a Consumer Control collection (input
//! reports are kept by the OS) and the Pro's interrupt report is only an acknowledgement with zeroed data. Both answer a
//! GET_REPORT(input 0x27) control transfer with the real data (`HidD_GetInputReport`), which is what this driver uses,
//! on its own non-overlapped handle (hid.rs has no input-report GET).
//!
//! Properties (read / write): DPI 0x97 / 0x96, polling 0x84 / 0x83 (Pro), lift-off 0xB6 / 0xB8 (Pro), tail light colour
//! 0xB3 / 0xB2 (Pro). Every write is checked by `allowed()`, read back, and put back when the read-back differs.
//! Nothing else is ever sent: no firmware, no reset. The Classic's polling is fixed (1000 Hz) and has no LOD or light.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Lighting, Onboard};
use crate::hid;
use crate::protocol::{Battery, Firmware, Light, Settings, STAGES};

pub const VID: u16 = 0x045E;
pub const PID_PRO: u16 = 0x082A;
pub const PID_CLASSIC: u16 = 0x0823;

const RID_WRITE: u8 = 0x24;
const RID_READ: u8 = 0x27;
/// Second byte of a read request (OpenMouse: "read mode").
const READ_MODE: u8 = 0x01;

const DPI_W: u8 = 0x96;
const DPI_R: u8 = 0x97;
const RATE_W: u8 = 0x83;
const RATE_R: u8 = 0x84;
const LOD_W: u8 = 0xB8;
const LOD_R: u8 = 0xB6;
const COLOR_W: u8 = 0xB2;
const COLOR_R: u8 = 0xB3;

const MODE_CABLE: &str = "Kabel USB";
/// How long a read waits for the answer (OpenMouse: polls up to 1 s, first after 50 ms, then every 10 ms).
const READ_WAIT: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Pro,
    Classic,
}

pub struct Model {
    pub caps: &'static Caps,
    pub kind: Kind,
    pub pid: u16,
    page: u16,
    usage: u16,
    /// Feature report 0x24 length with the report ID (OpenMouse `getWriteLength`).
    write_len: usize,
    /// First data byte of an answer, after the report ID (OpenMouse `getReadOffset` + 1).
    data_at: usize,
    /// Wait after a write (OpenMouse: Pro 250 ms, Classic 50 ms).
    settle_ms: u64,
}

/// Pro: (code, Hz) of property 0x83 / 0x84.
const PRO_RATES: [(u8, u16); 3] = [(0x02, 125), (0x01, 500), (0x00, 1000)];
const PRO_HZ: &[u16] = &[125, 500, 1000];

/// Pro lift-off: 0 = low, 1 = high. Read values 2..4 are calibrated settings, shown as "?" and never written.
const LOD: &[(u16, &str)] = &[(0, "Rendah"), (1, "Tinggi")];
static PRO_EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const PRO_ONBOARD: Onboard = Onboard {
    lighting: Some(Lighting { stage_colors: false, effects: &[], brightness: (0, 0), speed: (0, 0) }),
    ..super::NO_ONBOARD
};

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], dpi: (u16, u16, u16)) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz: &[],
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 1,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras: &[],
        reset: false,
        onboard: super::NO_ONBOARD,
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &[],
    }
}

pub static CAPS_PRO: Caps = Caps {
    rates_hz: PRO_HZ,
    extras: &PRO_EXTRAS,
    onboard: PRO_ONBOARD,
    usb_ids: &[(VID, PID_PRO)],
    ..caps("ms-pro-intellimouse", "Microsoft Pro IntelliMouse", &["Pro IntelliMouse"], (200, 16000, 50))
};

pub static CAPS_CLASSIC: Caps = Caps {
    usb_ids: &[(VID, PID_CLASSIC)],
    ..caps("ms-classic-intellimouse", "Microsoft Classic IntelliMouse", &["Classic IntelliMouse"], (400, 3200, 200))
};

pub static PRO: Model = Model {
    caps: &CAPS_PRO,
    kind: Kind::Pro,
    pid: PID_PRO,
    page: 0xFF07,
    usage: 0x0212,
    write_len: 73,
    data_at: 4,
    settle_ms: 250,
};

pub static CLASSIC: Model = Model {
    caps: &CAPS_CLASSIC,
    kind: Kind::Classic,
    pid: PID_CLASSIC,
    page: 0x000C,
    usage: 0x0001,
    write_len: 32,
    data_at: 5,
    settle_ms: 50,
};

// ---------- frames ----------

impl Model {
    /// Read request for `prop`, as OpenMouse `readProperty` builds it (without the report ID).
    pub fn read_req(&self, prop: u8) -> Vec<u8> {
        let mut f = vec![0u8; self.write_len - 1];
        f[0] = prop;
        f[1] = READ_MODE;
        f
    }

    /// Write of `prop` with `data` (OpenMouse `writeProperty`, without the report ID).
    pub fn write_req(&self, prop: u8, data: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; self.write_len - 1];
        f[0] = prop;
        f[1] = data.len() as u8;
        f[2..2 + data.len()].copy_from_slice(data);
        f
    }

    pub fn dpi_req(&self, dpi: u16) -> Vec<u8> {
        let [lo, hi] = dpi.to_le_bytes();
        match self.kind {
            Kind::Pro => self.write_req(DPI_W, &[lo, hi]),
            Kind::Classic => self.write_req(DPI_W, &[0, lo, hi]),
        }
    }

    fn dpi_ok(&self, dpi: u16) -> bool {
        let c = self.caps;
        (c.dpi_min..=c.dpi_max).contains(&dpi) && dpi % c.dpi_step == 0
    }

    /// The only frames this driver sends: the read requests of this model's properties and the writes OpenMouse
    /// builds, with values inside the model's limits. Everything else (other properties, other lengths) is refused.
    pub fn allowed(&self, f: &[u8]) -> bool {
        if f.len() != self.write_len - 1 || f[2..].iter().skip(4).any(|&b| b != 0) {
            return false;
        }
        let pro = self.kind == Kind::Pro;
        let tail_zero = |from: usize| f[from..].iter().all(|&b| b == 0);
        match (f[0], f[1]) {
            (DPI_R, READ_MODE) => tail_zero(2),
            (RATE_R | LOD_R | COLOR_R, READ_MODE) => pro && tail_zero(2),
            (DPI_W, 2) if pro => self.dpi_ok(u16::from_le_bytes([f[2], f[3]])) && tail_zero(4),
            (DPI_W, 3) if !pro => f[2] == 0 && self.dpi_ok(u16::from_le_bytes([f[3], f[4]])) && tail_zero(5),
            (RATE_W, 1) => pro && PRO_RATES.iter().any(|(c, _)| *c == f[2]) && tail_zero(3),
            (LOD_W, 1) => pro && f[2] <= 1 && tail_zero(3),
            (COLOR_W, 3) => pro && tail_zero(5),
            _ => false,
        }
    }

    /// Data of an answer to `prop` (report 0x27, the property echoed), or None when it is not that answer.
    pub fn answer<'a>(&self, prop: u8, r: &'a [u8]) -> Option<&'a [u8]> {
        (r.len() > self.data_at && r[0] == RID_READ && r[1] == prop).then(|| &r[self.data_at..])
    }

    pub fn parse_dpi(&self, r: &[u8]) -> Option<u16> {
        let d = self.answer(DPI_R, r)?;
        let v = u16::from_le_bytes([d[0], *d.get(1)?]);
        // the Pro's interrupt acknowledgement carries zeros: never taken as a DPI
        self.dpi_ok(v).then_some(v)
    }
}

pub fn parse_rate(m: &Model, r: &[u8]) -> Option<u16> {
    let code = *m.answer(RATE_R, r)?.first()?;
    PRO_RATES.iter().find(|(c, _)| *c == code).map(|(_, hz)| *hz)
}

/// Raw lift-off value (0 low, 1 high, 2..4 calibrated).
pub fn parse_lod(m: &Model, r: &[u8]) -> Option<u8> {
    m.answer(LOD_R, r)?.first().copied()
}

pub fn parse_color(m: &Model, r: &[u8]) -> Option<[u8; 3]> {
    let d = m.answer(COLOR_R, r)?;
    Some([d[0], *d.get(1)?, *d.get(2)?])
}

fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([b(0)?, b(2)?, b(4)?])
}

// ---------- transport ----------

/// What the mouse holds: DPI, polling (Pro), raw lift-off (Pro).
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub dpi: u16,
    pub hz: Option<u16>,
    pub lod: Option<u8>,
}

pub fn settings_of(m: &Model, h: &Held) -> Settings {
    let mut dpi = [0u16; STAGES];
    dpi[0] = h.dpi;
    let rate_idx = h.hz.and_then(|hz| m.caps.rates_hz.iter().position(|&r| r == hz)).map_or(0, |i| i as u8 + 1);
    let mut extras = BTreeMap::new();
    if let Some(l) = h.lod.filter(|&l| m.kind == Kind::Pro && l <= 1) {
        extras.insert("lod".to_string(), l as u16);
    }
    Settings { rate_idx, dpi_count: 1, active_stage: 1, dpi, scroll_reversed: false, debounce_ms: 0, extras }
}

/// A non-overlapped handle on the property collection: feature reports out, GET_REPORT(input) in.
struct Link {
    handle: windows_sys::Win32::Foundation::HANDLE,
    feature_len: usize,
    input_len: usize,
    path: String,
    col: hid::Collection,
}

// Only used from the HID worker thread.
unsafe impl Send for Link {}

impl Link {
    fn open(path: &str) -> Result<Link, String> {
        use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
        let col = hid::collection(path).ok_or("info collection tidak terbaca")?;
        #[cfg(test)]
        if crate::replay::on() {
            let handle = std::ptr::null_mut();
            hid::note_opened(path);
            return crate::replay::open(path, false).map(|col| Link { handle, feature_len: col.feature_len as usize, input_len: col.in_len as usize, path: path.into(), col });
        }
        let w: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        // read/write first; the Classic's Consumer Control collection may only open query-only (feature and
        // GET_REPORT still work on such a handle)
        for access in [GENERIC_READ | GENERIC_WRITE, 0] {
            let h = unsafe { CreateFileW(w.as_ptr(), access, share, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
            if h != INVALID_HANDLE_VALUE {
                hid::note_opened(path);
                return Ok(Link { handle: h, feature_len: col.feature_len as usize, input_len: col.in_len as usize, path: path.into(), col });
            }
        }
        Err(format!("membuka device gagal (kode {})", unsafe { windows_sys::Win32::Foundation::GetLastError() }))
    }

    fn set_feature(&mut self, data: &[u8]) -> Result<(), String> {
        let mut buf = vec![0u8; self.feature_len.max(data.len() + 1)];
        buf[0] = RID_WRITE;
        buf[1..1 + data.len()].copy_from_slice(data);
        let r = self.set_feature_raw(&buf);
        crate::rec::call(&self.path, self.col, "set_feature", Some(RID_WRITE), Some(&buf), r.as_ref().map(|_| None).map_err(String::as_str));
        r
    }

    fn set_feature_raw(&mut self, buf: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return crate::replay::set_feature(&self.path, buf);
        }
        let ok = unsafe {
            windows_sys::Win32::Devices::HumanInterfaceDevice::HidD_SetFeature(self.handle, buf.as_ptr() as _, buf.len() as u32)
        };
        if ok {
            Ok(())
        } else {
            Err(format!("set feature gagal (kode {})", unsafe { windows_sys::Win32::Foundation::GetLastError() }))
        }
    }

    fn get_input(&mut self) -> Result<Vec<u8>, String> {
        let r = self.get_input_raw();
        crate::rec::call(&self.path, self.col, "get_input", Some(RID_READ), None, r.as_deref().map(Some).map_err(String::as_str));
        r
    }

    fn get_input_raw(&mut self) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return crate::replay::get(&self.path, "get_input", RID_READ);
        }
        let mut buf = vec![0u8; self.input_len.max(8)];
        buf[0] = RID_READ;
        let ok = unsafe {
            windows_sys::Win32::Devices::HumanInterfaceDevice::HidD_GetInputReport(self.handle, buf.as_mut_ptr() as _, buf.len() as u32)
        };
        if ok {
            Ok(buf)
        } else {
            Err(format!("get input report gagal (kode {})", unsafe { windows_sys::Win32::Foundation::GetLastError() }))
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.handle) };
        }
    }
}

// ---------- driver ----------

pub struct Microsoft {
    model: &'static Model,
    link: Option<Link>,
    open: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Microsoft {
    pub fn new(model: &'static Model) -> Self {
        Microsoft {
            model,
            link: None,
            open: false,
            #[cfg(test)]
            sim: None,
        }
    }

    fn send(&mut self, f: &[u8]) -> Result<(), String> {
        if !self.model.allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist {}", &f[..f.len().min(6)], self.model.caps.name));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.set_feature(f);
        }
        self.link.as_mut().ok_or("device belum dibuka")?.set_feature(f)
    }

    fn get(&mut self) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return Ok(s.get_input());
        }
        self.link.as_mut().ok_or("device belum dibuka")?.get_input()
    }

    fn pause(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    /// Read request for `prop`, then GET_REPORT(0x27) until it answers `prop` (or READ_WAIT runs out).
    fn read(&mut self, prop: u8) -> Result<Vec<u8>, String> {
        let req = self.model.read_req(prop);
        self.send(&req)?;
        self.pause(50);
        let end = Instant::now() + READ_WAIT;
        loop {
            if let Ok(r) = self.get() {
                if self.model.answer(prop, &r).is_some() {
                    return Ok(r);
                }
            }
            if Instant::now() >= end {
                return Err("mouse tidak menjawab".into());
            }
            self.pause(10);
        }
    }

    fn read_dpi(&mut self) -> Result<u16, String> {
        let r = self.read(DPI_R)?;
        self.model.parse_dpi(&r).ok_or_else(|| "balasan DPI tidak dikenal".into())
    }

    fn read_held(&mut self) -> Result<Held, String> {
        let dpi = self.read_dpi()?;
        if self.model.kind == Kind::Classic {
            return Ok(Held { dpi, hz: None, lod: None });
        }
        let hz = self.read(RATE_R).ok().and_then(|r| parse_rate(self.model, &r));
        let lod = self.read(LOD_R).ok().and_then(|r| parse_lod(self.model, &r));
        Ok(Held { dpi, hz, lod })
    }

    fn read_settings(&mut self) -> Result<Settings, String> {
        Ok(settings_of(self.model, &self.read_held()?))
    }

    fn read_color(&mut self) -> Option<[u8; 3]> {
        if self.model.kind != Kind::Pro {
            return None;
        }
        let r = self.read(COLOR_R).ok()?;
        parse_color(self.model, &r)
    }

    fn light_of(c: Option<[u8; 3]>) -> Option<Light> {
        c.map(|c| Light { colors: vec![Some(hex(c))], effect: None, brightness: None, speed: None })
    }

    /// Writes `f`, waits, and reads `prop` back with `check`. A read-back that differs puts `undo` back.
    fn write_checked(&mut self, f: Vec<u8>, undo: Vec<u8>, read: impl Fn(&mut Self) -> Result<bool, String>) -> Result<(), String> {
        self.send(&f).map_err(|e| format!("tulis setting gagal: {e}"))?;
        self.pause(self.model.settle_ms);
        match read(self) {
            Ok(true) => Ok(()),
            got => {
                let _ = self.send(&undo);
                self.pause(self.model.settle_ms);
                Err(match got {
                    Ok(_) => "read-back tidak cocok dengan yang ditulis".into(),
                    Err(e) => format!("read-back gagal: {e}"),
                })
            }
        }
    }
}

impl Driver for Microsoft {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let m = self.model;
        if !hid::present(VID, m.pid) {
            return Connect::Absent;
        }
        let Some(path) = hid::find_collection(VID, m.pid, None, m.page, Some(m.usage)) else { return Connect::Absent };
        match Link::open(&path) {
            Ok(l) => self.link = Some(l),
            Err(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                return Connect::Failed;
            }
        }
        self.open = true;
        let caps = m.caps;
        cx.update(|s| {
            s.connected = true;
            s.responding = false;
            s.cable = true;
            s.battery_none = true;
            s.mode = Some(MODE_CABLE.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: caps.name.into(),
                receiver: String::new(),
                mouse: format!("{:04X}", m.pid),
                model: caps.name.into(),
                max_dpi: caps.dpi_max,
            });
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn release(&mut self) {
        self.link = None;
        self.open = false;
    }

    fn plug_changed(&mut self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return false;
        }
        !hid::present(VID, self.model.pid)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let set = self.read_settings();
        let light = if set.is_ok() { Self::light_of(self.read_color()) } else { None };
        cx.update(|s| match set {
            Ok(set) => {
                s.settings = Some(set);
                s.light = light;
                s.responding = true;
                s.error = None;
            }
            Err(e) => {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }
        });
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }

    /// No DPI button events are read; the mouse is read again right before a one-field change.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let set = self.read_settings().map_err(|_| "Mouse tidak menjawab; tidak ada yang ditulis".to_string())?;
        let s = set.clone();
        cx.update(|st| st.settings = Some(s));
        Ok(Some(set))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        let held = self.read_held().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings_of(m, &held);
        check_settings(m.caps, m.caps.dpi_max, &new, &cur)?;
        let mut res = Ok(());
        if new.dpi[0] != cur.dpi[0] {
            let want = new.dpi[0];
            res = self.write_checked(m.dpi_req(want), m.dpi_req(held.dpi), |d| Ok(d.read_dpi()? == want));
        }
        if res.is_ok() && m.kind == Kind::Pro && new.rate_idx != cur.rate_idx && new.rate_idx > 0 {
            let hz = m.caps.rates_hz[new.rate_idx as usize - 1];
            let code = PRO_RATES.iter().find(|(_, h)| *h == hz).map(|(c, _)| *c).ok_or("polling rate tidak valid")?;
            let undo = held.hz.and_then(|h| PRO_RATES.iter().find(|(_, x)| *x == h)).map(|(c, _)| *c);
            let Some(undo) = undo else { return Err("Polling di mouse tidak terbaca, jadi tidak diubah.".into()) };
            res = self.write_checked(m.write_req(RATE_W, &[code]), m.write_req(RATE_W, &[undo]), |d| {
                let r = d.read(RATE_R)?;
                Ok(parse_rate(d.model, &r) == Some(hz))
            });
        }
        let lod_new = new.extras.get("lod").copied();
        if res.is_ok() && m.kind == Kind::Pro && lod_new.is_some() && lod_new != cur.extras.get("lod").copied() {
            let want = lod_new.unwrap_or_default() as u8;
            // a calibrated value (2..4) cannot be written back: leave it
            let Some(undo) = held.lod.filter(|&l| l <= 1) else {
                return Err("Lift-off di mouse memakai kalibrasi, jadi tidak diubah.".into());
            };
            res = self.write_checked(m.write_req(LOD_W, &[want]), m.write_req(LOD_W, &[undo]), |d| {
                let r = d.read(LOD_R)?;
                Ok(parse_lod(d.model, &r) == Some(want))
            });
        }
        let after = self.read_settings();
        cx.update(|s| {
            if let Ok(a) = &after {
                s.settings = Some(a.clone());
                s.responding = true;
                s.error = None;
            }
        });
        res
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        if self.model.kind != Kind::Pro {
            return Err("Mouse ini belum mendukung atur lampu.".into());
        }
        let Some(want) = new.colors.first().cloned().flatten() else { return Ok(()) };
        let want = parse_hex(&want).ok_or("warna tidak valid")?;
        let old = self.read_color().ok_or("baca warna gagal, tidak ada yang ditulis")?;
        if old == want {
            return Ok(());
        }
        let m = self.model;
        let res = self.write_checked(m.write_req(COLOR_W, &want), m.write_req(COLOR_W, &old), |d| Ok(d.read_color() == Some(want)));
        let now = Self::light_of(self.read_color());
        cx.update(|s| {
            if now.is_some() {
                s.light = now;
            }
        });
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::State;
    use std::sync::{Arc, Mutex};

    /// A simulated IntelliMouse: answers read requests with GET_REPORT data like the real firmware.
    pub struct Sim {
        pub kind: Kind,
        pub dpi: u16,
        pub rate: u8,
        pub lod: u8,
        pub color: [u8; 3],
        pub last: Option<u8>,
        pub sent: Vec<Vec<u8>>,
        /// Writes of this property are taken but not stored (read-back fails).
        pub ignore: Option<u8>,
    }

    impl Sim {
        pub fn new(kind: Kind) -> Self {
            Sim { kind, dpi: 1600, rate: 0x00, lod: 0, color: [0xFF, 0, 0], last: None, sent: Vec::new(), ignore: None }
        }

        pub fn set_feature(&mut self, f: &[u8]) -> Result<(), String> {
            self.sent.push(f.to_vec());
            if f[1] == READ_MODE && matches!(f[0], DPI_R | RATE_R | LOD_R | COLOR_R) {
                self.last = Some(f[0]);
                return Ok(());
            }
            if self.ignore == Some(f[0]) {
                return Ok(());
            }
            match (f[0], self.kind) {
                (DPI_W, Kind::Pro) => self.dpi = u16::from_le_bytes([f[2], f[3]]),
                (DPI_W, Kind::Classic) => self.dpi = u16::from_le_bytes([f[3], f[4]]),
                (RATE_W, _) => self.rate = f[2],
                (LOD_W, _) => self.lod = f[2],
                (COLOR_W, _) => self.color = [f[2], f[3], f[4]],
                _ => {}
            }
            Ok(())
        }

        /// The firmware's answer layout (OpenMouse hid.test.ts): Pro `[prop, 0, len, data]`, Classic
        /// `[prop, 0, len, 0, data]`, after report ID 0x27.
        pub fn get_input(&mut self) -> Vec<u8> {
            let Some(p) = self.last else { return vec![RID_READ, 0, 0, 0, 0, 0, 0, 0] };
            let data: Vec<u8> = match p {
                DPI_R => self.dpi.to_le_bytes().to_vec(),
                RATE_R => vec![self.rate],
                LOD_R => vec![self.lod],
                _ => self.color.to_vec(),
            };
            let mut r = vec![RID_READ, p, 0, data.len() as u8];
            if self.kind == Kind::Classic {
                r.push(0);
            }
            r.extend(data);
            r.resize(32, 0);
            r
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver(m: &'static Model) -> Microsoft {
        let mut d = Microsoft::new(m);
        d.sim = Some(Sim::new(m.kind));
        d.open = true;
        d
    }

    #[test]
    fn frames_match_openmouse_vectors() {
        // hid.test.ts: Pro setDpi(1600) -> 72 bytes 96 02 40 06; Classic setDpi(3200) -> 31 bytes 96 03 00 80 0C
        let p = PRO.dpi_req(1600);
        assert_eq!((p.len(), &p[..4]), (72, &[0x96, 2, 0x40, 0x06][..]));
        let c = CLASSIC.dpi_req(3200);
        assert_eq!((c.len(), &c[..5]), (31, &[0x96, 3, 0x00, 0x80, 0x0C][..]));
        // polling 125 Hz -> 83 01 02; LOD low -> B8 01 00; colour #00FF00 -> B2 03 00 FF 00
        assert_eq!(&PRO.write_req(RATE_W, &[0x02])[..3], &[0x83, 1, 0x02]);
        assert_eq!(&PRO.write_req(LOD_W, &[0])[..3], &[0xB8, 1, 0]);
        assert_eq!(&PRO.write_req(COLOR_W, &[0, 0xFF, 0])[..5], &[0xB2, 3, 0, 0xFF, 0]);
        assert_eq!(&PRO.read_req(DPI_R)[..2], &[0x97, 0x01]);
        for f in [p, c.clone(), PRO.read_req(DPI_R), PRO.write_req(COLOR_W, &[1, 2, 3])] {
            assert!(PRO.allowed(&f) || CLASSIC.allowed(&f), "{:02X?}", &f[..5]);
        }
        assert!(CLASSIC.allowed(&c));
    }

    #[test]
    fn whitelist_refuses_everything_else() {
        assert!(!PRO.allowed(&PRO.dpi_req(16050))); // above the limit
        assert!(!PRO.allowed(&PRO.dpi_req(1625))); // off the 50 step
        assert!(!CLASSIC.allowed(&CLASSIC.dpi_req(3300)));
        assert!(!PRO.allowed(&CLASSIC.dpi_req(1600))); // wrong length for the Pro
        assert!(!PRO.allowed(&PRO.write_req(RATE_W, &[0x03])));
        assert!(!PRO.allowed(&PRO.write_req(LOD_W, &[2]))); // calibrated values are never written
        assert!(!CLASSIC.allowed(&CLASSIC.write_req(RATE_W, &[0])));
        assert!(!CLASSIC.allowed(&CLASSIC.read_req(COLOR_R)));
        for prop in 0..=255u8 {
            if ![DPI_W, DPI_R, RATE_W, RATE_R, LOD_W, LOD_R, COLOR_W, COLOR_R].contains(&prop) {
                assert!(!PRO.allowed(&PRO.write_req(prop, &[0])), "{prop:02X}");
                assert!(!PRO.allowed(&PRO.read_req(prop)), "{prop:02X}");
            }
        }
        let mut junk = PRO.dpi_req(800);
        junk[40] = 1;
        assert!(!PRO.allowed(&junk));
    }

    #[test]
    fn answers_are_parsed_by_layout() {
        let mut s = Sim::new(Kind::Pro);
        s.dpi = 3200;
        s.last = Some(DPI_R);
        assert_eq!(PRO.parse_dpi(&s.get_input()), Some(3200));
        // the Pro's interrupt acknowledgement (zeros) is not a DPI
        assert_eq!(PRO.parse_dpi(&[RID_READ, DPI_R, 0, 2, 0, 0]), None);
        // another property's answer is not taken
        assert_eq!(PRO.parse_dpi(&[RID_READ, COLOR_R, 0, 3, 0x40, 0x06]), None);
        let mut c = Sim::new(Kind::Classic);
        c.last = Some(DPI_R);
        assert_eq!(CLASSIC.parse_dpi(&c.get_input()), Some(1600));
        s.rate = 0x01;
        s.last = Some(RATE_R);
        assert_eq!(parse_rate(&PRO, &s.get_input()), Some(500));
        s.last = Some(COLOR_R);
        assert_eq!(parse_color(&PRO, &s.get_input()).map(hex), Some("#ff0000".into()));
        assert_eq!(parse_hex("#00FF00"), Some([0, 0xFF, 0]));
        assert_eq!(parse_hex("00FF00"), None);
    }

    #[test]
    fn apply_writes_reads_back_and_rolls_back() {
        let cx = ctx();
        let mut d = driver(&PRO);
        d.read_all(&cx);
        let st = cx.state();
        let mut new = st.settings.clone().unwrap();
        assert_eq!((new.dpi[0], new.rate_idx, new.extras.get("lod")), (1600, 3, Some(&0)));
        assert_eq!(st.light.unwrap().colors, vec![Some("#ff0000".to_string())]);
        new.dpi[0] = 800;
        new.rate_idx = 1;
        new.extras.insert("lod".into(), 1);
        d.apply_settings(&cx, new).unwrap();
        let s = d.sim.as_ref().unwrap();
        assert_eq!((s.dpi, s.rate, s.lod), (800, 0x02, 1));
        assert_eq!(cx.state().settings.unwrap().dpi[0], 800);

        // the mouse takes the DPI write but keeps its value: old value is written back, Err
        d.sim.as_mut().unwrap().ignore = Some(DPI_W);
        let mut new = cx.state().settings.unwrap();
        new.dpi[0] = 1200;
        assert!(d.apply_settings(&cx, new).is_err());
        let sent = &d.sim.as_ref().unwrap().sent;
        assert_eq!(&sent[sent.len() - 4][..4], &[0x96, 2, 0x20, 0x03]); // undo = 800 again
        assert_eq!(d.sim.as_ref().unwrap().dpi, 800);

        // light
        d.sim.as_mut().unwrap().ignore = None;
        let l = Light { colors: vec![Some("#00ff00".into())], ..Default::default() };
        d.apply_light(&cx, &l).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().color, [0, 0xFF, 0]);
    }

    #[test]
    fn classic_has_dpi_only() {
        let cx = ctx();
        let mut d = driver(&CLASSIC);
        d.read_all(&cx);
        let mut new = cx.state().settings.unwrap();
        assert_eq!((new.dpi[0], new.rate_idx, new.extras.len()), (1600, 0, 0));
        assert!(cx.state().light.is_none());
        new.dpi[0] = 3200;
        d.apply_settings(&cx, new.clone()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().dpi, 3200);
        new.dpi[0] = 1700; // off the 200 step
        assert!(d.apply_settings(&cx, new).is_err());
        assert!(d.apply_light(&cx, &Light::default()).is_err());
        // no polling / LOD / light request ever went to the Classic
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|f| matches!(f[0], DPI_R | DPI_W)));
    }

    #[test]
    fn caps_are_sane() {
        for c in [&CAPS_PRO, &CAPS_CLASSIC] {
            assert!(!c.verified && c.settings && c.max_stages == 1 && !c.onboard.stages_editable);
            assert!(c.rates_hz.iter().all(|&r| r < 8000));
        }
        assert!(CAPS_CLASSIC.onboard.lighting.is_none() && CAPS_CLASSIC.extras.is_empty());
    }
}
