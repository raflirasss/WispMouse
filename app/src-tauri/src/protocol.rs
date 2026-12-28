//! Pure protocol layer for the Press Play Spirit (YJX chip). No I/O. See docs/protocol.md.
//!
//! Frame: 64 bytes `55 cmd type chk payload[60]`, chk = sum(payload) & 0xFF.
//! Replies: `AA cmd …`. Only frames that pass [`allowed`] may be sent.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};


#[cfg(test)]
mod tests;



pub const VID_WIRED: u16 = 0xA8A4;
pub const VID_DONGLE: u16 = 0xA8A5;
pub const PID: u16 = 0x2255;
pub const USAGE_PAGE: u16 = 0xFF01;
/// The config collection sits on USB interface 2 (MI_02) in both modes.
pub const CONFIG_MI: u8 = 2;
pub const FRAME_LEN: usize = 64;

pub const READ: u8 = 0xA5;
pub const WRITE: u8 = 0xAE;
pub const PLAIN: u8 = 0x00;

pub const CMD_FW: u8 = 0x03;
pub const CMD_BATTERY: u8 = 0x30;
pub const CMD_RD_SET: u8 = 0x0E;
pub const CMD_WR_SET: u8 = 0x0F;
pub const CMD_RD_BTN: u8 = 0x08;
pub const CMD_WR_BTN: u8 = 0x09;
pub const CMD_DPI_LIVE: u8 = 0x22;
pub const CMD_RATE: u8 = 0x23;
pub const CMD_NOTIFY: u8 = 0xFA;
/// Macro pool upload (chunked) and commit, from the official Hub (`BULK_WR` / `COMMIT`), see docs/notes.md.
pub const CMD_MACRO_WR: u8 = 0x0D;
pub const CMD_MACRO_COMMIT: u8 = 0x10;
pub const MACRO_POOL: usize = 4224;
pub const MACRO_SLOTS: usize = 10;
pub const MACRO_MAX_EVENTS: usize = 200;
const MACRO_CHUNK: usize = 56;
const MACRO_DATA_START: usize = 64;
const COMMIT_MAGIC: u8 = 0x22;

pub type Frame = [u8; FRAME_LEN];
pub type Button = [u8; 4];

/// (cmd, type) pairs proven on the device (see docs/notes.md, Fase 4). Nothing else is ever sent.
const ALLOWED: [(u8, u8); 8] = [
    (CMD_FW, PLAIN),
    (CMD_BATTERY, READ),
    (CMD_RD_SET, READ),
    (CMD_RD_BTN, READ),
    (CMD_WR_SET, WRITE),
    (CMD_DPI_LIVE, WRITE),
    (CMD_RATE, WRITE),
    (CMD_WR_BTN, READ),
];

pub const RATES_HZ: [u16; 4] = [125, 250, 500, 1000]; // index + 1 = wire value
pub const DPI_MIN: u16 = 100;
pub const DPI_STEP: u16 = 100;
pub const DEBOUNCE_MAX: u8 = 20;
/// Factory button table: read from a mouse still on factory settings, identical to the table hard-coded in the
/// official exe and to the Hub's getDefaults() (docs/notes.md).
pub const DEFAULT_BUTTONS: [Button; 8] = [
    [0x20, 0x01, 0, 0],
    [0x20, 0x02, 0, 0],
    [0x20, 0x04, 0, 0],
    [0x20, 0x08, 0, 0],
    [0x20, 0x10, 0, 0],
    [0x21, 0x55, 0, 0],
    [0x21, 0x38, 0x01, 0],
    [0x21, 0x38, 0xFF, 0],
];
/// Buttons of the onboard autoclicker: right, middle, back, forward.
pub const REMAPPABLE: [usize; 4] = [1, 2, 3, 4];
/// Slots the Hub lets the user remap: those and the wheel (it locks 0 = left and hides 5 = DPI button).
pub const REMAP_SLOTS: [usize; 6] = [1, 2, 3, 4, 6, 7];
/// Onboard profiles. Each has its own button table; the settings block is one for all (seen on device 2026-12-16).
pub const PROFILES: u8 = 5;

