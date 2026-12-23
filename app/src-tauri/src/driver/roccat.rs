// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/roccat/index.ts, src/drivers/roccat/hid.ts
//! ROCCAT Kone Pro Air (VID 1E7D, now Turtle Beach): Stellar Wireless dongle 2C8E (vendor collection 0xFF00 / 1 on
//! interface 2) and the mouse on its cable 2C92 (0xFF13 / 1 on interface 1). Details and sources:
//! docs/roccat-protocol.md.
//!
//! Unnumbered 64-byte output reports `<op> <cmd> <payload length> <block or 00> <payload>`, op 90 = read, 10 = write,
//! answered on the same interface's input stream (matched by their first two bytes). Writes are answered
//! `<op> <cmd> 03 00 ec ac` (accepted) or `ec fa <code>` (refused; 0d = the mouse sleeps, the dongle answers for it).
//!
//! Settings live in five onboard profiles; this driver reads and writes only the one the mouse uses. A write is
//! OpenMouse's write path: read the profile table and block 0 (sensor and DPI), patch only the fields Wispmouse knows,
//! write the profile's table entry as read and then block 0, read block 0 back; a block that reads back different is
//! written back as it was. The mouse stores a write at once (no separate save), so nothing is volatile.
//!
//! Sent, and only after the whitelist (`allowed`) passes: the bare `90 00` sync, the info read `90 00 04 00 18 25 51 32`,
//! the profile table read `90 11`, the battery read `90 0a`, the table entry write `10 11`, the block 0 write
//! `10 50 14 00` and the profile switch `10 03`. Never: the profile select `10 13` (only the active profile is touched),
//! block 1 (lighting), block 4 `10 50 18 04` (the Easy-Shift button layer), firmware, pairing or anything else.
//!
//! A ROCCAT device whose USB id no driver lists, with a collection on 0xFF00 or 0xFF13, gets only the sync and the info
//! read first (`Driver::family`). It is opened only when the answer is a Kone Pro Air style info answer, and then only
//! with the basic caps (`CAPS_BASIC`).

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

pub const VID: u16 = 0x1E7D;
pub const PID_DONGLE: u16 = 0x2C8E;
pub const PID_CABLE: u16 = 0x2C92;
const PAGE_DONGLE: u16 = 0xFF00;
const PAGE_CABLE: u16 = 0xFF13;
const USAGE: u16 = 0x0001;
/// (vendor, usage page) pairs of this protocol: the two vendor collections it is proven on.
const FAMILY: &[(u16, u16)] = &[(VID, PAGE_DONGLE), (VID, PAGE_CABLE)];
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";
const MODE_OTHER: &str = "USB";

/// Payload size of every frame (report ID 0 comes on top).
pub const LEN: usize = 64;
const OP_READ: u8 = 0x90;
const OP_WRITE: u8 = 0x10;
const C_INFO: u8 = 0x00;
const C_ACTIVATE: u8 = 0x03;
const C_BATTERY: u8 = 0x0A;
const C_TABLE: u8 = 0x11;
const C_BLOCK: u8 = 0x50;
/// Payload the vendor software sends with the info read; without it the mouse answers error 03.
const INFO_KEY: [u8; 4] = [0x18, 0x25, 0x51, 0x32];

const PROFILES: u8 = 5;
const ENTRY_LEN: usize = 5;
pub const SENSOR_LEN: usize = 20;
const STAGES: usize = 5;
const UNIT: u16 = 50;
const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 19000;
const DEBOUNCE_MAX: u8 = 10;
/// Lift-off byte: 06 low, 07 high, 08 set by the lift-off calibration (shown as "?", kept, never written by us).
const LOD_LOW: u8 = 0x06;
const LOD_HIGH: u8 = 0x07;
const LOD_CALIBRATED: u8 = 0x08;
/// Polling byte: 00 = 1000 Hz .. 03 = 125 Hz, so code = 4 - rate_idx.
const RATES: [u16; 4] = [125, 250, 500, 1000];

// block 0 (sensor and DPI)
const S_PROFILE: usize = 0;
const S_POLL: usize = 1;
const S_ANGLE: usize = 2;
const S_ACTIVE: usize = 3;
const S_STAGES: usize = 4;
const S_LOD: usize = 14;
/// AUTO flag per stage; cleared for a stage that is switched off, as the vendor software does.
const S_AUTO: usize = 15;
/// Unknown; reads can have bit 7 set, the vendor software writes it cleared.
const S_FLAGS: usize = 16;
const S_DEBOUNCE: usize = 19;

// the `90 00` info answer
const I_LEN: u8 = 0x26;
const I_MOUSE_FW: usize = 5;
const I_SENSOR: usize = 10;
const I_DONGLE_FW: usize = 30;
const I_DEBOUNCE: usize = 41;
/// Payload length of the dongle's info answer while the mouse sleeps (then zeros).
const I_ASLEEP_LEN: u8 = 0x39;

const PAYLOAD: usize = 4;
const ST_MARK: u8 = 0xEC;
const ST_OK: u8 = 0xAC;
const ST_REFUSED: u8 = 0xFA;
/// Error code of the bare `90 00`, and of a sleeping mouse.
const ERR_SYNC: u8 = 0x03;
const ERR_ASLEEP: u8 = 0x0D;

const REPLY_WAIT: Duration = Duration::from_millis(500);
/// An unanswered request is sent again this often; every request reads or sets an absolute value.
const RETRIES: u32 = 2;
/// Pause after every write (the vendor software leaves 60-90 ms, OpenMouse 40).
const WRITE_SETTLE: Duration = Duration::from_millis(40);
/// The DPI button is not heard, so the settings are read again at most this often (battery tick).
const REFRESH_EVERY: Duration = Duration::from_secs(30);

pub const ASLEEP: &str = "Mouse tidak menjawab (tidur, mati atau di luar jangkauan). Gerakkan mouse lalu coba lagi.";

// ---------- caps ----------

const LOD: &[(u16, &str)] = &[(LOD_LOW as u16, "Rendah"), (LOD_HIGH as u16, "Tinggi")];
const X_LOD: Extra = Extra { key: "lod", label: "Lift-off distance", options: LOD };
static EXTRAS: [Extra; 2] = [X_LOD, Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE }];
static BASIC_EXTRAS: [Extra; 1] = [X_LOD];

