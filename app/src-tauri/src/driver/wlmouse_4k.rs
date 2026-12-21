// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/wlmouse/beast-x-4k.ts, src/drivers/wlmouse/beast-x-4k-hid.ts, src/drivers/wlmouse/hid.ts (the 0xa887 exclusion note)
//! WLMouse Beast X 4K (36a7:a887). It never answers the compx feature protocol of the rest of the range: commands go
//! out as 63-byte output report 4 and each answer comes back as input report 4. See docs/wlmouse-protocol.md.
//!
//! Body after the report id: `[crc16 le of 2..31][cmd][len][addr le][status][data <= 24]`, CRC-16/MODBUS. Commands:
//! open session (01), close session (02), read (05), write (06). The active profile number is the byte at address 0
//! and its settings block (0x75 bytes) sits at `profile << 7`. A change is a read-modify-write of that block: only the
//! 24-byte chunks that differ are written, inside open/close, and the engine reads the block back afterwards.
//!
//! The usage page of the config collection is not stated by OpenMouse (only "output and input report 4"), so the
//! collection is found by that shape: no feature report, 64-byte in and out. Unproven writes (profile switch,
//! lighting, the clock bytes) are never touched: those bytes are written back exactly as read.

use std::collections::BTreeMap;

use super::budget::{Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Settings, STAGES};

pub const VID: u16 = 0x36A7;
pub const PID: u16 = 0xA887;
static IDS: [(u16, u16); 1] = [(VID, PID)];
const RID: u8 = 4;
const LEN: usize = 63;
const CHUNK: usize = 24;
const OPEN: u8 = 0x01;
const CLOSE: u8 = 0x02;
const READ: u8 = 0x05;
const WRITE: u8 = 0x06;

const BLOCK: usize = 0x75;
const STAGE_COUNT: usize = 0x09;
const HIGH_MODE: usize = 0x0A;
const POLLING: usize = 0x0B;
const ACTIVE: usize = 0x0C;
const LIFT: usize = 0x0D;
const STAGES_AT: usize = 0x0E;
const STAGE_LEN: usize = 9;
const SLOTS: usize = 8;
const SLEEP: usize = 0x56;
const DEBOUNCE: usize = 0x5A;
const SLAM: usize = 0x5B;
const SYNC: usize = 0x5C;
const PROFILE_MAX: u8 = 7;

const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const SLEEPS: &[(u16, &str)] = &[(30, "30 detik"), (60, "1 menit"), (300, "5 menit")];
const LOD: &[(u16, &str)] = &[(10, "1 mm"), (20, "2 mm")];
static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "sleep", label: "Waktu tidur", options: SLEEPS },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "slam_click", label: "Slam click prevention", options: TOGGLE },
    Extra { key: "high_mode", label: "High mode (maks. 1000 Hz)", options: TOGGLE },
];

pub static CAPS: Caps = Caps {
    id: "wlmouse-beast-x-4k",
    name: "WLMouse Beast X 4K",
    models: &["WLMouse Beast X 4K"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 26000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: 12,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: SLOTS as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &IDS,
};

pub fn crc16(b: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &x in b {
        crc ^= x as u16;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xA001 } else { crc >> 1 };
        }
    }
    crc
}

pub fn frame(cmd: u8, addr: u16, data: &[u8], len: usize) -> Vec<u8> {
    let mut b = vec![0u8; LEN];
    b[2] = cmd;
    b[3] = len as u8;
    b[4..6].copy_from_slice(&addr.to_le_bytes());
    b[7..7 + data.len()].copy_from_slice(data);
    let c = crc16(&b[2..31]);
    b[..2].copy_from_slice(&c.to_le_bytes());
    b
}

fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(RID, d) = x else { return false };
    if d.len() != LEN || u16::from_le_bytes([d[0], d[1]]) != crc16(&d[2..31]) || d[6] != 0 {
        return false;
    }
    let (cmd, len, addr) = (d[2], d[3] as usize, u16::from_le_bytes([d[4], d[5]]) as usize);
    match cmd {
        OPEN | CLOSE => len == 0 && addr == 0,
        READ => len >= 1 && len <= CHUNK && addr < 0x400,
        // inside one profile block, chunk-sized, and not the "active profile" byte at address 0 of profile 0
        WRITE => len >= 1 && len <= CHUNK && addr >> 7 <= PROFILE_MAX as usize && (addr & 0x7F) + len <= BLOCK && addr != 0,
        _ => false,
    }
}

fn exchange(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    l.drain()?;
    l.send(&Xfer::Output(RID, req.clone()))?;
    let end = std::time::Instant::now() + std::time::Duration::from_millis(1000);
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
        let Some(r) = l.read(left.as_millis() as u64)? else { break };
        let r = if r.len() == LEN + 1 && r[0] == RID { r[1..].to_vec() } else { r };
        if r.len() < 31 || r[2] != req[2] || r[4..6] != req[4..6] {
            continue;
        }
        if matches!(r[6], 0xFE | 0xFF) {
            return Err(format!("Beast X 4K menolak perintah {:02X}", req[2]));
        }
        return Ok(r);
    }
    Err(format!("Beast X 4K tidak menjawab perintah {:02X}", req[2]))
}

fn read_block(l: &mut dyn Link) -> Result<(u16, Vec<u8>), String> {
    let profile = exchange(l, frame(READ, 0, &[], 1))?[7];
    if profile > PROFILE_MAX {
        return Err(format!("Beast X 4K melaporkan profil {profile} yang tidak dikenal"));
    }
    let base = (profile as u16) << 7;
    let mut block = vec![0u8; BLOCK];
    let mut off = 0;
    while off < BLOCK {
        let n = CHUNK.min(BLOCK - off);
        let r = exchange(l, frame(READ, base + off as u16, &[], n))?;
        block[off..off + n].copy_from_slice(&r[7..7 + n]);
        off += CHUNK;
    }
    Ok((base, block))
}

