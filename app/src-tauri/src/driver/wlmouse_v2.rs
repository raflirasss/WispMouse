// Ported from OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: src/wlmouse/beast-x-v2.ts, src/wlmouse/index.ts, src/compx/codec.ts, src/drivers/wlmouse/hid.ts
//! WLMouse Beast X V2 (36a7:a856 8K receiver, a857 cable): 64-byte feature report 0 on collection 0xFF00.
//! `[status, 0, target, len, page, cmd, args..]`; the reply repeats page and command with status 0xA1 (or 0x02).
//! Profile settings address the profile the mouse is running. See docs/wlmouse-protocol.md.
//!
//! Left out: buttons, macros, lighting, LCD, profile switching, DPI stage count, separate X/Y, precise LOD
//! heights, 8000 Hz.

use std::collections::BTreeMap;

use super::budget::{gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard, TOGGLE};
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x36A7;
const PID_WIRELESS: u16 = 0xA856;
const PID_WIRED: u16 = 0xA857;
const PACKET: usize = 64;
const MOUSE: u8 = 2;
const DEVICE: u8 = 0;
const PROFILE: u8 = 1;
const STAGE_MAX: u8 = 6;

/// (page, read command, read length)
type Cmd = (u8, u8, u8);
const FIRMWARE: Cmd = (DEVICE, 0x81, 0x10);
const BATTERY: Cmd = (DEVICE, 0x83, 2);
const ACTIVE_PROFILE: Cmd = (DEVICE, 0x85, 1);
const SLEEP: Cmd = (DEVICE, 0x87, 3);
const DEBOUNCE: Cmd = (DEVICE, 0x88, 2);
const POLL: Cmd = (PROFILE, 0x80, 2);
const STAGE_LIST: Cmd = (PROFILE, 0x81, 0x0A);
const ACTIVE_STAGE: Cmd = (PROFILE, 0x82, 2);
const ANGLE: Cmd = (PROFILE, 0x84, 2);
const LOD: Cmd = (PROFILE, 0x88, 3);
const MOTION: Cmd = (PROFILE, 0x89, 2);
const RIPPLE: Cmd = (PROFILE, 0x8A, 2);
const READS: [Cmd; 12] = [FIRMWARE, BATTERY, ACTIVE_PROFILE, SLEEP, DEBOUNCE, POLL, STAGE_LIST, ACTIVE_STAGE, ANGLE, LOD, MOTION, RIPPLE];

const FLAGS: [(&str, Cmd); 3] = [("motion_sync", MOTION), ("ripple", RIPPLE), ("angle_snap", ANGLE)];

const HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const CODES: [u8; 6] = [8, 4, 2, 1, 0x20, 0x40];
/// Standard LOD mode byte.
const LOD_STANDARD: u8 = 3;
/// The other mode the mouse knows; a lift-off write keeps whichever it is in.
const LOD_PRECISE: u8 = 11;
const LOD_OPTS: &[(u16, &str)] = &[(0x87, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
const SLEEP_OPTS: &[(u16, &str)] = &[(30, "30 detik"), (60, "1 menit"), (120, "2 menit"), (300, "5 menit"), (600, "10 menit"), (1800, "30 menit")];

static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD_OPTS },
    Extra { key: "motion_sync", label: "Motion Sync", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "sleep", label: "Sleep mouse", options: SLEEP_OPTS },
];

const IDS: &[(u16, u16)] = &[(VID, PID_WIRELESS), (VID, PID_WIRED)];

pub static CAPS: Caps = Caps {
    id: "wlmouse-beast-x-v2",
    name: "WLMouse Beast X V2",
    models: &["WLMouse Beast X V2"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 50000,
    dpi_step: 1,
    rates_hz: &HZ,
    debounce_max: 15,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: STAGE_MAX,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: IDS,
};

fn frame(page: u8, cmd: u8, len: u8, args: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; PACKET];
    p[2] = MOUSE;
    p[3] = len;
    p[4] = page;
    p[5] = cmd;
    p[6..6 + args.len()].copy_from_slice(args);
    p
}

