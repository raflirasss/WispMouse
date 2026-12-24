// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/hitscan/index.ts, src/hitscan/settings.ts, src/hitscan/xvi.ts, src/drivers/hitscan/hid.ts, src/drivers/hitscan/xvi-hid.ts
//! Hitscan mice (VID 0x3770, owned by Hitscan only). Two protocol generations share the vendor id; details, evidence
//! and what was left out: docs/hitscan-protocol.md.
//!
//! - `Hitscan` (caps "hitscan"): the native "Hitscan Utility 1.0.2" protocol (HIDUsb.dll). OUTPUT report 8 out,
//!   INPUT report 8 back, 17-byte frames `08 cmd 00 addrHi addrLo len data[10] ck`, ck = 0x55 - sum. Settings are
//!   checksummed records in a 0xC0-byte flash image (CompX layout): scalars `[v, 0x55 - v]`, DPI records
//!   `[x, y, flags, ck]`. A write must come back as a full echo and is read back.
//!   PIDs 0x0100 (cable), 0x0200 (receiver), 0x0300 (8K receiver).
//! - `HitscanXvi` (caps "hitscan-xvi"): the web protocol of control.hitscan.com (release 1.0.15). 64-byte FEATURE report
//!   0, request `[0, 0, dev, len, class, cmd, data..]`, reply `[a1, 0, 0, len, class, cmd, payload..]`; every setting is
//!   per onboard profile, written with a set command and checked with its get command.
//!   PIDs 0x0136 (Hyperlight X), 0x0194 (Hyperlight N), 0x0300 (shared receiver).
//!
//! 0x0300 is listed by both: each driver opens only the collection of its own shape (report-8 17/17 bytes vs a
//! 65-byte feature report), then sends its own read-only identify (a flash read / the firmware query).
//! No `family()`: OpenMouse captured no HID descriptor, so the usage page of either control collection is unknown.
//!
//! Never sent: pairing, long range, dongle light/ID, VID/PID, CID/MID, descriptor, factory reset / profile reset,
//! update mode, firmware, macros, buttons, profile switching, 8000 Hz (also never as a roll-back).

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, DpiRange, Extra, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x3770;
const PID_CABLE: u16 = 0x0100;
const PID_RX: u16 = 0x0200;
const PID_RX8K: u16 = 0x0300;
const PID_X: u16 = 0x0136;
const PID_N: u16 = 0x0194;
const LEGACY_IDS: [(u16, u16); 3] = [(VID, PID_CABLE), (VID, PID_RX), (VID, PID_RX8K)];
const XVI_IDS: [(u16, u16); 3] = [(VID, PID_X), (VID, PID_N), (VID, PID_RX8K)];
const MODE_CABLE: &str = "Kabel USB";
const MODE_DONGLE: &str = "2.4 GHz";
const STAGES_MAX: u8 = 4;

fn present(ids: &[(u16, u16)]) -> Vec<(u16, u16)> {
    let p = hid::present_ids();
    ids.iter().copied().filter(|i| p.contains(i)).collect()
}

// =====================================================================================================================
// Native Utility protocol
// =====================================================================================================================

const RID: u8 = 8;
pub const LEN: usize = 17;
const CHUNK: usize = 10;
const IMAGE: usize = 0xC0;
const C_BATTERY: u8 = 0x04;
const C_WRITE: u8 = 0x07;
const C_READ: u8 = 0x08;
const C_NOTE: u8 = 0x0A;
const C_VERSION: u8 = 0x12;

const A_RATE: usize = 0x00;
const A_COUNT: usize = 0x02;
const A_STAGE: usize = 0x04;
const A_LOD: usize = 0x0A;
const A_DPI: usize = 0x0C;
const A_DEBOUNCE: usize = 0xA9;
const A_MOTION: usize = 0xAB;
const A_ANGLE_SNAP: usize = 0xAF;
const A_RIPPLE: usize = 0xB1;
const FLAGS: [(&str, usize); 3] = [("motion_sync", A_MOTION), ("angle_snap", A_ANGLE_SNAP), ("ripple", A_RIPPLE)];

const DEBOUNCE_MAX: u8 = 8;
/// Debounce the mouse holds that is no valid record: shown as is, never written.
const DEB_KEEP: u8 = 255;
/// SensorRate widget: 125..4000 Hz (codes 8/4/2/1/16/32); 8000 (code 64, SensorRateB) is never offered.
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const RATE_CODES: [u8; 6] = [8, 4, 2, 1, 16, 32];
const RATE_8K: u8 = 64;
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];

static EXTRAS: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
];
/// DPIRange "50,4050,50,4100,26000,50,0x11": 50-steps up to 4050, the encoder's 100-steps above.
static RANGES: [DpiRange; 2] = [DpiRange { min: 50, max: 4050, step: 50 }, DpiRange { min: 4100, max: 26000, step: 100 }];

