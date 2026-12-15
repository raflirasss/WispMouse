//! Press Play SPIRIT Pro 3950 (Hub driver `spirit-pro-8k`, 3151:4026 cable / 3151:402D dongle) and SPIRIT Pro 3950
//! Smokey Black (Hub driver `spirit-pro-8k-v2`, 3151:503A cable / 3151:503D dongle). One file, one `Model` each:
//! both talk 64-byte feature reports, but with two different command sets ("v1" and "v2" below). Never mix them:
//! the same byte means different things (v1 0x02 = factory reset, v2 0x02 = set profile).
//!
//! Protocol: built only from the official Press Play Hub WebHID bundle (useDevices-*.js, classes `pC` = v1 and
//! `xT` = v2), read as text, never run. Not tested on a real mouse yet.
//! - config collection: usage page 0xFFFF usage 2, feature report ID 0, 64 data bytes (`sendFeatureReport(0, ..)`).
//! - short request `cmd body.. ck`: byte 7 = checksum of bytes 0..6 when cmd < 0xF0. v1 `kS` = `~sum & 255`,
//!   v2 `ow` = `255 - sum & 255`: written differently, same value (see test `checksums_agree`).
//! - block write (v1 SET_OPT0/SET_OPT1, v2 SET_DPI): the block the mouse returned, patched, with byte 0 = cmd and
//!   byte 7 = checksum. Everything we do not understand stays as the mouse sent it.
//! - dongle: after each request a FETCH 0xFC frame makes the receiver hand over the mouse's reply; v2 also sends
//!   POLL 0xF7 + SELECT_24G 0xF6 [5] before each request/block write ("dongleSelect").
//! - battery (dongle only): POLL 0xF7, then the reply holds the percent. The Hub has no battery read over the cable
//!   (POLL is a receiver command), so there the last known percent is kept and charging = cable plugged in.
//! - DPI button: report ID 5 `0C stage 00` on the sibling collection 0xFFFF usage 1 (Hub `Ld`).
//!
//! What we send is limited by `allowed()`: the Hub's read commands, its settings writes for polling, DPI stages,
//! active stage, LOD, straight-line correction, ripple, motion sync and kill mode, and nothing else. Never factory
//! reset (v1 0x02, v2 0x0E), profiles, keys/macros, sleep/debounce values with unknown units, angle tune, unused
//! commands (true 8K, low latency, gun, countdown, light, SET_ALL_PARAMS0) or 8000 Hz polling (enum 0x81).

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x3151;
const USAGE_PAGE: u16 = 0xFFFF;
/// Config collection (Hub meta `usagePage:65535, usage:2`).
const USAGE_CONFIG: u16 = 2;
/// DPI-button notifications (Hub `Ld`: `e.usagePage===65535&&e.usage===1`).
const USAGE_NOTIFY: u16 = 1;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

pub const LEN: usize = 64;
pub type Frame = [u8; LEN];

// v1 commands (Hub enum `U`), only the ones we send
const V1_HELLO: u8 = 0xFD;
const V1_GET_INFOR: u8 = 0x8F;
const V1_GET_REV: u8 = 0x80;
const V1_GET_OPT0: u8 = 0xD3;
const V1_GET_OPT1: u8 = 0xD4;
const V1_SET_OPT0: u8 = 0x53;
const V1_SET_OPT1: u8 = 0x54;
// v2 commands (Hub enum `G`), only the ones we send
const V2_GET_INFOR: u8 = 0x8F;
const V2_GET_ALL_PARAMS0: u8 = 0x9F;
const V2_GET_DPI: u8 = 0x90;
const V2_SET_DPI: u8 = 0x10;
const V2_SET_REPORT_RATE: u8 = 0x08;
const V2_SET_SILENT_HEIGHT: u8 = 0x11;
const V2_SET_LINE_REPAIR: u8 = 0x12;
const V2_SET_WAVE_REPAIR: u8 = 0x13;
const V2_SET_MOTION_SYNC: u8 = 0x14;
const V2_SET_FPS20000: u8 = 0x15;
const V2_SELECT_24G: u8 = 0xF6;
// both (no checksum: cmd >= 0xF0)
const FETCH: u8 = 0xFC;
const POLL: u8 = 0xF7;

/// Polling rate wire codes (Hub `NS` / `mw`): `{value:8,hz:125},{value:4,hz:250},{value:2,hz:500},{value:1,hz:1e3},
/// {value:132,hz:2e3},{value:130,hz:4e3}`. 8000 Hz (`{value:129,hz:8e3}`) is left out on purpose.
const RATES: [(u16, u8); 6] = [(125, 0x08), (250, 0x04), (500, 0x02), (1000, 0x01), (2000, 0x84), (4000, 0x82)];
const RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
/// The 8000 Hz code: never sent, not even back as read.
const RATE_8K: u8 = 0x81;
/// `Settings.rate_idx` for a stored rate we do not offer (8000 Hz or an unknown code), `active_stage` for a stored
/// stage outside the count, and a DPI that is not a valid 50..30000 step: shown as unknown, kept unless picked.
const KEEP: u8 = 0;
/// A write or read-back that was not answered leaves State older than the mouse: it is read again this often.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
/// A plugged-in id whose config collection (usage page 0xFFFF usage 2) is not there.
const NO_CONFIG: &str = "Mouse terdeteksi, tapi interface konfigurasinya tidak ditemukan (coba colok ulang)";

/// DPI limits (Hub `dpi:{stages:6,min:50,max:IS,step:50}`, `IS=3e4`) and the default table `LS`.
const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 30000;
const DPI_STEP: u16 = 50;
const DEFAULT_DPI: [u16; 6] = [400, 800, 1600, 3200, 6400, 30000];

// DPI block (v1 GET_OPT1 reply / v2 GET_DPI reply, Hub `US` / `bw`): [1] profile, [2] active stage (0-based),
// [3] unknown ('max'/'count', kept), X DPI u16 LE at 8.., Y DPI u16 LE at 24.., RGB 6x3 at 40.. (kept)
const D_PROFILE: usize = 1;
const D_STAGE: usize = 2;
const D_X: usize = 8;
const D_Y: usize = 24;

// v1 OPT0 block (Hub `BS`): [8] profile, [9] rate, u16 LE [12..13] bit 2 = ripple ('smooth'), [52] LOD,
// [53] straight-line correction ('angelSnap'), [54] kill mode (`killMode:+(e.raw[54]===1)`)
const O_PROFILE: usize = 8;
const O_RATE: usize = 9;
const O_RIPPLE: usize = 12;
const RIPPLE_BIT: u8 = 4;
/// (Settings.extras key, OPT0 byte) of the plain-byte v1 extras (ripple is a bit, handled apart).
const V1_EXTRAS: &[(&str, usize)] = &[("lod", 52), ("angle_snap", 53), ("kill_mode", 54)];

// v2 ALL_PARAMS0 block (Hub `Sw`): [8] profile, [15] rate, [16] LOD ('silentHeight'), [17] line repair,
// [18] wave repair (ripple), [19] motion sync, [28] kill mode ('fps20000', UI label "Kill Mode")
const P_PROFILE: usize = 8;
const P_RATE: usize = 15;
/// (Settings.extras key, ALL_PARAMS0 byte, set command) in the Hub's write order (`writeAllParams`).
const V2_EXTRAS: &[(&str, usize, u8)] = &[
    ("lod", 16, V2_SET_SILENT_HEIGHT),
    ("angle_snap", 17, V2_SET_LINE_REPAIR),
    ("ripple", 18, V2_SET_WAVE_REPAIR),
    ("motion_sync", 19, V2_SET_MOTION_SYNC),
    ("kill_mode", 28, V2_SET_FPS20000),
];

/// LOD choices (Hub `zS=[{value:0,label:`0.7 mm`},{value:1,label:`1 mm`},{value:2,label:`2 mm`}]`).
const LOD: &[(u16, &str)] = &[(0, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];

static EXTRAS_V1: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "kill_mode", label: "Kill mode", options: TOGGLE },
];
static EXTRAS_V2: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "kill_mode", label: "Kill mode", options: TOGGLE },
];

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], extras: &'static [Extra], usb_ids: &'static [(u16, u16)]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max: DPI_MAX,
        dpi_step: DPI_STEP,
        // 2000/4000 Hz: offered by the Hub (v1 on both connections, v2 only through the dongle); 8000 Hz never
        rates_hz: &RATES_HZ,
        debounce_max: 0,
        debounce_opts: &[],
        // 50..30000 by 50 (dpi_step)
        dpi_ranges: &[],
        // Hub `dpi:{stages:6,..}`; the DPI block holds 6 X/Y pairs
        max_stages: 6,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

pub static CAPS_V1: Caps =
    caps("spirit-pro-8k", "Spirit Pro 3950", &["Spirit Pro 3950"], &EXTRAS_V1, &[(VID, 0x4026), (VID, 0x402D)]);
pub static CAPS_V2: Caps = caps(
    "spirit-pro-8k-v2",
    "Spirit Pro 3950 Smokey Black",
    &["Spirit Pro 3950 Smokey Black"],
    &EXTRAS_V2,
    &[(VID, 0x503A), (VID, 0x503D)],
);

