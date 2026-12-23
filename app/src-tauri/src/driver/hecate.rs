// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/hecate/index.ts, src/drivers/hecate/g3m-pro-hid.ts
//! HECATE (Edifier) G3M Pro, VID 0x320F: `706E` 2.4 GHz receiver, `706B` USB-C cable. Config collection
//! 0xFF1C / usage 0x92, output + input report 4 (63 bytes). OpenMouse tested every setting on hardware
//! (docs/hecate-g3m-pro.md there); Wispmouse has not, so `verified: false`. See docs/hecate-protocol.md.
//!
//! A request is `[sum u16le][cmd][len][offset u16le][status][data..]` (sum of bytes 2..63); a read reply echoes the
//! request sum. A session is `begin (01)` ... `end (02)` (the receiver is asked `aa` first). The selected profile
//! (84 bytes at `86 * index`) is read whole, edited in memory and written back in chunks (`06`); polling (`29`) and
//! the active stage (`28`) also get their runtime command. The next read decides whether the write held.

use std::collections::BTreeMap;

use super::budget::{self, gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Settings, STAGES};

pub const VID: u16 = 0x320F;
const PID_RECEIVER: u16 = 0x706E;
const PID_WIRED: u16 = 0x706B;
const IDS: &[(u16, u16)] = &[(VID, PID_RECEIVER), (VID, PID_WIRED)];
const PAGE: u16 = 0xFF1C;
const USAGE: u16 = 0x92;
const RID: u8 = 4;
const LEN: usize = 63;
const DATA: usize = 7;
const MAX_CHUNK: usize = LEN - DATA;

const R_ONLINE: u8 = 0xAA;
const R_BEGIN: u8 = 0x01;
const R_END: u8 = 0x02;
const R_HEADER: u8 = 0x03;
const R_PROFILE: u8 = 0x05;
const R_BATTERY: u8 = 0x1A;
const W_PROFILE: u8 = 0x06;
const W_STAGE: u8 = 0x28;
const W_RATE: u8 = 0x29;

const HEADER_LEN: usize = 34;
const HEADER_CHUNK: usize = 24;
const PROFILE_LEN: usize = 84;
const PROFILE_STRIDE: usize = 86;
const SENSOR_ID: u16 = 13205;
const MAX_DPI: u32 = 26000;

const RATE_OFF: usize = 11;
const STAGE_OFF: usize = 12;
const ANGLE_OFF: usize = 78;
const DEBOUNCE_OFF: usize = 79;
const LIFT_OFF: usize = 80;
const RIPPLE_OFF: usize = 82;
const fn stage_off(slot: usize) -> usize {
    14 + slot * 9
}

/// What the mouse takes: 125..1000 Hz (it can also report 2000, which is never written).
const RATES: [u16; 4] = [125, 250, 500, 1000];
const REPORTED: [u16; 5] = [125, 250, 500, 1000, 2000];
const DEBOUNCE: [u8; 5] = [4, 6, 8, 10, 12];
const LOD: &[(u16, &str)] = &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static EXTRAS: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
];
static EXTRAS_BASIC: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], extras: &'static [Extra]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: MAX_DPI as u16,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 12,
        debounce_opts: &DEBOUNCE,
        dpi_ranges: &[],
        // up to 7 slots; the count itself is the mouse's (stages_editable stays false)
        max_stages: 7,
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

pub static CAPS: Caps = caps("hecate-g3m-pro", "HECATE G3M Pro", &["HECATE G3M Pro"], &EXTRAS);
/// A HECATE mouse on an id nobody lists that passed the identify read: DPI, polling, debounce, LOD only.
static C_BASIC: Caps = caps("hecate-g3m-pro", "HECATE (model belum dikenal)", &[], &EXTRAS_BASIC);

// ---------- frames ----------

