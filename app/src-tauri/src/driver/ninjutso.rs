// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/ninjutso/index.ts, src/drivers/ninjutso/hid.ts
//! Ninjutso: two protocols. Current (VID 0x093A: Sora V3, TEN / TEN AIR): feature report 6 (15 bytes)
//! `[cmd,0,0,1,0,nargs,profile,args..]`, the reply value at byte 8 (report id = byte 0); DPI writes are wrapped by
//! control report 3 (pause / resume). Legacy Sora V2 (VID 0x1915): feature report 5 (31 bytes) for single commands and
//! report 4 (703 bytes, 73 on the "Sora V2 8K") for the whole settings block with a byte-sum checksum.
//! See docs/ninjutso-protocol.md. Nothing is hardware-verified.
//!
//! Left out: 8000 Hz, angle tuning, receiver lighting, DPI stage count, firmware update, pairing.

use std::collections::BTreeMap;

use super::budget::{gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x093A;
pub const VID_LEGACY: u16 = 0x1915;
const RID: u8 = 6;
const LEN: usize = 15;
const RID_CTL: u8 = 3;
const CTL_LEN: usize = 63;
const RID_V2: u8 = 5;
const V2_LEN: usize = 31;
const RID_BLOCK: u8 = 4;
const BLOCK_LEN: usize = 703;
const BLOCK_COMPACT: usize = 73;
const PAUSE: [u8; 5] = [27, 26, 0, 0, 1];
const RESUME: [u8; 5] = [28, 27, 0, 0, 1];

// current commands: read / write
const BATTERY_CHARGING: u8 = 17;
const BATTERY_PERCENT: u8 = 18;
const PROFILE: u8 = 16;
const STAGE: (u8, u8) = (28, 27);
const STAGE_COUNT: u8 = 30;
const DPI: (u8, u8) = (4, 3);
const RATE: (u8, u8) = (6, 5);
const LOD: (u8, u8) = (8, 7);
const MOTION: (u8, u8) = (14, 13);
const SYSTEM: (u8, u8) = (12, 11);
const HYPER: (u8, u8) = (23, 22);
const SLAM: (u8, u8) = (42, 41);
const OPTICAL: (u8, u8) = (50, 49);
const SLEEP: (u8, u8) = (25, 24);
const PAIRED: u8 = 167;

const IDS: &[(u16, u16)] = &[
    (VID, 0xE010),
    (VID, 0xEB02),
    (VID, 0xE020),
    (VID, 0xEA01),
    (VID, 0xEB01),
    (VID_LEGACY, 0xAE11),
    (VID_LEGACY, 0xAE12),
    (VID_LEGACY, 0xAE13),
    (VID_LEGACY, 0xAE14),
    (VID_LEGACY, 0xAE15),
    (VID_LEGACY, 0xAE16),
    (VID_LEGACY, 0xAE1C),
    (VID_LEGACY, 0xAE8C),
    (VID_LEGACY, 0xAE8A),
];

fn wireless(vid: u16, pid: u16) -> bool {
    match vid {
        VID => matches!(pid, 0xEB01 | 0xEB02),
        _ => matches!(pid, 0xAE1C | 0xAE8C | 0xAE8A),
    }
}

// ---------- caps ----------

const LOD3: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
const LOD2: &[(u16, &str)] = &[(1, "Sedang"), (2, "Tinggi")];
const SYS3: &[(u16, &str)] = &[(0, "High Speed"), (1, "Competitive"), (2, "Ultra")];
const SYS2: &[(u16, &str)] = &[(0, "High Speed"), (1, "Competitive")];
const SLAM_OPTS: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
const OPT: &[(u16, &str)] = &[(0, "Standard"), (1, "Burst")];
const SLEEPS: &[(u16, &str)] = &[
    (60, "1 menit"),
    (120, "2 menit"),
    (180, "3 menit"),
    (300, "5 menit"),
    (600, "10 menit"),
    (900, "15 menit"),
];
const fn ex(key: &'static str, label: &'static str, options: &'static [(u16, &'static str)]) -> Extra {
    Extra { key, label, options }
}
const E_LOD3: Extra = ex("lod", "Lift-off distance", LOD3);
const E_LOD2: Extra = ex("lod", "Lift-off distance", LOD2);
const E_MOTION: Extra = ex("motion_sync", "Motion Sync", TOGGLE);
const E_SYS3: Extra = ex("system_mode", "Mode sistem", SYS3);
const E_SYS2: Extra = ex("system_mode", "Mode sistem", SYS2);
const E_HYPER: Extra = ex("hyper_click", "HyperClick", TOGGLE);
const E_SLAM: Extra = ex("slam_click", "Slam-Click", SLAM_OPTS);
const E_OPT: Extra = ex("optical", "Optical engine", OPT);
const E_SLEEP: Extra = ex("sleep", "Waktu tidur", SLEEPS);