/// Everything that differs between the two mice of this file.
pub struct Model {
    pub caps: &'static Caps,
    pid_wired: u16,
    pid_dongle: u16,
    /// Smokey Black command set (Hub class `xT`) instead of the first one (`pC`).
    v2: bool,
}

pub static SPIRIT_PRO_8K: Model = Model { caps: &CAPS_V1, pid_wired: 0x4026, pid_dongle: 0x402D, v2: false };
pub static SPIRIT_PRO_8K_V2: Model = Model { caps: &CAPS_V2, pid_wired: 0x503A, pid_dongle: 0x503D, v2: true };

// ---------- frames ----------

/// Checksum of bytes 0..6. v1 `kS`: `for(let e=0;e<7;e++)n=n+(t[e]??0)&255;return~n&255`,
/// v2 `ow`: same loop, `return 255-n&255`.
fn ck(b: &[u8]) -> u8 {
    !b[..7].iter().fold(0u8, |a, x| a.wrapping_add(*x))
}

/// Short request. v1 `AS`: `let r=new Uint8Array(8);r[0]=e&255;for(..)r[1+e]=n[e];e<240&&(r[7]=kS(r));
/// let i=new Uint8Array(64);return i.set(r),i` (v2 `sw` is the same with a 9-byte header). Our bodies are 0-1 byte.
pub fn short(cmd: u8, body: &[u8]) -> Frame {
    let mut f = [0u8; LEN];
    f[0] = cmd;
    f[1..1 + body.len()].copy_from_slice(body);
    if cmd < 0xF0 {
        f[7] = ck(&f);
    }
    f
}

/// Block write. v1 `MS`: `return n[0]=e&255,n[7]=kS(n),n` (v2 `lw` the same with `ow`).
fn block(cmd: u8, data: &Frame) -> Frame {
    let mut f = *data;
    f[0] = cmd;
    f[7] = ck(&f);
    f
}

fn u16_at(b: &[u8], a: usize) -> u16 {
    b[a] as u16 | (b[a + 1] as u16) << 8
}

fn put_u16(b: &mut [u8], a: usize, v: u16) {
    b[a] = v as u8;
    b[a + 1] = (v >> 8) as u8;
}

fn rate_hz(code: u8) -> Option<u16> {
    RATES.iter().find(|r| r.1 == code).map(|r| r.0)
}

fn rate_code(hz: u16) -> Option<u8> {
    RATES.iter().find(|r| r.0 == hz).map(|r| r.1)
}

/// Profile byte as the Hub sanitises it (`FS`/`gw`: 0..7, else 0).
fn profile(b: u8) -> u8 {
    if b < 8 {
        b
    } else {
        0
    }
}

/// Stage count of a DPI block: 6 minus trailing zero X stages, at least 1 (Hub `gC`/`wT`).
fn dpi_count(d: &Frame) -> u8 {
    let mut n = 6;
    while n > 1 && u16_at(d, D_X + 2 * (n - 1)) == 0 {
        n -= 1;
    }
    n as u8
}

/// Live DPI-stage report from the notification collection (with its report ID first):
/// `if(i.reportId!==5||..i.data.getUint8(0)!==12||i.data.getUint8(2)!==0)return;let a=i.data.getUint8(1);if(a>=t)return;`
/// Returns the 1-based stage.
pub fn parse_stage(r: &[u8]) -> Option<u8> {
    (r.len() >= 4 && r[0] == 5 && r[1] == 0x0C && r[3] == 0 && r[2] < 6).then(|| r[2] + 1)
}

/// Dongle battery from the POLL reply (Hub `JS`, v2 `Vw`):
/// `if(!e||e.length<9||e[6]!==2&&e[6]!==3||e[4]!==0)return null;let t=e[2];return t<=100?t:null`.
pub fn parse_battery(r: &Frame) -> Option<u8> {
    ((r[6] == 2 || r[6] == 3) && r[4] == 0 && r[2] <= 100).then_some(r[2])
}

/// What one settings change sends, and the blocks the mouse should hold afterwards (for the read-back check).
#[derive(Debug)]
pub struct Plan {
    /// v1: whole SET_OPT0 frame (None = OPT0 unchanged).
    pub opt0: Option<Frame>,
    /// v2: one short SET_* frame per changed field.
    pub singles: Vec<Frame>,
    /// v1 SET_OPT1 / v2 SET_DPI frame (None = DPI table unchanged).
    pub dpi: Option<Frame>,
    pub want_params: Frame,
    pub want_dpi: Frame,
}

