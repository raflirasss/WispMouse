// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/coolermaster/index.ts, src/drivers/coolermaster/hid.ts
//! Cooler Master mice on the MM711 protocol (VID 2516, vendor collection FF00 / 0001, report ID 0, 64-byte reports).
//!
//! Frames come from OpenMouse's codec (reverse-engineered there from MasterPlus+ 1.9.6) and are checked against its
//! MM711 hardware captures (`captures/coolermaster-mm711`): handshake `41 80`, performance block read `52 40` / write
//! `51 40`, polling read `52 F0` / write `51 F0` (code 1 / 2 / 4 / 8 = 1000 / 500 / 250 / 125 Hz). Details and sources:
//! docs/coolermaster-protocol.md.
//!
//! - The performance block holds the active stage [4], the stage count [5], 7 X [6..13] and 7 Y [13..20] DPI codes
//!   (DPI = (code + 1) * 100), angle tuning [27] (signed degrees, -30..30) and a flag byte [28] (bit 0 angle snapping,
//!   bits 1..2: 3 = high lift-off, 1 = low). A write is the block as read with only the changed fields replaced; the
//!   whitelist checks every other byte against the block last read.
//! - Never sent: debounce (`52 10` / `51 10`: OpenMouse's codec reads the value at byte 12, its own capture has it at
//!   byte 13), lighting (`28`, `2B`, `A8`), the DPI order table (`9B`), any save, firmware or reset command.
//! - Every write is read back; on a mismatch the old block / polling code goes back and the apply fails.
//! - The mouse does not report DPI-button presses here: the settings are read again every REFRESH_EVERY and right
//!   before every change (`fresh_settings`).
//! - Family: an unlisted 2516 mouse (it has a mouse collection and this 64-byte vendor collection) is identified with
//!   one read of the performance block (`52 40`) and opened only when the reply fits this layout. Such a mouse gets
//!   basic caps (DPI, polling, lift-off) and "model belum dikenal".

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x2516;
pub const PAGE: u16 = 0xFF00;
const USAGE: u16 = 0x0001;
/// Payload bytes of one report (report ID 0 comes before them on the wire).
pub const LEN: usize = 64;
const MODE_CABLE: &str = "Kabel USB";
/// OpenMouse waits up to 1 s for an answer.
const REPLY_WAIT: Duration = Duration::from_millis(1000);
const GAP: Duration = Duration::from_millis(10);
const REFRESH_EVERY: Duration = Duration::from_secs(30);

const HANDSHAKE: [u8; 2] = [0x41, 0x80];
const READ: u8 = 0x52;
const WRITE: u8 = 0x51;
const PERF: u8 = 0x40;
const POLL: u8 = 0xF0;

/// Stages the block holds.
pub const MAX_STAGES: usize = 7;
/// 16000 DPI, the top of MasterPlus+'s range.
const CODE_MAX: u8 = 0x9F;
/// Polling code by `rate_idx` - 1 (rates 125, 250, 500, 1000 Hz).
const CODES: [u8; 4] = [8, 4, 2, 1];
const RATES: &[u16] = &[125, 250, 500, 1000];

/// Mice OpenMouse lists for this protocol: (PID, name).
pub const KNOWN: &[(u16, &str)] = &[(0x0101, "MM711")];

/// OpenMouse: "(byte & 6) == 6 => High LOD, else Low LOD"; the README gives ~2 mm / ~3 mm.
const LOD: &[(u16, &str)] = &[(0, "Rendah (~2 mm)"), (1, "Tinggi (~3 mm)")];
static EXTRAS: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "angle_tune", label: "Angle tune", options: &[] },
];
static BASIC_EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

/// Whether the 51 writes outlive a power cycle is not known (no save command is proven), so the window says they may not.
const ONBOARD: Onboard = Onboard { stages_editable: true, settings_volatile: true, ..super::NO_ONBOARD };
const BASIC_ONBOARD: Onboard = Onboard { settings_volatile: true, ..super::NO_ONBOARD };

pub static CAPS: Caps = Caps {
    id: "coolermaster",
    name: "Cooler Master",
    models: &["Cooler Master MM711"],
    verified: false,
    settings: true,
    dpi_min: 100,
    dpi_max: 16000,
    dpi_step: 100,
    rates_hz: RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: MAX_STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &EXTRAS,
    reset: false,
    onboard: ONBOARD,
    official_app: Some("MasterPlus+"),
    official_msg: "App resmi mouse sedang terbuka",
    // OpenMouse names the app, not its process
    official_exe: None,
    usb_ids: &[(VID, 0x0101)],
};

