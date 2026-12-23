//! Press Play ICARUS V2 NearLink (7768:6D34 cable, 7768:6434 NearLink dongle).
//!
//! Protocol: proven only from the official Press Play Hub web driver `icarus-v2` (useDevices-*.js, class `Fx`,
//! module `OS`), read statically, never run. No capture from a real mouse yet, so `verified: false`.
//! - vendor collection on usage page 0xFFB2 (`Nx=65458`), output reports only (no feature reports).
//! - report 6, 64 bytes: `06 op lenLo lenHi 00 payload[len] 00..` (`$b`); report 7, 10 bytes: `07 op payload..`.
//!   No checksum. Replies are input reports echoing `rid op`, payload from byte 5 (`ex`).
//! - settings: read with READ_CFG 0x05 (fallback READ_CFG_DONGLE 0x07), written with op 0x13 sub-commands;
//!   most are sent twice (`send13`), scroll and debounce once. There is no save/commit command.
//! - the per-stage DPI values cannot be read back: the Hub keeps them in its own storage (defaults `Sx`).
//!   The window shows the values we wrote this session, else 0 (KEEP: unknown, the Hub's defaults `Sx` would only
//!   be a guess). A guess is never sent: a stage packet goes out only for a stage whose value the user set in
//!   Wispmouse (edited in this apply, or written by us earlier this session). Choosing a stage whose value is
//!   unknown is refused, and so is editing another stage while the mouse could not be put back on its own stage
//!   afterwards (a stage packet selects that stage).
//!
//! - buttons and macros: `icarus_keys.rs`. The button table is read back after every write; macros cannot be read.
//!
//! What we send is limited by `allowed()`: the config, button and firmware reads, the 0x13 setting sub-commands
//! 01/02/05/07/0A/0B with values the Hub can produce, and the two macro packets. A button table (0x12) also has to keep
//! every locked or unknown record of the table just read (`may_send`). Never HELLO (0x02), other report ids or other
//! 0x13 sub-commands, and no polling above 1000 Hz (the Hub has none for this mouse).

use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::icarus_keys::{self as keys, Store, Table};
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, NO_ONBOARD, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Settings, MACRO_MODE_COUNT};

const VID: u16 = 0x7768;
const PID_WIRED: u16 = 0x6D34;
const PID_DONGLE: u16 = 0x6434;
const USAGE_PAGE: u16 = 0xFFB2;
const MODE_DONGLE: &str = "NearLink";
const MODE_CABLE: &str = "Kabel USB";

// `Qb={READ_CFG:5,READ_CFG_DONGLE:7,...,WR_DPI:19,...,FW:3}`
pub const RID: u8 = 6;
pub const LEN: usize = 64;
pub const RID_FW: u8 = 7;
pub const LEN_FW: usize = 10;
const READ_CFG: u8 = 0x05;
const READ_CFG_DONGLE: u8 = 0x07;
const READ_BUTTONS: u8 = 0x10;
const READ_BUTTONS2: u8 = 0x11;
const WRITE_BUTTONS: u8 = 0x12;
const SET: u8 = 0x13;
const MACRO: u8 = 0x31;
const FW: u8 = 0x03;
/// byte 1 of an unsolicited report (`isNotify:e=>e[1]===250`)
const NOTIFY: u8 = 0xFA;

// 0x13 sub-commands (first payload byte)
const S_DPI: u8 = 0x01; // wx: [1, count, idx, lo, hi]
const S_RATE: u8 = 0x02; // Tx: [2, idx 0..3]
const S_SCROLL: u8 = 0x05; // Dx: [5, dir, 0, 0]
const S_FLAGS: u8 = 0x07; // Ex: [7, 4 | ripple | linear << 1]
const S_DEBOUNCE: u8 = 0x0A; // Ox: [10, ms]
const S_SLEEP: u8 = 0x0B; // jx: [11, 30, 0, lo, hi]

// config payload offsets (into the payload, frame byte = 5 + offset)
const C_BATTERY: usize = 8;
const C_COUNT: usize = 11;
const C_STAGE: usize = 12;
const C_RATE: usize = 25;
const C_SCROLL: usize = 27;
const C_FLAGS: usize = 29;
const C_DEBOUNCE: usize = 31;
const C_SLEEP: usize = 34; // u16 LE, only when the payload has 36 bytes
/// Shortest config payload we accept (up to the debounce byte). The Hub calls it "Raw config 38B".
const MIN_CFG: usize = C_DEBOUNCE + 1;

const DPI_MIN: u16 = 100;
const DPI_MAX: u16 = 26000; // `xx=26e3`
const DPI_STEP: u16 = 100;
const STAGES: usize = 7;
/// The Hub's stage values when it has none stored: `Sx=[800,1200,1600,2400,5e3,12e3,26e3]`.
const DEFAULT_DPI: [u16; STAGES] = [800, 1200, 1600, 2400, 5000, 12000, 26000];
/// Debounce shown when the stored byte is invalid (`typeof o.debounce!='number'&&(o.debounce=2)`).
const DEFAULT_DEBOUNCE: u8 = 2;
/// `active_stage` of a stage that cannot be shown (one above the count, or an unreadable one): nothing selected, the stored stage is kept unless the user picks one (as `compx_brands`).
const KEEP: u8 = 0;
/// Reply timeout. The Hub waits up to 2 s per request; a sleeping mouse would make every read that long.
const TIMEOUT_MS: u64 = 1200;
/// What this app wrote to the macro memory, in the config folder.
const STORE_FILE: &str = "icarus-v2-macro.json";
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

/// `Mx`: the sleep times the Hub offers, in seconds.
const SLEEP: &[(u16, &str)] = &[
    (180, "3 mnt"),
    (240, "4 mnt"),
    (300, "5 mnt"),
    (600, "10 mnt"),
    (900, "15 mnt"),
    (1200, "20 mnt"),
    (1800, "30 mnt"),
    (2400, "40 mnt"),
    (3000, "50 mnt"),
    (3600, "1 jam"),
    (7200, "2 jam"),
    (10800, "3 jam"),
    (14400, "4 jam"),
];

static EXTRAS: [Extra; 3] = [
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    // the Hub calls it "Linear Correction" (bit 1 of the sensor byte)
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
];

pub static CAPS: Caps = Caps {
    id: "icarus-v2",
    name: "ICARUS V2",
    models: &["ICARUS V2 NearLink"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    // `Ax`: 0..3 = 125/250/500/1000 Hz, nothing higher
    rates_hz: &[125, 250, 500, 1000],
    debounce_max: 20,
    // any 0..=20 ms (`allowed`: ms <= 20)
    debounce_opts: &[],
    // 100..26000 by 100 (dpi_step)
    dpi_ranges: &[],
    // `Sx` has 7 stages; a stored count of 8 is shown as 7 by the Hub
    max_stages: STAGES as u8,
    scroll_reverse: true,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard {
        remappable: keys::REMAPPABLE,
        button_actions: keys::ACTIONS,
        macro_slots: keys::MACRO_SLOTS as u8,
        macro_min_events: 2,
        macro_max_events: keys::MACRO_MAX_EVENTS as u8,
        macro_max_delay: keys::MACRO_MAX_DELAY,
        macro_modes: &[MACRO_MODE_COUNT],
        macro_max_count: 1,
        macro_whole_pool: true,
        macro_readable: false,
        macro_max_held: 1,
        macro_keys_only: true,
        macro_needs_button: true,
        macro_max_buttons: keys::MAX_BOUND as u8,
        // 5 bytes before the first macro and 4 between macros of the 59; a macro is 4 bytes plus 8 per press (2 events)
        macro_budget: Some((keys::POOL_MAX as u16 - 1, 8, 4)),
        no_key_combos: true,
        ..NO_ONBOARD
    },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    // `Px=[{vendorId:30568,productId:27956},{vendorId:30568,productId:25652}]`
    usb_ids: &[(VID, PID_WIRED), (VID, PID_DONGLE)],
};

// ---------- frames ----------

/// Report 6 frame, as `$b(6,op,payload)` builds it:
/// `a[0]=e&255,a[1]=t&255,e===6){a[2]=r.length&255,a[3]=r.length>>8&255,a[4]=0;for(...)a[5+e]=(r[e]??0)&255}`.
pub fn frame(op: u8, payload: &[u8]) -> [u8; LEN] {
    assert!(payload.len() <= LEN - 5, "payload too long");
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = op;
    f[2] = payload.len() as u8;
    f[3] = (payload.len() >> 8) as u8;
    f[5..5 + payload.len()].copy_from_slice(payload);
    f
}

/// `request(6,Qb.READ_CFG)` / `request(6,Qb.READ_CFG_DONGLE)`: no payload.
pub fn req_cfg(op: u8) -> [u8; LEN] {
    frame(op, &[])
}

/// `request(7,Qb.FW)`: report 7 is `$b(7,3)` = 10 bytes, `a[0]=e&255,a[1]=t&255` and no length field.
pub fn req_fw() -> [u8; LEN_FW] {
    let mut f = [0u8; LEN_FW];
    f[0] = RID_FW;
    f[1] = FW;
    f
}

/// `wx(e,t,n)`: `return[1,Math.max(1,Math.min(7,Math.round(n))),e&255,r&255,r>>8&255]` (stage idx is 0-based).
pub fn set_dpi(count: u8, idx: u8, dpi: u16) -> [u8; LEN] {
    frame(SET, &[S_DPI, count, idx, dpi as u8, (dpi >> 8) as u8])
}
/// `Tx(e)`: `return[2,Math.max(0,Math.min(3,Math.round(e)))]`.
pub fn set_rate(idx0: u8) -> [u8; LEN] {
    frame(SET, &[S_RATE, idx0])
}
/// `jx(e)`: `return[11,30,0,t&255,t>>8&255]` (seconds).
pub fn set_sleep(secs: u16) -> [u8; LEN] {
    frame(SET, &[S_SLEEP, 0x1E, 0x00, secs as u8, (secs >> 8) as u8])
}
/// `Ex(e,t)`: `return[7,4|!!e|(t?2:0)]` (ripple bit 0, linear correction bit 1).
pub fn set_flags(ripple: bool, linear: bool) -> [u8; LEN] {
    frame(SET, &[S_FLAGS, 4 | ripple as u8 | (linear as u8) << 1])
}
/// `Dx(e)`: `return[5,+!!e,0,0]`.
pub fn set_scroll(dir: u8) -> [u8; LEN] {
    frame(SET, &[S_SCROLL, dir, 0, 0])
}
/// `Ox(e)`: `return[10,Math.max(0,Math.min(20,Math.round(e)))]`.
pub fn set_debounce(ms: u8) -> [u8; LEN] {
    frame(SET, &[S_DEBOUNCE, ms])
}

fn dpi_ok(dpi: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&dpi) && dpi % DPI_STEP == 0
}

