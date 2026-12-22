// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/glorious-model-i/index.ts, src/drivers/glorious/model-i-hid.ts, captures/glorious-model-i-wired/profile-reports.hex, docs/glorious-model-i.md
//! Glorious Model I, the original wired one (USB 22D4:1503). Its own protocol, not the "classic" Glorious one.
//!
//! Evidence (OpenMouse): the vendor's `model_i_dll.dll` encoders, executed offline and compared byte for byte; Glorious
//! CORE's own Model I handler; and before/after reads of a physical Model I (Linux hidraw, Oct/Dec 2026), whose profile
//! reads are in the tests below. Details: docs/glorious-protocol.md.
//!
//! Transport: interface 1, usage page 0xFF01 usage 2, two numbered feature reports: `A1` (64 bytes with the id,
//! commands and short answers) and `A0` (1041 bytes, profile answers and the combined performance write). Every SET is
//! followed by a GET for its answer; byte [1] is the status (1 done, 3 / 4 busy: read again, never resend). The firmware
//! puts 0xA0 at [0] of every answer.
//!
//! Sent: active profile `A1 0B 03`, profile read `A1 0B 07 p`, profile select `A1 0B 04 p`, the combined performance
//! write `A0 0D 1F p` (polling, debounce, LOD, stage count, active stage, six X/Y pairs, six stage colours; angle snapping
//! carried over as stored) and the lighting write `A1 0C p`. Every write is read back whole and compared byte for byte
//! (the bytes the firmware is seen to change on its own are tolerated); a write the mouse does not take is sent again
//! (OpenMouse: about one in thirty leaves a blank profile until resent), and a write that still reads back wrong is
//! rolled back. Never sent: the one-setting commands `A1 0D 01..04` (acknowledged but not stored on hardware),
//! buttons, macros, firmware.
//!
//! The mouse answers a read with the profile it runs, whatever profile is asked for, so only the active profile is
//! read and changed (`State.profile`).

use std::time::{Duration, Instant};

use super::inno::{hex_text, save_backup};
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Lighting, Onboard, OTHER_PROFILE};
use crate::hid;
use crate::protocol::{Battery, Firmware, Light, Settings, STAGES};

const VID: u16 = 0x22D4;
const PID: u16 = 0x1503;
const PAGE: u16 = 0xFF01;
const USAGE: u16 = 0x0002;

pub const CMD_ID: u8 = 0xA1;
pub const CMD_LEN: usize = 64;
pub const BULK_ID: u8 = 0xA0;
pub const BULK_LEN: usize = 1041;
const STATUS_OK: u8 = 0x01;
const BUSY: [u8; 2] = [0x03, 0x04];

const G_PROFILE: u8 = 0x0B;
const G_LIGHT: u8 = 0x0C;
const G_PERF: u8 = 0x0D;
const OP_ACTIVE: u8 = 0x03;
const OP_ACTIVATE: u8 = 0x04;
const OP_READ: u8 = 0x07;
const OP_PERF: u8 = 0x1F;

const PROFILES: u8 = 3;
const MAX_STAGES: usize = 6;
const DPI_MIN: u16 = 100;
const DPI_MAX: u16 = 19000;
const DPI_STEP: u16 = 50;
/// What the stored-profile decoder accepts for a DPI value (OpenMouse `DPI_STORED_MIN`).
const DPI_STORED_MIN: u16 = 50;
/// (Hz, stored interval byte)
const RATES: [(u16, u8); 4] = [(125, 8), (250, 4), (500, 2), (1000, 1)];
const RATES_HZ: [u16; 4] = [125, 250, 500, 1000];
const DEBOUNCE: [u8; 9] = [0, 2, 4, 6, 8, 10, 12, 14, 16];
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
const EXTRAS: &[Extra] = &[Extra { key: "lod", label: "Lift-off distance", options: LOD }];

// stored profile (answer to A1 0B 07), buffer indexes with the marker at [0]
const O_PROFILE: usize = 16;
const O_RATE: usize = 17;
const O_DEBOUNCE: usize = 18;
const O_ANGLE: usize = 19;
const O_LOD: usize = 20;
const O_COUNT: usize = 21;
const O_ACTIVE: usize = 22;
const O_DPI: usize = 23;
const O_COLORS: usize = 48;
/// Set to the debounce by some performance writes; meaning unknown, so it may stay or take the debounce.
const O_DEBOUNCE_ECHO: usize = 69;
const O_LIGHT: usize = 147;
const LIGHT_LEN: usize = 45;
const LIGHT_SLOTS: usize = 13;
/// The firmware stored 0 here after every lighting write tried, whatever count was sent.
const O_LIGHT_COUNT: usize = 191;
const BODY: usize = 16;
const PERF_REGION: (usize, usize) = (O_RATE, 81);
const LIGHT_REGION: (usize, usize) = (O_LIGHT, O_LIGHT + LIGHT_LEN);

// wire effect ids (the DLL's translation of CORE's enum)
const FX_OFF: u8 = 0;
const FX_SINGLE: u8 = 1;
const FX_WAVE: u8 = 2;
const FX_BREATHING1: u8 = 4;
const FX_GLORIOUS: u8 = 16;
const FX_RAVE: u8 = 19;
/// Every effect the codec knows (the stored block is only decoded with one of these).
const FX_KNOWN: [u8; 9] = [0, 1, 2, 4, 6, 16, 17, 19, 21];
/// The ones offered: those OpenMouse wrote and read back on hardware.
const EFFECTS: &[(u8, &str)] = &[(FX_OFF, "Mati"), (FX_SINGLE, "Menyala"), (FX_BREATHING1, "Bernapas"), (FX_GLORIOUS, "Glorious"), (FX_WAVE, "Gelombang")];
const SPEED_FX: [u8; 3] = [FX_BREATHING1, FX_GLORIOUS, FX_WAVE];
/// CORE's Model I default for brightness and speed, used when the stored one is 0 (a chosen effect would be dark).
const DEFAULT_LEVEL: u8 = 60;

const ANSWER_MS: u64 = 80;
const BUSY_RETRY_MS: u64 = 50;
const BUSY_ATTEMPTS: usize = 4;
const STALE_READ_MS: [u64; 3] = [100, 250, 500];
const VERIFY_MS: [u64; 2] = [300, 1000];
const WRITE_ATTEMPTS: usize = 3;
const RESEND_MS: u64 = 500;
/// The DPI button changes the active stage without telling: the profile is read again this often (battery tick).
const REFRESH_EVERY: Duration = Duration::from_secs(30);
const MODE_CABLE: &str = "Kabel USB";
const NAME: &str = "Glorious Model I";

