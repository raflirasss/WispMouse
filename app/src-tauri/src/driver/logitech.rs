//! Logitech mice over HID++ (VID 046D): Unifying / Lightspeed / Bolt receivers and wireless mice on their USB cable.
//!
//! Every frame comes from Logitech's own published HID++ documents (see docs/logitech-protocol.md): the HID++ 1.0
//! receiver spec, the HID++ 2.0 draft (with Logitech's own transaction log on a C52B receiver), and the feature PDFs
//! in Logitech's public "hidpp20 public" folder (0x0000, 0x0005, 0x2202, 0x8060, 0x8061). 0x2201 Adjustable DPI and
//! 0x1004 Unified Battery come from the official Logi Options+ agent (read statically, never run). 0x1001 Battery
//! Voltage is not used: its frame is known, but turning millivolts into a percentage needs per-mouse tables.
//!
//! Model: a Logitech mouse has one current DPI, not 6 stages, so it is shown as 1 stage. No buttons, macros or
//! onboard memory: this driver never touches onboard profiles, pairing, DFU or anything persistent besides the
//! host-mode DPI / report rate the official documents describe.

use std::time::{Duration, Instant};

use super::{Caps, Connect, Ctx, Driver, Limits};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x046D;
/// Our HID++ software id (1..15; 0 marks notifications). Replies echo it, so other software's traffic is ignored.
const SWID: u8 = 0x0A;
const SHORT: u8 = 0x10;
const LONG: u8 = 0x11;
const SHORT_LEN: usize = 7;
const LONG_LEN: usize = 20;
/// Device index of a corded device (and of the receiver itself).
const WIRED_IX: u8 = 0xFF;
/// HID++ 1.0 error sub id (`10 ix 8F subid addr err 00`).
const ERR_V1: u8 = 0x8F;
/// HID++ 2.0 error feature index (`11 ix FF fi fn|sw err ..`), as the Linux driver matches it.
const ERR_V2: u8 = 0xFF;
const REPLY_TIMEOUT: Duration = Duration::from_millis(800);
/// While a receiver has no mouse that answers, ping it again only this often.
const QUIET_RETRY: Duration = Duration::from_secs(10);

const F_NAME: u16 = 0x0005;
const F_BATTERY: u16 = 0x1000;
const F_DPI: u16 = 0x2202;
const F_RATE: u16 = 0x8060;
const F_RATE_EXT: u16 = 0x8061;
/// Older DPI feature (most MX / G mice); used when 0x2202 is absent.
const F_DPI_OLD: u16 = 0x2201;
/// Newer battery feature; used when 0x1000 is absent.
const F_BATTERY_UNIFIED: u16 = 0x1004;
/// Features this driver asks the device for (IRoot getFeature); nothing else is ever looked up.
const FEATURES: [u16; 7] = [F_NAME, F_BATTERY, F_DPI, F_RATE, F_RATE_EXT, F_DPI_OLD, F_BATTERY_UNIFIED];

/// Receivers (PIDs from the Linux receiver driver table, whose first version Logitech wrote).
const RECEIVERS: [(u16, &str); 12] = [
    (0xC52B, "Unifying"),
    (0xC532, "Unifying"),
    (0xC534, "Nano"),
    (0xC539, "Lightspeed"),
    (0xC53A, "Lightspeed"),
    (0xC53F, "Lightspeed"),
    (0xC541, "Lightspeed"),
    (0xC543, "Lightspeed"),
    (0xC545, "Lightspeed"),
    (0xC547, "Lightspeed"),
    (0xC54D, "Lightspeed"),
    (0xC548, "Bolt"),
];
/// Wireless mice plugged in with their USB cable (Linux hid-logitech-hidpp table, "... over USB").
const WIRED: [u16; 14] = [
    0xC081, 0xC082, 0xC086, 0xC087, 0xC088, 0xC08A, 0xC08D, 0xC090, 0xC091, 0xC094, 0xC095, 0xC098, 0xC09A, 0xC09B,
];
const MODE_CABLE: &str = "Kabel USB";

/// Report rates by 0x8061 code (0 = 125 Hz .. 5 = 4 kHz): `Settings.rate_idx` = code + 1. Code 6 (8 kHz) is never
/// offered or written (project rule); a mouse already at 8 kHz reads as rate 0 (unknown, kept).
const RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const MAX_RATE_CODE: u8 = 5;
/// `rate_idx` 0 in a request: leave the report rate as the mouse has it (the window shows an unknown rate as 0).
const KEEP: u8 = 0;
/// The mouse sent no answer at all (asleep, switched off, out of range of its receiver).
const ASLEEP_MSG: &str = "mouse tidak menjawab (tidur?)";

pub static CAPS: Caps = Caps {
    id: "logitech",
    name: "Logitech",
    models: &["Mouse Logitech (receiver Unifying / Lightspeed / Bolt)", "Mouse Logitech G / MX via kabel USB"],
    verified: false,
    settings: true,
    // Real limits come from the mouse (0x2202 DPI ranges -> Firmware.max_dpi); writes are checked against them.
    dpi_min: 100,
    dpi_max: 25600,
    dpi_step: 50,
    rates_hz: &RATES_HZ,
    debounce_max: 0,
    debounce_opts: &[],
    // per mouse: the ranges it reports go to State.limits (see `limits_of`)
    dpi_ranges: &[],
    max_stages: 1,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &[],
    reset: false,
    // HID++ is built for several programs at once (software id in every reply), so G HUB / Options+ need not be closed.
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[
        (VID, 0xC52B), (VID, 0xC532), (VID, 0xC534), (VID, 0xC539), (VID, 0xC53A), (VID, 0xC53F), (VID, 0xC541),
        (VID, 0xC543), (VID, 0xC545), (VID, 0xC547), (VID, 0xC54D), (VID, 0xC548), (VID, 0xC081), (VID, 0xC082),
        (VID, 0xC086), (VID, 0xC087), (VID, 0xC088), (VID, 0xC08A), (VID, 0xC08D), (VID, 0xC090), (VID, 0xC091),
        (VID, 0xC094), (VID, 0xC095), (VID, 0xC098), (VID, 0xC09A), (VID, 0xC09B),
    ],
};

// ---------------------------------------------------------------- frames (pure, tested)

/// Feature indexes of the device (0 = not present).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Feats {
    pub name: u8,
    pub battery: u8,
    pub dpi: u8,
    pub rate: u8,
    pub rate_ext: u8,
    pub dpi_old: u8,
    /// Feature version of 0x2201 (getFeature byte 2): Options+ sends the 3-byte SetSensorDPI only below version 2.
    pub dpi_old_version: u8,
    pub battery_unified: u8,
}

impl Feats {
    fn slot(&mut self, id: u16) -> Option<&mut u8> {
        match id {
            F_NAME => Some(&mut self.name),
            F_BATTERY => Some(&mut self.battery),
            F_DPI => Some(&mut self.dpi),
            F_RATE => Some(&mut self.rate),
            F_RATE_EXT => Some(&mut self.rate_ext),
            F_DPI_OLD => Some(&mut self.dpi_old),
            F_BATTERY_UNIFIED => Some(&mut self.battery_unified),
            _ => None,
        }
    }
    fn is(&self, fi: u8, id: u16) -> bool {
        let idx = match id {
            F_NAME => self.name,
            F_BATTERY => self.battery,
            F_DPI => self.dpi,
            F_RATE => self.rate,
            F_RATE_EXT => self.rate_ext,
            F_DPI_OLD => self.dpi_old,
            F_BATTERY_UNIFIED => self.battery_unified,
            _ => 0,
        };
        fi != 0 && idx == fi
    }
}

/// HID++ 2.0 request: `[report id, device index, feature index, function << 4 | swid, params..]`, zero padded.
pub fn req(long: bool, ix: u8, fi: u8, func: u8, sw: u8, params: &[u8]) -> Vec<u8> {
    let long = long || params.len() > 3;
    let mut f = vec![0u8; if long { LONG_LEN } else { SHORT_LEN }];
    f[0] = if long { LONG } else { SHORT };
    f[1] = ix;
    f[2] = fi;
    f[3] = (func << 4) | (sw & 0x0F);
    f[4..4 + params.len()].copy_from_slice(params);
    f
}

