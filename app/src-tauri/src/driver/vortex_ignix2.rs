//! Vortex Series Ignix V2: F1 / F3 / F5 / F7 / R1 V2 and F7 PRO V2 (1D57:22xx cable, 1D57:FA60 receiver), Beken "BK HUB".
//!
//! Protocol: built only from the official web driver inputdrv.com/IGNIX, read as text, never run. Not tested on a real
//! mouse yet. Same family as `atlas3315`, with other lengths, limits, waits and button order.
//! - feature reports on usage page 0x0B usage 0; each starts with its ID and length: 4 DPI and sensor (56 bytes), 5
//!   light / sleep / debounce (15), 6 polling (9), 8 buttons (59), 9 macro (64), 0x0C active profile (9, read only)
//! - reading: `A0 id len 00 profile`, wait until report A0 says `A0 01`, then read report `id`
//! - writing: the whole report as read with the new values, then a 16-bit byte sum. It applies at once.
//! - the mouse reports on usage page 0x0A, `deviceId code a b`: 10 DPI button, 20 polling changed, 40/41 battery, 50
//!   answer to a write (0 = accepted, b = report ID), 80 profile changed. There is no battery request.
//!
//! The receiver is shared with ATLAS 3315 and others: only the deviceId in those reports tells the mouse, so nothing is
//! sent through it before one was heard.
//!
//! What we send is limited by `allowed()` and `keys::macro_allowed()`. Not here: the profile switch (the web driver has
//! none), the light mode and stage colours (no control there: `enableColorSetting` is false), firmware, report 0x0B.

use std::time::{Duration, Instant};

use super::inno::{hex_text, save_backup};
use super::vortex_ignix2_keys::{self as keys, Play, Store, ID_BUTTONS, ID_MACRO, MACRO_SLOTS};
use super::{check_settings, Caps, Connect, Ctx, DpiRange, Driver, Extra, Limits, Onboard, NO_ONBOARD, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Firmware, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD};

const VID: u16 = 0x1D57;
const PID_DONGLE: u16 = 0xFA60;
const PAGE_CONFIG: u16 = 0x000B;
const PAGE_EVENTS: u16 = 0x000A;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

const ID_DPI: u8 = 4;
const ID_SLEEP: u8 = 5;
const ID_RATE: u8 = 6;
const ID_PROFILE: u8 = 12;
const ID_READ: u8 = 0xA0;
/// Reports that can be read, with their length.
const READS: [(u8, usize); 5] = [(ID_PROFILE, 9), (ID_RATE, 9), (ID_DPI, 56), (ID_SLEEP, 15), (ID_BUTTONS, keys::BUTTONS_LEN)];

const RATES: [(u16, u8); 4] = [(125, 8), (250, 4), (500, 2), (1000, 1)];
static RATES_HZ: [u16; 4] = [125, 250, 500, 1000];
static DEBOUNCE: [u8; 9] = [4, 6, 8, 10, 12, 14, 16, 18, 20];
/// Stages the web driver offers; the report has room for 8.
const STAGES: u8 = 6;
/// Polling, stage or DPI that cannot be shown: nothing selected, kept unless picked.
const KEEP: u8 = 0;
/// Debounce that cannot be shown ("? ms" in the window).
const DEB_KEEP: u8 = u8::MAX;
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
const MISMATCH: &str = "read-back tidak cocok dengan yang ditulis";
const STORE_FILE: &str = "vortex-ignix-v2-macro.json";
/// Wait after each macro packet.
const MACRO_WAIT: u64 = 666;

/// "Level 1" sleep in steps of 30 s.
const NAP: &[(u16, &str)] = &[
    (1, "30 dtk"),
    (2, "1 mnt"),
    (4, "2 mnt"),
    (6, "3 mnt"),
    (10, "5 mnt"),
    (20, "10 mnt"),
    (30, "15 mnt"),
    (40, "20 mnt"),
    (60, "30 mnt"),
];
/// Deep sleep in minutes.
const SLEEP: &[(u16, &str)] =
    &[(1, "1 mnt"), (2, "2 mnt"), (3, "3 mnt"), (5, "5 mnt"), (10, "10 mnt"), (15, "15 mnt"), (20, "20 mnt"), (30, "30 mnt")];

macro_rules! extras {
    ($($more:expr),*) => {
        [
            $($more,)*
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "nap", label: "Tidur ringan setelah", options: NAP },
            Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
        ]
    };
}
static EXTRAS: [Extra; 4] = extras!();
static EXTRAS_PRO: [Extra; 6] = extras!(
    Extra { key: "lod", label: "Lift-off distance", options: &[(2, "0,7 mm"), (0, "1 mm"), (1, "2 mm")] },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE }
);

#[derive(Debug, PartialEq)]
struct Model {
    /// Low byte of the cable PID, and the first byte of everything the mouse reports.
    id: u8,
    name: &'static str,
    /// Has a DPI button that can be changed.
    dpi_button: bool,
    /// Forward is record 3 and back 4.
    swapped: bool,
}

impl Model {
    fn record_of(&self, i: usize) -> usize {
        keys::record_of(i, self.swapped)
    }

    /// Window slots that can be changed: not the left button, so a click is never lost.
    fn remappable(&self) -> &'static [usize] {
        if self.dpi_button { &[1, 2, 3, 4, 5] } else { &[1, 2, 3, 4] }
    }

    fn free(&self) -> Vec<usize> {
        self.remappable().iter().map(|&i| self.record_of(i)).collect()
    }
}

/// Mice with the same encoding.
#[derive(Debug)]
pub struct Group {
    caps: &'static Caps,
    models: &'static [Model],
    /// F7 PRO V2: DPI as a step number with a x2 flag, LOD and motion sync in the sensor bytes.
    pro: bool,
}

pub static V2: Group = Group {
    caps: &CAPS,
    models: &[
        Model { id: 0xAD, name: "Ignix F1 V2", dpi_button: true, swapped: false },
        Model { id: 0xAF, name: "Ignix F3 V2", dpi_button: false, swapped: false },
        Model { id: 0xAE, name: "Ignix F5 V2", dpi_button: false, swapped: false },
        Model { id: 0xD3, name: "Ignix F7 V2", dpi_button: false, swapped: false },
        Model { id: 0xD0, name: "Ignix R1 V2", dpi_button: false, swapped: true },
    ],
    pro: false,
};
pub static PRO: Group =
    Group { caps: &CAPS_PRO, models: &[Model { id: 0xA8, name: "Ignix F7 PRO V2", dpi_button: false, swapped: false }], pro: true };

const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    dpi_max: u16,
    dpi_ranges: &'static [DpiRange],
    extras: &'static [Extra],
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 50,
        dpi_max,
        dpi_step: 50,
        rates_hz: &RATES_HZ,
        debounce_max: 20,
        debounce_opts: &DEBOUNCE,
        dpi_ranges,
        max_stages: STAGES,
        scroll_reverse: false,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        // only from the mouse's own reports
        battery: true,
        extras,
        reset: false,
        onboard: Onboard {
            remappable: &[1, 2, 3, 4, 5],
            button_actions: keys::ACTIONS,
            macro_slots: MACRO_SLOTS as u8,
            macro_min_events: 2,
            macro_max_events: keys::MACRO_MAX_EVENTS as u8,
            macro_max_delay: keys::MACRO_MAX_DELAY,
            macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, keys::MACRO_MODE_ANY],
            macro_max_count: 255,
            macro_needs_button: true,
            stages_editable: true,
            ..NO_ONBOARD
        },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids,
    }
}

