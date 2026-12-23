// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/glorious-classic/index.ts, src/drivers/glorious/classic-hid.ts, src/drivers/vendors.ts, docs/glorious-series-one-pro.md
//! The "classic" Glorious wireless line (VID 0x258A: Model O / O- / D / D- Wireless, O 2 PRO, Series 2 PRO, O Pro,
//! Series One Pro, D 2 PRO), Model O V2 / I 2 (VID 0x320F) and Model O3 Wireless (VID 0x3794). Never run by Wispmouse on
//! real hardware. Details: docs/glorious-protocol.md.
//!
//! Detected only. DPI, polling, lift-off, debounce and light can only be written, never read back, so a change could be
//! neither confirmed nor undone: nothing is written. The battery is read on the units with 64-byte reports (not on the
//! 0x320F ones, whose 263-byte report has an unknown layout: nothing is sent to them), and the firmware version on the
//! one model it was verified on (Series One Pro cable).
//!
//! Framing as in `glorious_core2`. Never sent: anything that writes, among them the bootloader entry/exit and the RF id
//! rewrite; the bootloader ids 258A:2103 / 2113 are never claimed.

use super::budget::{detect_caps, Engine, Ident, Link, Proto, Spec, Xfer, MODE_CABLE, MODE_DONGLE};
use super::glorious_core2::{ask, battery, battery_request, request, version};
use super::Caps;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x258A;
const VID_V2: u16 = 0x320F;
const VID_O3: u16 = 0x3794;

/// (vid, pid, model, on its receiver)
const MODELS: &[(u16, u16, &str, bool)] = &[
    (VID, 0x2011, "Glorious Model O Wireless", false),
    (VID, 0x2022, "Glorious Model O Wireless", true),
    (VID, 0x2012, "Glorious Model D Wireless", false),
    (VID, 0x2023, "Glorious Model D Wireless", true),
    (VID, 0x2013, "Glorious Model O- Wireless", false),
    (VID, 0x2024, "Glorious Model O- Wireless", true),
    (VID, 0x2014, "Glorious Model D- Wireless", false),
    (VID, 0x2025, "Glorious Model D- Wireless", true),
    (VID, 0x2019, "Glorious Model O 2 PRO", false),
    (VID, 0x2033, "Glorious Model O 2 PRO", true),
    (VID, 0x201D, "Glorious Series 2 PRO", false),
    (VID, 0x2039, "Glorious Series 2 PRO", true),
    (VID, 0x2015, "Glorious Model O Pro", false),
    (VID, 0x2027, "Glorious Model O Pro", true),
    (VID, 0x2018, "Glorious Series One Pro", false),
    (VID, 0x2031, "Glorious Series One Pro", true),
    (VID, 0x201A, "Glorious Model D 2 PRO", false),
    (VID, 0x2034, "Glorious Model D 2 PRO", true),
    (VID_V2, 0x823A, "Glorious Model O V2", false),
    (VID_V2, 0x821A, "Glorious Model I 2 Wireless", false),
    (VID_V2, 0x831A, "Glorious Model I 2", false),
    (VID_V2, 0x827A, "Glorious Model O 2 Mini", false),
    (VID_O3, 0xA312, "Glorious Model O3 Wireless", true),
    (VID_O3, 0xA300, "Glorious Model O3 Wireless", true),
];

const IDS: [(u16, u16); MODELS.len()] = {
    let mut out = [(0, 0); MODELS.len()];
    let mut i = 0;
    while i < MODELS.len() {
        out[i] = (MODELS[i].0, MODELS[i].1);
        i += 1;
    }
    out
};

const NAMES: &[&str] = &[
    "Glorious Model O Wireless",
    "Glorious Model D Wireless",
    "Glorious Model O- Wireless",
    "Glorious Model D- Wireless",
    "Glorious Model O 2 PRO",
    "Glorious Series 2 PRO",
    "Glorious Model O Pro",
    "Glorious Series One Pro",
    "Glorious Model D 2 PRO",
    "Glorious Model O V2",
    "Glorious Model I 2",
    "Glorious Model O 2 Mini",
    "Glorious Model O3 Wireless",
];

pub static CAPS: Caps = detect_caps("glorious-classic", "Glorious", NAMES, true, &IDS);
static C_NO_BATTERY: Caps = detect_caps("glorious-classic", "Glorious", NAMES, false, &IDS);

const SERIES_ONE_PRO_CABLE: (u16, u16) = (VID, 0x2018);

fn firmware_request() -> Xfer {
    request(0x00, 6, 0x81)
}

