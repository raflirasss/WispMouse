// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/kmart/index.ts, src/drivers/kmart/hid.ts, src/inphic/index.ts
//! XCTECH "Kmart" protocol (VID 0x248A, PID 5B2E cable / 5B2F receiver; collection 0xFF00:0x01, feature report 0x0C):
//! Kmart 43499755, Delux M800 Pro, INPHIC IN9. Recognised and shown with battery only: the DPI stages, polling and the rest
//! are write-only on this firmware (nothing can be read back), writes work through the receiver only and a mistaken one
//! can leave the mouse without a left click. The one request sent is the status read, command 0x20.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/kmart/index.ts, src/drivers/kmart/hid.ts, src/inphic/index.ts.
//! See docs/xctech-delux-protocol.md.
//!
//! Never sent: command 0x0F, any write, anything on the cable PID.

use super::budget::{self, detect_caps, gap, Engine, Ident, Link, Proto, Spec, Xfer, MODE_CABLE, MODE_DONGLE};
use super::Caps;
use crate::protocol::{Battery, Settings};

pub const VID: u16 = 0x248A;
const IDS: &[(u16, u16)] = &[(VID, 0x5B2E), (VID, 0x5B2F)];

pub static CAPS: Caps = detect_caps("xctech", "XCTECH", &["Kmart 43499755", "Delux M800 Pro", "INPHIC IN9"], true, IDS);
static C_KMART: Caps = detect_caps("xctech", "XCTECH", &["Kmart 43499755"], true, IDS);
static C_DELUX: Caps = detect_caps("xctech", "XCTECH", &["Delux M800 Pro"], true, IDS);
static C_IN9: Caps = detect_caps("xctech", "XCTECH", &["INPHIC IN9"], true, IDS);

fn allowed(x: &Xfer) -> bool {
    // the status request only: 01 20 00 <seq> then zeros
    matches!(x, Xfer::Feature(0x0C, d) if d.len() == 32 && d[0] == 1 && d[1] == 0x20 && d[2] == 0 && d[4..].iter().all(|&b| b == 0))
}

pub static SPEC: Spec = Spec {
    brand: "XCTECH",
    pages: &[(VID, 0xFF00, Some(1))],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct Xctech {
    seq: u8,
    receiver: bool,
    battery: Option<Battery>,
}

/// The 32-byte status payload, id stripped, or None when the answer does not fit.
fn status(seq: &mut u8, l: &mut dyn Link) -> Option<Vec<u8>> {
    *seq = seq.wrapping_add(1);
    let mut d = vec![0u8; 32];
    d[0] = 1;
    d[1] = 0x20;
    d[3] = *seq;
    l.send(&Xfer::Feature(0x0C, d)).ok()?;
    gap(10);
    let r = l.get_feature(0x0C).ok()?;
    let p = if r.len() >= 33 && r[0] == 0x0C { r[1..].to_vec() } else { r };
    (p.len() >= 21 && p[0] == 1 && p[1] == 0x20 && p[3] == *seq && p[7] == b'M' && (p[4] != 0 || p[5] != 0)).then_some(p)
}

fn tag(p: &[u8]) -> &'static (&'static str, &'static Caps) {
    static D: (&str, &Caps) = ("Delux M800 Pro", &C_DELUX);
    static I: (&str, &Caps) = ("INPHIC IN9", &C_IN9);
    static K: (&str, &Caps) = ("Kmart 43499755", &C_KMART);
    if &p[7..11] == b"M802" {
        &D
    } else if &p[7..12] == b"M9094" {
        &I
    } else {
        &K
    }
}

fn battery_of(p: &[u8], receiver: bool) -> Option<Battery> {
    // a receiver whose mouse sleeps repeats a stale value
    if receiver && !(p[2] == 0 && p[20] == 1) {
        return None;
    }
    let pct = p[17].min(100);
    match p[18] {
        0 | 1 => Some(Battery { percent: Some(pct).filter(|&p| p > 0), charging: p[18] == 1, ..Battery::now() }),
        2 => Some(Battery { percent: Some(100), charging: false, ..Battery::now() }),
        _ => None,
    }
}

