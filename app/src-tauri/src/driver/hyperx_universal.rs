// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/hyperx/universal.ts,
// src/drivers/hyperx/universal-hid.ts, src/drivers/hyperx/universal-hid.test.ts
//! HyperX NGENUITY 3.x ("universal") mice: Pulsefire Haste 2 S and Pulsefire Haste 2 Wireless (HP VID 03F0).
//!
//! Every frame comes from OpenMouse's codec and driver and their test vectors, which OpenMouse verified on both
//! mice. Details and sources: docs/hyperx-protocol.md.
//!
//! Numbered reports, 63 bytes after the report ID: a request goes out as report `cmd` = `sub, payload`, its reply
//! comes back as report `cmd + 1` = `sub, data`, and an ACK as report 0xFF (`01, 12-byte device id, cmd, sub,
//! status`). Reads ask slot 0 (live); writes go to slot 1, which the Haste 2 S applies to both the live settings and
//! its flash (its slot 0 writes are ignored), so a change stays after power-off. Every write is read back through
//! slot 0 and put back on a mismatch.
//!
//! Sent: device info `10 01`, connection `52 01`, battery `50 02`, DPI table `32 02` / `32 01` (polling, stages,
//! stage colours kept as read), sensor `36 02` / `36 01` (lift-off, angle snapping, angle tune, motion sync). Never
//! sent: buttons `20 xx` (their write starts with a key reset), lighting `40 xx` / `42 xx`, low-battery alert `50 01`,
//! and any polling code above 1000 Hz (`2000 / 4000 / 8000` are rejected by the firmware anyway).

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::hyperx::{drain, fill_stages, layout, mouse_paths, slots, wait_for};
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

pub const VID: u16 = 0x03F0;
/// Haste 2 S (and the family): usage page 0xFF90, usage 0xFF00. Haste 2 Wireless: 0xFF00 / 0x0001.
const PAGE_UNIVERSAL: u16 = 0xFF90;
const USAGE_UNIVERSAL: u16 = 0xFF00;
const PAGE_2W: u16 = 0xFF00;
const USAGE_2W: u16 = 0x0001;
/// Report ID + 63 bytes.
const REPORT_LEN: u16 = 64;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";
/// OpenMouse `RESPONSE_TIMEOUT_MS`, `MIN_SEND_INTERVAL_MS`, `WRITE_SETTLE_MS`, `WRITE_CONFIRM_ATTEMPTS`.
const REPLY_WAIT: Duration = Duration::from_millis(600);
const GAP_MS: u64 = 15;
const SETTLE_MS: u64 = 30;
const CONFIRM_TRIES: u32 = 4;
const REFRESH_EVERY: Duration = Duration::from_secs(30);

pub const INFO: [u8; 2] = [0x10, 0x01];
pub const CONNECTION: [u8; 2] = [0x52, 0x01];
pub const BATTERY: [u8; 2] = [0x50, 0x02];
/// Reads of slot 0 (live).
pub const READ_TABLE: [u8; 3] = [0x32, 0x02, 0x00];
pub const READ_SENSOR: [u8; 3] = [0x36, 0x02, 0x00];
/// Writes to slot 1 (`01 00` LE).
const WRITE_TABLE: [u8; 4] = [0x32, 0x01, 0x01, 0x00];
const WRITE_SENSOR: [u8; 4] = [0x36, 0x01, 0x01, 0x00];
const ACK: u8 = 0xFF;
/// Unsolicited sleep / wake report (`FB 0A xx`).
const EVENT: u8 = 0xFB;

/// DPI table: polling code, enabled mask, active slot, 5 x [code u16 LE, R, G, B]; DPI = (code + 1) * 50.
pub const TABLE_LEN: usize = 3 + 5 * 5;
/// Sensor: angle snapping, angle tune (i8), angle tune on, lift-off (0 = 1 mm, 2 = 2 mm), motion sync.
pub const SENSOR_LEN: usize = 5;
const STAGES: usize = 5;
const DPI_STEP: u16 = 50;
const CODE_MAX: u16 = 26000 / DPI_STEP - 1;
/// Polling codes up to 1000 Hz only.
const RATES: [(u16, u8); 4] = [(125, 0x40), (250, 0x20), (500, 0x10), (1000, 0x08)];
const ANGLE_MAX: i8 = 30;

/// One USB product: (PID, dongle, name).
pub type Id = (u16, bool, &'static str);

pub struct Model {
    pub caps: &'static Caps,
    pub ids: &'static [Id],
    pub page: u16,
    pub usage: u16,
    /// The firmware has motion sync (the Haste 2 Wireless reads it back as 0).
    pub motion: bool,
    pub family: &'static [(u16, u16)],
}

const LOD: &[(u16, &str)] = &[(0, "1 mm"), (2, "2 mm")];
const X_LOD: Extra = Extra { key: "lod", label: "Lift-off distance", options: LOD };
const X_SNAP: Extra = Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE };
/// -30..30 degrees (the shared slider); 0 = off.
const X_TUNE: Extra = Extra { key: "angle_tune", label: "Angle tune", options: &[] };
const X_MOTION: Extra = Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE };
static EXTRAS_2S: [Extra; 4] = [X_LOD, X_SNAP, X_TUNE, X_MOTION];
static EXTRAS_2W: [Extra; 3] = [X_LOD, X_SNAP, X_TUNE];
static EXTRAS_BASIC: [Extra; 1] = [X_LOD];

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    verified: bool,
    extras: &'static [Extra],
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified,
        settings: true,
        dpi_min: DPI_STEP,
        dpi_max: 26000,
        dpi_step: DPI_STEP,
        rates_hz: &[125, 250, 500, 1000],
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: STAGES as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: super::Onboard { stages_editable: true, ..super::NO_ONBOARD },
        official_app: Some("HyperX NGENUITY"),
        official_msg: "App resmi mouse sedang terbuka",
        // OpenMouse names no process for NGENUITY
        official_exe: None,
        usb_ids,
    }
}