fn decode(b: &[u8]) -> Result<Settings, String> {
    let n = b[STAGE_COUNT] as usize;
    if !(1..=SLOTS).contains(&n) || b[POLLING] as usize >= RATES.len() {
        return Err("Beast X 4K mengirim blok pengaturan yang tidak masuk akal".into());
    }
    let mut dpi = [0u16; STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(n.min(STAGES)) {
        let x = STAGES_AT + i * STAGE_LEN + 2;
        *d = u16::from_le_bytes([b[x], b[x + 1]]);
    }
    let mut ex = BTreeMap::new();
    ex.insert("lod".to_string(), if b[LIFT] == 1 { 20 } else { 10 });
    let sleep = u16::from_le_bytes([b[SLEEP], b[SLEEP + 1]]);
    if SLEEPS.iter().any(|&(v, _)| v == sleep) {
        ex.insert("sleep".to_string(), sleep);
    }
    ex.insert("motion_sync".to_string(), (b[SYNC] == 1) as u16);
    ex.insert("slam_click".to_string(), (b[SLAM] == 1) as u16);
    ex.insert("high_mode".to_string(), (b[HIGH_MODE] == 1) as u16);
    Ok(Settings {
        rate_idx: b[POLLING] + 1,
        dpi_count: n.min(STAGES) as u8,
        active_stage: b[ACTIVE].min(n as u8 - 1) + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: b[DEBOUNCE],
        extras: ex,
    })
}

pub static SPEC: Spec = Spec {
    brand: "WLMouse",
    pages: &[(VID, 0xFF00, None), (VID, 0xFF01, None), (VID, 0xFF02, None), (VID, 0xFF03, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    // output + input report 4 (64 bytes with the id) and no feature report: not the compx interface
    path_ok: |c, _| c.in_len == 64 && c.out_len == 64 && c.feature_len == 0,
};

#[derive(Default)]
pub struct Beast4k;

impl Proto for Beast4k {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || (vid, pid) != (VID, PID) {
            return None;
        }
        // read-only: the active profile and its block must decode
        decode(&read_block(l).ok()?.1).ok()?;
        Some(Ident { model: "WLMouse Beast X 4K".into(), caps: &CAPS, known: true, mode: MODE_CABLE, cable: true })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        decode(&read_block(l)?.1)
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let (base, block) = read_block(l)?;
        let mut b = block.clone();
        let n = block[STAGE_COUNT] as usize;
        if new.dpi_count != cur.dpi_count {
            let c = new.dpi_count as usize;
            if !(1..=SLOTS).contains(&c) {
                return Err("jumlah stage DPI harus 1..8".into());
            }
            b[STAGE_COUNT] = c as u8;
            if b[ACTIVE] as usize >= c {
                b[ACTIVE] = c as u8 - 1;
            }
        }
        for i in 0..n.min(STAGES) {
            if new.dpi[i] != cur.dpi[i] {
                let d = new.dpi[i];
                if !(50..=26000).contains(&d) || d % 50 != 0 {
                    return Err("DPI harus 50..26000 kelipatan 50".into());
                }
                let x = STAGES_AT + i * STAGE_LEN + 2;
                b[x..x + 2].copy_from_slice(&d.to_le_bytes());
            }
        }
        if new.active_stage != cur.active_stage {
            if new.active_stage as usize > b[STAGE_COUNT] as usize {
                return Err("stage aktif di luar jumlah stage".into());
            }
            b[ACTIVE] = new.active_stage - 1;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let i = new.rate_idx as usize - 1;
            if i >= RATES.len() {
                return Err("polling di luar batas".into());
            }
            b[POLLING] = i as u8;
            if RATES[i] > 1000 {
                b[HIGH_MODE] = 0; // the firmware cannot run high mode at 2K/4K
            }
        }
        if new.debounce_ms != cur.debounce_ms {
            if new.debounce_ms > 12 {
                return Err("debounce harus 0..12 ms".into());
            }
            b[DEBOUNCE] = new.debounce_ms;
        }
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        if let Some(v) = changed("lod") {
            b[LIFT] = match v {
                10 => 0,
                20 => 1,
                _ => return Err("lift-off tidak valid".into()),
            };
        }
        if let Some(v) = changed("sleep") {
            if !SLEEPS.iter().any(|&(s, _)| s == v) {
                return Err("waktu tidur tidak valid".into());
            }
            b[SLEEP..SLEEP + 2].copy_from_slice(&v.to_le_bytes());
        }
        if let Some(v) = changed("motion_sync") {
            b[SYNC] = (v == 1) as u8;
        }
        if let Some(v) = changed("slam_click") {
            b[SLAM] = (v == 1) as u8;
        }
        if let Some(v) = changed("high_mode") {
            if v == 1 && RATES[b[POLLING] as usize] > 1000 {
                return Err("high mode tidak jalan di 2000/4000 Hz: turunkan polling dulu".into());
            }
            b[HIGH_MODE] = (v == 1) as u8;
        }
        if b == block {
            return Ok(());
        }
        exchange(l, frame(OPEN, 0, &[], 0))?;
        let mut res = Ok(());
        // profile 0 starts at address 0, which is also the "active profile" byte: its chunks begin at byte 1, so that
        // byte is never written (the whitelist refuses address 0) and the other settings of profile 0 still can be
        let mut off = usize::from(base == 0);
        while off < BLOCK {
            let n = CHUNK.min(BLOCK - off);
            if b[off..off + n] != block[off..off + n] {
                if let Err(e) = exchange(l, frame(WRITE, base + off as u16, &b[off..off + n], n)) {
                    res = Err(e);
                    break;
                }
            }
            off += n;
        }
        let _ = exchange(l, frame(CLOSE, 0, &[], 0));
        res
    }
}

pub fn beast_x_4k() -> Engine<Beast4k> {
    Engine::new(Beast4k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct M {
        mem: Vec<u8>,
        stuck: bool,
        writes: Vec<(usize, usize)>,
        session: bool,
    }

    fn model() -> M {
        let mut mem = vec![0u8; 0x400];
        mem[0] = 1; // active profile 1 -> block at 0x80
        let p = 0x80;
        mem[p + STAGE_COUNT] = 3;
        mem[p + POLLING] = 3;
        mem[p + ACTIVE] = 1;
        for s in 0..3 {
            mem[p + STAGES_AT + s * STAGE_LEN] = 1;
            let d = ((s as u16) + 1) * 400;
            mem[p + STAGES_AT + s * STAGE_LEN + 2..p + STAGES_AT + s * STAGE_LEN + 4].copy_from_slice(&d.to_le_bytes());
        }
        mem[p + 0x01..p + 0x09].copy_from_slice(&[9, 8, 7, 6, 5, 4, 3, 2]); // lighting, must survive
        mem[p + 0x6B..p + 0x71].copy_from_slice(&[1, 2, 3, 4, 5, 6]); // PC clock, must survive
        mem[p + HIGH_MODE] = 1;
        mem[p + SLEEP..p + SLEEP + 2].copy_from_slice(&60u16.to_le_bytes());
        mem[p + DEBOUNCE] = 4;
        M { mem, stuck: false, writes: vec![], session: false }
    }

    /// The same mouse with profile 0 active: its block starts at address 0, on the active-profile byte.
    fn model0() -> M {
        let mut m = model();
        let (from, to) = (0x80, 0);
        let block: Vec<u8> = m.mem[from..from + BLOCK].to_vec();
        m.mem[to..to + BLOCK].copy_from_slice(&block);
        m.mem[0] = 0;
        m
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let d = x.data();
            let (cmd, len, addr) = (d[2], d[3] as usize, u16::from_le_bytes([d[4], d[5]]) as usize);
            let mut m = a.lock().unwrap();
            let data: Vec<u8> = match cmd {
                READ => m.mem[addr..addr + len].to_vec(),
                WRITE => {
                    assert!(m.session, "write outside a session");
                    m.writes.push((addr, len));
                    if !m.stuck {
                        m.mem[addr..addr + len].copy_from_slice(&d[7..7 + len]);
                    }
                    d[7..7 + len].to_vec()
                }
                OPEN => {
                    m.session = true;
                    vec![]
                }
                _ => {
                    m.session = false;
                    vec![]
                }
            };
            let r = frame(cmd, addr as u16, &data, len);
            let mut with_id = vec![RID];
            with_id.extend(r);
            q.push_back(with_id);
        });
        s
    }

    fn engine(m: &Arc<Mutex<M>>) -> Engine<Beast4k> {
        let mut e = beast_x_4k();
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("4k", &CAPS, true));
        e
    }

    #[test]
    fn crc_and_frames_match_the_vendor_capture() {
        // the three request heads of the capture: aa, 01, 02
        assert_eq!(&frame(0xAA, 0, &[], 0)[..3], &[0x6B, 0x6B, 0xAA]);
        assert_eq!(&frame(OPEN, 0, &[], 0)[..3], &[0x2B, 0xBF, 0x01]);
        assert_eq!(&frame(CLOSE, 0, &[], 0)[..3], &[0x6B, 0xBD, 0x02]);
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        let ok = |f: Vec<u8>| allowed(&Xfer::Output(RID, f));
        assert!(ok(frame(READ, 0, &[], 1)) && ok(frame(OPEN, 0, &[], 0)) && ok(frame(CLOSE, 0, &[], 0)));
        assert!(ok(frame(WRITE, 0x80 + 0x18, &[0; 24], 24)));
        assert!(!ok(frame(WRITE, 0, &[1], 1))); // the active-profile byte
        assert!(!ok(frame(WRITE, 0x80 + 0x60, &[0; 24], 24))); // past the block
        assert!(!ok(frame(0xAA, 0, &[], 0)));
        assert!(!ok(frame(0x07, 0, &[], 0)));
        let mut bad = frame(READ, 0, &[], 1);
        bad[0] ^= 1;
        assert!(!ok(bad));
        assert!(!allowed(&Xfer::Feature(RID, frame(READ, 0, &[], 1))));
    }

    #[test]
    fn reads_the_active_profile_block() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.debounce_ms), (3, 2, 4, 4));
        assert_eq!(s.dpi[..3], [400, 800, 1200]);
        assert_eq!((s.extras["lod"], s.extras["sleep"], s.extras["high_mode"]), (10, 60, 1));
    }

    #[test]
    fn writes_only_changed_chunks_and_keeps_the_rest() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let before = m.lock().unwrap().mem.clone();
        let mut new = cur.clone();
        new.dpi[2] = 1700;
        new.rate_idx = 6; // 4000 Hz drops high mode
        new.extras.insert("high_mode".into(), 0);
        new.extras.insert("lod".into(), 20);
        new.extras.insert("sleep".into(), 300);
        new.debounce_ms = 8;
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        let p = 0x80;
        assert_eq!(u16::from_le_bytes([m.mem[p + STAGES_AT + 2 * STAGE_LEN + 2], m.mem[p + STAGES_AT + 2 * STAGE_LEN + 3]]), 1700);
        assert_eq!((m.mem[p + POLLING], m.mem[p + HIGH_MODE], m.mem[p + LIFT], m.mem[p + DEBOUNCE]), (5, 0, 1, 8));
        assert_eq!(u16::from_le_bytes([m.mem[p + SLEEP], m.mem[p + SLEEP + 1]]), 300);
        assert_eq!(m.mem[p + 1..p + 9], before[p + 1..p + 9]); // lighting
        assert_eq!(m.mem[p + 0x6B..p + 0x71], before[p + 0x6B..p + 0x71]); // clock
        assert_eq!(m.mem[0], 1);
        assert!(!m.session);
        assert!(m.writes.iter().all(|&(a, _)| a >= 0x80 && a < 0x80 + BLOCK));
    }

    #[test]
    fn profile_zero_can_change_its_settings_without_touching_address_zero() {
        let m = Arc::new(Mutex::new(model0()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[0] = 800;
        new.rate_idx = 5;
        new.extras.insert("high_mode".into(), 0); // 2000 Hz drops high mode
        new.debounce_ms = 6;
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!((m.mem[POLLING], m.mem[DEBOUNCE], m.mem[0]), (4, 6, 0));
        assert_eq!(u16::from_le_bytes([m.mem[STAGES_AT + 2], m.mem[STAGES_AT + 3]]), 800);
        assert!(!m.writes.is_empty() && m.writes.iter().all(|&(a, _)| a >= 1 && a < BLOCK));
    }

    #[test]
    fn refuses_bad_values_and_rolls_back() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut bad = cur.clone();
        bad.dpi[0] = 125;
        assert!(e.apply_settings(&cx, bad).is_err());
        let mut bad = cur.clone();
        bad.debounce_ms = 13;
        assert!(e.apply_settings(&cx, bad).is_err());
        let mut bad = cur.clone();
        bad.rate_idx = 7;
        assert!(e.apply_settings(&cx, bad).is_err());
        assert!(m.lock().unwrap().writes.is_empty());
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.dpi[0] = 800;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn identify_needs_a_sensible_block() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = Beast4k;
        assert!(p.identify(&mut s, VID, PID, "", true).is_some());
        assert!(p.identify(&mut s, VID, 0x1234, "", false).is_none());
        m.lock().unwrap().mem[0x80 + POLLING] = 9;
        assert!(p.identify(&mut s, VID, PID, "", true).is_none());
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000) && !CAPS.verified && !CAPS.buttons && !CAPS.battery);
    }
}