static EX_V3: [Extra; 7] = [E_LOD3, E_MOTION, E_SYS3, E_HYPER, E_SLAM, E_OPT, E_SLEEP];
static EX_TEN: [Extra; 6] = [E_LOD3, E_MOTION, E_SYS2, E_HYPER, E_SLAM, E_SLEEP];
static EX_V2_3: [Extra; 4] = [E_LOD3, E_MOTION, E_SYS2, E_SLAM];
static EX_V2_2: [Extra; 4] = [E_LOD2, E_MOTION, E_SYS2, E_SLAM];

const RATES_1K: [u16; 1] = [1000];
const RATES_4K: [u16; 3] = [1000, 2000, 4000];
const MODELS: &[&str] = &["Ninjutso Sora V2", "Ninjutso Sora V3", "Ninjutso TEN / TEN AIR"];

const fn caps(rates: &'static [u16], extras: &'static [Extra], dpi_max: u16, dpi_step: u16, dpi_min: u16) -> Caps {
    Caps {
        id: "ninjutso",
        name: "Ninjutso",
        models: MODELS,
        verified: false,
        settings: true,
        dpi_min,
        dpi_max,
        dpi_step,
        rates_hz: rates,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 4,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps(&RATES_4K, &EX_V3, 45000, 1, 1);
static C_TEN: Caps = caps(&RATES_4K, &EX_TEN, 30000, 50, 50);
static C_V2_1K_3: Caps = caps(&RATES_1K, &EX_V2_3, 30000, 50, 50);
static C_V2_1K_2: Caps = caps(&RATES_1K, &EX_V2_2, 30000, 50, 50);
static C_V2_4K_3: Caps = caps(&RATES_4K, &EX_V2_3, 30000, 50, 50);
/// A current-protocol receiver paired with a mouse id not in the list: how it stores DPI is not known.
static C_UNKNOWN: Caps =
    Caps { onboard: Onboard { dpi_readonly: true, ..super::NO_ONBOARD }, ..caps(&RATES_4K, &EX_TEN, 30000, 50, 50) };
static C_V2_4K_2: Caps = caps(&RATES_4K, &EX_V2_2, 30000, 50, 50);

// ---------- frames ----------

pub fn request(cmd: u8, profile: u8, args: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; LEN];
    b[0] = cmd;
    b[3] = 1;
    b[5] = args.len() as u8;
    b[6] = profile;
    b[7..7 + args.len()].copy_from_slice(args);
    b
}

fn control(seq: [u8; 5]) -> Vec<u8> {
    let mut b = vec![0u8; CTL_LEN];
    b[..5].copy_from_slice(&seq);
    b
}

/// Legacy report 5: `[cmd,0,0,1,0,profile,sel,0,data..]`.
fn v2(cmd: u8, profile: u8, sel: u8, data: &[u8]) -> Vec<u8> {
    let mut b = vec![0u8; V2_LEN];
    b[0] = cmd;
    b[3] = 1;
    b[5] = profile;
    b[6] = sel;
    b[8..8 + data.len()].copy_from_slice(data);
    b
}

fn current_ok(d: &[u8]) -> bool {
    if d.len() != LEN || d[1] != 0 || d[2] != 0 || d[3] != 1 || d[4] != 0 || d[5] > 4 {
        return false;
    }
    let n = d[5] as usize;
    let a = &d[7..7 + n];
    if d[7 + n..].iter().any(|&b| b != 0) {
        return false;
    }
    match (d[0], a) {
        (16 | 17 | 18 | 28 | 30 | 6 | 8 | 14 | 12 | 23 | 42 | 50 | 25 | PAIRED, []) => true,
        (21, [s]) => *s <= 1,
        (4, [s]) => *s < 4,
        (3, [s, _, _, 0]) => *s < 4,
        (27, [s]) => *s < 4,
        (5, [c]) => (1..=3).contains(c),
        (7 | 41, [c]) => *c <= 2,
        (11, [c]) => *c <= 2,
        (13 | 22 | 49, [c]) => *c <= 1,
        (24, [m]) => (1..=15).contains(m),
        _ => false,
    }
}

fn v2_ok(d: &[u8]) -> bool {
    if d.len() != V2_LEN || d[1] != 0 || d[2] != 0 || d[3] != 1 || d[4] != 0 || d[7] != 0 {
        return false;
    }
    let zero = |from: usize| d[from..].iter().all(|&b| b == 0);
    match (d[0], d[6]) {
        (13, 22) => zero(8),
        (9, 0 | 4) => zero(8),
        (40, 2) => d[5] == 0 && zero(8),
        (10 | 11, 22) => d[8] <= 2 && zero(9),
        (6, 22) => d[8] <= 1 && zero(9),
        (14, 22) => d[8] < 4 && zero(9),
        (23, 22) => (1..=2).contains(&d[8]) && zero(9),
        (36, 1) => d[8] <= 2 && zero(9),
        (5, 22) => {
            let n = d[8] as usize;
            (1..=4).contains(&n) && zero(9 + n * 2)
        }
        _ => false,
    }
}

fn allowed(x: &Xfer) -> bool {
    match x {
        Xfer::Feature(RID, d) => current_ok(d),
        Xfer::Feature(RID_CTL, d) => d.len() == CTL_LEN && (*d == control(PAUSE) || *d == control(RESUME)),
        Xfer::Feature(RID_V2, d) => v2_ok(d),
        Xfer::Feature(RID_BLOCK, d) => {
            matches!(d.len(), BLOCK_LEN | BLOCK_COMPACT) && d[..5] == [38, 0, 0, 1, 0] && d[6..].iter().all(|&b| b == 0)
        }
        _ => false,
    }
}

// ---------- transport ----------

/// One current-protocol read; `attempts` 1 for features the mouse may not have.
fn get(l: &mut dyn Link, cmd: u8, profile: u8, args: &[u8], attempts: usize) -> Result<Vec<u8>, String> {
    for i in 0..attempts {
        l.send(&Xfer::Feature(RID, request(cmd, profile, args)))?;
        gap(if i == 0 { 30 } else { 60 });
        let r = l.get_feature(RID)?;
        if r.len() >= 11 && r[1] == cmd {
            return Ok(r[8..].to_vec());
        }
    }
    Err(format!("Ninjutso tidak menjawab perintah {cmd}"))
}

fn opt(l: &mut dyn Link, cmd: u8, profile: u8) -> Option<u8> {
    get(l, cmd, profile, &[], 1).ok().map(|v| v[0])
}

fn set(l: &mut dyn Link, cmd: u8, profile: u8, args: &[u8]) -> Result<(), String> {
    l.send(&Xfer::Feature(RID, request(cmd, profile, args)))?;
    gap(30);
    Ok(())
}

/// A legacy reply with the report id in front (some hosts drop it).
fn v2_reply(l: &mut dyn Link, id: u8, cmd: u8) -> Result<Vec<u8>, String> {
    let mut r = l.get_feature(id)?;
    if r.first() != Some(&id) && r.first() == Some(&cmd) {
        r.insert(0, id);
    }
    if r.len() < 13 || r[1] != cmd {
        return Err(format!("Sora V2 tidak menjawab perintah {cmd}"));
    }
    Ok(r)
}

fn v2_send(l: &mut dyn Link, req: Vec<u8>) -> Result<(), String> {
    l.send(&Xfer::Feature(RID_V2, req))?;
    gap(30);
    Ok(())
}

// ---------- protocol ----------

pub static SPEC: Spec = Spec {
    brand: "Ninjutso",
    pages: &[
        (VID, 0xFF00, None),
        (VID, 0xFF01, None),
        (VID, 0x00FF, None),
        (VID, 0xFFA0, None),
        (VID_LEGACY, 0xFF00, None),
        (VID_LEGACY, 0xFF01, None),
        (VID_LEGACY, 0x00FF, None),
        (VID_LEGACY, 0xFFA0, None),
    ],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    // OpenMouse identifies these by their feature reports, not by a usage page
    path_ok: |c, _| c.feature_len as usize > CTL_LEN,
};

#[derive(Default)]
pub struct Ninjutso {
    legacy: bool,
    compact: bool,
    /// Product id of the mouse (the receiver is asked which one it is paired with).
    mouse: u16,
    high_rate: bool,
}

impl Ninjutso {
    fn direct(&self) -> bool {
        matches!(self.mouse, 0xE010 | 0xEB02)
    }

    fn unknown(&self) -> bool {
        !self.legacy && !IDS.contains(&(VID, self.mouse))
    }

    fn profile(l: &mut dyn Link) -> Result<u8, String> {
        Ok(get(l, PROFILE, 0, &[], 4)?[0].max(1))
    }

    fn encode_dpi(&self, d: u16) -> Result<[u8; 2], String> {
        let ok = if self.direct() { (1..=45000).contains(&d) } else { (50..=30000).contains(&d) && d % 50 == 0 };
        if !ok {
            return Err("DPI di luar rentang mouse ini".into());
        }
        Ok(if self.direct() { d } else { d / 50 - 1 }.to_le_bytes())
    }

    fn decode_dpi(&self, lo: u8, hi: u8) -> u16 {
        let v = u16::from_le_bytes([lo, hi]);
        if self.direct() { v } else { v.saturating_add(1).saturating_mul(50) }
    }

    fn v2_profile(l: &mut dyn Link) -> Result<u8, String> {
        for _ in 0..2 {
            v2_send(l, v2(13, 0, 22, &[]))?;
            let r = v2_reply(l, RID_V2, 13)?;
            if r[9] != 0 {
                return Ok(r[9]);
            }
        }
        Err("Sora V2 tidak melaporkan profil".into())
    }

    /// (profile, settings data = reply from byte 9) of the legacy block, checksum verified.
    fn v2_block(&self, l: &mut dyn Link) -> Result<(u8, Vec<u8>), String> {
        let profile = Self::v2_profile(l)?;
        let len = if self.compact { BLOCK_COMPACT } else { BLOCK_LEN };
        let mut req = vec![0u8; len];
        req[..6].copy_from_slice(&[38, 0, 0, 1, 0, profile]);
        l.send(&Xfer::Feature(RID_BLOCK, req))?;
        gap(90);
        let r = v2_reply(l, RID_BLOCK, 38)?;
        let (end, at) = if self.compact { (71, 72) } else { (701, 702) };
        if r.len() < at + 2 {
            return Err("blok pengaturan Sora V2 terlalu pendek".into());
        }
        let sum: u32 = r[..end].iter().map(|&b| b as u32).sum();
        if sum != u16::from_le_bytes([r[at], r[at + 1]]) as u32 {
            return Err("checksum pengaturan Sora V2 tidak cocok".into());
        }
        Ok((profile, r[9..].to_vec()))
    }

    fn read_v2(&self, l: &mut dyn Link) -> Result<Settings, String> {
        let (_, d) = self.v2_block(l)?;
        let count = d[11].clamp(1, 4);
        let mut dpi = [0u16; STAGES];
        for i in 0..count as usize {
            dpi[i] = (u16::from_le_bytes([d[12 + i * 2], d[13 + i * 2]]).saturating_add(1)).saturating_mul(50);
        }
        let mut ex = BTreeMap::new();
        ex.insert("lod".to_string(), d[22].min(2) as u16);
        ex.insert("motion_sync".to_string(), (d[23] == 1) as u16);
        ex.insert("system_mode".to_string(), d[21].saturating_sub(1).min(1) as u16);
        ex.insert("slam_click".to_string(), if d[25] <= 2 { d[25] as u16 } else { 1 });
        let hz: u16 = if self.high_rate { [1000, 2000, 4000, 8000].get(d[24] as usize).copied().unwrap_or(1000) } else { 1000 };
        Ok(Settings {
            rate_idx: RATES_4K.iter().position(|&r| r == hz).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: count,
            active_stage: d[20].min(count - 1) + 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: ex,
        })
    }

    fn write_v2(&self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let (profile, d) = self.v2_block(l)?;
        let n = cur.dpi_count as usize;
        if (0..n).any(|i| new.dpi[i] != cur.dpi[i]) {
            let count = d[11].clamp(1, 4) as usize;
            if count != n {
                return Err("jumlah stage DPI berubah di mouse; baca ulang".into());
            }
            let mut data = vec![count as u8];
            for i in 0..count {
                let v = if new.dpi[i] != cur.dpi[i] { self.encode_dpi(new.dpi[i])? } else { [d[12 + i * 2], d[13 + i * 2]] };
                data.extend_from_slice(&v);
            }
            let mut req = v2(5, profile, 22, &[]);
            req[8..8 + data.len()].copy_from_slice(&data);
            v2_send(l, req)?;
        }
        if new.active_stage != cur.active_stage {
            v2_send(l, v2(14, profile, 22, &[new.active_stage - 1]))?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let max = if self.high_rate { 3 } else { 1 };
            if new.rate_idx > max {
                return Err("polling di luar batas".into());
            }
            v2_send(l, v2(10, profile, 22, &[new.rate_idx - 1]))?;
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        if let Some(v) = changed("lod") {
            if v > 2 || (v == 0 && !matches!(self.mouse, 0xAE14..=0xAE16)) {
                return Err("lift-off ini tidak ada di Sora V2 ini".into());
            }
            v2_send(l, v2(11, profile, 22, &[v as u8]))?;
        }
        if let Some(v) = changed("motion_sync") {
            v2_send(l, v2(6, profile, 22, &[(v == 1) as u8]))?;
        }
        if let Some(v) = changed("system_mode") {
            v2_send(l, v2(23, profile, 22, &[v as u8 + 1]))?;
        }
        if let Some(v) = changed("slam_click") {
            v2_send(l, v2(36, profile, 1, &[v as u8]))?;
        }
        Ok(())
    }

    fn read_current(&self, l: &mut dyn Link) -> Result<Settings, String> {
        let p = Self::profile(l)?;
        let stage = get(l, STAGE.0, p, &[], 4)?[0].min(3);
        let count = opt(l, STAGE_COUNT, p).unwrap_or(1).clamp(1, 4).max(stage + 1);
        let mut dpi = [0u16; STAGES];
        for i in 0..count {
            let v = get(l, DPI.0, p, &[i], 4)?;
            dpi[i as usize] = self.decode_dpi(v[0], v[1]);
        }
        let code = get(l, RATE.0, p, &[], 4)?[0];
        let mut ex = BTreeMap::new();
        ex.insert("lod".to_string(), get(l, LOD.0, p, &[], 4)?[0].min(2) as u16);
        let mut add = |k: &str, v: Option<u8>, max: u8| {
            if let Some(v) = v.filter(|&v| v <= max) {
                ex.insert(k.to_string(), v as u16);
            }
        };
        add("motion_sync", opt(l, MOTION.0, p), 1);
        add("system_mode", opt(l, SYSTEM.0, p), if self.direct() { 2 } else { 1 });
        add("hyper_click", opt(l, HYPER.0, p), 1);
        add("slam_click", opt(l, SLAM.0, p), 2);
        if self.direct() {
            add("optical", opt(l, OPTICAL.0, p), 1);
        }
        if let Some(m) = opt(l, SLEEP.0, p).filter(|m| SLEEPS.iter().any(|&(s, _)| s == *m as u16 * 60)) {
            ex.insert("sleep".to_string(), m as u16 * 60);
        }
        Ok(Settings {
            rate_idx: if (1..=3).contains(&code) { code } else { KEEP },
            dpi_count: count,
            active_stage: stage + 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: ex,
        })
    }

    fn write_current(&self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let p = Self::profile(l)?;
        for i in 0..cur.dpi_count as usize {
            if new.dpi[i] != cur.dpi[i] {
                if self.unknown() {
                    return Err("DPI mouse ini hanya bisa dibaca".into());
                }
                let [lo, hi] = self.encode_dpi(new.dpi[i])?;
                l.send(&Xfer::Feature(RID_CTL, control(PAUSE)))?;
                gap(30);
                let r = set(l, DPI.1, p, &[i as u8, lo, hi, 0]);
                // always resume, also after a failed write
                l.send(&Xfer::Feature(RID_CTL, control(RESUME)))?;
                gap(30);
                r?;
            }
        }
        if new.active_stage != cur.active_stage {
            set(l, STAGE.1, p, &[new.active_stage - 1])?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            if new.rate_idx > 3 {
                return Err("polling di luar batas".into());
            }
            set(l, RATE.1, p, &[new.rate_idx])?;
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        for (key, cmd) in [("lod", LOD.1), ("motion_sync", MOTION.1), ("system_mode", SYSTEM.1), ("hyper_click", HYPER.1), ("slam_click", SLAM.1), ("optical", OPTICAL.1)] {
            if let Some(v) = changed(key) {
                if (key == "optical" && !self.direct()) || (key == "system_mode" && v == 2 && !self.direct()) {
                    return Err("tidak didukung mouse ini".into());
                }
                set(l, cmd, p, &[v as u8])?;
            }
        }
        if let Some(v) = changed("sleep") {
            set(l, SLEEP.1, p, &[(v / 60) as u8])?;
        }
        Ok(())
    }

    fn pick_caps(&self) -> &'static Caps {
        if !self.legacy {
            if self.unknown() {
                return &C_UNKNOWN;
            }
            return if self.direct() { &CAPS } else { &C_TEN };
        }
        let three = matches!(self.mouse, 0xAE14..=0xAE16);
        match (self.high_rate, three) {
            (false, false) => &C_V2_1K_2,
            (false, true) => &C_V2_1K_3,
            (true, false) => &C_V2_4K_2,
            (true, true) => &C_V2_4K_3,
        }
    }
}

impl Proto for Ninjutso {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        if !listed || !IDS.contains(&(vid, pid)) {
            return None;
        }
        self.legacy = vid == VID_LEGACY;
        self.compact = name == "Ninjutso Sora V2 8K";
        self.high_rate = matches!(pid, 0xAE8C | 0xAE8A);
        let radio = wireless(vid, pid);
        self.mouse = pid;
        // read-only: the paired mouse id, then the profile / settings block
        if self.legacy {
            if radio {
                v2_send(l, v2(40, 0, 2, &[])).ok()?;
                let r = v2_reply(l, RID_V2, 40).ok()?;
                self.mouse = u16::from_le_bytes([r[9], r[10]]);
            }
            self.v2_block(l).ok()?;
        } else {
            if radio {
                let v = get(l, PAIRED, 0, &[], 4).ok()?;
                self.mouse = u16::from_le_bytes([v[0], v[1]]);
            }
            Self::profile(l).ok()?;
        }
        let known = !self.unknown();
        let model = match (self.legacy, self.direct()) {
            _ if !known => "Ninjutso (model belum dikenal)",
            (true, _) => "Ninjutso Sora V2",
            (false, true) => "Ninjutso Sora V3",
            (false, false) => "Ninjutso TEN / TEN AIR",
        };
        let (mode, cable) = if radio { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: model.into(), caps: self.pick_caps(), known, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        if self.legacy { self.read_v2(l) } else { self.read_current(l) }
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if new.dpi_count != cur.dpi_count {
            return Err("jumlah stage DPI tidak bisa diubah".into());
        }
        if self.legacy { self.write_v2(l, cur, new) } else { self.write_current(l, cur, new) }
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let (pct, charging) = if self.legacy {
            let (_, d) = self.v2_block(l).ok()?;
            (d[7], d[8] == 1)
        } else {
            let pct = opt(l, BATTERY_PERCENT, 0)?;
            (pct, opt(l, BATTERY_CHARGING, 0) == Some(1))
        };
        Some(Battery { percent: Some(pct.min(100)).filter(|&p| p > 0), charging, ..Battery::now() })
    }
}

pub fn ninjutso() -> Engine<Ninjutso> {
    Engine::new(Ninjutso::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    struct M {
        /// current protocol: (cmd, stage) -> value bytes
        vals: HashMap<(u8, u8), Vec<u8>>,
        /// legacy block data (from byte 9)
        v2: Vec<u8>,
        last: Vec<u8>,
        stuck: bool,
        log: Vec<u8>,
        paired: u16,
    }

    fn model() -> M {
        let mut vals = HashMap::new();
        for (c, v) in [(16u8, 1u8), (28, 1), (30, 3), (6, 1), (8, 1), (14, 0), (12, 1), (23, 0), (42, 1), (50, 0), (25, 5), (18, 66), (17, 0)] {
            vals.insert((c, 0), vec![v, 0, 0]);
        }
        for (i, d) in [800u16, 1600, 3200].iter().enumerate() {
            let [lo, hi] = d.to_le_bytes();
            vals.insert((4, i as u8), vec![lo, hi, 0]);
        }
        let mut v2 = vec![0u8; BLOCK_LEN - 8];
        v2[7] = 55;
        v2[11] = 2;
        v2[12..14].copy_from_slice(&15u16.to_le_bytes()); // 800
        v2[14..16].copy_from_slice(&31u16.to_le_bytes()); // 1600
        v2[20] = 0;
        v2[21] = 1;
        v2[22] = 1;
        v2[24] = 0;
        v2[25] = 1;
        M { vals, v2, last: vec![], stuck: false, log: vec![], paired: 0xAE14 }
    }

    fn answer(m: &mut M, id: u8, d: &[u8]) {
        match id {
            RID_CTL => m.log.push(d[0]),
            RID => {
                let (cmd, n) = (d[0], d[5] as usize);
                let a = &d[7..7 + n];
                let write: Option<(u8, u8)> = match cmd {
                    3 => Some((4, a[0])),
                    27 => Some((28, 0)),
                    5 | 7 | 11 | 13 | 22 | 41 | 49 | 24 => Some((cmd + 1, 0)),
                    _ => None,
                };
                if let Some(k) = write {
                    m.log.push(cmd);
                    if !m.stuck {
                        let v = if cmd == 3 { vec![a[1], a[2], 0] } else { vec![a[0], 0, 0] };
                        m.vals.insert(k, v);
                    }
                    return;
                }
                let v = if cmd == PAIRED {
                    m.paired.to_le_bytes().to_vec()
                } else {
                    m.vals.get(&(cmd, if cmd == 4 { a[0] } else { 0 })).cloned().unwrap_or_default()
                };
                let mut r = vec![0u8; 16];
                r[0] = RID;
                if !v.is_empty() {
                    r[1] = cmd;
                    r[8..8 + v.len()].copy_from_slice(&v);
                }
                m.last = r;
            }
            RID_V2 => {
                let cmd = d[0];
                let mut r = vec![0u8; 32];
                r[0] = RID_V2;
                r[1] = cmd;
                match cmd {
                    13 => r[9] = 1,
                    40 => r[9..11].copy_from_slice(&m.paired.to_le_bytes()),
                    _ => {
                        m.log.push(cmd);
                        if !m.stuck {
                            match cmd {
                                5 => {
                                    let n = d[8] as usize;
                                    m.v2[12..12 + n * 2].copy_from_slice(&d[9..9 + n * 2]);
                                }
                                14 => m.v2[20] = d[8],
                                10 => m.v2[24] = d[8],
                                11 => m.v2[22] = d[8],
                                6 => m.v2[23] = d[8],
                                23 => m.v2[21] = d[8],
                                36 => m.v2[25] = d[8],
                                _ => panic!("unexpected {cmd}"),
                            }
                        }
                    }
                }
                m.last = r;
            }
            RID_BLOCK => {
                let mut r = vec![0u8; BLOCK_LEN + 1];
                r[0] = RID_BLOCK;
                r[1] = 38;
                r[9..9 + m.v2.len() - 2].copy_from_slice(&m.v2[..m.v2.len() - 2]);
                let sum: u32 = r[..701].iter().map(|&b| b as u32).sum();
                r[702..704].copy_from_slice(&(sum as u16).to_le_bytes());
                m.last = r;
            }
            _ => panic!("report {id}"),
        }
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, _| {
            let Xfer::Feature(id, d) = x else { panic!("output") };
            answer(&mut a.lock().unwrap(), *id, d);
        });
        let b = m.clone();
        s.on_get = Box::new(move |_| b.lock().unwrap().last.clone());
        s
    }

    fn engine(m: &Arc<Mutex<M>>, legacy: bool, mouse: u16) -> Engine<Ninjutso> {
        let mut e = ninjutso();
        e.proto.legacy = legacy;
        e.proto.mouse = mouse;
        e.proto.high_rate = true;
        e.sim = Some(sim(m));
        let c = e.proto.pick_caps();
        e.set_ident(testkit::ident("n", c, true));
        e
    }

    #[test]
    fn frames_match_openmouse() {
        assert_eq!(&request(3, 1, &[2, 0x20, 0x03, 0])[..11], &[3, 0, 0, 1, 0, 4, 1, 2, 0x20, 0x03, 0]);
        assert_eq!(&v2(36, 2, 1, &[2])[..9], &[36, 0, 0, 1, 0, 2, 1, 0, 2]);
        assert!(allowed(&Xfer::Feature(RID_CTL, control(PAUSE))));
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        let cur = |d: Vec<u8>| allowed(&Xfer::Feature(RID, d));
        assert!(cur(request(5, 1, &[3])) && !cur(request(5, 1, &[4]))); // 4 = 8000 Hz
        assert!(!cur(request(9, 1, &[0]))); // angle tuning
        assert!(!cur(request(160, 0, &[])));
        assert!(!cur(request(3, 1, &[4, 0, 0, 0])));
        assert!(!allowed(&Xfer::Feature(RID_CTL, control([1, 2, 3, 4, 5]))));
        assert!(!allowed(&Xfer::Feature(RID_V2, v2(10, 1, 22, &[3]))));
        assert!(!allowed(&Xfer::Feature(RID_V2, v2(99, 1, 22, &[]))));
        assert!(!allowed(&Xfer::Output(RID, request(16, 0, &[]))));
    }

    #[test]
    fn current_reads_and_writes() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m, false, 0xE010);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx), (3, 2, 1));
        assert_eq!(cur.dpi[..3], [800, 1600, 3200]);
        assert_eq!((cur.extras["sleep"], cur.extras["system_mode"]), (300, 1));
        let mut new = cur.clone();
        new.dpi[1] = 1234;
        new.rate_idx = 3;
        new.active_stage = 1;
        new.extras.insert("lod".into(), 2);
        new.extras.insert("sleep".into(), 600);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.vals[&(4, 1)][..2], 1234u16.to_le_bytes());
        assert_eq!(m.log, vec![27, 3, 28, 27, 5, 7, 24]);
    }

    #[test]
    fn legacy_reads_and_writes() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m, true, 0xAE14);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx), (2, 1, 1));
        assert_eq!(cur.dpi[..2], [800, 1600]);
        let mut new = cur.clone();
        new.dpi[1] = 2000;
        new.rate_idx = 3;
        new.active_stage = 2;
        new.extras.insert("motion_sync".into(), 1);
        new.extras.insert("system_mode".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(m.lock().unwrap().log, vec![5, 14, 10, 6, 23]);
    }

    #[test]
    fn a_mouse_that_ignores_the_write_is_an_error() {
        for legacy in [false, true] {
            let m = Arc::new(Mutex::new(model()));
            let mut e = engine(&m, legacy, if legacy { 0xAE14 } else { 0xE010 });
            let (cx, _) = testkit::ctx();
            let cur = e.fresh_settings(&cx).unwrap().unwrap();
            m.lock().unwrap().stuck = true;
            let mut new = cur.clone();
            new.dpi[0] = 900;
            assert!(e.apply_settings(&cx, new).is_err());
        }
    }

    #[test]
    fn identify_asks_the_receiver_which_mouse() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = Ninjutso::default();
        m.lock().unwrap().paired = 0xE020;
        let id = p.identify(&mut s, VID, 0xEB01, "", true).unwrap();
        assert!(!id.cable && id.model == "Ninjutso TEN / TEN AIR" && id.caps.dpi_step == 50);
        m.lock().unwrap().paired = 0xAE14;
        let id = p.identify(&mut s, VID_LEGACY, 0xAE1C, "", true).unwrap();
        assert!(id.model == "Ninjutso Sora V2" && id.caps.rates_hz == RATES_1K && id.caps.extras[0].options.len() == 3);
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(55));
        assert!(p.identify(&mut s, VID, 0x1111, "", false).is_none());
        for c in [&CAPS, &C_TEN, &C_V2_1K_2, &C_V2_1K_3, &C_V2_4K_2, &C_V2_4K_3] {
            assert!(!c.verified && !c.buttons && c.rates_hz.iter().all(|&r| r < 8000));
        }
    }

    #[test]
    fn unknown_paired_mouse_has_read_only_dpi() {
        let m = Arc::new(Mutex::new(model()));
        m.lock().unwrap().paired = 0x1234;
        let mut p = Ninjutso::default();
        let id = p.identify(&mut sim(&m), VID, 0xEB01, "", true).unwrap();
        assert!(!id.known && id.caps.onboard.dpi_readonly);
        // values in the /50 form, so the settings themselves pass the check
        for i in 0..3u8 {
            m.lock().unwrap().vals.insert((4, i), vec![15 + i, 0, 0]);
        }
        let mut e = engine(&m, false, 0x1234);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 900;
        assert!(e.apply_settings(&cx, new).unwrap_err().contains("hanya bisa dibaca"));
        assert!(m.lock().unwrap().log.is_empty());
    }
}
