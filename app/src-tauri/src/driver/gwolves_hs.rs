// Ported from OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: src/gwolves/index.ts, src/drivers/gwolves/hid.ts, src/drivers/gwolves/products.ts
//! G-Wolves "XVI 0" generation (HTX Ultra and family, VID 0x33E4): collection 0xFF02, 16-byte output/input report 8.
//! `[cmd, status, addrHi, addrLo, len, data[10], ck]`, `(8 + sum) & 0xFF == 0x55`. Settings live in a flash image,
//! scalars stored as `[v, 0x55 - v]`, DPI stages as `[low, low, flags, check]`. All wireless models share the receiver
//! 0x3854; the model behind it is named from the handshake reply. See docs/gwolves-protocol.md.
//!
//! OpenMouse only writes the DPI stage value, polling, lift-off and buttons here, so only the first three are offered
//! (the rest is not written). Left out: buttons, magnetic triggers/calibration (HTS Plus Pro), 8000 Hz.

use std::collections::BTreeMap;

use super::budget::{wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Extra, Onboard};
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x33E4;
const PID_RECEIVER: u16 = 0x3854;
const PAGE: u16 = 0xFF02;
const RID: u8 = 8;
const LEN: usize = 16;

const HANDSHAKE: u8 = 0x01;
const BATTERY: u8 = 0x04;
const WRITE: u8 = 0x07;
const READ: u8 = 0x08;
const FIRMWARE: u8 = 0x12;

const A_POLL: u16 = 0x00;
const A_COUNT: u16 = 0x02;
const A_ACTIVE: u16 = 0x04;
const A_LOD: u16 = 0x0A;
const A_STAGES: u16 = 0x0C;

const IDS: &[(u16, u16)] = &[
    (VID, 0x5618),
    (VID, PID_RECEIVER),
    (VID, 0x5219),
    (VID, 0x5418),
    (VID, 0x4718),
    (VID, 0x4719),
    (VID, 0x5619),
    (VID, 0x5419),
    (VID, 0x3619),
    (VID, 0x2719),
    (VID, 0x4219),
    (VID, 0x2619),
    (VID, 0x3519),
];

fn wired_model(pid: u16) -> Option<&'static str> {
    Some(match pid {
        0x5618 | 0x5619 => "HTX Ultra",
        0x5219 => "HTS Plus Pro",
        0x5418 | 0x5419 => "HTS Plus",
        0x4718 | 0x4719 => "Lycan",
        0x3619 => "Fenrir Pro",
        0x2719 => "HTX Mini",
        0x4219 => "WARG",
        0x2619 => "HTX Mini Asym",
        0x3519 => "Fenrir Asym",
        _ => return None,
    })
}

/// Model id (MID) in the receiver's handshake reply.
fn mid_model(mid: u8) -> Option<&'static str> {
    Some(match mid {
        2 | 8 => "HTS Plus",
        4 | 6 => "Lycan",
        5 | 7 => "HTX Ultra",
        9 => "Fenrir Pro",
        10 => "HTX Mini",
        11 => "HTS Plus Pro",
        12 => "WARG",
        13 => "HTX Mini Asym",
        17 => "Fenrir Asym",
        _ => return None,
    })
}

const HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const CODES: [u8; 6] = [8, 4, 2, 1, 16, 32];
const LOD_OPTS: &[(u16, &str)] = &[(3, "Rendah"), (1, "Sedang"), (2, "Tinggi")];
static EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD_OPTS }];

pub static CAPS: Caps = Caps {
    id: "gwolves-hs",
    name: "G-Wolves",
    models: &[
        "G-Wolves HTX Ultra",
        "G-Wolves HTS Plus",
        "G-Wolves HTS Plus Pro",
        "G-Wolves Lycan",
        "G-Wolves Fenrir Pro",
        "G-Wolves HTX Mini",
        "G-Wolves WARG",
        "G-Wolves HTX Mini Asym",
        "G-Wolves Fenrir Asym",
    ],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 26000,
    dpi_step: 50,
    rates_hz: &HZ,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 8,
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

fn finish(mut p: Vec<u8>) -> Vec<u8> {
    let sum = p[..15].iter().fold(RID, |a, &b| a.wrapping_add(b));
    p[15] = 0x55u8.wrapping_sub(sum);
    p
}

fn valid(r: &[u8]) -> bool {
    r.len() == LEN && r.iter().fold(RID, |a, &b| a.wrapping_add(b)) == 0x55
}

pub fn simple(cmd: u8) -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[0] = cmd;
    finish(p)
}

