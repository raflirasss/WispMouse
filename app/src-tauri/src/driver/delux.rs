// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/delux/index.ts, src/drivers/delux/hid.ts
//! Delux OEM mice on VID 0x1D57 (Xenta / Beken "X11-style" firmware): M800 Mini (FA60 receiver, FA55 cable; product string
//! must say "delux") and the M600 Pro cable (FA71). Recognised by PID and product name only, with NO traffic at all: the
//! state is write-only, a GET of an undeclared report times out for 5 s, and two receiver writes closer than 1 s freeze the link.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/delux/index.ts, src/drivers/delux/hid.ts.
//! See docs/xctech-delux-protocol.md.
//!
//! Overlap: 1D57:FA60 is also the Atlas 3315 dongle (`atlas3315.rs`, told apart there by its device id) and the Attack
//! Shark X11 / M600 Pro receiver ("2.4G Wireless Device"). This driver claims FA60 only when the product string contains
//! the word "delux", so it must come after those drivers in `all()`.

use super::budget::{self, detect_caps, Engine, Ident, Link, Proto, Spec, Xfer, MODE_CABLE, MODE_DONGLE};
use super::Caps;
use crate::protocol::{Battery, Settings};

pub const VID: u16 = 0x1D57;
const IDS: &[(u16, u16)] = &[(VID, 0xFA60), (VID, 0xFA55), (VID, 0xFA71)];

pub static CAPS: Caps = detect_caps("delux", "Delux", &["Delux M800 Mini", "Delux M600 Pro"], false, IDS);

fn allowed(_: &Xfer) -> bool {
    false
}

pub static SPEC: Spec = Spec {
    brand: "Delux",
    pages: &[(VID, 0x000B, None)],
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
pub struct Delux;

fn has_word_delux(name: &str) -> bool {
    name.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == "delux")
}

impl Proto for Delux {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, _: &mut dyn Link, _vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        match pid {
            0xFA60 if has_word_delux(name) => Some(Ident { model: "Delux M800 Mini".into(), caps: &CAPS, known: true, mode: MODE_DONGLE, cable: false }),
            0xFA55 if has_word_delux(name) => Some(Ident { model: "Delux M800 Mini".into(), caps: &CAPS, known: true, mode: MODE_CABLE, cable: true }),
            // the M600 Pro cable has no branded string; its PID is its own
            0xFA71 => Some(Ident { model: "Delux M600 Pro".into(), caps: &CAPS, known: true, mode: MODE_CABLE, cable: true }),
            _ => None,
        }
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

pub fn delux() -> Engine<Delux> {
    Engine::new(Delux)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_by_pid_and_name_and_sends_nothing() {
        let mut s = budget::Sim::new(allowed);
        let mut p = Delux;
        assert!(p.identify(&mut s, VID, 0xFA60, "Delux M800 Mini", true).is_some());
        assert!(p.identify(&mut s, VID, 0xFA60, "2.4G Wireless Device", true).is_none(), "the Attack Shark / Atlas receiver");
        assert!(p.identify(&mut s, VID, 0xFA60, "Deluxe Thing", true).is_none());
        assert!(p.identify(&mut s, VID, 0xFA55, "Delux", true).unwrap().cable);
        assert!(p.identify(&mut s, VID, 0xFA71, "USB Gaming Mouse", true).is_some());
        assert!(p.identify(&mut s, VID, 0xFA61, "Delux", true).is_none(), "FA61 is not a Delux id here");
        assert!(p.identify(&mut s, VID, 0xFA71, "", false).is_none());
        assert!(s.sent.is_empty());
        assert!(!allowed(&Xfer::Feature(0xA0, vec![0; 7])));
    }
}