/// OpenMouse: `verified: true`, round-trip write + read-back tested on both mice.
pub static CAPS_HASTE2S: Caps = caps(
    "hyperx-haste2s",
    "HyperX Pulsefire Haste 2 S",
    &["HyperX Pulsefire Haste 2 S"],
    true,
    &EXTRAS_2S,
    &[(VID, 0x0AB8), (VID, 0x0BB8)],
);
pub static CAPS_HASTE2W: Caps = caps(
    "hyperx-haste2-wireless",
    "HyperX Pulsefire Haste 2 Wireless",
    &["HyperX Pulsefire Haste 2 Wireless"],
    true,
    &EXTRAS_2W,
    &[(VID, 0x0D97), (VID, 0x0F98)],
);
/// A new model of this protocol: DPI 50..26000, polling 125..1000 Hz, stages and lift-off, as on every known model.
pub static CAPS_FAMILY: Caps = caps(
    "hyperx-ngenuity",
    "HyperX (model belum dikenal)",
    &["Mouse HyperX NGENUITY lain (model belum dikenal)"],
    false,
    &EXTRAS_BASIC,
    &[],
);

pub static HASTE2S: Model = Model {
    caps: &CAPS_HASTE2S,
    ids: &[(0x0AB8, false, "Pulsefire Haste 2 S"), (0x0BB8, true, "Pulsefire Haste 2 S")],
    page: PAGE_UNIVERSAL,
    usage: USAGE_UNIVERSAL,
    motion: true,
    family: &[],
};
pub static HASTE2W: Model = Model {
    caps: &CAPS_HASTE2W,
    ids: &[(0x0D97, false, "Pulsefire Haste 2 Wireless"), (0x0F98, true, "Pulsefire Haste 2 Wireless")],
    page: PAGE_2W,
    usage: USAGE_2W,
    motion: false,
    family: &[],
};
/// New models only on usage page 0xFF90 (HyperX's own): HP's VID with the common vendor page 0xFF00 is shared with
/// many other HP devices and with the legacy HyperX protocol.
pub static FAMILY: Model = Model {
    caps: &CAPS_FAMILY,
    ids: &[],
    page: PAGE_UNIVERSAL,
    usage: USAGE_UNIVERSAL,
    motion: false,
    family: &[(VID, PAGE_UNIVERSAL)],
};

// ---------- frames: report ID first, then the 63-byte payload (the HID layer pads it with zeros) ----------

/// `hyperxUniversalEncodeDpiTable` to slot 1.
pub fn table_frame(t: &[u8; TABLE_LEN]) -> Vec<u8> {
    [&WRITE_TABLE[..], &t[..]].concat()
}

/// `hyperxUniversalEncodeSensor` to slot 1.
pub fn sensor_frame(s: &[u8; SENSOR_LEN]) -> Vec<u8> {
    [&WRITE_SENSOR[..], &s[..]].concat()
}

fn code(t: &[u8], slot: usize) -> u16 {
    u16::from_le_bytes([t[3 + 5 * slot], t[4 + 5 * slot]])
}

fn hz_of(c: u8) -> Option<u16> {
    RATES.iter().find(|r| r.1 == c).map(|r| r.0)
}

/// A table a write may hold: a known polling code up to 1000 Hz, 1..5 stages with the active one among them, and
/// every DPI code within 50..26000 (`all`: also the slots not in use, which are written back as read).
fn table_ok(t: &[u8], all: bool) -> bool {
    let (mask, active) = (t[1], t[2] as usize);
    hz_of(t[0]).is_some()
        && (1..=0x1F).contains(&mask)
        && active < STAGES
        && mask >> active & 1 == 1
        && (0..STAGES).filter(|&s| all || mask >> s & 1 == 1).all(|s| code(t, s) <= CODE_MAX)
}

fn sensor_ok(s: &[u8]) -> bool {
    s[0] <= 1 && (s[1] as i8).unsigned_abs() <= ANGLE_MAX as u8 && s[2] <= 1 && matches!(s[3], 0 | 2) && s[4] <= 1
}

/// The only frames this driver sends (checked right before each write). `motion`: a sensor write may hold motion
/// sync on (a model that has it, or a value written back as read on a new model).
pub fn allowed(f: &[u8], motion: bool) -> bool {
    match f {
        [0x10, 0x01] | [0x52, 0x01] | [0x50, 0x02] | [0x32, 0x02, 0x00] | [0x36, 0x02, 0x00] => true,
        [0x32, 0x01, 0x01, 0x00, t @ ..] => t.len() == TABLE_LEN && table_ok(t, true),
        [0x36, 0x01, 0x01, 0x00, s @ ..] => s.len() == SENSOR_LEN && sensor_ok(s) && (s[4] == 0 || motion),
        _ => false,
    }
}