fn model_query() -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[0] = HANDSHAKE;
    p[4] = 8;
    p[5..9].copy_from_slice(&[0x12, 0x34, 0x56, 0x78]);
    finish(p)
}

pub fn read_req(addr: u16, len: u8) -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[0] = READ;
    p[2..4].copy_from_slice(&addr.to_be_bytes());
    p[4] = len;
    finish(p)
}

pub fn write_req(addr: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[0] = WRITE;
    p[2..4].copy_from_slice(&addr.to_be_bytes());
    p[4] = data.len() as u8;
    p[5..5 + data.len()].copy_from_slice(data);
    finish(p)
}

fn dpi_record(dpi: u16) -> [u8; 4] {
    let e = dpi / 50 - 1;
    let (low, high) = (e as u8, ((e >> 8) & 3) as u8);
    let flags = high << 2 | high << 6;
    [low, low, flags, 0x55u8.wrapping_sub(low).wrapping_sub(low).wrapping_sub(flags)]
}

fn dpi_of(r: &[u8]) -> Option<u16> {
    let ok = r[0] == r[1] && r[..4].iter().fold(0u8, |a, &b| a.wrapping_add(b)) == 0x55;
    ok.then(|| ((((r[2] >> 2) & 3) as u16) << 8 | r[0] as u16).saturating_add(1) * 50)
}

/// Handshake, battery, firmware and reads inside the image; writes only polling, lift-off and one DPI record.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(RID, d) = x else { return false };
    if !valid(d) || d[1] != 0 {
        return false;
    }
    let addr = u16::from_be_bytes([d[2], d[3]]);
    let n = d[4] as usize;
    match d[0] {
        HANDSHAKE => *d == model_query(),
        BATTERY | FIRMWARE => *d == simple(d[0]),
        READ => (1..=10).contains(&n) && addr as usize + n <= 0x2C && d[5..15].iter().all(|&b| b == 0),
        WRITE => {
            if d[5 + n.min(10)..15].iter().any(|&b| b != 0) {
                return false;
            }
            let pair = d[5].wrapping_add(d[6]) == 0x55;
            match (addr, n) {
                (A_POLL, 2) => pair && CODES.contains(&d[5]),
                (A_LOD, 2) => pair && (1..=3).contains(&d[5]),
                (a, 4) => a >= A_STAGES && (a - A_STAGES) % 4 == 0 && a < A_STAGES + 32 && dpi_of(&d[5..9]).is_some_and(|v| v <= 26000),
                _ => false,
            }
        }
        _ => false,
    }
}

fn transact(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    let cmd = req[0];
    let echo = [req[2], req[3], req[4]];
    l.drain()?;
    l.send(&Xfer::Output(RID, req))?;
    let strip = |r: &[u8]| if r.len() == LEN + 1 && r[0] == RID { r[1..].to_vec() } else { r.to_vec() };
    let r = wait_for(l, 800, |r| {
        let r = strip(r);
        valid(&r) && r[0] == cmd && (cmd != READ || r[2..5] == echo)
    })?;
    let r = strip(&r);
    if r[1] != 0 {
        return Err(format!("G-Wolves menolak perintah {cmd:02X}"));
    }
    Ok(r)
}

fn image(l: &mut dyn Link) -> Result<Vec<u8>, String> {
    let mut img = vec![0u8; 0x2C];
    let mut a = 0;
    while a < img.len() {
        let n = 10.min(img.len() - a);
        let r = transact(l, read_req(a as u16, n as u8))?;
        img[a..a + n].copy_from_slice(&r[5..5 + n]);
        a += n;
    }
    Ok(img)
}

