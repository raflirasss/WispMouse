//! Rexus Daxa Air wireless mice (VID 0x25A7, PID 0xFA7B / 0xFA7C), configured by the generic OEM app `OemDrv.exe`
//! (appdir "JM03", mutex `MUTEX_JM_WIRELESS`), the same app family as the Inno X1 (`inno.rs`).
//!
//! Proven only from the official Rexus installers on rexus.id/pages/driver (Inno Setup, unpacked statically, never
//! installed or run; disassembled with dumpbin and decompiled with REA / Ghidra 12.2). Not tested on a real mouse, so
//! every model is `verified: false`. Evidence per item (with REA Evidence IDs): docs/rexus-protocol.md.
//!
//! - transport: FEATURE report 8 (17 bytes) on usage page 0xFF02 / usage 2, answers and events as INPUT report 9
//!   (17 bytes) on 0xFF01 / usage 0; frame `08 cmd 00 addrHi addrLo len data[10] ck`, ck = 0x55 - sum. The frame
//!   builders are reused from `compx_brands` (as `inno.rs` does).
//! - the model: CheckPsd (01) answers CID / MID; every model's Cfg.ini `[DEV_1]` (and its skin folder) gives the table.
//!   A mouse that answers another CID / MID is left to the other drivers (an Inno X1 on the same PIDs, or the other
//!   Rexus group).
//! - settings: a flash image, every value a pair `[v, 0x55 - v]`, written one field (or one DPI record) per frame, like
//!   the app. The map, polling codes, sleep list and light bytes are the Inno X1's (verified again in these builds).
//! - DPI records `[x, y, flags, check]`: PAW3395 through `compx_brands::Sensor::P3395` (as `inno.rs`), PAW3370 with
//!   the app's own encoder (0x40B960 in the Daxa Air IV build): up to 10000 code = dpi / 50 - 1, flags 0; up to 19000
//!   code = dpi / 100 - 1, flags 0x22 (`DPIRANGE=50,10000,50,10100,19000,100` in every PAW3370 Cfg.ini).
//!
//! - buttons and macros: the Inno X1 layout and codes (`inno_keys`), decompiled the same in the Air IV and Gen2 builds:
//!   records 0x60 + 4n (`0x449000`), key codes `0x40EE60`, shortcut blocks 0x100 + 0x20n (`0x40F100`), macro blocks
//!   0x300 + 0x180n (`0x40F630`, 70 events). Every Rexus Cfg.ini has `KM=12`: six buttons, as on the Inno X1.
//!
//! Sent: CheckPsd, GetConnectStatus, GetBattery, GetCurProfile / SetCurProfile (4 profiles), flash reads of the image
//! and of the button blocks, flash writes of the fields, buttons and macros below with values the app offers. Never:
//! factory reset (09), driver status (02), the unknown query 0F, pairing, firmware, the main / logo light areas (0x54,
//! 0x58, 0xA0: not decoded), motion sync (0xAB: hidden by every Rexus Cfg.ini), 2000+ Hz.

use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::compx_brands::{req_battery, req_online, req_read, req_write, Sensor, LEN, RID};
use super::inno::{backup_failed, hex_text, parse_battery, req_check_psd, save_backup};
use super::inno_keys as keys;
use super::{check_settings, Caps, Connect, Ctx, Driver, DpiRange, Extra, Lighting, Onboard, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

const VID: u16 = 0x25A7;
/// Cfg.ini `PID` and `PID2` (the app treats both the same; which one is the dongle is not proven).
const PIDS: [u16; 2] = [0xFA7B, 0xFA7C];
const USB_IDS: [(u16, u16); 2] = [(VID, PIDS[0]), (VID, PIDS[1])];
const CMD_PAGE: u16 = 0xFF02;
const CMD_USAGE: u16 = 2;
const NOTE_PAGE: u16 = 0xFF01;
const NOTE_USAGE: u16 = 0;
const REPLY_ID: u8 = 9;

const CHECK_PSD: u8 = 0x01;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Status event: byte 6 bit 0 = DPI stage, bit 1 = polling, bit 2 = profile.
const STATUS: u8 = 0x0A;
const PROFILE_READ: u8 = 0x0E;
const PROFILE_SET: u8 = 0x10;
const PROFILES: u8 = 4;
const CHANGED: u8 = 0x07;
/// Status bit 6: only triggers a battery read (meaning not proven, as in `inno.rs`).
const BATTERY_EVENT: u8 = 0x40;

const CHUNK: usize = 10;
/// The app reads the image 0..189 in 10-byte pieces ("GetProfile (0x00~0x0B)" .. "(0xA9~0xB4)").
const IMAGE: usize = 190;
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
const FRESH_TTL: Duration = Duration::from_secs(2);
const RESYNC_EVERY: Duration = Duration::from_secs(10);

const A_RATE: usize = 0;
const A_COUNT: usize = 2;
const A_STAGE: usize = 4;
const A_LOD: usize = 0x0A;
const A_DPI: usize = 0x0C;
/// DPI light: stage colours `[r, g, b, check]` from 0x2C, effect / brightness / speed pairs from 0x4C.
const A_COLOR: usize = 0x2C;
const A_EFFECT: usize = 0x4C;
const A_DEBOUNCE: usize = 0xA9;
const A_SLEEP: usize = 0xAD;
const A_ANGLE_SNAP: usize = 0xAF;
const A_RIPPLE: usize = 0xB1;
const A_LIGHT_MOVING: usize = 0xB3;

const SLOTS: usize = 8;
/// Cfg.ini `DM` default 6 (no Rexus Cfg.ini sets it).
const SHOWN: usize = 6;
const KEEP: u8 = 0;
const KEEP_DPI: u16 = 0;
/// `DebounceRange` default 0x1E00 (0..30); the Daxa Air IV build's spinner stops at 30 too.
const DEBOUNCE_MAX: u8 = 30;
const SPEED_MAX: u8 = 5;

const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const UNKNOWN_MODEL: &str = "model mouse belum dikenali";

/// Sleep in seconds / 10: the app's list 10, 30, 60, 300 ... 2400 s (same in both builds).
const SLEEP: &[(u16, &str)] = &[
    (1, "10 dtk"),
    (3, "30 dtk"),
    (6, "1 mnt"),
    (30, "5 mnt"),
    (60, "10 mnt"),
    (90, "15 mnt"),
    (120, "20 mnt"),
    (150, "25 mnt"),
    (180, "30 mnt"),
    (210, "35 mnt"),
    (240, "40 mnt"),
];
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];

static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
    Extra { key: "light_off_moving", label: "Lampu mati saat bergerak", options: TOGGLE },
];
const EXTRA_ADDR: [(&str, usize); 5] =
    [("lod", A_LOD), ("angle_snap", A_ANGLE_SNAP), ("ripple", A_RIPPLE), ("sleep", A_SLEEP), ("light_off_moving", A_LIGHT_MOVING)];

/// Every (address, length) of a setting field we may write, one frame each.
const FIELDS: [(usize, usize); 15] = [
    (A_RATE, 2),
    (A_COUNT, 2),
    (A_STAGE, 2),
    (A_LOD, 2),
    (A_DPI, 4),
    (A_DPI + 4, 4),
    (A_DPI + 8, 4),
    (A_DPI + 12, 4),
    (A_DPI + 16, 4),
    (A_DPI + 20, 4),
    (A_DEBOUNCE, 2),
    (A_SLEEP, 2),
    (A_ANGLE_SNAP, 2),
    (A_RIPPLE, 2),
    (A_LIGHT_MOVING, 2),
];

/// DPI codec of a model group.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    P3370,
    P3395,
}

/// One driver instance: the models (CID, MID, name) of one sensor class.
pub struct Group {
    pub caps: &'static Caps,
    pub kind: Kind,
    pub models: &'static [(u8, u8, &'static str)],
}

impl Group {
    fn model(&self, id: (u8, u8)) -> Option<&'static str> {
        self.models.iter().find(|&&(c, m, _)| (c, m) == id).map(|&(_, _, n)| n)
    }

    fn encode(&self, dpi: u16) -> Option<[u8; 4]> {
        match self.kind {
            Kind::P3370 => encode_3370(dpi),
            Kind::P3395 => ((P3395_MIN..=P3395_MAX).contains(&dpi) && dpi % 50 == 0).then(|| Sensor::P3395.encode_dpi(dpi)),
        }
    }

    /// DPI of a record, only when it is one we would write ourselves (so it can be written back as it was).
    fn decode(&self, r: &[u8]) -> Option<u16> {
        let dpi = match self.kind {
            Kind::P3370 => decode_3370(r)?,
            Kind::P3395 => Sensor::P3395.decode_dpi(r)?,
        };
        (self.encode(dpi)?[..] == r[..4]).then_some(dpi)
    }
}

