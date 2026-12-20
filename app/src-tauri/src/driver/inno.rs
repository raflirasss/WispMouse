//! Inno X1 (VID 0x25A7, PID 0xFA7B / 0xFA7C), configured by the generic OEM app `OemDrv.exe`
//! ("Inno X1 Setup v1.0 20231020"; its Cfg.ini: one model, CID 0x46 / MID 0x01, PAW3395).
//!
//! The firmware speaks the Compx flash-config protocol: the same 17-byte frames `08 cmd 00 addrHi addrLo len
//! data[10] ck` with ck = 0x55 - sum, the same flash map and the same PAW3395 DPI records as `compx_brands`.
//! What differs is the HID route, proven from the official app (disassembled statically, never run or installed):
//! - requests go out as FEATURE report 8 (HidD_SetFeature, 17 bytes) on the vendor collection usage page 0xFF02,
//!   usage 2 (feature report length 17);
//! - answers and status events come back as INPUT report 9 (17 bytes) on the collection usage page 0xFF01,
//!   usage 0 (input report length 17): `09 cmd status addrHi addrLo len data[10] ..`, status 0 = done.
//!
//! So the frame builders and the PAW3395 DPI encoder are reused from `compx_brands`. Transport, model check
//! (command 01, "CheckPsd", which the official app sends on every new connection and which answers CID/MID),
//! whitelist and the single-field writes (the official app writes one [v, 0x55 - v] field or one DPI record per
//! frame) live here. Evidence and what is still unproven: docs/inno-protocol.md.
//!
//! Never sent: factory reset (09), driver status (02), unknown commands (0F), the main / logo light areas, motion sync
//! (hidden for this mouse in the official app), 2000+ Hz.
//!
//! Inno X2 (VID 0x1D57, PID 0xFA60 / 0xFA61) is a different firmware with its own app ("Inno X2 Wireless Mouse",
//! `Mouse.exe` + `hiddriver_1/2.dll`). That app only writes whole settings blocks and never reads them back, so
//! Wispmouse cannot keep its read-before-write rule there. [`VortexDetected`] (registered as `InnoX2`) shows it,
//! ONI R1, ONI X1 and GX770 by name only and sends nothing.

use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::compx_brands::{req_battery, req_online, req_read, req_write, Sensor, LEN, RID};
use super::inno_keys as keys;
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Lighting, Onboard, CONFIG_DIR, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

const VID: u16 = 0x25A7;
/// Cfg.ini `PID` and `PID2`. Which one is the dongle is not proven, so no mode text is shown.
const PIDS: [u16; 2] = [0xFA7B, 0xFA7C];
/// Command collection: feature report 8.
const CMD_PAGE: u16 = 0xFF02;
const CMD_USAGE: u16 = 2;
/// Answer / event collection: input report 9.
const NOTE_PAGE: u16 = 0xFF01;
const NOTE_USAGE: u16 = 0;
const REPLY_ID: u8 = 9;

/// "CheckPsd": 4 random bytes 1..100 out, CID / MID back in bytes 10 / 11.
const CHECK_PSD: u8 = 0x01;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Status event from the mouse: byte 6 bit 0 = DPI stage (byte 7), bit 1 = polling, bit 2 = profile.
const STATUS: u8 = 0x0A;
/// GetCurProfile: byte 6 of the answer is the onboard profile, 0..3.
const PROFILE_READ: u8 = 0x0E;
/// SetCurProfile (0x4518F0): one byte, 0..3. The Press Play Compx app uses 0x0F for this, which this app never sends.
const PROFILE_SET: u8 = 0x10;
/// Entries of the official profile list.
const PROFILES: u8 = 4;
/// Status bits after which the settings in State may be old.
const CHANGED: u8 = 0x07;
/// Status bit 6: handled as "battery changed" like the Press Play Compx app (not proven for this app).
const BATTERY_EVENT: u8 = 0x40;

const CHUNK: usize = 10;
/// The official app reads 181 bytes in 10-byte chunks, so 0..189 (19 reads).
const IMAGE: usize = 190;
/// (tries, ms per try): the official app waits up to 1 s per answer and tries again.
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
/// An image read by `fresh_settings` this young counts as one of apply_settings' two reads.
const FRESH_TTL: Duration = Duration::from_secs(2);
const RESYNC_EVERY: Duration = Duration::from_secs(10);

// flash addresses, each a [value, 0x55 - value] pair unless noted (official GetProfile / SetProfile)
const A_RATE: usize = 0;
const A_COUNT: usize = 2;
const A_STAGE: usize = 4;
const A_LOD: usize = 0x0A;
/// 8 DPI records [x, y, flags, check].
const A_DPI: usize = 0x0C;
const A_DEBOUNCE: usize = 0xA9;
const A_SLEEP: usize = 0xAD;
const A_ANGLE_SNAP: usize = 0xAF;
const A_RIPPLE: usize = 0xB1;
/// "Turn the light off while moving" (tc_adv_str23), shown next to the sleep time.
const A_LIGHT_MOVING: usize = 0xB3;

const SLOTS: usize = 8;
/// Stages Wispmouse shows (and the official Cfg.ini's `DM=6`).
const SHOWN: usize = 6;
/// rate_idx / active_stage / a DPI stage of 0: shown as nothing and kept as stored.
const KEEP: u8 = 0;
const KEEP_DPI: u16 = 0;
const SENSOR: Sensor = Sensor::P3395;
/// 100 (the reused encoder's floor; the official table starts at 50) .. 26000 (Cfg.ini `Sensor3395Max=26000`).
const DPI_MIN: u16 = 100;
const DPI_MAX: u16 = 26000;
/// Cfg.ini has no `DebounceRange`, so the app's default 0x1E00 applies: 0..30 ms.
const DEBOUNCE_MAX: u8 = 30;
/// Shown when the stored debounce is not valid ([OPT] `Debounce=8`); 0 ms is a real value, so there is no KEEP.
const DEBOUNCE_DEFAULT: u8 = 8;

const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const UNKNOWN_MODEL: &str = "model mouse belum dikenali";

/// (CID, MID, name): the official Cfg.ini's [DEV_n] sections.
const MODELS: &[(u8, u8, &str)] = &[(0x46, 0x01, "Inno X1")];

/// Sleep ("Dormancy time"), stored in seconds / 10. The app's default list: 10, 30, 60, 300 ... 2400 s.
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
/// Two LOD radio buttons, stored as 1 / 2. The mm labels come from the ATK hub's PAW3395 list.
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];

static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
    Extra { key: "light_off_moving", label: "Lampu mati saat bergerak", options: TOGGLE },
];
const EXTRA_ADDR: [(&str, usize); 5] = [
    ("lod", A_LOD),
    ("angle_snap", A_ANGLE_SNAP),
    ("ripple", A_RIPPLE),
    ("sleep", A_SLEEP),
    ("light_off_moving", A_LIGHT_MOVING),
];

/// Every (address, length) of a setting we may write (buttons, macros and light: `keys::write_allowed`): one frame each, as the official app writes them. The 7th / 8th DPI
/// slots exist in flash but are not shown, so they are never written.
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

pub static CAPS: Caps = Caps {
    id: "inno-x1",
    name: "Inno X1",
    models: &["Inno X1"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: 50,
    // RATE1..RATE4 of the official app; 2000+ Hz codes are not offered for this mouse
    rates_hz: &[125, 250, 500, 1000],
    debounce_max: DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 6,
    scroll_reverse: false,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard {
        lighting: Some(Lighting {
            stage_colors: true,
            effects: &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")],
            brightness: (1, 10),
            speed: (1, keys::SPEED_MAX),
        }),
        // the left button stays as it is; the wheel is not in the app's key list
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
        // the list "1..DM" on the DPI page (`0x408840`: write flag 0x80 = this field alone)
        stages_editable: true,
        profiles: PROFILES,
        ..super::NO_ONBOARD
    },
    official_app: Some("Inno X1"),
    official_msg: "App resmi mouse sedang terbuka",
    // the installer puts {app}\OemDrv.exe (and its shortcuts) on the PC
    official_exe: Some("OemDrv.exe"),
    usb_ids: &[(VID, PIDS[0]), (VID, PIDS[1])],
};

// ---------- frames ----------

fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

/// CheckPsd with the 4 challenge bytes (the official app: rand() % 100 + 1 each, length byte 8).
pub fn req_check_psd(challenge: [u8; 4]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = CHECK_PSD;
    f[5] = 8;
    f[6..10].copy_from_slice(&challenge);
    f[16] = check(&f[..16]);
    f
}

fn req_profile() -> [u8; LEN] {
    let mut f = req_online();
    f[1] = PROFILE_READ;
    f[16] = check(&f[..16]);
    f
}

/// Onboard profile `n`, 1-based.
fn req_set_profile(n: u8) -> [u8; LEN] {
    let mut f = req_online();
    f[1] = PROFILE_SET;
    f[5] = 1;
    f[6] = n - 1;
    f[16] = check(&f[..16]);
    f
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

/// An input report 9 echoing `cmd` (length checked first, so a short report is never indexed past its end).
fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.len() >= LEN && r[0] == REPLY_ID && r[1] == cmd
}

/// Polling code (official: 1000 Hz = 1, 500 = 2, 250 = 4, 125 = 8) -> 1-based index into `CAPS.rates_hz`.
fn rate_idx(code: u8) -> Option<u8> {
    match code {
        8 => Some(1),
        4 => Some(2),
        2 => Some(3),
        1 => Some(4),
        _ => None,
    }
}

fn dpi_ok(dpi: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&dpi) && dpi % 50 == 0
}