pub static CAPS: Caps = caps(
    "vortex-ignix-v2",
    "Ignix V2",
    &["Ignix F1 V2", "Ignix F3 V2", "Ignix F5 V2", "Ignix F7 V2", "Ignix R1 V2"],
    30000,
    &[],
    &EXTRAS,
    &[(VID, 0x22AD), (VID, 0x22AF), (VID, 0x22AE), (VID, 0x22D3), (VID, 0x22D0), (VID, PID_DONGLE)],
);
pub static CAPS_PRO: Caps = caps(
    "vortex-ignix-v2-pro",
    "Ignix F7 PRO V2",
    &["Ignix F7 PRO V2"],
    42000,
    // above 30000 the stored step counts double
    &[DpiRange { min: 50, max: 30000, step: 50 }, DpiRange { min: 30100, max: 42000, step: 100 }],
    &EXTRAS_PRO,
    &[(VID, 0x22A8), (VID, PID_DONGLE)],
);

// ---------- reports ----------

fn len_of(id: u8) -> usize {
    READS.iter().find(|r| r.0 == id).map_or(0, |r| r.1)
}

fn read_req(id: u8, profile: u8) -> Vec<u8> {
    vec![ID_READ, id, len_of(id) as u8, 0, profile, 0, 0, 0]
}

/// Bytes covered by the sum of report `id`, and where the sum is.
fn summed(id: u8) -> Option<(std::ops::Range<usize>, usize)> {
    match id {
        ID_DPI => Some((3..50, 50)),
        ID_SLEEP => Some((3..11, 11)),
        _ => None,
    }
}

fn sum_ok(r: &[u8]) -> bool {
    summed(r[0]).is_none_or(|(range, at)| keys::sum16(&r[range]) == r[at..at + 2])
}

/// The reports of the active profile as read.
#[derive(Clone, Debug, PartialEq)]
struct Blocks {
    profile: u8,
    rate: Vec<u8>,
    dpi: Vec<u8>,
    sleep: Vec<u8>,
}

impl Blocks {
    fn all(&self) -> [&Vec<u8>; 3] {
        [&self.rate, &self.dpi, &self.sleep]
    }

    /// Header and sum as the web driver writes them.
    fn seal(&mut self) {
        for r in [&mut self.rate, &mut self.dpi, &mut self.sleep] {
            (r[1], r[2]) = (r.len() as u8, self.profile);
            if let Some((range, at)) = summed(r[0]) {
                let s = keys::sum16(&r[range]);
                r[at..at + 2].copy_from_slice(&s);
            }
        }
    }
}

/// Two reads of a report hold the same (the web driver looks at nothing but the code in the polling report).
fn same(a: &[u8], b: &[u8]) -> bool {
    if a[0] == ID_RATE { a[3] == b[3] } else { a[3..] == b[3..] }
}

/// Stages in use: the mask has to be 1, 11, 111, ...
fn count(dpi: &[u8]) -> Option<u8> {
    let n = dpi[5].count_ones() as u8;
    (n > 0 && dpi[5] as u16 == (1u16 << n) - 1).then_some(n)
}

impl Group {
    fn dpi_at(&self, r: &[u8], i: usize) -> u16 {
        let v = u16::from_le_bytes([r[8 + i], r[16 + i]]);
        if !self.pro {
            return v;
        }
        let v = (v as u32 + 1) * 50 * if r[6] & (1 << i) != 0 { 2 } else { 1 };
        v.try_into().unwrap_or(0)
    }

    fn put_dpi(&self, r: &mut [u8], i: usize, d: u16) {
        let mut v = d;
        if self.pro {
            let double = d > 30000;
            r[6] = r[6] & !(1 << i) | (double as u8) << i;
            v = (if double { d / 2 } else { d } - 50) / 50;
        }
        [r[8 + i], r[16 + i]] = v.to_le_bytes();
    }

    fn clear_dpi(&self, r: &mut [u8], i: usize) {
        (r[8 + i], r[16 + i]) = (0, 0);
        if self.pro {
            r[6] &= !(1 << i);
        }
    }

    fn dpi_ok(&self, d: u16) -> bool {
        super::dpi_valid(self.caps, self.caps.dpi_ranges, self.caps.dpi_max, d)
    }

    /// (key, byte, shift) of the sensor settings in the DPI report; the PRO packs two in a byte.
    fn sensor(&self) -> &'static [(&'static str, usize, u32)] {
        if self.pro {
            &[("lod", 3, 4), ("ripple", 3, 0), ("angle_snap", 4, 4), ("motion_sync", 4, 0)]
        } else {
            &[("angle_snap", 3, 0), ("ripple", 4, 0)]
        }
    }

    fn mask(&self) -> u8 {
        if self.pro { 0x0F } else { 0xFF }
    }

    fn settings(&self, b: &Blocks) -> Settings {
        let n = count(&b.dpi).unwrap_or(0);
        let mut dpi = [0u16; crate::protocol::STAGES];
        for (i, d) in dpi.iter_mut().enumerate().take(n as usize) {
            *d = Some(self.dpi_at(&b.dpi, i)).filter(|d| self.dpi_ok(*d)).unwrap_or(0);
        }
        let s = &b.sleep;
        let mut stored: Vec<(&str, u16)> = self.sensor().iter().map(|&(k, at, sh)| (k, (b.dpi[at] >> sh & self.mask()) as u16)).collect();
        stored.push(("nap", s[9] as u16));
        stored.push(("sleep", ((s[4] & 0xF0) | (s[5] >> 4)) as u16));
        let known = |(k, v): &(&str, u16)| self.caps.extras.iter().any(|x| x.key == *k && x.options.iter().any(|(o, _)| o == v));
        Settings {
            rate_idx: RATES.iter().position(|(_, c)| *c == b.rate[3]).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: n,
            active_stage: if (1..=n).contains(&b.dpi[24]) { b.dpi[24] } else { KEEP },
            dpi,
            scroll_reversed: false,
            debounce_ms: DEBOUNCE.iter().copied().find(|d| d / 2 == s[10]).unwrap_or(DEB_KEEP),
            extras: stored.into_iter().filter(known).map(|(k, v)| (k.to_string(), v)).collect(),
        }
    }

    /// `b` with the fields of `new` that differ from what the window was shown.
    fn patch(&self, b: &Blocks, new: &Settings) -> Blocks {
        let (cur, mut w) = (self.settings(b), b.clone());
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            w.rate[3] = RATES[new.rate_idx as usize - 1].1;
            w.rate[4] = !w.rate[3];
        }
        for i in 0..new.dpi_count as usize {
            if new.dpi[i] != cur.dpi[i] && new.dpi[i] != 0 {
                self.put_dpi(&mut w.dpi, i, new.dpi[i]);
            }
        }
        if new.dpi_count != cur.dpi_count {
            w.dpi[5] = ((1u16 << new.dpi_count) - 1) as u8;
            (new.dpi_count as usize..8).for_each(|i| self.clear_dpi(&mut w.dpi, i));
            w.dpi[24] = w.dpi[24].clamp(1, new.dpi_count);
        }
        if new.active_stage != KEEP {
            w.dpi[24] = new.active_stage;
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            w.sleep[10] = new.debounce_ms / 2;
        }
        for (k, v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(*v)) {
            let v = *v as u8;
            match self.sensor().iter().find(|s| s.0 == k) {
                Some(&(_, at, sh)) => w.dpi[at] = w.dpi[at] & !(self.mask() << sh) | v << sh,
                None if k == "nap" => w.sleep[9] = v,
                None => {
                    w.sleep[4] = v & 0xF0 | w.sleep[4] & 0x0F;
                    w.sleep[5] = v << 4 | w.sleep[5] & 0x0F;
                }
            }
        }
        if w != *b {
            w.seal();
        }
        w
    }

    /// The only reports this driver sends, besides macros (`keys::macro_allowed`). A write needs `base`, the same report
    /// as just read: each byte is the one in there or a value the web driver can put in that place.
    fn allowed(&self, f: &[u8], base: Option<&[u8]>, free: &[usize]) -> bool {
        let Some(&id) = f.first() else { return false };
        let Some(b) = base else {
            return f.len() == 8 && id == ID_READ && len_of(f[1]) > 0 && (1..=5).contains(&f[4]) && f == read_req(f[1], f[4]);
        };
        if id == ID_BUTTONS {
            return keys::buttons_allowed(f, b, free);
        }
        if ![ID_RATE, ID_DPI, ID_SLEEP].contains(&id) || b.first() != Some(&id) || f.len() != len_of(id) || b.len() != f.len() {
            return false;
        }
        if f[1] as usize != f.len() || !(1..=5).contains(&f[2]) || !sum_ok(f) {
            return false;
        }
        let option = |key: &str, v: u8| self.caps.extras.iter().any(|x| x.key == key && x.options.iter().any(|(o, _)| *o == v as u16));
        let same = |range: std::ops::Range<usize>| f[range.clone()] == b[range];
        match id {
            ID_RATE => RATES.iter().any(|r| r.1 == f[3]) && f[4] == !f[3] && same(5..9),
            ID_SLEEP => {
                let sleep = (f[4] & 0xF0) | (f[5] >> 4);
                f[3] == b[3]
                    && f[4] & 0x0F == b[4] & 0x0F
                    && f[5] & 0x0F == b[5] & 0x0F
                    && (f[4] == b[4] && f[5] == b[5] || option("sleep", sleep))
                    && same(6..9)
                    && (f[9] == b[9] || option("nap", f[9]))
                    && (f[10] == b[10] || DEBOUNCE.iter().any(|d| d / 2 == f[10]))
                    && same(13..15)
            }
            _ => {
                let Some(n) = count(f) else { return false };
                let sensor = self.sensor().iter().all(|&(k, at, sh)| {
                    let (v, was) = (f[at] >> sh & self.mask(), b[at] >> sh & self.mask());
                    v == was || option(k, v)
                });
                let stage = |i: usize| (f[8 + i], f[16 + i], f[6] >> i & 1);
                let was = |i: usize| (b[8 + i], b[16 + i], b[6] >> i & 1);
                sensor
                    && (n <= STAGES || f[5] == b[5])
                    && (self.pro || f[6] == b[6])
                    && f[7] == b[7]
                    && (0..8).all(|i| {
                        stage(i) == was(i) || if i < n as usize { self.dpi_ok(self.dpi_at(f, i)) } else { stage(i) == (0, 0, 0) }
                    })
                    && (f[24] == b[24] || (1..=n).contains(&f[24]))
                    && same(25..50)
                    && same(52..56)
            }
        }
    }
}

