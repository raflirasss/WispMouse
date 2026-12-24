// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/glorious-core2/index.ts, src/drivers/glorious/core2-hid.ts, docs/glorious-o2-pro-4k8k.md, captures/glorious-o2-pro-4k8k-wired/core-session.hex
//! Glorious Model O 2 PRO / D 2 PRO 4K/8K (VID 0x258A: `201B` / `201C` cable, `2035` / `2036` receiver). Never run by
//! Wispmouse on real hardware. Details: docs/glorious-protocol.md.
//!
//! Detected only, with battery and firmware version. The mouse cannot be asked for any setting (Glorious CORE itself
//! never reads one), so a change could be neither confirmed nor undone: nothing is written.
//!
//! Vendor usage page 0xFFFF, unnumbered 64-byte feature reports: [2] target (2 mouse, 0 receiver), [3] length,
//! [4] bank, [5] register. The answer is read back after a pause: [0] status (A1 ok), [5] register, data from [6].
//! Sent: battery (bank 0 register 0x83) and firmware (bank 0 register 0x81), both reads.

use super::budget::{detect_caps, gap, Engine, Ident, Link, Proto, Spec, Xfer, MODE_CABLE, MODE_DONGLE};
use super::Caps;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x258A;
const PAGE: u16 = 0xFFFF;
const IDS: &[(u16, u16)] = &[(VID, 0x201B), (VID, 0x201C), (VID, 0x2035), (VID, 0x2036)];

pub static CAPS: Caps = detect_caps("glorious-core2", "Glorious", &["Glorious Model O 2 PRO 4K/8K", "Glorious Model D 2 PRO 4K/8K"], true, IDS);

const LEN: usize = 64;
const MOUSE: u8 = 0x02;
const RECEIVER: u8 = 0x00;
const REG_FIRMWARE: u8 = 0x81;
const REG_BATTERY: u8 = 0x83;
const OK: u8 = 0xA1;
const ANSWER_MS: u64 = 60;

/// A read request (bank 0). `glorious_classic` uses the same framing.
pub(super) fn request(target: u8, len: u8, register: u8) -> Xfer {
    let mut d = vec![0; LEN];
    d[2] = target;
    d[3] = len;
    d[5] = register;
    Xfer::Feature(0, d)
}

pub(super) fn battery_request() -> Xfer {
    request(MOUSE, 2, REG_BATTERY)
}

/// Sends a request and returns the answer without the report id.
pub(super) fn ask(l: &mut dyn Link, x: &Xfer) -> Option<Vec<u8>> {
    l.send(x).ok()?;
    gap(ANSWER_MS);
    let mut r = l.get_feature(0).ok()?;
    (r.len() > 12).then(|| r.split_off(1))
}

/// None while the mouse sleeps or wakes, or when the answer is not the battery one.
pub(super) fn battery(r: &[u8]) -> Option<Battery> {
    if r[0] != OK || r[5] != REG_BATTERY {
        return None;
    }
    // CORE and mxw both show a stored 0 as 1 %
    let percent = r[7].max(1);
    (percent <= 100).then(|| Battery { percent: Some(percent), charging: r[6] == 1, ..Battery::now() })
}

/// "a.b.c.d" from a firmware answer.
pub(super) fn version(r: &[u8]) -> Option<String> {
    (r[0] == OK && r[5] == REG_FIRMWARE).then(|| format!("{}.{}.{}.{}", r[6], r[7], r[8], r[9]))
}

fn allowed(x: &Xfer) -> bool {
    [battery_request(), request(MOUSE, 3, REG_FIRMWARE), request(RECEIVER, 3, REG_FIRMWARE)].contains(x)
}

pub static SPEC: Spec = Spec {
    brand: "Glorious",
    pages: &[(VID, PAGE, None)],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: true,
    reply: None,
    rx_feature: &[],
    // the other 0xFFFF collection has no feature report
    path_ok: |c, _| c.feature_len as usize == LEN + 1,
};

#[derive(Default)]
pub struct Core2 {
    wireless: bool,
    model: &'static str,
}