fn allowed(x: &Xfer) -> bool {
    *x == battery_request() || *x == firmware_request()
}

pub static SPEC: Spec = Spec {
    brand: "Glorious",
    // newer firmware answers on 0xFFFF, older on 0xFF01 / 0xFF00
    pages: &[
        (VID, 0xFFFF, None),
        (VID, 0xFF01, None),
        (VID, 0xFF00, None),
        (VID_V2, 0xFF01, None),
        (VID_V2, 0xFF00, None),
        (VID_V2, 0xFFFF, None),
        (VID_O3, 0xFFFF, None),
        (VID_O3, 0xFF01, None),
        (VID_O3, 0xFF00, None),
    ],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: true,
    reply: None,
    rx_feature: &[],
    // a 64-byte report, or the 263-byte one of the 0x320F units (detected, never talked to)
    path_ok: |c, _| c.feature_len == 65 || c.feature_len == 264,
};

#[derive(Default)]
pub struct Classic {
    id: (u16, u16),
    model: &'static str,
}

impl Proto for Classic {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, _l: &mut dyn Link, vid: u16, pid: u16, _name: &str, _listed: bool) -> Option<Ident> {
        let &(_, _, model, wireless) = MODELS.iter().find(|m| (m.0, m.1) == (vid, pid))?;
        (self.id, self.model) = ((vid, pid), model);
        let caps = if vid == VID_V2 { &C_NO_BATTERY } else { &CAPS };
        let (mode, cable) = if wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: model.into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, _l: &mut dyn Link) -> Result<Settings, String> {
        Err("Mouse ini tidak bisa dibaca settingnya.".into())
    }

    fn write(&mut self, _l: &mut dyn Link, _cur: &Settings, _new: &Settings) -> Result<(), String> {
        Err("Mouse ini belum bisa diatur.".into())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if self.id.0 == VID_V2 {
            return None;
        }
        battery(&ask(l, &battery_request())?)
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        if self.id != SERIES_ONE_PRO_CABLE {
            return None;
        }
        let v = version(&ask(l, &firmware_request())?)?;
        Some(Firmware { name: self.model.into(), receiver: String::new(), mouse: v, model: self.model.into(), max_dpi: 0 })
    }
}

pub fn glorious_classic() -> Engine<Classic> {
    Engine::new(Classic::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::Sim;

    fn sim(reply: [u8; 12]) -> Sim {
        let mut sim = Sim::new(allowed);
        sim.on_get = Box::new(move |id| {
            let mut r = vec![id];
            r.extend(reply);
            r.resize(65, 0);
            r
        });
        sim
    }

    #[test]
    fn reads_battery_and_leaves_the_320f_units_alone() {
        let mut p = Classic::default();
        let mut l = sim([0xA1, 0, 0, 0, 0, 0x83, 1, 42, 0, 0, 0, 0]);
        let id = p.identify(&mut l, VID, 0x2022, "", true).unwrap();
        assert!(!id.cable && id.caps.battery && !id.caps.settings);
        assert_eq!(p.battery(&mut l), Some(Battery { percent: Some(42), charging: true, ..Battery::now() }));
        assert_eq!(l.sent[0].data()[..6], [0, 0, 2, 2, 0, 0x83]);
        assert!(p.firmware(&mut l).is_none());
        assert_eq!(l.sent.len(), 1);

        let id = p.identify(&mut l, VID_V2, 0x823A, "", true).unwrap();
        assert!(!id.caps.battery);
        assert!(p.battery(&mut l).is_none() && p.firmware(&mut l).is_none());
        assert_eq!(l.sent.len(), 1);
    }

    #[test]
    fn firmware_on_the_series_one_pro_cable() {
        let mut p = Classic::default();
        let mut l = sim([0xA1, 0, 0, 6, 0, 0x81, 1, 0, 0, 0, 0x20, 0x18]);
        p.identify(&mut l, VID, 0x2018, "", true).unwrap();
        assert_eq!(p.firmware(&mut l).unwrap().mouse, "1.0.0.0");
        assert_eq!(l.sent[0].data()[..6], [0, 0, 0, 6, 0, 0x81]);
    }

    #[test]
    fn never_claims_a_bootloader_and_never_writes() {
        assert!(!CAPS.usb_ids.iter().any(|&(_, pid)| pid == 0x2103 || pid == 0x2113));
        // bootloader entry (register 0, data B0) and the debounce / brightness registers
        for register in [0x00, 0x0A, 0x82] {
            assert!(!allowed(&request(0, 1, register)));
            assert!(!allowed(&request(2, 2, register)));
        }
    }
}