/// The only frames this driver sends, besides a button table (`Icarus::may_send`).
pub fn allowed(f: &[u8]) -> bool {
    match (f.len(), f.first()) {
        (LEN, Some(&RID)) if f[1] == MACRO => f.try_into().is_ok_and(keys::macro_frame_ok),
        (LEN, Some(&RID)) => {
            let len = f[2] as usize | (f[3] as usize) << 8;
            if f[4] != 0 || len > LEN - 5 || f[5 + len..].iter().any(|&b| b != 0) {
                return false;
            }
            let p = &f[5..5 + len];
            match f[1] {
                READ_CFG | READ_CFG_DONGLE | READ_BUTTONS | READ_BUTTONS2 => len == 0,
                SET => setting_ok(p),
                _ => false,
            }
        }
        (LEN_FW, Some(&RID_FW)) => f[1] == FW && f[2..].iter().all(|&b| b == 0),
        _ => false,
    }
}

/// 0x13 payloads exactly as the Hub's wx/Tx/Dx/Ex/Ox/jx build them, with values the Hub can produce.
fn setting_ok(p: &[u8]) -> bool {
    match *p {
        // stage index inside the stage count (we never touch stages the mouse does not use)
        [S_DPI, count, idx, lo, hi] => (1..=STAGES as u8).contains(&count) && idx < count && dpi_ok(u16::from_le_bytes([lo, hi])),
        [S_RATE, idx] => idx <= 3,
        [S_SCROLL, dir, 0, 0] => dir <= 1,
        [S_FLAGS, v] => (v & !3) == 4,
        [S_DEBOUNCE, ms] => ms <= 20,
        [S_SLEEP, 0x1E, 0x00, lo, hi] => SLEEP.iter().any(|&(s, _)| s == u16::from_le_bytes([lo, hi])),
        _ => false,
    }
}

/// Payload of a reply (`ex`): `i=t[2]|(t[3]??0)<<8;return{...,payload:t.subarray(5,5+i)}`.
fn payload(r: &[u8]) -> &[u8] {
    if r.len() < 5 {
        return &[];
    }
    let len = r[2] as usize | (r[3] as usize) << 8;
    &r[5..(5 + len).min(r.len())]
}

/// Live DPI stage (0-based) from an unsolicited report:
/// `!this.replies.handle(r)&&r[1]===250` then `r[5]===2&&r[6]<7&&(...this.onNotify({kind:'dpiStage',stage:r[6]}))`.
pub fn notify_stage(r: &[u8]) -> Option<u8> {
    (r.len() > 6 && r[1] == NOTIFY && r[5] == 2 && r[6] < STAGES as u8).then_some(r[6])
}

// ---------- config ----------

/// The config payload fields the Hub decodes; None = byte out of the range the Hub accepts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cfg {
    /// px: `t===0||t>100?null:{percent:t}`
    pub battery: Option<u8>,
    /// sx: `t<1||t>8?null:t` (8 is shown as 7 by the Hub; we then refuse DPI writes, see `write_count`)
    pub count: Option<u8>,
    /// ox: `t>6?null:t+1`, kept 0-based here
    pub stage: Option<u8>,
    /// tx: `t>3?null:t`
    pub rate: Option<u8>,
    /// ix: `t===0||t===1?t:null`
    pub scroll: Option<u8>,
    /// nx: `t&-8||!(t&4)?null:{ripple:!!(t&1),linear:!!(t&2)}`
    pub flags: Option<(bool, bool)>,
    /// rx: `t>20?null:t`
    pub debounce: Option<u8>,
    /// ax: `t.length<36?null:t[34]|t[35]<<8`
    pub sleep: Option<u16>,
}

pub fn parse_cfg(p: &[u8]) -> Option<Cfg> {
    if p.len() < MIN_CFG {
        return None;
    }
    let f = p[C_FLAGS];
    Some(Cfg {
        battery: Some(p[C_BATTERY]).filter(|b| (1..=100).contains(b)),
        count: Some(p[C_COUNT]).filter(|c| (1..=8).contains(c)),
        stage: Some(p[C_STAGE]).filter(|&s| s <= 6),
        rate: Some(p[C_RATE]).filter(|&r| r <= 3),
        scroll: Some(p[C_SCROLL]).filter(|&s| s <= 1),
        flags: (f & 0xF8 == 0 && f & 4 != 0).then_some((f & 1 != 0, f & 2 != 0)),
        debounce: Some(p[C_DEBOUNCE]).filter(|&d| d <= 20),
        sleep: (p.len() >= C_SLEEP + 2).then(|| u16::from_le_bytes([p[C_SLEEP], p[C_SLEEP + 1]])),
    })
}

/// Stage count to put in stage packets: only when the mouse told us one we can repeat unchanged (1..7).
fn write_count(c: &Cfg) -> Option<u8> {
    c.count.filter(|n| (1..=STAGES as u8).contains(n))
}

/// Stages shown in the window: the mouse's count (the Hub uses 7 when unknown, 8 -> 7).
fn shown_count(c: &Cfg) -> u8 {
    c.count.unwrap_or(7).min(7)
}

/// The stage values the window may show: those we wrote this session, 0 (KEEP, unknown) for the rest. The Hub's
/// defaults in `dpi` are guesses and are not shown as if they were the mouse's.
pub fn shown(dpi: &[u16; STAGES], known: &[bool; STAGES]) -> [u16; STAGES] {
    std::array::from_fn(|i| if known[i] { dpi[i] } else { 0 })
}

/// Settings for the window. `dpi` = the stage values to show (`shown`; the mouse cannot report them).
pub fn settings(c: &Cfg, dpi: &[u16; STAGES], wired: bool) -> Settings {
    let n = shown_count(c);
    let mut extras = std::collections::BTreeMap::new();
    if let Some((ripple, linear)) = c.flags {
        extras.insert("ripple".to_string(), ripple as u16);
        extras.insert("angle_snap".to_string(), linear as u16);
    }
    if let Some(s) = c.sleep.filter(|s| SLEEP.iter().any(|(v, _)| v == s)) {
        extras.insert("sleep".to_string(), s);
    }
    let mut slots = [0u16; crate::protocol::STAGES];
    slots[..n as usize].copy_from_slice(&dpi[..n as usize]);
    Settings {
        // over the cable the Hub shows 1000 Hz and never writes the rate (`connectionMode==='Wired'?o.reportRate=3`)
        rate_idx: if wired { 4 } else { c.rate.map_or(4, |r| r + 1) },
        dpi_count: n,
        // a stage above the count cannot be shown, and an unreadable stage byte is unknown: both KEEP (nothing selected), kept unless picked
        active_stage: c.stage.filter(|&s| s < n).map_or(KEEP, |s| s + 1),
        dpi: slots,
        // 0 is the Hub's default and fallback, so 1 is taken as reversed
        scroll_reversed: c.scroll == Some(1),
        debounce_ms: c.debounce.unwrap_or(DEFAULT_DEBOUNCE),
        extras,
    }
}

/// One frame to send; `twice` = the Hub's `send13` (same frame again 50 ms later).
#[derive(Clone, Debug, PartialEq)]
pub struct Out {
    pub frame: [u8; LEN],
    pub twice: bool,
}

/// Refusal for a stage packet whose DPI value we do not know (`idx` 0-based).
fn unknown_stage(idx: usize) -> String {
    format!("DPI stage {} belum diketahui: atur nilainya dulu di jendela Wispmouse lalu Terapkan.", idx + 1)
}

/// Refusal for a DPI edit of stage `idx` (0-based) that would leave the mouse on that stage: the stage it is on
/// (`target`, 0-based, None = not readable) cannot be selected again because its value is not known.
fn moves_stage(idx: usize, target: Option<usize>) -> String {
    let back = match target {
        Some(t) => format!("DPI stage {} (stage aktif) belum diketahui", t + 1),
        None => "stage aktif mouse tidak terbaca".to_string(),
    };
    format!(
        "Mengubah DPI stage {} akan memindahkan mouse ke stage itu, karena {back}. Atur juga DPI stage aktif, atau \
         pilih stage {} sebagai stage aktif.",
        idx + 1,
        idx + 1
    )
}

/// The frames that turn the mouse's current config `c` into `new`, in the Hub's writeAll order
/// (DPI stages, rate, sleep, sensor, scroll, debounce). Only fields that differ are sent.
/// `dpi` = the stage values we hold, `known[i]` = stage i's value was written by us this session (otherwise
/// `dpi[i]` is the Hub's default, a guess, shown as 0 = KEEP). A stage packet is built only for a stage that is
/// known or whose value the user changed in `new` (0 = keep); the guess is never sent. Editing a stage that is not
/// the one the mouse should end on is refused unless that stage can be selected again afterwards.
pub fn plan(c: &Cfg, dpi: &[u16; STAGES], known: &[bool; STAGES], new: &Settings, wired: bool) -> Result<Vec<Out>, String> {
    let cur = settings(c, &shown(dpi, known), wired);
    let n = cur.dpi_count as usize;
    let twice = |frame| Out { frame, twice: true };
    let once = |frame| Out { frame, twice: false };
    let mut out = Vec::new();

    // DPI stages. There is no "active stage" command: the Hub re-sends the stage packet of the newly chosen stage
    // (SS: `l>=0&&l<7&&l!==sS-1&&!c.includes(l)&&c.push(l)`), so a stage packet selects that stage. We send the
    // active stage's packet last so the mouse ends on the stage the window shows.
    // active_stage 0 (KEEP) keeps the stored stage; 1..n is a pick, compared with the STORED stage (which may be
    // above the count, shown as KEEP); with no readable stored stage every pick is a change
    let pick = match new.active_stage {
        KEEP => None,
        a if a <= cur.dpi_count => Some(a as usize - 1),
        _ => return Err(format!("stage aktif harus 1..{}", cur.dpi_count)),
    };
    let stage_changed = pick.is_some_and(|a| c.stage != Some(a as u8));
    // 0 (KEEP) keeps a stage as it is
    let changed: Vec<usize> = (0..n).filter(|&i| new.dpi[i] != 0 && new.dpi[i] != cur.dpi[i]).collect();
    if stage_changed || !changed.is_empty() {
        let count = write_count(c).ok_or("Jumlah stage DPI mouse tidak terbaca, DPI belum bisa diubah.")?;
        // a stage's value may go out only when the user set it in Wispmouse: edited now, or written this session
        let sure = |i: usize| known[i] || changed.contains(&i);
        // choosing a stage means sending its packet: refused while its value would be a guess
        if let Some(a) = pick.filter(|&a| stage_changed && !sure(a)) {
            return Err(unknown_stage(a));
        }
        // the stage the mouse must end on: the one picked, else the one it is on (it has a value we
        // may know); it is re-sent last, only with a known value (never the Hub's default over the user's real DPI)
        let target = pick.or_else(|| c.stage.map(|s| s as usize).filter(|&s| s < count as usize));
        let lands = target.filter(|&a| (stage_changed && pick == Some(a)) || sure(a));
        // a stage packet selects its stage: an edit of another stage would leave the mouse there
        if let Some(&i) = changed.iter().find(|&&i| lands != Some(i)) {
            if lands.is_none() {
                return Err(moves_stage(i, target));
            }
        }
        let value = |i: usize| if changed.contains(&i) { new.dpi[i] } else { dpi[i] };
        for &i in changed.iter().filter(|&&i| lands != Some(i)) {
            out.push(twice(set_dpi(count, i as u8, value(i))));
        }
        if let Some(a) = lands {
            out.push(twice(set_dpi(count, a as u8, value(a))));
        }
    }
    if new.rate_idx != cur.rate_idx {
        if wired {
            return Err("Lewat kabel polling ICARUS V2 tetap 1000 Hz. Ubah polling saat memakai dongle NearLink.".into());
        }
        out.push(twice(set_rate(new.rate_idx - 1)));
    }
    if let Some(&s) = new.extras.get("sleep") {
        if cur.extras.get("sleep") != Some(&s) {
            out.push(twice(set_sleep(s)));
        }
    }
    let (r, l) = (new.extras.get("ripple"), new.extras.get("angle_snap"));
    if (r.is_some() && r != cur.extras.get("ripple")) || (l.is_some() && l != cur.extras.get("angle_snap")) {
        // both bits go in one packet: the other one must be known
        let (cr, cl) = c.flags.ok_or("Status ripple / angle snapping mouse belum terbaca.")?;
        out.push(twice(set_flags(r.map_or(cr, |&v| v == 1), l.map_or(cl, |&v| v == 1))));
    }
    if new.scroll_reversed != cur.scroll_reversed {
        out.push(once(set_scroll(new.scroll_reversed as u8)));
    }
    if new.debounce_ms != cur.debounce_ms {
        out.push(once(set_debounce(new.debounce_ms)));
    }
    Ok(out)
}

