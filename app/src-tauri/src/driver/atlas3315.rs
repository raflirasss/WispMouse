//! Press Play ATLAS 3315 (1D57:2410 over the cable, 1D57:FA60 through the 2.4 GHz dongle), Beken BK3633 chip.
//!
//! Protocol: proven only from the official Press Play Hub web driver `atlas-3315` (useDevices bundle, read as
//! text, never run). No mouse was available, so `verified: false`. Minified snippets are quoted where used.
//! - config collection: usage page 0x000B, usage 0, with feature reports (`usagePage:11,usage:0`,
//!   `transport:\`feature\``). Every report buffer starts with its report ID: 4 DPI, 5 sleep/debounce,
//!   6 polling, 12 profile, 0xA0 read request (`V={OSD:3,DPI:4,SLEEP:5,POLLING:6,...,PROFILE:12,READ_REQ:160}`).
//! - staged read: SetFeature 0xA0 `[A0, id, lenLo, lenHi, arg, 0, 0, 0]`, then GetFeature 0xA0 every 35 ms
//!   (dongle 60) until byte 1 == 1 (at most 15 / 25 polls), then GetFeature `id`. Two tries, 120 ms apart.
//! - writes: SetFeature with the whole report, rebuilt from the last read (read-modify-write). DPI and sleep
//!   carry a 16-bit byte sum (big endian), polling a bitwise complement. Applies at once, there is no save.
//!   Cable: 100 ms pause after. Dongle: the mouse answers with input report 3 `10 50 status id` (status 0 =
//!   ACK); NACK = resend after 100 ms (3 tries), ACK = 40 ms pause, no answer within 200 ms = done.
//! - input report 3 also carries DPI-button stage changes and battery ("power") events. There is no battery
//!   request, so the battery level is only known after the mouse sent such an event.
//! - settings and buttons are per onboard profile (5); we read the active profile and only touch that one. The ten macro
//!   slots are shared by all profiles. Buttons, macros and the profile switch: `atlas_keys`.
//!
//! What we send is limited by `allowed()` and `keys::macro_allowed()`: read requests for the profile / polling / DPI /
//! sleep / button / macro reports, and writes of the polling, DPI, sleep, button, macro and profile reports in exactly
//! the Hub's shape, every byte we don't understand kept as read. Never OSD (3) or anything else. No 8000 Hz exists.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::atlas_keys::{self as keys, ID_BUTTONS, ID_MACRO, ID_PROFILE};
use super::inno::{hex_text, save_backup};
use super::{check_settings, Caps, Connect, Ctx, Driver, DpiRange, Extra, Lighting, Onboard, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, MacroEvent, Settings, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

// `by=7511,xy=9232,Sy=64096` (0x1D57, 0x2410, 0xFA60)
const VID: u16 = 0x1D57;
const PID_WIRED: u16 = 0x2410;
const PID_DONGLE: u16 = 0xFA60;
const USAGE_PAGE: u16 = 0x000B;
const USAGE: u16 = 0;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

const ID_NOTIFY: u8 = 3;
const ID_DPI: u8 = 4;
const ID_SLEEP: u8 = 5;
const ID_POLLING: u8 = 6;
const ID_READ_REQ: u8 = 0xA0;
/// Feature reports we ever read.
const READABLE: [u8; 7] = [ID_READ_REQ, ID_PROFILE, ID_POLLING, ID_DPI, ID_SLEEP, ID_BUTTONS, ID_MACRO];
/// Wait after a write over the cable / for the answer through the dongle, ms (`n??(this.isDongle?200:100)`).
const WAIT: (u64, u64) = (100, 200);
/// The same for a profile switch (`this.isDongle?260:180`).
const WAIT_PROFILE: (u64, u64) = (180, 260);
/// The same after each report of a macro slot (`this.isDongle?500:300`).
const WAIT_MACRO: (u64, u64) = (300, 500);
const MISMATCH: &str = "read-back tidak cocok dengan yang ditulis";

const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 32000; // `Cy=32e3`
/// Fallback per stage for stored values outside 50..32000 (`Ty=[400,800,1600,2400,6400,16e3,2e4,32e3]`).
const DPI_FALLBACK: [u16; 8] = [400, 800, 1600, 2400, 6400, 16000, 20000, 32000];
/// (Hz, wire code) (`Dy=[{hz:125,code:8},{hz:250,code:4},{hz:500,code:2},{hz:1e3,code:1}]`). Nothing faster.
const RATES: [(u16, u8); 4] = [(125, 8), (250, 4), (500, 2), (1000, 1)];
/// Debounce choices of the Hub in ms (`ky=[2,4,6,8,10,12,16,20,30,50]`), stored as ms / 2.
const DEBOUNCE_MS: [u8; 10] = [2, 4, 6, 8, 10, 12, 16, 20, 30, 50];
/// Sleep choices in minutes (`Ay=[{value:1},{value:2},{value:3},{value:5},{value:10},{value:15},{value:30},{value:60}]`).
const SLEEP_MIN: &[(u16, &str)] = &[
    (1, "1 mnt"),
    (2, "2 mnt"),
    (3, "3 mnt"),
    (5, "5 mnt"),
    (10, "10 mnt"),
    (15, "15 mnt"),
    (30, "30 mnt"),
    (60, "60 mnt"),
];
/// The read request for the profile asks 7 bytes over the cable, 10 through the dongle
/// (`readProfile(){let e=this.isDongle?10:7;return Ry(await P(()=>this.stagedRead(V.PROFILE,e,1),2,120))}`).
const PROFILE_READ_LEN: (usize, usize) = (7, 10);
/// At most this many waiting input reports are taken in one go, so a chatty collection cannot keep us spinning.
const MAX_DRAIN: usize = 64;
/// `active_stage` when the mouse reports a stage above the ones in use: nothing selected, the stored stage is kept
/// unless the user picks one (as `compx_brands`).
const KEEP: u8 = 0;
/// stagedRead never got "ready" through the dongle: the mouse is asleep or out of range.
const ASLEEP: &str = "ATLAS 3315 tidak menjawab lewat 2.4 GHz: bangunkan mouse atau sambungkan kabel USB";

static EXTRAS: [Extra; 3] = [
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP_MIN },
];

pub static CAPS: Caps = Caps {
    id: "atlas-3315",
    name: "ATLAS 3315",
    models: &["ATLAS 3315"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    // 50 up to 10000, 100 above (`wy=[{min:50,max:1e4,step:50},{min:10100,max:32e3,step:100}]`), see dpi_ok()
    dpi_step: 50,
    rates_hz: &[125, 250, 500, 1000],
    debounce_max: 50,
    debounce_opts: &DEBOUNCE_MS,
    dpi_ranges: &[DpiRange { min: 50, max: 10000, step: 50 }, DpiRange { min: 10100, max: DPI_MAX, step: 100 }],
    // the DPI report holds 8 stages (mask bits 0..7, `Ty` has 8 fallbacks)
    max_stages: 8,
    scroll_reverse: false,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    // from the mouse's own power events only (there is no battery request)
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard {
        // one colour per DPI stage; the Hub has no effect, brightness or speed for this mouse
        lighting: Some(Lighting { stage_colors: true, effects: &[], brightness: (0, 0), speed: (0, 0) }),
        // the left button stays as it is
        remappable: &[1, 2, 3, 4, 5, 6, 7],
        button_actions: keys::ACTIONS,
        macro_slots: keys::MACRO_SLOTS as u8,
        macro_min_events: 2,
        macro_max_events: keys::MACRO_MAX_EVENTS as u8,
        macro_max_delay: keys::MACRO_MAX_DELAY,
        macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, keys::MACRO_MODE_ANY],
        macro_max_count: 1,
        // only the first 17 events can be checked, so a macro of another app may not come back after a failed save
        macro_readable: false,
        macro_one_mode: true,
        // `variableStages:!0`, 1..8 (`Math.max(1,Math.min(8,Math.round(e.dpiCount)))`)
        stages_editable: true,
        profiles: keys::PROFILES,
        ..super::NO_ONBOARD
    },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[(VID, PID_WIRED), (VID, PID_DONGLE)],
};

// ---------- frames (pure, no I/O) ----------

/// Report length including the ID, cable / dongle (`Ny(e,t)`: DPI 52/56, SLEEP 13/15, POLLING 9, BUTTONS 59, READ_REQ 8).
fn report_len(id: u8, dongle: bool) -> usize {
    match id {
        ID_DPI => if dongle { 56 } else { 52 },
        ID_SLEEP => if dongle { 15 } else { 13 },
        ID_POLLING => 9,
        ID_BUTTONS => keys::BUTTONS_LEN,
        ID_READ_REQ => 8,
        _ => 0,
    }
}

/// `function Py(e,t,n){let r=0;for(let i=t;i<=n;i++)r+=e[i]??0;return r&65535}`
fn sum16(b: &[u8], from: usize, to: usize) -> u16 {
    b[from..=to].iter().fold(0u16, |a, &x| a.wrapping_add(x as u16))
}

/// `function Fy(e,t,n,r){let i=Py(e,t,n);e[r]=i>>8&255,e[r+1]=i&255}`
fn put_sum(b: &mut [u8], from: usize, to: usize, at: usize) {
    let s = sum16(b, from, to);
    b[at] = (s >> 8) as u8;
    b[at + 1] = s as u8;
}

/// `function Iy(e,t,n,r){return e.length<=r+1?!1:Py(e,t,n)===((e[r]<<8|e[r+1])&65535)}`
fn sum_ok(b: &[u8], from: usize, to: usize, at: usize) -> bool {
    b.len() > at + 1 && sum16(b, from, to) == (b[at] as u16) << 8 | b[at + 1] as u16
}

/// Staged-read request (`function Ly(e,t,n){...r[0]=V.READ_REQ,r[1]=e&255,r[2]=t&255,r[3]=t>>8&255,r[4]=n&255}`).
pub fn read_req(id: u8, len: usize, arg: u8) -> Vec<u8> {
    vec![ID_READ_REQ, id, len as u8, (len >> 8) as u8, arg, 0, 0, 0]
}

/// Active profile 1..5 from the profile report (`Ry`): `[.., .., .., p, ~p]`, else `[.., .., p, ~p]`, else 1.
fn parse_profile(e: &[u8]) -> u8 {
    let ok = |i: usize| e.len() > i + 1 && (1..=5).contains(&e[i]) && !e[i] == e[i + 1];
    if ok(3) {
        e[3]
    } else if ok(2) {
        e[2]
    } else {
        1
    }
}

/// Polling report (`Hy`): its wire code. Errors like the Hub (`invalid polling report`, complement mismatch,
/// unknown code), which makes the whole read fail there too.
fn parse_polling(e: &[u8]) -> Result<u8, String> {
    if e.len() < 9 || e[0] != ID_POLLING {
        return Err("laporan polling tidak valid".into());
    }
    if !e[3] != e[4] {
        return Err("cek polling tidak cocok".into());
    }
    if !RATES.iter().any(|r| r.1 == e[3]) {
        return Err(format!("kode polling 0x{:02X} tidak dikenal", e[3]));
    }
    Ok(e[3])
}

/// Polling write, as the Hub's `Uy(e,t,n)`: the 9 bytes as read, then `[06, 09, p, code, ~code]` on top
/// (`n&&n.length>=9&&i.set(n.subarray(0,9)),i[0]=V.POLLING,i[1]=9,i[2]=Math.max(1,Math.min(5,t)),i[3]=r,i[4]=~r&255`).
pub fn build_polling(code: u8, profile: u8, raw: &[u8]) -> Vec<u8> {
    let mut r = raw[..9].to_vec();
    r[0] = ID_POLLING;
    r[1] = 9;
    r[2] = profile.clamp(1, 5);
    r[3] = code;
    r[4] = !code;
    r
}

/// The DPI report (ID 4): angle snap [3], ripple [4], stage mask [5] = (1 << count) - 1, DPI low bytes [8..15],
/// high bytes [16..23], active stage [24] (1-based), 8 RGB colours [25..48], [49] LED flag, sum [3..49] at [50].
#[derive(Clone, Debug, PartialEq)]
struct Dpi {
    angle_snap: u8,
    ripple: u8,
    count: u8,
    dpi: [u16; 8],
    active: u8,
    /// First 52 bytes as read: everything the Hub keeps (colours, [6], [7], [49]) comes from here.
    raw: Vec<u8>,
}