// ---------------------------------------------------------------- encoding

pub fn checksum(f: &Frame) -> u8 {
    f[4..].iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

pub fn frame(cmd: u8, typ: u8, payload: &[u8]) -> Frame {
    assert!(payload.len() <= FRAME_LEN - 4, "payload too long");
    let mut f = [0u8; FRAME_LEN];
    f[0] = 0x55;
    f[1] = cmd;
    f[2] = typ;
    f[4..4 + payload.len()].copy_from_slice(payload);
    f[3] = checksum(&f);
    f
}

pub fn allowed(f: &Frame) -> bool {
    let profile_ok = !matches!(f[1], CMD_RD_BTN | CMD_WR_BTN) || f[7] < PROFILES;
    f[0] == 0x55 && profile_ok && (ALLOWED.contains(&(f[1], f[2])) || macro_frame_ok(f))
}

/// Macro frames pass only in exactly the shape the official Hub builds them.
fn macro_frame_ok(f: &Frame) -> bool {
    match (f[1], f[2]) {
        (CMD_MACRO_WR, PLAIN) => {
            let (len, off) = (f[4] as usize, u16::from_le_bytes([f[5], f[6]]) as usize);
            f[3] == 0 && f[7] == 0 && (1..=MACRO_CHUNK).contains(&len) && off + len <= MACRO_POOL && f[8 + len..].iter().all(|&b| b == 0)
        }
        (CMD_MACRO_COMMIT, READ) => f[3] == COMMIT_MAGIC && f[4..].iter().all(|&b| b == 0),
        _ => false,
    }
}

// ---------------------------------------------------------------- macros

/// One macro event (4 bytes on the wire: delay, 0, type|flags, code).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MacroEvent {
    pub kind: MacroKind,
    pub code: u8,
    pub down: bool,
    /// ms to wait after this event (at most `Onboard::macro_max_delay`)
    pub delay: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacroKind {
    /// HID keyboard usage; 224..231 are modifiers
    Key,
    /// 1 left, 2 right, 4 middle, 8 back, 16 forward
    Mouse,
}

/// Only codes the editor can produce: HID keyboard usages 4..=231, or one of the 5 mouse buttons.
pub fn macro_event_ok(e: &MacroEvent) -> bool {
    match e.kind {
        MacroKind::Key => (4..=231).contains(&e.code),
        MacroKind::Mouse => [1, 2, 4, 8, 16].contains(&e.code),
    }
}

fn event_type(e: &MacroEvent) -> u8 {
    let base = match e.kind {
        MacroKind::Key if (224..=231).contains(&e.code) => 1,
        MacroKind::Key => 2,
        MacroKind::Mouse => 3,
    };
    base | if e.down { 0x40 } else { 0 }
}

/// The whole 4224-byte pool for all 10 slots (empty slots get the "empty" marker), as Hub `Mf` builds it.
/// Returns the pool and how many bytes of it are used (only those are uploaded).
pub fn build_macro_pool(slots: &[Vec<MacroEvent>]) -> Result<(Vec<u8>, usize), String> {
    if slots.len() > MACRO_SLOTS {
        return Err("maksimal 10 slot macro".into());
    }
    let mut pool = vec![0u8; MACRO_POOL];
    let mut n = MACRO_DATA_START;
    for slot in 0..MACRO_SLOTS {
        pool[slot * 2] = n as u8;
        pool[slot * 2 + 1] = (n >> 8) as u8;
        let ev: &[MacroEvent] = slots.get(slot).map(|v| v.as_slice()).unwrap_or(&[]);
        if ev.len() > MACRO_MAX_EVENTS {
            return Err(format!("macro {} punya {} event, maksimal {MACRO_MAX_EVENTS}", slot + 1, ev.len()));
        }
        if n + ev.len().max(1) * 4 > MACRO_POOL {
            return Err("memori macro penuh".into());
        }
        if ev.is_empty() {
            pool[n + 2] = 0x80;
            n += 4;
            continue;
        }
        for (i, e) in ev.iter().enumerate() {
            let last = i == ev.len() - 1;
            if e.delay > MACRO_DELAY_MAX {
                return Err(format!("jeda macro maksimal {MACRO_DELAY_MAX} ms, bukan {}", e.delay));
            }
            // u16 LE, and never 0 before another event: so the official exe writes it (0x42ad92; it takes 10 ms then)
            let delay = if e.delay == 0 && !last { 2 } else { e.delay };
            pool[n..n + 2].copy_from_slice(&delay.to_le_bytes());
            pool[n + 2] = event_type(e) | if last { 0x80 } else { 0 };
            pool[n + 3] = e.code;
            n += 4;
        }
    }
    Ok((pool, n))
}

/// Upload frames for `pool[..used]` (56-byte chunks, `d[3]=0`), then the commit frame (`d[3]=0x22`).
pub fn req_macro_upload(pool: &[u8], used: usize) -> Vec<Frame> {
    let mut out = Vec::new();
    for off in (0..used).step_by(MACRO_CHUNK) {
        let len = MACRO_CHUNK.min(used - off);
        let mut p = vec![len as u8, off as u8, (off >> 8) as u8, 0];
        p.extend_from_slice(&pool[off..off + len]);
        let mut f = frame(CMD_MACRO_WR, PLAIN, &p);
        f[3] = 0;
        out.push(f);
    }
    let mut c = frame(CMD_MACRO_COMMIT, READ, &[]);
    c[3] = COMMIT_MAGIC;
    out.push(c);
    out
}

/// Longest wait after an event: the two bits above it mean something else in a mouse-move event (exe 0x42afa5).
pub const MACRO_DELAY_MAX: u16 = 16000;
/// How often a macro frame goes out until the mouse answers it (exe 0x43bb50).
const MACRO_TRIES: usize = 3;

/// `r` answers the macro frame `sent`: the Spirit sends every chunk back whole (seen on the mouse, 2026-12-27).
pub fn macro_answered(sent: &Frame, r: &[u8]) -> bool {
    is_reply(r, sent[1]) && (sent[1] != CMD_MACRO_WR || r[4..FRAME_LEN] == sent[4..])
}

/// Sends the frames of a macro upload. `ask` sends one and says whether the mouse answered it. Over a dongle a frame can
/// get lost, and the mouse then plays a macro with a hole in it or none at all: so a frame without an answer goes out
/// again, and an upload that did not arrive is an error. `proven` = this mouse is known to answer. Another one that stays
/// silent from the first frame on is taken as one that never does; `ask` hears so from its flag.
pub fn send_macro(frames: &[Frame], proven: bool, mut ask: impl FnMut(&Frame, bool) -> Result<bool, String>) -> Result<(), String> {
    let mut silent = false;
    for (i, f) in frames.iter().enumerate() {
        let mut answered = false;
        for _ in 0..if silent { 1 } else { MACRO_TRIES } {
            answered = ask(f, silent)?;
            if answered {
                break;
            }
        }
        silent |= !answered && i == 0 && !proven;
        if !answered && !silent {
            return Err("macro mungkin belum tersimpan, simpan lagi: mouse tidak merespon (sleep / jauh dari dongle?)".into());
        }
    }
    Ok(())
}

pub const MACRO_MODE_COUNT: u8 = 0;
pub const MACRO_MODE_HOLD: u8 = 2;
pub const MACRO_MODE_TOGGLE: u8 = 3;

/// Button action that plays macro `slot`: COUNT repeats `count` times, HOLD while held, TOGGLE until pressed again.
pub fn macro_binding(slot: u8, mode: u8, count: u8) -> Button {
    let count = if mode == MACRO_MODE_COUNT { count.max(1) } else { 1 };
    [0x70, slot, count, mode]
}

/// The onboard autoclicker: press + release of `button` (1 left, 2 right, 4 middle), `period_ms` per click (0..510).
pub fn autoclick_macro(button: u8, period_ms: u16) -> Vec<MacroEvent> {
    let period = period_ms.min(510);
    let down = period / 2;
    let up = period - period / 2;
    vec![
        MacroEvent { kind: MacroKind::Mouse, code: button, down: true, delay: down },
        MacroEvent { kind: MacroKind::Mouse, code: button, down: false, delay: up },
    ]
}

pub fn req_firmware() -> Frame {
    frame(CMD_FW, PLAIN, &[])
}
pub fn req_battery() -> Frame {
    frame(CMD_BATTERY, READ, &[0x2E, 0, 0, 0])
}
pub fn req_settings() -> Frame {
    frame(CMD_RD_SET, READ, &[0x2E, 0, 0, 0])
}
/// Button table of `profile` (1-based; d[7] is its 0-based index).
pub fn req_buttons(profile: u8) -> Frame {
    frame(CMD_RD_BTN, READ, &[0x20, 0, 0, profile.saturating_sub(1)])
}
pub fn req_write_settings(block: &Block) -> Frame {
    frame(CMD_WR_SET, WRITE, &block.0)
}
/// 0x22: d[4]=3, d[10]=stage (1-based), d[11..12]=dpi LE (exe 0x42b75e / Hub).
pub fn req_dpi_live(stage: u8, dpi: u16) -> Frame {
    frame(CMD_DPI_LIVE, WRITE, &[3, 0, 0, 0, 0, 0, stage, dpi as u8, (dpi >> 8) as u8])
}
/// 0x23: d[4]=3, d[10]=rate index 1..4 (exe 0x42b8a1 / Hub).
pub fn req_rate(rate_idx: u8) -> Frame {
    frame(CMD_RATE, WRITE, &[3, 0, 0, 0, 0, 0, rate_idx])
}
/// 0x09 (type READ, as the official tools send it): d[4]=0x20, d[7]=profile index, then 8 x 4 bytes.
pub fn req_write_buttons(profile: u8, buttons: &[Button; 8]) -> Frame {
    let mut p = vec![0x20, 0, 0, profile.saturating_sub(1)];
    for b in buttons {
        p.extend_from_slice(b);
    }
    frame(CMD_WR_BTN, READ, &p)
}

// ---------------------------------------------------------------- decoding

pub fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.len() >= FRAME_LEN && r[0] == 0xAA && r[1] == cmd
}