// ---------- replies (report ID first) ----------

/// `hyperxUniversalIsReply`: report `cmd + 1`, same sub.
fn answers(f: &[u8], r: &[u8]) -> bool {
    r.len() >= 2 && r[0] == f[0].wrapping_add(1) && r[1] == f[1]
}

/// `hyperxUniversalMatchAck`: report 0xFF, `01`, device id, echoed cmd (or cmd + 1), sub, status. Some(status).
pub fn ack(f: &[u8], r: &[u8]) -> Option<u8> {
    let hit = r.len() >= 17 && r[0] == ACK && r[1] == 0x01 && (r[14] == f[0] || r[14] == f[0].wrapping_add(1)) && r[15] == f[1];
    hit.then(|| r[16])
}

/// `hyperxUniversalDecodeDpiTable` (`33 02`): the 28 bytes after the sub, taken when `table_ok`.
pub fn parse_table(r: &[u8]) -> Option<[u8; TABLE_LEN]> {
    if r.len() < 2 + TABLE_LEN || r[..2] != [0x33, 0x02] {
        return None;
    }
    let t: [u8; TABLE_LEN] = r[2..2 + TABLE_LEN].try_into().ok()?;
    table_ok(&t, false).then_some(t)
}

/// `hyperxUniversalDecodeSensor` (`37 02`).
pub fn parse_sensor(r: &[u8]) -> Option<[u8; SENSOR_LEN]> {
    if r.len() < 2 + SENSOR_LEN || r[..2] != [0x37, 0x02] {
        return None;
    }
    let s: [u8; SENSOR_LEN] = r[2..2 + SENSOR_LEN].try_into().ok()?;
    sensor_ok(&s).then_some(s)
}

/// `hyperxUniversalDecodeBattery` (`51 02`): percent, charge status (1 = charging).
pub fn parse_battery(r: &[u8]) -> Option<Battery> {
    if r.len() < 4 || r[..2] != [0x51, 0x02] {
        return None;
    }
    Some(Battery { percent: (r[2] <= 100).then_some(r[2]), charging: r[3] == 0x01, ..Battery::now() })
}

/// `hyperxUniversalDecodeConnection` (`53 01`): Some(true) = the mouse is awake.
pub fn parse_connection(r: &[u8]) -> Option<bool> {
    (r.len() >= 3 && r[..2] == [0x53, 0x01]).then(|| r[2] == 1)
}

/// What `11 01` says: USB vendor id, its related product ids, the receiver's PID, receiver and mouse firmware.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub vid: u16,
    pub pids: Vec<u16>,
    pub receiver: u16,
    pub receiver_fw: Option<String>,
    pub mouse_fw: Option<String>,
}

fn bcd16(lo: u8, hi: u8) -> Option<String> {
    let d = [hi >> 4, hi & 0x0F, lo >> 4, lo & 0x0F];
    ((lo, hi) != (0, 0) && d.iter().all(|&x| x <= 9)).then(|| format!("{}.{}.{}.{}", d[0], d[1], d[2], d[3]))
}

/// `hyperxUniversalDecodeDeviceInfo` (payload offsets + 1 for the report ID): [35..37] VID, [37] [39] [41] [45]
/// product ids ([41] the 2.4 GHz receiver, [45] the mouse on its cable), [43..45] / [47..49] firmware (BCD).
pub fn parse_info(r: &[u8]) -> Option<Info> {
    if r.len() < 49 || r[..2] != [0x11, 0x01] {
        return None;
    }
    let u = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
    Some(Info {
        vid: u(35),
        pids: [37, 39, 41, 45].iter().map(|&i| u(i)).filter(|&p| p != 0).collect(),
        receiver: u(41),
        receiver_fw: bcd16(r[43], r[44]),
        mouse_fw: bcd16(r[47], r[48]),
    })
}

// ---------- settings <-> mouse ----------

/// Settings of what the mouse holds; extras only those `caps` offers.
pub fn settings_of(caps: &Caps, t: &[u8; TABLE_LEN], s: &[u8; SENSOR_LEN]) -> Settings {
    let on = slots(t[1]);
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, &slot) in on.iter().enumerate() {
        dpi[i] = (code(t, slot) + 1) * DPI_STEP;
    }
    let tune = if s[2] == 0 { 0 } else { s[1] as i8 as i16 as u16 };
    let all = [("angle_snap", s[0] as u16), ("angle_tune", tune), ("lod", s[3] as u16), ("motion_sync", s[4] as u16)];
    let extras: BTreeMap<String, u16> = all
        .iter()
        .filter(|(k, v)| caps.extras.iter().any(|x| x.key == *k && x.accepts(*v)))
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    Settings {
        rate_idx: RATES.iter().position(|r| r.1 == t[0]).map_or(0, |i| i as u8 + 1),
        dpi_count: on.len() as u8,
        active_stage: on.iter().position(|&x| x == t[2] as usize).unwrap_or(0) as u8 + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras,
    }
}

