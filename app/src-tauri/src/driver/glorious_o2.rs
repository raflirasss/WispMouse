// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/glorious/index.ts, src/drivers/glorious/hid.ts, src/drivers/vendors.ts
//! Glorious Model O 2 / D 2 / I 2 family (Pixart, VID 0x093A: cable, 2.4 GHz receiver and Bluetooth ids). Never run by
//! Wispmouse on real hardware. Details: docs/glorious-protocol.md.
//!
//! Detected only, without any traffic. The mouse never reports its settings, and every write carries all of them
//! (stages, colours, polling, lift-off, debounce), so changing one field would overwrite the others with guesses.

use super::budget::{self, detect_caps, Engine, Ident, Link, Proto, Spec, Xfer, MODE_CABLE, MODE_DONGLE};
use super::Caps;
use crate::protocol::{Battery, Settings};

const VID: u16 = 0x093A;
const PAGE: u16 = 0xFF00;

/// (pid, model, connection)
const MODELS: &[(u16, &str, Via)] = &[
    (0x822A, "Glorious Model O 2 Wireless", Via::Cable),
    (0x822D, "Glorious Model O 2 Wireless", Via::Receiver),
    (0x822B, "Glorious Model O 2 Wireless", Via::Bluetooth),
    (0x825A, "Glorious Model D 2", Via::Cable),
    (0x824A, "Glorious Model D 2 Wireless", Via::Cable),
    (0x824D, "Glorious Model D 2 Wireless", Via::Receiver),
    (0x824B, "Glorious Model D 2 Wireless", Via::Bluetooth),
    (0x826A, "Glorious Model O 2 Mini Wireless", Via::Cable),
    (0x826D, "Glorious Model O 2 Mini Wireless", Via::Receiver),
    (0x826B, "Glorious Model O 2 Mini Wireless", Via::Bluetooth),
    (0x827A, "Glorious Model O 2 Mini", Via::Cable),
    (0x832A, "Glorious Model D- 2", Via::Cable),
    (0x821D, "Glorious Model I 2 Wireless", Via::Receiver),
    (0x821B, "Glorious Model I 2 Wireless", Via::Bluetooth),
];

#[derive(Clone, Copy, PartialEq)]
enum Via {
    Cable,
    Receiver,
    Bluetooth,
}

const IDS: [(u16, u16); MODELS.len()] = {
    let mut out = [(0, 0); MODELS.len()];
    let mut i = 0;
    while i < MODELS.len() {
        out[i] = (VID, MODELS[i].0);
        i += 1;
    }
    out
};

const NAMES: &[&str] = &[
    "Glorious Model O 2 Wireless",
    "Glorious Model D 2",
    "Glorious Model D 2 Wireless",
    "Glorious Model O 2 Mini",
    "Glorious Model O 2 Mini Wireless",
    "Glorious Model D- 2",
    "Glorious Model I 2 Wireless",
];

pub static CAPS: Caps = detect_caps("glorious-o2", "Glorious", NAMES, false, &IDS);

fn allowed(_: &Xfer) -> bool {
    false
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
    path_ok: budget::any_path,
};

pub struct O2;

impl Proto for O2 {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, _l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, _listed: bool) -> Option<Ident> {
        let &(_, model, via) = MODELS.iter().find(|m| m.0 == pid)?;
        let mode = match via {
            Via::Cable => MODE_CABLE,
            Via::Receiver => MODE_DONGLE,
            Via::Bluetooth => "Bluetooth",
        };
        Some(Ident { model: model.into(), caps: &CAPS, known: true, mode, cable: via == Via::Cable })
    }

    fn read(&mut self, _l: &mut dyn Link) -> Result<Settings, String> {
        Err("Mouse ini tidak bisa dibaca settingnya.".into())
    }

    fn write(&mut self, _l: &mut dyn Link, _cur: &Settings, _new: &Settings) -> Result<(), String> {
        Err("Mouse ini belum bisa diatur.".into())
    }

    fn battery(&mut self, _l: &mut dyn Link) -> Option<Battery> {
        None
    }
}

pub fn glorious_o2() -> Engine<O2> {
    Engine::new(O2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detected_only_and_silent() {
        let mut l = budget::Sim::new(allowed);
        for &(pid, model, _) in MODELS {
            let id = O2.identify(&mut l, VID, pid, "", true).unwrap();
            assert_eq!(id.model, model);
            assert!(NAMES.contains(&model) && !id.caps.settings && !id.caps.battery);
        }
        assert!(l.sent.is_empty());
        assert!(O2.identify(&mut l, VID, 0x522C, "", false).is_none());
    }
}