pub fn frame(cmd: u8, len: usize, offset: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; LEN];
    f[2] = cmd;
    f[3] = len as u8;
    f[4..6].copy_from_slice(&offset.to_le_bytes());
    f[DATA..DATA + payload.len()].copy_from_slice(payload);
    let sum: u32 = f.iter().map(|&b| b as u32).sum();
    f[..2].copy_from_slice(&(sum as u16).to_le_bytes());
    f
}

fn sum_from(b: &[u8], from: usize) -> u16 {
    b[from..].iter().fold(0u32, |a, &x| a + x as u32) as u16
}

/// The data of the reply to `req`, None when it answers another request, Err when the mouse refused.
pub fn decode_reply(r: &[u8], req: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if r.len() != LEN {
        return Ok(None);
    }
    if r[2] == 0xFF {
        return Err("G3M Pro menolak permintaan".into());
    }
    if r[2] != req[2] || r[3] != req[3] || r[4..6] != req[4..6] {
        return Ok(None);
    }
    if r[6] == 0xFE || r[6] == 0xFF {
        return Err("G3M Pro melaporkan error perintah".into());
    }
    if r[6] != 0 {
        return Ok(None);
    }
    let write = [W_PROFILE, W_STAGE, W_RATE].contains(&req[2]);
    let echo = u16::from_le_bytes([req[0], req[1]]);
    let sum = u16::from_le_bytes([r[0], r[1]]);
    if sum != echo && !(write && sum == sum_from(r, 2)) {
        return Ok(None);
    }
    Ok(Some(r[DATA..].to_vec()))
}

/// Every output report this protocol may send: well-formed frames with a command from the list. Writes carry a
/// profile chunk, a stage slot or a polling code in range; nothing else.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(RID, d) = x else { return false };
    if d.len() != LEN || u16::from_le_bytes([d[0], d[1]]) != sum_from(&{ let mut z = d.clone(); z[0] = 0; z[1] = 0; z }, 2) {
        return false;
    }
    let (cmd, len, off) = (d[2], d[3] as usize, u16::from_le_bytes([d[4], d[5]]) as usize);
    if d[6] != 0 || len > MAX_CHUNK {
        return false;
    }
    match cmd {
        R_ONLINE | R_BEGIN | R_END => off == 0,
        R_HEADER => off < HEADER_LEN && len <= HEADER_CHUNK,
        R_PROFILE => off < PROFILE_STRIDE * 16 && len >= 1,
        R_BATTERY => off == 0 && len == 6,
        W_PROFILE => len >= 1 && off + len <= PROFILE_STRIDE * 16,
        W_STAGE => len == 1 && off == 0 && d[DATA] < 7,
        W_RATE => len == 1 && off == 0 && (d[DATA] as usize) < RATES.len(),
        _ => false,
    }
}

// ---------- session ----------

fn exchange(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    l.drain()?;
    l.send(&Xfer::Output(RID, req.clone()))?;
    let end = std::time::Instant::now() + std::time::Duration::from_millis(1200);
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
        let Some(r) = l.read(left.as_millis() as u64)? else { break };
        let r = if r.len() == LEN + 1 && r[0] == RID { r[1..].to_vec() } else { r };
        if let Some(d) = decode_reply(&r, &req)? {
            return Ok(d);
        }
    }
    Err("G3M Pro tidak menjawab (bangunkan mouse)".into())
}

fn read_chunks(l: &mut dyn Link, cmd: u8, len: usize, offset: usize, chunk: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; len];
    let mut start = 0;
    while start < len {
        let n = chunk.min(len - start);
        let d = exchange(l, frame(cmd, n, (offset + start) as u16, &[]))?;
        out[start..start + n].copy_from_slice(&d[..n]);
        start += chunk;
    }
    Ok(out)
}

