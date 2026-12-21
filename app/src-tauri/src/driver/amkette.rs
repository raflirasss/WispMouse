// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/amkette/xs-flow.ts, src/drivers/amkette/xs-flow-hid.ts
//! Amkette XS Flow gen 1 (VID 0x32C2, receiver PID 0066, collection 0xFFB5:0x01): recognised only, listen-only. Nothing is
//! ever sent to it: no command protocol is known, its output report 0xB5 is an unknown channel and its BLE side carries a
//! firmware-update service.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/amkette/xs-flow.ts, src/drivers/amkette/xs-flow-hid.ts.
//! See docs/a4tech-aula590-amkette-protocol.md.
//!
//! Left out: the Amkette XS series (Ryunix firmware, 04F3:026D / 026E / 026F). Its ids are already listed by `noir.rs`
//! (Noir M2) and the two cannot be told apart from the ids, so the Driver session decides who owns them.

use super::budget::{self, detect_caps, Engine, Ident, Link, Proto, Spec, Xfer, MODE_DONGLE};
use super::Caps;
use crate::protocol::{Battery, Settings};

pub const VID: u16 = 0x32C2;
const IDS: &[(u16, u16)] = &[(VID, 0x0066)];

pub static CAPS: Caps = detect_caps("amkette-flow", "Amkette", &["Amkette XS Flow"], false, IDS);

fn allowed(_: &Xfer) -> bool {
    false
}

pub static SPEC: Spec = Spec {
    brand: "Amkette",
    pages: &[(VID, 0xFFB5, Some(1))],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: true,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Flow;

impl Proto for Flow {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, _: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        (listed && vid == VID && pid == 0x0066).then(|| Ident { model: "Amkette XS Flow".into(), caps: &CAPS, known: true, mode: MODE_DONGLE, cable: false })
    }

    fn read(&mut self, _: &mut dyn Link) -> Result<Settings, String> {
        Err("tidak ada setting yang bisa dibaca".into())
    }

    fn write(&mut self, _: &mut dyn Link, _: &Settings, _: &Settings) -> Result<(), String> {
        Err("hanya dikenali".into())
    }

    fn battery(&mut self, _: &mut dyn Link) -> Option<Battery> {
        None
    }
}

pub fn amkette() -> Engine<Flow> {
    Engine::new(Flow)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listen_only() {
        let mut s = budget::Sim::new(allowed);
        let id = Flow.identify(&mut s, VID, 0x0066, "2.4G Wireless", true).unwrap();
        assert_eq!(id.model, "Amkette XS Flow");
        assert!(!id.caps.settings && !id.caps.battery);
        assert!(Flow.identify(&mut s, VID, 0x6621, "", true).is_none());
        assert!(Flow.identify(&mut s, VID, 0x0066, "", false).is_none());
        assert!(s.sent.is_empty());
        assert!(!allowed(&Xfer::Output(0xB5, vec![0x66, 0xbc, 0x2f, 0x2c, 0xe0, 0x40, 1])));
    }
}