pub static CAPS: Caps = Caps {
    id: "glorious-model-i",
    name: NAME,
    models: &["Glorious Model I"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    rates_hz: &RATES_HZ,
    debounce_max: 16,
    debounce_opts: &DEBOUNCE,
    dpi_ranges: &[],
    max_stages: MAX_STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: EXTRAS,
    reset: false,
    onboard: Onboard {
        lighting: Some(Lighting { stage_colors: true, effects: EFFECTS, brightness: (1, 10), speed: (1, 10) }),
        stages_editable: true,
        profiles: PROFILES,
        ..super::NO_ONBOARD
    },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    // the process name of Glorious CORE is not proven: no guard
    official_exe: None,
    usb_ids: &[(VID, PID)],
};

fn pause(ms: u64) {
    if !cfg!(test) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

/// `A1 <group> <op> 00 00 <profile> <value>`, zero-padded to 64 bytes.
pub fn command(group: u8, op: u8, profile: u8, value: u8) -> [u8; CMD_LEN] {
    let mut f = [0u8; CMD_LEN];
    f[0] = CMD_ID;
    f[1] = group;
    f[2] = op;
    f[5] = profile;
    f[6] = value;
    f
}

fn rate_wire(hz: u16) -> Option<u8> {
    RATES.iter().find(|(h, _)| *h == hz).map(|(_, w)| *w)
}

fn rate_hz(wire: u8) -> Option<u16> {
    RATES.iter().find(|(_, w)| *w == wire).map(|(h, _)| *h)
}

fn u16le(r: &[u8], o: usize) -> u16 {
    r[o] as u16 | (r[o + 1] as u16) << 8
}

/// Framing and status of an answer (marker at [0]).
pub fn check_reply(r: &[u8], len: usize) -> Result<(), String> {
    if r.len() < len {
        return Err(format!("jawaban {} byte, mestinya {len}", r.len()));
    }
    if r[0] != BULK_ID && r[0] != CMD_ID {
        return Err(format!("jawaban diawali {:02X}", r[0]));
    }
    if r[1] != STATUS_OK {
        return Err(format!("mouse tidak mengonfirmasi (status {:02X})", r[1]));
    }
    Ok(())
}

/// A profile answer with no stage table: the "blank" answer a write sometimes leaves until it is sent again.
pub fn is_blank(r: &[u8]) -> bool {
    r.len() > O_COUNT && r[O_COUNT] == 0
}

pub fn decode_active(r: &[u8]) -> Result<u8, String> {
    check_reply(r, CMD_LEN)?;
    let p = r[16];
    if !(1..=PROFILES).contains(&p) {
        return Err(format!("profil aktif {p} tidak dikenal"));
    }
    Ok(p)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Lit {
    pub effect: u8,
    pub colors: [[u8; 3]; LIGHT_SLOTS],
    /// 0..100
    pub brightness: u8,
    /// 0..100
    pub speed: u8,
    /// minutes before the LEDs sleep, 255 never
    pub sleep: u8,
    pub count: u8,
}

fn lit_valid(l: &Lit) -> bool {
    FX_KNOWN.contains(&l.effect) && l.brightness <= 100 && l.speed <= 100 && (l.count as usize) <= LIGHT_SLOTS
}

fn decode_lighting(r: &[u8]) -> Option<Lit> {
    let b = &r[O_LIGHT..O_LIGHT + LIGHT_LEN];
    let l = Lit {
        effect: b[0],
        colors: std::array::from_fn(|i| [b[1 + i * 3], b[2 + i * 3], b[3 + i * 3]]),
        brightness: b[40],
        speed: b[42],
        sleep: b[43],
        count: b[44],
    };
    // a reserved byte that is not zero is a layout the codec has not seen
    (lit_valid(&l) && b[41] == 0).then_some(l)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub number: u8,
    pub rate_hz: u16,
    pub debounce: u8,
    pub angle: bool,
    pub lod_mm: u8,
    pub count: usize,
    /// 0-based; None when the mouse stores 0 (no active stage reported).
    pub active: Option<usize>,
    /// All six stored X/Y slots, disabled ones included.
    pub slots: [(u16, u16); MAX_STAGES],
    /// All six packed stage colours.
    pub colors: [[u8; 3]; MAX_STAGES],
    /// None when the stored block holds values the codec does not know.
    pub lighting: Option<Lit>,
}

/// The compact stored profile. Anything outside the layout seen on hardware is refused, so another firmware is never
/// edited by guesswork.
pub fn decode_profile(r: &[u8], expected: Option<u8>) -> Result<Profile, String> {
    check_reply(r, BULK_LEN)?;
    let bad = |what: &str| format!("{what} di mouse tidak dalam format yang dikenal");
    let number = r[O_PROFILE];
    if !(1..=PROFILES).contains(&number) || expected.is_some_and(|e| e != number) {
        return Err(bad("nomor profil"));
    }
    let rate = rate_hz(r[O_RATE]);
    if rate.is_none() || !DEBOUNCE.contains(&r[O_DEBOUNCE]) || r[O_ANGLE] > 1 || r[O_LOD] > 1 {
        return Err(bad("setting performa"));
    }
    let (count, active) = (r[O_COUNT] as usize, r[O_ACTIVE] as usize);
    if !(1..=MAX_STAGES).contains(&count) || active > count {
        return Err(bad("tabel stage DPI"));
    }
    let slots: [(u16, u16); MAX_STAGES] = std::array::from_fn(|i| (u16le(r, O_DPI + i * 4), u16le(r, O_DPI + i * 4 + 2)));
    let ok = |v: u16| (DPI_STORED_MIN..=DPI_MAX).contains(&v);
    if slots[..count].iter().any(|(x, y)| !ok(*x) || !ok(*y)) {
        return Err(bad("nilai DPI"));
    }
    Ok(Profile {
        number,
        rate_hz: rate.unwrap_or(1000),
        debounce: r[O_DEBOUNCE],
        angle: r[O_ANGLE] == 1,
        lod_mm: r[O_LOD] + 1,
        count,
        active: active.checked_sub(1),
        slots,
        colors: std::array::from_fn(|i| [r[O_COLORS + i * 3], r[O_COLORS + i * 3 + 1], r[O_COLORS + i * 3 + 2]]),
        lighting: decode_lighting(r),
    })
}

/// Everything the combined performance write carries (angle snapping is carried over as stored).
#[derive(Clone, Debug, PartialEq)]
pub struct Perf {
    pub rate_hz: u16,
    pub debounce: u8,
    pub lod_mm: u8,
    /// enabled stages: (x, y, colour)
    pub stages: Vec<(u16, u16, [u8; 3])>,
    /// 0-based
    pub active: usize,
}

/// The stored performance settings; None without an active stage.
pub fn perf_of(p: &Profile) -> Option<Perf> {
    Some(Perf {
        rate_hz: p.rate_hz,
        debounce: p.debounce,
        lod_mm: p.lod_mm,
        stages: (0..p.count).map(|i| (p.slots[i].0, p.slots[i].1, p.colors[i])).collect(),
        active: p.active?,
    })
}

fn perf_valid(t: &Perf) -> Result<(), String> {
    rate_wire(t.rate_hz).ok_or("polling rate tidak didukung")?;
    if !DEBOUNCE.contains(&t.debounce) {
        return Err("debounce harus genap 0..16 ms".into());
    }
    if !(1..=2).contains(&t.lod_mm) {
        return Err("lift-off harus 1 atau 2 mm".into());
    }
    if !(1..=MAX_STAGES).contains(&t.stages.len()) || t.active >= t.stages.len() {
        return Err("tabel stage DPI tidak valid".into());
    }
    if t.stages.iter().any(|(x, y, _)| !(DPI_STORED_MIN..=DPI_MAX).contains(x) || !(DPI_STORED_MIN..=DPI_MAX).contains(y)) {
        return Err(format!("DPI harus {DPI_MIN}..{DPI_MAX}"));
    }
    Ok(())
}

/// The stored profile expected after writing `t`: polling, debounce, LOD, count, active stage, the enabled X/Y slots
/// and their colours replaced; disabled slots and angle snapping kept. Byte 69 is not predicted (`O_DEBOUNCE_ECHO`).
pub fn with_perf(report: &[u8], t: &Perf) -> Result<Vec<u8>, String> {
    check_reply(report, BULK_LEN)?;
    perf_valid(t)?;
    let mut n = report[..BULK_LEN].to_vec();
    n[O_RATE] = rate_wire(t.rate_hz).unwrap_or(1);
    n[O_DEBOUNCE] = t.debounce;
    n[O_LOD] = t.lod_mm - 1;
    n[O_COUNT] = t.stages.len() as u8;
    n[O_ACTIVE] = t.active as u8 + 1;
    for (i, (x, y, c)) in t.stages.iter().enumerate() {
        n[O_DPI + i * 4..O_DPI + i * 4 + 4].copy_from_slice(&[*x as u8, (*x >> 8) as u8, *y as u8, (*y >> 8) as u8]);
        n[O_COLORS + i * 3..O_COLORS + i * 3 + 3].copy_from_slice(c);
    }
    Ok(n)
}

/// `Set_performance_settings`: `A0 0D 1F`, profile at [5], the stored bytes 17..46 at 16..45, then six colour records
/// `R G B 01 <stage>` five bytes apart from 50.
pub fn encode_perf(report: &[u8], t: &Perf) -> Result<Vec<u8>, String> {
    let e = with_perf(report, t)?;
    let mut f = vec![0u8; BULK_LEN];
    f[0] = BULK_ID;
    f[1] = G_PERF;
    f[2] = OP_PERF;
    f[5] = e[O_PROFILE];
    f[16..16 + 30].copy_from_slice(&e[O_RATE..O_DPI + MAX_STAGES * 4]);
    for i in 0..MAX_STAGES {
        f[50 + i * 5..53 + i * 5].copy_from_slice(&e[O_COLORS + i * 3..O_COLORS + i * 3 + 3]);
        f[53 + i * 5] = 1;
        f[54 + i * 5] = i as u8 + 1;
    }
    Ok(f)
}

/// The DLL clamps these two counts before sending.
fn effective_count(effect: u8, count: u8) -> u8 {
    match effect {
        FX_GLORIOUS => count.clamp(1, 7),
        FX_RAVE => count.clamp(1, 2),
        _ => count,
    }
}

/// The 45-byte block a profile stores at 147 after a lighting write.
pub fn light_storage(l: &Lit) -> [u8; LIGHT_LEN] {
    let mut b = [0u8; LIGHT_LEN];
    b[0] = l.effect;
    for (i, c) in l.colors.iter().enumerate() {
        b[1 + i * 3..4 + i * 3].copy_from_slice(c);
    }
    b[40] = l.brightness;
    b[42] = l.speed;
    b[43] = l.sleep;
    b[44] = effective_count(l.effect, l.count);
    b
}

/// `Update_lighting_settings`: `A1 0C`, profile at [5], effect 16, 13 colours 17..55, brightness 56, speed 58, sleep
/// 59, colour count 60.
pub fn encode_light(profile: u8, l: &Lit) -> Result<[u8; CMD_LEN], String> {
    if !(1..=PROFILES).contains(&profile) || !lit_valid(l) {
        return Err("pengaturan lampu tidak valid".into());
    }
    let mut f = command(G_LIGHT, 0, profile, 0);
    f[16..16 + LIGHT_LEN].copy_from_slice(&light_storage(l));
    Ok(f)
}

/// Whitelist, checked right before each SET: only the frames above, with values the protocol takes.
pub fn allowed(f: &[u8]) -> bool {
    let zero = |a: usize, b: usize| f.get(a..b).is_some_and(|s| s.iter().all(|&x| x == 0));
    let profile_ok = |p: u8| (1..=PROFILES).contains(&p);
    match (f.first(), f.len()) {
        (Some(&CMD_ID), CMD_LEN) => match (f[1], f[2]) {
            (G_PROFILE, OP_ACTIVE) => zero(3, CMD_LEN),
            (G_PROFILE, OP_READ | OP_ACTIVATE) => zero(3, 5) && profile_ok(f[5]) && zero(6, CMD_LEN),
            (G_LIGHT, 0) => {
                zero(3, 5)
                    && profile_ok(f[5])
                    && zero(6, 16)
                    && EFFECTS.iter().any(|(e, _)| *e == f[16])
                    && f[56] <= 100
                    && f[57] == 0
                    && f[58] <= 100
                    && (f[60] as usize) <= LIGHT_SLOTS
                    && zero(61, CMD_LEN)
            }
            _ => false,
        },
        // frame 16..46 = stored 17..47: rate, debounce, angle, LOD, count, active, six X/Y pairs from 22
        (Some(&BULK_ID), BULK_LEN) => {
            let (count, active) = (f[20] as usize, f[21] as usize);
            let dpi_ok = (0..count.min(MAX_STAGES)).all(|i| {
                let (x, y) = (u16le(f, 22 + i * 4), u16le(f, 24 + i * 4));
                (DPI_STORED_MIN..=DPI_MAX).contains(&x) && (DPI_STORED_MIN..=DPI_MAX).contains(&y)
            });
            let records = (0..MAX_STAGES).all(|i| f[53 + i * 5] == 1 && f[54 + i * 5] == i as u8 + 1);
            f[1] == G_PERF
                && f[2] == OP_PERF
                && zero(3, 5)
                && profile_ok(f[5])
                && zero(6, 16)
                && rate_hz(f[16]).is_some()
                && DEBOUNCE.contains(&f[17])
                && f[18] <= 1
                && f[19] <= 1
                && (1..=MAX_STAGES).contains(&count)
                && (1..=count).contains(&active)
                && dpi_ok
                && zero(46, 50)
                && records
                && zero(80, BULK_LEN)
        }
        _ => false,
    }
}

/// Indexes from 16 where two stored profiles differ.
fn differences(a: &[u8], b: &[u8]) -> Vec<usize> {
    let end = a.len().min(b.len()).min(BULK_LEN);
    (BODY..end).filter(|&i| a[i] != b[i]).collect()
}

/// Settings as the window shows them; the active stage is 1 while the mouse reports none.
pub fn settings_of(p: &Profile) -> Settings {
    let mut dpi = [0u16; STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(p.count) {
        *d = p.slots[i].0;
    }
    Settings {
        rate_idx: RATES_HZ.iter().position(|&r| r == p.rate_hz).map_or(0, |i| i as u8 + 1),
        dpi_count: p.count as u8,
        active_stage: p.active.map_or(1, |a| a as u8 + 1),
        dpi,
        scroll_reversed: false,
        debounce_ms: p.debounce,
        extras: [("lod".to_string(), p.lod_mm as u16)].into(),
    }
}

fn hex_color(c: &[u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn parse_color(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// A level 1..10 is ten percent; a stored value between the steps is shown as unknown (None: kept as it is).
fn level_of(v: u8) -> Option<u8> {
    (v % 10 == 0 && (10..=100).contains(&v)).then_some(v / 10)
}

pub fn light_of(p: &Profile) -> Light {
    let l = p.lighting.as_ref();
    Light {
        colors: (0..p.count).map(|i| Some(hex_color(&p.colors[i]))).collect(),
        effect: l.map(|l| l.effect).filter(|e| EFFECTS.iter().any(|(x, _)| x == e)),
        brightness: l.and_then(|l| level_of(l.brightness)),
        speed: l.and_then(|l| level_of(l.speed)),
    }
}

/// The performance table for `new`: a stage whose DPI is unchanged keeps its X/Y pair as stored (separate X/Y survive),
/// a changed one gets the value on both axes; every slot keeps the colour it stores.
pub fn perf_for(p: &Profile, new: &Settings) -> Result<Perf, String> {
    let rate_hz = *RATES_HZ.get((new.rate_idx as usize).checked_sub(1).ok_or("polling rate tidak valid")?).ok_or("polling rate tidak valid")?;
    let lod_mm = new.extras.get("lod").map_or(p.lod_mm as u16, |v| *v) as u8;
    let count = new.dpi_count as usize;
    if !(1..=MAX_STAGES).contains(&count) {
        return Err(format!("jumlah stage DPI harus 1..{MAX_STAGES}"));
    }
    let stages = (0..count)
        .map(|i| {
            let d = new.dpi[i];
            let (x, y) = if i < p.count && p.slots[i].0 == d { p.slots[i] } else { (d, d) };
            (x, y, p.colors[i])
        })
        .collect();
    let t = Perf { rate_hz, debounce: new.debounce_ms, lod_mm, stages, active: new.active_stage as usize - 1 };
    perf_valid(&t)?;
    Ok(t)
}

/// The lighting to write for `new`: a None field keeps what the mouse stores; a chosen effect never starts dark or
/// frozen (stored 0 becomes CORE's default 60). The 13 colour slots, LED sleep and colour count are carried over.
pub fn lit_for(cur: &Lit, new: &Light) -> Result<Lit, String> {
    let effect = new.effect.unwrap_or(cur.effect);
    if new.effect.is_some() && !EFFECTS.iter().any(|(e, _)| *e == effect) {
        return Err("efek lampu tidak dikenal".into());
    }
    let level = |v: Option<u8>| -> Result<Option<u8>, String> {
        match v {
            Some(l) if (1..=10).contains(&l) => Ok(Some(l * 10)),
            Some(_) => Err("tingkat lampu harus 1..10".into()),
            None => Ok(None),
        }
    };
    let mut l = cur.clone();
    l.effect = effect;
    l.brightness = match level(new.brightness)? {
        Some(b) => b,
        None if l.brightness == 0 && effect != FX_OFF => DEFAULT_LEVEL,
        None => l.brightness,
    };
    l.speed = match level(new.speed)? {
        Some(s) => s,
        None if l.speed == 0 && SPEED_FX.contains(&effect) => DEFAULT_LEVEL,
        None => l.speed,
    };
    Ok(l)
}

/// What a Model I is opened through: feature reports only. `hid::Device` in the app, a simulated mouse in the tests.
pub trait Port: Send {
    fn set_feature(&mut self, id: u8, data: &[u8]) -> Result<(), String>;
    fn get_feature(&mut self, id: u8) -> Result<Vec<u8>, String>;
}

impl Port for hid::Device {
    fn set_feature(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        hid::Device::set_feature(self, id, data)
    }
    fn get_feature(&mut self, id: u8) -> Result<Vec<u8>, String> {
        hid::Device::get_feature(self, id)
    }
}

/// One write: frame, what the profile should hold after it, the stored range it covers, and the bytes the firmware may
/// set on its own (index, values it may take).
struct Write<'a> {
    frame: &'a [u8],
    number: u8,
    before: &'a [u8],
    expected: &'a [u8],
    region: (usize, usize),
    tolerated: Vec<(usize, Vec<u8>)>,
}

#[derive(Default)]
pub struct GloriousModelI {
    dev: Option<Box<dyn Port>>,
    /// Profiles whose memory was saved to `mouse-backup` since the mouse was opened.
    saved: Vec<u8>,
    read_at: Option<Instant>,
    /// The mouse reported no active stage: settings writes wait until it does.
    no_active: bool,
}

impl GloriousModelI {
    fn port(&mut self) -> Result<&mut Box<dyn Port>, String> {
        self.dev.as_mut().ok_or_else(|| "mouse tidak terbuka".to_string())
    }

    fn send(&mut self, f: &[u8]) -> Result<(), String> {
        if !allowed(f) {
            return Err("frame ditolak whitelist Glorious Model I".into());
        }
        self.port()?.set_feature(f[0], &f[1..])?;
        pause(ANSWER_MS);
        Ok(())
    }

    /// An answer, marker first; a busy answer is read again, never re-requested.
    fn receive(&mut self, id: u8, len: usize, check: bool) -> Result<Vec<u8>, String> {
        let mut last = Vec::new();
        for attempt in 0..BUSY_ATTEMPTS {
            if attempt > 0 {
                pause(BUSY_RETRY_MS);
            }
            let raw = self.port()?.get_feature(id)?;
            last = if raw.len() >= len && (raw[0] == BULK_ID || raw[0] == CMD_ID) {
                raw
            } else {
                let mut v = vec![BULK_ID];
                v.extend(raw);
                v
            };
            if !BUSY.contains(&last.get(1).copied().unwrap_or(0)) {
                break;
            }
        }
        if check {
            check_reply(&last, len)?;
        } else if last.len() < len {
            return Err(format!("jawaban {} byte, mestinya {len}", last.len()));
        }
        last.truncate(len);
        Ok(last)
    }

    /// A read, asked again after short pauses when the answer does not fit; reads change nothing.
    fn read<T>(&mut self, f: impl Fn(&mut Self) -> Result<T, String>) -> Result<T, String> {
        for ms in STALE_READ_MS {
            if let Ok(v) = f(self) {
                return Ok(v);
            }
            pause(ms);
        }
        f(self)
    }

    fn read_active_profile(&mut self) -> Result<u8, String> {
        self.read(|d| {
            d.send(&command(G_PROFILE, OP_ACTIVE, 0, 0))?;
            decode_active(&d.receive(CMD_ID, CMD_LEN, true)?)
        })
    }

    fn profile_answer(&mut self, n: u8) -> Result<Vec<u8>, String> {
        self.send(&command(G_PROFILE, OP_READ, n, 0))?;
        let r = self.receive(BULK_ID, BULK_LEN, true)?;
        if r[O_PROFILE] != n && !is_blank(&r) {
            return Err(format!("mouse menjawab profil {} untuk profil {n}", r[O_PROFILE]));
        }
        Ok(r)
    }

    /// The answer to a profile read, which right after a write may be blank.
    fn profile_after(&mut self, n: u8) -> Result<Vec<u8>, String> {
        self.read(|d| d.profile_answer(n))
    }

    fn read_active(&mut self) -> Result<(u8, Vec<u8>, Profile), String> {
        let n = self.read_active_profile()?;
        let r = self.read(|d| {
            let r = d.profile_answer(n)?;
            if is_blank(&r) {
                return Err("mouse menjawab dengan blok setting kosong".into());
            }
            decode_profile(&r, Some(n))?;
            Ok(r)
        })?;
        let p = decode_profile(&r, Some(n))?;
        Ok((n, r, p))
    }

    /// Sends a write, reads the profile back and compares it with what the write should give. A blank answer or a
    /// refusal that left the profile unchanged sends it again (WRITE_ATTEMPTS). Returns what the mouse holds after.
    fn write(&mut self, w: &Write) -> Result<Vec<u8>, String> {
        let bulk = w.frame[0] == BULK_ID;
        let zero = |r: &[u8]| r[w.region.0..w.region.1].iter().all(|&b| b == 0);
        let blank = |r: &[u8]| is_blank(r) || (zero(r) && !zero(w.expected));
        let wrong = |after: &[u8]| -> Vec<usize> {
            differences(w.expected, after)
                .into_iter()
                .filter(|&i| !w.tolerated.iter().any(|(t, ok)| *t == i && ok.contains(&after[i])))
                .collect()
        };
        let mut status = STATUS_OK;
        let mut after = w.before.to_vec();
        let mut bad = Vec::new();
        for attempt in 0..WRITE_ATTEMPTS {
            if attempt > 0 {
                pause(RESEND_MS);
            }
            self.send(w.frame)?;
            status = self.receive(if bulk { BULK_ID } else { CMD_ID }, if bulk { BULK_LEN } else { CMD_LEN }, false)?[1];
            after = self.profile_after(w.number)?;
            if blank(&after) {
                // a single late answer clears on a second read; the stall does not
                pause(STALE_READ_MS[0]);
                after = self.profile_after(w.number)?;
                if blank(&after) {
                    continue;
                }
            }
            bad = wrong(&after);
            for ms in VERIFY_MS {
                if bad.is_empty() {
                    break;
                }
                pause(ms);
                after = self.profile_after(w.number)?;
                if blank(&after) {
                    break;
                }
                bad = wrong(&after);
            }
            if blank(&after) {
                continue;
            }
            if bad.is_empty() {
                return Ok(after);
            }
            if status != STATUS_OK && differences(w.before, &after).is_empty() {
                continue;
            }
            break;
        }
        if blank(&after) {
            return Err(format!("{NAME} berhenti melaporkan settingnya setelah perubahan (dikirim {WRITE_ATTEMPTS}x). Cabut-colok mouse lalu cek settingnya."));
        }
        let intended = differences(w.before, w.expected);
        let where_: Vec<String> = bad.iter().take(8).map(|i| i.to_string()).collect();
        Err(if bad.iter().any(|i| !intended.contains(i)) {
            format!("{NAME} mengubah setting yang tidak diminta (byte {})", where_.join(", "))
        } else if status != STATUS_OK {
            format!("{NAME} menolak perubahan (status {status:02X})")
        } else {
            format!("{NAME} mengonfirmasi tapi tidak menyimpan (byte {})", where_.join(", "))
        })
    }

    /// Saves the profile as the mouse holds it before its first change since the mouse was opened. No copy, no write.
    fn backup(&mut self, n: u8, report: &[u8]) -> Result<(), String> {
        if self.saved.contains(&n) {
            return Ok(());
        }
        save_backup(CAPS.id, Some(n), "setting", serde_json::json!({ "A0": hex_text(report) }))?;
        self.saved.push(n);
        Ok(())
    }

    fn publish(&mut self, cx: &Ctx, n: u8, p: &Profile) {
        self.no_active = p.active.is_none();
        self.read_at = Some(Instant::now());
        let (set, light) = (settings_of(p), light_of(p));
        cx.update(|s| {
            s.settings = Some(set);
            s.light = Some(light);
            s.profile = Some(n);
            s.responding = true;
            s.battery = None;
            s.battery_none = true;
        });
    }

    fn reread(&mut self, cx: &Ctx) -> Result<Settings, String> {
        match self.read_active() {
            Ok((n, _, p)) => {
                self.publish(cx, n, &p);
                Ok(settings_of(&p))
            }
            Err(e) => Err(e),
        }
    }

    /// Reads the mouse right before a change: refused when it runs another profile than the window shows.
    fn fresh_for_change(&mut self, cx: &Ctx) -> Result<(u8, Vec<u8>, Profile), String> {
        let shown = cx.state().profile;
        let (n, r, p) = self.read_active().map_err(|e| format!("baca setting gagal: {e}"))?;
        if shown.is_some_and(|s| s != n) {
            self.publish(cx, n, &p);
            return Err(OTHER_PROFILE.into());
        }
        Ok((n, r, p))
    }

    /// A performance write with read-back; the old table is written back when it does not read back as asked.
    fn write_perf(&mut self, n: u8, report: &[u8], p: &Profile, t: &Perf) -> Result<(), String> {
        let expected = with_perf(report, t)?;
        if differences(report, &expected).is_empty() {
            return Ok(());
        }
        self.backup(n, report)?;
        let frame = encode_perf(report, t)?;
        let w = Write {
            frame: &frame,
            number: n,
            before: report,
            expected: &expected,
            region: PERF_REGION,
            tolerated: vec![(O_DEBOUNCE_ECHO, vec![report[O_DEBOUNCE_ECHO], t.debounce])],
        };
        self.write(&w).map(|_| ()).map_err(|e| {
            let back = perf_of(p).is_some_and(|old| self.roll_back(n, report, &old).is_ok());
            super::after_rollback(e, back)
        })
    }

    /// Puts the stored performance table back (after a write that read back wrong).
    fn roll_back(&mut self, n: u8, report: &[u8], old: &Perf) -> Result<(), String> {
        let frame = encode_perf(report, old)?;
        let w = Write {
            frame: &frame,
            number: n,
            before: report,
            expected: report,
            region: PERF_REGION,
            tolerated: vec![(O_DEBOUNCE_ECHO, vec![report[O_DEBOUNCE_ECHO], old.debounce])],
        };
        self.write(&w).map(|_| ())
    }

    fn write_light(&mut self, n: u8, report: &[u8], cur: &Lit, l: &Lit) -> Result<(), String> {
        let mut expected = report.to_vec();
        expected[O_LIGHT..O_LIGHT + LIGHT_LEN].copy_from_slice(&light_storage(l));
        if differences(report, &expected).iter().all(|&i| i == O_LIGHT_COUNT) {
            return Ok(());
        }
        self.backup(n, report)?;
        let frame = encode_light(n, l)?;
        let tol = |f: &[u8]| vec![(O_LIGHT_COUNT, vec![report[O_LIGHT_COUNT], 0, f[60]])];
        let w = Write { frame: &frame, number: n, before: report, expected: &expected, region: LIGHT_REGION, tolerated: tol(&frame) };
        self.write(&w).map(|_| ()).map_err(|e| {
            let back = encode_light(n, cur).is_ok_and(|old| {
                let back = Write { frame: &old, number: n, before: report, expected: report, region: LIGHT_REGION, tolerated: tol(&old) };
                self.write(&back).is_ok()
            });
            super::after_rollback(e, back)
        })
    }

    fn after_change(&mut self, cx: &Ctx, r: Result<(), String>) -> Result<(), String> {
        match self.reread(cx) {
            Ok(_) => r,
            Err(e) => r.and(Err(format!("read-back gagal: {e}"))),
        }
    }
}

impl Driver for GloriousModelI {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let Some(path) = hid::find_collection(VID, PID, None, PAGE, Some(USAGE)) else { return Connect::Absent };
        match hid::Device::open_shared(&path) {
            Ok(d) => self.dev = Some(Box::new(d)),
            Err(e) => {
                cx.update(|s| s.error = Some(format!("{NAME}: {e}")));
                return Connect::Failed;
            }
        }
        self.saved.clear();
        // the read CORE sends first: the active profile
        match self.read_active_profile() {
            Ok(n) => {
                cx.update(|s| {
                    s.connected = true;
                    s.responding = true;
                    s.cable = true;
                    s.mode = Some(MODE_CABLE.into());
                    s.profile = Some(n);
                    s.battery_none = true;
                    s.error = None;
                });
                Connect::Ok
            }
            Err(e) => {
                self.release();
                cx.update(|s| s.error = Some(format!("{NAME} tidak menjawab: {e}")));
                Connect::Failed
            }
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.read_at = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.dev.is_some() && !hid::present(VID, PID)
    }

    fn read_all(&mut self, cx: &Ctx) {
        let fw = Firmware { name: NAME.into(), receiver: String::new(), mouse: String::new(), model: NAME.into(), max_dpi: DPI_MAX };
        match self.read_active() {
            Ok((n, _, p)) => {
                self.publish(cx, n, &p);
                cx.update(|s| {
                    s.firmware = Some(fw);
                    s.error = None;
                });
            }
            Err(e) => cx.update(|s| {
                s.firmware = Some(fw);
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    /// No battery: the battery tick is where the profile is read again (the DPI button changes the stage silently).
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.read_at.is_none_or(|t| t.elapsed() >= REFRESH_EVERY) {
            if let Err(e) = self.reread(cx) {
                cx.update(|s| s.error = Some(format!("baca setting gagal: {e}")));
            }
        }
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.reread(cx).map(Some).map_err(|e| format!("Mouse tidak menjawab; tidak ada yang ditulis ({e})"))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = cx.state().settings.clone().unwrap_or_else(|| new.clone());
        check_settings(&CAPS, DPI_MAX, &new, &cur)?;
        let (n, report, p) = self.fresh_for_change(cx)?;
        if p.active.is_none() {
            self.publish(cx, n, &p);
            return Err("Mouse belum melaporkan stage DPI aktif. Tekan tombol DPI di mouse, lalu coba lagi.".into());
        }
        let t = perf_for(&p, &new)?;
        let r = self.write_perf(n, &report, &p, &t);
        self.after_change(cx, r)
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let (n, report, p) = self.fresh_for_change(cx)?;
        // stage colours travel in the performance write
        let mut colors = p.colors;
        for (i, c) in new.colors.iter().enumerate().take(p.count) {
            if let Some(c) = c {
                colors[i] = parse_color(c).ok_or("warna harus #rrggbb")?;
            }
        }
        let mut r = Ok(());
        let mut report = report;
        if colors != p.colors {
            let Some(mut t) = perf_of(&p) else {
                self.publish(cx, n, &p);
                return Err("Mouse belum melaporkan stage DPI aktif. Tekan tombol DPI di mouse, lalu coba lagi.".into());
            };
            for (i, s) in t.stages.iter_mut().enumerate() {
                s.2 = colors[i];
            }
            r = self.write_perf(n, &report, &p, &t);
            if r.is_ok() {
                report = self.profile_after(n)?;
            }
        }
        if r.is_ok() && (new.effect.is_some() || new.brightness.is_some() || new.speed.is_some()) {
            let p = decode_profile(&report, Some(n))?;
            r = match &p.lighting {
                None => Err("Lampu di mouse tersimpan dalam format yang belum dikenal; tidak diubah.".into()),
                Some(cur) => lit_for(cur, new).and_then(|l| self.write_light(n, &report, cur, &l)),
            };
        }
        self.after_change(cx, r)
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=PROFILES).contains(&n) {
            return Err(format!("profil harus 1..{PROFILES}"));
        }
        let f = command(G_PROFILE, OP_ACTIVATE, n, 0);
        let mut result = Err("Mouse tidak mengonfirmasi ganti profil.".to_string());
        for attempt in 0..2 {
            if attempt > 0 {
                pause(RESEND_MS);
            }
            self.send(&f)?;
            let status = self.receive(CMD_ID, CMD_LEN, false)?[1];
            if self.read_active_profile()? == n {
                result = Ok(());
                break;
            }
            if status == STATUS_OK {
                break;
            }
        }
        self.read_all(cx);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn bytes(s: &str, len: usize) -> Vec<u8> {
        let mut v: Vec<u8> = s.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect();
        v.resize(len, 0);
        v
    }

    // OpenMouse captures/glorious-model-i-wired/profile-reports.hex (physical Model I), trailing zeros dropped
    const ACTIVE: &str = "a0 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01";
    const DPI_AFTER: &str = "a0 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 01 00 00 00 04 02 90 01 90 01 20 03 20 03 40 06 40 06 80 0c 80 0c 00 00 01 03 00 00 78 85 00 00 00 ff 00 00 ff 00 00 34 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 00 00 00 00 00 00 02 00 00 00 00 00 00 04 00 00 00 00 00 02 00 4a 00 00 00 00 00 10 00 00 00 00 00 00 08 00 00 00 00 00 08 f3 00 00 00 00 00 08 f1 00 00 00 00 00 0c 01 90 01 90 01 00 00 00 00 01 ff 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 64 00 3c ff";
    const DPI_AFTER_DEBOUNCE_4: &str = "a0 01 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 01 04 00 00 04 02 90 01 90 01 20 03 20 03 40 06 40 06 80 0c 80 0c 00 00 01 03 00 00 78 85 00 00 00 ff 00 00 ff 00 00 34 00 00 00 00 00 00 00 00 00 00 00 00 04 00 00 00 00 00 00 00 00 00 00 00 00 01 00 00 00 00 00 00 02 00 00 00 00 00 00 04 00 00 00 00 00 02 00 4a 00 00 00 00 00 10 00 00 00 00 00 00 08 00 00 00 00 00 08 f3 00 00 00 00 00 08 f1 00 00 00 00 00 0c 01 90 01 90 01 00 00 00 00 01 ff 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 64 00 3c ff";
    fn dpi_after() -> Vec<u8> {
        bytes(DPI_AFTER, BULK_LEN)
    }
    fn dpi_after_debounce_4() -> Vec<u8> {
        bytes(DPI_AFTER_DEBOUNCE_4, BULK_LEN)
    }

    #[test]
    fn capture_lines_line_up() {
        // the shared button bytes sit at 81..143 in both captured profiles
        let (a, b) = (dpi_after(), dpi_after_debounce_4());
        assert_eq!(a[81..148], b[81..148]);
        assert_eq!(differences(&a, &b), vec![O_DEBOUNCE, O_DEBOUNCE_ECHO]);
    }

    #[test]
    fn decodes_captured_profile() {
        assert_eq!(decode_active(&bytes(ACTIVE, CMD_LEN)), Ok(1));
        let p = decode_profile(&dpi_after(), Some(1)).unwrap();
        assert_eq!((p.number, p.rate_hz, p.debounce, p.angle, p.lod_mm), (1, 1000, 0, false, 1));
        assert_eq!((p.count, p.active), (4, Some(1)));
        assert_eq!(&p.slots[..4], &[(400, 400), (800, 800), (1600, 1600), (3200, 3200)]);
        assert_eq!(p.colors[0], [0x00, 0x00, 0xff]);
        let l = p.lighting.clone().unwrap();
        assert_eq!((l.effect, l.colors[0], l.brightness, l.speed, l.sleep, l.count), (FX_SINGLE, [0xff, 0, 0], 100, 60, 255, 0));
        let s = settings_of(&p);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 4, 2, 0));
        assert_eq!(s.dpi[..5], [400, 800, 1600, 3200, 0]);
        assert_eq!(s.extras.get("lod"), Some(&1));
        let light = light_of(&p);
        assert_eq!((light.effect, light.brightness, light.speed), (Some(FX_SINGLE), Some(10), Some(6)));
        assert_eq!(light.colors.len(), 4);
        // wrong profile, other layouts
        assert!(decode_profile(&dpi_after(), Some(2)).is_err());
        let mut odd = dpi_after();
        odd[O_RATE] = 3;
        assert!(decode_profile(&odd, None).is_err());
        let mut busy = dpi_after();
        busy[1] = 3;
        assert!(decode_profile(&busy, None).is_err());
        assert!(is_blank(&{
            let mut b = dpi_after();
            b[O_COUNT] = 0;
            b
        }));
    }

    #[test]
    fn performance_write_matches_the_captured_result() {
        // the captured debounce-4 write: everything as stored, debounce 4; the mouse also put 4 in byte 69
        let before = dpi_after();
        let p = decode_profile(&before, Some(1)).unwrap();
        let mut t = perf_of(&p).unwrap();
        t.debounce = 4;
        let expected = with_perf(&before, &t).unwrap();
        let after = dpi_after_debounce_4();
        assert_eq!(differences(&expected, &after), vec![O_DEBOUNCE_ECHO]);
        let f = encode_perf(&before, &t).unwrap();
        assert!(allowed(&f));
        assert_eq!(f[..6], [0xA0, 0x0D, 0x1F, 0, 0, 1]);
        assert_eq!(f[16..46], expected[17..47]);
        assert_eq!(f[50..60], [0, 0, 0xff, 1, 1, 0, 0, 0xff, 1, 2]);
        assert!(f[80..].iter().all(|&b| b == 0));
    }

    #[test]
    fn perf_for_keeps_xy_pairs_and_colours() {
        let mut r = dpi_after();
        r[O_DPI + 2..O_DPI + 4].copy_from_slice(&[0x20, 0x03]); // stage 1: X 400, Y 800
        let p = decode_profile(&r, Some(1)).unwrap();
        let mut s = settings_of(&p);
        s.dpi[1] = 900;
        s.dpi_count = 5;
        s.dpi[4] = 6400;
        let t = perf_for(&p, &s).unwrap();
        assert_eq!(t.stages[0], (400, 800, p.colors[0]));
        assert_eq!(t.stages[1], (900, 900, p.colors[1]));
        assert_eq!(t.stages[4], (6400, 6400, p.colors[4]));
        assert_eq!(t.active, 1);
        s.dpi[0] = 19050;
        assert!(perf_for(&p, &s).is_err());
    }

    #[test]
    fn lighting_frames() {
        let p = decode_profile(&dpi_after(), Some(1)).unwrap();
        let cur = p.lighting.unwrap();
        // the captured lighting write: single colour #ff0000, brightness 100, speed 60, sleep 255, count 0
        let f = encode_light(1, &cur).unwrap();
        assert!(allowed(&f));
        assert_eq!(f[..6], [0xA1, 0x0C, 0, 0, 0, 1]);
        assert_eq!(f[16..20], [FX_SINGLE, 0xff, 0, 0]);
        assert_eq!((f[56], f[57], f[58], f[59], f[60]), (100, 0, 60, 255, 0));
        // levels, defaults for a stored 0
        let mut dark = cur.clone();
        dark.brightness = 0;
        dark.speed = 0;
        let l = lit_for(&dark, &Light { effect: Some(FX_WAVE), ..Default::default() }).unwrap();
        assert_eq!((l.effect, l.brightness, l.speed), (FX_WAVE, DEFAULT_LEVEL, DEFAULT_LEVEL));
        let l = lit_for(&cur, &Light { brightness: Some(3), ..Default::default() }).unwrap();
        assert_eq!((l.effect, l.brightness, l.speed), (FX_SINGLE, 30, 60));
        assert!(lit_for(&cur, &Light { effect: Some(FX_RAVE), ..Default::default() }).is_err());
        assert!(lit_for(&cur, &Light { speed: Some(11), ..Default::default() }).is_err());
        // a Rave or Glorious count is clamped as the DLL does
        assert_eq!(effective_count(FX_GLORIOUS, 0), 1);
        assert_eq!(effective_count(FX_GLORIOUS, 13), 7);
    }

    #[test]
    fn whitelist() {
        assert!(allowed(&command(G_PROFILE, OP_ACTIVE, 0, 0)));
        assert!(allowed(&command(G_PROFILE, OP_READ, 3, 0)));
        assert!(allowed(&command(G_PROFILE, OP_ACTIVATE, 2, 0)));
        assert!(!allowed(&command(G_PROFILE, OP_ACTIVATE, 4, 0)));
        assert!(!allowed(&command(G_PROFILE, OP_ACTIVE, 1, 0)));
        // the one-setting commands acknowledged but not stored on hardware
        for op in 1..=4 {
            assert!(!allowed(&command(G_PERF, op, 1, 1)));
        }
        let before = dpi_after();
        let t = perf_of(&decode_profile(&before, Some(1)).unwrap()).unwrap();
        let good = encode_perf(&before, &t).unwrap();
        for (i, v) in [(5usize, 4u8), (16, 3), (17, 5), (18, 2), (20, 0), (20, 7), (21, 0), (21, 5), (53, 0), (54, 2), (100, 1), (3, 1)] {
            let mut f = good.clone();
            f[i] = v;
            assert!(!allowed(&f), "byte {i} = {v}");
        }
        let mut f = good.clone();
        f[22..24].copy_from_slice(&[0x90, 0x4B]); // stage 1 X 19344 > 19000
        assert!(!allowed(&f));
        let mut l = encode_light(1, &decode_profile(&before, Some(1)).unwrap().lighting.unwrap()).unwrap();
        l[16] = FX_RAVE;
        assert!(!allowed(&l));
        assert!(!allowed(&[0xA1; 10]));
    }

    /// A Model I in memory: three stored profiles, the one it runs, and the answer the next GET returns.
    struct Sim {
        profiles: [Vec<u8>; 3],
        active: u8,
        answer: Vec<u8>,
        /// Writes that leave the profile blank until sent again.
        stall: usize,
        stalled: bool,
        /// every performance write changes this byte as well, or (`true`) only the first one
        off: Option<(usize, bool)>,
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl Sim {
        fn new(sent: Arc<Mutex<Vec<Vec<u8>>>>) -> Sim {
            let p = |n: u8| {
                let mut r = dpi_after();
                r[O_PROFILE] = n;
                r
            };
            Sim { profiles: [p(1), p(2), p(3)], active: 1, answer: vec![], stall: 0, stalled: false, off: None, sent }
        }
        fn ack(&self) -> Vec<u8> {
            let mut a = vec![0u8; BULK_LEN];
            a[0] = BULK_ID;
            a[1] = STATUS_OK;
            a
        }
    }

    impl Port for Sim {
        fn set_feature(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
            let mut f = vec![id];
            f.extend_from_slice(data);
            self.sent.lock().unwrap().push(f.clone());
            let cur = self.active as usize - 1;
            self.answer = match (f[0], f[1], f[2]) {
                (CMD_ID, G_PROFILE, OP_ACTIVE) => {
                    let mut a = self.ack();
                    a[16] = self.active;
                    a
                }
                (CMD_ID, G_PROFILE, OP_READ) => {
                    if self.stalled {
                        let mut b = self.profiles[cur].clone();
                        b[17..81].fill(0);
                        b
                    } else {
                        self.profiles[cur].clone()
                    }
                }
                (CMD_ID, G_PROFILE, OP_ACTIVATE) => {
                    self.active = f[5];
                    self.ack()
                }
                (BULK_ID, G_PERF, OP_PERF) => {
                    let p = &mut self.profiles[cur];
                    p[17..47].copy_from_slice(&f[16..46]);
                    for i in 0..MAX_STAGES {
                        p[O_COLORS + i * 3..O_COLORS + i * 3 + 3].copy_from_slice(&f[50 + i * 5..53 + i * 5]);
                    }
                    p[O_DEBOUNCE_ECHO] = f[17];
                    if let Some((i, once)) = self.off {
                        p[i] ^= 0x40;
                        if once {
                            self.off = None;
                        }
                    }
                    self.stalled = self.stall > 0;
                    self.stall = self.stall.saturating_sub(1);
                    self.ack()
                }
                (CMD_ID, G_LIGHT, 0) => {
                    let p = &mut self.profiles[cur];
                    p[O_LIGHT..O_LIGHT + LIGHT_LEN].copy_from_slice(&f[16..16 + LIGHT_LEN]);
                    p[O_LIGHT_COUNT] = 0;
                    self.ack()
                }
                _ => return Err("onbekend".into()),
            };
            Ok(())
        }
        fn get_feature(&mut self, _id: u8) -> Result<Vec<u8>, String> {
            Ok(self.answer.clone())
        }
    }

    fn cx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) }
    }

    fn open(sim: Sim) -> GloriousModelI {
        GloriousModelI { dev: Some(Box::new(sim)), saved: vec![1, 2, 3], ..Default::default() }
    }

    #[test]
    fn simulated_mouse() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut d = open(Sim::new(sent.clone()));
        let cx = cx();
        d.read_all(&cx);
        let st = cx.state();
        let mut s = st.settings.clone().unwrap();
        assert_eq!((st.profile, s.active_stage, s.dpi[2]), (Some(1), 2, 1600));
        // settings: debounce, polling, a stage, LOD, one more stage
        s.debounce_ms = 6;
        s.rate_idx = 2;
        s.dpi[2] = 2000;
        s.extras.insert("lod".into(), 2);
        s.dpi_count = 5;
        s.dpi[4] = 6400;
        s.active_stage = 5;
        d.apply_settings(&cx, s.clone()).unwrap();
        let got = cx.state().settings.unwrap();
        assert_eq!(got, s);
        // light: colour of stage 1, effect, brightness
        let mut light = cx.state().light.unwrap();
        light.colors[0] = Some("#00ff00".into());
        light.effect = Some(FX_BREATHING1);
        light.brightness = Some(5);
        d.apply_light(&cx, &light).unwrap();
        let l = cx.state().light.unwrap();
        assert_eq!((l.colors[0].as_deref(), l.effect, l.brightness, l.speed), (Some("#00ff00"), Some(FX_BREATHING1), Some(5), Some(6)));
        // profile switch, and a change refused while the mouse runs another profile than shown
        d.set_profile(&cx, 2).unwrap();
        assert_eq!(cx.state().profile, Some(2));
        cx.update(|s| s.profile = Some(3));
        assert_eq!(d.apply_settings(&cx, cx.state().settings.unwrap()), Err(OTHER_PROFILE.into()));
        assert_eq!(cx.state().profile, Some(2));
        // nothing outside the whitelist went out
        assert!(sent.lock().unwrap().iter().all(|f| allowed(f)));
    }

    #[test]
    fn a_wrong_write_is_put_back_and_reported() {
        for (once, end) in [(true, ", dikembalikan"), (false, "gagal dikembalikan, cek lagi isi mouse")] {
            let mut sim = Sim::new(Arc::new(Mutex::new(Vec::new())));
            sim.off = Some((O_COLORS, once));
            let mut d = open(sim);
            let cx = cx();
            d.read_all(&cx);
            let mut s = cx.state().settings.unwrap();
            let old = s.dpi[2];
            s.dpi[2] = 2000;
            let e = d.apply_settings(&cx, s).unwrap_err();
            assert!(e.ends_with(end), "{e}");
            assert_eq!(cx.state().settings.unwrap().dpi[2], old);
        }
    }

    #[test]
    fn stalled_write_is_sent_again() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut sim = Sim::new(sent.clone());
        sim.stall = 1;
        let mut d = open(sim);
        let cx = cx();
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.debounce_ms = 8;
        d.apply_settings(&cx, s).unwrap();
        let perf = sent.lock().unwrap().iter().filter(|f| f[0] == BULK_ID).count();
        assert_eq!(perf, 2);
        assert_eq!(cx.state().settings.unwrap().debounce_ms, 8);
    }

    #[test]
    fn unknown_active_stage_blocks_settings() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut sim = Sim::new(sent.clone());
        sim.profiles[0][O_ACTIVE] = 0;
        let mut d = open(sim);
        let cx = cx();
        d.read_all(&cx);
        let s = cx.state().settings.unwrap();
        assert_eq!(s.active_stage, 1);
        assert!(d.apply_settings(&cx, s).is_err());
        assert!(sent.lock().unwrap().iter().all(|f| f[0] != BULK_ID));
    }
}