/// A write: args are the profile followed by the values.
fn set_frame(page: u8, cmd: u8, profile: u8, values: &[u8]) -> Vec<u8> {
    let mut args = vec![profile];
    args.extend_from_slice(values);
    frame(page, cmd, args.len() as u8, &args)
}

/// The listed reads and the writes used here; nothing to the receiver or pairing targets, no reset, no 8000 Hz.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(0, d) = x else { return false };
    if d.len() != PACKET || d[0] != 0 || d[1] != 0 || d[2] != MOUSE {
        return false;
    }
    let (len, page, cmd) = (d[3], d[4], d[5]);
    let args = &d[6..];
    let n = len as usize;
    if cmd & 0x80 != 0 {
        let fixed = matches!((page, cmd), (DEVICE, 0x81 | 0x83 | 0x85));
        return READS.contains(&(page, cmd, len))
            && match (page, cmd) {
                _ if fixed => args.iter().all(|&b| b == 0),
                (PROFILE, 0x81) => args[1] == STAGE_MAX && args[2..].iter().all(|&b| b == 0),
                _ => args[1..].iter().all(|&b| b == 0),
            };
    }
    if n < 2 || n > 2 + STAGE_MAX as usize * 4 || args[n..].iter().any(|&b| b != 0) || args[0] == 0 {
        return false;
    }
    let v = &args[1..n];
    match (page, cmd) {
        (DEVICE, 0x07) => v.len() == 2 && SLEEP_OPTS.iter().any(|o| o.0 == u16::from_be_bytes([v[0], v[1]])),
        (DEVICE, 0x08) => v.len() == 1 && v[0] <= 15,
        (PROFILE, 0x00) => v.len() == 1 && CODES.contains(&v[0]),
        (PROFILE, 0x01) => {
            (1..=STAGE_MAX).contains(&v[0])
                && v.len() == 1 + v[0] as usize * 4
                && v[1..].chunks(2).all(|c| (50..=50000).contains(&u16::from_be_bytes([c[0], c[1]])))
        }
        (PROFILE, 0x02) => v.len() == 1 && (1..=STAGE_MAX).contains(&v[0]),
        (PROFILE, 0x04 | 0x09 | 0x0A) => v.len() == 1 && v[0] <= 1,
        (PROFILE, 0x08) => v.len() == 2 && LOD_OPTS.iter().any(|o| o.0 == v[0] as u16) && matches!(v[1], LOD_STANDARD | LOD_PRECISE),
        _ => false,
    }
}

/// Sends a request and returns the reply payload.
fn exchange(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    let (page, cmd) = (req[4], req[5]);
    for attempt in 0..8 {
        l.send(&Xfer::Feature(0, req.clone()))?;
        gap(if attempt < 3 { 30 } else { 150 });
        let r = l.get_feature(0)?;
        // byte 0 is the report id; some stacks prefix one more zero
        for o in [1, 2] {
            if r.len() < o + 6 || r[o + 4] != page || r[o + 5] != cmd {
                continue;
            }
            match r[o] {
                0xA2 => return Err(format!("mouse tidak mendukung perintah {page:02X}:{cmd:02X}")),
                0xA1 | 0x02 => {
                    let n = (r[o + 3] as usize).min(r.len() - o - 6);
                    return Ok(r[o + 6..o + 6 + n].to_vec());
                }
                _ => {}
            }
        }
    }
    Err("mouse tidak menjawab, mungkin sedang tidur".into())
}

fn get(l: &mut dyn Link, c: Cmd, args: &[u8], need: usize) -> Result<Vec<u8>, String> {
    let r = exchange(l, frame(c.0, c.1, c.2, args))?;
    if r.len() < need {
        return Err("balasan mouse terlalu pendek".into());
    }
    Ok(r)
}

/// Byte 1 of a profile-addressed reply (byte 0 echoes the profile).
fn value(l: &mut dyn Link, c: Cmd, profile: u8) -> Result<u8, String> {
    Ok(get(l, c, &[profile], 2)?[1])
}

fn profile_of(l: &mut dyn Link) -> Result<u8, String> {
    Ok(get(l, ACTIVE_PROFILE, &[], 1)?[0].max(1))
}