impl Proto for Core2 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, _l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        self.wireless = matches!(pid, 0x2035 | 0x2036);
        self.model = if matches!(pid, 0x201B | 0x2035) { CAPS.models[0] } else { CAPS.models[1] };
        let (mode, cable) = if self.wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: self.model.into(), caps: &CAPS, known: true, mode, cable })
    }

    fn read(&mut self, _l: &mut dyn Link) -> Result<Settings, String> {
        Err("Mouse ini tidak bisa dibaca settingnya.".into())
    }

    fn write(&mut self, _l: &mut dyn Link, _cur: &Settings, _new: &Settings) -> Result<(), String> {
        Err("Mouse ini belum bisa diatur.".into())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        battery(&ask(l, &battery_request())?)
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        // over 2.4 GHz CORE asks the receiver itself
        let target = if self.wireless { RECEIVER } else { MOUSE };
        let v = version(&ask(l, &request(target, 3, REG_FIRMWARE))?)?;
        let (receiver, mouse) = if self.wireless { (v, String::new()) } else { (String::new(), v) };
        Some(Firmware { name: self.model.into(), receiver, mouse, model: self.model.into(), max_dpi: 0 })
    }
}

pub fn glorious_core2() -> Engine<Core2> {
    Engine::new(Core2::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::Sim;
    use std::sync::{Arc, Mutex};

    // captures/glorious-o2-pro-4k8k-wired/core-session.hex, without the report id
    const FIRMWARE: [u8; 12] = [0xA1, 0x00, 0x02, 0x06, 0x00, 0x81, 0x01, 0x00, 0x0F, 0x00, 0x20, 0x1B];
    const BATTERY: [u8; 8] = [0xA1, 0x00, 0x02, 0x02, 0x00, 0x83, 0x00, 0x64];

    /// Answers the last request with the captured reply.
    fn sim() -> Sim {
        let last = Arc::new(Mutex::new(0u8));
        let asked = last.clone();
        let mut sim = Sim::new(allowed);
        sim.on_send = Box::new(move |x, _| *asked.lock().unwrap() = x.data()[5]);
        sim.on_get = Box::new(move |id| {
            let mut r = vec![id];
            r.extend(if *last.lock().unwrap() == REG_FIRMWARE { &FIRMWARE[..] } else { &BATTERY[..] });
            r.resize(LEN + 1, 0);
            r
        });
        sim
    }

    #[test]
    fn reads_the_captured_battery_and_firmware() {
        let (mut p, mut l) = (Core2::default(), sim());
        let id = p.identify(&mut l, VID, 0x201B, "", true).unwrap();
        assert!(id.cable && id.caps.battery && !id.caps.settings);
        assert_eq!(p.battery(&mut l), Some(Battery { percent: Some(100), charging: false, ..Battery::now() }));
        assert_eq!(p.firmware(&mut l).unwrap().mouse, "1.0.15.0");
        // the captured frames: `00 00 02 02 00 83` and `00 00 02 03 00 81`
        assert_eq!(l.sent[0].data()[..6], [0, 0, 2, 2, 0, 0x83]);
        assert_eq!(l.sent[1].data()[..6], [0, 0, 2, 3, 0, 0x81]);
    }

    #[test]
    fn asleep_or_wrong_answers_give_nothing() {
        let mut r = BATTERY;
        r[0] = 0xA4;
        assert_eq!(battery(&r), None);
        r = BATTERY;
        r[5] = 0x81;
        assert_eq!(battery(&r), None);
        r = BATTERY;
        r[7] = 0;
        assert_eq!(battery(&r).unwrap().percent, Some(1));
    }

    #[test]
    fn whitelist_has_no_writes() {
        for register in [0x00, 0x01, 0x02, 0x05, 0x08, 0x09, 0x0A, 0x0B] {
            assert!(!allowed(&request(MOUSE, 2, register)), "{register:02X}");
        }
        let mut pairing = battery_request();
        if let Xfer::Feature(_, d) = &mut pairing {
            d[6] = 1;
        }
        assert!(!allowed(&pairing));
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        for &(vid, pid) in IDS {
            let _m = sim().plug(vid, pid, crate::replay::col(PAGE, 1, 0, 0, LEN as u16 + 1));
            let mut b = crate::device::Bench::new();
            assert!(b.connect(), "{pid:04X}: {:?}", b.state());
            assert_eq!(b.state().battery.and_then(|b| b.percent), Some(100), "{pid:04X}");
        }
    }
}