/// Every frame this driver may send, checked right before each write. Only the functions taken from Logitech's
/// documents, only sensor 0, reserved bytes zero, values inside the documented ranges.
pub fn allowed(f: &[u8], ft: &Feats) -> bool {
    let len_ok = matches!((f.first(), f.len()), (Some(&SHORT), SHORT_LEN) | (Some(&LONG), LONG_LEN));
    if !len_ok || f[3] & 0x0F != SWID || !(f[1] == WIRED_IX || (1..=6).contains(&f[1])) {
        return false;
    }
    let (fi, func, p) = (f[2], f[3] >> 4, &f[4..]);
    let zero_from = |n: usize| p[n.min(p.len())..].iter().all(|&b| b == 0);
    if fi == 0 {
        // IRoot: getFeature(one of ours) / getProtocolVersion(0, 0, pingData)
        return match func {
            0 => FEATURES.contains(&u16::from_be_bytes([p[0], p[1]])) && zero_from(2),
            1 => p[0] == 0 && p[1] == 0 && zero_from(3),
            _ => false,
        };
    }
    if ft.is(fi, F_NAME) {
        // getDeviceNameCount / getDeviceName(charIndex) / getDeviceType
        return match func {
            0 | 2 => zero_from(0),
            1 => zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_BATTERY) {
        return func == 0 && zero_from(0); // GetBatteryLevelStatus
    }
    if ft.is(fi, F_DPI) {
        return match func {
            // getSensorCapabilities(0) / getSensorDpiParameters(0)
            1 | 5 => p[0] == 0 && zero_from(1),
            // getSensorDpiRanges(0, X, reqIdx)
            2 => p[0] == 0 && p[1] == 0 && p[2] < 8 && zero_from(3),
            // setSensorDpiParameters(0, dpiX, dpiY = 0 or dpiX, lod 0..3)
            6 => {
                let x = u16::from_be_bytes([p[1], p[2]]);
                let y = u16::from_be_bytes([p[3], p[4]]);
                p[0] == 0 && (1..=57343).contains(&x) && (y == 0 || y == x) && p[5] <= 3 && zero_from(6)
            }
            _ => false,
        };
    }
    if ft.is(fi, F_RATE) {
        // GetReportRateList / GetReportRate / SetReportRate(1, 2, 4 or 8 ms)
        return match func {
            0 | 1 => zero_from(0),
            2 => [1, 2, 4, 8].contains(&p[0]) && zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_RATE_EXT) {
        // getActualReportRateList / getReportRate(wired or wireless) / setReportRate(code 0..6)
        return match func {
            1 => zero_from(0),
            2 => p[0] <= 1 && zero_from(1),
            3 => p[0] <= MAX_RATE_CODE && zero_from(1),
            _ => false,
        };
    }
    if ft.is(fi, F_DPI_OLD) {
        // GetSensorDPIList(0) / GetSensorDPI(0) / SetSensorDPI(0, dpi) in its 3-byte form (feature version < 2)
        return match func {
            1 | 2 => p[0] == 0 && zero_from(1),
            3 => {
                let dpi = u16::from_be_bytes([p[1], p[2]]);
                ft.dpi_old_version < 2 && p[0] == 0 && (1..=57343).contains(&dpi) && zero_from(3)
            }
            _ => false,
        };
    }
    if ft.is(fi, F_BATTERY_UNIFIED) {
        return func == 1 && zero_from(0); // GetStatus
    }
    false
}

#[derive(Debug, PartialEq)]
pub enum Reply {
    Ok(Vec<u8>),
    /// HID++ error code (1.0 or 2.0 numbering).
    Err(u8),
}

/// Is `r` the answer (or an error answer) to request `q`?
pub fn match_reply(q: &[u8], r: &[u8]) -> Option<Reply> {
    if r.len() < SHORT_LEN || r[1] != q[1] {
        return None;
    }
    if (r[0] == SHORT && r[2] == ERR_V1 || r[0] == LONG && r[2] == ERR_V2) && r[3] == q[2] && r[4] == q[3] {
        return Some(Reply::Err(r[5]));
    }
    ((r[0] == SHORT || r[0] == LONG) && r[2] == q[2] && r[3] == q[3]).then(|| Reply::Ok(r.to_vec()))
}

/// Battery from GetBatteryLevelStatus / its event: `[level %, next level, status]`. Level 0 = unknown.
pub fn parse_battery(p: &[u8]) -> Battery {
    let charging = matches!(p[2], 1 | 2 | 3 | 4);
    Battery { percent: (1..=100).contains(&p[0]).then_some(p[0]), charging }
}

/// One DPI range of the sensor: `lo..=hi` in `step`s (a single value has lo == hi).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DpiRange {
    pub lo: u16,
    pub hi: u16,
    pub step: u16,
}

/// getSensorDpiRanges payload, all chunks concatenated: values high byte first, `111x xxxx` = step to the next
/// value, `0x0000` = end of list. Returns None until the end marker has been seen.
pub fn parse_dpi_ranges(bytes: &[u8]) -> Option<Vec<DpiRange>> {
    let mut out: Vec<DpiRange> = Vec::new();
    let mut step: Option<u16> = None;
    for w in bytes.chunks_exact(2) {
        let v = u16::from_be_bytes([w[0], w[1]]);
        if v == 0 || v == 0xE000 {
            return Some(out);
        }
        if v & 0xE000 == 0xE000 {
            step = Some(v & 0x1FFF);
            continue;
        }
        match (step.take(), out.last()) {
            (Some(s), Some(prev)) => {
                let lo = prev.hi;
                out.push(DpiRange { lo, hi: v, step: s });
            }
            _ => out.push(DpiRange { lo: v, hi: v, step: 1 }),
        }
    }
    None
}

/// 0x2201 GetSensorDPIList reply payload: `[sensor echo, list..]`, same value / `0xE0 step` / value coding as
/// 0x2202, ended by 0x0000 or by the end of the payload (Options+ stops at either).
pub fn parse_dpi_list_2201(payload: &[u8]) -> Option<Vec<DpiRange>> {
    if payload.first() != Some(&0) {
        return None;
    }
    let mut bytes = payload[1..].to_vec();
    bytes.truncate(bytes.len() & !1);
    bytes.extend_from_slice(&[0, 0]);
    parse_dpi_ranges(&bytes).filter(|r| !r.is_empty())
}

/// 0x1004 GetStatus reply payload: `[state of charge %, level bitmap, charging status, external power, ..]`.
/// Only the percentage is decoded: Options+ names the ChargingStatus / ExternalPowerStatus fields, but which values
/// mean "charging" is not proven (docs/logitech-protocol.md), so they are not guessed. Charging comes from the
/// cable instead (`with_cable`): a Logitech wireless mouse on its USB cable shows up as its own wired PID.
pub fn parse_unified_battery(p: &[u8]) -> Battery {
    Battery { percent: (1..=100).contains(&p[0]).then_some(p[0]), charging: false }
}

/// A battery reading with the cable taken into account: a mouse on its USB cable is charging (0x1000 also says so,
/// 0x1004's own flag is not decoded).
pub fn with_cable(mut b: Battery, cable: bool) -> Battery {
    b.charging |= cable;
    b
}

/// Why connect() saw a Logitech device but found no mouse to use.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub enum Miss {
    /// A known PID is plugged in, but it has no HID++ collection (yet).
    NoInterface,
    /// Its HID++ collections could not be opened.
    OpenFailed,
    /// Something answered, but no HID++ 2.0 mouse (a receiver with only a keyboard, an HID++ 1.0 device).
    NotAMouse,
    /// Nothing answered: the mouse sleeps, is switched off or out of range.
    Asleep,
}

/// State.error for a miss (`cable`: the device was a mouse on its cable, not a receiver).
pub fn miss_text(m: Miss, cable: bool) -> String {
    match (m, cable) {
        (Miss::NoInterface, _) => "Logitech terdeteksi, tapi interface HID++ tidak ditemukan".into(),
        (Miss::OpenFailed, _) => "receiver / mouse Logitech terdeteksi, tapi tidak bisa dibuka".into(),
        (Miss::NotAMouse, _) => "receiver Logitech ada, tapi tidak ada mouse HID++ 2.0 yang menjawab (hanya keyboard?)".into(),
        (Miss::Asleep, false) => format!("receiver ada, {ASLEEP_MSG}"),
        (Miss::Asleep, true) => format!("kabel Logitech ada, {ASLEEP_MSG}"),
    }
}