fn stages(l: &mut dyn Link, profile: u8) -> Result<Vec<(u16, u16)>, String> {
    let r = get(l, STAGE_LIST, &[profile, STAGE_MAX], 2)?;
    let n = r[1] as usize;
    if !(1..=STAGE_MAX as usize).contains(&n) || r.len() < 2 + n * 4 {
        return Err("jumlah stage DPI tidak masuk akal".into());
    }
    Ok((0..n).map(|i| &r[2 + i * 4..6 + i * 4]).map(|s| (u16::from_be_bytes([s[0], s[1]]), u16::from_be_bytes([s[2], s[3]]))).collect())
}

fn set(l: &mut dyn Link, page: u8, cmd: u8, profile: u8, values: &[u8]) -> Result<(), String> {
    exchange(l, set_frame(page, cmd, profile, values)).map(|_| ())
}

pub static SPEC: Spec = Spec {
    brand: "WLMouse",
    pages: &[(VID, 0xFF00, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[0],
    path_ok: |c, _| c.feature_len as usize == PACKET + 1,
};

#[derive(Default)]
pub struct WlmouseV2;

impl Proto for WlmouseV2 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || !IDS.contains(&(vid, pid)) {
            return None;
        }
        let profile = profile_of(l).ok()?;
        stages(l, profile).ok()?;
        let (mode, cable) = if pid == PID_WIRED { (MODE_CABLE, true) } else { (MODE_DONGLE, false) };
        Some(Ident { model: "WLMouse Beast X V2".into(), caps: &CAPS, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let p = profile_of(l)?;
        let st = stages(l, p)?;
        let count = st.len() as u8;
        let mut dpi = [0u16; STAGES];
        for (i, s) in st.iter().enumerate().take(STAGES) {
            dpi[i] = s.0;
        }
        let active = value(l, ACTIVE_STAGE, p)?.clamp(1, count);
        let code = value(l, POLL, p)?;
        // 0x10 is a second spelling of 1000 Hz
        let code = if code == 0x10 { 1 } else { code };
        let rate = CODES.iter().position(|&c| c == code);
        let mut ex = BTreeMap::new();
        let lod = value(l, LOD, p)? as u16;
        if LOD_OPTS.iter().any(|o| o.0 == lod) {
            ex.insert("lod".to_string(), lod);
        }
        for (key, c) in FLAGS {
            if let Some(v) = value(l, c, p).ok().filter(|&v| v <= 1) {
                ex.insert(key.to_string(), v as u16);
            }
        }
        if let Ok(r) = get(l, SLEEP, &[p], 3) {
            let s = u16::from_be_bytes([r[1], r[2]]);
            if SLEEP_OPTS.iter().any(|o| o.0 == s) {
                ex.insert("sleep".to_string(), s);
            }
        }
        Ok(Settings {
            rate_idx: rate.map_or(KEEP, |i| i as u8 + 1),
            dpi_count: count,
            active_stage: active,
            dpi,
            scroll_reversed: false,
            debounce_ms: value(l, DEBOUNCE, p)?.min(15),
            extras: ex,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if new.dpi_count != cur.dpi_count {
            return Err("jumlah stage DPI belum didukung".into());
        }
        let p = profile_of(l)?;
        // checked before anything is written: a height outside the list could not be put back
        let mut lod_mode = LOD_STANDARD;
        if new.extras.get("lod").is_some_and(|v| cur.extras.get("lod") != Some(v)) {
            let r = get(l, LOD, &[p], 3)?;
            if !LOD_OPTS.iter().any(|o| o.0 == r[1] as u16) || !matches!(r[2], LOD_STANDARD | LOD_PRECISE) {
                return Err("lift-off presisi diatur di mouse: ubah dari software WLMouse".into());
            }
            lod_mode = r[2];
        }
        let n = cur.dpi_count as usize;
        if new.dpi[..n] != cur.dpi[..n] {
            let mut st = stages(l, p)?;
            if st.len() != n {
                return Err("stage DPI berubah di mouse, baca ulang".into());
            }
            for (i, s) in st.iter_mut().enumerate() {
                if new.dpi[i] != cur.dpi[i] {
                    if !(50..=50000).contains(&new.dpi[i]) {
                        return Err("DPI harus 50..50000".into());
                    }
                    // a different Y is the mouse's own separate-axis setting: keep it
                    *s = (new.dpi[i], if s.1 == s.0 { new.dpi[i] } else { s.1 });
                }
            }
            let mut v = vec![n as u8];
            for s in &st {
                v.extend(s.0.to_be_bytes());
                v.extend(s.1.to_be_bytes());
            }
            set(l, PROFILE, 0x01, p, &v)?;
        }
        if new.active_stage != cur.active_stage {
            set(l, PROFILE, 0x02, p, &[new.active_stage])?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let c = *CODES.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            set(l, PROFILE, 0x00, p, &[c])?;
        }
        if new.debounce_ms != cur.debounce_ms {
            set(l, DEVICE, 0x08, p, &[new.debounce_ms])?;
        }
        for (key, &v) in &new.extras {
            if cur.extras.get(key) == Some(&v) {
                continue;
            }
            match key.as_str() {
                "lod" => set(l, PROFILE, 0x08, p, &[v as u8, lod_mode])?,
                "motion_sync" => set(l, PROFILE, 0x09, p, &[v as u8])?,
                "ripple" => set(l, PROFILE, 0x0A, p, &[v as u8])?,
                "angle_snap" => set(l, PROFILE, 0x04, p, &[v as u8])?,
                "sleep" => set(l, DEVICE, 0x07, p, &v.to_be_bytes())?,
                _ => return Err(format!("pengaturan {key} tidak dikenal")),
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = get(l, BATTERY, &[], 2).ok()?;
        (r[1] <= 100).then(|| Battery { percent: Some(r[1]).filter(|&p| p > 0), charging: r[0] == 1, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = get(l, FIRMWARE, &[], 4).ok()?;
        Some(Firmware { name: "WLMouse".into(), receiver: String::new(), mouse: format!("{}.{}", r[2], r[3]), model: String::new(), max_dpi: 0 })
    }
}

pub fn beast_x_v2() -> Engine<WlmouseV2> {
    Engine::new(WlmouseV2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    struct M {
        /// read command (page, cmd) -> payload
        regs: HashMap<(u8, u8), Vec<u8>>,
        stuck: bool,
        writes: Vec<(u8, u8, Vec<u8>)>,
    }

    fn model() -> M {
        let mut regs = HashMap::new();
        regs.insert((0, 0x81), vec![0, 0, 1, 7]);
        regs.insert((0, 0x83), vec![1, 80]);
        regs.insert((0, 0x85), vec![2]);
        regs.insert((0, 0x87), vec![2, 0, 60]);
        regs.insert((0, 0x88), vec![2, 4]);
        regs.insert((1, 0x80), vec![2, 1]);
        regs.insert((1, 0x81), vec![2, 2, 0x01, 0x90, 0x01, 0x90, 0x03, 0x20, 0x06, 0x40]);
        for c in [0x82, 0x84, 0x89, 0x8A] {
            regs.insert((1, c), vec![2, 1]);
        }
        regs.insert((1, 0x88), vec![2, 1, 3]);
        M { regs, stuck: false, writes: vec![] }
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let last = Arc::new(Mutex::new(vec![0u8; PACKET + 1]));
        let (a, l2) = (m.clone(), last.clone());
        s.on_send = Box::new(move |x, _| {
            let d = x.data();
            let mut m = a.lock().unwrap();
            let (page, cmd, n) = (d[4], d[5], d[3] as usize);
            let data = if cmd & 0x80 != 0 {
                m.regs[&(page, cmd)].clone()
            } else {
                let args = d[6..6 + n].to_vec();
                m.writes.push((page, cmd, args.clone()));
                if !m.stuck {
                    // device-page write commands 07/08 are read back at 87/88, like the profile page
                    m.regs.insert((page, cmd | 0x80), args.clone());
                }
                args
            };
            let mut r = vec![0u8; PACKET + 1];
            r[1] = 0xA1;
            r[4] = data.len() as u8;
            r[5] = page;
            r[6] = cmd;
            r[7..7 + data.len()].copy_from_slice(&data);
            *l2.lock().unwrap() = r;
        });
        s.on_get = Box::new(move |_| last.lock().unwrap().clone());
        s
    }

    fn engine(m: &Arc<Mutex<M>>) -> Engine<WlmouseV2> {
        let mut e = beast_x_v2();
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("v2", &CAPS, true));
        e
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        let ok = |p: Vec<u8>| allowed(&Xfer::Feature(0, p));
        assert!(ok(set_frame(PROFILE, 0x00, 1, &[0x40])));
        assert!(!ok(set_frame(PROFILE, 0x00, 1, &[0x80]))); // 8000 Hz
        assert!(!ok(set_frame(DEVICE, 0x00, 1, &[1]))); // factory reset
        assert!(!ok(set_frame(DEVICE, 0x0D, 1, &[1]))); // profile reset
        let mut pairing = frame(DEVICE, 0x8B, 6, &[2]);
        pairing[2] = 1;
        assert!(!ok(pairing));
        assert!(!ok(frame(DEVICE, 0x82, 2, &[]))); // serial
    }

    #[test]
    fn reads_writes_and_rolls_back() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx, cur.debounce_ms), (2, 1, 4, 4));
        assert_eq!((cur.dpi[0], cur.dpi[1], cur.extras["lod"], cur.extras["sleep"]), (400, 800, 1, 60));
        let mut new = cur.clone();
        new.dpi[0] = 1234;
        new.dpi[1] = 900;
        new.active_stage = 2;
        new.rate_idx = 6;
        new.debounce_ms = 2;
        new.extras.insert("lod".into(), 2);
        new.extras.insert("sleep".into(), 300);
        e.apply_settings(&cx, new).unwrap();
        {
            let m = m.lock().unwrap();
            // stage 2 had its own Y, which stays
            assert_eq!(m.regs[&(1, 0x81)], vec![2, 2, 0x04, 0xD2, 0x04, 0xD2, 0x03, 0x84, 0x06, 0x40]);
            assert_eq!(m.regs[&(1, 0x88)], vec![2, 2, 3]);
        }
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.rate_idx = 1;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn identify_needs_a_listed_id_and_an_answer() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = WlmouseV2;
        let id = p.identify(&mut s, VID, PID_WIRED, "", true).unwrap();
        assert!(id.cable);
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(80));
        assert!(p.identify(&mut s, VID, 0xA887, "", false).is_none());
        s.on_get = Box::new(|_| vec![0u8; PACKET + 1]);
        assert!(p.identify(&mut s, VID, PID_WIRELESS, "", true).is_none());
    }

    #[test]
    fn a_lift_off_change_keeps_precise_mode() {
        let m = Arc::new(Mutex::new(model()));
        m.lock().unwrap().regs.insert((1, 0x88), vec![2, 1, LOD_PRECISE]);
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.extras.insert("lod".into(), 2);
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(m.lock().unwrap().regs[&(1, 0x88)], vec![2, 2, LOD_PRECISE]);
        // a precise height outside the list is left alone
        m.lock().unwrap().regs.insert((1, 0x88), vec![2, 0x13, LOD_PRECISE]);
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.extras.insert("lod".into(), 1);
        assert!(e.apply_settings(&cx, new).is_err());
        assert_eq!(m.lock().unwrap().regs[&(1, 0x88)], vec![2, 0x13, LOD_PRECISE]);
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        for &(vid, pid) in IDS {
            let _m = sim(&Arc::new(Mutex::new(model()))).plug(vid, pid, crate::replay::col(0xFF00, 1, 0, 0, PACKET as u16 + 1));
            let (was, now) = crate::replay::whole_app(|s| s.dpi[0] = 900);
            assert_eq!(was.settings.unwrap().dpi[0], 400, "{pid:04X}");
            assert_eq!(now.settings.unwrap().dpi[0], 900, "{pid:04X}");
        }
    }
}
