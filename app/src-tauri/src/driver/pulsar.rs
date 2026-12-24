// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/pulsar/index.ts, src/drivers/pulsar/pulsar-xs1-hid.ts, src/drivers/pulsar/pulsar-pro-hid.ts
//! Pulsar's own two protocols (VID 0x3710). The Compx flash mice of the same vendor are in compx_om.rs.
//! See docs/pulsar-protocol.md.
//!
//! XS-1: 64-byte feature reports without id, `[00, command..]` with a 16-bit byte sum in the last two bytes. DPI of
//! the running stage, motion sync, ripple, angle snap, lift-off and debounce. Polling is not written (the source does
//! not).
//! Pro: 64-byte input / output reports without id, `[command, parameters..]`, answered with the command byte first
//! (0xA6 = refused, 0xA7 = busy). DPI stages, active stage, polling, lift-off, sensor switches, debounce, sleep.
//! Never 8000 Hz, LEDs, angle tuning or anything else.
//!
//! The wireless adapter (3710:5405) is read-only: OpenMouse sends the C3 "save allow" after every change there, and only
//! the wired model is documented to take effect without it. Wispmouse never stores on its own, so nothing is written.

use std::collections::BTreeMap;

use super::budget::{gap, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::compx::DEB_KEEP;
use super::{Caps, Extra, Onboard};
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x3710;
const XS1_IDS: &[(u16, u16)] = &[(VID, 0x3404), (VID, 0x3409), (VID, 0x3410), (VID, 0x5402), (VID, 0x5403), (VID, 0x5406)];
const PRO_IDS: &[(u16, u16)] = &[(VID, 0x5405), (VID, 0x7401)];
const PRO_RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const LEN: usize = 64;

const ON_OFF: &[(u16, &str)] = &[(0, "Mati"), (1, "Nyala")];
const X_MOTION: Extra = Extra { key: "motion_sync", label: "Motion sync", options: ON_OFF };
const X_ANGLE: Extra = Extra { key: "angle_snap", label: "Angle snapping", options: ON_OFF };
const X_RIPPLE: Extra = Extra { key: "ripple", label: "Ripple control", options: ON_OFF };
const XS1_EXTRAS: &[Extra] = &[
    Extra { key: "lod", label: "Lift-off distance", options: &[(0x07, "Rendah"), (0x0A, "Sedang"), (0x14, "Tinggi")] },
    X_MOTION,
    X_ANGLE,
    X_RIPPLE,
];
const PRO_EXTRAS: &[Extra] = &[
    Extra { key: "lod", label: "Lift-off distance", options: &[(1, "Rendah"), (2, "Sedang"), (3, "Tinggi")] },
    X_MOTION,
    X_ANGLE,
    X_RIPPLE,
    Extra { key: "sleep", label: "Waktu tidur", options: &[(10, "10 detik"), (30, "30 detik"), (60, "1 menit"), (120, "2 menit"), (300, "5 menit"), (600, "10 menit"), (1800, "30 menit")] },
];

const fn caps(id: &'static str, models: &'static [&'static str], rates: &'static [u16], dpi_max: u16, stages: u8, debounce: u8, extras: &'static [Extra], usb_ids: &'static [(u16, u16)]) -> Caps {
    Caps {
        id,
        name: "Pulsar",
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max,
        dpi_step: 50,
        rates_hz: rates,
        debounce_max: debounce,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: stages,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "Tutup software Pulsar dulu",
        official_exe: None,
        usb_ids,
    }
}

pub static XS1_CAPS: Caps = caps("pulsar-xs1", &["Pulsar X2A v3", "Pulsar X3 M", "Pulsar 8K Dongle", "Pulsar CrazyLight 8K Dongle"], &[], 26000, 1, 15, XS1_EXTRAS, XS1_IDS);
pub static PRO_CAPS: Caps = caps("pulsar-pro", &["Pulsar Pro (wireless adapter)", "Pulsar ZYWOO The Chosen X"], &PRO_RATES, 32000, 6, 20, PRO_EXTRAS, PRO_IDS);
/// The wireless adapter: shown, never written.
pub static PRO_WIRELESS_CAPS: Caps = Caps {
    onboard: Onboard { dpi_readonly: true, read_only: true, ..super::NO_ONBOARD },
    ..caps("pulsar-pro", &["Pulsar Pro (wireless adapter)"], &PRO_RATES, 32000, 6, 0, &[], PRO_IDS)
};

// ---------- XS-1 ----------

/// Request bytes (after the leading zero) of each setting: read command, write command up to the value.
const XS1_DPI: ([u8; 3], &[u8]) = ([0x05, 0x82, 0x05], &[0x05, 0x02, 0x05, 0x00, 0x00, 0x01]);
const XS1_DEBOUNCE: ([u8; 3], &[u8]) = ([0x04, 0x83, 0x03], &[0x04, 0x03, 0x03, 0x00, 0x00, 0x01]);
const XS1_BATTERY: [u8; 3] = [0x08, 0x81, 0x01];
const XS1_VERSION: [u8; 3] = [0x01, 0x87, 0x04];
/// (extra key, read command, write command up to the value, offset of the value in the reply)
const XS1_FLAGS: [(&str, [u8; 3], &[u8], usize); 4] = [
    ("motion_sync", [0x07, 0x85, 0x02], &[0x07, 0x05, 0x02, 0x00, 0x00, 0x01], 7),
    ("ripple", [0x07, 0x83, 0x02], &[0x07, 0x03, 0x02, 0x00, 0x00, 0x01], 7),
    ("angle_snap", [0x07, 0x84, 0x02], &[0x07, 0x04, 0x02, 0x00, 0x00, 0x01], 7),
    ("lod", [0x07, 0x82, 0x03], &[0x07, 0x02, 0x03, 0x00, 0x00, 0x01, 0x02], 8),
];

fn xs1_packet(command: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[1..1 + command.len()].copy_from_slice(command);
    let sum = p[..LEN - 2].iter().fold(0u16, |a, &b| a.wrapping_add(b as u16));
    p[LEN - 2..].copy_from_slice(&sum.to_le_bytes());
    p
}

fn xs1_allowed(x: &Xfer) -> bool {
    let Xfer::Feature(0, d) = x else { return false };
    if d.len() != LEN || d[0] != 0 || xs1_packet(&d[1..16])[LEN - 2..] != d[LEN - 2..] || d[16..LEN - 2].iter().any(|&b| b != 0) {
        return false;
    }
    let c = &d[1..16];
    let zero_after = |n: usize| c[n..].iter().all(|&b| b == 0);
    let reads = [XS1_DPI.0, XS1_DEBOUNCE.0, XS1_BATTERY, XS1_VERSION];
    if (reads.iter().any(|r| c.starts_with(r)) || XS1_FLAGS.iter().any(|f| c.starts_with(&f.1))) && zero_after(3) {
        return true;
    }
    if c.starts_with(XS1_DPI.1) {
        let dpi = u16::from_le_bytes([c[6], c[7]]);
        return c[6..8] == c[8..10] && (50..=26000).contains(&dpi) && dpi % 50 == 0 && zero_after(10);
    }
    if c.starts_with(XS1_DEBOUNCE.1) {
        return c[6] <= 15 && zero_after(7);
    }
    XS1_FLAGS.iter().any(|f| {
        let n = f.2.len();
        c.starts_with(f.2) && zero_after(n + 1) && if f.0 == "lod" { matches!(c[n], 0x07 | 0x0A | 0x14) } else { c[n] <= 1 }
    })
}

#[derive(Default)]
pub struct Xs1;

fn xs1_query(l: &mut dyn Link, command: &[u8]) -> Result<Vec<u8>, String> {
    l.send(&Xfer::Feature(0, xs1_packet(command)))?;
    gap(25);
    let r = l.get_feature(0)?;
    r.get(1..LEN + 1).map(<[u8]>::to_vec).ok_or_else(|| "jawaban mouse terlalu pendek".to_string())
}

fn xs1_write(l: &mut dyn Link, prefix: &[u8], value: &[u8]) -> Result<(), String> {
    l.send(&Xfer::Feature(0, xs1_packet(&[prefix, value].concat())))?;
    gap(25);
    Ok(())
}

fn feature_path(c: &hid::Collection, _: bool) -> bool {
    c.feature_len == LEN as u16 + 1
}

static XS1_SPEC: Spec = Spec {
    brand: "Pulsar XS-1",
    pages: &[(VID, 0xFFFF, Some(1))],
    caps: &XS1_CAPS,
    basic: None,
    family: &[],
    allowed: xs1_allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: feature_path,
};

pub fn xs1() -> Engine<Xs1> {
    Engine::new(Xs1)
}

fn xs1_name(pid: u16) -> &'static str {
    match pid {
        0x3404 => "Pulsar X2A v3",
        0x5402 => "Pulsar X3 M",
        0x5403 => "Pulsar 8K Dongle",
        0x5406 => "Pulsar CrazyLight 8K Dongle",
        _ => "Pulsar XS-1",
    }
}

impl Proto for Xs1 {
    fn spec(&self) -> &'static Spec {
        &XS1_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || vid != VID {
            return None;
        }
        let dpi = xs1_query(l, &XS1_DPI.0).ok()?;
        let dpi = u16::from_le_bytes([dpi[7], dpi[8]]);
        if !(50..=26000).contains(&dpi) || dpi % 50 != 0 {
            return None;
        }
        let cable = !matches!(pid, 0x5402 | 0x5403 | 0x5406);
        Some(Ident { model: xs1_name(pid).into(), caps: &XS1_CAPS, known: true, mode: if cable { MODE_CABLE } else { MODE_DONGLE }, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let r = xs1_query(l, &XS1_DPI.0)?;
        let mut dpi = [0u16; STAGES];
        dpi[0] = u16::from_le_bytes([r[7], r[8]]);
        let mut extras = BTreeMap::new();
        for (key, read, _, at) in XS1_FLAGS {
            if let Ok(r) = xs1_query(l, &read) {
                let v = r[at] as u16;
                if XS1_EXTRAS.iter().any(|x| x.key == key && x.options.iter().any(|o| o.0 == v)) {
                    extras.insert(key.to_string(), v);
                }
            }
        }
        let debounce_ms = xs1_query(l, &XS1_DEBOUNCE.0).map_or(DEB_KEEP, |r| r[7]);
        Ok(Settings { rate_idx: KEEP, dpi_count: 1, active_stage: 1, dpi, scroll_reversed: false, debounce_ms, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if new.dpi[0] != cur.dpi[0] {
            let v = new.dpi[0].to_le_bytes();
            xs1_write(l, XS1_DPI.1, &[v, v].concat())?;
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            xs1_write(l, XS1_DEBOUNCE.1, &[new.debounce_ms])?;
        }
        for (key, _, write, _) in XS1_FLAGS {
            match new.extras.get(key) {
                Some(&v) if cur.extras.get(key) != Some(&v) => xs1_write(l, write, &[v as u8])?,
                _ => {}
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = xs1_query(l, &XS1_BATTERY).ok()?;
        Some(Battery { percent: (r[6] <= 100).then_some(r[6]), charging: false, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = xs1_query(l, &XS1_VERSION).ok()?;
        Some(Firmware { name: String::new(), receiver: String::new(), mouse: format!("{:02x}.{:02x}", r[7], r[6]), model: String::new(), max_dpi: 26000 })
    }
}

// ---------- Pro ----------

const P_DPI: u8 = 0xB1;
const P_POLL: u8 = 0xB2;
const P_LOD: u8 = 0xB3;
const P_BATTERY: u8 = 0xB4;
const P_MOTION: u8 = 0xB5;
const P_RIPPLE: u8 = 0xB6;
const P_ANGLE: u8 = 0xB7;
const P_VERSION: u8 = 0xBF;
const P_SLEEP: u8 = 0xC2;
const P_DEBOUNCE: u8 = 0xC5;
/// One-byte settings (extra key, command).
const PRO_FLAGS: [(&str, u8); 4] = [("lod", P_LOD), ("motion_sync", P_MOTION), ("ripple", P_RIPPLE), ("angle_snap", P_ANGLE)];

fn pro_packet(command: u8, parameters: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; LEN];
    p[0] = command;
    p[1..1 + parameters.len()].copy_from_slice(parameters);
    p
}

fn pro_allowed(x: &Xfer) -> bool {
    let Xfer::Output(0, d) = x else { return false };
    if d.len() != LEN {
        return false;
    }
    let (cmd, a) = (d[0], &d[1..]);
    let zero = |from: usize| a[from..].iter().all(|&b| b == 0);
    // a read is the command alone (first parameter 0)
    if matches!(cmd, P_DPI | P_POLL | P_LOD | P_BATTERY | P_MOTION | P_RIPPLE | P_ANGLE | P_VERSION | P_SLEEP | P_DEBOUNCE) && zero(0) {
        return true;
    }
    if a[0] != 1 {
        return false;
    }
    match cmd {
        P_DPI => {
            let (count, active) = (a[1] as usize, a[2]);
            (1..=6).contains(&count)
                && (active as usize) < count
                && a[3..3 + count * 4].chunks(2).all(|w| (50..=32000).contains(&u16::from_le_bytes([w[0], w[1]])))
                && zero(3 + count * 4)
        }
        P_POLL => PRO_RATES.contains(&u16::from_le_bytes([a[1], a[2]])) && zero(3),
        P_LOD => (1..=3).contains(&a[1]) && zero(2),
        P_MOTION | P_RIPPLE | P_ANGLE => a[1] <= 1 && zero(2),
        P_DEBOUNCE => a[1] <= 20 && zero(2),
        P_SLEEP => matches!(u32::from_le_bytes([a[1], a[2], a[3], a[4]]), 10_000..=1_800_000) && zero(5),
        _ => false,
    }
}

#[derive(Default)]
pub struct Pro {
    wired: bool,
}

fn pro_ask(l: &mut dyn Link, command: u8, parameters: &[u8]) -> Result<Vec<u8>, String> {
    for _ in 0..8 {
        l.drain()?;
        l.send(&Xfer::Output(0, pro_packet(command, parameters)))?;
        // a report without id may come with or without the leading zero
        let strip = |r: &[u8]| if r.len() > LEN && r[0] == 0 { 1 } else { 0 };
        let r = wait_for(l, 1500, |r| r.get(strip(r)).is_some_and(|&b| b == command || b == 0xA6 || b == 0xA7))?;
        let r = r[strip(&r)..].to_vec();
        match r[0] {
            0xA6 => return Err("setting ini ditolak mouse".into()),
            0xA7 => gap(50),
            _ if r.len() >= 32 => return Ok(r),
            _ => return Err("jawaban mouse terlalu pendek".into()),
        }
    }
    Err("receiver sibuk, coba lagi".into())
}

fn pro_get(l: &mut dyn Link, command: u8) -> Result<Vec<u8>, String> {
    pro_ask(l, command, &[0])
}

impl Pro {
    fn set(&self, l: &mut dyn Link, command: u8, value: &[u8]) -> Result<(), String> {
        pro_ask(l, command, &[&[1u8][..], value].concat()).map(|_| ())
    }

    /// The DPI reply: count at [2], active at [3], four bytes per stage from [4].
    fn dpi(l: &mut dyn Link) -> Result<Vec<u8>, String> {
        let r = pro_get(l, P_DPI)?;
        let (count, active) = (r[2] as usize, r[3] as usize);
        if !(1..=6).contains(&count) || active >= count || r.len() < 4 + count * 4 {
            return Err("tabel DPI mouse tidak dikenali".into());
        }
        Ok(r)
    }
}

fn pro_path(c: &hid::Collection, _: bool) -> bool {
    c.in_len == LEN as u16 + 1 && c.out_len == LEN as u16 + 1
}

static PRO_SPEC: Spec = Spec {
    brand: "Pulsar Pro",
    pages: &[(VID, 0x0001, Some(0)), (VID, 0xFF00, None), (VID, 0xFF01, None), (VID, 0xFFFF, None)],
    caps: &PRO_CAPS,
    basic: None,
    family: &[],
    allowed: pro_allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: pro_path,
};

pub fn pro() -> Engine<Pro> {
    Engine::new(Pro::default())
}

impl Proto for Pro {
    fn spec(&self) -> &'static Spec {
        &PRO_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || vid != VID {
            return None;
        }
        self.wired = pid == 0x7401;
        Self::dpi(l).ok()?;
        let model = if self.wired { "Pulsar ZYWOO The Chosen X" } else { "Pulsar Pro (wireless adapter)" };
        let caps = if self.wired { &PRO_CAPS } else { &PRO_WIRELESS_CAPS };
        Some(Ident { model: model.into(), caps, known: true, mode: if self.wired { MODE_CABLE } else { MODE_DONGLE }, cable: self.wired })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let r = Self::dpi(l)?;
        let count = r[2];
        let mut dpi = [0u16; STAGES];
        for (i, d) in dpi.iter_mut().enumerate().take(count as usize) {
            *d = u16::from_le_bytes([r[4 + i * 4], r[5 + i * 4]]);
        }
        let rate = pro_get(l, P_POLL)?;
        let hz = u16::from_le_bytes([rate[2], rate[3]]);
        let rate_idx = PRO_RATES.iter().position(|&h| h == hz).map_or(KEEP, |i| i as u8 + 1);
        let mut extras = BTreeMap::new();
        // the read-only adapter shows no switches and no sleep time
        for (key, cmd) in PRO_FLAGS.into_iter().filter(|_| self.wired) {
            if let Ok(r) = pro_get(l, cmd) {
                let v = r[2] as u16;
                if PRO_EXTRAS.iter().any(|x| x.key == key && x.options.iter().any(|o| o.0 == v)) {
                    extras.insert(key.to_string(), v);
                }
            }
        }
        if let Some(Ok(r)) = self.wired.then(|| pro_get(l, P_SLEEP)) {
            let secs = u32::from_le_bytes([r[2], r[3], r[4], r[5]]) / 1000;
            if PRO_EXTRAS.iter().any(|x| x.key == "sleep" && x.options.iter().any(|o| o.0 as u32 == secs)) {
                extras.insert("sleep".into(), secs as u16);
            }
        }
        // the read-only adapter shows no debounce
        let debounce_ms = if self.wired { pro_get(l, P_DEBOUNCE).map_or(DEB_KEEP, |r| r[2]) } else { 0 };
        Ok(Settings { rate_idx, dpi_count: count, active_stage: r[3] + 1, dpi, scroll_reversed: false, debounce_ms, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        if !self.wired {
            return Err("mouse ini hanya bisa dibaca lewat adapter: setiap tulisan tersimpan permanen".into());
        }
        if new.dpi_count != cur.dpi_count {
            return Err("jumlah stage DPI tidak bisa diubah di mouse ini".into());
        }
        let n = new.dpi_count as usize;
        if new.dpi[..n] != cur.dpi[..n] || new.active_stage != cur.active_stage {
            let r = Self::dpi(l)?;
            if r[2] as usize != n {
                return Err("jumlah stage DPI mouse berubah, baca ulang".into());
            }
            let mut stages = r[4..4 + n * 4].to_vec();
            for i in 0..n {
                if new.dpi[i] != cur.dpi[i] {
                    let v = new.dpi[i].to_le_bytes();
                    stages[i * 4..i * 4 + 4].copy_from_slice(&[v[0], v[1], v[0], v[1]]);
                }
            }
            let mut value = vec![n as u8, new.active_stage - 1];
            value.extend(stages);
            self.set(l, P_DPI, &value)?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = PRO_RATES.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            self.set(l, P_POLL, &hz.to_le_bytes())?;
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            self.set(l, P_DEBOUNCE, &[new.debounce_ms])?;
        }
        for (key, &v) in &new.extras {
            if cur.extras.get(key) == Some(&v) {
                continue;
            }
            if let Some(&(_, cmd)) = PRO_FLAGS.iter().find(|f| f.0 == key) {
                self.set(l, cmd, &[v as u8])?;
            } else if key == "sleep" {
                self.set(l, P_SLEEP, &(v as u32 * 1000).to_le_bytes())?;
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = pro_get(l, P_BATTERY).ok()?;
        Some(Battery { percent: Some(r[1].min(100)), charging: r[6] == 1, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let r = pro_get(l, P_VERSION).ok()?;
        Some(Firmware { name: String::new(), receiver: String::new(), mouse: format!("{}.{}.{}", r[1], r[2], r[3]), model: String::new(), max_dpi: 32000 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{testkit, Sim};
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    #[test]
    fn whitelists_refuse_what_is_not_listed() {
        assert!(xs1_allowed(&Xfer::Feature(0, xs1_packet(&[0x05, 0x82, 0x05]))));
        assert!(!xs1_allowed(&Xfer::Feature(0, xs1_packet(&[0x08, 0x05, 0x03, 0, 0, 1, 1]))));
        assert!(!xs1_allowed(&Xfer::Feature(0, xs1_packet(&[0x05, 0x02, 0x05, 0, 0, 1, 1, 0, 1, 0]))));
        assert!(pro_allowed(&Xfer::Output(0, pro_packet(P_DPI, &[0]))));
        assert!(!pro_allowed(&Xfer::Output(0, pro_packet(P_POLL, &[1, 0x40, 0x1F]))));
        assert!(!pro_allowed(&Xfer::Output(0, pro_packet(0xC6, &[1, 1]))));
    }

    #[test]
    fn xs1_reads_and_writes_the_running_dpi() {
        // (read command) -> value bytes
        let mem = Arc::new(Mutex::new(std::collections::HashMap::<[u8; 3], Vec<u8>>::from([
            (XS1_DPI.0, vec![0x20, 0x03, 0x20, 0x03]),
            (XS1_DEBOUNCE.0, vec![3]),
        ])));
        let last = Arc::new(Mutex::new([0u8; 3]));
        let (a, b, c) = (mem.clone(), mem.clone(), last.clone());
        let mut sim = Sim::new(xs1_allowed);
        sim.on_send = Box::new(move |x, _| {
            let d = &x.data()[1..];
            let mut m = a.lock().unwrap();
            if d[1] & 0x80 != 0 {
                *last.lock().unwrap() = [d[0], d[1], d[2]];
            } else if d.starts_with(XS1_DPI.1) {
                m.insert(XS1_DPI.0, d[6..10].to_vec());
            } else if d.starts_with(XS1_DEBOUNCE.1) {
                m.insert(XS1_DEBOUNCE.0, vec![d[6]]);
            }
        });
        sim.on_get = Box::new(move |_| {
            let mut r = vec![0u8; LEN + 1];
            if let Some(v) = b.lock().unwrap().get(&*c.lock().unwrap()) {
                r[8..8 + v.len()].copy_from_slice(v);
            }
            r
        });
        let mut e = xs1();
        let id = e.proto.identify(&mut sim, VID, 0x3404, "", true).unwrap();
        e.set_ident(id);
        e.sim = Some(sim);
        let (cx, _) = testkit::ctx();
        let mut s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.dpi[0], s.debounce_ms, s.rate_idx), (800, 3, KEEP));
        s.dpi[0] = 1600;
        e.apply_settings(&cx, s).unwrap();
        assert_eq!(mem.lock().unwrap()[&XS1_DPI.0], [0x40, 0x06, 0x40, 0x06]);
    }

    #[test]
    fn pro_cable_reads_and_writes_without_a_save() {
        let mut start = std::collections::HashMap::<u8, Vec<u8>>::new();
        start.insert(P_DPI, vec![2, 1, 0x90, 1, 0x90, 1, 0x20, 3, 0x20, 3]);
        start.insert(P_POLL, vec![0xE8, 0x03]);
        start.insert(P_LOD, vec![2]);
        let mem = Arc::new(Mutex::new(start));
        let a = mem.clone();
        let mut sim = Sim::new(pro_allowed);
        sim.on_send = Box::new(move |x, queue| {
            let d = x.data();
            let mut m = a.lock().unwrap();
            if d[1] == 1 {
                let n = if d[0] == P_DPI { 2 + d[2] as usize * 4 } else { m.get(&d[0]).map_or(1, Vec::len) };
                m.insert(d[0], d[2..2 + n].to_vec());
            }
            let mut r = vec![0u8; LEN];
            r[0] = d[0];
            if let Some(v) = m.get(&d[0]) {
                // replies hold the value from byte 2
                r[2..2 + v.len()].copy_from_slice(v);
            }
            queue.push_back(r);
        });
        let mut e = pro();
        let id = e.proto.identify(&mut sim, VID, 0x7401, "", true).unwrap();
        e.set_ident(id);
        e.sim = Some(sim);
        let (cx, _) = testkit::ctx();
        let mut s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.dpi_count, s.active_stage, &s.dpi[..2], s.rate_idx), (2, 2, &[400, 800][..], 4));
        s.dpi[1] = 1600;
        s.rate_idx = 6;
        e.apply_settings(&cx, s).unwrap();
        assert_eq!(mem.lock().unwrap()[&P_POLL], 4000u16.to_le_bytes());
        assert_eq!(e.fresh_settings(&cx).unwrap().unwrap().dpi[1], 1600);
        assert!(!e.sim.as_ref().unwrap().sent.iter().any(|x| x.data()[0] == 0xC3));
    }

    #[test]
    fn the_wireless_pro_is_read_only() {
        let mut sim = Sim::new(pro_allowed);
        sim.on_send = Box::new(|x, queue| {
            let d = x.data();
            let mut r = vec![0u8; LEN];
            r[0] = d[0];
            if d[0] == P_DPI {
                r[2..8].copy_from_slice(&[1, 0, 0x90, 1, 0x90, 1]);
            }
            queue.push_back(r);
        });
        let mut e = pro();
        let id = e.proto.identify(&mut sim, VID, 0x5405, "", true).unwrap();
        assert!(id.caps.onboard.read_only && id.caps.onboard.dpi_readonly && id.caps.extras.is_empty());
        e.set_ident(id);
        e.sim = Some(sim);
        let (cx, _) = testkit::ctx();
        let mut s = e.fresh_settings(&cx).unwrap().unwrap();
        s.dpi[0] = 800;
        let err = e.apply_settings(&cx, s).unwrap_err();
        assert!(err.contains("hanya bisa dibaca"), "{err}");
        assert!(e.sim.as_ref().unwrap().sent.iter().all(|x| x.data()[1] == 0));
        assert!(!pro_allowed(&Xfer::Output(0, pro_packet(0xC3, &[1]))));
    }

    #[test]
    fn an_unread_debounce_stays_unread() {
        let mut sim = Sim::new(xs1_allowed);
        sim.on_get = Box::new(|_| {
            let mut r = vec![0u8; LEN + 1];
            (r[8], r[9]) = (0x20, 0x03);
            r
        });
        let mut e = xs1();
        let id = e.proto.identify(&mut sim, VID, 0x3404, "", true).unwrap();
        e.set_ident(id);
        // every read after identify answers the DPI query only; the others are too short to use
        let dpi = Arc::new(Mutex::new(false));
        let (a, b) = (dpi.clone(), dpi);
        sim.on_send = Box::new(move |x, _| *a.lock().unwrap() = x.data()[2] == 0x83 && x.data()[1] == 0x04);
        sim.on_get = Box::new(move |_| {
            let mut r = vec![0u8; if *b.lock().unwrap() { 1 } else { LEN + 1 }];
            if r.len() > 1 {
                (r[8], r[9]) = (0x20, 0x03);
            }
            r
        });
        e.sim = Some(sim);
        let (cx, _) = testkit::ctx();
        let s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(s.debounce_ms, DEB_KEEP);
        let mut new = s.clone();
        new.dpi[0] = 1600;
        // the sim keeps reporting 800: the write does not stick, and no debounce frame goes out either way
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(!e.sim.as_ref().unwrap().sent.iter().any(|x| x.data()[1..3] == [0x04, 0x03]));
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn xs1_answers_through_windows() {
        let mut dpi = vec![0x20, 0x03, 0x20, 0x03];
        let mut last = [0u8; 3];
        let _m = crate::replay::feature_mouse(VID, 0x3404, "", &[crate::replay::col(0xFFFF, 1, 0, 0, LEN as u16 + 1)], move |f| match f {
            Some(f) => {
                let d = &f[1..];
                if d[1] & 0x80 != 0 {
                    last = [d[0], d[1], d[2]];
                } else if d.starts_with(XS1_DPI.1) {
                    dpi = d[6..10].to_vec();
                }
                vec![]
            }
            None => {
                let mut r = vec![0u8; LEN];
                match last {
                    l if l == XS1_DPI.0 => r[7..11].copy_from_slice(&dpi),
                    l if l == XS1_DEBOUNCE.0 => r[7] = 3,
                    _ => {}
                }
                r
            }
        });
        let (was, now) = crate::replay::whole_app(|s| s.dpi[0] = 900);
        assert_eq!(was.settings.unwrap().dpi[0], 800);
        assert_eq!(now.settings.unwrap().dpi[0], 900);
    }
}
