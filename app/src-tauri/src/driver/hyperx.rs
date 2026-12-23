// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/hyperx/index.ts, src/drivers/hyperx/hid.ts,
// src/drivers/hyperx/hid.test.ts
//! HyperX legacy ("NGenuity2") mice: Pulsefire Haste (Kingston 0951 and HP 03F0 ids).
//!
//! Every frame comes from OpenMouse's codec and driver (`src/hyperx/index.ts`, `src/drivers/hyperx/hid.ts`) and their
//! test vectors. Details and sources: docs/hyperx-protocol.md.
//!
//! One vendor collection (usage page 0xFF00, usage 0x01), report ID 0, 64-byte output and input reports. Reads
//! (0x46 connection, 0x50 hardware info, 0x51 battery, 0x53 DPI) echo their opcode at byte 0 of the reply. Writes
//! (0xD3 sub-commands) have no reply, so every write is read back through 0x53; OpenMouse sends `DE 03` (save DPI)
//! after its DPI and lift-off writes and so do we. Never sent: polling 0xD0 (no read exists, so it cannot be read
//! back), LED 0xD2, buttons 0xD4, save-all `DE FF`.
//!
//! The newer NGENUITY 3.x mice (Pulsefire Haste 2) speak another protocol: driver::hyperx_universal.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

pub const VID_KINGSTON: u16 = 0x0951;
pub const VID_HP: u16 = 0x03F0;
const PAGE: u16 = 0xFF00;
const USAGE: u16 = 0x0001;
/// Report ID 0 + 64 bytes: what Windows reports for this collection's input and output reports.
const REPORT_LEN: u16 = 65;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";
/// OpenMouse `RESPONSE_TIMEOUT_MS`.
const REPLY_WAIT: Duration = Duration::from_millis(500);
/// OpenMouse `WRITE_SETTLE_MS` / `WRITE_CONFIRM_ATTEMPTS`.
const SETTLE_MS: u64 = 60;
const CONFIRM_TRIES: u32 = 5;
/// The DPI button is not heard: the settings are read again at most this often (battery tick).
const REFRESH_EVERY: Duration = Duration::from_secs(30);

pub const GET_CONNECTION: u8 = 0x46;
pub const GET_HARDWARE_INFO: u8 = 0x50;
pub const GET_BATTERY: u8 = 0x51;
pub const GET_DPI: u8 = 0x53;
const SET_DPI: u8 = 0xD3;
const SAVE: u8 = 0xDE;
/// `encodeSave(0x03)`: "saves DPI only", what OpenMouse sends after its DPI and lift-off writes.
const SAVE_DPI: [u8; 2] = [SAVE, 0x03];

/// DPI is stored as DPI / 100 (200..16000).
const DPI_STEP: u16 = 100;
const CODE_MIN: u16 = 2;
const CODE_MAX: u16 = 160;
pub const STAGES: usize = 5;

/// One USB product: (VID, PID, dongle, name).
pub type Id = (u16, u16, bool, &'static str);

pub struct Model {
    pub caps: &'static Caps,
    pub ids: &'static [Id],
    /// (VID, usage page) a new model of this protocol may come in on (`Driver::family`).
    pub family: &'static [(u16, u16)],
}

/// Lift-off byte of 0x53 / `D3 05`: 1 = 1 mm (Low), 2 = 2 mm (High).
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], usb_ids: &'static [(u16, u16)]) -> Caps {
    Caps {
        id,
        name,
        models,
        // OpenMouse has no hardware verification for this protocol (codec and driver only)
        verified: false,
        settings: true,
        dpi_min: CODE_MIN * DPI_STEP,
        dpi_max: CODE_MAX * DPI_STEP,
        dpi_step: DPI_STEP,
        // no polling read exists, so polling is never written (it could not be read back)
        rates_hz: &[],
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: STAGES as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &EXTRAS,
        reset: false,
        onboard: super::Onboard { stages_editable: true, ..super::NO_ONBOARD },
        official_app: Some("HyperX NGENUITY"),
        official_msg: "App resmi mouse sedang terbuka",
        // OpenMouse names no process for NGENUITY
        official_exe: None,
        usb_ids,
    }
}

pub static CAPS_HASTE: Caps = caps(
    "hyperx-haste",
    "HyperX Pulsefire Haste",
    &["HyperX Pulsefire Haste"],
    &[(VID_KINGSTON, 0x1727), (VID_HP, 0x0F8F), (VID_HP, 0x048E), (VID_HP, 0x028E)],
);
/// A HyperX mouse of this protocol whose USB id no driver lists: the basic settings (DPI, stages, lift-off) within
/// the only known model's limits, capped by the maximum the mouse reports.
pub static CAPS_FAMILY: Caps = caps("hyperx-legacy", "HyperX (model belum dikenal)", &["Mouse HyperX lain (protokol lama, model belum dikenal)"], &[]);

