//! Vortex Series Ignix Xtreme (3554:F515 cable, 3554:F517 receiver), Compx chip. cfg.json also lists 3554:FB36/FB35,
//! the Press Play AERO's IDs: not claimed until a real mouse shows how the two answer cmd 0x01 (`PIDS_SHARED`).
//! This driver opens only a mouse that answers with the Ignix Xtreme's CID and a known MID.
//!
//! Protocol: only from the official web driver controlhub.top/vortexseries ("IGNIX Xtreme Software", index-DPOVlK_6.js,
//! cfg.json, sensor.json, lang/en.json), read as text, never run. Not tested on a real mouse.
//! - 17-byte report 8 `08 cmd 00 addrHi addrLo len data[10] ck`, ck = 0x55 - sum(bytes 0..15) (same as compx.rs)
//! - the model: cmd 0x01 (4 bytes of the hub's choice + 4 zeros), reply bytes 10/11/12 = CID / MID / connection type.
//!   cfg.json knows one CID, 0x7C, MIDs 6, 7, 8, 9 (PAW3950) and 25 (PAW3341); anything else is not an Ignix Xtreme.
//! - settings: a flash image, each value a pair `[v, 0x55 - v]`, written one field (2 bytes) or one DPI / colour / button
//!   record (4 bytes) per frame, like the hub. A read reply repeats cmd, address and length (the hub compares 5 bytes).
//! - buttons, shortcuts and macros: the Spirit Pro layout (`compx_keys`); a macro is kept with its button (slot = button).
//!
//! What we send is limited by `Group::allowed`: online, battery, version, model, profile read / select, flash reads,
//! and flash writes of the fields the hub writes with values it offers. Never: factory reset (0x09), pairing (0x05/0x06),
//! long range (0x16), receiver lights, driver status (0x02), firmware update, 8000 Hz, the hub's whole-image import.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::compx_keys as ck;
use super::inno::{hex_text, save_backup};
use super::{check_settings, ButtonAction, Caps, Connect, Ctx, DpiRange, Driver, Extra, Lighting, Limits, Onboard, NO_ONBOARD, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Light, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};

pub const VID: u16 = 0x3554;
/// (PID, receiver) from cfg.json, cables first: they reach the mouse directly even while a receiver is plugged in.
const PIDS: [(u16, bool); 2] = [(0xF515, false), (0xF517, true)];

pub const CID: u8 = 0x7C;
const RID: u8 = 8;
const LEN: usize = 17;
const CHUNK: usize = 10;
const IMAGE: usize = 256;

const MODEL: u8 = 0x01;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const WRITE: u8 = 0x07;
const READ: u8 = 0x08;
const STATUS: u8 = 0x0A;
const PROFILE_GET: u8 = 0x0E;
const PROFILE_SET: u8 = 0x0F;
const VERSION: u8 = 0x12;
const PROFILES: u8 = 4;
/// The hub sends 4 random bytes here and never looks at what comes back for them.
const HELLO: [u8; 8] = [0x5A, 0x31, 0xC7, 0x0E, 0, 0, 0, 0];

// flash addresses (hub enum `je`)
const A_RATE: usize = 0;
const A_COUNT: usize = 2;
const A_STAGE: usize = 4;
const A_LOD: usize = 10;
const A_DPI: usize = 12;
const A_COLOR: usize = 44;
const A_EFFECT: usize = 76;
const A_BRIGHT: usize = 78;
const A_SPEED: usize = 80;
const A_LIGHT_ON: usize = 82;
const A_DEBOUNCE: usize = 169;
const A_TUNE: usize = 189;
const A_TUNE_ON: usize = 191;
const SLOTS: usize = 8;
/// Stages the hub offers (`dpis.length`).
const STAGES: u8 = 6;
const DEBOUNCE_MAX: u8 = 15;
/// (extras key, address) of the toggles and lists that are one pair each.
const PAIRS: &[(&str, usize)] = &[
    ("lod", A_LOD),
    ("motion_sync", 171),
    ("sleep", 173),
    ("angle_snap", 175),
    ("ripple", 177),
    ("performance", 181),
    ("performance_time", 183),
    ("sensor_mode", 185),
    ("fps20k", 225),
];
/// 1000 / 500 / 250 / 125 Hz = 1 / 2 / 4 / 8, 2000 / 4000 = 16 / 32 (`UQ`). 8000 (64) is never written.
const RATES: [(u16, u8); 6] = [(125, 8), (250, 4), (500, 2), (1000, 1), (2000, 16), (4000, 32)];
static RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
/// DPI light brightness 1..10 as stored (`zN`).
const BRIGHT: [u8; 10] = [16, 30, 60, 90, 128, 150, 180, 210, 230, 255];
const KEEP: u8 = 0;
const DEB_KEEP: u8 = u8::MAX;
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const MISMATCH: &str = "read-back tidak cocok dengan yang ditulis";
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

/// en.json `PerformanceOptions` / `LightOffTimeOptions`: steps of 10 s.
const TIMES: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt")];

macro_rules! extras {
    ($lod:expr $(, $more:expr)*) => {
        [
            Extra { key: "lod", label: "Lift-off distance", options: $lod },
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
            Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
            Extra { key: "performance_time", label: "Durasi performa tinggi", options: TIMES },
            Extra { key: "sleep", label: "Tidur setelah", options: TIMES },
            Extra { key: "angle_tune", label: "Sudut sensor", options: &[] },
            $($more,)*
        ]
    };
}
static EXTRAS_3950: [Extra; 10] =
    extras!(&[(3, "0,7 mm"), (1, "1 mm"), (2, "2 mm")], Extra { key: "fps20k", label: "Pemindaian 20K FPS", options: TOGGLE });
static EXTRAS_3341: [Extra; 9] = extras!(&[(3, "0,8 mm"), (1, "1 mm"), (2, "2 mm")]);

/// The hub's button list without its polling, profile and light switches (`KeyOptions` has none of the last two; the
/// polling switch is left out, see the doc).
static ACTIONS: &[ButtonAction] = ck::ACTIONS.split_at(36).0;

const fn caps(id: &'static str, name: &'static str, dpi_max: u16, ranges: &'static [DpiRange], extras: &'static [Extra], effects: bool) -> Caps {
    Caps {
        id,
        name,
        models: &["Ignix Xtreme"],
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max,
        dpi_step: 50,
        // 2000 / 4000 Hz only where the connection takes them (State.limits)
        rates_hz: &RATES_HZ,
        debounce_max: DEBOUNCE_MAX,
        debounce_opts: &[],
        dpi_ranges: ranges,
        max_stages: STAGES,
        scroll_reverse: false,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard {
            lighting: Some(if effects {
                Lighting { stage_colors: true, effects: &[(0, "Mati"), (1, "Menyala"), (2, "Bernapas")], brightness: (1, 10), speed: (1, 5) }
            } else {
                Lighting { stage_colors: true, effects: &[], brightness: (0, 0), speed: (0, 0) }
            }),
            remappable: &[1, 2, 3, 4, 5],
            button_actions: ACTIONS,
            macro_slots: ck::KEY_COUNT as u8,
            macro_min_events: 2,
            macro_max_events: ck::MACRO_MAX_EVENTS as u8,
            macro_max_delay: u16::MAX,
            macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE, ck::MACRO_MODE_ANY],
            macro_max_count: 250,
            macro_readable: true,
            macro_slot_is_button: true,
            combo_max_keys: 3,
            stages_editable: true,
            profiles: PROFILES,
            ..NO_ONBOARD
        },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &[(VID, 0xF515), (VID, 0xF517)],
    }
}

pub static CAPS_3950: Caps = caps(
    "vortex-ignix-xtreme",
    "Ignix Xtreme (PAW3950)",
    42000,
    &[DpiRange { min: 50, max: 30000, step: 50 }, DpiRange { min: 30100, max: 42000, step: 100 }],
    &EXTRAS_3950,
    true,
);
pub static CAPS_3341: Caps = caps(
    "vortex-ignix-xtreme-3341",
    "Ignix Xtreme (PAW3341)",
    52000,
    &[DpiRange { min: 50, max: 26000, step: 50 }, DpiRange { min: 26100, max: 52000, step: 100 }],
    &EXTRAS_3341,
    false,
);