/// `Ky`: checks ID, length and sum like the Hub; out-of-range stages get the Hub's fallback values.
fn parse_dpi(e: &[u8]) -> Result<Dpi, String> {
    if e.len() < 52 || e[0] != ID_DPI {
        return Err("laporan DPI tidak valid".into());
    }
    if !sum_ok(e, 3, 49, 50) {
        return Err("checksum laporan DPI salah".into());
    }
    // stage count = highest set bit of the mask + 1, 6 when no bit is set
    let count = (0..8).filter(|b| e[5] & (1 << b) != 0).max().map_or(6, |b| b + 1);
    let mut dpi = [0u16; 8];
    for (k, d) in dpi.iter_mut().enumerate() {
        let v = e[8 + k] as u16 | (e[16 + k] as u16) << 8;
        *d = if (DPI_MIN..=DPI_MAX).contains(&v) { v } else { DPI_FALLBACK[k] };
    }
    let active = if (1..=count).contains(&e[24]) { e[24] } else { 1 };
    Ok(Dpi { angle_snap: (e[3] != 0) as u8, ripple: (e[4] != 0) as u8, count, dpi, active, raw: e[..52].to_vec() })
}

/// DPI write, as the Hub's `Jy(e,t)`: `r.set(i.subarray(0,52))` ... `r[0]=V.DPI,r[1]=n,r[2]=...,r[3]=+!!e.angleSnap,
/// r[4]=+!!e.ripple,r[5]=o` ... stages `t<a ? lo/hi : 0` ... `r[24]=s` ... `r[49]===0&&(r[49]=3),Fy(r,3,49,50)`.
/// The colours are passed back unchanged (the Hub re-encodes the ones it read, same bytes).
fn build_dpi(d: &Dpi, profile: u8, dongle: bool) -> Vec<u8> {
    let n = report_len(ID_DPI, dongle);
    let mut r = vec![0u8; n];
    r[..52].copy_from_slice(&d.raw[..52]);
    let count = d.count.clamp(1, 8);
    r[0] = ID_DPI;
    r[1] = n as u8;
    r[2] = profile.clamp(1, 5);
    r[3] = (d.angle_snap != 0) as u8;
    r[4] = (d.ripple != 0) as u8;
    r[5] = ((1u16 << count) - 1) as u8;
    for k in 0..8 {
        let v = if k < count as usize { d.dpi[k].clamp(DPI_MIN, DPI_MAX) } else { 0 };
        r[8 + k] = v as u8;
        r[16 + k] = (v >> 8) as u8;
    }
    r[24] = d.active.clamp(1, count);
    if r[49] == 0 {
        r[49] = 3;
    }
    put_sum(&mut r, 3, 49, 50);
    r
}

/// The sleep/debounce report (ID 5): sleep minutes split over the high nibbles of [4] and [5], [9] "level-1
/// sleep ticks" (meaning unknown, kept), [10] debounce ms / 2, sum [3..10] at [11].
#[derive(Clone, Debug, PartialEq)]
struct Sleep {
    minutes: u8,
    level1: u8,
    debounce_ms: u8,
    /// First 13 bytes as read.
    raw: Vec<u8>,
}

/// `Xy`: `t=e[4]&240|e[5]>>4&15` ... `sleepTime:Math.max(1,Math.min(60,t||10)),level1SleepTicks:Math.max(1,
/// Math.min(60,e[9]||1)),debounce:Math.max(2,Math.min(50,n*2))`.
fn parse_sleep(e: &[u8]) -> Result<Sleep, String> {
    if e.len() < 13 || e[0] != ID_SLEEP {
        return Err("laporan sleep/debounce tidak valid".into());
    }
    if !sum_ok(e, 3, 10, 11) {
        return Err("checksum laporan sleep/debounce salah".into());
    }
    let t = (e[4] & 0xF0) | (e[5] >> 4);
    Ok(Sleep {
        minutes: if t == 0 { 10 } else { t.clamp(1, 60) },
        level1: if e[9] == 0 { 1 } else { e[9].clamp(1, 60) },
        debounce_ms: (e[10] as u16 * 2).clamp(2, 50) as u8,
        raw: e[..13].to_vec(),
    })
}

/// Sleep write, as the Hub's `Zy(e,t)`: `r.set(i.subarray(0,13))` ... `s=i[4]&15||3,c=i[5]&15||8` ...
/// `r[4]=a&240|s,r[5]=(a&15)<<4|c` ... `r[9]=level1` ... `r[10]=o,Fy(r,3,10,11)`.
fn build_sleep(s: &Sleep, profile: u8, dongle: bool) -> Vec<u8> {
    let n = report_len(ID_SLEEP, dongle);
    let mut r = vec![0u8; n];
    r[..13].copy_from_slice(&s.raw[..13]);
    let min = s.minutes.clamp(1, 60);
    let deb = s.debounce_ms.div_ceil(2).clamp(1, 25); // Math.round(debounce/2)
    let low4 = match s.raw[4] & 0x0F {
        0 => 3,
        v => v,
    };
    let low5 = match s.raw[5] & 0x0F {
        0 => 8,
        v => v,
    };
    r[0] = ID_SLEEP;
    r[1] = n as u8;
    r[2] = profile.clamp(1, 5);
    r[4] = (min & 0xF0) | low4;
    r[5] = (min & 0x0F) << 4 | low5;
    r[9] = s.level1.clamp(1, 60);
    r[10] = deb;
    put_sum(&mut r, 3, 10, 11);
    r
}

/// Colours of the stages in use (bytes 25.., RGB each).
fn parse_light(d: &Dpi) -> Light {
    let rgb = |k: usize| Some(format!("#{:02x}{:02x}{:02x}", d.raw[25 + 3 * k], d.raw[26 + 3 * k], d.raw[27 + 3 * k]));
    Light { colors: (0..d.count as usize).map(rgb).collect(), ..Default::default() }
}

/// `d` with the given colours; None keeps a colour.
fn with_colors(d: &Dpi, new: &Light) -> Result<Dpi, String> {
    let mut out = d.clone();
    for (k, c) in new.colors.iter().enumerate() {
        let Some(c) = c else { continue };
        let hex = c.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let n = hex.and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| format!("warna {c} tidak valid"))?;
        if k >= d.count as usize {
            return Err(format!("warna lampu maksimal {} stage", d.count));
        }
        out.raw[25 + 3 * k..28 + 3 * k].copy_from_slice(&n.to_be_bytes()[1..]);
    }
    Ok(out)
}

fn dpi_ok(d: u16) -> bool {
    ((DPI_MIN..=10000).contains(&d) && d % 50 == 0) || ((10100..=DPI_MAX).contains(&d) && d % 100 == 0)
}

/// What the mouse sent on its own (input report 3).
#[derive(Clone, Debug, PartialEq)]
enum Note {
    /// DPI button: new stage, 1-based.
    Stage(u8),
    /// Answer to a write through the dongle: ok = checksum accepted, id = report ID it answers (0 = any).
    Ack { ok: bool, id: u8 },
    Power(Battery),
}

/// Input report as ReadFile gives it (`[report ID, data...]`), parsed like the Hub's `ab(e,t)`:
/// `t.length>=5&&t[0]===3&&(e===0||e===3)?n=t.subarray(1):e===3&&t.length>=4&&(n=t)` ...
/// `if(i===16)` stage `a` or `a>>4` (1..8) ... `if(r!==16)return null;if(i===80)return{kind:'checksumAck',ok:a===0,
/// reportId:o};if(i===32)` polling (ignored by the Hub's listener) ... `i&64?{kind:'power',percent:..o..,charging:a===3}`.
fn parse_note(buf: &[u8]) -> Option<Note> {
    let n = note_body(buf)?;
    let (r, i, a, o) = (n[0], n[1], n[2], n[3]);
    if i == 0x10 {
        let s = if (1..=8).contains(&a) { a } else { a >> 4 };
        return (1..=8).contains(&s).then_some(Note::Stage(s));
    }
    match (r, i) {
        (0x10, 0x50) => Some(Note::Ack { ok: a == 0, id: o }),
        (0x10, 0x20) => None,
        (0x10, _) if i & 0x40 != 0 => Some(Note::Power(Battery { percent: Some(o.min(100)), charging: a == 3, ..Battery::now() })),
        _ => None,
    }
}

/// Battery shown on a tick that only proved the mouse answers: the last power event, else the level State already
/// shows (never an unknown that wipes a known level); the cable means charging.
fn battery_now(event: Option<&Battery>, cable: bool, shown: Option<&Battery>) -> Battery {
    // the last event is the newest level this mouse gives, so it is not stale; one from before this connection is
    let mut b = event.cloned().unwrap_or_else(Battery::now).keep(shown);
    if event.is_none() {
        // the shown flag may be an old cable one: only the cable (or a power event) says charging
        b.charging = false;
    }
    b.charging |= cable;
    b
}

/// The data of an input report 3 (`[deviceId, code, a, b, ..]`), framed as the Hub's `ab(e,t)` takes it.
fn note_body(buf: &[u8]) -> Option<&[u8]> {
    let (&rid, t) = buf.split_first()?;
    if t.len() >= 5 && t[0] == ID_NOTIFY && (rid == 0 || rid == ID_NOTIFY) {
        Some(&t[1..])
    } else if rid == ID_NOTIFY && t.len() >= 4 {
        Some(t)
    } else {
        None
    }
}

/// deviceId of the ATLAS 3315 in its own input-report-3 events (the Hub's `r!==16` check; the Ignix V2 hub on the
/// same receiver lists it as 16 too: Vortex web-driver spec, "Model detection").
const ATLAS_DEVICE_ID: u8 = 0x10;

/// Who is behind the shared receiver 1D57:FA60 (ATLAS 3315, Inno X2 / ONI R1, every Ignix V2), from the deviceId
/// byte of the events the mouse sent on its own. Nothing is sent to find out.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Fa60 {
    /// deviceId 0x10 seen: an ATLAS 3315.
    Atlas,
    /// Another deviceId: not an ATLAS (Ignix V2 0xAD/0xAE/0xAF/0xD3/0xD0/0xA8, Inno X2 probably 0x61).
    Other(u8),
    /// No event with a deviceId yet.
    Unknown,
}

impl Fa60 {
    /// Takes one input report: a deviceId decides (0 = none, the Hub's stage events do not check the byte).
    fn see(self, buf: &[u8]) -> Fa60 {
        match note_body(buf).map(|n| n[0]) {
            Some(ATLAS_DEVICE_ID) => Fa60::Atlas,
            Some(id) if id != 0 && self != Fa60::Atlas => Fa60::Other(id),
            _ => self,
        }
    }

    /// The reason shown while the receiver is not claimed.
    fn note(self) -> String {
        match self {
            Fa60::Atlas => String::new(),
            // the Ignix V2 driver (`vortex_ignix2.rs`) takes these through the same receiver
            Fa60::Other(id @ (0xAD | 0xAF | 0xAE | 0xD3 | 0xD0 | 0xA8)) => format!(
                "Receiver 1D57:FA60 terpasang dengan mouse Ignix V2 (deviceId 0x{id:02X}), bukan ATLAS 3315: driver ATLAS tidak \
                 mengirim apa pun ke sana."
            ),
            Fa60::Other(id) => format!(
                "Receiver 1D57:FA60 terpasang, tapi mouse-nya bukan ATLAS 3315 (deviceId 0x{id:02X}, mis. Inno X2 / ONI R1). \
                 Mouse ini belum didukung lewat receiver; Wispmouse tidak mengirim apa pun ke sana."
            ),
            Fa60::Unknown => "Receiver 1D57:FA60 terpasang, tapi mouse-nya belum dikenali (receiver ini dipakai ATLAS 3315, \
                 Inno X2, ONI R1 dan Ignix V2). Tekan tombol DPI di mouse sekali supaya Wispmouse tahu mouse apa ini; \
                 sampai itu tidak ada yang dikirim."
                .into(),
        }
    }
}