pub static CAPS: Caps = Caps {
    id: "hitscan",
    name: "Hitscan",
    // Config.ini gives the two model records (MID 1, 2) no retail name; both are the same PAW3395 setup
    models: &["Hitscan Hyperlight (Utility 1.0.2)"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 26000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &RANGES,
    max_stages: STAGES_MAX,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { stages_editable: true, ..super::NO_ONBOARD },
    official_app: Some("Hitscan"),
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: Some("Hitscan Utility.exe"),
    usb_ids: &LEGACY_IDS,
};

pub fn checksum(b: &[u8]) -> u8 {
    b.iter().fold(0x55u8, |a, &x| a.wrapping_sub(x))
}

fn frame(cmd: u8, addr: usize, len: u8, data: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = cmd;
    f[3] = (addr >> 8) as u8;
    f[4] = addr as u8;
    f[5] = len;
    f[6..6 + data.len()].copy_from_slice(data);
    f[16] = checksum(&f[..16]);
    f
}

pub fn req_read(addr: usize, len: usize) -> [u8; LEN] {
    frame(C_READ, addr, len as u8, &[])
}

pub fn req_write(addr: usize, data: &[u8]) -> [u8; LEN] {
    frame(C_WRITE, addr, data.len() as u8, data)
}

pub fn req_cmd(cmd: u8) -> [u8; LEN] {
    frame(cmd, 0, 0, &[])
}

fn frame_ok(f: &[u8]) -> bool {
    f.len() >= LEN && f[0] == RID && checksum(&f[..16]) == f[16]
}

fn scalar_rec(v: u8) -> [u8; 2] {
    [v, 0x55u8.wrapping_sub(v)]
}

fn scalar(img: &[u8], a: usize) -> Option<u8> {
    let (v, c) = (*img.get(a)?, *img.get(a + 1)?);
    (c == 0x55u8.wrapping_sub(v)).then_some(v)
}

/// The app's PAW3395 encoder (0x14000EC70): code = dpi / 50 - 1 up to 4050, dpi / 100 - 1 with flags 0x11 above,
/// bit 8 of the code as 0x44 in the flags. Only exact values (no quantising, unlike the app).
pub fn encode_dpi(dpi: u16) -> Option<[u8; 4]> {
    if !RANGES.iter().any(|r| r.contains(dpi)) {
        return None;
    }
    let scale = if dpi > 4050 { 2 } else { 1 };
    let code = dpi / (scale * 50) - 1;
    let flags = if scale == 2 { 0x11u8 } else { 0 } | ((code >> 8) as u8).wrapping_mul(0x44);
    let low = code as u8;
    Some([low, low, flags, checksum(&[low, low, flags])])
}

/// A canonical equal-axis record (checksum included) as the encoder writes it.
pub fn decode_dpi(r: &[u8]) -> Option<u16> {
    if r.len() != 4 || checksum(&r[..3]) != r[3] || r[0] != r[1] || !matches!(r[2], 0 | 0x11 | 0x55) {
        return None;
    }
    let code = r[0] as u16 + if r[2] & 4 != 0 { 256 } else { 0 };
    let dpi = (code + 1) * if r[2] & 1 != 0 { 100 } else { 50 };
    encode_dpi(dpi).filter(|e| e[..] == r[..]).map(|_| dpi)
}

fn scalar_ok(addr: usize, v: u8) -> bool {
    match addr {
        A_RATE => RATE_CODES.contains(&v),
        A_COUNT => (1..=STAGES_MAX).contains(&v),
        A_STAGE => v < STAGES_MAX,
        A_LOD => v == 1 || v == 2,
        A_DEBOUNCE => v <= DEBOUNCE_MAX,
        A_MOTION | A_ANGLE_SNAP | A_RIPPLE => v <= 1,
        _ => false,
    }
}

fn is_dpi_addr(addr: usize) -> bool {
    (0..STAGES_MAX as usize).any(|i| addr == A_DPI + 4 * i)
}

fn write_ok(addr: usize, d: &[u8]) -> bool {
    match d.len() {
        2 => d[1] == 0x55u8.wrapping_sub(d[0]) && scalar_ok(addr, d[0]),
        4 => is_dpi_addr(addr) && decode_dpi(d).is_some(),
        _ => false,
    }
}

/// Every frame the native driver may send: flash reads inside the 0xC0 image, battery, version, and writes of one
/// known setting record with a value the app offers.
pub fn legacy_allowed(f: &[u8; LEN]) -> bool {
    if !frame_ok(f) || f[2] != 0 {
        return false;
    }
    let addr = ((f[3] as usize) << 8) | f[4] as usize;
    let len = f[5] as usize;
    match f[1] {
        C_READ => (1..=CHUNK).contains(&len) && addr + len <= IMAGE && f[6..16].iter().all(|&b| b == 0),
        C_BATTERY | C_VERSION => f[3..16].iter().all(|&b| b == 0),
        C_WRITE => (1..=CHUNK).contains(&len) && f[6 + len..16].iter().all(|&b| b == 0) && write_ok(addr, &f[6..6 + len]),
        _ => false,
    }
}

/// A roll-back puts back exactly what was read, at a known record, but never 8000 Hz.
fn undo_ok(addr: usize, old: &[u8]) -> bool {
    let known = match old.len() {
        2 => scalar_ok(addr, 1) || scalar_ok(addr, 2),
        4 => is_dpi_addr(addr),
        _ => false,
    };
    known && !(addr == A_RATE && old[0] == RATE_8K)
}

fn rate_idx(code: u8) -> u8 {
    RATE_CODES.iter().position(|&c| c == code).map_or(0, |i| i as u8 + 1)
}

/// Settings from the 0xC0 image. Records that are not valid are left out (extras) or kept (debounce 255), so they are
/// never written back; a stage in use that does not decode is an error, as in OpenMouse.
pub fn parse_image(img: &[u8]) -> Result<Settings, String> {
    if img.len() < IMAGE {
        return Err("image setting terlalu pendek".into());
    }
    let count = scalar(img, A_COUNT).unwrap_or(1).clamp(1, STAGES_MAX);
    let active = scalar(img, A_STAGE).unwrap_or(0).min(count - 1) + 1;
    let mut dpi = [0u16; STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(STAGES_MAX as usize) {
        match decode_dpi(&img[A_DPI + 4 * i..A_DPI + 4 * i + 4]) {
            Some(v) => *d = v,
            None if i < count as usize => return Err(format!("DPI stage {} di mouse tidak dikenali", i + 1)),
            None => {}
        }
    }
    let mut extras = BTreeMap::new();
    if let Some(v) = scalar(img, A_LOD).filter(|v| *v == 1 || *v == 2) {
        extras.insert("lod".to_string(), v as u16);
    }
    for (k, a) in FLAGS {
        if let Some(v) = scalar(img, a).filter(|v| *v <= 1) {
            extras.insert(k.to_string(), v as u16);
        }
    }
    Ok(Settings {
        rate_idx: scalar(img, A_RATE).map_or(0, rate_idx),
        dpi_count: count,
        active_stage: active,
        dpi,
        scroll_reversed: false,
        debounce_ms: scalar(img, A_DEBOUNCE).filter(|v| *v <= DEBOUNCE_MAX).unwrap_or(DEB_KEEP),
        extras,
    })
}

fn extra_addr(key: &str) -> Option<usize> {
    if key == "lod" {
        return Some(A_LOD);
    }
    FLAGS.iter().find(|(k, _)| *k == key).map(|(_, a)| *a)
}

/// The records to write, in order, so that `cur` becomes `new`; records the image already holds are skipped.
pub fn plan(img: &[u8], cur: &Settings, new: &Settings) -> Result<Vec<(usize, Vec<u8>)>, String> {
    let mut w: Vec<(usize, Vec<u8>)> = Vec::new();
    for i in 0..new.dpi_count.min(STAGES_MAX) as usize {
        if new.dpi[i] != cur.dpi[i] || i >= cur.dpi_count as usize {
            let r = encode_dpi(new.dpi[i]).ok_or_else(|| format!("DPI {} tidak didukung mouse ini", new.dpi[i]))?;
            w.push((A_DPI + 4 * i, r.to_vec()));
        }
    }
    let act = (new.active_stage != cur.active_stage).then(|| (A_STAGE, scalar_rec(new.active_stage - 1).to_vec()));
    let cnt = (new.dpi_count != cur.dpi_count).then(|| (A_COUNT, scalar_rec(new.dpi_count).to_vec()));
    // the app never lets the active stage sit at or past the count
    if new.dpi_count > cur.dpi_count {
        w.extend(cnt.into_iter().chain(act));
    } else {
        w.extend(act.into_iter().chain(cnt));
    }
    if new.rate_idx != 0 && new.rate_idx != cur.rate_idx {
        let code = *RATE_CODES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        w.push((A_RATE, scalar_rec(code).to_vec()));
    }
    if new.debounce_ms != cur.debounce_ms && new.debounce_ms <= DEBOUNCE_MAX {
        w.push((A_DEBOUNCE, scalar_rec(new.debounce_ms).to_vec()));
    }
    for (k, &v) in &new.extras {
        if cur.extras.get(k) == Some(&v) {
            continue;
        }
        let a = extra_addr(k).ok_or_else(|| format!("setting {k} tidak dikenal"))?;
        w.push((a, scalar_rec(v as u8).to_vec()));
    }
    w.retain(|(a, d)| img.get(*a..*a + d.len()) != Some(&d[..]));
    if let Some((a, _)) = w.iter().find(|(a, d)| !write_ok(*a, d)) {
        return Err(format!("nilai untuk alamat {a:02X} tidak valid"));
    }
    Ok(w)
}

fn parse_battery(r: &[u8; LEN]) -> Option<Battery> {
    (r[1] == C_BATTERY && r[6] <= 100).then(|| Battery { percent: Some(r[6]), charging: r[7] == 1, ..Battery::now() })
}

pub struct Hitscan {
    dev: Option<hid::Device>,
    open: bool,
    pid: u16,
    present: Vec<(u16, u16)>,
    /// A cable mouse that did not answer the battery query is not asked again (OpenMouse).
    wired_battery: bool,
    /// An unsolicited 0A arrived (the DPI / polling button): read the head of the image again.
    note: bool,
    /// The one frame outside the whitelist that may go out now: a record put back as it was read.
    undo: Option<[u8; LEN]>,
    #[cfg(test)]
    sim: Option<tests::LegacySim>,
}

impl Default for Hitscan {
    fn default() -> Self {
        Hitscan { dev: None, open: false, pid: 0, present: Vec::new(), wired_battery: true, note: false, undo: None, #[cfg(test)] sim: None }
    }
}

impl Hitscan {
    fn wired(&self) -> bool {
        self.pid == PID_CABLE
    }

    fn drain(&mut self) {
        let Some(dev) = self.dev.as_mut() else { return };
        let mut buf = [0u8; 65];
        for _ in 0..64 {
            match dev.read_timeout(&mut buf, 0) {
                Ok(n) if n >= LEN => {
                    if frame_ok(&buf[..n]) && buf[1] == C_NOTE {
                        self.note = true;
                    }
                }
                _ => break,
            }
        }
    }

    /// One whitelisted frame (output report 8) and its answer (input report 8): same command, a write echoed byte for
    /// byte, a read with the same address and length. 100 ms per try, three tries (HIDUsb.dll).
    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        if !legacy_allowed(f) && self.undo.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Hitscan"));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        self.drain();
        let Hitscan { dev, note, .. } = self;
        let Some(dev) = dev.as_mut() else { return Err("device belum dibuka".into()) };
        let mut buf = [0u8; 65];
        for attempt in 0..3 {
            if attempt > 0 {
                sleep(Duration::from_millis(8));
            }
            dev.write(f)?;
            let end = Instant::now() + Duration::from_millis(100);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                if !frame_ok(r) {
                    continue;
                }
                if r[1] == C_NOTE {
                    *note = true;
                    continue;
                }
                let matches = r[1] == f[1]
                    && match f[1] {
                        C_WRITE => r[..LEN] == f[..],
                        C_READ => r[2] == 0 && r[3..6] == f[3..6],
                        _ => true,
                    };
                if matches {
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&r[..LEN]);
                    return Ok(out);
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn read_flash(&mut self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let n = CHUNK.min(len - out.len());
            let r = self.xfer(&req_read(addr + out.len(), n))?;
            out.extend_from_slice(&r[6..6 + n]);
        }
        Ok(out)
    }

    fn read_image(&mut self) -> Result<Vec<u8>, String> {
        self.read_flash(0, IMAGE)
    }

    /// One record: echo, then read back.
    fn write_record(&mut self, a: usize, d: &[u8]) -> Result<(), String> {
        self.xfer(&req_write(a, d))?;
        if self.read_flash(a, d.len())? != d {
            return Err("mouse tidak menyimpan nilai yang ditulis".into());
        }
        Ok(())
    }

    fn roll_back(&mut self, img: &[u8], done: &[(usize, Vec<u8>)]) {
        for (a, d) in done.iter().rev() {
            let old = &img[*a..*a + d.len()];
            if !undo_ok(*a, old) {
                continue;
            }
            let f = req_write(*a, old);
            self.undo = Some(f);
            let ok = self.xfer(&f).is_ok();
            self.undo = None;
            if !ok {
                return;
            }
        }
    }

    fn battery(&mut self) -> Option<Battery> {
        if self.wired() && !self.wired_battery {
            return None;
        }
        match self.xfer(&req_cmd(C_BATTERY)) {
            Ok(r) => parse_battery(&r),
            Err(_) => {
                if self.wired() {
                    self.wired_battery = false;
                }
                None
            }
        }
    }

    fn publish(&mut self, cx: &Ctx, img: &[u8], ev: Event) -> Result<Settings, String> {
        let set = parse_image(img);
        let shown = set.clone();
        cx.update_event(
            |s| {
                s.responding = true;
                match shown {
                    Ok(v) => s.settings = Some(v),
                    Err(e) => {
                        s.settings = None;
                        s.error = Some(e);
                    }
                }
            },
            ev,
        );
        set
    }

    /// The DPI / polling button: the head records again, a stage change is a DpiButton event.
    fn read_head(&mut self, cx: &Ctx) {
        let Ok(head) = self.read_flash(0, A_STAGE + 2) else { return };
        let Some(cur) = cx.state().settings else { return };
        let (rate, count) = (scalar(&head, A_RATE).map_or(0, rate_idx), scalar(&head, A_COUNT).unwrap_or(1));
        if rate != cur.rate_idx || count != cur.dpi_count {
            if let Ok(img) = self.read_image() {
                let _ = self.publish(cx, &img, Event::Reread);
            }
            return;
        }
        let stage = scalar(&head, A_STAGE).unwrap_or(0).min(count.max(1) - 1) + 1;
        if stage != cur.active_stage {
            cx.update_event(
                |s| {
                    if let Some(set) = s.settings.as_mut() {
                        set.active_stage = stage;
                    }
                },
                Event::DpiButton(stage),
            );
        }
    }

    /// Opens a report-8 pair collection of `pid` (17-byte input and output) that answers a flash read.
    fn open_pid(&mut self, pid: u16) -> Option<Result<(), String>> {
        let mut why = None;
        for (path, c) in hid::collections(VID, pid) {
            if c.in_len as usize != LEN || c.out_len as usize != LEN {
                continue;
            }
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.pid = pid;
                    // read-only identify: the first records of the image, reply checked by address and checksum
                    if self.read_flash(0, A_STAGE + 2).is_ok() {
                        return Some(Ok(()));
                    }
                    self.dev = None;
                }
                Err(e) => why = Some(format!("gagal membuka device: {e}")),
            }
        }
        why.map(Err)
    }
}

impl Driver for Hitscan {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let found = present(&LEGACY_IDS);
        if found.is_empty() {
            return Connect::Absent;
        }
        let mut err = None;
        for &(_, pid) in &found {
            match self.open_pid(pid) {
                Some(Ok(())) => {
                    self.open = true;
                    self.present = found.clone();
                    self.wired_battery = true;
                    self.note = false;
                    let fw = self.xfer(&req_cmd(C_VERSION)).ok().filter(|r| r[1] == C_VERSION).map(|r| format!("v{}.{:02x}", r[6], r[7]));
                    let wired = self.wired();
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = wired;
                        s.mode = Some(if wired { MODE_CABLE } else { MODE_DONGLE }.into());
                        s.error = None;
                        s.firmware = Some(Firmware {
                            name: "Hitscan".into(),
                            receiver: String::new(),
                            mouse: fw.unwrap_or_default(),
                            model: "Hitscan".into(),
                            max_dpi: CAPS.dpi_max,
                        });
                    });
                    return Connect::Ok;
                }
                Some(Err(e)) => err = Some(e),
                None => {}
            }
        }
        match err {
            Some(e) => {
                cx.update(|s| s.error = Some(e));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn release(&mut self) {
        self.dev = None;
        self.open = false;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != present(&LEGACY_IDS)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let img = match self.read_image() {
            Ok(i) => i,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        let bat = self.battery();
        cx.update(|s| {
            s.error = None;
            if bat.is_some() {
                s.battery = bat;
            }
        });
        let _ = self.publish(cx, &img, Event::Changed);
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        self.battery()
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &img, Event::Changed).map(Some)
    }

    fn pump(&mut self, cx: &Ctx) {
        self.drain();
        if std::mem::take(&mut self.note) {
            self.read_head(cx);
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse_image(&img)?;
        check_settings(&CAPS, CAPS.dpi_max, &new, &cur)?;
        let writes = plan(&img, &cur, &new)?;
        let mut done = Vec::new();
        let mut res = Ok(());
        for (a, d) in &writes {
            done.push((*a, d.clone()));
            if let Err(e) = self.write_record(*a, d) {
                res = Err(format!("tulis setting gagal: {e}"));
                break;
            }
        }
        if res.is_err() {
            self.roll_back(&img, &done);
        }
        match self.read_image() {
            Ok(after) => {
                let _ = self.publish(cx, &after, Event::Changed);
            }
            Err(e) => res = res.and(Err(format!("read-back gagal: {e}"))),
        }
        res
    }
}

// =====================================================================================================================
// Web (XVI) protocol
// =====================================================================================================================

pub type Req = [u8; 64];
const X_OK: u8 = 0xA1;
const X_ASLEEP: u8 = 0x02;
const X_DEV: u8 = 2;
const X_POLL_MS: u64 = 20;
const X_POLLS: u32 = 30;
const X_SENDS: u32 = 5;
const X_DPI_MAX: u16 = 30000;
/// The app's picker offers 500..8000 Hz; 8000 (code 128) is left out.
const X_RATES: [u16; 4] = [500, 1000, 2000, 4000];
const X_CODES: [u8; 4] = [2, 1, 32, 64];
const X_RATE_8K: u8 = 128;
const X_LOD: &[(u16, &str)] = &[(0x87, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
const X_SLEEP_NEVER: u16 = 0xFFFF;
const X_SLEEP: &[(u16, &str)] = &[(10, "10 dtk"), (30, "30 dtk"), (60, "1 mnt"), (300, "5 mnt"), (600, "10 mnt"), (X_SLEEP_NEVER, "Tidak pernah")];

static X_EXTRAS: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: X_LOD },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "angle_tune", label: "Sudut sensor", options: &[] },
    Extra { key: "sleep", label: "Tidur setelah", options: X_SLEEP },
];
static X_EXTRAS_BASIC: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: X_LOD }];