/// The table that turns the mouse into `new`: polling, stage values, mask and active slot; stage colours and slots
/// not in use stay as read.
pub fn plan_table(t: &[u8; TABLE_LEN], cur: &Settings, new: &Settings) -> [u8; TABLE_LEN] {
    let mut out = *t;
    if let Some(r) = RATES.get((new.rate_idx as usize).wrapping_sub(1)) {
        out[0] = r.1;
    }
    let on = layout(t[1], cur.dpi_count, new.dpi_count);
    out[1] = on.iter().fold(0u8, |m, s| m | 1 << s);
    for (i, &slot) in on.iter().enumerate() {
        let c = (new.dpi[i] / DPI_STEP).saturating_sub(1).to_le_bytes();
        out[3 + 5 * slot] = c[0];
        out[4 + 5 * slot] = c[1];
    }
    out[2] = on[(new.active_stage as usize).clamp(1, on.len()) - 1] as u8;
    out
}

/// The sensor bytes with the extras `new` changes against `cur`; the others stay as read.
pub fn plan_sensor(s: &[u8; SENSOR_LEN], cur: &Settings, new: &Settings) -> [u8; SENSOR_LEN] {
    let mut out = *s;
    for (k, &v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(*v)) {
        match k.as_str() {
            "angle_snap" => out[0] = v as u8,
            "angle_tune" => {
                // OpenMouse `setAngleTuning`: 0 = off
                out[1] = v as i16 as i8 as u8;
                out[2] = (v != 0) as u8;
            }
            "lod" => out[3] = v as u8,
            "motion_sync" => out[4] = v as u8,
            _ => {}
        }
    }
    out
}

/// The read-back holds what was asked for: polling, stage count, active stage, the DPI of every used stage, and each
/// extra that was changed.
pub fn read_back_ok(after: &Settings, want: &Settings, cur: &Settings) -> bool {
    let n = (want.dpi_count as usize).min(want.dpi.len());
    after.rate_idx == want.rate_idx
        && after.dpi_count == want.dpi_count
        && after.active_stage == want.active_stage
        && after.dpi[..n] == want.dpi[..n]
        && want.extras.iter().all(|(k, v)| cur.extras.get(k) == Some(v) || after.extras.get(k) == Some(v))
}

// ---------- driver ----------

pub struct HyperXUniversal {
    model: &'static Model,
    dev: Option<hid::Device>,
    pid: Option<u16>,
    dongle: bool,
    known: bool,
    next_refresh: Instant,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl HyperXUniversal {
    pub fn new(model: &'static Model) -> Self {
        HyperXUniversal { model, dev: None, pid: None, dongle: false, known: true, next_refresh: Instant::now(), #[cfg(test)] sim: None }
    }

    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn motion_ok(&self) -> bool {
        self.model.motion || !self.known
    }

    /// Sends one whitelisted frame. A read waits for its reply; a write for its ACK (a rejected one is an error; the
    /// Haste 2 Wireless on its cable sends none, so a missing ACK is left to the read-back).
    fn xfer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if !allowed(f, self.motion_ok()) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist HyperX"));
        }
        let read = f.len() <= READ_TABLE.len();
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            let r = s.xfer(f).ok_or("mouse tidak menjawab")?;
            return match ack(f, &r) {
                Some(st) if st != 0 => Err(format!("mouse menolak perintah (status {st:02X})")),
                _ => Ok(r),
            };
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        sleep(Duration::from_millis(GAP_MS));
        drain(&mut |b, ms| dev.read_timeout(b, ms))?;
        dev.write_report(f[0], &f[1..])?;
        if read {
            return wait_for(&mut |b, ms| dev.read_timeout(b, ms), &|r| answers(f, r), REPLY_WAIT)?
                .ok_or_else(|| "mouse tidak menjawab".into());
        }
        match wait_for(&mut |b, ms| dev.read_timeout(b, ms), &|r| ack(f, r).is_some(), REPLY_WAIT)? {
            Some(r) if ack(f, &r) != Some(0) => Err(format!("mouse menolak perintah (status {:02X})", r[16])),
            _ => Ok(Vec::new()),
        }
    }

    fn settle(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    fn read(&mut self) -> Result<([u8; TABLE_LEN], [u8; SENSOR_LEN]), String> {
        let t = parse_table(&self.xfer(&READ_TABLE)?).ok_or("balasan DPI tidak dikenal")?;
        let s = parse_sensor(&self.xfer(&READ_SENSOR)?).ok_or("balasan sensor tidak dikenal")?;
        Ok((t, s))
    }

    fn read_settings(&mut self) -> Result<Settings, String> {
        let (t, s) = self.read()?;
        Ok(settings_of(self.model.caps, &t, &s))
    }

    /// Device info names HP's VID and this very product id: the read-only identify of a device from `family`.
    fn identify(&mut self, pid: u16) -> Option<Info> {
        let info = parse_info(&self.xfer(&INFO).ok()?)?;
        (info.vid == VID && info.pids.contains(&pid)).then_some(info)
    }

    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if !self.opened() {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let set = self.read_settings().ok()?;
        if cx.state().settings.as_ref() != Some(&set) {
            let s = set.clone();
            cx.update_event(
                |st| {
                    st.settings = Some(s);
                    st.responding = true;
                },
                Event::Reread,
            );
        }
        Some(set)
    }

    fn battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.opened() {
            return None;
        }
        let b = parse_battery(&self.xfer(&BATTERY).ok()?)?;
        // no level in this answer: the last known one stays
        Some(b.keep(cx.state().battery.as_ref()))
    }