/// `new` for `check_settings`, with valid values where KEEP stands for "as it is" (not for a stage that is added).
fn for_check(new: &Settings, cur: &Settings) -> Settings {
    let mut s = new.clone();
    s.active_stage = s.active_stage.max(1);
    s.rate_idx = s.rate_idx.max(1);
    s.dpi.iter_mut().take(cur.dpi_count as usize).filter(|d| **d == 0).for_each(|d| *d = 50);
    s
}

// ---------- what the mouse reports ----------

#[derive(Clone, Debug, PartialEq)]
enum Note {
    Stage(u8),
    Battery(Battery),
    Ack { ok: bool, id: u8 },
    /// Polling or profile changed on the mouse.
    Changed,
}

/// `[report ID, deviceId, code, a, b, ..]`: the deviceId and what it says.
fn parse_note(buf: &[u8]) -> Option<(u8, Option<Note>)> {
    let [_, dev, code, a, b, ..] = *buf else { return None };
    let note = match code {
        0x10 if (1..=8).contains(&a) => Some(Note::Stage(a)),
        0x20 | 0x80 => Some(Note::Changed),
        // the level is 1..10 (`ef`: 10 steps for every model), anything else is a percentage
        0x40 | 0x41 if b <= 100 => {
            let percent = if (1..=10).contains(&b) { b * 10 } else { b };
            Some(Note::Battery(Battery { percent: Some(percent), charging: a == 3 }))
        }
        0x50 => Some(Note::Ack { ok: a == 0, id: b }),
        0x10 | 0x40 | 0x41 | 0x70 | 0x90 => None,
        _ => return None,
    };
    Some((dev, note))
}

// ---------- driver ----------

pub struct IgnixV2 {
    group: &'static Group,
    model: Option<&'static Model>,
    dev: Option<hid::Device>,
    /// The collection the mouse reports on; on the receiver open before the mouse is known, only to listen.
    events: Option<hid::Device>,
    dongle: bool,
    /// (receiver, cable PID) when opened.
    present: (bool, Option<u16>),
    battery: Option<Battery>,
    /// Every mouse's `Store`, by deviceId.
    stores: Option<std::collections::BTreeMap<String, Store>>,
    waiting: Vec<Note>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

fn pause(ms: u64) {
    if !cfg!(test) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

fn find(pid: u16, page: u16) -> Option<String> {
    hid::find_named(VID, pid, page, Some(0)).into_iter().map(|(p, _)| p).find(|p| {
        hid::collection(p).is_some_and(|c| if page == PAGE_CONFIG { c.feature_len > 0 } else { c.in_len > 0 })
    })
}

impl IgnixV2 {
    pub fn new(group: &'static Group) -> Self {
        IgnixV2 {
            group,
            model: None,
            dev: None,
            events: None,
            dongle: false,
            present: (false, None),
            battery: None,
            stores: None,
            waiting: Vec::new(),
            #[cfg(test)]
            sim: None,
        }
    }

    fn plugged(&self) -> (bool, Option<u16>) {
        let cable = self.group.models.iter().map(|m| 0x2200 | m.id as u16).find(|&p| hid::present(VID, p));
        (hid::present(VID, PID_DONGLE), cable)
    }

    fn model(&self) -> Result<&'static Model, String> {
        self.model.ok_or_else(|| "mouse belum dikenali".into())
    }

    fn put(&mut self, f: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return s.set(f);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(f[0], &f[1..])
    }

    fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return Ok(s.get(id));
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(id)
    }