/// The only frames this driver sends (`f` = whole report, ID first). Writes need `base`, the report of the same
/// ID as just read: every byte the Hub keeps must still be the byte the mouse gave us.
pub fn allowed(f: &[u8], dongle: bool, base: Option<&[u8]>) -> bool {
    let Some(&id) = f.first() else { return false };
    if id == ID_PROFILE {
        return base.is_none() && f.len() >= 6 && (1..=keys::PROFILES).contains(&f[2]) && f == keys::profile_frame(f[2], dongle);
    }
    let len = report_len(id, dongle);
    if len == 0 || f.len() != len {
        return false;
    }
    match (id, base) {
        (ID_READ_REQ, None) => {
            let want = (f[2] as usize) | (f[3] as usize) << 8;
            let ok_len = match f[1] {
                ID_PROFILE => want == if dongle { PROFILE_READ_LEN.1 } else { PROFILE_READ_LEN.0 },
                ID_POLLING | ID_DPI | ID_SLEEP | ID_BUTTONS => want == report_len(f[1], dongle),
                ID_MACRO => want == keys::MACRO_READ_LEN,
                _ => false,
            };
            let ok_arg = match f[1] {
                ID_PROFILE => f[4] == 1,
                ID_MACRO => (1..=keys::MACRO_SLOTS as u8).contains(&f[4]),
                _ => (1..=5).contains(&f[4]),
            };
            ok_len && ok_arg && f[5..].iter().all(|&b| b == 0)
        }
        (ID_BUTTONS, Some(b)) => keys::buttons_allowed(f, b),
        (ID_POLLING, Some(b)) => {
            b.len() >= 9
                && f[1] == 9
                && (1..=5).contains(&f[2])
                && RATES.iter().any(|r| r.1 == f[3])
                && f[4] == !f[3]
                && f[5..9] == b[5..9]
        }
        (ID_DPI, Some(b)) => {
            let Ok(old) = parse_dpi(b) else { return false };
            let count = (0..8).filter(|k| f[5] & (1 << k) != 0).max().map_or(0, |k| k + 1);
            let stage = |k: usize| f[8 + k] as u16 | (f[16 + k] as u16) << 8;
            // colours (of the stages in use) only change in a report that changes nothing else
            let shown = 25 + 3 * old.count as usize;
            let colors = f[25..49] == b[25..49] || {
                let mut same = build_dpi(&old, f[2], dongle);
                same[25..shown].copy_from_slice(&f[25..shown]);
                put_sum(&mut same, 3, 49, 50);
                same == f
            };
            f[1] as usize == len
                && (1..=5).contains(&f[2])
                && f[3] <= 1
                && f[4] <= 1
                && (1..=8).contains(&count)
                && f[5] as u16 == (1u16 << count) - 1
                && f[6..8] == b[6..8]
                && (0..8).all(|k| if k < count as usize { (DPI_MIN..=DPI_MAX).contains(&stage(k)) } else { stage(k) == 0 })
                && (1..=count).contains(&f[24])
                && colors
                && f[49] == if b[49] == 0 { 3 } else { b[49] }
                && sum_ok(f, 3, 49, 50)
                && f[52..].iter().all(|&x| x == 0)
        }
        (ID_SLEEP, Some(b)) => {
            let Ok(old) = parse_sleep(b) else { return false };
            let min = (f[4] & 0xF0) | (f[5] >> 4);
            let low = |v: u8, dflt: u8| if v & 0x0F == 0 { dflt } else { v & 0x0F };
            let deb_ok = DEBOUNCE_MS.iter().any(|&d| d / 2 == f[10]) || f[10] == old.debounce_ms.div_ceil(2).clamp(1, 25);
            f[1] as usize == len
                && (1..=5).contains(&f[2])
                && f[3] == b[3]
                && f[4] & 0x0F == low(b[4], 3)
                && f[5] & 0x0F == low(b[5], 8)
                && (1..=60).contains(&min)
                && f[6..9] == b[6..9]
                && f[9] == old.level1
                && deb_ok
                && sum_ok(f, 3, 10, 11)
                && f[13..].iter().all(|&x| x == 0)
        }
        _ => false,
    }
}

/// The reports of the active profile, as read.
#[derive(Clone, Debug, PartialEq)]
struct Blocks {
    profile: u8,
    /// Polling report, 9 bytes as read.
    polling: Vec<u8>,
    rate: u8,
    dpi: Dpi,
    sleep: Sleep,
}

impl Blocks {
    /// The report as read for a write of report `id` (the whitelist's `base`).
    fn base(&self, id: u8) -> &[u8] {
        match id {
            ID_POLLING => &self.polling,
            ID_DPI => &self.dpi.raw,
            ID_SLEEP => &self.sleep.raw,
            _ => &[],
        }
    }
}

/// Settings shown in the window: all stages the mouse uses (up to 8).
fn to_settings(b: &Blocks) -> Settings {
    let shown = b.dpi.count;
    let mut dpi = [0u16; crate::protocol::STAGES];
    dpi[..shown as usize].copy_from_slice(&b.dpi.dpi[..shown as usize]);
    let mut extras = BTreeMap::new();
    extras.insert("angle_snap".to_string(), b.dpi.angle_snap as u16);
    extras.insert("ripple".to_string(), b.dpi.ripple as u16);
    // a sleep time the Hub does not offer is left out: nothing selected, kept as is
    if SLEEP_MIN.iter().any(|&(m, _)| m == b.sleep.minutes as u16) {
        extras.insert("sleep".to_string(), b.sleep.minutes as u16);
    }
    Settings {
        rate_idx: RATES.iter().position(|r| r.1 == b.rate).map_or(4, |i| i as u8 + 1),
        dpi_count: shown,
        active_stage: if b.dpi.active <= shown { b.dpi.active } else { KEEP },
        dpi,
        scroll_reversed: false,
        debounce_ms: b.sleep.debounce_ms,
        extras,
    }
}

/// The reports to send for `new`, in the Hub's order (polling, DPI, sleep), each only when it differs from the
/// report rebuilt from what was read (the Hub's `_lastX` check). Also returns what the mouse should hold after.
fn patch(b: &Blocks, new: &Settings, dongle: bool) -> Result<(Vec<Vec<u8>>, Blocks), String> {
    let cur = to_settings(b);
    let p = b.profile;
    let mut want = b.clone();
    want.rate = RATES[new.rate_idx as usize - 1].1; // index checked by check_settings
    if !(1..=8).contains(&new.dpi_count) {
        return Err("jumlah stage DPI harus 1..8".into());
    }
    want.dpi.count = new.dpi_count;
    want.dpi.active = b.dpi.active.min(new.dpi_count);
    for k in 0..new.dpi_count as usize {
        // a stage not in use is stored as 0: without a value it starts at the Hub's own default (`parse_dpi`)
        let added = k >= cur.dpi_count as usize && new.dpi[k] == 0;
        if !added && new.dpi[k] != cur.dpi[k] {
            if !dpi_ok(new.dpi[k]) {
                return Err(format!("DPI {} tidak didukung: sampai 10000 kelipatan 50, di atasnya kelipatan 100", new.dpi[k]));
            }
            want.dpi.dpi[k] = new.dpi[k];
        }
    }
    // stage: 0 (KEEP) keeps the stored one; 1..count is a pick
    if new.active_stage != KEEP {
        if !(1..=new.dpi_count).contains(&new.active_stage) {
            return Err(format!("stage aktif harus 1..{}", new.dpi_count));
        }
        if new.active_stage != b.dpi.active {
            want.dpi.active = new.active_stage;
        }
    }
    if let Some(&v) = new.extras.get("angle_snap") {
        want.dpi.angle_snap = v as u8;
    }
    if let Some(&v) = new.extras.get("ripple") {
        want.dpi.ripple = v as u8;
    }
    if let Some(&v) = new.extras.get("sleep") {
        want.sleep.minutes = v as u8;
    }
    if new.debounce_ms != cur.debounce_ms {
        if !DEBOUNCE_MS.contains(&new.debounce_ms) {
            return Err(format!("debounce harus salah satu dari {DEBOUNCE_MS:?} ms"));
        }
        want.sleep.debounce_ms = new.debounce_ms;
    }
    let mut out = Vec::new();
    let pol = build_polling(want.rate, p, &b.polling);
    if pol != build_polling(b.rate, p, &b.polling) {
        out.push(pol);
    }
    let dpi = build_dpi(&want.dpi, p, dongle);
    if dpi != build_dpi(&b.dpi, p, dongle) {
        want.dpi = parse_dpi(&dpi)?;
        out.push(dpi);
    }
    let slp = build_sleep(&want.sleep, p, dongle);
    if slp != build_sleep(&b.sleep, p, dongle) {
        want.sleep = parse_sleep(&slp)?;
        out.push(slp);
    }
    Ok((out, want))
}