/// Messages the mouse sends on its own (`AA FA …`).
#[derive(Debug, PartialEq)]
pub enum Notify {
    /// `r[8]==0x10`: the DPI button was pressed; new 1-based stage in `r[9]` (exe + Hub).
    DpiStage(u8),
    /// `r[8]==0xD0`: battery event, `r[9]` = percent, `r[10]` = 1 while charging. Seen on device when the mouse
    /// is put on / taken off the charging dock (2026-12-14); the polled 0x30 reply never sets its charging flag.
    Battery { percent: u8, charging: bool },
}

pub fn parse_notify(r: &[u8]) -> Option<Notify> {
    if r.len() < 11 || r[0] != 0xAA || r[1] != CMD_NOTIFY {
        return None;
    }
    match r[8] {
        0x10 if r[9] >= 1 => Some(Notify::DpiStage(r[9])),
        0xD0 if (1..=100).contains(&r[9]) => Some(Notify::Battery { percent: r[9], charging: r[10] == 1 }),
        _ => None,
    }
}

fn ascii(b: &[u8]) -> String {
    b.iter().filter(|c| (32..=126).contains(*c)).map(|&c| c as char).collect::<String>().trim().to_string()
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Firmware {
    pub name: String,
    pub receiver: String,
    pub mouse: String,
    pub model: String,
    pub max_dpi: u16,
}

impl Firmware {
    /// The mouse itself answered with a version we know (not just the dongle while the mouse is off).
    pub fn known(&self) -> bool {
        matches!(self.mouse.as_str(), "227" | "220")
    }
}

pub fn parse_firmware(r: &[u8]) -> Firmware {
    let p = &r[4..];
    let mouse = ascii(&p[19..22]);
    let (model, max_dpi) = match mouse.as_str() {
        "227" => ("Spirit 3315", 16000),
        "220" => ("Spirit 3311", 12000),
        // mouse version not known (yet): e.g. read through the dongle while the mouse is off. Plain name, safe DPI cap
        _ => ("Spirit", 12000),
    };
    Firmware { name: ascii(&p[4..16]), receiver: ascii(&p[16..19]), mouse, model: model.into(), max_dpi }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Battery {
    pub percent: Option<u8>,
    pub charging: bool,
    /// `percent` is an earlier level: the mouse answered without one since. The next real level clears it.
    pub stale: bool,
    #[serde(skip)]
    pub at: LevelAt,
}

/// When `Battery.percent` was read. Only for the report: two readings that differ in time alone are the same reading.
#[derive(Clone, Copy, Debug)]
pub struct LevelAt(pub std::time::Instant);

impl PartialEq for LevelAt {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Battery {
    /// The base of a reading that was just taken: `Battery { percent, charging, ..Battery::now() }`.
    pub fn now() -> Battery {
        Battery { percent: None, charging: false, stale: false, at: LevelAt(std::time::Instant::now()) }
    }

    /// A reading without a level keeps the last known one (the tray number stays, "full" can still fire), marked stale.
    pub fn keep(mut self, prev: Option<&Battery>) -> Battery {
        if let (None, Some(p)) = (self.percent, prev.filter(|p| p.percent.is_some())) {
            (self.percent, self.at) = (p.percent, p.at);
            self.stale = true;
        }
        self
    }

    /// The same level, no longer confirmed by the mouse.
    pub fn old(self) -> Battery {
        Battery { stale: self.percent.is_some(), ..self }
    }
}

pub fn parse_battery(r: &[u8]) -> Battery {
    let pct = r[8];
    Battery { percent: (1..=100).contains(&pct).then_some(pct), charging: r[9] == 1, ..Battery::now() }
}

/// The 60-byte settings payload exactly as the mouse returned it (unknown bytes are preserved on write).
#[derive(Clone, Debug, PartialEq)]
pub struct Block(pub [u8; 60]);

/// DPI stages a mouse can have at most; `Settings.dpi` is always this long, unused slots are 0.
pub const STAGES: usize = 8;

/// `d` with the slots after it 0.
pub const fn stages<const N: usize>(d: [u16; N]) -> [u16; STAGES] {
    let mut out = [0; STAGES];
    let mut i = 0;
    while i < N && i < STAGES {
        out[i] = d[i];
        i += 1;
    }
    out
}

/// `extras` as JSON numbers: a slider value holds i16 bits and can be negative (`driver::Slider`).
mod extras {
    use super::*;
    pub fn serialize<S: serde::Serializer>(m: &BTreeMap<String, u16>, s: S) -> Result<S::Ok, S::Error> {
        s.collect_map(m.iter().map(|(k, &v)| (k, if crate::driver::slider(k).is_some() { v as i16 as i32 } else { v as i32 })))
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, u16>, D::Error> {
        let m = BTreeMap::<String, i32>::deserialize(d)?;
        let bad = |v: i32| serde::de::Error::custom(format!("extra value {v}"));
        m.into_iter().map(|(k, v)| if (-32768..=65535).contains(&v) { Ok((k, v as u16)) } else { Err(bad(v)) }).collect()
    }
}

/// Files and windows from before there were 8 stages hold 6 values.
fn read_stages<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[u16; STAGES], D::Error> {
    let v = Vec::<u16>::deserialize(d)?;
    if v.len() > STAGES {
        return Err(serde::de::Error::custom(format!("{} DPI stages, at most {STAGES}", v.len())));
    }
    let mut out = [0; STAGES];
    out[..v.len()].copy_from_slice(&v);
    Ok(out)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    pub rate_idx: u8,
    pub dpi_count: u8,
    pub active_stage: u8,
    #[serde(deserialize_with = "read_stages")]
    pub dpi: [u16; STAGES],
    pub scroll_reversed: bool,
    pub debounce_ms: u8,
    /// Mouse-specific settings by key (LOD, motion sync, sleep, ...), described by `Caps.extras`.
    /// Empty for the Spirit. Old prefs/history files without it still load.
    #[serde(default, with = "extras")]
    pub extras: BTreeMap<String, u16>,
}

/// The mouse's DPI light. None = could not be read; sent back as None it stays as it is.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Light {
    /// "#rrggbb" per DPI stage
    pub colors: Vec<Option<String>>,
    /// one of `Lighting::effects`
    pub effect: Option<u8>,
    /// levels, within `Lighting::brightness` / `speed`
    pub brightness: Option<u8>,
    pub speed: Option<u8>,
}

/// Factory settings of the Spirit (same evidence as DEFAULT_BUTTONS): 1000 Hz, 6 stages 400..12000, stage 3,
/// debounce 8 ms, normal scroll.
pub const DEFAULT_SETTINGS: Settings = Settings {
    rate_idx: 4,
    dpi_count: 6,
    active_stage: 3,
    dpi: stages([400, 800, 1600, 3200, 6400, 12000]),
    scroll_reversed: false,
    debounce_ms: 8,
    extras: BTreeMap::new(),
};

pub fn parse_settings(r: &[u8]) -> Result<(Block, Settings), String> {
    if !is_reply(r, CMD_RD_SET) {
        return Err("not a settings reply".into());
    }
    let sum = |a: usize, b: usize| r[a..b].iter().fold(0u8, |x, &y| x.wrapping_add(y));
    if r[3] != sum(4, 64) && r[3] != sum(4, 54) {
        return Err("settings checksum mismatch".into());
    }
    let mut block = [0u8; 60];
    block.copy_from_slice(&r[4..64]);
    if block[0] != 0x2E {
        return Err(format!("settings magic {:#04x}", block[0]));
    }
    let b = &block;
    let s = Settings {
        rate_idx: b[6],
        dpi_count: b[7],
        active_stage: b[8],
        dpi: stages::<6>(std::array::from_fn(|i| u16::from_le_bytes([b[9 + 2 * i], b[10 + 2 * i]]))),
        scroll_reversed: b[44] == 1,
        debounce_ms: b[47],
        extras: BTreeMap::new(),
    };
    if !sane(&s) {
        // seen on device: through the dongle while the cable is plugged in, the receiver answers with
        // DPI / debounce / unknown bytes all 0xFF. Such a block must never be used, least of all written back.
        return Err("data setting dari mouse tidak valid (coba lagi, atau cabut salah satu: kabel/dongle)".into());
    }
    Ok((Block(block), s))
}

/// Plausibility check, as the official Hub does before trusting a block (dpiCount 6, stage 1..6, DPI range).
fn sane(s: &Settings) -> bool {
    s.dpi_count == 6
        && (1..=s.dpi_count).contains(&s.active_stage)
        && (1..=4).contains(&s.rate_idx)
        && s.dpi[..6].iter().all(|d| (50..=26000).contains(d))
        && s.debounce_ms <= 50
}

impl Block {
    /// Active onboard profile, 1-based (byte 4; byte 3 only echoes the index asked for).
    pub fn profile(&self) -> Option<u8> {
        (self.0[4] < PROFILES).then(|| self.0[4] + 1)
    }

    /// Make `n` (1-based) the active profile when the block is written: bytes 3 and 4, as the Hub's `activateProfile`.
    pub fn set_profile(&mut self, n: u8) {
        self.0[3] = n - 1;
        self.0[4] = n - 1;
    }

    /// Patch the proven fields; every other byte stays as read from the mouse.
    pub fn apply(&mut self, s: &Settings) {
        let b = &mut self.0;
        b[6] = s.rate_idx;
        b[8] = s.active_stage;
        for (i, d) in s.dpi[..6].iter().enumerate() {
            b[9 + 2 * i] = *d as u8;
            b[10 + 2 * i] = (*d >> 8) as u8;
        }
        b[44] = s.scroll_reversed as u8;
        b[47] = s.debounce_ms;
    }
}

/// The button table of `profile`; a reply for another profile is refused, as in the Hub.
pub fn parse_buttons(profile: u8, r: &[u8]) -> Result<[Button; 8], String> {
    if !is_reply(r, CMD_RD_BTN) {
        return Err("not a button reply".into());
    }
    if r[7] != 0xFF && r[7] != profile.saturating_sub(1) {
        return Err("mouse membalas tabel tombol profil lain (coba lagi)".into());
    }
    let b: [Button; 8] = std::array::from_fn(|i| [r[8 + 4 * i], r[9 + 4 * i], r[10 + 4 * i], r[11 + 4 * i]]);
    if b.iter().any(|x| *x == [0xFF; 4]) {
        return Err("data tombol dari mouse tidak valid (coba lagi, atau cabut salah satu: kabel/dongle)".into());
    }
    Ok(b)
}

// ---------------------------------------------------------------- validation

pub fn validate_settings(s: &Settings, current: &Settings, max_dpi: u16) -> Result<(), String> {
    if !(1..=4).contains(&s.rate_idx) {
        return Err("polling rate tidak valid".into());
    }
    if s.dpi_count != current.dpi_count {
        return Err("jumlah stage DPI tidak boleh diubah".into());
    }
    if s.active_stage < 1 || s.active_stage > s.dpi_count {
        return Err(format!("stage aktif harus 1..{}", s.dpi_count));
    }
    for (i, d) in s.dpi[..6].iter().enumerate() {
        if *d < DPI_MIN || *d > max_dpi || d % DPI_STEP != 0 {
            return Err(format!("DPI stage {} harus {}..{} kelipatan {}", i + 1, DPI_MIN, max_dpi, DPI_STEP));
        }
    }
    if s.debounce_ms > DEBOUNCE_MAX {
        return Err(format!("debounce maksimal {} ms", DEBOUNCE_MAX));
    }
    Ok(())
}

/// Actions taken from the official tools' presets (Hub `confirmed: true`, device defaults).
pub fn action_allowed(b: &Button) -> bool {
    match b {
        [0x20, m, 0, 0] => [1, 2, 4, 8, 16].contains(m),
        [0, 0, 0, 0] => true,                                 // disabled
        [0x21, 0x55, 0, 0] => true,                           // DPI cycle (device default)
        [0xF0, 1, 1..=2, 0] => true,                          // DPI+ / DPI-
        [0xF0, 2, 1..=3, 0] => true,                          // polling +, -, next
        [0x21, 0x38, 1 | 0xFF, 0] => true,                    // wheel up / down
        [0x10, mods, key, 0] => *mods <= 0x0F && (4..=231).contains(key), // keyboard
        [0x30, code, 0, 0] => [0xE9, 0xEA, 0xE2, 0xCD].contains(code),  // vol+, vol-, mute, play/pause
        [0x70, slot, count, mode] => {
            (*slot as usize) < MACRO_SLOTS
                && match *mode {
                    MACRO_MODE_COUNT => *count >= 1,
                    MACRO_MODE_HOLD | MACRO_MODE_TOGGLE => *count == 1,
                    _ => false,
                }
        }
        _ => false,
    }
}

pub fn validate_buttons(new: &[Button; 8], current: &[Button; 8]) -> Result<(), String> {
    for i in 0..8 {
        if new[i] == current[i] {
            continue; // goes back as read
        }
        if REMAP_SLOTS.contains(&i) {
            if !action_allowed(&new[i]) {
                return Err(format!("aksi tombol {} tidak dikenal", i + 1));
            }
            // the Hub offers neither for the wheel
            if i >= 6 && matches!(new[i], [0xF0, 1, ..] | [0x21, 0x55, ..] | [0, ..]) {
                return Err("Scroll tidak bisa dipakai untuk aksi DPI atau dinonaktifkan.".into());
            }
        } else {
            return Err(format!("tombol {} tidak boleh diubah", i + 1));
        }
    }
    Ok(())
}