impl Model {
    fn name(&self) -> &'static str {
        self.caps.name
    }

    /// The fixed request frames of this model (reads and the dongle helpers); `dongle` = sent through the receiver.
    fn request_ok(&self, f: &Frame, dongle: bool) -> bool {
        let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
        let plain = |body: usize| zero(1 + body..7) && f[7] == ck(f) && zero(8..LEN);
        match (self.v2, f[0]) {
            // no checksum, no body; the receiver helpers only through the receiver
            (_, FETCH) | (_, POLL) => dongle && zero(1..LEN),
            (true, V2_SELECT_24G) => dongle && f[1] == 5 && zero(2..LEN),
            (false, V1_HELLO) => zero(1..LEN),
            (false, V1_GET_INFOR) | (false, V1_GET_REV) | (false, V1_GET_OPT0) => plain(0),
            (false, V1_GET_OPT1) => f[1] < 8 && plain(1),
            (true, V2_GET_INFOR) | (true, V2_GET_ALL_PARAMS0) => plain(0),
            (true, V2_GET_DPI) => f[1] < 8 && plain(1),
            // v2 single settings writes (`writeSingle`): one value byte
            (true, V2_SET_REPORT_RATE) => rate_hz(f[1]).is_some_and(|hz| dongle || hz <= 1000) && plain(1),
            (true, V2_SET_SILENT_HEIGHT) => f[1] <= 2 && plain(1),
            (true, V2_SET_LINE_REPAIR) | (true, V2_SET_WAVE_REPAIR) | (true, V2_SET_MOTION_SYNC) | (true, V2_SET_FPS20000) => {
                f[1] <= 1 && plain(1)
            }
            _ => false,
        }
    }

    /// A DPI block write: identical to the block the mouse returned (`base`) except profile byte, active stage and
    /// the X/Y DPI of stages that exist (X != 0 in `base`), each 50..30000.
    fn dpi_block_ok(&self, f: &Frame, base: &Frame) -> bool {
        let count = dpi_count(base) as usize;
        for i in 1..LEN {
            if i == 7 || f[i] == base[i] {
                continue;
            }
            let ok = match i {
                D_PROFILE => f[i] < 8,
                D_STAGE => (f[i] as usize) < count,
                a if (D_X..D_X + 12).contains(&a) || (D_Y..D_Y + 12).contains(&a) => {
                    let stage = (a - if a >= D_Y { D_Y } else { D_X }) / 2;
                    let at = a & !1; // the u16 this byte belongs to (both areas start at even offsets)
                    stage < count && (DPI_MIN..=DPI_MAX).contains(&u16_at(f, at))
                }
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// A v1 OPT0 write: identical to the block the mouse returned except rate, the ripple bit, LOD and the two
    /// toggles. The rate is either a code we offer or the stored byte as read, and never 8000 Hz (not even as read).
    fn opt0_block_ok(&self, f: &Frame, base: &Frame) -> bool {
        if f[O_RATE] == RATE_8K || (f[O_RATE] != base[O_RATE] && rate_hz(f[O_RATE]).is_none()) {
            return false;
        }
        for i in 1..LEN {
            if i == 7 || i == O_RATE || f[i] == base[i] {
                continue;
            }
            let ok = match i {
                O_RIPPLE => (f[i] ^ base[i]) & !RIPPLE_BIT == 0,
                52 => f[i] <= 2,
                53 | 54 => f[i] <= 1,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        true
    }

    /// The only frames this driver sends to this model. Block writes need the block the mouse returned (`base`).
    pub fn allowed(&self, f: &Frame, base: Option<&Frame>, dongle: bool) -> bool {
        match (self.v2, f[0], base) {
            (false, V1_SET_OPT0, Some(b)) => f[7] == ck(f) && self.opt0_block_ok(f, b),
            (false, V1_SET_OPT1, Some(b)) | (true, V2_SET_DPI, Some(b)) => f[7] == ck(f) && self.dpi_block_ok(f, b),
            (_, _, None) => self.request_ok(f, dongle),
            _ => false,
        }
    }

    /// DPI shown for a stored value: as is when valid (50..30000 by 50), else `KEEP` (0): nothing shown, and the
    /// stored value is only replaced when the user types a DPI for that stage.
    fn show_dpi(v: u16) -> u16 {
        if (DPI_MIN..=DPI_MAX).contains(&v) && v % DPI_STEP == 0 {
            v
        } else {
            KEEP as u16
        }
    }

    fn extra_valid(&self, key: &str, v: u8) -> bool {
        self.caps.extras.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
    }

    /// Settings from the mouse's blocks: `params` = v1 OPT0 / v2 ALL_PARAMS0, `dpi` = v1 OPT1 / v2 DPI.
    /// Stages past the count show the Hub defaults; extras with a stored value we do not know are left out
    /// (nothing selected, nothing written).
    /// A stored rate we do not offer (8000 Hz, unknown code) is `KEEP` (0): nothing selected, the byte stays.
    pub fn parse(&self, params: &Frame, dpi: &Frame) -> Settings {
        let count = dpi_count(dpi);
        let mut d = DEFAULT_DPI;
        for (n, v) in d.iter_mut().enumerate().take(count as usize) {
            *v = Self::show_dpi(u16_at(dpi, D_X + 2 * n));
        }
        let rate = params[if self.v2 { P_RATE } else { O_RATE }];
        let mut extras = std::collections::BTreeMap::new();
        if self.v2 {
            for &(k, a, _) in V2_EXTRAS {
                if self.extra_valid(k, params[a]) {
                    extras.insert(k.to_string(), params[a] as u16);
                }
            }
        } else {
            for &(k, a) in V1_EXTRAS {
                if self.extra_valid(k, params[a]) {
                    extras.insert(k.to_string(), params[a] as u16);
                }
            }
            extras.insert("ripple".to_string(), (params[O_RIPPLE] & RIPPLE_BIT != 0) as u16);
        }
        let idx = |hz: u16| RATES_HZ.iter().position(|&r| r == hz).map(|i| i as u8 + 1);
        Settings {
            // 8000 Hz or an unknown code: KEEP (no rate shown); `patch` keeps the stored byte unless the user picks
            // a rate (and never writes 8000 Hz)
            rate_idx: rate_hz(rate).and_then(idx).unwrap_or(KEEP),
            dpi_count: count,
            // a stored stage outside the count is KEEP: nothing selected, kept unless the user picks one
            active_stage: if dpi[D_STAGE] < count { dpi[D_STAGE] + 1 } else { KEEP },
            dpi: d,
            scroll_reversed: false,
            debounce_ms: 0,
            extras,
        }
    }

    /// Patched DPI block: only the active stage and the stages whose DPI changed (X and Y = the new value). `KEEP`
    /// (0) as stage or DPI keeps the stored byte(s); a stage pick is compared with the STORED stage.
    fn patch_dpi(&self, dpi: &Frame, cur: &Settings, new: &Settings) -> Frame {
        let mut out = *dpi;
        if new.active_stage != KEEP && dpi[D_STAGE] != new.active_stage - 1 {
            out[D_STAGE] = new.active_stage - 1;
        }
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] != KEEP as u16 && new.dpi[n] != cur.dpi[n] {
                put_u16(&mut out, D_X + 2 * n, new.dpi[n]);
                put_u16(&mut out, D_Y + 2 * n, new.dpi[n]);
            }
        }
        out
    }

    /// What to send to go from the mouse's blocks to `new`. Only fields that differ from what the blocks show are
    /// touched; every other byte goes back as read. The rate counts as changed only when `new.rate_idx` is a rate
    /// (not `KEEP`) that differs from the one shown; `KEEP` keeps the stored byte (a stored 8000 Hz / unknown code).
    /// `dongle` = connected through the receiver.
    pub fn patch(&self, params: &Frame, dpi: &Frame, new: &Settings, dongle: bool) -> Result<Plan, String> {
        let cur = self.parse(params, dpi);
        if new.active_stage != KEEP && !(1..=cur.dpi_count).contains(&new.active_stage) {
            return Err(format!("stage aktif harus 1..{}", cur.dpi_count));
        }
        let rate = if new.rate_idx == KEEP || new.rate_idx == cur.rate_idx {
            None
        } else {
            let hz = *RATES_HZ.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            Some((hz, rate_code(hz).ok_or("polling rate tidak valid")?))
        };
        let mut plan = Plan { opt0: None, singles: Vec::new(), dpi: None, want_params: *params, want_dpi: *dpi };

        if self.v2 {
            // v2: one SET_* command per changed field (Hub `writeAllParams`)
            if let Some((hz, code)) = rate {
                if hz > 1000 && !dongle {
                    return Err("Lewat kabel polling mouse ini maksimal 1000 Hz. 2000/4000 Hz hanya lewat dongle 2.4 GHz.".into());
                }
                plan.singles.push(short(V2_SET_REPORT_RATE, &[code]));
                plan.want_params[P_RATE] = code;
            }
            for &(k, a, cmd) in V2_EXTRAS {
                if let Some(&v) = new.extras.get(k) {
                    if cur.extras.get(k) != Some(&v) {
                        plan.singles.push(short(cmd, &[v as u8]));
                        plan.want_params[a] = v as u8;
                    }
                }
            }
        } else {
            // v1: the whole OPT0 block, patched like the Hub's `VS`
            let o = &mut plan.want_params;
            if let Some((_, code)) = rate {
                o[O_RATE] = code;
            }
            for &(k, a) in V1_EXTRAS {
                if let Some(&v) = new.extras.get(k) {
                    if cur.extras.get(k) != Some(&v) {
                        o[a] = v as u8;
                    }
                }
            }
            if let Some(&v) = new.extras.get("ripple") {
                if cur.extras.get("ripple") != Some(&v) {
                    o[O_RIPPLE] = (o[O_RIPPLE] & !RIPPLE_BIT) | if v == 1 { RIPPLE_BIT } else { 0 };
                }
            }
            if o[1..] != params[1..] {
                // OPT0 carries the rate: the stored byte goes back as read unless the user picked a rate above.
                // A stored 8000 Hz can neither go back out nor be swapped for another rate the user did not pick
                // (that would drop the mouse from 8000 Hz without asking), so nothing is written.
                if o[O_RATE] == RATE_8K {
                    return Err("Polling mouse ini sekarang 8000 Hz (diatur di luar Wispmouse) dan Wispmouse tidak \
                                menulis 8000 Hz. Setting ini tidak disimpan supaya polling tidak turun diam-diam. Pilih \
                                polling rate lain dulu kalau mau mengubahnya."
                        .into());
                }
                plan.opt0 = Some(block(V1_SET_OPT0, o));
            }
        }

        let d = self.patch_dpi(dpi, &cur, new);
        plan.want_dpi = d;
        if d != *dpi {
            // Hub `GS`/`xw`: byte 1 = the profile the table was read for
            let mut f = d;
            f[D_PROFILE] = profile(params[if self.v2 { P_PROFILE } else { O_PROFILE }]);
            plan.dpi = Some(block(if self.v2 { V2_SET_DPI } else { V1_SET_OPT1 }, &f));
        }
        Ok(plan)
    }
}

/// What the open link takes when narrower than caps: the Smokey Black over the cable stops at 1000 Hz
/// (the Hub offers 2000/4000 Hz there only through the dongle; `patch` refuses them over the cable).
fn limits(m: &Model, dongle: bool) -> Option<Limits> {
    (m.v2 && !dongle).then(|| Limits {
        rates_hz: Some(RATES_HZ.iter().copied().filter(|&hz| hz <= 1000).collect()),
        ..Default::default()
    })
}

/// `new` for `check_settings`, which wants a rate, a stage and DPIs: `KEEP` (0) keeps the stored value, so a valid
/// one stands in for it, only for the check (`patch` handles KEEP itself).
fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut() {
        if *d == KEEP as u16 {
            *d = DPI_MIN;
        }
    }
    s
}

/// Cable battery: the Hub has no battery read over the cable, so the last known percent stays (None before any
/// dongle reading) and the cable means it charges.
fn cable_battery(last: Option<&Battery>) -> Battery {
    Battery { percent: last.and_then(|b| b.percent), charging: true }
}

fn ms(n: u64) {
    sleep(Duration::from_millis(n));
}

// ---------- driver ----------

pub struct SpiritPro8k {
    model: &'static Model,
    dev: Option<hid::Device>,
    /// DPI-button collection (usage 1), when it could be opened.
    notif: Option<hid::Device>,
    dongle: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// A write or read-back was not answered: State may be older than the mouse; read it again from then on.
    resync: Option<Instant>,
}

impl SpiritPro8k {
    pub fn new(model: &'static Model) -> Self {
        SpiritPro8k { model, dev: None, notif: None, dongle: false, present: (false, false), resync: None }
    }

    /// A pending re-read (after an unanswered write / read-back) when due; again after RESYNC_EVERY if not answered.
    fn resync_due(&mut self, cx: &Ctx) {
        if !self.resync.is_some_and(|t| Instant::now() >= t) {
            return;
        }
        match self.read_blocks() {
            Ok((p, d)) => {
                let set = self.model.parse(&p, &d);
                cx.update(|s| {
                    s.settings = Some(set);
                    s.responding = true;
                });
                self.resync = None;
            }
            Err(_) => self.resync = Some(Instant::now() + RESYNC_EVERY),
        }
    }

    /// Every write of a plan, in the Hub's order. One that fails may leave the ones before it written while State
    /// still shows the old values: a re-read is made pending (as `fantech::write_fields`).
    fn write_plan(&mut self, plan: &Plan, params: &Frame, dpi: &Frame) -> Result<(), String> {
        let r = (|| -> Result<(), String> {
            if let Some(f) = &plan.opt0 {
                self.write_block(f, params)?;
            }
            for f in &plan.singles {
                // Hub `writeSingle` = request(cmd, body, {verify:false}), then 60 ms
                self.request(f[0], &f[1..2], false)?;
                ms(60);
            }
            if let Some(f) = &plan.dpi {
                self.write_block(f, dpi)?;
            }
            Ok(())
        })();
        r.map_err(|e| {
            self.resync = Some(Instant::now());
            format!("tulis setting gagal: {e}")
        })
    }

    fn scan(&self) -> (bool, bool) {
        (hid::present(VID, self.model.pid_dongle), hid::present(VID, self.model.pid_wired))
    }

    /// One feature report out, checked against the whitelist right before it is sent.
    fn send(&mut self, f: &Frame, base: Option<&Frame>) -> Result<(), String> {
        if !self.model.allowed(f, base, self.dongle) {
            return Err(format!("frame {:02X?} tidak ada di whitelist {}", &f[..8], self.model.name()));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.set_feature(0, f)
    }

    /// Feature report 0 in (Hub `getReply`: the 64 data bytes, report ID dropped).
    fn reply(&mut self) -> Result<Frame, String> {
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let r = dev.get_feature(0)?;
        if r.len() < 1 + LEN {
            return Err("jawaban mouse terlalu pendek".into());
        }
        let mut out = [0u8; LEN];
        out.copy_from_slice(&r[1..1 + LEN]);
        Ok(out)
    }

    /// v2 dongle only, before each request (Hub `dongleSelect`): `sendFeatureReport(0,uw()),await N(100),
    /// this._lastPoll=..getReply(),sendFeatureReport(0,dw()),await N(50)` with `uw`=POLL, `dw`=SELECT_24G [5].
    fn dongle_select(&mut self) -> Result<(), String> {
        self.send(&short(POLL, &[]), None)?;
        ms(100);
        self.reply()?;
        self.send(&short(V2_SELECT_24G, &[5]), None)?;
        ms(50);
        Ok(())
    }

    /// One request and its reply (Hub `request`): `sendFeatureReport(0,AS(e,t)),r?(await N(250),
    /// sendFeatureReport(0,AS(U.FETCH)),await N(120)):await N(50);let i=await this.getReply();` then the reply
    /// must echo the command (unless `verify` is false, v2 settings writes only), then 80 / 40 ms.
    fn request(&mut self, cmd: u8, body: &[u8], verify: bool) -> Result<Frame, String> {
        let f = short(cmd, body);
        if !self.model.allowed(&f, None, self.dongle) {
            return Err(format!("frame {:02X?} tidak ada di whitelist {}", &f[..8], self.model.name()));
        }
        if self.model.v2 && self.dongle {
            self.dongle_select()?;
        }
        self.send(&f, None)?;
        if self.dongle {
            ms(250);
            self.send(&short(FETCH, &[]), None)?;
            ms(120);
        } else {
            ms(50);
        }
        let r = self.reply()?;
        if verify && r[0] != cmd {
            return Err("mouse tidak menjawab".into());
        }
        ms(if self.dongle { 80 } else { 40 });
        Ok(r)
    }

    /// A read with the Hub's retries (`P(()=>this.request(..),3,150)`).
    fn read(&mut self, cmd: u8, body: &[u8]) -> Result<Frame, String> {
        let mut last = String::new();
        for attempt in 0..3 {
            if attempt > 0 {
                ms(150);
            }
            match self.request(cmd, body, true) {
                Ok(r) => return Ok(r),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Block write (Hub `writeReport`): v1 `sendFeatureReport(0,MS(e,t)),await N(100),this.getReply()`;
    /// v2 the same after `dongleSelect` on the dongle and with 250 ms there. Then 60 ms like `writeOpt1`/`writeDpi`.
    fn write_block(&mut self, f: &Frame, base: &Frame) -> Result<(), String> {
        if !self.model.allowed(f, Some(base), self.dongle) {
            return Err(format!("frame {:02X?} tidak ada di whitelist {}", &f[..8], self.model.name()));
        }
        let v2_dongle = self.model.v2 && self.dongle;
        if v2_dongle {
            self.dongle_select()?;
        }
        self.send(f, Some(base))?;
        ms(if v2_dongle { 250 } else { 100 });
        self.reply()?;
        ms(60);
        Ok(())
    }

    /// The two settings blocks: (v1 OPT0 / v2 ALL_PARAMS0, v1 OPT1 / v2 DPI table of the active profile).
    fn read_blocks(&mut self) -> Result<(Frame, Frame), String> {
        let (get_params, get_dpi, p_profile) =
            if self.model.v2 { (V2_GET_ALL_PARAMS0, V2_GET_DPI, P_PROFILE) } else { (V1_GET_OPT0, V1_GET_OPT1, O_PROFILE) };
        let params = self.read(get_params, &[])?;
        let dpi = self.read(get_dpi, &[profile(params[p_profile])])?;
        Ok((params, dpi))
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }
}

impl Driver for SpiritPro8k {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = self.scan();
        if !dongle && !cable {
            return Connect::Absent;
        }
        // cable first: it reaches the mouse directly even while the dongle is plugged in
        let mut last_err = None;
        for (pid, is_dongle) in [(self.model.pid_wired, false), (self.model.pid_dongle, true)] {
            let Some(path) = hid::find_collection(VID, pid, None, USAGE_PAGE, Some(USAGE_CONFIG)) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    // live DPI button: optional, the settings work without it
                    self.notif = hid::find_collection(VID, pid, None, USAGE_PAGE, Some(USAGE_NOTIFY))
                        .and_then(|p| hid::Device::open(&p).ok());
                    self.dongle = is_dongle;
                    self.present = (dongle, cable);
                    self.resync = None;
                    let lim = limits(self.model, is_dongle);
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = cable;
                        s.mode = Some(if is_dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                        s.error = None;
                        if s.limits != lim {
                            s.limits = lim;
                        }
                    });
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
            None => {
                // the id is plugged in (no other driver has VID 3151) but its config collection is not there
                cx.update(|s| s.error = Some(NO_CONFIG.into()));
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.notif = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    /// Hub `readAll` without the button map: v1 HELLO, GET_INFOR, GET_REV, GET_OPT0, GET_OPT1 [profile];
    /// v2 GET_INFOR, GET_ALL_PARAMS0, GET_DPI [profile]; then the dongle battery.
    fn read_all(&mut self, cx: &Ctx) {
        let res = (|| -> Result<(u16, Frame, Frame), String> {
            let version = if self.model.v2 {
                // `Uw`: fwWord = r[5] | r[6]<<8
                let info = self.read(V2_GET_INFOR, &[])?;
                u16_at(&info, 5)
            } else {
                // `try{await this.request(U.HELLO)}catch{await N(150)}`
                if self.request(V1_HELLO, &[], true).is_err() {
                    ms(150);
                }
                self.read(V1_GET_INFOR, &[])?;
                // `KS`: fwWord = r[1] | r[2]<<8
                u16_at(&self.read(V1_GET_REV, &[])?, 1)
            };
            let (params, dpi) = self.read_blocks()?;
            Ok((version, params, dpi))
        })();
        let (version, params, dpi) = match res {
            Ok(r) => r,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        let set = self.model.parse(&params, &dpi);
        // the settings just answered: over the cable the battery is the cable one (last %, charging)
        let bat = if self.dongle { self.read_battery(cx) } else { Some(cable_battery(cx.state().battery.as_ref())) };
        let caps = self.model.caps;
        cx.update(|s| {
            s.firmware = Some(Firmware {
                name: format!("{} v{:X}.{:02X}", caps.name, version >> 8, version & 0xFF),
                receiver: String::new(),
                mouse: format!("{version:04X}"),
                model: caps.models[0].into(),
                max_dpi: caps.dpi_max,
            });
            if bat.is_some() {
                s.battery = bat;
            }
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        self.resync = None;
    }

    /// Dongle only (Hub `readDongleBattery`, no dongleSelect): `sendFeatureReport(0,AS(U.POLL)),await N(120);
    /// let e=JS(await this.getReply())`. Over the cable the Hub has no battery read: the last known percent stays and
    /// the cable means charging (`cable_battery`), so the charging state, "full" and "unplug" still follow the cable.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.dongle {
            // no I/O here: a cable mouse whose settings read failed is not marked awake by the wake-up probe
            let st = cx.state();
            return st.responding.then(|| cable_battery(st.battery.as_ref()));
        }
        self.send(&short(POLL, &[]), None).ok()?;
        ms(120);
        let percent = parse_battery(&self.reply().ok()?)?;
        // the Hub always reports charging:false; a plugged cable means it charges
        Some(Battery { percent: Some(percent), charging: cx.state().cable })
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        let mut stage = None;
        loop {
            let Some(n) = self.notif.as_mut() else { break };
            match n.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(len) => {
                    if let Some(s) = parse_stage(&buf[..len]) {
                        stage = Some(s);
                    }
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        let Some(stage) = stage else { return self.resync_due(cx) };
        if cx.state().settings.is_some_and(|s| stage > s.dpi_count) {
            return;
        }
        cx.update_event(
            |st| {
                if let Some(set) = st.settings.as_mut() {
                    set.active_stage = stage;
                }
            },
            Event::DpiButton(stage),
        );
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        // always start from what the mouse holds now
        let (params, dpi) = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = m.parse(&params, &dpi);
        // `new` was built from State: after an unanswered write it may be older than the mouse, so nothing is
        // written on top of it; State is set from this read and the user applies again
        if self.resync.is_some() {
            cx.update(|s| {
                s.settings = Some(cur);
                s.responding = true;
            });
            self.resync = None;
            return Err(STALE.into());
        }
        check_settings(m.caps, m.caps.dpi_max, &for_check(&new), &cur)?;
        let plan = m.patch(&params, &dpi, &new, self.dongle)?;
        self.write_plan(&plan, &params, &dpi)?;
        let (p2, d2) = self.read_blocks().map_err(|e| {
            self.resync = Some(Instant::now());
            format!("read-back gagal: {e}")
        })?;
        let after = m.parse(&p2, &d2);
        let ok = after == m.parse(&plan.want_params, &plan.want_dpi);
        cx.update(|s| {
            s.settings = Some(after);
            s.responding = true;
            s.error = None;
        });
        self.resync = None;
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// First 8 bytes of a short frame; the other 56 must be zero.
    fn head(f: &Frame) -> String {
        assert!(f[8..].iter().all(|&b| b == 0), "{}", hex(f));
        hex(&f[..8])
    }

    fn from_hex(s: &str) -> Frame {
        let v: Vec<u8> = s.split(' ').map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
        v.try_into().unwrap()
    }

    #[test]
    fn checksums_agree() {
        // v1 kS `~n&255` and v2 ow `255-n&255` over the same 7-byte sum
        for s in 0..=255u8 {
            let v1 = !s;
            let v2 = 255u8.wrapping_sub(s);
            assert_eq!(v1, v2);
            assert_eq!(ck(&[s, 0, 0, 0, 0, 0, 0]), v1);
        }
    }

    /// Short frames byte for byte as the Hub's `AS` / `sw` build them (recomputed with a literal transcription of
    /// those functions; the first five are also the spec's worked examples).
    #[test]
    fn frames_match_official() {
        assert_eq!(head(&short(V1_GET_INFOR, &[])), "8F 00 00 00 00 00 00 70");
        assert_eq!(head(&short(V1_GET_REV, &[])), "80 00 00 00 00 00 00 7F");
        assert_eq!(head(&short(V1_GET_OPT0, &[])), "D3 00 00 00 00 00 00 2C");
        assert_eq!(head(&short(V1_GET_OPT1, &[0])), "D4 00 00 00 00 00 00 2B");
        assert_eq!(head(&short(V2_GET_ALL_PARAMS0, &[])), "9F 00 00 00 00 00 00 60");
        assert_eq!(head(&short(V1_GET_OPT1, &[3])), "D4 03 00 00 00 00 00 28");
        assert_eq!(head(&short(V1_HELLO, &[])), "FD 00 00 00 00 00 00 00");
        assert_eq!(head(&short(FETCH, &[])), "FC 00 00 00 00 00 00 00");
        assert_eq!(head(&short(POLL, &[])), "F7 00 00 00 00 00 00 00");
        assert_eq!(head(&short(V2_GET_INFOR, &[])), "8F 00 00 00 00 00 00 70");
        assert_eq!(head(&short(V2_GET_DPI, &[0])), "90 00 00 00 00 00 00 6F");
        assert_eq!(head(&short(V2_SELECT_24G, &[5])), "F6 05 00 00 00 00 00 00");
        assert_eq!(head(&short(V2_SET_REPORT_RATE, &[1])), "08 01 00 00 00 00 00 F6");
        assert_eq!(head(&short(V2_SET_REPORT_RATE, &[0x82])), "08 82 00 00 00 00 00 75");
        assert_eq!(head(&short(V2_SET_REPORT_RATE, &[8])), "08 08 00 00 00 00 00 EF");
        assert_eq!(head(&short(V2_SET_SILENT_HEIGHT, &[2])), "11 02 00 00 00 00 00 EC");
        assert_eq!(head(&short(V2_SET_LINE_REPAIR, &[1])), "12 01 00 00 00 00 00 EC");
        assert_eq!(head(&short(V2_SET_WAVE_REPAIR, &[0])), "13 00 00 00 00 00 00 EC");
        assert_eq!(head(&short(V2_SET_MOTION_SYNC, &[1])), "14 01 00 00 00 00 00 EA");
        assert_eq!(head(&short(V2_SET_FPS20000, &[1])), "15 01 00 00 00 00 00 E9");
    }

    const OPT0: &str = "D3 01 02 03 04 05 06 99 00 01 08 00 01 80 0C 01 01 00 00 00 AB 00 00 00 00 00 00 00 00 00 00 00 \
00 00 00 00 00 00 00 00 1E 00 00 00 F0 00 00 00 00 00 64 64 01 00 00 00 00 00 00 00 5A 00 00 00";
    const OPT1: &str = "D4 00 02 06 00 00 00 2B 90 01 20 03 40 06 80 0C 00 19 30 75 00 00 00 00 90 01 20 03 40 06 80 0C \
00 19 30 75 00 00 00 00 FF 3C 00 FF 00 00 00 FF 00 00 00 FF 00 FF FF FF 00 FF 00 00 00 00 77 00";

    fn v2_params() -> Frame {
        // Hub demo block `TT`: debounce 8, scrollUp 3, sleep24 240, sleepBt 30, 1000 Hz, LOD 2, line 1, motion 1,
        // rate list, fps20000 1; plus an unknown byte 40 that must survive
        let mut t = [0u8; LEN];
        t[0] = V2_GET_ALL_PARAMS0;
        t[9] = 8;
        t[10] = 3;
        t[11] = 240;
        t[13] = 30;
        t[15] = 1;
        t[16] = 2;
        t[17] = 1;
        t[19] = 1;
        t[20..28].copy_from_slice(&[8, 4, 2, 1, 132, 130, 129, 1]);
        t[28] = 1;
        t[40] = 0x33;
        t
    }

    /// v1 block writes byte for byte as the Hub's `VS`+`MS` / `YC`+`GS`+`MS` (and v2 `xw`+`lw`) build them from
    /// the same reply (recomputed with a literal transcription of those functions).
    #[test]
    fn block_writes_match_official() {
        let m = &SPIRIT_PRO_8K;
        let (o, d) = (from_hex(OPT0), from_hex(OPT1));
        let s = m.parse(&o, &d);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.dpi), (4, 6, 3, DEFAULT_DPI));
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("ripple"), Some(&0));
        // rate 4000 Hz, LOD 2 mm, ripple on
        let mut n = s.clone();
        n.rate_idx = 6;
        n.extras.insert("lod".into(), 2);
        n.extras.insert("ripple".into(), 1);
        let plan = m.patch(&o, &d, &n, true).unwrap();
        assert_eq!(
            hex(&plan.opt0.unwrap()),
            "53 01 02 03 04 05 06 97 00 82 08 00 05 80 0C 01 01 00 00 00 AB 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 \
00 00 00 00 1E 00 00 00 F0 00 00 00 00 00 64 64 02 00 00 00 00 00 00 00 5A 00 00 00"
        );
        assert!(plan.dpi.is_none() && plan.singles.is_empty());
        assert!(m.allowed(&plan.opt0.unwrap(), Some(&o), true));
        // stage 2 -> 1200 DPI, active stage 1
        let mut n = s.clone();
        n.dpi[1] = 1200;
        n.active_stage = 1;
        let plan = m.patch(&o, &d, &n, false).unwrap();
        assert!(plan.opt0.is_none());
        let f = plan.dpi.unwrap();
        assert_eq!(
            hex(&f),
            "54 00 00 06 00 00 00 A5 90 01 B0 04 40 06 80 0C 00 19 30 75 00 00 00 00 90 01 B0 04 40 06 80 0C 00 19 30 75 \
00 00 00 00 FF 3C 00 FF 00 00 00 FF 00 00 00 FF 00 FF FF FF 00 FF 00 00 00 00 77 00"
        );
        assert!(m.allowed(&f, Some(&d), false));
        // the same DPI change on the Smokey Black: SET_DPI 0x10
        let v2 = &SPIRIT_PRO_8K_V2;
        let p = v2_params();
        let mut n = v2.parse(&p, &d);
        n.dpi[1] = 1200;
        n.active_stage = 1;
        let plan = v2.patch(&p, &d, &n, false).unwrap();
        let f = plan.dpi.unwrap();
        assert_eq!(
            hex(&f),
            "10 00 00 06 00 00 00 E9 90 01 B0 04 40 06 80 0C 00 19 30 75 00 00 00 00 90 01 B0 04 40 06 80 0C 00 19 30 75 \
00 00 00 00 FF 3C 00 FF 00 00 00 FF 00 00 00 FF 00 FF FF FF 00 FF 00 00 00 00 77 00"
        );
        assert!(v2.allowed(&f, Some(&d), false) && plan.singles.is_empty());
    }

    #[test]
    fn v2_single_writes() {
        let m = &SPIRIT_PRO_8K_V2;
        let (p, d) = (v2_params(), from_hex(OPT1));
        let s = m.parse(&p, &d);
        assert_eq!(s.rate_idx, 4);
        assert_eq!(s.extras.get("lod"), Some(&2));
        assert_eq!(s.extras.get("angle_snap"), Some(&1));
        assert_eq!(s.extras.get("ripple"), Some(&0));
        assert_eq!(s.extras.get("motion_sync"), Some(&1));
        assert_eq!(s.extras.get("kill_mode"), Some(&1));
        // unchanged: nothing goes out
        let plan = m.patch(&p, &d, &s, true).unwrap();
        assert!(plan.singles.is_empty() && plan.dpi.is_none());
        // 4000 Hz + LOD 0,7 mm + motion sync off, in the Hub's order
        let mut n = s.clone();
        n.rate_idx = 6;
        n.extras.insert("lod".into(), 0);
        n.extras.insert("motion_sync".into(), 0);
        let plan = m.patch(&p, &d, &n, true).unwrap();
        let heads: Vec<String> = plan.singles.iter().map(head).collect();
        assert_eq!(heads, ["08 82 00 00 00 00 00 75", "11 00 00 00 00 00 00 EE", "14 00 00 00 00 00 00 EB"]);
        for f in &plan.singles {
            assert!(m.allowed(f, None, true));
        }
        assert_eq!(m.parse(&plan.want_params, &plan.want_dpi), n);
        // 2000/4000 Hz only through the dongle on the Smokey Black
        assert!(m.patch(&p, &d, &n, false).is_err());
        assert!(!m.allowed(&short(V2_SET_REPORT_RATE, &[0x82]), None, false));
    }

    #[test]
    fn whitelist() {
        let (v1, v2) = (&SPIRIT_PRO_8K, &SPIRIT_PRO_8K_V2);
        let d = from_hex(OPT1);
        let o = from_hex(OPT0);
        for m in [v1, v2] {
            for dongle in [false, true] {
                // never: 8000 Hz, factory reset, keys, macros, profile, unused/unknown commands
                for (cmd, body) in [
                    (0x08u8, 0x81u8),
                    (0x02, 0),
                    (0x0E, 0),
                    (0x00, 0),
                    (0x01, 0),
                    (0x03, 0),
                    (0x09, 0),
                    (0x0B, 0),
                    (0x0C, 1),
                    (0x0D, 1),
                    (0x16, 0),
                    (0x17, 0),
                    (0x18, 0),
                    (0x1F, 0),
                    (0x50, 0),
                    (0x04, 0),
                    (0x05, 0),
                    (0x06, 0),
                    (0x07, 0),
                    (0x11, 3),
                    (0x14, 2),
                    (0x81, 0),
                    (0x96, 0),
                    (0xD0, 0),
                ] {
                    assert!(!m.allowed(&short(cmd, &[body]), None, dongle), "{} {cmd:02X} {body:02X}", m.name());
                }
                // a bad checksum or extra bytes
                let mut bad = short(V1_GET_INFOR, &[]);
                bad[7] ^= 1;
                assert!(!m.allowed(&bad, None, dongle));
                let mut bad = short(V1_GET_INFOR, &[]);
                bad[30] = 1;
                assert!(!m.allowed(&bad, None, dongle));
                // block writes need the block they came from
                assert!(!m.allowed(&block(V1_SET_OPT1, &d), None, dongle));
            }
            // the receiver helpers only through the receiver
            assert!(!m.allowed(&short(FETCH, &[]), None, false) && m.allowed(&short(FETCH, &[]), None, true));
            assert!(!m.allowed(&short(POLL, &[]), None, false) && m.allowed(&short(POLL, &[]), None, true));
        }
        // the two command sets never mix
        assert!(v1.allowed(&short(V1_GET_REV, &[]), None, false) && !v2.allowed(&short(V1_GET_REV, &[]), None, false));
        assert!(!v1.allowed(&short(V2_GET_ALL_PARAMS0, &[]), None, false));
        assert!(!v1.allowed(&short(V2_SELECT_24G, &[5]), None, true) && v2.allowed(&short(V2_SELECT_24G, &[5]), None, true));
        assert!(!v1.allowed(&short(V2_SET_REPORT_RATE, &[1]), None, true));
        assert!(!v2.allowed(&short(V1_HELLO, &[]), None, false));
        assert!(!v2.allowed(&block(V1_SET_OPT1, &d), Some(&d), false) && !v1.allowed(&block(V2_SET_DPI, &d), Some(&d), false));
        // OPT0: unknown bytes, profile and 8000 Hz never change
        for (i, v) in [(10usize, 9u8), (8, 1), (40, 60), (13, 0x81), (9, 0x81), (52, 3), (54, 2)] {
            let mut x = o;
            x[i] = v;
            assert!(!v1.allowed(&block(V1_SET_OPT0, &x), Some(&o), false), "OPT0 byte {i}");
        }
        assert!(v1.allowed(&block(V1_SET_OPT0, &o), Some(&o), false));
        // a stored 8000 Hz can never go back out unchanged
        let mut eight = o;
        eight[O_RATE] = 0x81;
        assert!(!v1.allowed(&block(V1_SET_OPT0, &eight), Some(&eight), false));
        // DPI block: RGB, byte 3, 0 DPI, > 30000, active stage past the count, a stage that does not exist
        let mut five = d;
        put_u16(&mut five, D_X + 10, 0);
        put_u16(&mut five, D_Y + 10, 0);
        for (base, i, v) in [(d, 40usize, 0u8), (d, 3, 5), (d, 8, 0), (d, 2, 6), (five, 2, 5)] {
            let mut x = base;
            x[i] = v;
            if i == 8 {
                x[9] = 0;
            }
            assert!(!v1.allowed(&block(V1_SET_OPT1, &x), Some(&base), false), "DPI byte {i}");
        }
        let mut big = d;
        put_u16(&mut big, D_X, 30050);
        assert!(!v1.allowed(&block(V1_SET_OPT1, &big), Some(&d), false));
        let mut sixth = five;
        put_u16(&mut sixth, D_X + 10, 800);
        assert!(!v1.allowed(&block(V1_SET_OPT1, &sixth), Some(&five), false));
    }

    #[test]
    fn read_modify_write() {
        let m = &SPIRIT_PRO_8K;
        let (o, mut d) = (from_hex(OPT0), from_hex(OPT1));
        // 4 stages (trailing zeros), stage 6 shows the Hub default but is never written
        for n in 4..6 {
            put_u16(&mut d, D_X + 2 * n, 0);
            put_u16(&mut d, D_Y + 2 * n, 0);
        }
        let s = m.parse(&o, &d);
        assert_eq!((s.dpi_count, s.dpi[3], s.dpi[5]), (4, 3200, 30000));
        let plan = m.patch(&o, &d, &s, true).unwrap();
        assert!(plan.opt0.is_none() && plan.dpi.is_none(), "unchanged settings write nothing");
        // an odd stored DPI is KEEP (no rounded stand-in) and left alone unless a DPI is typed for it
        put_u16(&mut d, D_X, 1234);
        let s = m.parse(&o, &d);
        assert_eq!(s.dpi[0], KEEP as u16);
        assert!(check_settings(m.caps, m.caps.dpi_max, &for_check(&s), &s).is_ok());
        assert!(m.patch(&o, &d, &s, true).unwrap().dpi.is_none());
        let mut typed = s.clone();
        typed.dpi[0] = 1250;
        let f = m.patch(&o, &d, &typed, true).unwrap().dpi.unwrap();
        assert_eq!((u16_at(&f, D_X), u16_at(&f, D_Y)), (1250, 1250));
        assert!(m.allowed(&f, Some(&d), true));
        // 8000 Hz (set elsewhere) shows as KEEP (no rate); an OPT0 change is refused rather than writing 0x81 or
        // a rate the user did not pick (see `stored_rate_kept`)
        let mut eight = o;
        eight[O_RATE] = 0x81;
        let s = m.parse(&eight, &d);
        assert_eq!(s.rate_idx, KEEP);
        assert!(m.patch(&eight, &d, &s, true).unwrap().opt0.is_none());
        let mut n = s.clone();
        n.extras.insert("kill_mode".into(), 1);
        assert!(m.patch(&eight, &d, &n, true).is_err());
        // the v2 shows a stored 8000 Hz as KEEP and sends no rate command unless the user picks one
        let mut p = v2_params();
        p[P_RATE] = 0x81;
        let s = SPIRIT_PRO_8K_V2.parse(&p, &d);
        assert_eq!(s.rate_idx, KEEP);
        assert!(SPIRIT_PRO_8K_V2.patch(&p, &d, &s, true).unwrap().singles.is_empty());
        // unknown extras values are left out (nothing selected, nothing written)
        let mut odd = o;
        odd[52] = 7;
        assert!(!m.parse(&odd, &d).extras.contains_key("lod"));
        assert!(CAPS_V1.rates_hz.iter().all(|&r| r <= 4000) && !RATES.iter().any(|r| r.1 == 0x81));
    }

    /// Every plan `patch` can build, for every rate, every extras combination, a DPI change, both connections and a
    /// stored 8000 Hz, passes the whitelist and never carries the 8000 Hz code.
    #[test]
    fn every_plan_is_whitelisted() {
        let d = from_hex(OPT1);
        for m in [&SPIRIT_PRO_8K, &SPIRIT_PRO_8K_V2] {
            let mut bases = vec![if m.v2 { v2_params() } else { from_hex(OPT0) }];
            let r = if m.v2 { P_RATE } else { O_RATE };
            for stored in [0x81u8, 0x10] {
                let mut x = bases[0];
                x[r] = stored;
                bases.push(x);
            }
            for p in &bases {
                let cur = m.parse(p, &d);
                let keys: Vec<&Extra> = m.caps.extras.iter().collect();
                let combos: usize = keys.iter().map(|x| x.options.len()).product();
                for dongle in [false, true] {
                    for rate_idx in 0..=RATES_HZ.len() as u8 {
                        for c in 0..combos {
                            let mut n = cur.clone();
                            n.rate_idx = rate_idx;
                            let mut k = c;
                            for x in &keys {
                                n.extras.insert(x.key.to_string(), x.options[k % x.options.len()].0);
                                k /= x.options.len();
                            }
                            if c % 7 == 0 {
                                n.dpi[c % 6] = 12_000;
                                n.active_stage = (c % 6) as u8 + 1;
                            }
                            check_settings(m.caps, m.caps.dpi_max, &for_check(&n), &cur).unwrap();
                            let kept = rate_idx == KEEP || rate_idx == cur.rate_idx;
                            let Ok(plan) = m.patch(p, &d, &n, dongle) else {
                                // v2 2000/4000 Hz over the cable, or a v1 OPT0 change on a stored 8000 Hz while the
                                // rate is kept
                                let v1_eight = !m.v2 && p[O_RATE] == 0x81 && kept;
                                assert!(v1_eight || (m.v2 && !dongle && rate_idx > 4), "{} {rate_idx}", m.name());
                                continue;
                            };
                            if let Some(f) = &plan.opt0 {
                                assert!(m.allowed(f, Some(p), dongle) && f[O_RATE] != 0x81);
                                // the rate goes back as read unless the user picked another one
                                let want = if kept { p[O_RATE] } else { RATES[rate_idx as usize - 1].1 };
                                assert_eq!(f[O_RATE], want);
                            }
                            for f in &plan.singles {
                                assert!(m.allowed(f, None, dongle), "{}", head(f));
                                assert!(!(f[0] == V2_SET_REPORT_RATE && f[1] == 0x81));
                            }
                            if let Some(f) = &plan.dpi {
                                assert!(m.allowed(f, Some(&d), dongle), "{}", hex(f));
                            }
                        }
                    }
                }
            }
        }
    }

    /// The rate byte from the last read goes back unchanged unless the user picked another rate we offer; a stored
    /// 8000 Hz / unknown code is shown as KEEP (0) and kept; 0x81 never goes out.
    #[test]
    fn stored_rate_kept() {
        let (v1, v2) = (&SPIRIT_PRO_8K, &SPIRIT_PRO_8K_V2);
        let d = from_hex(OPT1);
        let o = from_hex(OPT0);
        for dongle in [false, true] {
            // v1, stored 8000 Hz: shown as KEEP (unknown), not as 1000 Hz
            let mut eight = o;
            eight[O_RATE] = 0x81;
            let s = v1.parse(&eight, &d);
            assert_eq!(s.rate_idx, KEEP);
            // keeping it is no change: nothing is written; check_settings takes KEEP through for_check
            let plan = v1.patch(&eight, &d, &s, dongle).unwrap();
            assert!(plan.opt0.is_none() && plan.dpi.is_none() && plan.singles.is_empty());
            assert!(check_settings(v1.caps, v1.caps.dpi_max, &s, &s).is_err());
            assert!(check_settings(v1.caps, v1.caps.dpi_max, &for_check(&s), &s).is_ok());
            // picking 1000 Hz is a real choice now: 0x01 is written
            let mut n = s.clone();
            n.rate_idx = 4;
            let f = v1.patch(&eight, &d, &n, dongle).unwrap().opt0.unwrap();
            assert_eq!(f[O_RATE], 0x01);
            assert!(v1.allowed(&f, Some(&eight), dongle));
            // an OPT0 change (LOD, toggles, ripple) with the rate kept: refused, nothing sent
            for (k, v) in [("lod", 2u16), ("angle_snap", 1), ("kill_mode", 1), ("ripple", 1)] {
                let mut n = s.clone();
                n.extras.insert(k.into(), v);
                let e = v1.patch(&eight, &d, &n, dongle).unwrap_err();
                assert!(e.contains("8000 Hz"), "{e}");
            }
            // a DPI change does not touch OPT0, so it still goes out
            let mut n = s.clone();
            n.dpi[1] = 1200;
            let plan = v1.patch(&eight, &d, &n, dongle).unwrap();
            assert!(plan.opt0.is_none() && plan.dpi.is_some());
            // the user explicitly picks a rate we offer (not the fallback): that code is written, with the change
            let mut n = s.clone();
            n.rate_idx = 3;
            n.extras.insert("kill_mode".into(), 1);
            let f = v1.patch(&eight, &d, &n, dongle).unwrap().opt0.unwrap();
            assert_eq!((f[O_RATE], f[54]), (0x02, 1));
            assert!(v1.allowed(&f, Some(&eight), dongle));
            let mut n = s.clone();
            n.rate_idx = 5;
            let f = v1.patch(&eight, &d, &n, dongle).unwrap().opt0.unwrap();
            assert_eq!(f[O_RATE], 0x84);

            // v1, stored code we do not know (not 8000 Hz): shown as KEEP, written back exactly as read
            let mut odd = o;
            odd[O_RATE] = 0x10;
            let s = v1.parse(&odd, &d);
            assert_eq!(s.rate_idx, KEEP);
            assert!(v1.patch(&odd, &d, &s, dongle).unwrap().opt0.is_none());
            let mut n = s.clone();
            n.extras.insert("lod".into(), 2);
            let plan = v1.patch(&odd, &d, &n, dongle).unwrap();
            let f = plan.opt0.unwrap();
            assert_eq!((f[O_RATE], f[52]), (0x10, 2));
            assert!(v1.allowed(&f, Some(&odd), dongle));
            assert_eq!(v1.parse(&plan.want_params, &plan.want_dpi), n);

            // v1, stored rate we offer (2000 Hz): an LOD change keeps it
            let mut two = o;
            two[O_RATE] = 0x84;
            let mut n = v1.parse(&two, &d);
            assert_eq!(n.rate_idx, 5);
            n.extras.insert("lod".into(), 0);
            assert_eq!(v1.patch(&two, &d, &n, dongle).unwrap().opt0.unwrap()[O_RATE], 0x84);

            // v2, stored 8000 Hz: KEEP sends no rate command, other fields still go out alone
            let mut p = v2_params();
            p[P_RATE] = 0x81;
            let s = v2.parse(&p, &d);
            assert_eq!(s.rate_idx, KEEP);
            let mut n = s.clone();
            n.extras.insert("lod".into(), 0);
            let plan = v2.patch(&p, &d, &n, dongle).unwrap();
            let heads: Vec<String> = plan.singles.iter().map(head).collect();
            assert_eq!(heads, ["11 00 00 00 00 00 00 EE"]);
            assert_eq!(plan.want_params[P_RATE], 0x81, "the stored rate is not touched");
            // an explicit rate we offer is sent
            let mut n = s.clone();
            n.rate_idx = 2;
            let plan = v2.patch(&p, &d, &n, dongle).unwrap();
            let heads: Vec<String> = plan.singles.iter().map(head).collect();
            assert_eq!(heads, ["08 04 00 00 00 00 00 F3"]);
        }
        // whitelist: the stored byte may go back as read, except 8000 Hz; never swapped for another unknown code
        let mut odd = o;
        odd[O_RATE] = 0x10;
        assert!(v1.allowed(&block(V1_SET_OPT0, &odd), Some(&odd), false));
        for bad in [0x11u8, 0x81, 0x00, 0xFF] {
            let mut x = odd;
            x[O_RATE] = bad;
            assert!(!v1.allowed(&block(V1_SET_OPT0, &x), Some(&odd), false), "{bad:02X}");
        }
        let mut x = odd;
        x[O_RATE] = 0x02;
        assert!(v1.allowed(&block(V1_SET_OPT0, &x), Some(&odd), false));
    }

    /// Everything in OPT0 (v1) and the DPI block that the driver does not understand goes back exactly as read,
    /// for every change it can make; the v2 never writes ALL_PARAMS0 as a block (single commands only).
    #[test]
    fn unknown_bytes_survive() {
        let mut o = [0u8; LEN];
        let mut d = [0u8; LEN];
        for i in 0..LEN {
            o[i] = (i as u8).wrapping_mul(37).wrapping_add(11);
            d[i] = (i as u8).wrapping_mul(53).wrapping_add(7);
        }
        o[0] = V1_GET_OPT0;
        o[O_RATE] = 0x84;
        o[O_PROFILE] = 2;
        (o[52], o[53], o[54]) = (1, 0, 0);
        d[0] = V1_GET_OPT1;
        d[D_STAGE] = 1;
        for n in 0..6 {
            put_u16(&mut d, D_X + 2 * n, 400 * (n as u16 + 1));
            put_u16(&mut d, D_Y + 2 * n, 400 * (n as u16 + 1));
        }
        let m = &SPIRIT_PRO_8K;
        let s = m.parse(&o, &d);
        for rate_idx in [s.rate_idx, 1] {
            let mut n = s.clone();
            n.rate_idx = rate_idx;
            n.extras.insert("lod".into(), 2);
            n.extras.insert("angle_snap".into(), 1);
            n.extras.insert("kill_mode".into(), 1);
            n.extras.insert("ripple".into(), 1 - s.extras["ripple"]);
            n.dpi[2] = 1250;
            n.active_stage = 4;
            let plan = m.patch(&o, &d, &n, true).unwrap();
            let f = plan.opt0.unwrap();
            for i in 1..LEN {
                match i {
                    7 => {}
                    O_RATE => assert_eq!(f[i], if rate_idx == s.rate_idx { 0x84 } else { 0x08 }),
                    O_RIPPLE => assert_eq!(f[i] ^ o[i], RIPPLE_BIT),
                    52 => assert_eq!(f[i], 2),
                    53 | 54 => assert_eq!(f[i], 1),
                    _ => assert_eq!(f[i], o[i], "OPT0 byte {i}"),
                }
            }
            assert!(m.allowed(&f, Some(&o), true));
            let f = plan.dpi.unwrap();
            for i in 1..LEN {
                match i {
                    7 => {}
                    D_PROFILE => assert_eq!(f[i], 2, "profile the table was read for"),
                    D_STAGE => assert_eq!(f[i], 3),
                    a if a == D_X + 4 || a == D_Y + 4 => assert_eq!(u16_at(&f, a), 1250),
                    a if a == D_X + 5 || a == D_Y + 5 => {}
                    _ => assert_eq!(f[i], d[i], "DPI byte {i}"),
                }
            }
            assert!(m.allowed(&f, Some(&d), true));
        }
        // v2: each change is one SET_* command; the expected block differs from the read one only there
        let v2 = &SPIRIT_PRO_8K_V2;
        let mut p = o;
        p[0] = V2_GET_ALL_PARAMS0;
        (p[P_RATE], p[16], p[17], p[18], p[19], p[28]) = (0x01, 1, 0, 0, 0, 0);
        let s = v2.parse(&p, &d);
        let mut n = s.clone();
        for &(k, _, _) in V2_EXTRAS {
            n.extras.insert(k.into(), if k == "lod" { 2 } else { 1 });
        }
        let plan = v2.patch(&p, &d, &n, false).unwrap();
        assert!(plan.opt0.is_none() && plan.singles.len() == V2_EXTRAS.len());
        for i in 0..LEN {
            if !V2_EXTRAS.iter().any(|x| x.1 == i) {
                assert_eq!(plan.want_params[i], p[i], "ALL_PARAMS0 byte {i}");
            }
        }
    }

    /// Caps DPI values pass the DPI-block whitelist, the edges do not; the v2 cable limit is exactly what patch() takes.
    #[test]
    fn caps_and_limits() {
        let d = from_hex(OPT1);
        for m in [&SPIRIT_PRO_8K, &SPIRIT_PRO_8K_V2] {
            let c = m.caps;
            assert_eq!(c.max_stages, 6);
            assert!(c.dpi_ranges.is_empty() && c.debounce_opts.is_empty() && c.debounce_max == 0);
            let cmd = if m.v2 { V2_SET_DPI } else { V1_SET_OPT1 };
            for v in (c.dpi_min..=c.dpi_max).step_by(c.dpi_step as usize) {
                let mut x = d;
                put_u16(&mut x, D_X, v);
                assert!(super::super::dpi_valid(c, c.dpi_ranges, c.dpi_max, v) && m.allowed(&block(cmd, &x), Some(&d), false), "{v}");
            }
            for v in [0u16, 49, 30050, 30100] {
                assert!(!super::super::dpi_valid(c, c.dpi_ranges, c.dpi_max, v), "{v}");
            }
            let mut x = d;
            put_u16(&mut x, D_X, 30050);
            assert!(!m.allowed(&block(cmd, &x), Some(&d), false));
            // limits: only the Smokey Black over the cable
            assert_eq!(limits(m, true), None);
            let lim = limits(m, false);
            if !m.v2 {
                assert_eq!(lim, None);
                continue;
            }
            let rates = lim.unwrap().rates_hz.unwrap();
            assert_eq!(rates, vec![125, 250, 500, 1000]);
            let p = v2_params();
            let cur = m.parse(&p, &d);
            for (i, hz) in RATES_HZ.iter().enumerate() {
                let mut n = cur.clone();
                n.rate_idx = i as u8 + 1;
                assert_eq!(m.patch(&p, &d, &n, false).is_ok(), rates.contains(hz), "{hz} Hz over the cable");
                assert!(m.patch(&p, &d, &n, true).is_ok());
            }
        }
    }

    #[test]
    fn battery_and_dpi_button() {
        let mut r = [0u8; LEN];
        r[0] = POLL;
        r[2] = 87;
        r[6] = 2;
        assert_eq!(parse_battery(&r), Some(87));
        r[6] = 3;
        assert_eq!(parse_battery(&r), Some(87));
        r[4] = 1;
        assert_eq!(parse_battery(&r), None);
        r[4] = 0;
        r[2] = 101;
        assert_eq!(parse_battery(&r), None);
        r[2] = 50;
        r[6] = 1;
        assert_eq!(parse_battery(&r), None);
        // [report ID 5, 0x0C, stage, 0x00]
        assert_eq!(parse_stage(&[5, 0x0C, 2, 0]), Some(3));
        assert_eq!(parse_stage(&[5, 0x0C, 6, 0]), None);
        assert_eq!(parse_stage(&[5, 0x0C, 1, 1]), None);
        assert_eq!(parse_stage(&[4, 0x0C, 1, 0]), None);
    }

    /// A stored stage outside the count is KEEP (not clamped to a visible stage), kept unless picked.
    #[test]
    fn stage_outside_count_is_keep() {
        let m = &SPIRIT_PRO_8K;
        let (o, mut d) = (from_hex(OPT0), from_hex(OPT1));
        d[D_STAGE] = 6; // 6 stages: 0..5 valid
        let s = m.parse(&o, &d);
        assert_eq!(s.active_stage, KEEP);
        assert!(check_settings(m.caps, m.caps.dpi_max, &for_check(&s), &s).is_ok());
        assert!(m.patch(&o, &d, &s, true).unwrap().dpi.is_none(), "KEEP writes nothing");
        let mut n = s.clone();
        n.active_stage = 2;
        let f = m.patch(&o, &d, &n, true).unwrap().dpi.unwrap();
        assert_eq!(f[D_STAGE], 1);
        assert!(m.allowed(&f, Some(&d), true));
        n.active_stage = 7;
        assert!(m.patch(&o, &d, &n, true).is_err());
    }

    /// Over the cable (no battery read in the Hub): the last known percent stays and the cable charges.
    #[test]
    fn cable_battery_keeps_percent() {
        assert_eq!(cable_battery(Some(&Battery { percent: Some(57), charging: false })), Battery { percent: Some(57), charging: true });
        assert_eq!(cable_battery(None), Battery { percent: None, charging: true });
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut drv = SpiritPro8k::new(&SPIRIT_PRO_8K); // not on the dongle: no I/O at all
        assert_eq!(drv.read_battery(&cx), None, "a cable mouse that did not answer its settings read is not woken");
        cx.update(|s| {
            s.responding = true;
            s.cable = true;
            s.battery = Some(Battery { percent: Some(81), charging: false });
        });
        assert_eq!(drv.read_battery(&cx), Some(Battery { percent: Some(81), charging: true }));
    }

    /// An unanswered write marks State stale; the re-read backs off when it is not answered.
    #[test]
    fn failed_write_marks_state_stale() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let m = &SPIRIT_PRO_8K;
        let (o, d) = (from_hex(OPT0), from_hex(OPT1));
        let mut n = m.parse(&o, &d);
        n.dpi[0] = 1600;
        let plan = m.patch(&o, &d, &n, true).unwrap();
        let mut drv = SpiritPro8k::new(m); // no device: the first write fails
        assert!(drv.write_plan(&plan, &o, &d).is_err_and(|e| e.starts_with("tulis setting gagal")));
        assert!(drv.resync.is_some());
        drv.resync_due(&cx);
        assert!(drv.resync.is_some_and(|t| t > Instant::now() + RESYNC_EVERY - Duration::from_secs(1)));
        assert!(cx.state().settings.is_none());
    }
}