/// Mice with one sensor, so one `Caps`.
pub struct Group {
    caps: &'static Caps,
    mids: &'static [u8],
    /// Below this the DPI is stored in 50s, from here in 100s with flags 0x11 (sensor.json `range[1]`).
    high: u16,
    fps20k: bool,
    effects: bool,
}

pub static P3950: Group = Group { caps: &CAPS_3950, mids: &[6, 7, 8, 9], high: 30100, fps20k: true, effects: true };
pub static P3341: Group = Group { caps: &CAPS_3341, mids: &[25], high: 26100, fps20k: false, effects: false };

/// The reply to cmd 0x01 is an Ignix Xtreme.
pub fn is_xtreme(cid: u8, mid: u8) -> bool {
    cid == CID && [&P3950, &P3341].iter().any(|g| g.mids.contains(&mid))
}

// ---------- frames ----------

fn check(b: &[u8]) -> u8 {
    b.iter().fold(0x55u8, |a, x| a.wrapping_sub(*x))
}

fn frame(cmd: u8, addr: usize, len: usize, data: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    (f[0], f[1], f[3], f[4], f[5]) = (RID, cmd, (addr >> 8) as u8, addr as u8, len as u8);
    f[6..6 + data.len()].copy_from_slice(data);
    f[16] = check(&f[..16]);
    f
}

fn read(addr: usize, len: usize) -> [u8; LEN] {
    frame(READ, addr, len, &[])
}

fn write(addr: usize, data: &[u8]) -> [u8; LEN] {
    frame(WRITE, addr, data.len(), data)
}

fn ask(cmd: u8) -> [u8; LEN] {
    if cmd == MODEL { frame(MODEL, 0, 8, &HELLO) } else { frame(cmd, 0, 0, &[]) }
}

fn pair(img: &[u8], a: usize) -> Option<u8> {
    (img[a + 1] == check(&img[a..a + 1])).then_some(img[a])
}

fn put_pair(img: &mut [u8], a: usize, v: u8) {
    (img[a], img[a + 1]) = (v, check(&[v]));
}

/// `r` answers `f`: the hub compares cmd, 0, addrHi, and for a read also addrLo and length (`qd`).
fn answers(f: &[u8; LEN], r: &[u8]) -> bool {
    let n = if f[1] == READ { 6 } else { 4 };
    r.len() >= LEN && r[0] == RID && r[16] == check(&r[..16]) && (r[2] == 1 && r[1] == f[1] || r[1..n] == f[1..n])
}

/// The percentage of a reading (`bN`, 21 points of 5 %); `mv` 0 = take the mouse's own percentage.
fn battery(r: &[u8]) -> Battery {
    const MV: [u16; 21] = [3050, 3420, 3480, 3540, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980, 4000, 4020, 4040, 4060, 4080, 4110];
    let (mv, charging) = (u16::from_be_bytes([r[8], r[9]]), r[7] == 1);
    let percent = if mv == 0 {
        (r[6] <= 100).then_some(r[6])
    } else if mv > MV[20] {
        Some(if charging { 99 } else { 100 })
    } else {
        let a = MV.iter().position(|&v| mv < v).unwrap_or(0);
        let p = if a == 0 { 0.0 } else { (mv - MV[a - 1]) as f64 / ((MV[a] - MV[a - 1]) as f64 / 5.0) + ((a - 1) * 5) as f64 };
        let p = if p == 0.0 || p == 15.0 { p + 1.0 } else { p };
        Some(p.round() as u8)
    };
    Battery { percent, charging }
}

/// Fastest polling of a connection (reply to 0x01, byte 12) without 8000 Hz: 0 wireless 1K, 1 wireless 4K, 2 cable 1K,
/// 3 cable 8K, 4 wireless 2K, 5 wireless 8K.
fn max_hz(kind: u8) -> u16 {
    match kind {
        1 | 3 | 5 => 4000,
        4 => 2000,
        _ => 1000,
    }
}

fn rgb(rec: &[u8]) -> Option<String> {
    (rec[3] == check(&rec[..3])).then(|| format!("#{:02x}{:02x}{:02x}", rec[0], rec[1], rec[2]))
}

fn parse_rgb(s: &str) -> Option<[u8; 3]> {
    let h = s.strip_prefix('#').filter(|h| h.len() == 6)?;
    let v = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([v(0)?, v(2)?, v(4)?])
}

impl Group {
    /// `VN` + `jQ`: `[code, code, hi<<6 | hi<<2 | flags, check]`.
    fn encode_dpi(&self, d: u16) -> [u8; 4] {
        let (v, flags) = if d >= self.high { (d / 2 / 50 - 1, 0x11) } else { (d / 50 - 1, 0) };
        let hi = (v >> 8) as u8;
        let r = [v as u8, v as u8, hi << 6 | hi << 2 | flags];
        [r[0], r[1], r[2], check(&r)]
    }

    /// `ON`; only a record `encode_dpi` makes again, else 0 (KEEP).
    fn decode_dpi(&self, r: &[u8]) -> u16 {
        let code = r[0] as u32 + (((r[2] & 0x0C) >> 2) as u32) * 256;
        let d = (code + 1) * 50 * if r[2] & 1 != 0 { 2 } else { 1 } * if r[2] & 2 != 0 { 2 } else { 1 };
        match u16::try_from(d) {
            Ok(d) if self.dpi_ok(d) && self.encode_dpi(d) == r[..4] => d,
            _ => 0,
        }
    }

    fn dpi_ok(&self, d: u16) -> bool {
        super::dpi_valid(self.caps, self.caps.dpi_ranges, self.caps.dpi_max, d)
    }

    fn extra_ok(&self, key: &str, v: u16) -> bool {
        (key != "fps20k" || self.fps20k) && self.caps.extras.iter().any(|x| x.key == key && x.accepts(v))
    }

    fn settings(&self, img: &[u8]) -> Settings {
        let n = pair(img, A_COUNT).filter(|n| (1..=SLOTS as u8).contains(n)).unwrap_or(0);
        let mut dpi = [0u16; crate::protocol::STAGES];
        for (i, d) in dpi.iter_mut().enumerate().take(n as usize) {
            *d = self.decode_dpi(&img[A_DPI + 4 * i..]);
        }
        let mut extras = std::collections::BTreeMap::new();
        for &(k, a) in PAIRS {
            if let Some(v) = pair(img, a).filter(|&v| self.extra_ok(k, v as u16)) {
                extras.insert(k.to_string(), v as u16);
            }
        }
        // the hub shows the angle only when both pairs are valid
        if let (Some(t), Some(_)) = (pair(img, A_TUNE), pair(img, A_TUNE_ON)) {
            let v = t as i8 as i16 as u16;
            if self.extra_ok("angle_tune", v) {
                extras.insert("angle_tune".into(), v);
            }
        }
        let stage = pair(img, A_STAGE).filter(|s| *s < n).map_or(KEEP, |s| s + 1);
        let rate = pair(img, A_RATE).and_then(|c| RATES.iter().position(|r| r.1 == c)).map_or(KEEP, |i| i as u8 + 1);
        Settings {
            rate_idx: rate,
            dpi_count: n,
            active_stage: stage,
            dpi,
            scroll_reversed: false,
            debounce_ms: pair(img, A_DEBOUNCE).filter(|d| *d <= DEBOUNCE_MAX).unwrap_or(DEB_KEEP),
            extras,
        }
    }

