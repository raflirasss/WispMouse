//! Vortex Series Inno X3 Pro (373E:002D cable, 373E:002E 8K receiver).
//!
//! Protocol: built only from the official web driver linked on vortexseries.net ("MOUSE HUB", class `am` and its
//! device page, model table `env-models.json`), read as text, never run. Not tested on a real mouse yet.
//! - one feature report, ID 0, 64 data bytes: `status 0 dev len page cmd params..`. No checksum.
//! - dev 2 = the mouse (cable or receiver), 0 = the receiver, 1 = "which mouse is behind you"
//! - status in the reply: 0xA1 done, lower = busy (read again), higher = error (send again)
//! - settings and buttons are kept per profile (1..3): the first parameter is the profile
//! - on its own the mouse sends input report 4: `01 stage ..` DPI button, `06 0/1` mouse gone / back, `07` LOD and
//!   `08` polling changed
//!
//! Everything can be read back: settings, buttons and macros.
//!
//! What we send is limited by `allowed()`. Never page 0 cmd 00 (factory default), cmd 0D (reset profile), page 0xB0
//! (bootloader), macro delete, anything but a version read to the receiver, or 8000 Hz. The web driver hides the
//! lighting tab for this model (`LightEnablePID` is empty) and only shows the DPI colours, so there is no lighting here.

use std::thread::sleep;
use std::time::Duration;

use super::inno::{hex_text, save_backup};
use super::{check_settings, ButtonAction, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, NO_ONBOARD, OTHER_PROFILE, RAW_BUTTON, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{
    Battery, Button, Firmware, MacroEvent, MacroKind, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE,
};

const VID: u16 = 0x373E;
const PID_WIRED: u16 = 0x002D;
const PID_DONGLE: u16 = 0x002E;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

const LEN: usize = 64;
type Frame = [u8; LEN];

const DONE: u8 = 0xA1;
const MOUSE: u8 = 2;
const RECEIVER: u8 = 0;
const BEHIND: u8 = 1;
const READ: u8 = 0x80;

/// (page, command); reading adds `READ` to the command.
type Cmd = (u8, u8);
const VERSION: Cmd = (0, 0x01);
const BATTERY: Cmd = (0, 0x03);
const PROFILE: Cmd = (0, 0x05);
const SLEEP: Cmd = (0, 0x07);
const DEBOUNCE: Cmd = (0, 0x08);
const MOUSE_ID: Cmd = (0, 0x0B);
const RATE: Cmd = (1, 0x00);
const DPI: Cmd = (1, 0x01);
const STAGE: Cmd = (1, 0x02);
const ANGLE: Cmd = (1, 0x04);
const LOD: Cmd = (1, 0x08);
const MOTION: Cmd = (1, 0x09);
const RIPPLE: Cmd = (1, 0x0A);
const BUTTON: Cmd = (3, 0x00);
const MACRO_SIZE: Cmd = (4, 0x01);
const MACRO_DATA: Cmd = (4, 0x03);

const PROFILES: u8 = 3;
const STAGES: usize = 6;
const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 42000;
const DPI_STEP: u16 = 50;
const DEBOUNCE_MAX: u8 = 15;
/// Hz and wire code (`Ye`). 8000 Hz (0x80) is left out on purpose.
const RATES: [(u16, u8); 6] = [(125, 8), (250, 4), (500, 2), (1000, 1), (2000, 0x20), (4000, 0x40)];
static RATES_HZ: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
/// Rates over the cable (`PollingRateWired`).
const CABLE_RATES: usize = 4;
/// The web driver writes 65535 for "never" and reads 0 and 0xFF00 as that too.
const SLEEP_OFF: u16 = 0xFFFF;
const SLEEPS: &[(u16, &str)] =
    &[(15, "15 dtk"), (60, "1 mnt"), (180, "3 mnt"), (300, "5 mnt"), (600, "10 mnt"), (1800, "30 mnt"), (SLEEP_OFF, "Tidak pernah")];
/// Below 1 mm: tenths with the high bit set.
const LODS: &[(u16, &str)] = &[(0x87, "0,7 mm"), (1, "1 mm"), (2, "2 mm")];
/// Polling, stage or DPI that cannot be shown: nothing selected, kept unless picked.
const KEEP: u8 = 0;
/// Debounce that cannot be shown ("? ms" in the window).
const DEB_KEEP: u8 = u8::MAX;
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

static EXTRAS: [Extra; 5] = [
    Extra { key: "lod", label: "Lift-off distance", options: LODS },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEPS },
];

// ---------- buttons ----------

/// Button numbers in the mouse: left 1, right 2, middle 3, back 4, forward 5, as the window's slots 0..5.
const BUTTONS: usize = 5;
/// Type, length, then up to 10 bytes.
type Record = [u8; 12];
const T_OFF: u8 = 0;
const T_CLICK: u8 = 1;
const T_MULTI: u8 = 2;
const T_KEY: u8 = 4;
const T_MEDIA: u8 = 5;
const T_DPI: u8 = 7;
const T_MACRO: u8 = 16; // n times; 17 while held, 18 until pressed again

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The web driver's list (`KeyOptions`), without DPI lock, which needs a value the window cannot ask for.
static ACTIONS: &[ButtonAction] = &[
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Klik kiri ganda", [RAW_BUTTON, T_MULTI, 1, 1]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Kecerahan layar +", [0x30, 0x6F, 0, 0]),
    action("Media", "Kecerahan layar −", [0x30, 0x70, 0, 0]),
];

fn record(typ: u8, data: &[u8]) -> Record {
    let mut r = [0u8; 12];
    r[0] = typ;
    r[1] = data.len() as u8;
    r[2..2 + data.len()].copy_from_slice(data);
    r
}

/// The record of a window action, as `jt` builds it; None for one this mouse does not have.
fn encode(b: &Button) -> Option<Record> {
    Some(match *b {
        // one modifier at most (a radio button in the web driver)
        [0x10, mods, key @ 4..=231, 0] if mods.count_ones() <= 1 => record(T_KEY, &[mods, key]),
        [0x70, slot, n @ 1..=255, MACRO_MODE_COUNT] if (slot as usize) < MACRO_SLOTS => record(T_MACRO, &[0, slot + 1, n]),
        [0x70, slot, 1, m @ (MACRO_MODE_HOLD | MACRO_MODE_TOGGLE)] if (slot as usize) < MACRO_SLOTS => {
            record(T_MACRO + if m == MACRO_MODE_HOLD { 1 } else { 2 }, &[0, slot + 1])
        }
        _ if !ACTIONS.iter().any(|a| a.code == *b) => return None,
        [0x20, mask, ..] => record(T_CLICK, &[[1, 2, 4, 8, 16].iter().position(|m| *m == mask)? as u8 + 1]),
        [0x21, 0x38, 1, _] => record(T_CLICK, &[16]),
        [0x21, ..] => record(T_CLICK, &[17]),
        [0xF0, _, n, _] => record(T_DPI, &[n + 5]), // DPIStageCycleUp 6, DPIStageCycleDown 7
        [0x30, lo, hi, _] => record(T_MEDIA, &[hi, lo]),
        [RAW_BUTTON, ..] => record(T_MULTI, &[1, 1, 2, 0, 100]),
        _ => record(T_OFF, &[]),
    })
}

/// The window's code of a record; one without a name becomes `[RAW_BUTTON, ..]`, which is shown but never written.
fn decode(r: &Record) -> Button {
    let guess = match *r {
        [T_KEY, 2, mods, key, ..] => [0x10, mods, key, 0],
        [T_MACRO, 3, 0, id @ 1..=255, n, ..] => [0x70, id - 1, n, MACRO_MODE_COUNT],
        [17, 2, 0, id @ 1..=255, ..] => [0x70, id - 1, 1, MACRO_MODE_HOLD],
        [18, 2, 0, id @ 1..=255, ..] => [0x70, id - 1, 1, MACRO_MODE_TOGGLE],
        _ => ACTIONS.iter().find(|a| encode(&a.code) == Some(*r)).map_or([0xFF; 4], |a| a.code),
    };
    if encode(&guess) == Some(*r) {
        return guess;
    }
    let raw = [RAW_BUTTON, r[0], r[2], r[3]];
    // never the code of a named action
    if ACTIONS.iter().any(|a| a.code == raw) { [RAW_BUTTON, 0xFF, r[2], r[3]] } else { raw }
}