/// PAW3395: 100 (the reused encoder's floor; the app's table starts at 50) .. 26000 (Cfg.ini `Sensor3395Max=26000`).
const P3395_MIN: u16 = 100;
const P3395_MAX: u16 = 26000;
/// PAW3370: Cfg.ini `DPIRANGE=50,10000,50,10100,19000,100`.
static RANGES_3370: [DpiRange; 2] = [DpiRange { min: 50, max: 10000, step: 50 }, DpiRange { min: 10100, max: 19000, step: 100 }];

const LIGHTING: Lighting = Lighting {
    stage_colors: true,
    // Cfg.ini LEDParam=3,10,...: three effects (off, steady, breathing), ten brightness levels; speed 1..5
    effects: &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")],
    brightness: (1, 10),
    speed: (1, SPEED_MAX),
};

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], dpi: (u16, u16), ranges: &'static [DpiRange]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: 50,
        // polling writer (0x449140 in the Daxa Air IV build): 1000/500/250/125 Hz only
        rates_hz: &[125, 250, 500, 1000],
        debounce_max: DEBOUNCE_MAX,
        debounce_opts: &[],
        dpi_ranges: ranges,
        max_stages: SHOWN as u8,
        scroll_reverse: false,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        battery: true,
        extras: &EXTRAS,
        reset: false,
        onboard: Onboard {
            lighting: Some(LIGHTING),
            // the left button stays as it is (`inno_keys` never writes key 0); the wheel is not in the key list
            remappable: &[1, 2, 3, 4, 5],
            button_actions: keys::ACTIONS,
            macro_slots: keys::KEY_COUNT as u8,
            macro_min_events: 2,
            macro_max_events: keys::MACRO_MAX_EVENTS as u8,
            macro_max_delay: u16::MAX,
            macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, keys::MACRO_MODE_ANY],
            macro_max_count: keys::REPEAT_MAX,
            macro_readable: true,
            macro_slot_is_button: true,
            combo_max_keys: 3,
            // the list "1..DM" on the app's DPI page
            stages_editable: true,
            profiles: PROFILES,
            ..super::NO_ONBOARD
        },
        official_app: Some("Rexus"),
        official_msg: "App resmi mouse sedang terbuka",
        // every Rexus Daxa Air installer puts {app}\OemDrv.exe on the PC
        official_exe: Some("OemDrv.exe"),
        usb_ids: &USB_IDS,
    }
}

const MODELS_3370: &[(u8, u8, &str)] = &[
    (0x09, 0x01, "Rexus Daxa Air II Wireless"),
    (0x09, 0x02, "Rexus Daxa Air II / Air III Wireless"),
    (0x09, 0x03, "Rexus Daxa Air IV Wireless"),
];
const MODELS_3395: &[(u8, u8, &str)] = &[(0x09, 0x04, "Rexus Daxa Air Mini Wireless"), (0x09, 0x05, "Rexus Daxa Air IV Gen 2")];

pub static CAPS_3370: Caps = caps(
    "rexus-3370",
    "Rexus Daxa Air (PAW3370)",
    &["Rexus Daxa Air II Wireless", "Rexus Daxa Air III Wireless", "Rexus Daxa Air IV Wireless"],
    (50, 19000),
    &RANGES_3370,
);
pub static CAPS_3395: Caps = caps("rexus-3395", "Rexus Daxa Air (PAW3395)", &["Rexus Daxa Air Mini Wireless", "Rexus Daxa Air IV Gen 2"], (P3395_MIN, P3395_MAX), &[]);

pub static REXUS_3370: Group = Group { caps: &CAPS_3370, kind: Kind::P3370, models: MODELS_3370 };
pub static REXUS_3395: Group = Group { caps: &CAPS_3395, kind: Kind::P3395, models: MODELS_3395 };

// ---------- frames ----------

fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

fn req_profile() -> [u8; LEN] {
    let mut f = req_online();
    f[1] = PROFILE_READ;
    f[16] = check(&f[..16]);
    f
}

/// SetCurProfile (0x4486F0 in the Daxa Air IV build): `10 00 00 00 01 p`, p = 0..3. `n` is 1-based.
fn req_set_profile(n: u8) -> [u8; LEN] {
    let mut f = req_online();
    f[1] = PROFILE_SET;
    f[5] = 1;
    f[6] = n - 1;
    f[16] = check(&f[..16]);
    f
}

/// PAW3370 record (app 0x40B960 + writer 0x448F5D): `[code, code, m << 4 | m, check]`.
pub fn encode_3370(dpi: u16) -> Option<[u8; 4]> {
    let (code, m) = if (50..=10000).contains(&dpi) && dpi % 50 == 0 {
        (dpi / 50 - 1, 0u8)
    } else if (10100..=19000).contains(&dpi) && dpi % 100 == 0 {
        (dpi / 100 - 1, 2u8)
    } else {
        return None;
    };
    let (c, flags) = (code as u8, m << 4 | m);
    Some([c, c, flags, check(&[c, c, flags])])
}

/// PAW3370 reader (app 0x40BAD6): unit 100 when bit 1 of the flags is set, else 50; bit 0 doubles it.
pub fn decode_3370(r: &[u8]) -> Option<u16> {
    let r = r.get(..4)?;
    if r[3] != check(&r[..3]) {
        return None;
    }
    let m = r[2] & 0x0F;
    let unit = if m & 2 != 0 { 100 } else { 50 };
    let dpi = (r[0] as u32 + 1) * unit * if m & 1 != 0 { 2 } else { 1 };
    u16::try_from(dpi).ok()
}

/// Flash the driver reads: the settings image and the blocks of the six keys (shortcuts, macros).
fn readable(addr: usize, len: usize) -> bool {
    let inside = |from: usize, to: usize| from <= addr && addr + len <= to;
    inside(0, IMAGE)
        || inside(keys::shortcut_addr(0), keys::shortcut_addr(keys::KEY_COUNT))
        || inside(keys::macro_addr(0), keys::macro_addr(keys::KEY_COUNT))
}

fn pair(img: &[u8], a: usize) -> Option<u8> {
    let p = img.get(a..a + 2)?;
    (p[1] == check(&p[..1])).then_some(p[0])
}

fn put_pair(img: &mut [u8], a: usize, v: u8) {
    img[a] = v;
    img[a + 1] = check(&[v]);
}

fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.len() >= LEN && r[0] == REPLY_ID && r[1] == cmd
}

/// Polling code (1000 Hz = 1, 500 = 2, 250 = 4, 125 = 8) -> 1-based index into `rates_hz`.
fn rate_idx(code: u8) -> Option<u8> {
    match code {
        8 => Some(1),
        4 => Some(2),
        2 => Some(3),
        1 => Some(4),
        _ => None,
    }
}

fn extra_valid(key: &str, v: u8) -> bool {
    EXTRAS.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
}

/// A DPI light write the app makes: one stage colour, "off" (effect pair alone) or effect + brightness + speed.
fn light_ok(addr: usize, d: &[u8]) -> bool {
    if (A_COLOR..A_COLOR + 4 * SHOWN).contains(&addr) {
        return (addr - A_COLOR) % 4 == 0 && d.len() == 4 && d[3] == check(&d[..3]);
    }
    if addr == A_EFFECT {
        let v = |i: usize| pair(d, 2 * i);
        return match d.len() {
            2 => v(0) == Some(0),
            6 => matches!(v(0), Some(1..=2)) && v(1).is_some() && matches!(v(2), Some(1..=SPEED_MAX)),
            _ => false,
        };
    }
    false
}

impl Group {
    fn field_ok(&self, addr: usize, v: &[u8]) -> bool {
        if v.len() == 4 {
            return self.decode(v).is_some();
        }
        if v.len() != 2 || v[1] != check(&v[..1]) {
            return false;
        }
        let x = v[0];
        match addr {
            A_RATE => rate_idx(x).is_some(),
            A_COUNT => (1..=SHOWN as u8).contains(&x),
            A_STAGE => (x as usize) < SHOWN,
            A_DEBOUNCE => x <= DEBOUNCE_MAX,
            _ => EXTRA_ADDR.iter().find(|(_, a)| *a == addr).is_some_and(|(k, _)| extra_valid(k, x)),
        }
    }