    /// The writes (address, bytes) that give the mouse `new`, in the order they go out. Only what differs from what the
    /// window was shown is changed; the rest of the image stays as read.
    fn patch(&self, img: &[u8], new: &Settings) -> Vec<(usize, Vec<u8>)> {
        let cur = self.settings(img);
        let mut w = img.to_vec();
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            put_pair(&mut w, A_RATE, RATES[new.rate_idx as usize - 1].1);
        }
        if new.dpi_count != cur.dpi_count {
            put_pair(&mut w, A_COUNT, new.dpi_count);
        }
        let n = new.dpi_count as usize;
        for i in 0..n {
            if new.dpi[i] != 0 && (new.dpi[i] != cur.dpi[i] || i >= cur.dpi_count as usize) {
                w[A_DPI + 4 * i..A_DPI + 4 * i + 4].copy_from_slice(&self.encode_dpi(new.dpi[i]));
            }
        }
        let stage = if new.active_stage != KEEP { Some(new.active_stage - 1) } else { pair(img, A_STAGE) };
        if let Some(s) = stage.map(|s| s.min(new.dpi_count.saturating_sub(1))) {
            if pair(img, A_STAGE) != Some(s) {
                put_pair(&mut w, A_STAGE, s);
            }
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            put_pair(&mut w, A_DEBOUNCE, new.debounce_ms);
        }
        for (k, v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(*v)) {
            if let Some(&(_, a)) = PAIRS.iter().find(|p| p.0 == k) {
                put_pair(&mut w, a, *v as u8);
            } else if k == "angle_tune" {
                if pair(img, A_TUNE_ON) != Some(1) {
                    put_pair(&mut w, A_TUNE_ON, 1); // `yee`: the state first
                }
                put_pair(&mut w, A_TUNE, *v as i16 as i8 as u8);
            }
        }
        // fewer stages: the active one moves first, so the mouse never stands on a stage it does not have
        let shrink = new.dpi_count < cur.dpi_count;
        let mut order = vec![A_RATE];
        order.extend(if shrink { [A_STAGE, A_COUNT] } else { [A_COUNT, A_STAGE] });
        order.extend([A_LOD, A_DEBOUNCE, 171, 173, 175, 177, 181, 183, 185, A_TUNE_ON, A_TUNE, 225]);
        let mut out: Vec<(usize, Vec<u8>)> = order.iter().filter(|&&a| w[a..a + 2] != img[a..a + 2]).map(|&a| (a, w[a..a + 2].to_vec())).collect();
        for i in 0..SLOTS {
            let a = A_DPI + 4 * i;
            if w[a..a + 4] != img[a..a + 4] {
                out.push((a, w[a..a + 4].to_vec()));
            }
        }
        out
    }

    fn light(&self, img: &[u8]) -> Light {
        let n = pair(img, A_COUNT).filter(|n| (1..=SLOTS as u8).contains(n)).unwrap_or(0) as usize;
        let colors = (0..n).map(|i| rgb(&img[A_COLOR + 4 * i..])).collect();
        if !self.effects {
            return Light { colors, effect: None, brightness: None, speed: None };
        }
        let effect = match pair(img, A_LIGHT_ON) {
            Some(0) => Some(0),
            Some(1) => pair(img, A_EFFECT).filter(|m| (1..=2).contains(m)),
            _ => None,
        };
        Light {
            colors,
            effect,
            brightness: pair(img, A_BRIGHT).and_then(|b| BRIGHT.iter().position(|x| *x == b)).map(|i| i as u8 + 1),
            speed: pair(img, A_SPEED).filter(|s| (1..=5).contains(s)),
        }
    }

    /// Writes for the DPI light: `qQ` per colour, `JQ` / `tee` for the effect, `QQ` / `eee` for the levels.
    fn patch_light(&self, img: &[u8], new: &Light) -> Result<Vec<(usize, Vec<u8>)>, String> {
        let cur = self.light(img);
        let mut out = Vec::new();
        for (i, c) in new.colors.iter().enumerate().take(cur.colors.len()) {
            if let Some(c) = c.as_ref().filter(|c| cur.colors[i].as_ref() != Some(*c)) {
                let v = parse_rgb(c).ok_or_else(|| format!("warna {c} tidak valid"))?;
                out.push((A_COLOR + 4 * i, vec![v[0], v[1], v[2], check(&v)]));
            }
        }
        if !self.effects {
            return Ok(out);
        }
        let p = |a, v| (a, vec![v, check(&[v])]);
        match new.effect {
            Some(e) if Some(e) != cur.effect && e > 2 => return Err("efek lampu tidak dikenal".into()),
            Some(0) if cur.effect != Some(0) => out.push(p(A_LIGHT_ON, 0)),
            Some(e @ 1..=2) if cur.effect != Some(e) => {
                out.push(p(A_EFFECT, e));
                if pair(img, A_LIGHT_ON) != Some(1) {
                    out.push(p(A_LIGHT_ON, 1));
                }
            }
            _ => {}
        }
        if let Some(b) = new.brightness.filter(|b| Some(*b) != cur.brightness) {
            out.push(p(A_BRIGHT, *BRIGHT.get((b as usize).wrapping_sub(1)).ok_or("kecerahan harus 1..10")?));
        }
        if let Some(s) = new.speed.filter(|s| Some(*s) != cur.speed) {
            if !(1..=5).contains(&s) {
                return Err("kecepatan harus 1..5".into());
            }
            out.push(p(A_SPEED, s));
        }
        Ok(out)
    }

    /// The only frames this driver sends, besides restoring bytes it read just before (`Xtreme::restore`).
    fn allowed(&self, f: &[u8; LEN], free: &[usize]) -> bool {
        if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) {
            return false;
        }
        let (addr, len) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
        let d = &f[6..16];
        let zero = |from: usize| f[from..16].iter().all(|&b| b == 0);
        match f[1] {
            ONLINE | BATTERY | VERSION | PROFILE_GET => addr == 0 && len == 0 && zero(6),
            MODEL => *f == ask(MODEL),
            PROFILE_SET => addr == 0 && len == 1 && d[0] < PROFILES && zero(7),
            READ => {
                let macros = ck::macro_addr(0)..=ck::macro_addr(ck::KEY_COUNT);
                let areas = [0..=IMAGE, ck::shortcut_addr(0)..=ck::shortcut_addr(ck::KEY_COUNT), macros];
                (1..=CHUNK).contains(&len) && zero(6) && areas.iter().any(|r| r.contains(&addr) && r.contains(&(addr + len)))
            }
            WRITE if len > 0 && len <= CHUNK && zero(6 + len) => self.write_ok(addr, &d[..len], free),
            _ => false,
        }
    }

    fn write_ok(&self, addr: usize, d: &[u8], free: &[usize]) -> bool {
        let keys = ck::KEYS_ADDR..ck::KEYS_ADDR + ck::KEYS_LEN;
        if keys.contains(&addr) || addr >= ck::shortcut_addr(0) {
            return key_write_ok(addr, d, free);
        }
        if d.len() == 4 && d[3] == check(&d[..3]) {
            let i = |base: usize| (addr >= base && (addr - base) % 4 == 0 && addr < base + 4 * SLOTS).then_some(());
            if i(A_DPI).is_some() {
                return self.decode_dpi(d) != 0;
            }
            return i(A_COLOR).is_some();
        }
        if d.len() != 2 || d[1] != check(&d[..1]) {
            return false;
        }
        let v = d[0];
        match addr {
            A_RATE => RATES.iter().any(|r| r.1 == v),
            A_COUNT => (1..=STAGES).contains(&v),
            A_STAGE => v < STAGES,
            A_DEBOUNCE => v <= DEBOUNCE_MAX,
            A_TUNE => self.extra_ok("angle_tune", v as i8 as i16 as u16),
            A_TUNE_ON => v == 1,
            A_EFFECT => self.effects && (1..=2).contains(&v),
            A_LIGHT_ON => self.effects && v <= 1,
            A_BRIGHT => self.effects && BRIGHT.contains(&v),
            A_SPEED => self.effects && (1..=5).contains(&v),
            _ => PAIRS.iter().any(|&(k, a)| a == addr && self.extra_ok(k, v as u16)),
        }
    }
}

/// A button record, shortcut or macro write: never the left button, only on the buttons `free`, records only for actions
/// of the hub's list, macros only in the slot of their own button.
fn key_write_ok(addr: usize, d: &[u8], free: &[usize]) -> bool {
    if !ck::write_allowed(addr, d) {
        return false;
    }
    if (ck::KEYS_ADDR..ck::KEYS_ADDR + ck::KEYS_LEN).contains(&addr) {
        let k = (addr - ck::KEYS_ADDR) / 4;
        let mut recs = [0u8; ck::KEYS_LEN];
        recs[4 * k..4 * k + 4].copy_from_slice(d);
        let b = ck::decode_buttons(&recs, &Default::default())[k];
        return free.contains(&k) && (d[..3] == [5, 0, 0] || offered(&b, k));
    }
    let k = if addr >= ck::macro_addr(0) { (addr - ck::macro_addr(0)) / ck::MACRO_LEN } else { (addr - ck::shortcut_addr(0)) / 0x20 };
    free.contains(&k)
}