/// An unlisted mouse of this family: DPI 100..12000 (a range every Cooler Master sensor on this protocol covers, well
/// inside the codec's 16000), polling, lift-off; the stage count stays as the mouse has it.
pub static CAPS_BASIC: Caps = Caps {
    name: "Cooler Master (model belum dikenal)",
    dpi_max: 12000,
    extras: &BASIC_EXTRAS,
    onboard: BASIC_ONBOARD,
    usb_ids: &[],
    ..CAPS
};

// ---------- frames (64 payload bytes; the HID layer puts report ID 0 in front) ----------

fn frame(cmd: u8, sub: u8) -> Vec<u8> {
    let mut f = vec![0u8; LEN];
    f[0] = cmd;
    f[1] = sub;
    f
}

pub fn handshake() -> Vec<u8> {
    frame(HANDSHAKE[0], HANDSHAKE[1])
}

pub fn get_perf() -> Vec<u8> {
    frame(READ, PERF)
}

pub fn get_poll() -> Vec<u8> {
    frame(READ, POLL)
}

/// `51 F0 00 00 code`.
pub fn set_poll(code: u8) -> Vec<u8> {
    let mut f = frame(WRITE, POLL);
    f[4] = code;
    f
}

/// The 64 payload bytes of a reply: an input report with report ID 0 first, or the payload itself.
pub fn payload(r: &[u8]) -> Option<&[u8]> {
    match r.len() {
        n if n > LEN && r[0] == 0 => Some(&r[1..=LEN]),
        LEN => Some(r),
        _ => None,
    }
}

pub fn dpi_of(code: u8) -> u16 {
    (code as u16 + 1) * 100
}

fn code_of(dpi: u16) -> u8 {
    (dpi / 100).saturating_sub(1) as u8
}

/// The performance block as the mouse answered `52 40`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Perf(pub [u8; LEN]);

impl Perf {
    pub fn active(&self) -> u8 {
        self.0[4]
    }
    pub fn count(&self) -> u8 {
        self.0[5]
    }
    pub fn x(&self, i: usize) -> u8 {
        self.0[6 + i]
    }
    /// Angle tuning when it is inside MasterPlus+'s -30..30.
    pub fn tune(&self) -> Option<i8> {
        let t = self.0[27] as i8;
        (-30..=30).contains(&t).then_some(t)
    }
    /// 0 = low, 1 = high; None when bits 1..2 hold neither value OpenMouse writes (2 / 6).
    pub fn lod(&self) -> Option<u8> {
        match self.0[28] & 6 {
            2 => Some(0),
            6 => Some(1),
            _ => None,
        }
    }
    pub fn snap(&self) -> u8 {
        self.0[28] & 1
    }
}

/// `52 40` reply: count 1..7, active < count, every used X / Y code inside 100..16000 DPI.
pub fn parse_perf(r: &[u8]) -> Option<Perf> {
    let p = payload(r)?;
    let mut b = [0u8; LEN];
    b.copy_from_slice(p);
    let d = Perf(b);
    let count = d.count() as usize;
    let ok = p[..4] == [READ, PERF, 0, 0]
        && (1..=MAX_STAGES).contains(&count)
        && d.active() < d.count()
        && (0..count).all(|i| p[6 + i] <= CODE_MAX && p[13 + i] <= CODE_MAX);
    ok.then_some(d)
}

/// `52 F0` reply: `52 F0 00 00 code`.
pub fn parse_poll(r: &[u8]) -> Option<u8> {
    let p = payload(r)?;
    (p[..4] == [READ, POLL, 0, 0] && CODES.contains(&p[4])).then_some(p[4])
}

/// The reply echoes the command and sub-command (OpenMouse `matchesReply`).
fn answers(f: &[u8], r: &[u8]) -> bool {
    payload(r).is_some_and(|p| p[..2] == f[..2])
}

/// The only frames sent. A block write must be `held` (the block last read) with `51` in front and only the active
/// stage, count, DPI codes, angle tuning and the three known flag bits changed, inside MasterPlus+'s ranges.
pub fn allowed(f: &[u8], held: Option<&Perf>) -> bool {
    if f.len() != LEN {
        return false;
    }
    let zero_from = |n: usize| f[n..].iter().all(|&b| b == 0);
    match (f[0], f[1]) {
        (0x41, 0x80) | (READ, PERF) | (READ, POLL) => zero_from(2),
        (WRITE, POLL) => f[2] == 0 && f[3] == 0 && CODES.contains(&f[4]) && zero_from(5),
        (WRITE, PERF) => held.is_some_and(|h| perf_write_ok(f, h)),
        _ => false,
    }
}