pub static HASTE: Model = Model {
    caps: &CAPS_HASTE,
    ids: &[
        (VID_KINGSTON, 0x1727, false, "Pulsefire Haste"),
        (VID_HP, 0x0F8F, false, "Pulsefire Haste"),
        (VID_HP, 0x048E, false, "Pulsefire Haste"),
        (VID_HP, 0x028E, true, "Pulsefire Haste"),
    ],
    family: &[],
};
/// New models on Kingston's VID only: HP's VID and the vendor page 0xFF00 are shared with many other devices.
pub static FAMILY: Model = Model { caps: &CAPS_FAMILY, ids: &[], family: &[(VID_KINGSTON, PAGE)] };

// ---------- frames (bytes after report ID 0; the HID layer pads to 64 with zeros) ----------

/// `encodeSelectProfile`: `D3 00 00 01 slot`.
pub fn select_stage(slot: u8) -> Vec<u8> {
    vec![SET_DPI, 0x00, 0x00, 0x01, slot]
}

/// `encodeEnableProfiles`: `D3 01 00 01 mask`.
pub fn enable_stages(mask: u8) -> Vec<u8> {
    vec![SET_DPI, 0x01, 0x00, 0x01, mask]
}

/// `encodeSetDpi`: `D3 02 slot 02 code_lo code_hi`, code = DPI / 100.
pub fn set_dpi(slot: u8, dpi: u16) -> Vec<u8> {
    let c = (dpi / DPI_STEP).to_le_bytes();
    vec![SET_DPI, 0x02, slot, 0x02, c[0], c[1]]
}

/// `encodeSetLod`: `D3 05 00 01 mm mm`.
pub fn set_lod(mm: u8) -> Vec<u8> {
    vec![SET_DPI, 0x05, 0x00, 0x01, mm, mm]
}

/// The only frames this driver sends (checked right before each write).
pub fn allowed(f: &[u8]) -> bool {
    match f {
        [GET_CONNECTION] | [GET_HARDWARE_INFO] | [GET_BATTERY] | [GET_DPI] => true,
        [SET_DPI, 0x00, 0x00, 0x01, slot] => (*slot as usize) < STAGES,
        [SET_DPI, 0x01, 0x00, 0x01, mask] => (1..=0x1F).contains(mask),
        [SET_DPI, 0x02, slot, 0x02, lo, hi] => (*slot as usize) < STAGES && (CODE_MIN..=CODE_MAX).contains(&u16::from_le_bytes([*lo, *hi])),
        [SET_DPI, 0x05, 0x00, 0x01, a, b] => a == b && matches!(*a, 1 | 2),
        _ => f == SAVE_DPI,
    }
}

// ---------- replies ----------

/// The report without its report-ID byte (0 on this collection), as OpenMouse's codec indexes it.
fn body(r: &[u8]) -> Option<&[u8]> {
    r.strip_prefix(&[0])
}

/// Is `r` the reply to read `f` (its opcode echoed at byte 0)?
fn answers(f: &[u8], r: &[u8]) -> bool {
    f.len() == 1 && body(r).is_some_and(|b| b.len() >= 32 && b[0] == f[0])
}

/// What 0x53 holds: active slot, enabled-slot mask, the 5 DPI codes, the maximum code, lift-off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dpi {
    pub active: u8,
    pub mask: u8,
    pub codes: [u16; STAGES],
    pub max_code: u8,
    pub lod: Option<u8>,
}

/// Physical slots enabled in `mask`, ascending.
pub fn slots(mask: u8) -> Vec<usize> {
    (0..STAGES).filter(|i| mask >> i & 1 == 1).collect()
}

/// `decodeDpiSettings`: [0] 0x53, [4] active slot, [5] enabled mask, [8] max code, [12..22] 5 x u16 LE code,
/// [37] lift-off (1 / 2 mm). Taken only when the active slot is enabled and every enabled slot holds a valid DPI.
pub fn parse_dpi(r: &[u8]) -> Option<Dpi> {
    let b = body(r)?;
    if b.len() < 38 || b[0] != GET_DPI {
        return None;
    }
    let (active, mask) = (b[4], b[5]);
    let mut codes = [0u16; STAGES];
    for (i, c) in codes.iter_mut().enumerate() {
        *c = u16::from_le_bytes([b[12 + 2 * i], b[13 + 2 * i]]);
    }
    let ok = (1..=0x1F).contains(&mask)
        && (active as usize) < STAGES
        && mask >> active & 1 == 1
        && slots(mask).iter().all(|&s| (CODE_MIN..=CODE_MAX).contains(&codes[s]));
    ok.then_some(Dpi { active, mask, codes, max_code: b[8], lod: matches!(b[37], 1 | 2).then_some(b[37]) })
}

/// `decodeHardwareInfo`: [4..6] PID, [6..8] VID (LE), [8..12] BCD build, revision, minor, major, [20..] name.
pub fn parse_info(r: &[u8]) -> Option<(u16, u16, String, String)> {
    let b = body(r)?;
    if b.len() < 32 || b[0] != GET_HARDWARE_INFO {
        return None;
    }
    let bcd = |x: u8| (x >> 4) as u16 * 10 + (x & 0x0F) as u16;
    let fw = format!("{}.{}.{}.{}", bcd(b[11]), bcd(b[10]), bcd(b[9]), bcd(b[8]));
    let end = b[20..].iter().position(|&c| c == 0).map_or(b.len(), |n| 20 + n);
    let name = String::from_utf8_lossy(&b[20..end]).trim().to_string();
    Some((u16::from_le_bytes([b[6], b[7]]), u16::from_le_bytes([b[4], b[5]]), fw, name))
}