/// An action this mouse is given on button `k`.
fn offered(b: &Button, k: usize) -> bool {
    match b {
        [0x10, ..] => true,
        [0x70, slot, ..] => *slot as usize == k,
        _ => ACTIONS.iter().any(|a| a.code == *b),
    }
}

// ---------- driver ----------

pub struct Xtreme {
    group: &'static Group,
    dev: Option<hid::Device>,
    mid: Option<u8>,
    dongle: bool,
    present: Vec<u16>,
    max_hz: u16,
    /// Status bits the mouse sent (0x0A) that are not handled yet.
    status: u8,
    /// Frames that may go back although `allowed` does not know them: bytes read just before a write.
    restore: Vec<[u8; LEN]>,
    /// Memory saved since the mouse was opened (what, profile).
    saved: Vec<(String, Option<u8>)>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

fn plugged() -> Vec<u16> {
    PIDS.iter().map(|p| p.0).filter(|&p| hid::present(VID, p)).collect()
}

impl Xtreme {
    pub fn new(group: &'static Group) -> Self {
        Xtreme { group, dev: None, mid: None, dongle: false, present: vec![], max_hz: 1000, status: 0, restore: vec![], saved: vec![], #[cfg(test)] sim: None }
    }

    /// Buttons that can be changed: the hub's keys of this model without the left one (MID 6 has the DPI button).
    fn free(&self) -> Vec<usize> {
        if self.mid == Some(6) { vec![1, 2, 3, 4, 5] } else { vec![1, 2, 3, 4] }
    }

    fn pause(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    /// One whitelisted frame and its reply: 3 tries of 300 ms (the hub: 5 of 200 ms).
    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        if !self.group.allowed(f, &self.free()) && !self.restore.contains(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Ignix Xtreme"));
        }
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return s.answer(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        let mut status = 0;
        let mut got = None;
        'tries: for _ in 0..3 {
            dev.write_report(RID, &f[1..])?;
            let end = Instant::now() + Duration::from_millis(300);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                if r.len() >= LEN && r[0] == RID && r[1] == STATUS {
                    status |= r[6];
                } else if answers(f, r) {
                    got = Some(r[..LEN].try_into().unwrap());
                    break 'tries;
                }
            }
        }
        self.status |= status;
        let r: [u8; LEN] = got.ok_or("mouse tidak menjawab")?;
        if r[2] == 1 { Err("mouse menolak perintah itu".into()) } else { Ok(r) }
    }

    fn online(&mut self) -> bool {
        self.xfer(&ask(ONLINE)).is_ok_and(|r| r[6] == 1)
    }

    /// (CID, MID, connection type), after the online check like the hub.
    fn hello(&mut self) -> Option<(u8, u8, u8)> {
        if !self.online() {
            return None;
        }
        self.xfer(&ask(MODEL)).ok().map(|r| (r[10], r[11], r[12]))
    }

    fn read_flash(&mut self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let n = CHUNK.min(len - out.len());
            out.extend_from_slice(&self.xfer(&read(addr + out.len(), n))?[6..6 + n]);
        }
        Ok(out)
    }

    fn image(&mut self) -> Result<Vec<u8>, String> {
        self.status &= !0x0F;
        self.read_flash(0, IMAGE)
    }