    fn event(&mut self, ms: u64) -> Option<Vec<u8>> {
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return s.events.pop_front();
        }
        let mut buf = [0u8; 65];
        let n = self.events.as_mut()?.read_timeout(&mut buf, ms as i32).unwrap_or(0);
        (n > 0).then(|| buf[..n].to_vec())
    }

    /// What a report says, when it is from the mouse in use.
    fn take(&mut self, buf: &[u8]) -> Option<Note> {
        let (dev, note) = parse_note(buf)?;
        if self.model.is_some_and(|m| m.id == dev) { note } else { None }
    }

    /// `getConfig`: 160 ms between the looks at A0, 120 ms before the report; two tries here.
    fn read(&mut self, id: u8, profile: u8) -> Result<Vec<u8>, String> {
        let (req, len) = (read_req(id, profile), len_of(id));
        if !self.group.allowed(&req, None, &[]) {
            return Err(format!("report {id} tidak dibaca"));
        }
        for attempt in 0..2 {
            if attempt > 0 {
                pause(300);
            }
            self.put(&req)?;
            for _ in 0..6 {
                pause(160);
                if self.get(ID_READ)?.get(..2) != Some(&[ID_READ, 1][..]) {
                    continue;
                }
                pause(120);
                let r = self.get(id)?;
                if r.len() >= len && r[0] == id && sum_ok(&r) {
                    return Ok(r[..len].to_vec());
                }
                break;
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// The mouse's answer to a write of report `id`; what else it says is kept for `pump`.
    fn answer(&mut self, id: u8, ms: u64) -> Option<bool> {
        let end = Instant::now() + Duration::from_millis(ms);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let buf = self.event(left.as_millis() as u64)?;
            match self.take(&buf) {
                Some(Note::Ack { ok, id: b }) if b == id => return Some(ok),
                Some(Note::Ack { .. }) | None => {}
                Some(n) => self.waiting.push(n),
            }
        }
        None
    }

    /// `setDpiData` (3 x 1500 ms) and `setData` (2 x 1200 ms): send, wait for the answer, send again without one. No
    /// answer at all is not an error yet: the caller reads the report back.
    fn write(&mut self, f: &[u8], base: &[u8]) -> Result<(), String> {
        let free = self.model()?.free();
        if !self.group.allowed(f, Some(base), &free) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Ignix V2"));
        }
        let (tries, ms) = if f[0] == ID_DPI { (3, 1500) } else { (2, 1200) };
        for attempt in 0..tries {
            if attempt > 0 {
                pause(180);
            }
            self.answer(0, 0); // an old answer does not count
            self.put(f)?;
            match self.answer(f[0], ms) {
                Some(true) => break,
                Some(false) => return Err("mouse menolak tulisan itu".into()),
                None => {}
            }
        }
        pause(200);
        Ok(())
    }

    fn profile(&mut self) -> Result<u8, String> {
        let p = self.read(ID_PROFILE, 1)?[3];
        if (1..=5).contains(&p) { Ok(p) } else { Err(format!("profil {p} tidak dikenal")) }
    }

    fn read_blocks(&mut self, profile: u8) -> Result<Blocks, String> {
        let b = Blocks { profile, rate: self.read(ID_RATE, profile)?, dpi: self.read(ID_DPI, profile)?, sleep: self.read(ID_SLEEP, profile)? };
        if count(&b.dpi).is_none() {
            return Err("tabel DPI tidak dikenal".into());
        }
        Ok(b)
    }

    /// The button report. The web driver reads it nowhere itself (`getKeyConfig` is never called), so its sum has to fit.
    fn read_buttons(&mut self, profile: u8) -> Result<Vec<u8>, String> {
        let r = self.read(ID_BUTTONS, profile)?;
        if keys::sum16(&r[3..57]) != r[57..59] { Err("isi tombol tidak dikenal".into()) } else { Ok(r) }
    }

    fn window(&mut self, raw: &[u8]) -> [Button; 8] {
        let Some(m) = self.model else { return DEFAULT_BUTTONS };
        let s = self.store();
        std::array::from_fn(|i| {
            if i == 0 || m.remappable().contains(&i) {
                let k = m.record_of(i);
                keys::decode(keys::record(raw, k), k, &s)
            } else {
                DEFAULT_BUTTONS[i]
            }
        })
    }

    fn same_profile(&mut self, cx: &Ctx) -> Result<u8, String> {
        let p = self.profile().map_err(|e| format!("baca profil gagal: {e}"))?;
        if cx.state().profile != Some(p) {
            self.read_all(cx);
            return Err(OTHER_PROFILE.into());
        }
        Ok(p)
    }

    // ---------- macros: what this app put in the mouse ----------

    fn folder() -> Option<std::path::PathBuf> {
        // CONFIG_DIR is shared with the tests of the other drivers
        if cfg!(test) { Some(std::env::temp_dir().join(format!("wisp-ignix-{}", std::process::id()))) } else { super::CONFIG_DIR.get().cloned() }
    }

    fn store_key(&self) -> String {
        self.model.map_or(String::new(), |m| format!("{:02X}", m.id))
    }

    fn store(&mut self) -> Store {
        let key = self.store_key();
        let all = self.stores.get_or_insert_with(|| {
            let file = Self::folder().and_then(|d| std::fs::read_to_string(d.join(STORE_FILE)).ok());
            file.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
        });
        all.get(&key).cloned().unwrap_or_default()
    }

    fn set_store(&mut self, new: &Store) -> Result<(), String> {
        if self.store() == *new {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan catatan macro: {e}");
        let key = self.store_key();
        let mut all = self.stores.clone().unwrap_or_default();
        all.insert(key, new.clone());
        let dir = Self::folder().ok_or_else(|| fail("folder config tidak ada".into()))?;
        let (file, tmp) = (dir.join(STORE_FILE), dir.join(format!("{STORE_FILE}.tmp")));
        let json = serde_json::to_string(&all).map_err(|e| fail(e.to_string()))?;
        std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&tmp, json)).and_then(|_| std::fs::rename(&tmp, &file)).map_err(|e| fail(e.to_string()))?;
        self.stores = Some(all);
        Ok(())
    }

    /// The macro `b` on button record `k`. It cannot be read back: only a refusal shows.
    fn write_macro(&mut self, k: usize, b: &[u8; 128]) -> Result<(), String> {
        let frames = keys::macro_frames(k, b);
        if !keys::macro_allowed(&frames, &self.model()?.free()) {
            return Err("isi macro tidak ada di whitelist Ignix V2".into());
        }
        self.answer(0, 0);
        for f in &frames {
            let sent = Instant::now();
            self.put(f)?;
            if self.answer(ID_MACRO, MACRO_WAIT) == Some(false) {
                return Err("mouse menolak macro itu".into());
            }
            pause(MACRO_WAIT.saturating_sub(sent.elapsed().as_millis() as u64));
        }
        Ok(())
    }

    /// Puts the macros `todo` (record, new binding) in the mouse, with the slots as in `slots`. While one is under way
    /// the file does not claim to know it. On an error the old macros this app knows go back.
    fn write_macros(&mut self, slots: &Store, todo: &[(usize, Play)]) -> Result<(), String> {
        let old = self.store();
        let mut new = slots.clone();
        new.bound.retain(|b, _| !todo.iter().any(|(k, _)| *k as u8 == *b));
        self.set_store(&new)?;
        pause(MACRO_WAIT);
        for (i, &(k, p)) in todo.iter().enumerate() {
            let done = Store { bound: [(k as u8, p)].into(), slots: new.slots.clone() }.macro_of(k as u8).ok_or_else(|| "macro kosong".to_string());
            if let Err(e) = done.and_then(|b| self.write_macro(k, &b)) {
                let back = todo[..=i].iter().all(|&(k, _)| old.macro_of(k as u8).is_none_or(|b| self.write_macro(k, &b).is_ok()));
                if back {
                    self.set_store(&old)?;
                }
                return Err(format!("simpan macro gagal: {e}"));
            }
            new.bound.insert(k as u8, p);
        }
        self.set_store(&new)
    }

    fn load(&mut self, cx: &Ctx) -> Result<(), String> {
        let m = self.model()?;
        let p = self.profile()?;
        let b = self.read_blocks(p)?;
        let buttons = self.read_buttons(p).ok().map(|r| self.window(&r));
        let (set, battery) = (self.group.settings(&b), self.battery.clone());
        let max_dpi = self.group.caps.dpi_max;
        cx.update(|s| {
            // the web driver shows a fixed "1.0.0": the version report is never read
            s.firmware = Some(Firmware { name: m.name.into(), receiver: String::new(), mouse: String::new(), model: m.name.into(), max_dpi });
            s.profile = Some(p);
            s.settings = Some(set);
            s.buttons = buttons;
            if battery.is_some() {
                s.battery = battery;
            }
            s.responding = true;
            s.error = None;
        });
        Ok(())
    }

    /// Listens on the receiver for a mouse of this group. Nothing is sent.
    fn listen(&mut self) -> Option<&'static Model> {
        if self.events.is_none() {
            self.events = find(PID_DONGLE, PAGE_EVENTS).and_then(|p| hid::Device::open(&p).ok());
        }
        let mut seen = None;
        for _ in 0..64 {
            let Some(buf) = self.event(0) else { break };
            let Some((dev, note)) = parse_note(&buf) else { continue };
            // the last mouse heard counts
            seen = self.group.models.iter().find(|m| m.id == dev);
            if let (Some(_), Some(Note::Battery(b))) = (seen, note) {
                self.battery = Some(b);
            }
        }
        seen
    }

    fn apply_note(&mut self, cx: &Ctx, n: Note) -> bool {
        match n {
            Note::Stage(stage) => cx.update_event(
                |s| {
                    if let Some(set) = s.settings.as_mut() {
                        set.active_stage = if stage <= set.dpi_count { stage } else { KEEP };
                    }
                    s.responding = true;
                },
                Event::DpiButton(stage),
            ),
            Note::Battery(b) => {
                self.battery = Some(b.clone());
                cx.update(|s| {
                    s.battery = Some(b);
                    s.responding = true;
                });
            }
            Note::Changed => return true,
            Note::Ack { .. } => {}
        }
        false
    }
}