fn scalar(img: &[u8], a: u16) -> Option<u8> {
    let a = a as usize;
    (img[a].wrapping_add(img[a + 1]) == 0x55).then(|| img[a])
}

pub static SPEC: Spec = Spec {
    brand: "G-Wolves",
    pages: &[(VID, PAGE, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: |c, _| c.out_len as usize == LEN + 1 && c.in_len as usize == LEN + 1,
};

#[derive(Default)]
pub struct GWolvesHs {
    wireless: bool,
}

impl Proto for GWolvesHs {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || !IDS.contains(&(vid, pid)) {
            return None;
        }
        self.wireless = pid == PID_RECEIVER;
        let model = if self.wireless {
            let r = transact(l, model_query()).ok()?;
            mid_model(if r[10] == 0 { 2 } else { r[10] })?
        } else {
            wired_model(pid)?
        };
        // read-only: the settings image must answer with sane scalars
        let img = image(l).ok()?;
        scalar(&img, A_COUNT).filter(|n| (1..=8).contains(n))?;
        let (mode, cable) = if self.wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: format!("G-Wolves {model}"), caps: &CAPS, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let img = image(l)?;
        let count = scalar(&img, A_COUNT).filter(|n| (1..=8).contains(n)).ok_or("jumlah stage DPI tidak masuk akal")?.min(STAGES as u8);
        let mut dpi = [0u16; STAGES];
        for i in 0..count as usize {
            let o = A_STAGES as usize + i * 4;
            dpi[i] = dpi_of(&img[o..o + 4]).ok_or("data stage DPI rusak")?;
        }
        let rate = scalar(&img, A_POLL).and_then(|c| CODES.iter().position(|&x| x == c));
        let mut ex = BTreeMap::new();
        if let Some(v) = scalar(&img, A_LOD).filter(|v| (1..=3).contains(v)) {
            ex.insert("lod".to_string(), v as u16);
        }
        Ok(Settings {
            rate_idx: rate.map_or(KEEP, |i| i as u8 + 1),
            dpi_count: count,
            active_stage: scalar(&img, A_ACTIVE).unwrap_or(0).min(count - 1) + 1,
            dpi,
            scroll_reversed: false,
            debounce_ms: 0,
            extras: ex,
        })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if new.dpi_count != cur.dpi_count || new.active_stage != cur.active_stage {
            return Err("jumlah dan pindah stage DPI belum didukung".into());
        }
        for i in 0..cur.dpi_count as usize {
            if new.dpi[i] != cur.dpi[i] {
                let d = new.dpi[i];
                if !(50..=26000).contains(&d) || d % 50 != 0 {
                    return Err("DPI harus 50..26000 kelipatan 50".into());
                }
                transact(l, write_req(A_STAGES + i as u16 * 4, &dpi_record(d)))?;
            }
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let c = *CODES.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            transact(l, write_req(A_POLL, &[c, 0x55u8.wrapping_sub(c)]))?;
        }
        if let Some(v) = new.extras.get("lod").filter(|v| cur.extras.get("lod") != Some(v)) {
            let v = *v as u8;
            transact(l, write_req(A_LOD, &[v, 0x55u8.wrapping_sub(v)]))?;
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = transact(l, simple(BATTERY)).ok()?;
        (r[5] <= 100).then(|| Battery { percent: Some(r[5]).filter(|&p| p > 0), charging: r[6] == 1, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = transact(l, simple(FIRMWARE)).ok()?;
        Some(Firmware { name: "G-Wolves".into(), receiver: String::new(), mouse: format!("v{}.{:02x}", r[5], r[6]), model: String::new(), max_dpi: 0 })
    }
}

pub fn gwolves_hs() -> Engine<GWolvesHs> {
    Engine::new(GWolvesHs::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{self, testkit};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    struct M {
        img: Vec<u8>,
        mid: u8,
        stuck: bool,
        writes: Vec<u16>,
    }

    fn pair(img: &mut [u8], a: u16, v: u8) {
        img[a as usize] = v;
        img[a as usize + 1] = 0x55u8.wrapping_sub(v);
    }

    fn model() -> M {
        let mut img = vec![0u8; 0x2C];
        pair(&mut img, A_POLL, 1);
        pair(&mut img, A_COUNT, 3);
        pair(&mut img, A_ACTIVE, 1);
        pair(&mut img, A_LOD, 1);
        for (i, d) in [400u16, 800, 26000].iter().enumerate() {
            let o = A_STAGES as usize + i * 4;
            img[o..o + 4].copy_from_slice(&dpi_record(*d));
        }
        M { img, mid: 7, stuck: false, writes: vec![] }
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let d = x.data();
            let mut m = a.lock().unwrap();
            let addr = u16::from_be_bytes([d[2], d[3]]) as usize;
            let n = d[4] as usize;
            let mut r = d.to_vec();
            match d[0] {
                READ => r[5..5 + n].copy_from_slice(&m.img[addr..addr + n]),
                WRITE => {
                    m.writes.push(addr as u16);
                    if !m.stuck {
                        m.img[addr..addr + n].copy_from_slice(&d[5..5 + n]);
                    }
                }
                HANDSHAKE => r[10] = m.mid,
                BATTERY => {
                    r[5] = 70;
                    r[6] = 1;
                }
                _ => {}
            }
            let r = finish(r);
            let mut with_id = vec![RID];
            with_id.extend(r);
            q.push_back(with_id);
        });
        s
    }

    fn engine(m: &Arc<Mutex<M>>) -> Engine<GWolvesHs> {
        let mut e = gwolves_hs();
        e.sim = Some(sim(m));
        e.set_ident(testkit::ident("hs", &CAPS, true));
        e
    }

    #[test]
    fn frames_and_dpi_records() {
        assert!(valid(&read_req(0, 2)) && valid(&write_req(A_POLL, &[1, 0x54])) && valid(&model_query()));
        for d in [50, 800, 12800, 26000] {
            assert_eq!(dpi_of(&dpi_record(d)), Some(d));
        }
    }

    #[test]
    fn whitelist_refuses_the_rest() {
        let ok = |p: Vec<u8>| allowed(&Xfer::Output(RID, p));
        assert!(ok(write_req(A_STAGES + 4, &dpi_record(800))));
        assert!(!ok(write_req(A_POLL, &[64, 0x55u8.wrapping_sub(64)]))); // 8000 Hz
        assert!(!ok(write_req(0xA9, &[2, 0x53]))); // debounce
        assert!(!ok(write_req(A_COUNT, &[2, 0x53])));
        assert!(!ok(simple(0x0D)));
        assert!(!ok(simple(0x2E))); // calibration
        assert!(!ok(read_req(0x60, 10)));
    }

    #[test]
    fn reads_writes_and_rolls_back() {
        let m = Arc::new(Mutex::new(model()));
        let mut e = engine(&m);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.rate_idx, cur.extras["lod"]), (3, 2, 4, 1));
        assert_eq!(cur.dpi[..3], [400, 800, 26000]);
        let mut new = cur.clone();
        new.dpi[0] = 1600;
        new.rate_idx = 6;
        new.extras.insert("lod".into(), 2);
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(m.lock().unwrap().writes, vec![A_STAGES, A_POLL, A_LOD]);
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        m.lock().unwrap().stuck = true;
        let mut new = cur.clone();
        new.dpi[1] = 900;
        assert!(e.apply_settings(&cx, new).is_err());
    }

    #[test]
    fn receiver_is_named_from_the_handshake() {
        let m = Arc::new(Mutex::new(model()));
        let mut s = sim(&m);
        let mut p = GWolvesHs::default();
        assert_eq!(p.identify(&mut s, VID, PID_RECEIVER, "", true).unwrap().model, "G-Wolves HTX Ultra");
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(70));
        m.lock().unwrap().mid = 99;
        assert!(p.identify(&mut s, VID, PID_RECEIVER, "", true).is_none());
        let id = p.identify(&mut s, VID, 0x4219, "", true).unwrap();
        assert!(id.cable && id.model == "G-Wolves WARG");
        assert!(p.identify(&mut s, VID, 0x2717, "", false).is_none());
    }
}