const BASE: Caps = Caps {
    id: "roccat-kone-pro-air",
    name: "ROCCAT Kone Pro Air",
    models: &["ROCCAT Kone Pro Air"],
    // OpenMouse hardware pass on both ids (dongle and cable, mouse FW 4.32 / dongle 4.19)
    verified: true,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: UNIT,
    rates_hz: &RATES,
    debounce_max: DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    onboard: Onboard { stages_editable: true, profiles: PROFILES, ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[(VID, PID_DONGLE), (VID, PID_CABLE)],
};

pub static CAPS: Caps = Caps { extras: &EXTRAS, ..BASE };

/// A ROCCAT mouse that answered the Kone Pro Air info read but whose id is not listed: DPI (capped at 16000, below the
/// Pro Air's 19000, since its sensor is unknown), polling, lift-off and debounce of the active profile only.
pub static CAPS_BASIC: Caps = Caps {
    id: "roccat-basic",
    name: "Mouse ROCCAT",
    models: &[],
    verified: false,
    dpi_max: 16000,
    battery: false,
    extras: &BASIC_EXTRAS,
    onboard: super::NO_ONBOARD,
    usb_ids: &[],
    ..BASE
};

// ---------- frames ----------

fn frame(head: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[..head.len()].copy_from_slice(head);
    f
}

fn request(op: u8, cmd: u8, block: u8, payload: &[u8]) -> [u8; LEN] {
    let mut f = frame(&[op, cmd, payload.len() as u8, block]);
    f[PAYLOAD..PAYLOAD + payload.len()].copy_from_slice(payload);
    f
}

/// The bare `90 00` sent once after opening; answered `ec fa 03`, which syncs the stream.
pub fn sync_req() -> [u8; LEN] {
    frame(&[OP_READ, C_INFO])
}

/// Device info plus block 0 of the selected (= active) profile.
pub fn info_req() -> [u8; LEN] {
    request(OP_READ, C_INFO, 0, &INFO_KEY)
}

/// The profile table: five entries of five bytes.
pub fn table_req() -> [u8; LEN] {
    frame(&[OP_READ, C_TABLE])
}

pub fn battery_req() -> [u8; LEN] {
    frame(&[OP_READ, C_BATTERY])
}

/// Makes profile `p` (1-5) the one the mouse uses.
pub fn activate_req(p: u8) -> [u8; LEN] {
    request(OP_WRITE, C_ACTIVATE, 0, &[p])
}

/// Entry `p` of the profile table, written as read before block 0 (as the vendor software does).
pub fn entry_write(p: u8, entry: &[u8; ENTRY_LEN]) -> [u8; LEN] {
    let mut d = [0u8; 1 + ENTRY_LEN];
    d[0] = p;
    d[1..].copy_from_slice(entry);
    request(OP_WRITE, C_TABLE, 0, &d)
}

/// Block 0 as it is written: bit 7 of byte 16 cleared.
pub fn write_bytes(raw: &[u8; SENSOR_LEN]) -> [u8; SENSOR_LEN] {
    let mut b = *raw;
    b[S_FLAGS] &= 0x7F;
    b
}

/// Writes block 0; its byte 0 names the profile it goes to.
pub fn sensor_write(raw: &[u8; SENSOR_LEN]) -> [u8; LEN] {
    request(OP_WRITE, C_BLOCK, 0, &write_bytes(raw))
}

fn units(b: &[u8], stage: usize) -> u16 {
    u16::from_le_bytes([b[S_STAGES + stage * 2], b[S_STAGES + stage * 2 + 1]])
}

/// A block 0 the whitelist lets through: every field inside what the codec writes, the stage in use switched on.
fn sensor_ok(b: &[u8]) -> bool {
    let max = DPI_MAX / UNIT;
    (1..=PROFILES).contains(&b[S_PROFILE])
        && b[S_POLL] <= 3
        && b[S_ANGLE] <= 1
        && (b[S_ACTIVE] as usize) < STAGES
        && (0..STAGES).all(|s| units(b, s) <= max)
        && units(b, b[S_ACTIVE] as usize) != 0
        && (LOD_LOW..=LOD_CALIBRATED).contains(&b[S_LOD])
        && b[S_FLAGS] & 0x80 == 0
        && b[S_DEBOUNCE] <= DEBOUNCE_MAX
}

/// The only frames this driver may send. Checked right before every write.
pub fn allowed(f: &[u8]) -> bool {
    if f.len() != LEN {
        return false;
    }
    let zero_from = |i: usize| f[i..].iter().all(|&b| b == 0);
    match (f[0], f[1]) {
        (OP_READ, C_INFO) if f[2] == 0 => zero_from(2),
        (OP_READ, C_INFO) => f[2..4] == [4, 0] && f[4..8] == INFO_KEY && zero_from(8),
        (OP_READ, C_TABLE) | (OP_READ, C_BATTERY) => zero_from(2),
        (OP_WRITE, C_ACTIVATE) => f[2..4] == [1, 0] && (1..=PROFILES).contains(&f[4]) && zero_from(5),
        // a slot in use (byte 0 set), as read
        (OP_WRITE, C_TABLE) => f[2..4] == [6, 0] && (1..=PROFILES).contains(&f[4]) && f[5] != 0 && zero_from(10),
        // block 0 only: never block 1 (lighting) or 4 (Easy-Shift buttons)
        (OP_WRITE, C_BLOCK) => f[2..4] == [SENSOR_LEN as u8, 0] && sensor_ok(&f[4..24]) && zero_from(24),
        _ => false,
    }
}

// ---------- replies ----------

pub fn is_reply_to(req: &[u8], r: &[u8]) -> bool {
    r.len() >= 2 && r[0] == req[0] && r[1] == req[1]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Accepted,
    Refused(u8),
}

/// The outcome of a status frame `<op> <cmd> 03 00 ec <ac | fa code>`, None for any other frame.
pub fn status(r: &[u8]) -> Option<Status> {
    if r.len() < 7 || r[2] != 3 || r[3] != 0 || r[4] != ST_MARK {
        return None;
    }
    match r[5] {
        ST_OK => Some(Status::Accepted),
        ST_REFUSED => Some(Status::Refused(r[6])),
        _ => None,
    }
}

/// `r` answers `req`. A late answer to the sync has the info read's header: it is skipped for the info read.
pub fn answers(req: &[u8], r: &[u8]) -> bool {
    if !is_reply_to(req, r) {
        return false;
    }
    let info = req[1] == C_INFO && req[2] != 0;
    !(info && status(r) == Some(Status::Refused(ERR_SYNC)))
}

fn data_reply(r: &[u8], cmd: u8, len: u8) -> bool {
    r.len() >= PAYLOAD + len as usize && r[0] == OP_READ && r[1] == cmd && r[2] == len && r[3] == 0
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    /// "4.32"
    pub mouse_fw: String,
    /// None over the cable.
    pub dongle_fw: Option<String>,
    /// Block 0 of the selected profile.
    pub sensor: [u8; SENSOR_LEN],
}

fn version(major: u8, minor: u8) -> String {
    format!("{major}.{minor:02}")
}

/// The info answer, None for any other frame (also the dongle's answer for a sleeping mouse).
pub fn parse_info(r: &[u8]) -> Option<Info> {
    if !data_reply(r, C_INFO, I_LEN) || r.len() <= I_DEBOUNCE {
        return None;
    }
    // block 0 bytes 0-18 sit at 10-28, byte 19 (debounce) only at 41
    let mut sensor = [0u8; SENSOR_LEN];
    sensor[..SENSOR_LEN - 1].copy_from_slice(&r[I_SENSOR..I_SENSOR + SENSOR_LEN - 1]);
    sensor[S_DEBOUNCE] = r[I_DEBOUNCE];
    let (dm, dn) = (r[I_DONGLE_FW], r[I_DONGLE_FW + 1]);
    Some(Info {
        mouse_fw: version(r[I_MOUSE_FW], r[I_MOUSE_FW + 1]),
        dongle_fw: (dm != 0 || dn != 0).then(|| version(dm, dn)),
        sensor,
    })
}

/// The dongle's info answer while the mouse sleeps or is off: `90 00 39 00` and zeros.
pub fn is_asleep_info(r: &[u8]) -> bool {
    r.len() >= 4 && r[0] == OP_READ && r[1] == C_INFO && r[2] == I_ASLEEP_LEN && r[3] == 0
}

/// The five profile table entries; byte 0 set = slot in use.
pub fn parse_table(r: &[u8]) -> Option<[[u8; ENTRY_LEN]; PROFILES as usize]> {
    if !data_reply(r, C_TABLE, (ENTRY_LEN * PROFILES as usize) as u8) {
        return None;
    }
    let mut t = [[0u8; ENTRY_LEN]; PROFILES as usize];
    for (i, e) in t.iter_mut().enumerate() {
        e.copy_from_slice(&r[PAYLOAD + i * ENTRY_LEN..PAYLOAD + (i + 1) * ENTRY_LEN]);
    }
    Some(t)
}

/// `90 0a 04 00`: percent at 10 (above 100 = unknown), 01 at 6 while charging. A sleeping mouse answers an error.
pub fn parse_battery(r: &[u8]) -> Option<Battery> {
    if !data_reply(r, C_BATTERY, 4) || r.len() <= 10 {
        return None;
    }
    Some(Battery { percent: (r[10] <= 100).then_some(r[10]), charging: r[6] == 1, ..Battery::now() })
}

// ---------- settings <-> block 0 ----------

/// Stage slots that are switched on (DPI not 0), in slot order: stage i of the window is slot `enabled[i]`.
fn enabled(b: &[u8; SENSOR_LEN]) -> Vec<usize> {
    (0..STAGES).filter(|&s| units(b, s) != 0).collect()
}

/// Block 0 as Settings. Extras are only those `caps` has; a lift-off of 08 (calibrated) is left out ("?").
pub fn settings_of(b: &[u8; SENSOR_LEN], caps: &Caps) -> Result<Settings, String> {
    let on = enabled(b);
    if on.is_empty() {
        return Err("profil aktif di mouse belum berisi stage DPI".into());
    }
    if on.iter().any(|&s| units(b, s) > DPI_MAX / UNIT) {
        return Err("DPI di mouse di luar jangkauan".into());
    }
    if b[S_POLL] > 3 {
        return Err(format!("kode polling {:02X} tidak dikenal", b[S_POLL]));
    }
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, &s) in on.iter().enumerate() {
        dpi[i] = units(b, s) * UNIT;
    }
    let mut extras = std::collections::BTreeMap::new();
    let has = |k: &str| caps.extras.iter().any(|x| x.key == k);
    if has("lod") && matches!(b[S_LOD], LOD_LOW | LOD_HIGH) {
        extras.insert("lod".to_string(), b[S_LOD] as u16);
    }
    if has("angle_snap") && b[S_ANGLE] <= 1 {
        extras.insert("angle_snap".to_string(), b[S_ANGLE] as u16);
    }
    Ok(Settings {
        rate_idx: 4 - b[S_POLL],
        dpi_count: on.len() as u8,
        // a stage in use that is switched off (odd stored state): shown as stage 1, kept unless the stages change
        active_stage: on.iter().position(|&s| s == b[S_ACTIVE] as usize).map_or(1, |p| p as u8 + 1),
        dpi,
        scroll_reversed: false,
        debounce_ms: b[S_DEBOUNCE],
        extras,
    })
}