/// DPI of a record, only when it is one we would write ourselves (x = y, valid check, 100..26000).
fn decode_dpi(r: &[u8]) -> Option<u16> {
    let dpi = SENSOR.decode_dpi(r).filter(|&d| dpi_ok(d))?;
    (SENSOR.encode_dpi(dpi)[..] == r[..4]).then_some(dpi)
}

fn extra_valid(key: &str, v: u8) -> bool {
    EXTRAS.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
}

/// The contents of one field write.
fn field_ok(addr: usize, v: &[u8]) -> bool {
    if v.len() == 4 {
        return decode_dpi(v).is_some();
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
pub fn allowed(f: &[u8; LEN]) -> bool {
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
                && (FIELDS.contains(&(addr, len)) && field_ok(addr, &d[..len]) || keys::write_allowed(addr, &d[..len]))
        }
        _ => false,
    }
}

// ---------- settings image ----------

/// Settings shown in the window. What cannot be shown is KEEP (0): polling other than 125..1000 Hz, a stage
/// beyond the 6 shown, a DPI record we would not write ourselves. Extras with an invalid value are left out.
pub fn parse(img: &[u8]) -> Settings {
    let count = pair(img, A_COUNT).filter(|c| (1..=SLOTS as u8).contains(c)).unwrap_or(SHOWN as u8);
    let dpi_count = count.min(SHOWN as u8);
    let mut dpi = [KEEP_DPI; crate::protocol::STAGES];
    for (n, d) in dpi.iter_mut().enumerate().take(SHOWN) {
        let a = A_DPI + 4 * n;
        *d = img.get(a..a + 4).and_then(decode_dpi).unwrap_or(KEEP_DPI);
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
        debounce_ms: pair(img, A_DEBOUNCE).filter(|&v| v <= DEBOUNCE_MAX).unwrap_or(DEBOUNCE_DEFAULT),
        extras,
    }
}

/// `img` with `new` written in. Every value of `new` is compared with what `img` (read in this same apply)
/// holds; only fields that differ change. KEEP (0) keeps polling, stage or a DPI stage exactly as stored.
pub fn patch(img: &[u8], new: &Settings) -> Result<Vec<u8>, String> {
    if img.len() != IMAGE {
        return Err("data setting dari mouse tidak lengkap".into());
    }
    let cur = parse(img);
    let mut out = img.to_vec();
    for n in 0..SHOWN {
        let d = new.dpi[n];
        if d == KEEP_DPI || d == cur.dpi[n] {
            continue;
        }
        if !dpi_ok(d) {
            return Err(format!("DPI {d} tidak didukung: {DPI_MIN}..{DPI_MAX} kelipatan 50"));
        }
        let a = A_DPI + 4 * n;
        out[a..a + 4].copy_from_slice(&SENSOR.encode_dpi(d));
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
        let hz = *CAPS.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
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
        // the stored stage must stay one in use (the official app leaves it; here it moves to the last one)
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
    // every field about to be written must pass the whitelist: say so here instead of a raw frame error
    if diff(img, &out).iter().any(|(a, b)| !allowed(&req_write(*a, b))) {
        return Err("data setting dari mouse tidak valid (coba lagi)".into());
    }
    Ok(out)
}

/// The changed fields as (address, new bytes), one write each, in address order.
pub fn diff(old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
    let mut out: Vec<(usize, Vec<u8>)> = FIELDS
        .iter()
        .filter_map(|&(a, n)| {
            let v = new.get(a..a + n)?;
            (old.get(a..a + n) != Some(v)).then(|| (a, v.to_vec()))
        })
        .collect();
    out.sort_by_key(|(a, _)| *a);
    out
}

/// Battery answer: [6] percent, [7] 1 = charging (same bytes the official app takes). 0 is no level (a mouse at
/// 0 % would not answer), like the Compx family's other drivers.
pub fn parse_battery(r: &[u8]) -> Option<Battery> {
    let (&p, &c) = (r.get(6)?, r.get(7)?);
    Some(Battery { percent: (1..=100).contains(&p).then_some(p), charging: c == 1 })
}

/// A battery answer as shown: no level keeps the last known one (the mouse answered, so it is still a reading).
fn keep_level(mut b: Battery, prev: Option<&Battery>) -> Battery {
    if b.percent.is_none() {
        b.percent = prev.and_then(|p| p.percent);
    }
    b
}

/// Why a plugged-in Inno X1 id is not opened: no command / answer collection pair of the official app's shape.
fn no_config_note(ids: &[(u16, u16)]) -> String {
    let ids: Vec<String> = ids.iter().map(|(v, p)| format!("{v:04X}:{p:04X}")).collect();
    format!(
        "Inno X1 terdeteksi ({}), tapi interface konfigurasinya (feature report 8 di 0xFF02 + report 9 di 0xFF01) tidak ditemukan",
        ids.join(", ")
    )
}

/// `new` for `check_settings`, which wants a polling, a stage and every DPI in range: a KEEP field keeps the
/// stored value, so a valid value stands in for it, only for the check (`patch` validates what it writes).
fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut() {
        if *d == KEEP_DPI {
            *d = DPI_MIN;
        }
    }
    s
}

/// A mouse this driver keeps: a known model, or one that did not answer CheckPsd yet (asleep; asked again later).
fn ours(id: Option<(u8, u8)>) -> bool {
    id.is_none_or(|id| model_name(id).is_some())
}

fn model_name(id: (u8, u8)) -> Option<&'static str> {
    MODELS.iter().find(|&&(c, m, _)| (c, m) == id).map(|&(_, _, n)| n)
}

// ---------- driver ----------

#[derive(Default)]
pub struct Inno {
    /// FF02 collection: requests (feature report 8).
    cmd: Option<hid::Device>,
    /// FF01 collection: answers and events (input report 9).
    note: Option<hid::Device>,
    present: Vec<(u16, u16)>,
    /// CID / MID of the mouse, once it answered CheckPsd; settings are read and written only for a known one.
    ident: Option<(u8, u8)>,
    status: u8,
    fresh: Option<(Vec<u8>, Instant)>,
    resync: Option<Instant>,
    seed: u32,
    /// The button records State was last decoded from (empty = decode again).
    keys: Vec<u8>,
    /// (macros, profile) saved by `backup` since the mouse was opened.
    saved: Vec<(bool, Option<u8>)>,
    /// The one frame outside the whitelist that may go out now: what a failed write replaced, put back as it was read.
    undo_frame: Option<[u8; LEN]>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
    /// The State.error this driver set while not connected, cleared again when its ids are gone.
    absent_note: Option<String>,
    /// The mouse answered with a CID/MID that is not an Inno X1 (Rexus mice use the same ids): let go of it.
    foreign: bool,
}

