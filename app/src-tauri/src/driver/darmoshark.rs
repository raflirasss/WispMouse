// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/darmoshark/index.ts, src/drivers/darmoshark/hid.ts
//! Darmoshark `dms_v2` mice (nRF54L, VID 0x1915: M5 V2, M9, M6, M4, M3 ..., and their 8K receivers), configured by
//! the Darmoshark Launcher web app. Protocol from OpenMouse's port of it (docs/darmoshark-protocol.md); only the M5 V2
//! (cable and 8KPL receiver) was tested on hardware by OpenMouse, nothing here was tested on a real Darmoshark, so
//! `verified: false`.
//!
//! - transport: vendor collection usage page 0xFF0A / usage 1, unnumbered 64-byte reports. Byte 0 = command family
//!   (bit 6 routes it through a receiver to the paired mouse; the reply echoes it), byte 2 = 0x80 | length, byte 3 =
//!   subcommand, byte 63 = checksum `(0xA1 - sum(bytes 0..62)) & 0xFF`.
//! - identify (read-only): the status request `01 00 81 01`. The answer carries the paired vendor id at bytes 6..7; it
//!   must be 0x1915, else the device is left alone. A sleeping mouse behind a receiver answers `01 00 87 03 00`.
//! - settings: sensor block (family 4, sub 1: toggles, LOD, angle, active stage, stage mask, five X/Y DPI pairs, colours)
//!   and system block (sub 3: sleep, polling code, debounce); every write starts from the block as read and keeps the
//!   bytes it does not edit, then reads the block back and writes the old block again when it differs.
//!
//! Sent: version, status, read sensor / system, write sensor / system, and the flash save (04 .. 0A) only from
//! `save_to_mouse`. OpenMouse saves after every write; here that is the user's own button, so writes without it may be
//! gone after the mouse is switched off (`settings_volatile`). Never: profile switch, button writes, the sleep
//! timeouts, the Esports / Overclocked power mode (kept as read), 8000 Hz (a mouse at 8000 Hz keeps it).
//! VID 0x1915 is shared with RAWM (`rawm.rs`, page 0xFF00): this driver claims only (0x1915, 0xFF0A).

use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x1915;
const PAGE: u16 = 0xFF0A;
const USAGE: u16 = 0x01;
const ROUTE: u8 = 0x40;
const SEED: u8 = 0xA1;
const KEEP: u8 = 0;
const WAIT: Duration = Duration::from_millis(1000);
const RESENDS: usize = 3;
const MAX_STAGES: usize = 5;
const DEBOUNCE_MAX: u8 = 20;

/// All the rates the mouse can have, by wire index; the last (8000 Hz) is never offered.
const WIRE_RATES: [u16; 6] = [125, 500, 1000, 2000, 4000, 8000];
const RATES: [u16; 5] = [125, 500, 1000, 2000, 4000];

/// (product id, model, DPI limit)
const MICE: &[(u16, &str, u16)] = &[
    (0x0802, "Darmoshark M5 Air V2", 30000),
    (0x0803, "Darmoshark M9", 30000),
    (0x0806, "Darmoshark M2 SE", 30000),
    (0x0807, "Darmoshark M3 Ultra", 30000),
    (0x0808, "Darmoshark M5 V2", 30000),
    (0x0809, "Darmoshark M3 Micro V2", 30000),
    (0x080A, "Darmoshark M6", 30000),
    (0x0811, "Darmoshark M4", 30000),
    (0x0812, "Darmoshark M6 Ultra", 40000),
    (0x0814, "Darmoshark AIR28", 40000),
    (0x0815, "Darmoshark M5 V2S", 40000),
    (0x0816, "Darmoshark M9 Pro", 40000),
    (0x0817, "Darmoshark M5 Air V2S", 40000),
    (0x0818, "Darmoshark M3 Micro V2S", 40000),
    (0x0819, "Darmoshark M2 Ultra", 40000),
];
const RECEIVERS: &[(u16, &str)] = &[(0x0801, "Darmoshark 8KPL Receiver"), (0x0805, "Darmoshark 8K NRF Receiver")];

const USB_IDS: [(u16, u16); 17] = [
    (VID, 0x0801), (VID, 0x0805), (VID, 0x0802), (VID, 0x0803), (VID, 0x0806), (VID, 0x0807), (VID, 0x0808), (VID, 0x0809),
    (VID, 0x080A), (VID, 0x0811), (VID, 0x0812), (VID, 0x0814), (VID, 0x0815), (VID, 0x0816), (VID, 0x0817), (VID, 0x0818),
    (VID, 0x0819),
];
const FAMILY: [(u16, u16); 1] = [(VID, PAGE)];