const fn xvi_caps(models: &'static [&'static str], extras: &'static [Extra]) -> Caps {
    Caps {
        id: "hitscan-xvi",
        name: "Hitscan Hyperlight",
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: X_DPI_MAX,
        dpi_step: 50,
        rates_hz: &X_RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: STAGES_MAX,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { stages_editable: !models.is_empty(), dpi_readonly: models.is_empty(), ..super::NO_ONBOARD },
        // the official tool is a web page (control.hitscan.com): no process to watch
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &XVI_IDS,
    }
}

pub static XVI_CAPS: Caps = xvi_caps(&["Hitscan Hyperlight X", "Hitscan Hyperlight N"], &X_EXTRAS);
/// A mouse on the shared receiver whose PID is not one of the two models: DPI, polling and LOD only.
pub static XVI_BASIC: Caps = xvi_caps(&[], &X_EXTRAS_BASIC);

fn xreq(len: u8, class: u8, cmd: u8, data: &[u8], dev: u8) -> Req {
    let mut r = [0u8; 64];
    r[2] = dev;
    r[3] = len;
    r[4] = class;
    r[5] = cmd;
    r[6..6 + data.len()].copy_from_slice(data);
    r
}

pub fn x_firmware(dev: u8) -> Req {
    xreq(16, 0, 0x81, &[], dev)
}
pub fn x_battery() -> Req {
    xreq(2, 0, 0x83, &[], X_DEV)
}
/// `GetDevicePID`: device id 1 and a trailing 2.
pub fn x_device_pid() -> Req {
    xreq(6, 0, 0x8B, &[2], 1)
}
pub fn x_profile() -> Req {
    xreq(1, 0, 0x85, &[], X_DEV)
}