fn perf_write_ok(f: &[u8], h: &Perf) -> bool {
    let count = f[5] as usize;
    (1..=MAX_STAGES).contains(&count)
        && f[4] < f[5]
        && (0..count).all(|i| f[6 + i] <= CODE_MAX && f[13 + i] <= CODE_MAX)
        && (-30..=30).contains(&(f[27] as i8))
        && matches!(f[28] & 6, 2 | 6)
        && f[28] & !7 == h.0[28] & !7
        && (1..LEN).all(|i| matches!(i, 4..=19 | 27 | 28) || f[i] == h.0[i])
}

/// The read-back holds what was written: stage, count, DPI codes, angle tuning, flags.
fn perf_holds(after: &Perf, f: &[u8]) -> bool {
    after.0[4..20] == f[4..20] && after.0[27..29] == f[27..29]
}

// ---------- settings <-> mouse ----------

/// Settings as the mouse holds them; extras only where `caps` has them and the value is one of its options.
pub fn settings_of(p: &Perf, code: u8, caps: &Caps) -> Settings {
    let mut dpi = [0u16; STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(p.count() as usize) {
        *d = dpi_of(p.x(i));
    }
    let mut extras = std::collections::BTreeMap::new();
    for x in caps.extras {
        let v = match x.key {
            "lod" => p.lod().map(u16::from),
            "angle_snap" => Some(p.snap() as u16),
            "angle_tune" => p.tune().map(|t| t as i16 as u16),
            _ => None,
        };
        if let Some(v) = v.filter(|v| x.accepts(*v)) {
            extras.insert(x.key.to_string(), v);
        }
    }
    Settings {
        rate_idx: CODES.iter().position(|&c| c == code).map_or(0, |i| i as u8 + 1),
        dpi_count: p.count(),
        active_stage: p.active() + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras,
    }
}

/// A stage taken into use without a DPI (0) gets what the mouse still holds for it.
fn fill_stages(p: &Perf, cur: &Settings, new: &mut Settings) {
    for i in cur.dpi_count as usize..(new.dpi_count as usize).min(MAX_STAGES) {
        if new.dpi[i] == 0 {
            new.dpi[i] = dpi_of(p.x(i).min(CODE_MAX));
        }
    }
}

fn changed(cur: &Settings, new: &Settings, key: &str) -> Option<u16> {
    new.extras.get(key).filter(|v| cur.extras.get(key) != Some(*v)).copied()
}

/// The block write that turns `cur` into `new` (None = nothing in the block changes). A changed stage gets X = Y; every
/// other byte stays as read.
pub fn plan_perf(p: &Perf, cur: &Settings, new: &Settings) -> Option<Vec<u8>> {
    let mut f = p.0.to_vec();
    f[0] = WRITE;
    f[4] = new.active_stage.saturating_sub(1);
    f[5] = new.dpi_count;
    for i in 0..(new.dpi_count as usize).min(MAX_STAGES) {
        let was = if i < cur.dpi_count as usize { cur.dpi[i] } else { dpi_of(p.x(i)) };
        if new.dpi[i] != was {
            let c = code_of(new.dpi[i]);
            (f[6 + i], f[13 + i]) = (c, c);
        }
    }
    if let Some(v) = changed(cur, new, "lod") {
        f[28] = (f[28] & !6) | if v == 1 { 6 } else { 2 };
    }
    if let Some(v) = changed(cur, new, "angle_snap") {
        f[28] = (f[28] & !1) | (v as u8 & 1);
    }
    if let Some(v) = changed(cur, new, "angle_tune") {
        f[27] = v as i16 as i8 as u8;
    }
    (f[1..] != p.0[1..]).then_some(f)
}

// ---------- transport helpers ----------

type ReadFn<'a> = dyn FnMut(&mut [u8], i32) -> Result<usize, String> + 'a;

fn wait_reply(read: &mut ReadFn, f: &[u8], wait: Duration) -> Result<Option<Vec<u8>>, String> {
    let mut buf = [0u8; LEN + 1];
    let end = Instant::now() + wait;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let n = read(&mut buf, left.as_millis() as i32)?;
        if n == 0 {
            break;
        }
        if answers(f, &buf[..n]) {
            return Ok(Some(buf[..n].to_vec()));
        }
    }
    Ok(None)
}