impl Inno {
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        CAPS.usb_ids.iter().copied().filter(|id| ids.contains(id)).collect()
    }

    /// 4 bytes 1..100, like the official app's rand() % 100 + 1.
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
        if !allowed(f) && self.undo_frame.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", CAPS.name));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        let Inno { cmd, note, status, .. } = self;
        let (Some(cmd), Some(note)) = (cmd.as_mut(), note.as_mut()) else { return Err("device belum dibuka".into()) };
        let mut buf = [0u8; 65];
        // drop what is already queued (status bits kept): a late answer to an earlier request must not answer this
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

    /// GetConnectStatus: the mouse answers (through the dongle: it is awake and in range).
    fn online(&mut self, t: (u32, u64)) -> bool {
        self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] != 0)
    }

    /// CheckPsd: CID / MID of the mouse (both 0 = no answer, as the official app treats it).
    fn identify(&mut self, t: (u32, u64)) -> Option<(u8, u8)> {
        let c = self.challenge();
        self.xfer_with(&req_check_psd(c), t).ok().map(|r| (r[10], r[11])).filter(|&id| id != (0, 0))
    }

    /// The answering mouse is the identified, known one. Another one releases the device (identified again).
    fn same_mouse(&mut self, t: (u32, u64)) -> Result<(), String> {
        let id = self.identify(t).ok_or("mouse tidak menjawab")?;
        if Some(id) != self.ident || model_name(id).is_none() {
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

    /// Reads the image State is about to be set from: status bits that came before it are handled by it; one
    /// that arrives during the read stays pending. A failed read leaves them.
    fn read_for_state(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let bits = self.status & CHANGED;
        self.status &= !CHANGED;
        let r = self.read_image_with(t);
        if r.is_err() {
            self.status |= bits;
        }
        r
    }

    /// State may be older than the mouse: a request built from it must not be written.
    fn stale(&self) -> bool {
        self.resync.is_some() || self.status & CHANGED != 0
    }

    /// After `stale()`: State is read again, and only then are the flags cleared. Returns apply_settings' error.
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
        let (set, light, buttons) = (parse(img), keys::parse_light(img), self.sync_buttons(img));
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

    /// Active onboard profile, 1-based; None when the mouse does not say.
    fn read_profile(&mut self, t: (u32, u64)) -> Option<u8> {
        let r = self.xfer_with(&req_profile(), t).ok()?;
        (r[6] < PROFILES).then_some(r[6] + 1)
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
        let records = img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN].to_vec();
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

    /// Before anything built on State is written: the identified mouse answers, on the profile State shows.
    fn ready(&mut self, cx: &Ctx) -> Result<(), String> {
        if !self.ident.is_some_and(|id| model_name(id).is_some()) {
            return Err(UNKNOWN_MODEL.into());
        }
        self.same_mouse(FULL)?;
        let shown = cx.state().profile;
        // it did not say which one is active: ask again, short
        match self.read_profile(if shown.is_some() { FULL } else { QUICK }) {
            Some(p) if Some(p) != shown => {
                self.read_all(cx);
                Err(OTHER_PROFILE.into())
            }
            None if shown.is_some() => Err("mouse tidak menjawab".into()),
            _ => Ok(()),
        }
    }

    /// The image to change. Answers echo only the command, so two reads (or the one in `fresh`) must agree before
    /// anything built from them is written; a State older than the mouse is read again first (the user applies again).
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

    /// One write per piece. A write that is not answered leaves a re-read pending, so nothing is built on State before
    /// it is read again.
    fn write_pieces(&mut self, writes: &[keys::Write]) -> Result<(), String> {
        for (a, d) in writes {
            if let Err(e) = self.xfer(&req_write(*a, d)) {
                self.resync = Some(Instant::now());
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    /// Writes fields of the image, reads the image back into State and compares.
    fn write_image(&mut self, cx: &Ctx, img: &[u8], writes: &[keys::Write]) -> Result<(), String> {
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

    /// The written pieces, read back.
    fn verify(&mut self, writes: &[keys::Write]) -> Result<(), String> {
        for (a, d) in writes {
            if self.read_flash(*a, d.len()).map_err(|e| format!("read-back gagal: {e}"))? != *d {
                return Err("read-back tidak cocok dengan yang ditulis".into());
            }
        }
        Ok(())
    }

    /// After a change that failed half way: every piece gets back exactly the bytes it held a moment ago (also a record
    /// this app could not write itself), last one first. Best effort: a mouse that stopped answering is read again later.
    fn roll_back(&mut self, old: Vec<keys::Write>) {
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
    /// first time since it was opened. No copy, no write.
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
        save_backup(CAPS.id, shown, if macros { "macro" } else { "setting" }, flash.into())?;
        self.saved.push((macros, shown));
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

    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        if !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
        Some(keep_level(parse_battery(&r)?, cx.state().battery.as_ref()))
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
        let stage = parse(&img).active_stage;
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

    /// Opens a command / answer collection pair of (vid, pid) that answers GetConnectStatus (the official app pairs
    /// them the same way: the answer collection that receives the reply belongs to that command collection).
    /// None = no such pair of collections (of the app's report sizes) is plugged in.
    fn open_pair(&mut self, vid: u16, pid: u16) -> Option<Result<(), String>> {
        let cmds = hid::find_named(vid, pid, CMD_PAGE, Some(CMD_USAGE));
        let notes = hid::find_named(vid, pid, NOTE_PAGE, Some(NOTE_USAGE));
        if cmds.is_empty() || notes.is_empty() {
            return None;
        }
        let mut why = "mouse tidak menjawab".to_string();
        let mut tried = false;
        for (cp, _) in &cmds {
            for (np, _) in &notes {
                let (c, n) = match (hid::Device::open(cp), hid::Device::open(np)) {
                    (Ok(c), Ok(n)) => (c, n),
                    (Err(e), _) | (_, Err(e)) => {
                        tried = true;
                        why = format!("gagal membuka device: {e}");
                        continue;
                    }
                };
                if c.caps.feature_len as usize != LEN || n.caps.in_len as usize != LEN {
                    continue;
                }
                tried = true;
                self.cmd = Some(c);
                self.note = Some(n);
                if self.xfer_with(&req_online(), QUICK).is_ok() {
                    return Some(Ok(()));
                }
                self.cmd = None;
                self.note = None;
            }
        }
        // no pair of the app's report sizes: not ours to call "not answering"
        tried.then_some(Err(why))
    }
}

impl Driver for Inno {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            if let Some(n) = self.absent_note.take() {
                cx.update(|s| {
                    if s.error.as_ref() == Some(&n) {
                        s.error = None;
                    }
                });
            }
            return Connect::Absent;
        }
        let mut last_err = None;
        let mut other = false;
        for &(vid, pid) in &present {
            match self.open_pair(vid, pid) {
                // another OemDrv mouse on the same ids (Rexus Daxa Air: CID 09): not ours, its own driver takes it
                Some(Ok(())) if !ours(self.identify(QUICK)) => {
                    self.release();
                    other = true;
                }
                Some(Ok(())) => {
                    self.absent_note = None;
                    self.present = present;
                    self.ident = None;
                    self.status = 0;
                    self.fresh = None;
                    self.resync = None;
                    self.keys.clear();
                    self.saved.clear(); // it may be another mouse of the same model
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = false;
                        s.mode = None;
                        s.error = None;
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
            None if other => Connect::Absent,
            None => {
                // an Inno X1 id is plugged in (25A7:FA7B / FA7C, no other driver's) but has no config collection pair:
                // say so instead of a silent "not connected"
                let why = no_config_note(&present);
                self.absent_note = Some(why.clone());
                cx.update(|s| s.error = Some(why));
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.cmd.is_some() && self.note.is_some()
    }

    fn release(&mut self) {
        self.cmd = None;
        self.note = None;
        self.ident = None;
        self.fresh = None;
    }

    fn plug_changed(&mut self) -> bool {
        std::mem::take(&mut self.foreign) || self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if !self.online(FULL) {
            cx.update(|s| s.responding = false);
            return;
        }
        let Some(id) = self.identify(FULL) else {
            cx.update(|s| s.responding = false);
            return;
        };
        if self.ident.is_some_and(|old| old != id) {
            // another mouse answers now: State must not keep the first one's settings
            self.saved.clear();
            cx.update(forget);
        }
        self.ident = Some(id);
        if model_name(id).is_none() {
            // it was asleep when connected: now that it answers, let go so its own driver can take it
            self.release();
            self.foreign = true;
            cx.update(forget);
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

    /// Battery tick: a mouse that did not answer CheckPsd before (asleep when connected) is identified now.
    fn refresh_model(&mut self, cx: &Ctx) {
        if self.ident.is_none() && self.identify(QUICK).is_some() {
            self.read_all(cx);
        }
    }

    /// One-field changes (tray stage / polling, battery saver) start from the mouse, not from State.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.ident.is_some_and(|id| model_name(id).is_some()) {
            return Err(UNKNOWN_MODEL.into());
        }
        let img = self.read_for_state(FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &img, Event::Changed);
        let set = parse(&img);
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
        if !self.ident.is_some_and(|id| model_name(id).is_some()) {
            self.status = 0;
            return;
        }
        let status = std::mem::take(&mut self.status);
        // a button can switch the onboard profile: everything else changes with it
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
        check_settings(&CAPS, CAPS.dpi_max, &for_check(&new), &parse(&img))?;
        let want = patch(&img, &new)?;
        self.write_image(cx, &img, &diff(&img, &want))
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let img = self.image_to_change(cx, None)?;
        let writes = keys::light_writes(&img, new)?;
        if !writes.is_empty() {
            self.backup(cx, false)?;
        }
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
        if !self.ident.is_some_and(|id| model_name(id).is_some()) {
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

/// The six buttons in the window's eight slots; the wheel is not configurable here, so it shows the stock layout.
fn all_slots(b: &[Button; keys::KEY_COUNT]) -> [Button; 8] {
    std::array::from_fn(|i| b.get(i).copied().unwrap_or(DEFAULT_BUTTONS[i]))
}

/// State must not keep another mouse's contents.
fn forget(s: &mut crate::device::State) {
    s.settings = None;
    s.buttons = None;
    s.light = None;
    s.profile = None;
}

/// `img` after `writes` (all inside it).
fn patched(img: &[u8], writes: &[keys::Write]) -> Vec<u8> {
    let mut out = img.to_vec();
    for (a, d) in writes {
        out[*a..a + d.len()].copy_from_slice(d);
    }
    out
}

/// What the places of `writes` inside the image hold now.
fn held(img: &[u8], writes: &[keys::Write]) -> Vec<keys::Write> {
    writes.iter().filter_map(|(a, d)| img.get(*a..a + d.len()).map(|b| (*a, b.to_vec()))).collect()
}

pub fn hex_text(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02X}")).collect()
}

pub fn backup_failed(e: String) -> String {
    format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}")
}

/// Keeps `data`, what a mouse holds before Wispmouse changes it, in the config folder (the file layout of
/// `Compx::backup`). Files are never replaced and the same content is not saved twice. Also used by atlas3315.
pub fn save_backup(id: &str, profile: Option<u8>, what: &str, data: serde_json::Value) -> Result<(), String> {
    // tests keep their own folder: CONFIG_DIR is shared with the tests of the other drivers
    let dir = if cfg!(test) { Some(std::env::temp_dir().join(format!("wisp-{id}-{}", std::process::id()))) } else { CONFIG_DIR.get().cloned() };
    let dir = dir.ok_or_else(|| backup_failed("folder config tidak ada".into()))?;
    write_backup(&dir.join("mouse-backup"), id, profile, what, data)
}

fn write_backup(dir: &std::path::Path, id: &str, profile: Option<u8>, what: &str, data: serde_json::Value) -> Result<(), String> {
    let profile = profile.map_or("x".to_string(), |p| p.to_string());
    let name = format!("{id}-profil{profile}-{what}-");
    let same = |p: std::path::PathBuf| {
        let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        old.is_some_and(|o| o["flash"] == data)
    };
    let had = std::fs::read_dir(dir).into_iter().flatten().flatten();
    if had.filter(|e| e.file_name().to_string_lossy().starts_with(&name)).any(|e| same(e.path())) {
        return Ok(());
    }
    let now = crate::history::now();
    let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
    let file = serde_json::json!({ "mouse": id, "profile": profile, "time": now, "flash": data });
    let tmp = path.with_extension("tmp");
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&tmp, file.to_string()))
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(|e| backup_failed(e.to_string()))
}

// ---------- other Vortex Series mice (detected only) ----------
//
// Mice whose official Vortex software was read (statically, never run) but whose settings cannot be written
// safely: nothing is sent and nothing is read, the mouse is only shown by name and cable / receiver.
//
// - Inno X2 (= Inno X2 V2, the same installer) and ONI R1: XinMaiGao "Wireless" apps (`Mouse.exe` +
//   `hiddriver_1/2.dll`) call Set_VIDPID(0x1D57, 0xFA61) and Set_VIDPID(0x1D57, 0xFA60). They only write whole
//   settings blocks (Beken feature reports 04 / 05 / 06 / 09 / 0C on usage page 0x000B) and never call
//   HidD_GetFeature, so there is no read to check a write against. Both mice use the same two PIDs and cannot be
//   told apart without listening to the mouse, so the cable is shown as "Inno X2 / ONI R1". Their receiver
//   1D57:FA60 is also the ATLAS 3315 and Ignix V2 receiver; the ATLAS driver (earlier in the list) takes it, so
//   it is not claimed here.
// - ONI X1: OEM app `OemDrv.exe`, Cfg.ini `Protocol=3`, `devVID=0x088D devPID=0x062E` (cable),
//   `devVID_Wireless=0x089D devPID_Wireless=0x062F` (receiver). Protocol 3 is not analysed yet.
// - GX770: OEM app `OemDrv.exe`, Cfg.ini `VID = 0x2EA8`, `PID = 0x2203` (wired). Protocol not analysed yet.
// - GX107 (Cfg.ini 258A:0027) is left out: that Sinowealth PID is used by many other mice.

const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

/// One detectable mouse interface.
struct Seen {
    vid: u16,
    pid: u16,
    name: &'static str,
    dongle: bool,
}

/// In order of preference: cables before receivers.
const SEEN: [Seen; 4] = [
    Seen { vid: 0x1D57, pid: 0xFA61, name: "Inno X2 / ONI R1", dongle: false },
    Seen { vid: 0x088D, pid: 0x062E, name: "ONI X1", dongle: false },
    // Rexus Arsa / Daxa Air (wired) / Daxa Air II (wired) use this id too: nothing tells them apart without sending
    Seen { vid: 0x2EA8, pid: 0x2203, name: "GX770 / Rexus", dongle: false },
    Seen { vid: 0x089D, pid: 0x062F, name: "ONI X1", dongle: true },
];

pub static CAPS_X2: Caps = Caps {
    id: "vortex-other",
    name: "Vortex Series",
    models: &[
        "Inno X2 / Inno X2 V2 (terdeteksi saja, lewat kabel)",
        "ONI R1 (terdeteksi saja, lewat kabel)",
        "ONI X1 (terdeteksi saja)",
        "GX770 / Rexus (terdeteksi saja)",
    ],
    verified: false,
    settings: false,
    dpi_min: 0,
    dpi_max: 0,
    dpi_step: 1,
    rates_hz: &[],
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 0,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: super::NO_ONBOARD,
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    // nothing is ever written, so the official apps (`Mouse.exe`, `OemDrv.exe`: common names) need no guard
    official_exe: None,
    usb_ids: &[(0x1D57, 0xFA61), (0x088D, 0x062E), (0x2EA8, 0x2203), (0x089D, 0x062F)],
};

/// The first known interface that is plugged in (cables first); `plugged` lists (VID, PID).
fn x2_pick(plugged: &[(u16, u16)]) -> Option<&'static Seen> {
    SEEN.iter().find(|m| plugged.contains(&(m.vid, m.pid)))
}

fn plugged_now() -> Vec<(u16, u16)> {
    let mut vids: Vec<u16> = SEEN.iter().map(|m| m.vid).collect();
    vids.sort();
    vids.dedup();
    vids.into_iter().flat_map(|v| hid::pids_of(v).into_iter().map(move |p| (v, p))).collect()
}

/// Detected-only Vortex Series mice: no HID handle is opened, no byte is sent.
#[derive(Default)]
pub struct VortexDetected {
    mouse: Option<&'static Seen>,
}

/// Registered in `mod.rs` under its first name.
pub type InnoX2 = VortexDetected;

impl Driver for VortexDetected {
    fn caps(&self) -> &'static Caps {
        &CAPS_X2
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let Some(m) = x2_pick(&plugged_now()) else { return Connect::Absent };
        self.mouse = Some(m);
        cx.update(|s| {
            s.connected = true;
            s.responding = true;
            s.cable = !m.dongle;
            s.mode = Some(if m.dongle { MODE_DONGLE } else { MODE_CABLE }.into());
            s.error = None;
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.mouse.is_some()
    }

    fn release(&mut self) {
        self.mouse = None;
    }

    /// Our interface left, or a preferred one (the cable) came in.
    fn plug_changed(&mut self) -> bool {
        let Some(m) = self.mouse else { return false };
        x2_pick(&plugged_now()).map(|n| (n.vid, n.pid)) != Some((m.vid, m.pid))
    }

    fn read_all(&mut self, cx: &Ctx) {
        let Some(m) = self.mouse else { return };
        let model = m.name.to_string();
        let receiver = if m.dongle { MODE_DONGLE.into() } else { String::new() };
        cx.update(|s| {
            s.firmware = Some(Firmware { name: model.clone(), receiver, mouse: String::new(), model, max_dpi: 0 });
            s.responding = true;
            s.error = None;
        });
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Err("Mouse Vortex Series ini belum bisa diatur di Wispmouse (terdeteksi saja).".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Frames byte for byte as OemDrv.exe builds them: SendCommand puts report ID 8 before the 15/16 payload
    /// bytes and sets byte 16 = 0x55 - sum(bytes 0..15); the payloads are those of GetConnectStatus, GetBattery,
    /// ReadEEPROM / WriteEEPROM (cmd, 0, addrHi, addrLo, len, data) and CheckPsd (01, 0, 0, 0, 8, 4 random).
    #[test]
    fn frames_match_official() {
        assert_eq!(hex(&req_online()), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_read(0, 10)), "08 08 00 00 00 0A 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&req_read(180, 10)), "08 08 00 00 B4 0A 00 00 00 00 00 00 00 00 00 00 87");
        assert_eq!(hex(&req_check_psd([1, 2, 3, 4])), "08 01 00 00 00 08 01 02 03 04 00 00 00 00 00 00 3A");
        assert_eq!(hex(&req_check_psd([100, 37, 1, 64])), "08 01 00 00 00 08 64 25 01 40 00 00 00 00 00 00 7A");
        // SetProfile field writes: [v, 0x55 - v]
        assert_eq!(hex(&req_write(A_RATE, &[1, 0x54])), "08 07 00 00 00 02 01 54 00 00 00 00 00 00 00 00 EF");
        assert_eq!(hex(&req_write(A_RATE, &[8, 0x4D])), "08 07 00 00 00 02 08 4D 00 00 00 00 00 00 00 00 EF");
        assert_eq!(hex(&req_write(A_STAGE, &[2, 0x53])), "08 07 00 00 04 02 02 53 00 00 00 00 00 00 00 00 EB");
        assert_eq!(hex(&req_write(A_LOD, &[2, 0x53])), "08 07 00 00 0A 02 02 53 00 00 00 00 00 00 00 00 E5");
        assert_eq!(hex(&req_write(A_DEBOUNCE, &[8, 0x4D])), "08 07 00 00 A9 02 08 4D 00 00 00 00 00 00 00 00 46");
        assert_eq!(hex(&req_write(A_SLEEP, &[6, 0x4F])), "08 07 00 00 AD 02 06 4F 00 00 00 00 00 00 00 00 42");
        assert_eq!(hex(&req_write(A_ANGLE_SNAP, &[1, 0x54])), "08 07 00 00 AF 02 01 54 00 00 00 00 00 00 00 00 40");
        assert_eq!(hex(&req_write(A_RIPPLE, &[1, 0x54])), "08 07 00 00 B1 02 01 54 00 00 00 00 00 00 00 00 3E");
        // one DPI record per write (stage 1 = 800, stage 6 = 26000)
        let d800 = SENSOR.encode_dpi(800);
        assert_eq!(hex(&req_write(A_DPI, &d800)), "08 07 00 00 0C 04 0F 0F 00 37 00 00 00 00 00 00 E1");
        let d26k = SENSOR.encode_dpi(26000);
        assert_eq!(hex(&req_write(A_DPI + 20, &d26k)), "08 07 00 00 20 04 07 07 88 BF 00 00 00 00 00 00 CD");
        for f in [req_online(), req_battery(), req_read(0, 10), req_read(180, 10), req_check_psd([1, 2, 3, 4])] {
            assert!(allowed(&f), "{}", hex(&f));
        }
        for (a, b) in [(A_RATE, vec![1, 0x54]), (A_DEBOUNCE, vec![8, 0x4D]), (A_DPI, d800.to_vec()), (A_DPI + 20, d26k.to_vec())] {
            assert!(allowed(&req_write(a, &b)));
        }
    }

    /// The official per-stage DPI writer for sensor 0x3395 (below 26100 DPI: code = dpi / 50 - 1, no "mul" bit;
    /// flags = (yHi << 2) << 4 | xHi << 2; check = 0x55 - flags - y - x) and its reader ((code + 1) * 50, doubled
    /// when the mul bit is set), redone here from the disassembly: the reused encoder must give the same bytes.
    #[test]
    fn dpi_records_match_official() {
        for dpi in (DPI_MIN..=DPI_MAX).step_by(50) {
            let code = dpi / 50 - 1;
            let (lo, hi) = ((code & 0xFF) as u8, ((code >> 8) & 0x0F) as u8);
            let flags = (hi << 2) << 4 | hi << 2;
            let ck = 0x55u8.wrapping_sub(flags).wrapping_sub(lo).wrapping_sub(lo);
            let rec = [lo, lo, flags, ck];
            assert_eq!(SENSOR.encode_dpi(dpi), rec, "{dpi}");
            assert_eq!(decode_dpi(&rec), Some(dpi), "{dpi}");
            let x = lo as u32 | (((flags >> 2) & 3) as u32) << 8;
            assert_eq!((x + 1) * 50, dpi as u32);
        }
        // records we would not write ourselves are not shown (and so never written back)
        assert_eq!(decode_dpi(&[0, 0, 0, 0x55]), None, "50 DPI: below the reused encoder's floor");
        assert_eq!(decode_dpi(&[0x0F, 0x1F, 0x00, 0x27]), None, "x != y");
        assert_eq!(decode_dpi(&[0x0F, 0x0F, 0x00, 0x38]), None, "bad check");
        assert_eq!(decode_dpi(&[0x81, 0x81, 0x89, 0x00]), None, "unit-100 record above 26000");
    }

    /// Polling codes of the official writer (1000 -> 1, 500 -> 2, 250 -> 4, 125 -> 8) and reader.
    #[test]
    fn rate_codes() {
        for (hz, code) in [(125u16, 8u8), (250, 4), (500, 2), (1000, 1)] {
            let idx = rate_idx(code).unwrap();
            assert_eq!(CAPS.rates_hz[idx as usize - 1], hz);
            assert_eq!((1000 / hz) as u8, code);
        }
        for code in [0, 3, 16, 32, 64] {
            assert_eq!(rate_idx(code), None);
        }
    }

    #[test]
    fn whitelist() {
        // never: factory reset (09), driver status (02), status (0A), 0F (another app's profile command), version (12),
        // upgrade (5A/5B) and every other command
        let used = [CHECK_PSD, ONLINE, BATTERY, FLASH_WRITE, FLASH_READ, PROFILE_READ, PROFILE_SET];
        for cmd in (0u8..=0xFF).filter(|c| !used.contains(c)) {
            let mut f = req_online();
            f[1] = cmd;
            f[16] = check(&f[..16]);
            assert!(!allowed(&f), "cmd {cmd:02X}");
        }
        let bad = [
            req_write(A_COUNT, &[0, 0x55]),            // stage count 1..6
            req_write(A_COUNT, &[7, 0x4E]),
            req_write(A_COUNT, &[5, 0x4F]),
            req_write(0xAB, &[1, 0x54]),               // motion sync (hidden by the official app)
            req_write(A_LIGHT_MOVING, &[2, 0x53]),
            req_write(0x60, &[1, 2, 0, 0x52]),         // left button
            req_write(0x2C, &[255, 0, 0, 0x57]),       // DPI colour, bad check
            req_set_profile(5),
            req_write(0x54, &[0; 10]),                 // lights
            req_write(A_DPI + 24, &SENSOR.encode_dpi(800)), // 7th DPI slot
            req_write(A_RATE, &[16, 0x45]),            // 2000 Hz
            req_write(A_RATE, &[1, 0x55]),             // bad check
            req_write(A_STAGE, &[6, 0x4F]),            // stage 7
            req_write(A_LOD, &[3, 0x52]),
            req_write(A_DEBOUNCE, &[31, 0x36]),
            req_write(A_SLEEP, &[5, 0x50]),
            req_write(A_RIPPLE, &[2, 0x53]),
            req_write(A_DPI, &[0x0F, 0x0F, 0x00, 0x38]), // bad DPI check
            req_write(A_DPI, &[0x0F, 0x1F, 0x00, 0x27]), // x != y
            req_write(A_DPI + 1, &[0x0F, 0x0F, 0x00, 0x37]), // not on a record boundary
            req_write(A_DEBOUNCE, &[8, 0x4D, 0, 0x55]),  // two fields in one write
            req_read(185, 10),                          // past the image
            req_read(0x1B8, 10),                        // past the shortcuts
            req_read(0xBFC, 10),                        // past the macros
            req_read(0, 11),
            req_read(0, 0),
            req_check_psd([0, 1, 1, 1]),
            req_check_psd([101, 1, 1, 1]),
        ];
        for f in bad {
            assert!(!allowed(&f), "{}", hex(&f));
        }
        let mut f = req_online();
        f[16] ^= 1;
        assert!(!allowed(&f));
        let mut f = req_read(0, 10);
        f[7] = 1;
        f[16] = check(&f[..16]);
        assert!(!allowed(&f), "data bytes in a read");
        let mut f = req_check_psd([1, 2, 3, 4]);
        f[12] = 1;
        f[16] = check(&f[..16]);
        assert!(!allowed(&f), "more than 4 challenge bytes");
    }

    /// GetCurProfile / SetCurProfile as the app builds them (0x4518F0: cmd 10, length 1, the list index).
    #[test]
    fn profile_frames() {
        assert_eq!(hex(&req_profile()), "08 0E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3F");
        assert_eq!(hex(&req_set_profile(1)), "08 10 00 00 00 01 00 00 00 00 00 00 00 00 00 00 3C");
        assert_eq!(hex(&req_set_profile(4)), "08 10 00 00 00 01 03 00 00 00 00 00 00 00 00 00 39");
        assert!(allowed(&req_profile()) && (1..=PROFILES).all(|n| allowed(&req_set_profile(n))));
        let mut two = req_set_profile(1);
        two[7] = 1;
        two[16] = check(&two[..16]);
        assert!(!allowed(&two));
    }

    /// Everything the codec writes and the driver reads passes the whitelist, up to the largest macro.
    #[test]
    fn onboard_frames_pass() {
        use crate::protocol::{MacroEvent, MacroKind};
        let ev: Vec<_> = (0..70).map(|i| MacroEvent { kind: MacroKind::Key, code: 4, down: i % 2 == 0, delay: 1 }).collect();
        for slot in 1..keys::KEY_COUNT {
            for (a, d) in keys::macro_writes(slot, &[], "x", &ev).unwrap() {
                assert!(allowed(&req_write(a, &d)), "{a:X}");
            }
        }
        let img = image();
        let records = &img[keys::KEYS_ADDR..keys::KEYS_ADDR + keys::KEYS_LEN];
        let mut want = keys::decode_buttons(records, &Default::default());
        want[1..].copy_from_slice(&[[0x10, 1, 6, 0], [0x30, 0xE9, 0, 0], [0x70, 3, 1, 2], [0, 0, 0, 0], [0x21, 0x55, 0, 0]]);
        let writes = keys::button_writes(records, &Default::default(), &want).unwrap();
        assert!(writes.len() >= 7 && writes.iter().all(|(a, d)| allowed(&req_write(*a, d))));
        let light = Light { effect: Some(2), brightness: Some(3), speed: Some(1), colors: vec![Some("#102030".into())] };
        let w = keys::light_writes(&img, &light).unwrap();
        assert!(w.len() == 2 && w.iter().all(|(a, d)| allowed(&req_write(*a, d))));
        let after = patched(&img, &w);
        assert_eq!(keys::parse_light(&after).colors[0].as_deref(), Some("#102030"));
        assert_eq!(patched(&after, &held(&img, &w)), img, "a roll-back puts the old bytes back");
        for (from, to) in [(0, IMAGE), (0x100, 0x1C0), (0x300, 0xC00)] {
            assert!(allowed(&req_read(from, 10)) && allowed(&req_read(to - 10, 10)) && !allowed(&req_read(to - 9, 10)));
        }
        assert_eq!(all_slots(&want)[6..], DEFAULT_BUTTONS[6..]);
    }

    /// An Inno X1 in memory: four profiles with their own flash.
    pub struct Sim {
        flash: Vec<Vec<u8>>,
        profile: usize,
        writes: Vec<usize>,
        /// This write from now is not answered, the ones after it are.
        skip: Option<usize>,
        /// This write from now is answered but not stored.
        lose: Option<usize>,
        /// What CheckPsd answers.
        cid: (u8, u8),
    }

    impl Sim {
        fn new() -> Sim {
            let mut img = image();
            for (i, rec) in [[1, 1, 0], [1, 2, 0], [1, 4, 0], [1, 8, 0], [1, 16, 0], [2, 1, 0]].iter().enumerate() {
                img[0x60 + 4 * i..0x63 + 4 * i].copy_from_slice(rec);
                img[0x63 + 4 * i] = check(rec);
            }
            img[0x4C..0x52].copy_from_slice(&[0, 0x55, 0x80, 0xD5, 3, 0x52]);
            img.resize(0xC00, 0xFF);
            let mut flash = vec![img; 4];
            put_pair(&mut flash[2], A_STAGE, 0);
            Sim { flash, profile: 0, writes: vec![], skip: None, lose: None, cid: (0x46, 0x01) }
        }

        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            let mut r = *f;
            r[0] = REPLY_ID;
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            let count = |c: &mut Option<usize>| {
                let hit = *c == Some(0);
                *c = c.and_then(|n| n.checked_sub(1));
                hit
            };
            match f[1] {
                FLASH_READ => r[6..6 + n].copy_from_slice(&self.flash[self.profile][a..a + n]),
                FLASH_WRITE => {
                    if count(&mut self.skip) {
                        return Err("mouse tidak menjawab".into());
                    }
                    self.writes.push(a);
                    if !count(&mut self.lose) {
                        self.flash[self.profile][a..a + n].copy_from_slice(&f[6..6 + n]);
                    }
                }
                CHECK_PSD => (r[10], r[11]) = self.cid,
                PROFILE_READ => r[6] = self.profile as u8,
                PROFILE_SET => self.profile = f[6] as usize,
                ONLINE => r[6] = 1,
                BATTERY => r[6] = 80,
                _ => return Err("mouse tidak menjawab".into()),
            }
            Ok(r)
        }
    }

    fn cx() -> Ctx {
        Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    /// The whole path on a simulated mouse: read, back up, write in the app's order, read back, roll back.
    #[test]
    fn simulated_mouse() {
        use crate::protocol::{MacroEvent, MacroKind};
        let cx = cx();
        let mut d = Inno { sim: Some(Sim::new()), ..Default::default() };
        let dir = std::env::temp_dir().join(format!("wisp-inno-x1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let saved = || std::fs::read_dir(dir.join("mouse-backup")).map_or(0, |d| d.count());
        macro_rules! sim { () => { d.sim.as_mut().unwrap() } }
        macro_rules! sent { () => { std::mem::take(&mut sim!().writes) } }
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.battery.unwrap().percent), (Some(1), Some(DEFAULT_BUTTONS), Some(80)));
        assert_eq!(st.light.as_ref().unwrap().effect, Some(0));

        // settings go out without a copy; light and buttons save one first
        let mut set = st.settings.unwrap();
        set.extras.insert("light_off_moving".into(), 1);
        d.apply_settings(&cx, set.clone()).unwrap();
        assert_eq!((sent!(), saved()), (vec![A_LIGHT_MOVING], 0));
        assert_eq!(cx.state().settings.unwrap().extras.get("light_off_moving"), Some(&1));
        let l = Light { effect: Some(2), colors: vec![None, Some("#0a0b0c".into())], ..Default::default() };
        d.apply_light(&cx, &l).unwrap();
        assert_eq!((sent!(), saved()), (vec![0x30, 0x4C], 1));
        let now = cx.state().light.unwrap();
        assert_eq!((now.effect, now.brightness, now.colors[1].as_deref()), (Some(2), Some(5), Some("#0a0b0c")));
        // a light write that gets lost is noticed and everything is put back
        let before = sim!().flash[0].clone();
        sim!().lose = Some(1);
        assert!(d.apply_light(&cx, &Light { effect: Some(1), colors: vec![Some("#010101".into())], ..Default::default() }).unwrap_err().contains("tidak cocok"));
        assert!(sim!().flash[0] == before);
        d.resync(&cx, QUICK, false);
        assert_eq!(cx.state().light.unwrap(), now);
        sent!();

        // the number of stages, and back
        let six = cx.state().settings.unwrap();
        d.apply_settings(&cx, Settings { dpi_count: 2, active_stage: 1, ..six.clone() }).unwrap();
        assert_eq!((cx.state().settings.unwrap().dpi_count, sim!().writes[0]), (2, A_COUNT));
        d.apply_settings(&cx, six.clone()).unwrap();
        assert_eq!(cx.state().settings.unwrap(), six);
        sent!();

        // a macro button needs its macro in the mouse first, in the slot of the button
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0x70, 3, 1, 2];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        let mac = |n: u16| Some(Macro { name: "Uji".into(), events: (0..n).map(|i| MacroEvent { kind: MacroKind::Key, code: 4, down: i % 2 == 0, delay: n }).collect() });
        assert!(d.upload_macro(&cx, &[mac(4)], &[]).unwrap_err().contains("slot 2..6"));
        assert!(sent!().is_empty());
        d.upload_macro(&cx, &[None, None, None, mac(4)], &[]).unwrap();
        assert!(sent!().iter().all(|a| (0x780..0x780 + 56).contains(a)));
        d.upload_macro(&cx, &[None, None, None, mac(4)], &[3]).unwrap();
        assert!(sent!().is_empty(), "already there");
        assert!(d.upload_macro(&cx, &[None, None, None, mac(6)], &[3]).unwrap_err().contains("tombol lain"));
        b[4] = [0x10, 1, 6, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(sent!(), [0x180, 0x18A, 0x6C, 0x70], "blocks before records");
        assert_eq!(cx.state().buttons, Some(b));
        b[4] = [0x10, 1, 7, 0]; // the record stays the same
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        for i in [0, 6] {
            let mut bad = b;
            bad[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, bad).is_err(), "{i}");
        }

        // a change that fails half way is put back, also a record this app cannot write (scroll)
        sim!().flash[0][0x68..0x6C].copy_from_slice(&[0x0B, 1, 0, 0x49]);
        d.read_all(&cx);
        let b = cx.state().buttons.unwrap();
        assert_eq!(b[2], [0xC0, 0x0B, 1, 0]);
        let before = sim!().flash[0].clone();
        let mut half = b;
        (half[1], half[2], half[4]) = ([0, 0, 0, 0], [0x20, 1, 0, 0], [0x10, 2, 9, 0]);
        for k in 0..4 {
            sim!().skip = Some(k);
            assert!(d.apply_buttons(&cx, half).is_err());
            assert!(sim!().flash[0] == before, "write {k}");
            assert_eq!(cx.state().buttons, Some(b));
            d.resync = None;
        }
        sim!().lose = Some(2);
        assert!(d.upload_macro(&cx, &[None, None, None, mac(8)], &[]).is_err());
        assert!(sim!().flash[0] == before, "the old macro is back");
        d.resync = None;

        // profile 3 has its own contents; one picked on the mouse itself stops a write meant for the old one
        d.set_profile(&cx, 3).unwrap();
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.settings.unwrap().active_stage), (Some(3), Some(DEFAULT_BUTTONS), 1));
        assert!(d.set_profile(&cx, 5).is_err() && d.set_profile(&cx, 0).is_err());
        sim!().profile = 0;
        sent!();
        assert_eq!(d.apply_settings(&cx, set).unwrap_err(), OTHER_PROFILE);
        assert!(sent!().is_empty());
        assert_eq!((cx.state().profile, cx.state().buttons), (Some(1), Some(b)));
        assert_eq!(saved(), 2, "one copy of the settings, one of the macros");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Rexus Daxa Air (CID 09) shares 25A7:FA7B/FA7C: connect leaves it alone, and one that was asleep then is let go
    /// as soon as it answers, without its settings being read.
    #[test]
    fn other_oemdrv_mouse_is_released() {
        assert!(ours(None) && ours(Some((0x46, 0x01))));
        for id in [(0x09, 0x01), (0x09, 0x05), (0x46, 0x02), (0, 1)] {
            assert!(!ours(Some(id)), "{id:?}");
        }
        let cx = cx();
        cx.update(|s| s.settings = Some(crate::protocol::DEFAULT_SETTINGS));
        let mut sim = Sim::new();
        sim.cid = (0x09, 0x01);
        let mut d = Inno { sim: Some(sim), ..Default::default() };
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!((st.settings, st.error), (None, None));
        assert!(d.ident.is_none() && d.foreign);
        assert!(d.plug_changed(), "the worker reconnects");
        assert!(!d.foreign);
        // nothing beyond who it is was asked
        assert!(d.sim.unwrap().writes.is_empty());
    }

    #[test]
    fn backup_files() {
        let dir = std::env::temp_dir().join(format!("wispmouse-inno-backup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let count = || std::fs::read_dir(&dir).map_or(0, |d| d.count());
        let data = |b: &[u8]| serde_json::json!({ "0000": hex_text(b) });
        for (b, n) in [([1u8, 2], 1), ([1, 2], 1), ([1, 3], 2)] {
            write_backup(&dir, "inno-x1", Some(2), "setting", data(&b)).unwrap();
            assert_eq!(count(), n, "same content once, never replaced");
        }
        write_backup(&dir, "inno-x1", None, "setting", data(&[1, 2])).unwrap();
        assert_eq!(count(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn image() -> Vec<u8> {
        let mut img = vec![0xFFu8; IMAGE];
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, 6);
        put_pair(&mut img, A_STAGE, 1);
        put_pair(&mut img, A_LOD, 1);
        for (n, d) in [400u16, 800, 1600, 2400, 3200, 6400].iter().enumerate() {
            img[A_DPI + 4 * n..A_DPI + 4 * n + 4].copy_from_slice(&SENSOR.encode_dpi(*d));
        }
        put_pair(&mut img, A_DEBOUNCE, 8);
        put_pair(&mut img, A_SLEEP, 6);
        put_pair(&mut img, A_ANGLE_SNAP, 0);
        img
    }

    #[test]
    fn read_modify_write() {
        let img = image();
        let s = parse(&img);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 6, 2, 8));
        assert_eq!(s.dpi, crate::protocol::stages([400, 800, 1600, 2400, 3200, 6400]));
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("sleep"), Some(&6));
        assert_eq!(s.extras.get("angle_snap"), Some(&0));
        assert!(!s.extras.contains_key("ripple"), "invalid stored value is left out");
        // unchanged settings write nothing
        assert!(diff(&img, &patch(&img, &s).unwrap()).is_empty());
        // stage 2 -> 1600, LOD 2, ripple on, 500 Hz, stage 4: exactly those fields, one frame each
        let mut n = s.clone();
        n.dpi[1] = 1600;
        n.extras.insert("lod".into(), 2);
        n.extras.insert("ripple".into(), 1);
        n.rate_idx = 3;
        n.active_stage = 4;
        let runs = diff(&img, &patch(&img, &n).unwrap());
        assert_eq!(
            runs,
            vec![
                (A_RATE, vec![2, 0x53]),
                (A_STAGE, vec![3, 0x52]),
                (A_LOD, vec![2, 0x53]),
                (A_DPI + 4, SENSOR.encode_dpi(1600).to_vec()),
                (A_RIPPLE, vec![1, 0x54]),
            ]
        );
        for (a, b) in &runs {
            assert!(allowed(&req_write(*a, b)));
        }
        assert!(patch(&img, &Settings { debounce_ms: 31, ..s.clone() }).is_err());
        assert!(patch(&img, &Settings { dpi: crate::protocol::stages([400, 26050, 1600, 2400, 3200, 6400]), ..s.clone() }).is_err());
        assert!(check_settings(&CAPS, CAPS.dpi_max, &for_check(&s), &s).is_ok());
    }

    /// What cannot be shown is 0 and kept: polling 2000 Hz, stage 7, a DPI record we would not write.
    /// `SetProfile` at `0x411FD5`: `[n, 0x55 - n]` at address 2, nothing else.
    #[test]
    fn stage_count() {
        assert!(CAPS.takes_stages(1) && CAPS.takes_stages(6) && !CAPS.takes_stages(7) && !CAPS.takes_stages(0));
        assert_eq!(hex(&req_write(A_COUNT, &[3, 0x52])), "08 07 00 00 02 02 03 52 00 00 00 00 00 00 00 00 ED");
        let img = image();
        let cur = parse(&img);
        assert_eq!((cur.dpi_count, cur.active_stage), (6, 2));
        // fewer: only the count; the stages past it keep their DPI, also when the window sends 0 for them
        let mut few = Settings { dpi_count: 3, ..cur.clone() };
        few.dpi[3..].fill(0);
        check_settings(&CAPS, CAPS.dpi_max, &for_check(&few), &cur).unwrap();
        let three = patch(&img, &few).unwrap();
        assert_eq!(diff(&img, &three), [(A_COUNT, vec![3, 0x52])]);
        assert_eq!(parse(&three), Settings { dpi_count: 3, ..cur.clone() });
        // the stage in use was dropped: count first, then the stage, as the app orders them
        let one = patch(&img, &Settings { dpi_count: 1, active_stage: KEEP, ..cur.clone() }).unwrap();
        assert_eq!(diff(&img, &one), [(A_COUNT, vec![1, 0x54]), (A_STAGE, vec![0, 0x55])]);
        assert_eq!(patch(&img, &Settings { dpi_count: 1, active_stage: 1, ..cur.clone() }).unwrap(), one);
        // more: 0 keeps what is stored in the new stage, a value is written
        let mut more = Settings { dpi_count: 5, active_stage: 5, ..parse(&three) };
        (more.dpi[3], more.dpi[4]) = (0, 1250);
        let five = patch(&three, &more).unwrap();
        assert_eq!(diff(&three, &five), [(A_COUNT, vec![5, 0x50]), (A_STAGE, vec![4, 0x51]), (A_DPI + 16, SENSOR.encode_dpi(1250).to_vec())]);
        assert_eq!(parse(&five).dpi[3], cur.dpi[3]);
        for (dpi_count, active_stage) in [(0, 1), (7, 1), (3, 4)] {
            assert!(patch(&img, &Settings { dpi_count, active_stage, ..cur.clone() }).is_err());
        }
    }

    #[test]
    fn unshowable_values_are_kept() {
        let mut img = image();
        put_pair(&mut img, A_RATE, 16);
        put_pair(&mut img, A_COUNT, 8);
        put_pair(&mut img, A_STAGE, 6);
        img[A_DPI + 8..A_DPI + 12].copy_from_slice(&[0, 0, 0, 0x55]); // 50 DPI
        let s = parse(&img);
        assert_eq!((s.rate_idx, s.active_stage, s.dpi_count, s.dpi[2]), (KEEP, KEEP, 6, KEEP_DPI));
        assert!(check_settings(&CAPS, CAPS.dpi_max, &for_check(&s), &s).is_ok());
        // a change elsewhere leaves polling, stage and that record exactly as stored
        let mut n = s.clone();
        n.debounce_ms = 4;
        assert_eq!(diff(&img, &patch(&img, &n).unwrap()), vec![(A_DEBOUNCE, vec![4, 0x51])]);
        // an explicit pick replaces them
        n.rate_idx = 4;
        n.active_stage = 1;
        n.dpi[2] = 1600;
        let runs = diff(&img, &patch(&img, &n).unwrap());
        assert_eq!(runs.iter().map(|(a, _)| *a).collect::<Vec<_>>(), vec![A_RATE, A_STAGE, A_DPI + 8, A_DEBOUNCE]);
        // a stage outside the shown count is refused
        n.active_stage = 7;
        assert!(patch(&img, &n).is_err());
    }

    /// Short or foreign reports are never indexed past their end.
    #[test]
    fn replies() {
        assert!(!is_reply(&[], ONLINE));
        assert!(!is_reply(&[9, 3, 0], ONLINE));
        assert!(!is_reply(&[8, 3, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], ONLINE), "report 8 is a request");
        let mut r = [0u8; LEN];
        r[0] = REPLY_ID;
        r[1] = BATTERY;
        r[6] = 73;
        r[7] = 1;
        assert!(is_reply(&r, BATTERY) && !is_reply(&r, ONLINE));
        assert_eq!(parse_battery(&r), Some(Battery { percent: Some(73), charging: true }));
        r[6] = 0xFF;
        assert_eq!(parse_battery(&r).unwrap().percent, None);
        assert_eq!(parse_battery(&r[..7]), None);
        assert_eq!(pair(&[1], 0), None);
        let short = vec![0u8; 20];
        let s = parse(&short);
        assert_eq!((s.rate_idx, s.dpi, s.active_stage), (KEEP, [KEEP_DPI; crate::protocol::STAGES], KEEP));
        assert!(patch(&short, &s).is_err(), "never writes from a short image");
    }

    #[test]
    fn challenge_and_models() {
        let mut d = Inno::default();
        for _ in 0..1000 {
            let c = d.challenge();
            assert!(c.iter().all(|b| (1..=100).contains(b)));
            assert!(allowed(&req_check_psd(c)));
        }
        assert_eq!(model_name((0x46, 0x01)), Some("Inno X1"));
        assert_eq!(model_name((0x46, 0x02)), None);
        assert_eq!(CAPS.usb_ids, &[(0x25A7, 0xFA7B), (0x25A7, 0xFA7C)]);
        assert!(!CAPS.verified && CAPS.settings && !CAPS.rates_hz.contains(&8000));
    }

    /// Audit B (inno 366): 0 % is no level and keeps the last known one; a silent connect names the ids it saw.
    #[test]
    fn zero_percent_and_absent_note() {
        let mut r = vec![0u8; LEN];
        r[6] = 0;
        r[7] = 1;
        assert_eq!(parse_battery(&r), Some(Battery { percent: None, charging: true }));
        r[6] = 1;
        assert_eq!(parse_battery(&r).unwrap().percent, Some(1));
        let prev = Battery { percent: Some(58), charging: false };
        assert_eq!(keep_level(Battery { percent: None, charging: true }, Some(&prev)), Battery { percent: Some(58), charging: true });
        assert_eq!(keep_level(Battery { percent: Some(40), charging: false }, Some(&prev)).percent, Some(40));
        assert_eq!(keep_level(Battery { percent: None, charging: false }, None).percent, None);
        let n = no_config_note(&[(0x25A7, 0xFA7B)]);
        assert!(n.contains("Inno X1 terdeteksi (25A7:FA7B)") && n.contains("tidak ditemukan"), "{n}");
    }

    #[test]
    fn x2_is_detected_only() {
        assert_eq!(CAPS_X2.usb_ids.len(), SEEN.len());
        assert!(SEEN.iter().all(|m| CAPS_X2.usb_ids.contains(&(m.vid, m.pid))));
        assert!(!CAPS_X2.settings && !CAPS_X2.verified && !CAPS_X2.battery && CAPS_X2.official_exe.is_none());
        assert!(CAPS_X2.id.starts_with("vortex"), "main.ts groups the brand by id");
        // the shared Beken receiver and the generic Sinowealth PID are never claimed
        assert!(!CAPS_X2.usb_ids.contains(&(0x1D57, 0xFA60)) && !CAPS_X2.usb_ids.contains(&(0x258A, 0x0027)));
        assert_eq!(x2_pick(&[(0x1D57, 0xFA60)]).map(|m| m.name), None);
        // shared with Rexus mice: a neutral name
        assert_eq!(x2_pick(&[(0x2EA8, 0x2203)]).map(|m| m.name), Some("GX770 / Rexus"));
        assert_eq!(x2_pick(&[(0x1D57, 0xFA60), (0x1D57, 0xFA61)]).map(|m| m.name), Some("Inno X2 / ONI R1"));
        let x1 = x2_pick(&[(0x089D, 0x062F)]).unwrap();
        assert!(x1.dongle && x1.name == "ONI X1");
        assert!(!x2_pick(&[(0x089D, 0x062F), (0x088D, 0x062E)]).unwrap().dongle, "cable first");
        let mut d = InnoX2::default();
        assert!(!d.is_open() && !d.plug_changed());
        d.mouse = Some(&SEEN[2]);
        assert!(d.is_open());
        d.release();
        assert!(!d.is_open());
    }
}