/// `decodeBattery`: [4] percent (0 / > 100 = no reading), [5] 1 = charging, 2 = full.
pub fn parse_battery(r: &[u8]) -> Option<Battery> {
    let b = body(r)?;
    if b.len() < 6 || b[0] != GET_BATTERY {
        return None;
    }
    Some(Battery { percent: (1..=100).contains(&b[4]).then_some(b[4]), charging: b[5] == 1, ..Battery::now() })
}

/// `decodeConnection`: [3] 1 = wireless, 2 = wired. Some(true) = wireless.
pub fn parse_connection(r: &[u8]) -> Option<bool> {
    let b = body(r)?;
    match (b.first(), b.get(3)) {
        (Some(&GET_CONNECTION), Some(1)) => Some(true),
        (Some(&GET_CONNECTION), Some(2)) => Some(false),
        _ => None,
    }
}

// ---------- settings <-> mouse ----------

/// Settings of what 0x53 holds: the enabled slots in order are the stages.
pub fn settings_of(d: &Dpi) -> Settings {
    let on = slots(d.mask);
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, &s) in on.iter().enumerate() {
        dpi[i] = d.codes[s] * DPI_STEP;
    }
    let mut extras = BTreeMap::new();
    if let Some(l) = d.lod {
        extras.insert("lod".to_string(), l as u16);
    }
    Settings {
        rate_idx: 0,
        dpi_count: on.len() as u8,
        active_stage: on.iter().position(|&s| s == d.active as usize).unwrap_or(0) as u8 + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras,
    }
}

/// The physical slots `new` uses: the same slots when the number of stages stays, else the first ones (OpenMouse
/// `hyperxUniversalEncodeDpiTable`: a new count is written as a contiguous mask).
pub fn layout(mask: u8, cur_count: u8, new_count: u8) -> Vec<usize> {
    if new_count == cur_count {
        slots(mask)
    } else {
        (0..new_count as usize).collect()
    }
}

/// `new` with a DPI for every stage it uses: a stage taken into use without one (0) gets what the mouse still holds
/// in that slot, else the DPI of the last stage in use.
pub fn fill_stages(cur: &Settings, new: &mut Settings, stored: impl Fn(usize) -> Option<u16>) {
    let last = cur.dpi[(cur.dpi_count as usize).clamp(1, cur.dpi.len()) - 1];
    for i in cur.dpi_count as usize..(new.dpi_count as usize).min(STAGES) {
        if new.dpi[i] == 0 {
            new.dpi[i] = stored(i).unwrap_or(last);
        }
    }
}

/// Frames that turn the mouse (`d`, shown as `cur`) into `new`; empty when nothing differs. The save frame follows
/// the writes (OpenMouse `setDpi` / `setLiftOffDistance`).
pub fn plan(d: &Dpi, cur: &Settings, new: &Settings) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let on = layout(d.mask, cur.dpi_count, new.dpi_count);
    let mask = on.iter().fold(0u8, |m, s| m | 1 << s);
    for (i, &s) in on.iter().enumerate() {
        if new.dpi[i] / DPI_STEP != d.codes[s] {
            out.push(set_dpi(s as u8, new.dpi[i]));
        }
    }
    let active = on[(new.active_stage as usize).clamp(1, on.len()) - 1] as u8;
    // the active slot stays enabled at every step: select it first when it is enabled now, else after the mask
    let early = active != d.active && d.mask >> active & 1 == 1;
    if early {
        out.push(select_stage(active));
    }
    if mask != d.mask {
        out.push(enable_stages(mask));
    }
    if active != d.active && !early {
        out.push(select_stage(active));
    }
    if let Some(&l) = new.extras.get("lod").filter(|v| cur.extras.get("lod") != Some(*v)) {
        if Some(l as u8) != d.lod {
            out.push(set_lod(l as u8));
        }
    }
    if !out.is_empty() {
        out.push(SAVE_DPI.to_vec());
    }
    out
}

/// The read-back holds what was asked for: stage count, active stage, the DPI of every used stage and a lift-off
/// that was changed.
pub fn read_back_ok(after: &Settings, want: &Settings, cur: &Settings) -> bool {
    let n = (want.dpi_count as usize).min(want.dpi.len());
    let lod = want.extras.get("lod");
    after.dpi_count == want.dpi_count
        && after.active_stage == want.active_stage
        && after.dpi[..n] == want.dpi[..n]
        && (lod == cur.extras.get("lod") || after.extras.get("lod") == lod)
}

// ---------- transport helpers (shared with hyperx_universal) ----------

/// One input-report read: fills the buffer, returns its length, 0 when nothing came within the milliseconds given.
pub type ReadFn<'a> = dyn FnMut(&mut [u8], i32) -> Result<usize, String> + 'a;

