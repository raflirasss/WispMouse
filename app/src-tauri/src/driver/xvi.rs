// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/pwnage/index.ts, src/drivers/pwnage/hid.ts, src/lamzu/index.ts, src/compx/codec.ts, src/drivers/lamzu/hid.ts (with its fix 3239548)
//! The Compx "XVI" protocol: Pwnage (VID 0x3662) and Lamzu's 0x373E / 0x37B0 mice (also the CRDRAKO, Attack Shark,
//! Vancer, Unius and RAWM mice sold on those ids). 64-byte feature reports on report id 0:
//! `[00, 00, target, length, page, command, args...]`; a reply starts with 0xA1 and echoes page and command. A receiver
//! may hand the request back first (status 0x00): the answer is waited for. See docs/xvi-protocol.md.
//!
//! Wispmouse sends only: firmware, battery and active-profile queries, polling, DPI stages, active stage, angle snap,
//! lift-off, motion sync, ripple, sleep and debounce (get and set). Never pairing, receiver LEDs, buttons, magnetic
//! switches; 8000 Hz goes only to the Vancer and Unius 2.4 GHz receivers; the stage count and the active profile are not changed.

use std::collections::BTreeMap;
use std::sync::Mutex;

use super::budget::{gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::compx::DEB_KEEP;
use super::{Caps, Extra, Limits, Onboard};
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID_PWNAGE: u16 = 0x3662;
pub const VID_LAMZU: u16 = 0x373E;
pub const VID_INCA: u16 = 0x37B0;
const LEN: usize = 64;

const P_DEVICE: u8 = 0x00;
const P_PROFILE: u8 = 0x01;
const T_DONGLE: u8 = 0x00;
const T_MOUSE: u8 = 0x02;

const GET: u8 = 0x80;
// device page
const FIRMWARE: u8 = 0x81;
const BATTERY: u8 = 0x83;
const PROFILE: u8 = 0x85;
const PWN_FIRMWARE: u8 = 0x01;
const SLEEP: u8 = 0x07;
const DEBOUNCE: u8 = 0x08;
// profile page
const POLLING: u8 = 0x00;
const STAGES_CMD: u8 = 0x01;
const ACTIVE: u8 = 0x02;
const ANGLE: u8 = 0x04;
const LOD: u8 = 0x08;
const MOTION: u8 = 0x09;
const RIPPLE: u8 = 0x0A;

/// Hz -> polling code (0x10 also reads as 1000).
const POLL: [(u16, u8); 7] = [(8000, 0x80), (125, 0x08), (250, 0x04), (500, 0x02), (1000, 0x01), (2000, 0x20), (4000, 0x40)];

// ---------- products ----------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flavor {
    Pwnage,
    Lamzu,
}

#[derive(Clone, Copy, Debug)]
struct Product {
    vid: u16,
    pid: u16,
    name: &'static str,
    cable: bool,
    rates: &'static [u16],
    max_dpi: u16,
    stages: u8,
    /// Vancer's 3395: 1 and 2 mm only, and sleep in whole minutes.
    vancer: bool,
    two_lod: bool,
}

const R1K: &[u16] = &[125, 250, 500, 1000];
const R4K: &[u16] = &[125, 250, 500, 1000, 2000, 4000];
const RV_WIRED: &[u16] = &[500, 1000];
/// Vancer and Unius receivers: 0x80 (8000 Hz) was seen on a Vancer Medium 3950; the makers' code has it for all three.
const RV_8K: &[u16] = &[500, 1000, 2000, 4000, 8000];
const RV_NEED_DONGLE: &[u16] = &[2000, 4000, 8000];

impl Product {
    fn wired_v(&self) -> bool {
        self.rates == RV_WIRED
    }
    /// What the mouse does at best, for the caps; `rates` is what this link does.
    fn best_rates(&self) -> &'static [u16] {
        if self.wired_v() { RV_8K } else { self.rates }
    }
}

const fn p(vid: u16, pid: u16, name: &'static str, cable: bool, rates: &'static [u16]) -> Product {
    Product { vid, pid, name, cable, rates, max_dpi: 30000, stages: 6, vancer: false, two_lod: false }
}
const fn dpi(mut x: Product, max: u16) -> Product {
    x.max_dpi = max;
    x
}
const fn five(mut x: Product) -> Product {
    x.stages = 5;
    x
}
const fn vancer(pid: u16, name: &'static str, cable: bool, two_lod: bool, max: u16) -> Product {
    let mut x = dpi(five(p(VID_LAMZU, pid, name, cable, if cable { RV_WIRED } else { RV_8K })), max);
    x.vancer = true;
    x.two_lod = two_lod;
    x
}
const fn l(pid: u16, name: &'static str, cable: bool, rates: &'static [u16]) -> Product {
    p(VID_LAMZU, pid, name, cable, rates)
}
const fn i(pid: u16, name: &'static str, cable: bool, rates: &'static [u16]) -> Product {
    p(VID_INCA, pid, name, cable, rates)
}
const fn pw(pid: u16, name: &'static str, cable: bool) -> Product {
    p(VID_PWNAGE, pid, name, cable, R4K)
}