// ---------- macros ----------

const MACRO_SLOTS: usize = 3;
/// The web driver has no limit of its own: the mouse refuses a size it cannot hold. Kept small here.
const MACRO_MAX_EVENTS: usize = 50;
/// Bytes per packet when writing (`m=51`) and reading (`d=50`).
const CHUNK_W: usize = 51;
const CHUNK_R: usize = 50;
/// More than this in a slot is not something to read or put back.
const MACRO_BYTES: usize = 4096;

/// The macro's bytes, as `gl` builds them: `02 key` / `03 key` down and up, `09 mask` / `0A mask` for modifiers,
/// `01 mask` / `01 00` mouse buttons, `20 ms` or `21 hi lo` waits.
fn encode_macro(name: &str, events: &[MacroEvent]) -> Result<Vec<u8>, String> {
    if events.is_empty() || events.len() > MACRO_MAX_EVENTS {
        return Err(format!("macro \"{name}\" harus berisi 1–{MACRO_MAX_EVENTS} event"));
    }
    let (mut out, mut held) = (Vec::new(), None);
    for e in events {
        match e.kind {
            MacroKind::Key if (224..=231).contains(&e.code) => out.extend([if e.down { 9 } else { 10 }, 1 << (e.code - 224)]),
            MacroKind::Key if (4..224).contains(&e.code) => out.extend([if e.down { 2 } else { 3 }, e.code]),
            MacroKind::Mouse if [1, 2, 4, 8, 16].contains(&e.code) => {
                // the mouse knows only "all buttons up"
                if e.down && held.is_some() || !e.down && held != Some(e.code) {
                    return Err(format!("macro \"{name}\": mouse ini hanya bisa menahan satu tombol mouse sekaligus"));
                }
                held = e.down.then_some(e.code);
                out.extend([1, if e.down { e.code } else { 0 }]);
            }
            _ => return Err(format!("macro \"{name}\" berisi tombol yang tidak dikenal")),
        }
        match e.delay {
            0 => {}
            d @ 1..=255 => out.extend([0x20, d as u8]),
            d => out.extend([0x21, (d >> 8) as u8, d as u8]),
        }
    }
    Ok(out)
}

// ---------- frames ----------

fn frame(dev: u8, len: u8, (page, cmd): Cmd, params: &[u8]) -> Frame {
    let mut f = [0u8; LEN];
    (f[2], f[3], f[4], f[5]) = (dev, len, page, cmd);
    f[6..6 + params.len()].copy_from_slice(params);
    f
}

fn read((page, cmd): Cmd, len: u8, params: &[u8]) -> Frame {
    frame(MOUSE, len, (page, cmd | READ), params)
}

/// Writing sends as many parameters as `len` says.
fn write(cmd: Cmd, params: &[u8]) -> Frame {
    frame(MOUSE, params.len() as u8, cmd, params)
}

fn read_button(profile: u8, n: u8) -> Frame {
    read(BUTTON, 15, &[profile, n, 0, 0xFF, 10])
}

fn write_button(profile: u8, n: u8, r: &Record) -> Frame {
    let mut p = vec![profile, n, 0];
    p.extend(&r[..2 + (r[1] as usize).min(10)]);
    write(BUTTON, &p)
}

fn write_dpi(profile: u8, count: u8, dpi: &[(u16, u16); STAGES]) -> Frame {
    let mut p = vec![0u8; 26];
    (p[0], p[1]) = (profile, count);
    for (i, (x, y)) in dpi.iter().take(count as usize).enumerate() {
        p[2 + 4 * i..4 + 4 * i].copy_from_slice(&x.to_be_bytes());
        p[4 + 4 * i..6 + 4 * i].copy_from_slice(&y.to_be_bytes());
    }
    write(DPI, &p)
}

fn macro_size(id: u8, size: usize) -> Frame {
    let mut p = vec![0, id];
    p.extend((size as u32).to_be_bytes());
    write(MACRO_SIZE, &p)
}

fn macro_chunk(cmd: Cmd, id: u8, at: usize, len: usize, data: &[u8]) -> Frame {
    let mut p = vec![0, id];
    p.extend((at as u32).to_be_bytes());
    p.push(len as u8);
    p.extend(data);
    frame(MOUSE, 7 + len as u8, cmd, &p)
}

/// The only frames this driver sends. Button records other than the window's actions, and stage tables with a DPI the
/// window could not pick, pass only as they were read (`X3Pro::restore`).
fn allowed(f: &Frame) -> bool {
    let [s, z, dev, len, page, cmd, p @ ..] = f;
    let len = *len as usize;
    if *s != 0 || *z != 0 || len > p.len() {
        return false;
    }
    let profile = (1..=PROFILES).contains(&p[0]);
    let only = |n: usize| p[n..].iter().all(|&b| b == 0);
    let id = p[0] == 0 && (1..=MACRO_SLOTS as u8).contains(&p[1]);
    let at = u32::from_be_bytes([p[2], p[3], p[4], p[5]]) as usize;
    let n = p[6] as usize;
    if *dev != MOUSE {
        return match (*dev, *page, *cmd) {
            (RECEIVER, 0, 0x81) => len == 16 && only(0),
            (BEHIND, 0, 0x8B) => len == 6 && p[0] == 2 && only(1),
            _ => false,
        };
    }
    if cmd & READ != 0 {
        // `len` of a read counts the reply; what is asked for is in the first parameters
        return match ((*page, cmd & !READ), len) {
            (VERSION, 16) | (BATTERY, 2) | (PROFILE, 1) => only(0),
            (SLEEP, 3) | (DEBOUNCE | RATE | STAGE | ANGLE | LOD | MOTION | RIPPLE, 2) => profile && only(1),
            (DPI, 10) => profile && p[1] == STAGES as u8 && only(2),
            (BUTTON, 15) => profile && (1..=BUTTONS as u8).contains(&p[1]) && p[2..5] == [0, 0xFF, 10] && only(5),
            (MACRO_SIZE, 6) => id && only(2),
            (MACRO_DATA, l) => id && (1..=CHUNK_R).contains(&n) && l == 7 + n && at <= MACRO_BYTES - n && only(7),
            _ => false,
        };
    }
    if !only(len) {
        return false;
    }
    match ((*page, *cmd), len) {
        (PROFILE, 1) => profile,
        (SLEEP, 3) => profile && SLEEPS.iter().any(|(s, _)| p[1..3] == s.to_be_bytes()),
        (DEBOUNCE, 2) => profile && p[1] <= DEBOUNCE_MAX,
        (RATE, 2) => profile && RATES.iter().any(|(_, c)| *c == p[1]),
        (LOD, 2) => profile && LODS.iter().any(|(c, _)| *c == p[1] as u16),
        (ANGLE | MOTION | RIPPLE, 2) => profile && p[1] <= 1,
        (STAGE, 2) => profile && (1..=STAGES as u8).contains(&p[1]),
        (DPI, 26) => {
            let count = p[1] as usize;
            let ok = |d: &[u8]| dpi_ok(u16::from_be_bytes([d[0], d[1]]));
            profile && (1..=STAGES).contains(&count) && p[2..2 + 4 * count].chunks(2).all(ok) && only(2 + 4 * count)
        }
        (BUTTON, l @ 5..=15) => {
            let mut r = [0u8; 12];
            r[..l - 3].copy_from_slice(&p[3..l]);
            profile && (2..=BUTTONS as u8).contains(&p[1]) && p[2] == 0 && l == 5 + p[4] as usize && encode(&decode(&r)) == Some(r)
        }
        (MACRO_SIZE, 6) => id && (1..=MACRO_BYTES).contains(&at),
        (MACRO_DATA, l) => id && (1..=CHUNK_W).contains(&n) && l == 7 + n && at <= MACRO_BYTES - n,
        _ => false,
    }
}