/// `new` for `check_settings`, which wants a stage 1..count: `KEEP` (0) keeps the stored stage, so a valid stage
/// stands in for it, only for the check (`patch` handles KEEP itself). Same for an added stage without a value.
fn for_check(new: &Settings, cur: &Settings) -> Settings {
    let mut s = new.clone();
    for d in s.dpi.iter_mut().skip(cur.dpi_count as usize).filter(|d| **d == 0) {
        *d = DPI_MIN;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    s
}

// ---------- driver ----------

#[derive(Default)]
pub struct Atlas3315 {
    dev: Option<hid::Device>,
    /// Second handle for input report 3, only when the config collection itself has no input reports.
    notify: Option<hid::Device>,
    dongle: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Last power event of the mouse (there is no battery request).
    battery: Option<Battery>,
    battery_new: bool,
    /// DPI stage (1-based) the mouse reported while we were busy.
    stage: Option<u8>,
    /// Listener on the shared receiver FA60 while its mouse has not shown it is an ATLAS (read only, nothing sent).
    probe: Option<hid::Device>,
    /// What the FA60 mouse showed so far; reset when the receiver is unplugged.
    fa60: Option<Fa60>,
    /// The State.error this driver set while not connected, cleared again when its ids are gone.
    note: Option<String>,
    /// What this app put in each macro slot since the mouse was opened: a slot cannot be read back completely.
    macros: [Option<Vec<MacroEvent>>; keys::MACRO_SLOTS],
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

/// Config collection of `pid`: usage page 0x0B, usage 0, with feature reports (the Hub's `sb` filter).
fn find_config(pid: u16) -> Option<String> {
    hid::find_named(VID, pid, USAGE_PAGE, Some(USAGE))
        .into_iter()
        .map(|(p, _)| p)
        .find(|p| hid::collection(p).is_some_and(|c| c.feature_len > 0))
}

/// A wait of the Hub (nothing to wait for in the tests).
fn pause(ms: u64) {
    sleep(Duration::from_millis(if cfg!(test) { 0 } else { ms }));
}

/// Another usage page 0x0B collection of `pid` with input reports, for the notifications.
fn find_notify(pid: u16, config: &str) -> Option<String> {
    hid::find_named(VID, pid, USAGE_PAGE, None)
        .into_iter()
        .map(|(p, _)| p)
        .find(|p| p != config && hid::collection(p).is_some_and(|c| c.in_len > 0))
}

impl Atlas3315 {
    fn scan(&self) -> (bool, bool) {
        (hid::present(VID, PID_DONGLE), hid::present(VID, PID_WIRED))
    }

    /// One whitelisted SetFeature (`this.hid.sendFeatureReport(e, t.subarray(1))`).
    fn send(&mut self, f: &[u8], base: Option<&[u8]>) -> Result<(), String> {
        if !allowed(f, self.dongle, base) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist ATLAS 3315"));
        }
        self.put(f)
    }

    /// The SetFeature itself; only `send` and `write_macro` call it, after their whitelist.
    fn put(&mut self, f: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.set(f);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(f[0], &f[1..])
    }

    /// GetFeature of one of the reports we read; ID byte first.
    fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
        if !READABLE.contains(&id) {
            return Err(format!("report 0x{id:02X} tidak dibaca"));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.get(id);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(id)
    }

    /// `stagedRead(e,t,n)`: request, poll the request report until byte 1 == 1, then read report `id`.
    fn staged_read(&mut self, id: u8, len: usize, arg: u8) -> Result<Vec<u8>, String> {
        self.send(&read_req(id, len, arg), None)?;
        let (wait, polls) = if self.dongle { (60, 25) } else { (35, 15) };
        for _ in 0..polls {
            pause(wait);
            if self.get(ID_READ_REQ)?.get(1) == Some(&1) {
                return self.get(id);
            }
        }
        Err(if self.dongle { ASLEEP.into() } else { format!("ATLAS 3315 tidak menyiapkan report 0x{id:02X}") })
    }

    /// A staged read with the Hub's retry (`P=async(e,t=2,n=120)`: 2 tries, 120 ms apart).
    fn read(&mut self, id: u8, len: usize, arg: u8) -> Result<Vec<u8>, String> {
        self.staged_read(id, len, arg).or_else(|_| {
            pause(120);
            self.staged_read(id, len, arg)
        })
    }

    fn read_profile(&mut self) -> Result<u8, String> {
        let len = if self.dongle { PROFILE_READ_LEN.1 } else { PROFILE_READ_LEN.0 };
        Ok(parse_profile(&self.read(ID_PROFILE, len, 1)?))
    }

    /// readAll's order: profile, then polling, DPI and sleep of that profile (buttons and macros: `read_buttons`).
    fn read_blocks(&mut self) -> Result<Blocks, String> {
        let d = self.dongle;
        let profile = self.read_profile()?;
        let polling = self.read(ID_POLLING, report_len(ID_POLLING, d), profile)?;
        let rate = parse_polling(&polling)?;
        let dpi = parse_dpi(&self.read(ID_DPI, report_len(ID_DPI, d), profile)?)?;
        let sleep = parse_sleep(&self.read(ID_SLEEP, report_len(ID_SLEEP, d), profile)?)?;
        Ok(Blocks { profile, polling: polling[..9].to_vec(), rate, dpi, sleep })
    }

    /// The button report of `profile` (59 bytes) and the buttons in it, with the play mode of every macro slot they use.
    fn read_buttons(&mut self, profile: u8) -> Result<(Vec<u8>, [Button; 8]), String> {
        let raw = keys::parse_buttons(&self.read(ID_BUTTONS, keys::BUTTONS_LEN, profile)?)?;
        let mut heads = [None; keys::MACRO_SLOTS];
        for slot in keys::slots_used(&raw) {
            // a slot that does not answer leaves its buttons "Kustom" (the Hub shows them as played once)
            heads[slot] = self.read_macro(slot).ok().and_then(|r| keys::head(&r[0]));
        }
        let b = keys::decode_buttons(&raw, &heads);
        Ok((raw, b))
    }

    /// The three reports of a macro slot (`readMacroHeader`; one try there too).
    fn read_macro(&mut self, slot: usize) -> Result<[Vec<u8>; 3], String> {
        let first = self.staged_read(ID_MACRO, keys::MACRO_READ_LEN, slot as u8 + 1)?;
        Ok([first, self.get(ID_MACRO)?, self.get(ID_MACRO)?])
    }

    /// The Hub's `writeMacroSlot`: a pause after every report; through the dongle the last one is answered (NACK = all
    /// three again after 200 ms, 3 tries; ACK = 100 ms pause). Then the slot is read back as far as it shows.
    fn write_macro(&mut self, slot: usize, b: &[u8; 128]) -> Result<(), String> {
        let frames = keys::macro_frames(slot, b);
        if !keys::macro_allowed(&frames) {
            return Err("isi macro tidak ada di whitelist ATLAS 3315".into());
        }
        let ms = if self.dongle { WAIT_MACRO.1 } else { WAIT_MACRO.0 };
        for attempt in 1..=3 {
            self.drain()?;
            for (k, f) in frames.iter().enumerate() {
                self.put(f)?;
                if k < 2 || !self.dongle {
                    pause(ms);
                }
            }
            if !self.dongle {
                break;
            }
            match self.wait_ack(ID_MACRO, ms)? {
                Some(false) if attempt < 3 => pause(200),
                Some(false) => return Err("mouse menolak macro (checksum salah)".into()),
                Some(true) => {
                    pause(100);
                    break;
                }
                None => break,
            }
        }
        let after = self.read_macro(slot).map_err(|e| format!("read-back gagal: {e}"))?;
        let ok = if *b == keys::EMPTY_MACRO { keys::head(&after[0]).is_none() } else { keys::shows(&after[0], b, true) };
        ok.then_some(()).ok_or_else(|| MISMATCH.into())
    }

    /// After a failed write of `slot`: what it held before, as far as this app knows it (a slot filled by another app
    /// cannot be read completely, so it only exists in the backup).
    fn restore_macro(&mut self, slot: usize, before: Option<keys::Head>) -> bool {
        let old = match (before, self.macros[slot].clone()) {
            (None, _) => Ok(keys::EMPTY_MACRO),
            (Some(h), Some(ev)) => keys::macro_buf(&ev, h.mode),
            (Some(_), None) => return false,
        };
        old.and_then(|b| self.write_macro(slot, &b)).is_ok()
    }

    /// Before anything built on State is written: the mouse is still on the profile State shows.
    fn same_profile(&mut self, cx: &Ctx, now: u8) -> Result<(), String> {
        if cx.state().profile == Some(now) {
            return Ok(());
        }
        self.read_all(cx);
        Err(OTHER_PROFILE.into())
    }

    /// Keeps the settings and buttons of the active profile as they are, before its light or buttons change.
    fn backup(&mut self, b: &Blocks, buttons: &[u8]) -> Result<(), String> {
        let mut data = serde_json::json!({
            "06": hex_text(&b.polling),
            "04": hex_text(&b.dpi.raw),
            "05": hex_text(&b.sleep.raw),
        });
        if !buttons.is_empty() {
            data["08"] = hex_text(buttons).into();
        }
        save_backup(CAPS.id, Some(b.profile), "setting", data)
    }

    fn notify_dev(&mut self) -> Option<&mut hid::Device> {
        match self.notify {
            Some(ref mut n) => Some(n),
            None => self.dev.as_mut().filter(|d| d.caps.in_len > 0),
        }
    }

    /// One input report, or None when nothing arrived within `ms` (or nothing can arrive).
    fn read_report(&mut self, ms: i32) -> Result<Option<Vec<u8>>, String> {
        let Some(dev) = self.notify_dev() else { return Ok(None) };
        let mut buf = [0u8; 65];
        let n = dev.read_timeout(&mut buf, ms)?;
        Ok((n > 0).then(|| buf[..n].to_vec()))
    }

    fn keep(&mut self, n: Note) {
        match n {
            Note::Stage(s) => self.stage = Some(s),
            Note::Power(b) => {
                self.battery = Some(b);
                self.battery_new = true;
            }
            Note::Ack { .. } => {}
        }
    }

    /// Takes in everything already waiting (old answers must not count for the next write).
    fn drain(&mut self) -> Result<(), String> {
        for _ in 0..MAX_DRAIN {
            let Some(r) = self.read_report(0)? else { break };
            if let Some(n) = parse_note(&r) {
                self.keep(n);
            }
        }
        Ok(())
    }

    /// Dongle answer to a write of report `id` within `ms`: Some(true) ACK, Some(false) NACK, None nothing
    /// (`a&&a!==e||(...t(i))`: an answer for report 0 counts too).
    fn wait_ack(&mut self, id: u8, ms: u64) -> Result<Option<bool>, String> {
        if self.notify_dev().is_none() {
            pause(ms); // cannot hear answers: same as the Hub's timeout
            return Ok(None);
        }
        let end = Instant::now() + Duration::from_millis(ms);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let Some(r) = self.read_report(left.as_millis() as i32)? else { break };
            match parse_note(&r) {
                Some(Note::Ack { ok, id: a }) if a == 0 || a == id => return Ok(Some(ok)),
                Some(n) => self.keep(n),
                None => {}
            }
        }
        Ok(None)
    }

    /// The Hub's `setFeature(e,t,n)`, `wait` = its waits (cable, dongle): cable = send + wait; dongle = send, wait
    /// for the answer, NACK -> 100 ms and again (3 tries), ACK -> 40 ms, no answer -> done.
    fn write(&mut self, f: &[u8], base: Option<&[u8]>, wait: (u64, u64)) -> Result<(), String> {
        if !self.dongle {
            self.send(f, base)?;
            pause(wait.0);
            return Ok(());
        }
        for attempt in 1..=3 {
            self.drain()?;
            self.send(f, base)?;
            match self.wait_ack(f[0], wait.1)? {
                Some(false) if attempt < 3 => pause(100),
                Some(false) => return Err(format!("mouse menolak report 0x{:02X} (checksum salah)", f[0])),
                Some(true) => {
                    pause(40);
                    return Ok(());
                }
                None => return Ok(()),
            }
        }
        Ok(())
    }

    /// Pass on what the mouse reported: battery and DPI-button stage.
    fn publish(&mut self, cx: &Ctx) {
        if std::mem::take(&mut self.battery_new) {
            if let Some(mut b) = self.battery.clone() {
                cx.update(|s| {
                    b.charging |= s.cable;
                    s.battery = Some(b);
                });
            }
        }
        if let Some(stage) = self.stage.take() {
            let count = cx.state().settings.map_or(0, |s| s.dpi_count);
            if stage > count {
                // a stage beyond the ones in use: State shows what to_settings shows for it (KEEP), no popup
                cx.update(|st| {
                    if let Some(set) = st.settings.as_mut() {
                        set.active_stage = KEEP;
                    }
                    st.responding = true;
                });
            } else {
                cx.update_event(
                    |st| {
                        if let Some(set) = st.settings.as_mut() {
                            set.active_stage = stage;
                        }
                        st.responding = true;
                    },
                    Event::DpiButton(stage),
                );
            }
        }
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    /// Not connecting, with a reason shown in the window (instead of a silent "not connected").
    fn absent_with(&mut self, cx: &Ctx, why: String) -> Connect {
        self.note = Some(why.clone());
        cx.update(|s| s.error = Some(why));
        Connect::Absent
    }

    /// Listens on the receiver FA60 (opened read-only, kept open between connect rounds so no event is missed) and
    /// returns what its mouse has shown so far. Err = the receiver has no collection to listen on.
    fn identify_fa60(&mut self) -> Result<Fa60, String> {
        let mut seen = self.fa60.unwrap_or(Fa60::Unknown);
        if seen == Fa60::Atlas {
            return Ok(seen);
        }
        if self.probe.is_none() {
            let cfg = find_config(PID_DONGLE).ok_or("Receiver 1D57:FA60 terpasang, tapi interface konfigurasinya (usage page 0x0B) tidak ditemukan")?;
            let listen = if hid::collection(&cfg).is_some_and(|c| c.in_len > 0) { Some(cfg.clone()) } else { find_notify(PID_DONGLE, &cfg) };
            let listen = listen.ok_or("Receiver 1D57:FA60 terpasang, tapi tidak ada interface yang mengirim event mouse")?;
            self.probe = Some(hid::Device::open(&listen).map_err(|e| format!("gagal membuka receiver 1D57:FA60: {e}"))?);
        }
        let mut buf = [0u8; 65];
        for _ in 0..MAX_DRAIN {
            let Some(p) = self.probe.as_mut() else { break };
            match p.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => seen = seen.see(&buf[..n]),
                Err(_) => {
                    self.probe = None;
                    break;
                }
            }
        }
        self.fa60 = Some(seen);
        Ok(seen)
    }
}