const PRODUCTS: &[Product] = &[
    pw(0x2001, "Pwnage StormBreaker V2", true),
    pw(0x2002, "Pwnage StormBreaker V2", false),
    pw(0x2003, "Pwnage StormBreaker Max CF", true),
    pw(0x2004, "Pwnage StormBreaker Max CF", false),
    pw(0x2005, "Pwnage Trinity CF", true),
    pw(0x2006, "Pwnage Trinity CF", false),
    dpi(l(0x0098, "RAWM Leviathan V4 GT", true, R4K), 45000),
    dpi(l(0x0099, "RAWM Leviathan V4 GT", false, R4K), 45000),
    l(0x0016, "Lamzu Maya X V2", false, R4K),
    l(0x001C, "Lamzu Maya X", true, R1K),
    l(0x001D, "Lamzu Maya X", false, R1K),
    l(0x001E, "Lamzu Maya X", false, R4K),
    l(0x006A, "CRDRAKO KO-ONE", true, R4K),
    l(0x006B, "CRDRAKO KO-ONE", false, R4K),
    dpi(l(0x0046, "Attack Shark R5 Ultra", true, R1K), 42000),
    dpi(l(0x0047, "Attack Shark R5 Ultra", false, R4K), 42000),
    dpi(l(0x0021, "Attack Shark R6", true, R1K), 42000),
    dpi(l(0x0022, "Attack Shark R6", false, R4K), 42000),
    dpi(l(0x003A, "Attack Shark R8", true, R1K), 42000),
    dpi(l(0x003B, "Attack Shark R8", false, R4K), 42000),
    vancer(0x0066, "Vancer Akitsu Medium 3950", true, false, 30000),
    vancer(0x0067, "Vancer Akitsu Medium 3950", false, false, 30000),
    vancer(0x0009, "Vancer Akitsu 3395", true, true, 26000),
    vancer(0x000A, "Vancer Akitsu 3395", false, true, 26000),
    dpi(five(l(0x003C, "Unius Black Lotus", true, RV_WIRED)), 26000),
    dpi(five(l(0x003D, "Unius Black Lotus", false, RV_8K)), 26000),
    i(0x0001, "Lamzu Aurora 8K Receiver", false, R4K),
    i(0x0003, "Lamzu Aurora 1K Receiver", false, R1K),
    i(0x0005, "Lamzu Tachi", true, R1K),
    i(0x0007, "Lamzu Paro Aurora", true, R1K),
    i(0x0009, "Lamzu Inca 8K", true, R1K),
    i(0x000B, "Lamzu Tachi", false, R1K),
    i(0x000C, "Lamzu Tachi", false, R4K),
    i(0x000D, "Lamzu Paro Aurora", false, R1K),
    i(0x000E, "Lamzu Paro Aurora", false, R4K),
    i(0x000F, "Lamzu Inca 8K", false, R1K),
    i(0x0010, "Lamzu Inca 8K", false, R4K),
    i(0x0011, "Lamzu Maya", true, R1K),
    i(0x0013, "Lamzu Maya", false, R1K),
    i(0x0015, "Lamzu Maya", false, R4K),
    i(0x0017, "Lamzu Thorn", true, R1K),
    i(0x0019, "Lamzu Thorn", false, R1K),
    i(0x001B, "Lamzu Thorn", false, R4K),
    i(0x001C, "Lamzu Tachi Lite", true, R1K),
    i(0x001E, "Lamzu Tachi Lite", false, R4K),
    i(0x001F, "Lamzu Maya X V2", true, R1K),
    i(0x0021, "Lamzu Thorn V2", true, R1K),
    i(0x0023, "Lamzu Thorn V2", false, R4K),
    i(0x0025, "Lamzu Atlantis OG Champion", true, R1K),
    i(0x0027, "Lamzu Atlantis OG Champion", false, R4K),
    i(0x0028, "Lamzu Atlantis Mini", true, R1K),
    i(0x002A, "Lamzu Atlantis Mini", false, R4K),
    i(0x002B, "Lamzu Atlantis Mini", false, R1K),
    i(0x002C, "Lamzu Maya M", true, R4K),
    dpi(i(0x002E, "Lamzu Maya M / Thorn V2 8K Receiver", false, R4K), 50000),
    dpi(i(0x0030, "Lamzu Thorn V2 (54H20)", true, R4K), 50000),
    dpi(i(0x0032, "Lamzu Thorn V2 (54H20)", false, R4K), 50000),
    i(0x0034, "Lamzu DM198", true, R4K),
    dpi(i(0x0036, "Lamzu Aurora 8K Receiver (54H20)", false, R4K), 50000),
    i(0x0038, "Lamzu DM198 OP", true, R4K),
    i(0x003A, "Lamzu Maya X (54H20)", true, R4K),
    i(0x003B, "Lamzu Maya X (54H20)", false, R4K),
    i(0x003C, "Lamzu Maya (54H20)", true, R4K),
    i(0x003E, "Lamzu Atlantis Mini (54H20)", true, R4K),
    i(0x003F, "Lamzu Atlantis Mini (54H20)", false, R4K),
    dpi(i(0x0040, "Lamzu Thorn V2 3955", true, R4K), 50000),
    dpi(i(0x0042, "Lamzu Orcus", true, R4K), 50000),
    dpi(i(0x0044, "Lamzu Maya X (LM20)", true, R4K), 50000),
    dpi(i(0x0046, "Lamzu Mini (LM20)", true, R4K), 50000),
    dpi(i(0x0048, "Lamzu Aurora 8K Receiver (LM20)", false, R4K), 50000),
    dpi(i(0x0050, "Lamzu Maya (LM20)", true, R4K), 50000),
    dpi(i(0x0052, "Lamzu Maya M (LM20)", true, R4K), 50000),
    dpi(i(0x0054, "Lamzu Mini (LM20)", false, R4K), 50000),
    dpi(i(0x0056, "Lamzu Orcus V2 (LM20)", true, R4K), 50000),
    dpi(i(0x0058, "Lamzu LX11 (LM20)", true, R4K), 50000),
    dpi(i(0x005A, "Lamzu Inca V2 (LM20)", true, R4K), 50000),
];