/// Logitech cables (wireless mice on their USB cable) plugged in now that connect() did not try: on the receiver,
/// one of these coming in means "reconnect, cable first" (charging, and the wired path).
pub fn new_cables(plugged: &[u16], tried: &[u16]) -> Vec<u16> {
    plugged.iter().copied().filter(|p| WIRED.contains(p) && !tried.contains(p)).collect()
}

pub fn dpi_ok(ranges: &[DpiRange], dpi: u16) -> bool {
    ranges.iter().any(|r| (r.lo..=r.hi).contains(&dpi) && (dpi - r.lo) % r.step.max(1) == 0)
}

/// The mouse's DPI ranges as the window's `driver::DpiRange`s: sorted, non-overlapping, each value of the mouse's
/// list exactly once. The HID++ list shares the joint value between neighbours (`100, E001, 1000, E064, 32000` =
/// 100..1000 by 1 and 1000..32000 by 100), so a range that starts on the previous one's last value starts one step on.
pub fn ui_ranges(ranges: &[DpiRange]) -> Vec<super::DpiRange> {
    let mut out: Vec<super::DpiRange> = Vec::new();
    for r in ranges {
        let step = r.step.max(1);
        let mut min = r.lo;
        if let Some(prev) = out.last() {
            if min <= prev.max {
                // first value of this range above the previous range
                let skip = (prev.max - min) / step + 1;
                match skip.checked_mul(step).and_then(|n| min.checked_add(n)) {
                    Some(m) => min = m,
                    None => continue,
                }
            }
        }
        if min > r.hi {
            continue;
        }
        let max = r.hi - (r.hi - min) % step;
        out.push(super::DpiRange { min, max, step: if min == max { 1 } else { step } });
    }
    out
}

/// What this connection takes, for State.limits: the rate indexes read from the mouse as Hz, and its DPI ranges.
/// An empty rate list (no report-rate feature) is published as such: `validate` then refuses every rate change.
pub fn limits_of(rates: &[u8], ranges: &[DpiRange]) -> Limits {
    let rates_hz = rates.iter().filter_map(|&i| RATES_HZ.get((i as usize).wrapping_sub(1)).copied()).collect();
    let dpi = ui_ranges(ranges);
    Limits { rates_hz: Some(rates_hz), dpi_ranges: (!dpi.is_empty()).then_some(dpi), debounce_opts: None }
}

/// 0x8060 SetReportRate value (ms) for a rate index, if 0x8060 can express it.
pub fn rate_ms(rate_idx: u8) -> Option<u8> {
    match rate_idx {
        1 => Some(8),
        2 => Some(4),
        3 => Some(2),
        4 => Some(1),
        _ => None,
    }
}

/// 0x8060 GetReportRate (ms) -> rate index.
pub fn rate_idx_from_ms(ms: u8) -> u8 {
    (1..=4).find(|&i| rate_ms(i) == Some(ms)).unwrap_or(0)
}

/// 0x8060 GetReportRateList bitmap (bit n = n+1 ms) -> rate indexes.
pub fn rates_from_ms_list(bits: u8) -> Vec<u8> {
    (1..=4).filter(|&i| rate_ms(i).is_some_and(|ms| bits & (1 << (ms - 1)) != 0)).collect()
}

/// 0x8061 report rate bitmap (bit n = code n) -> rate indexes.
pub fn rates_from_ext_list(bits: u16) -> Vec<u8> {
    (0..=MAX_RATE_CODE).filter(|c| bits & (1 << c) != 0).map(|c| c + 1).collect()
}

// ---------------------------------------------------------------- I/O

#[derive(Debug)]
enum XErr {
    Io(String),
    NoReply,
    Hidpp(u8),
    Refused,
}

/// One Logitech USB device that has HID++ collections.
struct Found {
    pid: u16,
    /// Receiver kind ("Unifying", ...); None for a mouse on its cable.
    receiver: Option<&'static str>,
    short: Option<String>,
    long: Option<String>,
}

/// HID++ short and long collections of `pid`: the legacy scheme (page FF00, usage 1 / 2) or the modern one
/// (page FF43, usage 0xNN01 / 0xNN02, NN = bitmap of the report types the device has).
fn collections(pid: u16) -> (Option<String>, Option<String>) {
    let find = |kind: u16, nns: [u16; 4]| {
        hid::find_collection(VID, pid, None, 0xFF00, Some(kind))
            .or_else(|| nns.iter().find_map(|nn| hid::find_collection(VID, pid, None, 0xFF43, Some(nn << 8 | kind))))
    };
    (find(1, [0x01, 0x03, 0x05, 0x07]), find(2, [0x02, 0x03, 0x06, 0x07]))
}