/// One per-profile setting the driver reads and writes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum K {
    Stages,
    Active,
    Rate,
    Lod,
    Motion,
    Angle,
    Sleep,
}

/// (class, set command, request length) of a field; the get command is set | 0x80.
fn kdef(k: K) -> (u8, u8, u8) {
    match k {
        K::Stages => (1, 0x01, 26),
        K::Active => (1, 0x02, 2),
        K::Rate => (1, 0x00, 2),
        K::Lod => (1, 0x08, 2),
        K::Motion => (1, 0x09, 2),
        K::Angle => (1, 0x14, 2),
        K::Sleep => (0, 0x07, 3),
    }
}

pub fn x_get(p: u8, k: K) -> Req {
    let (class, cmd, _) = kdef(k);
    match k {
        // the app asks for six slots
        K::Stages => xreq(10, class, cmd | 0x80, &[p, 6], X_DEV),
        K::Sleep => xreq(3, class, cmd | 0x80, &[p], X_DEV),
        _ => xreq(2, class, cmd | 0x80, &[p], X_DEV),
    }
}

pub fn x_set(p: u8, k: K, v: &[u8]) -> Req {
    let (class, cmd, len) = kdef(k);
    let mut d = vec![p];
    d.extend_from_slice(v);
    xreq(len, class, cmd, &d, X_DEV)
}

/// Split DPI (X/Y apart) is only read: a stage then keeps the Y the mouse has.
pub fn x_split_get(p: u8) -> Req {
    xreq(2, 1, 0x8D, &[p], X_DEV)
}

fn be(a: u8, b: u8) -> u16 {
    (a as u16) << 8 | b as u16
}

fn stages_ok(v: &[u8]) -> bool {
    let n = v[0] as usize;
    (1..=STAGES_MAX as usize).contains(&n)
        && v[1 + 4 * n..].iter().all(|&b| b == 0)
        && (0..2 * n).all(|i| {
            let w = be(v[1 + 2 * i], v[2 + 2 * i]);
            (50..=X_DPI_MAX).contains(&w) && w % 50 == 0
        })
}

/// Every request the web-protocol driver may send. `undo`: a value put back as it was read (any decoded value, but
/// never 8000 Hz).
pub fn xvi_allowed(r: &Req, undo: bool) -> bool {
    if r[0] != 0 || r[1] != 0 {
        return false;
    }
    let (dev, len, class, cmd, d) = (r[2], r[3], r[4], r[5], &r[6..]);
    let zero = |n: usize| d[n..].iter().all(|&b| b == 0);
    let p = (1..=10).contains(&d[0]);
    let one = dev == X_DEV && len == 2 && p && zero(2);
    match (class, cmd) {
        (0, 0x81) => len == 16 && (dev == 0 || dev == X_DEV) && zero(0),
        (0, 0x83) => dev == X_DEV && len == 2 && zero(0),
        (0, 0x8B) => dev == 1 && len == 6 && d[0] == 2 && zero(1),
        (0, 0x85) => dev == X_DEV && len == 1 && zero(0),
        (1, 0x80 | 0x82 | 0x88 | 0x89 | 0x8D | 0x94) => dev == X_DEV && len == 2 && p && zero(1),
        (0, 0x87) => dev == X_DEV && len == 3 && p && zero(1),
        (1, 0x81) => dev == X_DEV && len == 10 && p && d[1] == 6 && zero(2),
        (1, 0x00) => one && if undo { d[1] != X_RATE_8K } else { X_CODES.contains(&d[1]) },
        (1, 0x08) => one && (undo || X_LOD.iter().any(|(v, _)| *v == d[1] as u16)),
        (1, 0x02) => one && (1..=STAGES_MAX).contains(&d[1]),
        (1, 0x09) => one && d[1] <= 1,
        (1, 0x14) => one && (-30..=30).contains(&(d[1] as i8)),
        (0, 0x07) => dev == X_DEV && len == 3 && p && zero(3) && (undo || X_SLEEP.iter().any(|(v, _)| *v == be(d[1], d[2]))),
        (1, 0x01) => dev == X_DEV && len == 26 && p && stages_ok(&d[1..]),
        _ => false,
    }
}

fn x_rate_idx(code: u8) -> u8 {
    let code = if code == 16 { 1 } else { code };
    X_CODES.iter().position(|&c| c == code).map_or(0, |i| i as u8 + 1)
}

/// The value bytes (after the profile echo) of a get reply, checked like OpenMouse's decoders.
fn field_bytes(k: K, p: u8, rep: &[u8]) -> Option<Vec<u8>> {
    let pl = rep.get(6..)?;
    match k {
        K::Stages => {
            let n = *pl.get(1)? as usize;
            if !(1..=6).contains(&n) || pl.len() < 2 + 4 * n {
                return None;
            }
            let v = pl[1..2 + 4 * n].to_vec();
            (0..2 * n).all(|i| (50..=X_DPI_MAX).contains(&be(v[1 + 2 * i], v[2 + 2 * i]))).then_some(v)
        }
        K::Sleep => Some(pl.get(1..3)?.to_vec()),
        K::Motion => (pl[0] == p && pl[1] <= 1).then(|| vec![pl[1]]),
        K::Angle => ((-30..=30).contains(&(pl[1] as i8))).then(|| vec![pl[1]]),
        _ => Some(vec![*pl.get(1)?]),
    }
}

fn sleep_of(v: &[u8]) -> u16 {
    match be(v[0], v[1]) {
        0 | 0xFF00 | 0xFFFF => X_SLEEP_NEVER,
        s => s,
    }
}

/// Read back `got` holds what `want` asked for (1000 Hz may read as code 16; "never" has three spellings).
fn same(k: K, want: &[u8], got: &[u8]) -> bool {
    match k {
        K::Rate => x_rate_idx(want[0]) != 0 && x_rate_idx(want[0]) == x_rate_idx(got[0]),
        K::Sleep => sleep_of(want) == sleep_of(got),
        _ => want == got,
    }
}

/// What the mouse holds now: the settings plus the Y of every stage (kept when split DPI is on).
#[derive(Clone, Debug)]
pub struct XviNow {
    pub set: Settings,
    pub stages: Vec<u8>,
    pub split: bool,
}