fn dpi_ok(d: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&d) && d % DPI_STEP == 0
}

// ---------- settings ----------

/// The settings of one profile as the mouse stores them.
#[derive(Clone, Debug, PartialEq)]
struct Raw {
    count: u8,
    dpi: [(u16, u16); STAGES],
    stage: u8,
    rate: u8,
    debounce: u8,
    sleep: u16,
    lod: u8,
    angle: u8,
    motion: u8,
    ripple: u8,
}

impl Raw {
    fn settings(&self) -> Settings {
        let mut dpi = [0u16; crate::protocol::STAGES];
        for (d, (x, _)) in dpi.iter_mut().zip(self.dpi).take(self.count as usize) {
            *d = if dpi_ok(x) { x } else { 0 };
        }
        let sleep = if [0, 0xFF00].contains(&self.sleep) { SLEEP_OFF } else { self.sleep };
        let stored = [
            ("lod", self.lod as u16),
            ("motion_sync", self.motion as u16),
            ("angle_snap", self.angle as u16),
            ("ripple", self.ripple as u16),
            ("sleep", sleep),
        ];
        let known = |(k, v): &(&str, u16)| EXTRAS.iter().any(|x| x.key == *k && x.options.iter().any(|(o, _)| o == v));
        // 0x10 is 1000 Hz too (`i[8]==16&&(i[8]=1)`)
        let rate = if self.rate == 0x10 { 1 } else { self.rate };
        Settings {
            rate_idx: RATES.iter().position(|(_, c)| *c == rate).map_or(KEEP, |i| i as u8 + 1),
            dpi_count: self.count,
            active_stage: if (1..=self.count).contains(&self.stage) { self.stage } else { KEEP },
            dpi,
            scroll_reversed: false,
            debounce_ms: if self.debounce <= DEBOUNCE_MAX { self.debounce } else { DEB_KEEP },
            extras: stored.into_iter().filter(known).map(|(k, v)| (k.to_string(), v)).collect(),
        }
    }

    /// `self` with the fields of `new` that differ from what the window was shown.
    fn patch(&self, new: &Settings) -> Raw {
        let (cur, mut r) = (self.settings(), self.clone());
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            r.rate = RATES[new.rate_idx as usize - 1].1;
        }
        r.count = new.dpi_count;
        if new.active_stage != KEEP {
            r.stage = new.active_stage;
        }
        r.stage = r.stage.min(r.count);
        r.dpi[r.count as usize..].fill((0, 0));
        for i in 0..r.count as usize {
            if new.dpi[i] != cur.dpi[i] && new.dpi[i] != 0 {
                r.dpi[i] = (new.dpi[i], new.dpi[i]); // Y = X: separate axes are off for this model
            }
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            r.debounce = new.debounce_ms;
        }
        for (k, v) in new.extras.iter().filter(|(k, v)| cur.extras.get(*k) != Some(*v)) {
            match k.as_str() {
                "lod" => r.lod = *v as u8,
                "motion_sync" => r.motion = *v as u8,
                "angle_snap" => r.angle = *v as u8,
                "ripple" => r.ripple = *v as u8,
                "sleep" => r.sleep = *v,
                _ => {}
            }
        }
        r
    }

    /// The writes from `self` to `want`. Choosing a stage, or another number of stages (`setDPIStageNum`), is followed by
    /// the stage table, like the web driver does.
    fn writes(&self, want: &Raw, p: u8) -> Vec<Frame> {
        let mut out = Vec::new();
        for (cmd, old, new) in [
            (RATE, self.rate, want.rate),
            (DEBOUNCE, self.debounce, want.debounce),
            (LOD, self.lod, want.lod),
            (ANGLE, self.angle, want.angle),
            (MOTION, self.motion, want.motion),
            (RIPPLE, self.ripple, want.ripple),
            (STAGE, self.stage, want.stage),
        ] {
            if old != new {
                out.push(write(cmd, &[p, new]));
            }
        }
        if self.sleep != want.sleep {
            let [hi, lo] = want.sleep.to_be_bytes();
            out.push(write(SLEEP, &[p, hi, lo]));
        }
        if self.dpi != want.dpi || self.count != want.count || self.stage != want.stage {
            out.push(write_dpi(p, want.count, &want.dpi));
        }
        out
    }
}

/// `new` for `check_settings`, with valid values where KEEP stands for "as it is" (not for a stage that is added).
fn for_check(new: &Settings, cur: &Settings) -> Settings {
    let mut s = new.clone();
    s.active_stage = s.active_stage.max(1);
    s.rate_idx = s.rate_idx.max(1);
    s.dpi.iter_mut().take(cur.dpi_count as usize).filter(|d| **d == 0).for_each(|d| *d = DPI_MIN);
    if s.debounce_ms == DEB_KEEP {
        s.debounce_ms = 0;
    }
    s
}

pub static CAPS: Caps = Caps {
    id: "vortex-x3pro",
    name: "Inno X3 Pro",
    models: &["Inno X3 Pro"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    rates_hz: &RATES_HZ,
    debounce_max: DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: true,
    macros: true,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard {
        // the web driver can remap the left button too; kept locked so a click is never lost
        remappable: &[1, 2, 3, 4],
        button_actions: ACTIONS,
        macro_slots: MACRO_SLOTS as u8,
        macro_min_events: 1,
        macro_max_events: MACRO_MAX_EVENTS as u8,
        macro_max_delay: u16::MAX,
        macro_modes: &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE],
        macro_max_count: 255,
        macro_readable: true,
        // one modifier and one key
        combo_max_keys: 2,
        stages_editable: true,
        profiles: PROFILES,
        ..NO_ONBOARD
    },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[(VID, PID_WIRED), (VID, PID_DONGLE)],
};

// ---------- driver ----------

#[derive(Default)]
pub struct X3Pro {
    dev: Option<hid::Device>,
    /// The other collections of the mouse: one of them sends input report 4.
    listen: Vec<hid::Device>,
    wired: bool,
    present: (bool, bool),
    /// The receiver said which mouse it belongs to.
    ours: bool,
    firmware: Option<(String, String)>,
    /// Frames that may go back although `allowed` does not know them: what was read before a write.
    restore: Vec<Frame>,
    /// The mouse said something changed that is not in the message.
    reread: bool,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

fn plugged() -> (bool, bool) {
    (hid::present(VID, PID_WIRED), hid::present(VID, PID_DONGLE))
}

impl X3Pro {
    fn set(&mut self, f: &Frame) -> Result<(), String> {
        if !allowed(f) && !self.restore.contains(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist Inno X3 Pro", &f[..16]));
        }
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return s.set(f);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(0, f)
    }

    /// The reply without its report ID byte.
    fn get(&mut self) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(s) = self.sim.as_mut() {
            return Ok(s.get());
        }
        let r = self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(0)?;
        Ok(r[1..].to_vec())
    }