    /// Active profile, 1-based; None = the mouse has none (reply status 1).
    fn profile(&mut self) -> Result<Option<u8>, String> {
        match self.xfer(&ask(PROFILE_GET)) {
            Ok(r) if r[6] < PROFILES => Ok(Some(r[6] + 1)),
            Ok(_) => Err("profil tidak dikenal".into()),
            Err(e) if e.contains("menolak") => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn shortcuts(&mut self, img: &[u8]) -> Result<[Vec<u8>; ck::KEY_COUNT], String> {
        let mut out: [Vec<u8>; ck::KEY_COUNT] = Default::default();
        for k in ck::needs_shortcut(&img[ck::KEYS_ADDR..ck::KEYS_ADDR + ck::KEYS_LEN]) {
            out[k] = self.read_flash(ck::shortcut_addr(k), ck::SHORTCUT_LEN)?;
        }
        Ok(out)
    }

    fn buttons(&mut self, img: &[u8]) -> Option<[Button; 8]> {
        let sc = self.shortcuts(img).ok()?;
        let b = ck::decode_buttons(&img[ck::KEYS_ADDR..ck::KEYS_ADDR + ck::KEYS_LEN], &sc);
        let free = self.free();
        // a button this model does not have shows the stock layout
        Some(std::array::from_fn(|i| if i == 0 || free.contains(&i) { b[i] } else { DEFAULT_BUTTONS[i] }))
    }

    /// Still the mouse that was identified (the receiver can hold another one), on the profile State shows.
    fn same(&mut self, cx: &Ctx) -> Result<(), String> {
        match self.hello() {
            Some((c, m, _)) if c == CID && Some(m) == self.mid => {}
            Some(_) => {
                self.release();
                return Err("mouse lain terhubung lewat receiver ini".into());
            }
            None => return Err("mouse tidak menjawab".into()),
        }
        if self.profile()? != cx.state().profile {
            self.read_all(cx);
            return Err(OTHER_PROFILE.into());
        }
        Ok(())
    }

    fn backup(&mut self, cx: &Ctx, what: &str, addr: usize, len: usize) -> Result<(), String> {
        let p = cx.state().profile;
        let key = format!("{what}-{addr}");
        if self.saved.contains(&(key.clone(), p)) {
            return Ok(());
        }
        let b = self.read_flash(addr, len).map_err(|e| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}"))?;
        let id = format!("{}-mid{}", self.group.caps.id, self.mid.unwrap_or(0));
        save_backup(&id, p, what, serde_json::json!({ format!("{addr:04X}"): hex_text(&b) }))?;
        self.saved.push((key, p));
        Ok(())
    }

    /// Writes, read back. On an error the bytes that were there go back, last one first.
    fn put(&mut self, writes: &[(usize, Vec<u8>)]) -> Result<(), String> {
        let mut old = Vec::new();
        for (a, d) in writes {
            old.push((*a, self.read_flash(*a, d.len())?));
        }
        let mut r = Ok(());
        if !self.online() {
            return Err("mouse tidak menjawab".into());
        }
        for (a, d) in writes {
            if let Err(e) = self.xfer(&write(*a, d)) {
                r = Err(format!("tulis gagal: {e}"));
                break;
            }
            self.pause(20);
        }
        if r.is_ok() {
            for (a, d) in writes {
                if self.read_flash(*a, d.len()).as_ref() != Ok(d) {
                    r = Err(MISMATCH.into());
                    break;
                }
            }
        }
        if r.is_err() {
            self.restore = old.iter().map(|(a, d)| write(*a, d)).collect();
            let back = old.iter().rev().all(|(a, d)| self.xfer(&write(*a, d)).is_ok());
            self.restore.clear();
            if !back {
                r = r.map_err(|e| format!("{e}; isi lama tidak bisa dikembalikan"));
            }
        }
        r
    }

    fn load(&mut self, cx: &Ctx) -> Result<(), String> {
        let (c, m, kind) = self.hello().ok_or("mouse tidak menjawab")?;
        if c != CID || Some(m) != self.mid {
            self.release();
            return Err("mouse lain terhubung lewat receiver ini".into());
        }
        self.max_hz = max_hz(kind);
        let version = self.xfer(&ask(VERSION)).ok().map(|r| format!("v{}.{:02x}", r[6], r[7]));
        let bat = self.xfer(&ask(BATTERY)).ok().map(|r| battery(&r));
        let profile = self.profile()?;
        let img = self.image()?;
        let (set, light) = (self.group.settings(&img), self.group.light(&img));
        let buttons = self.buttons(&img);
        let n = RATES_HZ.iter().filter(|&&h| h <= self.max_hz).count();
        let free = self.free();
        let caps = self.group.caps;
        cx.update(|s| {
            s.firmware = Some(Firmware { name: caps.name.into(), receiver: String::new(), mouse: version.unwrap_or_default(), model: format!("Ignix Xtreme (MID {m})"), max_dpi: caps.dpi_max });
            s.limits = Some(Limits { rates_hz: Some(RATES_HZ[..n].to_vec()), remappable: Some(free), ..Default::default() });
            if bat.is_some() {
                s.battery = bat;
            }
            s.profile = profile;
            s.settings = Some(set);
            s.light = Some(light);
            s.buttons = buttons;
            s.responding = true;
            s.error = None;
        });
        Ok(())
    }

    /// The image, and an error when State does not show it (something changed on the mouse).
    fn fresh(&mut self, cx: &Ctx) -> Result<Vec<u8>, String> {
        self.same(cx)?;
        self.image().map_err(|e| format!("baca setting gagal: {e}"))
    }
}

impl Driver for Xtreme {
    fn caps(&self) -> &'static Caps {
        self.group.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let here = plugged();
        if here.is_empty() {
            return Connect::Absent;
        }
        let mut note = None;
        for (pid, dongle) in PIDS.into_iter().filter(|p| here.contains(&p.0)) {
            // the hub takes the collection with one 17-byte input and output report (`uQ`: report ID 8)
            for (path, c) in hid::collections(VID, pid).into_iter().filter(|(_, c)| c.page >= 0xFF00 && c.in_len as usize == LEN && c.out_len as usize == LEN) {
                let Ok(d) = hid::Device::open(&path) else { continue };
                (self.dev, self.mid, self.status) = (Some(d), None, 0);
                match self.hello() {
                    Some((c2, m, _)) if c2 == CID && self.group.mids.contains(&m) => {
                        let _ = c;
                        let cable = PIDS.iter().any(|p| !p.1 && here.contains(&p.0));
                        (self.mid, self.dongle, self.present, self.saved) = (Some(m), dongle, here, vec![]);
                        cx.update(|s| {
                            s.connected = true;
                            s.responding = false;
                            s.cable = cable;
                            s.mode = Some(if dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                            s.error = None;
                        });
                        return Connect::Ok;
                    }
                    Some((c2, m, _)) if !is_xtreme(c2, m) => note = Some(format!("Mouse terdeteksi, tapi model CID {c2}/MID {m} belum didukung Wispmouse")),
                    _ => {}
                }
                self.release();
            }
        }
        if let Some(n) = note.filter(|_| self.group.caps.id == CAPS_3950.id) {
            cx.update(|s| s.error = Some(n));
        }
        Connect::Absent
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
        self.present != plugged()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if let Err(e) = self.load(cx) {
            let say = !self.dongle || e.starts_with("mouse lain");
            cx.update(|s| {
                s.responding = false;
                if say {
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            });
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        if !self.online() {
            return None;
        }
        self.xfer(&ask(BATTERY)).ok().map(|r| battery(&r))
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let img = self.fresh(cx)?;
        let s = self.group.settings(&img);
        cx.update(|st| st.settings = Some(s.clone()));
        Ok(Some(s))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        while let Some(d) = self.dev.as_mut() {
            match d.read_timeout(&mut buf, 0) {
                Ok(n) if n >= LEN && buf[0] == RID && buf[1] == STATUS => self.status |= buf[6],
                Ok(n) if n > 0 => {}
                Ok(_) => break,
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
        let st = std::mem::take(&mut self.status);
        if st & 0x0E != 0 {
            // polling, profile or DPI light changed on the mouse
            self.read_all(cx);
        } else if st & 0x01 != 0 {
            let s = self.read_flash(A_STAGE, 2).ok().and_then(|r| pair(&r, 0));
            let shown = cx.state().settings.map_or(0, |s| s.dpi_count);
            match s {
                Some(s) if s < shown => cx.update_event(
                    |x| {
                        if let Some(set) = x.settings.as_mut() {
                            set.active_stage = s + 1;
                        }
                        x.responding = true;
                    },
                    Event::DpiButton(s + 1),
                ),
                _ => self.read_all(cx),
            }
        }
        if st & 0x40 != 0 {
            if let Some(b) = self.read_battery(cx) {
                cx.update(|s| s.battery = Some(b));
            }
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let img = self.fresh(cx)?;
        let cur = self.group.settings(&img);
        if cx.state().settings.as_ref() != Some(&cur) {
            cx.update(|s| s.settings = Some(cur));
            return Err(STALE.into());
        }
        let mut chk = new.clone();
        chk.active_stage = chk.active_stage.max(1);
        chk.rate_idx = chk.rate_idx.max(1);
        chk.dpi.iter_mut().take(cur.dpi_count as usize).filter(|d| **d == 0).for_each(|d| *d = 50);
        if chk.debounce_ms == DEB_KEEP {
            chk.debounce_ms = 0;
        }
        check_settings(self.group.caps, self.group.caps.dpi_max, &chk, &cur)?;
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP && RATES_HZ[new.rate_idx as usize - 1] > self.max_hz {
            return Err(format!("polling {} Hz tidak didukung receiver atau kabel ini", RATES_HZ[new.rate_idx as usize - 1]));
        }
        let writes = self.group.patch(&img, &new);
        if writes.is_empty() {
            return Ok(());
        }
        let r = self.put(&writes);
        if let Ok(after) = self.image() {
            let s = self.group.settings(&after);
            cx.update(|st| st.settings = Some(s));
        }
        r.map_err(|e| format!("tulis setting gagal: {e}"))
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let img = self.fresh(cx)?;
        let cur = self.group.light(&img);
        if cx.state().light.as_ref() != Some(&cur) {
            cx.update(|s| s.light = Some(cur));
            return Err(STALE.into());
        }
        let writes = self.group.patch_light(&img, new)?;
        if writes.is_empty() {
            return Ok(());
        }
        self.backup(cx, "lampu", A_COLOR, A_LIGHT_ON + 2 - A_COLOR)?;
        let r = self.put(&writes);
        if let Ok(after) = self.image() {
            let l = self.group.light(&after);
            cx.update(|s| s.light = Some(l));
        }
        r.map_err(|e| format!("tulis lampu gagal: {e}"))
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let img = self.fresh(cx)?;
        let cur = self.buttons(&img).ok_or("baca tombol gagal")?;
        if cx.state().buttons != Some(cur) {
            cx.update(|s| s.buttons = Some(cur));
            return Err(STALE.into());
        }
        let free = self.free();
        for i in (0..8).filter(|&i| new[i] != cur[i]) {
            if !free.contains(&i) {
                return Err(format!("tombol {} tidak boleh diubah", i + 1));
            }
            if !offered(&new[i], i) {
                return Err(match new[i] {
                    [0x70, ..] => "Di mouse ini tiap tombol memainkan macro di slotnya sendiri.".into(),
                    _ => format!("aksi tombol {} tidak dikenal", i + 1),
                });
            }
            if new[i][0] == 0x70 {
                let a = ck::macro_addr(i);
                let mut block = self.read_flash(a, 32).map_err(|e| format!("baca macro gagal: {e}"))?;
                let len = ck::macro_read_len(&block);
                if len > 32 {
                    block.extend(self.read_flash(a + 32, len - 32).map_err(|e| format!("baca macro gagal: {e}"))?);
                }
                if !matches!(ck::decode_macro(&block), ck::MacroBlock::Known { .. }) {
                    return Err("Slot macro tombol itu kosong di mouse. Simpan macro ke mouse dulu.".into());
                }
            }
        }
        let records = &img[ck::KEYS_ADDR..ck::KEYS_ADDR + ck::KEYS_LEN];
        let sc = self.shortcuts(&img).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let want: [Button; ck::KEY_COUNT] = std::array::from_fn(|i| new[i]);
        let mut writes = ck::button_writes(records, &sc, &want)?;
        if writes.is_empty() {
            return Ok(());
        }
        // the hub writes a shortcut before the record that points at it
        writes.sort_by_key(|(a, _)| *a < ck::shortcut_addr(0));
        self.backup(cx, "tombol", ck::KEYS_ADDR, ck::KEYS_LEN)?;
        self.backup(cx, "shortcut", ck::shortcut_addr(0), 0x20 * ck::KEY_COUNT)?;
        let r = self.put(&writes);
        let now = self.image().ok().and_then(|i| self.buttons(&i));
        cx.update(|s| s.buttons = now);
        r.map_err(|e| format!("tulis tombol gagal: {e}"))
    }

    /// Slot = button. A slot that already holds this macro is not written.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        let free = self.free();
        let mut todo = Vec::new();
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            if !free.contains(&slot) {
                return Err(format!("macro hanya bisa disimpan di slot tombol {:?}", free.iter().map(|i| i + 1).collect::<Vec<_>>()));
            }
            // refuse a bad macro before anything is read
            let len = ck::macro_writes(slot, &[], &m.name, &m.events)?.iter().map(|(_, d)| d.len()).sum::<usize>();
            let old = self.read_flash(ck::macro_addr(slot), len).map_err(|e| format!("baca macro gagal: {e}"))?;
            let w = ck::macro_writes(slot, &old, &m.name, &m.events)?;
            if !w.is_empty() && keep.contains(&(slot as u8)) {
                return Err(format!("Slot macro {} di mouse berisi macro lain yang dipakai tombolnya. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            todo.push((slot, w));
        }
        for (slot, w) in todo.into_iter().filter(|(_, w)| !w.is_empty()) {
            self.same(cx)?;
            self.backup(cx, &format!("macro{}", slot + 1), ck::macro_addr(slot), ck::MACRO_LEN - 1)?;
            self.put(&w).map_err(|e| format!("simpan macro gagal: {e}"))?;
        }
        Ok(())
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=PROFILES).contains(&n) || cx.state().profile.is_none() {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let sent = self.xfer(&frame(PROFILE_SET, 0, 1, &[n - 1]));
        self.pause(500);
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match cx.state().profile {
            Some(p) if p == n => Ok(()),
            _ => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MacroEvent, MacroKind};

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// The examples in the web-driver spec, computed from `Br`, `Jt`, `jn` and `VN`.
    #[test]
    fn frames_match_hub() {
        assert_eq!(hex(&ask(ONLINE)), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&ask(BATTERY)), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&ask(VERSION)), "08 12 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&read(0, 10)), "08 08 00 00 00 0A 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&write(A_RATE, &[1, 0x54])), "08 07 00 00 00 02 01 54 00 00 00 00 00 00 00 00 EF");
        assert_eq!(hex(&write(A_LOD, &[3, 0x52])), "08 07 00 00 0A 02 03 52 00 00 00 00 00 00 00 00 E5");
        assert_eq!(hex(&write(A_DEBOUNCE, &[8, 0x4D])), "08 07 00 00 A9 02 08 4D 00 00 00 00 00 00 00 00 46");
        assert_eq!(hex(&frame(MODEL, 0, 8, &[0x11, 0x22, 0x33, 0x44])), "08 01 00 00 00 08 11 22 33 44 00 00 00 00 00 00 9A");
        let dpi = P3950.encode_dpi(1200);
        assert_eq!(hex(&write(A_DPI, &dpi)), "08 07 00 00 0C 04 17 17 00 27 00 00 00 00 00 00 E1");
        for (g, d, rec) in [
            (&P3950, 50, [0, 0, 0, 0x55]),
            (&P3950, 30000, [0x57, 0x57, 0x88, 0x1F]),
            (&P3950, 30100, [0x2C, 0x2C, 0x55, 0xA8]),
            (&P3950, 42000, [0xA3, 0xA3, 0x55, 0xBA]),
            (&P3341, 26100, [0x04, 0x04, 0x55, 0xF8]),
            (&P3341, 52000, [0x07, 0x07, 0x99, 0xAE]),
        ] {
            assert_eq!(g.encode_dpi(d), rec, "{d}");
            assert_eq!(g.decode_dpi(&rec), d);
        }
        assert_eq!(P3950.decode_dpi(&[0x2D, 0x2C, 0x55, 0xA7]), 0, "X and Y differ: unknown");
        assert_eq!(P3950.decode_dpi(&P3341.encode_dpi(52000)), 0, "above this sensor");
    }

    #[test]
    fn battery_from_millivolts() {
        let r = |pct: u8, chg: u8, mv: u16| {
            let mut r = [0u8; LEN];
            (r[6], r[7], r[8], r[9]) = (pct, chg, (mv >> 8) as u8, mv as u8);
            battery(&r)
        };
        assert_eq!(r(77, 0, 0).percent, Some(77));
        assert_eq!(r(0, 0, 4200).percent, Some(100));
        assert_eq!(r(0, 1, 4200), Battery { percent: Some(99), charging: true });
        // `bN` counts from the first point above: 3800 (point 8) gives 40, half way to 3840 42.5
        assert_eq!(r(0, 0, 3800).percent, Some(40));
        assert_eq!(r(0, 0, 3820).percent, Some(43));
        assert_eq!(r(0, 0, 3000).percent, Some(1));
        assert_eq!(r(0, 0, 3600).percent, Some(20));
    }

    /// The factory image of cfg.json, built with the hub's writers.
    pub fn image(g: &Group) -> Vec<u8> {
        let mut img = vec![0xFFu8; ck::macro_addr(ck::KEY_COUNT)];
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, 6);
        put_pair(&mut img, A_STAGE, 1);
        put_pair(&mut img, A_LOD, 1);
        for (i, d) in [1200, 2400, 3200, 5600, 8000, g.caps.dpi_max].into_iter().enumerate() {
            img[A_DPI + 4 * i..A_DPI + 4 * i + 4].copy_from_slice(&g.encode_dpi(d));
            let c = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [0, 255, 255], [255, 0, 255]][i];
            img[A_COLOR + 4 * i..A_COLOR + 4 * i + 4].copy_from_slice(&[c[0], c[1], c[2], check(&c)]);
        }
        for (a, v) in [(A_EFFECT, 1), (A_BRIGHT, 60), (A_SPEED, 5), (A_LIGHT_ON, 1), (A_DEBOUNCE, 8), (171, 1), (173, 6), (175, 0), (177, 0), (181, 0), (183, 6), (185, 0), (A_TUNE, 0), (A_TUNE_ON, 0), (225, 0)] {
            put_pair(&mut img, a, v);
        }
        for (k, r) in [[1, 1, 0], [1, 2, 0], [1, 4, 0], [1, 8, 0], [1, 16, 0], [2, 1, 0]].iter().enumerate() {
            img[ck::KEYS_ADDR + 4 * k..ck::KEYS_ADDR + 4 * k + 4].copy_from_slice(&[r[0], r[1], r[2], check(r)]);
        }
        img
    }

    #[test]
    fn settings_round_trip() {
        for g in [&P3950, &P3341] {
            let img = image(g);
            let s = g.settings(&img);
            assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 6, 2, 8));
            assert_eq!(s.dpi[..6], [1200, 2400, 3200, 5600, 8000, g.caps.dpi_max]);
            assert_eq!((s.extras["lod"], s.extras["sleep"], s.extras["angle_tune"]), (1, 6, 0));
            assert_eq!(s.extras.contains_key("fps20k"), g.fps20k);
            assert!(g.patch(&img, &s).is_empty());
            // every option and limit, each a whitelisted write that gives back what was asked
            let free = [1, 2, 3, 4, 5];
            let mut cases: Vec<Settings> = Vec::new();
            for x in g.caps.extras {
                let opts: Vec<u16> = if x.options.is_empty() { vec![-30i16 as u16, 30, 7] } else { x.options.iter().map(|o| o.0).collect() };
                for v in opts {
                    let mut n = s.clone();
                    n.extras.insert(x.key.into(), v);
                    cases.push(n);
                }
            }
            let mut n = s.clone();
            (n.rate_idx, n.debounce_ms, n.active_stage, n.dpi[0], n.dpi[1]) = (6, 15, 6, 50, g.caps.dpi_max);
            cases.push(n.clone());
            (n.dpi_count, n.active_stage) = (2, KEEP);
            cases.push(n.clone());
            for n in cases {
                let w = g.patch(&img, &n);
                let mut after = img.clone();
                for (a, d) in &w {
                    assert!(g.allowed(&write(*a, d), &free), "{a} {d:?}");
                    after[*a..*a + d.len()].copy_from_slice(d);
                }
                let mut want = n.clone();
                if want.active_stage == KEEP {
                    want.active_stage = 2;
                }
                want.dpi[want.dpi_count as usize..].fill(0);
                assert_eq!(g.settings(&after), want);
            }
            // fewer stages: the stage moves first
            let w = g.patch(&img, &Settings { dpi_count: 1, active_stage: KEEP, ..s.clone() });
            assert_eq!(w.iter().map(|x| x.0).collect::<Vec<_>>(), [A_STAGE, A_COUNT]);
            // the angle needs its state switched on first, as the hub does
            let mut t = s.clone();
            t.extras.insert("angle_tune".into(), -5i16 as u16);
            assert_eq!(g.patch(&img, &t), vec![(A_TUNE_ON, vec![1, 0x54]), (A_TUNE, vec![0xFB, 0x5A])]);
        }
    }

    #[test]
    fn unknown_values_stay() {
        let mut img = image(&P3950);
        put_pair(&mut img, A_RATE, 64); // 8000 Hz, set elsewhere
        img[A_DPI] ^= 1;
        put_pair(&mut img, A_DEBOUNCE, 30);
        put_pair(&mut img, 173, 7);
        img[A_TUNE_ON + 1] = 0;
        let s = P3950.settings(&img);
        assert_eq!((s.rate_idx, s.dpi[0], s.debounce_ms, s.extras.get("sleep"), s.extras.get("angle_tune")), (KEEP, 0, DEB_KEEP, None, None));
        let mut n = s.clone();
        n.dpi[1] = 900;
        let w = P3950.patch(&img, &n);
        assert_eq!(w.iter().map(|x| x.0).collect::<Vec<_>>(), [A_DPI + 4]);
        assert!(!P3950.allowed(&write(A_RATE, &[64, check(&[64])]), &[]), "8000 Hz");
    }

    #[test]
    fn whitelist() {
        let free = [1, 2, 3, 4];
        let g = &P3950;
        for f in [ask(ONLINE), ask(BATTERY), ask(VERSION), ask(MODEL), ask(PROFILE_GET), frame(PROFILE_SET, 0, 1, &[3]), read(0, 10), read(250, 6), read(ck::macro_addr(5) + 380, 4)] {
            assert!(g.allowed(&f, &free), "{}", hex(&f));
        }
        let p = |a: usize, v: u8| write(a, &[v, check(&[v])]);
        for f in [
            frame(0x09, 0, 0, &[]),            // factory reset
            frame(0x05, 0, 2, &[0, CID]),      // pairing
            frame(0x06, 0, 0, &[]),
            frame(0x16, 0, 1, &[1]),           // long range
            frame(0x02, 0, 1, &[1]),           // driver status
            frame(0x14, 0, 4, &[1, 2, 3, 4]),  // receiver light
            frame(MODEL, 0, 8, &[1, 2, 3, 4]), // another hello
            frame(PROFILE_SET, 0, 1, &[4]),
            read(250, 7),
            read(0, 11),
            p(A_RATE, 64),
            p(A_RATE, 3),
            p(A_COUNT, 7),
            p(A_COUNT, 0),
            p(A_STAGE, 6),
            p(A_LOD, 4),
            p(A_DEBOUNCE, 16),
            p(173, 2),
            p(A_TUNE, 31),
            p(A_TUNE_ON, 0),
            p(94, 1),                          // `LightPowerSave`, meaning unknown
            p(160, 1),                         // decorative light, not on these mice
            p(227, 1),
            write(A_RATE, &[1, 0x55]),
            write(A_DPI, &[0x17, 0x17, 0, 0x28]),
            write(A_DPI, &[0x18, 0x17, 0, check(&[0x18, 0x17, 0])]),
            write(A_COLOR, &[1, 2, 3, 0]),
            write(0, &[1, 0x54, 6, 0x4F]),     // two fields at once
        ] {
            assert!(!g.allowed(&f, &free), "{}", hex(&f));
        }
        assert!(g.allowed(&p(225, 1), &free) && !P3341.allowed(&p(225, 1), &free), "20K FPS on the PAW3950 mice only");
        assert!(g.allowed(&p(A_BRIGHT, 255), &free) && !P3341.allowed(&p(A_BRIGHT, 255), &free));
        assert!(!g.allowed(&p(A_BRIGHT, 100), &free));
        assert!(g.allowed(&write(A_DPI + 4 * 7, &P3950.encode_dpi(42000)), &free) && !g.allowed(&write(A_DPI, &P3341.encode_dpi(52000)), &free));
        // buttons: never the left one, the DPI button only where it exists, only the hub's own actions
        let rec = |k: usize, r: [u8; 3]| write(ck::KEYS_ADDR + 4 * k, &[r[0], r[1], r[2], check(&r)]);
        assert!(g.allowed(&rec(1, [1, 4, 0]), &free) && g.allowed(&rec(2, [5, 0, 0]), &free) && g.allowed(&rec(3, [6, 3, 0xFE]), &free));
        assert!(g.allowed(&rec(4, [4, 50, 2]), &free) && g.allowed(&rec(4, [3, 2, 0]), &free));
        for f in [rec(0, [1, 2, 0]), rec(5, [1, 2, 0]), rec(1, [9, 0, 0]), rec(1, [7, 0, 0]), rec(1, [8, 1, 0]), rec(1, [10, 15, 0]), rec(3, [6, 2, 1]), rec(3, [6, 3, 0])]
        {
            assert!(!g.allowed(&f, &free), "{}", hex(&f));
        }
        assert!(g.allowed(&rec(5, [1, 2, 0]), &[1, 2, 3, 4, 5]));
        assert!(g.allowed(&write(ck::macro_addr(3), &[1; 10]), &free) && !g.allowed(&write(ck::macro_addr(0), &[1; 10]), &free));
        assert!(!g.allowed(&write(ck::macro_addr(5), &[1; 10]), &free) && g.allowed(&write(ck::macro_addr(5), &[1; 10]), &[5]));
        assert!(g.allowed(&write(ck::shortcut_addr(2), &[1; 10]), &free) && !g.allowed(&write(ck::shortcut_addr(0), &[1; 10]), &free));
    }

    #[test]
    fn light() {
        let img = image(&P3950);
        let l = P3950.light(&img);
        assert_eq!((l.effect, l.brightness, l.speed, l.colors.len()), (Some(1), Some(3), Some(5), 6));
        assert_eq!(l.colors[2].as_deref(), Some("#0000ff"));
        assert!(P3950.patch_light(&img, &l).unwrap().is_empty());
        let mut n = l.clone();
        (n.effect, n.brightness, n.speed) = (Some(0), Some(10), Some(1));
        n.colors[0] = Some("#102030".into());
        let w = P3950.patch_light(&img, &n).unwrap();
        assert_eq!(w, vec![(A_COLOR, vec![0x10, 0x20, 0x30, check(&[0x10, 0x20, 0x30])]), (A_LIGHT_ON, vec![0, 0x55]), (A_BRIGHT, vec![255, 0x56]), (A_SPEED, vec![1, 0x54])]);
        let mut off = img.clone();
        for (a, d) in &w {
            off[*a..*a + d.len()].copy_from_slice(d);
            assert!(P3950.allowed(&write(*a, d), &[]));
        }
        assert_eq!(P3950.light(&off), n);
        // back on with breathing: the mode, then the switch
        let on = P3950.patch_light(&off, &Light { effect: Some(2), ..n.clone() }).unwrap();
        assert_eq!(on, vec![(A_EFFECT, vec![2, 0x53]), (A_LIGHT_ON, vec![1, 0x54])]);
        // the PAW3341 mouse: colours only
        let l = P3341.light(&image(&P3341));
        assert_eq!((l.effect, l.brightness, l.colors.len()), (None, None, 6));
        assert!(P3341.patch_light(&image(&P3341), &Light { effect: Some(0), ..l }).unwrap().is_empty());
        assert!(P3950.patch_light(&img, &Light { brightness: Some(11), ..P3950.light(&img) }).is_err());
    }

    pub struct Sim {
        pub flash: Vec<u8>,
        pub id: (u8, u8, u8),
        pub profile: Option<u8>,
        /// Writes let through before one is lost.
        pub fail_after: Option<usize>,
        pub log: Vec<[u8; LEN]>,
    }

    impl Sim {
        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            self.log.push(*f);
            let mut r = *f;
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            match f[1] {
                READ => r[6..6 + n].copy_from_slice(&self.flash[a..a + n]),
                WRITE => {
                    if let Some(k) = self.fail_after.as_mut() {
                        if *k == 0 {
                            // one write is lost, the mouse answers again after it
                            self.fail_after = None;
                            return Err("mouse tidak menjawab".into());
                        }
                        *k -= 1;
                    }
                    self.flash[a..a + n].copy_from_slice(&f[6..6 + n]);
                }
                ONLINE => r[6] = 1,
                MODEL => (r[10], r[11], r[12]) = self.id,
                BATTERY => (r[6], r[7], r[8], r[9]) = (80, 0, 0, 0),
                VERSION => (r[6], r[7]) = (1, 0x23),
                PROFILE_GET => match self.profile {
                    Some(p) => r[6] = p,
                    None => r[2] = 1,
                },
                PROFILE_SET => self.profile = Some(f[6]),
                _ => {}
            }
            r[16] = check(&r[..16]);
            Ok(r)
        }
    }

    fn sim(g: &'static Group, mid: u8) -> (Xtreme, Ctx) {
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let mut d = Xtreme::new(g);
        d.mid = Some(mid);
        d.sim = Some(Sim { flash: image(g), id: (CID, mid, 5), profile: Some(0), fail_after: None, log: vec![] });
        d.read_all(&cx);
        d.sim.as_mut().unwrap().log.clear();
        (d, cx)
    }

    fn written(d: &mut Xtreme) -> Vec<usize> {
        let log = std::mem::take(&mut d.sim.as_mut().unwrap().log);
        log.iter().filter(|f| f[1] == WRITE).map(|f| (f[3] as usize) << 8 | f[4] as usize).collect()
    }

    #[test]
    fn simulated_mouse() {
        let (mut d, cx) = sim(&P3950, 6);
        let st = cx.state();
        assert_eq!((st.profile, st.buttons, st.limits.as_ref().unwrap().rates_hz.as_deref()), (Some(1), Some(DEFAULT_BUTTONS), Some(&RATES_HZ[..])));
        assert_eq!(st.battery.unwrap().percent, Some(80));
        assert_eq!(st.firmware.unwrap().mouse, "v1.23");
        // a one-field change writes that field only
        let mut s = d.fresh_settings(&cx).unwrap().unwrap();
        s.rate_idx = 6;
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!((written(&mut d), cx.state().settings), (vec![A_RATE], Some(s.clone())));
        // the mouse changed meanwhile: nothing is written over it
        put_pair(&mut d.sim.as_mut().unwrap().flash, A_DEBOUNCE, 2);
        assert_eq!(d.apply_settings(&cx, s.clone()), Err(STALE.into()));
        assert!(written(&mut d).is_empty());
        // a write that fails half way: the first one goes back
        let s = cx.state().settings.unwrap();
        let mut n = s.clone();
        (n.debounce_ms, n.dpi[2]) = (4, 1000);
        d.sim.as_mut().unwrap().fail_after = Some(1);
        assert!(d.apply_settings(&cx, n).is_err());
        assert_eq!(cx.state().settings, Some(s.clone()));
        d.sim.as_mut().unwrap().fail_after = None;
        written(&mut d);

        // light: once saved, then written
        let l = cx.state().light.unwrap();
        d.apply_light(&cx, &Light { effect: Some(2), ..l }).unwrap();
        assert_eq!(written(&mut d), [A_EFFECT]);

        // buttons: shortcut first, then its record; a macro only from its own slot, once it is in the mouse
        let mut b = DEFAULT_BUTTONS;
        b[4] = [0x10, 1, 6, 0];
        b[5] = [0x30, 0xE9, 0, 0];
        d.apply_buttons(&cx, b).unwrap();
        let w = written(&mut d);
        assert!(w.iter().position(|a| *a == ck::shortcut_addr(4)) < w.iter().position(|a| *a == ck::KEYS_ADDR + 16));
        assert_eq!(cx.state().buttons, Some(b));
        b[3] = [0x70, 2, 1, MACRO_MODE_COUNT];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("slotnya sendiri"));
        b[3] = [0x70, 3, 1, MACRO_MODE_HOLD];
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("kosong"));
        let e = |down| MacroEvent { kind: MacroKind::Key, code: 4, down, delay: 20 };
        let mac = Some(Macro { name: "Uji".into(), events: vec![e(true), e(false)] });
        assert!(d.upload_macro(&cx, &[mac.clone()], &[]).is_err(), "slot 1 = left button");
        let slots = vec![None, None, None, mac.clone()];
        d.upload_macro(&cx, &slots, &[]).unwrap();
        assert!(written(&mut d).iter().all(|a| (ck::macro_addr(3)..ck::macro_addr(4)).contains(a)));
        d.upload_macro(&cx, &slots, &[3]).unwrap();
        assert_eq!(written(&mut d), Vec::<usize>::new(), "already there");
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        for i in [0, 6] {
            let mut x = b;
            x[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, x).is_err());
        }
        // a button write that fails: the old record and shortcut go back
        let before = d.sim.as_ref().unwrap().flash.clone();
        let mut x = b;
        (x[1], x[2]) = ([0x10, 2, 9, 0], [0, 0, 0, 0]);
        d.sim.as_mut().unwrap().fail_after = Some(2);
        assert!(d.apply_buttons(&cx, x).is_err());
        d.sim.as_mut().unwrap().fail_after = None;
        assert!(d.sim.as_ref().unwrap().flash == before);
        assert_eq!(cx.state().buttons, Some(b));
        written(&mut d);
        let dir = std::env::temp_dir().join(format!("wisp-vortex-ignix-xtreme-mid6-{}", std::process::id())).join("mouse-backup");
        assert!(std::fs::read_dir(dir).unwrap().count() >= 3, "light, buttons, shortcuts, macro");

        // profiles; switched on the mouse itself: nothing is written on top
        d.set_profile(&cx, 3).unwrap();
        assert_eq!(cx.state().profile, Some(3));
        d.sim.as_mut().unwrap().profile = Some(0);
        assert_eq!(d.apply_settings(&cx, cx.state().settings.unwrap()), Err(OTHER_PROFILE.into()));
        // another mouse behind the receiver
        d.sim.as_mut().unwrap().id = (2, 7, 5);
        assert!(d.apply_buttons(&cx, b).unwrap_err().contains("mouse lain"));
        assert!(written(&mut d).is_empty());
    }

    #[test]
    fn five_button_mice_and_slow_links() {
        let (mut d, cx) = sim(&P3341, 25);
        d.sim.as_mut().unwrap().id.2 = 0;
        d.read_all(&cx);
        let st = cx.state();
        assert_eq!(st.limits.as_ref().unwrap().rates_hz.as_deref(), Some(&RATES_HZ[..4]));
        assert_eq!(st.limits.unwrap().remappable, Some(vec![1, 2, 3, 4]));
        let mut s = st.settings.unwrap();
        s.rate_idx = 5;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("2000 Hz"));
        let mut b = DEFAULT_BUTTONS;
        b[5] = [0, 0, 0, 0];
        assert!(d.apply_buttons(&cx, b).is_err());
        assert!(written(&mut d).is_empty());
        assert!(is_xtreme(CID, 25) && is_xtreme(CID, 6) && !is_xtreme(CID, 10) && !is_xtreme(2, 7));
    }

    /// cfg.json's other cable / receiver pair, also the AERO's. Not opened until a real mouse proves how to tell them apart.
    const PIDS_SHARED: [u16; 2] = [0xFB36, 0xFB35];

    #[test]
    fn caps() {
        for c in [&CAPS_3950, &CAPS_3341] {
            assert!(!c.verified && c.id.starts_with("vortex") && !c.rates_hz.contains(&8000));
            assert_eq!(c.usb_ids, PIDS.map(|p| (VID, p.0)));
            assert!(!c.usb_ids.iter().any(|(_, p)| PIDS_SHARED.contains(p)), "FB35/FB36 wait for a real mouse");
        }
    }
}