/// (field, new value bytes) in write order so that `now` becomes `new`.
pub fn xvi_plan(now: &XviNow, new: &Settings) -> Result<Vec<(K, Vec<u8>)>, String> {
    let cur = &now.set;
    let mut w = Vec::new();
    let n = new.dpi_count.min(STAGES_MAX) as usize;
    let mut st = vec![n as u8];
    for i in 0..n {
        let x = new.dpi[i];
        let old_y = (i < cur.dpi_count as usize).then(|| be(now.stages[3 + 4 * i], now.stages[4 + 4 * i]));
        let y = if now.split { old_y.unwrap_or(x) } else { x };
        st.extend_from_slice(&[(x >> 8) as u8, x as u8, (y >> 8) as u8, y as u8]);
    }
    let stages = (st != now.stages).then_some((K::Stages, st));
    let active = (new.active_stage != cur.active_stage).then(|| (K::Active, vec![new.active_stage]));
    if cur.active_stage > new.dpi_count {
        w.extend(active.into_iter().chain(stages));
    } else {
        w.extend(stages.into_iter().chain(active));
    }
    if new.rate_idx != 0 && new.rate_idx != cur.rate_idx {
        w.push((K::Rate, vec![*X_CODES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?]));
    }
    for (k, &v) in &new.extras {
        if cur.extras.get(k) == Some(&v) {
            continue;
        }
        w.push(match k.as_str() {
            "lod" => (K::Lod, vec![v as u8]),
            "motion_sync" => (K::Motion, vec![v as u8]),
            "angle_tune" => (K::Angle, vec![v as i16 as i8 as u8]),
            "sleep" => (K::Sleep, vec![(v >> 8) as u8, v as u8]),
            _ => return Err(format!("setting {k} tidak dikenal")),
        });
    }
    Ok(w)
}

pub struct HitscanXvi {
    dev: Option<hid::Device>,
    open: bool,
    pid: u16,
    present: Vec<(u16, u16)>,
    /// PID of the mouse: the cable's own, or the paired one from GetDevicePID on the receiver.
    model: Option<u16>,
    profile: u8,
    /// The paired mouse became known after connect: reconnect once so the full caps apply.
    reconnect: bool,
    last_poll: Option<Instant>,
    undo: Option<Req>,
    #[cfg(test)]
    sim: Option<tests::XviSim>,
}

impl Default for HitscanXvi {
    fn default() -> Self {
        HitscanXvi {
            dev: None,
            open: false,
            pid: 0,
            present: Vec::new(),
            model: None,
            profile: 1,
            reconnect: false,
            last_poll: None,
            undo: None,
            #[cfg(test)]
            sim: None,
        }
    }
}

fn model_name(pid: u16) -> Option<&'static str> {
    match pid {
        PID_X => Some("Hitscan Hyperlight X"),
        PID_N => Some("Hitscan Hyperlight N"),
        _ => None,
    }
}

impl HitscanXvi {
    fn receiver(&self) -> bool {
        self.pid == PID_RX8K
    }

    fn known(&self) -> bool {
        self.model.and_then(model_name).is_some()
    }