/// Reads input reports until one passes `ok` or `wait` runs out; others (a late reply, an ACK) are skipped.
pub fn wait_for(read: &mut ReadFn, ok: &dyn Fn(&[u8]) -> bool, wait: Duration) -> Result<Option<Vec<u8>>, String> {
    let mut buf = [0u8; 65];
    let end = Instant::now() + wait;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let n = read(&mut buf, left.as_millis() as i32)?;
        if n == 0 {
            break;
        }
        if ok(&buf[..n]) {
            return Ok(Some(buf[..n].to_vec()));
        }
    }
    Ok(None)
}

/// Throws away the input reports already waiting.
pub fn drain(read: &mut ReadFn) -> Result<(), String> {
    let mut buf = [0u8; 65];
    for _ in 0..256 {
        if read(&mut buf, 0)? == 0 {
            break;
        }
    }
    Ok(())
}

/// The plugged-in HID paths of `vid`/`pid` on (page, usage) whose report lengths are `len`, when the same device
/// also has a mouse collection (usage page 1, usage 2). Descriptors only; nothing is sent.
pub fn mouse_paths(vid: u16, pid: u16, page: u16, usage: u16, len: u16) -> Vec<String> {
    let all = hid::collections(vid, pid);
    if !all.iter().any(|(_, c)| c.page == 0x0001 && c.usage == 0x0002) {
        return Vec::new();
    }
    all.into_iter().filter(|(_, c)| c.page == page && c.usage == usage && c.in_len == len && c.out_len == len).map(|(p, _)| p).collect()
}

// ---------- driver ----------

pub struct HyperX {
    model: &'static Model,
    dev: Option<hid::Device>,
    /// The (VID, PID) in use, and whether its model is in the list.
    id: Option<(u16, u16)>,
    known: bool,
    /// The mouse is on its 2.4 GHz link (0x46), so its battery is read.
    wireless: bool,
    /// Highest DPI the mouse takes (its 0x53 maximum, within the protocol's 16000).
    max_dpi: u16,
    next_refresh: Instant,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl HyperX {
    pub fn new(model: &'static Model) -> Self {
        HyperX {
            model,
            dev: None,
            id: None,
            known: true,
            wireless: false,
            max_dpi: CAPS_HASTE.dpi_max,
            next_refresh: Instant::now(),
            #[cfg(test)]
            sim: None,
        }
    }

    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    /// Sends one whitelisted frame; for a read, waits for the reply that echoes it.
    fn xfer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if !allowed(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist HyperX"));
        }
        let read = f.len() == 1;
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.xfer(f).ok_or_else(|| "mouse tidak menjawab".into());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        drain(&mut |b, ms| dev.read_timeout(b, ms))?;
        dev.write_report(0, f)?;
        if !read {
            return Ok(Vec::new());
        }
        wait_for(&mut |b, ms| dev.read_timeout(b, ms), &|r| answers(f, r), REPLY_WAIT)?.ok_or_else(|| "mouse tidak menjawab".into())
    }

    fn settle(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    fn read_dpi(&mut self) -> Result<Dpi, String> {
        let r = self.xfer(&[GET_DPI])?;
        parse_dpi(&r).ok_or_else(|| "balasan DPI tidak dikenal".into())
    }

    /// The model's limit, or for a model not in the list the maximum it reports (never above 16000).
    fn limit(&self, d: &Dpi) -> u16 {
        let c = self.caps();
        if self.known || (d.max_code as u16) < CODE_MIN {
            c.dpi_max
        } else {
            (d.max_code as u16 * DPI_STEP).min(c.dpi_max)
        }
    }

    /// A read-only identify of a device that came in through `family`: hardware info naming this very device, and a
    /// DPI read that fits the protocol.
    fn identify(&mut self, vid: u16, pid: u16) -> Option<(String, String, Dpi)> {
        let (v, p, fw, name) = parse_info(&self.xfer(&[GET_HARDWARE_INFO]).ok()?)?;
        if (v, p) != (vid, pid) {
            return None;
        }
        let d = self.read_dpi().ok()?;
        Some((fw, name, d))
    }

    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if !self.opened() {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let set = settings_of(&self.read_dpi().ok()?);
        if cx.state().settings.as_ref() != Some(&set) {
            let s = set.clone();
            cx.update_event(|st| st.settings = Some(s), Event::Reread);
        }
        Some(set)
    }

    fn battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.opened() || !self.wireless {
            return None;
        }
        let b = parse_battery(&self.xfer(&[GET_BATTERY]).ok()?)?;
        // no level in this answer: the last known one stays
        Some(b.keep(cx.state().battery.as_ref()))
    }

    /// Reads until the mouse holds `want` (fire-and-forget writes may land late), at most CONFIRM_TRIES times.
    fn confirm(&mut self, want: &Settings, cur: &Settings) -> Result<(Dpi, Settings), String> {
        let mut last = Err("read-back gagal".to_string());
        for _ in 0..CONFIRM_TRIES {
            self.settle(SETTLE_MS);
            last = self.read_dpi().map(|d| (d, settings_of(&d)));
            if matches!(&last, Ok((_, a)) if read_back_ok(a, want, cur)) {
                break;
            }
        }
        last
    }