/// Block 0 (as written) that turns `cur` (read from `raw`) into `new`; unknown bytes stay as read.
/// Same stage count: the stages go into the slots switched on now. Another count: stages 1..n go into slots 1..n and
/// the other slots are switched off (DPI 0, AUTO flag cleared).
pub fn plan(raw: &[u8; SENSOR_LEN], cur: &Settings, new: &Settings) -> Result<[u8; SENSOR_LEN], String> {
    let mut b = *raw;
    let n = new.dpi_count as usize;
    if !(1..=STAGES).contains(&n) {
        return Err(format!("jumlah stage DPI harus 1..{STAGES}"));
    }
    let changed = new.dpi_count != cur.dpi_count || new.active_stage != cur.active_stage || new.dpi[..n] != cur.dpi[..n];
    if changed {
        let on = enabled(raw);
        let slots: Vec<usize> = if n == on.len() { on } else { (0..n).collect() };
        for (i, &s) in slots.iter().enumerate() {
            let d = new.dpi[i];
            if !(DPI_MIN..=DPI_MAX).contains(&d) || d % UNIT != 0 {
                return Err(format!("DPI stage {} harus {DPI_MIN}..{DPI_MAX} kelipatan {UNIT}", i + 1));
            }
            b[S_STAGES + s * 2..S_STAGES + s * 2 + 2].copy_from_slice(&(d / UNIT).to_le_bytes());
        }
        for s in (0..STAGES).filter(|s| !slots.contains(s)) {
            b[S_STAGES + s * 2] = 0;
            b[S_STAGES + s * 2 + 1] = 0;
            b[S_AUTO] &= !(1 << s);
        }
        let a = new.active_stage as usize;
        if !(1..=n).contains(&a) {
            return Err(format!("stage aktif harus 1..{n}"));
        }
        b[S_ACTIVE] = slots[a - 1] as u8;
    }
    if new.rate_idx != cur.rate_idx {
        if !(1..=RATES.len() as u8).contains(&new.rate_idx) {
            return Err("polling rate tidak valid".into());
        }
        b[S_POLL] = 4 - new.rate_idx;
    }
    if let Some(&v) = new.extras.get("lod").filter(|v| cur.extras.get("lod") != Some(v)) {
        if v != LOD_LOW as u16 && v != LOD_HIGH as u16 {
            return Err("lift-off distance tidak valid".into());
        }
        b[S_LOD] = v as u8;
    }
    if let Some(&v) = new.extras.get("angle_snap").filter(|v| cur.extras.get("angle_snap") != Some(v)) {
        if v > 1 {
            return Err("angle snapping tidak valid".into());
        }
        b[S_ANGLE] = v as u8;
    }
    if new.debounce_ms != cur.debounce_ms {
        if new.debounce_ms > DEBOUNCE_MAX {
            return Err(format!("debounce maksimal {DEBOUNCE_MAX} ms"));
        }
        b[S_DEBOUNCE] = new.debounce_ms;
    }
    Ok(write_bytes(&b))
}

// ---------- transport ----------

/// Why a command did not go through: `refused` = the mouse said no, so nothing was changed.
struct Fail {
    refused: bool,
    msg: String,
}

/// Throws input reports away (button reports the mouse sends on its own, late answers).
fn drain(dev: &mut hid::Device) -> Result<(), String> {
    let mut buf = [0u8; LEN + 1];
    for _ in 0..256 {
        if dev.read_timeout(&mut buf, 0)? == 0 {
            break;
        }
    }
    Ok(())
}

/// Reads input reports until one answers `req` (report ID byte dropped) or REPLY_WAIT runs out.
fn wait_reply(dev: &mut hid::Device, req: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let mut buf = [0u8; LEN + 1];
    let end = Instant::now() + REPLY_WAIT;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
        if n == 0 {
            break;
        }
        // Windows puts the report ID (0) first
        if n > 1 && answers(req, &buf[1..n]) {
            return Ok(Some(buf[1..n].to_vec()));
        }
    }
    Ok(None)
}

// ---------- driver ----------