    /// Feature report 0 out, then polls feature report 0 every 20 ms for the reply with the same class and command
    /// (vendor app: 30 polls per send, 5 sends). 0x02 = mouse asleep.
    fn tx_with(&mut self, r: &Req, sends: u32, polls: u32) -> Result<Vec<u8>, String> {
        if !xvi_allowed(r, self.undo.as_ref() == Some(r)) {
            return Err(format!("perintah {:02X?} tidak ada di whitelist Hitscan", &r[..8]));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(r);
        }
        let Some(dev) = self.dev.as_mut() else { return Err("device belum dibuka".into()) };
        for _ in 0..sends {
            dev.set_feature(0, r)?;
            for _ in 0..polls {
                sleep(Duration::from_millis(X_POLL_MS));
                let Ok(b) = dev.get_feature(0) else { continue };
                let rep = if b.len() > 64 || b.first() == Some(&0) { &b[1..] } else { &b[..] };
                if rep.len() < 6 || rep[4] != r[4] || rep[5] != r[5] {
                    continue;
                }
                match rep[0] {
                    X_OK => return Ok(rep.to_vec()),
                    X_ASLEEP => return Err("mouse tidur atau di luar jangkauan".into()),
                    _ => {}
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn tx(&mut self, r: &Req) -> Result<Vec<u8>, String> {
        self.tx_with(r, X_SENDS, X_POLLS)
    }

    fn read_profile(&mut self) -> Result<u8, String> {
        let p = self.tx(&x_profile())?.get(6).copied().unwrap_or(0);
        if !(1..=10).contains(&p) {
            return Err("profil di mouse tidak valid".into());
        }
        self.profile = p;
        Ok(p)
    }

    fn field(&mut self, p: u8, k: K) -> Result<Vec<u8>, String> {
        let rep = self.tx(&x_get(p, k))?;
        field_bytes(k, p, &rep).ok_or_else(|| "jawaban mouse tidak valid".into())
    }

    fn read_now(&mut self, p: u8) -> Result<XviNow, String> {
        let stages = self.field(p, K::Stages)?;
        let n = stages[0];
        if n > STAGES_MAX {
            return Err("tabel DPI di mouse tidak didukung".into());
        }
        let active = self.field(p, K::Active)?[0];
        if !(1..=n).contains(&active) {
            return Err("stage DPI aktif di mouse tidak valid".into());
        }
        let rate = self.field(p, K::Rate)?[0];
        let mut dpi = [0u16; STAGES];
        for (i, d) in dpi.iter_mut().enumerate().take(n as usize) {
            *d = be(stages[1 + 4 * i], stages[2 + 4 * i]);
        }
        let mut extras = BTreeMap::new();
        let lod = self.field(p, K::Lod)?[0];
        if X_LOD.iter().any(|(v, _)| *v == lod as u16) {
            extras.insert("lod".to_string(), lod as u16);
        }
        let mut split = false;
        if self.known() {
            let rep = self.tx(&x_split_get(p))?;
            split = rep.get(6) == Some(&p) && rep.get(7) == Some(&1);
            extras.insert("motion_sync".to_string(), self.field(p, K::Motion)?[0] as u16);
            extras.insert("angle_tune".to_string(), self.field(p, K::Angle)?[0] as i8 as i16 as u16);
            if let Ok(v) = self.field(p, K::Sleep) {
                let s = sleep_of(&v);
                if X_SLEEP.iter().any(|(o, _)| *o == s) {
                    extras.insert("sleep".to_string(), s);
                }
            }
        }
        let set = Settings { rate_idx: x_rate_idx(rate), dpi_count: n, active_stage: active, dpi, scroll_reversed: false, debounce_ms: 0, extras };
        Ok(XviNow { set, stages, split })
    }

    fn battery(&mut self) -> Option<Battery> {
        let rep = self.tx(&x_battery()).ok()?;
        let (c, pct) = (*rep.get(6)?, *rep.get(7)?);
        (c <= 1 && pct <= 100).then_some(Battery { percent: Some(pct), charging: c == 1, ..Battery::now() })
    }

    fn publish(&mut self, cx: &Ctx, ev: Event) -> Result<Settings, String> {
        let r = self.read_profile().and_then(|p| self.read_now(p));
        let set = r.map(|n| n.set);
        let shown = set.clone();
        cx.update_event(
            |s| match shown {
                Ok(v) => {
                    s.settings = Some(v);
                    s.responding = true;
                }
                Err(e) => {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            },
            ev,
        );
        set
    }

    fn roll_back(&mut self, p: u8, done: &[(K, Vec<u8>)]) {
        for (k, old) in done.iter().rev() {
            if *k == K::Rate && old[0] == X_RATE_8K {
                continue;
            }
            let f = x_set(p, *k, old);
            self.undo = Some(f);
            let ok = self.tx(&f).is_ok();
            self.undo = None;
            if !ok {
                return;
            }
        }
    }

    /// Opens the 64-byte feature collection of `pid` that answers the firmware query (read-only identify).
    fn open_pid(&mut self, pid: u16) -> Option<Result<(), String>> {
        let mut why = None;
        for (path, c) in hid::collections(VID, pid) {
            if c.feature_len != 65 {
                continue;
            }
            match hid::Device::open_shared(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.pid = pid;
                    let dev = if pid == PID_RX8K { 0 } else { X_DEV };
                    let ok = self.tx_with(&x_firmware(dev), 2, 10).is_ok_and(|r| r.get(6..10).is_some_and(|v| v.iter().any(|&b| b != 0)));
                    if ok {
                        return Some(Ok(()));
                    }
                    self.dev = None;
                }
                Err(e) => why = Some(format!("gagal membuka device: {e}")),
            }
        }
        why.map(Err)
    }

    fn paired_pid(&mut self) -> Option<u16> {
        let rep = self.tx(&x_device_pid()).ok()?;
        let pid = be(*rep.get(10)?, *rep.get(11)?);
        (pid != 0).then_some(pid)
    }
}

impl Driver for HitscanXvi {
    fn caps(&self) -> &'static Caps {
        if self.open && !self.known() {
            &XVI_BASIC
        } else {
            &XVI_CAPS
        }
    }

    fn model_known(&self) -> bool {
        !self.open || self.known()
    }

    fn refresh_model(&mut self, _cx: &Ctx) {
        if self.open && self.receiver() && !self.known() {
            self.model = self.paired_pid();
            self.reconnect = self.known();
        }
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let found = present(&XVI_IDS);
        if found.is_empty() {
            return Connect::Absent;
        }
        let mut err = None;
        for &(_, pid) in &found {
            match self.open_pid(pid) {
                Some(Ok(())) => {
                    self.open = true;
                    self.present = found.clone();
                    self.reconnect = false;
                    self.last_poll = None;
                    self.model = if self.receiver() { self.paired_pid() } else { Some(pid) };
                    let rx_fw = if self.receiver() { self.tx(&x_firmware(0)).ok() } else { None };
                    let fw = |r: Option<Vec<u8>>| r.and_then(|r| r.get(6..10).map(|v| format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]))).unwrap_or_default();
                    let mouse_fw = fw(self.tx(&x_firmware(X_DEV)).ok());
                    let name = self.model.and_then(model_name).unwrap_or("Hitscan Hyperlight");
                    let wired = !self.receiver();
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = wired;
                        s.mode = Some(if wired { MODE_CABLE } else { MODE_DONGLE }.into());
                        s.error = None;
                        s.firmware = Some(Firmware { name: name.into(), receiver: fw(rx_fw), mouse: mouse_fw, model: name.into(), max_dpi: X_DPI_MAX });
                    });
                    return Connect::Ok;
                }
                Some(Err(e)) => err = Some(e),
                None => {}
            }
        }
        match err {
            Some(e) => {
                cx.update(|s| s.error = Some(e));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn release(&mut self) {
        self.dev = None;
        self.open = false;
        self.model = None;
    }

    fn plug_changed(&mut self) -> bool {
        std::mem::take(&mut self.reconnect) || self.present != present(&XVI_IDS)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let bat = self.battery();
        cx.update(|s| {
            s.error = None;
            if bat.is_some() {
                s.battery = bat;
            }
        });
        let _ = self.publish(cx, Event::Changed);
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        self.battery()
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.publish(cx, Event::Changed).map(Some)
    }

    /// No notification collection is known (input report 4 sits in an undescribed collection): the active stage is
    /// asked every 5 s so the DPI button shows.
    fn pump(&mut self, cx: &Ctx) {
        if self.last_poll.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        self.last_poll = Some(Instant::now());
        let Some(cur) = cx.state().settings else { return };
        let p = self.profile;
        let Ok(v) = self.field(p, K::Active) else { return };
        let stage = v[0];
        if stage != cur.active_stage && (1..=cur.dpi_count).contains(&stage) {
            cx.update_event(
                |s| {
                    if let Some(set) = s.settings.as_mut() {
                        set.active_stage = stage;
                    }
                },
                Event::DpiButton(stage),
            );
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let caps = self.caps();
        let p = self.read_profile()?;
        let now = self.read_now(p).map_err(|e| format!("baca setting gagal: {e}"))?;
        let mut new = new;
        if caps.onboard.dpi_readonly {
            // an unknown sensor: DPI and the stage table are shown and kept, never written
            new.dpi = now.set.dpi;
            new.dpi_count = now.set.dpi_count;
        }
        check_settings(caps, caps.dpi_max, &new, &now.set)?;
        let steps = xvi_plan(&now, &new)?;
        let mut done: Vec<(K, Vec<u8>)> = Vec::new();
        let mut res = Ok(());
        for (k, v) in &steps {
            let old = match self.field(p, *k) {
                Ok(o) => o,
                Err(e) => {
                    res = Err(format!("baca setting gagal: {e}"));
                    break;
                }
            };
            done.push((*k, old));
            let r = self.tx(&x_set(p, *k, v)).and_then(|_| self.field(p, *k));
            match r {
                Ok(got) if same(*k, v, &got) => {}
                Ok(_) => {
                    res = Err("mouse tidak menyimpan nilai yang ditulis".into());
                    break;
                }
                Err(e) => {
                    res = Err(format!("tulis setting gagal: {e}"));
                    break;
                }
            }
        }
        if res.is_err() {
            self.roll_back(p, &done);
        }
        if let Err(e) = self.publish(cx, Event::Changed) {
            res = res.and(Err(format!("read-back gagal: {e}")));
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn cx() -> (Ctx, Arc<Mutex<crate::device::State>>) {
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    // ---------------- native protocol ----------------

    pub struct LegacySim {
        pub img: Vec<u8>,
        pub sent: Vec<[u8; LEN]>,
        /// Writes to this address are echoed but not stored.
        pub stuck: Option<usize>,
    }

    impl LegacySim {
        pub fn new() -> Self {
            let mut img = vec![0u8; IMAGE];
            let mut put = |a: usize, d: &[u8]| img[a..a + d.len()].copy_from_slice(d);
            put(A_RATE, &scalar_rec(1));
            put(A_COUNT, &scalar_rec(4));
            put(A_STAGE, &scalar_rec(1));
            for (i, d) in [400u16, 800, 1600, 3200].iter().enumerate() {
                put(A_DPI + 4 * i, &encode_dpi(*d).unwrap());
            }
            put(A_LOD, &scalar_rec(1));
            put(A_DEBOUNCE, &scalar_rec(4));
            put(A_MOTION, &scalar_rec(0));
            put(A_ANGLE_SNAP, &scalar_rec(0));
            put(A_RIPPLE, &scalar_rec(1));
            LegacySim { img, sent: Vec::new(), stuck: None }
        }

        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            self.sent.push(*f);
            let addr = ((f[3] as usize) << 8) | f[4] as usize;
            let len = f[5] as usize;
            match f[1] {
                C_READ => {
                    let mut r = *f;
                    r[6..6 + len].copy_from_slice(&self.img[addr..addr + len]);
                    r[16] = checksum(&r[..16]);
                    Ok(r)
                }
                C_WRITE => {
                    if self.stuck != Some(addr) {
                        self.img[addr..addr + len].copy_from_slice(&f[6..6 + len]);
                    }
                    Ok(*f)
                }
                // Hyperlight on the cable: 60 %, charging, 4003 mV (docs/hitscan-protocol.md)
                C_BATTERY => Ok(frame(C_BATTERY, 0, 0, &[0x3C, 0x01, 0x0F, 0xA3])),
                C_VERSION => Ok(frame(C_VERSION, 0, 0, &[1, 2])),
                _ => Err("?".into()),
            }
        }
    }

    fn legacy() -> Hitscan {
        let mut d = Hitscan { pid: PID_RX, open: true, ..Default::default() };
        d.sim = Some(LegacySim::new());
        d
    }

    fn hex(f: &[u8]) -> Vec<u8> {
        f.to_vec()
    }

    /// OpenMouse src/hitscan/index.test.ts payloads, with the Windows report id 8 in front.
    #[test]
    fn frames_match_openmouse() {
        assert_eq!(hex(&req_read(4, 1)), [8, 8, 0, 0, 4, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x40]);
        assert_eq!(hex(&req_write(0, &[1, 0x54])), [8, 7, 0, 0, 0, 2, 1, 0x54, 0, 0, 0, 0, 0, 0, 0, 0, 0xEF]);
        assert_eq!(hex(&req_cmd(3)), [8, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x4A]);
        assert_eq!(scalar_rec(255), [255, 0x56]);
        assert_eq!(checksum(&[0xFF, 0xFF, 0]), 0x57);
        let b = frame(C_BATTERY, 0, 0, &[87, 1, 0x0F, 0xA0]);
        assert_eq!(parse_battery(&b), Some(Battery { percent: Some(87), charging: true, ..Battery::now() }));
        assert_eq!(parse_battery(&frame(C_BATTERY, 0, 0, &[101, 0, 0, 0])), None);
    }

    /// src/hitscan/settings.test.ts: the 4050 split, high bit as 0x44, canonical decode only.
    #[test]
    fn dpi_records() {
        for (dpi, rec) in [
            (50, [0, 0, 0]),
            (400, [7, 7, 0]),
            (800, [15, 15, 0]),
            (4050, [80, 80, 0]),
            (4100, [40, 40, 0x11]),
            (25600, [255, 255, 0x11]),
            (25700, [0, 0, 0x55]),
            (26000, [3, 3, 0x55]),
        ] {
            let r = encode_dpi(dpi).unwrap();
            assert_eq!(r[..3], rec, "{dpi}");
            assert_eq!(decode_dpi(&r), Some(dpi));
        }
        // 4150 is quantised by the app; Wispmouse refuses it (its caps list only exact values)
        for dpi in [0, 49, 75, 4150, 26050] {
            assert_eq!(encode_dpi(dpi), None, "{dpi}");
        }
        for rec in [[1u8, 2, 0], [0, 0, 0x11], [255, 255, 0x55], [0, 0, 0x22]] {
            let full = [rec[0], rec[1], rec[2], checksum(&rec)];
            assert_eq!(decode_dpi(&full), None);
        }
        assert_eq!(decode_dpi(&[7, 7, 0, 0]), None);
        for r in RANGES.iter() {
            assert!((r.min..=r.max).step_by(r.step as usize).all(|d| decode_dpi(&encode_dpi(d).unwrap()) == Some(d)));
        }
    }

    #[test]
    fn whitelist_refuses_dangerous_frames() {
        for c in [0x01, 0x02, 0x03, 0x05, 0x06, 0x09, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x11, 0x14, 0x16, 0x18, 0x1A, 0xB3, 0xF0, 0xF1] {
            assert!(!legacy_allowed(&req_cmd(c)), "{c:02X}");
        }
        assert!(legacy_allowed(&req_cmd(C_BATTERY)) && legacy_allowed(&req_cmd(C_VERSION)));
        assert!(legacy_allowed(&req_read(0xB6, 10)) && !legacy_allowed(&req_read(0xB7, 10)) && !legacy_allowed(&req_read(0x100, 10)));
        // 8000 Hz, a bad record checksum, an unknown address, a quantised DPI
        assert!(!legacy_allowed(&req_write(A_RATE, &scalar_rec(RATE_8K))));
        assert!(legacy_allowed(&req_write(A_RATE, &scalar_rec(32))));
        assert!(!legacy_allowed(&req_write(A_RATE, &[1, 0])));
        assert!(!legacy_allowed(&req_write(0xB5, &scalar_rec(1))));
        assert!(!legacy_allowed(&req_write(A_DEBOUNCE, &scalar_rec(9))));
        assert!(!legacy_allowed(&req_write(A_DPI + 16, &encode_dpi(800).unwrap())));
        assert!(!legacy_allowed(&req_write(A_DPI, &[40, 40, 0x11, 0])));
        assert!(!undo_ok(A_RATE, &scalar_rec(RATE_8K)));
        assert!(!legacy_allowed(&req_write(0x60, &[1, 2, 0, checksum(&[1, 2, 0])])));
    }

    #[test]
    fn legacy_read_and_apply() {
        let (c, st) = cx();
        let mut d = legacy();
        d.read_all(&c);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 4, 2, 4));
        assert_eq!(s.dpi[..4], [400, 800, 1600, 3200]);
        assert_eq!(s.extras.get("ripple"), Some(&1));
        assert_eq!(st.lock().unwrap().battery, Some(Battery { percent: Some(60), charging: true, ..Battery::now() }));
        let mut new = s.clone();
        new.dpi[1] = 12000;
        new.rate_idx = 6;
        new.dpi_count = 2;
        new.active_stage = 2;
        new.extras.insert("lod".into(), 2);
        d.apply_settings(&c, new.clone()).unwrap();
        let img = d.sim.as_ref().unwrap().img.clone();
        assert_eq!(parse_image(&img).unwrap(), new);
        // every write was a whitelisted record, each followed by its read-back
        let sent = &d.sim.as_ref().unwrap().sent;
        assert!(sent.iter().filter(|f| f[1] == C_WRITE).all(legacy_allowed));
        // 8000 Hz is not in the list
        let mut bad = new.clone();
        bad.rate_idx = 7;
        assert!(d.apply_settings(&c, bad).is_err());
        let mut q = new;
        q.dpi[0] = 4150;
        assert!(d.apply_settings(&c, q).is_err());
    }

    #[test]
    fn legacy_rolls_back_when_a_record_does_not_stick() {
        let (c, _) = cx();
        let mut d = legacy();
        let before = d.sim.as_ref().unwrap().img.clone();
        let mut new = parse_image(&before).unwrap();
        new.dpi[0] = 1000;
        new.debounce_ms = 2;
        d.sim.as_mut().unwrap().stuck = Some(A_DEBOUNCE);
        assert!(d.apply_settings(&c, new).is_err());
        assert_eq!(d.sim.as_ref().unwrap().img, before);
    }

    #[test]
    fn legacy_stage_count_order() {
        let img = LegacySim::new().img;
        let cur = parse_image(&img).unwrap();
        let mut new = cur.clone();
        new.dpi_count = 1;
        new.active_stage = 1;
        let w = plan(&img, &cur, &new).unwrap();
        assert_eq!(w.iter().map(|(a, _)| *a).collect::<Vec<_>>(), [A_STAGE, A_COUNT]);
    }

    // ---------------- web protocol ----------------

    pub struct XviSim {
        pub profile: u8,
        pub stages: Vec<u8>,
        pub active: u8,
        pub rate: u8,
        pub lod: u8,
        pub motion: u8,
        pub angle: u8,
        pub sleep: [u8; 2],
        pub split: u8,
        pub pid: u16,
        pub stuck_rate: bool,
        pub sent: Vec<Req>,
    }

    impl XviSim {
        pub fn new() -> Self {
            XviSim {
                profile: 1,
                stages: vec![3, 0x01, 0x90, 0x01, 0x90, 0x03, 0x20, 0x03, 0x20, 0x06, 0x40, 0x06, 0x40],
                active: 2,
                rate: 1,
                lod: 1,
                motion: 0,
                angle: 0,
                sleep: [0, 60],
                split: 0,
                pid: PID_X,
                stuck_rate: false,
                sent: Vec::new(),
            }
        }

        pub fn answer(&mut self, r: &Req) -> Result<Vec<u8>, String> {
            self.sent.push(*r);
            let p = self.profile;
            let d = &r[6..];
            let pl: Vec<u8> = match (r[4], r[5]) {
                (0, 0x81) => vec![1, 0, 3, 7],
                (0, 0x83) => vec![1, 88],
                (0, 0x8B) => vec![0, 0, 0x37, 0x70, (self.pid >> 8) as u8, self.pid as u8],
                (0, 0x85) => vec![p],
                (1, 0x81) => [vec![p], self.stages.clone()].concat(),
                (1, 0x82) => vec![p, self.active],
                (1, 0x80) => vec![p, if self.rate == 1 { 16 } else { self.rate }],
                (1, 0x88) => vec![p, self.lod],
                (1, 0x89) => vec![p, self.motion],
                (1, 0x94) => vec![p, self.angle],
                (1, 0x8D) => vec![p, self.split],
                (0, 0x87) => vec![p, self.sleep[0], self.sleep[1]],
                (1, 0x01) => {
                    let n = d[1] as usize;
                    self.stages = d[1..2 + 4 * n].to_vec();
                    vec![p]
                }
                (1, 0x02) => {
                    self.active = d[1];
                    vec![p]
                }
                (1, 0x00) => {
                    if !self.stuck_rate {
                        self.rate = d[1];
                    }
                    vec![p]
                }
                (1, 0x08) => {
                    self.lod = d[1];
                    vec![p]
                }
                (1, 0x09) => {
                    self.motion = d[1];
                    vec![p]
                }
                (1, 0x14) => {
                    self.angle = d[1];
                    vec![p]
                }
                (0, 0x07) => {
                    self.sleep = [d[1], d[2]];
                    vec![p]
                }
                _ => return Err("?".into()),
            };
            let mut rep = vec![X_OK, 0, 0, pl.len() as u8, r[4], r[5]];
            rep.extend(pl);
            rep.resize(64, 0);
            Ok(rep)
        }
    }

    fn xvi(pid: u16) -> HitscanXvi {
        let mut d = HitscanXvi { open: true, pid, model: Some(pid), ..Default::default() };
        d.sim = Some(XviSim::new());
        d
    }

    /// src/hitscan/xvi.test.ts request bytes.
    #[test]
    fn xvi_frames_match_openmouse() {
        assert_eq!(x_get(3, K::Rate)[..7], [0, 0, 2, 2, 1, 0x80, 3]);
        assert_eq!(x_set(2, K::Rate, &[1])[..8], [0, 0, 2, 2, 1, 0, 2, 1]);
        assert_eq!(x_set(1, K::Sleep, &[0xFF, 0xFF])[6..9], [1, 0xFF, 0xFF]);
        assert_eq!(x_split_get(3)[2..7], [2, 2, 1, 0x8D, 3]);
        let s = x_set(1, K::Stages, &[2, 0x01, 0x90, 0x01, 0x90, 0x03, 0x20, 0x03, 0x20]);
        assert_eq!(s[..14], [0, 0, 2, 26, 1, 1, 1, 2, 0x01, 0x90, 0x01, 0x90, 0x03, 0x20]);
        assert_eq!(x_device_pid()[..7], [0, 0, 1, 6, 0, 0x8B, 2]);
        assert_eq!(x_firmware(0)[..6], [0, 0, 0, 16, 0, 0x81]);
    }

    #[test]
    fn xvi_whitelist() {
        for r in [x_firmware(0), x_firmware(2), x_battery(), x_device_pid(), x_profile(), x_split_get(1)] {
            assert!(xvi_allowed(&r, false), "{:02X?}", &r[..8]);
        }
        for k in [K::Stages, K::Active, K::Rate, K::Lod, K::Motion, K::Angle, K::Sleep] {
            assert!(xvi_allowed(&x_get(1, k), false), "{k:?}");
        }
        assert!(!xvi_allowed(&x_set(1, K::Rate, &[X_RATE_8K]), false));
        assert!(!xvi_allowed(&x_set(1, K::Rate, &[X_RATE_8K]), true));
        assert!(xvi_allowed(&x_set(1, K::Rate, &[8]), true) && !xvi_allowed(&x_set(1, K::Rate, &[8]), false));
        assert!(!xvi_allowed(&x_set(1, K::Angle, &[31]), false));
        assert!(xvi_allowed(&x_set(1, K::Angle, &[(-30i8) as u8]), false));
        assert!(!xvi_allowed(&x_set(1, K::Stages, &[5, 0, 50, 0, 50]), false));
        assert!(!xvi_allowed(&x_set(1, K::Stages, &[1, 0x75, 0x80, 0x75, 0x80]), false), "30080 DPI");
        // profile switch / reset / names, buttons, macros, timings
        for (class, cmd) in [(0, 0x05), (0, 0x0D), (0, 0x0E), (3, 0x00), (3, 0x03), (4, 0x01), (4, 0x02), (0, 0x08), (1, 0x0B), (1, 0x0D)] {
            assert!(!xvi_allowed(&xreq(2, class, cmd, &[1, 1], X_DEV), true), "{class} {cmd:02X}");
        }
    }

    #[test]
    fn xvi_read_and_apply() {
        let (c, st) = cx();
        let mut d = xvi(PID_X);
        d.read_all(&c);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage), (2, 3, 2));
        assert_eq!(s.dpi[..3], [400, 800, 1600]);
        assert_eq!(s.extras.get("sleep"), Some(&60));
        assert_eq!(st.lock().unwrap().battery, Some(Battery { percent: Some(88), charging: true, ..Battery::now() }));
        let mut new = s.clone();
        new.dpi_count = 4;
        new.dpi[3] = 25550;
        new.rate_idx = 4;
        new.extras.insert("lod".into(), 0x87);
        new.extras.insert("angle_tune".into(), -12i16 as u16);
        new.extras.insert("sleep".into(), X_SLEEP_NEVER);
        d.apply_settings(&c, new.clone()).unwrap();
        assert_eq!(st.lock().unwrap().settings.clone().unwrap(), new);
        let sim = d.sim.as_ref().unwrap();
        assert_eq!((sim.rate, sim.lod, sim.angle, sim.sleep), (64, 0x87, (-12i8) as u8, [0xFF, 0xFF]));
        let mut bad = new;
        bad.rate_idx = 5;
        assert!(d.apply_settings(&c, bad).is_err());
    }

    #[test]
    fn xvi_split_keeps_y_and_rolls_back() {
        let (c, st) = cx();
        let mut d = xvi(PID_N);
        d.sim.as_mut().unwrap().split = 1;
        d.sim.as_mut().unwrap().stages = vec![1, 0x01, 0x90, 0x03, 0x20];
        d.sim.as_mut().unwrap().active = 1;
        d.read_all(&c);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.dpi[0] = 1600;
        d.apply_settings(&c, new.clone()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().stages, [1, 0x06, 0x40, 0x03, 0x20]);
        // a polling rate that does not stick: the DPI written before it goes back
        d.sim.as_mut().unwrap().stuck_rate = true;
        let mut n2 = new.clone();
        n2.dpi[0] = 2000;
        n2.rate_idx = 3;
        assert!(d.apply_settings(&c, n2).is_err());
        assert_eq!(d.sim.as_ref().unwrap().stages, [1, 0x06, 0x40, 0x03, 0x20]);
    }

    #[test]
    fn xvi_unknown_receiver_mouse_gets_basic_caps() {
        let (c, st) = cx();
        let mut d = xvi(PID_RX8K);
        d.model = Some(0x0999);
        assert!(!d.model_known());
        assert_eq!(d.caps().extras.len(), 1);
        d.read_all(&c);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!(s.extras.keys().collect::<Vec<_>>(), ["lod"]);
        let mut new = s;
        new.extras.insert("motion_sync".into(), 1);
        assert!(d.apply_settings(&c, new).is_err());
        // an unknown sensor: DPI and the stage table are never written
        assert!(XVI_BASIC.onboard.dpi_readonly && !XVI_BASIC.onboard.stages_editable && !XVI_CAPS.onboard.dpi_readonly);
        let mut keep_dpi = st.lock().unwrap().settings.clone().unwrap();
        keep_dpi.dpi[0] += 50;
        d.apply_settings(&c, keep_dpi).unwrap();
        let (sc, sm, _) = kdef(K::Stages);
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|r| (r[4], r[5]) != (sc, sm)));
        // basic reads never ask for motion sync / angle / sleep / split
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|r| !matches!((r[4], r[5]), (1, 0x89 | 0x94 | 0x8D) | (0, 0x87))));
        // the paired mouse turns out to be a Hyperlight X: one reconnect for the full caps
        d.sim.as_mut().unwrap().pid = PID_X;
        d.refresh_model(&c);
        assert!(d.model_known() && d.reconnect);
        assert_eq!(d.caps().id, "hitscan-xvi");
        assert_eq!(d.caps().extras.len(), 4);
    }

    #[test]
    fn closed_drivers_show_full_caps() {
        assert_eq!(HitscanXvi::default().caps().extras.len(), 4);
        assert!(HitscanXvi::default().model_known());
        assert_eq!(Hitscan::default().caps().id, "hitscan");
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn xvi_answers_through_windows() {
        for pid in [PID_X, PID_RX8K] {
            let (mut s, mut reply) = (XviSim::new(), vec![0u8; 64]);
            let _m = crate::replay::feature_mouse(VID, pid, "", &[crate::replay::col(0xFFFF, 1, 0, 0, 65)], move |f| {
                if let Some(q) = f {
                    reply = s.answer(q.try_into().unwrap()).unwrap_or(vec![0; 64]);
                }
                reply.clone()
            });
            let (was, now) = crate::replay::whole_app(|s| s.dpi[1] = 900);
            assert_eq!((was.settings.unwrap().dpi[1], was.unknown_model), (800, false), "{pid:04X}");
            assert_eq!(now.settings.unwrap().dpi[1], 900, "{pid:04X}");
        }
    }
}