/// begin ... end around `f`; the receiver is asked whether the mouse is awake first.
fn session<T>(l: &mut dyn Link, wired: bool, f: impl FnOnce(&mut dyn Link) -> Result<T, String>) -> Result<T, String> {
    if !wired {
        let on = exchange(l, frame(R_ONLINE, 0, 0, &[]))?;
        if on[0] != 0xFF {
            return Err("bangunkan G3M Pro lalu coba lagi".into());
        }
    }
    exchange(l, frame(R_BEGIN, 0, 0, &[]))?;
    let r = f(l);
    gap(10);
    let end = exchange(l, frame(R_END, 0, 0, &[]));
    match (r, end) {
        (Ok(v), Ok(_)) => Ok(v),
        (Ok(_), Err(e)) => Err(e),
        (Err(e), _) => Err(e),
    }
}

struct Loaded {
    header: Vec<u8>,
    index: usize,
    chunk: usize,
    profile: Vec<u8>,
}

fn load(l: &mut dyn Link) -> Result<Loaded, String> {
    let header = read_chunks(l, R_HEADER, HEADER_LEN, 0, HEADER_CHUNK)?;
    let chunk = header[6] as usize;
    if !(1..=MAX_CHUNK).contains(&chunk) {
        return Err("header G3M Pro tidak valid".into());
    }
    let index = read_chunks(l, R_PROFILE, 1, 0, chunk)?[0] as usize;
    let profile = read_chunks(l, R_PROFILE, PROFILE_LEN, index * PROFILE_STRIDE, chunk)?;
    Ok(Loaded { header, index, chunk, profile })
}

/// The DPI grid and the enabled stage slots of a loaded profile.
struct Layout {
    base: u32,
    step: u32,
    slots: Vec<usize>,
    active: usize,
}

fn layout(header: &[u8], p: &[u8]) -> Result<Layout, String> {
    let u16at = |b: &[u8], o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as u32;
    if u16at(header, 9) != SENSOR_ID as u32 {
        return Err(format!("sensor {} tidak dikenal", u16at(header, 9)));
    }
    let (base, step, count) = (u16at(header, 14), header[11] as u32, header[12] as usize);
    let slot = p[STAGE_OFF] as usize;
    if base == 0 || base > MAX_DPI || step == 0 || !(1..=7).contains(&count) || slot >= count || p[RATE_OFF] as usize >= REPORTED.len() {
        return Err("stage DPI atau polling tidak valid".into());
    }
    let slots: Vec<usize> = (0..count).filter(|&s| p[stage_off(s)] != 0).collect();
    let active = slots.iter().position(|&s| s == slot).ok_or("stage aktif tidak menyala")?;
    Ok(Layout { base, step, slots, active })
}

fn dpi_of(lay: &Layout, p: &[u8], slot: usize) -> u32 {
    lay.base + u16::from_le_bytes([p[stage_off(slot) + 2], p[stage_off(slot) + 3]]) as u32 * lay.step
}

fn decode(header: &[u8], p: &[u8]) -> Result<Settings, String> {
    let lay = layout(header, p)?;
    let mut dpi = [0u16; STAGES];
    for (i, &s) in lay.slots.iter().take(STAGES).enumerate() {
        dpi[i] = dpi_of(&lay, p, s).min(MAX_DPI) as u16;
    }
    let mut extras = BTreeMap::new();
    if p[LIFT_OFF] <= 2 {
        extras.insert("lod".to_string(), p[LIFT_OFF] as u16);
    }
    extras.insert("angle_snap".to_string(), (p[ANGLE_OFF] != 0) as u16);
    extras.insert("ripple".to_string(), (p[RIPPLE_OFF] != 0) as u16);
    let hz = REPORTED[p[RATE_OFF] as usize];
    Ok(Settings {
        rate_idx: RATES.iter().position(|&r| r == hz).map_or(KEEP, |i| i as u8 + 1),
        dpi_count: lay.slots.len().min(STAGES) as u8,
        active_stage: lay.active as u8 + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: DEBOUNCE.get(p[DEBOUNCE_OFF] as usize).copied().unwrap_or(0),
        extras,
    })
}