pub struct Roccat {
    dev: Option<hid::Device>,
    pid: Option<u16>,
    /// The open id is listed (false = came in by `FAMILY`: basic caps).
    known: bool,
    /// ROCCAT PIDs plugged in when we connected.
    present: Vec<u16>,
    synced: bool,
    next_refresh: Instant,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Roccat {
    fn default() -> Self {
        Roccat {
            dev: None,
            pid: None,
            known: true,
            present: Vec::new(),
            synced: false,
            next_refresh: Instant::now(),
            #[cfg(test)]
            sim: None,
        }
    }
}

impl Roccat {
    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    /// Sends one whitelisted frame and returns the reply that answers it.
    fn xfer(&mut self, f: &[u8; LEN]) -> Result<Vec<u8>, String> {
        if !allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist ROCCAT", &f[..8]));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.xfer(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let write = f[0] == OP_WRITE;
        for attempt in 0..=RETRIES {
            drain(dev)?;
            dev.write_report(0, f)?;
            let r = wait_reply(dev, f)?;
            if write {
                sleep(WRITE_SETTLE);
            }
            if let Some(r) = r {
                if write && attempt > 0 {
                    // status replies carry no block number: let a late answer to the first send go now
                    sleep(REPLY_WAIT);
                    drain(dev)?;
                }
                return Ok(r);
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// A write that must be answered `ec ac`.
    fn command(&mut self, f: &[u8; LEN]) -> Result<(), Fail> {
        let r = self.xfer(f).map_err(|msg| Fail { refused: false, msg })?;
        match status(&r) {
            Some(Status::Accepted) => Ok(()),
            Some(Status::Refused(ERR_ASLEEP)) => Err(Fail { refused: true, msg: ASLEEP.into() }),
            Some(Status::Refused(c)) => Err(Fail { refused: true, msg: format!("mouse menolak (kode {c:02X})") }),
            None => Err(Fail { refused: false, msg: "balasan mouse tidak dikenal".into() }),
        }
    }

    fn ensure_sync(&mut self) -> Result<(), String> {
        if !self.synced {
            self.xfer(&sync_req())?;
            self.synced = true;
        }
        Ok(())
    }

    fn read_info(&mut self) -> Result<Info, String> {
        self.ensure_sync()?;
        let r = self.xfer(&info_req())?;
        if let Some(i) = parse_info(&r) {
            return Ok(i);
        }
        Err(match status(&r) {
            _ if is_asleep_info(&r) => ASLEEP.into(),
            Some(Status::Refused(ERR_ASLEEP)) => ASLEEP.into(),
            Some(Status::Refused(c)) => format!("mouse menolak baca setting (kode {c:02X})"),
            _ => "balasan setting tidak dikenal".into(),
        })
    }

    /// Table entry of `profile`, refusing a slot that is not in use.
    fn entry(&mut self, profile: u8) -> Result<[u8; ENTRY_LEN], String> {
        let r = self.xfer(&table_req())?;
        let t = parse_table(&r).ok_or("tabel profil di mouse tidak terbaca")?;
        let e = *t.get(profile.wrapping_sub(1) as usize).ok_or("nomor profil tidak valid")?;
        if e[0] == 0 {
            return Err(format!("Profil {profile} belum dipakai di mouse."));
        }
        Ok(e)
    }

    /// The table entry as read, then block 0, each answered `ec ac`.
    fn write_block(&mut self, profile: u8, entry: &[u8; ENTRY_LEN], b: &[u8; SENSOR_LEN]) -> Result<(), String> {
        self.command(&entry_write(profile, entry)).map_err(|f| format!("tulis tabel profil gagal, tidak ada yang berubah: {}", f.msg))?;
        self.command(&sensor_write(b)).map_err(|f| {
            if f.refused {
                format!("tulis setting ditolak, tidak ada yang berubah: {}", f.msg)
            } else {
                format!("setting mungkin sudah terkirim tapi tidak terkonfirmasi ({}); baca ulang mouse", f.msg)
            }
        })
    }

    /// Sync plus info read on a device that came in by its family: true only for a Kone Pro Air style info answer.
    fn identify(&mut self) -> bool {
        let Ok(i) = self.read_info() else { return false };
        settings_of(&i.sensor, &CAPS_BASIC).is_ok() && sensor_ok(&write_bytes(&i.sensor))
    }

    /// Listed ids first (cable before dongle: the mouse is reached directly), then unlisted ROCCAT ids of the family.
    fn candidates(&self) -> Vec<(u16, u16, bool)> {
        let plugged = hid::pids_of(VID);
        let mut out: Vec<(u16, u16, bool)> =
            [(PID_CABLE, PAGE_CABLE), (PID_DONGLE, PAGE_DONGLE)].into_iter().filter(|(p, _)| plugged.contains(p)).map(|(p, g)| (p, g, true)).collect();
        for &(v, page) in FAMILY {
            for pid in super::unlisted(v, page) {
                out.push((pid, page, false));
            }
        }
        out
    }

    fn put(&self, cx: &Ctx, info: &Info, set: Settings) {
        let name = self.caps().name;
        let max = self.caps().dpi_max;
        let (mouse, receiver) = (info.mouse_fw.clone(), info.dongle_fw.clone().unwrap_or_default());
        let profile = self.known.then_some(info.sensor[S_PROFILE]);
        cx.update(|s| {
            s.settings = Some(set);
            s.profile = profile;
            s.responding = true;
            s.error = None;
            s.firmware = Some(Firmware { name: name.into(), receiver, mouse, model: name.into(), max_dpi: max });
        });
    }

    /// Reads the active profile again; puts it in State when it changed (no popup: the user did not just change it).
    fn reread(&mut self, cx: &Ctx) -> Result<Settings, String> {
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let info = self.read_info()?;
        let set = settings_of(&info.sensor, self.caps())?;
        let st = cx.state();
        let profile = self.known.then_some(info.sensor[S_PROFILE]);
        if st.settings.as_ref() != Some(&set) || st.profile != profile {
            let s = set.clone();
            cx.update_event(
                |st| {
                    st.settings = Some(s);
                    st.profile = profile;
                },
                Event::Reread,
            );
        }
        Ok(set)
    }
}

impl Driver for Roccat {
    fn caps(&self) -> &'static Caps {
        if self.known {
            &CAPS
        } else {
            &CAPS_BASIC
        }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        FAMILY
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let cands = self.candidates();
        if cands.is_empty() {
            return Connect::Absent;
        }
        let mut last_err = None;
        for (pid, page, known) in cands {
            let Some(path) = hid::find_collection(VID, pid, None, page, Some(USAGE)) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
            self.synced = false;
            self.known = known;
            // a device of the family: only the sync and the info read, and opened only when the answer fits
            if !known && !self.identify() {
                self.dev = None;
                self.known = true;
                continue;
            }
            self.pid = Some(pid);
            self.present = hid::pids_of(VID);
            self.next_refresh = Instant::now() + REFRESH_EVERY;
            let cable = known && pid == PID_CABLE;
            let mode = if !known { MODE_OTHER } else if cable { MODE_CABLE } else { MODE_DONGLE };
            let caps = self.caps();
            cx.update(|s| {
                s.connected = true;
                s.responding = false;
                s.cable = cable;
                s.battery_none = !caps.battery;
                s.mode = Some(mode.into());
                s.error = None;
                s.firmware = Some(Firmware {
                    name: caps.name.into(),
                    receiver: String::new(),
                    mouse: format!("{pid:04X}"),
                    model: caps.name.into(),
                    max_dpi: caps.dpi_max,
                });
            });
            return Connect::Ok;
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
        self.synced = false;
        self.known = true;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != hid::pids_of(VID)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let read = self.read_info().and_then(|i| settings_of(&i.sensor, self.caps()).map(|s| (i, s)));
        let bat = match &read {
            Ok(_) if self.caps().battery => self.xfer(&battery_req()).ok().and_then(|r| parse_battery(&r)),
            _ => None,
        };
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        match read {
            Ok((info, set)) => {
                self.put(cx, &info, set);
                if bat.is_some() {
                    cx.update(|s| s.battery = bat);
                }
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = (e != ASLEEP).then(|| format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        if !self.caps().battery || !self.opened() {
            return None;
        }
        let r = self.xfer(&battery_req()).ok()?;
        parse_battery(&r)
    }

    /// Battery tick while the mouse answers: the DPI button may have changed the stage, read the settings again.
    fn refresh_model(&mut self, cx: &Ctx) {
        if self.opened() && Instant::now() >= self.next_refresh {
            let _ = self.reread(cx);
        }
    }

    /// The DPI button is not heard: read the active profile right before a one-field change.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() {
            return Ok(None);
        }
        self.reread(cx).map(Some).map_err(|e| format!("Mouse tidak menjawab; tidak ada yang ditulis ({e})"))
    }

    /// Reports the mouse sends on its own (button functions) are dropped; a read error means it was unplugged.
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

    /// Read the active profile, write the table entry as read and the patched block 0, read it back; a block that
    /// reads back different is written back as it was.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let caps = self.caps();
        let info = self.read_info().map_err(|e| format!("baca setting gagal: {e}"))?;
        let raw = info.sensor;
        let profile = raw[S_PROFILE];
        let cur = settings_of(&raw, caps)?;
        check_settings(caps, caps.dpi_max, &new, &cur)?;
        let want = plan(&raw, &cur, &new)?;
        if want == write_bytes(&raw) {
            self.put(cx, &info, cur);
            return Ok(());
        }
        if !sensor_ok(&want) {
            return Err("Isi setting di mouse tidak dikenal, jadi tidak diubah.".into());
        }
        let entry = self.entry(profile).map_err(|e| format!("baca tabel profil gagal: {e}"))?;
        self.write_block(profile, &entry, &want)?;
        let after = match self.read_info() {
            Ok(a) => a,
            // accepted, so probably stored: writing the old block back blind could undo a good write
            Err(e) => return Err(format!("setting diterima mouse tapi tidak bisa dibaca ulang ({e}); baca ulang mouse")),
        };
        if after.sensor == want {
            let set = settings_of(&after.sensor, caps)?;
            self.put(cx, &after, set);
            return Ok(());
        }
        let old = write_bytes(&raw);
        let back = self.write_block(profile, &entry, &old).and_then(|_| self.read_info());
        let restored = back.as_ref().is_ok_and(|i| i.sensor == old);
        let shown = back.unwrap_or(after);
        if let Ok(s) = settings_of(&shown.sensor, caps) {
            self.put(cx, &shown, s);
        }
        Err(if restored {
            "read-back tidak cocok dengan yang ditulis; setting lama sudah dikembalikan".into()
        } else {
            "read-back tidak cocok dengan yang ditulis, dan mengembalikan setting lama tidak terkonfirmasi; baca ulang mouse".into()
        })
    }

    /// `10 03` makes profile `n` the active one; an unused slot is refused before anything is sent. The info read
    /// must then name `n`, else the old profile is made active again.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !self.known {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        if !(1..=PROFILES).contains(&n) {
            return Err(format!("profil harus 1..{PROFILES}"));
        }
        let old = self.read_info().map_err(|e| format!("baca profil gagal: {e}"))?.sensor[S_PROFILE];
        self.entry(n)?;
        if old != n {
            self.command(&activate_req(n)).map_err(|f| format!("ganti profil gagal: {}", f.msg))?;
        }
        let info = self.read_info().map_err(|e| format!("ganti profil tidak bisa dibaca ulang ({e}); baca ulang mouse"))?;
        if info.sensor[S_PROFILE] != n {
            let back = (1..=PROFILES).contains(&old) && self.command(&activate_req(old)).is_ok();
            let _ = self.reread(cx);
            return Err(if back {
                format!("mouse tidak pindah ke profil {n}; profil {old} dipakai lagi")
            } else {
                format!("mouse tidak pindah ke profil {n}; baca ulang mouse")
            });
        }
        let set = settings_of(&info.sensor, self.caps())?;
        self.put(cx, &info, set);
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }

    fn bytes(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    fn report(s: &str) -> Vec<u8> {
        let mut r = bytes(s);
        r.resize(LEN, 0);
        r
    }

    fn block(s: &str) -> [u8; SENSOR_LEN] {
        bytes(s).try_into().unwrap()
    }

    /// Block 0 of OpenMouse's tests: 1000 Hz, stage 2 in use, 400/800/1200/1600/3200, lift-off high, byte 16 0x86,
    /// LED 15 min, debounce 10 ms.
    const SENSOR: &str = "01 00 00 01 08 00 10 00 18 00 20 00 40 00 07 00 86 0f 00 0a";

    fn sensor(p: u8) -> [u8; SENSOR_LEN] {
        let mut b = block(SENSOR);
        b[0] = p;
        b
    }

    /// The info answer for a block: mouse firmware 4.32, dongle `dongle`.
    fn info_reply(s: &[u8; SENSOR_LEN], dongle: [u8; 2]) -> Vec<u8> {
        let mut r = report("90 00 26 00 00 04 20 00 92 2c");
        r[10..29].copy_from_slice(&s[..19]);
        r[30..32].copy_from_slice(&dongle);
        r[32..41].copy_from_slice(&bytes("00 00 01 04 00 00 01 02 00"));
        r[41] = s[19];
        r
    }

    /// A Kone Pro Air that speaks the protocol (OpenMouse's `fakeMouse`): table, five profiles, writes, status frames.
    pub struct Sim {
        pub table: [[u8; ENTRY_LEN]; 5],
        pub sensors: [[u8; SENSOR_LEN]; 5],
        pub active: u8,
        /// Profile the next block writes go to (byte 0 of the last block 0).
        target: u8,
        pub asleep: bool,
        /// Not a ROCCAT protocol device: nothing answers.
        pub mute: bool,
        pub refuse_sensor: Option<u8>,
        /// The first N block-0 writes are stored with polling code 02.
        pub corrupt: u32,
        pub sensor_writes: u32,
        pub sent: Vec<Vec<u8>>,
    }

    impl Sim {
        pub fn new(profiles: usize, active: u8) -> Sim {
            let mut table = [[0u8; ENTRY_LEN]; 5];
            for e in table.iter_mut().take(profiles) {
                *e = [0x01, 0x64, 0, 0, 0];
            }
            Sim {
                table,
                sensors: [sensor(1), sensor(2), sensor(3), sensor(4), sensor(5)],
                active,
                target: active,
                asleep: false,
                mute: false,
                refuse_sensor: None,
                corrupt: 0,
                sensor_writes: 0,
                sent: Vec::new(),
            }
        }

        pub fn xfer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
            self.sent.push(f.to_vec());
            let mut r = self.answer(f).ok_or("mouse tidak menjawab")?;
            r.resize(LEN, 0);
            Ok(r)
        }

        fn status(f: &[u8], code: Option<u8>) -> Option<Vec<u8>> {
            let mut r = vec![f[0], f[1], 3, 0, ST_MARK];
            match code {
                None => r.push(ST_OK),
                Some(c) => r.extend([ST_REFUSED, c]),
            }
            Some(r)
        }

        fn answer(&mut self, f: &[u8]) -> Option<Vec<u8>> {
            if self.mute {
                return None;
            }
            if f[..3] == [OP_READ, C_INFO, 0] {
                return Self::status(f, Some(ERR_SYNC));
            }
            if self.asleep {
                return if f[..2] == [OP_READ, C_INFO] { Some(report("90 00 39 00")) } else { Self::status(f, Some(ERR_ASLEEP)) };
            }
            let a = self.active as usize - 1;
            match (f[0], f[1]) {
                (OP_READ, C_INFO) => Some(info_reply(&self.sensors[a], [4, 0x13])),
                (OP_READ, C_TABLE) => Some([&[0x90u8, 0x11, 0x19, 0][..], &self.table.concat()].concat()),
                (OP_READ, C_BATTERY) => Some(report("90 0a 04 00 00 32 00 00 e4 0a 36 00")),
                (OP_WRITE, C_ACTIVATE) => {
                    self.active = f[4];
                    Self::status(f, None)
                }
                (OP_WRITE, C_TABLE) => {
                    self.table[f[4] as usize - 1].copy_from_slice(&f[5..10]);
                    Self::status(f, None)
                }
                (OP_WRITE, C_BLOCK) if f[3] == 0 => {
                    if let Some(c) = self.refuse_sensor {
                        return Self::status(f, Some(c));
                    }
                    let mut w: [u8; SENSOR_LEN] = f[4..24].try_into().unwrap();
                    self.target = w[0];
                    self.sensor_writes += 1;
                    if self.sensor_writes <= self.corrupt {
                        w[S_POLL] = 2;
                    }
                    self.sensors[self.target as usize - 1] = w;
                    Self::status(f, None)
                }
                _ => None,
            }
        }

        /// Write frames sent, as their first four bytes.
        pub fn writes(&self) -> Vec<String> {
            self.sent.iter().filter(|f| f[0] == OP_WRITE).map(|f| hex(&f[..4])).collect()
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver(sim: Sim) -> Roccat {
        Roccat { sim: Some(sim), pid: Some(PID_DONGLE), ..Default::default() }
    }

    fn sim(d: &Roccat) -> &Sim {
        d.sim.as_ref().unwrap()
    }

    /// Frames byte for byte as OpenMouse's `index.test.ts` expects them (the vendor software's frames).
    #[test]
    fn frames_match_openmouse() {
        assert_eq!(hex(&sync_req()[..4]), "90 00 00 00");
        assert_eq!(hex(&info_req()[..8]), "90 00 04 00 18 25 51 32");
        assert_eq!(hex(&table_req()[..3]), "90 11 00");
        assert_eq!(hex(&battery_req()[..3]), "90 0a 00");
        assert_eq!(hex(&activate_req(3)[..5]), "10 03 01 00 03");
        assert_eq!(hex(&entry_write(2, &[0x01, 0x64, 0xf4, 0, 0])[..10]), "10 11 06 00 02 01 64 f4 00 00");
        assert_eq!(hex(&sensor_write(&block(SENSOR))[..24]), format!("10 50 14 00 {}", SENSOR.replace("86", "06")));
        for f in [sync_req(), info_req(), table_req(), battery_req(), activate_req(1), sensor_write(&block(SENSOR))] {
            assert_eq!(f.len(), LEN);
            assert!(allowed(&f), "{}", hex(&f[..4]));
        }
    }

    #[test]
    fn replies_decode_like_openmouse() {
        let i = parse_info(&info_reply(&block(SENSOR), [4, 0x13])).unwrap();
        assert_eq!((i.mouse_fw.as_str(), i.dongle_fw.as_deref()), ("4.32", Some("4.19")));
        assert_eq!(hex(&i.sensor), SENSOR);
        assert_eq!(parse_info(&info_reply(&block(SENSOR), [0, 0])).unwrap().dongle_fw, None, "no dongle over the cable");
        let asleep = report("90 00 39 00");
        assert!(is_asleep_info(&asleep) && parse_info(&asleep).is_none());
        assert!(parse_info(&report("90 00 03 00 ec fa 03")).is_none());
        assert!(parse_info(&report("90 01 0b 00")).is_none());
        assert_eq!(status(&report("10 50 03 00 ec ac")), Some(Status::Accepted));
        assert_eq!(status(&report("10 50 03 00 ec fa 04")), Some(Status::Refused(4)));
        assert_eq!(status(&report("90 0a 03 00 ec fa 0d")), Some(Status::Refused(0x0d)));
        assert_eq!(status(&info_reply(&block(SENSOR), [4, 0x13])), None);
        // the info read skips a late answer to the sync; other replies are matched by op and command
        assert!(!answers(&info_req(), &report("90 00 03 00 ec fa 03")));
        assert!(answers(&sync_req(), &report("90 00 03 00 ec fa 03")));
        assert!(answers(&sensor_write(&block(SENSOR)), &report("10 50 03 00 ec ac")));
        assert!(!answers(&sensor_write(&block(SENSOR)), &report("10 10 03 00 ec ac")));
        assert!(!answers(&battery_req(), &report("90 07 02 00 41 00")), "a button report the mouse sends on its own");
        let t = parse_table(&report("90 11 19 00 01 64 00 00 00 01 64 f4 00 00 01 64 00 00 00 00 00 00 00 00 00 00 00 00 00")).unwrap();
        assert_eq!(t.map(|e| e[0] != 0), [true, true, true, false, false]);
        assert_eq!(hex(&t[1]), "01 64 f4 00 00");
        assert!(parse_table(&report("90 11 03 00 ec fa 0d")).is_none());
        let b = |s| parse_battery(&report(s));
        assert_eq!(b("90 0a 04 00 00 32 00 00 e4 0a 36 00"), Some(Battery { percent: Some(54), charging: false, ..Battery::now() }));
        assert_eq!(b("90 0a 04 00 01 5a 01 00 fb 0b 5a 00"), Some(Battery { percent: Some(90), charging: true, ..Battery::now() }));
        assert_eq!(b("90 0a 04 00 00 32 00 00 e4 0a 9c 00").unwrap().percent, None, "above 100 is not a percent");
        assert_eq!(b("90 0a 03 00 ec fa 0d"), None, "a sleeping mouse answers with an error");
    }

    /// The Windows capture (captures/roccat-kone-pro-air, profiles-and-write-path-2026-10-16.txt): the info pages
    /// decode with this layout (profile at b10, polling b11, stages b14-23, lift-off b24, LED time-out b27).
    #[test]
    fn capture_pages_decode() {
        let page = report("90 00 26 00 00 04 20 00 92 2c 02 00 00 02 08 00 10 00 15 00 20 00 40 00 06 00 06 0f");
        let i = parse_info(&page).unwrap();
        assert_eq!(i.mouse_fw, "4.32");
        let s = settings_of(&i.sensor, &CAPS).unwrap();
        assert_eq!(&s.dpi[..5], &[400, 800, 1050, 1600, 3200], "the UI's own stage list");
        assert_eq!((s.rate_idx, s.active_stage, s.extras.get("lod")), (4, 3, Some(&6)));
        let slow = report("90 00 26 00 00 04 20 00 92 2c 02 03 00 02 08 00 10 00 15 00 20 00 40 00 06 00 06 0f");
        assert_eq!(settings_of(&parse_info(&slow).unwrap().sensor, &CAPS).unwrap().rate_idx, 1, "b11 03 = 125 Hz");
        // the blank profile 1 of that capture has no stages: not shown as settings, never written
        let blank = report("90 00 26 00 00 04 20 00 92 2c 01 00 00 00 00 00 00 00 00 00 00 00 00 00 06 00 00 0f");
        assert!(settings_of(&parse_info(&blank).unwrap().sensor, &CAPS).is_err());
    }

    #[test]
    fn settings_from_block0() {
        let s = settings_of(&block(SENSOR), &CAPS).unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.debounce_ms), (5, 2, 4, 10));
        assert_eq!(&s.dpi[..5], &[400, 800, 1200, 1600, 3200]);
        assert_eq!((s.extras["lod"], s.extras["angle_snap"]), (7, 0));
        // OpenMouse readStatus vector: stage 3 off, 500 Hz, angle snapping, lift-off low, debounce 4
        let o = settings_of(&block("01 01 01 01 08 00 10 00 00 00 20 00 40 00 06 00 86 0f 00 04"), &CAPS).unwrap();
        assert_eq!((o.dpi_count, &o.dpi[..4], o.active_stage, o.rate_idx), (4, &[400, 800, 1600, 3200][..], 2, 3));
        assert_eq!((o.extras["lod"], o.extras["angle_snap"], o.debounce_ms), (6, 1, 4));
        // a calibrated lift-off is not one of the choices: left out, so it is never written
        let cal = settings_of(&block("01 00 00 01 00 00 12 00 00 00 00 00 00 00 08 00 06 00 ff 02"), &CAPS).unwrap();
        assert!(!cal.extras.contains_key("lod"));
        assert_eq!((cal.dpi_count, cal.dpi[0]), (1, 900));
        // basic caps carry only their own extras
        assert!(!settings_of(&block(SENSOR), &CAPS_BASIC).unwrap().extras.contains_key("angle_snap"));
    }

    #[test]
    fn plan_matches_openmouse_patches() {
        let raw = block(SENSOR);
        let cur = settings_of(&raw, &CAPS).unwrap();
        // stage 5 to 19000: only its word changes (and bit 7 of byte 16 as written), as hid.test.ts stores it
        let mut n = cur.clone();
        n.dpi[4] = 19000;
        assert_eq!(hex(&plan(&raw, &cur, &n).unwrap()), "01 00 00 01 08 00 10 00 18 00 20 00 7c 01 07 00 06 0f 00 0a");
        // 125 Hz, angle snapping, debounce 4 (index.test.ts "a sensor patch keeps every byte it does not change")
        let mut n = cur.clone();
        n.rate_idx = 1;
        n.extras.insert("angle_snap".into(), 1);
        n.debounce_ms = 4;
        assert_eq!(hex(&plan(&raw, &cur, &n).unwrap()), "01 03 01 01 08 00 10 00 18 00 20 00 40 00 07 00 06 0f 00 04");
        let mut n = cur.clone();
        n.extras.insert("lod".into(), 6);
        assert_eq!(plan(&raw, &cur, &n).unwrap()[S_LOD], 6);
        assert_eq!(plan(&raw, &cur, &cur).unwrap(), write_bytes(&raw), "nothing changed");
        // fewer stages: slots 4 and 5 off, their AUTO flags cleared
        let auto = block("01 00 00 01 08 00 10 00 18 00 20 00 40 00 07 1f 86 0f 00 0a");
        let cur = settings_of(&auto, &CAPS).unwrap();
        let mut n = cur.clone();
        n.dpi_count = 3;
        let b = plan(&auto, &cur, &n).unwrap();
        assert_eq!(hex(&b[3..16]), "01 08 00 10 00 18 00 00 00 00 00 07 07");
        // same count with a gap: the stages stay in the slots that are on
        let gap = block("01 00 00 03 08 00 10 00 00 00 20 00 40 00 07 00 86 0f 00 0a");
        let cur = settings_of(&gap, &CAPS).unwrap();
        let mut n = cur.clone();
        n.dpi[2] = 2000;
        n.active_stage = 2;
        let b = plan(&gap, &cur, &n).unwrap();
        assert_eq!((hex(&b[10..12]), b[S_ACTIVE]), ("28 00".to_string(), 1), "stage 3 of the window is slot 4");
        // out of range is refused before anything is built
        let raw = block(SENSOR);
        let cur = settings_of(&raw, &CAPS).unwrap();
        let edits: [fn(&mut Settings); 3] = [|n| n.dpi[0] = 19050, |n| n.dpi[0] = 425, |n| n.debounce_ms = 11];
        for f in edits {
            let mut n = cur.clone();
            f(&mut n);
            assert!(plan(&raw, &cur, &n).is_err());
        }
        let mut n = cur.clone();
        n.extras.insert("lod".into(), 5);
        assert!(plan(&raw, &cur, &n).is_err());
    }

    #[test]
    fn whitelist_refuses_everything_else() {
        let ok = sensor_write(&block(SENSOR));
        assert!(allowed(&ok));
        let bad = |edit: &dyn Fn(&mut [u8; LEN])| {
            let mut f = ok;
            edit(&mut f);
            !allowed(&f)
        };
        assert!(bad(&|f| f[4] = 6), "profile 6");
        assert!(bad(&|f| f[5] = 4), "polling code 04 (no such rate)");
        assert!(bad(&|f| f[6] = 2), "angle byte");
        assert!(bad(&|f| f[7] = 5), "stage 6");
        assert!(bad(&|f| f[8..10].copy_from_slice(&381u16.to_le_bytes())), "19050 DPI");
        assert!(bad(&|f| f[10..12].copy_from_slice(&[0, 0])), "the stage in use switched off");
        assert!(bad(&|f| f[18] = 5), "lift-off 05");
        assert!(bad(&|f| f[20] = 0x86), "bit 7 of byte 16");
        assert!(bad(&|f| f[23] = 11), "debounce 11 ms");
        assert!(bad(&|f| f[30] = 1), "bytes after the block");
        // block 1 (lighting), block 4 (Easy-Shift, the old "commit tail"), select, other profiles, anything unknown
        assert!(!allowed(&frame(&[0x10, 0x50, 0x18, 0x04])));
        assert!(!allowed(&request(OP_WRITE, C_BLOCK, 1, &bytes("01 64 64 64 08 51 ff 00 51 ff 00"))));
        assert!(!allowed(&frame(&[0x10, 0x50, 0x14])), "the empty block-0 write of the old captures");
        assert!(!allowed(&frame(&[0x10, 0x10, 0x0b, 0x00, 0x09, 0x64])), "the old lighting frame");
        assert!(!allowed(&request(OP_WRITE, 0x13, 0, &[1])), "profile select");
        assert!(!allowed(&activate_req(6)) && !allowed(&activate_req(0)));
        assert!(!allowed(&entry_write(1, &[0, 0, 0, 0, 0])), "an unused table entry");
        assert!(!allowed(&frame(&[OP_READ, 0x01])), "lighting read: not needed");
        for cmd in 0..=0xFFu8 {
            for op in [OP_READ, OP_WRITE, 0x00, 0xFF] {
                let f = frame(&[op, cmd]);
                let known = op == OP_READ && [C_INFO, C_TABLE, C_BATTERY].contains(&cmd);
                assert_eq!(allowed(&f), known, "{op:02X} {cmd:02X}");
            }
        }
        assert!(!allowed(&ok[..63]));
    }

    #[test]
    fn caps_are_safe() {
        for c in [&CAPS, &CAPS_BASIC] {
            assert!(c.rates_hz.iter().all(|&r| r < 8000), "{}", c.id);
            assert!(!c.buttons && !c.macros && c.onboard.lighting.is_none() && !c.onboard.save_permanent, "{}", c.id);
        }
        let b = &CAPS_BASIC;
        assert!(!b.verified && b.settings && b.onboard.profiles == 0 && b.onboard.remappable.is_empty());
        assert!(b.dpi_max <= CAPS.dpi_max && b.usb_ids.is_empty());
        assert_eq!(b.extras.iter().map(|x| x.key).collect::<Vec<_>>(), ["lod"]);
    }

    #[test]
    fn stage_write_sends_entry_then_block_and_reads_back() {
        let cx = ctx();
        let mut d = driver(Sim::new(3, 1));
        d.read_all(&cx);
        let st = cx.state();
        assert!(st.responding && st.profile == Some(1));
        assert_eq!(st.battery, Some(Battery { percent: Some(54), charging: false, ..Battery::now() }));
        assert_eq!(st.firmware.as_ref().map(|f| (f.mouse.as_str(), f.receiver.as_str())), Some(("4.32", "4.19")));
        assert!(sim(&d).writes().is_empty(), "reading sends no writes");
        assert_eq!(hex(&sim(&d).sent[0][..4]), "90 00 00 00", "syncs first with the bare info request");
        let mut n = st.settings.unwrap();
        n.dpi[4] = 19000;
        d.apply_settings(&cx, n.clone()).unwrap();
        let s = sim(&d);
        assert_eq!(s.writes(), ["10 11 06 00", "10 50 14 00"]);
        assert_eq!(hex(&s.sensors[0]), "01 00 00 01 08 00 10 00 18 00 20 00 7c 01 07 00 06 0f 00 0a");
        assert_eq!(hex(&s.table[0]), "01 64 00 00 00", "the table entry is written back as read");
        assert_eq!(hex(&s.sent.last().unwrap()[..3]), "90 00 04", "the block is read back last");
        assert_eq!(cx.state().settings, Some(n));
        // the same again: nothing is written
        let before = sim(&d).sent.len();
        d.apply_settings(&cx, cx.state().settings.unwrap()).unwrap();
        assert!(sim(&d).sent[before..].iter().all(|f| f[0] == OP_READ));
    }

    #[test]
    fn mismatch_is_written_back() {
        let cx = ctx();
        let mut s = Sim::new(3, 1);
        s.corrupt = 1;
        let mut d = driver(s);
        d.read_all(&cx);
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 1;
        let e = d.apply_settings(&cx, n).unwrap_err();
        assert!(e.contains("dikembalikan"), "{e}");
        assert_eq!(sim(&d).sensors[0][S_POLL], 0, "1000 Hz again");
        assert_eq!(sim(&d).writes(), ["10 11 06 00", "10 50 14 00", "10 11 06 00", "10 50 14 00"]);
    }

    #[test]
    fn refused_or_asleep_changes_nothing() {
        let cx = ctx();
        let mut s = Sim::new(3, 1);
        s.refuse_sensor = Some(4);
        let mut d = driver(s);
        d.read_all(&cx);
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 1;
        let e = d.apply_settings(&cx, n.clone()).unwrap_err();
        assert!(e.contains("ditolak") && e.contains("04"), "{e}");
        assert_eq!(sim(&d).sensors[0][S_POLL], 0);
        // asleep: reported as not answering, no error text, no write
        let mut s = Sim::new(3, 1);
        s.asleep = true;
        let mut d = driver(s);
        d.read_all(&cx);
        let st = cx.state();
        assert!(!st.responding && st.error.is_none());
        assert!(d.apply_settings(&cx, n).is_err());
        assert!(sim(&d).writes().is_empty());
        assert_eq!(d.read_battery(&cx), None);
    }

    #[test]
    fn invalid_values_send_nothing() {
        let cx = ctx();
        let mut d = driver(Sim::new(3, 1));
        d.read_all(&cx);
        let cur = cx.state().settings.unwrap();
        let edits: [fn(&mut Settings); 6] = [
            |n| n.dpi[0] = 19050,
            |n| n.dpi[0] = 425,
            |n| n.debounce_ms = 11,
            |n| n.rate_idx = 5,
            |n| {
                n.extras.insert("lod".into(), 8);
            },
            |n| {
                n.extras.insert("motion_sync".into(), 1);
            },
        ];
        for f in edits {
            let mut n = cur.clone();
            f(&mut n);
            assert!(d.apply_settings(&cx, n).is_err());
        }
        assert!(sim(&d).writes().is_empty());
    }

    #[test]
    fn profile_switch_is_read_back() {
        let cx = ctx();
        let mut d = driver(Sim::new(3, 1));
        d.read_all(&cx);
        d.set_profile(&cx, 3).unwrap();
        assert_eq!((sim(&d).active, cx.state().profile), (3, Some(3)));
        assert!(d.set_profile(&cx, 4).unwrap_err().contains("belum dipakai"));
        assert!(d.set_profile(&cx, 6).is_err());
        assert_eq!(sim(&d).writes(), ["10 03 01 00"], "an unused profile is not activated");
        // writes go to the profile in use
        let mut n = cx.state().settings.unwrap();
        n.debounce_ms = 3;
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(sim(&d).sensors.map(|b| b[S_DEBOUNCE]), [10, 10, 3, 10, 10]);
    }

    #[test]
    fn family_identify() {
        // a ROCCAT device that answers the info read like a Kone Pro Air: opened with basic caps
        let mut d = Roccat { sim: Some(Sim::new(1, 1)), known: false, ..Default::default() };
        assert!(d.identify());
        assert!(!d.model_known() && std::ptr::eq(d.caps(), &CAPS_BASIC));
        assert_eq!(sim(&d).sent.iter().map(|f| hex(&f[..3])).collect::<Vec<_>>(), ["90 00 00", "90 00 04"], "only the sync and the info read");
        // silent, asleep, or an info answer that does not fit: not opened, nothing else sent
        let edits: [fn(&mut Sim); 3] = [|s| s.mute = true, |s| s.asleep = true, |s| s.sensors[0] = [0; SENSOR_LEN]];
        for edit in edits {
            let mut s = Sim::new(1, 1);
            edit(&mut s);
            let mut d = Roccat { sim: Some(s), known: false, ..Default::default() };
            assert!(!d.identify());
            assert!(sim(&d).sent.iter().all(|f| f[0] == OP_READ));
        }
        // basic caps: no profiles, no angle snapping
        let cx = ctx();
        let mut d = Roccat { sim: Some(Sim::new(3, 1)), known: false, pid: Some(0x2C8F), ..Default::default() };
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!((st.profile, st.battery.is_none()), (None, true));
        assert!(d.set_profile(&cx, 2).is_err());
        let mut n = st.settings.unwrap();
        n.dpi[0] = 19000;
        assert!(d.apply_settings(&cx, n).is_err(), "above the basic 16000");
    }
}