    /// Like `retrySetGet`: wait 20 ms, read; busy = read again (30 times), error = send again. The reply has to repeat
    /// the command, so an answer to an earlier request is not taken for this one.
    fn xfer(&mut self, f: &Frame) -> Result<Vec<u8>, String> {
        for _ in 0..3 {
            self.set(f)?;
            for _ in 0..30 {
                self.wait(20);
                let r = self.get()?;
                match r.first() {
                    Some(&DONE) if r.len() == LEN && r[5] == f[5] => return Ok(r),
                    Some(&s) if s > DONE => break,
                    _ => {}
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn wait(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    fn profile(&mut self) -> Result<u8, String> {
        let p = self.xfer(&read(PROFILE, 1, &[]))?[6];
        if (1..=PROFILES).contains(&p) { Ok(p) } else { Err(format!("profil {p} tidak dikenal")) }
    }

    fn read_raw(&mut self, p: u8) -> Result<Raw, String> {
        let t = self.xfer(&read(DPI, 10, &[p, STAGES as u8]))?;
        let count = t[7];
        if !(1..=STAGES as u8).contains(&count) {
            return Err("tabel DPI tidak terbaca".into());
        }
        let at = |i: usize| u16::from_be_bytes([t[i], t[i + 1]]);
        let mut dpi = [(0, 0); STAGES];
        for (i, d) in dpi.iter_mut().take(count as usize).enumerate() {
            *d = (at(8 + 4 * i), at(10 + 4 * i));
        }
        let s = self.xfer(&read(SLEEP, 3, &[p]))?;
        let mut one = |c| self.xfer(&read(c, 2, &[p])).map(|r| r[7]);
        Ok(Raw {
            count,
            dpi,
            stage: one(STAGE)?,
            rate: one(RATE)?,
            debounce: one(DEBOUNCE)?,
            lod: one(LOD)?,
            angle: one(ANGLE)?,
            motion: one(MOTION)?,
            ripple: one(RIPPLE)?,
            sleep: u16::from_be_bytes([s[7], s[8]]),
        })
    }

    fn read_buttons(&mut self, p: u8) -> Result<[Record; BUTTONS], String> {
        let mut out = [[0u8; 12]; BUTTONS];
        for (i, rec) in out.iter_mut().enumerate() {
            let r = self.xfer(&read_button(p, i as u8 + 1))?;
            let n = r[10] as usize;
            if n > 10 {
                return Err("isi tombol tidak terbaca".into());
            }
            rec[..2 + n].copy_from_slice(&r[9..11 + n]);
        }
        Ok(out)
    }

    /// The bytes in macro slot `id` (1..3); empty when there is none.
    fn read_macro(&mut self, id: u8) -> Result<Vec<u8>, String> {
        let r = self.xfer(&read(MACRO_SIZE, 6, &[0, id]))?;
        let size = u32::from_be_bytes([r[8], r[9], r[10], r[11]]) as usize;
        if size > MACRO_BYTES {
            return Err(format!("ukuran macro {id} tidak dikenal"));
        }
        let mut out = Vec::new();
        while out.len() < size {
            let n = CHUNK_R.min(size - out.len());
            let r = self.xfer(&macro_chunk((MACRO_DATA.0, MACRO_DATA.1 | READ), id, out.len(), n, &[]))?;
            out.extend(&r[13..13 + n]);
        }
        Ok(out)
    }

    fn write_macro(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        self.xfer(&macro_size(id, data.len())).map_err(|_| "mouse menolak ukuran macro itu")?;
        for (i, c) in data.chunks(CHUNK_W).enumerate() {
            self.xfer(&macro_chunk(MACRO_DATA, id, i * CHUNK_W, c.len(), c))?;
        }
        if self.read_macro(id)? == data { Ok(()) } else { Err("read-back tidak cocok dengan yang ditulis".into()) }
    }

    /// The mouse is still on the profile the window shows.
    fn same_profile(&mut self, cx: &Ctx) -> Result<u8, String> {
        let p = self.profile().map_err(|e| format!("baca profil gagal: {e}"))?;
        if cx.state().profile != Some(p) {
            self.read_all(cx);
            return Err(OTHER_PROFILE.into());
        }
        Ok(p)
    }

    fn write_buttons(&mut self, p: u8, old: &[Record; BUTTONS], want: &[Record; BUTTONS]) -> Result<(), String> {
        for i in (0..BUTTONS).filter(|&i| old[i] != want[i]) {
            self.xfer(&write_button(p, i as u8 + 1, &want[i]))?;
        }
        if self.read_buttons(p)? == *want { Ok(()) } else { Err("read-back tidak cocok dengan yang ditulis".into()) }
    }

    /// What is in the mouse now, into State.
    fn load(&mut self, cx: &Ctx) -> Result<(), String> {
        if !self.wired && !self.ours {
            // the receiver names its mouse; the web driver takes 0, its own ids and 0xF024 as "cannot tell"
            let r = self.xfer(&frame(BEHIND, 6, (MOUSE_ID.0, MOUSE_ID.1 | READ), &[2]))?;
            let pid = u16::from_be_bytes([r[10], r[11]]);
            if ![0, PID_WIRED, PID_DONGLE, 0xF024, VID].contains(&pid) {
                return Err(format!("receiver ini dipakai mouse lain ({pid:04X})"));
            }
            self.ours = true;
        }
        if self.firmware.is_none() {
            let dotted = |r: Vec<u8>| format!("{}.{}.{}.{}", r[6], r[7], r[8], r[9]);
            let mouse = dotted(self.xfer(&read(VERSION, 16, &[]))?);
            let receiver = match self.wired {
                true => String::new(),
                false => self.xfer(&frame(RECEIVER, 16, (VERSION.0, VERSION.1 | READ), &[])).map(dotted).unwrap_or_default(),
            };
            self.firmware = Some((mouse, receiver));
        }
        let p = self.profile()?;
        let raw = self.read_raw(p)?;
        let buttons = self.read_buttons(p).ok().map(|b| window(&b));
        let battery = self.battery();
        let (mouse, receiver) = self.firmware.clone().unwrap_or_default();
        cx.update(|s| {
            s.firmware = Some(Firmware { name: CAPS.name.into(), receiver, mouse, model: CAPS.name.into(), max_dpi: DPI_MAX });
            s.profile = Some(p);
            s.settings = Some(raw.settings());
            s.buttons = buttons;
            if battery.is_some() {
                s.battery = battery;
            }
            s.responding = true;
            s.error = None;
        });
        Ok(())
    }

    fn battery(&mut self) -> Option<Battery> {
        let r = self.xfer(&read(BATTERY, 2, &[])).ok()?;
        (r[3] == 2 && r[7] <= 100).then_some(Battery { percent: Some(r[7]), charging: r[6] == 1, ..Battery::now() })
    }

    /// One input report, report ID first.
    fn note(&mut self, cx: &Ctx, r: &[u8]) {
        match *r {
            [4, 1, stage, xh, xl, ..] if stage >= 1 && stage as usize <= STAGES => {
                let x = u16::from_be_bytes([xh, xl]);
                cx.update_event(
                    |s| {
                        if let Some(set) = s.settings.as_mut().filter(|set| stage <= set.dpi_count) {
                            set.active_stage = stage;
                            if dpi_ok(x) {
                                set.dpi[stage as usize - 1] = x;
                            }
                        }
                        s.responding = true;
                    },
                    Event::DpiButton(stage),
                );
            }
            [4, 6, 0, ..] => cx.update(|s| s.responding = false),
            [4, 6, 1, ..] | [4, 7 | 8, ..] => self.reread = true,
            _ => {}
        }
    }
}

/// The five buttons in the window's eight slots; the others are not configurable here and show the stock layout.
fn window(b: &[Record; BUTTONS]) -> [Button; 8] {
    std::array::from_fn(|i| b.get(i).map_or(DEFAULT_BUTTONS[i], decode))
}

impl Driver for X3Pro {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let here = plugged();
        let (cable, dongle) = here;
        if !cable && !dongle {
            return Connect::Absent;
        }
        let mut why = "Mouse terdeteksi, tapi interface konfigurasinya tidak ditemukan (coba colok ulang)".to_string();
        // cable first: it reaches the mouse directly even while the receiver is plugged in
        for (pid, wired) in [(PID_WIRED, true), (PID_DONGLE, false)] {
            let all = hid::collections(VID, pid);
            let Some((path, _)) = all.iter().find(|(_, c)| c.feature_len as usize == LEN + 1) else { continue };
            match hid::Device::open_shared(path) {
                Ok(d) => {
                    // page 1 = the mouse and keyboard collections, which Windows keeps for itself
                    let others = all.iter().filter(|(p, c)| p != path && c.in_len > 0 && c.page != 1);
                    let listen = others.filter_map(|(p, _)| hid::Device::open(p).ok()).collect();
                    *self = X3Pro { dev: Some(d), listen, wired, present: here, ..Default::default() };
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = cable;
                        s.mode = Some(if wired { MODE_CABLE } else { MODE_DONGLE }.into());
                        s.error = None;
                        s.limits = wired.then(|| Limits { rates_hz: Some(RATES_HZ[..CABLE_RATES].to_vec()), ..Default::default() });
                    });
                    return Connect::Ok;
                }
                Err(e) => why = format!("gagal membuka device: {e}"),
            }
        }
        cx.update(|s| s.error = Some(why));
        Connect::Failed
    }

    fn is_open(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.listen.clear();
    }

    fn plug_changed(&mut self) -> bool {
        self.present != plugged()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if let Err(e) = self.load(cx) {
            // a mouse that sleeps or is switched off behind the receiver simply does not answer
            let say = self.wired || e.starts_with("receiver");
            cx.update(|s| {
                s.responding = false;
                if say {
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            });
        }
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let b = self.battery()?;
        cx.update(|s| s.battery = Some(b.clone()));
        Some(b)
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let p = self.same_profile(cx)?;
        let s = self.read_raw(p).map_err(|e| format!("baca setting gagal: {e}"))?.settings();
        cx.update(|st| st.settings = Some(s.clone()));
        Ok(Some(s))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut seen = Vec::new();
        for d in self.dev.iter_mut().filter(|d| d.caps.in_len > 0).chain(self.listen.iter_mut()) {
            let mut buf = [0u8; 256];
            for _ in 0..32 {
                match d.read_timeout(&mut buf, 0) {
                    Ok(n) if n > 0 => seen.push(buf[..n.min(8)].to_vec()),
                    _ => break,
                }
            }
        }
        for r in seen {
            self.note(cx, &r);
        }
        if std::mem::take(&mut self.reread) {
            self.read_all(cx);
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let p = self.same_profile(cx)?;
        let old = self.read_raw(p).map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = old.settings();
        if cx.state().settings.as_ref() != Some(&cur) {
            cx.update(|s| s.settings = Some(cur));
            return Err(STALE.into());
        }
        check_settings(&CAPS, DPI_MAX, &for_check(&new, &cur), &cur)?;
        if self.wired && new.rate_idx != cur.rate_idx && new.rate_idx as usize > CABLE_RATES {
            return Err("Lewat kabel polling mouse ini maksimal 1000 Hz.".into());
        }
        let want = old.patch(&new);
        let writes = old.writes(&want, p);
        if writes.is_empty() {
            return Ok(());
        }
        // what was picked is checked above; a stage the window cannot show goes back as it was read
        self.restore = vec![write_dpi(p, want.count, &want.dpi)];
        let sent = writes.iter().try_for_each(|f| self.xfer(f).map(|_| ()));
        self.restore.clear();
        let mut after = self.read_raw(p);
        if after.as_ref() != Ok(&want) {
            self.wait(300);
            after = self.read_raw(p);
        }
        if let Ok(a) = &after {
            cx.update(|s| s.settings = Some(a.settings()));
        }
        sent.map_err(|e| format!("tulis setting gagal: {e}"))?;
        match after {
            Ok(a) if a == want => Ok(()),
            Ok(_) => Err("read-back tidak cocok dengan yang ditulis".into()),
            Err(e) => Err(format!("read-back gagal: {e}")),
        }
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let p = self.same_profile(cx)?;
        let old = self.read_buttons(p).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let cur = window(&old);
        if cx.state().buttons != Some(cur) {
            cx.update(|s| s.buttons = Some(cur));
            return Err(STALE.into());
        }
        let mut want = old;
        for i in (0..8).filter(|&i| new[i] != cur[i]) {
            if !CAPS.onboard.remappable.contains(&i) {
                return Err(format!("tombol {} tidak boleh diubah", i + 1));
            }
            want[i] = encode(&new[i]).ok_or_else(|| match new[i] {
                [0x10, ..] => "mouse ini hanya menerima satu modifier (Ctrl, Shift, Alt, atau Win) dengan satu tombol".into(),
                _ => format!("aksi tombol {} tidak dikenal", i + 1),
            })?;
            if new[i][0] == 0x70 && self.read_macro(new[i][1] + 1).map_err(|e| format!("baca macro gagal: {e}"))?.is_empty() {
                return Err("Slot macro itu kosong di mouse. Simpan macro ke mouse dulu.".into());
            }
        }
        if want == old {
            return Ok(());
        }
        save_backup(CAPS.id, Some(p), "tombol", old.iter().map(|r| hex_text(r)).collect::<Vec<_>>().into())?;
        let mut r = self.write_buttons(p, &old, &want);
        if let Err(e) = &r {
            self.restore = (1..BUTTONS).map(|i| write_button(p, i as u8 + 1, &old[i])).collect();
            // everything that was to change goes back, written or not
            if self.write_buttons(p, &want, &old).is_err() {
                r = Err(format!("{e}; isi lama tidak bisa dikembalikan"));
            }
            self.restore.clear();
        }
        let now = self.read_buttons(p).ok().map(|b| window(&b));
        cx.update(|s| s.buttons = now);
        r.map_err(|e| format!("tulis tombol gagal: {e}"))
    }

    fn upload_macro(&mut self, _cx: &Ctx, slots: &[Option<Macro>], keep: &[u8]) -> Result<(), String> {
        let mut todo = Vec::new();
        for (slot, m) in slots.iter().enumerate() {
            let Some(m) = m else { continue };
            if slot >= MACRO_SLOTS {
                return Err(format!("maksimal {MACRO_SLOTS} macro"));
            }
            let new = encode_macro(&m.name, &m.events)?;
            let old = self.read_macro(slot as u8 + 1).map_err(|e| format!("baca macro gagal: {e}"))?;
            if new != old {
                if keep.contains(&(slot as u8)) {
                    return Err(format!(
                        "Slot macro {} di mouse berisi macro lain yang dipakai tombol lain. Simpan macro lagi untuk menggantinya.",
                        slot + 1
                    ));
                }
                todo.push((slot as u8 + 1, old, new));
            }
        }
        for (id, old, new) in todo {
            if !old.is_empty() {
                save_backup(CAPS.id, None, &format!("macro{id}"), hex_text(&old).into())?;
            }
            if let Err(e) = self.write_macro(id, &new) {
                let back = old.is_empty() || self.write_macro(id, &old).is_ok();
                return Err(format!("simpan macro gagal: {e}{}", if back { "" } else { "; isi lama tidak bisa dikembalikan" }));
            }
        }
        Ok(())
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        let sent = self.xfer(&write(PROFILE, &[n]));
        self.wait(100);
        let now = self.profile();
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match now {
            Ok(p) if p == n => Ok(()),
            Ok(p) => Err(format!("Mouse tetap di profil {p}.")),
            Err(_) => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }
    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Key, code, down, delay }
    }
    fn click(code: u8, down: bool) -> MacroEvent {
        MacroEvent { kind: MacroKind::Mouse, code, down, delay: 10 }
    }

    /// Computed by hand from the `am` methods.
    #[test]
    fn frames_match_web_driver() {
        for (f, want) in [
            (read(VERSION, 16, &[]), "00 00 02 10 00 81 00 00"),
            (read(BATTERY, 2, &[]), "00 00 02 02 00 83 00 00"),
            (read(PROFILE, 1, &[]), "00 00 02 01 00 85 00 00"),
            (write(PROFILE, &[2]), "00 00 02 01 00 05 02 00"),
            (read(RATE, 2, &[1]), "00 00 02 02 01 80 01 00"),
            (write(RATE, &[1, 0x40]), "00 00 02 02 01 00 01 40"),
            (write(DEBOUNCE, &[3, 15]), "00 00 02 02 00 08 03 0F"),
            (read(SLEEP, 3, &[1]), "00 00 02 03 00 87 01 00"),
            (write(SLEEP, &[1, 7, 8]), "00 00 02 03 00 07 01 07 08"), // 1800 s
            (write(SLEEP, &[1, 0xFF, 0xFF]), "00 00 02 03 00 07 01 FF FF"),
            (write(LOD, &[1, 0x87]), "00 00 02 02 01 08 01 87"),
            (write(MOTION, &[1, 1]), "00 00 02 02 01 09 01 01"),
            (write(RIPPLE, &[1, 0]), "00 00 02 02 01 0A 01 00"),
            (write(ANGLE, &[1, 1]), "00 00 02 02 01 04 01 01"),
            (write(STAGE, &[1, 6]), "00 00 02 02 01 02 01 06"),
            (read(DPI, 10, &[1, 6]), "00 00 02 0A 01 81 01 06"),
            (
                write_dpi(1, 2, &[(400, 400), (42000, 42000), (0, 0), (0, 0), (0, 0), (0, 0)]),
                "00 00 02 1A 01 01 01 02 01 90 01 90 A4 10 A4 10 00 00",
            ),
            (read_button(1, 4), "00 00 02 0F 03 80 01 04 00 FF 0A 00"),
            (write_button(1, 5, &encode(&[0x20, 8, 0, 0]).unwrap()), "00 00 02 06 03 00 01 05 00 01 01 04 00"),
            (write_button(2, 2, &encode(&[0, 0, 0, 0]).unwrap()), "00 00 02 05 03 00 02 02 00 00 00 00"),
            (read(MACRO_SIZE, 6, &[0, 3]), "00 00 02 06 04 81 00 03 00"),
            (macro_size(2, 300), "00 00 02 06 04 01 00 02 00 00 01 2C 00"),
            (macro_chunk((4, 0x83), 1, 50, 50, &[]), "00 00 02 39 04 83 00 01 00 00 00 32 32 00"),
            (macro_chunk(MACRO_DATA, 1, 51, 2, &[2, 4]), "00 00 02 09 04 03 00 01 00 00 00 33 02 02 04 00"),
            (frame(BEHIND, 6, (0, 0x8B), &[2]), "00 00 01 06 00 8B 02 00"),
            (frame(RECEIVER, 16, (0, 0x81), &[]), "00 00 00 10 00 81 00 00"),
        ] {
            let n = want.split(' ').count();
            assert_eq!(hex(&f[..n]), want);
            assert!(f[n..].iter().all(|&b| b == 0), "{want}");
            assert!(allowed(&f), "{want}");
        }
        // a full packet, at the end of the largest macro
        assert!(allowed(&macro_chunk(MACRO_DATA, 3, MACRO_BYTES - CHUNK_W, CHUNK_W, &[0xAA; CHUNK_W])));
    }

    #[test]
    fn never_sent() {
        for f in [
            frame(2, 2, (0, 0), &[0xC0, 1]), // factory default
            frame(0, 2, (0, 0), &[0xC0]),    // the receiver's
            frame(0, 2, (0, 0), &[0xC0, 2]),
            frame(2, 1, (0, 0x0D), &[1]), // reset profile
            frame(2, 1, (0, 0), &[0xB0]), // enter bootloader
            frame(2, 6, (0xB0, 0x80), &[]),
            frame(2, 8, (0xB0, 1), &[]),
            frame(2, 1, (0xB0, 4), &[0xB0]),
            frame(2, 2, (4, 2), &[0, 1]), // delete macro
            frame(0, 2, RATE, &[1, 1]),   // a setting to the receiver
            write(RATE, &[1, 0x80]),      // 8000 Hz
            write(RATE, &[4, 1]),         // profile 4
            write(RATE, &[0, 1]),
            write(DEBOUNCE, &[1, 16]),
            write(LOD, &[1, 3]),
            write(STAGE, &[1, 7]),
            write(SLEEP, &[1, 0, 10]),
            write(MOTION, &[1, 2]),
            write((1, 0x0B), &[1, 1]), // hyper mode
            write((2, 0x01), &[1, 0]), // DPI colours
            write_dpi(1, 1, &[(25, 25); 6]),
            write_dpi(1, 1, &[(400, 42050); 6]),
            write_dpi(1, 6, &[(400, 425); 6]),
            write_button(1, 1, &encode(&[0x20, 2, 0, 0]).unwrap()), // left button
            write_button(1, 6, &encode(&[0x20, 2, 0, 0]).unwrap()),
            write_button(1, 2, &record(8, &[1])), // a type the window has no name for
            write_button(1, 2, &record(T_CLICK, &[9])),
            macro_size(0, 10),
            macro_size(4, 10),
            macro_size(1, 0),
            macro_size(1, 5000),
            macro_chunk(MACRO_DATA, 1, 4090, 10, &[0; 10]),
            macro_chunk((4, 0x83), 1, 0, 51, &[]),
            [0; LEN],
        ] {
            assert!(!allowed(&f), "{}", hex(&f[..16]));
        }
        // a stray byte after the parameters
        let mut f = write(RATE, &[1, 1]);
        f[63] = 1;
        assert!(!allowed(&f));
        assert!(!RATES.iter().any(|r| r.0 > 4000) && !CAPS.verified);
        assert!(CAPS.id.starts_with("vortex"), "main.ts groups the brand by id");
    }

    /// Records as `jt` builds them for its menu entries.
    #[test]
    fn button_records() {
        for (b, want) in [
            ([0x20, 1, 0, 0], "01 01 01"),
            ([0x20, 2, 0, 0], "01 01 02"),
            ([0x20, 4, 0, 0], "01 01 03"),
            ([0x20, 8, 0, 0], "01 01 04"),
            ([0x20, 16, 0, 0], "01 01 05"),
            ([0x21, 0x38, 1, 0], "01 01 10"),
            ([0x21, 0x38, 0xFF, 0], "01 01 11"),
            ([RAW_BUTTON, 2, 1, 1], "02 05 01 01 02 00 64"),
            ([0, 0, 0, 0], "00 00"),
            ([0xF0, 1, 1, 0], "07 01 06"),
            ([0xF0, 1, 2, 0], "07 01 07"),
            ([0x30, 0x83, 1, 0], "05 02 01 83"),
            ([0x30, 0xCD, 0, 0], "05 02 00 CD"),
            ([0x30, 0x23, 2, 0], "05 02 02 23"),
            ([0x10, 1, 6, 0], "04 02 01 06"),  // Ctrl + C
            ([0x10, 0, 58, 0], "04 02 00 3A"), // F1
            ([0x70, 0, 255, 0], "10 03 00 01 FF"),
            ([0x70, 2, 1, 2], "11 02 00 03"),
            ([0x70, 1, 1, 3], "12 02 00 02"),
        ] {
            let r = encode(&b).unwrap();
            assert_eq!(hex(&r[..2 + r[1] as usize]), want);
            assert_eq!(decode(&r), b);
        }
        for a in ACTIONS {
            assert_eq!(decode(&encode(&a.code).unwrap()), a.code, "{}", a.label);
        }
        for b in [
            [0x10, 3, 6, 0], // two modifiers
            [0x70, 3, 1, 0],
            [0x70, 0, 0, 0],
            [0x70, 0, 2, 2],
            [0x21, 0x55, 0, 0],
            [0xF0, 2, 1, 0],
            [RAW_BUTTON, 7, 5, 0],
        ] {
            assert_eq!(encode(&b), None, "{b:?}");
        }
        // DPI lock and a double right click: shown, not named
        assert_eq!(decode(&record(T_DPI, &[5, 3, 0x20, 3, 0x20])), [RAW_BUTTON, 7, 5, 3]);
        assert_eq!(decode(&record(T_MULTI, &[2, 1, 2, 0, 100])), [RAW_BUTTON, 2, 2, 1]);
        // double click with another interval is not the named one
        assert_eq!(decode(&record(T_MULTI, &[1, 1, 2, 0, 50])), [RAW_BUTTON, 0xFF, 1, 1]);
    }

    #[test]
    fn macro_bytes() {
        let ctrl_c = [key(224, true, 10), key(6, true, 300), key(6, false, 0), key(224, false, 65535)];
        assert_eq!(hex(&encode_macro("x", &ctrl_c).unwrap()), "09 01 20 0A 02 06 21 01 2C 03 06 0A 01 21 FF FF");
        assert_eq!(hex(&encode_macro("x", &[click(16, true), click(16, false)]).unwrap()), "01 10 20 0A 01 00 20 0A");
        // releasing one button would release both
        assert!(encode_macro("x", &[click(1, true), click(2, true), click(1, false), click(2, false)]).is_err());
        assert!(encode_macro("x", &[click(1, false)]).is_err());
        assert!(encode_macro("x", &[]).is_err());
        assert_eq!(encode_macro("x", &[key(4, true, 256); MACRO_MAX_EVENTS]).unwrap().len(), 5 * MACRO_MAX_EVENTS);
        assert!(encode_macro("x", &[key(4, true, 1); MACRO_MAX_EVENTS + 1]).is_err());
        assert!(encode_macro("x", &[key(3, true, 1)]).is_err());
    }

    /// A mouse in memory, answering like the web driver expects.
    pub struct Sim {
        profile: u8,
        /// (profile, page, cmd) -> parameters after the profile
        values: std::collections::BTreeMap<(u8, u8, u8), Vec<u8>>,
        buttons: [[Record; BUTTONS]; 3],
        macros: [Vec<u8>; 3],
        behind: u16,
        busy: u8,
        /// Lets `.0` writes through, then ignores `.1`.
        ignore: (usize, usize),
        reply: Vec<u8>,
        log: Vec<Frame>,
    }

    impl Sim {
        fn new() -> Sim {
            let mut values = std::collections::BTreeMap::new();
            for p in 1..=3 {
                let mut table = vec![4];
                for d in [400u16, 800, 1600, 3200, 0, 0] {
                    table.extend([d.to_be_bytes(), d.to_be_bytes()].concat());
                }
                values.insert((p, 1, 1), table);
                for (c, v) in [
                    (RATE, vec![1]),
                    (STAGE, vec![2]),
                    (DEBOUNCE, vec![8]),
                    (LOD, vec![1]),
                    (ANGLE, vec![0]),
                    (MOTION, vec![1]),
                    (RIPPLE, vec![0]),
                    (SLEEP, vec![0, 60]),
                ] {
                    values.insert((p, c.0, c.1), v);
                }
            }
            let stock = std::array::from_fn(|i| encode(&DEFAULT_BUTTONS[i]).unwrap());
            Sim {
                profile: 1,
                values,
                buttons: [stock; 3],
                macros: Default::default(),
                behind: PID_WIRED,
                busy: 0,
                ignore: (0, 0),
                reply: vec![],
                log: vec![],
            }
        }

        pub fn set(&mut self, f: &Frame) -> Result<(), String> {
            let mut r = f.to_vec();
            r[0] = DONE;
            let (page, cmd, p) = (f[4], f[5] & !READ, &f[6..]);
            let reading = f[5] & READ != 0;
            self.busy = 2;
            if !reading {
                self.log.push(*f);
                match &mut self.ignore {
                    (0, n @ 1..) => {
                        *n -= 1;
                        self.reply = r;
                        return Ok(());
                    }
                    (skip, _) => *skip = skip.saturating_sub(1),
                }
            }
            match (f[2], page, cmd, reading) {
                (BEHIND, ..) => r[10..12].copy_from_slice(&self.behind.to_be_bytes()),
                (_, 0, 1, _) => r[6..10].copy_from_slice(&[1, 0, 2, 5]),
                (_, 0, 3, _) => (r[6], r[7]) = (1, 77),
                (_, 0, 5, true) => r[6] = self.profile,
                (_, 0, 5, false) => self.profile = p[0],
                (_, 3, _, true) => r[9..21].copy_from_slice(&self.buttons[p[0] as usize - 1][p[1] as usize - 1]),
                (_, 3, _, false) => {
                    let mut rec = [0; 12];
                    rec[..2 + p[4] as usize].copy_from_slice(&p[3..5 + p[4] as usize]);
                    self.buttons[p[0] as usize - 1][p[1] as usize - 1] = rec;
                }
                (_, 4, 1, true) => r[8..12].copy_from_slice(&(self.macros[p[1] as usize - 1].len() as u32).to_be_bytes()),
                (_, 4, 1, false) => self.macros[p[1] as usize - 1] = vec![0xEE; u16::from_be_bytes([p[4], p[5]]) as usize],
                (_, 4, 3, _) => {
                    let (at, n) = (u16::from_be_bytes([p[4], p[5]]) as usize, p[6] as usize);
                    let m = &mut self.macros[p[1] as usize - 1][at..at + n];
                    if reading {
                        r[13..13 + n].copy_from_slice(m);
                    } else {
                        m.copy_from_slice(&p[7..7 + n]);
                    }
                }
                (_, pg, c, true) => {
                    let v = &self.values[&(p[0], pg, c)];
                    r[7..7 + v.len()].copy_from_slice(v);
                }
                (_, pg, c, false) => {
                    self.values.insert((p[0], pg, c), p[1..f[3] as usize].to_vec());
                }
            }
            self.reply = r;
            Ok(())
        }

        pub fn get(&mut self) -> Vec<u8> {
            let mut r = self.reply.clone();
            if self.busy > 0 {
                self.busy -= 1;
                r[0] = 0xA0;
            }
            r
        }

        fn sent(&mut self) -> Vec<(u8, u8)> {
            std::mem::take(&mut self.log).iter().map(|f| (f[4], f[5])).collect()
        }
    }

    fn sim() -> (X3Pro, Ctx) {
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let mut d = X3Pro { sim: Some(Sim::new()), ..Default::default() };
        d.read_all(&cx);
        (d, cx)
    }

    /// Backup files (`save_backup` keeps the tests' ones here).
    fn backups() -> usize {
        super::super::CONFIG_DIR.get().unwrap().join("mouse-backup").read_dir().map_or(0, |r| r.count())
    }

    #[test]
    fn reads_the_mouse() {
        let (mut d, cx) = sim();
        let s = cx.state();
        let set = s.settings.unwrap();
        assert_eq!((s.profile, s.buttons), (Some(1), Some(DEFAULT_BUTTONS)));
        assert_eq!(s.battery, Some(Battery { percent: Some(77), charging: true, ..Battery::now() }));
        assert_eq!((set.rate_idx, set.dpi_count, set.active_stage, set.debounce_ms), (4, 4, 2, 8));
        assert_eq!(set.dpi, [400, 800, 1600, 3200, 0, 0, 0, 0]);
        assert_eq!(set.extras.get("sleep"), Some(&60));
        assert_eq!(s.firmware.unwrap().mouse, "1.0.2.5");
        assert!(d.sim.as_mut().unwrap().sent().is_empty(), "reading writes nothing");
        // values the window has no choice for stay unknown and are kept
        let v = &mut d.sim.as_mut().unwrap().values;
        for (c, x) in [(RATE, vec![0x80]), (DEBOUNCE, vec![30]), (LOD, vec![9]), (SLEEP, vec![0xFF, 0])] {
            v.insert((1, c.0, c.1), x);
        }
        d.read_all(&cx);
        let set = cx.state().settings.unwrap();
        assert_eq!((set.rate_idx, set.debounce_ms), (KEEP, DEB_KEEP));
        assert_eq!((set.extras.get("lod"), set.extras.get("sleep")), (None, Some(&SLEEP_OFF)));
        let mut n = set.clone();
        n.extras.insert("motion_sync".into(), 0);
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(d.sim.as_mut().unwrap().sent(), [MOTION]);
    }

    #[test]
    fn writes_only_what_changed() {
        let (mut d, cx) = sim();
        let cur = cx.state().settings.unwrap();
        d.apply_settings(&cx, cur.clone()).unwrap();
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        let mut n = cur.clone();
        (n.rate_idx, n.active_stage, n.dpi[3]) = (6, 4, 42000);
        d.apply_settings(&cx, n.clone()).unwrap();
        assert_eq!(cx.state().settings, Some(n));
        let log = std::mem::take(&mut d.sim.as_mut().unwrap().log);
        let table = [(400, 400), (800, 800), (1600, 1600), (42000, 42000), (0, 0), (0, 0)];
        assert_eq!(log, [write(RATE, &[1, 0x40]), write(STAGE, &[1, 4]), write_dpi(1, 4, &table)]);
        // stage 5 is not in use, 8000 Hz does not exist, 425 is not a step
        let bad: [fn(&mut Settings); 4] = [|s| s.active_stage = 5, |s| s.rate_idx = 7, |s| s.dpi[0] = 425, |s| s.debounce_ms = 16];
        for f in bad {
            let mut n = cx.state().settings.unwrap();
            f(&mut n);
            assert!(d.apply_settings(&cx, n).is_err());
        }
        // two stages less, the active one among them; then one more
        let mut n = cx.state().settings.unwrap();
        (n.dpi_count, n.active_stage) = (2, KEEP);
        d.apply_settings(&cx, n).unwrap();
        let set = cx.state().settings.unwrap();
        assert_eq!((set.dpi_count, set.active_stage, &set.dpi[..4]), (2, 2, &[400, 800, 0, 0][..]));
        assert_eq!(d.sim.as_mut().unwrap().sent(), [STAGE, DPI]);
        let mut n = set;
        n.dpi_count = 3;
        assert!(d.apply_settings(&cx, n.clone()).is_err(), "the new stage has no DPI");
        n.dpi[2] = 1600;
        d.apply_settings(&cx, n.clone()).unwrap();
        assert_eq!(cx.state().settings, Some(n));
        assert_eq!(d.sim.as_mut().unwrap().sent(), [DPI]);
        // over the cable 2000 and 4000 Hz are refused
        d.wired = true;
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 5;
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("1000 Hz"));
        assert!(d.sim.as_mut().unwrap().sent().is_empty());
        // a write that does not stick is an error, and State shows the truth
        d.sim.as_mut().unwrap().ignore = (0, 1);
        let mut n = cx.state().settings.unwrap();
        n.debounce_ms = 3;
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("read-back"));
        assert_eq!(cx.state().settings.unwrap().debounce_ms, 8);
    }

    #[test]
    fn a_stage_the_window_cannot_show_goes_back_as_read() {
        let (mut d, cx) = sim();
        d.sim.as_mut().unwrap().values.get_mut(&(1, 1, 1)).unwrap()[1..5].copy_from_slice(&[0, 75, 1, 0x90]);
        d.read_all(&cx);
        let mut n = cx.state().settings.unwrap();
        assert_eq!(n.dpi[0], 0);
        n.dpi[1] = 900;
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().values[&(1, 1, 1)][1..9], [0, 75, 1, 0x90, 3, 0x84, 3, 0x84]);
        assert!(d.restore.is_empty());
    }