fn flavor_of(vid: u16) -> Flavor {
    if vid == VID_PWNAGE { Flavor::Pwnage } else { Flavor::Lamzu }
}

const fn ids<const N: usize>(pwnage: bool) -> [(u16, u16); N] {
    let mut out = [(0, 0); N];
    let (mut i, mut n) = (0, 0);
    while i < PRODUCTS.len() {
        if (PRODUCTS[i].vid == VID_PWNAGE) == pwnage {
            out[n] = (PRODUCTS[i].vid, PRODUCTS[i].pid);
            n += 1;
        }
        i += 1;
    }
    out
}
const N_PWNAGE: usize = 6;
const IDS_PWNAGE: [(u16, u16); N_PWNAGE] = ids::<N_PWNAGE>(true);
const IDS_LAMZU: [(u16, u16); 70] = ids::<70>(false);

// ---------- settings and caps ----------

const ON_OFF: &[(u16, &str)] = &[(0, "Mati"), (1, "Nyala")];
const X_MOTION: Extra = Extra { key: "motion_sync", label: "Motion sync", options: ON_OFF };
const X_ANGLE: Extra = Extra { key: "angle_snap", label: "Angle snapping", options: ON_OFF };
const X_RIPPLE: Extra = Extra { key: "ripple", label: "Ripple control", options: ON_OFF };
const PWN_LOD: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(0, "Rendah"), (1, "Sedang"), (2, "Tinggi")] };
const LZ_LOD: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(0x87, "0.7 mm"), (1, "1 mm"), (2, "2 mm")] };
const LZ_LOD2: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(1, "1 mm"), (2, "2 mm")] };
const PWN_SLEEP: Extra = Extra { key: "sleep", label: "Waktu tidur", options: &[(30, "30 detik"), (60, "1 menit"), (120, "2 menit"), (180, "3 menit"), (300, "5 menit"), (600, "10 menit")] };
const LZ_SLEEP: Extra = Extra { key: "sleep", label: "Waktu tidur", options: &[(10, "10 detik"), (30, "30 detik"), (60, "1 menit"), (300, "5 menit"), (600, "10 menit"), (1800, "30 menit")] };
const VC_SLEEP: Extra = Extra { key: "sleep", label: "Waktu tidur", options: &[(60, "1 menit"), (120, "2 menit"), (300, "5 menit"), (600, "10 menit"), (900, "15 menit"), (1800, "30 menit")] };
const X_PWNAGE: &[Extra] = &[PWN_LOD, X_MOTION, X_ANGLE, X_RIPPLE, PWN_SLEEP];
const X_LAMZU: &[Extra] = &[LZ_LOD, X_MOTION, X_ANGLE, X_RIPPLE, LZ_SLEEP];
const X_VANCER: &[Extra] = &[LZ_LOD, X_MOTION, X_ANGLE, X_RIPPLE, VC_SLEEP];
const X_VANCER2: &[Extra] = &[LZ_LOD2, X_MOTION, X_ANGLE, X_RIPPLE, VC_SLEEP];

/// (extra key, command on the profile page) of the one-byte settings.
const FLAGS: [(&str, u8); 4] = [("lod", LOD), ("motion_sync", MOTION), ("angle_snap", ANGLE), ("ripple", RIPPLE)];

fn extras_of(x: &Product) -> &'static [Extra] {
    match (flavor_of(x.vid), x.vancer, x.two_lod) {
        (Flavor::Pwnage, ..) => X_PWNAGE,
        (_, true, true) => X_VANCER2,
        (_, true, false) => X_VANCER,
        _ => X_LAMZU,
    }
}

fn debounce_max(f: Flavor) -> u8 {
    if f == Flavor::Pwnage { 30 } else { 15 }
}

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], rates: &'static [u16], max_dpi: u16, stages: u8, debounce: u8, extras: &'static [Extra], usb_ids: &'static [(u16, u16)]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max: max_dpi,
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
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

static C_PWNAGE: Caps = caps("pwnage", "Pwnage", &["Pwnage StormBreaker V2", "Pwnage StormBreaker Max CF", "Pwnage Trinity CF"], R4K, 30000, 6, 30, X_PWNAGE, &IDS_PWNAGE);
static C_LAMZU: Caps = caps(
    "lamzu",
    "Lamzu",
    &["Lamzu Maya", "Lamzu Maya X", "Lamzu Thorn", "Lamzu Atlantis", "Lamzu Inca", "Lamzu Tachi", "CRDRAKO KO-ONE", "Attack Shark R5 Ultra / R6 / R8", "Vancer Akitsu", "Unius Black Lotus", "RAWM Leviathan V4 GT"],
    R4K,
    30000,
    6,
    15,
    X_LAMZU,
    &IDS_LAMZU,
);
/// A mouse on Lamzu's own vendor id 0x37B0 that is not listed: the settings every listed one shares.
static C_LAMZU_BASIC: Caps = Caps {
    onboard: Onboard { dpi_readonly: true, ..super::NO_ONBOARD },
    ..caps("lamzu-basic", "Lamzu (model belum dikenal)", &[], R1K, 26000, 6, 15, &[LZ_LOD2], &[])
};