/// Logitech devices with HID++ collections, cable first, and whether any known PID is plugged in at all. Only paths
/// are listed and queried; nothing is sent.
fn scan() -> (Vec<Found>, bool) {
    // one enumeration for all Logitech PIDs instead of one per known PID
    let plugged = hid::pids_of(VID);
    let all = WIRED.iter().map(|&p| (p, None)).chain(RECEIVERS.iter().map(|&(p, k)| (p, Some(k))));
    let known: Vec<(u16, Option<&'static str>)> = all.filter(|(pid, _)| plugged.contains(pid)).collect();
    let found = known
        .iter()
        .filter_map(|&(pid, receiver)| {
            let (short, long) = collections(pid);
            (short.is_some() || long.is_some()).then_some(Found { pid, receiver, short, long })
        })
        .collect();
    (found, !known.is_empty())
}

/// A known cable PID has its HID++ collections now (Windows adds them a moment after the PID appears).
fn has_collections(pid: u16) -> bool {
    let (short, long) = collections(pid);
    short.is_some() || long.is_some()
}

#[derive(Default)]
pub struct Logitech {
    short: Option<hid::Device>,
    long: Option<hid::Device>,
    pid: u16,
    /// Device index of the mouse (0xFF on the cable, 1..6 behind a receiver).
    ix: u8,
    receiver: Option<&'static str>,
    feats: Feats,
    /// From getSensorCapabilities: Y resolution can be set separately.
    dpi_y: bool,
    dpi_ranges: Vec<DpiRange>,
    /// Rate indexes the current connection supports.
    rates: Vec<u8>,
    ping: u8,
    /// No mouse answered on the present receivers: don't ping them again before this.
    quiet_until: Option<Instant>,
    /// Why the last connect found no mouse (repeated while quiet_until runs), and whether it was a cable.
    miss: Option<(Miss, bool)>,
    /// Cable PIDs connect() tried (see `new_cables`).
    wired_tried: Vec<u16>,
    /// Some call since the flag was cleared got no answer at all.
    no_reply: bool,
    /// A 0x1004 battery event came in: read GetStatus again in pump (the event layout itself is not proven).
    battery_event: bool,
}

impl Logitech {
    fn open(&self) -> bool {
        self.short.is_some() || self.long.is_some()
    }

    /// Send one whitelisted request and wait for its reply; notifications seen meanwhile are handled.
    fn call(&mut self, cx: &Ctx, fi: u8, func: u8, params: &[u8]) -> Result<Vec<u8>, XErr> {
        let q = req(self.short.is_none(), self.ix, fi, func, SWID, params);
        let (res, seen) = self.exchange(&q);
        for r in seen {
            self.on_input(cx, &r);
        }
        if matches!(res, Err(XErr::NoReply)) {
            self.no_reply = true;
        }
        if let Err(XErr::Io(e)) = &res {
            self.release();
            cx.update(|s| {
                s.connected = false;
                s.responding = false;
                s.error = Some(format!("koneksi terputus: {e}"));
            });
        }
        res
    }

    fn exchange(&mut self, q: &[u8]) -> (Result<Vec<u8>, XErr>, Vec<Vec<u8>>) {
        let mut seen = Vec::new();
        if !allowed(q, &self.feats) {
            return (Err(XErr::Refused), seen);
        }
        // stale input first
        for dev in [self.short.as_mut(), self.long.as_mut()].into_iter().flatten() {
            if let Err(e) = drain(dev, &mut seen) {
                return (Err(XErr::Io(e)), seen);
            }
        }
        let dev = if q[0] == SHORT { self.short.as_mut() } else { self.long.as_mut() };
        let Some(dev) = dev else { return (Err(XErr::Io("tidak terhubung".into())), seen) };
        if let Err(e) = dev.write_report(q[0], &q[1..]) {
            return (Err(XErr::Io(e)), seen);
        }
        // the reply may come on either collection (a short request often gets a long reply)
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let mut buf = [0u8; 65];
        while Instant::now() < deadline {
            for dev in [self.short.as_mut(), self.long.as_mut()].into_iter().flatten() {
                match dev.read_timeout(&mut buf, 4) {
                    Ok(0) => {}
                    Ok(n) => match match_reply(q, &buf[..n]) {
                        Some(Reply::Ok(r)) => return (Ok(r), seen),
                        Some(Reply::Err(code)) => return (Err(XErr::Hidpp(code)), seen),
                        None => seen.push(buf[..n].to_vec()),
                    },
                    Err(e) => return (Err(XErr::Io(e)), seen),
                }
            }
        }
        (Err(XErr::NoReply), seen)
    }

    /// getProtocolVersion with fresh ping data: protocol number (>= 2 means HID++ 2.0).
    fn ping(&mut self, cx: &Ctx) -> Option<u8> {
        self.ping = self.ping.wrapping_add(1).max(1);
        let data = self.ping;
        let r = self.call(cx, 0, 1, &[0, 0, data]).ok()?;
        (r[6] == data).then_some(r[4])
    }

    /// Feature indexes of the mouse at `self.ix`, then whether it is a mouse (getDeviceType 3 = mouse, 5 = trackball).
    fn probe(&mut self, cx: &Ctx) -> bool {
        self.feats = Feats::default();
        for id in FEATURES {
            let Ok(r) = self.call(cx, 0, 0, &id.to_be_bytes()) else { continue };
            if let Some(slot) = self.feats.slot(id) {
                *slot = r[4];
            }
            if id == F_DPI_OLD {
                self.feats.dpi_old_version = r[6];
            }
        }
        if self.feats.name != 0 {
            let fi = self.feats.name;
            return self.call(cx, fi, 2, &[]).is_ok_and(|r| matches!(r[4], 3 | 5));
        }
        self.feats.dpi != 0 || self.feats.dpi_old != 0
    }

    fn read_name(&mut self, cx: &Ctx) -> Option<String> {
        let fi = self.feats.name;
        if fi == 0 {
            return None;
        }
        let count = self.call(cx, fi, 0, &[]).ok()?[4] as usize;
        let mut name = Vec::new();
        while name.len() < count.min(64) {
            let r = self.call(cx, fi, 1, &[name.len() as u8]).ok()?;
            let chunk = &r[4..];
            let take = chunk.len().min(count - name.len());
            if take == 0 {
                break;
            }
            name.extend_from_slice(&chunk[..take]);
        }
        let s: String = name.iter().map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { ' ' }).collect();
        let s = s.trim().to_string();
        (!s.is_empty()).then_some(s)
    }

    /// Sensor 0: capabilities and DPI ranges (static), cached for validation.
    fn read_dpi_caps(&mut self, cx: &Ctx) {
        if !self.dpi_ranges.is_empty() {
            return;
        }
        let fi = self.feats.dpi;
        if fi == 0 {
            // 0x2201 GetSensorDPIList(0)
            let old = self.feats.dpi_old;
            if old != 0 {
                if let Some(ranges) = self.call(cx, old, 1, &[0]).ok().and_then(|r| parse_dpi_list_2201(&r[4..])) {
                    self.dpi_ranges = ranges;
                }
            }
            return;
        }
        if let Ok(r) = self.call(cx, fi, 1, &[0]) {
            self.dpi_y = r[6] & 1 != 0;
        }
        let mut bytes = Vec::new();
        for i in 0..8u8 {
            let Ok(r) = self.call(cx, fi, 2, &[0, 0, i]) else { return };
            bytes.extend_from_slice(&r[7..r.len().min(LONG_LEN)]);
            if let Some(ranges) = parse_dpi_ranges(&bytes) {
                self.dpi_ranges = ranges;
                return;
            }
        }
    }

    /// (dpi X, lod) of sensor 0. With 0x2201 (GetSensorDPI: `[sensor, dpi MSB, dpi LSB, default..]`) lod is 0.
    fn read_dpi(&mut self, cx: &Ctx) -> Option<(u16, u8)> {
        let fi = self.feats.dpi;
        if fi == 0 {
            let old = self.feats.dpi_old;
            if old == 0 {
                return None;
            }
            let r = self.call(cx, old, 2, &[0]).ok()?;
            return (r[4] == 0).then(|| (u16::from_be_bytes([r[5], r[6]]), 0));
        }
        let r = self.call(cx, fi, 5, &[0]).ok()?;
        Some((u16::from_be_bytes([r[5], r[6]]), r[13]))
    }

    fn conn_type(&self) -> u8 {
        if self.receiver.is_some() { 1 } else { 0 }
    }

    /// Current rate index (0 = unknown) and the supported ones.
    fn read_rate(&mut self, cx: &Ctx) -> (u8, Vec<u8>) {
        if self.feats.rate_ext != 0 {
            let fi = self.feats.rate_ext;
            let list = self.call(cx, fi, 1, &[]).map(|r| rates_from_ext_list(u16::from_be_bytes([r[4], r[5]])));
            let cur = self.call(cx, fi, 2, &[self.conn_type()]).map(|r| if r[4] <= MAX_RATE_CODE { r[4] + 1 } else { 0 });
            return (cur.unwrap_or(0), list.unwrap_or_default());
        }
        if self.feats.rate != 0 {
            let fi = self.feats.rate;
            let list = self.call(cx, fi, 0, &[]).map(|r| rates_from_ms_list(r[4]));
            let cur = self.call(cx, fi, 1, &[]).map(|r| rate_idx_from_ms(r[4]));
            return (cur.unwrap_or(0), list.unwrap_or_default());
        }
        (0, Vec::new())
    }

    fn read_settings(&mut self, cx: &Ctx) -> Option<Settings> {
        self.read_dpi_caps(cx);
        let (dpi, _) = self.read_dpi(cx)?;
        let (rate_idx, rates) = self.read_rate(cx);
        self.rates = rates;
        let mut d = [0u16; 6];
        d[0] = dpi;
        Some(Settings {
            rate_idx,
            dpi_count: 1,
            active_stage: 1,
            dpi: d,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: Default::default(),
        })
    }

    /// Notifications: battery / DPI / report-rate events of our mouse, receiver connect (0x41) and disconnect (0x40).
    fn on_input(&mut self, cx: &Ctx, r: &[u8]) {
        if r.len() < SHORT_LEN || r[1] != self.ix {
            return;
        }
        if r[0] == SHORT && (r[2] == 0x40 || r[2] == 0x41) {
            // 0x41 r1 bit 6 = link not established (out of range / asleep)
            let up = r[2] == 0x41 && r[4] & 0x40 == 0;
            if up != cx.state().responding {
                cx.update(|s| s.responding = up);
            }
            return;
        }
        if r[3] & 0x0F != 0 {
            return; // a reply to some software, not an event
        }
        let fi = r[2];
        if self.feats.is(fi, F_BATTERY_UNIFIED) && self.feats.battery == 0 {
            // 0x1004 battery event: its payload layout is not proven, so it only triggers a proven GetStatus read
            self.battery_event = true;
            return;
        }
        if r[3] >> 4 != 0 {
            return; // only event 0 of the other features is used
        }
        if self.feats.is(fi, F_BATTERY) {
            let b = with_cable(parse_battery(&r[4..]), self.receiver.is_none());
            cx.update(|s| {
                s.battery = Some(b);
                s.responding = true;
            });
        } else if self.feats.is(fi, F_DPI) && r.len() >= 7 && r[4] == 0 {
            let dpi = u16::from_be_bytes([r[5], r[6]]);
            cx.update_event(
                |s| {
                    if let Some(st) = s.settings.as_mut() {
                        st.dpi[0] = dpi;
                    }
                    s.responding = true;
                },
                Event::DpiButton(1),
            );
        } else if self.feats.is(fi, F_RATE_EXT) && r.len() >= 6 && r[4] == self.conn_type() && r[5] <= 6 {
            let idx = if r[5] <= MAX_RATE_CODE { r[5] + 1 } else { 0 };
            cx.update(|s| {
                if let Some(st) = s.settings.as_mut() {
                    st.rate_idx = idx;
                }
            });
        }
    }

    /// Puts the rates / DPI ranges read from this mouse in State.limits (only when they changed).
    fn publish_limits(&self, cx: &Ctx) {
        let l = limits_of(&self.rates, &self.dpi_ranges);
        if cx.state().limits.as_ref() != Some(&l) {
            cx.update(|s| s.limits = Some(l));
        }
    }

    /// connect() found a Logitech device but no mouse: say why in State.error. If this driver's mouse was the one
    /// shown (receiver still in, mouse asleep), stay "connected, not responding" (`Failed`) instead of a false
    /// "Mouse terputus"; otherwise `Absent`, so the worker and the other drivers carry on as before.
    fn missed(&self, cx: &Ctx, m: Miss, cable: bool) -> Connect {
        let st = cx.state();
        let ours = keep_connected(st.connected, st.caps.as_ref().map(|c| c.id));
        let text = miss_text(m, cable);
        if st.error.as_deref() != Some(text.as_str()) || (ours && st.responding) {
            cx.update(|s| {
                s.error = Some(text);
                if ours {
                    s.responding = false;
                }
            });
        }
        if ours { Connect::Failed } else { Connect::Absent }
    }

    fn err_text(e: XErr, what: &str) -> String {
        match e {
            XErr::NoReply => format!("{what}: mouse tidak merespon (sleep / jauh dari receiver?)"),
            XErr::Hidpp(5) => format!("{what}: ditolak mouse (mode onboard aktif? atur di app resmi dulu)"),
            XErr::Hidpp(c) => format!("{what}: mouse menolak (kode HID++ {c})"),
            XErr::Refused => format!("{what}: perintah tidak ada di whitelist"),
            XErr::Io(m) => format!("{what}: {m}"),
        }
    }

    fn validate(&self, new: &Settings, cur: &Settings) -> Result<(), String> {
        if new.dpi_count != 1 || new.active_stage != 1 {
            return Err("mouse Logitech hanya punya 1 DPI aktif".into());
        }
        if new.dpi[0] != cur.dpi[0] && !dpi_ok(&self.dpi_ranges, new.dpi[0]) {
            return Err(format!("DPI {} tidak didukung mouse ini", new.dpi[0]));
        }
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx && !self.rates.contains(&new.rate_idx) {
            return Err("polling rate itu tidak didukung koneksi ini".into());
        }
        if new.scroll_reversed != cur.scroll_reversed || new.debounce_ms != cur.debounce_ms || !new.extras.is_empty() {
            return Err("setting itu belum didukung untuk Logitech".into());
        }
        Ok(())
    }
}