/// `new` for `check_settings`, which wants a stage 1..count and every DPI in range: `KEEP` (0) keeps the stored
/// stage / an unknown stage value, so a valid value stands in for it, only for the check (`plan` handles KEEP
/// itself and never sends a 0).
fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut() {
        if *d == 0 {
            *d = DPI_MIN;
        }
    }
    s
}

/// What the open link takes when narrower than caps: over the cable the rate stays 1000 Hz (`plan` refuses a change).
fn limits(wired: bool) -> Option<Limits> {
    wired.then(|| Limits { rates_hz: Some(vec![1000]), ..Default::default() })
}

/// After a frame went out: a stage packet makes that stage's value known (it cannot be read back).
fn remember(dpi: &mut [u16; STAGES], known: &mut [bool; STAGES], f: &[u8; LEN]) {
    let p = [f[5], f[6], f[7], f[8], f[9]];
    if let (RID, SET, [S_DPI, _, idx, lo, hi]) = (f[0], f[1], p) {
        if (idx as usize) < STAGES {
            dpi[idx as usize] = u16::from_le_bytes([lo, hi]);
            known[idx as usize] = true;
        }
    }
}

/// Fields of `want` the mouse does not show after writing (DPI values cannot be read back).
fn mismatch(after: &Settings, want: &Settings, wired: bool) -> Vec<&'static str> {
    let mut bad = Vec::new();
    if !wired && after.rate_idx != want.rate_idx {
        bad.push("polling");
    }
    if want.active_stage != KEEP && after.active_stage != want.active_stage {
        bad.push("stage aktif");
    }
    if after.scroll_reversed != want.scroll_reversed {
        bad.push("arah scroll");
    }
    if after.debounce_ms != want.debounce_ms {
        bad.push("debounce");
    }
    for (k, v) in &want.extras {
        if after.extras.get(k).is_some_and(|a| a != v) {
            bad.push(EXTRAS.iter().find(|x| x.key == k).map_or("setting", |x| x.label));
        }
    }
    bad
}

// ---------- driver ----------

pub struct Icarus {
    dev: Option<hid::Device>,
    wired: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Stage values we last wrote (or the Hub's defaults); kept across reconnects, for this app session only.
    dpi: [u16; STAGES],
    /// `known[i]` = stage i's value was written by us this session; otherwise `dpi[i]` is a guess and never sent.
    known: [bool; STAGES],
    /// Firmware reply (report 7) of this connection, asked once.
    fw: Option<Vec<u8>>,
    fw_asked: bool,
    /// Last DPI stage (0-based) the mouse reported on its own, not handled yet.
    notified: Option<u8>,
    /// Config read that answered last on this connection (READ_CFG or READ_CFG_DONGLE).
    cfg_op: u8,
    /// The State.error this driver set while not connected, cleared again when its ids are gone.
    note: Option<String>,
    /// The mouse answers READ_BUTTONS2 on this connection (None = not asked yet).
    buttons2: Option<bool>,
    /// The table in the mouse while a new one is being written.
    table: Option<Table>,
    /// Macros saved and on buttons, loaded from `STORE_FILE` once.
    store: Option<Store>,
    /// The button table was backed up since the mouse was opened.
    saved: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
    #[cfg(test)]
    dir: PathBuf,
}

/// Why the plugged-in ICARUS V2 is not opened: none of its interfaces has the 0xFFB2 vendor collection.
fn no_config_note(dongle: bool, cable: bool) -> String {
    let ids: Vec<String> =
        [(cable, PID_WIRED), (dongle, PID_DONGLE)].iter().filter(|(p, _)| *p).map(|(_, pid)| format!("7768:{pid:04X}")).collect();
    format!("ICARUS V2 terdeteksi ({}), tapi interface konfigurasinya (usage page 0xFFB2) tidak ditemukan", ids.join(", "))
}

impl Default for Icarus {
    fn default() -> Self {
        Icarus {
            dev: None,
            wired: false,
            present: (false, false),
            dpi: DEFAULT_DPI,
            known: [false; STAGES],
            fw: None,
            fw_asked: false,
            notified: None,
            cfg_op: READ_CFG,
            note: None,
            buttons2: None,
            table: None,
            store: None,
            saved: false,
            #[cfg(test)]
            sim: None,
            #[cfg(test)]
            dir: PathBuf::new(),
        }
    }
}

impl Icarus {
    fn scan(&self) -> (bool, bool) {
        (hid::present(VID, PID_DONGLE), hid::present(VID, PID_WIRED))
    }

    /// The 0xFFB2 collection to open. The Hub takes the first device with a 0xFFB2 collection (`Pd`, usage not
    /// checked); WebHID merges the collections of one interface, Windows lists them as separate paths, so we prefer
    /// one that has the 64-byte output report we write to (an input-only collection would refuse every write).
    fn path(pid: u16) -> Option<String> {
        let paths: Vec<String> = hid::find_named(VID, pid, USAGE_PAGE, None).into_iter().map(|(p, _)| p).collect();
        paths.iter().find(|p| hid::collection(p).is_some_and(|c| c.out_len as usize >= LEN)).or(paths.first()).cloned()
    }

    /// `allowed`, or a button table that only changes what may change in the one just read.
    fn may_send(&self, f: &[u8]) -> bool {
        let table = || {
            let (new, old) = (keys::parse_table(f.get(5..)?)?, self.table.as_ref()?);
            Some(f == frame(WRITE_BUTTONS, &keys::table_bytes(&new)) && keys::table_ok(old, &new))
        };
        allowed(f) || table() == Some(true)
    }

    fn write(&mut self, f: &[u8]) -> Result<(), String> {
        if !self.may_send(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist ICARUS V2"));
        }
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return s.write(f);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.write_report(f[0], &f[1..])?;
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], ms: i32) -> Result<usize, String> {
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return Ok(s.read(buf));
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.read_timeout(buf, ms)
    }

    /// Writes one whitelisted frame, then waits 40 ms like the Hub's send queue (`sendReport(...),await N(40)`).
    fn send(&mut self, f: &[u8]) -> Result<(), String> {
        self.write(f)?;
        sleep(Duration::from_millis(40));
        Ok(())
    }

    /// `send13`: `await this.send(6,Qb.WR_DPI,e),await N(50),await this.send(6,Qb.WR_DPI,e),await N(60)`.
    fn send_twice(&mut self, f: &[u8]) -> Result<(), String> {
        self.send(f)?;
        sleep(Duration::from_millis(50));
        self.send(f)?;
        sleep(Duration::from_millis(60));
        Ok(())
    }

    /// Notes a live DPI stage report; anything else that is not the awaited reply is dropped.
    fn note(&mut self, r: &[u8]) {
        if let Some(s) = notify_stage(r) {
            self.notified = Some(s);
        }
    }