    fn mark_open(&mut self, cx: &Ctx, vid: u16, pid: u16, dongle: bool, name: &str) {
        self.id = Some((vid, pid));
        self.wireless = dongle;
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let max = self.max_dpi;
        // the original Haste is a wired mouse without a battery
        let battery_none = self.known && matches!((vid, pid), (VID_KINGSTON, 0x1727) | (VID_HP, 0x0F8F));
        let name = name.to_string();
        cx.update(|s| {
            s.battery_none = battery_none;
            s.connected = true;
            s.responding = false;
            s.cable = !dongle;
            s.mode = Some(if dongle { MODE_DONGLE } else { MODE_CABLE }.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: format!("HyperX {name}"),
                receiver: String::new(),
                mouse: format!("{vid:04X}:{pid:04X}"),
                model: format!("HyperX {name}"),
                max_dpi: max,
            });
        });
    }

    fn connect_family(&mut self, cx: &Ctx) -> Connect {
        for &(vid, page) in self.model.family {
            for pid in super::unlisted(vid, page) {
                for path in mouse_paths(vid, pid, page, USAGE, REPORT_LEN) {
                    let Ok(d) = hid::Device::open(&path) else { continue };
                    self.dev = Some(d);
                    match self.identify(vid, pid) {
                        Some((fw, name, dpi)) => {
                            self.known = false;
                            self.max_dpi = self.limit(&dpi);
                            let shown = if name.is_empty() { format!("{pid:04X}") } else { name.trim_start_matches("HyperX ").to_string() };
                            self.mark_open(cx, vid, pid, false, &shown);
                            cx.update(|s| {
                                if let Some(f) = s.firmware.as_mut() {
                                    f.mouse = fw;
                                }
                            });
                            return Connect::Ok;
                        }
                        // not this protocol: let go without having written anything
                        None => self.dev = None,
                    }
                }
            }
        }
        Connect::Absent
    }
}