impl Driver for IgnixV2 {
    fn caps(&self) -> &'static Caps {
        self.group.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let here = self.plugged();
        let (dongle, cable) = here;
        if !dongle && cable.is_none() {
            self.release();
            self.battery = None;
            return Connect::Absent;
        }
        // cable first: there the PID names the mouse
        let (pid, model) = match cable {
            Some(pid) => {
                self.events = None;
                (pid, self.group.models.iter().find(|m| m.id == pid as u8))
            }
            // until the mouse is heard the receiver may belong to another one (`atlas3315` tells the user)
            None => (PID_DONGLE, self.listen()),
        };
        let Some(model) = model else { return Connect::Absent };
        let opened = find(pid, PAGE_CONFIG).ok_or("interface konfigurasinya tidak ditemukan (coba colok ulang)".to_string()).and_then(|p| hid::Device::open(&p));
        match opened {
            Ok(d) => {
                if self.events.is_none() {
                    self.events = find(pid, PAGE_EVENTS).and_then(|p| hid::Device::open(&p).ok());
                }
                (self.dev, self.model, self.dongle, self.present) = (Some(d), Some(model), cable.is_none(), here);
                self.waiting.clear();
                let limits = (!model.dpi_button).then(|| Limits { remappable: Some(model.remappable().to_vec()), ..Default::default() });
                cx.update(|s| {
                    s.connected = true;
                    s.responding = false;
                    s.cable = cable.is_some();
                    s.mode = Some(if cable.is_some() { MODE_CABLE } else { MODE_DONGLE }.into());
                    s.error = None;
                    s.limits = limits;
                });
                Connect::Ok
            }
            Err(e) => {
                cx.update(|s| s.error = Some(format!("{} terdeteksi, tapi gagal dibuka: {e}", model.name)));
                Connect::Failed
            }
        }
    }

    fn is_open(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn release(&mut self) {
        (self.dev, self.events, self.model) = (None, None, None);
        self.waiting.clear();
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.plugged()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if let Err(e) = self.load(cx) {
            // a mouse that sleeps behind the receiver simply does not answer
            let quiet = self.dongle;
            cx.update(|s| {
                s.responding = false;
                if !quiet {
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            });
        }
    }

    /// There is no battery request: the profile shows that the mouse answers, the level is the last one it reported.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.profile().ok()?;
        let shown = cx.state();
        Some(self.battery.clone().or(shown.battery).unwrap_or(Battery { percent: None, charging: shown.cable }))
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let p = self.same_profile(cx)?;
        let b = self.read_blocks(p).map_err(|e| format!("baca setting gagal: {e}"))?;
        let s = self.group.settings(&b);
        cx.update(|st| st.settings = Some(s.clone()));
        Ok(Some(s))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut notes = std::mem::take(&mut self.waiting);
        for _ in 0..64 {
            let Some(buf) = self.event(0) else { break };
            match parse_note(&buf) {
                // another mouse on the receiver now: let go, and look again
                Some((dev, _)) if self.dongle && self.model.is_some_and(|m| m.id != dev) => {
                    self.release();
                    cx.update(|s| s.responding = false);
                    return;
                }
                Some((_, Some(n))) => notes.push(n),
                _ => {}
            }
        }
        let changed = notes.into_iter().fold(false, |c, n| self.apply_note(cx, n) || c);
        if changed {
            self.read_all(cx);
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let p = self.same_profile(cx)?;
        let old = self.read_blocks(p).map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = self.group.settings(&old);
        if cx.state().settings.as_ref() != Some(&cur) {
            cx.update(|s| s.settings = Some(cur));
            return Err(STALE.into());
        }
        check_settings(self.group.caps, self.group.caps.dpi_max, &for_check(&new, &cur), &cur)?;
        let want = self.group.patch(&old, &new);
        let todo: Vec<_> = old.all().into_iter().zip(want.all()).filter(|(o, w)| !same(o, w)).collect();
        if todo.is_empty() {
            return Ok(());
        }
        let sent = todo.iter().try_for_each(|(o, w)| self.write(w, o));
        let after = self.read_blocks(p);
        if let Ok(a) = &after {
            let s = self.group.settings(a);
            cx.update(|st| st.settings = Some(s));
        }
        sent.map_err(|e| format!("tulis setting gagal: {e}"))?;
        let after = after.map_err(|e| format!("read-back gagal: {e}"))?;
        if after.all().into_iter().zip(want.all()).all(|(a, w)| same(a, w)) { Ok(()) } else { Err(MISMATCH.into()) }
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let m = self.model()?;
        let p = self.same_profile(cx)?;
        let raw = self.read_buttons(p).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let cur = self.window(&raw);
        if cx.state().buttons != Some(cur) {
            cx.update(|s| s.buttons = Some(cur));
            return Err(STALE.into());
        }
        let store = self.store();
        let (mut records, mut macros) = (Vec::new(), Vec::new());
        for i in (0..8).filter(|&i| new[i] != cur[i]) {
            if !m.remappable().contains(&i) {
                return Err(format!("tombol {} tidak boleh diubah", i + 1));
            }
            let k = m.record_of(i);
            records.push((k, keys::encode(&new[i], k).ok_or_else(|| format!("aksi tombol {} tidak dikenal", i + 1))?));
            if let [0x70, slot, count, mode] = new[i] {
                if !store.slots.contains_key(&slot) {
                    return Err("Slot macro itu kosong. Simpan macro dulu.".into());
                }
                macros.push((k, Play { slot, count, mode }));
            }
        }
        if records.is_empty() {
            return Ok(());
        }
        save_backup(self.group.caps.id, Some(p), "tombol", hex_text(&raw).into())?;
        let want = keys::build(&raw, p, &records);
        let mut r = Ok(());
        // another slot or repeat count can leave the table as it is
        if want[3..] != raw[3..] {
            r = self.write(&want, &raw).and_then(|_| {
                let after = self.read_buttons(p).map_err(|e| format!("read-back gagal: {e}"))?;
                if after[3..] == want[3..] { Ok(()) } else { Err(MISMATCH.to_string()) }
            });
        }
        // the table first, then the macros, like the web driver
        if r.is_ok() && !macros.is_empty() {
            r = self.write_macros(&store, &macros);
        }
        if let Err(e) = &r {
            let back = keys::build(&raw, p, &[]);
            // `back` is what was read before, so it may go back whatever it holds
            let undone = self.write(&back, &raw).and_then(|_| self.read_buttons(p)).is_ok_and(|a| a[3..] == raw[3..]);
            if !undone {
                r = Err(format!("{e}; isi lama tidak bisa dikembalikan"));
            }
        }
        let now = self.read_buttons(p).ok().map(|raw| self.window(&raw));
        cx.update(|s| s.buttons = now);
        r.map_err(|e| format!("tulis tombol gagal: {e}"))
    }

    /// Keeps the macros for the buttons that play them, and replaces the ones already on a button.
    fn upload_macro(&mut self, _cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        let mut new = self.store();
        let mut todo = Vec::new();
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            let s = slot as u8;
            if slot >= MACRO_SLOTS {
                return Err(format!("maksimal {MACRO_SLOTS} macro"));
            }
            keys::macro_buf(&m.events, MACRO_MODE_COUNT, 1).map_err(|e| format!("macro \"{}\": {e}", m.name))?;
            if new.slots.get(&s) == Some(&m.events) {
                continue;
            }
            let on: Vec<_> = new.bound.iter().filter(|(_, p)| p.slot == s).map(|(k, p)| (*k as usize, *p)).collect();
            if !on.is_empty() && keep.contains(&s) {
                return Err(format!("Slot macro {} dipakai tombol lain dengan isi lama. Simpan macro lagi untuk menggantinya.", slot + 1));
            }
            todo.extend(on);
            new.slots.insert(s, m.events.clone());
        }
        if todo.is_empty() { self.set_store(&new) } else { self.write_macros(&new, &todo) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MacroEvent, MacroKind};
    use std::collections::{BTreeMap, VecDeque};

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// The factory blocks of the hub (`funcInfo`), built with its own writers by hand.
    fn blocks(g: &Group) -> Blocks {
        let mut dpi = vec![0u8; 56];
        dpi[0] = 4;
        dpi[5] = 0x3F;
        for (i, d) in [1200u16, 2400, 3600, 4800, 8000, g.caps.dpi_max].into_iter().enumerate() {
            g.put_dpi(&mut dpi, i, d);
        }
        if g.pro {
            dpi[3] = 0x01; // LOD 1 mm, ripple on
        } else {
            dpi[4] = 1;
        }
        dpi[24] = 2;
        dpi[25..28].copy_from_slice(&[0xFF, 0, 0]);
        dpi[49] = 2;
        let mut b = Blocks { profile: 1, rate: vec![6, 9, 1, 1, 0xFE, 0, 0, 0, 0], dpi, sleep: vec![5, 15, 1, 0, 2, 0xA8, 0xFF, 0, 0, 1, 4, 0, 0, 0, 0] };
        b.seal();
        b
    }

    #[test]
    fn reports_match_web_driver() {
        assert_eq!(hex(&read_req(ID_PROFILE, 1)), "A0 0C 09 00 01 00 00 00");
        assert_eq!(hex(&read_req(ID_DPI, 2)), "A0 04 38 00 02 00 00 00");
        assert_eq!(hex(&read_req(ID_SLEEP, 5)), "A0 05 0F 00 05 00 00 00");
        assert_eq!(hex(&read_req(ID_BUTTONS, 1)), "A0 08 3B 00 01 00 00 00");
        let b = blocks(&V2);
        assert_eq!(hex(&b.rate), "06 09 01 01 FE 00 00 00 00");
        // sum 02+A8+FF+01+04 = 1AE
        assert_eq!(hex(&b.sleep), "05 0F 01 00 02 A8 FF 00 00 01 04 01 AE 00 00");
        // 1200 2400 3600 4800 8000 30000 = 04B0 0960 0E10 12C0 1F40 7530
        assert_eq!(hex(&b.dpi[..26]), "04 38 01 00 01 3F 00 00 B0 60 10 C0 40 30 00 00 04 09 0E 12 1F 75 00 00 02 FF");
        let sum: u16 = b.dpi[3..50].iter().map(|&x| x as u16).sum();
        assert_eq!((&b.dpi[50..52], sum), (&sum.to_be_bytes()[..], 1 + 0x3F + 0xB0 + 0x60 + 0x10 + 0xC0 + 0x40 + 0x30 + 4 + 9 + 14 + 18 + 31 + 0x75 + 2 + 0xFF + 2));

        // F7 PRO V2: 1200 = step 23, 42000 = 2 x 21000 = step 419 with the flag
        let b = blocks(&PRO);
        assert_eq!((b.dpi[8], b.dpi[16], b.dpi[13], b.dpi[21], b.dpi[6]), (23, 0, 0xA3, 1, 0x20));
        for d in [50u16, 100, 30000, 30100, 42000] {
            let mut r = vec![0u8; 56];
            PRO.put_dpi(&mut r, 7, d);
            assert_eq!(PRO.dpi_at(&r, 7), d);
        }
    }

    #[test]
    fn settings_round_trip() {
        for g in [&V2, &PRO] {
            let b = blocks(g);
            let s = g.settings(&b);
            assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 6, 2, 8));
            assert_eq!(s.dpi, [1200, 2400, 3600, 4800, 8000, g.caps.dpi_max, 0, 0]);
            assert_eq!((s.extras["ripple"], s.extras["angle_snap"], s.extras["nap"], s.extras["sleep"]), (1, 0, 1, 10));
            assert_eq!(s.extras.len(), g.caps.extras.len());
            assert_eq!(g.patch(&b, &s), b);
            // every option and limit passes its own whitelist
            for x in g.caps.extras {
                for (v, _) in x.options {
                    let mut n = s.clone();
                    n.extras.insert(x.key.into(), *v);
                    let w = g.patch(&b, &n);
                    assert_eq!(g.settings(&w), n, "{} {v}", x.key);
                    assert!(w.all().into_iter().zip(b.all()).all(|(w, o)| g.allowed(w, Some(o), &[])), "{} {v}", x.key);
                }
            }
            let mut n = s.clone();
            (n.rate_idx, n.debounce_ms, n.dpi[0], n.dpi[1], n.active_stage) = (1, 20, 50, g.caps.dpi_max, 6);
            let w = g.patch(&b, &n);
            assert_eq!(g.settings(&w), n);
            assert!(w.all().into_iter().zip(b.all()).all(|(w, o)| g.allowed(w, Some(o), &[])));
            assert_eq!((w.dpi[25..50].to_vec(), w.sleep[6]), (b.dpi[25..50].to_vec(), 0xFF), "colours stay");
            // fewer and more stages
            (n.dpi_count, n.active_stage) = (3, KEEP);
            n.dpi[3..].fill(0);
            let w = g.patch(&b, &n);
            assert_eq!((w.dpi[5], w.dpi[24], &w.dpi[11..16], w.dpi[6] & 0x20), (7, 2, &[0; 5][..], 0));
            assert!(g.allowed(&w.dpi, Some(&b.dpi), &[]));
            (n.dpi_count, n.dpi[3]) = (4, 800);
            assert!(g.allowed(&g.patch(&w, &n).dpi, Some(&w.dpi), &[]));
        }
    }

    #[test]
    fn unknown_values_stay() {
        let mut b = blocks(&V2);
        (b.rate[3], b.dpi[8], b.dpi[24], b.sleep[9], b.sleep[10]) = (0x40, 0x4B, 7, 3, 25);
        b.seal();
        let s = V2.settings(&b);
        assert_eq!((s.rate_idx, s.dpi[0], s.active_stage, s.debounce_ms, s.extras.get("nap")), (KEEP, 0, KEEP, DEB_KEEP, None));
        let mut n = s.clone();
        n.dpi[1] = 900;
        n.extras.insert("sleep".into(), 30);
        let w = V2.patch(&b, &n);
        assert_eq!((w.rate[3], w.dpi[8], w.dpi[16], w.dpi[24], w.sleep[9], w.sleep[10]), (0x40, 0x4B, 4, 7, 3, 25));
        assert!(V2.allowed(&w.dpi, Some(&b.dpi), &[]) && V2.allowed(&w.sleep, Some(&b.sleep), &[]));
        check_settings(&CAPS, CAPS.dpi_max, &for_check(&n, &s), &s).unwrap();
        // a stage that is added needs a DPI
        (n.dpi_count, n.active_stage) = (5, 1);
        let five = V2.settings(&V2.patch(&b, &n));
        n.dpi_count = 6;
        n.dpi[5] = 0;
        assert!(check_settings(&CAPS, CAPS.dpi_max, &for_check(&n, &five), &five).is_err());
    }

    #[test]
    fn whitelist() {
        for g in [&V2, &PRO] {
            let b = blocks(g);
            for (id, _) in READS {
                assert!(g.allowed(&read_req(id, 5), None, &[]));
                assert!(!g.allowed(&read_req(id, 6), None, &[]) && !g.allowed(&read_req(id, 0), None, &[]));
            }
            for f in [&[ID_READ, 0x0B, 8, 0, 1, 0, 0, 0][..], &[ID_READ, 9, 192, 0, 1, 0, 0, 0], &[ID_READ, 4, 52, 0, 1, 0, 0, 0], &[0xAA; 8], &[], &[0x0C, 6, 2, 0xFD, 5, 0xFA]] {
                assert!(!g.allowed(f, None, &[]) && !g.allowed(f, Some(f), &[]), "{f:02X?}");
            }
            let bad = |r: &Vec<u8>, change: &dyn Fn(&mut Vec<u8>)| {
                let mut w = b.clone();
                let mut f = r.clone();
                change(&mut f);
                match f[0] {
                    ID_RATE => {
                        f[4] = !f[3];
                        w.rate = f;
                    }
                    ID_DPI => w.dpi = f,
                    _ => w.sleep = f,
                }
                w.seal();
                let i = [ID_RATE, ID_DPI, ID_SLEEP].iter().position(|x| *x == r[0]).unwrap();
                assert!(!g.allowed(w.all()[i], Some(b.all()[i]), &[]), "{}", hex(w.all()[i]));
            };
            bad(&b.rate, &|f| f[3] = 0x80); // 8000 Hz elsewhere, unknown here
            bad(&b.rate, &|f| f[5] = 1);
            bad(&b.sleep, &|f| f[3] = 0x10); // light mode
            bad(&b.sleep, &|f| f[4] ^= 1);
            bad(&b.sleep, &|f| f[6] = 1);
            bad(&b.sleep, &|f| f[9] = 3);
            bad(&b.sleep, &|f| f[10] = 1);
            bad(&b.sleep, &|f| f[5] = 0x68);
            bad(&b.dpi, &|f| f[3] = 0x32);
            bad(&b.dpi, &|f| f[5] = 0x7F);
            bad(&b.dpi, &|f| f[5] = 0x2F);
            bad(&b.dpi, &|f| f[5] = 0);
            bad(&b.dpi, &|f| f[7] = 1);
            bad(&b.dpi, &|f| f[14] = 1);
            bad(&b.dpi, &|f| (f[8], f[16]) = (0xFF, 0xFF));
            bad(&b.dpi, &|f| f[24] = 7);
            bad(&b.dpi, &|f| f[25] = 1); // colour
            bad(&b.dpi, &|f| f[49] = 3);
            bad(&b.dpi, &|f| f[55] = 1);
            let mut f = b.dpi.clone();
            f[51] ^= 1;
            assert!(!g.allowed(&f, Some(&b.dpi), &[]));
            assert!(!g.allowed(&b.dpi, Some(&b.sleep), &[]) && !g.allowed(&b.dpi[..52], Some(&b.dpi), &[]));
        }
        // the plain models never get the PRO's x2 flag or packed sensor bytes
        let (b, mut f) = (blocks(&V2).dpi, blocks(&V2));
        f.dpi[6] = 1;
        f.seal();
        assert!(!V2.allowed(&f.dpi, Some(&b), &[]));
    }

    #[test]
    fn reports_from_the_mouse() {
        assert_eq!(parse_note(&[3, 0xAD, 0x10, 4, 0, 0]), Some((0xAD, Some(Note::Stage(4)))));
        assert_eq!(parse_note(&[3, 0xD0, 0x40, 1, 7]), Some((0xD0, Some(Note::Battery(Battery { percent: Some(70), charging: false })))));
        assert_eq!(parse_note(&[3, 0xD0, 0x41, 3, 85]), Some((0xD0, Some(Note::Battery(Battery { percent: Some(85), charging: true })))));
        assert_eq!(parse_note(&[3, 0xA8, 0x50, 0, 4]), Some((0xA8, Some(Note::Ack { ok: true, id: 4 }))));
        assert_eq!(parse_note(&[3, 0xA8, 0x80, 0, 2]), Some((0xA8, Some(Note::Changed))));
        assert_eq!(parse_note(&[3, 0x10, 0x10, 9, 0]), Some((0x10, None)));
        assert_eq!(parse_note(&[3, 0xA8, 0x55, 0, 2]), None);
        assert_eq!(parse_note(&[3, 0xA8]), None);
    }

    #[test]
    fn caps_and_ids() {
        for g in [&V2, &PRO] {
            assert!(!g.caps.verified && g.caps.id.starts_with("vortex"), "main.ts groups the brand by id");
            let ids: Vec<_> = g.models.iter().map(|m| (VID, 0x2200 | m.id as u16)).chain([(VID, PID_DONGLE)]).collect();
            assert_eq!(g.caps.usb_ids, ids);
            assert_eq!(g.caps.models, g.models.iter().map(|m| m.name).collect::<Vec<_>>());
            assert_eq!(g.caps.rates_hz.iter().max(), Some(&1000));
        }
        // 0x10 is the ATLAS 3315 on the same receiver
        assert!(V2.models.iter().chain(PRO.models).all(|m| m.id != 0x10));
    }

    pub struct Sim {
        id: u8,
        profile: u8,
        reports: BTreeMap<(u8, u8), Vec<u8>>,
        ready: Vec<u8>,
        pub events: VecDeque<Vec<u8>>,
        /// Lets `.0` writes through, then ignores (no answer) `.1`.
        ignore: (usize, usize),
        refuse: Option<u8>,
        log: Vec<Vec<u8>>,
    }

    impl Sim {
        pub fn set(&mut self, f: &[u8]) -> Result<(), String> {
            if f[0] == ID_READ {
                self.ready = match f[1] {
                    ID_PROFILE => vec![ID_PROFILE, 9, 0, self.profile, 0, 0, 0, 0, 0],
                    id => self.reports[&(f[4], id)].clone(),
                };
                return Ok(());
            }
            self.log.push(f.to_vec());
            match &mut self.ignore {
                (0, n @ 1..) => {
                    *n -= 1;
                    return Ok(());
                }
                (skip, _) => *skip = skip.saturating_sub(1),
            }
            let no = self.refuse == Some(f[0]);
            self.events.push_back(vec![3, self.id, 0x50, no as u8, f[0]]);
            if !no && f[0] != ID_MACRO {
                self.reports.insert((f[2], f[0]), f.to_vec());
            }
            Ok(())
        }

        pub fn get(&mut self, id: u8) -> Vec<u8> {
            if id == ID_READ { vec![ID_READ, 1, 0, 0, 0, 0, 0, 0] } else { self.ready.clone() }
        }

        fn sent(&mut self) -> Vec<u8> {
            std::mem::take(&mut self.log).iter().map(|f| f[0]).collect()
        }
    }

    /// Each test has a model of its own: the macro file is kept per model.
    fn sim(g: &'static Group, model: usize) -> (IgnixV2, Ctx) {
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let mut d = IgnixV2::new(g);
        d.model = Some(&g.models[model]);
        let mut reports = BTreeMap::new();
        for p in 1..=5 {
            let mut b = blocks(g);
            b.profile = p;
            b.seal();
            let mut keys_raw = vec![0u8; 59];
            for k in 0..18 {
                keys_raw[3 + 3 * k] = [2, 3, 4, 5, 6, 1, 1, 1, 60, 13, 1, 1, 1, 1, 1, 1, 9, 10][k];
            }
            if d.model.unwrap().swapped {
                (keys_raw[12], keys_raw[15]) = (6, 5);
            }
            for r in [b.rate, b.dpi, b.sleep, keys::build(&keys_raw, p, &[])] {
                reports.insert((p, r[0]), r);
            }
        }
        let id = g.models[model].id;
        d.sim = Some(Sim { id, profile: 1, reports, ready: vec![], events: VecDeque::new(), ignore: (0, 0), refuse: None, log: vec![] });
        d.read_all(&cx);
        (d, cx)
    }

    fn tap(code: u8, ms: u16) -> Macro {
        let e = |down| MacroEvent { kind: MacroKind::Key, code, down, delay: ms };
        Macro { name: "m".into(), events: vec![e(true), e(false)] }
    }

    #[test]
    fn simulated_settings() {
        let (mut d, cx) = sim(&V2, 1);
        macro_rules! sim { () => { d.sim.as_mut().unwrap() } }
        let s = cx.state();
        assert_eq!((s.profile, s.buttons, s.responding), (Some(1), Some(DEFAULT_BUTTONS), true));
        assert!(sim!().sent().is_empty(), "reading writes nothing");
        let cur = s.settings.unwrap();
        d.apply_settings(&cx, cur.clone()).unwrap();
        assert!(sim!().sent().is_empty());
        let mut n = cur.clone();
        (n.rate_idx, n.dpi[5]) = (3, 10050);
        d.apply_settings(&cx, n.clone()).unwrap();
        assert_eq!((sim!().sent(), cx.state().settings), (vec![ID_RATE, ID_DPI], Some(n.clone())));
        // one write lost: sent again
        sim!().ignore = (0, 1);
        n.debounce_ms = 4;
        d.apply_settings(&cx, n.clone()).unwrap();
        assert_eq!(sim!().sent(), [ID_SLEEP; 2]);
        // all lost: an error, and State shows the truth
        sim!().ignore = (0, 3);
        let mut x = n.clone();
        x.active_stage = 1;
        assert_eq!(d.apply_settings(&cx, x.clone()), Err(MISMATCH.into()));
        assert_eq!((sim!().sent(), cx.state().settings), (vec![ID_DPI; 3], Some(n.clone())));
        // refused: not sent again
        sim!().refuse = Some(ID_DPI);
        assert!(d.apply_settings(&cx, x.clone()).unwrap_err().contains("menolak"));
        assert_eq!(sim!().sent(), [ID_DPI]);
        for f in [|s: &mut Settings| s.dpi[0] = 30050, |s: &mut Settings| s.rate_idx = 5, |s: &mut Settings| s.debounce_ms = 5, |s: &mut Settings| s.dpi_count = 7] {
            let mut x = n.clone();
            f(&mut x);
            assert!(d.apply_settings(&cx, x).is_err());
        }
        // the mouse switched profile
        sim!().profile = 3;
        assert_eq!(d.apply_settings(&cx, x), Err(OTHER_PROFILE.into()));
        assert_eq!(cx.state().profile, Some(3));
        assert!(sim!().sent().is_empty());
        // and tells about its DPI button and battery
        sim!().events.extend([vec![3, 0xAF, 0x10, 5, 0], vec![3, 0xAF, 0x40, 1, 6]]);
        d.pump(&cx);
        let s = cx.state();
        assert_eq!((s.settings.unwrap().active_stage, s.battery), (5, Some(Battery { percent: Some(60), charging: false })));
        // another mouse talks on the receiver: nothing more goes there
        d.dongle = true;
        sim!().events.push_back(vec![3, 0x10, 0x40, 1, 60]);
        d.pump(&cx);
        assert!(d.model.is_none() && !cx.state().responding);
        assert!(d.apply_buttons(&cx, DEFAULT_BUTTONS).is_err());
    }

    #[test]
    fn simulated_buttons_and_macros() {
        let _ = std::fs::remove_dir_all(IgnixV2::folder().unwrap());
        let (mut d, cx) = sim(&V2, 0);
        macro_rules! sim { () => { d.sim.as_mut().unwrap() } }
        let mut b = DEFAULT_BUTTONS;
        (b[1], b[5]) = ([0x10, 1, 6, 0], [0x30, 0xE9, 0, 0]);
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!((sim!().sent(), cx.state().buttons), (vec![ID_BUTTONS], Some(b)));
        assert_eq!(keys::record(&sim!().reports[&(1, 8)], 8), [60, 0, 0], "the unnamed record stays");
        for i in [0, 6, 7] {
            let mut x = b;
            x[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, x).is_err(), "{i}");
        }
        // saving keeps a macro for later, a button puts it in the mouse
        let mut m = b;
        m[3] = [0x70, 2, 5, 0];
        assert!(d.apply_buttons(&cx, m).unwrap_err().contains("kosong"));
        d.upload_macro(&cx, &[None, None, Some(tap(4, 20))], &[]).unwrap();
        assert!(sim!().sent().is_empty());
        d.apply_buttons(&cx, m).unwrap();
        assert_eq!((cx.state().buttons, sim!().log[0][3 + 3 * 3..][..3].to_vec(), sim!().log[1][..9].to_vec()), (Some(m), vec![18, 0, 4], vec![9, 64, 4, 0, 0, 0xFF, 0, 0, 5]));
        assert_eq!(sim!().sent(), [ID_BUTTONS, ID_MACRO, ID_MACRO, ID_MACRO]);
        // only the repeat count: the table is the same
        m[3] = [0x70, 2, 6, 0];
        d.apply_buttons(&cx, m).unwrap();
        assert_eq!((sim!().sent(), cx.state().buttons), (vec![ID_MACRO; 3], Some(m)));
        // saved again with other keys: the button gets it, unless it was to stay as it is
        let other = [None, None, Some(tap(5, 20))];
        assert!(d.upload_macro(&cx, &other, &[2]).is_err());
        d.upload_macro(&cx, &other, &[]).unwrap();
        assert_eq!(sim!().sent(), [ID_MACRO; 3]);
        d.upload_macro(&cx, &other, &[2]).unwrap();
        assert!(sim!().sent().is_empty());
        // after a restart the file still says what is on the button
        d.stores = None;
        d.read_all(&cx);
        assert_eq!(cx.state().buttons, Some(m));

        // a refused macro: table and file are as before
        sim!().refuse = Some(ID_MACRO);
        let mut x = m;
        x[4] = [0x70, 2, 1, MACRO_MODE_HOLD];
        assert!(d.apply_buttons(&cx, x).unwrap_err().contains("menolak"));
        assert_eq!((cx.state().buttons, d.store().bound.len()), (Some(m), 1));
        // one that was known and may be broken now is not claimed any more
        x = m;
        x[3] = [0x70, 2, 9, 0];
        assert!(d.apply_buttons(&cx, x).is_err());
        assert_eq!(cx.state().buttons.unwrap()[3], [super::super::RAW_BUTTON, 18, 0, 4]);
        sim!().refuse = None;
        sim!().sent();
        // a table that does not arrive
        sim!().ignore = (0, 2);
        let now = cx.state().buttons.unwrap();
        x = now;
        x[2] = [0; 4];
        assert!(d.apply_buttons(&cx, x).unwrap_err().contains("read-back"));
        assert_eq!(cx.state().buttons, Some(now));
        assert!(std::fs::read_dir(std::env::temp_dir().join(format!("wisp-{}-{}/mouse-backup", CAPS.id, std::process::id()))).unwrap().count() >= 1);
    }

    #[test]
    fn r1_has_back_and_forward_the_other_way() {
        let (mut d, cx) = sim(&V2, 4);
        assert_eq!(cx.state().buttons, Some(DEFAULT_BUTTONS));
        let mut b = DEFAULT_BUTTONS;
        b[3] = [0; 4];
        d.apply_buttons(&cx, b).unwrap();
        let raw = d.sim.as_ref().unwrap().reports[&(1, 8)].clone();
        assert_eq!((keys::record(&raw, 3), keys::record(&raw, 4)), ([6, 0, 0], [1, 0, 0]));
        // no DPI button to change on this one
        b[5] = [0; 4];
        assert!(d.apply_buttons(&cx, b).is_err());
    }
}