    #[test]
    fn buttons_macros_profiles() {
        let (mut d, cx) = sim();
        macro_rules! sent {
            () => {
                d.sim.as_mut().unwrap().sent()
            };
        }
        let mut b = DEFAULT_BUTTONS;
        (b[1], b[3]) = ([0x10, 1, 6, 0], [0x30, 0xE9, 0, 0]);
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!((sent!(), cx.state().buttons, backups()), (vec![BUTTON; 2], Some(b), 1));
        // left, the DPI button and the wheel are locked
        for i in [0, 5, 6, 7] {
            let mut x = b;
            x[i] = [0x20, 2, 0, 0];
            assert!(d.apply_buttons(&cx, x).is_err(), "{i}");
        }
        // a macro has to be in the mouse before a button can play it
        let mut m = b;
        m[4] = [0x70, 1, 3, 0];
        assert!(d.apply_buttons(&cx, m).unwrap_err().contains("kosong"));
        let long: Vec<_> = (0..25).flat_map(|i| [key(4 + i, true, 300), key(4 + i, false, 300)]).collect();
        let slots = [None, Some(Macro { name: "m".into(), events: long.clone() }), None];
        d.upload_macro(&cx, &slots, &[]).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().macros[1], encode_macro("m", &long).unwrap());
        assert_eq!(sent!(), [MACRO_SIZE, MACRO_DATA, MACRO_DATA, MACRO_DATA, MACRO_DATA, MACRO_DATA]); // 250 bytes
        d.apply_buttons(&cx, m).unwrap();
        assert_eq!(cx.state().buttons, Some(m));
        sent!();
        // the same macro again: nothing to write. Another one in a slot a button plays: only with a save
        d.upload_macro(&cx, &slots, &[1]).unwrap();
        assert!(sent!().is_empty());
        let other = [None, Some(Macro { name: "n".into(), events: vec![key(5, true, 0), key(5, false, 0)] })];
        assert!(d.upload_macro(&cx, &other, &[1]).unwrap_err().contains("tombol lain"));
        // a macro that does not arrive: the old one comes back
        d.sim.as_mut().unwrap().ignore = (1, 1);
        assert!(d.upload_macro(&cx, &other, &[]).is_err());
        assert_eq!(d.sim.as_ref().unwrap().macros[1], encode_macro("m", &long).unwrap());
        assert_eq!(backups(), 3); // the new buttons, the macro's buttons, the old macro
        sent!();