    /// The only frames this driver sends, checked right before each one.
    pub fn allowed(&self, f: &[u8; LEN]) -> bool {
        if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) {
            return false;
        }
        let addr = (f[3] as usize) << 8 | f[4] as usize;
        let len = f[5] as usize;
        let d = &f[6..16];
        let zero_from = |i: usize| d[i.min(d.len())..].iter().all(|&b| b == 0);
        match f[1] {
            ONLINE | BATTERY | PROFILE_READ => addr == 0 && len == 0 && zero_from(0),
            PROFILE_SET => addr == 0 && len == 1 && d[0] < PROFILES && zero_from(1),
            CHECK_PSD => addr == 0 && len == 8 && d[..4].iter().all(|b| (1..=100).contains(b)) && zero_from(4),
            FLASH_READ => (1..=CHUNK).contains(&len) && readable(addr, len) && zero_from(0),
            FLASH_WRITE => {
                len <= CHUNK
                    && zero_from(len)
                    && (FIELDS.contains(&(addr, len)) && self.field_ok(addr, &d[..len])
                        || light_ok(addr, &d[..len])
                        || keys::write_allowed(addr, &d[..len]))
            }
            _ => false,
        }
    }

    /// Settings shown in the window; what cannot be shown is KEEP (0).
    pub fn parse(&self, img: &[u8]) -> Settings {
        let count = pair(img, A_COUNT).filter(|c| (1..=SLOTS as u8).contains(c)).unwrap_or(SHOWN as u8);
        let dpi_count = count.min(SHOWN as u8);
        let mut dpi = [KEEP_DPI; crate::protocol::STAGES];
        for (n, d) in dpi.iter_mut().enumerate().take(SHOWN) {
            let a = A_DPI + 4 * n;
            *d = img.get(a..a + 4).and_then(|r| self.decode(r)).unwrap_or(KEEP_DPI);
        }
        let extras = EXTRA_ADDR
            .iter()
            .filter_map(|&(k, a)| pair(img, a).filter(|&v| extra_valid(k, v)).map(|v| (k.to_string(), v as u16)))
            .collect();
        Settings {
            rate_idx: pair(img, A_RATE).and_then(rate_idx).unwrap_or(KEEP),
            dpi_count,
            active_stage: pair(img, A_STAGE).filter(|&v| v < dpi_count).map_or(KEEP, |v| v + 1),
            dpi,
            scroll_reversed: false,
            // the Cfg.ini default (4 on the PAW3370 models, 8 on the PAW3395 ones) is not a stored value: an invalid
            // byte shows 0 and is only written when the user picks a value
            debounce_ms: pair(img, A_DEBOUNCE).filter(|&v| v <= DEBOUNCE_MAX).unwrap_or(0),
            extras,
        }
    }

    /// `img` with `new` written in; only fields that differ from what `img` holds change. KEEP keeps a field.
    pub fn patch(&self, img: &[u8], new: &Settings) -> Result<Vec<u8>, String> {
        if img.len() != IMAGE {
            return Err("data setting dari mouse tidak lengkap".into());
        }
        let cur = self.parse(img);
        let mut out = img.to_vec();
        for n in 0..SHOWN {
            let d = new.dpi[n];
            if d == KEEP_DPI || d == cur.dpi[n] {
                continue;
            }
            let rec = self.encode(d).ok_or_else(|| format!("DPI {d} tidak didukung mouse ini"))?;
            let a = A_DPI + 4 * n;
            out[a..a + 4].copy_from_slice(&rec);
        }
        if new.debounce_ms != cur.debounce_ms {
            if new.debounce_ms > DEBOUNCE_MAX {
                return Err(format!("debounce maksimal {DEBOUNCE_MAX} ms"));
            }
            put_pair(&mut out, A_DEBOUNCE, new.debounce_ms);
        }
        for &(k, a) in &EXTRA_ADDR {
            if let Some(&v) = new.extras.get(k) {
                if cur.extras.get(k) != Some(&v) {
                    let Some(b) = u8::try_from(v).ok().filter(|&b| extra_valid(k, b)) else {
                        return Err(format!("nilai {v} tidak valid untuk {k}"));
                    };
                    put_pair(&mut out, a, b);
                }
            }
        }
        if new.rate_idx != KEEP {
            let hz = *self.caps.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            let code = (1000 / hz) as u8;
            if pair(img, A_RATE) != Some(code) {
                put_pair(&mut out, A_RATE, code);
            }
        }
        if new.dpi_count != cur.dpi_count {
            if !(1..=SHOWN as u8).contains(&new.dpi_count) {
                return Err(format!("jumlah stage DPI harus 1..{SHOWN}"));
            }
            put_pair(&mut out, A_COUNT, new.dpi_count);
            if pair(img, A_STAGE).is_some_and(|v| v >= new.dpi_count) {
                put_pair(&mut out, A_STAGE, new.dpi_count - 1);
            }
        }
        if new.active_stage != KEEP {
            if !(1..=new.dpi_count).contains(&new.active_stage) {
                return Err(format!("stage aktif harus 1..{}", new.dpi_count));
            }
            if pair(img, A_STAGE) != Some(new.active_stage - 1) {
                put_pair(&mut out, A_STAGE, new.active_stage - 1);
            }
        }
        if diff(img, &out).iter().any(|(a, b)| !self.allowed(&req_write(*a, b))) {
            return Err("data setting dari mouse tidak valid (coba lagi)".into());
        }
        Ok(out)
    }
}

/// The changed setting fields as (address, new bytes), one write each, in address order.
pub fn diff(old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
    FIELDS
        .iter()
        .filter_map(|&(a, n)| {
            let v = new.get(a..a + n)?;
            (old.get(a..a + n) != Some(v)).then(|| (a, v.to_vec()))
        })
        .collect()
}

/// For `check_settings`: KEEP fields get a stand-in that passes (`patch` checks what it writes).
fn for_check(new: &Settings, caps: &Caps) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut() {
        if *d == KEEP_DPI {
            *d = caps.dpi_min;
        }
    }
    s
}

/// The six buttons in the window's eight slots; the wheel is not configurable here, so it shows the stock layout.
fn all_slots(b: &[Button; keys::KEY_COUNT]) -> [Button; 8] {
    std::array::from_fn(|i| b.get(i).copied().unwrap_or(DEFAULT_BUTTONS[i]))
}

fn patched(img: &[u8], writes: &[(usize, Vec<u8>)]) -> Vec<u8> {
    let mut out = img.to_vec();
    for (a, d) in writes {
        out[*a..a + d.len()].copy_from_slice(d);
    }
    out
}

fn held(img: &[u8], writes: &[(usize, Vec<u8>)]) -> Vec<(usize, Vec<u8>)> {
    writes.iter().filter_map(|(a, d)| img.get(*a..a + d.len()).map(|b| (*a, b.to_vec()))).collect()
}

fn forget(s: &mut crate::device::State) {
    s.settings = None;
    s.buttons = None;
    s.light = None;
    s.profile = None;
    s.firmware = None;
}

// ---------- driver ----------

pub struct Rexus {
    group: &'static Group,
    cmd: Option<hid::Device>,
    note: Option<hid::Device>,
    present: Vec<(u16, u16)>,
    /// CID / MID of the opened mouse (always one of the group's models while open).
    ident: Option<(u8, u8)>,
    status: u8,
    fresh: Option<(Vec<u8>, Instant)>,
    resync: Option<Instant>,
    seed: u32,
    /// The button records State was last decoded from (empty = decode again).
    keys: Vec<u8>,
    /// (macros, profile) saved by `backup` since the mouse was opened.
    saved: Vec<(bool, Option<u8>)>,
    /// The one frame outside the whitelist that may go out now: bytes a failed write replaced, put back as read.
    undo_frame: Option<[u8; LEN]>,
    /// The last battery answer, for the report.
    bat_raw: Option<super::BatteryRaw>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Rexus {
    pub fn new(group: &'static Group) -> Self {
        Rexus {
            group,
            cmd: None,
            note: None,
            present: Vec::new(),
            ident: None,
            status: 0,
            fresh: None,
            resync: None,
            seed: 0,
            keys: Vec::new(),
            saved: Vec::new(),
            undo_frame: None,
            bat_raw: None,
            #[cfg(test)]
            sim: None,
        }
    }

    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        USB_IDS.iter().copied().filter(|id| ids.contains(id)).collect()
    }