/// The caps of one product (made once, then reused).
fn caps_of(x: &Product) -> &'static Caps {
    static MADE: Mutex<Vec<&'static Caps>> = Mutex::new(Vec::new());
    let base: &'static Caps = if x.vid == VID_PWNAGE { &C_PWNAGE } else { &C_LAMZU };
    let want = caps(base.id, base.name, base.models, x.best_rates(), x.max_dpi, x.stages, debounce_max(flavor_of(x.vid)), extras_of(x), base.usb_ids);
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    let same = |a: &&&Caps| a.id == want.id && a.rates_hz == want.rates_hz && a.dpi_max == want.dpi_max && a.max_stages == want.max_stages && a.extras == want.extras;
    if let Some(a) = made.iter().find(same) {
        return a;
    }
    let a: &'static Caps = Box::leak(Box::new(want));
    made.push(a);
    a
}

// ---------- frames ----------

fn frame(target: u8, page: u8, cmd: u8, len: u8, args: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; LEN];
    f[2..6].copy_from_slice(&[target, len, page, cmd]);
    f[6..6 + args.len()].copy_from_slice(args);
    f
}

/// Both products' rules for what may be sent.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Feature(0, d) = x else { return false };
    if d.len() != LEN || d[..2] != [0, 0] || !matches!(d[2], T_DONGLE | T_MOUSE) {
        return false;
    }
    let (len, page, cmd) = (d[3] as usize, d[4], d[5]);
    let a = &d[6..];
    let zero = |from: usize| a[from..].iter().all(|&b| b == 0);
    let profile_ok = (1..=5).contains(&a[0]);
    match (page, cmd) {
        (P_DEVICE, FIRMWARE) => len == 0x10 && zero(0),
        (P_DEVICE, PWN_FIRMWARE) => len == 6 && zero(0),
        (P_DEVICE, BATTERY) => len == 2 && zero(0),
        (P_DEVICE, PROFILE) => len == 1 && zero(0),
        (P_DEVICE, c) if c == SLEEP | GET => len == 3 && profile_ok && zero(1),
        (P_DEVICE, c) if c == DEBOUNCE | GET => len == 2 && profile_ok && zero(1),
        (P_DEVICE, SLEEP) => len == 3 && profile_ok && (10..=1800).contains(&u16::from_be_bytes([a[1], a[2]])) && zero(3),
        (P_DEVICE, DEBOUNCE) => matches!(len, 2 | 3) && profile_ok && a[1] <= 30 && zero(2),
        (P_PROFILE, c) if c == STAGES_CMD | GET => matches!(len, 2 | 0x0A) && profile_ok && a[1] <= 6 && zero(2),
        (P_PROFILE, c) if c & GET != 0 => matches!(c & !GET, POLLING | ACTIVE | ANGLE | LOD | MOTION | RIPPLE) && len == 2 && profile_ok && zero(1),
        (P_PROFILE, POLLING) => len == 2 && profile_ok && POLL.iter().any(|r| r.1 == a[1]) && zero(2),
        (P_PROFILE, STAGES_CMD) => {
            let n = a[1] as usize;
            profile_ok
                && (1..=6).contains(&n)
                && len == 2 + n * 4
                && a[2..2 + n * 4].chunks(2).all(|w| (50..=50000).contains(&u16::from_be_bytes([w[0], w[1]])))
                && zero(2 + n * 4)
        }
        (P_PROFILE, ACTIVE) => len == 2 && profile_ok && (1..=6).contains(&a[1]) && zero(2),
        (P_PROFILE, LOD) => len == 2 && profile_ok && matches!(a[1], 0 | 1 | 2 | 0x87) && zero(2),
        (P_PROFILE, ANGLE | MOTION | RIPPLE) => len == 2 && profile_ok && a[1] <= 1 && zero(2),
        _ => false,
    }
}

#[derive(Default)]
pub struct Xvi {
    pwnage: bool,
    /// Product of the open mouse (None = an unlisted Lamzu).
    product: Option<Product>,
    /// Report target of the mouse: 0 on the CRDRAKO's cable, else 2.
    target: u8,
    /// Onboard profile the mouse runs; settings are read and written there.
    profile: u8,
}

impl Xvi {
    fn flavor(&self) -> Flavor {
        if self.pwnage { Flavor::Pwnage } else { Flavor::Lamzu }
    }