impl Driver for Atlas3315 {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = self.scan();
        if !dongle {
            // another receiver (or another mouse paired to it) may come: it must show itself again
            self.probe = None;
            self.fa60 = None;
        }
        if !dongle && !cable {
            // a level from before belongs to a mouse that is gone now (kept across a reconnect while it is plugged in)
            self.battery = None;
            self.battery_new = false;
            if let Some(n) = self.note.take() {
                cx.update(|s| {
                    if s.error.as_ref() == Some(&n) {
                        s.error = None;
                    }
                });
            }
            return Connect::Absent;
        }
        // cable first, like the Hub (`cb` sorts PID 0x2410 first)
        let mut last_err = None;
        let mut why_not = None;
        for (pid, is_dongle) in [(PID_WIRED, false), (PID_DONGLE, true)] {
            if !(if is_dongle { dongle } else { cable }) {
                continue;
            }
            if is_dongle {
                // the receiver FA60 is shared with Inno X2 / ONI R1 / Ignix V2: claimed only once its mouse has shown
                // the ATLAS deviceId in its own events; until then nothing is sent and the window says why
                match self.identify_fa60() {
                    Ok(Fa60::Atlas) => self.probe = None,
                    Ok(other) => {
                        why_not = Some(other.note());
                        continue;
                    }
                    Err(e) => {
                        why_not = Some(e);
                        continue;
                    }
                }
            }
            let Some(path) = find_config(pid) else {
                why_not = Some(format!("ATLAS 3315 terdeteksi (1D57:{pid:04X}), tapi interface konfigurasinya (usage page 0x0B) tidak ditemukan"));
                continue;
            };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.notify = if d.caps.in_len > 0 {
                        None
                    } else {
                        find_notify(pid, &path).and_then(|p| hid::Device::open(&p).ok())
                    };
                    self.dev = Some(d);
                    self.dongle = is_dongle;
                    self.present = (dongle, cable);
                    self.note = None;
                    self.macros = Default::default(); // it may be another mouse
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = cable;
                        s.mode = Some(if is_dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                        s.error = None;
                    });
                    return Connect::Ok;
                }
                Err(e) => last_err = Some(e),
            }
        }
        match (last_err, why_not) {
            (Some(e), _) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                Connect::Failed
            }
            (None, Some(why)) => self.absent_with(cx, why),
            (None, None) => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    /// The last power level stays across a reconnect (there is no battery request: it would be unknown until the next
    /// power event); `connect` drops it once neither id is plugged in.
    fn release(&mut self) {
        self.dev = None;
        self.notify = None;
        self.stage = None;
        self.probe = None;
        self.battery_new = self.battery.is_some();
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        let b = match self.read_blocks() {
            Ok(b) => b,
            Err(e) => {
                let asleep = self.dongle && e == ASLEEP;
                cx.update(|s| {
                    s.responding = false;
                    if !asleep {
                        s.error = Some(format!("baca setting gagal: {e}"));
                    }
                });
                return;
            }
        };
        let set = to_settings(&b);
        let buttons = self.read_buttons(b.profile).ok().map(|(_, b)| b);
        let bat = self.battery.clone();
        cx.update(|s| {
            // the Hub's firmware info is a constant too (`protocol:\`BK3633\``): there is no version request
            s.firmware = Some(Firmware {
                name: "ATLAS 3315".into(),
                receiver: String::new(),
                mouse: "BK3633".into(),
                model: CAPS.models[0].into(),
                max_dpi: DPI_MAX,
            });
            if let Some(mut bat) = bat {
                bat.charging |= s.cable;
                s.battery = Some(bat);
            }
            s.settings = Some(set);
            s.light = Some(parse_light(&b.dpi));
            s.buttons = buttons;
            s.profile = Some(b.profile);
            s.responding = true;
            s.error = None;
        });
    }

    /// There is no battery request: a profile read (the Hub's first read) tells whether the mouse answers, the
    /// level is the last power event (unknown until the mouse sent one). One try only (no `P` retry): this runs
    /// on the worker's battery / wake-up ticks, and a sleeping mouse on the dongle would otherwise block the
    /// worker for about 3 s every time.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let len = if self.dongle { PROFILE_READ_LEN.1 } else { PROFILE_READ_LEN.0 };
        self.staged_read(ID_PROFILE, len, 1).ok()?;
        let st = cx.state();
        Some(battery_now(self.battery.as_ref(), st.cable, st.battery.as_ref()))
    }

    fn pump(&mut self, cx: &Ctx) {
        for _ in 0..MAX_DRAIN {
            match self.read_report(0) {
                Ok(None) => break,
                Ok(Some(r)) => {
                    if let Some(n) = parse_note(&r) {
                        self.keep(n);
                    }
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        self.publish(cx);
    }

    /// What the mouse holds now, so a change keeps what other software (or the mouse's own buttons) changed meanwhile.
    /// A mouse on another profile is an error: the change was meant for the profile shown.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let b = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.same_profile(cx, b.profile)?;
        cx.update(|s| {
            s.settings = Some(to_settings(&b));
            s.light = Some(parse_light(&b.dpi));
            s.responding = true;
        });
        self.publish(cx); // a stage picked on the mouse during the read
        Ok(cx.state().settings)
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        // always start from what the mouse holds now
        let b = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.same_profile(cx, b.profile)?;
        let cur = to_settings(&b);
        check_settings(&CAPS, DPI_MAX, &for_check(&new, &cur), &cur)?;
        let (frames, want) = patch(&b, &new, self.dongle)?;
        for f in &frames {
            self.write(f, Some(b.base(f[0])), WAIT).map_err(|e| format!("tulis setting gagal: {e}"))?;
        }
        let after = if frames.is_empty() { b } else { self.read_blocks().map_err(|e| format!("read-back gagal: {e}"))? };
        let set = to_settings(&after);
        let ok = set == to_settings(&want);
        cx.update(|s| {
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        self.publish(cx);
        if ok {
            Ok(())
        } else {
            Err(MISMATCH.into())
        }
    }

    /// The colour of each DPI stage, in the DPI report (the Hub's `rgb`).
    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let b = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.same_profile(cx, b.profile)?;
        let old = build_dpi(&b.dpi, b.profile, self.dongle);
        let want = build_dpi(&with_colors(&b.dpi, new)?, b.profile, self.dongle);
        if want == old {
            return Ok(());
        }
        self.backup(&b, &[])?;
        let len = report_len(ID_DPI, self.dongle);
        let mut r = self.write(&want, Some(&b.dpi.raw), WAIT).map_err(|e| format!("tulis setting gagal: {e}"));
        if r.is_ok() {
            let after = self.read(ID_DPI, len, b.profile).and_then(|e| parse_dpi(&e)).map_err(|e| format!("read-back gagal: {e}"));
            r = after.and_then(|d| (d.raw[25..49] == want[25..49]).then_some(()).ok_or_else(|| MISMATCH.into()));
        }
        if r.is_err() {
            let _ = self.write(&old, Some(&want[..52]), WAIT);
        }
        self.read_all(cx);
        self.publish(cx);
        r
    }

    /// A macro's play mode is stored in its slot, so the slot is written again (with the macro this app put there) when a
    /// button plays it another way; then the one button report.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let b = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.same_profile(cx, b.profile)?;
        let (raw, cur) = self.read_buttons(b.profile).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let Some(want) = keys::build_buttons(&raw, &cur, &new, b.profile)? else { return Ok(()) };
        // everything is checked before the first write
        let mut slots: Vec<(usize, [u8; 128])> = Vec::new();
        for (n, _) in new.iter().zip(&cur).filter(|(n, c)| n != c && n[0] == 0x70) {
            if new.iter().any(|o| o[0] == 0x70 && o[1] == n[1] && o != n) {
                return Err(format!("Di mouse ini satu slot macro hanya punya satu cara main, dan tombol lain memakai slot {} dengan cara lain. Pakai slot lain.", n[1] + 1));
            }
            let slot = n[1] as usize;
            let ev = self.macros[slot].as_ref().ok_or("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.")?;
            let buf = keys::macro_buf(ev, keys::wire_mode(n[3], n[2])?)?;
            if !slots.iter().any(|s| s.0 == slot) {
                slots.push((slot, buf));
            }
        }
        self.backup(&b, &raw)?;
        let mut changed = Vec::new();
        let mut r = Ok(());
        for (slot, buf) in slots {
            let now = match self.read_macro(slot) {
                Ok(m) => m,
                Err(e) => {
                    r = Err(format!("baca macro gagal: {e}"));
                    break;
                }
            };
            if keys::shows(&now[0], &buf, true) {
                continue;
            }
            changed.push((slot, keys::head(&now[0])));
            r = self.write_macro(slot, &buf).map_err(|e| format!("simpan macro gagal: {e}"));
            if r.is_err() {
                break;
            }
        }
        if r.is_ok() {
            r = self.write(&want, Some(&raw), WAIT).map_err(|e| format!("tulis tombol gagal: {e}"));
            if r.is_ok() {
                let after = self.read(ID_BUTTONS, keys::BUTTONS_LEN, b.profile).and_then(|e| keys::parse_buttons(&e));
                r = after.map_err(|e| format!("read-back gagal: {e}")).and_then(|a| (a[3..] == want[3..]).then_some(()).ok_or_else(|| MISMATCH.into()));
            }
            if r.is_err() {
                let mut old = raw.clone();
                old[..3].copy_from_slice(&want[..3]);
                let _ = self.write(&old, Some(&raw), WAIT);
            }
        }
        if r.is_err() {
            for (slot, before) in changed {
                self.restore_macro(slot, before);
            }
        }
        self.read_all(cx);
        self.publish(cx);
        r
    }

    /// Only slots that show something else, or whose end cannot be read back and was not written by this app, are
    /// written; a slot keeps its play mode. A slot without a macro here is left as the mouse has it.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        // refuse a bad macro before anything is read or written
        for (slot, m) in slots.iter().enumerate() {
            if let Some(m) = m {
                keys::macro_buf(&m.events, 0).map_err(|e| format!("macro \"{}\": {e}", m.name))?;
                if slot >= keys::MACRO_SLOTS {
                    return Err(format!("maksimal {} macro", keys::MACRO_SLOTS));
                }
            }
        }
        let p = self.read_profile().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.same_profile(cx, p)?;
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            let now = self.read_macro(slot).map_err(|e| format!("baca macro gagal: {e}"))?;
            let before = keys::head(&now[0]);
            let buf = keys::macro_buf(&m.events, before.map_or(0, |h| h.mode))?;
            let shown = keys::shows(&now[0], &buf, false);
            if shown && (keys::fully_shown(&buf) || self.macros[slot].as_ref() == Some(&m.events)) {
                self.macros[slot] = Some(m.events.clone());
                continue;
            }
            if before.is_some() && keep.contains(&(slot as u8)) {
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            let data = serde_json::json!({ format!("09-{:02}", slot + 1): now.iter().map(|r| hex_text(r)).collect::<Vec<_>>() });
            save_backup(CAPS.id, Some(p), "macro", data)?;
            if let Err(e) = self.write_macro(slot, &buf) {
                let back = self.restore_macro(slot, before);
                if !back {
                    self.macros[slot] = None;
                }
                let note = if back { "" } else { " Isi lama slot ini ada di cadangan (folder mouse-backup)." };
                return Err(format!("simpan macro gagal: {e}.{note}"));
            }
            self.macros[slot] = Some(m.events.clone());
        }
        Ok(())
    }

    /// `activateProfile`: switch, check that the mouse says so, read everything again.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=keys::PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let sent = self.write(&keys::profile_frame(n, self.dongle), None, WAIT_PROFILE);
        let now = self.read_profile();
        self.read_all(cx);
        self.publish(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match now {
            Ok(p) if p == n => Ok(()),
            Ok(p) => Err(format!("Mouse tetap di profil {p}.")),
            Err(_) => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// The Hub's own factory reports: `qy` (DPI), `Yy` (sleep) and `Uy(1e3,1)` (polling).
    const QY: [u8; 52] = [
        4, 52, 1, 1, 0, 63, 0, 0, 144, 32, 64, 96, 0, 128, 0, 0, 1, 3, 6, 9, 25, 62, 0, 0, 4, 255, 255, 0, 255, 0, 0, 0, 255, 0,
        0, 0, 255, 0, 255, 255, 255, 0, 255, 255, 64, 0, 255, 255, 255, 3, 15, 180,
    ];
    const YY: [u8; 13] = [5, 13, 1, 0, 3, 168, 0, 255, 0, 1, 5, 1, 176];
    const UY: [u8; 9] = [6, 9, 1, 1, 0xFE, 0, 0, 0, 0];

    fn blocks() -> Blocks {
        Blocks {
            profile: 1,
            polling: UY.to_vec(),
            rate: 1,
            dpi: parse_dpi(&QY).unwrap(),
            sleep: parse_sleep(&YY).unwrap(),
        }
    }

    /// Read requests byte for byte as `Ly(e,t,n)` builds them (len from `Ny`, profile len 7 / 10).
    #[test]
    fn read_requests_match_official() {
        assert_eq!(hex(&read_req(ID_PROFILE, 7, 1)), "A0 0C 07 00 01 00 00 00");
        assert_eq!(hex(&read_req(ID_PROFILE, 10, 1)), "A0 0C 0A 00 01 00 00 00");
        assert_eq!(hex(&read_req(ID_POLLING, 9, 2)), "A0 06 09 00 02 00 00 00");
        assert_eq!(hex(&read_req(ID_DPI, 52, 1)), "A0 04 34 00 01 00 00 00");
        assert_eq!(hex(&read_req(ID_DPI, 56, 1)), "A0 04 38 00 01 00 00 00");
        assert_eq!(hex(&read_req(ID_SLEEP, 13, 5)), "A0 05 0D 00 05 00 00 00");
        assert_eq!(hex(&read_req(ID_SLEEP, 15, 1)), "A0 05 0F 00 01 00 00 00");
        for (f, d) in [(read_req(ID_PROFILE, 7, 1), false), (read_req(ID_PROFILE, 10, 1), true), (read_req(ID_DPI, 56, 3), true)] {
            assert!(allowed(&f, d, None), "{}", hex(&f));
        }
        // buttons of a profile and a macro slot (`Ly(V.MACRO,192,e)`)
        assert_eq!(hex(&read_req(ID_BUTTONS, 59, 2)), "A0 08 3B 00 02 00 00 00");
        assert_eq!(hex(&read_req(ID_MACRO, 192, 10)), "A0 09 C0 00 0A 00 00 00");
        assert!(allowed(&read_req(ID_BUTTONS, 59, 5), true, None) && allowed(&read_req(ID_MACRO, 192, 10), false, None));
        // wrong length for the link, other button / macro lengths and slots, other profile arg
        assert!(!allowed(&read_req(ID_PROFILE, 10, 1), false, None));
        assert!(!allowed(&read_req(ID_DPI, 52, 1), true, None));
        assert!(!allowed(&read_req(8, 59, 6), false, None) && !allowed(&read_req(8, 64, 1), false, None));
        assert!(!allowed(&read_req(9, 192, 11), false, None) && !allowed(&read_req(9, 192, 0), false, None));
        assert!(!allowed(&read_req(9, 64, 1), false, None) && !allowed(&read_req(3, 8, 1), false, None));
        assert!(!allowed(&read_req(ID_PROFILE, 7, 2), false, None));
        assert!(!allowed(&read_req(ID_POLLING, 9, 6), false, None));
    }

    /// Rebuilding the Hub's factory reports gives them back byte for byte (sums 0x0FB4 / 0x01B0 checked by hand).
    #[test]
    fn builders_match_official_defaults() {
        let b = blocks();
        assert_eq!(build_dpi(&b.dpi, 1, false), QY.to_vec());
        assert_eq!(build_sleep(&b.sleep, 1, false), YY.to_vec());
        assert_eq!(build_polling(1, 1, &[0; 9]), UY.to_vec());
        // parsed like `Ky` / `Xy`: 6 stages 400..16000, stage 4 active, angle snap on; sleep 10 min, debounce 10 ms
        assert_eq!((b.dpi.count, b.dpi.active, b.dpi.angle_snap, b.dpi.ripple), (6, 4, 1, 0));
        assert_eq!(b.dpi.dpi, [400, 800, 1600, 2400, 6400, 16000, 20000, 32000]);
        assert_eq!((b.sleep.minutes, b.sleep.level1, b.sleep.debounce_ms), (10, 1, 10));
        // dongle: 56 / 15 bytes, byte 1 = full length, tail zero, same sums
        let d = build_dpi(&b.dpi, 1, true);
        assert_eq!((d.len(), d[1], &d[50..]), (56, 0x38, &[0x0F, 0xB4, 0, 0, 0, 0][..]));
        let s = build_sleep(&b.sleep, 1, true);
        assert_eq!(hex(&s), "05 0F 01 00 03 A8 00 FF 00 01 05 01 B0 00 00");
    }

    /// Settings changes produce exactly the reports `Jy` / `Zy` / `Uy` would (recomputed in Python from the snippets).
    #[test]
    fn read_modify_write() {
        let b = blocks();
        let s = to_settings(&b);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.dpi, s.debounce_ms), (4, 6, 4, crate::protocol::stages([400, 800, 1600, 2400, 6400, 16000]), 10));
        assert_eq!(s.extras.get("sleep"), Some(&10));
        assert_eq!(s.extras.get("angle_snap"), Some(&1));
        // nothing changed: nothing sent
        assert!(patch(&b, &s, false).unwrap().0.is_empty());
        // stage 2 -> 1000 DPI
        let mut n = s.clone();
        n.dpi[1] = 1000;
        let (frames, want) = patch(&b, &n, false).unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            hex(&frames[0]),
            "04 34 01 01 00 3F 00 00 90 E8 40 60 00 80 00 00 01 03 06 09 19 3E 00 00 04 FF FF 00 FF 00 00 00 FF 00 00 00 FF 00 FF \
             FF FF 00 FF FF 40 00 FF FF FF 03 10 7C"
        );
        assert_eq!(to_settings(&want).dpi[1], 1000);
        // debounce 4 ms and sleep 1 min: one sleep report
        let mut n = s.clone();
        n.debounce_ms = 4;
        n.extras.insert("sleep".into(), 1);
        let (frames, _) = patch(&b, &n, false).unwrap();
        assert_eq!(hex(&frames[0]), "05 0D 01 00 03 18 00 FF 00 01 02 01 1D");
        // 500 Hz: one polling report
        let mut n = s.clone();
        n.rate_idx = 3;
        let (frames, _) = patch(&b, &n, false).unwrap();
        assert_eq!(hex(&frames[0]), "06 09 01 02 FD 00 00 00 00");
        // everything at once, Hub order: polling, DPI, sleep; all pass the whitelist
        let mut n = s.clone();
        n.rate_idx = 1;
        n.active_stage = 2;
        n.dpi[5] = 26000;
        n.extras.insert("ripple".into(), 1);
        n.debounce_ms = 2;
        let (frames, _) = patch(&b, &n, true).unwrap();
        assert_eq!(frames.iter().map(|f| f[0]).collect::<Vec<_>>(), vec![6, 4, 5]);
        // byte for byte as `Uy(125,1,raw)`, `Jy({..dongle})`, `Zy({..debounce:2},!0)` (recomputed in Python)
        assert_eq!(hex(&frames[0]), "06 09 01 08 F7 00 00 00 00");
        assert_eq!(
            hex(&frames[1]),
            "04 38 01 01 01 3F 00 00 90 20 40 60 00 90 00 00 01 03 06 09 19 65 00 00 02 FF FF 00 FF 00 00 00 FF 00 00 00 FF 00 FF \
             FF FF 00 FF FF 40 00 FF FF FF 03 0F EA 00 00 00 00"
        );
        assert_eq!(hex(&frames[2]), "05 0F 01 00 03 A8 00 FF 00 01 01 01 AC 00 00");
        for f in &frames {
            assert!(allowed(f, true, Some(b.base(f[0]))), "{}", hex(f));
        }
        // DPI above 10000 must be a multiple of 100, debounce one of the Hub's choices
        let mut n = s.clone();
        n.dpi[0] = 10050;
        assert!(patch(&b, &n, false).is_err());
        let mut n = s.clone();
        n.debounce_ms = 14;
        assert!(patch(&b, &n, false).is_err());
    }

    /// 8 stages on the mouse: all of them are shown and can be changed or picked.
    #[test]
    fn eight_stages() {
        let mut raw = QY;
        raw[5] = 0xFF;
        raw[14] = 0x20; // stage 7 = 0x4E20 = 20000
        raw[22] = 0x4E;
        raw[15] = 0x00; // stage 8 = 0x7D00 = 32000
        raw[23] = 0x7D;
        raw[24] = 7;
        put_sum(&mut raw, 3, 49, 50);
        let mut b = blocks();
        b.dpi = parse_dpi(&raw).unwrap();
        let s = to_settings(&b);
        assert_eq!((s.dpi_count, s.active_stage, s.dpi), (8, 7, [400, 800, 1600, 2400, 6400, 16000, 20000, 32000]));
        assert_eq!(parse_light(&b.dpi).colors.len(), 8);
        assert!(patch(&b, &s, false).unwrap().0.is_empty());
        assert!(check_settings(&CAPS, DPI_MAX, &for_check(&s, &s), &s).is_ok());
        let mut n = s.clone();
        n.dpi[7] = 450;
        n.active_stage = 8;
        let (frames, want) = patch(&b, &n, false).unwrap();
        let f = &frames[0];
        assert_eq!((frames.len(), f[5], f[14], f[22], f[15], f[23], f[24]), (1, 0xFF, 0x20, 0x4E, 0xC2, 0x01, 8));
        assert!(allowed(f, false, Some(&raw)));
        assert_eq!(to_settings(&want), n);
        // KEEP leaves the stored stage; a stage above the ones in use cannot be picked
        n.active_stage = KEEP;
        assert_eq!(patch(&b, &n, false).unwrap().0[0][24], 7);
        n.active_stage = 9;
        assert!(patch(&b, &n, false).is_err());
    }

    /// A DPI-button note for a stage that is not in use (8 of 6) sets KEEP without a stage popup; a shown stage still pops up.
    /// `Jy`: `o=(1<<a)-1`, unused stages 0, `s=Math.max(1,Math.min(a,activeStage))`, one DPI report.
    #[test]
    fn stage_count() {
        assert!(CAPS.takes_stages(1) && CAPS.takes_stages(8) && !CAPS.takes_stages(9) && !CAPS.takes_stages(0));
        let b = blocks();
        let cur = to_settings(&b);
        let mut few = Settings { dpi_count: 2, active_stage: KEEP, ..cur.clone() };
        check_settings(&CAPS, DPI_MAX, &for_check(&few, &cur), &cur).unwrap();
        let (frames, want) = patch(&b, &few, false).unwrap();
        // the factory report with mask 3, stages 3..8 zero, stage 2 active; sum by hand:
        // 1+0+3 + (0x190: 144+1) + (0x320: 32+3) + stage 2 + colours and [49] as they were
        let mut hand = QY.to_vec();
        hand[5] = 3;
        hand[10..16].fill(0);
        hand[18..24].fill(0);
        hand[24] = 2;
        let sum = QY[3..=4].iter().chain(&QY[6..=7]).chain(&QY[25..=49]).map(|&x| x as u16).sum::<u16>() + 3 + 145 + 35 + 2;
        hand[50..52].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(frames, [hand.clone()]);
        assert!(allowed(&hand, false, Some(&QY)));
        let got = to_settings(&want);
        assert_eq!((got.dpi_count, got.active_stage, got.dpi), (2, 2, crate::protocol::stages([400, 800])));
        // and more: a value is used, an added stage without one starts at the Hub's default
        let mut b2 = b.clone();
        b2.dpi = parse_dpi(&hand).unwrap();
        few = Settings { dpi_count: 4, active_stage: 4, ..got.clone() };
        few.dpi[3] = 1250;
        check_settings(&CAPS, DPI_MAX, &for_check(&few, &got), &got).unwrap();
        let (frames, want) = patch(&b2, &few, false).unwrap();
        assert_eq!((frames.len(), frames[0][5], frames[0][24]), (1, 0x0F, 4));
        assert!(allowed(&frames[0], false, Some(&hand)));
        assert_eq!(to_settings(&want).dpi, crate::protocol::stages([400, 800, DPI_FALLBACK[2], 1250]));
        assert_eq!(frames[0][25..49], QY[25..49]);
        // a stage in use never becomes 0
        few.dpi[0] = 0;
        assert!(check_settings(&CAPS, DPI_MAX, &for_check(&few, &got), &got).is_err() && patch(&b2, &few, false).is_err());
        for (dpi_count, active_stage) in [(0, 1), (9, 1), (3, 4)] {
            assert!(patch(&b, &Settings { dpi_count, active_stage, ..cur.clone() }, false).is_err());
        }
    }

    #[test]
    fn stage_note_beyond_shown() {
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let popups = Arc::new(Mutex::new(Vec::new()));
        let seen = popups.clone();
        let cx = Ctx {
            shared: shared.clone(),
            on_event: Box::new(move |_, e| {
                if let Event::DpiButton(n) = e {
                    seen.lock().unwrap().push(n);
                }
            }),
        };
        shared.lock().unwrap().settings = Some(to_settings(&blocks()));
        let mut d = Atlas3315::default();
        d.keep(Note::Stage(8));
        d.publish(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, KEEP);
        assert!(popups.lock().unwrap().is_empty());
        d.keep(Note::Stage(3));
        d.publish(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, 3);
        assert_eq!(*popups.lock().unwrap(), vec![3]);
    }

    #[test]
    fn whitelist() {
        let b = blocks();
        let dpi = build_dpi(&b.dpi, 1, false);
        let slp = build_sleep(&b.sleep, 1, false);
        assert!(allowed(&dpi, false, Some(&QY)) && allowed(&slp, false, Some(&YY)) && allowed(&UY, false, Some(&UY)));
        // writes need the report as read
        assert!(!allowed(&dpi, false, None));
        // never OSD or unknown report IDs, and no empty button, macro or profile report
        for id in [3u8, 8, 9, 12, 0x0F, 0xA1] {
            let mut f = vec![0u8; 64];
            f[0] = id;
            assert!(!allowed(&f, false, Some(&QY)), "id {id:02X}");
            assert!(!allowed(&f[..report_len(ID_DPI, false)], false, Some(&QY)), "id {id:02X}");
        }
        // the Hub's profile switch zy(1,5), and nothing near it
        assert!(allowed(&[0x0C, 0x06, 0x02, 0xFD, 0x05, 0xFA], false, None));
        assert!(allowed(&[0x0C, 0x0A, 0x02, 0xFD, 0x05, 0xFA, 0, 0, 0, 0], true, None));
        for bad in [[0x0C, 0x06, 0x06, 0xF9, 0x05, 0xFA], [0x0C, 0x06, 0x02, 0xFC, 0x05, 0xFA], [0x0C, 0x06, 0x02, 0xFD, 0x04, 0xFB]] {
            assert!(!allowed(&bad, false, None));
        }
        assert!(!allowed(&[0x0C, 0x06, 0x02, 0xFD, 0x05, 0xFA], true, None));
        // a macro only goes out as a whole slot (`write_macro`)
        assert!(!allowed(&keys::macro_frames(0, &keys::EMPTY_MACRO)[0], false, None));
        // polling: only 8/4/2/1 with complement, kept bytes 5..8
        for code in [0x10u8, 0x20, 0x40, 0x03, 0x00] {
            assert!(!allowed(&build_polling(code, 1, &UY), false, Some(&UY)), "code {code:02X}");
        }
        let mut p = UY;
        p[6] = 1;
        assert!(!allowed(&p, false, Some(&UY)));
        // DPI: a colour together with something else, the colour of an unused stage, a mask with a hole or without
        // stages, a colour together with the stage count, a DPI left in an unused stage, byte 6, a bad sum or a stage above 32000 are refused
        let fix = |mut f: Vec<u8>| {
            put_sum(&mut f, 3, 49, 50);
            f
        };
        let mut c = dpi.clone();
        c[25] = 0;
        assert!(allowed(&fix(c.clone()), false, Some(&QY)), "a colour alone");
        c[24] = 1;
        assert!(!allowed(&fix(c), false, Some(&QY)));
        let mut c = dpi.clone();
        c[43] ^= 1; // stage 7 of 6
        assert!(!allowed(&fix(c), false, Some(&QY)));
        let mut c = dpi.clone();
        c[5] = 0x1F;
        assert!(!allowed(&fix(c.clone()), false, Some(&QY)), "stage 6 still has a DPI");
        c[13] = 0;
        c[21] = 0;
        assert!(allowed(&fix(c.clone()), false, Some(&QY)), "five stages");
        c[25] = 0;
        assert!(!allowed(&fix(c.clone()), false, Some(&QY)), "and a colour");
        c[25] = QY[25];
        c[5] = 0x1D;
        assert!(!allowed(&fix(c.clone()), false, Some(&QY)));
        c[5] = 0;
        assert!(!allowed(&fix(c), false, Some(&QY)));
        let mut c = dpi.clone();
        c[6] = 1;
        assert!(!allowed(&fix(c), false, Some(&QY)));
        let mut c = dpi.clone();
        c[51] ^= 1;
        assert!(!allowed(&c, false, Some(&QY)));
        let mut c = dpi.clone();
        c[13] = 0x01;
        c[21] = 0x7D; // 32001
        assert!(!allowed(&fix(c), false, Some(&QY)));
        // sleep: reserved bytes 6..8, level-1 ticks, odd debounce code are refused
        let fix = |mut f: Vec<u8>| {
            put_sum(&mut f, 3, 10, 11);
            f
        };
        for (i, v) in [(7usize, 0u8), (9, 5), (10, 7), (3, 1)] {
            let mut c = slp.clone();
            c[i] = v;
            assert!(!allowed(&fix(c), false, Some(&YY)), "byte {i}");
        }
        // cable-length report through the dongle (and the other way round)
        assert!(!allowed(&dpi, true, Some(&QY)) && !allowed(&build_dpi(&b.dpi, 1, true), false, Some(&QY)));
    }

    #[test]
    fn profile() {
        assert_eq!(parse_profile(&[0x0C, 0x07, 0x00, 0x03, 0xFC, 0x05, 0xFA]), 3);
        assert_eq!(parse_profile(&[0x0C, 0x07, 0x02, 0xFD, 0x00, 0x00, 0x00]), 2);
        // laid out like the write (`zy`: 0C 06 p ~p 05 FA): [3] is ~p, so `Ry` falls back to [2]
        assert_eq!(parse_profile(&[0x0C, 0x06, 0x02, 0xFD, 0x05, 0xFA]), 2);
        // `Ry` tries [3]/[4] first: here [3]=5, [4]=~5
        assert_eq!(parse_profile(&[0x0C, 0x02, 0xFD, 0x05, 0xFA, 0x00, 0x00]), 5);
        assert_eq!(parse_profile(&[0x0C, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00]), 1);
    }

    #[test]
    fn notifications() {
        assert_eq!(parse_note(&[3, 0x10, 0x50, 0x00, 0x04, 0]), Some(Note::Ack { ok: true, id: 4 }));
        assert_eq!(parse_note(&[3, 0x10, 0x50, 0x01, 0x05, 0]), Some(Note::Ack { ok: false, id: 5 }));
        assert_eq!(parse_note(&[0, 3, 0x10, 0x50, 0x00, 0x06]), Some(Note::Ack { ok: true, id: 6 }));
        assert_eq!(parse_note(&[3, 0x00, 0x10, 0x03, 0x00]), Some(Note::Stage(3)));
        assert_eq!(parse_note(&[3, 0x00, 0x10, 0x20, 0x00]), Some(Note::Stage(2)));
        assert_eq!(parse_note(&[3, 0x00, 0x10, 0x09, 0x00]), None);
        assert_eq!(
            parse_note(&[3, 0x10, 0x41, 0x03, 0x55]),
            Some(Note::Power(Battery { percent: Some(85), charging: true, ..Battery::now() }))
        );
        assert_eq!(parse_note(&[3, 0x10, 0x41, 0x02, 0xC8]), Some(Note::Power(Battery { percent: Some(100), charging: false, ..Battery::now() })));
        assert_eq!(parse_note(&[3, 0x10, 0x20, 0x01, 0x00]), None, "polling change is ignored like the Hub's listener");
        assert_eq!(parse_note(&[1, 0x10, 0x41, 0x03, 0x55]), None, "other report IDs are not notifications");
    }

    /// An ATLAS 3315 on the cable, in memory: five profiles with their own reports, ten shared macro slots.
    pub struct Sim {
        profile: u8,
        /// Per profile: polling, DPI, sleep, buttons.
        reports: Vec<std::collections::HashMap<u8, Vec<u8>>>,
        macros: Vec<[u8; 128]>,
        asked: (u8, u8),
        part: usize,
        writes: Vec<(u8, u8)>,
        /// This write from now is taken but not stored, or stored wrong.
        lose: Option<usize>,
    }

    impl Sim {
        fn new() -> Sim {
            let mut qy = keys::EMPTY_MACRO.to_vec(); // room for 59 bytes
            qy.truncate(keys::BUTTONS_LEN);
            qy[..3].copy_from_slice(&[8, 59, 1]);
            for (k, t) in [2, 3, 4, 5, 6, 1, 1, 1, 1, 13, 1, 1, 1, 1, 1, 1, 9, 10].iter().enumerate() {
                qy[3 + 3 * k] = *t;
            }
            put_sum(&mut qy, 3, 56, 57);
            let one = [(ID_POLLING, UY.to_vec()), (ID_DPI, QY.to_vec()), (ID_SLEEP, YY.to_vec()), (ID_BUTTONS, qy)];
            Sim { profile: 1, reports: vec![one.into_iter().collect(); 5], macros: vec![[0xFF; 128]; 10], asked: (0, 0), part: 0, writes: vec![], lose: None }
        }

        pub fn set(&mut self, f: &[u8]) -> Result<(), String> {
            if f[0] == ID_READ_REQ {
                self.asked = (f[1], f[4]);
                self.part = 0;
                return Ok(());
            }
            self.writes.push((f[0], f[2]));
            let lost = self.lose == Some(0);
            self.lose = self.lose.and_then(|n| n.checked_sub(1));
            match f[0] {
                // two bytes swapped: the sum still fits
                ID_BUTTONS | ID_DPI if lost => {
                    let (mut x, i) = (f.to_vec(), if f[0] == ID_DPI { 28 } else { 6 });
                    x.swap(i, if f[0] == ID_DPI { i + 1 } else { i + 3 });
                    self.reports[f[2] as usize - 1].insert(f[0], x);
                }
                _ if lost => {}
                ID_PROFILE => self.profile = f[2],
                ID_MACRO => {
                    let at = 60 * f[3] as usize;
                    let n = f[1] as usize - 4;
                    self.macros[f[2] as usize - 1][at..at + n].copy_from_slice(&f[4..4 + n]);
                }
                id => {
                    self.reports[f[2] as usize - 1].insert(id, f.to_vec());
                }
            }
            Ok(())
        }

        pub fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
            let (want, arg) = self.asked;
            match id {
                ID_READ_REQ => Ok(vec![ID_READ_REQ, 1, 0, 0, 0, 0, 0, 0]),
                _ if id != want => Err("report lain".into()),
                ID_PROFILE => Ok(vec![12, 7, 0, self.profile, !self.profile, 5, !5]),
                ID_MACRO => {
                    let mut data = self.macros[arg as usize - 1].to_vec();
                    data.resize(183, 0);
                    self.part += 1;
                    Ok([&[ID_MACRO, 64, arg][..], &data[61 * (self.part - 1)..61 * self.part]].concat())
                }
                _ => Ok(self.reports[arg as usize - 1][&id].clone()),
            }
        }
    }

    /// The whole path on a simulated mouse: read, back up, write, read back, put back what failed.
    #[test]
    fn simulated_mouse() {
        use crate::protocol::{MacroKind, DEFAULT_BUTTONS};
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Atlas3315 { sim: Some(Sim::new()), ..Default::default() };
        let dir = super::super::CONFIG_DIR.get().unwrap();
        let _ = std::fs::remove_dir_all(dir);
        let saved = || std::fs::read_dir(dir.join("mouse-backup")).map_or(0, |d| d.count());
        macro_rules! sim { () => { d.sim.as_mut().unwrap() } }
        macro_rules! sent { () => { std::mem::take(&mut sim!().writes) } }
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!((st.error, st.profile, st.buttons, st.light.unwrap().colors.len()), (None, Some(1), Some(DEFAULT_BUTTONS), 6));

        // one colour
        let red = Light { colors: vec![None, None, Some("#102030".into())], ..Default::default() };
        d.apply_light(&cx, &red).unwrap();
        assert_eq!((sent!(), saved()), (vec![(ID_DPI, 1)], 1));
        assert_eq!(cx.state().light.unwrap().colors[2].as_deref(), Some("#102030"));
        d.apply_light(&cx, &red).unwrap();
        assert!(sent!().is_empty());

        // a button, then a macro button: refused until this app put the macro there
        let mut b = DEFAULT_BUTTONS;
        b[7] = [0x30, 0xEA, 0, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!((sent!(), cx.state().buttons), (vec![(ID_BUTTONS, 1)], Some(b)));
        b[3] = [0x70, 1, 1, 2];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        let mac = |n: u16, ms: u16| Some(Macro { name: "Uji".into(), events: (0..n).map(|i| MacroEvent { kind: MacroKind::Key, code: 4, down: i % 2 == 0, delay: ms }).collect() });
        d.upload_macro(&cx, &[None, mac(20, 5)], &[]).unwrap();
        assert_eq!(sent!(), vec![(ID_MACRO, 2); 3]);
        d.upload_macro(&cx, &[None, mac(20, 5)], &[]).unwrap();
        assert!(sent!().is_empty(), "already there");
        // held: the mode is in the slot, so the slot goes out again before the button
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(sent!(), [(ID_MACRO, 2), (ID_MACRO, 2), (ID_MACRO, 2), (ID_BUTTONS, 1)]);
        assert_eq!((cx.state().buttons, sim!().macros[1][0]), (Some(b), 2));
        // saving another macro keeps how it plays; a slot another button plays is not replaced
        assert!(d.upload_macro(&cx, &[None, mac(4, 5)], &[1]).unwrap_err().contains("tombol lain"));
        d.upload_macro(&cx, &[None, mac(4, 300)], &[]).unwrap();
        assert_eq!((cx.state().buttons, sim!().macros[1][0]), (Some(b), 2));
        // one slot plays one way
        let mut two = b;
        two[4] = [0x70, 1, 1, 0];
        assert!(d.apply_buttons(&cx, two).unwrap_err().contains("satu cara main"));
        two[4] = [0x70, 1, 1, 2];
        d.apply_buttons(&cx, two).unwrap();
        assert_eq!(cx.state().buttons, Some(two));
        sent!();

        // lost writes are noticed and undone: the button report (with the slot's play mode), a macro, a colour
        let (slots, reports) = (sim!().macros.clone(), sim!().reports[0].clone());
        d.upload_macro(&cx, &[None, None, mac(4, 5)], &[]).unwrap();
        let mut half = two;
        half[5] = [0x70, 2, 1, 4];
        sim!().lose = Some(3);
        assert!(d.apply_buttons(&cx, half).unwrap_err().contains("tidak cocok"));
        assert_eq!((sim!().macros[2][0], cx.state().buttons), (0, Some(two)));
        assert_eq!(sim!().reports[0][&ID_BUTTONS], reports[&ID_BUTTONS]);
        sim!().lose = Some(0);
        assert!(d.upload_macro(&cx, &[None, mac(8, 5)], &[]).unwrap_err().contains("simpan macro gagal"));
        assert_eq!(sim!().macros[1], slots[1], "the old macro is back");
        sim!().lose = Some(0);
        assert!(d.apply_light(&cx, &Light { colors: vec![Some("#000000".into())], ..Default::default() }).is_err());
        assert_eq!(sim!().reports[0][&ID_DPI], reports[&ID_DPI]);
        // a macro of another app that is longer than what can be read back only stays in the copy
        sim!().macros[5] = keys::macro_buf(&mac(30, 9).unwrap().events, 1).unwrap();
        sim!().lose = Some(0);
        assert!(d.upload_macro(&cx, &[None, None, None, None, None, mac(4, 5)], &[]).unwrap_err().contains("mouse-backup"));

        // profiles
        d.set_profile(&cx, 5).unwrap();
        assert_eq!((cx.state().profile, cx.state().buttons), (Some(5), Some(DEFAULT_BUTTONS)));
        assert!(d.set_profile(&cx, 6).is_err() && d.set_profile(&cx, 0).is_err());
        sim!().lose = Some(0);
        assert_eq!(d.set_profile(&cx, 2).unwrap_err(), "Mouse tetap di profil 5.");
        sim!().profile = 1; // switched on the mouse itself
        sent!();
        let mut set = cx.state().settings.unwrap();
        set.dpi[0] = 450;
        assert_eq!(d.apply_settings(&cx, set.clone()).unwrap_err(), OTHER_PROFILE);
        assert!(sent!().is_empty());
        assert_eq!((cx.state().profile, cx.state().buttons), (Some(1), Some(two)));
        d.apply_settings(&cx, set).unwrap();
        assert_eq!(cx.state().light.unwrap().colors[2].as_deref(), Some("#102030"), "settings keep the colours");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The user changes one setting while other software changed others on the mouse: those stay (`device::rebase` puts
    /// the edited field on what `fresh_settings` returns).
    #[test]
    fn other_changes_survive() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Atlas3315 { sim: Some(Sim::new()), ..Default::default() };
        d.read_all(&cx);
        let shown = cx.state().settings.unwrap();

        // other software: stage 2 = 1000 DPI and active, a colour, angle snap off, sleep and debounce
        let sim = d.sim.as_mut().unwrap();
        let dpi = sim.reports[0].get_mut(&ID_DPI).unwrap();
        (dpi[9], dpi[17], dpi[24], dpi[3], dpi[28]) = (0xE8, 3, 2, 0, 0x12);
        put_sum(dpi, 3, 49, 50);
        let mut slp = parse_sleep(&sim.reports[0][&ID_SLEEP]).unwrap();
        (slp.minutes, slp.debounce_ms) = (SLEEP_MIN[0].0 as u8, DEBOUNCE_MS[0]);
        sim.reports[0].insert(ID_SLEEP, build_sleep(&slp, 1, false));
        let theirs = sim.reports[0].clone();

        // the polling rate: only that report goes out
        let mut new = d.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((new.dpi[1], new.active_stage, new.debounce_ms), (1000, 2, DEBOUNCE_MS[0]));
        assert_eq!((new.extras["angle_snap"], new.extras["sleep"]), (0, SLEEP_MIN[0].0));
        assert!(new != shown && cx.state().settings.as_ref() == Some(&new));
        assert!(cx.state().light.unwrap().colors[1].as_deref().unwrap().starts_with("#12"));
        new.rate_idx = if shown.rate_idx == 1 { 2 } else { 1 };
        d.apply_settings(&cx, new).unwrap();
        let sim = d.sim.as_mut().unwrap();
        assert_eq!(std::mem::take(&mut sim.writes), [(ID_POLLING, 1)]);
        assert_eq!((&sim.reports[0][&ID_DPI], &sim.reports[0][&ID_SLEEP]), (&theirs[&ID_DPI], &theirs[&ID_SLEEP]));

        // a DPI: in the same report as their changes, which stay
        let mut new = d.fresh_settings(&cx).unwrap().unwrap();
        new.dpi[0] = 450;
        d.apply_settings(&cx, new).unwrap();
        let sim = d.sim.as_mut().unwrap();
        assert_eq!(std::mem::take(&mut sim.writes), [(ID_DPI, 1)]);
        let mut want = theirs[&ID_DPI].clone();
        (want[8], want[16]) = (0xC2, 1);
        put_sum(&mut want, 3, 49, 50);
        assert_eq!(sim.reports[0][&ID_DPI], want);

        // a stage picked on the mouse during the read counts
        d.stage = Some(3);
        assert_eq!(d.fresh_settings(&cx).unwrap().unwrap().active_stage, 3);

        // on another profile, or without an answer, there is nothing to start from
        d.sim.as_mut().unwrap().profile = 4;
        assert_eq!(d.fresh_settings(&cx).unwrap_err(), OTHER_PROFILE);
        assert_eq!(cx.state().profile, Some(4));
        let st = cx.state().settings;
        assert!(d.sim.take().unwrap().writes.is_empty());
        assert!(d.fresh_settings(&cx).is_err());
        assert_eq!(cx.state().settings, st);
    }

    /// The Hub's factory colours (`Ey` = the RGB bytes of `qy`) and one changed colour.
    #[test]
    fn stage_colors() {
        let b = blocks();
        let l = parse_light(&b.dpi);
        let colors: Vec<_> = l.colors.iter().flatten().map(|c| c.as_str()).collect();
        assert_eq!(colors, ["#ffff00", "#ff0000", "#00ff00", "#0000ff", "#00ffff", "#ff00ff"]);
        for dongle in [false, true] {
            let old = build_dpi(&b.dpi, 1, dongle);
            assert_eq!(build_dpi(&with_colors(&b.dpi, &l).unwrap(), 1, dongle), old, "same colours: nothing to send");
            let one = Light { colors: vec![None, Some("#010203".into())], ..Default::default() };
            let f = build_dpi(&with_colors(&b.dpi, &one).unwrap(), 1, dongle);
            let mut want = old.clone();
            want[28..31].copy_from_slice(&[1, 2, 3]);
            // 0x0FB4 - 255 + 6 = 0x0EBB
            want[50..52].copy_from_slice(&[0x0E, 0xBB]);
            assert_eq!(f, want);
            assert!(allowed(&f, dongle, Some(&QY)) && allowed(&old, dongle, Some(&f[..52])), "and back again");
        }
        for bad in [vec![Some("red".to_string())], vec![Some("#12345".into())], vec![None, None, None, None, None, None, Some("#000000".into())]] {
            assert!(with_colors(&b.dpi, &Light { colors: bad, ..Default::default() }).is_err());
        }
    }

    #[test]
    fn caps_safe() {
        assert!(!CAPS.reset && !CAPS.verified);
        assert!(!CAPS.onboard.remappable.contains(&0), "left is locked");
        assert!(CAPS.rates_hz.iter().all(|&r| r <= 1000));
        assert!(dpi_ok(50) && dpi_ok(10000) && dpi_ok(10100) && dpi_ok(32000) && !dpi_ok(10050) && !dpi_ok(32100));
    }

    /// Caps dpi_ranges / debounce_opts take exactly what the driver's own checks take.
    #[test]
    fn caps_match_encoder() {
        for v in 0..=40000u16 {
            assert_eq!(super::super::dpi_valid(&CAPS, CAPS.dpi_ranges, DPI_MAX, v), dpi_ok(v), "DPI {v}");
        }
        for v in [49u16, 10050, 10099, 32100, 32050] {
            assert!(!super::super::dpi_valid(&CAPS, CAPS.dpi_ranges, DPI_MAX, v), "DPI {v}");
        }
        assert_eq!(CAPS.max_stages, 8);
        let b = blocks();
        let s = to_settings(&b);
        for &d in CAPS.debounce_opts {
            let mut n = s.clone();
            n.debounce_ms = d;
            assert!(check_settings(&CAPS, DPI_MAX, &n, &s).is_ok(), "debounce {d}");
            let (frames, want) = patch(&b, &n, false).unwrap();
            assert_eq!(want.sleep.debounce_ms, d);
            for f in &frames {
                assert!(allowed(f, false, Some(b.base(f[0]))), "{}", hex(f));
            }
        }
        for d in [0u8, 1, 3, 14, 25, 40, 51] {
            let mut n = s.clone();
            n.debounce_ms = d;
            assert!(check_settings(&CAPS, DPI_MAX, &n, &s).is_err(), "debounce {d}");
        }
    }

    /// Audit B (atlas3315 559, 805-811): the shared receiver FA60 is claimed only after the mouse's own event shows
    /// the ATLAS deviceId 0x10; another deviceId (Inno X2 / ONI R1 / Ignix V2) or none yet is a clear reason, not
    /// a silent "ATLAS 3315 asleep".
    #[test]
    fn fa60_needs_atlas_device_id() {
        let u = Fa60::Unknown;
        // ATLAS power event / ACK / stage with deviceId 0x10 (ReadFile framing, report ID first)
        assert_eq!(u.see(&[3, 0x10, 0x41, 0x03, 0x55]), Fa60::Atlas);
        assert_eq!(u.see(&[0, 3, 0x10, 0x50, 0x00, 0x06]), Fa60::Atlas);
        assert_eq!(u.see(&[3, 0x10, 0x10, 0x02, 0x00]), Fa60::Atlas);
        // Ignix V2 F1V2 (0xAD) / an Inno X2 guess (0x61): not ATLAS
        assert_eq!(u.see(&[3, 0xAD, 0x41, 0x01, 0x08]), Fa60::Other(0xAD));
        assert_eq!(u.see(&[3, 0x61, 0x10, 0x02, 0x00]), Fa60::Other(0x61));
        // deviceId 0 (the Hub's stage events do not check it), other report IDs, short reports: undecided
        assert_eq!(u.see(&[3, 0x00, 0x10, 0x03, 0x00]), Fa60::Unknown);
        assert_eq!(u.see(&[1, 0x10, 0x41, 0x03, 0x55]), Fa60::Unknown);
        assert_eq!(u.see(&[3, 0x10]), Fa60::Unknown);
        // once proven ATLAS, a stray foreign byte does not undo it; a later ATLAS event overrides a foreign one
        assert_eq!(Fa60::Atlas.see(&[3, 0xAD, 0x41, 0x01, 0x08]), Fa60::Atlas);
        assert_eq!(Fa60::Other(0xAD).see(&[3, 0x10, 0x41, 0x03, 0x55]), Fa60::Atlas);
        // the reasons name the receiver and say nothing was sent
        let other = Fa60::Other(0xAD).note();
        assert!(other.contains("1D57:FA60") && other.contains("bukan ATLAS 3315") && other.contains("0xAD"), "{other}");
        assert!(other.contains("Ignix V2") && !other.contains("belum didukung"), "{other}");
        let x2 = Fa60::Other(0x61).note();
        assert!(x2.contains("bukan ATLAS 3315") && x2.contains("belum didukung") && !x2.contains("Ignix"), "{x2}");
        let unknown = Fa60::Unknown.note();
        assert!(unknown.contains("belum dikenali") && unknown.contains("tombol DPI") && unknown.contains("tidak ada yang dikirim"), "{unknown}");
        assert!(Fa60::Atlas.note().is_empty());
    }

    /// Audit B (atlas3315 793, 843-845): a reconnect keeps the last power level, and a tick without an event never
    /// turns a known level into an unknown one.
    #[test]
    fn battery_kept_across_reconnect() {
        let bat = |p: Option<u8>, c: bool| Battery { percent: p, charging: c, ..Battery::now() };
        let mut d = Atlas3315 { battery: Some(bat(Some(66), false)), ..Default::default() };
        d.release();
        assert_eq!(d.battery, Some(bat(Some(66), false)), "release keeps the level");
        assert!(d.battery_new, "and publishes it again after the reconnect");
        // tick: event wins, cable means charging
        assert_eq!(battery_now(Some(&bat(Some(40), false)), true, Some(&bat(Some(66), false))), bat(Some(40), true));
        // no event since start: the level State shows stays, without an old charging flag
        assert_eq!(battery_now(None, false, Some(&bat(Some(66), true))), bat(Some(66), false).old());
        assert_eq!(battery_now(None, true, Some(&bat(Some(66), false))), bat(Some(66), true).old());
        // nothing known at all: unknown, as before
        assert_eq!(battery_now(None, false, None), bat(None, false));
    }
}