        // a button write that stops half way is undone, an unnamed record included
        let lock = record(T_DPI, &[5, 3, 0x20, 3, 0x20]);
        d.sim.as_mut().unwrap().buttons[0][1] = lock;
        d.read_all(&cx);
        let shown = cx.state().buttons.unwrap();
        assert_eq!(shown[1], [RAW_BUTTON, 7, 5, 3]);
        let mut half = shown;
        (half[1], half[2]) = ([0; 4], [0; 4]);
        d.sim.as_mut().unwrap().ignore = (1, 1);
        assert!(d.apply_buttons(&cx, half).is_err());
        assert_eq!((d.sim.as_ref().unwrap().buttons[0][1], cx.state().buttons), (lock, Some(shown)));
        assert!(d.restore.is_empty() && !allowed(&write_button(1, 2, &lock)));
        sent!();

        // another profile has its own buttons; a change made for the old one is refused
        d.set_profile(&cx, 2).unwrap();
        assert_eq!((cx.state().profile, cx.state().buttons), (Some(2), Some(DEFAULT_BUTTONS)));
        d.sim.as_mut().unwrap().profile = 1;
        sent!();
        assert_eq!(d.apply_buttons(&cx, b), Err(OTHER_PROFILE.into()));
        assert_eq!(cx.state().profile, Some(1));
        // what changed behind our back is shown first
        d.sim.as_mut().unwrap().buttons[0][2] = encode(&[0; 4]).unwrap();
        assert_eq!(d.apply_buttons(&cx, b), Err(STALE.into()));
        assert!(sent!().is_empty());
        assert!(d.set_profile(&cx, 4).is_err());
        let _ = std::fs::remove_dir_all(super::super::CONFIG_DIR.get().unwrap());
    }

    #[test]
    fn no_other_mouse() {
        let (mut d, cx) = sim();
        d.ours = false;
        d.sim.as_mut().unwrap().behind = 0x0021; // the R6
        d.read_all(&cx);
        assert!(!cx.state().responding && cx.state().error.unwrap().contains("mouse lain"));
    }

    #[test]
    fn notes_from_the_mouse() {
        let (mut d, cx) = sim();
        d.note(&cx, &[4, 1, 3, 0x07, 0xD0, 0x07, 0xD0]);
        let s = cx.state().settings.unwrap();
        assert_eq!((s.active_stage, s.dpi[2]), (3, 2000));
        d.note(&cx, &[4, 1, 9, 0, 0, 0, 0]);
        d.note(&cx, &[5, 1, 1, 0, 0, 0, 0]);
        assert_eq!(cx.state().settings.unwrap().active_stage, 3);
        d.note(&cx, &[4, 6, 0, 0]);
        assert!(!cx.state().responding);
        d.note(&cx, &[4, 8, 1, 0]);
        assert!(d.reread);
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        for pid in [PID_WIRED, PID_DONGLE] {
            let mut s = Sim::new();
            let _m = crate::replay::feature_mouse(VID, pid, "X3 Pro", &[crate::replay::col(0xFFFF, 1, 0, 0, 65)], move |f| match f {
                Some(f) => {
                    s.set(f.try_into().unwrap()).unwrap();
                    vec![]
                }
                None => s.get(),
            });
            let (was, now) = crate::replay::whole_app(|s| s.dpi[1] = 900);
            assert_eq!((was.settings.unwrap().dpi[1], was.buttons.is_some()), (800, true), "{pid:04X}");
            assert_eq!(now.settings.unwrap().dpi[1], 900, "{pid:04X}");
        }
    }
}