pub static SPEC: Spec = Spec {
    brand: "HECATE",
    pages: &[(VID, PAGE, Some(USAGE))],
    caps: &CAPS,
    basic: Some(&C_BASIC),
    // no family detection: the config page 0xFF1C is on the vendor's keyboards too, and `path_ok` sees one collection
    // only, so a keyboard could not be told from a mouse. Only the two listed ids are probed.
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Hecate {
    wired: bool,
}

impl Proto for Hecate {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        self.wired = pid == PID_WIRED;
        // read-only: the header must name the G3M Pro sensor and the profile must decode
        let wired = self.wired;
        session(l, wired, |l| {
            let ld = load(l)?;
            decode(&ld.header, &ld.profile).map(|_| ())
        })
        .ok()?;
        let (mode, cable) = if self.wired { (MODE_CABLE, true) } else { (MODE_DONGLE, false) };
        Some(Ident { model: "HECATE G3M Pro".into(), caps: if listed { &CAPS } else { &C_BASIC }, known: listed, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let wired = self.wired;
        session(l, wired, |l| {
            let ld = load(l)?;
            decode(&ld.header, &ld.profile)
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let wired = self.wired;
        session(l, wired, |l| {
            let ld = load(l)?;
            let lay = layout(&ld.header, &ld.profile)?;
            let mut p = ld.profile.clone();
            let mut runtime: Vec<(u8, u8)> = Vec::new();
            for (i, &slot) in lay.slots.iter().enumerate().take(STAGES) {
                if new.dpi[i] != cur.dpi[i] {
                    let d = new.dpi[i] as u32;
                    if d < lay.base || (d - lay.base) % lay.step != 0 || d > MAX_DPI || (d - lay.base) / lay.step > 0xFFFF {
                        return Err(format!("DPI {d} di luar grid sensitivitas G3M Pro"));
                    }
                    let code = ((d - lay.base) / lay.step) as u16;
                    p[stage_off(slot) + 2..stage_off(slot) + 4].copy_from_slice(&code.to_le_bytes());
                }
            }
            if new.active_stage != cur.active_stage {
                let slot = *lay.slots.get(new.active_stage as usize - 1).ok_or("stage tidak valid")?;
                p[STAGE_OFF] = slot as u8;
                runtime.push((W_STAGE, slot as u8));
            }
            if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
                let code = new.rate_idx as usize - 1;
                if code >= RATES.len() {
                    return Err("polling di luar batas".into());
                }
                p[RATE_OFF] = code as u8;
                runtime.push((W_RATE, code as u8));
            }
            if new.debounce_ms != cur.debounce_ms {
                p[DEBOUNCE_OFF] = DEBOUNCE.iter().position(|&d| d == new.debounce_ms).ok_or("debounce tidak valid")? as u8;
            }
            for (key, off) in [("lod", LIFT_OFF), ("angle_snap", ANGLE_OFF), ("ripple", RIPPLE_OFF)] {
                if let Some(&v) = new.extras.get(key) {
                    if cur.extras.get(key) != Some(&v) {
                        p[off] = v as u8;
                    }
                }
            }
            if p == ld.profile {
                return Ok(());
            }
            for (cmd, v) in runtime {
                exchange(l, frame(cmd, 1, 0, &[v]))?;
            }
            let base = ld.index * PROFILE_STRIDE;
            let mut start = 0;
            while start < p.len() {
                let n = ld.chunk.min(p.len() - start);
                exchange(l, frame(W_PROFILE, n, (base + start) as u16, &p[start..start + n]))?;
                start += ld.chunk;
            }
            Ok(())
        })
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let wired = self.wired;
        let d = session(l, wired, |l| exchange(l, frame(R_BATTERY, 6, 0, &[]))).ok()?;
        if d.len() < 2 || d[0] > 100 {
            return None;
        }
        let charging = d[1] == 2 || (wired && d[1] == 1);
        Some(Battery { percent: Some(d[0]).filter(|&p| p > 0), charging, ..Battery::now() })
    }
}

pub fn hecate() -> Engine<Hecate> {
    Engine::new(Hecate::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct M {
        header: Vec<u8>,
        mem: Vec<u8>,
        stuck: bool,
        writes: Vec<(u8, usize)>,
    }

    fn model() -> M {
        let mut header = vec![0u8; HEADER_LEN];
        header[6] = 24;
        header[9..11].copy_from_slice(&SENSOR_ID.to_le_bytes());
        header[11] = 50; // step
        header[12] = 4; // slots
        header[14..16].copy_from_slice(&100u16.to_le_bytes());
        // profile index 1 at 86
        let mut mem = vec![0u8; PROFILE_STRIDE * 2];
        mem[0] = 0xEE; // a neighbouring profile that must stay untouched
        let p = PROFILE_STRIDE;
        mem[p + RATE_OFF] = 3; // 1000
        mem[p + STAGE_OFF] = 1;
        for s in 0..4 {
            mem[p + stage_off(s)] = 1;
            mem[p + stage_off(s) + 2..p + stage_off(s) + 4].copy_from_slice(&((s as u16 + 1) * 8 - 2).to_le_bytes()); // 100 + n*50
            mem[p + stage_off(s) + 6..p + stage_off(s) + 9].copy_from_slice(&[1, 2, 3]);
        }
        mem[p + DEBOUNCE_OFF] = 2;
        mem[p + LIFT_OFF] = 1;
        mem[p + ANGLE_OFF] = 1;
        M { header, mem, stuck: false, writes: vec![] }
    }

    fn reply(req: &[u8], data: &[u8], write: bool) -> Vec<u8> {
        let mut r = vec![0u8; LEN];
        r[2..7].copy_from_slice(&req[2..7]);
        r[DATA..DATA + data.len()].copy_from_slice(data);
        let s = if write { sum_from(&r, 2) } else { u16::from_le_bytes([req[0], req[1]]) };
        r[..2].copy_from_slice(&s.to_le_bytes());
        r
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let d = x.data();
            let (cmd, len, off) = (d[2], d[3] as usize, u16::from_le_bytes([d[4], d[5]]) as usize);
            let mut m = a.lock().unwrap();
            let r = match cmd {
                R_ONLINE => reply(d, &[0xFF], false),
                R_BEGIN | R_END => reply(d, &[], false),
                R_HEADER => reply(d, &m.header[off..off + len], false),
                R_PROFILE if off == 0 && len == 1 => reply(d, &[1], false),
                R_PROFILE => reply(d, &m.mem[off..off + len], false),
                R_BATTERY => reply(d, &[77, 2], false),
                W_PROFILE => {
                    m.writes.push((cmd, off));
                    if !m.stuck {
                        m.mem[off..off + len].copy_from_slice(&d[DATA..DATA + len]);
                    }
                    reply(d, &[], true)
                }
                _ => {
                    m.writes.push((cmd, d[DATA] as usize));
                    reply(d, &[], true)
                }
            };
            let mut with_id = vec![RID];
            with_id.extend(r);
            q.push_back(with_id);
        });
        s
    }

    fn engine(m: &Arc<Mutex<M>>) -> Engine<Hecate> {
        let mut e = hecate();
        e.proto.wired = false;
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("g3m", &CAPS, true));
        e
    }

    #[test]
    fn frame_checksum_and_layout() {
        let f = frame(R_PROFILE, 24, 86, &[]);
        assert_eq!((f[2], f[3], f[4], f[5]), (R_PROFILE, 24, 86, 0));
        assert_eq!(u16::from_le_bytes([f[0], f[1]]) as u32, (R_PROFILE as u32) + 24 + 86);
        assert!(allowed(&Xfer::Output(RID, f)));
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        assert!(allowed(&Xfer::Output(RID, frame(W_RATE, 1, 0, &[3]))));
        assert!(!allowed(&Xfer::Output(RID, frame(W_RATE, 1, 0, &[4]))));
        assert!(!allowed(&Xfer::Output(RID, frame(0x30, 1, 0, &[1]))));
        assert!(!allowed(&Xfer::Output(RID, frame(W_STAGE, 1, 0, &[9]))));
        assert!(!allowed(&Xfer::Output(RID, frame(W_PROFILE, 24, 60000, &[0; 24]))));
        let mut bad = frame(R_BEGIN, 0, 0, &[]);
        bad[0] ^= 1;
        assert!(!allowed(&Xfer::Output(RID, bad)));
        assert!(!allowed(&Xfer::Feature(RID, frame(R_BEGIN, 0, 0, &[]))));
    }

    #[test]
    fn reads_the_profile_at_its_index() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx, s.debounce_ms), (4, 2, 4, 8));
        assert_eq!(s.dpi[..4], [400, 800, 1200, 1600]);
        assert_eq!((s.extras["lod"], s.extras["angle_snap"], s.extras["ripple"]), (1, 1, 0));
    }

    #[test]
    fn apply_edits_only_the_changed_bytes() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let before = m.lock().unwrap().mem.clone();
        let mut new = cur.clone();
        new.dpi[2] = 1600;
        new.rate_idx = 3; // 500 Hz
        new.active_stage = 4;
        new.debounce_ms = 12;
        new.extras.insert("ripple".into(), 1);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!(m.mem[0], 0xEE, "neighbour profile untouched");
        // runtime commands (stage, rate) go out before the profile chunks
        assert_eq!(m.writes[0], (W_STAGE, 3));
        assert_eq!(m.writes[1], (W_RATE, 2));
        assert!(m.writes[2..].iter().all(|w| w.0 == W_PROFILE && w.1 >= PROFILE_STRIDE));
        let p = PROFILE_STRIDE;
        let diff: Vec<usize> = (0..m.mem.len()).filter(|&i| m.mem[i] != before[i]).map(|i| i - p).collect();
        assert_eq!(diff, vec![RATE_OFF, STAGE_OFF, stage_off(2) + 2, DEBOUNCE_OFF, RIPPLE_OFF]);
        let s = decode(&m.header, &m.mem[p..p + PROFILE_LEN]).unwrap();
        assert_eq!((s.dpi[2], s.rate_idx, s.active_stage, s.debounce_ms, s.extras["ripple"]), (1600, 3, 4, 12, 1));
    }

    #[test]
    fn grid_and_rates_are_checked() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut bad = cur.clone();
        bad.dpi[0] = 1625; // off the 50 grid
        assert!(e.apply_settings(&cx, bad).is_err());
        let mut bad = cur.clone();
        bad.dpi[0] = 50; // below the header's base (100)
        assert!(e.apply_settings(&cx, bad).is_err());
        let mut bad = cur.clone();
        bad.rate_idx = 5;
        assert!(e.apply_settings(&cx, bad).is_err());
        let mut bad = cur.clone();
        bad.debounce_ms = 5;
        assert!(e.apply_settings(&cx, bad).is_err());
        assert!(m.lock().unwrap().writes.is_empty());
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000));
    }

    #[test]
    fn a_mouse_that_ignores_the_write_is_rolled_back() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.dpi[0] = 800;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn identify_and_battery() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = Hecate::default();
        let id = p.identify(&mut s, VID, PID_RECEIVER, "", true).unwrap();
        assert!(id.known && !id.cable);
        let id = p.identify(&mut s, VID, PID_WIRED, "", true).unwrap();
        assert!(id.cable);
        let id = p.identify(&mut s, VID, 0x7777, "", false).unwrap();
        assert!(!id.known);
        budget::assert_basic(id.caps);
        let b = p.battery(&mut s).unwrap();
        assert_eq!((b.percent, b.charging), (Some(77), true));
        // another sensor: not a G3M Pro
        m.lock().unwrap().header[9] = 0;
        assert!(p.identify(&mut s, VID, PID_RECEIVER, "", true).is_none());
        budget::assert_basic(&C_BASIC);
    }
}