    fn confirm(&mut self, want: &Settings, cur: &Settings) -> Result<(([u8; TABLE_LEN], [u8; SENSOR_LEN]), Settings), String> {
        let mut last = Err("read-back gagal".to_string());
        for _ in 0..CONFIRM_TRIES {
            self.settle(SETTLE_MS);
            last = self.read().map(|ts| (ts, settings_of(self.model.caps, &ts.0, &ts.1)));
            if matches!(&last, Ok((_, a)) if read_back_ok(a, want, cur)) {
                break;
            }
        }
        last
    }

    fn mark_open(&mut self, cx: &Ctx, pid: u16, dongle: bool, name: &str) {
        self.pid = Some(pid);
        self.dongle = dongle;
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let name = name.to_string();
        cx.update(|s| {
            s.connected = true;
            s.responding = false;
            s.cable = !dongle;
            s.mode = Some(if dongle { MODE_DONGLE } else { MODE_CABLE }.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: format!("HyperX {name}"),
                receiver: String::new(),
                mouse: format!("{VID:04X}:{pid:04X}"),
                model: format!("HyperX {name}"),
                max_dpi: 26000,
            });
        });
    }

    fn connect_family(&mut self, cx: &Ctx) -> Connect {
        for &(vid, page) in self.model.family {
            for pid in super::unlisted(vid, page) {
                for path in mouse_paths(vid, pid, page, self.model.usage, REPORT_LEN) {
                    let Ok(d) = hid::Device::open(&path) else { continue };
                    self.dev = Some(d);
                    match self.identify(pid) {
                        Some(info) => {
                            self.known = false;
                            self.mark_open(cx, pid, info.receiver == pid, &format!("{pid:04X}"));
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

impl Driver for HyperXUniversal {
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
        if !self.known {
            return self.connect_family(cx);
        }
        let present = hid::present_ids();
        let mut order: Vec<Id> = self.model.ids.iter().copied().filter(|i| present.contains(&(VID, i.0))).collect();
        order.sort_by_key(|i| i.1); // the mouse on its cable first
        let mut last_err = None;
        for (pid, dongle, name) in order {
            let Some(path) = hid::find_collection(VID, pid, None, self.model.page, Some(self.model.usage)) else { continue };
            if hid::collection(&path).is_none_or(|c| c.out_len != REPORT_LEN) {
                continue;
            }
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.mark_open(cx, pid, dongle, name);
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
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.pid = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.pid.is_some_and(|p| !hid::present_ids().contains(&(VID, p)))
    }

    fn read_all(&mut self, cx: &Ctx) {
        let info = self.xfer(&INFO).ok().and_then(|r| parse_info(&r));
        if let Some(i) = &info {
            let (dongle, rfw, mfw) = (self.dongle, i.receiver_fw.clone(), i.mouse_fw.clone());
            cx.update(|s| {
                if let Some(f) = s.firmware.as_mut() {
                    f.mouse = mfw.unwrap_or_default();
                    f.receiver = if dongle { rfw.unwrap_or_default() } else { String::new() };
                }
            });
        }
        // the receiver answers for a sleeping mouse; OpenMouse asks `52 01` only through a known dongle
        if self.dongle && self.known && self.xfer(&CONNECTION).ok().and_then(|r| parse_connection(&r)) == Some(false) {
            cx.update(|s| {
                s.responding = false;
                s.error = Some("Mouse sedang tidur; gerakkan mouse untuk membangunkannya.".into());
            });
            return;
        }
        let bat = self.battery(cx);
        let set = self.read_settings();
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        cx.update(|s| {
            if bat.is_some() {
                s.battery = bat;
            }
            match set {
                Ok(set) => {
                    s.settings = Some(set);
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
        self.battery(cx)
    }

    /// Battery tick: the DPI button is not heard, so the settings are read again now and then.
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

    /// Drains the interface (notices an unplugged mouse); a sleep / wake report (`FB 0A`) makes the settings be read
    /// again.
    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        let mut woke = false;
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => woke |= n >= 2 && buf[0] == EVENT && buf[1] == 0x0A,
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
        if woke {
            self.reread(cx);
        }
    }

    /// Read the mouse, write the table and / or sensor block where `new` differs from that read, read back; on a
    /// mismatch the blocks as read go back.
    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        let (t, s) = self.read().map_err(|e| format!("baca setting gagal: {e}"))?;
        let caps = self.model.caps;
        let cur = settings_of(caps, &t, &s);
        fill_stages(&cur, &mut new, |i| (code(&t, i) <= CODE_MAX).then(|| (code(&t, i) + 1) * DPI_STEP));
        check_settings(caps, caps.dpi_max, &new, &cur)?;
        let (wt, ws) = (plan_table(&t, &cur, &new), plan_sensor(&s, &cur, &new));
        if wt == t && ws == s {
            return Ok(());
        }
        let mut sent = Ok(());
        if wt != t {
            sent = self.xfer(&table_frame(&wt)).map(|_| ());
        }
        if ws != s && sent.is_ok() {
            sent = self.xfer(&sensor_frame(&ws)).map(|_| ());
        }
        let res = self.confirm(&new, &cur);
        let ok = sent.is_ok() && matches!(&res, Ok((_, a)) if read_back_ok(a, &new, &cur));
        let mut shown = res.as_ref().ok().map(|(_, a)| a.clone());
        if !ok {
            // put back the blocks as they were read
            if let Ok(((at, asen), _)) = &res {
                if *at != t {
                    let _ = self.xfer(&table_frame(&t));
                }
                if *asen != s {
                    let _ = self.xfer(&sensor_frame(&s));
                }
            }
            shown = self.confirm(&cur, &cur).ok().map(|(_, a)| a);
        }
        cx.update(|st| {
            if shown.is_some() {
                st.settings = shown;
            }
            st.responding = true;
            st.error = None;
        });
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        match (ok, sent, res) {
            (true, _, _) => Ok(()),
            (false, Err(e), _) => Err(format!("tulis setting gagal: {e}")),
            (false, _, Ok(_)) => Err("read-back tidak cocok dengan yang ditulis; setting lama dipasang lagi".into()),
            (false, _, Err(e)) => Err(format!("read-back gagal: {e}")),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::hyperx::tests::{cx, hex};
    use super::*;

    /// A 63-byte payload behind report `id`, as ReadFile returns it.
    fn report(id: u8, at: &[u8]) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = id;
        r[1..1 + at.len()].copy_from_slice(at);
        r
    }

    fn ack_report(cmd: u8, sub: u8, status: u8) -> Vec<u8> {
        let mut p = vec![0x01, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        p.extend([cmd, sub, status]);
        report(ACK, &p)
    }

    /// The OpenMouse test's Haste 2 S: slot 1 writes change the live values, slot 0 writes are ignored.
    pub struct Sim {
        pub table: [u8; TABLE_LEN],
        pub sensor: [u8; SENSOR_LEN],
        pub sent: Vec<Vec<u8>>,
        /// Report IDs whose writes are ACKed but not applied.
        pub ignore: Vec<u8>,
        /// Report IDs whose writes are rejected (ACK status 1).
        pub reject: Vec<u8>,
        pub pid: u16,
    }

    impl Sim {
        pub fn new() -> Sim {
            // `createFakeHaste2S`: 1000 Hz, 4 stages, active slot 1: 400 / 800 / 1600 / 3200 (+ 50 disabled)
            let t = [
                0x08, 0x0F, 0x01, 0x07, 0x00, 0xFF, 0x00, 0x00, 0x0F, 0x00, 0x00, 0x00, 0xFF, 0x1F, 0x00, 0xFF, 0xFF, 0x00, 0x3F,
                0x00, 0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00, 0xFF,
            ];
            Sim { table: t, sensor: [0; SENSOR_LEN], sent: Vec::new(), ignore: Vec::new(), reject: Vec::new(), pid: 0x0BB8 }
        }

        /// The reply to `f`, or for a write its ACK.
        pub fn xfer(&mut self, f: &[u8]) -> Option<Vec<u8>> {
            self.sent.push(f.to_vec());
            match f {
                [0x10, 0x01] => {
                    let mut p = vec![0u8; 63];
                    p[0] = 0x01;
                    p[30] = 0x01;
                    p[34..48].copy_from_slice(&[0xF0, 0x03, 0xB8, 0x0D, 0xB8, 0x0C, 0xB8, 0x0B, 0x01, 0x41, 0xB8, 0x0A, 0x01, 0x11]);
                    let pid = self.pid.to_le_bytes();
                    p[40..42].copy_from_slice(&pid);
                    Some(report(0x11, &p))
                }
                [0x52, 0x01] => Some(report(0x53, &[0x01, 0x01])),
                [0x50, 0x02] => Some(report(0x51, &[0x02, 0x2F, 0x00, 0x1C, 0x00, 0xE8, 0x0E, 0x01, 0x01, 0x0A])),
                [0x32, 0x02, 0x00] => Some(report(0x33, &[[0x02].as_slice(), &self.table].concat())),
                [0x36, 0x02, 0x00] => Some(report(0x37, &[[0x02].as_slice(), &self.sensor].concat())),
                [id, 0x01, 0x01, 0x00, rest @ ..] => {
                    if self.reject.contains(id) {
                        return Some(ack_report(*id, 0x01, 1));
                    }
                    if !self.ignore.contains(id) {
                        match id {
                            0x32 => self.table.copy_from_slice(rest),
                            0x36 => self.sensor.copy_from_slice(rest),
                            _ => {}
                        }
                    }
                    Some(ack_report(*id, 0x01, 0))
                }
                _ => None,
            }
        }
    }

    fn sim_mouse(model: &'static Model, sim: Sim) -> (HyperXUniversal, Ctx) {
        let mut d = HyperXUniversal::new(model);
        d.sim = Some(sim);
        d.pid = Some(0x0BB8);
        d.dongle = true;
        let cx = cx();
        d.read_all(&cx);
        d.sim.as_mut().unwrap().sent.clear();
        (d, cx)
    }

    fn sent(d: &mut HyperXUniversal) -> Vec<String> {
        std::mem::take(&mut d.sim.as_mut().unwrap().sent).iter().map(|f| hex(f)).collect()
    }

    /// OpenMouse `universal-hid.test.ts` vectors: DPI table round trip, sensor encode, ACK match, device info, battery.
    #[test]
    fn codecs_match_openmouse() {
        let raw = report(
            0x33,
            &[
                0x02, 0x08, 0x0F, 0x02, 0x07, 0x00, 0xFF, 0x00, 0x00, 0x0F, 0x00, 0x00, 0x00, 0xFF, 0x1F, 0x00, 0xFF, 0xFF, 0x00, 0x3F,
                0x00, 0x00, 0xFF, 0x00, 0x7F, 0x00, 0xFF, 0x00, 0xFF,
            ],
        );
        let t = parse_table(&raw).unwrap();
        let s = settings_of(&CAPS_HASTE2S, &t, &[0; 5]);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, &s.dpi[..4]), (4, 4, 3, &[400, 800, 1600, 3200][..]));
        assert_eq!((code(&t, 4) + 1) * DPI_STEP, 6400, "trailing slot kept");
        // re-encoded unchanged to slot 1: 32 01 01 00 08 0F 02 ...
        let f = table_frame(&plan_table(&t, &s, &s));
        assert_eq!(hex(&f[..7]), "32 01 01 00 08 0F 02");
        assert_eq!(&f[4..], &raw[2..30]);
        // sensor: snap on, -10 degrees on, 2 mm, motion sync on -> `36 01 01 00 01 F6 01 02 01`
        let sen = parse_sensor(&report(0x37, &[0x02, 0x01, 0xF6, 0x01, 0x02, 0x01])).unwrap();
        assert_eq!(hex(&sensor_frame(&sen)), "36 01 01 00 01 F6 01 02 01");
        let x = settings_of(&CAPS_HASTE2S, &t, &sen).extras;
        assert_eq!((x["angle_snap"], x["angle_tune"] as i16, x["lod"], x["motion_sync"]), (1, -10, 2, 1));
        assert!(!settings_of(&CAPS_HASTE2W, &t, &sen).extras.contains_key("motion_sync"));
        // lift-off 1 / 3 rejected (`0x01` and `0x03` are refused by the firmware)
        assert!(parse_sensor(&report(0x37, &[0x02, 0, 0, 0, 0x01, 0])).is_none());
        // ACK for the request id or the reply id
        assert_eq!(ack(&[0x32, 0x01], &ack_report(0x32, 0x01, 0)), Some(0));
        assert_eq!(ack(&[0x32, 0x01], &ack_report(0x33, 0x01, 1)), Some(1));
        assert_eq!(ack(&[0x32, 0x01], &ack_report(0x40, 0x01, 0)), None);
        // device info of the Haste 2 S receiver
        let mut d = Sim::new();
        let info = parse_info(&d.xfer(&INFO).unwrap()).unwrap();
        assert_eq!(info.vid, VID);
        assert_eq!(info.pids, [0x0DB8, 0x0CB8, 0x0BB8, 0x0AB8]);
        assert_eq!((info.receiver_fw.as_deref(), info.mouse_fw.as_deref()), (Some("4.1.0.1"), Some("1.1.0.1")));
        // the real Haste 2 S battery packet: 51 02 2f 00 1c 00 e8 0e 01 01 0a -> 47 %, not charging
        assert_eq!(parse_battery(&d.xfer(&BATTERY).unwrap()), Some(Battery { percent: Some(47), charging: false, ..Battery::now() }));
        assert_eq!(parse_connection(&report(0x53, &[0x01, 0x00])), Some(false));
    }

    #[test]
    fn whitelist() {
        let t = Sim::new().table;
        let mut fast = t;
        fast[0] = 0x04; // 2000 Hz
        let mut eight = t;
        eight[0] = 0x01; // 8000 Hz
        let mut big = t;
        big[3..5].copy_from_slice(&520u16.to_le_bytes()); // 26050 DPI
        let mut off = t;
        off[2] = 4; // active slot not enabled
        for f in [
            table_frame(&fast),
            table_frame(&eight),
            table_frame(&big),
            table_frame(&off),
            [&[0x32, 0x01, 0x00, 0x00][..], &t[..]].concat(), // slot 0
            vec![0x20, 0x05, 0x01, 0x00, 0x01],              // key reset
            vec![0x20, 0x01, 0x01, 0x00, 1, 1, 1],
            vec![0x40, 0x01, 0x01, 0x00, 0xFF],
            vec![0x42, 0x02, 0x01, 0x00, 0x01],
            vec![0x50, 0x01, 0x0A, 0x01],
            vec![0x36, 0x01, 0x01, 0x00, 0, 0, 0, 1, 0], // lift-off 1
            vec![0x36, 0x01, 0x01, 0x00, 0, 31, 1, 0, 0], // 31 degrees
            vec![0x20, 0x03, 0x00, 0x01],
        ] {
            assert!(!allowed(&f, true), "{}", hex(&f));
        }
        assert!(allowed(&table_frame(&t), false));
        assert!(allowed(&sensor_frame(&[1, 0xE2, 1, 2, 0]), false)); // -30 degrees
        assert!(!allowed(&sensor_frame(&[0, 0, 0, 0, 1]), false), "motion sync only where the model has it");
        assert!(allowed(&sensor_frame(&[0, 0, 0, 0, 1]), true));
        let mut d = HyperXUniversal::new(&HASTE2W);
        d.sim = Some(Sim::new());
        assert!(d.xfer(&table_frame(&fast)).is_err());
        assert!(d.sim.as_ref().unwrap().sent.is_empty(), "refused before it is sent");
        assert!(!CAPS_HASTE2S.rates_hz.iter().any(|&r| r >= 2000));
    }

    #[test]
    fn apply_writes_one_block_and_reads_back() {
        let (mut d, cx) = sim_mouse(&HASTE2S, Sim::new());
        let cur = cx.state().settings.unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx), (4, 2, 4));
        assert_eq!(cx.state().battery, Some(Battery { percent: Some(47), charging: false, ..Battery::now() }));
        assert_eq!(d.apply_settings(&cx, cur.clone()), Ok(()));
        assert_eq!(sent(&mut d), ["32 02 00", "36 02 00"], "nothing written");
        // 500 Hz, stage 4 -> 2000, stage 1 active: one table write, stage colours as read
        let mut n = cur.clone();
        n.rate_idx = 3;
        n.dpi[3] = 2000;
        n.active_stage = 1;
        assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
        let log = sent(&mut d);
        assert_eq!(log.len(), 5);
        assert!(log[2].starts_with("32 01 01 00 10 0F 00 07 00 FF 00 00"), "{}", log[2]);
        assert!(log[2].contains("27 00 00 FF 00"), "2000 DPI = code 39: {}", log[2]);
        assert_eq!(cx.state().settings.unwrap(), n);
        // lift-off 2 mm and -10 degrees: one sensor write
        let mut m = n.clone();
        m.extras.insert("lod".into(), 2);
        m.extras.insert("angle_tune".into(), -10i16 as u16);
        assert_eq!(d.apply_settings(&cx, m.clone()), Ok(()));
        assert_eq!(sent(&mut d)[2], "36 01 01 00 00 F6 01 02 00");
        assert_eq!(cx.state().settings.unwrap(), m);
        // 2 stages: a contiguous mask, active stays inside it
        let mut k = m.clone();
        k.dpi_count = 2;
        k.dpi[2..].fill(0);
        assert_eq!(d.apply_settings(&cx, k), Ok(()));
        assert!(sent(&mut d)[2].starts_with("32 01 01 00 10 03 00"));
        // outside the caps: nothing written
        let mut bad = cx.state().settings.unwrap();
        bad.dpi[0] = 26050;
        assert!(d.apply_settings(&cx, bad).is_err());
        assert_eq!(sent(&mut d).len(), 2);
    }

    /// The table is taken, the sensor ACKed but not applied: the read-back differs and the old table goes back.
    #[test]
    fn mismatch_rolls_back() {
        let mut sim = Sim::new();
        sim.ignore = vec![0x36];
        let (mut d, cx) = sim_mouse(&HASTE2S, sim);
        let cur = cx.state().settings.unwrap();
        let old = d.sim.as_ref().unwrap().table;
        let mut n = cur.clone();
        n.dpi[0] = 1000;
        n.extras.insert("lod".into(), 2);
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("read-back"));
        assert!(sent(&mut d).contains(&hex(&table_frame(&old))), "old table written back");
        assert_eq!(d.sim.as_ref().unwrap().table, old);
        assert_eq!(cx.state().settings.unwrap(), cur);
        // a rejected write (ACK status 1): error, the mouse keeps its values
        let mut sim = Sim::new();
        sim.reject = vec![0x32];
        let (mut d, cx) = sim_mouse(&HASTE2S, sim);
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 1;
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("menolak"));
        assert_eq!(d.sim.as_ref().unwrap().table, old);
    }

    /// Family identify: device info with HP's VID that lists this very PID; reads only.
    #[test]
    fn family_identify() {
        let mut d = HyperXUniversal::new(&FAMILY);
        d.sim = Some(Sim::new());
        assert!(d.identify(0x0BB8).is_some());
        assert!(d.identify(0x0EB8).is_none(), "PID not in the device's own list");
        let mut s = Sim::new();
        s.table[0] = 0; // anything; info must still match
        d.sim = Some(s);
        d.sim.as_mut().unwrap().pid = 0x1234;
        assert!(d.identify(0x1234).is_some());
        assert!(sent(&mut d).iter().all(|f| f == "10 01"));
        assert_eq!(FAMILY.family, &[(VID, PAGE_UNIVERSAL)]);
        assert!(HASTE2S.family.is_empty() && HASTE2W.family.is_empty());
        assert!(!CAPS_FAMILY.verified && CAPS_FAMILY.usb_ids.is_empty() && !CAPS_FAMILY.buttons);
        assert_eq!(CAPS_FAMILY.extras.iter().map(|x| x.key).collect::<Vec<_>>(), ["lod"]);
        // another answer than device info (a wrong report, a wrong vendor) is not this protocol
        assert!(parse_info(&report(0x11, &[0x02])).is_none());
        let mut p = vec![0u8; 63];
        p[0] = 1;
        p[34] = 0x6D;
        p[35] = 0x04;
        assert_eq!(parse_info(&report(0x11, &p)).map(|i| i.vid), Some(0x046D));
    }

    /// The legacy and universal drivers never claim the same id, and their families never the same (VID, page).
    #[test]
    fn disjoint_from_legacy() {
        use super::super::hyperx;
        for c in [&CAPS_HASTE2S, &CAPS_HASTE2W] {
            assert!(c.usb_ids.iter().all(|id| !hyperx::CAPS_HASTE.usb_ids.contains(id)));
        }
        assert!(FAMILY.family.iter().all(|f| !hyperx::FAMILY.family.contains(f)));
    }
}