const LOD: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "angle_tune", label: "Angle tuning", options: &[] },
];
static EXTRAS_BASIC: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const fn caps(name: &'static str, models: &'static [&'static str], extras: &'static [Extra], known: bool) -> Caps {
    Caps {
        id: "darmoshark",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: if known { 40000 } else { 30000 },
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: DEBOUNCE_MAX,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: MAX_STAGES as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        // a model in no list has an unknown sensor: its DPI is shown, never written
        onboard: Onboard { stages_editable: known, settings_volatile: true, save_permanent: true, dpi_readonly: !known, ..super::NO_ONBOARD },
        official_app: Some("Darmoshark Launcher"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps(
    "Darmoshark",
    &[
        "Darmoshark M5 V2", "Darmoshark M5 Air V2", "Darmoshark M9", "Darmoshark M2 SE", "Darmoshark M3 Ultra", "Darmoshark M3 Micro V2",
        "Darmoshark M6", "Darmoshark M4", "Darmoshark M6 Ultra", "Darmoshark AIR28", "Darmoshark M5 V2S", "Darmoshark M9 Pro",
        "Darmoshark M5 Air V2S", "Darmoshark M3 Micro V2S", "Darmoshark M2 Ultra",
    ],
    &EXTRAS,
    true,
);
/// A `dms_v2` mouse whose id is in no list: DPI, polling, LOD and debounce within the safe limits only.
pub static CAPS_BASIC: Caps = caps("Darmoshark (model belum dikenal)", &[], &EXTRAS_BASIC, false);

fn mouse_def(pid: u16) -> Option<(&'static str, u16)> {
    MICE.iter().find(|m| m.0 == pid).map(|m| (m.1, m.2))
}

// ---------- codec ----------

pub type Packet = [u8; 64];

/// (family byte 0, byte 2, byte 3) of each command (`DARMOSHARK_COMMAND`).
pub const VERSION: [u8; 3] = [0x00, 0x81, 0x00];
pub const STATUS: [u8; 3] = [0x01, 0x81, 0x01];
pub const READ_SENSOR: [u8; 3] = [0x04, 0x81, 0x01];
pub const WRITE_SENSOR: [u8; 3] = [0x04, 0xBC, 0x02];
pub const READ_SYSTEM: [u8; 3] = [0x04, 0x83, 0x03];
pub const WRITE_SYSTEM: [u8; 3] = [0x04, 0x90, 0x04];
pub const SAVE: [u8; 3] = [0x0A, 0x81, 0x01];

pub fn checksum(p: &Packet) -> u8 {
    SEED.wrapping_sub(p[..63].iter().fold(0u8, |a, &b| a.wrapping_add(b)))
}

pub fn finish(mut p: Packet, route: bool) -> Packet {
    if route {
        p[0] |= ROUTE;
    }
    p[63] = checksum(&p);
    p
}

pub fn command(h: [u8; 3], payload: &[u8], route: bool) -> Packet {
    let mut p = [0u8; 64];
    p[0] = h[0];
    p[2] = h[1];
    p[3] = h[2];
    p[4..4 + payload.len()].copy_from_slice(payload);
    finish(p, route)
}

fn u16le(b: &[u8], o: usize) -> u16 {
    b[o] as u16 | (b[o + 1] as u16) << 8
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub online: bool,
    pub max_rates: usize,
    pub paired_vid: u16,
    pub paired_pid: u16,
    /// 0 discharging, 1 charging, 2 full
    pub charge: u8,
    pub battery: u8,
}

pub fn decode_status(b: &Packet) -> Option<Status> {
    let hibernate = b[0] == 0x01 && b[2] == 0x87 && b[3] == 0x03;
    let status = b[0] & !ROUTE == 0x01 && b[3] == 0x01;
    if !status && !hibernate {
        return None;
    }
    let raw = b[5] as usize;
    let charge = if b[10] == 3 { 0 } else { b[10] };
    Some(Status {
        online: !hibernate && b[4] != 0,
        max_rates: if raw == 0 { 6 } else { raw.clamp(1, 6) },
        paired_vid: u16le(b, 6),
        paired_pid: u16le(b, 8),
        charge,
        battery: b[11].min(100),
    })
}

pub fn decode_version(b: &Packet) -> Option<String> {
    if b[0] & !ROUTE != 0 || b[3] != 0 {
        return None;
    }
    Some(format!("v{}.{}.{}", b[9], (b[8] >> 4) & 15, b[8] & 15))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sensor {
    pub angle_snap: bool,
    pub ripple: bool,
    pub motion_sync: bool,
    /// bytes 7 / 8 (Esports / Overclocked power mode), kept byte for byte as read
    pub speed_mode: [u8; 2],
    pub reserved: [u8; 2],
    pub lod: u8,
    pub angle: i8,
    pub active: u8,
    pub count: u8,
    pub stages: [(u16, u16); MAX_STAGES],
    pub colors: [u8; 15],
}

pub fn decode_sensor(b: &Packet) -> Option<Sensor> {
    if b[0] & !ROUTE != 0x04 || b[3] != 0x01 {
        return None;
    }
    let count = match b[14].count_ones() as u8 {
        0 => MAX_STAGES as u8,
        n => n.min(MAX_STAGES as u8),
    };
    let mut stages = [(0u16, 0u16); MAX_STAGES];
    for (i, s) in stages.iter_mut().enumerate() {
        *s = (u16le(b, 15 + i * 4), u16le(b, 17 + i * 4));
    }
    let mut colors = [0u8; 15];
    colors.copy_from_slice(&b[43..58]);
    Some(Sensor {
        angle_snap: b[4] != 0,
        ripple: b[5] != 0,
        motion_sync: b[6] != 0,
        speed_mode: [b[7], b[8]],
        reserved: [b[9], b[10]],
        lod: b[11],
        angle: if b[12] <= 30 { b[12] as i8 } else { (b[12] as i16 - 256) as i8 },
        active: b[13].min(count - 1),
        count,
        stages,
        colors,
    })
}

pub fn encode_sensor(s: &Sensor, route: bool) -> Result<Packet, String> {
    if !(1..=MAX_STAGES as u8).contains(&s.count) || s.active >= s.count {
        return Err("stage DPI tidak valid".into());
    }
    if !(-30..=30).contains(&s.angle) || s.lod > 2 {
        return Err("nilai sensor tidak valid".into());
    }
    let mut p = [0u8; 64];
    p[0] = WRITE_SENSOR[0];
    p[2] = WRITE_SENSOR[1];
    p[3] = WRITE_SENSOR[2];
    p[4] = s.angle_snap as u8;
    p[5] = s.ripple as u8;
    p[6] = s.motion_sync as u8;
    // the Esports / Overclocked bytes are written back exactly as read
    p[7] = s.speed_mode[0];
    p[8] = s.speed_mode[1];
    p[9] = s.reserved[0];
    p[10] = s.reserved[1];
    p[11] = s.lod;
    p[12] = s.angle as u8;
    p[13] = s.active;
    p[14] = ((1u16 << s.count) - 1) as u8;
    for (i, (x, y)) in s.stages.iter().enumerate() {
        p[15 + i * 4..17 + i * 4].copy_from_slice(&x.to_le_bytes());
        p[17 + i * 4..19 + i * 4].copy_from_slice(&y.to_le_bytes());
    }
    p[43..58].copy_from_slice(&s.colors);
    Ok(finish(p, route))
}

#[derive(Clone, Debug, PartialEq)]
pub struct System {
    pub sleep: u16,
    pub ble_sleep: u16,
    /// index into `WIRE_RATES`
    pub rate: usize,
    pub debounce: u8,
    pub reserved: [u8; 10],
}

pub fn decode_system(b: &Packet) -> Option<System> {
    if b[0] & !ROUTE != 0x04 || b[3] != 0x03 {
        return None;
    }
    let rate = if b[8] > 1 { b[8] as usize - 1 } else { 0 };
    if rate >= WIRE_RATES.len() {
        return None;
    }
    let mut reserved = [0u8; 10];
    reserved.copy_from_slice(&b[10..20]);
    Some(System { sleep: u16le(b, 4), ble_sleep: u16le(b, 6), rate, debounce: b[9], reserved })
}

pub fn encode_system(s: &System, route: bool) -> Result<Packet, String> {
    if s.rate >= WIRE_RATES.len() || s.debounce > 30 {
        return Err("nilai sistem tidak valid".into());
    }
    let mut p = [0u8; 64];
    p[0] = WRITE_SYSTEM[0];
    p[2] = WRITE_SYSTEM[1];
    p[3] = WRITE_SYSTEM[2];
    p[4..6].copy_from_slice(&s.sleep.to_le_bytes());
    p[6..8].copy_from_slice(&s.ble_sleep.to_le_bytes());
    p[8] = if s.rate > 0 { s.rate as u8 + 1 } else { 0 };
    p[9] = s.debounce;
    p[10..20].copy_from_slice(&s.reserved);
    Ok(finish(p, route))
}

/// What may be sent: a valid checksum, and one of the commands this driver uses. The sensor and system writes are
/// checked field by field (no 8000 Hz unless the mouse already runs it, debounce <= 20, DPI multiples of 50 within the model's limit); the save only
/// when `saving`. Profile switches and button writes are not on the list.
pub fn allowed(p: &Packet, max_dpi: u16, saving: bool, keep_8k: bool) -> bool {
    if p[63] != checksum(p) || p[1] != 0 {
        return false;
    }
    let h = [p[0] & !ROUTE, p[2], p[3]];
    match h {
        VERSION | STATUS | READ_SENSOR | READ_SYSTEM => p[4..63].iter().all(|&b| b == 0),
        SAVE => saving && p[4..63].iter().all(|&b| b == 0),
        WRITE_SENSOR => {
            let count = p[14].count_ones() as u8;
            let mask_ok = p[14] != 0 && p[14] & p[14].wrapping_add(1) == 0 && count <= MAX_STAGES as u8;
            let dpi_ok = (0..MAX_STAGES).all(|i| {
                let (x, y) = (u16le(p, 15 + i * 4), u16le(p, 17 + i * 4));
                let one = |v: u16| v == 0 || (v >= 50 && v % 50 == 0 && v <= max_dpi);
                one(x) && one(y)
            });
            let angle = p[12] as i8;
            p[4] <= 1 && p[5] <= 1 && p[6] <= 1 && p[11] <= 2 && (-30..=30).contains(&angle) && mask_ok && p[13] < count && dpi_ok
        }
        WRITE_SYSTEM => (p[8] <= 5 || (p[8] == 6 && keep_8k)) && p[9] <= DEBOUNCE_MAX && p[8] != 1 && p[20..63].iter().all(|&b| b == 0),
        _ => false,
    }
}

fn rate_idx(r: usize) -> u8 {
    RATES.iter().position(|&x| x == WIRE_RATES[r]).map_or(KEEP, |i| i as u8 + 1)
}

pub fn parse_settings(s: &Sensor, y: &System, basic: bool) -> Settings {
    let mut dpi = [0u16; STAGES];
    for i in 0..s.count as usize {
        dpi[i] = s.stages[i].0;
    }
    let mut extras = std::collections::BTreeMap::new();
    extras.insert("lod".to_string(), s.lod as u16);
    if !basic {
        extras.insert("motion_sync".to_string(), s.motion_sync as u16);
        extras.insert("angle_snap".to_string(), s.angle_snap as u16);
        extras.insert("ripple".to_string(), s.ripple as u16);
        extras.insert("angle_tune".to_string(), s.angle as i16 as u16);
    }
    Settings { rate_idx: rate_idx(y.rate), dpi_count: s.count, active_stage: s.active + 1, dpi, scroll_reversed: false, debounce_ms: y.debounce, extras }
}

/// The blocks for `new`, each None when nothing in it changes.
pub fn patch(cur: &Sensor, sys: &System, new: &Settings, basic: bool) -> Result<(Option<Sensor>, Option<System>), String> {
    let mut s = cur.clone();
    let mut y = sys.clone();
    if !basic && new.dpi_count != cur.count {
        s.count = new.dpi_count;
    }
    s.active = new.active_stage.saturating_sub(1);
    for i in 0..s.count as usize {
        if !basic && (new.dpi[i] != cur.stages[i].0 || i >= cur.count as usize) {
            s.stages[i] = (new.dpi[i], new.dpi[i]);
        }
    }
    for (k, v) in &new.extras {
        match (k.as_str(), basic) {
            ("lod", _) => s.lod = *v as u8,
            ("motion_sync", false) => s.motion_sync = *v != 0,
            ("angle_snap", false) => s.angle_snap = *v != 0,
            ("ripple", false) => s.ripple = *v != 0,
            ("angle_tune", false) => s.angle = *v as i16 as i8,
            _ => return Err(format!("setting {k} tidak dikenal")),
        }
    }
    if new.rate_idx != KEEP && new.rate_idx != rate_idx(y.rate) {
        let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        y.rate = WIRE_RATES.iter().position(|&r| r == hz).ok_or("polling rate tidak valid")?;
    }
    y.debounce = new.debounce_ms;
    Ok(((s != *cur).then_some(s), (y != *sys).then_some(y)))
}

/// What to add to an error when putting the old record back failed too.
fn restore_note(back: &Result<(), String>) -> String {
    match back {
        Ok(()) => String::new(),
        Err(e) => format!(". Pengembalian ke nilai lama juga gagal ({e}): periksa polling dan debounce di mouse"),
    }
}

// ---------- driver ----------

pub struct Darmoshark {
    dev: Option<hid::Device>,
    pid: u16,
    receiver: bool,
    known: bool,
    max_dpi: u16,
    max_rates: usize,
    model: String,
    saving: bool,
    /// The mouse runs 8000 Hz now: a system write may carry that code again (never a new one).
    at_8k: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Darmoshark {
    fn default() -> Self {
        Darmoshark {
            dev: None,
            pid: 0,
            receiver: false,
            known: true,
            max_dpi: 30000,
            max_rates: 6,
            model: String::new(),
            saving: false,
            at_8k: false,
            present: Vec::new(),
            #[cfg(test)]
            sim: None,
        }
    }
}

pub(crate) enum Reply {
    Got(Packet),
    Asleep,
}

impl Darmoshark {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect();
        out.extend(super::unlisted_mice(VID, PAGE));
        out
    }

    fn basic(&self) -> bool {
        !self.known
    }

    /// One whitelisted exchange: the reply whose family and subcommand match `h`. A routed request is sent again up to
    /// three times (OpenMouse `RECEIVER_RESENDS`); `01 00 87 03 00` from the receiver means the mouse sleeps.
    fn xfer(&mut self, p: &Packet, h: [u8; 3]) -> Result<Packet, String> {
        if !allowed(p, self.max_dpi, self.saving, self.at_8k) {
            return Err("perintah Darmoshark tidak ada di whitelist".into());
        }
        let routed = p[0] & ROUTE != 0;
        for _ in 0..=if routed { RESENDS } else { 0 } {
            match self.exchange(p, h, routed)? {
                Some(Reply::Got(r)) => return Ok(r),
                Some(Reply::Asleep) => return Err("mouse tidur di balik receiver; bangunkan mouse lalu coba lagi".into()),
                None => {}
            }
        }
        Err("Darmoshark tidak menjawab".into())
    }

    fn exchange(&mut self, p: &Packet, h: [u8; 3], routed: bool) -> Result<Option<Reply>, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.answer(p, h, routed));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 80];
        while dev.read_timeout(&mut buf, 0)? > 0 {}
        dev.write_report(0, p)?;
        let end = Instant::now() + WAIT;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            if n < 64 {
                continue;
            }
            let mut r = [0u8; 64];
            r.copy_from_slice(&buf[n - 64..n]);
            if r[0] & !ROUTE == h[0] && r[3] == h[2] {
                return Ok(Some(Reply::Got(r)));
            }
            if routed && r[0] == 0x01 && r[2] == 0x87 && r[3] == 0x03 && r[4] == 0 {
                return Ok(Some(Reply::Asleep));
            }
        }
        Ok(None)
    }

    fn read_sensor(&mut self) -> Result<Sensor, String> {
        let p = command(READ_SENSOR, &[], self.receiver);
        decode_sensor(&self.xfer(&p, READ_SENSOR)?).ok_or_else(|| "jawaban sensor tidak dikenal".into())
    }

    fn read_system(&mut self) -> Result<System, String> {
        let p = command(READ_SYSTEM, &[], self.receiver);
        let y = decode_system(&self.xfer(&p, READ_SYSTEM)?).ok_or("jawaban sistem tidak dikenal")?;
        self.at_8k = y.rate == WIRE_RATES.len() - 1;
        Ok(y)
    }

    fn read_status(&mut self) -> Result<Status, String> {
        let p = command(STATUS, &[], self.receiver);
        decode_status(&self.xfer(&p, STATUS)?).ok_or_else(|| "jawaban status tidak dikenal".into())
    }

    fn rates(&self) -> Vec<u16> {
        RATES.iter().copied().filter(|r| WIRE_RATES.iter().position(|w| w == r).is_some_and(|i| i < self.max_rates)).collect()
    }

    fn publish(&self, cx: &Ctx, s: &Sensor, y: &System, ev: Event) {
        let set = parse_settings(s, y, self.basic());
        let rates = self.rates();
        let limits = Limits { rates_hz: (rates.len() < RATES.len()).then_some(rates), ..Default::default() };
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

    /// Writes `want` (sensor first, then system), reads each back and writes the old block again on a difference.
    fn write_blocks(&mut self, cx: &Ctx, cur: (&Sensor, &System), want: (Option<Sensor>, Option<System>)) -> Result<(), String> {
        if let Some(ns) = &want.0 {
            let p = encode_sensor(ns, self.receiver)?;
            self.xfer(&p, WRITE_SENSOR)?;
            let got = self.read_sensor();
            if got.as_ref().ok() != Some(ns) {
                let back = encode_sensor(cur.0, self.receiver).and_then(|old| self.xfer(&old, WRITE_SENSOR).map(|_| ()));
                return Err(match got {
                    Ok(_) => format!("mouse tidak menyimpan setting sensor; dikembalikan{}", restore_note(&back)),
                    Err(e) => format!("read-back sensor gagal: {e}{}", restore_note(&back)),
                });
            }
        }
        if let Some(ny) = &want.1 {
            let p = encode_system(ny, self.receiver)?;
            self.xfer(&p, WRITE_SYSTEM)?;
            let got = self.read_system();
            if got.as_ref().ok() != Some(ny) {
                // the old record can be refused (an old 8000 Hz code is never sent): say so, do not hide it
                let back = encode_system(cur.1, self.receiver).and_then(|old| self.xfer(&old, WRITE_SYSTEM).map(|_| ()));
                return Err(match got {
                    Ok(_) => format!("mouse tidak menyimpan setting sistem; dikembalikan{}", restore_note(&back)),
                    Err(e) => format!("read-back sistem gagal: {e}{}", restore_note(&back)),
                });
            }
        }
        let (s, y) = (self.read_sensor()?, self.read_system()?);
        self.publish(cx, &s, &y, Event::Changed);
        Ok(())
    }

    fn open(&mut self, pid: u16) -> Result<Option<Status>, String> {
        let Some(path) = hid::find_collection(VID, pid, None, PAGE, Some(USAGE)) else { return Ok(None) };
        let dev = hid::Device::open(&path).map_err(|e| format!("gagal membuka Darmoshark: {e}"))?;
        if dev.caps.out_len < 64 || dev.caps.in_len < 64 {
            return Ok(None);
        }
        self.dev = Some(dev);
        self.pid = pid;
        self.receiver = RECEIVERS.iter().any(|r| r.0 == pid);
        self.saving = false;
        // read-only identify, never routed
        let p = command(STATUS, &[], false);
        let ident = self.xfer(&p, STATUS).ok().and_then(|r| decode_status(&r));
        let Some(st) = ident.filter(|s| s.paired_vid == VID) else {
            self.release();
            return Ok(None);
        };
        let mouse_pid = if self.receiver { st.paired_pid } else { pid };
        let def = mouse_def(mouse_pid);
        self.known = def.is_some();
        self.max_dpi = def.map_or(30000, |d| d.1);
        self.max_rates = st.max_rates;
        self.model = def.map_or_else(|| "Darmoshark".to_string(), |d| d.0.to_string());
        Ok(Some(st))
    }
}

impl Driver for Darmoshark {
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
                Ok(Some(st)) => {
                    self.present = present;
                    let (model, max, receiver, known) = (self.model.clone(), self.max_dpi, self.receiver, self.known);
                    let rname = RECEIVERS.iter().find(|r| r.0 == pid).map_or("", |r| r.1);
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = st.online || !receiver;
                        s.cable = !receiver;
                        s.mode = Some(if receiver { format!("2.4 GHz ({rname})") } else { "Kabel USB".into() });
                        s.error = None;
                        s.unknown_model = !known;
                        s.firmware = Some(Firmware { name: model.clone(), receiver: rname.into(), mouse: String::new(), model, max_dpi: max });
                    });
                    return Connect::Ok;
                }
                Ok(None) => {}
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
        let ver = command(VERSION, &[], self.receiver);
        let fw = self.xfer(&ver, VERSION).ok().and_then(|r| decode_version(&r));
        let res = self.read_status().and_then(|st| Ok((st, self.read_sensor()?, self.read_system()?)));
        match res {
            Ok((st, s, y)) => {
                self.max_rates = st.max_rates;
                let bat = Battery { percent: Some(st.battery), charging: st.charge == 1, ..Battery::now() };
                cx.update(|state| {
                    state.battery = Some(bat);
                    if let (Some(f), Some(v)) = (state.firmware.as_mut(), fw) {
                        f.mouse = v;
                    }
                });
                self.publish(cx, &s, &y, Event::Changed);
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let st = self.read_status().ok()?;
        Some(Battery { percent: Some(st.battery), charging: st.charge == 1, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (s, y) = (self.read_sensor(), self.read_system());
        let (s, y) = (s.map_err(|e| format!("baca setting gagal: {e}"))?, y.map_err(|e| format!("baca setting gagal: {e}"))?);
        self.publish(cx, &s, &y, Event::Reread);
        Ok(Some(parse_settings(&s, &y, self.basic())))
    }

    fn pump(&mut self, _cx: &Ctx) {
        if let Some(dev) = self.dev.as_mut() {
            let mut buf = [0u8; 80];
            while dev.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {}
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let s = self.read_sensor().map_err(|e| format!("baca setting gagal: {e}"))?;
        let y = self.read_system().map_err(|e| format!("baca setting gagal: {e}"))?;
        let caps = self.caps();
        let shown = parse_settings(&s, &y, self.basic());
        let keep = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(caps, self.max_dpi, &keep(new.clone()), &keep(shown))?;
        if !self.rates().is_empty() && new.rate_idx != KEEP {
            let hz = RATES[new.rate_idx as usize - 1];
            if !self.rates().contains(&hz) {
                return Err("polling rate itu tidak didukung mouse ini".into());
            }
        }
        let want = patch(&s, &y, &new, self.basic())?;
        if want.0.is_none() && want.1.is_none() {
            self.publish(cx, &s, &y, Event::Changed);
            return Ok(());
        }
        self.write_blocks(cx, (&s, &y), want)
    }

    /// The flash save (04 .. 0A): only when the mouse still holds what State shows.
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        let (s, y) = (self.read_sensor()?, self.read_system()?);
        let shown = cx.state().settings.ok_or("setting belum terbaca")?;
        if parse_settings(&s, &y, self.basic()) != shown {
            return Err("isi mouse berbeda dari yang tampil; baca ulang dulu".into());
        }
        self.backup(&s, &y)?;
        self.saving = true;
        let p = command(SAVE, &[], self.receiver);
        let r = self.xfer(&p, SAVE);
        self.saving = false;
        r.map(|_| ())
    }
}

impl Darmoshark {
    /// What the mouse holds, written to `mouse-backup` before the save; nothing is saved when this fails.
    fn backup(&self, s: &Sensor, y: &System) -> Result<(), String> {
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        #[cfg(test)]
        if self.sim.is_some() {
            return Ok(());
        }
        let dir = super::CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        let path = dir.join(format!("darmoshark-{:04X}-{}.txt", self.pid, crate::history::now()));
        std::fs::write(path, format!("{s:#?}\n{y:#?}")).map_err(|e| fail(e.to_string()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A mouse (behind a receiver or not) holding sensor + system blocks; `stuck` ignores writes, `asleep` answers like
    /// a sleeping mouse behind a receiver.
    pub struct Sim {
        pub sensor: Sensor,
        pub system: System,
        pub stuck: bool,
        pub asleep: bool,
        pub sent: Vec<Packet>,
    }

    impl Sim {
        pub fn answer(&mut self, p: &Packet, h: [u8; 3], routed: bool) -> Option<Reply> {
            self.sent.push(*p);
            if routed && self.asleep {
                return Some(Reply::Asleep);
            }
            let echo = if routed { ROUTE } else { 0 };
            let mut r = [0u8; 64];
            match h {
                READ_SENSOR | WRITE_SENSOR => {
                    if h == WRITE_SENSOR && !self.stuck {
                        let mut q = *p;
                        q[3] = 1;
                        self.sensor = decode_sensor(&q).unwrap();
                    }
                    r = encode_sensor(&self.sensor, false).unwrap();
                    r[0] = 4 | echo;
                    r[2] = 0xB6;
                    r[3] = 1;
                }
                READ_SYSTEM | WRITE_SYSTEM => {
                    if h == WRITE_SYSTEM && !self.stuck {
                        let mut q = *p;
                        q[3] = 3;
                        self.system = decode_system(&q).unwrap();
                    }
                    r = encode_system(&self.system, false).unwrap();
                    r[0] = 4 | echo;
                    r[3] = 3;
                }
                STATUS => {
                    r[0] = 1 | echo;
                    r[3] = 1;
                    r[4] = 1;
                    r[5] = 6;
                    r[6..8].copy_from_slice(&VID.to_le_bytes());
                    r[8..10].copy_from_slice(&0x0808u16.to_le_bytes());
                    r[11] = 72;
                }
                VERSION => {
                    r[0] = echo;
                    r[8] = 0x06;
                    r[9] = 1;
                }
                SAVE => r[0] = 0x0A | echo,
                _ => return None,
            }
            Some(Reply::Got(r))
        }
    }

    pub fn sensor() -> Sensor {
        Sensor {
            angle_snap: false,
            ripple: false,
            motion_sync: true,
            speed_mode: [1, 0],
            reserved: [0, 0],
            lod: 1,
            angle: 0,
            active: 1,
            count: 2,
            stages: [(3600, 3600), (750, 750), (0, 0), (0, 0), (0, 0)],
            colors: [0xFF; 15],
        }
    }

    pub fn system() -> System {
        System { sleep: 60, ble_sleep: 60, rate: 5, debounce: 4, reserved: [1, 1, 1, 1, 0, 1, 0, 0, 0xF0, 1] }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver(receiver: bool) -> Darmoshark {
        Darmoshark {
            receiver,
            max_dpi: 30000,
            sim: Some(Sim { sensor: sensor(), system: system(), stuck: false, asleep: false, sent: vec![] }),
            ..Default::default()
        }
    }

    /// The OpenMouse captured request `0100810100...001e` and the routed version request `40008100...e0`.
    #[test]
    fn checksum_matches_captures() {
        let p = command(STATUS, &[], false);
        assert_eq!(p[..4], [1, 0, 0x81, 1]);
        assert_eq!(p[63], 0x1E);
        let v = command(VERSION, &[], true);
        assert_eq!(v[..4], [0x40, 0, 0x81, 0]);
        assert_eq!(v[63], 0xE0);
        assert!(allowed(&p, 30000, false, false) && allowed(&v, 30000, false, false));
    }

    /// The captured sensor block of the M5 V2: motion sync on, Esports, LOD medium, stage 2 active, mask 3.
    #[test]
    fn decodes_sensor_fixture() {
        let hex = "4400b6010000010102010001000103100e100eee02ee0200";
        let mut b = [0u8; 64];
        for (i, c) in hex.as_bytes().chunks(2).enumerate() {
            b[i] = u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap();
        }
        let s = decode_sensor(&b).unwrap();
        assert!(s.motion_sync && !s.angle_snap && !s.ripple);
        assert_eq!(s.speed_mode, [1, 2]);
        assert_eq!((s.lod, s.angle, s.active, s.count), (1, 0, 1, 2));
        assert_eq!(s.stages[0], (3600, 3600));
        assert_eq!(s.stages[1], (750, 750));
        // the system fixture: 60 s, polling code 6 = 8000 Hz, debounce 4
        let hex = "440099033c003c0006040101010100010000f001";
        let mut b = [0u8; 64];
        for (i, c) in hex.as_bytes().chunks(2).enumerate() {
            b[i] = u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap();
        }
        let y = decode_system(&b).unwrap();
        assert_eq!((y.sleep, y.rate, y.debounce), (60, 5, 4));
        // 8000 Hz is not offered: rate index 0 keeps it
        assert_eq!(rate_idx(y.rate), KEEP);
        // status fixture: online, 6 rates, paired 1915:0808, 72 %
        let hex = "0100990101061519080800480001ee02ee0205000603ff020505020600";
        let mut b = [0u8; 64];
        for (i, c) in hex.as_bytes().chunks(2).enumerate() {
            b[i] = u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap();
        }
        let st = decode_status(&b).unwrap();
        assert_eq!((st.online, st.max_rates, st.paired_vid, st.paired_pid, st.battery), (true, 6, 0x1915, 0x0808, 72));
        // the sleeping receiver answer
        let mut z = [0u8; 64];
        z[..4].copy_from_slice(&[1, 0, 0x87, 3]);
        z[5] = 6;
        assert!(!decode_status(&z).unwrap().online);
    }

    #[test]
    fn encode_round_trips_and_is_whitelisted() {
        let s = sensor();
        let p = encode_sensor(&s, true).unwrap();
        assert_eq!(p[0], 0x44);
        assert!(allowed(&p, 30000, false, false));
        let mut q = p;
        q[3] = 1;
        assert_eq!(decode_sensor(&q).unwrap(), s);
        let y = system();
        // the fixture runs 8000 Hz: its code may be written back, but never as a new setting
        let p = encode_system(&y, false).unwrap();
        assert!(!allowed(&p, 30000, false, false));
        assert!(allowed(&p, 30000, false, true));
        // 8000 Hz (code 6) and a debounce above 20 never pass
        let mut hi = y.clone();
        hi.rate = 5;
        assert!(encode_system(&hi, false).is_ok());
        assert!(!allowed(&encode_system(&hi, false).unwrap(), 30000, false, false));
        hi.rate = 4;
        hi.debounce = 21;
        assert!(!allowed(&encode_system(&hi, false).unwrap(), 30000, false, false));
        // DPI above the model's limit, a bad checksum, the save without the button, profile and button writes
        let mut big = s.clone();
        big.stages[0] = (30050, 30050);
        assert!(!allowed(&encode_sensor(&big, false).unwrap(), 30000, false, false));
        let mut bad = encode_sensor(&s, false).unwrap();
        bad[63] ^= 1;
        assert!(!allowed(&bad, 30000, false, false));
        assert!(!allowed(&command(SAVE, &[], false), 30000, false, false));
        assert!(allowed(&command(SAVE, &[], false), 30000, true, false));
        assert!(!allowed(&command([0x02, 0x82, 0x02], &[1], false), 30000, true, false));
        assert!(!allowed(&command([0x03, 0x85, 0x04], &[0, 1, 0, 0xF0, 0], false), 30000, true, false));
    }

    #[test]
    fn patch_keeps_unedited_bytes() {
        let (s, y) = (sensor(), system());
        let shown = parse_settings(&s, &y, false);
        assert_eq!((shown.dpi_count, shown.active_stage, shown.dpi[0], shown.dpi[1]), (2, 2, 3600, 750));
        assert_eq!(patch(&s, &y, &shown, false).unwrap(), (None, None));
        let mut n = shown.clone();
        n.dpi[1] = 1600;
        n.dpi_count = 3;
        n.dpi[2] = 3200;
        n.extras.insert("lod".into(), 2);
        n.rate_idx = 3;
        n.debounce_ms = 6;
        let (ns, ny) = patch(&s, &y, &n, false).unwrap();
        let ns = ns.unwrap();
        assert_eq!((ns.stages[1], ns.stages[2], ns.count, ns.lod), ((1600, 1600), (3200, 3200), 3, 2));
        assert_eq!(ns.speed_mode, s.speed_mode);
        assert_eq!(ns.colors, s.colors);
        let ny = ny.unwrap();
        assert_eq!((ny.rate, ny.debounce, ny.reserved), (2, 6, y.reserved));
        // basic: stage count stays, only LOD / DPI / polling / debounce
        let mut b = parse_settings(&s, &y, true);
        b.extras.insert("ripple".into(), 1);
        assert!(patch(&s, &y, &b, true).is_err());
        // an unknown model keeps its DPI
        let mut b = parse_settings(&s, &y, true);
        b.dpi[0] += 50;
        let (ns, _) = patch(&s, &y, &b, true).unwrap();
        assert!(ns.is_none_or(|n| n.stages == s.stages));
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        // a failed roll-back is reported, not swallowed
        assert_eq!(restore_note(&Ok(())), "");
        assert!(restore_note(&Err("ditolak".into())).contains("gagal (ditolak)"));
    }

    #[test]
    fn apply_writes_reads_back_and_rolls_back() {
        let cx = ctx();
        let mut d = driver(true);
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!(st.battery.unwrap().percent, Some(72));
        let mut s = st.settings.unwrap();
        s.dpi[0] = 1600;
        s.debounce_ms = 8;
        d.apply_settings(&cx, s.clone()).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!(sim.sensor.stages[0], (1600, 1600));
        assert_eq!(sim.system.debounce, 8);
        // no flash save was sent by an apply
        assert!(sim.sent.iter().all(|p| p[0] & !ROUTE != 0x0A));
        assert!(sim.sent.iter().all(|p| p[0] & ROUTE != 0));
        // a mouse that ignores writes: the old block goes back
        d.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 800;
        let before = d.sim.as_ref().unwrap().sent.len();
        assert!(d.apply_settings(&cx, s).is_err());
        assert!(d.sim.as_ref().unwrap().sent.len() > before + 3);
        // a sleeping mouse behind the receiver
        d.sim.as_mut().unwrap().asleep = true;
        assert!(d.read_sensor().unwrap_err().contains("tidur"));
    }

    #[test]
    fn save_only_when_state_matches() {
        let cx = ctx();
        let mut d = driver(false);
        d.read_all(&cx);
        d.save_to_mouse(&cx).unwrap();
        let sim = d.sim.as_ref().unwrap();
        assert_eq!(sim.sent.iter().filter(|p| p[0] == 0x0A).count(), 1);
        // State shows something else than the mouse holds
        cx.update(|s| s.settings.as_mut().unwrap().debounce_ms = 1);
        assert!(d.save_to_mouse(&cx).is_err());
        assert_eq!(d.sim.as_ref().unwrap().sent.iter().filter(|p| p[0] == 0x0A).count(), 1);
        assert!(!d.saving);
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS.verified && !CAPS_BASIC.verified);
        assert!(!CAPS.rates_hz.contains(&8000));
        assert!(CAPS.onboard.save_permanent && CAPS.onboard.settings_volatile);
        assert!(!CAPS_BASIC.buttons && !CAPS_BASIC.macros && CAPS_BASIC.onboard.lighting.is_none() && !CAPS_BASIC.onboard.stages_editable);
        assert_eq!(CAPS.usb_ids.len(), MICE.len() + RECEIVERS.len());
        assert_eq!(Darmoshark::default().family(), &[(0x1915, 0xFF0A)]);
    }
}