    /// Reads what is already waiting (stale replies, stage reports) without blocking. At most 64 reports per call,
    /// so a mouse that keeps sending cannot hold the worker here; the rest is read on the next call.
    fn drain(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 256];
        for _ in 0..64 {
            if !self.is_open() {
                return Ok(());
            }
            match self.read(&mut buf, 0)? {
                0 => return Ok(()),
                n => self.note(&buf[..n]),
            }
        }
        Ok(())
    }

    /// Sends a request and waits for the reply with the same report id and opcode (the Hub's `expect`).
    fn request(&mut self, f: &[u8], ms: u64) -> Result<Vec<u8>, String> {
        self.drain()?;
        self.write(f)?;
        let mut buf = [0u8; 256];
        let end = Instant::now() + Duration::from_millis(ms);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = self.read(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            let r = buf[..n].to_vec();
            if r.len() >= 5 && r[0] == f[0] && r[1] == f[1] {
                sleep(Duration::from_millis(40));
                return Ok(r);
            }
            self.note(&r);
        }
        Err("mouse tidak menjawab".into())
    }

    /// Config payload, like readAll: READ_CFG, and READ_CFG_DONGLE when that fails or is invalid
    /// (`n.payload.length>=2&&t[1]!==250&&n.payload[0]!==250` / `if(n.payload[0]===250)throw`).
    /// Once READ_CFG has failed and READ_CFG_DONGLE answered on this connection, that one is asked first (still the
    /// same two Hub reads), so a NearLink mouse that only answers 0x07 does not cost a timeout on every read.
    fn read_cfg(&mut self) -> Result<Cfg, String> {
        let ok = |r: &[u8]| {
            let p = payload(r);
            (p.len() >= 2 && p[0] != NOTIFY).then(|| parse_cfg(p)).flatten()
        };
        let (first, second) = if self.cfg_op == READ_CFG_DONGLE { (READ_CFG_DONGLE, READ_CFG) } else { (READ_CFG, READ_CFG_DONGLE) };
        if let Some(c) = self.request(&req_cfg(first), TIMEOUT_MS).ok().and_then(|r| ok(&r)) {
            return Ok(c);
        }
        let r = self.request(&req_cfg(second), TIMEOUT_MS)?;
        let c = ok(&r).ok_or("jawaban setting tidak valid")?;
        self.cfg_op = second;
        Ok(c)
    }

    /// The button table, like readAll: READ_BUTTONS, replaced by READ_BUTTONS2 when the mouse answers that with a whole
    /// table. Once it did, a missing answer is an error: the two must not be mixed up.
    fn read_table(&mut self) -> Result<Table, String> {
        let ask = |op, d: &mut Self| d.request(&req_cfg(op), TIMEOUT_MS).ok().and_then(|r| keys::parse_table(payload(&r)));
        let first = ask(READ_BUTTONS, self).ok_or("tabel tombol tidak terbaca")?;
        if self.buttons2 == Some(false) {
            return Ok(first);
        }
        match ask(READ_BUTTONS2, self).or_else(|| ask(READ_BUTTONS2, self)) {
            Some(t) => {
                self.buttons2 = Some(true);
                Ok(t)
            }
            None if self.buttons2 == Some(true) => Err("tabel tombol tidak terbaca".into()),
            None => {
                self.buttons2 = Some(false);
                Ok(first)
            }
        }
    }

    fn folder(&self) -> Option<PathBuf> {
        #[cfg(test)]
        return Some(self.dir.clone());
        #[cfg(not(test))]
        super::CONFIG_DIR.get().cloned()
    }

    /// Writes `name` in the config folder, whole or not at all.
    fn write_file(&self, name: &str, text: &str) -> Result<(), String> {
        let path = self.folder().ok_or("folder config tidak ada")?.join(name);
        let tmp = path.with_extension("tmp");
        std::fs::create_dir_all(path.parent().unwrap_or(&path)).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())
    }

    fn store(&mut self) -> &Store {
        let dir = self.folder();
        self.store.get_or_insert_with(|| {
            let file = dir.and_then(|d| std::fs::read_to_string(d.join(STORE_FILE)).ok());
            file.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        })
    }

    /// Keeps `new` in memory and in the file, the only record of what is in the macro memory.
    fn set_store(&mut self, new: Store) -> Result<(), String> {
        if *self.store() != new {
            let json = serde_json::to_string(&new).map_err(|e| e.to_string())?;
            self.write_file(STORE_FILE, &json).map_err(|e| format!("gagal menyimpan catatan macro: {e}"))?;
            self.store = Some(new);
        }
        Ok(())
    }

    /// Saves the button table as it was before Wispmouse changed it. No file, no write; the same table is kept once.
    fn backup(&mut self, t: &Table) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let hex: String = keys::table_bytes(t).iter().map(|b| format!("{b:02X}")).collect();
        let file = serde_json::json!({ "mouse": CAPS.id, "time": crate::history::now(), "buttons": hex });
        // the table is in the name, so another table never replaces it
        let name = format!("mouse-backup/{}-tombol-{hex}.json", CAPS.id);
        if !self.folder().is_some_and(|d| d.join(&name).exists()) {
            self.write_file(&name, &file.to_string()).map_err(fail)?;
        }
        self.saved = true;
        Ok(())
    }

    /// `request(6,Qb.WRITE_BUTTONS,t),await N(60)`, then read back (a second time after 300 ms when it differs). The
    /// reply itself says nothing the read-back does not.
    fn write_table(&mut self, t: &Table) -> Result<(), String> {
        let f = frame(WRITE_BUTTONS, &keys::table_bytes(t));
        self.request(&f, TIMEOUT_MS).map(|_| ()).or_else(|e| if self.is_open() { Ok(()) } else { Err(e) })?;
        sleep(Duration::from_millis(60));
        let mut back = self.read_table();
        if back.as_ref() != Ok(t) {
            sleep(Duration::from_millis(300));
            back = self.read_table();
        }
        match back {
            Ok(b) if b == *t => Ok(()),
            Ok(_) => Err("read-back tidak cocok dengan yang ditulis".into()),
            Err(e) => Err(format!("read-back gagal: {e}")),
        }
    }

    /// `sendMacro(yx(u)),await N(60),sendMacro(bx(c)),await N(60)`. Nothing confirms it: the mouse does not answer and
    /// cannot be asked for its macros.
    fn send_macros(&mut self, frames: &[[u8; LEN]; 2]) -> Result<(), String> {
        for f in frames {
            self.send(f).map_err(|e| format!("simpan macro gagal: {e}"))?;
            sleep(Duration::from_millis(60));
        }
        Ok(())
    }

    /// The table in the mouse, after checking that the window shows the same buttons.
    fn fresh_table(&mut self, cx: &Ctx) -> Result<Table, String> {
        let t = self.read_table().map_err(|e| format!("baca tombol gagal: {e}"))?;
        let now = keys::window(&t, self.store());
        if cx.state().buttons != Some(now) {
            cx.update(|s| s.buttons = Some(now));
            return Err(STALE.into());
        }
        Ok(t)
    }

    /// Table, then macros. When either fails the old table goes back.
    fn write_plan(&mut self, old: &Table, p: &keys::Plan) -> Result<(), String> {
        let before = self.store().clone();
        let table_changes = p.table != *old;
        if table_changes {
            self.backup(old)?;
        }
        if p.macros.is_some() {
            // until both packets are out nothing is known about the pool
            self.set_store(Store { bound: vec![], ..before.clone() })?;
        }
        self.table = Some(*old);
        let mut r = if table_changes { self.write_table(&p.table) } else { Ok(()) };
        let pool_kept = r.is_err() || p.macros.is_none();
        if let (Ok(()), Some(m)) = (&r, &p.macros) {
            r = self.send_macros(m);
        }
        if let (Err(e), true) = (&r, table_changes) {
            let undone = self.write_table(old);
            self.table = None;
            match undone {
                // the pool still holds what it did, so the old macro buttons are known again
                Ok(()) if pool_kept => self.set_store(before.clone())?,
                Ok(()) => {}
                Err(_) => r = Err(format!("{e}; isi lama tidak bisa dikembalikan")),
            }
        }
        self.table = None;
        r?;
        self.set_store(Store { bound: p.bound.clone(), ..before })
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn firmware(&self) -> Firmware {
        let hex: String = self.fw.as_deref().unwrap_or(&[]).iter().take(8).map(|b| format!("{b:02X}")).collect();
        Firmware {
            name: if hex.is_empty() { CAPS.name.into() } else { format!("{} {hex}", CAPS.name) },
            receiver: String::new(),
            mouse: hex,
            model: CAPS.models[0].into(),
            max_dpi: DPI_MAX,
        }
    }
}