fn drain(read: &mut ReadFn) -> Result<(), String> {
    let mut buf = [0u8; LEN + 1];
    for _ in 0..256 {
        if read(&mut buf, 0)? == 0 {
            break;
        }
    }
    Ok(())
}

/// The plugged-in PID has a mouse collection and this protocol's 64-byte vendor collection (descriptors only).
fn family_shape(pid: u16) -> bool {
    let cols = hid::collections(VID, pid);
    cols.iter().any(|(_, c)| c.page == 0x0001 && c.usage == 0x0002)
        && cols.iter().any(|(_, c)| c.page == PAGE && c.usage == USAGE && c.out_len as usize == LEN + 1 && c.in_len as usize == LEN + 1)
}

// ---------- driver ----------

#[derive(Default)]
pub struct CoolerMaster {
    dev: Option<hid::Device>,
    pid: Option<u16>,
    /// The PID is in `KNOWN` (false = opened through the family).
    known: bool,
    present: Vec<u16>,
    /// The block as last read: the base of every block write.
    perf: Option<Perf>,
    /// The handshake went out on this connection.
    greeted: bool,
    next_refresh: Option<Instant>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl CoolerMaster {
    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    /// Our PIDs that are plugged in: the known ones and the one opened through the family.
    fn scan(&self) -> Vec<u16> {
        hid::pids_of(VID).into_iter().filter(|p| KNOWN.iter().any(|k| k.0 == *p) || Some(*p) == self.pid).collect()
    }

    /// Sends one whitelisted frame and waits for the reply that echoes it.
    fn xfer(&mut self, f: &[u8], tries: u32) -> Result<Vec<u8>, String> {
        if !allowed(f, self.perf.as_ref()) {
            return Err(format!("frame {:02X?} tidak ada di whitelist Cooler Master", &f[..f.len().min(6)]));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.xfer(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        for _ in 0..tries.max(1) {
            sleep(GAP);
            drain(&mut |b, ms| dev.read_timeout(b, ms))?;
            dev.write_report(0, f)?;
            if let Some(r) = wait_reply(&mut |b, ms| dev.read_timeout(b, ms), f, REPLY_WAIT)? {
                return Ok(r);
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn read_perf(&mut self, tries: u32) -> Result<Perf, String> {
        let r = self.xfer(&get_perf(), tries)?;
        parse_perf(&r).ok_or_else(|| "balasan DPI tidak dikenal".into())
    }

    fn read_poll(&mut self, tries: u32) -> Result<u8, String> {
        let r = self.xfer(&get_poll(), tries)?;
        parse_poll(&r).ok_or_else(|| "balasan polling tidak dikenal".into())
    }

    /// The read-only identify of a family mouse: one `52 40`, taken only when it fits this layout.
    fn identify(&mut self) -> Result<Perf, String> {
        self.read_perf(1)
    }

    fn read_settings(&mut self) -> Result<Settings, String> {
        let p = self.read_perf(2)?;
        let code = self.read_poll(2)?;
        self.perf = Some(p);
        Ok(settings_of(&p, code, self.caps()))
    }

    /// Writes one block and reads it back; a block that does not hold it gets `old` back.
    fn write_perf(&mut self, f: &[u8], old: Perf) -> Result<(), String> {
        if !allowed(f, Some(&old)) {
            return Err("setting ini tidak valid untuk mouse".into());
        }
        // the echo is not needed: the read-back decides
        let _ = self.xfer(f, 1);
        let after = self.read_perf(2);
        if let Ok(a) = &after {
            if perf_holds(a, f) {
                self.perf = Some(*a);
                return Ok(());
            }
        }
        let mut back = old.0;
        back[0] = WRITE;
        let _ = self.xfer(&back, 1);
        self.perf = Some(self.read_perf(2).unwrap_or(old));
        Err(match after {
            Ok(_) => "read-back tidak cocok dengan yang ditulis".into(),
            Err(e) => format!("read-back gagal: {e}"),
        })
    }

    fn write_poll(&mut self, code: u8, old: u8) -> Result<(), String> {
        // the echo is not needed: the read-back decides
        let _ = self.xfer(&set_poll(code), 1);
        let after = self.read_poll(2);
        if after == Ok(code) {
            return Ok(());
        }
        let _ = self.xfer(&set_poll(old), 1);
        let _ = self.read_poll(2);
        Err(match after {
            Ok(_) => "read-back polling tidak cocok dengan yang ditulis".into(),
            Err(e) => format!("read-back gagal: {e}"),
        })
    }

    /// One settings read now, put in State when it differs (no popup: this mouse does not report its DPI button).
    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if !self.opened() {
            return None;
        }
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        let set = self.read_settings().ok()?;
        if cx.state().settings.as_ref() != Some(&set) {
            let s = set.clone();
            cx.update_event(|st| st.settings = Some(s), Event::Reread);
        }
        Some(set)
    }

    fn open_as(&mut self, cx: &Ctx, pid: u16, known: bool) {
        self.pid = Some(pid);
        self.known = known;
        self.greeted = false;
        self.present = self.scan();
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        let name = KNOWN.iter().find(|k| k.0 == pid).map_or_else(|| format!("{VID:04X}:{pid:04X}"), |k| k.1.to_string());
        let max_dpi = self.caps().dpi_max;
        cx.update(|s| {
            s.battery_none = true; // wired, no battery
            s.connected = true;
            s.responding = false;
            s.cable = true;
            s.mode = Some(MODE_CABLE.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: format!("Cooler Master {name}"),
                receiver: String::new(),
                mouse: format!("{pid:04X}"),
                model: format!("Cooler Master {name}"),
                max_dpi,
            });
        });
    }
}

impl Driver for CoolerMaster {
    fn caps(&self) -> &'static Caps {
        if self.pid.is_some() && !self.known {
            &CAPS_BASIC
        } else {
            &CAPS
        }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &[(VID, PAGE)]
    }

    fn model_known(&self) -> bool {
        self.pid.is_none() || self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let plugged = hid::pids_of(VID);
        let mut last_err = None;
        for (pid, _) in KNOWN.iter().filter(|k| plugged.contains(&k.0)) {
            let Some(path) = hid::find_collection(VID, *pid, None, PAGE, Some(USAGE)) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.perf = None;
                    self.open_as(cx, *pid, true);
                    return Connect::Ok;
                }
                Err(e) => last_err = Some(e),
            }
        }
        // a new model of the family: only the read-only identify goes to it, and it is kept only when the reply fits
        for pid in super::unlisted(VID, PAGE) {
            if !family_shape(pid) {
                continue;
            }
            let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { continue };
            let Ok(d) = hid::Device::open(&path) else { continue };
            self.dev = Some(d);
            self.perf = None;
            match self.identify() {
                Ok(p) => {
                    self.perf = Some(p);
                    self.open_as(cx, pid, false);
                    return Connect::Ok;
                }
                Err(_) => {
                    self.dev = None;
                    self.perf = None;
                }
            }
        }
        match last_err {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.pid = None;
        self.known = false;
        self.perf = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if self.known && !self.greeted && self.opened() {
            // MasterPlus+ and OpenMouse send it first (captured); its answer is not needed
            let _ = self.xfer(&handshake(), 1);
            self.greeted = true;
        }
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        let set = self.read_settings();
        cx.update(|s| match set {
            Ok(set) => {
                s.settings = Some(set);
                s.responding = true;
                s.error = None;
            }
            Err(e) => {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }
        });
    }

    /// No battery: the worker's battery tick is where the timed settings re-read runs.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.next_refresh.is_some_and(|t| Instant::now() >= t) {
            self.reread(cx);
        }
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() {
            return Ok(None);
        }
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// Nothing is reported on its own: draining notices an unplugged mouse.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; LEN + 1];
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => {
                    self.release();
                    cx.update(|s| {
                        s.responding = false;
                        s.error = Some(format!("koneksi terputus: {e}"));
                    });
                    return;
                }
            }
        }
    }

    /// Reads the mouse, writes only what differs from that read (block, then polling), reads every write back.
    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        let p = self.read_perf(2).map_err(|e| format!("baca setting gagal: {e}"))?;
        let code = self.read_poll(2).map_err(|e| format!("baca setting gagal: {e}"))?;
        self.perf = Some(p);
        let caps = self.caps();
        let cur = settings_of(&p, code, caps);
        fill_stages(&p, &cur, &mut new);
        check_settings(caps, caps.dpi_max, &new, &cur)?;
        let mut r = Ok(());
        if let Some(f) = plan_perf(&p, &cur, &new) {
            r = self.write_perf(&f, p);
        }
        if r.is_ok() && new.rate_idx != cur.rate_idx {
            r = self.write_poll(CODES[new.rate_idx as usize - 1], code);
        }
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        let after = self.read_settings();
        cx.update(|s| {
            if let Ok(a) = &after {
                s.settings = Some(a.clone());
                s.responding = true;
            }
        });
        r.map_err(|e| format!("tulis setting gagal: {e}"))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::protocol::stages;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn bytes(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    fn padded(s: &str) -> String {
        format!("{s:0<128}")
    }

    /// The "In" lines of captures/coolermaster-mm711 (64 payload bytes, no report ID).
    const CAP_PERF: &str = "52400000010303070f0b1f3f9f03070f0b1f3f9f0000000000000000020a06";
    const CAP_POLL: &str = "52f0000001";
    const CAP_DEBOUNCE: &str = "52100000000000000000000000050000000100";

    /// The "Out" lines of the captures, byte for byte.
    #[test]
    fn frames_match_capture() {
        assert_eq!(hex(&handshake()), padded("4180"));
        assert_eq!(hex(&get_perf()), padded("5240"));
        assert_eq!(hex(&get_poll()), padded("52f0"));
        assert_eq!(hex(&set_poll(2)), padded("51f0000002")); // set-polling.hex: 500 Hz
        assert!([handshake(), get_perf(), get_poll(), set_poll(2)].iter().all(|f| f.len() == LEN && allowed(f, None)));
    }

    #[test]
    fn capture_replies_parse() {
        let mut r = vec![0u8]; // report ID 0 as Windows delivers it
        r.extend(bytes(&padded(CAP_PERF)));
        let p = parse_perf(&r).unwrap();
        assert_eq!((p.active(), p.count(), p.tune(), p.lod(), p.snap()), (1, 3, Some(0), Some(0), 0));
        assert_eq!((0..7).map(|i| dpi_of(p.x(i))).collect::<Vec<_>>(), [400, 800, 1600, 1200, 3200, 6400, 16000]);
        let code = parse_poll(&bytes(&padded(CAP_POLL))).unwrap();
        assert_eq!(code, 1);
        let s = settings_of(&p, code, &CAPS);
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (3, 2, 4));
        assert_eq!(s.dpi, stages([400, 800, 1600]));
        assert_eq!((s.extras["lod"], s.extras["angle_snap"], s.extras["angle_tune"]), (0, 0, 0));
        // basic caps show only the lift-off
        assert_eq!(settings_of(&p, code, &CAPS_BASIC).extras.keys().collect::<Vec<_>>(), ["lod"]);
        // the debounce capture: the value sits at byte 13, where OpenMouse's codec reads byte 12 (left out)
        let d = bytes(&padded(CAP_DEBOUNCE));
        assert_eq!((d[12], d[13]), (0, 5));
        // a reply that is not this block is not taken
        assert!(parse_perf(&bytes(&padded("5240"))).is_none(), "count 0");
        assert!(parse_perf(&bytes(&padded("5240000003030307"))).is_none(), "active >= count");
        assert!(parse_perf(&bytes(&padded("524000000001a0"))).is_none(), "16100 DPI");
        assert!(parse_poll(&bytes(&padded("52f0000003"))).is_none());
        assert!(parse_perf(&bytes(&padded(CAP_POLL))).is_none());
    }

    #[test]
    fn whitelist() {
        let p = parse_perf(&bytes(&padded(CAP_PERF))).unwrap();
        // debounce, lighting, DPI order, MasterPlus+'s other commands: never
        for (c, s) in [(0x51u8, 0x10u8), (0x52, 0x10), (0x51, 0x28), (0x51, 0x2B), (0x51, 0xA8), (0x51, 0x9B), (0x52, 0x9B), (0x50, 0x55), (0x41, 0x00), (0, 0)] {
            assert!(!allowed(&frame(c, s), Some(&p)), "{c:02X} {s:02X}");
        }
        for code in [0u8, 3, 5, 16, 0x10] {
            assert!(!allowed(&set_poll(code), None), "{code}");
        }
        let mut f = p.0.to_vec();
        f[0] = WRITE;
        assert!(allowed(&f, Some(&p)) && !allowed(&f, None), "a block write needs the block it came from");
        let tweak = |i: usize, v: u8| {
            let mut g = f.clone();
            g[i] = v;
            allowed(&g, Some(&p))
        };
        assert!(tweak(4, 2) && !tweak(4, 3), "active < count");
        assert!(tweak(5, 7) && !tweak(5, 8) && !tweak(5, 0));
        assert!(tweak(6, 0x9F) && !tweak(6, 0xA0) && !tweak(13, 0xA0));
        assert!(tweak(27, 30) && tweak(27, (-30i8) as u8) && !tweak(27, 31));
        assert!(tweak(28, 7) && !tweak(28, 0) && !tweak(28, 0x0A), "lift-off bits 2 / 6 only, other bits as read");
        assert!(!tweak(29, 11) && !tweak(2, 1) && !tweak(63, 1), "bytes nobody changes stay as read");
        assert!(!allowed(&f[..63], Some(&p)));
    }

    /// A mouse in memory with the captured MM711 block: answers reads, stores writes, echoes them.
    pub struct Sim {
        pub perf: [u8; LEN],
        pub code: u8,
        pub sent: Vec<Vec<u8>>,
        /// The next N writes are echoed but change nothing.
        pub deaf: u32,
        pub silent: bool,
    }

    impl Sim {
        pub fn new(perf_hex: &str) -> Sim {
            let mut perf = [0u8; LEN];
            perf.copy_from_slice(&bytes(&padded(perf_hex)));
            Sim { perf, code: 1, sent: Vec::new(), deaf: 0, silent: false }
        }

        pub fn xfer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
            self.sent.push(f.to_vec());
            if self.silent {
                return Err("mouse tidak menjawab".into());
            }
            let mut r = vec![0u8; LEN + 1];
            match (f[0], f[1]) {
                (0x41, 0x80) => r[1..3].copy_from_slice(&HANDSHAKE),
                (READ, PERF) => r[1..].copy_from_slice(&self.perf),
                (READ, POLL) => {
                    r[1..3].copy_from_slice(&[READ, POLL]);
                    r[5] = self.code;
                }
                (WRITE, s) => {
                    if self.deaf > 0 {
                        self.deaf -= 1;
                    } else if s == PERF {
                        self.perf.copy_from_slice(f);
                        self.perf[0] = READ;
                    } else {
                        self.code = f[4];
                    }
                    r[1..].copy_from_slice(f);
                }
                _ => return Err("mouse tidak menjawab".into()),
            }
            Ok(r)
        }
    }

    fn ctx() -> Ctx {
        use std::sync::{Arc, Mutex};
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) }
    }

    fn sim_mouse(known: bool) -> (CoolerMaster, Ctx) {
        let mut d = CoolerMaster { sim: Some(Sim::new(CAP_PERF)), pid: Some(if known { 0x0101 } else { 0x0155 }), known, ..Default::default() };
        let cx = ctx();
        d.read_all(&cx);
        (d, cx)
    }

    fn writes(d: &mut CoolerMaster) -> Vec<String> {
        let s = d.sim.as_mut().unwrap();
        std::mem::take(&mut s.sent).iter().filter(|f| f[0] == WRITE).map(|f| hex(&f[..32])).collect()
    }

    #[test]
    fn read_apply_read_back() {
        let (mut d, cx) = sim_mouse(true);
        assert_eq!(hex(&d.sim.as_ref().unwrap().sent[0]), padded("4180"), "handshake first");
        let s = cx.state().settings.unwrap();
        assert_eq!((s.dpi, s.active_stage, s.rate_idx), (stages([400, 800, 1600]), 2, 4));
        writes(&mut d);
        // nothing asked: nothing written
        assert_eq!(d.apply_settings(&cx, s.clone()), Ok(()));
        assert!(writes(&mut d).is_empty());
        // stage 2 to 3200, stage 1 active, high lift-off, angle tune -5: one block write, X = Y, the rest as read
        let mut n = s.clone();
        (n.dpi[1], n.active_stage) = (3200, 1);
        n.extras.insert("lod".into(), 1);
        n.extras.insert("angle_tune".into(), -5i16 as u16);
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        assert_eq!(writes(&mut d), ["514000000003031f0f0b1f3f9f031f0f0b1f3f9f00000000000000fb060a0600"]);
        assert_eq!(cx.state().settings.unwrap(), n);
        // polling 250 Hz: `51 F0 .. 04`
        n.rate_idx = 2;
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        assert_eq!(writes(&mut d), [padded("51f0000004")[..64].to_string()]);
        assert_eq!(d.sim.as_ref().unwrap().code, 4);
        // a fourth stage without a DPI keeps what the mouse holds there (1200), a 7th stage is the most
        (n.dpi_count, n.dpi[3]) = (4, 0);
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        assert_eq!(cx.state().settings.unwrap().dpi, stages([400, 3200, 1600, 1200]));
        writes(&mut d);
        n.dpi_count = 8;
        assert!(d.apply_settings(&cx, n.clone()).is_err() && writes(&mut d).is_empty());
        // a value outside the caps is refused before anything is sent
        n.dpi_count = 4;
        n.dpi[0] = 16100;
        assert!(d.apply_settings(&cx, n).is_err() && writes(&mut d).is_empty());
    }

    #[test]
    fn failed_write_is_put_back() {
        let (mut d, cx) = sim_mouse(true);
        writes(&mut d);
        let s = cx.state().settings.unwrap();
        let before = d.sim.as_ref().unwrap().perf;
        let mut n = s.clone();
        n.dpi[0] = 1000;
        d.sim.as_mut().unwrap().deaf = 1; // the write is lost
        assert!(d.apply_settings(&cx, n.clone()).is_err());
        let w = writes(&mut d);
        assert_eq!(w.len(), 2, "the write, then the old block");
        assert_eq!(&w[1][..10], "5140000001");
        assert_eq!(d.sim.as_ref().unwrap().perf, before);
        assert_eq!(cx.state().settings.unwrap(), s);
        // polling the same way: the old code goes back
        let mut n = s.clone();
        n.rate_idx = 1;
        d.sim.as_mut().unwrap().deaf = 1;
        assert!(d.apply_settings(&cx, n).is_err());
        assert_eq!(writes(&mut d), [padded("51f0000008")[..64].to_string(), padded("51f0000001")[..64].to_string()]);
        assert_eq!(d.sim.as_ref().unwrap().code, 1);
    }

    /// A family mouse: identified by one `52 40` read, basic caps, no stage count change, no angle settings.
    #[test]
    fn family_identify() {
        let mut d = CoolerMaster { sim: Some(Sim::new(CAP_PERF)), ..Default::default() };
        assert!(d.identify().is_ok());
        assert_eq!(d.sim.as_ref().unwrap().sent, [get_perf()], "only the read-only identify");
        // a device that answers something else, or nothing, is not this protocol
        for bad in ["5240", "52400000010003030f", "41800000010303070f", ""] {
            let mut d = CoolerMaster { sim: Some(Sim::new(bad)), ..Default::default() };
            d.sim.as_mut().unwrap().silent = bad.is_empty();
            assert!(d.identify().is_err(), "{bad}");
            assert!(d.sim.as_ref().unwrap().sent.iter().all(|f| f[0] == READ), "nothing but reads");
        }
        let (mut d, cx) = sim_mouse(false);
        assert!(!d.model_known() && std::ptr::eq(d.caps(), &CAPS_BASIC));
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|f| f[0] != 0x41), "no handshake to an unknown model");
        let s = cx.state().settings.unwrap();
        assert_eq!(s.extras.keys().collect::<Vec<_>>(), ["lod"]);
        let mut n = s.clone();
        n.dpi_count = 4;
        assert!(d.apply_settings(&cx, n).is_err(), "stage count fixed");
        let mut n = s.clone();
        n.dpi[0] = 12100;
        assert!(d.apply_settings(&cx, n).is_err(), "basic DPI range");
        let mut n = s.clone();
        n.extras.insert("angle_snap".into(), 1);
        assert!(d.apply_settings(&cx, n).is_err());
        writes(&mut d);
        let mut n = s;
        (n.dpi[0], n.rate_idx) = (12000, 3);
        n.extras.insert("lod".into(), 1);
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(writes(&mut d).len(), 2);
        d.release();
        assert!(d.model_known() && std::ptr::eq(d.caps(), &CAPS));
        assert_eq!(d.family(), [(0x2516, 0xFF00)]);
    }

    /// Every DPI check_settings lets through is written and allowed; the boundaries are refused by both.
    #[test]
    fn caps_match_whitelist() {
        for caps in [&CAPS, &CAPS_BASIC] {
            let p = parse_perf(&bytes(&padded(CAP_PERF))).unwrap();
            let cur = settings_of(&p, 1, caps);
            for v in (0..=16100).step_by(50) {
                let mut n = cur.clone();
                n.dpi[2] = v;
                let caps_ok = check_settings(caps, caps.dpi_max, &n, &cur).is_ok();
                let wire_ok = caps_ok && plan_perf(&p, &cur, &n).is_none_or(|f| allowed(&f, Some(&p)));
                assert_eq!(caps_ok, v >= 100 && v % 100 == 0 && v <= caps.dpi_max, "{} {v}", caps.id);
                assert_eq!(caps_ok, wire_ok, "{} {v}", caps.id);
            }
            assert!(caps.rates_hz.iter().all(|&r| r < 8000));
            assert!(!caps.buttons && !caps.macros && !caps.onboard.save_permanent && caps.onboard.lighting.is_none());
            assert!(!caps.verified && caps.debounce_max == 0);
        }
    }
}