    fn challenge(&mut self) -> [u8; 4] {
        let t = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let mut x = self.seed ^ t ^ 0x9E37_79B9;
        let mut out = [0u8; 4];
        for b in out.iter_mut() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            *b = (x % 100) as u8 + 1;
        }
        self.seed = x;
        out
    }

    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        self.xfer_with(f, FULL)
    }

    /// Sends one whitelisted frame (feature report 8) and waits for its answer (input report 9, same cmd).
    fn xfer_with(&mut self, f: &[u8; LEN], (tries, ms): (u32, u64)) -> Result<[u8; LEN], String> {
        if !self.group.allowed(f) && self.undo_frame.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.group.caps.name));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        let Rexus { cmd, note, status, .. } = self;
        let (Some(cmd), Some(note)) = (cmd.as_mut(), note.as_mut()) else { return Err("device belum dibuka".into()) };
        let mut buf = [0u8; 65];
        for _ in 0..64 {
            let n = note.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if is_reply(&buf[..n], STATUS) {
                *status |= buf[6];
            }
        }
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            sleep(Duration::from_millis(8));
            cmd.set_feature(RID, &f[1..])?;
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = note.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                if is_reply(r, f[1]) {
                    if r[2] != 0 {
                        return Err(format!("mouse menolak perintah (status {:02X})", r[2]));
                    }
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&r[..LEN]);
                    return Ok(out);
                }
                if is_reply(r, STATUS) {
                    *status |= r[6];
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn online(&mut self, t: (u32, u64)) -> bool {
        self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] != 0)
    }

    fn identify(&mut self, t: (u32, u64)) -> Option<(u8, u8)> {
        let c = self.challenge();
        self.xfer_with(&req_check_psd(c), t).ok().map(|r| (r[10], r[11])).filter(|&id| id != (0, 0))
    }

    fn model(&self) -> Option<&'static str> {
        self.ident.and_then(|id| self.group.model(id))
    }

    /// The answering mouse is still the opened one; another one releases the device.
    fn same_mouse(&mut self, t: (u32, u64)) -> Result<(), String> {
        let id = self.identify(t).ok_or("mouse tidak menjawab")?;
        if Some(id) != self.ident || self.group.model(id).is_none() {
            self.release();
            return Err(UNKNOWN_MODEL.into());
        }
        Ok(())
    }

    fn read_image_with(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let mut img = vec![0u8; IMAGE];
        for a in (0..IMAGE).step_by(CHUNK) {
            let len = CHUNK.min(IMAGE - a);
            let r = self.xfer_with(&req_read(a, len), t)?;
            img[a..a + len].copy_from_slice(&r[6..6 + len]);
            sleep(Duration::from_millis(5));
        }
        Ok(img)
    }

    fn read_for_state(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let bits = self.status & CHANGED;
        self.status &= !CHANGED;
        let r = self.read_image_with(t);
        if r.is_err() {
            self.status |= bits;
        }
        r
    }

    fn stale(&self) -> bool {
        self.resync.is_some() || self.status & CHANGED != 0
    }

    fn catch_up(&mut self, cx: &Ctx) -> String {
        let img = match self.read_for_state(FULL) {
            Ok(i) => i,
            Err(e) => return format!("baca setting gagal: {e}"),
        };
        self.publish(cx, &img, Event::Changed);
        STALE.into()
    }

    /// State from a fresh image; nothing is pending any more, unless the buttons could not be decoded.
    fn publish(&mut self, cx: &Ctx, img: &[u8], ev: Event) {
        self.resync = None;
        let (set, light, buttons) = (self.group.parse(img), keys::parse_light(img), self.sync_buttons(img));
        cx.update_event(
            |st| {
                st.settings = Some(set);
                st.light = Some(light);
                if buttons.is_some() {
                    st.buttons = buttons;
                }
                st.responding = true;
            },
            ev,
        );
    }

    /// Bytes at `addr` in the official app's 10-byte pieces, counted from the start of the block.
    fn read_flash(&mut self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let n = CHUNK.min(len - out.len());
            let r = self.xfer(&req_read(addr + out.len(), n))?;
            out.extend_from_slice(&r[6..6 + n]);
        }
        Ok(out)
    }

    /// The shortcut blocks of the keys whose record points at one.
    fn read_shortcuts(&mut self, records: &[u8]) -> Result<[Vec<u8>; keys::KEY_COUNT], String> {
        let mut out: [Vec<u8>; keys::KEY_COUNT] = Default::default();
        for k in keys::needs_shortcut(records) {
            out[k] = self.read_flash(keys::shortcut_addr(k), keys::SHORTCUT_LEN)?;
        }
        Ok(out)
    }

    /// Buttons from the image, when the records changed since they were last decoded (None = State has them). A
    /// shortcut that cannot be read makes a re-read pending.
    fn sync_buttons(&mut self, img: &[u8]) -> Option<[Button; 8]> {
        let records = img.get(keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN)?.to_vec();
        if records == self.keys {
            return None;
        }
        let Ok(shortcuts) = self.read_shortcuts(&records) else {
            self.keys.clear();
            self.resync = Some(Instant::now() + RESYNC_EVERY);
            return None;
        };
        let b = all_slots(&keys::decode_buttons(&records, &shortcuts));
        self.keys = records;
        Some(b)
    }

    /// The written pieces, read back.
    fn verify(&mut self, writes: &[(usize, Vec<u8>)]) -> Result<(), String> {
        for (a, d) in writes {
            if self.read_flash(*a, d.len()).map_err(|e| format!("read-back gagal: {e}"))? != *d {
                return Err("read-back tidak cocok dengan yang ditulis".into());
            }
        }
        Ok(())
    }

    /// The whole macro block in `slot` (its 32-byte head when it holds none).
    fn read_macro(&mut self, slot: usize) -> Result<Vec<u8>, String> {
        let head = self.read_flash(keys::macro_addr(slot), keys::MACRO_HEAD)?;
        match keys::macro_read_len(&head) {
            0 => Ok(head),
            len => self.read_flash(keys::macro_addr(slot), len),
        }
    }

    fn read_profile(&mut self, t: (u32, u64)) -> Option<u8> {
        let r = self.xfer_with(&req_profile(), t).ok()?;
        (r[6] < PROFILES).then_some(r[6] + 1)
    }

    fn ready(&mut self, cx: &Ctx) -> Result<(), String> {
        if self.model().is_none() {
            return Err(UNKNOWN_MODEL.into());
        }
        self.same_mouse(FULL)?;
        let shown = cx.state().profile;
        match self.read_profile(if shown.is_some() { FULL } else { QUICK }) {
            Some(p) if Some(p) != shown => {
                self.read_all(cx);
                Err(OTHER_PROFILE.into())
            }
            None if shown.is_some() => Err("mouse tidak menjawab".into()),
            _ => Ok(()),
        }
    }

    /// Two reads (or one plus a `fresh_settings` read) must agree before anything built from them is written.
    fn image_to_change(&mut self, cx: &Ctx, fresh: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
        self.ready(cx)?;
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        let failed = |e: String| format!("baca setting gagal: {e}");
        let img = self.read_image_with(FULL).map_err(failed)?;
        let again = match fresh {
            Some(i) => i,
            None => self.read_image_with(FULL).map_err(failed)?,
        };
        if self.stale() {
            return Err(self.catch_up(cx));
        }
        if again != img {
            return Err("setting mouse berubah saat dibaca (app resmi terbuka?), coba lagi".into());
        }
        Ok(img)
    }

    fn write_pieces(&mut self, writes: &[(usize, Vec<u8>)]) -> Result<(), String> {
        for (a, d) in writes {
            if let Err(e) = self.xfer(&req_write(*a, d)) {
                self.resync = Some(Instant::now());
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// Writes fields, reads the image back into State and compares.
    fn write_image(&mut self, cx: &Ctx, img: &[u8], writes: &[(usize, Vec<u8>)]) -> Result<(), String> {
        self.write_pieces(writes)?;
        let after = self.read_for_state(FULL).map_err(|e| {
            self.resync = Some(Instant::now());
            format!("read-back gagal: {e}")
        })?;
        self.publish(cx, &after, Event::Changed);
        cx.update(|s| s.error = None);
        if after == patched(img, writes) {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }

    /// After a failed change: every piece gets back the bytes it held, last one first (best effort).
    fn roll_back(&mut self, old: Vec<(usize, Vec<u8>)>) {
        self.resync = Some(Instant::now());
        for (a, d) in old.into_iter().rev() {
            let f = req_write(a, &d);
            self.undo_frame = Some(f);
            let ok = self.xfer(&f).is_ok();
            self.undo_frame = None;
            if !ok {
                return;
            }
            sleep(Duration::from_millis(10));
        }
    }

    /// Saves what the mouse holds before its light and buttons (`macros` false) or macros (true) are changed for the
    /// first time since it was opened, per profile. No copy, no write.
    fn backup(&mut self, cx: &Ctx, macros: bool) -> Result<(), String> {
        let shown = cx.state().profile;
        if self.saved.contains(&(macros, shown)) {
            return Ok(());
        }
        let mut areas = Vec::new();
        if macros {
            areas.extend((0..keys::KEY_COUNT).map(|k| (keys::macro_addr(k), keys::MACRO_LEN)));
        } else {
            areas.push((0, IMAGE));
            areas.extend((0..keys::KEY_COUNT).map(|k| (keys::shortcut_addr(k), 0x20)));
        }
        let mut flash = serde_json::Map::new();
        for (a, n) in areas {
            let b = self.read_flash(a, n).map_err(backup_failed)?;
            flash.insert(format!("{a:04X}"), hex_text(&b).into());
        }
        save_backup(self.group.caps.id, shown, if macros { "macro" } else { "setting" }, flash.into())?;
        self.saved.push((macros, shown));
        Ok(())
    }

    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        if !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
        self.bat_raw = super::battery_raw(&r);
        Some(parse_battery(&r)?.keep(cx.state().battery.as_ref()))
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn resync(&mut self, cx: &Ctx, t: (u32, u64), stage_event: bool) {
        let img = match self.read_for_state(t) {
            Ok(i) => i,
            Err(_) => {
                self.resync = Some(Instant::now() + RESYNC_EVERY);
                return;
            }
        };
        let stage = self.group.parse(&img).active_stage;
        self.publish(cx, &img, if stage_event && stage != KEEP { Event::DpiButton(stage) } else { Event::Changed });
    }

    fn read_stage(&mut self, cx: &Ctx) {
        let Some(s) = self.xfer_with(&req_read(A_STAGE, 2), QUICK).ok().and_then(|r| pair(&r[6..8], 0)) else {
            self.resync = Some(Instant::now());
            return;
        };
        let count = cx.state().settings.map_or(SHOWN as u8, |s| s.dpi_count);
        let stage = if s < count { s + 1 } else { KEEP };
        let ev = if stage == KEEP { Event::Changed } else { Event::DpiButton(stage) };
        cx.update_event(
            |st| {
                if let Some(set) = st.settings.as_mut() {
                    set.active_stage = stage;
                }
                st.responding = true;
            },
            ev,
        );
    }

    /// Opens a command / answer collection pair of (vid, pid) that answers GetConnectStatus, like the app pairs them.
    fn open_pair(&mut self, vid: u16, pid: u16) -> Option<Result<(), String>> {
        let cmds = hid::find_named(vid, pid, CMD_PAGE, Some(CMD_USAGE));
        let notes = hid::find_named(vid, pid, NOTE_PAGE, Some(NOTE_USAGE));
        if cmds.is_empty() || notes.is_empty() {
            return None;
        }
        let mut why = None;
        for (cp, _) in &cmds {
            for (np, _) in &notes {
                let (c, n) = match (hid::Device::open(cp), hid::Device::open(np)) {
                    (Ok(c), Ok(n)) => (c, n),
                    (Err(e), _) | (_, Err(e)) => {
                        why = Some(format!("gagal membuka device: {e}"));
                        continue;
                    }
                };
                if c.caps.feature_len as usize != LEN || n.caps.in_len as usize != LEN {
                    continue;
                }
                self.cmd = Some(c);
                self.note = Some(n);
                if self.xfer_with(&req_online(), QUICK).is_ok() {
                    return Some(Ok(()));
                }
                self.cmd = None;
                self.note = None;
            }
        }
        why.map(Err)
    }
}

impl Driver for Rexus {
    fn caps(&self) -> &'static Caps {
        self.group.caps
    }

    /// Opens only a mouse that answers CheckPsd with one of this group's CID / MID; anything else (asleep, an Inno X1,
    /// the other Rexus group) is left to the drivers after this one.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let mut last_err = None;
        for &(vid, pid) in &present {
            match self.open_pair(vid, pid) {
                Some(Ok(())) => {
                    let id = self.identify(FULL);
                    let Some(model) = id.and_then(|id| self.group.model(id)) else {
                        self.release();
                        continue;
                    };
                    self.ident = id;
                    self.present = present.clone();
                    self.status = 0;
                    self.fresh = None;
                    self.resync = None;
                    self.keys.clear();
                    self.saved.clear();
                    let max_dpi = self.group.caps.dpi_max;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = false;
                        s.mode = None;
                        s.error = None;
                        s.firmware = Some(Firmware { name: model.into(), receiver: String::new(), mouse: String::new(), model: model.into(), max_dpi });
                    });
                    return Connect::Ok;
                }
                Some(Err(e)) => last_err = Some(e),
                None => {}
            }
        }
        match last_err {
            Some(why) => {
                cx.update(|s| s.error = Some(why));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.cmd.is_some() && self.note.is_some()
    }

    fn diagnose(&mut self, cx: &Ctx) -> Option<String> {
        self.is_open().then(|| super::battery_note(self.bat_raw.as_ref(), false, cx))
    }

    fn release(&mut self) {
        self.bat_raw = None;
        self.cmd = None;
        self.note = None;
        self.ident = None;
        self.fresh = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if !self.online(FULL) {
            cx.update(|s| s.responding = false);
            return;
        }
        if let Err(e) = self.same_mouse(FULL) {
            cx.update(|s| {
                s.responding = false;
                forget(s);
                s.error = Some(e);
            });
            return;
        }
        let bat = self.battery(cx, FULL);
        let profile = self.read_profile((3, 400));
        self.keys.clear();
        let img = match self.read_for_state(FULL) {
            Ok(i) => i,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        cx.update(|s| {
            if bat.is_some() {
                s.battery = bat;
            }
            s.profile = profile;
            s.error = None;
        });
        self.publish(cx, &img, Event::Changed);
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.battery(cx, QUICK)
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if self.model().is_none() {
            return Err(UNKNOWN_MODEL.into());
        }
        let img = self.read_for_state(FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &img, Event::Changed);
        let set = self.group.parse(&img);
        self.fresh = Some((img, Instant::now()));
        Ok(Some(set))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        loop {
            let Some(note) = self.note.as_mut() else { return };
            match note.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) if is_reply(&buf[..n], STATUS) => self.status |= buf[6],
                Ok(_) => {}
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        if self.model().is_none() {
            self.status = 0;
            return;
        }
        let status = std::mem::take(&mut self.status);
        if status & 0x04 != 0 && self.read_profile(QUICK).is_some_and(|p| Some(p) != cx.state().profile) {
            self.read_all(cx);
        } else if status & 0x06 != 0 {
            self.resync(cx, FULL, status & 0x01 != 0);
        } else if status & 0x01 != 0 {
            self.read_stage(cx);
        } else if self.resync.is_some_and(|t| Instant::now() >= t) {
            self.resync(cx, QUICK, false);
        }
        if status & BATTERY_EVENT != 0 {
            if let Some(b) = self.battery(cx, QUICK) {
                cx.update(|s| s.battery = Some(b));
            }
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let fresh = self.fresh.take().filter(|(_, t)| t.elapsed() < FRESH_TTL).map(|(i, _)| i);
        let img = self.image_to_change(cx, fresh)?;
        let caps = self.group.caps;
        check_settings(caps, caps.dpi_max, &for_check(&new, caps), &self.group.parse(&img))?;
        let want = self.group.patch(&img, &new)?;
        let writes = diff(&img, &want);
        let r = self.write_image(cx, &img, &writes);
        if r.is_err() {
            self.roll_back(held(&img, &writes));
        }
        r
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let img = self.image_to_change(cx, None)?;
        let writes = keys::light_writes(&img, new)?;
        if writes.iter().any(|(a, d)| !light_ok(*a, d)) {
            return Err("pengaturan lampu tidak valid".into());
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.backup(cx, false)?;
        let r = self.write_image(cx, &img, &writes);
        if r.is_err() {
            self.roll_back(held(&img, &writes));
        }
        r
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if new[keys::KEY_COUNT..] != DEFAULT_BUTTONS[keys::KEY_COUNT..] {
            return Err("tombol scroll tidak boleh diubah".into());
        }
        let img = self.image_to_change(cx, None)?;
        let records = &img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN];
        let shortcuts = self.read_shortcuts(records).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let cur = keys::decode_buttons(records, &shortcuts);
        let want: [Button; keys::KEY_COUNT] = std::array::from_fn(|i| new[i]);
        let writes = keys::button_writes(records, &shortcuts, &want)?;
        for (b, _) in want.iter().zip(&cur).filter(|(b, c)| b[0] == 0x70 && b != c) {
            let block = self.read_macro(b[1] as usize).map_err(|e| format!("baca macro gagal: {e}"))?;
            if !matches!(keys::decode_macro(&block), keys::MacroBlock::Known(_)) {
                return Err("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.".into());
            }
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.backup(cx, false)?;
        let mut r = self.write_pieces(&writes).and_then(|_| self.verify(&writes));
        if r.is_err() {
            let mut old = held(&img, &writes);
            // a shortcut block that was not in use was not read: it stays as written (the backup has it)
            for (a, d) in writes.iter().filter(|(a, _)| *a >= keys::shortcut_addr(0)) {
                let (k, at) = ((a - keys::shortcut_addr(0)) / 0x20, a % 0x20);
                old.extend(shortcuts[k].get(at..at + d.len()).map(|b| (*a, b.to_vec())));
            }
            // it starts at the end: the blocks are back before the records that point at them
            self.roll_back(old);
        }
        self.keys.clear();
        match self.read_for_state(FULL) {
            Ok(after) => self.publish(cx, &after, Event::Changed),
            Err(e) => {
                self.resync = Some(Instant::now());
                r = r.and(Err(format!("read-back gagal: {e}")));
            }
        }
        r
    }

    /// A slot is compared first and only written when it differs. A slot without a macro here is left as the mouse
    /// has it. Slot number = button number (`inno_keys`).
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        // refuse a bad macro before anything is read or written
        for (slot, m) in slots.iter().enumerate() {
            if let Some(m) = m {
                keys::macro_writes(slot, &[], &m.name, &m.events)?;
            }
        }
        self.ready(cx)?;
        let (mut writes, mut before) = (Vec::new(), Vec::new());
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            let len = keys::encode_macro(&m.name, &m.events)?.len();
            let addr = keys::macro_addr(slot);
            let old = self.read_flash(addr, len).map_err(|e| format!("baca macro gagal: {e}"))?;
            let w = keys::macro_writes(slot, &old, &m.name, &m.events)?;
            if !w.is_empty() && keep.contains(&(slot as u8)) {
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            before.extend(w.iter().map(|(a, d)| (*a, old[a - addr..][..d.len()].to_vec())));
            writes.extend(w);
        }
        if writes.is_empty() {
            return Ok(());
        }
        self.backup(cx, true)?;
        let r = self.write_pieces(&writes).and_then(|_| self.verify(&writes));
        if r.is_err() {
            self.roll_back(before);
        }
        r.map_err(|e| format!("simpan macro gagal: {e}"))
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        if self.model().is_none() {
            return Err(UNKNOWN_MODEL.into());
        }
        self.same_mouse(FULL)?;
        let sent = self.xfer(&req_set_profile(n));
        sleep(Duration::from_millis(300));
        let now = self.read_profile(FULL);
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match now {
            Some(p) if p == n => Ok(()),
            Some(p) => Err(format!("Mouse tetap di profil {p}.")),
            None => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Frames as OemDrv.exe builds them (SendData 0x448230 in the Daxa Air IV build: report 8, 16 payload bytes,
    /// ck = 0x55 - sum; WriteEEPROM 0x4487D0 payload `07 00 aH aL len data`).
    #[test]
    fn frames_match_official() {
        assert_eq!(hex(&req_online()), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_profile()), "08 0E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3F");
        assert_eq!(hex(&req_set_profile(1)), "08 10 00 00 00 01 00 00 00 00 00 00 00 00 00 00 3C");
        assert_eq!(hex(&req_set_profile(4)), "08 10 00 00 00 01 03 00 00 00 00 00 00 00 00 00 39");
        assert_eq!(hex(&req_read(180, 10)), "08 08 00 00 B4 0A 00 00 00 00 00 00 00 00 00 00 87");
        assert_eq!(hex(&req_write(A_SLEEP, &[6, 0x4F])), "08 07 00 00 AD 02 06 4F 00 00 00 00 00 00 00 00 42");
        // PAW3370 800 DPI: code 15, flags 0; 12000 DPI: code 119, flags 0x22
        let r800 = encode_3370(800).unwrap();
        assert_eq!(hex(&req_write(A_DPI, &r800)), "08 07 00 00 0C 04 0F 0F 00 37 00 00 00 00 00 00 E1");
        assert_eq!(encode_3370(12000).unwrap(), [0x77, 0x77, 0x22, check(&[0x77, 0x77, 0x22])]);
        for g in [&REXUS_3370, &REXUS_3395] {
            for f in [req_online(), req_battery(), req_profile(), req_read(0, 10), req_read(180, 10), req_check_psd([1, 2, 3, 4])] {
                assert!(g.allowed(&f), "{}", hex(&f));
            }
            assert!((1..=PROFILES).all(|n| g.allowed(&req_set_profile(n))));
        }
        assert!(REXUS_3370.allowed(&req_write(A_DPI, &r800)));
    }

    /// The app's PAW3370 encoder (0x40B960) and reader (0x40BAD6), redone from the disassembly for every value in
    /// `DPIRANGE`: <= 10000 code = dpi/50 - 1, m 0; <= 19000 code = dpi/100 - 1, m 2; reader unit 100 if m & 2,
    /// doubled if m & 1. The writer (0x448F5D) puts `[x, y, (my << 4) | mx, 0x55 - flags - y - x]`.
    #[test]
    fn dpi_3370_matches_official() {
        let all: Vec<u16> = (50..=10000).step_by(50).chain((10100..=19000).step_by(100)).collect();
        assert_eq!(all.len(), 200 + 90);
        for &dpi in &all {
            let (code, m) = if dpi <= 10000 { (dpi as u32 / 50 - 1, 0u8) } else { (dpi as u32 / 100 - 1, 2u8) };
            let c = code as u8;
            let flags = m << 4 | (m & 0x0F);
            let rec = [c, c, flags, 0x55u8.wrapping_sub(flags).wrapping_sub(c).wrapping_sub(c)];
            assert_eq!(encode_3370(dpi), Some(rec), "{dpi}");
            assert_eq!(REXUS_3370.decode(&rec), Some(dpi), "{dpi}");
            assert!(CAPS_3370.dpi_ranges.iter().any(|r| r.contains(dpi)));
        }
        // the app's other two PAW3370 branches decode right, but we never write them (above 19000)
        assert_eq!(decode_3370(&[199, 199, 0x11, check(&[199, 199, 0x11])]), Some(20000));
        assert_eq!(REXUS_3370.decode(&[199, 199, 0x11, check(&[199, 199, 0x11])]), None);
        for bad in [0u16, 25, 10050, 19100, 19200, 20000] {
            assert_eq!(encode_3370(bad), None, "{bad}");
        }
        assert_eq!(REXUS_3370.decode(&[0x0F, 0x0F, 0x00, 0x38]), None, "bad check");
        assert_eq!(REXUS_3370.decode(&[0x0F, 0x1F, 0x00, 0x27]), None, "x != y");
    }

    #[test]
    fn dpi_3395_reuses_inno_encoder() {
        for dpi in (P3395_MIN..=P3395_MAX).step_by(50) {
            let rec = REXUS_3395.encode(dpi).unwrap();
            assert_eq!(rec, Sensor::P3395.encode_dpi(dpi));
            assert_eq!(REXUS_3395.decode(&rec), Some(dpi));
        }
        assert_eq!(REXUS_3395.encode(50), None);
        assert_eq!(REXUS_3395.encode(26050), None);
        assert_eq!(REXUS_3395.encode(125), None);
    }

    #[test]
    fn whitelist() {
        let used = [CHECK_PSD, ONLINE, BATTERY, FLASH_WRITE, FLASH_READ, PROFILE_READ, PROFILE_SET];
        for g in [&REXUS_3370, &REXUS_3395] {
            for cmd in (0u8..=0xFF).filter(|c| !used.contains(c)) {
                let mut f = req_online();
                f[1] = cmd;
                f[16] = check(&f[..16]);
                assert!(!g.allowed(&f), "cmd {cmd:02X}");
            }
            let bad = [
                req_write(A_COUNT, &[0, 0x55]),
                req_write(A_COUNT, &[7, 0x4E]),
                req_write(0xAB, &[1, 0x54]),           // motion sync
                req_write(0x60, &[1, 2, 0, 0x52]),     // the left button is never written
                req_write(0x64, &[1, 2, 0, 0x53]),     // bad check
                req_write(0x66, &[1, 2, 0, 0x52]),
                req_write(0x100, &[2, 0x82, 0xE9, 0, 0x42, 0xE9, 0, 0xBD]), // key 0's shortcut block
                req_write(0x300, &[0; 10]),            // key 0's macro block
                req_write(0x54, &[0; 10]),             // logo / main light
                req_write(0xA0, &[0; 7]),
                req_write(0x2C, &[255, 0, 0, 0x57]),   // colour, bad check
                req_write(0x2D, &[255, 0, 0, 0x57]),
                req_write(A_EFFECT, &[3, 0x52]),
                req_write(A_EFFECT, &[1, 0x54, 0x80, 0xD5, 6, 0x4F]), // speed 6
                req_write(A_RATE, &[16, 0x45]),        // 2000 Hz
                req_write(A_RATE, &[1, 0x55]),
                req_write(A_STAGE, &[6, 0x4F]),
                req_write(A_LOD, &[3, 0x52]),
                req_write(A_DEBOUNCE, &[31, 0x36]),
                req_write(A_SLEEP, &[5, 0x50]),
                req_write(A_RIPPLE, &[2, 0x53]),
                req_write(A_DPI + 24, &encode_3370(800).unwrap()), // 7th slot
                req_write(A_DPI + 1, &encode_3370(800).unwrap()),
                req_write(A_DEBOUNCE, &[8, 0x4D, 0, 0x55]),
                req_read(185, 10),
                req_read(0xC00, 10), // past the six macro blocks
                req_read(0, 11),
                req_read(0, 0),
                req_set_profile(5),
                req_check_psd([0, 1, 1, 1]),
                req_check_psd([101, 1, 1, 1]),
            ];
            for f in bad {
                assert!(!g.allowed(&f), "{} {}", g.caps.id, hex(&f));
            }
        }
        // a record of one group's codec is not valid for the other where they differ
        assert!(!REXUS_3395.allowed(&req_write(A_DPI, &encode_3370(12000).unwrap())));
        assert!(!REXUS_3370.allowed(&req_write(A_DPI, &Sensor::P3395.encode_dpi(20000))));
        // light writes of the reused codec pass
        let ok = [req_write(0x30, &[1, 2, 3, check(&[1, 2, 3])]), req_write(A_EFFECT, &[0, 0x55]), req_write(A_EFFECT, &[2, 0x53, 0x80, 0xD5, 3, 0x52])];
        assert!(ok.iter().all(|f| REXUS_3370.allowed(f) && REXUS_3395.allowed(f)));
        // buttons and their blocks, as the app writes them (`inno_keys`): record, shortcut block, macro piece, reads
        let ok = [
            req_write(0x64, &[1, 2, 0, 0x52]),
            req_write(0x74, &[2, 1, 0, 0x52]),
            req_write(0x120, &[2, 0x82, 0xE9, 0, 0x42, 0xE9, 0, 0xBD]),
            req_write(0x480, &[0; 10]),
            req_read(0x100, 10),
            req_read(0xBF6, 10),
        ];
        for f in ok {
            assert!(REXUS_3370.allowed(&f) && REXUS_3395.allowed(&f), "{}", hex(&f));
        }
    }

    #[test]
    fn rate_codes() {
        for (hz, code) in [(125u16, 8u8), (250, 4), (500, 2), (1000, 1)] {
            let idx = rate_idx(code).unwrap();
            assert_eq!(CAPS_3370.rates_hz[idx as usize - 1], hz);
            assert_eq!((1000 / hz) as u8, code);
        }
        for code in [0, 3, 16, 32, 64] {
            assert_eq!(rate_idx(code), None);
        }
    }

    #[test]
    fn caps_are_consistent() {
        for g in [&REXUS_3370, &REXUS_3395] {
            let c = g.caps;
            assert!(!c.verified && c.settings && c.battery && c.buttons && c.macros);
            assert_eq!((c.onboard.remappable, c.onboard.macro_slots, c.onboard.macro_max_events), (&[1usize, 2, 3, 4, 5][..], 6, 70));
            assert_eq!((c.max_stages, c.onboard.stages_editable, c.debounce_max, c.scroll_reverse), (6, true, 30, false));
            assert!(!c.onboard.save_permanent && !c.onboard.buttons_on_pc);
            assert_eq!(c.usb_ids, &[(0x25A7, 0xFA7B), (0x25A7, 0xFA7C)]);
            for &(cid, mid, _) in g.models {
                assert_eq!(cid, 0x09);
                assert!(g.model((cid, mid)).is_some());
                // the other group never takes it
                let other = if g.kind == Kind::P3370 { &REXUS_3395 } else { &REXUS_3370 };
                assert!(other.model((cid, mid)).is_none());
            }
            // the Inno X1 (CID 46 MID 01) on the same PIDs is not ours
            assert!(g.model((0x46, 0x01)).is_none());
        }
        assert_eq!(CAPS_3370.dpi_min, RANGES_3370[0].min);
        assert_eq!(CAPS_3370.dpi_max, RANGES_3370[1].max);
    }

    fn image(g: &Group) -> Vec<u8> {
        let mut img = vec![0xFFu8; IMAGE];
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, 6);
        put_pair(&mut img, A_STAGE, 1);
        put_pair(&mut img, A_LOD, 1);
        for (n, d) in [400u16, 800, 1600, 2400, 3200, 6400].iter().enumerate() {
            img[A_DPI + 4 * n..A_DPI + 4 * n + 4].copy_from_slice(&g.encode(*d).unwrap());
        }
        img[0x4C..0x52].copy_from_slice(&[0, 0x55, 0x80, 0xD5, 3, 0x52]);
        put_pair(&mut img, A_DEBOUNCE, 4);
        put_pair(&mut img, A_SLEEP, 6);
        put_pair(&mut img, A_ANGLE_SNAP, 0);
        img
    }

    #[test]
    fn read_modify_write() {
        let g = &REXUS_3370;
        let img = image(g);
        let s = g.parse(&img);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 6, 2, 4));
        assert_eq!(s.dpi, crate::protocol::stages([400, 800, 1600, 2400, 3200, 6400]));
        assert_eq!(s.extras.get("sleep"), Some(&6));
        assert_eq!(s.extras.get("ripple"), None, "0xFF is not a valid pair: left out, never written");
        let mut new = s.clone();
        new.dpi[5] = 15000;
        new.rate_idx = 1;
        new.extras.insert("ripple".into(), 1);
        let want = g.patch(&img, &new).unwrap();
        let d = diff(&img, &want);
        let addrs: Vec<usize> = d.iter().map(|(a, _)| *a).collect();
        assert_eq!(addrs, vec![A_RATE, A_DPI + 20, A_RIPPLE]);
        assert_eq!(d[1].1, encode_3370(15000).unwrap().to_vec());
        assert!(d.iter().all(|(a, b)| g.allowed(&req_write(*a, b))));
        // nothing changes: nothing written
        assert!(diff(&img, &g.patch(&img, &s).unwrap()).is_empty());
        // values the mouse does not take are refused
        let mut bad = s.clone();
        bad.dpi[0] = 19500;
        assert!(g.patch(&img, &bad).is_err());
        let mut bad = s.clone();
        bad.extras.insert("sleep".into(), 7);
        assert!(g.patch(&img, &bad).is_err());
        // fewer stages: the stored stage moves to the last one in use
        let mut fewer = s.clone();
        fewer.dpi_count = 1;
        fewer.active_stage = KEEP;
        let w = diff(&img, &g.patch(&img, &fewer).unwrap());
        assert_eq!(w, vec![(A_COUNT, vec![1, 0x54]), (A_STAGE, vec![0, 0x55])]);
    }

    /// A Rexus mouse in memory: four profiles, CID / MID of the given model.
    pub struct Sim {
        flash: Vec<Vec<u8>>,
        profile: usize,
        id: (u8, u8),
        writes: Vec<usize>,
        lose: Option<usize>,
        /// Battery answer from [6].
        battery: [u8; 4],
    }

    impl Sim {
        fn new(g: &Group, id: (u8, u8)) -> Sim {
            let mut img = image(g);
            // the Cfg.ini K1..K6 defaults: left, right, middle, back, forward, DPI stage
            for (i, rec) in [[1, 1, 0], [1, 2, 0], [1, 4, 0], [1, 8, 0], [1, 16, 0], [2, 1, 0]].iter().enumerate() {
                img[0x60 + 4 * i..0x63 + 4 * i].copy_from_slice(rec);
                img[0x63 + 4 * i] = check(rec);
            }
            img.resize(0xC00, 0xFF);
            Sim { flash: vec![img; 4], profile: 0, id, writes: vec![], lose: None, battery: [77, 0, 0, 0] }
        }

        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            let mut r = *f;
            r[0] = REPLY_ID;
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            match f[1] {
                FLASH_READ => r[6..6 + n].copy_from_slice(&self.flash[self.profile][a..a + n]),
                FLASH_WRITE => {
                    self.writes.push(a);
                    let lost = self.lose == Some(0);
                    self.lose = self.lose.and_then(|n| n.checked_sub(1));
                    if !lost {
                        self.flash[self.profile][a..a + n].copy_from_slice(&f[6..6 + n]);
                    }
                }
                CHECK_PSD => r[10..12].copy_from_slice(&[self.id.0, self.id.1]),
                PROFILE_READ => r[6] = self.profile as u8,
                PROFILE_SET => self.profile = f[6] as usize,
                ONLINE => r[6] = 1,
                BATTERY => r[6..10].copy_from_slice(&self.battery),
                _ => return Err("mouse tidak menjawab".into()),
            }
            Ok(r)
        }
    }

    fn cx() -> Ctx {
        Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn opened(g: &'static Group, id: (u8, u8)) -> Rexus {
        let mut d = Rexus::new(g);
        d.sim = Some(Sim::new(g, id));
        d.ident = Some(id);
        d
    }

    /// The report shows the battery answer as the mouse sent it, and how old the level on screen is; an answer without
    /// a level marks that level stale until the next real one. A sudden drop is shown at once.
    #[test]
    fn battery_answer_in_the_report() {
        let cx = cx();
        let mut d = opened(&REXUS_3370, (0x09, 0x03));
        assert!(Rexus::new(&REXUS_3370).diagnose(&cx).is_none(), "nothing open");
        // the text `diagnose` gives (a simulated mouse has no open handles, so not through it)
        let note = |d: &Rexus| crate::driver::battery_note(d.bat_raw.as_ref(), false, &cx);
        let t = note(&d);
        assert!(t.contains("belum ada") && t.contains("Level belum pernah terbaca"), "{t}");
        let mut read = |b: [u8; 4]| {
            d.sim.as_mut().unwrap().battery = b;
            let got = d.read_battery(&cx).unwrap();
            cx.update(|s| s.battery = Some(got.clone()));
            (got.percent, got.stale, note(&d))
        };
        let (p, stale, t) = read([100, 0, 0x10, 0x04]);
        assert_eq!((p, stale), (Some(100), false));
        for part in ["(0 detik lalu): ", " 64 00 10 04\n", "[6] level: 100, [7] mengisi: 0", "(belum terbukti): 4100", "benar-benar terbaca: 0 detik lalu"] {
            assert!(t.contains(part), "{part}\n{t}");
        }
        let (p, stale, t) = read([0, 0, 0, 0]);
        assert_eq!((p, stale), (Some(100), true));
        assert!(t.contains("[6] level: 0,"), "{t}");
        assert_eq!((read([20, 0, 0, 0]).0, read([20, 0, 0, 0]).1), (Some(20), false));
        d.release();
        assert!(d.bat_raw.is_none(), "another mouse may come next");
    }

    /// The whole path on a simulated mouse: read, write field by field, read back, profiles, light with a backup,
    /// roll back after a lost write.
    #[test]
    fn simulated_mouse() {
        let cx = cx();
        let mut d = opened(&REXUS_3370, (0x09, 0x03));
        macro_rules! sim { () => { d.sim.as_mut().unwrap() } }
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!((st.profile, st.battery.unwrap().percent), (Some(1), Some(77)));
        assert_eq!(st.light.as_ref().unwrap().effect, Some(0));
        let mut set = st.settings.unwrap();
        set.dpi[2] = 18000;
        set.extras.insert("light_off_moving".into(), 1);
        d.apply_settings(&cx, set).unwrap();
        assert_eq!(std::mem::take(&mut sim!().writes), vec![A_DPI + 8, A_LIGHT_MOVING]);
        assert_eq!(cx.state().settings.unwrap().dpi[2], 18000);

        let l = Light { effect: Some(2), brightness: Some(5), speed: Some(2), colors: vec![None, Some("#0a0b0c".into())] };
        d.apply_light(&cx, &l).unwrap();
        assert_eq!(std::mem::take(&mut sim!().writes), vec![0x30, 0x4C]);
        let now = cx.state().light.unwrap();
        assert_eq!((now.effect, now.brightness, now.speed, now.colors[1].as_deref()), (Some(2), Some(5), Some(2), Some("#0a0b0c")));

        // a write that is answered but not stored: read-back differs, the old bytes go back
        let mut set = cx.state().settings.unwrap();
        set.debounce_ms = 12;
        sim!().lose = Some(0);
        assert!(d.apply_settings(&cx, set).is_err());
        assert_eq!(sim!().flash[0][A_DEBOUNCE], 4);

        d.set_profile(&cx, 3).unwrap();
        assert_eq!(cx.state().profile, Some(3));
        assert!(d.set_profile(&cx, 5).is_err());

        // another mouse answers now: nothing is written
        sim!().id = (0x46, 0x01);
        let set = cx.state().settings.unwrap();
        assert!(d.apply_settings(&cx, set).is_err());
        assert!(!d.is_open() || d.ident.is_none());
    }

    /// Buttons and macros on a simulated mouse: defaults decoded, a macro needs its block first, blocks go before the
    /// records, a lost write is put back.
    #[test]
    fn simulated_buttons() {
        use crate::protocol::{MacroEvent, MacroKind};
        let cx = cx();
        let mut d = opened(&REXUS_3395, (0x09, 0x05));
        macro_rules! sim { () => { d.sim.as_mut().unwrap() } }
        macro_rules! sent { () => { std::mem::take(&mut sim!().writes) } }
        d.read_all(&cx);
        assert_eq!(cx.state().buttons, Some(DEFAULT_BUTTONS));

        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x70, 3, 1, 2];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        assert!(sent!().is_empty());
        let mac = |n: u16| Some(Macro { name: "Uji".into(), events: (0..n).map(|i| MacroEvent { kind: MacroKind::Key, code: 4, down: i % 2 == 0, delay: n }).collect() });
        d.upload_macro(&cx, &[None, None, None, mac(4)], &[]).unwrap();
        assert!(sent!().iter().all(|a| (0x780..0x780 + 56).contains(a)));
        d.upload_macro(&cx, &[None, None, None, mac(4)], &[3]).unwrap();
        assert!(sent!().is_empty(), "already there");
        b[4] = [0x10, 1, 6, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(sent!(), [0x180, 0x18A, 0x6C, 0x70], "blocks before records");
        assert_eq!(cx.state().buttons, Some(b));
        // the left button and the wheel stay
        for i in [0, 6] {
            let mut bad = b;
            bad[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, bad).is_err(), "{i}");
        }
        assert!(sent!().is_empty());

        // a record that is answered but not stored: the old bytes go back
        let before = sim!().flash[0].clone();
        let mut lost = b;
        lost[1] = [0, 0, 0, 0];
        sim!().lose = Some(0);
        assert!(d.apply_buttons(&cx, lost).is_err());
        assert!(sim!().flash[0] == before);
        d.resync = None;
        d.read_all(&cx);
        assert_eq!(cx.state().buttons, Some(b));
    }

    #[test]
    fn simulated_3395() {
        let cx = cx();
        let mut d = opened(&REXUS_3395, (0x09, 0x04));
        d.read_all(&cx);
        let mut set = cx.state().settings.unwrap();
        assert_eq!(set.dpi[0], 400);
        set.dpi[0] = 26000;
        d.apply_settings(&cx, set).unwrap();
        assert_eq!(d.sim.as_mut().unwrap().writes, vec![A_DPI]);
        assert_eq!(cx.state().settings.unwrap().dpi[0], 26000);
    }
}