impl Driver for Icarus {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = self.scan();
        if !dongle && !cable {
            if let Some(n) = self.note.take() {
                cx.update(|s| {
                    if s.error.as_ref() == Some(&n) {
                        s.error = None;
                    }
                });
            }
            return Connect::Absent;
        }
        // cable first: it reaches the mouse directly even while the dongle is plugged in
        let mut last_err = None;
        for (pid, wired) in [(PID_WIRED, true), (PID_DONGLE, false)] {
            let Some(path) = Self::path(pid) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.wired = wired;
                    self.present = (dongle, cable);
                    self.fw = None;
                    self.fw_asked = false;
                    self.notified = None;
                    self.cfg_op = READ_CFG;
                    self.note = None;
                    self.buttons2 = None;
                    self.saved = false;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = cable;
                        s.mode = Some(if wired { MODE_CABLE } else { MODE_DONGLE }.into());
                        s.error = None;
                        let lim = limits(wired);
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
                // an id of ours is plugged in but has no config collection: say so instead of a silent "not connected"
                // (7768:6D34 / 6434 belong to no other driver)
                let why = no_config_note(dongle, cable);
                self.note = Some(why.clone());
                cx.update(|s| s.error = Some(why));
                Connect::Absent
            }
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
        let cfg = match self.read_cfg() {
            Ok(c) => c,
            Err(e) => {
                let wired = self.wired;
                // over NearLink a sleeping / switched-off mouse simply does not answer
                cx.update(|s| {
                    s.responding = false;
                    if wired {
                        s.error = Some(format!("baca setting gagal: {e}"));
                    }
                });
                return;
            }
        };
        if !self.fw_asked {
            self.fw_asked = true;
            // optional in the Hub too (`try{r=ex(await this.request(7,Qb.FW)).payload}catch{r=null}`); format unknown
            self.fw = self.request(&req_fw(), 500).ok().map(|r| payload(&r).to_vec());
        }
        let buttons = self.read_table().ok().map(|t| keys::window(&t, self.store()));
        let set = settings(&cfg, &shown(&self.dpi, &self.known), self.wired);
        let bat = cfg.battery.map(|p| Battery { percent: Some(p), charging: self.wired || cx.state().cable, ..Battery::now() });
        let fw = self.firmware();
        cx.update(|s| {
            s.firmware = Some(fw);
            if bat.is_some() {
                s.battery = bat;
            }
            s.settings = Some(set);
            // a table that cannot be read stays unknown, so nothing can be written over it
            s.buttons = buttons;
            s.responding = true;
            s.error = None;
        });
    }

    /// Battery is part of the config reply (`px`); charging = connected by cable (`charging:this.connectionMode==='Wired'`).
    /// Some whenever the mouse answers (the worker takes that as "awake again"); an invalid battery byte keeps the
    /// last known percentage instead of making a waking mouse look silent.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let cfg = self.read_cfg().ok()?;
        let st = cx.state();
        Some(Battery { percent: cfg.battery, charging: self.wired || st.cable, ..Battery::now() }.keep(st.battery.as_ref()))
    }

    fn pump(&mut self, cx: &Ctx) {
        if let Err(e) = self.drain() {
            return self.drop_device(cx, format!("koneksi terputus: {e}"));
        }
        let Some(s) = self.notified.take() else { return };
        let stage = s + 1;
        let shown = cx.state().settings.map_or(STAGES as u8, |x| x.dpi_count);
        if stage <= shown {
            cx.update_event(
                |st| {
                    if let Some(set) = st.settings.as_mut() {
                        set.active_stage = stage;
                    }
                    st.responding = true;
                },
                Event::DpiButton(stage),
            );
        } else {
            // a stage above the count: State shows what settings() shows for it (KEEP), no DPI popup
            cx.update(|st| {
                if let Some(set) = st.settings.as_mut() {
                    set.active_stage = KEEP;
                }
                st.responding = true;
            });
        }
    }

    /// What the mouse has now. A stage DPI the mouse cannot report stays what `shown` says: the value written in this
    /// session, else 0 (KEEP), which `plan` never sends.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let cfg = self.read_cfg().map_err(|e| format!("baca setting gagal: {e}"))?;
        let set = settings(&cfg, &shown(&self.dpi, &self.known), self.wired);
        cx.update(|s| s.settings = Some(set.clone()));
        Ok(Some(set))
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        // always start from what the mouse holds now
        let cfg = self.read_cfg().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings(&cfg, &shown(&self.dpi, &self.known), self.wired);
        check_settings(&CAPS, DPI_MAX, &for_check(&new), &cur)?;
        for o in plan(&cfg, &self.dpi, &self.known, &new, self.wired)? {
            let r = if o.twice { self.send_twice(&o.frame) } else { self.send(&o.frame) };
            r.map_err(|e| format!("tulis setting gagal: {e}"))?;
            // remember the stage value we just gave the mouse (it cannot be read back)
            remember(&mut self.dpi, &mut self.known, &o.frame);
        }
        let after = self.read_cfg().map_err(|e| format!("read-back gagal: {e}"))?;
        let set = settings(&after, &shown(&self.dpi, &self.known), self.wired);
        let bad = mismatch(&set, &new, self.wired);
        cx.update(|s| {
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        if bad.is_empty() {
            Ok(())
        } else {
            Err(format!("read-back tidak cocok dengan yang ditulis: {}", bad.join(", ")))
        }
    }

    /// The Hub's order: the button table, then the macros.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let old = self.fresh_table(cx)?;
        let p = keys::plan(&old, self.store(), &new)?;
        let r = self.write_plan(&old, &p);
        let buttons = self.read_table().map(|t| keys::window(&t, self.store()));
        cx.update(|s| s.buttons = buttons.ok());
        r
    }

    /// Macros go into the mouse only with a button that plays them (`icarus_keys`), so saving writes only when a macro
    /// already on a button changed.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], _keep: &[u8]) -> Result<(), String> {
        let t = self.fresh_table(cx)?;
        let (new, frames) = keys::plan_save(&t, self.store(), slots)?;
        if let Some(f) = frames {
            self.set_store(Store { bound: vec![], ..new.clone() })?;
            let r = self.send_macros(&f);
            if r.is_err() {
                let now = keys::window(&t, self.store());
                cx.update(|s| s.buttons = Some(now));
                return r;
            }
        }
        self.set_store(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        let s: Vec<String> = f.iter().map(|b| format!("{b:02X}")).collect();
        s.join(" ")
    }

    /// `hex` of the first `n` bytes; the rest of a report-6 frame must be zero padding.
    fn head(f: &[u8; LEN], n: usize) -> String {
        assert!(f[n..].iter().all(|&b| b == 0), "padding not zero: {}", hex(f));
        hex(&f[..n])
    }

    /// Frames byte for byte as the Hub's $b / wx / Tx / jx / Ex / Dx / Ox build them (recomputed by hand from
    /// the minified code quoted at each builder above).
    #[test]
    fn frames_match_hub() {
        assert_eq!(head(&req_cfg(READ_CFG), 5), "06 05 00 00 00");
        assert_eq!(head(&req_cfg(READ_CFG_DONGLE), 5), "06 07 00 00 00");
        assert_eq!(hex(&req_fw()), "07 03 00 00 00 00 00 00 00 00");
        // wx(2,1600,7) = [1,7,2,0x40,0x06]
        assert_eq!(head(&set_dpi(7, 2, 1600), 10), "06 13 05 00 00 01 07 02 40 06");
        // wx(6,26000,7): 26000 = 0x6590
        assert_eq!(head(&set_dpi(7, 6, 26000), 10), "06 13 05 00 00 01 07 06 90 65");
        // wx(0,100,4)
        assert_eq!(head(&set_dpi(4, 0, 100), 10), "06 13 05 00 00 01 04 00 64 00");
        // Tx(3) = 1000 Hz
        assert_eq!(head(&set_rate(3), 7), "06 13 02 00 00 02 03");
        // jx(180) / jx(14400 = 0x3840)
        assert_eq!(head(&set_sleep(180), 10), "06 13 05 00 00 0B 1E 00 B4 00");
        assert_eq!(head(&set_sleep(14400), 10), "06 13 05 00 00 0B 1E 00 40 38");
        // Ex(ripple on, linear off) = [7,5]; Ex(off, on) = [7,6]
        assert_eq!(head(&set_flags(true, false), 7), "06 13 02 00 00 07 05");
        assert_eq!(head(&set_flags(false, true), 7), "06 13 02 00 00 07 06");
        assert_eq!(head(&set_flags(false, false), 7), "06 13 02 00 00 07 04");
        // Dx(1) = [5,1,0,0]; Ox(2) = [10,2]
        assert_eq!(head(&set_scroll(1), 9), "06 13 04 00 00 05 01 00 00");
        assert_eq!(head(&set_debounce(2), 7), "06 13 02 00 00 0A 02");
    }

    #[test]
    fn whitelist() {
        for f in [
            req_cfg(READ_CFG),
            req_cfg(READ_CFG_DONGLE),
            set_dpi(7, 6, 26000),
            set_dpi(1, 0, 100),
            set_rate(0),
            set_sleep(3600),
            set_flags(true, true),
            set_scroll(0),
            set_debounce(20),
        ] {
            assert!(allowed(&f), "{}", hex(&f));
        }
        assert!(allowed(&req_fw()));
        // never: HELLO, op 3 on report 6, an empty or unchecked button write, an empty macro packet, unknown opcodes
        assert!(allowed(&req_cfg(READ_BUTTONS)) && allowed(&req_cfg(READ_BUTTONS2)));
        for op in [0x00, 0x01, 0x02, 0x03, 0x04, 0x06, 0x08, 0x12, 0x14, 0x31, 0xFA, 0xFF] {
            assert!(!allowed(&frame(op, &[])), "op {op:02X}");
        }
        // buttons write exactly as the Hub would build it: 06 12 20 00 00 + 32 bytes
        assert!(!allowed(&frame(0x12, &[16; 32])));
        // a macro packet without slots: 06 31 3B 00 00 40 00 ...
        let mut yx = [0u8; LEN];
        yx[..7].copy_from_slice(&[6, 0x31, 0x3B, 0, 0, 0x40, 0]);
        assert!(!allowed(&yx));
        // unknown 0x13 sub-commands
        for sub in [0x00, 0x03, 0x04, 0x06, 0x08, 0x09, 0x0C, 0x0D, 0x10, 0xFF] {
            assert!(!allowed(&frame(SET, &[sub, 0])), "sub {sub:02X}");
            assert!(!allowed(&frame(SET, &[sub, 0, 0, 0, 0])), "sub {sub:02X}");
        }
        // values the Hub cannot produce: rate 4 (no 2000/4000/8000), DPI off range/step, count 0/8,
        // stage outside the count, sleep not in the list, flags without bit 2 or with high bits, scroll 2, debounce 21
        for bad in [
            set_rate(4),
            set_rate(6),
            set_dpi(7, 0, 26100),
            set_dpi(7, 0, 50),
            set_dpi(7, 0, 850),
            set_dpi(0, 0, 800),
            set_dpi(8, 0, 800),
            set_dpi(4, 4, 800),
            set_sleep(0),
            set_sleep(181),
            frame(SET, &[S_FLAGS, 3]),
            frame(SET, &[S_FLAGS, 0x0C]),
            set_scroll(2),
            frame(SET, &[S_SCROLL, 1, 0, 1]),
            set_debounce(21),
            frame(SET, &[S_SLEEP, 0x1F, 0, 0xB4, 0]),
            frame(SET, &[S_RATE, 1, 0]),
        ] {
            assert!(!allowed(&bad), "{}", hex(&bad));
        }
        // wrong length field, byte 4 set, junk in the padding, wrong size / report id
        let mut f = set_rate(1);
        f[2] = 3;
        assert!(!allowed(&f));
        let mut f = set_rate(1);
        f[4] = 1;
        assert!(!allowed(&f));
        let mut f = set_rate(1);
        f[63] = 1;
        assert!(!allowed(&f));
        assert!(!allowed(&set_rate(1)[..63]));
        let mut f = set_rate(1);
        f[0] = 5;
        assert!(!allowed(&f));
        let mut fw = req_fw();
        fw[1] = 2;
        assert!(!allowed(&fw));
        let mut fw = req_fw();
        fw[9] = 1;
        assert!(!allowed(&fw));
    }

    /// A config payload of 38 bytes: battery 76 %, 7 stages on stage 3, 500 Hz, scroll 0, ripple on, linear off,
    /// debounce 4 ms, sleep 600 s.
    fn payload38() -> Vec<u8> {
        let mut p = vec![0u8; 38];
        p[C_BATTERY] = 76;
        p[C_COUNT] = 7;
        p[C_STAGE] = 2;
        p[C_RATE] = 2;
        p[C_SCROLL] = 0;
        p[C_FLAGS] = 0x05;
        p[C_DEBOUNCE] = 4;
        p[C_SLEEP] = 0x58;
        p[C_SLEEP + 1] = 0x02;
        p
    }

    #[test]
    fn reply_and_config() {
        // reply frame: 06 05 26 00 00 + 38 payload bytes (+ padding), payload taken from byte 5 with the length field
        let mut r = vec![6u8, READ_CFG, 38, 0, 0];
        r.extend(payload38());
        r.resize(64, 0xEE);
        assert_eq!(payload(&r), &payload38()[..]);
        let c = parse_cfg(payload(&r)).unwrap();
        assert_eq!(
            c,
            Cfg {
                battery: Some(76),
                count: Some(7),
                stage: Some(2),
                rate: Some(2),
                scroll: Some(0),
                flags: Some((true, false)),
                debounce: Some(4),
                sleep: Some(600),
            }
        );
        let s = settings(&c, &DEFAULT_DPI, false);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms, s.scroll_reversed), (3, 7, 3, 4, false));
        assert_eq!(s.dpi, crate::protocol::stages(DEFAULT_DPI));
        assert_eq!(s.extras.get("ripple"), Some(&1));
        assert_eq!(s.extras.get("angle_snap"), Some(&0));
        assert_eq!(s.extras.get("sleep"), Some(&600));
        // over the cable the rate is shown as 1000 Hz whatever the byte says
        assert_eq!(settings(&c, &DEFAULT_DPI, true).rate_idx, 4);
        // too short: not a config
        assert!(parse_cfg(&payload38()[..31]).is_none());
        // 32..35 bytes: no sleep; invalid bytes fall back like the Hub
        let mut p = payload38();
        p.truncate(34);
        p[C_FLAGS] = 0x03; // bit 2 missing
        p[C_DEBOUNCE] = 21;
        p[C_STAGE] = 7;
        p[C_BATTERY] = 0;
        p[C_COUNT] = 8;
        let c = parse_cfg(&p).unwrap();
        assert_eq!((c.sleep, c.flags, c.debounce, c.stage, c.battery, c.count), (None, None, None, None, None, Some(8)));
        let s = settings(&c, &DEFAULT_DPI, false);
        // unreadable stage byte: KEEP (unknown), not stage 1
        assert_eq!((s.active_stage, s.debounce_ms, s.dpi_count), (KEEP, 2, 7));
        assert!(s.extras.is_empty());
        // sleep value the Hub does not list: not shown
        let mut p = payload38();
        p[C_SLEEP] = 0x2C; // 300 = 0x012C -> listed; make it 0x0101 = 257 -> not listed
        p[C_SLEEP] = 0x01;
        p[C_SLEEP + 1] = 0x01;
        assert!(!settings(&parse_cfg(&p).unwrap(), &DEFAULT_DPI, false).extras.contains_key("sleep"));
    }

    #[test]
    fn notify() {
        // 06 FA .. .. .. 02 04 = stage 5 (0-based 4)
        let mut r = [0u8; 64];
        r[0] = 6;
        r[1] = NOTIFY;
        r[5] = 2;
        r[6] = 4;
        assert_eq!(notify_stage(&r), Some(4));
        r[6] = 7;
        assert_eq!(notify_stage(&r), None);
        r[6] = 1;
        r[5] = 3;
        assert_eq!(notify_stage(&r), None);
        // a normal reply is never a notification
        assert_eq!(notify_stage(&[6, READ_CFG, 0, 0, 0, 2, 1]), None);
    }

    /// Every stage value written by us this session / none yet (fresh app start).
    const ALL: [bool; STAGES] = [true; STAGES];
    const NONE: [bool; STAGES] = [false; STAGES];

    fn frames(v: &[Out]) -> Vec<(String, bool)> {
        v.iter().map(|o| (hex(&o.frame[..10]), o.twice)).collect()
    }

    #[test]
    fn read_modify_write() {
        let c = parse_cfg(&payload38()).unwrap();
        let cur = settings(&c, &DEFAULT_DPI, false);
        // nothing changed: nothing sent
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &cur, false).unwrap().is_empty());
        // stage 2 (idx 1) -> 1600 while on stage 3: stage 2 packet, then stage 3 again so the mouse stays there
        let mut n = cur.clone();
        n.dpi[1] = 1600;
        assert_eq!(
            frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()),
            vec![("06 13 05 00 00 01 07 01 40 06".into(), true), ("06 13 05 00 00 01 07 02 40 06".into(), true)]
        );
        // switch to stage 1: only its packet (count 7 kept from the mouse)
        let mut n = cur.clone();
        n.active_stage = 1;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 00 20 03".into(), true)]);
        // everything else, in the Hub's order; scroll and debounce once
        let mut n = cur.clone();
        n.rate_idx = 4;
        n.extras.insert("sleep".into(), 180);
        n.extras.insert("angle_snap".into(), 1);
        n.scroll_reversed = true;
        n.debounce_ms = 8;
        assert_eq!(
            frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()),
            vec![
                ("06 13 02 00 00 02 03 00 00 00".into(), true),
                ("06 13 05 00 00 0B 1E 00 B4 00".into(), true),
                ("06 13 02 00 00 07 07 00 00 00".into(), true),
                ("06 13 04 00 00 05 01 00 00 00".into(), false),
                ("06 13 02 00 00 0A 08 00 00 00".into(), false),
            ]
        );
        for o in plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap() {
            assert!(allowed(&o.frame));
        }
        // polling over the cable: refused
        let mut r = settings(&c, &DEFAULT_DPI, true);
        r.rate_idx = 2;
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &r, true).is_err());
    }

    #[test]
    fn unknown_bytes_are_not_guessed() {
        // stage count 8 (Hub shows 7): DPI writes would change it, so they are refused; other settings still work
        let mut p = payload38();
        p[C_COUNT] = 8;
        let c = parse_cfg(&p).unwrap();
        let cur = settings(&c, &DEFAULT_DPI, false);
        let mut n = cur.clone();
        n.dpi[0] = 400;
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &n, false).is_err());
        let mut n = cur.clone();
        n.debounce_ms = 10;
        assert_eq!(plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap().len(), 1);
        // sensor byte invalid: ripple / angle snap are not shown and cannot be written half-known
        let mut p = payload38();
        p[C_FLAGS] = 0x01;
        let c = parse_cfg(&p).unwrap();
        let mut n = settings(&c, &DEFAULT_DPI, false);
        assert!(!n.extras.contains_key("ripple"));
        n.extras.insert("ripple".into(), 0);
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &n, false).is_err());
        // mouse on stage 7: a DPI change does not pull it to another stage: stage 7's
        // known value is re-sent last, so the mouse ends on stage 7 again
        let mut p = payload38();
        p[C_STAGE] = 6;
        let c = parse_cfg(&p).unwrap();
        let cur = settings(&c, &DEFAULT_DPI, false);
        assert_eq!((cur.active_stage, cur.dpi[6]), (7, 26000));
        let mut n = cur.clone();
        n.dpi[0] = 400;
        assert_eq!(
            frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()),
            vec![("06 13 05 00 00 01 07 00 90 01".into(), true), ("06 13 05 00 00 01 07 06 90 65".into(), true)]
        );
        // ... and with stage 7's value unknown the edit is refused (it would leave the mouse on stage 1)
        let mut k = ALL;
        k[6] = false;
        n.dpi[6] = 0; // as the window then shows it
        assert_eq!(plan(&c, &DEFAULT_DPI, &k, &n, false).unwrap_err(), moves_stage(0, Some(6)));
        // editing stage 7 itself, and choosing it from another stage
        let mut n = settings(&c, &shown(&DEFAULT_DPI, &NONE), false);
        n.dpi[6] = 20000;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 06 20 4E".into(), true)]);
        let c = parse_cfg(&payload38()).unwrap();
        let mut n = settings(&c, &DEFAULT_DPI, false);
        n.active_stage = 7;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 06 90 65".into(), true)]);
        // 4 stages: only 4 shown, stage packets carry count 4
        let mut p = payload38();
        p[C_COUNT] = 4;
        p[C_STAGE] = 0;
        let c = parse_cfg(&p).unwrap();
        let mut n = settings(&c, &DEFAULT_DPI, false);
        assert_eq!(n.dpi_count, 4);
        n.active_stage = 4;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()), vec![("06 13 05 00 00 01 04 03 60 09".into(), true)]);
    }

    /// The mouse is on stage 7 of 6: read as KEEP, kept unless picked; picking 6 selects 6.
    #[test]
    fn stage_beyond_shown() {
        let mut p = payload38();
        p[C_COUNT] = 6;
        p[C_STAGE] = 6;
        let c = parse_cfg(&p).unwrap();
        let cur = settings(&c, &DEFAULT_DPI, false);
        assert_eq!((cur.dpi_count, cur.active_stage), (6, KEEP));
        // apply with KEEP and nothing changed: nothing sent; check_settings takes KEEP through for_check
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &cur, false).unwrap().is_empty());
        assert!(check_settings(&CAPS, DPI_MAX, &for_check(&cur), &cur).is_ok());
        assert!(check_settings(&CAPS, DPI_MAX, &cur, &cur).is_err(), "check_settings itself rejects 0");
        // KEEP with another setting: only that setting, no stage packet
        let mut n = cur.clone();
        n.debounce_ms = 8;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap()), vec![("06 13 02 00 00 0A 08 00 00 00".into(), false)]);
        // picking stage 6 while the mouse is on 7: stage 6's packet goes out (known value)
        let mut n = cur.clone();
        n.active_stage = 6;
        let out = plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap();
        assert_eq!(frames(&out), vec![("06 13 05 00 00 01 06 05 E0 2E".into(), true)]);
        assert!(out.iter().all(|o| allowed(&o.frame)));
        // ... but not with the Hub's guessed value (the window shows unknown values as 0)
        n.dpi = [0; crate::protocol::STAGES];
        assert_eq!(plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap_err(), unknown_stage(5));
        // stage 7 cannot be picked
        n.active_stage = 7;
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &n, false).is_err());
        // the read-back after a KEEP apply does not complain about the stage
        let mut after = cur.clone();
        after.active_stage = 3;
        assert!(mismatch(&after, &cur, false).is_empty());
        // stage byte unreadable (7 stages, byte 7 -> None): KEEP; KEEP sends nothing, any pick is a change
        let mut p = payload38();
        p[C_STAGE] = 7;
        let c = parse_cfg(&p).unwrap();
        assert_eq!(c.stage, None);
        let cur = settings(&c, &DEFAULT_DPI, false);
        assert_eq!(cur.active_stage, KEEP);
        assert!(plan(&c, &DEFAULT_DPI, &ALL, &cur, false).unwrap().is_empty());
        let mut n = cur.clone();
        n.active_stage = 1;
        let out = plan(&c, &DEFAULT_DPI, &ALL, &n, false).unwrap();
        assert_eq!(frames(&out), vec![("06 13 05 00 00 01 07 00 20 03".into(), true)]);
        assert!(out.iter().all(|o| allowed(&o.frame)));
        // still never with a guessed value (the window shows unknown values as 0)
        n.dpi = [0; crate::protocol::STAGES];
        assert_eq!(plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap_err(), unknown_stage(0));
        // a DPI edit with KEEP and no readable stage: refused, its packet would select that stage
        let mut d = cur.clone();
        d.dpi[1] = 1600;
        assert_eq!(plan(&c, &DEFAULT_DPI, &ALL, &d, false).unwrap_err(), moves_stage(1, None));
        // 4 stages, stored stage 5 (above the count): KEEP too
        let mut p = payload38();
        p[C_COUNT] = 4;
        p[C_STAGE] = 4;
        assert_eq!(settings(&parse_cfg(&p).unwrap(), &DEFAULT_DPI, false).active_stage, KEEP);
    }

    /// A DPI-button report for a stage beyond the shown ones sets KEEP without a popup; a shown stage pops up.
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
        let mut p = payload38();
        p[C_COUNT] = 5;
        let c = parse_cfg(&p).unwrap();
        shared.lock().unwrap().settings = Some(settings(&c, &DEFAULT_DPI, false));
        let mut d = Icarus::default();
        for s in [5, 6] {
            // stage 6 / 7 of 5 (0-based 5 / 6)
            d.notified = Some(s);
            d.pump(&cx);
            assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, KEEP);
        }
        assert!(popups.lock().unwrap().is_empty());
        d.notified = Some(1);
        d.pump(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, 2);
        assert_eq!(*popups.lock().unwrap(), vec![2]);
    }

    /// Every frame plan() can build for any valid window state (stage counts 1..7, every stage, every rate, sleep,
    /// sensor, scroll and debounce value, every mix of known / unknown stage values) passes the whitelist; over the
    /// cable no rate frame is ever built; a stage packet only ever carries a value the user set (known, or edited
    /// in this apply), never the Hub's default guess.
    #[test]
    fn every_planned_frame_is_whitelisted() {
        let mut sent = 0;
        let mut refused_unknown = 0;
        let mut refused_move = 0;
        for count in 1..=7u8 {
            for stage in 0..count {
                let mut p = payload38();
                p[C_COUNT] = count;
                p[C_STAGE] = stage;
                let c = parse_cfg(&p).unwrap();
                for wired in [false, true] {
                    for mask in [0u8, 0x7F, 0b0101_0101, 0b0010_1010, 1 << stage] {
                        let known: [bool; STAGES] = std::array::from_fn(|i| mask & (1 << i) != 0);
                        let cur = settings(&c, &shown(&DEFAULT_DPI, &known), wired);
                        for k in 0..40u16 {
                            let mut n = cur.clone();
                            n.active_stage = 1 + (k as u8 % n.dpi_count);
                            n.dpi[(k as usize / 3) % n.dpi_count as usize] = DPI_MIN + DPI_STEP * (k * 37 % 260);
                            n.rate_idx = 1 + (k as u8 % 4);
                            n.scroll_reversed = k % 2 == 1;
                            n.debounce_ms = (k % 21) as u8;
                            n.extras.insert("sleep".into(), SLEEP[k as usize % SLEEP.len()].0);
                            n.extras.insert("ripple".into(), k % 2);
                            n.extras.insert("angle_snap".into(), (k / 2) % 2);
                            let a = n.active_stage as usize - 1;
                            let edited = |i: usize| n.dpi[i] != cur.dpi[i];
                            let out = match plan(&c, &DEFAULT_DPI, &known, &n, wired) {
                                Ok(out) => out,
                                Err(e) if e.contains("akan memindahkan mouse") => {
                                    // an edit of another stage while the stage the mouse is on cannot be re-sent
                                    assert!(n.active_stage == cur.active_stage && !known[a] && !edited(a), "{e}");
                                    refused_move += 1;
                                    continue;
                                }
                                Err(e) if e.contains("belum diketahui") => {
                                    assert!(n.active_stage != cur.active_stage && !known[a] && !edited(a), "{e}");
                                    refused_unknown += 1;
                                    continue;
                                }
                                Err(e) => {
                                    assert!(wired && n.rate_idx != cur.rate_idx, "unexpected refusal: {e}");
                                    continue;
                                }
                            };
                            for o in out {
                                assert!(allowed(&o.frame), "{}", hex(&o.frame));
                                assert!(!(wired && o.frame[5] == S_RATE), "rate frame over the cable");
                                if o.frame[5] == S_DPI {
                                    let i = o.frame[7] as usize;
                                    assert!(known[i] || edited(i), "guessed stage {} sent: {}", i + 1, hex(&o.frame));
                                    assert_eq!(u16::from_le_bytes([o.frame[8], o.frame[9]]), n.dpi[i]);
                                }
                                sent += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(sent > 0 && refused_unknown > 0 && refused_move > 0);
    }

    /// The mouse never reports its stage DPI values, so the Hub defaults shown at start are guesses: choosing a
    /// stage (window or tray) or editing another stage must not send one of them over the user's real DPI.
    #[test]
    fn guessed_stage_dpi_is_never_sent() {
        let c = parse_cfg(&payload38()).unwrap(); // 7 stages, on stage 3
        let cur = settings(&c, &shown(&DEFAULT_DPI, &NONE), false);
        assert_eq!(cur.dpi, [0; crate::protocol::STAGES], "the Hub's defaults are not shown as the mouse's values");
        // nothing changed: nothing sent, known or not
        assert!(plan(&c, &DEFAULT_DPI, &NONE, &cur, false).unwrap().is_empty());
        // tray / window SetStage to stage 1 whose value is a guess: refused before anything is sent
        let mut n = cur.clone();
        n.active_stage = 1;
        let e = plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap_err();
        assert_eq!(e, "DPI stage 1 belum diketahui: atur nilainya dulu di jendela Wispmouse lalu Terapkan.");
        // the refusal also blocks the other settings of that apply (nothing half-written)
        n.debounce_ms = 9;
        assert!(plan(&c, &DEFAULT_DPI, &NONE, &n, false).is_err());
        // editing stage 2 while on stage 3 (unknown): refused, the stage 2 packet would leave the mouse on stage 2 and
        // stage 3 cannot be re-sent without its guessed value
        let mut n = cur.clone();
        n.dpi[1] = 1600;
        let e = plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap_err();
        assert_eq!(e, moves_stage(1, Some(2)));
        assert!(e.contains("stage 2") && e.contains("stage 3 (stage aktif) belum diketahui"), "{e}");
        // ... also when stage 2 itself was known before
        let mut k2 = NONE;
        k2[1] = true;
        assert!(plan(&c, &DEFAULT_DPI, &k2, &n, false).is_err());
        // the same with stage 3 known: stage 3 is re-sent last with the known value
        let mut k3 = NONE;
        k3[2] = true;
        assert_eq!(
            frames(&plan(&c, &DEFAULT_DPI, &k3, &n, false).unwrap()),
            vec![("06 13 05 00 00 01 07 01 40 06".into(), true), ("06 13 05 00 00 01 07 02 40 06".into(), true)]
        );
        // explicit Apply of the edited active stage: sent
        let mut n = cur.clone();
        n.dpi[2] = 3200;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 02 80 0C".into(), true)]);
        // choosing an unknown stage together with a new value for it: allowed, the value is the user's
        let mut n = cur.clone();
        n.active_stage = 1;
        n.dpi[0] = 400;
        assert_eq!(frames(&plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 00 90 01".into(), true)]);
        // editing two stages, one of them the target of a stage switch: both sent, the chosen one last
        let mut n = cur.clone();
        n.active_stage = 5;
        n.dpi[4] = 4000;
        n.dpi[0] = 400;
        assert_eq!(
            frames(&plan(&c, &DEFAULT_DPI, &NONE, &n, false).unwrap()),
            vec![("06 13 05 00 00 01 07 00 90 01".into(), true), ("06 13 05 00 00 01 07 04 A0 0F".into(), true)]
        );
        // choosing a known stage: sent with the value we wrote
        let mut k1 = NONE;
        k1[0] = true;
        let mut dpi = DEFAULT_DPI;
        dpi[0] = 700;
        let cur = settings(&c, &shown(&dpi, &k1), false);
        let mut n = cur.clone();
        n.active_stage = 1;
        assert_eq!(frames(&plan(&c, &dpi, &k1, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 00 BC 02".into(), true)]);
        // a known stage does not make another one sendable
        n.active_stage = 2;
        assert_eq!(plan(&c, &dpi, &k1, &n, false).unwrap_err(), unknown_stage(1));
    }

    /// Session flow as apply_settings runs it: what goes out becomes known, nothing else does.
    #[test]
    fn written_stages_become_known() {
        let c = parse_cfg(&payload38()).unwrap(); // on stage 3
        let (mut dpi, mut known) = (DEFAULT_DPI, NONE);
        // user sets stage 3 (the active one) to 3200 in the window and applies
        let mut n = settings(&c, &shown(&dpi, &known), false);
        n.dpi[2] = 3200;
        for o in plan(&c, &dpi, &known, &n, false).unwrap() {
            remember(&mut dpi, &mut known, &o.frame);
        }
        assert_eq!((dpi[2], known), (3200, [false, false, true, false, false, false, false]));
        // now stage 1 can be edited: its packet, then stage 3 again so the mouse stays there
        let mut n = settings(&c, &shown(&dpi, &known), false);
        assert_eq!(n.dpi, crate::protocol::stages([0, 0, 3200, 0, 0, 0]));
        n.dpi[0] = 400;
        let out = plan(&c, &dpi, &known, &n, false).unwrap();
        assert_eq!(frames(&out), vec![("06 13 05 00 00 01 07 00 90 01".into(), true), ("06 13 05 00 00 01 07 02 80 0C".into(), true)]);
        for o in out {
            remember(&mut dpi, &mut known, &o.frame);
        }
        assert_eq!(settings(&c, &shown(&dpi, &known), false).dpi[0], 400);
        // later the tray chooses stage 1: its packet carries the value the user set
        let mut n = settings(&c, &shown(&dpi, &known), false);
        n.active_stage = 1;
        assert_eq!(frames(&plan(&c, &dpi, &known, &n, false).unwrap()), vec![("06 13 05 00 00 01 07 00 90 01".into(), true)]);
        // the tray choosing stage 2 (never set) is still refused
        n.active_stage = 2;
        assert!(plan(&c, &dpi, &known, &n, false).is_err());
        // other frames never mark a stage
        for f in [set_rate(1), set_debounce(2), set_scroll(1), set_flags(true, false), set_sleep(180), req_cfg(READ_CFG)] {
            remember(&mut dpi, &mut known, &f);
        }
        assert_eq!(known.iter().filter(|&&k| k).count(), 2);
    }

    /// Audit B (icarus 293): unknown stage values are shown as 0 (KEEP), not as the Hub's defaults; a 0 in a request
    /// keeps the stage and passes check_settings through for_check; a known stage shows its value.
    #[test]
    fn unknown_stage_values_shown_as_keep() {
        let c = parse_cfg(&payload38()).unwrap();
        let mut k = NONE;
        k[0] = true;
        let mut dpi = DEFAULT_DPI;
        dpi[0] = 700;
        assert_eq!(shown(&dpi, &k), [700, 0, 0, 0, 0, 0, 0]);
        assert_eq!(shown(&DEFAULT_DPI, &ALL), DEFAULT_DPI);
        let cur = settings(&c, &shown(&dpi, &k), false);
        assert_eq!(cur.dpi, crate::protocol::stages([700, 0, 0, 0, 0, 0]));
        assert!(check_settings(&CAPS, DPI_MAX, &cur, &cur).is_err(), "check_settings itself rejects 0");
        assert!(check_settings(&CAPS, DPI_MAX, &for_check(&cur), &cur).is_ok());
        // nothing changed (zeros kept): nothing sent
        assert!(plan(&c, &dpi, &k, &cur, false).unwrap().is_empty());
        // a 0 never goes out, even as a "change" from a known value
        let mut n = cur.clone();
        n.dpi[0] = 0;
        n.debounce_ms = 9;
        let out = plan(&c, &dpi, &k, &n, false).unwrap();
        assert!(out.iter().all(|o| o.frame[5] != S_DPI), "{:?}", frames(&out));
    }

    /// Caps DPI / debounce values pass the whitelist, the edges do not; the cable limit is exactly what plan() takes.
    #[test]
    fn caps_and_limits() {
        for v in (CAPS.dpi_min..=CAPS.dpi_max).step_by(CAPS.dpi_step as usize) {
            assert!(super::super::dpi_valid(&CAPS, CAPS.dpi_ranges, DPI_MAX, v) && allowed(&set_dpi(7, 0, v)), "DPI {v}");
        }
        for v in [0u16, 50, 150, 26100, 26050] {
            assert!(!super::super::dpi_valid(&CAPS, CAPS.dpi_ranges, DPI_MAX, v) && !allowed(&set_dpi(7, 0, v)), "DPI {v}");
        }
        for d in 0..=CAPS.debounce_max {
            assert!(allowed(&set_debounce(d)));
        }
        assert!(!allowed(&set_debounce(CAPS.debounce_max + 1)));
        assert_eq!(CAPS.max_stages as usize, STAGES);
        assert_eq!(limits(false), None);
        let lim = limits(true).unwrap();
        assert_eq!(lim.rates_hz, Some(vec![1000]));
        assert!(lim.rates_hz.unwrap().iter().all(|r| CAPS.rates_hz.contains(r)));
        // over the cable the only rate offered (1000 Hz) is what settings() shows, so plan() never refuses it
        let c = parse_cfg(&payload38()).unwrap();
        let cur = settings(&c, &DEFAULT_DPI, true);
        assert_eq!(CAPS.rates_hz[cur.rate_idx as usize - 1], 1000);
        assert!(plan(&c, &DEFAULT_DPI, &[true; STAGES], &cur, true).unwrap().is_empty());
    }

    #[test]
    fn readback_check() {
        let c = parse_cfg(&payload38()).unwrap();
        let cur = settings(&c, &DEFAULT_DPI, false);
        assert!(mismatch(&cur, &cur, false).is_empty());
        let mut want = cur.clone();
        want.active_stage = 1;
        want.extras.insert("sleep".into(), 180);
        assert_eq!(mismatch(&cur, &want, false), vec!["stage aktif", "Tidur setelah"]);
        // the rate is not checked over the cable
        want = cur.clone();
        want.rate_idx = 1;
        assert!(mismatch(&cur, &want, true).is_empty());
    }

    #[test]
    fn caps_are_safe() {
        assert!(!CAPS.rates_hz.iter().any(|&r| r > 1000));
        assert!(CAPS.buttons && CAPS.macros && CAPS.onboard.macro_whole_pool && !CAPS.verified && CAPS.settings && CAPS.battery);
        assert_eq!(CAPS.usb_ids, &[(0x7768, 0x6D34), (0x7768, 0x6434)]);
    }

    /// A mouse behind `write` / `read`: config, button table, and a log of everything but reads.
    pub struct Sim {
        table: Table,
        /// What 0x10 answers when it differs from 0x11.
        old_table: Option<Table>,
        answers_11: bool,
        /// Button writes to ignore, after letting `skip` through.
        ignore: (usize, usize),
        no_macros: bool,
        /// The config reply; empty = no answer.
        cfg: Vec<u8>,
        replies: std::collections::VecDeque<Vec<u8>>,
        log: Vec<Vec<u8>>,
    }

    impl Sim {
        pub fn write(&mut self, f: &[u8]) -> Result<(), String> {
            let reply = match f[1] {
                READ_CFG | READ_CFG_DONGLE if self.cfg.is_empty() => return Ok(()),
                READ_CFG => self.cfg.clone(),
                READ_BUTTONS => keys::table_bytes(&self.old_table.unwrap_or(self.table)).to_vec(),
                READ_BUTTONS2 if self.answers_11 => keys::table_bytes(&self.table).to_vec(),
                WRITE_BUTTONS => {
                    self.log.push(f.to_vec());
                    match &mut self.ignore {
                        (0, n @ 1..) => *n -= 1,
                        (skip, _) => {
                            *skip = skip.saturating_sub(1);
                            self.table = keys::parse_table(&f[5..]).unwrap();
                        }
                    }
                    vec![1]
                }
                MACRO if self.no_macros => return Err("putus".into()),
                MACRO => {
                    self.log.push(f.to_vec());
                    return Ok(());
                }
                _ => return Ok(()),
            };
            self.replies.push_back(frame(f[1], &reply).to_vec());
            Ok(())
        }

        pub fn read(&mut self, buf: &mut [u8]) -> usize {
            let r = self.replies.pop_front().unwrap_or_default();
            buf[..r.len()].copy_from_slice(&r);
            r.len()
        }

        fn sent(&mut self) -> Vec<Vec<u8>> {
            std::mem::take(&mut self.log)
        }
    }

    const STOCK: Table =
        [[16, 1, 0, 0], [16, 2, 0, 0], [16, 4, 0, 0], [16, 16, 0, 0], [16, 8, 0, 0], [16, 32, 0, 0], [16, 64, 0, 0], [31, 1, 0, 0]];
    const MACRO_BUTTON: Button = [0x70, 2, 1, 0];

    fn sim(name: &str) -> (Icarus, Ctx) {
        let dir = std::env::temp_dir().join(format!("wisp-icarus-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        (plug(dir, STOCK, &cx), cx)
    }

    fn plug(dir: PathBuf, table: Table, cx: &Ctx) -> Icarus {
        let sim = Sim { table, old_table: None, answers_11: true, ignore: (0, 0), no_macros: false, cfg: payload38(), replies: Default::default(), log: vec![] };
        let mut d = Icarus { sim: Some(sim), dir, ..Default::default() };
        d.read_all(cx);
        d
    }

    fn slots(presses: u8) -> Vec<Option<Macro>> {
        let key = |code, down| crate::protocol::MacroEvent { kind: crate::protocol::MacroKind::Key, code, down, delay: 20 };
        let m = Macro { name: "m".into(), events: (0..presses).flat_map(|i| [key(4 + i, true), key(4 + i, false)]).collect() };
        let mut v = vec![None; 8];
        v[2] = Some(m);
        v
    }

    fn with(i: usize, b: Button) -> [Button; 8] {
        let mut v = crate::protocol::DEFAULT_BUTTONS;
        v[i] = b;
        v
    }

    fn ops(v: &[Vec<u8>]) -> Vec<u8> {
        v.iter().map(|f| f[1]).collect()
    }

    fn backups(d: &Icarus) -> usize {
        d.dir.join("mouse-backup").read_dir().map_or(0, |r| r.count())
    }

    #[test]
    fn simulated_mouse() {
        let (mut d, cx) = sim("flow");
        macro_rules! sent { () => { d.sim.as_mut().unwrap().sent() } }
        assert_eq!(cx.state().buttons, Some(crate::protocol::DEFAULT_BUTTONS));
        assert!(sent!().is_empty(), "reading writes nothing");

        // nothing changed: nothing written, no backup
        d.apply_buttons(&cx, crate::protocol::DEFAULT_BUTTONS).unwrap();
        assert!(sent!().is_empty() && backups(&d) == 0);

        // the window's back button is the mouse's record 4
        d.apply_buttons(&cx, with(3, [0x30, 0xE9, 0, 0])).unwrap();
        let mut t = STOCK;
        t[4] = [0x30, 0xE9, 0, 0];
        assert_eq!(sent!(), [frame(WRITE_BUTTONS, &keys::table_bytes(&t)).to_vec()]);
        assert_eq!(cx.state().buttons, Some(with(3, [0x30, 0xE9, 0, 0])));
        assert_eq!(backups(&d), 1);

        // a saved macro reaches the mouse with its button: table, armed slots, pool
        d.upload_macro(&cx, &slots(2), &[]).unwrap();
        assert!(sent!().is_empty());
        d.apply_buttons(&cx, with(3, MACRO_BUTTON)).unwrap();
        let s = sent!();
        assert_eq!(ops(&s), [WRITE_BUTTONS, MACRO, MACRO]);
        assert_eq!(s[1..], keys::macro_frames(&[vec![(4, 40), (5, 10)]]).unwrap().map(|f| f.to_vec()));
        assert_eq!(cx.state().buttons, Some(with(3, MACRO_BUTTON)));
        // saving it again while it is on a button
        d.upload_macro(&cx, &slots(3), &[]).unwrap();
        assert_eq!(ops(&sent!()), [MACRO, MACRO]);
        assert_eq!(cx.state().buttons, Some(with(3, MACRO_BUTTON)));

        // after a restart the file still tells which macro is on the button, and a preset can put it back
        let table = d.sim.as_ref().unwrap().table;
        let cx2 = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let mut d = plug(d.dir.clone(), table, &cx2);
        assert_eq!(cx2.state().buttons, Some(with(3, MACRO_BUTTON)));
        d.apply_buttons(&cx2, crate::protocol::DEFAULT_BUTTONS).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().table, STOCK);
        d.sim.as_mut().unwrap().sent();
        d.apply_buttons(&cx2, with(4, MACRO_BUTTON)).unwrap();
        assert_eq!(ops(&d.sim.as_mut().unwrap().sent()), [WRITE_BUTTONS, MACRO, MACRO]);

        // without the file the macro button is unknown, not guessed
        std::fs::remove_dir_all(&d.dir).unwrap();
        let table = d.sim.as_ref().unwrap().table;
        let _ = plug(d.dir.clone(), table, &cx2);
        assert_eq!(cx2.state().buttons.unwrap()[4], [super::super::RAW_BUTTON, 0x60, 0, 1]);
    }

    /// A setting changed on the mouse since the window was filled is what a one-field change starts from.
    #[test]
    fn fresh_settings_are_the_mouses() {
        let (mut d, cx) = sim("fresh");
        let old = cx.state().settings.unwrap();
        let c = &mut d.sim.as_mut().unwrap().cfg;
        (c[C_STAGE], c[C_DEBOUNCE]) = (0, 13);
        assert_ne!((old.active_stage, old.debounce_ms), (1, 13));
        let now = d.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(now, Settings { active_stage: 1, debounce_ms: 13, ..old });
        assert_eq!(cx.state().settings, Some(now.clone()));
        // applied as it is, it writes nothing
        assert_eq!(plan(&d.read_cfg().unwrap(), &d.dpi, &d.known, &now, d.wired).unwrap(), []);
        // no answer: no made-up values, the window keeps what it had
        d.sim.as_mut().unwrap().cfg.clear();
        assert!(d.fresh_settings(&cx).is_err());
        assert_eq!(cx.state().settings, Some(now));
    }

    #[test]
    fn failed_button_writes_are_undone() {
        // the mouse ignores the write
        let (mut d, cx) = sim("ignored");
        d.sim.as_mut().unwrap().ignore = (0, 1);
        assert!(d.apply_buttons(&cx, with(1, [0, 0, 0, 0])).unwrap_err().contains("read-back"));
        let s = d.sim.as_mut().unwrap();
        assert_eq!((ops(&s.sent()), s.table), (vec![WRITE_BUTTONS; 2], STOCK));
        assert_eq!(cx.state().buttons, Some(crate::protocol::DEFAULT_BUTTONS));
        assert!(d.table.is_none());

        // the macros do not go out: the old table is back and the pool counts as unknown
        d.upload_macro(&cx, &slots(1), &[]).unwrap();
        d.sim.as_mut().unwrap().no_macros = true;
        assert!(d.apply_buttons(&cx, with(1, MACRO_BUTTON)).is_err());
        assert_eq!(d.sim.as_ref().unwrap().table, STOCK);
        assert!(d.store().bound.is_empty() && d.store().saved[2].is_some());
        let _ = std::fs::remove_dir_all(&d.dir);

        // no backup file, no write
        let (mut d, cx) = sim("nobackup");
        std::fs::write(&d.dir, "a file where the folder should be").unwrap();
        assert!(d.apply_buttons(&cx, with(1, [0, 0, 0, 0])).unwrap_err().contains("cadangan"));
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        let _ = std::fs::remove_file(&d.dir);
    }

    #[test]
    fn a_table_the_user_did_not_see_is_not_overwritten() {
        let (mut d, cx) = sim("stale");
        d.sim.as_mut().unwrap().table[1] = [0x30, 0xE2, 0, 0];
        assert_eq!(d.apply_buttons(&cx, with(2, [0, 0, 0, 0])), Err(STALE.into()));
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        assert_eq!(cx.state().buttons, Some(with(1, [0x30, 0xE2, 0, 0])));

        // 0x11 wins over 0x10, and once it answered its silence is an error instead of the other table
        d.sim.as_mut().unwrap().old_table = Some(STOCK);
        d.read_all(&cx);
        assert_eq!(cx.state().buttons, Some(with(1, [0x30, 0xE2, 0, 0])));
        d.sim.as_mut().unwrap().answers_11 = false;
        d.read_all(&cx);
        assert_eq!(cx.state().buttons, None);
        assert!(d.apply_buttons(&cx, crate::protocol::DEFAULT_BUTTONS).is_err());
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        // a mouse that never answers 0x11 uses 0x10
        d.buttons2 = None;
        d.read_all(&cx);
        assert_eq!(cx.state().buttons, Some(crate::protocol::DEFAULT_BUTTONS));
    }

    #[test]
    fn button_tables_pass_only_against_the_one_just_read() {
        let (mut d, _) = sim("whitelist");
        let mut t = STOCK;
        t[1] = [0; 4];
        let f = frame(WRITE_BUTTONS, &keys::table_bytes(&t));
        assert!(!d.may_send(&f), "no table read yet");
        d.table = Some(STOCK);
        assert!(d.may_send(&f) && d.may_send(&frame(WRITE_BUTTONS, &keys::table_bytes(&STOCK))));
        for (at, v) in [(0, 7), (2, 31), (4, 1), (5, 0), (37, 1), (63, 1)] {
            let mut bad = f;
            bad[at] = v;
            assert!(!d.may_send(&bad), "byte {at}");
        }
        assert!(!d.may_send(&f[..40]));
    }
}