/// A miss keeps the "connected" state only when the Logitech mouse is the one State shows as connected.
pub fn keep_connected(connected: bool, caps_id: Option<&str>) -> bool {
    connected && caps_id == Some(CAPS.id)
}

/// read_all's error line: None when the settings were read; a mouse that sent no answer at all is asleep, not
/// missing a feature.
pub fn read_error(ok: bool, asleep: bool, has_dpi: bool) -> Option<String> {
    match (ok, asleep, has_dpi) {
        (true, _, _) => None,
        (false, true, _) => Some(ASLEEP_MSG.into()),
        (false, false, false) => Some("DPI mouse ini belum bisa dibaca (butuh fitur HID++ 0x2201 / 0x2202)".into()),
        (false, false, true) => Some("DPI mouse ini belum bisa dibaca (mouse menolak permintaannya)".into()),
    }
}

/// Read everything already waiting on `dev` into `out`.
fn drain(dev: &mut hid::Device, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
    let mut buf = [0u8; 65];
    loop {
        match dev.read_timeout(&mut buf, 0)? {
            0 => return Ok(()),
            n => out.push(buf[..n].to_vec()),
        }
    }
}

impl Driver for Logitech {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    /// Cable first, then receivers. Behind a receiver, device indexes 1..6 are pinged (Logitech's own tool does the
    /// same); the first HID++ 2.0 device that says it is a mouse is used. A receiver whose mouse sleeps is pinged
    /// again after QUIET_RETRY; meanwhile State.error says why (see `missed`).
    fn connect(&mut self, cx: &Ctx) -> Connect {
        if self.quiet_until.is_some_and(|t| Instant::now() < t) {
            return match self.miss {
                Some((m, cable)) => self.missed(cx, m, cable),
                None => Connect::Absent,
            };
        }
        let (found, known) = scan();
        if found.is_empty() {
            self.miss = None;
            return if known { self.missed(cx, Miss::NoInterface, false) } else { Connect::Absent };
        }
        self.wired_tried = found.iter().filter(|f| f.receiver.is_none()).map(|f| f.pid).collect();
        // the most telling reason over every device tried (a sleeping mouse beats a keyboard-only receiver)
        let mut miss: Option<(Miss, bool)> = None;
        let mut note = |m: Miss, cable: bool| {
            if miss.is_none_or(|(old, _)| m > old) {
                miss = Some((m, cable));
            }
        };
        for f in found {
            let open = |p: &Option<String>| p.as_deref().and_then(|p| hid::Device::open(p).ok());
            self.short = open(&f.short);
            self.long = open(&f.long);
            if !self.open() {
                note(Miss::OpenFailed, f.receiver.is_none());
                continue;
            }
            let mut answered = false;
            self.pid = f.pid;
            self.receiver = f.receiver;
            self.dpi_ranges.clear();
            self.rates.clear();
            let indexes: Vec<u8> = if f.receiver.is_some() { (1..=6).collect() } else { vec![WIRED_IX] };
            for ix in indexes {
                self.ix = ix;
                self.feats = Feats::default();
                let proto = self.ping(cx);
                answered |= proto.is_some();
                if proto.is_some_and(|p| p >= 2) && self.probe(cx) {
                    self.quiet_until = None;
                    self.miss = None;
                    let mode = f.receiver.unwrap_or(MODE_CABLE);
                    // a mouse on its cable without 0x1000 / 0x1004 has no battery reading at all
                    let no_battery = f.receiver.is_none() && self.feats.battery == 0 && self.feats.battery_unified == 0;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = f.receiver.is_none();
                        s.mode = Some(mode.into());
                        s.error = None;
                        s.battery_none = no_battery;
                    });
                    return Connect::Ok;
                }
                if !self.open() {
                    break; // I/O error: device gone
                }
            }
            note(if answered { Miss::NotAMouse } else { Miss::Asleep }, f.receiver.is_none());
            self.release();
        }
        self.quiet_until = Some(Instant::now() + QUIET_RETRY);
        self.miss = miss;
        match miss {
            Some((m, cable)) => self.missed(cx, m, cable),
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.open()
    }

    fn release(&mut self) {
        self.short = None;
        self.long = None;
        self.feats = Feats::default();
    }

    /// Our PID left, or (while on the receiver) the USB cable of a Logitech mouse came in: reconnect, cable first, so
    /// the wired path and the charging flag follow. A cable already tried at connect does not count again until it is
    /// pulled out, and one whose HID++ collections Windows has not added yet counts once they are there.
    fn plug_changed(&mut self) -> bool {
        let plugged = hid::pids_of(VID);
        if !plugged.contains(&self.pid) {
            return true;
        }
        self.wired_tried.retain(|p| plugged.contains(p));
        self.receiver.is_some() && new_cables(&plugged, &self.wired_tried).into_iter().any(has_collections)
    }

    fn read_all(&mut self, cx: &Ctx) {
        self.no_reply = false;
        let name = self.read_name(cx);
        let bat = self.read_battery(cx);
        let set = self.read_settings(cx);
        let max_dpi = self.dpi_ranges.iter().map(|r| r.hi).max().unwrap_or(CAPS.dpi_max);
        if set.is_some() {
            self.publish_limits(cx);
        }
        let receiver = self.receiver.unwrap_or("").to_string();
        let ok = set.is_some();
        let asleep = !ok && self.no_reply;
        let has_dpi = self.feats.dpi != 0 || self.feats.dpi_old != 0;
        cx.update(|s| {
            if let Some(n) = name {
                s.firmware = Some(Firmware { name: n.clone(), receiver, mouse: String::new(), model: n, max_dpi });
            }
            if bat.is_some() {
                s.battery = bat;
            }
            if set.is_some() {
                s.settings = set;
            }
            s.responding = ok || (s.responding && !asleep);
            s.error = read_error(ok, asleep, has_dpi);
        });
    }

    /// 0x1000 or 0x1004 battery; mice with neither only get a ping, so a waking mouse is still noticed.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let (fi, func, unified) = match (self.feats.battery, self.feats.battery_unified) {
            (0, 0) => {
                let up = self.ping(cx).is_some();
                if up != cx.state().responding {
                    cx.update(|s| s.responding = up);
                }
                return None;
            }
            (0, u) => (u, 1, true),
            (b, _) => (b, 0, false),
        };
        let cable = self.receiver.is_none();
        match self.call(cx, fi, func, &[]) {
            Ok(r) => {
                self.battery_event = false;
                let b = if unified { parse_unified_battery(&r[4..]) } else { parse_battery(&r[4..]) };
                Some(with_cable(b, cable))
            }
            Err(_) => {
                if cx.state().responding {
                    cx.update(|s| s.responding = false);
                }
                None
            }
        }
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut inputs = Vec::new();
        let failed = [self.short.as_mut(), self.long.as_mut()].into_iter().flatten().find_map(|dev| drain(dev, &mut inputs).err());
        if let Some(e) = failed {
            self.release();
            cx.update(|s| {
                s.connected = false;
                s.responding = false;
                s.error = Some(format!("koneksi terputus: {e}"));
            });
            return;
        }
        for r in inputs {
            self.on_input(cx, &r);
        }
        // a 0x1004 battery event: read the status again through the proven GetStatus
        if self.battery_event && self.open() {
            if let Some(b) = self.read_battery(cx) {
                cx.update(|s| {
                    s.battery = Some(b);
                    s.responding = true;
                });
            }
            self.battery_event = false;
        }
    }

    /// Host-mode DPI (0x2202 setSensorDpiParameters, else 0x2201 SetSensorDPI) and report rate (0x8061 / 0x8060
    /// setReportRate), then read back.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        self.no_reply = false;
        let cur = match self.read_settings(cx) {
            Some(c) => c,
            None if self.no_reply => return Err(format!("baca setting: {ASLEEP_MSG}; tidak ada yang ditulis")),
            None => return Err("baca setting: DPI mouse ini belum bisa dibaca".into()),
        };
        self.validate(&new, &cur)?;
        if new.dpi[0] != cur.dpi[0] {
            let (_, lod) = self.read_dpi(cx).ok_or("baca DPI gagal")?;
            let [hi, lo] = new.dpi[0].to_be_bytes();
            if self.feats.dpi != 0 {
                let [yh, yl] = if self.dpi_y { [hi, lo] } else { [0, 0] };
                let fi = self.feats.dpi;
                self.call(cx, fi, 6, &[0, hi, lo, yh, yl, lod]).map_err(|e| Self::err_text(e, "tulis DPI"))?;
            } else if self.feats.dpi_old_version < 2 {
                let fi = self.feats.dpi_old;
                self.call(cx, fi, 3, &[0, hi, lo]).map_err(|e| Self::err_text(e, "tulis DPI"))?;
            } else {
                return Err("tulis DPI: versi fitur 0x2201 mouse ini belum didukung".into());
            }
        }
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
            if self.feats.rate_ext != 0 {
                let fi = self.feats.rate_ext;
                self.call(cx, fi, 3, &[new.rate_idx - 1]).map_err(|e| Self::err_text(e, "tulis polling"))?;
            } else {
                let ms = rate_ms(new.rate_idx).ok_or("polling rate itu tidak didukung")?;
                let fi = self.feats.rate;
                self.call(cx, fi, 2, &[ms]).map_err(|e| Self::err_text(e, "tulis polling"))?;
            }
        }
        let after = self.read_settings(cx).ok_or("read-back gagal")?;
        self.publish_limits(cx);
        cx.update(|s| {
            s.settings = Some(after.clone());
            s.responding = true;
            s.error = None;
        });
        if after.dpi[0] != new.dpi[0] || (new.rate_idx != KEEP && after.rate_idx != new.rate_idx) {
            return Err("read-back tidak cocok dengan yang ditulis".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    /// Frames from Logitech's own transaction log on a C52B receiver (HID++ 2.0 draft 2012-06-04, last pages).
    #[test]
    fn frames_match_logitech_log() {
        // ping device 2 with sw id 0: "10 02 00 10 00 00 AA"
        assert_eq!(req(false, 0x02, 0, 1, 0, &[0, 0, 0xAA]), hex("10 02 00 10 00 00 AA"));
        // GetProtocolVersion, sw id E: "10 02 00 1E 00 00 AA" -> "11 02 00 1E 02 00 AA 00.."
        let q = req(false, 0x02, 0, 1, 0xE, &[0, 0, 0xAA]);
        assert_eq!(q, hex("10 02 00 1E 00 00 AA"));
        let r = hex("11 02 00 1E 02 00 AA 00 00 00 00 00 00 00 00 00 00 00 00 00");
        assert_eq!(match_reply(&q, &r), Some(Reply::Ok(r.clone())));
        // GetFeature(0x0003), sw id E: "10 02 00 0E 00 03 00" -> "11 02 00 0E 03 00 .."
        let q = req(false, 0x02, 0, 0, 0xE, &[0x00, 0x03]);
        assert_eq!(q, hex("10 02 00 0E 00 03 00"));
        assert!(matches!(match_reply(&q, &hex("11 02 00 0E 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00")), Some(Reply::Ok(_))));
        // empty slot: "10 01 8F 00 10 09 00" answers the ping to device 1 with error 9
        let q = req(false, 0x01, 0, 1, 0, &[0, 0, 0xAA]);
        assert_eq!(match_reply(&q, &hex("10 01 8F 00 10 09 00")), Some(Reply::Err(9)));
        // another device's answer is not ours
        assert_eq!(match_reply(&q, &hex("10 03 8F 00 10 09 00")), None);
    }

    fn feats() -> Feats {
        Feats { name: 2, battery: 3, dpi: 4, rate: 0, rate_ext: 5, ..Default::default() }
    }

    /// Layouts read from the official Logi Options+ agent (logioptionsplus_agent.exe, devio::Feature2201AdjustableDPI
    /// and devio::Feature1004UnifiedBattery: function index in edx, parameter / reply bytes as the code builds and
    /// reads them; see docs/logitech-protocol.md for the addresses).
    #[test]
    fn options_plus_frames() {
        let ft = Feats { dpi_old: 7, battery_unified: 8, ..Default::default() };
        // 0x2201 GetSensorDPIList(0) = fn 1, GetSensorDPI(0) = fn 2, SetSensorDPI(0, 1600) = fn 3 [0, 06, 40]
        let list = req(false, 1, 7, 1, SWID, &[0]);
        let get = req(false, 1, 7, 2, SWID, &[0]);
        let set = req(false, 1, 7, 3, SWID, &[0, 0x06, 0x40]);
        assert_eq!(list, hex("10 01 07 1A 00 00 00"));
        assert_eq!(get, hex("10 01 07 2A 00 00 00"));
        assert_eq!(set, hex("10 01 07 3A 00 06 40"));
        assert!(allowed(&list, &ft) && allowed(&get, &ft) && allowed(&set, &ft));
        // the 3-byte SetSensorDPI is only what Options+ sends below feature version 2; sensor 1, dpi 0 never
        assert!(!allowed(&set, &Feats { dpi_old_version: 2, ..ft }));
        assert!(!allowed(&req(false, 1, 7, 2, SWID, &[1]), &ft));
        assert!(!allowed(&req(false, 1, 7, 3, SWID, &[0, 0, 0]), &ft));
        assert!(!allowed(&req(false, 1, 7, 0, SWID, &[]), &ft));
        assert!(!allowed(&req(true, 1, 7, 3, SWID, &[0, 0x06, 0x40, 1]), &ft)); // the 4-byte (dpiLevel) form
        // GetSensorDPI reply: [sensor, dpi MSB, dpi LSB, default MSB, default LSB]
        let r = hex("11 01 07 2A 00 06 40 03 20 00 00 00 00 00 00 00 00 00 00 00");
        assert_eq!(match_reply(&get, &r), Some(Reply::Ok(r.clone())));
        assert_eq!(u16::from_be_bytes([r[5], r[6]]), 1600);
        // GetSensorDPIList payload: sensor echo, 200, step 0xE032 (50), 4000, end
        let ranges = parse_dpi_list_2201(&hex("00 00 C8 E0 32 0F A0 00 00 00 00 00 00 00 00 00")).unwrap();
        assert_eq!(ranges.last(), Some(&DpiRange { lo: 200, hi: 4000, step: 50 }));
        assert!(dpi_ok(&ranges, 1600) && !dpi_ok(&ranges, 1625) && !dpi_ok(&ranges, 4050));
        // a list that fills the payload without a 0x0000 also ends there; a wrong sensor echo is refused
        assert!(parse_dpi_list_2201(&hex("00 01 90 03 20 06 40 0C 80 19 00 32 00 64 00 7D")).is_some());
        assert_eq!(parse_dpi_list_2201(&hex("01 00 C8 00 00")), None);
        // 0x1004 GetStatus = fn 1, no parameters; reply [soc %, level bits, charging status, external power, ..]
        let st = req(false, 1, 8, 1, SWID, &[]);
        assert_eq!(st, hex("10 01 08 1A 00 00 00"));
        assert!(allowed(&st, &ft));
        assert!(!allowed(&req(false, 1, 8, 0, SWID, &[]), &ft)); // capabilities: not needed
        assert!(!allowed(&req(false, 1, 8, 2, SWID, &[]), &ft));
        assert_eq!(parse_unified_battery(&[73, 0x04, 0, 0]), Battery { percent: Some(73), charging: false });
        assert_eq!(parse_unified_battery(&[0, 0x02, 0, 0]), Battery { percent: None, charging: false });
    }

    #[test]
    fn whitelist() {
        let ft = feats();
        let ok = |f: Vec<u8>| allowed(&f, &ft);
        // IRoot: our features only, ping with any data
        assert!(ok(req(false, 1, 0, 0, SWID, &F_DPI.to_be_bytes())));
        assert!(!ok(req(false, 1, 0, 0, SWID, &0x00D0u16.to_be_bytes()))); // DFU: never
        assert!(!ok(req(false, 1, 0, 0, SWID, &0x8100u16.to_be_bytes()))); // onboard profiles: never
        assert!(ok(req(false, 1, 0, 1, SWID, &[0, 0, 0x5A])));
        assert!(!ok(req(false, 1, 0, 2, SWID, &[])));
        // other software id, device index 0 / 7, wrong length
        assert!(!ok(req(false, 1, 0, 1, 0x0E, &[0, 0, 1])));
        assert!(!ok(req(false, 0, 0, 1, SWID, &[0, 0, 1])));
        assert!(!ok(req(false, 7, 0, 1, SWID, &[0, 0, 1])));
        assert!(!ok(hex("10 01 00 1A 00 00")));
        // name / battery reads
        assert!(ok(req(false, 1, 2, 1, SWID, &[16])));
        assert!(!ok(req(false, 1, 2, 3, SWID, &[])));
        assert!(ok(req(false, 1, 3, 0, SWID, &[])));
        assert!(!ok(req(false, 1, 3, 1, SWID, &[])));
        // DPI: reads of sensor 0, set with sane values only, nothing else (calibration, LED)
        assert!(ok(req(false, 1, 4, 5, SWID, &[0])));
        assert!(!ok(req(false, 1, 4, 5, SWID, &[1])));
        assert!(ok(req(false, 1, 4, 2, SWID, &[0, 0, 1])));
        assert!(ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0, 0, 2])));
        assert!(ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0x06, 0x40, 0])));
        assert!(!ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0x03, 0x20, 0])));
        assert!(!ok(req(true, 1, 4, 6, SWID, &[0, 0, 0, 0, 0, 0])));
        assert!(!ok(req(true, 1, 4, 6, SWID, &[0, 0x06, 0x40, 0, 0, 4])));
        assert!(!ok(req(true, 1, 4, 9, SWID, &[0, 0, 0])));
        // 0x8061: set codes 0..6 only; 0x8060 absent here so its index is unknown
        assert!(ok(req(false, 1, 5, 3, SWID, &[3])));
        assert!(!ok(req(false, 1, 5, 3, SWID, &[7])));
        assert!(ok(req(false, 1, 5, 2, SWID, &[1])));
        assert!(!ok(req(false, 1, 6, 0, SWID, &[])));
        let ft2 = Feats { rate: 6, ..ft };
        assert!(allowed(&req(false, 1, 6, 2, SWID, &[1]), &ft2));
        assert!(!allowed(&req(false, 1, 6, 2, SWID, &[3]), &ft2));
    }

    /// Byte layout of the official feature documents.
    #[test]
    fn documented_layouts() {
        // 0x2202 setSensorDpiParameters(sensor 0, 1600, Y 0, lod 2): 0 | 06 40 | 00 00 | 02, long because 6 params
        let f = req(false, 0xFF, 4, 6, SWID, &[0, 0x06, 0x40, 0, 0, 2]);
        assert_eq!(f, hex("11 FF 04 6A 00 06 40 00 00 02 00 00 00 00 00 00 00 00 00 00"));
        // 0x8061 setReportRate(3 = 1 kHz), 0x8060 SetReportRate(1 ms)
        assert_eq!(req(false, 1, 5, 3, SWID, &[3]), hex("10 01 05 3A 03 00 00"));
        assert_eq!(req(false, 1, 6, 2, SWID, &[1]), hex("10 01 06 2A 01 00 00"));
        // 0x8061 example "supports 2KHz and 1KHz, it returns 0x0018"
        assert_eq!(rates_from_ext_list(0x0018), vec![4, 5]);
        // 0x8060 bit0 = 1 ms ... bit7 = 8 ms
        assert_eq!(rates_from_ms_list(0b1000_1011), vec![1, 2, 3, 4]);
        assert_eq!(rate_idx_from_ms(8), 1);
        assert_eq!(rate_idx_from_ms(3), 0);
        // 0x1000: level %, next level, status (1 = recharging)
        assert_eq!(parse_battery(&[50, 30, 0]), Battery { percent: Some(50), charging: false });
        assert_eq!(parse_battery(&[0, 0, 1]), Battery { percent: None, charging: true });
    }

    /// The three examples of getSensorDpiRanges in the 0x2202 document.
    #[test]
    fn dpi_ranges_from_doc() {
        let pws = parse_dpi_ranges(&hex("01 90 03 20 04 B0 00 00")).unwrap();
        assert_eq!(pws.len(), 3);
        assert!(dpi_ok(&pws, 800) && !dpi_ok(&pws, 1000));
        let gaming = parse_dpi_ranges(&hex("00 64 E0 01 03 E8 E0 64 7D 00 00 00")).unwrap();
        assert_eq!(gaming, vec![
            DpiRange { lo: 100, hi: 100, step: 1 },
            DpiRange { lo: 100, hi: 1000, step: 1 },
            DpiRange { lo: 1000, hi: 32000, step: 100 },
        ]);
        assert!(dpi_ok(&gaming, 101) && dpi_ok(&gaming, 1600) && !dpi_ok(&gaming, 1650) && !dpi_ok(&gaming, 32100));
        // split over two answers: payload bytes 3..15 of request 0, then of request 1
        let r0 = hex("00 64 E0 01 00 C8 E0 02 01 F4 E0 05 03");
        let r1 = hex("E8 E0 0A 07 D0 E0 14 13 88 00 00 00 00");
        assert_eq!(parse_dpi_ranges(&r0), None);
        let all = parse_dpi_ranges(&[r0, r1].concat()).unwrap();
        assert_eq!(all.iter().map(|r| r.hi).max(), Some(5000));
        assert!(dpi_ok(&all, 1990) && !dpi_ok(&all, 1995));
    }

    /// State.limits accepts exactly what `validate` accepts: every DPI value of the ranges, nothing else.
    #[test]
    fn limits_match_validation() {
        let lists = [
            parse_dpi_ranges(&hex("01 90 03 20 04 B0 00 00")).unwrap(),
            parse_dpi_ranges(&hex("00 64 E0 01 03 E8 E0 64 7D 00 00 00")).unwrap(),
            parse_dpi_ranges(&hex("00 64 E0 01 00 C8 E0 02 01 F4 E0 05 03 E8 E0 0A 07 D0 E0 14 13 88 00 00")).unwrap(),
            parse_dpi_list_2201(&hex("00 00 C8 E0 32 0F A0 00 00")).unwrap(),
            // a range whose end is off its step: the last value is the last step
            vec![DpiRange { lo: 100, hi: 100, step: 1 }, DpiRange { lo: 100, hi: 1030, step: 50 }],
        ];
        for ranges in &lists {
            let ui = ui_ranges(ranges);
            for w in ui.windows(2) {
                assert!(w[0].max < w[1].min, "{ui:?} sorted, not overlapping");
            }
            for r in &ui {
                assert!(r.min <= r.max && (r.max - r.min) % r.step == 0);
            }
            for v in 0..=33000u16 {
                assert_eq!(ui.iter().any(|r| r.contains(v)), dpi_ok(ranges, v), "dpi {v} in {ranges:?}");
            }
        }
        let gaming = ui_ranges(&lists[1]);
        assert_eq!(gaming, vec![
            crate::driver::DpiRange { min: 100, max: 100, step: 1 },
            crate::driver::DpiRange { min: 101, max: 1000, step: 1 },
            crate::driver::DpiRange { min: 1100, max: 32000, step: 100 },
        ]);
        assert_eq!(ui_ranges(&lists[4]).last().unwrap().max, 1000);
        // boundaries refused by both
        assert!(!dpi_ok(&lists[1], 99) && !dpi_ok(&lists[1], 1050) && !dpi_ok(&lists[1], 32100));
        assert!(!dpi_ok(&lists[3], 150) && !dpi_ok(&lists[3], 4050));
    }

    #[test]
    fn limits_rates_in_hz() {
        // 0x8061 "2 kHz and 1 kHz"; 0x8060 125..1000; nothing read = no rate change possible
        let l = limits_of(&rates_from_ext_list(0x0018), &[]);
        assert_eq!(l.rates_hz, Some(vec![1000, 2000]));
        assert_eq!(l.dpi_ranges, None);
        assert_eq!(limits_of(&rates_from_ms_list(0b1000_1011), &[]).rates_hz, Some(vec![125, 250, 500, 1000]));
        assert_eq!(limits_of(&rates_from_ext_list(0x003F), &[]).rates_hz, Some(RATES_HZ.to_vec()));
        assert_eq!(limits_of(&[], &[]).rates_hz, Some(vec![]));
        // every Hz published is one of the caps' rates, at the index validate() takes
        for i in rates_from_ext_list(0x007F) {
            assert_eq!(CAPS.rates_hz[i as usize - 1], RATES_HZ[i as usize - 1]);
        }
        assert_eq!(CAPS.max_stages, 1);
    }

    fn set(dpi: u16, rate_idx: u8) -> Settings {
        let mut d = [0u16; 6];
        d[0] = dpi;
        Settings { rate_idx, dpi_count: 1, active_stage: 1, dpi: d, scroll_reversed: false, debounce_ms: 0, extras: Default::default() }
    }

    fn cx() -> Ctx {
        use std::sync::{Arc, Mutex};
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_: &crate::device::State, _: Event| {}) }
    }

    /// rate_idx 0 (KEEP) leaves the rate alone: a DPI-only change is not refused, also with no rate list at all.
    #[test]
    fn rate_keep_on_apply() {
        let ranges = vec![DpiRange { lo: 100, hi: 25600, step: 50 }];
        let lg = Logitech { dpi_ranges: ranges.clone(), rates: vec![1, 2, 3, 4], ..Default::default() };
        assert!(lg.validate(&set(1600, KEEP), &set(800, 4)).is_ok());
        assert!(lg.validate(&set(1600, KEEP), &set(800, 0)).is_ok());
        let none = Logitech { dpi_ranges: ranges, rates: vec![], ..Default::default() };
        assert!(none.validate(&set(1600, KEEP), &set(800, 4)).is_ok());
        // an explicit rate is still checked against what the connection supports
        assert!(lg.validate(&set(800, 6), &set(800, 4)).is_err());
        assert!(none.validate(&set(800, 3), &set(800, 4)).is_err());
        assert!(lg.validate(&set(800, 3), &set(800, 4)).is_ok());
        // DPI still checked
        assert!(lg.validate(&set(1620, KEEP), &set(800, 4)).is_err());
    }

    /// 0x1004: percent decoded, its charging values are not (unproven); the cable makes it charging.
    #[test]
    fn unified_battery_charging_from_cable() {
        let b = parse_unified_battery(&[73, 0x04, 1, 1]);
        assert_eq!(b, Battery { percent: Some(73), charging: false });
        assert_eq!(with_cable(b.clone(), true), Battery { percent: Some(73), charging: true });
        assert_eq!(with_cable(b, false).charging, false);
        // 0x1000 keeps its own documented status, the cable only adds to it
        assert!(with_cable(parse_battery(&[50, 30, 1]), false).charging);
        assert!(with_cable(parse_battery(&[50, 30, 0]), true).charging);
    }

    /// A 0x1004 event (any function, software id 0) only flags a re-read; replies of other software are ignored.
    #[test]
    fn unified_battery_event_triggers_a_read() {
        let c = cx();
        let mut lg = Logitech { ix: 1, feats: Feats { battery_unified: 8, ..Default::default() }, ..Default::default() };
        lg.on_input(&c, &hex("11 01 08 00 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(lg.battery_event);
        lg.battery_event = false;
        lg.on_input(&c, &hex("11 01 08 1B 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(!lg.battery_event, "a reply to another program's request (swid B)");
        lg.on_input(&c, &hex("11 02 08 00 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(!lg.battery_event, "another device index");
        // with 0x1000 present, 0x1004 is not the battery in use
        let mut both = Logitech { ix: 1, feats: Feats { battery: 5, battery_unified: 8, ..Default::default() }, ..Default::default() };
        both.on_input(&c, &hex("11 01 08 00 32 02 00 00 00 00 00 00 00 00 00 00 00 00 00 00"));
        assert!(!both.battery_event);
        // 0x1000 event on the cable: charging from the cable even when the status byte says discharging
        let mut wired = Logitech { ix: WIRED_IX, feats: Feats { battery: 5, ..Default::default() }, ..Default::default() };
        wired.on_input(&c, &hex("10 FF 05 00 3C 00 00"));
        assert_eq!(c.state().battery, Some(Battery { percent: Some(60), charging: true }));
    }

    /// Receiver present but nothing to use: a reason in State.error; "connected" is kept only for our own mouse.
    #[test]
    fn connect_miss_says_why() {
        assert_eq!(miss_text(Miss::Asleep, false), "receiver ada, mouse tidak menjawab (tidur?)");
        assert!(miss_text(Miss::Asleep, true).contains("tidak menjawab"));
        assert!(miss_text(Miss::NoInterface, false).contains("interface HID++"));
        assert!(miss_text(Miss::NotAMouse, false).contains("keyboard"));
        // the most telling reason wins over the others
        assert!(Miss::Asleep > Miss::NotAMouse && Miss::NotAMouse > Miss::OpenFailed && Miss::OpenFailed > Miss::NoInterface);
        assert!(keep_connected(true, Some("logitech")));
        assert!(!keep_connected(true, Some("spirit")));
        assert!(!keep_connected(false, Some("logitech")));
        assert!(!keep_connected(true, None));

        // ours and shown connected: Failed (stays connected, not responding, no "Mouse terputus"); reason set
        let c = cx();
        c.update(|s| {
            s.connected = true;
            s.responding = true;
            s.caps = Some(CAPS.clone());
        });
        let lg = Logitech::default();
        assert!(matches!(lg.missed(&c, Miss::Asleep, false), Connect::Failed));
        let st = c.state();
        assert!(st.connected && !st.responding);
        assert_eq!(st.error.as_deref(), Some("receiver ada, mouse tidak menjawab (tidur?)"));
        // nothing of ours shown: Absent, but still not silent
        let c = cx();
        assert!(matches!(lg.missed(&c, Miss::NotAMouse, false), Connect::Absent));
        assert!(c.state().error.is_some_and(|e| e.contains("keyboard")));
    }

    /// While on the receiver, a Logitech cable coming in is noticed; one already tried at connect is not (no loop).
    #[test]
    fn cable_coming_in_on_receiver() {
        assert_eq!(new_cables(&[0xC539, 0xC088], &[]), vec![0xC088]);
        assert!(new_cables(&[0xC539, 0xC088], &[0xC088]).is_empty());
        assert!(new_cables(&[0xC539, 0xC077], &[]).is_empty(), "not a known cable PID");
        assert!(new_cables(&[0xC539], &[]).is_empty());
    }

    /// A mouse that sends no answer reads as asleep, not as missing a DPI feature.
    #[test]
    fn no_answer_reads_as_asleep() {
        assert_eq!(read_error(true, false, true), None);
        assert_eq!(read_error(false, true, true).as_deref(), Some(ASLEEP_MSG));
        assert_eq!(read_error(false, true, false).as_deref(), Some(ASLEEP_MSG));
        assert!(read_error(false, false, false).is_some_and(|e| e.contains("0x2201")));
        assert!(read_error(false, false, true).is_some_and(|e| !e.contains("0x2201")));
    }
}