impl Proto for Xctech {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        self.receiver = pid == 0x5B2F;
        l.drain().ok()?;
        let p = status(&mut self.seq, l)?;
        self.battery = battery_of(&p, self.receiver);
        let &(name, caps) = tag(&p);
        let (mode, cable) = if self.receiver { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: name.into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, _: &mut dyn Link) -> Result<Settings, String> {
        Err("tidak ada setting yang bisa dibaca".into())
    }

    fn write(&mut self, _: &mut dyn Link, _: &Settings, _: &Settings) -> Result<(), String> {
        Err("hanya dikenali".into())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        match status(&mut self.seq, l) {
            Some(p) => battery_of(&p, self.receiver),
            None => self.battery.clone().map(Battery::old),
        }
    }
}

pub fn xctech() -> Engine<Xctech> {
    Engine::new(Xctech::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn sim(reply: Arc<Mutex<Vec<u8>>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let (a, b) = (reply.clone(), reply);
        s.on_send = Box::new(move |x, _| {
            let mut r = a.lock().unwrap();
            r[4] = x.data()[3]; // echoed sequence (full buffer: id at 0)
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().clone());
        s
    }

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    const KMART: &str = "0c 01 20 00 00 01 10 00 4d 33 36 31 32 01 11 25 36 08 58 00 ff 01 00 91 e4 10 ff ff 00 01 60 03 20";
    const M802: &str = "0c 01 20 00 01 01 10 00 4d 38 30 32 25 01 00 70 25 ff 64 01 ff 01 00 00 00 00 00 00 00 00 00 00 00";
    const IN9: &str = "0c 01 20 00 1b 01 10 00 4d 39 30 39 34 01 00 25 36 ff 49 00 ff 01 00 00 aa ca 62 38 ff c7 67 09 6d";

    #[test]
    fn tells_the_three_models_apart_and_reads_the_battery() {
        for (frame, name, pct) in [(KMART, "Kmart 43499755", 88), (M802, "Delux M800 Pro", 100), (IN9, "INPHIC IN9", 73)] {
            let r = Arc::new(Mutex::new(hex(frame)));
            let mut s = sim(r);
            let mut p = Xctech::default();
            let id = p.identify(&mut s, VID, 0x5B2F, "", true).unwrap();
            assert_eq!(id.model, name);
            assert!(!id.caps.settings && id.caps.battery);
            assert_eq!(p.battery(&mut s).unwrap().percent, Some(pct));
            assert!(s.sent.iter().all(|x| x.data()[1] == 0x20), "only the status request");
        }
        // "M9095" is not an IN9
        let mut m = hex(IN9);
        m[12] = b'5';
        let mut s = sim(Arc::new(Mutex::new(m)));
        assert_eq!(Xctech::default().identify(&mut s, VID, 0x5B2F, "", true).unwrap().model, "Kmart 43499755");
    }

    #[test]
    fn asleep_receiver_shows_no_battery_and_a_wrong_answer_is_refused() {
        let mut m = hex(KMART);
        m[3] = 2;
        m[21] = 0;
        let mut s = sim(Arc::new(Mutex::new(m)));
        let mut p = Xctech::default();
        assert!(p.identify(&mut s, VID, 0x5B2F, "", true).is_some());
        assert!(p.battery(&mut s).is_none());
        let mut m = hex(KMART);
        m[8] = b'X';
        let mut s = sim(Arc::new(Mutex::new(m)));
        assert!(Xctech::default().identify(&mut s, VID, 0x5B2F, "", true).is_none());
        assert!(Xctech::default().identify(&mut s, VID, 0x1234, "", false).is_none());
    }

    #[test]
    fn nothing_but_the_status_request_is_allowed() {
        let mut w = vec![0u8; 32];
        w[0] = 1;
        w[1] = 0x05;
        assert!(!allowed(&Xfer::Feature(0x0C, w.clone())));
        w[1] = 0x0F;
        assert!(!allowed(&Xfer::Feature(0x0C, w.clone())));
        w[1] = 0x20;
        w[5] = 1;
        assert!(!allowed(&Xfer::Feature(0x0C, w)));
    }
}