impl Driver for HyperX {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn family(&self) -> &'static [(u16, u16)] {
        self.model.family
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        self.known = self.model.family.is_empty();
        self.max_dpi = self.model.caps.dpi_max;
        if !self.known {
            return self.connect_family(cx);
        }
        let present = hid::present_ids();
        let mut last_err = None;
        // the mouse on its cable first
        let mut order: Vec<Id> = self.model.ids.iter().copied().filter(|i| present.contains(&(i.0, i.1))).collect();
        order.sort_by_key(|i| i.2);
        for (vid, pid, dongle, name) in order {
            let Some(path) = hid::find_collection(vid, pid, None, PAGE, Some(USAGE)) else { continue };
            if hid::collection(&path).is_none_or(|c| c.out_len != REPORT_LEN) {
                continue;
            }
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.mark_open(cx, vid, pid, dongle, name);
                    return Connect::Ok;
                }
                Err(e) => last_err = Some(e),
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
        self.id.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.id = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.id.is_some_and(|id| !hid::present_ids().contains(&id))
    }

    fn read_all(&mut self, cx: &Ctx) {
        if let Ok(r) = self.xfer(&[GET_CONNECTION]) {
            if let Some(w) = parse_connection(&r) {
                self.wireless = w;
                cx.update(|s| {
                    s.cable = !w;
                    s.mode = Some(if w { MODE_DONGLE } else { MODE_CABLE }.into());
                });
            }
        }
        let info = self.xfer(&[GET_HARDWARE_INFO]).ok().and_then(|r| parse_info(&r));
        let bat = self.battery(cx);
        let set = self.read_dpi();
        if let Ok(d) = &set {
            self.max_dpi = self.limit(d);
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let max = self.max_dpi;
        cx.update(|s| {
            if let (Some(f), Some((_, _, fw, _))) = (s.firmware.as_mut(), &info) {
                f.mouse = fw.clone();
            }
            if let Some(f) = s.firmware.as_mut() {
                f.max_dpi = max;
            }
            if bat.is_some() {
                s.battery = bat;
            }
            match set {
                Ok(d) => {
                    s.settings = Some(settings_of(&d));
                    s.responding = true;
                    s.error = None;
                }
                Err(e) => {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            }
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.wireless {
            // no battery to read: its tick still re-reads the settings (the DPI button is not heard)
            self.refresh_model(cx);
            return None;
        }
        self.battery(cx)
    }

    fn refresh_model(&mut self, cx: &Ctx) {
        if Instant::now() >= self.next_refresh {
            self.reread(cx);
        }
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() {
            return Ok(None);
        }
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// The mouse sends nothing on its own on this collection that we use; draining it notices an unplugged mouse.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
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

    /// Read the mouse, write only what differs from that read, save (`DE 03`) and read back; on a mismatch the old
    /// values go back.
    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        let d = self.read_dpi().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings_of(&d);
        let max = self.limit(&d);
        fill_stages(&cur, &mut new, |i| (CODE_MIN..=max / DPI_STEP).contains(&d.codes[i]).then(|| d.codes[i] * DPI_STEP));
        check_settings(self.caps(), max, &new, &cur)?;
        let frames = plan(&d, &cur, &new);
        if frames.is_empty() {
            return Ok(());
        }
        for f in &frames {
            self.xfer(f).map_err(|e| format!("tulis setting gagal: {e}"))?;
        }
        let res = self.confirm(&new, &cur);
        let ok = matches!(&res, Ok((_, a)) if read_back_ok(a, &new, &cur));
        let mut shown = res.as_ref().ok().map(|(_, a)| a.clone());
        if !ok {
            // put back what the mouse held before
            if let Ok((after, a)) = &res {
                for f in plan(after, a, &cur) {
                    let _ = self.xfer(&f);
                }
            }
            shown = self.confirm(&cur, &cur).ok().map(|(_, a)| a);
        }
        cx.update(|s| {
            if shown.is_some() {
                s.settings = shown;
            }
            s.responding = true;
            s.error = None;
        });
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        match (ok, res) {
            (true, _) => Ok(()),
            (false, Ok(_)) => Err("read-back tidak cocok dengan yang ditulis; setting lama dipasang lagi".into()),
            (false, Err(e)) => Err(format!("read-back gagal: {e}")),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    pub fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// A 64-byte reply as the mouse sends it, with report ID 0 in front (what ReadFile returns).
    fn reply(op: u8, at: &[(usize, u8)]) -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[0] = op;
        for &(i, v) in at {
            b[i] = v;
        }
        [vec![0], b].concat()
    }

    /// A legacy HyperX mouse: applies every D3 write at once (OpenMouse: "writes apply immediately"), answers reads.
    pub struct Sim {
        pub active: u8,
        pub mask: u8,
        pub codes: [u16; STAGES],
        pub lod: u8,
        pub sent: Vec<Vec<u8>>,
        /// `D3` sub-commands the mouse takes but does not apply (a mouse that keeps its value).
        pub ignore: Vec<u8>,
        pub wireless: bool,
        pub vid: u16,
        pub pid: u16,
        /// Hardware info answers (false: a device of another protocol on the same page).
        pub speaks: bool,
    }

    impl Sim {
        pub fn new() -> Sim {
            Sim {
                active: 1,
                mask: 0b00111,
                codes: [8, 16, 32, 64, 160],
                lod: 2,
                sent: Vec::new(),
                ignore: Vec::new(),
                wireless: false,
                vid: VID_KINGSTON,
                pid: 0x1727,
                speaks: true,
            }
        }

        pub fn xfer(&mut self, f: &[u8]) -> Option<Vec<u8>> {
            self.sent.push(f.to_vec());
            match f {
                [GET_DPI] => {
                    let mut at = vec![(4, self.active), (5, self.mask), (8, 0xA0), (37, self.lod)];
                    for (i, c) in self.codes.iter().enumerate() {
                        at.push((12 + 2 * i, c.to_le_bytes()[0]));
                        at.push((13 + 2 * i, c.to_le_bytes()[1]));
                    }
                    Some(reply(GET_DPI, &at))
                }
                [GET_HARDWARE_INFO] if self.speaks => {
                    let (p, v) = (self.pid.to_le_bytes(), self.vid.to_le_bytes());
                    let mut at = vec![(3, 0x3C), (4, p[0]), (5, p[1]), (6, v[0]), (7, v[1]), (8, 0x01), (11, 0x01)];
                    at.extend(b"Pulsefire Haste".iter().enumerate().map(|(i, c)| (20 + i, *c)));
                    Some(reply(GET_HARDWARE_INFO, &at))
                }
                [GET_HARDWARE_INFO] => None,
                [GET_BATTERY] => Some(reply(GET_BATTERY, &[(4, 85), (5, 0)])),
                [GET_CONNECTION] => Some(reply(GET_CONNECTION, &[(3, if self.wireless { 1 } else { 2 })])),
                [SET_DPI, sub, ..] if self.ignore.contains(sub) => Some(Vec::new()),
                [SET_DPI, 0x00, 0, 1, s] => {
                    self.active = *s;
                    Some(Vec::new())
                }
                [SET_DPI, 0x01, 0, 1, m] => {
                    self.mask = *m;
                    Some(Vec::new())
                }
                [SET_DPI, 0x02, s, 2, lo, hi] => {
                    self.codes[*s as usize] = u16::from_le_bytes([*lo, *hi]);
                    Some(Vec::new())
                }
                [SET_DPI, 0x05, 0, 1, mm, _] => {
                    self.lod = *mm;
                    Some(Vec::new())
                }
                _ => Some(Vec::new()),
            }
        }
    }

    pub fn cx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) }
    }

    fn sim_mouse(sim: Sim) -> (HyperX, Ctx) {
        let mut d = HyperX::new(&HASTE);
        d.sim = Some(sim);
        d.id = Some((VID_KINGSTON, 0x1727));
        let cx = cx();
        d.read_all(&cx);
        d.sim.as_mut().unwrap().sent.clear();
        (d, cx)
    }

    fn sent(d: &mut HyperX) -> Vec<String> {
        std::mem::take(&mut d.sim.as_mut().unwrap().sent).iter().map(|f| hex(f)).collect()
    }

    /// The frames of OpenMouse's codec tests (`hid.test.ts`), byte for byte (the rest of the 64 bytes is zero).
    #[test]
    fn frames_match_openmouse() {
        assert_eq!(hex(&set_dpi(0, 1600)), "D3 02 00 02 10 00");
        assert_eq!(hex(&select_stage(3)), "D3 00 00 01 03");
        assert_eq!(hex(&enable_stages(0b00111)), "D3 01 00 01 07");
        assert_eq!(hex(&set_lod(2)), "D3 05 00 01 02 02");
        assert_eq!(hex(&set_lod(1)), "D3 05 00 01 01 01");
        assert_eq!(hex(&SAVE_DPI), "DE 03");
        assert_eq!(hex(&set_dpi(4, 16000)), "D3 02 04 02 A0 00");
    }

    #[test]
    fn parsers_match_openmouse() {
        // decodeDpiSettings: active 2, slots 0..2, 800 / 1600 / 3200, max 16000, lift-off 2 mm
        let r = reply(GET_DPI, &[(4, 2), (5, 0b00111), (8, 0xA0), (12, 8), (14, 16), (16, 32), (37, 2)]);
        let d = parse_dpi(&r).unwrap();
        assert_eq!((d.active, d.mask, d.codes, d.max_code, d.lod), (2, 7, [8, 16, 32, 0, 0], 0xA0, Some(2)));
        let s = settings_of(&d);
        assert_eq!((s.dpi_count, s.active_stage, &s.dpi[..3], s.extras["lod"]), (3, 3, &[800, 1600, 3200][..], 2));
        // the active slot must be enabled, every enabled slot a valid DPI
        assert!(parse_dpi(&reply(GET_DPI, &[(4, 3), (5, 0b00111), (12, 8), (14, 16), (16, 32)])).is_none());
        assert!(parse_dpi(&reply(GET_DPI, &[(4, 0), (5, 0b00011), (12, 8), (14, 161)])).is_none());
        assert!(parse_dpi(&reply(0x52, &[(4, 0), (5, 1), (12, 8)])).is_none());
        // decodeHardwareInfo: PID 048E, VID 03F0, BCD 09 00 01 04 -> 4.1.0.9
        let mut at = vec![(3, 0x3C), (4, 0x8E), (5, 0x04), (6, 0xF0), (7, 0x03), (8, 0x09), (9, 0), (10, 0x01), (11, 0x04)];
        at.extend(b"HyperX Pulsefire Haste".iter().enumerate().map(|(i, c)| (20 + i, *c)));
        assert_eq!(parse_info(&reply(GET_HARDWARE_INFO, &at)), Some((0x03F0, 0x048E, "4.1.0.9".into(), "HyperX Pulsefire Haste".into())));
        assert!(parse_info(&reply(0xFF, &[])).is_none());
        // decodeBattery: 85 % charging, 100 % full, 42 % discharging, 0 = no reading
        assert_eq!(parse_battery(&reply(GET_BATTERY, &[(4, 85), (5, 1)])), Some(Battery { percent: Some(85), charging: true, ..Battery::now() }));
        assert_eq!(parse_battery(&reply(GET_BATTERY, &[(4, 42), (5, 0)])), Some(Battery { percent: Some(42), charging: false, ..Battery::now() }));
        assert_eq!(parse_battery(&reply(GET_BATTERY, &[(4, 0), (5, 0)])), Some(Battery { percent: None, charging: false, ..Battery::now() }));
        // decodeConnection
        assert_eq!(parse_connection(&reply(GET_CONNECTION, &[(3, 1)])), Some(true));
        assert_eq!(parse_connection(&reply(GET_CONNECTION, &[(3, 2)])), Some(false));
        assert_eq!(parse_connection(&reply(GET_CONNECTION, &[(3, 0)])), None);
    }

    #[test]
    fn whitelist() {
        // never polling (no read-back), LED, buttons, save-all, or anything else
        for f in [
            vec![0xD0, 0, 0, 1, 3],
            vec![0xD2, 0],
            vec![0xD4, 0],
            vec![SAVE, 0xFF],
            vec![0x52],
            vec![0x54],
            vec![0x00],
            vec![0xFF],
            set_dpi(5, 800),
            set_dpi(0, 100),
            set_dpi(0, 16100),
            enable_stages(0),
            enable_stages(0x20),
            select_stage(5),
            vec![SET_DPI, 0x05, 0, 1, 1, 2],
            set_lod(3),
            vec![SET_DPI, 0x03, 0, 1, 1],
        ] {
            assert!(!allowed(&f), "{}", hex(&f));
        }
        for f in [set_dpi(0, 200), set_dpi(4, 16000), select_stage(4), enable_stages(0x1F), set_lod(1), SAVE_DPI.to_vec(), vec![GET_DPI]] {
            assert!(allowed(&f), "{}", hex(&f));
        }
        let mut d = HyperX::new(&HASTE);
        d.sim = Some(Sim::new());
        assert!(d.xfer(&[0xD0, 0, 0, 1, 3]).is_err());
        assert!(d.sim.as_ref().unwrap().sent.is_empty(), "refused before it is sent");
    }

    #[test]
    fn plan_writes_only_what_differs() {
        let (mut d, cx) = sim_mouse(Sim::new());
        let cur = cx.state().settings.unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, &cur.dpi[..3]), (3, 2, &[800, 1600, 3200][..]));
        // nothing asked: nothing sent but the read
        assert_eq!(d.apply_settings(&cx, cur.clone()), Ok(()));
        assert_eq!(sent(&mut d), ["53"]);
        // stage 2 -> 2000, stage 3 active, lift-off 1 mm
        let mut n = cur.clone();
        n.dpi[1] = 2000;
        n.active_stage = 3;
        n.extras.insert("lod".into(), 1);
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        assert_eq!(sent(&mut d), ["53", "D3 02 01 02 14 00", "D3 00 00 01 02", "D3 05 00 01 01 01", "DE 03", "53"]);
        assert_eq!(cx.state().settings.unwrap(), n);
        // 2 stages: the mask shrinks after the active slot moved inside it
        let mut n2 = n.clone();
        n2.dpi_count = 2;
        n2.active_stage = 1;
        n2.dpi[2] = 0;
        assert_eq!(d.apply_settings(&cx, n2.clone()), Ok(()));
        assert_eq!(sent(&mut d), ["53", "D3 00 00 01 00", "D3 01 00 01 03", "DE 03", "53"]);
        // back to 4 stages: slot 3 gets what it still holds (6400)
        let mut n3 = n2.clone();
        n3.dpi_count = 4;
        assert_eq!(d.apply_settings(&cx, n3), Ok(()));
        assert_eq!(sent(&mut d), ["53", "D3 01 00 01 0F", "DE 03", "53"]);
        assert_eq!(&cx.state().settings.unwrap().dpi[..4], &[800, 2000, 3200, 6400]);
        // outside the caps: nothing written
        let mut bad = cx.state().settings.unwrap();
        bad.dpi[0] = 150;
        assert!(d.apply_settings(&cx, bad).is_err());
        assert_eq!(sent(&mut d), ["53"]);
    }

    /// A sparse mask (slots 0 and 2) keeps its layout while the stage count stays.
    #[test]
    fn sparse_slots_keep_their_layout() {
        let mut s = Sim::new();
        s.mask = 0b00101;
        s.active = 2;
        let (mut d, cx) = sim_mouse(s);
        let cur = cx.state().settings.unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, &cur.dpi[..2]), (2, 2, &[800, 3200][..]));
        let mut n = cur.clone();
        n.dpi[1] = 2000;
        n.active_stage = 1;
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(sent(&mut d), ["53", "D3 02 02 02 14 00", "D3 00 00 01 00", "DE 03", "53"]);
    }

    /// The mouse takes the DPI but keeps its lift-off: the read-back differs, the old DPI goes back, Err.
    #[test]
    fn mismatch_rolls_back() {
        let mut s = Sim::new();
        s.ignore = vec![0x05];
        let (mut d, cx) = sim_mouse(s);
        let cur = cx.state().settings.unwrap();
        let mut n = cur.clone();
        n.dpi[0] = 1200;
        n.extras.insert("lod".into(), 1);
        let e = d.apply_settings(&cx, n).unwrap_err();
        assert!(e.contains("read-back"), "{e}");
        let log = sent(&mut d);
        assert_eq!(&log[..4], ["53", "D3 02 00 02 0C 00", "D3 05 00 01 01 01", "DE 03"]);
        assert!(log.contains(&"D3 02 00 02 08 00".to_string()), "old DPI written back: {log:?}");
        assert_eq!(d.sim.as_ref().unwrap().codes[0], 8);
        assert_eq!(cx.state().settings.unwrap(), cur);
    }

    #[test]
    fn battery_only_on_the_wireless_link() {
        let (mut d, cx) = sim_mouse(Sim::new());
        assert!(d.read_battery(&cx).is_none());
        assert!(!sent(&mut d).contains(&"51".to_string()));
        let mut s = Sim::new();
        s.wireless = true;
        let (mut d, cx) = sim_mouse(s);
        assert_eq!(d.read_battery(&cx), Some(Battery { percent: Some(85), charging: false, ..Battery::now() }));
        assert_eq!(cx.state().mode.as_deref(), Some(MODE_DONGLE));
    }

    /// Family identify: only hardware info that names this very device and a DPI read that fits; nothing written.
    #[test]
    fn family_identify() {
        let mut d = HyperX::new(&FAMILY);
        d.sim = Some(Sim::new());
        assert!(d.identify(VID_KINGSTON, 0x1727).is_some());
        assert!(d.identify(VID_KINGSTON, 0x1728).is_none(), "info names another device");
        d.sim = Some(Sim { speaks: false, ..Sim::new() });
        assert!(d.identify(VID_KINGSTON, 0x1727).is_none());
        let log = sent(&mut d);
        assert!(log.iter().all(|f| f.len() == 2), "reads only: {log:?}");
        // unknown model: basic caps, max DPI from the mouse
        assert!(!CAPS_FAMILY.verified && CAPS_FAMILY.usb_ids.is_empty() && !CAPS_FAMILY.buttons && CAPS_FAMILY.onboard.lighting.is_none());
        assert_eq!(FAMILY.family, &[(VID_KINGSTON, PAGE)]);
        assert!(HASTE.family.is_empty());
        let mut dp = parse_dpi(&reply(GET_DPI, &[(4, 0), (5, 1), (8, 0x40), (12, 8)])).unwrap();
        d.known = false;
        assert_eq!(d.limit(&dp), 6400);
        dp.max_code = 0xFF;
        assert_eq!(d.limit(&dp), 16000);
    }
}