    fn extras(&self) -> &'static [Extra] {
        self.product.as_ref().map_or(C_LAMZU_BASIC.extras, extras_of)
    }

    fn rates(&self) -> &'static [u16] {
        self.product.map_or(R1K, |p| p.best_rates())
    }

    /// Sends the request and polls feature report 0 until the mouse echoes it. Returns the reply without the report id.
    fn ask(&self, l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
        let (page, cmd) = (req[4], req[5]);
        let x = Xfer::Feature(0, req);
        let pwnage = self.flavor() == Flavor::Pwnage;
        for _ in 0..3 {
            l.send(&x)?;
            for n in 0..14 {
                gap(if n < 3 { 30 } else { 100 });
                let r = l.get_feature(0)?;
                let r = r.get(1..).unwrap_or_default();
                if r.len() < LEN {
                    continue;
                }
                match r[0] {
                    0xA1 if r[4] == page && r[5] == cmd => return Ok(r.to_vec()),
                    0xA2 => return Err("setting ini tidak didukung mouse".into()),
                    0x02 if pwnage => return Err("mouse tidur atau di luar jangkauan, gerakkan lalu coba lagi".into()),
                    // request handed back, pending, busy or an older answer: wait
                    0x00 | 0xA0 | 0xA1 | 0xA3 => {}
                    _ => break,
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn get(&self, l: &mut dyn Link, page: u8, cmd: u8) -> Result<Vec<u8>, String> {
        let len = if page == P_DEVICE && cmd == SLEEP { 3 } else { 2 };
        self.ask(l, frame(self.target, page, cmd | GET, len, &[self.profile]))
    }

    fn set(&self, l: &mut dyn Link, page: u8, cmd: u8, values: &[u8]) -> Result<(), String> {
        let mut args = vec![self.profile];
        args.extend_from_slice(values);
        self.ask(l, frame(self.target, page, cmd, args.len() as u8, &args)).map(|_| ())
    }

    /// (x, y) of each stage.
    fn stages(&self, l: &mut dyn Link) -> Result<Vec<(u16, u16)>, String> {
        let max = self.product.map_or(6, |p| p.stages);
        let req = match self.flavor() {
            Flavor::Pwnage => frame(self.target, P_PROFILE, STAGES_CMD | GET, 2, &[self.profile]),
            Flavor::Lamzu => frame(self.target, P_PROFILE, STAGES_CMD | GET, 0x0A, &[self.profile, max]),
        };
        let r = self.ask(l, req)?;
        let n = r[7] as usize;
        if n == 0 {
            return Err("mouse tidak melaporkan stage DPI".into());
        }
        if n > max as usize {
            return Err(format!("mouse melaporkan {n} stage DPI, lebih dari {max} yang dikenal"));
        }
        let word = |i: usize| u16::from_be_bytes([r[i], r[i + 1]]);
        Ok((0..n).map(|i| (word(8 + i * 4), word(10 + i * 4))).collect())
    }

    /// The running onboard profile (Lamzu); Pwnage settings always go to profile 1.
    fn refresh_profile(&mut self, l: &mut dyn Link) {
        self.profile = 1;
        if self.flavor() == Flavor::Lamzu {
            if let Ok(r) = self.ask(l, frame(self.target, P_DEVICE, PROFILE, 1, &[])) {
                self.profile = r[6].clamp(1, 5);
            }
        }
    }
}

fn path_ok(c: &hid::Collection, _: bool) -> bool {
    c.feature_len == LEN as u16 + 1
}

/// The source picks the collection by its report, not its page: vendor pages seen on these mice are tried.
static SPEC_PWNAGE: Spec = Spec {
    brand: "Pwnage",
    pages: &[(VID_PWNAGE, 0xFF00, None), (VID_PWNAGE, 0xFF01, None), (VID_PWNAGE, 0xFF02, None), (VID_PWNAGE, 0xFFFF, None)],
    caps: &C_PWNAGE,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok,
};
static SPEC_LAMZU: Spec = Spec {
    brand: "Lamzu",
    pages: &[
        (VID_INCA, 0xFFFF, Some(0)),
        (VID_LAMZU, 0xFFFF, Some(0)),
        (VID_LAMZU, 0xFF00, None),
        (VID_LAMZU, 0xFF01, None),
        (VID_LAMZU, 0xFF02, None),
    ],
    caps: &C_LAMZU,
    basic: Some(&C_LAMZU_BASIC),
    family: &[(VID_INCA, 0xFFFF)],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok,
};

pub fn pwnage() -> Engine<Xvi> {
    Engine::new(Xvi { pwnage: true, ..Xvi::default() })
}

pub fn lamzu() -> Engine<Xvi> {
    Engine::new(Xvi::default())
}

impl Proto for Xvi {
    fn spec(&self) -> &'static Spec {
        if self.pwnage { &SPEC_PWNAGE } else { &SPEC_LAMZU }
    }

    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        self.product = PRODUCTS.iter().find(|p| p.vid == vid && p.pid == pid).copied();
        if self.product.is_none() && (listed || vid != VID_INCA) {
            return None;
        }
        self.target = if vid == VID_LAMZU && pid == 0x006A { T_DONGLE } else { T_MOUSE };
        self.refresh_profile(l);
        // read only: the DPI stages must come back with the echo
        self.stages(l).ok()?;
        let (model, caps, cable) = match self.product {
            Some(p) => (p.name.to_string(), caps_of(&p), p.cable),
            None => ("Lamzu (model belum dikenal)".to_string(), &C_LAMZU_BASIC, false),
        };
        Some(Ident { model, caps, known: self.product.is_some(), mode: if cable { MODE_CABLE } else { MODE_DONGLE }, cable })
    }

    fn limits(&self) -> Option<Limits> {
        let p = self.product?;
        Some(Limits { rates_hz: Some(p.rates.to_vec()), rates_need_dongle: p.wired_v().then(|| RV_NEED_DONGLE.to_vec()), ..Default::default() })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        self.refresh_profile(l);
        let st = self.stages(l)?;
        let active = self.get(l, P_PROFILE, ACTIVE)?[7].clamp(1, st.len() as u8);
        let mut dpi = [0u16; STAGES];
        for (d, s) in dpi.iter_mut().zip(&st) {
            *d = s.0;
        }
        let code = self.get(l, P_PROFILE, POLLING)?[7];
        let code = if code == 0x10 { 0x01 } else { code };
        let hz = POLL.iter().find(|p| p.1 == code).map(|p| p.0);
        let rate_idx = hz.and_then(|h| self.rates().iter().position(|&r| r == h)).map_or(KEEP, |i| i as u8 + 1);
        let shown = self.extras();
        let mut extras = BTreeMap::new();
        let mut put = |key: &str, v: u16| {
            if shown.iter().any(|x| x.key == key && x.options.iter().any(|o| o.0 == v)) {
                extras.insert(key.to_string(), v);
            }
        };
        // optional settings: one the mouse does not answer is not shown
        for (key, cmd) in FLAGS {
            if shown.iter().any(|x| x.key == key) {
                if let Ok(r) = self.get(l, P_PROFILE, cmd) {
                    put(key, r[7] as u16);
                }
            }
        }
        if shown.iter().any(|x| x.key == "sleep") {
            if let Ok(r) = self.get(l, P_DEVICE, SLEEP) {
                put("sleep", u16::from_be_bytes([r[7], r[8]]));
            }
        }
        let debounce_ms = self.get(l, P_DEVICE, DEBOUNCE).map_or(DEB_KEEP, |r| r[7]);
        Ok(Settings { rate_idx, dpi_count: st.len() as u8, active_stage: active, dpi, scroll_reversed: false, debounce_ms, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let count = new.dpi_count as usize;
        if self.product.is_none() && new.dpi[..count] != cur.dpi[..count] {
            return Err("DPI model ini hanya bisa dibaca".into());
        }
        if new.dpi_count != cur.dpi_count {
            return Err("jumlah stage DPI tidak bisa diubah di mouse ini".into());
        }
        let n = new.dpi_count as usize;
        if new.dpi[..n] != cur.dpi[..n] {
            let st = self.stages(l)?;
            if st.len() != n {
                return Err("jumlah stage DPI mouse berubah, baca ulang".into());
            }
            let mut values = vec![n as u8];
            for (i, (x, y)) in st.into_iter().enumerate() {
                // a stage whose X and Y differ keeps its own Y
                let (x, y) = if new.dpi[i] == cur.dpi[i] { (x, y) } else { (new.dpi[i], if x == y { new.dpi[i] } else { y }) };
                values.extend_from_slice(&x.to_be_bytes());
                values.extend_from_slice(&y.to_be_bytes());
            }
            self.set(l, P_PROFILE, STAGES_CMD, &values)?;
        }
        if new.active_stage != cur.active_stage {
            self.set(l, P_PROFILE, ACTIVE, &[new.active_stage])?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = *self.rates().get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
            if self.product.is_some_and(|p| !p.rates.contains(&hz)) {
                return Err("polling ini butuh receiver 2.4 GHz mouse ini".into());
            }
            let code = POLL.iter().find(|p| p.0 == hz).ok_or("polling rate tidak valid")?.1;
            self.set(l, P_PROFILE, POLLING, &[code])?;
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            self.set(l, P_DEVICE, DEBOUNCE, &[new.debounce_ms])?;
        }
        for (key, &v) in &new.extras {
            if cur.extras.get(key) == Some(&v) {
                continue;
            }
            if let Some(&(_, cmd)) = FLAGS.iter().find(|f| f.0 == key) {
                self.set(l, P_PROFILE, cmd, &[v as u8])?;
            } else if key == "sleep" {
                self.set(l, P_DEVICE, SLEEP, &v.to_be_bytes())?;
            }
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        let r = self.ask(l, frame(self.target, P_DEVICE, BATTERY, 2, &[])).ok()?;
        Some(Battery { percent: (r[7] <= 100).then_some(r[7]), charging: r[6] == 1, ..Battery::now() })
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let v = match self.flavor() {
            Flavor::Pwnage => {
                let r = self.ask(l, frame(self.target, P_DEVICE, PWN_FIRMWARE, 6, &[])).ok()?;
                format!("{}.{}.{}.{}", r[6], r[7], r[8], r[9])
            }
            Flavor::Lamzu => {
                let r = self.ask(l, frame(self.target, P_DEVICE, FIRMWARE, 0x10, &[])).ok()?;
                format!("{}.{}", r[8], r[9])
            }
        };
        let max_dpi = self.product.map_or(C_LAMZU_BASIC.dpi_max, |p| p.max_dpi);
        Some(Firmware { name: String::new(), receiver: String::new(), mouse: v, model: String::new(), max_dpi })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::{assert_basic, testkit, Sim};
    use crate::driver::Driver;
    use std::sync::Arc;

    #[derive(Default)]
    struct Mouse {
        stages: Vec<u8>,
        /// (page, set command) -> value bytes
        values: std::collections::HashMap<(u8, u8), Vec<u8>>,
        reply: Vec<u8>,
        echo_first: bool,
        echoed: bool,
        no_debounce: bool,
        deaf: Option<u8>,
    }

    /// Answers gets from what was set; 4 stages of 400..3200 and 1000 Hz to start.
    fn mouse(echo_first: bool) -> (Sim, Arc<Mutex<Mouse>>) {
        let mut m = Mouse { echo_first, ..Mouse::default() };
        m.stages = vec![4];
        for d in [400u16, 800, 1600, 3200] {
            m.stages.extend([d.to_be_bytes(), d.to_be_bytes()].concat());
        }
        for (k, v) in [((1, ACTIVE), vec![2]), ((1, POLLING), vec![1]), ((1, LOD), vec![1]), ((0, SLEEP), vec![0, 60]), ((0, DEBOUNCE), vec![4])] {
            m.values.insert(k, v);
        }
        let mem = Arc::new(Mutex::new(m));
        let (a, b) = (mem.clone(), mem.clone());
        let mut sim = Sim::new(allowed);
        sim.on_send = Box::new(move |x, _| {
            let d = x.data();
            let (page, cmd, args) = (d[4], d[5], &d[6..]);
            let mut m = a.lock().unwrap();
            let mut r = vec![0u8; LEN];
            (r[0], r[4], r[5], r[6]) = (0xA1, page, cmd, args[0]);
            if page == 0 && cmd == BATTERY {
                (r[6], r[7]) = (0, 55);
            } else if page == 0 && cmd == PROFILE {
                r[6] = 2;
            } else if page == 0 && (cmd == FIRMWARE || cmd == PWN_FIRMWARE) {
                r[6..10].copy_from_slice(&[1, 2, 3, 4]);
            } else if page == 1 && cmd == STAGES_CMD | GET {
                r[7..7 + m.stages.len()].copy_from_slice(&m.stages);
            } else if cmd & GET != 0 {
                if let Some(v) = m.values.get(&(page, cmd & !GET)) {
                    r[7..7 + v.len()].copy_from_slice(v);
                }
            } else if page == 1 && cmd == STAGES_CMD {
                m.stages = args[1..2 + args[1] as usize * 4].to_vec();
            } else if page == 1 && m.deaf == Some(cmd) {
            } else {
                let n = if (page, cmd) == (0, SLEEP) { 2 } else { 1 };
                m.values.insert((page, cmd), args[1..1 + n].to_vec());
            }
            if m.no_debounce && cmd == DEBOUNCE | GET {
                r[0] = 0xA2;
            }
            m.echoed = false;
            m.reply = [vec![0u8], r].concat();
        });
        sim.on_get = Box::new(move |_| {
            let mut m = b.lock().unwrap();
            if m.echo_first && !m.echoed {
                // the receiver hands the request back: status 0x00
                m.echoed = true;
                let mut r = m.reply.clone();
                r[1] = 0;
                return r;
            }
            m.reply.clone()
        });
        (sim, mem)
    }

    fn open(mut e: Engine<Xvi>, vid: u16, pid: u16, echo_first: bool) -> (Engine<Xvi>, Arc<Mutex<Mouse>>, Ident) {
        let (mut sim, mem) = mouse(echo_first);
        let listed = e.proto.spec().caps.usb_ids.contains(&(vid, pid));
        let id = e.proto.identify(&mut sim, vid, pid, "", listed).expect("identified");
        e.set_ident(id.clone());
        e.sim = Some(sim);
        (e, mem, id)
    }

    #[test]
    fn frames_match_the_source_and_refuse_the_rest() {
        // pwnageSetPollingRequest(1000): [0, 0, 02, 02, 01, 00, 01, 01]
        assert_eq!(frame(T_MOUSE, P_PROFILE, POLLING, 2, &[1, 1])[..8], [0, 0, 2, 2, 1, 0, 1, 1]);
        for bad in [frame(2, 1, POLLING, 2, &[1, 0x03]), frame(1, 0, 0x8B, 6, &[2]), frame(0, 2, 0x04, 2, &[1, 1]), frame(2, 0, 0x09, 2, &[1])] {
            assert!(!allowed(&Xfer::Feature(0, bad)));
        }
        assert_eq!(PRODUCTS.len(), IDS_PWNAGE.len() + IDS_LAMZU.len());
        assert!(IDS_LAMZU.iter().all(|id| id.0 == VID_LAMZU || id.0 == VID_INCA));
    }

    #[test]
    fn reads_and_writes_a_pwnage() {
        let (mut e, mem, id) = open(pwnage(), VID_PWNAGE, 0x2004, false);
        assert_eq!((id.model.as_str(), id.cable), ("Pwnage StormBreaker Max CF", false));
        let (cx, state) = testkit::ctx();
        e.read_all(&cx);
        let s = state.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, &s.dpi[..4]), (4, 4, 2, &[400, 800, 1600, 3200][..]));
        assert_eq!((s.debounce_ms, s.extras["sleep"], s.extras["lod"]), (4, 60, 1));
        assert_eq!(e.read_battery(&cx), Some(Battery { percent: Some(55), charging: false, ..Battery::now() }));
        let mut new = s.clone();
        new.dpi[1] = 900;
        new.rate_idx = 6;
        new.extras.insert("sleep".into(), 300);
        e.apply_settings(&cx, new).unwrap();
        let m = mem.lock().unwrap();
        assert_eq!(u16::from_be_bytes([m.stages[5], m.stages[6]]), 900);
        assert_eq!(m.values[&(1, POLLING)], [0x40]);
        assert_eq!(m.values[&(0, SLEEP)], 300u16.to_be_bytes());
    }

    #[test]
    fn eight_k_on_the_vancer_and_unius_receivers_only() {
        for (vid, pid, ok) in [(VID_LAMZU, 0x0067, true), (VID_LAMZU, 0x000A, true), (VID_LAMZU, 0x003D, true), (VID_LAMZU, 0x0066, false), (VID_LAMZU, 0x003C, false)] {
            let (mut e, mem, id) = open(lamzu(), vid, pid, false);
            assert_eq!(id.caps.rates_hz, RV_8K);
            let (cx, st) = testkit::ctx();
            e.read_all(&cx);
            let l = st.lock().unwrap().limits.clone().unwrap();
            assert_eq!((l.rates_hz.unwrap().contains(&8000), l.rates_need_dongle.is_some()), (ok, !ok));
            let mut new = st.lock().unwrap().settings.clone().unwrap();
            new.rate_idx = 5;
            assert_eq!(e.apply_settings(&cx, new).is_ok(), ok, "{pid:04X}");
            assert_eq!(mem.lock().unwrap().values[&(1, POLLING)], [if ok { 0x80 } else { 1 }]);
        }
        for p in PRODUCTS.iter().filter(|p| !p.vancer && !p.name.starts_with("Unius")) {
            assert!(p.best_rates().iter().all(|&r| r < 8000), "{}", p.name);
        }
    }

    #[test]
    fn lamzu_waits_past_the_request_the_receiver_hands_back() {
        let (mut e, mem, id) = open(lamzu(), VID_INCA, 0x0015, true);
        assert_eq!(id.model, "Lamzu Maya");
        assert_eq!(e.proto.profile, 2);
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.extras.insert("lod".into(), 0x87);
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(mem.lock().unwrap().values[&(1, LOD)], [0x87]);
        let sent = &e.sim.as_ref().unwrap().sent;
        // writes go to the running profile
        assert!(sent.iter().any(|x| x.data()[5] == LOD && x.data()[6] == 2));
    }

    #[test]
    fn crdrako_cable_uses_target_zero_and_an_unlisted_inca_is_basic() {
        let (mut e, _, _) = open(lamzu(), VID_LAMZU, 0x006A, false);
        let (cx, _) = testkit::ctx();
        e.fresh_settings(&cx).unwrap();
        assert!(e.sim.as_ref().unwrap().sent.iter().all(|x| x.data()[2] == T_DONGLE));
        let (_, _, id) = open(lamzu(), VID_INCA, 0x0099, false);
        assert!(!id.known);
        assert_basic(id.caps);
        // the shared 0x373E id is never taken without being listed
        let (mut sim, _) = mouse(false);
        assert!(lamzu().proto.identify(&mut sim, VID_LAMZU, 0x0005, "", false).is_none());
    }

    #[test]
    fn an_unlisted_model_never_gets_its_dpi_written() {
        let (mut e, mem, id) = open(lamzu(), VID_INCA, 0x0099, false);
        assert!(id.caps.onboard.dpi_readonly);
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.dpi[0] = 500;
        assert!(e.apply_settings(&cx, new).unwrap_err().contains("hanya bisa dibaca"));
        assert_eq!(mem.lock().unwrap().stages[1..3], 400u16.to_be_bytes());
    }

    #[test]
    fn an_unread_debounce_is_never_written_back() {
        let (mut e, mem, _) = open(lamzu(), VID_INCA, 0x0015, false);
        mem.lock().unwrap().values.remove(&(0, DEBOUNCE));
        mem.lock().unwrap().no_debounce = true;
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(new.debounce_ms, DEB_KEEP);
        new.dpi[0] = 500;
        e.apply_settings(&cx, new).unwrap();
        assert!(!e.sim.as_ref().unwrap().sent.iter().any(|x| x.data()[5] == DEBOUNCE));
    }

    #[test]
    fn more_stages_than_known_are_not_truncated() {
        let (mut e, mem, _) = open(lamzu(), VID_INCA, 0x0015, false);
        mem.lock().unwrap().stages[0] = 7;
        let (cx, _) = testkit::ctx();
        assert!(!matches!(e.fresh_settings(&cx), Ok(Some(_))));
    }

    #[test]
    fn a_write_that_does_not_stick_is_rolled_back_and_reported() {
        let (mut e, mem, _) = open(lamzu(), VID_INCA, 0x0015, false);
        mem.lock().unwrap().deaf = Some(POLLING);
        let (cx, _) = testkit::ctx();
        let mut new = e.fresh_settings(&cx).unwrap().unwrap();
        new.dpi[0] = 500;
        new.rate_idx = 1;
        let err = e.apply_settings(&cx, new).unwrap_err();
        assert!(err.contains("dikembalikan") && !err.contains("gagal"), "{err}");
        let m = mem.lock().unwrap();
        assert_eq!(u16::from_be_bytes([m.stages[1], m.stages[2]]), 400);
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        for (vid, page, usage, echo_first) in [(VID_PWNAGE, 0xFF01, 1, false), (VID_PWNAGE, 0xFFFF, 0, true), (VID_LAMZU, 0xFFFF, 0, true)] {
            let p = PRODUCTS.iter().find(|p| p.vid == vid).unwrap();
            let _m = mouse(echo_first).0.plug(vid, p.pid, crate::replay::col(page, usage, 0, 0, LEN as u16 + 1));
            let (was, now) = crate::replay::whole_app(|s| s.dpi[1] = 900);
            assert_eq!((was.settings.unwrap().dpi[1], was.unknown_model), (800, false), "{}", p.name);
            assert_eq!(now.settings.unwrap().dpi[1], 900, "{}", p.name);
        }
    }
}
